use std::{
    cell::{Cell, RefCell},
    future::{Future, poll_fn},
    rc::Rc,
    sync::{Arc, Mutex, Weak},
    task::{Poll, Waker},
};

use nyatidraw_paint_cpu::SelectionMask;
use nyatidraw_paint_gpu::{
    GpuInkReadback, GpuRoundDabPainter, LiveStrokeDisposition, LiveStrokeToken,
};
use nyatidraw_web_core::{BrushDab, TileKey, WebDocument, WebTool};

use super::{WebRenderer, check_failure, record_failure};

pub(super) struct ErrorScopes {
    validation: wgpu::ErrorScopeGuard,
    internal: wgpu::ErrorScopeGuard,
    memory: wgpu::ErrorScopeGuard,
}

impl ErrorScopes {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        Self {
            validation,
            internal,
            memory,
        }
    }

    pub(super) fn finish(self) -> impl Future<Output = Option<wgpu::Error>> {
        // Pop now, not when first polled: a cancel/new Begin can run before the
        // old Promise settles. Each stroke must own exactly its own scopes.
        let validation = self.validation.pop();
        let internal = self.internal.pop();
        let memory = self.memory.pop();
        async move {
            let validation = validation.await;
            let internal = internal.await;
            let memory = memory.await;
            validation.or(internal).or(memory)
        }
    }
}

#[derive(Default)]
struct PendingChecks {
    count: usize,
    waiters: Vec<Waker>,
}

#[derive(Clone, Default)]
pub(super) struct ValidationQueue(Rc<RefCell<PendingChecks>>);

impl ValidationQueue {
    pub(super) fn track(
        &self,
        scopes: ErrorScopes,
        operation: &'static str,
        failure: &Arc<Mutex<Option<String>>>,
    ) {
        let result = scopes.finish();
        let pending = Rc::clone(&self.0);
        let failure = Arc::clone(failure);
        pending.borrow_mut().count += 1;
        wasm_bindgen_futures::spawn_local(async move {
            if let Some(error) = result.await {
                // A failed copy, upload or backup can leave a disposable
                // texture containing valid-looking black/zero bytes. Do not
                // accept them or reuse this renderer as a source of truth.
                record_failure(&failure, format!("WebGPU {operation} failed: {error}"));
            }
            let waiters = {
                let mut pending = pending.borrow_mut();
                pending.count -= 1;
                if pending.count == 0 {
                    std::mem::take(&mut pending.waiters)
                } else {
                    Vec::new()
                }
            };
            for waker in waiters {
                waker.wake();
            }
        });
    }

    async fn settled(&self) {
        poll_fn(|cx| {
            let mut pending = self.0.borrow_mut();
            if pending.count == 0 {
                Poll::Ready(())
            } else {
                if !pending
                    .waiters
                    .iter()
                    .any(|waker| waker.will_wake(cx.waker()))
                {
                    pending.waiters.push(cx.waker().clone());
                }
                Poll::Pending
            }
        })
        .await;
    }
}

#[derive(Clone, Copy)]
enum InkMode {
    Brush,
    Eraser,
    AlphaLocked,
}

struct CachedPainter {
    painter: GpuRoundDabPainter,
    selection: Option<Weak<SelectionMask>>,
    color: [u8; 4],
}

impl CachedPainter {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, mode: InkMode, color: [u8; 4]) -> Self {
        let painter = match mode {
            InkMode::Brush => GpuRoundDabPainter::new(device, queue, ink_color(color)),
            InkMode::Eraser => GpuRoundDabPainter::new_eraser(device, queue),
            InkMode::AlphaLocked => {
                GpuRoundDabPainter::new_alpha_locked(device, queue, ink_color(color))
            }
        };
        Self {
            painter,
            selection: None,
            color,
        }
    }

    fn set_stroke(
        &mut self,
        selection: Option<&super::SelectionGpu>,
        color: [u8; 4],
        mode: InkMode,
    ) {
        let selected = selection.map(|mask| Arc::downgrade(&mask.source));
        let unchanged = match (&self.selection, &selected) {
            (Some(before), Some(after)) => Weak::ptr_eq(before, after),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.painter
                .set_selection_mask(selection.map(|mask| &mask.gpu));
            self.selection = selected;
        }
        if !matches!(mode, InkMode::Eraser) && color != self.color {
            self.painter.set_brush_rgba(ink_color(color));
            self.color = color;
        }
    }
}

fn ink_color(srgb: [u8; 4]) -> [f32; 4] {
    // Convert premultiplied tile bytes to straight-alpha shader input.
    let [r, g, b, alpha] = nyatidraw_tiles::color::srgb8_to_linear_premultiplied(srgb);
    if alpha == 0 {
        return [0.0; 4];
    }
    let alpha = f32::from(alpha);
    [
        f32::from(r) / alpha,
        f32::from(g) / alpha,
        f32::from(b) / alpha,
        alpha / 255.0,
    ]
}

