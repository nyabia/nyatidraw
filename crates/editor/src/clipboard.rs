use std::io::Cursor;

use image::{ImageDecoder as _, ImageFormat, ImageReader};
use nyatidraw_api::RasterImport;
use nyatidraw_paint_cpu::{EditLimits, RasterFragment};
use nyatidraw_tiles::color::srgb8_to_linear_premultiplied;

/// # Errors
/// Rejects unsupported or oversized clipboard data before starting an edit.
pub fn decode(bytes: &[u8], project_epoch: u64, max_edge: u32) -> Result<RasterImport, String> {
    let (size, pixels) = decode_pixels(bytes, max_edge)?;
    Ok(RasterImport {
        project_epoch,
        name: "붙여넣기".into(),
        size,
        pixels: pixels.into(),
    })
}

/// # Errors
/// Returns an error for unsupported profiles, formats or allocation limits.
pub fn decode_pixels(bytes: &[u8], max_edge: u32) -> Result<([u32; 2], Vec<u8>), String> {
    if bytes.len() > 128 * 1024 * 1024 {
        return Err("클립보드 이미지가 너무 큽니다.".into());
    }
    let format =
        image::guess_format(bytes).map_err(|_| "클립보드의 그림 형식을 읽을 수 없습니다.")?;
    match format {
        ImageFormat::Png => {
            let image = nyatidraw_png_io::decode_png_surface(
                bytes,
                EditLimits::default().max_pixels,
                max_edge,
            )
            .map_err(|e| e.to_string())?;
            Ok(([image.width, image.height], image.pixels))
        }
        ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Tiff | ImageFormat::Bmp => {
            decode_bitmap(bytes, format, max_edge)
        }
        _ => Err("이 그림은 PNG로 복사해 주세요.".into()),
    }
}

fn decode_bitmap(
    bytes: &[u8],
    format: ImageFormat,
    max_edge: u32,
) -> Result<([u32; 2], Vec<u8>), String> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(EditLimits::default().max_workspace_bytes);
    limits.max_image_width = Some(max_edge);
    limits.max_image_height = Some(max_edge);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions();
    let size = [width, height];
    RasterFragment::byte_len([0, 0], size).map_err(|_| "클립보드 이미지가 너무 큽니다.")?;
    if decoder.icc_profile().map_err(|e| e.to_string())?.is_some() {
        return Err("색 프로파일이 있는 그림은 sRGB PNG로 변환한 뒤 붙여넣으세요.".into());
    }
    let mut pixels = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| e.to_string())?
        .into_rgba8()
        .into_raw();
    for rgba in pixels.as_chunks_mut::<4>().0 {
        *rgba = srgb8_to_linear_premultiplied(*rgba);
    }
    Ok((size, pixels))
}
