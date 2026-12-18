use crate::{
    live_ink::{CloseStatus, LiveInkBridge, NativeInputIntent},
    native_canvas::SharedGpuCanvas,
};
use gpui_kit::{prelude::*, *};
use nyatidraw_editor_gpui::PenScroll;
use nyatidraw_input::{PointerPhase, StylusSample, ViewportTransform};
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

struct Frame {
    pixels: image::Frame,
    viewport: Option<ViewportTransform>,
    epoch: u64,
}

#[derive(Default)]
struct Mailbox {
    latest: Mutex<Option<Frame>>,
    reopen: AtomicBool,
    stopped: AtomicBool,
}

#[derive(Clone)]
pub(crate) struct DesktopCanvasHandle(Rc<Canvas>);
struct Canvas {
    ink: LiveInkBridge,
    scroll: PenScroll,
    pending: Arc<Mailbox>,
    wake: SyncSender<()>,
    displayed: RefCell<Option<Arc<RenderImage>>>,
    origin: Cell<Point<Pixels>>,
    visible: Cell<bool>,
    drag: Cell<Option<Drag>>,
    motion_trace: Option<RefCell<MotionTrace>>,
    sequence: Cell<u64>,
    clock: Instant,
}

#[derive(Clone, Copy)]
enum Drag {
    Draw(StylusSample),
    Pan(MouseButton, Point<Pixels>),
}

struct MotionTrace {
    backend: &'static str,
    last: Option<Point<Pixels>>,
    moves: u64,
    fractional: u64,
}

