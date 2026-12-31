use crate::{
    CommandId, DockLayoutError, DockPosition, DockTree, GroupId, HistoryNodeId, LayerId,
    LayerTreeNodeId, PanelKind, Revision,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandEnvelope {
    pub id: CommandId,
    /// Projection revision on which the user action was based.
    pub based_on: Revision,
    pub command: EditorCommand,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EditorCommand {
    Mask(crate::MaskCommand),
    Animation(crate::AnimationCommand),
    History(HistoryCommand),
    Edit(EditCommand),
    Project(ProjectCommand),
    Tool(ToolCommand),
    Layer(LayerCommand),
    Dock(DockCommand),
    Viewport(ViewportCommand),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditSource {
    ActiveLayer,
    ReferenceLayers,
    AllVisible,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SelectionMode {
    #[default]
    Replace,
    Add,
    Subtract,
}

/// Completed document-space gestures; raw pointer samples never enter this lane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EditCommand {
    CopySelection,
    CutSelection,
    /// Paste as a new raster above the active one, preserving source position.
    PasteSelection,
    /// Read one signed document pixel; never changes artwork or history.
    PickColor {
        point: [i32; 2],
        source: EditSource,
    },
    /// Temporary canvas picker: session Solo affects the sampled artwork,
    /// while checkerboard, page border and editor overlays never do.
    PickDisplayColor {
        point: [i32; 2],
        solo: Option<crate::LayerTreeNodeId>,
        input_sequence: (u64, u64),
    },
    /// Clears every pixel of the active raster, including off-page artwork.
    /// Keeps the layer and its properties; independent of selection.
    ClearActiveLayer,
    /// Change the output extent, preserving every signed artwork pixel.
    ResizePage {
        size: [u32; 2],
    },
    /// Rebase all artwork to the selection bounds' top-left and use its extent
    /// as the new output page. Pixels outside that rectangle are retained.
    CropPageToSelection,
    /// Cut the selection (or whole active raster when absent), then transform
    /// and composite it back. Successful completion clears the selection.
    Transform(RasterTransform),
    /// Move selected pixels, or all occupied pixels of the active raster.
    MoveArtwork {
        offset: [i32; 2],
    },
    /// Center selected pixels, or the active raster, on the output page.
    CenterArtwork {
        horizontal: bool,
        vertical: bool,
    },
    /// Provisional free transform; only explicit Commit creates history.
    FreeTransform(TransformCommand),
    ColorAdjustment(ColorAdjustmentCommand),
    SelectWand {
        seed: [i32; 2],
        tolerance: u8,
        source: EditSource,
    },
    CombineWand {
        seed: [i32; 2],
        tolerance: u8,
        source: EditSource,
        mode: SelectionMode,
    },
    /// Admission rejects payloads outside 3..=4096 vertices.
    SelectLasso {
        vertices: Vec<[i32; 2]>,
    },
    CombineLasso {
        vertices: Vec<[i32; 2]>,
        mode: SelectionMode,
    },
    /// Finite page plus active artwork and current selection bounds.
    SelectAll,
    InvertSelection,
    DeleteSelectedPixels,
    GrowSelection {
        radius: u8,
    },
    ShrinkSelection {
        radius: u8,
    },
    FeatherSelection {
        radius: u8,
    },
    SelectLayerAlpha,
    ClearSelection,
    /// Colors are premultiplied linear RGBA8, matching durable tile pixels.
    FillSelection {
        color: [u8; 4],
    },
    FloodFill {
        seed: [i32; 2],
        tolerance: u8,
        source: EditSource,
        color: [u8; 4],
    },
    /// Connected fill with boundary controls, clipped by any current selection.
    FloodFillAdvanced {
        seed: [i32; 2],
        tolerance: u8,
        source: EditSource,
        color: [u8; 4],
        settings: FillSettings,
    },
    /// Paint the explicit selection, or the finite output page when none exists.
    GradientSelection {
        start: [i32; 2],
        end: [i32; 2],
        start_color: [u8; 4],
        end_color: [u8; 4],
    },
}

/// Integer pixel-art transform: source flips, clockwise quarter-turns, nearest
/// pixel-center resize, then translation from the source bounds' top-left.
/// No page clipping is applied to the resulting signed artwork.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RasterTransform {
    pub offset: [i32; 2],
    pub quarter_turns: u8,
    pub flip_x: bool,
    pub flip_y: bool,
    /// Final dimensions after rotation. None preserves the rotated dimensions.
    pub size: Option<[u32; 2]>,
}

/// Document-space free transform about the selected bounds' center.
/// Flips precede scale and clockwise rotation, followed by translation.
/// Integer UI units keep command equality exact; sampling uses premultiplied
/// linear pixels. This is artwork editing, not a viewport transformation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AffineTransform {
    pub offset_milli: [i64; 2],
    pub scale_ppm: [u32; 2],
    pub rotation_millidegrees: i32,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Default for AffineTransform {
    fn default() -> Self {
        Self {
            offset_milli: [0, 0],
            scale_ppm: [1_000_000, 1_000_000],
            rotation_millidegrees: 0,
            flip_x: false,
            flip_y: false,
        }
    }
}

/// Interaction preference, not part of the artwork or a saved transform.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TransformScaleMode {
    #[default]
    Proportional,
    Free,
}

impl TransformScaleMode {
    #[must_use]
    pub const fn with_shift(self, shift: bool) -> Self {
        match (self, shift) {
            (mode, false) => mode,
            (Self::Proportional, true) => Self::Free,
            (Self::Free, true) => Self::Proportional,
        }
    }

    /// Changes one scale field, preserving the current proportions when linked.
    #[must_use]
    pub fn resize_axis(self, mut scale: [u32; 2], axis: usize, value: u32) -> Option<[u32; 2]> {
        let original = u64::from(*scale.get(axis)?);
        if value == 0 || original == 0 {
            return None;
        }
        if self == Self::Proportional {
            let other = 1 - axis;
            let product = u64::from(scale[other]) * u64::from(value);
            scale[other] = u32::try_from((product + original / 2) / original).ok()?;
            if scale[other] == 0 {
                return None;
            }
        }
        scale[axis] = value;
        Some(scale)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransformCommand {
    Begin,
    BeginGroup(GroupId),
    Paste,
    ImportRaster(RasterImport),
    Preview(AffineTransform),
    Commit { generation: u64 },
    Cancel,
}

/// Bounded canonical linear-premultiplied pixels; host epoch prevents an async
/// file picker from importing into a different document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RasterImport {
    pub project_epoch: u64,
    pub name: String,
    pub size: [u32; 2],
    pub pixels: std::sync::Arc<[u8]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransformProjection {
    pub generation: u64,
    pub transform: AffineTransform,
    pub origin: [i32; 2],
    pub size: [u32; 2],
    pub corners_milli: [[i64; 2]; 4],
    pub can_commit: bool,
}

/// A straight-sRGB correction, a linear-light blur or a standalone image filter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ColorAdjustment {
    pub hue_degrees: i16,
    pub saturation_percent: i16,
    pub value_percent: i16,
    pub brightness_percent: i16,
    pub contrast_percent: i16,
    /// Gaussian support in pixels (sigma = radius / 2). Use with neutral color values.
    pub blur_radius_px: u16,
    pub filter: crate::ImageFilter,
}

impl ColorAdjustment {
    pub const MAX_BLUR_RADIUS_PX: u16 = 32;

    #[must_use]
    pub fn is_identity(self) -> bool {
        self.filter.is_identity()
            && self
                == Self {
                    filter: self.filter,
                    ..Self::default()
                }
    }

    #[must_use]
    pub fn preserves_alpha(self) -> bool {
        self.blur_radius_px == 0
            && !matches!(
                self.filter,
                crate::ImageFilter::Mosaic { .. } | crate::ImageFilter::PixelOutline { .. }
            )
    }

    /// Extra reach across tiles. Mosaic can spread alpha within a tile but never crosses its edge.
    #[must_use]
    pub fn output_radius(self) -> u16 {
        match self.filter {
            crate::ImageFilter::PixelOutline { width, .. } => u16::from(width),
            _ => self.blur_radius_px,
        }
    }

    #[must_use]
    pub fn is_valid(self) -> bool {
        if self.filter != crate::ImageFilter::None {
            return self.filter.is_valid()
                && self
                    == Self {
                        filter: self.filter,
                        ..Self::default()
                    };
        }
        if self.blur_radius_px != 0 {
            return self.blur_radius_px <= Self::MAX_BLUR_RADIUS_PX
                && self
                    == Self {
                        blur_radius_px: self.blur_radius_px,
                        ..Self::default()
                    };
        }
        (-180..=180).contains(&self.hue_degrees)
            && [
                self.saturation_percent,
                self.value_percent,
                self.brightness_percent,
                self.contrast_percent,
            ]
            .into_iter()
            .all(|v| (-100..=100).contains(&v))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ColorAdjustmentCommand {
    Begin,
    /// Pin the named image layer without changing the current editing target.
    BeginLayer(LayerId),
    Preview(ColorAdjustment),
    Commit {
        generation: u64,
    },
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ColorAdjustmentProjection {
    pub target: LayerId,
    pub generation: u64,
    pub adjustment: ColorAdjustment,
    pub can_commit: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EditProjection {
    pub busy: bool,
    /// Writer-owned cancellation availability, including a transform starting
    /// or previewing asynchronously. Committing artwork is not cancellable.
    pub can_cancel: bool,
    pub has_selection: bool,
    pub selected_pixels: u64,
    pub error: Option<String>,
    pub transform: Option<TransformProjection>,
    pub color_adjustment: Option<ColorAdjustmentProjection>,
}

impl EditProjection {
    #[must_use]
    pub fn has_preview(&self) -> bool {
        self.transform.is_some() || self.color_adjustment.is_some()
    }

    #[must_use]
    pub fn commit_preview(&self) -> Option<EditCommand> {
        if let Some(t) = &self.transform {
            t.can_commit
                .then_some(EditCommand::FreeTransform(TransformCommand::Commit {
                    generation: t.generation,
                }))
        } else {
            let a = self.color_adjustment.as_ref()?;
            a.can_commit.then_some(EditCommand::ColorAdjustment(
                ColorAdjustmentCommand::Commit {
                    generation: a.generation,
                },
            ))
        }
    }

    #[must_use]
    pub fn cancel_preview(&self) -> Option<EditCommand> {
        if !self.can_cancel {
            return None;
        }
        if self.transform.is_some() {
            Some(EditCommand::FreeTransform(TransformCommand::Cancel))
        } else {
            self.color_adjustment
                .as_ref()
                .map(|_| EditCommand::ColorAdjustment(ColorAdjustmentCommand::Cancel))
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DrawingTool {
    /// Viewport navigation only; never moves artwork.
    Move,
    MoveArtwork,
    MoveSelection,
    Pencil,
    Pen,
    Brush,
    Eraser,
    Wand,
    Lasso,
    RectangleSelection,
    Eyedropper,
    Fill,
    Gradient,
}

impl DrawingTool {
    #[must_use]
    pub const fn max_size_tenths(self) -> u16 {
        match self {
            Self::Pen | Self::Brush | Self::Eraser => 20_000,
            _ => 2_000,
        }
    }

    #[must_use]
    pub fn adjust_size_steps(self, mut size: u16, steps: i8) -> u16 {
        for _ in 0..steps.unsigned_abs() {
            size = if steps > 0 {
                size.saturating_add((size / 10).max(1))
                    .min(self.max_size_tenths())
            } else {
                size.saturating_sub((size / 11).max(1)).max(1)
            };
        }
        size
    }

    #[must_use]
    pub const fn is_edit(self) -> bool {
        matches!(
            self,
            Self::Wand
                | Self::Lasso
                | Self::RectangleSelection
                | Self::MoveSelection
                | Self::MoveArtwork
                | Self::Eyedropper
                | Self::Fill
                | Self::Gradient
        )
    }
}

/// Built-in dry-pencil templates. Session selection is separate from the
/// immutable engine-versioned preset captured by each artwork stroke.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PencilTemplate {
    #[default]
    Mechanical2H,
    Graphite2B,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FillSettings {
    pub gap_close_px: u8,
    pub expand_px: u8,
    pub antialias: bool,
}

impl Default for FillSettings {
    fn default() -> Self {
        Self {
            gap_close_px: 0,
            expand_px: 1,
            antialias: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GradientMode {
    #[default]
    ForegroundToTransparent,
    ForegroundToBackground,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EditSettings {
    pub source: EditSource,
    pub tolerance: u8,
    pub fill_source: EditSource,
    pub fill_tolerance: u8,
    pub selection_mode: SelectionMode,
    pub gradient_mode: GradientMode,
    pub fill: FillSettings,
}

impl Default for EditSettings {
    fn default() -> Self {
        Self {
            source: EditSource::ActiveLayer,
            tolerance: 0,
            fill_source: EditSource::AllVisible,
            fill_tolerance: 16,
            selection_mode: SelectionMode::Replace,
            gradient_mode: GradientMode::default(),
            fill: FillSettings::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrushMode {
    Soft,
    Coloring,
    Smudge,
    Blur,
}

impl BrushMode {
    #[must_use]
    pub const fn tag(self) -> u8 {
        match self {
            Self::Soft => 0,
            Self::Coloring => 1,
            Self::Smudge => 2,
            Self::Blur => 3,
        }
    }

    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Soft),
            1 => Some(Self::Coloring),
            2 => Some(Self::Smudge),
            3 => Some(Self::Blur),
            _ => None,
        }
    }

    #[must_use]
    pub const fn is_wet(self) -> bool {
        matches!(self, Self::Smudge | Self::Blur)
    }

    #[must_use]
    pub const fn is_valid_for(self, tool: DrawingTool) -> bool {
        matches!(tool, DrawingTool::Brush) || matches!(self, Self::Soft)
    }

    #[must_use]
    pub const fn supports_blend(self, tool: DrawingTool) -> bool {
        !self.is_wet()
            && matches!(
                tool,
                DrawingTool::Pencil | DrawingTool::Pen | DrawingTool::Brush
            )
    }

    #[must_use]
    pub fn effect(
        self,
        tool: DrawingTool,
        blend: LayerBlendMode,
        pickup: u8,
        color: [u8; 4],
    ) -> Option<crate::BrushEffect> {
        use crate::BrushEffect;
        match (tool, self) {
            (DrawingTool::Brush, Self::Smudge) => Some(BrushEffect::Smudge),
            (DrawingTool::Brush, Self::Blur) => Some(BrushEffect::Blur),
            _ if self.supports_blend(tool) && (blend != LayerBlendMode::Normal || pickup > 0) => {
                Some(BrushEffect::Blend(blend, color))
            }
            _ => None,
        }
    }

    /// Recover the radius actually drawn by the old tip mappings, once on import.
    #[must_use]
    pub fn previous_hardness(
        self,
        tool: DrawingTool,
        size_px: f32,
        stored: f32,
        legacy_tip: bool,
        material: crate::BrushMaterial,
    ) -> f32 {
        match (tool, self) {
            (DrawingTool::Brush, Self::Smudge | Self::Blur) => stored * 0.70,
            (DrawingTool::Brush, Self::Coloring) => {
                if legacy_tip {
                    1.0
                } else {
                    0.86
                }
            }
            (DrawingTool::Brush, Self::Soft) if !legacy_tip => 0.34 + 0.58 * stored,
            (DrawingTool::Pen, _) if !legacy_tip && material == crate::BrushMaterial::PLAIN => {
                stored.max(1.0 - 2.4 / size_px)
            }
            _ => stored,
        }
    }
}

/// Fixed-point controls shared by the active brush and named presets.
/// Ratios use the full `u16` range; no raw input or renderer state crosses UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrushSettings {
    pub material: crate::BrushMaterial,
    /// Applies to Brush; wet modes identify the independent Smudge tool in the UI.
    pub mode: BrushMode,
    pub blend_mode: LayerBlendMode,
    /// Old tool state and named presets retain their original tip and pressure response.
    pub legacy_tip: bool,
    pub size_pressure: bool,
    pub opacity_pressure: bool,
    pub size_minimum_u16: u16,
    pub opacity_minimum_u16: u16,
    pub hardness_u16: u16,
    /// Zero is exact bypass. One curves through samples without delaying the tip.
    pub smoothing: u8,
}

impl BrushSettings {
    pub const DEFAULT_SMOOTHING: u8 = 1;
    pub const SOFT_ERASER_HARDNESS_U16: u16 = 16_384;

    #[must_use]
    pub fn valid_for(self, tool: DrawingTool) -> bool {
        self.smoothing <= 100
            && self.mode.is_valid_for(tool)
            && self.material.valid_for(tool, self.mode)
            && (self.blend_mode == LayerBlendMode::Normal || self.mode.supports_blend(tool))
    }

    #[must_use]
    pub fn flags(self) -> u8 {
        u8::from(self.size_pressure)
            | (u8::from(self.opacity_pressure) << 1)
            | (self.mode.tag() << 2)
            | (u8::from(self.legacy_tip) << 4)
            | (self.blend_mode.tag() << 5)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn migrate_hardness(&mut self, tool: DrawingTool, size_tenths: u16) {
        let max = f32::from(u16::MAX);
        let actual = self.mode.previous_hardness(
            tool,
            f32::from(size_tenths) / 10.0,
            f32::from(self.hardness_u16) / max,
            self.legacy_tip,
            self.material,
        );
        self.hardness_u16 = (actual * max).round() as u16;
    }

    #[must_use]
    pub const fn for_smudge() -> Self {
        Self {
            mode: BrushMode::Smudge,
            hardness_u16: 5_505,
            ..Self::for_tool(DrawingTool::Brush)
        }
    }

    #[must_use]
    pub const fn for_tool(tool: DrawingTool) -> Self {
        if matches!(tool, DrawingTool::Pencil) {
            return Self::for_pencil_template(PencilTemplate::Mechanical2H);
        }
        Self {
            mode: if matches!(tool, DrawingTool::Brush) {
                BrushMode::Coloring
            } else {
                BrushMode::Soft
            },
            legacy_tip: false,
            blend_mode: LayerBlendMode::Normal,
            material: crate::BrushMaterial::PLAIN,
            size_pressure: true,
            opacity_pressure: matches!(tool, DrawingTool::Pen | DrawingTool::Brush),
            size_minimum_u16: 0,
            opacity_minimum_u16: 0,
            hardness_u16: match tool {
                DrawingTool::Brush => 56_360,
                DrawingTool::Pen => 60_292,
                _ => u16::MAX,
            },
            smoothing: Self::DEFAULT_SMOOTHING,
        }
    }

    #[must_use]
    pub const fn for_pencil_template(_template: PencilTemplate) -> Self {
        Self {
            mode: BrushMode::Soft,
            legacy_tip: false,
            blend_mode: LayerBlendMode::Normal,
            material: crate::BrushMaterial::PLAIN,
            size_pressure: true,
            opacity_pressure: true,
            size_minimum_u16: 0,
            opacity_minimum_u16: 0,
            hardness_u16: u16::MAX,
            smoothing: Self::DEFAULT_SMOOTHING,
        }
    }
}

impl Default for BrushSettings {
    fn default() -> Self {
        Self::for_tool(DrawingTool::Brush)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolCommand {
    SaveBrushPreset(crate::BrushPresetName),
    ApplyBrushPreset(crate::BrushPresetValues),
    UpdateBrushPreset(u8),
    RenameBrushPreset(u8, crate::BrushPresetName),
    DeleteBrushPreset(u8),
    /// Cancels a transform draft (including its pending start), otherwise an
    /// active native gesture, otherwise clears the completed selection. Each
    /// command consumes one stage and never deletes selected artwork.
    CancelGesture,
    Select(DrawingTool),
    /// Selects the remembered wet brush independently of the dry Brush tool.
    SelectSmudge,
    SelectPencilTemplate(PencilTemplate),
    SetBrushBlendMode(LayerBlendMode),
    Cycle {
        group: crate::ToolGroup,
        reverse: bool,
    },
    SetSizeTenths(u16),
    /// Applies relative steps to the writer-owned size, avoiding stale UI values.
    AdjustSizeSteps {
        tool: DrawingTool,
        steps: i8,
    },
    SetOpacityU16(u16),
    SetSizePressure(bool),
    SetOpacityPressure(bool),
    SetSizeMinimumU16(u16),
    SetOpacityMinimumU16(u16),
    SetHardnessU16(u16),
    SetSmoothing(u8),
    SetColor([u8; 4]),
    SetBackgroundColor([u8; 4]),
    SwapColors,
    SetEditSource(EditSource),
    SetEditTolerance(u8),
    SetFillSource(EditSource),
    SetFillTolerance(u8),
    SetFillSettings(FillSettings),
    SetFillGapClose(u8),
    SetFillExpansion(u8),
    SetFillAntialias(bool),
    SetSelectionMode(SelectionMode),
    SetGradientMode(GradientMode),
}

/// Discrete viewport operations keep the cross-thread protocol deterministic
/// and `Eq` while the renderer remains the authority for the resulting affine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewportCommand {
    /// Fit the page, resetting rotation and view mirroring.
    FitDocument,
    /// One document pixel per physical pixel; reset rotation and view mirroring.
    ActualPixels,
    PanBy {
        logical_x: i32,
        logical_y: i32,
    },
    /// Centers one finite-page coordinate while preserving zoom and orientation.
    /// Coordinates are ten-thousandths of the output page extent.
    CenterPageAt {
        page_x_10k: i32,
        page_y_10k: i32,
    },
    /// Viewport-center-anchored 1.25x zoom increments; negative values zoom out.
    ZoomSteps(i8),
    /// Pointer-centered zoom in logical child-window coordinates.
    ZoomAt {
        steps: i8,
        logical_x: i32,
        logical_y: i32,
    },
    /// Pointer-centered multiplicative zoom in logical child-window coordinates.
    /// A factor of `1_000_000` leaves zoom unchanged.
    ZoomByAt {
        factor_ppm: u32,
        logical_x: i32,
        logical_y: i32,
    },
    /// Center-anchored 45 degree clockwise increments; negative values rotate left.
    RotateQuarterSteps(i8),
    /// Absolute clockwise view angle, preserving the viewport-center document anchor.
    SetRotationMillidegrees(i32),
    /// Reflect document X in the view around the current viewport center.
    ToggleMirrorHorizontal,
    /// Reset only rotation, preserving the center document anchor, zoom and mirror.
    ResetRotation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryCommand {
    Undo,
    Redo,
    RedoTo(HistoryNodeId),
    /// Pages direct redo children without changing the durable cursor.
    ShowRedoBranches {
        after: Option<HistoryNodeId>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectCommand {
    ExportSpriteSheet {
        directory: std::path::PathBuf,
        columns: Option<u32>,
        project_epoch: u64,
    },
    Save,
    CopyPng,
    /// Explicit export copy; canvas metadata and project history stay unchanged.
    ExportScaledPng {
        path: std::path::PathBuf,
        size: [u32; 2],
        project_epoch: u64,
    },
}

/// Raster/group composition over a premultiplied linear-light backdrop.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LayerBlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Add,
    Overlay,
}

impl LayerBlendMode {
    #[must_use]
    pub const fn tag(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Multiply => 1,
            Self::Screen => 2,
            Self::Add => 3,
            Self::Overlay => 4,
        }
    }

    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Normal),
            1 => Some(Self::Multiply),
            2 => Some(Self::Screen),
            3 => Some(Self::Add),
            4 => Some(Self::Overlay),
            _ => None,
        }
    }
}

/// Maps straight sRGB luminance between two display colors, preserving alpha.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerColorEffect {
    pub enabled: bool,
    pub dark_rgb: [u8; 3],
    pub light_rgb: [u8; 3],
}

impl Default for LayerColorEffect {
    fn default() -> Self {
        Self {
            enabled: true,
            dark_rgb: [96, 144, 224],
            light_rgb: [255; 3],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayerCommand {
    SetColorEffect {
        layer: LayerId,
        effect: Option<LayerColorEffect>,
    },
    SetAlphaLocked {
        layer: LayerId,
        alpha_locked: bool,
    },
    SetClipToBelow {
        node: LayerTreeNodeId,
        clip_to_below: bool,
    },
    SetBlendMode {
        node: LayerTreeNodeId,
        blend_mode: LayerBlendMode,
    },
    SetActive(LayerId),
    SetReference {
        layer: LayerId,
        reference: bool,
    },
    /// Inserts one empty raster immediately above the active raster.
    AddRaster,
    DuplicateRaster(LayerId),
    DuplicateGroup(GroupId),
    SetLocked {
        layer: LayerId,
        locked: bool,
    },
    /// Inserts one empty group immediately above the active raster.
    AddGroup,
    Delete(LayerTreeNodeId),
    Rename {
        node: LayerTreeNodeId,
        name: String,
    },
    /// Session-only isolation. This never changes durable visibility/export.
    ToggleSolo(LayerTreeNodeId),
    /// Materializes the reserved transparent background raster as opaque white.
    /// This is an artwork operation, not a viewport appearance preference.
    AddWhiteBackground,
    SetVisibility {
        node: LayerTreeNodeId,
        visible: bool,
    },
    SetOpacity {
        node: LayerTreeNodeId,
        opacity_u16: u16,
    },
    Reorder {
        node: LayerTreeNodeId,
        new_parent: GroupId,
        index: usize,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DockCommand {
    Replace(DockTree),
    ActivatePanel(PanelKind),
    MovePanel {
        panel: PanelKind,
        target: PanelKind,
        position: DockPosition,
    },
    MoveToolbarToTop {
        panel: PanelKind,
        before: Option<PanelKind>,
    },
    ResetToSafeDefault,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventEnvelope {
    pub sequence: u64,
    pub event: EditorEvent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EditorEvent {
    CommandAccepted {
        command: CommandId,
        revision: Revision,
    },
    ProjectionChanged {
        revision: Revision,
    },
    CommandRejected {
        command: CommandId,
        reason: CommandRejectReason,
    },
    LayoutRecovered {
        revision: Revision,
        reason: DockLayoutError,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandRejectReason {
    StaleProjection {
        based_on: Revision,
        current: Revision,
    },
    UnknownLayer,
    LayerLocked,
    InvalidLayerMove,
    InvalidLayout,
    InvalidViewport,
    CommandQueueBusy,
    WorkspaceFailed,
    UnsupportedCommand,
    RevisionExhausted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceProjection {
    Empty,
    Loading,
    Ready,
    Error { summary: String },
    Recovery { summary: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayerProjectionKind {
    Raster,
    Group,
}

#[derive(Clone, Debug, Eq, PartialEq)]
// Orthogonal user layer toggles, not states of one state machine.
#[allow(clippy::struct_excessive_bools)]
pub struct LayerProjection {
    pub mask: Option<crate::LayerMaskProjection>,
    pub color_effect: Option<LayerColorEffect>,
    pub alpha_locked: bool,
    pub clip_to_below: bool,
    pub blend_mode: LayerBlendMode,
    pub id: LayerTreeNodeId,
    pub parent: GroupId,
    /// Bottom-to-top sibling index before a proposed move.
    pub index: usize,
    pub depth: u16,
    pub kind: LayerProjectionKind,
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub reference: bool,
    pub opacity_u16: u16,
}

/// Maximum number of branch-ancestry rows sent to the editor chrome.
///
/// The writer already owns the reconstructed in-memory history session, so a
/// projection walks at most this many parent links and never asks the UI to
/// enumerate project storage.
pub const HISTORY_PROJECTION_MAX_ENTRIES: usize = 128;

/// The semantic operation represented by a history row.
///
/// Labels carry no artwork or content roots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryOperationLabel {
    Initial,
    Stroke,
    Structural,
}

/// One bounded, non-interactive row in the history-panel projection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryEntryProjection {
    pub operation: HistoryOperationLabel,
    pub origin: crate::HistoryOrigin,
}

/// A direct child of the current cursor, eligible for explicit redo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryBranchProjection {
    pub node: HistoryNodeId,
    pub operation: HistoryOperationLabel,
    pub origin: crate::HistoryOrigin,
    pub timestamp_ns: u64,
}

/// Current-cursor ancestry supplied by the project writer.
///
/// Entries are newest first, including the initial state when the bounded
/// window reaches it. `current` always identifies the current cursor row;
/// `has_older_entries` means the retained ancestry continues before the last
/// projected operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryProjection {
    pub entries: Vec<HistoryEntryProjection>,
    pub current: usize,
    pub has_older_entries: bool,
    pub redo_branches: Vec<HistoryBranchProjection>,
    pub redo_page_after: Option<HistoryNodeId>,
    pub has_more_redo_branches: bool,
}

impl HistoryProjection {
    #[must_use]
    pub fn initial() -> Self {
        Self {
            entries: vec![HistoryEntryProjection {
                operation: HistoryOperationLabel::Initial,
                origin: crate::HistoryOrigin::Editor,
            }],
            current: 0,
            has_older_entries: false,
            redo_branches: Vec::new(),
            redo_page_after: None,
            has_more_redo_branches: false,
        }
    }
}

/// Small immutable state published to the UI at semantic revision boundaries.
///
/// Pixel data, GPU handles, and native/raw input samples are intentionally not
/// representable in this protocol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UiProjection {
    pub raster_target: Option<crate::RasterEditTarget>,
    pub revision: Revision,
    pub canvas: crate::CanvasSpec,
    pub animation: crate::AnimationProjection,
    pub document_title: String,
    pub dirty: bool,
    pub workspace: WorkspaceProjection,
    pub active_layer: Option<LayerId>,
    pub solo_node: Option<LayerTreeNodeId>,
    pub layers: Vec<LayerProjection>,
    pub history: HistoryProjection,
    pub edit: EditProjection,
    pub dock: DockTree,
    pub viewport: ViewportProjection,
    pub drawing_tool: DrawingTool,
    pub pencil_template: PencilTemplate,
    pub brush_size_tenths: u16,
    /// Sizes used at accepted drawing Begin, newest first, at most four unique
    /// tenths of a pixel. Session-only; selection and Undo/Redo do not update it.
    pub recent_brush_sizes: Vec<u16>,
    pub brush_opacity_u16: u16,
    pub brush_settings: BrushSettings,
    pub brush_presets: Vec<crate::NamedBrushPreset>,
    pub brush_presets_writable: bool,
    /// Straight sRGB8 UI color; alpha is linear. Convert before artwork commands.
    pub brush_color: [u8; 4],
    pub background_color: [u8; 4],
    /// Accepted painting Begin colors, newest first, at most ten unique sRGB8
    /// colors. Selection, eyedropper, eraser and Undo/Redo do not update this.
    pub recent_colors: Vec<[u8; 4]>,
    pub edit_settings: EditSettings,
}

/// Fixed-point mirror of the renderer-owned viewport for UI display and
/// command feedback. It never participates in raw pointer coordinate mapping.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ViewportProjection {
    pub pan_x_milli: i64,
    pub pan_y_milli: i64,
    pub zoom_ppm: u32,
    pub rotation_millidegrees: i32,
    pub mirrored_horizontal: bool,
}

impl UiProjection {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            raster_target: None,
            revision: Revision::default(),
            canvas: crate::CanvasSpec::DEFAULT,
            animation: crate::AnimationProjection::default(),
            document_title: String::new(),
            dirty: false,
            workspace: WorkspaceProjection::Empty,
            active_layer: None,
            solo_node: None,
            layers: Vec::new(),
            history: HistoryProjection::initial(),
            edit: EditProjection::default(),
            dock: DockTree::safe_default(),
            viewport: ViewportProjection {
                zoom_ppm: 1_000_000,
                ..ViewportProjection::default()
            },
            drawing_tool: DrawingTool::Pen,
            pencil_template: PencilTemplate::Mechanical2H,
            brush_size_tenths: 100,
            recent_brush_sizes: Vec::new(),
            brush_opacity_u16: u16::MAX,
            brush_settings: BrushSettings::for_tool(DrawingTool::Pen),
            brush_presets: Vec::new(),
            brush_presets_writable: true,
            brush_color: [0, 0, 0, 255],
            background_color: [255; 4],
            recent_colors: Vec::new(),
            edit_settings: EditSettings::default(),
        }
    }

    /// Advances the semantic UI revision without modifying any input queue.
    ///
    /// # Errors
    ///
    /// Returns `RevisionExhausted` instead of wrapping the observable version.
    pub fn advance_revision(&mut self) -> Result<Revision, CommandRejectReason> {
        self.revision = self
            .revision
            .checked_next()
            .ok_or(CommandRejectReason::RevisionExhausted)?;
        Ok(self.revision)
    }
}

impl Default for UiProjection {
    fn default() -> Self {
        Self::empty()
    }
}
