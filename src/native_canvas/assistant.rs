//! Document requests share the native command FIFO. No raw device events enter it.
use super::{
    ActiveCanvas, Arc, BrushSnapshot, ClosedStrokeRequest, DrawingConfig, DrawingTool, EditFailure,
    EditOutcome, HeadlessStrokeSession, HistoryNodeId, Instant, LayerId, LayerTree, PointerPhase,
    ProjectDb, Revision, SnapshotId, StylusSample, SyncSender, TileSnapshot, WorkerRequest, ink,
    sync_channel, system_timestamp_ns, wet,
};
use nyatidraw_api::{BrushPresetValues, RasterEditTarget, UiProjection};
use nyatidraw_editor::layer_edit::PreparedLayerEdit;
use nyatidraw_paint_gpu::TileRenderer;

pub(crate) struct Snapshot {
    pub ui: UiProjection,
    pub renderer: TileRenderer,
    pub tree: LayerTree,
    pub tiles: TileSnapshot,
    pub next_layer: u128,
    pub selection: Option<Arc<nyatidraw_paint_cpu::SelectionMask>>,
}

pub(crate) struct Request {
    pub epoch: u64,
    pub action: Access,
}

pub(crate) enum Access {
    Inspect(SyncSender<Result<Snapshot, String>>),
    Write {
        revision: Revision,
        change: Box<Change>,
        reply: SyncSender<Result<(), String>>,
    },
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentRequest")
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

pub(crate) enum Change {
    Layer {
        prepared: PreparedLayerEdit,
        replacement: Option<TileSnapshot>,
    },
    Paint(Stroke),
}

pub(crate) struct Stroke {
    pub layer: LayerId,
    pub brush: BrushPresetValues,
    pub color: [u8; 4],
    pub points: Vec<[f64; 3]>,
    pub seed: u64,
}

impl ActiveCanvas {
    pub(super) fn access_document(&mut self, request: Request) {
        let ready = if request.epoch != self.stroke.live_ink.project_epoch() {
            Err("The selected document has changed. Start a new session.".to_string())
        } else if self.stroke.live_ink.workspace_failed() || self.stroke.live_ink.is_closing() {
            Err("The editor is closing or unavailable.".to_string())
        } else {
            self.ensure_pixel_state_idle()
                .map_err(|_| "Finish the current stroke or operation first.".to_string())
        };
        match request.action {
            Access::Inspect(reply) => {
                let _ = reply.send(ready.map(|()| Snapshot {
                    ui: self.projection.current().clone(),
                    renderer: self.scene.tile_renderer(),
                    tree: self.animation.state.edit_tree(&self.authoritative_tree),
                    tiles: self.committed_tiles.clone(),
                    next_layer: self.next_layer_node_id,
                    selection: self.selection.clone(),
                }));
            }
            Access::Write {
                revision,
                change,
                reply,
            } => {
                let _ = reply.send(ready.and_then(|()| self.submit_change(revision, *change)));
            }
        }
    }

    fn submit_change(&mut self, revision: Revision, change: Change) -> Result<(), String> {
        let ui = self.projection.current();
        if ui.revision != revision || revision.checked_next().is_none() {
            return Err("Drawing changed. Read project_info and retry.".into());
        }
        if ui.edit.color_adjustment.is_some()
            || ui.edit.transform.is_some()
            || ui.animation.playing
            || matches!(ui.raster_target, Some(RasterEditTarget::Mask { .. }))
        {
            return Err("Finish the preview, stop playback and select a raster layer.".into());
        }
        self.ensure_artwork_command_idle()
            .map_err(|e| format!("Document not ready: {e:?}"))?;
        if !self.stroke.live_ink.try_pause_for_edit() {
            return Err("An input gesture is active.".into());
        }
        let result = match change {
            Change::Layer {
                prepared,
                replacement,
            } => self.commit_layer_edit(prepared, replacement),
            Change::Paint(stroke) => {
                let (reply, received) = sync_channel(1);
                let renderer = self.scene.tile_renderer();
                let mut drawing = self.drawing;
                drawing.apply_brush_preset(stroke.brush);
                drawing.color = stroke.color;
                self.enqueue_artwork(
                    WorkerRequest::PaintPath {
                        stroke: Box::new(stroke),
                        renderer,
                        drawing,
                        reply,
                    },
                    received,
                    None,
                )
            }
        };
        if self.artwork_job.is_none() {
            self.stroke.live_ink.resume_after_edit();
        }
        result.map_err(|e| format!("Cannot apply change: {e:?}"))?;
        self.publish_current_projection();
        Ok(())
    }
}

impl Stroke {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit(
        self,
        renderer: TileRenderer,
        drawing: &DrawingConfig,
        session: &mut HeadlessStrokeSession,
        tree: &LayerTree,
        selection: Option<&Arc<nyatidraw_paint_cpu::SelectionMask>>,
        db: &ProjectDb,
        next_id: &mut u128,
    ) -> Result<EditOutcome, EditFailure> {
        let layer = tree
            .raster(self.layer)
            .ok_or_else(|| EditFailure::Rejected("Missing layer".into()))?;
        if layer.locked || !layer.visible {
            return Err(EditFailure::Rejected(
                "Draw on a visible, unlocked layer.".into(),
            ));
        }
        let next = next_id
            .checked_add(1)
            .ok_or_else(|| EditFailure::Rejected("History exhausted".into()))?;
        let mut request = self
            .seal_path(renderer, drawing, selection.cloned(), layer.alpha_locked)
            .map_err(EditFailure::Rejected)?;
        if let Some(mode) = request.wet {
            wet::commit_stroke(
                mode,
                &mut request,
                tree,
                session,
                next_id,
                &mut super::StrokeWriter::immediate(db),
            )
            .map_err(EditFailure::Rejected)?;
        } else {
            let batch = request
                .prepare(session, SnapshotId(*next_id), HistoryNodeId(*next_id))
                .map_err(|e| EditFailure::Rejected(format!("Cannot paint this path: {e:?}")))?;
            if batch.materialized.after.root() != session.tiles().root() {
                db.commit(&batch)
                    .map_err(|e| EditFailure::Fatal(format!("Stroke persistence failed: {e}")))?;
                session
                    .accept_committed(&batch)
                    .map_err(|e| EditFailure::Fatal(format!("Stroke adoption failed: {e:?}")))?;
                *next_id = next;
            }
        }
        Ok(EditOutcome {
            tree: None,
            active_layer: None,
            sampled_color: None,
            tiles: Some(session.tiles().clone()),
            canvas: None,
            selection: selection.cloned(),
            history: session.history_projection(),
        })
    }

