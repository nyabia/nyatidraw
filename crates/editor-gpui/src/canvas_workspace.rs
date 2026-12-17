use super::*;
use gpui_kit::component::Selectable;

impl EditorView {
    pub(super) fn transform_scale_controls(&self, cx: &Context<Self>) -> Div {
        let current = self.host.transform_scale_mode();
        let mut modes = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .bg(rgb(theme::COMPACT_TOOLBAR));
        for (mode, label, tip) in [
            (
                TransformScaleMode::Proportional,
                "비율 유지",
                "현재 가로세로 비율 유지 · Shift를 누르고 끌면 자유 변형",
            ),
            (
                TransformScaleMode::Free,
                "자유",
                "너비와 높이를 따로 조절 · Shift를 누르고 끌면 비율 유지",
            ),
        ] {
            let selected = current == mode;
            modes = modes.child(
                control(label, true)
                    .min_h(px(44.))
                    .min_w(px(48.))
                    .px_2()
                    .tooltip(tip)
                    .selected(selected)
                    .toggled(selected)
                    .when(selected, |button| {
                        button
                            .bg(rgb(theme::ACTIVE_PANEL))
                            .border_color(rgb(theme::ACTIVE_TAB_LINE))
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.host.set_transform_scale_mode(mode);
                        window.focus(&view.focus, cx);
                        cx.notify();
                    })),
            );
        }
        modes
    }

    pub(super) fn canvas_workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.projection;
        let mut workspace = div().size_full().flex().flex_col().min_h_0();
        if p.edit.has_selection || p.edit.transform.is_some() {
            let enabled = !p.edit.busy && p.edit.color_adjustment.is_none() && !p.animation.playing;
            let bar = div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .px_2()
                .bg(rgb(crate::theme::SELECTION_BAR));
            let bar = if let Some(transform) = &p.edit.transform {
                let cancel = self.command_button(
                    "변형 취소",
                    EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::Cancel)),
                    enabled && p.edit.can_cancel,
                    cx,
                );
                let apply = self.command_button(
                    "적용",
                    EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::Commit {
                        generation: transform.generation,
                    })),
                    enabled && transform.can_commit && !self.panels.preview_not_ready(),
                    cx,
                );
                bar.justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child("변형 중")
                            .child(self.transform_scale_controls(cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                cancel
                                    .min_h(px(44.))
                                    .min_w(px(44.))
                                    .label("취소")
                                    .tooltip("변형 취소 (Esc)"),
                            )
                            .child(apply.min_h(px(44.)).min_w(px(48.))),
                    )
            } else {
                let can_copy = enabled
                    && p.edit.selected_pixels > 0
                    && !matches!(p.raster_target, Some(RasterEditTarget::Mask { .. }));
                bar.child("선택 영역 안에 그리는 중")
                    .child(
                        self.command_button(
                            "변형",
                            EditorCommand::Edit(EditCommand::FreeTransform(
                                TransformCommand::Begin,
                            )),
                            nyatidraw_editor_ui::can_begin_transform(p),
                            cx,
                        )
                        .label("변형"),
                    )
                    .child(self.command_button(
                        "복사",
                        EditorCommand::Edit(EditCommand::CopySelection),
                        can_copy,
                        cx,
                    ))
                    .child(self.command_button(
                        "해제",
                        EditorCommand::Edit(EditCommand::ClearSelection),
                        enabled,
                        cx,
                    ))
            };
            workspace = workspace.child(bar);
        }
        let focus = self.focus.clone();
        workspace
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        window.focus(&focus, cx)
                    })
                    .when(
                        self.show_quick_tools() && !self.host.menus_over_live_canvas(),
                        |canvas| canvas.pl(px(60.)),
                    )
                    .child(self.host.canvas(window, cx))
                    .when(self.show_quick_tools(), |canvas| {
                        canvas.child(self.quick_tools(cx))
                    }),
            )
            .into_any_element()
    }
}
