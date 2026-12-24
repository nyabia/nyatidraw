use wgpu::util::DeviceExt;

pub(super) const MAX_MASK_BYTES: usize = 128 * 1024 * 1024;

pub(super) struct MaskBuffers {
    pub layout: wgpu::BindGroupLayout,
    pub binding: wgpu::BindGroup,
    transfer: wgpu::Buffer,
    pub(super) coverage: wgpu::Buffer,
    capacity: usize,
}

impl MaskBuffers {
    pub fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nyatidraw-composite-color-and-coverage"),
            entries: &[0, 1].map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }),
        });
        let bytes: Vec<_> = nyatidraw_tiles::color::layer_color_transfer_tables()
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        let transfer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("nyatidraw-layer-color-transfer"),
            contents: &bytes,
            usage: wgpu::BufferUsages::STORAGE,
        });
        let coverage = create_buffer(device, 4);
        let binding = bind(device, &layout, &transfer, &coverage);
        Self {
            layout,
            binding,
            transfer,
            coverage,
            capacity: 4,
        }
    }

    pub fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bytes: &[u8],
    ) -> Result<(), super::CompositeRenderError> {
        let required = bytes.len().max(4);
        let max_binding_size =
            usize::try_from(super::storage_buffer_limit(device)).unwrap_or(usize::MAX);
        if required > MAX_MASK_BYTES || required > max_binding_size {
            return Err(super::CompositeRenderError::TooManyChildren);
        }
        if required > self.capacity {
            let capacity = required.next_power_of_two();
            if capacity > max_binding_size {
                return Err(super::CompositeRenderError::TooManyChildren);
            }
            self.capacity = capacity;
            self.coverage = create_buffer(device, self.capacity);
            self.binding = bind(device, &self.layout, &self.transfer, &self.coverage);
        }
        if !bytes.is_empty() {
            queue.write_buffer(&self.coverage, 0, bytes);
        }
        Ok(())
    }
}

fn create_buffer(device: &wgpu::Device, bytes: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("nyatidraw-composite-mask-coverage"),
        size: bytes as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    transfer: &wgpu::Buffer,
    coverage: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("nyatidraw-composite-mask-binding"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: transfer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: coverage.as_entire_binding(),
            },
        ],
    })
}

use super::{GpuCompositeScene, LayerId, LiveStrokeError, LiveStrokeToken};
use crate::{GpuRoundDabPainter, GpuWorkingTile, PaintSubmission};
use nyatidraw_document::LayerMask;
use nyatidraw_tiles::{COVERAGE_TILE_BYTE_LEN, CoverageTileKey, TILE_EDGE, TileKey};
use std::collections::BTreeMap;

pub(super) const PADDED_BYTES: usize =
    wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize * TILE_EDGE as usize;
const TILE_SIZE: wgpu::Extent3d = wgpu::Extent3d {
    width: TILE_EDGE,
    height: TILE_EDGE,
    depth_or_array_layers: 1,
};

pub(super) fn copy_mask(
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    target: &wgpu::Buffer,
    offset: u64,
) {
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: target,
            layout: wgpu::TexelCopyBufferLayout {
                offset,
                bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                rows_per_image: None,
            },
        },
        TILE_SIZE,
    );
}

pub(super) struct LiveMask {
    mask: LayerMask,
    pub(super) original: BTreeMap<CoverageTileKey, Option<GpuWorkingTile>>,
}

impl LiveMask {
    pub(super) fn key(&self, key: TileKey) -> CoverageTileKey {
        CoverageTileKey {
            mask: self.mask.id,
            mip: 0,
            x: key.x,
            y: key.y,
        }
    }
}

impl GpuCompositeScene {
    #[must_use]
    pub fn has_live_mask(&self) -> bool {
        self.live_stroke.as_ref().is_some_and(|s| s.mask.is_some())
    }

    /// Redirects this stroke to linear R8 mask coverage. The image is never a render target.
    ///
    /// # Errors
    /// Rejects a stale mask owner or a target switch after Begin.
    pub fn set_mask_brush(
        &mut self,
        token: LiveStrokeToken,
        mask: LayerMask,
        color: [u8; 4],
        erase: bool,
        selection: Option<&crate::GpuSelectionMask>,
    ) -> Result<(), LiveStrokeError> {
        let stroke = self.validate_live_token(token)?;
        if !stroke.dirty_tiles.is_empty() || stroke.effect.is_some() {
            return Err(LiveStrokeError::AlreadyActive(token));
        }
        if self.tree.raster(token.layer).and_then(|layer| layer.mask) != Some(mask) {
            return Err(LiveStrokeError::UnknownLayer(token.layer));
        }
        let [luma, a] = nyatidraw_tiles::color::mask_luminance(color).map(f32::from);
        let rgba = if erase {
            [1.; 4]
        } else {
            [luma / a.max(1.), 0., 0., a / 255.]
        };
        let painter = self.mask_painter.get_or_insert_with(|| {
            GpuRoundDabPainter::new_with_blend(
                &self.device,
                &self.queue,
                rgba,
                wgpu::BlendState::ALPHA_BLENDING,
                false,
                wgpu::TextureFormat::R8Unorm,
            )
        });
        painter.set_brush_rgba(rgba);
        painter.set_selection_mask(selection);
        self.live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?
            .mask = Some(LiveMask {
            mask,
            original: BTreeMap::new(),
        });
        Ok(())
    }

