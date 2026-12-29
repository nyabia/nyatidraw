use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    io::Cursor,
    rc::Rc,
};

use crate::model_state::Signal;
use js_sys::{Array, Uint8Array};
use nyatidraw_api::{AffineTransform, DrawingTool, EditCommand, TransformCommand};
use nyatidraw_input::{LivePressureMapper, Point, PointerPhase, PressurePreset, ViewportTransform};
use nyatidraw_project_web::{RecoveryCheckpoint, WebProject};
use nyatidraw_web_core::{CanvasSpec, CanvasUpdate, StrokePoint, WebDocument, WebError, WebTool};
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::HtmlCanvasElement;

use crate::{browser, gpu::WebRenderer};

mod animation;
mod artwork_move;
mod color_adjustment;
mod frame_previews;
mod ink;
mod recovery_status;
pub use recovery_status::RecoveryStatus;

const RECOVERY_QUIET_MS: f64 = 3000.0;
const PREVIEW_DELAY_MS: f64 = 200.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoveryTrigger {
    Edit,
    Document,
    Complete,
}

/// Downloads the original stored bytes, including projects from older web versions.
///
/// # Errors
/// Returns a message if the standalone recovery store is unavailable or empty.
pub async fn download_recovery_file() -> Result<(), String> {
    if !browser::can_start_standalone() {
        return Err("연결된 편집 세션에는 브라우저 자동 복구 파일이 없습니다.".into());
    }
    let saved = JsFuture::from(browser::load_workspace())
        .await
        .map_err(|error| {
            format!(
                "복구 데이터를 읽지 못했습니다. 기존 데이터는 유지됩니다: {}",
                browser::error_text(&error)
            )
        })?;
    if saved.is_null() {
        return Err("이 브라우저에 저장된 작업이 없습니다.".into());
    }
    let bytes = Uint8Array::new(&saved);
    let header = bytes.subarray(0, 8).to_vec();
    let filename = if WebDocument::has_portable_header(&header) {
        "recovered.nyatidraw-web"
    } else {
        "recovered.ntdr"
    };
    browser::download_bytes(&bytes, filename, "application/octet-stream");
    Ok(())
}

async fn load_outlink_project() -> Result<WebProject, String> {
    let bytes = JsFuture::from(browser::outlink_project())
        .await
        .map_err(|e| browser::error_text(&e))?;
    let bytes = Uint8Array::new(&bytes);
    if bytes.length() == 0 {
        let preview = JsFuture::from(browser::outlink_preview())
            .await
            .map_err(|e| browser::error_text(&e))?;
        let preview = Uint8Array::new(&preview);
        if preview.length() == 0 {
            Ok(WebProject::from_document(WebDocument::default()))
        } else {
            Ok(WebProject::from_document(decode_png(&preview.to_vec())?))
        }
    } else {
        WebProject::decode_ntdr(&bytes.to_vec())
    }
}

fn hosted_project(config: &Array) -> Result<WebProject, String> {
    let width = config
        .get(0)
        .as_string()
        .ok_or("캔버스 너비 오류")?
        .parse::<u32>()
        .map_err(|e| e.to_string())?;
    let height = config
        .get(1)
        .as_string()
        .ok_or("캔버스 높이 오류")?
        .parse::<u32>()
        .map_err(|e| e.to_string())?;
    let tool = match config.get(2).as_string().as_deref() {
        Some("pencil2h") => WebTool::Pencil2H,
        Some("pencil2b") => WebTool::Pencil2B,
        Some("brush") => WebTool::SoftBrush,
        Some("eraser") => WebTool::Eraser,
        Some("pen") => WebTool::Pen,
        _ => return Err("도구 설정 오류".into()),
    };
    let canvas = CanvasSpec {
        width_px: width,
        height_px: height,
        pixels_per_inch: 96,
    };
    let mut project = if config.get(6).as_string().as_deref() == Some("white") {
        WebProject::from_document(
            WebDocument::new_with_white_background(canvas).map_err(|e| e.to_string())?,
        )
    } else {
        WebProject::new(canvas)?
    };
    project.select_tool(tool).map_err(|e| e.to_string())?;
    let mut settings = project.brush_settings();
    settings.size_px = config
        .get(3)
        .as_string()
        .ok_or("브러시 크기 오류")?
        .parse::<f32>()
        .map_err(|e| e.to_string())?;
    settings.opacity = config
        .get(5)
        .as_string()
        .ok_or("불투명도 오류")?
        .parse::<f32>()
        .map_err(|e| e.to_string())?;
    project
        .set_brush_settings(settings)
        .map_err(|e| e.to_string())?;
    let color = config.get(4).as_string().ok_or("색상 오류")?;
    let [_, red, green, blue] = u32::from_str_radix(&color[1..], 16)
        .map_err(|e| e.to_string())?
        .to_be_bytes();
    project.set_foreground([red, green, blue, 255]);
    project.set_project_tool(tool.drawing_tool());
    Ok(project)
}

async fn load_recovery_project() -> Result<Option<WebProject>, String> {
    let saved = JsFuture::from(browser::load_workspace())
        .await
        .map_err(|error| browser::error_text(&error))?;
    if saved.is_null() {
        return Ok(None);
    }
    let bytes: Uint8Array = saved
        .dyn_into()
        .map_err(|_| "저장된 작업의 형식을 확인할 수 없습니다. 원본 복구 데이터는 유지됩니다.")?;
    WebProject::decode_ntdr(&bytes.to_vec())
        .map(Some)
        .map_err(|e| format!("저장된 작업을 열지 못했습니다. 원본 복구 데이터는 유지됩니다: {e}"))
}

fn app_pressure_preset() -> PressurePreset {
    browser::load_preference("pen-pressure")
        .ok()
        .flatten()
        .as_deref()
        .and_then(PressurePreset::from_storage)
        .unwrap_or_default()
}

struct PendingTransform {
    candidate: AffineTransform,
    viewport_revision: u64,
    generation: u64,
}

#[derive(Clone, Copy)]
struct TouchViewStart {
    document_anchor: Point,
    viewport: ViewportTransform,
}

#[allow(clippy::struct_excessive_bools)]
pub struct Runtime {
    pub pressure_preset: PressurePreset,
    pressure_mapper: LivePressureMapper,
    ink: ink::Ink,
    pub document: WebProject,
    tool_preferences: crate::tool_preferences::AppToolPreferences,
    pub renderer: WebRenderer,
    pub canvas: HtmlCanvasElement,
    pub viewport: ViewportTransform,
    pub fit_to_canvas: bool,
    pub recent_colors: Vec<[u8; 4]>,
    pub recent_sizes: Vec<u16>,
    pub selected_tool: DrawingTool,
    pub gesture: Option<nyatidraw_editor::gesture::EditGesture>,
    artwork_move: Option<artwork_move::Drag>,
    animation_playback: Option<animation::Playback>,
    animation_loop: bool,
    animation_onion: bool,
    transform_drag: Option<(nyatidraw_editor::transform_gesture::TransformGesture, u64)>,
    pending_transform: Option<PendingTransform>,
    adjustment: color_adjustment::State,
    pub project_epoch: u64,
    pub preview_generation: u64,
    preview_dirty: bool,
    preview_running: bool,
    frame_previews: frame_previews::State,
    frame_pending: bool,
    pending_tiles: BTreeSet<nyatidraw_tiles::TileKey>,
    pending_masks: BTreeSet<nyatidraw_tiles::CoverageTileKey>,
    pub gpu_failed: bool,
    pan_start: Option<(Point, Point)>,
    rotation_start: Option<(nyatidraw_input::ViewportRotationDrag, ViewportTransform)>,
    touch_view_start: Option<TouchViewStart>,
    save_generation: u64,
    completion_generation: Option<u64>,
    save_running: bool,
    save_pending: bool,
    save_not_before: f64,
    recovery_enabled: bool,
    recovery_checkpoint: Option<RecoveryCheckpoint>,
    download_pending: bool,
    worker_failed: bool,
    pending_document: Option<WebProject>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum EditorModal {
    Help,
    NewDocument,
    ReplaceDocument,
    CancelIntegration,
}

#[derive(Clone)]
pub struct Editor(pub Rc<EditorState>);

impl PartialEq for Editor {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl std::ops::Deref for Editor {
    type Target = EditorState;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

type CanvasInput = Closure<dyn FnMut(String, f64, f64, f64, f64, bool, Option<u8>, Option<u16>)>;
const SHIFT_FLAG: u8 = 2;

pub struct EditorState {
    pub transform_scale_mode: Cell<nyatidraw_api::TransformScaleMode>,
    pub canvas_input: RefCell<Option<(CanvasInput, js_sys::Function)>>,
    pub mount_cleanup: RefCell<Option<js_sys::Function>>,
    pub runtime: Signal<Rc<RefCell<Option<Runtime>>>>,
    pub revision: Signal<u64>,
    pub status: Signal<String>,
    pub recovery_status: Signal<RecoveryStatus>,
    pub ready: Signal<bool>,
    pub modal: Signal<Option<EditorModal>>,
    pub notice: Signal<Option<String>>,
    pub picker: Signal<Option<nyatidraw_editor_ui::picker_loupe::PickerSnapshot>>,
    pub integration_busy: Signal<bool>,
    pub integration_closed: Signal<bool>,
    pub copying_png: Signal<bool>,
    pub pasting: Cell<bool>,
    pub exporting_png: Signal<bool>,
}

impl Drop for EditorState {
    fn drop(&mut self) {
        if let Some((callback, cleanup)) = self.canvas_input.get_mut().take() {
            let _ = cleanup.call0(&JsValue::UNDEFINED);
            drop(callback);
        }
        if let Some(cleanup) = self.mount_cleanup.get_mut().take() {
            let _ = cleanup.call0(&JsValue::UNDEFINED);
        }
    }
}

impl Editor {
    pub fn read<T>(&self, read: impl FnOnce(&Runtime) -> T) -> Option<T> {
        let cell = self.runtime.peek().clone();
        cell.borrow().as_ref().map(read)
    }

