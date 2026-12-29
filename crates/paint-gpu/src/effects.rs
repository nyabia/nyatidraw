use super::{
    BTreeMap, BTreeSet, BrushDab, GpuCompositeScene, LayerId, LiveStrokeError, LiveStrokeToken,
    NonZeroU64, Point, SparseSurfaceKey, TILE_EDGE, TileKey, blend_code, tile_requires_sparse,
};
use crate::{GpuRoundDabPainter, PaintSubmission};
use wgpu::util::DeviceExt;

pub use nyatidraw_api::BrushEffect;

#[derive(Clone, Copy)]
pub(super) struct Stroke {
    effect: BrushEffect,
    locked: bool,
    pub(super) previous: Option<Point>,
}

type Batch = BTreeMap<TileKey, Vec<usize>>;
type Result<T> = std::result::Result<T, LiveStrokeError>;

#[derive(Clone, Copy)]
struct Region {
    origin: [i32; 2],
    size: [u32; 2],
}

impl Region {
    // DX12 can require 512-byte copy offsets. Leave a gap after a partial
    // first tile so each following fragment starts on its own tile boundary.
    fn columns(self) -> [u32; 2] {
        let gap = self.origin[0]
            .rem_euclid(TILE_EDGE.cast_signed())
            .cast_unsigned();
        [TILE_EDGE - gap, gap]
    }

    fn buffer_x(self, x: u32) -> u32 {
        let [first, gap] = self.columns();
        if x < first { x } else { x + gap }
    }

    fn stride(self) -> u32 {
        let y = self.origin[1]
            .rem_euclid(TILE_EDGE.cast_signed())
            .cast_unsigned();
        let align = if y + self.size[1] > TILE_EDGE {
            TILE_EDGE
        } else {
            wgpu::COPY_BYTES_PER_ROW_ALIGNMENT / 4
        };
        (self.buffer_x(self.size[0] - 1) + 1).next_multiple_of(align)
    }

    fn bytes(self) -> u64 {
        u64::from(self.stride()) * u64::from(self.size[1]) * 4
    }

    fn keys(self, layer: LayerId) -> impl Iterator<Item = TileKey> {
        let [x, y] = self.origin.map(|v| v.div_euclid(TILE_EDGE.cast_signed()));
        let [right, bottom] = [0, 1].map(|i| {
            (self.origin[i] + self.size[i].cast_signed() - 1).div_euclid(TILE_EDGE.cast_signed())
        });
        (y..=bottom).flat_map(move |y| {
            (x..=right).map(move |x| TileKey {
                layer,
                mip: 0,
                x,
                y,
            })
        })
    }

