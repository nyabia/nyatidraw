use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU64,
    sync::Arc,
};

use nyatidraw_api::{
    CompositeInvalidation, CompositeTileKey, GroupId, LayerBlendMode, LayerColorEffect, LayerId,
    LayerTreeNodeId, TileCoordinate,
};
use nyatidraw_brush::BrushDab;
use nyatidraw_document::{
    CompositionScope, GroupNode, LayerTree, LayerTreeError, LayerTreeNode, composition_scope_nodes,
    layer_stacks,
};
use nyatidraw_input::{Point, ViewportTransform, ViewportValidationError};
use nyatidraw_tiles::{CompositeCache, TILE_BYTE_LEN, TILE_EDGE, TileKey, TileObject};
#[path = "compositor_adjustment.rs"]
mod adjustment;
#[path = "compositor_affine.rs"]
mod affine;
#[path = "move_preview.rs"]
mod movement;
#[path = "panel_images.rs"]
mod panel_images;
#[path = "samples.rs"]
mod samples;
pub use samples::BrushSamplePainter;
#[path = "effects.rs"]
mod effects;
#[path = "compositor_ink.rs"]
mod ink;
pub use effects::BrushEffect;

#[path = "compositor_masks.rs"]
mod masks;
#[path = "compositor_tail.rs"]
mod tail;
#[path = "workspace_projection.rs"]
mod workspace;
use workspace::Scissor;

pub use ink::{GpuInkReadback, GpuInkReadbackError};
#[cfg(not(target_arch = "wasm32"))]
pub use ink::{PendingInkReadback, TileRenderer};

use crate::presentation::{self, AreaReducer};
use crate::{
    GpuRoundDabPainter, GpuWorkingTile, PaintSubmission, RGBA8_BYTES_PER_PIXEL,
    WORKING_TEXTURE_FORMAT,
};

const INITIAL_COMPOSITE_CHILD_CAPACITY: usize = 32;
const STACK_SOURCE_ATOP: u32 = 16;
const STACK_COPY: u32 = 256;
const UNIFORM_VALUE_BYTES: usize = 32;
const WORKSPACE_TILE_UNIFORM_BYTES: usize = 64;
const VIEWPORT_UNIFORM_BYTES: u64 = 80;
const MAX_SPARSE_ATLAS_BANKS: u32 = 16;
const SPARSE_ATLAS_BANK_LAYERS: u32 = 128;
const COMPOSITE_SCRATCH_BYTES: u64 = TILE_BYTE_LEN as u64 * 4;
const COMPOSITE_FIXED_BYTES: u64 = COMPOSITE_SCRATCH_BYTES
    + (nyatidraw_tiles::color::LAYER_COLOR_TRANSFER_ENTRIES * size_of::<u32>()) as u64;
/// Explicit cap for the temporary full-document Sprint 3 texture strategy.
pub const MAX_PERSISTENT_SCENE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PRESENTATION_MIP_BYTES: u64 = 256 * 1024 * 1024;

fn storage_buffer_limit(device: &wgpu::Device) -> u64 {
    let limits = device.limits();
    limits
        .max_buffer_size
        .min(limits.max_storage_buffer_binding_size)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayerUploadError {
    UnknownLayer(LayerId),
    LiveStrokeActive(LiveStrokeToken),
    UnsupportedMip(u8),
    InvalidByteLength { expected: usize, actual: usize },
    SparseAtlasExhausted,
    LayerTree(LayerTreeError),
}

/// Opaque identity of one renderer-owned live stroke.
///
/// The ordinal rejects late results from cancelled or replaced strokes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveStrokeToken {
    ordinal: u64,
    layer: LayerId,
}

impl LiveStrokeToken {
    #[must_use]
    pub const fn ordinal(self) -> u64 {
        self.ordinal
    }

    #[must_use]
    pub const fn layer(self) -> LayerId {
        self.layer
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveStrokeDisposition {
    Commit,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveStrokeOutcome {
    pub token: LiveStrokeToken,
    pub disposition: LiveStrokeDisposition,
    /// Exact base-mip tiles touched by accepted dabs, in stable key order.
    pub dirty_tiles: Vec<TileKey>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveStrokeReplacement {
    pub cancelled: Option<LiveStrokeOutcome>,
    pub active: LiveStrokeToken,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveStrokeError {
    UnknownLayer(LayerId),
    AlreadyActive(LiveStrokeToken),
    NoActiveStroke,
    UnsettledTail,
    StaleToken {
        expected: LiveStrokeToken,
        actual: LiveStrokeToken,
    },
    OrdinalExhausted,
    EffectLimit,
    SparseAtlasExhausted,
    LayerTree(LayerTreeError),
}

struct ActiveLiveStroke {
    tail: tail::StrokeTail,
    effect: Option<effects::Stroke>,
    mask: Option<masks::LiveMask>,
    token: LiveStrokeToken,
    dirty_tiles: std::collections::BTreeSet<TileKey>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CompositeRenderError {
    InvalidDocumentSize,
    LiveStrokeActive,
    AllocationBudgetExceeded {
        required_bytes: u64,
        max_bytes: u64,
        surfaces: usize,
    },
    InvalidViewport(ViewportValidationError),
    ViewportSizeMismatch,
    UnknownGroup(GroupId),
    MissingRaster(LayerId),
    TooManyChildren,
    SparseAtlasExhausted,
    LayerTree(LayerTreeError),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CompositeRenderStats {
    pub group_tiles_rebuilt: u64,
    pub display_passes: u64,
    pub cache_entries: usize,
}

struct CompositeSurface {
    tile: GpuWorkingTile,
    source_bind_group: wgpu::BindGroup,
    presentation_bind_group: wgpu::BindGroup,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SparseSurfaceKey {
    Raster(TileKey),
    Group(CompositeTileKey),
    LiveBackup(TileKey),
}

struct SparseAtlasSurface {
    key: SparseSurfaceKey,
    tile: GpuWorkingTile,
    source_bind_group: wgpu::BindGroup,
    presentation_bind_group: wgpu::BindGroup,
    last_used: u64,
}

struct SparseAtlas {
    banks: Vec<Option<wgpu::Texture>>,
    layers_per_bank: u32,
    slot_count: u32,
    slots: Vec<Option<SparseAtlasSurface>>,
    key_to_slot: BTreeMap<SparseSurfaceKey, u32>,
    clock: u64,
}

impl SparseAtlas {
    fn new(device: &wgpu::Device, slot_count: u32) -> Self {
        let layers_per_bank = sparse_bank_layers(device);
        Self {
            banks: vec![None; slot_count.div_ceil(layers_per_bank) as usize],
            layers_per_bank,
            slot_count,
            slots: (0..slot_count).map(|_| None).collect(),
            key_to_slot: BTreeMap::new(),
            clock: 1,
        }
    }

    fn create_bank(device: &wgpu::Device, slot_count: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("nayati-signed-workspace-atlas"),
            size: wgpu::Extent3d {
                width: TILE_EDGE,
                height: TILE_EDGE,
                depth_or_array_layers: slot_count,
            },
            mip_level_count: presentation::SPARSE_MIP_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: WORKING_TEXTURE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    fn slot(&self, key: SparseSurfaceKey) -> Option<u32> {
        self.key_to_slot.get(&key).copied()
    }

    fn surface(&self, key: SparseSurfaceKey) -> Option<&SparseAtlasSurface> {
        let slot = usize::try_from(self.slot(key)?).ok()?;
        self.slots.get(slot)?.as_ref()
    }

    fn surface_mut(&mut self, key: SparseSurfaceKey) -> Option<&mut SparseAtlasSurface> {
        let slot = usize::try_from(self.slot(key)?).ok()?;
        self.clock = self.clock.saturating_add(1);
        let surface = self.slots.get_mut(slot)?.as_mut()?;
        surface.last_used = self.clock;
        Some(surface)
    }

    fn allocate(
        &mut self,
        device: &wgpu::Device,
        source_layout: &wgpu::BindGroupLayout,
        key: SparseSurfaceKey,
        protected: &BTreeSet<SparseSurfaceKey>,
    ) -> Result<(u32, Option<SparseSurfaceKey>), ()> {
        if let Some(slot) = self.slot(key) {
            let _ = self.surface_mut(key);
            return Ok((slot, None));
        }
        let free = self.slots.iter().position(Option::is_none);
        let candidate = free.or_else(|| {
            self.slots
                .iter()
                .enumerate()
                .filter_map(|(slot, surface)| {
                    let surface = surface.as_ref()?;
                    (!protected.contains(&surface.key)).then_some((slot, surface.last_used))
                })
                .min_by_key(|(_, last_used)| *last_used)
                .map(|(slot, _)| slot)
        });
        let slot = candidate.ok_or(())?;
        let evicted = self.slots[slot].take().map(|surface| {
            self.key_to_slot.remove(&surface.key);
            surface.key
        });
        let index = u32::try_from(slot).map_err(|_| ())?;
        let bank = index / self.layers_per_bank;
        let array_layer = index % self.layers_per_bank;
        let layers = (self.slot_count - bank * self.layers_per_bank).min(self.layers_per_bank);
        let texture =
            self.banks[bank as usize].get_or_insert_with(|| Self::create_bank(device, layers));
        let tile =
            GpuWorkingTile::from_array_layer(texture.clone(), array_layer, TILE_EDGE, TILE_EDGE);
        let source_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nayati-sparse-atlas-source"),
            layout: source_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&tile.view),
            }],
        });
        self.clock = self.clock.saturating_add(1);
        self.slots[slot] = Some(SparseAtlasSurface {
            key,
            presentation_bind_group: presentation::source_binding(
                device,
                source_layout,
                texture,
                array_layer,
            ),
            tile,
            source_bind_group,
            last_used: self.clock,
        });
        self.key_to_slot.insert(key, index);
        Ok((index, evicted))
    }
}

static EMPTY_TILE: [u8; TILE_BYTE_LEN] = [0; TILE_BYTE_LEN];

fn nonempty_bytes(pixels: &[u8]) -> Option<Arc<[u8]>> {
    pixels.iter().any(|&v| v != 0).then(|| pixels.into())
}

impl CompositeSurface {
    fn new(
        tile: GpuWorkingTile,
        device: &wgpu::Device,
        source_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let source_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nayati-composite-source"),
            layout: source_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&tile.view),
            }],
        });
        Self {
            presentation_bind_group: presentation::source_binding(
                device,
                source_layout,
                &tile.texture,
                tile.copy_origin.z,
            ),
            tile,
            source_bind_group,
        }
    }
}

#[derive(Clone, Copy)]
enum StackInput {
    Adjustment(LayerId),
    Page(LayerTreeNodeId),
    Sparse(SparseSurfaceKey),
    Scratch(usize),
    Transparent,
    Translation,
    Affine,
}

impl StackInput {
    fn source_origin(self, page_origin: [u32; 2]) -> [u32; 2] {
        if matches!(self, Self::Affine | Self::Translation | Self::Adjustment(_)) {
            [0; 2]
        } else {
            page_origin
        }
    }
}

struct StackPass {
    input: StackInput,
    backdrop: usize,
    target: usize,
    params: [u32; 8],
}
fn stack_parameters(node: Option<&LayerTreeNode>, blend: [u32; 4]) -> [u32; 8] {
    let mut values = [0; 8];
    values[..4].copy_from_slice(&blend);
    if let Some(LayerTreeNode::Raster(layer)) = node
        && let Some(effect) = layer.color_effect.filter(|effect| effect.enabled)
    {
        let pack =
            |rgb: [u8; 3]| u32::from(rgb[0]) | (u32::from(rgb[1]) << 8) | (u32::from(rgb[2]) << 16);
        values[4] = 1;
        values[5] = pack(effect.dark_rgb);
        values[6] = pack(effect.light_rgb);
    }
    values
}
fn node_opacity(node: &LayerTreeNode) -> u16 {
    match node {
        LayerTreeNode::Raster(layer) => layer.opacity_u16,
        LayerTreeNode::Group(group) => group.opacity_u16,
    }
}
fn blend_operation(node: &LayerTreeNode) -> u32 {
    let mode = match node {
        LayerTreeNode::Raster(layer) => layer.blend_mode,
        LayerTreeNode::Group(group) => group.blend_mode,
    };
    blend_code(mode)
}

fn blend_code(mode: LayerBlendMode) -> u32 {
    match mode {
        LayerBlendMode::Normal => 0,
        LayerBlendMode::Multiply => 1,
        LayerBlendMode::Screen => 2,
        LayerBlendMode::Add => 3,
        LayerBlendMode::Overlay => 4,
    }
}
struct DynamicOpacityBuffer {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    stride: usize,
    capacity: usize,
}

impl DynamicOpacityBuffer {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, capacity: usize) -> Self {
        let stride = usize::try_from(device.limits().min_uniform_buffer_offset_alignment)
            .expect("uniform alignment fits usize")
            .max(UNIFORM_VALUE_BYTES);
        let buffer = create_uniform_buffer(device, stride, capacity, "nayati-composite-opacity");
        let bind_group = create_uniform_bind_group(
            device,
            layout,
            &buffer,
            "nayati-composite-opacity-bind-group",
        );
        Self {
            buffer,
            bind_group,
            stride,
            capacity,
        }
    }

    fn ensure_capacity(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        required: usize,
    ) {
        if required <= self.capacity {
            return;
        }
        self.capacity = required.next_power_of_two();
        self.buffer = create_uniform_buffer(
            device,
            self.stride,
            self.capacity,
            "nayati-composite-opacity",
        );
        self.bind_group = create_uniform_bind_group(
            device,
            layout,
            &self.buffer,
            "nayati-composite-opacity-bind-group",
        );
    }

    fn write(&self, queue: &wgpu::Queue, parameters: &[[u32; 8]]) {
        let mut bytes = vec![0_u8; self.stride.saturating_mul(parameters.len())];
        for (index, values) in parameters.iter().enumerate() {
            let start = index * self.stride;
            for (component, value) in values.iter().enumerate() {
                bytes[start + component * 4..start + component * 4 + 4]
                    .copy_from_slice(&value.to_ne_bytes());
            }
        }
        if !bytes.is_empty() {
            queue.write_buffer(&self.buffer, 0, &bytes);
        }
    }

    fn dynamic_offset(&self, index: usize) -> Result<u32, CompositeRenderError> {
        u32::try_from(index.saturating_mul(self.stride))
            .map_err(|_| CompositeRenderError::TooManyChildren)
    }
}

struct DynamicWorkspaceParams {
    layout: wgpu::BindGroupLayout,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    stride: usize,
    capacity: usize,
}

