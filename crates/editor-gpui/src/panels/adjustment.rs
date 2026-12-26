use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AdjustmentMode {
    #[default]
    Hue,
    Brightness,
    Blur,
}

impl AdjustmentMode {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Hue => "색조·채도·명도",
            Self::Brightness => "밝기·대비",
            Self::Blur => "블러",
        }
    }

    pub(super) fn width(self) -> f32 {
        (self.channels().len() as f32 * 204.).max(356.)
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
        self.panels.overlay = Default::default();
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

pub(super) fn reset_button(ui: &PanelUi, target: LayerId) -> Button {
    let epoch = ui.view.epoch;
    let enabled = ui.view.projection.edit.can_cancel;
    crate::controls::ribbon_button(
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
    }))
}

pub(super) fn controls(ui: &mut PanelUi, adjustment: &ColorAdjustmentProjection) -> Div {
    let values = match ui.view.panels.pending_preview {
        Some(PendingPreview::Correction {
            target, requested, ..
        }) if target == adjustment.target => requested,
        _ => adjustment.adjustment,
    };
    let enabled = ui.view.projection.edit.can_cancel;
    let mut controls = row().flex_nowrap().w_full().px_2().py_1().gap_3();
    for &channel in ui.view.panels.adjustment_mode.channels() {
        controls = controls.child(field(ui, channel, values, adjustment.target, enabled));
    }
    controls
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
