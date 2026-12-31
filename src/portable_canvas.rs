use crate::{
    live_ink::{CloseStatus, LiveInkBridge, NativeInputIntent},
    native_canvas::SharedGpuCanvas,
    performance::{FrameBatch, FrameMark, Span, Stage, frame_mark},
};
use gpui_kit::{
    AnyElement, App, Bounds, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, ScrollEvent, Window, div, prelude::*, px,
};
use nyatidraw_editor_gpui::PenScroll;
#[cfg(target_os = "ios")]
use nyatidraw_input::TouchPressureMapper;
use nyatidraw_input::{PenButtons, PointerPhase, StylusSample};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[path = "portable_canvas/apple.rs"]
mod platform;
#[cfg_attr(target_os = "linux", path = "portable_canvas/linux.rs")]
#[cfg_attr(
    any(target_os = "macos", target_os = "ios"),
    path = "portable_canvas/present.rs"
)]
mod present;

#[derive(Clone, Copy, PartialEq)]
struct Placement {
    origin: [f32; 2],
    size: [f32; 2],
    scale: f32,
}

struct Graphics {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

#[derive(Default)]
struct Mailbox {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    surface: present::SurfaceState,
    reopen: AtomicBool,
    stopped: AtomicBool,
    hidden: AtomicBool,
}

#[derive(Clone)]
pub(crate) struct DesktopCanvasHandle(Rc<Canvas>);
struct Canvas {
    ink: LiveInkBridge,
    output: present::View,
    scroll: PenScroll,
    pending: Arc<Mailbox>,
    wake: SyncSender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
    placement: Cell<Option<Placement>>,
    origin: Cell<Point<Pixels>>,
    visible: Cell<bool>,
    input_blocked: Cell<bool>,
    drag: Cell<Option<Drag>>,
    #[cfg(target_os = "ios")]
    touch: TouchState,
    coordinates: PointerSpace,
    motion_trace: Option<RefCell<MotionTrace>>,
    sequence: Cell<u64>,
    clock: Instant,
}

#[derive(Clone, Copy)]
struct Contact {
    timestamp_ns: u64,
    pressure: f32,
    tilt: Option<[f32; 2]>,
}

#[derive(Clone, Copy)]
enum Drag {
    Draw(StylusSample),
    Pan(MouseButton, Point<Pixels>),
}

#[cfg(target_os = "ios")]
#[derive(Default)]
struct TouchState {
    active: Cell<bool>,
    pinch: Cell<Option<CanvasPinch>>,
    hitbox: RefCell<Option<gpui_kit::Hitbox>>,
    pressure: Cell<TouchPressureMapper>,
    time_origin: Cell<(Duration, u64)>,
}

#[cfg(target_os = "ios")]
#[derive(Clone, Copy)]
struct CanvasPinch {
    last_center: Point<Pixels>,
    pan_remainder: [f32; 2],
    scale: f64,
    applied_scale: f64,
}

#[cfg(target_os = "ios")]
const MIN_PINCH_SCALE: f64 = 1.0 / 128.0;
#[cfg(target_os = "ios")]
const MAX_PINCH_SCALE: f64 = 128.0;

#[derive(Clone, Copy)]
enum PointerSpace {
    Wayland,
    X11,
    AppKit,
    UiKit,
    Other,
}

impl PointerSpace {
    fn new(window: &Window) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Wayland(_)) => Self::Wayland,
            Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => Self::X11,
            Ok(RawWindowHandle::AppKit(_)) => Self::AppKit,
            Ok(RawWindowHandle::UiKit(_)) => Self::UiKit,
            _ => Self::Other,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::AppKit => "appkit",
            Self::UiKit => "uikit",
            Self::Other => "unknown",
        }
    }

    fn physical(self, position: Point<Pixels>, scale: f64) -> [f64; 2] {
        [position.x, position.y].map(|v| {
            let logical = f32::from(v);
            match self {
                Self::X11 => nyatidraw_input_platform::x11_physical_pixel(logical, scale),
                _ => f64::from(logical) * scale,
            }
        })
    }

    #[allow(clippy::cast_possible_truncation)]
    fn local(self, position: [f64; 2], origin: Point<Pixels>, scale: f64) -> [f64; 2] {
        let start = [origin.x, origin.y].map(|v| {
            let v = f32::from(v);
            match self {
                Self::X11 | Self::Wayland => f64::from((v * scale as f32).round()),
                _ => f64::from(v) * scale,
            }
        });
        [0, 1].map(|axis| position[axis] - start[axis])
    }
}

