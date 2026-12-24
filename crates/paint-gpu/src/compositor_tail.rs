use super::{
    ActiveLiveStroke, GpuCompositeScene, LiveStrokeError, LiveStrokeToken, SparseSurfaceKey,
    TILE_EDGE, TileKey, WORKING_TEXTURE_FORMAT, effects, tile_region, tile_requires_sparse,
};

type Copy<'a> = wgpu::TexelCopyTextureInfo<'a>;
type Result<T> = std::result::Result<T, LiveStrokeError>;
const FULL: wgpu::Extent3d = wgpu::Extent3d {
    width: TILE_EDGE,
    height: TILE_EDGE,
    depth_or_array_layers: 1,
};

/// Only tiles already painted by this gesture need a second copy. For all other
/// tiles the stroke's original cancellation backup is the settled state.
#[derive(Default)]
pub(super) struct StrokeTail {
    overlap: Vec<TileKey>,
    introduced: Vec<TileKey>,
    effect: Option<effects::Stroke>,
    storage: Vec<wgpu::Texture>,
}

impl StrokeTail {
    fn pending(&self) -> bool {
        !self.overlap.is_empty() || !self.introduced.is_empty()
    }

    fn reserve(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) {
        let mut capacity: usize = self
            .storage
            .iter()
            .map(|s| s.depth_or_array_layers() as usize)
            .sum();
        while capacity < self.overlap.len() {
            let count = (self.overlap.len() - capacity)
                .max(capacity)
                .next_power_of_two()
                .min(super::sparse_bank_layers(device) as usize);
            self.storage
                .push(device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("nyatidraw-settled-stroke-tiles"),
                    size: wgpu::Extent3d {
                        depth_or_array_layers: u32::try_from(count).expect("bank size fits u32"),
                        ..FULL
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                }));
            capacity += count;
        }
    }

    fn saved(&self) -> impl Iterator<Item = (TileKey, Copy<'_>)> {
        let slots = self.storage.iter().flat_map(|texture| {
            (0..texture.depth_or_array_layers()).map(move |z| Copy {
                origin: wgpu::Origin3d { x: 0, y: 0, z },
                ..texture.as_image_copy()
            })
        });
        self.overlap.iter().copied().zip(slots)
    }
}

impl GpuCompositeScene {
    pub(super) fn require_settled_ink(&self, token: LiveStrokeToken) -> Result<&ActiveLiveStroke> {
        let stroke = self.validate_live_token(token)?;
        if stroke.tail.pending() {
            return Err(LiveStrokeError::UnsettledTail);
        }
        Ok(stroke)
    }

