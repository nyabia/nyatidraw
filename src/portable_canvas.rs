use crate::{
    gpui_host::backdrop,
    live_ink::{CloseStatus, LiveInkBridge, NativeInputIntent},
    native_canvas::SharedGpuCanvas,
    performance::{FrameBatch, FrameMark, Span, Stage, frame_mark},
    texture_presenter::BackdropRequest,
};
use gpui_kit::{
    AnyElement, App, Bounds, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, ScrollEvent, Window, canvas, div, prelude::*, px,
};
use nyatidraw_editor_gpui::PenScroll;
use nyatidraw_input::{PenButtons, PointerPhase, StylusSample, ViewportTransform};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
#[path = "portable_canvas/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "portable_canvas/macos.rs"]
mod platform;
#[path = "portable_canvas/present.rs"]
mod present;

#[derive(Clone, Copy, PartialEq)]
struct Placement {
    origin: [f32; 2],
    size: [f32; 2],
    scale: f32,
}

struct Frame {
    viewport: Option<ViewportTransform>,
    epoch: u64,
}

#[derive(Default)]
struct Mailbox {
    latest: Mutex<Option<Frame>>,
    backdrop: Mutex<Option<BackdropRequest>>,
    surface_lost: AtomicBool,
    replacement: Mutex<Option<Result<wgpu::Surface<'static>, String>>>,
    reopen: AtomicBool,
    stopped: AtomicBool,
    hidden: AtomicBool,
    present: Mutex<()>,
}

#[derive(Clone)]
pub(crate) struct DesktopCanvasHandle(Rc<Canvas>);
struct Canvas {
    ink: LiveInkBridge,
    instance: wgpu::Instance,
    scroll: PenScroll,
    pending: Arc<Mailbox>,
    wake: SyncSender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
    child: RefCell<platform::Child>,
    placement: Cell<Option<Placement>>,
    backdrop: RefCell<backdrop::Backdrop>,
    origin: Cell<Point<Pixels>>,
    visible: Cell<bool>,
    drag: Cell<Option<Drag>>,
    coordinates: PointerSpace,
    motion_trace: Option<RefCell<MotionTrace>>,
    integer_mouse: Cell<bool>,
    sequence: Cell<u64>,
    clock: Instant,
}

#[derive(Clone, Copy)]
enum Drag {
    Draw(StylusSample),
    Pan(MouseButton, Point<Pixels>),
}

#[derive(Clone, Copy)]
enum PointerSpace {
    Wayland,
    X11,
    AppKit,
    Other,
}

impl PointerSpace {
    fn new(window: &Window) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Wayland(_)) => Self::Wayland,
            Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => Self::X11,
            Ok(RawWindowHandle::AppKit(_)) => Self::AppKit,
            _ => Self::Other,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::AppKit => "appkit",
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
                Self::X11 => f64::from((v * scale as f32).round()),
                Self::Wayland => f64::from(v.round()) * scale,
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
            if [0, 1]
                .into_iter()
                .any(|axis| (position[axis] - previous[axis]).fract().abs() > f64::EPSILON)
            {
                self.fractional += 1;
            }
        }
        if phase == PointerPhase::End {
            eprintln!(
                "desktop-input event=mouse-motion backend={} zoom={zoom:.5} scale={scale:.3} moves={} fractional_moves={}",
                self.backend, self.moves, self.fractional
            );
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.pending.stopped.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
        // The renderer must release its surface before the native child is destroyed.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.pending.replacement.lock().unwrap().take();
    }
}

