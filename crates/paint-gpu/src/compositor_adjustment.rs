//! Pinned source and raw-layer results for the ordinary clipping/mask stack.
use super::{CompositeSurface, GpuCompositeScene, create_document_texture, storage_buffer_limit};
use nyatidraw_api::{ColorAdjustment, ImageFilter, LayerId, LayerTreeNodeId, TileCoordinate};
use nyatidraw_tiles::{
    ContentRoot, TILE_BYTE_LEN, TILE_EDGE, TileKey, TileSnapshot, adjustment_tiles,
};
use std::{collections::BTreeMap, num::NonZeroU64};
use wgpu::BufferUsages as Usage;

type Selection<'a> = Option<([i32; 2], [u32; 2], &'a [u8])>;
type Plane = Option<([i32; 2], [u32; 2])>;
const BATCH: usize = 64;
const UNIFORM_BYTES: usize = 224;
// Two selection offsets and nine sparse source slots per output tile.
const MASK_OFFSET: u64 = 11 * 1024 * 4;
const MAX_COORDINATE: i64 = 1 << 22;
const _: () = assert!(TILE_EDGE == 128 && ColorAdjustment::MAX_BLUR_RADIUS_PX == 32);

pub(super) struct Pipeline {
    layout: wgpu::BindGroupLayout,
    rows: wgpu::ComputePipeline,
    adjust: wgpu::ComputePipeline,
    pub(super) tile: CompositeSurface,
}

impl Pipeline {
    fn new(scene: &GpuCompositeScene) -> Self {
        let device = &scene.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nyatidraw-adjustment"),
            entries: &[0, 1, 2, 3, 4].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: if binding == 0 {
                        wgpu::BufferBindingType::Uniform
                    } else {
                        wgpu::BufferBindingType::Storage {
                            read_only: binding <= 2,
                        }
                    },
                    has_dynamic_offset: binding == 0,
                    min_binding_size: if binding == 0 {
                        NonZeroU64::new(UNIFORM_BYTES as u64)
                    } else {
                        None
                    },
                },
                count: None,
            }),
        });
        let pipeline = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nyatidraw-adjustment"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nyatidraw-adjustment"),
            source: wgpu::ShaderSource::Wgsl(include_str!("adjustment.wgsl").into()),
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
        let tile = create_document_texture(
            device,
            &scene.queue,
            [TILE_EDGE; 2],
            "nyatidraw-adjusted-tile",
        );
        Self {
            layout,
            rows: kernel("blur_rows"),
            adjust: kernel("adjust"),
            tile: CompositeSurface::new(tile, device, &scene.source_layout),
        }
    }
}

pub(super) struct Preview {
    layer: LayerId,
    root: ContentRoot,
    plane: Plane,
    locked: bool,
    slots: BTreeMap<TileKey, u32>,
    table: wgpu::Buffer,
    pub(super) keys: Vec<TileKey>,
    pub(super) output: wgpu::Buffer,
    pub(super) capacity: usize,
    pub(super) generation: u32,
    scratch: wgpu::Buffer,
    params: wgpu::Buffer,
    group: wgpu::BindGroup,
}

fn storage(device: &wgpu::Device, size: u64, usage: Usage) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("nyatidraw-adjustment-tiles"),
        size,
        usage: Usage::STORAGE | usage,
        mapped_at_creation: false,
    })
}

fn uniform_stride(device: &wgpu::Device) -> u32 {
    u32::try_from(UNIFORM_BYTES)
        .expect("fixed size")
        .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment)
}

fn kernel_radius(value: ColorAdjustment) -> u16 {
    match value.filter {
        ImageFilter::Sharpen { radius, .. } => radius.into(),
        _ => value.output_radius(),
    }
}

fn needs_rows(value: ColorAdjustment) -> bool {
    kernel_radius(value) != 0 || matches!(value.filter, ImageFilter::Mosaic { .. })
}

fn filter_words(value: ImageFilter) -> [u32; 4] {
    let rgb = |[r, g, b]: [u8; 3]| u32::from_le_bytes([r, g, b, 255]);
    match value {
        ImageFilter::None => [0; 4],
        ImageFilter::Levels {
            black,
            white,
            gamma_percent,
        } => [1, black.into(), white.into(), gamma_percent.into()],
        ImageFilter::Balance { red, green, blue } => [
            2,
            i32::from(red).cast_unsigned(),
            i32::from(green).cast_unsigned(),
            i32::from(blue).cast_unsigned(),
        ],
        ImageFilter::Grayscale { amount } => [3, amount.into(), 0, 0],
        ImageFilter::Invert { amount } => [4, amount.into(), 0, 0],
        ImageFilter::GradientMap {
            shadows,
            lights,
            amount,
        } => [5, amount.into(), rgb(shadows), rgb(lights)],
        ImageFilter::Threshold { cutoff, amount } => [6, amount.into(), cutoff.into(), 0],
        ImageFilter::Posterize { steps, amount } => [7, amount.into(), steps.into(), 0],
        ImageFilter::Noise { amount, scale } => [8, amount.into(), scale.into(), 0],
        ImageFilter::Mosaic { block, amount } => [9, amount.into(), block.into(), 0],
        ImageFilter::Sharpen { amount, .. } => [10, amount.into(), 0, 0],
        ImageFilter::PixelOutline { color, amount, .. } => [11, amount.into(), rgb(color), 0],
    }
}