impl DynamicWorkspaceParams {
    fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nayati-workspace-tile-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: NonZeroU64::new(WORKSPACE_TILE_UNIFORM_BYTES as u64),
                },
                count: None,
            }],
        });
        let stride = usize::try_from(device.limits().min_uniform_buffer_offset_alignment)
            .expect("uniform alignment fits usize")
            .max(WORKSPACE_TILE_UNIFORM_BYTES);
        let capacity = 1;
        let buffer =
            create_uniform_buffer(device, stride, capacity, "nayati-workspace-tile-uniforms");
        let bind_group = create_workspace_bind_group(
            device,
            &layout,
            &buffer,
            "nayati-workspace-tile-bind-group",
        );
        Self {
            layout,
            buffer,
            bind_group,
            stride,
            capacity,
        }
    }

    fn ensure_capacity(&mut self, device: &wgpu::Device, required: usize) {
        if required <= self.capacity {
            return;
        }
        self.capacity = required.next_power_of_two();
        self.buffer = create_uniform_buffer(
            device,
            self.stride,
            self.capacity,
            "nayati-workspace-tile-uniforms",
        );
        self.bind_group = create_workspace_bind_group(
            device,
            &self.layout,
            &self.buffer,
            "nayati-workspace-tile-bind-group",
        );
    }

    #[allow(clippy::cast_precision_loss)]
    fn write(&self, queue: &wgpu::Queue, affine: [f32; 12], coordinates: &[TileCoordinate]) {
        let mut bytes = vec![0_u8; self.stride.saturating_mul(coordinates.len())];
        for (index, coordinate) in coordinates.iter().enumerate() {
            let mut values = [0.0_f32; 16];
            values[..12].copy_from_slice(&affine);
            values[12] = coordinate.x as f32 * TILE_EDGE as f32;
            values[13] = coordinate.y as f32 * TILE_EDGE as f32;
            let encoded = encode_f32s(&values);
            let start = index * self.stride;
            bytes[start..start + WORKSPACE_TILE_UNIFORM_BYTES].copy_from_slice(&encoded);
        }
        if !bytes.is_empty() {
            queue.write_buffer(&self.buffer, 0, &bytes);
        }
    }

    fn dynamic_offset(&self, index: usize) -> Result<u32, CompositeRenderError> {
        u32::try_from(index.saturating_mul(self.stride))
            .map_err(|_| CompositeRenderError::TooManyChildren)
    }
}

/// Renderer-owned raster/group scene with coordinate-scoped composite caches.
///
/// Finite-page pixels retain the fast document-sized textures. Signed tiles
/// crossing or outside that page use a bounded texture-array atlas with lazy
/// closed-tile residency and exact cache eviction. The viewport texture is a
/// disposable display projection; workspace tiles never enter page export.
pub struct GpuCompositeScene {
    device: wgpu::Device,
    queue: wgpu::Queue,
    document_size: [u32; 2],
    tree: LayerTree,
    solo_node: Option<LayerTreeNodeId>,
    solo_scope: Option<BTreeSet<LayerTreeNodeId>>,
    rasters: BTreeMap<LayerId, CompositeSurface>,
    groups: BTreeMap<GroupId, CompositeSurface>,
    // A boundary coordinate has two different products: its page-clipped
    // texture and its complete signed-atlas tile. Rebuilding one must never
    // make the other look current. Sparse validity is bounded by atlas slots.
    page_cache: CompositeCache<()>,
    sparse_cache: CompositeCache<()>,
    source_layout: wgpu::BindGroupLayout,
    opacity_layout: wgpu::BindGroupLayout,
    composite_pipeline: wgpu::RenderPipeline,
    effects: Option<effects::Pipelines>,
    mask_painter: Option<GpuRoundDabPainter>,
    #[cfg(not(target_arch = "wasm32"))]
    ink_in_flight: std::sync::Arc<std::sync::atomic::AtomicU64>,
    mask_surfaces: BTreeMap<nyatidraw_tiles::CoverageTileKey, crate::GpuWorkingTile>,
    mask_buffers: masks::MaskBuffers,
    mask_tiles: BTreeMap<nyatidraw_tiles::CoverageTileKey, Arc<[u8]>>,
    composite_scratch: [CompositeSurface; 4],
    opacity: DynamicOpacityBuffer,
    viewport_pipeline: wgpu::RenderPipeline,
    selection_overlay: crate::selection::SelectionBinding,
    selection_pipeline: wgpu::RenderPipeline,
    gesture_preview: crate::gesture_preview::GesturePreview,
    viewport_bind_group: wgpu::BindGroup,
    viewport_uniform: wgpu::Buffer,
    workspace_background: [[f32; 3]; 2],
    workspace_pipeline: wgpu::RenderPipeline,
    workspace_resolve_pipeline: wgpu::RenderPipeline,
    workspace_accumulation: Option<CompositeSurface>,
    workspace_clear_pipeline: wgpu::RenderPipeline,
    workspace_projection: Option<workspace::Projection>,
    area_reducer: AreaReducer,
    thumbnail: Option<panel_images::Thumbnail>,
    page_mips_dirty: bool,
    workspace_params: DynamicWorkspaceParams,
    sparse_atlas: SparseAtlas,
    sparse_closed_tiles: BTreeMap<TileKey, Arc<[u8]>>,
    sparse_preview_tiles: BTreeSet<TileKey>,
    sparse_coordinates: BTreeSet<TileCoordinate>,
    display: Option<GpuWorkingTile>,
    live_backup: GpuWorkingTile,
    live_stroke: Option<ActiveLiveStroke>,
    affine_pipeline: Option<affine::AffinePipeline>,
    adjustment_pipeline: Option<adjustment::Pipeline>,
    adjustment_preview: Option<adjustment::Preview>,
    move_pipeline: Option<movement::Pipeline>,
    move_preview: Option<movement::Preview>,
    affine_preview: Option<affine::AffinePreview>,
    next_live_ordinal: u64,
}

impl GpuCompositeScene {
    /// Checks a history/structural tree replacement before durable acceptance.
    ///
    /// # Errors
    /// Rejects active input and allocations beyond the scene plus atlas budget.
    pub fn validate_tree_replacement(&self, tree: &LayerTree) -> Result<(), CompositeRenderError> {
        self.replacement_atlas_slots(tree).map(|_| ())
    }

    fn replacement_atlas_slots(&self, tree: &LayerTree) -> Result<usize, CompositeRenderError> {
        self.replacement_atlas_slots_for(tree, self.document_size)
    }

    fn replacement_atlas_slots_for(
        &self,
        tree: &LayerTree,
        size: [u32; 2],
    ) -> Result<usize, CompositeRenderError> {
        if self.live_stroke.is_some() {
            return Err(CompositeRenderError::LiveStrokeActive);
        }
        if size.contains(&0)
            || size
                .iter()
                .any(|value| *value > self.device.limits().max_texture_dimension_2d)
        {
            return Err(CompositeRenderError::InvalidDocumentSize);
        }
        let mut rasters = Vec::new();
        let mut groups = vec![tree.root_id()];
        collect_node_ids(tree.root(), &mut rasters, &mut groups);
        let surfaces = rasters.len().saturating_add(groups.len()).saturating_add(1);
        let page_bytes = u64::from(size[0])
            .checked_mul(u64::from(size[1]))
            .and_then(|size| size.checked_mul(u64::from(RGBA8_BYTES_PER_PIXEL)))
            .and_then(|size| size.checked_mul(u64::try_from(surfaces).ok()?))
            .unwrap_or(u64::MAX);
        let required_bytes = page_bytes
            .saturating_add(COMPOSITE_FIXED_BYTES)
            .saturating_add(TILE_BYTE_LEN as u64);
        if required_bytes > MAX_PERSISTENT_SCENE_BYTES {
            return Err(CompositeRenderError::AllocationBudgetExceeded {
                required_bytes,
                max_bytes: MAX_PERSISTENT_SCENE_BYTES,
                surfaces,
            });
        }
        let slots = sparse_slots(&self.device, page_bytes + COMPOSITE_FIXED_BYTES) as usize;
        validate_presentation_mips(size, slots)?;
        Ok(slots)
    }

    /// Preflights a page/history replacement against texture and scene budgets.
    ///
    /// # Errors
    /// Rejects active input, invalid dimensions and excessive allocation.
    pub fn validate_document_replacement(
        &self,
        size: [u32; 2],
        tree: &LayerTree,
    ) -> Result<(), CompositeRenderError> {
        self.replacement_atlas_slots_for(tree, size).map(|_| ())
    }

    /// Replaces disposable page-sized surfaces, retaining the device, pipelines,
    /// canvas owner and monotonic stroke identities. Caller reuploads CPU tiles.
    ///
    /// # Errors
    /// Returns the same preflight errors before discarding any surface.
    pub fn replace_document(
        &mut self,
        size: [u32; 2],
        tree: LayerTree,
    ) -> Result<(), CompositeRenderError> {
        self.validate_document_replacement(size, &tree)?;
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_preview();
        self.rasters.clear();
        self.groups.clear();
        self.sparse_closed_tiles.clear();
        self.mask_surfaces.clear();
        self.mask_tiles.clear();
        self.sparse_preview_tiles.clear();
        self.sparse_coordinates.clear();
        self.document_size = size;
        self.live_backup = create_document_texture(
            &self.device,
            &self.queue,
            size,
            "nayati-resized-stroke-backup",
        );
        self.replace_tree(tree)
    }

    /// Reconciles disposable surfaces with an authoritative history tree.
    /// Existing raster surfaces survive; the caller uploads changed CPU tiles.
    ///
    /// # Errors
    /// Returns the same checks as `validate_tree_replacement` before mutation.
    pub fn replace_tree(&mut self, tree: LayerTree) -> Result<(), CompositeRenderError> {
        let atlas_slots = self.replacement_atlas_slots(&tree)?;
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_preview();
        if atlas_slots != self.sparse_atlas.slots.len() {
            self.sparse_atlas = SparseAtlas::new(
                &self.device,
                u32::try_from(atlas_slots)
                    .map_err(|_| CompositeRenderError::SparseAtlasExhausted)?,
            );
        }
        let mut rasters = Vec::new();
        let mut groups = vec![tree.root_id()];
        collect_node_ids(tree.root(), &mut rasters, &mut groups);
        let rasters: BTreeSet<_> = rasters.into_iter().collect();
        let groups: BTreeSet<_> = groups.into_iter().collect();
        self.rasters.retain(|id, _| rasters.contains(id));
        self.groups.retain(|id, _| groups.contains(id));
        for id in rasters {
            self.rasters.entry(id).or_insert_with(|| {
                CompositeSurface::new(
                    create_document_texture(
                        &self.device,
                        &self.queue,
                        self.document_size,
                        "nayati-restored-raster",
                    ),
                    &self.device,
                    &self.source_layout,
                )
            });
        }
        for id in groups {
            self.groups.entry(id).or_insert_with(|| {
                CompositeSurface::new(
                    create_group_texture(
                        &self.device,
                        &self.queue,
                        self.document_size,
                        "nayati-restored-group",
                        id == tree.root_id(),
                    ),
                    &self.device,
                    &self.source_layout,
                )
            });
        }
        let masks = tree.mask_ids();
        self.mask_tiles.retain(|key, _| masks.contains(&key.mask));
        self.tree = tree;
        if self
            .solo_node
            .is_some_and(|id| self.tree.ancestors(id).is_none())
        {
            self.solo_node = None;
        }
        self.page_cache.clear();
        self.page_mips_dirty = true;
        self.sparse_cache.clear();
        self.workspace_projection = None;
        self.sparse_atlas.key_to_slot.clear();
        self.sparse_atlas
            .slots
            .iter_mut()
            .for_each(|slot| *slot = None);
        self.sparse_closed_tiles
            .retain(|key, _| self.rasters.contains_key(&key.layer));
        self.sparse_preview_tiles.clear();
        self.sparse_coordinates = self
            .sparse_closed_tiles
            .iter()
            .filter(|(key, tile)| {
                has_off_page_ink(key.coordinate(), self.document_size, tile.as_ref())
            })
            .map(|(key, _)| key.coordinate())
            .collect();
        Ok(())
    }

