use super::{
    Endpoint, Output, Snapshot, Tool, Value, active, choices, dispatch, flag, integer, json, node,
    node_name, number, pixel, quantize, raster, required, rgb, text_field,
};
use crate::native_canvas::assistant::Change;
use nyatidraw_api::{
    EditorCommand, GroupId, LayerBlendMode, LayerCommand, LayerTreeNodeId, MaskCommand,
};
use nyatidraw_editor::layer_edit::{PreparedLayerEdit, prepare_layer_edit};

pub(super) fn register(list: &mut Vec<Tool>) {
    let actions = [
        "add",
        "group",
        "white",
        "duplicate",
        "delete",
        "select",
        "rename",
        "move",
        "visible",
        "locked",
        "alpha_locked",
        "clip",
        "solo",
        "reference",
        "opacity",
        "blend",
        "colorize",
    ];
    list.push(Tool::new(
        "layer",
        "Manage raster layers and groups. Use an explicit target id for any change to an existing layer. For moves index is bottom-up after removal. Solo toggles. Colorize accepts dark and light colors.",
        false,
        json!({
            "action": choices(&actions),
            "target": text_field("r:ID or g:ID"),
            "name": text_field("Layer name for rename or optional add/group name"),
            "parent": text_field("Destination g:ID"),
            "index": integer(0,65535),
            "enabled": {"type": "boolean"},
            "opacity": {"type": "number","minimum": 0,"maximum": 1},
            "blend": choices(&["normal","multiply","screen","add","overlay"]),
            "dark": text_field("Shadow #RRGGBB"),
            "light": text_field("Highlight #RRGGBB")
        }),
        &["action"],
        layer,
    ));
    list.push(Tool::new(
        "rename_layers",
        "Rename up to 128 layers or groups atomically. Supply an object mapping existing r:ID or g:ID to name. One undo step.",
        false,
        json!({
            "names": {"type": "object","minProperties": 1,"maxProperties": 128,"additionalProperties": {"type": "string"}}
        }),
        &["names"],
        rename,
    ));
    list.push(Tool::new(
        "layer_mask",
        "Create, activate, fill, enable or remove a raster layer mask. Use select_image to return to editing image pixels.",
        false,
        json!({
            "action": choices(&["reveal","from_selection","enable","select_image","select_mask","fill","remove"]),
            "layer": text_field("r:ID"),
            "enabled": {"type": "boolean"},
            "color": text_field("Mask fill #RRGGBB")
        }),
        &["action","layer"],
        mask,
    ));
}

fn rename(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let names = args["names"]
        .as_object()
        .filter(|v| (1..=128).contains(&v.len()))
        .ok_or("Provide 1 to 128 layer names")?;
    let mut tree = snapshot.tree.clone();
    let mut seen = std::collections::HashSet::new();
    for (key, name) in names {
        let id = node(key)?;
        if !seen.insert(id) {
            return Err("Duplicate layer id".into());
        }
        tree.rename(id, name.as_str().ok_or("Name must be a string")?)
            .map_err(|err| format!("Invalid name or target {key}: {err:?}"))?;
    }
    change_tree(
        endpoint,
        snapshot,
        PreparedLayerEdit {
            tree,
            active: active(snapshot)?,
            pixels: None,
        },
    )
}

fn change_tree(
    endpoint: &mut Endpoint,
    snapshot: &Snapshot,
    prepared: PreparedLayerEdit,
) -> Result<Output, String> {
    endpoint
        .change(
            snapshot.ui.revision,
            Change::Layer {
                prepared,
                replacement: None,
            },
        )
        .map(|p| Output::edited(&p))
}

