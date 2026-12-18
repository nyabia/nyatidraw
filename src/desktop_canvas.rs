//! Windows child-HWND host for the native WGPU drawing surface.
//!
//! GPUI owns the parent/editor chrome, while the child receives native pointer
//! and mouse input. The render actor presents through `DirectComposition`.

use std::{ffi::c_void, rc::Rc, sync::Arc};

use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, ClientToScreen, EndPaint, MapWindowPoints, PAINTSTRUCT, ScreenToClient,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::HiDpi::GetDpiForWindow,
        UI::Input::KeyboardAndMouse::{
            GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_LWIN, VK_RWIN, VK_SPACE,
        },
        UI::Input::Pointer::{
            GetPointerInfo, GetPointerPenInfo, GetPointerType, POINTER_FLAG_CANCELED,
            POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_SECONDBUTTON,
            POINTER_FLAG_THIRDBUTTON, POINTER_INFO, POINTER_PEN_INFO,
        },
        UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        UI::WindowsAndMessaging::{
            CREATESTRUCTW, CS_HREDRAW, CS_OWNDC, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
            DestroyWindow, GA_ROOT, GWLP_USERDATA, GetAncestor, GetClientRect, GetForegroundWindow,
            GetMessageExtraInfo, GetMessagePos, GetMessageTime, GetParent, GetWindowLongPtrW,
            HWND_BOTTOM, IDC_ARROW, IsWindowVisible, LoadCursorW, MSG, PEN_FLAG_BARREL,
            POINTER_INPUT_TYPE, PT_PEN, PT_TOUCH, PostMessageW, RegisterClassW, SW_HIDE, SW_SHOWNA,
            SWP_NOACTIVATE, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ACTIVATEAPP,
            WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS,
            WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
            WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT,
            WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERENTER, WM_POINTERLEAVE,
            WM_POINTERUP, WM_POINTERUPDATE, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CHILD,
            WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOREDIRECTIONBITMAP, WS_VISIBLE,
        },
    },
    core::w,
};

use crate::{
    elapsed_since_launch,
    live_ink::{CanvasViewportSnapshot, CloseStatus, LiveInkBridge},
    native_canvas::SharedGpuCanvas,
    render_host::{Geometry, RenderHost, RenderLifetime},
};

mod composition_surface;
mod palm_rejection;
mod pen_scroll;
mod picker_overlay;
mod present_trace;
#[cfg(test)]
mod raw_ink_acceptance;
mod raw_ink_path;

const WM_NAYATI_REDRAW: u32 = WM_APP + 0x4e1;
const WM_NAYATI_CLOSE: u32 = WM_APP + 0x4e3;
const WM_NAYATI_REOPEN: u32 = WM_APP + 0x4e4;
const WM_NAYATI_SAVE_AS: u32 = WM_APP + 0x4e5;
const WM_NAYATI_CANCEL_INPUT: u32 = WM_APP + 0x4e6;
const CLOSE_SUBCLASS: usize = 0x4e59;
const CLOSE_TIMER: usize = 0x4e59;

#[derive(Clone)]
pub(crate) struct DesktopCanvasHandle {
    hwnd: HWND,
    live_ink: LiveInkBridge,
    lifetime: Arc<RenderLifetime>,
    pen_scroll: nyatidraw_editor_gpui::PenScroll,
}

impl DesktopCanvasHandle {
    pub(crate) fn create(parent: HWND, live_ink: &LiveInkBridge) -> Result<Self, String> {
        register_canvas_class()?;

        // WM_NCCREATE takes this Option exactly once. If creation later fails,
        // WM_NCDESTROY owns the taken box; if NCCREATE never ran, we still own it.
        let mut transfer = Some(Box::new(CanvasWindowState::new(live_ink.clone())));
        let instance = module_instance()?;
        // SAFETY: `transfer` stays live throughout synchronous window creation.
        // The registered `canvas_wnd_proc` takes its box only at WM_NCCREATE;
        // adopted state belongs to the HWND until WM_NCDESTROY reclaims it.
        let hwnd = match unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                w!("NyatiDrawWgpuCanvas"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                Some(parent),
                None,
                Some(instance),
                Some((&raw mut transfer).cast_const().cast()),
            )
        } {
            Ok(hwnd) => hwnd,
            Err(error) => {
                return Err(format!("create child canvas HWND: {error}"));
            }
        };

        // SAFETY: the HWND is live and its user data was installed by
        // WM_NCCREATE before CreateWindowExW returned.
        let state = unsafe { canvas_state(hwnd) }
            .ok_or_else(|| "child canvas state was not installed".to_owned())?;
        let host = RenderHost::new(hwnd.0 as isize, live_ink.clone());
        state.host = Some(host.clone());

        let pen_scroll = pen_scroll::WindowPenScroll::default();
        let pen_scroll_router = pen_scroll.router.clone();
        let close = Box::into_raw(Box::new(CloseWindowState {
            child: hwnd,
            live_ink: live_ink.clone(),
            host: host.clone(),
            palm: state.palm.clone(),
            pen_scroll,
        }));
        // SAFETY: the parent and child share this UI thread. The subclass owns
        // the allocation until parent WM_NCDESTROY, independently of child state.
        if !unsafe {
            SetWindowSubclass(parent, Some(close_wnd_proc), CLOSE_SUBCLASS, close as usize)
        }
        .as_bool()
        {
            // SAFETY: failed installation did not transfer allocation ownership.
            drop(unsafe { Box::from_raw(close) });
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err("install parent close handler".into());
        }

        let redraw_hwnd = hwnd.0 as isize;
        live_ink.set_redraw_notifier(Arc::new(move || {
            // SAFETY: posting to a stale HWND simply returns an error, which
            // is intentionally ignored during shutdown.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(redraw_hwnd as *mut c_void)),
                    WM_NAYATI_REDRAW,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }));
        unsafe { SetTimer(Some(hwnd), CLOSE_TIMER, 50, None) };
        state.resize(hwnd);
        state.raw_mouse_hook = match nyatidraw_input_platform::WindowsRawMouseHook::install(
            hwnd.0 as usize,
            observe_raw_mouse,
        ) {
            Ok(hook) => {
                println!(
                    "desktop-input event=raw-mouse-observer-ready registration=unchanged alignment_bound_px=0.5 exact-windows-curve=false"
                );
                Some(hook)
            }
            Err(reason) => {
                eprintln!(
                    "desktop-input event=raw-mouse-unavailable reason={reason} fallback=legacy"
                );
                None
            }
        };

