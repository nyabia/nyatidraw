use nyatidraw_brush::{BrushPreset, segment_spacing_px};
use nyatidraw_input::{Point, StylusSample, ViewportTransform, mouse_grid};

pub(super) fn refine(
    view: ViewportTransform,
    preset: &BrushPreset,
    samples: &mut [StylusSample],
) -> bool {
    if !(3..=4096).contains(&samples.len()) {
        return false;
    }
    let mut cells = Vec::with_capacity(samples.len());
    for sample in &*samples {
        if sample.viewport_revision != view.revision || sample.device_id != u64::MAX {
            return false;
        }
        let Some(Point { x, y }) = view.document_to_window(sample.position_document) else {
            return false;
        };
        if !mouse_grid::same_grid([0.0; 2], [x, y]) {
            return false;
        }
        cells.push([x.round(), y.round()]);
    }
    if !mouse_grid::reconstruct(&mut cells) {
        return false;
    }

    let mut previous = samples[0];
    let mut estimated_dabs = 1.0;
    for (cell, sample) in cells.iter_mut().zip(&*samples) {
        let [x, y] = *cell;
        let Some(point) = view.window_to_document(Point { x, y }) else {
            return false;
        };
        *cell = [point.x, point.y];
        let distance =
            (point.x - previous.position_document.x).hypot(point.y - previous.position_document.y);
        let spacing = f64::from(segment_spacing_px(preset, previous, *sample));
        let upper = (distance / spacing).ceil() + 1.0;
        estimated_dabs += upper;
        if upper > 4096.0 || estimated_dabs > 32_768.0 {
            return false;
        }
        previous = StylusSample {
            position_document: point,
            ..*sample
        };
    }
    let end = samples.len() - 1;
    for (sample, &[x, y]) in samples[1..end].iter_mut().zip(&cells[1..end]) {
        sample.position_document = Point { x, y };
    }
    true
}