    /// Allocates one persistent document texture per raster and group node.
    ///
    /// # Errors
    ///
    /// Returns an error for empty document dimensions.
    #[allow(clippy::too_many_lines)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        document_size: [u32; 2],
        tree: LayerTree,
    ) -> Result<Self, CompositeRenderError> {
        if document_size.contains(&0) {
            return Err(CompositeRenderError::InvalidDocumentSize);
        }
        let mut raster_ids = Vec::new();
        let mut group_ids = vec![tree.root_id()];
        collect_node_ids(tree.root(), &mut raster_ids, &mut group_ids);
        // Include the single reusable live-stroke backup texture in the hard
        // allocation budget. Only touched 128x128 regions are ever copied.
        let surface_count = raster_ids
            .len()
            .saturating_add(group_ids.len())
            .saturating_add(1);
        let required_bytes = u64::from(document_size[0])
            .checked_mul(u64::from(document_size[1]))
            .and_then(|pixels| pixels.checked_mul(u64::from(RGBA8_BYTES_PER_PIXEL)))
            .and_then(|surface_bytes| surface_bytes.checked_mul(u64::try_from(surface_count).ok()?))
            .unwrap_or(u64::MAX)
            .saturating_add(COMPOSITE_FIXED_BYTES);
        if required_bytes > MAX_PERSISTENT_SCENE_BYTES {
            return Err(CompositeRenderError::AllocationBudgetExceeded {
                required_bytes,
                max_bytes: MAX_PERSISTENT_SCENE_BYTES,
                surfaces: surface_count,
            });
        }
        let tile_byte_len = TILE_BYTE_LEN as u64;
        let atlas_slots = sparse_slots(device, required_bytes);
        if atlas_slots == 0 {
            return Err(CompositeRenderError::AllocationBudgetExceeded {
                required_bytes: required_bytes.saturating_add(tile_byte_len),
                max_bytes: MAX_PERSISTENT_SCENE_BYTES,
                surfaces: surface_count.saturating_add(1),
            });
        }
        validate_presentation_mips(document_size, atlas_slots as usize)?;
        let source_layout = create_source_layout(device);
        let opacity_layout = create_opacity_layout(device);
        let mask_buffers = masks::MaskBuffers::new(device);
        let composite_pipeline = create_composite_pipeline(
            device,
            &source_layout,
            &opacity_layout,
            &mask_buffers.layout,
        );
        let composite_scratch = std::array::from_fn(|_| {
            CompositeSurface::new(
                create_document_texture(
                    device,
                    queue,
                    [TILE_EDGE; 2],
                    "nyatidraw-stack-composite-scratch",
                ),
                device,
                &source_layout,
            )
        });
        let viewport_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nayati-viewport-affine"),
            size: VIEWPORT_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (viewport_layout, viewport_bind_group) =
            create_viewport_binding(device, &viewport_uniform);
        let viewport_pipeline = create_viewport_pipeline(
            device,
            &source_layout,
            &viewport_layout,
            include_str!("viewport.wgsl"),
        );
        let selection_overlay = crate::selection::SelectionBinding::new(device);
        let selection_pipeline = create_viewport_pipeline(
            device,
            &selection_overlay.layout,
            &viewport_layout,
            include_str!("selection_overlay.wgsl"),
        );
        let workspace_params = DynamicWorkspaceParams::new(device);
        let workspace_pipeline = create_workspace_pipeline(
            device,
            &source_layout,
            &workspace_params.layout,
            include_str!("workspace_tiles.wgsl"),
            presentation::ACCUMULATION_FORMAT,
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            },
        );
        let workspace_clear_pipeline = create_tile_pipeline(
            device,
            "nyatidraw-workspace-clear",
            [],
            include_str!("workspace_clear.wgsl"),
            &[Some(wgpu::ColorTargetState {
                format: presentation::ACCUMULATION_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        );
        let workspace_resolve_pipeline = create_workspace_pipeline(
            device,
            &source_layout,
            &viewport_layout,
            include_str!("workspace_resolve.wgsl"),
            WORKING_TEXTURE_FORMAT,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let opacity =
            DynamicOpacityBuffer::new(device, &opacity_layout, INITIAL_COMPOSITE_CHILD_CAPACITY);

        let sparse_atlas = SparseAtlas::new(device, atlas_slots);

        let mut rasters = BTreeMap::new();
        for id in raster_ids {
            let tile = create_document_texture(device, queue, document_size, "nayati-raster-layer");
            rasters.insert(id, CompositeSurface::new(tile, device, &source_layout));
        }
        let mut groups = BTreeMap::new();
        for id in group_ids {
            let tile = create_group_texture(
                device,
                queue,
                document_size,
                "nayati-group-composite",
                id == tree.root_id(),
            );
            groups.insert(id, CompositeSurface::new(tile, device, &source_layout));
        }
        let live_backup =
            create_document_texture(device, queue, document_size, "nayati-live-stroke-backup");
        let area_reducer = AreaReducer::new(device, &source_layout);

        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            document_size,
            tree,
            solo_node: None,
            solo_scope: None,
            rasters,
            groups,
            page_cache: CompositeCache::default(),
            sparse_cache: CompositeCache::default(),
            source_layout,
            opacity_layout,
            composite_pipeline,
            effects: None,
            mask_painter: None,
            #[cfg(not(target_arch = "wasm32"))]
            ink_in_flight: std::sync::Arc::default(),
            mask_surfaces: BTreeMap::new(),
            mask_buffers,
            mask_tiles: BTreeMap::new(),
            composite_scratch,
            opacity,
            viewport_pipeline,
            selection_overlay,
            selection_pipeline,
            gesture_preview: crate::gesture_preview::GesturePreview::new(device),
            viewport_bind_group,
            viewport_uniform,
            workspace_background: [[0.035; 3]; 2],
            workspace_pipeline,
            workspace_resolve_pipeline,
            workspace_accumulation: None,
            workspace_clear_pipeline,
            workspace_projection: None,
            area_reducer,
            thumbnail: None,
            page_mips_dirty: true,
            workspace_params,
            sparse_atlas,
            sparse_closed_tiles: BTreeMap::new(),
            sparse_preview_tiles: BTreeSet::new(),
            sparse_coordinates: BTreeSet::new(),
            display: None,
            live_backup,
            live_stroke: None,
            affine_pipeline: None,
            adjustment_pipeline: None,
            adjustment_preview: None,
            move_pipeline: None,
            move_preview: None,
            affine_preview: None,
            next_live_ordinal: 1,
        })
    }

    #[must_use]
    pub const fn document_size(&self) -> [u32; 2] {
        self.document_size
    }

    /// Logical tile slots across all lazily allocated workspace texture banks.
    #[must_use]
    pub const fn workspace_tile_capacity(&self) -> u32 {
        self.sparse_atlas.slot_count
    }

    #[must_use]
    pub const fn tree(&self) -> &LayerTree {
        &self.tree
    }

    /// Applies a disposable layer-isolation view without mutating the durable
    /// tree used by save/export.
    ///
    /// # Errors
    ///
    /// Returns `UnknownNode` when the requested solo target is absent.
    pub fn set_solo(&mut self, node: Option<LayerTreeNodeId>) -> Result<(), LayerTreeError> {
        if let Some(node) = node
            && node != LayerTreeNodeId::Group(self.tree.root_id())
            && self.tree.ancestors(node).is_none()
        {
            return Err(LayerTreeError::UnknownNode(node));
        }
        if self.solo_node != node {
            self.solo_node = node;
            self.page_cache.clear();
            self.sparse_cache.clear();
            self.workspace_projection = None;
        }
        Ok(())
    }

    #[must_use]
    pub fn display_texture(&self) -> Option<wgpu::Texture> {
        self.display.as_ref().map(GpuWorkingTile::texture)
    }

    /// Session chrome only: never changes raster, composite, or export pixels.
    pub fn set_selection_overlay(&mut self, mask: Option<&crate::GpuSelectionMask>) {
        self.end_artwork_move();
        self.selection_overlay
            .replace(&self.device, &self.queue, mask);
    }

    /// Replaces transient document-space guide lines; rejects over 4096 points.
    pub fn set_gesture_preview(&mut self, points: &[[i32; 2]], closed: bool) -> bool {
        self.gesture_preview.set(points, closed)
    }

    /// Synchronous readback for explicit viewport captures or acceptance checks.
    /// Never call from input handling or the regular presentation loop.
    ///
    /// # Errors
    /// Returns GPU copy/mapping errors from the display texture readback.
    pub fn readback_display(
        &self,
    ) -> Result<Option<crate::Rgba8Readback>, crate::GpuReadbackError> {
        self.display
            .as_ref()
            .map(|display| display.readback_rgba8(&self.device, &self.queue))
            .transpose()
    }

    /// Returns the current disposable display projection for bounded probes or
    /// registration with the shell compositor.
    #[must_use]
    pub const fn display(&self) -> Option<&GpuWorkingTile> {
        self.display.as_ref()
    }

    /// # Errors
    ///
    /// Returns `UnknownLayer` when the target is not a raster in this scene or
    /// a layer-tree error if the dirty coordinates cannot be invalidated.
    ///
    /// # Panics
    ///
    /// Panics only if a device-supported document dimension cannot be reduced
    /// to the layer model's signed tile coordinate.
    pub fn apply_dabs(
        &mut self,
        painter: &mut GpuRoundDabPainter,
        layer: LayerId,
        dabs: &[BrushDab],
    ) -> Result<PaintSubmission, LayerUploadError> {
        if self
            .live_stroke
            .as_ref()
            .is_some_and(|stroke| stroke.token.layer == layer)
        {
            return Err(LayerUploadError::LiveStrokeActive(
                self.live_stroke.as_ref().expect("checked above").token,
            ));
        }
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_for_layer(layer);
        let submission = {
            let surface = self
                .rasters
                .get(&layer)
                .ok_or(LayerUploadError::UnknownLayer(layer))?;
            painter.apply(&surface.tile, dabs)
        };
        if let Some(dirty) = submission.dirty {
            let min_x = dirty.min_x / TILE_EDGE;
            let min_y = dirty.min_y / TILE_EDGE;
            let max_x = (dirty.max_x.saturating_sub(1)) / TILE_EDGE;
            let max_y = (dirty.max_y.saturating_sub(1)) / TILE_EDGE;
            for y in min_y..=max_y {
                for x in min_x..=max_x {
                    self.invalidate_raster_tile(
                        layer,
                        TileCoordinate {
                            mip: 0,
                            x: i32::try_from(x).expect("document tile x fits i32"),
                            y: i32::try_from(y).expect("document tile y fits i32"),
                        },
                    )?;
                }
            }
        }
        Ok(submission)
    }

    /// Starts one transactional GPU stroke pinned to `layer`.
    ///
    /// No document-sized copy occurs here. Each affected page region or sparse
    /// atlas tile is copied to renderer-owned backup storage immediately before
    /// its first paint pass.
    ///
    /// # Errors
    ///
    /// Rejects an unknown raster layer, a nested stroke, or exhausted ordinal.
    pub fn begin_live_stroke(
        &mut self,
        layer: LayerId,
    ) -> Result<LiveStrokeToken, LiveStrokeError> {
        if let Some(active) = &self.live_stroke {
            return Err(LiveStrokeError::AlreadyActive(active.token));
        }
        if !self.rasters.contains_key(&layer) {
            return Err(LiveStrokeError::UnknownLayer(layer));
        }
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_preview();
        self.fit_workspace_cache(0);
        let ordinal = self.next_live_ordinal;
        self.next_live_ordinal = ordinal
            .checked_add(1)
            .ok_or(LiveStrokeError::OrdinalExhausted)?;
        let token = LiveStrokeToken { ordinal, layer };
        self.live_stroke = Some(ActiveLiveStroke {
            tail: tail::StrokeTail::default(),
            effect: None,
            mask: None,
            token,
            dirty_tiles: std::collections::BTreeSet::new(),
        });
        Ok(token)
    }

    /// Cancels any active stroke and begins a replacement on `layer`.
    ///
    /// The new layer is validated before the old stroke is restored, so an
    /// unknown replacement target does not disturb the current stroke.
    ///
    /// # Errors
    ///
    /// Rejects an unknown raster layer, exhausted ordinal, or inconsistent
    /// active stroke state.
    pub fn replace_live_stroke(
        &mut self,
        layer: LayerId,
    ) -> Result<LiveStrokeReplacement, LiveStrokeError> {
        if !self.rasters.contains_key(&layer) {
            return Err(LiveStrokeError::UnknownLayer(layer));
        }
        if self.next_live_ordinal == u64::MAX {
            return Err(LiveStrokeError::OrdinalExhausted);
        }
        let cancelled = if let Some(active) = &self.live_stroke {
            Some(self.finish_live_stroke(active.token, LiveStrokeDisposition::Cancel)?)
        } else {
            None
        };
        let active = self.begin_live_stroke(layer)?;
        Ok(LiveStrokeReplacement { cancelled, active })
    }

    /// Applies accepted dabs to the active layer after backing each newly
    /// touched tile. The token prevents stale or cross-layer input batches.
    ///
    /// # Errors
    ///
    /// Rejects a missing active stroke, stale token, or inconsistent layer
    /// tree.
    ///
    /// # Panics
    ///
    /// Panics only if a WGPU-supported document tile coordinate cannot fit the
    /// signed tile-key representation.
    pub fn apply_live_dabs(
        &mut self,
        painter: &mut GpuRoundDabPainter,
        token: LiveStrokeToken,
        dabs: &[BrushDab],
    ) -> Result<PaintSubmission, LiveStrokeError> {
        self.paint_live_dabs(painter, token, dabs, false)
    }

    /// Replace the provisional end of the stroke. These pixels cannot be sealed.
    ///
    /// # Errors
    /// Returns the same token, budget and residency errors as applying settled dabs.
    pub fn preview_live_dabs(
        &mut self,
        painter: &mut GpuRoundDabPainter,
        token: LiveStrokeToken,
        dabs: &[BrushDab],
    ) -> Result<PaintSubmission, LiveStrokeError> {
        self.paint_live_dabs(painter, token, dabs, true)
    }

    #[allow(clippy::too_many_lines)]
    fn paint_live_dabs(
        &mut self,
        painter: &mut GpuRoundDabPainter,
        token: LiveStrokeToken,
        dabs: &[BrushDab],
        preview: bool,
    ) -> Result<PaintSubmission, LiveStrokeError> {
        self.discard_live_preview(token)?;
        if dabs.is_empty() {
            return Ok(PaintSubmission::default());
        }
        if self.validate_live_token(token)?.mask.is_some() {
            return self.apply_mask_dabs(token, dabs, preview);
        }
        let batch = bin_live_dabs(
            token.layer,
            dabs,
            self.document_size,
            &painter.selection,
            self.sparse_atlas.slots.len() / 2,
        )?;
        if preview && !batch.is_empty() {
            self.checkpoint_tail(batch.keys().copied())?;
        }
        if batch.is_empty() {
            if preview {
                return Ok(PaintSubmission::default());
            }
            if let Some(effect) = self
                .live_stroke
                .as_mut()
                .and_then(|live| live.effect.as_mut())
                && let Some(last) = dabs.last()
            {
                effect.previous = Some(last.center);
            }
            return Ok(PaintSubmission::default());
        }

        let new_coordinates: Vec<_> = {
            let active = self.live_stroke.as_ref().expect("token validated");
            batch
                .keys()
                .filter_map(|&key| {
                    (!active.dirty_tiles.contains(&key)).then_some((key, key.coordinate()))
                })
                .collect()
        };
        let has_sparse = batch.values().any(|indices| !indices.is_empty());
        let mut protected = BTreeSet::new();
        if has_sparse {
            protected = self.protected_sparse_surfaces();
            for &(key, coordinate) in &new_coordinates {
                if tile_requires_sparse(coordinate, self.document_size) {
                    protected.insert(SparseSurfaceKey::Raster(key));
                    protected.insert(SparseSurfaceKey::LiveBackup(key));
                }
            }
            // A viewport batch must still have room to compose at least one
            // coordinate, including at a different coordinate from the stroke.
            let workspace_slots = self.rasters.len() + self.groups.len();
            if protected.len().saturating_add(workspace_slots) > self.sparse_atlas.slots.len() {
                return Err(LiveStrokeError::SparseAtlasExhausted);
            }
        }
        let mut page_regions = new_coordinates
            .iter()
            .filter_map(|(_, coordinate)| tile_region(*coordinate, self.document_size))
            .peekable();
        if page_regions.peek().is_some() {
            let source = &self
                .rasters
                .get(&token.layer)
                .ok_or(LiveStrokeError::UnknownLayer(token.layer))?
                .tile
                .texture;
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("nayati-live-stroke-backup-copy"),
                });
            for (origin, extent) in page_regions {
                let origin = wgpu::Origin3d {
                    x: origin[0],
                    y: origin[1],
                    z: 0,
                };
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: source,
                        mip_level: 0,
                        origin,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.live_backup.texture,
                        mip_level: 0,
                        origin,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: extent[0],
                        height: extent[1],
                        depth_or_array_layers: 1,
                    },
                );
            }
            self.queue.submit([encoder.finish()]);
        }
        self.live_stroke
            .as_mut()
            .expect("token validated")
            .dirty_tiles
            .extend(new_coordinates.iter().map(|(key, _)| *key));

        for (&key, indices) in &batch {
            if indices.is_empty() {
                continue;
            }
            self.ensure_sparse_raster(key, &protected)
                .map_err(|()| LiveStrokeError::SparseAtlasExhausted)?;
            if new_coordinates
                .binary_search_by_key(&key, |(candidate, _)| *candidate)
                .is_ok()
            {
                self.backup_sparse_live_tile(key, &protected)
                    .map_err(|()| LiveStrokeError::SparseAtlasExhausted)?;
            }
        }
        let effect = self.live_stroke.as_ref().and_then(|live| live.effect);
        let mut submission = if let Some(effect) = effect {
            self.paint_effect(effect, painter, token, dabs, &batch, protected)?
        } else {
            let mut submission = if batch
                .keys()
                .any(|key| tile_region(key.coordinate(), self.document_size).is_some())
            {
                let surface = self
                    .rasters
                    .get(&token.layer)
                    .ok_or(LiveStrokeError::UnknownLayer(token.layer))?;
                painter.apply(&surface.tile, dabs)
            } else {
                PaintSubmission::default()
            };
            for (&key, indices) in &batch {
                if indices.is_empty() {
                    continue;
                }
                let sparse_submission = {
                    let surface = self
                        .sparse_atlas
                        .surface(SparseSurfaceKey::Raster(key))
                        .expect("sparse raster ensured above");
                    let (x, y) = key.pixel_origin();
                    let prepared = crate::PreparedDabs::new(
                        &surface.tile,
                        indices.iter().map(|&index| dabs[index].to_local(x, y)),
                    );
                    painter.apply_prepared_at_origin(&surface.tile, &prepared, [x, y])
                };
                submission.dab_count = submission
                    .dab_count
                    .saturating_add(sparse_submission.dab_count);
            }
            submission
        };
        if has_sparse {
            self.copy_live_boundary_to_page(token.layer, &batch)?;
        }
        submission.document_dirty = signed_dirty_for_keys(batch.keys().copied());
        for key in batch.into_keys() {
            if tile_requires_sparse(key.coordinate(), self.document_size) {
                self.sparse_coordinates.insert(key.coordinate());
            }
            self.invalidate_raster_tile(key.layer, key.coordinate())
                .map_err(|error| match error {
                    LayerUploadError::LayerTree(error) => LiveStrokeError::LayerTree(error),
                    LayerUploadError::UnknownLayer(layer) => LiveStrokeError::UnknownLayer(layer),
                    LayerUploadError::SparseAtlasExhausted => LiveStrokeError::SparseAtlasExhausted,
                    _ => unreachable!("live dirty key is validated"),
                })?;
        }
        Ok(submission)
    }

    /// Commits or cancels the active GPU stroke without any CPU readback.
    ///
    /// # Errors
    ///
    /// Rejects a missing active stroke, stale token, or inconsistent layer
    /// tree.
    ///
    /// # Panics
    ///
    /// Panics only if validated internal active-stroke state disappears or a
    /// previously validated dirty tile leaves the finite document.
    #[allow(clippy::too_many_lines)]
    pub fn finish_live_stroke(
        &mut self,
        token: LiveStrokeToken,
        disposition: LiveStrokeDisposition,
    ) -> Result<LiveStrokeOutcome, LiveStrokeError> {
        if disposition == LiveStrokeDisposition::Commit {
            self.require_settled_ink(token)?;
        }
        let active = self.take_live_stroke(token)?;
        if let Some(mask) = active.mask {
            if disposition == LiveStrokeDisposition::Cancel {
                self.cancel_mask_tiles(token.layer, mask)?;
            }
            return Ok(LiveStrokeOutcome {
                token,
                disposition,
                dirty_tiles: active.dirty_tiles.into_iter().collect(),
            });
        }
        if disposition == LiveStrokeDisposition::Cancel && !active.dirty_tiles.is_empty() {
            let destination = self
                .rasters
                .get(&token.layer)
                .ok_or(LiveStrokeError::UnknownLayer(token.layer))?
                .tile
                .texture
                .clone();
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("nayati-live-stroke-cancel-restore"),
                });
            for key in &active.dirty_tiles {
                let Some((origin, extent)) = tile_region(key.coordinate(), self.document_size)
                else {
                    continue;
                };
                let origin = wgpu::Origin3d {
                    x: origin[0],
                    y: origin[1],
                    z: 0,
                };
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.live_backup.texture,
                        mip_level: 0,
                        origin,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &destination,
                        mip_level: 0,
                        origin,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: extent[0],
                        height: extent[1],
                        depth_or_array_layers: 1,
                    },
                );
            }
            self.queue.submit([encoder.finish()]);
            for key in &active.dirty_tiles {
                if tile_requires_sparse(key.coordinate(), self.document_size) {
                    self.restore_sparse_live_tile(*key)
                        .map_err(|()| LiveStrokeError::SparseAtlasExhausted)?;
                    self.prune_sparse_coordinate(key.coordinate());
                }
                self.invalidate_raster_tile(key.layer, key.coordinate())
                    .map_err(|error| match error {
                        LayerUploadError::LayerTree(error) => LiveStrokeError::LayerTree(error),
                        LayerUploadError::UnknownLayer(layer) => {
                            LiveStrokeError::UnknownLayer(layer)
                        }
                        LayerUploadError::SparseAtlasExhausted => {
                            LiveStrokeError::SparseAtlasExhausted
                        }
                        _ => unreachable!("live dirty key is validated"),
                    })?;
            }
        } else if disposition == LiveStrokeDisposition::Commit {
            self.sparse_preview_tiles.extend(
                active
                    .dirty_tiles
                    .iter()
                    .copied()
                    .filter(|key| tile_requires_sparse(key.coordinate(), self.document_size)),
            );
        }
        Ok(LiveStrokeOutcome {
            token,
            disposition,
            dirty_tiles: active.dirty_tiles.into_iter().collect(),
        })
    }

    #[must_use]
    pub fn active_live_stroke(&self) -> Option<LiveStrokeToken> {
        self.live_stroke.as_ref().map(|stroke| stroke.token)
    }

    /// Synchronous diagnostic readback of a resident base-mip raster tile.
    /// Includes sparse boundary padding. Never called by the input/render loop.
    /// Missing/evicted raster tiles return None rather than fabricated pixels.
    ///
    /// # Errors
    /// Returns device-copy or mapping failures from the readback operation.
    pub fn readback_resident_raster_tile(
        &self,
        key: TileKey,
    ) -> Result<Option<crate::Rgba8Readback>, crate::GpuReadbackError> {
        if key.mip != 0 {
            return Ok(None);
        }
        if tile_requires_sparse(key.coordinate(), self.document_size) {
            return self
                .sparse_atlas
                .surface(SparseSurfaceKey::Raster(key))
                .map(|surface| surface.tile.readback_rgba8(&self.device, &self.queue))
                .transpose();
        }
        let Some(surface) = self.rasters.get(&key.layer) else {
            return Ok(None);
        };
        let Some((origin, extent)) = tile_region(key.coordinate(), self.document_size) else {
            return Ok(None);
        };
        let tile = GpuWorkingTile {
            texture: surface.tile.texture.clone(),
            view: surface.tile.view.clone(),
            copy_origin: wgpu::Origin3d {
                x: origin[0],
                y: origin[1],
                z: 0,
            },
            width: extent[0],
            height: extent[1],
        };
        tile.readback_rgba8(&self.device, &self.queue).map(Some)
    }

    /// Diagnostic readback of an already rendered group tile, without page
    /// checkerboard or workspace chrome. Page edges without off-page content
    /// use the resident page product, padded to a full transparent tile.
    /// Never called by the input/render loop or used as durable artwork.
    /// # Errors
    /// Returns device-copy/mapping failures, or None for a nonresident or invalidated product.
    pub fn readback_resident_group_tile(
        &self,
        group: GroupId,
        coordinate: TileCoordinate,
    ) -> Result<Option<crate::Rgba8Readback>, crate::GpuReadbackError> {
        if coordinate.mip != 0 {
            return Ok(None);
        }
        let key = CompositeTileKey {
            group,
            tile: coordinate,
        };
        if self.sparse_coordinates.contains(&coordinate) || self.sparse_cache.get(key).is_some() {
            if self.sparse_cache.get(key).is_none() {
                return Ok(None);
            }
            return self
                .sparse_atlas
                .surface(SparseSurfaceKey::Group(key))
                .map(|surface| surface.tile.readback_rgba8(&self.device, &self.queue))
                .transpose();
        }
        if self.page_cache.get(key).is_none() {
            return Ok(None);
        }
        let Some(surface) = self.groups.get(&group) else {
            return Ok(None);
        };
        let Some((origin, extent)) = tile_region(coordinate, self.document_size) else {
            return Ok(None);
        };
        let mut image = GpuWorkingTile {
            texture: surface.tile.texture.clone(),
            view: surface.tile.view.clone(),
            copy_origin: wgpu::Origin3d {
                x: origin[0],
                y: origin[1],
                z: 0,
            },
            width: extent[0],
            height: extent[1],
        }
        .readback_rgba8(&self.device, &self.queue)?;
        if extent != [TILE_EDGE; 2] {
            let mut full = vec![0; TILE_BYTE_LEN];
            let stride = (TILE_EDGE * RGBA8_BYTES_PER_PIXEL) as usize;
            let width = (extent[0] * RGBA8_BYTES_PER_PIXEL) as usize;
            for (row, source) in full
                .chunks_exact_mut(stride)
                .zip(image.pixels.chunks_exact(width))
            {
                row[..width].copy_from_slice(source);
            }
            image = crate::Rgba8Readback {
                width: TILE_EDGE,
                height: TILE_EDGE,
                pixels: full,
            };
        }
        Ok(Some(image))
    }

    fn take_live_stroke(
        &mut self,
        token: LiveStrokeToken,
    ) -> Result<ActiveLiveStroke, LiveStrokeError> {
        self.validate_live_token(token)?;
        Ok(self.live_stroke.take().expect("token validated"))
    }

    fn validate_live_token(
        &self,
        token: LiveStrokeToken,
    ) -> Result<&ActiveLiveStroke, LiveStrokeError> {
        let Some(active) = &self.live_stroke else {
            return Err(LiveStrokeError::NoActiveStroke);
        };
        if active.token != token {
            return Err(LiveStrokeError::StaleToken {
                expected: active.token,
                actual: token,
            });
        }
        Ok(active)
    }

    /// Uploads one verified closed tile and invalidates only its
    /// ancestor composites at the same coordinate.
    ///
    /// # Errors
    ///
    /// Rejects an unknown layer, non-base mip, malformed byte length, or a
    /// layer-tree invalidation failure. Signed off-page tiles are retained for
    /// the editor workspace rather than rejected.
    ///
    /// # Panics
    ///
    /// Panics only if a clipped 128px tile offset cannot fit `usize`/`u32` on
    /// a WGPU-supported target.
    pub fn upload_closed_tile(
        &mut self,
        key: TileKey,
        pixels: &[u8],
    ) -> Result<(), LayerUploadError> {
        self.upload_tile(key, pixels, None)
    }

    /// Shares immutable edge pixels for sparse eviction. A missing tile clears the coordinate.
    /// # Errors
    /// Returns the same layer and mip errors as `upload_closed_tile`.
    pub fn upload_snapshot_tile(
        &mut self,
        key: TileKey,
        tile: Option<&TileObject>,
    ) -> Result<(), LayerUploadError> {
        self.upload_tile(
            key,
            tile.map_or(EMPTY_TILE.as_slice(), TileObject::pixels),
            tile,
        )
    }

    fn upload_tile(
        &mut self,
        key: TileKey,
        pixels: &[u8],
        tile: Option<&TileObject>,
    ) -> Result<(), LayerUploadError> {
        if self
            .live_stroke
            .as_ref()
            .is_some_and(|stroke| stroke.token.layer == key.layer)
        {
            return Err(LayerUploadError::LiveStrokeActive(
                self.live_stroke.as_ref().expect("checked above").token,
            ));
        }
        if key.mip != 0 {
            return Err(LayerUploadError::UnsupportedMip(key.mip));
        }
        if pixels.len() != TILE_BYTE_LEN {
            return Err(LayerUploadError::InvalidByteLength {
                expected: TILE_BYTE_LEN,
                actual: pixels.len(),
            });
        }
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_for_layer(key.layer);
        let page_texture = self
            .rasters
            .get(&key.layer)
            .ok_or(LayerUploadError::UnknownLayer(key.layer))?
            .tile
            .texture
            .clone();
        let (origin_x, origin_y) = key.pixel_origin();
        let doc_width = i64::from(self.document_size[0]);
        let doc_height = i64::from(self.document_size[1]);
        let destination_x = origin_x.max(0);
        let destination_y = origin_y.max(0);
        let end_x = (origin_x + i64::from(TILE_EDGE)).min(doc_width);
        let end_y = (origin_y + i64::from(TILE_EDGE)).min(doc_height);

        if tile_requires_sparse(key.coordinate(), self.document_size) {
            let source =
                tile.map_or_else(|| nonempty_bytes(pixels), |tile| Some(tile.shared_pixels()));
            self.retain_sparse_ink(key, source);
            if let Some(surface) = self.sparse_atlas.surface(SparseSurfaceKey::Raster(key)) {
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &surface.tile.texture,
                        mip_level: 0,
                        origin: surface.tile.copy_origin,
                        aspect: wgpu::TextureAspect::All,
                    },
                    pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(TILE_EDGE * RGBA8_BYTES_PER_PIXEL),
                        rows_per_image: Some(TILE_EDGE),
                    },
                    wgpu::Extent3d {
                        width: TILE_EDGE,
                        height: TILE_EDGE,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        if destination_x < end_x && destination_y < end_y {
            let source_x = usize::try_from(destination_x - origin_x).expect("clipped source x");
            let source_y = usize::try_from(destination_y - origin_y).expect("clipped source y");
            let source_offset = (source_y * usize::try_from(TILE_EDGE).expect("tile edge")
                + source_x)
                * usize::try_from(RGBA8_BYTES_PER_PIXEL).expect("rgba stride");
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &page_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: u32::try_from(destination_x).expect("non-negative destination x"),
                        y: u32::try_from(destination_y).expect("non-negative destination y"),
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &pixels[source_offset..],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(TILE_EDGE * RGBA8_BYTES_PER_PIXEL),
                    rows_per_image: Some(TILE_EDGE),
                },
                wgpu::Extent3d {
                    width: u32::try_from(end_x - destination_x).expect("clipped width"),
                    height: u32::try_from(end_y - destination_y).expect("clipped height"),
                    depth_or_array_layers: 1,
                },
            );
        }
        self.invalidate_raster_tile(key.layer, key.coordinate())
    }

    /// Updates disposable R8 coverage without changing the image plane.
    /// # Errors
    /// Rejects unknown masks, invalid mip levels and excess coverage residency.
    pub fn upload_mask_tile(
        &mut self,
        key: nyatidraw_tiles::CoverageTileKey,
        tile: &nyatidraw_tiles::CoverageTileObject,
    ) -> Result<(), LayerUploadError> {
        let owner = mask_owner(self.tree.root(), key.mask)
            .ok_or(LayerUploadError::UnknownLayer(LayerId(key.mask.0)))?;
        if key.mip != 0 {
            return Err(LayerUploadError::UnsupportedMip(key.mip));
        }
        if !self.mask_tiles.contains_key(&key)
            && (self.mask_tiles.len() + 1).saturating_mul(nyatidraw_tiles::COVERAGE_TILE_BYTE_LEN)
                > masks::MAX_MASK_BYTES
        {
            return Err(LayerUploadError::SparseAtlasExhausted);
        }
        self.end_artwork_move();
        self.mask_tiles.insert(key, tile.shared_pixels());
        self.invalidate_raster_tile(owner, key.coordinate())
    }

    /// Replaces all disposable coverage after history/frame adoption.
    /// # Errors
    /// Applies the same residency and ownership checks as tile upload.
    pub fn replace_mask_tiles(
        &mut self,
        snapshot: &nyatidraw_tiles::TileSnapshot,
    ) -> Result<(), LayerUploadError> {
        self.end_artwork_move();
        let owned = self.tree.mask_ids();
        let count = snapshot
            .coverage_iter()
            .filter(|(key, _)| owned.contains(&key.mask))
            .count();
        if count.saturating_mul(nyatidraw_tiles::COVERAGE_TILE_BYTE_LEN) > masks::MAX_MASK_BYTES {
            return Err(LayerUploadError::SparseAtlasExhausted);
        }
        if let Some((key, _)) = snapshot
            .coverage_iter()
            .find(|(key, _)| owned.contains(&key.mask) && key.mip != 0)
        {
            return Err(LayerUploadError::UnsupportedMip(key.mip));
        }
        self.mask_surfaces.clear();
        self.mask_tiles = snapshot
            .coverage_iter()
            .filter(|(key, _)| owned.contains(&key.mask))
            .map(|(key, tile)| (key, tile.shared_pixels()))
            .collect();
        self.page_cache.clear();
        self.sparse_cache.clear();
        self.workspace_projection = None;
        self.page_mips_dirty = true;
        Ok(())
    }

    /// # Errors
    ///
    /// Rejects an unknown raster, a byte-length mismatch, or a layer-tree
    /// invalidation failure.
    ///
    /// # Panics
    ///
    /// Panics only if a device-supported document dimension cannot be reduced
    /// to the layer model's signed tile coordinate.
    pub fn upload_layer_rgba8(
        &mut self,
        layer: LayerId,
        pixels: &[u8],
    ) -> Result<(), LayerUploadError> {
        if self
            .live_stroke
            .as_ref()
            .is_some_and(|stroke| stroke.token.layer == layer)
        {
            return Err(LayerUploadError::LiveStrokeActive(
                self.live_stroke.as_ref().expect("checked above").token,
            ));
        }
        let expected =
            rgba8_len(self.document_size).ok_or(LayerUploadError::InvalidByteLength {
                expected: usize::MAX,
                actual: pixels.len(),
            })?;
        if pixels.len() != expected {
            return Err(LayerUploadError::InvalidByteLength {
                expected,
                actual: pixels.len(),
            });
        }
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_for_layer(layer);
        let surface = self
            .rasters
            .get(&layer)
            .ok_or(LayerUploadError::UnknownLayer(layer))?;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &surface.tile.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.document_size[0] * RGBA8_BYTES_PER_PIXEL),
                rows_per_image: Some(self.document_size[1]),
            },
            wgpu::Extent3d {
                width: self.document_size[0],
                height: self.document_size[1],
                depth_or_array_layers: 1,
            },
        );
        let tiles_x = self.document_size[0].div_ceil(TILE_EDGE);
        let tiles_y = self.document_size[1].div_ceil(TILE_EDGE);
        for y in 0..tiles_y {
            for x in 0..tiles_x {
                self.invalidate_raster_tile(
                    layer,
                    TileCoordinate {
                        mip: 0,
                        x: i32::try_from(x).expect("document tile x fits i32"),
                        y: i32::try_from(y).expect("document tile y fits i32"),
                    },
                )?;
            }
        }
        Ok(())
    }

    /// # Errors
    ///
    /// Returns the document model's validation error for an invalid node.
    pub fn set_visibility(
        &mut self,
        node: LayerTreeNodeId,
        visible: bool,
    ) -> Result<(), LayerTreeError> {
        let invalidation = self.tree.set_visibility(node, visible)?;
        self.invalidate_composites(&invalidation);
        Ok(())
    }

    /// # Errors
    ///
    /// Returns the document model's validation error for an invalid node.
    pub fn set_opacity(
        &mut self,
        node: LayerTreeNodeId,
        opacity_u16: u16,
    ) -> Result<(), LayerTreeError> {
        let invalidation = self.tree.set_opacity(node, opacity_u16)?;
        self.invalidate_composites(&invalidation);
        Ok(())
    }

    /// Changes only composite metadata; raw working textures remain reusable.
    /// # Errors
    /// Rejects missing rasters through the document model.
    pub fn set_color_effect(
        &mut self,
        layer: LayerId,
        effect: Option<LayerColorEffect>,
    ) -> Result<(), LayerTreeError> {
        let invalidation = self.tree.set_color_effect(layer, effect)?;
        self.invalidate_composites(&invalidation);
        Ok(())
    }

    /// # Errors
    ///
    /// Returns the document model's validation error for an invalid node/name.
    pub fn rename(&mut self, node: LayerTreeNodeId, name: &str) -> Result<(), LayerTreeError> {
        self.tree.rename(node, name)?;
        Ok(())
    }

    /// # Errors
    ///
    /// Returns the document model's failure-atomic reorder validation error.
    pub fn reorder(
        &mut self,
        node: LayerTreeNodeId,
        new_parent: GroupId,
        index: usize,
    ) -> Result<(), LayerTreeError> {
        let invalidation = self.tree.reorder(node, new_parent, index)?;
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_preview();
        self.invalidate_composites(&invalidation);
        Ok(())
    }

    /// Inserts an empty raster/group and allocates its disposable GPU surface.
    /// The document tree remains authoritative; the newly allocated texture is
    /// transparent and can be reconstructed from durable CPU tiles.
    ///
    /// # Errors
    ///
    /// Returns a tree validation error or rejects a page-surface allocation
    /// that would exceed the temporary Sprint 3 scene budget.
    pub fn insert_empty_node(
        &mut self,
        parent: GroupId,
        index: usize,
        node: LayerTreeNode,
    ) -> Result<(), CompositeRenderError> {
        let slots = self.slots_after_insert(parent, index, &node)?;
        self.end_artwork_move();
        self.end_adjustment_preview();
        self.end_affine_preview();
        if slots < self.sparse_atlas.slot_count {
            self.reset_workspace_cache(slots);
        }
        let node_id = node.id();
        let invalidation = self
            .tree
            .insert(parent, index, node)
            .map_err(CompositeRenderError::LayerTree)?;
        let tile = create_document_texture(
            &self.device,
            &self.queue,
            self.document_size,
            match node_id {
                LayerTreeNodeId::Raster(_) => "nayati-added-raster-layer",
                LayerTreeNodeId::Group(_) => "nayati-added-group-composite",
            },
        );
        let surface = CompositeSurface::new(tile, &self.device, &self.source_layout);
        match node_id {
            LayerTreeNodeId::Raster(id) => {
                self.rasters.insert(id, surface);
            }
            LayerTreeNodeId::Group(id) => {
                self.groups.insert(id, surface);
            }
        }
        self.invalidate_composites(&invalidation);
        Ok(())
    }

    /// Performs the failure checks for [`Self::insert_empty_node`] without
    /// changing renderer or document state.
    ///
    /// # Errors
    ///
    /// Returns the same deterministic validation and allocation errors as the
    /// corresponding insertion.
    pub fn validate_empty_node_insert(
        &self,
        parent: GroupId,
        index: usize,
        node: &LayerTreeNode,
    ) -> Result<(), CompositeRenderError> {
        self.slots_after_insert(parent, index, node).map(|_| ())
    }

    fn slots_after_insert(
        &self,
        parent: GroupId,
        index: usize,
        node: &LayerTreeNode,
    ) -> Result<u32, CompositeRenderError> {
        let mut candidate = self.tree.clone();
        candidate
            .insert(parent, index, node.clone())
            .map_err(CompositeRenderError::LayerTree)?;
        let slots = u32::try_from(self.replacement_atlas_slots(&candidate)?)
            .map_err(|_| CompositeRenderError::SparseAtlasExhausted)?;
        if slots < self.sparse_atlas.slot_count && !self.sparse_preview_tiles.is_empty() {
            return Err(CompositeRenderError::SparseAtlasExhausted);
        }
        Ok(slots)
    }

    fn prune_sparse_coordinate(&mut self, coordinate: TileCoordinate) {
        if !self.sparse_coordinates.contains(&coordinate) {
            return;
        }
        for &layer in self.rasters.keys() {
            let key = TileKey {
                layer,
                mip: 0,
                x: coordinate.x,
                y: coordinate.y,
            };
            if self.sparse_preview_tiles.contains(&key)
                || self
                    .live_stroke
                    .as_ref()
                    .is_some_and(|stroke| stroke.dirty_tiles.contains(&key))
                || self
                    .sparse_closed_tiles
                    .get(&key)
                    .is_some_and(|tile| has_off_page_ink(coordinate, self.document_size, tile))
            {
                return;
            }
        }
        self.sparse_coordinates.remove(&coordinate);
        // Writes and rollbacks already mark damage. Retiring a transparent tile
        // changes the projected sum only if its filter also sampled page ink.
        if tile_region(coordinate, self.document_size).is_some() {
            self.invalidate_workspace_tile(coordinate);
        }
    }

    fn fit_workspace_cache(&mut self, transient_bytes: u64) -> bool {
        let [width, height] = self.document_size.map(u64::from);
        let pages = (self.rasters.len() + self.groups.len() + 1) as u64;
        let used =
            width * height * u64::from(RGBA8_BYTES_PER_PIXEL) * pages + COMPOSITE_FIXED_BYTES;
        let slots = sparse_slots(&self.device, used.saturating_add(transient_bytes));
        let current = self.sparse_atlas.slot_count;
        if slots == current || (transient_bytes > 0 && slots > current) {
            return true;
        }
        // Never evict a live backup or ink awaiting its durable copy.
        if self.live_stroke.is_some()
            || !self.sparse_preview_tiles.is_empty()
            || (slots as usize) < self.rasters.len() + self.groups.len()
        {
            return slots >= current;
        }
        self.reset_workspace_cache(slots);
        true
    }

    fn reset_workspace_cache(&mut self, slots: u32) {
        self.sparse_atlas = SparseAtlas::new(&self.device, slots);
        self.sparse_cache.clear();
    }

    fn protected_sparse_surfaces(&self) -> BTreeSet<SparseSurfaceKey> {
        let mut protected: BTreeSet<_> = self
            .sparse_preview_tiles
            .iter()
            .copied()
            .map(SparseSurfaceKey::Raster)
            .collect();
        if let Some(active) = &self.live_stroke {
            protected.extend(
                active
                    .dirty_tiles
                    .iter()
                    .copied()
                    .filter(|key| tile_requires_sparse(key.coordinate(), self.document_size))
                    .map(SparseSurfaceKey::Raster),
            );
            protected.extend(
                active
                    .dirty_tiles
                    .iter()
                    .copied()
                    .filter(|key| tile_requires_sparse(key.coordinate(), self.document_size))
                    .map(SparseSurfaceKey::LiveBackup),
            );
        }
        protected
    }

    fn handle_sparse_eviction(&mut self, evicted: Option<SparseSurfaceKey>) -> Result<(), ()> {
        match evicted {
            Some(SparseSurfaceKey::Group(key)) => {
                self.sparse_cache.remove(key);
            }
            Some(SparseSurfaceKey::Raster(key)) => {
                let invalidation = self
                    .tree
                    .invalidate_raster_tile(key.layer, key.coordinate())
                    .map_err(|_| ())?;
                // Atlas residency loss does not invalidate an independently
                // completed page texture at the same document coordinate.
                self.sparse_cache.apply_invalidation(&invalidation);
            }
            Some(SparseSurfaceKey::LiveBackup(_)) | None => {}
        }
        Ok(())
    }

    fn backup_sparse_live_tile(
        &mut self,
        key: TileKey,
        protected: &BTreeSet<SparseSurfaceKey>,
    ) -> Result<(), ()> {
        let (_, evicted) = self.sparse_atlas.allocate(
            &self.device,
            &self.source_layout,
            SparseSurfaceKey::LiveBackup(key),
            protected,
        )?;
        self.handle_sparse_eviction(evicted)?;
        let source = self
            .sparse_atlas
            .surface(SparseSurfaceKey::Raster(key))
            .ok_or(())?;
        let source_texture = source.tile.texture.clone();
        let source_origin = source.tile.copy_origin;
        let backup = self
            .sparse_atlas
            .surface(SparseSurfaceKey::LiveBackup(key))
            .ok_or(())?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nayati-sparse-live-stroke-backup-copy"),
            });
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &source_texture,
                mip_level: 0,
                origin: source_origin,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &backup.tile.texture,
                mip_level: 0,
                origin: backup.tile.copy_origin,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: TILE_EDGE,
                height: TILE_EDGE,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    fn restore_sparse_live_tile(&self, key: TileKey) -> Result<(), ()> {
        let backup = self
            .sparse_atlas
            .surface(SparseSurfaceKey::LiveBackup(key))
            .ok_or(())?;
        let backup_texture = backup.tile.texture.clone();
        let backup_origin = backup.tile.copy_origin;
        let destination = self
            .sparse_atlas
            .surface(SparseSurfaceKey::Raster(key))
            .ok_or(())?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nayati-sparse-live-stroke-cancel-restore"),
            });
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &backup_texture,
                mip_level: 0,
                origin: backup_origin,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &destination.tile.texture,
                mip_level: 0,
                origin: destination.tile.copy_origin,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: TILE_EDGE,
                height: TILE_EDGE,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    fn ensure_sparse_raster(
        &mut self,
        key: TileKey,
        protected: &BTreeSet<SparseSurfaceKey>,
    ) -> Result<(), ()> {
        if self
            .sparse_atlas
            .surface_mut(SparseSurfaceKey::Raster(key))
            .is_some()
        {
            return Ok(());
        }
        let (_, evicted) = self.sparse_atlas.allocate(
            &self.device,
            &self.source_layout,
            SparseSurfaceKey::Raster(key),
            protected,
        )?;
        self.handle_sparse_eviction(evicted)?;
        let pixels = self
            .sparse_closed_tiles
            .get(&key)
            .map_or(EMPTY_TILE.as_slice(), AsRef::as_ref);
        let surface = self
            .sparse_atlas
            .surface(SparseSurfaceKey::Raster(key))
            .expect("allocated sparse raster is resident");
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &surface.tile.texture,
                mip_level: 0,
                origin: surface.tile.copy_origin,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(TILE_EDGE * RGBA8_BYTES_PER_PIXEL),
                rows_per_image: Some(TILE_EDGE),
            },
            wgpu::Extent3d {
                width: TILE_EDGE,
                height: TILE_EDGE,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    fn child_visible(&self, child: &LayerTreeNode) -> bool {
        self.solo_scope.as_ref().map_or_else(
            || match child {
                LayerTreeNode::Raster(layer) => layer.visible,
                LayerTreeNode::Group(group) => group.visible,
            },
            |scope| scope.contains(&child.id()),
        )
    }
    fn sparse_group_has_content(&self, group: &GroupNode, coordinate: TileCoordinate) -> bool {
        layer_stacks(group).any(|stack| {
            self.child_visible(stack.base)
                && node_opacity(stack.base) != 0
                && self.sparse_node_has_content(stack.base, coordinate)
        })
    }
    fn sparse_raster_has_original(&self, key: TileKey) -> bool {
        self.sparse_closed_tiles.contains_key(&key)
            || self.sparse_preview_tiles.contains(&key)
            || self
                .live_stroke
                .as_ref()
                .is_some_and(|stroke| stroke.dirty_tiles.contains(&key))
    }

    fn sparse_node_has_content(&self, node: &LayerTreeNode, coordinate: TileCoordinate) -> bool {
        match node {
            LayerTreeNode::Raster(layer) => {
                let key = TileKey {
                    layer: layer.id,
                    mip: 0,
                    x: coordinate.x,
                    y: coordinate.y,
                };
                self.sparse_raster_has_original(key)
                    || self.adjustment_touches(layer.id, coordinate)
                    || self.move_touches(layer.id, coordinate)
                    || self
                        .affine_preview
                        .as_ref()
                        .is_some_and(|preview| preview.touches(layer.id, coordinate))
            }
            LayerTreeNode::Group(group) => self.sparse_group_has_content(group, coordinate),
        }
    }
    fn ensure_sparse_group_tile(
        &mut self,
        group_id: GroupId,
        coordinate: TileCoordinate,
        protected: &BTreeSet<SparseSurfaceKey>,
    ) -> Result<u64, CompositeRenderError> {
        let key = CompositeTileKey {
            group: group_id,
            tile: coordinate,
        };
        if self.sparse_cache.get(key).is_some()
            && self
                .sparse_atlas
                .surface_mut(SparseSurfaceKey::Group(key))
                .is_some()
        {
            return Ok(0);
        }
        let group = find_group(self.tree.root(), group_id)
            .cloned()
            .ok_or(CompositeRenderError::UnknownGroup(group_id))?;
        let mut rebuilt = 1_u64;
        // Finish children before reusing the scratch targets for this parent.
        for stack in layer_stacks(&group) {
            if !self.child_visible(stack.base)
                || node_opacity(stack.base) == 0
                || !self.sparse_node_has_content(stack.base, coordinate)
            {
                continue;
            }
            for child in std::iter::once(stack.base).chain(stack.clips.iter()) {
                if !self.child_visible(child) || !self.sparse_node_has_content(child, coordinate) {
                    continue;
                }
                match child {
                    LayerTreeNode::Raster(layer) => {
                        let key = TileKey {
                            layer: layer.id,
                            mip: 0,
                            x: coordinate.x,
                            y: coordinate.y,
                        };
                        if self.sparse_raster_has_original(key) {
                            self.ensure_sparse_raster(key, protected)
                                .map_err(|()| CompositeRenderError::SparseAtlasExhausted)?;
                        }
                    }
                    LayerTreeNode::Group(group) => {
                        rebuilt = rebuilt.saturating_add(
                            self.ensure_sparse_group_tile(group.id, coordinate, protected)?,
                        );
                    }
                }
            }
        }
        let (_, evicted) = self
            .sparse_atlas
            .allocate(
                &self.device,
                &self.source_layout,
                SparseSurfaceKey::Group(key),
                protected,
            )
            .map_err(|()| CompositeRenderError::SparseAtlasExhausted)?;
        self.handle_sparse_eviction(evicted)
            .map_err(|()| CompositeRenderError::SparseAtlasExhausted)?;
        self.composite_stack_tile(&group, coordinate, true)?;
        if group_id == self.tree.root_id() {
            let surface = self
                .sparse_atlas
                .surface(SparseSurfaceKey::Group(key))
                .ok_or(CompositeRenderError::SparseAtlasExhausted)?;
            self.area_reducer.rebuild(
                &self.device,
                &self.queue,
                &self.source_layout,
                &surface.tile.texture,
                surface.tile.copy_origin.z,
            );
        }
        self.sparse_cache.insert(key, ());
        Ok(rebuilt)
    }

    fn sparse_composite_dependencies(
        &self,
        group: &GroupNode,
        coordinate: TileCoordinate,
        required: &mut BTreeSet<SparseSurfaceKey>,
    ) {
        required.insert(SparseSurfaceKey::Group(CompositeTileKey {
            group: group.id,
            tile: coordinate,
        }));
        for stack in layer_stacks(group) {
            if !self.child_visible(stack.base)
                || node_opacity(stack.base) == 0
                || !self.sparse_node_has_content(stack.base, coordinate)
            {
                continue;
            }
            for child in std::iter::once(stack.base).chain(stack.clips.iter()) {
                if !self.child_visible(child) || !self.sparse_node_has_content(child, coordinate) {
                    continue;
                }
                match child {
                    LayerTreeNode::Raster(layer) => {
                        let key = TileKey {
                            layer: layer.id,
                            mip: 0,
                            x: coordinate.x,
                            y: coordinate.y,
                        };
                        if self.sparse_raster_has_original(key) {
                            required.insert(SparseSurfaceKey::Raster(key));
                        }
                    }
                    LayerTreeNode::Group(group) => {
                        self.sparse_composite_dependencies(group, coordinate, required);
                    }
                }
            }
        }
    }

    fn visible_workspace_tiles(
        &self,
        viewport: ViewportTransform,
        region: Scissor,
    ) -> Vec<TileCoordinate> {
        let affine = self
            .affine_preview
            .iter()
            .flat_map(|preview| preview.sparse_tiles(self.document_size));
        let adjustment = self
            .adjustment_preview
            .iter()
            .flat_map(|preview| preview.keys.iter())
            .map(|key| key.coordinate())
            .filter(|&tile| tile_requires_sparse(tile, self.document_size));
        let movement = self
            .move_preview
            .iter()
            .flat_map(|preview| preview.sparse_tiles(self.document_size));
        region.visible_tiles(
            viewport,
            &self.sparse_coordinates,
            affine.chain(adjustment).chain(movement),
        )
    }

    fn project_workspace(
        &mut self,
        viewport: ViewportTransform,
        stats: &mut CompositeRenderStats,
    ) -> Result<(), CompositeRenderError> {
        if self.sparse_coordinates.is_empty()
            && self.affine_preview.is_none()
            && self.adjustment_preview.is_none()
            && self.move_preview.is_none()
        {
            self.workspace_projection = None;
            return Ok(());
        }
        let full = Scissor::full(viewport);
        // A failed batch must not leave a partially updated sum marked as reusable.
        let region = self
            .workspace_projection
            .take()
            .map_or(Some(full), |projection| projection.repaint(viewport));
        if let Some(region) = region {
            let tiles = self.visible_workspace_tiles(viewport, region);
            if tiles.is_empty() && region == full {
                return Ok(());
            }
            self.clear_workspace_accumulation((region != full).then_some(region));
            self.render_sparse_workspace(viewport, region, &tiles, stats)?;
        }
        self.workspace_projection = Some(workspace::Projection::clean(viewport));
        self.resolve_workspace();
        Ok(())
    }

    fn render_sparse_workspace(
        &mut self,
        viewport: ViewportTransform,
        region: Scissor,
        coordinates: &[TileCoordinate],
        stats: &mut CompositeRenderStats,
    ) -> Result<(), CompositeRenderError> {
        let affine = viewport_uniform_values(viewport, self.document_size)?;
        let pinned = self.protected_sparse_surfaces();
        let mut start = 0;
        while start < coordinates.len() {
            let mut protected = pinned.clone();
            let mut end = start;
            for &coordinate in &coordinates[start..] {
                let mut required = BTreeSet::new();
                self.sparse_composite_dependencies(self.tree.root(), coordinate, &mut required);
                if !protect_sparse_batch(&mut protected, &required, self.sparse_atlas.slots.len()) {
                    break;
                }
                end += 1;
            }
            if end == start {
                return Err(CompositeRenderError::SparseAtlasExhausted);
            }
            let batch = &coordinates[start..end];
            for &coordinate in batch {
                stats.group_tiles_rebuilt =
                    stats
                        .group_tiles_rebuilt
                        .saturating_add(self.ensure_sparse_group_tile(
                            self.tree.root_id(),
                            coordinate,
                            &protected,
                        )?);
            }
            self.workspace_params
                .ensure_capacity(&self.device, batch.len());
            self.workspace_params.write(&self.queue, affine, batch);
            let display = self
                .workspace_accumulation
                .as_ref()
                .expect("accumulation ensured before sparse rendering");
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("nyatidraw-workspace-batch"),
                });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("nayati-workspace-tile-display-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &display.tile.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    ..Default::default()
                });
                region.apply(&mut pass);
                pass.set_pipeline(&self.workspace_pipeline);
                for (index, &coordinate) in batch.iter().enumerate() {
                    let root = self
                        .sparse_atlas
                        .surface(SparseSurfaceKey::Group(CompositeTileKey {
                            group: self.tree.root_id(),
                            tile: coordinate,
                        }))
                        .ok_or(CompositeRenderError::SparseAtlasExhausted)?;
                    pass.set_bind_group(0, &root.presentation_bind_group, &[]);
                    pass.set_bind_group(
                        1,
                        &self.workspace_params.bind_group,
                        &[self.workspace_params.dynamic_offset(index)?],
                    );
                    pass.draw(0..6, 0..1);
                }
            }
            // Submit before the next batch can overwrite an atlas slot or its uniforms.
            self.queue.submit([encoder.finish()]);
            stats.display_passes = stats.display_passes.saturating_add(1);
            start = end;
        }
        Ok(())
    }

    /// Reuses group/tile caches, then projects the final root into the viewport.
    /// Minification first completes the page root and refreshes dirty display mips.
    ///
    /// # Errors
    ///
    /// Rejects an invalid/mismatched viewport or an inconsistent renderer
    /// scene. The previous document textures and cache remain owned.
    ///
    /// # Panics
    ///
    /// Panics only if the just-created display texture is unexpectedly absent.
    #[allow(clippy::too_many_lines)]
    pub fn render_viewport(
        &mut self,
        viewport: ViewportTransform,
    ) -> Result<CompositeRenderStats, CompositeRenderError> {
        viewport
            .validate()
            .map_err(CompositeRenderError::InvalidViewport)?;
        self.ensure_display(viewport.physical_size);

        self.solo_scope = self
            .solo_node
            .map(|node| composition_scope_nodes(self.tree.root(), CompositionScope::Solo(node)));
        let mut stats = CompositeRenderStats::default();
        let minifying = viewport.zoom * viewport.dpi_scale < 1.0;
        let page_coordinates = if minifying {
            page_tile_coordinates(self.document_size)
        } else {
            visible_tile_coordinates(viewport, self.document_size)
        };
        for coordinate in page_coordinates {
            stats.group_tiles_rebuilt = stats
                .group_tiles_rebuilt
                .saturating_add(self.ensure_group_tile(self.tree.root_id(), coordinate)?);
        }
        self.write_viewport_uniform(viewport)?;

        if minifying {
            self.refresh_page_mips();
        }
        let display = self.display.as_ref().expect("display ensured above");
        let root = self
            .groups
            .get(&self.tree.root_id())
            .ok_or(CompositeRenderError::UnknownGroup(self.tree.root_id()))?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nayati-viewport-display"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nayati-viewport-display-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &display.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&self.viewport_pipeline);
            pass.set_bind_group(0, &root.presentation_bind_group, &[]);
            pass.set_bind_group(1, &self.viewport_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.project_workspace(viewport, &mut stats)?;
        let display = self.display.as_ref().expect("display ensured above");
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-viewport-overlays"),
            });
        if self.selection_overlay.dimensions().is_some() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nyatidraw-selection-overlay"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &display.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&self.selection_pipeline);
            pass.set_bind_group(0, &self.selection_overlay.group, &[]);
            pass.set_bind_group(1, &self.viewport_bind_group, &[]);
            pass.draw(0..3, 0..1);
            stats.display_passes = stats.display_passes.saturating_add(1);
        }
        if self
            .gesture_preview
            .render(&self.queue, &mut encoder, &display.view, viewport)
        {
            stats.display_passes = stats.display_passes.saturating_add(1);
        }
        self.queue.submit([encoder.finish()]);
        stats.display_passes = stats.display_passes.saturating_add(1);
        stats.cache_entries = self
            .page_cache
            .len()
            .saturating_add(self.sparse_cache.len());
        Ok(stats)
    }

    fn invalidate_composites(&mut self, invalidation: &CompositeInvalidation) {
        self.page_cache.apply_invalidation(invalidation);
        self.sparse_cache.apply_invalidation(invalidation);
        if invalidation.all_tiles().next().is_some() {
            self.workspace_projection = None;
        } else {
            for key in invalidation.exact_tiles() {
                self.invalidate_workspace_tile(key.tile);
            }
        }
    }

    fn invalidate_preview_tile(&mut self, groups: &[GroupId], tile: TileCoordinate) {
        for &group in groups {
            let key = CompositeTileKey { group, tile };
            self.page_cache.remove(key);
            self.sparse_cache.remove(key);
        }
        self.invalidate_workspace_tile(tile);
    }

    fn invalidate_workspace_tile(&mut self, tile: TileCoordinate) {
        if let Some(projection) = &mut self.workspace_projection
            && tile_requires_sparse(tile, self.document_size)
        {
            projection.invalidate(tile);
        }
    }

    fn invalidate_raster_tile(
        &mut self,
        layer: LayerId,
        coordinate: TileCoordinate,
    ) -> Result<(), LayerUploadError> {
        let invalidation = self
            .tree
            .invalidate_raster_tile(layer, coordinate)
            .map_err(LayerUploadError::LayerTree)?;
        self.invalidate_composites(&invalidation);
        Ok(())
    }

    fn ensure_display(&mut self, size: [u32; 2]) {
        let changed = self
            .display
            .as_ref()
            .is_none_or(|display| display.width() != size[0] || display.height() != size[1]);
        if changed {
            self.display = Some(create_document_texture(
                &self.device,
                &self.queue,
                size,
                "nayati-viewport-display",
            ));
            self.workspace_accumulation = None;
            self.workspace_projection = None;
        }
    }

    fn clear_workspace_accumulation(&mut self, region: Option<Scissor>) {
        if self.workspace_accumulation.is_none() {
            let Some(display) = &self.display else {
                return;
            };
            self.workspace_accumulation = Some(CompositeSurface::new(
                create_presentation_texture(
                    &self.device,
                    &self.queue,
                    [display.width(), display.height()],
                    "nyatidraw-workspace-accumulation",
                    1,
                    presentation::ACCUMULATION_FORMAT,
                ),
                &self.device,
                &self.source_layout,
            ));
        }
        let Some(surface) = &self.workspace_accumulation else {
            return;
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-workspace-accumulation-clear"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nyatidraw-workspace-accumulation-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface.tile.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if region.is_some() {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        },
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            if let Some(region) = region {
                region.apply(&mut pass);
                pass.set_pipeline(&self.workspace_clear_pipeline);
                pass.draw(0..3, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
    }

    fn resolve_workspace(&self) {
        let (Some(display), Some(accumulation)) = (&self.display, &self.workspace_accumulation)
        else {
            return;
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-workspace-accumulation-resolve"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nyatidraw-workspace-accumulation-resolve"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &display.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&self.workspace_resolve_pipeline);
            pass.set_bind_group(0, &accumulation.source_bind_group, &[]);
            pass.set_bind_group(1, &self.viewport_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
    }

    fn refresh_page_mips(&mut self) {
        if self.page_mips_dirty {
            self.area_reducer.rebuild(
                &self.device,
                &self.queue,
                &self.source_layout,
                &self.groups[&self.tree.root_id()].tile.texture,
                0,
            );
            self.page_mips_dirty = false;
        }
    }

    /// Capture a bounded, area-filtered page without workspace chrome or overlays.
    ///
    /// # Errors
    /// Reports a missing page composite or an invalid readback layout.
    fn stage_navigator(&mut self, longest_edge: u32) -> Result<crate::StagedPlane, String> {
        if longest_edge == 0 {
            return Err("empty navigator".into());
        }
        let root = self.tree.root_id();
        for coordinate in page_tile_coordinates(self.document_size) {
            self.ensure_group_tile(root, coordinate)
                .map_err(|e| format!("{e:?}"))?;
        }
        self.refresh_page_mips();
        let texture = &self
            .groups
            .get(&root)
            .ok_or("missing navigator root")?
            .tile
            .texture;
        let mut size = self.document_size;
        let mut level = 0;
        while size[0].max(size[1]) > longest_edge && level + 1 < texture.mip_level_count() {
            level += 1;
            size = size.map(|side| (side / 2).max(1));
        }
        crate::stage_level(
            &self.device,
            &self.queue,
            texture,
            wgpu::Origin3d::ZERO,
            size,
            level,
        )
        .map_err(|e| format!("{e:?}"))
    }

    fn ensure_group_tile(
        &mut self,
        group_id: GroupId,
        coordinate: TileCoordinate,
    ) -> Result<u64, CompositeRenderError> {
        let key = CompositeTileKey {
            group: group_id,
            tile: coordinate,
        };
        if self.page_cache.get(key).is_some() {
            return Ok(0);
        }
        let group = find_group(self.tree.root(), group_id)
            .cloned()
            .ok_or(CompositeRenderError::UnknownGroup(group_id))?;
        let mut rebuilt = 1_u64;
        for stack in layer_stacks(&group) {
            if !self.child_visible(stack.base) || node_opacity(stack.base) == 0 {
                continue;
            }
            for child in std::iter::once(stack.base).chain(stack.clips.iter()) {
                if self.child_visible(child)
                    && let LayerTreeNode::Group(group) = child
                {
                    rebuilt = rebuilt.saturating_add(self.ensure_group_tile(group.id, coordinate)?);
                }
            }
        }
        self.composite_stack_tile(&group, coordinate, false)?;
        if group_id == self.tree.root_id() {
            self.page_mips_dirty = true;
        }
        self.page_cache.insert(key, ());
        Ok(rebuilt)
    }
    fn stack_input(
        &self,
        node: &LayerTreeNode,
        coordinate: TileCoordinate,
        sparse: bool,
    ) -> StackInput {
        if let LayerTreeNode::Raster(layer) = node
            && self.adjustment_touches(layer.id, coordinate)
        {
            return StackInput::Adjustment(layer.id);
        }
        if let LayerTreeNode::Raster(layer) = node
            && self.move_touches(layer.id, coordinate)
        {
            return StackInput::Translation;
        }
        if let LayerTreeNode::Raster(layer) = node
            && self
                .affine_preview
                .as_ref()
                .is_some_and(|preview| preview.touches(layer.id, coordinate))
        {
            return StackInput::Affine;
        }
        if !sparse {
            return StackInput::Page(node.id());
        }
        let key = match node {
            LayerTreeNode::Raster(layer) => SparseSurfaceKey::Raster(TileKey {
                layer: layer.id,
                mip: 0,
                x: coordinate.x,
                y: coordinate.y,
            }),
            LayerTreeNode::Group(group) => SparseSurfaceKey::Group(CompositeTileKey {
                group: group.id,
                tile: coordinate,
            }),
        };
        if self.sparse_atlas.surface(key).is_some()
            && self.sparse_node_has_content(node, coordinate)
        {
            StackInput::Sparse(key)
        } else {
            StackInput::Transparent
        }
    }
    fn stack_source(&self, input: StackInput) -> Result<&wgpu::BindGroup, CompositeRenderError> {
        match input {
            StackInput::Adjustment(_) => Ok(&self
                .adjustment_pipeline
                .as_ref()
                .expect("adjustment pipeline")
                .tile
                .source_bind_group),
            StackInput::Page(LayerTreeNodeId::Raster(id)) => self
                .rasters
                .get(&id)
                .map(|surface| &surface.source_bind_group)
                .ok_or(CompositeRenderError::MissingRaster(id)),
            StackInput::Page(LayerTreeNodeId::Group(id)) => self
                .groups
                .get(&id)
                .map(|surface| &surface.source_bind_group)
                .ok_or(CompositeRenderError::UnknownGroup(id)),
            StackInput::Sparse(key) => self
                .sparse_atlas
                .surface(key)
                .map(|surface| &surface.source_bind_group)
                .ok_or(CompositeRenderError::SparseAtlasExhausted),
            StackInput::Scratch(index) => Ok(&self.composite_scratch[index].source_bind_group),
            StackInput::Transparent => Ok(&self.composite_scratch[0].source_bind_group),
            StackInput::Translation => Ok(&self
                .move_pipeline
                .as_ref()
                .expect("translation pipeline")
                .image
                .source_bind_group),
            StackInput::Affine => Ok(&self
                .affine_preview
                .as_ref()
                .expect("affine stack input")
                .scratch_binding),
        }
    }
    #[allow(clippy::too_many_lines)]
    fn composite_stack_tile(
        &mut self,
        group: &GroupNode,
        coordinate: TileCoordinate,
        sparse: bool,
    ) -> Result<(), CompositeRenderError> {
        let origin = if sparse {
            [0, 0]
        } else {
            tile_region(coordinate, self.document_size)
                .ok_or(CompositeRenderError::InvalidDocumentSize)?
                .0
        };
        let mut passes = Vec::new();
        let mut accumulated = 0;
        // Membership is resolved on original siblings before visibility.
        for stack in layer_stacks(group) {
            if !self.child_visible(stack.base) || node_opacity(stack.base) == 0 {
                continue;
            }
            let input = self.stack_input(stack.base, coordinate, sparse);
            if matches!(input, StackInput::Transparent) {
                continue;
            }
            let [x, y] = input.source_origin(origin);
            passes.push(StackPass {
                input,
                backdrop: 3,
                target: 2,
                params: stack_parameters(Some(stack.base), [65535, STACK_COPY, x, y]),
            });
            let mut current_stack = 2;
            for clip in stack.clips {
                if !self.child_visible(clip) || node_opacity(clip) == 0 {
                    continue;
                }
                let input = self.stack_input(clip, coordinate, sparse);
                if matches!(input, StackInput::Transparent) {
                    continue;
                }
                let [x, y] = input.source_origin(origin);
                let next = 5 - current_stack;
                passes.push(StackPass {
                    input,
                    backdrop: current_stack,
                    target: next,
                    params: stack_parameters(
                        Some(clip),
                        [
                            u32::from(node_opacity(clip)),
                            blend_operation(clip) | STACK_SOURCE_ATOP,
                            x,
                            y,
                        ],
                    ),
                });
                current_stack = next;
            }
            let next = 1 - accumulated;
            passes.push(StackPass {
                input: StackInput::Scratch(current_stack),
                backdrop: accumulated,
                target: next,
                params: stack_parameters(
                    None,
                    [
                        u32::from(node_opacity(stack.base)),
                        blend_operation(stack.base),
                        0,
                        0,
                    ],
                ),
            });
            accumulated = next;
        }
        let mut coverage = Vec::new();
        let mut live_masks = Vec::new();
        let mut moving = false;
        for operation in &mut passes {
            if matches!(operation.input, StackInput::Translation) {
                moving = true;
                if let Some(preview) = &self.move_preview
                    && preview.masked
                {
                    let offset = u32::try_from(coverage.len() / 4)
                        .map_err(|_| CompositeRenderError::TooManyChildren)?;
                    if offset > 0x003f_ffff {
                        return Err(CompositeRenderError::TooManyChildren);
                    }
                    operation.params[7] = 0xc000_0001 | (offset << 8);
                    live_masks.push((
                        coverage.len() as u64,
                        &self
                            .move_pipeline
                            .as_ref()
                            .expect("translation pipeline")
                            .mask,
                    ));
                    coverage.resize(coverage.len() + masks::PADDED_BYTES, 0);
                }
                continue;
            }
            let owner = match operation.input {
                StackInput::Adjustment(layer)
                | StackInput::Page(LayerTreeNodeId::Raster(layer))
                | StackInput::Sparse(SparseSurfaceKey::Raster(TileKey { layer, .. })) => {
                    Some(layer)
                }
                _ => None,
            };
            let Some(mask) = owner
                .and_then(|layer| self.tree.raster(layer))
                .and_then(|layer| layer.mask)
                .filter(|mask| mask.enabled)
            else {
                continue;
            };
            operation.params[7] = 0x8000_0000 | u32::from(mask.default_coverage);
            let key = nyatidraw_tiles::CoverageTileKey {
                mask: mask.id,
                mip: 0,
                x: coordinate.x,
                y: coordinate.y,
            };
            let offset = u32::try_from(coverage.len() / 4)
                .map_err(|_| CompositeRenderError::TooManyChildren)?;
            if offset > 0x003f_ffff {
                return Err(CompositeRenderError::TooManyChildren);
            }
            if let Some(tile) = self.mask_surfaces.get(&key) {
                let len = coverage.len();
                live_masks.push((len as u64, &tile.texture));
                coverage.resize(len + masks::PADDED_BYTES, 0);
                operation.params[7] = 0xc000_0001 | (offset << 8);
            } else if let Some(tile) = self.mask_tiles.get(&key) {
                operation.params[7] = 0xc000_0000 | (offset << 8);
                coverage.extend_from_slice(tile);
            }
        }
        self.mask_buffers
            .write(&self.device, &self.queue, &coverage)?;
        self.opacity
            .ensure_capacity(&self.device, &self.opacity_layout, passes.len());
        self.opacity.write(
            &self.queue,
            &passes.iter().map(|pass| pass.params).collect::<Vec<_>>(),
        );
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-isolated-clipping-stack-tile"),
            });
        if moving {
            self.render_moved_tile(&mut encoder, coordinate);
        }
        if passes
            .iter()
            .any(|pass| matches!(pass.input, StackInput::Adjustment(_)))
        {
            self.copy_adjusted_tile(&mut encoder, coordinate);
        }
        for (offset, texture) in live_masks {
            masks::copy_mask(&mut encoder, texture, &self.mask_buffers.coverage, offset);
        }
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nyatidraw-stack-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.composite_scratch[0].tile.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
        }
        if passes
            .iter()
            .any(|pass| matches!(pass.input, StackInput::Affine))
        {
            self.render_affine_tile(&mut encoder, coordinate, sparse);
        }
        for (index, operation) in passes.iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nyatidraw-stack-integer-composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.composite_scratch[operation.target].tile.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&self.composite_pipeline);
            pass.set_bind_group(3, &self.mask_buffers.binding, &[]);
            pass.set_bind_group(0, self.stack_source(operation.input)?, &[]);
            pass.set_bind_group(
                1,
                &self.composite_scratch[operation.backdrop].source_bind_group,
                &[],
            );
            pass.set_bind_group(
                2,
                &self.opacity.bind_group,
                &[self.opacity.dynamic_offset(index)?],
            );
            pass.draw(0..3, 0..1);
        }
        let (target, destination, extent) = if sparse {
            let target = self
                .sparse_atlas
                .surface(SparseSurfaceKey::Group(CompositeTileKey {
                    group: group.id,
                    tile: coordinate,
                }))
                .ok_or(CompositeRenderError::SparseAtlasExhausted)?;
            (
                &target.tile.texture,
                target.tile.copy_origin,
                [TILE_EDGE; 2],
            )
        } else {
            let surface = self
                .groups
                .get(&group.id)
                .ok_or(CompositeRenderError::UnknownGroup(group.id))?;
            let (origin, extent) = tile_region(coordinate, self.document_size)
                .ok_or(CompositeRenderError::InvalidDocumentSize)?;
            (
                &surface.tile.texture,
                wgpu::Origin3d {
                    x: origin[0],
                    y: origin[1],
                    z: 0,
                },
                extent,
            )
        };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.composite_scratch[accumulated].tile.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: destination,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: extent[0],
                height: extent[1],
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Opaque sRGB display colors; identical colors produce a solid workspace.
    #[allow(clippy::cast_possible_truncation)]
    pub fn set_workspace_background(&mut self, colors: [[u8; 3]; 2]) {
        self.workspace_background = colors.map(|color| {
            color.map(|channel| {
                nyatidraw_tiles::color::srgb_to_linear(f64::from(channel) / 255.0) as f32
            })
        });
    }

    fn write_viewport_uniform(
        &self,
        viewport: ViewportTransform,
    ) -> Result<(), CompositeRenderError> {
        if viewport.physical_size
            != self
                .display
                .as_ref()
                .map_or([0, 0], |display| [display.width(), display.height()])
        {
            return Err(CompositeRenderError::ViewportSizeMismatch);
        }
        let mut values = [0.0; 20];
        values[..12].copy_from_slice(&viewport_uniform_values(viewport, self.document_size)?);
        values[12..15].copy_from_slice(&self.workspace_background[0]);
        values[16..19].copy_from_slice(&self.workspace_background[1]);
        self.queue
            .write_buffer(&self.viewport_uniform, 0, &encode_f32s(&values));
        Ok(())
    }
}