struct MotionTrace {
    backend: &'static str,
    last: Option<[f64; 2]>,
    moves: u64,
    fractional: u64,
}

impl MotionTrace {
    fn record(&mut self, phase: PointerPhase, position: [f64; 2], zoom: f64, scale: f64) {
        if phase == PointerPhase::Begin {
            self.last = Some(position);
            self.moves = 0;
            self.fractional = 0;
            return;
        }
        if let Some(previous) = self.last.replace(position)
            && position.map(f64::to_bits) != previous.map(f64::to_bits)
        {
            self.moves += 1;
            if [0, 1].into_iter().any(|axis| {
                let delta = (position[axis] - previous[axis]) / scale;
                (delta - delta.round()).abs() >= 1.0 / 1024.0
            }) {
                self.fractional += 1;
            }
        }
        if phase == PointerPhase::End {
            eprintln!(
                "desktop-input event=mouse-motion backend={} source=absolute zoom={zoom:.5} scale={scale:.3} moves={} fractional_moves={}",
                self.backend, self.moves, self.fractional
            );
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.pending.stopped.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
        // On macOS, join before dropping the Metal layer backing the render surface.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        self.pending.surface.release_replacement();
    }
}

impl DesktopCanvasHandle {
    pub(crate) fn create(ink: &LiveInkBridge, window: &Window, cx: &App) -> Result<Self, String> {
        #[cfg(all(target_os = "ios", debug_assertions))]
        eprintln!("nyati-diag canvas-create-before-view");
        let (output, target) = present::View::new(ink, window, cx)?;
        #[cfg(all(target_os = "ios", debug_assertions))]
        eprintln!("nyati-diag canvas-create-after-view");
        let (wake, rx) = sync_channel(1);
        let notify = wake.clone();
        ink.set_redraw_notifier(Arc::new(move || {
            let _ = notify.try_send(());
        }));
        let pending = Arc::new(Mailbox::default());
        let worker = pending.clone();
        let bridge = ink.clone();
        let renderer = std::thread::Builder::new()
            .name("nyatidraw-portable-render".into())
            .spawn(move || {
                if let Err(reason) = render_worker(&bridge, &worker, &rx, target) {
                    bridge.publish_workspace_error(reason);
                    if bridge.is_closing() {
                        bridge.publish_close_status(CloseStatus::Ready);
                    }
                }
                crate::performance::flush("render");
                worker.stopped.store(true, Ordering::Release);
                bridge.notify_ui();
            })
            .map_err(|e| e.to_string())?;
        #[cfg(all(target_os = "ios", debug_assertions))]
        eprintln!("nyati-diag canvas-create-after-spawn");
        let coordinates = PointerSpace::new(window);
        Ok(Self(Rc::new(Canvas {
            ink: ink.clone(),
            output,
            scroll: PenScroll::default(),
            pending,
            wake,
            worker: Some(renderer),
            placement: Cell::default(),
            origin: Cell::default(),
            visible: Cell::new(true),
            input_blocked: Cell::new(false),
            drag: Cell::default(),
            #[cfg(target_os = "ios")]
            touch: TouchState::default(),
            coordinates,
            motion_trace: std::env::var_os("NAYATI_MOUSE_INPUT_TRACE").map(|_| {
                RefCell::new(MotionTrace {
                    backend: coordinates.name(),
                    last: None,
                    moves: 0,
                    fractional: 0,
                })
            }),
            sequence: Cell::new(1),
            clock: Instant::now(),
        })))
    }

    pub(crate) fn pen_scroll(&self) -> &PenScroll {
        &self.0.scroll
    }

    pub(crate) fn wake_for_command(&self) {
        let _ = self.0.wake.try_send(());
    }

