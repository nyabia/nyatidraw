//! One transaction for consecutive brush edits with unchanged document metadata.
use super::{
    CommitControl, Durability, HISTORY, OBJECTS, ProjectDb, ProjectOpenError, ROOTS, RecordKind,
    SNAPSHOTS, STATE, STROKES, TileCheck, animation_history, decode_envelope, decode_project_head,
    encode_stroke_commit, load_root, store_history_position,
};
use nyatidraw_api::{HistoryOrigin, SnapshotId};
use nyatidraw_history::{HISTORY_LIMIT, HistoryNode, OperationRecord};
use nyatidraw_project::{
    ProjectCommitBatch, ProjectHead, ProjectHistoryCursor, ProjectStructuralBatch,
};
use nyatidraw_tiles::TileSnapshot;
use redb::ReadableTable;

#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "immutable brush batches in one bounded buffer"
)]
pub enum BrushWrite {
    Ink(ProjectCommitBatch),
    Pixels(ProjectStructuralBatch),
}

impl BrushWrite {
    #[must_use]
    pub fn head(&self) -> ProjectHead {
        match self {
            Self::Ink(b) => b.head(),
            Self::Pixels(b) => b.head(),
        }
    }

    #[must_use]
    pub fn cursor(&self) -> ProjectHistoryCursor {
        let head = self.head();
        ProjectHistoryCursor {
            snapshot_id: head.snapshot_id,
            history_head: Some(head.history_head),
            root: head.after_root,
        }
    }

    fn node(&self) -> &HistoryNode {
        match self {
            Self::Ink(b) => &b.history_node,
            Self::Pixels(b) => &b.history_node,
        }
    }

    #[must_use]
    pub fn before(&self) -> &TileSnapshot {
        match self {
            Self::Ink(b) => &b.before,
            Self::Pixels(b) => &b.before,
        }
    }

    #[must_use]
    pub fn after(&self) -> &TileSnapshot {
        match self {
            Self::Ink(b) => &b.materialized.after,
            Self::Pixels(b) => &b.after,
        }
    }

    fn follows(&self, previous: ProjectHead) -> bool {
        self.node().id.0 > previous.history_head.0
            && self.starts_at(ProjectHistoryCursor {
                snapshot_id: previous.snapshot_id,
                history_head: Some(previous.history_head),
                root: previous.after_root,
            })
    }

    fn starts_at(&self, cursor: ProjectHistoryCursor) -> bool {
        self.node().parent == cursor.history_head
            && self.before().root() == cursor.root
            && self.head().snapshot_id.0 > cursor.snapshot_id.0
            && match self {
                Self::Ink(batch) => batch.stroke.parent_snapshot == cursor.snapshot_id,
                Self::Pixels(_) => true,
            }
    }

    fn valid_transition(&self) -> bool {
        let node = self.node();
        if node.before_root != self.before().root().id || node.after_root != self.after().root().id
        {
            return false;
        }
        match self {
            Self::Ink(batch) => {
                batch.snapshot_id.0 > batch.stroke.parent_snapshot.0
                    && batch.stroke.before_root == batch.before.root()
                    && batch.materialized.before_root == batch.before.root()
                    && batch.materialized.commit_id == batch.stroke.id
                    && matches!(&node.operation, OperationRecord::Stroke {commit_id, recorded}
                        if *commit_id == batch.stroke.id && *recorded == batch.stroke.recorded)
            }
            Self::Pixels(_) => matches!(node.operation, OperationRecord::StructuralChange),
        }
    }
}

impl ProjectDb {
    /// Writes one linear run, optionally moving back to a retained position in the run or its parent.
    /// # Errors
    /// Rejects a broken chain, an invalid mask owner, or a failed durable write.
    pub fn commit_brush_run(
        &self,
        edits: &[BrushWrite],
        resume: Option<ProjectHistoryCursor>,
    ) -> Result<(), ProjectOpenError> {
        self.commit_run_inner(edits, resume, &CommitControl::Normal)
    }

