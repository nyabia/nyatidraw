use super::{
    BTreeMap, BTreeSet, CompositeSurface, CompositeTileKey, GpuCompositeScene, LayerId,
    LayerTreeNodeId, TILE_EDGE, TileCoordinate, TileKey, WORKING_TEXTURE_FORMAT,
    create_document_texture, create_tile_pipeline, tile_requires_sparse,
};

const EDGE: i32 = TILE_EDGE.cast_signed();
const UNIFORM_BYTES: u64 = 64;
const MISSING: u32 = u32::MAX;

pub(super) struct Pipeline {
    layout: wgpu::BindGroupLayout,
    render: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    pub(super) image: CompositeSurface,
    pub(super) mask: wgpu::Texture,
    mask_view: wgpu::TextureView,
}

impl Pipeline {
    fn new(scene: &GpuCompositeScene) -> Self {
        let device = &scene.device;
        let entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: if binding == 0 {
                    wgpu::BufferBindingType::Uniform
                } else {
                    wgpu::BufferBindingType::Storage { read_only: true }
                },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("move-source"),
            entries: &[entry(0), entry(1), entry(2)],
        });
        let render = create_tile_pipeline(
            device,
            "move-unflattened-raster",
            [
                &scene.source_layout,
                &scene.selection_overlay.layout,
                &layout,
            ],
            include_str!("move_preview.wgsl"),
            &[
                Some(WORKING_TEXTURE_FORMAT.into()),
                Some(wgpu::TextureFormat::R8Unorm.into()),
            ],
        );
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("move-coordinates"),
            size: UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let image = CompositeSurface::new(
            create_document_texture(device, &scene.queue, [TILE_EDGE; 2], "move-tile"),
            device,
            &scene.source_layout,
        );
        let mask = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("move-mask"),
            size: wgpu::Extent3d {
                width: TILE_EDGE,
                height: TILE_EDGE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mask_view = mask.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            layout,
            render,
            uniform,
            image,
            mask,
            mask_view,
        }
    }
}

type Addresses = BTreeMap<[i32; 2], u32>;

pub(super) struct Preview {
    layer: LayerId,
    pub(super) masked: bool,
    default: u8,
    binding: wgpu::BindGroup,
    images: Addresses,
    masks: Addresses,
    source: BTreeSet<TileCoordinate>,
    affected: BTreeSet<TileCoordinate>,
    offset: [i32; 2],
}

fn pack<'a>(
    device: &wgpu::Device,
    tiles: impl Iterator<Item = (TileCoordinate, &'a [u8])>,
) -> Result<(Addresses, wgpu::Buffer), String> {
    let tiles: Vec<_> = tiles.collect();
    if tiles.iter().any(|(tile, _)| !valid_coordinate(*tile)) {
        return Err("그림 이동 좌표를 확인하세요.".into());
    }
    let size = tiles
        .iter()
        .map(|(_, bytes)| bytes.len() as u64)
        .sum::<u64>()
        .max(4);
    if size > u64::from(device.limits().max_storage_buffer_binding_size)
        || size > device.limits().max_buffer_size
    {
        return Err("이동할 타일이 장치의 버퍼 용량을 초과합니다.".into());
    }
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("move-sparse-source"),
        usage: wgpu::BufferUsages::STORAGE,
        size,
        mapped_at_creation: true,
    });
    let mut addresses = BTreeMap::new();
    {
        #[cfg(not(target_arch = "wasm32"))]
        let mut mapped = buffer.slice(..).get_mapped_range_mut();
        #[cfg(target_arch = "wasm32")]
        let mut mapped = buffer
            .slice(..)
            .get_mapped_range_mut()
            .map_err(|e| format!("move source: {e:?}"))?;
        let mut offset = 0;
        for (coordinate, bytes) in tiles {
            let start = u32::try_from(offset / 4).map_err(|_| "move offset overflow")?;
            addresses.insert([coordinate.x, coordinate.y], start);
            #[cfg(not(target_arch = "wasm32"))]
            mapped[offset..offset + bytes.len()].copy_from_slice(bytes);
            #[cfg(target_arch = "wasm32")]
            mapped
                .slice(offset..offset + bytes.len())
                .copy_from_slice(bytes);
            offset += bytes.len();
        }
    }
    buffer.unmap();
    Ok((addresses, buffer))
}

fn coordinate([x, y]: [i32; 2]) -> TileCoordinate {
    TileCoordinate { mip: 0, x, y }
}

