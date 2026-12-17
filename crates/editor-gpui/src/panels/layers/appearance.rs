use super::*;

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

const CLIPPING_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M5 4h13v6H5zM5 14h13v6H5z"/><path d="M2 7v10h6m-3-3 3 3-3 3"/></g></svg>"#;
const ALPHA_LOCK_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 10V7a4 4 0 0 1 8 0v3"/><rect x="2" y="10" width="12" height="11" rx="2"/><path d="M8 15v2M21 14c-5-5-9 8-3 7 4-1 3-9 4-9l-1 9h2"/></g></svg>"#;
const LIGHTHOUSE_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m8 7 4-4 4 4H8ZM9 7v4h6V7M9 11 7 21h10l-2-10M6 21h12M9 15h6M8 18h8M2 7l4 1M2 12l4-2M22 7l-4 1M22 12l-4-2"/></g></svg>"#;
const WHITE_BACKGROUND_ICON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="white" fill-rule="evenodd" d="M3 3h18v18H3zM11 7h2v4h4v2h-4v4h-2v-4H7v-2h4z"/></svg>"#;

fn custom_icon(data: &'static [u8]) -> Svg {
    svg()
        .data(data)
        .size(px(16.))
        .text_color(rgb(theme::FOREGROUND))
}

pub(super) fn white_background_icon() -> Svg {
    custom_icon(WHITE_BACKGROUND_ICON).text_color(white())
}

fn style_icon(label: &str) -> AnyElement {
    match label {
        "클리핑" => custom_icon(CLIPPING_ICON).into_any_element(),
        "잠금" => icon(IconName::Lock).size_4().into_any_element(),
        "알파 잠금" => custom_icon(ALPHA_LOCK_ICON).into_any_element(),
        "참조" => custom_icon(LIGHTHOUSE_ICON).into_any_element(),
        "색상화" => icon(IconName::Palette).size_4().into_any_element(),
        _ => unreachable!(),
    }
}

pub(super) fn layer_status(p: &UiProjection, layer: &LayerProjection, selected_group: bool) -> Div {
    let opacity = artwork::percent(layer.opacity_u16);
    let status = match layer.id {
        LayerTreeNodeId::Group(_) if selected_group => format!("그룹 설정 · {opacity}%"),
        LayerTreeNodeId::Group(_) => format!("그룹 · {opacity}%"),
        LayerTreeNodeId::Raster(_) => format!("{opacity}%"),
    };
    row()
        .gap(px(2.))
        .child(status)
        .children(
            style_toggles(layer)
                .filter(|(_, _, checked)| *checked)
                .map(|(label, _, _)| style_icon(label)),
        )
        .when(p.solo_node == Some(layer.id), |d| d.child("단독"))
        .when(layer.blend_mode != LayerBlendMode::Normal, |d| {
            d.child(blend_name(layer.blend_mode))
        })
        .when(layer.mask.is_some_and(|mask| !mask.enabled), |d| {
            d.child("마스크 꺼짐")
        })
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
            .w(px(24.))
            .flex_shrink_0()
            .p_0()
            .tooltip(label)
            .accessibility_label(label)
            .child(icon(symbol))
    };
    row()
        .flex_nowrap()
        .gap(px(2.))
        .child(command(up, "위로 이동", IconName::ArrowUp))
        .child(command(down, "아래로 이동", IconName::ArrowDown))
        .child(crate::controls::separator(true))
        .child(command(Some(duplicate), "복제", IconName::Copy))
}

pub(super) fn style_actions(ui: &mut PanelUi, p: &UiProjection, layer: &LayerProjection) -> Div {
    let enabled = !busy(p);
    let grid = row()
        .flex_nowrap()
        .gap(px(2.))
        .children(style_toggles(layer).map(|(label, command, checked)| {
            let command = EditorCommand::Layer(command);
            let available = enabled && ui.view.host.supports_command(&command);
            action_face(ui.command_button(label, command, enabled))
                .flex_1()
                .min_w_0()
                .p_0()
                .rounded(px(5.))
                .border_color(rgb(0x747474))
                .child(style_icon(label))
                .tooltip(label)
                .accessibility_label(label)
                .selected(checked)
                .toggled(checked)
                .when(checked, |b| {
                    b.bg(rgb(theme::ACTIVE_PANEL))
                        .border_color(rgb(theme::ACTIVE_TAB_LINE))
                        .text_color(rgb(theme::FOREGROUND))
                })
                .when(!available, |b| b.opacity(0.52))
        }));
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
