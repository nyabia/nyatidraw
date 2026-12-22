use super::*;
use std::{cell::RefCell, panic::Location};

#[derive(Default)]
pub(super) struct TouchRegions {
    painted: Vec<Bounds<Pixels>>,
    published: Vec<Bounds<Pixels>>,
    quick_painted: Vec<Bounds<Pixels>>,
    quick_published: Vec<Bounds<Pixels>>,
    viewport: Option<(Size<Pixels>, f32)>,
    visible: Option<Bounds<Pixels>>,
    notice: Option<Bounds<Pixels>>,
}

impl TouchRegions {
    pub(super) fn clear_quick(&mut self, host: &dyn EditorHost) {
        if !self.quick_published.is_empty() {
            self.quick_published.clear();
            host.quick_tool_bounds(&[]);
        }
        self.quick_painted.clear();
    }

    fn publish(&mut self, host: &dyn EditorHost, window: &Window) {
        if let Some(notice) = self.notice {
            for regions in [&mut self.painted, &mut self.quick_painted] {
                for index in (0..regions.len()).rev() {
                    let bounds = regions[index];
                    let covered = bounds.intersect(&notice);
                    if !covered.is_empty() {
                        regions.swap_remove(index);
                        regions.extend(uncovered(bounds, covered).filter(|part| !part.is_empty()));
                    }
                }
            }
        }
        let viewport = Some((window.viewport_size(), window.scale_factor()));
        if self.quick_painted != self.quick_published || self.viewport != viewport {
            std::mem::swap(&mut self.quick_painted, &mut self.quick_published);
            host.quick_tool_bounds(&self.quick_published);
        }
        if self.painted != self.published || self.viewport != viewport {
            self.viewport = viewport;
            std::mem::swap(&mut self.painted, &mut self.published);
            host.protected_touch_bounds(window, &self.published);
        }
    }
}

fn uncovered(
    bounds: Bounds<Pixels>,
    covered: Bounds<Pixels>,
) -> impl Iterator<Item = Bounds<Pixels>> {
    let end = bounds.bottom_right();
    let covered_end = covered.bottom_right();
    [
        Bounds::from_corners(bounds.origin, point(end.x, covered.origin.y)),
        Bounds::from_corners(point(bounds.origin.x, covered_end.y), end),
        Bounds::from_corners(
            point(bounds.origin.x, covered.origin.y),
            point(covered.origin.x, covered_end.y),
        ),
        Bounds::from_corners(
            point(covered_end.x, covered.origin.y),
            point(end.x, covered_end.y),
        ),
    ]
    .into_iter()
}

enum Role {
    Workspace {
        host: Rc<dyn EditorHost>,
        enabled: bool,
        regions: Rc<RefCell<TouchRegions>>,
    },
    Protected(Rc<RefCell<TouchRegions>>),
    QuickTool(Rc<RefCell<TouchRegions>>),
    Notice(Rc<RefCell<TouchRegions>>),
    Menu,
    Tooltip,
    PenFrame(PenScroll),
    PenPort(PenScrollTarget, PenScrollAxis),
    PenBlock(PenScroll, bool),
}

// Forward the child's own layout and hitboxes. Recording during paint gets the
// final scrolled bounds under its ancestors' masks, not an abandoned prepaint.
pub(super) struct TouchGeometry {
    child: AnyElement,
    role: Role,
}

fn geometry(child: impl IntoElement, role: Role) -> TouchGeometry {
    TouchGeometry {
        child: child.into_any_element(),
        role,
    }
}

pub(super) fn tooltip_surface(child: impl IntoElement) -> AnyElement {
    geometry(child, Role::Tooltip).into_any_element()
}

pub(super) fn pen_scroll(
    child: impl IntoElement,
    target: &PenScrollTarget,
    axis: PenScrollAxis,
) -> AnyElement {
    geometry(child, Role::PenPort(target.clone(), axis)).into_any_element()
}

pub(super) fn pen_control(child: impl IntoElement, router: &PenScroll) -> AnyElement {
    geometry(child, Role::PenBlock(router.clone(), false)).into_any_element()
}

