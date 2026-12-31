use super::{
    Endpoint, Output, Snapshot, Tool, Value, active, choices, color, integer, json, layers,
    quantize, raster, text_field,
};
use crate::native_canvas::assistant::{Change, Stroke};
use nyatidraw_api::{
    BrushMaterial, BrushMode, BrushPresetValues, DrawingTool, Grain, LayerBlendMode, Stamp,
    TaperLength, TipDirection, TipShape, UiProjection,
};

pub(super) fn register(list: &mut Vec<Tool>) {
    list.push(Tool::new(
        "list_brushes",
        "List the editor's built-in painting, texture, stamp, wet and eraser presets, plus available named presets. IDs are used by draw_stroke.",
        true,
        json!({}),
        &[],
        list_brushes,
    ));
    list.push(Tool::new(
        "draw_stroke",
        "Paint one document-space path on a visible unlocked raster with the editor GPU brush. Points are [x,y] or [x,y,pressure] in 0..1. A single point makes a contact. Use list_brushes to choose a preset. A custom 16x16 stamp uses # and . rows. Blend and hardness default to the preset. Hardness is the 0–100% solid core radius on round tips, unavailable on graphite. User brush settings stay unchanged.",
        false,
        json!({
            "layer": text_field("r:ID, defaults to active layer"),
            "preset": text_field("Preset id, defaults to pen.1. Use current for the currently selected painting tool."),
            "color": text_field("Straight sRGB #RRGGBB or #RRGGBBAA. Defaults to foreground."),
            "size": {"type": "number","minimum": 0.1,"maximum": 512},
            "opacity": {"type": "number","exclusiveMinimum": 0,"maximum": 1},
            "seed": integer(0,u32::MAX.into()),
            "hardness": integer(0,100),
            "blend": choices(&["normal","multiply","screen","add","overlay"]),
            "points": {"type": "array","items": {"type": "array","items": {"type": "number"},"minItems": 2,"maxItems": 3},"minItems": 1,"maxItems": 4096},
            "tip": choices(&["round","flat","bristle","leaf","grass","cloud","star","spark","petal","chalk","stamp"]),
            "grain": choices(&["smooth","paper","canvas","hatch","dots","speckle"]),
            "direction": choices(&["fixed","path","random"]),
            "stamp": {"type": "array","items": {"type": "string","pattern": "^[#.]{16}$"},"minItems": 16,"maxItems": 16},
            "angle": integer(0,359),
            "aspect": integer(1,100),
            "spacing": integer(0,255),
            "taper_start": choices(&["off","short","medium","long"]),
            "taper_end": choices(&["off","short","medium","long"]),
            "taper_by_speed": {"type":"boolean","description":"Vary taper strength by motion. Programmatic points are 1 ms apart at 100% zoom."},
            "flow": integer(1,100),
            "depth": integer(0,100),
            "grain_scale": integer(1,16),
            "scatter": integer(0,100),
            "size_jitter": integer(0,95),
            "pickup": integer(0,100)
        }),
        &["points"],
        draw,
    ));
}

fn presets(ui: &UiProjection) -> Vec<(String, &str, BrushPresetValues)> {
    use nyatidraw_editor_ui::brush_library::choices;
    let mut out = Vec::new();
    for (tool, mode) in [
        (DrawingTool::Pencil, BrushMode::Soft),
        (DrawingTool::Pen, BrushMode::Soft),
        (DrawingTool::Brush, BrushMode::Soft),
        (DrawingTool::Brush, BrushMode::Smudge),
        (DrawingTool::Eraser, BrushMode::Soft),
    ] {
        for item in choices(tool, mode) {
            out.push((item.id.to_owned(), item.name, item.with_smoothing(0)));
        }
    }
    for (i, item) in ui.brush_presets.iter().enumerate() {
        out.push((format!("saved.{}", i + 1), item.name.as_str(), item.values));
    }
    out
}

#[allow(clippy::unnecessary_wraps)]
fn list_brushes(_: &mut Endpoint, snapshot: &Snapshot, _: &Value) -> Result<Output, String> {
    let brushes=presets(&snapshot.ui).into_iter().map(|(id,name,p)|json!({
        "id":id,"name":name,"size":f32::from(p.size_tenths)/10.,"opacity":f32::from(p.opacity_u16)/65535.,
        "tip":format!("{:?}",p.settings.material.shape),"grain":format!("{:?}",p.settings.material.grain),
        "mode":format!("{:?}",p.settings.mode),"pickup":p.settings.material.pickup,
        "taperStart":format!("{:?}",p.settings.material.taper.start).to_ascii_lowercase(),
        "taperEnd":format!("{:?}",p.settings.material.taper.end).to_ascii_lowercase(),
        "taperBySpeed":p.settings.material.taper.by_speed,
        "blend":format!("{:?}",p.settings.blend_mode).to_ascii_lowercase(),
        "hardness":(p.tool != DrawingTool::Pencil).then_some((u32::from(p.settings.hardness_u16) * 100 + 32767) / 65535),
        "pressureSize":p.settings.size_pressure,"pressureOpacity":p.settings.mode != BrushMode::Coloring && p.settings.opacity_pressure
    })).collect::<Vec<_>>();
    Ok(Output::data(
        json!({"revision":snapshot.ui.revision.0,"brushes":brushes}),
    ))
}

