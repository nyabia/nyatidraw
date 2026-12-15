//! Disposable, bounded brush preview using the selected engine and CPU renderer.
//! Never admitted to the editor, project, history, or recent-size list.
use std::collections::BTreeMap;

use nyatidraw_api::{DrawingTool, LayerId, UiProjection};
use nyatidraw_brush::{BrushDab, BrushEvaluator, RoundBrushEvaluator, begin_round_stroke};
use nyatidraw_input::{PenButtons, Point, PointerPhase, PressurePreset, StylusSample};
use nyatidraw_paint_cpu::{CpuCanvas, PremultipliedRgba8, wet::WetStroke};
use nyatidraw_tiles::{FlattenedRgba8, TILE_EDGE, TileKey, color::srgb8_to_linear_premultiplied};

const WIDTH: u32 = 160;
const HEIGHT: u32 = 48;

/// Renders an isolated exemplar stroke for the tool properties panel.
///
/// # Errors
/// Returns an error if the preview pixels cannot be encoded as PNG.
pub fn render(
    mut preset: nyatidraw_brush::BrushPreset,
    projection: &UiProjection,
    curve: PressurePreset,
) -> Result<std::sync::Arc<str>, String> {
    // A display thumbnail, not a 1:1 ruler. Bound allocations and raster work.
    preset.size_px = preset.size_px.min(26.0);
    let sample = |index: u32| {
        let t = f64::from(index) / 48.0;
        #[allow(clippy::cast_possible_truncation)]
        let pressure = (0.015 + 0.985 * (t * std::f64::consts::PI).sin()) as f32;
        StylusSample {
            sequence: u64::from(index),
            timestamp_ns: u64::from(index) * 4_000_000,
            device_id: 0,
            phase: if index == 0 {
                PointerPhase::Begin
            } else if index == 48 {
                PointerPhase::End
            } else {
                PointerPhase::Move
            },
            position_document: Point {
                x: 15.0 + t * 130.0,
                y: 24.0 + (t * std::f64::consts::TAU).sin() * 6.0,
            },
            pressure: curve.map(pressure),
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons(0),
            eraser: false,
            viewport_revision: 0,
        }
    };
    let mut evaluator = RoundBrushEvaluator::default();
    let mut dabs = Vec::new();
    let mut stroke = begin_round_stroke(&mut evaluator, &preset, sample(0), &mut dabs);
    let samples: Vec<_> = (1..=48).map(sample).collect();
    evaluator.push(&mut stroke, &samples, &mut dabs);
    evaluator.end(stroke, &mut dabs);
    let pixels = if projection.drawing_tool == DrawingTool::Brush
        && let Some(mut wet) = WetStroke::new(projection.brush_settings.mode)
    {
        wet_sample(&mut wet, &dabs)?
    } else if projection.drawing_tool == DrawingTool::Eraser {
        let mut surface =
            CpuCanvas::from_rgba8_premultiplied(WIDTH, HEIGHT, [32, 32, 32, 255].repeat(160 * 48))
                .map_err(|e| format!("brush-preview:{e:?}"))?;
        surface.erase_dabs(&dabs);
        surface.into_rgba8_premultiplied()
    } else {
        let mut surface = CpuCanvas::new(WIDTH, HEIGHT);
        let [r, g, b, a] = srgb8_to_linear_premultiplied(projection.brush_color);
        surface.apply_dabs(&dabs, PremultipliedRgba8::new(r, g, b, a));
        surface.into_rgba8_premultiplied()
    };
    let pixels = FlattenedRgba8 {
        origin_x: 0,
        origin_y: 0,
        width: WIDTH,
        height: HEIGHT,
        pixels,
    };
    let png =
        nyatidraw_png_io::encode_png_bytes(&pixels).map_err(|e| format!("brush-preview:{e}"))?;
    crate::preview::png_data_uri(&png, 64 * 1024, "brush")
}

fn wet_sample(wet: &mut WetStroke, dabs: &[BrushDab]) -> Result<Vec<u8>, String> {
    let key = |x| TileKey {
        layer: LayerId(0),
        x,
        y: 0,
        mip: 0,
    };
    let cold = srgb8_to_linear_premultiplied([28, 85, 154, 255]);
    let warm = srgb8_to_linear_premultiplied([249, 167, 73, 255]);
    let mut tiles = BTreeMap::from([
        (
            key(0),
            (0..TILE_EDGE * TILE_EDGE)
                .flat_map(|i| {
                    let x = i % TILE_EDGE;
                    if x < 72 || (80..88).contains(&x) {
                        cold
                    } else {
                        warm
                    }
                })
                .collect::<Vec<_>>(),
        ),
        (key(1), warm.repeat((TILE_EDGE * TILE_EDGE) as usize)),
    ]);
    let _ = wet
        .paint(LayerId(0), dabs, false, None, |_| None, &mut tiles)
        .map_err(|e| format!("brush-preview:{e:?}"))?;
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        let offset = (y * TILE_EDGE * 4) as usize;
        pixels.extend_from_slice(&tiles[&key(0)][offset..offset + (TILE_EDGE * 4) as usize]);
        pixels.extend_from_slice(
            &tiles[&key(1)][offset..offset + ((WIDTH - TILE_EDGE) * 4) as usize],
        );
    }
    Ok(pixels)
}