    pub fn refresh(&self) {
        self.revision.increment();
    }

    pub fn report(&self, text: impl Into<String>) {
        self.status.set(text.into());
    }

    pub fn warn(&self, text: impl Into<String>) {
        self.notice.set(Some(text.into()));
    }

    pub fn dismiss_notice(&self) {
        self.notice.set(None);
    }

    pub fn show_modal(&self, modal: EditorModal) {
        self.picker.set(None);
        browser::set_modal_open(true);
        self.modal.set(Some(modal));
    }

    pub fn close_modal(&self) {
        if let Some(runtime) = self.runtime.peek().borrow_mut().as_mut() {
            runtime.pending_document = None;
        }
        self.modal.set(None);
        browser::set_modal_open(false);
    }

    pub fn confirm_replacement(&self) {
        let document = self
            .runtime
            .peek()
            .borrow_mut()
            .as_mut()
            .and_then(|runtime| runtime.pending_document.take());
        self.close_modal();
        if let Some(document) = document
            && let Err(error) = self.replace(document)
        {
            self.warn(error);
        }
    }

    fn resume_checkpoint(&self, failed: bool, restored: bool) {
        if failed {
            self.set_recovery_status(RecoveryStatus::Failed);
        } else if restored {
            self.set_recovery_status(RecoveryStatus::Saved);
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "initialize the editor and recover a connected project before binding input"
    )]
    pub async fn initialize(&self) -> Result<(), String> {
        let hosted = browser::is_hosted();
        let outlink = browser::is_outlink();
        if !hosted && !outlink && !browser::can_start_standalone() {
            return Err("이 페이지는 호스트 연결 없이 프레임에서 열 수 없습니다.".into());
        }
        let config = if hosted {
            let value = JsFuture::from(browser::begin_integration())
                .await
                .map_err(|e| browser::error_text(&e))?;
            Some(Array::from(&value))
        } else {
            None
        };
        let recovery_requested = browser::recovery_requested();
        let recovery = if recovery_requested {
            match JsFuture::from(browser::claim_workspace()).await {
                Ok(claimed) if claimed.as_bool() == Some(true) => load_recovery_project().await,
                Ok(_) if hosted => {
                    return Err("다른 편집기가 같은 그림을 열고 있습니다. 기존 편집기를 닫은 뒤 호스트에서 다시 열어주세요.".into());
                }
                Ok(_) => {
                    return Err("다른 탭에 NyatiDraw가 열려 있습니다. 그림을 보호하기 위해 그 탭을 닫은 후 새로고침해주세요.".into());
                }
                Err(error) => Err(browser::error_text(&error)),
            }
        } else {
            Ok(None)
        };
        let (recovered, recovery_error) = match recovery {
            Ok(project) => (project, None),
            Err(error) if hosted => (None, Some(error)),
            Err(error) => return Err(error),
        };
        let restored = recovered.is_some();
        let mut document = if outlink {
            load_outlink_project().await?
        } else if let Some(project) = recovered {
            project
        } else if let Some(config) = config.as_ref() {
            hosted_project(config)?
        } else {
            WebProject::from_document(WebDocument::default())
        };
        let (tool_preferences, tool_notice) = crate::tool_preferences::AppToolPreferences::load();
        tool_preferences.restore_fallback(&mut document)?;
        if let Some((callback, cleanup)) = self.canvas_input.borrow_mut().take() {
            let _ = cleanup.call0(&JsValue::UNDEFINED);
            drop(callback);
        }
        if let Some(cleanup) = self.mount_cleanup.borrow_mut().take() {
            let _ = cleanup.call0(&JsValue::UNDEFINED);
        }
        *self.mount_cleanup.borrow_mut() = Some(browser::mount_canvas());
        let canvas = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("drawing-canvas"))
            .ok_or("그리기 영역을 찾지 못했습니다")?
            .dyn_into::<HtmlCanvasElement>()
            .map_err(|_| "캔버스 초기화 실패")?;
        let renderer = WebRenderer::new(canvas.clone(), &document).await?;
        let import_notice = document.import_notice();
        let selected_tool =
            supported_restored_tool(&document).unwrap_or_else(|| document.tool().drawing_tool());
        let mut runtime = Runtime::new(
            document,
            tool_preferences,
            renderer,
            canvas.clone(),
            selected_tool,
        );
        runtime.recovery_enabled = recovery_requested && recovery_error.is_none();
        runtime.resize();
        runtime.fit();
        *self.runtime.peek().borrow_mut() = Some(runtime);
        self.bind_canvas_input(&canvas, selected_tool);
        self.resume_checkpoint(recovery_error.is_some(), restored || outlink);
        self.ready.set(true);
        if outlink {
            self.watch_outlink();
            self.report("Outlink 연결됨");
        } else {
            self.report(match (hosted, restored) {
                (true, true) => "작업 복구 완료 · 완료를 눌러 PNG를 전달하세요",
                (true, false) => "호스트 연결됨 · 완료를 눌러 PNG를 전달하세요",
                (false, true) => "작업 복구 완료",
                (false, false) => "바로 그리세요 · 파일 없이 자동 복구 · PNG 복사로 붙여넣기",
            });
        }
        self.refresh();
        self.redraw();
        if let Some(notice) = import_notice {
            self.warn(notice);
        }
        if let Some(notice) = tool_notice {
            self.warn(notice);
        }
        if let Some(error) = recovery_error {
            self.warn(format!(
                "자동 복구를 시작하지 못했습니다. 작업 파일을 내려받아 보관하세요: {error}"
            ));
        }
        Ok(())
    }

    fn bind_canvas_input(&self, canvas: &HtmlCanvasElement, selected_tool: DrawingTool) {
        if let Some((callback, cleanup)) = self.canvas_input.borrow_mut().take() {
            let _ = cleanup.call0(&JsValue::UNDEFINED);
            drop(callback);
        }
        let editor = Rc::downgrade(&self.0);
        let callback =
            Closure::<dyn FnMut(String, f64, f64, f64, f64, bool, Option<u8>, Option<u16>)>::new(
                move |phase: String,
                      x,
                      y,
                      pressure,
                      time,
                      is_pen,
                      flags: Option<u8>,
                      tilt: Option<u16>| {
                    let Some(editor) = editor.upgrade() else {
                        return;
                    };
                    Editor(editor).dispatch_input(ink::Input {
                        phase,
                        x,
                        y,
                        pressure,
                        time,
                        is_pen,
                        flags: flags.unwrap_or_default(),
                        tilt: tilt.map(|t| t.to_le_bytes().map(|v| f32::from(v) - 90.0)),
                    });
                },
            );
        let cleanup = browser::bind_canvas(canvas, callback.as_ref().unchecked_ref());
        browser::set_canvas_tool(canvas_input_mode(selected_tool));
        *self.canvas_input.borrow_mut() = Some((callback, cleanup));
    }

    pub fn edit(&self, operation: impl FnOnce(&mut WebDocument) -> Result<CanvasUpdate, WebError>) {
        if let Err(error) = self.try_edit(operation) {
            self.warn(error);
        }
    }

