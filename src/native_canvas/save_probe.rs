//! Isolated release probe. Only use the current test executable with a scratch directory.
use super::*;
use nyatidraw_project_redb::project_io;
use std::{path::Path, time::Duration};

fn seed(path: &Path, tiles: u32) {
    let db = ProjectDb::open(path).unwrap();
    db.persist_layer_tree(&default_layer_tree()).unwrap();
    if tiles == 0 {
        return;
    }
    db.persist_canvas_spec(CanvasSpec {
        width_px: 3840,
        height_px: 2160,
        ..CanvasSpec::DEFAULT
    })
    .unwrap();
    let after = TileSnapshot::from_tiles((0..tiles).map(|n| {
        let key = TileKey {
            layer: LIVE_LAYER,
            mip: 0,
            x: i32::try_from(n % 30).unwrap(),
            y: i32::try_from(n / 30).unwrap(),
        };
        let mut pixels = vec![255; TILE_BYTE_LEN];
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let shade = u8::try_from(usize::midpoint(i % 128, i / 128)).unwrap();
            p[..3].copy_from_slice(&[shade, n.to_le_bytes()[0], n.to_le_bytes()[1]]);
        }
        (key, pixels)
    }))
    .unwrap();
    let session = HeadlessStrokeSession::new(SnapshotId(0), TileSnapshot::empty());
    let batch = session
        .prepare_structural_change(SnapshotId(1), HistoryNodeId(1), 0, after)
        .unwrap();
    db.commit_structural(&batch).unwrap();
}

fn stroke(
    canvas: &mut ActiveCanvas,
    ink: &LiveInkBridge,
    ordinal: u32,
    hold: Duration,
    cancel: bool,
) -> (u128, u128) {
    let tile = if parameter("NYATIDRAW_PROBE_GRID", 0) == 0 {
        0
    } else {
        ordinal % 20
    };
    if canvas.drawing.size_tenths == DrawingTool::Pen.max_size_tenths() {
        canvas.drawing.color = if ordinal.is_multiple_of(2) {
            [15, 20, 25, 255]
        } else {
            [181, 73, 90, 255]
        };
    }
    let push = |i: u32, phase| {
        let mut sample = input_probe_sample(u64::from(ordinal * 8 + i + 1), phase);
        sample.position_document = Point {
            x: 15.25 + f64::from(128 * (tile % 4) + i * 14 + ordinal % 4),
            y: 12.25 + f64::from(128 * (tile / 4) + (ordinal * 5) % 90 + (i * 3) % 7),
        };
        sample.pressure = 1.0;
        sample.viewport_revision = ink.canvas_viewport_snapshot().revision;
        ink.push(sample).unwrap();
    };
    let closed = canvas.stroke.closed_strokes;
    let root = canvas.committed_tiles.root().id;
    push(0, PointerPhase::Begin);
    push(1, PointerPhase::Move);
    let start = Instant::now();
    assert!(canvas.render(640, 480, 1.0, 0).is_some());
    let first = start.elapsed().as_micros();
    assert!(canvas.stroke.active.is_some());
    if !hold.is_zero() {
        println!("SAVE_HOLD_BEGIN");
        let held_until = Instant::now() + hold;
        while Instant::now() < held_until {
            thread::sleep(Duration::from_millis(100));
            assert!(canvas.render(640, 480, 1.0, 0).is_some());
            assert!(canvas.stroke.active.is_some());
            assert_eq!(canvas.committed_tiles.root().id, root);
            assert!(!ink.workspace_failed());
        }
        println!("SAVE_HOLD_END");
    }
    for i in 2..7 {
        push(i, PointerPhase::Move);
    }
    push(
        7,
        if cancel {
            PointerPhase::Cancel
        } else {
            PointerPhase::End
        },
    );
    let end = Instant::now();
    assert!(canvas.render(640, 480, 1.0, 0).is_some());
    while canvas.stroke.materializer.pending.load(Ordering::Acquire) != 0 {
        assert!(!ink.workspace_failed() && end.elapsed() < Duration::from_secs(30));
        thread::sleep(Duration::from_micros(250));
    }
    canvas.apply_materialized_tiles();
    assert!(!ink.workspace_failed());
    assert!(canvas.stroke.active.is_none());
    assert_eq!(canvas.stroke.closed_strokes, closed + u64::from(!cancel));
    if cancel {
        assert_eq!(canvas.committed_tiles.root().id, root);
    }
    (first, end.elapsed().as_micros())
}

