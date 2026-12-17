//! Closed-database Save As. This code never replaces an existing destination.
use std::{
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
};

use nyatidraw_project_redb::{LockedProjectFile, ProjectDb};

pub(crate) fn validate_target(path: &Path) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ntdr"))
    {
        return Err("다른 이름으로 저장은 .ntdr 확장자를 사용해주세요".into());
    }
    for target in [path.to_path_buf(), path.with_extension("png")] {
        match fs::symlink_metadata(&target) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", target.display())),
            Ok(_) => {
                return Err(format!(
                    "이미 존재하는 파일은 덮어쓰지 않습니다: {}",
                    target.display()
                ));
            }
        }
    }
    Ok(())
}

struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        // Only these three paths, exclusively created by this operation, are owned.
        let _ = fs::remove_file(self.0.join("copy.ntdr"));
        let _ = fs::remove_file(self.0.join("copy.png"));
        let _ = fs::remove_dir(&self.0);
    }
}

/// Caller must first drain and destroy the source's writer and export worker.
/// The window retains the original file's lock from open through publication.
/// Complete immutable history branches are retained, not just the visible head.
pub(crate) fn copy_closed_project(source: &LockedProjectFile, target: &Path) -> Result<(), String> {
    validate_target(target)?;
    let sequence = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let staging = target.with_file_name(format!(
        ".nyatidraw-save-as-{}-{sequence}",
        std::process::id()
    ));
    fs::create_dir(&staging).map_err(|error| format!("임시 저장 위치: {error}"))?;
    let staging = Staging(staging);
    let project = staging.0.join("copy.ntdr");
    let png = staging.0.join("copy.png");
    let mut copied = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&project)
        .map_err(|error| error.to_string())?;
    source
        .copy_closed_to(&mut copied)
        .map_err(|error| format!("프로젝트 복사: {error}"))?;
    copied.sync_all().map_err(|error| error.to_string())?;
    drop(copied);
    let (database, _publication_lock, _) = ProjectDb::open_owned(&project, || Ok(()))
        .map_err(|error| format!("복사본 검증: {error}"))?;
    let surface = current_surface(&database)?;
    drop(database);
    nyatidraw_png_io::encode_png(&png, &surface).map_err(|error| format!("PNG 생성: {error}"))?;
    OpenOptions::new()
        .write(true)
        .open(&png)
        .and_then(|file| file.sync_all())
        .map_err(|error| error.to_string())?;
    publish_pair(&project, &png, target)
}

pub(crate) fn current_surface(
    database: &ProjectDb,
) -> Result<nyatidraw_tiles::FlattenedRgba8, String> {
    let reopened = database
        .load_reopened()
        .map_err(|error| error.to_string())?;
    let tiles = reopened
        .as_ref()
        .map(|value| value.current_tiles().clone())
        .unwrap_or_default();
    let canvas = database
        .load_canvas_spec()
        .map_err(|error| error.to_string())?;
    let tree = database
        .load_layer_tree()
        .map_err(|error| error.to_string())?
        .unwrap_or_else(|| {
            if reopened.is_some() {
                crate::native_canvas::legacy_layer_tree()
            } else {
                crate::native_canvas::default_layer_tree()
            }
        });
    let timeline = database
        .load_animation_timeline()
        .map_err(|error| error.to_string())?;
    let frame_tree = timeline
        .as_ref()
        .map(|timeline| {
            let layer = database.load_active_layer().ok().flatten();
            let frame = nyatidraw_editor::animation::restore_edit_frame(
                timeline,
                &tree,
                layer,
                database.load_active_frame().ok().flatten(),
            );
            nyatidraw_editor::animation::active_edit_tree(&tree, Some(timeline), Some(frame))
        })
        .transpose()?;
    nyatidraw_paint_cpu::flatten_layer_tree_rgba8(
        &tiles,
        frame_tree.as_ref().unwrap_or(&tree),
        canvas,
    )
    .map_err(|error| format!("PNG 합성: {error:?}"))
}