        println!(
            "desktop-shell event=native-canvas-created elapsed_ms={} input=child-hwnd render=wgpu",
            elapsed_since_launch(),
        );
        Ok(Self {
            hwnd,
            live_ink: live_ink.clone(),
            lifetime: Arc::new(RenderLifetime(host)),
            pen_scroll: pen_scroll_router,
        })
    }

    pub(crate) fn pen_scroll(&self) -> &nyatidraw_editor_gpui::PenScroll {
        &self.pen_scroll
    }

    pub(crate) fn start_render_worker(&self) {
        self.lifetime.0.start();
    }

    pub(crate) fn set_geometry(
        &self,
        x_css: f64,
        y_css: f64,
        width_css: f64,
        height_css: f64,
        scale: f64,
    ) {
        if self.live_ink.is_closing() {
            // Retain the last frame below the composition-hosted close dialog.
            // Input admission is already closed; geometry resumes on reopen.
            return;
        }
        let values = [x_css, y_css, width_css, height_css, scale];
        if values.iter().any(|value| !value.is_finite()) || scale <= 0.0 {
            self.hide();
            return;
        }
        let x = saturating_i32(x_css * scale);
        let y = saturating_i32(y_css * scale);
        let width = saturating_i32(width_css * scale).max(1);
        let height = saturating_i32(height_css * scale).max(1);
        if width_css <= 0.0 || height_css <= 0.0 {
            self.hide();
            return;
        }

        // SAFETY: geometry is finite and clamped to Win32's signed range.
        if let Err(error) = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_BOTTOM),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            )
        } {
            eprintln!("desktop-shell event=canvas-position-failed error={error}");
            return;
        }
        self.live_ink
            .set_canvas_client_css_origin(Some([f64::from(x) / scale, f64::from(y) / scale]));
        // Keep the input child behind GPUI's other child windows.
        // SAFETY: the child HWND is owned by this desktop window.
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNA) };
        if let Some(state) = unsafe { canvas_state(self.hwnd) } {
            state.overlay_hidden = false;
            state.resize(self.hwnd);
        }
    }

    pub(crate) fn set_protected_touch_bounds(&self, bounds: Vec<[i32; 4]>) {
        // SAFETY: GPUI updates its owned child HWND on the UI thread.
        if let Some(state) = unsafe { canvas_state(self.hwnd) } {
            state.palm.set_protected_panel_bounds(bounds);
        }
    }

    pub(crate) fn request_backdrop(&self, request: crate::render_host::BackdropRequest) {
        self.lifetime.0.request_backdrop(request);
    }

    pub(crate) fn hide_for_overlay(&self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};

        // SAFETY: only the UI thread owns the child and changes its input routing.
        if let Some(state) = unsafe { canvas_state(self.hwnd) } {
            state.overlay_hidden = true;
        }
        // A second input device or keyboard can open chrome mid-gesture.
        // End native capture before hiding; no HWND state borrow spans reentry.
        if !self.live_ink.is_closing() {
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                    self.hwnd,
                    WM_NAYATI_CANCEL_INPUT,
                    None,
                    None,
                );
            }
        }
        // Hiding the HWND alone need not transfer keyboard focus to GPUI.
        // Do not take focus from another window or another application.
        unsafe {
            if GetFocus() == self.hwnd
                && let Ok(parent) = GetParent(self.hwnd)
            {
                let _ = SetFocus(Some(parent));
            }
        }
        self.hide();
    }

    pub(crate) fn hide(&self) {
        self.live_ink.set_canvas_client_css_origin(None);
        self.live_ink.invalidate_canvas_viewport();
        if let Some(state) = unsafe { canvas_state(self.hwnd) } {
            state.clear_pen_hover();
        }
        // SAFETY: hiding a live or already-destroyed child is harmless.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        if let Some(state) = unsafe { canvas_state(self.hwnd) } {
            state.resize(self.hwnd);
        }
    }

    pub(crate) fn wake_for_command(&self) {
        self.lifetime.0.wake();
    }

    pub(crate) fn set_dock_drag(&self, active: bool) {
        // SAFETY: the GPUI host calls on the owning window thread, outside canvas dispatch.
        if let Some(state) = unsafe { canvas_state(self.hwnd) } {
            state.dock_drag = active;
            if active {
                state.clear_pen_hover();
            }
        }
    }

    pub(crate) fn save_as(&self, path: std::path::PathBuf) -> Result<(), String> {
        crate::save_as::validate_target(&path)?;
        self.live_ink.queue_save_as(path)?;
        self.signal_transfer()
    }
    pub(crate) fn outlink(&self, link: std::sync::Arc<crate::outlink::Link>) -> Result<(), String> {
        self.live_ink
            .queue_transfer(crate::outlink::Transfer::Outlink(link))?;
        self.signal_transfer()
    }
    fn signal_transfer(&self) -> Result<(), String> {
        // SAFETY: posts a payload-free wakeup to the owned child window.
        if let Err(error) =
            unsafe { PostMessageW(Some(self.hwnd), WM_NAYATI_SAVE_AS, WPARAM(0), LPARAM(0)) }
        {
            self.live_ink.take_save_as();
            self.live_ink.finish_save_as();
            return Err(error.to_string());
        }
        Ok(())
    }

    pub(crate) fn request_close(&self) {
        // SAFETY: request the same writer-draining close as the titlebar X.
        if let Ok(parent) = unsafe { GetParent(self.hwnd) } {
            if self
                .live_ink
                .push_ui_editor_command(nyatidraw_api::EditorCommand::Project(
                    nyatidraw_api::ProjectCommand::Save,
                ))
                .is_err()
            {
                self.live_ink.publish_activation_notice(
                    "저장 요청을 처리 중입니다. 업데이트를 잠시 뒤 다시 시도해주세요".into(),
                );
                return;
            }
            if !crate::updates::request_restart() {
                return;
            }
            let _ = unsafe { PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(crate) fn reopen_after_close_failure(&self) {
        // SAFETY: asynchronous, pointer-free message to the owned child.
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_NAYATI_REOPEN, WPARAM(0), LPARAM(0)) };
    }

    pub(crate) fn confirm_failed_close(&self) {
        if matches!(self.live_ink.close_status(), CloseStatus::Failed { .. }) {
            self.live_ink.publish_close_status(CloseStatus::Ready);
            // SAFETY: the child remains alive until the parent closes.
            if let Ok(parent) = unsafe { GetParent(self.hwnd) } {
                let _ = unsafe { PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
        }
    }
}

struct CloseWindowState {
    child: HWND,
    live_ink: LiveInkBridge,
    host: RenderHost,
    palm: Rc<palm_rejection::PalmRejection>,
    pen_scroll: pen_scroll::WindowPenScroll,
}

unsafe extern "system" fn close_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        // SAFETY: remove our chain entry before reclaiming its unique allocation.
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(close_wnd_proc), id) };
        drop(unsafe { Box::from_raw(data as *mut CloseWindowState) });
        return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    }
    // SAFETY: only this parent subclass owns data, until WM_NCDESTROY above.
    let state = unsafe { &*(data as *const CloseWindowState) };
    if let Some(result) =
        state
            .palm
            .filter(palm_rejection::TouchTarget::Editor(hwnd), message, wparam)
    {
        return result;
    }
    if let Some(handled) = state.pen_scroll.filter(hwnd, message, wparam) {
        match handled {
            pen_scroll::Handled::Consumed => {}
            pen_scroll::Handled::Redraw => state.live_ink.notify_ui(),
            pen_scroll::Handled::Tap(down, up) => {
                // SAFETY: replay through the remaining subclass chain on this same
                // live parent window. GPUI runs its normal focus/click-count code.
                unsafe {
                    let _ = DefSubclassProc(hwnd, WM_LBUTTONDOWN, WPARAM(1), down);
                    let _ = DefSubclassProc(hwnd, WM_LBUTTONUP, WPARAM(0), up);
                }
            }
        }
        return LRESULT(0);
    }
    if message == windows::Win32::UI::WindowsAndMessaging::WM_DESTROY {
        // An external DestroyWindow bypasses WM_CLOSE. Retire the surface
        // before Windows destroys child HWNDs, servicing synchronous DXGI
        // calls while the render thread releases the swapchain.
        let host = state.host.clone();
        host.finish_before_window_destruction();
        return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    }
    if message == WM_ACTIVATEAPP && wparam.0 == 0 {
        state.palm.pen_near.set(false);
        // Parent deactivation is not reliably delivered as child focus loss.
        // Post instead of reentering the child while parent state is borrowed.
        let _ = unsafe {
            PostMessageW(
                Some(state.child),
                WM_NAYATI_CANCEL_INPUT,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
    if message == WM_CLOSE && state.live_ink.close_status() != CloseStatus::Ready {
        if state.live_ink.begin_close() {
            let _ =
                unsafe { PostMessageW(Some(state.child), WM_NAYATI_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        return LRESULT(0);
    }
    if message == WM_CLOSE
        && let Err(error) = crate::updates::apply_after_saved_close()
    {
        state.live_ink.publish_activation_notice(error);
        state.live_ink.publish_close_status(CloseStatus::Failed {
            project_saved: true,
            project_path: String::new(),
        });
        let _ = unsafe { PostMessageW(Some(state.child), WM_NAYATI_REOPEN, WPARAM(0), LPARAM(0)) };
        return LRESULT(0);
    }
    if message == WM_CLOSE && !state.host.finished() {
        state.host.retire();
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

#[allow(clippy::cast_possible_truncation)]
fn saturating_i32(value: f64) -> i32 {
    if value <= f64::from(i32::MIN) {
        i32::MIN
    } else if value >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        value.round() as i32
    }
}

fn module_instance() -> Result<HINSTANCE, String> {
    // SAFETY: a null module name asks for the current executable module.
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|error| format!("get executable module: {error}"))?;
    Ok(HINSTANCE(module.0))
}

fn register_canvas_class() -> Result<(), String> {
    static REGISTERED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            let instance = module_instance()?;
            // SAFETY: IDC_ARROW is a process-independent system cursor.
            let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }
                .map_err(|error| format!("load canvas cursor: {error}"))?;
            let class = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW | CS_OWNDC,
                lpfnWndProc: Some(canvas_wnd_proc),
                hInstance: instance,
                hCursor: cursor,
                lpszClassName: w!("NyatiDrawWgpuCanvas"),
                ..Default::default()
            };
            // SAFETY: `class` and its static class name remain valid for the
            // duration of registration.
            let atom = unsafe { RegisterClassW(&raw const class) };
            (atom != 0)
                .then_some(())
                .ok_or_else(|| "register child canvas window class".to_owned())
        })
        .clone()
}

struct CanvasWindowState {
    dock_drag: bool,
    overlay_hidden: bool,
    raw_mouse_hook: Option<nyatidraw_input_platform::WindowsRawMouseHook>,
    live_ink: LiveInkBridge,
    viewport: WindowsViewportInput,
    mouse: WindowsMouseInput,
    touch: WindowsMouseInput,
    touch_pointer: Option<u32>,
    palm: Rc<palm_rejection::PalmRejection>,
    pen_over_canvas: Option<u32>,
    pen_contact: Option<u32>,
    pen: WindowsPenInput,
    host: Option<RenderHost>,
    reopening: bool,
}

impl CanvasWindowState {
    fn new(live_ink: LiveInkBridge) -> Self {
        Self {
            dock_drag: false,
            overlay_hidden: false,
            raw_mouse_hook: None,
            viewport: WindowsViewportInput::new(live_ink.clone()),
            mouse: WindowsMouseInput::new(live_ink.clone()),
            touch: WindowsMouseInput::new_touch(live_ink.clone()),
            touch_pointer: None,
            palm: Rc::default(),
            pen_over_canvas: None,
            pen_contact: None,
            pen: WindowsPenInput::new(live_ink.clone()),
            live_ink,
            host: None,
            reopening: false,
        }
    }

    fn resize(&mut self, hwnd: HWND) {
        let mut rect = RECT::default();
        if unsafe { GetClientRect(hwnd, &raw mut rect) }.is_err() {
            self.live_ink.invalidate_canvas_viewport();
            return;
        }
        let width = u32::try_from(rect.right.saturating_sub(rect.left)).unwrap_or(0);
        let height = u32::try_from(rect.bottom.saturating_sub(rect.top)).unwrap_or(0);
        let scale = f64::from(unsafe { GetDpiForWindow(hwnd) }.max(96)) / 96.0;
        if self.live_ink.publish_canvas_surface(width, height, scale) {
            println!(
                "native-input event=canvas-surface-updated width={width} height={height} scale={scale} owner=ui"
            );
        }
        if let Some(host) = &self.host {
            let mut origin = POINT::default();
            // SAFETY: UI-owned child and parent are live during this callback.
            let parent = unsafe { GetParent(hwnd) }.ok();
            if let Some(parent) = parent {
                let _ = unsafe {
                    MapWindowPoints(Some(hwnd), Some(parent), std::slice::from_mut(&mut origin))
                };
            }
            host.geometry(Geometry {
                origin: [origin.x, origin.y],
                visible: parent.is_some() && unsafe { IsWindowVisible(hwnd) }.as_bool(),
                width,
                height,
                scale,
                epoch: self.live_ink.canvas_viewport_snapshot().geometry_epoch,
            });
        }
    }

    fn render(&mut self, hwnd: HWND) {
        self.live_ink.begin_redraw();
        if let Some(host) = &self.host {
            host.wake();
        }
        self.poll_close(hwnd);
    }

    fn begin_close(&mut self, hwnd: HWND) {
        if let Some(host) = self.host.as_ref() {
            if host.has_started() && host.finished() {
                self.live_ink.publish_close_status(CloseStatus::Failed {
                    project_saved: false,
                    project_path: String::new(),
                });
            } else {
                host.close();
            }
        } else {
            self.live_ink.publish_close_status(CloseStatus::Ready);
        }
        // A UI timer observes thread completion without joining a live worker.
        unsafe { SetTimer(Some(hwnd), CLOSE_TIMER, 50, None) };
        self.poll_close(hwnd);
    }

    fn process_save_as(&mut self) {
        if let Some(host) = &self.host {
            host.save_as();
        } else {
            self.live_ink.take_save_as();
            self.live_ink.finish_save_as();
            self.live_ink
                .publish_activation_notice("캔버스가 아직 준비되지 않았습니다".into());
        }
    }

    fn poll_close(&mut self, hwnd: HWND) {
        if self.reopening && !self.live_ink.is_closing() {
            self.reopening = false;
            return;
        }
        match self.live_ink.close_status() {
            CloseStatus::Ready => {
                if let Ok(parent) = unsafe { GetParent(hwnd) } {
                    let _ = unsafe { PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
            }
            CloseStatus::Failed { .. } => {
                crate::updates::cancel_restart();
            }
            _ => {}
        }
    }

    fn observe_input(&mut self, message: &MSG, controls: Option<PenControls>) -> bool {
        match message.message {
            WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED => {
                self.pen.observe(message, controls)
            }
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_CAPTURECHANGED => {
                self.mouse.observe(message)
            }
            _ => false,
        }
    }

    fn cancel_touch(&mut self, timestamp_ms: u32) -> bool {
        self.touch_pointer = None;
        let was_dragging = self.viewport.touch_drag();
        if was_dragging {
            self.viewport.drag = None;
        }
        self.touch.cancel(timestamp_ms) || was_dragging
    }

    fn clear_pen_hover(&mut self) {
        self.pen_over_canvas = None;
        self.palm.pen_near.set(self.pen_contact.is_some());
        self.live_ink.set_brush_hover(None);
    }

    fn observe_pen_surface(&mut self, hwnd: HWND, msg: &MSG, controls: Option<PenControls>) {
        let pointer = pointer_id(msg.wParam);
        let matches_contact = self.pen_contact == Some(pointer);
        if msg.message == WM_POINTERCAPTURECHANGED {
            if matches_contact {
                self.pen_contact = None;
                self.clear_pen_hover();
            }
            return;
        }
        let contact = msg.message == WM_POINTERDOWN && controls.is_none_or(|p| !p.cancelled)
            || msg.message != WM_POINTERUP
                && controls.is_some_and(|p| p.contact && p.in_range && !p.cancelled);
        if contact {
            self.pen_contact = Some(pointer);
        } else if matches_contact {
            self.pen_contact = None;
        }
        if msg.message == WM_POINTERLEAVE {
            self.clear_pen_hover();
            return;
        }
        let mut over_canvas = None;
        if let Some(pen) = controls.filter(|p| p.in_range && !p.cancelled) {
            let mut client = pen.screen_px;
            let viewport = self.live_ink.canvas_viewport_snapshot();
            // SAFETY: this child HWND and the writable point are owned by this dispatch.
            if unsafe { ScreenToClient(hwnd, &raw mut client) }.as_bool()
                && u32::try_from(client.x).is_ok_and(|x| x < viewport.width_px)
                && u32::try_from(client.y).is_ok_and(|y| y < viewport.height_px)
            {
                over_canvas = Some((pen.shortcut, [client.x, client.y]));
            }
        }
        if let Some((shortcut, point)) = over_canvas {
            self.pen_over_canvas = Some(pointer);
            self.live_ink.set_brush_hover(
                (shortcut == PenShortcut::None && !space_is_down() && !alt_is_down())
                    .then_some(point),
            );
        } else {
            self.clear_pen_hover();
        }
        let pen_near = self.pen_contact.is_some() || self.pen_over_canvas.is_some();
        self.palm.pen_near.set(pen_near);
        if pen_near && self.cancel_touch(msg.time) {
            self.live_ink.request_redraw();
        }
    }

    fn observe_touch(&mut self, hwnd: HWND, message: &MSG) -> bool {
        let pointer = pointer_id(message.wParam);
        if message.message == WM_POINTERDOWN {
            if self.touch_pointer.is_some() {
                return true;
            }
            if !self
                .live_ink
                .canvas_input_mode()
                .allows_touch_begin(self.pen_contact.is_some(), None)
                || self.pen.active_pointer.is_some()
                || self.mouse.active.is_some()
                || self.viewport.drag.is_some()
            {
                return true;
            }
            self.touch_pointer = Some(pointer);
        } else if self.touch_pointer != Some(pointer) {
            return true;
        }

        if self.live_ink.canvas_input_mode() == nyatidraw_input::CanvasInputMode::Pen
            || self.pen_contact.is_some()
            || self.pen.active_pointer.is_some()
        {
            let _ = self.cancel_touch(message.time);
            return true;
        }

        let mut info = POINTER_INFO::default();
        // SAFETY: this message supplies a live pointer id and writable metadata.
        if unsafe { GetPointerInfo(pointer, &raw mut info) }.is_err() {
            let _ = self.cancel_touch(message.time);
            return true;
        }
        let cancelled = info.pointerFlags.contains(POINTER_FLAG_CANCELED);
        let mut client = info.ptPixelLocation;
        // SAFETY: `client` is owned writable storage and `hwnd` is this canvas.
        if !unsafe { ScreenToClient(hwnd, &raw mut client) }.as_bool() {
            let _ = self.cancel_touch(message.time);
            return true;
        }
        let point = [client.x, client.y];
        if cancelled
            || (message.message != WM_POINTERUP
                && !info.pointerFlags.contains(POINTER_FLAG_INCONTACT))
            || matches!(message.message, WM_POINTERCAPTURECHANGED | WM_POINTERLEAVE)
        {
            let _ = self.cancel_touch(message.time);
            return true;
        }
        if self
            .viewport
            .observe_touch(hwnd, message.message, pointer, point)
        {
            if message.message == WM_POINTERUP {
                self.touch_pointer = None;
            }
            return true;
        }
        let kind = match message.message {
            WM_POINTERDOWN => nyatidraw_input_platform::WindowsMouseMessage::Down,
            WM_POINTERUPDATE => nyatidraw_input_platform::WindowsMouseMessage::Move,
            WM_POINTERUP => nyatidraw_input_platform::WindowsMouseMessage::Up,
            _ => return true,
        };
        let event = nyatidraw_input_platform::WindowsMouseEvent {
            message: kind,
            timestamp_ms: info.dwTime,
            position_client_px: nyatidraw_input::Point {
                x: f64::from(point[0]),
                y: f64::from(point[1]),
            },
        };
        let _ = self.touch.admit(event);
        if message.message == WM_POINTERUP {
            self.touch_pointer = None;
        }
        true
    }

    fn observe_viewport(
        &mut self,
        hwnd: HWND,
        message: &MSG,
        controls: Option<PenControls>,
    ) -> bool {
        self.viewport.observe(hwnd, message, controls)
    }

    fn reopen_after_close_failure(&mut self) {
        if let Some(host) = &self.host {
            if host.finished() {
                self.live_ink.publish_activation_notice(
                    "렌더러가 종료되었습니다. 앱을 종료한 뒤 프로젝트를 다시 열어주세요".into(),
                );
                return;
            }
            self.reopening = true;
            host.reopen();
        }
    }
}

// Keep capture transitions visibly after the final state access in this dispatcher.
#[allow(clippy::too_many_lines)]
unsafe extern "system" fn canvas_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: WM_NCCREATE lParam is a readable CREATESTRUCTW supplied by
        // CreateWindowExW for this call.
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        // SAFETY: the creator's stack Option lives for CreateWindowExW. Only
        // NCCREATE takes it; NCDESTROY exclusively reclaims the resulting box.
        let transfer = unsafe {
            &mut *create
                .lpCreateParams
                .cast::<Option<Box<CanvasWindowState>>>()
        };
        let Some(state) = transfer.take() else {
            return LRESULT(0);
        };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize) };
        return LRESULT(1);
    }

    if message == WM_NCDESTROY {
        // SAFETY: read and clear the unique Box pointer installed during
        // WM_NCCREATE before any default teardown can trigger more dispatch.
        let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut CanvasWindowState;
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        if !pointer.is_null() {
            // SAFETY: WM_NCDESTROY reclaims the HWND-owned allocation once.
            let state = unsafe { Box::from_raw(pointer) };
            state.live_ink.invalidate_canvas_viewport();
            // Parent close and destruction both retire the surface first.
            debug_assert!(state.host.as_ref().is_none_or(RenderHost::surface_retired));
            println!("desktop-render event=canvas-hwnd-destroyed surface-retired=true");
        }
        // SAFETY: default final non-client destruction processing.
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }

    // SAFETY: the pointer was installed at WM_NCCREATE and remains owned by
    // this HWND until WM_NCDESTROY.
    if matches!(
        message,
        WM_NAYATI_CLOSE | WM_NAYATI_CANCEL_INPUT | WM_KILLFOCUS
    ) {
        // Keep the last frame visible behind the close dialog. Release only
        // our capture, before borrowing state because the API can reenter.
        if unsafe { GetCapture() } == hwnd {
            let _ = unsafe { ReleaseCapture() };
        }
    }
    let state = unsafe { canvas_state(hwnd) };
    if let Some(state) = state {
        if let Some(result) =
            state
                .palm
                .filter(palm_rejection::TouchTarget::Canvas, message, wparam)
        {
            return result;
        }
        match message {
            windows::Win32::UI::WindowsAndMessaging::WM_NCHITTEST if state.dock_drag => {
                // HTTRANSPARENT lets GPUI receive the drop through the drawing surface.
                return LRESULT(-1);
            }
            WM_NAYATI_CANCEL_INPUT | WM_KILLFOCUS => {
                state.live_ink.invalidate_picker();
                let timestamp = current_message(hwnd, message, wparam, lparam).time;
                state.viewport.drag = None;
                state.mouse.capture_lost(timestamp);
                state.cancel_touch(timestamp);
                state.pen.cancel_active(timestamp);
                // A focus move to our own chrome does not end pen proximity.
                let next = HWND(wparam.0 as *mut c_void);
                if message == WM_NAYATI_CANCEL_INPUT
                    || next.0.is_null()
                    || unsafe { GetAncestor(next, GA_ROOT) != GetAncestor(hwnd, GA_ROOT) }
                {
                    state.pen_contact = None;
                    state.clear_pen_hover();
                }
                state.live_ink.request_redraw();
                return LRESULT(0);
            }
            WM_NAYATI_CLOSE => {
                let timestamp = current_message(hwnd, message, wparam, lparam).time;
                state.viewport.drag = None;
                state.mouse.capture_lost(timestamp);
                state.cancel_touch(timestamp);
                state.pen.cancel_active(timestamp);
                state.pen_contact = None;
                state.clear_pen_hover();
                state.begin_close(hwnd);
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == CLOSE_TIMER => {
                if state.mouse.precision.is_some()
                    && state
                        .mouse
                        .flush_raw_path(current_message(hwnd, message, wparam, lparam).time, false)
                {
                    state.live_ink.request_redraw();
                }
                state.poll_close(hwnd);
                return LRESULT(0);
            }
            WM_NAYATI_REOPEN => {
                state.reopen_after_close_failure();
                return LRESULT(0);
            }
            WM_SIZE => {
                state.resize(hwnd);
                state.render(hwnd);
                return LRESULT(0);
            }
            WM_NAYATI_REDRAW => {
                // Ink is presented by the render actor, not by GDI. An occluded
                // DirectComposition child may not receive WM_PAINT for this wake.
                state.render(hwnd);
                return LRESULT(0);
            }
            WM_NAYATI_SAVE_AS => {
                state.process_save_as();
                state.render(hwnd);
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                // SAFETY: `paint` is valid for the BeginPaint/EndPaint pair.
                unsafe { BeginPaint(hwnd, &raw mut paint) };
                state.render(hwnd);
                // SAFETY: balances the BeginPaint call above.
                let _ = unsafe { EndPaint(hwnd, &raw const paint) };
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_POINTERDOWN
            | WM_POINTERUPDATE
            | WM_POINTERUP
            | WM_POINTERCAPTURECHANGED
            | WM_POINTERENTER
            | WM_POINTERLEAVE
            | WM_LBUTTONDOWN
            | WM_MOUSEMOVE
            | WM_LBUTTONUP
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_KEYDOWN
            | WM_CAPTURECHANGED => {
                if state.overlay_hidden || state.live_ink.is_closing() {
                    return LRESULT(0);
                }
                let msg = current_message(hwnd, message, wparam, lparam);
                if matches!(
                    message,
                    WM_LBUTTONDOWN
                        | WM_LBUTTONUP
                        | WM_MBUTTONDOWN
                        | WM_MBUTTONUP
                        | WM_MOUSEMOVE
                        | WM_MOUSEWHEEL
                        | WM_MOUSEHWHEEL
                ) && (state.touch_pointer.is_some() || is_promoted_pointer_mouse())
                {
                    return LRESULT(0);
                }
                let mut controls = None;
                if matches!(
                    message,
                    WM_POINTERDOWN
                        | WM_POINTERUPDATE
                        | WM_POINTERUP
                        | WM_POINTERCAPTURECHANGED
                        | WM_POINTERENTER
                        | WM_POINTERLEAVE
                ) {
                    match pointer_type(wparam, state) {
                        Some(PT_TOUCH) => {
                            state.observe_touch(hwnd, &msg);
                            state.live_ink.request_redraw();
                            return LRESULT(0);
                        }
                        Some(PT_PEN) => {
                            controls = pen_controls(wparam);
                            state.observe_pen_surface(hwnd, &msg, controls);
                            if message == WM_POINTERENTER {
                                return LRESULT(0);
                            }
                        }
                        _ => return LRESULT(0),
                    }
                }
                let controls =
                    if matches!(message, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP) {
                        controls
                    } else {
                        None
                    };
                let capture_was_active =
                    state.viewport.mouse_capture() || state.mouse.active.is_some();
                if matches!(message, WM_POINTERDOWN | WM_POINTERUPDATE)
                    && controls.is_some_and(|controls| {
                        controls.shortcut == PenShortcut::Grab && !controls.cancelled
                    })
                {
                    state.pen.finish_active(msg.time);
                }
                let viewport_handled = state.observe_viewport(hwnd, &msg, controls);
                if viewport_handled {
                    if state.viewport.drag.is_some() && state.mouse.active.is_some() {
                        // Navigation taking over the same HWND capture does
                        // not generate capture loss; explicitly cancel paint.
                        state.mouse.capture_lost(msg.time);
                    }
                    state.live_ink.request_redraw();
                } else if state.observe_input(&msg, controls) {
                    // Admission already requests a wakeup. This is idempotent
                    // for capture/phase-only paths, without entering rendering
                    // from this input dispatch.
                    state.live_ink.request_redraw();
                }
                let capture_is_active =
                    state.viewport.mouse_capture() || state.mouse.active.is_some();
                // No state access after capture APIs: ReleaseCapture can
                // synchronously dispatch WM_CAPTURECHANGED to this procedure.
                if !capture_was_active && capture_is_active {
                    // SAFETY: this is the live canvas HWND whose navigation
                    // drag or decoded mouse Begin was admitted.
                    let _ = unsafe { SetCapture(hwnd) };
                } else if capture_was_active && !capture_is_active {
                    // SAFETY: only release this canvas's capture. End/Cancel
                    // took active before this call, so reentry cannot cancel
                    // a successfully closed stroke or manufacture an End.
                    if unsafe { GetCapture() } == hwnd {
                        let _ = unsafe { ReleaseCapture() };
                    }
                }
                if viewport_handled {
                    return LRESULT(0);
                }
            }
            _ => {}
        }
    }

    // SAFETY: unhandled messages use the platform default behavior.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

#[derive(Clone, Copy)]
struct ViewportDrag {
    last_client_px: [i32; 2],
    source: ViewportDragSource,
    rotation: Option<(nyatidraw_input::ViewportRotationDrag, f64)>,
}

#[derive(Clone, Copy, PartialEq)]
enum ViewportDragSource {
    MousePrimary,
    MouseMiddle,
    PenContact(u32),
    PenButton(u32),
    TouchContact(u32),
}

struct WindowsViewportInput {
    live_ink: LiveInkBridge,
    drag: Option<ViewportDrag>,
    zoom_wheel_remainder: i32,
    pan_remainder: [f64; 2],
}

impl WindowsViewportInput {
    const WHEEL_DELTA: i32 = 120;
    const WHEEL_PAN_LOGICAL: f64 = 64.0;
    const MK_CONTROL_MASK: usize = 0x0008;
    const MK_SHIFT_MASK: usize = 0x0004;

    fn new(live_ink: LiveInkBridge) -> Self {
        Self {
            live_ink,
            drag: None,
            zoom_wheel_remainder: 0,
            pan_remainder: [0.0; 2],
        }
    }

    fn mouse_capture(&self) -> bool {
        self.drag.is_some_and(|drag| {
            matches!(
                drag.source,
                ViewportDragSource::MousePrimary | ViewportDragSource::MouseMiddle
            )
        })
    }

    fn pen_drag(&self, pointer: u32) -> bool {
        self.drag.is_some_and(|drag| {
            matches!(drag.source, ViewportDragSource::PenContact(id) | ViewportDragSource::PenButton(id) if id == pointer)
        })
    }

    fn touch_drag(&self) -> bool {
        self.drag
            .is_some_and(|drag| matches!(drag.source, ViewportDragSource::TouchContact(_)))
    }

    fn begin_drag(&mut self, point: [i32; 2], source: ViewportDragSource, allow_rotation: bool) {
        let viewport = self.live_ink.canvas_viewport_snapshot();
        let rotation = if allow_rotation && space_is_down() && shift_is_down() && !alt_is_down() {
            nyatidraw_input::ViewportRotationDrag::new(
                f64::from(point[0]) / viewport.scale,
                viewport.rotation_radians,
            )
            .map(|drag| (drag, viewport.scale))
        } else {
            None
        };
        self.drag = Some(ViewportDrag {
            last_client_px: point,
            source,
            rotation,
        });
    }

    fn observe_touch(&mut self, hwnd: HWND, message: u32, pointer: u32, point: [i32; 2]) -> bool {
        if message == WM_POINTERDOWN
            && (space_is_down() || (self.live_ink.navigation_tool() && !alt_is_down()))
        {
            if self.drag.is_none() {
                self.begin_drag(point, ViewportDragSource::TouchContact(pointer), true);
            }
            return true;
        }
        if self
            .drag
            .is_some_and(|drag| drag.source == ViewportDragSource::TouchContact(pointer))
        {
            if matches!(message, WM_POINTERUPDATE | WM_POINTERUP) {
                self.move_drag(hwnd, point);
            }
            if message == WM_POINTERUP {
                self.drag = None;
            }
            return true;
        }
        false
    }

    fn observe_pen(&mut self, hwnd: HWND, message: &MSG, controls: Option<PenControls>) -> bool {
        let pointer = u32::try_from(message.wParam.0 & 0xffff).expect("pointer id is 16-bit");
        if matches!(message.message, WM_POINTERCAPTURECHANGED | WM_POINTERLEAVE) {
            if self.pen_drag(pointer) {
                self.drag = None;
            }
            return false;
        }
        if controls.is_some_and(|controls| controls.cancelled) {
            if self.pen_drag(pointer) {
                self.drag = None;
            }
            return false;
        }
        if message.message == WM_POINTERUP && self.pen_drag(pointer) {
            self.move_drag(hwnd, screen_message_point(hwnd, message.lParam));
            self.drag = None;
            return true;
        }
        if message.message == WM_POINTERUPDATE
            && self
                .drag
                .is_some_and(|drag| drag.source == ViewportDragSource::PenButton(pointer))
            && !controls.is_some_and(|controls| controls.shortcut == PenShortcut::Grab)
        {
            self.drag = None;
            return true;
        }
        if matches!(message.message, WM_POINTERDOWN | WM_POINTERUPDATE)
            && controls.is_some_and(|controls| controls.shortcut == PenShortcut::Grab)
        {
            if self.pen_drag(pointer) {
                self.move_drag(hwnd, screen_message_point(hwnd, message.lParam));
            } else if self.drag.is_none() {
                self.begin_drag(
                    screen_message_point(hwnd, message.lParam),
                    ViewportDragSource::PenButton(pointer),
                    false,
                );
            }
            return true;
        }
        if message.message == WM_POINTERDOWN
            && (space_is_down()
                || (self.live_ink.navigation_tool()
                    && !alt_is_down()
                    && !controls.is_some_and(|controls| controls.shortcut == PenShortcut::Picker)))
        {
            self.begin_drag(
                screen_message_point(hwnd, message.lParam),
                ViewportDragSource::PenContact(pointer),
                !controls.is_some_and(|controls| controls.shortcut == PenShortcut::Picker),
            );
            return true;
        }
        if message.message == WM_POINTERUPDATE && self.pen_drag(pointer) {
            self.move_drag(hwnd, screen_message_point(hwnd, message.lParam));
            return true;
        }
        false
    }

    /// Returns true when the message belongs to viewport navigation and must
    /// not reach the paint input path.
    #[allow(clippy::too_many_lines)]
    fn observe(&mut self, hwnd: HWND, message: &MSG, controls: Option<PenControls>) -> bool {
        match message.message {
            WM_KEYDOWN => {
                let rub = message.wParam.0 == 0x52
                    && !control_is_down()
                    && !shift_is_down()
                    && !alt_is_down()
                    && !platform_key_is_down();
                // Escape cancels only one stage; B and R cycle once per press.
                if (matches!(message.wParam.0, 0x1b | 0x42) || rub)
                    && message.lParam.0 & (1 << 30) != 0
                {
                    return true;
                }
                let command = match message.wParam.0 {
                    0x0d if self.live_ink.protocol_snapshot().0.edit.transform.is_some() => self
                        .live_ink
                        .protocol_snapshot()
                        .0
                        .edit
                        .transform
                        .map(|transform| {
                            nyatidraw_api::EditorCommand::Edit(
                                nyatidraw_api::EditCommand::FreeTransform(
                                    nyatidraw_api::TransformCommand::Commit {
                                        generation: transform.generation,
                                    },
                                ),
                            )
                        }),
                    0x41 if control_is_down() => Some(nyatidraw_api::EditorCommand::Edit(
                        nyatidraw_api::EditCommand::SelectAll,
                    )),
                    0x44 if control_is_down() => Some(nyatidraw_api::EditorCommand::Edit(
                        nyatidraw_api::EditCommand::ClearSelection,
                    )),
                    0x49 if control_is_down() && shift_is_down() => {
                        Some(nyatidraw_api::EditorCommand::Edit(
                            nyatidraw_api::EditCommand::InvertSelection,
                        ))
                    }
                    0x2E if !control_is_down() => Some(nyatidraw_api::EditorCommand::Edit(
                        nyatidraw_api::EditCommand::DeleteSelectedPixels,
                    )),
                    0x43 if control_is_down() => Some(nyatidraw_api::EditorCommand::Edit(
                        nyatidraw_api::EditCommand::CopySelection,
                    )),
                    0x58 if control_is_down() => Some(nyatidraw_api::EditorCommand::Edit(
                        nyatidraw_api::EditCommand::CutSelection,
                    )),
                    0x56 if control_is_down() => Some(nyatidraw_api::EditorCommand::Edit(
                        nyatidraw_api::EditCommand::PasteSelection,
                    )),
                    0xDB if !control_is_down() && !shift_is_down() => {
                        Some(nyatidraw_api::EditorCommand::Tool(
                            nyatidraw_api::ToolCommand::AdjustSizeSteps {
                                tool: self.live_ink.protocol_snapshot().0.drawing_tool,
                                steps: -1,
                            },
                        ))
                    }
                    0xDD if !control_is_down() && !shift_is_down() => {
                        Some(nyatidraw_api::EditorCommand::Tool(
                            nyatidraw_api::ToolCommand::AdjustSizeSteps {
                                tool: self.live_ink.protocol_snapshot().0.drawing_tool,
                                steps: 1,
                            },
                        ))
                    }
                    0x1b => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::CancelGesture,
                    )),
                    0x42 => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::CycleBrushFamily,
                    )),
                    0x52 if rub => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::CycleSmudgeFamily,
                    )),
                    0x47 => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::CycleSelectionFamily,
                    )),
                    0x45 => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::Select(nyatidraw_api::DrawingTool::Eraser),
                    )),
                    0x46 => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::CycleFillFamily,
                    )),
                    0x43 if !control_is_down() => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::Select(nyatidraw_api::DrawingTool::Eyedropper),
                    )),
                    0x58 => Some(nyatidraw_api::EditorCommand::Tool(
                        nyatidraw_api::ToolCommand::SwapColors,
                    )),
                    0x53 => Some(nyatidraw_api::EditorCommand::Project(
                        nyatidraw_api::ProjectCommand::Save,
                    )),
                    0x5a if shift_is_down() => Some(nyatidraw_api::EditorCommand::History(
                        nyatidraw_api::HistoryCommand::Redo,
                    )),
                    0x5a => Some(nyatidraw_api::EditorCommand::History(
                        nyatidraw_api::HistoryCommand::Undo,
                    )),
                    _ => None,
                };
                if let Some(command) = command {
                    let _ = self.live_ink.push_ui_editor_command(command);
                    true
                } else {
                    false
                }
            }
            WM_MBUTTONDOWN => {
                self.begin_drag(
                    client_point(message.lParam),
                    ViewportDragSource::MouseMiddle,
                    false,
                );
                true
            }
            WM_LBUTTONDOWN
                if space_is_down() || (self.live_ink.navigation_tool() && !alt_is_down()) =>
            {
                self.begin_drag(
                    client_point(message.lParam),
                    ViewportDragSource::MousePrimary,
                    true,
                );
                true
            }
            WM_POINTERDOWN
            | WM_POINTERUPDATE
            | WM_POINTERUP
            | WM_POINTERCAPTURECHANGED
            | WM_POINTERLEAVE => self.observe_pen(hwnd, message, controls),
            WM_MOUSEMOVE => {
                if !self.mouse_capture() {
                    return false;
                }
                self.move_drag(hwnd, client_point(message.lParam));
                true
            }
            WM_MBUTTONUP
                if self
                    .drag
                    .is_some_and(|drag| drag.source == ViewportDragSource::MouseMiddle) =>
            {
                self.move_drag(hwnd, client_point(message.lParam));
                self.drag = None;
                true
            }
            WM_LBUTTONUP
                if self
                    .drag
                    .is_some_and(|drag| drag.source == ViewportDragSource::MousePrimary) =>
            {
                self.move_drag(hwnd, client_point(message.lParam));
                self.drag = None;
                true
            }
            WM_CAPTURECHANGED => {
                if self.mouse_capture() {
                    self.drag = None;
                }
                // Paint owns an independent active phase and must receive
                // capture loss even when navigation had no active drag.
                false
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = wheel_delta(message.wParam);
                let flags = message.wParam.0 & 0xffff;
                if flags & Self::MK_CONTROL_MASK != 0 {
                    self.zoom_wheel_remainder = self.zoom_wheel_remainder.saturating_add(delta);
                    let steps = self.zoom_wheel_remainder / Self::WHEEL_DELTA;
                    self.zoom_wheel_remainder %= Self::WHEEL_DELTA;
                    if steps != 0 {
                        let screen = client_point(message.lParam);
                        let mut focus = POINT {
                            x: screen[0],
                            y: screen[1],
                        };
                        // SAFETY: `hwnd` is the live child handling this wheel
                        // message and `focus` is a valid mutable screen point.
                        let _ = unsafe { ScreenToClient(hwnd, &raw mut focus) };
                        let scale = f64::from(
                            // SAFETY: the live child owns this dispatch.
                            unsafe { GetDpiForWindow(hwnd) }.max(96),
                        ) / 96.0;
                        self.command(nyatidraw_api::ViewportCommand::ZoomAt {
                            steps: i8::try_from(
                                steps.clamp(i32::from(i8::MIN), i32::from(i8::MAX)),
                            )
                            .expect("clamped wheel steps fit i8"),
                            logical_x: saturating_i32(f64::from(focus.x) / scale),
                            logical_y: saturating_i32(f64::from(focus.y) / scale),
                        });
                    }
                } else {
                    let distance =
                        f64::from(delta) / f64::from(Self::WHEEL_DELTA) * Self::WHEEL_PAN_LOGICAL;
                    if message.message == WM_MOUSEHWHEEL || flags & Self::MK_SHIFT_MASK != 0 {
                        self.pan(-distance, 0.0);
                    } else {
                        self.pan(0.0, distance);
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn pan(&mut self, delta_x: f64, delta_y: f64) {
        // Keep sub-logical-pixel movement at fractional DPI instead of rounding
        // every native event (which loses slow drags and high-resolution wheels).
        let x = self.pan_remainder[0] + delta_x;
        let y = self.pan_remainder[1] + delta_y;
        let logical_x = saturating_i32(x.trunc());
        let logical_y = saturating_i32(y.trunc());
        self.pan_remainder = [x - f64::from(logical_x), y - f64::from(logical_y)];
        if logical_x != 0 || logical_y != 0 {
            self.command(nyatidraw_api::ViewportCommand::PanBy {
                logical_x,
                logical_y,
            });
        }
    }

    fn move_drag(&mut self, hwnd: HWND, point: [i32; 2]) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let delta = [
            point[0].saturating_sub(drag.last_client_px[0]),
            point[1].saturating_sub(drag.last_client_px[1]),
        ];
        drag.last_client_px = point;
        if delta == [0, 0] {
            return;
        }
        if let Some((rotation, scale)) = drag.rotation {
            if let Some(angle) = rotation.millidegrees_at(f64::from(point[0]) / scale) {
                self.command(nyatidraw_api::ViewportCommand::SetRotationMillidegrees(
                    angle,
                ));
            }
            return;
        }
        let scale = f64::from(
            // SAFETY: this is the live child handling the message.
            unsafe { GetDpiForWindow(hwnd) }.max(96),
        ) / 96.0;
        self.pan(f64::from(delta[0]) / scale, f64::from(delta[1]) / scale);
    }

    fn command(&mut self, command: nyatidraw_api::ViewportCommand) {
        if self.live_ink.push_native_viewport(command).is_err() {
            self.drag = None;
            self.pan_remainder = [0.0; 2];
            self.zoom_wheel_remainder = 0;
            self.live_ink.publish_activation_notice(
                "화면 이동 입력을 처리하지 못해 이동을 중단했습니다. 다시 드래그해주세요.".into(),
            );
        }
    }
}

fn space_is_down() -> bool {
    // SAFETY: GetKeyState reads thread input state and has no pointer contract.
    unsafe { GetKeyState(i32::from(VK_SPACE.0)) < 0 }
}

fn shift_is_down() -> bool {
    // SAFETY: GetKeyState reads thread input state and has no pointer contract.
    unsafe { GetKeyState(0x10) < 0 }
}

fn control_is_down() -> bool {
    // SAFETY: querying process-independent virtual-key state has no pointers.
    unsafe { GetKeyState(0x11) < 0 }
}

fn platform_key_is_down() -> bool {
    // SAFETY: GetKeyState only queries thread input state.
    unsafe { GetKeyState(i32::from(VK_LWIN.0)) < 0 || GetKeyState(i32::from(VK_RWIN.0)) < 0 }
}

fn alt_is_down() -> bool {
    // Read current native thread state, not a latched DOM modifier: Alt release
    // outside the canvas/window cannot leave the temporary picker enabled.
    unsafe { GetKeyState(0x12) < 0 }
}

#[derive(Clone, Copy)]
struct PenControls {
    shortcut: PenShortcut,
    contact: bool,
    in_range: bool,
    screen_px: POINT,
    cancelled: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum PenShortcut {
    None,
    Grab,
    Picker,
}

fn pen_controls(wparam: WPARAM) -> Option<PenControls> {
    let pointer = u32::try_from(wparam.0 & 0xffff).ok()?;
    let mut pen = POINTER_PEN_INFO::default();
    // SAFETY: Windows fills one owned record for the current pointer message.
    unsafe { GetPointerPenInfo(pointer, &raw mut pen) }.ok()?;
    let flags = pen.pointerInfo.pointerFlags;
    Some(PenControls {
        shortcut: if flags.contains(POINTER_FLAG_THIRDBUTTON) {
            PenShortcut::Grab
        } else if flags.contains(POINTER_FLAG_SECONDBUTTON) || pen.penFlags & PEN_FLAG_BARREL != 0 {
            PenShortcut::Picker
        } else {
            PenShortcut::None
        },
        contact: flags.contains(POINTER_FLAG_INCONTACT),
        in_range: flags.contains(POINTER_FLAG_INRANGE),
        screen_px: pen.pointerInfo.ptPixelLocation,
        cancelled: flags.contains(POINTER_FLAG_CANCELED),
    })
}

fn pointer_id(wparam: WPARAM) -> u32 {
    u32::try_from(wparam.0 & 0xffff).expect("pointer id is 16-bit")
}

fn pointer_type(wparam: WPARAM, state: &CanvasWindowState) -> Option<POINTER_INPUT_TYPE> {
    let pointer = pointer_id(wparam);
    let mut kind = POINTER_INPUT_TYPE::default();
    // SAFETY: Windows writes the pointer type into owned stack storage.
    if unsafe { GetPointerType(pointer, &raw mut kind) }.is_ok() {
        Some(kind)
    } else if state.touch_pointer == Some(pointer) {
        Some(PT_TOUCH)
    } else if state.pen.active_pointer == Some(pointer)
        || state.pen_contact == Some(pointer)
        || state.pen_over_canvas == Some(pointer)
    {
        Some(PT_PEN)
    } else {
        None
    }
}

fn is_promoted_pointer_mouse() -> bool {
    // Windows marks pen/touch compatibility mouse messages in the extra info.
    // Keep those messages out of both viewport navigation and mouse drawing.
    let extra = unsafe { GetMessageExtraInfo() }.0.cast_unsigned();
    extra & 0xffff_ff00 == 0xff51_5700
}

fn screen_message_point(hwnd: HWND, lparam: LPARAM) -> [i32; 2] {
    let packed = client_point(lparam);
    let mut point = POINT {
        x: packed[0],
        y: packed[1],
    };
    // SAFETY: point is a valid screen-coordinate buffer for the live child.
    let _ = unsafe { ScreenToClient(hwnd, &raw mut point) };
    [point.x, point.y]
}

fn client_point(lparam: LPARAM) -> [i32; 2] {
    let packed = lparam.0.cast_unsigned();
    [
        i32::from(u16::try_from(packed & 0xffff).unwrap().cast_signed()),
        i32::from(
            u16::try_from((packed >> 16) & 0xffff)
                .unwrap()
                .cast_signed(),
        ),
    ]
}

fn wheel_delta(wparam: WPARAM) -> i32 {
    let word = u16::try_from((wparam.0 >> 16) & 0xffff).unwrap();
    i32::from(word.cast_signed())
}

unsafe fn canvas_state(hwnd: HWND) -> Option<&'static mut CanvasWindowState> {
    // SAFETY: reading this HWND's user-data slot is valid during dispatch.
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut CanvasWindowState;
    // SAFETY: the pointer, when non-null, refers to the Box owned by this HWND.
    unsafe { pointer.as_mut() }
}

fn observe_raw_mouse(
    context: usize,
    packet: Option<nyatidraw_input_platform::WindowsRawMousePacket>,
) {
    let hwnd = HWND(context as *mut c_void);
    let mut origin = POINT::default();
    // SAFETY: the observer is removed by the HWND-owned state on this UI
    // thread before destruction. These read-only queries do not pump messages.
    let foreground = unsafe { GetForegroundWindow() == GetAncestor(hwnd, GA_ROOT) };
    let capture = unsafe { GetCapture() };
    let origin_valid = unsafe { ClientToScreen(hwnd, &raw mut origin) }.as_bool();
    let timestamp_ms = packet.map_or_else(
        || unsafe { GetMessageTime() }.cast_unsigned(),
        |packet| packet.timestamp_ms,
    );
    let release_capture = {
        // SAFETY: the callback is confined to the canvas's owning UI thread.
        let Some(state) = (unsafe { canvas_state(hwnd) }) else {
            return;
        };
        let mouse_was_active = state.mouse.active.is_some();
        if packet.is_none() && state.mouse.precision.is_some() {
            eprintln!(
                "desktop-input event=raw-mouse-decode-failed action=cancel-active-raw-stroke"
            );
        }
        let blocked = state.overlay_hidden
            || !foreground
            || !origin_valid
            || state.live_ink.is_closing()
            || state.touch_pointer.is_some()
            || state.pen_contact.is_some()
            || state.pen.active_pointer.is_some()
            || state.viewport.drag.is_some()
            || (state.mouse.active.is_some() && capture != hwnd);
        let admitted = if blocked || packet.is_none() {
            state.mouse.raw_start.reset();
            state.mouse.precision.is_some() && state.mouse.cancel(timestamp_ms)
        } else if let Some(packet) = packet {
            state.mouse.observe_raw(
                packet,
                nyatidraw_input::Point {
                    x: packet.position_screen_px.x - f64::from(origin.x),
                    y: packet.position_screen_px.y - f64::from(origin.y),
                },
            )
        } else {
            false
        };
        if admitted {
            state.live_ink.request_redraw();
        }
        mouse_was_active
            && capture == hwnd
            && state.mouse.active.is_none()
            && !state.viewport.mouse_capture()
    };
    if release_capture {
        // SAFETY: no CanvasWindowState borrow survives synchronous capture-loss
        // reentry; only this canvas's formerly admitted mouse capture is released.
        let _ = unsafe { ReleaseCapture() };
    }
}

fn current_message(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> MSG {
    // SAFETY: both functions read metadata for the message currently being
    // dispatched on this thread.
    let packed = unsafe { GetMessagePos() };
    let time = u32::from_ne_bytes(unsafe { GetMessageTime() }.to_ne_bytes());
    MSG {
        hwnd,
        message,
        wParam: wparam,
        lParam: lparam,
        time,
        pt: POINT {
            x: i32::from(
                u16::try_from(packed & 0xffff)
                    .expect("masked coordinate fits u16")
                    .cast_signed(),
            ),
            y: i32::from(
                u16::try_from(packed >> 16)
                    .expect("shifted coordinate fits u16")
                    .cast_signed(),
            ),
        },
    }
}

pub(crate) struct CanvasSurfaceRenderer {
    _instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    // Drop the surface before releasing its composition target and COM apartment.
    composition: composition_surface::CompositionSurface,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) config: wgpu::SurfaceConfiguration,
    presenter: TexturePresenter,
    picker: Option<picker_overlay::PickerOverlay>,
    origin: [i32; 2],
    pub(crate) canvas: SharedGpuCanvas,
    pub(crate) scale: f64,
    geometry_epoch: u64,
    live_ink: LiveInkBridge,
    configured: bool,
    first_presented: bool,
    last_presented: Option<wgpu::Texture>,
    mask_present_trace: present_trace::MaskPresentTrace,
}

impl Drop for CanvasSurfaceRenderer {
    fn drop(&mut self) {
        crate::performance::flush("canvas");
    }
}

impl CanvasSurfaceRenderer {
    pub(crate) fn begin_close(&mut self) {
        self.canvas
            .begin_close(self.config.width, self.config.height, self.scale);
    }

    pub(crate) fn new(hwnd: HWND, live_ink: LiveInkBridge) -> Result<Self, String> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..Default::default()
        });
        // SAFETY: the parent destroys this HWND only after the render actor retires.
        let parent = unsafe { GetParent(hwnd) }
            .map_err(|error| format!("find canvas composition parent: {error}"))?;
        let composition = composition_surface::CompositionSurface::new(parent)?;
        let surface = composition.create_surface(&instance)?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::None,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .map_err(|error| format!("request WGPU adapter: {error}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("nayati-desktop-canvas-device"),
            ..Default::default()
        }))
        .map_err(|error| format!("request WGPU device: {error}"))?;
        let capabilities = surface.get_capabilities(&adapter);
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| capabilities.formats.first().copied())
            .ok_or("WGPU surface exposes no texture format")?;
        let info = adapter.get_info();
        let present_mode = if capabilities
            .present_modes
            .contains(&wgpu::PresentMode::Mailbox)
        {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::AutoVsync
        };
        let alpha_mode = capabilities
            .alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Opaque);
        let mut config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: 1,
            height: 1,
            present_mode,
            alpha_mode,
            view_formats: Vec::new(),
            desired_maximum_frame_latency: 2,
        };
        let presenter = TexturePresenter::new(&device, format);
        let mut canvas = SharedGpuCanvas::new(live_ink.clone());
        canvas.resume(&adapter, &device, &queue);
        let mask_present_trace = present_trace::MaskPresentTrace::new(
            &device,
            canvas.mask_render_trace_authorized(),
            &capabilities,
            &mut config,
        );
        println!(
            "desktop-canvas event=gpu-ready backend={:?} adapter={:?} vendor={} device={} driver={:?} driver_info={:?} format={format:?} present={present_mode:?}",
            info.backend, info.name, info.vendor, info.device, info.driver, info.driver_info,
        );
        Ok(Self {
            _instance: instance,
            surface,
            composition,
            device,
            queue,
            config,
            presenter,
            picker: None,
            origin: [0; 2],
            canvas,
            scale: 1.0,
            geometry_epoch: 0,
            live_ink,
            configured: false,
            first_presented: false,
            last_presented: None,
            mask_present_trace,
        })
    }

    pub(crate) fn resize_geometry(&mut self, geometry: Geometry) {
        if let Err(error) = self.try_resize_geometry(geometry) {
            self.configured = false;
            self.live_ink.publish_workspace_error(error);
        }
    }

    fn configure_surface(&self) -> Result<(), String> {
        self.surface.configure(&self.device, &self.config);
        self.composition.commit()
    }

    fn try_resize_geometry(&mut self, geometry: Geometry) -> Result<(), String> {
        self.origin = geometry.origin;
        let composition_changed = self.composition.geometry(geometry)?;
        if !geometry.visible || geometry.width == 0 || geometry.height == 0 {
            self.composition.commit()?;
            self.configured = false;
            return Ok(());
        }
        let Geometry {
            width,
            height,
            scale,
            epoch,
            ..
        } = geometry;
        if self.configured && self.geometry_epoch == epoch {
            if composition_changed {
                self.composition.commit()?;
            }
            return Ok(());
        }
        if self.config.width != width
            || self.config.height != height
            || self.scale.to_bits() != scale.to_bits()
        {
            self.clear_retained_frame();
        }
        self.geometry_epoch = epoch;
        self.canvas.set_geometry_epoch(epoch);
        self.config.width = width;
        self.config.height = height;
        self.scale = scale;
        self.configure_surface()?;
        self.configured = true;
        Ok(())
    }

    pub(crate) fn save_as(&mut self, path: crate::outlink::Transfer) -> Result<(), String> {
        self.mask_present_trace.stop();
        self.canvas.save_as(
            &self.device,
            &self.queue,
            path,
            [self.config.width, self.config.height],
            self.scale,
        )
    }

    pub(crate) fn render(&mut self) -> Result<(), String> {
        use crate::performance::{FrameMark, Span, Stage, frame_mark};
        frame_mark(FrameMark::Render);
        self.canvas.poll_save_as(&self.device, &self.queue);
        if !self.configured {
            if self.config.width >= 16 && self.config.height >= 16 {
                self.canvas.apply_hidden_commands(
                    self.config.width,
                    self.config.height,
                    self.scale,
                );
            }
            return Ok(());
        }
        // CreateWindowExW briefly exposes the child at 1x1 before the DOM
        // observer publishes its real rectangle. Do not let that bootstrap
        // size initialize a permanently invalid (< 1%) fitted viewport.
        if self.config.width < 16 || self.config.height < 16 {
            return Ok(());
        }
        let _frame_timing = Span::new(Stage::Frame);
        frame_mark(FrameMark::SceneBegin);
        let display = self
            .canvas
            .render(self.config.width, self.config.height, self.scale);
        frame_mark(FrameMark::SceneEnd);
        let Some(display) = display else {
            return Ok(());
        };
        if self.live_ink.canvas_viewport_snapshot().geometry_epoch != self.geometry_epoch {
            return Ok(());
        }

        let acquire_timing = Span::new(Stage::SurfaceAcquire);
        frame_mark(FrameMark::AcquireBegin);
        let acquired = self.surface.get_current_texture();
        frame_mark(FrameMark::AcquireEnd);
        let frame = match acquired {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                self.configure_surface()?;
                return Ok(());
            }
            Err(wgpu::SurfaceError::Timeout | wgpu::SurfaceError::Other) => return Ok(()),
            Err(wgpu::SurfaceError::OutOfMemory) => {
                return Err("WGPU surface is out of memory".to_owned());
            }
        };
        drop(acquire_timing);
        self.present_display(frame, &display);
        Ok(())
    }

    fn present_display(
        &mut self,
        frame: wgpu::SurfaceTexture,
        display: &crate::native_canvas::RenderedCanvas,
    ) {
        use crate::performance::{FrameMark, Span, Stage, frame_mark};
        let present_timing = Span::new(Stage::SurfacePresent);
        frame_mark(FrameMark::PresentBegin);
        let target = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let picker = if let Some(snapshot) = self.live_ink.picker_snapshot() {
            let overlay = self.picker.get_or_insert_with(|| {
                picker_overlay::PickerOverlay::new(&self.device, &self.presenter)
            });
            overlay.update(
                &self.queue,
                snapshot,
                self.origin,
                self.scale,
                [self.config.width, self.config.height],
            );
            Some(&*overlay)
        } else {
            None
        };
        let brush_cursor = if picker.is_none() {
            display.viewport.and_then(|view| {
                let ([x, y], diameter) = self.live_ink.brush_hover()?;
                let radius = (diameter * view.zoom * self.scale * 0.5).max(self.scale);
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let cursor = [
                    x as f32 + 0.5,
                    y as f32 + 0.5,
                    radius as f32,
                    self.scale as f32,
                ];
                Some(cursor)
            })
        } else {
            None
        };
        self.presenter.set_brush_cursor(&self.queue, brush_cursor);
        self.presenter
            .present(&self.device, &self.queue, &display.texture, &target, picker);
        self.trace_present(&frame, display);
        frame.present();
        self.mask_present_trace
            .after_present(&self.device, &self.live_ink);
        // Retain only a GPU handle, never a CPU readback or durable copy. The
        // close overlay can expose the surface after ActiveCanvas is drained.
        self.last_presented = Some(display.texture.clone());
        frame_mark(FrameMark::PresentEnd);
        drop(present_timing);
        // Admission changes only after this frame was submitted for present.
        // This is not first-visible-pixel proof. A concurrent geometry change
        // still invalidates this publication under the viewport mailbox lock.
        if let Some(viewport) = display.viewport {
            let _ = self.live_ink.publish_renderer_view(
                viewport.pan,
                viewport.zoom,
                viewport.rotation_radians,
                viewport.mirrored_horizontal,
                display.geometry_epoch,
            );
        }
        crate::performance::presented();
        if let Some(timing) = display.history_timing {
            timing.presented();
        }
        if !self.first_presented {
            self.first_presented = true;
            println!(
                "desktop-shell event=first-native-wgpu-present elapsed_ms={} width={} height={}",
                elapsed_since_launch(),
                self.config.width,
                self.config.height,
            );
        }
    }

    pub(crate) fn clear_retained_frame(&mut self) {
        self.last_presented = None;
    }

    fn trace_present(
        &mut self,
        frame: &wgpu::SurfaceTexture,
        display: &crate::native_canvas::RenderedCanvas,
    ) {
        self.mask_present_trace.sample(
            &self.device,
            &self.queue,
            &frame.texture,
            &self.config,
            present_trace::FrameContext {
                viewport: display.viewport,
                page_size: self.canvas.mask_render_trace_page_size(),
                geometry_epoch: display.geometry_epoch,
            },
        );
    }

    /// Refreshes exposed surface pixels while the close worker owns artwork.
    /// This does not render the document, admit input, publish a viewport or
    /// report an artwork/latency measurement. The actor calls it only on wakes.
    pub(crate) fn present_retained_frame(&mut self) -> Result<(), String> {
        if !self.configured {
            return Ok(());
        }
        let Some(texture) = self.last_presented.as_ref() else {
            return Ok(());
        };
        // One bounded retry handles surface invalidation caused by native
        // window-region changes without scheduling a continuous redraw loop.
        let acquired = match self.surface.get_current_texture() {
            Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                self.configure_surface()?;
                self.surface.get_current_texture()
            }
            result => result,
        };
        let frame = match acquired {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::OutOfMemory) => {
                return Err("WGPU surface is out of memory".into());
            }
            Err(_) => return Ok(()),
        };
        let target = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.presenter.set_brush_cursor(&self.queue, None);
        self.presenter
            .present(&self.device, &self.queue, texture, &target, None);
        self.mask_present_trace.sample_retained(
            &self.device,
            &self.queue,
            &frame.texture,
            &self.config,
        );
        frame.present();
        self.mask_present_trace
            .after_present(&self.device, &self.live_ink);
        Ok(())
    }
}

