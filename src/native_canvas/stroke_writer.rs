use super::{HeadlessStrokeSession, LayerTree, ProjectDb};
use super::{LiveInkBridge, ProjectSink, Receiver, WorkerRequest};
use nyatidraw_project::{ProjectCommitBatch, ProjectStructuralBatch};
use nyatidraw_project_redb::BrushWrite;

#[path = "stroke_saves.rs"]
mod stroke_saves;
pub(crate) use stroke_saves::SaveState;

pub(super) struct StrokeWriter<'db> {
    db: &'db ProjectDb,
    saves: Option<stroke_saves::StrokeSaves>,
}

impl<'db> StrokeWriter<'db> {
    pub(super) fn immediate(db: &'db ProjectDb) -> Self {
        Self { db, saves: None }
    }

    pub(super) fn new(sink: &'db ProjectSink, ink: &LiveInkBridge) -> Self {
        let db = sink.db();
        #[cfg(all(test, feature = "save-probe"))]
        if std::env::var("NYATIDRAW_PROBE_MODE").as_deref() == Ok("immediate") {
            return Self::immediate(db);
        }
        Self {
            db,
            saves: Some(stroke_saves::StrokeSaves::new(sink, ink)),
        }
    }

    pub(super) fn receive(
        &mut self,
        receiver: &Receiver<WorkerRequest>,
    ) -> Result<Option<WorkerRequest>, String> {
        if let Some(saves) = &mut self.saves {
            return saves.receive(receiver);
        }
        Ok(receiver.recv().ok())
    }

    pub(super) fn move_pending(
        &mut self,
        cursor: nyatidraw_project::ProjectHistoryCursor,
    ) -> Result<Option<super::TileSnapshot>, String> {
        self.saves
            .as_mut()
            .map_or(Ok(None), |saves| saves.move_cursor(cursor))
    }

    pub(super) fn accept_ink(
        &mut self,
        session: &mut HeadlessStrokeSession,
        batch: ProjectCommitBatch,
    ) -> Result<(), String> {
        if let Some(saves) = &mut self.saves {
            return saves.accept(session, BrushWrite::Ink(batch));
        }
        self.db.commit(&batch).map_err(|e| format!("project:{e}"))?;
        session
            .accept_committed(&batch)
            .map_err(|e| format!("session:{e:?}"))
    }

    pub(super) fn accept_pixels(
        &mut self,
        session: &mut HeadlessStrokeSession,
        batch: ProjectStructuralBatch,
        mask_tree: Option<&LayerTree>,
    ) -> Result<(), String> {
        if let Some(saves) = &mut self.saves {
            return saves.accept(session, BrushWrite::Pixels(batch));
        }
        match mask_tree {
            Some(tree) => self.db.commit_structural_with_layer_tree(&batch, tree),
            None => self.db.commit_structural(&batch),
        }
        .map_err(|e| format!("편집 기록 저장 실패: {e}"))?;
        session
            .accept_structural_change(&batch)
            .map_err(|e| format!("편집 기록 적용 실패: {e:?}"))
    }

    pub(super) fn buffered(&self) -> bool {
        self.saves.is_some()
    }

    pub(super) fn finish(self) -> Result<(), String> {
        if let Some(mut saves) = self.saves {
            return saves.flush();
        }
        Ok(())
    }
}
