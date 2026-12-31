//! Project file policy, independent of any storage backend.
mod animation;
mod tool_state;
pub use animation::{
    MAX_ANIMATION_RECORD_BYTES, decode_animation_timeline, encode_animation_timeline,
};
mod wire;

use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

use nyatidraw_api::{CanvasSpec, HistoryNodeId, SnapshotId};
use nyatidraw_document::LayerTree;
use nyatidraw_history::{History, HistoryError};
use nyatidraw_tiles::{ContentRoot, TileSnapshot};

pub use tool_state::{
    EDITOR_TOOL_STATE_BYTES, MAX_EDITOR_TOOL_STATE_BYTES, ProjectBrushState, ProjectToolState,
    decode_editor_tool_state, encode_editor_tool_state,
};
pub use wire::*;

/// Backend-neutral durable project boundary.
///
/// A writer publishes one immutable closed-stroke batch only after its backend
/// durability boundary succeeds. Readers reconstruct the current durable head
/// and report corruption without modifying the project file.
pub trait ProjectRepository {
    /// Stores one closed-stroke batch as the next durable head.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the backend cannot establish durability.
    fn commit(&self, batch: &ProjectCommitBatch) -> Result<(), ProjectOpenError>;

    /// Reconstructs the current durable head, if the project has one.
    ///
    /// # Errors
    ///
    /// Returns corruption scoped to the failed persisted record without
    /// initializing or overwriting the project file.
    fn load_current(&self) -> Result<Option<ProjectCommitBatch>, ProjectOpenError>;

    /// Reconstructs the current durable batch and its complete history DAG.
    ///
    /// Implementations must bound record enumeration and reject corrupt graph
    /// links rather than silently dropping redo branches.
    ///
    /// # Errors
    ///
    /// Returns an I/O or corruption error without modifying the project.
    fn load_reopened(&self) -> Result<Option<ReopenedProject>, ProjectOpenError>;

    /// Atomically makes an already-persisted history cursor current.
    ///
    /// This transaction changes no artwork objects or history nodes.
    ///
    /// # Errors
    ///
    /// Returns an error when the target cursor is not a valid persisted
    /// snapshot, or when immediate durability cannot be established.
    fn persist_history_cursor(&self, cursor: ProjectHistoryCursor) -> Result<(), ProjectOpenError>;

    /// Loads immutable tiles identified by an already-validated cursor.
    ///
    /// # Errors
    ///
    /// Returns corruption or I/O errors without changing the project.
    fn load_cursor_tiles(
        &self,
        cursor: ProjectHistoryCursor,
    ) -> Result<TileSnapshot, ProjectOpenError>;

    /// Loads the finite canvas authoritative for project export and display.
    ///
    /// Backends may map projects created before canvas metadata existed to the
    /// documented compatibility default, but must not rewrite the project just
    /// to perform that migration.
    ///
    /// # Errors
    ///
    /// Returns storage or corruption errors without changing the project.
    fn load_canvas_spec(&self) -> Result<CanvasSpec, ProjectOpenError>;

    /// Publishes one validated finite canvas specification independently of
    /// immutable artwork/history records.
    ///
    /// # Errors
    ///
    /// Returns an error when the specification is invalid or its metadata
    /// cannot be durably published.
    fn persist_canvas_spec(&self, canvas: CanvasSpec) -> Result<(), ProjectOpenError>;

    /// Atomically publishes the current validated raster/group hierarchy.
    ///
    /// Layer metadata is a separate durable record from pixel/history data so
    /// a failed structural save cannot invalidate the last artwork head.
    ///
    /// # Errors
    ///
    /// Returns an encoding or storage error without replacing the prior tree.
    fn persist_layer_tree(&self, tree: &LayerTree) -> Result<(), ProjectOpenError>;

    /// Loads the current durable layer hierarchy, if one has been published.
    ///
    /// # Errors
    ///
    /// Returns corruption without modifying or reinitializing the project.
    fn load_layer_tree(&self) -> Result<Option<LayerTree>, ProjectOpenError>;
}