struct TexturePresenter {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
    brush_cursor: wgpu::Buffer,
    last_brush_cursor: std::cell::Cell<[u32; 4]>,
}

impl TexturePresenter {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nayati-desktop-present-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nayati-desktop-present-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nayati-desktop-present-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("desktop_present.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nayati-desktop-present-pipeline-layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nayati-desktop-present-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });
        Self {
            layout,
            sampler,
            pipeline,
            brush_cursor: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("nyatidraw-brush-cursor"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            last_brush_cursor: std::cell::Cell::default(),
        }
    }

    fn set_brush_cursor(&self, queue: &wgpu::Queue, cursor: Option<[f32; 4]>) {
        let data = cursor.unwrap_or_default().map(f32::to_bits);
        if self.last_brush_cursor.replace(data) != data {
            queue.write_buffer(
                &self.brush_cursor,
                0,
                data.map(u32::to_le_bytes).as_flattened(),
            );
        }
    }

    fn present(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
        target: &wgpu::TextureView,
        picker: Option<&picker_overlay::PickerOverlay>,
    ) {
        let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.bind(device, &source_view, &self.sampler);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nayati-desktop-present-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nayati-desktop-present-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
            if let Some(picker) = picker {
                picker.draw(&mut pass);
            }
        }
        queue.submit([encoder.finish()]);
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nyatidraw-present-texture"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.brush_cursor.as_entire_binding(),
                },
            ],
        })
    }
}

