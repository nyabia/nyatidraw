use super::*;
use gpui_kit::component::{
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
};

const TOOLS: [(ToolCommand, &str, IconName, &str, &str); 14] = [
    (
        ToolCommand::Select(DrawingTool::MoveArtwork),
        "그림 이동",
        IconName::Move,
        "G",
        "그림 이동 (G) · 그림 픽셀 이동",
    ),
    (
        ToolCommand::Select(DrawingTool::Move),
        "화면 이동",
        IconName::Hand,
        "G",
        "화면 이동 (G) · 보기 이동",
    ),
    (
        ToolCommand::Select(DrawingTool::MoveSelection),
        "자유 변형",
        IconName::Scaling,
        "G",
        "자유 변형 (G) · 선택 영역 또는 레이어 변형",
    ),
    (
        ToolCommand::Select(DrawingTool::Wand),
        "마법봉",
        IconName::Wand,
        "G",
        "마법봉 (G) · 색이 연결된 영역 선택",
    ),
    (
        ToolCommand::Select(DrawingTool::Lasso),
        "올가미",
        IconName::Lasso,
        "G",
        "올가미 (G) · 영역을 둘러싸서 선택",
    ),
    (
        ToolCommand::Select(DrawingTool::RectangleSelection),
        "사각형 선택",
        IconName::SquareDashed,
        "G",
        "사각형 선택 (G) · 끌어서 영역 선택",
    ),
    (
        ToolCommand::Select(DrawingTool::Pencil),
        "연필",
        IconName::Pencil,
        "B",
        "연필 (B) · 필압으로 연필선 그리기",
    ),
    crate::quick_tools::TOOLS[0],
    crate::quick_tools::TOOLS[1],
    (
        ToolCommand::SelectSmudge,
        "문지르기",
        IconName::Droplets,
        "R",
        "문지르기 (R) · 레이어의 색 밀기 · R로 흐리기 전환",
    ),
    crate::quick_tools::TOOLS[2],
    crate::quick_tools::TOOLS[3],
    (
        ToolCommand::Select(DrawingTool::Gradient),
        "그라데이션",
        IconName::Blend,
        "F",
        "그라데이션 (F) · 끌어서 색 연결",
    ),
    crate::quick_tools::TOOLS[4],
];

pub(super) fn tools(ui: &PanelUi, p: &UiProjection) -> Div {
    let compact = ui.view.compact_workspace;
    let labels = compact && !ui.horizontal_rail && ui.panel_width >= 92.;
    let width = if labels {
        92.
    } else if ui.horizontal_rail {
        38.
    } else {
        ui.panel_width.clamp(30., 38.)
    };
    let first = if compact { 6 } else { 0 };
    let enabled = !p.edit.busy
        && !p.animation.playing
        && p.edit
            .transform
            .as_ref()
            .is_none_or(|draft| draft.can_commit)
        && p.edit.color_adjustment.is_none();
    let wet = p.drawing_tool == DrawingTool::Brush && p.brush_settings.mode.is_wet();
    div()
        .flex()
        .flex_row()
        .items_center()
        .when(ui.horizontal_rail, |d| d.flex_nowrap())
        .when(!ui.horizontal_rail, |d| {
            d.w_full().min_w_0().flex_wrap().justify_center()
        })
        .gap(px(3.))
        .children(TOOLS[first..].iter().chain(&TOOLS[..first]).map(
            |&(command, label, icon, key, help)| {
                let selected = match command {
                    ToolCommand::SelectSmudge => wet,
                    ToolCommand::Select(tool) => p.drawing_tool == tool && !wet,
                    _ => false,
                };
                let button = ui
                    .command_button(label, EditorCommand::Tool(command), enabled)
                    .selected(selected)
                    .toggled(selected)
                    .tooltip(help)
                    .w(px(width))
                    .h(px(if compact { 44. } else { 36. }))
                    .flex_shrink_0()
                    .px_0()
                    .py_0()
                    .accessibility_label(label);
                if labels {
                    return button.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .text_size(px(12.))
                            .children(editor_icon(icon).map(|icon| icon.size(px(14.))))
                            .child(label),
                    );
                }
                match editor_icon(icon) {
                    Some(icon) => button.child(
                        div()
                            .relative()
                            .flex()
                            .justify_center()
                            .items_center()
                            .w(px(width.min(32.)))
                            .h(px(30.))
                            .child(icon.size(px(21.)))
                            .child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .right_0()
                                    .bg(rgb(0x454545))
                                    .text_color(rgb(theme::FOREGROUND))
                                    .text_size(px(10.))
                                    .line_height(px(12.))
                                    .px(px(2.))
                                    .child(key),
                            ),
                    ),
                    _ => button.label(label),
                }
            },
        ))
}

pub(super) fn sizes(ui: &PanelUi, p: &UiProjection) -> Div {
    const PRESETS: [u16; 23] = [
        10, 20, 30, 50, 80, 100, 150, 200, 300, 400, 800, 1200, 1400, 1600, 2000, 2500, 3000, 4000,
        5000, 8000, 12000, 16000, 20000,
    ];

    let compact = ui.view.compact_workspace;
    let horizontal = ui.horizontal_rail;
    let width = if horizontal {
        50.
    } else {
        let room = ui.panel_width.max(50.) + 3.;
        let columns = (room / 53.).floor().max(1.);
        (room / columns - 3.).floor().min(76.)
    };
    let flow = || {
        row()
            .gap(px(3.))
            .flex_shrink_0()
            .when(horizontal, |d| d.flex_nowrap())
            .when(!horizontal, |d| d.w_full().justify_center())
    };
    let size_button = |size: u16, recent: bool| {
        let value = f32::from(size) / 10.;
        let diameter = 3. + value.ln_1p() * 1.6;
        let label = if recent {
            format!("최근 브러시 크기 {value} px")
        } else {
            format!("브러시 크기 {value} px")
        };
        let selected = size == p.brush_size_tenths;
        ui.command_button(
            (
                if recent {
                    "recent-brush-size"
                } else {
                    "brush-size"
                },
                usize::from(size),
            ),
            EditorCommand::Tool(ToolCommand::SetSizeTenths(size)),
            true,
        )
        .selected(selected)
        .toggled(selected)
        .w(px(width))
        .h(px(if compact { 44. } else { 34. }))
        .flex_shrink_0()
        .p_0()
        .when(selected, |b| {
            b.border_1().border_color(rgb(theme::ACTIVE_TAB_LINE))
        })
        .accessibility_label(label.clone())
        .tooltip(label)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .h(px(17.))
                        .flex()
                        .items_center()
                        .child(div().size(px(diameter)).rounded_full().bg(rgb(0xe9e9e9))),
                )
                .child(
                    div()
                        .text_color(rgb(theme::FOREGROUND))
                        .text_size(px(11.))
                        .line_height(px(13.))
                        .whitespace_nowrap()
                        .child(value.to_string()),
                ),
        )
    };
    let limit = p.drawing_tool.max_size_tenths();
    panel_rail(ui)
        .gap(px(7.))
        .child(ui.heading("최근").flex_shrink_0())
        .child(
            flow().children(
                p.recent_brush_sizes
                    .iter()
                    .copied()
                    .filter(|&size| size <= limit)
                    .take(4)
                    .map(Some)
                    .chain(std::iter::repeat(None))
                    .take(4)
                    .enumerate()
                    .map(|(index, size)| {
                        if let Some(size) = size {
                            return size_button(size, true);
                        }
                        compact_ghost_button(("recent-size-placeholder", index))
                            .w(px(width))
                            .h(px(if compact { 44. } else { 34. }))
                            .p_0()
                            .flex_shrink_0()
                            .border_1()
                            .border_color(rgb(0x727272))
                            .label("—")
                            .accessibility_label("최근 크기 빈 자리")
                            .tooltip("최근 크기 빈 자리")
                            .disabled(true)
                    }),
            ),
        )
        .child(
            div()
                .flex_shrink_0()
                .bg(rgb(0xa0a0a0))
                .when(horizontal, |r| r.w(px(1.)).h(px(ui.panel_height.min(30.))))
                .when(!horizontal, |r| r.h(px(1.)).w_full()),
        )
        .child(
            flow().children(
                PRESETS
                    .into_iter()
                    .take_while(|&size| size <= limit)
                    .map(|size| size_button(size, false)),
            ),
        )
}

