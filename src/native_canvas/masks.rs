use super::{
    ActiveCanvas, ArtworkOutcome, ClosedStrokeCompletion, ClosedStrokeRequest, CommandRejectReason,
    EditCommand, EditFailure, HeadlessStrokeSession, HistoryMove, HistoryNodeId, LayerTree,
    ProjectDb, SnapshotId, TileSnapshot, WorkerRequest, animation, ink::RenderedInk,
    next_layer_node_id, sync_channel, system_timestamp_ns,
};
use nyatidraw_api::{MaskCommand, RasterEditTarget};
use nyatidraw_paint_cpu::SelectionMask;

#[derive(Default)]
pub(super) struct CanvasState {
    generation: u64,
    retire: Option<MaskAdoption>,
}

enum MaskAdoption {
    Capture,
    Rebuild,
}

impl CanvasState {
    pub(super) fn await_mask(&mut self, generation: u64) {
        self.generation = generation;
        self.retire = None;
    }
}

impl ActiveCanvas {
    pub(super) fn synchronize_mask_target(&mut self) {
        let target = nyatidraw_editor::masks::valid_raster_target(
            &self.authoritative_tree,
            self.active_layer,
            self.projection.current().raster_target,
        );
        self.stroke.selected_mask = match target {
            RasterEditTarget::Mask { layer, .. } => self
                .authoritative_tree
                .raster(layer)
                .and_then(|node| node.mask),
            RasterEditTarget::Image(_) => None,
        };
    }

    pub(super) fn guard_mask_edit(&self, command: &EditCommand) -> Result<(), CommandRejectReason> {
        if matches!(
            self.projection.current().raster_target,
            Some(RasterEditTarget::Mask { .. })
        ) && !nyatidraw_editor::masks::edit_allowed_on_mask(command)
        {
            self.stroke.live_ink.publish_activation_notice(
                "이 편집은 레이어의 이미지 대상을 선택한 뒤 사용하세요.".into(),
            );
            return Err(CommandRejectReason::InvalidLayerMove);
        }
        Ok(())
    }

