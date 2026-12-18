use super::LiveInkBridge;

#[derive(Clone, PartialEq)]
pub(crate) struct BackdropView {
    pub(crate) stable: bool,
    pub(crate) input_busy: bool,
    pub(crate) size: [u32; 2],
    pub(crate) scale: f32,
    pub(crate) epoch: u64,
    revision: nyatidraw_api::Revision,
    view: nyatidraw_api::ViewportProjection,
    edit: nyatidraw_api::EditProjection,
    frame: Option<nyatidraw_api::FrameId>,
    onion_skin: bool,
    pub(crate) input_serial: u64,
    appearance: crate::workspace_appearance::WorkspaceAppearance,
}

impl LiveInkBridge {
    pub(crate) fn backdrop_input_state(&self) -> (u64, bool) {
        let raw = self.raw_input();
        let stats = raw.queue.stats();
        (
            stats.enqueued.saturating_add(stats.rejected_transitions),
            raw.admitted_active || !raw.queue.is_empty() || !raw.pending_transitions.is_empty(),
        )
    }

    pub(crate) fn backdrop_view(&self, size: [u32; 2], scale: f32) -> BackdropView {
        let (input_serial, input_busy) = self.backdrop_input_state();
        let epoch = self.project_epoch();
        let appearance = self.workspace_appearance();
        let protocol = self
            .inner
            .protocol
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let projection = &protocol.projection;
        let stable = !input_busy
            && !projection.edit.busy
            && projection.edit.transform.is_none()
            && projection.edit.color_adjustment.is_none()
            && !projection.animation.playing;
        BackdropView {
            stable,
            input_busy,
            size,
            scale,
            epoch,
            revision: projection.revision,
            view: projection.viewport,
            edit: projection.edit.clone(),
            frame: projection.animation.active_frame,
            onion_skin: projection.animation.onion_skin,
            input_serial,
            appearance,
        }
    }
}