fn preset_tile_width(ui: &PanelUi) -> f32 {
    if ui.horizontal_rail {
        return 96.;
    }
    let width = ui.panel_width.max(52.);
    let columns = ((width + 4.) / 85.).floor().max(1.);
    ((width - (columns - 1.) * 4.) / columns).max(52.)
}

fn preset_sample(ui: &mut PanelUi, p: &UiProjection, mut values: BrushPresetValues) -> Option<Img> {
    values.size_tenths = values.size_tenths.clamp(60, 260);
    let mut projection = UiProjection::empty();
    projection.brush_color = p.brush_color;
    projection.drawing_tool = values.tool;
    projection.pencil_template = values.pencil_template;
    projection.brush_size_tenths = values.size_tenths;
    projection.brush_opacity_u16 = values.opacity_u16;
    projection.brush_settings = values.settings;
    brush_image(ui, &projection)
}

fn brush_image(ui: &mut PanelUi, p: &UiProjection) -> Option<Img> {
    let key = (
        BrushPresetValues::from_projection(p),
        p.brush_color,
        ui.view.host.pressure_preset(),
    );
    let panels = &mut ui.view.panels;
    if let Some((_, image)) = panels
        .preset_samples
        .iter()
        .find(|(cached, _)| *cached == key)
    {
        return image
            .as_ref()
            .map(|img_data| img(img_data.clone()).object_fit(ObjectFit::Contain));
    }
    if panels.pending_samples.len() >= 6 || panels.pending_samples.contains(&key) {
        return None;
    }
    let pending = ui.view.host.brush_preview(p, ui.cx)?;
    panels.pending_samples.push(key);
    if panels.preset_samples.len() >= 256 {
        let (_, image) = panels.preset_samples.remove(0);
        if let Some(image) = image {
            ui.cx.drop_image(image, Some(ui.window));
        }
    }
    ui.cx
        .spawn(async move |view, cx| {
            let image = pending.await.ok().and_then(super::panel_image);
            let _ = view.update(cx, |editor, cx| {
                let panels = &mut editor.panels;
                if let Some(index) = panels.pending_samples.iter().position(|k| *k == key) {
                    panels.pending_samples.swap_remove(index);
                    panels.preset_samples.push((key, image));
                    cx.notify();
                }
            });
        })
        .detach();
    None
}

fn preset_tile(
    ui: &mut PanelUi,
    p: &UiProjection,
    id: impl Into<ElementId>,
    label: &str,
    values: BrushPresetValues,
    command: EditorCommand,
    selected: bool,
) -> Button {
    let width = preset_tile_width(ui);
    let compact = ui.narrow_rail || ui.horizontal_rail;
    let image = preset_sample(ui, p, values);
    ui.command_button(id, command, !busy(p))
        .selected(selected)
        .toggled(selected)
        .accessibility_label(label.to_owned())
        .tooltip(label.to_owned())
        .w(px(width))
        .h(px(if compact { 44. } else { 68. }))
        .flex_shrink_0()
        .p_0()
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .when_some(image, |d, image| {
                    d.child(
                        div()
                            .w_full()
                            .h(px(if compact { 36. } else { 38. }))
                            .bg(rgb(0xf4f4f4))
                            .child(image.size_full()),
                    )
                })
                .when(!compact, |d| {
                    d.child(
                        div()
                            .w_full()
                            .text_size(px(11.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(label.to_owned()),
                    )
                }),
        )
}

fn brush_mode_choices(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let wet = p.brush_settings.mode.is_wet();
    let mut tiles = row()
        .gap(px(4.))
        .when(ui.horizontal_rail, |d| d.flex_nowrap().flex_shrink_0());
    for (mode, id, label) in [
        (BrushMode::Coloring, "coloring-brush", "단단한 원형"),
        (BrushMode::Soft, "soft-brush", "부드러운 원형"),
        (BrushMode::Smudge, "smudge-brush", "문지르기"),
        (BrushMode::Blur, "blur-brush", "흐리기"),
    ] {
        if mode.is_wet() != wet {
            continue;
        }
        let mut values = BrushPresetValues::from_projection(p);
        values.settings.mode = mode;
        values.size_tenths = 160;
        if !wet {
            values.settings.legacy_tip = false;
        }
        tiles = tiles.child(preset_tile(
            ui,
            p,
            id,
            label,
            values,
            EditorCommand::Tool(ToolCommand::SelectBrushMode(mode)),
            p.brush_settings.mode == mode,
        ));
    }
    tiles
}

fn painting_subtools(ui: &mut PanelUi, p: &UiProjection) -> Option<Div> {
    let mut tiles = row()
        .gap(px(4.))
        .when(ui.horizontal_rail, |d| d.flex_nowrap().flex_shrink_0());
    match p.drawing_tool {
        DrawingTool::Pencil => {
            for (template, name) in [
                (PencilTemplate::Mechanical2H, "2H 샤프펜슬"),
                (PencilTemplate::Graphite2B, "2B 연필"),
            ] {
                let mut values = BrushPresetValues::from_projection(p);
                values.pencil_template = template;
                values.settings.legacy_tip = false;
                values.size_tenths = 120;
                tiles = tiles.child(preset_tile(
                    ui,
                    p,
                    name,
                    name,
                    values,
                    EditorCommand::Tool(ToolCommand::SelectPencilTemplate(template)),
                    p.pencil_template == template,
                ));
            }
        }
        DrawingTool::Brush => return Some(brush_mode_choices(ui, p)),
        DrawingTool::Pen => {
            let mut values = BrushPresetValues::from_projection(p);
            values.settings.legacy_tip = false;
            values.size_tenths = 120;
            tiles = tiles.child(preset_tile(
                ui,
                p,
                "잉크 펜",
                "잉크 펜",
                values,
                EditorCommand::Tool(ToolCommand::SelectInkPen),
                !p.brush_settings.legacy_tip,
            ));
        }
        DrawingTool::Eraser => {
            for (soft, label) in [(false, "단단한 지우개"), (true, "부드러운 지우개")]
            {
                let mut values = BrushPresetValues::from_projection(p);
                values.settings.legacy_tip = false;
                values.settings.hardness_u16 = if soft {
                    BrushSettings::SOFT_ERASER_HARDNESS_U16
                } else {
                    u16::MAX
                };
                values.size_tenths = 160;
                tiles = tiles.child(preset_tile(
                    ui,
                    p,
                    label,
                    label,
                    values,
                    EditorCommand::Tool(ToolCommand::SelectEraserTip { soft }),
                    soft == (p.brush_settings.hardness_u16 < u16::MAX),
                ));
            }
        }
        _ => return None,
    }
    Some(tiles)
}

fn tool_label(tool: DrawingTool) -> &'static str {
    TOOLS
        .iter()
        .find(|(command, ..)| *command == ToolCommand::Select(tool))
        .map_or("속성", |(_, name, ..)| *name)
}

