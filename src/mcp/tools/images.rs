use super::{
    BASE64, Endpoint, Output, Snapshot, Tool, Value, active, choices, dimensions, info, int,
    integer, json, node, pair_schema, pixel, point, quantize, raster, raster_name, required,
    text_field,
};
use crate::native_canvas::assistant::Change;
use base64::Engine as _;
use nyatidraw_api::{GroupId, LayerBlendMode, LayerId, LayerTreeNodeId};
use nyatidraw_document::{GroupNode, LayerTree, LayerTreeNode};
use nyatidraw_editor::layer_edit::{PreparedLayerEdit, empty_raster};
use nyatidraw_tiles::FlattenedRgba8;

fn region() -> Value {
    json!({
        "origin":pair_schema(-1_048_576,1_048_576,"Signed document coordinates [left,top]. Defaults to [0,0]."),
        "size":pair_schema(1,16_384,"Document [width,height], up to 16 MP.")
    })
}

pub(super) fn register(list: &mut Vec<Tool>) {
    let mut read = region();
    read["layer"] = text_field(
        "Optional r:ID to read uncomposited raster pixels, even if hidden. Omit for the visible frame.",
    );
    let asset = json!({"type":"integer","minimum":1,"maximum":32,"description":"One PNG slot from project_info.assets, registered by the user."});
    read["asset"] = asset.clone();
    read["max_edge"] = integer(1, 16_384);
    list.push(Tool::new(
        "read_image",
        "Read committed artwork as inline PNG, without cursor, paper or grid. Defaults to the page reduced to at most 1536px on the long side. Specify a signed region to inspect off-page content. For a registered asset, pass only asset and optional max_edge.",
        true,
        read,
        &[],
        image,
    ));
    let mut props = region();
    props["name"] = text_field("New layer name");
    props["anchor"] = text_field("Existing layer or group id. Defaults to active raster.");
    props["position"] = choices(&["above", "below"]);
    props["scale"] = integer(1, 128);
    props["opacity"] = json!({"type":"number","minimum":0,"maximum":1});
    props["reference"] = json!({"type":"boolean"});
    let mut png = props.clone();
    png["asset"] = asset;
    png["png"] = text_field(
        "Base64 PNG bytes, with optional data:image/png;base64, prefix. No URLs or paths.",
    );
    list.push(Tool::new(
        "place_image",
        "Insert either inline png OR a registered asset on a new layer above or below an anchor stack. Use origin to offset it, scale for integer pixel magnification, and size to tile or crop. Does not rescale the canvas. One undo step.",
        false,
        png,
        &["name"],
        place,
    ));
    props["palette"] = json!({"type":"array","items":text_field("#RRGGBB or #RRGGBBAA"),"minItems":1,"maxItems":16});
    props["rows"] = json!({"type":"array","items":text_field("One row of hex palette indices, '.' for transparent"),"minItems":1,"maxItems":256});
    list.push(Tool::new(
        "place_pattern",
        "Create a new layer from a palette-indexed tile. Each row uses indices 0 through F or transparent dots. Defaults to one copy. Specify size to repeat across an area, scale for the cell size in pixels.",
        false,
        props,
        &["name","rows","palette"],
        pattern,
    ));
}

fn region_origin(args: &Value) -> Result<[i32; 2], String> {
    args.get("origin")
        .map(point)
        .transpose()
        .map(Option::unwrap_or_default)
}

fn isolated(snapshot: &Snapshot, id: LayerId) -> Result<LayerTree, String> {
    if snapshot.tree.raster(id).is_none() {
        return Err("Raster not found in current frame".into());
    }
    LayerTree::new(GroupNode {
        id: snapshot.tree.root_id(),
        name: "Layer".into(),
        clip_to_below: false,
        visible: true,
        opacity_u16: u16::MAX,
        blend_mode: LayerBlendMode::Normal,
        children: vec![LayerTreeNode::Raster(empty_raster(id, "Pixels".into()))],
    })
    .map_err(|e| format!("Invalid layer: {e:?}"))
}

