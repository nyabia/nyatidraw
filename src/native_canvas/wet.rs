use super::{
    ActiveCanvas, Arc, BTreeMap, BrushDab, BrushMode, ClosedStrokeCompletion, ClosedStrokeRequest,
    DrawingConfig, DrawingTool, HeadlessStrokeSession, HistoryNodeId, LayerId, LayerTree,
    LiveStrokeDisposition, ProjectDb, SnapshotId, TILE_BYTE_LEN, TRANSPARENT_HISTORY_TILE, TileKey,
};
use nyatidraw_paint_cpu::{SelectionMask, wet::WetStroke};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Smudge,
    Blur,
    Blend(nyatidraw_api::LayerBlendMode, [u8; 4]),
}

impl Mode {
    fn stroke(self) -> WetStroke {
        match self {
            Self::Blend(mode, color) => WetStroke::blend(mode, color),
            Self::Smudge => WetStroke::new(BrushMode::Smudge).expect("smudge"),
            Self::Blur => WetStroke::new(BrushMode::Blur).expect("blur"),
        }
    }
}

pub(super) fn mode(drawing: &DrawingConfig) -> Option<Mode> {
    if drawing.tool != DrawingTool::Brush {
        return None;
    }
    match drawing.brush_settings.mode {
        BrushMode::Smudge => Some(Mode::Smudge),
        BrushMode::Blur => Some(Mode::Blur),
        _ if drawing.brush_blend_mode != nyatidraw_api::LayerBlendMode::Normal => Some(
            Mode::Blend(drawing.brush_blend_mode, drawing.stroke_color().0),
        ),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Display {
    pub(super) completed: u64,
    pub(super) preview: Option<Preview>,
}

pub(super) struct Preview {
    pub(super) generation: u64,
    after_ordinal: u64,
    layer: LayerId,
    alpha_locked: bool,
    selection: Option<Arc<SelectionMask>>,
    stroke: WetStroke,
    waiting: Vec<BrushDab>,
    edits: BTreeMap<TileKey, Vec<u8>>,
}

impl Preview {
    pub(super) fn new(
        generation: u64,
        after_ordinal: u64,
        layer: LayerId,
        alpha_locked: bool,
        selection: Option<Arc<SelectionMask>>,
        mode: Mode,
    ) -> Self {
        Self {
            generation,
            after_ordinal,
            layer,
            alpha_locked,
            selection,
            stroke: mode.stroke(),
            waiting: Vec::new(),
            edits: BTreeMap::new(),
        }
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

    // An earlier GPU-only preview is not a valid pixel source. Wait for its CPU
    // completion without stalling input; the writer already has the same FIFO.
    pub(super) fn apply_wet_preview(&mut self, mut dabs: Vec<BrushDab>) -> Result<(), String> {
        let Some(preview) = self.wet.preview.as_mut() else {
            return Ok(());
        };
        if self.wet.completed < preview.after_ordinal {
            if preview.waiting.is_empty() {
                preview.waiting = dabs;
            } else {
                preview.waiting.append(&mut dabs);
            }
            return Ok(());
        }
        if !preview.waiting.is_empty() {
            preview.waiting.append(&mut dabs);
            dabs = std::mem::take(&mut preview.waiting);
        }
        if dabs.is_empty() {
            return Ok(());
        }
        let dirty = preview
            .stroke
            .paint(
                preview.layer,
                &dabs,
                preview.alpha_locked,
                preview.selection.as_deref(),
                |key| self.cpu_tiles.get(&key).map(Vec::as_slice),
                &mut preview.edits,
            )
            .map_err(|error| format!("브러시 미리보기 실패: {error:?}"))?;
        for key in dirty {
            self.scene
                .upload_closed_tile(key, &preview.edits[&key])
                .map_err(|error| format!("브러시 미리보기 표시 실패: {error:?}"))?;
        }
        Ok(())
    }

    pub(super) fn finish_wet_preview(
        &mut self,
        generation: u64,
        disposition: LiveStrokeDisposition,
    ) -> bool {
        if self
            .wet
            .preview
            .as_ref()
            .is_none_or(|p| p.generation != generation)
        {
            return false;
        }
        let preview = self.wet.preview.take().expect("matched preview");
        if disposition == LiveStrokeDisposition::Commit {
            self.latest_preview_generation
                .extend(preview.edits.into_keys().map(|key| (key, generation)));
        } else {
            for key in preview.edits.into_keys() {
                let pixels = self
                    .cpu_tiles
                    .get(&key)
                    .map_or(TRANSPARENT_HISTORY_TILE.as_slice(), Vec::as_slice);
                if let Err(error) = self.scene.upload_closed_tile(key, pixels) {
                    self.stroke
                        .live_ink
                        .publish_workspace_error(format!("브러시 미리보기 취소 실패: {error:?}"));
                    break;
                }
            }
        }
        true
    }
}

pub(super) fn commit_stroke(
    mode: Mode,
    request: &ClosedStrokeRequest,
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
    let mut dabs = Vec::new();
    nyatidraw_brush::replay_round_stroke(
        &request.brush,
        &request.recorded,
        &request.samples,
        &mut dabs,
    )
    .map_err(|error| format!("획 재생 실패: {error:?}"))?;
    // A short drag can end before a wide brush has emitted its second dab.
    if mode == Mode::Smudge {
        dabs.push(nyatidraw_brush::dab_for(
            &request.brush.preset,
            *request.samples.last().expect("validated replay"),
        ));
    }
    let mut edits = BTreeMap::new();
    let dirty = mode
        .stroke()
        .paint(
            request.layer,
            &dabs,
            request.alpha_locked,
            request.selection.as_deref(),
            |key| {
                session
                    .tiles()
                    .get(key)
                    .map(nyatidraw_tiles::TileObject::pixels)
            },
            &mut edits,
        )
        .map_err(|error| format!("픽셀 편집 실패: {error:?}"))?;
    let mut completion = ClosedStrokeCompletion {
        ordinal: request.ordinal,
        stroke_generation: request.stroke_generation,
        tiles: Vec::new(),
        coverage: None,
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
    completion.tiles = dirty
        .into_iter()
        .map(|key| {
            let pixels = session
                .tiles()
                .get(key)
                .map_or_else(|| vec![0; TILE_BYTE_LEN], |tile| tile.pixels().to_vec());
            (key, pixels)
        })
        .collect();
    completion.history = Some(session.history_projection());
    Ok(completion)
}