#[derive(Clone, Copy)]
struct MouseStroke {
    mapping: nyatidraw_input_platform::ViewportSnapshot,
    begin_client_px: nyatidraw_input::Point,
    last_document_point: nyatidraw_input::Point,
    refine_raw_ink: bool,
}

struct WindowsMouseInput {
    batch: nyatidraw_input_platform::WindowsMouseMessageBuffer,
    policy: nyatidraw_input::InStrokeViewportPolicy,
    live_ink: LiveInkBridge,
    active: Option<MouseStroke>,
    device_id: u64,
    next_sequence: u64,
    timestamp_epoch_ms: u64,
    last_timestamp_ms: Option<u32>,
    raw_start: nyatidraw_input_platform::WindowsRawMouseStart,
    precision: Option<MousePrecisionStroke>,
    trace_precision: bool,
}

struct MousePrecisionStroke {
    device_id: usize,
    motion: nyatidraw_input_platform::CursorAlignedMouseMotion,
    path: Option<raw_ink_path::RawInkPath>,
    raw_down_timestamp_ms: u32,
    released: bool,
    moved: bool,
    packets: u64,
    max_alignment_residual_px: f64,
}

impl WindowsMouseInput {
    fn new(live_ink: LiveInkBridge) -> Self {
        Self {
            batch: nyatidraw_input_platform::WindowsMouseMessageBuffer::default(),
            policy: nyatidraw_input::InStrokeViewportPolicy::default(),
            live_ink,
            active: None,
            device_id: u64::MAX,
            next_sequence: 1_u64 << 63,
            timestamp_epoch_ms: 0,
            last_timestamp_ms: None,
            raw_start: nyatidraw_input_platform::WindowsRawMouseStart::default(),
            precision: None,
            trace_precision: std::env::var_os("NAYATI_MOUSE_INPUT_TRACE").is_some(),
        }
    }

