//! Real-device probe for transactional live raster strokes.
//!
//! Run with
//! `cargo run --release -p nyatidraw-paint-gpu --example gpu_live_stroke_transaction --locked`.

use nyatidraw_api::{ContentRootId, GroupId, LayerId};
use nyatidraw_brush::BrushDab;
use nyatidraw_document::{GroupNode, LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_input::{Point, ViewportTransform};
use nyatidraw_paint_gpu::{
    GpuCompositeScene, GpuInkReadback, GpuRoundDabPainter, LayerUploadError, LiveStrokeDisposition,
    LiveStrokeError,
};
use nyatidraw_tiles::{TILE_BYTE_LEN, TILE_EDGE, TileKey, TileSnapshot};

const SIZE: u32 = 256;
const ROOT: GroupId = GroupId(700);
const BOTTOM: LayerId = LayerId(701);
const INK: LayerId = LayerId(702);

#[allow(clippy::too_many_lines)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        ..Default::default()
    }))?;
    let adapter_info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("nayati-live-stroke-transaction-probe"),
        ..Default::default()
    }))?;

    let mut scene =
        GpuCompositeScene::new(&device, &queue, [SIZE, SIZE], tree().map_err(debug_error)?)
            .map_err(debug_error)?;
    scene
        .upload_layer_rgba8(BOTTOM, &solid([12, 34, 56, 255]))
        .map_err(debug_error)?;
    let viewport = identity_viewport();
    scene.render_viewport(viewport).map_err(debug_error)?;
    let base = readback(&scene, &device, &queue)?;
    let mut painter = GpuRoundDabPainter::new(&device, &queue, [1.0, 0.1, 0.05, 1.0]);

    let cancel_token = scene.begin_live_stroke(INK).map_err(debug_error)?;
    match scene.begin_live_stroke(BOTTOM) {
        Err(LiveStrokeError::AlreadyActive(active)) if active == cancel_token => {}
        result => return Err(format!("nested Begin was not rejected: {result:?}").into()),
    }
    match scene.upload_closed_tile(
        TileKey {
            layer: INK,
            mip: 0,
            x: 0,
            y: 0,
        },
        &vec![0; TILE_BYTE_LEN],
    ) {
        Err(LayerUploadError::LiveStrokeActive(active)) if active == cancel_token => {}
        result => return Err(format!("active-layer mutation was not rejected: {result:?}").into()),
    }

    scene
        .apply_live_dabs(&mut painter, cancel_token, &[dab(64.0, 64.0)])
        .map_err(debug_error)?;
    scene.render_viewport(viewport).map_err(debug_error)?;
    let first_live_frame = readback(&scene, &device, &queue)?;
    if first_live_frame == base {
        return Err("first live frame did not change".into());
    }
    scene
        .apply_live_dabs(&mut painter, cancel_token, &[dab(192.0, 192.0)])
        .map_err(debug_error)?;
    scene.render_viewport(viewport).map_err(debug_error)?;
    let second_live_frame = readback(&scene, &device, &queue)?;
    if second_live_frame == first_live_frame {
        return Err("second live frame did not change".into());
    }
    let cancelled = scene
        .finish_live_stroke(cancel_token, LiveStrokeDisposition::Cancel)
        .map_err(debug_error)?;
    if cancelled.dirty_tiles.len() != 2 {
        return Err(format!(
            "cancelled stroke backed {} exact tiles instead of 2",
            cancelled.dirty_tiles.len()
        )
        .into());
    }
    scene.render_viewport(viewport).map_err(debug_error)?;
    let restored = readback(&scene, &device, &queue)?;
    if restored != base {
        return Err("Cancel did not restore the exact base pixels".into());
    }

    let commit_token = scene.begin_live_stroke(INK).map_err(debug_error)?;
    scene
        .apply_live_dabs(&mut painter, commit_token, &[dab(64.0, 192.0)])
        .map_err(debug_error)?;
    scene.render_viewport(viewport).map_err(debug_error)?;
    let commit_preview = readback(&scene, &device, &queue)?;
    scene
        .finish_live_stroke(commit_token, LiveStrokeDisposition::Commit)
        .map_err(debug_error)?;
    scene.render_viewport(viewport).map_err(debug_error)?;
    let committed = readback(&scene, &device, &queue)?;
    if committed != commit_preview || committed == base {
        return Err("Commit did not retain the exact live GPU result".into());
    }

    let replace_source = scene.begin_live_stroke(INK).map_err(debug_error)?;
    scene
        .apply_live_dabs(&mut painter, replace_source, &[dab(200.0, 40.0)])
        .map_err(debug_error)?;
    let replacement = scene.replace_live_stroke(BOTTOM).map_err(debug_error)?;
    if replacement
        .cancelled
        .as_ref()
        .is_none_or(|outcome| outcome.token != replace_source)
        || replacement.active.layer() != BOTTOM
        || replacement.active.ordinal() <= replace_source.ordinal()
    {
        return Err("replacement did not cancel and advance the pinned stroke".into());
    }
    scene.render_viewport(viewport).map_err(debug_error)?;
    if readback(&scene, &device, &queue)? != committed {
        return Err("replacement Begin did not restore the replaced stroke".into());
    }
    match scene.apply_live_dabs(&mut painter, replace_source, &[dab(20.0, 20.0)]) {
        Err(LiveStrokeError::StaleToken { expected, actual })
            if expected == replacement.active && actual == replace_source => {}
        result => return Err(format!("stale stroke token was not rejected: {result:?}").into()),
    }
    scene
        .finish_live_stroke(replacement.active, LiveStrokeDisposition::Cancel)
        .map_err(debug_error)?;

    check_packed_ink(&device, &queue)?;

    println!(
        concat!(
            "{{\"event\":\"gpu_live_stroke_transaction\",",
            "\"adapter_name\":{:?},\"backend\":{:?},\"device_type\":{:?},",
            "\"release_profile\":{},\"cancel_tiles\":{},",
            "\"cancel_exact\":true,\"commit_exact\":true,",
            "\"replacement_cancelled\":true,\"stale_rejected\":true,",
            "\"packed_ink_reloads_signed_and_boundary\":true,",
            "\"pending_readback_cancel_exact\":true,",
            "\"full_document_readbacks_in_live_path\":0,\"pass\":true}}"
        ),
        adapter_info.name,
        adapter_info.backend,
        adapter_info.device_type,
        !cfg!(debug_assertions),
        cancelled.dirty_tiles.len(),
    );
    Ok(())
}