pub(super) fn presets(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let mut panel = column().when(ui.horizontal_rail, |d| {
        d.flex_row()
            .flex_nowrap()
            .items_start()
            .gap(px(4.))
            .flex_shrink_0()
    });
    if p.drawing_tool == DrawingTool::Fill {
        return panel.child(source_choices(ui, p, true));
    }
    panel = panel.children(painting_subtools(ui, p));
    let current = BrushPresetValues::from_projection(p);
    if !current.valid() {
        return panel.child(tool_label(p.drawing_tool));
    }
    let managing_list = ui.view.panels.preset_management;
    let matching = || {
        p.brush_presets
            .iter()
            .filter(|preset| preset.values.matches(current))
    };
    let active_name = matching()
        .find(|preset| Some(preset.name) == ui.view.panels.selected_brush_preset)
        .or_else(|| matching().next())
        .map(|preset| preset.name);
    let mut tiles = row()
        .gap(px(4.))
        .when(ui.horizontal_rail, |d| d.flex_nowrap().flex_shrink_0());
    let mut details = column();
    for (index, preset) in p.brush_presets.iter().enumerate() {
        if preset.values.tool != p.drawing_tool
            || (p.drawing_tool == DrawingTool::Brush
                && preset.values.settings.mode.is_wet() != current.settings.mode.is_wet())
        {
            continue;
        }
        let Ok(index) = u8::try_from(index) else {
            break;
        };
        let name = preset.name;
        let managing = ui.view.panels.managed_preset == Some(name);
        let command = EditorCommand::Tool(ToolCommand::ApplyBrushPreset(index));
        let revision = p.revision;
        let tile_width = preset_tile_width(ui);
        let image = preset_sample(ui, p, preset.values);
        let compact = ui.narrow_rail || ui.horizontal_rail;
        tiles = tiles.child(
            column()
                .gap_1()
                .w(px(tile_width))
                .id(("brush-preset", usize::from(index)))
                .child(
                    compact_ghost_button(name.as_str().to_owned())
                        .accessibility_label(name.as_str().to_owned())
                        .tooltip(name.as_str().to_owned())
                        .w_full()
                        .h(px(if compact { 44. } else { 68. }))
                        .p_0()
                        .selected(active_name == Some(name))
                        .disabled(busy(p) || !ui.view.host.supports_command(&command))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .when_some(image, |d, image| {
                                    d.child(
                                        div()
                                            .w_full()
                                            .h(px(if compact { 36. } else { 38. }))
                                            .bg(rgb(0xf4f4f4))
                                            .child(image.size_full()),
                                    )
                                })
                                .when(!compact, |d| {
                                    d.child(
                                        div()
                                            .w_full()
                                            .text_size(px(11.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(name.as_str().to_owned()),
                                    )
                                }),
                        )
                        .on_click(ui.cx.listener(move |v, _, window, cx| {
                            window.focus(&v.focus, cx);
                            v.send_at(revision, command.clone(), cx);
                            if v.notice.is_none() {
                                v.panels.selected_brush_preset = Some(name);
                            }
                        })),
                )
                .when(managing_list, |d| {
                    d.child(
                        compact_ghost_button("manage-preset")
                            .selected(managing)
                            .disabled(!p.brush_presets_writable || busy(p))
                            .child(icon(IconName::Wrench))
                            .accessibility_label("프리셋 관리")
                            .tooltip("프리셋 관리")
                            .on_click(ui.cx.listener(move |v, _, _, cx| {
                                v.panels.managed_preset = (!managing).then_some(name);
                                v.panels.confirm_preset = None;
                                cx.notify();
                            })),
                    )
                }),
        );
        if managing && managing_list {
            let enabled = p.brush_presets_writable && !busy(p);
            details = details.child(ui.field(
                "프리셋 이름 변경 · Enter",
                name.as_str().to_owned(),
                name.as_str().to_owned(),
                enabled,
                move |v, text, cx| {
                    let new_name =
                        BrushPresetName::new(text).ok_or("새 프리셋 이름을 확인하세요.")?;
                    let p = v.host.snapshot();
                    let index = p
                        .brush_presets
                        .iter()
                        .position(|p| p.name == name)
                        .and_then(|n| u8::try_from(n).ok())
                        .ok_or("이 프리셋이 변경되었습니다.")?;
                    v.send_at(
                        p.revision,
                        EditorCommand::Tool(ToolCommand::RenameBrushPreset(index, new_name)),
                        cx,
                    );
                    if v.notice.is_none() {
                        if v.panels.selected_brush_preset == Some(name) {
                            v.panels.selected_brush_preset = Some(new_name);
                        }
                        v.panels.managed_preset = Some(new_name);
                    }
                    Ok(())
                },
            ));
            details = details.child(
                compact_button("rename-preset")
                    .label("이름 변경")
                    .disabled(!enabled)
                    .on_click(ui.cx.listener(|v, _, _, cx| {
                        commit_field(v, "프리셋 이름 변경 · Enter", cx);
                    })),
            );
            if let Some((target, deleting)) =
                ui.view.panels.confirm_preset.filter(|(t, _)| *t == name)
            {
                let command = if deleting {
                    ToolCommand::DeleteBrushPreset(index)
                } else {
                    ToolCommand::UpdateBrushPreset(index)
                };
                details = details.child(
                    row()
                        .child(ui.heading(format!(
                            "{} {}",
                            target.as_str(),
                            if deleting {
                                "삭제할까요?"
                            } else {
                                "현재 설정으로 덮어쓸까요?"
                            }
                        )))
                        .child(
                            compact_button("confirm-preset")
                                .label("확인")
                                .disabled(
                                    !enabled
                                        || !ui
                                            .view
                                            .host
                                            .supports_command(&EditorCommand::Tool(command)),
                                )
                                .on_click(ui.cx.listener(move |v, _, window, cx| {
                                    let p = v.host.snapshot();
                                    if let Some(i) = p
                                        .brush_presets
                                        .iter()
                                        .position(|preset| {
                                            preset.name == target
                                                && preset.values.tool == p.drawing_tool
                                        })
                                        .and_then(|n| u8::try_from(n).ok())
                                    {
                                        v.send_at(
                                            p.revision,
                                            EditorCommand::Tool(if deleting {
                                                ToolCommand::DeleteBrushPreset(i)
                                            } else {
                                                ToolCommand::UpdateBrushPreset(i)
                                            }),
                                            cx,
                                        );
                                    }
                                    v.panels.confirm_preset = None;
                                    window.focus(&v.focus, cx);
                                    cx.notify();
                                })),
                        )
                        .child(compact_button("cancel-preset").label("취소").on_click(
                            ui.cx.listener(|v, _, _, cx| {
                                v.panels.confirm_preset = None;
                                cx.notify();
                            }),
                        )),
                );
            } else {
                details = details.child(row().children(
                    [("현재 설정으로 덮어쓰기", false), ("프리셋 삭제", true)].map(
                        |(label, deleting)| {
                            compact_ghost_button(label)
                                .label(label)
                                .disabled(!enabled)
                                .on_click(ui.cx.listener(move |v, _, _, cx| {
                                    v.panels.confirm_preset = Some((name, deleting));
                                    cx.notify();
                                }))
                        },
                    ),
                ));
            }
        }
    }
    panel = panel.child(tiles).child(details);
    let enabled = p.brush_presets_writable
        && !busy(p)
        && p.brush_presets.len() < BRUSH_PRESETS_MAX
        && ui
            .view
            .host
            .supports_command(&EditorCommand::Tool(ToolCommand::SaveBrushPreset(
                BrushPresetName::new("preset").unwrap(),
            )));
    panel = panel.child(
        compact_ghost_button("toggle-preset-management")
            .child(icon(IconName::Settings))
            .accessibility_label("프리셋 관리")
            .tooltip("프리셋 관리")
            .selected(managing_list)
            .on_click(ui.cx.listener(|v, _, _, cx| {
                v.panels.preset_management = !v.panels.preset_management;
                v.panels.confirm_preset = None;
                v.panels.managed_preset = None;
                cx.notify();
            })),
    );
    if !managing_list {
        return panel;
    }
    let tool = p.drawing_tool;
    let epoch = ui.view.host.project_epoch();
    panel = panel.child(ui.field(
        "새 프리셋 이름 · Enter로 저장",
        format!("{epoch}:{tool:?}"),
        String::new(),
        enabled,
        move |v, text, cx| {
            if v.host.project_epoch() != epoch || v.host.snapshot().drawing_tool != tool {
                return Err("도구가 변경되었습니다.");
            }
            let name =
                BrushPresetName::new(text).ok_or("프리셋 이름을 확인하세요 (최대 96바이트).")?;
            v.send(EditorCommand::Tool(ToolCommand::SaveBrushPreset(name)), cx);
            Ok(())
        },
    ));
    if !p.brush_presets_writable {
        panel = panel.child("읽기 전용 프리셋은 원본을 보존합니다.");
    }
    panel.child(
        compact_button("save-preset")
            .label("새로 저장")
            .disabled(!enabled)
            .on_click(ui.cx.listener(|v, _, _, cx| {
                commit_field(v, "새 프리셋 이름 · Enter로 저장", cx);
            })),
    )
}

fn can_select_brush_mode(p: &UiProjection) -> bool {
    p.drawing_tool == DrawingTool::Brush
        && !p.brush_settings.mode.is_wet()
        && !matches!(p.raster_target, Some(RasterEditTarget::Mask { .. }))
}

fn brush_mode_menu(ui: &PanelUi, p: &UiProjection) -> impl IntoElement {
    let choices = [
        (LayerBlendMode::Normal, "일반"),
        (LayerBlendMode::Multiply, "곱하기"),
        (LayerBlendMode::Screen, "스크린"),
        (LayerBlendMode::Add, "더하기"),
        (LayerBlendMode::Overlay, "오버레이"),
    ];
    let selected = p.brush_blend_mode;
    let name = choices
        .iter()
        .find(|(mode, _)| *mode == selected)
        .unwrap()
        .1;
    let host = ui.view.host.clone();
    let view = ui.cx.weak_entity();
    let revision = p.revision;
    compact_button("brush-mode")
        .h(px(40.))
        .min_w(px(48.))
        .when(!ui.horizontal_rail, |b| b.w_full())
        .px_0()
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .child(div().text_size(px(10.)).child("모드"))
                .child(name),
        )
        .tooltip(name)
        .accessibility_label("브러시 모드")
        .disabled(busy(p))
        .dropdown_menu(move |mut menu, _, cx| {
            host.pen_scroll().block_stock_popup(cx);
            for (mode, label) in choices {
                let cmd = EditorCommand::Tool(ToolCommand::SetBrushBlendMode(mode));
                let target = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(mode == selected)
                        .disabled(!host.supports_command(&cmd))
                        .on_click(move |_, window, cx| {
                            let _ = target.update(cx, |v, cx| {
                                window.focus(&v.focus, cx);
                                v.send_at(revision, cmd.clone(), cx);
                            });
                        }),
                );
            }
            menu
        })
}