    fn new_touch(live_ink: LiveInkBridge) -> Self {
        let mut input = Self::new(live_ink);
        input.device_id = u64::MAX - 1;
        input.next_sequence = 1_u64 << 62;
        input.trace_precision = false;
        input
    }

    fn observe(&mut self, message: &MSG) -> bool {
        use nyatidraw_input_platform::WindowsMouseMessage;

        if message.message == WM_CAPTURECHANGED {
            return self.capture_lost(message.time);
        }
        if message.message == WM_MOUSEMOVE && self.precision.is_some() {
            return false;
        }
        // SAFETY: `message` is a live stack value for this call only.
        if let Err(error) = unsafe {
            nyatidraw_input_platform::record_win32_mouse_message_into(
                &mut self.batch,
                std::ptr::from_ref(message).cast(),
            )
        } {
            eprintln!("desktop-input event=mouse-error error={error:?}");
            return self.capture_lost(message.time);
        }
        let mut admitted = false;
        for index in 0..self.batch.events().len() {
            let event = self.batch.events()[index];
            match event.message {
                WindowsMouseMessage::Down => {
                    admitted |= self.begin_legacy_mouse(
                        event,
                        nyatidraw_input::Point {
                            x: f64::from(message.pt.x),
                            y: f64::from(message.pt.y),
                        },
                    );
                }
                WindowsMouseMessage::Move => {
                    if self.raw_start.awaiting_raw_down()
                        && self.active.is_some_and(|stroke| {
                            stroke.begin_client_px == event.position_client_px
                        })
                    {
                        continue;
                    }
                    self.raw_start.reset();
                    admitted |= self.move_to(event);
                }
                WindowsMouseMessage::Up => admitted |= self.end(event),
            }
        }
        admitted
    }