fn material(args: &Value, material: &mut BrushMaterial) -> Result<(), String> {
    for (key, target) in [
        ("taper_start", &mut material.taper.start),
        ("taper_end", &mut material.taper.end),
    ] {
        if let Some(value) = args[key].as_str() {
            *target = match value {
                "off" => TaperLength::Off,
                "short" => TaperLength::Short,
                "medium" => TaperLength::Medium,
                "long" => TaperLength::Long,
                _ => return Err(format!("Unknown {key}")),
            };
        }
    }
    material.taper.by_speed = args["taper_by_speed"]
        .as_bool()
        .unwrap_or(material.taper.active() && material.taper.by_speed);
    if material.taper.by_speed && !material.taper.active() {
        return Err("Choose taper_start or taper_end before enabling taper_by_speed.".into());
    }
    if let Some(name) = args["tip"].as_str() {
        material.shape = match name {
            "round" => TipShape::Round,
            "flat" => TipShape::Flat,
            "bristle" => TipShape::Bristle,
            "leaf" => TipShape::Leaf,
            "grass" => TipShape::Grass,
            "cloud" => TipShape::Cloud,
            "star" => TipShape::Star,
            "spark" => TipShape::Spark,
            "petal" => TipShape::Petal,
            "chalk" => TipShape::Chalk,
            "stamp" => TipShape::Stamp,
            _ => return Err("Unknown tip".into()),
        };
    }
    if let Some(name) = args["grain"].as_str() {
        material.grain = match name {
            "smooth" => Grain::Smooth,
            "paper" => Grain::Paper,
            "canvas" => Grain::Canvas,
            "hatch" => Grain::Hatch,
            "dots" => Grain::Dots,
            "speckle" => Grain::Speckle,
            _ => return Err("Unknown grain".into()),
        };
        if material.depth == 0 && material.grain != Grain::Smooth {
            material.depth = 50;
        }
    }
    if let Some(name) = args["direction"].as_str() {
        material.direction = match name {
            "fixed" => TipDirection::Fixed,
            "path" => TipDirection::Path,
            "random" => TipDirection::Random,
            _ => return Err("Unknown direction".into()),
        };
    }
    if let Some(rows) = args["stamp"].as_array() {
        if rows.len() != 16 {
            return Err("Expected 16 stamp rows".into());
        }
        material.shape = TipShape::Stamp;
        material.stamp = Stamp::default();
        for (y, row) in (0_u8..).zip(rows) {
            let row = row
                .as_str()
                .filter(|s| s.len() == 16 && s.bytes().all(|b| matches!(b, b'#' | b'.')))
                .ok_or("Expected 16 # or . per stamp row")?;
            for (x, b) in (0_u8..).zip(row.bytes()) {
                material.stamp.set(x, y, b == b'#');
            }
        }
    }
    if let Some(degrees) = args["angle"].as_u64() {
        material.angle = u8::try_from((degrees * 256 + 180) / 360).map_err(|_| "Invalid angle")?;
    }
    for (key, value) in [
        ("aspect", &mut material.aspect),
        ("spacing", &mut material.spacing),
        ("flow", &mut material.flow),
        ("depth", &mut material.depth),
        ("grain_scale", &mut material.scale),
        ("scatter", &mut material.scatter),
        ("size_jitter", &mut material.size_jitter),
        ("pickup", &mut material.pickup),
    ] {
        if let Some(n) = args[key].as_u64() {
            *value = u8::try_from(n).map_err(|_| format!("Invalid {key}"))?;
        }
    }
    Ok(())
}

fn draw(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let id = args["preset"].as_str().unwrap_or("pen.1");
    let mut brush = if id == "current" {
        BrushPresetValues::from_projection(&snapshot.ui)
    } else {
        presets(&snapshot.ui)
            .into_iter()
            .find(|(key, _, _)| key == id)
            .ok_or("Unknown preset. Use list_brushes.")?
            .2
    };
    if let Some(diameter) = args["size"].as_f64() {
        brush.size_tenths = quantize(diameter, 10);
    }
    if let Some(opacity) = args["opacity"].as_f64() {
        brush.opacity_u16 = quantize(opacity, u16::MAX);
    }
    material(args, &mut brush.settings.material)?;
    if let Some(hardness) = args["hardness"].as_f64() {
        if brush.tool == DrawingTool::Pencil {
            return Err("Graphite uses its own grain instead of a hardness setting.".into());
        }
        brush.settings.hardness_u16 = quantize(hardness / 100.0, u16::MAX);
    }
    if let Some(name) = args["blend"].as_str() {
        brush.settings.blend_mode = layers::blend(name)?;
    }
    if brush.settings.blend_mode != LayerBlendMode::Normal
        && !brush.settings.mode.supports_blend(brush.tool)
    {
        return Err("Blend modes require a pencil, pen or dry brush.".into());
    }
    if !brush.valid() {
        return Err("Invalid size, opacity or material for this tool. Try a brush preset.".into());
    }
    let points = args["points"]
        .as_array()
        .filter(|v| (1..=4096).contains(&v.len()))
        .ok_or("Expected 1 to 4096 points")?
        .iter()
        .map(|p| {
            let coords = p
                .as_array()
                .filter(|v| matches!(v.len(), 2 | 3))
                .ok_or("Expected [x, y, pressure?]")?;
            let get = |i: usize| {
                coords[i]
                    .as_f64()
                    .ok_or("Expected finite coordinates and pressure")
            };
            Ok([
                get(0)?,
                get(1)?,
                if coords.len() == 3 { get(2)? } else { 1. },
            ])
        })
        .collect::<Result<Vec<_>, &str>>()?;
    let layer = match args["layer"].as_str() {
        Some(id) => raster(id)?,
        None => active(snapshot)?,
    };
    let stroke = Stroke {
        layer,
        brush,
        points,
        color: args
            .get("color")
            .map(color)
            .transpose()?
            .unwrap_or(snapshot.ui.brush_color),
        seed: args["seed"].as_u64().unwrap_or(snapshot.ui.revision.0),
    };
    endpoint
        .change(snapshot.ui.revision, Change::Paint(stroke))
        .map(|p| Output::edited(&p))
}
