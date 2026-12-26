pub mod brush_library;
pub mod brush_preview;
pub mod canvas_size;
pub mod layout_codec;
pub mod layout_store;
mod mask_preview;
pub mod palette;
pub mod picker_loupe;
pub mod preview;
pub mod tool_shortcuts;
pub mod workspace_appearance;
pub use palette::PalettePins;

#[must_use]
pub fn can_begin_transform(projection: &nyatidraw_api::UiProjection) -> bool {
    !projection.edit.busy
        && projection.edit.transform.is_none()
        && projection.edit.color_adjustment.is_none()
        && !projection.animation.playing
        && !matches!(
            projection.raster_target,
            Some(nyatidraw_api::RasterEditTarget::Mask { .. })
        )
        && projection.active_layer.is_some_and(|id| {
            projection.layers.iter().any(|layer| {
                layer.id == nyatidraw_api::LayerTreeNodeId::Raster(id)
                    && !layer.locked
                    && !layer.alpha_locked
            })
        })
}

#[must_use]
pub fn reject_label(reason: nyatidraw_api::CommandRejectReason) -> &'static str {
    use nyatidraw_api::CommandRejectReason::{
        CommandQueueBusy, InvalidLayerMove, InvalidLayout, InvalidViewport, LayerLocked,
        RevisionExhausted, StaleProjection, UnknownLayer, UnsupportedCommand, WorkspaceFailed,
    };
    match reason {
        StaleProjection { .. } => "화면 상태가 바뀌었습니다. 다시 시도하세요",
        UnknownLayer => "레이어를 찾을 수 없습니다",
        LayerLocked => "잠긴 레이어가 있습니다. 먼저 잠금을 해제하세요",
        InvalidLayerMove => "그 위치로 레이어를 옮길 수 없습니다",
        InvalidLayout => "패널 배치를 적용할 수 없습니다",
        InvalidViewport => "보기 위치를 적용할 수 없습니다",
        CommandQueueBusy => "다른 작업을 처리 중입니다. 잠시 후 다시 시도하세요",
        WorkspaceFailed => "작업공간 오류로 명령을 적용하지 못했습니다",
        UnsupportedCommand => "현재 상태에서는 사용할 수 없는 명령입니다",
        RevisionExhausted => "상태 번호 한도에 도달했습니다",
    }
}
