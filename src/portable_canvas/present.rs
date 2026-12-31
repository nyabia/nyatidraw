use super::{DesktopCanvasHandle, Graphics, Mailbox, Placement, platform};
use crate::{
    gpui_host::backdrop,
    live_ink::LiveInkBridge,
    native_canvas::{RenderedCanvas, SharedGpuCanvas},
    picker_overlay::PickerOverlay,
    texture_presenter::{Backdrop, BackdropRequest, CanvasFrame, TexturePresenter},
};
use gpui_kit::{App, IntoElement, Styled, Window, canvas};
#[cfg(target_os = "ios")]
use gpui_kit::{HitboxBehavior, PinchEvent, TouchDragEvent, TouchPhase};
use nyatidraw_input::ViewportTransform;
use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
pub(super) struct SurfaceState {
    latest: Mutex<Option<(u64, Option<ViewportTransform>)>>,
    backdrop: Mutex<Option<BackdropRequest>>,
    surface_lost: AtomicBool,
    replacement: Mutex<Option<Result<wgpu::Surface<'static>, String>>>,
    transparent: AtomicBool,
    visible_rects: Mutex<Option<Arc<[[u32; 4]]>>>,
    present: Mutex<()>,
}

impl SurfaceState {
    pub(super) fn release_replacement(&self) {
        self.replacement.lock().unwrap().take();
    }

    pub(super) fn publish_view(&self, ink: &LiveInkBridge) {
        if let Some((epoch, Some(view))) = self.latest.lock().unwrap().take() {
            let _ = ink.publish_renderer_view(
                view.pan,
                view.zoom,
                view.rotation_radians,
                view.mirrored_horizontal,
                epoch,
            );
        }
    }
}

pub(super) struct View {
    instance: wgpu::Instance,
    child: RefCell<platform::Child>,
    backdrop: RefCell<backdrop::Backdrop>,
}

pub(super) struct Target {
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
}

impl View {
    pub(super) fn new(
        _: &LiveInkBridge,
        window: &Window,
        _: &App,
    ) -> Result<(Self, Target), String> {
        let instance = wgpu::Instance::default();
        let (child, surface) = platform::Child::new(window, &instance)?;
        Ok((
            Self {
                instance: instance.clone(),
                child: RefCell::new(child),
                backdrop: RefCell::default(),
            },
            Target { instance, surface },
        ))
    }

    pub(super) fn position(
        &self,
        window: &Window,
        state: &SurfaceState,
        placement: Placement,
        moved: bool,
    ) -> bool {
        if state.surface_lost.swap(false, Ordering::AcqRel) {
            let replacement =
                platform::Child::new(window, &self.instance).map(|(child, surface)| {
                    child.position(placement);
                    self.child.replace(child);
                    surface
                });
            *state.replacement.lock().unwrap() = Some(replacement);
            true
        } else {
            if moved {
                self.child.borrow().position(placement);
            }
            moved
        }
    }

    pub(super) fn hide(&self, state: &SurfaceState) {
        let _present = state
            .present
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.child.borrow().hide();
    }
}

impl Target {
    pub(super) fn open(self, mailbox: &Mailbox) -> Result<(Graphics, Output), String> {
        let Self { instance, surface } = self;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            #[cfg(target_os = "ios")]
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let output = Output::new(&adapter, &device, surface, mailbox)?;
        Ok((
            Graphics {
                adapter,
                device,
                queue,
            },
            output,
        ))
    }
}

impl DesktopCanvasHandle {
    pub(crate) fn request_backdrop(&self, request: BackdropRequest) {
        self.0
            .pending
            .surface
            .backdrop
            .lock()
            .unwrap()
            .replace(request);
        self.0.ink.request_redraw();
    }

    pub(crate) fn clips_live_overlays(&self) -> bool {
        self.0.pending.surface.transparent.load(Ordering::Acquire)
    }

    pub(crate) fn overlay_geometry(&self) -> Option<[f64; 5]> {
        let place = self.0.placement.get()?;
        let [x, y] = place.origin;
        let [w, h] = place.size;
        Some([x, y, w, h, place.scale].map(f64::from))
    }

    pub(crate) fn set_overlay_clip(&self, clip: Option<(i32, i32, &[[i32; 4]])>) -> bool {
        if !self.clips_live_overlays() {
            return clip.is_none();
        }
        let rects = clip.map(|(w, h, holes)| visible_rects(w, h, holes));
        *self.0.pending.surface.visible_rects.lock().unwrap() = rects.map(Into::into);
        self.0.ink.request_redraw();
        true
    }
}

