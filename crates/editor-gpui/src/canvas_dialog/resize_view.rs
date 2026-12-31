use super::*;
use gpui_kit::{
    assets::IconName,
    base::{StyledExt, actions::Confirm},
    component::{
        ActiveTheme, FocusTrapElement, Sizable,
        menu::{DropdownMenu, PopupMenuItem},
    },
};

const DIALOG_PADDING: f32 = 18.;
const FIELD_HEIGHT: f32 = 27.;
const ROW_HEIGHT: f32 = 32.;

const UNDO_HELP: &str = "이 창에서 바꾼 크기만 한 단계 되돌립니다.";
const SWAP_LABEL: &str = "가로·세로 교환";
const SWAP_HELP: &str = "가로·세로 교환 · 그림은 회전하지 않습니다.";
const CROP_HELP: &str = "선택 경계에 캔버스를 맞춥니다. 바깥 그림도 보존하며 함께 이동합니다.";

const SCALE_CONTROLS: [(&str, &str); MULTIPLIERS.len()] = [
    ("×2", "현재 크기 두 배"),
    ("×3", "현재 크기 세 배"),
    ("×5", "현재 크기 다섯 배"),
];

impl EditorView {
    pub(super) fn size_dialog(
        &self,
        page: &PageDraft,
        native: &NativeInputs,
        controls: CanvasDialog<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = if controls.creating {
            "새 그림"
        } else {
            "캔버스"
        };
        let viewport = window.viewport_size();
        let width = px(400.).min(viewport.width * 0.9);
        let content_width = (width - px(2. * (DIALOG_PADDING + 1.))).max(px(0.));
        let focus = window
            .use_keyed_state("canvas-resize-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();

        let presets = self.resize_presets(&controls, content_width, cx);
        let scale = self.resize_scale_row(&controls, cx);
        let dimensions = self.resize_dimensions(native, controls.busy, cx);
        let footer = self.resize_footer(&controls, page.pending.is_none(), cx);
        let content = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                div()
                    .mb(px(10.))
                    .text_size(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            )
            .child(presets)
            .child(scale)
            .child(
                div()
                    .min_h(px(16.))
                    .text_right()
                    .text_color(cx.theme().muted_foreground)
                    .child(controls.source),
            )
            .child(dimensions)
            .child(
                div()
                    .mb(px(10.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(cx.theme().muted_foreground)
                    .child(controls.help),
            )
            .children(
                controls
                    .error
                    .map(|error| status("resize-error", error, cx.theme().danger)),
            )
            .children(self.resize_appearance_controls(cx))
            .child(footer)
            .when(page.pending.is_some(), |d| {
                d.child(status(
                    "resize-pending",
                    "캔버스 변경 적용 중…",
                    cx.theme().muted_foreground,
                ))
            });

        let scroll = self.pen_scroll_target("canvas-resize-dialog");
        let dialog = dialog::surface("canvas-resize-dialog", title)
            .w(width)
            .max_h(viewport.height * 0.8)
            .overflow_y_scroll()
            .track_scroll(scroll.handle())
            .p(px(DIALOG_PADDING))
            .text_color(cx.theme().foreground)
            .text_size(px(12.))
            .line_height(relative(1.25))
            .child(content)
            .focus_trap("canvas-resize-trap", &focus);

        dialog::overlay()
            .child(
                div()
                    .id("canvas-resize-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_click(cx.listener(|view, _, window, cx| view.close_page(window, cx))),
            )
            .child(scroll.vertical(dialog))
            .into_any_element()
    }

    fn resize_presets(
        &self,
        controls: &CanvasDialog<'_>,
        width: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let cards = div().flex().gap(px(6.)).mb(px(8.)).children(
            COMMON_PRESETS
                .into_iter()
                .enumerate()
                .map(|(index, preset)| {
                    let selected = controls.selected_preset == Some(preset.name);
                    let [width, height] = preset.size;
                    let label = preset_label(preset);
                    resize_choice(("canvas-preset", index), 68., !controls.busy, selected)
                        .border_1()
                        .border_color(rgb(if selected {
                            crate::theme::DIALOG_CHOICE_BORDER
                        } else {
                            crate::theme::FIELD_BORDER
                        }))
                        .flex_1()
                        .min_w_0()
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::BOLD)
                                        .child(preset.name),
                                )
                                .child(div().text_size(px(12.)).child(preset.ratio))
                                .when(width != height, |card| {
                                    card.child(
                                        div()
                                            .text_size(px(11.))
                                            .child(format!("{width} × {height}")),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.canvas_dialog_action(
                                CanvasDialogAction::Preset(index),
                                window,
                                cx,
                            );
                        }))
                }),
        );
        let selected = controls.selected_preset;
        let current = MORE_PRESETS
            .into_iter()
            .find(|preset| Some(preset.name) == selected);
        let label = current.map_or_else(|| "더보기…".into(), preset_label);
        let view = cx.weak_entity();
        let pen = self.host.pen_scroll().clone();
        let dropdown = resize_button("canvas-more-presets", ROW_HEIGHT, !controls.busy)
            .border_1()
            .border_color(rgb(crate::theme::FIELD_BORDER))
            .w(width)
            .px(px(8.))
            .accessibility_label(format!("캔버스 프리셋 더보기: {label}"))
            // The popover handles mouse-down and Confirm. A click handler also
            // exposes AccessKit Invoke; don't toggle again after a mouse press.
            .on_click(|event, window, cx| {
                if matches!(event, ClickEvent::Keyboard(_)) {
                    window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
                }
            })
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().min_w_0().text_size(px(12.)).truncate().child(label))
                    .children(resize_icon(IconName::ChevronDown, 12., cx)),
            )
            .dropdown_menu(move |menu, _, cx| {
                pen.block_stock_popup(cx);
                MORE_PRESETS.into_iter().enumerate().fold(
                    menu.min_w(width).max_w(width).scrollable(true),
                    |menu, (index, preset)| {
                        let view = view.clone();
                        menu.item(
                            PopupMenuItem::new(preset_label(preset))
                                .checked(selected == Some(preset.name))
                                .on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |view, cx| {
                                        let index = COMMON_PRESETS.len() + index;
                                        view.canvas_dialog_action(
                                            CanvasDialogAction::Preset(index),
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                    },
                )
            });
        div().child(cards).child(div().mb(px(12.)).child(dropdown))
    }

    fn resize_scale_row(&self, controls: &CanvasDialog<'_>, cx: &Context<Self>) -> Div {
        let undo = resize_button("canvas-undo", ROW_HEIGHT, controls.can_undo)
            .flex_1()
            .flex_grow(1.7)
            .min_w_0()
            .accessibility_label("되돌리기")
            .tooltip(UNDO_HELP)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .children(resize_icon(IconName::Undo2, 15., cx))
                    .child("되돌리기"),
            )
            .on_click(cx.listener(|view, _, window, cx| {
                view.canvas_dialog_action(CanvasDialogAction::Undo, window, cx);
            }));
        div().flex().gap(px(6.)).mb(px(10.)).child(undo).children(
            SCALE_CONTROLS
                .into_iter()
                .zip(MULTIPLIERS)
                .zip(controls.can_scale)
                .map(|(((label, a11y_label), factor), enabled)| {
                    resize_button(label, ROW_HEIGHT, enabled)
                        .border_1()
                        .border_color(rgb(crate::theme::FIELD_BORDER))
                        .flex_1()
                        .min_w_0()
                        .label(label)
                        .accessibility_label(a11y_label)
                        .tooltip(if !enabled && !controls.busy {
                            "입력값이 잘못되었거나 현재 출력 한도를 초과합니다."
                        } else {
                            "현재 가로·세로에 곱합니다. 여러 번 누르면 누적됩니다."
                        })
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.canvas_dialog_action(
                                CanvasDialogAction::Scale(factor),
                                window,
                                cx,
                            );
                        }))
                }),
        )
    }

    fn resize_dimensions(&self, native: &NativeInputs, busy: bool, cx: &Context<Self>) -> Div {
        let field = |axis: usize, label: &'static str, a11y_label: &'static str| {
            let entity = &native.dimensions[axis];
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(label)
                .child(
                    self.pen_native(
                        Input::new(entity)
                            .small()
                            .aria_label(a11y_label)
                            .disabled(busy)
                            .text_right()
                            .text_size(px(12.))
                            .w_full()
                            .refine_style(&StyleRefinement::default().h(px(FIELD_HEIGHT)))
                            .px(px(5.))
                            .py_0()
                            .line_height(px(15.)),
                    ),
                )
        };
        div()
            .flex()
            .gap_2()
            .items_end()
            .mt(px(4.))
            .mb(px(14.))
            .child(field(0usize, "가로 (px)", "캔버스 가로"))
            .child(
                resize_button("canvas-swap-axes", FIELD_HEIGHT, !busy)
                    .w(px(32.))
                    .px_0()
                    .accessibility_label(SWAP_LABEL)
                    .tooltip(SWAP_HELP)
                    .children(resize_icon(IconName::ArrowLeftRight, 20., cx))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.canvas_dialog_action(CanvasDialogAction::Swap, window, cx);
                    })),
            )
            .child(field(1usize, "세로 (px)", "캔버스 세로"))
    }

    fn resize_footer(
        &self,
        controls: &CanvasDialog<'_>,
        can_close: bool,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .mt(px(8.))
            .py(px(4.))
            .gap_1()
            .child(
                resize_button("resize-apply", 27., controls.can_apply)
                    .flex_1()
                    .min_w_0()
                    .label(if controls.creating {
                        "새 그림 만들기"
                    } else {
                        "적용"
                    })
                    .on_click(
                        cx.listener(|view, _, window, cx| view.commit_page(false, window, cx)),
                    ),
            )
            .when(!controls.creating, |footer| {
                footer.child(
                    resize_button("resize-crop", 27., controls.can_crop)
                        .flex_1()
                        .min_w_0()
                        .label("선택에 맞추기")
                        .tooltip(CROP_HELP)
                        .on_click(
                            cx.listener(|view, _, window, cx| view.commit_page(true, window, cx)),
                        ),
                )
            })
            .child(
                resize_button("resize-close", 27., can_close)
                    .flex_1()
                    .min_w_0()
                    .label(if controls.creating {
                        "취소"
                    } else {
                        "닫기"
                    })
                    .on_click(cx.listener(|view, _, window, cx| view.close_page(window, cx))),
            )
    }
}

fn preset_label(preset: CanvasPreset) -> String {
    let [width, height] = preset.size;
    format!("{} · {} ({width} × {height})", preset.name, preset.ratio)
}

fn resize_button(id: impl Into<ElementId>, height: f32, enabled: bool) -> Button {
    crate::dialog::button(id, enabled)
        .h(px(height))
        .px(px(5.))
        .when(enabled, |button| button.cursor_pointer())
}

pub(super) fn resize_choice(
    id: impl Into<ElementId>,
    height: f32,
    enabled: bool,
    selected: bool,
) -> Button {
    resize_button(id, height, enabled)
        .selected(selected)
        .toggled(selected)
        .when(selected, |button| {
            button
                .bg(rgb(crate::theme::ACTIVE_PANEL))
                .border_color(rgb(crate::theme::DIALOG_CHOICE_BORDER))
        })
}

fn resize_icon(name: IconName, size: f32, cx: &App) -> Option<Svg> {
    crate::controls::editor_icon(name).map(|icon| {
        icon.size(px(size))
            .flex_shrink_0()
            .text_color(cx.theme().foreground)
    })
}

fn status(id: &'static str, message: &str, color: Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Status)
        .text_size(px(11.))
        .text_color(color)
        .child(message.to_owned())
}