    pub fn try_edit(
        &self,
        operation: impl FnOnce(&mut WebDocument) -> Result<CanvasUpdate, WebError>,
    ) -> Result<(), String> {
        self.try_runtime_edit(false, |runtime| {
            operation(&mut runtime.document)
                .map(Some)
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn try_edit_command(&self, command: EditCommand) -> Result<(), String> {
        if let EditCommand::ColorAdjustment(command) = command {
            return self.try_adjustment(command);
        }
        let begin_transform = matches!(
            command,
            EditCommand::FreeTransform(
                TransformCommand::Begin
                    | TransformCommand::Paste
                    | TransformCommand::ImportRaster(_)
            ) | EditCommand::PasteSelection
        );
        self.try_runtime_edit(begin_transform, |runtime| runtime.edit_command(command))
    }

    fn try_runtime_edit(
        &self,
        begin_transform: bool,
        operation: impl FnOnce(&mut Runtime) -> Result<Option<CanvasUpdate>, String>,
    ) -> Result<(), String> {
        if self.modal.peek().is_some()
            || *self.integration_busy.peek()
            || *self.integration_closed.peek()
        {
            return Err("열려 있는 대화상자를 먼저 닫아주세요.".into());
        }
        let cell = self.runtime.peek().clone();
        let mut persist_edit = true;
        let result = {
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return Err("그림을 여는 중입니다.".into());
            };
            if runtime.animation_playback.is_some() {
                return Err("먼저 애니메이션 재생을 멈춰주세요.".into());
            }
            if runtime.document.is_drawing() {
                return Err("먼저 현재 획을 마쳐주세요.".into());
            }
            if runtime.gpu_failed {
                return Err("화면이 중단되었습니다. 작업 저장 후 새로고침해주세요.".into());
            }
            if runtime.adjustment_pending() {
                return Err("색 보정 결과를 읽는 중입니다.".into());
            }
            runtime.cancel_artwork_move();
            runtime.clear_transform_drag();
            let draft_before = runtime.has_edit_draft();
            let edited = operation(runtime);
            if draft_before || runtime.has_edit_draft() {
                persist_edit = edited
                    .as_ref()
                    .is_ok_and(|update| update.as_ref().is_some_and(|update| update.committed));
            }
            edited.and_then(|update| {
                if let Some(update) = update {
                    runtime.sync_edit(&update, begin_transform)?;
                }
                Ok(())
            })
        };
        match result {
            Ok(()) => {
                self.refresh();
                self.redraw();
                if persist_edit {
                    self.persist();
                }
                Ok(())
            }
            Err(error) => {
                self.refresh();
                if persist_edit {
                    self.persist();
                }
                Err(error)
            }
        }
    }

    pub(crate) fn try_select_tool(
        &self,
        selected: DrawingTool,
        configure_brush: impl FnOnce(&mut WebDocument) -> Result<(), WebError>,
    ) -> Result<(), String> {
        self.try_runtime_edit(false, |runtime| {
            configure_brush(&mut runtime.document).map_err(|error| error.to_string())?;
            runtime.selected_tool = selected;
            runtime.document.set_project_tool(selected);
            browser::set_canvas_tool(canvas_input_mode(selected));
            Ok(None)
        })
    }

    pub fn try_preferences(
        &self,
        operation: impl FnOnce(&mut WebDocument) -> Result<(), WebError>,
    ) -> Result<(), String> {
        self.try_edit(|document| {
            operation(document)?;
            Ok(CanvasUpdate::default())
        })
    }

    pub fn fit(&self) {
        if self.modal.peek().is_some() {
            return;
        }
        if let Some(runtime) = self.runtime.peek().borrow_mut().as_mut() {
            if runtime.document.is_drawing() {
                return;
            }
            runtime.fit();
        }
        self.refresh();
        self.redraw();
    }

    pub(crate) fn cancel_gesture(&self) {
        self.dispatch_input(ink::Input {
            phase: "cancel".into(),
            ..Default::default()
        });
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::too_many_lines
    )]
    fn input(&self, input: ink::Input) {
        let ink::Input {
            phase,
            x,
            y,
            pressure,
            time: time_ms,
            is_pen,
            flags,
            tilt,
        } = input;
        let phase = phase.as_str();
        if *self.integration_busy.peek() || *self.integration_closed.peek() {
            return;
        }
        if self
            .read(|runtime| runtime.animation_playback.is_some())
            .unwrap_or(false)
            && phase != "resize"
        {
            return;
        }
        if matches!(phase, "resize" | "cancel" | "overflow" | "begin") {
            self.picker.set(None);
        }
        if phase == "dismissModal" {
            self.close_modal();
            return;
        }
        if self.modal.peek().is_some() && !matches!(phase, "resize" | "cancel" | "overflow") {
            return;
        }
        match phase {
            "undo" => {
                self.edit(WebDocument::undo);
                return;
            }
            "redo" => {
                self.edit(WebDocument::redo);
                return;
            }
            "save" => {
                self.download_project();
                return;
            }
            _ => {}
        }
        let cell = self.runtime.peek().clone();
        let mut save = false;
        let mut refresh = false;
        let mut redraw = true;
        let result = (|| {
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return Ok(());
            };
            let point = Point { x, y };
            match phase {
                "resize" => {
                    runtime.cancel_artwork_move();
                    runtime.pan_start = None;
                    runtime.rotation_start = None;
                    runtime.touch_view_start = None;
                    runtime.pressure_mapper.clear();
                    runtime.clear_transform_drag();
                    runtime.gesture = None;
                    runtime.renderer.set_gesture_preview(&[], false);
                    let was_drawing = runtime.document.is_drawing();
                    save = was_drawing || runtime.save_pending;
                    let update = runtime.cancel_brush()?;
                    if was_drawing {
                        runtime.apply_stroke(&update)?;
                    } else {
                        runtime.apply(&update)?;
                    }
                    runtime.resize();
                    if runtime.fit_to_canvas {
                        runtime.fit();
                    }
                    refresh = true;
                    return Ok(());
                }
                "touchViewBegin" => {
                    let viewport = runtime.viewport;
                    runtime.touch_view_start =
                        viewport
                            .logical_to_document(point)
                            .map(|anchor| TouchViewStart {
                                document_anchor: anchor,
                                viewport,
                            });
                    return Ok(());
                }
                "touchViewMove" => {
                    // The two numeric gesture arguments are scale and angle since contact began.
                    refresh = runtime.update_touch_view(point, pressure, time_ms);
                    return Ok(());
                }
                "touchViewEnd" => {
                    runtime.touch_view_start = None;
                    return Ok(());
                }
                "panBegin" => {
                    runtime.fit_to_canvas = false;
                    runtime.pan_start = Some((point, runtime.viewport.pan));
                    return Ok(());
                }
                "rotateBegin" => {
                    runtime.fit_to_canvas = false;
                    runtime.rotation_start = nyatidraw_input::ViewportRotationDrag::new(
                        x,
                        runtime.viewport.rotation_radians,
                    )
                    .map(|drag| (drag, runtime.viewport));
                    return Ok(());
                }
                "rotateMove" | "rotateEnd" => {
                    if let Some((drag, start)) = runtime.rotation_start {
                        let rect = runtime.canvas.get_bounding_client_rect();
                        let center = Point {
                            x: rect.width() * 0.5,
                            y: rect.height() * 0.5,
                        };
                        if let Some(angle) = drag.millidegrees_at(x)
                            && let Some(mut view) = start.with_view_at(
                                center,
                                start.zoom,
                                (f64::from(angle) / 1_000.0).to_radians(),
                                start.mirrored_horizontal,
                            )
                        {
                            view.revision = runtime.viewport.revision + 1;
                            runtime.viewport = view;
                            refresh = true;
                        }
                    }
                    if phase == "rotateEnd" {
                        runtime.rotation_start = None;
                    }
                    return Ok(());
                }
                "rotateCancel" => {
                    runtime.rotation_start = None;
                    return Ok(());
                }
                "panMove" => {
                    if let Some((start, pan)) = runtime.pan_start {
                        runtime.viewport.pan = Point {
                            x: pan.x + x - start.x,
                            y: pan.y + y - start.y,
                        };
                        runtime.viewport.revision += 1;
                        refresh = true;
                    }
                    return Ok(());
                }
                "panEnd" => {
                    runtime.pan_start = None;
                    refresh = true;
                    return Ok(());
                }
                "zoom" => {
                    runtime.zoom_at(point, (-pressure * 0.002).exp());
                    refresh = true;
                    return Ok(());
                }
                "cancel" | "overflow" => {
                    runtime.touch_view_start = None;
                    if runtime.artwork_move.is_some() {
                        runtime.cancel_artwork_move();
                        refresh = true;
                        return Ok(());
                    }
                    runtime.rotation_start = None;
                    runtime.pressure_mapper.clear();
                    runtime.clear_transform_drag();
                    runtime.pan_start = None;
                    let had_transform = runtime.document.transform_projection().is_some();
                    let was_drawing = runtime.document.is_drawing();
                    if runtime.adjustment_pending() {
                        return Ok(());
                    }
                    let update = if runtime.document.color_adjustment_projection().is_some() {
                        runtime
                            .document
                            .apply_edit(nyatidraw_api::EditCommand::ColorAdjustment(
                                nyatidraw_api::ColorAdjustmentCommand::Cancel,
                            ))
                            .map_err(|e| e.to_string())?
                    } else if had_transform {
                        runtime
                            .document
                            .apply_edit(nyatidraw_api::EditCommand::FreeTransform(
                                nyatidraw_api::TransformCommand::Cancel,
                            ))
                            .map_err(|e| e.to_string())?
                    } else if runtime.gesture.take().is_some() {
                        CanvasUpdate::default()
                    } else if runtime.document.is_drawing() {
                        runtime.cancel_brush()?
                    } else {
                        runtime
                            .document
                            .apply_edit(nyatidraw_api::EditCommand::ClearSelection)
                            .map_err(|e| e.to_string())?
                    };
                    runtime.renderer.set_gesture_preview(&[], false);
                    refresh = true;
                    save = !had_transform;
                    if was_drawing {
                        runtime.apply_stroke(&update)?;
                    } else {
                        runtime.apply(&update)?;
                    }
                    if phase == "overflow" {
                        return Err(
                            "입력량이 한도를 넘어 이번 획을 취소했습니다. 다시 그려주세요.".into(),
                        );
                    }
                    return Ok(());
                }
                _ => {}
            }
            if runtime.gpu_failed {
                return Err("화면 표시가 중단되었습니다. 작업 저장 후 새로고침해주세요.".into());
            }
            if runtime.document.color_adjustment_projection().is_some() {
                return Err("색 보정을 확정하거나 취소하세요.".into());
            }
            let position = runtime
                .viewport
                .logical_to_document(point)
                .ok_or("입력 좌표 오류")?;
            let mut sample = StrokePoint {
                x: position.x,
                y: position.y,
                pressure: pressure as f32,
                tilt,
                time_ms,
            };
            if matches!(phase, "pickBegin" | "pickMove" | "pickEnd") {
                use nyatidraw_editor::pixel_edit::{
                    PickerSource, picker_color, sample_picker_pixel,
                };
                use nyatidraw_editor_ui::picker_loupe::{PickerSnapshot, sample_frame};
                if runtime.document.transform_projection().is_some() {
                    return Err("현재 변형을 확정하거나 취소하세요.".into());
                }
                let document = &runtime.document;
                let source = if runtime.selected_tool == DrawingTool::Eyedropper {
                    PickerSource::Artwork(document.edit_settings.source)
                } else {
                    PickerSource::Display(document.solo_node())
                };
                let point = [position.x.floor() as i32, position.y.floor() as i32];
                let sample = |point| {
                    sample_picker_pixel(
                        document.snapshot(),
                        document.render_layers(),
                        document.active_layer(),
                        point,
                        source,
                    )
                    .map_err(|error| error.0)
                };
                if phase == "pickEnd" {
                    self.picker.set(None);
                    if let Some(color) = picker_color(sample(point)?) {
                        runtime.document.set_foreground(color);
                        save = true;
                        refresh = true;
                    }
                } else {
                    let frame = sample_frame(point, sample)?;
                    let rect = runtime.canvas.get_bounding_client_rect();
                    self.picker.set(Some(PickerSnapshot {
                        cursor_css: [rect.x() + x, rect.y() + y],
                        frame: Some(std::sync::Arc::new(frame)),
                        pending: false,
                        error: None,
                    }));
                }
                return Ok(());
            }
            if phase == "begin"
                && runtime.selected_tool == DrawingTool::MoveSelection
                && runtime.document.transform_projection().is_none()
            {
                let update = runtime
                    .document
                    .apply_edit(EditCommand::FreeTransform(TransformCommand::Begin))
                    .map_err(|error| error.to_string())?;
                runtime.sync_edit(&update, true)?;
                refresh = true;
            }
            if let Some(projection) = runtime.document.transform_projection()
                && matches!(phase, "begin" | "move" | "end")
            {
                if phase == "begin" {
                    runtime.transform_drag =
                        nyatidraw_editor::transform_gesture::TransformGesture::begin(
                            projection,
                            [position.x, position.y],
                            7.0 / runtime.viewport.zoom,
                            self.transform_scale_mode
                                .get()
                                .with_shift(flags & SHIFT_FLAG != 0),
                        )
                        .map(|gesture| (gesture, runtime.viewport.revision));
                } else if let Some((gesture, revision)) = &runtime.transform_drag {
                    if *revision != runtime.viewport.revision {
                        runtime.clear_transform_drag();
                        return Err("화면 이동으로 변형 드래그를 취소했습니다.".into());
                    }
                    let pending = gesture.update([position.x, position.y]).map(|candidate| {
                        PendingTransform {
                            candidate,
                            viewport_revision: *revision,
                            generation: projection.generation,
                        }
                    });
                    runtime.pending_transform = None;
                    if phase == "end" {
                        runtime.transform_drag = None;
                    }
                    runtime.pending_transform = Some(pending?);
                    if phase == "end" {
                        refresh = true;
                        runtime.flush_transform_preview()?;
                    }
                }
                return Ok(());
            }
            if runtime.selected_tool.is_edit() && matches!(phase, "begin" | "move" | "end") {
                let sample = nyatidraw_input::StylusSample {
                    sequence: 1,
                    timestamp_ns: (time_ms.max(0.0) * 1_000_000.0) as u64,
                    device_id: 1,
                    position_document: position,
                    pressure: pressure as f32,
                    phase: match phase {
                        "begin" => nyatidraw_input::PointerPhase::Begin,
                        "end" => nyatidraw_input::PointerPhase::End,
                        _ => nyatidraw_input::PointerPhase::Move,
                    },
                    tilt,
                    twist_radians: None,
                    tangential_pressure: None,
                    buttons: nyatidraw_input::PenButtons::default(),
                    eraser: false,
                    viewport_revision: runtime.viewport.revision,
                };
                if runtime.selected_tool == DrawingTool::MoveArtwork {
                    // A completed CPU edit still needs recovery if GPU restoration fails.
                    save = phase == "end";
                    refresh = phase != "move";
                    let update = runtime.artwork_move_input(phase, sample)?;
                    save |= update.committed;
                    return Ok(());
                }
                match phase {
                    "begin" => {
                        if runtime.document.transform_projection().is_some() {
                            return Err("현재 변형을 확정하거나 취소하세요.".into());
                        }
                        runtime.gesture =
                            Some(nyatidraw_editor::gesture::EditGesture::begin_with_colors(
                                runtime.selected_tool,
                                runtime.document.edit_settings,
                                [
                                    nyatidraw_tiles::color::srgb8_to_linear_premultiplied(
                                        runtime.document.foreground(),
                                    ),
                                    nyatidraw_tiles::color::srgb8_to_linear_premultiplied(
                                        runtime.document.background(),
                                    ),
                                ],
                                runtime.document.selection().is_some(),
                                sample,
                            ));
                    }
                    "move" => {
                        if let Some(gesture) = &mut runtime.gesture {
                            gesture.push(sample);
                        }
                    }
                    "end" => {
                        if let Some(gesture) = runtime.gesture.take() {
                            runtime.renderer.set_gesture_preview(&[], false);
                            let command = gesture.finish(sample)?;
                            let update = runtime
                                .document
                                .apply_edit(command)
                                .map_err(|e| e.to_string())?;
                            save = update.committed;
                            runtime.apply(&update)?;
                            refresh = true;
                        }
                    }
                    _ => {}
                }
                if let Some(gesture) = &runtime.gesture {
                    let (points, closed) = gesture.preview();
                    runtime.renderer.set_gesture_preview(points, closed);
                }
                return Ok(());
            }
            if runtime.document.transform_projection().is_some() && phase == "begin" {
                return Err("현재 변형을 확정하거나 취소하세요.".into());
            }
            sample.pressure = runtime.pressure_mapper.process(
                match phase {
                    "begin" => PointerPhase::Begin,
                    "end" => PointerPhase::End,
                    _ => PointerPhase::Move,
                },
                sample.pressure,
                is_pen,
                runtime.pressure_preset,
            );
            if phase != "begin"
                && (!matches!(phase, "move" | "end") || !runtime.document.is_drawing())
            {
                return Ok(());
            }
            let drawing = self.brush_input(runtime, phase, sample);
            match drawing {
                Ok(changed) => redraw = changed || phase != "move",
                Err(error) => {
                    save = true;
                    refresh = true;
                    runtime.abort_brush()?;
                    return Err(error);
                }
            }
            if phase == "begin" {
                let size = (runtime.document.brush_settings().size_px * 10.0).round() as u16;
                runtime.recent_sizes.retain(|previous| *previous != size);
                runtime.recent_sizes.insert(0, size);
                runtime.recent_sizes.truncate(4);
                let color = runtime.document.foreground();
                if runtime.document.tool() != WebTool::Eraser
                    && !runtime.document.brush_settings().mode.is_wet()
                {
                    runtime.recent_colors.retain(|previous| *previous != color);
                    runtime.recent_colors.insert(0, color);
                    runtime.recent_colors.truncate(10);
                }
                browser::set_unsaved(true);
                if browser::is_outlink() || (runtime.recovery_enabled && !runtime.worker_failed) {
                    self.set_recovery_status(RecoveryStatus::Pending);
                }
            }
            save = phase == "end" && !runtime.document.is_drawing();
            refresh = phase == "begin" || save;
            Ok(())
        })();
        if let Err(error) = result {
            if matches!(phase, "pickBegin" | "pickMove" | "pickEnd") {
                self.picker.set(None);
            }
            self.warn(error);
        }
        if refresh {
            self.refresh();
        }
        if redraw {
            self.redraw();
        }
        if save {
            self.persist();
        }
    }

