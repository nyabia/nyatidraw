//! Windows render actor. The HWND thread never borrows GPU state or waits for
//! a live actor during normal drawing, saving, or close handling.
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{
    desktop_canvas::CanvasSurfaceRenderer,
    live_ink::{CloseStatus, LiveInkBridge},
};

const ACTIVATION_CAPACITY: usize = 8;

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
    activations: VecDeque<PathBuf>,
    #[cfg(feature = "gpui")]
    backdrop: Option<BackdropRequest>,
}

#[derive(Default)]
struct Controls {
    close: bool,
    reopen: bool,
    save_as: bool,
}

#[cfg(feature = "gpui")]
pub(crate) struct BackdropRequest {
    pub size: [u32; 2],
    pub scale: f64,
    pub epoch: u64,
    pub reply: async_channel::Sender<Result<image::Frame, String>>,
}

#[cfg(feature = "gpui")]
impl BackdropRequest {
    fn capture(&self, renderer: &mut CanvasSurfaceRenderer) -> Result<image::Frame, String> {
        let mut frame = renderer.canvas.overlay_viewport(self.size, self.scale)?;
        // The native present shader samples an opaque linear RGBA8 viewport;
        // sRGB surfaces encode RGB on write. GPUI wants those display bytes in BGRA.
        if renderer.config.format.is_srgb() {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            static ENCODE: std::sync::LazyLock<[u8; 256]> = std::sync::LazyLock::new(|| {
                std::array::from_fn(|i| {
                    (nyatidraw_tiles::color::linear_to_srgb(f64::from(i as u8) / 255.) * 255.)
                        .round() as u8
                })
            });
            let encode = &*ENCODE;
            for pixel in frame.pixels.chunks_exact_mut(4) {
                let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|c| encode[usize::from(c)]);
                pixel[..3].copy_from_slice(&[b, g, r]);
            }
        } else {
            for pixel in frame.pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        Ok(image::Frame::new(
            image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
                .expect("GPU readback supplies tightly packed four-channel pixels"),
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

    fn activate(&mut self, path: PathBuf) -> Result<(), String> {
        if self.retire || self.controls.close || self.activations.len() >= ACTIVATION_CAPACITY {
            return Err("파일 열기 요청이 가득 찼거나 종료 중입니다".into());
        }
        self.activations.push_back(path);
        self.wake = true;
        Ok(())
    }
}

struct Inner {
    pending: Mutex<Pending>,
    changed: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
    started: AtomicBool,
    finished: AtomicBool,
    surface_retired: AtomicBool,
    parent: Option<Weak<dyn Send + Sync>>,
    child: isize,
    live_ink: LiveInkBridge,
}

#[derive(Clone)]
pub(crate) struct RenderHost(Arc<Inner>);

/// Only VDOM-owned UI handles share this lease. HWND state and the actor do
/// not own it, so dropping the VDOM cannot create a parent/worker ownership cycle.
pub(crate) struct RenderLifetime(pub RenderHost);

impl Drop for RenderLifetime {
    fn drop(&mut self) {
        self.0.retire();
    }
}

impl RenderHost {
    pub(crate) fn new(
        parent: Option<Weak<dyn Send + Sync>>,
        child: isize,
        live_ink: LiveInkBridge,
    ) -> Self {
        Self(Arc::new(Inner {
            pending: Mutex::new(Pending::default()),
            changed: Condvar::new(),
            worker: Mutex::new(None),
            started: AtomicBool::new(false),
            finished: AtomicBool::new(true),
            surface_retired: AtomicBool::new(true),
            parent,
            child,
            live_ink,
        }))
    }

    /// Called during the root's initial render after `WebView` construction.
    /// Browser DOM mount and mutation acknowledgement have not yet been proven.
    pub(crate) fn start(&self) {
        if self.0.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let parent = match &self.0.parent {
            Some(anchor) => match anchor.upgrade() {
                Some(parent) => Some(parent),
                None => return,
            },
            None => None,
        };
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
                // Keep this anchor outside the catch boundary. Every surface,
                // including one unwound by startup/render failure, drops first.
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
                drop(parent);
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
    #[cfg(feature = "gpui")]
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

    pub(crate) fn activate(&self, path: PathBuf) -> Result<(), String> {
        let mut pending = self
            .0
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.activate(path)?;
        drop(pending);
        self.0.changed.notify_one();
        Ok(())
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

    #[cfg(feature = "legacy-ui")]
    #[cfg_attr(
        feature = "gpui",
        allow(dead_code, reason = "Only the legacy shell uses this adapter.")
    )]
    pub(crate) fn exit_ready(&self) -> bool {
        self.retire();
        self.finished()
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

fn run(inner: &Inner) {
    use windows::Win32::Foundation::HWND;
    println!(
        "desktop-render event=worker-started thread={:?} hwnd-owner=different-thread",
        thread::current().id()
    );
    let hwnd = HWND(inner.child as *mut std::ffi::c_void);
    let mut renderer = match CanvasSurfaceRenderer::new(hwnd, inner.live_ink.clone()) {
        Ok(renderer) => renderer,
        Err(error) => {
            inner.live_ink.publish_workspace_error(error);
            inner.live_ink.publish_close_status(CloseStatus::Failed {
                project_saved: false,
                project_path: String::new(),
            });
            return;
        }
    };
    let mut closing = false;
    loop {
        let mut pending = inner
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !pending.wake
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
            pending = inner
                .changed
                .wait_timeout(pending, Duration::from_millis(20))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        let work = pending.take_batch();
        drop(pending); // GPU, project and HWND operations never hold this lock.
        let _frame_batch = crate::performance::FrameBatch::begin(
            work.retire
                || work.controls.close
                || work.controls.reopen
                || work.controls.save_as
                || !work.activations.is_empty(),
        );
        renderer.resize_geometry(work.geometry);
        if work.controls.save_as
            && let Some(path) = inner.live_ink.take_save_as()
            && let Err(error) = renderer.save_as(path)
        {
            inner.live_ink.finish_save_as();
            inner.live_ink.publish_activation_notice(error);
        }
        for path in work.activations {
            if let Err(error) = renderer.activate_project(path) {
                inner.live_ink.publish_activation_notice(error);
            }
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
            renderer.canvas.poll_close();
            if work.wake
                && let Err(error) = renderer.present_retained_frame()
            {
                inner.live_ink.publish_workspace_error(error);
            }
        } else {
            #[cfg(feature = "gpui")]
            if let Some(request) = work.backdrop
                && !work.geometry.visible
                && request.epoch == inner.live_ink.project_epoch()
                && !request.reply.is_closed()
            {
                renderer.canvas.poll_save_as(&renderer.device, &renderer.queue);
                let result = request.capture(&mut renderer);
                if request.reply.try_send(result).is_ok() {
                    inner.live_ink.notify_ui();
                }
                continue;
            }
            if let Err(error) = renderer.render() {
                inner.live_ink.publish_workspace_error(error);
            }
        }
    }
    // Explicit retirement ordering is part of the raw surface safety contract.
    drop(renderer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_actor_batches_preserve_activation_order_and_retirement() {
        // Product risk: coalesced frame wakes must not discard accepted file
        // transitions or reopen a retired actor for a later document.
        let mut pending = Pending::default();
        for index in 0..ACTIVATION_CAPACITY {
            pending
                .activate(PathBuf::from(format!("{index}.ntdr")))
                .unwrap();
        }
        assert!(pending.activate("overflow.ntdr".into()).is_err());
        let batch = pending.take_batch();
        assert!(batch.wake);
        assert!(!pending.wake);
        for (index, path) in batch.activations.iter().enumerate() {
            assert_eq!(path, &PathBuf::from(format!("{index}.ntdr")));
        }
        // A wake arriving while the prior batch executes remains a new batch.
        pending.wake = true;
        pending.controls.close = true;
        pending.retire = true;
        let closing = pending.take_batch();
        assert!(closing.wake && closing.controls.close && closing.retire);
        assert!(pending.retire);
        assert!(pending.activate("late.ntdr".into()).is_err());
    }
}
