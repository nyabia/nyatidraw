use super::{Session, Value, json, session::Endpoint};
use crate::native_canvas::assistant::Snapshot;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use nyatidraw_api::{EditorCommand, GroupId, LayerId, LayerTreeNodeId, UiProjection};
use std::sync::OnceLock;

mod animation;
mod brush;
mod edit;
mod effects;
mod images;
mod info;
mod layers;

type Handler = fn(&mut Endpoint, &Snapshot, &Value) -> Result<Output, String>;

struct Tool {
    name: &'static str,
    read_only: bool,
    schema: Value,
    handler: Handler,
}

pub(super) struct Output {
    data: Value,
    png: Option<Vec<u8>>,
}

impl Output {
    fn data(data: Value) -> Self {
        Self { data, png: None }
    }
    fn edited(p: &UiProjection) -> Self {
        Self::data(info::status(p))
    }
    pub fn content(self) -> Value {
        let mut parts = vec![json!({"type":"text","text":self.data.to_string()})];
        if let Some(bytes) = self.png {
            parts.push(json!({"type":"image","mimeType":"image/png","data":BASE64.encode(bytes)}));
        }
        json!({"content":parts,"structuredContent":self.data,"isError":false})
    }
}

impl Tool {
    fn new(
        name: &'static str,
        description: &'static str,
        read_only: bool,
        mut properties: Value,
        required: &[&str],
        handler: Handler,
    ) -> Tool {
        let mut keys = required.to_vec();
        if !read_only {
            keys.push("revision");
            properties["revision"] = json!({"type":"integer","minimum":0,"description":"Current revision from project_info or the previous tool result."});
        }
        let schema = json!({
            "name":name,"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":keys,"additionalProperties":false},
            "annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":false}
        });
        Self {
            name,
            read_only,
            schema,
            handler,
        }
    }

    fn validate(&self, args: &Value) -> Result<(), String> {
        let schema = &self.schema["inputSchema"];
        for key in schema["required"].as_array().expect("required list") {
            let key = key.as_str().expect("field name");
            if args.get(key).is_none() {
                return Err(format!("Missing {key}"));
            }
        }
        for (key, value) in args.as_object().ok_or("Expected an object")? {
            let prop = schema["properties"]
                .get(key)
                .ok_or_else(|| format!("Unknown argument: {key}"))?;
            let valid = match prop["type"].as_str() {
                Some("string") => value.is_string(),
                Some("boolean") => value.is_boolean(),
                Some("integer") => value.is_i64() || value.is_u64(),
                Some("number") => value.is_number(),
                Some("array") => value.is_array(),
                Some("object") => value.is_object(),
                _ => false,
            };
            if !valid
                || prop["enum"]
                    .as_array()
                    .is_some_and(|options| !options.contains(value))
            {
                return Err(format!("Invalid {key}"));
            }
            if let Some(n) = value.as_f64()
                && (prop["minimum"].as_f64().is_some_and(|m| n < m)
                    || prop["maximum"].as_f64().is_some_and(|m| n > m))
            {
                return Err(format!("{key} is outside the permitted range"));
            }
        }
        Ok(())
    }
}

fn definitions() -> &'static [Tool] {
    static LIST: OnceLock<Vec<Tool>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list = Vec::new();
        info::register(&mut list);
        effects::register(&mut list);
        brush::register(&mut list);
        images::register(&mut list);
        layers::register(&mut list);
        edit::register(&mut list);
        animation::register(&mut list);
        list
    })
}
pub(super) fn available(name: &str, read_only: bool) -> bool {
    definitions()
        .iter()
        .any(|t| t.name == name && (!read_only || t.read_only))
}
pub(super) fn catalog(read_only: bool) -> Vec<&'static Value> {
    definitions()
        .iter()
        .filter(|t| !read_only || t.read_only)
        .map(|t| &t.schema)
        .collect()
}

pub(super) fn call(session: &mut Session, name: &str, args: &Value) -> Result<Output, String> {
    let tool = definitions()
        .iter()
        .find(|t| t.name == name && (!session.read_only() || t.read_only))
        .ok_or("Tool unavailable")?;
    tool.validate(args)?;
    let endpoint = session.open()?;
    let snapshot = endpoint.inspect()?;
    if !tool.read_only {
        if args["revision"].as_u64() != Some(snapshot.ui.revision.0) {
            return Err("Stale revision. Read project_info again.".into());
        }
        if snapshot.ui.edit.has_preview() || snapshot.ui.animation.playing {
            return Err("Finish the current edit and stop playback before making changes.".into());
        }
    }
    (tool.handler)(endpoint, &snapshot, args)
}

