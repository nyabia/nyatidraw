use super::{
    Endpoint, Output, Snapshot, Tool, Value, active, choices, int, integer, json, raster, required,
    rgb, text_field,
};
use nyatidraw_api::ColorAdjustmentCommand as C;
use nyatidraw_api::{
    ColorAdjustment, EditCommand, EditorCommand, ImageFilter, TransformCommand, UiProjection,
};

pub(super) fn register(list: &mut Vec<Tool>) {
    let shifts = integer(-100, 100);
    list.push(Tool::new(
        "adjust",
        "Apply one GPU effect to a raster layer, clipped by any selection. The three preview stages use the editor's original pixels and produce one undo step. Amount is 0..100 percent, up to 300 for sharpen. Blur and mosaic affect transparency unless alpha locked. Outline expands alpha and requires alpha unlock.",
        false,
        json!({
            "layer": text_field("r:ID, defaults to active"),
            "effect": choices(&["hsv","brightness_contrast","levels","balance","grayscale","invert","gradient_map","threshold","posterize","blur","sharpen","noise","mosaic","pixel_outline"]),
            "hue": integer(-180,180),
            "saturation": shifts,
            "value": shifts,
            "brightness": shifts,
            "contrast": shifts,
            "black": integer(0,254),
            "white": integer(1,255),
            "gamma_percent": integer(10,300),
            "red": shifts,
            "green": shifts,
            "blue": shifts,
            "amount": integer(0,300),
            "shadows": text_field("Gradient map shadows #RRGGBB"),
            "lights": text_field("Gradient map lights #RRGGBB"),
            "cutoff": integer(0,255),
            "steps": integer(2,64),
            "radius": integer(1,32),
            "scale": integer(1,16),
            "block": {"type": "integer","enum": [2,4,8,16,32,64]},
            "width": integer(1,16),
            "color": text_field("Pixel outline #RRGGBB")
        }),
        &["effect"],
        apply,
    ));
}

fn parse(args: &Value, projection: &UiProjection) -> Result<ColorAdjustment, String> {
    use ImageFilter as F;
    let mut v = ColorAdjustment::default();
    let effect = required(args, "effect")?;
    let amount: u16 = int(args, "amount", if effect == "noise" { 16 } else { 100 })?;
    let strength = if effect == "sharpen" {
        0
    } else {
        u8::try_from(amount).map_err(|_| "Amount must be 0 to 100")?
    };
    let tone = |key: &str, default: [u8; 4]| -> Result<[u8; 3], String> {
        let [red, green, blue, _] = default;
        args.get(key)
            .map(rgb)
            .transpose()
            .map(|t| t.unwrap_or([red, green, blue]))
    };
    v.filter = match effect {
        "hsv" => {
            v.hue_degrees = int(args, "hue", 0)?;
            v.saturation_percent = int(args, "saturation", 0)?;
            v.value_percent = int(args, "value", 0)?;
            F::None
        }
        "brightness_contrast" => {
            v.brightness_percent = int(args, "brightness", 0)?;
            v.contrast_percent = int(args, "contrast", 0)?;
            F::None
        }
        "levels" => F::Levels {
            black: int(args, "black", 0)?,
            white: int(args, "white", 255)?,
            gamma_percent: int(args, "gamma_percent", 100)?,
        },
        "balance" => F::Balance {
            red: int(args, "red", 0)?,
            green: int(args, "green", 0)?,
            blue: int(args, "blue", 0)?,
        },
        "grayscale" => F::Grayscale { amount: strength },
        "invert" => F::Invert { amount: strength },
        "gradient_map" => F::GradientMap {
            shadows: tone("shadows", projection.brush_color)?,
            lights: tone("lights", projection.background_color)?,
            amount: strength,
        },
        "threshold" => F::Threshold {
            cutoff: int(args, "cutoff", 128)?,
            amount: strength,
        },
        "posterize" => F::Posterize {
            steps: int(args, "steps", 5)?,
            amount: strength,
        },
        "blur" => {
            v.blur_radius_px = int(args, "radius", 4)?;
            F::None
        }
        "sharpen" => F::Sharpen {
            radius: int(args, "radius", 2)?,
            amount,
        },
        "noise" => F::Noise {
            amount: strength,
            scale: int(args, "scale", 1)?,
        },
        "mosaic" => F::Mosaic {
            amount: strength,
            block: int(args, "block", 8)?,
        },
        "pixel_outline" => F::PixelOutline {
            width: int(args, "width", 2)?,
            color: tone("color", projection.brush_color)?,
            amount: strength,
        },
        _ => return Err("Unknown effect".into()),
    };
    if !v.is_valid() {
        return Err("Invalid combination of filter parameters".into());
    }
    if v.is_identity() {
        return Err("Set a nonzero adjustment or effect strength".into());
    }
    Ok(v)
}

