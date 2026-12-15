use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use gpui_kit::{AnyElement, Bounds, Context, IntoElement, Pixels, Point, ScrollHandle, Window, px};

const TAP_SLOP: Pixels = px(5.);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PenScrollAxis {
    Horizontal,
    Vertical,
}

impl PenScrollAxis {
    fn component(self, point: Point<Pixels>) -> Pixels {
        match self {
            Self::Horizontal => point.x,
            Self::Vertical => point.y,
        }
    }

    fn scroll(self, handle: &ScrollHandle, delta: Pixels) -> bool {
        let mut offset = handle.offset();
        let maximum = self.component(handle.max_offset());
        let value = match self {
            Self::Horizontal => &mut offset.x,
            Self::Vertical => &mut offset.y,
        };
        let next = (*value + delta).clamp(-maximum, px(0.));
        if *value == next {
            return false;
        }
        *value = next;
        handle.set_offset(offset);
        true
    }
}

#[derive(Clone, Default)]
pub struct PenScroll(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    regions: Vec<Region>,
    active: Option<Contact>,
    stock_popups: usize,
}

struct Region {
    bounds: Bounds<Pixels>,
    role: PenRegion,
}

enum PenRegion {
    Port(Rc<ScrollHandle>, PenScrollAxis),
    Control,
    Overlay,
}

struct Contact {
    id: u32,
    target: Rc<ScrollHandle>,
    axis: PenScrollAxis,
    motion: Motion,
    initial_offset: Point<Pixels>,
    cancelled: bool,
}

struct Motion {
    origin: Point<Pixels>,
    last: Point<Pixels>,
    tap: bool,
    dragging: bool,
}

impl Motion {
    fn new(origin: Point<Pixels>) -> Self {
        Self {
            origin,
            last: origin,
            tap: true,
            dragging: false,
        }
    }

    fn update(&mut self, at: Point<Pixels>, axis: PenScrollAxis) -> Pixels {
        let travel = at - self.origin;
        if travel.x.abs().max(travel.y.abs()) >= TAP_SLOP {
            self.tap = false;
        }
        if !self.dragging && axis.component(travel).abs() < TAP_SLOP {
            return px(0.);
        }
        self.dragging = true;
        axis.component(at - std::mem::replace(&mut self.last, at))
    }
}

#[derive(Clone)]
pub struct PenScrollTarget {
    owner: Weak<RefCell<State>>,
    handle: Rc<ScrollHandle>,
}

impl PenScrollTarget {
    #[must_use]
    pub fn handle(&self) -> &ScrollHandle {
        &self.handle
    }

    pub fn vertical(&self, child: impl IntoElement) -> AnyElement {
        super::touch_regions::pen_scroll(child, self, PenScrollAxis::Vertical)
    }

    pub(super) fn register(&self, axis: PenScrollAxis, bounds: Bounds<Pixels>) {
        if axis.component(self.handle.max_offset()) > px(0.)
            && let Some(owner) = self.owner.upgrade()
        {
            owner.borrow_mut().regions.push(Region {
                bounds,
                role: PenRegion::Port(self.handle.clone(), axis),
            });
        }
    }
}

#[must_use]
pub enum PenScrollResult {
    Pass,
    Consumed,
    Scrolled,
    Tap,
}

impl PenScroll {
    #[must_use]
    pub fn target(&self) -> PenScrollTarget {
        self.track(ScrollHandle::new())
    }

    pub(crate) fn track(&self, handle: ScrollHandle) -> PenScrollTarget {
        PenScrollTarget {
            owner: Rc::downgrade(&self.0),
            handle: Rc::new(handle),
        }
    }

    pub(super) fn begin_frame(&self) {
        self.0.borrow_mut().regions.clear();
    }

    pub(super) fn invalidate_contact(&self) {
        if let Some(contact) = &mut self.0.borrow_mut().active {
            contact.cancelled = true;
        }
    }