fn source_slots(
    source: &TileSnapshot,
    layer: LayerId,
    plane: Plane,
    max_bytes: u64,
) -> Result<BTreeMap<TileKey, u32>, String> {
    let mut slots = BTreeMap::new();
    for key in source.keys().filter(|key| key.layer == layer) {
        if let Some((origin, size)) = plane {
            let (x, y) = key.pixel_origin();
            let pad = i64::from(ColorAdjustment::MAX_BLUR_RADIUS_PX);
            if [x, y].into_iter().enumerate().any(|(i, start)| {
                start - pad >= i64::from(origin[i]) + i64::from(size[i])
                    || start + i64::from(TILE_EDGE) + pad <= i64::from(origin[i])
            }) {
                continue;
            }
        }
        if (slots.len() as u64 + 1) * TILE_BYTE_LEN as u64 > max_bytes {
            return Err("Adjustment source exceeds GPU storage".into());
        }
        slots.insert(
            key,
            u32::try_from(slots.len() + 1).expect("bounded source slots"),
        );
    }
    Ok(slots)
}

impl Preview {
    fn pin(
        scene: &mut GpuCompositeScene,
        source: &TileSnapshot,
        layer: LayerId,
        locked: bool,
        selection: Selection<'_>,
        capacity: usize,
        rows: bool,
    ) -> Result<Self, String> {
        let plane = selection.map(|(origin, size, _)| (origin, size));
        let device = &scene.device;
        let slots = source_slots(source, layer, plane, storage_buffer_limit(device))?;
        let count = capacity.max(1);
        let input_bytes = (slots.len().max(1) * TILE_BYTE_LEN) as u64;
        let table_bytes = MASK_OFFSET
            + selection.map_or(0, |(_, _, bytes)| (bytes.len() as u64).next_multiple_of(4));
        let output_bytes = (count * (TILE_BYTE_LEN + 4)) as u64;
        let scratch_bytes = if rows {
            count.min(BATCH) as u64 * 128 * 192 * 16
        } else {
            16
        };
        let params_bytes = u64::from(uniform_stride(device)) * count.div_ceil(BATCH) as u64;
        let buffers = [
            input_bytes,
            table_bytes,
            output_bytes,
            scratch_bytes,
            params_bytes,
        ];
        if buffers
            .iter()
            .any(|&size| size > storage_buffer_limit(device))
            || !scene.fit_workspace_cache(
                buffers.iter().sum::<u64>() + output_bytes + TILE_BYTE_LEN as u64,
            )
        {
            return Err("Adjustment exceeds GPU memory budget".into());
        }
        let device = &scene.device;
        let input = storage(device, input_bytes, Usage::COPY_DST);
        for (&key, &slot) in &slots {
            let tile = source.get(key).ok_or("Missing adjustment source")?;
            scene.queue.write_buffer(
                &input,
                u64::from(slot - 1) * TILE_BYTE_LEN as u64,
                tile.pixels(),
            );
        }
        let table = storage(device, table_bytes, Usage::COPY_DST);
        if let Some((_, _, bytes)) = selection {
            let aligned = bytes.len() & !3;
            if aligned != 0 {
                scene
                    .queue
                    .write_buffer(&table, MASK_OFFSET, &bytes[..aligned]);
            }
            if aligned != bytes.len() {
                let mut tail = [0; 4];
                tail[..bytes.len() - aligned].copy_from_slice(&bytes[aligned..]);
                scene
                    .queue
                    .write_buffer(&table, MASK_OFFSET + aligned as u64, &tail);
            }
        }
        let output = storage(device, output_bytes, Usage::COPY_SRC);
        let scratch = storage(device, scratch_bytes, Usage::empty());
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nyatidraw-adjustment-uniform"),
            size: params_bytes,
            usage: Usage::UNIFORM | Usage::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nyatidraw-adjustment"),
            layout: &scene
                .adjustment_pipeline
                .as_ref()
                .expect("lazy pipeline")
                .layout,
            entries: &[0, 1, 2, 3, 4].map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: if binding == 0 {
                    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &params,
                        offset: 0,
                        size: NonZeroU64::new(UNIFORM_BYTES as u64),
                    })
                } else {
                    [&input, &table, &scratch, &output][binding as usize - 1].as_entire_binding()
                },
            }),
        });
        Ok(Self {
            root: source.root(),
            layer,
            plane,
            locked,
            slots,
            table,
            keys: Vec::new(),
            capacity: count,
            generation: 0,
            output,
            scratch,
            params,
            group,
        })
    }

    fn set_keys(&mut self, queue: &wgpu::Queue, keys: Vec<TileKey>) {
        if self.keys == keys {
            return;
        }
        let (origin, _) = self.plane.unwrap_or_default();
        let mut bytes = Vec::with_capacity(keys.len() * 44);
        for &key in &keys {
            let (x, y) = key.pixel_origin();
            for (pos, base) in [x, y].into_iter().zip(origin) {
                let offset =
                    (pos - i64::from(base)).clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                bytes.extend_from_slice(
                    &i32::try_from(offset).expect("clamped offset").to_le_bytes(),
                );
            }
            for y in key.y - 1..=key.y + 1 {
                for x in key.x - 1..=key.x + 1 {
                    let slot = self
                        .slots
                        .get(&TileKey { x, y, ..key })
                        .copied()
                        .unwrap_or(0);
                    bytes.extend_from_slice(&slot.to_le_bytes());
                }
            }
        }
        if !bytes.is_empty() {
            queue.write_buffer(&self.table, 0, &bytes);
        }
        self.keys = keys;
    }

    fn dispatch(
        &mut self,
        scene: &GpuCompositeScene,
        value: ColorAdjustment,
    ) -> Result<(), String> {
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or("Adjustment generation exhausted")?;
        let pipeline = scene.adjustment_pipeline.as_ref().expect("lazy pipeline");
        let stride = uniform_stride(&scene.device);
        let ([ox, oy], [width, height]) = self.plane.unwrap_or_default();
        let radius = u32::from(kernel_radius(value));
        let mut params = [0; UNIFORM_BYTES];
        let words = [
            0,
            radius,
            u32::from(self.locked),
            width,
            height,
            (f32::from(value.hue_degrees) / 60.).to_bits(),
            (1. + f32::from(value.saturation_percent) / 100.).to_bits(),
            (1. + f32::from(value.value_percent) / 100.).to_bits(),
            (f32::from(value.brightness_percent) / 100.).to_bits(),
            (1. + f32::from(value.contrast_percent) / 100.).to_bits(),
            u32::try_from(self.capacity * TILE_BYTE_LEN / 4).expect("bounded tile count"),
            self.generation,
        ];
        for (dst, word) in params.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *dst = word.to_le_bytes();
        }
        let layout = filter_words(value.filter)
            .into_iter()
            .chain([ox.cast_unsigned(), oy.cast_unsigned()]);
        for (dst, word) in params[192..].as_chunks_mut::<4>().0.iter_mut().zip(layout) {
            *dst = word.to_le_bytes();
        }
        if radius > 0 && !matches!(value.filter, ImageFilter::PixelOutline { .. }) {
            let sigma = f32::from(kernel_radius(value)) / 2.;
            let weights: Vec<_> = (0..=kernel_radius(value))
                .map(|i| (-0.5 * (f32::from(i) / sigma).powi(2)).exp())
                .collect();
            let total = weights[0] + 2. * weights[1..].iter().sum::<f32>();
            for (dst, weight) in params[48..].as_chunks_mut::<4>().0.iter_mut().zip(weights) {
                *dst = (weight / total).to_le_bytes();
            }
        }
        let mut encoder = scene
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            for (batch, chunk) in self.keys.chunks(BATCH).enumerate() {
                let offset = u32::try_from(batch).expect("bounded batch") * stride;
                params[..4].copy_from_slice(
                    &u32::try_from(batch * BATCH)
                        .expect("tile index")
                        .to_le_bytes(),
                );
                scene
                    .queue
                    .write_buffer(&self.params, u64::from(offset), &params);
                pass.set_bind_group(0, &self.group, &[offset]);
                let count = u32::try_from(chunk.len()).expect("bounded batch");
                if needs_rows(value) {
                    let rows = match value.filter {
                        ImageFilter::Mosaic { block, .. } => 128 / u32::from(block),
                        _ => 128 + radius * 2,
                    };
                    pass.set_pipeline(&pipeline.rows);
                    pass.dispatch_workgroups(1, rows, count);
                }
                pass.set_pipeline(&pipeline.adjust);
                pass.dispatch_workgroups(16, 16, count);
            }
        }
        let submission = scene.queue.submit([encoder.finish()]);
        #[cfg(not(target_arch = "wasm32"))]
        submission.ok_or("Adjustment submission failed")?;
        #[cfg(target_arch = "wasm32")]
        let _ = submission;
        Ok(())
    }
}

