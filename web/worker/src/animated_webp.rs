use std::{collections::BTreeMap, ops::Range};

use nyatidraw_editor::animation_export::render_frame_rgba8;
use nyatidraw_project_web::WebProject;
use nyatidraw_tiles::color::linear_premultiplied_to_srgb8;
use wasm_bindgen::prelude::*;

const MAX_DISPLAY_PIXELS: u64 = 64_000_000;
const MAX_RESULT_BYTES: usize = 96 * 1024 * 1024;

/// Encodes every timed exposure of a frozen checkpoint, independent of the selected frame.
/// # Errors
/// Rejects invalid or oversized projects and returns no partial animation.
#[wasm_bindgen]
pub fn export_animated_webp(packet: &[u8], looping: bool) -> Result<Vec<u8>, String> {
    let project = nyatidraw_project_web::decode_export_checkpoint(packet)?;
    encode(&project, looping)
}

fn encode(project: &WebProject, looping: bool) -> Result<Vec<u8>, String> {
    let timeline = project
        .animation_timeline()
        .ok_or("애니메이션이 없습니다.")?;
    let frames = timeline.frames();
    let canvas = project.canvas();
    let (width, height) = (canvas.width_px, canvas.height_px);
    if frames.len() < 2 || !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return Err("움직이는 WebP의 캔버스 또는 프레임 수가 올바르지 않습니다.".into());
    }
    if u64::from(width) * u64::from(height) * frames.len() as u64 > MAX_DISPLAY_PIXELS {
        return Err(
            "움직이는 WebP는 모든 프레임을 합쳐 6,400만 픽셀까지 내보낼 수 있습니다.".into(),
        );
    }
    let mut out = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x12\0\0\0".to_vec();
    put_u24(&mut out, width - 1);
    put_u24(&mut out, height - 1);
    out.extend_from_slice(b"ANIM\x06\0\0\0\0\0\0\0"); // Transparent background.
    out.extend_from_slice(&u16::from(!looping).to_le_bytes()); // 0 = forever, 1 = one pass.

    let mut encoded = BTreeMap::<_, Range<usize>>::new();
    for frame in frames {
        let start = out.len();
        reserve(&mut out, 24)?;
        out.extend_from_slice(b"ANMF\0\0\0\0\0\0\0\0\0\0"); // Length placeholder, x=y=0.
        put_u24(&mut out, width - 1);
        put_u24(&mut out, height - 1);
        put_u24(&mut out, frame.duration_ms);
        out.push(2); // Replace the entire canvas, including new transparent pixels.
        if let Some(chunk) = encoded.get(&frame.cel) {
            reserve(&mut out, chunk.len())?;
            out.extend_from_within(chunk.clone());
        } else {
            let mut page = render_frame_rgba8(
                project.snapshot(),
                project.layers(),
                timeline,
                frame.id,
                canvas,
            )
            .map_err(|error| error.to_string())?;
            for pixel in page.pixels.as_chunks_mut::<4>().0 {
                let rgba = [pixel[0], pixel[1], pixel[2], pixel[3]];
                pixel.copy_from_slice(&linear_premultiplied_to_srgb8(rgba).unwrap_or([0; 4]));
            }
            // The locked encoder without metadata writes one padded VP8L chunk after RIFF/WEBP.
            let mut still = Vec::new();
            image_webp::WebPEncoder::new(&mut still)
                .encode(&page.pixels, width, height, image_webp::ColorType::Rgba8)
                .map_err(|error| error.to_string())?;
            let chunk = &still[12..];
            reserve(&mut out, chunk.len())?;
            let offset = out.len();
            out.extend_from_slice(chunk);
            encoded.insert(frame.cel, offset..out.len());
        }
        let chunk_size = u32::try_from(out.len() - start - 8).map_err(|e| e.to_string())?;
        out[start + 4..start + 8].copy_from_slice(&chunk_size.to_le_bytes());
    }
    let riff_size = u32::try_from(out.len() - 8).map_err(|e| e.to_string())?;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Ok(out)
}

fn put_u24(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes()[..3]);
}

fn reserve(out: &mut Vec<u8>, additional: usize) -> Result<(), String> {
    let required = out.len() + additional;
    if required > MAX_RESULT_BYTES {
        return Err(
            "움직이는 WebP 결과가 96 MiB를 넘습니다. 크기 또는 프레임 수를 줄여주세요.".into(),
        );
    }
    if required > out.capacity() {
        let capacity = (out.capacity() * 2).min(MAX_RESULT_BYTES).max(required);
        out.try_reserve_exact(capacity - out.len())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::encode;
    use nyatidraw_api::{AnimationCommand, CanvasSpec};
    use nyatidraw_project_web::WebProject;
    use nyatidraw_web_core::WebDocument;

    #[test]
    fn fhd_seven_frame_project_reaches_animated_webp_encoder() {
        let canvas = CanvasSpec {
            width_px: 1920,
            height_px: 1080,
            pixels_per_inch: 96,
        };
        let mut document = WebDocument::new_with_white_background(canvas).unwrap();
        document
            .apply_animation_command(AnimationCommand::Enable)
            .unwrap();
        let first = document.active_frame().unwrap();
        for _ in 2..=7 {
            document
                .apply_animation_command(AnimationCommand::Duplicate(first))
                .unwrap();
        }
        let project = WebProject::from_document(document);
        let output = encode(&project, false).unwrap();
        assert_eq!(&output[..4], b"RIFF");
        assert_eq!(&output[8..12], b"WEBP");
        assert!(output.windows(4).any(|chunk| chunk == b"ANIM"));
    }
}
