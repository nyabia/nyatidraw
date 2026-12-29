//! Headless release probe: active 30px soft ink at 6%, with/without surrounding
//! signed artwork. Timings include queue completion, not UI or input latency.

use std::time::Instant;

use nyatidraw_api::{ContentRootId, GroupId, LayerBlendMode, LayerId};
use nyatidraw_brush::BrushDab;
use nyatidraw_document::{GroupNode, LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_input::{Point, ViewportTransform};
use nyatidraw_paint_gpu::{GpuCompositeScene, GpuRoundDabPainter, LiveStrokeDisposition};
use nyatidraw_tiles::{TILE_BYTE_LEN, TileKey};

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const INK: LayerId = LayerId(1);

fn main() -> Result<()> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
    println!(
        "adapter={:?} backend={:?} os={} release={}",
        info.name,
        info.backend,
        std::env::consts::OS,
        !cfg!(debug_assertions)
    );
    for side in [1, 8] {
        measure(&device, &queue, side)?;
    }
    Ok(())
}

fn measure(device: &wgpu::Device, queue: &wgpu::Queue, side: i32) -> Result<()> {
    let mut scene = GpuCompositeScene::new(device, queue, [1024, 768], tree()?).map_err(err)?;
    let mut pixels = vec![0; TILE_BYTE_LEN];
    for y in 1..=side {
        for x in 1..=side {
            let key = TileKey {
                layer: INK,
                mip: 0,
                x: -x,
                y: -y,
            };
            let color = [u8::try_from(11 * x)?, 47, u8::try_from(13 * y)?, 128];
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&color);
            }
            scene.upload_closed_tile(key, &pixels).map_err(err)?;
        }
    }
    let viewport = ViewportTransform {
        revision: 0,
        window_origin_physical: Point::default(),
        physical_size: [1288, 1009],
        dpi_scale: 1.0,
        pan: Point {
            x: 644.125,
            y: 504.75,
        },
        zoom: 0.06,
        rotation_radians: 0.0,
        mirrored_horizontal: false,
    };
    scene.render_viewport(viewport).map_err(err)?;
    let before = display_hash(&scene)?;
    let mut painter = GpuRoundDabPainter::new(device, queue, [0.9, 0.1, 0.1, 1.0]);
    let token = scene.begin_live_stroke(INK).map_err(err)?;
    let mut times = Vec::new();
    let mut dabs = Vec::with_capacity(96);
    for frame in 0..44 {
        dabs.clear();
        for i in 0..96 {
            let phase = (frame * 96 + i) % 768;
            let x = f64::from(384 - (phase - 384_i32).abs()) * 1.75 - 448.0;
            dabs.push(BrushDab {
                center: Point {
                    x,
                    y: -80.0 + 60.0 * (x / 95.0 + f64::from(frame) * 0.02).sin(),
                },
                radius_px: 15.0,
                hardness: 0.2,
                opacity: 0.75,
                flow: 0.6,
                surface: nyatidraw_brush::DabSurface::Smooth,
            });
        }
        let start = Instant::now();
        scene
            .apply_live_dabs(&mut painter, token, &dabs)
            .map_err(err)?;
        scene.render_viewport(viewport).map_err(err)?;
        device.poll(wgpu::PollType::wait_indefinitely())?;
        if frame >= 4 {
            times.push(start.elapsed().as_micros());
        }
    }
    let live = display_hash(&scene)?;
    if live == before {
        return Err("ink was not displayed".into());
    }
    scene
        .finish_live_stroke(token, LiveStrokeDisposition::Cancel)
        .map_err(err)?;
    scene.render_viewport(viewport).map_err(err)?;
    if display_hash(&scene)? != before {
        return Err("cancel changed signed artwork".into());
    }
    times.sort_unstable();
    let percentile = |p: usize| times[(p * times.len()).div_ceil(100) - 1];
    println!(
        "signed_tiles={} frames={} gpu_completed_us p50={} p95={} p99={} base={before:016x} live={live:016x} cancel_exact=true",
        side * side,
        times.len(),
        percentile(50),
        percentile(95),
        percentile(99)
    );
    Ok(())
}

fn tree() -> Result<LayerTree> {
    Ok(LayerTree::new(GroupNode {
        id: GroupId(2),
        name: "Root".into(),
        visible: true,
        opacity_u16: u16::MAX,
        clip_to_below: false,
        blend_mode: LayerBlendMode::Normal,
        children: vec![LayerTreeNode::Raster(LayerNode {
            id: INK,
            name: "Ink".into(),
            visible: true,
            locked: false,
            alpha_locked: false,
            reference: false,
            mask: None,
            clip_to_below: false,
            blend_mode: LayerBlendMode::Normal,
            opacity_u16: u16::MAX,
            content_root: ContentRootId(0),
            color_effect: None,
        })],
    })
    .map_err(err)?)
}

fn display_hash(scene: &GpuCompositeScene) -> Result<u64> {
    let pixels = scene
        .readback_display()
        .map_err(err)?
        .ok_or("missing display")?;
    Ok(pixels
        .pixels
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash: u64, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        }))
}

fn err(error: impl std::fmt::Debug) -> std::io::Error {
    std::io::Error::other(format!("{error:?}"))
}