impl DesktopCanvasHandle {
    pub(crate) fn create(ink: &LiveInkBridge, window: &Window) -> Result<Self, String> {
        let instance = wgpu::Instance::default();
        let (child, surface) = platform::Child::new(window, &instance)?;
        let (wake, rx) = sync_channel(1);
        let notify = wake.clone();
        ink.set_redraw_notifier(Arc::new(move || {
            let _ = notify.try_send(());
        }));
        let pending = Arc::new(Mailbox::default());
        let worker = pending.clone();
        let bridge = ink.clone();
        let ui_instance = instance.clone();
        let renderer = std::thread::Builder::new()
            .name("nyatidraw-portable-render".into())
            .spawn(move || {
                if let Err(reason) = render_worker(&bridge, &worker, &rx, &instance, surface) {
                    worker.stopped.store(true, Ordering::Release);
                    bridge.publish_workspace_error(reason);
                    if bridge.is_closing() {
                        bridge.publish_close_status(CloseStatus::Ready);
                    }
                }
                crate::performance::flush("render");
            })
            .map_err(|e| e.to_string())?;
        let coordinates = PointerSpace::new(window);
        Ok(Self(Rc::new(Canvas {
            ink: ink.clone(),
            instance: ui_instance,
            scroll: PenScroll::default(),
            pending,
            wake,
            worker: Some(renderer),
            child: RefCell::new(child),
            placement: Cell::default(),
            backdrop: RefCell::default(),
            origin: Cell::default(),
            visible: Cell::new(true),
            drag: Cell::default(),
            coordinates,
            motion_trace: std::env::var_os("NAYATI_MOUSE_INPUT_TRACE").map(|_| {
                RefCell::new(MotionTrace {
                    backend: coordinates.name(),
                    last: None,
                    moves: 0,
                    fractional: 0,
                })
            }),
            integer_mouse: Cell::new(false),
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

    pub(crate) fn outlink(&self, link: std::sync::Arc<crate::outlink::Link>) -> Result<(), String> {
        self.0
            .ink
            .queue_transfer(crate::outlink::Transfer::Outlink(link))?;
        self.wake_for_command();
        Ok(())
    }

    pub(crate) fn install_close_handler(&self, window: &Window, cx: &App) {
        let handle = self.clone();
        window.on_window_should_close(cx, move |_, _| {
            let state = &handle.0;
            if state.pending.stopped.load(Ordering::Acquire)
                || state.ink.close_status() == CloseStatus::Ready
            {
                return true;
            }
            if let Some(Drag::Draw(last)) = state.drag.take() {
                state.send(
                    StylusSample {
                        phase: PointerPhase::End,
                        buttons: PenButtons::default(),
                        ..last
                    },
                    false,
                    false,
                );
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
        }
    }

    pub(crate) fn request_backdrop(&self, request: BackdropRequest) {
        self.0.pending.backdrop.lock().unwrap().replace(request);
        self.0.ink.request_redraw();
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let canvas = &self.0;
        let visible = visible && !canvas.ink.workspace_failed();
        if canvas.visible.replace(visible) == visible {
            return;
        }
        if !visible {
            canvas.end_drag(None);
            canvas.ink.set_brush_hover(None);
            canvas.pending.hidden.store(true, Ordering::Release);
            let _present = canvas
                .pending
                .present
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            canvas.child.borrow_mut().hide();
        }
        canvas.placement.set(None);
        canvas.ink.request_redraw();
    }

    pub(crate) fn element(&self, window: &mut Window, _: &mut App) -> AnyElement {
        let state = &self.0;
        if !window.is_window_active() {
            state.end_drag(None);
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
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let state = &draw.0;
                            state.frame(bounds, window);
                            let mut backdrop = state.backdrop.borrow_mut();
                            if state.visible.get() {
                                backdrop.clear(window, cx);
                                None
                            } else {
                                backdrop.prepaint(bounds, &draw, &state.ink, true, window, cx)
                            }
                        },
                        backdrop::paint,
                    )
                    .size_full(),
                ),
        )
        .into_any_element()
    }
}

impl Canvas {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn frame(&self, bounds: Bounds<Pixels>, window: &Window) {
        let scale = window.scale_factor();
        let [w, h] = [bounds.size.width, bounds.size.height]
            .map(|v| (f32::from(v) * scale).round().max(1.) as u32);
        if self.origin.replace(bounds.origin) != bounds.origin {
            self.end_drag(None);
        }
        let placement = Placement {
            origin: [bounds.origin.x, bounds.origin.y].map(f32::from),
            size: [bounds.size.width, bounds.size.height].map(f32::from),
            scale,
        };
        let replace = self.visible.get() && self.pending.surface_lost.swap(false, Ordering::AcqRel);
        if self.visible.get()
            && (self.placement.replace(Some(placement)) != Some(placement) || replace)
        {
            if replace {
                let replacement =
                    platform::Child::new(window, &self.instance).map(|(mut child, surface)| {
                        child.position(placement);
                        self.child.replace(child);
                        surface
                    });
                *self.pending.replacement.lock().unwrap() = Some(replacement);
            } else {
                self.child.borrow_mut().position(placement);
            }
            self.pending.hidden.store(false, Ordering::Release);
            self.ink.set_canvas_client_css_origin(Some([0., 0.]));
            self.ink.request_redraw();
        }
        if self.ink.publish_canvas_surface(w, h, f64::from(scale)) {
            self.end_drag(None);
            self.ink.request_redraw();
        }
        let latest = self.pending.latest.lock().unwrap().take();
        if let Some(frame) = latest
            && frame.epoch == self.ink.canvas_viewport_snapshot().geometry_epoch
            && let Some(v) = frame.viewport
        {
            let _ = self.ink.publish_renderer_view(
                v.pan,
                v.zoom,
                v.rotation_radians,
                v.mirrored_horizontal,
                frame.epoch,
            );
        }
    }

    fn start(&self, e: &MouseDownEvent) {
        if !self.visible.get() || self.drag.get().is_some() {
            return;
        }
        if e.button == MouseButton::Middle || self.ink.navigation_tool() {
            self.drag.set(Some(Drag::Pan(e.button, e.position)));
        } else {
            self.sample(
                e.position,
                PointerPhase::Begin,
                e.modifiers.alt,
                e.modifiers.shift,
            );
        }
    }

    fn release(&self, e: &MouseUpEvent) {
        if self.button() == Some(e.button) {
            self.end_drag(Some(e.position));
        }
    }

    fn button(&self) -> Option<MouseButton> {
        self.drag.get().map(|drag| match drag {
            Drag::Draw(_) => MouseButton::Left,
            Drag::Pan(button, _) => button,
        })
    }

    #[allow(clippy::cast_possible_truncation)]
    fn motion(&self, e: &MouseMoveEvent) {
        if !self.visible.get() {
            return;
        }
        if self.button() != e.pressed_button {
            self.end_drag(None);
            return;
        }
        let scale = self.ink.canvas_viewport_snapshot().scale;
        let physical = self.coordinates.physical(e.position, scale);
        let local = self.coordinates.local(physical, self.origin.get(), scale);
        self.ink
            .set_brush_hover(Some(local.map(|v| v.round() as i32)));
        match self.drag.get() {
            Some(Drag::Draw(_)) => self.sample(e.position, PointerPhase::Move, false, false),
            Some(Drag::Pan(button, previous)) => {
                let delta = e.position - previous;
                let _ = self
                    .ink
                    .push_native_viewport(nyatidraw_api::ViewportCommand::PanBy {
                        logical_x: f32::from(delta.x).round() as i32,
                        logical_y: f32::from(delta.y).round() as i32,
                    });
                self.drag.set(Some(Drag::Pan(button, e.position)));
            }
            None => {}
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn wheel(&self, e: &ScrollEvent) {
        if !self.visible.get() || self.drag.get().is_some() {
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

    fn end_drag(&self, position: Option<Point<Pixels>>) {
        if let Some(Drag::Draw(last)) = self.drag.take() {
            if let Some(position) = position {
                self.sample(position, PointerPhase::End, false, false);
            } else {
                self.send(
                    StylusSample {
                        phase: PointerPhase::Cancel,
                        buttons: PenButtons::default(),
                        ..last
                    },
                    false,
                    false,
                );
            }
        }
    }

    fn sample(&self, position: Point<Pixels>, phase: PointerPhase, alt: bool, shift: bool) {
        let view = self.ink.canvas_viewport_snapshot();
        let Some(transform) = view.window_viewport_transform() else {
            return;
        };
        let physical = self.coordinates.physical(position, view.scale);
        let integral = physical.iter().all(|v| v.fract().abs() < f64::EPSILON);
        self.integer_mouse
            .set(integral && (phase == PointerPhase::Begin || self.integer_mouse.get()));
        if let Some(trace) = &self.motion_trace {
            trace
                .borrow_mut()
                .record(phase, physical, view.zoom, view.scale);
        }
        let [x, y] = self
            .coordinates
            .local(physical, self.origin.get(), view.scale);
        let Some(point) = transform.window_to_document(nyatidraw_input::Point { x, y }) else {
            return;
        };
        self.send(
            StylusSample {
                sequence: 0,
                timestamp_ns: 0,
                device_id: u64::MAX,
                phase,
                position_document: point,
                pressure: 1.,
                tilt: None,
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
            alt,
            shift,
        );
    }

    fn send(&self, mut sample: StylusSample, alt: bool, shift: bool) {
        sample.sequence = self.sequence.get();
        self.sequence.set(sample.sequence.wrapping_add(1));
        sample.timestamp_ns = u64::try_from(self.clock.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let intent = NativeInputIntent {
            temporary_picker: alt,
            shift_at_begin: shift,
            integer_mouse_end: sample.phase == PointerPhase::End && self.integer_mouse.get(),
        };
        if self.ink.push_native_input(sample, intent).is_ok()
            && matches!(sample.phase, PointerPhase::Begin | PointerPhase::Move)
        {
            self.drag.set(Some(Drag::Draw(sample)));
        }
    }
}

fn render_worker(
    ink: &LiveInkBridge,
    mailbox: &Mailbox,
    rx: &Receiver<()>,
    instance: &wgpu::Instance,
    surface: wgpu::Surface<'static>,
) -> Result<(), String> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: Some(&surface),
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|e| e.to_string())?;
    let mut presenter = present::Output::new(&adapter, &device, surface)?;
    let mut last_view = None;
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
            if !presenter.capture_if_requested(ink, mailbox, &device, &queue, &mut canvas) {
                canvas.apply_hidden_commands(w, h, scale);
            }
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
            || !presenter.show(ink, mailbox, &device, &queue, &display, scale)?
        {
            continue;
        }
        let key = (display.geometry_epoch, display.viewport);
        if last_view != Some(key) {
            last_view = Some(key);
            mailbox.latest.lock().unwrap().replace(Frame {
                viewport: display.viewport,
                epoch: display.geometry_epoch,
            });
            ink.notify_ui();
        }
    }
    canvas.suspend();
    Ok(())
}