impl GpuCompositeScene {
    #[must_use]
    pub const fn has_adjustment_preview(&self) -> bool {
        self.adjustment_preview.is_some()
    }

    pub fn end_adjustment_preview(&mut self) {
        if let Some(preview) = self.adjustment_preview.take() {
            self.invalidate_adjustment(&preview);
        }
    }

    /// Stage a raw-layer preview without changing the original. The caller pins
    /// selection coverage until the session ends.
    /// # Errors
    /// Rejects stale, locked, invalid or oversized edits and discards failed previews.
    pub fn stage_adjustment_preview(
        &mut self,
        source: &TileSnapshot,
        target: LayerId,
        selection: Selection<'_>,
        adjustment: ColorAdjustment,
    ) -> Result<(), String> {
        let old = self.adjustment_preview.take();
        if let Some(preview) = &old {
            self.invalidate_adjustment(preview);
        }
        if adjustment.is_identity() {
            return Ok(());
        }
        let layer = self.tree.raster(target).ok_or("Unknown adjustment layer")?;
        let locked = layer.alpha_locked;
        if layer.locked
            || self.live_stroke.is_some()
            || self.affine_preview.is_some()
            || self.move_preview.is_some()
            || self
                .sparse_preview_tiles
                .iter()
                .any(|key| key.layer == target)
        {
            return Err("Adjustment layer is locked or busy".into());
        }
        let plane = selection.map(|(origin, size, _)| (origin, size));
        if selection
            .is_some_and(|(_, [w, h], bytes)| u64::from(w) * u64::from(h) != bytes.len() as u64)
        {
            return Err("Invalid adjustment coverage".into());
        }
        let keys = adjustment_tiles(source, target, locked, plane, adjustment)?;
        if keys.iter().any(|key| {
            let (x, y) = key.pixel_origin();
            [x, y]
                .into_iter()
                .any(|p| p < -MAX_COORDINATE || p + i64::from(TILE_EDGE) > MAX_COORDINATE)
        }) {
            return Err("Adjustment outside GPU coordinates".into());
        }
        if self.adjustment_pipeline.is_none() {
            self.adjustment_pipeline = Some(Pipeline::new(self));
        }
        let rows = needs_rows(adjustment);
        let mut preview = match old {
            Some(old)
                if old.root != source.root()
                    || old.layer != target
                    || old.plane != plane
                    || old.locked != locked =>
            {
                return Err("Adjustment source changed".into());
            }
            Some(old) if old.capacity >= keys.len() && (!rows || old.scratch.size() > 16) => old,
            _ => {
                let capacity = if adjustment.output_radius() != 0 && !locked {
                    let max = ColorAdjustment {
                        blur_radius_px: ColorAdjustment::MAX_BLUR_RADIUS_PX,
                        ..ColorAdjustment::default()
                    };
                    adjustment_tiles(source, target, locked, plane, max)
                        .map_or(1024, |tiles| tiles.len())
                } else {
                    keys.len()
                };
                Preview::pin(self, source, target, locked, selection, capacity, rows)?
            }
        };
        preview.set_keys(&self.queue, keys);
        preview.dispatch(self, adjustment)?;
        self.invalidate_adjustment(&preview);
        self.adjustment_preview = Some(preview);
        Ok(())
    }

