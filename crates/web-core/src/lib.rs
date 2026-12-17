#![forbid(unsafe_code)]

//! Bounded drawing session with immutable CPU snapshots of committed artwork.
//! No filesystem, browser, UI, GPU, or desktop project-store dependencies.

use std::collections::{BTreeSet, VecDeque};

pub use nyatidraw_api::{BrushMode, CanvasSpec, LayerBlendMode, LayerColorEffect, LayerId};
use nyatidraw_api::{ContentRootId, GroupId, LayerTreeNodeId};
pub use nyatidraw_brush::{BrushDab, BrushPreset};
use nyatidraw_brush::{
    BrushPresetId, PencilKind, ROUND_BRUSH_ENGINE_VERSION, ROUND_BRUSH_PRESET_SCHEMA_VERSION,
    RoundBrushEvaluator, pencil_preset,
};
use nyatidraw_document::{GroupNode, LayerTreeError};
pub use nyatidraw_document::{LayerNode, LayerTree, LayerTreeNode};
use nyatidraw_paint_cpu::flatten_layer_tree_rgba8;
use nyatidraw_tiles::color::{linear_premultiplied_to_srgb8, srgb8_to_linear_premultiplied};
pub use nyatidraw_tiles::{TILE_BYTE_LEN, TILE_EDGE, TileKey, TileSnapshot};

mod animation;
mod artwork_move;
mod codec;
mod color_adjustment;
mod drawing;
mod editing;
mod interchange;
mod masks;
mod transform;
pub use artwork_move::{ArtworkMoveDraft, ArtworkMovePreview};
pub use drawing::InkBatch;
pub use interchange::WebPreferences;
#[cfg(test)]
mod animation_tests;
#[cfg(test)]
mod tests;

pub const MAX_CANVAS_EDGE: u32 = 4096;
/// Maximum distinct tile contents admitted in one snapshot.
pub const MAX_RESIDENT_TILES: usize = 1024;
/// Maximum tile-map keys, including repeated frame/layer references.
pub const MAX_RESIDENT_TILE_KEYS: usize = 2048;
pub const MAX_HISTORY_ENTRIES: usize = 128;
pub const MAX_HISTORY_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_PORTABLE_BYTES: usize = 68 * 1024 * 1024;
pub const MAX_LAYERS: usize = 32;
pub const PORTABLE_MIME: &str = "application/vnd.nyatidraw.web-document";
const MAX_COORDINATE: f64 = 32768.0;