    pub fn redraw(&self) {
        let cell = self.runtime.peek().clone();
        let already_pending = {
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return;
            };
            if runtime.frame_pending && runtime.document.is_drawing() {
                return;
            }
            let already_pending = runtime.frame_pending;
            runtime.frame_pending = true;
            already_pending
        };
        self.queue_previews();
        self.queue_frame_previews();
        if already_pending {
            return;
        }
        let editor = Rc::downgrade(&self.0);
        let callback = Closure::once_into_js(move || {
            let Some(editor) = editor.upgrade().map(Editor) else {
                return;
            };
            let (result, changed, playing, move_error, transform_error) = {
                let mut borrow = cell.borrow_mut();
                let Some(runtime) = borrow.as_mut() else {
                    return;
                };
                runtime.frame_pending = false;
                let move_error = runtime.flush_artwork_move().err();
                let transform = runtime.flush_transform_preview();
                let advanced = runtime.advance_animation();
                let changed = advanced.as_ref().is_ok_and(|changed| *changed)
                    || !matches!(transform, Ok(false));
                let ink_error = runtime
                    .flush_ink()
                    .err()
                    .map(|error| runtime.abort_brush().err().unwrap_or(error));
                let result = advanced.and_then(|_| {
                    runtime.flush_pending_uploads()?;
                    runtime.renderer.transform_guide(
                        runtime.document.transform_projection(),
                        runtime.viewport.zoom,
                    );
                    runtime.renderer.render(runtime.viewport)
                });
                if result.is_err() {
                    runtime.animation_playback = None;
                    runtime.gpu_failed = true;
                    runtime.discard_failed_adjustment();
                    if !runtime.ink.closing() {
                        let _ = runtime.cancel_brush();
                    }
                }
                let brush_cursor = if !runtime.gpu_failed
                    && runtime.animation_playback.is_none()
                    && runtime.document.transform_projection().is_none()
                    && runtime.document.color_adjustment_projection().is_none()
                {
                    f64::from(runtime.document.brush_settings().size_px) * runtime.viewport.zoom
                } else {
                    0.0
                };
                browser::set_brush_cursor_diameter(brush_cursor);
                (
                    result.and(ink_error.map_or(Ok(()), Err)),
                    changed,
                    runtime.animation_playback.is_some(),
                    move_error,
                    transform.err(),
                )
            };
            if let Some(error) = move_error {
                editor.warn(error);
            }
            if let Some(error) = transform_error {
                editor.warn(error);
            }
            if changed {
                editor.refresh();
            }
            if let Err(error) = result {
                editor.refresh();
                editor.persist();
                editor.warn(error);
            } else if playing {
                editor.redraw();
            }
        });
        if let Some(window) = web_sys::window() {
            let _ = window.request_animation_frame(callback.unchecked_ref());
        }
    }

    fn queue_previews(&self) {
        let cell = self.runtime.peek().clone();
        {
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return;
            };
            if !runtime.preview_dirty || runtime.preview_running || runtime.document.is_drawing() {
                return;
            }
            runtime.preview_running = true;
        }
        let editor = self.clone();
        spawn_local(async move {
            let _ = JsFuture::from(browser::background_turn(PREVIEW_DELAY_MS)).await;
            let publish = {
                let mut borrow = cell.borrow_mut();
                let Some(runtime) = borrow.as_mut() else {
                    return;
                };
                runtime.preview_running = false;
                if runtime.document.is_drawing() || !runtime.preview_dirty {
                    false
                } else {
                    runtime.preview_dirty = false;
                    runtime.preview_generation += 1;
                    true
                }
            };
            if publish {
                editor.refresh();
            }
        });
    }

    pub fn persist(&self) {
        self.persist_recovery(RecoveryTrigger::Edit);
    }

