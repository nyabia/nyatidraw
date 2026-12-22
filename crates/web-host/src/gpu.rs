use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use nyatidraw_input::ViewportTransform;
use nyatidraw_paint_gpu::{GpuCompositeScene, GpuSelectionMask};
use nyatidraw_web_core::{TileKey, WebDocument};
use web_sys::HtmlCanvasElement;
use wgpu::CurrentSurfaceTexture as Frame;

mod ink;

use ink::{ErrorScopes, InkSession, ValidationQueue};
pub(crate) use ink::{ReadbackStatus, TileReadback};

struct SelectionGpu {
    source: Arc<nyatidraw_paint_cpu::SelectionMask>,
    gpu: GpuSelectionMask,
}

pub struct WebRenderer {
    canvas: HtmlCanvasElement,
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    view_format: wgpu::TextureFormat,
    scene: GpuCompositeScene,
    presenter: TexturePresenter,
    failure: Arc<Mutex<Option<String>>>,
    validation: ValidationQueue,
    ink: InkSession,
    samples: std::cell::RefCell<Option<nyatidraw_paint_gpu::BrushSamplePainter>>,
    uploaded_tiles: BTreeMap<TileKey, Option<nyatidraw_tiles::ObjectHash>>,
    uploaded_masks: BTreeMap<nyatidraw_tiles::CoverageTileKey, Option<nyatidraw_tiles::ObjectHash>>,
    selection: Option<SelectionGpu>,
    transform_guide_active: bool,
}

impl WebRenderer {
    pub(crate) fn stage_panel(
        &mut self,
        sample: nyatidraw_api::PanelSample,
    ) -> Result<nyatidraw_paint_gpu::StagedPlane, String> {
        self.scene.stage_panel(sample)
    }

    pub(crate) fn brush_sample(
        &self,
        sample: &nyatidraw_editor_ui::brush_preview::Sample,
    ) -> Result<nyatidraw_paint_gpu::StagedPlane, String> {
        self.samples
            .borrow_mut()
            .get_or_insert_with(|| {
                nyatidraw_paint_gpu::BrushSamplePainter::new(&self.device, &self.queue)
            })
            .paint(&sample.dabs, sample.color, sample.erase, sample.effect)
    }