    pub(super) fn apply_mask_dabs(
        &mut self,
        token: LiveStrokeToken,
        dabs: &[nyatidraw_brush::BrushDab],
        preview: bool,
    ) -> Result<PaintSubmission, LiveStrokeError> {
        let painter = self
            .mask_painter
            .as_ref()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        let limit = MAX_MASK_BYTES / COVERAGE_TILE_BYTE_LEN;
        let batch = super::bin_live_dabs(token.layer, dabs, [0, 0], &painter.selection, limit)?;
        if preview && !batch.is_empty() {
            self.checkpoint_tail(batch.keys().copied())?;
        }
        let painter = self
            .mask_painter
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        let active = self
            .live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        let mask = active
            .mask
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        let missing = batch
            .keys()
            .filter(|key| !self.mask_surfaces.contains_key(&mask.key(**key)))
            .count();
        let new_dirty = batch
            .keys()
            .filter(|key| !active.dirty_tiles.contains(*key))
            .count();
        if self.mask_surfaces.len().saturating_add(missing) > limit
            || active.dirty_tiles.len().saturating_add(new_dirty)
                > usize::try_from(self.device.limits().max_buffer_size).unwrap_or(usize::MAX)
                    / PADDED_BYTES
        {
            return Err(LiveStrokeError::EffectLimit);
        }
        let mut count = 0u32;
        let mut fill = None;
        for (&key, indices) in &batch {
            let coverage = mask.key(key);
            if active.dirty_tiles.insert(key) {
                let previous = self.mask_surfaces.remove(&coverage);
                let tile = mask_tile(
                    &self.device,
                    &self.queue,
                    previous.as_ref(),
                    self.mask_tiles.get(&coverage).map_or_else(
                        || {
                            fill.get_or_insert_with(|| {
                                vec![mask.mask.default_coverage; COVERAGE_TILE_BYTE_LEN]
                            })
                            .as_slice()
                        },
                        AsRef::as_ref,
                    ),
                );
                self.mask_surfaces.insert(coverage, tile);
                mask.original.insert(coverage, previous);
            }
            let target = &self.mask_surfaces[&coverage];
            let (x, y) = key.pixel_origin();
            let local = crate::PreparedDabs::new(
                target,
                indices.iter().map(|&index| dabs[index].to_local(x, y)),
            );
            let rendered = painter.apply_prepared_at_origin(target, &local, [x, y]);
            count = count.saturating_add(rendered.dab_count);
        }
        for key in batch.keys() {
            self.invalidate_raster_tile(token.layer, key.coordinate())
                .map_err(|_| LiveStrokeError::UnknownLayer(token.layer))?;
        }
        Ok(PaintSubmission {
            dab_count: count,
            document_dirty: super::signed_dirty_for_keys(batch.keys().copied()),
            dirty: None,
        })
    }

    pub(super) fn cancel_mask_tiles(
        &mut self,
        owner: LayerId,
        mask: LiveMask,
    ) -> Result<(), LiveStrokeError> {
        for (key, previous) in mask.original {
            if let Some(tile) = previous {
                self.mask_surfaces.insert(key, tile);
            } else {
                self.mask_surfaces.remove(&key);
            }
            self.invalidate_raster_tile(owner, key.coordinate())
                .map_err(|_| LiveStrokeError::UnknownLayer(owner))?;
        }
        Ok(())
    }
}

fn mask_tile(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    original: Option<&GpuWorkingTile>,
    pixels: &[u8],
) -> GpuWorkingTile {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("nyatidraw-live-coverage"),
        size: TILE_SIZE,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    if let Some(previous) = original {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_texture(
            previous.texture.as_image_copy(),
            texture.as_image_copy(),
            TILE_SIZE,
        );
        queue.submit([encoder.finish()]);
    } else {
        queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(TILE_EDGE),
                rows_per_image: None,
            },
            TILE_SIZE,
        );
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuWorkingTile {
        texture,
        view,
        copy_origin: wgpu::Origin3d::ZERO,
        width: TILE_EDGE,
        height: TILE_EDGE,
    }
}
