//! Immutable raw input for one ordinary raster. Only the stack's cached products change.
use super::{
    COMPOSITE_FIXED_BYTES, GpuCompositeScene, MAX_PERSISTENT_SCENE_BYTES, NonZeroU64,
    SparseSurfaceKey, TILE_BYTE_LEN, TILE_EDGE, TileKey, create_uniform_buffer, tile_region,
    tile_requires_sparse,
};
use crate::{GpuWorkingTile, RGBA8_BYTES_PER_PIXEL, WORKING_TEXTURE_FORMAT};
use nyatidraw_api::{
    AffineTransform, CompositeTileKey, LayerId, LayerTreeNodeId, TileCoordinate,
    TransformProjection,
};

const MAX_MASK_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_POSE_PIXELS: u64 = 16 * 1024 * 1024;
const UNIFORM_BYTES: usize = 64 + TILE_EDGE as usize * 4;
const MAX_GPU_EXTENT: u32 = 16_384;
// Above this range the existing viewport's f32 world positions no longer
// retain enough subpixel precision for useful signed-tile presentation.
const MAX_GPU_COORDINATE: i64 = 1 << 22;
const EDGE: i64 = TILE_EDGE as i64;

#[derive(Clone, Copy)]
struct Rect {
    min: [i64; 2],
    end: [i64; 2],
}

impl Rect {
    fn sized(min: [i64; 2], size: [u32; 2]) -> Self {
        Self {
            min,
            end: std::array::from_fn(|a| min[a] + i64::from(size[a])),
        }
    }

    fn size(self) -> [u32; 2] {
        std::array::from_fn(|a| u32::try_from(self.end[a] - self.min[a]).expect("valid extent"))
    }

    fn intersection(self, other: Self) -> Option<Self> {
        let min = std::array::from_fn(|a| self.min[a].max(other.min[a]));
        let end = std::array::from_fn(|a| self.end[a].min(other.end[a]));
        (0..2).all(|a| min[a] < end[a]).then_some(Self { min, end })
    }

    fn tiles(self) -> impl Iterator<Item = TileCoordinate> {
        let first = self
            .min
            .map(|value| i32::try_from(value.div_euclid(EDGE)).expect("signed tile"));
        let last = self
            .end
            .map(|value| i32::try_from((value - 1).div_euclid(EDGE)).expect("signed tile"));
        (first[1]..=last[1])
            .flat_map(move |y| (first[0]..=last[0]).map(move |x| TileCoordinate { mip: 0, x, y }))
    }

    fn touches_tile(self, coordinate: TileCoordinate) -> bool {
        self.intersection(tile_rect(coordinate)).is_some()
    }

    fn gpu_coordinates(self) -> bool {
        (0..2).all(|a| self.min[a] >= -MAX_GPU_COORDINATE && self.end[a] <= MAX_GPU_COORDINATE)
    }
}

fn tile_rect(coordinate: TileCoordinate) -> Rect {
    Rect::sized(
        [coordinate.x, coordinate.y].map(|v| i64::from(v) * EDGE),
        [TILE_EDGE; 2],
    )
}

fn tight_coverage(plane: Rect, coverage: &[u8]) -> Option<Rect> {
    let [width, _] = plane
        .size()
        .map(|v| usize::try_from(v).expect("bounded coverage"));
    let mut first = [width, coverage.len() / width];
    let mut last = [0; 2];
    for (y, row) in coverage.chunks_exact(width).enumerate() {
        if let Some(left) = row.iter().position(|&v| v != 0) {
            let right = row.iter().rposition(|&v| v != 0).expect("nonzero row");
            first = [first[0].min(left), first[1].min(y)];
            last = [last[0].max(right + 1), y + 1];
        }
    }
    (first[1] < last[1]).then(|| {
        let at = |p: [usize; 2]| {
            std::array::from_fn(|a| plane.min[a] + i64::try_from(p[a]).expect("coverage extent"))
        };
        Rect {
            min: at(first),
            end: at(last),
        }
    })
}

#[derive(Clone, Copy)]
struct Pose {
    output: Rect,
    center: [f64; 2],
    offset: [f64; 2],
    scale: [f64; 2],
    sin: f64,
    cos: f64,
}

