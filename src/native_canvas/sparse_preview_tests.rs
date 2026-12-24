use super::*;

fn push(ink: &LiveInkBridge, sequence: &mut u64, phase: PointerPhase, x: i32, y: i32) {
    *sequence += 1;
    let mut sample = input_probe_sample(*sequence, phase);
    sample.position_document = Point {
        x: f64::from(x),
        y: f64::from(y),
    };
    sample.viewport_revision = ink.canvas_viewport_snapshot().revision;
    ink.push(sample).unwrap();
}

fn alpha(tiles: &TileSnapshot, x: i32, y: i32) -> u8 {
    let key = TileKey {
        layer: LIVE_LAYER,
        mip: 0,
        x: x.div_euclid(128),
        y: y.div_euclid(128),
    };
    let pixel = usize::try_from(y.rem_euclid(128) * 128 + x.rem_euclid(128)).unwrap();
    tiles
        .get(key)
        .map_or(0, |tile| tile.pixels()[pixel * 4 + 3])
}

fn verify_reopened(path: &std::path::Path) {
    let db = ProjectDb::open(path).unwrap();
    let reopened = db.load_reopened().unwrap().unwrap();
    let tiles = reopened.current_tiles();
    for x in [-32, -640, -960, -1072] {
        assert!(alpha(tiles, x, 32) > 0, "missing committed ink at {x}");
    }
    for x in [-32, -640, -1600, -1712] {
        assert_eq!(alpha(tiles, x, 88), 0, "cancelled ink at {x}");
    }
    assert!(alpha(tiles, -1680, 112) > 0, "same-drain End was dropped");
    assert!(alpha(tiles, 40, 64) > 0, "subsequent stroke was dropped");
}

#[test]
#[ignore = "requires a WGPU adapter, but no window or input device"]
fn oversized_preview_preserves_end_cancel_and_next_stroke_after_reopen() {
    const REOPEN: &str = "NYATIDRAW_OVERSIZED_STROKE_REOPEN";
    if let Some(path) = std::env::var_os(REOPEN) {
        verify_reopened(std::path::Path::new(&path));
        return;
    }
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits {
            // Sixteen single-layer banks force the preview budget to 16 slots.
            max_texture_array_layers: 1,
            ..Default::default()
        },
        ..Default::default()
    }))
    .unwrap();
    let path = std::env::temp_dir().join(format!(
        "nyatidraw-preview-capacity-{}-{}.ntdr",
        std::process::id(),
        system_timestamp_ns()
    ));
    let location = ProjectLocation::Explicit {
        path: path.clone(),
        bootstrap_png: None,
    };
    let ink = LiveInkBridge::with_capacity(32, LIVE_LAYER);
    let mut canvas = ActiveCanvas::new(&device, &queue, &ink, &location).unwrap();
    flat_fill_gpu_acceptance::settle(&mut canvas);
    canvas.drawing.select_tool(DrawingTool::Pen);
    canvas.drawing.size_tenths = 50;
    canvas.drawing.brush_settings.smoothing = 0;
    canvas.view.zoom = 0.0625;
    canvas.view.pan = Point { x: 128.0, y: 48.0 };
    assert!(canvas.render(640, 480, 1.0, 0).is_some());
    let mut sequence = 0;

    // Eight signed tiles fit as live raster/backup pairs, but leave no slot
    // for composition. Thirteen exceed the live dab batch itself.
    for (x, y, finish) in [
        (-960, 32, PointerPhase::End),
        (-1600, 88, PointerPhase::Cancel),
    ] {
        let baseline = flat_fill_gpu_acceptance::display_pixel(&canvas, [-32, y]);
        push(&ink, &mut sequence, PointerPhase::Begin, -32, y);
        assert!(canvas.render(640, 480, 1.0, 0).is_some());
        assert!(canvas.gpu_live_generation.is_some());
        push(&ink, &mut sequence, PointerPhase::Move, x, y);
        assert!(canvas.render(640, 480, 1.0, 0).is_some());
        assert!(canvas.gpu_live_generation.is_none());
        assert!(canvas.stroke.active.is_some());
        assert_eq!(
            flat_fill_gpu_acceptance::display_pixel(&canvas, [-32, y]),
            baseline
        );
        push(&ink, &mut sequence, PointerPhase::Move, x - 96, y);
        push(&ink, &mut sequence, finish, x - 128, y);
        flat_fill_gpu_acceptance::settle(&mut canvas);
    }
    push(&ink, &mut sequence, PointerPhase::Begin, -32, 112);
    push(&ink, &mut sequence, PointerPhase::End, -1728, 112);
    flat_fill_gpu_acceptance::settle(&mut canvas);
    push(&ink, &mut sequence, PointerPhase::Begin, 20, 64);
    push(&ink, &mut sequence, PointerPhase::End, 60, 64);
    flat_fill_gpu_acceptance::settle(&mut canvas);
    assert!(!ink.workspace_failed());
    drop(canvas);

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", thread::current().name().unwrap()])
        .env(REOPEN, &path)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::remove_file(path).unwrap();
}