impl MotionTrace {
    fn new(window: &Window) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let backend = match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Wayland(_)) => "wayland",
            Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => "x11",
            Ok(RawWindowHandle::AppKit(_)) => "appkit",
            _ => "unknown",
        };
        Self {
            backend,
            last: None,
            moves: 0,
            fractional: 0,
        }
    }

    fn record(&mut self, phase: PointerPhase, position: Point<Pixels>, zoom: f64, scale: f64) {
        if phase == PointerPhase::Begin {
            self.last = Some(position);
            self.moves = 0;
            self.fractional = 0;
            return;
        }
        if let Some(previous) = self.last.replace(position)
            && position != previous
        {
            let delta = position - previous;
            self.moves += 1;
            // Ignore fixed-point conversion noise in diagnostics only.
            if [delta.x, delta.y].into_iter().any(|axis| {
                let distance = f32::from(axis);
                (distance - distance.round()).abs() >= 1.0 / 1024.0
            }) {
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
    }
}

impl DesktopCanvasHandle {
    pub(crate) fn create(ink: &LiveInkBridge, window: &Window) -> Result<Self, String> {
        let (wake, rx) = sync_channel(1);
        let notify = wake.clone();
        ink.set_redraw_notifier(Arc::new(move || {
            let _ = notify.try_send(());
        }));
        let pending = Arc::new(Mailbox::default());
        let worker = pending.clone();
        let bridge = ink.clone();
        std::thread::Builder::new()
            .name("nyatidraw-portable-render".into())
            .spawn(move || {
                if let Err(reason) = render_worker(&bridge, &worker, rx) {
                    worker.stopped.store(true, Ordering::Release);
                    bridge.publish_workspace_error(reason);
                    if bridge.is_closing() {
                        bridge.publish_close_status(CloseStatus::Ready);
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self(Rc::new(Canvas {
            ink: ink.clone(),
            scroll: PenScroll::default(),
            pending,
            wake,
            displayed: RefCell::default(),
            origin: Cell::default(),
            visible: Cell::new(true),
            drag: Cell::default(),
            motion_trace: std::env::var_os("NAYATI_MOUSE_INPUT_TRACE")
                .map(|_| RefCell::new(MotionTrace::new(window))),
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
                        buttons: Default::default(),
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

    pub(crate) fn set_visible(&self, visible: bool) {
        if self.0.visible.replace(visible) && !visible {
            self.0.end_drag(None);
        }
    }

    pub(crate) fn element(&self, window: &mut Window, _: &mut App) -> AnyElement {
        let state = &self.0;
        if !window.is_window_active() {
            state.end_drag(None);
        }
        let mut area = div().size_full().flex().flex_col().overflow_hidden();
        if let nyatidraw_api::WorkspaceProjection::Error { summary } =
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
        let draw = state.clone();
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
        let motion = state.clone();
        let wheel = state.clone();
        area.child(
            surface
                .on_mouse_move(move |e, _, _| motion.motion(e))
                .on_scroll(move |e, _, cx| {
                    wheel.wheel(e);
                    cx.stop_propagation();
                })
                .child(
                    canvas(
                        move |bounds, window, cx| draw.frame(bounds, window, cx),
                        |bounds, frame, window, _| {
                            if let Some(image) = frame {
                                if let Err(err) = window.paint_image(
                                    bounds,
                                    bounds,
                                    Corners::default(),
                                    image,
                                    0,
                                    false,
                                ) {
                                    eprintln!("canvas paint: {err}");
                                }
                            }
                        },
                    )
                    .size_full(),
                ),
        )
        .into_any_element()
    }
}

impl Canvas {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn frame(
        &self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let scale = window.scale_factor();
        let [w, h] = [bounds.size.width, bounds.size.height]
            .map(|v| (f32::from(v) * scale).round().max(1.) as u32);
        if self.origin.replace(bounds.origin) != bounds.origin {
            self.end_drag(None);
        }
        if self.ink.publish_canvas_surface(w, h, f64::from(scale)) {
            self.end_drag(None);
            self.ink.request_redraw();
        }
        let latest = self.pending.latest.lock().unwrap().take();
        if let Some(frame) = latest
            && frame.epoch == self.ink.canvas_viewport_snapshot().geometry_epoch
        {
            if let Some(v) = frame.viewport {
                let _ = self.ink.publish_renderer_view(
                    v.pan,
                    v.zoom,
                    v.rotation_radians,
                    v.mirrored_horizontal,
                    frame.epoch,
                );
            }
            let image = Arc::new(RenderImage::new([frame.pixels]));
            if let Some(old) = self.displayed.replace(Some(image)) {
                cx.drop_image(old, Some(window));
            }
        }
        self.displayed.borrow().clone()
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
                        buttons: Default::default(),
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
        if let Some(trace) = &self.motion_trace {
            trace
                .borrow_mut()
                .record(phase, position, view.zoom, view.scale);
        }
        let origin = self.origin.get();
        let Some(point) = transform.logical_to_document(nyatidraw_input::Point {
            x: f64::from(f32::from(position.x)) - f64::from(f32::from(origin.x)),
            y: f64::from(f32::from(position.y)) - f64::from(f32::from(origin.y)),
        }) else {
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
                    Default::default()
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
            legacy_mouse_end: false,
        };
        if self.ink.push_native_input(sample, intent).is_ok()
            && matches!(sample.phase, PointerPhase::Begin | PointerPhase::Move)
        {
            self.drag.set(Some(Drag::Draw(sample)));
        }
    }
}

fn render_worker(ink: &LiveInkBridge, mailbox: &Mailbox, rx: Receiver<()>) -> Result<(), String> {
    let instance = wgpu::Instance::default();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| e.to_string())?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|e| e.to_string())?;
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
        if let Some(display) = canvas.render(w, h, scale) {
            let readback = match canvas.read_display() {
                Ok(frame) => frame,
                Err(reason) => {
                    ink.publish_workspace_error(reason);
                    continue;
                }
            };
            mailbox.latest.lock().unwrap().replace(Frame {
                pixels: crate::native_canvas::display_frame(readback, true),
                viewport: display.viewport,
                epoch: display.geometry_epoch,
            });
            ink.notify_ui();
        }
    }
    canvas.suspend();
    Ok(())
}
