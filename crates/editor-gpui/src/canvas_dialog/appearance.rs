use super::*;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    color_picker::{ColorPicker, ColorPickerState},
};
use nyatidraw_editor_ui::workspace_appearance::WorkspaceAppearance;

pub(super) struct ResizeAppearance {
    checkerboard: bool,
    picker: Entity<ColorPickerState>,
}

impl ResizeAppearance {
    pub(super) fn new(
        appearance: WorkspaceAppearance,
        window: &mut Window,
        cx: &mut Context<EditorView>,
    ) -> Self {
        let [r, g, b] = appearance.solid_rgb;
        Self {
            checkerboard: appearance.checkerboard,
            picker: cx.new(|cx| {
                ColorPickerState::new(window, cx)
                    .default_value(rgba(u32::from_be_bytes([r, g, b, 255])))
            }),
        }
    }

    fn solid_color(&self, cx: &App) -> Rgba {
        self.picker
            .read(cx)
            .value()
            .expect("initialized background picker")
            .to_rgb()
    }

    pub(super) fn publish(self, host: &dyn EditorHost, cx: &App) {
        let color = self.solid_color(cx);
        let mut appearance = host.appearance();
        appearance.checkerboard = self.checkerboard;
        appearance.solid_rgb = [color.r, color.g, color.b].map(|c| (c * 255.).round() as u8);
        host.set_appearance(appearance);
    }
}

impl EditorView {
    pub(crate) fn resize_appearance_controls(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let page = self.page.as_ref()?;
        let appearance = page.appearance.as_ref()?;
        let busy = page.busy(&self.projection);
        let choice = |checkerboard, label: &'static str| {
            let selected = checkerboard == appearance.checkerboard;
            super::resize_view::resize_choice(label, 32., !busy, selected)
                .accessibility_label(label)
                .flex_1()
                .min_w_0()
                .p_0()
                .child(
                    div()
                        .size_full()
                        .flex()
                        .justify_center()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .when(checkerboard, |d| d.child(checker_sample(cx)))
                        .child(label),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    let Some(page) = view.page.as_mut() else {
                        return;
                    };
                    if page.busy(&view.host.snapshot()) {
                        return;
                    }
                    if let Some(draft) = &mut page.appearance {
                        draft.checkerboard = checkerboard;
                        if checkerboard && draft.picker.read(cx).is_open() {
                            draft
                                .picker
                                .update(cx, |picker, cx| picker.set_open(false, cx));
                        }
                        cx.notify();
                    }
                }))
        };
        let swatch = div()
            .w(px(38.))
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(rgb(crate::theme::DIALOG_BUTTON_BORDER));
        let swatch = if busy || appearance.checkerboard {
            swatch.opacity(0.38).child(
                div()
                    .w(px(30.))
                    .h(px(22.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(appearance.solid_color(cx)),
            )
        } else {
            swatch.child(
                ColorPicker::new(&appearance.picker)
                    .with_size(px(26.))
                    .accessibility_label("바깥 배경색")
                    .anchor(Anchor::TopRight),
            )
        };
        Some(
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .mt(px(2.))
                .mb(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child("바깥 배경")
                        .child(div().flex_1().h(px(1.)).bg(cx.theme().border)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .mt(px(8.))
                        .child(choice(true, "체크무늬"))
                        .child(choice(false, "단색"))
                        .child(swatch),
                )
                .child(
                    div()
                        .mt(px(5.))
                        .text_size(px(11.))
                        .text_color(cx.theme().muted_foreground)
                        .child("화면에만 적용 · 그림과 출력은 그대로"),
                )
                .into_any_element(),
        )
    }
}

fn checker_sample(cx: &App) -> Div {
    div()
        .w(px(24.))
        .h(px(20.))
        .flex_shrink_0()
        .border_1()
        .border_color(cx.theme().border)
        .bg(rgb(0xacacac))
        .child(
            canvas(
                |_, _, _| (),
                |bounds, (), window, _| {
                    for row in 0..3 {
                        for col in ((1 - row % 2)..4).step_by(2) {
                            let tile = Bounds::new(
                                bounds.origin + point(px(6. * col as f32), px(6. * row as f32)),
                                size(px(6.), px(6.)),
                            );
                            window.paint_quad(fill(tile.intersect(&bounds), rgb(0xbcbcbc)));
                        }
                    }
                },
            )
            .size_full(),
        )
}