    fn capture_lost(&mut self, timestamp_ms: u32) -> bool {
        // Drop the platform recorder's down/history state as well as the
        // stroke. A later hover/Up cannot resume or finish a cancelled stroke.
        self.batch = nyatidraw_input_platform::WindowsMouseMessageBuffer::default();
        self.cancel(timestamp_ms)
    }

    fn admit(&mut self, event: nyatidraw_input_platform::WindowsMouseEvent) -> bool {
        match event.message {
            nyatidraw_input_platform::WindowsMouseMessage::Down => self.begin(event),
            nyatidraw_input_platform::WindowsMouseMessage::Move => self.move_to(event),
            nyatidraw_input_platform::WindowsMouseMessage::Up => self.end(event),
        }
    }

    fn begin_legacy_mouse(
        &mut self,
        event: nyatidraw_input_platform::WindowsMouseEvent,
        screen_px: nyatidraw_input::Point,
    ) -> bool {
        if !self.begin(event) {
            self.raw_start.reset();
            return false;
        }
        if let Some(packet) = self.raw_start.legacy_down(event.timestamp_ms, screen_px)
            && !self.start_precision(packet)
        {
            self.raw_start.reset();
        }
        if self.trace_precision {
            eprintln!(
                "desktop-input event=mouse-stroke-begin mode={} alignment_bound_px=0.5",
                if self.precision.is_some() {
                    "cursor-aligned-raw"
                } else if self.raw_start.awaiting_raw_down() {
                    "awaiting-raw-down"
                } else {
                    "legacy"
                }
            );
        }
        while let Some(packet) = self.raw_start.pop_early_motion() {
            self.observe_raw(
                packet,
                nyatidraw_input::Point {
                    x: packet.position_screen_px.x - screen_px.x + event.position_client_px.x,
                    y: packet.position_screen_px.y - screen_px.y + event.position_client_px.y,
                },
            );
            if self.precision.is_none() {
                self.raw_start.reset();
                break;
            }
        }
        true
    }

