use std::cell::Cell;

use gpui_kit::{Pixels, Point, point, px};
use nyatidraw_editor_gpui::{PenScroll, PenScrollResult};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        HiDpi::GetDpiForWindow,
        Input::{
            KeyboardAndMouse::GetCapture,
            Pointer::{
                GetPointerInfo, GetPointerPenInfo, POINTER_FLAG_CANCELED, POINTER_FLAG_INCONTACT,
                POINTER_FLAG_PRIMARY, POINTER_INFO, POINTER_PEN_INFO,
            },
        },
        WindowsAndMessaging::{
            GetMessageExtraInfo, PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED, PT_PEN,
            WM_ACTIVATEAPP, WM_CANCELMODE, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WM_MOUSEMOVE, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERUP,
            WM_POINTERUPDATE, WM_RBUTTONDOWN, WM_RBUTTONUP,
        },
    },
};

use super::pointer_id;

#[derive(Default)]
pub(super) struct WindowPenScroll {
    pub(super) router: PenScroll,
    down: Cell<Option<(u32, POINT)>>,
    suppress_promotion: Cell<bool>,
}

pub(super) enum Handled {
    Consumed,
    Redraw,
    Tap(LPARAM, LPARAM),
}

impl WindowPenScroll {
    pub(super) fn filter(&self, hwnd: HWND, message: u32, wparam: WPARAM) -> Option<Handled> {
        match message {
            WM_KILLFOCUS | WM_CANCELMODE | WM_ACTIVATEAPP
                if message != WM_ACTIVATEAPP || wparam.0 == 0 =>
            {
                self.cancel();
                return None;
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONUP
            | WM_MOUSEMOVE => {
                let contact_move =
                    message != WM_MOUSEMOVE || self.down.get().is_some() || wparam.0 & 1 != 0;
                if !self.suppress_promotion.get() || !contact_move {
                    return None;
                }
                // Pen promotion is marked with MI_WP_SIGNATURE, without the touch bit.
                let extra = unsafe { GetMessageExtraInfo() }.0.cast_unsigned();
                return (extra & 0xffff_ff80 == 0xff51_5700).then_some(Handled::Consumed);
            }
            WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED => {}
            _ => return None,
        }
        let id = pointer_id(wparam);
        if message == WM_POINTERDOWN {
            let mut pen = POINTER_PEN_INFO::default();
            // SAFETY: a live pointer-down ID and writable native metadata.
            if unsafe { GetPointerPenInfo(id, &raw mut pen) }.is_err()
                || pen.pointerInfo.pointerType != PT_PEN
                || !pen.pointerInfo.pointerFlags.contains(POINTER_FLAG_PRIMARY)
            {
                return None;
            }
            if self.down.get().is_some() {
                return None;
            }
            self.suppress_promotion.set(false);
            let info = pen.pointerInfo;
            if info.hwndTarget != hwnd
                || info.pointerFlags.contains(POINTER_FLAG_CANCELED)
                || !info.pointerFlags.contains(POINTER_FLAG_INCONTACT)
                || pen.penFlags & (PEN_FLAG_BARREL | PEN_FLAG_INVERTED | PEN_FLAG_ERASER) != 0
                || !unsafe { GetCapture() }.is_invalid()
            {
                return None;
            }
            let (client, logical) = client_position(hwnd, info)?;
            if self.router.begin(id, logical) {
                self.down.set(Some((id, client)));
                self.suppress_promotion.set(true);
                return Some(Handled::Consumed);
            }
            return None;
        }

        let (owner, start) = self.down.get()?;
        if owner != id {
            return None;
        }
        if message == WM_POINTERCAPTURECHANGED {
            self.cancel();
            return Some(Handled::Consumed);
        }
        let mut info = POINTER_INFO::default();
        // SAFETY: only our captured pointer reaches here, with writable metadata.
        let position = (unsafe { GetPointerInfo(id, &raw mut info) }.is_ok()
            && !info.pointerFlags.contains(POINTER_FLAG_CANCELED)
            && (message == WM_POINTERUP || info.pointerFlags.contains(POINTER_FLAG_INCONTACT)))
        .then(|| client_position(hwnd, info))
        .flatten();
        let Some((client, logical)) = position else {
            self.cancel();
            return Some(Handled::Consumed);
        };
        let result = if message == WM_POINTERUP {
            self.down.set(None);
            self.router.end(id, logical)
        } else {
            self.router.update(id, logical)
        };
        Some(match result {
            PenScrollResult::Scrolled => Handled::Redraw,
            PenScrollResult::Tap => Handled::Tap(mouse_position(start), mouse_position(client)),
            PenScrollResult::Pass | PenScrollResult::Consumed => Handled::Consumed,
        })
    }

    fn cancel(&self) {
        if let Some((id, _)) = self.down.take() {
            let _ = self.router.cancel(id);
        }
    }
}

#[allow(clippy::cast_precision_loss)]
fn client_position(hwnd: HWND, info: POINTER_INFO) -> Option<(POINT, Point<Pixels>)> {
    let mut client = info.ptPixelLocation;
    // SAFETY: this is the current native dispatch target and client storage is writable.
    if !unsafe { ScreenToClient(hwnd, &raw mut client) }.as_bool() {
        return None;
    }
    let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.;
    Some((
        client,
        point(px(client.x as f32 / scale), px(client.y as f32 / scale)),
    ))
}

fn mouse_position(point: POINT) -> LPARAM {
    // Win32 mouse messages use signed 16-bit client coordinates.
    let word = |value: i32| value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) & 0xffff;
    LPARAM((word(point.x) | (word(point.y) << 16)) as isize)
}
