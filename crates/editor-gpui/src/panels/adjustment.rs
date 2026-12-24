use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AdjustmentMode {
    #[default]
    Hue,
    Brightness,
    Blur,
}

impl AdjustmentMode {
    fn title(self) -> &'static str {
        match self {
            Self::Hue => "색조·채도·명도",
            Self::Brightness => "밝기·대비",
            Self::Blur => "블러",
        }
    }

    fn channels(self) -> &'static [Channel] {
        match self {
            Self::Hue => &[Channel::Hue, Channel::Saturation, Channel::Value],
            Self::Brightness => &[Channel::Brightness, Channel::Contrast],
            Self::Blur => &[Channel::Radius],
        }
    }
}

#[derive(Clone, Copy)]
enum Channel {
    Hue,
    Saturation,
    Value,
    Brightness,
    Contrast,
    Radius,
}

impl Channel {
    fn value(self, v: ColorAdjustment) -> (&'static str, i32, RangeInclusive<i32>, &'static str) {
        match self {
            Self::Hue => ("색조", v.hue_degrees.into(), -180..=180, "°"),
            Self::Saturation => ("채도", v.saturation_percent.into(), -100..=100, "%"),
            Self::Value => ("명도", v.value_percent.into(), -100..=100, "%"),
            Self::Brightness => ("밝기", v.brightness_percent.into(), -100..=100, "%"),
            Self::Contrast => ("대비", v.contrast_percent.into(), -100..=100, "%"),
            Self::Radius => (
                "반경",
                v.blur_radius_px.into(),
                0..=i32::from(ColorAdjustment::MAX_BLUR_RADIUS_PX),
                "px",
            ),
        }
    }

    fn set(self, values: &mut ColorAdjustment, value: i32) {
        match self {
            Self::Hue => values.hue_degrees = value as i16,
            Self::Saturation => values.saturation_percent = value as i16,
            Self::Value => values.value_percent = value as i16,
            Self::Brightness => values.brightness_percent = value as i16,
            Self::Contrast => values.contrast_percent = value as i16,
            Self::Radius => values.blur_radius_px = value as u16,
        }
    }
}

impl EditorView {
    pub(crate) fn adjusting(&self, mode: AdjustmentMode) -> bool {
        self.projection.edit.color_adjustment.is_some() && self.panels.adjustment_mode == mode
    }

    pub(crate) fn begin_adjustment(
        &mut self,
        layer: LayerId,
        mode: AdjustmentMode,
        cx: &mut Context<Self>,
    ) {
        if self.projection.edit.color_adjustment.is_some() {
            return;
        }
        self.panels.adjustment_mode = mode;
        self.panels.adjustment_position = None;
        self.panels.adjustment_drag = None;
        self.panels.adjustment_folded = false;
        self.panels.input_error = None;
        self.send_at(
            self.projection.revision,
            EditorCommand::Edit(EditCommand::ColorAdjustment(
                ColorAdjustmentCommand::BeginLayer(layer),
            )),
            cx,
        );
        if self.notice.is_none() && self.compact_workspace {
            self.compact_page = crate::compact_workspace::Page::Canvas;
        }
    }
}

pub(crate) fn apply_adjustment(
    view: &mut EditorView,
    target: LayerId,
    cx: &mut Context<EditorView>,
) {
    apply_preview(view, view.epoch, None, Some(target), cx);
}