fn create_source_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("nayati-composite-source-layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    })
}

fn create_opacity_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("nayati-composite-opacity-layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: NonZeroU64::new(UNIFORM_VALUE_BYTES as u64),
            },
            count: None,
        }],
    })
}

fn create_composite_pipeline(
    device: &wgpu::Device,
    source_layout: &wgpu::BindGroupLayout,
    opacity_layout: &wgpu::BindGroupLayout,
    color_transfer_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("nayati-composite-shader"),
        source: wgpu::ShaderSource::Wgsl(
            concat!(
                include_str!("blend.wgsl"),
                include_str!("stack_composite.wgsl")
            )
            .into(),
        ),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("nayati-composite-pipeline-layout"),
        bind_group_layouts: &[
            Some(source_layout),
            Some(source_layout),
            Some(opacity_layout),
            Some(color_transfer_layout),
        ],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("nayati-composite-pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vertex_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fragment_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: WORKING_TEXTURE_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_viewport_binding(
    device: &wgpu::Device,
    uniform: &wgpu::Buffer,
) -> (wgpu::BindGroupLayout, wgpu::BindGroup) {
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("nayati-viewport-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(VIEWPORT_UNIFORM_BYTES),
                },
                count: None,
            },
        ],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("nayati-viewport-sampler"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("nayati-viewport-bind-group"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: uniform.as_entire_binding(),
            },
        ],
    });
    (layout, bind_group)
}