fn apply(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let value = parse(args, &snapshot.ui)?;
    let layer = match args["layer"].as_str() {
        Some(id) => raster(id)?,
        None => active(snapshot)?,
    };
    let owner = snapshot.tree.raster(layer).ok_or("Unknown layer")?;
    if owner.locked
        || (owner.alpha_locked && matches!(value.filter, ImageFilter::PixelOutline { .. }))
    {
        return Err("This layer is locked for the requested change".into());
    }
    let mask = snapshot
        .selection
        .as_ref()
        .map(|m| (m.origin(), m.dimensions()));
    nyatidraw_tiles::adjustment_tiles(&snapshot.tiles, layer, owner.alpha_locked, mask, value)?;
    apply_preview(
        endpoint,
        snapshot,
        EditCommand::ColorAdjustment(C::BeginLayer(layer)),
        &EditCommand::ColorAdjustment(C::Preview(value)),
    )
}

pub(super) fn apply_preview(
    e: &mut Endpoint,
    s: &Snapshot,
    start: EditCommand,
    preview: &EditCommand,
) -> Result<Output, String> {
    let begin = e.send(s.ui.revision, EditorCommand::Edit(start))?;
    let result = (|| {
        let p = e.send(begin.revision, EditorCommand::Edit(preview.clone()))?;
        let valid = match preview {
            EditCommand::ColorAdjustment(C::Preview(wanted)) => p
                .edit
                .color_adjustment
                .as_ref()
                .is_some_and(|a| a.adjustment == *wanted),
            EditCommand::FreeTransform(TransformCommand::Preview(wanted)) => p
                .edit
                .transform
                .as_ref()
                .is_some_and(|a| a.transform == *wanted),
            _ => false,
        };
        if !valid {
            return Err("Preview no longer matches requested edit".into());
        }
        let commit = p
            .edit
            .commit_preview()
            .ok_or("Preview is not ready to commit")?;
        let after = e.send(p.revision, EditorCommand::Edit(commit))?;
        Ok(Output::edited(&after))
    })();
    if result.is_err()
        && let Ok(p) = e.wait_ready()
    {
        let cancel = match preview {
            EditCommand::ColorAdjustment(C::Preview(wanted))
                if p.edit.color_adjustment.as_ref().is_some_and(|a| {
                    Some(a) == begin.edit.color_adjustment.as_ref() || a.adjustment == *wanted
                }) =>
            {
                Some(EditCommand::ColorAdjustment(C::Cancel))
            }
            EditCommand::FreeTransform(TransformCommand::Preview(wanted))
                if p.edit.transform.as_ref().is_some_and(|a| {
                    Some(a) == begin.edit.transform.as_ref() || a.transform == *wanted
                }) =>
            {
                Some(EditCommand::FreeTransform(TransformCommand::Cancel))
            }
            _ => None,
        };
        if let Some(command) = cancel {
            let _ = e.send(p.revision, EditorCommand::Edit(command));
        }
    }
    result
}
