use super::Placement;
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
#[cfg(target_os = "ios")]
use objc2_quartz_core::CALayer;
use objc2_quartz_core::{CAMetalLayer, CATransaction};
#[cfg(target_os = "ios")]
use objc2_ui_kit::UIView;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(super) struct Child(Retained<CAMetalLayer>);

impl Child {
    pub(super) fn new(
        window: &impl HasWindowHandle,
        instance: &wgpu::Instance,
    ) -> Result<(Self, wgpu::Surface<'static>), String> {
        let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let raw = handle.as_raw();
        #[cfg(target_os = "macos")]
        let parent = {
            let RawWindowHandle::AppKit(appkit) = raw else {
                return Err("캔버스에 연결할 macOS 창이 없습니다.".into());
            };
            // GPUI creates and places this child on the main thread while the NSView is alive.
            let view = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
            if view.layer().is_none() {
                view.setWantsLayer(true);
            }
            view.layer()
                .ok_or("macOS 창의 레이어가 없습니다.".to_owned())?
        };
        #[cfg(target_os = "ios")]
        let parent: Retained<CALayer> = {
            let RawWindowHandle::UiKit(uikit) = raw else {
                return Err("캔버스에 연결할 iOS 창이 없습니다.".into());
            };
            // GPUI creates and places this child on the main thread while the UIView is alive.
            let view = unsafe { uikit.ui_view.cast::<UIView>().as_ref() };
            view.layer()
        };
        let child = Self(CAMetalLayer::new());
        child.0.setHidden(true);
        parent.addSublayer(&child.0);
        let ptr = Retained::as_ptr(&child.0).cast_mut().cast();
        // Canvas joins the render thread before releasing the retained Metal layer.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr))
        }
        .map_err(|e| e.to_string())?;
        Ok((child, surface))
    }

    pub(super) fn position(&self, placement: Placement) {
        #[cfg(target_os = "macos")]
        let parent = match self.0.superlayer() {
            Some(parent) => parent,
            None => return,
        };
        #[cfg(target_os = "ios")]
        if self.0.superlayer().is_none() {
            return;
        }
        let [x, y] = placement.origin.map(f64::from);
        let [width, height] = placement.size.map(f64::from);
        #[cfg(target_os = "macos")]
        let y = if parent.isGeometryFlipped() {
            y
        } else {
            parent.bounds().size.height - y - height
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.0.setContentsScale(f64::from(placement.scale));
        self.0
            .setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)));
        self.0.setHidden(false);
        CATransaction::commit();
    }

    pub(super) fn hide(&self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.0.setHidden(true);
        CATransaction::commit();
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.0.removeFromSuperlayer();
    }
}
