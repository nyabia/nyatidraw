use std::{io::Read, path::Path};

use nyatidraw_api::{LayerId, RasterImport};

const MAX_PNG_BYTES: u64 = 72 * 1024 * 1024;

pub(crate) fn decode_import(path: &Path, project_epoch: u64) -> Result<RasterImport, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_PNG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_PNG_BYTES {
        return Err("PNG 파일은 최대 72 MiB까지 가져올 수 있습니다.".into());
    }
    let imported = nyatidraw_png_io::decode_png_bytes(
        &bytes,
        LayerId(1),
        nyatidraw_paint_cpu::EditLimits::default().max_pixels,
    )
    .map_err(|e| e.to_string())?;
    let surface = imported
        .tiles
        .crop_base_layer_rgba8_to_canvas(LayerId(1), imported.canvas)
        .map_err(|e| format!("{e:?}"))?;
    Ok(RasterImport {
        project_epoch,
        name: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        size: [surface.width, surface.height],
        pixels: surface.pixels.into(),
    })
}