// Match the CPU's center, order of operations and half-pixel tent support.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
impl Pose {
    fn new(source: Rect, transform: AffineTransform) -> Option<Self> {
        // Very thin or huge transforms would lose meaningful subpixel precision
        // in f32. Send those back to the exact ordinary raster path.
        if transform
            .scale_ppm
            .iter()
            .any(|v| !(62_500..=16_000_000).contains(v))
        {
            return None;
        }
        let center =
            std::array::from_fn(|a| source.min[a] as f64 + f64::from(source.size()[a]) / 2.0);
        let offset = transform.offset_milli.map(|v| v as f64 / 1000.0);
        let scale = [transform.flip_x, transform.flip_y].map(|flip| if flip { -1.0 } else { 1.0 });
        let scale =
            std::array::from_fn(|a| scale[a] * f64::from(transform.scale_ppm[a]) / 1_000_000.0);
        let radians = f64::from(transform.rotation_millidegrees.rem_euclid(360_000))
            * std::f64::consts::PI
            / 180_000.0;
        let snap = |v: f64| {
            if v.abs() < 1e-12 {
                0.0
            } else if (v.abs() - 1.0).abs() < 1e-12 {
                v.signum()
            } else {
                v
            }
        };
        let (sin, cos) = radians.sin_cos();
        let (sin, cos) = (snap(sin), snap(cos));
        let mut min = [f64::INFINITY; 2];
        let mut end = [f64::NEG_INFINITY; 2];
        for y in [source.min[1] as f64 - 0.5, source.end[1] as f64 + 0.5] {
            for x in [source.min[0] as f64 - 0.5, source.end[0] as f64 + 0.5] {
                let x = (x - center[0]) * scale[0];
                let y = (y - center[1]) * scale[1];
                let point = [
                    center[0] + offset[0] + cos * x - sin * y,
                    center[1] + offset[1] + sin * x + cos * y,
                ];
                min = std::array::from_fn(|a| min[a].min(point[a]));
                end = std::array::from_fn(|a| end[a].max(point[a]));
            }
        }
        let min = min.map(f64::floor);
        let end = end.map(f64::ceil);
        if (0..2).any(|a| {
            min[a] < -(MAX_GPU_COORDINATE as f64)
                || end[a] > MAX_GPU_COORDINATE as f64
                || end[a] - min[a] > f64::from(MAX_GPU_EXTENT)
                || end[a] <= min[a]
        }) {
            return None;
        }
        let output = Rect {
            min: min.map(|v| v as i64),
            end: end.map(|v| v as i64),
        };
        let [w, h] = output.size();
        (u64::from(w) * u64::from(h) <= MAX_POSE_PIXELS).then_some(Self {
            output,
            center,
            offset,
            scale,
            sin,
            cos,
        })
    }

    fn inverse(self, point: [f64; 2]) -> [f64; 2] {
        let x = point[0] - self.center[0] - self.offset[0];
        let y = point[1] - self.center[1] - self.offset[1];
        [
            self.center[0] + (self.cos * x + self.sin * y) / self.scale[0],
            self.center[1] + (-self.sin * x + self.cos * y) / self.scale[1],
        ]
    }

    fn uniforms(self, tile: Rect, source: Rect, original: [i32; 2]) -> [u8; UNIFORM_BYTES] {
        let cut = if source.intersection(tile).is_some() {
            std::array::from_fn(|a| {
                i32::try_from(tile.min[a] - source.min[a]).expect("near source")
            })
        } else {
            [-i32::try_from(TILE_EDGE).expect("tile edge"); 2]
        };
        let mut bytes = [0; UNIFORM_BYTES];
        write_words(
            &mut bytes[..16],
            original.into_iter().chain(cut).map(i32::to_ne_bytes),
        );
        let paste = self.output.intersection(tile);
        if let Some(paste) = paste {
            let start = tile.min.map(|v| v as f64 + 0.5);
            let base = self.inverse(start);
            let dx = [self.cos / self.scale[0], -self.sin / self.scale[1]];
            let dy = [self.sin / self.scale[0], self.cos / self.scale[1]];
            let data = [
                base[0] - source.min[0] as f64 - 0.5,
                base[1] - source.min[1] as f64 - 0.5,
                dx[0],
                dx[1],
                dy[0],
                dy[1],
                0.0,
                0.0,
            ];
            write_words(&mut bytes[16..48], data.map(|v| (v as f32).to_ne_bytes()));
            let bounds = [paste.min, paste.end].map(|p| {
                std::array::from_fn::<_, 2, _>(|a| {
                    i32::try_from(p[a] - tile.min[a]).expect("local tile extent")
                })
            });
            write_words(
                &mut bytes[48..64],
                bounds.into_iter().flatten().map(i32::to_ne_bytes),
            );
        }
        bytes[64..].fill(255);
        if let Some(area) = paste.and_then(|paste| paste.intersection(source)) {
            self.stationary_rows(&mut bytes[64..], tile, area);
        }
        bytes
    }