fn choices(names: &[&str]) -> Value {
    json!({"type":"string","enum":names})
}
fn integer(min: i64, max: i64) -> Value {
    json!({"type":"integer","minimum":min,"maximum":max})
}
fn text_field(description: &str) -> Value {
    json!({"type":"string","description":description})
}
fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("Expected {key}"))
}
fn dispatch(
    endpoint: &mut Endpoint,
    snapshot: &Snapshot,
    command: EditorCommand,
) -> Result<Output, String> {
    endpoint
        .send(snapshot.ui.revision, command)
        .map(|p| Output::edited(&p))
}

fn node_name(id: LayerTreeNodeId) -> String {
    match id {
        LayerTreeNodeId::Raster(id) => format!("r:{}", id.0),
        LayerTreeNodeId::Group(id) => format!("g:{}", id.0),
    }
}
fn raster_name(id: LayerId) -> String {
    node_name(LayerTreeNodeId::Raster(id))
}
fn node(id: &str) -> Result<LayerTreeNodeId, String> {
    let (prefix, n) = id.split_once(':').ok_or("Expected r:ID or g:ID")?;
    let n = n.parse::<u128>().map_err(|_| "Invalid node id")?;
    match prefix {
        "r" => Ok(LayerTreeNodeId::Raster(LayerId(n))),
        "g" => Ok(LayerTreeNodeId::Group(GroupId(n))),
        _ => Err("Invalid node type".into()),
    }
}
fn raster(id: &str) -> Result<LayerId, String> {
    match node(id)? {
        LayerTreeNodeId::Raster(layer) => Ok(layer),
        LayerTreeNodeId::Group(_) => Err("Expected a raster layer".into()),
    }
}

fn int<T: TryFrom<i64>>(args: &Value, key: &str, default: T) -> Result<T, String> {
    if args.get(key).is_none() {
        return Ok(default);
    }
    number(args, key)
}

fn number<T: TryFrom<i64>>(args: &Value, key: &str) -> Result<T, String> {
    args[key]
        .as_i64()
        .and_then(|value| T::try_from(value).ok())
        .ok_or_else(|| format!("Expected integer {key}"))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn quantize(value: f64, scale: u16) -> u16 {
    (value * f64::from(scale))
        .round()
        .clamp(0., f64::from(u16::MAX)) as u16
}

fn flag(args: &Value, key: &str) -> Result<bool, String> {
    args[key]
        .as_bool()
        .ok_or_else(|| format!("Expected boolean {key}"))
}

fn pair_schema(low: i64, high: i64, description: &str) -> Value {
    json!({"type":"array","items":integer(low,high),"minItems":2,"maxItems":2,"description":description})
}
fn pair(v: &Value, low: i64, high: i64) -> Result<[i32; 2], String> {
    let values = v
        .as_array()
        .filter(|v| v.len() == 2)
        .ok_or("Expected an integer pair")?;
    let part = |i: usize| {
        values[i]
            .as_i64()
            .filter(|n| (low..=high).contains(n))
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("Invalid coordinate or size")
    };
    Ok([part(0)?, part(1)?])
}
fn point(v: &Value) -> Result<[i32; 2], String> {
    pair(v, -1_048_576, 1_048_576)
}
fn dimensions(v: &Value) -> Result<[u32; 2], String> {
    let size = pair(v, 1, 16_384)?.map(i32::cast_unsigned);
    if u64::from(size[0]) * u64::from(size[1]) > 16_777_216 {
        return Err("Choose a region no larger than 16 megapixels".into());
    }
    Ok(size)
}
fn color(value: &Value) -> Result<[u8; 4], String> {
    let s = value
        .as_str()
        .ok_or("Expected #RRGGBB or #RRGGBBAA")?
        .trim_start_matches('#');
    if !matches!(s.len(), 6 | 8) || !s.is_ascii() {
        return Err("Expected #RRGGBB or #RRGGBBAA".into());
    }
    let mut rgba = [255; 4];
    for (i, item) in rgba.iter_mut().enumerate().take(s.len() / 2) {
        *item = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| "Invalid hex color")?;
    }
    Ok(rgba)
}
fn pixel(value: &Value) -> Result<[u8; 4], String> {
    Ok(nyatidraw_tiles::color::srgb8_to_linear_premultiplied(
        color(value)?,
    ))
}
fn active(snapshot: &Snapshot) -> Result<LayerId, String> {
    snapshot
        .ui
        .active_layer
        .ok_or_else(|| "Select a raster layer first".into())
}

fn rgb(value: &Value) -> Result<[u8; 3], String> {
    let [r, g, b, a] = color(value)?;
    if a != 255 {
        return Err("Expected an opaque color".into());
    }
    Ok([r, g, b])
}