fn open(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    path: &Path,
    untitled: bool,
) -> (ActiveCanvas, LiveInkBridge) {
    let ink = LiveInkBridge::with_capacity(64, LIVE_LAYER);
    let location = if untitled {
        ProjectLocation::UntitledRecovery(path.to_owned())
    } else {
        ProjectLocation::Explicit {
            path: path.to_owned(),
            bootstrap_png: None,
        }
    };
    let mut canvas = ActiveCanvas::new(device, queue, &ink, &location).unwrap();
    flat_fill_gpu_acceptance::settle(&mut canvas);
    canvas.drawing.select_tool(DrawingTool::Pen);
    canvas.drawing.size_tenths = 100;
    canvas.drawing.color = [15, 20, 25, 255];
    canvas.view.zoom = 0.5;
    canvas.view.pan = Point { x: 128.0, y: 64.0 };
    assert!(canvas.render(640, 480, 1.0, 0).is_some());
    canvas.stroke.materializer.persist_active_layer(LIVE_LAYER);
    let (reply, rx) = sync_channel(1);
    canvas
        .stroke
        .materializer
        .sender
        .as_ref()
        .unwrap()
        .send(WorkerRequest::MoveHistory {
            command: nyatidraw_api::HistoryCommand::ShowRedoBranches { after: None },
            reply,
        })
        .unwrap();
    assert!(rx.recv().unwrap().is_ok());
    (canvas, ink)
}

fn parameter(name: &str, default: u32) -> u32 {
    std::env::var(name).map_or(default, |s| s.parse().unwrap())
}

fn delta(before: [u64; 5]) -> [u64; 5] {
    let after = project_io::counts();
    std::array::from_fn(|i| after[i] - before[i])
}

fn verify(path: &Path) {
    let db = ProjectDb::open_read_only(path).unwrap();
    let expected: Vec<String> =
        serde_json::from_str(&std::env::var("NYATIDRAW_PROBE_ROOTS").unwrap()).unwrap();
    let steps = expected.len().min(128);
    let Some(mut state) = db.load_reopened().unwrap() else {
        assert_eq!(steps, 0);
        return;
    };
    assert_eq!(
        format!("{:032x}", state.current_tiles().root().id.0),
        std::env::var("NYATIDRAW_PROBE_ROOT").unwrap()
    );
    let action = std::env::var("NYATIDRAW_PROBE_ACTION").unwrap();
    let branched = action == "branch";
    assert_eq!(state.history().node_count(), steps);
    if action == "undo-close" || branched {
        let active = state.history().head();
        if branched {
            state.history_mut().undo().unwrap();
        }
        let choices = state.history().redo_candidates();
        assert_eq!(choices.len(), if branched { 2 } else { 1 });
        let alternative = choices.into_iter().find(|&id| Some(id) != active).unwrap();
        let cursor = state.cursor_for_head(Some(alternative)).unwrap();
        let original = db.load_cursor_tiles(cursor).unwrap();
        assert_eq!(
            format!("{:032x}", original.root().id.0),
            std::env::var("NYATIDRAW_PROBE_TIP").unwrap()
        );
        state.history_mut().redo_to(alternative).unwrap();
        state.history_mut().undo().unwrap();
        if branched {
            state.history_mut().redo_to(active.unwrap()).unwrap();
        }
    }
    let mut path = Vec::new();
    for _ in 0..steps - usize::from(action == "undo-close" || branched) {
        path.push(state.history().head().unwrap());
        let cursor = state.cursor_for_head(state.history().head()).unwrap();
        let tiles = db.load_cursor_tiles(cursor).unwrap();
        assert_eq!(tiles.root(), cursor.root);
        let index = usize::try_from(cursor.snapshot_id.0).unwrap() - 1;
        assert_eq!(format!("{:032x}", tiles.root().id.0), expected[index]);
        let previous = state.history_mut().undo().unwrap();
        assert_eq!(
            previous,
            state
                .cursor_for_head(state.history().head())
                .unwrap()
                .root
                .id
        );
    }
    assert!(state.history_mut().undo().is_err());
    for id in path.into_iter().rev() {
        if state.history().redo_candidates().len() == 1 {
            state.history_mut().redo().unwrap();
        } else {
            state.history_mut().redo_to(id).unwrap();
        }
        assert_eq!(state.history().head(), Some(id));
    }
    assert_eq!(
        state.history().current_root(),
        state.current_tiles().root().id
    );
}

