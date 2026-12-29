use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AdjustmentMode {
    #[default]
    Hue,
    Brightness,
    Levels,
    Balance,
    Grayscale,
    Negative,
    GradientMap,
    Threshold,
    Posterize,
    Blur,
    Sharpen,
    Noise,
    Mosaic,
    PixelOutline,
}

impl AdjustmentMode {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Hue => "색조·채도·명도",
            Self::Brightness => "밝기·대비",
            Self::Levels => "레벨",
            Self::Balance => "색 균형",
            Self::Grayscale => "흑백",
            Self::Negative => "색 반전",
            Self::GradientMap => "그라디언트 맵",
            Self::Threshold => "이진화",
            Self::Posterize => "포스터화",
            Self::Blur => "블러",
            Self::Sharpen => "선명하게",
            Self::Noise => "노이즈",
            Self::Mosaic => "모자이크",
            Self::PixelOutline => "픽셀 외곽선",
        }
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            Self::Hue => IconName::Palette,
            Self::Brightness => IconName::Contrast,
            Self::Levels => IconName::ChartColumn,
            Self::Balance => IconName::SlidersVertical,
            Self::Grayscale => IconName::DropletOff,
            Self::Negative => IconName::SunMoon,
            Self::GradientMap => IconName::Rainbow,
            Self::Threshold => IconName::Binary,
            Self::Posterize => IconName::SwatchBook,
            Self::Blur => IconName::Droplets,
            Self::Sharpen => IconName::Focus,
            Self::Noise => IconName::Dices,
            Self::Mosaic => IconName::Grid3x3,
            Self::PixelOutline => IconName::Frame,
        }
    }

    pub(super) fn width(self) -> f32 {
        (self.channels().len() as f32 * 204. + if self == Self::PixelOutline { 64. } else { 0. })
            .max(356.)
    }

    fn channels(self) -> &'static [Channel] {
        use Channel::*;
        match self {
            Self::Hue => &[Hue, Saturation, Value],
            Self::Brightness => &[Brightness, Contrast],
            Self::Levels => &[Black, White, Gamma],
            Self::Balance => &[Red, Green, Blue],
            Self::Grayscale | Self::Negative | Self::GradientMap => &[Amount],
            Self::Threshold => &[Cutoff, Amount],
            Self::Posterize => &[Steps, Amount],
            Self::Blur => &[Radius],
            Self::Sharpen => &[Detail, Amount],
            Self::Noise => &[Grain, Amount],
            Self::Mosaic => &[Block, Amount],
            Self::PixelOutline => &[Width, Amount],
        }
    }

    fn initial(self, p: &UiProjection) -> ImageFilter {
        let rgb = |[r, g, b, _]: [u8; 4]| [r, g, b];
        let foreground = rgb(p.brush_color);
        let background = rgb(p.background_color);
        match self {
            Self::Hue | Self::Brightness | Self::Blur => ImageFilter::None,
            Self::Levels => ImageFilter::Levels {
                black: 0,
                white: 255,
                gamma_percent: 100,
            },
            Self::Balance => ImageFilter::Balance {
                red: 0,
                green: 0,
                blue: 0,
            },
            Self::Grayscale => ImageFilter::Grayscale { amount: 100 },
            Self::Negative => ImageFilter::Invert { amount: 100 },
            Self::GradientMap => ImageFilter::GradientMap {
                shadows: foreground,
                lights: background,
                amount: 100,
            },
            Self::Threshold => ImageFilter::Threshold {
                cutoff: 128,
                amount: 100,
            },
            Self::Posterize => ImageFilter::Posterize {
                steps: 5,
                amount: 100,
            },
            Self::Sharpen => ImageFilter::Sharpen {
                radius: 2,
                amount: 80,
            },
            Self::Noise => ImageFilter::Noise {
                scale: 1,
                amount: 16,
            },
            Self::Mosaic => ImageFilter::Mosaic {
                block: 8,
                amount: 100,
            },
            Self::PixelOutline => ImageFilter::PixelOutline {
                width: 2,
                color: foreground,
                amount: 100,
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Channel {
    Hue,
    Saturation,
    Value,
    Brightness,
    Contrast,
    Black,
    White,
    Gamma,
    Red,
    Green,
    Blue,
    Amount,
    Cutoff,
    Steps,
    Radius,
    Detail,
    Grain,
    Block,
    Width,
}

type FieldSpec = (&'static str, i32, RangeInclusive<i32>, &'static str);

fn parameter<T: Copy + Into<i32> + TryFrom<i32>>(
    input: Option<i32>,
    target: &mut T,
    label: &'static str,
    range: RangeInclusive<i32>,
    unit: &'static str,
) -> Option<FieldSpec> {
    if let Some(value) = input {
        *target = T::try_from(value.clamp(*range.start(), *range.end())).ok()?;
    }
    Some((label, (*target).into(), range, unit))
}

impl Channel {
    fn bind(self, v: &mut ColorAdjustment, input: Option<i32>) -> Option<FieldSpec> {
        use ImageFilter as F;
        match (self, &mut v.filter) {
            (Self::Hue, _) => parameter(input, &mut v.hue_degrees, "색조", -180..=180, "°"),
            (Self::Saturation, _) => {
                parameter(input, &mut v.saturation_percent, "채도", -100..=100, "%")
            }
            (Self::Value, _) => parameter(input, &mut v.value_percent, "명도", -100..=100, "%"),
            (Self::Brightness, _) => {
                parameter(input, &mut v.brightness_percent, "밝기", -100..=100, "%")
            }
            (Self::Contrast, _) => {
                parameter(input, &mut v.contrast_percent, "대비", -100..=100, "%")
            }
            (Self::Radius, _) => parameter(
                input,
                &mut v.blur_radius_px,
                "반경",
                0..=i32::from(ColorAdjustment::MAX_BLUR_RADIUS_PX),
                "px",
            ),
            (Self::Black, F::Levels { black, white, .. }) => {
                parameter(input, black, "검은점", 0..=i32::from(*white) - 1, "")
            }
            (Self::White, F::Levels { black, white, .. }) => {
                parameter(input, white, "흰점", i32::from(*black) + 1..=255, "")
            }
            (Self::Gamma, F::Levels { gamma_percent, .. }) => {
                parameter(input, gamma_percent, "감마", 10..=300, "%")
            }
            (Self::Red, F::Balance { red, .. }) => parameter(input, red, "빨강", -100..=100, "%"),
            (Self::Green, F::Balance { green, .. }) => {
                parameter(input, green, "초록", -100..=100, "%")
            }
            (Self::Blue, F::Balance { blue, .. }) => {
                parameter(input, blue, "파랑", -100..=100, "%")
            }
            (Self::Cutoff, F::Threshold { cutoff, .. }) => {
                parameter(input, cutoff, "경계값", 0..=255, "")
            }
            (Self::Steps, F::Posterize { steps, .. }) => {
                parameter(input, steps, "채널당 단계", 2..=64, "")
            }
            (Self::Grain, F::Noise { scale, .. }) => {
                parameter(input, scale, "입자 크기", 1..=16, "px")
            }
            (Self::Block, F::Mosaic { block, .. }) => {
                parameter(input, block, "블록 크기", 2..=64, "px")
            }
            (Self::Detail, F::Sharpen { radius, .. }) => {
                parameter(input, radius, "반경", 1..=16, "px")
            }
            (Self::Width, F::PixelOutline { width, .. }) => {
                parameter(input, width, "두께", 1..=16, "px")
            }
            (Self::Amount, F::Sharpen { amount, .. }) => {
                parameter(input, amount, "강도", 0..=300, "%")
            }
            (
                Self::Amount,
                F::Noise { amount, .. }
                | F::Grayscale { amount }
                | F::Invert { amount }
                | F::Threshold { amount, .. }
                | F::Posterize { amount, .. }
                | F::GradientMap { amount, .. }
                | F::Mosaic { amount, .. }
                | F::PixelOutline { amount, .. },
            ) => parameter(input, amount, "강도", 0..=100, "%"),
            _ => None,
        }
    }

    fn set(self, values: &mut ColorAdjustment, value: i32) {
        self.bind(values, Some(value));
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
        let filter = mode.initial(&self.projection);
        self.panels.next_filter =
            (filter != ImageFilter::None).then_some((self.epoch, layer, filter));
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
    let Some((label, value, range, unit)) = channel.bind(&mut { values }, None) else {
        return div();
    };
    let allowed = range.clone();
    let enabled = enabled && range.start() != range.end();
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
                if channel == Channel::Block && ![2, 4, 8, 16, 32, 64].contains(&number) {
                    return Err("블록 크기는 2, 4, 8, 16, 32, 64px 중 하나를 입력하세요.");
                }
                preview_correction(view, target, epoch, |v| channel.set(v, number), cx)
            },
        )
        .w(px(64.))
        .suffix(unit)
        .text_right();
    let input = ui.view.pen_native(input);
    let (value, range) = if channel == Channel::Block {
        (value.ilog2() as i32, 1..=6)
    } else if range.start() == range.end() {
        (value, value..=value + 1)
    } else {
        (value, range)
    };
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
            let n = if channel == Channel::Block {
                1 << n.clamp(1, 6)
            } else {
                n
            };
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
        let filter = view.panels.initial_filter;
        let _ = preview_correction(
            view,
            target,
            epoch,
            |v| {
                *v = ColorAdjustment {
                    filter,
                    ..Default::default()
                };
                Channel::Amount.set(v, 0);
            },
            cx,
        );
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
    if let Some(colors) = filter_colors(ui, adjustment.target, values.filter, enabled) {
        controls = controls.child(colors);
    }
    for &channel in ui.view.panels.adjustment_mode.channels() {
        controls = controls.child(field(ui, channel, values, adjustment.target, enabled));
    }
    controls
}

fn filter_colors(
    ui: &PanelUi,
    target: LayerId,
    filter: ImageFilter,
    enabled: bool,
) -> Option<Button> {
    let epoch = ui.view.epoch;
    let swatch = |[r, g, b]: [u8; 3]| {
        div()
            .size(px(22.))
            .rounded_sm()
            .bg(rgba(u32::from_be_bytes([r, g, b, 255])))
    };
    let (button, label) = match filter {
        ImageFilter::GradientMap {
            shadows, lights, ..
        } => (
            compact_button("map-colors")
                .child(swatch(shadows))
                .children(editor_icon(IconName::ArrowLeftRight).map(|icon| icon.size(px(14.))))
                .child(swatch(lights)),
            "어두운 색과 밝은 색 맞바꾸기",
        ),
        ImageFilter::PixelOutline { color, .. } => (
            compact_button("outline-color").child(swatch(color)),
            "외곽선에 전경색과 배경색 번갈아 사용",
        ),
        _ => return None,
    };
    Some(
        button
            .accessibility_label(label)
            .tooltip(label)
            .disabled(!enabled)
            .on_click(ui.cx.listener(move |view, _, window, cx| {
                window.focus(&view.focus, cx);
                let rgb = |[r, g, b, _]: [u8; 4]| [r, g, b];
                let fg = rgb(view.projection.brush_color);
                let bg = rgb(view.projection.background_color);
                let _ = preview_correction(
                    view,
                    target,
                    epoch,
                    |v| match &mut v.filter {
                        ImageFilter::GradientMap {
                            shadows, lights, ..
                        } => std::mem::swap(shadows, lights),
                        ImageFilter::PixelOutline { color, .. } => {
                            *color = if *color == fg { bg } else { fg }
                        }
                        _ => {}
                    },
                    cx,
                );
            })),
    )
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
