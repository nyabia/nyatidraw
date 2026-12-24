#[cfg(not(target_os = "linux"))]
pub(crate) struct BackdropRequest {
    pub size: [u32; 2],
    pub scale: f64,
    pub epoch: u64,
    pub reply: async_channel::Sender<Result<image::Frame, String>>,
}

pub(crate) struct CanvasFrame<'a> {
    pub(crate) display: &'a crate::native_canvas::RenderedCanvas,
    pub(crate) ink: &'a crate::live_ink::LiveInkBridge,
    pub(crate) picker: &'a mut Option<crate::picker_overlay::PickerOverlay>,
    pub(crate) origin: [i32; 2],
    pub(crate) visible_rects: Option<&'a [[u32; 4]]>,
    pub(crate) scale: f64,
}

pub(crate) struct TexturePresenter {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
    brush_cursor: wgpu::Buffer,
    last_brush_cursor: std::cell::Cell<[u32; 4]>,
}

impl TexturePresenter {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nayati-desktop-present-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nayati-desktop-present-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nayati-desktop-present-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("desktop_present.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nayati-desktop-present-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nayati-desktop-present-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(if format.has_srgb_suffix() {
                    "fragment_main"
                } else {
                    "fragment_encoded"
                }),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            layout,
            sampler,
            pipeline,
            brush_cursor: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("nyatidraw-brush-cursor"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            last_brush_cursor: std::cell::Cell::default(),
        }
    }

    pub(crate) fn set_brush_cursor(&self, queue: &wgpu::Queue, cursor: Option<[f32; 4]>) {
        let data = cursor.unwrap_or_default().map(f32::to_bits);
        if self.last_brush_cursor.replace(data) != data {
            queue.write_buffer(
                &self.brush_cursor,
                0,
                data.map(u32::to_le_bytes).as_flattened(),
            );
        }
    }

    pub(crate) fn present_canvas(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        canvas: &mut CanvasFrame<'_>,
    ) {
        let display = canvas.display;
        let picker = if let Some(snapshot) = canvas.ink.picker_snapshot() {
            let overlay = canvas
                .picker
                .get_or_insert_with(|| crate::picker_overlay::PickerOverlay::new(device, self));
            overlay.update(
                queue,
                snapshot,
                canvas.origin,
                canvas.scale,
                [display.texture.width(), display.texture.height()],
            );
            Some(&*overlay)
        } else {
            None
        };
        let brush_cursor = if picker.is_none() {
            display.viewport.and_then(|view| {
                let ([x, y], diameter) = canvas.ink.brush_hover()?;
                let radius = (diameter * view.zoom * canvas.scale * 0.5).max(canvas.scale);
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let cursor = [x as f32, y as f32, radius as f32, canvas.scale as f32];
                Some(cursor)
            })
        } else {
            None
        };
        self.set_brush_cursor(queue, brush_cursor);
        self.present(
            device,
            queue,
            &display.texture,
            target,
            picker,
            canvas.visible_rects,
        );
    }

    pub(crate) fn present(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
        target: &wgpu::TextureView,
        picker: Option<&crate::picker_overlay::PickerOverlay>,
        visible_rects: Option<&[[u32; 4]]>,
    ) {
        let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.bind(device, &source_view, &self.sampler);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nayati-desktop-present-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nayati-desktop-present-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let full = [[0, 0, source.width(), source.height()]];
            for &[x, y, w, h] in visible_rects.unwrap_or(&full) {
                let w = w.min(source.width().saturating_sub(x));
                let h = h.min(source.height().saturating_sub(y));
                if w == 0 || h == 0 {
                    continue;
                }
                if visible_rects.is_some() {
                    pass.set_scissor_rect(x, y, w, h);
                }
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
                if let Some(picker) = picker {
                    picker.draw(&mut pass);
                }
            }
        }
        queue.submit([encoder.finish()]);
    }

    pub(crate) fn bind(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nyatidraw-present-texture"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.brush_cursor.as_entire_binding(),
                },
            ],
        })
    }
}

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub(crate) struct Backdrop(std::cell::OnceCell<TexturePresenter>);

#[cfg(not(target_os = "linux"))]
impl Backdrop {
    pub(crate) fn capture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
    ) -> Result<image::Frame, String> {
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("nyatidraw-modal-backdrop"),
            size: source.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        self.0
            .get_or_init(|| TexturePresenter::new(device, format))
            .present(device, queue, source, &view, None, None);
        let pixels = nyatidraw_paint_gpu::readback_overlay(device, queue, &target)
            .map_err(|e| format!("캔버스 보기를 읽지 못했습니다: {e:?}"))?;
        image::RgbaImage::from_raw(target.width(), target.height(), pixels)
            .map(image::Frame::new)
            .ok_or_else(|| "캔버스의 크기가 일치하지 않습니다.".into())
    }
}
