//! Native project probes use a GPU device without a browser event loop.
use super::{
    BrushDab, BrushEffect, CanvasUpdate, PointerPhase, StrokePoint, ViewportTransform, WebDocument,
    WebError, difference, grid_view_for, ink::InkFootprint,
};
use crate::within_resident_tile_budget;

impl WebDocument {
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

    fn start_stroke(
        &mut self,
        point: StrokePoint,
        scale: f64,
        grid_view: Option<ViewportTransform>,
    ) -> Result<CanvasUpdate, WebError> {
        let dabs = self.capture_stroke(point, scale, grid_view)?;
        self.paint_or_cancel(&dabs)
    }

    /// Applies one document-space sample. Batch coalesced browser samples in order.
    /// # Errors
    /// Invalid/nonfinite input or exhausted work bounds cancel the whole live stroke.
    pub fn move_stroke(&mut self, point: StrokePoint) -> Result<CanvasUpdate, WebError> {
        self.require_headless_stroke()?;
        self.advance_stroke(point, PointerPhase::Move)
    }

    /// Finishes at the supplied endpoint, adding exactly one non-empty history step.
    /// # Errors
    /// Invalid input or exhausted work bounds cancel the stroke. No-op paint is not an error.
    pub fn end_stroke(&mut self, point: StrokePoint) -> Result<CanvasUpdate, WebError> {
        self.require_headless_stroke()?;
        if let Some(dabs) = self.grid_dabs(point)
            && let Some(update) = self.finish_grid_stroke(&dabs)
        {
            return Ok(update);
        }
        self.advance_stroke(point, PointerPhase::End)?;
        self.end_active_stroke(None)
    }

    fn require_headless_stroke(&self) -> Result<(), WebError> {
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

    fn paint_or_cancel(&mut self, dabs: &[BrushDab]) -> Result<CanvasUpdate, WebError> {
        match self.paint_dabs(dabs) {
            Ok(update) => Ok(update),
            Err(error) => {
                self.cancel_stroke();
                Err(error)
            }
        }
    }

    pub(super) fn paint_dabs(&mut self, dabs: &[BrushDab]) -> Result<CanvasUpdate, WebError> {
        if dabs.is_empty() {
            return Ok(CanvasUpdate::default());
        }
        let stroke = self.stroke.as_mut().ok_or(WebError::NoStroke)?;
        let layer = stroke.before.active;
        let mut bounds = InkFootprint::new(stroke);
        bounds.admit(layer, 1, dabs)?;
        if stroke.ink.is_none() {
            stroke.admit_work(dabs)?;
        }
        let mut continuous = Vec::new();
        if stroke.effect == Some(BrushEffect::Smudge) {
            continuous.extend(stroke.previous_dab);
            continuous.extend_from_slice(dabs);
            stroke.previous_dab = dabs.last().copied();
        }
        let stroke = self.stroke.as_ref().ok_or(WebError::NoStroke)?;
        let renderer =
            nyatidraw_paint_gpu::HeadlessInk::renderer().map_err(WebError::EditRejected)?;
        let selection = stroke
            .selection
            .as_deref()
            .map(|m| (m.origin(), m.dimensions(), m.coverage_bytes()));
        let before = &self.artwork.tiles;
        let tiles = if stroke.mask.is_some() {
            renderer.render_mask(
                before,
                self.render_layers(),
                layer,
                dabs,
                stroke.color,
                stroke.erase,
                selection,
            )
        } else if let Some(effect) = stroke.effect {
            let dabs = if continuous.is_empty() {
                dabs
            } else {
                &continuous
            };
            renderer.render_effect(
                before,
                self.render_layers(),
                layer,
                dabs,
                effect,
                stroke.alpha_locked,
                selection,
            )
        } else {
            let [r, g, b, a] = stroke.color.map(f32::from);
            let color = if a > 0. {
                [r / a, g / a, b / a, a / 255.]
            } else {
                [0.; 4]
            };
            renderer.paint(
                before,
                layer,
                dabs,
                color,
                stroke.erase,
                stroke.alpha_locked,
                selection,
            )
        }
        .map_err(WebError::EditRejected)?;
        let mut next = self.artwork.clone();
        next.tiles = if let Some(mask) = stroke.mask {
            nyatidraw_paint_cpu::apply_rendered_mask(
                before,
                layer,
                mask,
                stroke.selection.as_deref(),
                tiles,
            )
            .map_err(|_| WebError::InvalidPixels)?
        } else {
            before
                .with_replacements(tiles)
                .map_err(|_| WebError::InvalidPixels)?
        };
        if !within_resident_tile_budget(&next.tiles) {
            return Err(WebError::LimitExceeded);
        }
        let update = difference(&self.artwork, &next, false);
        self.artwork = next;
        Ok(update)
    }
}
