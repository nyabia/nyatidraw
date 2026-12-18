//! Windows render actor. The HWND thread never borrows GPU state or waits for
//! a live actor during normal drawing, saving, or close handling.
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{
    desktop_canvas::CanvasSurfaceRenderer,
    live_ink::{CloseStatus, LiveInkBridge},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Geometry {
    pub origin: [i32; 2],
    pub visible: bool,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub epoch: u64,
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            origin: [0, 0],
            visible: false,
            width: 1,
            height: 1,
            scale: 1.0,
            epoch: 0,
        }
    }
}

#[derive(Default)]
struct Pending {
    wake: bool,
    geometry: Geometry,
    controls: Controls,
    retire: bool,
    backdrop: Option<BackdropRequest>,
}

#[derive(Default)]
struct Controls {
    close: bool,
    reopen: bool,
    save_as: bool,
}

pub(crate) struct BackdropRequest {
    pub size: [u32; 2],
    pub scale: f64,
    pub epoch: u64,
    pub urgent: bool,
    pub input_serial: u64,
    pub reply: async_channel::Sender<Result<image::Frame, String>>,
}

impl BackdropRequest {
    fn capture(&self, renderer: &mut CanvasSurfaceRenderer) -> Result<image::Frame, String> {
        let frame = renderer.canvas.overlay_viewport(self.size, self.scale)?;
        Ok(crate::native_canvas::display_frame(
            frame,
            renderer.config.format.is_srgb(),
        ))
    }
}

impl Pending {
    fn take_batch(&mut self) -> Self {
        std::mem::replace(
            self,
            Self {
                geometry: self.geometry,
                retire: self.retire,
                ..Self::default()
            },
        )
    }
}

struct Inner {
    pending: Mutex<Pending>,
    changed: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
    started: AtomicBool,
    finished: AtomicBool,
    surface_retired: AtomicBool,
    child: isize,
    live_ink: LiveInkBridge,
}

#[derive(Clone)]
pub(crate) struct RenderHost(Arc<Inner>);

/// Only GPUI-owned handles share this lease; HWND state and the actor do not.
pub(crate) struct RenderLifetime(pub RenderHost);

impl Drop for RenderLifetime {
    fn drop(&mut self) {
        self.0.retire();
    }
}

impl RenderHost {
    pub(crate) fn new(child: isize, live_ink: LiveInkBridge) -> Self {
        Self(Arc::new(Inner {
            pending: Mutex::new(Pending::default()),
            changed: Condvar::new(),
            worker: Mutex::new(None),
            started: AtomicBool::new(false),
            finished: AtomicBool::new(true),
            surface_retired: AtomicBool::new(true),
            child,
            live_ink,
        }))
    }

