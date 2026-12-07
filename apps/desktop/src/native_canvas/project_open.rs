use super::{CanvasSpec, LIVE_LAYER, ProjectDb, ProjectLocation, ProjectOpenError};
use nyatidraw_project_redb::LockedProjectFile;
use std::path::{Path, PathBuf};

pub(super) struct Drawing {
    pub(super) db: ProjectDb,
    pub(super) imported: Option<nyatidraw_png_io::ImportedPng>,
}

impl Drawing {
    pub(super) fn acquire(
        location: &ProjectLocation,
        new_spec: Option<&str>,
    ) -> Result<(Self, LockedProjectFile), ProjectOpenError> {
        let path = location.path();
        let fail = |message| ProjectOpenError::Io {
            path: path.into(),
            message,
        };
        let (db, owner, initial) = ProjectDb::open_owned(path, || {
            let imported = match location {
                ProjectLocation::Explicit {
                    bootstrap_png: Some(source),
                    ..
                } => Some(
                    nyatidraw_png_io::decode_png(source, LIVE_LAYER).map_err(|error| {
                        fail(format!(
                            "png-import:path={}:error={error}",
                            source.display()
                        ))
                    })?,
                ),
                _ => None,
            };
            let spec = new_spec.map(parse_spec).transpose().map_err(fail)?;
            Ok((imported, spec))
        })?;
        let (imported, spec) = initial.unwrap_or_default();
        if let Some(spec) = spec {
            db.persist_canvas_spec(spec)?;
        } else if new_spec.is_some() {
            return Err(fail(
                "새 그림의 복구 파일이 더 이상 비어 있지 않습니다.".into(),
            ));
        }
        Ok((Self { db, imported }, owner))
    }

    pub(super) fn reopen(file: &mut LockedProjectFile) -> Result<Self, String> {
        Ok(Self {
            db: file.reopen().map_err(describe)?,
            imported: None,
        })
    }
}

fn parse_spec(value: &str) -> Result<CanvasSpec, String> {
    let invalid = || "새 그림의 크기 또는 해상도가 올바르지 않습니다.".to_owned();
    let mut fields = value.split(',').map(str::parse::<u32>);
    let mut field = || fields.next().and_then(Result::ok).ok_or_else(invalid);
    let spec = CanvasSpec {
        width_px: field()?,
        height_px: field()?,
        pixels_per_inch: field()?,
    };
    if fields.next().is_some() {
        return Err(invalid());
    }
    spec.validate().map_err(|_| invalid())
}

pub(super) fn startup(
    location: &mut ProjectLocation,
    scratch_if_busy: bool,
    new_spec: Option<&str>,
    reserve: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<(Drawing, LockedProjectFile), String> {
    match Drawing::acquire(location, new_spec) {
        Err(ProjectOpenError::Locked { path }) if scratch_if_busy => {
            let replacement = ProjectLocation::UntitledRecovery(reserve()?);
            let opened = Drawing::acquire(&replacement, None).map_err(describe)?;
            println!(
                "native-canvas event=project-busy-new-drawing busy={} path={}",
                path.display(),
                replacement.path().display()
            );
            *location = replacement;
            Ok(opened)
        }
        result => result.map_err(describe),
    }
}

pub(super) fn describe(error: ProjectOpenError) -> String {
    if let ProjectOpenError::Locked { path } = error {
        eprintln!("native-canvas event=project-locked path={}", path.display());
        format!(
            "다른 창에서 그림을 사용 중입니다. 그 창을 닫은 뒤 다시 열어주세요: {}",
            path.display()
        )
    } else {
        format!("project-open:error={error}:invalid-non-empty-preserved=true")
    }
}

impl ProjectLocation {
    pub(super) fn path(&self) -> &Path {
        match self {
            Self::Explicit { path, .. } | Self::UntitledRecovery(path) => path,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_implicit_contention_can_substitute_a_new_drawing() {
        let directory = std::env::temp_dir().join(format!(
            "nyatidraw-open-policy-{}-{}",
            std::process::id(),
            super::super::system_timestamp_ns()
        ));
        fs::create_dir(&directory).unwrap();
        let project = directory.join("artist.ntdr");
        let png = project.with_extension("png");
        fs::write(&png, b"do not decode or overwrite a busy drawing's export").unwrap();
        let original = CanvasSpec {
            width_px: 17,
            height_px: 19,
            pixels_per_inch: 144,
        };
        let owner = ProjectDb::open(&project).unwrap();
        owner.persist_canvas_spec(original).unwrap();
        for path in [&project, &png] {
            let mut explicit = ProjectLocation::from_positional_path(path.clone()).unwrap();
            let Err(error) = startup(&mut explicit, false, None, || panic!("explicit fallback"))
            else {
                panic!("opened an owned project");
            };
            assert!(error.contains("다른 창") && error.contains("artist.ntdr"));
        }
        let mut recent = ProjectLocation::from_project_path(project.clone());
        let scratch = directory.join("새 그림 1.ntdr");
        let (other, scratch_owner) = startup(&mut recent, true, None, || {
            fs::File::create_new(&scratch).unwrap();
            Ok(scratch.clone())
        })
        .unwrap();
        assert_eq!(recent.path(), scratch);
        assert_eq!(other.db.load_canvas_spec().unwrap(), CanvasSpec::DEFAULT);
        assert_eq!(owner.load_canvas_spec().unwrap(), original);
        drop((other, scratch_owner, owner));

        let mut paired = ProjectLocation::from_positional_path(png.clone()).unwrap();
        let (resumed, file) = startup(&mut paired, true, None, || panic!("free project")).unwrap();
        assert_eq!(resumed.db.load_canvas_spec().unwrap(), original);
        assert!(resumed.imported.is_none());
        drop((resumed, file));
        let custom_path = directory.join("custom.ntdr");
        fs::File::create_new(&custom_path).unwrap();
        let custom = ProjectLocation::UntitledRecovery(custom_path);
        let (drawing, file) = Drawing::acquire(&custom, Some("41,53,120")).unwrap();
        let expected = CanvasSpec {
            width_px: 41,
            height_px: 53,
            pixels_per_inch: 120,
        };
        assert_eq!(drawing.db.load_canvas_spec().unwrap(), expected);
        drop((drawing, file));
        assert!(Drawing::acquire(&custom, Some("55,66,300")).is_err());
        assert_eq!(
            ProjectDb::open(custom.path())
                .unwrap()
                .load_canvas_spec()
                .unwrap(),
            expected
        );
        fs::write(&project, b"preserve corrupt recent artwork").unwrap();
        assert!(
            startup(&mut paired, true, None, || panic!(
                "invalid project fallback"
            ))
            .is_err()
        );
        assert_eq!(
            fs::read(&project).unwrap(),
            b"preserve corrupt recent artwork"
        );
        assert_eq!(
            fs::read(&png).unwrap(),
            b"do not decode or overwrite a busy drawing's export"
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