fn check_packed_ink(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut scene = GpuCompositeScene::new(
        device,
        queue,
        [TILE_EDGE + 3, TILE_EDGE],
        tree().map_err(debug_error)?,
    )
    .map_err(debug_error)?;
    let mut painter = GpuRoundDabPainter::new(device, queue, [1.0, 0.0, 0.0, 1.0]);
    let key = |x| TileKey {
        layer: INK,
        mip: 0,
        x,
        y: 0,
    };
    let pixel = |x, y| (y * TILE_EDGE as usize + x) * 4;
    let negative = lit(-10.5, 52.5);
    let token = scene.begin_live_stroke(INK).map_err(debug_error)?;
    scene
        .apply_live_dabs(
            &mut painter,
            token,
            &[negative, lit(64.5, 63.5), lit(136.5, 80.5)],
        )
        .map_err(debug_error)?;
    let packed = scene.copy_live_ink(token).map_err(debug_error)?;
    let tiles = packed_pixels(device, packed)?;
    if tiles.iter().map(|(key, _)| *key).collect::<Vec<_>>() != [key(-1), key(0), key(1)] {
        return Err("packed copy omitted a signed, page or partial tile".into());
    }
    for ((_, bytes), offset) in tiles
        .iter()
        .zip([pixel(117, 52), pixel(64, 63), pixel(8, 80)])
    {
        if bytes[offset..offset + 4] != [255, 0, 0, 255] {
            return Err("packed copy read from the wrong tile origin or row".into());
        }
    }
    let snapshot = TileSnapshot::from_tiles(tiles).map_err(debug_error)?;
    scene
        .commit_materialized_ink(token, &snapshot)
        .map_err(debug_error)?;

    // Discard atlas residency without uploading anything from the caller.
    scene
        .replace_tree(scene.tree().clone())
        .map_err(debug_error)?;
    let viewport = ViewportTransform {
        pan: Point { x: 100.0, y: 0.0 },
        ..identity_viewport()
    };
    scene.render_viewport(viewport).map_err(debug_error)?;
    for x in [-1, 1] {
        let resident = scene
            .readback_resident_raster_tile(key(x))
            .map_err(debug_error)?
            .ok_or("committed sparse tile did not reload")?;
        if resident.pixels
            != snapshot
                .get(key(x))
                .ok_or("missing accepted tile")?
                .pixels()
        {
            return Err("sparse reload lost the accepted pixels".into());
        }
    }

    let token = scene.begin_live_stroke(INK).map_err(debug_error)?;
    let mut eraser = GpuRoundDabPainter::new_eraser(device, queue);
    scene
        .apply_live_dabs(&mut eraser, token, &[negative])
        .map_err(debug_error)?;
    let packed = scene.copy_live_ink(token).map_err(debug_error)?;
    scene
        .finish_live_stroke(token, LiveStrokeDisposition::Cancel)
        .map_err(debug_error)?;

    let old_result = packed_pixels(device, packed)?;
    let [(left, left_bytes), (right, right_bytes)] = old_result.as_slice() else {
        return Err("late eraser copy did not span the page edge".into());
    };
    let center = pixel(117, 52);
    let inside = pixel(0, 52);
    if [*left, *right] != [key(-1), key(0)]
        || left_bytes[center..center + 4] != [0; 4]
        || right_bytes[inside..inside + 4] != [0; 4]
    {
        return Err("rollback rewrote a copy already submitted for mapping".into());
    }
    let restored = scene
        .readback_resident_raster_tile(key(-1))
        .map_err(debug_error)?
        .ok_or("cancelled tile not resident")?;
    if restored.pixels
        != snapshot
            .get(key(-1))
            .ok_or("missing accepted tile")?
            .pixels()
    {
        return Err("pending readback prevented exact GPU rollback".into());
    }
    Ok(())
}