    #[allow(clippy::too_many_lines)]
    fn persist_recovery(&self, trigger: RecoveryTrigger) {
        if browser::is_outlink() {
            self.queue_outlink(false, false);
            return;
        }
        let hosted = browser::is_hosted();
        if trigger != RecoveryTrigger::Complete
            && (*self.integration_busy.peek() || *self.integration_closed.peek())
            && browser::recent_projects_enabled()
        {
            return;
        }
        let cell = self.runtime.peek().clone();
        {
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return;
            };
            browser::set_unsaved(true);
            if !runtime.recovery_enabled {
                return;
            }
            if trigger == RecoveryTrigger::Edit
                && !hosted
                && let Err(error) = runtime.tool_preferences.save(&runtime.document)
            {
                self.warn(error);
            }
            let now = browser::monotonic_now();
            let immediate = runtime.download_pending || trigger == RecoveryTrigger::Complete;
            runtime.save_not_before = if immediate {
                now
            } else {
                now + RECOVERY_QUIET_MS
            };
            runtime.save_generation += 1;
            if trigger == RecoveryTrigger::Complete {
                runtime.completion_generation = Some(runtime.save_generation);
            }
            runtime.save_pending = true;
            self.set_recovery_status(RecoveryStatus::Pending);
            if runtime.save_running {
                return;
            }
            runtime.save_running = true;
        }
        let editor = self.clone();
        spawn_local(async move {
            loop {
                let delay = cell.borrow().as_ref().map_or(0.0, |runtime| {
                    (runtime.save_not_before - browser::monotonic_now()).max(0.0)
                });
                let _ = JsFuture::from(browser::background_turn(delay)).await;
                let prepared = {
                    let mut borrow = cell.borrow_mut();
                    let Some(runtime) = borrow.as_mut() else {
                        return;
                    };
                    if runtime.document.is_drawing() {
                        runtime.save_running = false;
                        drop(borrow);
                        editor.finish_completion_checkpoint(None);
                        return;
                    }
                    if browser::monotonic_now() < runtime.save_not_before {
                        continue;
                    }
                    runtime.save_pending = false;
                    let started = browser::monotonic_now();
                    let download = std::mem::take(&mut runtime.download_pending);
                    let result = runtime
                        .document
                        .prepare_recovery(
                            runtime.project_epoch,
                            runtime.save_generation,
                            runtime.recovery_checkpoint.as_ref(),
                        )
                        .map(|request| (runtime.save_generation, request, download));
                    browser::record_work("recovery_capture", started);
                    result
                };
                editor.set_recovery_status(RecoveryStatus::Saving);
                let (generation, request, download) = match prepared {
                    Ok(value) => value,
                    Err(error) => {
                        if let Some(runtime) = cell.borrow_mut().as_mut() {
                            runtime.save_running = false;
                            runtime.worker_failed = true;
                        }
                        editor.set_recovery_status(RecoveryStatus::Failed);
                        editor.warn(format!(
                            "자동 복구 저장 실패 · 작업 저장으로 내려받으세요: {error}"
                        ));
                        editor.finish_completion_checkpoint(None);
                        return;
                    }
                };
                let result = JsFuture::from(browser::save_in_worker(
                    &Uint8Array::from(request.bytes.as_slice()),
                    download,
                ))
                .await;
                let mut borrow = cell.borrow_mut();
                let Some(runtime) = borrow.as_mut() else {
                    return;
                };
                if let Err(error) = result {
                    if runtime.save_pending && runtime.completion_generation.is_some() {
                        continue;
                    }
                    runtime.save_running = false;
                    runtime.worker_failed = true;
                    drop(borrow);
                    editor.set_recovery_status(RecoveryStatus::Failed);
                    editor.warn(format!(
                        "브라우저 저장 실패 · 작업 파일을 내려받으세요: {}",
                        browser::error_text(&error)
                    ));
                    editor.finish_completion_checkpoint(None);
                    return;
                }
                runtime.recovery_checkpoint = Some(request.checkpoint);
                runtime.worker_failed = false;
                let pending = runtime.save_pending;
                runtime.save_running = pending;
                let current = !pending
                    && generation == runtime.save_generation
                    && !runtime.document.is_drawing();
                drop(borrow);
                if download {
                    let bytes = Uint8Array::new(&result.unwrap_or(JsValue::NULL));
                    browser::download_bytes(&bytes, "drawing.ntdr", "application/octet-stream");
                    editor.report(
                        "작업 파일 다운로드를 요청했습니다. 브라우저 다운로드를 확인하세요.",
                    );
                }
                if pending {
                    continue;
                }
                if current {
                    browser::set_unsaved(false);
                    editor.set_recovery_status(RecoveryStatus::Saved);
                    if editor.read(|r| r.gpu_failed).unwrap_or(false) {
                        editor.warn("화면 표시 중단 · 복구 저장 완료 · 작업 파일을 내려받은 후 새로고침해주세요");
                    }
                } else {
                    editor.set_recovery_status(RecoveryStatus::Pending);
                }
                editor.finish_completion_checkpoint(current.then_some(generation));
                return;
            }
        });
    }

    fn watch_outlink(&self) {
        let editor = self.clone();
        spawn_local(async move {
            while !*editor.integration_closed.peek() {
                let _ = JsFuture::from(browser::background_turn(2000.0)).await;
                if *editor.integration_closed.peek() {
                    return;
                }
                if *editor.integration_busy.peek() {
                    continue;
                }
                let connected = JsFuture::from(browser::outlink_status())
                    .await
                    .ok()
                    .and_then(|value| value.as_bool())
                    == Some(true);
                if !connected
                    && !*editor.integration_closed.peek()
                    && !*editor.integration_busy.peek()
                {
                    editor.integration_closed.set(true);
                    editor.warn("Outlink 연결이 종료되었습니다.");
                    editor.set_recovery_status(RecoveryStatus::Disconnected);
                    return;
                }
            }
        });
    }

    pub fn finish_outlink(&self) {
        self.queue_outlink(true, true);
    }

    fn queue_outlink(&self, immediate: bool, finish: bool) {
        if *self.integration_closed.peek() || (finish && *self.integration_busy.peek()) {
            return;
        }
        let cell = self.runtime.peek().clone();
        {
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return;
            };
            if immediate
                && (runtime.document.is_drawing()
                    || runtime.gesture.is_some()
                    || runtime.has_edit_draft())
            {
                drop(borrow);
                self.warn("진행 중인 편집을 확정하거나 취소한 뒤 저장해주세요.");
                return;
            }
            if finish {
                self.integration_busy.set(true);
                runtime.completion_generation = Some(runtime.save_generation + 1);
            }
            browser::set_unsaved(true);
            runtime.save_generation += 1;
            runtime.save_pending = true;
            runtime.save_not_before =
                browser::monotonic_now() + if immediate { 0.0 } else { RECOVERY_QUIET_MS };
            self.set_recovery_status(RecoveryStatus::Pending);
            if runtime.save_running {
                return;
            }
            runtime.save_running = true;
        }
        let editor = self.clone();
        spawn_local(async move {
            editor.flush_outlink().await;
        });
    }
    async fn flush_outlink(&self) {
        let editor = self;
        let cell = self.runtime.peek().clone();
        loop {
            let delay = cell.borrow().as_ref().map_or(0.0, |r| {
                (r.save_not_before - browser::monotonic_now()).max(0.0)
            });
            let _ = JsFuture::from(browser::background_turn(delay)).await;
            if *editor.integration_closed.peek() {
                return;
            }
            let prepared = {
                let mut borrow = cell.borrow_mut();
                let Some(runtime) = borrow.as_mut() else {
                    return;
                };
                if browser::monotonic_now() < runtime.save_not_before {
                    continue;
                }
                if runtime.document.is_drawing()
                    || runtime.gesture.is_some()
                    || runtime.has_edit_draft()
                {
                    runtime.save_running = false;
                    return;
                }
                runtime.save_pending = false;
                let generation = runtime.save_generation;
                let finish = runtime.completion_generation.is_some();
                runtime.document.encode_ntdr().and_then(|ntdr| {
                    encode_png(&runtime.document).map(|png| (generation, finish, ntdr, png))
                })
            };
            editor.set_recovery_status(RecoveryStatus::Saving);
            let result = match prepared {
                Ok((generation, finish, ntdr, png)) => JsFuture::from(browser::outlink_write(
                    &Uint8Array::from(ntdr.as_slice()),
                    &Uint8Array::from(png.as_slice()),
                    finish,
                ))
                .await
                .map(|_| (generation, finish))
                .map_err(|error| browser::error_text(&error)),
                Err(error) => Err(error),
            };
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return;
            };
            match result {
                Ok((generation, finish)) => {
                    let pending = runtime.save_pending;
                    let current =
                        generation == runtime.save_generation && !runtime.document.is_drawing();
                    runtime.save_running = pending;
                    drop(borrow);
                    if finish {
                        editor.integration_busy.set(false);
                        editor.integration_closed.set(true);
                        browser::set_unsaved(false);
                        editor.set_recovery_status(RecoveryStatus::Disconnected);
                        editor.report("Outlink 저장 및 연결 종료 완료");
                        return;
                    }
                    if pending {
                        continue;
                    }
                    if !*editor.integration_closed.peek() {
                        if current {
                            browser::set_unsaved(false);
                            editor.set_recovery_status(RecoveryStatus::Saved);
                        } else {
                            editor.set_recovery_status(RecoveryStatus::Pending);
                        }
                    }
                }
                Err(error) => {
                    runtime.save_running = false;
                    runtime.completion_generation = None;
                    drop(borrow);
                    editor.integration_busy.set(false);
                    if !*editor.integration_closed.peek() {
                        editor.set_recovery_status(RecoveryStatus::Failed);
                        editor.warn(format!("Outlink 저장 실패: {error}"));
                    }
                }
            }
            return;
        }
    }

    pub fn download_project(&self) {
        if browser::is_outlink() {
            self.queue_outlink(true, false);
            return;
        }
        let hosted = browser::is_hosted();
        let Some((draft, use_worker)) = self.read(|runtime| {
            (
                runtime.document.is_drawing()
                    || runtime.gesture.is_some()
                    || runtime.has_edit_draft(),
                !hosted && runtime.recovery_enabled && !runtime.worker_failed,
            )
        }) else {
            return;
        };
        if draft {
            self.warn("진행 중인 편집을 확정하거나 취소한 뒤 저장해주세요.");
            return;
        }
        self.report("작업 파일 다운로드 준비 중…");
        if use_worker {
            if let Some(runtime) = self.runtime.peek().borrow_mut().as_mut() {
                runtime.download_pending = true;
            }
            self.persist();
            return;
        }
        let result = {
            let cell = self.runtime.peek().clone();
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return;
            };
            if !hosted && let Err(error) = runtime.tool_preferences.save(&runtime.document) {
                self.warn(error);
            }
            runtime.document.encode_ntdr()
        };
        match result {
            Ok(bytes) => self.download_project_bytes(&bytes),
            Err(error) => self.warn(error),
        }
    }

    fn download_project_bytes(&self, bytes: &[u8]) {
        browser::download_bytes(
            &Uint8Array::from(bytes),
            "drawing.ntdr",
            "application/octet-stream",
        );
        self.report("작업 파일 다운로드를 요청했습니다. 브라우저 다운로드를 확인하세요.");
    }

    pub fn download_recovery(&self) {
        let editor = self.clone();
        spawn_local(async move {
            if let Err(error) = download_recovery_file().await {
                editor.warn(error);
            }
        });
    }

    pub fn download_png(&self) {
        let Some(result) = self.read(|runtime| encode_png(&runtime.document)) else {
            return;
        };
        match result {
            Ok(bytes) => {
                browser::download_bytes(
                    &Uint8Array::from(bytes.as_slice()),
                    "drawing.png",
                    "image/png",
                );
                self.report("PNG 다운로드를 요청했습니다. 브라우저 다운로드를 확인하세요.");
            }
            Err(error) => self.warn(error),
        }
    }

    pub fn download_scaled_png(&self, size: [u32; 2]) {
        if *self.exporting_png.peek() {
            return;
        }
        let Some(result) = self.read(|runtime| {
            if runtime.document.is_drawing()
                || runtime.gesture.is_some()
                || runtime.transform_drag.is_some()
                || runtime.document.transform_projection().is_some()
                || runtime.document.color_adjustment_projection().is_some()
            {
                return Err("현재 획·변형·색 보정을 마친 뒤 내보내주세요.".to_owned());
            }
            let canvas = runtime.document.canvas();
            if size[0] == 0
                || size[1] == 0
                || size[0] > canvas.width_px
                || size[1] > canvas.height_px
            {
                return Err("출력 크기는 1 px부터 원본 크기까지 지정하세요.".to_owned());
            }
            nyatidraw_paint_cpu::flatten_layer_tree_rgba8(
                runtime.document.snapshot(),
                runtime.document.render_layers(),
                canvas,
            )
            .map(|surface| (runtime.project_epoch, surface))
            .map_err(|error| format!("{error:?}"))
        }) else {
            return;
        };
        let (epoch, surface) = match result {
            Ok(value) => value,
            Err(error) => {
                self.warn(error);
                return;
            }
        };
        self.exporting_png.set(true);
        self.report("PNG 크기 지정 내보내기 중…");
        let pending = browser::export_png_in_worker(
            &Uint8Array::from(surface.pixels.as_slice()),
            surface.width,
            surface.height,
            size[0],
            size[1],
        );
        let editor = self.clone();
        spawn_local(async move {
            let result = JsFuture::from(pending).await;
            editor.exporting_png.set(false);
            if editor.read(|runtime| runtime.project_epoch) != Some(epoch) {
                editor.warn("그림이 바뀌어 이전 그림의 PNG 내보내기를 취소했습니다.");
                return;
            }
            match result {
                Ok(bytes) => {
                    browser::download_bytes(
                        &Uint8Array::new(&bytes),
                        &format!("drawing-{}x{}.png", size[0], size[1]),
                        "image/png",
                    );
                    editor.report(format!(
                        "{} × {} PNG 내보내기 완료 · 원본 크기 유지",
                        size[0], size[1]
                    ));
                }
                Err(error) => editor.warn(format!(
                    "PNG 내보내기 실패 · 원본 유지: {}",
                    browser::error_text(&error)
                )),
            }
        });
    }

    pub fn copy_png(&self) {
        if *self.copying_png.peek() {
            self.warn("PNG 복사가 진행 중입니다. 잠시 기다려주세요.");
            return;
        }
        let Some(result) = self.read(|runtime| {
            if runtime.gesture.is_some()
                || runtime.transform_drag.is_some()
                || runtime.document.transform_projection().is_some()
                || runtime.document.color_adjustment_projection().is_some()
            {
                return Err(
                    "진행 중인 선택·변형·색 보정을 확정하거나 취소한 뒤 복사해주세요.".to_owned(),
                );
            }
            encode_png(&runtime.document).map(|bytes| (runtime.project_epoch, bytes))
        }) else {
            return;
        };
        let (epoch, bytes) = match result {
            Ok(value) => value,
            Err(error) => {
                self.warn(error);
                return;
            }
        };

        self.copying_png.set(true);
        let write = browser::write_png_clipboard(&Uint8Array::from(bytes.as_slice()));
        let editor = self.clone();
        spawn_local(async move {
            let result = JsFuture::from(write).await;
            editor.copying_png.set(false);
            match result {
                Ok(_) => {
                    let message = if editor.read(|runtime| runtime.project_epoch) == Some(epoch) {
                        "PNG를 복사했습니다. 돌아가서 붙여넣으세요."
                    } else {
                        "이전 그림의 PNG를 복사했습니다. 돌아가서 붙여넣으세요."
                    };
                    editor.report(message);
                    if browser::host_toolbar_active() {
                        editor.warn(message);
                    }
                }
                Err(error) => editor.warn(format!(
                    "PNG 복사에 실패했습니다. 브라우저 권한을 확인하거나 PNG 내려받기를 이용해주세요: {}",
                    browser::error_text(&error)
                )),
            }
        });
    }

    pub fn complete_integration(&self) {
        if !browser::is_hosted() || *self.integration_busy.peek() || *self.integration_closed.peek()
        {
            return;
        }
        let recent = browser::recent_projects_enabled();
        if recent && self.ink_closing() {
            let editor = Rc::downgrade(&self.0);
            if let Err(error) = self.after_ink(move || {
                if let Some(editor) = editor.upgrade().map(Editor) {
                    editor.complete_integration();
                }
                Ok(())
            }) {
                self.warn(error);
            }
            return;
        }
        let Some((editing, recovery_enabled)) = self.read(|runtime| {
            (
                runtime.document.is_drawing()
                    || runtime.gesture.is_some()
                    || runtime.transform_drag.is_some()
                    || runtime.has_edit_draft(),
                runtime.recovery_enabled,
            )
        }) else {
            return;
        };
        if editing {
            self.warn("진행 중인 편집을 확정하거나 취소한 뒤 다시 시도해주세요.");
            return;
        }
        self.integration_busy.set(true);
        browser::set_modal_open(true);
        if recent && recovery_enabled {
            // Freeze input through both the serial checkpoint and the matching image export.
            self.persist_recovery(RecoveryTrigger::Complete);
            return;
        }
        self.send_completion();
    }

    fn finish_completion_checkpoint(&self, saved: Option<u64>) {
        let expected = self
            .runtime
            .peek()
            .borrow_mut()
            .as_mut()
            .and_then(|runtime| runtime.completion_generation.take());
        if let Some(generation) = expected {
            browser::set_final_checkpoint(saved == Some(generation));
            self.send_completion();
        }
    }

    fn send_completion(&self) {
        let Some(result) = self.read(|runtime| -> Result<_, String> {
            let canvas = runtime.document.canvas();
            let (width, height) = (canvas.width_px, canvas.height_px);
            if browser::integration_uses_webp() {
                if browser::integration_uses_animation()
                    && runtime
                        .document
                        .animation_timeline()
                        .is_some_and(|t| t.frames().len() > 1)
                {
                    let request =
                        runtime
                            .document
                            .prepare_recovery(runtime.project_epoch, 1, None)?;
                    return Ok(browser::integration_complete_animation(
                        &Uint8Array::from(request.bytes.as_slice()),
                        width,
                        height,
                        runtime.animation_loop,
                    ));
                }
                let pixels = runtime.document.export_rgba8().map_err(|e| e.to_string())?;
                Ok(browser::integration_complete_webp(
                    &Uint8Array::from(pixels.as_slice()),
                    width,
                    height,
                ))
            } else {
                let png = encode_png(&runtime.document)?;
                Ok(browser::integration_send(
                    "complete",
                    &Uint8Array::from(png.as_slice()),
                    width,
                    height,
                ))
            }
        }) else {
            return;
        };
        let pending = match result {
            Ok(value) => value,
            Err(error) => {
                browser::set_modal_open(false);
                self.integration_busy.set(false);
                self.warn(error);
                return;
            }
        };
        self.report("호스트에 그림 전달 중…");
        let editor = self.clone();
        spawn_local(async move {
            let result = JsFuture::from(pending).await;
            browser::set_modal_open(false);
            editor.integration_busy.set(false);
            match result {
                Ok(_) => {
                    browser::set_unsaved(false);
                    editor.integration_closed.set(true);
                    editor.report("완료 · 호스트에 그림을 전달했습니다");
                }
                Err(error) => editor.warn(format!(
                    "호스트 전달 실패 · 다시 완료를 누르거나 PNG를 내려받아주세요: {}",
                    browser::error_text(&error)
                )),
            }
        });
    }

    pub fn cancel_integration(&self) {
        if !browser::is_hosted() || *self.integration_busy.peek() || *self.integration_closed.peek()
        {
            return;
        }
        self.close_modal();
        self.integration_busy.set(true);
        browser::set_modal_open(true);
        let editor = self.clone();
        spawn_local(async move {
            let result = JsFuture::from(browser::integration_send(
                "cancel",
                &Uint8Array::new_with_length(0),
                0,
                0,
            ))
            .await;
            browser::set_modal_open(false);
            editor.integration_busy.set(false);
            match result {
                Ok(_) => {
                    browser::set_unsaved(false);
                    editor.integration_closed.set(true);
                    editor.report("취소됨");
                }
                Err(error) => editor.warn(format!(
                    "호스트가 취소를 확인하지 않았습니다. 다시 시도할 수 있습니다: {}",
                    browser::error_text(&error)
                )),
            }
        });
    }

    pub fn create_document(&self, canvas: CanvasSpec) -> Result<(), String> {
        if browser::is_outlink() {
            return Err("Outlink 연결에서는 현재 그림만 편집할 수 있습니다.".into());
        }
        self.replace(WebProject::new(canvas)?)
    }

    pub fn open_recent_project(&self) {
        if self.modal.peek().is_some() || !browser::recent_projects_enabled() {
            return;
        }
        let editor = self.clone();
        browser::set_modal_open(true);
        spawn_local(async move {
            let result = JsFuture::from(browser::open_recent_project()).await;
            browser::set_modal_open(false);
            match result {
                Ok(bytes) if bytes.is_null() => {}
                Ok(bytes) => match WebProject::decode_ntdr(&Uint8Array::new(&bytes).to_vec()) {
                    Ok(document) => editor.stage_replacement(document),
                    Err(error) => editor.warn(error),
                },
                Err(error) => editor.warn(browser::error_text(&error)),
            }
        });
    }

    pub fn open(&self) {
        if browser::is_outlink() {
            self.warn("Outlink 연결에서는 현재 그림만 편집할 수 있습니다.");
            return;
        }
        if self.modal.peek().is_some() {
            return;
        }
        let editor = self.clone();
        spawn_local(async move {
            let file = match JsFuture::from(browser::pick_file(false)).await {
                Ok(file) if file.is_null() => return,
                Ok(file) => Array::from(&file),
                Err(error) => {
                    editor.warn(browser::error_text(&error));
                    return;
                }
            };
            let name = file.get(0).as_string().unwrap_or_default();
            let bytes = Uint8Array::new(&file.get(1)).to_vec();
            let document = if name.to_lowercase().ends_with(".png") {
                decode_png(&bytes).map(WebProject::from_document)
            } else {
                WebProject::decode_ntdr(&bytes)
            };
            match document {
                Ok(document) => editor.stage_replacement(document),
                Err(error) => {
                    editor.warn(format!("열지 못했습니다. 현재 그림은 유지됩니다: {error}"));
                }
            }
        });
    }

    pub fn paste_image(&self, file: &JsValue) {
        if self.pasting.get() {
            return;
        }
        let Some(epoch) = self.read(|runtime| runtime.project_epoch) else {
            return;
        };
        self.pasting.set(true);
        let revision = *self.revision.peek();
        let read = browser::read_image_clipboard(file);
        let editor = self.clone();
        spawn_local(async move {
            let result = async {
                let result = JsFuture::from(read)
                    .await
                    .map_err(|e| browser::error_text(&e))?;
                if *editor.revision.peek() != revision
                    || editor.read(|runtime| runtime.project_epoch) != Some(epoch)
                {
                    return Err("그림이 바뀌어 붙여넣기를 취소했습니다.".into());
                }
                let bytes = Uint8Array::new(&result).to_vec();
                let import = nyatidraw_editor::clipboard::decode(
                    &bytes,
                    epoch,
                    nyatidraw_web_core::MAX_CANVAS_EDGE,
                )?;
                editor.begin_raster_import(import)
            }
            .await;
            editor.pasting.set(false);
            if let Err(message) = result {
                editor.warn(message);
            }
        });
    }

    fn begin_raster_import(&self, import: nyatidraw_api::RasterImport) -> Result<(), String> {
        self.try_edit_command(EditCommand::FreeTransform(TransformCommand::ImportRaster(
            import,
        )))?;
        self.activate_transform_tool();
        Ok(())
    }

    pub(crate) fn activate_transform_tool(&self) {
        if let Some(runtime) = self.runtime.peek().borrow_mut().as_mut() {
            runtime.selected_tool = DrawingTool::MoveSelection;
            runtime
                .document
                .set_project_tool(DrawingTool::MoveSelection);
        }
        browser::set_canvas_tool(canvas_input_mode(DrawingTool::MoveSelection));
        self.refresh();
    }

    pub async fn import_png_layer(&self) {
        let Some(epoch) = self.read(|runtime| runtime.project_epoch) else {
            return;
        };
        let result = async {
            let file = JsFuture::from(browser::pick_file(true))
                .await
                .map_err(|error| browser::error_text(&error))?;
            if file.is_null() {
                return Ok(());
            }
            if self.read(|runtime| runtime.project_epoch) != Some(epoch) {
                return Err("그림이 바뀌어 이미지 가져오기를 취소했습니다.".to_owned());
            }
            let file = Array::from(&file);
            let name = file.get(0).as_string().unwrap_or_default();
            let bytes = Uint8Array::new(&file.get(1)).to_vec();
            let (size, mut pixels) = decode_png_pixels(&bytes)?;
            for pixel in pixels.as_chunks_mut::<4>().0 {
                *pixel = nyatidraw_tiles::color::srgb8_to_linear_premultiplied(*pixel);
            }
            let import = nyatidraw_api::RasterImport {
                project_epoch: epoch,
                name: name.strip_suffix(".png").unwrap_or(&name).to_owned(),
                size,
                pixels: pixels.into(),
            };
            self.begin_raster_import(import)?;
            self.report("이미지를 가져왔습니다. 위치를 조정한 뒤 확정하세요.");
            Ok::<(), String>(())
        }
        .await;
        if let Err(error) = result {
            self.warn(error);
        }
    }

    fn stage_replacement(&self, document: WebProject) {
        {
            let cell = self.runtime.peek().clone();
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return;
            };
            if runtime.pending_document.is_some() {
                self.warn("먼저 열려 있는 작업 교체 확인 창을 닫아주세요.");
                return;
            }
            runtime.pending_document = Some(document);
        }
        self.show_modal(EditorModal::ReplaceDocument);
    }

    fn replace(&self, mut document: WebProject) -> Result<(), String> {
        let import_notice = document.import_notice();
        let cell = self.runtime.peek().clone();
        let result = {
            let mut borrow = cell.borrow_mut();
            let Some(runtime) = borrow.as_mut() else {
                return Err("그림을 여는 중입니다.".into());
            };
            if runtime.document.is_drawing() {
                return Err("먼저 현재 획을 마쳐주세요.".into());
            }
            if runtime.document.color_adjustment_projection().is_some() {
                return Err("색 보정을 확정하거나 취소하세요.".into());
            }
            runtime.tool_preferences.restore_fallback(&mut document)?;
            runtime
                .renderer
                .validate_document(document.canvas(), document.display_layers())?;
            match runtime.renderer.sync_document(&document) {
                Ok(()) => {
                    runtime.selected_tool = supported_restored_tool(&document)
                        .unwrap_or_else(|| document.tool().drawing_tool());
                    runtime.animation_playback = None;
                    runtime.animation_onion = false;
                    runtime.document = document;
                    runtime.gesture = None;
                    runtime.artwork_move = None;
                    runtime.clear_transform_drag();
                    runtime.renderer.set_gesture_preview(&[], false);
                    runtime.project_epoch += 1;
                    runtime
                        .frame_previews
                        .cache
                        .request(runtime.project_epoch, &[]);
                    runtime.preview_generation += 1;
                    browser::set_canvas_tool(canvas_input_mode(runtime.selected_tool));
                    runtime.gpu_failed = false;
                    runtime.fit();
                    Ok(())
                }
                Err(error) => {
                    if let Err(restore_error) = runtime.renderer.sync_document(&runtime.document) {
                        runtime.gpu_failed = true;
                        return Err(format!(
                            "새 그림을 표시하지 못했습니다: {error}. 현재 그림 데이터는 유지되지만 화면 복구도 실패했습니다: {restore_error}. 작업 저장 후 새로고침해주세요."
                        ));
                    }
                    Err(error)
                }
            }
        };
        result?;
        self.refresh();
        self.redraw();
        self.persist_recovery(RecoveryTrigger::Document);
        self.report("새 그림으로 전환했습니다.");
        if let Some(notice) = import_notice {
            self.warn(notice);
        }
        Ok(())
    }
}

