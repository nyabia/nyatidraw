use super::{GpuInkReadback, LayerId, TILE_BYTE_LEN, TILE_EDGE, TileKey, TileRenderer};
use nyatidraw_tiles::FlattenedRgba8;
use wgpu::util::DeviceExt;

#[derive(Default)]
pub struct PatternRenderer {
    cached: Option<(wgpu::Device, wgpu::ComputePipeline)>,
}

impl PatternRenderer {
    fn pipeline(&mut self, device: &wgpu::Device) -> &wgpu::ComputePipeline {
        if self
            .cached
            .as_ref()
            .is_some_and(|(owner, _)| owner != device)
        {
            self.cached = None;
        }
        &self
            .cached
            .get_or_insert_with(|| {
                let label = Some("nyatidraw-pattern");
                let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label,
                    source: wgpu::ShaderSource::Wgsl(include_str!("placement.wgsl").into()),
                });
                (
                    device.clone(),
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label,
                        layout: None,
                        module: &module,
                        entry_point: Some("place"),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        cache: None,
                    }),
                )
            })
            .1
    }

    /// Tiles linear premultiplied input into the signed bounds of a new raster.
    ///
    /// # Errors
    /// Rejects invalid extents, missing pixels, device limits and incomplete readbacks.
    pub fn place(
        &mut self,
        renderer: &TileRenderer,
        layer: LayerId,
        source: &FlattenedRgba8,
        origin: [i32; 2],
        size: [u32; 2],
        scale: u32,
    ) -> Result<Vec<(TileKey, Vec<u8>)>, String> {
        let device = &renderer.device;
        validate_placement(source, origin, size, scale)?;
        let base = origin.map(|p| p.div_euclid(TILE_EDGE.cast_signed()));
        let inset = origin.map(|p| p.rem_euclid(TILE_EDGE.cast_signed()).cast_unsigned());
        let columns = (inset[0] + size[0]).div_ceil(TILE_EDGE);
        let rows = (inset[1] + size[1]).div_ceil(TILE_EDGE);
        let count = columns * rows;
        let bytes = u64::from(count) * (TILE_BYTE_LEN as u64 + 4);
        let limit = super::super::storage_buffer_limit(device);
        if bytes.max(source.pixels.len() as u64) > limit
            || count > device.limits().max_compute_workgroups_per_dimension
        {
            return Err("Placement exceeds GPU buffer limit".into());
        }
        let keys = (0..count)
            .map(|i| TileKey {
                layer,
                mip: 0,
                x: base[0] + (i % columns).cast_signed(),
                y: base[1] + (i / columns).cast_signed(),
            })
            .collect();
        let params = [
            source.width,
            source.height,
            size[0],
            size[1],
            inset[0],
            inset[1],
            columns,
            scale,
            TILE_EDGE,
            count,
            0,
            0,
        ];
        let label = Some("nyatidraw-pattern");
        let input = |contents, usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label,
                contents,
                usage,
            })
        };
        let fields = params.map(u32::to_le_bytes);
        let uniform = input(fields.as_flattened(), wgpu::BufferUsages::UNIFORM);
        let pixels = input(&source.pixels, wgpu::BufferUsages::STORAGE);
        let output = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label,
                usage,
                size: bytes,
                mapped_at_creation: false,
            })
        };
        let results = output(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let download = output(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let kernel = self.pipeline(device);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label,
            layout: &kernel.get_bind_group_layout(0),
            entries: &[0, 1, 2].map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: [&uniform, &pixels, &results][binding as usize].as_entire_binding(),
            }),
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label,
                ..Default::default()
            });
            pass.set_pipeline(kernel);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(TILE_EDGE / 8, TILE_EDGE / 8, count);
        }
        encoder.copy_buffer_to_buffer(&results, 0, &download, 0, bytes);
        let submission = renderer
            .queue
            .submit([encoder.finish()])
            .ok_or("Placement submission failed")?;
        GpuInkReadback {
            completion_marker: Some(1),
            mask: false,
            buffer: Some(download),
            submission: Some(submission),
            _reservation: None,
            keys,
        }
        .start_mapping(device)
        .resolve()
        .map_err(|e| format!("Placement transfer failed: {e:?}"))
    }
}

const _: () = assert!(TILE_EDGE.is_multiple_of(8));

fn validate_placement(
    source: &FlattenedRgba8,
    origin: [i32; 2],
    size: [u32; 2],
    scale: u32,
) -> Result<(), String> {
    let valid = |[w, h]: [u32; 2]| {
        (1..=16384).contains(&w)
            && (1..=16384).contains(&h)
            && u64::from(w) * u64::from(h) <= 16_777_216
    };
    if !origin.into_iter().all(|p| p.unsigned_abs() <= 1_048_576)
        || !valid(size)
        || !valid([source.width, source.height])
        || !(1..=128).contains(&scale)
        || source.pixels.len() != (source.width * source.height * 4) as usize
    {
        return Err(
            "Invalid image origin, dimensions, scale or pixel count for placement (16 MP limit)"
                .into(),
        );
    }
    Ok(())
}
