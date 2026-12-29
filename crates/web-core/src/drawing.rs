#[cfg(not(target_arch = "wasm32"))]
mod headless;
use nyatidraw_api::BrushEffect;

use nyatidraw_brush::{
    BrushDab, BrushEvaluator, LiveDabLimits, RoundBrushStroke, begin_round_stroke,
};
use nyatidraw_input::{PenButtons, Point, PointerPhase, StrokePath, StrokePathError, StylusSample};

use crate::{
    Artwork, BrushPreset, BrushSettings, CanvasUpdate, MAX_COORDINATE, StrokePoint, WebDocument,
    WebError, WebTool, difference, srgb8_to_linear_premultiplied,
};

mod ink;
pub use ink::InkBatch;

const MAX_DABS_PER_UPDATE: u32 = 2048;
const MAX_SAMPLES_PER_STROKE: u64 = 65_536;
const MAX_DABS_PER_STROKE: usize = 262_144;
const MAX_UPDATE_RASTER_WORK: f64 = 24_000_000.0;
const MAX_UPDATE_TILES: usize = 384;

pub(super) struct ActiveStroke {
    pub(super) before: Artwork,
    evaluation: StrokeEvaluation,
    ink: Option<ink::InkFootprint>,
    color: [u8; 4],
    #[cfg(not(target_arch = "wasm32"))]
    previous_dab: Option<BrushDab>,
    erase: bool,
    alpha_locked: bool,
    mask: Option<nyatidraw_document::LayerMask>,
    mask_work: nyatidraw_paint_cpu::MaskStrokeBudget,
    effect: Option<BrushEffect>,
    wet_work: nyatidraw_paint_cpu::wet::WetBudget,
    selection: Option<std::sync::Arc<nyatidraw_paint_cpu::SelectionMask>>,
}

struct StrokeEvaluation {
    token: Option<RoundBrushStroke>,
    path: StrokePath,
    last: StylusSample,
    evaluated_samples: usize,
}

impl WebDocument {
    #[must_use]
    pub fn brush_preset(&self) -> BrushPreset {
        Self::preset_for(self.tool, self.brush_settings())
    }

    #[must_use]
    pub fn preview_brush_preset(values: nyatidraw_api::BrushPresetValues) -> BrushPreset {
        use nyatidraw_api::{DrawingTool, PencilTemplate};
        let tool = match (values.tool, values.pencil_template) {
            (DrawingTool::Pencil, PencilTemplate::Mechanical2H) => WebTool::Pencil2H,
            (DrawingTool::Pencil, PencilTemplate::Graphite2B) => WebTool::Pencil2B,
            (DrawingTool::Brush, _) if values.settings.mode.is_wet() => WebTool::Smudge,
            (DrawingTool::Brush, _) => WebTool::SoftBrush,
            (DrawingTool::Eraser, _) => WebTool::Eraser,
            _ => WebTool::Pen,
        };
        Self::preset_for(
            tool,
            BrushSettings::from_protocol(values.size_tenths, values.opacity_u16, values.settings)
                .normalized_for(tool),
        )
    }

    fn preset_for(tool: WebTool, settings: BrushSettings) -> BrushPreset {
        Self::base_preset(tool, settings).with_material(settings.material)
    }

    fn base_preset(tool: WebTool, settings: BrushSettings) -> BrushPreset {
        use nyatidraw_brush::ArtistTip;
        let mut preset = tool.preset();
        if settings.mode == crate::BrushMode::Coloring {
            preset.id = nyatidraw_brush::BrushPresetId(21);
            preset.flow = 1.0;
            preset.hardness = 1.0;
            preset.opacity_pressure = false;
        } else {
            preset.hardness = settings.hardness;
            preset.opacity_pressure = settings.opacity_pressure;
        }
        let mut preset = BrushPreset {
            material: settings.material,
            size_px: settings.size_px,
            opacity: settings.opacity,
            size_pressure: settings.size_pressure,
            size_min_ratio: f32::from(settings.size_minimum_u16) / f32::from(u16::MAX),
            opacity_min_ratio: f32::from(settings.opacity_minimum_u16) / f32::from(u16::MAX),
            ..preset
        };
        if !matches!(tool, WebTool::Pencil2H | WebTool::Pencil2B) {
            preset = preset.with_wide_round_spacing();
        }
        if settings.mode.is_wet() {
            return ArtistTip::Wet.configure(preset);
        }
        if settings.legacy_tip {
            if matches!(tool, WebTool::Pencil2H | WebTool::Pencil2B) {
                preset.engine_version = nyatidraw_brush::CONTINUOUS_PENCIL_ENGINE_VERSION;
            }
            return preset;
        }
        match tool {
            WebTool::Pencil2H | WebTool::Pencil2B => preset,
            WebTool::Pen => ArtistTip::InkPen.configure(preset),
            WebTool::Eraser => ArtistTip::Eraser.configure(preset),
            WebTool::SoftBrush if settings.mode == crate::BrushMode::Coloring => {
                ArtistTip::HardRound.configure(preset)
            }
            WebTool::SoftBrush => ArtistTip::SoftRound.configure(preset),
            WebTool::Smudge => ArtistTip::Wet.configure(preset),
        }
    }