fn brush_value_popover(
    ui: &mut PanelUi,
    p: &UiProjection,
    label: &'static str,
    face: String,
    value: i32,
    scale: NumberScale,
    command: impl Fn(i32) -> EditorCommand + Copy + 'static,
) -> Popover {
    let open = ui.view.panels.brush_property_open == Some(label);
    let view = ui.cx.weak_entity();
    let target = NumberTarget::Brush(p.drawing_tool);
    let enabled = !busy(p);
    let trigger = compact_button(format!("brush-value-{label}"))
        .h(px(42.))
        .min_w(px(44.))
        .px_0()
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .child(div().text_size(px(10.)).child(label))
                .child(face),
        )
        .tooltip(label)
        .accessibility_label(label)
        .disabled(!enabled)
        .when(!ui.horizontal_rail, |b| b.w_full());
    Popover::new(format!("brush-value-popup-{label}"))
        .anchor(Anchor::TopLeft)
        .trigger(trigger)
        .open(open)
        .on_open_change(move |open, _, cx| {
            let _ = view.update(cx, |view, cx| {
                if *open || view.panels.brush_property_open == Some(label) {
                    view.panels.brush_property_open = open.then_some(label);
                    cx.notify();
                }
            });
        })
        .p_0()
        .when(open, |popover| {
            let controls = ui.number_slider(label, target, value, scale, enabled, command);
            let surface = div().w(px(230.)).p_2().text_sm().child(controls);
            popover.child(ui.view.measure_menu_surface(ui.view.pen_native(surface)))
        })
}

fn property_strip(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let tool = p.drawing_tool;
    if !BrushPresetValues::from_projection(p).valid() {
        return panel_rail(ui).child(ui.heading(tool_label(tool)));
    }
    let size = f32::from(p.brush_size_tenths) / 10.;
    let opacity = percent(p.brush_opacity_u16);
    let mut panel = panel_rail(ui)
        .when(!ui.horizontal_rail, |d| d.w_full().gap_1())
        .when(can_select_brush_mode(p), |d| {
            d.child(brush_mode_menu(ui, p))
        });
    panel = panel.child(brush_value_popover(
        ui,
        p,
        "크기",
        format!("{size}"),
        p.brush_size_tenths.into(),
        NumberScale::BrushSize(tool),
        |n| EditorCommand::Tool(ToolCommand::SetSizeTenths(n as u16)),
    ));
    panel.child(brush_value_popover(
        ui,
        p,
        "불투명도",
        format!("{opacity}%"),
        opacity,
        NumberScale::Percent { min: 1 },
        |n| EditorCommand::Tool(ToolCommand::SetOpacityU16(ratio(n))),
    ))
}