    /// Starts the actor after the child HWND and the GPUI editor are constructed.
    pub(crate) fn start(&self) {
        if self.0.started.swap(true, Ordering::AcqRel) {
            return;
        }
        if self
            .0
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retire
        {
            return;
        }
        self.0.finished.store(false, Ordering::Release);
        self.0.surface_retired.store(false, Ordering::Release);
        let inner = self.0.clone();
        let result = thread::Builder::new()
            .name("nyatidraw-render".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&inner)));
                if result.is_err() {
                    inner.live_ink.publish_workspace_error(
                        "Render worker panicked; the project must be reopened".into(),
                    );
                    inner.live_ink.publish_close_status(CloseStatus::Failed {
                        project_saved: false,
                        project_path: String::new(),
                    });
                }
                crate::performance::flush("render");
                println!(
                    "desktop-render event=surface-retired thread={:?}",
                    thread::current().id()
                );
                inner.surface_retired.store(true, Ordering::Release);
                inner.finished.store(true, Ordering::Release);
                inner.live_ink.request_redraw();
            });
        match result {
            Ok(worker) => {
                *self
                    .0
                    .worker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(worker);
            }
            Err(error) => {
                self.0.finished.store(true, Ordering::Release);
                self.0.surface_retired.store(true, Ordering::Release);
                self.0
                    .live_ink
                    .publish_workspace_error(format!("Render worker could not start: {error}"));
            }
        }
    }

    fn update(&self, apply: impl FnOnce(&mut Pending)) {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        apply(&mut pending);
        pending.wake = true;
        drop(pending);
        self.0.changed.notify_one();
    }

    pub(crate) fn wake(&self) {
        self.update(|_| {});
    }
    pub(crate) fn geometry(&self, geometry: Geometry) {
        self.update(|pending| pending.geometry = geometry);
    }

    pub(crate) fn request_backdrop(&self, request: BackdropRequest) {
        self.update(|pending| pending.backdrop = Some(request));
    }

    pub(crate) fn close(&self) {
        self.update(|pending| pending.controls.close = true);
    }
    pub(crate) fn reopen(&self) {
        self.update(|pending| pending.controls.reopen = true);
    }
    pub(crate) fn save_as(&self) {
        self.update(|pending| pending.controls.save_as = true);
    }
    pub(crate) fn retire(&self) {
        self.0.live_ink.begin_retirement();
        self.update(|pending| pending.retire = true);
    }

    /// Never join until the OS thread has actually finished. The atomic also
    /// covers the not-yet-started and failed-spawn cases without a worker handle.
    pub(crate) fn finished(&self) -> bool {
        if !self.0.finished.load(Ordering::Acquire) {
            return false;
        }
        let mut worker = self
            .0
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
            return false;
        }
        if let Some(worker) = worker.take() {
            let _ = worker.join();
        }
        true
    }

    pub(crate) fn surface_retired(&self) -> bool {
        self.0.surface_retired.load(Ordering::Acquire)
    }

    pub(crate) fn finish_before_window_destruction(&self) {
        use windows::Win32::UI::WindowsAndMessaging::{
            MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_QS_SENDMESSAGE, PeekMessageW,
            QS_SENDMESSAGE,
        };
        if self.finished() {
            return;
        }
        self.retire();
        let mut message = MSG::default();
        while !self.finished() {
            // SAFETY: these calls service sent messages on the calling UI
            // thread. No queued application events are removed or dispatched.
            unsafe {
                MsgWaitForMultipleObjectsEx(None, 10, QS_SENDMESSAGE, MWMO_INPUTAVAILABLE);
                let _ = PeekMessageW(&raw mut message, None, 0, 0, PM_QS_SENDMESSAGE);
            }
        }
    }

    pub(crate) fn has_started(&self) -> bool {
        self.0.started.load(Ordering::Acquire)
    }
}

