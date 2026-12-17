use std::collections::BTreeMap;

use nyatidraw_brush::{
    BrushDab, BrushEvaluator, LiveDabLimits, RoundBrushStroke, begin_round_stroke,
};
use nyatidraw_input::{
    PenButtons, Point, PointerPhase, StrokePath, StrokePathError, StylusSample, ViewportTransform,
    mouse_grid,
};
use nyatidraw_paint_cpu::{CpuCanvas, PremultipliedRgba8};

use crate::{
    Artwork, BrushPreset, BrushSettings, CanvasUpdate, MAX_COORDINATE, StrokePoint, TILE_BYTE_LEN,
    TILE_EDGE, TileKey, WebDocument, WebError, WebTool, difference, srgb8_to_linear_premultiplied,
    within_resident_tile_budget,
};

mod ink;
pub use ink::InkBatch;

const MAX_DABS_PER_UPDATE: u32 = 2048;
const MAX_SAMPLES_PER_STROKE: u64 = 65_536;
const MAX_DABS_PER_STROKE: usize = 262_144;
const MAX_UPDATE_RASTER_WORK: f64 = 24_000_000.0;
const MAX_UPDATE_TILES: usize = 384;
const MAX_GRID_SAMPLES: usize = 4096;
// Memory bound for staging: covers a full-size diagonal at the minimum dab spacing.
// `paint_dabs` also bounds raster work and tiles, independently of the dab count.
const MAX_GRID_REPLAY_DABS: u64 = 32_768;

pub(super) struct ActiveStroke {
    pub(super) before: Artwork,
    evaluation: StrokeEvaluation,
    ink: Option<ink::InkFootprint>,
    grid: Option<GridReplay>,
    color: PremultipliedRgba8,
    erase: bool,
    alpha_locked: bool,
    mask: Option<nyatidraw_document::LayerMask>,
    mask_work: nyatidraw_paint_cpu::MaskStrokeBudget,
    wet: Option<nyatidraw_paint_cpu::wet::WetStroke>,
    selection: Option<std::sync::Arc<nyatidraw_paint_cpu::SelectionMask>>,
}

#[derive(Clone)]
struct StrokeEvaluation {
    token: Option<RoundBrushStroke>,
    path: StrokePath,
    last: StylusSample,
    evaluated_samples: usize,
}

struct GridReplay {
    view: ViewportTransform,
    initial: StrokeEvaluation,
    first_dab: BrushDab,
    first: StrokePoint,
    anchor: Option<[f64; 2]>,
    moves: Vec<StrokePoint>,
}

impl GridReplay {
    fn logical(&self, point: StrokePoint) -> Option<[f64; 2]> {
        let Point { x, y } = self.view.document_to_logical(Point {
            x: point.x,
            y: point.y,
        })?;
        Some([x, y])
    }

    fn record(&mut self, point: StrokePoint) -> Option<()> {
        if self.moves.len() >= MAX_GRID_SAMPLES {
            return None;
        }
        let logical = self.logical(point)?;
        let anchor = *self.anchor.get_or_insert(logical);
        if !mouse_grid::same_grid(anchor, logical) {
            return None;
        }
        self.moves.push(point);
        Some(())
    }

    fn reconstruct(&mut self, end: StrokePoint) -> Option<()> {
        if self.moves.is_empty() {
            return None;
        }
        let mut geometry: Vec<_> = std::iter::once(self.first)
            .chain(self.moves.iter().copied())
            .chain(std::iter::once(end))
            .map(|point| self.logical(point))
            .collect::<Option<_>>()?;
        if !mouse_grid::reconstruct(&mut geometry) {
            return None;
        }
        for (sample, &[x, y]) in self.moves.iter_mut().zip(&geometry[1..]) {
            let point = self.view.logical_to_document(Point { x, y })?;
            sample.x = point.x;
            sample.y = point.y;
        }
        Some(())
    }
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

    /// Starts a captured stroke and immediately paints its tap dab.
    /// # Errors
    /// Rejects invalid input, hidden/locked layers, or an already-live stroke.
    /// On any paint error the entire gesture is cancelled; hosts must resync tiles.
    pub fn begin_stroke(&mut self, point: StrokePoint) -> Result<CanvasUpdate, WebError> {
        self.begin_stroke_at_scale(point, 1.0)
    }

    /// Captures document-to-logical-screen scale for bounded stroke correction.
    /// # Errors
    /// Rejects invalid input or scale; painting failures cancel the whole gesture.
    pub fn begin_stroke_at_scale(
        &mut self,
        point: StrokePoint,
        scale: f64,
    ) -> Result<CanvasUpdate, WebError> {
        self.start_stroke(point, scale, None)
    }