    pub(crate) fn save_as(&self, path: PathBuf) -> Result<(), String> {
        crate::save_as::validate_target(&path)?;
        self.0.ink.queue_save_as(path)?;
        self.wake_for_command();
        Ok(())
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn switch_project(
        &self,
        path: PathBuf,
        new_canvas: Option<nyatidraw_api::CanvasSpec>,
    ) -> Result<(), String> {
        self.0.ink.queue_switch(path, new_canvas)?;
        self.wake_for_command();
        Ok(())
    }

    pub(crate) fn outlink(&self, link: std::sync::Arc<crate::outlink::Link>) -> Result<(), String> {
        self.0
            .ink
            .queue_transfer(crate::outlink::Transfer::Outlink(link))?;
        self.wake_for_command();
        Ok(())
    }

    pub(crate) fn renderer_stopped(&self) -> bool {
        self.0.pending.stopped.load(Ordering::Acquire)
    }

    pub(crate) fn install_close_handler(&self, window: &Window, cx: &App) {
        let handle = self.clone();
        window.on_window_should_close(cx, move |_, _| {
            let state = &handle.0;
            if handle.renderer_stopped() {
                return true;
            }
            if let Some(Drag::Draw(last)) = state.drag.get() {
                state.close_at(last, PointerPhase::End);
            }
            if state.ink.begin_close() {
                handle.wake_for_command();
            }
            false
        });
    }

    pub(crate) fn reopen_after_close_failure(&self) {
        self.0.pending.reopen.store(true, Ordering::Release);
        self.wake_for_command();
    }

    pub(crate) fn confirm_failed_close(&self) {
        if matches!(self.0.ink.close_status(), CloseStatus::Failed { .. }) {
            self.0.ink.publish_close_status(CloseStatus::Ready);
            self.wake_for_command();
        }
    }

    pub(crate) fn set_dock_drag(&self, active: bool) {
        if self.0.input_blocked.replace(active) != active && active {
            self.0.cancel_input();
            self.0.ink.set_brush_hover(None);
        }
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let canvas = &self.0;
        let visible = visible && !canvas.ink.workspace_failed();
        if canvas.visible.replace(visible) == visible {
            return;
        }
        if !visible {
            canvas.cancel_input();
            canvas.ink.set_brush_hover(None);
            canvas.pending.hidden.store(true, Ordering::Release);
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            canvas.output.hide(&canvas.pending.surface);
        }
        canvas.placement.set(None);
        canvas.ink.request_redraw();
    }

    pub(crate) fn element(&self, window: &mut Window, _: &mut App) -> AnyElement {
        let state = &self.0;
        if !window.is_window_active() {
            state.cancel_input();
        }
        let mut area = div().size_full().flex().flex_col().overflow_hidden();
        if state.ink.workspace_failed()
            && let nyatidraw_api::WorkspaceProjection::Error { summary } =
                state.ink.protocol_snapshot().0.workspace
        {
            return area.child(summary).into_any_element();
        }
        if let Some(notice) = state
            .ink
            .activation_notice_snapshot()
            .or_else(|| state.ink.layout_notice())
        {
            area = area.child(notice);
        }
        let draw = self.clone();
        let mut surface = div()
            .id("native-canvas")
            .flex_1()
            .w_full()
            .overflow_hidden();
        for button in [MouseButton::Left, MouseButton::Middle] {
            let down = state.clone();
            let up = state.clone();
            let outside = state.clone();
            surface = surface
                .on_mouse_down(button, move |e, _, _| down.start(e))
                .on_mouse_up(button, move |e, _, _| up.release(e))
                .on_mouse_up_out(button, move |e, _, _| outside.release(e));
        }
        let hover = state.clone();
        let motion = state.clone();
        let wheel = state.clone();
        area.child(
            surface
                .on_hover(move |inside, _, _| {
                    if !inside {
                        hover.ink.set_brush_hover(None);
                    }
                })
                .on_mouse_move(move |e, _, _| motion.motion(e))
                .on_scroll(move |e, _, cx| {
                    wheel.wheel(e);
                    cx.stop_propagation();
                })
                .child(present::element(draw)),
        )
        .into_any_element()
    }
}

#[cfg(target_os = "ios")]
impl Canvas {
    fn touch_drag(&self, event: &gpui_kit::TouchDragEvent) {
        use gpui_kit::{StylusBatch, TouchPhase};
        if event.phase == TouchPhase::Cancelled || self.input_blocked.get() || !self.visible.get() {
            self.cancel_input();
            return;
        }
        if event.phase == TouchPhase::Started {
            if self.drag.get().is_some() {
                return;
            }
            if self.ink.navigation_tool() {
                self.drag
                    .set(Some(Drag::Pan(MouseButton::Left, event.position)));
                return;
            }
        } else if matches!(self.drag.get(), Some(Drag::Pan(..))) {
            if event.phase == TouchPhase::Ended {
                self.end_drag(Some(event.position));
            } else {
                self.move_drag(event.position, self.mouse_contact());
            }
            return;
        }
        match &event.stylus {
            StylusBatch::Points(samples) if !samples.is_empty() => {
                if event.phase == TouchPhase::Started {
                    self.touch
                        .time_origin
                        .set((samples[0].timestamp, self.now_ns()));
                }
                for (i, sample) in samples.iter().enumerate() {
                    let phase = if i == 0 && event.phase == TouchPhase::Started {
                        PointerPhase::Begin
                    } else if i + 1 == samples.len() && event.phase == TouchPhase::Ended {
                        PointerPhase::End
                    } else {
                        PointerPhase::Move
                    };
                    if phase != PointerPhase::Begin
                        && !matches!(self.drag.get(), Some(Drag::Draw(_)))
                    {
                        break;
                    }
                    let (base, start_ns) = self.touch.time_origin.get();
                    let elapsed = sample.timestamp.saturating_sub(base);
                    let timestamp_ns = start_ns
                        .saturating_add(u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX));
                    if matches!(self.drag.get(), Some(Drag::Draw(last)) if timestamp_ns < last.timestamp_ns)
                    {
                        self.interrupt_stylus();
                        break;
                    }
                    let contact = Contact {
                        timestamp_ns,
                        pressure: self.resolve_touch_pressure(phase, sample.force),
                        tilt: nyatidraw_input::pen_tilt_degrees(sample.altitude, sample.azimuth),
                    };
                    self.sample(
                        sample.position,
                        phase,
                        contact,
                        NativeInputIntent::default(),
                    );
                }
            }
            StylusBatch::None => match event.phase {
                TouchPhase::Started => self.sample(
                    event.position,
                    PointerPhase::Begin,
                    self.mouse_contact(),
                    NativeInputIntent::default(),
                ),
                TouchPhase::Moved => self.move_drag(event.position, self.mouse_contact()),
                TouchPhase::Ended => self.end_drag(Some(event.position)),
                TouchPhase::Cancelled => unreachable!(),
            },
            StylusBatch::Points(_) | StylusBatch::Interrupted => self.interrupt_stylus(),
        }
    }