    fn capture_stroke(
        &mut self,
        point: StrokePoint,
        scale: f64,
    ) -> Result<Vec<BrushDab>, WebError> {
        if self.stroke.is_some() {
            self.cancel_stroke();
            return Err(WebError::StrokeInProgress);
        }
        self.require_idle()?;
        let mut sample = make_sample(point, 1, PointerPhase::Begin)?;
        let wet = match self.brush_settings().mode {
            crate::BrushMode::Smudge => Some(BrushEffect::Smudge),
            crate::BrushMode::Blur => Some(BrushEffect::Blur),
            _ => None,
        };
        let mask_target = matches!(
            self.raster_target(),
            nyatidraw_api::RasterEditTarget::Mask { .. }
        );
        if wet.is_some() && mask_target {
            return Err(WebError::EditRejected(
                "문지르기와 흐리기는 레이어의 이미지 대상을 선택한 뒤 사용하세요.".into(),
            ));
        }
        let color = srgb8_to_linear_premultiplied(self.foreground);
        let effect = if self.tool == WebTool::SoftBrush
            && !mask_target
            && (self.brush_blend_mode() != nyatidraw_api::LayerBlendMode::Normal
                || self.brush_settings().material.pickup > 0)
            && wet.is_none()
        {
            Some(BrushEffect::Blend(self.brush_blend_mode(), color))
        } else {
            wet
        };
        let layer = self
            .render_layers()
            .raster(self.active_layer())
            .ok_or(WebError::InvalidLayer)?;
        let mask = mask_target.then_some(layer.mask).flatten();
        if !layer.visible
            || layer.locked
            || (mask.is_none() && layer.alpha_locked && self.tool == WebTool::Eraser)
        {
            return Err(WebError::LayerUnavailable);
        }
        let visible = nyatidraw_document::composition_scope_nodes(
            self.render_layers().root(),
            nyatidraw_document::CompositionScope::Solo(self.solo.unwrap_or(
                nyatidraw_api::LayerTreeNodeId::Group(self.render_layers().root_id()),
            )),
        );
        if !visible.contains(&nyatidraw_api::LayerTreeNodeId::Raster(self.active_layer())) {
            return Err(WebError::LayerUnavailable);
        }
        sample.eraser = self.tool == WebTool::Eraser;
        let alpha_locked = mask.is_none() && layer.alpha_locked;
        let preset = self.brush_preset();
        let mut path = StrokePath::with_scale(self.brush_settings().smoothing, scale);
        let evaluated = path.process(sample).map_err(path_error)?;
        let sample = evaluated.as_slice()[0];
        let mut dabs = Vec::with_capacity(1);
        let token = begin_round_stroke(&mut self.evaluator, &preset, sample, &mut dabs);
        let evaluation = StrokeEvaluation {
            token: Some(token),
            path,
            last: sample,
            evaluated_samples: 1,
        };
        self.stroke = Some(ActiveStroke {
            before: self.artwork.clone(),
            evaluation,
            ink: None,
            color,
            #[cfg(not(target_arch = "wasm32"))]
            previous_dab: None,
            erase: sample.eraser,
            alpha_locked,
            mask,
            mask_work: nyatidraw_paint_cpu::MaskStrokeBudget::default(),
            effect,
            wet_work: nyatidraw_paint_cpu::wet::WetBudget::default(),
            selection: self.selection.clone(),
        });
        Ok(dabs)
    }

    fn end_active_stroke(&mut self) -> Result<CanvasUpdate, WebError> {
        let stroke = self.stroke.take().ok_or(WebError::NoStroke)?;
        let update = difference(&stroke.before, &self.artwork, true);
        if update.committed {
            self.redo.clear();
            self.undo.push_back(stroke.before);
            self.trim_history();
        }
        Ok(update)
    }

    /// Restores the pre-stroke snapshot without changing history/tool preferences.
    pub fn cancel_stroke(&mut self) -> CanvasUpdate {
        let Some(stroke) = self.stroke.take() else {
            return CanvasUpdate::default();
        };
        if stroke.ink.is_some() {
            return CanvasUpdate::default();
        }
        let update = difference(&self.artwork, &stroke.before, false);
        self.artwork = stroke.before;
        update
    }