    fn start_precision(&mut self, packet: nyatidraw_input_platform::WindowsRawMousePacket) -> bool {
        self.precision = self.active.and_then(|stroke| {
            let policy = nyatidraw_input_platform::windows_mouse_motion_policy()?;
            let motion = nyatidraw_input_platform::CursorAlignedMouseMotion::new(
                stroke.begin_client_px,
                packet.timestamp_ms,
                policy,
            )?;
            Some(MousePrecisionStroke {
                device_id: packet.device_id,
                motion,
                path: stroke.refine_raw_ink.then(|| {
                    raw_ink_path::RawInkPath::new(stroke.begin_client_px, packet.timestamp_ms)
                }),
                raw_down_timestamp_ms: packet.timestamp_ms,
                released: false,
                moved: false,
                packets: 0,
                max_alignment_residual_px: 0.0,
            })
        });
        self.precision.is_some()
    }

    fn begin(&mut self, event: nyatidraw_input_platform::WindowsMouseEvent) -> bool {
        if self.active.is_some() {
            let _ = self.cancel(event.timestamp_ms);
        }
        let viewport = self.live_ink.canvas_viewport_snapshot();
        let Some(mapping) = viewport.recorder_mapping() else {
            return false;
        };
        let Some(document) = viewport.document_point_for_client(event.position_client_px) else {
            return false;
        };
        if self.push(
            nyatidraw_input::PointerPhase::Begin,
            document,
            mapping.revision,
            event.timestamp_ms,
        ) {
            self.active = Some(MouseStroke {
                mapping,
                begin_client_px: event.position_client_px,
                last_document_point: document,
                refine_raw_ink: self.device_id == u64::MAX
                    && viewport.zoom * viewport.scale < 1.0
                    && !alt_is_down()
                    && self.live_ink.is_unsmoothed_brush(),
            });
            true
        } else {
            self.active = None;
            self.trace_precision_end("queue-rejected", self.precision.as_ref());
            self.precision = None;
            false
        }
    }

    fn move_to(&mut self, event: nyatidraw_input_platform::WindowsMouseEvent) -> bool {
        let Some(active) = self.active else {
            return false;
        };
        let viewport = self.live_ink.canvas_viewport_snapshot();
        if viewport.revision != active.mapping.revision {
            return self.cancel(event.timestamp_ms);
        }
        let document = active.mapping.document_point(event.position_client_px);
        if let Some(active) = self.active.as_mut() {
            active.last_document_point = document;
        }
        if self.push(
            nyatidraw_input::PointerPhase::Move,
            document,
            active.mapping.revision,
            event.timestamp_ms,
        ) {
            true
        } else {
            self.active = None;
            self.trace_precision_end("queue-rejected", self.precision.as_ref());
            self.precision = None;
            false
        }
    }

    fn end(&mut self, mut event: nyatidraw_input_platform::WindowsMouseEvent) -> bool {
        self.raw_start.reset();
        if self.active.is_some_and(|active| {
            self.live_ink.canvas_viewport_snapshot().revision != active.mapping.revision
        }) {
            return self.cancel(event.timestamp_ms);
        }
        if let Some(precision) = self.precision.as_mut()
            && precision.moved
            && let Some(position) = precision.motion.finish(event.position_client_px)
        {
            event.position_client_px = position;
            if let Some(path) = &mut precision.path {
                path.append(position, event.timestamp_ms);
                self.flush_raw_path(event.timestamp_ms, true);
            }
        }
        let Some(active) = self.active.take() else {
            self.precision = None;
            return false;
        };
        self.trace_precision_end("end", self.precision.as_ref());
        if self.precision.is_some() {
            event.timestamp_ms = self.raw_stroke_time(event.timestamp_ms);
        }
        let admitted = self.push(
            nyatidraw_input::PointerPhase::End,
            active.mapping.document_point(event.position_client_px),
            active.mapping.revision,
            event.timestamp_ms,
        );
        self.precision = None;
        admitted
    }

    fn cancel(&mut self, timestamp_ms: u32) -> bool {
        let precision = self.precision.take();
        self.raw_start.reset();
        let Some(active) = self.active.take() else {
            return false;
        };
        self.trace_precision_end("cancel", precision.as_ref());
        self.push(
            nyatidraw_input::PointerPhase::Cancel,
            active.last_document_point,
            active.mapping.revision,
            if precision.is_some() {
                self.raw_stroke_time(timestamp_ms)
            } else {
                timestamp_ms
            },
        )
    }

    fn observe_raw(
        &mut self,
        packet: nyatidraw_input_platform::WindowsRawMousePacket,
        position_client_px: nyatidraw_input::Point,
    ) -> bool {
        if packet.promoted {
            return false;
        }
        let Some(precision) = self.precision.as_mut() else {
            if (self.active.is_none() || self.raw_start.awaiting_raw_down())
                && let Some(down) = self.raw_start.observe_raw(packet)
            {
                self.start_precision(down);
            }
            return false;
        };
        if precision.released
            || packet
                .timestamp_ms
                .wrapping_sub(precision.raw_down_timestamp_ms)
                > u32::MAX / 2
        {
            return false;
        }
        if !packet.relative || precision.device_id != packet.device_id {
            return self.cancel(packet.timestamp_ms);
        }
        precision.packets = precision.packets.saturating_add(1);
        // The legacy Down already contains any motion in the down packet.
        // A received Up packet contributes its motion; legacy Up alone ends.
        if packet.left_down {
            return false;
        }
        precision.released = packet.left_up;
        if packet.delta.x == 0.0 && packet.delta.y == 0.0 {
            return false;
        }
        let anchor = position_client_px;
        let Some(position_client_px) =
            precision
                .motion
                .advance(packet.delta, position_client_px, packet.timestamp_ms)
        else {
            return self.cancel(packet.timestamp_ms);
        };
        precision.moved = true;
        precision.max_alignment_residual_px = precision
            .max_alignment_residual_px
            .max((position_client_px.x - anchor.x).abs())
            .max((position_client_px.y - anchor.y).abs());
        if let Some(path) = &mut precision.path {
            path.append(position_client_px, packet.timestamp_ms);
            return self.flush_raw_path(packet.timestamp_ms, false);
        }
        self.move_to(nyatidraw_input_platform::WindowsMouseEvent {
            message: nyatidraw_input_platform::WindowsMouseMessage::Move,
            timestamp_ms: self.raw_stroke_time(packet.timestamp_ms),
            position_client_px,
        })
    }

