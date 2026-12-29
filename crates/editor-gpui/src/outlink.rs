use super::*;
use gpui_kit::{
    assets::IconName,
    component::{
        Disableable, Sizable,
        input::{Input, InputEvent},
    },
};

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
        .disabled(
            self.projection.edit.busy
                || self.projection.edit.color_adjustment.is_some()
                || self.projection.animation.playing,
        )
        .on_click(cx.listener(|view, _, window, cx| {
            view.menu = None;
            view.settings = None;
            view.page = None;
            view.panels.brush_property_open = None;
            view.panels.color_popup = None;
            view.panels.palette_menu = None;
            view.panels.palette_more_open = false;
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
            .when(!self.compact_workspace, |b| b.w(px(30.)))
            .when(self.compact_workspace, |b| {
                b.child(div().text_size(px(11.)).child(label))
            })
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

    fn clear_outlink_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(image) = self.outlink_port.take().and_then(|field| field.qr) {
            cx.drop_image(image, Some(window));
        }
    }

    pub(super) fn outlink_screen(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let mut screen = dialog::surface("outlink-screen", "Outlink")
            .size_full()
            .rounded_none()
            .text_color(rgb(theme::FOREGROUND))
            .text_sm()
            .items_center()
            .gap_3()
            .p_4();
        if self.host.browser_save_status() == Some(BrowserSaveStatus::Disconnected) {
            return Some(
                div().size_full().child(
                    screen
                        .justify_center()
                        .child(div().text_xl().child("Outlink 연결이 종료되었습니다."))
                        .child("이 페이지를 닫아주세요."),
                ),
            );
        }
        let Some(state) = self.host.outlink_view() else {
            self.clear_outlink_port(window, cx);
            return None;
        };
        let viewport = window.viewport_size();
        let narrow = viewport.width < px(740.);
        let content_width = (viewport.width - px(42.)).min(px(828.)).max(px(180.));
        let connected = state.connected;
        let close = controls::labeled(
            dialog::button("end-outlink", true),
            IconName::X,
            if connected { "연결 종료" } else { "취소" },
        )
        .on_click(cx.listener(|view, _, _, cx| {
            view.notice = view.host.finish_outlink().err();
            cx.notify();
        }));
        screen = screen.child(
            div()
                .w(content_width)
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(rgb(theme::PANEL))
                .pb_2()
                .child(div().text_xl().child(if connected {
                    "Outlink 편집 중"
                } else {
                    "Outlink 연결"
                }))
                .child(close),
        );

        let mut body = div()
            .id("outlink-body")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .gap_3();
        if state.port == 0 {
            body = body.child("연결 준비 중…");
        } else if connected {
            self.clear_outlink_port(window, cx);
            body = body.child(format!("원격 저장 버전 {}", state.revision));
            if let Some(image) = state.image {
                body = body.child(
                    div()
                        .w_full()
                        .flex_1()
                        .min_h(px(90.))
                        .bg(rgb(theme::WORKSPACE))
                        .child(
                            img(ImageSource::Image(image))
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        ),
                );
            }
        } else {
            if self
                .outlink_port
                .as_ref()
                .is_none_or(|p| p.active != state.port || p.url != state.url)
            {
                self.clear_outlink_port(window, cx);
                self.outlink_port = Some(PortField::new(&state, window, cx));
            }
            let port = self.outlink_port.as_ref()?;
            let mut controls = div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap_2()
                .when(narrow, |pane| pane.w_full())
                .when(!narrow, |pane| pane.flex_1())
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child("TCP 포트")
                        .child(
                            div()
                                .w(px(96.))
                                .child(Input::new(&port.input).small().aria_label("Outlink 포트")),
                        )
                        .child(
                            controls::labeled(
                                dialog::button("change-outlink-port", true),
                                IconName::Check,
                                "적용",
                            )
                            .on_click(cx.listener(
                                |view, _, window, cx| view.apply_outlink_port(window, cx),
                            )),
                        ),
                );
            if let Some(message) = &port.error {
                controls = controls.child(warning(message));
            }
            if !state.url.is_empty() {
                let mut actions = div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(copy_text(
                        "copy-outlink-url",
                        "주소 복사",
                        state.url.clone(),
                        cx,
                    ));
                if let Some(image) = state.image.clone() {
                    actions = actions.child(
                        controls::labeled(
                            dialog::button("copy-outlink-qr", true),
                            IconName::QrCode,
                            "QR 이미지 복사",
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_image(&image))
                        })),
                    );
                }
                controls = controls
                    .child(div().text_lg().child(state.origin.clone()))
                    .child(
                        div()
                            .text_xs()
                            .whitespace_normal()
                            .child(wrap_url(&state.url)),
                    )
                    .child(actions);
            }
            let qr_size = (content_width - px(8.)).min(px(268.));
            let mut pairing = div()
                .w(content_width)
                .flex_none()
                .flex()
                .gap_4()
                .when(narrow, |row| row.flex_col().items_center())
                .when(!narrow, |row| row.items_center());
            if let Some(image) = &port.qr {
                pairing = pairing.child(
                    img(image.clone())
                        .size(qr_size)
                        .flex_none()
                        .object_fit(ObjectFit::Contain),
                );
            }
            body = body.child(div().w(content_width).flex_none().whitespace_normal()
                .child("같은 네트워크에서 QR을 스캔하거나 전체 주소를 여세요. 주소에는 연결 키가 들어 있습니다."))
                .child(pairing.child(controls));
            if let Some(message) = state.warning.as_ref() {
                body = body.child(div().w(content_width).flex_none().child(warning(message)));
            }
            if !state.certificate_path.is_empty() {
                body = body.child(certificate_help(
                    content_width,
                    state.certificate_path,
                    &state.fingerprint,
                    cx,
                ));
            }
        }
        if connected && let Some(message) = &state.warning {
            body = body.child(warning(message));
        }
        Some(div().size_full().child(screen.child(body)))
    }

    fn apply_outlink_port(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.outlink_port.as_mut() else {
            return;
        };
        let value = field.input.read(cx).value();
        field.error = match value.trim().parse::<std::num::NonZeroU16>() {
            Ok(port) => self.host.change_outlink_port(port.get()).err(),
            Err(_) => Some("1에서 65535 사이의 포트를 입력하세요.".into()),
        };
        window.focus(&self.focus, cx);
        cx.notify();
    }
}