    /// Previews with the supplied samples and permits bounded CSS-grid refinement at End.
    /// The host must verify any subsequent sample still uses this view and canvas origin.
    /// # Errors
    /// The normal stroke-start input, layer, and paint errors apply.
    pub fn begin_mouse_stroke(
        &mut self,
        point: StrokePoint,
        view: ViewportTransform,
    ) -> Result<CanvasUpdate, WebError> {
        self.start_stroke(point, view.zoom, grid_view_for(view))
    }

    /// Stops collecting optional refinement when the coordinate mapping changes.
    /// `None` means the host can no longer prove the same canvas origin.
    pub fn retain_mouse_grid_view(&mut self, view: Option<ViewportTransform>) {
        if let Some(stroke) = &mut self.stroke
            && stroke
                .grid
                .as_ref()
                .is_some_and(|grid| Some(grid.view) != view)
        {
            stroke.grid = None;
        }
    }

    fn start_stroke(
        &mut self,
        point: StrokePoint,
        scale: f64,
        grid_view: Option<ViewportTransform>,
    ) -> Result<CanvasUpdate, WebError> {
        let dabs = self.capture_stroke(point, scale, grid_view)?;
        self.paint_or_cancel(&dabs)
    }

    fn capture_stroke(
        &mut self,
        point: StrokePoint,
        scale: f64,
        grid_view: Option<ViewportTransform>,
    ) -> Result<Vec<BrushDab>, WebError> {
        if self.stroke.is_some() {
            self.cancel_stroke();
            return Err(WebError::StrokeInProgress);
        }
        self.require_idle()?;
        let mut sample = make_sample(point, 1, PointerPhase::Begin)?;
        let wet = nyatidraw_paint_cpu::wet::WetStroke::new(self.brush_settings().mode);
        let mask_target = matches!(
            self.raster_target(),
            nyatidraw_api::RasterEditTarget::Mask { .. }
        );
        if wet.is_some() && mask_target {
            return Err(WebError::EditRejected(
                "문지르기와 흐리기는 레이어의 이미지 대상을 선택한 뒤 사용하세요.".into(),
            ));
        }
        let wet = if self.tool == WebTool::SoftBrush
            && !mask_target
            && self.brush_blend_mode() != nyatidraw_api::LayerBlendMode::Normal
            && wet.is_none()
        {
            Some(nyatidraw_paint_cpu::wet::WetStroke::blend(
                self.brush_blend_mode(),
                srgb8_to_linear_premultiplied(self.foreground),
            ))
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
        // A wet stroke feeds its previous result back into each dab. Keep the
        // exact live path rather than rerendering a different curve on release.
        let grid = grid_view.filter(|_| wet.is_none()).map(|view| GridReplay {
            view,
            initial: evaluation.clone(),
            first_dab: dabs[0],
            first: point,
            anchor: None,
            moves: Vec::new(),
        });
        self.stroke = Some(ActiveStroke {
            before: self.artwork.clone(),
            evaluation,
            ink: None,
            grid,
            color: PremultipliedRgba8(srgb8_to_linear_premultiplied(self.foreground)),
            erase: sample.eraser,
            alpha_locked,
            mask,
            mask_work: nyatidraw_paint_cpu::MaskStrokeBudget::default(),
            wet,
            selection: self.selection.clone(),
        });
        Ok(dabs)
    }

    /// Applies one document-space sample. Batch coalesced browser samples in order.
    /// # Errors
    /// Invalid/nonfinite input or exhausted work bounds cancel the whole live stroke.
    pub fn move_stroke(&mut self, point: StrokePoint) -> Result<CanvasUpdate, WebError> {
        self.require_cpu_stroke()?;
        self.advance_stroke(point, PointerPhase::Move)
    }

    /// Finishes at the supplied endpoint, adding exactly one non-empty history step.
    /// # Errors
    /// Invalid input or exhausted work bounds cancel the stroke. No-op paint is not an error.
    pub fn end_stroke(&mut self, point: StrokePoint) -> Result<CanvasUpdate, WebError> {
        self.require_cpu_stroke()?;
        if let Some(dabs) = self.grid_dabs(point)
            && let Some(update) = self.finish_grid_stroke(&dabs)
        {
            return Ok(update);
        }
        self.advance_stroke(point, PointerPhase::End)?;
        self.end_active_stroke(None)
    }

    fn require_cpu_stroke(&self) -> Result<(), WebError> {
        if self
            .stroke
            .as_ref()
            .is_some_and(|stroke| stroke.ink.is_none())
        {
            Ok(())
        } else {
            Err(WebError::NoStroke)
        }
    }

    fn end_active_stroke(&mut self, preview: Option<&Artwork>) -> Result<CanvasUpdate, WebError> {
        let stroke = self.stroke.take().ok_or(WebError::NoStroke)?;
        let update = if let Some(preview) = preview {
            // Replay starts from `before`; only its raster tiles can change.
            let mut display = difference(preview, &self.artwork, false);
            display.committed = stroke.before.tiles.root() != self.artwork.tiles.root();
            display.changed |= display.committed;
            display
        } else {
            difference(&stroke.before, &self.artwork, true)
        };
        if update.committed {
            self.redo.clear();
            self.undo.push_back(stroke.before);
            self.trim_history();
        }
        Ok(update)
    }

    fn grid_dabs(&mut self, end: StrokePoint) -> Option<Vec<BrushDab>> {
        let mut grid = self.stroke.as_mut()?.grid.take()?;
        grid.reconstruct(end)?;
        let mut dabs = vec![grid.first_dab];
        for point in grid.moves {
            grid.initial
                .append(
                    &mut self.evaluator,
                    point,
                    PointerPhase::Move,
                    &mut dabs,
                    MAX_GRID_REPLAY_DABS,
                )
                .ok()?;
        }
        grid.initial
            .append(
                &mut self.evaluator,
                end,
                PointerPhase::End,
                &mut dabs,
                MAX_GRID_REPLAY_DABS,
            )
            .ok()?;
        self.evaluator.end(grid.initial.token.take()?, &mut dabs);
        Some(dabs)
    }

    fn finish_grid_stroke(&mut self, dabs: &[BrushDab]) -> Option<CanvasUpdate> {
        // Stage the rerasterization against the original artwork. If optional work
        // exceeds paint limits, the already-validated live stroke can still finish.
        let stroke = self.stroke.as_mut()?;
        let before = stroke.before.clone();
        let mask_work = std::mem::take(&mut stroke.mask_work);
        let preview = std::mem::replace(&mut self.artwork, before);
        if self.paint_dabs(dabs).is_err() {
            self.artwork = preview;
            self.stroke.as_mut()?.mask_work = mask_work;
            return None;
        }
        self.end_active_stroke(Some(&preview)).ok()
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

    fn advance_stroke(
        &mut self,
        point: StrokePoint,
        phase: PointerPhase,
    ) -> Result<CanvasUpdate, WebError> {
        let result = self.evaluate_next(point, phase);
        match result {
            Ok(dabs) => self.paint_or_cancel(&dabs),
            Err(error) => {
                self.cancel_stroke();
                Err(error)
            }
        }
    }

    fn evaluate_next(
        &mut self,
        point: StrokePoint,
        phase: PointerPhase,
    ) -> Result<Vec<BrushDab>, WebError> {
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        let mut dabs = Vec::new();
        let evaluated = stroke.evaluation.append(
            &mut self.evaluator,
            point,
            phase,
            &mut dabs,
            MAX_DABS_PER_STROKE as u64,
        )?;
        if phase == PointerPhase::Move
            && stroke
                .grid
                .as_mut()
                .is_some_and(|grid| grid.record(point).is_none())
        {
            stroke.grid = None;
        }
        if phase == PointerPhase::End {
            let token = stroke.evaluation.token.take().ok_or(WebError::NoStroke)?;
            self.evaluator.end(token, &mut dabs);
        }
        if phase == PointerPhase::End
            && self.brush_settings().mode == crate::BrushMode::Smudge
            && dabs
                .last()
                .is_none_or(|dab| dab.center != evaluated.position_document)
        {
            if dabs.len() >= MAX_DABS_PER_UPDATE as usize {
                return Err(WebError::LimitExceeded);
            }
            dabs.push(nyatidraw_brush::dab_for(&self.brush_preset(), evaluated));
        }
        Ok(dabs)
    }

    fn paint_or_cancel(&mut self, dabs: &[BrushDab]) -> Result<CanvasUpdate, WebError> {
        match self.paint_dabs(dabs) {
            Ok(update) => Ok(update),
            Err(error) => {
                self.cancel_stroke();
                Err(error)
            }
        }
    }

    fn paint_mask_dabs(&mut self, dabs: &[BrushDab]) -> Result<CanvasUpdate, WebError> {
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        let mask = stroke.mask.ok_or(WebError::InvalidLayer)?;
        stroke.mask_work.admit(dabs).map_err(|_| WebError::EditRejected(
            "마스크 획의 안전한 작업 한도를 넘어 현재 선을 취소했습니다. 더 짧게 나누어 그려주세요.".into()
        ))?;
        let mut next = self.artwork.clone();
        next.tiles = nyatidraw_paint_cpu::paint_mask_dabs(
            &next.tiles,
            mask,
            dabs,
            stroke.color,
            stroke.erase,
            stroke.selection.as_deref(),
            nyatidraw_paint_cpu::EditLimits::default(),
        )
        .map_err(|error| WebError::EditRejected(format!("마스크 획: {error:?}")))?;
        if !within_resident_tile_budget(&next.tiles) {
            return Err(WebError::LimitExceeded);
        }
        let update = difference(&self.artwork, &next, false);
        self.artwork = next;
        Ok(update)
    }

    fn paint_wet_dabs(&mut self, dabs: &[BrushDab]) -> Result<CanvasUpdate, WebError> {
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        let wet = stroke.wet.as_mut().ok_or(WebError::InvalidBrush)?;
        let mut work = 0.0;
        for dab in dabs {
            work += (f64::from(dab.radius_px) * 2.0 + 2.0).powi(2);
            if work > MAX_UPDATE_RASTER_WORK {
                return Err(WebError::LimitExceeded);
            }
        }
        let mut edits = BTreeMap::new();
        let dirty = wet
            .paint(
                self.artwork.active,
                dabs,
                stroke.alpha_locked,
                stroke.selection.as_deref(),
                |key| {
                    self.artwork
                        .tiles
                        .get(key)
                        .map(nyatidraw_tiles::TileObject::pixels)
                },
                &mut edits,
            )
            .map_err(|_| WebError::LimitExceeded)?;
        if dirty.is_empty() {
            return Ok(CanvasUpdate::default());
        }
        if dirty.len() > MAX_UPDATE_TILES {
            return Err(WebError::LimitExceeded);
        }
        let next = self
            .artwork
            .tiles
            .with_replacements(edits)
            .map_err(|_| WebError::InvalidPixels)?;
        if !within_resident_tile_budget(&next) {
            return Err(WebError::LimitExceeded);
        }
        self.artwork.tiles = next;
        Ok(CanvasUpdate {
            dirty_tiles: dirty.into_iter().collect(),
            changed: true,
            ..CanvasUpdate::default()
        })
    }

    #[allow(clippy::cast_possible_truncation)]
    fn paint_dabs(&mut self, dabs: &[BrushDab]) -> Result<CanvasUpdate, WebError> {
        let stroke = self.stroke.as_ref().ok_or(WebError::NoStroke)?;
        if dabs.is_empty() {
            return Ok(CanvasUpdate::default());
        }
        if stroke.wet.is_some() {
            return self.paint_wet_dabs(dabs);
        }
        if stroke.mask.is_some() {
            return self.paint_mask_dabs(dabs);
        }
        let mut work = 0.0;
        let mut tiles: BTreeMap<TileKey, CpuCanvas> = BTreeMap::new();
        for &dab in dabs {
            if dab.radius_px <= 0.0 || dab.opacity * dab.flow <= 0.0 {
                continue;
            }
            work += (f64::from(dab.radius_px) * 2.0 + 2.0).powi(2);
            if work > MAX_UPDATE_RASTER_WORK {
                return Err(WebError::LimitExceeded);
            }
            let radius = f64::from(dab.radius_px);
            let edge = f64::from(TILE_EDGE);
            let left = ((dab.center.x - radius) / edge).floor() as i32;
            let right = ((dab.center.x + radius) / edge).floor() as i32;
            let top = ((dab.center.y - radius) / edge).floor() as i32;
            let bottom = ((dab.center.y + radius) / edge).floor() as i32;
            for y in top..=bottom {
                for x in left..=right {
                    let key = TileKey {
                        layer: self.artwork.active,
                        x,
                        y,
                        mip: 0,
                    };
                    let full = tiles.len() >= MAX_UPDATE_TILES;
                    let canvas = match tiles.entry(key) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            let existing = self.artwork.tiles.get(key);
                            if existing.is_none() && (stroke.erase || stroke.alpha_locked) {
                                continue;
                            }
                            if full {
                                return Err(WebError::LimitExceeded);
                            }
                            let pixels = existing.map_or_else(
                                || vec![0; TILE_BYTE_LEN],
                                |tile| tile.pixels().to_vec(),
                            );
                            entry.insert(
                                CpuCanvas::from_rgba8_premultiplied(TILE_EDGE, TILE_EDGE, pixels)
                                    .map_err(|_| WebError::InvalidPixels)?,
                            )
                        }
                    };
                    apply_image_dab(canvas, stroke, key, dab);
                }
            }
        }
        // Only these image tiles can change. Avoid rehashing opaque overpaint
        // and comparing the entire document (including other animation frames).
        tiles.retain(|key, canvas| {
            let pixels = canvas.pixels_rgba8_premultiplied();
            match self.artwork.tiles.get(*key) {
                Some(old) => old.pixels() != pixels,
                None => pixels.iter().any(|&byte| byte != 0),
            }
        });
        if tiles.is_empty() {
            return Ok(CanvasUpdate::default());
        }
        let dirty_tiles = tiles.keys().copied().collect();
        let next = self
            .artwork
            .tiles
            .with_replacements(
                tiles
                    .into_iter()
                    .map(|(key, canvas)| (key, canvas.into_rgba8_premultiplied())),
            )
            .map_err(|_| WebError::InvalidPixels)?;
        if !within_resident_tile_budget(&next) {
            return Err(WebError::LimitExceeded);
        }
        self.artwork.tiles = next;
        Ok(CanvasUpdate {
            dirty_tiles,
            changed: true,
            ..CanvasUpdate::default()
        })
    }
}