fn command(canvas: &mut ActiveCanvas, ink: &LiveInkBridge, request: EditorCommand) -> u128 {
    let start = Instant::now();
    ink.push_editor_command(canvas.projection.current().revision, request)
        .unwrap();
    flat_fill_gpu_acceptance::settle(canvas);
    start.elapsed().as_micros()
}

fn finish(
    canvas: &mut ActiveCanvas,
    ink: &LiveInkBridge,
    previous: ContentRootId,
    path: &Path,
) -> Vec<u128> {
    let current = canvas.committed_tiles.root().id;
    match std::env::var("NYATIDRAW_PROBE_ACTION").as_deref() {
        Ok(action @ ("undo" | "undo-close" | "branch")) => {
            let undo = command(
                canvas,
                ink,
                EditorCommand::History(nyatidraw_api::HistoryCommand::Undo),
            );
            assert_eq!(canvas.committed_tiles.root().id, previous);
            if action == "branch" {
                stroke(
                    canvas,
                    ink,
                    parameter("NYATIDRAW_PROBE_COUNT", 20) + parameter("NYATIDRAW_PROBE_CANCEL", 0),
                    Duration::ZERO,
                    false,
                );
                assert_ne!(canvas.committed_tiles.root().id, current);
                return vec![undo];
            }
            if action == "undo-close" {
                return vec![undo];
            }
            let redo = command(
                canvas,
                ink,
                EditorCommand::History(nyatidraw_api::HistoryCommand::Redo),
            );
            assert_eq!(canvas.committed_tiles.root().id, current);
            vec![undo, redo]
        }
        Ok("save") => {
            let started = Instant::now();
            command(canvas, ink, EditorCommand::Project(ProjectCommand::Save));
            while ink.project_save_pending() {
                assert!(!ink.workspace_failed() && started.elapsed() < Duration::from_secs(30));
                canvas.render(640, 480, 1.0, 0);
                thread::sleep(Duration::from_millis(2));
            }
            canvas.render(640, 480, 1.0, 0);
            if canvas.project_export_path.is_some() {
                assert!(matches!(
                    ink.export_status_snapshot(),
                    ExportStatus::Current { .. }
                ));
                assert!(path.with_extension("png").is_file());
                assert!(!ink.protocol_snapshot().0.dirty);
            } else {
                assert!(!path.with_extension("png").exists());
            }
            vec![started.elapsed().as_micros()]
        }
        _ => Vec::new(),
    }
}

fn retire(mut canvas: ActiveCanvas, ink: &LiveInkBridge, path: &Path, action: &str) -> u128 {
    let closing = Instant::now();
    let named = canvas.project_export_path.is_some();
    if action == "shutdown" {
        canvas.apply_commands(640, 480, 1.0);
        canvas.retirement = CanvasRetirement::Close;
    }
    drop(canvas);
    let close_us = closing.elapsed().as_micros();
    assert!(!ink.workspace_failed());
    assert!(!ink.project_save_pending());
    if action == "shutdown" && named {
        assert!(matches!(
            ink.export_status_snapshot(),
            ExportStatus::Current { .. }
        ));
        assert!(path.with_extension("png").is_file());
    }
    if !named {
        assert!(!path.with_extension("png").exists());
    }
    close_us
}