type ReadbackTiles = Vec<(TileKey, Vec<u8>)>;

fn packed_pixels(
    device: &wgpu::Device,
    packed: GpuInkReadback,
) -> Result<ReadbackTiles, Box<dyn std::error::Error>> {
    let buffer = packed.buffer().ok_or("ink copy has no staging buffer")?;
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    receiver.recv()??;
    packed.into_tiles().map_err(debug_error).map_err(Into::into)
}

fn tree() -> Result<LayerTree, nyatidraw_document::LayerTreeError> {
    LayerTree::new(GroupNode {
        clip_to_below: false,
        blend_mode: nyatidraw_api::LayerBlendMode::Normal,
        id: ROOT,
        name: "Root".into(),
        visible: true,
        opacity_u16: u16::MAX,
        children: vec![raster(BOTTOM, "Background"), raster(INK, "Ink")],
    })
}

fn raster(id: LayerId, name: &str) -> LayerTreeNode {
    LayerTreeNode::Raster(LayerNode {
        mask: None,
        alpha_locked: false,
        clip_to_below: false,
        blend_mode: nyatidraw_api::LayerBlendMode::Normal,
        id,
        name: name.into(),
        visible: true,
        locked: false,
        reference: false,
        opacity_u16: u16::MAX,
        content_root: ContentRootId(0),
        color_effect: None,
    })
}

fn identity_viewport() -> ViewportTransform {
    ViewportTransform {
        revision: 1,
        window_origin_physical: Point::default(),
        physical_size: [SIZE, SIZE],
        dpi_scale: 1.0,
        pan: Point::default(),
        zoom: 1.0,
        rotation_radians: 0.0,
        mirrored_horizontal: false,
    }
}

fn lit(x: f64, y: f64) -> BrushDab {
    BrushDab {
        opacity: 1.0,
        flow: 1.0,
        ..dab(x, y)
    }
}

fn dab(x: f64, y: f64) -> BrushDab {
    BrushDab {
        center: Point { x, y },
        radius_px: 18.0,
        opacity: 0.9,
        flow: 0.85,
        hardness: 1.0,
        surface: nyatidraw_brush::DabSurface::Smooth,
    }
}

fn solid(color: [u8; 4]) -> Vec<u8> {
    vec![color; usize::try_from(SIZE * SIZE).expect("fixture pixel count")]
        .into_iter()
        .flatten()
        .collect()
}

fn readback(
    scene: &GpuCompositeScene,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(scene
        .display()
        .ok_or("display texture is missing")?
        .readback_rgba8(device, queue)
        .map_err(debug_error)?
        .pixels)
}

fn debug_error(error: impl std::fmt::Debug) -> std::io::Error {
    std::io::Error::other(format!("{error:?}"))
}
