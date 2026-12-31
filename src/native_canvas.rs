use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

pub(crate) mod assistant;
mod ink;

#[cfg(test)]
mod sparse_preview_tests;

#[cfg(all(test, feature = "save-probe"))]
mod save_probe;
mod stroke_writer;
pub(crate) use stroke_writer::SaveState;
use stroke_writer::StrokeWriter;

#[cfg(test)]
#[path = "signed_selection_acceptance.rs"]
mod signed_selection_acceptance;

#[cfg(test)]
#[path = "affine_acceptance.rs"]
mod affine_acceptance;

#[cfg(test)]
#[path = "flat_fill_acceptance.rs"]
mod flat_fill_acceptance;

#[cfg(test)]
#[path = "alpha_lock_acceptance.rs"]
mod alpha_lock_acceptance;
#[cfg(test)]
#[path = "shading_gpu_acceptance.rs"]
mod shading_gpu_acceptance;

#[cfg(test)]
#[path = "flat_fill_gpu_acceptance.rs"]
mod flat_fill_gpu_acceptance;

#[cfg(test)]
#[path = "transform_gpu_acceptance.rs"]
mod transform_gpu_acceptance;

#[path = "transform_runtime.rs"]
mod transform_runtime;

#[path = "picker_preview.rs"]
mod picker_preview;
pub(crate) use picker_preview::PickerSnapshot;

use nyatidraw_api::{
    BrushMode, BrushSettings, CanvasSpec, CommandEnvelope, CommandRejectReason, ContentRootId,
    DockCommand, DockTree, DrawingTool, EditCommand, EditorCommand, EditorEvent, GroupId,
    HistoryNodeId, HistoryProjection, LayerCommand, LayerId, ProjectCommand, Revision, SnapshotId,
    ToolCommand, ViewportCommand, ViewportProjection,
};
use nyatidraw_brush::{
    ArtistTip, BrushDab, BrushEvaluator, BrushPreset, BrushPresetId, BrushSnapshot, LiveDabLimits,
    ROUND_BRUSH_ENGINE_VERSION, ROUND_BRUSH_PRESET_SCHEMA_VERSION, RecordedStroke,
    RoundBrushEvaluator, RoundBrushStroke, begin_round_stroke_at_scale,
};
use nyatidraw_document::{GroupNode, LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_editor::{
    HeadlessStrokeError, HeadlessStrokeSession, ProjectionError, ProjectionState,
};
use nyatidraw_input::{
    PenButtons, Point, PointerPhase, StrokePath, StylusSample, ViewportTransform,
};
use nyatidraw_paint_cpu::flatten_layer_tree_rgba8;
use nyatidraw_paint_gpu::{
    CompositeRenderError, GpuCompositeScene, GpuRoundDabPainter, LayerUploadError,
    LiveStrokeDisposition, LiveStrokeError, LiveStrokeToken,
};
use nyatidraw_project::{ProjectOpenError, ReopenedProject};
use nyatidraw_project_redb::{LockedProjectFile, ProjectDb};
use nyatidraw_stroke::{MAX_SAMPLES_PER_STROKE, StrokeColor, StrokeCommitError};
#[cfg(test)]
use nyatidraw_tiles::TILE_BYTE_LEN;
use nyatidraw_tiles::{TileKey, TileSnapshot};
#[cfg(test)]
static TRANSPARENT_HISTORY_TILE: [u8; TILE_BYTE_LEN] = [0; TILE_BYTE_LEN];

use crate::{
    edit_worker::{EditFailure, EditOutcome},
    elapsed_since_launch,
    live_ink::{AdmittedSample, CloseStatus, ExportStatus, InputDiscontinuity, LiveInkBridge},
    performance::{HistoryTiming, HistoryWorkerStep, HistoryWorkerTiming, Span, Stage},
    preview::{MAX_LAYER_THUMBNAILS, NavigatorViewport, layer_thumbnail_frame},
};

const LIVE_DAB_LIMITS: LiveDabLimits = LiveDabLimits {
    per_segment: 65_536,
    per_stroke: 1_048_576,
};

fn remaining_live_dab_limits(emitted: u64) -> LiveDabLimits {
    LiveDabLimits {
        per_segment: LIVE_DAB_LIMITS.per_segment.saturating_sub(emitted),
        ..LIVE_DAB_LIMITS
    }
}

const LIVE_BRUSH: BrushPreset = BrushPreset {
    material: nyatidraw_brush::BrushMaterial::PLAIN,
    id: BrushPresetId(1),
    schema_version: ROUND_BRUSH_PRESET_SCHEMA_VERSION,
    engine_version: ROUND_BRUSH_ENGINE_VERSION,
    size_px: 5.0,
    opacity: 1.0,
    flow: 0.38,
    spacing_ratio: 0.12,
    size_pressure: true,
    opacity_pressure: false,
    size_min_ratio: 0.0,
    opacity_min_ratio: 0.0,
    hardness: 0.0,
};
#[cfg(test)]
const LIVE_BRUSH_COLOR: StrokeColor = StrokeColor([26, 199, 232, 255]);
const LIVE_LAYER: LayerId = LayerId(1);
const BACKGROUND_LAYER: LayerId = LayerId(2);
const ROOT_GROUP: GroupId = GroupId(100);
const INK_GROUP: GroupId = GroupId(10);
const MATERIALIZATION_QUEUE_CAPACITY: usize = 4;
// A completion carries the exact CPU tile payload needed to retire the GPU
// preview. Keep this bounded to the same admission budget as writer requests.
const CLOSED_STROKE_COMPLETION_QUEUE_CAPACITY: usize = MATERIALIZATION_QUEUE_CAPACITY;
const PROJECT_PATH_ENV: &str = "NAYATI_PROJECT_PATH";
const DURABILITY_PROBE_ENV: &str = "NAYATI_DESKTOP_DURABILITY_PROBE";
const CLOSE_RAW_QUEUE_PROBE_ENV: &str = "NAYATI_CLOSE_RAW_QUEUE_PROBE";
const ACTIVE_CLOSE_PROBE_ENV: &str = "NAYATI_ACTIVE_CLOSE_PROBE";
const SAVE_PROBE_ENV: &str = "NAYATI_SAVE_PROBE";
const PROTOCOL_PROBE_ENV: &str = "NAYATI_PROTOCOL_PROBE";
const HISTORY_PROBE_ENV: &str = "NAYATI_HISTORY_PROBE";
const INPUT_SAFETY_PROBE_ENV: &str = "NAYATI_INPUT_SAFETY_PROBE";
static ACTIVE_PROBE_USED: AtomicBool = AtomicBool::new(false);
static SAVE_PROBE_USED: AtomicBool = AtomicBool::new(false);

fn history_probe_command() -> Option<EditorCommand> {
    use nyatidraw_api::HistoryCommand;
    let value = std::env::var(HISTORY_PROBE_ENV).ok()?;
    let layer = match value.as_str() {
        "reference-r:1" => Some(LayerCommand::SetReference {
            layer: LayerId(1),
            reference: true,
        }),
        "rename-r:1" => Some(LayerCommand::Rename {
            node: nyatidraw_api::LayerTreeNodeId::Raster(LayerId(1)),
            name: "Renamed layer".into(),
        }),
        "opacity-g:10" => Some(LayerCommand::SetOpacity {
            node: nyatidraw_api::LayerTreeNodeId::Group(GroupId(10)),
            opacity_u16: 32_768,
        }),
        "reorder-r:1" => Some(LayerCommand::Reorder {
            node: nyatidraw_api::LayerTreeNodeId::Raster(LayerId(1)),
            new_parent: ROOT_GROUP,
            index: 0,
        }),
        _ => value
            .strip_prefix("delete-r:")
            .and_then(|id| id.parse().ok())
            .map(|id| LayerCommand::Delete(nyatidraw_api::LayerTreeNodeId::Raster(LayerId(id))))
            .or_else(|| {
                value
                    .strip_prefix("delete-g:")
                    .and_then(|id| id.parse().ok())
                    .map(|id| {
                        LayerCommand::Delete(nyatidraw_api::LayerTreeNodeId::Group(GroupId(id)))
                    })
            }),
    };
    if let Some(layer) = layer {
        return Some(EditorCommand::Layer(layer));
    }
    match value.as_str() {
        "undo" => Some(HistoryCommand::Undo),
        "redo" => Some(HistoryCommand::Redo),
        "page" => Some(HistoryCommand::ShowRedoBranches { after: None }),
        _ => value
            .strip_prefix("redo:")
            .and_then(|id| id.parse().ok())
            .map(|id| HistoryCommand::RedoTo(HistoryNodeId(id)))
            .or_else(|| {
                value
                    .strip_prefix("page:")
                    .and_then(|id| id.parse().ok())
                    .map(|id| HistoryCommand::ShowRedoBranches {
                        after: Some(HistoryNodeId(id)),
                    })
            }),
    }
    .map(EditorCommand::History)
}

pub(crate) fn preset_for_ui_preview(projection: &nyatidraw_api::UiProjection) -> BrushPreset {
    DrawingConfig::from_projection(projection).preset()
}

mod animation;
mod animation_probe;
mod artwork_move;
mod color_adjustment;
mod export_receipt;
mod frame_previews;
mod mask_probe;
mod masks;
mod project_open;
mod scaled_export;
mod sprite_export;
mod tool_state;
mod wet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DrawingConfig {
    edit_settings: nyatidraw_api::EditSettings,
    tool: DrawingTool,
    pencil_template: nyatidraw_api::PencilTemplate,
    size_tenths: u16,
    opacity_u16: u16,
    brush_settings: BrushSettings,
    remembered: [RememberedBrush; 6],
    last_painting_slot: usize,
    color: [u8; 4],
    background_color: [u8; 4],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RememberedBrush {
    size_tenths: u16,
    opacity_u16: u16,
    settings: BrushSettings,
}

impl RememberedBrush {
    const SMUDGE: Self = Self {
        settings: BrushSettings::for_smudge(),
        ..Self::for_tool(DrawingTool::Brush)
    };

    const fn for_tool(tool: DrawingTool) -> Self {
        Self {
            size_tenths: match tool {
                DrawingTool::Pencil => 20,
                DrawingTool::Pen => 100,
                _ => 50,
            },
            opacity_u16: u16::MAX,
            settings: BrushSettings::for_tool(tool),
        }
    }
}

impl DrawingConfig {
    fn stage_projection(&self, projection: &mut ProjectionState) {
        projection.stage_pencil_template(self.pencil_template);
        projection.stage_brush_settings(self.brush_settings);
        projection.stage_drawing_controls(
            self.tool,
            self.size_tenths,
            self.opacity_u16,
            self.color,
            self.background_color,
        );
        projection.stage_edit_settings(self.edit_settings);
    }

    fn from_projection(projection: &nyatidraw_api::UiProjection) -> Self {
        let mut drawing = Self {
            edit_settings: projection.edit_settings,
            tool: projection.drawing_tool,
            pencil_template: projection.pencil_template,
            size_tenths: projection.brush_size_tenths,
            opacity_u16: projection.brush_opacity_u16,
            brush_settings: projection.brush_settings,
            remembered: [
                RememberedBrush::for_tool(DrawingTool::Pencil),
                RememberedBrush::for_tool(DrawingTool::Pen),
                RememberedBrush::for_tool(DrawingTool::Brush),
                RememberedBrush::for_tool(DrawingTool::Eraser),
                RememberedBrush {
                    size_tenths: 50,
                    settings: BrushSettings::for_pencil_template(
                        nyatidraw_api::PencilTemplate::Graphite2B,
                    ),
                    ..RememberedBrush::for_tool(DrawingTool::Pencil)
                },
                RememberedBrush::SMUDGE,
            ],
            last_painting_slot: Self::painting_slot(projection.drawing_tool).unwrap_or(2),
            color: projection.brush_color,
            background_color: projection.background_color,
        };
        if projection.drawing_tool == DrawingTool::Pencil
            && projection.pencil_template == nyatidraw_api::PencilTemplate::Graphite2B
        {
            drawing.last_painting_slot = 4;
        } else if drawing.is_smudge() {
            drawing.last_painting_slot = 5;
        }
        drawing.remember_current();
        drawing
    }

    const fn painting_slot(tool: DrawingTool) -> Option<usize> {
        match tool {
            DrawingTool::Pencil => Some(0),
            DrawingTool::Pen => Some(1),
            DrawingTool::Brush => Some(2),
            DrawingTool::Eraser => Some(3),
            _ => None,
        }
    }

    fn remember_current(&mut self) {
        self.remembered[self.last_painting_slot] = RememberedBrush {
            size_tenths: self.size_tenths,
            opacity_u16: self.opacity_u16,
            settings: self.brush_settings,
        };
    }

    fn brush_preset_values(self) -> nyatidraw_api::BrushPresetValues {
        nyatidraw_api::BrushPresetValues {
            tool: self.tool,
            pencil_template: self.pencil_template,
            size_tenths: self.size_tenths,
            opacity_u16: self.opacity_u16,
            settings: self.brush_settings,
        }
    }

    fn apply_brush_preset(&mut self, values: nyatidraw_api::BrushPresetValues) {
        self.remember_current();
        if values.tool == DrawingTool::Pencil {
            self.pencil_template = values.pencil_template;
        }
        if values.settings.mode.is_wet() {
            self.select_smudge();
        } else {
            self.select_tool(values.tool);
        }
        self.size_tenths = values.size_tenths;
        self.opacity_u16 = values.opacity_u16;
        self.brush_settings = values.settings;
        self.remember_current();
    }

    fn select_tool(&mut self, tool: DrawingTool) {
        self.remember_current();
        self.tool = tool;
        if let Some(mut slot) = Self::painting_slot(tool) {
            if tool == DrawingTool::Pencil
                && self.pencil_template == nyatidraw_api::PencilTemplate::Graphite2B
            {
                slot = 4;
            }
            self.restore_brush(slot);
        }
    }

    fn select_smudge(&mut self) {
        self.remember_current();
        self.tool = DrawingTool::Brush;
        self.restore_brush(5);
    }

    fn is_smudge(&self) -> bool {
        self.tool == DrawingTool::Brush && self.brush_settings.mode.is_wet()
    }

    fn restore_brush(&mut self, slot: usize) {
        let brush = self.remembered[slot];
        self.last_painting_slot = slot;
        self.size_tenths = brush.size_tenths;
        self.opacity_u16 = brush.opacity_u16;
        self.brush_settings = brush.settings;
    }

    fn preset(self) -> BrushPreset {
        self.base_preset()
            .with_material(self.brush_settings.material)
    }

    fn base_preset(self) -> BrushPreset {
        if self.tool == DrawingTool::Pencil {
            let kind = match self.pencil_template {
                nyatidraw_api::PencilTemplate::Mechanical2H => {
                    nyatidraw_brush::PencilKind::Mechanical2H
                }
                nyatidraw_api::PencilTemplate::Graphite2B => {
                    nyatidraw_brush::PencilKind::Graphite2B
                }
            };
            let mut preset = nyatidraw_brush::pencil_preset(kind);
            if self.brush_settings.legacy_tip {
                preset.engine_version = nyatidraw_brush::CONTINUOUS_PENCIL_ENGINE_VERSION;
            }
            return BrushPreset {
                size_px: f32::from(self.size_tenths) / 10.0,
                opacity: f32::from(self.opacity_u16) / f32::from(u16::MAX),
                size_pressure: self.brush_settings.size_pressure,
                opacity_pressure: self.brush_settings.opacity_pressure,
                size_min_ratio: f32::from(self.brush_settings.size_minimum_u16)
                    / f32::from(u16::MAX),
                opacity_min_ratio: f32::from(self.brush_settings.opacity_minimum_u16)
                    / f32::from(u16::MAX),
                ..preset
            };
        }
        let coloring =
            self.tool == DrawingTool::Brush && self.brush_settings.mode == BrushMode::Coloring;
        let (id, flow, spacing_ratio) = match self.tool {
            DrawingTool::Brush if coloring => (BrushPresetId(5), 1.0, 0.12),
            DrawingTool::Pen => (BrushPresetId(3), 1.0, 0.08),
            DrawingTool::Eraser => (BrushPresetId(4), 1.0, 0.08),
            _ => (BrushPresetId(1), 0.38, 0.12),
        };
        let preset = BrushPreset {
            id,
            material: self.brush_settings.material,
            size_px: f32::from(self.size_tenths) / 10.0,
            opacity: f32::from(self.opacity_u16) / f32::from(u16::MAX),
            flow,
            spacing_ratio,
            size_pressure: self.brush_settings.size_pressure,
            opacity_pressure: !coloring && self.brush_settings.opacity_pressure,
            size_min_ratio: f32::from(self.brush_settings.size_minimum_u16) / f32::from(u16::MAX),
            opacity_min_ratio: f32::from(self.brush_settings.opacity_minimum_u16)
                / f32::from(u16::MAX),
            hardness: f32::from(self.brush_settings.hardness_u16) / f32::from(u16::MAX),
            ..LIVE_BRUSH
        }
        .with_wide_round_spacing();
        if self.tool == DrawingTool::Brush && self.brush_settings.mode.is_wet() {
            return ArtistTip::Wet.configure(preset);
        }
        if self.brush_settings.legacy_tip {
            return preset;
        }
        match self.tool {
            DrawingTool::Pen => ArtistTip::InkPen.configure(preset),
            DrawingTool::Brush if coloring => ArtistTip::HardRound.configure(preset),
            DrawingTool::Brush => ArtistTip::SoftRound.configure(preset),
            DrawingTool::Eraser => ArtistTip::Eraser.configure(preset),
            _ => preset,
        }
    }

    /// A flipped pen uses the remembered eraser, without changing the UI tool
    /// or overwriting the selected brush's settings for the next painted stroke.
    fn preset_for_stroke(mut self, hardware_eraser: bool) -> BrushPreset {
        if hardware_eraser && self.tool != DrawingTool::Eraser {
            self.select_tool(DrawingTool::Eraser);
        }
        self.preset()
    }

    fn smoothing_for_stroke(mut self, hardware_eraser: bool) -> u8 {
        if hardware_eraser && self.tool != DrawingTool::Eraser {
            self.select_tool(DrawingTool::Eraser);
        }
        self.brush_settings.smoothing
    }

    fn stroke_color(self) -> StrokeColor {
        StrokeColor(nyatidraw_tiles::color::srgb8_to_linear_premultiplied(
            self.color,
        ))
    }

    fn gpu_color(self) -> [f32; 4] {
        let color = self.stroke_color().0;
        let alpha = f32::from(color[3]);
        if color[3] == 0 {
            return [0.0; 4];
        }
        // Match the canonical CPU color, including premultiplication rounding.
        [
            f32::from(color[0]) / alpha,
            f32::from(color[1]) / alpha,
            f32::from(color[2]) / alpha,
            alpha / 255.0,
        ]
    }
}

/// The storage identity is selected exactly once for each canvas runtime.
/// In particular, an untitled document must not choose a fresh store whenever
/// its presentation surface suspends and resumes.
#[derive(Clone, Debug)]
pub(crate) enum ProjectLocation {
    Explicit {
        path: PathBuf,
        bootstrap_png: Option<PathBuf>,
    },
    UntitledRecovery(PathBuf),
}

impl ProjectLocation {
    fn from_environment_or_args() -> (Self, bool) {
        if let Some(path) = crate::mcp::project_path() {
            return (
                Self::from_positional_path(path.to_owned()).expect("validated desktop project"),
                false,
            );
        }
        if let Some(location) = std::env::args_os()
            .nth(1)
            .and_then(|path| Self::from_positional_path(path.into()))
        {
            return (location, false);
        }
        if let Some(path) = std::env::var_os(PROJECT_PATH_ENV) {
            return (
                Self::Explicit {
                    path: absolute_activation_path(PathBuf::from(path)),
                    bootstrap_png: None,
                },
                false,
            );
        }

        if let Some(path) = crate::recent_projects::last_existing()
            && let Some(location) = Self::from_positional_path(path)
        {
            return (location, true);
        }

        if let Some(directory) = crate::sketchbook::directory() {
            if let Err(error) = std::fs::create_dir_all(&directory) {
                // Keep this destination so the ordinary project-open error is
                // visible; do not silently fall back to a disposable document.
                eprintln!("native-canvas event=sketchbook-directory-failed error={error}");
            }
            return (
                Self::from_project_path(directory.join("작업 중.ntdr")),
                true,
            );
        }

        let sequence = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-untitled-recovery-{}-{sequence}.ntdr",
            std::process::id(),
        ));
        println!(
            "native-canvas event=untitled-recovery-configured path={} lifetime=canvas-runtime retention=process-exit-no-cleanup",
            path.display(),
        );
        (Self::UntitledRecovery(path), true)
    }

    fn from_project_path(path: PathBuf) -> Self {
        if crate::sketchbook::is_managed_recovery(&path) {
            return Self::UntitledRecovery(path);
        }
        Self::Explicit {
            path,
            bootstrap_png: None,
        }
    }

    /// Source PNGs are decoded only after acquiring an exactly empty sibling.
    fn from_positional_path(path: PathBuf) -> Option<Self> {
        let path = absolute_activation_path(path);
        let extension = path
            .extension()
            .map(|value| value.to_string_lossy().to_ascii_lowercase());
        match extension.as_deref() {
            Some("ntdr") => Some(Self::from_project_path(path)),
            Some("png") => Some(Self::Explicit {
                path: path.with_extension("ntdr"),
                bootstrap_png: Some(path),
            }),
            _ => {
                eprintln!(
                    "native-canvas event=activation-ignored path={} reason=unsupported-extension expected=png-or-ntdr",
                    path.display(),
                );
                None
            }
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Explicit { path, .. } => path.file_stem().map_or_else(
                || "Untitled".to_owned(),
                |stem| stem.to_string_lossy().into_owned(),
            ),
            Self::UntitledRecovery(_) => "새 그림 · 자동 복구".to_owned(),
        }
    }

    fn export_path(&self) -> Option<PathBuf> {
        match self {
            Self::Explicit { path, .. } => Some(path.with_extension("png")),
            Self::UntitledRecovery(_) => None,
        }
    }
}

fn absolute_activation_path(path: PathBuf) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(&path) {
        return canonical;
    }
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().map_or(path.clone(), |directory| directory.join(path))
    }
}

enum TransferOutcome {
    Copy(PathBuf),
    #[cfg(any(target_os = "ios", all(test, feature = "save-probe")))]
    Switch {
        path: PathBuf,
        new_canvas: Option<CanvasSpec>,
    },
    Resume(Arc<LockedProjectFile>, Option<String>),
}
type SaveAsWorker = (
    JoinHandle<()>,
    Receiver<Result<TransferOutcome, String>>,
    Arc<std::sync::atomic::AtomicBool>,
);

pub(crate) struct SharedGpuCanvas {
    live_ink: LiveInkBridge,
    project_location: ProjectLocation,
    project_file: Option<Arc<LockedProjectFile>>,
    scratch_if_busy: bool,
    state: CanvasState,
    rendered_frames: u64,
    geometry_epoch: u64,
    close_worker: Option<JoinHandle<()>>,
    save_as_worker: Option<SaveAsWorker>,
    performance_probe: Option<crate::performance_probe::PerformanceProbe>,
}

impl SharedGpuCanvas {
    pub(crate) fn set_geometry_epoch(&mut self, epoch: u64) {
        self.geometry_epoch = epoch;
    }

    pub(crate) fn new(live_ink: LiveInkBridge) -> Self {
        let (project_location, scratch_if_busy) = ProjectLocation::from_environment_or_args();
        Self {
            live_ink,
            project_location,
            project_file: None,
            scratch_if_busy,
            state: CanvasState::Suspended,
            rendered_frames: 0,
            geometry_epoch: 0,
            close_worker: None,
            save_as_worker: None,
            performance_probe: None,
        }
    }

    fn open_current(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<ActiveCanvas, String> {
        let drawing = if let Some(owner) = &mut self.project_file {
            let file = Arc::get_mut(owner).ok_or("프로젝트 복사가 아직 끝나지 않았습니다.")?;
            project_open::Drawing::reopen(file)?
        } else {
            let (drawing, file) = project_open::startup(
                &mut self.project_location,
                std::mem::take(&mut self.scratch_if_busy),
                std::env::var(crate::gpui_host::NEW_CANVAS_SPEC_ENV)
                    .ok()
                    .as_deref(),
                crate::sketchbook::reserve_new_drawing,
            )?;
            self.project_file = Some(Arc::new(file));
            #[cfg(windows)]
            crate::updates::set_project_path(self.project_location.path().into());
            drawing
        };
        let recovering = self.live_ink.can_retry_project_save();
        if recovering {
            self.live_ink
                .save_state()
                .retry(self.project_location.path(), &drawing.db)?;
            self.live_ink.reopen_after_close_failure();
        }
        let mut canvas = ActiveCanvas::with_drawing(
            device,
            queue,
            &self.live_ink,
            &self.project_location,
            drawing,
        )?;
        if recovering {
            canvas.publish_closed_stroke_dirty();
            self.live_ink
                .publish_activation_notice("보관한 획을 프로젝트에 저장했습니다.".into());
        }
        Ok(canvas)
    }

    /// Creates the renderer-owned scene against a presentation host's device.
    ///
    /// The caller owns the instance, adapter, device, queue, and surface. This
    /// keeps the editor/durability runtime independent from a particular UI
    /// compositor.
    pub(crate) fn resume(
        &mut self,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) {
        let adapter = adapter.get_info();
        println!(
            "native-shell event=gpu-canvas-resume elapsed_ms={} backend={:?} adapter={:?} device_type={:?}",
            elapsed_since_launch(),
            adapter.backend,
            adapter.name,
            adapter.device_type,
        );
        if self.live_ink.workspace_failed() {
            return;
        }
        self.state = match self.open_current(device, queue) {
            Ok(canvas) => CanvasState::Active(Box::new(canvas)),
            Err(error) => {
                eprintln!(
                    "native-canvas event=canvas-startup-failed persistence=fatal error={error}"
                );
                self.live_ink.publish_workspace_error(error);
                CanvasState::Failed
            }
        };
    }

    /// Drops presentation-device state while preserving no UI-framework handles.
    pub(crate) fn suspend(&mut self) {
        // Emergency destruction still joins owned work. Ordinary Close keeps
        // this owner and its window alive until poll_close observes completion.
        if let Some(worker) = self.close_worker.take() {
            let _ = worker.join();
        }
        if let Some((worker, _, stop)) = self.save_as_worker.take() {
            stop.store(true, std::sync::atomic::Ordering::Release);
            let _ = worker.join();
            self.live_ink.finish_save_as();
        }
        self.live_ink.invalidate_canvas_viewport();
        println!("native-shell event=gpu-canvas-suspend");
        self.state = CanvasState::Suspended;
    }

    pub(crate) fn begin_close(&mut self, width: u32, height: u32, scale: f64) {
        self.performance_probe.take();
        if self.close_worker.is_some() {
            return;
        }
        let state = std::mem::replace(&mut self.state, CanvasState::Suspended);
        let CanvasState::Active(mut canvas) = state else {
            if self.project_file.is_none() {
                self.live_ink.publish_close_status(CloseStatus::Ready);
                return;
            }
            self.publish_close_result();
            return;
        };
        // Honor semantic requests admitted before Close, especially Save.
        // Raw samples stay in their bounded native lane for shutdown drain.
        canvas.apply_commands(width, height, scale);
        canvas.retirement = CanvasRetirement::Close;
        match thread::Builder::new()
            .name("nyatidraw-close".into())
            .spawn(move || drop(canvas))
        {
            Ok(worker) => self.close_worker = Some(worker),
            Err(error) => {
                self.live_ink
                    .publish_workspace_error(format!("Close worker could not start: {error}"));
                self.publish_close_result();
            }
        }
        println!("native-canvas event=close-started admission=stopped wait=background");
    }

    pub(crate) fn poll_close(&mut self) {
        if self
            .close_worker
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
        {
            if self
                .close_worker
                .take()
                .expect("finished close worker")
                .join()
                .is_err()
            {
                self.live_ink
                    .publish_workspace_error("Close worker panicked before completion".into());
            }
            self.publish_close_result();
        }
    }

    fn publish_close_result(&self) {
        let project_saved =
            !self.live_ink.workspace_failed() && !self.live_ink.project_save_pending();
        let export_failed = matches!(
            self.live_ink.export_status_snapshot(),
            ExportStatus::Failed { .. }
        );
        if !project_saved || export_failed {
            let path = match &self.project_location {
                ProjectLocation::Explicit { path, .. }
                | ProjectLocation::UntitledRecovery(path) => path,
            };
            self.live_ink.publish_close_status(CloseStatus::Failed {
                project_saved,
                project_path: path.display().to_string(),
            });
            println!(
                "native-canvas event=close-failed project_saved={project_saved} export_failed={export_failed} window=retained"
            );
        } else {
            self.live_ink.publish_close_status(CloseStatus::Ready);
            println!("native-canvas event=close-ready writer=joined");
        }
    }

    pub(crate) fn reopen_after_close_failure(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) {
        if self.close_worker.is_some() || self.save_as_worker.is_some() {
            return;
        }
        let recovering = self.live_ink.can_retry_project_save();
        match self.live_ink.close_status() {
            CloseStatus::Failed { .. } => {}
            CloseStatus::Open if recovering && !self.live_ink.is_closing() => {}
            _ => return,
        }
        if recovering {
            // Release the failed writer before opening the same locked file again.
            self.state = CanvasState::Suspended;
        } else {
            self.live_ink.reopen_after_close_failure();
        }
        match self.open_current(device, queue) {
            Ok(canvas) => self.state = CanvasState::Active(Box::new(canvas)),
            Err(error) if self.live_ink.can_retry_project_save() => {
                self.live_ink
                    .publish_activation_notice(format!("저장 재시도 실패. {error}"));
            }
            Err(error) => {
                self.live_ink.publish_workspace_error(error);
                self.live_ink.begin_close();
                self.publish_close_result();
            }
        }
    }

    pub(crate) fn save_as(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        transfer: crate::outlink::Transfer,
        size: [u32; 2],
        scale: f64,
    ) -> Result<(), String> {
        if let crate::outlink::Transfer::SaveAs(path) = &transfer {
            crate::save_as::validate_target(path)?;
        }
        if self.save_as_worker.is_some() || self.live_ink.workspace_failed() {
            return Err("저장 중이거나 원본 저장에 실패했습니다".into());
        }
        let CanvasState::Active(canvas) = &mut self.state else {
            return Err("캔버스가 준비되지 않았습니다".into());
        };
        // Drain admitted native samples before same-frame semantic requests.
        canvas.render(size[0], size[1], scale, self.geometry_epoch);
        if canvas.color_adjustment_active() {
            return Err("색 보정을 확정하거나 취소한 뒤 저장하세요.".into());
        }
        if canvas.stroke.transform_projection.is_some()
            || canvas.stroke.transform_starting
            || canvas
                .artwork_job
                .as_ref()
                .is_some_and(|job| job.transform.is_some())
        {
            return Err("변형을 확정하거나 취소한 뒤 저장하세요.".into());
        }
        canvas
            .stroke
            .materializer
            .persist_tool_state(&canvas.drawing);
        let state = std::mem::replace(&mut self.state, CanvasState::Suspended);
        self.performance_probe.take();
        let source = Arc::clone(
            self.project_file
                .as_ref()
                .expect("active canvas owns its file"),
        );
        let live_ink = self.live_ink.clone();
        let (sent, received) = sync_channel(1);
        let project_path = self.project_location.path().to_owned();
        let export = self.project_location.export_path();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let interrupted = stop.clone();
        let worker = thread::Builder::new()
            .name("nyatidraw-transfer".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drop(state); // Joins artwork, durable writer, and independent PNG work.
                    if live_ink.workspace_failed() || live_ink.project_save_pending() {
                        Err("원본 프로젝트를 저장하지 못해 파일 작업을 중단했습니다.".into())
                    } else {
                        match transfer {
                            crate::outlink::Transfer::SaveAs(path) => {
                                crate::save_as::copy_closed_project(&source, &path)
                                    .map(|()| TransferOutcome::Copy(path))
                            }
                            #[cfg(any(target_os = "ios", all(test, feature = "save-probe")))]
                            crate::outlink::Transfer::Switch { path, new_canvas } => {
                                Ok(TransferOutcome::Switch { path, new_canvas })
                            }
                            crate::outlink::Transfer::Outlink(link) => {
                                let (owner, warning) = link.host(
                                    project_path,
                                    export,
                                    source,
                                    &live_ink,
                                    &interrupted,
                                )?;
                                Ok(TransferOutcome::Resume(owner, warning))
                            }
                        }
                    }
                }))
                .unwrap_or_else(|_| {
                    let error =
                        "저장 작업이 예기치 않게 종료됐습니다. 원본을 확인해주세요".to_owned();
                    live_ink.publish_workspace_error(error.clone());
                    Err(error)
                });
                let _ = sent.send(result);
                live_ink.request_redraw();
            });
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                if !self.live_ink.workspace_failed() {
                    let previous_export = self.live_ink.export_status_snapshot();
                    self.live_ink.reset_for_project_activation();
                    self.live_ink
                        .restore_export_failure_after_reopen(previous_export);
                    match self.open_current(device, queue) {
                        Ok(canvas) => self.state = CanvasState::Active(Box::new(canvas)),
                        Err(error) => {
                            self.live_ink.publish_workspace_error(error);
                            self.state = CanvasState::Failed;
                        }
                    }
                }
                return Err(format!("저장 작업 시작 실패: {error}"));
            }
        };
        self.save_as_worker = Some((worker, received, stop));
        Ok(())
    }

    pub(crate) fn poll_save_as(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some((_, received, _)) = &self.save_as_worker else {
            return;
        };
        let result = match received.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("저장 작업이 예기치 않게 종료됐습니다".into())
            }
        };
        if let Some((worker, _, stop)) = self.save_as_worker.take() {
            stop.store(true, std::sync::atomic::Ordering::Release);
            let _ = worker.join();
        }
        // The source export has finished by this join. Keep its failure if
        // copy/open fails and the source remains the active project.
        let previous_export = self.live_ink.export_status_snapshot();
        // Never clear a failed durable-write latch or claim the new document.
        if self.live_ink.workspace_failed() {
            self.state = CanvasState::Failed;
            self.live_ink.finish_save_as();
            self.live_ink
                .publish_activation_notice(result.err().unwrap_or_else(|| "원본 저장 실패".into()));
            return;
        }
        self.live_ink.reset_for_project_activation();
        let result = match result {
            Ok(TransferOutcome::Resume(owner, warning)) => {
                self.project_file = Some(owner);
                match self.open_current(device, queue) {
                    Ok(canvas) => self.state = CanvasState::Active(Box::new(canvas)),
                    Err(error) => {
                        self.state = CanvasState::Failed;
                        self.live_ink.publish_workspace_error(error);
                    }
                }
                self.live_ink.finish_save_as();
                if let Some(message) = warning {
                    self.live_ink.publish_activation_notice(message);
                }
                return;
            }
            Ok(TransferOutcome::Copy(path)) => Ok((
                ProjectLocation::Explicit {
                    path,
                    bootstrap_png: None,
                },
                None::<String>,
            )),
            #[cfg(any(target_os = "ios", all(test, feature = "save-probe")))]
            Ok(TransferOutcome::Switch { path, new_canvas }) => (|| {
                let target = ProjectLocation::from_positional_path(path)
                    .ok_or_else(|| "열 수 있는 파일은 .ntdr 또는 .png입니다.".to_owned())?;
                let new_spec = new_canvas.map(|canvas| {
                    format!(
                        "{},{},{}",
                        canvas.width_px, canvas.height_px, canvas.pixels_per_inch,
                    )
                });
                Ok((target, new_spec))
            })(),
            Err(error) => Err(error),
        };
        let target = result.and_then(|(target, new_spec)| {
            let open_copy = || {
                let (drawing, file) = project_open::Drawing::acquire(&target, new_spec.as_deref())
                    .map_err(project_open::describe)?;
                let canvas =
                    ActiveCanvas::with_drawing(device, queue, &self.live_ink, &target, drawing)?;
                Ok::<_, String>((file, canvas))
            };
            let (file, canvas) = open_copy()
                .map_err(|error| format!("문서를 열지 못했습니다 (원본 유지): {error}"))?;
            Ok((target, file, canvas))
        });
        let failure = if let Ok((target, file, canvas)) = target {
            self.project_location = target;
            self.project_file = Some(Arc::new(file));
            self.state = CanvasState::Active(Box::new(canvas));
            None
        } else {
            let failure = target.err();
            self.live_ink.reset_for_project_activation();
            match self.open_current(device, queue) {
                Ok(canvas) => self.state = CanvasState::Active(Box::new(canvas)),
                Err(error) => {
                    self.state = CanvasState::Failed;
                    self.live_ink
                        .publish_workspace_error(format!("원본 다시 열기 실패: {error}"));
                }
            }
            self.live_ink
                .restore_export_failure_after_reopen(previous_export);
            failure
        };
        #[cfg(windows)]
        if let ProjectLocation::Explicit { path, .. } = &self.project_location {
            crate::updates::set_project_path(path.clone());
        }
        self.live_ink.finish_save_as();
        if let Some(error) = failure {
            self.live_ink.publish_activation_notice(error);
        }
    }

    #[cfg(windows)]
    pub(crate) fn mask_render_trace_authorized(&self) -> bool {
        matches!(&self.state, CanvasState::Active(canvas) if canvas.mask_trace.present || canvas.mask_trace.remaining > 0)
    }

    #[cfg(windows)]
    pub(crate) fn mask_render_trace_page_size(&self) -> Option<[u32; 2]> {
        let CanvasState::Active(canvas) = &self.state else {
            return None;
        };
        self.mask_render_trace_authorized()
            .then_some([canvas.canvas_spec.width_px, canvas.canvas_spec.height_px])
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn overlay_viewport(
        &mut self,
        size: [u32; 2],
        scale: f64,
    ) -> Result<wgpu::Texture, String> {
        let CanvasState::Active(canvas) = &mut self.state else {
            return Err("캔버스를 표시할 수 없습니다.".into());
        };
        // Draw exactly the measured viewport, including transient artwork and
        // outside-page tiles, without presenting or publishing an input mapping.
        canvas
            .render(size[0], size[1], scale, self.geometry_epoch)
            .map(|frame| frame.texture)
            .ok_or_else(|| "캔버스 보기가 준비되지 않았습니다.".into())
    }

    pub(crate) fn apply_hidden_commands(&mut self, width: u32, height: u32, scale: f64) {
        if let CanvasState::Active(canvas) = &mut self.state {
            let _ = canvas.render(width, height, scale, self.geometry_epoch);
        }
    }

    pub(crate) fn has_pending_artwork(&self) -> bool {
        matches!(&self.state, CanvasState::Active(canvas) if canvas.artwork_job.is_some() && !canvas.stroke.live_ink.workspace_failed())
    }

    /// A child HWND uses its own origin for both display and Win32 input.
    pub(crate) fn render(&mut self, width: u32, height: u32, scale: f64) -> Option<RenderedCanvas> {
        let CanvasState::Active(canvas) = &mut self.state else {
            return None;
        };
        let display = canvas.render(width, height, scale, self.geometry_epoch)?;
        self.rendered_frames = self.rendered_frames.saturating_add(1);

        if self.rendered_frames == 1 {
            if let ProjectLocation::Explicit { path, .. } = &self.project_location {
                self.performance_probe =
                    crate::performance_probe::PerformanceProbe::start(&self.live_ink, path);
            }
            println!(
                "native-shell event=first-gpu-canvas-submit elapsed_ms={} width={} height={} scale={scale}",
                elapsed_since_launch(),
                width,
                height,
            );
        }

        Some(display)
    }
}

pub(crate) struct RenderedCanvas {
    pub(crate) texture: wgpu::Texture,
    pub(crate) history_timing: Option<HistoryTiming>,
    pub(crate) viewport: Option<ViewportTransform>,
    pub(crate) geometry_epoch: u64,
}

enum CanvasState {
    Active(Box<ActiveCanvas>),
    Suspended,
    Failed,
}

#[derive(Clone, Copy, PartialEq)]
enum CanvasRetirement {
    Recreate,
    Close,
}

#[derive(Default)]
struct InitialLayoutFit {
    command: Option<nyatidraw_api::CommandId>,
    geometry: Option<(u32, u32, u64)>,
}

#[derive(Clone, Copy)]
enum RequestedSave {
    Recovery,
    Png(u64),
}

struct ActiveCanvas {
    painter: GpuRoundDabPainter,
    alpha_painter: GpuRoundDabPainter,
    eraser: GpuRoundDabPainter,
    background_painter: GpuRoundDabPainter,
    scene: GpuCompositeScene,
    tiled_generation: Option<u64>,
    tiled_pending: Option<u64>,
    authoritative_tree: LayerTree,
    animation: animation::Runtime,
    animation_probe: Option<animation_probe::Probe>,
    transform_tree: Option<LayerTree>,
    stroke: StrokePipeline,
    commands: Vec<crate::live_ink::CanvasCommand>,
    command_origin: nyatidraw_api::HistoryOrigin,
    view: RendererView,
    active_layer: LayerId,
    next_layer_node_id: u128,
    project_title: String,
    project_export_path: Option<PathBuf>,
    pending_initial_viewport: Option<ViewportCommand>,
    initial_layout_fit: Option<InitialLayoutFit>,
    pending_save: Option<RequestedSave>,
    awaiting_png: Option<u64>,
    retirement: CanvasRetirement,
    artwork_job: Option<ArtworkJob>,
    artwork_move: artwork_move::State,
    frame_preview_job: Option<frame_previews::Job>,
    selection: Option<Arc<nyatidraw_paint_cpu::SelectionMask>>,
    selection_gpu: Option<nyatidraw_paint_gpu::GpuSelectionMask>,
    canvas_spec: CanvasSpec,
    drawing: DrawingConfig,
    projection: ProjectionState,
    brush_presets: tool_state::PresetLibrary,
    color_adjustment: color_adjustment::Runtime,
    committed_tiles: TileSnapshot,
    mask_state: masks::CanvasState,
    mask_probe: Option<mask_probe::Probe>,
    mask_trace: mask_probe::Trace,
    transform_display: Option<TileSnapshot>,
    latest_preview_generation: BTreeMap<TileKey, u64>,
    deferred_uploads: Vec<DeferredTileUpload>,
    gpu_live_generation: Option<(u64, LiveStrokeToken, bool, bool)>,
    async_publication_base_revision: Option<Revision>,
    close_raw_probe_staged: bool,
    save_probe_step: u8,
    protocol_probe_step: Option<u8>,
    history_probe: Option<(EditorCommand, bool)>,
    edit_probe_step: Option<u8>,
    input_safety_probe_step: Option<u8>,
    synthetic_seed_enabled: bool,
    synthetic_seed_submitted: bool,
    navigator_viewport: Option<NavigatorViewport>,
    gpu_batches: u64,
    gpu_batch_logs_remaining: u8,
}

impl ActiveCanvas {
    #[cfg(test)]
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        live_ink: &LiveInkBridge,
        location: &ProjectLocation,
    ) -> Result<Self, String> {
        let (drawing, _) =
            project_open::Drawing::acquire(location, None).map_err(project_open::describe)?;
        Self::with_drawing(device, queue, live_ink, location, drawing)
    }

    #[allow(clippy::too_many_lines)]
    fn with_drawing(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        live_ink: &LiveInkBridge,
        project_location: &ProjectLocation,
        drawing: project_open::Drawing,
    ) -> Result<Self, String> {
        let materialization =
            MaterializationWorker::with_drawing(live_ink.clone(), project_location, drawing)?;
        let tree = materialization.initial_tree.clone();
        let initial_active_layer = materialization.initial_active_layer;
        let canvas_spec = materialization.initial_canvas;
        let initial_history = materialization.initial_history.clone();
        let animation = animation::Runtime::new(materialization.initial_animation.clone());
        let edit_tree = animation.state.edit_tree(&tree);
        let render_tree = animation.render_tree(&tree)?;
        let animation_probe = animation_probe::Probe::open(
            project_location,
            materialization.initial_tiles.is_empty(),
            animation.state.timeline.is_some(),
        )?;
        let document_size = [canvas_spec.width_px, canvas_spec.height_px];
        live_ink.attach_sample_device(device, queue);
        let mut scene = GpuCompositeScene::new(device, queue, document_size, render_tree)
            .map_err(|error| format!("layer-scene:{error:?}"))?;
        scene
            .replace_mask_tiles(&materialization.initial_tiles)
            .map_err(|error| format!("reopened-masks:{error:?}"))?;
        let mask_state = masks::CanvasState::default();
        let mask_probe =
            mask_probe::Probe::open(project_location, materialization.initial_tiles.is_empty())?;
        let mask_trace_remaining =
            if mask_probe.is_some() && std::env::var_os("NAYATI_MASK_RENDER_TRACE").is_some() {
                32
            } else {
                0
            };
        #[cfg(windows)]
        let mask_present_trace_authorized =
            mask_probe.is_some() && std::env::var_os("NAYATI_MASK_PRESENT_TRACE").is_some();
        let reopened_root = materialization.initial_tiles.root();
        let reopened_tile_count = materialization.initial_tiles.len();
        for (key, tile) in materialization.initial_tiles.iter() {
            if scene.tree().raster(key.layer).is_none() {
                continue;
            }
            scene
                .upload_snapshot_tile(key, Some(tile))
                .map_err(|error| format!("reopened-tile:{key:?}:{error:?}"))?;
        }
        println!(
            "native-canvas event=reopened-tiles-uploaded root={:032x} tiles={} source=committed-tiles",
            reopened_root.id.0, reopened_tile_count,
        );

        let committed_tiles = materialization.initial_tiles;
        let stroke = StrokePipeline::new(live_ink.clone(), materialization.worker);
        if std::env::var_os(DURABILITY_PROBE_ENV).is_some() {
            enqueue_synthetic_durability_probe(live_ink)?;
        }
        if std::env::var_os(ACTIVE_CLOSE_PROBE_ENV).is_some()
            && !ACTIVE_PROBE_USED.swap(true, Ordering::Relaxed)
        {
            for (sequence, phase) in [(1, PointerPhase::Begin), (2, PointerPhase::Move)] {
                live_ink
                    .push(input_probe_sample(sequence, phase))
                    .map_err(|error| format!("active-close-probe-input:{error:?}"))?;
            }
        }

        let (mut authoritative, latest_event) = live_ink.protocol_snapshot();
        authoritative.canvas = canvas_spec;
        let restoring_projection = latest_event.is_some();
        let mut projection = ProjectionState::new(DockTree::safe_default());
        let (view, active_layer) = if restoring_projection {
            let active_layer = authoritative
                .active_layer
                .filter(|layer| {
                    edit_tree
                        .ancestors(nyatidraw_api::LayerTreeNodeId::Raster(*layer))
                        .is_some()
                })
                .unwrap_or(initial_active_layer);
            let view = RendererView::from_projection(authoritative.viewport);
            println!(
                "native-canvas event=projection-restored revision={} source=protocol-mailbox",
                authoritative.revision.0,
            );
            projection.install_authoritative(authoritative);
            projection.stage_history(initial_history.clone());
            projection.stage_edit(nyatidraw_api::EditProjection::default());
            live_ink.resume_after_edit();
            (view, active_layer)
        } else {
            // Project activation clears semantic document fields but preserves
            // this process's monotonic revision. Start the incoming document
            // from that baseline so the UI never observes a revision rollback.
            projection.install_authoritative(authoritative);
            projection.stage_history(initial_history);
            let session_dock = projection.current().dock.clone();
            projection
                .publish_editor_state(
                    project_location.title(),
                    false,
                    Some(initial_active_layer),
                    &edit_tree,
                    session_dock,
                    ViewportProjection {
                        zoom_ppm: 1_000_000,
                        ..ViewportProjection::default()
                    },
                )
                .map_err(|error| format!("initial-projection:{error:?}"))?;
            live_ink.publish_editor_event(
                EditorEvent::ProjectionChanged {
                    revision: projection.current().revision,
                },
                Some(projection.current().clone()),
            );
            (RendererView::default(), initial_active_layer)
        };

        let drawing = materialization.initial_drawing;
        drawing.stage_projection(&mut projection);
        if projection
            .current()
            .solo_node
            .is_some_and(|node| edit_tree.ancestors(node).is_none())
        {
            projection.stage_solo(None);
        }
        scene
            .set_solo(projection.current().solo_node)
            .map_err(|error| format!("restored-solo:{error:?}"))?;
        let next_layer_node_id = next_layer_node_id(&tree)?;
        live_ink.set_navigation_tool(drawing.tool == DrawingTool::Move);
        let initial_layout_fit = (!restoring_projection && animation.state.timeline.is_some())
            .then(InitialLayoutFit::default);
        let mut canvas = Self {
            painter: GpuRoundDabPainter::new(device, queue, [0.10, 0.78, 0.91, 1.0]),
            alpha_painter: GpuRoundDabPainter::new_alpha_locked(
                device,
                queue,
                [0.10, 0.78, 0.91, 1.0],
            ),
            eraser: GpuRoundDabPainter::new_eraser(device, queue),
            background_painter: GpuRoundDabPainter::new(device, queue, [0.50, 0.20, 0.84, 1.0]),
            scene,
            tiled_generation: None,
            tiled_pending: None,
            authoritative_tree: tree,
            animation,
            animation_probe,
            transform_tree: None,
            stroke,
            commands: Vec::with_capacity(64),
            view,
            active_layer,
            next_layer_node_id,
            project_title: project_location.title(),
            project_export_path: project_location.export_path(),
            pending_initial_viewport: (!restoring_projection)
                .then_some(ViewportCommand::FitDocument),
            initial_layout_fit,
            pending_save: None,
            awaiting_png: None,
            retirement: CanvasRetirement::Recreate,
            artwork_job: None,
            command_origin: nyatidraw_api::HistoryOrigin::Editor,
            artwork_move: artwork_move::State::default(),
            frame_preview_job: None,
            selection: None,
            selection_gpu: None,
            canvas_spec,
            drawing,
            projection,
            brush_presets: tool_state::PresetLibrary::load(live_ink),
            color_adjustment: color_adjustment::Runtime::default(),
            committed_tiles,
            mask_state,
            mask_probe,
            mask_trace: mask_probe::Trace {
                remaining: mask_trace_remaining,
                #[cfg(windows)]
                present: mask_present_trace_authorized,
            },
            transform_display: None,
            latest_preview_generation: BTreeMap::new(),
            deferred_uploads: Vec::new(),
            gpu_live_generation: None,
            async_publication_base_revision: None,
            close_raw_probe_staged: false,
            save_probe_step: if std::env::var_os(SAVE_PROBE_ENV).is_some()
                && !SAVE_PROBE_USED.swap(true, Ordering::Relaxed)
            {
                0
            } else {
                3
            },
            protocol_probe_step: std::env::var_os(PROTOCOL_PROBE_ENV).map(|_| 0),
            history_probe: history_probe_command().map(|command| (command, false)),
            edit_probe_step: crate::edit_worker::probe_project().map(|_| 0),
            input_safety_probe_step: std::env::var_os(INPUT_SAFETY_PROBE_ENV).map(|_| 0),
            synthetic_seed_enabled: std::env::var_os("NAYATI_SYNTHETIC_INK").is_some(),
            synthetic_seed_submitted: false,
            navigator_viewport: None,
            gpu_batches: 0,
            gpu_batch_logs_remaining: 16,
        };
        canvas.publish_current_projection();
        if !restoring_projection {
            canvas.enqueue_initial_commands(live_ink);
        }
        live_ink.set_admission_layer(active_layer);
        let (ProjectLocation::Explicit { path, .. } | ProjectLocation::UntitledRecovery(path)) =
            project_location;
        canvas.stroke.materializer.remember_project(path.clone());
        Ok(canvas)
    }

    fn enqueue_initial_commands(&mut self, live_ink: &LiveInkBridge) {
        let Some(command) = self.pending_initial_viewport else {
            return;
        };
        if live_ink.is_saving_as() || live_ink.is_closing() {
            return;
        }
        let based_on = self.projection.current().revision;
        if let Ok(id) = live_ink.push_editor_command(based_on, EditorCommand::Viewport(command)) {
            if let Some(initial) = &mut self.initial_layout_fit {
                initial.command = Some(id);
            }
            self.pending_initial_viewport = None;
            println!("native-canvas event=initial-fit-queued");
        } else if !live_ink.workspace_failed() {
            // Keep one pending initialization request if the bounded lane is
            // full. A later frame retries after the ordinary command drain.
            live_ink.request_redraw();
        }
    }

    fn correct_initial_layout_fit(&mut self, width: u32, height: u32, scale: f64) {
        let Some(initial) = &mut self.initial_layout_fit else {
            return;
        };
        let geometry = (width, height, scale.to_bits());
        let Some(previous) = initial.geometry.replace(geometry) else {
            return;
        };
        if previous == geometry {
            return;
        }
        self.initial_layout_fit = None;
        self.view.fit(
            width,
            height,
            scale,
            [self.canvas_spec.width_px, self.canvas_spec.height_px],
        );
        self.publish_current_projection();
        println!(
            "native-canvas event=initial-animation-layout-fit width={width} height={height} scale={scale}"
        );
    }

    fn advance_protocol_probe(&mut self) {
        if self.artwork_job.is_some() {
            return;
        }
        let Some(step) = self.protocol_probe_step else {
            return;
        };
        let revision = self.projection.current().revision;
        let command = match step {
            0 => Some((
                revision,
                EditorCommand::Layer(LayerCommand::SetVisibility {
                    node: nyatidraw_api::LayerTreeNodeId::Group(INK_GROUP),
                    visible: false,
                }),
            )),
            1 => Some((
                revision,
                EditorCommand::Layer(LayerCommand::SetOpacity {
                    node: nyatidraw_api::LayerTreeNodeId::Group(INK_GROUP),
                    opacity_u16: 58_000,
                }),
            )),
            2 => Some((
                revision,
                EditorCommand::Layer(LayerCommand::Reorder {
                    node: nyatidraw_api::LayerTreeNodeId::Group(INK_GROUP),
                    new_parent: ROOT_GROUP,
                    index: 0,
                }),
            )),
            3 => Some((revision, EditorCommand::Layer(LayerCommand::AddRaster))),
            4 => Some((revision, EditorCommand::Layer(LayerCommand::AddGroup))),
            5 => Some((
                revision,
                EditorCommand::Layer(LayerCommand::Rename {
                    node: nyatidraw_api::LayerTreeNodeId::Raster(LayerId(101)),
                    name: "Character".into(),
                }),
            )),
            6 => Some((
                revision,
                EditorCommand::Layer(LayerCommand::ToggleSolo(
                    nyatidraw_api::LayerTreeNodeId::Raster(LayerId(101)),
                )),
            )),
            7 => Some((
                nyatidraw_api::Revision(0),
                EditorCommand::Layer(LayerCommand::SetVisibility {
                    node: nyatidraw_api::LayerTreeNodeId::Group(INK_GROUP),
                    visible: true,
                }),
            )),
            8 => {
                if let Some(layer) = self
                    .projection
                    .current()
                    .layers
                    .iter()
                    .find(|layer| layer.id == nyatidraw_api::LayerTreeNodeId::Group(INK_GROUP))
                {
                    println!(
                        "native-canvas event=protocol-proof-complete revision={} visibility={} opacity={} parent={} layers={} active={} solo={} stale_mutated=false",
                        revision.0,
                        layer.visible,
                        layer.opacity_u16,
                        layer.parent.0,
                        self.projection.current().layers.len(),
                        self.active_layer.0,
                        self.projection.current().solo_node
                            == Some(nyatidraw_api::LayerTreeNodeId::Raster(LayerId(101))),
                    );
                }
                self.protocol_probe_step = None;
                None
            }
            _ => None,
        };
        if let Some((based_on, command)) = command
            && self
                .stroke
                .live_ink
                .push_editor_command(based_on, command)
                .is_ok()
        {
            self.protocol_probe_step = Some(step.saturating_add(1));
        }
    }

    fn advance_history_probe(&mut self) {
        if self.artwork_job.is_some() {
            return;
        }
        let Some((command, submitted)) = self.history_probe.clone() else {
            return;
        };
        if submitted {
            let history = &self.projection.current().history;
            let candidates: Vec<_> = history
                .redo_branches
                .iter()
                .map(|branch| branch.node.0)
                .collect();
            println!(
                "native-canvas event=history-probe-complete candidates={candidates:?} after={:?} more={} active={} layers={} active_valid={} reference_count={} semantic_only=true",
                history.redo_page_after.map(|id| id.0),
                history.has_more_redo_branches,
                self.active_layer.0,
                self.projection.current().layers.len(),
                self.scene
                    .tree()
                    .ancestors(nyatidraw_api::LayerTreeNodeId::Raster(self.active_layer))
                    .is_some(),
                self.projection
                    .current()
                    .layers
                    .iter()
                    .filter(|layer| layer.reference)
                    .count(),
            );
            self.history_probe = None;
        } else if self
            .stroke
            .live_ink
            .push_editor_command(self.projection.current().revision, command.clone())
            .is_ok()
        {
            self.history_probe = Some((command, true));
        }
    }

    fn advance_edit_probe(&mut self) {
        use nyatidraw_api::{EditCommand, EditSource};
        let Some(step) = self.edit_probe_step else {
            return;
        };
        if std::env::var("NAYATI_EDIT_PROBE").ok().as_deref() == Some("close-native-fill") {
            self.advance_close_edit_probe(step);
            return;
        }
        if std::env::var("NAYATI_EDIT_PROBE").ok().as_deref() == Some("lasso-guide") {
            self.advance_lasso_guide_probe(step);
            return;
        }
        if std::env::var("NAYATI_EDIT_PROBE").ok().as_deref() == Some("selected-brush") {
            if step == 0 {
                let command = EditorCommand::Edit(EditCommand::SelectLasso {
                    vertices: vec![[0, 0], [64, 0], [64, 65], [0, 65]],
                });
                if self
                    .stroke
                    .live_ink
                    .push_editor_command(self.projection.current().revision, command)
                    .is_ok()
                {
                    self.edit_probe_step = Some(1);
                }
            } else if self.artwork_job.is_none() && self.selection.is_some() {
                println!(
                    "native-canvas event=selected-brush-probe-ready selected_pixels={} input=native-only",
                    self.projection.current().edit.selected_pixels
                );
                self.edit_probe_step = None;
            }
            return;
        }
        let command = match step {
            0 => EditorCommand::Edit(EditCommand::SelectWand {
                seed: [0, 0],
                tolerance: 0,
                source: EditSource::ActiveLayer,
            }),
            1 if self.artwork_job.is_none() && self.selection.is_some() => {
                EditorCommand::Edit(EditCommand::FillSelection {
                    color: [0, 255, 0, 255],
                })
            }
            2 if self.artwork_job.is_some() => {
                for (sequence, phase) in
                    [(80_001, PointerPhase::Begin), (80_002, PointerPhase::End)]
                {
                    assert_eq!(
                        self.stroke
                            .live_ink
                            .push(input_probe_sample(sequence, phase)),
                        Err(nyatidraw_input_queue::PushError::AdmissionPaused)
                    );
                }
                println!(
                    "native-canvas event=edit-probe-busy raw_gesture=not-admitted save=next-frame"
                );
                EditorCommand::Project(ProjectCommand::Save)
            }
            3 if self.pending_save.is_some() && self.artwork_job.is_some() => {
                println!("native-canvas event=edit-probe-save-retained worker_busy=true");
                self.edit_probe_step = None;
                return;
            }
            _ => return,
        };
        if self
            .stroke
            .live_ink
            .push_editor_command(self.projection.current().revision, command)
            .is_ok()
        {
            self.edit_probe_step = Some(step + 1);
        }
    }

    fn advance_close_edit_probe(&mut self, step: u8) {
        if step == 0 {
            if self
                .stroke
                .live_ink
                .push_editor_command(
                    self.projection.current().revision,
                    EditorCommand::Tool(ToolCommand::Select(DrawingTool::Fill)),
                )
                .is_ok()
            {
                self.edit_probe_step = Some(1);
            }
        } else if step == 1 && self.drawing.tool == DrawingTool::Fill {
            for (sequence, phase) in [(20_000, PointerPhase::Begin), (20_001, PointerPhase::End)] {
                let mut sample = input_probe_sample(sequence, phase);
                sample.position_document = Point { x: 20.0, y: 20.0 };
                sample.viewport_revision = self.stroke.live_ink.canvas_viewport_snapshot().revision;
                if self.stroke.live_ink.push(sample).is_err() {
                    return;
                }
            }
            self.edit_probe_step = Some(2);
            println!(
                "native-canvas event=close-edit-probe-staged input=synthetic raw_samples=2 tool=fill before-next-drain=true"
            );
        }
    }

    fn advance_lasso_guide_probe(&mut self, step: u8) {
        let Some(project) = crate::edit_worker::probe_project() else {
            return;
        };
        if step == 0 {
            if self
                .stroke
                .live_ink
                .push_editor_command(
                    self.projection.current().revision,
                    EditorCommand::Tool(ToolCommand::Select(DrawingTool::Lasso)),
                )
                .is_ok()
            {
                self.edit_probe_step = Some(1);
            }
            return;
        }
        if self.drawing.tool != DrawingTool::Lasso {
            return;
        }
        if step == 5
            && !project
                .parent()
                .is_some_and(|parent| parent.join(".gesture-release").is_file())
        {
            return;
        }
        let (phase, point) = match step {
            1 => (PointerPhase::Begin, [10.0, 10.0]),
            2 => (PointerPhase::Move, [100.0, 10.0]),
            3 => (PointerPhase::Move, [100.0, 55.0]),
            4 => (PointerPhase::Move, [10.0, 55.0]),
            5 => (PointerPhase::End, [10.0, 10.0]),
            _ => return,
        };
        let mut sample = input_probe_sample(10_000 + u64::from(step), phase);
        sample.position_document = Point {
            x: point[0],
            y: point[1],
        };
        sample.viewport_revision = self.stroke.live_ink.canvas_viewport_snapshot().revision;
        if self.stroke.live_ink.push(sample).is_ok() {
            self.edit_probe_step = (step < 5).then_some(step + 1);
            if step == 4 {
                println!(
                    "native-canvas event=lasso-guide-probe-held vertices=4 input=synthetic physical-pen-proof=false"
                );
            }
        }
    }

    fn advance_input_safety_probe_before_drain(&mut self) -> bool {
        if self.input_safety_probe_step != Some(0) {
            return false;
        }
        let started = Instant::now();
        let capacity = self.stroke.live_ink.primary_input_capacity();
        let preserved = capacity.saturating_mul(2);
        for sequence in 1..u64::try_from(preserved).expect("probe capacity fits u64") {
            self.stroke
                .live_ink
                .push(input_probe_sample(sequence, PointerPhase::Cancel))
                .expect("the bounded primary and retry lanes preserve the first 2C transitions");
        }
        let begin_sequence = u64::try_from(preserved).expect("probe capacity fits u64");
        self.stroke
            .live_ink
            .push(input_probe_sample(begin_sequence, PointerPhase::Begin))
            .expect("the final preserved transition fits the retry lane");
        let lost_sequence = begin_sequence.saturating_add(1);
        assert!(
            self.stroke
                .live_ink
                .push(input_probe_sample(lost_sequence, PointerPhase::End))
                .is_err(),
            "transition 2C+1 must latch a discontinuity"
        );
        for (offset, phase) in [(1, PointerPhase::Move), (2, PointerPhase::End)] {
            assert!(
                self.stroke
                    .live_ink
                    .push(input_probe_sample(lost_sequence + offset, phase))
                    .is_err(),
                "samples after a discontinuity stay quarantined until consumer acknowledgement"
            );
        }
        let elapsed_us = started.elapsed().as_micros();
        assert!(
            elapsed_us < 1_000_000,
            "bounded probe admission took over one second"
        );
        self.input_safety_probe_step = Some(1);
        println!(
            "native-canvas event=input-safety-probe-staged capacity={capacity} preserved={preserved} first_lost_sequence={lost_sequence} elapsed_us={elapsed_us} render_deferred_for_input_drain=true"
        );
        true
    }

    fn advance_input_safety_probe_after_drain(&mut self) {
        match self.input_safety_probe_step {
            Some(1) if self.stroke.input_discontinuities == 1 => {
                assert_eq!(self.stroke.last_discontinued_layer, Some(LIVE_LAYER));
                assert!(self.stroke.active.is_none());
                assert!(self.stroke.awaiting_clean_begin);
                self.stroke
                    .live_ink
                    .push_editor_command(
                        self.projection.current().revision,
                        EditorCommand::Layer(LayerCommand::SetActive(BACKGROUND_LAYER)),
                    )
                    .expect("input safety probe command lane has capacity");
                self.input_safety_probe_step = Some(2);
            }
            Some(2) => {
                assert_eq!(self.active_layer, BACKGROUND_LAYER);
                assert!(self.stroke.awaiting_clean_begin);
                let base = u64::try_from(self.stroke.live_ink.maximum_drain_len())
                    .expect("probe capacity fits u64")
                    .saturating_add(16);
                for (offset, phase) in [
                    (0, PointerPhase::Move),
                    (1, PointerPhase::End),
                    (2, PointerPhase::Begin),
                    (3, PointerPhase::Move),
                    (4, PointerPhase::End),
                ] {
                    self.stroke
                        .live_ink
                        .push(input_probe_sample(base + offset, phase))
                        .expect("consumer acknowledgement reopens the bounded admission lane");
                }
                self.input_safety_probe_step = Some(3);
            }
            Some(3)
                if self.stroke.closed_strokes == 1
                    && self.stroke.last_closed_layer == Some(BACKGROUND_LAYER) =>
            {
                let stats = self.stroke.live_ink.input_safety_stats();
                assert_eq!(stats.discontinuities_latched, 1);
                assert_eq!(stats.discontinuities_acknowledged, 1);
                assert_eq!(stats.quarantined_after_discontinuity, 2);
                assert_eq!(self.stroke.recovery_quarantined, 2);
                assert!(!self.stroke.awaiting_clean_begin);
                assert!(
                    self.latest_preview_generation
                        .values()
                        .all(|generation| *generation == self.stroke.next_generation - 1),
                    "preview retirement must use the recovered semantic generation, not a device-local token"
                );
                println!(
                    "native-canvas event=input-safety-probe-complete discontinuities={} acknowledged={} producer_quarantined={} consumer_quarantined={} active_cancelled=true cancelled_layer={} recovery_layer={} clean_begin_recovered=true materialized_closed_strokes=1",
                    stats.discontinuities_latched,
                    stats.discontinuities_acknowledged,
                    stats.quarantined_after_discontinuity,
                    self.stroke.recovery_quarantined,
                    LIVE_LAYER.0,
                    BACKGROUND_LAYER.0,
                );
                self.input_safety_probe_step = None;
            }
            Some(_) | None => {}
        }
    }

    #[allow(clippy::too_many_lines)]
    fn render(
        &mut self,
        width: u32,
        height: u32,
        scale: f64,
        geometry_epoch: u64,
    ) -> Option<RenderedCanvas> {
        if width == 0 || height == 0 {
            return None;
        }
        // Save As and activation construct the replacement while admission
        // remains closed. Queue Fit only after that transaction reopens it.
        if self.pending_initial_viewport.is_some() {
            let live_ink = self.stroke.live_ink.clone();
            self.enqueue_initial_commands(&live_ink);
        }
        self.view.ensure_initialized(
            width,
            height,
            scale,
            [self.canvas_spec.width_px, self.canvas_spec.height_px],
        );
        self.apply_materialized_tiles();

        if self.edit_probe_step == Some(2)
            && std::env::var("NAYATI_EDIT_PROBE").ok().as_deref() == Some("close-native-fill")
        {
            // Scratch-only boundary: keep admitted raw End for the close drain,
            // while allowing the real UI Save request to enter semantic state.
            self.apply_commands(width, height, scale);
            return self.scene.display_texture().map(|texture| RenderedCanvas {
                texture,
                history_timing: None,
                viewport: None,
                geometry_epoch,
            });
        }

        if std::env::var_os(CLOSE_RAW_QUEUE_PROBE_ENV).is_some() {
            if !self.close_raw_probe_staged {
                self.close_raw_probe_staged = true;
                let strokes = if std::env::var_os(ACTIVE_CLOSE_PROBE_ENV).is_some() {
                    1
                } else {
                    32
                };
                println!(
                    "native-canvas event=raw-input-staged-before-drain strokes={strokes} shutdown-drop-must-drain=true"
                );
            }
            return None;
        }

        // Native picker results are adopted after queued Cancel/focus loss and
        // this frame's samples, so a completed read cannot overtake cancellation.
        let history_timing = if self
            .artwork_job
            .as_ref()
            .is_some_and(|job| job.picker_token.is_some())
        {
            None
        } else {
            self.poll_artwork()
        };
        // Native samples already carry the renderer-published document
        // coordinates from their admission moment. Consume their End and put
        // its closed stroke in the writer FIFO before accepting same-frame UI
        // commands, especially Save.
        self.stroke.selected_layer_locked = self.stroke_layer_locked();
        self.synchronize_mask_target();
        self.stroke.selected_layer_alpha_locked = self
            .scene
            .tree()
            .raster(self.active_layer)
            .is_some_and(|layer| layer.alpha_locked)
            && self.stroke.selected_mask.is_none();
        self.stroke.picker_solo = self.projection.current().solo_node;
        let drained = self.stroke.drain(self.active_layer, &self.drawing);
        if drained.samples != 0 {
            self.initial_layout_fit = None;
        }
        self.execute_gpu_ops(drained.samples);
        let previous_cancel = self.projection.current().edit.can_cancel;
        self.stage_cancel_availability();
        if previous_cancel != self.projection.current().edit.can_cancel {
            self.async_publication_base_revision
                .get_or_insert(self.projection.current().revision);
            self.publish_current_projection();
        }
        if self.synchronize_workspace_failure() {
            return None;
        }
        // `drain` makes a non-blocking attempt before it consumes raw input.
        // Retry once after End so a newly available writer slot cannot let Save
        // overtake a retained closed stroke.
        self.stroke.flush_pending_materializations();
        let mut recent_usage_changed = false;
        for size in drained.started_brush_sizes.into_iter().flatten().rev() {
            recent_usage_changed |= self.projection.stage_used_brush_size(size);
        }
        for color in drained.started_brush_colors.into_iter().flatten().rev() {
            recent_usage_changed |= self.projection.stage_used_brush_color(color);
        }
        if drained.artwork_closed {
            self.publish_closed_stroke_dirty();
        } else if recent_usage_changed {
            self.async_publication_base_revision
                .get_or_insert(self.projection.current().revision);
            self.publish_current_projection();
        }
        self.apply_materialized_tiles();
        self.adopt_native_edit();
        self.flush_transform_preview();
        self.flush_color_adjustment();
        self.apply_commands(width, height, scale);
        self.correct_initial_layout_fit(width, height, scale);
        self.update_artwork_move_preview();
        self.update_picker_preview();
        self.poll_frame_previews();
        if self
            .artwork_job
            .as_ref()
            .is_some_and(|job| job.picker_token.is_some())
        {
            let _ = self.poll_artwork();
        }
        if self.synchronize_workspace_failure() {
            return None;
        }
        self.confirm_export();
        self.advance_mask_probe();
        self.advance_save_probe();
        self.flush_pending_save();
        // Advance only after startup's queued Fit and the previous probe
        // command have run, so the next command uses their resulting revision.
        self.advance_protocol_probe();
        self.advance_history_probe();
        self.advance_edit_probe();
        if let Some(mut probe) = self.animation_probe.take() {
            match probe.advance(self) {
                Ok(false) => self.animation_probe = Some(probe),
                Ok(true) => {}
                Err(error) => {
                    self.stroke
                        .live_ink
                        .publish_workspace_error(format!("Animation scratch probe: {error}"));
                    eprintln!("native-animation-probe failed={error}");
                }
            }
        }
        if self.advance_input_safety_probe_before_drain() {
            return None;
        }
        self.advance_input_safety_probe_after_drain();
        let navigator_viewport =
            navigator_viewport(self.view, width, height, scale, self.canvas_spec);
        if navigator_viewport != self.navigator_viewport {
            self.navigator_viewport = navigator_viewport;
            if let Some(viewport) = navigator_viewport {
                self.stroke.live_ink.publish_navigator_viewport(viewport);
            }
        }
        if self.scene.active_live_stroke().is_none()
            && self.synthetic_seed_enabled
            && !self.synthetic_seed_submitted
        {
            let mut synthetic = Vec::with_capacity(64);
            add_synthetic_seed(
                self.canvas_spec.width_px,
                self.canvas_spec.height_px,
                &mut synthetic,
            );
            let mut background = Vec::with_capacity(18);
            add_synthetic_background(&mut background);
            if let Err(error) =
                self.scene
                    .apply_dabs(&mut self.background_painter, BACKGROUND_LAYER, &background)
            {
                eprintln!("native-canvas event=synthetic-background-failed error={error:?}");
            }
            if let Err(error) =
                self.scene
                    .apply_dabs(&mut self.painter, self.active_layer, &synthetic)
            {
                eprintln!("native-canvas event=synthetic-ink-failed error={error:?}");
            }
            if std::env::var_os("NAYATI_SYNTHETIC_VIEW").is_some() {
                self.view.fit(
                    width,
                    height,
                    scale,
                    [self.canvas_spec.width_px, self.canvas_spec.height_px],
                );
                self.view.rotation_radians = 0.12;
                self.view.zoom *= 1.08;
            }
            self.synthetic_seed_submitted = true;
        }
        let viewport = ViewportTransform {
            revision: self.stroke.live_ink.canvas_viewport_snapshot().revision,
            window_origin_physical: Point { x: 0.0, y: 0.0 },
            physical_size: [width, height],
            dpi_scale: scale,
            pan: self.view.pan,
            zoom: self.view.zoom,
            rotation_radians: self.view.rotation_radians,
            mirrored_horizontal: self.view.mirrored_horizontal,
        };
        let (guide, closed) = self
            .stroke
            .edit_gesture
            .as_ref()
            .map_or((&[][..], false), crate::edit_gesture::EditGesture::preview);
        if let Some(transform) = &self.stroke.transform_projection {
            let points = crate::transform_gesture::guide(transform, 7.0 / self.view.zoom);
            #[allow(clippy::cast_possible_truncation)]
            // Overlay only; worker validates artwork bounds.
            let points: Vec<[i32; 2]> = points
                .iter()
                .map(|p| [p[0].round() as i32, p[1].round() as i32])
                .collect();
            self.scene.set_gesture_preview(&points, false);
        } else if self.drawing.tool == DrawingTool::MoveArtwork {
            self.scene.set_gesture_preview(&[], false);
        } else {
            self.scene.set_gesture_preview(guide, closed);
        }
        let composite_timing = Span::new(Stage::Composite);
        self.scene.set_workspace_background(
            self.stroke
                .live_ink
                .workspace_appearance()
                .background_colors(),
        );
        crate::performance::frame_mark(crate::performance::FrameMark::ViewportBegin);
        let mut rendered = self.scene.render_viewport(viewport);
        if matches!(rendered, Err(CompositeRenderError::SparseAtlasExhausted))
            && let Some((generation, token, _, _)) = self.gpu_live_generation
        {
            if !self.defer_live_preview(generation, token) {
                return None;
            }
            self.apply_materialized_tiles();
            rendered = self.scene.render_viewport(viewport);
        }
        crate::performance::frame_mark(crate::performance::FrameMark::ViewportEnd);
        let stats = match rendered {
            Ok(stats) => stats,
            // The writer wakes the renderer when a committed preview can be paged out.
            Err(CompositeRenderError::SparseAtlasExhausted)
                if !self.latest_preview_generation.is_empty() =>
            {
                return None;
            }
            Err(error) => {
                eprintln!("native-canvas event=viewport-render-failed error={error:?}");
                if error == CompositeRenderError::SparseAtlasExhausted {
                    self.stroke.live_ink.publish_workspace_error(
                        "Visible workspace tiles exceeded the GPU atlas capacity; drawing was stopped to prevent invisible edits"
                            .into(),
                    );
                    self.stroke.fail_closed("sparse-atlas-exhausted");
                }
                return None;
            }
        };
        drop(composite_timing);
        if self.scene.active_live_stroke().is_none() && self.tiled_pending.is_none() {
            for (sample, reply) in self.stroke.live_ink.take_panel_requests().into_values() {
                if !reply.is_closed() {
                    let _timing = Span::new(Stage::Navigator);
                    let _ = reply.try_send(self.scene.stage_panel(sample));
                }
            }
        }
        self.trace_mask_render(viewport);
        if stats.group_tiles_rebuilt > 0 && self.gpu_batch_logs_remaining > 0 {
            println!(
                "native-canvas event=composite-cache-update rebuilt={} resident={} viewport_passes={}",
                stats.group_tiles_rebuilt, stats.cache_entries, stats.display_passes,
            );
        }
        let texture = self
            .scene
            .display_texture()
            .expect("viewport render created the display texture");
        Some(RenderedCanvas {
            texture,
            history_timing,
            viewport: Some(viewport),
            geometry_epoch,
        })
    }

    fn apply_commands(&mut self, width: u32, height: u32, scale: f64) {
        self.synchronize_workspace_failure();
        self.stroke
            .live_ink
            .drain_editor_commands(&mut self.commands);
        let commands = std::mem::take(&mut self.commands);
        for command in commands {
            let envelope = match command {
                crate::live_ink::CanvasCommand::Ui(envelope) => envelope,
                crate::live_ink::CanvasCommand::Document(request) => {
                    self.command_origin = nyatidraw_api::HistoryOrigin::Assistant;
                    self.access_document(*request);
                    self.command_origin = nyatidraw_api::HistoryOrigin::Editor;
                    continue;
                }
                crate::live_ink::CanvasCommand::Assisted { epoch, envelope } => {
                    if epoch != self.stroke.live_ink.project_epoch()
                        || envelope.based_on != self.projection.current().revision
                    {
                        self.reject_command(
                            envelope.id,
                            CommandRejectReason::StaleProjection {
                                based_on: envelope.based_on,
                                current: self.projection.current().revision,
                            },
                        );
                        continue;
                    }
                    self.command_origin = nyatidraw_api::HistoryOrigin::Assistant;
                    self.apply_command(envelope, width, height, scale);
                    self.command_origin = nyatidraw_api::HistoryOrigin::Editor;
                    continue;
                }
                crate::live_ink::CanvasCommand::NativeViewport { id, command } => CommandEnvelope {
                    id,
                    based_on: self.projection.current().revision,
                    command: EditorCommand::Viewport(command),
                },
            };
            self.apply_command(envelope, width, height, scale);
        }
        // This one-frame compatibility is only for a Save queued just before
        // native stroke closure or async edit publication. Later commands must
        // observe the new semantic revision normally.
        self.async_publication_base_revision = None;
        if let Err(error) = self.tick_animation() {
            self.stroke
                .live_ink
                .publish_workspace_error(format!("Animation display failed: {error:?}"));
        }
    }

    fn apply_command(&mut self, envelope: CommandEnvelope, width: u32, height: u32, scale: f64) {
        let command_id = envelope.id;
        let explicit_view = matches!(
            &envelope.command,
            EditorCommand::Viewport(_) | EditorCommand::Dock(_)
        ) && self
            .initial_layout_fit
            .as_ref()
            .and_then(|initial| initial.command)
            != Some(command_id);
        let persist_dock = matches!(&envelope.command, EditorCommand::Dock(_));
        if self.synchronize_workspace_failure() {
            self.reject_command(command_id, CommandRejectReason::WorkspaceFailed);
            return;
        }
        let save_current_project = matches!(
            &envelope.command,
            EditorCommand::Project(ProjectCommand::Save)
        ) && envelope.based_on <= self.projection.current().revision;
        // Relative size intent can safely follow earlier size publications, but
        // must never be retargeted to a different brush after tool selection.
        let relative_size_for_current_tool = matches!(
            &envelope.command,
            EditorCommand::Tool(ToolCommand::AdjustSizeSteps { tool, .. })
                if *tool == self.drawing.tool
                    && DrawingConfig::painting_slot(*tool).is_some()
                    && envelope.based_on <= self.projection.current().revision
        );
        let playback_stop = matches!(
            &envelope.command,
            EditorCommand::Animation(nyatidraw_api::AnimationCommand::Stop)
        ) && envelope.based_on <= self.projection.current().revision;
        let revision_validation =
            if save_current_project || relative_size_for_current_tool || playback_stop {
                Ok(())
            } else {
                self.projection.validate_command_revision(envelope.based_on)
            };
        let result = revision_validation
            .and_then(|()| {
                self.projection
                    .current()
                    .revision
                    .checked_next()
                    .ok_or(CommandRejectReason::RevisionExhausted)
                    .map(|_| ())
            })
            .and_then(|()| self.apply_editor_command(envelope.command, width, height, scale));

        match result {
            Ok(artwork_changed) => {
                if explicit_view {
                    self.initial_layout_fit = None;
                }
                self.stage_animation();
                if artwork_changed {
                    self.awaiting_png = None;
                }
                let dirty = self.projection.current().dirty || artwork_changed;
                let publish = self.projection.publish_editor_state(
                    self.project_title.clone(),
                    dirty,
                    Some(self.active_layer),
                    &self.animation.state.edit_tree(
                        self.transform_tree
                            .as_ref()
                            .unwrap_or(&self.authoritative_tree),
                    ),
                    self.projection.current().dock.clone(),
                    self.view.projection(),
                );
                match publish {
                    Ok(_) => {
                        if persist_dock {
                            self.stroke
                                .live_ink
                                .persist_layout(&self.projection.current().dock);
                        }
                        let revision = self.projection.current().revision;
                        self.stroke.live_ink.publish_editor_event(
                            EditorEvent::CommandAccepted {
                                command: command_id,
                                revision,
                            },
                            Some(self.projection.current().clone()),
                        );
                        println!(
                            "native-canvas event=semantic-command-accepted command={} revision={}",
                            command_id.0, revision.0,
                        );
                    }
                    Err(error) => self.reject_command(command_id, projection_rejection(error)),
                }
            }
            Err(reason) => self.reject_command(command_id, reason),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn apply_editor_command(
        &mut self,
        command: EditorCommand,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Result<bool, CommandRejectReason> {
        if self.animation.playing.is_some()
            && !matches!(
                &command,
                EditorCommand::Animation(_)
                    | EditorCommand::Viewport(_)
                    | EditorCommand::Dock(_)
                    | EditorCommand::Project(ProjectCommand::Save)
            )
        {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        if self.animation.state.timeline.is_some()
            && matches!(
                &command,
                EditorCommand::Edit(EditCommand::CropPageToSelection)
            )
        {
            self.stroke.live_ink.publish_activation_notice(
                "Crop is unavailable for animation; resize the page to preserve every cel.".into(),
            );
            return Err(CommandRejectReason::UnsupportedCommand);
        }
        if self
            .stroke
            .picker
            .gesture
            .as_ref()
            .is_some_and(|gesture| gesture.released)
            && !matches!(
                command,
                EditorCommand::Tool(ToolCommand::CancelGesture)
                    | EditorCommand::Dock(_)
                    | EditorCommand::Viewport(_)
                    | EditorCommand::Project(ProjectCommand::Save)
            )
        {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        if self.color_adjustment_active() {
            match &command {
                EditorCommand::Tool(ToolCommand::CancelGesture) => {
                    return self
                        .enqueue_color_adjustment(nyatidraw_api::ColorAdjustmentCommand::Cancel);
                }
                EditorCommand::Tool(tool_command)
                    if transform_runtime::selected_tool(&self.drawing, None, *tool_command)
                        .is_some()
                        || matches!(tool_command, ToolCommand::ApplyBrushPreset(_)) =>
                {
                    return self.cancel_color_for_tool(*tool_command);
                }
                EditorCommand::Edit(EditCommand::ColorAdjustment(_))
                | EditorCommand::Viewport(_)
                | EditorCommand::Dock(_) => {}
                _ => {
                    self.stroke.live_ink.publish_activation_notice(
                        "색 보정을 확정하거나 취소한 뒤 작업하세요.".into(),
                    );
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
            }
        }
        if self.transform_active() {
            if matches!(command, EditorCommand::Tool(ToolCommand::CancelGesture)) {
                return self.enqueue_free_transform(nyatidraw_api::TransformCommand::Cancel);
            }
            if let EditorCommand::Tool(tool_command) = command
                && let Some(tool) = transform_runtime::selected_tool(
                    &self.drawing,
                    self.stroke.pending_tool,
                    tool_command,
                )
            {
                self.switch_transform_tool(tool);
                return Ok(false);
            }
            if !matches!(
                command,
                EditorCommand::Edit(EditCommand::FreeTransform(_))
                    | EditorCommand::Viewport(_)
                    | EditorCommand::Dock(_)
            ) {
                self.stroke
                    .live_ink
                    .publish_activation_notice("변형을 확정하거나 취소한 뒤 작업하세요.".into());
                return Err(CommandRejectReason::CommandQueueBusy);
            }
        }
        if self.artwork_job.is_some()
            && matches!(command, EditorCommand::Layer(_) | EditorCommand::History(_))
        {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        match command {
            EditorCommand::Mask(command) => self.enqueue_mask(command),
            EditorCommand::Animation(command) => self.apply_animation_command(command),
            EditorCommand::Edit(command) => self.enqueue_edit(command),
            EditorCommand::Viewport(command) => {
                let previous = self.view;
                match command {
                    ViewportCommand::FitDocument => self.view.fit(
                        width,
                        height,
                        scale,
                        [self.canvas_spec.width_px, self.canvas_spec.height_px],
                    ),
                    ViewportCommand::ActualPixels => self.view.actual_pixels(
                        width,
                        height,
                        scale,
                        [self.canvas_spec.width_px, self.canvas_spec.height_px],
                    ),
                    ViewportCommand::PanBy {
                        logical_x,
                        logical_y,
                    } => {
                        self.view.ensure_initialized(
                            width,
                            height,
                            scale,
                            [self.canvas_spec.width_px, self.canvas_spec.height_px],
                        );
                        self.view.pan.x += f64::from(logical_x);
                        self.view.pan.y += f64::from(logical_y);
                    }
                    ViewportCommand::CenterPageAt {
                        page_x_10k,
                        page_y_10k,
                    } => {
                        if !(0..=10_000).contains(&page_x_10k)
                            || !(0..=10_000).contains(&page_y_10k)
                        {
                            return Err(CommandRejectReason::InvalidViewport);
                        }
                        self.view.ensure_initialized(
                            width,
                            height,
                            scale,
                            [self.canvas_spec.width_px, self.canvas_spec.height_px],
                        );
                        let document = Point {
                            x: f64::from(self.canvas_spec.width_px) * f64::from(page_x_10k)
                                / 10_000.0,
                            y: f64::from(self.canvas_spec.height_px) * f64::from(page_y_10k)
                                / 10_000.0,
                        };
                        let logical_center = Point {
                            x: f64::from(width) / scale * 0.5,
                            y: f64::from(height) / scale * 0.5,
                        };
                        if let Some(view) = self
                            .view
                            .mapping()
                            .with_document_at(document, logical_center)
                        {
                            self.view.pan = view.pan;
                        }
                    }
                    ViewportCommand::ZoomSteps(steps) => {
                        self.view.ensure_initialized(
                            width,
                            height,
                            scale,
                            [self.canvas_spec.width_px, self.canvas_spec.height_px],
                        );
                        self.view.zoom_at(
                            Point {
                                x: f64::from(width) / scale * 0.5,
                                y: f64::from(height) / scale * 0.5,
                            },
                            steps,
                        );
                    }
                    ViewportCommand::ZoomAt {
                        steps,
                        logical_x,
                        logical_y,
                    } => {
                        self.view.ensure_initialized(
                            width,
                            height,
                            scale,
                            [self.canvas_spec.width_px, self.canvas_spec.height_px],
                        );
                        self.view.zoom_at(
                            Point {
                                x: f64::from(logical_x),
                                y: f64::from(logical_y),
                            },
                            steps,
                        );
                    }
                    ViewportCommand::ZoomByAt {
                        factor_ppm,
                        logical_x,
                        logical_y,
                    } => {
                        if factor_ppm == 0 {
                            return Err(CommandRejectReason::InvalidViewport);
                        }
                        self.view.ensure_initialized(
                            width,
                            height,
                            scale,
                            [self.canvas_spec.width_px, self.canvas_spec.height_px],
                        );
                        self.view.zoom_by_at(
                            Point {
                                x: f64::from(logical_x),
                                y: f64::from(logical_y),
                            },
                            f64::from(factor_ppm) / 1_000_000.0,
                        );
                    }
                    ViewportCommand::RotateQuarterSteps(_)
                    | ViewportCommand::SetRotationMillidegrees(_)
                    | ViewportCommand::ResetRotation
                    | ViewportCommand::ToggleMirrorHorizontal => {
                        self.view.ensure_initialized(
                            width,
                            height,
                            scale,
                            [self.canvas_spec.width_px, self.canvas_spec.height_px],
                        );
                        let rotation = match command {
                            ViewportCommand::RotateQuarterSteps(steps) => {
                                (self.view.rotation_radians
                                    + f64::from(steps) * std::f64::consts::FRAC_PI_4)
                                    .rem_euclid(std::f64::consts::TAU)
                            }
                            ViewportCommand::ResetRotation => 0.0,
                            ViewportCommand::SetRotationMillidegrees(angle) => {
                                f64::from(angle.rem_euclid(360_000)).to_radians() / 1_000.0
                            }
                            _ => self.view.rotation_radians,
                        };
                        let mirrored = self.view.mirrored_horizontal
                            ^ matches!(command, ViewportCommand::ToggleMirrorHorizontal);
                        self.view.change_at(
                            Point {
                                x: f64::from(width) / scale * 0.5,
                                y: f64::from(height) / scale * 0.5,
                            },
                            self.view.zoom,
                            rotation,
                            mirrored,
                        );
                    }
                }
                let candidate = ViewportTransform {
                    revision: 0,
                    window_origin_physical: Point { x: 0.0, y: 0.0 },
                    physical_size: [width, height],
                    dpi_scale: scale,
                    pan: self.view.pan,
                    zoom: self.view.zoom,
                    rotation_radians: self.view.rotation_radians,
                    mirrored_horizontal: self.view.mirrored_horizontal,
                };
                if candidate.validate().is_err() {
                    self.view = previous;
                    return Err(CommandRejectReason::InvalidViewport);
                }
                Ok(false)
            }
            EditorCommand::Layer(LayerCommand::SetActive(layer)) => {
                if self.stroke.edit_gesture.is_some() || self.artwork_job.is_some() {
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
                if self
                    .animation
                    .state
                    .edit_tree(&self.authoritative_tree)
                    .ancestors(nyatidraw_api::LayerTreeNodeId::Raster(layer))
                    .is_none()
                {
                    return Err(CommandRejectReason::UnknownLayer);
                }
                self.select_raster(layer);
                Ok(false)
            }
            EditorCommand::Layer(LayerCommand::ToggleSolo(node)) => {
                if self
                    .animation
                    .state
                    .edit_tree(&self.authoritative_tree)
                    .ancestors(node)
                    .is_none()
                {
                    return Err(CommandRejectReason::UnknownLayer);
                }
                let next = (self.projection.current().solo_node != Some(node)).then_some(node);
                self.scene
                    .set_solo(next)
                    .map_err(|_| CommandRejectReason::UnknownLayer)?;
                self.projection.stage_solo(next);
                Ok(false)
            }
            EditorCommand::Layer(command) => {
                self.ensure_artwork_command_idle()?;
                if !self.stroke.live_ink.try_pause_for_edit() {
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
                let result = self.apply_layer_command(command);
                if self.artwork_job.is_none() {
                    self.stroke.live_ink.resume_after_edit();
                }
                result
            }
            EditorCommand::Dock(command) => {
                let mut dock = self.projection.current().dock.clone();
                match command {
                    DockCommand::Replace(next) => dock = next,
                    DockCommand::ActivatePanel(panel) => {
                        dock.activate_panel(panel);
                    }
                    DockCommand::MovePanel {
                        panel,
                        target,
                        position,
                    } => dock
                        .dock_panel(panel, target, position)
                        .map_err(|_| CommandRejectReason::InvalidLayout)?,
                    DockCommand::MoveToolbarToTop { panel, before } => dock
                        .dock_toolbar_top(panel, before)
                        .map_err(|_| CommandRejectReason::InvalidLayout)?,
                    DockCommand::ResetToSafeDefault => dock = DockTree::safe_default(),
                }
                self.projection.stage_dock(dock);
                Ok(false)
            }
            EditorCommand::Project(ProjectCommand::Save) => {
                if self.project_export_path.is_none() {
                    self.pending_save = Some(RequestedSave::Recovery);
                    return Ok(false);
                }
                let generation = self
                    .stroke
                    .materializer
                    .reserve_export()
                    .map_err(|()| CommandRejectReason::CommandQueueBusy)?;
                // One latest-only semantic request waits for the current
                // stroke and retained closed work. Raw input never blocks.
                self.pending_save = Some(RequestedSave::Png(generation));
                println!(
                    "native-canvas event=project-save-requested export_generation={generation} waiting_for_stroke={} bounded_pending=1",
                    self.stroke.active.is_some(),
                );
                Ok(false)
            }
            EditorCommand::Project(ProjectCommand::CopyPng) => self.enqueue_page_clipboard(),
            EditorCommand::Project(ProjectCommand::ExportScaledPng {
                path,
                size,
                project_epoch,
            }) => {
                self.ensure_pixel_state_idle()?;
                if project_epoch != self.stroke.live_ink.project_epoch()
                    || size[0] == 0
                    || size[1] == 0
                    || size[0] > self.canvas_spec.width_px
                    || size[1] > self.canvas_spec.height_px
                {
                    self.stroke.live_ink.publish_activation_notice(
                        "그림 또는 출력 크기가 바뀌었습니다. 다시 내보내주세요.".into(),
                    );
                    return Err(CommandRejectReason::UnsupportedCommand);
                }
                let result = self
                    .stroke
                    .materializer
                    .scaled_export
                    .reserve(path, size)
                    .and_then(|request| {
                        self.stroke
                            .materializer
                            .sender
                            .as_ref()
                            .ok_or_else(|| "그림 저장기가 종료되었습니다.".to_owned())?
                            .try_send(WorkerRequest::ExportReducedPng(request))
                            .map_err(|_| "자동 저장을 마친 뒤 다시 내보내주세요.".to_owned())
                    });
                if let Err(error) = result {
                    self.stroke.live_ink.publish_activation_notice(error);
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
                Ok(false)
            }
            EditorCommand::Project(ProjectCommand::ExportSpriteSheet {
                directory,
                columns,
                project_epoch,
            }) => {
                self.ensure_pixel_state_idle()?;
                if project_epoch != self.stroke.live_ink.project_epoch()
                    || self.animation.state.timeline.is_none()
                {
                    self.stroke.live_ink.publish_activation_notice(
                        "애니메이션 그림이 바뀌었습니다. 다시 내보내주세요.".into(),
                    );
                    return Err(CommandRejectReason::UnsupportedCommand);
                }
                let result = self
                    .stroke
                    .materializer
                    .sprite_export
                    .reserve(directory, columns)
                    .and_then(|request| {
                        self.stroke
                            .materializer
                            .sender
                            .as_ref()
                            .ok_or_else(|| "그림 저장기가 종료되었습니다.".to_owned())?
                            .try_send(WorkerRequest::ExportSpriteSheet(request))
                            .map_err(|_| "자동 저장을 마친 뒤 다시 내보내주세요.".to_owned())
                    });
                if let Err(error) = result {
                    self.stroke.live_ink.publish_activation_notice(error);
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
                Ok(false)
            }
            EditorCommand::Tool(ToolCommand::CancelGesture) => {
                if self.stroke.cancel_native_gesture() {
                    self.execute_gpu_ops(0);
                    self.stage_cancel_availability();
                    return Ok(false);
                }
                if self.selection.is_some() {
                    return self.enqueue_edit(EditCommand::ClearSelection);
                }
                Ok(false)
            }
            EditorCommand::Tool(command) => {
                let previous_drawing = self.drawing;
                // A pending eyedropper result must not overwrite a newer color
                // command. Serialize color mutations with the artwork worker.
                if (self.artwork_job.is_some() || self.stroke.live_ink.temporary_pick_pending())
                    && matches!(
                        command,
                        ToolCommand::SetColor(_)
                            | ToolCommand::SetBackgroundColor(_)
                            | ToolCommand::SwapColors
                    )
                {
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
                if self.scene.active_live_stroke().is_some()
                    || self.stroke.edit_gesture.is_some()
                    || !self.stroke.live_ink.try_pause_for_edit()
                {
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
                let result = (|| {
                    match command {
                        ToolCommand::ApplyBrushPreset(value) => {
                            if !value.valid() {
                                return Err(CommandRejectReason::UnsupportedCommand);
                            }
                            self.drawing.apply_brush_preset(value);
                            self.stroke.live_ink.set_navigation_tool(false);
                        }
                        ToolCommand::SaveBrushPreset(_)
                        | ToolCommand::UpdateBrushPreset(_)
                        | ToolCommand::RenameBrushPreset(_, _)
                        | ToolCommand::DeleteBrushPreset(_) => {
                            if !self.brush_presets.writable {
                                return Err(CommandRejectReason::UnsupportedCommand);
                            }
                            if let Err(error) = nyatidraw_api::edit_brush_presets(
                                &mut self.brush_presets.entries,
                                command,
                                self.drawing.brush_preset_values(),
                            ) {
                                self.stroke.live_ink.publish_activation_notice(error.into());
                                return Err(CommandRejectReason::UnsupportedCommand);
                            }
                            if let Some(path) = &self.brush_presets.path
                                && self.stroke.materializer.tool_state.submit_presets(
                                    path.clone(),
                                    nyatidraw_api::encode_brush_presets(
                                        &self.brush_presets.entries,
                                    ),
                                )
                                && let Some(sender) = &self.stroke.materializer.sender
                            {
                                let _ = sender.try_send(WorkerRequest::FlushToolState);
                            }
                        }
                        ToolCommand::Select(_)
                        | ToolCommand::SelectSmudge
                        | ToolCommand::SelectPencilTemplate(_)
                        | ToolCommand::Cycle { .. } => {
                            let tool =
                                transform_runtime::selected_tool(&self.drawing, None, command)
                                    .expect("tool selection command");
                            tool.apply(&mut self.drawing);
                            self.stroke
                                .live_ink
                                .set_navigation_tool(self.drawing.tool == DrawingTool::Move);
                        }
                        ToolCommand::SetSizeTenths(size)
                            if (1..=self.drawing.tool.max_size_tenths()).contains(&size) =>
                        {
                            self.drawing.size_tenths = size;
                        }
                        ToolCommand::AdjustSizeSteps { tool, steps }
                            if tool == self.drawing.tool
                                && DrawingConfig::painting_slot(tool).is_some() =>
                        {
                            self.drawing.size_tenths =
                                tool.adjust_size_steps(self.drawing.size_tenths, steps);
                        }
                        ToolCommand::SetOpacityU16(opacity) if opacity > 0 => {
                            self.drawing.opacity_u16 = opacity;
                        }
                        ToolCommand::SetSizePressure(enabled) => {
                            self.drawing.brush_settings.size_pressure = enabled;
                        }
                        ToolCommand::SetOpacityPressure(enabled) => {
                            self.drawing.brush_settings.opacity_pressure = enabled;
                        }
                        ToolCommand::SetSizeMinimumU16(minimum) => {
                            self.drawing.brush_settings.size_minimum_u16 = minimum;
                        }
                        ToolCommand::SetOpacityMinimumU16(minimum) => {
                            self.drawing.brush_settings.opacity_minimum_u16 = minimum;
                        }
                        ToolCommand::SetHardnessU16(hardness) => {
                            self.drawing.brush_settings.hardness_u16 = hardness;
                        }
                        ToolCommand::SetBrushBlendMode(mode) => {
                            if !self
                                .drawing
                                .brush_settings
                                .mode
                                .supports_blend(self.drawing.tool)
                                || self.stroke.selected_mask.is_some()
                            {
                                return Err(CommandRejectReason::UnsupportedCommand);
                            }
                            self.drawing.brush_settings.blend_mode = mode;
                        }
                        ToolCommand::SetSmoothing(strength) => {
                            self.drawing.brush_settings.smoothing = strength.min(100);
                        }
                        ToolCommand::SetColor(color) if color[3] > 0 => self.drawing.color = color,
                        ToolCommand::SetBackgroundColor(color) if color[3] > 0 => {
                            self.drawing.background_color = color;
                        }
                        ToolCommand::SwapColors => {
                            std::mem::swap(
                                &mut self.drawing.color,
                                &mut self.drawing.background_color,
                            );
                        }
                        ToolCommand::SetEditSource(source) => {
                            self.drawing.edit_settings.source = source;
                        }
                        ToolCommand::SetEditTolerance(tolerance) => {
                            self.drawing.edit_settings.tolerance = tolerance;
                        }
                        ToolCommand::SetFillSource(source) => {
                            self.drawing.edit_settings.fill_source = source;
                        }
                        ToolCommand::SetFillTolerance(tolerance) => {
                            self.drawing.edit_settings.fill_tolerance = tolerance;
                        }
                        ToolCommand::SetFillSettings(settings) => {
                            if settings.gap_close_px > 8 || settings.expand_px > 64 {
                                return Err(CommandRejectReason::UnsupportedCommand);
                            }
                            self.drawing.edit_settings.fill = settings;
                        }
                        ToolCommand::SetFillGapClose(radius) => {
                            if radius > 8 {
                                return Err(CommandRejectReason::UnsupportedCommand);
                            }
                            self.drawing.edit_settings.fill.gap_close_px = radius;
                        }
                        ToolCommand::SetFillExpansion(radius) => {
                            if radius > 64 {
                                return Err(CommandRejectReason::UnsupportedCommand);
                            }
                            self.drawing.edit_settings.fill.expand_px = radius;
                        }
                        ToolCommand::SetFillAntialias(enabled) => {
                            self.drawing.edit_settings.fill.antialias = enabled;
                        }
                        ToolCommand::SetSelectionMode(mode) => {
                            self.drawing.edit_settings.selection_mode = mode;
                        }
                        ToolCommand::SetGradientMode(mode) => {
                            self.drawing.edit_settings.gradient_mode = mode;
                        }
                        ToolCommand::CancelGesture
                        | ToolCommand::SetSizeTenths(_)
                        | ToolCommand::AdjustSizeSteps { .. }
                        | ToolCommand::SetOpacityU16(_)
                        | ToolCommand::SetColor(_)
                        | ToolCommand::SetBackgroundColor(_) => {
                            return Err(CommandRejectReason::UnsupportedCommand);
                        }
                    }
                    self.drawing.remember_current();
                    self.drawing.stage_projection(&mut self.projection);
                    self.projection.stage_brush_presets(
                        &self.brush_presets.entries,
                        self.brush_presets.writable,
                    );
                    if self.drawing != previous_drawing {
                        self.stroke.materializer.persist_tool_state(&self.drawing);
                    }
                    Ok(false)
                })();
                if self.artwork_job.is_none() {
                    self.stroke.live_ink.resume_after_edit();
                }
                result
            }
            EditorCommand::History(command) => {
                self.ensure_artwork_command_idle()?;
                if !self.stroke.live_ink.try_pause_for_edit() {
                    return Err(CommandRejectReason::CommandQueueBusy);
                }
                let (reply, received) = sync_channel(1);
                self.enqueue_artwork(
                    WorkerRequest::MoveHistory { command, reply },
                    received,
                    None,
                )
            }
        }
    }

    fn select_raster(&mut self, layer: LayerId) {
        self.active_layer = layer;
        self.projection
            .stage_raster_target(Some(nyatidraw_api::RasterEditTarget::Image(layer)));
        self.stroke.materializer.persist_active_layer(layer);
        self.stroke.live_ink.set_admission_layer(layer);
    }

    #[allow(clippy::too_many_lines)]
    fn apply_layer_command(&mut self, command: LayerCommand) -> Result<bool, CommandRejectReason> {
        let editable = self.animation.state.edit_tree(&self.authoritative_tree);
        let prepared = nyatidraw_editor::layer_edit::prepare_layer_edit(
            &editable,
            self.active_layer,
            self.next_layer_node_id,
            command,
        )?;
        self.commit_layer_edit(prepared, None)
    }

    fn commit_layer_edit(
        &mut self,
        prepared: nyatidraw_editor::layer_edit::PreparedLayerEdit,
        replacement: Option<TileSnapshot>,
    ) -> Result<bool, CommandRejectReason> {
        let tree = nyatidraw_editor::animation::merge_active_edit_tree(
            &self.authoritative_tree,
            self.animation.state.timeline.as_ref(),
            self.animation.state.editing_frame,
            &prepared.tree,
        )
        .map_err(|_| CommandRejectReason::InvalidLayerMove)?;
        let active = prepared.active;
        let pixel_change = prepared.pixels;
        if tree == self.authoritative_tree && pixel_change.is_none() && replacement.is_none() {
            return Ok(false);
        }
        self.scene
            .validate_tree_replacement(
                &self
                    .animation
                    .render_tree(&tree)
                    .map_err(|_| CommandRejectReason::UnknownLayer)?,
            )
            .map_err(|_| CommandRejectReason::WorkspaceFailed)?;
        let (reply, received) = sync_channel(1);
        self.enqueue_artwork(
            WorkerRequest::CommitLayerTree {
                tree,
                pixel_change,
                replacement,
                reply,
            },
            received,
            Some(active),
        )
    }

    fn enqueue_page_clipboard(&mut self) -> Result<bool, CommandRejectReason> {
        if let Err(error) = self.ensure_pixel_state_idle() {
            self.stroke.live_ink.publish_activation_notice(
                "현재 획과 자동 저장을 마친 뒤 PNG 복사를 다시 눌러주세요.".into(),
            );
            return Err(error);
        }
        if !self.stroke.live_ink.try_pause_for_edit() {
            self.stroke
                .live_ink
                .publish_activation_notice("현재 획을 마친 뒤 PNG 복사를 다시 눌러주세요.".into());
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        let result = self.stroke.materializer.clipboard.start(
            &self.committed_tiles,
            self.animation.state.edit_tree(&self.authoritative_tree),
            self.canvas_spec,
            self.stroke.live_ink.clone(),
        );
        self.stroke.live_ink.resume_after_edit();
        if let Err(error) = result {
            self.stroke.live_ink.publish_activation_notice(error);
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        Ok(false)
    }

    fn ensure_artwork_command_idle(&mut self) -> Result<(), CommandRejectReason> {
        if matches!(
            self.stroke.live_ink.export_status_snapshot(),
            ExportStatus::Queued { .. } | ExportStatus::Running { .. }
        ) {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        self.ensure_pixel_state_idle()
    }

    fn ensure_pixel_state_idle(&mut self) -> Result<(), CommandRejectReason> {
        if self.artwork_job.is_some()
            || self.stroke.edit_gesture.is_some()
            || self.scene.active_live_stroke().is_some()
            || self.stroke.active.is_some()
            || !self.stroke.pending_materializations.is_empty()
            || self.stroke.materializer.pending.load(Ordering::Acquire) != 0
        {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        let based_on = self.projection.current().revision;
        self.apply_materialized_tiles();
        if self.projection.current().revision != based_on {
            return Err(CommandRejectReason::StaleProjection {
                based_on,
                current: self.projection.current().revision,
            });
        }
        Ok(())
    }

    fn install_history_move(&mut self, moved: HistoryMove) -> Result<(), CommandRejectReason> {
        if moved.tiles.is_some() {
            self.awaiting_png = None;
        }
        let result = self.install_history_move_inner(moved);
        if let Err(error) = result {
            self.stroke.live_ink.publish_workspace_error(format!(
                "Artwork was saved but the canvas could not adopt its history state: {error:?}; reopen the project before drawing"
            ));
        }
        result
    }

    #[allow(
        clippy::too_many_lines,
        reason = "Adopt the authoritative tree and both pixel planes before releasing input"
    )]
    fn install_history_move_inner(
        &mut self,
        moved: HistoryMove,
    ) -> Result<(), CommandRejectReason> {
        let _timing = Span::new(Stage::HistoryAdoption);
        self.projection.stage_history(moved.history);
        let Some(snapshot) = moved.tiles else {
            return Ok(());
        };
        let clear_selection = moved.tree.is_some() || moved.canvas.is_some();
        if let Some(tree) = &moved.tree {
            self.animation
                .state
                .reconcile_layers(tree)
                .map_err(|_| CommandRejectReason::UnknownLayer)?;
        }
        let tree = moved
            .tree
            .unwrap_or_else(|| self.authoritative_tree.clone());
        let render_tree = self
            .animation
            .render_tree(&tree)
            .map_err(|_| CommandRejectReason::UnknownLayer)?;
        // Only reuse closed pixels while their disposable surfaces survive.
        // Tree/page changes keep the conservative full upload path, including
        // restored layers and artwork that becomes visible after page growth.
        let rebuild_surfaces = render_tree != *self.scene.tree()
            || moved.canvas.is_some_and(|canvas| {
                [canvas.width_px, canvas.height_px] != self.scene.document_size()
            });
        if let Some(canvas) = moved.canvas {
            let size = [canvas.width_px, canvas.height_px];
            if size != self.scene.document_size() {
                self.scene
                    .replace_document(size, render_tree)
                    .map_err(|_| CommandRejectReason::WorkspaceFailed)?;
            } else if rebuild_surfaces {
                self.scene
                    .replace_tree(render_tree)
                    .map_err(|_| CommandRejectReason::WorkspaceFailed)?;
            }
            self.canvas_spec = canvas;
            let mut current = self.projection.current().clone();
            current.canvas = canvas;
            self.projection.install_authoritative(current);
        } else if rebuild_surfaces {
            self.scene
                .replace_tree(render_tree)
                .map_err(|_| CommandRejectReason::WorkspaceFailed)?;
        }
        self.authoritative_tree = tree;
        self.animation.refresh_onion = self.animation.onion_skin;
        if clear_selection {
            self.clear_history_selection();
        }
        self.active_layer = valid_active_layer(self.scene.tree(), self.active_layer);
        self.stroke.live_ink.set_admission_layer(self.active_layer);
        self.next_layer_node_id = self.next_layer_node_id.max(
            next_layer_node_id(&self.authoritative_tree)
                .map_err(|_| CommandRejectReason::RevisionExhausted)?,
        );
        if self
            .projection
            .current()
            .solo_node
            .is_some_and(|node| self.scene.tree().ancestors(node).is_none())
        {
            self.projection.stage_solo(None);
        }
        self.adopt_mask_snapshot(&snapshot)?;
        self.projection
            .stage_raster_target(Some(nyatidraw_editor::masks::valid_raster_target(
                &self.authoritative_tree,
                self.active_layer,
                self.projection.current().raster_target,
            )));
        let adoption = SnapshotAdoption::new(&mut self.committed_tiles, &snapshot);
        let retained = if rebuild_surfaces {
            0
        } else {
            adoption
                .tiles
                .iter()
                .filter(|(_, changed)| !changed)
                .count()
        };
        let mut uploaded = 0;
        for key in adoption.upload_keys(rebuild_surfaces) {
            if self
                .scene
                .tree()
                .ancestors(nyatidraw_api::LayerTreeNodeId::Raster(key.layer))
                .is_none()
            {
                continue;
            }
            self.scene
                .upload_snapshot_tile(key, snapshot.get(key))
                .map_err(|_| CommandRejectReason::WorkspaceFailed)?;
            uploaded += 1;
        }
        if crate::performance::start().is_some() {
            println!(
                "performance-history-upload rebuilt_surfaces={rebuild_surfaces} retained={retained} uploaded={uploaded}"
            );
        }
        adoption.apply();
        self.latest_preview_generation.clear();
        if self.artwork_job.is_none() && self.animation.playing.is_none() {
            self.stroke.live_ink.resume_after_edit();
        }
        Ok(())
    }

    fn clear_history_selection(&mut self) {
        self.selection = None;
        self.stroke.selection = None;
        self.selection_gpu = None;
        self.painter.set_selection_mask(None);
        self.alpha_painter.set_selection_mask(None);
        self.eraser.set_selection_mask(None);
        self.scene.set_selection_overlay(None);
        self.projection
            .stage_edit(nyatidraw_api::EditProjection::default());
    }

    fn enqueue_edit(
        &mut self,
        command: nyatidraw_api::EditCommand,
    ) -> Result<bool, CommandRejectReason> {
        let target = nyatidraw_editor::masks::valid_raster_target(
            &self.authoritative_tree,
            self.active_layer,
            self.projection.current().raster_target,
        );
        if let Some(mask_command) = nyatidraw_editor::masks::mask_edit_command(&command, target) {
            return self.enqueue_mask(mask_command);
        }
        self.guard_mask_edit(&command)?;
        if let EditCommand::ColorAdjustment(command) = command {
            return self.enqueue_color_adjustment(command);
        }
        if let EditCommand::FreeTransform(command) = command {
            return self.enqueue_free_transform(command);
        }
        if command == EditCommand::PasteSelection {
            return self.enqueue_free_transform(nyatidraw_api::TransformCommand::Paste);
        }
        if self.stroke.transform_projection.is_some() {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        self.ensure_artwork_command_idle()?;
        if let EditCommand::ResizePage { size } = &command {
            self.scene
                .validate_document_replacement(*size, self.scene.tree())
                .map_err(|_| CommandRejectReason::WorkspaceFailed)?;
        }
        if !self.stroke.live_ink.try_pause_for_edit() {
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        let (reply, received) = sync_channel(1);
        let request = WorkerRequest::Edit {
            command,
            target: self.active_layer,
            reply,
        };
        self.enqueue_artwork(request, received, None)
    }

    fn enqueue_artwork(
        &mut self,
        request: WorkerRequest,
        received: Receiver<Result<ArtworkOutcome, EditFailure>>,
        active_layer: Option<LayerId>,
    ) -> Result<bool, CommandRejectReason> {
        let kind = match &request {
            WorkerRequest::Edit { .. } | WorkerRequest::PaintPath { .. } => "edit",
            WorkerRequest::ColorAdjustment { .. } => "adjustment",
            WorkerRequest::TransformPose { .. } => "transform-pose",
            WorkerRequest::MoveHistory { .. } => "history",
            WorkerRequest::Animation { .. } => "animation",
            WorkerRequest::CommitLayerTree { .. } => "layer",
            WorkerRequest::Mask { .. } => "mask",
            _ => unreachable!("only artwork requests use the artwork job"),
        };
        let temporary_picker = match &request {
            WorkerRequest::Edit {
                command: EditCommand::PickDisplayColor { input_sequence, .. },
                ..
            } => Some(*input_sequence),
            _ => None,
        };
        let transform = match &request {
            WorkerRequest::Edit {
                command: EditCommand::FreeTransform(command),
                ..
            } => Some(command.clone()),
            WorkerRequest::TransformPose { transform, .. } => {
                Some(nyatidraw_api::TransformCommand::Preview(*transform))
            }
            _ => None,
        };
        let move_offset = match &request {
            WorkerRequest::Edit {
                command: EditCommand::MoveArtwork { offset },
                ..
            } => Some(*offset),
            _ => None,
        };
        let color_adjustment = match &request {
            WorkerRequest::ColorAdjustment { command, .. } => Some(command.clone()),
            _ => None,
        };
        if let Err(error) = self.discard_onion_display() {
            self.stroke.live_ink.resume_after_edit();
            return Err(error);
        }
        let request = if self.command_origin == nyatidraw_api::HistoryOrigin::Assistant {
            WorkerRequest::Assisted(Box::new(request))
        } else {
            request
        };
        let queued = self
            .stroke
            .materializer
            .sender
            .as_ref()
            .is_some_and(|sender| sender.try_send(request).is_ok());
        if !queued {
            if !self.color_adjustment_active() {
                self.stroke.live_ink.resume_after_edit();
            }
            return Err(CommandRejectReason::CommandQueueBusy);
        }
        self.artwork_job = Some(ArtworkJob {
            move_offset,
            color_adjustment: color_adjustment.clone(),
            transform: transform.clone(),
            temporary_picker,
            picker_token: None,
            transform_cpu_fallback: false,
            received,
            active_layer,
            history_timing: (kind == "history").then(HistoryTiming::queued).flatten(),
        });
        let mut edit = self.projection.current().edit.clone();
        edit.busy = true;
        edit.can_cancel = matches!(
            color_adjustment,
            Some(
                nyatidraw_api::ColorAdjustmentCommand::Begin
                    | nyatidraw_api::ColorAdjustmentCommand::BeginLayer(_)
                    | nyatidraw_api::ColorAdjustmentCommand::Preview(_)
            )
        ) || matches!(
            transform,
            Some(
                nyatidraw_api::TransformCommand::Begin
                    | nyatidraw_api::TransformCommand::BeginGroup(_)
                    | nyatidraw_api::TransformCommand::Paste
                    | nyatidraw_api::TransformCommand::ImportRaster(_)
                    | nyatidraw_api::TransformCommand::Preview(_)
            )
        );
        edit.error = None;
        self.projection.stage_edit(edit);
        if !matches!(kind, "transform-pose" | "adjustment") {
            println!(
                "native-canvas event=artwork-queued kind={kind} pending=1 response_capacity=1 wait=nonblocking"
            );
        }
        Ok(false)
    }

    fn adopt_native_edit(&mut self) {
        let Some(result) = self.stroke.completed_edit.take() else {
            return;
        };
        let temporary_picker = std::mem::take(&mut self.stroke.completed_temporary_picker);
        let picker_token = self
            .stroke
            .picker
            .gesture
            .as_ref()
            .filter(|gesture| gesture.released)
            .map(|gesture| gesture.token);
        let result = result.and_then(|command| {
            if matches!(
                command,
                EditCommand::PickColor { .. } | EditCommand::PickDisplayColor { .. }
            ) && picker_token.is_none_or(|token| !self.stroke.picker_token_valid(token))
            {
                self.stroke.cancel_picker();
                if let Some(sequence) = temporary_picker {
                    self.stroke.live_ink.complete_temporary_pick(sequence);
                }
                return Ok(());
            }
            let command =
                match command {
                    EditCommand::PickColor { point, .. } if temporary_picker.is_some() => {
                        EditCommand::PickDisplayColor {
                            point,
                            solo: self.stroke.picker.gesture.as_ref().and_then(|gesture| {
                                match gesture.source {
                                    crate::edit_worker::PickerSource::Display(solo) => solo,
                                    crate::edit_worker::PickerSource::Artwork(_) => None,
                                }
                            }),
                            input_sequence: temporary_picker.expect("matched temporary read"),
                        }
                    }
                    other => other,
                };
            if let EditCommand::Transform(legacy) = &command
                && self.drawing.tool == DrawingTool::MoveSelection
            {
                // An idle move gesture may predate successful draft admission.
                // It must still become a preview, never an immediate old-style
                // destructive transform that clears the retained selection.
                self.enqueue_free_transform(nyatidraw_api::TransformCommand::Begin)
                    .map_err(|error| format!("변형을 시작하지 못했습니다: {error:?}"))?;
                self.stroke.pending_transform = Some(nyatidraw_api::AffineTransform {
                    offset_milli: legacy.offset.map(|value| i64::from(value) * 1000),
                    ..Default::default()
                });
                return Ok(());
            }
            let queued = self.enqueue_edit(command.clone());
            if (temporary_picker.is_some() || picker_token.is_some())
                && matches!(
                    queued,
                    Err(CommandRejectReason::CommandQueueBusy
                        | CommandRejectReason::StaleProjection { .. })
                )
            {
                self.stroke.completed_edit = Some(Ok(command));
                self.stroke.completed_temporary_picker = temporary_picker;
                return Ok(());
            }
            if queued.is_ok()
                && let Some(job) = &mut self.artwork_job
            {
                job.picker_token = picker_token;
                if picker_token.is_some() {
                    self.stage_cancel_availability();
                }
            }
            queued
                .map(|_| ())
                .map_err(|error| format!("편집을 적용하지 못했습니다. 다시 시도하세요: {error:?}"))
        });
        if let Err(error) = result {
            if picker_token.is_some() {
                self.stroke.cancel_picker();
            }
            if let Some(sequence) = temporary_picker {
                self.stroke.live_ink.complete_temporary_pick(sequence);
                self.stroke.live_ink.resume_after_edit();
            }
            let mut edit = self.projection.current().edit.clone();
            edit.error = Some(error);
            self.projection.stage_edit(edit);
        }
        self.async_publication_base_revision
            .get_or_insert(self.projection.current().revision);
        self.publish_current_projection();
    }

    // Keep outcome adoption and release of its owned input barrier together.
    #[allow(clippy::too_many_lines)]
    fn poll_artwork(&mut self) -> Option<HistoryTiming> {
        if self
            .artwork_job
            .as_ref()
            .is_some_and(|job| job.transform_cpu_fallback)
            && !self.enqueue_transform_fallback()
        {
            return None;
        }
        let Some(job) = &self.artwork_job else {
            return None;
        };
        let result = match job.received.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(EditFailure::Fatal("Artwork worker disconnected".into()))
            }
        };
        let active_layer = job.active_layer;
        let temporary_picker = job.temporary_picker;
        let picker_token = job.picker_token;
        let picker_cancelled =
            picker_token.is_some_and(|token| !self.stroke.picker_token_valid(token));
        let transform_command = job.transform.clone();
        let transform_cancelled = self.stroke.pending_transform_cancel
            && matches!(
                transform_command,
                Some(nyatidraw_api::TransformCommand::Preview(_))
            );
        let geometry_only = matches!(&result, Ok(ArtworkOutcome::TransformPose(_)));
        let color_command = job.color_adjustment.clone();
        let mut history_timing = job.history_timing;
        let mut history_changed = false;
        let mut error = None;
        match result {
            Ok(ArtworkOutcome::Mask {
                moved,
                target,
                changed,
            }) => {
                history_changed = changed;
                self.active_layer = target.layer();
                if self.install_history_move(moved).is_err() {
                    return None;
                }
                self.projection.stage_raster_target(Some(target));
                self.stroke.live_ink.set_admission_layer(self.active_layer);
                if changed {
                    let mut current = self.projection.current().clone();
                    current.dirty = true;
                    self.projection.install_authoritative(current);
                }
            }
            Ok(ArtworkOutcome::Animation(outcome)) => {
                if let Some(timing) = &mut history_timing {
                    timing.received(outcome.moved.worker_timing);
                }
                history_changed = outcome.artwork_changed;
                if self.install_animation(outcome).is_err() {
                    return None;
                }
            }
            Ok(ArtworkOutcome::ColorAdjustment(outcome)) => {
                match self.install_color_adjustment(outcome) {
                    Ok(()) if self.color_adjustment_pending() => {
                        self.artwork_job = None;
                        return None;
                    }
                    Ok(()) => {}
                    Err(EditFailure::Rejected(reason)) => {
                        self.reject_color_adjustment(color_command.as_ref());
                        error = Some(reason);
                    }
                    Err(EditFailure::Fatal(reason)) => {
                        self.stroke.live_ink.publish_workspace_error(reason);
                        return None;
                    }
                }
            }
            Ok(ArtworkOutcome::Edit(_)) | Err(EditFailure::Rejected(_)) if picker_cancelled => {}
            Ok(ArtworkOutcome::TransformPose(_) | ArtworkOutcome::Transform(_))
            | Err(EditFailure::Rejected(_))
                if transform_cancelled => {}
            Ok(ArtworkOutcome::TransformPose(projection)) => {
                if !self.scene.update_affine_preview(&projection) {
                    // Leave the last accepted image intact until the worker
                    // produces replacement pixels from the immutable draft.
                    self.artwork_job
                        .as_mut()
                        .expect("received job")
                        .transform_cpu_fallback = true;
                    self.enqueue_transform_fallback();
                    return None;
                }
                self.stroke.revalidating_transform = false;
                self.stroke.transform_projection = Some(projection);
            }
            Ok(ArtworkOutcome::Transform(outcome)) => {
                if let Err(reason) =
                    self.install_transform_outcome(outcome, transform_command.as_ref())
                {
                    self.stroke.live_ink.publish_workspace_error(reason);
                    return None;
                }
            }
            Ok(ArtworkOutcome::Edit(outcome)) => {
                if let Some(layer) = outcome.active_layer {
                    self.active_layer = layer;
                }
                if let Some(color) = outcome.sampled_color {
                    self.drawing.color = color;
                    self.stroke.materializer.persist_tool_state(&self.drawing);
                    self.projection.stage_drawing_controls(
                        self.drawing.tool,
                        self.drawing.size_tenths,
                        self.drawing.opacity_u16,
                        self.drawing.color,
                        self.drawing.background_color,
                    );
                }
                let changed = outcome.tiles.is_some();
                if changed
                    && self
                        .install_history_move(HistoryMove {
                            tiles: outcome.tiles,
                            canvas: outcome.canvas,
                            tree: outcome.tree,
                            history: outcome.history,
                            worker_timing: None,
                        })
                        .is_err()
                {
                    return None;
                }
                if let Err(error) = self.install_selection(outcome.selection) {
                    self.stroke.live_ink.publish_workspace_error(error);
                    return None;
                }
                if changed {
                    let mut current = self.projection.current().clone();
                    current.dirty = true;
                    self.projection.install_authoritative(current);
                }
            }
            Ok(ArtworkOutcome::History(moved)) => {
                if let Some(timing) = &mut history_timing {
                    timing.received(moved.worker_timing);
                }
                let changed = moved.tiles.is_some();
                if let Some(active) = active_layer {
                    self.active_layer = active;
                }
                if self.install_history_move(moved).is_err() {
                    return None;
                }
                history_changed = changed;
                if changed {
                    let mut current = self.projection.current().clone();
                    current.dirty = true;
                    self.projection.install_authoritative(current);
                }
            }
            Err(EditFailure::Rejected(reason)) => {
                self.reject_color_adjustment(color_command.as_ref());
                self.reject_transform_outcome(transform_command.as_ref());
                if let Some(transform) = &mut self.stroke.transform_projection {
                    transform.can_commit = false;
                }
                error = Some(reason);
            }
            Err(EditFailure::Fatal(reason)) => {
                self.stroke.live_ink.publish_workspace_error(reason);
                return None;
            }
        }
        self.artwork_job = None;
        self.finish_color_adjustment_tool();
        if picker_token.is_some() {
            self.stroke.cancel_picker();
        }
        if let Some(sequence) = temporary_picker {
            self.stroke.live_ink.complete_temporary_pick(sequence);
        }
        let selected_pixels = self
            .selection
            .as_ref()
            .map_or(0, |mask| mask.selected_pixels());
        self.projection.stage_edit(nyatidraw_api::EditProjection {
            busy: false,
            can_cancel: self.stroke.transform_projection.is_some(),
            has_selection: self.selection.is_some(),
            selected_pixels,
            error,
            transform: self.stroke.transform_projection.clone(),
            color_adjustment: self.color_adjustment.projection.clone(),
        });
        if !self.color_adjustment_active() && self.animation.playing.is_none() {
            self.stroke.live_ink.resume_after_edit();
        }
        self.async_publication_base_revision
            .get_or_insert(self.projection.current().revision);
        self.publish_current_projection();
        if !geometry_only && color_command.is_none() {
            println!(
                "native-canvas event=artwork-adopted selected_pixels={selected_pixels} pending=0"
            );
        }
        let mut timing = history_timing.filter(|_| history_changed);
        if let Some(timing) = &mut timing {
            timing.adopted();
        }
        timing
    }

    fn install_selection(
        &mut self,
        selection: Option<Arc<nyatidraw_paint_cpu::SelectionMask>>,
    ) -> Result<(), String> {
        let unchanged = match (&self.selection, &selection) {
            (Some(current), Some(next)) => Arc::ptr_eq(current, next),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.selection_gpu = selection
                .as_ref()
                .map(|mask| {
                    self.painter.create_selection_coverage_at(
                        mask.origin(),
                        mask.dimensions(),
                        mask.coverage_bytes(),
                    )
                })
                .transpose()
                .map_err(|error| format!("Selection could not be adopted by the GPU: {error:?}"))?;
            self.painter.set_selection_mask(self.selection_gpu.as_ref());
            self.alpha_painter
                .set_selection_mask(self.selection_gpu.as_ref());
            self.eraser.set_selection_mask(self.selection_gpu.as_ref());
            self.scene
                .set_selection_overlay(self.selection_gpu.as_ref());
        }
        self.stroke.selection = selection.clone();
        self.selection = selection;
        Ok(())
    }

    fn advance_save_probe(&mut self) {
        let Ok(mode) = std::env::var(SAVE_PROBE_ENV) else {
            return;
        };
        if self.save_probe_step < 2 {
            self.stroke
                .live_ink
                .push_editor_command(
                    self.projection.current().revision,
                    EditorCommand::Project(ProjectCommand::Save),
                )
                .expect("scratch Save probe command fits bounded lane");
            self.save_probe_step += 1;
        } else if self.save_probe_step == 2 && mode == "end" && self.pending_save.is_some() {
            let mut end = input_probe_sample(2, PointerPhase::End);
            end.sequence = 3;
            self.stroke
                .live_ink
                .push(end)
                .expect("scratch End fits bounded lane");
            self.save_probe_step = 3;
        }
    }

    fn confirm_export(&mut self) {
        let Some(generation) = self.awaiting_png else {
            return;
        };
        match self.stroke.live_ink.export_status_snapshot() {
            ExportStatus::Current { generation: done } if done == generation => {
                self.awaiting_png = None;
                if self.projection.current().dirty && !self.stroke.live_ink.workspace_failed() {
                    let mut saved = self.projection.current().clone();
                    saved.dirty = false;
                    self.projection.install_authoritative(saved);
                    self.publish_current_projection();
                }
            }
            ExportStatus::Failed { .. } => self.awaiting_png = None,
            _ => {}
        }
    }

    fn flush_pending_save(&mut self) {
        let Some(request) = self.pending_save else {
            return;
        };
        if self.artwork_job.is_some()
            || self.stroke.active.is_some()
            || !self.stroke.pending_materializations.is_empty()
        {
            return;
        }
        let worker = &self.stroke.materializer;
        worker.persist_tool_state(&self.drawing);
        let result = match request {
            RequestedSave::Recovery => worker.enqueue_recovery_save(),
            RequestedSave::Png(generation) => {
                let Some(path) = self.project_export_path.clone() else {
                    return;
                };
                worker.enqueue_export(generation, path, false)
            }
        };
        match result {
            Ok(()) => {
                self.pending_save = None;
                if let RequestedSave::Png(generation) = request {
                    self.awaiting_png = Some(generation);
                    println!(
                        "native-canvas event=project-save-accepted export_generation={generation} project_durability=independent export=queued"
                    );
                }
            }
            Err(ExportEnqueueError::Busy) => {}
            Err(ExportEnqueueError::Disconnected) => {
                self.pending_save = None;
                if let RequestedSave::Png(generation) = request {
                    self.stroke
                        .live_ink
                        .publish_export_status(ExportStatus::Failed { generation });
                }
                self.stroke
                    .live_ink
                    .publish_workspace_error("저장 작업이 중단되었습니다.".into());
            }
        }
    }

    fn reject_command(&self, command: nyatidraw_api::CommandId, reason: CommandRejectReason) {
        eprintln!(
            "native-canvas event=semantic-command-rejected command={} reason={reason:?}",
            command.0,
        );
        self.stroke.live_ink.publish_editor_event(
            EditorEvent::CommandRejected { command, reason },
            (!self.stroke.live_ink.workspace_failed()).then(|| self.projection.current().clone()),
        );
    }

    fn synchronize_workspace_failure(&mut self) -> bool {
        if !self.stroke.live_ink.workspace_failed() {
            return false;
        }
        let (authoritative, _) = self.stroke.live_ink.protocol_snapshot();
        self.projection.install_authoritative(authoritative);
        self.stroke.fail_closed("workspace-error-latched");
        self.stroke.live_ink.fail_incomplete_export();
        true
    }

    /// A newer edit supersedes a PNG that may still be encoding.
    fn publish_closed_stroke_dirty(&mut self) {
        self.awaiting_png = None;
        let previous_revision = self.projection.current().revision;
        let publish = self.projection.publish_editor_state(
            self.project_title.clone(),
            true,
            Some(self.active_layer),
            &self.animation.state.edit_tree(
                self.transform_tree
                    .as_ref()
                    .unwrap_or(&self.authoritative_tree),
            ),
            self.projection.current().dock.clone(),
            self.view.projection(),
        );
        match publish {
            Ok(event) => {
                self.async_publication_base_revision
                    .get_or_insert(previous_revision);
                self.stroke
                    .live_ink
                    .publish_editor_event(event, Some(self.projection.current().clone()));
            }
            Err(error) => {
                eprintln!(
                    "native-canvas event=closed-stroke-dirty-publication-failed error={error:?}"
                );
                self.stroke.live_ink.publish_workspace_error(format!(
                    "Closed stroke was saved but its semantic state could not be published: {error:?}"
                ));
            }
        }
    }

    fn apply_materialized_tiles(&mut self) {
        let mut trace = crate::performance::MaterializedTrace::begin();
        let mut completed = Vec::new();
        self.stroke.materializer.drain_completed(&mut completed);
        trace.add_completed(completed.len());
        for completion in &completed {
            if self.tiled_pending == Some(completion.stroke_generation) {
                self.tiled_pending = None;
            }
            if completion.mask {
                self.adopt_mask_completion(completion.stroke_generation);
            }
        }
        let latest_history = adopt_materialized_completions(
            &mut self.committed_tiles,
            &mut self.deferred_uploads,
            &self.latest_preview_generation,
            completed,
        );
        if let Err(error) = self.retire_mask_surfaces() {
            self.stroke.live_ink.publish_workspace_error(error);
            return;
        }
        let active_layer = self.scene.active_live_stroke().map(LiveStrokeToken::layer);
        self.deferred_uploads.retain_mut(|completion| {
            completion.tiles.retain(|&key| {
                let newer_preview = self
                    .latest_preview_generation
                    .get(&key)
                    .is_some_and(|generation| *generation > completion.stroke_generation);
                if newer_preview {
                    return false;
                }
                if active_layer == Some(key.layer) {
                    trace.add_deferred();
                    return true;
                }
                if self.scene.tree().raster(key.layer).is_none() {
                    return false;
                }
                let tile = self.committed_tiles.get(key);
                if self.latest_preview_generation.get(&key) == Some(&completion.stroke_generation)
                {
                    self.scene.acknowledge_ink_tile(key, tile);
                    self.latest_preview_generation.remove(&key);
                    return false;
                }
                trace.add_upload_attempt();
                match self.scene.upload_snapshot_tile(key, tile) {
                    Ok(()) => {
                        trace.add_upload_success();
                        self.latest_preview_generation.remove(&key);
                    }
                    Err(LayerUploadError::LiveStrokeActive(_)) => {
                        trace.add_deferred();
                        return true;
                    }
                    Err(error) => eprintln!(
                        "live-ink event=closed-tile-display-upload-failed stroke={} error={error:?}",
                        completion.ordinal,
                    ),
                }
                false
            });
            !completion.tiles.is_empty()
        });
        if let Some(history) = latest_history {
            self.projection.stage_history(history);
            self.publish_current_projection();
        }
    }

    /// Publishes staged editor/session metadata without creating artwork history.
    /// Stroke history is staged separately when the session accepts its tiles.
    fn publish_current_projection(&mut self) {
        self.stage_animation();
        self.projection
            .stage_brush_presets(&self.brush_presets.entries, self.brush_presets.writable);
        self.stroke
            .materializer
            .persist_active_layer(self.active_layer);
        self.stage_cancel_availability();
        let _timing = Span::new(Stage::Projection);
        let publish = self.projection.publish_editor_state(
            self.project_title.clone(),
            self.projection.current().dirty,
            Some(self.active_layer),
            &self.animation.state.edit_tree(
                self.transform_tree
                    .as_ref()
                    .unwrap_or(&self.authoritative_tree),
            ),
            self.projection.current().dock.clone(),
            self.view.projection(),
        );
        match publish {
            Ok(event) => self
                .stroke
                .live_ink
                .publish_editor_event(event, Some(self.projection.current().clone())),
            Err(error) => {
                eprintln!("native-canvas event=projection-publication-failed error={error:?}");
                self.stroke.live_ink.publish_workspace_error(format!(
                    "The editor state could not be published: {error:?}"
                ));
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "Keep generation checks and fail-closed Begin/Dabs/Finish handling together"
    )]
    fn execute_gpu_ops(&mut self, drained_samples: usize) {
        let _timing = (!self.stroke.gpu_ops.is_empty()).then(|| Span::new(Stage::GpuOps));
        self.stroke.sealed_in_drain = 0;
        for op in std::mem::take(&mut self.stroke.gpu_ops) {
            let provisional = matches!(&op, GpuStrokeOp::Preview { .. });
            match op {
                GpuStrokeOp::Seal(request) => {
                    let generation = request.stroke_generation;
                    if let Err(error) = self.finish_ink(*request) {
                        self.fail_gpu_transaction("seal", generation, None, &error);
                        break;
                    }
                }
                GpuStrokeOp::Replace {
                    generation,
                    layer,
                    color,
                    eraser,
                    alpha_locked,
                    mask,
                    mask_color,
                    wet,
                } => {
                    if self.tiled_pending.is_some() {
                        self.tiled_generation = Some(generation);
                        continue;
                    }
                    if !eraser {
                        self.painter.set_brush_rgba(color);
                        self.alpha_painter.set_brush_rgba(color);
                    }
                    match self.scene.replace_live_stroke(layer) {
                        Ok(replacement) => {
                            if let Some(mask) = mask
                                && let Err(error) = self.scene.set_mask_brush(
                                    replacement.active,
                                    mask,
                                    mask_color.0,
                                    eraser,
                                    self.selection_gpu.as_ref(),
                                )
                            {
                                self.fail_gpu_transaction(
                                    "mask",
                                    generation,
                                    Some(replacement.active),
                                    &error,
                                );
                                break;
                            }
                            if let Some(mode) = wet
                                && let Err(error) = self.scene.set_brush_effect(
                                    replacement.active,
                                    mode,
                                    alpha_locked,
                                )
                            {
                                self.fail_gpu_transaction(
                                    "effect",
                                    generation,
                                    Some(replacement.active),
                                    &error,
                                );
                                break;
                            }
                            // A discontinuity can discard an admitted Begin
                            // before GPU submission. Semantic generations and
                            // device-local tokens therefore need not coincide.
                            self.gpu_live_generation =
                                Some((generation, replacement.active, eraser, alpha_locked));
                        }
                        Err(error) => {
                            self.fail_gpu_transaction("begin", generation, None, &error);
                            break;
                        }
                    }
                }
                GpuStrokeOp::Dabs { generation, dabs }
                | GpuStrokeOp::Preview { generation, dabs } => {
                    let Some((active_generation, token, eraser, alpha_locked)) =
                        self.gpu_live_generation
                    else {
                        continue;
                    };
                    if active_generation != generation {
                        continue;
                    }
                    let painter = if eraser {
                        &mut self.eraser
                    } else if alpha_locked {
                        &mut self.alpha_painter
                    } else {
                        &mut self.painter
                    };
                    let result = if provisional {
                        self.scene.preview_live_dabs(painter, token, &dabs)
                    } else {
                        self.scene.apply_live_dabs(painter, token, &dabs)
                    };
                    if dabs.capacity() > self.stroke.scratch_dabs.capacity() {
                        self.stroke.scratch_dabs = dabs;
                        self.stroke.scratch_dabs.clear();
                    }
                    match result {
                        Ok(submission) => {
                            if submission.dab_count > 0 {
                                self.gpu_batches = self.gpu_batches.saturating_add(1);
                                if self.gpu_batch_logs_remaining > 0 {
                                    self.gpu_batch_logs_remaining -= 1;
                                    println!(
                                        "live-ink event=gpu-dab-batch source=native-input batch={} layer={} generation={} samples={} dabs={} dirty={:?} elapsed_ms={}",
                                        self.gpu_batches,
                                        token.layer().0,
                                        generation,
                                        drained_samples,
                                        submission.dab_count,
                                        submission.dirty,
                                        elapsed_since_launch(),
                                    );
                                }
                            }
                        }
                        Err(LiveStrokeError::SparseAtlasExhausted) => {
                            if !self.defer_live_preview(generation, token) {
                                break;
                            }
                        }
                        Err(error) => {
                            self.fail_gpu_transaction("apply", generation, Some(token), &error);
                            break;
                        }
                    }
                }
                GpuStrokeOp::Finish {
                    generation,
                    disposition,
                } => {
                    let Some((active_generation, token, eraser, alpha_locked)) =
                        self.gpu_live_generation.take()
                    else {
                        continue;
                    };
                    if active_generation != generation {
                        self.gpu_live_generation =
                            Some((active_generation, token, eraser, alpha_locked));
                        continue;
                    }
                    if let Err(error) = self.scene.finish_live_stroke(token, disposition) {
                        self.fail_gpu_transaction("finish", generation, Some(token), &error);
                        break;
                    }
                }
            }
        }
        if let Some(active) = self.stroke.active.as_mut() {
            // The pending vector was consumed above. A later discontinuity
            // must truncate only ops accumulated in its new drain.
            active.gpu_op_start = 0;
        }
    }

    fn defer_live_preview(&mut self, generation: u64, token: LiveStrokeToken) -> bool {
        self.gpu_live_generation = None;
        if let Err(error) = self
            .scene
            .finish_live_stroke(token, LiveStrokeDisposition::Cancel)
        {
            self.fail_gpu_transaction("preview-rollback", generation, None, &error);
            return false;
        }
        self.tiled_generation = Some(generation);
        self.stroke.live_ink.publish_activation_notice(
            "미리보기 공간이 부족합니다. 펜이나 마우스 버튼을 놓으면 획 전체가 표시됩니다.".into(),
        );
        true
    }

    fn fail_gpu_transaction(
        &mut self,
        stage: &str,
        generation: u64,
        failed_token: Option<LiveStrokeToken>,
        error: &impl std::fmt::Debug,
    ) {
        let token = failed_token
            .or_else(|| self.gpu_live_generation.map(|(_, token, _, _)| token))
            .or_else(|| self.scene.active_live_stroke());
        self.gpu_live_generation = None;
        if let Some(token) = token
            && let Err(cancel_error) = self
                .scene
                .finish_live_stroke(token, LiveStrokeDisposition::Cancel)
        {
            eprintln!(
                "native-canvas event=gpu-live-cancel-after-failure-failed generation={generation} error={cancel_error:?}"
            );
        }
        self.stroke.fail_closed("gpu-transaction-failed");
        self.stroke.gpu_ops.clear();
        let summary =
            format!("GPU live stroke failed at {stage}; drawing input was quarantined: {error:?}");
        eprintln!(
            "native-canvas event=gpu-live-fatal stage={stage} generation={generation} error={error:?} admission=quarantine"
        );
        self.stroke.live_ink.publish_workspace_error(summary);
    }
}

#[derive(Clone, Copy, Debug)]
struct RendererView {
    pan: Point,
    zoom: f64,
    rotation_radians: f64,
    mirrored_horizontal: bool,
    initialized: bool,
}

impl Default for RendererView {
    fn default() -> Self {
        Self {
            pan: Point { x: 0.0, y: 0.0 },
            zoom: 1.0,
            rotation_radians: 0.0,
            mirrored_horizontal: false,
            initialized: false,
        }
    }
}

impl RendererView {
    // This reverses the bounded fixed-point UI projection produced from the
    // renderer's f64 view; the protocol validation keeps values finite.
    #[allow(clippy::cast_precision_loss)]
    fn from_projection(projection: ViewportProjection) -> Self {
        Self {
            pan: Point {
                x: projection.pan_x_milli as f64 / 1_000.0,
                y: projection.pan_y_milli as f64 / 1_000.0,
            },
            zoom: f64::from(projection.zoom_ppm) / 1_000_000.0,
            rotation_radians: (f64::from(projection.rotation_millidegrees) / 1_000.0).to_radians(),
            mirrored_horizontal: projection.mirrored_horizontal,
            initialized: true,
        }
    }

    fn ensure_initialized(&mut self, width: u32, height: u32, scale: f64, document_size: [u32; 2]) {
        if !self.initialized {
            self.fit(width, height, scale, document_size);
        }
    }

    fn fit(&mut self, width: u32, height: u32, scale: f64, document_size: [u32; 2]) {
        let logical_width = f64::from(width) / scale;
        let logical_height = f64::from(height) / scale;
        // Tiny imported PNGs can otherwise fit above the input transform's
        // maximum zoom and prevent the first canvas frame from rendering.
        self.zoom = ((logical_width / f64::from(document_size[0]))
            .min(logical_height / f64::from(document_size[1]))
            * 0.9)
            .clamp(ViewportTransform::MIN_ZOOM, ViewportTransform::MAX_ZOOM);
        self.pan = Point {
            x: (logical_width - f64::from(document_size[0]) * self.zoom) * 0.5,
            y: (logical_height - f64::from(document_size[1]) * self.zoom) * 0.5,
        };
        self.rotation_radians = 0.0;
        self.mirrored_horizontal = false;
        self.initialized = true;
    }

    fn actual_pixels(&mut self, width: u32, height: u32, scale: f64, document_size: [u32; 2]) {
        let logical_width = f64::from(width) / scale;
        let logical_height = f64::from(height) / scale;
        self.zoom = 1.0 / scale;
        self.pan = Point {
            x: (logical_width - f64::from(document_size[0]) * self.zoom) * 0.5,
            y: (logical_height - f64::from(document_size[1]) * self.zoom) * 0.5,
        };
        self.rotation_radians = 0.0;
        self.mirrored_horizontal = false;
        self.initialized = true;
    }

    fn zoom_at(&mut self, focus: Point, steps: i8) {
        let next_zoom = (self.zoom * 1.25_f64.powi(i32::from(steps)))
            .clamp(ViewportTransform::MIN_ZOOM, ViewportTransform::MAX_ZOOM);
        self.change_at(
            focus,
            next_zoom,
            self.rotation_radians,
            self.mirrored_horizontal,
        );
    }

    fn zoom_by_at(&mut self, focus: Point, factor: f64) {
        let next_zoom =
            (self.zoom * factor).clamp(ViewportTransform::MIN_ZOOM, ViewportTransform::MAX_ZOOM);
        self.change_at(
            focus,
            next_zoom,
            self.rotation_radians,
            self.mirrored_horizontal,
        );
    }

    /// Logical-only helper; the actual window mapping is validated on publication.
    fn mapping(self) -> ViewportTransform {
        ViewportTransform {
            revision: 0,
            window_origin_physical: Point::default(),
            physical_size: [1, 1],
            dpi_scale: 1.0,
            pan: self.pan,
            zoom: self.zoom,
            rotation_radians: self.rotation_radians,
            mirrored_horizontal: self.mirrored_horizontal,
        }
    }

    fn change_at(&mut self, focus: Point, zoom: f64, rotation: f64, mirrored: bool) {
        if let Some(view) = self.mapping().with_view_at(focus, zoom, rotation, mirrored) {
            self.pan = view.pan;
            self.zoom = view.zoom;
            self.rotation_radians = view.rotation_radians;
            self.mirrored_horizontal = view.mirrored_horizontal;
        }
    }

    // RendererView has already passed ViewportTransform validation and zoom is
    // clamped positive, so these fixed-point UI casts cannot change sign.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn projection(self) -> ViewportProjection {
        ViewportProjection {
            pan_x_milli: (self.pan.x * 1_000.0).round() as i64,
            pan_y_milli: (self.pan.y * 1_000.0).round() as i64,
            zoom_ppm: (self.zoom * 1_000_000.0).round() as u32,
            rotation_millidegrees: (self.rotation_radians.to_degrees() * 1_000.0).round() as i32,
            mirrored_horizontal: self.mirrored_horizontal,
        }
    }
}

fn navigator_viewport(
    view: RendererView,
    width: u32,
    height: u32,
    scale: f64,
    canvas: CanvasSpec,
) -> Option<NavigatorViewport> {
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let transform = ViewportTransform {
        revision: 0,
        window_origin_physical: Point { x: 0.0, y: 0.0 },
        physical_size: [width, height],
        dpi_scale: scale,
        pan: view.pan,
        zoom: view.zoom,
        rotation_radians: view.rotation_radians,
        mirrored_horizontal: view.mirrored_horizontal,
    };
    if transform.validate().is_err() {
        return None;
    }
    let logical_width = f64::from(width) / scale;
    let logical_height = f64::from(height) / scale;
    let corners = [
        Point { x: 0.0, y: 0.0 },
        Point {
            x: logical_width,
            y: 0.0,
        },
        Point {
            x: logical_width,
            y: logical_height,
        },
        Point {
            x: 0.0,
            y: logical_height,
        },
    ];
    let mut quad = [[0; 2]; 4];
    for (target, corner) in quad.iter_mut().zip(corners) {
        let document = transform.logical_to_document(corner)?;
        *target = [
            normalized_page_coordinate(document.x, canvas.width_px),
            normalized_page_coordinate(document.y, canvas.height_px),
        ];
    }
    Some(NavigatorViewport {
        quad_page_10k: quad,
    })
}

#[allow(clippy::cast_possible_truncation)]
fn normalized_page_coordinate(coordinate: f64, extent: u32) -> i32 {
    let value = coordinate / f64::from(extent) * 10_000.0;
    if value.is_finite() {
        value
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    } else {
        0
    }
}

fn projection_rejection(error: ProjectionError) -> CommandRejectReason {
    match error {
        ProjectionError::RevisionExhausted => CommandRejectReason::RevisionExhausted,
        ProjectionError::UnknownActiveLayer(_) => CommandRejectReason::UnknownLayer,
    }
}

pub(crate) use nyatidraw_editor::layer_edit::empty_raster;

// Advance the shared snapshot only after every required GPU upload succeeds.
struct SnapshotAdoption<'a> {
    current: &'a mut TileSnapshot,
    next: &'a TileSnapshot,
    tiles: Vec<(TileKey, bool)>,
}

impl<'a> SnapshotAdoption<'a> {
    fn new(current: &'a mut TileSnapshot, next: &'a TileSnapshot) -> Self {
        let keys: BTreeSet<_> = current.keys().chain(next.keys()).collect();
        let tiles = keys
            .into_iter()
            .map(|key| {
                let hash = |snapshot: &TileSnapshot| {
                    snapshot.get(key).map(nyatidraw_tiles::TileObject::hash)
                };
                (key, hash(current) != hash(next))
            })
            .collect();
        Self {
            current,
            next,
            tiles,
        }
    }

    fn upload_keys(&self, rebuild_surfaces: bool) -> impl Iterator<Item = TileKey> + '_ {
        self.tiles
            .iter()
            .filter(move |(_, changed)| rebuild_surfaces || *changed)
            .map(|(key, _)| *key)
    }

    fn apply(self) {
        let _timing = Span::new(Stage::HistoryCpuSnapshot);
        *self.current = self.next.clone();
    }
}

pub(crate) use nyatidraw_editor::layer_edit::valid_active_layer;

pub(crate) fn default_layer_tree() -> LayerTree {
    LayerTree::new(GroupNode {
        clip_to_below: false,
        blend_mode: nyatidraw_api::LayerBlendMode::Normal,
        id: ROOT_GROUP,
        name: "Root".into(),
        visible: true,
        opacity_u16: u16::MAX,
        children: vec![LayerTreeNode::Raster(empty_raster(
            LIVE_LAYER,
            "Layer 1".into(),
        ))],
    })
    .expect("new document has one transparent raster layer")
}

/// Older projects without layer metadata used this topology. Never reinterpret
/// their existing pixels using the new-document default (which would hide layer 2).
pub(crate) fn legacy_layer_tree() -> LayerTree {
    let raster = |id, name: &str| {
        LayerTreeNode::Raster(LayerNode {
            mask: None,
            color_effect: None,
            alpha_locked: false,
            clip_to_below: false,
            blend_mode: nyatidraw_api::LayerBlendMode::Normal,
            id,
            name: name.into(),
            visible: true,
            locked: false,
            reference: false,
            opacity_u16: u16::MAX,
            content_root: ContentRootId(0),
        })
    };
    LayerTree::new(GroupNode {
        clip_to_below: false,
        blend_mode: nyatidraw_api::LayerBlendMode::Normal,
        id: ROOT_GROUP,
        name: "Root".into(),
        visible: true,
        opacity_u16: u16::MAX,
        children: vec![
            raster(BACKGROUND_LAYER, "Background"),
            LayerTreeNode::Group(GroupNode {
                clip_to_below: false,
                blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                id: INK_GROUP,
                name: "Ink".into(),
                visible: true,
                opacity_u16: u16::MAX,
                children: vec![raster(LIVE_LAYER, "Ink 1")],
            }),
        ],
    })
    .expect("built-in layer tree is valid")
}

pub(crate) use nyatidraw_editor::layer_edit::next_layer_node_id;

#[cfg(test)]
use nyatidraw_editor::layer_edit::opaque_white_layer_tiles;

fn enqueue_synthetic_durability_probe(live_ink: &LiveInkBridge) -> Result<(), String> {
    const STROKE_COUNT: u64 = 32;
    let storage = if std::env::var_os(PROJECT_PATH_ENV).is_some() {
        "explicit-project"
    } else {
        "untitled-recovery"
    };
    for stroke in 0..STROKE_COUNT {
        let eraser = stroke >= 24;
        let base_sequence = stroke * 3 + 1;
        let column = u32::try_from(stroke % 8).expect("probe column is in 0..8");
        let offset = f64::from(column) * 18.0;
        let fixtures = [
            (PointerPhase::Begin, base_sequence, 180.0 + offset, 210.0),
            (PointerPhase::Move, base_sequence + 1, 240.0 + offset, 270.0),
            (PointerPhase::End, base_sequence + 2, 300.0 + offset, 230.0),
        ];
        for (phase, sequence, x, y) in fixtures {
            live_ink
                .push(StylusSample {
                    sequence,
                    timestamp_ns: sequence * 1_000_000,
                    device_id: u64::MAX,
                    phase,
                    position_document: Point { x, y },
                    pressure: 0.75,
                    tilt: None,
                    twist_radians: None,
                    tangential_pressure: None,
                    buttons: PenButtons::default(),
                    eraser,
                    viewport_revision: 0,
                })
                .map_err(|error| format!("durability-probe-input:{error:?}"))?;
        }
    }
    println!(
        "native-canvas event=durability-probe-enqueued input=synthetic strokes={STROKE_COUNT} eraser_strokes=8 storage={storage} claim=desktop-pipeline-and-close-drain-only physical-pen-proof=false"
    );
    Ok(())
}

fn input_probe_sample(sequence: u64, phase: PointerPhase) -> StylusSample {
    StylusSample {
        sequence,
        timestamp_ns: sequence.saturating_mul(1_000_000),
        device_id: u64::MAX - 1,
        phase,
        position_document: Point {
            x: 256.0 + f64::from(u32::try_from(sequence % 64).expect("remainder fits u32")),
            y: 256.0,
        },
        pressure: 0.75,
        tilt: None,
        twist_radians: None,
        tangential_pressure: None,
        buttons: PenButtons::default(),
        eraser: false,
        viewport_revision: 0,
    }
}

// The cached layer lock is document metadata, independent of the existing
// discontinuity/fatal/shutdown lifecycle flags; it is not another lifecycle state.
#[allow(clippy::struct_excessive_bools)]
struct StrokePipeline {
    #[cfg(test)]
    headless_fixture: bool,
    sealed_in_drain: usize,
    /// Native-only pending Begin and one latest target; no sample enters UI.
    transform_starting: bool,
    transform_paste: bool,
    pending_tool: Option<transform_runtime::ToolSelection>,
    revalidating_transform: bool,
    transform_projection: Option<nyatidraw_api::TransformProjection>,
    transform_gesture: Option<(
        crate::transform_gesture::TransformGesture,
        u64,
        nyatidraw_api::AffineTransform,
    )>,
    pending_transform: Option<nyatidraw_api::AffineTransform>,
    pending_transform_cancel: bool,
    edit_gesture: Option<crate::edit_gesture::EditGesture>,
    edit_gesture_identity: (u64, u64, u64),
    temporary_picker_active: bool,
    completed_temporary_picker: Option<(u64, u64)>,
    picker: picker_preview::PickerRuntime,
    picker_solo: Option<nyatidraw_api::LayerTreeNodeId>,
    completed_edit: Option<Result<EditCommand, String>>,
    selection: Option<Arc<nyatidraw_paint_cpu::SelectionMask>>,
    live_ink: LiveInkBridge,
    evaluator: RoundBrushEvaluator,
    active: Option<LiveStroke>,
    queued: Vec<AdmittedSample>,
    pending_materializations: VecDeque<ClosedStrokeRequest>,
    materialization_backlog_capacity: usize,
    gpu_ops: Vec<GpuStrokeOp>,
    scratch_dabs: Vec<BrushDab>,
    next_generation: u64,
    selected_layer: LayerId,
    selected_layer_locked: bool,
    selected_layer_alpha_locked: bool,
    selected_mask: Option<nyatidraw_document::LayerMask>,
    drawing: DrawingConfig,
    closed_strokes: u64,
    awaiting_clean_begin: bool,
    input_discontinuities: u64,
    recovery_quarantined: u64,
    last_discontinued_layer: Option<LayerId>,
    last_closed_layer: Option<LayerId>,
    fatal: bool,
    shutdown_prepared: bool,
    materializer: MaterializationWorker,
}

#[derive(Clone, Copy, Debug, Default)]
struct StrokeDrain {
    samples: usize,
    artwork_closed: bool,
    /// Bounded newest-first Begin usage; never carries samples through the UI.
    started_brush_sizes: [Option<u16>; 4],
    /// Source sRGB colors captured with the accepted immutable stroke config.
    /// Erasing consumes no painting color. This lane has the same bound as MRU.
    started_brush_colors: [Option<[u8; 4]>; 10],
}

impl StrokeDrain {
    fn record_brush_begin(&mut self, size: u16, color: Option<[u8; 4]>) {
        let index = self
            .started_brush_sizes
            .iter()
            .position(|entry| *entry == Some(size))
            .unwrap_or(self.started_brush_sizes.len() - 1);
        self.started_brush_sizes[..=index].rotate_right(1);
        self.started_brush_sizes[0] = Some(size);
        if let Some(color) = color {
            let index = self
                .started_brush_colors
                .iter()
                .position(|entry| *entry == Some(color))
                .unwrap_or(self.started_brush_colors.len() - 1);
            self.started_brush_colors[..=index].rotate_right(1);
            self.started_brush_colors[0] = Some(color);
        }
    }
}

impl StrokePipeline {
    #[cfg(test)]
    fn fixture(live_ink: LiveInkBridge, worker: MaterializationWorker) -> Self {
        let mut pipeline = Self::new(live_ink, worker);
        pipeline.headless_fixture = true;
        pipeline
    }

    fn new(live_ink: LiveInkBridge, materializer: MaterializationWorker) -> Self {
        let materialization_backlog_capacity = live_ink.maximum_drain_len();
        Self {
            #[cfg(test)]
            headless_fixture: false,
            sealed_in_drain: 0,
            live_ink,
            transform_starting: false,
            transform_paste: false,
            pending_tool: None,
            revalidating_transform: false,
            transform_projection: None,
            transform_gesture: None,
            pending_transform: None,
            pending_transform_cancel: false,
            selection: None,
            edit_gesture: None,
            edit_gesture_identity: (0, 0, 0),
            temporary_picker_active: false,
            completed_temporary_picker: None,
            picker: picker_preview::PickerRuntime::default(),
            picker_solo: None,
            completed_edit: None,
            evaluator: RoundBrushEvaluator::new(0x4e41_5941_5449),
            active: None,
            queued: Vec::with_capacity(materialization_backlog_capacity),
            pending_materializations: VecDeque::with_capacity(materialization_backlog_capacity),
            materialization_backlog_capacity,
            gpu_ops: Vec::with_capacity(256),
            scratch_dabs: Vec::with_capacity(256),
            next_generation: 1,
            selected_layer: LIVE_LAYER,
            selected_layer_locked: false,
            selected_layer_alpha_locked: false,
            selected_mask: None,
            drawing: DrawingConfig::from_projection(&nyatidraw_api::UiProjection::empty()),
            closed_strokes: 0,
            awaiting_clean_begin: false,
            input_discontinuities: 0,
            recovery_quarantined: 0,
            last_discontinued_layer: None,
            last_closed_layer: None,
            fatal: false,
            shutdown_prepared: false,
            materializer,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn drain(&mut self, active_layer: LayerId, drawing: &DrawingConfig) -> StrokeDrain {
        self.selected_layer = active_layer;
        self.drawing = *drawing;
        if self.live_ink.workspace_failed() {
            self.fail_closed("workspace-error-latched");
        }
        self.flush_pending_materializations();

        let mut queued_samples = std::mem::take(&mut self.queued);
        queued_samples.clear();
        let discontinuity = self.live_ink.drain_into(&mut queued_samples);
        let drained = queued_samples.len();
        let _timing = (drained > 0).then(|| Span::new(Stage::DrainBrush));

        if self.fatal {
            if drained > 0 || discontinuity.is_some() {
                eprintln!(
                    "live-ink event=input-quarantined reason=workspace-failed drained={} discontinuity={}",
                    drained,
                    discontinuity.is_some(),
                );
            }
            self.queued = queued_samples;
            return StrokeDrain {
                samples: drained,
                artwork_closed: false,
                ..StrokeDrain::default()
            };
        }

        let mut artwork_closed = false;
        let mut report = StrokeDrain::default();
        let had_tip = self
            .active
            .as_ref()
            .is_some_and(|s| s.path.has_preview() || s.token.pending_dabs() != 0);
        'input: for admitted in queued_samples.drain(..) {
            let sample = admitted.queued.sample;
            if sample.phase == PointerPhase::Begin {
                self.cancel_picker();
                self.temporary_picker_active = admitted.temporary_picker;
            }
            let temporary_picker = self.temporary_picker_active;
            if matches!(sample.phase, PointerPhase::End | PointerPhase::Cancel) {
                self.temporary_picker_active = false;
            }
            let gesture_tool = if temporary_picker {
                DrawingTool::Eyedropper
            } else {
                drawing.tool
            };
            // Lock changes are admitted only at an idle artwork boundary.
            // Still drain every phase, but never create preview or durable ink.
            // Selection-only gestures remain available on locked artwork.
            if self.selected_layer_locked
                && !matches!(
                    gesture_tool,
                    DrawingTool::Wand
                        | DrawingTool::Lasso
                        | DrawingTool::RectangleSelection
                        | DrawingTool::Eyedropper
                )
            {
                continue;
            }
            if self.awaiting_clean_begin && sample.phase != PointerPhase::Begin {
                self.recovery_quarantined = self.recovery_quarantined.saturating_add(1);
                if temporary_picker && sample.phase == PointerPhase::End {
                    self.live_ink
                        .complete_temporary_pick((sample.device_id, sample.sequence));
                }
                continue;
            }
            if self.awaiting_clean_begin {
                self.awaiting_clean_begin = false;
                println!(
                    "live-ink event=input-discontinuity-recovered clean_begin_sequence={} quarantined_after_ack={}",
                    sample.sequence, self.recovery_quarantined,
                );
            }
            if self.transform_projection.is_some() || self.transform_starting {
                if !temporary_picker {
                    self.observe_transform_sample(sample, admitted.transform_scale_mode);
                }
                if temporary_picker && sample.phase == PointerPhase::End {
                    self.live_ink
                        .complete_temporary_pick((sample.device_id, sample.sequence));
                }
                continue;
            }
            if self.selected_mask.is_some()
                && matches!(
                    gesture_tool,
                    DrawingTool::MoveSelection
                        | DrawingTool::MoveArtwork
                        | DrawingTool::Fill
                        | DrawingTool::Gradient
                )
            {
                if sample.phase == PointerPhase::Begin {
                    self.completed_edit =
                        Some(Err("이 도구는 이미지 대상을 선택한 뒤 사용하세요.".into()));
                }
                continue;
            }
            if gesture_tool == DrawingTool::MoveSelection && !temporary_picker {
                if sample.phase == PointerPhase::Begin && admitted.begin_layer == Some(active_layer)
                {
                    self.begin_native_transform(sample, admitted.transform_scale_mode);
                }
                continue;
            }
            if gesture_tool.is_edit() {
                match sample.phase {
                    PointerPhase::Begin if admitted.begin_layer != Some(active_layer) => {
                        self.edit_gesture = None;
                        self.completed_edit = Some(Err(
                            "대상 레이어가 변경되어 선택 제스처를 취소했습니다.".into(),
                        ));
                    }
                    PointerPhase::Begin => {
                        // A clean new Begin also cancels any incomplete paint
                        // preview; switching to a read must never close it.
                        if let Some(previous) = self.active.take() {
                            self.scratch_dabs.clear();
                            let _ = self.evaluator.end(previous.token, &mut self.scratch_dabs);
                            self.gpu_ops.push(GpuStrokeOp::Finish {
                                generation: previous.generation,
                                disposition: LiveStrokeDisposition::Cancel,
                            });
                        }
                        let settings = if temporary_picker {
                            nyatidraw_api::EditSettings {
                                source: nyatidraw_api::EditSource::AllVisible,
                                ..drawing.edit_settings
                            }
                        } else {
                            drawing.edit_settings
                        };
                        self.edit_gesture_identity =
                            (sample.device_id, sample.sequence, sample.viewport_revision);
                        self.edit_gesture =
                            Some(crate::edit_gesture::EditGesture::begin_with_colors(
                                gesture_tool,
                                settings,
                                [
                                    drawing.stroke_color().0,
                                    nyatidraw_tiles::color::srgb8_to_linear_premultiplied(
                                        drawing.background_color,
                                    ),
                                ],
                                self.selection.is_some(),
                                sample,
                            ));
                        if let Some(point) = self
                            .edit_gesture
                            .as_ref()
                            .and_then(|gesture| gesture.picker_point(sample))
                        {
                            let source = if temporary_picker {
                                crate::edit_worker::PickerSource::Display(self.picker_solo)
                            } else {
                                crate::edit_worker::PickerSource::Artwork(settings.source)
                            };
                            self.begin_picker(sample, point, admitted.picker_epoch, source);
                        }
                    }
                    PointerPhase::Move => {
                        if let Some(gesture) = &mut self.edit_gesture {
                            gesture.push(sample);
                        }
                        let point = self
                            .edit_gesture
                            .as_ref()
                            .and_then(|gesture| gesture.picker_point(sample));
                        self.move_picker(sample, point);
                    }
                    PointerPhase::Cancel => {
                        self.edit_gesture = None;
                        self.cancel_picker();
                    }
                    PointerPhase::End => {
                        if let Some(gesture) = self.edit_gesture.take() {
                            self.completed_temporary_picker =
                                temporary_picker.then_some((sample.device_id, sample.sequence));
                            let result = gesture.finish(sample);
                            if let Some(picker) = &mut self.picker.gesture {
                                picker.released = true;
                                self.live_ink.publish_picker_snapshot(None);
                            }
                            self.completed_edit = Some(if self.completed_edit.is_none() {
                                result
                            } else {
                                Err(
                                    "여러 선택 제스처가 겹쳐 적용하지 않았습니다. 다시 시도하세요."
                                        .into(),
                                )
                            });
                        } else if temporary_picker {
                            self.live_ink
                                .complete_temporary_pick((sample.device_id, sample.sequence));
                        }
                    }
                }
                continue;
            }
            let begin_view = (sample.phase == PointerPhase::Begin)
                .then(|| self.live_ink.canvas_viewport_snapshot());
            let mut begin_path = begin_view.map(|view| {
                StrokePath::with_scale(drawing.smoothing_for_stroke(sample.eraser), view.zoom)
            });
            let evaluated = if let Some(path) = &mut begin_path {
                path.process(sample)
            } else if let Some(active) = &mut self.active {
                active.path.process(sample)
            } else {
                continue;
            };
            let Ok(evaluated) = evaluated else {
                self.cancel_invalid_smoothed_stroke(sample.sequence);
                continue;
            };
            let mut input_dabs = 0_u64;
            for mut sample in evaluated.as_slice().iter().copied() {
                match sample.phase {
                    PointerPhase::Begin => {
                        if self.pending_materializations.len() + self.sealed_in_drain
                            >= self.materialization_backlog_capacity
                        {
                            self.live_ink.publish_workspace_error(
                                "Drawing stopped because the durable stroke backlog is full".into(),
                            );
                            self.fail_closed("materialization-backlog-full");
                            continue 'input;
                        }
                        if let Some(previous) = self.active.take() {
                            self.scratch_dabs.clear();
                            let record = self.evaluator.end(previous.token, &mut self.scratch_dabs);
                            self.gpu_ops.push(GpuStrokeOp::Finish {
                                generation: previous.generation,
                                disposition: LiveStrokeDisposition::Cancel,
                            });
                            println!(
                                "live-ink event=stroke-aborted reason=replaced-by-begin samples={} first_sequence={} last_sequence={}",
                                previous.samples.len(),
                                record.first_sample_sequence,
                                record.last_sample_sequence,
                            );
                        }
                        self.scratch_dabs.clear();
                        if self.selected_mask.is_some()
                            && admitted
                                .begin_layer
                                .is_some_and(|layer| layer != active_layer)
                        {
                            self.completed_edit = Some(Err(
                                "마스크 대상 레이어가 변경되어 획을 취소했습니다.".into(),
                            ));
                            self.awaiting_clean_begin = true;
                            continue 'input;
                        }
                        let eraser = drawing.tool == DrawingTool::Eraser || sample.eraser;
                        let wet_mode = wet::mode(drawing).filter(|mode| {
                            !(eraser
                                || self.selected_mask.is_some()
                                    && matches!(mode, wet::Mode::Blend(..)))
                        });
                        if wet_mode.is_some()
                            && (self.selected_mask.is_some()
                                || admitted.begin_layer.is_some_and(|id| id != active_layer))
                        {
                            self.live_ink.publish_activation_notice(
                                "이 브러시 모드는 현재 레이어의 이미지 대상을 선택한 뒤 사용하세요.".into(),
                            );
                            self.awaiting_clean_begin = true;
                            continue 'input;
                        }
                        if self.selected_layer_alpha_locked && eraser {
                            self.completed_edit = Some(Err(
                                "투명도 잠금 중에는 지울 수 없습니다. 잠금을 해제하세요.".into(),
                            ));
                            self.awaiting_clean_begin = true;
                            continue 'input;
                        }
                        sample.eraser = eraser;
                        let brush = drawing.preset_for_stroke(sample.eraser);
                        let color = drawing.stroke_color();
                        let gpu_color = drawing.gpu_color();
                        let token = begin_round_stroke_at_scale(
                            &mut self.evaluator,
                            &brush,
                            sample,
                            begin_view.map_or(1., |v| v.zoom),
                            &mut self.scratch_dabs,
                        );
                        let mut mask_work = nyatidraw_paint_cpu::MaskStrokeBudget::default();
                        let mut wet_work = wet_mode
                            .map(|mode| (mode, nyatidraw_paint_cpu::wet::WetBudget::default()));
                        if (self.selected_mask.is_some()
                            && mask_work.admit(&self.scratch_dabs).is_err())
                            || wet_work.as_mut().is_some_and(|(_, work)| {
                                work.admit(active_layer, &self.scratch_dabs).is_err()
                            })
                        {
                            let _ = self.evaluator.end(token, &mut self.scratch_dabs);
                            self.scratch_dabs.clear();
                            self.cancel_raster_work_limit(sample.sequence, None);
                            continue 'input;
                        }
                        let generation = self.next_generation;
                        self.next_generation = self.next_generation.saturating_add(1);
                        let layer = admitted.begin_layer.unwrap_or(active_layer);
                        let gpu_op_start = self.gpu_ops.len();
                        self.gpu_ops.push(GpuStrokeOp::Replace {
                            generation,
                            layer,
                            color: gpu_color,
                            eraser,
                            alpha_locked: self.selected_layer_alpha_locked,
                            mask: self.selected_mask,
                            mask_color: color,
                            wet: wet_mode,
                        });
                        append_gpu_dabs(&mut self.gpu_ops, generation, &mut self.scratch_dabs);
                        self.active = Some(LiveStroke {
                            mask_work,
                            mask: self.selected_mask,
                            wet_work,
                            token,
                            path: begin_path.take().expect("Begin owns a fresh path"),
                            generation,
                            layer,
                            gpu_op_start,
                            samples: vec![sample],
                            sample_limit_exceeded: false,
                            brush: BrushSnapshot { preset: brush },
                            color,
                            eraser,
                            alpha_locked: self.selected_layer_alpha_locked,
                            selection: self.selection.clone(),
                        });
                        // The preset may be the remembered hardware eraser, not
                        // the UI's selected brush. Record the accepted Begin only.
                        let used_size = if sample.eraser && drawing.tool != DrawingTool::Eraser {
                            drawing.remembered[3].size_tenths
                        } else {
                            drawing.size_tenths
                        };
                        // Preserve the exact sRGB source chosen for this accepted
                        // stroke, rather than round-tripping quantized tile bytes.
                        let used_color = (!eraser
                            && wet_mode.is_none()
                            && matches!(
                                drawing.tool,
                                DrawingTool::Pencil | DrawingTool::Pen | DrawingTool::Brush
                            ))
                        .then_some(drawing.color);
                        report.record_brush_begin(used_size, used_color);
                    }
                    PointerPhase::Move => {
                        if let Some(active) = self.active.as_mut() {
                            sample.eraser = active.eraser;
                            active.retain_sample(sample);
                            if active.sample_limit_exceeded {
                                self.cancel_native_brush_discontinuity(
                                    sample.sequence,
                                    "evaluated-sample-budget",
                                    "입력 한도를 넘은 현재 선을 취소했습니다. 다시 그려주세요.",
                                );
                                continue 'input;
                            }
                            self.scratch_dabs.clear();
                            self.evaluator.push_live(
                                &mut active.token,
                                &[sample],
                                &mut self.scratch_dabs,
                                remaining_live_dab_limits(input_dabs),
                            );
                            input_dabs += self.scratch_dabs.len() as u64;
                            if active.token.is_discontinuous() {
                                self.cancel_native_brush_discontinuity(
                                    sample.sequence,
                                    "brush-dab-budget",
                                    "입력 간격이 너무 커 현재 선을 취소했습니다. 다시 그려주세요.",
                                );
                                continue 'input;
                            }
                            if (active.mask.is_some()
                                && active.mask_work.admit(&self.scratch_dabs).is_err())
                                || active.wet_work.as_mut().is_some_and(|(_, work)| {
                                    work.admit(active.layer, &self.scratch_dabs).is_err()
                                })
                            {
                                self.cancel_raster_work_limit(sample.sequence, None);
                                continue 'input;
                            }
                            append_gpu_dabs(
                                &mut self.gpu_ops,
                                active.generation,
                                &mut self.scratch_dabs,
                            );
                        }
                    }
                    PointerPhase::End => {
                        if let Some(mut active) = self.active.take() {
                            sample.eraser = active.eraser;
                            active.retain_sample(sample);
                            if active.sample_limit_exceeded {
                                self.active = Some(active);
                                self.cancel_native_brush_discontinuity(
                                    sample.sequence,
                                    "evaluated-sample-budget",
                                    "입력 한도를 넘은 현재 선을 취소했습니다. 다시 그려주세요.",
                                );
                                continue 'input;
                            }
                            self.scratch_dabs.clear();
                            self.evaluator.push_live(
                                &mut active.token,
                                &[sample],
                                &mut self.scratch_dabs,
                                remaining_live_dab_limits(input_dabs),
                            );
                            input_dabs += self.scratch_dabs.len() as u64;
                            if active.token.is_discontinuous() {
                                self.active = Some(active);
                                self.cancel_native_brush_discontinuity(
                                    sample.sequence,
                                    "brush-dab-budget",
                                    "입력 간격이 너무 커 현재 선을 취소했습니다. 다시 그려주세요.",
                                );
                                continue 'input;
                            }
                            let record = self.evaluator.end(active.token, &mut self.scratch_dabs);
                            if matches!(active.wet_work, Some((wet::Mode::Smudge, _))) {
                                self.scratch_dabs
                                    .push(nyatidraw_brush::dab_for(&active.brush.preset, sample));
                            }
                            if (active.mask.is_some()
                                && active.mask_work.admit(&self.scratch_dabs).is_err())
                                || active.wet_work.as_mut().is_some_and(|(_, work)| {
                                    work.admit(active.layer, &self.scratch_dabs).is_err()
                                })
                            {
                                self.cancel_raster_work_limit(
                                    sample.sequence,
                                    Some((active.generation, active.gpu_op_start)),
                                );
                                continue 'input;
                            }
                            append_gpu_dabs(
                                &mut self.gpu_ops,
                                active.generation,
                                &mut self.scratch_dabs,
                            );
                            self.closed_strokes = self.closed_strokes.saturating_add(1);
                            self.last_closed_layer = Some(active.layer);
                            println!(
                                "live-ink event=stroke-closed count={} samples={} first_sequence={} last_sequence={}",
                                self.closed_strokes,
                                record.sample_count,
                                record.first_sample_sequence,
                                record.last_sample_sequence,
                            );
                            if active.sample_limit_exceeded {
                                self.gpu_ops.push(GpuStrokeOp::Finish {
                                    generation: active.generation,
                                    disposition: LiveStrokeDisposition::Cancel,
                                });
                                eprintln!(
                                    "live-ink event=stroke-materialization-rejected source=native-input count={} reason=sample-limit limit={MAX_SAMPLES_PER_STROKE}",
                                    self.closed_strokes,
                                );
                            } else {
                                let request = ClosedStrokeRequest {
                                    result: None,
                                    mask: active.mask,
                                    wet: active.wet_work.map(|(mode, _)| mode),
                                    ordinal: self.closed_strokes,
                                    stroke_generation: active.generation,
                                    layer: active.layer,
                                    recorded: record,
                                    samples: active.samples,
                                    brush: active.brush,
                                    color: active.color,
                                    alpha_locked: active.alpha_locked,
                                    selection: active.selection,
                                    end_timestamp_ns: sample.timestamp_ns,
                                    enqueued_at: Instant::now(),
                                };
                                self.submit_seal(request);
                                artwork_closed = true;
                            }
                        } else {
                            eprintln!(
                                "live-ink event=stroke-materialization-rejected source=native-input reason=end-without-active sequence={}",
                                sample.sequence,
                            );
                        }
                    }
                    PointerPhase::Cancel => {
                        if let Some(active) = self.active.take() {
                            self.scratch_dabs.clear();
                            let record = self.evaluator.end(active.token, &mut self.scratch_dabs);
                            self.gpu_ops.push(GpuStrokeOp::Finish {
                                generation: active.generation,
                                disposition: LiveStrokeDisposition::Cancel,
                            });
                            println!(
                                "live-ink event=stroke-cancelled samples={} first_sequence={} last_sequence={}",
                                record.sample_count,
                                record.first_sample_sequence,
                                record.last_sample_sequence,
                            );
                        }
                    }
                }
            }
        }

        if let Some(discontinuity) = discontinuity {
            self.consume_discontinuity(discontinuity);
        } else if drained != 0 {
            self.queue_stroke_tip(had_tip);
        }

        self.queued = queued_samples;
        StrokeDrain {
            samples: drained,
            artwork_closed,
            ..report
        }
    }

    fn cancel_invalid_smoothed_stroke(&mut self, sequence: u64) {
        self.cancel_native_brush_discontinuity(
            sequence,
            "invalid-smoothing-position",
            "유효하지 않거나 한도를 넘은 입력으로 현재 선을 취소했습니다. 다시 그려주세요.",
        );
    }

    fn cancel_raster_work_limit(&mut self, sequence: u64, ended: Option<(u64, usize)>) {
        if let Some((generation, gpu_op_start)) = ended {
            self.gpu_ops.truncate(gpu_op_start);
            self.scratch_dabs.clear();
            self.gpu_ops.push(GpuStrokeOp::Finish {
                generation,
                disposition: LiveStrokeDisposition::Cancel,
            });
        }
        self.cancel_native_brush_discontinuity(
            sequence,
            "raster-replay-work-budget",
            "획의 안전한 작업 한도를 넘어 현재 선을 취소했습니다. 더 짧게 나누어 그려주세요.",
        );
    }

    fn cancel_native_brush_discontinuity(&mut self, sequence: u64, reason: &str, message: &str) {
        if let Some(active) = self.active.take() {
            self.gpu_ops.truncate(active.gpu_op_start);
            self.scratch_dabs.clear();
            let _ = self.evaluator.end(active.token, &mut self.scratch_dabs);
            self.scratch_dabs.clear();
            self.gpu_ops.push(GpuStrokeOp::Finish {
                generation: active.generation,
                disposition: LiveStrokeDisposition::Cancel,
            });
        }
        self.awaiting_clean_begin = true;
        self.live_ink.publish_activation_notice(message.into());
        eprintln!(
            "live-ink event=stroke-cancelled reason={reason} sequence={sequence} materialized=false recovery=await-clean-begin"
        );
    }

    fn consume_discontinuity(&mut self, discontinuity: InputDiscontinuity) {
        self.cancel_picker();
        if matches!(
            self.completed_edit,
            Some(Ok(
                EditCommand::PickColor { .. } | EditCommand::PickDisplayColor { .. }
            ))
        ) {
            self.completed_edit = None;
            if let Some(sequence) = self.completed_temporary_picker.take() {
                self.live_ink.complete_temporary_pick(sequence);
            }
        }
        if let Some((_, _, original)) = self.transform_gesture.take() {
            self.pending_transform = Some(original);
        }
        self.temporary_picker_active = false;
        if self.edit_gesture.take().is_some() {
            self.completed_edit =
                Some(Err("입력 연속성이 끊겨 선택 제스처를 취소했습니다.".into()));
        }
        self.input_discontinuities = self.input_discontinuities.saturating_add(1);
        let cancelled = self.active.take().map(|active| {
            self.gpu_ops.truncate(active.gpu_op_start);
            let layer = active.layer;
            self.scratch_dabs.clear();
            let record = self.evaluator.end(active.token, &mut self.scratch_dabs);
            self.scratch_dabs.clear();
            self.gpu_ops.push(GpuStrokeOp::Finish {
                generation: active.generation,
                disposition: LiveStrokeDisposition::Cancel,
            });
            self.last_discontinued_layer = Some(layer);
            (layer, record.sample_count)
        });
        self.awaiting_clean_begin = true;
        let (active_cancelled, layer, samples) =
            cancelled.map_or((false, 0, 0), |(layer, count)| (true, layer.0, count));
        eprintln!(
            "live-ink event=input-discontinuity-consumed count={} first_lost_sequence={} phase={:?} quarantined_before_ack={} active_cancelled={} layer={} samples={} materialized=false recovery=await-clean-begin",
            self.input_discontinuities,
            discontinuity.first_lost_sequence,
            discontinuity.first_lost_phase,
            discontinuity.quarantined_before_ack,
            active_cancelled,
            layer,
            samples,
        );
    }

    fn fail_closed(&mut self, reason: &str) {
        self.cancel_picker();
        self.temporary_picker_active = false;
        self.edit_gesture = None;
        self.completed_edit = None;
        if self.fatal {
            return;
        }
        self.fatal = true;
        if let Some(active) = self.active.take() {
            self.gpu_ops.truncate(active.gpu_op_start);
            self.scratch_dabs.clear();
            let _ = self.evaluator.end(active.token, &mut self.scratch_dabs);
            self.scratch_dabs.clear();
            self.gpu_ops.push(GpuStrokeOp::Finish {
                generation: active.generation,
                disposition: LiveStrokeDisposition::Cancel,
            });
        }
        self.awaiting_clean_begin = true;
        eprintln!(
            "live-ink event=input-fail-closed reason={reason} active_materialized=false admission=quarantine"
        );
    }

    fn queue_closed_stroke(&mut self, request: ClosedStrokeRequest) {
        // A worker may free capacity during a native drain. New strokes must
        // still follow the older semantic backlog, especially paint/erase.
        if !self.pending_materializations.is_empty() {
            self.defer_materialization(request);
            return;
        }
        let ordinal = request.ordinal;
        match self.materializer.try_enqueue(request) {
            TryEnqueueStatus::Enqueued(outcome) => println!(
                "live-ink event=stroke-materialization-enqueued source=native-input count={ordinal} queue_full=false stroke_end_block_us=0 pending={}",
                outcome.pending,
            ),
            TryEnqueueStatus::Full(request) => self.defer_materialization(request),
            TryEnqueueStatus::Disconnected(request) => {
                self.defer_materialization(request);
                eprintln!(
                    "live-ink event=stroke-materialization-stalled source=native-input count={ordinal} reason=worker-disconnected retained=true"
                );
            }
        }
    }

    fn flush_pending_materializations(&mut self) {
        while let Some(request) = self.pending_materializations.pop_front() {
            let ordinal = request.ordinal;
            match self.materializer.try_enqueue(request) {
                TryEnqueueStatus::Enqueued(outcome) => println!(
                    "live-ink event=stroke-materialization-enqueued source=bounded-retry count={ordinal} queue_full=false stroke_end_block_us=0 pending={}",
                    outcome.pending,
                ),
                TryEnqueueStatus::Full(request) | TryEnqueueStatus::Disconnected(request) => {
                    self.pending_materializations.push_front(request);
                    break;
                }
            }
        }
    }

    fn defer_materialization(&mut self, request: ClosedStrokeRequest) {
        assert!(
            self.pending_materializations.len() < self.materialization_backlog_capacity,
            "one bounded input drain cannot exceed its matching closed-stroke backlog"
        );
        let ordinal = request.ordinal;
        self.pending_materializations.push_back(request);
        println!(
            "live-ink event=stroke-materialization-deferred source=native-input count={ordinal} reason=worker-busy backlog={} capacity={} stroke_end_block_us=0",
            self.pending_materializations.len(),
            self.materialization_backlog_capacity,
        );
    }

    /// Preserves a healthy in-progress stroke at its last received sample when
    /// its owner is closing. The semantic End is explicitly synthetic; it is
    /// never sent through the native recorder or counted as physical pen input.
    fn seal_active_for_shutdown(&mut self) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        if self.fatal || self.awaiting_clean_begin {
            return;
        }
        let mut end = active.path.last_input().expect("active path has an input");
        let Some(sequence) = end.sequence.checked_add(1).filter(|_| {
            !active.sample_limit_exceeded
                && active.samples.len() < MAX_SAMPLES_PER_STROKE
                && active
                    .samples
                    .last()
                    .is_some_and(|sample| sample.sequence < u64::MAX)
        }) else {
            self.live_ink.publish_workspace_error(
                "The active stroke exceeded its safe recording limits and could not be sealed on close".into(),
            );
            eprintln!(
                "live-ink event=active-stroke-close-rejected reason=recording-limit materialized=false"
            );
            return;
        };
        end.sequence = sequence;
        end.phase = PointerPhase::End;
        let Ok(evaluated) = active.path.process(end) else {
            self.active = Some(active);
            self.cancel_invalid_smoothed_stroke(end.sequence);
            return;
        };
        if active.samples.len() + evaluated.as_slice().len() > MAX_SAMPLES_PER_STROKE {
            self.active = Some(active);
            self.cancel_native_brush_discontinuity(
                end.sequence,
                "evaluated-sample-budget-on-close",
                "입력 한도를 넘은 현재 선을 취소했습니다. 이전 그림은 보존됩니다.",
            );
            return;
        }
        self.scratch_dabs.clear();
        for mut sample in evaluated.as_slice().iter().copied() {
            sample.eraser = active.eraser;
            active.samples.push(sample);
            let limits = remaining_live_dab_limits(self.scratch_dabs.len() as u64);
            self.evaluator
                .push_live(&mut active.token, &[sample], &mut self.scratch_dabs, limits);
        }
        if active.token.is_discontinuous() {
            self.active = Some(active);
            self.cancel_native_brush_discontinuity(
                end.sequence,
                "brush-dab-budget-on-close",
                "입력 한도를 넘은 현재 선을 취소했습니다. 이전 그림은 보존됩니다.",
            );
            return;
        }
        let recorded = self.evaluator.end(active.token, &mut self.scratch_dabs);
        if matches!(active.wet_work, Some((wet::Mode::Smudge, _))) {
            self.scratch_dabs.push(nyatidraw_brush::dab_for(
                &active.brush.preset,
                *active.samples.last().expect("sealed stroke"),
            ));
        }
        if (active.mask.is_some() && active.mask_work.admit(&self.scratch_dabs).is_err())
            || active
                .wet_work
                .as_mut()
                .is_some_and(|(_, work)| work.admit(active.layer, &self.scratch_dabs).is_err())
        {
            self.cancel_raster_work_limit(
                end.sequence,
                Some((active.generation, active.gpu_op_start)),
            );
            return;
        }
        append_gpu_dabs(&mut self.gpu_ops, active.generation, &mut self.scratch_dabs);
        self.closed_strokes = self.closed_strokes.saturating_add(1);
        let request = ClosedStrokeRequest {
            result: None,
            // Without a physical Up the input source is not yet sealed.
            mask: active.mask,
            wet: active.wet_work.map(|(mode, _)| mode),
            ordinal: self.closed_strokes,
            stroke_generation: active.generation,
            layer: active.layer,
            recorded,
            samples: active.samples,
            brush: active.brush,
            color: active.color,
            alpha_locked: active.alpha_locked,
            selection: active.selection,
            end_timestamp_ns: end.timestamp_ns,
            enqueued_at: Instant::now(),
        };
        self.submit_seal(request);
    }

    fn submit_seal(&mut self, request: ClosedStrokeRequest) {
        #[cfg(test)]
        if self.headless_fixture {
            self.submit_to_writer(request);
            return;
        }
        self.sealed_in_drain += 1;
        self.gpu_ops.push(GpuStrokeOp::Seal(Box::new(request)));
    }

    fn submit_to_writer(&mut self, request: ClosedStrokeRequest) {
        if self.shutdown_prepared {
            let sequence = request.recorded.last_sample_sequence.saturating_sub(1);
            self.enqueue_shutdown_stroke(request, sequence);
        } else {
            self.queue_closed_stroke(request);
        }
    }

    fn enqueue_shutdown_stroke(&mut self, request: ClosedStrokeRequest, last_sequence: u64) {
        let sample_count = request.recorded.sample_count;
        if self.materializer.enqueue_for_shutdown(request).is_err() {
            self.live_ink.publish_workspace_error(
                "The project writer stopped before the active stroke could be saved on close"
                    .into(),
            );
            eprintln!("live-ink event=active-stroke-close-rejected reason=worker-disconnected");
        } else {
            println!(
                "live-ink event=active-stroke-close-sealed source=shutdown-policy synthetic_end=true samples={sample_count} last_received_sequence={last_sequence} physical-pen-proof=false"
            );
        }
    }
}

impl StrokePipeline {
    fn prepare_shutdown(&mut self) {
        if self.shutdown_prepared {
            return;
        }
        self.shutdown_prepared = true;
        // The owner will never consume another GPU retirement payload. Retire
        // that disposable display before blocking on any writer admission;
        // otherwise its bounded completion lane can stop the durable drain.
        self.materializer.retire_display();
        while let Some(request) = self.pending_materializations.pop_front() {
            if self.materializer.enqueue_for_shutdown(request).is_err() {
                break;
            }
        }
        let drained_on_close = self.drain(self.selected_layer, &{ self.drawing });
        if drained_on_close.samples > 0 {
            println!(
                "live-ink event=input-close-drain samples={} invented_end=false",
                drained_on_close.samples,
            );
        }
        let queued = self.pending_materializations.len();
        if queued > 0 {
            println!(
                "live-ink event=stroke-materialization-close-drain queued={queued} mode=blocking-shutdown-only"
            );
        }
        while let Some(request) = self.pending_materializations.pop_front() {
            if self.materializer.enqueue_for_shutdown(request).is_err() {
                eprintln!(
                    "live-ink event=stroke-materialization-close-drain-failed reason=worker-disconnected"
                );
                break;
            }
        }
        self.seal_active_for_shutdown();
    }
}

impl Drop for StrokePipeline {
    fn drop(&mut self) {
        self.prepare_shutdown();
    }
}

impl Drop for ActiveCanvas {
    fn drop(&mut self) {
        // Semantic controls can change after the last render drain. Pending
        // Begin samples must use those accepted controls even if Close wins
        // the race with the next frame (for example Fill selected after Brush).
        self.stroke.selected_layer = self.active_layer;
        self.stroke.selected_layer_locked = self.stroke_layer_locked();
        self.synchronize_mask_target();
        self.stroke.selected_layer_alpha_locked = self
            .scene
            .tree()
            .raster(self.active_layer)
            .is_some_and(|layer| layer.alpha_locked)
            && self.stroke.selected_mask.is_none();
        self.stroke.drawing = self.drawing;
        self.stroke.prepare_shutdown();
        self.execute_gpu_ops(0);
        // Temporary sampling changes UI color only. A transparent read cannot
        // become a closing artwork failure, and has nothing durable to flush.
        if let Some(sequence) = self.stroke.completed_temporary_picker.take() {
            self.stroke.completed_edit = None;
            self.stroke.live_ink.complete_temporary_pick(sequence);
        }
        // A native End received before Close must reach the writer FIFO before
        // export. Blocking here is confined to the dedicated close worker.
        if let Some(result) = self.stroke.completed_edit.take() {
            let result = result.and_then(|command| {
                let (reply, received) = sync_channel(1);
                self.stroke
                    .materializer
                    .sender
                    .as_ref()
                    .ok_or("Project writer unavailable")?
                    .send(WorkerRequest::Edit {
                        command,
                        target: self.active_layer,
                        reply,
                    })
                    .map_err(|_| "Project writer stopped")?;
                match received.recv().map_err(|_| "Edit result unavailable")? {
                    Ok(_) => Ok(()),
                    Err(EditFailure::Rejected(error) | EditFailure::Fatal(error)) => Err(error),
                }
            });
            if let Err(error) = result {
                self.stroke
                    .live_ink
                    .publish_workspace_error(format!("Closing edit was not applied: {error}"));
            }
        }
        let mut closing_export = match self.pending_save.take() {
            Some(RequestedSave::Png(generation)) => Some(generation),
            _ => None,
        };
        if closing_export.is_none()
            && self.retirement == CanvasRetirement::Close
            && self.project_export_path.is_some()
        {
            if let Ok(generation) = self.stroke.materializer.reserve_export() {
                closing_export = Some(generation);
            } else {
                self.stroke
                    .live_ink
                    .publish_export_status(ExportStatus::Failed {
                        generation: u64::MAX,
                    });
                eprintln!(
                    "native-canvas event=closing-export-failed reason=generation-exhausted project_durability=unaffected"
                );
            }
        }
        if let Some(generation) = closing_export {
            if self.stroke.live_ink.workspace_failed() {
                self.stroke.live_ink.fail_incomplete_export();
                self.stroke.live_ink.flush_layout();
                return;
            }
            if let Some(path) = self.project_export_path.clone()
                && self
                    .stroke
                    .materializer
                    .enqueue_export(generation, path, true)
                    .is_err()
            {
                self.stroke
                    .live_ink
                    .publish_export_status(ExportStatus::Failed { generation });
            }
        }
        self.stroke.live_ink.flush_layout();
    }
}

struct LiveStroke {
    wet_work: Option<(wet::Mode, nyatidraw_paint_cpu::wet::WetBudget)>,
    mask_work: nyatidraw_paint_cpu::MaskStrokeBudget,
    mask: Option<nyatidraw_document::LayerMask>,
    alpha_locked: bool,
    selection: Option<Arc<nyatidraw_paint_cpu::SelectionMask>>,
    token: RoundBrushStroke,
    path: StrokePath,
    generation: u64,
    layer: LayerId,
    gpu_op_start: usize,
    samples: Vec<StylusSample>,
    sample_limit_exceeded: bool,
    brush: BrushSnapshot,
    color: StrokeColor,
    eraser: bool,
}

enum GpuStrokeOp {
    Seal(Box<ClosedStrokeRequest>),
    Replace {
        wet: Option<wet::Mode>,
        mask: Option<nyatidraw_document::LayerMask>,
        mask_color: StrokeColor,
        generation: u64,
        layer: LayerId,
        color: [f32; 4],
        eraser: bool,
        alpha_locked: bool,
    },
    Dabs {
        generation: u64,
        dabs: Vec<BrushDab>,
    },
    Preview {
        generation: u64,
        dabs: Vec<BrushDab>,
    },
    Finish {
        generation: u64,
        disposition: LiveStrokeDisposition,
    },
}

fn append_gpu_dabs(
    operations: &mut Vec<GpuStrokeOp>,
    generation: u64,
    scratch: &mut Vec<BrushDab>,
) {
    if scratch.is_empty() {
        return;
    }
    if let Some(GpuStrokeOp::Dabs {
        generation: pending_generation,
        dabs,
    }) = operations.last_mut()
        && *pending_generation == generation
    {
        dabs.append(scratch);
        return;
    }
    operations.push(GpuStrokeOp::Dabs {
        generation,
        dabs: std::mem::take(scratch),
    });
}

impl LiveStroke {
    fn retain_sample(&mut self, sample: StylusSample) {
        if self.samples.len() < MAX_SAMPLES_PER_STROKE {
            self.samples.push(sample);
        } else if !self.sample_limit_exceeded {
            self.sample_limit_exceeded = true;
            eprintln!(
                "live-ink event=stroke-sample-limit source=native-input limit={MAX_SAMPLES_PER_STROKE} admission=reject-on-end"
            );
        }
    }
}

struct ClosedStrokeRequest {
    result: Option<Box<ink::RenderedInk>>,
    wet: Option<wet::Mode>,
    mask: Option<nyatidraw_document::LayerMask>,
    alpha_locked: bool,
    selection: Option<Arc<nyatidraw_paint_cpu::SelectionMask>>,
    ordinal: u64,
    stroke_generation: u64,
    layer: LayerId,
    recorded: RecordedStroke,
    samples: Vec<StylusSample>,
    brush: BrushSnapshot,
    color: StrokeColor,
    end_timestamp_ns: u64,
    enqueued_at: Instant,
}

enum TryEnqueueStatus {
    Enqueued(EnqueueOutcome),
    Full(ClosedStrokeRequest),
    Disconnected(ClosedStrokeRequest),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EnqueueOutcome {
    pending: usize,
}

struct MaterializationWorker {
    sender: Option<SyncSender<WorkerRequest>>,
    completed: Receiver<ClosedStrokeCompletion>,
    handle: Option<JoinHandle<WorkerExit>>,
    pending: Arc<AtomicUsize>,
    display_retired: Arc<AtomicBool>,
    export_generations: Arc<Mutex<ExportGenerationGate>>,
    scaled_export: scaled_export::Lane,
    sprite_export: sprite_export::Lane,
    tool_state: tool_state::Pending,
    clipboard: crate::artwork_clipboard::PageCopyWorker,
    live_ink: LiveInkBridge,
}

#[derive(Debug)]
enum ExportEnqueueError {
    Busy,
    Disconnected,
}

/// Serializes export admission with the final replacement. Holding this gate
/// while replacing means a Save accepted before the check is never overwritten
/// by a prior PNG, and a Save accepted afterwards will replace it in turn.
#[derive(Debug, Default)]
struct ExportGenerationGate {
    next: u64,
    latest: u64,
}

impl ExportGenerationGate {
    fn next_generation(&self) -> Result<u64, ()> {
        self.next.checked_add(1).ok_or(())
    }

    fn accept_submission(&mut self, generation: u64) {
        debug_assert!(generation > self.latest);
        self.next = generation;
        self.latest = generation;
    }

    fn is_current(&self, generation: u64) -> bool {
        generation == self.latest
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkerExit {
    Drained,
    FailStop,
    Panicked,
}

struct MaterializationBootstrap {
    worker: MaterializationWorker,
    initial_tiles: TileSnapshot,
    initial_tree: LayerTree,
    initial_canvas: CanvasSpec,
    initial_history: HistoryProjection,
    initial_drawing: DrawingConfig,
    initial_active_layer: LayerId,
    initial_animation: animation::State,
}

use nyatidraw_editor::layer_edit::LayerPixelChange;

#[allow(
    clippy::large_enum_variant,
    reason = "Keep closed strokes inline in the bounded writer queue"
)]
enum WorkerRequest {
    Assisted(Box<WorkerRequest>),
    PaintPath {
        stroke: Box<assistant::Stroke>,
        renderer: nyatidraw_paint_gpu::TileRenderer,
        drawing: DrawingConfig,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
    FrameThumbnail {
        request: nyatidraw_editor_ui::preview::FrameThumbnailRequest,
        reply: SyncSender<frame_previews::Result>,
    },
    Mask {
        command: nyatidraw_api::MaskCommand,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
    AnimationDisplay {
        reply: SyncSender<Result<nyatidraw_editor::animation_display::FrameDisplay, String>>,
    },
    Animation {
        command: nyatidraw_api::AnimationCommand,
        active: LayerId,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
    FlushToolState,
    SaveRecovery,
    RememberProject(PathBuf),
    PickerPreview {
        request: picker_preview::PickerRead,
        reply: SyncSender<Result<picker_preview::PickerFrame, String>>,
    },
    Stroke(ClosedStrokeRequest),
    Edit {
        command: nyatidraw_api::EditCommand,
        target: LayerId,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
    ColorAdjustment {
        command: nyatidraw_api::ColorAdjustmentCommand,
        target: LayerId,
        readback: Option<Result<nyatidraw_paint_gpu::PendingInkReadback, String>>,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
    TransformPose {
        transform: nyatidraw_api::AffineTransform,
        target: LayerId,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
    CommitLayerTree {
        tree: LayerTree,
        pixel_change: Option<LayerPixelChange>,
        replacement: Option<TileSnapshot>,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
    ExportPng {
        generation: u64,
        path: PathBuf,
        reuse_current: bool,
    },
    ExportReducedPng(scaled_export::Request),
    ExportSpriteSheet(sprite_export::Request),
    MoveHistory {
        command: nyatidraw_api::HistoryCommand,
        reply: SyncSender<Result<ArtworkOutcome, EditFailure>>,
    },
}

enum ArtworkOutcome {
    Mask {
        moved: HistoryMove,
        target: nyatidraw_api::RasterEditTarget,
        changed: bool,
    },
    Animation(animation::Outcome),
    ColorAdjustment(color_adjustment::Outcome),
    Edit(EditOutcome),
    Transform(crate::transform_worker::TransformOutcome),
    TransformPose(nyatidraw_api::TransformProjection),
    History(HistoryMove),
}

struct ArtworkJob {
    move_offset: Option<[i32; 2]>,
    color_adjustment: Option<nyatidraw_api::ColorAdjustmentCommand>,
    transform: Option<nyatidraw_api::TransformCommand>,
    transform_cpu_fallback: bool,
    temporary_picker: Option<(u64, u64)>,
    picker_token: Option<picker_preview::PickerToken>,
    received: Receiver<Result<ArtworkOutcome, EditFailure>>,
    active_layer: Option<LayerId>,
    history_timing: Option<HistoryTiming>,
}

struct HistoryMove {
    tiles: Option<TileSnapshot>,
    canvas: Option<CanvasSpec>,
    tree: Option<LayerTree>,
    history: HistoryProjection,
    worker_timing: Option<HistoryWorkerTiming>,
}

enum ProjectSink {
    UntitledRecovery { db: Arc<ProjectDb>, path: PathBuf },
    ExplicitProject { db: Arc<ProjectDb>, path: PathBuf },
}

impl ProjectSink {
    fn db(&self) -> &Arc<ProjectDb> {
        match self {
            Self::UntitledRecovery { db, .. } | Self::ExplicitProject { db, .. } => db,
        }
    }
}

type MaterializationSession = (
    HeadlessStrokeSession,
    TileSnapshot,
    LayerTree,
    CanvasSpec,
    u128,
    ProjectSink,
);

#[cfg(test)]
fn open_materialization_session(
    location: &ProjectLocation,
) -> Result<MaterializationSession, String> {
    let (drawing, _) =
        project_open::Drawing::acquire(location, None).map_err(project_open::describe)?;
    materialization_session(location, drawing)
}

#[allow(clippy::too_many_lines)]
fn materialization_session(
    project_location: &ProjectLocation,
    project_open::Drawing { db, imported }: project_open::Drawing,
) -> Result<MaterializationSession, String> {
    let (path, mode) = match project_location {
        ProjectLocation::Explicit { path, .. } => (path, "durable"),
        ProjectLocation::UntitledRecovery(path) => (path, "untitled-recovery"),
    };
    let stored_layer_tree = db
        .load_layer_tree()
        .map_err(|error| format!("layer-tree-reopen:path={}:error={error}", path.display()))?;
    let persisted_canvas = db
        .load_canvas_spec()
        .map_err(|error| format!("canvas-reopen:path={}:error={error}", path.display()))?;
    let reopened = db.load_reopened().map_err(|error| {
        format!(
            "project-reopen:path={}:error={error}:original-preserved=true",
            path.display()
        )
    })?;
    let layer_tree = if let Some(tree) = stored_layer_tree {
        tree
    } else if reopened.is_some() {
        legacy_layer_tree()
    } else {
        // Explicit synthetic probes exercise group and cross-layer invariants;
        // their fixture must not dictate the user-facing new-document defaults.
        let tree = if [
            DURABILITY_PROBE_ENV,
            PROTOCOL_PROBE_ENV,
            HISTORY_PROBE_ENV,
            INPUT_SAFETY_PROBE_ENV,
            "NAYATI_SYNTHETIC_INK",
        ]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
        {
            legacy_layer_tree()
        } else {
            default_layer_tree()
        };
        // Persist the initial topology before the first stroke so undo-to-empty
        // and later process reopen use the same baseline, not a future default.
        db.persist_layer_tree(&tree)
            .map_err(|error| format!("initial-layer-tree:{error}"))?;
        tree
    };

    if let Some(reopened) = reopened {
        let initial_tiles = reopened.current_tiles().clone();
        let next_id = next_project_id(&reopened)?;
        println!(
            "native-canvas event=project-open mode={mode}-reopened path={} snapshot={} root={:032x} tiles={} history_nodes={} next_id={next_id}",
            path.display(),
            reopened.current_snapshot().0,
            initial_tiles.root().id.0,
            initial_tiles.len(),
            reopened.history().node_count(),
        );
        Ok((
            HeadlessStrokeSession::from_reopened(reopened),
            initial_tiles,
            layer_tree,
            persisted_canvas,
            next_id,
            project_sink(project_location, db),
        ))
    } else {
        let (session, tiles, canvas, next_id) = if let Some(imported) = imported {
            let mut session = HeadlessStrokeSession::new(SnapshotId(0), TileSnapshot::empty());
            let batch = session
                .prepare_structural_change(
                    SnapshotId(1),
                    HistoryNodeId(1),
                    system_timestamp_ns(),
                    imported.tiles,
                )
                .map_err(|error| format!("png-import-prepare:{error:?}"))?;
            db.persist_canvas_spec(imported.canvas)
                .map_err(|error| format!("png-import-canvas:{error}"))?;
            db.persist_layer_tree(&layer_tree)
                .map_err(|error| format!("png-import-layers:{error}"))?;
            db.commit_structural(&batch)
                .map_err(|error| format!("png-import-commit:{error}"))?;
            session
                .accept_structural_change(&batch)
                .map_err(|error| format!("png-import-accept:{error:?}"))?;
            println!(
                "native-canvas event=png-imported path={} project={} width={} height={} tiles={} snapshot=1",
                match project_location {
                    ProjectLocation::Explicit {
                        bootstrap_png: Some(source),
                        ..
                    } => source.display().to_string(),
                    _ => String::new(),
                },
                path.display(),
                imported.canvas.width_px,
                imported.canvas.height_px,
                session.tiles().len(),
            );
            let tiles = session.tiles().clone();
            (session, tiles, imported.canvas, 2)
        } else {
            let tiles = TileSnapshot::empty();
            (
                HeadlessStrokeSession::new(SnapshotId(0), tiles.clone()),
                tiles,
                persisted_canvas,
                1,
            )
        };
        println!(
            "native-canvas event=project-open mode={mode}-empty path={} snapshot={} root={:032x} tiles={} next_id={next_id}",
            path.display(),
            session.current_snapshot().0,
            tiles.root().id.0,
            tiles.len(),
        );
        Ok((
            session,
            tiles,
            layer_tree,
            canvas,
            next_id,
            project_sink(project_location, db),
        ))
    }
}

fn project_sink(project_location: &ProjectLocation, db: ProjectDb) -> ProjectSink {
    let db = Arc::new(db);
    match project_location {
        ProjectLocation::Explicit { path, .. } => ProjectSink::ExplicitProject {
            db,
            path: path.clone(),
        },
        ProjectLocation::UntitledRecovery(path) => ProjectSink::UntitledRecovery {
            db,
            path: path.clone(),
        },
    }
}

fn next_project_id(reopened: &ReopenedProject) -> Result<u128, String> {
    let parts = reopened.clone().into_parts();
    let mut maximum = parts.current_snapshot.0;
    for (head, cursor) in parts.cursors {
        maximum = maximum.max(cursor.snapshot_id.0);
        if let Some(head) = head {
            maximum = maximum.max(head.0);
        }
    }
    maximum
        .checked_add(1)
        .ok_or_else(|| "project identifier space is exhausted".to_owned())
}

fn publish_frame_previews(
    live_ink: &LiveInkBridge,
    tiles: &TileSnapshot,
    tree: &LayerTree,
    canvas: CanvasSpec,
    generation: u64,
) {
    live_ink.invalidate_navigator();
    publish_layer_thumbnail_frames(
        live_ink,
        generation,
        tiles,
        tree,
        raster_layer_ids(tree),
        canvas,
    );
}

fn finish_materialization_worker(
    exit: &std::thread::Result<WorkerExit>,
    worker_live_ink: &LiveInkBridge,
) -> WorkerExit {
    match exit {
        Ok(WorkerExit::Drained) => WorkerExit::Drained,
        Ok(WorkerExit::FailStop) => {
            worker_live_ink.fail_incomplete_export();
            WorkerExit::FailStop
        }
        Ok(WorkerExit::Panicked) => unreachable!("worker loop cannot return panic"),
        Err(_) => {
            worker_live_ink.fail_incomplete_export();
            WorkerExit::Panicked
        }
    }
}

impl MaterializationWorker {
    #[cfg(test)]
    fn start(
        live_ink: LiveInkBridge,
        project_location: &ProjectLocation,
    ) -> Result<MaterializationBootstrap, String> {
        let (drawing, _) = project_open::Drawing::acquire(project_location, None)
            .map_err(project_open::describe)?;
        Self::with_drawing(live_ink, project_location, drawing)
    }

    fn with_drawing(
        live_ink: LiveInkBridge,
        project_location: &ProjectLocation,
        drawing: project_open::Drawing,
    ) -> Result<MaterializationBootstrap, String> {
        let (session, initial_tiles, initial_tree, initial_canvas, next_id, sink) =
            materialization_session(project_location, drawing)?;
        let db = sink.db();
        let (mut tool_preferences, initial_drawing) = tool_state::Store::load(db, &live_ink);
        let initial_active_layer = valid_active_layer(
            &initial_tree,
            tool_preferences.active_layer().unwrap_or(LIVE_LAYER),
        );
        let initial_animation = animation::State::restored(
            db.load_animation_timeline()
                .map_err(|error| format!("animation-load:{error}"))?,
            &initial_tree,
            initial_active_layer,
            tool_preferences.active_frame(),
        );
        let initial_edit_tree = initial_animation.edit_tree(&initial_tree);
        let initial_active_layer = valid_active_layer(
            &initial_edit_tree,
            initial_animation.preferred_layer(initial_active_layer, None),
        );
        let initial_drawing = initial_drawing.unwrap_or_else(|| {
            DrawingConfig::from_projection(&nyatidraw_api::UiProjection::empty())
        });
        let tool_state = tool_state::Pending::default();
        let worker_tool_state = tool_state.clone();
        let initial_history = session.history_projection();
        publish_frame_previews(
            &live_ink,
            &initial_tiles,
            &initial_edit_tree,
            initial_canvas,
            1,
        );
        let (sender, receiver) = sync_channel(MATERIALIZATION_QUEUE_CAPACITY);
        let (completed_sender, completed) = sync_channel(CLOSED_STROKE_COMPLETION_QUEUE_CAPACITY);
        let pending = Arc::new(AtomicUsize::new(0));
        let worker_pending = Arc::clone(&pending);
        let display_retired = Arc::new(AtomicBool::new(false));
        let worker_display_retired = Arc::clone(&display_retired);
        let export_generations = Arc::new(Mutex::new(ExportGenerationGate::default()));
        let worker_export_generations = Arc::clone(&export_generations);
        let worker_preview_tree = initial_tree.clone();
        let worker_animation = initial_animation.clone();
        let worker_live_ink = live_ink.clone();
        let handle = thread::Builder::new()
            .name("nyatidraw-project-writer".into())
            .spawn(move || {
                let exit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let db = sink.db();
                    tool_preferences.initialize(db, &initial_drawing, &worker_live_ink);
                    materialization_loop(
                        &receiver,
                        &completed_sender,
                        worker_display_retired.as_ref(),
                        worker_pending.as_ref(),
                        session,
                        worker_preview_tree,
                        worker_animation,
                        initial_canvas,
                        next_id,
                        &sink,
                        &worker_live_ink,
                        worker_export_generations.as_ref(),
                        &worker_tool_state,
                        &mut tool_preferences,
                    )
                }));
                finish_materialization_worker(&exit, &worker_live_ink)
            })
            .map_err(|error| format!("project-writer-thread:{error}"))?;
        Ok(MaterializationBootstrap {
            worker: Self {
                sender: Some(sender),
                completed,
                handle: Some(handle),
                pending,
                display_retired,
                export_generations,
                scaled_export: scaled_export::Lane::default(),
                sprite_export: sprite_export::Lane::default(),
                tool_state,
                clipboard: crate::artwork_clipboard::PageCopyWorker::default(),
                live_ink,
            },
            initial_tiles,
            initial_tree,
            initial_canvas,
            initial_history,
            initial_drawing,
            initial_active_layer,
            initial_animation,
        })
    }

    fn persist_active_layer(&self, layer: LayerId) {
        if self.tool_state.submit_active_layer(layer)
            && let Some(sender) = &self.sender
        {
            let _ = sender.try_send(WorkerRequest::FlushToolState);
        }
    }

    fn persist_tool_state(&self, drawing: &DrawingConfig) {
        if self.tool_state.submit(drawing)
            && let Some(sender) = &self.sender
        {
            let _ = sender.try_send(WorkerRequest::FlushToolState);
        }
    }

    fn remember_project(&self, path: PathBuf) {
        if let Some(sender) = &self.sender
            && sender
                .try_send(WorkerRequest::RememberProject(path))
                .is_err()
        {
            self.live_ink.publish_activation_notice(
                "최근 그림 목록을 갱신하지 못했습니다. 작품 저장에는 영향이 없습니다.".into(),
            );
        }
    }

    fn try_enqueue(&self, request: ClosedStrokeRequest) -> TryEnqueueStatus {
        let Some(sender) = self.sender.as_ref() else {
            return TryEnqueueStatus::Disconnected(request);
        };
        self.pending.fetch_add(1, Ordering::Relaxed);
        match sender.try_send(WorkerRequest::Stroke(request)) {
            Ok(()) => TryEnqueueStatus::Enqueued(EnqueueOutcome {
                pending: self.pending.load(Ordering::Relaxed),
            }),
            Err(TrySendError::Full(WorkerRequest::Stroke(request))) => {
                self.pending.fetch_sub(1, Ordering::Relaxed);
                TryEnqueueStatus::Full(request)
            }
            Err(TrySendError::Disconnected(WorkerRequest::Stroke(request))) => {
                self.pending.fetch_sub(1, Ordering::Relaxed);
                TryEnqueueStatus::Disconnected(request)
            }
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                unreachable!("this send always wraps a stroke")
            }
        }
    }

    fn reserve_export(&self) -> Result<u64, ()> {
        // Acceptance supersedes older work even while this request waits for
        // an active stroke. Final replacement uses the same generation gate.
        let generation = {
            let mut generations = self
                .export_generations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let generation = generations.next_generation()?;
            generations.accept_submission(generation);
            generation
        };
        self.live_ink
            .publish_export_status(ExportStatus::Waiting { generation });
        Ok(generation)
    }

    fn enqueue_recovery_save(&self) -> Result<(), ExportEnqueueError> {
        self.sender
            .as_ref()
            .ok_or(ExportEnqueueError::Disconnected)?
            .try_send(WorkerRequest::SaveRecovery)
            .map_err(|error| match error {
                TrySendError::Full(_) => ExportEnqueueError::Busy,
                TrySendError::Disconnected(_) => ExportEnqueueError::Disconnected,
            })
    }

    fn enqueue_export(
        &self,
        generation: u64,
        path: PathBuf,
        shutdown: bool,
    ) -> Result<(), ExportEnqueueError> {
        let sender = self
            .sender
            .as_ref()
            .ok_or(ExportEnqueueError::Disconnected)?;
        let request = WorkerRequest::ExportPng {
            generation,
            path,
            reuse_current: shutdown,
        };
        // Never hold the replacement gate while waiting on worker capacity:
        // an older encoder may need it before it can free that capacity.
        if shutdown {
            sender
                .send(request)
                .map_err(|_| ExportEnqueueError::Disconnected)?;
        } else {
            sender.try_send(request).map_err(|error| match error {
                TrySendError::Full(_) => ExportEnqueueError::Busy,
                TrySendError::Disconnected(_) => ExportEnqueueError::Disconnected,
            })?;
        }
        self.live_ink
            .publish_export_status(ExportStatus::Queued { generation });
        Ok(())
    }

    /// Only the retiring canvas owner may waive display delivery. Closed
    /// strokes still wait for their GPU copy and durable transaction.
    fn retire_display(&self) {
        self.display_retired.store(true, Ordering::Release);
    }

    fn enqueue_for_shutdown(&self, request: ClosedStrokeRequest) -> Result<(), ()> {
        let Some(sender) = self.sender.as_ref() else {
            return Err(());
        };
        self.pending.fetch_add(1, Ordering::Relaxed);
        if sender.send(WorkerRequest::Stroke(request)).is_err() {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            return Err(());
        }
        Ok(())
    }

    fn drain_completed(&self, output: &mut Vec<ClosedStrokeCompletion>) {
        output.extend(self.completed.try_iter());
    }
}

impl Drop for MaterializationWorker {
    fn drop(&mut self) {
        self.retire_display();
        drop(self.sender.take());
        let Some(handle) = self.handle.take() else {
            return;
        };
        let pending_before_join = self.pending.load(Ordering::Relaxed);
        let (status, close_guarantee) = match handle.join() {
            Ok(WorkerExit::Drained) => ("drained-and-joined", "latest-queued-closed-stroke"),
            Ok(WorkerExit::FailStop) => ("fail-stop-joined", "not-established"),
            Ok(WorkerExit::Panicked) | Err(_) => ("panicked", "not-established"),
        };
        let pending_after_join = self.pending.load(Ordering::Relaxed);
        if status != "drained-and-joined" || pending_after_join != 0 {
            self.live_ink.publish_workspace_error(
                "The project writer stopped before all accepted artwork was saved".into(),
            );
        }
        println!(
            "live-ink event=materialization-worker-shutdown mode={status} pending_before_join={pending_before_join} pending_after_join={pending_after_join} close_guarantee={close_guarantee}"
        );
    }
}

struct ClosedStrokeCompletion {
    snapshot: TileSnapshot,
    mask: bool,
    ordinal: u64,
    stroke_generation: u64,
    tiles: Vec<TileKey>,
    history: Option<HistoryProjection>,
}

/// Deferred GPU uploads carry no pixels and cannot roll back committed artwork.
struct DeferredTileUpload {
    ordinal: u64,
    stroke_generation: u64,
    tiles: Vec<TileKey>,
}

/// Adopt accepted session tiles even when a newer GPU preview hides them.
/// Retire the union of authoritative changes and that generation's GPU-only
/// tiles (including zero-coverage corners); an absent tile is transparent.
fn adopt_materialized_completions(
    committed_tiles: &mut TileSnapshot,
    pending_uploads: &mut Vec<DeferredTileUpload>,
    preview_generations: &BTreeMap<TileKey, u64>,
    completed: impl IntoIterator<Item = ClosedStrokeCompletion>,
) -> Option<HistoryProjection> {
    let mut latest_history = None;
    for completion in completed {
        if let Some(history) = completion.history {
            latest_history = Some(history);
        }
        let generation = completion.stroke_generation;
        let mut tiles = Vec::with_capacity(completion.tiles.len());
        *committed_tiles = completion.snapshot;
        for key in completion.tiles {
            if preview_generations
                .get(&key)
                .is_none_or(|&latest| latest < generation)
            {
                tiles.push(key);
            }
        }
        tiles.extend(
            preview_generations
                .iter()
                .filter_map(|(&key, &latest)| (latest == generation).then_some(key)),
        );
        pending_uploads.push(DeferredTileUpload {
            ordinal: completion.ordinal,
            stroke_generation: completion.stroke_generation,
            tiles,
        });
    }
    latest_history
}

/// Publishes the CPU payload which retires a committed live GPU preview.
///
/// This must never wait: a saturated UI-facing lane can occur while the event
/// loop is closing, and waiting here would prevent the writer from exiting and
/// `Drop` from joining it. Once the owner explicitly retires the display, CPU
/// durability no longer depends on delivering its disposable GPU payload.
/// While the display is live, a full/disconnected lane still quarantines input
/// and fail-stops the worker rather than silently losing a preview update.
fn publish_closed_completion(
    completed: &SyncSender<ClosedStrokeCompletion>,
    display_retired: &AtomicBool,
    live_ink: &LiveInkBridge,
    completion: ClosedStrokeCompletion,
) -> bool {
    let ordinal = completion.ordinal;
    let tile_count = completion.tiles.len();
    if display_retired.load(Ordering::Acquire) {
        println!(
            "live-ink event=closed-tile-completion-retired stroke={ordinal} tiles={tile_count} reason=display-owner-shutdown session-accepted=true"
        );
        return true;
    }
    match completed.try_send(completion) {
        Ok(()) => {
            live_ink.request_redraw();
            true
        }
        Err(_) if display_retired.load(Ordering::Acquire) => {
            // Shutdown may race the non-blocking send. A retired display
            // cannot turn an otherwise successful commit into a drain failure.
            println!(
                "live-ink event=closed-tile-completion-retired stroke={ordinal} tiles={tile_count} reason=display-owner-shutdown session-accepted=true"
            );
            true
        }
        Err(TrySendError::Full(_)) => {
            eprintln!(
                "live-ink event=closed-tile-completion-failed stroke={ordinal} tiles={tile_count} reason=completion-queue-full session-accepted=true worker=fail-stop"
            );
            live_ink.publish_workspace_error(format!(
                "Drawing stopped after stroke {ordinal} was saved because its exact tile update could not retire the GPU preview"
            ));
            false
        }
        Err(TrySendError::Disconnected(_)) => {
            eprintln!(
                "live-ink event=closed-tile-completion-failed stroke={ordinal} tiles={tile_count} reason=completion-receiver-disconnected session-accepted=true worker=fail-stop"
            );
            live_ink.publish_workspace_error(format!(
                "Drawing stopped after stroke {ordinal} was saved because its exact tile update lost its display receiver"
            ));
            false
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn materialization_loop(
    receiver: &Receiver<WorkerRequest>,
    completed: &SyncSender<ClosedStrokeCompletion>,
    display_retired: &AtomicBool,
    pending: &AtomicUsize,
    mut session: HeadlessStrokeSession,
    mut preview_tree: LayerTree,
    mut animation_state: animation::State,
    mut preview_canvas: CanvasSpec,
    mut next_id: u128,
    sink: &ProjectSink,
    live_ink: &LiveInkBridge,
    export_generations: &Mutex<ExportGenerationGate>,
    tool_state: &tool_state::Pending,
    tool_preferences: &mut tool_state::Store,
) -> WorkerExit {
    let mut processed = 0_u64;
    let mut last_export: Option<export_receipt::ExportReceipt> = None;
    // This is intentionally independent of the project snapshot id: undo can
    // select an older durable snapshot while still needing a newer mailbox
    // publication than the frame currently visible in the editor.
    let mut thumbnail_generation = 1_u64;
    let mut exit = WorkerExit::Drained;
    let mut selection = None;
    let mut transform_worker = crate::transform_worker::TransformWorker::default();
    let mut color_worker = color_adjustment::Worker::default();
    let db = sink.db();
    let mut writer = StrokeWriter::new(sink, live_ink);
    let durability = if writer.buffered() {
        "queued"
    } else {
        "redb-immediate"
    };
    loop {
        let work = match writer.receive(receiver) {
            Ok(Some(work)) => work,
            Ok(None) => break,
            Err(error) => {
                live_ink.publish_workspace_error(format!("저장 실패: {error}"));
                exit = WorkerExit::FailStop;
                break;
            }
        };
        let (work, origin) = match work {
            WorkerRequest::Assisted(inner) => (*inner, nyatidraw_api::HistoryOrigin::Assistant),
            other => (other, nyatidraw_api::HistoryOrigin::Editor),
        };
        session.set_history_origin(origin);
        tool_state.flush(tool_preferences, db, live_ink);
        // Dequeue freed a bounded writer slot. Wake a Save retained by the
        // canvas even when this work only changes metadata or exports a PNG.
        live_ink.request_redraw();
        let work = match work {
            WorkerRequest::TransformPose {
                transform,
                target,
                reply,
            } => {
                let result = transform_worker.preview_on_gpu(
                    transform,
                    target,
                    preview_canvas,
                    &preview_tree,
                    &selection,
                    &mut session,
                    db,
                );
                let _ = reply.send(result.map(ArtworkOutcome::TransformPose));
                live_ink.request_redraw();
                continue;
            }
            work => work,
        };
        let probe = match &work {
            WorkerRequest::Edit {
                command: EditCommand::ResizePage { .. } | EditCommand::CropPageToSelection,
                reply,
                ..
            } => Some(("page", reply)),
            WorkerRequest::MoveHistory { reply, .. } => Some(("history", reply)),
            WorkerRequest::CommitLayerTree { reply, .. } => Some(("layer", reply)),
            _ => None,
        };
        if let Some((kind, reply)) = probe
            && let Err(reason) = crate::edit_worker::pause_artwork_probe(kind)
        {
            let _ = reply.send(Err(EditFailure::Rejected(reason)));
            live_ink.request_redraw();
            continue;
        }
        let edit_tree = animation_state.edit_tree(&preview_tree);
        let mut request = match work {
            WorkerRequest::Assisted(_) => unreachable!("origin unwrapped before dispatch"),
            WorkerRequest::PaintPath {
                stroke,
                renderer,
                drawing,
                reply,
            } => {
                let result = stroke.commit(
                    renderer,
                    &drawing,
                    &mut session,
                    &edit_tree,
                    selection.as_ref(),
                    db,
                    &mut next_id,
                );
                if result.is_ok() {
                    live_ink.invalidate_navigator();
                    thumbnail_generation = thumbnail_generation.saturating_add(1);
                    publish_layer_thumbnail_frames(
                        live_ink,
                        thumbnail_generation,
                        session.tiles(),
                        &preview_tree,
                        raster_layer_ids(&edit_tree),
                        preview_canvas,
                    );
                }
                if let Err(EditFailure::Fatal(message)) = &result {
                    live_ink.publish_workspace_error(message.clone());
                    exit = WorkerExit::FailStop;
                }
                let fatal = matches!(result, Err(EditFailure::Fatal(_)));
                let _ = reply.send(result.map(ArtworkOutcome::Edit));
                live_ink.request_redraw();
                if fatal {
                    break;
                }
                continue;
            }
            WorkerRequest::TransformPose { .. } => {
                unreachable!("handled before frame tree projection")
            }
            WorkerRequest::FrameThumbnail { request, reply } => {
                let result = frame_previews::render(
                    &request,
                    &preview_tree,
                    session.tiles(),
                    animation_state.timeline.as_ref(),
                    preview_canvas,
                );
                let _ = reply.send(result);
                live_ink.request_redraw();
                continue;
            }
            WorkerRequest::AnimationDisplay { reply } => {
                let result = nyatidraw_editor::animation_display::build_frame_display(
                    &preview_tree,
                    session.tiles(),
                    animation_state.timeline.as_ref(),
                    animation_state.editing_frame,
                    preview_canvas,
                    true,
                    128 * 1024 * 1024,
                );
                let _ = reply.send(result);
                live_ink.request_redraw();
                continue;
            }
            WorkerRequest::Animation {
                command,
                active,
                reply,
            } => {
                let result = animation::execute(
                    command,
                    &mut animation_state,
                    &mut preview_tree,
                    active,
                    preview_canvas,
                    &mut session,
                    &mut next_id,
                    db,
                );
                let failed = matches!(result, Err(EditFailure::Fatal(_)));
                if result.is_ok() {
                    selection = None;
                    last_export = None;
                    tool_preferences.persist_active_frame(
                        db,
                        animation_state.editing_frame,
                        live_ink,
                    );
                    let edit_tree = animation_state.edit_tree(&preview_tree);
                    live_ink.invalidate_navigator();
                    thumbnail_generation = thumbnail_generation.saturating_add(1);
                    publish_layer_thumbnail_frames(
                        live_ink,
                        thumbnail_generation,
                        session.tiles(),
                        &preview_tree,
                        raster_layer_ids(&edit_tree),
                        preview_canvas,
                    );
                }
                let _ = reply.send(result.map(ArtworkOutcome::Animation));
                live_ink.request_redraw();
                if failed {
                    exit = WorkerExit::FailStop;
                    break;
                }
                continue;
            }
            WorkerRequest::FlushToolState => continue,
            WorkerRequest::SaveRecovery => {
                live_ink.publish_activation_notice(
                    "자동 복구 파일에 저장했습니다. 파일 이름을 정하려면 ‘다른 이름으로 저장’을 선택하세요.".into(),
                );
                continue;
            }
            WorkerRequest::RememberProject(path) => {
                if !crate::mcp::enabled()
                    && let Err(error) = crate::recent_projects::record_opened(path)
                {
                    live_ink
                        .publish_activation_notice(format!("최근 그림 목록 저장 실패: {error}"));
                }
                live_ink.notify_ui();
                continue;
            }
            WorkerRequest::PickerPreview { request, reply } => {
                let result = picker_preview::sample_patch(request, session.tiles(), &edit_tree);
                let _ = reply.send(result);
                live_ink.request_redraw();
                continue;
            }
            WorkerRequest::Mask { command, reply } => {
                let result = masks::execute(
                    command,
                    &mut preview_tree,
                    &animation_state,
                    &mut session,
                    selection.as_deref(),
                    &mut next_id,
                    db,
                );
                let failed = matches!(result, Err(EditFailure::Fatal(_)));
                if matches!(
                    &result,
                    Ok(ArtworkOutcome::Mask {
                        moved: HistoryMove { tree: Some(_), .. },
                        ..
                    })
                ) {
                    selection = None;
                }
                if result.is_ok() {
                    last_export = None;
                    live_ink.invalidate_navigator();
                    thumbnail_generation = thumbnail_generation.saturating_add(1);
                    publish_layer_thumbnail_frames(
                        live_ink,
                        thumbnail_generation,
                        session.tiles(),
                        &preview_tree,
                        [command.layer()],
                        preview_canvas,
                    );
                }
                let _ = reply.send(result);
                live_ink.request_redraw();
                if failed {
                    exit = WorkerExit::FailStop;
                    break;
                }
                continue;
            }
            WorkerRequest::Stroke(request) => request,
            WorkerRequest::ColorAdjustment {
                command,
                target,
                readback,
                reply,
            } => {
                if edit_tree.raster(target).is_none() {
                    let _ = reply.send(Err(EditFailure::Rejected(
                        "Color adjustment target is outside the current frame".into(),
                    )));
                    live_ink.request_redraw();
                    continue;
                }
                let result = color_worker.resolve(readback).and_then(|tiles| {
                    color_worker.execute(
                        command,
                        target,
                        &preview_tree,
                        &selection,
                        &mut session,
                        &mut next_id,
                        db,
                        tiles,
                    )
                });
                if let Ok(outcome) = &result
                    && outcome.history.is_some()
                {
                    last_export = None;
                    live_ink.invalidate_navigator();
                    thumbnail_generation = thumbnail_generation.saturating_add(1);
                    publish_layer_thumbnail_frames(
                        live_ink,
                        thumbnail_generation,
                        session.tiles(),
                        &preview_tree,
                        [target],
                        preview_canvas,
                    );
                }
                let failed = matches!(result, Err(EditFailure::Fatal(_)));
                if let Err(EditFailure::Fatal(reason)) = &result {
                    live_ink.publish_workspace_error(reason.clone());
                }
                let _ = reply.send(result.map(ArtworkOutcome::ColorAdjustment));
                live_ink.request_redraw();
                if failed {
                    exit = WorkerExit::FailStop;
                    break;
                }
                continue;
            }
            WorkerRequest::Edit {
                command,
                target,
                reply,
            } => {
                let continuing_transform = matches!(
                    command,
                    EditCommand::FreeTransform(
                        nyatidraw_api::TransformCommand::Preview(_)
                            | nyatidraw_api::TransformCommand::Commit { .. }
                            | nyatidraw_api::TransformCommand::Cancel
                    )
                );
                if (!continuing_transform && edit_tree.raster(target).is_none())
                    || (animation_state.timeline.is_some()
                        && matches!(
                            &command,
                            EditCommand::CropPageToSelection | EditCommand::PasteSelection
                        ))
                {
                    let _ = reply.send(Err(EditFailure::Rejected("Edit target is outside the current frame or requires a document-wide transaction".into())));
                    live_ink.request_redraw();
                    continue;
                }
                if let EditCommand::FreeTransform(nyatidraw_api::TransformCommand::BeginGroup(
                    group,
                )) = &command
                    && (*group == edit_tree.root().id
                        || edit_tree
                            .ancestors(nyatidraw_api::LayerTreeNodeId::Group(*group))
                            .is_none())
                {
                    let _ = reply.send(Err(EditFailure::Rejected(
                        "Group is outside the current frame".into(),
                    )));
                    live_ink.request_redraw();
                    continue;
                }
                let started = Instant::now();
                if color_worker.active() {
                    let _ = reply.send(Err(EditFailure::Rejected(
                        "색 보정을 확정하거나 취소한 뒤 편집하세요.".into(),
                    )));
                    live_ink.request_redraw();
                    continue;
                }
                if let EditCommand::FreeTransform(command) = command {
                    let result = transform_worker.execute(
                        command,
                        target,
                        preview_canvas,
                        &preview_tree,
                        &mut selection,
                        &mut session,
                        &mut next_id,
                        db,
                    );
                    if let Ok(outcome) = &result
                        && outcome.committed
                    {
                        preview_tree = outcome.tree.clone();
                        if let Err(error) = animation_state.reconcile_layers(&preview_tree) {
                            let _ = reply.send(Err(EditFailure::Fatal(error)));
                            live_ink.request_redraw();
                            exit = WorkerExit::FailStop;
                            break;
                        }
                        live_ink.invalidate_navigator();
                        thumbnail_generation = thumbnail_generation.saturating_add(1);
                        publish_layer_thumbnail_frames(
                            live_ink,
                            thumbnail_generation,
                            session.tiles(),
                            &preview_tree,
                            raster_layer_ids(&animation_state.edit_tree(&preview_tree)),
                            preview_canvas,
                        );
                    }
                    let failed = matches!(result, Err(EditFailure::Fatal(_)));
                    if let Err(EditFailure::Fatal(reason)) = &result {
                        live_ink.publish_workspace_error(reason.clone());
                    }
                    let _ = reply.send(result.map(ArtworkOutcome::Transform));
                    live_ink.request_redraw();
                    if failed {
                        exit = WorkerExit::FailStop;
                        break;
                    }
                    continue;
                }
                let result = crate::edit_worker::execute(
                    command,
                    target,
                    preview_canvas,
                    &edit_tree,
                    &mut selection,
                    &mut session,
                    &mut next_id,
                    db,
                );
                let failed = matches!(result, Err(EditFailure::Fatal(_)));
                match &result {
                    Ok(outcome) if outcome.tiles.is_some() => {
                        if let Some(tree) = &outcome.tree {
                            preview_tree = tree.clone();
                        }
                        if let Some(canvas) = outcome.canvas {
                            preview_canvas = canvas;
                        }
                        live_ink.invalidate_navigator();
                        thumbnail_generation = thumbnail_generation.saturating_add(1);
                        publish_layer_thumbnail_frames(
                            live_ink,
                            thumbnail_generation,
                            session.tiles(),
                            &preview_tree,
                            raster_layer_ids(&animation_state.edit_tree(&preview_tree)),
                            preview_canvas,
                        );
                    }
                    Err(EditFailure::Fatal(reason)) => {
                        live_ink.publish_workspace_error(reason.clone());
                    }
                    Err(EditFailure::Rejected(reason)) => {
                        eprintln!("native-canvas event=edit-rejected reason={reason}");
                    }
                    Ok(_) => {}
                }
                println!(
                    "native-canvas event=edit-finished elapsed_us={} snapshot={} fatal={failed}",
                    started.elapsed().as_micros(),
                    session.current_snapshot().0
                );
                let _ = reply.send(result.map(ArtworkOutcome::Edit));
                live_ink.request_redraw();
                if failed {
                    exit = WorkerExit::FailStop;
                    break;
                }
                continue;
            }
            WorkerRequest::ExportSpriteSheet(request) => {
                request.run(
                    session.tiles(),
                    &preview_tree,
                    animation_state.timeline.as_ref(),
                    preview_canvas,
                    live_ink,
                );
                continue;
            }
            WorkerRequest::ExportReducedPng(request) => {
                request.run(session.tiles(), &edit_tree, preview_canvas, live_ink);
                continue;
            }
            WorkerRequest::ExportPng {
                generation,
                path,
                reuse_current,
            } => {
                let current = export_generations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_current(generation);
                if !current {
                    println!(
                        "native-canvas event=png-export-skipped generation={} path={} reason=superseded-before-start",
                        generation,
                        path.display(),
                    );
                    continue;
                }
                if reuse_current
                    && last_export
                        .as_ref()
                        .is_some_and(|receipt| receipt.matches(session.current_snapshot(), &path))
                {
                    live_ink.publish_export_status(ExportStatus::Current { generation });
                    println!(
                        "native-canvas event=png-export-skipped generation={} path={} reason=already-current",
                        generation,
                        path.display(),
                    );
                    continue;
                }
                live_ink.publish_export_status(ExportStatus::Running { generation });
                if live_ink.is_closing() {
                    live_ink.publish_close_status(CloseStatus::Exporting);
                }
                match export_current_png(
                    &path,
                    session.tiles(),
                    &edit_tree,
                    preview_canvas,
                    generation,
                    export_generations,
                ) {
                    Ok(ExportPngOutcome::Replaced) => {
                        last_export = export_receipt::ExportReceipt::capture(
                            session.current_snapshot(),
                            &path,
                        );
                        live_ink.publish_export_status(ExportStatus::Current { generation });
                        println!(
                            "native-canvas event=png-export-finished generation={} path={} snapshot={} root={:032x}",
                            generation,
                            path.display(),
                            session.current_snapshot().0,
                            session.tiles().root().id.0,
                        );
                    }
                    Ok(ExportPngOutcome::Superseded { latest }) => println!(
                        "native-canvas event=png-export-skipped generation={} latest_generation={} path={} reason=superseded-before-replace",
                        generation,
                        latest,
                        path.display(),
                    ),
                    Err(error) => {
                        live_ink.publish_export_status(ExportStatus::Failed { generation });
                        eprintln!(
                            "native-canvas event=png-export-failed generation={} path={} snapshot={} error={} project_durability=unaffected",
                            generation,
                            path.display(),
                            session.current_snapshot().0,
                            error,
                        );
                    }
                }
                if std::env::var_os("NAYATI_ANIMATION_PROBE").is_some() {
                    live_ink.request_redraw();
                }
                continue;
            }
            WorkerRequest::MoveHistory { command, reply } => {
                if color_worker.active() {
                    let _ = reply.send(Err(EditFailure::Rejected(
                        "색 보정을 확정하거나 취소한 뒤 이력을 변경하세요.".into(),
                    )));
                    live_ink.request_redraw();
                    continue;
                }
                let mut worker_timing = HistoryWorkerTiming::begin();
                if let nyatidraw_api::HistoryCommand::ShowRedoBranches { after } = command {
                    let _ = reply.send(Ok(ArtworkOutcome::History(HistoryMove {
                        tiles: None,
                        canvas: None,
                        tree: None,
                        history: session.history_projection_after(after),
                        worker_timing: None,
                    })));
                    live_ink.request_redraw();
                    continue;
                }
                let prepared = match command {
                    nyatidraw_api::HistoryCommand::Undo => session.prepare_undo_cursor(),
                    nyatidraw_api::HistoryCommand::Redo => session.prepare_redo_cursor(),
                    nyatidraw_api::HistoryCommand::RedoTo(candidate) => {
                        session.prepare_redo_to_cursor(candidate)
                    }
                    nyatidraw_api::HistoryCommand::ShowRedoBranches { .. } => {
                        unreachable!("handled above")
                    }
                };
                let previous_layer = tool_preferences.active_layer().unwrap_or(LIVE_LAYER);
                let previous_track = animation_state
                    .timeline
                    .as_ref()
                    .and_then(|timeline| timeline.track_of_layer(previous_layer));
                let mut result = prepared
                    .map_err(|error| EditFailure::Rejected(format!("history-prepare:{error:?}")))
                    .and_then(|prepared| {
                        HistoryWorkerTiming::mark(&mut worker_timing, HistoryWorkerStep::Prepared);
                        let target = prepared.target();
                        if let Some(tiles) =
                            writer.move_pending(target).map_err(EditFailure::Fatal)?
                        {
                            session
                                .accept_history_cursor_move(prepared, tiles.clone())
                                .map_err(|e| EditFailure::Fatal(format!("history-accept:{e:?}")))?;
                            last_export = None;
                            selection = None;
                            return Ok(HistoryMove {
                                tiles: Some(tiles),
                                canvas: Some(preview_canvas),
                                tree: Some(preview_tree.clone()),
                                history: session.history_projection(),
                                worker_timing: None,
                            });
                        }
                        let tiles = db
                            .load_cursor_tiles(target)
                            .map_err(|error| EditFailure::Fatal(format!("history-load:{error}")))?;
                        HistoryWorkerTiming::mark(
                            &mut worker_timing,
                            HistoryWorkerStep::TilesLoaded,
                        );
                        let tree = db
                            .load_cursor_layer_tree(target)
                            .map_err(|error| {
                                EditFailure::Fatal(format!("history-tree-load:{error}"))
                            })?
                            .unwrap_or_else(legacy_layer_tree);
                        let timeline =
                            db.load_cursor_animation_timeline(target).map_err(|error| {
                                EditFailure::Fatal(format!("history-animation-load:{error}"))
                            })?;
                        let canvas = db.load_cursor_canvas_spec(target).map_err(|error| {
                            EditFailure::Fatal(format!("history-page-load:{error}"))
                        })?;
                        HistoryWorkerTiming::mark(
                            &mut worker_timing,
                            HistoryWorkerStep::MetadataLoaded,
                        );
                        db.persist_history_cursor(target).map_err(|error| {
                            EditFailure::Fatal(format!("history-persist:{error}"))
                        })?;
                        HistoryWorkerTiming::mark(
                            &mut worker_timing,
                            HistoryWorkerStep::CursorPersisted,
                        );
                        session
                            .accept_history_cursor_move(prepared, tiles.clone())
                            .map_err(|error| {
                                EditFailure::Fatal(format!("history-accept:{error:?}"))
                            })?;
                        HistoryWorkerTiming::mark(
                            &mut worker_timing,
                            HistoryWorkerStep::SessionAccepted,
                        );
                        animation_state = animation::State::restored(
                            timeline,
                            &tree,
                            tool_preferences.active_layer().unwrap_or(LIVE_LAYER),
                            animation_state.editing_frame,
                        );
                        tool_preferences.persist_active_frame(
                            db,
                            animation_state.editing_frame,
                            live_ink,
                        );
                        preview_tree = tree.clone();
                        preview_canvas = canvas;
                        last_export = None;
                        selection = None;
                        Ok(HistoryMove {
                            tiles: Some(tiles),
                            canvas: Some(canvas),
                            tree: Some(tree),
                            history: session.history_projection(),
                            worker_timing: None,
                        })
                    });
                let failed = matches!(result, Err(EditFailure::Fatal(_)));
                if let Err(EditFailure::Fatal(error)) = &result {
                    live_ink
                        .publish_workspace_error(format!("History could not be restored: {error}"));
                } else if let Err(EditFailure::Rejected(error)) = &result {
                    eprintln!("native-canvas event=history-move-rejected error={error}");
                } else {
                    live_ink.invalidate_navigator();
                    thumbnail_generation = thumbnail_generation.saturating_add(1);
                    publish_layer_thumbnail_frames(
                        live_ink,
                        thumbnail_generation,
                        session.tiles(),
                        &preview_tree,
                        raster_layer_ids(&animation_state.edit_tree(&preview_tree)),
                        preview_canvas,
                    );
                }
                HistoryWorkerTiming::mark(&mut worker_timing, HistoryWorkerStep::ReplyReady);
                if let Ok(moved) = &mut result {
                    moved.worker_timing = worker_timing;
                }
                let _ = reply.send(result.map(|moved| {
                    ArtworkOutcome::Animation(animation::Outcome {
                        state: animation_state.clone(),
                        active_layer: valid_active_layer(
                            &animation_state.edit_tree(&preview_tree),
                            animation_state.preferred_layer(previous_layer, previous_track),
                        ),
                        artwork_changed: moved.tiles.is_some(),
                        moved,
                    })
                }));
                live_ink.request_redraw();
                if failed {
                    exit = WorkerExit::FailStop;
                    break;
                }
                continue;
            }
            WorkerRequest::CommitLayerTree {
                tree,
                pixel_change,
                replacement,
                reply,
            } => {
                if color_worker.active() {
                    let _ = reply.send(Err(EditFailure::Rejected(
                        "색 보정을 확정하거나 취소한 뒤 레이어를 변경하세요.".into(),
                    )));
                    live_ink.request_redraw();
                    continue;
                }
                let result = (|| -> Result<HistoryMove, String> {
                    let next = next_id
                        .checked_add(1)
                        .ok_or("project identifier space exhausted")?;
                    let mut after = replacement.unwrap_or_else(|| {
                        nyatidraw_editor::layer_edit::retain_layer_tiles(session.tiles(), &tree)
                    });
                    if let Some(change) = pixel_change {
                        after =
                            change.apply_to_tree(&after, preview_canvas, &preview_tree, &tree)?;
                    }
                    let batch = session
                        .prepare_structural_change(
                            SnapshotId(next_id),
                            HistoryNodeId(next_id),
                            system_timestamp_ns(),
                            after.clone(),
                        )
                        .map_err(|error| format!("layer history prepare: {error:?}"))?;
                    let mut candidate = animation_state.clone();
                    candidate.reconcile_layers(&tree)?;
                    if candidate.timeline.is_some() {
                        db.commit_structural_with_document_metadata(
                            &batch,
                            &tree,
                            preview_canvas,
                            candidate.timeline.as_ref(),
                        )
                    } else {
                        db.commit_structural_with_layer_tree(&batch, &tree)
                    }
                    .map_err(|error| format!("layer history commit: {error}"))?;
                    session
                        .accept_structural_change(&batch)
                        .map_err(|error| format!("layer history accept: {error:?}"))?;
                    next_id = next;
                    animation_state = candidate;
                    preview_tree = tree.clone();
                    selection = None;
                    Ok(HistoryMove {
                        tiles: Some(after),
                        canvas: None,
                        tree: Some(tree),
                        history: session.history_projection(),
                        worker_timing: None,
                    })
                })();
                if let Err(error) = &result {
                    live_ink.publish_workspace_error(format!(
                        "Layer change could not be saved: {error}"
                    ));
                } else {
                    live_ink.invalidate_navigator();
                    thumbnail_generation = thumbnail_generation.saturating_add(1);
                    publish_layer_thumbnail_frames(
                        live_ink,
                        thumbnail_generation,
                        session.tiles(),
                        &preview_tree,
                        raster_layer_ids(&animation_state.edit_tree(&preview_tree)),
                        preview_canvas,
                    );
                    println!(
                        "native-canvas event=layer-tree-persisted mode=redb-immediate snapshot={} root={:032x} nodes=metadata",
                        session.current_snapshot().0,
                        session.tiles().root().id.0
                    );
                }
                let failed = result.is_err();
                let _ = reply.send(
                    result
                        .map(ArtworkOutcome::History)
                        .map_err(EditFailure::Fatal),
                );
                live_ink.request_redraw();
                if failed {
                    exit = WorkerExit::FailStop;
                    break;
                }
                continue;
            }
        };
        let started_at = Instant::now();
        if request.mask.is_some() || request.wet.is_some() {
            let result = if let Some(mode) = request.wet {
                wet::commit_stroke(
                    mode,
                    &mut request,
                    &edit_tree,
                    &mut session,
                    &mut next_id,
                    &mut writer,
                )
            } else {
                masks::commit_stroke(
                    &mut request,
                    &preview_tree,
                    &edit_tree,
                    &mut session,
                    &mut next_id,
                    &mut writer,
                )
            };
            let keep_running = match result {
                Ok(completion) => {
                    last_export = None;
                    live_ink.invalidate_navigator();
                    thumbnail_generation = thumbnail_generation.saturating_add(1);
                    publish_layer_thumbnail_frames(
                        live_ink,
                        thumbnail_generation,
                        session.tiles(),
                        &preview_tree,
                        [request.layer],
                        preview_canvas,
                    );
                    publish_closed_completion(completed, display_retired, live_ink, completion)
                }
                Err(error) => {
                    live_ink.publish_workspace_error(format!(
                        "브러시 획을 저장하지 못했습니다: {error}"
                    ));
                    false
                }
            };
            pending.fetch_sub(1, Ordering::Release);
            if !keep_running {
                exit = WorkerExit::FailStop;
                break;
            }
            continue;
        }
        if preview_tree
            .raster(request.layer)
            .is_none_or(|layer| layer.locked || layer.alpha_locked != request.alpha_locked)
        {
            // Defense in depth: a stale/invalid producer must never commit ink
            // to a locked or removed layer, even if it bypassed live admission.
            live_ink.publish_workspace_error(
                "Closed stroke targeted a locked or missing layer; reopen before drawing".into(),
            );
            pending.fetch_sub(1, Ordering::Release);
            exit = WorkerExit::FailStop;
            break;
        }
        let queue_wait_micros = started_at.duration_since(request.enqueued_at).as_micros();
        let snapshot_id = SnapshotId(next_id);
        let replay_timing = Span::new(Stage::Replay);
        let result = request.prepare(&session, snapshot_id, HistoryNodeId(next_id));
        drop(replay_timing);
        let keep_running = match result {
            Ok(batch) => {
                let commit_timing = Span::new(Stage::Commit);
                let tiles: Vec<_> = batch
                    .materialized
                    .changed_tiles
                    .iter()
                    .map(|(key, _)| *key)
                    .collect();
                let result = writer.accept_ink(&mut session, batch);
                drop(commit_timing);
                match result {
                    Ok(()) => {
                        live_ink.invalidate_navigator();
                        let changed_thumbnail_layers: BTreeSet<_> =
                            tiles.iter().map(|key| key.layer).collect();
                        thumbnail_generation = thumbnail_generation.saturating_add(1);
                        publish_layer_thumbnail_frames(
                            live_ink,
                            thumbnail_generation,
                            session.tiles(),
                            &preview_tree,
                            changed_thumbnail_layers,
                            preview_canvas,
                        );
                        processed = processed.saturating_add(1);
                        println!(
                            "live-ink event=stroke-materialized source=native-input durability={durability} stroke={} snapshot={} root={:032x} changed_tiles={} queue_wait_us={} materialization_us={} end_to_complete_us={}",
                            request.ordinal,
                            snapshot_id.0,
                            session.tiles().root().id.0,
                            tiles.len(),
                            queue_wait_micros,
                            started_at.elapsed().as_micros(),
                            request.enqueued_at.elapsed().as_micros(),
                        );
                        let completion_delivered = publish_closed_completion(
                            completed,
                            display_retired,
                            live_ink,
                            ClosedStrokeCompletion {
                                snapshot: session.tiles().clone(),
                                mask: false,
                                ordinal: request.ordinal,
                                stroke_generation: request.stroke_generation,
                                tiles,
                                history: Some(session.history_projection()),
                            },
                        );
                        if completion_delivered {
                            let Some(next) = next_id.checked_add(1) else {
                                eprintln!(
                                    "live-ink event=stroke-materialization-failed source=native-input stroke={} stage=id-allocation error=identifier-exhausted",
                                    request.ordinal,
                                );
                                pending.fetch_sub(1, Ordering::Relaxed);
                                exit = WorkerExit::FailStop;
                                break;
                            };
                            next_id = next;
                            true
                        } else {
                            false
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "live-ink event=stroke-materialization-failed source=native-input stroke={} stage=record-stroke error={error} worker=fail-stop",
                            request.ordinal,
                        );
                        live_ink.publish_workspace_error(format!(
                            "Closed stroke could not be saved: {error}"
                        ));
                        false
                    }
                }
            }
            Err(HeadlessStrokeError::Seal(StrokeCommitError::NoAffectedTiles)) => {
                println!(
                    "live-ink event=empty-stroke-retired stroke={} history-unchanged=true",
                    request.ordinal,
                );
                publish_closed_completion(
                    completed,
                    display_retired,
                    live_ink,
                    ClosedStrokeCompletion {
                        snapshot: session.tiles().clone(),
                        mask: false,
                        ordinal: request.ordinal,
                        stroke_generation: request.stroke_generation,
                        tiles: Vec::new(),
                        history: None,
                    },
                )
            }
            Err(error) => {
                eprintln!(
                    "live-ink event=stroke-materialization-failed source=native-input stroke={} stage=ink-readback error={error:?} worker=fail-stop",
                    request.ordinal,
                );
                live_ink.publish_workspace_error(format!(
                    "Closed stroke could not be materialized: {error:?}"
                ));
                false
            }
        };
        pending.fetch_sub(1, Ordering::Release);
        if !keep_running {
            exit = WorkerExit::FailStop;
            break;
        }
    }
    if let Err(reason) = writer.finish() {
        live_ink.publish_workspace_error(format!("마지막 저장에 실패했습니다. {reason}"));
        exit = WorkerExit::FailStop;
    }
    tool_state.flush(tool_preferences, db, live_ink);
    let mode = match sink {
        ProjectSink::UntitledRecovery { path, .. } => {
            println!(
                "live-ink event=untitled-recovery-repository-retained path={} processed={processed} retention=process-exit-no-cleanup",
                path.display(),
            );
            "untitled-recovery"
        }
        ProjectSink::ExplicitProject { path, .. } => {
            println!(
                "live-ink event=project-repository-closed path={} processed={processed}",
                path.display(),
            );
            "durable"
        }
    };
    println!("live-ink event=materialization-worker-exit mode={mode} processed={processed}");
    crate::performance::flush("writer");
    exit
}

fn publish_layer_thumbnail_frames(
    live_ink: &LiveInkBridge,
    generation: u64,
    tiles: &TileSnapshot,
    tree: &LayerTree,
    layers: impl IntoIterator<Item = LayerId>,
    canvas: CanvasSpec,
) {
    let _timing = Span::new(Stage::Thumbnails);
    let frames = layers
        .into_iter()
        .take(MAX_LAYER_THUMBNAILS)
        .filter_map(|layer| {
            let mask=tree.raster(layer).and_then(|node| node.mask).map(|mask| (mask.id,mask.default_coverage));
            layer_thumbnail_frame(layer, tiles, canvas, mask)
            .map_err(|error| {
                eprintln!(
                    "native-canvas event=layer-thumbnail-skipped layer={} generation={} error={} prior-frame-retained=true",
                    layer.0, generation, error
                );
            })
            .ok()
        })
        .collect::<Vec<_>>();
    live_ink.publish_layer_thumbnails(generation, frames);
}

pub(crate) use nyatidraw_editor::layer_edit::raster_layer_ids;

enum ExportPngOutcome {
    Replaced,
    Superseded { latest: u64 },
}

fn export_current_png(
    path: &std::path::Path,
    tiles: &TileSnapshot,
    tree: &LayerTree,
    canvas: CanvasSpec,
    generation: u64,
    generations: &Mutex<ExportGenerationGate>,
) -> Result<ExportPngOutcome, String> {
    export_current_png_sized(path, tiles, tree, canvas, generation, generations, None)
}

fn export_current_png_sized(
    path: &std::path::Path,
    tiles: &TileSnapshot,
    tree: &LayerTree,
    canvas: CanvasSpec,
    generation: u64,
    generations: &Mutex<ExportGenerationGate>,
    size: Option<[u32; 2]>,
) -> Result<ExportPngOutcome, String> {
    let _export_interval = crate::performance::ExportInterval::enter();
    let composite_timing = Span::new(Stage::ExportComposite);
    let surface = flatten_layer_tree_rgba8(tiles, tree, canvas)
        .map_err(|error| format!("composite:{error:?}"))?;
    drop(composite_timing);
    let sequence = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let file_name = path
        .file_name()
        .map_or_else(|| "export.png".into(), |name| name.to_string_lossy());
    let temporary = path.with_file_name(format!(
        ".{file_name}.~tmp-{}-{sequence}",
        std::process::id()
    ));
    let encode_timing = Span::new(Stage::ExportEncode);
    let encoded = if let Some(size) = size {
        nyatidraw_png_io::encode_png_reduced(&temporary, &surface, size)
    } else {
        nyatidraw_png_io::encode_png(&temporary, &surface)
    };
    if let Err(error) = encoded {
        if size.is_none() {
            let _ = std::fs::remove_file(&temporary);
        }
        return Err(format!("encode:{error}"));
    }
    drop(encode_timing);
    let _replace_timing = Span::new(Stage::ExportReplace);
    export_probe_boundary(path, "encoded");
    if let Err(error) = std::fs::OpenOptions::new()
        .write(true)
        .open(&temporary)
        .and_then(|file| file.sync_all())
    {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("sync:{}:{error}", temporary.display()));
    }
    export_probe_boundary(path, "synced");
    // This lock pairs the immediately-preceding check with replacement. A
    // successful Save cannot interleave after the check and before MoveFileExW
    // to let an obsolete encoded file become the final PNG.
    let generations = generations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !generations.is_current(generation) {
        let latest = generations.latest;
        drop(generations);
        let _ = std::fs::remove_file(&temporary);
        return Ok(ExportPngOutcome::Superseded { latest });
    }
    export_probe_boundary(path, "before-replace");
    if size.is_some()
        && let Err(error) = crate::scaled_export::validate_target(path)
    {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    let replaced = if size.is_some() {
        std::fs::hard_link(&temporary, path)
    } else {
        replace_file(&temporary, path)
    };
    if let Err(error) = replaced {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("replace:{}:{error}", path.display()));
    }
    if size.is_some() {
        let _ = std::fs::remove_file(&temporary);
    }
    export_probe_boundary(path, "after-replace");
    Ok(ExportPngOutcome::Replaced)
}

/// Opt-in, scratch-only acceptance boundary. The harness may terminate its own
/// child here or release it; ordinary user projects cannot enable this by name.
fn export_probe_boundary(path: &std::path::Path, stage: &str) {
    use std::io::Write as _;

    if std::env::var("NAYATI_EXPORT_PAUSE").as_deref() != Ok(stage) {
        return;
    }
    let Some(directory) = std::env::var_os("NAYATI_EXPORT_PROBE_DIR").map(PathBuf::from) else {
        return;
    };
    let Ok(directory) = directory.canonicalize() else {
        return;
    };
    let Ok(temp_root) = std::env::temp_dir().canonicalize() else {
        return;
    };
    if !directory.starts_with(temp_root)
        || path
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .as_ref()
            != Some(&directory)
        || std::fs::read(directory.join(".nyatidraw-scratch-export-probe"))
            .ok()
            .as_deref()
            != Some(b"scratch-only")
    {
        return;
    }
    println!("native-canvas event=export-probe-paused stage={stage} scratch_only=true");
    let _ = std::io::stdout().flush();
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    while Instant::now() < deadline && !directory.join("release-export").exists() {
        thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
use crate::layout_store::replace_file;
#[cfg(windows)]
fn replace_file(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::{
        Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        },
        core::PCWSTR,
    };

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: both buffers are live, NUL-terminated UTF-16 paths. The flags
    // request one same-volume replace after the complete sibling file exists.
    unsafe {
        MoveFileExW(
            PCWSTR(source.as_ptr()),
            PCWSTR(destination.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(std::io::Error::other)
    }
}

#[allow(clippy::cast_possible_truncation)]
fn add_synthetic_seed(width: u32, height: u32, output: &mut Vec<BrushDab>) {
    let width = f64::from(width);
    let height = f64::from(height);
    for index in 0..=48_u32 {
        let t = f64::from(index) / 48.0;
        output.push(BrushDab {
            surface: nyatidraw_brush::DabSurface::Smooth,
            center: nyatidraw_input::Point {
                x: width * t.mul_add(0.68, 0.16),
                y: height * (0.5 + (t * std::f64::consts::TAU).sin() * 0.18),
            },
            radius_px: (8.0 + 12.0 * (t * std::f64::consts::PI).sin()) as f32,
            opacity: 0.86,
            flow: 0.42,
            hardness: 1.0,
        });
    }
}

fn add_synthetic_background(output: &mut Vec<BrushDab>) {
    for index in 0..18_u32 {
        let t = f64::from(index) / 17.0;
        output.push(BrushDab {
            surface: nyatidraw_brush::DabSurface::Smooth,
            center: Point {
                x: 170.0 + t * 680.0,
                y: 570.0 - t * 360.0,
            },
            radius_px: 54.0,
            opacity: 0.72,
            flow: 0.5,
            hardness: 1.0,
        });
    }
}

pub(crate) fn system_timestamp_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyatidraw_tiles::TILE_EDGE;

    #[test]
    fn continuous_zoom_by_at_preserves_anchor_and_clamps_limits() {
        // Product risk: pinch zoom must keep the artwork point under the
        // gesture centroid fixed and must not leave the valid viewport range.
        let focus = Point { x: 140.0, y: 95.0 };
        let mut view = RendererView {
            pan: Point { x: 30.0, y: -20.0 },
            zoom: 1.25,
            rotation_radians: 0.25,
            mirrored_horizontal: true,
            initialized: true,
        };
        let anchor = view.mapping().logical_to_document(focus).unwrap();
        view.zoom_by_at(focus, 1.6);
        assert!((view.zoom - 2.0).abs() < 1e-12);
        let anchored = view.mapping().logical_to_document(focus).unwrap();
        assert!((anchored.x - anchor.x).abs() < 1e-9);
        assert!((anchored.y - anchor.y).abs() < 1e-9);
        view.zoom_by_at(focus, 1_000.0);
        assert_eq!(view.zoom, ViewportTransform::MAX_ZOOM);
        view.zoom_by_at(focus, 1e-9);
        assert_eq!(view.zoom, ViewportTransform::MIN_ZOOM);
    }

    #[test]
    fn flipped_pen_eraser_snapshot_preserves_the_next_painted_stroke() {
        // Product risk: flipping a soft/low-opacity pen must not erase with
        // that brush or overwrite the brush used after flipping back.
        for tool in [
            DrawingTool::Pencil,
            DrawingTool::Pen,
            DrawingTool::Brush,
            DrawingTool::Eraser,
        ] {
            let mut drawing = DrawingConfig::from_projection(&nyatidraw_api::UiProjection::empty());
            drawing.select_tool(DrawingTool::Eraser);
            drawing.size_tenths = 120;
            drawing.opacity_u16 = 40_000;
            drawing.brush_settings.smoothing = 90;
            let remembered_eraser = drawing.preset();
            drawing.select_tool(tool);
            drawing.size_tenths = 57;
            drawing.opacity_u16 = 22_000;
            drawing.brush_settings.hardness_u16 = 8_000;
            drawing.brush_settings.smoothing = 20;
            let selected = drawing.preset();
            for hardware_eraser in [false, true] {
                let expected = if hardware_eraser && tool != DrawingTool::Eraser {
                    remembered_eraser
                } else {
                    selected
                };
                assert_eq!(drawing.preset_for_stroke(hardware_eraser), expected);
                assert_eq!(
                    drawing.smoothing_for_stroke(hardware_eraser),
                    if hardware_eraser && tool != DrawingTool::Eraser {
                        90
                    } else {
                        20
                    },
                );
                assert_eq!(drawing.tool, tool);
                assert_eq!(drawing.preset_for_stroke(false), selected);
            }
        }
    }

    #[test]
    fn white_raster_cannot_overwrite_other_layers_or_leak_beyond_page_edges() {
        // Product risk: a reserved layer ID can overwrite ink, and opaque tile
        // padding can reveal unwanted white artwork after canvas expansion.
        for (width_px, height_px, layer) in [
            (1, 1, LayerId(101)),
            (128, 128, LayerId(203)),
            (129, 257, LayerId(999)),
        ] {
            let snapshot = opaque_white_layer_tiles(
                CanvasSpec {
                    width_px,
                    height_px,
                    pixels_per_inch: 96,
                },
                layer,
            );
            let mut white_pixels = 0_u64;
            for (key, tile) in snapshot.iter() {
                assert_eq!(key.layer, layer);
                assert_eq!(key.mip, 0);
                let origin_x = u32::try_from(key.x).unwrap() * TILE_EDGE;
                let origin_y = u32::try_from(key.y).unwrap() * TILE_EDGE;
                for (index, pixel) in tile.pixels().as_chunks::<4>().0.iter().enumerate() {
                    let x = origin_x + u32::try_from(index).unwrap() % TILE_EDGE;
                    let y = origin_y + u32::try_from(index).unwrap() / TILE_EDGE;
                    if x < width_px && y < height_px {
                        assert_eq!(*pixel, [255; 4]);
                        white_pixels += 1;
                    } else {
                        assert_eq!(*pixel, [0; 4]);
                    }
                }
            }
            assert_eq!(white_pixels, u64::from(width_px) * u64::from(height_px));
        }
    }

    #[test]
    fn deferred_gpu_work_cannot_recopy_or_roll_back_durable_tiles_and_history() {
        // Product risk: retrying old GPU work must not overwrite newer CPU
        // artwork/history, or run after a new upload clears its preview guard.
        for fresh_count in 0_u64..=2 {
            let key = TileKey {
                layer: LIVE_LAYER,
                mip: 0,
                x: -1,
                y: 2,
            };
            let mut cpu = TileSnapshot::from_tiles([(key, vec![1; TILE_BYTE_LEN])]).unwrap();
            let mut pending = vec![DeferredTileUpload {
                ordinal: 1,
                stroke_generation: 1,
                tiles: vec![key],
            }];
            let preview_only = TileKey { x: -2, ..key };
            let superseded = TileKey { x: -3, ..key };
            let preview_generations =
                BTreeMap::from([(key, 2), (preview_only, 2), (superseded, 3)]);
            let fresh = (2..2 + fresh_count).map(|generation| {
                let mut history = HistoryProjection::initial();
                history.has_older_entries = generation == 3;
                let tiles = if generation == 2 {
                    vec![key, superseded]
                } else {
                    vec![key]
                };
                let snapshot = TileSnapshot::from_tiles([
                    (key, vec![u8::try_from(generation).unwrap(); TILE_BYTE_LEN]),
                    (superseded, vec![9; TILE_BYTE_LEN]),
                ])
                .unwrap();
                ClosedStrokeCompletion {
                    snapshot,
                    mask: false,
                    ordinal: generation,
                    stroke_generation: generation,
                    tiles,
                    history: Some(history),
                }
            });
            let history =
                adopt_materialized_completions(&mut cpu, &mut pending, &preview_generations, fresh);
            if fresh_count != 0 {
                let mut retire = pending[1].tiles.clone();
                retire.sort_unstable();
                assert_eq!(retire, [preview_only, key]);
                assert!(cpu.get(preview_only).is_none());
                assert_eq!(
                    cpu.get(superseded).unwrap().pixels(),
                    vec![9; TILE_BYTE_LEN]
                );
                if fresh_count == 2 {
                    assert!(pending[2].tiles.contains(&superseded));
                }
            }
            assert_eq!(
                cpu.get(key).unwrap().pixels(),
                vec![u8::try_from(1 + fresh_count).unwrap(); TILE_BYTE_LEN]
            );
            assert_eq!(
                history.map(|history| history.has_older_entries),
                (fresh_count != 0).then_some(fresh_count == 2)
            );
            assert_eq!(
                pending
                    .iter()
                    .map(|upload| upload.stroke_generation)
                    .collect::<Vec<_>>(),
                (1..=1 + fresh_count).collect::<Vec<_>>()
            );

            // Another render can retry all pending GPU work; none of it is
            // accepted as fresh CPU/history authority or copied a second time.
            let before = cpu.clone();
            assert!(
                adopt_materialized_completions(&mut cpu, &mut pending, &preview_generations, [])
                    .is_none()
            );
            assert_eq!(cpu, before);
            assert_eq!(pending.first().unwrap().tiles, [key]);
        }
    }

    #[test]
    fn save_as_preserves_source_and_every_redo_snapshot_after_closed_copy() {
        // Product risk: saving the visible head alone silently destroys redo
        // artwork; copying while a writer is open can publish a torn database.
        let directory = std::env::temp_dir().join(format!(
            "nyatidraw-save-as-test-{}-{}",
            std::process::id(),
            system_timestamp_ns()
        ));
        std::fs::create_dir(&directory).unwrap();
        let source = directory.join("원본.ntdr");
        let target = directory.join("다른 이름.ntdr");
        let live_ink = LiveInkBridge::with_capacity(512, LIVE_LAYER);
        let bootstrap = MaterializationWorker::start(
            live_ink.clone(),
            &ProjectLocation::UntitledRecovery(source.clone()),
        )
        .unwrap();
        enqueue_synthetic_durability_probe(&live_ink).unwrap();
        drop(StrokePipeline::fixture(live_ink.clone(), bootstrap.worker));
        assert!(!live_ink.workspace_failed());
        let (database, owner, _) = ProjectDb::open_owned(&source, || Ok(())).unwrap();
        let reopened = database.load_reopened().unwrap().unwrap();
        let session = HeadlessStrokeSession::from_reopened(reopened);
        let undo = session.prepare_undo_cursor().unwrap();
        database.persist_history_cursor(undo.target()).unwrap();
        database
            .persist_canvas_spec(CanvasSpec {
                width_px: 32,
                height_px: 32,
                pixels_per_inch: 96,
            })
            .unwrap();
        let expected = database.load_reopened().unwrap().unwrap().into_parts();
        drop(database);
        let mut original = Vec::new();
        owner.copy_closed_to(&mut original).unwrap();
        crate::save_as::copy_closed_project(&owner, &target).unwrap();
        drop(owner);
        assert_eq!(
            std::fs::read(&source).unwrap(),
            original,
            "Save As must not alter original bytes"
        );
        let copied = ProjectDb::open(&target).unwrap();
        let actual = copied.load_reopened().unwrap().unwrap().into_parts();
        assert_eq!(actual.current_cursor, expected.current_cursor);
        assert_eq!(
            actual.cursors, expected.cursors,
            "all redo snapshots remain reachable"
        );
        assert_eq!(actual.history.node_count(), 32);
        assert_eq!(actual.current_tiles, expected.current_tiles);
        assert!(target.with_extension("png").is_file());
        drop(copied);
        for path in [&source, &target, &target.with_extension("png")] {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn snapshot_adoption_cannot_retain_deleted_artwork_or_lose_restored_layers() {
        let signed = TileKey::from_pixel(LayerId(1), 128, -129, -1);
        let retained = TileKey::from_pixel(LayerId(2), 128, 0, 0);
        let restored = TileKey::from_pixel(LayerId(3), 128, 129, 129);
        let mut cache = TileSnapshot::empty();
        // Add, modify/retain/remove, restore a removed layer, then undo all ink.
        for (entries, changed_keys, all_keys) in [
            (
                vec![(signed, 16), (retained, 32), (restored, 64)],
                vec![signed, retained, restored],
                vec![signed, retained, restored],
            ),
            (
                vec![(signed, 24), (retained, 32)],
                vec![signed, restored],
                vec![signed, retained, restored],
            ),
            (
                vec![(retained, 32), (restored, 64)],
                vec![signed, restored],
                vec![signed, retained, restored],
            ),
            (vec![], vec![retained, restored], vec![retained, restored]),
        ] {
            let expected: BTreeMap<_, _> = entries
                .into_iter()
                .map(|(key, value)| (key, vec![value; TILE_BYTE_LEN]))
                .collect();
            let snapshot = TileSnapshot::from_tiles(expected.clone()).unwrap();
            let adoption = SnapshotAdoption::new(&mut cache, &snapshot);
            assert_eq!(
                adoption.upload_keys(false).collect::<Vec<_>>(),
                changed_keys,
                "surviving surfaces must receive every changed or deleted tile"
            );
            assert_eq!(
                adoption.upload_keys(true).collect::<Vec<_>>(),
                all_keys,
                "recreated surfaces must also receive unchanged artwork"
            );
            adoption.apply();
            assert_eq!(
                cache, snapshot,
                "renderer cache must equal all authoritative pixels"
            );
        }
    }

    fn sample(sequence: u64, phase: PointerPhase, x: f64, y: f64) -> StylusSample {
        StylusSample {
            sequence,
            timestamp_ns: sequence * 1_000_000,
            device_id: 7,
            phase,
            position_document: Point { x, y },
            pressure: 0.75,
            tilt: None,
            twist_radians: None,
            tangential_pressure: None,
            buttons: PenButtons::default(),
            eraser: false,
            viewport_revision: 0,
        }
    }

    #[test]
    fn wet_pixel_history_survives_queued_paint_and_process_restart() {
        const REOPEN: &str = "NYATIDRAW_TEST_WET_REOPEN";
        if let Some(path) = std::env::var_os(REOPEN).map(PathBuf::from) {
            let db = ProjectDb::open(&path).unwrap();
            let mut session =
                HeadlessStrokeSession::from_reopened(db.load_reopened().unwrap().unwrap());
            let blended = session.tiles().root();
            let undo_blend = session.prepare_undo_cursor().unwrap();
            let before_blend = db.load_cursor_tiles(undo_blend.target()).unwrap();
            assert_ne!(before_blend.root(), blended);
            db.persist_history_cursor(undo_blend.target()).unwrap();
            session
                .accept_history_cursor_move(undo_blend, before_blend)
                .unwrap();
            let blurred = session.tiles().root();
            let right = TileKey::from_pixel(LIVE_LAYER, 128, 128, 16);
            let undo = session.prepare_undo_cursor().unwrap();
            let dragged = db.load_cursor_tiles(undo.target()).unwrap();
            assert_ne!(dragged.root(), blurred);
            let pixels = dragged
                .get(right)
                .expect("pigment crossed the seam")
                .pixels();
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[0] > 0));
            assert!(pixels.as_chunks::<4>().0.iter().all(|p| p[1] == 0));
            db.persist_history_cursor(undo.target()).unwrap();
            session.accept_history_cursor_move(undo, dragged).unwrap();
            let pen = db
                .load_cursor_tiles(session.prepare_undo_cursor().unwrap().target())
                .unwrap();
            assert!(pen.get(right).is_none());
            let redo = session.prepare_redo_cursor().unwrap();
            let restored = db.load_cursor_tiles(redo.target()).unwrap();
            assert_eq!(restored.root(), blurred);
            return;
        }

        let path = std::env::temp_dir().join(format!(
            "nyatidraw-wet-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let ink = LiveInkBridge::with_capacity(16, LIVE_LAYER);
        let bootstrap = MaterializationWorker::start(
            ink.clone(),
            &ProjectLocation::UntitledRecovery(path.clone()),
        )
        .unwrap();
        let mut pipeline = StrokePipeline::fixture(ink.clone(), bootstrap.worker);
        let mut drawing = pipeline.drawing;
        let mut sequence = 0;
        for (mode, from, to) in [
            (None, 123.5, 123.5),
            (Some(BrushMode::Smudge), 123.5, 134.5),
            (Some(BrushMode::Blur), 134.5, 134.5),
            (Some(BrushMode::Coloring), 134.5, 134.5),
        ] {
            if let Some(mode) = mode {
                drawing.select_tool(DrawingTool::Brush);
                drawing.brush_settings.mode = mode;
                if mode == BrushMode::Coloring {
                    drawing.brush_settings.blend_mode = nyatidraw_api::LayerBlendMode::Multiply;
                }
                drawing.color = [0, 255, 0, 255];
                drawing.size_tenths = 120;
            } else {
                drawing.select_tool(DrawingTool::Pen);
                drawing.color = [255, 0, 0, 255];
                drawing.size_tenths = 80;
            }
            drawing.opacity_u16 = u16::MAX;
            drawing.brush_settings.smoothing = 0;
            drawing.brush_settings.hardness_u16 = u16::MAX;
            for (phase, x) in [(PointerPhase::Begin, from), (PointerPhase::End, to)] {
                sequence += 1;
                let mut contact = sample(sequence, phase, x, 16.5);
                contact.pressure = 1.0;
                ink.push(contact).unwrap();
            }
            assert!(pipeline.drain(LIVE_LAYER, &drawing).artwork_closed);
        }
        drop(pipeline);
        assert!(
            !ink.workspace_failed(),
            "{:?}",
            ink.protocol_snapshot().0.workspace
        );
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_canvas::tests::wet_pixel_history_survives_queued_paint_and_process_restart",
            ])
            .env(REOPEN, &path)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn empty_strokes_do_not_stop_later_artwork_or_create_history_after_restart() {
        const REOPEN: &str = "NYATIDRAW_TEST_EMPTY_STROKE_REOPEN";
        const ROOT: &str = "NYATIDRAW_TEST_EMPTY_STROKE_ROOT";
        if let Some(path) = std::env::var_os(REOPEN).map(PathBuf::from) {
            let db = ProjectDb::open(&path).unwrap();
            let reopened = db.load_reopened().unwrap().unwrap();
            assert_eq!(
                format!("{:?}", reopened.current_tiles().root()),
                std::env::var(ROOT).unwrap()
            );
            let session = HeadlessStrokeSession::from_reopened(reopened);
            assert_eq!(
                session
                    .history_projection()
                    .entries
                    .iter()
                    .filter(|entry| {
                        entry.operation == nyatidraw_api::HistoryOperationLabel::Stroke
                    })
                    .count(),
                2
            );
            return;
        }
        for empty_by_pressure in [true, false] {
            let path = std::env::temp_dir().join(format!(
                "nyatidraw-empty-stroke-{}-{}.ntdr",
                std::process::id(),
                system_timestamp_ns()
            ));
            let ink = LiveInkBridge::with_capacity(16, LIVE_LAYER);
            let bootstrap = MaterializationWorker::start(
                ink.clone(),
                &ProjectLocation::UntitledRecovery(path.clone()),
            )
            .unwrap();
            let mut pipeline = StrokePipeline::fixture(ink.clone(), bootstrap.worker);
            let mut drawing = pipeline.drawing;
            drawing.select_tool(DrawingTool::Pen);
            drawing.brush_settings.size_pressure = true;
            drawing.brush_settings.size_minimum_u16 = 0;
            for ordinal in 0..4_u32 {
                let empty = ordinal % 2 == 0;
                drawing.opacity_u16 = if empty && !empty_by_pressure {
                    0
                } else {
                    u16::MAX
                };
                for (offset, phase) in [(1, PointerPhase::Begin), (2, PointerPhase::End)] {
                    let mut input = sample(
                        u64::from(ordinal) * 2 + offset,
                        phase,
                        10.0 + f64::from(ordinal) * 8.0,
                        16.0,
                    );
                    input.pressure = if empty && empty_by_pressure {
                        0.0
                    } else {
                        0.75
                    };
                    ink.push(input).unwrap();
                }
                pipeline.drain(LIVE_LAYER, &drawing);
            }
            drop(pipeline);
            assert!(
                !ink.workspace_failed(),
                "a zero-coverage contact must not stop subsequent durable strokes"
            );
            let db = ProjectDb::open(&path).unwrap();
            let reopened = db.load_reopened().unwrap().unwrap();
            assert!(!reopened.current_tiles().is_empty());
            let root = format!("{:?}", reopened.current_tiles().root());
            drop(db);
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "native_canvas::tests::empty_strokes_do_not_stop_later_artwork_or_create_history_after_restart"])
                .env(REOPEN, &path).env(ROOT, root).status().unwrap();
            assert!(status.success());
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn escape_quarantines_gesture_tail_without_committing_artwork() {
        // Product risk: the End following Escape commits a cancelled line or
        // selection, or usage-only metadata changes dirty/history state. An
        // accepted cancelled stroke still used its immutable source color.
        for (tool, hardware_eraser, uses_color) in [
            (DrawingTool::Pencil, false, true),
            (DrawingTool::Pen, false, true),
            (DrawingTool::Brush, false, true),
            (DrawingTool::Brush, true, false),
            (DrawingTool::Eraser, false, false),
            (DrawingTool::Lasso, false, false),
            (DrawingTool::Fill, false, false),
            (DrawingTool::Eyedropper, false, false),
        ] {
            let path = std::env::temp_dir().join(format!(
                "nyatidraw-cancel-gesture-{}-{}.ntdr",
                std::process::id(),
                system_timestamp_ns()
            ));
            let ink = LiveInkBridge::with_capacity(16, LIVE_LAYER);
            let bootstrap = MaterializationWorker::start(
                ink.clone(),
                &ProjectLocation::UntitledRecovery(path.clone()),
            )
            .unwrap();
            let mut pipeline = StrokePipeline::fixture(ink.clone(), bootstrap.worker);
            let mut drawing = pipeline.drawing;
            drawing.select_tool(tool);
            drawing.color = if tool == DrawingTool::Pencil {
                [0, 0, 0, 255]
            } else {
                [17, 83, 211, 255]
            };
            let mut projection = ProjectionState::new(DockTree::safe_default());
            let original_history = projection.current().history.clone();
            projection.stage_drawing_controls(
                tool,
                drawing.size_tenths,
                drawing.opacity_u16,
                drawing.color,
                drawing.background_color,
            );
            assert!(
                projection.current().recent_colors.is_empty(),
                "selecting a color is not an artwork Begin"
            );
            let mut begin = sample(1, PointerPhase::Begin, 4.0, 4.0);
            begin.eraser = hardware_eraser;
            ink.push(begin).unwrap();
            let started = pipeline.drain(LIVE_LAYER, &drawing);
            let expected_color = uses_color.then_some(drawing.color);
            assert_eq!(started.started_brush_colors[0], expected_color);
            if uses_color {
                assert_eq!(
                    pipeline.active.as_ref().unwrap().color,
                    drawing.stroke_color()
                );
            }
            for color in started.started_brush_colors.into_iter().flatten().rev() {
                projection.stage_used_brush_color(color);
            }
            assert!(pipeline.cancel_native_gesture());
            assert!(
                !pipeline.cancel_native_gesture(),
                "one Escape consumes only one gesture"
            );
            drawing.select_tool(DrawingTool::Pen);
            ink.push(sample(2, PointerPhase::Move, 8.0, 4.0)).unwrap();
            ink.push(sample(3, PointerPhase::End, 12.0, 4.0)).unwrap();
            let drained = pipeline.drain(LIVE_LAYER, &drawing);
            assert!(!drained.artwork_closed);
            assert!(pipeline.active.is_none());
            assert!(pipeline.completed_edit.is_none());
            assert!(pipeline.pending_materializations.is_empty());
            assert_eq!(pipeline.materializer.pending.load(Ordering::Acquire), 0);
            assert_eq!(
                projection.current().recent_colors,
                expected_color.into_iter().collect::<Vec<_>>()
            );
            assert_eq!(projection.current().history, original_history);
            assert!(
                !projection.current().dirty,
                "painting usage must not mark cancelled artwork dirty"
            );
            ink.push(sample(4, PointerPhase::Begin, 5.0, 5.0)).unwrap();
            pipeline.drain(LIVE_LAYER, &drawing);
            assert!(
                pipeline.active.is_some(),
                "new contact must recover after cancellation"
            );
            ink.push(sample(5, PointerPhase::Cancel, 5.0, 5.0)).unwrap();
            pipeline.drain(LIVE_LAYER, &drawing);
            drop(pipeline);
            let db = ProjectDb::open(&path).unwrap();
            assert!(db.load_reopened().unwrap().is_none());
            drop(db);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn temporary_picker_cannot_paint_on_release_cancel_or_queued_next_begin() {
        // Product risk: releasing Alt or draining the next Begin before the
        // asynchronous read can paint unexpected marks with the previous color.
        for (phase, locked) in [
            (PointerPhase::End, false),
            (PointerPhase::End, true),
            (PointerPhase::Cancel, false),
        ] {
            let path = std::env::temp_dir().join(format!(
                "nyatidraw-temp-picker-{}-{}.ntdr",
                std::process::id(),
                system_timestamp_ns()
            ));
            let ink = LiveInkBridge::with_capacity(16, LIVE_LAYER);
            let bootstrap = MaterializationWorker::start(
                ink.clone(),
                &ProjectLocation::UntitledRecovery(path.clone()),
            )
            .unwrap();
            let mut pipeline = StrokePipeline::fixture(ink.clone(), bootstrap.worker);
            pipeline.selected_layer_locked = locked;
            let original = pipeline.drawing;
            ink.push_native_input(
                sample(1, PointerPhase::Begin, -1.0, 4.0),
                crate::live_ink::NativeInputIntent {
                    temporary_picker: true,
                    ..Default::default()
                },
            )
            .unwrap();
            let started = pipeline.drain(LIVE_LAYER, &original);
            assert!(started.started_brush_colors.iter().all(Option::is_none));
            assert!(pipeline.active.is_none());
            assert!(pipeline.edit_gesture.is_some());
            let picker_token = pipeline.picker.gesture.as_ref().unwrap().token;
            assert!(pipeline.picker_token_valid(picker_token));
            // Alt has been released; only Begin owns its latched tool intent.
            ink.push(sample(2, PointerPhase::Move, -2.0, 4.0)).unwrap();
            ink.push(sample(3, phase, -2.0, 4.0)).unwrap();
            if phase == PointerPhase::End {
                assert!(ink.push(sample(4, PointerPhase::Begin, 4.0, 4.0)).is_err());
                assert!(ink.push(sample(5, PointerPhase::End, 5.0, 4.0)).is_err());
            }
            pipeline.drain(LIVE_LAYER, &original);
            assert!(pipeline.active.is_none());
            assert!(pipeline.edit_gesture.is_none());
            assert!(pipeline.gpu_ops.is_empty());
            assert_eq!(pipeline.materializer.pending.load(Ordering::Acquire), 0);
            assert_eq!(pipeline.drawing.tool, original.tool);
            assert_eq!(pipeline.drawing.size_tenths, original.size_tenths);
            assert_eq!(pipeline.drawing.color, original.color);
            if phase == PointerPhase::End {
                assert!(pipeline.picker.gesture.as_ref().unwrap().released);
                assert!(pipeline.picker_token_valid(picker_token));
                assert!(matches!(
                    pipeline.completed_edit.take(),
                    Some(Ok(EditCommand::PickColor {
                        point: [-2, 4],
                        source: nyatidraw_api::EditSource::AllVisible
                    }))
                ));
                assert_eq!(pipeline.completed_temporary_picker, Some((7, 3)));
                assert!(ink.push(sample(6, PointerPhase::Begin, 4.0, 4.0)).is_err());
                ink.resume_after_edit();
                assert!(
                    ink.push(sample(6, PointerPhase::Begin, 4.0, 4.0)).is_err(),
                    "ordinary edit resume cannot release a pending color read"
                );
                ink.complete_temporary_pick((7, 3));
                // End may already be in the worker when focus leaves. Its
                // old read must no longer be eligible to change foreground.
                ink.invalidate_picker();
                assert!(!pipeline.picker_token_valid(picker_token));
            } else {
                assert!(pipeline.completed_edit.is_none());
                assert!(!pipeline.picker_token_valid(picker_token));
            }
            pipeline.selected_layer_locked = false;
            ink.push(sample(7, PointerPhase::Begin, 4.0, 4.0)).unwrap();
            pipeline.drain(LIVE_LAYER, &original);
            assert!(
                pipeline.active.is_some(),
                "next clean Begin resumes original brush"
            );
            ink.push(sample(8, PointerPhase::Cancel, 4.0, 4.0)).unwrap();
            pipeline.drain(LIVE_LAYER, &original);
            drop(pipeline);
            let db = ProjectDb::open(&path).unwrap();
            assert!(db.load_reopened().unwrap().is_none());
            drop(db);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn locked_native_input_cannot_preview_save_or_resurrect_on_close() {
        // Product risk: GPU preview/close-drain can bypass CPU edit protection.
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-lock-input-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let ink = LiveInkBridge::with_capacity(16, LIVE_LAYER);
        let bootstrap = MaterializationWorker::start(
            ink.clone(),
            &ProjectLocation::UntitledRecovery(path.clone()),
        )
        .unwrap();
        let mut pipeline = StrokePipeline::fixture(ink.clone(), bootstrap.worker);
        pipeline.selected_layer_locked = true;
        let mut sequence = 0;
        for tool in [
            DrawingTool::Pencil,
            DrawingTool::Pen,
            DrawingTool::Brush,
            DrawingTool::Eraser,
            DrawingTool::MoveSelection,
            DrawingTool::Fill,
            DrawingTool::Gradient,
        ] {
            pipeline.drawing.tool = tool;
            for phase in [PointerPhase::Begin, PointerPhase::Move, PointerPhase::End] {
                sequence += 1;
                ink.push(sample(sequence, phase, 4.0, 4.0)).unwrap();
            }
            let started = pipeline.drain(LIVE_LAYER, &{ pipeline.drawing });
            assert!(started.started_brush_colors.iter().all(Option::is_none));
            assert!(pipeline.active.is_none());
            assert!(pipeline.gpu_ops.is_empty());
            assert!(pipeline.completed_edit.is_none());
            assert!(pipeline.pending_materializations.is_empty());
            assert_eq!(pipeline.materializer.pending.load(Ordering::Acquire), 0);
        }
        // Raw input arriving immediately before Close must remain protected.
        pipeline.drawing.tool = DrawingTool::Brush;
        ink.push(sample(sequence + 1, PointerPhase::Begin, 8.0, 8.0))
            .unwrap();
        ink.push(sample(sequence + 2, PointerPhase::End, 8.0, 8.0))
            .unwrap();
        drop(pipeline);
        assert!(!ink.workspace_failed());
        let db = ProjectDb::open(&path).unwrap();
        assert!(db.load_reopened().unwrap().is_none());
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Persisted protection, rejection and undo are one invariant.
    fn layer_lock_blocks_edits_and_group_deletion_and_survives_restart() {
        // Product risk: metadata-only locks must not be lost on restart or
        // bypassed by structural actions; rejected edits cannot consume history.
        const REOPEN: &str = "NYATIDRAW_TEST_LOCK_REOPEN";
        let canvas = CanvasSpec {
            width_px: 8,
            height_px: 8,
            pixels_per_inch: 96,
        };
        let mut tree = default_layer_tree();
        let group = GroupId(800);
        tree.insert(
            tree.root_id(),
            1,
            LayerTreeNode::Group(GroupNode {
                clip_to_below: false,
                blend_mode: nyatidraw_api::LayerBlendMode::Normal,
                id: group,
                name: "Sketch".into(),
                visible: true,
                opacity_u16: u16::MAX,
                children: Vec::new(),
            }),
        )
        .unwrap();
        tree.reorder(nyatidraw_api::LayerTreeNodeId::Raster(LIVE_LAYER), group, 0)
            .unwrap();
        let unlocked = tree.clone();
        tree.set_locked(LIVE_LAYER, true).unwrap();
        let tiles = TileSnapshot::from_tiles([-1, 0].map(|x| {
            (
                TileKey {
                    layer: LIVE_LAYER,
                    mip: 0,
                    x,
                    y: 0,
                },
                vec![64; TILE_BYTE_LEN],
            )
        }))
        .unwrap();
        if let Some(path) = std::env::var_os(REOPEN) {
            let (_, actual, actual_tree, _, _, _) =
                open_materialization_session(&ProjectLocation::UntitledRecovery(path.into()))
                    .unwrap();
            assert_eq!(actual, tiles);
            assert_eq!(actual_tree, tree);
            assert!(actual_tree.raster(LIVE_LAYER).unwrap().locked);
            return;
        }
        for node in [
            nyatidraw_api::LayerTreeNodeId::Raster(LIVE_LAYER),
            nyatidraw_api::LayerTreeNodeId::Group(group),
        ] {
            let original = tree.clone();
            assert_eq!(
                tree.remove(node),
                Err(nyatidraw_document::LayerTreeError::LockedNode(node))
            );
            assert_eq!(tree, original);
        }
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-lock-history-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let (mut session, _, _, _, mut next_id, sink) =
            open_materialization_session(&ProjectLocation::UntitledRecovery(path.clone())).unwrap();
        let db = match &sink {
            ProjectSink::UntitledRecovery { db, .. } | ProjectSink::ExplicitProject { db, .. } => {
                db
            }
        };
        for metadata in [&unlocked, &tree] {
            let batch = session
                .prepare_structural_change(
                    SnapshotId(next_id),
                    HistoryNodeId(next_id),
                    1,
                    tiles.clone(),
                )
                .unwrap();
            db.commit_structural_with_layer_tree(&batch, metadata)
                .unwrap();
            session.accept_structural_change(&batch).unwrap();
            next_id += 1;
        }
        let mut selection = Some(Arc::new(
            nyatidraw_paint_cpu::lasso_selection(
                canvas,
                &[[0, 0], [4, 0], [4, 4], [0, 4]],
                nyatidraw_paint_cpu::EditLimits::default(),
            )
            .unwrap(),
        ));
        let head = session.current_snapshot();
        let expected_next = next_id;
        for command in [
            EditCommand::ClearActiveLayer,
            EditCommand::Transform(nyatidraw_api::RasterTransform {
                offset: [1, 0],
                ..Default::default()
            }),
            EditCommand::FillSelection { color: [255; 4] },
            EditCommand::FloodFill {
                seed: [0, 0],
                tolerance: 0,
                source: nyatidraw_api::EditSource::ActiveLayer,
                color: [255; 4],
            },
            EditCommand::GradientSelection {
                start: [0, 0],
                end: [3, 3],
                start_color: [255; 4],
                end_color: [0; 4],
            },
        ] {
            let before_selection = selection.clone();
            assert!(matches!(
                crate::edit_worker::execute(
                    command,
                    LIVE_LAYER,
                    canvas,
                    &tree,
                    &mut selection,
                    &mut session,
                    &mut next_id,
                    db
                ),
                Err(EditFailure::Rejected(_))
            ));
            assert_eq!(session.tiles(), &tiles);
            assert_eq!(session.current_snapshot(), head);
            assert_eq!(next_id, expected_next);
            assert_eq!(selection, before_selection);
        }
        // Unlock is itself undoable; after undoing a clear and the unlock,
        // both the pixels and the protection must be restored together.
        let batch = session
            .prepare_structural_change(
                SnapshotId(next_id),
                HistoryNodeId(next_id),
                2,
                tiles.clone(),
            )
            .unwrap();
        db.commit_structural_with_layer_tree(&batch, &unlocked)
            .unwrap();
        session.accept_structural_change(&batch).unwrap();
        next_id += 1;
        crate::edit_worker::execute(
            EditCommand::ClearActiveLayer,
            LIVE_LAYER,
            canvas,
            &unlocked,
            &mut selection,
            &mut session,
            &mut next_id,
            db,
        )
        .ok()
        .unwrap();
        assert!(session.tiles().is_empty());
        for _ in 0..2 {
            let undo = session.prepare_undo_cursor().unwrap();
            let restored = db.load_cursor_tiles(undo.target()).unwrap();
            db.persist_history_cursor(undo.target()).unwrap();
            session.accept_history_cursor_move(undo, restored).unwrap();
        }
        drop(session);
        drop(sink);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_canvas::tests::layer_lock_blocks_edits_and_group_deletion_and_survives_restart"])
            .env(REOPEN, &path).status().unwrap();
        assert!(status.success());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One complete gesture/save/restart artwork invariant.
    fn rectangle_move_preserves_pixels_undo_and_off_page_reopen() {
        // Product risk: a selection move must cut exactly once, preserve other
        // artwork, and keep moved off-page pixels durable but out of the PNG.
        const REOPEN: &str = "NYATIDRAW_TEST_RECTANGLE_MOVE_REOPEN";
        let canvas = CanvasSpec {
            width_px: 16,
            height_px: 16,
            pixels_per_inch: 96,
        };
        let tree = default_layer_tree();
        let fixture = |moved| {
            let mut pixels = vec![0; TILE_BYTE_LEN];
            for (x, y, color) in [
                (if moved { 33 } else { 1 }, 1, [255, 0, 0, 255]),
                (if moved { 34 } else { 2 }, 2, [0, 0, 255, 255]),
                (7, 7, [0, 255, 0, 255]),
            ] {
                let offset = (y * 128 + x) * 4;
                pixels[offset..offset + 4].copy_from_slice(&color);
            }
            TileSnapshot::from_tiles([
                (
                    TileKey {
                        layer: LIVE_LAYER,
                        mip: 0,
                        x: 0,
                        y: 0,
                    },
                    pixels,
                ),
                (
                    TileKey {
                        layer: LIVE_LAYER,
                        mip: 0,
                        x: -1,
                        y: 0,
                    },
                    vec![64; TILE_BYTE_LEN],
                ),
            ])
            .unwrap()
        };
        let before = fixture(false);
        let expected = fixture(true);
        let expected_png = nyatidraw_png_io::encode_png_bytes(
            &flatten_layer_tree_rgba8(&expected, &tree, canvas).unwrap(),
        )
        .unwrap();
        if let Some(path) = std::env::var_os(REOPEN) {
            let (_, tiles, reopened_tree, reopened_canvas, _, _) =
                open_materialization_session(&ProjectLocation::UntitledRecovery(path.into()))
                    .unwrap();
            assert_eq!(tiles, expected);
            assert_eq!(reopened_tree, tree);
            assert_eq!(reopened_canvas, canvas);
            let actual_png = nyatidraw_png_io::encode_png_bytes(
                &flatten_layer_tree_rgba8(&tiles, &reopened_tree, reopened_canvas).unwrap(),
            )
            .unwrap();
            assert_eq!(actual_png, expected_png);
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-rectangle-move-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let (mut session, _, _, _, mut next_id, sink) =
            open_materialization_session(&ProjectLocation::UntitledRecovery(path.clone())).unwrap();
        let db = match &sink {
            ProjectSink::UntitledRecovery { db, .. } | ProjectSink::ExplicitProject { db, .. } => {
                db
            }
        };
        db.persist_canvas_spec(canvas).unwrap();
        let seed = session
            .prepare_structural_change(
                SnapshotId(next_id),
                HistoryNodeId(next_id),
                1,
                before.clone(),
            )
            .unwrap();
        db.commit_structural_with_layer_tree(&seed, &tree).unwrap();
        session.accept_structural_change(&seed).unwrap();
        next_id += 1;
        let mut selection = None;
        for (tool, start, end, has_selection) in [
            (
                DrawingTool::RectangleSelection,
                [2.0, 2.0],
                [1.0, 1.0],
                false,
            ),
            (DrawingTool::MoveSelection, [1.0, 1.0], [33.0, 1.0], true),
        ] {
            let gesture = crate::edit_gesture::EditGesture::begin(
                tool,
                nyatidraw_api::EditSettings::default(),
                [0; 4],
                has_selection,
                sample(1, PointerPhase::Begin, start[0], start[1]),
            );
            let command = gesture
                .finish(sample(2, PointerPhase::End, end[0], end[1]))
                .unwrap();
            crate::edit_worker::execute(
                command,
                LIVE_LAYER,
                canvas,
                &tree,
                &mut selection,
                &mut session,
                &mut next_id,
                db,
            )
            .ok()
            .expect("gesture applied");
            if tool == DrawingTool::RectangleSelection {
                assert_eq!(selection.as_ref().unwrap().selected_pixels(), 4);
                assert_eq!(
                    session.tiles(),
                    &before,
                    "selection must not modify artwork"
                );
            }
        }
        assert_eq!(session.tiles(), &expected);
        assert!(
            selection.is_none(),
            "existing transform semantics clear selection after commit"
        );
        let undo = session.prepare_undo_cursor().unwrap();
        let restored = db.load_cursor_tiles(undo.target()).unwrap();
        assert_eq!(restored, before);
        db.persist_history_cursor(undo.target()).unwrap();
        session.accept_history_cursor_move(undo, restored).unwrap();
        let redo = session.prepare_redo_cursor().unwrap();
        let restored = db.load_cursor_tiles(redo.target()).unwrap();
        assert_eq!(restored, expected);
        db.persist_history_cursor(redo.target()).unwrap();
        session.accept_history_cursor_move(redo, restored).unwrap();
        drop(session);
        drop(sink);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_canvas::tests::rectangle_move_preserves_pixels_undo_and_off_page_reopen",
            ])
            .env(REOPEN, &path)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Keep the parent/child durability sequence together.
    fn duplicate_layer_preserves_off_page_artwork_history_and_reopen() {
        // Product risk: copying only preview pixels loses off-page artwork;
        // split metadata/pixel commits or shared mutable copies corrupt undo.
        const REOPEN: &str = "NYATIDRAW_TEST_DUPLICATE_REOPEN";
        let source = LIVE_LAYER;
        let destination = LayerId(991);
        let mut original_tree = default_layer_tree();
        original_tree
            .rename(
                nyatidraw_api::LayerTreeNodeId::Raster(source),
                &"선".repeat(128),
            )
            .unwrap();
        original_tree.set_reference(source, true).unwrap();
        original_tree
            .set_opacity(nyatidraw_api::LayerTreeNodeId::Raster(source), 31_337)
            .unwrap();
        let mut tree = original_tree.clone();
        tree.duplicate_raster(source, destination).unwrap();
        assert_eq!(
            tree.parent_and_index(nyatidraw_api::LayerTreeNodeId::Raster(destination)),
            Some((tree.root_id(), 1))
        );
        let LayerTreeNode::Raster(copy) = &tree.root().children[1] else {
            panic!("raster copy")
        };
        assert_eq!(copy.name.chars().count(), 128);
        assert!(copy.name.ends_with(" 복사"));
        assert!(copy.reference);
        assert_eq!(copy.opacity_u16, 31_337);
        let accepted_tree = tree.clone();
        assert!(tree.duplicate_raster(source, destination).is_err());
        assert!(
            tree.duplicate_raster(LayerId(999_999), LayerId(992))
                .is_err()
        );
        assert_eq!(tree, accepted_tree, "rejected copies are failure-atomic");
        let before = TileSnapshot::from_tiles([-20, 0, 300].map(|x| {
            (
                TileKey {
                    layer: source,
                    mip: 0,
                    x,
                    y: 0,
                },
                vec![128; TILE_BYTE_LEN],
            )
        }))
        .unwrap();
        let duplicate = || LayerPixelChange::Duplicate {
            source,
            destination,
        };
        let after = duplicate().apply(&before, CanvasSpec::DEFAULT).unwrap();
        assert_eq!(after.len(), before.len() * 2);
        for (key, tile) in before.iter() {
            assert_eq!(after.get(key), Some(tile));
            assert_eq!(
                after.get(TileKey {
                    layer: destination,
                    ..key
                }),
                Some(tile)
            );
        }
        assert!(duplicate().apply(&after, CanvasSpec::DEFAULT).is_err());
        assert!(
            duplicate()
                .apply(&TileSnapshot::empty(), CanvasSpec::DEFAULT)
                .unwrap()
                .is_empty()
        );
        let copy_key = TileKey {
            layer: destination,
            mip: 0,
            x: -20,
            y: 0,
        };
        let edited_copy = after
            .with_replacements([(copy_key, vec![255; TILE_BYTE_LEN])])
            .unwrap();
        assert_eq!(
            edited_copy.get(TileKey {
                layer: source,
                ..copy_key
            }),
            before.get(TileKey {
                layer: source,
                ..copy_key
            })
        );
        assert_eq!(
            after.get(copy_key).unwrap().pixels(),
            vec![128; TILE_BYTE_LEN]
        );
        // Include non-preset opacity in the persisted structural operation.
        tree.set_opacity(nyatidraw_api::LayerTreeNodeId::Raster(destination), 17_777)
            .unwrap();
        let canvas = CanvasSpec {
            width_px: 32,
            height_px: 32,
            pixels_per_inch: 96,
        };
        let expected_export = flatten_layer_tree_rgba8(&after, &tree, canvas).unwrap();
        if let Some(path) = std::env::var_os(REOPEN) {
            let (_, tiles, reopened_tree, _, _, _) =
                open_materialization_session(&ProjectLocation::UntitledRecovery(path.into()))
                    .unwrap();
            assert_eq!(tiles, after);
            assert_eq!(reopened_tree, tree);
            assert_eq!(
                flatten_layer_tree_rgba8(&tiles, &reopened_tree, canvas).unwrap(),
                expected_export
            );
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-duplicate-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let (mut session, _, _, _, next_id, sink) =
            open_materialization_session(&ProjectLocation::UntitledRecovery(path.clone())).unwrap();
        let db = match &sink {
            ProjectSink::UntitledRecovery { db, .. } | ProjectSink::ExplicitProject { db, .. } => {
                db
            }
        };
        for (offset, tiles, metadata) in [
            (0, before.clone(), &original_tree),
            (1, after.clone(), &tree),
        ] {
            let batch = session
                .prepare_structural_change(
                    SnapshotId(next_id + offset),
                    HistoryNodeId(next_id + offset),
                    u64::try_from(offset + 1).unwrap(),
                    tiles,
                )
                .unwrap();
            db.commit_structural_with_layer_tree(&batch, metadata)
                .unwrap();
            session.accept_structural_change(&batch).unwrap();
        }
        let undo = session.prepare_undo_cursor().unwrap();
        assert_eq!(
            db.load_cursor_layer_tree(undo.target()).unwrap(),
            Some(original_tree)
        );
        let restored = db.load_cursor_tiles(undo.target()).unwrap();
        assert_eq!(restored, before);
        db.persist_history_cursor(undo.target()).unwrap();
        session.accept_history_cursor_move(undo, restored).unwrap();
        let redo = session.prepare_redo_cursor().unwrap();
        assert_eq!(
            db.load_cursor_layer_tree(redo.target()).unwrap(),
            Some(tree)
        );
        let restored = db.load_cursor_tiles(redo.target()).unwrap();
        assert_eq!(restored, after);
        db.persist_history_cursor(redo.target()).unwrap();
        session.accept_history_cursor_move(redo, restored).unwrap();
        drop(session);
        drop(sink);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_canvas::tests::duplicate_layer_preserves_off_page_artwork_history_and_reopen"])
            .env(REOPEN, &path).status().unwrap();
        assert!(status.success());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn clipboard_cut_paste_preserves_artwork_on_failure_undo_and_process_restart() {
        // Product risk: clipboard contention must not cut artwork, and paste
        // must save its new layer and exact alpha atomically with pixel history.
        use crate::artwork_clipboard::{ArtworkClipboard, MemoryClipboard};
        use crate::edit_worker::execute_with_clipboard;
        const REOPEN: &str = "NYATIDRAW_TEST_CLIPBOARD_REOPEN";
        let tree = default_layer_tree();
        let canvas = CanvasSpec {
            width_px: 3,
            height_px: 1,
            pixels_per_inch: 96,
        };
        let key = |layer, x| TileKey {
            layer,
            mip: 0,
            x,
            y: 0,
        };
        let mut pixels = vec![0; TILE_BYTE_LEN];
        pixels[..12].copy_from_slice(&[128, 0, 0, 128, 0, 255, 0, 255, 0, 0, 64, 64]);
        let before = TileSnapshot::from_tiles([
            (key(LIVE_LAYER, 0), pixels),
            (key(LIVE_LAYER, -1), vec![64; TILE_BYTE_LEN]),
        ])
        .unwrap();
        let expected_png = nyatidraw_png_io::encode_png_bytes(
            &flatten_layer_tree_rgba8(&before, &tree, canvas).unwrap(),
        )
        .unwrap();
        if let Some(path) = std::env::var_os(REOPEN) {
            let (_, tiles, reopened_tree, reopened_canvas, _, _) =
                open_materialization_session(&ProjectLocation::UntitledRecovery(path.into()))
                    .unwrap();
            assert_eq!(reopened_canvas, canvas);
            let pasted = raster_layer_ids(&reopened_tree)
                .into_iter()
                .find(|id| *id != LIVE_LAYER)
                .unwrap();
            assert_eq!(reopened_tree.raster(pasted).unwrap().name, "붙여넣기");
            assert_eq!(
                tiles.get(key(LIVE_LAYER, -1)),
                before.get(key(LIVE_LAYER, -1))
            );
            assert_eq!(
                &tiles.get(key(pasted, 0)).unwrap().pixels()[..12],
                &[128, 0, 0, 128, 0, 0, 0, 0, 0, 0, 64, 64]
            );
            assert_eq!(
                nyatidraw_png_io::encode_png_bytes(
                    &flatten_layer_tree_rgba8(&tiles, &reopened_tree, canvas).unwrap()
                )
                .unwrap(),
                expected_png
            );
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-clipboard-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let (mut session, _, _, _, mut next_id, sink) =
            open_materialization_session(&ProjectLocation::UntitledRecovery(path.clone())).unwrap();
        let db = match &sink {
            ProjectSink::UntitledRecovery { db, .. } | ProjectSink::ExplicitProject { db, .. } => {
                db
            }
        };
        db.persist_canvas_spec(canvas).unwrap();
        let seed = session
            .prepare_structural_change(
                SnapshotId(next_id),
                HistoryNodeId(next_id),
                1,
                before.clone(),
            )
            .unwrap();
        db.commit_structural_with_layer_tree(&seed, &tree).unwrap();
        session.accept_structural_change(&seed).unwrap();
        next_id += 1;
        let mut clipboard = MemoryClipboard::default();
        let mut selection = Some(Arc::new(
            nyatidraw_paint_cpu::SelectionMask::from_packed_bits(3, 1, &[0b101]).unwrap(),
        ));
        let head = session.current_snapshot();
        let id_before = next_id;
        let copied = execute_with_clipboard(
            EditCommand::CopySelection,
            LIVE_LAYER,
            canvas,
            &tree,
            &mut selection,
            &mut session,
            &mut next_id,
            db,
            &mut clipboard,
        )
        .ok()
        .unwrap();
        assert!(copied.tiles.is_none());
        assert_eq!(session.current_snapshot(), head);
        assert_eq!(next_id, id_before);
        assert_eq!(session.tiles(), &before);
        assert_eq!(clipboard.read(canvas).unwrap().origin(), [0, 0]);
        let bytes_before = clipboard.bytes.clone();
        clipboard.reject_write = true;
        assert!(
            execute_with_clipboard(
                EditCommand::CutSelection,
                LIVE_LAYER,
                canvas,
                &tree,
                &mut selection,
                &mut session,
                &mut next_id,
                db,
                &mut clipboard
            )
            .is_err()
        );
        assert_eq!(session.tiles(), &before);
        assert_eq!(session.current_snapshot(), head);
        assert_eq!(clipboard.bytes, bytes_before);
        clipboard.reject_write = false;
        let mut locked = tree.clone();
        locked.set_locked(LIVE_LAYER, true).unwrap();
        assert!(
            execute_with_clipboard(
                EditCommand::CutSelection,
                LIVE_LAYER,
                canvas,
                &locked,
                &mut selection,
                &mut session,
                &mut next_id,
                db,
                &mut clipboard
            )
            .is_err()
        );
        assert_eq!(next_id, id_before);
        let cut = execute_with_clipboard(
            EditCommand::CutSelection,
            LIVE_LAYER,
            canvas,
            &tree,
            &mut selection,
            &mut session,
            &mut next_id,
            db,
            &mut clipboard,
        )
        .ok()
        .unwrap()
        .tiles
        .unwrap();
        assert_eq!(
            &cut.get(key(LIVE_LAYER, 0)).unwrap().pixels()[..12],
            &[0, 0, 0, 0, 0, 255, 0, 255, 0, 0, 0, 0]
        );
        assert_eq!(
            cut.get(key(LIVE_LAYER, -1)),
            before.get(key(LIVE_LAYER, -1))
        );
        clipboard.bytes = Some(vec![0; 24]);
        let cut_id = next_id;
        assert!(
            execute_with_clipboard(
                EditCommand::PasteSelection,
                LIVE_LAYER,
                canvas,
                &tree,
                &mut selection,
                &mut session,
                &mut next_id,
                db,
                &mut clipboard
            )
            .is_err()
        );
        assert_eq!(next_id, cut_id);
        assert_eq!(session.tiles(), &cut);
        clipboard.bytes = bytes_before;
        let pasted = execute_with_clipboard(
            EditCommand::PasteSelection,
            LIVE_LAYER,
            canvas,
            &tree,
            &mut selection,
            &mut session,
            &mut next_id,
            db,
            &mut clipboard,
        )
        .ok()
        .unwrap();
        let pasted_tree = pasted.tree.unwrap();
        let pasted_id = pasted.active_layer.unwrap();
        assert_eq!(
            pasted_tree
                .parent_and_index(nyatidraw_api::LayerTreeNodeId::Raster(pasted_id))
                .unwrap()
                .1,
            1
        );
        assert!(selection.is_none());
        let final_tiles = session.tiles().clone();
        assert_eq!(
            nyatidraw_png_io::encode_png_bytes(
                &flatten_layer_tree_rgba8(&final_tiles, &pasted_tree, canvas).unwrap()
            )
            .unwrap(),
            expected_png
        );
        let undo = session.prepare_undo_cursor().unwrap();
        let restored = db.load_cursor_tiles(undo.target()).unwrap();
        assert_eq!(restored, cut);
        assert_eq!(
            db.load_cursor_layer_tree(undo.target()).unwrap().unwrap(),
            tree
        );
        db.persist_history_cursor(undo.target()).unwrap();
        session.accept_history_cursor_move(undo, restored).unwrap();
        let redo = session.prepare_redo_cursor().unwrap();
        let restored = db.load_cursor_tiles(redo.target()).unwrap();
        assert_eq!(restored, final_tiles);
        assert_eq!(
            db.load_cursor_layer_tree(redo.target()).unwrap().unwrap(),
            pasted_tree
        );
        db.persist_history_cursor(redo.target()).unwrap();
        session.accept_history_cursor_move(redo, restored).unwrap();
        drop(session);
        drop(sink);
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_canvas::tests::clipboard_cut_paste_preserves_artwork_on_failure_undo_and_process_restart"])
            .env(REOPEN, &path).status().unwrap().success());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn eyedropper_is_read_only_and_picked_color_survives_paint_save_reopen() {
        // Product risk: sampling must not create history or alter pixels, and
        // sampled translucent RGB must not darken subsequent saved artwork.
        const REOPEN: &str = "NYATIDRAW_TEST_PICK_COLOR_REOPEN";
        let tree = default_layer_tree();
        let canvas = nyatidraw_api::CanvasSpec {
            width_px: 2,
            height_px: 1,
            pixels_per_inch: 96,
        };
        let key = |x| TileKey {
            layer: LIVE_LAYER,
            mip: 0,
            x,
            y: 0,
        };
        let outside = [128, 0, 0, 128].repeat(TILE_BYTE_LEN / 4);
        let before = TileSnapshot::from_tiles([(key(-1), outside.clone())]).unwrap();
        let mut painted = vec![0; TILE_BYTE_LEN];
        painted[..4].copy_from_slice(&[255, 0, 0, 255]);
        let expected = TileSnapshot::from_tiles([(key(-1), outside), (key(0), painted)]).unwrap();
        let expected_png = nyatidraw_png_io::encode_png_bytes(
            &flatten_layer_tree_rgba8(&expected, &tree, canvas).unwrap(),
        )
        .unwrap();
        if let Some(path) = std::env::var_os(REOPEN) {
            let (_, tiles, reopened_tree, reopened_canvas, _, _) =
                open_materialization_session(&ProjectLocation::UntitledRecovery(path.into()))
                    .unwrap();
            assert_eq!(tiles, expected);
            assert_eq!(reopened_tree, tree);
            assert_eq!(reopened_canvas, canvas);
            assert_eq!(
                nyatidraw_png_io::encode_png_bytes(
                    &flatten_layer_tree_rgba8(&tiles, &tree, canvas).unwrap(),
                )
                .unwrap(),
                expected_png
            );
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-pick-color-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns(),
        ));
        let (mut session, _, _, _, mut next_id, sink) =
            open_materialization_session(&ProjectLocation::UntitledRecovery(path.clone())).unwrap();
        let db = match &sink {
            ProjectSink::UntitledRecovery { db, .. } | ProjectSink::ExplicitProject { db, .. } => {
                db
            }
        };
        db.persist_canvas_spec(canvas).unwrap();
        let seed = session
            .prepare_structural_change(
                SnapshotId(next_id),
                HistoryNodeId(next_id),
                1,
                before.clone(),
            )
            .unwrap();
        db.commit_structural_with_layer_tree(&seed, &tree).unwrap();
        session.accept_structural_change(&seed).unwrap();
        next_id += 1;
        let id_before = next_id;
        let mut selection = Some(Arc::new(
            nyatidraw_paint_cpu::lasso_selection(
                canvas,
                &[[0, 0], [1, 0], [1, 1], [0, 1]],
                nyatidraw_paint_cpu::EditLimits::default(),
            )
            .unwrap(),
        ));
        let mask_before = selection.clone().unwrap();
        let gesture = crate::edit_gesture::EditGesture::begin(
            DrawingTool::Eyedropper,
            nyatidraw_api::EditSettings {
                source: nyatidraw_api::EditSource::ActiveLayer,
                ..Default::default()
            },
            [0; 4],
            true,
            sample(1, PointerPhase::Begin, -1.0, 0.0),
        );
        let command = gesture
            .finish(sample(2, PointerPhase::End, -1.0, 0.0))
            .unwrap();
        let picked = crate::edit_worker::execute(
            command,
            LIVE_LAYER,
            canvas,
            &tree,
            &mut selection,
            &mut session,
            &mut next_id,
            db,
        )
        .ok()
        .expect("sample signed translucent artwork");
        assert_eq!(picked.sampled_color, Some([255, 0, 0, 255]));
        assert!(picked.tiles.is_none());
        assert_eq!(next_id, id_before);
        assert_eq!(session.tiles(), &before);
        assert!(Arc::ptr_eq(selection.as_ref().unwrap(), &mask_before));
        let displayed = crate::edit_worker::execute(
            EditCommand::PickDisplayColor {
                point: [-1, 0],
                solo: Some(nyatidraw_api::LayerTreeNodeId::Raster(LIVE_LAYER)),
                input_sequence: (7, 2),
            },
            LIVE_LAYER,
            canvas,
            &tree,
            &mut selection,
            &mut session,
            &mut next_id,
            db,
        )
        .ok()
        .expect("temporary display sampling preserves the saved source");
        assert_eq!(displayed.sampled_color, picked.sampled_color);
        assert!(displayed.tiles.is_none());
        assert_eq!(next_id, id_before);
        assert_eq!(session.tiles(), &before);
        assert!(Arc::ptr_eq(selection.as_ref().unwrap(), &mask_before));
        assert!(
            crate::edit_worker::execute(
                EditCommand::PickColor {
                    point: [0, 0],
                    source: nyatidraw_api::EditSource::AllVisible
                },
                LIVE_LAYER,
                canvas,
                &tree,
                &mut selection,
                &mut session,
                &mut next_id,
                db,
            )
            .is_err(),
            "transparent sampling must leave the foreground unchanged"
        );
        assert_eq!(next_id, id_before);
        let color =
            nyatidraw_tiles::color::srgb8_to_linear_premultiplied(displayed.sampled_color.unwrap());
        crate::edit_worker::execute(
            EditCommand::FillSelection { color },
            LIVE_LAYER,
            canvas,
            &tree,
            &mut selection,
            &mut session,
            &mut next_id,
            db,
        )
        .ok()
        .expect("paint with sampled RGB");
        assert_eq!(session.tiles(), &expected);
        let undo = session.prepare_undo_cursor().unwrap();
        assert_eq!(db.load_cursor_tiles(undo.target()).unwrap(), before);
        drop(session);
        drop(sink);
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_canvas::tests::eyedropper_is_read_only_and_picked_color_survives_paint_save_reopen"])
            .env(REOPEN, &path).status().unwrap().success());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn clear_layer_keeps_undo_and_reopens_empty_pixels_without_deleting_layer() {
        // Product risk: clear must be a durable, undoable pixel operation,
        // including outside-page pixels, never deletion of the layer itself.
        const REOPEN: &str = "NYATIDRAW_TEST_CLEAR_REOPEN";
        if let Some(path) = std::env::var_os(REOPEN) {
            let (_, tiles, tree, _, _, _) =
                open_materialization_session(&ProjectLocation::UntitledRecovery(path.into()))
                    .expect("fresh process reopens cleared document");
            assert!(tiles.is_empty());
            assert_eq!(tree, default_layer_tree());
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-clear-test-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns(),
        ));
        let location = ProjectLocation::UntitledRecovery(path.clone());
        let (mut session, _, tree, _, mut next_id, sink) =
            open_materialization_session(&location).expect("scratch project");
        let db = match &sink {
            ProjectSink::UntitledRecovery { db, .. } | ProjectSink::ExplicitProject { db, .. } => {
                db
            }
        };
        let before = TileSnapshot::from_tiles([-20, 0, 300].map(|x| {
            (
                TileKey {
                    layer: LIVE_LAYER,
                    mip: 0,
                    x,
                    y: 0,
                },
                vec![255; TILE_BYTE_LEN],
            )
        }))
        .expect("signed artwork fixture");
        let seed = session
            .prepare_structural_change(
                SnapshotId(next_id),
                HistoryNodeId(next_id),
                1,
                before.clone(),
            )
            .expect("seed artwork");
        db.commit_structural_with_layer_tree(&seed, &tree)
            .expect("save seed");
        session
            .accept_structural_change(&seed)
            .expect("accept seed");
        next_id += 1;
        let outcome = crate::edit_worker::execute(
            EditCommand::ClearActiveLayer,
            LIVE_LAYER,
            nyatidraw_api::CanvasSpec::DEFAULT,
            &tree,
            &mut None,
            &mut session,
            &mut next_id,
            db,
        )
        .ok()
        .expect("clear commits successfully");
        assert!(outcome.tiles.expect("clear changed pixels").is_empty());
        let undo = session.prepare_undo_cursor().expect("clear undo exists");
        let restored = db.load_cursor_tiles(undo.target()).expect("undo pixels");
        assert_eq!(restored.root(), before.root());
        db.persist_history_cursor(undo.target()).expect("save undo");
        session
            .accept_history_cursor_move(undo, restored)
            .expect("accept undo");
        let redo = session.prepare_redo_cursor().expect("clear redo exists");
        let cleared = db.load_cursor_tiles(redo.target()).expect("redo pixels");
        assert!(cleared.is_empty());
        db.persist_history_cursor(redo.target()).expect("save redo");
        session
            .accept_history_cursor_move(redo, cleared)
            .expect("accept redo");
        drop(session);
        drop(sink);
        let status = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", "native_canvas::tests::clear_layer_keeps_undo_and_reopens_empty_pixels_without_deleting_layer"])
            .env(REOPEN, &path).status().expect("start fresh verifier");
        assert!(status.success());
        std::fs::remove_file(path).expect("remove scratch fixture");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn smoothing_live_dabs_and_saved_replay_remain_identical_after_process_restart() {
        // Product risk: filtering only preview or filtering replay a second time
        // changes the artwork when a stroke closes or the project is reopened.
        const REOPEN: &str = "NYATIDRAW_TEST_SMOOTHING_REOPEN";
        const ROOT: &str = "NYATIDRAW_TEST_SMOOTHING_ROOT";
        let received = [
            sample(1, PointerPhase::Begin, 30.0, 32.0),
            sample(2, PointerPhase::Move, 60.0, 70.0),
            sample(3, PointerPhase::Move, 90.0, 30.0),
            sample(4, PointerPhase::Move, 120.0, 68.0),
            sample(5, PointerPhase::End, 150.0, 40.0),
        ];
        let mut path_builder = StrokePath::new(100);
        let expected: Vec<_> = received
            .iter()
            .flat_map(|sample| path_builder.process(*sample).unwrap().as_slice().to_vec())
            .collect();
        if let Some(path) = std::env::var_os(REOPEN).map(PathBuf::from) {
            let database = ProjectDb::open(&path).unwrap();
            let reopened = database.load_reopened().unwrap().unwrap();
            assert_eq!(reopened.current().unwrap().stroke.samples(), expected);
            assert_eq!(
                format!("{:?}", reopened.current_tiles().root()),
                std::env::var(ROOT).unwrap()
            );
            let output = flatten_layer_tree_rgba8(
                reopened.current_tiles(),
                &default_layer_tree(),
                CanvasSpec::default(),
            )
            .unwrap();
            let png =
                nyatidraw_png_io::decode_png(&path.with_extension("png"), LIVE_LAYER).unwrap();
            let imported =
                flatten_layer_tree_rgba8(&png.tiles, &default_layer_tree(), png.canvas).unwrap();
            assert!(
                output.pixels == imported.pixels,
                "fresh-process PNG decode must match the pre-close artwork exactly"
            );
            return;
        }
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-smoothing-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let live_ink = LiveInkBridge::with_capacity(16, LIVE_LAYER);
        let bootstrap = MaterializationWorker::start(
            live_ink.clone(),
            &ProjectLocation::UntitledRecovery(path.clone()),
        )
        .unwrap();
        let mut pipeline = StrokePipeline::fixture(live_ink.clone(), bootstrap.worker);
        let mut drawing = pipeline.drawing;
        drawing.brush_settings.smoothing = 100;
        live_ink.push(received[0]).unwrap();
        pipeline.drain(LIVE_LAYER, &drawing);
        // Mid-stroke UI settings are not allowed to change captured correction.
        drawing.brush_settings.smoothing = 0;
        for sample in &received[1..] {
            live_ink.push(*sample).unwrap();
        }
        assert!(pipeline.drain(LIVE_LAYER, &drawing).artwork_closed);
        let live_dabs: Vec<_> = pipeline
            .gpu_ops
            .iter()
            .filter_map(|op| match op {
                GpuStrokeOp::Dabs { dabs, .. } => Some(dabs.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect();
        assert_ne!(live_dabs, []);
        drop(pipeline);
        assert!(!live_ink.workspace_failed());
        let database = ProjectDb::open(&path).unwrap();
        let reopened = database.load_reopened().unwrap().unwrap();
        let stroke = &reopened.current().unwrap().stroke;
        assert_eq!(stroke.samples(), expected);
        assert_ne!(
            stroke.samples()[1].position_document,
            received[1].position_document
        );
        let mut replay_dabs = Vec::new();
        nyatidraw_brush::replay_round_stroke(
            &stroke.brush,
            &stroke.recorded,
            stroke.samples(),
            &mut replay_dabs,
        )
        .unwrap();
        assert_eq!(
            live_dabs, replay_dabs,
            "GPU command stream and recorded samples use identical evaluated positions"
        );
        let root = format!("{:?}", reopened.current_tiles().root());
        let page = flatten_layer_tree_rgba8(
            reopened.current_tiles(),
            &default_layer_tree(),
            CanvasSpec::default(),
        )
        .unwrap();
        assert!(
            page.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 0)
        );
        nyatidraw_png_io::encode_png(&path.with_extension("png"), &page).unwrap();
        drop(database);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_canvas::tests::smoothing_live_dabs_and_saved_replay_remain_identical_after_process_restart"])
            .env(REOPEN, &path)
            .env(ROOT, root)
            .status().unwrap();
        assert!(status.success());
        std::fs::remove_file(path.with_extension("png")).unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn untitled_recovery_reopens_exact_cpu_tiles_after_lifecycle_restart() {
        const REOPEN_PATH: &str = "NYATIDRAW_TEST_NEW_DOCUMENT_REOPEN";
        const REOPEN_ROOT: &str = "NYATIDRAW_TEST_NEW_DOCUMENT_ROOT";
        if let Some(path) = std::env::var_os(REOPEN_PATH) {
            // A fresh test process must see the same baseline and artwork;
            // dropping handles in the original process alone is not that proof.
            let (_, tiles, tree, _, _, _) =
                open_materialization_session(&ProjectLocation::UntitledRecovery(path.into()))
                    .expect("new process reopens committed document");
            assert_eq!(tree, default_layer_tree());
            assert_eq!(
                format!("{:?}", tiles.root()),
                std::env::var(REOPEN_ROOT).expect("parent supplied expected content root"),
            );
            return;
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-untitled-recovery-test-{}-{nonce}.ntdr",
            std::process::id(),
        ));
        let location = ProjectLocation::UntitledRecovery(path.clone());

        let (mut session, initial_tiles, initial_tree, canvas, next_id, sink) =
            open_materialization_session(&location).expect("fresh untitled recovery store opens");
        // Product risk: changing defaults must not introduce hidden/background
        // artwork or change the baseline hierarchy on undo and reopen.
        assert!(initial_tiles.is_empty());
        assert_eq!(initial_tree, default_layer_tree());
        let begin = sample(1, PointerPhase::Begin, 128.0, 128.0);
        let end = sample(2, PointerPhase::End, 260.0, 196.0);
        let mut evaluator = RoundBrushEvaluator::new(0x4e41_5941_5449);
        let mut dabs = Vec::new();
        let mut stroke =
            nyatidraw_brush::begin_round_stroke(&mut evaluator, &LIVE_BRUSH, begin, &mut dabs);
        dabs.clear();
        evaluator.push(&mut stroke, &[end], &mut dabs);
        dabs.clear();
        let recorded = evaluator.end(stroke, &mut dabs);
        let batch = session
            .prepare_round_stroke(
                &nyatidraw_paint_gpu::HeadlessInk,
                SnapshotId(next_id),
                HistoryNodeId(next_id),
                end.timestamp_ns,
                LIVE_LAYER,
                BrushSnapshot { preset: LIVE_BRUSH },
                recorded,
                LIVE_BRUSH_COLOR,
                vec![begin, end],
            )
            .expect("fixture stroke materializes");
        match &sink {
            ProjectSink::UntitledRecovery { db, .. } => {
                db.commit(&batch)
                    .expect("untitled recovery commits immediately");
            }
            ProjectSink::ExplicitProject { .. } => panic!("fixture must use untitled recovery"),
        }
        session
            .accept_committed(&batch)
            .expect("durably committed fixture advances session");
        let expected_tiles = batch.materialized.after.clone();
        assert_page_copy_preserves_recovery(session.tiles(), &initial_tree, canvas, &path);
        drop(session);
        drop(sink);

        let child = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "native_canvas::tests::untitled_recovery_reopens_exact_cpu_tiles_after_lifecycle_restart",
                "--nocapture",
            ])
            .env(REOPEN_PATH, &path)
            .env(REOPEN_ROOT, format!("{:?}", expected_tiles.root()))
            .status()
            .expect("spawn independent document reopen verifier");
        assert!(
            child.success(),
            "new process must preserve artwork and initial layer tree"
        );

        let (_, reopened_tiles, reopened_tree, _, _, reopened_sink) =
            open_materialization_session(&location)
                .expect("same process-lifetime recovery path reopens after suspend/resume");
        assert_eq!(reopened_tree, initial_tree);
        assert_eq!(reopened_tiles.root(), expected_tiles.root());
        assert_eq!(reopened_tiles.len(), expected_tiles.len());
        for (key, expected) in expected_tiles.iter() {
            assert_eq!(
                reopened_tiles
                    .get(key)
                    .map(nyatidraw_tiles::TileObject::pixels),
                Some(expected.pixels()),
                "reopened tile {key:?} differs from its committed CPU authority"
            );
        }
        drop(reopened_sink);
        std::fs::remove_file(path).expect("test-only recovery fixture is removable");
    }

    fn assert_page_copy_preserves_recovery(
        tiles: &TileSnapshot,
        tree: &LayerTree,
        canvas: CanvasSpec,
        path: &std::path::Path,
    ) {
        let copied_tiles = TileSnapshot::from_objects(
            crate::artwork_clipboard::page_tiles(tiles, canvas).unwrap(),
        )
        .unwrap();
        let mut clipboard = crate::artwork_clipboard::MemoryClipboard {
            reject_write: true,
            ..Default::default()
        };
        assert!(crate::artwork_clipboard::copy_page(tiles, tree, canvas, &mut clipboard).is_err());
        clipboard.reject_write = false;
        crate::artwork_clipboard::copy_page(&copied_tiles, tree, canvas, &mut clipboard).unwrap();
        let copied =
            crate::artwork_clipboard::ArtworkClipboard::read(&mut clipboard, canvas).unwrap();
        let page = nyatidraw_paint_cpu::flatten_layer_tree_rgba8(tiles, tree, canvas).unwrap();
        assert_eq!(copied.size(), [canvas.width_px, canvas.height_px]);
        assert_eq!(copied.pixels(), page.pixels);
        assert!(
            !path.with_extension("png").exists(),
            "copy must not publish a named image"
        );
    }

    #[test]
    fn newer_export_generation_blocks_a_stale_final_replacement() {
        // Product risk: an earlier PNG encoder must never replace the target
        // after a later Save has already been accepted.
        let mut generations = ExportGenerationGate::default();
        generations.accept_submission(1);
        generations.accept_submission(2);

        assert!(!generations.is_current(1));
        assert!(generations.is_current(2));
    }

    #[test]
    fn full_completion_lane_quarantines_input_and_fail_stops_delivery() {
        // Product risk: a closed stroke's exact GPU-preview retirement payload
        // must never be silently lost when the bounded completion lane fills.
        let live_ink = LiveInkBridge::with_capacity(1, LIVE_LAYER);
        let (sender, receiver) = sync_channel(1);
        sender
            .try_send(ClosedStrokeCompletion {
                snapshot: TileSnapshot::empty(),
                mask: false,
                ordinal: 1,
                stroke_generation: 1,
                tiles: Vec::new(),
                history: None,
            })
            .expect("fixture fills the completion lane");

        assert!(!publish_closed_completion(
            &sender,
            &AtomicBool::new(false),
            &live_ink,
            ClosedStrokeCompletion {
                snapshot: TileSnapshot::empty(),
                mask: false,
                ordinal: 2,
                stroke_generation: 2,
                tiles: Vec::new(),
                history: None,
            },
        ));
        assert!(live_ink.workspace_failed());
        assert_eq!(
            receiver
                .try_recv()
                .expect("the already accepted payload remains available")
                .ordinal,
            1
        );
    }

    #[test]
    fn shutdown_preserves_all_closed_artwork_beyond_display_completion_capacity() {
        // Product risk: closing the canvas must not lose pending closed
        // strokes merely because nobody can consume GPU completions anymore.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-close-drain-test-{}-{nonce}.ntdr",
            std::process::id(),
        ));
        let location = ProjectLocation::UntitledRecovery(path.clone());
        let live_ink = LiveInkBridge::with_capacity(512, LIVE_LAYER);
        let bootstrap = MaterializationWorker::start(live_ink.clone(), &location)
            .expect("scratch writer starts");
        let pending = Arc::clone(&bootstrap.worker.pending);
        enqueue_synthetic_durability_probe(&live_ink).expect("32 closed strokes fit native lane");
        drop(StrokePipeline::fixture(live_ink.clone(), bootstrap.worker));

        assert!(
            !live_ink.workspace_failed(),
            "retired display cannot stop persistence"
        );
        assert_eq!(
            pending.load(Ordering::Relaxed),
            0,
            "every accepted stroke drained"
        );
        let database = ProjectDb::open(&path).expect("shutdown released writer lock");
        let reopened = database
            .load_reopened()
            .expect("valid durable project")
            .expect("closed artwork persisted");
        assert_eq!(reopened.current_snapshot(), SnapshotId(32));
        assert_eq!(reopened.history().node_count(), 32);
        assert!(!reopened.current_tiles().is_empty());
        drop(database);
        std::fs::remove_file(path).expect("remove owned scratch project");
    }

    fn expected_close_samples(mut received: Vec<StylusSample>, case: &str) -> Vec<StylusSample> {
        let mut end = *received.last().unwrap();
        end.sequence += 1;
        end.phase = PointerPhase::End;
        received.push(end);
        let mut path = StrokePath::new(if case == "smoothed-tail" { 100 } else { 0 });
        received
            .iter()
            .flat_map(|sample| path.process(*sample).unwrap().as_slice().to_vec())
            .collect()
    }

    #[test]
    fn close_preserves_received_samples_without_resurrecting_cancelled_or_invalid_strokes() {
        let nonce = system_timestamp_ns();
        for case in [
            "tap",
            "line",
            "cancel",
            "discontinuity",
            "limit",
            "sequence",
            "smoothing-invalid",
            "smoothed-tail",
            "smoothed-cancel",
        ] {
            let path = std::env::temp_dir().join(format!(
                "nyatidraw-active-close-{}-{nonce}-{case}.ntdr",
                std::process::id(),
            ));
            let live_ink = LiveInkBridge::with_capacity(8, LIVE_LAYER);
            let bootstrap = MaterializationWorker::start(
                live_ink.clone(),
                &ProjectLocation::UntitledRecovery(path.clone()),
            )
            .expect("scratch writer");
            let mut pipeline = StrokePipeline::fixture(live_ink.clone(), bootstrap.worker);
            if matches!(
                case,
                "smoothing-invalid" | "smoothed-tail" | "smoothed-cancel"
            ) {
                pipeline.drawing.brush_settings.smoothing = 100;
            }
            let mut received = vec![sample(1, PointerPhase::Begin, -4.0, 12.0)];
            if case != "tap" {
                received.push(if matches!(case, "smoothed-tail" | "smoothed-cancel") {
                    sample(2, PointerPhase::Move, -3.0, 12.0)
                } else {
                    sample(2, PointerPhase::Move, 150.0, 120.0)
                });
            }
            for sample in &received {
                live_ink.push(*sample).expect("bounded fixture admission");
            }
            pipeline.drain(LIVE_LAYER, &{ pipeline.drawing });
            match case {
                "cancel" | "smoothed-cancel" => {
                    live_ink
                        .push(sample(3, PointerPhase::Cancel, 150.0, 120.0))
                        .unwrap();
                }
                "discontinuity" => pipeline.consume_discontinuity(InputDiscontinuity {
                    first_lost_sequence: 3,
                    first_lost_phase: PointerPhase::End,
                    quarantined_before_ack: 0,
                }),
                "limit" => pipeline.active.as_mut().unwrap().sample_limit_exceeded = true,
                "sequence" => {
                    pipeline
                        .active
                        .as_mut()
                        .unwrap()
                        .samples
                        .last_mut()
                        .unwrap()
                        .sequence = u64::MAX;
                }
                "smoothing-invalid" => {
                    live_ink
                        .push(sample(3, PointerPhase::Move, f64::NAN, 120.0))
                        .unwrap();
                    pipeline.drain(LIVE_LAYER, &{ pipeline.drawing });
                    assert!(pipeline.active.is_none());
                    assert!(pipeline.awaiting_clean_begin);
                }
                _ => {}
            }
            drop(pipeline);
            let database = ProjectDb::open(&path).expect("closed writer unlocked project");
            let reopened = database.load_reopened().expect("valid recovery state");
            if matches!(case, "tap" | "line" | "smoothed-tail") {
                let reopened = reopened.expect("healthy active stroke was saved");
                let saved = reopened.current().unwrap().stroke.samples();
                let expected = expected_close_samples(received, case);
                assert_eq!(
                    saved, expected,
                    "{case}: every received sample and last position survive"
                );
                assert_eq!(reopened.history().node_count(), 1);
                assert!(!reopened.current_tiles().is_empty());
            } else {
                assert!(
                    reopened.is_none(),
                    "{case}: shutdown must not resurrect unsafe artwork"
                );
            }
            assert_eq!(
                live_ink.workspace_failed(),
                matches!(case, "limit" | "sequence")
            );
            drop(database);
            std::fs::remove_file(path).expect("remove owned scratch project");
        }
    }

    #[test]
    fn mask_work_limit_cancels_before_durability_without_poisoning_the_workspace() {
        for case in ["move", "end", "close"] {
            let phase = if case == "end" {
                PointerPhase::End
            } else {
                PointerPhase::Move
            };
            let live_ink = LiveInkBridge::with_capacity(4, LIVE_LAYER);
            let (sender, receiver) = sync_channel(2);
            let (_completed_sender, completed) = sync_channel(2);
            let worker = MaterializationWorker {
                sender: Some(sender),
                completed,
                handle: None,
                pending: Arc::new(AtomicUsize::new(0)),
                display_retired: Arc::new(AtomicBool::new(false)),
                export_generations: Arc::new(Mutex::new(ExportGenerationGate::default())),
                scaled_export: scaled_export::Lane::default(),
                sprite_export: sprite_export::Lane::default(),
                tool_state: tool_state::Pending::default(),
                clipboard: crate::artwork_clipboard::PageCopyWorker::default(),
                live_ink: live_ink.clone(),
            };
            let mut pipeline = StrokePipeline::fixture(live_ink.clone(), worker);
            pipeline.selected_mask = Some(nyatidraw_document::LayerMask {
                id: nyatidraw_api::MaskId(3),
                enabled: true,
                default_coverage: 255,
            });
            let drawing = pipeline.drawing;
            live_ink
                .push(sample(1, PointerPhase::Begin, 32.0, 32.0))
                .unwrap();
            pipeline.drain(LIVE_LAYER, &drawing);
            let generation = pipeline.active.as_ref().unwrap().generation;
            pipeline.active.as_mut().unwrap().mask_work =
                nyatidraw_paint_cpu::MaskStrokeBudget::new(nyatidraw_paint_cpu::EditLimits {
                    max_filter_work: 0,
                    ..Default::default()
                });
            pipeline.gpu_ops.clear();
            live_ink.push(sample(2, phase, 64.0, 32.0)).unwrap();
            assert!(!pipeline.drain(LIVE_LAYER, &drawing).artwork_closed);
            assert!(pipeline.active.is_none() && pipeline.awaiting_clean_begin);
            assert!(!pipeline.fatal && !live_ink.workspace_failed());
            assert_eq!(pipeline.closed_strokes, 0);
            assert!(pipeline.gpu_ops.iter().any(|op| matches!(op,
                GpuStrokeOp::Finish { generation: actual, disposition: LiveStrokeDisposition::Cancel }
                if *actual == generation)));
            if case == "close" {
                pipeline.seal_active_for_shutdown();
            }
            assert!(
                receiver.try_recv().is_err(),
                "close must not resurrect cancelled mask artwork"
            );
            live_ink
                .push(sample(3, PointerPhase::End, 64.0, 32.0))
                .unwrap();
            pipeline.drain(LIVE_LAYER, &drawing);
            assert!(
                receiver.try_recv().is_err(),
                "late End must not save the rejected partial stroke"
            );
            live_ink
                .push(sample(4, PointerPhase::Begin, 32.0, 32.0))
                .unwrap();
            pipeline.drain(LIVE_LAYER, &drawing);
            assert!(pipeline.active.is_some() && !pipeline.awaiting_clean_begin);
            live_ink
                .push(sample(5, PointerPhase::Cancel, 32.0, 32.0))
                .unwrap();
            pipeline.drain(LIVE_LAYER, &drawing);
        }
    }

    #[test]
    fn freed_writer_capacity_cannot_reorder_closed_strokes_ahead_of_the_semantic_backlog() {
        // Product risk: swapping queued paint/erase operations changes artwork.
        // The real bounded channel is empty, but an older semantic request
        // still owns the next writer position.
        let request = |ordinal| {
            let begin = sample(ordinal * 2, PointerPhase::Begin, 10.0, 10.0);
            let end = sample(ordinal * 2 + 1, PointerPhase::End, 12.0, 10.0);
            let mut evaluator = RoundBrushEvaluator::new(1);
            let mut dabs = Vec::new();
            let mut token =
                nyatidraw_brush::begin_round_stroke(&mut evaluator, &LIVE_BRUSH, begin, &mut dabs);
            evaluator.push(&mut token, &[end], &mut dabs);
            ClosedStrokeRequest {
                result: None,
                mask: None,
                wet: None,
                selection: None,
                alpha_locked: false,
                ordinal,
                stroke_generation: ordinal,
                layer: LIVE_LAYER,
                recorded: evaluator.end(token, &mut dabs),
                samples: vec![begin, end],
                brush: BrushSnapshot { preset: LIVE_BRUSH },
                color: LIVE_BRUSH_COLOR,
                end_timestamp_ns: end.timestamp_ns,
                enqueued_at: Instant::now(),
            }
        };
        let live_ink = LiveInkBridge::with_capacity(2, LIVE_LAYER);
        let (sender, receiver) = sync_channel(2);
        let (_completed_sender, completed) = sync_channel(2);
        let worker = MaterializationWorker {
            sender: Some(sender),
            completed,
            handle: None,
            pending: Arc::new(AtomicUsize::new(0)),
            display_retired: Arc::new(AtomicBool::new(false)),
            export_generations: Arc::new(Mutex::new(ExportGenerationGate::default())),
            scaled_export: scaled_export::Lane::default(),
            sprite_export: sprite_export::Lane::default(),
            tool_state: tool_state::Pending::default(),
            clipboard: crate::artwork_clipboard::PageCopyWorker::default(),
            live_ink: live_ink.clone(),
        };
        let mut pipeline = StrokePipeline::fixture(live_ink, worker);
        pipeline.defer_materialization(request(1));
        pipeline.queue_closed_stroke(request(2));
        assert!(
            matches!(
                receiver.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ),
            "a newly free slot must not admit the newer stroke first"
        );
        pipeline.flush_pending_materializations();
        for expected in [1, 2] {
            let WorkerRequest::Stroke(actual) = receiver.try_recv().expect("closed request") else {
                panic!("unexpected worker request");
            };
            assert_eq!(
                actual.ordinal, expected,
                "semantic order must survive backpressure"
            );
        }
        assert!(pipeline.pending_materializations.is_empty());
    }

    #[test]
    fn closing_export_matches_drained_artwork_and_failure_preserves_project_after_restart() {
        const REOPEN: &str = "NYATIDRAW_TEST_CLOSING_EXPORT_REOPEN";
        const FAILED: &str = "NYATIDRAW_TEST_CLOSING_EXPORT_FAILED";
        if let Some(directory) = std::env::var_os(REOPEN).map(PathBuf::from) {
            let location = ProjectLocation::Explicit {
                path: directory.join("drawing.ntdr"),
                bootstrap_png: None,
            };
            let (session, tiles, tree, canvas, _, sink) =
                open_materialization_session(&location).unwrap();
            assert_eq!(session.current_snapshot(), SnapshotId(2));
            assert!(!tiles.is_empty());
            if std::env::var_os(FAILED).is_none() {
                let mut generations = ExportGenerationGate::default();
                generations.accept_submission(1);
                let expected = directory.join("reopened.png");
                export_current_png(
                    &expected,
                    &tiles,
                    &tree,
                    canvas,
                    1,
                    &Mutex::new(generations),
                )
                .unwrap();
                assert_eq!(
                    std::fs::read(directory.join("drawing.png")).unwrap(),
                    std::fs::read(expected).unwrap()
                );
            }
            drop(sink);
            return;
        }
        for (early_save, failing_output) in [(false, false), (true, false), (false, true)] {
            let directory = std::env::temp_dir().join(format!(
                "nyatidraw-closing-export-{}-{}",
                std::process::id(),
                system_timestamp_ns()
            ));
            std::fs::create_dir(&directory).unwrap();
            let source = directory.join("source.png");
            nyatidraw_png_io::encode_png(
                &source,
                &nyatidraw_tiles::FlattenedRgba8 {
                    origin_x: 0,
                    origin_y: 0,
                    width: 32,
                    height: 32,
                    pixels: vec![0; 32 * 32 * 4],
                },
            )
            .unwrap();
            let ink = LiveInkBridge::with_capacity(8, LIVE_LAYER);
            let bootstrap = MaterializationWorker::start(
                ink.clone(),
                &ProjectLocation::Explicit {
                    path: directory.join("drawing.ntdr"),
                    bootstrap_png: Some(source),
                },
            )
            .unwrap();
            let mut pipeline = StrokePipeline::fixture(ink.clone(), bootstrap.worker);
            let output = directory.join("drawing.png");
            if early_save {
                let generation = pipeline.materializer.reserve_export().unwrap();
                pipeline
                    .materializer
                    .enqueue_export(generation, output.clone(), false)
                    .unwrap();
            }
            if failing_output {
                std::fs::create_dir(&output).unwrap();
            }
            ink.push(sample(1, PointerPhase::Begin, 12.0, 12.0))
                .unwrap();
            ink.push(sample(2, PointerPhase::Move, 20.0, 20.0)).unwrap();
            pipeline.prepare_shutdown();
            let generation = pipeline.materializer.reserve_export().unwrap();
            pipeline
                .materializer
                .enqueue_export(generation, output, true)
                .unwrap();
            drop(pipeline);
            assert!(
                !ink.workspace_failed(),
                "PNG failure must not damage durable artwork"
            );
            assert_eq!(
                matches!(ink.export_status_snapshot(), ExportStatus::Failed { .. }),
                failing_output
            );
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", "native_canvas::tests::closing_export_matches_drained_artwork_and_failure_preserves_project_after_restart"])
                .env(REOPEN, &directory).env_remove(FAILED);
            if failing_output {
                child.env(FAILED, "1");
            }
            assert!(child.status().unwrap().success());
            std::fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn png_pair_import_export_and_project_reopen_preserve_pixels() {
        // Product risk: Open With pairing must never replace source artwork
        // until a complete export exists, and the paired project must reopen.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let directory = std::env::temp_dir().join(format!(
            "nyatidraw-png-pair-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).expect("create scratch pair directory");
        let png = directory.join("player.png");
        let project = directory.join("player.ntdr");
        let exported = directory.join("exported.png");
        let fixture = nyatidraw_tiles::FlattenedRgba8 {
            origin_x: 0,
            origin_y: 0,
            width: 1,
            height: 1,
            pixels: vec![64, 32, 16, 128],
        };
        nyatidraw_png_io::encode_png(&png, &fixture).expect("write source PNG");

        let location = ProjectLocation::Explicit {
            path: project.clone(),
            bootstrap_png: Some(png.clone()),
        };
        let (_, tiles, tree, canvas, _, sink) =
            open_materialization_session(&location).expect("PNG initializes paired project");
        assert_eq!((canvas.width_px, canvas.height_px), (1, 1));
        assert!(project.is_file());
        let mut generations = ExportGenerationGate::default();
        generations.accept_submission(1);
        assert!(matches!(
            export_current_png(
                &exported,
                &tiles,
                &tree,
                canvas,
                1,
                &Mutex::new(generations)
            )
            .expect("atomic PNG export"),
            ExportPngOutcome::Replaced
        ));
        let exported_pixels = nyatidraw_png_io::decode_png(&exported, LIVE_LAYER)
            .expect("decode exported PNG")
            .tiles
            .crop_base_layer_rgba8_to_canvas(LIVE_LAYER, canvas)
            .expect("crop exported PNG");
        assert_eq!(exported_pixels.pixels, fixture.pixels);
        drop(sink);

        let reopened = ProjectLocation::Explicit {
            path: project,
            bootstrap_png: None,
        };
        let (_, reopened_tiles, _, reopened_canvas, _, reopened_sink) =
            open_materialization_session(&reopened).expect("paired project reopens");
        assert_eq!(reopened_canvas, canvas);
        assert_eq!(reopened_tiles.root(), tiles.root());
        drop(reopened_sink);
        std::fs::remove_dir_all(directory).expect("remove scratch pair directory");
    }

    #[test]
    fn non_empty_invalid_png_sibling_is_preserved_without_import_fallback() {
        // Product risk: a damaged paired project must never be silently
        // replaced by importing its PNG again, which would destroy history.
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let directory = std::env::temp_dir().join(format!(
            "nyatidraw-invalid-png-pair-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).expect("create scratch pair directory");
        let png = directory.join("player.png");
        let project = directory.join("player.ntdr");
        let fixture = nyatidraw_tiles::FlattenedRgba8 {
            origin_x: 0,
            origin_y: 0,
            width: 1,
            height: 1,
            pixels: vec![64, 32, 16, 128],
        };
        nyatidraw_png_io::encode_png(&png, &fixture).expect("write source PNG");
        let invalid_project = b"not a NyatiDraw project";
        std::fs::write(&project, invalid_project).expect("write invalid sibling project");

        let location = ProjectLocation::Explicit {
            path: project.clone(),
            bootstrap_png: None,
        };
        let Err(error) = open_materialization_session(&location) else {
            panic!("non-empty invalid sibling must reject PNG import fallback");
        };
        assert!(error.contains("invalid-non-empty-preserved=true"));
        assert_eq!(
            std::fs::read(&project).expect("read preserved invalid project"),
            invalid_project,
        );
        assert!(png.is_file(), "source PNG remains untouched");
        std::fs::remove_dir_all(directory).expect("remove scratch pair directory");
    }
}

#[cfg(test)]
mod hidden_command_acceptance {
    use super::*;
    use std::time::Duration;

    #[test]
    #[ignore = "requires a real WGPU adapter; run explicitly"]
    fn hidden_resize_receipt_and_project_reopen_preserve_canvas_size() {
        const CHILD: &str = "NYATIDRAW_HIDDEN_RESIZE_REOPEN";
        if let Some(path) = std::env::var_os(CHILD) {
            let location = ProjectLocation::Explicit {
                path: PathBuf::from(path),
                bootstrap_png: None,
            };
            let (_, _, _, spec, _, _) = open_materialization_session(&location).unwrap();
            assert_eq!([spec.width_px, spec.height_px], [64, 48]);
            return;
        }
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            ..Default::default()
        }))
        .expect("GPU adapter required");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("hidden resize acceptance"),
            ..Default::default()
        }))
        .unwrap();
        let path = std::env::temp_dir().join(format!(
            "nyatidraw-hidden-{}-{}.ntdr",
            std::process::id(),
            system_timestamp_ns()
        ));
        let location = ProjectLocation::Explicit {
            path: path.clone(),
            bootstrap_png: None,
        };
        let ink = LiveInkBridge::with_capacity(64, LIVE_LAYER);
        let mut canvas = SharedGpuCanvas::new(ink.clone());
        canvas.project_location = location;
        canvas.resume(&adapter, &device, &queue);
        let _ = canvas.render(640, 480, 1.0);
        let before = ink.protocol_snapshot().0;
        let rejected = ink
            .push_tracked_command(
                Revision(u64::MAX),
                EditorCommand::Edit(EditCommand::ResizePage { size: [12, 12] }),
            )
            .unwrap();
        canvas.apply_hidden_commands(640, 480, 1.0);
        assert!(matches!(ink.take_command_receipt(rejected.0), Some(Err(_))));
        assert_eq!(ink.protocol_snapshot().0.canvas, before.canvas);
        let revision = ink.protocol_snapshot().0.revision;
        let id = ink
            .push_tracked_command(
                revision,
                EditorCommand::Edit(EditCommand::ResizePage { size: [64, 48] }),
            )
            .unwrap();
        canvas.apply_hidden_commands(640, 480, 1.0);
        assert_eq!(ink.take_command_receipt(id.0), Some(Ok(())));
        let deadline = Instant::now() + Duration::from_secs(30);
        while canvas.has_pending_artwork() {
            assert!(Instant::now() < deadline, "hidden artwork did not settle");
            std::thread::sleep(Duration::from_millis(2));
            canvas.apply_hidden_commands(640, 480, 1.0);
        }
        assert_eq!(ink.protocol_snapshot().0.edit.error, None);
        assert_eq!(
            [
                ink.protocol_snapshot().0.canvas.width_px,
                ink.protocol_snapshot().0.canvas.height_px
            ],
            [64, 48]
        );
        let save = ink
            .push_tracked_command(
                ink.protocol_snapshot().0.revision,
                EditorCommand::Project(ProjectCommand::Save),
            )
            .unwrap();
        canvas.apply_hidden_commands(640, 480, 1.0);
        assert_eq!(ink.take_command_receipt(save.0), Some(Ok(())));
        canvas.begin_close(640, 480, 1.0);
        canvas.suspend();
        assert!(!ink.workspace_failed());
        drop(canvas);
        drop(ink);
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_canvas::hidden_command_acceptance::hidden_resize_receipt_and_project_reopen_preserve_canvas_size", "--ignored"])
            .env(CHILD, &path).status().unwrap().success());
        if path.with_extension("png").exists() {
            std::fs::remove_file(path.with_extension("png")).unwrap();
        }
        std::fs::remove_file(path).unwrap();
    }
}