#[derive(Default)]
pub(super) struct InkSession {
    painters: [Option<CachedPainter>; 3],
    active: Option<ActiveInk>,
}

struct ActiveInk {
    token: LiveStrokeToken,
    mode: InkMode,
    phase: InkPhase,
}

enum InkPhase {
    Painting(ErrorScopes),
    Reading(Rc<Cell<ReadbackStatus>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadbackStatus {
    Reading,
    Ready,
    Cancelled,
}

#[derive(Default)]
struct MapCompletion {
    result: Option<Result<(), wgpu::BufferAsyncError>>,
    waker: Option<Waker>,
}

pub(crate) struct TileReadback {
    packed: GpuInkReadback,
    mapped: Option<Rc<RefCell<MapCompletion>>>,
    status: Rc<Cell<ReadbackStatus>>,
    validation: ValidationQueue,
    failure: Arc<Mutex<Option<String>>>,
}

impl TileReadback {
    fn new(
        packed: GpuInkReadback,
        validation: &ValidationQueue,
        failure: &Arc<Mutex<Option<String>>>,
    ) -> Self {
        let mapped = packed.buffer().map(|buffer| {
            let completion = Rc::new(RefCell::new(MapCompletion::default()));
            let notify = Rc::clone(&completion);
            // BrowserWebGPU drives the callback; polling or blocking here
            // would prevent the browser from delivering the mapping Promise.
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let waker = {
                        let mut notify = notify.borrow_mut();
                        notify.result = Some(result);
                        notify.waker.take()
                    };
                    if let Some(waker) = waker {
                        waker.wake();
                    }
                });
            completion
        });
        Self {
            packed,
            mapped,
            status: Rc::new(Cell::new(ReadbackStatus::Reading)),
            validation: validation.clone(),
            failure: Arc::clone(failure),
        }
    }

    pub(crate) fn ticket(&self) -> Rc<Cell<ReadbackStatus>> {
        Rc::clone(&self.status)
    }