    fn seal_path(
        self,
        renderer: TileRenderer,
        drawing: &DrawingConfig,
        selection: Option<Arc<nyatidraw_paint_cpu::SelectionMask>>,
        alpha_locked: bool,
    ) -> Result<ClosedStrokeRequest, String> {
        use nyatidraw_brush::{BrushEvaluator, RoundBrushEvaluator, begin_round_stroke};
        use nyatidraw_input::{PenButtons, Point};
        if !self.brush.valid() || !(1..=4096).contains(&self.points.len()) {
            return Err("Invalid brush or path length".into());
        }
        let count = self.points.len().max(2);
        let eraser = self.brush.tool == DrawingTool::Eraser;
        let mut samples = Vec::with_capacity(count);
        let mut length = 0.;
        for i in 0..count {
            let [x, y, p] = self.points[i.min(self.points.len() - 1)];
            if !(-1_048_576.0..=1_048_576.0).contains(&x)
                || !(-1_048_576.0..=1_048_576.0).contains(&y)
                || !(0.0..=1.0).contains(&p)
            {
                return Err("Invalid path point.".into());
            }
            if i > 0 {
                let [x0, y0, _] = self.points[i - 1];
                length += (x - x0).hypot(y - y0);
            }
            let phase = if i == 0 {
                PointerPhase::Begin
            } else if i + 1 == count {
                PointerPhase::End
            } else {
                PointerPhase::Move
            };
            let sequence = i as u64 + 1;
            samples.push(StylusSample {
                sequence,
                timestamp_ns: sequence * 1_000_000,
                device_id: 0,
                phase,
                position_document: Point { x, y },
                #[allow(clippy::cast_possible_truncation)]
                pressure: p as f32,
                tilt: None,
                twist_radians: None,
                tangential_pressure: None,
                buttons: PenButtons::default(),
                eraser,
                viewport_revision: 0,
            });
        }
        let preset = drawing.preset();
        if length > 16_384. || length * f64::from(preset.size_px) > 8_388_608. {
            return Err("Split the path into shorter strokes.".into());
        }
        let mut evaluator = RoundBrushEvaluator::new(self.seed);
        let mut dabs = Vec::new();
        let mut token = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut dabs);
        evaluator.push(&mut token, &samples[1..], &mut dabs);
        let recorded = evaluator.end(token, &mut dabs);
        if dabs
            .iter()
            .map(|d| f64::from(d.radius_px).powi(2) * 4.)
            .sum::<f64>()
            > 512. * 1024. * 1024.
        {
            return Err("Reduce brush diameter or split the stroke.".into());
        }
        if wet::mode(drawing).is_some() {
            nyatidraw_paint_cpu::wet::WetBudget::default()
                .admit(self.layer, &dabs)
                .map_err(|_| "Wet brush path is too large")?;
        }
        Ok(ClosedStrokeRequest {
            result: Some(Box::new(ink::RenderedInk::Tiled(renderer))),
            wet: wet::mode(drawing),
            mask: None,
            alpha_locked,
            selection,
            ordinal: 0,
            stroke_generation: 0,
            layer: self.layer,
            recorded,
            samples,
            brush: BrushSnapshot { preset },
            color: drawing.stroke_color(),
            end_timestamp_ns: system_timestamp_ns(),
            enqueued_at: Instant::now(),
        })
    }
}
