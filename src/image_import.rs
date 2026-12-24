use std::{io::Read, path::Path};

use nyatidraw_api::RasterImport;

const MAX_IMPORT_BYTES: u64 = 72 * 1024 * 1024;

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err("이미지는 최대 72 MiB까지 가져올 수 있습니다.".into());
    }
    Ok(bytes)
}

pub(crate) fn decode_import(path: &Path, project_epoch: u64) -> Result<RasterImport, String> {
    let bytes = read_bounded(path)?;
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let surface = nyatidraw_png_io::decode_png_surface(
        &bytes,
        nyatidraw_paint_cpu::EditLimits::default().max_pixels,
        u32::MAX,
    )
    .map_err(|e| e.to_string())?;
    Ok(RasterImport {
        project_epoch,
        name,
        size: [surface.width, surface.height],
        pixels: surface.pixels.into(),
    })
}

#[cfg(unix)]
pub(crate) fn decode_clipboard(
    item: gpui_kit::ClipboardItem,
    epoch: u64,
) -> Result<RasterImport, String> {
    use gpui_kit::ClipboardEntry;
    let mut path = None;
    for entry in item.entries {
        match entry {
            ClipboardEntry::Image(image) => {
                return nyatidraw_editor::clipboard::decode(&image.bytes, epoch, u32::MAX);
            }
            ClipboardEntry::ExternalPaths(paths) if paths.0.len() == 1 => {
                path = paths.0.into_iter().next();
            }
            _ => {}
        }
    }
    if let Some(path) = path {
        let bytes = read_clipboard_file(&path)?;
        return nyatidraw_editor::clipboard::decode(&bytes, epoch, u32::MAX);
    }
    Err("클립보드에 붙여넣을 그림이 없습니다.".into())
}

pub(crate) fn read_clipboard_file(path: &Path) -> Result<Vec<u8>, String> {
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return Err("로컬 이미지 파일 한 개를 복사하세요.".into());
    }
    if !matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp"
    ) || !path.is_absolute()
        || !path.is_file()
    {
        return Err("그림 파일 한 개를 복사하세요.".into());
    }
    read_bounded(path)
}
