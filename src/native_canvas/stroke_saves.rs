use super::super::{
    Arc, HeadlessStrokeSession, Instant, JoinHandle, LiveInkBridge, Mutex, Ordering, PathBuf,
    ProjectDb, ProjectSink, Receiver, SyncSender, TileSnapshot, WorkerRequest, sync_channel,
    thread,
};
use nyatidraw_project::ProjectHistoryCursor;
use nyatidraw_project_redb::BrushWrite;
use std::{
    path::Path,
    sync::{
        atomic::AtomicU64,
        mpsc::{RecvTimeoutError, TryRecvError},
    },
    time::Duration,
};

const IDLE: Duration = Duration::from_secs(3);
const MAX_WAIT: Duration = Duration::from_secs(30);
const SAVE_BYTES: usize = 32 * 1024 * 1024;
const MAX_BYTES: usize = 2 * SAVE_BYTES;

#[derive(Default)]
pub(crate) struct SaveState {
    latest: AtomicU64,
    durable: AtomicU64,
    retry: Mutex<Option<FailedSave>>,
}

struct FailedSave {
    path: PathBuf,
    submitted: Arc<Run>,
    later: Option<Run>,
}

impl SaveState {
    pub(crate) fn can_retry(&self) -> bool {
        match self.retry.try_lock() {
            Ok(held) => held.is_some(),
            Err(std::sync::TryLockError::WouldBlock) => true,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner().is_some(),
        }
    }

    pub(crate) fn pending(&self) -> bool {
        self.durable.load(Ordering::Acquire) != self.latest.load(Ordering::Acquire)
    }

    fn edited(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }

    fn confirm(&self, run: &Run) {
        self.durable.store(run.revision, Ordering::Release);
        let cursor = run
            .resume
            .unwrap_or_else(|| run.edits.last().expect("submitted stroke").cursor());
        println!(
            "native-canvas event=stroke-group-saved count={} snapshot={} root={:032x}",
            run.edits.len(),
            cursor.snapshot_id.0,
            cursor.root.id.0,
        );
    }

    pub(crate) fn retry(&self, path: &Path, db: &ProjectDb) -> Result<(), String> {
        let mut held = self
            .retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(failed) = held.as_mut() else {
            return Ok(());
        };
        if failed.path != path {
            return Err("미저장 그림이 있는 동안 문서를 전환할 수 없습니다.".into());
        }
        loop {
            let run = &failed.submitted;
            // A failed acknowledgement may follow a successful durable write.
            if !db
                .brush_run_committed(&run.edits, run.resume)
                .map_err(|e| e.to_string())?
            {
                db.commit_brush_run(&run.edits, run.resume)
                    .map_err(|e| e.to_string())?;
            }
            self.confirm(run);
            let Some(later) = failed.later.take() else {
                break;
            };
            failed.submitted = Arc::new(later);
        }
        *held = None;
        Ok(())
    }
}

struct Run {
    edits: Vec<BrushWrite>,
    parent: ProjectHistoryCursor,
    resume: Option<ProjectHistoryCursor>,
    bytes: usize,
    revision: u64,
    first: Instant,
    last: Instant,
}

impl Run {
    fn new(parent: ProjectHistoryCursor) -> Self {
        let now = Instant::now();
        Self {
            edits: Vec::new(),
            parent,
            resume: None,
            bytes: 0,
            revision: 0,
            first: now,
            last: now,
        }
    }

    fn edited(&mut self, state: &SaveState) {
        self.last = Instant::now();
        self.revision = state.edited();
    }