fn valid_coordinate(tile: TileCoordinate) -> bool {
    tile.mip == 0 && tile.x.checked_mul(EDGE).is_some() && tile.y.checked_mul(EDGE).is_some()
}

impl Preview {
    pub(super) fn sparse_tiles(&self, size: [u32; 2]) -> impl Iterator<Item = TileCoordinate> {
        self.affected
            .iter()
            .copied()
            .filter(move |&tile| tile_requires_sparse(tile, size))
    }

    fn parameters(&self, tile: TileCoordinate) -> [u8; 64] {
        let dest = [tile.x, tile.y].map(|n| n * EDGE);
        let origin = [0, 1].map(|i| i64::from(dest[i]) - i64::from(self.offset[i]));
        let [x, y] = origin.map(|n| {
            i32::try_from(n.div_euclid(i64::from(EDGE))).expect("difference in tile coordinates")
        });
        // Wrap only the low pixel bits. Out-of-range lookups must not alias the opposite edge.
        let origin = [0, 1].map(|i| dest[i].wrapping_sub(self.offset[i]));
        let sources = [[x, y], [x + 1, y], [x, y + 1], [x + 1, y + 1]];
        let image = |p| self.images.get(&p).copied().unwrap_or(MISSING);
        let mask = |p| self.masks.get(&p).copied().unwrap_or(MISSING);
        let old = [tile.x, tile.y];
        let valid = sources.iter().enumerate().fold(0, |bits, (i, &p)| {
            bits | (u32::from(valid_coordinate(coordinate(p))) << i)
        });
        let address = [image(old), mask(old), u32::from(self.default), valid];
        let mut bytes = [0; 64];
        let words = dest.into_iter().chain(origin).map(i32::to_le_bytes).chain(
            address
                .into_iter()
                .chain(sources.map(image))
                .chain(sources.map(mask))
                .map(u32::to_le_bytes),
        );
        for (chunk, word) in bytes.chunks_exact_mut(4).zip(words) {
            chunk.copy_from_slice(&word);
        }
        bytes
    }

    fn translated(&self, offset: [i32; 2]) -> Result<BTreeSet<TileCoordinate>, String> {
        let mut tiles = BTreeSet::new();
        if offset == [0; 2] {
            return Ok(tiles);
        }
        for &tile in &self.source {
            let dest = [tile.x, tile.y]
                .into_iter()
                .zip(offset)
                .map(|(value, delta)| i64::from(value) * i64::from(EDGE) + i64::from(delta));
            let mut ranges = [0..=0, 0..=0];
            for (range, first) in ranges.iter_mut().zip(dest) {
                let last = first + i64::from(EDGE) - 1;
                let (Ok(first), Ok(last)) = (i32::try_from(first), i32::try_from(last)) else {
                    return Err("이동할 위치가 좌표 범위를 벗어났습니다.".into());
                };
                *range = first.div_euclid(EDGE)..=last.div_euclid(EDGE);
            }
            tiles.insert(tile);
            let [xs, ys] = ranges;
            for y in ys {
                for x in xs.clone() {
                    tiles.insert(coordinate([x, y]));
                }
            }
        }
        Ok(tiles)
    }
}