/// A durable history position, separate from a content-changing commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectHistoryCursor {
    pub snapshot_id: SnapshotId,
    pub history_head: Option<HistoryNodeId>,
    pub root: ContentRoot,
}

/// Storage-neutral state needed to resume a headless editor after reopening.
///
/// `current` supplies the materialized current tiles while `history` retains
/// every validated branch, including redo candidates not on the current path.
#[derive(Clone, Debug)]
pub struct ReopenedProject {
    current: Option<ProjectCommitBatch>,
    current_snapshot: SnapshotId,
    current_tiles: TileSnapshot,
    history: History,
    current_cursor: ProjectHistoryCursor,
    cursors: BTreeMap<Option<HistoryNodeId>, ProjectHistoryCursor>,
}

/// Owned storage-neutral fields transferred into an editor session.
#[derive(Clone, Debug)]
pub struct ReopenedProjectParts {
    pub current: Option<ProjectCommitBatch>,
    pub current_snapshot: SnapshotId,
    pub current_tiles: TileSnapshot,
    pub history: History,
    pub current_cursor: ProjectHistoryCursor,
    pub cursors: BTreeMap<Option<HistoryNodeId>, ProjectHistoryCursor>,
}

impl ReopenedProject {
    /// Joins a validated current batch to a reconstructed history cursor.
    ///
    /// # Errors
    ///
    /// Returns an error when the durable cursor or immutable root does not
    /// agree with the current materialized batch.
    pub fn new(
        current: Option<ProjectCommitBatch>,
        current_snapshot: SnapshotId,
        current_tiles: TileSnapshot,
        current_cursor: ProjectHistoryCursor,
        history: History,
        cursors: BTreeMap<Option<HistoryNodeId>, ProjectHistoryCursor>,
    ) -> Result<Self, HistoryError> {
        if history.head() != current_cursor.history_head {
            return Err(HistoryError::CorruptCursor);
        }
        if history.current_root() != current_tiles.root().id
            || current_cursor.root != current_tiles.root()
        {
            return Err(HistoryError::CursorRootMismatch);
        }
        if current_cursor.snapshot_id != current_snapshot {
            return Err(HistoryError::CursorRootMismatch);
        }
        if let Some(batch) = &current
            && (current_cursor.history_head != Some(batch.history_node.id)
                || current_snapshot != batch.snapshot_id
                || current_tiles != batch.materialized.after)
        {
            return Err(HistoryError::CursorRootMismatch);
        }
        if cursors.get(&current_cursor.history_head) != Some(&current_cursor) {
            return Err(HistoryError::CursorRootMismatch);
        }
        Ok(Self {
            current,
            current_snapshot,
            current_tiles,
            history,
            current_cursor,
            cursors,
        })
    }

    #[must_use]
    pub const fn current(&self) -> Option<&ProjectCommitBatch> {
        self.current.as_ref()
    }

    #[must_use]
    pub const fn current_snapshot(&self) -> SnapshotId {
        self.current_snapshot
    }

    #[must_use]
    pub const fn history(&self) -> &History {
        &self.history
    }

    #[must_use]
    pub fn history_mut(&mut self) -> &mut History {
        &mut self.history
    }

    #[must_use]
    pub fn current_tiles(&self) -> &TileSnapshot {
        &self.current_tiles
    }

    #[must_use]
    pub fn cursor_for_head(&self, head: Option<HistoryNodeId>) -> Option<ProjectHistoryCursor> {
        self.cursors.get(&head).copied()
    }