    pub(super) fn commit_run_inner(
        &self,
        edits: &[BrushWrite],
        resume: Option<ProjectHistoryCursor>,
        control: &CommitControl,
    ) -> Result<(), ProjectOpenError> {
        let Some(first) = edits.first() else {
            if resume.is_some() {
                return Err(self.corrupt("resume position outside empty brush run"));
            }
            return Ok(());
        };
        let mut tx = self.db.begin_write().map_err(|e| self.io(e))?;
        tx.set_durability(Durability::Immediate)
            .map_err(|e| self.io(e))?;
        let parent = self
            .commit_parent_cursor()?
            .unwrap_or_else(|| ProjectHistoryCursor {
                snapshot_id: match first {
                    BrushWrite::Ink(batch) => batch.stroke.parent_snapshot,
                    BrushWrite::Pixels(_) => SnapshotId(0),
                },
                history_head: None,
                root: first.before().root(),
            });
        if !first.starts_at(parent) {
            return Err(self.corrupt("brush run does not extend its durable parent"));
        }
        if let Some(cursor) = resume
            && cursor != parent
            && !edits.iter().any(|edit| edit.cursor() == cursor)
        {
            return Err(self.corrupt("resume position outside brush run"));
        }
        let mut previous = None;
        let mut origin = HistoryOrigin::Editor;
        for edit in edits {
            self.validate_brush_edit(&tx, edit)?;
            if let Some(head) = previous
                && !edit.follows(head)
            {
                return Err(self.corrupt("brush edits do not form a continuous history"));
            }
            self.validate_mask_transition(edit.before(), edit.after(), None)?;
            let check = if previous.is_none() {
                TileCheck::First
            } else {
                TileCheck::Continuation
            };
            match edit {
                BrushWrite::Ink(b) => self.write_ink(&tx, b, check)?,
                BrushWrite::Pixels(b) => self.write_structure(
                    &tx,
                    b,
                    None,
                    None,
                    animation_history::TimelineChange::Inherit,
                    check,
                )?,
            }
            if edit.node().origin == HistoryOrigin::Assistant {
                origin = HistoryOrigin::Assistant;
            }
            previous = Some(edit.head());
        }
        if let Some(cursor) = resume {
            // Retain from the tip of this linear run before restoring an earlier undo cursor.
            self.retain_history(&tx)?;
            let mut state = tx.open_table(STATE).map_err(|e| self.io(e))?;
            if let Some(history_head) = cursor.history_head {
                let retained = tx
                    .open_table(SNAPSHOTS)
                    .map_err(|e| self.io(e))?
                    .get(cursor.snapshot_id.0.to_le_bytes().as_slice())
                    .map_err(|e| self.io(e))?
                    .is_some();
                if !retained {
                    return Err(self.corrupt("resume position expired"));
                }
                store_history_position(&mut state, cursor.snapshot_id, history_head, cursor.root)
                    .map_err(|e| self.io(e))?;
            } else {
                if self.read_initial_cursor(&state)? != Some(cursor) {
                    return Err(self.corrupt("resume position expired"));
                }
                state
                    .remove(super::CURRENT_SNAPSHOT)
                    .map_err(|e| self.io(e))?;
                state
                    .remove(super::CURRENT_HISTORY_CURSOR)
                    .map_err(|e| self.io(e))?;
            }
        }
        self.finish_commit(tx, control, origin)
    }

    fn validate_brush_edit(
        &self,
        tx: &redb::WriteTransaction,
        edit: &BrushWrite,
    ) -> Result<(), ProjectOpenError> {
        let head = edit.head();
        if !edit.valid_transition() {
            return Err(self.corrupt("brush edit transition mismatch"));
        }
        let history = tx.open_table(HISTORY).map_err(|e| self.io(e))?;
        let snapshots = tx.open_table(SNAPSHOTS).map_err(|e| self.io(e))?;
        if history
            .get(head.history_head.0.to_le_bytes().as_slice())
            .map_err(|e| self.io(e))?
            .is_some()
            || snapshots
                .get(head.snapshot_id.0.to_le_bytes().as_slice())
                .map_err(|e| self.io(e))?
                .is_some()
        {
            return Err(self.corrupt("brush edit reuses an existing snapshot or history node"));
        }
        Ok(())
    }

