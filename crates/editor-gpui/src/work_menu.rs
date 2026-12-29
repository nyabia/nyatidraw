use super::*;
use crate::commands::{Command, Target};
use gpui_kit::{
    assets::IconName,
    component::{Disableable, Selectable, popover::Popover},
};
use std::path::Path;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Group {
    File,
    Edit,
    Selection,
    Layer,
    Adjustments,
    Filters,
    View,
    Animation,
    Settings,
    MoreFiles,
    MoreEdit,
    MoreAdjustments,
    MoreFilters,
}

impl Group {
    const CLASSIC: [Self; 9] = [
        Self::File,
        Self::Edit,
        Self::Selection,
        Self::Layer,
        Self::Adjustments,
        Self::Filters,
        Self::View,
        Self::Animation,
        Self::Settings,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::File => "파일",
            Self::Edit => "편집",
            Self::Selection => "선택",
            Self::Layer => "레이어",
            Self::Adjustments => "색상 보정",
            Self::Filters => "필터",
            Self::View => "보기",
            Self::Animation => "애니메이션",
            Self::Settings => "설정",
            Self::MoreFiles => "파일 더 보기",
            Self::MoreEdit => "레이어·편집 더 보기",
            Self::MoreAdjustments => "색상 보정 더 보기",
            Self::MoreFilters => "필터 더 보기",
        }
    }

    pub(super) fn items(self) -> &'static [&'static [Command]] {
        use crate::panels::AdjustmentMode::*;
        use Command::*;
        const TONE: &[Command] = &[Adjust(Grayscale), Adjust(Negative), Adjust(GradientMap)];
        const STEPS: &[Command] = &[Adjust(Threshold), Adjust(Posterize)];
        const SURFACE: &[Command] = &[Adjust(Noise), Adjust(Mosaic), Adjust(PixelOutline)];
        match self {
            Self::File => &[
                &[New, Open, Recent, Save, SaveAs],
                &[Import, CopyPng, Export, ExportSized, Sheet],
            ],
            Self::Edit => &[
                &[Undo, Redo],
                &[Cut, Copy, Paste],
                &[ClearLayer, Transform, Canvas],
                &[Swap],
            ],
            Self::Selection => &[
                &[SelectAll, SelectAlpha, Invert, Deselect],
                &[DeletePixels, Crop],
            ],
            Self::Layer => &[&[NewLayer, DuplicateLayer, NewGroup, White]],
            Self::Adjustments => &[
                &[
                    Adjust(Hue),
                    Adjust(Brightness),
                    Adjust(Levels),
                    Adjust(Balance),
                ],
                TONE,
                STEPS,
            ],
            Self::Filters => &[&[Adjust(Blur), Adjust(Sharpen)], SURFACE],
            Self::View => &[&[Fit, Actual, ZoomOut, ZoomIn], &[ResetAngle, Mirror]],
            Self::Animation => &[&[Timeline, EnableAnimation, Playback], &[Sheet]],
            Self::Settings => &[&[Settings, ResetDock]],
            Self::MoreFiles => &[&[CopyPng]],
            Self::MoreEdit => &[&[Canvas]],
            Self::MoreAdjustments => &[
                &[Adjust(Brightness), Adjust(Levels), Adjust(Balance)],
                TONE,
                STEPS,
            ],
            Self::MoreFilters => &[&[Adjust(Sharpen)], SURFACE],
        }
    }
}

pub(super) enum WorkMenu {
    Bar,
    Open(Group),
    Recent(Rc<[String]>),
}

impl WorkMenu {
    fn group(&self) -> Option<Group> {
        match self {
            Self::Bar => None,
            Self::Open(group) => Some(*group),
            Self::Recent(_) => Some(Group::File),
        }
    }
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

impl EditorView {
    pub(super) fn classic_menu(&self) -> bool {
        self.menu
            .as_ref()
            .is_some_and(|menu| menu.group().is_none_or(|g| Group::CLASSIC.contains(&g)))
    }

    pub(super) fn command_menu_open(&self) -> bool {
        self.menu.as_ref().and_then(WorkMenu::group).is_some()
    }

    pub(super) fn toggle_work_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = (!self.classic_menu()).then_some(WorkMenu::Bar);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn close_work_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn work_menu(&self, window: &Window, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(2.))
            .children(Group::CLASSIC.map(|g| self.menu_trigger(g, window, cx)))
    }

    pub(super) fn menu_trigger(
        &self,
        group: Group,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let classic = Group::CLASSIC.contains(&group);
        let open = self.menu.as_ref().and_then(WorkMenu::group) == Some(group);
        let id = ("menu-trigger", group as usize);
        let trigger = if classic {
            controls::compact_button(id)
                .h(px(31.))
                .px(px(9.))
                .label(group.name())
                .on_hover(cx.listener(move |view, entered: &bool, window, cx| {
                    if *entered
                        && let Some(current) = view.menu.as_ref().and_then(WorkMenu::group)
                        && current != group
                        && Group::CLASSIC.contains(&current)
                    {
                        window.focus(&view.focus, cx);
                        view.menu = Some(WorkMenu::Open(group));
                        cx.notify();
                    }
                }))
        } else {
            controls::ribbon_button(id, group.name(), IconName::Ellipsis, "", true)
        };
        let owner = cx.weak_entity();
        Popover::new(("commands", group as usize))
            .anchor(Anchor::TopLeft)
            .trigger(trigger.selected(open).accessibility_label(group.name()))
            .appearance(false)
            .open(open)
            .on_open_change(move |active, _, cx| {
                let _ = owner.update(cx, |v, cx| {
                    if *active {
                        v.menu = Some(WorkMenu::Open(group));
                    } else if v.menu.as_ref().and_then(WorkMenu::group) == Some(group) {
                        v.menu = classic.then_some(WorkMenu::Bar);
                    } else {
                        return;
                    }
                    cx.notify();
                });
            })
            .when(open, |pop| pop.child(self.command_list(group, window, cx)))
    }

