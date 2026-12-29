//! Check closed, segmented and per-dab rendering on the same adapter.
use nyatidraw_brush::BrushDab;
use nyatidraw_input::Point;
use nyatidraw_paint_gpu::GpuRoundDabPainter;

const WIDTH: u32 = 37;
const HEIGHT: u32 = 29;

struct ProbeFixture {
    name: &'static str,
    brush_rgba8: [u8; 4],
    dabs: Vec<BrushDab>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        ..Default::default()
    }))?;
    let adapter_info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("nyatidraw-gpu-batch-probe"),
        ..Default::default()
    }))?;

    let fixtures = probe_fixtures();
    for fixture in &fixtures {
        let mut painter =
            GpuRoundDabPainter::new(&device, &queue, rgba8_to_float(fixture.brush_rgba8));
        compare_batches(
            &device,
            &queue,
            &mut painter,
            &fixture.dabs,
            fixture.name,
            [0; 4],
        )?;
    }
    let mut eraser = GpuRoundDabPainter::new_eraser(&device, &queue);
    compare_batches(
        &device,
        &queue,
        &mut eraser,
        &overlapping_dabs(7, 18.25, 14., 5.25, 0.38, 0.52),
        "eraser",
        [128, 64, 32, 128],
    )?;
    println!(
        "gpu_batch_equivalence adapter={:?} backend={:?} cases={} exact=true",
        adapter_info.name,
        adapter_info.backend,
        fixtures.len() + 1
    );
    Ok(())
}

fn compare_batches(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    painter: &mut GpuRoundDabPainter,
    dabs: &[BrushDab],
    name: &str,
    base: [u8; 4],
) -> Result<(), String> {
    let initial = base.repeat((WIDTH * HEIGHT) as usize);
    let mut reference = None;
    for size in [dabs.len().max(1), 3, 1] {
        let tile = painter
            .restore_closed_rgba8(WIDTH, HEIGHT, &initial)
            .map_err(|e| format!("{e:?}"))?;
        for chunk in dabs.chunks(size) {
            painter.apply(&tile, chunk);
        }
        let actual = tile
            .readback_rgba8(device, queue)
            .map_err(|e| format!("{e:?}"))?;
        if reference
            .as_ref()
            .is_some_and(|expected| expected != &actual.pixels)
        {
            return Err(format!(
                "{name}: changing submission size to {size} altered artwork"
            ));
        }
        reference = Some(actual.pixels);
    }
    Ok(())
}

fn rgba8_to_float(rgba8: [u8; 4]) -> [f32; 4] {
    rgba8.map(|channel| f32::from(channel) / 255.0)
}