fn open_gpu() -> (wgpu::Device, wgpu::Queue, wgpu::AdapterInfo) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let info = adapter.get_info();
    (device, queue, info)
}

fn prepare_canvas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    path: &Path,
    tiles: u32,
    untitled: bool,
) -> (ActiveCanvas, LiveInkBridge) {
    let (mut warm, ink) = open(device, queue, &path.with_file_name("warm.ntdr"), untitled);
    for i in 0..3 {
        stroke(&mut warm, &ink, i, Duration::ZERO, false);
    }
    drop(warm);
    seed(path, tiles);
    let (mut canvas, ink) = open(device, queue, path, untitled);
    if parameter("NYATIDRAW_PROBE_WIDE", 0) != 0 {
        canvas.drawing.size_tenths = DrawingTool::Pen.max_size_tenths();
    }
    (canvas, ink)
}

#[test]
#[ignore = "isolated release measurement with GPU, one test per process"]
fn saved_strokes_reopen_with_every_undo_step() {
    if let Some(path) = std::env::var_os("NYATIDRAW_PROBE_REOPEN") {
        verify(Path::new(&path));
        return;
    }
    let dir = tempfile::tempdir_in(
        std::env::var_os("NYATIDRAW_PROBE_DIR").unwrap_or_else(|| "target".into()),
    )
    .unwrap();
    let path = dir.path().join("scratch.ntdr");
    let (device, queue, info) = open_gpu();
    let count = parameter("NYATIDRAW_PROBE_COUNT", 20);
    let tiles = parameter("NYATIDRAW_PROBE_TILES", 0);
    let spacing = parameter("NYATIDRAW_PROBE_MS", 120);
    let wait = parameter("NYATIDRAW_PROBE_WAIT", 0);
    let hold = Duration::from_millis(parameter("NYATIDRAW_PROBE_HOLD", 0).into());
    let cancel = parameter("NYATIDRAW_PROBE_CANCEL", 0) != 0;
    let untitled = parameter("NYATIDRAW_PROBE_UNTITLED", 0) != 0;
    let (mut canvas, ink) = prepare_canvas(&device, &queue, &path, tiles, untitled);
    let pen_tenths = canvas.drawing.size_tenths;
    let mut roots = Vec::with_capacity(count as usize + 2);
    if tiles != 0 {
        roots.push(canvas.committed_tiles.root().id.0);
    }
    let before = project_io::counts();
    println!("SAVE_BEGIN");
    thread::sleep(Duration::from_millis(60));
    let start = Instant::now();
    let mut timings = Vec::new();
    let mut previous = canvas.committed_tiles.root().id;
    for i in 0..count {
        let due = start + Duration::from_millis(u64::from(i * spacing));
        thread::sleep(due.saturating_duration_since(Instant::now()));
        previous = canvas.committed_tiles.root().id;
        let last = i + 1 == count;
        if last && cancel {
            stroke(&mut canvas, &ink, i, Duration::ZERO, true);
        }
        timings.push(stroke(
            &mut canvas,
            &ink,
            i + u32::from(last && cancel),
            if last { hold } else { Duration::ZERO },
            false,
        ));
        roots.push(canvas.committed_tiles.root().id.0);
    }
    let drawing_us = start.elapsed().as_micros();
    let early_io = delta(before);
    let pending_after_draw = ink.project_save_pending();
    if wait > 0 {
        thread::sleep(Duration::from_millis(wait.into()));
    }
    let waited_io = delta(before);
    let pending_before_action = ink.project_save_pending();
    let dirty_before_action = ink.protocol_snapshot().0.dirty;
    if count > 0 {
        assert!(dirty_before_action);
    }
    let action = std::env::var("NYATIDRAW_PROBE_ACTION").unwrap_or_default();
    let tip = format!("{:032x}", canvas.committed_tiles.root().id.0);
    let action_us = finish(&mut canvas, &ink, previous, &path);
    let io = delta(before);
    let pending_after_action = ink.project_save_pending();
    let dirty_after_action = ink.protocol_snapshot().0.dirty;
    if action == "save" {
        assert!(!pending_after_action);
        if untitled && count > 0 {
            assert!(dirty_after_action);
        }
    }
    if action == "branch" {
        roots.push(canvas.committed_tiles.root().id.0);
    }
    let root = format!("{:032x}", canvas.committed_tiles.root().id.0);
    assert_eq!(
        ink.input_safety_stats(),
        crate::live_ink::InputSafetyStats::default()
    );
    let close_us = retire(canvas, &ink, &path, &action);
    let roots: Vec<_> = roots.iter().map(|root| format!("{root:032x}")).collect();
    println!(
        "SAVE_RESULT {}",
        serde_json::json!({
            "gpu": info.name, "backend": format!("{:?}", info.backend),
            "count": count, "tiles": tiles, "pen_tenths": pen_tenths,
            "spacing": spacing, "wait": wait, "hold_ms": hold.as_millis(),
            "cancelled_before_last": cancel, "times_us": timings,
            "untitled": untitled, "pending_after_draw": pending_after_draw,
            "pending_before_action": pending_before_action, "pending_after_action": pending_after_action,
            "dirty_before_action": dirty_before_action, "dirty_after_action": dirty_after_action,
            "draw_us": drawing_us, "action_us": action_us, "close_us": close_us,
            "early": early_io, "waited": waited_io, "io": io, "total": delta(before),
            "root": root, "snapshots": roots, "file": std::fs::metadata(&path).unwrap().len()
        })
    );
    verify_in_new_process(&path, &roots, &root, &tip, &action);
}

