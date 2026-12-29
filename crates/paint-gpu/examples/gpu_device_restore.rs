//! Capture GPU-painted pixels and restore them exactly on two fresh devices.
use nyatidraw_brush::BrushDab;
use nyatidraw_input::Point;
use nyatidraw_paint_gpu::GpuRoundDabPainter;

const WIDTH: u32 = 37;
const HEIGHT: u32 = 29;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        ..Default::default()
    }))?;
    let adapter_info = adapter.get_info();
    let pixels = closed_snapshot(&adapter)?;
    for _ in 0..2 {
        restore_once(&adapter, &pixels)?;
    }
    println!(
        "gpu_device_restore adapter={:?} backend={:?} exact=true",
        adapter_info.name, adapter_info.backend
    );
    Ok(())
}

fn closed_snapshot(adapter: &wgpu::Adapter) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
    let mut painter =
        GpuRoundDabPainter::new(&device, &queue, [64. / 255., 128. / 255., 192. / 255., 1.]);
    let tile = painter.create_working_tile(WIDTH, HEIGHT);
    painter.apply(
        &tile,
        &[
            dab(3.25, 4.75, 4.5, 0.8, 0.9),
            dab(11.875, 8.5, 4.375, 0.65, 0.7),
            dab(18.25, 16.125, 6.25, 0.9, 0.8),
            dab(34.375, 27.625, 5.0, 0.55, 0.95),
        ],
    );
    let pixels = tile
        .readback_rgba8(&device, &queue)
        .map_err(|e| format!("initial capture: {e:?}"))?
        .pixels;
    if pixels.iter().all(|v| *v == 0) {
        return Err("empty initial image".into());
    }
    Ok(pixels)
}

fn restore_once(
    adapter: &wgpu::Adapter,
    snapshot: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("nayati-gpu-device-restore-probe"),
        ..Default::default()
    }))?;
    let painter = GpuRoundDabPainter::new(&device, &queue, [0.0; 4]);
    let tile = painter
        .restore_closed_rgba8(WIDTH, HEIGHT, snapshot)
        .map_err(|error| std::io::Error::other(format!("GPU restore failed: {error:?}")))?;
    let readback = tile
        .readback_rgba8(&device, &queue)
        .map_err(|error| std::io::Error::other(format!("GPU readback failed: {error:?}")))?;
    if snapshot != readback.pixels {
        return Err("recreated texture differs".into());
    }
    Ok(())
}

fn dab(x: f64, y: f64, radius_px: f32, opacity: f32, flow: f32) -> BrushDab {
    BrushDab {
        center: Point { x, y },
        radius_px,
        opacity,
        flow,
        hardness: 1.0,
        surface: nyatidraw_brush::DabSurface::Smooth,
    }
}
