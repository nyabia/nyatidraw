use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
};

use windows::Win32::{
    Foundation::{HWND, LRESULT, POINT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Input::Pointer::{GetPointerInfo, POINTER_FLAG_PRIMARY, POINTER_INFO},
        WindowsAndMessaging::{
            GetMessageExtraInfo, PA_NOACTIVATE, PT_TOUCH, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
            WM_MOUSEWHEEL, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSEMOVE,
            WM_NCPOINTERDOWN, WM_NCPOINTERUP, WM_NCPOINTERUPDATE, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP,
            WM_POINTERACTIVATE, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERUP,
            WM_POINTERUPDATE, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP,
        },
    },
};

use super::pointer_id;

#[derive(Clone, Copy)]
pub(super) enum TouchTarget {
    Canvas,
    Editor(HWND),
}

#[derive(Default)]
pub(super) struct PalmRejection {
    pub(super) pen_near: Cell<bool>,
    protected_panel_bounds: RefCell<Vec<[i32; 4]>>,
    rejected: RefCell<HashSet<u32>>,
    rejected_primary: Cell<bool>,
}

impl PalmRejection {
    pub(super) fn set_protected_panel_bounds(&self, bounds: Vec<[i32; 4]>) {
        self.protected_panel_bounds.replace(bounds);
    }

    fn protected_panel_at(&self, point: POINT) -> bool {
        self.protected_panel_bounds
            .borrow()
            .iter()
            .any(|&[left, top, right, bottom]| {
                (left..right).contains(&point.x) && (top..bottom).contains(&point.y)
            })
    }

    fn record_touch_start(&self, pointer: u32, primary: bool, reject: bool) {
        if primary {
            // Only the primary touch promotes to mouse. Keep its decision past
            // POINTERUP in case the compatibility click arrives afterward.
            self.rejected_primary.set(reject);
        }
        if reject {
            self.rejected.borrow_mut().insert(pointer);
        } else {
            self.rejected.borrow_mut().remove(&pointer);
        }
    }

    fn rejects_promoted_mouse(&self, extra_info: usize) -> bool {
        // The low-byte touch bit distinguishes the promotion from mouse and pen.
        extra_info & 0xffff_ff80 == 0xff51_5780 && self.rejected_primary.get()
    }

    pub(super) fn filter(
        &self,
        target: TouchTarget,
        message: u32,
        wparam: WPARAM,
    ) -> Option<LRESULT> {
        match message {
            WM_POINTERDOWN | WM_NCPOINTERDOWN | WM_POINTERACTIVATE => {
                let pointer = pointer_id(wparam);
                let mut info = POINTER_INFO::default();
                // SAFETY: this pointer message supplies a live ID and `info` is writable.
                if unsafe { GetPointerInfo(pointer, &raw mut info) }.is_err()
                    || info.pointerType != PT_TOUCH
                {
                    return None;
                }
                let reject = self.pen_near.get()
                    && match target {
                        TouchTarget::Canvas => true,
                        TouchTarget::Editor(hwnd) => {
                            let mut client = info.ptPixelLocation;
                            // Both the event and GPUI panel bounds use physical pixels.
                            // SAFETY: hwnd is the dispatch target; client is writable.
                            unsafe { ScreenToClient(hwnd, &raw mut client) }.as_bool()
                                && self.protected_panel_at(client)
                        }
                    };
                if message == WM_POINTERACTIVATE {
                    return reject.then(|| {
                        LRESULT(
                            isize::try_from(PA_NOACTIVATE).expect("PA_NOACTIVATE fits in isize"),
                        )
                    });
                }
                self.record_touch_start(
                    pointer,
                    info.pointerFlags.contains(POINTER_FLAG_PRIMARY),
                    reject,
                );
                // Returning without DefWindowProc prevents compatibility mouse promotion.
                reject.then_some(LRESULT(0))
            }
            WM_POINTERUPDATE | WM_NCPOINTERUPDATE => self
                .rejected
                .borrow()
                .contains(&pointer_id(wparam))
                .then_some(LRESULT(0)),
            WM_POINTERUP | WM_NCPOINTERUP | WM_POINTERCAPTURECHANGED => self
                .rejected
                .borrow_mut()
                .remove(&pointer_id(wparam))
                .then_some(LRESULT(0)),
            WM_MOUSEMOVE | WM_NCMOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK
            | WM_NCLBUTTONDOWN | WM_NCLBUTTONUP | WM_NCLBUTTONDBLCLK | WM_RBUTTONDOWN
            | WM_RBUTTONUP | WM_RBUTTONDBLCLK | WM_NCRBUTTONDOWN | WM_NCRBUTTONUP
            | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                // SAFETY: reads only the metadata for this thread's current message.
                let extra_info = unsafe { GetMessageExtraInfo() }.0.cast_unsigned();
                self.rejects_promoted_mouse(extra_info)
                    .then_some(LRESULT(0))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_panel_hits_follow_current_parent_client_bounds() {
        let palm = PalmRejection::default();
        palm.protected_panel_bounds
            .replace(vec![[20, 40, 80, 100], [240, 80, 380, 126]]);
        for (x, y, blocked) in [
            (20, 40, true),
            (79, 99, true),
            (80, 99, false),
            (79, 100, false),
            (239, 80, false),
            (240, 80, true),
            (300, 60, false),
        ] {
            assert_eq!(palm.protected_panel_at(POINT { x, y }), blocked);
        }
        palm.protected_panel_bounds.replace(Vec::new());
        assert!(!palm.protected_panel_at(POINT { x: 20, y: 40 }));
    }

    #[test]
    fn rejected_palm_cannot_reappear_as_a_click_but_next_tool_touch_can_click() {
        let palm = PalmRejection::default();
        let target = TouchTarget::Canvas;
        let primary = WPARAM(1);
        palm.pen_near.set(true);
        palm.record_touch_start(1, true, true);
        palm.pen_near.set(false);
        assert!(palm.filter(target, WM_POINTERUPDATE, primary).is_some());
        assert!(palm.filter(target, WM_POINTERUP, primary).is_some());
        assert!(palm.rejects_promoted_mouse(0xff51_5780));
        assert!(!palm.rejects_promoted_mouse(0xff51_5700));
        assert!(!palm.rejects_promoted_mouse(0));

        palm.pen_near.set(true);
        palm.record_touch_start(2, true, false);
        palm.record_touch_start(3, false, true);
        assert!(palm.filter(target, WM_POINTERUPDATE, WPARAM(3)).is_some());
        assert!(palm.filter(target, WM_POINTERUPDATE, WPARAM(2)).is_none());
        assert!(!palm.rejects_promoted_mouse(0xff51_5780));
    }
}