    pub(super) fn enqueue_mask(
        &mut self,
        command: MaskCommand,
    ) -> Result<bool, CommandRejectReason> {
        self.ensure_artwork_command_idle()?;
        let editable = self.animation.state.edit_tree(&self.authoritative_tree);
        if editable.raster(command.layer()).is_none() {
            return Err(CommandRejectReason::UnknownLayer);
        }
        if !self.stroke.live_ink.try_pause_for_edit() {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        let (reply, received) = sync_channel(1);
        self.enqueue_artwork(
            WorkerRequest::Mask { command, reply },
            received,
            Some(command.layer()),
        )
    }

    pub(super) fn adopt_mask_snapshot(
        &mut self,
        snapshot: &TileSnapshot,
    ) -> Result<(), CommandRejectReason> {
        self.scene
            .replace_mask_tiles(snapshot)
            .map_err(|_| CommandRejectReason::WorkspaceFailed)?;
        self.mask_state = CanvasState::default();
        Ok(())
    }

    pub(super) fn adopt_mask_completion(&mut self, generation: u64) {
        self.mask_state.retire = match generation.cmp(&self.mask_state.generation) {
            std::cmp::Ordering::Less => None,
            std::cmp::Ordering::Equal => Some(MaskAdoption::Capture),
            std::cmp::Ordering::Greater => Some(MaskAdoption::Rebuild),
        };
    }

    pub(super) fn retire_mask_surfaces(&mut self) -> Result<(), String> {
        if self.scene.has_live_mask() {
            return Ok(());
        }
        match self.mask_state.retire.take() {
            Some(MaskAdoption::Capture) => self.scene.acknowledge_mask_ink(&self.committed_tiles),
            Some(MaskAdoption::Rebuild) => self
                .scene
                .replace_mask_tiles(&self.committed_tiles)
                .map_err(|error| format!("Mask adoption: {error:?}"))?,
            None => {}
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute(
    command: MaskCommand,
    tree: &mut LayerTree,
    animation: &animation::State,
    session: &mut HeadlessStrokeSession,
    selection: Option<&SelectionMask>,
    next_id: &mut u128,
    db: &ProjectDb,
) -> Result<ArtworkOutcome, EditFailure> {
    if animation.edit_tree(tree).raster(command.layer()).is_none() {
        return Err(EditFailure::Rejected(
            "Mask owner is outside the current frame".into(),
        ));
    }
    let mask_id = next_layer_node_id(tree).map_err(EditFailure::Rejected)?;
    let prepared = nyatidraw_editor::masks::prepare_mask_edit(
        command,
        tree,
        session.tiles(),
        selection,
        mask_id,
    )
    .map_err(EditFailure::Rejected)?;
    if prepared.changed {
        commit(
            session,
            next_id,
            db,
            &prepared.tree,
            prepared.tiles.clone(),
            system_timestamp_ns(),
        )
        .map_err(EditFailure::Fatal)?;
        tree.clone_from(&prepared.tree);
    }
    Ok(ArtworkOutcome::Mask {
        moved: HistoryMove {
            tiles: prepared.changed.then_some(prepared.tiles),
            tree: prepared.tree_changed.then_some(prepared.tree),
            canvas: None,
            history: session.history_projection(),
            worker_timing: None,
        },
        target: prepared.target,
        changed: prepared.changed,
    })
}

fn commit(
    session: &mut HeadlessStrokeSession,
    next_id: &mut u128,
    db: &ProjectDb,
    tree: &LayerTree,
    after: TileSnapshot,
    timestamp: u64,
) -> Result<(), String> {
    let next = next_id
        .checked_add(1)
        .ok_or("project identifier exhausted")?;
    let batch = session
        .prepare_structural_change(
            SnapshotId(*next_id),
            HistoryNodeId(*next_id),
            timestamp,
            after,
        )
        .map_err(|error| format!("Mask prepare: {error:?}"))?;
    db.commit_structural_with_layer_tree(&batch, tree)
        .map_err(|error| format!("Mask durable commit: {error}"))?;
    session
        .accept_structural_change(&batch)
        .map_err(|error| format!("Mask accept: {error:?}"))?;
    *next_id = next;
    Ok(())
}

pub(super) fn commit_stroke(
    request: &mut ClosedStrokeRequest,
    tree: &LayerTree,
    editable: &LayerTree,
    session: &mut HeadlessStrokeSession,
    next_id: &mut u128,
    db: &ProjectDb,
) -> Result<ClosedStrokeCompletion, String> {
    let mask = request.mask.ok_or("Missing captured mask")?;
    let owner = editable
        .raster(request.layer)
        .ok_or("Mask owner is outside the current frame")?;
    if owner.locked || owner.mask != Some(mask) {
        return Err("Captured mask target changed before commit".into());
    }
    let render = |renderer: &nyatidraw_paint_gpu::TileRenderer| {
        let mut dabs = Vec::new();
        nyatidraw_brush::replay_round_stroke(
            &request.brush,
            &request.recorded,
            &request.samples,
            &mut dabs,
        )
        .map_err(|e| format!("Mask samples: {e:?}"))?;
        renderer.render_mask(
            session.tiles(),
            editable,
            request.layer,
            &dabs,
            request.color.0,
            request.samples.first().is_some_and(|s| s.eraser),
            request
                .selection
                .as_deref()
                .map(|m| (m.origin(), m.dimensions(), m.coverage_bytes())),
        )
    };
    let tiles = match request.result.take().map(|ink| *ink) {
        Some(RenderedInk::Captured(pending)) => pending
            .resolve()
            .map_err(|e| format!("Mask transfer: {e:?}"))?,
        Some(RenderedInk::Tiled(renderer)) => render(&renderer)?,
        #[cfg(test)]
        None => render(nyatidraw_paint_gpu::HeadlessInk::renderer()?)?,
        #[cfg(not(test))]
        None => return Err("Missing GPU mask result".into()),
    };
    let after = nyatidraw_paint_cpu::apply_rendered_mask(
        session.tiles(),
        request.layer,
        mask,
        request.selection.as_deref(),
        tiles,
    )
    .map_err(|e| format!("Mask validation: {e:?}"))?;
    let changed = after.root() != session.tiles().root();
    if changed {
        commit(
            session,
            next_id,
            db,
            tree,
            after.clone(),
            request.end_timestamp_ns,
        )?;
    }
    Ok(ClosedStrokeCompletion {
        ordinal: request.ordinal,
        stroke_generation: request.stroke_generation,
        tiles: Vec::new(),
        mask: true,
        snapshot: after,
        history: changed.then(|| session.history_projection()),
    })
}