fn field(
    ui: &mut PanelUi,
    channel: Channel,
    values: ColorAdjustment,
    target: LayerId,
    enabled: bool,
) -> Div {
    let epoch = ui.view.epoch;
    let (label, value, range, unit) = channel.value(values);
    let allowed = range.clone();
    let input = ui
        .field_input(
            label,
            format!("adjustment:{epoch}:{target:?}"),
            value.to_string(),
            enabled,
            true,
            move |view, text, cx| {
                let number = text
                    .trim()
                    .parse::<i32>()
                    .ok()
                    .filter(|n| allowed.contains(n))
                    .ok_or("조절 가능한 범위 안에서 숫자를 입력하세요.")?;
                preview_correction(view, target, epoch, |v| channel.set(v, number), cx)
            },
        )
        .w(px(64.))
        .suffix(unit)
        .text_right();
    let input = ui.view.pen_native(input);
    ui.bound_slider(
        label,
        value,
        range,
        input,
        enabled,
        EditorCommand::Edit(EditCommand::ColorAdjustment(
            ColorAdjustmentCommand::BeginLayer(target),
        )),
        move |view, n, _, _, cx| {
            if let Err(message) = preview_correction(view, target, epoch, |v| channel.set(v, n), cx)
            {
                view.panels.input_error = Some(message.into());
            }
        },
    )
    .flex_1()
}

fn drag_handle(ui: &mut PanelUi, pos: Point<Pixels>, name: String) -> impl IntoElement + use<> {
    let motion = ui.cx.listener(|view, event: &MouseMoveEvent, _, cx| {
        if let Some(origin) = view.panels.adjustment_drag {
            if event.pressed_button == Some(MouseButton::Left) {
                view.panels.adjustment_position = Some(event.position - origin);
                cx.notify();
            } else {
                view.panels.adjustment_drag = None;
            }
        }
    });
    let finish = ui.cx.listener(|view, e: &MouseUpEvent, _, cx| {
        if let Some(offset) = view.panels.adjustment_drag.take() {
            view.panels.adjustment_position = Some(e.position - offset);
            cx.notify();
        }
    });
    let grip = div()
        .id("adjustment-grip")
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
                view.panels.adjustment_drag = Some(event.position - pos);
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

fn header(ui: &mut PanelUi, a: &ColorAdjustmentProjection, pos: Point<Pixels>) -> Div {
    let folded = ui.view.panels.adjustment_folded;
    let mode = ui.view.panels.adjustment_mode;
    let target = a.target;
    let title = mode.title();
    let layer = ui
        .view
        .projection
        .layers
        .iter()
        .find(|l| l.id == LayerTreeNodeId::Raster(target));
    let name = layer.map_or_else(
        || title.to_string(),
        |layer| format!("{title}  ·  {}", layer.name),
    );
    let epoch = ui.view.epoch;
    let enabled = ui.view.projection.edit.can_cancel;
    let grip = drag_handle(ui, pos, name);
    let fold = crate::controls::ribbon_button(
        "fold-adjustment",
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
        view.panels.adjustment_folded = !view.panels.adjustment_folded;
        cx.notify();
    }));
    let reset = crate::controls::ribbon_button(
        "reset-adjustment",
        "초기화",
        IconName::RotateCcw,
        "",
        enabled,
    )
    .on_click(ui.cx.listener(move |view, _, window, cx| {
        window.focus(&view.focus, cx);
        view.panels.fields.retain(|_, field| !field.preview);
        view.panels.input_error = None;
        let _ = preview_correction(view, target, epoch, |v| *v = ColorAdjustment::default(), cx);
        cx.notify();
    }));
    let cancel =
        crate::controls::ribbon_button("cancel-adjustment", "취소", IconName::X, "Esc", enabled)
            .on_click(ui.cx.listener(|view, _, window, cx| {
                window.focus(&view.focus, cx);
                view.send(
                    EditorCommand::Edit(EditCommand::ColorAdjustment(
                        ColorAdjustmentCommand::Cancel,
                    )),
                    cx,
                );
            }));
    let apply =
        crate::controls::labeled(compact_button("apply-adjustment"), IconName::Check, "적용")
            .tooltip("적용 (Enter)")
            .disabled(!enabled || ui.view.panels.failed_preview)
            .on_click(ui.cx.listener(move |view, _, window, cx| {
                window.focus(&view.focus, cx);
                apply_preview(view, epoch, None, Some(target), cx);
            }));
    row()
        .flex_nowrap()
        .gap(px(2.))
        .px_1()
        .bg(rgb(theme::MENU_BAR))
        .child(grip)
        .child(fold)
        .child(reset)
        .child(crate::controls::separator(true))
        .child(cancel)
        .child(apply)
}

