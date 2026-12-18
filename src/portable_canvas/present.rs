use super::Mailbox;
use crate::{
    live_ink::LiveInkBridge,
    native_canvas::{RenderedCanvas, SharedGpuCanvas},
    picker_overlay::PickerOverlay,
    texture_presenter::{Backdrop, CanvasFrame, TexturePresenter},
};
use std::sync::atomic::Ordering;

pub(super) struct Output {
    surface: wgpu::Surface<'static>,
    presenter: TexturePresenter,
    picker: Option<PickerOverlay>,
    config: wgpu::SurfaceConfiguration,
    backdrop: Backdrop,
}

impl Output {
    pub(super) fn new(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        surface: wgpu::Surface<'static>,
    ) -> Result<Self, String> {
        let mut config = surface
            .get_default_config(adapter, 0, 0)
            .ok_or("캔버스를 표시할 수 있는 GPU가 없습니다.")?;
        let caps = surface.get_capabilities(adapter);
        if let Some(format) = caps.formats.iter().find(|f| f.is_srgb()) {
            config.format = *format;
        }
        if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            config.present_mode = wgpu::PresentMode::Mailbox;
        }
        config.desired_maximum_frame_latency = 1;
        Ok(Self {
            presenter: TexturePresenter::new(device, config.format),
            surface,
            picker: None,
            config,
            backdrop: Backdrop::default(),
        })
    }

    pub(super) fn capture_if_requested(
        &self,
        ink: &LiveInkBridge,
        mailbox: &Mailbox,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        canvas: &mut SharedGpuCanvas,
    ) -> bool {
        let Some(request) = mailbox.backdrop.lock().unwrap().take() else {
            return false;
        };
        if request.epoch != ink.project_epoch() || request.reply.is_closed() {
            return false;
        }
        let result = canvas
            .overlay_viewport(request.size, request.scale)
            .and_then(|frame| self.backdrop.capture(device, queue, &frame));
        if request.reply.try_send(result).is_ok() {
            ink.notify_ui();
        }
        true
    }

    pub(super) fn show(
        &mut self,
        ink: &LiveInkBridge,
        mailbox: &Mailbox,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        display: &RenderedCanvas,
        scale: f64,
    ) -> Result<bool, String> {
        use crate::performance::{FrameMark, Span, Stage, frame_mark};
        let size = display.texture.size();
        if size.width != self.config.width || size.height != self.config.height {
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(device, &self.config);
        }
        let acquire = Span::new(Stage::SurfaceAcquire);
        frame_mark(FrameMark::AcquireBegin);
        let result = self.surface.get_current_texture();
        frame_mark(FrameMark::AcquireEnd);
        drop(acquire);
        let frame = match result {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::OutOfMemory) => {
                return Err("GPU 표시 메모리가 부족합니다.".into());
            }
            Err(reason) => {
                if matches!(
                    reason,
                    wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated
                ) {
                    self.config.width = 0;
                }
                ink.request_redraw();
                return Ok(false);
            }
        };
        let present = Span::new(Stage::SurfacePresent);
        frame_mark(FrameMark::PresentBegin);
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.presenter.present_canvas(
            device,
            queue,
            &view,
            &mut CanvasFrame {
                display,
                ink,
                picker: &mut self.picker,
                origin: [0, 0],
                scale,
            },
        );
        let guard = mailbox
            .present
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if mailbox.hidden.load(Ordering::Acquire)
            || ink.canvas_viewport_snapshot().geometry_epoch != display.geometry_epoch
        {
            return Ok(false);
        }
        frame.present();
        drop(guard);
        frame_mark(FrameMark::PresentEnd);
        drop(present);
        crate::performance::presented();
        if let Some(timing) = display.history_timing {
            timing.presented();
        }
        Ok(true)
    }
}
