use super::{GpuCompositeScene, WORKING_TEXTURE_FORMAT, create_workspace_pipeline};
use crate::{StagedPlane, stage_plane};
use nyatidraw_api::PanelSample;

pub(super) struct Thumbnail {
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    binding: wgpu::BindGroup,
    target: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Thumbnail {
    fn new(device: &wgpu::Device, source: &wgpu::BindGroupLayout) -> Self {
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer-crop"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer-crop"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("layer-crop"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: params.as_entire_binding(),
            }],
        });
        let pipeline = create_workspace_pipeline(
            device,
            source,
            &layout,
            include_str!("layer_preview.wgsl"),
            WORKING_TEXTURE_FORMAT,
            wgpu::BlendState::REPLACE,
        );
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("layer-thumbnail"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: WORKING_TEXTURE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            pipeline,
            params,
            binding,
            target,
            view,
        }
    }
}

impl GpuCompositeScene {
    /// Snapshot only the requested page or raster, excluding workspace overlays.
    /// # Errors
    /// Rejects invalid crops, unavailable layers and failed device copies.
    pub fn stage_panel(&mut self, sample: PanelSample) -> Result<StagedPlane, String> {
        let (layer, [x, y, crop_width, crop_height], [width, height]) = match sample {
            PanelSample::Navigator { longest_edge } => return self.stage_navigator(longest_edge),
            PanelSample::Layer { layer, crop, size } => (layer, crop, size.map(u32::from)),
        };
        let source = &self
            .rasters
            .get(&layer)
            .ok_or("thumbnail layer unavailable")?
            .source_bind_group;
        let target = self
            .thumbnail
            .get_or_insert_with(|| Thumbnail::new(&self.device, &self.source_layout));
        if width == 0
            || height == 0
            || crop_width == 0
            || crop_height == 0
            || width > target.target.width()
            || height > target.target.height()
            || x.checked_add(crop_width)
                .is_none_or(|right| right > self.document_size[0])
            || y.checked_add(crop_height)
                .is_none_or(|bottom| bottom > self.document_size[1])
        {
            return Err("invalid layer crop".into());
        }
        let mut params = [0u8; 32];
        for (dst, value) in params.as_chunks_mut::<4>().0.iter_mut().zip([
            x,
            y,
            crop_width,
            crop_height,
            width,
            height,
        ]) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        self.queue.write_buffer(&target.params, 0, &params);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("layer-thumbnail"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_scissor_rect(0, 0, width, height);
            pass.set_pipeline(&target.pipeline);
            pass.set_bind_group(0, source, &[]);
            pass.set_bind_group(1, &target.binding, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        stage_plane(
            &self.device,
            &self.queue,
            &target.target,
            wgpu::Origin3d::ZERO,
            width,
            height,
        )
        .map_err(|e| format!("{e:?}"))
    }
}