pub(super) fn properties(ui: &mut PanelUi, p: &UiProjection) -> Div {
    if let Some(adjustment) = &p.edit.color_adjustment {
        return correction(ui, p, adjustment);
    }
    if let Some(transform) = &p.edit.transform {
        return transform_controls(ui, p, transform);
    }
    if is_panel_rail(ui) {
        return property_strip(ui, p);
    }
    let mut panel = match p.drawing_tool {
        DrawingTool::Move => column().child("끌어서 화면 이동"),
        DrawingTool::MoveSelection | DrawingTool::MoveArtwork => {
            let mask = matches!(p.raster_target, Some(RasterEditTarget::Mask { .. }));
            let target = p
                .raster_target
                .map(RasterEditTarget::layer)
                .or(p.active_layer);
            let layer = target.and_then(|id| {
                p.layers
                    .iter()
                    .find(|l| l.id == LayerTreeNodeId::Raster(id))
            });
            let mut controls = column().child(if p.drawing_tool == DrawingTool::MoveArtwork {
                "선택한 픽셀 또는 레이어 전체를 끌어 이동합니다. 손을 떼면 확정됩니다."
            } else {
                "선택 영역 또는 레이어 전체를 변형합니다."
            });
            if mask {
                controls = controls.child("마스크에서는 이미지 이동과 변형을 사용할 수 없습니다.");
                if let (Some(id), Some(layer)) = (target, layer) {
                    controls = controls.child(
                        layers::target_button(ui, p, layer, RasterEditTarget::Image(id))
                            .label("이미지 편집으로 돌아가기"),
                    );
                }
            }
            if p.drawing_tool == DrawingTool::MoveSelection {
                controls.child(ui.button(
                    "자유 변형 시작",
                    EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::Begin)),
                    false,
                    nyatidraw_editor_ui::can_begin_transform(p),
                ))
            } else {
                let enabled =
                    !busy(p) && !mask && layer.is_some_and(|l| !l.locked && !l.alpha_locked);
                controls.child(row().children(
                    [("가로 중앙", true, false), ("세로 중앙", false, true)].map(
                        |(name, horizontal, vertical)| {
                            ui.button(
                                name,
                                EditorCommand::Edit(EditCommand::CenterArtwork {
                                    horizontal,
                                    vertical,
                                }),
                                false,
                                enabled,
                            )
                        },
                    ),
                ))
            }
        }
        DrawingTool::Pencil | DrawingTool::Pen | DrawingTool::Brush | DrawingTool::Eraser => {
            return brush_controls(ui, p);
        }
        DrawingTool::Wand | DrawingTool::Eyedropper => column().child(source_choices(ui, p, false)),
        DrawingTool::Fill => fill_controls(ui, p),
        DrawingTool::Gradient => column().child(ui.heading("그라데이션 끝 색")).child(
            row().children(
                [
                    (GradientMode::ForegroundToTransparent, "투명"),
                    (GradientMode::ForegroundToBackground, "배경색"),
                ]
                .map(|(mode, label)| {
                    ui.button(
                        label,
                        EditorCommand::Tool(ToolCommand::SetGradientMode(mode)),
                        p.edit_settings.gradient_mode == mode,
                        true,
                    )
                }),
            ),
        ),
        DrawingTool::Lasso | DrawingTool::RectangleSelection => column(),
    };
    if p.drawing_tool == DrawingTool::Wand {
        panel = panel.child(ui.integer_slider(
            "마법봉 허용 오차",
            p.edit_settings.tolerance.into(),
            0..=255,
            "",
            true,
            |n| EditorCommand::Tool(ToolCommand::SetEditTolerance(n as u8)),
        ));
    }
    if matches!(
        p.drawing_tool,
        DrawingTool::Wand | DrawingTool::Lasso | DrawingTool::RectangleSelection
    ) {
        panel = panel
            .child(ui.heading("선택 조합"))
            .child(
                row().children(
                    [
                        (SelectionMode::Replace, "새로 선택"),
                        (SelectionMode::Add, "추가"),
                        (SelectionMode::Subtract, "빼기"),
                    ]
                    .map(|(mode, label)| {
                        ui.button(
                            label,
                            EditorCommand::Tool(ToolCommand::SetSelectionMode(mode)),
                            p.edit_settings.selection_mode == mode,
                            true,
                        )
                    }),
                ),
            )
            .child(selection(ui, p));
    }
    panel
}

pub(super) fn percent(v: u16) -> i32 {
    ((u32::from(v) * 100 + 32767) / 65535) as i32
}
pub(super) fn ratio(p: i32) -> u16 {
    ((p.clamp(0, 100) * 65535 + 50) / 100) as u16
}

fn brush_controls(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let b = p.brush_settings;
    let coloring = p.drawing_tool == DrawingTool::Brush && b.mode == BrushMode::Coloring;
    let wet = p.drawing_tool == DrawingTool::Brush && b.mode.is_wet();
    let size = p.brush_size_tenths;
    let target = NumberTarget::Brush(p.drawing_tool);
    let key = (
        BrushPresetValues::from_projection(p),
        p.brush_color,
        ui.view.host.pressure_preset(),
    );
    let preview = if let Some(image) = brush_image(ui, p) {
        ui.view.panels.brush_sample = Some(key);
        Some(image)
    } else {
        let panels = &ui.view.panels;
        panels
            .preset_samples
            .iter()
            .find(|(k, _)| Some(*k) == panels.brush_sample)
            .and_then(|(_, data)| data.clone())
            .map(|data| img(data).object_fit(ObjectFit::Contain))
    };
    let mut panel = column()
        .when(ui.view.compact_workspace, |d| {
            d.children(painting_subtools(ui, p))
        })
        .child(
            div()
                .w_full()
                .h(px(if ui.view.compact_workspace { 86. } else { 48. }))
                .overflow_hidden()
                .bg(rgb(0xf4f4f4))
                .children(preview.map(|image| image.size_full())),
        )
        .when(can_select_brush_mode(p), |d| {
            d.child(brush_mode_menu(ui, p))
        })
        .child(ui.number_slider(
            "크기",
            target,
            size.into(),
            NumberScale::BrushSize(p.drawing_tool),
            true,
            |n| EditorCommand::Tool(ToolCommand::SetSizeTenths(n as u16)),
        ))
        .child(ui.number_slider(
            if wet { "강도" } else { "불투명도" },
            target,
            percent(p.brush_opacity_u16),
            NumberScale::Percent { min: 1 },
            true,
            |n| EditorCommand::Tool(ToolCommand::SetOpacityU16(ratio(n))),
        ))
        .child(ui.number_slider(
            "손떨림 보정",
            target,
            b.smoothing.into(),
            NumberScale::Strength,
            true,
            |n| EditorCommand::Tool(ToolCommand::SetSmoothing(n as u8)),
        ));
    let open = ui.view.panels.brush_options_open;
    panel = panel.child(
        compact_ghost_button("brush-extra-options")
            .accessibility_label("추가 옵션")
            .child(
                row()
                    .flex_nowrap()
                    .child(icon(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    }))
                    .child("추가 옵션"),
            )
            .on_click(ui.cx.listener(move |v, _, window, cx| {
                v.panels.brush_options_open = !open;
                window.focus(&v.focus, cx);
                cx.notify();
            })),
    );
    if !open {
        return panel;
    }
    panel = panel.child(
        "필압에 따른 획 예시입니다. 큰 크기는 축소되며 손떨림 보정은 실제 획으로 확인하세요.",
    );
    if b.legacy_tip && !wet {
        panel = panel
            .child("이전에 저장한 도구 반응입니다. 세부 도구를 선택하면 새로운 반응을 사용합니다.");
    }
    if wet {
        panel = panel.child("현재 레이어의 기존 색에만 작용합니다. 전경색은 사용하지 않습니다.");
    }
    if coloring {
        panel = panel.child(
            "단단한 원형은 가장자리만 부드럽게 칠합니다. 필압은 농도에 영향을 주지 않습니다.",
        );
    } else if p.drawing_tool != DrawingTool::Pencil {
        panel = panel.child(ui.number_slider(
            "경도",
            target,
            percent(b.hardness_u16),
            NumberScale::Percent { min: 0 },
            true,
            |n| EditorCommand::Tool(ToolCommand::SetHardnessU16(ratio(n))),
        ));
    }
    panel
        .child(
            row()
                .child(ui.button(
                    "크기 필압",
                    EditorCommand::Tool(ToolCommand::SetSizePressure(!b.size_pressure)),
                    b.size_pressure,
                    true,
                ))
                .when(!coloring, |d| {
                    d.child(ui.button(
                        if wet {
                            "강도 필압"
                        } else {
                            "농도 필압"
                        },
                        EditorCommand::Tool(ToolCommand::SetOpacityPressure(!b.opacity_pressure)),
                        b.opacity_pressure,
                        true,
                    ))
                }),
        )
        .child(ui.number_slider(
            "최소 크기",
            target,
            percent(b.size_minimum_u16),
            NumberScale::Percent { min: 0 },
            b.size_pressure,
            |n| EditorCommand::Tool(ToolCommand::SetSizeMinimumU16(ratio(n))),
        ))
        .when(!coloring, |d| {
            d.child(ui.number_slider(
                if wet {
                    "최소 강도"
                } else {
                    "최소 농도"
                },
                target,
                percent(b.opacity_minimum_u16),
                NumberScale::Percent { min: 0 },
                b.opacity_pressure,
                |n| EditorCommand::Tool(ToolCommand::SetOpacityMinimumU16(ratio(n))),
            ))
        })
}

