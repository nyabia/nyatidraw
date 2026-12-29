use super::{
    ActiveCanvas, BrushMode, ClosedStrokeCompletion, ClosedStrokeRequest, DrawingConfig,
    DrawingTool, HeadlessStrokeSession, HistoryNodeId, LayerTree, ProjectDb, SnapshotId,
    ink::RenderedInk,
};
pub(super) use nyatidraw_paint_gpu::BrushEffect as Mode;

pub(super) fn mode(drawing: &DrawingConfig) -> Option<Mode> {
    if drawing.tool != DrawingTool::Brush {
        return None;
    }
    match drawing.brush_settings.mode {
        BrushMode::Smudge => Some(Mode::Smudge),
        BrushMode::Blur => Some(Mode::Blur),
        _ if drawing.brush_settings.material.pickup > 0
            || drawing.brush_blend_mode != nyatidraw_api::LayerBlendMode::Normal =>
        {
            Some(Mode::Blend(
                drawing.brush_blend_mode,
                drawing.stroke_color().0,
            ))
        }
        _ => None,
    }
}

impl ActiveCanvas {
    pub(super) fn stroke_layer_locked(&self) -> bool {
        let tree = self.scene.tree();
        let Some(layer) = tree.raster(self.active_layer) else {
            return true;
        };
        if layer.locked || mode(&self.drawing).is_none() {
            return layer.locked;
        }
        let solo = self
            .projection
            .current()
            .solo_node
            .unwrap_or(nyatidraw_api::LayerTreeNodeId::Group(tree.root_id()));
        !layer.visible
            || !nyatidraw_document::composition_scope_nodes(
                tree.root(),
                nyatidraw_document::CompositionScope::Solo(solo),
            )
            .contains(&nyatidraw_api::LayerTreeNodeId::Raster(self.active_layer))
    }
}

pub(super) fn commit_stroke(
    mode: Mode,
    request: &mut ClosedStrokeRequest,
    editable: &LayerTree,
    session: &mut HeadlessStrokeSession,
    next_id: &mut u128,
    db: &ProjectDb,
) -> Result<ClosedStrokeCompletion, String> {
    let owner = editable
        .raster(request.layer)
        .ok_or("현재 프레임에 레이어가 없습니다.")?;
    if owner.locked || !owner.visible || owner.alpha_locked != request.alpha_locked {
        return Err("편집 중 레이어 상태가 변경되었습니다.".into());
    }
    let edits = match request.result.take().map(|ink| *ink) {
        Some(RenderedInk::Captured(pending)) => pending
            .resolve()
            .map_err(|e| format!("픽셀 전송 실패: {e:?}"))?,
        Some(RenderedInk::Tiled(renderer)) => {
            render_tiles(&renderer, request, mode, editable, session)?
        }
        #[cfg(test)]
        None => render_tiles(
            nyatidraw_paint_gpu::HeadlessInk::renderer()?,
            request,
            mode,
            editable,
            session,
        )?,
        #[cfg(not(test))]
        None => return Err("GPU 브러시 결과를 받지 못했습니다.".into()),
    };
    let mut dirty = Vec::with_capacity(edits.len());
    for (key, bytes) in &edits {
        if key.layer != request.layer {
            return Err("GPU 브러시 레이어 불일치".into());
        }
        nyatidraw_stroke::validate_ink_tile(
            session.tiles(),
            *key,
            bytes,
            request.selection.as_deref(),
            request.alpha_locked,
            false,
        )
        .map_err(|e| format!("브러시 픽셀 검증 실패: {e:?}"))?;
        dirty.push(*key);
    }
    let mut completion = ClosedStrokeCompletion {
        ordinal: request.ordinal,
        stroke_generation: request.stroke_generation,
        tiles: Vec::new(),
        snapshot: session.tiles().clone(),
        mask: false,
        history: None,
    };
    if dirty.is_empty() {
        return Ok(completion);
    }
    let after = session
        .tiles()
        .with_replacements(edits)
        .map_err(|error| format!("타일 교체 실패: {error:?}"))?;
    if after.root() == session.tiles().root() {
        return Ok(completion);
    }
    let next = next_id
        .checked_add(1)
        .ok_or("프로젝트 식별자 한도를 초과했습니다.")?;
    let batch = session
        .prepare_structural_change(
            SnapshotId(*next_id),
            HistoryNodeId(*next_id),
            request.end_timestamp_ns,
            after,
        )
        .map_err(|error| format!("편집 기록 준비 실패: {error:?}"))?;
    db.commit_structural(&batch)
        .map_err(|error| format!("편집 기록 저장 실패: {error}"))?;
    session
        .accept_structural_change(&batch)
        .map_err(|error| format!("편집 기록 적용 실패: {error:?}"))?;
    *next_id = next;
    completion.tiles = dirty;
    completion.snapshot = session.tiles().clone();
    completion.history = Some(session.history_projection());
    Ok(completion)
}

fn render_tiles(
    renderer: &nyatidraw_paint_gpu::TileRenderer,
    request: &ClosedStrokeRequest,
    mode: Mode,
    editable: &LayerTree,
    session: &HeadlessStrokeSession,
) -> Result<Vec<(super::TileKey, Vec<u8>)>, String> {
    let mut dabs = Vec::new();
    nyatidraw_brush::replay_round_stroke(
        &request.brush,
        &request.recorded,
        &request.samples,
        &mut dabs,
    )
    .map_err(|e| format!("획 검증 실패: {e:?}"))?;
    if mode == Mode::Smudge {
        dabs.push(nyatidraw_brush::dab_for(
            &request.brush.preset,
            *request.samples.last().ok_or("빈 획")?,
        ));
    }
    renderer.render_effect(
        session.tiles(),
        editable,
        request.layer,
        &dabs,
        mode,
        request.alpha_locked,
        request
            .selection
            .as_deref()
            .map(|m| (m.origin(), m.dimensions(), m.coverage_bytes())),
    )
}