pub(crate) fn adjustment_overlay(
    view: &mut EditorView,
    adjustment: &ColorAdjustmentProjection,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> AnyElement {
    let p = view.projection.clone();
    let values = match view.panels.pending_preview {
        Some(PendingPreview::Correction {
            target, requested, ..
        }) if target == adjustment.target => requested,
        _ => adjustment.adjustment,
    };
    let viewport = window.viewport_size();
    let safe = window.insets().safe_area;
    let channels = view.panels.adjustment_mode.channels();
    let width = (viewport.width - safe.left - safe.right - px(12.))
        .max(px(1.))
        .min(px((channels.len() as f32 * 204.).max(356.)));
    let folded = view.panels.adjustment_folded;
    let left = safe.left + px(6.);
    let right = (viewport.width - safe.right - px(6.) - width).max(left);
    let top = if view.compact_workspace {
        safe.top + px(6.)
    } else if view.host.panel_visible("toolbar") {
        px(44.)
    } else {
        px(6.)
    };
    let bottom = (viewport.height - safe.bottom - px(if folded { 42. } else { 106. })).max(top);
    let preferred = view
        .panels
        .adjustment_position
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
        .id("adjustment-popover")
        .gap_0()
        .w(width)
        .occlude()
        .overflow_hidden()
        .rounded_md()
        .border_1()
        .border_color(rgb(theme::ACTION_SEPARATOR))
        .bg(rgb(theme::PANEL))
        .child(header(&mut ui, adjustment, pos));
    if !folded {
        let mut controls = row().flex_nowrap().w_full().px_2().py_1().gap_3();
        for &channel in channels {
            controls = controls.child(field(
                &mut ui,
                channel,
                values,
                adjustment.target,
                p.edit.can_cancel,
            ));
        }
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

fn preview_correction(
    view: &mut EditorView,
    target: LayerId,
    epoch: u64,
    update: impl FnOnce(&mut ColorAdjustment),
    cx: &mut Context<EditorView>,
) -> Result<(), &'static str> {
    if view.host.project_epoch() != epoch {
        return Err("편집 대상이 변경되었습니다.");
    }
    let projection = view.host.snapshot();
    let draft = projection
        .edit
        .color_adjustment
        .filter(|draft| draft.target == target)
        .ok_or("색 조정이 종료되었습니다.")?;
    if let Some(PendingPreview::Correction {
        epoch: expected,
        target: layer,
        requested,
        intent,
        ..
    }) = &mut view.panels.pending_preview
    {
        if *expected != epoch || *layer != target {
            return Err("편집 대상이 변경되었습니다.");
        }
        if *intent == CorrectionIntent::Cancel {
            return Ok(());
        }
        let previous = *requested;
        update(requested);
        if *requested != previous {
            *intent = CorrectionIntent::Preview;
            cx.notify();
        }
        return Ok(());
    }
    let mut values = draft.adjustment;
    update(&mut values);
    if values != draft.adjustment || !draft.can_commit {
        submit_correction(
            view,
            projection.revision,
            &draft,
            values,
            CorrectionIntent::Preview,
            cx,
        );
    }
    Ok(())
}

pub(super) fn submit_correction(
    view: &mut EditorView,
    revision: Revision,
    draft: &ColorAdjustmentProjection,
    values: ColorAdjustment,
    intent: CorrectionIntent,
    cx: &mut Context<EditorView>,
) {
    view.send_at(
        revision,
        EditorCommand::Edit(EditCommand::ColorAdjustment(
            ColorAdjustmentCommand::Preview(values),
        )),
        cx,
    );
    if view.notice.is_none() {
        view.panels.failed_preview = false;
        view.panels.pending_preview = Some(PendingPreview::Correction {
            epoch: view.epoch,
            target: draft.target,
            generation: draft.generation,
            sent: values,
            requested: values,
            intent,
        });
    } else {
        cancel_pending_preview(view);
    }
}
