use super::{
    Endpoint, Output, Snapshot, Tool, Value, choices, dimensions, dispatch, effects, int, integer,
    json, node, number, pair, pair_schema, pixel, point, required, text_field,
};
use EditCommand as Edit;
use nyatidraw_api::{
    AffineTransform, EditCommand, EditSource, EditorCommand, FillSettings, LayerTreeNodeId,
    RasterTransform, SelectionMode, TransformCommand,
};

pub(super) fn register(list: &mut Vec<Tool>) {
    let point = pair_schema(-1_048_576, 1_048_576, "[x,y] in signed document pixels");
    let size = pair_schema(1, 16_384, "[width,height] in pixels, up to 16 megapixels");
    let source = choices(&["active", "reference", "visible"]);
    let flag = json!({"type": "boolean"});
    list.push(Tool::new(
        "selection",
        "Change the session selection. Use origin and size for a rectangle, vertices for a polygon, seed for a magic wand, radius for grow/shrink/feather. Defaults to replace, active layer, tolerance 0.",
        false,
        json!({
            "action": choices(&["all","none","invert","layer_alpha","rectangle","polygon","wand","grow","shrink","feather"]),
            "mode": choices(&["replace","add","subtract"]),
            "origin": point,
            "size": size,
            "vertices": {"type": "array","items": point,
            "minItems": 3,
            "maxItems": 4096},
            "seed": point,
            "source": source,
            "tolerance": integer(0,255),
            "radius": integer(1,64)
        }),
        &["action"],
        selection,
    ));
    let color = text_field("#RRGGBB or #RRGGBBAA");
    list.push(Tool::new(
        "fill",
        "Fill selected pixels on the active raster, flood from seed, or paint a linear gradient from start to end. Without a selection gradient covers the output page. Flood defaults to active source, exact color, 0 gap, 1 px expansion, antialias on.",
        false,
        json!({
            "action": choices(&["selection","flood","gradient"]),
            "color": color,
            "seed": point,
            "source": source,
            "tolerance": integer(0,255),
            "gap": integer(0,8),
            "expand": integer(0,64),
            "antialias": flag,
            "start": point,
            "end": point,
            "endColor": color
        }),
        &["action","color"],
        fill,
    ));
    list.push(Tool::new(
        "edit",
        "Move or center the selection (otherwise active raster). delete_selected requires a selection. clear_layer erases the whole active raster including off-page pixels. resize_page changes bounds without scaling art. crop_page rebases artwork to selection bounds.",
        false,
        json!({
            "action": choices(&["move","center","delete_selected","clear_layer","resize_page","crop_page"]),
            "offset": point,
            "horizontal": flag,
            "vertical": flag,
            "size": size
        }),
        &["action"],
        edit,
    ));
    list.push(Tool::new(
        "transform",
        "Transform the selected pixels or active raster. Smooth: scale percentages, clockwise degrees about center, optional group id. Pixel: quarterTurns and optional final size, nearest neighbor about top left. Flips precede rotation, offset is applied last.",
        false,
        json!({
            "mode": choices(&["smooth","pixel"]),
            "offset": point,
            "flipX": flag,
            "flipY": flag,
            "scale": pair_schema(1,1600,"[x percent,y percent], default [100,100]"),
            "degrees": {"type": "number","minimum": -360,
            "maximum": 360},
            "group": text_field("g:ID, smooth mode only"),
            "quarterTurns": integer(0,3),
            "size": size
        }),
        &["mode"],
        transform,
    ));
}

