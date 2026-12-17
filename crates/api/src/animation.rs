use crate::{FrameId, TrackId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnimationCommand {
    Enable,
    Select(FrameId),
    SelectExposure {
        track: TrackId,
        frame: FrameId,
    },
    DeleteExposure {
        track: TrackId,
        frame: FrameId,
    },
    InsertBlank {
        after: FrameId,
    },
    Duplicate(FrameId),
    InsertTimed {
        after: FrameId,
        duplicate: bool,
        duration_ms: u32,
    },
    Delete(FrameId),
    Move {
        frame: FrameId,
        index: u16,
    },
    SetDuration {
        frame: FrameId,
        duration_ms: u32,
    },
    SetAllDurations {
        duration_ms: u32,
    },
    Play,
    Stop,
    SetLoop(bool),
    SetOnionSkin(bool),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AnimationFrameProjection {
    pub id: FrameId,
    pub duration_ms: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnimationTrackProjection {
    pub id: TrackId,
    pub name: String,
    pub frames: Vec<FrameId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnimationProjection {
    pub frames: Vec<AnimationFrameProjection>,
    pub active_frame: Option<FrameId>,
    pub tracks: Vec<AnimationTrackProjection>,
    pub active_track: Option<TrackId>,
    pub playing: bool,
    pub looping: bool,
    pub onion_skin: bool,
}

impl Default for AnimationProjection {
    fn default() -> Self {
        Self {
            frames: Vec::new(),
            active_frame: None,
            tracks: Vec::new(),
            active_track: None,
            playing: false,
            looping: true,
            onion_skin: false,
        }
    }
}
