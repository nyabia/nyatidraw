use nyatidraw_brush::{BrushDab, PencilGrain};
use nyatidraw_input::Point;
use nyatidraw_paint_cpu::SelectionMask;
use nyatidraw_paint_gpu::GpuRoundDabPainter;

fn error(value: impl std::fmt::Debug) -> std::io::Error {
    std::io::Error::other(format!("{value:?}"))
}

#[allow(clippy::too_many_lines)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
    let coverage: Vec<u8> = (0..160 * 96)
        .map(|i| [0, 1, 63, 128, 192, 255][i % 6])
        .collect();
    let mask = SelectionMask::from_coverage_at([-16, -16], [160, 96], &coverage).map_err(error)?;
    let mut cases = 0;
    for mode in 0..3 {
        for hardness in [0.25, 1.0] {
            for grain in [
                None,
                Some(PencilGrain {
                    deposit: 90,
                    origin: [0, 0],
                    undercoat: true,
                    continuous: false,
                }),
                Some(PencilGrain {
                    deposit: 208,
                    origin: [0, 0],
                    undercoat: false,
                    continuous: true,
                }),
            ] {
                let mut painter = match mode {
                    0 => GpuRoundDabPainter::new(&device, &queue, [0.0, 1.0, 0.5, 128.0 / 255.0]),
                    1 => GpuRoundDabPainter::new_alpha_locked(
                        &device,
                        &queue,
                        [0.0, 1.0, 0.5, 128.0 / 255.0],
                    ),
                    _ => GpuRoundDabPainter::new_eraser(&device, &queue),
                };
                let selection = painter
                    .create_selection_coverage_at(
                        mask.origin(),
                        mask.dimensions(),
                        mask.coverage_bytes(),
                    )
                    .map_err(error)?;
                painter.set_selection_mask(Some(&selection));
                let before: Vec<u8> = (0..128 * 64)
                    .flat_map(|i| {
                        let alpha = [0, 1, 64, 128, 255][i % 5];
                        [alpha / 2, alpha / 3, 0, alpha]
                    })
                    .collect();
                let tile = painter
                    .restore_closed_rgba8(128, 64, &before)
                    .map_err(error)?;
                let dabs: Vec<_> = (0..12)
                    .map(|index| BrushDab {
                        center: Point {
                            x: 20.0 + f64::from(index) * 4.0,
                            y: 30.0 + f64::from(index % 3) * 3.0,
                        },
                        radius_px: 11.5,
                        opacity: 0.65,
                        flow: 0.55,
                        hardness,
                        surface: grain.map_or(
                            nyatidraw_brush::DabSurface::Smooth,
                            nyatidraw_brush::DabSurface::Graphite,
                        ),
                    })
                    .collect();
                painter.apply(&tile, &dabs);
                let actual = tile.readback_rgba8(&device, &queue).map_err(error)?;
                painter.set_selection_mask(None);
                let baseline = painter
                    .restore_closed_rgba8(128, 64, &before)
                    .map_err(error)?;
                painter.apply(&baseline, &dabs);
                let unselected_readback =
                    baseline.readback_rgba8(&device, &queue).map_err(error)?;
                let mut changed = [0usize; 3];
                for (index, ((old, new), full)) in before
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(actual.pixels.as_chunks::<4>().0)
                    .zip(unselected_readback.pixels.as_chunks::<4>().0)
                    .enumerate()
                {
                    let selected = mask
                        .coverage_signed(i32::try_from(index % 128)?, i32::try_from(index / 128)?);
                    if new[..3].iter().any(|v| *v > new[3])
                        || (mode == 1 && old[3] != new[3])
                        || (mode == 2 && old[3] < new[3])
                    {
                        return Err(format!("invalid alpha at pixel {index}").into());
                    }
                    match selected {
                        0 if new != old => {
                            return Err(format!("unselected pixel {index} changed").into());
                        }
                        255 if new != full => {
                            return Err(format!("fully covered pixel {index} differs").into());
                        }
                        0 => changed[0] += usize::from(old != full),
                        255 => changed[2] += usize::from(old != new),
                        _ => changed[1] += usize::from(old != new && new != full),
                    }
                }
                if changed.contains(&0) {
                    return Err(format!("no meaningful coverage control for mode={mode}, grain={grain:?}: {changed:?}").into());
                }
                cases += 1;
            }
        }
    }
    println!(
        "adapter={:?} backend={:?} release={} cases={cases} physical_pen_proof=false coverage_contract=PASS",
        info.name,
        info.backend,
        !cfg!(debug_assertions)
    );
    Ok(())
}