#[allow(clippy::too_many_lines)]
fn probe_fixtures() -> Vec<ProbeFixture> {
    let mut fixtures = vec![
        ProbeFixture {
            name: "soft_tips_and_clipped_falloff",
            brush_rgba8: [64, 128, 192, 255],
            dabs: vec![
                BrushDab {
                    hardness: 0.0,
                    ..dab(8.25, 7.75, 7.5, 0.9, 0.9)
                },
                BrushDab {
                    hardness: 0.35,
                    ..dab(18.25, 16.125, 6.25, 0.9, 0.8)
                },
                BrushDab {
                    hardness: 0.8,
                    ..dab(36.5, 28.5, 6.0, 0.41, 0.76)
                },
                BrushDab {
                    hardness: 0.0,
                    ..dab(-1.0, 22.0, 7.0, 0.7, 0.65)
                },
            ],
        },
        ProbeFixture {
            name: "soft_dense_overlap",
            brush_rgba8: [232, 24, 192, 255],
            dabs: overlapping_dabs(12, 23.0, 13.0, 7.75, 0.38, 0.52)
                .into_iter()
                .map(|dab| BrushDab {
                    hardness: 0.2,
                    ..dab
                })
                .collect(),
        },
        ProbeFixture {
            name: "overlap_blue",
            brush_rgba8: [64, 128, 192, 255],
            dabs: vec![
                dab(8.25, 7.75, 5.5, 0.78, 0.9),
                dab(11.875, 8.5, 4.375, 0.65, 0.7),
                dab(18.25, 16.125, 6.25, 0.9, 0.8),
                dab(32.375, 24.625, 5.0, 0.55, 0.95),
            ],
        },
        ProbeFixture {
            name: "clipped_red_edges",
            brush_rgba8: [255, 32, 16, 255],
            dabs: vec![
                dab(0.25, 0.5, 5.75, 0.81, 0.63),
                dab(36.75, 0.125, 4.625, 0.53, 0.92),
                dab(0.0, 28.875, 3.875, 0.97, 0.48),
                dab(36.5, 28.5, 6.0, 0.41, 0.76),
            ],
        },
        ProbeFixture {
            name: "low_flow_green",
            brush_rgba8: [8, 240, 72, 255],
            dabs: vec![
                dab(6.125, 20.75, 2.375, 0.08, 0.12),
                dab(7.5, 19.875, 2.625, 0.16, 0.09),
                dab(9.0, 19.0, 3.125, 0.11, 0.17),
                dab(10.375, 18.125, 2.875, 0.22, 0.14),
            ],
        },
        ProbeFixture {
            name: "dense_yellow_overlap",
            brush_rgba8: [252, 216, 12, 255],
            dabs: vec![
                dab(20.125, 5.375, 4.125, 0.95, 0.98),
                dab(20.75, 5.875, 4.125, 0.92, 0.94),
                dab(21.375, 6.375, 4.125, 0.89, 0.91),
                dab(22.0, 6.875, 4.125, 0.86, 0.88),
                dab(22.625, 7.375, 4.125, 0.83, 0.85),
            ],
        },
        ProbeFixture {
            name: "eight_low_alpha_cyan_overlap",
            brush_rgba8: [16, 224, 224, 255],
            dabs: overlapping_dabs(8, 18.25, 18.0, 4.5, 0.12, 0.14),
        },
        ProbeFixture {
            name: "twelve_mid_alpha_magenta_overlap",
            brush_rgba8: [232, 24, 192, 255],
            dabs: overlapping_dabs(12, 23.0, 13.0, 3.75, 0.38, 0.52),
        },
    ];
    for kind in [
        nyatidraw_brush::PencilKind::Mechanical2H,
        nyatidraw_brush::PencilKind::Graphite2B,
    ] {
        use nyatidraw_brush::{
            BrushEvaluator, RoundBrushEvaluator, begin_round_stroke, pencil_preset,
        };
        use nyatidraw_input::{PenButtons, PointerPhase, StylusSample};
        let preset = nyatidraw_brush::BrushPreset {
            size_px: 5.0,
            ..pencil_preset(kind)
        };
        let samples = (0_u32..39)
            .map(|index| StylusSample {
                sequence: u64::from(index),
                timestamp_ns: u64::from(index) * 4_000_000,
                device_id: 1,
                phase: if index == 0 {
                    PointerPhase::Begin
                } else if index == 38 {
                    PointerPhase::End
                } else {
                    PointerPhase::Move
                },
                position_document: Point {
                    x: -124.0 + f64::from(index % 13) * 2.0,
                    y: -119.0 + f64::from(index / 13) * 3.0,
                },
                #[allow(clippy::cast_precision_loss)]
                pressure: 0.1 + (index % 13) as f32 * 0.075,
                tilt: None,
                twist_radians: None,
                tangential_pressure: None,
                buttons: PenButtons::default(),
                eraser: false,
                viewport_revision: 0,
            })
            .collect::<Vec<_>>();
        let mut evaluator = RoundBrushEvaluator::new(42);
        let mut dabs = Vec::new();
        let mut stroke = begin_round_stroke(&mut evaluator, &preset, samples[0], &mut dabs);
        evaluator.push(&mut stroke, &samples[1..], &mut dabs);
        evaluator.end(stroke, &mut dabs);
        fixtures.push(ProbeFixture {
            name: match kind {
                nyatidraw_brush::PencilKind::Mechanical2H => "pencil_2h_signed_pressure_grain",
                nyatidraw_brush::PencilKind::Graphite2B => "pencil_2b_signed_pressure_grain",
            },
            brush_rgba8: [0, 0, 0, 255],
            dabs: dabs
                .into_iter()
                .map(|dab| dab.to_local(-128, -128))
                .collect(),
        });
    }
    fixtures.extend(short_stroke_fixtures());
    fixtures
}

fn short_stroke_fixtures() -> Vec<ProbeFixture> {
    use nyatidraw_brush::{
        BrushEvaluator, BrushPreset, PencilKind, RoundBrushEvaluator, begin_round_stroke,
        pencil_preset,
    };
    use nyatidraw_input::{PenButtons, PointerPhase, StylusSample};
    let mut fixtures = Vec::new();
    for (name, engine, pressure) in [
        ("pencil_legacy_tap", 3, 0.5),
        ("pencil_tap_half_pressure", 5, 0.5),
        ("pencil_tap_zero_pressure", 5, 0.0),
        ("pencil_tap_low_pressure", 5, 0.1),
        ("pencil_pressure_onset", 5, 0.0),
    ] {
        let preset = BrushPreset {
            engine_version: engine,
            ..pencil_preset(PencilKind::Mechanical2H)
        };
        let first = StylusSample {
            sequence: 1,
            timestamp_ns: 1,
            device_id: 1,
            phase: PointerPhase::Begin,
            position_document: Point { x: 21.0, y: 12.0 },
            pressure,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 0,
        };
        let mut evaluator = RoundBrushEvaluator::default();
        let mut dabs = Vec::new();
        let mut token = begin_round_stroke(&mut evaluator, &preset, first, &mut dabs);
        if name == "pencil_pressure_onset" {
            evaluator.push(
                &mut token,
                &[StylusSample {
                    sequence: 2,
                    phase: PointerPhase::Move,
                    pressure: 1.0,
                    ..first
                }],
                &mut dabs,
            );
        }
        evaluator.end(token, &mut dabs);
        fixtures.push(ProbeFixture {
            name,
            brush_rgba8: [0, 0, 0, 255],
            dabs,
        });
    }
    fixtures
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

fn overlapping_dabs(
    count: usize,
    start_x: f64,
    start_y: f64,
    radius_px: f32,
    opacity: f32,
    flow: f32,
) -> Vec<BrushDab> {
    (0..count)
        .map(|index| {
            let offset = f64::from(u32::try_from(index).expect("fixture count fits u32")) * 0.375;
            dab(
                start_x + offset,
                start_y + offset * 0.75,
                radius_px,
                opacity,
                flow,
            )
        })
        .collect()
}