pub(super) fn element(draw: DesktopCanvasHandle) -> impl IntoElement {
    #[cfg(target_os = "ios")]
    let touch = draw.0.clone();
    canvas(
        move |bounds, window, cx| {
            let state = &draw.0;
            state.frame(bounds, window);
            #[cfg(target_os = "ios")]
            state
                .touch
                .hitbox
                .replace(Some(window.insert_hitbox(bounds, HitboxBehavior::Normal)));
            let mut backdrop = state.output.backdrop.borrow_mut();
            if state.visible.get() {
                backdrop.clear(window, cx);
                None
            } else {
                backdrop.prepaint(bounds, &draw, &state.ink, window, cx)
            }
        },
        move |bounds, frame, window, cx| {
            #[cfg(target_os = "ios")]
            register_touch(&touch, window);
            backdrop::paint(bounds, frame, window, cx)
        },
    )
    .size_full()
}

#[cfg(target_os = "ios")]
fn register_touch(touch: &std::rc::Rc<super::Canvas>, window: &mut Window) {
    let canvas = touch.clone();
    let pinching = touch.clone();
    window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
        if !phase.bubble() {
            return;
        }
        match event.phase {
            TouchPhase::Started => {
                if window.default_prevented() || canvas.input_blocked.get() || !canvas.visible.get()
                {
                    return;
                }
                let started_on_canvas = canvas
                    .touch
                    .hitbox
                    .borrow()
                    .as_ref()
                    .is_some_and(|hitbox| hitbox.is_hovered_at(event.start_position, window));
                if !started_on_canvas {
                    return;
                }
                window.prevent_default();
                cx.stop_propagation();
                canvas.touch.active.set(true);
                canvas.start_touch(event.position, event.force);
            }
            TouchPhase::Moved => {
                if !canvas.touch.active.get() {
                    return;
                }
                cx.stop_propagation();
                canvas.move_touch(event.position, event.force);
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if !canvas.touch.active.replace(false) {
                    return;
                }
                cx.stop_propagation();
                canvas.end_touch(
                    event.position,
                    event.phase == TouchPhase::Cancelled,
                    event.force,
                );
            }
        }
    });
    window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
        if !phase.bubble() {
            return;
        }
        match event.phase {
            TouchPhase::Started => {
                if window.default_prevented()
                    || pinching.input_blocked.get()
                    || !pinching.visible.get()
                {
                    return;
                }
                let started_on_canvas = pinching
                    .touch
                    .hitbox
                    .borrow()
                    .as_ref()
                    .is_some_and(|hitbox| hitbox.is_hovered_at(event.position, window));
                if !started_on_canvas {
                    return;
                }
                window.prevent_default();
                cx.stop_propagation();
                pinching.start_pinch(event.position);
            }
            TouchPhase::Moved => {
                if !pinching.pinch_active() {
                    return;
                }
                cx.stop_propagation();
                pinching.move_pinch(event.position, event.delta);
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if !pinching.pinch_active() {
                    return;
                }
                cx.stop_propagation();
                pinching.end_pinch();
            }
        }
    });
}

pub(super) struct Output {
    surface: Option<wgpu::Surface<'static>>,
    presenter: TexturePresenter,
    picker: Option<PickerOverlay>,
    config: wgpu::SurfaceConfiguration,
    backdrop: Backdrop,
    last_view: Option<(u64, Option<ViewportTransform>)>,
}

