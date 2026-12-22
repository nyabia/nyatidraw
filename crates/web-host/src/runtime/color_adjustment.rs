use std::{cell::Cell, rc::Rc};

use nyatidraw_api::{ColorAdjustment, ColorAdjustmentCommand as Adjustment, EditCommand};
use wasm_bindgen_futures::spawn_local;

use super::{Editor, Runtime};
use crate::gpu::{ReadbackStatus, TileReadback};

pub(super) enum State {
    Idle,
    Preview,
    Reading(Rc<Cell<ReadbackStatus>>),
}

impl Editor {
    pub(super) fn try_adjustment(&self, command: Adjustment) -> Result<(), String> {
        let preview = matches!(command, Adjustment::Preview(_));
        let begin = matches!(command, Adjustment::Begin | Adjustment::BeginLayer(_));
        let result = self.try_runtime_edit(false, |runtime| {
            if let Adjustment::Commit { generation } = command {
                let draft = runtime
                    .document
                    .color_adjustment_projection()
                    .filter(|draft| draft.can_commit && draft.generation == generation)
                    .ok_or("미리보기를 다시 갱신한 뒤 확정하세요.")?;
                if draft.adjustment != ColorAdjustment::default() {
                    let readback = runtime.renderer.read_adjustment().inspect_err(|_| {
                        runtime.document.invalidate_adjustment_preview();
                    })?;
                    self.seal_adjustment(runtime, generation, readback);
                    return Ok(None);
                }
            }
            let update = runtime
                .document
                .apply_edit(EditCommand::ColorAdjustment(command))
                .map_err(|error| error.to_string())?;
            if begin {
                runtime.adjustment = State::Preview;
            }
            if preview {
                runtime
                    .renderer
                    .stage_adjustment(&runtime.document)
                    .inspect_err(|_| {
                        runtime.document.invalidate_adjustment_preview();
                    })?;
                return Ok(None);
            }
            Ok(Some(update))
        });
        if result.is_err() {
            self.redraw();
        }
        result
    }

    fn seal_adjustment(&self, runtime: &mut Runtime, generation: u64, readback: TileReadback) {
        let editor = Rc::downgrade(&self.0);
        let ticket = readback.ticket();
        runtime.adjustment = State::Reading(Rc::clone(&ticket));
        spawn_local(async move {
            let tiles = readback.resolve().await;
            let Some(editor) = editor.upgrade().map(Editor) else {
                return;
            };
            let (result, committed) = {
                let cell = editor.runtime.peek().clone();
                let mut borrow = cell.borrow_mut();
                let Some(runtime) = borrow.as_mut() else {
                    return;
                };
                if !matches!(&runtime.adjustment, State::Reading(active) if Rc::ptr_eq(active, &ticket))
                {
                    return;
                }
                runtime.adjustment = State::Preview;
                let mut committed = false;
                let result = tiles.and_then(|tiles| {
                    let update = runtime
                        .document
                        .accept_adjustment(generation, tiles)
                        .map_err(|error| error.to_string())?;
                    committed = update.committed;
                    runtime.sync_edit(&update, false)
                });
                if result.is_err() {
                    runtime.document.invalidate_adjustment_preview();
                }
                (result, committed)
            };
            if let Err(error) = result {
                editor.warn(error);
            }
            editor.refresh();
            editor.redraw();
            if committed {
                editor.persist();
            }
        });
    }
}

impl Runtime {
    pub(crate) fn adjustment_pending(&self) -> bool {
        matches!(self.adjustment, State::Reading(_))
    }

    pub(super) fn end_adjustment(&mut self) -> bool {
        match std::mem::replace(&mut self.adjustment, State::Idle) {
            State::Idle => return false,
            State::Reading(ticket) => ticket.set(ReadbackStatus::Cancelled),
            State::Preview => {}
        }
        self.renderer.end_adjustment();
        true
    }

    pub(super) fn discard_failed_adjustment(&mut self) {
        if self.document.color_adjustment_projection().is_some() {
            self.end_adjustment();
            let _ = self
                .document
                .apply_edit(EditCommand::ColorAdjustment(Adjustment::Cancel));
        }
    }
}
