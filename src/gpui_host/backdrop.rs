use std::sync::Arc;

use gpui_kit::{App, Bounds, Corners, Pixels, RenderImage, Size, Window, px, size};

use crate::{
    desktop_canvas::DesktopCanvasHandle,
    live_ink::{BackdropView, LiveInkBridge},
    texture_presenter::BackdropRequest,
};

#[derive(Default)]
pub(crate) struct Backdrop {
    requested: Option<BackdropView>,
    pending: Option<async_channel::Receiver<Result<image::Frame, String>>>,
    displayed: Option<Arc<RenderImage>>,
}

impl Backdrop {
    pub(crate) fn invalidate(&mut self) {
        self.pending = None;
        self.requested = None;
    }

    pub(crate) fn clear(&mut self, window: &mut Window, cx: &mut App) {
        self.invalidate();
        if let Some(image) = self.displayed.take() {
            cx.drop_image(image, Some(window));
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(crate) fn prepaint(
        &mut self,
        bounds: Bounds<Pixels>,
        canvas: &DesktopCanvasHandle,
        ink: &LiveInkBridge,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(Size<Pixels>, Arc<RenderImage>)> {
        let scale = window.scale_factor();
        let size_px = [bounds.size.width, bounds.size.height]
            .map(|v| (f64::from(f32::from(v)) * f64::from(scale)).round() as u32);
        if size_px.contains(&0) {
            self.clear(window, cx);
            return None;
        }
        let viewport = ink.backdrop_view(size_px, scale);
        if self.requested.as_ref() != Some(&viewport) {
            self.clear(window, cx);
            let (reply, receiver) = async_channel::bounded(1);
            canvas.request_backdrop(BackdropRequest {
                size: size_px,
                scale: f64::from(scale),
                epoch: viewport.epoch,
                reply,
            });
            self.requested = Some(viewport);
            self.pending = Some(receiver);
            return None;
        }
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(Ok(frame)) => {
                    self.pending = None;
                    self.displayed = Some(Arc::new(RenderImage::new([frame])));
                }
                Ok(Err(error)) => {
                    self.pending = None;
                    ink.publish_activation_notice(error);
                }
                Err(async_channel::TryRecvError::Closed) => self.pending = None,
                Err(async_channel::TryRecvError::Empty) => {}
            }
        }
        if viewport.input_busy {
            return None;
        }
        self.displayed.as_ref().map(|image| {
            let [w, h] = size_px.map(|v| px(v as f32 / scale));
            (size(w, h), image.clone())
        })
    }
}

#[allow(clippy::cast_possible_truncation)]
pub(crate) fn paint(
    bounds: Bounds<Pixels>,
    frame: Option<(Size<Pixels>, Arc<RenderImage>)>,
    window: &mut Window,
    _: &mut App,
) {
    let Some((size, image)) = frame else { return };
    // SetWindowPos rounds the physical origin and extent independently.
    let scale = f64::from(window.scale_factor());
    let snap = |v: Pixels| px(((f64::from(f32::from(v)) * scale).round() / scale) as f32);
    let clip = Bounds::new(bounds.origin.map(snap), bounds.size.map(snap));
    if let Err(error) = window.paint_image(
        clip,
        Bounds::new(clip.origin, size),
        Corners::default(),
        image,
        0,
        false,
    ) {
        eprintln!("desktop-shell event=canvas-backdrop-paint-failed error={error}");
    }
}
