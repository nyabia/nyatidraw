use nyatidraw_api::{BrushEffect, BrushMode, DrawingTool, UiProjection};
use nyatidraw_brush::{BrushDab, BrushEvaluator, RoundBrushEvaluator, begin_round_stroke};
use nyatidraw_input::{PenButtons, Point, PointerPhase, PressurePreset, StylusSample};
use nyatidraw_tiles::color::srgb8_to_linear_premultiplied;

pub struct Sample {
    pub color: [u8; 4],
    pub erase: bool,
    pub effect: Option<BrushEffect>,
    pub dabs: Vec<BrushDab>,
}

#[must_use]
pub fn prepare(
    mut preset: nyatidraw_brush::BrushPreset,
    projection: &UiProjection,
    curve: PressurePreset,
) -> Sample {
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
    let effect = match (projection.drawing_tool, projection.brush_settings.mode) {
        (DrawingTool::Brush, BrushMode::Smudge) => Some(BrushEffect::Smudge),
        (DrawingTool::Brush, BrushMode::Blur) => Some(BrushEffect::Blur),
        (DrawingTool::Brush, _) if preset.material.pickup > 0 => Some(BrushEffect::Blend(
            projection.brush_blend_mode,
            srgb8_to_linear_premultiplied(projection.brush_color),
        )),
        _ => None,
    };
    Sample {
        color: srgb8_to_linear_premultiplied(projection.brush_color),
        erase: projection.drawing_tool == DrawingTool::Eraser,
        effect,
        dabs,
    }
}