fn source_choices(ui: &PanelUi, p: &UiProjection, fill: bool) -> Div {
    let current = if fill {
        p.edit_settings.fill_source
    } else {
        p.edit_settings.source
    };
    column().child(ui.heading("참조 범위")).child(
        row().children(
            [
                (EditSource::ActiveLayer, "현재 레이어"),
                (EditSource::ReferenceLayers, "참조 레이어"),
                (EditSource::AllVisible, "보이는 레이어"),
            ]
            .map(|(source, label)| {
                ui.button(
                    label,
                    EditorCommand::Tool(if fill {
                        ToolCommand::SetFillSource(source)
                    } else {
                        ToolCommand::SetEditSource(source)
                    }),
                    source == current,
                    true,
                )
            }),
        ),
    )
}

fn fill_controls(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let edit = p.edit_settings;
    let color = nyatidraw_tiles::color::srgb8_to_linear_premultiplied(p.brush_color);
    let target = p.raster_target;
    let mask_selected = matches!(target, Some(RasterEditTarget::Mask { .. }));
    let target_layer = target.map(RasterEditTarget::layer).or(p.active_layer);
    let layer = target_layer.and_then(|id| {
        p.layers
            .iter()
            .find(|layer| layer.id == LayerTreeNodeId::Raster(id))
    });
    let hidden = layer.is_some_and(|layer| layer_path(&p.layers, layer).any(|node| !node.visible));
    let blocked = busy(p) || hidden || layer.is_none_or(|layer| layer.locked);
    let alpha_lock = !mask_selected && layer.is_some_and(|layer| layer.alpha_locked);
    let mut panel = column();
    if let Some(layer) = layer {
        panel = panel.child(ui.heading(format!(
            "채우기 대상 · {} ({})",
            layer.name,
            if mask_selected {
                "마스크"
            } else {
                "이미지"
            },
        )));
        if let (Some(id), Some(mask)) = (target_layer, &layer.mask) {
            panel = panel.child(
                row()
                    .child(
                        layers::target_button(ui, p, layer, RasterEditTarget::Image(id))
                            .label("이미지"),
                    )
                    .child(
                        layers::target_button(
                            ui,
                            p,
                            layer,
                            RasterEditTarget::Mask {
                                layer: id,
                                mask: mask.id,
                            },
                        )
                        .label("마스크"),
                    ),
            );
        }
    } else {
        panel = panel.child(ui.heading("채울 레이어를 선택하세요."));
    }
    if let Some(message) = fill_notice(p, layer, hidden, mask_selected, alpha_lock) {
        panel = panel.child(div().text_color(rgb(0xe4c896)).child(message));
    }
    if p.edit.has_selection {
        panel = panel.child("선택 영역 안에서만 채웁니다.");
    }
    if mask_selected {
        panel =
            panel.child("마스크는 선택 영역 채우기를 사용합니다. 검정은 숨김, 흰색은 표시입니다.");
    } else {
        panel = panel
            .child(source_choices(ui, p, true))
            .child(ui.integer_slider(
                "채우기 허용 오차",
                edit.fill_tolerance.into(),
                0..=255,
                "",
                true,
                |n| EditorCommand::Tool(ToolCommand::SetFillTolerance(n as u8)),
            ))
            .child(ui.integer_slider(
                "틈 닫기",
                edit.fill.gap_close_px.into(),
                0..=8,
                "px",
                true,
                |n| EditorCommand::Tool(ToolCommand::SetFillGapClose(n as u8)),
            ))
            .child(ui.integer_slider(
                "선 밑으로 확장",
                edit.fill.expand_px.into(),
                0..=64,
                "px",
                !alpha_lock,
                |n| EditorCommand::Tool(ToolCommand::SetFillExpansion(n as u8)),
            ))
            .child(ui.button(
                "최소 1px 빈틈 보정",
                EditorCommand::Tool(ToolCommand::SetFillAntialias(!edit.fill.antialias)),
                edit.fill.antialias,
                !alpha_lock,
            ));
    }
    panel.child(
        row()
            .child(ui.button(
                if mask_selected {
                    "선택 마스크에 명도 채우기"
                } else {
                    "선택 전체 채우기"
                },
                EditorCommand::Edit(EditCommand::FillSelection { color }),
                false,
                p.edit.has_selection && !blocked,
            ))
            .child(ui.button(
                "선택 해제",
                EditorCommand::Edit(EditCommand::ClearSelection),
                false,
                p.edit.has_selection && !busy(p),
            )),
    )
}