    /// Checks a failed save acknowledgement against the durable run and cursor.
    /// Nodes outside the 128-step retained history may have been evicted.
    ///
    /// # Errors
    /// Returns an error if persisted data cannot be read or validated.
    pub fn brush_run_committed(
        &self,
        edits: &[BrushWrite],
        resume: Option<ProjectHistoryCursor>,
    ) -> Result<bool, ProjectOpenError> {
        let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
            return Ok(resume.is_none());
        };
        let retained = &edits[edits.len().saturating_sub(HISTORY_LIMIT)..];
        let expected = resume.unwrap_or_else(|| last.cursor());
        let retained_parent = edits.len() <= HISTORY_LIMIT && first.starts_at(expected);
        if (!retained_parent && !retained.iter().any(|edit| edit.cursor() == expected))
            || edits.iter().any(|edit| !edit.valid_transition())
            || edits
                .windows(2)
                .any(|pair| !pair[1].follows(pair[0].head()))
        {
            return Ok(false);
        }
        let Some(state) = self.load_reopened()? else {
            return Ok(false);
        };
        if state.cursor_for_head(state.history().head()) != Some(expected) {
            return Ok(false);
        }

        let tx = self.db.begin_read().map_err(|e| self.io(e))?;
        let snapshots = tx.open_table(SNAPSHOTS).map_err(|e| self.corrupt(e))?;
        let strokes = tx.open_table(STROKES).map_err(|e| self.corrupt(e))?;
        let roots = tx.open_table(ROOTS).map_err(|e| self.corrupt(e))?;
        let objects = tx.open_table(OBJECTS).map_err(|e| self.corrupt(e))?;
        for (index, edit) in retained.iter().enumerate() {
            let expected_node = edit.node();
            let head = edit.head();
            let Some(node) = state.history().node(expected_node.id) else {
                return Ok(false);
            };
            let mut expected_node = expected_node.clone();
            // Retention may remove the first retained node's parent, but never
            // changes any other fields of the operation.
            if index == 0 && node.parent.is_none() && expected_node.parent.is_some() {
                if !state.cursor_for_head(None).is_some_and(|cursor| {
                    cursor.root == head.before_root
                        && match edit {
                            BrushWrite::Ink(batch) => {
                                cursor.snapshot_id == batch.stroke.parent_snapshot
                            }
                            BrushWrite::Pixels(_) => true,
                        }
                }) {
                    return Ok(false);
                }
                expected_node.parent = None;
            }
            if *node != expected_node {
                return Ok(false);
            }
            let Some(bytes) = snapshots
                .get(head.snapshot_id.0.to_le_bytes().as_slice())
                .map_err(|e| self.corrupt(e))?
            else {
                return Ok(false);
            };
            let record = decode_envelope(RecordKind::SnapshotHead, bytes.value())
                .map_err(|e| self.corrupt(e))?;
            if decode_project_head(&record.payload).map_err(|e| self.corrupt(e))? != head {
                return Ok(false);
            }
            if let BrushWrite::Ink(batch) = edit {
                let Some(bytes) = strokes
                    .get((batch.stroke.id.0).0.as_slice())
                    .map_err(|e| self.corrupt(e))?
                else {
                    return Ok(false);
                };
                let record = decode_envelope(RecordKind::StrokeCommit, bytes.value())
                    .map_err(|e| self.corrupt(e))?;
                if record.payload != encode_stroke_commit(&batch.stroke) {
                    return Ok(false);
                }
            }
            if index == 0 {
                load_root(&roots, &objects, head.before_root).map_err(|e| self.corrupt(e))?;
            }
            load_root(&roots, &objects, head.after_root).map_err(|e| self.corrupt(e))?;
        }
        Ok(true)
    }
}