    #[must_use]
    pub fn into_parts(self) -> ReopenedProjectParts {
        ReopenedProjectParts {
            current: self.current,
            current_snapshot: self.current_snapshot,
            current_tiles: self.current_tiles,
            history: self.history,
            current_cursor: self.current_cursor,
            cursors: self.cursors,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenMode {
    Initialize,
    OpenExisting,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectOpenError {
    Io { path: PathBuf, message: String },
    Locked { path: PathBuf },
    InvalidNonEmpty { path: PathBuf },
    LegacyContainer { path: PathBuf },
    Corrupt { path: PathBuf, message: String },
}

impl fmt::Display for ProjectOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => write!(f, "I/O error for {}: {message}", path.display()),
            Self::Locked { path } => write!(f, "project is locked: {}", path.display()),
            Self::InvalidNonEmpty { path } => {
                write!(f, "non-empty invalid project preserved: {}", path.display())
            }
            Self::LegacyContainer { path } => write!(
                f,
                "legacy project preserved: {}. Convert to a new file with nyatidraw migrate-copy <source.ntdr> <new.ntdr>",
                path.display()
            ),
            Self::Corrupt { path, message } => {
                write!(f, "corrupt project at {}: {message}", path.display())
            }
        }
    }
}
impl std::error::Error for ProjectOpenError {}

/// Missing and exactly empty files are eligible for backend initialization.
/// Existing non-empty files must be validated by the backend; invalid ones are never replaced.
///
/// # Errors
///
/// Returns [`ProjectOpenError::Io`] when metadata cannot be read or the path
/// is not a regular file.
pub fn open_mode(path: &Path) -> Result<OpenMode, ProjectOpenError> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(OpenMode::Initialize),
        Ok(meta) if meta.is_file() => Ok(OpenMode::OpenExisting),
        Ok(_) => Err(ProjectOpenError::Io {
            path: path.to_owned(),
            message: "path is not a regular file".into(),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(OpenMode::Initialize),
        Err(e) => Err(ProjectOpenError::Io {
            path: path.to_owned(),
            message: e.to_string(),
        }),
    }
}

pub const SCHEMA_VERSION: u64 = 1;
/// Adds immutable per-snapshot layer metadata. Writers using the original
/// schema must reject this marker instead of silently discarding that history.
pub const LAYER_HISTORY_SCHEMA_VERSION: u64 = 2;
/// Selected stroke records require readers that preserve their replay coverage.
pub const SELECTION_STROKE_SCHEMA_VERSION: u64 = 3;

/// Adds immutable per-snapshot page dimensions and atomic page/cursor restoration.
pub const CANVAS_HISTORY_SCHEMA_VERSION: u64 = 4;

/// Storage capability bit, independent of the existing metadata-history level.
/// Old writers reject the combined marker before touching compressed projects.
pub const COMPRESSED_TILE_SCHEMA_FLAG: u64 = 0x100;
/// Versioned brush controls require readers that replay engine 2 correctly.
pub const CONFIGURABLE_BRUSH_SCHEMA_FLAG: u64 = 0x200;
/// Signed selection replay must never be opened by origin-zero-only writers.
pub const SIGNED_SELECTION_SCHEMA_FLAG: u64 = 0x400;
/// Layer-tree v3 blend/clipping/alpha-lock metadata requires matching readers.
pub const LAYER_COMPOSITING_SCHEMA_FLAG: u64 = 0x800;
/// Semantic alpha-locked strokes require source-atop replay, independently of
/// whatever layer settings are selected when the project is reopened.
pub const ALPHA_LOCK_STROKE_SCHEMA_FLAG: u64 = 0x1000;
/// Upright dry-pencil v3 requires its document-space procedural grain replay.
pub const PENCIL_BRUSH_SCHEMA_FLAG: u64 = 0x2000;
/// Engine v4/v5 pressure onset and graphite undercoat require version-aware replay.
pub const SHORT_STROKE_BRUSH_SCHEMA_FLAG: u64 = 0x8000;
/// Layer-tree v4 display colors require readers that preserve the effect.
pub const LAYER_COLOR_EFFECT_SCHEMA_FLAG: u64 = 0x1_0000;
/// Layered-cel timeline metadata must not be discarded by earlier readers.
pub const ANIMATION_SCHEMA_FLAG: u64 = 0x2_0000;
/// Typed R8 mask planes and layer ownership require matching readers.
pub const MASK_SCHEMA_FLAG: u64 = 0x4_0000;
/// Fractional selection replay must not fall back to binary coverage.
pub const FRACTIONAL_SELECTION_SCHEMA_FLAG: u64 = 0x8_0000;
/// Contact-spaced v6/v7 strokes and continuous v7 graphite require matching replay.
pub const CONTACT_BRUSH_SCHEMA_FLAG: u64 = 0x10_0000;
/// Stable per-layer animation identities require readers that preserve exposures.
pub const ANIMATION_TRACKS_SCHEMA_FLAG: u64 = 0x20_0000;
/// Engine v8 pencil and v9 wide round tips require their own pressure/spacing replay.
pub const ARTIST_BRUSH_SCHEMA_FLAG: u64 = 0x80_0000;
pub const MATERIAL_BRUSH_SCHEMA_FLAG: u64 = 0x200_0000;
pub const TAPERED_BRUSH_SCHEMA_FLAG: u64 = 0x800_0000;
pub const SPEED_TAPER_SCHEMA_FLAG: u64 = 0x1000_0000;

#[must_use]
pub const fn brush_replay_schema_flags(engine: u32) -> u64 {
    let configurable = if engine >= 2 {
        CONFIGURABLE_BRUSH_SCHEMA_FLAG
    } else {
        0
    };
    let pencil = if nyatidraw_brush::pencil_grain_version(engine).is_some() {
        PENCIL_BRUSH_SCHEMA_FLAG
    } else {
        0
    };
    let onset = if engine >= 4 {
        SHORT_STROKE_BRUSH_SCHEMA_FLAG
    } else {
        0
    };
    let contact = if engine >= 6 {
        CONTACT_BRUSH_SCHEMA_FLAG
    } else {
        0
    };
    let artist_brush = if matches!(
        engine,
        nyatidraw_brush::PENCIL_ENGINE_VERSION | nyatidraw_brush::WIDE_ROUND_ENGINE_VERSION
    ) {
        ARTIST_BRUSH_SCHEMA_FLAG
    } else {
        0
    };
    let material = if engine >= nyatidraw_brush::TAPERED_ENGINE_VERSION {
        TAPERED_BRUSH_SCHEMA_FLAG | MATERIAL_BRUSH_SCHEMA_FLAG
    } else if engine == nyatidraw_brush::MATERIAL_ENGINE_VERSION {
        MATERIAL_BRUSH_SCHEMA_FLAG
    } else {
        0
    };
    let speed = if nyatidraw_brush::records_taper_scale(engine) {
        SPEED_TAPER_SCHEMA_FLAG
    } else {
        0
    };
    configurable | pencil | onset | contact | artist_brush | material | speed
}
/// The authenticated stroke tiles can differ from a software brush replay.
pub const RENDERED_INK_SCHEMA_FLAG: u64 = 0x100_0000;
pub const ASSISTED_HISTORY_SCHEMA_FLAG: u64 = 0x400_0000;
pub const SCHEMA_CAPABILITY_FLAGS: u64 = RENDERED_INK_SCHEMA_FLAG
    | TAPERED_BRUSH_SCHEMA_FLAG
    | SPEED_TAPER_SCHEMA_FLAG
    | ASSISTED_HISTORY_SCHEMA_FLAG
    | MATERIAL_BRUSH_SCHEMA_FLAG
    | COMPRESSED_TILE_SCHEMA_FLAG
    | CONFIGURABLE_BRUSH_SCHEMA_FLAG
    | SIGNED_SELECTION_SCHEMA_FLAG
    | LAYER_COMPOSITING_SCHEMA_FLAG
    | ALPHA_LOCK_STROKE_SCHEMA_FLAG
    | PENCIL_BRUSH_SCHEMA_FLAG
    | SHORT_STROKE_BRUSH_SCHEMA_FLAG
    | LAYER_COLOR_EFFECT_SCHEMA_FLAG
    | ANIMATION_SCHEMA_FLAG
    | MASK_SCHEMA_FLAG
    | FRACTIONAL_SELECTION_SCHEMA_FLAG
    | CONTACT_BRUSH_SCHEMA_FLAG
    | ANIMATION_TRACKS_SCHEMA_FLAG
    | ARTIST_BRUSH_SCHEMA_FLAG;
