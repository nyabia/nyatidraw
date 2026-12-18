use super::{
    ActiveCanvas, ClosedStrokeRequest, HeadlessStrokeError, HeadlessStrokeSession, HistoryNodeId,
    LiveStrokeDisposition, LiveStrokeError, SnapshotId, mouse_grid,
};
use nyatidraw_paint_gpu::{GpuInkReadbackError, PendingInkReadback, TileRenderer};
use nyatidraw_project::ProjectCommitBatch;
use nyatidraw_stroke::StrokeCommit;

pub(super) enum RenderedInk {
    Captured(PendingInkReadback),
    Tiled(TileRenderer),
}

impl ActiveCanvas {
    pub(super) fn finish_ink(&mut self, mut request: ClosedStrokeRequest) -> Result<(), String> {
        let refined = request.mask.is_none()
            && request.wet.is_none()
            && request.mouse_grid_view.take().is_some_and(|view| {
                mouse_grid::refine(view, &request.brush.preset, &mut request.samples)
            });
        request.result = Some(Box::new(self.capture_ink(&request, refined)?));
        self.stroke.submit_to_writer(request);
        Ok(())
    }

    fn capture_ink(
        &mut self,
        request: &ClosedStrokeRequest,
        refined: bool,
    ) -> Result<RenderedInk, String> {
        let generation = request.stroke_generation;
        if self.tiled_generation.take() == Some(generation) {
            self.tiled_pending = Some(generation);
            return Ok(RenderedInk::Tiled(self.scene.tile_renderer()));
        }
        let Some((active, mut token, eraser, locked)) = self.gpu_live_generation.take() else {
            return Err("missing live ink".into());
        };
        if active != generation || token.layer() != request.layer {
            return Err("stale live ink".into());
        }
        if refined {
            let mut dabs = Vec::new();
            nyatidraw_brush::replay_round_stroke(
                &request.brush,
                &request.recorded,
                &request.samples,
                &mut dabs,
            )
            .map_err(|e| format!("integer mouse sample validation: {e:?}"))?;
            token = self
                .scene
                .replace_live_stroke(request.layer)
                .map_err(|e| format!("integer mouse rollback: {e:?}"))?
                .active;
            let painter = if eraser {
                &mut self.eraser
            } else if locked {
                &mut self.alpha_painter
            } else {
                &mut self.painter
            };
            match self.scene.apply_live_dabs(painter, token, &dabs) {
                Ok(_) => {}
                Err(LiveStrokeError::SparseAtlasExhausted) => {
                    return self.defer_tile_render(token, generation);
                }
                Err(e) => return Err(format!("integer mouse ink: {e:?}")),
            }
        }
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