impl Runtime {
    fn new(
        document: WebProject,
        tool_preferences: crate::tool_preferences::AppToolPreferences,
        renderer: WebRenderer,
        canvas: HtmlCanvasElement,
        selected_tool: DrawingTool,
    ) -> Self {
        Self {
            pressure_preset: app_pressure_preset(),
            pressure_mapper: LivePressureMapper::default(),
            ink: ink::Ink::default(),
            document,
            tool_preferences,
            renderer,
            canvas,
            viewport: ViewportTransform {
                revision: 1,
                window_origin_physical: Point::default(),
                physical_size: [1, 1],
                dpi_scale: 1.0,
                pan: Point::default(),
                zoom: 1.0,
                rotation_radians: 0.0,
                mirrored_horizontal: false,
            },
            recent_colors: Vec::new(),
            fit_to_canvas: true,
            recent_sizes: Vec::new(),
            selected_tool,
            gesture: None,
            animation_playback: None,
            animation_loop: true,
            animation_onion: false,
            transform_drag: None,
            pending_transform: None,
            adjustment: color_adjustment::State::Idle,
            artwork_move: None,
            project_epoch: 1,
            preview_generation: 1,
            preview_dirty: false,
            preview_running: false,
            frame_previews: frame_previews::State::default(),
            frame_pending: false,
            pending_tiles: BTreeSet::new(),
            pending_masks: BTreeSet::new(),
            gpu_failed: false,
            pan_start: None,
            rotation_start: None,
            touch_view_start: None,
            save_generation: 0,
            completion_generation: None,
            save_running: false,
            save_pending: false,
            save_not_before: 0.0,
            recovery_enabled: false,
            recovery_checkpoint: None,
            download_pending: false,
            worker_failed: false,
            pending_document: None,
        }
    }

