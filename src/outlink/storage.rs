use nyatidraw_api::LayerId;
use nyatidraw_outlink::AcceptedDrawing;
use nyatidraw_project_redb::{LockedProjectFile, MemoryProjectDb, ProjectDb};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

const LIMIT: usize = 128 * 1024 * 1024;

pub(super) struct Destination {
    project: Option<PathBuf>,
    png: Option<PathBuf>,
    pub(super) owner: Option<Arc<LockedProjectFile>>,
    placeholder: bool,
    png_before: Option<Vec<u8>>,
    pub(super) warning: Option<String>,
}

fn message(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn read_png(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
        Ok(info) if !info.is_file() || info.len() > 128 * 1024 * 1024 => {
            Err("PNG 파일의 크기나 경로를 확인해주세요.".into())
        }
        Ok(_) => fs::read(path).map(Some).map_err(message),
    }
}

fn check_canvas(canvas: nyatidraw_api::CanvasSpec) -> Result<(), String> {
    let edge = nyatidraw_outlink::MAX_CANVAS_EDGE;
    if canvas.width_px > edge || canvas.height_px > edge {
        return Err(format!(
            "Outlink 웹 편집기는 가로와 세로가 각각 {edge}px 이하여야 합니다. 현재 {} × {}px입니다.",
            canvas.width_px, canvas.height_px
        ));
    }
    Ok(())
}

fn check_png(bytes: &[u8]) -> Result<(), String> {
    nyatidraw_png_io::decode_png_bytes(bytes, LayerId(1), nyatidraw_tiles::MAX_FLATTENED_PIXELS)
        .map_err(message)
        .and_then(|image| check_canvas(image.canvas))
}

impl Destination {
    pub(super) fn desktop(
        path: PathBuf,
        png: Option<PathBuf>,
        owner: Arc<LockedProjectFile>,
    ) -> Self {
        Self {
            project: Some(path),
            png,
            owner: Some(owner),
            placeholder: false,
            png_before: None,
            warning: None,
        }
    }
    pub(super) fn for_cli(path: PathBuf, no_project: bool) -> Result<Self, String> {
        let extension = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        let image = extension.eq_ignore_ascii_case("png");
        if !image && (no_project || !extension.eq_ignore_ascii_case("ntdr")) {
            return Err(super::USAGE.into());
        }
        if !path.parent().is_some_and(Path::is_dir) {
            return Err("저장 폴더가 없습니다.".into());
        }
        let project = (!no_project).then(|| {
            if image {
                path.with_extension("ntdr")
            } else {
                path.clone()
            }
        });
        let png = if image {
            path
        } else {
            path.with_extension("png")
        };
        let existing = project.as_ref().filter(|p| p.exists());
        let placeholder = existing.is_some_and(|p| p.metadata().is_ok_and(|m| m.len() == 0));
        let owner = if let Some(file) = existing.filter(|_| placeholder) {
            Some(Arc::new(
                LockedProjectFile::reserve_empty(file).map_err(message)?,
            ))
        } else if let Some(file) = existing {
            let (db, owner, _) = ProjectDb::open_owned(file, || Ok(())).map_err(message)?;
            drop(db);
            Some(Arc::new(owner))
        } else {
            None
        };
        let png_before = if owner.is_none() || placeholder {
            read_png(&png)?
        } else {
            None
        };
        if let Some(bytes) = &png_before {
            check_png(bytes)?;
        }
        Ok(Self {
            project,
            png: Some(png),
            owner,
            placeholder,
            png_before,
            warning: None,
        })
    }
    pub(super) fn initial(&self) -> Result<(Vec<u8>, Vec<u8>), String> {
        let Some(owner) = self.owner.as_ref().filter(|_| !self.placeholder) else {
            return Ok((Vec::new(), self.png_before.clone().unwrap_or_default()));
        };
        let mut bytes = Vec::new();
        owner.copy_closed_to(&mut bytes).map_err(message)?;
        let db = MemoryProjectDb::open(&bytes, LIMIT).map_err(message)?;
        check_canvas(db.db().load_canvas_spec().map_err(message)?)?;
        let surface = crate::save_as::current_surface(db.db())?;
        let preview = nyatidraw_png_io::encode_png_bytes(&surface).map_err(message)?;
        Ok((bytes, preview))
    }
    pub(super) fn accept(&mut self, drawing: &AcceptedDrawing) -> Result<(), String> {
        check_png(&drawing.png)?;
        if let Some(path) = &self.project {
            if drawing.ntdr.is_empty() {
                return Err("빈 프로젝트입니다.".into());
            }
            let memory = MemoryProjectDb::open(&drawing.ntdr, LIMIT).map_err(message)?;
            memory.db().load_reopened().map_err(message)?;
            drop(memory);
            let staged = Temporary::write(path, &drawing.ntdr)?;
            let (db, mut locked, _) =
                ProjectDb::open_owned(&staged.0, || Ok(())).map_err(message)?;
            drop(db);
            locked
                .publish_closed(path, self.owner.as_deref())
                .map_err(message)?;
            self.owner = Some(Arc::new(locked));
            self.placeholder = false;
        }
        if let Some(path) = &self.png {
            let publish = || -> Result<(), String> {
                let stage = Temporary::write(path, &drawing.png)?;
                if self.project.is_none() && read_png(path)? != self.png_before {
                    return Err("원본 PNG가 외부에서 변경되었습니다. 덮어쓰지 않았습니다.".into());
                }
                fs::rename(&stage.0, path).map_err(message)
            };
            if self.project.is_some() {
                self.warning = publish()
                    .err()
                    .map(|error| format!("프로젝트 저장 완료 · PNG 내보내기 실패: {error}"));
            } else {
                publish()?;
                self.png_before = Some(drawing.png.clone());
            }
        }
        Ok(())
    }
}

struct Temporary(PathBuf);
impl Temporary {
    fn write(target: &Path, bytes: &[u8]) -> Result<Self, String> {
        let sequence = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(message)?
            .as_nanos();
        let path = target.with_file_name(format!(
            ".nyatidraw-outlink-{}-{sequence}.tmp",
            std::process::id()
        ));
        let mut file = fs::File::create_new(&path).map_err(message)?;
        let staging = Self(path);
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(message)?;
        Ok(staging)
    }
}
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