    fn command_list(&self, group: Group, window: &Window, cx: &Context<Self>) -> AnyElement {
        let scroll = self.pen_scroll_target(("command-items", group as usize));
        let mut list = div()
            .id(("command-list", group as usize))
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(4.))
            .overflow_y_scroll()
            .track_scroll(scroll.handle());
        let recent = if let Some(WorkMenu::Recent(paths)) = &self.menu {
            list = list.child(
                controls::labeled(
                    controls::compact_button("recent-back"),
                    IconName::ArrowLeft,
                    "파일",
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.menu = Some(WorkMenu::Open(Group::File));
                    cx.notify();
                })),
            );
            if paths.is_empty() {
                list = list.child(div().p_2().child("최근 그림이 없습니다."));
            }
            for (index, path) in paths.iter().enumerate() {
                let text = recent_label(path, paths);
                let paths = paths.clone();
                list = list.child(
                    controls::compact_button(("recent-choice", index))
                        .h(px(32.))
                        .flex_shrink_0()
                        .child(div().w_full().min_w_0().truncate().child(text))
                        .tooltip(path.clone())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.close_work_menu(window, cx);
                            view.notice = view.host.open_recent(&paths[index]).err();
                        })),
                );
            }
            true
        } else {
            list = list.child(self.command_sections(group, cx));
            false
        };
        let viewport = window.viewport_size();
        let card = div()
            .occlude()
            .flex()
            .flex_col()
            .w(px(if recent { 336. } else { 238. }).min((viewport.width - px(12.)).max(px(48.))))
            .max_h((viewport.height - px(52.)).max(px(48.)))
            .rounded_md()
            .border_1()
            .border_color(rgb(theme::PANEL))
            .bg(rgb(theme::MENU_BAR))
            .text_color(rgb(theme::FOREGROUND))
            .overflow_hidden()
            .child(scroll.vertical(list));
        self.measure_menu_surface(card)
    }

    pub(super) fn command_sections(&self, group: Group, cx: &Context<Self>) -> Div {
        let mut list = div().flex().flex_col().flex_shrink_0();
        let mut populated = false;
        for section in group.items() {
            let mut rows = section
                .iter()
                .copied()
                .filter(|cmd| cmd.available_in(self))
                .peekable();
            if rows.peek().is_none() {
                continue;
            }
            if populated {
                list = list.child(div().h(px(1.)).mx_1().my_1().bg(rgb(theme::PANEL)));
            }
            list = list.children(rows.map(|cmd| self.command_row(cmd, cx)));
            populated = true;
        }
        list
    }

    fn command_row(&self, cmd: Command, cx: &Context<Self>) -> Button {
        let item = cmd.resolve(self);
        let arrow = cmd == Command::Recent && !self.host.supports_recent_project_picker();
        let text = if arrow { "›" } else { item.shortcut };
        controls::compact_button(SharedString::from(format!("menu-action-{cmd:?}")))
            .accessibility_label(item.label)
            .disabled(!item.enabled)
            .selected(item.selected)
            .w_full()
            .h(px(if self.compact_workspace { 44. } else { 31. }))
            .px_2()
            .flex_shrink_0()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(controls::editor_icon(item.icon).map(|icon| icon.size(px(15.))))
                    .child(div().flex_1().child(item.label))
                    .when(!text.is_empty(), |d| {
                        d.child(div().text_size(px(12.)).child(text))
                    }),
            )
            .when(item.enabled, |b| {
                b.on_click(cx.listener(move |v, _, w, cx| v.run_command(cmd, w, cx)))
            })
    }

    pub(super) fn ribbon_command(&self, cmd: Command, cx: &Context<Self>) -> Button {
        let item = cmd.resolve(self);
        controls::ribbon_button(
            SharedString::from(format!("ribbon-command-{cmd:?}")),
            item.label,
            item.icon,
            item.shortcut,
            item.enabled,
        )
        .toggled(item.selected)
        .selected(item.selected)
        .when(item.enabled, |button| {
            button.on_click(cx.listener(move |v, _, w, cx| v.run_command(cmd, w, cx)))
        })
    }

    pub(super) fn run_command(
        &mut self,
        cmd: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = cmd.resolve(self);
        if !cmd.available_in(self) {
            return;
        }
        let Some(target) = item.target else { return };
        if cmd == Command::Recent && !self.host.supports_recent_project_picker() {
            self.menu = Some(WorkMenu::Recent(self.host.recent_projects().into()));
            cx.notify();
            return;
        }
        self.close_work_menu(window, cx);
        match target {
            Target::File(file) => self.file_button_action(file, window, cx),
            Target::Recent => self.host.open_recent_project_picker(),
            Target::Sized => self.open_export_page(window, cx),
            Target::Canvas => self.open_page(window, cx),
            Target::Settings => {
                self.settings = Some(preferences::BackgroundPicker::new(
                    self.host.appearance().solid_rgb,
                    window,
                    cx,
                ))
            }
            Target::Adjustment(layer, mode) => self.begin_adjustment(layer, mode, cx),
            Target::Timeline => self.toggle_timeline_view(cx),
            Target::Dispatch(command) => {
                if cmd == Command::EnableAnimation {
                    self.show_timeline();
                }
                self.send_at(self.projection.revision, command, cx);
            }
        }
    }
}