    pub(super) fn block_stock_popup<T: 'static>(&self, cx: &Context<T>) {
        // Toolkit menus own their own input and do not expose a scroll handle.
        // They occlude the editor even when deferred outside a panel's clip.
        self.0.borrow_mut().stock_popups += 1;
        self.invalidate_contact();
        let router = self.clone();
        cx.on_release(move |_, _| router.0.borrow_mut().stock_popups -= 1)
            .detach();
    }

    pub(super) fn block(&self, bounds: Bounds<Pixels>, overlay: bool) {
        self.0.borrow_mut().regions.push(Region {
            bounds,
            role: if overlay {
                PenRegion::Overlay
            } else {
                PenRegion::Control
            },
        });
    }

    #[must_use]
    pub fn begin(&self, id: u32, at: Point<Pixels>) -> bool {
        let mut state = self.0.borrow_mut();
        if state.active.is_some() || state.stock_popups != 0 {
            return false;
        }
        let Some(PenRegion::Port(target, axis)) = state.region_at(at) else {
            return false;
        };
        state.active = Some(Contact {
            id,
            target: target.clone(),
            axis: *axis,
            motion: Motion::new(at),
            initial_offset: target.offset(),
            cancelled: false,
        });
        true
    }

    pub fn update(&self, id: u32, at: Point<Pixels>) -> PenScrollResult {
        let mut state = self.0.borrow_mut();
        let State {
            regions, active, ..
        } = &mut *state;
        let Some(contact) = active.as_mut().filter(|contact| contact.id == id) else {
            return PenScrollResult::Pass;
        };
        if !contact.cancelled {
            contact.cancelled = !contact.is_live(regions);
            if !contact.cancelled {
                let delta = contact.motion.update(at, contact.axis);
                if delta != px(0.) && contact.axis.scroll(&contact.target, delta) {
                    return PenScrollResult::Scrolled;
                }
            }
        }
        PenScrollResult::Consumed
    }

    pub fn end(&self, id: u32, at: Point<Pixels>) -> PenScrollResult {
        match self.update(id, at) {
            PenScrollResult::Pass => PenScrollResult::Pass,
            result => {
                let mut state = self.0.borrow_mut();
                let contact = state.active.take().expect("updated an owned contact");
                if !contact.cancelled
                    && contact.motion.tap
                    && contact.target.offset() == contact.initial_offset
                    && state
                        .region_at(at)
                        .is_some_and(|role| contact.is_port(role))
                {
                    PenScrollResult::Tap
                } else {
                    result
                }
            }
        }
    }

    #[must_use]
    pub fn cancel(&self, id: u32) -> bool {
        let mut state = self.0.borrow_mut();
        if state
            .active
            .as_ref()
            .is_some_and(|contact| contact.id == id)
        {
            state.active = None;
            true
        } else {
            false
        }
    }
}

impl State {
    fn region_at(&self, position: Point<Pixels>) -> Option<&PenRegion> {
        self.regions
            .iter()
            .rev()
            .find(|region| region.bounds.contains(&position))
            .map(|region| &region.role)
    }
}

impl Contact {
    fn is_port(&self, role: &PenRegion) -> bool {
        matches!(role, PenRegion::Port(target, axis)
            if *axis == self.axis && Rc::ptr_eq(target, &self.target))
    }

    fn is_live(&self, regions: &[Region]) -> bool {
        regions
            .iter()
            .rev()
            .filter(|region| region.bounds.contains(&self.motion.origin))
            .find(|region| self.is_port(&region.role) || matches!(region.role, PenRegion::Overlay))
            .is_some_and(|region| self.is_port(&region.role))
    }
}

pub(super) fn clipped(bounds: Bounds<Pixels>, window: &Window) -> Bounds<Pixels> {
    bounds
        .intersect(&window.content_mask().bounds)
        .intersect(&window.fully_visible_bounds())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};

    #[test]
    fn pen_motion_cannot_emit_a_tap_after_cross_axis_travel_or_reversal() {
        for (axis, along, across) in [
            (
                PenScrollAxis::Horizontal,
                point(px(9.), px(0.)),
                point(px(0.), px(12.)),
            ),
            (
                PenScrollAxis::Vertical,
                point(px(0.), px(9.)),
                point(px(12.), px(0.)),
            ),
        ] {
            let origin = Point::default();
            let mut motion = Motion::new(origin);
            assert_eq!(motion.update(along / 3., axis), px(0.));
            assert!(motion.tap);
            assert_eq!(motion.update(across, axis), px(0.));
            assert_eq!(motion.update(along, axis), px(9.));
            assert_eq!(motion.update(origin, axis), px(-9.));
            assert!(!motion.tap);
        }
    }

    #[test]
    fn lost_contact_and_overlay_cannot_replay_a_tap_into_editor_commands() {
        let pen = PenScroll::default();
        let target = pen.target();
        let bounds = Bounds::new(Point::default(), size(px(50.), px(50.)));
        let contact = bounds.center();
        let add_port = || {
            pen.0.borrow_mut().regions.push(Region {
                bounds,
                role: PenRegion::Port(target.handle.clone(), PenScrollAxis::Vertical),
            });
        };
        add_port();
        assert!(pen.begin(1, contact));
        assert!(pen.cancel(1));
        assert!(matches!(pen.end(1, contact), PenScrollResult::Pass));
        assert!(pen.begin(2, contact));
        pen.block(bounds, true);
        assert!(matches!(pen.update(2, contact), PenScrollResult::Consumed));
        pen.begin_frame();
        add_port();
        assert!(matches!(pen.end(2, contact), PenScrollResult::Consumed));
        assert!(pen.begin(3, contact));
        assert!(matches!(pen.end(3, contact), PenScrollResult::Tap));
    }
}
