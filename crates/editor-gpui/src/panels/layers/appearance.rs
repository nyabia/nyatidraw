use super::*;
use std::fmt::Write as _;

pub(super) const BLEND_MODES: [(&str, LayerBlendMode); 5] = [
    ("일반", LayerBlendMode::Normal),
    ("곱하기", LayerBlendMode::Multiply),
    ("스크린", LayerBlendMode::Screen),
    ("더하기", LayerBlendMode::Add),
    ("오버레이", LayerBlendMode::Overlay),
];

pub(super) fn blend_name(mode: LayerBlendMode) -> &'static str {
    BLEND_MODES
        .iter()
        .find(|(_, value)| *value == mode)
        .map_or("일반", |(name, _)| *name)
}

pub(super) fn layer_status(
    p: &UiProjection,
    layer: &LayerProjection,
    selected_group: bool,
) -> String {
    let opacity = artwork::percent(layer.opacity_u16);
    let mut status = match layer.id {
        LayerTreeNodeId::Group(_) if selected_group => format!("그룹 설정 · {opacity}%"),
        LayerTreeNodeId::Group(_) => format!("그룹 · {opacity}%"),
        LayerTreeNodeId::Raster(_) => format!("{opacity}%"),
    };
    for (on, name) in [
        (p.solo_node == Some(layer.id), "단독"),
        (layer.locked, "잠금"),
        (layer.reference, "참조"),
        (layer.alpha_locked, "알파 잠금"),
        (layer.clip_to_below, "클리핑"),
        (
            layer.color_effect.is_some_and(|effect| effect.enabled),
            "색상화",
        ),
        (
            layer.blend_mode != LayerBlendMode::Normal,
            blend_name(layer.blend_mode),
        ),
        (layer.mask.is_some_and(|mask| !mask.enabled), "마스크 꺼짐"),
    ] {
        if on {
            let _ = write!(status, " · {name}");
        }
    }
    status
}

pub(super) fn style_toggles(
    layer: &LayerProjection,
) -> impl Iterator<Item = (&'static str, LayerCommand, bool)> {
    let clip = (
        "클리핑",
        LayerCommand::SetClipToBelow {
            node: layer.id,
            clip_to_below: !layer.clip_to_below,
        },
        layer.clip_to_below,
    );
    let raster = if let LayerTreeNodeId::Raster(id) = layer.id {
        let color_enabled = layer.color_effect.is_some_and(|effect| effect.enabled);
        Some([
            (
                "잠금",
                LayerCommand::SetLocked {
                    layer: id,
                    locked: !layer.locked,
                },
                layer.locked,
            ),
            (
                "알파 잠금",
                LayerCommand::SetAlphaLocked {
                    layer: id,
                    alpha_locked: !layer.alpha_locked,
                },
                layer.alpha_locked,
            ),
            (
                "참조",
                LayerCommand::SetReference {
                    layer: id,
                    reference: !layer.reference,
                },
                layer.reference,
            ),
            (
                "색상화",
                LayerCommand::SetColorEffect {
                    layer: id,
                    effect: Some(LayerColorEffect {
                        enabled: !color_enabled,
                        ..layer.color_effect.unwrap_or_default()
                    }),
                },
                color_enabled,
            ),
        ])
    } else {
        None
    };
    std::iter::once(clip).chain(raster.into_iter().flatten())
}

pub(super) fn editing_commands(
    p: &UiProjection,
    layer: &LayerProjection,
) -> (LayerCommand, Option<LayerCommand>, Option<LayerCommand>) {
    let duplicate = match layer.id {
        LayerTreeNodeId::Raster(id) => LayerCommand::DuplicateRaster(id),
        LayerTreeNodeId::Group(id) => LayerCommand::DuplicateGroup(id),
    };
    let move_to = |index| LayerCommand::Reorder {
        node: layer.id,
        new_parent: layer.parent,
        index,
    };
    let up = p
        .layers
        .iter()
        .any(|node| node.parent == layer.parent && node.index == layer.index + 1)
        .then(|| move_to(layer.index + 1));
    let down = layer.index.checked_sub(1).map(move_to);
    (duplicate, up, down)
}

pub(super) fn editing_buttons(ui: &PanelUi, p: &UiProjection, layer: &LayerProjection) -> Div {
    let enabled = !busy(p);
    let (duplicate, up, down) = editing_commands(p, layer);
    let command = |command: Option<LayerCommand>, label, symbol| {
        let button = command.map_or_else(
            || compact_ghost_button(label).disabled(true),
            |command| ui.command_button(label, EditorCommand::Layer(command), enabled),
        );
        action_face(button)
            .w(px(28.))
            .p_0()
            .tooltip(label)
            .accessibility_label(label)
            .child(symbol)
    };
    row()
        .flex_nowrap()
        .gap(px(3.))
        .child(
            action_face(ui.command_button("복제", EditorCommand::Layer(duplicate), enabled))
                .w(px(28.))
                .p_0()
                .tooltip("복제")
                .accessibility_label("복제")
                .child(icon(IconName::Copy)),
        )
        .child(command(up, "위로 이동", "↑"))
        .child(command(down, "아래로 이동", "↓"))
}

