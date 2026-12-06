use nyatidraw_api::{AnimationCommand, CanvasSpec};
use nyatidraw_project_web::WebProject;
use nyatidraw_tiles::{TILE_BYTE_LEN, TileKey, TileObject, TileSnapshot};
use nyatidraw_web_core::WebDocument;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let canvas = CanvasSpec {
        width_px: 1920,
        height_px: 1080,
        pixels_per_inch: 96,
    };
    let mut source = WebDocument::new_with_white_background(canvas)?;
    let mut drawing_layers = Vec::new();
    for name in ["drawing-a", "drawing-b"] {
        source.add_layer(name)?;
        drawing_layers.push(source.active_layer());
    }
    let mut objects = source
        .snapshot()
        .iter()
        .map(|(key, tile)| (key, tile.clone()))
        .collect::<Vec<_>>();
    for (layer_index, layer) in drawing_layers.into_iter().enumerate() {
        for tile_index in 0..6 {
            let mut pixels = vec![0; TILE_BYTE_LEN];
            pixels[layer_index * 4..layer_index * 4 + 4].copy_from_slice(&[
                40 + u8::try_from(tile_index).unwrap(),
                90,
                180,
                255,
            ]);
            objects.push((
                TileKey {
                    layer,
                    mip: 0,
                    x: tile_index,
                    y: i32::try_from(layer_index).unwrap(),
                },
                TileObject::new(pixels).map_err(|error| format!("tile: {error:?}"))?,
            ));
        }
    }
    let tiles =
        TileSnapshot::from_objects(objects).map_err(|error| format!("snapshot: {error:?}"))?;
    let layers = source.layers().clone();
    let active = source.active_layer();
    let mut document =
        WebDocument::from_animation_snapshot(canvas, tiles, layers, active, None, None)?;
    document.apply_animation_command(AnimationCommand::Enable)?;
    let first = document.active_frame().ok_or("missing first frame")?;
    println!(
        "canvas={}x{} tiles={} unique_objects={} frames=1",
        canvas.width_px,
        canvas.height_px,
        document.snapshot().len(),
        document.snapshot().unique_object_len()
    );
    for expected in 2..=10 {
        match document.apply_animation_command(AnimationCommand::Duplicate(first)) {
            Ok(_) => println!(
                "frames={} tiles={} unique_objects={} result=ok",
                expected,
                document.snapshot().len(),
                document.snapshot().unique_object_len()
            ),
            Err(error) => {
                println!(
                    "frames={} tiles={} unique_objects={} result=ERR {}",
                    expected,
                    document.snapshot().len(),
                    document.snapshot().unique_object_len(),
                    error
                );
                break;
            }
        }
    }
    let mut project = WebProject::from_document(document);
    let bytes = project.encode_ntdr()?;
    println!("encoded_ntdr_bytes={}", bytes.len());
    let mut reopened = WebProject::decode_ntdr(&bytes)?;
    println!(
        "reopened_frames={} reopened_tiles={}",
        reopened
            .animation_timeline()
            .map_or(0, |t| t.frames().len()),
        reopened.snapshot().len()
    );
    let reopened_first = reopened.active_frame().ok_or("missing reopened frame")?;
    reopened.apply_animation_command(AnimationCommand::Duplicate(reopened_first))?;
    println!(
        "reopened_additional_frame=ok frames={} tiles={}",
        reopened
            .animation_timeline()
            .map_or(0, |t| t.frames().len()),
        reopened.snapshot().len()
    );
    Ok(())
}