pub(super) struct PortField {
    active: u16,
    url: String,
    qr: Option<std::sync::Arc<RenderImage>>,
    input: Entity<InputState>,
    _events: Subscription,
    error: Option<String>,
}

impl PortField {
    fn new(state: &OutlinkView, window: &mut Window, cx: &mut Context<EditorView>) -> Self {
        let active = state.port;
        let qr = state
            .image
            .as_ref()
            .and_then(|image| image.to_image_data(cx.svg_renderer()).ok());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(active.to_string()));
        let events = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.apply_outlink_port(window, cx);
            }
        });
        Self {
            active,
            url: state.url.clone(),
            error: (state.image.is_some() && qr.is_none())
                .then(|| "QR을 표시할 수 없습니다. 아래 주소를 복사하세요.".to_owned()),
            qr,
            input,
            _events: events,
        }
    }
}

fn copy_text(
    id: &'static str,
    label: &'static str,
    value: String,
    cx: &Context<EditorView>,
) -> Button {
    controls::labeled(dialog::button(id, true), IconName::Copy, label).on_click(cx.listener(
        move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(value.clone())),
    ))
}

fn warning(message: &str) -> Div {
    div()
        .flex_none()
        .whitespace_normal()
        .p_2()
        .bg(rgb(theme::NOTICE_SURFACE))
        .child(message.to_owned())
}

fn wrap_url(value: &str) -> String {
    let mut wrapped = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index > 0 && index % 24 == 0 {
            wrapped.push('\u{200b}');
        }
        wrapped.push(ch);
    }
    wrapped
}

fn certificate_help(
    width: Pixels,
    path: String,
    fingerprint: &str,
    cx: &Context<EditorView>,
) -> Div {
    let groups = fingerprint
        .as_bytes()
        .chunks(8)
        .filter_map(|group| std::str::from_utf8(group).ok())
        .collect::<Vec<_>>()
        .join(" ");
    div().w(width).flex_none().flex().flex_col().gap_2().pt_3()
        .border_t_1().border_color(rgb(theme::PANEL)).whitespace_normal()
        .child(div().text_base().child("처음 연결할 때 · 자체 서명 인증서"))
        .child("이 PC의 NyatiDraw.cer만 기기로 보내고 지문을 확인한 뒤 설치하세요. server.key는 공유하지 마세요.")
        .child(div().flex().items_center().gap_2()
            .child(div().flex_1().min_w_0().text_xs().truncate().child(path.clone()))
            .child(copy_text("copy-outlink-certificate", "인증서 경로 복사", path, cx)))
        .child(div().text_xs().child(format!("SHA-256   {groups}")))
        .child("iPad에서는 프로파일 설치 후 설정 › 일반 › 정보 › 인증서 신뢰 설정에서 이 인증서의 전체 신뢰를 켜세요.")
        .child("방화벽을 사용하면 같은 네트워크의 기기에서 위 TCP 포트로 들어오는 연결을 허용하세요.")
}