    /// Samples composed artwork, including outside-page pixels, without checkerboard.
    /// # Errors
    /// Rejects points outside the bounded web drawing coordinate range.
    pub fn sample_rgba8(&self, x: i32, y: i32) -> Result<[u8; 4], WebError> {
        if f64::from(x).abs() > MAX_COORDINATE || f64::from(y).abs() > MAX_COORDINATE {
            return Err(WebError::InvalidInput);
        }
        let pixel = nyatidraw_paint_cpu::sample_display_pixel(
            self.snapshot(),
            self.render_layers(),
            [x, y],
            self.solo,
        )
        .map_err(|_| WebError::InvalidPixels)?;
        Ok(crate::linear_premultiplied_to_srgb8(pixel).unwrap_or([0; 4]))
    }

    fn evaluate_next(
        &mut self,
        point: StrokePoint,
        phase: PointerPhase,
    ) -> Result<Vec<BrushDab>, WebError> {
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        let mut dabs = Vec::new();
        let evaluated = stroke
            .evaluation
            .append(&mut self.evaluator, point, phase, &mut dabs)?;
        if phase == PointerPhase::End {
            let token = stroke.evaluation.token.take().ok_or(WebError::NoStroke)?;
            self.evaluator.end(token, &mut dabs);
            self.finish_smudge(evaluated, &mut dabs)?;
        }
        Ok(dabs)
    }

    fn finish_smudge(
        &self,
        endpoint: StylusSample,
        dabs: &mut Vec<BrushDab>,
    ) -> Result<(), WebError> {
        if self.ink_effect() == Some(BrushEffect::Smudge)
            && dabs
                .last()
                .is_none_or(|dab| dab.center != endpoint.position_document)
        {
            if dabs.len() >= MAX_DABS_PER_UPDATE as usize {
                return Err(WebError::LimitExceeded);
            }
            dabs.push(nyatidraw_brush::dab_for(&self.brush_preset(), endpoint));
        }
        Ok(())
    }
}

impl StrokeEvaluation {
    fn append(
        &mut self,
        evaluator: &mut nyatidraw_brush::RoundBrushEvaluator,
        point: StrokePoint,
        phase: PointerPhase,
        dabs: &mut Vec<BrushDab>,
    ) -> Result<StylusSample, WebError> {
        if self.last.sequence >= MAX_SAMPLES_PER_STROKE {
            return Err(WebError::LimitExceeded);
        }
        let mut sample = make_sample(point, self.last.sequence + 1, phase)?;
        sample.eraser = self.last.eraser;
        let evaluated = self.path.process(sample).map_err(path_error)?;
        self.evaluated_samples += evaluated.as_slice().len();
        if self.evaluated_samples as u64 > MAX_SAMPLES_PER_STROKE {
            return Err(WebError::LimitExceeded);
        }
        let token = self.token.as_mut().ok_or(WebError::NoStroke)?;
        for evaluated in evaluated.as_slice() {
            let remaining = u64::from(MAX_DABS_PER_UPDATE).saturating_sub((dabs.len()) as u64);
            evaluator.push_live(
                token,
                &[*evaluated],
                dabs,
                LiveDabLimits {
                    per_segment: remaining,
                    per_stroke: MAX_DABS_PER_STROKE as u64,
                },
            );
            if token.is_discontinuous() {
                return Err(WebError::LimitExceeded);
            }
        }
        self.last = sample;
        Ok(evaluated.as_slice().last().copied().unwrap_or(sample))
    }
}

