use super::*;
use nyatidraw_input::{Point, PointerPhase};
use nyatidraw_input_platform::{WindowsMouseEvent, WindowsMouseMessage, WindowsRawMousePacket};

#[test]
#[ignore = "requires a WGPU adapter; no HWND or pointer injection"]
fn zoomed_raw_mouse_staircase_is_reduced_in_reopened_pixels() {
    const CHILD: &str = "NYATIDRAW_TEST_RAW_INK_CHILD";
    if std::env::var_os(CHILD).is_some() {
        draw_scratch_stroke();
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("raw-ink-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("shallow.ntdr");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--ignored",
        ])
        .env(CHILD, "1")
        .env("NAYATI_PROJECT_PATH", &path)
        .env("NAYATI_LAYOUT_PATH", dir.join("workspace.layout"))
        .status()
        .unwrap();
    assert!(status.success());
    let db = nyatidraw_project_redb::ProjectDb::open(&path).unwrap();
    let reopened = db.load_reopened().unwrap().unwrap();
    let batch = reopened.current().unwrap();
    let samples = batch.stroke.samples();
    assert_eq!(samples[0].phase, PointerPhase::Begin);
    assert_eq!(
        samples.last().unwrap().position_document,
        Point {
            x: 1152.0,
            y: 256.0
        }
    );
    let mut error = 0.0;
    for x in 256_i32..1024 {
        // Pixel centers, not the rounded input vertices. Even a replay which
        // stored the right sample metadata must paint a smooth centerline.
        let target_y = 128.0 + (f64::from(x) + 0.5 - 128.0) / 8.0;
        let mut mass = 0.0;
        let mut moment = 0.0;
        for y in 120_i32..264 {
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
        error += (moment / mass - target_y).powi(2);
    }
    let rms = (error / 768.0).sqrt();
    println!("reopened centerline RMS={rms:.3} document px at 6.25%");
    assert!(rms < 1.6, "staircased raster centerline: {rms}");
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

fn draw_scratch_stroke() {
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
    bridge.publish_canvas_surface(256, 128, 1.0);
    bridge
        .publish_renderer_view(
            Point::default(),
            0.0625,
            0.0,
            false,
            bridge.canvas_viewport_snapshot().geometry_epoch,
        )
        .unwrap();
    let mut mouse = WindowsMouseInput::new(bridge.clone());
    let start = Point { x: 8.0, y: 8.0 };
    let down = WindowsRawMousePacket {
        device_id: 1,
        timestamp_ms: 10,
        position_screen_px: start,
        delta: Point::default(),
        relative: true,
        promoted: false,
        left_down: true,
        left_up: false,
    };
    mouse.observe_raw(down, start);
    assert!(mouse.begin_legacy_mouse(
        WindowsMouseEvent {
            message: WindowsMouseMessage::Down,
            timestamp_ms: 10,
            position_client_px: start
        },
        start
    ));
    let precision = mouse.precision.as_mut().unwrap();
    // Fix the device-to-screen gain for this synthetic mouse independently of the user's SPI settings.
    precision.motion = nyatidraw_input_platform::CursorAlignedMouseMotion::new(
        start,
        10,
        nyatidraw_input_platform::MouseMotionPolicy {
            speed: 10,
            acceleration: 0,
            thresholds: [6, 10],
        },
    )
    .unwrap();
    let mut last = start;
    let started = std::time::Instant::now();
    for step in 1..=64 {
        let at = std::time::Duration::from_millis(u64::from(step) * 8);
        std::thread::sleep(at.saturating_sub(started.elapsed()));
        let pos = Point {
            x: start.x + f64::from(step),
            y: start.y + (f64::from(step) / 8.0).round(),
        };
        mouse.observe_raw(
            WindowsRawMousePacket {
                position_screen_px: pos,
                delta: Point {
                    x: pos.x - last.x,
                    y: pos.y - last.y,
                },
                timestamp_ms: 10 + step * 8,
                left_down: false,
                ..down
            },
            pos,
        );
        last = pos;
        if step % 2 == 0 {
            assert!(canvas.render(256, 128, 1.0).is_some());
        }
    }
    println!(
        "synthetic Windows raw packets over {:?}, 32 scene frames",
        started.elapsed()
    );
    assert!(mouse.end(WindowsMouseEvent {
        message: WindowsMouseMessage::Up,
        timestamp_ms: 523,
        position_client_px: last
    }));
    assert!(canvas.render(256, 128, 1.0).is_some());
    canvas.suspend();
    assert!(!bridge.workspace_failed());
}
