use std::sync::Arc;

use gpui_kit::{App, Bounds, Corners, Pixels, RenderImage, Size, Window, px, size};

use crate::{
    desktop_canvas::DesktopCanvasHandle, live_ink::LiveInkBridge, render_host::BackdropRequest,
};

#[derive(Clone, PartialEq)]
struct Viewport {
    size: [u32; 2],
    scale: f32,
    epoch: u64,
    revision: nyatidraw_api::Revision,
    view: nyatidraw_api::ViewportProjection,
    edit: nyatidraw_api::EditProjection,
    frame: Option<nyatidraw_api::FrameId>,
    onion_skin: bool,
    input_serial: u64,
    appearance: crate::workspace_appearance::WorkspaceAppearance,
}

#[derive(Default)]
pub(super) struct Backdrop {
    requested: Option<(Viewport, bool)>,
    pending: Option<(
        Viewport,
        async_channel::Receiver<Result<image::Frame, String>>,
    )>,
    displayed: Option<(Viewport, Arc<RenderImage>)>,
}

impl Backdrop {
    pub(super) fn invalidate(&mut self) {
        self.pending = None;
        self.requested = None;
    }

    pub(super) fn clear(&mut self, window: &mut Window, cx: &mut App) {
        self.invalidate();
        if let Some((_, image)) = self.displayed.take() {
            cx.drop_image(image, Some(window));
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(super) fn prepaint(
        &mut self,
        bounds: Bounds<Pixels>,
        canvas: &DesktopCanvasHandle,
        ink: &LiveInkBridge,
        hidden: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(Size<Pixels>, Arc<RenderImage>)> {
        let scale = window.scale_factor();
        let size_px = [bounds.size.width, bounds.size.height]
            .map(|v| (f64::from(f32::from(v)) * f64::from(scale)).round() as u32);
        if size_px.contains(&0) {
            return None;
        }
        let projection = ink.protocol_snapshot().0;
        let (input_serial, input_busy) = ink.backdrop_input_state();
        let stable = !input_busy
            && !projection.edit.busy
            && projection.edit.transform.is_none()
            && projection.edit.color_adjustment.is_none()
            && !projection.animation.playing;
        let viewport = Viewport {
            size: size_px,
            scale,
            epoch: ink.project_epoch(),
            revision: projection.revision,
            view: projection.viewport,
            edit: projection.edit,
            frame: projection.animation.active_frame,
            onion_skin: projection.animation.onion_skin,
            input_serial,
            appearance: ink.workspace_appearance(),
        };
        if self
            .displayed
            .as_ref()
            .is_some_and(|(old, _)| old.epoch != viewport.epoch)
        {
            self.clear(window, cx);
        }
        if let Some((captured, receiver)) = &self.pending {
            let captured = captured.clone();
            match receiver.try_recv() {
                Ok(Ok(frame)) => {
                    self.pending = None;
                    if captured == viewport {
                        let image = Arc::new(RenderImage::new([frame]));
                        if let Some((_, previous)) = self.displayed.replace((captured, image)) {
                            cx.drop_image(previous, Some(window));
                        }
                    }
                }
                Ok(Err(error)) => {
                    self.pending = None;
                    if hidden {
                        ink.publish_activation_notice(error);
                    }
                }
                Err(async_channel::TryRecvError::Closed) => self.pending = None,
                Err(async_channel::TryRecvError::Empty) => {}
            }
        }
        if !hidden && !stable {
            self.invalidate();
            return None;
        }
        let reusable = stable
            && self
                .displayed
                .as_ref()
                .is_some_and(|(captured, _)| *captured == viewport);
        if reusable {
            self.pending = None;
            self.requested = Some((viewport.clone(), hidden));
        } else if self.requested.as_ref() != Some(&(viewport.clone(), hidden)) {
            let (reply, receiver) = async_channel::bounded(1);
            self.requested = Some((viewport.clone(), hidden));
            self.pending = Some((viewport.clone(), receiver));
            canvas.request_backdrop(BackdropRequest {
                size: size_px,
                scale: f64::from(scale),
                epoch: viewport.epoch,
                urgent: hidden,
                input_serial,
                reply,
            });
        }
        if !hidden {
            return None;
        }
        self.displayed
            .as_ref()
            .filter(|(view, _)| *view == viewport && !input_busy)
            .map(|(view, image)| {
                let [w, h] = view.size.map(|v| px(v as f32 / view.scale));
                (size(w, h), image.clone())
            })
    }
}

#[allow(clippy::cast_possible_truncation)]
pub(super) fn paint(
    bounds: Bounds<Pixels>,
    frame: Option<(Size<Pixels>, Arc<RenderImage>)>,
    window: &mut Window,
    _: &mut App,
) {
    let Some((size, image)) = frame else { return };
    // SetWindowPos rounds the physical origin and extent independently. Clip
    // a previous image during a resize instead of stretching it to new bounds.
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