fn path_error(error: StrokePathError) -> WebError {
    match error {
        StrokePathError::SampleBudgetExceeded => WebError::LimitExceeded,
        StrokePathError::NonFinitePosition
        | StrokePathError::InvalidContinuity
        | StrokePathError::InvalidScale => WebError::InvalidInput,
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn make_sample(
    point: StrokePoint,
    sequence: u64,
    phase: PointerPhase,
) -> Result<StylusSample, WebError> {
    if !point.x.is_finite()
        || !point.y.is_finite()
        || point.x.abs() > MAX_COORDINATE
        || point.y.abs() > MAX_COORDINATE
        || point
            .tilt
            .is_some_and(|axes| axes.iter().any(|v| !(-90.0..=90.0).contains(v)))
        || !point.pressure.is_finite()
        || !(0.0..=1.0).contains(&point.pressure)
        || !point.time_ms.is_finite()
        || !(0.0..=1.0e12).contains(&point.time_ms)
    {
        return Err(WebError::InvalidInput);
    }
    Ok(StylusSample {
        sequence,
        timestamp_ns: (point.time_ms * 1_000_000.0) as u64,
        device_id: 1,
        phase,
        position_document: Point {
            x: point.x,
            y: point.y,
        },
        pressure: point.pressure,
        tilt: point.tilt,
        twist_radians: None,
        tangential_pressure: None,
        buttons: PenButtons::default(),
        eraser: false,
        viewport_revision: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TILE_BYTE_LEN, TileKey};
    use nyatidraw_input::ViewportTransform;

    fn stroke_view(zoom: f64) -> ViewportTransform {
        ViewportTransform {
            revision: 1,
            window_origin_physical: Point { x: 0.0, y: 0.0 },
            physical_size: [640, 480],
            dpi_scale: 1.25,
            pan: Point { x: 0.375, y: 0.625 },
            zoom,
            rotation_radians: 0.0,
            mirrored_horizontal: false,
        }
    }

    fn stroke_samples(fine: bool) -> impl Iterator<Item = StrokePoint> {
        (0..=40).map(move |i| StrokePoint {
            tilt: None,
            x: 16.0 + 8.0 * f64::from(i),
            y: if fine && i == 23 {
                40.25
            } else {
                (2.0 + f64::from(i) / 8.0).round() * 8.0
            },
            pressure: 1.0,
            time_ms: f64::from(i),
        })
    }

    fn stroke_document() -> WebDocument {
        let mut doc = WebDocument::import_rgba8(352, 80, &vec![0; 352 * 80 * 4]).unwrap();
        doc.select_tool(WebTool::Pen).unwrap();
        doc.set_brush_settings(crate::BrushSettings {
            smoothing: 0,
            size_px: 3.0,
            ..doc.brush_settings()
        })
        .unwrap();
        doc
    }

    #[test]
    fn repeated_tail_evaluation_cannot_change_settled_or_last_visible_dabs() {
        for (tool, size_px, pressure) in [
            (WebTool::Pencil2B, 3.0, 0.75),
            (WebTool::SoftBrush, 512.0, 0.75),
            (WebTool::SoftBrush, 2_000.0, 1.0),
            (WebTool::Eraser, 2_000.0, 1.0),
            (WebTool::Smudge, 96.0, 0.75),
        ] {
            let make = || {
                let mut doc = stroke_document();
                doc.select_tool(tool).unwrap();
                doc.set_brush_settings(crate::BrushSettings {
                    smoothing: 100,
                    size_px,
                    opacity: 0.35,
                    ..doc.brush_settings()
                })
                .unwrap();
                doc
            };
            let mut framed = make();
            let mut uninterrupted = make();
            let view = stroke_view(0.16);
            let point = |i: u32| StrokePoint {
                tilt: None,
                x: -10.25 + f64::from(i) / view.zoom,
                y: 31.75 + (f64::from(i) / 6.0).round() / view.zoom,
                pressure,
                time_ms: f64::from(i) * 8.0,
            };
            for doc in [&mut framed, &mut uninterrupted] {
                doc.begin_ink(point(0), view).unwrap();
            }
            let mut preview = Vec::new();
            let mut visible = false;
            let mut tail_only = false;
            for i in 1..=64 {
                let frame = framed.move_ink(point(i)).unwrap();
                let baseline = uninterrupted.move_ink(point(i)).unwrap();
                assert_eq!(frame.dabs, baseline.dabs);
                if frame.preview_changed {
                    tail_only |= frame.dabs.is_empty();
                    framed.preview_ink(&mut preview).unwrap();
                    visible |= !preview.is_empty();
                }
            }
            assert!(tail_only && visible, "missing live tail for {tool:?}");
            let last = point(64);
            let end = framed.end_ink(last).unwrap();
            assert_eq!(end.dabs, uninterrupted.end_ink(last).unwrap().dabs);
            assert_eq!(end.dabs, preview, "stationary release moved {tool:?}");
            assert_eq!(framed.preview_ink(&mut preview), Err(WebError::NoStroke));
            assert_eq!(preview, []);
            framed.cancel_stroke();
            assert_eq!(framed.history_len(), 0);
            assert!(framed.snapshot().is_empty());
        }
    }

    #[test]
    fn short_smudge_stays_visible_when_a_stationary_move_settles_the_path() {
        let start = StrokePoint {
            tilt: None,
            x: 127.5,
            y: 12.5,
            pressure: 1.0,
            time_ms: 0.0,
        };
        let tip = StrokePoint {
            x: 128.5,
            time_ms: 8.0,
            ..start
        };
        for smoothing in [0, 1, 100] {
            let mut doc = stroke_document();
            doc.select_tool(WebTool::Smudge).unwrap();
            doc.set_brush_settings(crate::BrushSettings {
                mode: crate::BrushMode::Smudge,
                size_px: 96.0,
                smoothing,
                ..doc.brush_settings()
            })
            .unwrap();
            doc.begin_ink(start, stroke_view(1.0)).unwrap();
            let mut preview = Vec::new();
            for point in [
                tip,
                StrokePoint {
                    time_ms: 16.0,
                    ..tip
                },
            ] {
                let batch = doc.move_ink(point).unwrap();
                assert_eq!(batch.dabs, []);
                assert!(batch.preview_changed);
                doc.preview_ink(&mut preview).unwrap();
                assert_eq!(preview.len(), 1);
                assert_eq!(preview[0].center, Point { x: tip.x, y: tip.y });
            }
            let end = doc
                .end_ink(StrokePoint {
                    time_ms: 24.0,
                    ..tip
                })
                .unwrap();
            assert_eq!(end.dabs, preview);
        }
    }

    #[test]
    fn renderer_batches_preserve_pressure_and_the_full_preview_without_a_mouse_rewrite() {
        for (tool, mouse, smoothing) in [
            (WebTool::Pen, true, 0),
            (WebTool::Pen, true, 1),
            (WebTool::Pen, true, 100),
            (WebTool::Pencil2B, false, 1),
            (WebTool::Pencil2H, false, 1),
            (WebTool::SoftBrush, false, 1),
        ] {
            let make = || {
                let mut doc = stroke_document();
                doc.select_tool(tool).unwrap();
                doc.set_brush_settings(crate::BrushSettings {
                    smoothing,
                    ..doc.brush_settings()
                })
                .unwrap();
                doc
            };
            let mut reference = make();
            let mut ink = make();
            let mut rendered = make();
            let view = stroke_view(0.16);
            let mut samples = stroke_samples(!mouse).zip(0_u8..).map(|(mut p, i)| {
                if !mouse {
                    p.pressure = 0.25 + f32::from(i) / 80.0;
                    p.x -= 64.0;
                }
                p
            });
            let begin = samples.next().unwrap();
            reference.begin_stroke_at_scale(begin, view.zoom).unwrap();
            let batch = ink.begin_ink(begin, view).unwrap();
            // Use the existing reference rasterizer as an independent consumer
            // of the emitted batches, not as part of the ink transaction.
            rendered.capture_stroke(begin, view.zoom).unwrap();
            rendered.paint_dabs(&batch.dabs).unwrap();
            let mut tail = Vec::new();
            for point in samples.by_ref().take(39) {
                reference.move_stroke(point).unwrap();
                let batch = ink.move_ink(point).unwrap();
                if batch.preview_changed {
                    ink.preview_ink(&mut tail).unwrap();
                }
                rendered.paint_dabs(&batch.dabs).unwrap();
            }
            assert_eq!(reference.snapshot(), rendered.snapshot());
            let end = samples.next().unwrap();
            reference.end_stroke(end).unwrap();
            let batch = ink.end_ink(end).unwrap();
            rendered.paint_dabs(&batch.dabs).unwrap();
            assert_eq!(reference.snapshot(), rendered.snapshot());
            assert!(ink.snapshot().is_empty());
            assert!(ink.is_drawing());
            assert_eq!(ink.undo(), Err(WebError::StrokeInProgress));
            let tiles = rendered
                .snapshot()
                .iter()
                .map(|(key, tile)| (key, tile.pixels().to_vec()))
                .collect();
            assert!(ink.accept_ink(tiles).unwrap().committed);
            assert_eq!(ink.snapshot(), reference.snapshot());
            assert_eq!(ink.accept_ink(Vec::new()), Err(WebError::NoStroke));
            assert_eq!(ink.undo_len(), 1);
            ink.undo().unwrap();
            assert!(ink.snapshot().is_empty());
            ink.redo().unwrap();
            assert_eq!(ink.snapshot(), reference.snapshot());
        }
    }

    #[test]
    fn invalid_or_cancelled_readback_never_publishes_a_partial_edit_or_loses_redo() {
        let mut doc = stroke_document();
        let point = StrokePoint {
            x: 0.0,
            ..stroke_samples(false).next().unwrap()
        };
        doc.begin_stroke(point).unwrap();
        doc.end_stroke(point).unwrap();
        doc.undo().unwrap();
        let key = TileKey {
            layer: doc.active_layer(),
            x: 0,
            y: 0,
            mip: 0,
        };
        let other = TileKey { x: -1, ..key };
        let valid = || vec![255; TILE_BYTE_LEN];
        let mut malformed = valid();
        malformed[TILE_BYTE_LEN - 1] = 254;
        doc.begin_ink(point, stroke_view(1.0)).unwrap();
        doc.end_ink(point).unwrap();
        assert_eq!(
            doc.accept_ink(vec![(key, valid())]),
            Err(WebError::InvalidPixels)
        );
        assert!(doc.snapshot().is_empty());
        assert!(doc.can_redo());
        for bad in [
            (key, valid()),
            (TileKey { x: 1, ..key }, valid()),
            (TileKey { mip: 1, ..other }, valid()),
            (
                TileKey {
                    layer: crate::LayerId(2),
                    ..other
                },
                valid(),
            ),
            (other, malformed),
            (other, vec![0; TILE_BYTE_LEN - 1]),
        ] {
            doc.begin_ink(point, stroke_view(1.0)).unwrap();
            doc.end_ink(point).unwrap();
            assert_eq!(
                doc.accept_ink(vec![(key, valid()), bad]),
                Err(WebError::InvalidPixels)
            );
            assert!(!doc.is_drawing());
            assert!(doc.snapshot().is_empty());
            assert_eq!((doc.undo_len(), doc.redo_len()), (0, 1));
        }
        doc.begin_ink(point, stroke_view(1.0)).unwrap();
        assert_eq!(doc.end_stroke(point), Err(WebError::NoStroke));
        assert_eq!(
            doc.accept_ink(vec![(key, valid())]),
            Err(WebError::NoStroke)
        );
        doc.end_ink(point).unwrap();
        assert!(doc.move_ink(point).is_err());
        doc.cancel_stroke();
        assert_eq!(
            doc.accept_ink(vec![(key, valid())]),
            Err(WebError::NoStroke)
        );
        assert!(doc.snapshot().is_empty());
        assert!(doc.can_redo());
        doc.begin_ink(point, stroke_view(1.0)).unwrap();
        assert!(
            doc.move_ink(StrokePoint {
                x: f64::NAN,
                ..point
            })
            .is_err()
        );
        assert!(!doc.is_drawing());
        assert!(doc.can_redo());
    }

    #[test]
    fn image_readback_cannot_override_alpha_lock_selection_or_mask_target() {
        let mut doc = WebDocument::import_rgba8(2, 1, &[255; 8]).unwrap();
        let layer = doc.active_layer();
        let point = StrokePoint {
            x: 0.5,
            y: 0.5,
            ..stroke_samples(false).next().unwrap()
        };
        let view = stroke_view(1.0);
        doc.set_layer_alpha_locked(layer, true).unwrap();
        doc.selection = Some(std::sync::Arc::new(
            nyatidraw_paint_cpu::SelectionMask::from_coverage_at([0, 0], [1, 1], &[255]).unwrap(),
        ));
        let before = doc.snapshot().clone();
        let (key, tile) = before.iter().next().unwrap();
        for index in [0, 4] {
            let mut bytes = tile.pixels().to_vec();
            bytes[index..index + 3].fill(0);
            if index == 0 {
                bytes[3] = 0;
            }
            doc.begin_ink(point, view).unwrap();
            doc.end_ink(point).unwrap();
            assert_eq!(
                doc.accept_ink(vec![(key, bytes)]),
                Err(WebError::InvalidPixels)
            );
            assert_eq!(doc.snapshot(), &before);
        }
        let mut recolored = tile.pixels().to_vec();
        recolored[..3].fill(0);
        doc.begin_ink(point, view).unwrap();
        doc.end_ink(point).unwrap();
        assert!(doc.accept_ink(vec![(key, recolored)]).unwrap().committed);
        doc.select_tool(WebTool::Eraser).unwrap();
        assert!(matches!(
            doc.begin_ink(point, view),
            Err(WebError::LayerUnavailable)
        ));
        doc.set_layer_alpha_locked(layer, false).unwrap();
        doc.select_tool(WebTool::Smudge).unwrap();
        doc.begin_ink(point, view).unwrap();
        assert_eq!(doc.ink_effect(), Some(BrushEffect::Smudge));
        doc.cancel_stroke();
        doc.select_tool(WebTool::Pen).unwrap();
        doc.apply_mask_command(nyatidraw_api::MaskCommand::AddRevealAll(layer))
            .unwrap();
        doc.begin_ink(point, view).unwrap();
        doc.end_ink(point).unwrap();
        assert!(doc.ink_mask().is_some());
        assert!(doc.accept_ink(vec![(key, vec![0; TILE_BYTE_LEN])]).is_err());
        assert!(!doc.is_drawing());
    }

    #[test]
    fn eraser_readback_removes_transparent_tiles_without_recording_unchanged_bytes() {
        let mut doc = WebDocument::import_rgba8(1, 1, &[255; 4]).unwrap();
        let before = doc.snapshot().clone();
        let (key, tile) = before.iter().next().unwrap();
        let point = StrokePoint {
            x: 0.5,
            y: 0.5,
            ..stroke_samples(false).next().unwrap()
        };
        doc.select_tool(WebTool::Eraser).unwrap();
        let readback = |pixels| {
            vec![
                (key, pixels),
                (TileKey { x: -1, ..key }, vec![0; TILE_BYTE_LEN]),
                (TileKey { y: -1, ..key }, vec![0; TILE_BYTE_LEN]),
                (
                    TileKey {
                        x: -1,
                        y: -1,
                        ..key
                    },
                    vec![0; TILE_BYTE_LEN],
                ),
            ]
        };
        doc.begin_ink(point, stroke_view(1.0)).unwrap();
        doc.end_ink(point).unwrap();
        assert!(
            !doc.accept_ink(readback(tile.pixels().to_vec()))
                .unwrap()
                .changed
        );
        assert_eq!(doc.history_len(), 0);
        doc.begin_ink(point, stroke_view(1.0)).unwrap();
        doc.end_ink(point).unwrap();
        let update = doc.accept_ink(readback(vec![0; TILE_BYTE_LEN])).unwrap();
        assert_eq!(update.dirty_tiles, vec![key]);
        assert!(doc.snapshot().is_empty());
        doc.undo().unwrap();
        assert_eq!(doc.snapshot(), &before);
    }

    #[test]
    fn corrected_curves_keep_atomic_cancel_undo_and_portable_pixels() {
        for scale in [0.25, 0.5, 1.0, 2.0] {
            let mut doc = WebDocument::import_rgba8(32, 32, &[0; 32 * 32 * 4]).unwrap();
            doc.select_tool(WebTool::Pen).unwrap();
            doc.set_brush_settings(crate::BrushSettings {
                smoothing: 100,
                size_px: 2.0,
                ..doc.brush_settings()
            })
            .unwrap();
            let before = doc.snapshot().clone();
            let begin = StrokePoint {
                tilt: None,
                x: 4.0,
                y: 8.0,
                pressure: 0.5,
                time_ms: 1.0,
            };
            let middle = StrokePoint {
                tilt: None,
                x: 5.0,
                y: 8.3,
                pressure: 0.7,
                time_ms: 5.0,
            };
            let end = StrokePoint {
                tilt: None,
                x: 6.0,
                y: 8.8,
                pressure: 0.8,
                time_ms: 9.0,
            };
            doc.begin_stroke_at_scale(begin, scale).unwrap();
            doc.move_stroke(middle).unwrap();
            doc.cancel_stroke();
            assert_eq!(doc.snapshot(), &before);
            assert_eq!(doc.history_len(), 0);
            doc.begin_stroke_at_scale(begin, scale).unwrap();
            doc.move_stroke(middle).unwrap();
            assert!(doc.end_stroke(StrokePoint { x: f64::NAN, ..end }).is_err());
            assert_eq!(doc.snapshot(), &before);
            assert!(!doc.is_drawing());
            doc.begin_stroke_at_scale(begin, scale).unwrap();
            doc.move_stroke(middle).unwrap();
            doc.end_stroke(end).unwrap();
            assert_eq!(doc.history_len(), 1);
            let painted = doc.export_rgba8().unwrap();
            let bytes = doc.encode_portable().unwrap();
            let reopened = WebDocument::decode_portable(&bytes).unwrap();
            assert_eq!(reopened.export_rgba8().unwrap(), painted);
            doc.undo().unwrap();
            assert_eq!(doc.snapshot(), &before);
            doc.redo().unwrap();
            assert_eq!(doc.export_rgba8().unwrap(), painted);
        }
    }

    #[test]
    fn wet_smudge_shorter_than_dab_spacing_moves_pigment_but_tapping_does_not() {
        let mut pixels = vec![0; 16 * 8 * 4];
        pixels[(4 * 16 + 6) * 4..(4 * 16 + 7) * 4].copy_from_slice(&[255, 0, 0, 255]);
        let mut doc = WebDocument::import_rgba8(16, 8, &pixels).unwrap();
        doc.select_tool(WebTool::Smudge).unwrap();
        doc.set_brush_settings(crate::BrushSettings {
            mode: crate::BrushMode::Smudge,
            size_px: 96.0,
            smoothing: 0,
            hardness: 1.0,
            opacity: 1.0,
            ..doc.brush_settings()
        })
        .unwrap();
        let start = StrokePoint {
            tilt: None,
            x: 6.5,
            y: 4.5,
            pressure: 1.0,
            time_ms: 1.0,
        };
        doc.begin_stroke(start).unwrap();
        assert!(!doc.end_stroke(start).unwrap().committed);
        doc.begin_stroke(start).unwrap();
        assert!(
            doc.end_stroke(StrokePoint {
                x: 8.5,
                time_ms: 2.0,
                ..start
            })
            .unwrap()
            .committed
        );
        assert_eq!(doc.sample_rgba8(8, 4).unwrap(), [255, 0, 0, 255]);
    }

    #[test]
    fn wet_live_pixels_survive_cancel_undo_redo_and_portable_reopen_without_foreground_ink() {
        let mut rgba = vec![0; 160 * 16 * 4];
        for row in rgba.as_chunks_mut::<{ 160 * 4 }>().0 {
            for pixel in row[..128 * 4].as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        for mode in [crate::BrushMode::Smudge, crate::BrushMode::Blur] {
            let mut doc = WebDocument::import_rgba8(160, 16, &rgba).unwrap();
            doc.select_tool(WebTool::SoftBrush).unwrap();
            let dry_settings = crate::BrushSettings {
                mode: crate::BrushMode::Soft,
                size_px: 3.0,
                smoothing: 42,
                ..doc.brush_settings()
            };
            doc.set_brush_settings(dry_settings).unwrap();
            doc.select_tool(WebTool::Smudge).unwrap();
            doc.set_brush_settings(crate::BrushSettings {
                mode,
                size_px: 12.0,
                smoothing: 0,
                hardness: 1.0,
                opacity: 1.0,
                ..doc.brush_settings()
            })
            .unwrap();
            doc.set_foreground([0, 255, 0, 255]);
            let begin = StrokePoint {
                tilt: None,
                x: 126.5,
                y: 8.5,
                pressure: 1.0,
                time_ms: 1.0,
            };
            let end = StrokePoint {
                x: 132.5,
                time_ms: 2.0,
                ..begin
            };
            let before = doc.snapshot().clone();
            for cancel in [true, false] {
                doc.begin_stroke(begin).unwrap();
                doc.move_stroke(end).unwrap();
                let changed = doc.sample_rgba8(128, 8).unwrap();
                assert!(changed[0] > 0 && changed[3] > 0);
                assert_eq!(changed[1], 0);
                if cancel {
                    doc.cancel_stroke();
                    assert_eq!(doc.snapshot(), &before);
                } else {
                    assert!(doc.end_stroke(end).unwrap().committed);
                    let closed = doc.snapshot().clone();
                    doc.undo().unwrap();
                    assert_eq!(doc.snapshot(), &before);
                    doc.redo().unwrap();
                    assert_eq!(doc.snapshot(), &closed);
                    let mut reopened =
                        WebDocument::decode_portable(&doc.encode_portable().unwrap()).unwrap();
                    assert_eq!(reopened.brush_settings(), doc.brush_settings());
                    reopened.select_tool(WebTool::SoftBrush).unwrap();
                    assert_eq!(reopened.brush_settings(), dry_settings);
                    reopened.select_tool(WebTool::Smudge).unwrap();
                    assert_eq!(reopened.brush_settings(), doc.brush_settings());
                    assert_eq!(reopened.snapshot(), &closed);
                    assert_eq!(
                        reopened.export_rgba8().unwrap(),
                        doc.export_rgba8().unwrap()
                    );
                }
            }
            doc.apply_mask_command(nyatidraw_api::MaskCommand::AddRevealAll(doc.active_layer()))
                .unwrap();
            let masked = doc.snapshot().clone();
            assert!(matches!(
                doc.begin_stroke(begin),
                Err(WebError::EditRejected(_))
            ));
            assert_eq!(doc.snapshot(), &masked);
        }
    }

    #[test]
    fn mask_work_rejection_restores_original_and_keeps_history_usable() {
        for end in [false, true] {
            let mut doc = WebDocument::import_rgba8(16, 16, &[255; 16 * 16 * 4]).unwrap();
            doc.apply_mask_command(nyatidraw_api::MaskCommand::AddRevealAll(doc.active_layer()))
                .unwrap();
            doc.select_tool(WebTool::Pen).unwrap();
            doc.set_foreground([0, 0, 0, 255]);
            let before = doc.snapshot().clone();
            let history = doc.undo.len();
            let point = StrokePoint {
                tilt: None,
                x: 8.0,
                y: 8.0,
                pressure: 1.0,
                time_ms: 1.0,
            };
            doc.begin_stroke(point).unwrap();
            assert_ne!(doc.snapshot(), &before);
            doc.stroke.as_mut().unwrap().mask_work =
                nyatidraw_paint_cpu::MaskStrokeBudget::new(nyatidraw_paint_cpu::EditLimits {
                    max_filter_work: 0,
                    ..Default::default()
                });
            let next = StrokePoint {
                x: 24.0,
                time_ms: 2.0,
                ..point
            };
            let result = if end {
                doc.end_stroke(next)
            } else {
                doc.move_stroke(next)
            };
            assert!(matches!(result, Err(WebError::EditRejected(_))));
            assert_eq!(doc.snapshot(), &before);
            assert_eq!(doc.undo.len(), history);
            assert!(doc.stroke.is_none());
            assert!(matches!(doc.end_stroke(next), Err(WebError::NoStroke)));
            doc.begin_stroke(point).unwrap();
            assert!(doc.end_stroke(next).unwrap().committed);
            doc.undo().unwrap();
            assert_eq!(doc.snapshot(), &before);
        }
    }
}