    fn stationary_rows(self, bytes: &mut [u8], tile: Rect, area: Rect) {
        // Restore the original at mathematically fixed points (rather than
        // blend partial coverage back over itself). Verify in the CPU's f64.
        let dx = [self.cos / self.scale[0] - 1.0, -self.sin / self.scale[1]];
        let dy = [self.sin / self.scale[0], self.cos / self.scale[1] - 1.0];
        if dx.into_iter().chain(dy).all(|slope| slope == 0.0) {
            return;
        }
        let delta = |x: f64, y: f64| {
            let point = [x + 0.5, y + 0.5];
            let sample = self.inverse(point);
            std::array::from_fn::<_, 2, _>(|a| sample[a] - point[a])
        };
        let exact = |d: [f64; 2]| d.iter().all(|d| d.abs() < 1e-12);
        let mut set = |x: i32, y: i64| {
            let at = usize::try_from(y - tile.min[1]).expect("local fixed y") * 4;
            bytes[at..at + 4].copy_from_slice(&x.to_ne_bytes());
        };
        let [xmin, ymin] = area.min.map(|v| v as f64);
        let det = dx[0] * dy[1] - dx[1] * dy[0];
        if det.abs() > 1e-7 {
            let [u, v] = delta(xmin, ymin);
            let x = xmin + ((v * dy[0] - u * dy[1]) / det).round();
            let y = ymin + ((u * dx[1] - v * dx[0]) / det).round();
            if x >= xmin
                && x < area.end[0] as f64
                && y >= ymin
                && y < area.end[1] as f64
                && exact(delta(x, y))
            {
                set(
                    i32::try_from(x as i64 - tile.min[0]).expect("local fixed x"),
                    y as i64,
                );
            }
            return;
        }
        // A reflection or other singular mapping can fix one point per row,
        // or a whole row. Solve these rare poses without scanning any pixels.
        let axis = usize::from(dx[1].abs() > dx[0].abs());
        for y in area.min[1]..area.end[1] {
            let at_min = delta(xmin, y as f64);
            let fixed = if dx[axis] == 0.0 {
                exact(at_min).then_some(-2)
            } else {
                let x = xmin - (at_min[axis] / dx[axis]).round();
                (x >= xmin && x < area.end[0] as f64 && exact(delta(x, y as f64)))
                    .then(|| i32::try_from(x as i64 - tile.min[0]).expect("local fixed x"))
            };
            if let Some(fixed) = fixed {
                set(fixed, y);
            }
        }
    }
}

fn write_words(bytes: &mut [u8], words: impl IntoIterator<Item = [u8; 4]>) {
    for (out, word) in bytes.chunks_exact_mut(4).zip(words) {
        out.copy_from_slice(&word);
    }
}

pub(super) struct AffinePipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl AffinePipeline {
    fn new(device: &wgpu::Device, original_layout: &wgpu::BindGroupLayout) -> Self {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nyatidraw-affine-source"),
            entries: &[
                texture(0),
                texture(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(UNIFORM_BYTES as u64),
                    },
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nyatidraw-affine-raster"),
            source: wgpu::ShaderSource::Wgsl(include_str!("affine_preview.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nyatidraw-affine-raster-layout"),
            bind_group_layouts: &[
                crate::pipeline_slot(original_layout),
                crate::pipeline_slot(&layout),
            ],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nyatidraw-affine-raster-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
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
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            cache: None,
            #[cfg(not(target_arch = "wasm32"))]
            multiview: None,
            #[cfg(target_arch = "wasm32")]
            multiview_mask: None,
        });
        Self { pipeline, layout }
    }
}

pub(super) struct AffinePreview {
    pub(super) layer: LayerId,
    source: Rect,
    pose: Option<Pose>,
    generation: Option<u64>,
    transform: AffineTransform,
    uniform: wgpu::Buffer,
    binding: wgpu::BindGroup,
    scratch: wgpu::TextureView,
    transparent: wgpu::BindGroup,
    pub(super) scratch_binding: wgpu::BindGroup,
}