    fn transfer(
        self,
        scene: &GpuCompositeScene,
        layer: LayerId,
        encoder: &mut wgpu::CommandEncoder,
        buffer: &wgpu::Buffer,
        dirty: Option<&Batch>,
    ) {
        for key in self.keys(layer) {
            if dirty.is_some_and(|keys| !keys.contains_key(&key)) {
                continue;
            }
            let xy = [key.x, key.y].map(|v| v * TILE_EDGE.cast_signed());
            let at = [0, 1].map(|i| self.origin[i].max(xy[i]));
            let [bx, by] = [0, 1].map(|i| (at[i] - self.origin[i]).cast_unsigned());
            let [ox, oy] = [0, 1].map(|i| (at[i] - xy[i]).cast_unsigned());
            let extent = wgpu::Extent3d {
                width: (self.size[0] - bx).min(TILE_EDGE - ox),
                height: (self.size[1] - by).min(TILE_EDGE - oy),
                depth_or_array_layers: 1,
            };
            let layout = wgpu::TexelCopyBufferLayout {
                offset: u64::from(by * self.stride() + self.buffer_x(bx)) * 4,
                bytes_per_row: Some(self.stride() * 4),
                rows_per_image: None,
            };
            debug_assert!(layout.offset.is_multiple_of(512));
            let linear = wgpu::TexelCopyBufferInfo { buffer, layout };
            let (tile, origin) = if tile_requires_sparse(key.coordinate(), scene.document_size) {
                if !scene.sparse_raster_has_original(key) {
                    continue;
                }
                let tile = &scene
                    .sparse_atlas
                    .surface(SparseSurfaceKey::Raster(key))
                    .expect("protected effect tile")
                    .tile;
                (
                    tile,
                    wgpu::Origin3d {
                        x: ox,
                        y: oy,
                        z: tile.copy_origin.z,
                    },
                )
            } else {
                (
                    &scene.rasters[&layer].tile,
                    wgpu::Origin3d {
                        x: at[0].cast_unsigned(),
                        y: at[1].cast_unsigned(),
                        z: 0,
                    },
                )
            };
            let texture = wgpu::TexelCopyTextureInfo {
                texture: &tile.texture,
                mip_level: 0,
                origin,
                aspect: wgpu::TextureAspect::All,
            };
            if dirty.is_some() {
                encoder.copy_buffer_to_texture(linear, texture, extent);
            } else {
                encoder.copy_texture_to_buffer(texture, linear, extent);
            }
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pickup_region(dst: &Region, delta: [f64; 2]) -> (Region, [u32; 2]) {
    let source = Region {
        origin: [0, 1].map(|i| (f64::from(dst.origin[i]) + delta[i].floor()) as i32),
        size: dst.size.map(|v| v + 1),
    };
    (
        source,
        delta.map(|d| ((d - d.floor()) * 256.).round() as u32),
    )
}

type DabParameters = [u32; 32];
const DAB_BYTES: u64 = size_of::<DabParameters>() as u64;

struct Step {
    dst: Region,
    src: Option<Region>,
    halo: u32,
    parameters: DabParameters,
}

impl Stroke {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn step(&mut self, dab: BrushDab) -> Result<Option<Step>> {
        let previous = self.previous.replace(dab.center);
        let radius = f64::from(dab.radius_px);
        let center = [dab.center.x, dab.center.y];
        let max_radius = f64::from(nyatidraw_api::DrawingTool::Brush.max_size_tenths()) / 20.;
        let margin = max_radius + 52.;
        let supported = f64::from(i32::MIN) + margin..=f64::from(i32::MAX) - margin;
        if !(0.0..=max_radius).contains(&radius) || !center.iter().all(|x| supported.contains(x)) {
            return Err(LiveStrokeError::EffectLimit);
        }
        let strength = (dab.opacity * dab.flow).clamp(0., 1.);
        if radius == 0. || !strength.is_finite() || strength == 0. {
            return Ok(None);
        }
        let origin = center.map(|v| (v - radius).floor() as i32);
        let size = [0, 1].map(|i| ((center[i] + radius).ceil() as i32 - origin[i]).cast_unsigned());
        if size.contains(&0) {
            return Ok(None);
        }
        let dst = Region { origin, size };
        let [material, dynamics, _] = crate::surface_words(dab.surface);
        let mut halo = 0;
        let mut fraction = [0; 2];
        let (op, color, src) = match self.effect {
            BrushEffect::Smudge => {
                let Some(p) = previous.filter(|p| *p != dab.center) else {
                    return Ok(None);
                };
                let delta = [p.x - center[0], p.y - center[1]];
                let (src, offset) = pickup_region(&dst, delta);
                fraction = offset;
                (0, 0, Some(src))
            }
            BrushEffect::Blur => {
                halo = (dab.radius_px * 0.12).round().clamp(1., 48.) as u32;
                let src = Region {
                    origin: origin.map(|v| v - halo.cast_signed()),
                    size: size.map(|v| v + halo * 2),
                };
                (halo, 0, Some(src))
            }
            BrushEffect::Blend(mode, color) => {
                let pickup = (dynamics >> 24) > 0 && (material >> 31) != 0;
                let src = if let Some(p) = previous.filter(|p| pickup && *p != dab.center) {
                    let delta = [p.x - center[0], p.y - center[1]];
                    let (source, offset) = pickup_region(&dst, delta);
                    fraction = offset;
                    Some(source)
                } else {
                    None
                };
                (64 + blend_code(mode), u32::from_le_bytes(color), src)
            }
        };
        let [x, y] = [0, 1].map(|i| ((center[i] - f64::from(origin[i])) as f32).to_bits());
        let [dst_first, dst_gap] = dst.columns();
        let [src_first, src_gap] = src.map_or([0; 2], Region::columns);
        let stamp = match dab.surface {
            nyatidraw_brush::DabSurface::Material(m) => m.stamp.0,
            _ => [0; 8],
        };
        let parameters = [
            size[0],
            size[1],
            dst.stride(),
            src.map_or(0, Region::stride),
            x,
            y,
            dab.radius_px.to_bits(),
            dab.hardness.to_bits(),
            strength.to_bits(),
            op,
            u32::from(self.locked),
            color,
            origin[0].cast_unsigned(),
            origin[1].cast_unsigned(),
            fraction[0],
            fraction[1],
            dst_first,
            dst_gap,
            src_first,
            src_gap,
            material,
            dynamics,
            0,
            0,
            stamp[0],
            stamp[1],
            stamp[2],
            stamp[3],
            stamp[4],
            stamp[5],
            stamp[6],
            stamp[7],
        ];
        Ok(Some(Step {
            dst,
            src,
            halo,
            parameters,
        }))
    }
}

pub(super) struct Pipelines {
    layout: wgpu::BindGroupLayout,
    paint: wgpu::ComputePipeline,
    horizontal: wgpu::ComputePipeline,
    storage: [Option<wgpu::Buffer>; 3],
}

impl Pipelines {
    fn new(device: &wgpu::Device, selection: &wgpu::BindGroupLayout) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nyatidraw-effect-layout"),
            entries: &[0, 1, 2, 3].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: if binding == 0 {
                        wgpu::BufferBindingType::Uniform
                    } else {
                        wgpu::BufferBindingType::Storage {
                            read_only: binding == 1,
                        }
                    },
                    has_dynamic_offset: binding == 0,
                    min_binding_size: if binding == 0 {
                        NonZeroU64::new(DAB_BYTES)
                    } else {
                        None
                    },
                },
                count: None,
            }),
        });
        let pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nyatidraw-effect-pipeline"),
            bind_group_layouts: &[Some(&layout), Some(selection)],
            ..Default::default()
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nyatidraw-effect"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("blend.wgsl"),
                    include_str!("material.wgsl"),
                    include_str!("effects.wgsl")
                )
                .into(),
            ),
        });
        let kernel = |name| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline),
                module: &module,
                entry_point: Some(name),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        Self {
            layout,
            paint: kernel("paint"),
            horizontal: kernel("horizontal"),
            storage: [None, None, None],
        }
    }

    fn prepare(&mut self, device: &wgpu::Device, steps: &[Step]) -> Result<()> {
        let mut sizes = [16_u64; 3];
        for step in steps {
            sizes[1] = sizes[1].max(step.dst.bytes());
            if let Some(src) = step.src {
                sizes[0] = sizes[0].max(src.bytes());
                if step.halo > 0 {
                    sizes[2] =
                        sizes[2].max(u64::from(step.dst.size[0]) * u64::from(src.size[1]) * 16);
                }
            }
        }
        let limit = super::storage_buffer_limit(device);
        for (slot, size) in self.storage.iter_mut().zip(sizes) {
            if size > limit {
                return Err(LiveStrokeError::EffectLimit);
            }
            if slot.as_ref().is_none_or(|buf| buf.size() < size) {
                *slot = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("nyatidraw-effect-window"),
                    size: size.next_power_of_two().min(limit),
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_SRC
                        | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
        }
        Ok(())
    }

    fn encode(
        &self,
        scene: &GpuCompositeScene,
        layer: LayerId,
        painter: &GpuRoundDabPainter,
        steps: &[Step],
        batch: &Batch,
    ) {
        let device = &scene.device;
        let stride = u32::try_from(DAB_BYTES)
            .expect("fixed-size effect parameters")
            .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment);
        let mut params = Vec::with_capacity(steps.len() * stride as usize);
        for step in steps {
            let len = params.len();
            params.extend(step.parameters.iter().flat_map(|word| word.to_le_bytes()));
            params.resize(len + stride as usize, 0);
        }
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("nyatidraw-effect-dabs"),
            contents: &params,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let [src, dst, sums] = self
            .storage
            .each_ref()
            .map(|b| b.as_ref().expect("prepared scratch"));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nyatidraw-effect-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniforms,
                        offset: 0,
                        size: NonZeroU64::new(DAB_BYTES),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: src.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: dst.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: sums.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        for (i, step) in steps.iter().enumerate() {
            if let Some(region) = step.src {
                encoder.clear_buffer(src, 0, Some(region.bytes()));
                region.transfer(scene, layer, &mut encoder, src, None);
            }
            step.dst.transfer(scene, layer, &mut encoder, dst, None);
            let [width, height] = step.dst.size;
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_bind_group(
                    0,
                    &group,
                    &[u32::try_from(i).expect("bounded batch") * stride],
                );
                pass.set_bind_group(1, &painter.selection.group, &[]);
                if step.halo > 0 {
                    pass.set_pipeline(&self.horizontal);
                    pass.dispatch_workgroups(
                        width.div_ceil(8),
                        (height + 2 * step.halo).div_ceil(8),
                        1,
                    );
                }
                pass.set_pipeline(&self.paint);
                pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            }
            step.dst
                .transfer(scene, layer, &mut encoder, dst, Some(batch));
        }
        scene.queue.submit([encoder.finish()]);
    }
}