    fn clear_transform_drag(&mut self) {
        self.transform_drag = None;
        self.pending_transform = None;
    }

    fn flush_transform_preview(&mut self) -> Result<bool, String> {
        let Some(pending) = self.pending_transform.take() else {
            return Ok(false);
        };
        if pending.viewport_revision != self.viewport.revision
            || !self.document.transform_projection().is_some_and(|current| {
                current.generation == pending.generation
                    && (!current.can_commit || current.transform != pending.candidate)
            })
        {
            return Ok(false);
        }
        if let Some(update) = self.edit_command(EditCommand::FreeTransform(
            TransformCommand::Preview(pending.candidate),
        ))? {
            self.sync_edit(&update, false)?;
        }
        Ok(true)
    }

    fn has_edit_draft(&self) -> bool {
        self.document.transform_projection().is_some()
            || self.document.color_adjustment_projection().is_some()
    }

    fn edit_command(&mut self, command: EditCommand) -> Result<Option<CanvasUpdate>, String> {
        if let EditCommand::FreeTransform(TransformCommand::Preview(pose)) = command
            && self.renderer.has_affine_preview()
        {
            let previous = self.document.transform_projection().map(|p| p.transform);
            let staged = self.document.preview_transform_on_gpu(pose);
            if let Ok(projection) = &staged
                && self.renderer.update_affine_preview(projection)
            {
                return Ok(None);
            }
            match self.document.apply_edit(command) {
                Ok(update) => {
                    self.renderer.end_affine_preview();
                    return Ok(Some(update));
                }
                Err(error) => {
                    // GPU geometry was staged but the renderer did not accept
                    // it. Keep the last presented pose if CPU fallback also fails.
                    if staged.is_ok()
                        && let Some(previous) = previous
                        && let Ok(restored) = self.document.preview_transform_on_gpu(previous)
                    {
                        self.renderer.update_affine_preview(&restored);
                    }
                    return Err(error.to_string());
                }
            }
        }
        self.document
            .apply_edit(command)
            .map(Some)
            .map_err(|error| error.to_string())
    }

