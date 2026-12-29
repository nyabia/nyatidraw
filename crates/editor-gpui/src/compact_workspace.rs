use super::*;
use crate::work_menu::Group;
use gpui_kit::assets::IconName;

const EFFECTS: [(Group, IconName); 2] = [
    (Group::Adjustments, IconName::Palette),
    (Group::Filters, IconName::Droplets),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Canvas,
    Panel(PanelKind),
    More,
    Effects(Group),
    Timeline,
}

impl EditorView {
    pub(super) fn compact_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if matches!(self.compact_page, Page::Panel(kind) if !self.enabled_panel(kind)) {
            self.compact_page = Page::Canvas;
        }
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.))
            .flex_shrink_0()
            .p_1()
            .bg(rgb(crate::theme::COMPACT_TOOLBAR));
        for kind in [
            PanelKind::Tools,
            PanelKind::ToolProperties,
            PanelKind::Color,
            PanelKind::Layers,
        ] {
            if !self.enabled_panel(kind) {
                continue;
            }
            let page = Page::Panel(kind);
            let active = self.compact_page == page
                || (kind == PanelKind::ToolProperties
                    && matches!(
                        self.compact_page,
                        Page::Panel(PanelKind::Brush | PanelKind::BrushSizes)
                    ));
            let label = match kind {
                PanelKind::ToolProperties if self.show_transform_properties() => "변형",
                PanelKind::ToolProperties => "브러시",
                _ => dock::title(kind),
            };
            let mut button = self.compact_tab(label, page, active, cx);
            if kind == PanelKind::Color {
                button = button.child(
                    div()
                        .size_3()
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(crate::theme::COMPACT_COLOR_BORDER))
                        .bg(rgba(u32::from_be_bytes(self.projection.brush_color))),
                );
            }
            bar = bar.child(self.protect_panel_touch(kind, button));
        }
        if self.host.panel_visible("toolbar") {
            bar = bar.child(
                self.ribbon_command(commands::Command::Undo, cx)
                    .min_h(px(44.))
                    .min_w(px(44.))
                    .px_1(),
            );
        }
        let show_more = self.host.panel_visible("toolbar")
            || self.enabled_panel(PanelKind::History)
            || self.enabled_panel(PanelKind::Navigator);
        if show_more {
            bar = bar.child(
                self.compact_tab(
                    "...",
                    Page::More,
                    matches!(self.compact_page, Page::More | Page::Effects(_)),
                    cx,
                )
                .accessibility_label("더 보기")
                .tooltip("더 보기"),
            );
        }
        let brush_panel = matches!(
            self.compact_page,
            Page::Panel(PanelKind::Brush | PanelKind::BrushSizes | PanelKind::ToolProperties)
        ) && nyatidraw_api::BrushPresetValues::from_projection(&self.projection)
            .valid()
            && !self.projection.edit.has_preview()
            && (self.host.clips_live_overlays() || self.host.menus_over_live_canvas());
        let body = match self.compact_page {
            Page::Canvas => {
                self.canvas_drawn = true;
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.canvas_workspace(window, cx))
            }
            page if brush_panel => {
                self.canvas_drawn = true;
                let landscape = window.viewport_size().width > window.viewport_size().height;
                let sheet = self.compact_sheet(page, window, cx).size_full().occlude();
                let overlay = div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .when(landscape, |d| d.w(px(318.)).max_w(relative(0.66)).h_full())
                    .when(!landscape, |d| d.w_full().h(relative(0.49)).max_h(px(412.)))
                    .child(self.measure_menu_surface(sheet));
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.canvas_workspace(window, cx))
                    .child(overlay)
            }
            page => self.compact_sheet(page, window, cx),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(self.browser_save_control(cx).map(|control| {
                div()
                    .flex()
                    .justify_end()
                    .bg(rgb(theme::COMPACT_TOOLBAR))
                    .child(control)
            }))
            .child(body)
            .child(bar)
    }

    fn show_transform_properties(&self) -> bool {
        self.projection.edit.transform.is_some()
            || self.projection.drawing_tool == DrawingTool::MoveSelection
    }

    fn compact_tab(
        &self,
        label: &'static str,
        page: Page,
        active: bool,
        cx: &Context<Self>,
    ) -> Button {
        control(label, true)
            .min_h(px(44.))
            .min_w(px(44.))
            .px_1()
            .when(active, |button| button.bg(rgb(crate::theme::ACTIVE_PANEL)))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.panels.brush_property_open = None;
                view.compact_page = if active { Page::Canvas } else { page };
                window.focus(&view.focus, cx);
                cx.notify();
            }))
    }

    fn compact_sheet(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let back = if matches!(page, Page::Effects(_)) {
            self.compact_tab("← 더 보기", Page::More, false, cx)
        } else {
            self.compact_tab("← 그림으로", Page::Canvas, false, cx)
        };
        let back = match page {
            Page::Panel(kind) => self.protect_panel_touch(kind, back),
            _ => back.into_any_element(),
        };
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_1()
            .bg(rgb(crate::theme::COMPACT_HEADER))
            .child(back);
        if !self.show_transform_properties()
            && matches!(
                page,
                Page::Panel(PanelKind::ToolProperties | PanelKind::Brush | PanelKind::BrushSizes)
            )
        {
            for (kind, label) in [
                (PanelKind::ToolProperties, "속성"),
                (PanelKind::Brush, "붓 목록"),
                (PanelKind::BrushSizes, "크기"),
            ] {
                let tab = Page::Panel(kind);
                header = header.child(self.compact_tab(label, tab, page == tab, cx));
            }
        }
        if let Page::Effects(active) = page {
            let mut switch = controls::switch_track(div().flex().items_center());
            for (group, glyph) in EFFECTS {
                switch = switch.child(controls::segment(
                    self.effect_group(group, glyph, cx),
                    active == group,
                ));
            }
            header = header.child(switch);
        }
        let content = match page {
            Page::Panel(kind) => div()
                .relative()
                .size_full()
                .when(kind == PanelKind::Color, |d| {
                    d.child(self.wheel.measure_panel())
                })
                .child(panels::panel(kind, self, window, cx)),
            Page::Timeline => div().child(panels::animation(self, window, cx)),
            Page::More => self.compact_more(window, cx),
            Page::Effects(group) => self.command_sections(group, cx).p_1(),
            Page::Canvas => unreachable!(),
        };
        let sheet = div().id("compact-sheet").flex_1().min_h_0().child(content);
        let sheet = if matches!(page, Page::Panel(_)) {
            sheet.into_any_element()
        } else {
            let scroll_key = match page {
                Page::Effects(Group::Adjustments) => "compact-adjustments",
                Page::Effects(_) => "compact-filters",
                Page::Timeline => "compact-timeline",
                _ => "compact-sheet",
            };
            let scroll = self.pen_scroll_target(scroll_key);
            scroll.vertical(sheet.overflow_y_scroll().track_scroll(scroll.handle()))
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(crate::theme::COMPACT_SHEET))
            .child(header)
            .child(sheet)
    }

    fn effect_group(&self, group: Group, glyph: IconName, cx: &Context<Self>) -> Button {
        controls::labeled(controls::compact_button(group.name()), glyph, group.name())
            .min_h(px(44.))
            .on_click(cx.listener(move |v, _, window, cx| {
                v.compact_page = Page::Effects(group);
                window.focus(&v.focus, cx);
                cx.notify();
            }))
    }

    fn compact_more(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut panels = div().flex().flex_wrap().gap_1();
        for kind in [PanelKind::History, PanelKind::Navigator] {
            if self.enabled_panel(kind) {
                let tab = self.compact_tab(dock::title(kind), Page::Panel(kind), false, cx);
                panels = panels.child(self.protect_panel_touch(kind, tab));
            }
        }
        if self.host.panel_visible("toolbar") {
            panels = panels.child(
                self.ribbon_command(commands::Command::Redo, cx)
                    .min_h(px(44.)),
            );
        }
        let mut menu = div().flex().flex_col().gap_2().p_2().child(panels);
        if !self.host.panel_visible("toolbar") {
            return menu;
        }
        let mut files = div().flex().flex_wrap().gap_1();
        for (label, action) in [
            ("새 그림", FileAction::New(self.host.new_canvas_spec())),
            ("열기", FileAction::Open),
            ("작업 파일 저장", FileAction::Save),
            ("PNG 내보내기", FileAction::ExportPng),
            ("PNG 복사", FileAction::CopyPng),
            ("레이어로 가져오기", FileAction::ImportLayer),
            ("스프라이트 시트", FileAction::ExportSpriteSheet),
        ] {
            if self.host.outlink_session()
                && matches!(action, FileAction::Open | FileAction::New(_))
            {
                continue;
            }
            let enabled = self.host.can_file(action);
            files = files.child(control(label, enabled).min_h(px(44.)).px_2().when(
                enabled,
                |button| {
                    button.on_click(cx.listener(move |view, _, window, cx| {
                        view.file_button_action(action, window, cx)
                    }))
                },
            ));
        }
        if self.host.supports_recent_project_picker() {
            let enabled = self.host.can_file(FileAction::Open);
            files = files.child(
                control("최근 프로젝트", enabled)
                    .min_h(px(44.))
                    .px_2()
                    .when(enabled, |button| {
                        button.on_click(cx.listener(|view, _, _, _| {
                            view.host.open_recent_project_picker();
                        }))
                    }),
            );
        }
        menu = menu
            .child(self.toolbar(PanelKind::Viewport, false, false, window, cx))
            .child(self.toolbar(PanelKind::CanvasActions, false, false, window, cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(EFFECTS.into_iter().map(|(group, glyph)| {
                        self.effect_group(group, glyph, cx).children(
                            controls::editor_icon(IconName::ChevronRight)
                                .map(|icon| icon.size(px(14.))),
                        )
                    })),
            )
            .child(div().h(px(1.)).bg(rgb(theme::PANEL)))
            .child(files)
            .when(self.host.supports_outlink(), |menu| {
                menu.child(self.start_outlink_button(cx))
            });
        menu.child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .child(
                    control("PNG 크기 지정", true)
                        .min_h(px(44.))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_export_page(window, cx);
                        })),
                )
                .child(control("설정", true).min_h(px(44.)).on_click(cx.listener(
                    |view, _, window, cx| {
                        view.settings = Some(preferences::BackgroundPicker::new(
                            view.host.appearance().solid_rgb,
                            window,
                            cx,
                        ));
                        cx.notify();
                    },
                )))
                .child(
                    control("타임라인", true)
                        .min_h(px(44.))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.run_command(crate::commands::Command::Timeline, window, cx);
                        })),
                ),
        )
    }
}
