use std::{collections::VecDeque, rc::Rc};

use nyatidraw_web_core::{BrushDab, CanvasUpdate, InkBatch, StrokePoint};
use wasm_bindgen_futures::spawn_local;

use super::{Editor, Runtime};
use crate::{browser, gpu::InkReadback};

// Keep pointer transitions and shortcuts ordered across the end-of-stroke fence.
const MAX_PENDING_INPUTS: usize = 4096;
const MAX_BATCH_DABS: usize = 2048;

#[derive(Default)]
pub(super) struct Input {
    pub phase: String,
    pub x: f64,
    pub y: f64,
    pub pressure: f64,
    pub time: f64,
    pub is_pen: bool,
    pub flags: u8,
}

enum Pending {
    Pointer(Input),
    Command(Box<dyn FnOnce() -> Result<(), String>>),
}

#[derive(Default)]
pub(super) struct Ink {
    dabs: Vec<BrushDab>,
    fence: Option<Rc<()>>,
    pending: VecDeque<Pending>,
    interrupted: bool,
}

impl Ink {
    pub(super) fn closing(&self) -> bool {
        self.fence.is_some()
    }

    fn enqueue(&mut self, input: Pending) -> Result<(), String> {
        if self.pending.len() < MAX_PENDING_INPUTS {
            self.pending.push_back(input);
            return Ok(());
        }
        // Never commit a truncated stroke. Keep earlier, complete strokes in order.
        if matches!(input, Pending::Pointer(_)) {
            if let Some((i, "begin")) =
                self.pending
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(i, event)| {
                        let Pending::Pointer(pointer) = event else {
                            return None;
                        };
                        let phase = pointer.phase.as_str();
                        matches!(phase, "begin" | "end" | "cancel" | "overflow")
                            .then_some((i, phase))
                    })
            {
                self.pending.truncate(i);
            }
            self.interrupted = true;
        }
        Err("입력 대기열이 가득 차 새 입력을 중단했습니다. 다시 그려주세요.".into())
    }
}

impl Editor {
    pub(crate) fn ink_closing(&self) -> bool {
        self.read(|runtime| runtime.ink.closing()).unwrap_or(false)
    }

    pub(crate) fn after_ink(
        &self,
        command: impl FnOnce() -> Result<(), String> + 'static,
    ) -> Result<(), String> {
        self.runtime
            .peek()
            .borrow_mut()
            .as_mut()
            .ok_or("그림을 여는 중입니다.")?
            .ink
            .enqueue(Pending::Command(Box::new(command)))
    }

    pub(super) fn dispatch_input(&self, input: Input) {
        if let Some(runtime) = self.runtime.peek().borrow_mut().as_mut() {
            let ink = &mut runtime.ink;
            if ink.interrupted {
                if matches!(input.phase.as_str(), "move" | "end") {
                    return;
                }
                if input.phase == "begin" {
                    ink.interrupted = false;
                }
            }
            if ink.closing() {
                if let Err(error) = ink.enqueue(Pending::Pointer(input)) {
                    self.warn(error);
                }
                return;
            }
        }
        self.input(input);
    }

    pub(super) fn brush_input(
        &self,
        runtime: &mut Runtime,
        phase: &str,
        point: StrokePoint,
        mouse_grid: bool,
    ) -> Result<bool, String> {
        if phase == "begin" {
            runtime.flush_pending_uploads()?;
            runtime.renderer.reset_upload_cache();
        }
        if runtime.renderer.ink_active()
            || (phase == "begin" && runtime.document.supports_gpu_ink())
        {
            let batch = match phase {
                "begin" => runtime
                    .document
                    .begin_ink(point, runtime.viewport, mouse_grid),
                "end" => runtime.document.end_ink(point),
                _ => runtime.document.move_ink(point),
            }
            .map_err(|error| error.to_string())?;
            if phase == "begin" {
                runtime.renderer.begin_ink(&runtime.document)?;
            }
            let changed = batch.replace || !batch.dabs.is_empty();
            runtime.queue_ink(batch)?;
            if phase == "end" {
                runtime.flush_ink()?;
                let readback = runtime.renderer.read_ink()?;
                self.seal_ink(runtime, readback);
            }
            return Ok(changed);
        }

        let update = match phase {
            "begin" if mouse_grid => runtime.document.begin_mouse_stroke(point, runtime.viewport),
            "begin" => runtime
                .document
                .begin_stroke_at_scale(point, runtime.viewport.zoom),
            "end" => runtime.document.end_stroke(point),
            _ => runtime.document.move_stroke(point),
        }
        .map_err(|error| error.to_string())?;
        if phase != "move" || update.changed {
            runtime.apply_stroke(&update)?;
        }
        Ok(update.changed)
    }