fn create_viewport_pipeline(
    device: &wgpu::Device,
    source_layout: &wgpu::BindGroupLayout,
    viewport_layout: &wgpu::BindGroupLayout,
    shader_source: &str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("nayati-viewport-shader"),
        source: wgpu::ShaderSource::Wgsl(shader_source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("nayati-viewport-pipeline-layout"),
        bind_group_layouts: &[Some(source_layout), Some(viewport_layout)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("nayati-viewport-pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vertex_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fragment_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: WORKING_TEXTURE_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_workspace_pipeline(
    device: &wgpu::Device,
    source_layout: &wgpu::BindGroupLayout,
    workspace_layout: &wgpu::BindGroupLayout,
    shader_source: &str,
    format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    create_tile_pipeline(
        device,
        "nayati-workspace-tile",
        [source_layout, workspace_layout],
        shader_source,
        &[Some(wgpu::ColorTargetState {
            format,
            blend: Some(blend),
            write_mask: wgpu::ColorWrites::ALL,
        })],
    )
}

fn create_tile_pipeline<const N: usize>(
    device: &wgpu::Device,
    label: &str,
    layouts: [&wgpu::BindGroupLayout; N],
    shader_source: &str,
    targets: &[Option<wgpu::ColorTargetState>],
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(shader_source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &layouts.map(Some),
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vertex_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fragment_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_document_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    label: &'static str,
) -> GpuWorkingTile {
    create_presentation_texture(device, queue, size, label, 1, WORKING_TEXTURE_FORMAT)
}

fn create_group_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    label: &'static str,
    root: bool,
) -> GpuWorkingTile {
    create_presentation_texture(
        device,
        queue,
        size,
        label,
        if root {
            presentation::mip_levels(size)
        } else {
            1
        },
        WORKING_TEXTURE_FORMAT,
    )
}

fn create_presentation_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    label: &'static str,
    mip_level_count: u32,
    format: wgpu::TextureFormat,
) -> GpuWorkingTile {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        mip_level_count: Some(1),
        ..Default::default()
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("nayati-document-texture-init"),
    });
    {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("nayati-document-texture-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
    }
    queue.submit([encoder.finish()]);
    GpuWorkingTile {
        texture,
        view,
        copy_origin: wgpu::Origin3d::ZERO,
        width: size[0],
        height: size[1],
    }
}

fn create_uniform_buffer(
    device: &wgpu::Device,
    stride: usize,
    capacity: usize,
    label: &'static str,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: u64::try_from(stride.saturating_mul(capacity)).expect("uniform buffer size fits u64"),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_uniform_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
    label: &'static str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: 0,
                size: NonZeroU64::new(UNIFORM_VALUE_BYTES as u64),
            }),
        }],
    })
}