    pub(crate) async fn resolve(self) -> Result<Vec<(TileKey, Vec<u8>)>, String> {
        // Includes verified CPU-authoritative uploads issued before Begin as
        // well as validation of all live draws and the final buffer copy.
        self.validation.settled().await;
        check_failure(&self.failure)?;
        self.check_current()?;
        if let Some(mapped) = &self.mapped {
            poll_fn(|cx| {
                let mut mapped = mapped.borrow_mut();
                if let Some(result) = mapped.result.take() {
                    Poll::Ready(result)
                } else {
                    mapped.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await
            .map_err(|error| format!("Map WebGPU tiles: {error}"))?;
        }
        check_failure(&self.failure)?;
        self.check_current()?;
        let tiles = self
            .packed
            .into_tiles()
            .map_err(|error| format!("Read WebGPU tiles: {error:?}"))?;
        self.status.set(ReadbackStatus::Ready);
        Ok(tiles)
    }

    fn check_current(&self) -> Result<(), String> {
        if self.status.get() == ReadbackStatus::Cancelled {
            Err("WebGPU readback was cancelled".to_owned())
        } else {
            Ok(())
        }
    }
}

impl WebRenderer {
    pub(crate) fn ink_active(&self) -> bool {
        self.ink.active.is_some()
    }

    pub(crate) fn begin_ink(&mut self, doc: &WebDocument) -> Result<(), String> {
        self.check_device()?;
        if self.ink_active() {
            return Err("WebGPU ink is already active".to_owned());
        }
        let layer = doc.display_active_layer();
        let alpha_locked = doc
            .render_layers()
            .raster(layer)
            .ok_or("WebGPU ink target is not a visible raster")?
            .alpha_locked;
        let mode = if doc.tool() == WebTool::Eraser {
            InkMode::Eraser
        } else if alpha_locked {
            InkMode::AlphaLocked
        } else {
            InkMode::Brush
        };
        let scopes = ErrorScopes::new(&self.device);
        let setup = self.sync_selection(doc.selection()).and_then(|()| {
            let color = doc.foreground();
            let cached = self.ink.painters[mode as usize]
                .get_or_insert_with(|| CachedPainter::new(&self.device, &self.queue, mode, color));
            cached.set_stroke(self.selection.as_ref(), color, mode);
            let token = self
                .scene
                .begin_live_stroke(layer)
                .map_err(|error| format!("Begin WebGPU ink: {error:?}"))?;
            let configured = if let Some((mask, color)) = doc.ink_mask() {
                self.scene.set_mask_brush(
                    token,
                    mask,
                    color,
                    doc.tool() == WebTool::Eraser,
                    self.selection.as_ref().map(|m| &m.gpu),
                )
            } else if let Some(effect) = doc.ink_effect() {
                self.scene.set_brush_effect(token, effect, alpha_locked)
            } else {
                Ok(())
            };
            if let Err(error) = configured {
                let _ = self
                    .scene
                    .finish_live_stroke(token, LiveStrokeDisposition::Cancel);
                return Err(format!("Configure WebGPU ink: {error:?}"));
            }
            Ok(token)
        });
        match setup {
            Ok(token) => {
                self.ink.active = Some(ActiveInk {
                    token,
                    mode,
                    phase: InkPhase::Painting(scopes),
                });
                Ok(())
            }
            Err(error) => {
                self.validation.track(scopes, "ink setup", &self.failure);
                Err(error)
            }
        }
    }

    pub(crate) fn paint_ink(
        &mut self,
        settled: &[BrushDab],
        preview: &[BrushDab],
    ) -> Result<(), String> {
        self.check_device()?;
        let active = self.ink.active.as_mut().ok_or("WebGPU ink is not active")?;
        if !matches!(active.phase, InkPhase::Painting(_)) {
            return Err("WebGPU ink is waiting for readback".to_owned());
        }
        let painter = &mut self.ink.painters[active.mode as usize]
            .as_mut()
            .expect("active ink has a painter")
            .painter;
        if !settled.is_empty() {
            self.scene
                .apply_live_dabs(painter, active.token, settled)
                .map_err(|error| format!("Apply WebGPU ink: {error:?}"))?;
        }
        if !preview.is_empty() || settled.is_empty() {
            self.scene
                .preview_live_dabs(painter, active.token, preview)
                .map_err(|error| format!("Preview WebGPU ink: {error:?}"))?;
        }
        Ok(())
    }

    pub(crate) fn read_ink(&mut self) -> Result<TileReadback, String> {
        self.check_device()?;
        let active = self.ink.active.as_mut().ok_or("WebGPU ink is not active")?;
        if !matches!(active.phase, InkPhase::Painting(_)) {
            return Err("WebGPU ink is already waiting for readback".to_owned());
        }
        self.scene
            .discard_live_preview(active.token)
            .map_err(|error| format!("Discard WebGPU preview: {error:?}"))?;
        let packed = self
            .scene
            .copy_live_ink(active.token)
            .map_err(|error| format!("Copy WebGPU ink: {error:?}"))?;
        let readback = TileReadback::new(packed, &self.validation, &self.failure);
        let InkPhase::Painting(scopes) =
            std::mem::replace(&mut active.phase, InkPhase::Reading(readback.ticket()))
        else {
            unreachable!("ink phase checked before copy")
        };
        self.validation.track(scopes, "ink readback", &self.failure);
        Ok(readback)
    }

    pub(crate) fn read_adjustment(&mut self) -> Result<TileReadback, String> {
        self.check_device()?;
        self.checked_update("adjustment readback", |renderer| {
            let packed = renderer.scene.copy_adjustment_preview()?;
            Ok(TileReadback::new(
                packed,
                &renderer.validation,
                &renderer.failure,
            ))
        })
    }

    pub(crate) fn cancel_ink(&mut self) -> Result<(), String> {
        let Some(active) = self.ink.active.take() else {
            return Ok(());
        };
        let scopes = match active.phase {
            InkPhase::Painting(scopes) => scopes,
            InkPhase::Reading(status) => {
                status.set(ReadbackStatus::Cancelled);
                ErrorScopes::new(&self.device)
            }
        };
        // A queued packed readback owns its copy. Restoring textures here does
        // not rewrite that copy, and its status prevents a late acceptance.
        let result = self
            .scene
            .finish_live_stroke(active.token, LiveStrokeDisposition::Cancel)
            .map(|_| ())
            .map_err(|error| format!("Cancel WebGPU ink: {error:?}"));
        self.validation.track(scopes, "ink rollback", &self.failure);
        result.and_then(|()| self.check_device())
    }

    pub(crate) fn commit_ink(&mut self, doc: &WebDocument) -> Result<(), String> {
        self.check_device()?;
        let active = self.ink.active.as_ref().ok_or("WebGPU ink is not active")?;
        if !matches!(&active.phase, InkPhase::Reading(status) if status.get() == ReadbackStatus::Ready)
        {
            return Err("Cannot commit WebGPU ink without a successful readback".to_owned());
        }
        self.scene
            .commit_materialized_ink(active.token, doc.snapshot())
            .map_err(|error| format!("Commit WebGPU ink: {error:?}"))?;
        self.ink.active = None;
        Ok(())
    }
}
