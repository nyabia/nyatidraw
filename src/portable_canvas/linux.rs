use super::Placement;
use gpui_kit::Window;
use raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle,
    WaylandWindowHandle, XcbDisplayHandle, XcbWindowHandle,
};
use std::{error::Error, num::NonZeroU32, ptr::NonNull};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry,
        wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use x11rb::{
    connection::Connection as _,
    protocol::{
        shape::{self, ConnectionExt as _},
        xproto::{
            ClipOrdering, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, WindowClass,
        },
    },
    xcb_ffi::XCBConnection,
};

pub(super) struct Child(NativeWindow);

enum NativeWindow {
    Wayland(Wayland),
    X11(X11),
}

impl Child {
    pub(super) fn new(
        window: &Window,
        instance: &wgpu::Instance,
    ) -> Result<(Self, wgpu::Surface<'static>), String> {
        Self::create(window, instance).map_err(|e| format!("캔버스 표시 영역 생성 실패: {e}"))
    }

    fn create(
        window: &Window,
        instance: &wgpu::Instance,
    ) -> Result<(Self, wgpu::Surface<'static>), Box<dyn Error>> {
        let parent = HasWindowHandle::window_handle(window)?.as_raw();
        let display = window.display_handle()?.as_raw();
        let (child, raw_display_handle, raw_window_handle) = match (display, parent) {
            (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) => {
                let child = Wayland::create(d, w)?;
                let ptr = NonNull::new(child.surface.id().as_ptr().cast()).ok_or("wl_surface")?;
                (
                    NativeWindow::Wayland(child),
                    display,
                    WaylandWindowHandle::new(ptr).into(),
                )
            }
            (_, RawWindowHandle::Xcb(w)) => X11::create(w.window.get())?,
            (_, RawWindowHandle::Xlib(w)) => X11::create(w.window.try_into()?)?,
            _ => return Err("지원하지 않는 Linux 창 형식".into()),
        };
        // Canvas joins the render thread before dropping its owned child and display connection.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(raw_display_handle),
                raw_window_handle,
            })
        }?;
        Ok((Self(child), surface))
    }

    pub(super) fn position(&mut self, placement: Placement) {
        match &mut self.0 {
            NativeWindow::Wayland(w) => w.position(placement),
            NativeWindow::X11(w) => w.position(placement),
        }
    }

    pub(super) fn hide(&self) {
        match &self.0 {
            NativeWindow::Wayland(w) => {
                w.surface.attach(None, 0, 0);
                w.surface.commit();
                let _ = w.queue.flush();
            }
            NativeWindow::X11(w) => {
                let _ = w.connection.unmap_window(w.id);
                let _ = w.connection.flush();
            }
        }
    }
}

struct Events;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Events: ignore WlCompositor);
delegate_noop!(Events: ignore WlSubcompositor);
delegate_noop!(Events: ignore WlSurface);
delegate_noop!(Events: ignore WlSubsurface);
delegate_noop!(Events: ignore WlRegion);
delegate_noop!(Events: ignore WpViewporter);
delegate_noop!(Events: ignore WpViewport);

struct Wayland {
    queue: EventQueue<Events>,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: Option<WpViewport>,
}

impl Wayland {
    fn create(d: WaylandDisplayHandle, w: WaylandWindowHandle) -> Result<Self, Box<dyn Error>> {
        // GPUI owns both handles. This connection has a private event queue and never disconnects the display.
        let backend = unsafe { Backend::from_foreign_display(d.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        // The live window handle identifies the parent's wl_surface on this connection.
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast()) }?;
        let parent = WlSurface::from_id(&connection, id)?;
        let (globals, queue) = registry_queue_init::<Events>(&connection)?;
        let handle = queue.handle();
        let compositor: WlCompositor = globals.bind(&handle, 1..=4, ())?;
        let sub: WlSubcompositor = globals.bind(&handle, 1..=1, ())?;
        let surface = compositor.create_surface(&handle, ());
        let region = compositor.create_region(&handle, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        let subsurface = sub.get_subsurface(&surface, &parent, &handle, ());
        sub.destroy();
        subsurface.set_desync();
        let viewport = globals
            .bind::<WpViewporter, _, _>(&handle, 1..=1, ())
            .ok()
            .map(|manager| {
                let viewport = manager.get_viewport(&surface, &handle, ());
                manager.destroy();
                viewport
            });
        surface.commit();
        queue.flush()?;
        Ok(Self {
            queue,
            surface,
            subsurface,
            viewport,
        })
    }

    #[allow(clippy::cast_possible_truncation)]
    fn position(&mut self, place: Placement) {
        let _ = self.queue.dispatch_pending(&mut Events);
        let [x, y] = place.origin.map(|v| v.round() as i32);
        self.subsurface.set_position(x, y);
        if let Some(viewport) = &self.viewport {
            let [w, h] = place.size.map(|v| v.round().max(1.) as i32);
            viewport.set_destination(w, h);
        } else if self.surface.version() >= 3 {
            self.surface
                .set_buffer_scale(place.scale.round().max(1.) as i32);
        }
        self.surface.commit();
        let _ = self.queue.flush();
    }
}

impl Drop for Wayland {
    fn drop(&mut self) {
        if let Some(viewport) = self.viewport.take() {
            viewport.destroy();
        }
        self.subsurface.destroy();
        self.surface.destroy();
        let _ = self.queue.flush();
    }
}

struct X11 {
    connection: XCBConnection,
    id: u32,
}

impl X11 {
    fn create(
        parent: u32,
    ) -> Result<(NativeWindow, RawDisplayHandle, RawWindowHandle), Box<dyn Error>> {
        let (connection, _) = XCBConnection::connect(None)?;
        let parent_root = connection.get_geometry(parent)?.reply()?.root;
        // Inheriting a transparent 32-bit GPUI visual can leave an opaque Vulkan child blank.
        let (screen, root) = connection
            .setup()
            .roots
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.root == parent_root)
            .ok_or("X11 root")?;
        let id = connection.generate_id()?;
        connection
            .create_window(
                root.root_depth,
                id,
                parent,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                root.root_visual,
                &CreateWindowAux::default()
                    .border_pixel(0)
                    .background_pixel(0)
                    .colormap(root.default_colormap),
            )?
            .check()?;
        connection
            .shape_rectangles(
                shape::SO::SET,
                shape::SK::INPUT,
                ClipOrdering::UNSORTED,
                id,
                0,
                0,
                &[],
            )?
            .check()?;
        let ptr = NonNull::new(connection.get_raw_xcb_connection()).ok_or("xcb_connection")?;
        let display = XcbDisplayHandle::new(Some(ptr), screen.try_into()?);
        let mut window = XcbWindowHandle::new(NonZeroU32::new(id).ok_or("xcb_window")?);
        window.visual_id = NonZeroU32::new(root.root_visual);
        Ok((
            NativeWindow::X11(Self { connection, id }),
            display.into(),
            window.into(),
        ))
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn position(&self, place: Placement) {
        let [x, y] = place.origin.map(|v| (v * place.scale).round() as i32);
        let [w, h] = place.size.map(|v| (v * place.scale).round().max(1.) as u32);
        let size = ConfigureWindowAux::new().x(x).y(y).width(w).height(h);
        let _ = self.connection.configure_window(self.id, &size);
        let _ = self.connection.map_window(self.id);
        let _ = self.connection.flush();
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        let _ = self.connection.destroy_window(self.id);
        let _ = self.connection.flush();
    }
}