fn image(_: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    if let Some(id) = args.get("asset") {
        if ["origin", "size", "layer"]
            .iter()
            .any(|k| args.get(k).is_some())
        {
            return Err("Asset reads only accept asset and max_edge".into());
        }
        return encode_image(snapshot, args, &registered_png(id)?, [0, 0], None);
    }
    let origin = region_origin(args)?;
    let mut region = snapshot.ui.canvas;
    if let Some(size) = args.get("size") {
        [region.width_px, region.height_px] = dimensions(size)?;
    }
    if u64::from(region.width_px) * u64::from(region.height_px) > 16_777_216 {
        return Err("Request a smaller region, up to 16 megapixels.".into());
    }
    let layer = args["layer"].as_str().map(raster).transpose()?;
    let tree = layer.map(|id| isolated(snapshot, id)).transpose()?;
    let surface = nyatidraw_paint_cpu::flatten_layer_region_rgba8(
        &snapshot.tiles,
        tree.as_ref().unwrap_or(&snapshot.tree),
        region,
        origin,
    )
    .map_err(|e| format!("Cannot render region: {e:?}"))?;
    encode_image(snapshot, args, &surface, origin, layer)
}

fn encode_image(
    snapshot: &Snapshot,
    args: &Value,
    surface: &FlattenedRgba8,
    origin: [i32; 2],
    layer: Option<LayerId>,
) -> Result<Output, String> {
    let edge: u32 = int(args, "max_edge", 1536)?;
    let size = [surface.width, surface.height];
    let longest = size[0].max(size[1]);
    let output = if edge >= longest {
        size
    } else {
        size.map(|n| ((n * edge + longest / 2) / longest).max(1))
    };
    let png = if output == size {
        nyatidraw_png_io::encode_png_bytes(surface)
    } else {
        nyatidraw_png_io::encode_png_reduced_bytes(surface, output)
    }
    .map_err(|e| e.to_string())?;
    if png.len() > 30 * 1024 * 1024 {
        return Err("PNG too large. Use a smaller max_edge or crop.".into());
    }
    Ok(Output {
        data: json!({"revision":snapshot.ui.revision.0,"origin":origin,"size":size,"pngSize":output,"asset":args["asset"],"layer":layer.map(raster_name)}),
        png: Some(png),
    })
}

fn registered_png(id: &Value) -> Result<FlattenedRgba8, String> {
    use std::{fs::File, io::Read};
    const MAX: u64 = 32 * 1024 * 1024;
    let path = id
        .as_u64()
        .and_then(|n| n.checked_sub(1))
        .and_then(|n| usize::try_from(n).ok())
        .and_then(|i| crate::mcp::assets().get(i))
        .ok_or("Unknown PNG asset")?;
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err("PNG slot has no regular file yet.".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX + 1).read_to_end(&mut bytes))
        .map_err(|_| "Could not read the registered PNG")?;
    if bytes.len() as u64 > MAX {
        return Err("Asset exceeds 32 MiB".into());
    }
    nyatidraw_png_io::decode_png_surface(&bytes, 16_777_216, 16_384).map_err(|e| e.to_string())
}

fn place(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    if let Some(id) = args.get("asset") {
        if args.get("png").is_some() {
            return Err("Choose either asset or png".into());
        }
        return insert(endpoint, snapshot, args, &registered_png(id)?);
    }
    let encoded = required(args, "png")?;
    let data = BASE64
        .decode(
            encoded
                .strip_prefix("data:image/png;base64,")
                .unwrap_or(encoded),
        )
        .map_err(|_| "Invalid base64 PNG")?;
    let surface = nyatidraw_png_io::decode_png_surface(&data, 16_777_216, 16_384)
        .map_err(|e| e.to_string())?;
    insert(endpoint, snapshot, args, &surface)
}