fn publish_pair(project: &Path, png: &Path, target: &Path) -> Result<(), String> {
    // Claim the project name with the locked, complete file before touching
    // its paired PNG. Never roll back a published file another app may adopt.
    fs::hard_link(project, target)
        .map_err(|error| format!("프로젝트 게시 실패 (원본 및 대상 유지): {error}"))?;
    fs::hard_link(png, target.with_extension("png"))
        .map_err(|error| format!("PNG 게시 실패 (원본과 프로젝트 복사본 유지): {error}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_save_as_collisions_never_publish_into_another_open_pair() {
        let directory = std::env::temp_dir().join(format!(
            "nyatidraw-publish-{}-{}",
            std::process::id(),
            crate::native_canvas::system_timestamp_ns()
        ));
        fs::create_dir(&directory).unwrap();
        let copy = directory.join("staged.ntdr");
        let png = copy.with_extension("png");
        let target = directory.join("contested.ntdr");
        let (db, publication_lock, _) = ProjectDb::open_owned(&copy, || Ok(())).unwrap();
        let canvas = nyatidraw_api::CanvasSpec {
            width_px: 33,
            ..Default::default()
        };
        db.persist_canvas_spec(canvas).unwrap();
        drop(db);
        fs::write(&png, b"staged export").unwrap();
        let other = ProjectDb::open(&target).unwrap();
        assert!(publish_pair(&copy, &png, &target).is_err());
        assert!(!target.with_extension("png").exists());
        assert_eq!(
            other.load_canvas_spec().unwrap(),
            nyatidraw_api::CanvasSpec::DEFAULT
        );
        drop(other);
        fs::remove_file(&target).unwrap();
        fs::write(target.with_extension("png"), b"other artist's export").unwrap();
        assert!(publish_pair(&copy, &png, &target).is_err());
        assert!(matches!(
            ProjectDb::open(&target),
            Err(nyatidraw_project::ProjectOpenError::Locked { .. })
        ));
        drop(publication_lock);
        assert_eq!(
            ProjectDb::open(&target)
                .unwrap()
                .load_canvas_spec()
                .unwrap(),
            canvas
        );
        assert_eq!(
            fs::read(target.with_extension("png")).unwrap(),
            b"other artist's export"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn save_as_never_overwrites_collisions_and_accepts_untouched_documents() {
        // Product risk: even empty/corrupt files and sibling images are user
        // data; rejecting one destination must preserve both and the source.
        let directory = std::env::temp_dir().join(format!(
            "nyatidraw-save-as-collision-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&directory).unwrap();
        let source = directory.join("source.ntdr");
        let (database, owner, _) = ProjectDb::open_owned(&source, || Ok(())).unwrap();
        database
            .persist_canvas_spec(nyatidraw_api::CanvasSpec {
                width_px: 16,
                height_px: 16,
                pixels_per_inch: 96,
            })
            .unwrap();
        database
            .persist_editor_tool_state(b"fixture tool preferences")
            .unwrap();
        database
            .persist_active_layer(nyatidraw_api::LayerId(23))
            .unwrap();
        drop(database); // Untouched project deliberately has no layer metadata.
        let mut original = Vec::new();
        owner.copy_closed_to(&mut original).unwrap();
        for (index, extension, bytes) in [
            (0, "ntdr", b"invalid".as_slice()),
            (1, "ntdr", b"".as_slice()),
            (2, "png", b"existing image".as_slice()),
        ] {
            let target = directory.join(format!("case-{index}.ntdr"));
            let collision = target.with_extension(extension);
            fs::write(&collision, bytes).unwrap();
            assert!(copy_closed_project(&owner, &target).is_err());
            assert_eq!(fs::read(&collision).unwrap(), bytes);
            fs::remove_file(collision).unwrap();
        }
        let target = directory.join("untouched.ntdr");
        copy_closed_project(&owner, &target).unwrap();
        drop(owner);
        assert_eq!(fs::read(&source).unwrap(), original);
        let reopened = ProjectDb::open(&target).unwrap();
        assert!(reopened.load_reopened().unwrap().is_none());
        assert_eq!(
            reopened.load_active_layer().unwrap(),
            Some(nyatidraw_api::LayerId(23))
        );
        assert_eq!(
            reopened.load_editor_tool_state().unwrap().unwrap(),
            b"fixture tool preferences"
        );
        assert!(target.with_extension("png").is_file());
        drop(reopened);
        for path in [&source, &target, &target.with_extension("png")] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(directory).unwrap();
    }
}
