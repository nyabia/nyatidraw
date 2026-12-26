use super::*;
use crate::controls;

#[derive(Default)]
pub(super) struct EditOverlay {
    position: Option<Point<Pixels>>,
    drag: Option<Point<Pixels>>,
    folded: bool,
}

fn drag_handle(ui: &mut PanelUi, pos: Point<Pixels>, name: String) -> impl IntoElement + use<> {
    let motion = ui.cx.listener(|view, event: &MouseMoveEvent, _, cx| {
        if let Some(origin) = view.panels.overlay.drag {
            if event.pressed_button == Some(MouseButton::Left) {
                view.panels.overlay.position = Some(event.position - origin);
                cx.notify();
            } else {
                view.panels.overlay.drag = None;
            }
        }
    });
    let finish = ui.cx.listener(|view, e: &MouseUpEvent, _, cx| {
        if let Some(offset) = view.panels.overlay.drag.take() {
            view.panels.overlay.position = Some(e.position - offset);
            cx.notify();
        }
    });
    let grip = div()
        .id("edit-grip")
        .flex()
        .items_center()
        .flex_1()
        .min_w_0()
        .gap_1()
        .h(px(32.))
        .cursor_move()
        .on_mouse_down(
            MouseButton::Left,
            ui.cx.listener(move |view, event: &MouseDownEvent, w, cx| {
                w.focus(&view.focus, cx);
                view.panels.overlay.drag = Some(event.position - pos);
                cx.notify();
            }),
        )
        .child(icon(IconName::GripVertical).flex_shrink_0())
        .child(div().truncate().child(name))
        .child(
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase.capture() {
                            motion(e, window, cx);
                        }
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase.capture() && e.button == MouseButton::Left {
                            finish(e, window, cx);
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        );
    ui.view.pen_native(grip)
}

fn header(ui: &mut PanelUi, title: &str, target: Option<LayerId>, pos: Point<Pixels>) -> Div {
    let folded = ui.view.panels.overlay.folded;
    let layer = target.and_then(|id| {
        ui.view
            .projection
            .layers
            .iter()
            .find(|layer| layer.id == LayerTreeNodeId::Raster(id))
    });
    let name = layer.map_or_else(
        || title.to_string(),
        |layer| format!("{title}  ·  {}", layer.name),
    );
    let grip = drag_handle(ui, pos, name);
    let fold = crate::controls::ribbon_button(
        "fold-edit",
        if folded {
            "조절창 펼치기"
        } else {
            "조절창 접기"
        },
        if folded {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        },
        "",
        true,
    )
    .on_click(ui.cx.listener(|view, _, window, cx| {
        window.focus(&view.focus, cx);
        view.panels.overlay.folded = !view.panels.overlay.folded;
        cx.notify();
    }));
    let mut header = row()
        .flex_nowrap()
        .gap(px(2.))
        .px_1()
        .bg(rgb(theme::MENU_BAR))
        .child(grip)
        .child(fold);
    if let Some(adjustment) = &ui.view.projection.edit.color_adjustment {
        header = header.child(adjustment::reset_button(ui, adjustment.target));
    }
    if ui.view.projection.edit.has_preview() {
        let apply = controls::labeled(compact_button("apply-edit"), IconName::Check, "적용")
            .child(div().text_size(px(11.)).ml_1().child("Esc"))
            .tooltip("적용 (Esc · Enter) · 되돌리기 (Z)")
            .disabled(!ui.view.projection.edit.can_cancel || ui.view.panels.failed_preview)
            .on_click(ui.cx.listener(|view, _, window, cx| {
                finish_edit(view, window, cx);
            }));
        header = header.child(controls::separator(true)).child(apply);
    }
    header
}

fn selection_actions(ui: &PanelUi, p: &UiProjection) -> Div {
    let enabled = !busy(p);
    let can_copy = enabled
        && p.edit.selected_pixels > 0
        && !matches!(p.raster_target, Some(RasterEditTarget::Mask { .. }));
    let button = |name, label, command, enabled, tooltip| {
        controls::named_button(
            ui.command_button(name, EditorCommand::Edit(command), enabled),
            label,
        )
        .min_h(px(if ui.view.compact_workspace { 40. } else { 30. }))
        .tooltip(tooltip)
    };
    row()
        .w_full()
        .justify_center()
        .px_1()
        .py_1()
        .gap_1()
        .child(button(
            "transform-selection",
            "변형",
            EditCommand::FreeTransform(TransformCommand::Begin),
            nyatidraw_editor_ui::can_begin_transform(p),
            "선택 영역 변형",
        ))
        .child(button(
            "copy-selection",
            "선택 복사",
            EditCommand::CopySelection,
            can_copy,
            "선택 복사 (Ctrl+C)",
        ))
        .child(controls::separator(true))
        .child(button(
            "clear-selection",
            "선택 해제",
            EditCommand::ClearSelection,
            enabled,
            "선택 해제 (Esc · Ctrl+D)",
        ))
}

pub(crate) fn edit_overlay(
    view: &mut EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> AnyElement {
    let p = view.projection.clone();
    let (title, target, desired_width) = if let Some(a) = &p.edit.color_adjustment {
        let mode = view.panels.adjustment_mode;
        (mode.title(), Some(a.target), mode.width())
    } else if p.edit.transform.is_some() {
        ("자유 변형", p.active_layer, 288.)
    } else {
        ("선택 영역", None, 288.)
    };
    let viewport = window.viewport_size();
    let safe = window.insets().safe_area;
    let width = (viewport.width - safe.left - safe.right - px(12.))
        .max(px(1.))
        .min(px(desired_width));
    let folded = view.panels.overlay.folded;
    let left = safe.left + px(6.);
    let right = (viewport.width - safe.right - px(6.) - width).max(left);
    let top = if !view.compact_workspace && view.host.panel_visible("toolbar") {
        px(44.)
    } else {
        safe.top + px(6.)
    };
    let height = if folded {
        42.
    } else if p.edit.color_adjustment.is_some() {
        106.
    } else {
        94.
    };
    let bottom = (viewport.height
        - safe.bottom
        - px(height)
        - px(if view.compact_workspace { 50. } else { 0. }))
    .max(top);
    let preferred = view
        .panels
        .overlay
        .position
        .unwrap_or_else(|| point((left + right) * 0.5, top));
    let pos = point(
        preferred.x.clamp(left, right),
        preferred.y.clamp(top, bottom),
    );
    let mut ui = PanelUi {
        view,
        window,
        cx,
        revision: p.revision,
        preview_fields: true,
        panel_width: f32::from(width),
        panel_height: f32::from(viewport.height),
        horizontal_rail: false,
        narrow_rail: false,
    };
    let mut card = column()
        .id("edit-popover")
        .gap_0()
        .w(width)
        .occlude()
        .overflow_hidden()
        .rounded_md()
        .border_1()
        .border_color(rgb(theme::ACTION_SEPARATOR))
        .bg(rgb(theme::PANEL))
        .child(header(&mut ui, title, target, pos));
    if !folded {
        let controls = if let Some(a) = &p.edit.color_adjustment {
            adjustment::controls(&mut ui, a)
        } else if p.edit.transform.is_some() {
            row()
                .w_full()
                .justify_between()
                .px_2()
                .py_1()
                .child("크기 조절")
                .child(ui.view.transform_scale_controls(ui.cx))
        } else {
            selection_actions(&ui, &p)
        };
        card = card.child(controls);
    }
    div()
        .absolute()
        .left(pos.x)
        .top(pos.y)
        .w(width)
        .child(ui.view.measure_menu_surface(card))
        .into_any_element()
}