    fn seal_ink(&self, runtime: &mut Runtime, readback: InkReadback) {
        let editor = Rc::downgrade(&self.0);
        let fence = Rc::new(());
        runtime.ink.fence = Some(Rc::clone(&fence));
        let started = browser::monotonic_now();
        spawn_local(async move {
            let tiles = readback.resolve().await;
            let Some(editor) = editor.upgrade().map(Editor) else {
                return;
            };
            let cell = editor.runtime.peek().clone();
            let result = {
                let mut borrow = cell.borrow_mut();
                let Some(runtime) = borrow.as_mut() else {
                    return;
                };
                if !runtime
                    .ink
                    .fence
                    .as_ref()
                    .is_some_and(|active| Rc::ptr_eq(active, &fence))
                {
                    return;
                }
                runtime.ink.fence = None;
                let result = tiles.and_then(|tiles| {
                    let mut update = runtime
                        .document
                        .accept_ink(tiles)
                        .map_err(|e| e.to_string())?;
                    runtime.renderer.commit_ink(&runtime.document)?;
                    // The active layer already contains the sealed GPU pixels.
                    update.dirty_tiles.clear();
                    runtime.apply_stroke(&update)
                });
                if result.is_err() {
                    // An undo queued for a failed stroke must not undo the previous one.
                    runtime.ink.pending.clear();
                    runtime.abort_brush().and(result)
                } else {
                    result
                }
            };
            browser::record_work("ink_seal", started);
            if let Err(error) = result {
                editor.warn(error);
            }
            editor.refresh();
            editor.redraw();
            editor.persist();
            loop {
                let next = cell
                    .borrow_mut()
                    .as_mut()
                    .filter(|r| !r.ink.closing())
                    .and_then(|r| r.ink.pending.pop_front());
                match next {
                    None => break,
                    Some(Pending::Pointer(input)) => editor.input(input),
                    Some(Pending::Command(command)) => {
                        if let Err(error) = command() {
                            editor.warn(error);
                        }
                    }
                }
            }
        });
    }
}

impl Runtime {
    fn queue_ink(&mut self, mut batch: InkBatch) -> Result<(), String> {
        if batch.replace {
            self.ink.dabs.clear();
            return self.renderer.paint_ink(&batch.dabs, true);
        }
        if self.ink.dabs.len() + batch.dabs.len() > MAX_BATCH_DABS {
            self.flush_ink()?;
        }
        if batch.dabs.len() >= MAX_BATCH_DABS {
            return self.renderer.paint_ink(&batch.dabs, false);
        }
        if self.ink.dabs.capacity() == 0 {
            self.ink.dabs = batch.dabs;
        } else {
            self.ink.dabs.append(&mut batch.dabs);
        }
        Ok(())
    }

    pub(super) fn flush_ink(&mut self) -> Result<(), String> {
        if !self.ink.dabs.is_empty() {
            self.renderer.paint_ink(&self.ink.dabs, false)?;
            self.ink.dabs.clear();
        }
        Ok(())
    }

    pub(super) fn cancel_brush(&mut self) -> Result<CanvasUpdate, String> {
        self.ink.dabs.clear();
        self.pressure_mapper.clear();
        let update = self.document.cancel_stroke();
        self.renderer
            .cancel_ink()
            .inspect_err(|_| self.gpu_failed = true)?;
        Ok(update)
    }

    pub(super) fn abort_brush(&mut self) -> Result<(), String> {
        self.cancel_brush()?;
        self.renderer
            .sync_document(&self.document)
            .inspect_err(|_| self.gpu_failed = true)
    }
}
