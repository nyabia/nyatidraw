use super::*;
use gpui_kit::component::Disableable;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Canvas,
    Panel(PanelKind),
    More,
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
            let history = &self.projection.history;
            bar = bar.child(
                self.command_button(
                    "실행 취소",
                    EditorCommand::History(HistoryCommand::Undo),
                    history.entries.len() > 1 || history.has_older_entries,
                    cx,
                )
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
                self.compact_tab("...", Page::More, self.compact_page == Page::More, cx)
                    .accessibility_label("더 보기")
                    .tooltip("더 보기"),
            );
        }
        let body = match self.compact_page {
            Page::Canvas => {
                self.canvas_drawn = true;
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.canvas_workspace(window, cx))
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
                view.compact_page = if active { Page::Canvas } else { page };
                window.focus(&view.focus, cx);
                cx.notify();
            }))
    }

    fn compact_sheet(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let back = self.compact_tab("← 그림으로", Page::Canvas, false, cx);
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
                (PanelKind::Brush, "프리셋"),
                (PanelKind::BrushSizes, "크기"),
            ] {
                let tab = Page::Panel(kind);
                header = header.child(self.compact_tab(label, tab, page == tab, cx));
            }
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
            Page::Canvas => unreachable!(),
        };
        let sheet = div().id("compact-sheet").flex_1().min_h_0().child(content);
        let sheet = if matches!(page, Page::Panel(_)) {
            sheet.into_any_element()
        } else {
            let scroll = self.pen_scroll_target("compact-sheet");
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

    fn compact_more(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut panels = div().flex().flex_wrap().gap_1();
        for kind in [PanelKind::History, PanelKind::Navigator] {
            if self.enabled_panel(kind) {
                let tab = self.compact_tab(dock::title(kind), Page::Panel(kind), false, cx);
                panels = panels.child(self.protect_panel_touch(kind, tab));
            }
        }
        let mut menu = div().flex().flex_col().gap_2().p_2().child(panels);
        if !self.host.panel_visible("toolbar") {
            return menu;
        }
        let mut files = div().flex().flex_wrap().gap_1();
        for (label, action) in [
            ("새 그림", FileAction::New(self.host.new_canvas_spec())),
            ("열기", FileAction::Open),
            ("작업 파일", FileAction::Save),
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
            .child(
                div().child(
                    self.command_button(
                        "다시 실행",
                        EditorCommand::History(HistoryCommand::Redo),
                        true,
                        cx,
                    )
                    .min_h(px(44.)),
                ),
            )
            .child(self.toolbar(PanelKind::CanvasActions, false, false, window, cx))
            .child(
                div().flex().flex_wrap().gap_1().children(
                    [
                        crate::commands::Command::Hue,
                        crate::commands::Command::Brightness,
                        crate::commands::Command::Blur,
                    ]
                    .map(|cmd| {
                        let action = cmd.resolve(self);
                        crate::controls::labeled(
                            crate::controls::compact_button(("compact-effect", cmd as usize)),
                            action.icon,
                            action.label,
                        )
                        .disabled(!action.enabled)
                        .min_h(px(44.))
                        .on_click(cx.listener(move |v, _, w, cx| v.run_command(cmd, w, cx)))
                    }),
                ),
            )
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
