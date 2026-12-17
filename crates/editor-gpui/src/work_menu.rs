use super::*;
use gpui_kit::{
    base::actions::Confirm,
    component::{
        Disableable,
        menu::{DropdownMenu, PopupMenuItem},
    },
};
use std::path::Path;

pub(super) struct WorkMenu {
    pub(super) recent_open: bool,
    recent: Rc<[String]>,
}

fn recent_label(path: &str, recent: &[String]) -> String {
    let file = Path::new(path);
    let Some((name, folder)) = file.file_name().zip(file.parent()) else {
        return path.to_owned();
    };
    let folder_hint = folder
        .ancestors()
        .skip(1)
        .filter_map(|prefix| file.strip_prefix(prefix).ok())
        .find(|suffix| {
            !recent
                .iter()
                .any(|other| other != path && Path::new(other).ends_with(suffix))
        })
        .and_then(Path::parent)
        .unwrap_or(folder);
    format!("{} · {}", name.to_string_lossy(), folder_hint.display())
}

fn menu_button(label: &'static str, enabled: bool) -> Button {
    controls::named_button(controls::compact_button(label), label)
        .disabled(!enabled)
        .accessibility_label(label)
        .flex_shrink_0()
}

impl EditorView {
    pub(super) fn toggle_work_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = if self.menu.is_some() {
            None
        } else {
            Some(WorkMenu {
                recent_open: false,
                recent: self.host.recent_projects().into(),
            })
        };
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn close_work_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn work_menu(&self, menu: &WorkMenu, window: &Window, cx: &Context<Self>) -> Div {
        let size = window.viewport_size();
        let width = px(294.).min(size.width - px(8.));
        let commands = || div().flex().items_center().flex_shrink_0().gap_1();
        let mut body = commands().children(
            [
                ("새 그림", FileAction::New(self.host.new_canvas_spec())),
                ("열기", FileAction::Open),
                ("저장", FileAction::Save),
                ("다른 이름으로 저장", FileAction::SaveAs),
                ("레이어로 가져오기", FileAction::ImportLayer),
            ]
            .into_iter()
            .filter(|(_, action)| {
                !(self.host.outlink_session()
                    && matches!(
                        action,
                        FileAction::Open | FileAction::New(_) | FileAction::SaveAs
                    ))
            })
            .map(|(label, action)| self.menu_file(label, action, cx)),
        );
        let output = commands()
            .child(self.menu_file("PNG 복사", FileAction::CopyPng, cx))
            .child(self.menu_file("PNG 내보내기", FileAction::ExportPng, cx))
            .child(
                menu_button("PNG 크기 지정", true).on_click(cx.listener(|v, _, w, cx| {
                    v.close_work_menu(w, cx);
                    v.open_export_page(w, cx);
                })),
            )
            .child(self.menu_file("스프라이트 시트", FileAction::ExportSpriteSheet, cx));
        body = body.child(output);
        if self.host.supports_recent_project_picker() {
            let enabled = self.host.can_file(FileAction::Open);
            body = body.child(
                menu_button("최근 프로젝트", enabled).when(enabled, |button| {
                    button.on_click(cx.listener(|v, _, w, cx| {
                        v.close_work_menu(w, cx);
                        v.host.open_recent_project_picker();
                    }))
                }),
            );
        }
        if !menu.recent.is_empty() {
            let recent = menu.recent.clone();
            let view = cx.weak_entity();
            let pen = self.host.pen_scroll().clone();
            let dropdown = menu_button("최근 그림 ▾", true)
                .accessibility_label("최근 그림")
                .on_click(|event, window, cx| {
                    if matches!(event, ClickEvent::Keyboard(_)) {
                        window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
                    }
                })
                .dropdown_menu(move |popup, _, cx| {
                    pen.block_stock_popup(cx);
                    let mut popup = popup.min_w(width).max_w(width).scrollable(true);
                    for (index, path) in recent.iter().enumerate() {
                        let row = PopupMenuItem::new(recent_label(path, &recent));
                        let view = view.clone();
                        let recent = recent.clone();
                        popup = popup.item(row.on_click(move |_, window, cx| {
                            let _ = view.update(cx, |v, cx| {
                                v.close_work_menu(window, cx);
                                v.notice = v.host.open_recent(&recent[index]).err();
                            });
                        }));
                    }
                    popup
                })
                .on_open_change(cx.listener(|v, open, _, cx| {
                    if let Some(menu) = &mut v.menu {
                        menu.recent_open = *open;
                        cx.notify();
                    }
                }));
            body = body.child(dropdown);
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
        let setup = commands()
            .child(
                menu_button("설정", true).on_click(cx.listener(|v, _, w, cx| {
                    v.close_work_menu(w, cx);
                    v.settings = Some(preferences::BackgroundPicker::new(
                        v.host.appearance().solid_rgb,
                        w,
                        cx,
                    ));
                })),
            )
            .child(
                menu_button("애니메이션", true).on_click(cx.listener(|v, _, w, cx| {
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
        body.child(clip).child(setup)
    }

    fn menu_file(&self, label: &'static str, action: FileAction, cx: &Context<Self>) -> Button {
        let enabled = self.host.can_file(action);
        menu_button(label, enabled).when(enabled, |b| {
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
        menu_button(label, enabled).when(enabled, |b| {
            b.on_click(cx.listener(move |v, _, w, cx| {
                v.close_work_menu(w, cx);
                v.send_at(revision, command.clone(), cx);
            }))
        })
    }
}
