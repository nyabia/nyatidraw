use super::{
    Endpoint, Output, Snapshot, Tool, Value, choices, dispatch, flag, integer, json, number,
    required, text_field,
};
use AnimationCommand as Animation;
use nyatidraw_api::{AnimationCommand, EditorCommand, FrameId, TrackId};

pub(super) fn register(list: &mut Vec<Tool>) {
    list.push(Tool::new(
        "animation",
        "Manage timeline frames and track exposures. Supply frame ids from project_info. Insert/duplicate after that frame, optionally with durationMs. Move to a zero-based index. Loop and onion_skin affect the session only.",
        false,
        json!({
            "action": choices(&["enable","select","insert","duplicate","delete","move","duration","all_durations","select_exposure","delete_exposure","loop","onion_skin"]),
            "frame": text_field("Frame id as a decimal string"),
            "track": text_field("Track id as a decimal string"),
            "index": integer(0,65535),
            "durationMs": integer(1,60000),
            "enabled": {"type": "boolean"}
        }),
        &["action"],
        animation,
    ));
}

fn animation(endpoint: &mut Endpoint, snapshot: &Snapshot, args: &Value) -> Result<Output, String> {
    let frame = || -> Result<FrameId, String> {
        let id = required(args, "frame")?;
        snapshot
            .ui
            .animation
            .frames
            .iter()
            .map(|f| f.id)
            .find(|f| f.0.to_string() == id)
            .ok_or_else(|| "Unknown frame".into())
    };
    let track = || -> Result<TrackId, String> {
        let id = required(args, "track")?;
        snapshot
            .ui
            .animation
            .tracks
            .iter()
            .map(|t| t.id)
            .find(|t| t.0.to_string() == id)
            .ok_or_else(|| "Unknown track".into())
    };
    let duration = || number(args, "durationMs");
    let action = required(args, "action")?;
    let command = match action {
        "enable" => Animation::Enable,
        "select" => Animation::Select(frame()?),
        "select_exposure" => Animation::SelectExposure {
            track: track()?,
            frame: frame()?,
        },
        "delete_exposure" => Animation::DeleteExposure {
            track: track()?,
            frame: frame()?,
        },
        "insert" | "duplicate" if args.get("durationMs").is_some() => Animation::InsertTimed {
            after: frame()?,
            duplicate: action == "duplicate",
            duration_ms: duration()?,
        },
        "insert" => Animation::InsertBlank { after: frame()? },
        "duplicate" => Animation::Duplicate(frame()?),
        "move" => Animation::Move {
            frame: frame()?,
            index: number(args, "index")?,
        },
        "delete" => Animation::Delete(frame()?),
        "duration" => Animation::SetDuration {
            frame: frame()?,
            duration_ms: duration()?,
        },
        "all_durations" => Animation::SetAllDurations {
            duration_ms: duration()?,
        },
        "loop" => Animation::SetLoop(flag(args, "enabled")?),
        "onion_skin" => Animation::SetOnionSkin(flag(args, "enabled")?),
        _ => return Err("Unknown animation action".into()),
    };
    dispatch(endpoint, snapshot, EditorCommand::Animation(command))
}