fn source(args: &Value) -> EditSource {
    match args["source"].as_str() {
        Some("visible") => EditSource::AllVisible,
        Some("reference") => EditSource::ReferenceLayers,
        _ => EditSource::ActiveLayer,
    }
}
fn selection(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let mode = match args["mode"].as_str() {
        Some("add") => SelectionMode::Add,
        Some("subtract") => SelectionMode::Subtract,
        _ => SelectionMode::Replace,
    };
    let radius = || number(args, "radius");
    let cmd = match required(args, "action")? {
        "all" => Edit::SelectAll,
        "none" => Edit::ClearSelection,
        "invert" => Edit::InvertSelection,
        "layer_alpha" => Edit::SelectLayerAlpha,
        "rectangle" => {
            let [left, top] = point(&args["origin"])?;
            let [width, height] = dimensions(&args["size"])?;
            let (right, bottom) = (left + width.cast_signed(), top + height.cast_signed());
            Edit::CombineLasso {
                vertices: vec![[left, top], [right, top], [right, bottom], [left, bottom]],
                mode,
            }
        }
        "polygon" => {
            let v = args["vertices"]
                .as_array()
                .filter(|v| (3..=4096).contains(&v.len()))
                .ok_or("Expected 3 to 4096 vertices")?;
            Edit::CombineLasso {
                vertices: v.iter().map(point).collect::<Result<_, _>>()?,
                mode,
            }
        }
        "wand" => Edit::CombineWand {
            seed: point(&args["seed"])?,
            tolerance: int(args, "tolerance", 0)?,
            source: source(args),
            mode,
        },
        "grow" => Edit::GrowSelection { radius: radius()? },
        "shrink" => Edit::ShrinkSelection { radius: radius()? },
        "feather" => Edit::FeatherSelection { radius: radius()? },
        _ => return Err("Unknown selection action".into()),
    };
    dispatch(endpoint, snapshot, EditorCommand::Edit(cmd))
}
fn fill(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let color = pixel(&args["color"])?;
    let cmd = match required(args, "action")? {
        "selection" if snapshot.selection.is_some() => Edit::FillSelection { color },
        "selection" => return Err("Make a selection first".into()),
        "gradient" => Edit::GradientSelection {
            start: point(&args["start"])?,
            end: point(&args["end"])?,
            start_color: color,
            end_color: pixel(&args["endColor"])?,
        },
        "flood" => Edit::FloodFillAdvanced {
            seed: point(&args["seed"])?,
            tolerance: int(args, "tolerance", 0)?,
            source: source(args),
            color,
            settings: FillSettings {
                gap_close_px: int(args, "gap", 0)?,
                expand_px: int(args, "expand", 1)?,
                antialias: args["antialias"].as_bool().unwrap_or(true),
            },
        },
        _ => return Err("Unknown fill action".into()),
    };
    dispatch(endpoint, snapshot, EditorCommand::Edit(cmd))
}

fn edit(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let cmd = match required(args, "action")? {
        "move" => Edit::MoveArtwork {
            offset: point(&args["offset"])?,
        },
        "center" => Edit::CenterArtwork {
            horizontal: args["horizontal"].as_bool().unwrap_or(true),
            vertical: args["vertical"].as_bool().unwrap_or(true),
        },
        "clear_layer" => Edit::ClearActiveLayer,
        "delete_selected" if snapshot.selection.is_some() => Edit::DeleteSelectedPixels,
        "crop_page" if snapshot.selection.is_some() => Edit::CropPageToSelection,
        "crop_page" | "delete_selected" => return Err("Make a selection first".into()),
        "resize_page" => Edit::ResizePage {
            size: dimensions(&args["size"])?,
        },
        _ => return Err("Unknown edit action".into()),
    };
    dispatch(endpoint, snapshot, EditorCommand::Edit(cmd))
}

fn transform(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let offset = args
        .get("offset")
        .map(point)
        .transpose()?
        .unwrap_or_default();
    let flip_x = args["flipX"].as_bool().unwrap_or(false);
    let flip_y = args["flipY"].as_bool().unwrap_or(false);
    if required(args, "mode")? == "pixel" {
        if ["scale", "group", "degrees"]
            .iter()
            .any(|k| args.get(k).is_some())
        {
            return Err("scale, group and degrees require smooth mode".into());
        }
        let value = RasterTransform {
            offset,
            flip_x,
            flip_y,
            quarter_turns: int(args, "quarterTurns", 0)?,
            size: args.get("size").map(dimensions).transpose()?,
        };
        return dispatch(
            endpoint,
            snapshot,
            EditorCommand::Edit(Edit::Transform(value)),
        );
    }
    if args.get("quarterTurns").is_some() || args.get("size").is_some() {
        return Err("quarterTurns and size require pixel mode".into());
    }
    let start = match args["group"].as_str().map(node).transpose()? {
        Some(LayerTreeNodeId::Group(id)) => TransformCommand::BeginGroup(id),
        Some(_) => return Err("Expected group id".into()),
        None => TransformCommand::Begin,
    };
    let scale = args
        .get("scale")
        .map(|v| pair(v, 1, 1600))
        .transpose()?
        .unwrap_or([100, 100]);
    #[allow(clippy::cast_possible_truncation)]
    let transform = AffineTransform {
        offset_milli: offset.map(|n| i64::from(n) * 1000),
        scale_ppm: scale.map(|n| n.cast_unsigned() * 10_000),
        rotation_millidegrees: (args["degrees"].as_f64().unwrap_or(0.) * 1000.).round() as i32,
        flip_x,
        flip_y,
    };
    effects::apply_preview(
        endpoint,
        snapshot,
        Edit::FreeTransform(start),
        &Edit::FreeTransform(TransformCommand::Preview(transform)),
    )
}