impl StrokeEvaluation {
    fn append(
        &mut self,
        evaluator: &mut nyatidraw_brush::RoundBrushEvaluator,
        point: StrokePoint,
        phase: PointerPhase,
        dabs: &mut Vec<BrushDab>,
        dab_limit: u64,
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
        let start = dabs.len();
        let token = self.token.as_mut().ok_or(WebError::NoStroke)?;
        for evaluated in evaluated.as_slice() {
            let remaining =
                u64::from(MAX_DABS_PER_UPDATE).saturating_sub((dabs.len() - start) as u64);
            evaluator.push_live(
                token,
                &[*evaluated],
                dabs,
                LiveDabLimits {
                    per_segment: remaining,
                    per_stroke: dab_limit,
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

fn grid_view_for(view: ViewportTransform) -> Option<ViewportTransform> {
    (view.zoom < 1.0 - 1e-9).then_some(view)
}

fn path_error(error: StrokePathError) -> WebError {
    match error {
        StrokePathError::SampleBudgetExceeded => WebError::LimitExceeded,
        StrokePathError::NonFinitePosition
        | StrokePathError::InvalidContinuity
        | StrokePathError::InvalidScale => WebError::InvalidInput,
    }
}

fn apply_image_dab(canvas: &mut CpuCanvas, stroke: &ActiveStroke, key: TileKey, dab: BrushDab) {
    let (ox, oy) = key.pixel_origin();
    let local = dab.to_local(ox, oy);
    if let Some(selection) = &stroke.selection {
        let operation = if stroke.erase {
            nyatidraw_paint_cpu::DabOperation::Erase
        } else if stroke.alpha_locked {
            nyatidraw_paint_cpu::DabOperation::Recolor(stroke.color)
        } else {
            nyatidraw_paint_cpu::DabOperation::Paint(stroke.color)
        };
        canvas.apply_dab_with_coverage(local, operation, |x, y| {
            match [ox + i64::from(x), oy + i64::from(y)].map(i32::try_from) {
                [Ok(x), Ok(y)] => selection.coverage_signed(x, y),
                _ => 0,
            }
        });
    } else if stroke.erase {
        canvas.erase_dab(local);
    } else if stroke.alpha_locked {
        canvas.apply_dab_alpha_locked(local, stroke.color);
    } else {
        canvas.apply_dab(local, stroke.color);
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
        tilt: None,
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

    fn grid_view(zoom: f64) -> ViewportTransform {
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

    fn grid_samples(fine: bool) -> impl Iterator<Item = StrokePoint> {
        (0..=40).map(move |i| StrokePoint {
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

    fn grid_document() -> WebDocument {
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

    fn stroke_error(bytes: &[u8]) -> f64 {
        (32_u16..320)
            .map(|x| {
                let mut weighted = 0.0;
                let mut sum = 0.0;
                for y in 0_u16..80 {
                    let alpha = f64::from(bytes[(usize::from(y) * 352 + usize::from(x)) * 4 + 3]);
                    let row = f64::from(y) + 0.5;
                    weighted += row * alpha;
                    sum += alpha;
                }
                let col = f64::from(x) + 0.5;
                assert!(sum > 0.0);
                (weighted / sum - (16.0 + (col - 16.0) / 8.0)).powi(2)
            })
            .sum()
    }

    #[test]
    fn renderer_batches_preserve_pressure_and_replace_only_the_refined_mouse_preview() {
        let view = grid_view(0.125);
        for (tool, mouse, retain) in [
            (WebTool::Pen, true, true),
            (WebTool::Pen, true, false),
            (WebTool::Pencil2B, false, true),
            (WebTool::Pencil2H, false, true),
            (WebTool::SoftBrush, false, true),
        ] {
            let make = || {
                let mut doc = grid_document();
                doc.select_tool(tool).unwrap();
                doc
            };
            let mut reference = make();
            let mut ink = make();
            let mut rendered = make();
            let mut samples = grid_samples(false).zip(0_u8..).map(|(mut p, i)| {
                if !mouse {
                    p.pressure = 0.25 + f32::from(i) / 80.0;
                    p.x -= 64.0;
                }
                p
            });
            let begin = samples.next().unwrap();
            if mouse {
                reference.begin_mouse_stroke(begin, view).unwrap();
            } else {
                reference.begin_stroke_at_scale(begin, view.zoom).unwrap();
            }
            let batch = ink.begin_ink(begin, view, mouse).unwrap();
            // Use the existing reference rasterizer as an independent consumer
            // of the emitted batches, not as part of the ink transaction.
            rendered.capture_stroke(begin, view.zoom, None).unwrap();
            rendered.paint_dabs(&batch.dabs).unwrap();
            for point in samples.by_ref().take(39) {
                ink.retain_mouse_grid_view(retain.then_some(view));
                reference.retain_mouse_grid_view(retain.then_some(view));
                reference.move_stroke(point).unwrap();
                let batch = ink.move_ink(point).unwrap();
                assert!(!batch.replace);
                rendered.paint_dabs(&batch.dabs).unwrap();
            }
            assert_eq!(reference.snapshot(), rendered.snapshot());
            let end = samples.next().unwrap();
            reference.end_stroke(end).unwrap();
            let batch = ink.end_ink(end).unwrap();
            assert_eq!(batch.replace, mouse && retain);
            if batch.replace {
                rendered.artwork.tiles = crate::TileSnapshot::empty();
            }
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
        let mut doc = grid_document();
        let point = StrokePoint {
            x: 0.0,
            ..grid_samples(false).next().unwrap()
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
        doc.begin_ink(point, grid_view(1.0), false).unwrap();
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
            doc.begin_ink(point, grid_view(1.0), false).unwrap();
            doc.end_ink(point).unwrap();
            assert_eq!(
                doc.accept_ink(vec![(key, valid()), bad]),
                Err(WebError::InvalidPixels)
            );
            assert!(!doc.is_drawing());
            assert!(doc.snapshot().is_empty());
            assert_eq!((doc.undo_len(), doc.redo_len()), (0, 1));
        }
        doc.begin_ink(point, grid_view(1.0), false).unwrap();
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
        doc.begin_ink(point, grid_view(1.0), false).unwrap();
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
            ..grid_samples(false).next().unwrap()
        };
        let view = grid_view(1.0);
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
            doc.begin_ink(point, view, false).unwrap();
            doc.end_ink(point).unwrap();
            assert_eq!(
                doc.accept_ink(vec![(key, bytes)]),
                Err(WebError::InvalidPixels)
            );
            assert_eq!(doc.snapshot(), &before);
        }
        let mut recolored = tile.pixels().to_vec();
        recolored[..3].fill(0);
        doc.begin_ink(point, view, false).unwrap();
        doc.end_ink(point).unwrap();
        assert!(doc.accept_ink(vec![(key, recolored)]).unwrap().committed);
        doc.select_tool(WebTool::Eraser).unwrap();
        assert!(matches!(
            doc.begin_ink(point, view, false),
            Err(WebError::LayerUnavailable)
        ));
        doc.set_layer_alpha_locked(layer, false).unwrap();
        doc.select_tool(WebTool::Smudge).unwrap();
        assert!(!doc.supports_gpu_ink());
        assert!(doc.begin_ink(point, view, false).is_err());
        doc.select_tool(WebTool::Pen).unwrap();
        doc.apply_mask_command(nyatidraw_api::MaskCommand::AddRevealAll(layer))
            .unwrap();
        assert!(!doc.supports_gpu_ink());
        assert!(doc.begin_ink(point, view, false).is_err());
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
            ..grid_samples(false).next().unwrap()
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
        doc.begin_ink(point, grid_view(1.0), false).unwrap();
        doc.end_ink(point).unwrap();
        assert!(
            !doc.accept_ink(readback(tile.pixels().to_vec()))
                .unwrap()
                .changed
        );
        assert_eq!(doc.history_len(), 0);
        doc.begin_ink(point, grid_view(1.0), false).unwrap();
        doc.end_ink(point).unwrap();
        let update = doc.accept_ink(readback(vec![0; TILE_BYTE_LEN])).unwrap();
        assert_eq!(update.dirty_tiles, vec![key]);
        assert!(doc.snapshot().is_empty());
        doc.undo().unwrap();
        assert_eq!(doc.snapshot(), &before);
    }

    #[test]
    fn coarse_mouse_replay_commits_one_cleaner_stroke_and_replaces_the_preview_tiles() {
        let mut doc = grid_document();
        let before = doc.snapshot().clone();
        let mut samples = grid_samples(false);
        let begin = samples.next().unwrap();
        let end = grid_samples(false).last().unwrap();
        doc.begin_mouse_stroke(begin, grid_view(0.125)).unwrap();
        for sample in samples.take(39) {
            doc.move_stroke(sample).unwrap();
        }
        assert_ne!(doc.snapshot(), &before);
        let preview = doc.snapshot().clone();
        let old_pixels = nyatidraw_paint_cpu::flatten_layer_tree_rgba8(
            doc.snapshot(),
            doc.render_layers(),
            doc.canvas(),
        )
        .unwrap()
        .pixels;
        let update = doc.end_stroke(end).unwrap();
        assert!(update.committed);
        assert_eq!(
            update.dirty_tiles,
            crate::tile_difference(&preview, doc.snapshot(), false).dirty_tiles
        );
        assert_eq!(doc.history_len(), 1);
        let committed = doc.export_rgba8().unwrap();
        assert!(stroke_error(&committed) < 0.2 * stroke_error(&old_pixels));
        let file = doc.encode_portable().unwrap();
        let reopened = WebDocument::decode_portable(&file).unwrap();
        assert_eq!(reopened.export_rgba8().unwrap(), committed);
        doc.undo().unwrap();
        assert_eq!(doc.snapshot(), &before);
        doc.redo().unwrap();
        assert_eq!(doc.export_rgba8().unwrap(), committed);
        doc.begin_mouse_stroke(begin, grid_view(0.125)).unwrap();
        doc.move_stroke(grid_samples(false).nth(3).unwrap())
            .unwrap();
        doc.cancel_stroke();
        assert_eq!(doc.export_rgba8().unwrap(), committed);
        assert_eq!(doc.history_len(), 1);
    }

    #[test]
    fn a_tile_only_touched_by_the_coarse_preview_is_removed_on_commit() {
        let mut doc = grid_document();
        let point = |i| StrokePoint {
            x: 16.0 + 8.0 * f64::from(i),
            y: f64::from(TILE_EDGE) - 8.0 + 5.5 * f64::from(i) / 40.0,
            pressure: 1.0,
            time_ms: f64::from(i),
        };
        doc.begin_mouse_stroke(point(0), grid_view(0.125)).unwrap();
        for i in 1..40 {
            let sample = point(i);
            doc.move_stroke(StrokePoint {
                y: (sample.y / 8.0).round() * 8.0,
                ..sample
            })
            .unwrap();
        }
        let preview_only: Vec<_> = doc
            .snapshot()
            .iter()
            .filter_map(|(key, _)| (key.y == 1).then_some(key))
            .collect();
        assert!(!preview_only.is_empty());
        let update = doc.end_stroke(point(40)).unwrap();
        for key in preview_only {
            assert!(doc.snapshot().get(key).is_none());
            assert!(update.dirty_tiles.contains(&key));
        }
    }

    #[test]
    fn a_view_change_discards_only_refinement_not_the_live_stroke() {
        let mut doc = grid_document();
        let mut normal = grid_document();
        let mut samples = grid_samples(false);
        let begin = samples.next().unwrap();
        doc.begin_mouse_stroke(begin, grid_view(0.125)).unwrap();
        normal.begin_stroke_at_scale(begin, 0.125).unwrap();
        for (i, point) in samples.take(39).enumerate() {
            if i == 20 {
                doc.retain_mouse_grid_view(Some(ViewportTransform {
                    revision: 2,
                    ..grid_view(0.125)
                }));
            }
            doc.move_stroke(point).unwrap();
            normal.move_stroke(point).unwrap();
        }
        let end = grid_samples(false).last().unwrap();
        assert!(doc.end_stroke(end).unwrap().committed);
        normal.end_stroke(end).unwrap();
        assert_eq!(doc.snapshot(), normal.snapshot());
    }

    #[test]
    fn a_richer_sample_or_unit_zoom_never_replaces_the_raw_stroke() {
        for (zoom, fine) in [
            (0.125, true),
            (1.0 - 1e-10, false),
            (1.0, false),
            (1.25, false),
        ] {
            let mut normal = grid_document();
            let mut candidate = grid_document();
            let mut samples = grid_samples(fine);
            let begin = samples.next().unwrap();
            normal.begin_stroke_at_scale(begin, zoom).unwrap();
            candidate
                .begin_mouse_stroke(begin, grid_view(zoom))
                .unwrap();
            for sample in samples.take(39) {
                normal.move_stroke(sample).unwrap();
                candidate.move_stroke(sample).unwrap();
            }
            let end = grid_samples(fine).last().unwrap();
            normal.end_stroke(end).unwrap();
            candidate.end_stroke(end).unwrap();
            assert_eq!(
                candidate.snapshot(),
                normal.snapshot(),
                "zoom={zoom}, fine={fine}"
            );
        }
    }

    #[test]
    fn a_one_pixel_pen_can_refine_a_canvas_width_stroke() {
        let mut doc = WebDocument::new(crate::CanvasSpec {
            width_px: 1920,
            height_px: 240,
            pixels_per_inch: 96,
        })
        .unwrap();
        doc.select_tool(WebTool::Pen).unwrap();
        doc.set_brush_settings(crate::BrushSettings {
            smoothing: 0,
            size_px: 1.0,
            ..doc.brush_settings()
        })
        .unwrap();
        let point = |i| {
            let t = f64::from(i);
            StrokePoint {
                x: (2.0 + 0.4 * t).round() * 20.0,
                y: (2.0 + 0.04 * t).round() * 20.0,
                pressure: 1.0,
                time_ms: t,
            }
        };
        doc.begin_mouse_stroke(point(0), grid_view(0.05)).unwrap();
        for i in 1..200 {
            doc.move_stroke(point(i)).unwrap();
        }
        assert!(doc.sample_rgba8(100, 40).unwrap()[3] > 0);
        assert!(doc.end_stroke(point(200)).unwrap().committed);
        for (x, y) in [(100, 46), (1500, 186)] {
            assert!(doc.sample_rgba8(x, y).unwrap()[3] > 0);
        }
        assert_eq!(doc.sample_rgba8(100, 40).unwrap()[3], 0);
    }

    #[test]
    fn coarse_curves_commit_closer_to_the_fractional_raster_without_extremum_shelves() {
        const WIDTH: u16 = 1120;
        const HEIGHT: u16 = 360;
        type Curve = fn(f64) -> f64;
        let draw = |curve: Curve, reverse: bool, coarse: bool, refine: bool| {
            let mut doc = WebDocument::new(crate::CanvasSpec {
                width_px: u32::from(WIDTH),
                height_px: u32::from(HEIGHT),
                pixels_per_inch: 96,
            })
            .unwrap();
            doc.select_tool(WebTool::Pen).unwrap();
            doc.set_brush_settings(crate::BrushSettings {
                size_px: 1.0,
                smoothing: 0,
                ..doc.brush_settings()
            })
            .unwrap();
            for i in 0..=100 {
                let t = f64::from(i) / 100.0;
                let x = 50.0 * if reverse { 1.0 - t } else { t };
                let y = curve(t);
                let (x, y) = if coarse && (1..100).contains(&i) {
                    (x.round_ties_even(), y.round_ties_even())
                } else {
                    (x, y)
                };
                let point = StrokePoint {
                    x: 60.0 + 20.0 * x,
                    y: 180.0 + 20.0 * y,
                    pressure: 1.0,
                    time_ms: f64::from(i),
                };
                match i {
                    0 if refine => doc.begin_mouse_stroke(point, grid_view(0.05)).unwrap(),
                    0 => doc.begin_stroke_at_scale(point, 0.05).unwrap(),
                    100 => doc.end_stroke(point).unwrap(),
                    _ => doc.move_stroke(point).unwrap(),
                };
            }
            let pixels = doc.export_rgba8().unwrap();
            (80_u16..1040)
                .map(|x| {
                    let mut alpha = 0.0;
                    let mut weighted = 0.0;
                    for y in 0..HEIGHT {
                        let index = usize::from(y) * usize::from(WIDTH) + usize::from(x);
                        let value = f64::from(pixels[index * 4 + 3]);
                        alpha += value;
                        weighted += (f64::from(y) + 0.5) * value;
                    }
                    assert!(alpha > 0.0, "no stroke at {x}");
                    weighted / alpha
                })
                .collect::<Vec<_>>()
        };
        let error = |path: &[f64], reference: &[f64]| {
            path.iter()
                .zip(reference)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f64>()
        };
        let shelf = |path: &[f64]| {
            let mut start = 0;
            let mut max = 0;
            for (i, &y) in path.iter().enumerate() {
                if (y - path[start]).abs() > 0.25 {
                    start = i;
                }
                max = max.max(i - start);
            }
            max
        };
        let cases: [(Curve, bool); 3] = [
            (
                |t| {
                    4.0 * (std::f64::consts::TAU * t).sin() + 2.0 * (std::f64::consts::PI * t).sin()
                },
                false,
            ),
            (|t| -2.5 * (std::f64::consts::PI * t).sin(), true),
            (|t| 1.8 * (1.0 - (std::f64::consts::TAU * t).cos()), false),
        ];
        for (i, (curve, reverse)) in cases.into_iter().enumerate() {
            let reference = draw(curve, reverse, false, false);
            let raw = draw(curve, reverse, true, false);
            let fitted = draw(curve, reverse, true, true);
            let raw_error = error(&raw, &reference);
            let fitted_error = error(&fitted, &reference);
            assert!(
                fitted_error < 0.7 * raw_error,
                "{i}: {raw_error} → {fitted_error}"
            );
            assert!(
                shelf(&fitted) < shelf(&raw) / 2,
                "{i}: {} → {}",
                shelf(&raw),
                shelf(&fitted)
            );
        }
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
                x: 4.0,
                y: 8.0,
                pressure: 0.5,
                time_ms: 1.0,
            };
            let middle = StrokePoint {
                x: 5.0,
                y: 8.3,
                pressure: 0.7,
                time_ms: 5.0,
            };
            let end = StrokePoint {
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
        for row in rgba.chunks_exact_mut(160 * 4) {
            for pixel in row[..128 * 4].chunks_exact_mut(4) {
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