impl EditorView {
    pub(super) fn pen_scroll_target(&self, id: impl Into<ElementId>) -> PenScrollTarget {
        self.pen_scroll_targets
            .borrow_mut()
            .entry(id.into())
            .or_insert_with(|| self.host.pen_scroll().target())
            .clone()
    }

    pub(super) fn pen_native(&self, child: impl IntoElement) -> AnyElement {
        pen_control(child, self.host.pen_scroll())
    }

    pub(super) fn pen_overlay(&self, child: impl IntoElement) -> AnyElement {
        geometry(child, Role::PenBlock(self.host.pen_scroll().clone(), true)).into_any_element()
    }

    pub(super) fn pen_frame(&self, child: impl IntoElement) -> AnyElement {
        geometry(child, Role::PenFrame(self.host.pen_scroll().clone())).into_any_element()
    }

    pub(super) fn measure_menu_surface(&self, child: impl IntoElement) -> AnyElement {
        geometry(child, Role::Menu).into_any_element()
    }

    pub(super) fn protect_canvas_control(&self, child: impl IntoElement) -> AnyElement {
        geometry(child, Role::QuickTool(self.touch_regions.clone())).into_any_element()
    }

    pub(super) fn protect_panel_touch(
        &self,
        kind: PanelKind,
        child: impl IntoElement,
    ) -> AnyElement {
        let child = child.into_any_element();
        if matches!(kind, PanelKind::Layers | PanelKind::History) {
            geometry(child, Role::Protected(self.touch_regions.clone())).into_any_element()
        } else {
            child
        }
    }

    pub(super) fn exclude_notice_touch(&self, child: impl IntoElement) -> TouchGeometry {
        geometry(
            self.pen_native(child),
            Role::Notice(self.touch_regions.clone()),
        )
    }

    pub(super) fn track_touch_geometry(&self, child: impl IntoElement) -> TouchGeometry {
        geometry(
            child,
            Role::Workspace {
                host: self.host.clone(),
                enabled: !self.blocking_overlay(),
                regions: self.touch_regions.clone(),
            },
        )
    }
}

impl Element for TouchGeometry {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Role::PenFrame(router) = &self.role {
            // Deferred overlays paint after the workspace; they also register
            // in this frame, in the same back-to-front order as GPUI paints.
            router.begin_frame();
        }
        let _ = self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        match &self.role {
            Role::Workspace {
                host,
                enabled,
                regions,
            } => {
                {
                    let mut regions = regions.borrow_mut();
                    regions.painted.clear();
                    regions.quick_painted.clear();
                    regions.notice = None;
                    regions.visible = enabled.then(|| window.fully_visible_bounds());
                }
                self.child.paint(window, cx);
                regions.borrow_mut().publish(host.as_ref(), window);
            }
            Role::Menu | Role::Tooltip => {
                let bounds = if matches!(self.role, Role::Tooltip) {
                    // GPUI Kit's tooltip surface has a three-quarter-rem margin.
                    bounds.inset(window.rem_size() * 0.75)
                } else {
                    bounds
                };
                overlay_surfaces::record(bounds, window, cx);
                self.child.paint(window, cx);
            }
            role
            @ (Role::Protected(regions) | Role::QuickTool(regions) | Role::Notice(regions)) => {
                {
                    let mut regions = regions.borrow_mut();
                    if let Some(visible) = regions.visible {
                        let clipped = bounds
                            .intersect(&window.content_mask().bounds)
                            .intersect(&visible);
                        if !clipped.is_empty() {
                            match role {
                                Role::Protected(_) => regions.painted.push(clipped),
                                Role::QuickTool(_) => regions.quick_painted.push(clipped),
                                Role::Notice(_) => regions.notice = Some(clipped),
                                _ => unreachable!(),
                            }
                        }
                    }
                }
                self.child.paint(window, cx);
            }
            Role::PenPort(target, axis) => {
                let bounds = pen_scroll::clipped(bounds, window);
                if !bounds.is_empty() {
                    target.register(*axis, bounds);
                }
                self.child.paint(window, cx);
            }
            Role::PenBlock(router, overlay) => {
                let bounds = pen_scroll::clipped(bounds, window);
                if !bounds.is_empty() {
                    router.block(bounds, *overlay);
                }
                self.child.paint(window, cx);
            }
            Role::PenFrame(_) => self.child.paint(window, cx),
        }
    }
}