    fn interrupt_stylus(&self) {
        self.cancel_input();
        self.ink.publish_activation_notice(
            "펜 입력이 끊겨 이번 획을 취소했습니다. 다시 그려 주세요.".into(),
        );
    }

    fn pinch_active(&self) -> bool {
        self.touch.pinch.get().is_some()
    }

    fn start_pinch(&self, position: Point<Pixels>) {
        if self.input_blocked.get() || !self.visible.get() || self.drag.get().is_some() {
            self.touch.pinch.set(None);
            return;
        }
        self.touch.pinch.set(Some(CanvasPinch {
            last_center: position,
            pan_remainder: [0.; 2],
            scale: 1.,
            applied_scale: 1.,
        }));
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn move_pinch(&self, position: Point<Pixels>, delta: f32) {
        if self.input_blocked.get() || !self.visible.get() {
            self.touch.pinch.set(None);
            return;
        }
        let Some(mut pinch) = self.touch.pinch.get() else {
            return;
        };
        let center_delta = position - pinch.last_center;
        pinch.last_center = position;
        let mut pan = [0i32; 2];
        for (axis, delta) in [center_delta.x, center_delta.y].into_iter().enumerate() {
            let total = pinch.pan_remainder[axis] + f32::from(delta);
            let whole = total.trunc();
            pinch.pan_remainder[axis] = total - whole;
            pan[axis] = whole as i32;
        }
        if pan != [0, 0] {
            let _ = self
                .ink
                .push_native_viewport(nyatidraw_api::ViewportCommand::PanBy {
                    logical_x: pan[0],
                    logical_y: pan[1],
                });
        }
        pinch.scale *= 1.0 + f64::from(delta);
        let desired_scale = pinch.scale.clamp(MIN_PINCH_SCALE, MAX_PINCH_SCALE);
        let factor = desired_scale / pinch.applied_scale;
        let factor_ppm = (factor * 1_000_000.0)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32;
        pinch.applied_scale = (pinch.applied_scale * f64::from(factor_ppm) / 1_000_000.0)
            .clamp(MIN_PINCH_SCALE, MAX_PINCH_SCALE);
        if factor_ppm != 1_000_000 {
            let local = position - self.origin.get();
            let _ = self
                .ink
                .push_native_viewport(nyatidraw_api::ViewportCommand::ZoomByAt {
                    factor_ppm,
                    logical_x: f32::from(local.x).round() as i32,
                    logical_y: f32::from(local.y).round() as i32,
                });
        }
        self.touch.pinch.set(Some(pinch));
    }

    fn end_pinch(&self) {
        self.touch.pinch.set(None);
    }

    fn resolve_touch_pressure(&self, phase: PointerPhase, force: Option<f32>) -> f32 {
        let mut mapper = self.touch.pressure.get();
        let pressure = mapper.process(phase, force, self.ink.pressure_preset());
        self.touch.pressure.set(mapper);
        pressure
    }
}

impl Canvas {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn frame(&self, bounds: Bounds<Pixels>, window: &Window) {
        let scale = window.scale_factor();
        let [w, h] = [bounds.size.width, bounds.size.height]
            .map(|v| (f32::from(v) * scale).round().max(1.) as u32);
        if self.origin.replace(bounds.origin) != bounds.origin {
            self.cancel_input();
        }
        let placement = Placement {
            origin: [bounds.origin.x, bounds.origin.y].map(f32::from),
            size: [bounds.size.width, bounds.size.height].map(f32::from),
            scale,
        };
        if self.visible.get() {
            let moved = self.placement.replace(Some(placement)) != Some(placement);
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let moved = self
                .output
                .position(window, &self.pending.surface, placement, moved);
            if moved {
                self.pending.hidden.store(false, Ordering::Release);
                self.ink.set_canvas_client_css_origin(Some([0., 0.]));
                self.ink.request_redraw();
            }
        }
        if self.ink.publish_canvas_surface(w, h, f64::from(scale)) {
            self.cancel_input();
            self.ink.request_redraw();
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        self.pending.surface.publish_view(&self.ink);
    }