impl AffinePreview {
    pub(super) fn touches(&self, layer: LayerId, coordinate: TileCoordinate) -> bool {
        self.layer == layer
            && self.pose.is_some_and(|pose| {
                self.source.touches_tile(coordinate) || pose.output.touches_tile(coordinate)
            })
    }

    pub(super) fn sparse_tiles(
        &self,
        document_size: [u32; 2],
    ) -> impl Iterator<Item = TileCoordinate> {
        self.pose
            .into_iter()
            .flat_map(move |pose| {
                self.source.tiles().chain(
                    pose.output
                        .tiles()
                        .filter(|&tile| !self.source.touches_tile(tile)),
                )
            })
            .filter(move |&tile| tile_requires_sparse(tile, document_size))
    }
}

impl GpuCompositeScene {
    #[must_use]
    pub const fn has_affine_preview(&self) -> bool {
        self.affine_preview.is_some()
    }

    /// Pins raw source pixels and selection once. Nested or clipped single rasters
    /// work in their original stack; linked layer masks and multi-raster edits
    /// require the ordinary raster path. False leaves the current scene unchanged.
    pub fn try_begin_affine_preview(
        &mut self,
        layer: LayerId,
        origin: [i32; 2],
        size: [u32; 2],
        coverage: &[u8],
    ) -> bool {
        let pixels = u64::from(size[0]) * u64::from(size[1]);
        let plane = Rect::sized(origin.map(i64::from), size);
        if self.affine_preview.is_some()
            || self.move_preview.is_some()
            || self.live_stroke.is_some()
            || self
                .tree
                .raster(layer)
                .is_none_or(|node| node.locked || node.alpha_locked || node.mask.is_some())
            || self
                .sparse_preview_tiles
                .iter()
                .any(|key| key.layer == layer)
            || pixels == 0
            || pixels > MAX_MASK_PIXELS
            || u64::try_from(coverage.len()).ok() != Some(pixels)
            || plane.end.iter().any(|&end| end > i64::from(i32::MAX) + 1)
        {
            return false;
        }
        let Some(source) = tight_coverage(plane, coverage) else {
            return false;
        };
        let size = source.size();
        let limit = self
            .device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_GPU_EXTENT);
        let transient = 5 * u64::from(size[0]) * u64::from(size[1])
            + TILE_BYTE_LEN as u64
            + UNIFORM_BYTES as u64
            + u64::from(RGBA8_BYTES_PER_PIXEL);
        let [width, height] = self.document_size.map(u64::from);
        let page = width
            * height
            * u64::from(RGBA8_BYTES_PER_PIXEL)
            * (self.rasters.len() + self.groups.len() + 1) as u64;
        let used =
            page + COMPOSITE_FIXED_BYTES + (self.sparse_atlas.slots.len() * TILE_BYTE_LEN) as u64;
        if !source.gpu_coordinates()
            || size.iter().any(|&v| v > limit)
            || used + transient > MAX_PERSISTENT_SCENE_BYTES
        {
            return false;
        }
        self.affine_preview = Some(self.pin_affine_preview(layer, plane, source, coverage));
        true
    }

    fn pin_affine_preview(
        &mut self,
        layer: LayerId,
        plane: Rect,
        source: Rect,
        coverage: &[u8],
    ) -> AffinePreview {
        let size = source.size();
        let original = source_texture(
            &self.device,
            size,
            WORKING_TEXTURE_FORMAT,
            wgpu::TextureUsages::COPY_DST,
        );
        self.capture_affine_source(layer, source, &original);
        let mask = source_texture(
            &self.device,
            size,
            wgpu::TextureFormat::R8Unorm,
            wgpu::TextureUsages::COPY_DST,
        );
        write_region(&self.queue, &mask, [0; 2], plane, source, coverage, 1);
        let pipeline = self
            .affine_pipeline
            .get_or_insert_with(|| AffinePipeline::new(&self.device, &self.source_layout));
        let uniform =
            create_uniform_buffer(&self.device, UNIFORM_BYTES, 1, "nyatidraw-affine-pose");
        let original_view = original.create_view(&wgpu::TextureViewDescriptor::default());
        let mask_view = mask.create_view(&wgpu::TextureViewDescriptor::default());
        let binding = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nyatidraw-affine-immutable-source"),
            layout: &pipeline.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&original_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let scratch = source_texture(
            &self.device,
            [TILE_EDGE; 2],
            WORKING_TEXTURE_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&wgpu::TextureViewDescriptor::default());
        let zero = source_texture(
            &self.device,
            [1; 2],
            WORKING_TEXTURE_FORMAT,
            wgpu::TextureUsages::empty(),
        )
        .create_view(&wgpu::TextureViewDescriptor::default());
        // WebGPU guarantees zero-filled contents if sampled before a write.
        let transparent = texture_binding(&self.device, &self.source_layout, &zero);
        let scratch_binding = texture_binding(&self.device, &self.source_layout, &scratch);
        AffinePreview {
            layer,
            source,
            pose: None,
            generation: None,
            transform: AffineTransform::default(),
            uniform,
            binding,
            scratch,
            transparent,
            scratch_binding,
        }
    }

    /// Replaces only the interactive pose. False preserves the last valid pose;
    /// the caller must end it before presenting a CPU fallback. No GPU copies,
    /// pixel resampling, or texture allocation occur here.
    pub fn update_affine_preview(&mut self, projection: &TransformProjection) -> bool {
        let Some(preview) = self.affine_preview.as_mut() else {
            return false;
        };
        if !projection.can_commit
            || preview.source.min != projection.origin.map(i64::from)
            || preview.source.size() != projection.size
            || preview
                .generation
                .is_some_and(|v| projection.generation <= v)
        {
            return false;
        }
        let changed = preview.transform != projection.transform;
        let source = preview.source;
        let old = preview.pose;
        let layer = preview.layer;
        let pose = if projection.transform == AffineTransform::default() {
            None
        } else if !changed {
            old
        } else {
            let Some(pose) = Pose::new(source, projection.transform) else {
                return false;
            };
            let page = Rect::sized(
                [0; 2],
                self.document_size.map(|v| v / TILE_EDGE * TILE_EDGE),
            );
            // One signed coordinate can need at most one slot per scene node;
            // the renderer batches visible coordinates and never pins our output.
            let fits_page =
                |region: Rect| (0..2).all(|a| region.min[a] >= 0 && region.end[a] <= page.end[a]);
            if (!fits_page(source) || !fits_page(pose.output))
                && self.rasters.len() + self.groups.len() + self.sparse_preview_tiles.len()
                    > self.sparse_atlas.slots.len()
            {
                return false;
            }
            Some(pose)
        };
        preview.pose = pose;
        preview.generation = Some(projection.generation);
        preview.transform = projection.transform;
        if changed {
            self.invalidate_affine_damage(layer, source, old, pose);
        }
        true
    }

    /// Drops the disposable source without touching authoritative raster pixels.
    pub fn end_affine_preview(&mut self) {
        if let Some(preview) = self.affine_preview.take() {
            self.invalidate_affine_damage(preview.layer, preview.source, preview.pose, None);
        }
    }

    pub(super) fn end_affine_for_layer(&mut self, layer: LayerId) {
        if self
            .affine_preview
            .as_ref()
            .is_some_and(|preview| preview.layer == layer)
        {
            self.end_affine_preview();
        }
    }

    fn invalidate_affine_damage(
        &mut self,
        layer: LayerId,
        source: Rect,
        old: Option<Pose>,
        new: Option<Pose>,
    ) {
        let Some(groups) = self.tree.ancestors(LayerTreeNodeId::Raster(layer)) else {
            return;
        };
        let mut invalidate = |tile| {
            for &group in &groups {
                let key = CompositeTileKey { group, tile };
                if tile_region(tile, self.document_size).is_some() {
                    self.page_cache.remove(key);
                }
                if tile_requires_sparse(tile, self.document_size) {
                    self.sparse_cache.remove(key);
                }
            }
        };
        if old.is_some() != new.is_some() {
            source.tiles().for_each(&mut invalidate);
        }
        if let Some(old) = old {
            old.output.tiles().for_each(&mut invalidate);
        }
        if let Some(new) = new {
            new.output
                .tiles()
                .filter(|&tile| !old.is_some_and(|old| old.output.touches_tile(tile)))
                .for_each(invalidate);
        }
    }

    fn capture_affine_source(&self, layer: LayerId, source: Rect, target: &wgpu::Texture) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-affine-pin-source"),
            });
        for coordinate in source
            .tiles()
            .filter(|&tile| tile_requires_sparse(tile, self.document_size))
        {
            let tile = tile_rect(coordinate);
            let area = source.intersection(tile).expect("source tile intersects");
            let key = TileKey {
                layer,
                mip: 0,
                x: coordinate.x,
                y: coordinate.y,
            };
            if let Some(resident) = self.sparse_atlas.surface(SparseSurfaceKey::Raster(key)) {
                copy_region(&mut encoder, &resident.tile, tile, target, source, area);
            } else if let Some(closed) = self.sparse_closed_tiles.get(&key) {
                write_region(
                    &self.queue,
                    target,
                    relative(area.min, source),
                    tile,
                    area,
                    closed.as_ref(),
                    RGBA8_BYTES_PER_PIXEL,
                );
            }
        }
        // The page is canonical for its own half of a boundary tile. In
        // particular a page-only upload need not populate the signed atlas.
        let page = Rect::sized([0; 2], self.document_size);
        if let Some(area) = source.intersection(page) {
            copy_region(
                &mut encoder,
                &self.rasters[&layer].tile,
                page,
                target,
                source,
                area,
            );
        }
        self.queue.submit([encoder.finish()]);
    }

    pub(super) fn render_affine_tile(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        coordinate: TileCoordinate,
        sparse: bool,
    ) {
        let preview = self.affine_preview.as_ref().expect("affine stack input");
        let pose = preview.pose.expect("active pose for this tile");
        let key = TileKey {
            layer: preview.layer,
            mip: 0,
            x: coordinate.x,
            y: coordinate.y,
        };
        let tile = tile_rect(coordinate);
        let (original, origin) = if sparse {
            let original = if self.sparse_closed_tiles.contains_key(&key) {
                &self
                    .sparse_atlas
                    .surface(SparseSurfaceKey::Raster(key))
                    .expect("original loaded by stack")
                    .source_bind_group
            } else {
                &preview.transparent
            };
            (original, [0; 2])
        } else {
            (
                &self.rasters[&preview.layer].source_bind_group,
                tile.min.map(|v| i32::try_from(v).expect("page tile")),
            )
        };
        self.queue.write_buffer(
            &preview.uniform,
            0,
            &pose.uniforms(tile, preview.source, origin),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("nyatidraw-affine-raw-layer-tile"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &preview.scratch,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            ..Default::default()
        });
        pass.set_pipeline(
            &self
                .affine_pipeline
                .as_ref()
                .expect("lazy pipeline")
                .pipeline,
        );
        pass.set_bind_group(0, original, &[]);
        pass.set_bind_group(1, &preview.binding, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn texture_binding(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("nyatidraw-affine-raster-input"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(view),
        }],
    })
}