fn fill_notice(
    p: &UiProjection,
    layer: Option<&LayerProjection>,
    hidden: bool,
    mask_selected: bool,
    alpha_locked: bool,
) -> Option<&'static str> {
    if layer.is_some_and(|layer| layer.locked) {
        Some("칠할 레이어의 잠금을 해제하세요.")
    } else if hidden {
        Some("칠할 레이어나 상위 그룹의 표시를 켜주세요.")
    } else if layer
        .is_some_and(|layer| layer_path(&p.layers, layer).any(|node| node.opacity_u16 == 0))
    {
        Some("레이어나 상위 그룹의 불투명도가 0%여서 칠한 색이 보이지 않습니다.")
    } else if !mask_selected
        && p.edit_settings.fill_source == EditSource::ReferenceLayers
        && !p.layers.iter().any(|layer| {
            layer.reference
                && layer_path(&p.layers, layer)
                    .all(|node| has_visible_alpha_source(&p.layers, node, p.layers.len()))
        })
    {
        Some(
            "보이는 선화에 참조 표시를 켜주세요. 클리핑된 선화는 아래 기준 레이어도 표시되어야 합니다.",
        )
    } else if alpha_locked {
        Some("투명도 잠금 중입니다. 이미 칠한 영역만 다시 칠할 수 있습니다.")
    } else {
        None
    }
}

fn layer_path<'a>(
    layers: &'a [LayerProjection],
    layer: &'a LayerProjection,
) -> impl Iterator<Item = &'a LayerProjection> {
    std::iter::successors(Some(layer), |child| {
        layers
            .iter()
            .find(|candidate| candidate.id == LayerTreeNodeId::Group(child.parent))
    })
    .take(layers.len())
}

fn has_visible_alpha_source(
    layers: &[LayerProjection],
    layer: &LayerProjection,
    remaining: usize,
) -> bool {
    if remaining == 0 || !layer.visible || layer.opacity_u16 == 0 {
        return false;
    }
    if layer.clip_to_below {
        // Bind before filtering visibility, matching the original sibling stack.
        let base = layers
            .iter()
            .filter(|candidate| {
                candidate.parent == layer.parent
                    && candidate.index < layer.index
                    && !candidate.clip_to_below
            })
            .max_by_key(|candidate| candidate.index);
        if base.is_none_or(|base| !has_visible_alpha_source(layers, base, remaining - 1)) {
            return false;
        }
    }
    match layer.id {
        LayerTreeNodeId::Raster(_) => true,
        LayerTreeNodeId::Group(group) => layers.iter().any(|child| {
            child.parent == group
                && !child.clip_to_below
                && has_visible_alpha_source(layers, child, remaining - 1)
        }),
    }
}

fn selection(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let buttons = [
        ("전체 선택", EditCommand::SelectAll, false),
        ("반전", EditCommand::InvertSelection, false),
        ("해제", EditCommand::ClearSelection, true),
        ("그림에서 선택", EditCommand::SelectLayerAlpha, false),
        ("선택 픽셀 삭제", EditCommand::DeleteSelectedPixels, true),
        ("복사", EditCommand::CopySelection, true),
        ("오리기", EditCommand::CutSelection, true),
        ("붙여넣기", EditCommand::PasteSelection, false),
    ];
    let radius = ui.view.panels.selection_radius.unwrap_or(1);
    let epoch = ui.view.host.project_epoch();
    let tool = p.drawing_tool;
    column()
        .child(row().children(buttons.map(|(label, cmd, needs)| {
            ui.button(
                label,
                EditorCommand::Edit(cmd),
                false,
                !busy(p) && (!needs || p.edit.has_selection),
            )
        })))
        .child(ui.heading("선택 경계 반경 (px)"))
        .child(ui.field_input(
            "선택 경계 반경 (px)",
            String::new(),
            radius.to_string(),
            true,
            true,
            |v, t, _| {
                v.panels.selection_radius = Some(
                    t.trim()
                        .parse::<i32>()
                        .map_err(|_| "반경은 숫자로 입력하세요.")?
                        .clamp(1, 64) as u8,
                );
                Ok(())
            },
        ))
        .child(
            row().children(
                ["확장", "축소", "페더"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, label)| {
                        compact_ghost_button(label)
                            .label(label)
                            .disabled(!p.edit.has_selection || busy(p))
                            .on_click(ui.cx.listener(move |v, _, _, cx| {
                                if v.host.project_epoch() != epoch
                                    || v.host.snapshot().drawing_tool != tool
                                {
                                    return;
                                }
                                if !commit_field(v, "선택 경계 반경 (px)", cx) {
                                    return;
                                }
                                let p = v.host.snapshot();
                                if busy(&p) || !p.edit.has_selection {
                                    return;
                                }
                                let radius = v.panels.selection_radius.unwrap_or(1);
                                let cmd = match i {
                                    0 => EditCommand::GrowSelection { radius },
                                    1 => EditCommand::ShrinkSelection { radius },
                                    _ => EditCommand::FeatherSelection { radius },
                                };
                                v.send_at(p.revision, EditorCommand::Edit(cmd), cx);
                            }))
                    }),
            ),
        )
}

fn transform_controls(ui: &mut PanelUi, p: &UiProjection, t: &TransformProjection) -> Div {
    let mut panel = column();
    if ui.view.compact_workspace {
        panel = panel.child(ui.view.transform_scale_controls(ui.cx));
    }
    let value = t.transform;
    let layer = p.active_layer;
    let epoch = ui.view.host.project_epoch();
    for (i, (label, n, scale)) in [
        ("가로 이동 (px)", value.offset_milli[0] as f64, 1000.),
        ("세로 이동 (px)", value.offset_milli[1] as f64, 1000.),
        ("너비 (%)", f64::from(value.scale_ppm[0]), 10000.),
        ("높이 (%)", f64::from(value.scale_ppm[1]), 10000.),
        ("회전 (°)", f64::from(value.rotation_millidegrees), 1000.),
    ]
    .into_iter()
    .enumerate()
    {
        let input = ui.field_input(
            label,
            format!("{epoch}:{layer:?}"),
            (n / scale).to_string(),
            !p.edit.busy,
            true,
            move |v, text, cx| {
                let p = v.host.snapshot();
                if v.host.project_epoch() != epoch || p.active_layer != layer {
                    return Err("변형 대상이 변경되었습니다.");
                }
                let projection = p.edit.transform.as_ref().ok_or("변형이 종료되었습니다.")?;
                let mut current = match v.panels.pending_preview {
                    Some(PendingPreview::Transform {
                        epoch: e,
                        layer: l,
                        value,
                        ..
                    }) if e == epoch && l == layer => value,
                    _ => projection.transform,
                };
                let x = (text
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| "숫자를 입력하세요.")?
                    * scale)
                    .round();
                let valid = match i {
                    0 | 1 => (-2_147_483_648_000. ..=2_147_483_647_000.).contains(&x),
                    2 | 3 => (1. ..=f64::from(u32::MAX)).contains(&x),
                    _ => (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&x),
                };
                if !valid {
                    return Err("변형 값의 범위를 확인하세요.");
                }
                match i {
                    0 | 1 => current.offset_milli[i] = x as i64,
                    2 | 3 => {
                        current.scale_ppm = v
                            .host
                            .transform_scale_mode()
                            .resize_axis(current.scale_ppm, i - 2, x as u32)
                            .ok_or("비율을 유지할 수 있는 크기를 입력하세요.")?;
                    }
                    _ => current.rotation_millidegrees = x as i32,
                }
                v.send_at(
                    p.revision,
                    EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::Preview(
                        current,
                    ))),
                    cx,
                );
                if v.notice.is_none() {
                    v.panels.failed_preview = false;
                    v.panels.pending_preview = Some(PendingPreview::Transform {
                        epoch,
                        layer,
                        value: current,
                        commit: false,
                    });
                } else {
                    cancel_pending_preview(v);
                }
                Ok(())
            },
        );
        panel = panel.child(column().gap_0().child(ui.heading(label)).child(input));
    }
    panel = panel.child(
        compact_button("transform-preview")
            .label("미리보기")
            .disabled(p.edit.busy)
            .on_click(ui.cx.listener(move |v, _, _, cx| {
                let p = v.host.snapshot();
                if v.host.project_epoch() != epoch
                    || p.active_layer != layer
                    || p.edit.transform.is_none()
                {
                    return;
                }
                let labels: Vec<_> = v
                    .panels
                    .fields
                    .iter()
                    .filter_map(|(label, field)| (field.preview && field.dirty).then_some(*label))
                    .collect();
                for label in labels {
                    if !commit_field(v, label, cx) {
                        break;
                    }
                }
            })),
    );
    panel.child(
        row()
            .children(
                [
                    (
                        "좌우 반전",
                        TransformCommand::Preview(AffineTransform {
                            flip_x: !value.flip_x,
                            ..value
                        }),
                        value.flip_x,
                        !p.edit.busy,
                    ),
                    (
                        "상하 반전",
                        TransformCommand::Preview(AffineTransform {
                            flip_y: !value.flip_y,
                            ..value
                        }),
                        value.flip_y,
                        !p.edit.busy,
                    ),
                ]
                .map(|(label, cmd, on, enabled)| {
                    ui.button(
                        label,
                        EditorCommand::Edit(EditCommand::FreeTransform(cmd)),
                        on,
                        enabled
                            && !ui.view.panels.has_unapplied_preview()
                            && ui.view.panels.pending_preview.is_none(),
                    )
                }),
            )
            .child(
                compact_button("apply-transform")
                    .label("변형 적용")
                    .disabled(!p.edit.can_cancel)
                    .on_click(
                        ui.cx
                            .listener(move |v, _, _, cx| apply_preview(v, epoch, layer, None, cx)),
                    ),
            )
            .child(ui.button(
                "변형 취소",
                EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::Cancel)),
                false,
                p.edit.can_cancel,
            )),
    )
}