    pub fn set_background(&mut self, colors: [[u8; 3]; 2]) {
        self.scene.set_workspace_background(colors);
    }
    #[allow(clippy::too_many_lines)]
    pub async fn new(canvas: HtmlCanvasElement, doc: &WebDocument) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(|error| {
                format!("그리기 화면을 열 수 없습니다. WebGPU를 지원하는 브라우저에서 HTTPS 또는 localhost로 접속해 주세요. ({error})")
            })?;
        let mut last_error = String::new();
        let mut selected = None;
        for preference in [wgpu::PowerPreference::None, wgpu::PowerPreference::LowPower] {
            let adapter = match instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: preference,
                    compatible_surface: Some(&surface),
                    ..Default::default()
                })
                .await
            {
                Ok(adapter) => adapter,
                Err(error) => {
                    last_error = error.to_string();
                    continue;
                }
            };
            match adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("nyatidraw-web-device"),
                    required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
                    ..Default::default()
                })
                .await
            {
                Ok((device, queue)) => {
                    selected = Some((adapter, device, queue));
                    break;
                }
                Err(error) => last_error = error.to_string(),
            }
        }
        let (adapter,device,queue) = selected.ok_or_else(||format!("WebGPU 그래픽 장치를 열 수 없습니다. 브라우저의 그래픽 가속 및 WebGPU 지원을 확인해 주세요. ({last_error})"))?;
        let failure = Arc::new(Mutex::new(None));
        let lost_failure = Arc::clone(&failure);
        device.set_device_lost_callback(move |reason, message| {
            record_failure(
                &lost_failure,
                format!(
                    "WebGPU device lost ({reason:?}): {message}. Save the project before reloading."
                ),
            );
        });
        let uncaptured_failure = Arc::clone(&failure);
        device.on_uncaptured_error(Arc::new(move |error| {
            record_failure(
                &uncaptured_failure,
                format!("WebGPU rendering failed: {error}"),
            );
        }));

        let capabilities = surface.get_capabilities(&adapter);
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(|format| {
                matches!(
                    format,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                )
            })
            .ok_or("WebGPU exposes no compatible 8-bit canvas format")?;
        // Working tiles are linear. The sRGB view performs the display transfer once.
        let view_format = format.add_srgb_suffix();
        let size = [canvas.width().max(1), canvas.height().max(1)];
        validate_texture_size(&device, size)?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size[0],
            height: size[1],
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![view_format],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        let document_size = document_size(doc);
        validate_texture_size(&device, document_size)?;
        let scopes = ErrorScopes::new(&device);
        surface.configure(&device, &config);
        let presenter = TexturePresenter::new(&device, view_format);
        let scene =
            GpuCompositeScene::new(&device, &queue, document_size, doc.display_layers().clone())
                .map_err(|error| format!("Create canvas scene: {error:?}"))
                .and_then(|mut scene| {
                    scene.set_workspace_background([[40, 40, 40]; 2]);
                    upload_snapshot(&mut scene, doc)?;
                    Ok(scene)
                });
        if let Some(error) = scopes.finish().await {
            return Err(format!("WebGPU renderer initialization failed: {error}"));
        }
        let scene = scene?;
        let renderer = Self {
            canvas,
            instance,
            surface,
            device,
            queue,
            config,
            view_format,
            scene,
            presenter,
            failure,
            validation: ValidationQueue::default(),
            ink: InkSession::default(),
            samples: std::cell::RefCell::new(None),
            uploaded_tiles: BTreeMap::new(),
            uploaded_masks: BTreeMap::new(),
            selection: None,
            transform_guide_active: false,
        };
        renderer.check_device()?;
        Ok(renderer)
    }

    pub fn validate_document(
        &self,
        canvas: nyatidraw_api::CanvasSpec,
        tree: &nyatidraw_document::LayerTree,
    ) -> Result<(), String> {
        self.check_device()?;
        let size = [canvas.width_px, canvas.height_px];
        validate_texture_size(&self.device, size)?;
        self.scene
            .validate_document_replacement(size, tree)
            .map_err(|error| format!("Canvas resource limit: {error:?}"))
    }

    pub fn sync_document(&mut self, doc: &WebDocument) -> Result<(), String> {
        self.reset_upload_cache();
        self.check_device()?;
        let size = document_size(doc);
        validate_texture_size(&self.device, size)?;
        self.checked_update("canvas sync", |renderer| {
            renderer.scene.end_adjustment_preview();
            renderer
                .scene
                .replace_document(size, doc.display_layers().clone())
                .map_err(|error| format!("Replace canvas scene: {error:?}"))?;
            upload_snapshot(&mut renderer.scene, doc)?;
            renderer.sync_chrome(doc)
        })
    }

    pub(crate) fn stage_adjustment(&mut self, doc: &WebDocument) -> Result<(), String> {
        self.check_device()?;
        let draft = doc
            .color_adjustment_projection()
            .ok_or("Missing adjustment preview")?;
        let selection = doc
            .selection()
            .map(|mask| (mask.origin(), mask.dimensions(), mask.coverage_bytes()));
        self.checked_update("adjustment preview", |renderer| {
            renderer.scene.stage_adjustment_preview(
                doc.snapshot(),
                draft.target,
                selection,
                draft.adjustment,
            )
        })
    }

    pub(crate) fn end_adjustment(&mut self) {
        self.scene.end_adjustment_preview();
    }

    pub fn sync_onion_scene(&mut self, doc: &WebDocument) -> Result<(), String> {
        self.check_device()?;
        if self.scene.tree() != doc.display_layers() {
            self.reset_upload_cache();
            self.checked_update("onion scene sync", |renderer| {
                renderer
                    .scene
                    .replace_tree(doc.display_layers().clone())
                    .map_err(|error| format!("Replace onion scene: {error:?}"))?;
                upload_onions(&mut renderer.scene, doc)
            })?;
        }
        self.sync_chrome(doc)
    }

    pub fn begin_affine_preview(&mut self, doc: &WebDocument) {
        if let Some(mask) = doc.selection() {
            self.scene.try_begin_affine_preview(
                doc.display_active_layer(),
                mask.origin(),
                mask.dimensions(),
                mask.coverage_bytes(),
            );
        }
    }

    pub const fn has_affine_preview(&self) -> bool {
        self.scene.has_affine_preview()
    }

    pub fn update_affine_preview(
        &mut self,
        projection: &nyatidraw_api::TransformProjection,
    ) -> bool {
        if !self.scene.update_affine_preview(projection) {
            return false;
        }
        // The live handles follow the pose. Do not draw the pinned source
        // marquee over the moving pixels or regenerate a selection per frame.
        if self.selection.take().is_some() {
            self.scene.set_selection_overlay(None);
        }
        true
    }

    pub fn end_affine_preview(&mut self) {
        self.scene.end_affine_preview();
    }

    pub fn sync_chrome(&mut self, doc: &WebDocument) -> Result<(), String> {
        self.scene
            .set_solo(doc.solo_node())
            .map_err(|e| format!("Solo: {e:?}"))?;
        if self.scene.has_affine_preview() {
            Ok(())
        } else {
            self.sync_selection(doc.selection())
        }
    }

    pub fn begin_artwork_move(&mut self, doc: &WebDocument) -> Result<(), String> {
        self.check_device()?;
        self.sync_selection(doc.selection())?;
        self.checked_update("artwork move preview", |renderer| {
            renderer.scene.begin_artwork_move(
                doc.active_layer(),
                doc.snapshot().iter().map(|(key, _)| key),
            )
        })
    }

    pub fn update_artwork_move(&mut self, offset: [i32; 2]) -> Result<(), String> {
        self.scene.update_artwork_move(offset)
    }

    pub fn end_artwork_move(&mut self) {
        self.scene.end_artwork_move();
    }

    fn sync_selection(
        &mut self,
        selection: Option<&Arc<nyatidraw_paint_cpu::SelectionMask>>,
    ) -> Result<(), String> {
        let unchanged = match (&self.selection, selection) {
            (Some(before), Some(after)) => Arc::ptr_eq(&before.source, after),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return Ok(());
        }
        self.checked_update("selection upload", |renderer| {
            let mask = selection
                .map(|source| {
                    GpuSelectionMask::from_coverage(
                        &renderer.device,
                        source.origin(),
                        source.dimensions(),
                        source.coverage_bytes(),
                    )
                    .map(|gpu| SelectionGpu {
                        source: Arc::clone(source),
                        gpu,
                    })
                })
                .transpose()
                .map_err(|e| format!("Selection: {e:?}"))?;
            renderer
                .scene
                .set_selection_overlay(mask.as_ref().map(|mask| &mask.gpu));
            renderer.selection = mask;
            Ok(())
        })
    }

    pub fn set_gesture_preview(&mut self, points: &[[i32; 2]], closed: bool) {
        self.scene.set_gesture_preview(points, closed);
    }

    #[allow(clippy::cast_possible_truncation)]
    pub fn transform_guide(
        &mut self,
        transform: Option<&nyatidraw_api::TransformProjection>,
        zoom: f64,
    ) {
        if let Some(transform) = transform {
            let points: Vec<_> = nyatidraw_editor::transform_gesture::guide(transform, 7.0 / zoom)
                .into_iter()
                .map(|point| point.map(|v| v.round() as i32))
                .collect();
            self.scene.set_gesture_preview(&points, false);
            self.transform_guide_active = true;
        } else if self.transform_guide_active {
            self.scene.set_gesture_preview(&[], false);
            self.transform_guide_active = false;
        }
    }

    pub fn reset_upload_cache(&mut self) {
        self.uploaded_tiles.clear();
        self.uploaded_masks.clear();
    }

    pub fn upload_dirty(
        &mut self,
        doc: &WebDocument,
        keys: &BTreeSet<TileKey>,
    ) -> Result<(), String> {
        self.check_device()?;
        let snapshot = if doc.has_animation_display() {
            doc.snapshot()
        } else {
            doc.display_snapshot()
        };
        let mut scopes = None;
        let result = (|| {
            for key in keys {
                if doc.display_layers().raster(key.layer).is_none() {
                    continue;
                }
                let tile = snapshot.get(*key);
                let hash = tile.map(nyatidraw_tiles::TileObject::hash);
                if self.uploaded_tiles.get(key) == Some(&hash) {
                    continue;
                }
                scopes.get_or_insert_with(|| ErrorScopes::new(&self.device));
                self.scene
                    .upload_snapshot_tile(*key, tile)
                    .map_err(|error| format!("Upload changed canvas tile: {error:?}"))?;
                self.uploaded_tiles.insert(*key, hash);
            }
            Ok(())
        })();
        if let Some(scopes) = scopes {
            self.validation
                .track(scopes, "canvas tile upload", &self.failure);
        }
        result
    }

    pub fn upload_dirty_masks(
        &mut self,
        doc: &WebDocument,
        keys: &BTreeSet<nyatidraw_tiles::CoverageTileKey>,
    ) -> Result<(), String> {
        let snapshot = if doc.has_animation_display() {
            doc.snapshot()
        } else {
            doc.display_snapshot()
        };
        let ids = doc.display_layers().mask_ids();
        for &key in keys {
            if !ids.contains(&key.mask) {
                continue;
            }
            let tile = snapshot.get_coverage(key);
            let hash = tile.map(nyatidraw_tiles::CoverageTileObject::hash);
            if self.uploaded_masks.get(&key) == Some(&hash) {
                continue;
            }
            if let Some(tile) = tile {
                self.scene
                    .upload_mask_tile(key, tile)
                    .map_err(|error| format!("Upload mask: {error:?}"))?;
                self.uploaded_masks.insert(key, hash);
            } else {
                self.scene
                    .replace_mask_tiles(snapshot)
                    .map_err(|error| format!("Restore mask: {error:?}"))?;
                self.uploaded_masks.clear();
                break;
            }
        }
        Ok(())
    }

    pub fn render(&mut self, viewport: ViewportTransform) -> Result<(), String> {
        self.check_device()?;
        if viewport.physical_size.contains(&0) {
            return Ok(());
        }
        viewport
            .validate()
            .map_err(|error| format!("Invalid canvas viewport: {error:?}"))?;
        validate_texture_size(&self.device, viewport.physical_size)?;
        self.resize(viewport.physical_size);
        self.scene
            .render_viewport(viewport)
            .map_err(|error| format!("Compose canvas viewport: {error:?}"))?;
        let texture = self
            .scene
            .display_texture()
            .ok_or("Canvas compositor produced no display texture")?;
        let frame = match self.surface.get_current_texture() {
            issue @ (Frame::Lost | Frame::Outdated) => {
                if matches!(issue, Frame::Lost) {
                    self.surface = self
                        .instance
                        .create_surface(wgpu::SurfaceTarget::Canvas(self.canvas.clone()))
                        .map_err(|e| format!("Recreate WebGPU canvas: {e}"))?;
                }
                self.surface.configure(&self.device, &self.config);
                self.surface.get_current_texture()
            }
            frame => frame,
        };
        let frame = match frame {
            Frame::Success(frame) | Frame::Suboptimal(frame) => frame,
            Frame::Timeout | Frame::Occluded => return Ok(()),
            error => return Err(format!("Acquire WebGPU canvas frame: {error:?}")),
        };
        let target = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.view_format),
            ..Default::default()
        });
        self.presenter
            .present(&self.device, &self.queue, &texture, &target);
        self.queue.present(frame);
        self.check_device()
    }

    fn resize(&mut self, [width, height]: [u32; 2]) {
        if self.config.width == width
            && self.config.height == height
            && self.canvas.width() == width
            && self.canvas.height() == height
        {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    fn checked_update<T>(
        &mut self,
        operation: &'static str,
        update: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let scopes = ErrorScopes::new(&self.device);
        let result = update(self);
        self.validation.track(scopes, operation, &self.failure);
        result
    }

    fn check_device(&self) -> Result<(), String> {
        check_failure(&self.failure)
    }
}

fn check_failure(slot: &Mutex<Option<String>>) -> Result<(), String> {
    let failure = slot
        .lock()
        .map_err(|_| "WebGPU error state could not be read".to_owned())?;
    match failure.as_ref() {
        Some(message) => Err(message.clone()),
        None => Ok(()),
    }
}

fn document_size(doc: &WebDocument) -> [u32; 2] {
    let canvas = doc.canvas();
    [canvas.width_px, canvas.height_px]
}

fn validate_texture_size(device: &wgpu::Device, size: [u32; 2]) -> Result<(), String> {
    let limit = device.limits().max_texture_dimension_2d;
    if size.contains(&0) || size.iter().any(|dimension| *dimension > limit) {
        return Err(format!(
            "Canvas texture {}×{} exceeds this GPU's 1–{limit} pixel dimension range",
            size[0], size[1]
        ));
    }
    Ok(())
}

fn upload_snapshot(scene: &mut GpuCompositeScene, doc: &WebDocument) -> Result<(), String> {
    if doc.has_animation_display() {
        upload_tiles(scene, doc.snapshot(), doc.display_layers())?;
        upload_onions(scene, doc)
    } else {
        upload_tiles(scene, doc.display_snapshot(), doc.display_layers())
    }
}

fn upload_onions(scene: &mut GpuCompositeScene, doc: &WebDocument) -> Result<(), String> {
    if doc.has_animation_display() {
        for (key, tile) in doc
            .display_snapshot()
            .iter()
            .filter(|(key, _)| doc.layers().raster(key.layer).is_none())
        {
            scene
                .upload_snapshot_tile(key, Some(tile))
                .map_err(|error| format!("Upload onion tile: {error:?}"))?;
        }
    }
    Ok(())
}

fn upload_tiles(
    scene: &mut GpuCompositeScene,
    tiles: &nyatidraw_tiles::TileSnapshot,
    tree: &nyatidraw_document::LayerTree,
) -> Result<(), String> {
    scene
        .replace_mask_tiles(tiles)
        .map_err(|error| format!("Upload masks: {error:?}"))?;
    for (key, tile) in tiles.iter() {
        if tree.raster(key.layer).is_none() {
            continue;
        }
        scene
            .upload_snapshot_tile(key, Some(tile))
            .map_err(|error| format!("Upload canvas snapshot: {error:?}"))?;
    }
    Ok(())
}

fn record_failure(slot: &Mutex<Option<String>>, message: String) {
    if let Ok(mut failure) = slot.lock()
        && failure.is_none()
    {
        *failure = Some(message);
    }
}

struct TexturePresenter {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: wgpu::RenderPipeline,
}

impl TexturePresenter {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nyatidraw-web-present-layout"),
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
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("nyatidraw-web-present-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nyatidraw-web-present-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nyatidraw-web-present-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nyatidraw-web-present-pipeline"),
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
                entry_point: Some("fragment_main"),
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
        }
    }

    fn present(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
        target: &wgpu::TextureView,
    ) {
        let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nyatidraw-web-present-bind-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("nyatidraw-web-present-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nyatidraw-web-present-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
    }
}