fn source_texture(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("nyatidraw-affine-transient"),
        size: extent(size),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn extent([width, height]: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

fn relative(at: [i64; 2], rect: Rect) -> [u32; 2] {
    std::array::from_fn(|a| u32::try_from(at[a] - rect.min[a]).expect("inside rectangle"))
}

fn copy_info(texture: &wgpu::Texture, [x, y]: [u32; 2], z: u32) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d { x, y, z },
        aspect: wgpu::TextureAspect::All,
    }
}

fn copy_region(
    encoder: &mut wgpu::CommandEncoder,
    from: &GpuWorkingTile,
    from_rect: Rect,
    to: &wgpu::Texture,
    to_rect: Rect,
    area: Rect,
) {
    encoder.copy_texture_to_texture(
        copy_info(
            &from.texture,
            relative(area.min, from_rect),
            from.copy_origin.z,
        ),
        copy_info(to, relative(area.min, to_rect), 0),
        extent(area.size()),
    );
}

fn write_region(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    origin: [u32; 2],
    plane: Rect,
    area: Rect,
    pixels: &[u8],
    channels: u32,
) {
    let stride = plane.size()[0] * channels;
    let [x, y] = relative(area.min, plane);
    queue.write_texture(
        copy_info(texture, origin, 0),
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: u64::from(y) * u64::from(stride) + u64::from(x * channels),
            bytes_per_row: Some(stride),
            rows_per_image: Some(plane.size()[1]),
        },
        extent(area.size()),
    );
}