fn verify_in_new_process(path: &Path, roots: &[String], root: &str, tip: &str, action: &str) {
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", thread::current().name().unwrap()])
        .env("NYATIDRAW_PROBE_REOPEN", path)
        .env("NYATIDRAW_PROBE_ROOT", root)
        .env("NYATIDRAW_PROBE_TIP", tip)
        .env("NYATIDRAW_PROBE_ACTION", action)
        .env(
            "NYATIDRAW_PROBE_ROOTS",
            serde_json::to_string(roots).unwrap(),
        )
        .status()
        .unwrap();
    assert!(status.success());
}

fn reject_read_only_save(
    shared: &mut SharedGpuCanvas,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    closing: bool,
) -> String {
    let ink = &shared.live_ink;
    let drawing = project_open::Drawing {
        db: ProjectDb::open_read_only(shared.project_location.path()).unwrap(),
        imported: None,
    };
    let mut canvas =
        ActiveCanvas::with_drawing(device, queue, ink, &shared.project_location, drawing).unwrap();
    flat_fill_gpu_acceptance::settle(&mut canvas);
    canvas.drawing.select_tool(DrawingTool::Pen);
    stroke(&mut canvas, ink, 0, Duration::ZERO, false);
    let root = format!("{:032x}", canvas.committed_tiles.root().id.0);
    assert!(ink.project_save_pending());
    let deadline = Instant::now() + Duration::from_secs(10);
    if closing {
        assert!(ink.begin_close());
        shared.state = CanvasState::Active(Box::new(canvas));
        shared.begin_close(640, 480, 1.0);
        while shared.close_worker.is_some() {
            shared.poll_close();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(
            shared.live_ink.close_status(),
            CloseStatus::Failed {
                project_saved: false,
                ..
            }
        ));
    } else {
        canvas.stroke.materializer.enqueue_recovery_save().unwrap();
        shared.state = CanvasState::Active(Box::new(canvas));
        while !ink.workspace_failed() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ink.close_status(), CloseStatus::Open);
    }
    assert!(shared.live_ink.can_retry_project_save());
    assert!(shared.live_ink.project_save_pending());
    root
}

