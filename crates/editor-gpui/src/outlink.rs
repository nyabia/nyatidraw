use super::*;
use gpui_kit::{assets::IconName, component::Disableable};

impl EditorView {
    pub(super) fn outlink_locked(&self) -> bool {
        self.host.outlink_view().is_some()
            || self.host.browser_save_status() == Some(BrowserSaveStatus::Disconnected)
    }

    pub(super) fn start_outlink_button(&self, cx: &Context<Self>) -> Button {
        controls::labeled(
            controls::compact_button("start-outlink"),
            IconName::QrCode,
            "Outlink",
        )
        .disabled(self.projection.edit.busy || self.projection.animation.playing)
        .on_click(cx.listener(|view, _, window, cx| {
            view.menu = None;
            view.settings = None;
            view.page = None;
            view.panels.brush_property_open = None;
            view.panels.color_popup = None;
            view.panels.palette_menu = None;
            view.notice = view.host.start_outlink().err();
            window.focus(&view.focus, cx);
            cx.notify();
        }))
    }

    pub(super) fn browser_save_control(&self, cx: &Context<Self>) -> Option<Div> {
        let status = self.host.browser_save_status()?;
        let (glyph, label) = match status {
            BrowserSaveStatus::Idle => (IconName::Save, "저장 전"),
            BrowserSaveStatus::Pending => (IconName::Clock, "저장 대기"),
            BrowserSaveStatus::Saving => (IconName::RefreshCw, "저장 중"),
            BrowserSaveStatus::Saved => (IconName::Check, "저장됨"),
            BrowserSaveStatus::Failed => (IconName::CircleAlert, "저장 실패"),
            BrowserSaveStatus::Disconnected => (IconName::Lock, "연결 종료"),
        };
        let control = controls::compact_ghost_button("browser-save-status")
            .accessibility_label(label)
            .tooltip(label)
            .w(px(30.))
            .p_0()
            .when(status == BrowserSaveStatus::Saving, |button| {
                button.children(controls::editor_icon(glyph).map(|icon| {
                    icon.size(px(17.)).with_animation(
                        "browser-saver-spinner",
                        Animation::new(std::time::Duration::from_millis(900)).repeat(),
                        |icon, progress| {
                            icon.with_transformation(Transformation::rotate(percentage(progress)))
                        },
                    )
                }))
            })
            .when(status != BrowserSaveStatus::Saving, |button| {
                button.children(controls::editor_icon(glyph).map(|icon| icon.size(px(17.))))
            })
            .disabled(status == BrowserSaveStatus::Disconnected)
            .on_click(cx.listener(|view, _, _, cx| view.file(FileAction::Save, cx)));
        Some(
            div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .gap_1()
                .child(control)
                .when(self.host.outlink_session(), |row| {
                    row.child(
                        controls::labeled(
                            controls::compact_button("outlink-finish"),
                            IconName::LogOut,
                            "저장 후 닫기",
                        )
                        .disabled(
                            status == BrowserSaveStatus::Disconnected || self.projection.edit.busy,
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.notice = view.host.finish_outlink().err();
                            cx.notify();
                        })),
                    )
                }),
        )
    }

    pub(super) fn outlink_screen(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let status = self.host.browser_save_status();
        let screen = dialog::surface("outlink-screen", "Outlink")
            .size_full()
            .rounded_none()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4();
        if status == Some(BrowserSaveStatus::Disconnected) {
            return Some(
                div().size_full().child(
                    screen
                        .child(div().text_xl().child("Outlink 연결이 종료되었습니다."))
                        .child("이 페이지를 닫아주세요."),
                ),
            );
        }
        let state = self.host.outlink_view()?;
        let viewport = window.viewport_size();
        let image_size = (viewport.width - px(60.))
            .min(viewport.height - px(200.))
            .max(px(60.));
        let connected = state.connected;
        let mut screen = screen
            .child(div().text_xl().child(if connected {
                "Outlink 편집 중"
            } else {
                "Outlink 연결"
            }))
            .child(if connected {
                format!("원격 저장 버전 {}", state.revision)
            } else if state.url.is_empty() {
                "연결 준비 중…".into()
            } else {
                "다른 기기에서 QR 코드 또는 연결 주소를 여세요.".into()
            });
        if let Some(image) = state.image.clone() {
            screen = screen.child(
                div()
                    .size(image_size)
                    .bg(rgb(if connected {
                        theme::WORKSPACE
                    } else {
                        0xffffff
                    }))
                    .child(
                        img(ImageSource::Image(image))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }
        if !connected && !state.url.is_empty() {
            let url = state.url.clone();
            let mut actions = div().flex().gap_2().child(
                controls::labeled(
                    dialog::button("copy-outlink-url", true),
                    IconName::Copy,
                    "주소 복사",
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                })),
            );
            if let Some(image) = state.image {
                actions = actions.child(
                    controls::labeled(
                        dialog::button("copy-outlink-qr", true),
                        IconName::Copy,
                        "QR 이미지 복사",
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_image(&image));
                    })),
                );
            }
            screen = screen
                .child(
                    div()
                        .max_w(viewport.width - px(32.))
                        .truncate()
                        .child(state.url),
                )
                .child(actions);
        }
        if let Some(warning) = state.warning.as_ref().or(self.notice.as_ref()) {
            screen = screen.child(
                div()
                    .max_w(viewport.width - px(32.))
                    .p_2()
                    .bg(rgb(theme::NOTICE_SURFACE))
                    .child(warning.clone()),
            );
        }
        Some(
            div().size_full().child(
                screen.child(
                    controls::labeled(
                        dialog::button("end-outlink", true),
                        IconName::X,
                        if connected { "연결 종료" } else { "취소" },
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.notice = view.host.finish_outlink().err();
                        cx.notify();
                    })),
                ),
            ),
        )
    }
}