    fn sync_edit(&mut self, update: &CanvasUpdate, begin_transform: bool) -> Result<(), String> {
        if let Err(error) = self.apply(update) {
            self.gpu_failed = true;
            self.discard_failed_adjustment();
            return Err(error);
        }
        if begin_transform {
            self.renderer.begin_affine_preview(&self.document);
        }
        Ok(())
    }

    pub fn apply(&mut self, update: &CanvasUpdate) -> Result<(), String> {
        self.apply_update(update, false)
    }

    fn apply_stroke(&mut self, update: &CanvasUpdate) -> Result<(), String> {
        self.apply_update(update, true)
    }

    pub(crate) fn stage_panel(
        &mut self,
        sample: nyatidraw_api::PanelSample,
    ) -> Result<nyatidraw_paint_gpu::StagedPlane, String> {
        self.flush_pending_uploads()?;
        self.renderer.stage_panel(sample)
    }

    fn flush_pending_uploads(&mut self) -> Result<(), String> {
        if !self.pending_tiles.is_empty() {
            self.renderer
                .upload_dirty(&self.document, &self.pending_tiles)?;
            self.pending_tiles.clear();
        }
        if !self.pending_masks.is_empty() {
            self.renderer
                .upload_dirty_masks(&self.document, &self.pending_masks)?;
            self.pending_masks.clear();
        }
        Ok(())
    }

    fn apply_update(&mut self, update: &CanvasUpdate, defer_upload: bool) -> Result<(), String> {
        let adjustment_ended =
            self.document.color_adjustment_projection().is_none() && self.end_adjustment();
        if self.document.transform_projection().is_none() {
            self.renderer.end_affine_preview();
        }
        if self.document.animation_timeline().is_none() {
            self.animation_onion = false;
        }
        let had_overlay = self.document.has_animation_display();
        // Live and closed brush tiles use the current artwork beneath the
        // same cached ghosts; do not flatten neighbors on the pointer path.
        let rebuild_overlay = update.structure_changed
            || (had_overlay && self.has_edit_draft())
            || (self.animation_onion && !had_overlay && (update.committed || adjustment_ended));
        if rebuild_overlay && let Err(error) = self.rebuild_onion(self.animation_onion) {
            self.animation_onion = false;
            self.document.set_animation_display(None);
            web_sys::console::warn_1(&wasm_bindgen::JsValue::from_str(&error));
        }
        let overlay_changed =
            rebuild_overlay && (had_overlay || self.document.has_animation_display());
        if (update.committed && update.changed) || update.structure_changed {
            self.preview_dirty = true;
            self.frame_previews.cache.invalidate();
        }
        if update.structure_changed || overlay_changed {
            self.pending_tiles.clear();
            self.pending_masks.clear();
            self.renderer.sync_document(&self.document)
        } else {
            self.pending_tiles
                .extend(update.dirty_tiles.iter().copied());
            self.pending_masks
                .extend(update.dirty_masks.iter().copied());
            if defer_upload {
                Ok(())
            } else {
                self.flush_pending_uploads()?;
                self.renderer.sync_chrome(&self.document)
            }
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn resize(&mut self) {
        let rect = self.canvas.get_bounding_client_rect();
        let dpi = web_sys::window()
            .map_or(1.0, |w| w.device_pixel_ratio())
            .clamp(1.0, 2.0);
        self.viewport.physical_size = [
            (rect.width() * dpi).round().max(1.0) as u32,
            (rect.height() * dpi).round().max(1.0) as u32,
        ];
        self.viewport.dpi_scale = dpi;
        self.viewport.revision += 1;
    }

    fn fit(&mut self) {
        self.fit_to_canvas = true;
        let rect = self.canvas.get_bounding_client_rect();
        let page = self.document.canvas();
        let zoom = ((rect.width() - 64.0) / f64::from(page.width_px))
            .min((rect.height() - 64.0) / f64::from(page.height_px))
            .clamp(0.05, 8.0);
        self.viewport.zoom = zoom;
        self.viewport.rotation_radians = 0.0;
        self.viewport.mirrored_horizontal = false;
        self.viewport.pan = Point {
            x: (rect.width() - f64::from(page.width_px) * zoom) / 2.0,
            y: (rect.height() - f64::from(page.height_px) * zoom) / 2.0,
        };
        self.viewport.revision += 1;
    }

    fn update_touch_view(&mut self, midpoint: Point, scale: f64, angle: f64) -> bool {
        let Some(start) = self.touch_view_start else {
            return false;
        };
        let candidate = ViewportTransform {
            zoom: (start.viewport.zoom * scale).clamp(0.05, 16.0),
            rotation_radians: start.viewport.rotation_radians + angle,
            ..start.viewport
        };
        let Some(mut view) = candidate.with_document_at(start.document_anchor, midpoint) else {
            return false;
        };
        self.fit_to_canvas = false;
        view.revision = self.viewport.revision + 1;
        self.viewport = view;
        true
    }

    pub fn zoom_at(&mut self, focus: Point, factor: f64) {
        self.fit_to_canvas = false;
        if let Some(view) = self.viewport.with_view_at(
            focus,
            (self.viewport.zoom * factor).clamp(0.1, 16.0),
            self.viewport.rotation_radians,
            self.viewport.mirrored_horizontal,
        ) {
            self.viewport = view;
            self.viewport.revision += 1;
        }
    }
}

fn supported_restored_tool(document: &WebProject) -> Option<DrawingTool> {
    document.restored_tool()
}

pub const fn canvas_input_mode(tool: DrawingTool) -> &'static str {
    match tool {
        DrawingTool::Move => "pan",
        DrawingTool::Eyedropper => "pick",
        DrawingTool::Pencil | DrawingTool::Pen | DrawingTool::Brush | DrawingTool::Eraser => {
            "stroke"
        }
        _ => "edit",
    }
}

fn encode_png(document: &WebDocument) -> Result<Vec<u8>, String> {
    if document.is_drawing() {
        return Err("획을 마친 후 내보내주세요.".into());
    }
    let pixels = document.export_rgba8().map_err(|e| e.to_string())?;
    let canvas = document.canvas();
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, canvas.width_px, canvas.height_px);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&pixels)
            .map_err(|e| e.to_string())?;
    }
    Ok(bytes)
}

fn decode_png(bytes: &[u8]) -> Result<WebDocument, String> {
    let (size, rgba) = decode_png_pixels(bytes)?;
    WebDocument::import_rgba8(size[0], size[1], &rgba).map_err(|e| e.to_string())
}

fn decode_png_pixels(bytes: &[u8]) -> Result<([u32; 2], Vec<u8>), String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 72 * 1024 * 1024,
    });
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    if info.width > 4096 || info.height > 4096 {
        return Err("웹판 PNG는 최대 4096 × 4096입니다.".into());
    }
    let size = reader
        .output_buffer_size()
        .ok_or("PNG 데이터가 너무 큽니다.")?;
    let mut buffer = vec![0; size];
    let info = reader.next_frame(&mut buffer).map_err(|e| e.to_string())?;
    buffer.truncate(info.buffer_size());
    let mut rgba = Vec::with_capacity(info.width as usize * info.height as usize * 4);
    match info.color_type {
        png::ColorType::Rgba => rgba = buffer,
        png::ColorType::Rgb => {
            for pixel in buffer.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for value in buffer {
                rgba.extend_from_slice(&[value, value, value, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for pixel in buffer.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
        png::ColorType::Indexed => return Err("PNG 색상 변환에 실패했습니다.".into()),
    }
    Ok(([info.width, info.height], rgba))
}