#[must_use]
pub(crate) fn within_resident_tile_budget(tiles: &TileSnapshot) -> bool {
    let keys = tiles.total_len();
    keys <= MAX_RESIDENT_TILE_KEYS
        && (keys <= MAX_RESIDENT_TILES || tiles.unique_object_len() <= MAX_RESIDENT_TILES)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum WebTool {
    Pencil2H,
    Pencil2B,
    #[default]
    Pen,
    /// Stable historical slot for the configurable Brush tool.
    SoftBrush,
    Eraser,
    Smudge,
}

impl WebTool {
    pub const ALL: [Self; 6] = [
        Self::Pencil2H,
        Self::Pencil2B,
        Self::Pen,
        Self::SoftBrush,
        Self::Eraser,
        Self::Smudge,
    ];

    #[must_use]
    pub const fn drawing_tool(self) -> nyatidraw_api::DrawingTool {
        use nyatidraw_api::DrawingTool;
        match self {
            Self::Pencil2H | Self::Pencil2B => DrawingTool::Pencil,
            Self::Pen => DrawingTool::Pen,
            Self::SoftBrush | Self::Smudge => DrawingTool::Brush,
            Self::Eraser => DrawingTool::Eraser,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pencil2H => "2H 샤프",
            Self::Pencil2B => "2B 연필",
            Self::Pen => "펜",
            Self::SoftBrush => "브러시",
            Self::Eraser => "지우개",
            Self::Smudge => "문지르기",
        }
    }

    fn preset(self) -> BrushPreset {
        match self {
            Self::Pencil2H => pencil_preset(PencilKind::Mechanical2H),
            Self::Pencil2B => pencil_preset(PencilKind::Graphite2B),
            Self::Smudge => Self::SoftBrush.preset(),
            _ => BrushPreset {
                id: BrushPresetId(16 + self as u128),
                schema_version: ROUND_BRUSH_PRESET_SCHEMA_VERSION,
                engine_version: ROUND_BRUSH_ENGINE_VERSION,
                size_px: if self == Self::SoftBrush { 24.0 } else { 5.0 },
                opacity: 1.0,
                flow: if self == Self::SoftBrush { 0.15 } else { 1.0 },
                spacing_ratio: 0.15,
                size_pressure: true,
                opacity_pressure: false,
                size_min_ratio: 0.1,
                opacity_min_ratio: 0.0,
                hardness: if self == Self::SoftBrush { 0.0 } else { 1.0 },
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrushSettings {
    pub mode: BrushMode,
    pub legacy_tip: bool,
    pub size_px: f32,
    pub opacity: f32,
    pub hardness: f32,
    pub size_pressure: bool,
    pub opacity_pressure: bool,
    pub size_minimum_u16: u16,
    pub opacity_minimum_u16: u16,
    pub smoothing: u8,
}

impl BrushSettings {
    #[must_use]
    pub fn for_tool(tool: WebTool) -> Self {
        let settings = if tool == WebTool::Smudge {
            nyatidraw_api::BrushSettings::for_smudge()
        } else {
            nyatidraw_api::BrushSettings::for_tool(tool.drawing_tool())
        };
        Self::from_protocol(
            match tool {
                WebTool::Pencil2H => 20,
                WebTool::Pen => 100,
                _ => 50,
            },
            u16::MAX,
            settings,
        )
    }

    #[must_use]
    pub fn from_protocol(
        size_tenths: u16,
        opacity_u16: u16,
        settings: nyatidraw_api::BrushSettings,
    ) -> Self {
        Self {
            mode: settings.mode,
            legacy_tip: settings.legacy_tip,
            size_px: f32::from(size_tenths) / 10.0,
            opacity: f32::from(opacity_u16) / f32::from(u16::MAX),
            hardness: f32::from(settings.hardness_u16) / f32::from(u16::MAX),
            size_pressure: settings.size_pressure,
            opacity_pressure: settings.opacity_pressure,
            size_minimum_u16: settings.size_minimum_u16,
            opacity_minimum_u16: settings.opacity_minimum_u16,
            smoothing: settings.smoothing,
        }
    }

    fn normalized_for(mut self, tool: WebTool) -> Self {
        if matches!(tool, WebTool::Pencil2H | WebTool::Pencil2B) {
            self.hardness = 1.0;
        }
        self
    }

    fn validate(self, tool: WebTool) -> Result<Self, WebError> {
        let max_px = f32::from(tool.drawing_tool().max_size_tenths()) / 10.0;
        if !self.mode.is_valid_for(tool.drawing_tool())
            || self.mode.is_wet() != (tool == WebTool::Smudge)
            || !(0.1..=max_px).contains(&self.size_px)
            || !self.opacity.is_finite()
            || !(0.0..=1.0).contains(&self.opacity)
            || !self.hardness.is_finite()
            || !(0.0..=1.0).contains(&self.hardness)
            || self.smoothing > 100
        {
            return Err(WebError::InvalidBrush);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokePoint {
    pub x: f64,
    pub y: f64,
    pub pressure: f32,
    pub time_ms: f64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CanvasUpdate {
    /// Includes removed keys: a missing snapshot entry means erase that GPU tile.
    pub dirty_tiles: Vec<TileKey>,
    pub dirty_masks: Vec<nyatidraw_tiles::CoverageTileKey>,
    pub changed: bool,
    /// A completed artwork edit, not a transient brush preview or tool setting.
    pub committed: bool,
    /// Layer structure/properties or page dimensions changed; rebuild composition.
    pub structure_changed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WebError {
    EditRejected(String),
    InvalidCanvas,
    InvalidInput,
    InvalidBrush,
    StrokeInProgress,
    NoStroke,
    LayerUnavailable,
    InvalidLayer,
    LimitExceeded,
    InvalidPixels,
    InvalidPortable,
    UnsupportedVersion,
}

impl std::fmt::Display for WebError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::EditRejected(message) => message,
            Self::InvalidCanvas => "Canvas dimensions must be between 1 and 4096 pixels",
            Self::InvalidInput => "Invalid or out-of-range drawing input; stroke cancelled",
            Self::InvalidBrush => "Invalid brush setting",
            Self::StrokeInProgress => "Finish or cancel the current stroke first",
            Self::NoStroke => "No active stroke",
            Self::LayerUnavailable => "The active layer is hidden or locked",
            Self::InvalidLayer => "Invalid layer operation",
            Self::LimitExceeded => "Browser drawing resource limit reached",
            Self::InvalidPixels => "Invalid image pixels",
            Self::InvalidPortable => "Invalid or damaged browser project",
            Self::UnsupportedVersion => "Unsupported browser project version",
        })
    }
}

impl std::error::Error for WebError {}

impl From<LayerTreeError> for WebError {
    fn from(_: LayerTreeError) -> Self {
        Self::InvalidLayer
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Artwork {
    canvas: CanvasSpec,
    tiles: TileSnapshot,
    layers: LayerTree,
    active: LayerId,
    timeline: Option<nyatidraw_document::AnimationTimeline>,
}

/// Tool preferences are outside artwork history. Undo never changes brush/color.
pub struct WebDocument {
    artwork: Artwork,
    undo: VecDeque<Artwork>,
    redo: Vec<Artwork>,
    tool: WebTool,
    settings: [BrushSettings; WebTool::ALL.len()],
    brush_blend_mode: LayerBlendMode,
    foreground: [u8; 4],
    background: [u8; 4],
    evaluator: RoundBrushEvaluator,
    stroke: Option<drawing::ActiveStroke>,
    next_layer_id: u128,
    raster_target: Option<nyatidraw_api::RasterEditTarget>,
    selection: Option<std::sync::Arc<nyatidraw_paint_cpu::SelectionMask>>,
    clipboard: nyatidraw_editor::pixel_edit::MemoryArtworkClipboard,
    pub edit_settings: nyatidraw_api::EditSettings,
    solo: Option<LayerTreeNodeId>,
    transform: nyatidraw_editor::transform::TransformSession,
    transform_preview: Option<nyatidraw_editor::transform::TransformOutcome>,
    color_adjustment: nyatidraw_editor::color_adjustment::ColorAdjustmentSession,
    color_adjustment_preview: Option<nyatidraw_editor::color_adjustment::ColorAdjustmentOutcome>,
    revision: u128,
    active_frame: Option<nyatidraw_api::FrameId>,
    playback_frame: Option<nyatidraw_api::FrameId>,
    playback_tree: Option<LayerTree>,
    animation_display: Option<nyatidraw_editor::animation_display::FrameDisplay>,
    render_tree: Option<LayerTree>,
    render_preview_tree: Option<LayerTree>,
}

impl Default for WebDocument {
    fn default() -> Self {
        Self::new(CanvasSpec {
            width_px: 1280,
            height_px: 720,
            pixels_per_inch: 96,
        })
        .expect("default web canvas is valid")
    }
}

impl WebDocument {
    /// Creates one transparent raster layer. No background or sample artwork.
    /// # Errors
    /// Rejects zero/oversized dimensions or invalid resolution.
    pub fn new(canvas: CanvasSpec) -> Result<Self, WebError> {
        validate_canvas(canvas)?;
        Ok(Self {
            artwork: Artwork {
                canvas,
                tiles: TileSnapshot::empty(),
                layers: LayerTree::new(GroupNode {
                    id: GroupId(0),
                    name: "Root".into(),
                    visible: true,
                    opacity_u16: u16::MAX,
                    clip_to_below: false,
                    blend_mode: LayerBlendMode::Normal,
                    children: vec![LayerTreeNode::Raster(new_layer(LayerId(1), "Layer 1"))],
                })?,
                active: LayerId(1),
                timeline: None,
            },
            undo: VecDeque::new(),
            redo: Vec::new(),
            tool: WebTool::default(),
            settings: WebTool::ALL.map(BrushSettings::for_tool),
            brush_blend_mode: LayerBlendMode::Normal,
            foreground: [0, 0, 0, 255],
            background: [255; 4],
            evaluator: RoundBrushEvaluator::default(),
            stroke: None,
            next_layer_id: 2,
            raster_target: None,
            selection: None,
            clipboard: nyatidraw_editor::pixel_edit::MemoryArtworkClipboard::default(),
            edit_settings: nyatidraw_api::EditSettings::default(),
            solo: None,
            transform: nyatidraw_editor::transform::TransformSession::default(),
            transform_preview: None,
            color_adjustment: nyatidraw_editor::color_adjustment::ColorAdjustmentSession::default(),
            color_adjustment_preview: None,
            revision: 1,
            active_frame: None,
            playback_frame: None,
            playback_tree: None,
            animation_display: None,
            render_tree: None,
            render_preview_tree: None,
        })
    }

    /// Creates a white raster below the separate, active transparent drawing layer.
    /// # Errors
    /// Rejects an invalid browser canvas.
    pub fn new_with_white_background(canvas: CanvasSpec) -> Result<Self, WebError> {
        let mut document = Self::new(canvas)?;
        let layer = LayerId(document.next_layer_id);
        let layers = &mut document.artwork.layers;
        layers.insert(
            layers.root_id(),
            0,
            LayerTreeNode::Raster(new_layer(layer, "White")),
        )?;
        document.artwork.tiles =
            nyatidraw_editor::layer_edit::opaque_white_layer_tiles(canvas, layer);
        document.next_layer_id += 1;
        Ok(document)
    }

    #[must_use]
    pub const fn canvas(&self) -> CanvasSpec {
        self.artwork.canvas
    }
    #[must_use]
    pub const fn snapshot(&self) -> &TileSnapshot {
        &self.artwork.tiles
    }
    #[must_use]
    pub const fn layers(&self) -> &LayerTree {
        &self.artwork.layers
    }
    #[must_use]
    pub const fn active_layer(&self) -> LayerId {
        self.artwork.active
    }
    #[must_use]
    pub const fn tool(&self) -> WebTool {
        self.tool
    }
    #[must_use]
    pub const fn foreground(&self) -> [u8; 4] {
        self.foreground
    }
    #[must_use]
    pub const fn background(&self) -> [u8; 4] {
        self.background
    }
    #[must_use]
    pub const fn brush_settings(&self) -> BrushSettings {
        self.settings[self.tool as usize]
    }
    #[must_use]
    pub fn is_drawing(&self) -> bool {
        self.stroke.is_some()
    }
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.require_idle().is_ok() && !self.undo.is_empty()
    }
    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.require_idle().is_ok() && !self.redo.is_empty()
    }
    #[must_use]
    pub fn history_len(&self) -> usize {
        self.undo.len() + self.redo.len()
    }

    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    #[must_use]
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    #[must_use]
    pub const fn brush_blend_mode(&self) -> LayerBlendMode {
        self.brush_blend_mode
    }

    /// Sets the transient image brush blend mode.
    /// # Errors
    /// Rejects changes while drawing or with a different tool or mask target.
    pub fn set_brush_blend_mode(&mut self, mode: LayerBlendMode) -> Result<(), WebError> {
        self.require_idle()?;
        if self.tool != WebTool::SoftBrush
            || self.brush_settings().mode.is_wet()
            || self.raster_target() != nyatidraw_api::RasterEditTarget::Image(self.active_layer())
        {
            return Err(WebError::InvalidBrush);
        }
        self.brush_blend_mode = mode;
        Ok(())
    }

    /// # Errors
    /// Tool changes during a stroke are rejected; temporary host tools stay host-owned.
    pub fn select_tool(&mut self, tool: WebTool) -> Result<(), WebError> {
        self.require_idle()?;
        self.tool = tool;
        Ok(())
    }

    /// # Errors
    /// Rejects invalid settings or changing the captured preset mid-stroke.
    pub fn set_brush_settings(&mut self, settings: BrushSettings) -> Result<(), WebError> {
        self.require_idle()?;
        self.settings[self.tool as usize] = settings.validate(self.tool)?.normalized_for(self.tool);
        Ok(())
    }

    pub fn set_foreground(&mut self, color: [u8; 4]) {
        self.foreground = color;
    }
    pub fn set_background(&mut self, color: [u8; 4]) {
        self.background = color;
    }

    /// # Errors
    /// Rejects unknown layers or changing the drawing target mid-stroke.
    pub fn set_active_layer(&mut self, layer: LayerId) -> Result<(), WebError> {
        self.require_idle()?;
        self.render_layers()
            .raster(layer)
            .ok_or(WebError::InvalidLayer)?;
        self.artwork.active = layer;
        self.raster_target = Some(nyatidraw_api::RasterEditTarget::Image(layer));
        Ok(())
    }

    /// Adds a raster above the current stack and selects it.
    /// # Errors
    /// Rejects invalid names, a live stroke, or more than 32 layers.
    pub fn add_layer(&mut self, name: &str) -> Result<CanvasUpdate, WebError> {
        self.require_idle()?;
        if name.trim().is_empty() || name.chars().count() > 128 {
            return Err(WebError::InvalidLayer);
        }
        let mut tree = self.edit_tree()?;
        if crate::editing::node_count(&tree) >= MAX_LAYERS {
            return Err(WebError::LimitExceeded);
        }
        let id = LayerId(self.next_layer_id);
        let next = self
            .next_layer_id
            .checked_add(1)
            .ok_or(WebError::LimitExceeded)?;
        let mut artwork = self.artwork.clone();
        tree.insert(
            tree.root_id(),
            tree.root().children.len(),
            LayerTreeNode::Raster(new_layer(id, name.trim())),
        )?;
        self.apply_edit_tree(&mut artwork, &tree)?;
        artwork.active = id;
        crate::editing::validate_artwork(&artwork)?;
        let update = self.commit_artwork(artwork);
        self.next_layer_id = next;
        Ok(update)
    }

    /// # Errors
    /// Rejects deleting the final layer, a live stroke, or unknown layer IDs.
    pub fn delete_layer(&mut self, layer: LayerId) -> Result<CanvasUpdate, WebError> {
        self.require_idle()?;
        let mut tree = self.edit_tree()?;
        if nyatidraw_editor::layer_edit::raster_layer_ids(&tree).len() <= 1 {
            return Err(WebError::InvalidLayer);
        }
        let mut artwork = self.artwork.clone();
        tree.remove(LayerTreeNodeId::Raster(layer))?;
        self.apply_edit_tree(&mut artwork, &tree)?;
        artwork.tiles = TileSnapshot::from_planes(
            artwork
                .tiles
                .iter()
                .filter(|(key, _)| key.layer != layer)
                .map(|(key, tile)| (key, tile.clone())),
            artwork
                .tiles
                .coverage_iter()
                .filter(|(key, _)| artwork.layers.mask_ids().contains(&key.mask))
                .map(|(key, tile)| (key, tile.clone())),
        )
        .map_err(|_| WebError::InvalidPixels)?;
        artwork.active = nyatidraw_editor::layer_edit::valid_active_layer(&tree, artwork.active);
        crate::editing::validate_artwork(&artwork)?;
        Ok(self.commit_artwork(artwork))
    }

    /// # Errors
    /// Rejects invalid layer IDs or edits during an active stroke.
    pub fn set_layer_visible(
        &mut self,
        layer: LayerId,
        visible: bool,
    ) -> Result<CanvasUpdate, WebError> {
        self.edit_layers(|tree| {
            tree.set_visibility(LayerTreeNodeId::Raster(layer), visible)
                .map(|_| ())
        })
    }

    /// # Errors
    /// Rejects opacity outside 0..=1, invalid layer IDs, or an active stroke.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn set_layer_opacity(
        &mut self,
        layer: LayerId,
        opacity: f32,
    ) -> Result<CanvasUpdate, WebError> {
        if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
            return Err(WebError::InvalidLayer);
        }
        self.edit_layers(|tree| {
            tree.set_opacity(
                LayerTreeNodeId::Raster(layer),
                (opacity * f32::from(u16::MAX)).round() as u16,
            )
            .map(|_| ())
        })
    }

    /// # Errors
    /// Rejects invalid layer IDs or an active stroke.
    pub fn set_layer_locked(
        &mut self,
        layer: LayerId,
        locked: bool,
    ) -> Result<CanvasUpdate, WebError> {
        self.edit_layers(|tree| tree.set_locked(layer, locked))
    }

    /// # Errors
    /// Rejects invalid layer IDs or an active stroke.
    pub fn set_layer_alpha_locked(
        &mut self,
        layer: LayerId,
        locked: bool,
    ) -> Result<CanvasUpdate, WebError> {
        self.edit_layers(|tree| tree.set_alpha_locked(layer, locked))
    }

    /// # Errors
    /// Rejects invalid names/layer IDs or an active stroke.
    pub fn rename_layer(&mut self, layer: LayerId, name: &str) -> Result<CanvasUpdate, WebError> {
        self.edit_layers(|tree| {
            tree.rename(LayerTreeNodeId::Raster(layer), name)
                .map(|_| ())
        })
    }

    /// # Errors
    /// Rejects invalid layers, positions, or a live stroke.
    pub fn reorder_layer(
        &mut self,
        layer: LayerId,
        index: usize,
    ) -> Result<CanvasUpdate, WebError> {
        self.edit_layers(|tree| {
            tree.reorder(LayerTreeNodeId::Raster(layer), tree.root_id(), index)
                .map(|_| ())
        })
    }

    /// # Errors
    /// Rejects invalid layer IDs or an active stroke.
    pub fn set_layer_blend_mode(
        &mut self,
        layer: LayerId,
        mode: LayerBlendMode,
    ) -> Result<CanvasUpdate, WebError> {
        self.edit_layers(|tree| {
            tree.set_blend_mode(LayerTreeNodeId::Raster(layer), mode)
                .map(|_| ())
        })
    }

    /// # Errors
    /// Rejects locked/alpha-locked layers or a live stroke. Empty clears make no history.
    pub fn clear_active_layer(&mut self) -> Result<CanvasUpdate, WebError> {
        self.require_idle()?;
        let layer = self
            .layers()
            .raster(self.active_layer())
            .ok_or(WebError::InvalidLayer)?;
        if layer.locked || layer.alpha_locked {
            return Err(WebError::LayerUnavailable);
        }
        let mut artwork = self.artwork.clone();
        artwork.tiles = TileSnapshot::from_planes(
            artwork
                .tiles
                .iter()
                .filter(|(key, _)| key.layer != artwork.active)
                .map(|(key, tile)| (key, tile.clone())),
            artwork
                .tiles
                .coverage_iter()
                .filter(|(key, _)| artwork.layers.mask_ids().contains(&key.mask))
                .map(|(key, tile)| (key, tile.clone())),
        )
        .map_err(|_| WebError::InvalidPixels)?;
        Ok(self.commit_artwork(artwork))
    }

    /// # Errors
    /// Undo is unavailable while a stroke is live. Empty history is a no-op.
    pub fn undo(&mut self) -> Result<CanvasUpdate, WebError> {
        self.require_idle()?;
        self.selection = None;
        self.solo = None;
        let Some(previous) = self.undo.pop_back() else {
            return Ok(CanvasUpdate::default());
        };
        let update = difference(&self.artwork, &previous, true);
        self.redo
            .push(std::mem::replace(&mut self.artwork, previous));
        self.restore_history_frame();
        Ok(update)
    }

    /// # Errors
    /// Redo is unavailable while a stroke is live. Empty history is a no-op.
    pub fn redo(&mut self) -> Result<CanvasUpdate, WebError> {
        self.require_idle()?;
        self.selection = None;
        self.solo = None;
        let Some(next) = self.redo.pop() else {
            return Ok(CanvasUpdate::default());
        };
        let update = difference(&self.artwork, &next, true);
        self.undo
            .push_back(std::mem::replace(&mut self.artwork, next));
        self.restore_history_frame();
        Ok(update)
    }

    /// Changes the export page without deleting outside pixels.
    /// # Errors
    /// Rejects invalid/oversized canvas metadata or a live stroke.
    pub fn set_canvas(&mut self, canvas: CanvasSpec) -> Result<CanvasUpdate, WebError> {
        self.require_idle()?;
        validate_canvas(canvas)?;
        let mut artwork = self.artwork.clone();
        artwork.canvas = canvas;
        Ok(self.commit_artwork(artwork))
    }

    /// Flattens the finite page to straight sRGB8; outside pixels are not exported.
    /// # Errors
    /// Rejects an active stroke or invalid composite data.
    pub fn export_rgba8(&self) -> Result<Vec<u8>, WebError> {
        self.require_idle()?;
        let mut image =
            flatten_layer_tree_rgba8(self.snapshot(), self.render_layers(), self.canvas())
                .map_err(|_| WebError::InvalidPixels)?
                .pixels;
        for pixel in image.chunks_exact_mut(4) {
            let rgba = [pixel[0], pixel[1], pixel[2], pixel[3]];
            pixel.copy_from_slice(&linear_premultiplied_to_srgb8(rgba).unwrap_or([0; 4]));
        }
        Ok(image)
    }

    /// Creates a document from straight sRGB8. Linear RGBA8 quantization is intentional.
    /// # Errors
    /// Checks dimensions/byte count before allocating tiles. Does not mutate another document.
    pub fn import_rgba8(width: u32, height: u32, pixels: &[u8]) -> Result<Self, WebError> {
        let mut document = Self::new(CanvasSpec {
            width_px: width,
            height_px: height,
            pixels_per_inch: 96,
        })?;
        if pixels.len() != width as usize * height as usize * 4 {
            return Err(WebError::InvalidPixels);
        }
        let mut tiles = Vec::new();
        for ty in 0..height.div_ceil(TILE_EDGE) {
            for tx in 0..width.div_ceil(TILE_EDGE) {
                let mut tile = vec![0; TILE_BYTE_LEN];
                for y in 0..TILE_EDGE.min(height - ty * TILE_EDGE) {
                    for x in 0..TILE_EDGE.min(width - tx * TILE_EDGE) {
                        let input =
                            (((ty * TILE_EDGE + y) * width + tx * TILE_EDGE + x) * 4) as usize;
                        let output = ((y * TILE_EDGE + x) * 4) as usize;
                        tile[output..output + 4].copy_from_slice(&srgb8_to_linear_premultiplied([
                            pixels[input],
                            pixels[input + 1],
                            pixels[input + 2],
                            pixels[input + 3],
                        ]));
                    }
                }
                tiles.push((
                    TileKey {
                        layer: LayerId(1),
                        mip: 0,
                        x: i32::try_from(tx).map_err(|_| WebError::InvalidPixels)?,
                        y: i32::try_from(ty).map_err(|_| WebError::InvalidPixels)?,
                    },
                    tile,
                ));
            }
        }
        document.artwork.tiles =
            TileSnapshot::from_tiles(tiles).map_err(|_| WebError::InvalidPixels)?;
        Ok(document)
    }

    fn edit_layers(
        &mut self,
        edit: impl FnOnce(&mut LayerTree) -> Result<(), LayerTreeError>,
    ) -> Result<CanvasUpdate, WebError> {
        self.require_idle()?;
        let mut artwork = self.artwork.clone();
        let mut tree = self.edit_tree()?;
        edit(&mut tree)?;
        self.apply_edit_tree(&mut artwork, &tree)?;
        editing::validate_artwork(&artwork)?;
        Ok(self.commit_artwork(artwork))
    }

    fn require_idle(&self) -> Result<(), WebError> {
        if self.stroke.is_some()
            || self.transform_preview.is_some()
            || self.color_adjustment_preview.is_some()
        {
            Err(WebError::StrokeInProgress)
        } else {
            Ok(())
        }
    }

    fn commit_artwork(&mut self, next: Artwork) -> CanvasUpdate {
        let update = difference(&self.artwork, &next, true);
        if update.changed {
            self.revision = self.revision.saturating_add(1);
            self.redo.clear();
            self.undo
                .push_back(std::mem::replace(&mut self.artwork, next));
            self.trim_history();
            self.refresh_frame_projection();
        }
        update
    }

    fn trim_history(&mut self) {
        while self.undo.len() + self.redo.len() > MAX_HISTORY_ENTRIES
            || self.resident_bytes() > MAX_HISTORY_BYTES
        {
            if self.undo.pop_front().is_none() {
                if self.redo.is_empty() {
                    break;
                }
                self.redo.remove(0);
            }
        }
    }

    fn resident_bytes(&self) -> usize {
        let mut pixels = BTreeSet::new();
        let mut coverage = BTreeSet::new();
        let mut metadata = 0;
        for state in std::iter::once(&self.artwork)
            .chain(self.undo.iter())
            .chain(self.redo.iter())
            .chain(self.stroke.iter().map(|stroke| &stroke.before))
        {
            metadata += state.tiles.total_len() * 256 + editing::node_count(&state.layers) * 1024;
            metadata += state.timeline.as_ref().map_or(0, |timeline| {
                timeline.frames().len() * 64
                    + timeline.cels().len() * 64
                    + std::mem::size_of_val(timeline.exposures())
            });
            for (_, tile) in state.tiles.iter() {
                pixels.insert(tile.pixels().as_ptr() as usize);
            }
            for (_, tile) in state.tiles.coverage_iter() {
                coverage.insert(tile.hash());
            }
        }
        pixels.len() * TILE_BYTE_LEN
            + coverage.len() * nyatidraw_tiles::COVERAGE_TILE_BYTE_LEN
            + metadata
    }
}

fn validate_canvas(canvas: CanvasSpec) -> Result<(), WebError> {
    if canvas.validate().is_err()
        || canvas.width_px > MAX_CANVAS_EDGE
        || canvas.height_px > MAX_CANVAS_EDGE
        || canvas.pixels_per_inch > 9600
    {
        return Err(WebError::InvalidCanvas);
    }
    Ok(())
}

fn new_layer(id: LayerId, name: &str) -> LayerNode {
    LayerNode {
        mask: None,
        id,
        name: name.to_owned(),
        visible: true,
        locked: false,
        alpha_locked: false,
        clip_to_below: false,
        blend_mode: LayerBlendMode::Normal,
        reference: false,
        color_effect: None,
        opacity_u16: u16::MAX,
        content_root: ContentRootId(0),
    }
}

fn difference(before: &Artwork, after: &Artwork, committed: bool) -> CanvasUpdate {
    let layout_changed = before.layers != after.layers
        || before.canvas != after.canvas
        || before.timeline != after.timeline;
    let mut update = tile_difference(&before.tiles, &after.tiles, layout_changed);
    update.changed |= before.active != after.active;
    update.committed = committed && update.changed;
    update
}

fn tile_difference(
    before: &TileSnapshot,
    after: &TileSnapshot,
    layout_changed: bool,
) -> CanvasUpdate {
    if !layout_changed && before.root() == after.root() {
        return CanvasUpdate::default();
    }
    let dirty_tiles = changed_sorted_keys(
        before.iter().map(|(key, tile)| (key, tile.hash())),
        after.iter().map(|(key, tile)| (key, tile.hash())),
        layout_changed,
    );
    let dirty_masks = changed_sorted_keys(
        before.coverage_iter().map(|(key, tile)| (key, tile.hash())),
        after.coverage_iter().map(|(key, tile)| (key, tile.hash())),
        false,
    );
    let changed = !dirty_tiles.is_empty() || !dirty_masks.is_empty() || layout_changed;
    CanvasUpdate {
        dirty_tiles,
        dirty_masks,
        changed,
        committed: false,
        structure_changed: layout_changed,
    }
}

fn changed_sorted_keys<K: Copy + Ord, V: Eq>(
    before: impl Iterator<Item = (K, V)>,
    after: impl Iterator<Item = (K, V)>,
    include_unchanged: bool,
) -> Vec<K> {
    let mut after = after.peekable();
    let mut changed = Vec::new();
    for (key, value) in before {
        while let Some((next, _)) = after.next_if(|(next, _)| *next < key) {
            changed.push(next);
        }
        let matching = after.next_if(|(next, _)| *next == key);
        if include_unchanged || matching.is_none_or(|(_, new_value)| new_value != value) {
            changed.push(key);
        }
    }
    changed.extend(after.map(|(key, _)| key));
    changed
}