fn create_workspace_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
    label: &'static str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: 0,
                size: NonZeroU64::new(WORKSPACE_TILE_UNIFORM_BYTES as u64),
            }),
        }],
    })
}

fn collect_node_ids(group: &GroupNode, rasters: &mut Vec<LayerId>, groups: &mut Vec<GroupId>) {
    for child in &group.children {
        match child {
            LayerTreeNode::Raster(layer) => rasters.push(layer.id),
            LayerTreeNode::Group(child_group) => {
                groups.push(child_group.id);
                collect_node_ids(child_group, rasters, groups);
            }
        }
    }
}

fn find_group(group: &GroupNode, id: GroupId) -> Option<&GroupNode> {
    if group.id == id {
        return Some(group);
    }
    group.children.iter().find_map(|child| match child {
        LayerTreeNode::Raster(_) => None,
        LayerTreeNode::Group(child_group) => find_group(child_group, id),
    })
}

fn tile_region(
    coordinate: TileCoordinate,
    document_size: [u32; 2],
) -> Option<([u32; 2], [u32; 2])> {
    if coordinate.mip != 0 || coordinate.x < 0 || coordinate.y < 0 {
        return None;
    }
    let x = u32::try_from(coordinate.x).ok()?.checked_mul(TILE_EDGE)?;
    let y = u32::try_from(coordinate.y).ok()?.checked_mul(TILE_EDGE)?;
    if x >= document_size[0] || y >= document_size[1] {
        return None;
    }
    Some((
        [x, y],
        [
            TILE_EDGE.min(document_size[0] - x),
            TILE_EDGE.min(document_size[1] - y),
        ],
    ))
}

