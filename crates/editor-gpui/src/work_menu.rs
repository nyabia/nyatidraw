use super::*;
use gpui_kit::component::{Disableable, FocusTrapElement};

pub(super) struct WorkMenu {
    focus: FocusHandle,
    recent: Vec<String>,
    show_recent: bool,
}

fn menu_row(label: &'static str, enabled: bool) -> Button {
    controls::compact_ghost_button(label)
        .disabled(!enabled)
        .accessibility_label(label)
        .w_full()
        .h(px(26.))
        .child(div().w_full().px_1().child(label))
}

impl EditorView {
    pub(super) fn open_work_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.menu = Some(WorkMenu {
            focus,
            recent: self.host.recent_projects(),
            show_recent: false,
        });
        cx.notify();
    }

    pub(super) fn close_work_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn work_menu(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let size = window.viewport_size();
        let width = px(294.).min(size.width - px(8.));
        let section = |s: &'static str| {
            div()
                .pt_1()
                .px_2()
                .text_xs()
                .text_color(rgb(theme::DRAG_GRIP))
                .child(s)
        };
        let mut body = div()
            .id("work-menu")
            .role(Role::Dialog)
            .aria_label("작업 메뉴")
            .absolute()
            .left(px(4.))
            .top(px(34.))
            .w(width)
            .max_h((size.height - px(38.)).max(px(1.)))
            .bg(rgb(theme::DIALOG_SURFACE))
            .border_1()
            .border_color(rgb(theme::DIALOG_BUTTON_BORDER))
            .rounded_md()
            .p_1()
            .occlude()
            .overflow_y_scroll()
            .child(section("파일"));
        let commands = || div().flex().flex_col();
        let files = commands().children(
            [
                ("새 그림", FileAction::New(self.host.new_canvas_spec())),
                ("열기", FileAction::Open),
                ("저장", FileAction::Save),
                ("다른 이름으로 저장", FileAction::SaveAs),
                ("레이어로 가져오기", FileAction::ImportLayer),
            ]
            .map(|(label, action)| self.menu_file(label, action, cx)),
        );
        body = body.child(files);
        if !menu.recent.is_empty() {
            body = body.child(
                menu_row(
                    if menu.show_recent {
                        "최근 그림 접기"
                    } else {
                        "최근 그림"
                    },
                    true,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(menu) = &mut view.menu {
                        menu.show_recent = !menu.show_recent;
                    }
                    cx.notify();
                })),
            );
            if menu.show_recent {
                for (index, path) in menu.recent.iter().enumerate() {
                    let file = std::path::Path::new(path);
                    let name = file
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(path)
                        .to_owned();
                    let folder = file
                        .parent()
                        .map(|dir| dir.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    body = body.child(
                        controls::compact_ghost_button(("recent-project", index))
                            .w_full()
                            .h(px(40.))
                            .accessibility_label(path.clone())
                            .tooltip(path.clone())
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .child(div().w_full().truncate().child(name))
                                    .child(div().w_full().truncate().text_xs().child(folder)),
                            )
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if let Some(path) = v
                                    .menu
                                    .take()
                                    .and_then(|menu| menu.recent.into_iter().nth(index))
                                {
                                    w.focus(&v.focus, cx);
                                    v.notice = v.host.open_recent(&path).err();
                                    cx.notify();
                                }
                            })),
                    );
                }
            }
        }
        let editable = !self.projection.edit.busy
            && !self.projection.animation.playing
            && self.projection.edit.transform.is_none()
            && self.projection.edit.color_adjustment.is_none();
        let image = !matches!(
            self.projection.raster_target,
            Some(RasterEditTarget::Mask { .. })
        );
        let selected = editable
            && image
            && self.projection.edit.has_selection
            && self.projection.edit.selected_pixels > 0;
        let clip = commands().children(
            [
                ("선택 복사", EditCommand::CopySelection, selected),
                ("선택 오리기", EditCommand::CutSelection, selected),
                ("붙여넣기", EditCommand::PasteSelection, editable && image),
            ]
            .map(|(label, cmd, enabled)| {
                self.menu_command(label, EditorCommand::Edit(cmd), enabled, cx)
            }),
        );
        let output = commands()
            .child(self.menu_file("PNG 복사", FileAction::CopyPng, cx))
            .child(self.menu_file("PNG 내보내기", FileAction::ExportPng, cx))
            .child(
                menu_row("PNG 크기 지정", true).on_click(cx.listener(|v, _, w, cx| {
                    v.close_work_menu(w, cx);
                    v.open_export_page(w, cx);
                })),
            )
            .child(self.menu_file("스프라이트 시트", FileAction::ExportSpriteSheet, cx));
        let setup = commands()
            .child(menu_row("설정", true).on_click(cx.listener(|v, _, w, cx| {
                v.close_work_menu(w, cx);
                v.settings = Some(preferences::BackgroundPicker::new(
                    v.host.appearance().solid_rgb,
                    w,
                    cx,
                ));
            })))
            .child(
                menu_row("애니메이션", true).on_click(cx.listener(|v, _, w, cx| {
                    v.close_work_menu(w, cx);
                    v.timeline = true;
                    if v.projection.animation.frames.is_empty() {
                        v.send(EditorCommand::Animation(AnimationCommand::Enable), cx);
                    }
                })),
            )
            .child(self.menu_command(
                "도킹 초기화",
                EditorCommand::Dock(DockCommand::ResetToSafeDefault),
                true,
                cx,
            ));
        body = body
            .child(section("내보내기"))
            .child(output)
            .child(section("편집"))
            .child(clip)
            .child(section("작업공간"))
            .child(setup)
            .child(
                menu_row("닫기", true)
                    .on_click(cx.listener(|v, _, w, cx| v.close_work_menu(w, cx))),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .child(
                    div()
                        .id("dismiss-work-menu")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_click(cx.listener(|v, _, w, cx| v.close_work_menu(w, cx))),
                )
                .child(self.measure_menu_surface(body.focus_trap("work-menu-focus", &menu.focus)))
                .into_any_element(),
        )
    }

    fn menu_file(&self, label: &'static str, action: FileAction, cx: &Context<Self>) -> Button {
        let enabled = self.host.can_file(action);
        menu_row(label, enabled).when(enabled, |b| {
            b.on_click(cx.listener(move |v, _, w, cx| {
                v.close_work_menu(w, cx);
                v.file_button_action(action, w, cx);
            }))
        })
    }

    fn menu_command(
        &self,
        label: &'static str,
        command: EditorCommand,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Button {
        let enabled = enabled && self.host.supports_command(&command);
        let revision = self.projection.revision;
        menu_row(label, enabled).when(enabled, |b| {
            b.on_click(cx.listener(move |v, _, w, cx| {
                v.close_work_menu(w, cx);
                v.send_at(revision, command.clone(), cx);
            }))
        })
    }
}
