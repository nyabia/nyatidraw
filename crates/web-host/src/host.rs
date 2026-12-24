use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nyatidraw_api::{CanvasSpec, EditorCommand, Revision, UiProjection};
use nyatidraw_editor_ui::{
    layout_store::PanelHeights,
    preview::{FrameThumbnailSnapshot, LayerThumbnailSnapshot, NavigatorSnapshot, PreviewResult},
    workspace_appearance::WorkspaceAppearance,
};
use nyatidraw_input::{CanvasInputMode, PressurePreset};
pub use nyatidraw_web_core::MAX_CANVAS_EDGE;

use crate::{
    adapter::WebUiBackend,
    browser,
    model_state::StateOwner,
    runtime::{Editor, EditorState},
};

pub use crate::browser::{can_start_standalone, host_toolbar_active, install_host_toolbar};
pub use crate::runtime::RecoveryStatus;
pub use crate::runtime::{EditorModal, download_recovery_file};

async fn resolve_preview(plane: Result<nyatidraw_paint_gpu::StagedPlane, String>) -> PreviewResult {
    let frame = plane?.resolve().await.map_err(|e| format!("{e:?}"))?;
    Ok((frame.width, frame.height, frame.pixels))
}

pub struct BrowserEditor {
    adapter: Rc<WebUiBackend>,
    initialization_failed: Cell<bool>,
}

impl BrowserEditor {
    pub fn transform_scale_mode(&self) -> nyatidraw_api::TransformScaleMode {
        self.adapter.editor.transform_scale_mode.get()
    }
    pub fn set_transform_scale_mode(&self, mode: nyatidraw_api::TransformScaleMode) {
        self.adapter.editor.transform_scale_mode.set(mode);
        self.adapter.editor.refresh();
    }
    pub fn navigator_snapshot(&self) -> NavigatorSnapshot {
        self.adapter.navigator_snapshot()
    }
    #[must_use]
    pub fn preview_preset(projection: &UiProjection) -> nyatidraw_web_core::BrushPreset {
        nyatidraw_web_core::WebDocument::preview_brush_preset(
            nyatidraw_api::BrushPresetValues::from_projection(projection),
        )
    }
    pub fn brush_sample(
        &self,
        sample: &nyatidraw_editor_ui::brush_preview::Sample,
    ) -> Option<impl Future<Output = PreviewResult> + use<>> {
        let plane = self
            .adapter
            .editor
            .read(|runtime| runtime.renderer.brush_sample(sample))?;
        Some(resolve_preview(plane))
    }

    pub fn canvas_input_mode(&self) -> CanvasInputMode {
        self.adapter.canvas_input_mode()
    }
    /// # Errors
    /// Leaves the input mode unchanged if its stored value was unreadable or saving fails.
    pub fn set_canvas_input_mode(&self, mode: CanvasInputMode) -> Result<(), String> {
        self.adapter.set_canvas_input_mode(mode)
    }
    pub fn pressure_preset(&self) -> PressurePreset {
        self.adapter.pressure_preset()
    }
    /// # Errors
    /// Leaves pen pressure unchanged if its stored preset was unreadable or saving fails.
    pub fn set_pressure_preset(&self, preset: PressurePreset) -> Result<(), String> {
        self.adapter.set_pressure_preset(preset)
    }
    pub fn workspace_appearance(&self) -> WorkspaceAppearance {
        self.adapter.workspace_appearance()
    }
    pub fn set_workspace_appearance(&self, appearance: WorkspaceAppearance) {
        self.adapter.set_workspace_appearance(appearance);
    }
    pub fn layer_thumbnail_snapshot(&self) -> LayerThumbnailSnapshot {
        self.adapter.layer_thumbnail_snapshot()
    }
    pub fn frame_thumbnail_snapshot(&self) -> FrameThumbnailSnapshot {
        self.adapter.frame_thumbnail_snapshot()
    }
    pub fn request_frame_thumbnails(&self, frames: &[nyatidraw_api::FrameId]) {
        self.adapter.request_frame_thumbnails(frames);
    }
    pub fn take_legacy_panel_heights(&self) -> Option<PanelHeights> {
        self.adapter.take_legacy_panel_heights()
    }

    pub fn export_sized_png(&self, size: [u32; 2]) {
        self.adapter.editor.download_scaled_png(size);
    }
    pub fn export_sprite_sheet(&self) {
        crate::sprite_export::download(self.adapter.editor.clone(), None);
    }

    #[must_use]
    pub fn new(changed: Rc<dyn Fn()>) -> Self {
        let state = StateOwner::new(changed);
        let editor = Editor(Rc::new(EditorState {
            transform_scale_mode: Cell::new(nyatidraw_api::TransformScaleMode::default()),
            canvas_input: RefCell::new(None),
            mount_cleanup: RefCell::new(None),
            runtime: state.field(Rc::new(RefCell::new(None))),
            revision: state.field(0),
            status: state.field("그리기 화면을 준비하는 중…".into()),
            recovery_status: state.field(RecoveryStatus::Idle),
            ready: state.field(false),
            modal: state.field(None),
            notice: state.field(None),
            picker: state.field(None),
            integration_busy: state.field(false),
            integration_closed: state.field(false),
            copying_png: state.field(false),
            pasting: Cell::new(false),
            exporting_png: state.field(false),
        }));
        Self {
            adapter: WebUiBackend::new(&editor),
            initialization_failed: Cell::new(false),
        }
    }

