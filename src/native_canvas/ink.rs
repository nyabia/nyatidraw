use super::{
    ActiveCanvas, ClosedStrokeRequest, HeadlessStrokeError, HeadlessStrokeSession, HistoryNodeId,
    LiveStrokeDisposition, SnapshotId,
};
use nyatidraw_paint_gpu::{GpuInkReadbackError, PendingInkReadback, TileRenderer};
use nyatidraw_project::ProjectCommitBatch;
use nyatidraw_stroke::StrokeCommit;

impl super::StrokePipeline {
    pub(super) fn queue_stroke_tip(&mut self, had_tip: bool) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let Some(latest) = active.path.last_input() else {
            return;
        };
        let smudge_tip = matches!(active.wet_work, Some((super::wet::Mode::Smudge, _)))
            && latest.phase == super::PointerPhase::Move;
        if !had_tip && !active.path.has_preview() && active.token.pending_dabs() == 0 && !smudge_tip
        {
            return;
        }
        let Ok(preview) = active.path.preview() else {
            self.cancel_invalid_smoothed_stroke(latest.sequence);
            return;
        };
        let samples = preview.as_slice();
        self.scratch_dabs.clear();
        if !self.evaluator.preview_dabs(
            &active.token,
            samples,
            &mut self.scratch_dabs,
            super::LIVE_DAB_LIMITS,
        ) {
            self.cancel_invalid_smoothed_stroke(latest.sequence);
            return;
        }
        if smudge_tip
            && self
                .scratch_dabs
                .last()
                .is_none_or(|dab| dab.center != latest.position_document)
        {
            self.scratch_dabs
                .push(nyatidraw_brush::dab_for(&active.brush.preset, latest));
        }
        let mut mask_budget = active.mask_work;
        if (active.mask.is_some() && mask_budget.admit(&self.scratch_dabs).is_err())
            || (active.wet_work.is_some()
                && nyatidraw_paint_cpu::wet::WetBudget::default()
                    .admit(active.layer, &self.scratch_dabs)
                    .is_err())
        {
            self.cancel_raster_work_limit(latest.sequence, None);
            return;
        }
        self.gpu_ops.push(super::GpuStrokeOp::Preview {
            generation: active.generation,
            dabs: std::mem::take(&mut self.scratch_dabs),
        });
    }
}

pub(super) enum RenderedInk {
    Captured(PendingInkReadback),
    Tiled(TileRenderer),
}

impl ActiveCanvas {
    pub(super) fn finish_ink(&mut self, mut request: ClosedStrokeRequest) -> Result<(), String> {
        request.result = Some(Box::new(self.capture_ink(&request)?));
        self.stroke.submit_to_writer(request);
        Ok(())
    }

    fn capture_ink(&mut self, request: &ClosedStrokeRequest) -> Result<RenderedInk, String> {
        let generation = request.stroke_generation;
        if self.tiled_generation.take() == Some(generation) {
            self.tiled_pending = Some(generation);
            return Ok(RenderedInk::Tiled(self.scene.tile_renderer()));
        }
        let Some((active, token, _, _)) = self.gpu_live_generation.take() else {
            return Err("missing live ink".into());
        };
        if active != generation || token.layer() != request.layer {
            return Err("stale live ink".into());
        }
        self.scene
            .discard_live_preview(token)
            .map_err(|err| format!("unsettled ink: {err:?}"))?;
        let pending = match self.scene.read_ink_async(token) {
            Ok(pending) => pending,
            Err(GpuInkReadbackError::BufferLimit { .. }) => {
                return self.defer_tile_render(token, generation);
            }
            Err(e) => return Err(format!("ink transfer: {e:?}")),
        };
        let outcome = self
            .scene
            .finish_live_stroke(token, LiveStrokeDisposition::Commit)
            .map_err(|e| format!("ink close: {e:?}"))?;
        if request.mask.is_some() {
            self.mask_state.await_mask(generation);
        } else {
            self.latest_preview_generation
                .extend(outcome.dirty_tiles.into_iter().map(|key| (key, generation)));
        }
        Ok(RenderedInk::Captured(pending))
    }

    fn defer_tile_render(
        &mut self,
        token: super::LiveStrokeToken,
        generation: u64,
    ) -> Result<RenderedInk, String> {
        self.scene
            .finish_live_stroke(token, LiveStrokeDisposition::Cancel)
            .map_err(|e| format!("tile rollback: {e:?}"))?;
        self.tiled_pending = Some(generation);
        Ok(RenderedInk::Tiled(self.scene.tile_renderer()))
    }
}

impl ClosedStrokeRequest {
    pub(super) fn prepare(
        &mut self,
        session: &HeadlessStrokeSession,
        snapshot: SnapshotId,
        history: HistoryNodeId,
    ) -> Result<ProjectCommitBatch, HeadlessStrokeError> {
        let Some(result) = self.result.take() else {
            #[cfg(test)]
            return session.prepare_round_stroke_with_options(
                &nyatidraw_paint_gpu::HeadlessInk,
                snapshot,
                history,
                self.end_timestamp_ns,
                self.layer,
                self.brush,
                self.recorded.clone(),
                self.color,
                std::mem::take(&mut self.samples),
                self.selection.take(),
                self.alpha_locked,
            );
            #[cfg(not(test))]
            return Err(HeadlessStrokeError::GpuInkUnavailable);
        };
        let commit = StrokeCommit::seal_with_options(
            session.current_snapshot(),
            self.layer,
            session.tiles(),
            self.brush,
            self.recorded.clone(),
            self.color,
            std::mem::take(&mut self.samples),
            self.selection.take(),
            self.alpha_locked,
        )
        .map_err(HeadlessStrokeError::Seal)?;
        let tiles = match *result {
            RenderedInk::Captured(readback) => readback
                .resolve()
                .map_err(|e| format!("ink mapping: {e:?}")),
            RenderedInk::Tiled(renderer) => renderer
                .render_sealed(&commit, session.tiles())
                .map_err(|e| format!("{e:?}")),
        }
        .map_err(|e| {
            eprintln!("GPU ink unavailable: {e}");
            HeadlessStrokeError::GpuInkUnavailable
        })?;
        session.prepare_rendered_stroke(snapshot, history, self.end_timestamp_ns, commit, tiles)
    }
}
