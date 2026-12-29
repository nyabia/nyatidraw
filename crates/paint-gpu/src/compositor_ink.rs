use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use nyatidraw_tiles::{TileObject, TileSnapshot};

use super::{
    GpuCompositeScene, LayerId, LiveStrokeError, LiveStrokeToken, RGBA8_BYTES_PER_PIXEL,
    SparseSurfaceKey, TILE_BYTE_LEN, TILE_EDGE, TileKey, has_off_page_ink, tile_region,
    tile_requires_sparse,
};
use crate::GpuReadbackError;

#[cfg(not(target_arch = "wasm32"))]
#[path = "placement.rs"]
mod placement;
#[cfg(not(target_arch = "wasm32"))]
pub use placement::PatternRenderer;

#[cfg(not(target_arch = "wasm32"))]
static TRANSPARENT: [u8; TILE_BYTE_LEN] = [0; TILE_BYTE_LEN];
const ROW_BYTES: u32 = TILE_EDGE * RGBA8_BYTES_PER_PIXEL;
const _: () = assert!(ROW_BYTES.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));

#[derive(Debug)]
pub enum GpuInkReadbackError {
    Stroke(LiveStrokeError),
    SizeOverflow,
    BufferLimit { bytes: u64, limit: u64 },
    MissingTile(TileKey),
    SubmissionFailed,
}