impl Output {
    pub(super) fn new(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        surface: wgpu::Surface<'static>,
        mailbox: &Mailbox,
    ) -> Result<Self, String> {
        let mut config = surface
            .get_default_config(adapter, 0, 0)
            .ok_or("캔버스를 표시할 수 있는 GPU가 없습니다.")?;
        let caps = surface.get_capabilities(adapter);
        if let Some(format) = caps.formats.iter().find(|f| f.has_srgb_suffix()) {
            config.format = *format;
        }
        if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            config.present_mode = wgpu::PresentMode::Mailbox;
        }
        config.desired_maximum_frame_latency = 1;
        if let Some(mode) = [
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
        ]
        .into_iter()
        .find(|mode| caps.alpha_modes.contains(mode))
        {
            config.alpha_mode = mode;
            mailbox.surface.transparent.store(true, Ordering::Release);
        }
        Ok(Self {
            presenter: TexturePresenter::new(device, config.format),
            surface: Some(surface),
            picker: None,
            config,
            backdrop: Backdrop::default(),
            last_view: None,
        })
    }

    pub(super) fn capture_if_requested(
        &self,
        ink: &LiveInkBridge,
        mailbox: &Mailbox,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        canvas: &mut SharedGpuCanvas,
    ) -> bool {
        let Some(request) = mailbox.surface.backdrop.lock().unwrap().take() else {
            return false;
        };
        if request.epoch != ink.project_epoch() || request.reply.is_closed() {
            return false;
        }
        let result = canvas
            .overlay_viewport(request.size, request.scale)
            .and_then(|frame| self.backdrop.capture(device, queue, &frame));
        if request.reply.try_send(result).is_ok() {
            ink.notify_ui();
        }
        true
    }

    pub(super) fn show(
        &mut self,
        ink: &LiveInkBridge,
        mailbox: &Mailbox,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        display: &RenderedCanvas,
        scale: f64,
    ) -> Result<bool, String> {
        use crate::performance::{FrameMark, Span, Stage, frame_mark};
        use wgpu::CurrentSurfaceTexture as Frame;
        let replacing = self.surface.is_none();
        let surface = if let Some(surface) = &self.surface {
            surface
        } else {
            let Some(replacement) = mailbox.surface.replacement.lock().unwrap().take() else {
                return Ok(false);
            };
            self.config.width = 0;
            self.surface.insert(replacement?)
        };
        let size = display.texture.size();
        if size.width != self.config.width || size.height != self.config.height {
            self.config.width = size.width;
            self.config.height = size.height;
            surface.configure(device, &self.config);
        }
        let acquire = Span::new(Stage::SurfaceAcquire);
        frame_mark(FrameMark::AcquireBegin);
        let result = surface.get_current_texture();
        frame_mark(FrameMark::AcquireEnd);
        drop(acquire);
        let frame = match result {
            Frame::Success(frame) | Frame::Suboptimal(frame) => frame,
            Frame::Lost if replacing => return Err("GPU 표시 화면을 복구할 수 없습니다.".into()),
            Frame::Lost => {
                // Release the surface before the UI thread replaces its native child.
                self.surface = None;
                mailbox.surface.surface_lost.store(true, Ordering::Release);
                ink.notify_ui();
                return Ok(false);
            }
            Frame::Outdated => {
                self.config.width = 0;
                ink.request_redraw();
                return Ok(false);
            }
            Frame::Timeout => {
                ink.request_redraw();
                return Ok(false);
            }
            Frame::Occluded => return Ok(false),
            Frame::Validation => return Err("GPU 표시 화면의 설정이 잘못되었습니다.".into()),
        };
        let present = Span::new(Stage::SurfacePresent);
        frame_mark(FrameMark::PresentBegin);
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let visible = mailbox.surface.visible_rects.lock().unwrap().clone();
        self.presenter.present_canvas(
            device,
            queue,
            &view,
            &mut CanvasFrame {
                display,
                ink,
                picker: &mut self.picker,
                origin: [0, 0],
                visible_rects: visible.as_deref(),
                scale,
            },
        );
        let guard = mailbox
            .surface
            .present
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if mailbox.hidden.load(Ordering::Acquire)
            || ink.canvas_viewport_snapshot().geometry_epoch != display.geometry_epoch
        {
            return Ok(false);
        }
        queue.present(frame);
        drop(guard);
        frame_mark(FrameMark::PresentEnd);
        drop(present);
        crate::performance::presented();
        if let Some(timing) = display.history_timing {
            timing.presented();
        }
        let key = (display.geometry_epoch, display.viewport);
        if self.last_view != Some(key) {
            self.last_view = Some(key);
            mailbox.surface.latest.lock().unwrap().replace(key);
            ink.notify_ui();
        }
        Ok(true)
    }
}

#[allow(clippy::cast_sign_loss)]
pub(super) fn visible_rects(width: i32, height: i32, holes: &[[i32; 4]]) -> Vec<[u32; 4]> {
    let mut visible = vec![[0, 0, width, height]];
    let mut next = Vec::new();
    for &[x0, y0, x1, y1] in holes {
        for [l, t, r, b] in visible.drain(..) {
            let (left, top, right, bottom) = (l.max(x0), t.max(y0), r.min(x1), b.min(y1));
            if left >= right || top >= bottom {
                next.push([l, t, r, b]);
                continue;
            }
            next.extend(
                [
                    [l, t, r, top],
                    [l, bottom, r, b],
                    [l, top, left, bottom],
                    [right, top, r, bottom],
                ]
                .into_iter()
                .filter(|[x, y, x_end, y_end]| x < x_end && y < y_end),
            );
        }
        std::mem::swap(&mut visible, &mut next);
    }
    visible
        .into_iter()
        .map(|[l, t, r, b]| [l, t, r - l, b - t].map(|n| n as u32))
        .collect()
}