    fn tiles_at(&self, target: ProjectHistoryCursor) -> Option<TileSnapshot> {
        if target == self.parent {
            return self.edits.first().map(|edit| edit.before().clone());
        }
        self.edits
            .iter()
            .rev()
            .find(|edit| edit.cursor() == target)
            .map(|edit| edit.after().clone())
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
enum Trigger {
    Idle,
    Hard,
    Bytes,
    Barrier,
}

enum Deadline {
    Now(Trigger),
    Wait(Duration),
}

fn deadline(age: Duration, quiet: Duration, active: bool, bytes: usize) -> Deadline {
    if bytes >= SAVE_BYTES {
        return Deadline::Now(Trigger::Bytes);
    }
    if age >= MAX_WAIT {
        return Deadline::Now(Trigger::Hard);
    }
    if quiet >= IDLE && !active {
        return Deadline::Now(Trigger::Idle);
    }
    let wait = if active {
        IDLE
    } else {
        IDLE.saturating_sub(quiet)
    };
    Deadline::Wait(wait.min(MAX_WAIT.saturating_sub(age)))
}

struct Job {
    run: Arc<Run>,
    #[cfg(all(test, feature = "save-probe"))]
    trigger: Trigger,
    #[cfg(all(test, feature = "save-probe"))]
    idle_us: u128,
}

impl Job {
    fn save(&self, db: &ProjectDb) -> Result<(), String> {
        let run = &self.run;
        #[cfg(all(test, feature = "save-probe"))]
        let begin = {
            println!("SAVE_START");
            Instant::now()
        };
        let result = db
            .commit_brush_run(&run.edits, run.resume)
            .map_err(|e| e.to_string());
        #[cfg(all(test, feature = "save-probe"))]
        println!(
            "SAVE_RUN {} {} {} {} {} {} {}",
            run.edits.len(),
            run.bytes,
            begin.elapsed().as_micros(),
            result.is_ok(),
            run.first.elapsed().as_micros(),
            self.idle_us,
            match self.trigger {
                Trigger::Idle => "idle",
                Trigger::Hard => "hard",
                Trigger::Bytes => "bytes",
                Trigger::Barrier => "barrier",
            }
        );
        result
    }
}

// The writer is lazy. Only one immutable run may be in flight.
struct DiskWriter {
    sender: Option<SyncSender<Job>>,
    results: Receiver<Result<(), String>>,
    handle: Option<JoinHandle<()>>,
}

impl DiskWriter {
    fn start(db: Arc<ProjectDb>) -> Result<Self, String> {
        let (sender, work) = sync_channel::<Job>(1);
        let (reply, results) = sync_channel(1);
        let handle = thread::Builder::new()
            .name("nyatidraw-checkpoint".into())
            .spawn(move || {
                while let Ok(job) = work.recv() {
                    let result = job.save(&db);
                    drop(job);
                    if reply.send(result).is_err() {
                        return;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            sender: Some(sender),
            results,
            handle: Some(handle),
        })
    }

    fn send(&self, job: Job) -> Result<(), String> {
        self.sender
            .as_ref()
            .expect("writer is running")
            .send(job)
            .map_err(|_| "저장 작업이 종료되었습니다.".into())
    }
}

impl Drop for DiskWriter {
    fn drop(&mut self) {
        drop(self.sender.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(super) struct StrokeSaves {
    db: Arc<ProjectDb>,
    path: PathBuf,
    ink: LiveInkBridge,
    queued: Option<Run>,
    flight: Option<Arc<Run>>,
    writer: Option<DiskWriter>,
    failed: bool,
}

impl StrokeSaves {
    pub(super) fn new(sink: &ProjectSink, ink: &LiveInkBridge) -> Self {
        let path = match sink {
            ProjectSink::UntitledRecovery { path, .. }
            | ProjectSink::ExplicitProject { path, .. } => path,
        };
        Self {
            db: sink.db().clone(),
            path: path.clone(),
            ink: ink.clone(),
            queued: None,
            flight: None,
            writer: None,
            failed: false,
        }
    }

    pub(super) fn receive(
        &mut self,
        receiver: &Receiver<WorkerRequest>,
    ) -> Result<Option<WorkerRequest>, String> {
        loop {
            self.complete(false)?;
            let wait = if self.flight.is_some() {
                // Only poll for acknowledgement during an actual write.
                Some(Duration::from_millis(25))
            } else if let Some(run) = &self.queued {
                let now = Instant::now();
                let (active, last) = if now.duration_since(run.last) >= IDLE {
                    self.ink.autosave_input()
                } else {
                    (false, None)
                };
                let quiet = now.duration_since(last.map_or(run.last, |end| run.last.max(end)));
                match deadline(now.duration_since(run.first), quiet, active, run.bytes) {
                    Deadline::Now(trigger) => {
                        self.dispatch(trigger)?;
                        continue;
                    }
                    Deadline::Wait(wait) => Some(wait),
                }
            } else {
                None
            };
            let work = match wait {
                Some(duration) => match receiver.recv_timeout(duration) {
                    Ok(work) => work,
                    Err(RecvTimeoutError::Disconnected) => return Ok(None),
                    Err(RecvTimeoutError::Timeout) => continue,
                },
                None => match receiver.recv() {
                    Ok(work) => work,
                    Err(_) => return Ok(None),
                },
            };
            if !matches!(
                &work,
                WorkerRequest::Stroke(_)
                    | WorkerRequest::FlushToolState
                    | WorkerRequest::RememberProject(_)
                    | WorkerRequest::FrameThumbnail { .. }
                    | WorkerRequest::AnimationDisplay { .. }
                    | WorkerRequest::PickerPreview { .. }
                    | WorkerRequest::MoveHistory { .. }
            ) {
                self.flush()?;
            }
            return Ok(Some(work));
        }
    }

    pub(super) fn move_cursor(
        &mut self,
        target: ProjectHistoryCursor,
    ) -> Result<Option<TileSnapshot>, String> {
        if let Some(run) = &mut self.queued
            && let Some(tiles) = run.tiles_at(target)
        {
            run.resume =
                (run.edits.last().map(BrushWrite::cursor) != Some(target)).then_some(target);
            run.edited(self.ink.save_state());
            return Ok(Some(tiles));
        }
        self.flush()?;
        Ok(None)
    }

    pub(super) fn accept(
        &mut self,
        session: &mut HeadlessStrokeSession,
        edit: BrushWrite,
    ) -> Result<(), String> {
        if self.queued.as_ref().is_some_and(|run| run.resume.is_some()) {
            // A new stroke after Undo belongs to another branch.
            self.dispatch(Trigger::Barrier)?;
        }
        let bytes = retained_bytes(&edit);
        let needed = self
            .queued
            .as_ref()
            .map_or(0, |q| q.bytes)
            .saturating_add(bytes);
        if self
            .flight
            .as_ref()
            .is_some_and(|f| f.bytes.saturating_add(needed) > MAX_BYTES)
        {
            self.complete(true)?;
        }
        if needed > MAX_BYTES {
            self.flush()?;
        }
        let parent = ProjectHistoryCursor {
            snapshot_id: session.current_snapshot(),
            history_head: session.history().head(),
            root: session.tiles().root(),
        };
        match &edit {
            BrushWrite::Ink(batch) => session.accept_ephemeral_materialization(batch),
            BrushWrite::Pixels(batch) => session.accept_structural_change(batch),
        }
        .map_err(|e| format!("session: {e:?}"))?;
        let run = self.queued.get_or_insert_with(|| Run::new(parent));
        run.edited(self.ink.save_state());
        run.bytes = run.bytes.saturating_add(bytes);
        run.edits.push(edit);
        #[cfg(all(test, feature = "save-probe"))]
        println!(
            "SAVE_HELD {}",
            run.bytes
                .saturating_add(self.flight.as_ref().map_or(0, |f| f.bytes))
        );
        if run.bytes >= SAVE_BYTES && self.flight.is_none() {
            self.dispatch(Trigger::Bytes)?;
        }
        Ok(())
    }

    fn dispatch(&mut self, trigger: Trigger) -> Result<(), String> {
        #[cfg(not(all(test, feature = "save-probe")))]
        let _ = trigger;
        self.complete(true)?;
        let Some(run) = self.queued.take() else {
            return Ok(());
        };
        let submitted = Arc::new(run);
        let job = Job {
            run: submitted.clone(),
            #[cfg(all(test, feature = "save-probe"))]
            trigger,
            #[cfg(all(test, feature = "save-probe"))]
            idle_us: submitted.last.elapsed().as_micros(),
        };
        let writer = match &self.writer {
            Some(writer) => writer,
            None => match DiskWriter::start(self.db.clone()) {
                Ok(writer) => self.writer.insert(writer),
                Err(error) => return Err(self.retain(submitted, &error)),
            },
        };
        if let Err(error) = writer.send(job) {
            return Err(self.retain(submitted, &error));
        }
        self.flight = Some(submitted);
        Ok(())
    }

    fn complete(&mut self, wait: bool) -> Result<(), String> {
        if self.failed {
            return Err("미저장 획을 메모리에 보관 중입니다.".into());
        }
        if self.flight.is_none() {
            return Ok(());
        }
        let results = &self
            .writer
            .as_ref()
            .expect("in-flight save owns a writer")
            .results;
        let result = if wait {
            results.recv().ok()
        } else {
            match results.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => None,
            }
        };
        let run = self.flight.take().expect("in-flight save");
        match result.unwrap_or_else(|| Err("저장 작업이 중단되었습니다.".into())) {
            Ok(()) => {
                self.ink.save_state().confirm(&run);
                Ok(())
            }
            Err(error) => Err(self.retain(run, &error)),
        }
    }

    fn retain(&mut self, submitted: Arc<Run>, reason: &str) -> String {
        self.failed = true;
        let retry = FailedSave {
            path: self.path.clone(),
            submitted,
            later: self.queued.take(),
        };
        *self
            .ink
            .save_state()
            .retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(retry);
        let error = format!("파일에 기록하지 못했습니다. {reason}");
        self.ink.publish_workspace_error(error.clone());
        error
    }

    pub(super) fn flush(&mut self) -> Result<(), String> {
        self.dispatch(Trigger::Barrier)?;
        self.complete(true)
    }
}

impl Drop for StrokeSaves {
    fn drop(&mut self) {
        if !self.failed {
            let _ = self.flush();
        }
    }
}

fn retained_bytes(edit: &BrushWrite) -> usize {
    let before = edit.before();
    let after = edit.after();
    let history = std::mem::size_of::<BrushWrite>() + before.total_len() * 128;
    if let BrushWrite::Ink(batch) = edit {
        return history
            + std::mem::size_of_val(batch.stroke.samples())
            + batch
                .stroke
                .selection()
                .map_or(0, |s| s.coverage_bytes().len())
            + batch.materialized.changed_tiles.len() * (128 + nyatidraw_tiles::TILE_BYTE_LEN);
    }
    let unchanged = before
        .iter()
        .filter(|(key, tile)| after.get(*key).is_some_and(|t| std::ptr::eq(t, *tile)))
        .count();
    let unchanged_masks = before
        .coverage_iter()
        .filter(|(key, tile)| {
            after
                .get_coverage(*key)
                .is_some_and(|t| std::ptr::eq(t, *tile))
        })
        .count();
    history
        + (before.len().max(after.len()) - unchanged) * nyatidraw_tiles::TILE_BYTE_LEN
        + (before.coverage_len().max(after.coverage_len()) - unchanged_masks)
            * nyatidraw_tiles::COVERAGE_TILE_BYTE_LEN
}

#[cfg(test)]
mod tests {
    use super::super::super::{HistoryNodeId, LIVE_LAYER, SnapshotId, TILE_BYTE_LEN, TileKey};
    use super::*;
    #[test]
    fn unsaved_edits_wait_for_quiet_but_never_starve_or_exceed_the_reserve() {
        for (age, quiet, active, bytes, expected) in [
            (29, 1, false, 0, None),
            (15, 3, true, 0, None),
            (15, 3, false, 0, Some(Trigger::Idle)),
            (30, 1, false, 0, Some(Trigger::Hard)),
            (30, 6, true, 0, Some(Trigger::Hard)),
            (1, 0, true, SAVE_BYTES, Some(Trigger::Bytes)),
        ] {
            let outcome = match deadline(
                Duration::from_secs(age),
                Duration::from_secs(quiet),
                active,
                bytes,
            ) {
                Deadline::Now(trigger) => Some(trigger),
                Deadline::Wait(remaining) => {
                    assert!(
                        remaining > Duration::ZERO
                            && remaining <= MAX_WAIT.saturating_sub(Duration::from_secs(age))
                    );
                    None
                }
            };
            assert_eq!(outcome, expected);
        }
    }

    #[test]
    fn failed_write_retains_the_in_flight_and_later_strokes_for_reopen() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("readonly.ntdr");
        drop(ProjectDb::open(&path).unwrap());
        let ink = LiveInkBridge::with_capacity(8, LIVE_LAYER);
        let sink = ProjectSink::ExplicitProject {
            path: path.clone(),
            db: Arc::new(ProjectDb::open_read_only(&path).unwrap()),
        };
        let mut writer = StrokeSaves::new(&sink, &ink);
        drop(sink);
        let mut session = HeadlessStrokeSession::new(SnapshotId(0), TileSnapshot::empty());
        for n in [1_u8, 2] {
            let id = u128::from(n);
            let key = TileKey::from_pixel(LIVE_LAYER, 128, 0, 0);
            let tiles = TileSnapshot::from_tiles([(key, vec![n; TILE_BYTE_LEN])]).unwrap();
            let batch = session
                .prepare_structural_change(SnapshotId(id), HistoryNodeId(id), u64::from(n), tiles)
                .unwrap();
            writer
                .accept(&mut session, BrushWrite::Pixels(batch))
                .unwrap();
            if n == 1 {
                writer.dispatch(Trigger::Barrier).unwrap();
            }
        }
        assert!(writer.flush().is_err());
        assert!(ink.workspace_failed() && ink.protocol_snapshot().0.dirty);
        assert!(ink.project_save_pending());
        drop(writer);
        let db = ProjectDb::open(&path).unwrap();
        assert!(db.load_reopened().unwrap().is_none());
        assert!(
            ink.save_state()
                .retry(Path::new("other.ntdr"), &db)
                .is_err()
        );
        ink.save_state().retry(&path, &db).unwrap();
        assert!(!ink.project_save_pending());
        drop(db);
        let db = ProjectDb::open_read_only(&path).unwrap();
        let state = db.load_reopened().unwrap().unwrap();
        assert_eq!(state.current_tiles(), session.tiles());
        assert_eq!(state.history().node_count(), 2);
    }
}