fn validate_presentation_mips(size: [u32; 2], slots: usize) -> Result<(), CompositeRenderError> {
    let required_bytes = presentation::mip_bytes(size).saturating_add(
        presentation::mip_bytes([TILE_EDGE; 2])
            .saturating_mul(u64::try_from(slots).unwrap_or(u64::MAX)),
    );
    if required_bytes > MAX_PRESENTATION_MIP_BYTES {
        return Err(CompositeRenderError::AllocationBudgetExceeded {
            required_bytes,
            max_bytes: MAX_PRESENTATION_MIP_BYTES,
            surfaces: slots.saturating_add(1),
        });
    }
    Ok(())
}

fn page_tile_coordinates(size: [u32; 2]) -> Vec<TileCoordinate> {
    (0..size[1].div_ceil(TILE_EDGE))
        .flat_map(|y| {
            (0..size[0].div_ceil(TILE_EDGE)).map(move |x| TileCoordinate {
                mip: 0,
                x: i32::try_from(x).expect("document tile x fits i32"),
                y: i32::try_from(y).expect("document tile y fits i32"),
            })
        })
        .collect()
}

fn visible_tile_coordinates(
    viewport: ViewportTransform,
    document_size: [u32; 2],
) -> Vec<TileCoordinate> {
    let origin = viewport.window_origin_physical;
    let width = f64::from(viewport.physical_size[0]);
    let height = f64::from(viewport.physical_size[1]);
    let corners = [
        origin,
        Point {
            x: origin.x + width,
            y: origin.y,
        },
        Point {
            x: origin.x,
            y: origin.y + height,
        },
        Point {
            x: origin.x + width,
            y: origin.y + height,
        },
    ];
    let mapped: Vec<_> = corners
        .into_iter()
        .filter_map(|point| viewport.window_to_document(point))
        .collect();
    let min_x = mapped
        .iter()
        .map(|point| point.x)
        .fold(f64::INFINITY, f64::min)
        .max(0.0);
    let min_y = mapped
        .iter()
        .map(|point| point.y)
        .fold(f64::INFINITY, f64::min)
        .max(0.0);
    let max_x = mapped
        .iter()
        .map(|point| point.x)
        .fold(f64::NEG_INFINITY, f64::max)
        .min(f64::from(document_size[0]));
    let max_y = mapped
        .iter()
        .map(|point| point.y)
        .fold(f64::NEG_INFINITY, f64::max)
        .min(f64::from(document_size[1]));
    if min_x >= max_x || min_y >= max_y {
        return Vec::new();
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bounds = (
        (min_x.floor() as u32) / TILE_EDGE,
        (min_y.floor() as u32) / TILE_EDGE,
        ((max_x.ceil() as u32).saturating_sub(1)) / TILE_EDGE,
        ((max_y.ceil() as u32).saturating_sub(1)) / TILE_EDGE,
    );
    let mut coordinates = Vec::new();
    for y in bounds.1..=bounds.3 {
        for x in bounds.0..=bounds.2 {
            coordinates.push(TileCoordinate {
                mip: 0,
                x: i32::try_from(x).expect("document tile x fits i32"),
                y: i32::try_from(y).expect("document tile y fits i32"),
            });
        }
    }
    coordinates
}

fn protect_sparse_batch(
    protected: &mut BTreeSet<SparseSurfaceKey>,
    required: &BTreeSet<SparseSurfaceKey>,
    capacity: usize,
) -> bool {
    if protected
        .len()
        .saturating_add(required.difference(protected).count())
        > capacity
    {
        return false;
    }
    protected.extend(required);
    true
}

fn bin_live_dabs(
    layer: LayerId,
    dabs: &[BrushDab],
    document_size: [u32; 2],
    selection: &crate::selection::SelectionBinding,
    max_sparse_tiles: usize,
) -> Result<BTreeMap<TileKey, Vec<usize>>, LiveStrokeError> {
    let (clip_min, clip_max) =
        selection
            .dimensions()
            .map_or(([i32::MIN; 2], [i32::MAX; 2]), |dimensions| {
                let origin = selection.mask_origin().map(f64::from);
                let min = origin.map(tile_coordinate_from_document);
                let max = std::array::from_fn(|i| {
                    tile_coordinate_from_document(origin[i] + f64::from(dimensions[i]) - 1.0)
                });
                (min, max)
            });
    let mut sparse_count = 0;
    let mut tiles = BTreeMap::<_, Vec<_>>::new();
    for (index, dab) in dabs.iter().enumerate() {
        let radius = f64::from(dab.radius_px);
        let opacity = (dab.opacity.clamp(0.0, 1.0) * dab.flow.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        if !dab.center.x.is_finite()
            || !dab.center.y.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
            || !opacity.is_finite()
            || opacity <= 0.0
        {
            continue;
        }
        let min_x = tile_coordinate_from_document((dab.center.x - radius).floor()).max(clip_min[0]);
        let min_y = tile_coordinate_from_document((dab.center.y - radius).floor()).max(clip_min[1]);
        let max_x =
            tile_coordinate_from_document((dab.center.x + radius).ceil() - 1.0).min(clip_max[0]);
        let max_y =
            tile_coordinate_from_document((dab.center.y + radius).ceil() - 1.0).min(clip_max[1]);
        if min_x > max_x {
            continue;
        }
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let key = TileKey {
                    layer,
                    mip: 0,
                    x,
                    y,
                };
                let indices = tiles.entry(key).or_default();
                if tile_requires_sparse(key.coordinate(), document_size) {
                    if indices.is_empty() {
                        sparse_count += 1;
                        if sparse_count > max_sparse_tiles {
                            return Err(LiveStrokeError::SparseAtlasExhausted);
                        }
                    }
                    indices.push(index);
                }
            }
        }
    }
    Ok(tiles)
}

