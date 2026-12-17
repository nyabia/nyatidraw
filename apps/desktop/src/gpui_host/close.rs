use gpui_kit::{
    AnyElement, App, FocusHandle, Role, Window,
    component::{ActiveTheme, FocusTrapElement, button::Button},
    div,
    prelude::*,
    px,
};

use super::{CloseStatus, DesktopHost};

pub(super) struct CloseScreen {
    dialog: FocusHandle,
    recover: FocusHandle,
    previous: Option<FocusHandle>,
    failed: bool,
    scroll: nyatidraw_editor_gpui::PenScrollTarget,
}

impl CloseScreen {
    fn title(status: &CloseStatus) -> &'static str {
        match status {
            CloseStatus::SavingProject => "프로젝트 저장 중…",
            CloseStatus::Exporting => "PNG 내보내는 중…",
            CloseStatus::Ready => "종료 중…",
            CloseStatus::Failed { .. } => "저장 결과를 확인해주세요",
            CloseStatus::Open => unreachable!(),
        }
    }

    fn open(
        window: &mut Window,
        cx: &mut App,
        scroll: nyatidraw_editor_gpui::PenScrollTarget,
    ) -> Self {
        let previous = window.focused(cx);
        let dialog = cx.focus_handle();
        window.focus(&dialog, cx);
        window.defer(cx, |_, _| {
            println!("desktop-shell event=close-dialog-mounted");
        });
        Self {
            dialog,
            recover: cx.focus_handle(),
            previous,
            failed: false,
            scroll,
        }
    }
}

impl DesktopHost {
    pub(super) fn render_close_screen(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let status = self.ink.close_status();
        let mut screen = self.close.borrow_mut();
        if status == CloseStatus::Open {
            if let Some(focus) = screen.take().and_then(|s| s.previous) {
                window.focus(&focus, cx);
            }
            return None;
        }
        #[cfg(windows)]
        self.backdrop.borrow_mut().clear(window, cx);
        let focus = screen.get_or_insert_with(|| {
            CloseScreen::open(window, cx, self.canvas.pen_scroll().target())
        });
        let title = CloseScreen::title(&status);
        let viewport = window.viewport_size();
        let mut card = div()
            .id("close-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_md()
            .w(px(460.).min(viewport.width * 0.94))
            .max_h(viewport.height * 0.95)
            .overflow_y_scroll()
            .track_scroll(focus.scroll.handle())
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_key_down(|event, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                }
            })
            .child(div().id("close-status").role(Role::Status).child(title));
        if let CloseStatus::Failed {
            project_saved,
            project_path,
        } = status
        {
            if !focus.failed {
                focus.failed = true;
                window.focus(&focus.recover, cx);
            }
            let reopen = self.canvas.clone();
            let exit = self.canvas.clone();
            card = card.child(
                div()
                    .id("close-error")
                    .role(Role::Alert)
                    .child(if project_saved {
                        "프로젝트는 저장됐지만 PNG 내보내기에 실패했습니다."
                    } else {
                        "일부 변경이 저장되지 않았을 수 있습니다."
                    }),
            );
            if let nyatidraw_api::WorkspaceProjection::Error { summary } =
                self.ink.protocol_snapshot().0.workspace
            {
                card = card.child(summary);
            }
            if !project_path.is_empty() {
                card = card.child(format!("프로젝트: {project_path}"));
            }
            card = card.children(self.ink.activation_notice_snapshot()).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("reopen")
                            .label("프로젝트 다시 열기")
                            .track_focus(&focus.recover)
                            .on_click(move |_, _, _| reopen.reopen_after_close_failure()),
                    )
                    .child(
                        Button::new("confirm-close")
                            .label("오류를 확인하고 종료")
                            .on_click(move |_, _, _| exit.confirm_failed_close()),
                    ),
            );
        } else {
            card = card.child("저장이 끝나면 자동으로 종료됩니다.");
        }
        Some(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(cx.theme().muted)
                .child(
                    focus
                        .scroll
                        .vertical(card.focus_trap("close-trap", &focus.dialog)),
                )
                .into_any_element(),
        )
    }
}