fn pattern(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let palette = args["palette"]
        .as_array()
        .filter(|v| (1..=16).contains(&v.len()))
        .ok_or("Provide 1 to 16 colors")?
        .iter()
        .map(pixel)
        .collect::<Result<Vec<_>, _>>()?;
    let rows = args["rows"]
        .as_array()
        .filter(|v| (1..=256).contains(&v.len()))
        .ok_or("Provide 1 to 256 pattern rows")?;
    let width = rows[0]
        .as_str()
        .map(str::len)
        .filter(|w| (1..=256).contains(w))
        .ok_or("Pattern width must be 1 to 256")?;
    let mut pixels = Vec::with_capacity(rows.len() * width * 4);
    for row in rows {
        let row = row
            .as_str()
            .filter(|r| r.is_ascii() && r.len() == width)
            .ok_or("All pattern rows must be the same length")?;
        for ch in row.chars() {
            let px = if ch == '.' {
                [0; 4]
            } else {
                ch.to_digit(16)
                    .and_then(|i| palette.get(i as usize).copied())
                    .ok_or("Unknown palette index")?
            };
            pixels.extend_from_slice(&px);
        }
    }
    insert(
        endpoint,
        snapshot,
        args,
        &FlattenedRgba8 {
            pixels,
            width: u32::try_from(width).map_err(|_| "Pattern too wide")?,
            height: u32::try_from(rows.len()).map_err(|_| "Pattern too tall")?,
            origin_x: 0,
            origin_y: 0,
        },
    )
}

fn anchor(snapshot: &Snapshot, args: &Value) -> Result<(GroupId, usize), String> {
    let mut id = match args["anchor"].as_str() {
        Some(key) => node(key)?,
        None => LayerTreeNodeId::Raster(active(snapshot)?),
    };
    if args["position"] != "below" {
        return snapshot
            .tree
            .insertion_above_clipping_run(id)
            .ok_or_else(|| "Missing anchor".into());
    }
    let (parent, mut index) = snapshot.tree.parent_and_index(id).ok_or("Missing anchor")?;
    while snapshot
        .ui
        .layers
        .iter()
        .any(|l| l.id == id && l.clip_to_below)
    {
        index = index.checked_sub(1).ok_or("Missing clipping base")?;
        id = snapshot
            .ui
            .layers
            .iter()
            .find(|l| l.parent == parent && l.index == index)
            .ok_or("Missing clipping base")?
            .id;
    }
    Ok((parent, index))
}

fn insert(
    endpoint: &mut Endpoint,
    snapshot: &Snapshot,
    args: &Value,
    surface: &FlattenedRgba8,
) -> Result<Output, String> {
    let (parent, index) = anchor(snapshot, args)?;
    let origin = region_origin(args)?;
    let scale: u32 = int(args, "scale", 1)?;
    let size = args
        .get("size")
        .map(dimensions)
        .transpose()?
        .unwrap_or([surface.width * scale, surface.height * scale]);
    let id = LayerId(snapshot.next_layer);
    let mut layer = empty_raster(id, required(args, "name")?.trim().to_string());
    layer.reference = args["reference"].as_bool().unwrap_or(false);
    layer.opacity_u16 = quantize(args["opacity"].as_f64().unwrap_or(1.), u16::MAX);
    let mut tree = snapshot.tree.clone();
    tree.insert(parent, index, LayerTreeNode::Raster(layer))
        .map_err(|e| format!("Cannot insert image layer: {e:?}"))?;
    if snapshot.tiles.keys().any(|k| k.layer == id) {
        return Err("Layer already exists".into());
    }
    let pixels = endpoint
        .patterns
        .place(&snapshot.renderer, id, surface, origin, size, scale)?;
    let tiles = snapshot
        .tiles
        .with_replacements(pixels)
        .map_err(|e| format!("Cannot place pixels: {e:?}"))?;
    if snapshot.tiles.root() == tiles.root() {
        return Err("The inserted area is fully transparent.".into());
    }
    let prepared = PreparedLayerEdit {
        tree,
        active: id,
        pixels: None,
    };
    let p = endpoint.change(
        snapshot.ui.revision,
        Change::Layer {
            prepared,
            replacement: Some(tiles),
        },
    )?;
    let mut data = info::status(&p);
    data["inserted"] = json!({"layer":raster_name(id),"origin":origin,"size":size});
    Ok(Output::data(data))
}