#[allow(clippy::cast_possible_truncation)]
fn tile_coordinate_from_document(value: f64) -> i32 {
    (value / f64::from(TILE_EDGE))
        .floor()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

fn signed_dirty_for_keys(keys: impl Iterator<Item = TileKey>) -> Option<crate::SignedDirtyRect> {
    keys.fold(None, |bounds, key| {
        let (min_x, min_y) = key.pixel_origin();
        let tile = crate::SignedDirtyRect {
            min_x,
            min_y,
            max_x: min_x + i64::from(TILE_EDGE),
            max_y: min_y + i64::from(TILE_EDGE),
        };
        Some(bounds.map_or(tile, |bounds: crate::SignedDirtyRect| bounds.union(tile)))
    })
}

fn has_off_page_ink(coordinate: TileCoordinate, document_size: [u32; 2], pixels: &[u8]) -> bool {
    let edge = TILE_EDGE as usize;
    let inside = |axis: i32, limit: u32| {
        usize::try_from(axis).map_or(0, |index| {
            (limit as usize)
                .saturating_sub(index.saturating_mul(edge))
                .min(edge)
        })
    };
    let width = inside(coordinate.x, document_size[0]);
    let height = inside(coordinate.y, document_size[1]);
    let stride = edge * RGBA8_BYTES_PER_PIXEL as usize;
    let (rows, bottom) = pixels.split_at(height * stride);
    bottom.iter().any(|&byte| byte != 0)
        || (width < edge
            && rows.chunks_exact(stride).any(|row| {
                row[width * RGBA8_BYTES_PER_PIXEL as usize..]
                    .iter()
                    .any(|&byte| byte != 0)
            }))
}

fn sparse_bank_layers(device: &wgpu::Device) -> u32 {
    device
        .limits()
        .max_texture_array_layers
        .min(SPARSE_ATLAS_BANK_LAYERS)
}

fn sparse_slots(device: &wgpu::Device, used: u64) -> u32 {
    let available = MAX_PERSISTENT_SCENE_BYTES.saturating_sub(used) / TILE_BYTE_LEN as u64;
    let capacity = MAX_SPARSE_ATLAS_BANKS * sparse_bank_layers(device);
    u32::try_from(available).unwrap_or(u32::MAX).min(capacity)
}

fn tile_requires_sparse(coordinate: TileCoordinate, document_size: [u32; 2]) -> bool {
    let origin_x = i64::from(coordinate.x) * i64::from(TILE_EDGE);
    let origin_y = i64::from(coordinate.y) * i64::from(TILE_EDGE);
    origin_x < 0
        || origin_y < 0
        || origin_x + i64::from(TILE_EDGE) > i64::from(document_size[0])
        || origin_y + i64::from(TILE_EDGE) > i64::from(document_size[1])
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn viewport_uniform_values(
    viewport: ViewportTransform,
    document_size: [u32; 2],
) -> Result<[f32; 12], CompositeRenderError> {
    let origin = viewport.window_origin_physical;
    let p0 = viewport
        .window_to_document(origin)
        .ok_or(CompositeRenderError::InvalidViewport(
            ViewportValidationError::NonFinite,
        ))?;
    let px = viewport
        .window_to_document(Point {
            x: origin.x + 1.0,
            y: origin.y,
        })
        .ok_or(CompositeRenderError::InvalidViewport(
            ViewportValidationError::NonFinite,
        ))?;
    let py = viewport
        .window_to_document(Point {
            x: origin.x,
            y: origin.y + 1.0,
        })
        .ok_or(CompositeRenderError::InvalidViewport(
            ViewportValidationError::NonFinite,
        ))?;
    Ok([
        (px.x - p0.x) as f32,
        (py.x - p0.x) as f32,
        p0.x as f32,
        0.0,
        (px.y - p0.y) as f32,
        (py.y - p0.y) as f32,
        p0.y as f32,
        0.0,
        document_size[0] as f32,
        document_size[1] as f32,
        viewport.physical_size[0] as f32,
        viewport.physical_size[1] as f32,
    ])
}

fn rgba8_len(size: [u32; 2]) -> Option<usize> {
    usize::try_from(size[0])
        .ok()?
        .checked_mul(usize::try_from(size[1]).ok()?)?
        .checked_mul(usize::try_from(RGBA8_BYTES_PER_PIXEL).ok()?)
}

fn encode_f32s(values: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len().saturating_mul(size_of::<f32>()));
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    bytes
}

fn mask_owner(group: &GroupNode, id: nyatidraw_api::MaskId) -> Option<LayerId> {
    group.children.iter().find_map(|node| match node {
        LayerTreeNode::Raster(layer) if layer.mask.is_some_and(|mask| mask.id == id) => {
            Some(layer.id)
        }
        LayerTreeNode::Group(group) => mask_owner(group, id),
        LayerTreeNode::Raster(_) => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_white_background_at_a_partial_page_edge_does_not_require_a_workspace_pass() {
        let size = [1920, 1080];
        let edge = TILE_EDGE as usize;
        let coordinate = TileCoordinate {
            mip: 0,
            x: 0,
            y: i32::try_from(size[1] / TILE_EDGE).unwrap(),
        };
        let mut pixels = vec![0; TILE_BYTE_LEN];
        let end = (1080 % edge) * edge * 4;
        pixels[..end].fill(255);
        assert!(!has_off_page_ink(coordinate, size, &pixels));
        pixels[end + 3] = 1;
        assert!(has_off_page_ink(coordinate, size, &pixels));
        pixels.fill(0);
        pixels[7] = 255;
        let origin = TileCoordinate { mip: 0, x: 0, y: 0 };
        assert!(has_off_page_ink(origin, [1, 2], &pixels));
        assert!(!has_off_page_ink(origin, [2, 2], &pixels));
        assert!(has_off_page_ink(
            TileCoordinate { x: -1, ..origin },
            size,
            &pixels
        ));
    }

    #[test]
    fn workspace_batches_never_drop_live_backups_or_partially_admit_composites() {
        let live = TileKey {
            layer: LayerId(1),
            mip: 0,
            x: -1,
            y: -1,
        };
        let pinned = BTreeSet::from([
            SparseSurfaceKey::Raster(live),
            SparseSurfaceKey::LiveBackup(live),
        ]);
        for capacity in [4, 6, 10] {
            let mut protected = pinned.clone();
            let mut displayed = Vec::new();
            let mut batch_count = 1;
            for x in 0..32 {
                let key = TileKey {
                    layer: LayerId(1),
                    mip: 0,
                    x,
                    y: -3,
                };
                let required = BTreeSet::from([
                    SparseSurfaceKey::Raster(key),
                    SparseSurfaceKey::Group(CompositeTileKey {
                        group: GroupId(2),
                        tile: key.coordinate(),
                    }),
                ]);
                let before = protected.clone();
                if !protect_sparse_batch(&mut protected, &required, capacity) {
                    assert_eq!(protected, before);
                    protected = pinned.clone();
                    batch_count += 1;
                    assert!(protect_sparse_batch(&mut protected, &required, capacity));
                }
                assert!(pinned.is_subset(&protected));
                assert!(required.is_subset(&protected));
                assert!(protected.len() <= capacity);
                assert!(protect_sparse_batch(&mut protected, &required, capacity));
                displayed.push(x);
            }
            assert_eq!(displayed, (0..32).collect::<Vec<_>>());
            assert!(batch_count > 1);
        }
        let mut protected = pinned.clone();
        let impossible = BTreeSet::from([
            SparseSurfaceKey::Raster(TileKey { x: 8, ..live }),
            SparseSurfaceKey::Raster(TileKey { x: 9, ..live }),
            SparseSurfaceKey::Raster(TileKey { x: 10, ..live }),
        ]);
        assert!(!protect_sparse_batch(&mut protected, &impossible, 4));
        assert_eq!(protected, pinned);
    }
}