#[test]
#[ignore = "scratch read-only project with GPU, including a fresh verifier process"]
fn retry_and_copy_preserve_failed_strokes_and_new_pending_edits() {
    if let Some(path) = std::env::var_os("NYATIDRAW_PROBE_REOPEN") {
        verify(Path::new(&path));
        return;
    }
    let (device, queue, _) = open_gpu();
    let new_canvas = CanvasSpec {
        width_px: 384,
        height_px: 256,
        ..CanvasSpec::DEFAULT
    };
    for (closing, switch) in [(false, false), (true, false), (false, true)] {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("recovery.ntdr");
        let copy = scratch.path().join("copy.ntdr");
        seed(&path, 0);
        let ink = LiveInkBridge::with_capacity(64, LIVE_LAYER);
        let mut shared = SharedGpuCanvas::new(ink.clone());
        shared.project_location = ProjectLocation::UntitledRecovery(path.clone());
        shared.scratch_if_busy = false;
        let first = reject_read_only_save(&mut shared, &device, &queue, closing);
        shared.reopen_after_close_failure(&device, &queue);
        assert!(!ink.workspace_failed() && !ink.project_save_pending());
        assert!(!ink.is_closing() && !ink.can_retry_project_save());
        let CanvasState::Active(canvas) = &mut shared.state else {
            panic!("retry failed");
        };
        flat_fill_gpu_acceptance::settle(canvas);
        assert_eq!(
            format!("{:032x}", canvas.committed_tiles.root().id.0),
            first
        );
        canvas.drawing.select_tool(DrawingTool::Pen);
        stroke(canvas, &ink, 1, Duration::ZERO, false);
        let second = format!("{:032x}", canvas.committed_tiles.root().id.0);
        assert!(ink.project_save_pending());
        if switch {
            std::fs::File::create_new(&copy).unwrap();
            ink.queue_switch(copy.clone(), Some(new_canvas)).unwrap();
        } else {
            ink.queue_save_as(copy.clone()).unwrap();
        }
        shared
            .save_as(
                &device,
                &queue,
                ink.take_save_as().unwrap(),
                [640, 480],
                1.0,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while ink.is_saving_as() {
            shared.poll_save_as(&device, &queue);
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            shared.project_location.path().canonicalize().unwrap(),
            copy.canonicalize().unwrap()
        );
        assert!(!ink.project_save_pending() && !ink.workspace_failed());
        drop(shared);
        let roots = [first, second];
        verify_in_new_process(&path, &roots, &roots[1], &roots[1], "save");
        if switch {
            let fresh = ProjectDb::open(&copy).unwrap();
            assert_eq!(fresh.load_canvas_spec().unwrap(), new_canvas);
            assert!(fresh.load_reopened().unwrap().is_none());
        } else {
            verify_in_new_process(&copy, &roots, &roots[1], &roots[1], "save");
        }
    }
}

#[test]
#[ignore = "scratch PNG with a live GPU canvas and fresh-process NTDR verification"]
fn export_completion_must_not_mark_a_newer_stroke_saved() {
    if let Some(path) = std::env::var_os("NYATIDRAW_PROBE_REOPEN") {
        verify(Path::new(&path));
        return;
    }
    let (device, queue, _) = open_gpu();
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("save-and-draw.ntdr");
    seed(&path, 0);
    let (mut canvas, ink) = open(&device, &queue, &path, false);
    stroke(&mut canvas, &ink, 0, Duration::ZERO, false);
    let first = format!("{:032x}", canvas.committed_tiles.root().id.0);
    ink.push_editor_command(
        canvas.projection.current().revision,
        EditorCommand::Project(ProjectCommand::Save),
    )
    .unwrap();
    canvas.render(640, 480, 1.0, 0).unwrap();
    assert!(canvas.awaiting_png.is_some());
    stroke(&mut canvas, &ink, 1, Duration::ZERO, false);
    flat_fill_gpu_acceptance::settle(&mut canvas);
    let second = format!("{:032x}", canvas.committed_tiles.root().id.0);
    assert_ne!(first, second);
    assert!(matches!(
        ink.export_status_snapshot(),
        ExportStatus::Current { .. }
    ));
    assert!(ink.png_outdated());
    let first_png = std::fs::read(path.with_extension("png")).unwrap();
    retire(canvas, &ink, &path, "shutdown");
    assert_ne!(
        first_png,
        std::fs::read(path.with_extension("png")).unwrap()
    );
    let roots = [first, second];
    verify_in_new_process(&path, &roots, &roots[1], &roots[1], "shutdown");
}