impl GpuCompositeScene {
    /// Installs a neighborhood or blend operation before the first dab.
    ///
    /// # Errors
    /// Returns an error for stale tokens and changes to a stroke in progress.
    pub fn set_brush_effect(
        &mut self,
        token: LiveStrokeToken,
        effect: BrushEffect,
        locked: bool,
    ) -> Result<()> {
        if !self.validate_live_token(token)?.dirty_tiles.is_empty() {
            return Err(LiveStrokeError::AlreadyActive(token));
        }
        self.live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?
            .effect = Some(Stroke {
            effect,
            locked,
            previous: None,
        });
        Ok(())
    }

    pub(super) fn paint_effect(
        &mut self,
        mut effect: Stroke,
        painter: &GpuRoundDabPainter,
        token: LiveStrokeToken,
        dabs: &[BrushDab],
        batch: &Batch,
        mut protected: BTreeSet<SparseSurfaceKey>,
    ) -> Result<PaintSubmission> {
        let mut steps = Vec::with_capacity(dabs.len().min(512));
        let mut sources = BTreeSet::new();
        let layer = token.layer;
        for &dab in dabs {
            let Some(step) = effect.step(dab)? else {
                continue;
            };
            if !step.dst.keys(layer).any(|key| batch.contains_key(&key)) {
                continue;
            }
            if let Some(src) = step.src {
                for key in src.keys(layer) {
                    if tile_requires_sparse(key.coordinate(), self.document_size)
                        && self.sparse_raster_has_original(key)
                    {
                        sources.insert(key);
                        protected.insert(SparseSurfaceKey::Raster(key));
                    }
                }
            }
            steps.push(step);
        }
        for key in sources {
            self.ensure_sparse_raster(key, &protected)
                .map_err(|()| LiveStrokeError::SparseAtlasExhausted)?;
        }
        if !steps.is_empty() {
            let kernels = self
                .effects
                .get_or_insert_with(|| Pipelines::new(&self.device, &painter.selection.layout));
            kernels.prepare(&self.device, &steps)?;
            let kernels = self.effects.as_ref().expect("initialized pipelines");
            for chunk in steps.chunks(512) {
                kernels.encode(self, layer, painter, chunk, batch);
            }
        }
        self.live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?
            .effect = Some(effect);
        Ok(PaintSubmission {
            dab_count: u32::try_from(steps.len()).unwrap_or(u32::MAX),
            ..PaintSubmission::default()
        })
    }
}