    fn invalidate_adjustment(&mut self, preview: &Preview) {
        if let Some(groups) = self.tree.ancestors(LayerTreeNodeId::Raster(preview.layer)) {
            for tile in &preview.keys {
                self.invalidate_preview_tile(&groups, tile.coordinate());
            }
        }
    }

    pub(super) fn adjustment_touches(&self, layer: LayerId, tile: TileCoordinate) -> bool {
        self.adjustment_preview.as_ref().is_some_and(|p| {
            layer == p.layer
                && p.keys
                    .binary_search(&TileKey {
                        layer,
                        mip: 0,
                        x: tile.x,
                        y: tile.y,
                    })
                    .is_ok()
        })
    }

    pub(super) fn copy_adjusted_tile(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        tile: TileCoordinate,
    ) {
        let preview = self.adjustment_preview.as_ref().expect("active adjustment");
        let key = TileKey {
            layer: preview.layer,
            mip: 0,
            x: tile.x,
            y: tile.y,
        };
        let slot = preview
            .keys
            .binary_search(&key)
            .expect("adjusted stack source");
        let surface = &self
            .adjustment_pipeline
            .as_ref()
            .expect("lazy pipeline")
            .tile;
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &preview.output,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: (slot * TILE_BYTE_LEN) as u64,
                    bytes_per_row: Some(TILE_EDGE * 4),
                    rows_per_image: Some(TILE_EDGE),
                },
            },
            surface.tile.texture.as_image_copy(),
            wgpu::Extent3d {
                width: TILE_EDGE,
                height: TILE_EDGE,
                depth_or_array_layers: 1,
            },
        );
    }
}