impl GpuCompositeScene {
    /// Pin the original layer once. Mask coverage and off-page tiles are sparse.
    /// # Errors
    /// Rejects invalid layers, simultaneous edits and over-budget GPU buffers.
    pub fn begin_artwork_move(
        &mut self,
        layer: LayerId,
        keys: impl Iterator<Item = TileKey>,
    ) -> Result<(), String> {
        if self.live_stroke.is_some()
            || self.affine_preview.is_some()
            || self.move_preview.is_some()
            || self.sparse_preview_tiles.iter().any(|k| k.layer == layer)
            || !self.mask_surfaces.is_empty()
        {
            return Err("다른 편집을 마친 후 그림을 이동하세요.".into());
        }
        let node = self
            .tree
            .raster(layer)
            .filter(|node| !node.locked)
            .ok_or("잠금 해제한 레이어를 선택하세요.")?;
        let mask = node.mask.filter(|mask| mask.enabled);
        let mut source = BTreeSet::new();
        for key in keys.filter(|k| k.layer == layer) {
            if !valid_coordinate(key.coordinate()) {
                return Err("그림 이동 좌표를 확인하세요.".into());
            }
            source.insert(key.coordinate());
        }
        let (images, off_page) = pack(
            &self.device,
            self.sparse_closed_tiles
                .iter()
                .filter(|(k, _)| k.layer == layer)
                .map(|(key, tile)| (key.coordinate(), tile.as_ref())),
        )?;
        let (masks, coverage) = pack(
            &self.device,
            self.mask_tiles
                .iter()
                .filter(|(k, _)| mask.is_some_and(|m| m.id == k.mask))
                .map(|(key, tile)| (key.coordinate(), tile.as_ref())),
        )?;
        if !source.is_empty() || self.selection_overlay.dimensions().is_some() {
            source.extend(masks.keys().copied().map(coordinate));
        }
        if let Some(size) = self.selection_overlay.dimensions() {
            let origin = self.selection_overlay.mask_origin().map(i64::from);
            source.retain(|tile| {
                [tile.x, tile.y].into_iter().enumerate().all(|(axis, v)| {
                    let start = i64::from(v) * i64::from(EDGE);
                    start < origin[axis] + i64::from(size[axis])
                        && start + i64::from(EDGE) > origin[axis]
                })
            });
        }
        if self.move_pipeline.is_none() {
            self.move_pipeline = Some(Pipeline::new(self));
        }
        let pipeline = self
            .move_pipeline
            .as_ref()
            .ok_or("move pipeline unavailable")?;
        let entries =
            [(0, &pipeline.uniform), (1, &off_page), (2, &coverage)].map(|(binding, buffer)| {
                wgpu::BindGroupEntry {
                    binding,
                    resource: buffer.as_entire_binding(),
                }
            });
        let binding = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("move-source"),
            layout: &pipeline.layout,
            entries: &entries,
        });
        self.move_preview = Some(Preview {
            layer,
            masked: mask.is_some(),
            default: mask.map_or(255, |m| m.default_coverage),
            binding,
            images,
            masks,
            source,
            affected: BTreeSet::new(),
            offset: [0; 2],
        });
        Ok(())
    }

    pub(super) fn move_touches(&self, layer: LayerId, tile: TileCoordinate) -> bool {
        self.move_preview
            .as_ref()
            .is_some_and(|p| p.layer == layer && p.affected.contains(&tile))
    }

    fn invalidate_move(&mut self, layer: LayerId, tiles: impl IntoIterator<Item = TileCoordinate>) {
        let Some(groups) = self.tree.ancestors(LayerTreeNodeId::Raster(layer)) else {
            return;
        };
        for tile in tiles {
            for &group in &groups {
                let key = CompositeTileKey { group, tile };
                self.page_cache.remove(key);
                self.sparse_cache.remove(key);
            }
        }
    }

    /// # Errors
    /// Rejects a stale drag or an unrepresentable destination without changing source pixels.
    pub fn update_artwork_move(&mut self, offset: [i32; 2]) -> Result<(), String> {
        let p = self
            .move_preview
            .as_mut()
            .ok_or("그림 이동이 취소되었습니다.")?;
        if p.offset == offset {
            return Ok(());
        }
        let next = p.translated(offset)?;
        if !self
            .selection_overlay
            .set_origin(&self.queue, offset.map(i64::from))
        {
            return Err("선택 영역이 좌표 범위를 벗어났습니다.".into());
        }
        let layer = p.layer;
        p.offset = offset;
        let mut dirty = std::mem::replace(&mut p.affected, next);
        dirty.extend(&p.affected);
        self.invalidate_move(layer, dirty);
        Ok(())
    }

    pub fn end_artwork_move(&mut self) {
        if let Some(p) = self.move_preview.take() {
            self.selection_overlay.set_origin(&self.queue, [0; 2]);
            self.invalidate_move(p.layer, p.affected);
        }
    }

    pub(super) fn render_moved_tile(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        tile: TileCoordinate,
    ) {
        let p = self.move_preview.as_ref().expect("active translation");
        let pipeline = self.move_pipeline.as_ref().expect("move pipeline");
        self.queue
            .write_buffer(&pipeline.uniform, 0, &p.parameters(tile));
        let attachment = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("move-layer-and-mask"),
            color_attachments: &[
                attachment(&pipeline.image.tile.view),
                attachment(&pipeline.mask_view),
            ],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline.render);
        pass.set_bind_group(0, &self.rasters[&p.layer].source_bind_group, &[]);
        pass.set_bind_group(1, &self.selection_overlay.group, &[]);
        pass.set_bind_group(2, &p.binding, &[]);
        pass.draw(0..3, 0..1);
    }
}
