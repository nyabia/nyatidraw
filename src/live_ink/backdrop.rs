use super::LiveInkBridge;

#[derive(PartialEq)]
pub(crate) struct BackdropView {
    pub(crate) input_busy: bool,
    size: [u32; 2],
    scale: f32,
    pub(crate) epoch: u64,
    revision: nyatidraw_api::Revision,
    view: nyatidraw_api::ViewportProjection,
    edit: nyatidraw_api::EditProjection,
    frame: Option<nyatidraw_api::FrameId>,
    onion_skin: bool,
    playing: bool,
    input_serial: u64,
    appearance: crate::workspace_appearance::WorkspaceAppearance,
}

impl LiveInkBridge {
    pub(crate) fn backdrop_view(&self, size: [u32; 2], scale: f32) -> BackdropView {
        let (input_serial, input_busy) = {
            let raw = self.raw_input();
            let stats = raw.queue.stats();
            (
                stats.enqueued.saturating_add(stats.rejected_transitions),
                raw.admitted_active || !raw.queue.is_empty() || !raw.pending_transitions.is_empty(),
            )
        };
        let epoch = self.project_epoch();
        let appearance = self.workspace_appearance();
        let protocol = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let projection = &protocol.projection;
        BackdropView {
            input_busy,
            size,
            scale,
            epoch,
            revision: projection.revision,
            view: projection.viewport,
            edit: projection.edit.clone(),
            frame: projection.animation.active_frame,
            onion_skin: projection.animation.onion_skin,
            playing: projection.animation.playing,
            input_serial,
            appearance,
        }
    }
}