fn layer(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    use LayerCommand as L;
    let target = || node(required(args, "target")?);
    let target_layer = || raster(required(args, "target")?);
    let action = required(args, "action")?;
    let command = match action {
        "add" | "group" => return add(endpoint, snapshot, args, action == "group"),
        "white" => L::AddWhiteBackground,
        "select" => L::SetActive(target_layer()?),
        "delete" => L::Delete(target()?),
        "duplicate" => match target()? {
            LayerTreeNodeId::Group(id) => L::DuplicateGroup(id),
            LayerTreeNodeId::Raster(id) => L::DuplicateRaster(id),
        },
        "rename" => L::Rename {
            node: target()?,
            name: required(args, "name")?.to_owned(),
        },
        "move" => {
            let LayerTreeNodeId::Group(new_parent) = node(required(args, "parent")?)? else {
                return Err("Destination must be a group".into());
            };
            L::Reorder {
                node: target()?,
                new_parent,
                index: number(args, "index")?,
            }
        }
        "visible" => L::SetVisibility {
            node: target()?,
            visible: flag(args, "enabled")?,
        },
        "locked" => L::SetLocked {
            layer: target_layer()?,
            locked: flag(args, "enabled")?,
        },
        "alpha_locked" => L::SetAlphaLocked {
            layer: target_layer()?,
            alpha_locked: flag(args, "enabled")?,
        },
        "reference" => L::SetReference {
            layer: target_layer()?,
            reference: flag(args, "enabled")?,
        },
        "clip" => L::SetClipToBelow {
            node: target()?,
            clip_to_below: flag(args, "enabled")?,
        },
        "solo" => L::ToggleSolo(target()?),
        "opacity" => L::SetOpacity {
            node: target()?,
            opacity_u16: quantize(
                args["opacity"].as_f64().ok_or("Expected opacity")?,
                u16::MAX,
            ),
        },
        "blend" => L::SetBlendMode {
            node: target()?,
            blend_mode: blend(required(args, "blend")?)?,
        },
        "colorize" => {
            let layer = target_layer()?;
            let mut current = snapshot
                .tree
                .raster(layer)
                .and_then(|l| l.color_effect)
                .unwrap_or_default();
            if let Some(value) = args.get("dark") {
                current.dark_rgb = rgb(value)?;
            }
            if let Some(value) = args.get("light") {
                current.light_rgb = rgb(value)?;
            }
            current.enabled = flag(args, "enabled")?;
            L::SetColorEffect {
                layer,
                effect: Some(current),
            }
        }
        _ => return Err("Unknown layer action".into()),
    };
    dispatch(endpoint, snapshot, EditorCommand::Layer(command))
}

pub(super) fn blend(name: &str) -> Result<LayerBlendMode, String> {
    Ok(match name {
        "normal" => LayerBlendMode::Normal,
        "multiply" => LayerBlendMode::Multiply,
        "screen" => LayerBlendMode::Screen,
        "add" => LayerBlendMode::Add,
        "overlay" => LayerBlendMode::Overlay,
        _ => return Err("Unknown blend mode".into()),
    })
}

fn mask(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let layer = raster(required(args, "layer")?)?;
    let command = match required(args, "action")? {
        "reveal" => MaskCommand::AddRevealAll(layer),
        "from_selection" => MaskCommand::AddFromSelection(layer),
        "enable" => MaskCommand::SetEnabled {
            layer,
            enabled: flag(args, "enabled")?,
        },
        "select_image" => MaskCommand::SelectImage(layer),
        "select_mask" => MaskCommand::SelectMask(layer),
        "fill" => MaskCommand::FillSelection {
            layer,
            color: pixel(&args["color"])?,
        },
        "remove" => MaskCommand::Remove(layer),
        _ => return Err("Unknown mask action".into()),
    };
    dispatch(endpoint, snapshot, EditorCommand::Mask(command))
}

fn add(
    endpoint: &mut Endpoint,
    snapshot: &Snapshot,
    args: &Value,
    group: bool,
) -> Result<Output, String> {
    use LayerCommand as L;
    let mut prepared = prepare_layer_edit(
        &snapshot.tree,
        active(snapshot)?,
        snapshot.next_layer,
        if group { L::AddGroup } else { L::AddRaster },
    )
    .map_err(|err| format!("Cannot add layer: {err:?}"))?;
    let id = if group {
        LayerTreeNodeId::Group(GroupId(snapshot.next_layer))
    } else {
        LayerTreeNodeId::Raster(prepared.active)
    };
    if let Some(name) = args["name"].as_str() {
        prepared
            .tree
            .rename(id, name)
            .map_err(|err| format!("Invalid layer name: {err:?}"))?;
    }
    let mut output = change_tree(endpoint, snapshot, prepared)?;
    output.data["added"] = json!(node_name(id));
    Ok(output)
}