#[cfg(not(target_arch = "wasm32"))]
struct TransferReservation {
    used: Arc<AtomicU64>,
    bytes: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl TransferReservation {
    fn reserve(used: &Arc<AtomicU64>, bytes: u64, limit: u64) -> Result<Self, GpuInkReadbackError> {
        used.try_update(Ordering::Relaxed, Ordering::Relaxed, |in_flight| {
            in_flight.checked_add(bytes).filter(|&total| total <= limit)
        })
        .map_err(|in_flight| GpuInkReadbackError::BufferLimit {
            bytes: in_flight.saturating_add(bytes),
            limit,
        })?;
        Ok(Self {
            used: Arc::clone(used),
            bytes,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TransferReservation {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// One submitted copy of a stroke's dirty base-mip tiles, independent of the
/// scene's lifetime. No texture access is needed once the copy is queued.
pub struct GpuInkReadback {
    completion_marker: Option<u32>,
    mask: bool,
    buffer: Option<wgpu::Buffer>,
    #[cfg(not(target_arch = "wasm32"))]
    submission: Option<wgpu::SubmissionIndex>,
    #[cfg(not(target_arch = "wasm32"))]
    _reservation: Option<TransferReservation>,
    keys: Vec<TileKey>,
}

impl GpuInkReadback {
    fn empty() -> Self {
        Self {
            completion_marker: None,
            mask: false,
            buffer: None,
            #[cfg(not(target_arch = "wasm32"))]
            submission: None,
            #[cfg(not(target_arch = "wasm32"))]
            _reservation: None,
            keys: Vec::new(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_mapping(self, device: &wgpu::Device) -> PendingInkReadback {
        let mapped = self.buffer().map(|buffer| {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |status| {
                    let _ = tx.send(status);
                });
            rx
        });
        PendingInkReadback {
            device: device.clone(),
            packed: self,
            mapped,
        }
    }

    /// Map this buffer for reading, then call [`Self::into_tiles`]. An empty
    /// stroke has no buffer and needs no map operation.
    #[must_use]
    pub const fn buffer(&self) -> Option<&wgpu::Buffer> {
        self.buffer.as_ref()
    }

    /// Copies top-down, row-major linear premultiplied RGBA8 into owned tiles.
    ///
    /// # Errors
    /// Returns a mapped-range error if the device cannot provide the bytes.
    pub fn into_tiles(self) -> Result<Vec<(TileKey, Vec<u8>)>, GpuReadbackError> {
        let Some(buffer) = self.buffer else {
            return Ok(Vec::new());
        };
        // WebGPU may reject a compute submission asynchronously. A mapped copy
        // alone cannot distinguish a skipped dispatch from transparent artwork.
        if let Some(generation) = self.completion_marker {
            let offset = (self.keys.len() * TILE_BYTE_LEN) as u64;
            let markers = buffer
                .slice(offset..)
                .get_mapped_range()
                .map_err(GpuReadbackError::MapRange)?;
            if markers
                .as_chunks::<4>()
                .0
                .iter()
                .any(|word| u32::from_le_bytes(*word) != generation)
            {
                return Err(GpuReadbackError::SubmissionFailed);
            }
        }
        let mut tiles = Vec::with_capacity(self.keys.len());
        let tile_bytes = if self.mask {
            super::masks::PADDED_BYTES
        } else {
            TILE_BYTE_LEN
        };
        for (index, key) in self.keys.into_iter().enumerate() {
            let offset = (index * tile_bytes) as u64;
            let mapped = buffer
                .slice(offset..offset + tile_bytes as u64)
                .get_mapped_range()
                .map_err(GpuReadbackError::MapRange)?;
            // Read one view at a time: WebGPU may stage these bytes into WASM
            // memory. Avoid a second full-gesture host allocation.
            let bytes = if self.mask {
                let mut coverage = Vec::with_capacity(nyatidraw_tiles::COVERAGE_TILE_BYTE_LEN);
                for row in mapped
                    .as_chunks::<{ wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize }>()
                    .0
                {
                    coverage.extend_from_slice(&row[..TILE_EDGE as usize]);
                }
                coverage
            } else {
                mapped.to_vec()
            };
            tiles.push((key, bytes));
        }
        buffer.unmap();
        Ok(tiles)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub struct PendingInkReadback {
    device: wgpu::Device,
    packed: GpuInkReadback,
    mapped: Option<std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PendingInkReadback {
    /// Waits on the writer, never on the input or presentation threads.
    ///
    /// # Errors
    /// Rejects a lost device, failed mapping or incomplete transfer.
    pub fn resolve(self) -> Result<Vec<(TileKey, Vec<u8>)>, GpuReadbackError> {
        if let (Some(index), Some(mapped)) = (self.packed.submission.clone(), self.mapped) {
            crate::wait_for_readback(&self.device, index)?;
            mapped
                .recv()
                .map_err(|_| GpuReadbackError::CallbackDisconnected)?
                .map_err(GpuReadbackError::Map)?;
        }
        self.packed.into_tiles()
    }
}

impl GpuCompositeScene {
    /// Copies the exact previewed raw layer, including transparent replacements.
    /// # Errors
    /// Rejects an absent preview, an over-budget transfer or failed submission.
    pub fn copy_adjustment_preview(&self) -> Result<GpuInkReadback, String> {
        let preview = self
            .adjustment_preview
            .as_ref()
            .ok_or("No adjustment preview")?;
        if preview.keys.is_empty() {
            return Ok(GpuInkReadback::empty());
        }
        let pixels = (preview.keys.len() * TILE_BYTE_LEN) as u64;
        let markers = preview.keys.len() as u64 * 4;
        let bytes = pixels + markers;
        #[cfg(not(target_arch = "wasm32"))]
        let reservation = TransferReservation::reserve(
            &self.ink_in_flight,
            bytes,
            self.device.limits().max_buffer_size,
        )
        .map_err(|e| format!("Adjustment transfer: {e:?}"))?;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nyatidraw-adjustment-readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(&preview.output, 0, &buffer, 0, pixels);
        encoder.copy_buffer_to_buffer(
            &preview.output,
            (preview.capacity * TILE_BYTE_LEN) as u64,
            &buffer,
            pixels,
            markers,
        );
        let submission = self.queue.submit([encoder.finish()]);
        #[cfg(target_arch = "wasm32")]
        let _ = submission;
        Ok(GpuInkReadback {
            completion_marker: Some(preview.generation),
            mask: false,
            buffer: Some(buffer),
            #[cfg(not(target_arch = "wasm32"))]
            submission: Some(submission.ok_or("Adjustment copy failed")?),
            #[cfg(not(target_arch = "wasm32"))]
            _reservation: Some(reservation),
            keys: preview.keys.clone(),
        })
    }

    /// Starts a single asynchronous transfer for explicit confirmation.
    /// # Errors
    /// Returns preview or copy errors before beginning the map.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_adjustment_async(&self) -> Result<PendingInkReadback, String> {
        Ok(self.copy_adjustment_preview()?.start_mapping(&self.device))
    }

    /// Shares this scene's device for strokes which exceed live atlas residency.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn tile_renderer(&self) -> TileRenderer {
        TileRenderer::new(&self.device, &self.queue)
    }

    /// Starts a single ordered transfer of a sealed stroke, ready for another thread.
    ///
    /// # Errors
    /// Propagates stale token, allocation limit and residency errors from the copy.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_ink_async(
        &self,
        token: LiveStrokeToken,
    ) -> Result<PendingInkReadback, GpuInkReadbackError> {
        Ok(self.copy_live_ink(token)?.start_mapping(&self.device))
    }

    /// Retires a completed preview without uploading pixels that are already on the GPU.
    /// The caller owns generation ordering for this key.
    pub fn acknowledge_ink_tile(&mut self, key: TileKey, tile: Option<&TileObject>) {
        if tile_requires_sparse(key.coordinate(), self.document_size) {
            self.retain_sparse_ink(key, tile.map(TileObject::shared_pixels));
        }
    }

    pub(super) fn retain_sparse_ink(&mut self, key: TileKey, tile: Option<std::sync::Arc<[u8]>>) {
        let coordinate = key.coordinate();
        self.sparse_preview_tiles.remove(&key);
        if let Some(pixels) = tile {
            let outside = has_off_page_ink(coordinate, self.document_size, &pixels);
            self.sparse_closed_tiles.insert(key, pixels);
            if outside {
                if self.sparse_coordinates.insert(coordinate) {
                    self.invalidate_workspace_tile(coordinate);
                }
                return;
            }
        } else {
            self.sparse_closed_tiles.remove(&key);
        }
        self.prune_sparse_coordinate(coordinate);
    }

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
            .require_settled_ink(token)
            .map_err(GpuInkReadbackError::Stroke)?;
        if active.dirty_tiles.is_empty() {
            return Ok(GpuInkReadback::empty());
        }
        let tile_bytes = if active.mask.is_some() {
            super::masks::PADDED_BYTES
        } else {
            TILE_BYTE_LEN
        };
        let bytes = u64::try_from(active.dirty_tiles.len())
            .ok()
            .and_then(|count| count.checked_mul(tile_bytes as u64))
            .ok_or(GpuInkReadbackError::SizeOverflow)?;
        let limit = self.device.limits().max_buffer_size;
        if bytes > limit {
            return Err(GpuInkReadbackError::BufferLimit { bytes, limit });
        }
        #[cfg(not(target_arch = "wasm32"))]
        let reservation = TransferReservation::reserve(&self.ink_in_flight, bytes, limit)?;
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
            if let Some(mask) = &active.mask {
                let tile = self
                    .mask_surfaces
                    .get(&mask.key(key))
                    .ok_or(GpuInkReadbackError::MissingTile(key))?;
                super::masks::copy_mask(
                    &mut encoder,
                    &tile.texture,
                    &buffer,
                    (index * tile_bytes) as u64,
                );
                continue;
            }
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
        let submission = self.queue.submit([encoder.finish()]);
        #[cfg(target_arch = "wasm32")]
        let _ = submission;
        Ok(GpuInkReadback {
            completion_marker: None,
            mask: active.mask.is_some(),
            buffer: Some(buffer),
            #[cfg(not(target_arch = "wasm32"))]
            submission: Some(submission.ok_or(GpuInkReadbackError::SubmissionFailed)?),
            #[cfg(not(target_arch = "wasm32"))]
            _reservation: Some(reservation),
            keys: active.dirty_tiles.iter().copied().collect(),
        })
    }

    /// Retire only the R8 surfaces covered by the latest completed mask generation.
    /// The caller must wait until no later mask stroke owns any of these surfaces.
    pub fn acknowledge_mask_ink(&mut self, snapshot: &TileSnapshot) {
        debug_assert!(!self.has_live_mask());
        for key in std::mem::take(&mut self.mask_surfaces).into_keys() {
            if let Some(tile) = snapshot.get_coverage(key) {
                self.mask_tiles.insert(key, tile.shared_pixels());
            } else {
                self.mask_tiles.remove(&key);
            }
        }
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
        self.require_settled_ink(token)?;
        let active = self.take_live_stroke(token)?;
        if active.mask.is_some() {
            self.acknowledge_mask_ink(snapshot);
            return Ok(());
        }
        for key in active.dirty_tiles {
            self.acknowledge_ink_tile(key, snapshot.get(key));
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

#[cfg(not(target_arch = "wasm32"))]
pub struct TileRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

#[cfg(not(target_arch = "wasm32"))]
impl TileRenderer {
    #[must_use]
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
        }
    }

    /// Renders a signed layer in bounded batches on a writer thread without retaining a page.
    ///
    /// # Errors
    /// Fails the whole stroke when selection, device or transfer validation fails.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &self,
        before: &TileSnapshot,
        layer: LayerId,
        dabs: &[nyatidraw_brush::BrushDab],
        color: [f32; 4],
        erase: bool,
        alpha_locked: bool,
        selection: Option<([i32; 2], [u32; 2], &[u8])>,
    ) -> Result<Vec<(TileKey, Vec<u8>)>, String> {
        use crate::{GpuRoundDabPainter, PreparedDabs};
        let mut painter = if erase {
            GpuRoundDabPainter::new_eraser(&self.device, &self.queue)
        } else if alpha_locked {
            GpuRoundDabPainter::new_alpha_locked(&self.device, &self.queue, color)
        } else {
            GpuRoundDabPainter::new(&self.device, &self.queue, color)
        };
        if let Some((origin, size, coverage)) = selection {
            let mask = painter
                .create_selection_coverage_at(origin, size, coverage)
                .map_err(|e| format!("tile selection: {e:?}"))?;
            painter.set_selection_mask(Some(&mask));
        }
        let bins = super::bin_live_dabs(layer, dabs, [0, 0], &painter.selection, 65_536)
            .map_err(|e| format!("tile footprint: {e:?}"))?;
        let mut result = Vec::with_capacity(bins.len());
        let mut remaining = bins.into_iter();
        while remaining.len() > 0 {
            let count = remaining.len().min(128);
            let mut keys = Vec::with_capacity(count);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("nyatidraw-tiled-ink"),
                size: (count * TILE_BYTE_LEN) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            for (index, (key, indices)) in remaining.by_ref().take(count).enumerate() {
                let source = before
                    .get(key)
                    .map_or(TRANSPARENT.as_slice(), nyatidraw_tiles::TileObject::pixels);
                let tile = painter
                    .restore_closed_rgba8(TILE_EDGE, TILE_EDGE, source)
                    .map_err(|e| format!("tile restore: {e:?}"))?;
                let (x, y) = key.pixel_origin();
                let dabs =
                    PreparedDabs::new(&tile, indices.into_iter().map(|i| dabs[i].to_local(x, y)));
                painter.apply_prepared_at_origin(&tile, &dabs, [x, y]);
                encoder.copy_texture_to_buffer(
                    tile.texture.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: (index * TILE_BYTE_LEN) as u64,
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
                keys.push(key);
            }
            let submission = self.queue.submit([encoder.finish()]);
            let packed = GpuInkReadback {
                completion_marker: None,
                mask: false,
                buffer: Some(buffer),
                keys,
                submission: Some(submission.ok_or("GPU tile copy was not submitted")?),
                _reservation: None,
            };
            result.extend(
                packed
                    .start_mapping(&self.device)
                    .resolve()
                    .map_err(|e| format!("tile readback: {e:?}"))?,
            );
        }
        Ok(result)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl TileRenderer {
    /// Renders mask coverage on isolated R8 tiles for non-interactive jobs.
    ///
    /// # Errors
    /// Rejects stale layers, invalid selection data and transfer failures.
    #[allow(clippy::too_many_arguments)]
    pub fn render_mask(
        &self,
        before: &TileSnapshot,
        tree: &nyatidraw_document::LayerTree,
        layer: LayerId,
        dabs: &[nyatidraw_brush::BrushDab],
        color: [u8; 4],
        erase: bool,
        selection: Option<([i32; 2], [u32; 2], &[u8])>,
    ) -> Result<Vec<(TileKey, Vec<u8>)>, String> {
        if dabs.is_empty() {
            return Ok(Vec::new());
        }
        let mask = tree
            .raster(layer)
            .and_then(|r| r.mask)
            .ok_or("Missing layer mask")?;
        let mut scene = GpuCompositeScene::new(&self.device, &self.queue, [1, 1], tree.clone())
            .map_err(|e| format!("mask scene: {e:?}"))?;
        scene
            .replace_mask_tiles(before)
            .map_err(|e| format!("mask upload: {e:?}"))?;
        let mut painter = crate::GpuRoundDabPainter::new(&self.device, &self.queue, [0.; 4]);
        let selection = selection
            .map(|(origin, size, coverage)| {
                painter.create_selection_coverage_at(origin, size, coverage)
            })
            .transpose()
            .map_err(|e| format!("mask selection: {e:?}"))?;
        let token = scene
            .begin_live_stroke(layer)
            .map_err(|e| format!("mask begin: {e:?}"))?;
        scene
            .set_mask_brush(token, mask, color, erase, selection.as_ref())
            .map_err(|e| format!("mask brush: {e:?}"))?;
        for chunk in dabs.chunks(512) {
            scene
                .apply_live_dabs(&mut painter, token, chunk)
                .map_err(|e| format!("mask render: {e:?}"))?;
        }
        scene
            .read_ink_async(token)
            .map_err(|e| format!("mask transfer: {e:?}"))?
            .resolve()
            .map_err(|e| format!("mask readback: {e:?}"))
    }

    /// Renders an oversized effect on private GPU tiles in dab order.
    ///
    /// # Errors
    /// Rejects incomplete uploads, invalid masks and GPU readback failures.
    #[allow(clippy::too_many_arguments)]
    pub fn render_effect(
        &self,
        before: &TileSnapshot,
        tree: &nyatidraw_document::LayerTree,
        layer: LayerId,
        dabs: &[nyatidraw_brush::BrushDab],
        mode: super::BrushEffect,
        locked: bool,
        selection: Option<([i32; 2], [u32; 2], &[u8])>,
    ) -> Result<Vec<(TileKey, Vec<u8>)>, String> {
        let mut scene = GpuCompositeScene::new(&self.device, &self.queue, [1, 1], tree.clone())
            .map_err(|e| format!("effect scene: {e:?}"))?;
        scene.sparse_closed_tiles.extend(
            before
                .iter()
                .filter(|(key, _)| key.layer == layer && key.mip == 0)
                .map(|(key, tile)| (key, tile.shared_pixels())),
        );
        let mut painter = crate::GpuRoundDabPainter::new(&self.device, &self.queue, [0.; 4]);
        if let Some((origin, size, coverage)) = selection {
            let mask = painter
                .create_selection_coverage_at(origin, size, coverage)
                .map_err(|e| format!("effect selection: {e:?}"))?;
            painter.set_selection_mask(Some(&mask));
        }
        let mut result = BTreeMap::new();
        let mut previous = None;
        let mut remaining = dabs;
        while !remaining.is_empty() {
            let mut count = remaining.len().min(512);
            while count > 1
                && super::bin_live_dabs(layer, &remaining[..count], [1, 1], &painter.selection, 512)
                    .is_err()
            {
                count = count.div_ceil(2);
            }
            let (chunk, next) = remaining.split_at(count);
            remaining = next;
            let token = scene
                .begin_live_stroke(layer)
                .map_err(|e| format!("effect begin: {e:?}"))?;
            scene
                .set_brush_effect(token, mode, locked)
                .map_err(|e| format!("effect mode: {e:?}"))?;
            if let Some(effect) = scene
                .live_stroke
                .as_mut()
                .and_then(|stroke| stroke.effect.as_mut())
            {
                effect.previous = previous;
            }
            scene
                .apply_live_dabs(&mut painter, token, chunk)
                .map_err(|e| format!("effect batch: {e:?}"))?;
            previous = chunk.last().map(|d| d.center);
            let transfer = scene
                .read_ink_async(token)
                .map_err(|e| format!("effect capture: {e:?}"))?;
            scene
                .finish_live_stroke(token, super::LiveStrokeDisposition::Commit)
                .map_err(|e| format!("effect finish: {e:?}"))?;
            for (key, pixels) in transfer
                .resolve()
                .map_err(|e| format!("effect mapping: {e:?}"))?
            {
                if !remaining.is_empty()
                    && tile_requires_sparse(key.coordinate(), scene.document_size)
                {
                    scene.retain_sparse_ink(key, super::nonempty_bytes(&pixels));
                }
                result.insert(key, pixels);
            }
        }
        Ok(result.into_iter().collect())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "ink_tests.rs"]
mod ink_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "short_stroke_tests.rs"]
mod short_stroke_tests;