    fn working_copy(&self, key: TileKey) -> Result<Copy<'_>> {
        let active = self
            .live_stroke
            .as_ref()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        if let Some(mask) = &active.mask {
            return self
                .mask_surfaces
                .get(&mask.key(key))
                .map(|tile| tile.texture.as_image_copy())
                .ok_or(LiveStrokeError::UnknownLayer(key.layer));
        }
        if tile_requires_sparse(key.coordinate(), self.document_size) {
            return self.atlas_copy(SparseSurfaceKey::Raster(key));
        }
        let ([x, y], _) = tile_region(key.coordinate(), self.document_size)
            .ok_or(LiveStrokeError::UnknownLayer(key.layer))?;
        Ok(Copy {
            origin: wgpu::Origin3d { x, y, z: 0 },
            ..self.rasters[&key.layer].tile.texture.as_image_copy()
        })
    }

    fn atlas_copy(&self, key: SparseSurfaceKey) -> Result<Copy<'_>> {
        let tile = &self
            .sparse_atlas
            .surface(key)
            .ok_or(LiveStrokeError::SparseAtlasExhausted)?
            .tile;
        Ok(Copy {
            origin: tile.copy_origin,
            ..tile.texture.as_image_copy()
        })
    }

    pub(super) fn checkpoint_tail(&mut self, keys: impl Iterator<Item = TileKey>) -> Result<()> {
        let stroke = self
            .live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        let mut tail = std::mem::take(&mut stroke.tail);
        tail.effect = stroke.effect;
        for key in keys {
            if stroke.dirty_tiles.contains(&key) {
                tail.overlap.push(key);
            } else {
                tail.introduced.push(key);
            }
        }
        if !tail.overlap.is_empty() {
            let format = if stroke.mask.is_some() {
                wgpu::TextureFormat::R8Unorm
            } else {
                WORKING_TEXTURE_FORMAT
            };
            tail.reserve(&self.device, format);
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("nyatidraw-save-settled-stroke"),
                });
            for (key, destination) in tail.saved() {
                encoder.copy_texture_to_texture(self.working_copy(key)?, destination, FULL);
            }
            self.queue.submit([encoder.finish()]);
        }
        self.live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?
            .tail = tail;
        Ok(())
    }

    fn restore_color_tile(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        key: TileKey,
        saved: Option<Copy<'_>>,
    ) -> Result<()> {
        let sparse = tile_requires_sparse(key.coordinate(), self.document_size);
        if sparse {
            let source = match saved {
                Some(copy) => copy,
                None => self.atlas_copy(SparseSurfaceKey::LiveBackup(key))?,
            };
            encoder.copy_texture_to_texture(source, self.working_copy(key)?, FULL);
        }
        if let Some(([x, y], [width, height])) = tile_region(key.coordinate(), self.document_size) {
            let origin = wgpu::Origin3d { x, y, z: 0 };
            let source = saved.unwrap_or_else(|| Copy {
                origin,
                ..self.live_backup.texture.as_image_copy()
            });
            let target = Copy {
                origin,
                ..self.rasters[&key.layer].tile.texture.as_image_copy()
            };
            encoder.copy_texture_to_texture(
                source,
                target,
                wgpu::Extent3d {
                    width,
                    height,
                    ..FULL
                },
            );
        }
        Ok(())
    }

    /// Restore the settled layer before replacing the tip or reading back final ink.
    ///
    /// # Errors
    /// A stale token or missing resident tile requires cancelling the stroke.
    pub fn discard_live_preview(&mut self, token: LiveStrokeToken) -> Result<()> {
        if !self.validate_live_token(token)?.tail.pending() {
            return Ok(());
        }
        let active = self
            .live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        let mut tail = std::mem::take(&mut active.tail);
        active.effect = tail.effect.take();
        let is_mask = active.mask.is_some();
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-restore-settled-stroke"),
            });
        for (key, saved) in tail.saved() {
            if is_mask {
                encoder.copy_texture_to_texture(saved, self.working_copy(key)?, FULL);
            } else {
                self.restore_color_tile(&mut encoder, key, Some(saved))?;
            }
        }
        if !is_mask {
            for &key in &tail.introduced {
                self.restore_color_tile(&mut encoder, key, None)?;
            }
        }
        self.queue.submit([encoder.finish()]);
        let active = self
            .live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?;
        for &key in &tail.introduced {
            active.dirty_tiles.remove(&key);
            if let Some(mask) = active.mask.as_mut() {
                let coverage = mask.key(key);
                if let Some(original) = mask.original.remove(&coverage) {
                    if let Some(tile) = original {
                        self.mask_surfaces.insert(coverage, tile);
                    } else {
                        self.mask_surfaces.remove(&coverage);
                    }
                }
            }
        }
        for key in tail.introduced.drain(..) {
            if !is_mask && tile_requires_sparse(key.coordinate(), self.document_size) {
                self.prune_sparse_coordinate(key.coordinate());
            }
            self.invalidate_raster_tile(key.layer, key.coordinate())
                .map_err(|_| LiveStrokeError::UnknownLayer(key.layer))?;
        }
        for key in tail.overlap.drain(..) {
            self.invalidate_raster_tile(key.layer, key.coordinate())
                .map_err(|_| LiveStrokeError::UnknownLayer(key.layer))?;
        }
        self.live_stroke
            .as_mut()
            .ok_or(LiveStrokeError::NoActiveStroke)?
            .tail = tail;
        Ok(())
    }
}