    fn start(&self, e: &MouseDownEvent) {
        if self.input_blocked.get() || !self.visible.get() || self.drag.get().is_some() {
            return;
        }
        if e.button == MouseButton::Middle || self.ink.navigation_tool() {
            self.drag.set(Some(Drag::Pan(e.button, e.position)));
        } else {
            self.sample(
                e.position,
                PointerPhase::Begin,
                self.mouse_contact(),
                NativeInputIntent {
                    temporary_picker: e.modifiers.alt,
                    shift_at_begin: e.modifiers.shift,
                },
            );
        }
    }

    fn release(&self, e: &MouseUpEvent) {
        if self.button() == Some(e.button) {
            self.end_drag(Some(e.position));
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn move_drag(&self, position: Point<Pixels>, contact: Contact) {
        let Some(drag) = self.drag.get() else {
            return;
        };
        let scale = self.ink.canvas_viewport_snapshot().scale;
        let physical = self.coordinates.physical(position, scale);
        let local = self.coordinates.local(physical, self.origin.get(), scale);
        self.ink.set_brush_hover(Some(local));
        match drag {
            Drag::Draw(_) => self.sample(
                position,
                PointerPhase::Move,
                contact,
                NativeInputIntent::default(),
            ),
            Drag::Pan(button, previous) => {
                let delta = position - previous;
                let _ = self
                    .ink
                    .push_native_viewport(nyatidraw_api::ViewportCommand::PanBy {
                        logical_x: f32::from(delta.x).round() as i32,
                        logical_y: f32::from(delta.y).round() as i32,
                    });
                self.drag.set(Some(Drag::Pan(button, position)));
            }
        }
    }

    fn button(&self) -> Option<MouseButton> {
        self.drag.get().map(|drag| match drag {
            Drag::Draw(_) => MouseButton::Left,
            Drag::Pan(button, _) => button,
        })
    }

    fn motion(&self, e: &MouseMoveEvent) {
        if self.input_blocked.get() || !self.visible.get() {
            return;
        }
        if self.button() != e.pressed_button {
            self.end_drag(None);
            return;
        }
        self.move_drag(e.position, self.mouse_contact());
    }

    #[allow(clippy::cast_possible_truncation)]
    fn wheel(&self, e: &ScrollEvent) {
        if self.input_blocked.get() || !self.visible.get() || self.drag.get().is_some() {
            return;
        }
        let delta = e.delta.pixel_delta(px(32.));
        let local = e.position - self.origin.get();
        let command = if e.modifiers.control || e.modifiers.platform {
            if delta.y == px(0.) {
                return;
            }
            nyatidraw_api::ViewportCommand::ZoomAt {
                steps: if delta.y > px(0.) { 1 } else { -1 },
                logical_x: f32::from(local.x).round() as i32,
                logical_y: f32::from(local.y).round() as i32,
            }
        } else {
            nyatidraw_api::ViewportCommand::PanBy {
                logical_x: f32::from(delta.x).round() as i32,
                logical_y: f32::from(delta.y).round() as i32,
            }
        };
        let _ = self.ink.push_native_viewport(command);
    }

    fn cancel_input(&self) {
        self.end_drag(None);
        #[cfg(target_os = "ios")]
        {
            self.touch.active.set(false);
            self.touch.pressure.set(TouchPressureMapper::default());
            self.touch.pinch.set(None);
        }
    }

    fn end_drag(&self, position: Option<Point<Pixels>>) {
        if let Some(Drag::Draw(last)) = self.drag.get() {
            if let Some(position) = position {
                self.sample(
                    position,
                    PointerPhase::End,
                    self.mouse_contact(),
                    NativeInputIntent::default(),
                );
            } else {
                self.close_at(last, PointerPhase::Cancel);
            }
        }
        self.drag.set(None);
    }

    fn close_at(&self, last: StylusSample, phase: PointerPhase) {
        self.send(
            StylusSample {
                phase,
                buttons: PenButtons::default(),
                timestamp_ns: self.now_ns().max(last.timestamp_ns),
                ..last
            },
            NativeInputIntent::default(),
        );
        #[cfg(target_os = "ios")]
        self.touch.pressure.set(TouchPressureMapper::default());
        self.drag.set(None);
    }

    fn now_ns(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    fn mouse_contact(&self) -> Contact {
        Contact {
            timestamp_ns: self.now_ns(),
            pressure: 1.,
            tilt: None,
        }
    }

    fn sample(
        &self,
        position: Point<Pixels>,
        phase: PointerPhase,
        contact: Contact,
        intent: NativeInputIntent,
    ) {
        let view = self.ink.canvas_viewport_snapshot();
        if let Some(Drag::Draw(last)) = self.drag.get()
            && view.revision != last.viewport_revision
        {
            self.close_at(last, PointerPhase::Cancel);
            return;
        }
        let physical = self.coordinates.physical(position, view.scale);
        if let Some(trace) = &self.motion_trace {
            trace
                .borrow_mut()
                .record(phase, physical, view.zoom, view.scale);
        }
        let [x, y] = self
            .coordinates
            .local(physical, self.origin.get(), view.scale);
        let Some(point) = view
            .window_viewport_transform()
            .and_then(|transform| transform.window_to_document(nyatidraw_input::Point { x, y }))
        else {
            if let Some(Drag::Draw(last)) = self.drag.get() {
                self.close_at(last, PointerPhase::Cancel);
            }
            return;
        };
        self.send(
            StylusSample {
                sequence: 0,
                timestamp_ns: contact.timestamp_ns,
                device_id: u64::MAX,
                phase,
                position_document: point,
                pressure: contact.pressure,
                tilt: contact.tilt,
                twist_radians: None,
                tangential_pressure: None,
                buttons: if phase == PointerPhase::End {
                    PenButtons::default()
                } else {
                    nyatidraw_input_platform::PEN_BUTTON_PRIMARY
                },
                eraser: false,
                viewport_revision: view.revision,
            },
            intent,
        );
    }

    fn send(&self, mut sample: StylusSample, intent: NativeInputIntent) {
        sample.sequence = self.sequence.get();
        self.sequence.set(sample.sequence.wrapping_add(1));
        if self.ink.push_native_input(sample, intent).is_ok()
            && matches!(sample.phase, PointerPhase::Begin | PointerPhase::Move)
        {
            self.drag.set(Some(Drag::Draw(sample)));
        } else {
            self.drag.set(None);
        }
    }
}

fn render_worker(
    ink: &LiveInkBridge,
    mailbox: &Mailbox,
    rx: &Receiver<()>,
    target: present::Target,
) -> Result<(), String> {
    let (
        Graphics {
            adapter,
            device,
            queue,
        },
        mut presenter,
    ) = target.open(mailbox)?;
    let mut canvas = SharedGpuCanvas::new(ink.clone());
    canvas.resume(&adapter, &device, &queue);
    let mut closing = false;
    loop {
        let draining = closing && !matches!(ink.close_status(), CloseStatus::Failed { .. });
        if draining || ink.is_saving_as() || canvas.has_pending_artwork() {
            if matches!(
                rx.recv_timeout(Duration::from_millis(12)),
                Err(RecvTimeoutError::Disconnected)
            ) {
                break;
            }
        } else if rx.recv().is_err() {
            break;
        }
        let _batch = FrameBatch::begin(
            ink.is_closing()
                || ink.is_saving_as()
                || mailbox.stopped.load(Ordering::Acquire)
                || mailbox.reopen.load(Ordering::Acquire),
        );
        ink.begin_redraw();
        let view = ink.canvas_viewport_snapshot();
        let [w, h] = [view.width_px.max(1), view.height_px.max(1)];
        let scale = view.scale.max(1.);
        canvas.set_geometry_epoch(view.geometry_epoch);
        if mailbox.stopped.load(Ordering::Acquire) {
            if !closing {
                canvas.begin_close(w, h, scale);
            }
            break;
        }
        if mailbox.reopen.swap(false, Ordering::AcqRel) {
            canvas.reopen_after_close_failure(&device, &queue);
            closing = ink.is_closing();
        }
        if ink.is_closing() {
            if !closing {
                canvas.begin_close(w, h, scale);
                closing = true;
            }
            canvas.poll_close();
            if ink.close_status() == CloseStatus::Ready {
                ink.flush_layout();
                break;
            }
            continue;
        }
        if let Some(path) = ink.take_save_as()
            && let Err(error) = canvas.save_as(&device, &queue, path, [w, h], scale)
        {
            ink.finish_save_as();
            ink.publish_activation_notice(error);
        }
        canvas.poll_save_as(&device, &queue);
        if view.width_px == 0 || view.height_px == 0 || ink.workspace_failed() {
            continue;
        }
        if mailbox.hidden.load(Ordering::Acquire) {
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            if presenter.capture_if_requested(ink, mailbox, &device, &queue, &mut canvas) {
                continue;
            }
            canvas.apply_hidden_commands(w, h, scale);
            continue;
        }

        frame_mark(FrameMark::Render);
        let _frame = Span::new(Stage::Frame);
        frame_mark(FrameMark::SceneBegin);
        let result = canvas.render(w, h, scale);
        frame_mark(FrameMark::SceneEnd);
        let Some(display) = result else { continue };
        if ink.canvas_viewport_snapshot().geometry_epoch != display.geometry_epoch
            || mailbox.hidden.load(Ordering::Acquire)
        {
            continue;
        }
        #[cfg(target_os = "linux")]
        presenter.show(ink, display, scale)?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        presenter.show(ink, mailbox, &device, &queue, &display, scale)?;
    }
    canvas.suspend();
    Ok(())
}