    fn flush_raw_path(&mut self, now: u32, finishing: bool) -> bool {
        let mut admitted = false;
        while let Some((position_client_px, time)) = self
            .precision
            .as_mut()
            .and_then(|precision| precision.path.as_mut())
            .and_then(|path| path.pop_ready(now, finishing))
        {
            admitted |= self.move_to(nyatidraw_input_platform::WindowsMouseEvent {
                message: nyatidraw_input_platform::WindowsMouseMessage::Move,
                timestamp_ms: self.raw_stroke_time(time),
                position_client_px,
            });
        }
        admitted
    }

    fn raw_stroke_time(&self, timestamp_ms: u32) -> u32 {
        // Raw and legacy messages can have different timestamps for the same
        // phase boundary. Do not backdate a sample before the admitted Begin
        // or the legacy End before the last admitted raw move.
        self.last_timestamp_ms
            .filter(|last| timestamp_ms.wrapping_sub(*last) > u32::MAX / 2)
            .unwrap_or(timestamp_ms)
    }

    fn trace_precision_end(&self, reason: &str, precision: Option<&MousePrecisionStroke>) {
        if self.trace_precision {
            eprintln!(
                "desktop-input event=mouse-stroke-finished reason={reason} mode={} raw_packets={} max_alignment_residual_px={:.6}",
                if precision.is_some() {
                    "cursor-aligned-raw"
                } else {
                    "legacy"
                },
                precision.map_or(0, |precision| precision.packets),
                precision.map_or(0.0, |precision| precision.max_alignment_residual_px),
            );
        }
    }

    fn push(
        &mut self,
        phase: nyatidraw_input::PointerPhase,
        position_document: nyatidraw_input::Point,
        viewport_revision: u64,
        timestamp_ms: u32,
    ) -> bool {
        if let Some(last) = self.last_timestamp_ms
            && timestamp_ms < last
            && last.wrapping_sub(timestamp_ms) > u32::MAX / 2
        {
            self.timestamp_epoch_ms = self
                .timestamp_epoch_ms
                .saturating_add(u64::from(u32::MAX) + 1);
        }
        self.last_timestamp_ms = Some(timestamp_ms);
        if !self.policy.admit(phase, viewport_revision) {
            return false;
        }
        let sample = nyatidraw_input::StylusSample {
            sequence: self.next_sequence,
            timestamp_ns: self
                .timestamp_epoch_ms
                .saturating_add(u64::from(timestamp_ms))
                .saturating_mul(1_000_000),
            device_id: self.device_id,
            phase,
            position_document,
            pressure: 1.0,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: if matches!(
                phase,
                nyatidraw_input::PointerPhase::Begin | nyatidraw_input::PointerPhase::Move
            ) {
                nyatidraw_input_platform::PEN_BUTTON_PRIMARY
            } else {
                nyatidraw_input::PenButtons::default()
            },
            eraser: false,
            viewport_revision,
        };
        self.next_sequence = self.next_sequence.wrapping_add(1);
        let begin = phase == nyatidraw_input::PointerPhase::Begin;
        self.live_ink
            .push_native_input(
                sample,
                crate::live_ink::NativeInputIntent {
                    temporary_picker: begin && alt_is_down(),
                    shift_at_begin: begin && shift_is_down(),
                    legacy_mouse_end: phase == nyatidraw_input::PointerPhase::End
                        && self.device_id == u64::MAX
                        && self.precision.is_none(),
                },
            )
            .is_ok()
    }
}

struct WindowsPenInput {
    recorder: nyatidraw_input_platform::WindowsPenRecorder,
    batch: nyatidraw_input_platform::WindowsPenMessageBuffer,
    policy: nyatidraw_input::InStrokeViewportPolicy,
    live_ink: LiveInkBridge,
    active_pointer: Option<u32>,
    temporary_picker: bool,
    barrel_picker: bool,
    pressure_mapper: nyatidraw_input::LivePressureMapper,
}

impl WindowsPenInput {
    fn new(live_ink: LiveInkBridge) -> Self {
        Self {
            recorder: nyatidraw_input_platform::WindowsPenRecorder::new(
                nyatidraw_input_platform::ViewportSnapshot::identity(0),
            ),
            batch: nyatidraw_input_platform::WindowsPenMessageBuffer::default(),
            policy: nyatidraw_input::InStrokeViewportPolicy::default(),
            live_ink,
            active_pointer: None,
            temporary_picker: false,
            barrel_picker: false,
            pressure_mapper: nyatidraw_input::LivePressureMapper::default(),
        }
    }

    fn observe(&mut self, message: &MSG, controls: Option<PenControls>) -> bool {
        let mut effective_message = *message;
        if message.message == WM_POINTERUPDATE
            && self.active_pointer.is_some()
            && let Some(controls) = controls.filter(|controls| !controls.cancelled)
        {
            if self.barrel_picker && controls.shortcut != PenShortcut::Picker && !alt_is_down() {
                return self.finish_active(message.time);
            }
            if !self.temporary_picker
                && controls.shortcut == PenShortcut::Picker
                && controls.contact
            {
                self.finish_active(message.time);
                effective_message.message = WM_POINTERDOWN;
            }
        }
        if effective_message.message == WM_POINTERDOWN {
            self.active_pointer = u32::try_from(message.wParam.0 & 0xffff).ok();
            self.barrel_picker =
                controls.is_some_and(|controls| controls.shortcut == PenShortcut::Picker);
            self.temporary_picker = self.barrel_picker || alt_is_down();
        } else if matches!(
            effective_message.message,
            WM_POINTERUP | WM_POINTERCAPTURECHANGED
        ) {
            self.active_pointer = None;
        }
        let viewport = self.live_ink.canvas_viewport_snapshot();
        let mapping = viewport.recorder_mapping();
        if let Some(mapping) = mapping
            && self.recorder.viewport() != mapping
        {
            self.recorder.set_viewport(mapping);
        }
        // SAFETY: `message` is a live stack value for this call only.
        if let Err(error) = unsafe {
            nyatidraw_input_platform::record_win32_message_into(
                &mut self.recorder,
                &mut self.batch,
                std::ptr::from_ref(&effective_message).cast(),
            )
        } {
            eprintln!("desktop-input event=pen-error error={error:?}");
            return false;
        }
        let records = self.batch.events().to_vec();
        records.into_iter().fold(false, |wake, record| {
            wake | self.admit(record, viewport, mapping.is_some())
        })
    }

    fn cancel_active(&mut self, timestamp_ms: u32) {
        if let Some(pointer) = self.active_pointer.take()
            && let Some(record) = self.recorder.cancel_active(pointer, timestamp_ms)
        {
            let viewport = self.live_ink.canvas_viewport_snapshot();
            self.admit(record, viewport, false);
        }
        self.temporary_picker = false;
        self.barrel_picker = false;
    }

    fn finish_active(&mut self, timestamp_ms: u32) -> bool {
        let closed = if let Some(pointer) = self.active_pointer.take()
            && let Some(mut record) = self.recorder.cancel_active(pointer, timestamp_ms)
        {
            record.sample.phase = nyatidraw_input::PointerPhase::End;
            self.admit(record, self.live_ink.canvas_viewport_snapshot(), false)
        } else {
            false
        };
        self.temporary_picker = false;
        self.barrel_picker = false;
        closed
    }

    fn admit(
        &mut self,
        recorded: nyatidraw_input_platform::RecordedStylusEvent,
        viewport: CanvasViewportSnapshot,
        has_mapping: bool,
    ) -> bool {
        let closing = matches!(
            recorded.sample.phase,
            nyatidraw_input::PointerPhase::End | nyatidraw_input::PointerPhase::Cancel
        );
        if !closing
            && (!has_mapping
                || !viewport.contains_document_point(recorded.sample.position_document))
        {
            return false;
        }
        if !self
            .policy
            .admit(recorded.sample.phase, recorded.sample.viewport_revision)
        {
            return false;
        }
        let mut sample = recorded.sample;
        sample.pressure = self.pressure_mapper.process(
            sample.phase,
            sample.pressure,
            true,
            self.live_ink.pressure_preset(),
        );
        let begin = sample.phase == nyatidraw_input::PointerPhase::Begin;
        self.live_ink
            .push_native_input(
                sample,
                crate::live_ink::NativeInputIntent {
                    temporary_picker: begin && self.temporary_picker,
                    shift_at_begin: begin && shift_is_down(),
                    legacy_mouse_end: false,
                },
            )
            .is_ok()
    }
}

#[cfg(test)]
mod raw_stroke_tests {
    use super::*;
    use nyatidraw_input::{Point, PointerPhase};
    use nyatidraw_input_platform::{WindowsMouseEvent, WindowsMouseMessage, WindowsRawMousePacket};

    #[test]
    fn measured_subpixel_motion_survives_both_down_orders_at_six_percent() {
        for raw_first in [true, false] {
            let bridge = LiveInkBridge::with_capacity(8, nyatidraw_api::LayerId(1));
            bridge.publish_canvas_surface(100, 100, 1.0);
            bridge
                .publish_renderer_view(
                    Point::default(),
                    0.06,
                    0.0,
                    false,
                    bridge.canvas_viewport_snapshot().geometry_epoch,
                )
                .unwrap();
            let mut mouse = WindowsMouseInput::new(bridge.clone());
            let start = Point { x: 10.0, y: 10.0 };
            let anchor = Point { x: 13.0, y: 11.0 };
            let down = WindowsRawMousePacket {
                device_id: 1,
                timestamp_ms: 10,
                position_screen_px: start,
                delta: Point::default(),
                relative: true,
                promoted: false,
                left_down: true,
                left_up: false,
            };
            let motion = WindowsRawMousePacket {
                left_down: false,
                delta: Point { x: 4.0, y: 1.0 },
                position_screen_px: anchor,
                timestamp_ms: 11,
                ..down
            };
            if raw_first {
                mouse.observe_raw(down, start);
                mouse.observe_raw(motion, anchor);
            }
            assert!(mouse.begin_legacy_mouse(
                WindowsMouseEvent {
                    message: WindowsMouseMessage::Down,
                    timestamp_ms: 10,
                    position_client_px: start,
                },
                start
            ));
            if !raw_first {
                mouse.observe_raw(down, start);
                assert!(mouse.observe_raw(motion, anchor));
            }
            assert!(mouse.end(WindowsMouseEvent {
                message: WindowsMouseMessage::Up,
                timestamp_ms: 12,
                position_client_px: anchor,
            }));
            let mut batch = Vec::new();
            assert!(bridge.drain_into(&mut batch).is_none());
            let [begin, moved, end] = batch.as_slice() else {
                panic!("expected one move, not duplicate legacy motion");
            };
            assert_eq!(
                [begin, moved, end].map(|s| s.queued.sample.phase),
                [PointerPhase::Begin, PointerPhase::Move, PointerPhase::End]
            );
            let pos = moved.queued.sample.position_document;
            let dy = pos.y * 0.06 - start.y;
            assert!((0.6..0.9).contains(&dy));
            assert!((pos.x * 0.06 - start.x - 4.0 * dy).abs() < 1e-8);
            assert_eq!(pos, end.queued.sample.position_document);
            assert!(!end.legacy_mouse_end);
        }
    }
}