fn wait_for_batch(
    inner: &Inner,
    renderer: &CanvasSurfaceRenderer,
    closing: bool,
    prefetch: bool,
) -> Pending {
    let mut pending = inner
        .pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    while !pending.wake
        && !prefetch
        && !closing
        && !inner.live_ink.is_saving_as()
        && !renderer.canvas.has_pending_artwork()
    {
        pending = inner
            .changed
            .wait(pending)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    if !pending.wake {
        let delay = if prefetch
            && !closing
            && !inner.live_ink.is_saving_as()
            && !renderer.canvas.has_pending_artwork()
        {
            Duration::from_millis(500)
        } else {
            Duration::from_millis(20)
        };
        pending = inner
            .changed
            .wait_timeout(pending, delay)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
    // Drop the lock before the actor performs GPU, project or HWND operations.
    pending.take_batch()
}

fn create_renderer(inner: &Inner) -> Option<CanvasSurfaceRenderer> {
    use windows::Win32::Foundation::HWND;
    let hwnd = HWND(inner.child as *mut std::ffi::c_void);
    match CanvasSurfaceRenderer::new(hwnd, inner.live_ink.clone()) {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            inner.live_ink.publish_workspace_error(error);
            inner.live_ink.publish_close_status(CloseStatus::Failed {
                project_saved: false,
                project_path: String::new(),
            });
            None
        }
    }
}

fn run(inner: &Inner) {
    let Some(mut renderer) = create_renderer(inner) else {
        return;
    };
    println!(
        "desktop-render event=worker-started thread={:?} hwnd-owner=different-thread",
        thread::current().id()
    );
    render_loop(inner, &mut renderer);
    drop(renderer);
}

fn render_loop(inner: &Inner, renderer: &mut CanvasSurfaceRenderer) {
    let mut closing = false;
    let mut deferred_backdrop: Option<BackdropRequest> = None;
    let mut last_prefetch: Option<Instant> = None;
    loop {
        let work = wait_for_batch(inner, renderer, closing, deferred_backdrop.is_some());
        let _frame_batch = crate::performance::FrameBatch::begin(
            work.retire || work.controls.close || work.controls.reopen || work.controls.save_as,
        );
        renderer.resize_geometry(work.geometry);
        if work.controls.save_as
            && let Some(path) = inner.live_ink.take_save_as()
            && let Err(error) = renderer.save_as(path)
        {
            inner.live_ink.finish_save_as();
            inner.live_ink.publish_activation_notice(error);
        }
        if work.retire {
            // Apply all semantic requests accepted before admission stopped;
            // suspend then joins any close/save-as/artwork workers on this
            // actor thread while the UI continues pumping DXGI messages.
            // An existing close already drained admission. Repeating it on
            // the suspended canvas would republish a retained export failure
            // after the user acknowledged it and selected exit.
            if !closing {
                renderer.begin_close();
            }
            renderer.canvas.suspend();
            break;
        }
        if work.controls.reopen {
            renderer.clear_retained_frame();
            renderer
                .canvas
                .reopen_after_close_failure(&renderer.device, &renderer.queue);
            closing = inner.live_ink.is_closing();
            if !closing {
                println!("native-canvas event=close-reopened authority=durable-project");
            }
        }
        if work.controls.close {
            renderer.begin_close();
            closing = true;
        }
        if closing {
            deferred_backdrop = None;
            renderer.canvas.poll_close();
            if work.wake
                && let Err(error) = renderer.present_retained_frame()
            {
                inner.live_ink.publish_workspace_error(error);
            }
        } else {
            if work.backdrop.is_some() {
                deferred_backdrop = work.backdrop;
            }
            if deferred_backdrop.as_ref().is_some_and(|request| {
                request.epoch != inner.live_ink.project_epoch()
                    || request.reply.is_closed()
                    || (!request.urgent
                        && (!work.geometry.visible
                            || request.input_serial != inner.live_ink.backdrop_input_state().0))
            }) {
                deferred_backdrop = None;
            }
            let capture_ready = deferred_backdrop.as_ref().is_some_and(|request| {
                if request.urgent {
                    !work.geometry.visible
                } else {
                    !work.wake
                        && work.geometry.visible
                        && !renderer.canvas.has_pending_artwork()
                        && !inner.live_ink.is_saving_as()
                        && !inner.live_ink.backdrop_input_state().1
                        && last_prefetch.is_none_or(|last| last.elapsed() >= Duration::from_secs(3))
                }
            });
            if capture_ready && let Some(request) = deferred_backdrop.take() {
                renderer
                    .canvas
                    .poll_save_as(&renderer.device, &renderer.queue);
                let result = request.capture(renderer);
                if !request.urgent {
                    last_prefetch = Some(Instant::now());
                }
                if request.reply.try_send(result).is_ok() {
                    inner.live_ink.notify_ui();
                }
                continue;
            }
            if !work.wake
                && deferred_backdrop.is_some()
                && !renderer.canvas.has_pending_artwork()
                && !inner.live_ink.is_saving_as()
            {
                continue;
            }
            if let Err(error) = renderer.render() {
                inner.live_ink.publish_workspace_error(error);
            }
        }
    }
}
