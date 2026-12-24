use super::*;
use nyatidraw_api::{EditorCommand, ToolCommand};
use nyatidraw_input::{Point, PointerPhase};
use nyatidraw_input_platform::{WindowsMouseEvent, WindowsMouseMessage};

#[test]
#[ignore = "requires a WGPU adapter; no HWND or pointer injection"]
fn zoomed_os_positions_survive_reopening_without_grid_snapping() {
    const CHILD: &str = "NYATIDRAW_TEST_MOUSE_INK_CHILD";
    if let Ok(value) = std::env::var(CHILD) {
        let (zoom, source) = value.split_once('/').unwrap();
        let (source, strength) = source.split_once('/').unwrap();
        draw_scratch_stroke(zoom.parse().unwrap(), source, strength.parse().unwrap());
        return;
    }
    for zoom in [0.16, 1.0] {
        for source in ["fractional", "integer"] {
            let light = check_reopened_stroke(CHILD, zoom, source, 1);
            let strong = check_reopened_stroke(CHILD, zoom, source, 100);
            if source == "integer" {
                assert!(
                    strong < light,
                    "maximum stabilization failed to reduce the saved staircase at {zoom}"
                );
            }
        }
    }
}

fn check_reopened_stroke(child: &str, zoom: f64, source: &str, strength: u8) -> f64 {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("mouse-ink-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("shallow.ntdr");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--ignored",
        ])
        .arg("--nocapture")
        .env(child, format!("{zoom}/{source}/{strength}"))
        .env("NAYATI_PROJECT_PATH", &path)
        .env("NAYATI_LAYOUT_PATH", dir.join("workspace.layout"))
        .status()
        .unwrap();
    assert!(
        status.success(),
        "scratch process {status}, {source} at {zoom} strength {strength}"
    );
    let db = nyatidraw_project_redb::ProjectDb::open(&path).unwrap();
    let reopened = db.load_reopened().unwrap().unwrap();
    let batch = reopened.current().unwrap();
    let samples = batch.stroke.samples();
    assert_eq!(samples[0].phase, PointerPhase::Begin);
    let start = samples[0].position_document;
    assert!((start.x - 20.0 / zoom).abs() < 1e-9 && (start.y - 20.0 / zoom).abs() < 1e-9);
    let end = samples.last().unwrap();
    assert_eq!(end.phase, PointerPhase::End);
    assert!((end.position_document.x - 150.0 / zoom).abs() < 1e-9);
    assert!((end.position_document.y - 37.0 / zoom).abs() < 1e-9);
    if strength == 1 {
        assert_input_points_preserved(samples, source, zoom);
    }
    let mut errors = Vec::new();
    for x in 0_i32..980 {
        if !(36.0..132.0).contains(&(f64::from(x) * zoom)) {
            continue;
        }
        let target_y = start.y + (f64::from(x) + 0.5 - start.x) / 8.0;
        let mut mass = 0.0;
        let mut moment = 0.0;
        for y in 0_i32..256 {
            let key = nyatidraw_tiles::TileKey {
                layer: batch.stroke.layer,
                mip: 0,
                x: x / 128,
                y: y / 128,
            };
            if let Some(tile) = reopened.current_tiles().get(key) {
                let i = usize::try_from((y % 128) * 128 + x % 128).unwrap() * 4;
                let a = f64::from(tile.pixels()[i + 3]);
                mass += a;
                moment += (f64::from(y) + 0.5) * a;
            }
        }
        assert!(mass > 0.0, "gap at x={x}");
        errors.push((moment / mass - target_y).abs());
    }
    errors.sort_unstable_by(f64::total_cmp);
    let count = f64::from(u32::try_from(errors.len()).unwrap());
    let rms = (errors.iter().map(|e| e * e).sum::<f64>() / count).sqrt();
    let percentile = |p: usize| errors[(p * errors.len()).div_ceil(100) - 1];
    println!(
        "reopened {source} strength={strength} centerline RMS={rms:.3} p50={:.3} p95={:.3} p99={:.3} document px at zoom {zoom}",
        percentile(50),
        percentile(95),
        percentile(99)
    );
    if source == "fractional" {
        assert!(rms < 0.5, "staircased raster centerline: {rms}");
    }
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
    rms
}

fn assert_input_points_preserved(
    samples: &[nyatidraw_input::StylusSample],
    source: &str,
    zoom: f64,
) {
    let mut emitted = samples.iter();
    for step in 0..=64 {
        let dx = 2.0 * f64::from(step);
        let dy = dx / 8.0;
        let received = if source == "fractional" {
            dy
        } else {
            dy.round()
        };
        assert!(
            emitted.any(|s| {
                let point = s.position_document;
                (point.x * zoom - 20.0 - dx).abs() < 1e-8
                    && (point.y * zoom - 20.0 - received).abs() < 1e-8
            }),
            "input point {step} lost or rewritten for {source} at {zoom}"
        );
    }
}

fn draw_scratch_stroke(zoom: f64, source: &str, strength: u8) {
    let bridge = LiveInkBridge::with_capacity(128, nyatidraw_api::LayerId(1));
    let mut canvas = SharedGpuCanvas::new(bridge.clone());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    canvas.resume(&adapter, &device, &queue);
    assert!(canvas.render(256, 128, 1.0).is_some());
    bridge
        .push_ui_editor_command(EditorCommand::Tool(ToolCommand::SetSmoothing(strength)))
        .unwrap();
    assert!(canvas.render(256, 128, 1.0).is_some());
    assert_eq!(
        bridge.protocol_snapshot().0.brush_settings.smoothing,
        strength
    );
    bridge.publish_canvas_surface(256, 128, 1.0);
    bridge
        .publish_renderer_view(
            Point::default(),
            zoom,
            0.0,
            false,
            bridge.canvas_viewport_snapshot().geometry_epoch,
        )
        .unwrap();
    let mut mouse = WindowsMouseInput::new(bridge.clone());
    let start = Point { x: 20.0, y: 20.0 };
    assert!(mouse.admit(WindowsMouseEvent {
        message: WindowsMouseMessage::Down,
        timestamp_ms: 10,
        position_client_px: start,
    }));
    let started = std::time::Instant::now();
    for step in 1..=64 {
        let at = std::time::Duration::from_millis(u64::from(step) * 8);
        std::thread::sleep(at.saturating_sub(started.elapsed()));
        let dy = f64::from(step) / 4.0;
        let y = if source == "fractional" {
            dy
        } else {
            dy.round()
        };
        assert!(mouse.admit(WindowsMouseEvent {
            message: WindowsMouseMessage::Move,
            timestamp_ms: 10 + step * 8,
            position_client_px: Point {
                x: start.x + 2.0 * f64::from(step),
                y: start.y + y,
            },
        }));
        if step % 2 == 0 {
            assert!(canvas.render(256, 128, 1.0).is_some());
        }
    }
    println!(
        "synthetic {source} absolute positions over {:?}, 32 scene frames",
        started.elapsed()
    );
    assert!(mouse.admit(WindowsMouseEvent {
        message: WindowsMouseMessage::Up,
        timestamp_ms: 523,
        position_client_px: Point { x: 150.0, y: 37.0 },
    }));
    assert!(canvas.render(256, 128, 1.0).is_some());
    canvas.suspend();
    assert!(!bridge.workspace_failed());
}
