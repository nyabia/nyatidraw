use super::*;

impl EditorView {
    pub(super) fn transform_scale_controls(&self, cx: &Context<Self>) -> Div {
        let current = self.host.transform_scale_mode();
        let mut modes = controls::switch_track(div().flex().items_center());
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
                controls::segment(control(label, true), selected)
                    .min_h(px(if self.compact_workspace { 40. } else { 28. }))
                    .min_w(px(48.))
                    .px_2()
                    .tooltip(tip)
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
        let focus = self.focus.clone();
        div()
            .relative()
            .size_full()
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
            })
            .into_any_element()
    }
}
