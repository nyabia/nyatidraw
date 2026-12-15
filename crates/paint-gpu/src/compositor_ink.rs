use std::collections::BTreeMap;

use nyatidraw_tiles::TileSnapshot;

use super::{
    ClosedSparseTile, GpuCompositeScene, LayerId, LiveStrokeError, LiveStrokeToken,
    RGBA8_BYTES_PER_PIXEL, SparseSurfaceKey, TILE_BYTE_LEN, TILE_EDGE, TileKey, has_off_page_ink,
    tile_region, tile_requires_sparse,
};
use crate::GpuReadbackError;

const ROW_BYTES: u32 = TILE_EDGE * RGBA8_BYTES_PER_PIXEL;
const _: () = assert!(ROW_BYTES.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));

#[derive(Debug)]
pub enum GpuInkReadbackError {
    Stroke(LiveStrokeError),
    SizeOverflow,
    BufferLimit { bytes: u64, limit: u64 },
    MissingTile(TileKey),
}

/// One submitted copy of a stroke's dirty base-mip tiles, independent of the
/// scene's lifetime. No texture access is needed once the copy is queued.
pub struct GpuInkReadback {
    buffer: Option<wgpu::Buffer>,
    keys: Vec<TileKey>,
}

impl GpuInkReadback {
    /// Map this buffer for reading, then call [`Self::into_tiles`]. An empty
    /// stroke has no buffer and needs no map operation.
    #[must_use]
    pub const fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }

    /// Copies top-down, row-major linear premultiplied RGBA8 into owned tiles.
    ///
    /// # Errors
    /// Returns a mapped-range error if the browser cannot provide the bytes.
    /// # Panics
    /// On native, panics if the caller did not successfully map the buffer.
    pub fn into_tiles(self) -> Result<Vec<(TileKey, Vec<u8>)>, GpuReadbackError> {
        let Some(buffer) = self.buffer else {
            return Ok(Vec::new());
        };
        let mut tiles = Vec::with_capacity(self.keys.len());
        for (index, key) in self.keys.into_iter().enumerate() {
            let offset = (index * TILE_BYTE_LEN) as u64;
            let mapped = buffer
                .slice(offset..offset + TILE_BYTE_LEN as u64)
                .get_mapped_range();
            #[cfg(target_arch = "wasm32")]
            let mapped = mapped.map_err(GpuReadbackError::MapRange)?;
            // Read one view at a time: WebGPU may stage these bytes into WASM
            // memory. Avoid a second full-gesture host allocation.
            tiles.push((key, mapped.to_vec()));
        }
        buffer.unmap();
        Ok(tiles)
    }
}

impl GpuCompositeScene {
    /// Stages dirty tiles in one buffer with one copy submission. For partial
    /// page tiles the complete signed-atlas tile is authoritative, including pixels
    /// past the finite page. The stroke remains open for commit or rollback.
    ///
    /// # Errors
    /// Rejects a stale stroke, missing resident tile, or insufficient buffer limits.
    pub fn copy_live_ink(
        &self,
        token: LiveStrokeToken,
    ) -> Result<GpuInkReadback, GpuInkReadbackError> {
        let active = self
            .validate_live_token(token)
            .map_err(GpuInkReadbackError::Stroke)?;
        if active.dirty_tiles.is_empty() {
            return Ok(GpuInkReadback {
                buffer: None,
                keys: Vec::new(),
            });
        }
        let bytes = u64::try_from(active.dirty_tiles.len())
            .ok()
            .and_then(|count| count.checked_mul(TILE_BYTE_LEN as u64))
            .ok_or(GpuInkReadbackError::SizeOverflow)?;
        let limit = self.device.limits().max_buffer_size;
        if bytes > limit {
            return Err(GpuInkReadbackError::BufferLimit { bytes, limit });
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nyatidraw-live-ink-readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-live-ink-copy"),
            });
        let page = &self.rasters[&token.layer].tile.texture;
        for (index, &key) in active.dirty_tiles.iter().enumerate() {
            let coordinate = key.coordinate();
            let (texture, origin) = if tile_requires_sparse(coordinate, self.document_size) {
                let tile = &self
                    .sparse_atlas
                    .surface(SparseSurfaceKey::Raster(key))
                    .ok_or(GpuInkReadbackError::MissingTile(key))?
                    .tile;
                (&tile.texture, tile.copy_origin)
            } else {
                let ([x, y], _) = tile_region(coordinate, self.document_size)
                    .ok_or(GpuInkReadbackError::MissingTile(key))?;
                (page, wgpu::Origin3d { x, y, z: 0 })
            };
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: index as u64 * TILE_BYTE_LEN as u64,
                        bytes_per_row: Some(ROW_BYTES),
                        rows_per_image: Some(TILE_EDGE),
                    },
                },
                wgpu::Extent3d {
                    width: TILE_EDGE,
                    height: TILE_EDGE,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.queue.submit([encoder.finish()]);
        Ok(GpuInkReadback {
            buffer: Some(buffer),
            keys: active.dirty_tiles.iter().copied().collect(),
        })
    }

    /// Closes a stroke whose GPU result was installed in the canonical snapshot.
    /// Retains the shared CPU tile objects only for signed eviction/reload. This
    /// includes unchanged and erased tiles; nothing is uploaded to the GPU.
    ///
    /// # Errors
    /// Rejects a missing or stale stroke token.
    pub fn commit_materialized_ink(
        &mut self,
        token: LiveStrokeToken,
        snapshot: &TileSnapshot,
    ) -> Result<(), LiveStrokeError> {
        let active = self.take_live_stroke(token)?;
        for key in active.dirty_tiles {
            let coordinate = key.coordinate();
            if !tile_requires_sparse(coordinate, self.document_size) {
                continue;
            }
            self.sparse_preview_tiles.remove(&key);
            if let Some(tile) = snapshot.get(key) {
                self.sparse_closed_tiles
                    .insert(key, ClosedSparseTile::Materialized(tile.clone()));
                if has_off_page_ink(coordinate, self.document_size, tile.pixels()) {
                    self.sparse_coordinates.insert(coordinate);
                    continue;
                }
            } else {
                self.sparse_closed_tiles.remove(&key);
            }
            self.prune_sparse_coordinate(coordinate);
        }
        Ok(())
    }

    pub(super) fn copy_live_boundary_to_page(
        &self,
        layer: LayerId,
        batch: &BTreeMap<TileKey, Vec<usize>>,
    ) -> Result<(), LiveStrokeError> {
        let mut clipped = batch
            .iter()
            .filter_map(|(&key, indices)| {
                if indices.is_empty() {
                    return None;
                }
                let region = tile_region(key.coordinate(), self.document_size)?;
                Some((key, region))
            })
            .peekable();
        if clipped.peek().is_none() {
            return Ok(());
        }
        // Always project the authoritative atlas result. Rasterizing twice at
        // different origins can round a coverage edge differently.
        let destination = &self.rasters[&layer].tile.texture;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nyatidraw-live-ink-page-boundary"),
            });
        for (key, ([x, y], [width, height])) in clipped {
            let source = &self
                .sparse_atlas
                .surface(SparseSurfaceKey::Raster(key))
                .ok_or(LiveStrokeError::SparseAtlasExhausted)?
                .tile;
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &source.texture,
                    mip_level: 0,
                    origin: source.copy_origin,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: destination,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }
}
