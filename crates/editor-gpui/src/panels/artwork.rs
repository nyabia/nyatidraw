use super::*;
use gpui_kit::component::{
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
};
use nyatidraw_editor_ui::{brush_library::BrushShelf, brush_preview::Example};

const TOOLS: [(ToolCommand, &str, IconName, &str); 14] = [
    (
        ToolCommand::Select(DrawingTool::MoveArtwork),
        "그림 이동",
        IconName::Move,
        "그림 픽셀 이동",
    ),
    (
        ToolCommand::Select(DrawingTool::Move),
        "화면 이동",
        IconName::Hand,
        "보기 이동",
    ),
    (
        ToolCommand::Select(DrawingTool::MoveSelection),
        "자유 변형",
        IconName::Scaling,
        "선택 영역 또는 레이어 변형",
    ),
    (
        ToolCommand::Select(DrawingTool::Wand),
        "마법봉",
        IconName::Wand,
        "색이 연결된 영역 선택",
    ),
    (
        ToolCommand::Select(DrawingTool::Lasso),
        "올가미",
        IconName::Lasso,
        "영역을 둘러싸서 선택",
    ),
    (
        ToolCommand::Select(DrawingTool::RectangleSelection),
        "사각형 선택",
        IconName::SquareDashed,
        "끌어서 영역 선택",
    ),
    (
        ToolCommand::Select(DrawingTool::Pencil),
        "연필",
        IconName::Pencil,
        "필압으로 연필선 그리기",
    ),
    crate::quick_tools::TOOLS[0],
    crate::quick_tools::TOOLS[1],
    (
        ToolCommand::SelectSmudge,
        "문지르기",
        IconName::Droplets,
        "레이어의 색 밀기 · 세부 도구에서 흐리기 선택",
    ),
    crate::quick_tools::TOOLS[2],
    crate::quick_tools::TOOLS[3],
    (
        ToolCommand::Select(DrawingTool::Gradient),
        "그라데이션",
        IconName::Blend,
        "끌어서 색 연결",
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
            |&(command, label, icon, help)| {
                let (key, _) = crate::quick_tools::shortcut(command);
                let selected = match command {
                    ToolCommand::SelectSmudge => wet,
                    ToolCommand::Select(tool) => p.drawing_tool == tool && !wet,
                    _ => false,
                };
                let button = ui
                    .command_button(label, EditorCommand::Tool(command), enabled)
                    .selected(selected)
                    .toggled(selected)
                    .tooltip(crate::quick_tools::tool_hint(command, label, help))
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
                                    .child(key.to_string()),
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
        .child(ui.heading("최근 px").flex_shrink_0())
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

pub(super) fn preset_tile_width(ui: &PanelUi) -> f32 {
    if ui.horizontal_rail {
        return 96.;
    }
    let width = (ui.panel_width - 2.).max(52.);
    let columns = ((width + 4.) / 85.).floor().max(1.);
    ((width - (columns - 1.) * 4.) / columns).floor().max(52.)
}

pub(super) fn preset_sample(
    ui: &mut PanelUi,
    p: &UiProjection,
    mut values: BrushPresetValues,
) -> Option<Img> {
    values.size_tenths = values.size_tenths.clamp(80, 200);
    let mut projection = UiProjection::empty();
    projection.brush_color = p.brush_color;
    projection.drawing_tool = values.tool;
    projection.pencil_template = values.pencil_template;
    projection.brush_size_tenths = values.size_tenths;
    projection.brush_opacity_u16 = values.opacity_u16;
    projection.brush_settings = values.settings;
    brush_image(ui, &projection)
}

fn preview_example(ui: &PanelUi, p: &UiProjection) -> Example {
    match ui.view.panels.brush_example {
        Example::Pen(_) => Example::Pen(ui.view.host.pressure_preset()),
        Example::SlowMouse if p.brush_settings.material.taper.by_speed => Example::SlowMouse,
        _ => Example::Mouse,
    }
}

pub(super) fn brush_image(ui: &mut PanelUi, p: &UiProjection) -> Option<Img> {
    sample_image(ui, p, preview_example(ui, p))
}

pub(super) fn sample_image(ui: &mut PanelUi, p: &UiProjection, example: Example) -> Option<Img> {
    let key = (
        BrushPresetValues::from_projection(p),
        p.brush_color,
        example,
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
    let pending = ui.view.host.brush_preview(p, key.2, ui.cx)?;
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

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum PresetPage {
    #[default]
    Browse,
    Save,
    Manage,
}

fn preset_header(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let page = ui.view.panels.preset_page;
    let rail = is_panel_rail(ui);
    let mut header = row().gap_0().when(!rail, |d| d.w_full().flex_nowrap());
    if page == PresetPage::Browse {
        let category = if p.brush_settings.mode.is_wet() {
            "문지르기"
        } else {
            tool_label(p.drawing_tool)
        };
        header = header
            .when(!rail && ui.panel_width >= 180., |d| {
                d.child(ui.heading(category).flex_shrink_0())
                    .child(crate::controls::separator(true).mx(px(2.)))
            })
            .child(brush_picker::button(ui, p))
            .when(!rail, |d| d.child(div().flex_1().min_w_0()));
    } else {
        header = header.child(
            ui.heading(if page == PresetPage::Save {
                "새 붓으로 저장"
            } else {
                "저장한 붓 관리"
            })
            .flex_1()
            .min_w_0(),
        );
    }
    for (target, glyph, label) in [
        (PresetPage::Save, IconName::Plus, "새 붓으로 저장"),
        (PresetPage::Manage, IconName::Settings, "저장한 붓 관리"),
    ] {
        let active = page == target;
        if !active && page != PresetPage::Browse {
            continue;
        }
        let hint = if active { "닫기" } else { label };
        header = header.child(
            compact_ghost_button(label)
                .px_1()
                .accessibility_label(hint)
                .tooltip(hint)
                .child(
                    row()
                        .flex_nowrap()
                        .gap(px(2.))
                        .child(icon(if active { IconName::X } else { glyph }))
                        .when(
                            !rail
                                && ui.panel_width >= 207.
                                && !active
                                && target == PresetPage::Save,
                            |d| d.child("저장"),
                        ),
                )
                .when(ui.view.compact_workspace, |b| {
                    b.min_w(px(44.)).min_h(px(44.))
                })
                .on_click(ui.cx.listener(move |v, _, w, cx| {
                    w.focus(&v.focus, cx);
                    if rail && !active {
                        v.panels.expanded_dock = Some(PanelKind::Brush);
                    }
                    v.panels.preset_page = if active { PresetPage::Browse } else { target };
                    v.panels.confirm_preset = None;
                    v.panels.managed_preset = None;
                    v.panels.fields.remove(PRESET_NAME);
                    cx.notify();
                })),
        );
    }
    header
}

fn brush_shelf_tabs(ui: &PanelUi, shelf: BrushShelf) -> Div {
    let mut tabs = crate::controls::switch_track(row());
    for (value, label) in [
        (BrushShelf::Basic, "기본"),
        (BrushShelf::Media, "질감"),
        (BrushShelf::Motifs, "무늬"),
    ] {
        tabs = tabs.child(
            crate::controls::segment(
                compact_button(("tip-shelf", value as usize))
                    .flex_1()
                    .min_w_0()
                    .child(label),
                shelf == value,
            )
            .on_click(ui.cx.listener(move |view, _, _, cx| {
                view.panels.brush_shelf = Some(value);
                cx.notify();
            })),
        );
    }
    tabs.flex_shrink_0()
}

fn tool_label(tool: DrawingTool) -> &'static str {
    TOOLS
        .iter()
        .find(|(command, ..)| *command == ToolCommand::Select(tool))
        .map_or("속성", |(_, name, ..)| *name)
}

pub(super) fn fixed_preset_header(ui: &PanelUi, p: &UiProjection) -> bool {
    !is_panel_rail(ui) && ui.panel_height >= 120. && BrushPresetValues::from_projection(p).valid()
}

pub(super) fn presets(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let panel = column().when(ui.horizontal_rail, |d| {
        d.flex_row()
            .flex_nowrap()
            .items_start()
            .gap(px(4.))
            .flex_shrink_0()
    });
    if p.drawing_tool == DrawingTool::Fill
        && (is_panel_rail(ui) || ui.view.compact_workspace)
        && !matches!(p.raster_target, Some(RasterEditTarget::Mask { .. }))
    {
        return panel.child(source_choices(ui, p, true));
    }
    let current = BrushPresetValues::from_projection(p);
    if !current.valid() {
        return panel.child(tool_label(p.drawing_tool));
    }
    let shelf = (ui.view.panels.preset_page == PresetPage::Browse
        && p.drawing_tool == DrawingTool::Brush
        && !p.brush_settings.mode.is_wet()
        && !is_panel_rail(ui))
    .then(|| {
        ui.view
            .panels
            .brush_shelf
            .unwrap_or_else(|| ui.view.panels.brushes.shelf(p))
    });
    let header = preset_header(ui, p).flex_shrink_0();
    let body = match ui.view.panels.preset_page {
        PresetPage::Save => save_preset(ui, p, panel),
        _ => preset_list(ui, p, panel, current, shelf),
    };
    if ui.horizontal_rail {
        return row().flex_nowrap().child(header).child(body);
    }
    let panel = column()
        .gap_1()
        .child(header)
        .when_some(shelf, |d, shelf| d.child(brush_shelf_tabs(ui, shelf)));
    if !fixed_preset_header(ui, p) {
        return panel.child(body);
    }
    let id = SharedString::from(format!(
        "brush-list-{:?}-{}-{}-{shelf:?}",
        p.drawing_tool,
        p.brush_settings.mode.is_wet(),
        ui.view.panels.preset_page as u8
    ));
    let scroll = ui.view.pen_scroll_target(id.clone());
    let list = div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(scroll.handle())
        .child(body);
    panel.h_full().min_h_0().child(scroll.vertical(list))
}

fn preset_list(
    ui: &mut PanelUi,
    p: &UiProjection,
    mut panel: Div,
    current: BrushPresetValues,
    shelf: Option<BrushShelf>,
) -> Div {
    let managing_list = ui.view.panels.preset_page == PresetPage::Manage;
    if !managing_list {
        panel = panel.child(brush_picker::local_tiles(ui, p, shelf));
    }
    let mut has_custom = false;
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
        has_custom = true;
        let name = preset.name;
        let managing = ui.view.panels.managed_preset == Some(name);
        let tile_width = preset_tile_width(ui);
        let compact = is_panel_rail(ui);
        tiles = tiles.child(
            column()
                .gap_1()
                .w(px(tile_width))
                .id(("brush-preset", usize::from(index)))
                .child(brush_picker::tile(
                    ui,
                    p,
                    brush_picker::Brush::saved(name, preset.values),
                    tile_width,
                    compact,
                ))
                .when(managing_list, |d| {
                    d.child(
                        compact_ghost_button("manage-preset")
                            .selected(managing)
                            .disabled(!p.brush_presets_writable || busy(p))
                            .child(icon(IconName::Wrench))
                            .accessibility_label("저장한 붓 관리")
                            .tooltip("저장한 붓 관리")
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
                    let new_name = BrushPresetName::new(text).ok_or("붓 이름을 확인하세요.")?;
                    let p = v.host.snapshot();
                    let index = p
                        .brush_presets
                        .iter()
                        .position(|p| p.name == name)
                        .and_then(|n| u8::try_from(n).ok())
                        .ok_or("이 붓이 변경되었습니다.")?;
                    v.send_at(
                        p.revision,
                        EditorCommand::Tool(ToolCommand::RenameBrushPreset(index, new_name)),
                        cx,
                    );
                    if v.notice.is_none() {
                        v.panels.brushes.rename(name, new_name);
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
                    [("현재 설정으로 덮어쓰기", false), ("붓 삭제", true)].map(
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
    if has_custom {
        panel = panel.child(tiles);
    } else if managing_list {
        panel = panel.child("이 도구에 저장한 붓이 없습니다. + 저장으로 추가하세요.");
    }
    if managing_list {
        panel = panel.child(details);
    }
    panel
}

const PRESET_NAME: &str = "붓 이름";

fn save_preset(ui: &mut PanelUi, p: &UiProjection, mut panel: Div) -> Div {
    if !p.brush_presets_writable {
        return panel.child("저장한 붓이 읽기 전용입니다.");
    }
    if p.brush_presets.len() >= BRUSH_PRESETS_MAX {
        return panel.child("붓이 가득 찼습니다. 관리에서 사용하지 않는 붓을 지워 주세요.");
    }
    let tool = p.drawing_tool;
    let epoch = ui.view.host.project_epoch();
    let enabled = !busy(p)
        && ui
            .view
            .host
            .supports_command(&EditorCommand::Tool(ToolCommand::SaveBrushPreset(
                BrushPresetName::new("preset").unwrap(),
            )));
    panel = panel.child(ui.field(
        PRESET_NAME,
        format!("{epoch}:{tool:?}"),
        ui.view.panels.brushes.suggested_name(p),
        enabled,
        move |v, text, cx| {
            let snapshot = v.host.snapshot();
            if v.host.project_epoch() != epoch || snapshot.drawing_tool != tool {
                return Err("도구가 변경되었습니다.");
            }
            let name = BrushPresetName::new(text).ok_or("붓 이름을 확인하세요 (최대 96바이트).")?;
            if snapshot
                .brush_presets
                .iter()
                .any(|brush| brush.name == name)
            {
                return Err("이미 등록한 이름입니다.");
            }
            v.send_at(
                snapshot.revision,
                EditorCommand::Tool(ToolCommand::SaveBrushPreset(name)),
                cx,
            );
            if v.notice.is_none() {
                v.panels.preset_page = PresetPage::Browse;
                v.panels.brushes.select(brush_picker::Brush::saved(
                    name,
                    BrushPresetValues::from_projection(&snapshot),
                ));
                v.panels.fields.remove(PRESET_NAME);
            }
            Ok(())
        },
    ));
    panel.child(
        compact_button("save-preset")
            .child(icon(IconName::Save))
            .child("새로 저장")
            .when(ui.view.compact_workspace, |b| b.min_h(px(44.)))
            .disabled(!enabled)
            .on_click(ui.cx.listener(|v, _, window, cx| {
                if commit_field(v, PRESET_NAME, cx) {
                    window.focus(&v.focus, cx);
                }
            })),
    )
}

fn can_select_brush_mode(p: &UiProjection) -> bool {
    p.brush_settings.mode.supports_blend(p.drawing_tool)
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
    let selected = p.brush_settings.blend_mode;
    let name = choices
        .iter()
        .find(|(mode, _)| *mode == selected)
        .unwrap()
        .1;
    let host = ui.view.host.clone();
    let view = ui.cx.weak_entity();
    let revision = p.revision;
    compact_button("brush-mode")
        .min_h(px(if ui.view.compact_workspace { 44. } else { 30. }))
        .when(!is_panel_rail(ui), |b| {
            b.w_full()
                .px_0()
                .child(property_choice("합성 모드", name, IconName::ChevronDown))
        })
        .when(is_panel_rail(ui), |b| {
            b.min_w(px(48.)).h(px(40.)).px_0().child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(div().text_size(px(10.)).child("모드"))
                    .child(name),
            )
        })
        .tooltip("현재 레이어에 붓 색을 합성하는 방식")
        .accessibility_label("합성 모드")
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
        .appearance(false)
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
            popover.child(ui.view.panel_popup(ui.view.pen_native(surface)))
        })
}

fn taper_label(taper: StrokeTaper) -> &'static str {
    match (
        taper.start != TaperLength::Off,
        taper.end != TaperLength::Off,
    ) {
        (false, false) => "없음",
        (true, false) => "시작",
        (false, true) => "끝",
        (true, true) => "양끝",
    }
}

fn taper_controls(ui: &PanelUi, p: &UiProjection) -> Div {
    use TaperLength::{Long, Medium, Off, Short};
    let taper = p.brush_settings.material.taper;
    let length = if taper.end != Off {
        taper.end
    } else if taper.start != Off {
        taper.start
    } else {
        Medium
    };
    let select = |label, next, selected| {
        let mut values = BrushPresetValues::from_projection(p);
        values.settings.material.taper = next;
        let command = EditorCommand::Tool(ToolCommand::ApplyBrushPreset(values));
        crate::controls::segment(
            ui.command_button(label, command, !busy(p))
                .child(label)
                .flex_1()
                .min_w_0()
                .when(ui.view.compact_workspace, |b| b.min_h(px(40.))),
            selected,
        )
    };
    let mut ends = crate::controls::switch_track(row().flex_1().min_w(px(142.)));
    for (start, end) in [(Off, Off), (length, Off), (Off, length), (length, length)] {
        let next = StrokeTaper {
            start,
            end,
            by_speed: taper.by_speed && (start != Off || end != Off),
        };
        let label = taper_label(next);
        ends = ends.child(select(label, next, label == taper_label(taper)));
    }
    let mut controls = column().gap_1().child(row().child("가늘게").child(ends));
    if taper.active() {
        let mut lengths = crate::controls::switch_track(row().flex_1().min_w(px(130.)));
        for (span, label) in [(Short, "짧게"), (Medium, "보통"), (Long, "길게")] {
            let next = StrokeTaper {
                start: if taper.start == Off { Off } else { span },
                end: if taper.end == Off { Off } else { span },
                by_speed: taper.by_speed,
            };
            lengths = lengths.child(select(label, next, next == taper));
        }
        let mut values = BrushPresetValues::from_projection(p);
        values.settings.material.taper.by_speed = !taper.by_speed;
        let toggle = ui
            .option_toggle(
                "속도 반영",
                EditorCommand::Tool(ToolCommand::ApplyBrushPreset(values)),
                taper.by_speed,
                !busy(p),
            )
            .tooltip("천천히 멈추면 굵기를 유지하고 빠르게 그을수록 더 가늘어집니다.");
        controls = controls.child(row().child("길이").child(lengths)).child(
            row().child(toggle).child(
                div()
                    .text_xs()
                    .text_color(rgb(0xeeeeee))
                    .child("빠를수록 가늘게"),
            ),
        );
    }
    controls
}

fn taper_popover(ui: &PanelUi, p: &UiProjection) -> Popover {
    let open = ui.view.panels.brush_property_open == Some("가늘게");
    let view = ui.cx.weak_entity();
    let trigger = compact_button("taper-ends")
        .h(px(42.))
        .min_w(px(44.))
        .px_0()
        .child(
            column()
                .gap_0()
                .items_center()
                .child(div().text_size(px(10.)).child("가늘게"))
                .child(taper_label(p.brush_settings.material.taper)),
        )
        .tooltip("획의 시작과 끝을 가늘게 만들기")
        .selected(open);
    Popover::new("brush-taper-popover")
        .appearance(false)
        .anchor(Anchor::TopLeft)
        .trigger(trigger)
        .open(open)
        .on_open_change(move |open, _, cx| {
            let _ = view.update(cx, |v, cx| {
                if *open || v.panels.brush_property_open == Some("가늘게") {
                    v.panels.brush_property_open = open.then_some("가늘게");
                    cx.notify();
                }
            });
        })
        .p_0()
        .when(open, |pop| {
            pop.child(
                ui.view
                    .panel_popup(taper_controls(ui, p).w(px(238.)).p_2().text_sm()),
            )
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
    panel
        .child(brush_value_popover(
            ui,
            p,
            "불투명도",
            format!("{opacity}%"),
            opacity,
            NumberScale::Percent { min: 1 },
            |n| EditorCommand::Tool(ToolCommand::SetOpacityU16(ratio(n))),
        ))
        .when(tool != DrawingTool::Pencil, |d| {
            let hardness = percent(p.brush_settings.hardness_u16);
            d.child(brush_value_popover(
                ui,
                p,
                "경도",
                format!("{hardness}%"),
                hardness,
                NumberScale::Percent { min: 0 },
                |n| EditorCommand::Tool(ToolCommand::SetHardnessU16(ratio(n))),
            ))
        })
        .when(!p.brush_settings.mode.is_wet(), |d| {
            d.child(taper_popover(ui, p))
        })
        .when(brush_tip::available(p), |d| {
            d.child(brush_tip::button(ui, p, true))
        })
}

pub(super) fn properties(ui: &mut PanelUi, p: &UiProjection) -> Div {
    if let Some(transform) = &p.edit.transform {
        if is_panel_rail(ui) {
            return panel_rail(ui).child(ui.heading("변형"));
        }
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
        DrawingTool::Gradient => {
            column()
                .child(ui.heading("그라데이션 끝 색"))
                .child(option_strip(
                    ui,
                    [
                        (
                            GradientMode::ForegroundToTransparent,
                            "투명",
                            "전경색에서 투명하게",
                        ),
                        (
                            GradientMode::ForegroundToBackground,
                            "배경색",
                            "전경색에서 배경색으로",
                        ),
                    ],
                    p.edit_settings.gradient_mode,
                    ToolCommand::SetGradientMode,
                ))
        }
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
            .child(option_strip(
                ui,
                [
                    (SelectionMode::Replace, "새로", "새로 선택"),
                    (SelectionMode::Add, "추가", "선택에 추가"),
                    (SelectionMode::Subtract, "빼기", "선택에서 빼기"),
                ],
                p.edit_settings.selection_mode,
                ToolCommand::SetSelectionMode,
            ))
            .child(property_divider())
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

pub(super) fn sample_paper(color: [u8; 4], tool: DrawingTool) -> u32 {
    let [r, g, b, _] = color.map(u32::from);
    if tool != DrawingTool::Eraser && 299 * r + 587 * g + 114 * b > 148_000 {
        0x363636
    } else {
        0xf4f4f4
    }
}

fn stroke_example(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let example = preview_example(ui, p);
    let by_speed = p.brush_settings.material.taper.by_speed;
    let (heading, label) = match example {
        Example::Pen(_) => ("미리보기", "필압"),
        Example::SlowMouse => ("마우스", "천천히"),
        Example::Mouse if by_speed => ("마우스", "빠르게"),
        Example::Mouse => ("미리보기", "마우스"),
    };
    let preview = brush_image(ui, p);
    let host = ui.view.host.clone();
    let view = ui.cx.weak_entity();
    let examples = compact_button("brush-examples")
        .accessibility_label(format!("붓 미리보기 · {label}"))
        .tooltip("견본에 사용할 입력을 고릅니다. 그리는 도구에는 영향을 주지 않습니다.")
        .h_full()
        .px_1()
        .w(px(66.))
        .flex_shrink_0()
        .child(
            column()
                .gap_0()
                .items_center()
                .child(div().text_size(px(11.)).child(heading))
                .child(
                    row()
                        .flex_nowrap()
                        .gap(px(2.))
                        .child(label)
                        .child(icon(IconName::ChevronDown)),
                ),
        )
        .dropdown_menu(move |mut menu, _, cx| {
            host.pen_scroll().block_stock_popup(cx);
            for (input, title) in [
                (
                    Example::Mouse,
                    if by_speed {
                        "마우스 · 빠르게"
                    } else {
                        "마우스 예시"
                    },
                ),
                (Example::SlowMouse, "마우스 · 천천히"),
                (Example::Pen(host.pressure_preset()), "필압 예시"),
            ] {
                if input == Example::SlowMouse && !by_speed {
                    continue;
                }
                let target = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(title)
                        .checked(example == input)
                        .on_click(move |_, window, cx| {
                            let _ = target.update(cx, |v, cx| {
                                v.panels.brush_example = input;
                                window.focus(&v.focus, cx);
                                cx.notify();
                            });
                        }),
                );
            }
            menu
        });
    row()
        .w_full()
        .h(px(48.))
        .flex_nowrap()
        .gap_0()
        .bg(rgb(theme::DIALOG_SURFACE))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .bg(rgb(sample_paper(p.brush_color, p.drawing_tool)))
                .children(preview.map(|image| image.w_full().max_w(px(160.)).h(px(48.)))),
        )
        .child(examples)
}

fn property_divider() -> Div {
    div()
        .w_full()
        .h(px(1.))
        .flex_shrink_0()
        .bg(rgb(theme::ACTION_SEPARATOR))
}

pub(super) fn property_choice(label: &'static str, value: &'static str, arrow: IconName) -> Div {
    row()
        .w_full()
        .flex_nowrap()
        .child(div().flex_1().text_left().child(label))
        .child(div().min_w_0().truncate().child(value))
        .child(icon(arrow))
}

fn brush_controls(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let b = p.brush_settings;
    let coloring = p.drawing_tool == DrawingTool::Brush && b.mode == BrushMode::Coloring;
    let wet = p.drawing_tool == DrawingTool::Brush && b.mode.is_wet();
    let size = p.brush_size_tenths;
    let target = NumberTarget::Brush(p.drawing_tool);
    let mut panel = column()
        .gap(px(6.))
        .child(brush_picker::active_label(ui, p))
        .child(stroke_example(ui, p))
        .child(ui.number_slider(
            "크기",
            target,
            size.into(),
            NumberScale::BrushSize(p.drawing_tool),
            true,
            |n| EditorCommand::Tool(ToolCommand::SetSizeTenths(n as u16)),
        ));
    let opacity = ui.number_slider(
        if wet { "강도" } else { "불투명도" },
        target,
        percent(p.brush_opacity_u16),
        NumberScale::Percent { min: 1 },
        true,
        |n| EditorCommand::Tool(ToolCommand::SetOpacityU16(ratio(n))),
    );
    if p.drawing_tool == DrawingTool::Pencil {
        panel = panel.child(opacity);
    } else {
        let hardness = ui.number_slider(
            "경도",
            target,
            percent(b.hardness_u16),
            NumberScale::Percent { min: 0 },
            true,
            |n| EditorCommand::Tool(ToolCommand::SetHardnessU16(ratio(n))),
        );
        let viewport = ui.window.viewport_size();
        if ui.view.compact_workspace
            && viewport.width >= px(348.)
            && viewport.width <= viewport.height
        {
            panel = panel.child(
                row()
                    .flex_nowrap()
                    .gap_3()
                    .child(opacity.flex_1())
                    .child(hardness.flex_1()),
            );
        } else {
            panel = panel.child(opacity).child(hardness);
        }
    }
    panel = panel.child(ui.number_slider(
        "손떨림 보정",
        target,
        b.smoothing.into(),
        NumberScale::Strength,
        true,
        |n| EditorCommand::Tool(ToolCommand::SetSmoothing(n as u8)),
    ));
    if !wet {
        panel = panel.child(property_divider()).child(taper_controls(ui, p));
    }
    panel = panel.child(property_divider()).gap(px(5.));
    if can_select_brush_mode(p) {
        panel = panel.child(brush_mode_menu(ui, p));
    }
    if brush_tip::available(p) {
        panel = panel.child(brush_tip::button(ui, p, false));
    }
    let open = ui.view.panels.brush_options_open;
    let active = match (b.size_pressure, !coloring && b.opacity_pressure, wet) {
        (true, true, true) => "크기 · 강도",
        (true, true, false) => "크기 · 불투명도",
        (true, false, _) => "크기",
        (false, true, true) => "강도",
        (false, true, false) => "불투명도",
        (false, false, _) => "끔",
    };
    panel = panel.child(
        compact_ghost_button("brush-extra-options")
            .w_full()
            .px_0()
            .min_h(px(if ui.view.compact_workspace { 42. } else { 28. }))
            .accessibility_label("필압 설정")
            .tooltip("펜에 힘을 줄 때 바뀌는 항목과 가장 약하게 누를 때의 값을 고릅니다.")
            .child(property_choice(
                if ui.panel_width < 205. {
                    "필압"
                } else {
                    "필압 설정"
                },
                active,
                if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
            ))
            .on_click(ui.cx.listener(move |v, _, window, cx| {
                v.panels.brush_options_open = !open;
                window.focus(&v.focus, cx);
                cx.notify();
            })),
    );
    if !open {
        return panel;
    }
    if b.legacy_tip && !wet {
        panel = panel
            .child("이전에 저장한 도구 반응입니다. 세부 도구를 선택하면 새로운 반응을 사용합니다.");
    }
    if wet {
        panel = panel.child("현재 레이어의 기존 색에만 작용합니다. 전경색은 사용하지 않습니다.");
    }
    let mut pressure = column().gap_1().child(row().child(ui.option_toggle(
        "크기에 필압 적용",
        EditorCommand::Tool(ToolCommand::SetSizePressure(!b.size_pressure)),
        b.size_pressure,
        true,
    )));
    if b.size_pressure {
        pressure = pressure.child(ui.number_slider(
            "최소 크기",
            target,
            percent(b.size_minimum_u16),
            NumberScale::Percent { min: 0 },
            true,
            |n| EditorCommand::Tool(ToolCommand::SetSizeMinimumU16(ratio(n))),
        ));
    }
    if !coloring {
        pressure = pressure.child(row().child(ui.option_toggle(
            if wet {
                "강도에 필압 적용"
            } else {
                "불투명도에 필압 적용"
            },
            EditorCommand::Tool(ToolCommand::SetOpacityPressure(!b.opacity_pressure)),
            b.opacity_pressure,
            true,
        )));
        if b.opacity_pressure {
            pressure = pressure.child(ui.number_slider(
                if wet {
                    "최소 강도"
                } else {
                    "최소 불투명도"
                },
                target,
                percent(b.opacity_minimum_u16),
                NumberScale::Percent { min: 0 },
                true,
                |n| EditorCommand::Tool(ToolCommand::SetOpacityMinimumU16(ratio(n))),
            ));
        }
    }
    panel.child(pressure)
}

fn option_strip<T: Copy + Eq, const N: usize>(
    ui: &PanelUi,
    choices: [(T, &'static str, &'static str); N],
    current: T,
    command: impl Fn(T) -> ToolCommand,
) -> Div {
    let narrow = ui.panel_width < 176. && !ui.view.compact_workspace;
    let body = if narrow { column().gap_0() } else { row() };
    crate::controls::switch_track(body.w_full())
        .when(narrow, |d| d.rounded_md())
        .children(choices.map(|(value, label, description)| {
            let button = ui
                .command_button(description, EditorCommand::Tool(command(value)), true)
                .tooltip(description)
                .accessibility_label(description)
                .min_w_0()
                .when(!narrow, |b| b.flex_1())
                .min_h(px(if ui.view.compact_workspace { 40. } else { 26. }))
                .child(div().text_size(px(12.)).child(label));
            crate::controls::segment(button, value == current)
        }))
}

fn source_choices(ui: &PanelUi, p: &UiProjection, fill: bool) -> Div {
    let current = if fill {
        p.edit_settings.fill_source
    } else {
        p.edit_settings.source
    };
    column().child(ui.heading("참조 범위")).child(option_strip(
        ui,
        [
            (EditSource::ActiveLayer, "현재", "현재 레이어"),
            (EditSource::ReferenceLayers, "참조", "참조로 지정한 레이어"),
            (EditSource::AllVisible, "보이는 층", "보이는 모든 레이어"),
        ],
        current,
        |source| {
            if fill {
                ToolCommand::SetFillSource(source)
            } else {
                ToolCommand::SetEditSource(source)
            }
        },
    ))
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
            .child(ui.option_toggle(
                "최소 1px 빈틈 보정",
                EditorCommand::Tool(ToolCommand::SetFillAntialias(!edit.fill.antialias)),
                edit.fill.antialias,
                !alpha_lock,
            ));
    }
    panel.child(property_divider()).child(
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
        .child(property_divider())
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
        row().children(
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
        ),
    )
}
