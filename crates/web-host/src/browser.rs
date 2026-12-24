use js_sys::{Function, Promise, Uint8Array};
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

#[wasm_bindgen(module = "/src/browser.js")]
extern "C" {
    #[wasm_bindgen(js_name = mountCanvas)]
    pub fn mount_canvas() -> Function;
    #[wasm_bindgen(js_name = monotonicNow)]
    pub fn monotonic_now() -> f64;
    #[wasm_bindgen(js_name = recordWork)]
    pub fn record_work(kind: &str, started: f64);
    #[wasm_bindgen(js_name = backgroundTurn)]
    pub fn background_turn(delay_ms: f64) -> Promise;
    #[wasm_bindgen(js_name = bindCanvas)]
    pub fn bind_canvas(canvas: &HtmlCanvasElement, callback: &Function) -> Function;
    #[wasm_bindgen(js_name = isOutlink)]
    pub fn is_outlink() -> bool;
    #[wasm_bindgen(js_name = outlinkProject)]
    pub fn outlink_project() -> Promise;
    #[wasm_bindgen(js_name = outlinkPreview)]
    pub fn outlink_preview() -> Promise;
    #[wasm_bindgen(js_name = outlinkStatus)]
    pub fn outlink_status() -> Promise;
    #[wasm_bindgen(js_name = outlinkWrite)]
    pub fn outlink_write(ntdr: &Uint8Array, png: &Uint8Array, finish: bool) -> Promise;
    #[wasm_bindgen(js_name = isHosted)]
    pub fn is_hosted() -> bool;
    #[wasm_bindgen(js_name = embedPrefersHistory)]
    pub fn embed_prefers_history() -> bool;
    #[wasm_bindgen(js_name = canStartStandalone)]
    pub fn can_start_standalone() -> bool;
    #[wasm_bindgen(js_name = beginIntegration)]
    pub fn begin_integration() -> Promise;
    #[wasm_bindgen(js_name = integrationInitialized)]
    pub fn integration_initialized();
    #[wasm_bindgen(js_name = installHostToolbar)]
    pub fn install_host_toolbar(handler: &Function);
    #[wasm_bindgen(js_name = hostToolbarActive)]
    pub fn host_toolbar_active() -> bool;
    #[wasm_bindgen(js_name = integrationError)]
    pub fn integration_error(message: &str);
    #[wasm_bindgen(js_name = integrationSend)]
    pub fn integration_send(kind: &str, bytes: &Uint8Array, width: u32, height: u32) -> Promise;
    #[wasm_bindgen(js_name = integrationUsesWebp)]
    pub fn integration_uses_webp() -> bool;
    #[wasm_bindgen(js_name = integrationCompleteWebp)]
    pub fn integration_complete_webp(pixels: &Uint8Array, width: u32, height: u32) -> Promise;
    #[wasm_bindgen(js_name = integrationUsesAnimation)]
    pub fn integration_uses_animation() -> bool;
    #[wasm_bindgen(js_name = integrationCompleteAnimation)]
    pub fn integration_complete_animation(
        packet: &Uint8Array,
        width: u32,
        height: u32,
        looping: bool,
    ) -> Promise;
    #[wasm_bindgen(js_name = recentProjectsEnabled)]
    pub fn recent_projects_enabled() -> bool;
    #[wasm_bindgen(js_name = openRecentProject)]
    pub fn open_recent_project() -> Promise;
    #[wasm_bindgen(js_name = setFinalCheckpoint)]
    pub fn set_final_checkpoint(saved: bool);
    #[wasm_bindgen(js_name = recoveryRequested)]
    pub fn recovery_requested() -> bool;
    #[wasm_bindgen(js_name = claimWorkspace)]
    pub fn claim_workspace() -> Promise;
    #[wasm_bindgen(js_name = loadWorkspace)]
    pub fn load_workspace() -> Promise;
    #[wasm_bindgen(js_name = saveInWorker)]
    pub fn save_in_worker(bytes: &Uint8Array, download: bool) -> Promise;
    #[wasm_bindgen(js_name = exportPngInWorker)]
    pub fn export_png_in_worker(
        pixels: &Uint8Array,
        width: u32,
        height: u32,
        output_width: u32,
        output_height: u32,
    ) -> Promise;
    #[wasm_bindgen(js_name = exportSpriteSheetInWorker)]
    pub fn export_sprite_sheet_in_worker(packet: &Uint8Array, columns: Option<u32>) -> Promise;
    #[wasm_bindgen(js_name = setUnsaved)]
    pub fn set_unsaved(unsaved: bool);
    #[wasm_bindgen(js_name = downloadBytes)]
    pub fn download_bytes(bytes: &Uint8Array, filename: &str, mime: &str);
    #[wasm_bindgen(js_name = pickFile)]
    pub fn pick_file(png_only: bool) -> Promise;
    #[wasm_bindgen(js_name = setModalOpen)]
    pub fn set_modal_open(open: bool);
    #[wasm_bindgen(js_name = setCanvasInputMode)]
    pub fn set_canvas_input_mode(mode: &str);

    #[wasm_bindgen(js_name = setCanvasTool)]
    pub fn set_canvas_tool(tool: &str);
    #[wasm_bindgen(js_name = setBrushCursorDiameter)]
    pub fn set_brush_cursor_diameter(diameter: f64);
    #[wasm_bindgen(catch, js_name = loadPreference)]
    pub fn load_preference(key: &str) -> Result<Option<String>, JsValue>;
    #[wasm_bindgen(catch, js_name = storePreference)]
    pub fn store_preference(key: &str, value: &str) -> Result<(), JsValue>;
}

pub fn error_text(error: &JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

#[wasm_bindgen(module = "/src/clipboard.js")]
extern "C" {
    #[wasm_bindgen(js_name = rememberLocalCopy)]
    pub fn remember_local_copy(epoch: u64);
    #[wasm_bindgen(js_name = prefersLocalCopy)]
    pub fn prefers_local_copy(epoch: u64) -> bool;
    #[wasm_bindgen(js_name = readImageClipboard)]
    pub fn read_image_clipboard(file: &JsValue) -> Promise;
    #[wasm_bindgen(js_name = writePngClipboard)]
    pub fn write_png_clipboard(bytes: &Uint8Array) -> Promise;
}