    pub async fn initialize(&self) {
        let editor = self.adapter.editor.clone();
        match Box::pin(editor.initialize()).await {
            Ok(()) => {
                self.adapter.configure_embed_panels();
                self.adapter
                    .set_workspace_appearance(self.adapter.workspace_appearance());
                if browser::is_hosted() {
                    browser::integration_initialized();
                }
            }
            Err(error) => {
                self.initialization_failed.set(true);
                if browser::is_hosted() {
                    browser::integration_error(&error);
                }
                editor.report(error);
            }
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> UiProjection {
        self.adapter.protocol_snapshot().0
    }

    /// # Errors
    /// Returns the active editor's stale revision, busy state or command execution error.
    pub fn dispatch(&self, based_on: Revision, command: EditorCommand) -> Result<(), String> {
        self.adapter.push_editor_command(based_on, command)
    }

    #[must_use]
    pub fn supports_command(&self, command: &EditorCommand) -> bool {
        self.adapter.supports_command(command)
    }

    pub fn navigator_revision(&self) -> Option<(u64, u64)> {
        self.adapter
            .editor
            .read(|runtime| (runtime.project_epoch, runtime.preview_generation))
    }

    pub fn panel_image(
        &self,
        sample: nyatidraw_api::PanelSample,
    ) -> Option<impl Future<Output = PreviewResult> + use<>> {
        let cell = self.adapter.editor.runtime.peek().clone();
        let plane = cell.try_borrow_mut().ok()?.as_mut()?.stage_panel(sample);
        Some(resolve_preview(plane))
    }

    pub fn project_epoch(&self) -> u64 {
        self.adapter.project_epoch()
    }

    pub fn palette_pins(&self) -> [Option<[u8; 4]>; 10] {
        self.adapter.palette_pins()
    }
    pub fn save_palette_pins(&self, pins: [Option<[u8; 4]>; 10]) {
        self.adapter.save_palette_pins(pins);
    }

    #[must_use]
    pub fn ready(&self) -> bool {
        *self.adapter.editor.ready.peek()
    }
    #[must_use]
    pub fn busy(&self) -> bool {
        *self.adapter.editor.integration_busy.peek()
            || *self.adapter.editor.integration_closed.peek()
    }
    #[must_use]
    pub fn status(&self) -> String {
        self.adapter.editor.status.peek().clone()
    }
    #[must_use]
    pub fn notice(&self) -> Option<String> {
        self.adapter.editor.notice.peek().clone()
    }
    pub fn picker(&self) -> Option<nyatidraw_editor_ui::picker_loupe::PickerSnapshot> {
        self.adapter.editor.picker.peek().clone()
    }
    #[must_use]
    pub fn modal(&self) -> Option<EditorModal> {
        *self.adapter.editor.modal.peek()
    }

    /// Creates a blank drawing after the GPUI size dialog has confirmed replacement.
    ///
    /// # Errors
    /// The current drawing remains open if the new page cannot be created.
    pub fn create_document(&self, canvas: CanvasSpec) -> Result<(), String> {
        self.adapter.editor.create_document(canvas)
    }
    pub fn recent_projects_enabled(&self) -> bool {
        crate::browser::recent_projects_enabled()
    }
    pub fn open_recent_project(&self) {
        self.adapter.editor.open_recent_project();
    }
    pub fn open(&self) {
        self.adapter.editor.open();
    }
    pub fn save(&self) {
        self.adapter.editor.download_project();
    }
    pub fn export_png(&self) {
        self.adapter.editor.download_png();
    }
    pub fn copy_png(&self) {
        self.adapter.editor.copy_png();
    }
    #[must_use]
    pub fn prefers_local_copy(&self) -> bool {
        crate::browser::prefers_local_copy(self.project_epoch())
    }

    pub fn paste_image(&self, file: &wasm_bindgen::JsValue) {
        self.adapter.editor.paste_image(file);
    }

    pub async fn import_layer(&self) {
        self.adapter.editor.import_png_layer().await;
    }
    pub fn accept_replacement(&self) {
        self.adapter.editor.confirm_replacement();
    }
    pub fn close_modal(&self) {
        self.adapter.editor.close_modal();
    }
    pub fn dismiss_notice(&self) {
        self.adapter.editor.dismiss_notice();
    }
    pub fn complete(&self) {
        self.adapter.editor.complete_integration();
    }
    pub fn show_cancel(&self) {
        self.adapter
            .editor
            .show_modal(EditorModal::CancelIntegration);
    }
    pub fn cancel(&self) {
        self.adapter.editor.close_modal();
        self.adapter.editor.cancel_integration();
    }
    pub fn hosted(&self) -> bool {
        browser::is_hosted()
    }
    pub fn recovery_status(&self) -> RecoveryStatus {
        *self.adapter.editor.recovery_status.peek()
    }
    pub fn outlink_session(&self) -> bool {
        browser::is_outlink()
    }
    pub fn finish_outlink(&self) {
        self.adapter.editor.finish_outlink();
    }
    pub fn recovery_description(&self) -> &'static str {
        if browser::recovery_requested() {
            self.adapter.editor.recovery_status.peek().description()
        } else {
            ""
        }
    }
    pub fn recovery_available(&self) -> bool {
        can_start_standalone() && self.initialization_failed.get()
    }
    pub fn download_recovery(&self) {
        self.adapter.editor.download_recovery();
    }
}