fn correction(ui: &mut PanelUi, p: &UiProjection, a: &ColorAdjustmentProjection) -> Div {
    let pending = &mut ui.view.panels.pending_correction;
    if pending.is_some_and(|(target, values)| {
        target != a.target || values == a.adjustment || p.edit.error.is_some()
    }) {
        *pending = None;
    }
    let values = pending.map_or(a.adjustment, |(_, values)| values);
    let target = a.target;
    let epoch = ui.view.host.project_epoch();
    let mut panel = column();
    if let Some(layer) = p
        .layers
        .iter()
        .find(|layer| layer.id == LayerTreeNodeId::Raster(target))
    {
        panel = panel.child(ui.heading(format!("색 조정 대상 · {}", layer.name)));
    }
    panel = panel.child(
        row()
            .child(
                compact_ghost_button("reset-color-adjustment")
                    .label("초기화")
                    .disabled(!p.edit.can_cancel)
                    .on_click(ui.cx.listener(move |v, _, window, cx| {
                        window.focus(&v.focus, cx);
                        v.panels.fields.retain(|_, field| !field.preview);
                        v.panels.input_error = None;
                        cx.notify();
                        let _ = preview_correction(
                            v,
                            target,
                            epoch,
                            |values| *values = ColorAdjustment::default(),
                            cx,
                        );
                    })),
            )
            .child(
                compact_button("apply-color-adjustment")
                    .label("적용")
                    .accessibility_label("색 조정 적용")
                    .disabled(!p.edit.can_cancel)
                    .on_click(ui.cx.listener(move |v, _, _, cx| {
                        apply_preview(v, epoch, None, Some(target), cx)
                    })),
            )
            .child(
                ui.button(
                    "색 조정 취소",
                    EditorCommand::Edit(EditCommand::ColorAdjustment(
                        ColorAdjustmentCommand::Cancel,
                    )),
                    false,
                    p.edit.can_cancel,
                )
                .label("취소")
                .accessibility_label("색 조정 취소"),
            ),
    );
    for (label, value, max, channel) in [
        ("색상", values.hue_degrees, 180, CorrectionChannel::Hue),
        (
            "채도",
            values.saturation_percent,
            100,
            CorrectionChannel::Saturation,
        ),
        ("명도", values.value_percent, 100, CorrectionChannel::Value),
        (
            "밝기",
            values.brightness_percent,
            100,
            CorrectionChannel::Brightness,
        ),
        (
            "대비",
            values.contrast_percent,
            100,
            CorrectionChannel::Contrast,
        ),
    ] {
        let input = ui.field_input(
            label,
            format!("{epoch}:{target:?}"),
            value.to_string(),
            p.edit.can_cancel,
            true,
            move |v, text, cx| {
                let number = text
                    .trim()
                    .parse::<i16>()
                    .ok()
                    .filter(|n| (-max..=max).contains(n))
                    .ok_or("색 조정 값의 범위를 확인하세요.")?;
                preview_correction(v, target, epoch, |values| channel.set(values, number), cx)
            },
        );
        panel = panel.child(ui.bound_slider(
            label,
            i32::from(value),
            -i32::from(max)..=i32::from(max),
            input.w(px(52.)).text_right(),
            p.edit.can_cancel,
            EditorCommand::Edit(EditCommand::ColorAdjustment(
                ColorAdjustmentCommand::BeginLayer(target),
            )),
            move |v, value, _, _, cx| {
                let _ = preview_correction(
                    v,
                    target,
                    epoch,
                    |values| channel.set(values, value as i16),
                    cx,
                );
            },
        ));
    }
    panel
}

#[derive(Clone, Copy)]
enum CorrectionChannel {
    Hue,
    Saturation,
    Value,
    Brightness,
    Contrast,
}

impl CorrectionChannel {
    fn set(self, values: &mut ColorAdjustment, value: i16) {
        *match self {
            Self::Hue => &mut values.hue_degrees,
            Self::Saturation => &mut values.saturation_percent,
            Self::Value => &mut values.value_percent,
            Self::Brightness => &mut values.brightness_percent,
            Self::Contrast => &mut values.contrast_percent,
        } = value;
    }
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
    let pending = view
        .panels
        .pending_correction
        .filter(|(layer, _)| *layer == target);
    let mut values = pending.map_or(draft.adjustment, |(_, values)| values);
    let previous = values;
    update(&mut values);
    if values == previous && (pending.is_some() || draft.can_commit) {
        return Ok(());
    }
    view.send_at(
        projection.revision,
        EditorCommand::Edit(EditCommand::ColorAdjustment(
            ColorAdjustmentCommand::Preview(values),
        )),
        cx,
    );
    if view.notice.is_none() {
        view.panels.failed_preview = false;
        view.panels.pending_correction = Some((target, values));
        view.panels.pending_preview = Some(PendingPreview::Correction {
            epoch,
            target,
            value: values,
            commit: false,
        });
    } else {
        cancel_pending_preview(view);
    }
    Ok(())
}
