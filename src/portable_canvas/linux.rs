use super::{DesktopCanvasHandle, Graphics, Mailbox};
use crate::{
    live_ink::LiveInkBridge,
    native_canvas::RenderedCanvas,
    performance::compositor::{Submission, Submissions},
    picker_overlay::PickerOverlay,
    texture_presenter::{CanvasFrame, TexturePresenter},
};
use gpui_kit::{App, Bounds, DevicePixels, IntoElement, Pixels, Styled, Window, canvas, px, size};
use gpui_renderer_wgpu::{WgpuContext, WgpuDynamicTexture, wgpu_context};
use std::{cell::RefCell, rc::Rc, sync::Arc};

struct Frame {
    display: RenderedCanvas,
    scale: f64,
    project: u64,
    submission: Submission,
}

struct Image {
    texture: WgpuDynamicTexture,
    dimensions: [u32; 2],
    project: u64,
}

struct Layer {
    context: WgpuContext,
    presenter: TexturePresenter,
    picker: Option<PickerOverlay>,
    image: Option<Image>,
    error_generation: u64,
}

pub(super) struct View(Rc<RefCell<Layer>>);

pub(super) struct Target {
    context: WgpuContext,
    frames: async_channel::Sender<Frame>,
    submissions: Submissions,
}

impl Target {
    pub(super) fn open(self, _: &Mailbox) -> Result<(Graphics, Self), String> {
        if self.context.device_lost() {
            return Err("GPU 연결이 끊어져 캔버스를 열 수 없습니다.".into());
        }
        let graphics = Graphics {
            adapter: self.context.adapter.clone(),
            device: (*self.context.device).clone(),
            queue: (*self.context.queue).clone(),
        };
        Ok((graphics, self))
    }

    pub(super) fn show(
        &mut self,
        ink: &LiveInkBridge,
        display: RenderedCanvas,
        scale: f64,
    ) -> Result<(), String> {
        let frame = Frame {
            submission: self.submissions.defer(display.history_timing),
            display,
            scale,
            project: ink.project_epoch(),
        };
        // Only presentation can be superseded. Artwork and input stay on the render worker.
        self.frames
            .force_send(frame)
            .map(|_| ())
            .map_err(|_| "그림을 표시할 창이 닫혔습니다.".into())
    }
}

impl View {
    pub(super) fn new(
        ink: &LiveInkBridge,
        window: &Window,
        cx: &App,
    ) -> Result<(Self, Target), String> {
        let context = wgpu_context().ok_or("GPUI가 사용하는 GPU에 연결할 수 없습니다.")?;
        let layer = Rc::new(RefCell::new(Layer {
            presenter: TexturePresenter::new(&context.device, context.color_texture_format()),
            context: context.clone(),
            image: None,
            picker: None,
            error_generation: 0,
        }));
        let (frames, receiver) = async_channel::bounded::<Frame>(1);
        let target = Rc::downgrade(&layer);
        let ink = ink.clone();
        window
            .spawn(cx, async move |cx| {
                while let Ok(frame) = receiver.recv().await {
                    let Some(layer) = target.upgrade() else { break };
                    if ink.workspace_failed()
                        || frame.project != ink.project_epoch()
                        || frame.display.geometry_epoch
                            != ink.canvas_viewport_snapshot().geometry_epoch
                    {
                        continue;
                    }
                    let Ok(result) =
                        cx.update(|window, _| layer.borrow_mut().render(window, &ink, &frame))
                    else {
                        break;
                    };
                    if let Err(reason) = result {
                        layer.borrow_mut().image = None;
                        ink.publish_workspace_error(reason);
                    }
                }
            })
            .detach();
        Ok((
            Self(layer),
            Target {
                context,
                frames,
                submissions: Submissions::default(),
            },
        ))
    }
}

impl Layer {
    fn ensure_device(&mut self) -> Result<(), String> {
        if self.context.device_lost()
            || !wgpu_context()
                .is_some_and(|current| Arc::ptr_eq(&current.device, &self.context.device))
        {
            return Err("표시 장치가 바뀌어 그리기를 중단했습니다. 그림을 다시 열어주세요.".into());
        }
        if let Some(error) = self
            .context
            .errors()
            .observe_error(&mut self.error_generation)
        {
            return Err(format!("GPU 표시 오류로 그리기를 중단했습니다. {error}"));
        }
        Ok(())
    }

    fn render(
        &mut self,
        window: &mut Window,
        ink: &LiveInkBridge,
        frame: &Frame,
    ) -> Result<(), String> {
        self.ensure_device()?;
        let display = &frame.display;
        let dimensions = [display.texture.width(), display.texture.height()];
        if self
            .image
            .as_ref()
            .is_none_or(|image| image.dimensions != dimensions || image.project != frame.project)
        {
            let [w, h] = dimensions.map(|v| DevicePixels(i32::try_from(v).unwrap_or(i32::MAX)));
            let texture = self
                .context
                .create_dynamic_texture(size(w, h))
                .map_err(|e| e.to_string())?;
            self.image = Some(Image {
                texture,
                dimensions,
                project: frame.project,
            });
            window.refresh();
        }
        let image = self
            .image
            .as_ref()
            .expect("allocated to match the viewport");
        frame
            .submission
            .measure(|| {
                image.texture.render(window, |target| {
                    self.presenter.present_canvas(
                        &self.context.device,
                        &self.context.queue,
                        target,
                        &mut CanvasFrame {
                            display,
                            ink,
                            picker: &mut self.picker,
                            origin: [0, 0],
                            visible_rects: None,
                            scale: frame.scale,
                        },
                    );
                    Ok(())
                })
            })
            .map_err(|e| e.to_string())?;
        if let Some(view) = display.viewport {
            let _ = ink.publish_renderer_view(
                view.pan,
                view.zoom,
                view.rotation_radians,
                view.mirrored_horizontal,
                display.geometry_epoch,
            );
        }
        Ok(())
    }

    fn paint(
        &mut self,
        window: &mut Window,
        ink: &LiveInkBridge,
        bounds: Bounds<Pixels>,
    ) -> Result<(), String> {
        self.ensure_device()?;
        if let Some(image) = &self.image
            && image.project == ink.project_epoch()
        {
            image
                .texture
                .paint(window, bounds)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

pub(super) fn element(draw: DesktopCanvasHandle) -> impl IntoElement {
    let paint = draw.clone();
    canvas(
        move |bounds, window, _| {
            let scale = window.scale_factor();
            let bounds = bounds.map(|value| px((f32::from(value) * scale).round() / scale));
            draw.0.frame(bounds, window);
            bounds
        },
        move |_, bounds, window, _| {
            let state = &paint.0;
            let mut layer = state.output.0.borrow_mut();
            if let Err(reason) = layer.paint(window, &state.ink, bounds) {
                layer.image = None;
                state.ink.publish_workspace_error(reason);
            }
        },
    )
    .size_full()
}