pub(super) fn style_actions(ui: &mut PanelUi, p: &UiProjection, layer: &LayerProjection) -> Div {
    let enabled = !busy(p);
    let count = style_toggles(layer).count();
    let max_columns = (((ui.panel_width + 4.) / 76.) as usize).clamp(1, count);
    let columns = count.div_ceil(count.div_ceil(max_columns));
    let mut toggles = style_toggles(layer).peekable();
    let mut grid = column().gap_1().id("layer-style-toggles");
    while toggles.peek().is_some() {
        grid = grid.child(
            row()
                .flex_nowrap()
                .children(
                    toggles
                        .by_ref()
                        .take(columns)
                        .map(|(label, command, checked)| {
                            let command = EditorCommand::Layer(command);
                            let available = enabled && ui.view.host.supports_command(&command);
                            action_face(ui.command_button(label, command, enabled))
                                .flex_1()
                                .min_w_0()
                                .rounded(px(5.))
                                .border_color(rgb(0x747474))
                                .label(label)
                                .tooltip(label)
                                .accessibility_label(label)
                                .selected(checked)
                                .toggled(checked)
                                .when(checked, |b| {
                                    b.bg(rgb(theme::ACTIVE_PANEL))
                                        .border_color(rgb(theme::ACTIVE_TAB_LINE))
                                        .text_color(rgb(theme::FOREGROUND))
                                })
                                .when(ui.view.compact_workspace, |b| b.min_h(px(36.)))
                                .when(!available, |b| b.opacity(0.52))
                        }),
                ),
        );
    }
    let mut display = column().gap_1().child(grid);
    if let (LayerTreeNodeId::Raster(id), Some(effect)) = (layer.id, layer.color_effect)
        && effect.enabled
    {
        display = display.child(row().children([
            effect_color(ui, p, id, effect.dark_rgb, true),
            effect_color(ui, p, id, effect.light_rgb, false),
        ]));
    }
    display
}

fn effect_color(
    ui: &mut PanelUi,
    p: &UiProjection,
    layer: LayerId,
    [r, g, b]: [u8; 3],
    dark: bool,
) -> Div {
    let label = if dark { "어두운 색" } else { "밝은 색" };
    let [fg_r, fg_g, fg_b, _] = p.brush_color;
    let read_effect = move |p: &UiProjection| {
        p.layers
            .iter()
            .find(|entry| entry.id == LayerTreeNodeId::Raster(layer))
            .and_then(|entry| entry.color_effect)
            .filter(|effect| effect.enabled)
    };
    let command = move |mut effect: LayerColorEffect, color| {
        if dark {
            effect.dark_rgb = color;
        } else {
            effect.light_rgb = color;
        }
        EditorCommand::Layer(LayerCommand::SetColorEffect {
            layer,
            effect: Some(effect),
        })
    };
    let effect = read_effect(p).expect("the displayed layer effect is enabled");
    let use_foreground = command(effect, [fg_r, fg_g, fg_b]);
    let enabled = !busy(p) && ui.view.host.supports_command(&use_foreground);
    let editor = ui.field_input(
        label,
        format!("{layer:?}"),
        format!("#{r:02X}{g:02X}{b:02X}"),
        enabled,
        true,
        move |view, value, cx| {
            let text = value.trim().trim_start_matches('#');
            let color = (text.len() == 6)
                .then(|| u32::from_str_radix(text, 16).ok())
                .flatten()
                .ok_or("색상을 #RRGGBB 형식으로 입력하세요.")?;
            let p = view.host.snapshot();
            if let Some(effect) = read_effect(&p).filter(|_| !busy(&p)) {
                let [_, r, g, b] = color.to_be_bytes();
                view.send_at(p.revision, command(effect, [r, g, b]), cx);
            }
            Ok(())
        },
    );
    let swatch = div()
        .size(px(14.))
        .flex_shrink_0()
        .border_1()
        .border_color(rgb(0x999999))
        .bg(rgba(u32::from_be_bytes([r, g, b, 255])));
    let tip = format!("{label}에 전경색 적용");
    // Resolve the other color again after a sibling input commits on blur.
    let use_foreground = compact_ghost_button(if dark {
        "dark-from-foreground"
    } else {
        "light-from-foreground"
    })
    .w(px(20.))
    .p_0()
    .accessibility_label(tip.clone())
    .tooltip(tip)
    .disabled(!enabled)
    .child(icon(IconName::Pipette))
    .on_click(ui.cx.listener(move |view, _, window, cx| {
        let p = view.host.snapshot();
        if let Some(effect) = read_effect(&p).filter(|_| !busy(&p)) {
            let [r, g, b, _] = p.brush_color;
            window.focus(&view.focus, cx);
            view.send_at(p.revision, command(effect, [r, g, b]), cx);
        }
    }));
    column().gap_0().child(ui.heading(label)).child(
        row()
            .flex_nowrap()
            .child(swatch)
            .child(editor.w(px(66.)).h(px(23.)))
            .child(use_foreground),
    )
}
