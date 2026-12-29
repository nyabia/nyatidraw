use super::*;
use gpui_kit::component::popover::Popover;
use nyatidraw_editor_ui::brush_library::{BrushShelf, choices};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Source {
    Builtin(&'static str, &'static str),
    Saved(BrushPresetName),
}

#[derive(Clone, Copy)]
pub(super) struct Brush {
    source: Source,
    original: BrushPresetValues,
    working: BrushPresetValues,
    description: &'static str,
}

impl Brush {
    fn builtin(
        id: &'static str,
        name: &'static str,
        description: &'static str,
        values: BrushPresetValues,
    ) -> Self {
        Self {
            source: Source::Builtin(id, name),
            original: values,
            working: values,
            description,
        }
    }

    pub(super) fn saved(name: BrushPresetName, values: BrushPresetValues) -> Self {
        Self {
            source: Source::Saved(name),
            original: values,
            working: values,
            description: "저장한 붓",
        }
    }

    pub(super) fn name(&self) -> &str {
        match &self.source {
            Source::Builtin(_, name) => name,
            Source::Saved(name) => name.as_str(),
        }
    }

    fn modified(self) -> bool {
        !self.original.matches(self.working)
    }
}

fn builtins(tool: DrawingTool, mode: BrushMode, smoothing: u8) -> impl Iterator<Item = Brush> {
    choices(tool, mode).iter().map(move |choice| {
        Brush::builtin(
            choice.id,
            choice.name,
            choice.description,
            choice.with_smoothing(smoothing),
        )
    })
}

fn same_family(a: BrushPresetValues, b: BrushPresetValues) -> bool {
    a.tool == b.tool
        && (a.tool != DrawingTool::Pencil || a.pencil_template == b.pencil_template)
        && a.settings.mode.is_wet() == b.settings.mode.is_wet()
}

#[derive(Default)]
pub(crate) struct BrushSession {
    entries: Vec<Brush>,
    current: Option<Source>,
    requested: Option<Brush>,
    last: Option<BrushPresetValues>,
}

impl BrushSession {
    pub(super) fn shelf(&self, p: &UiProjection) -> BrushShelf {
        let material = self
            .active()
            .map_or(p.brush_settings.material, |b| b.original.settings.material);
        BrushShelf::for_material(material)
    }

    pub(super) fn active(&self) -> Option<Brush> {
        self.entries
            .first()
            .copied()
            .filter(|b| Some(b.source) == self.current)
    }

    fn remember(&mut self, brush: Brush) {
        self.entries.retain(|b| b.source != brush.source);
        self.entries.insert(0, brush);
        self.current = Some(brush.source);
    }

    pub(super) fn select(&mut self, brush: Brush) {
        self.requested = Some(brush);
    }

    fn recall(&self, brush: Brush) -> Brush {
        self.entries
            .iter()
            .find(|entry| entry.source == brush.source)
            .copied()
            .unwrap_or(brush)
    }

    pub(super) fn rename(&mut self, old: BrushPresetName, new: BrushPresetName) {
        if self.current == Some(Source::Saved(old)) {
            self.current = Some(Source::Saved(new));
        }
        for brush in &mut self.entries {
            if brush.source == Source::Saved(old) {
                brush.source = Source::Saved(new);
            }
        }
    }

    pub(crate) fn observe(&mut self, p: &UiProjection, rejected: bool) {
        if rejected {
            self.requested = None;
        }
        self.entries.retain_mut(|brush| {
            let Source::Saved(name) = brush.source else {
                return true;
            };
            let Some(saved) = p.brush_presets.iter().find(|s| s.name == name) else {
                return false;
            };
            if saved.values != brush.original {
                *brush = Brush::saved(name, saved.values);
            }
            true
        });
        let values = BrushPresetValues::from_projection(p);
        if let Some(brush) = self.requested
            && brush.working.matches(values)
            && !matches!(brush.source, Source::Saved(name) if !p.brush_presets.iter().any(|s| s.name == name))
        {
            self.remember(brush);
            self.last = Some(values);
            self.requested = None;
            return;
        }
        if self.last.is_some_and(|last| last.matches(values)) {
            return;
        }
        self.last = Some(values);
        self.requested = None;
        if !values.valid() {
            self.current = None;
            return;
        }
        if let Some(active) = self.active()
            && same_family(active.working, values)
        {
            self.entries[0].working = values;
            return;
        }
        let selected = self
            .entries
            .iter()
            .copied()
            .find(|b| b.working.matches(values))
            .or_else(|| {
                p.brush_presets
                    .iter()
                    .find(|b| b.values.matches(values))
                    .map(|b| Brush::saved(b.name, b.values))
            })
            .or_else(|| {
                builtins(values.tool, values.settings.mode, values.settings.smoothing).find(|b| {
                    same_family(b.original, values) && b.original.settings == values.settings
                })
            });
        if let Some(brush) = selected {
            self.remember(Brush {
                working: values,
                ..brush
            });
        } else {
            self.current = None;
        }
    }

    pub(super) fn suggested_name(&self, p: &UiProjection) -> String {
        let selected = self.active();
        let base = selected.as_ref().map_or("내 붓", |b| b.name());
        let base = if base.len() > 90 { "내 붓" } else { base };
        (1..)
            .map(|n| format!("{base} {n}"))
            .find(|name| !p.brush_presets.iter().any(|b| b.name.as_str() == name))
            .unwrap()
    }
}

fn choose(
    v: &mut EditorView,
    revision: Revision,
    brush: Brush,
    w: &mut Window,
    cx: &mut Context<EditorView>,
) {
    w.focus(&v.focus, cx);
    v.send_at(
        revision,
        EditorCommand::Tool(ToolCommand::ApplyBrushPreset(brush.working)),
        cx,
    );
    if v.notice.is_none() {
        v.panels.brushes.select(brush);
        v.panels.brush_property_open = None;
        v.panels.brush_shelf = None;
        if v.compact_workspace
            && v.compact_page == crate::compact_workspace::Page::Panel(PanelKind::Brush)
            && v.panels.preset_page == artwork::PresetPage::Browse
        {
            v.compact_page = crate::compact_workspace::Page::Canvas;
        }
    }
}

pub(super) fn active_label(ui: &PanelUi, p: &UiProjection) -> Div {
    let active = ui.view.panels.brushes.active();
    let revision = p.revision;
    let label = active.as_ref().map_or("사용자 설정", |b| b.name());
    row()
        .flex_nowrap()
        .w_full()
        .min_h(px(24.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label.to_owned()),
        )
        .when_some(active.filter(|b| b.modified()), |d, mut brush| {
            brush.working = brush.original;
            d.child(
                compact_button("brush-reset")
                    .child(icon(IconName::RotateCcw))
                    .child("원래대로")
                    .tooltip("현재 붓을 처음 설정으로 되돌립니다")
                    .disabled(busy(p))
                    .on_click(
                        ui.cx
                            .listener(move |v, _, w, cx| choose(v, revision, brush, w, cx)),
                    ),
            )
        })
}

pub(super) fn tile(
    ui: &mut PanelUi,
    p: &UiProjection,
    brush: Brush,
    width: f32,
    rail: bool,
) -> Button {
    let brush = ui.view.panels.brushes.recall(brush);
    let selected = ui.view.panels.brushes.current == Some(brush.source);
    let revision = p.revision;
    let values = brush.working;
    let name = brush.name();
    let id = match brush.source {
        Source::Builtin(id, _) => id.to_owned(),
        Source::Saved(name) => format!("saved-{}", name.as_str()),
    };
    let tooltip = format!(
        "{name} · {} px · {}%  {}",
        f32::from(values.size_tenths) / 10.,
        artwork::percent(values.opacity_u16),
        brush.description
    );
    let sample = artwork::preset_sample(ui, p, values);
    let label = if brush.modified() {
        format!("{name} *")
    } else {
        name.to_owned()
    };
    compact_button(id)
        .disabled(
            busy(p)
                || !ui
                    .view
                    .host
                    .supports_command(&EditorCommand::Tool(ToolCommand::ApplyBrushPreset(values))),
        )
        .on_click(
            ui.cx
                .listener(move |v, _, w, cx| choose(v, revision, brush, w, cx)),
        )
        .selected(selected)
        .toggled(selected)
        .accessibility_label(label.clone())
        .tooltip(tooltip)
        .w(px(width))
        .h(px(if rail { 44. } else { 56. }))
        .flex_shrink_0()
        .p_0()
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .h(px(if rail { 36. } else { 32. }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .bg(rgb(artwork::sample_paper(p.brush_color, values.tool)))
                        .children(sample.map(|image| image.w_full().max_w(px(106.)).h(px(32.)))),
                )
                .when(!rail, |d| {
                    d.child(
                        row()
                            .flex_nowrap()
                            .w_full()
                            .px_1()
                            .gap(px(2.))
                            .text_size(px(11.))
                            .when(selected, |r| r.child(icon(IconName::Check)))
                            .child(div().flex_1().min_w_0().truncate().child(label)),
                    )
                }),
        )
}

pub(super) fn local_tiles(ui: &mut PanelUi, p: &UiProjection, shelf: Option<BrushShelf>) -> Div {
    let width = artwork::preset_tile_width(ui);
    let rail = is_panel_rail(ui);
    let mut tiles = row()
        .gap(px(4.))
        .when(ui.horizontal_rail, |d| d.flex_nowrap().flex_shrink_0());
    for brush in builtins(
        p.drawing_tool,
        p.brush_settings.mode,
        p.brush_settings.smoothing,
    ) {
        if shelf.is_none_or(|s| BrushShelf::for_material(brush.original.settings.material) == s) {
            tiles = tiles.child(tile(ui, p, brush, width, rail));
        }
    }
    tiles
}

pub(super) fn popup(
    ui: &PanelUi,
    title: &'static str,
    width: f32,
    content: impl IntoElement,
) -> AnyElement {
    let close = compact_button("close-brush-popup")
        .child(icon(IconName::X))
        .tooltip("닫기")
        .accessibility_label("닫기")
        .min_w(px(if ui.view.compact_workspace { 44. } else { 28. }))
        .min_h(px(if ui.view.compact_workspace { 40. } else { 26. }))
        .on_click(ui.cx.listener(|v, _, w, cx| {
            v.panels.brush_property_open = None;
            w.focus(&v.focus, cx);
            cx.notify();
        }));
    let header = row()
        .flex_nowrap()
        .justify_between()
        .pl_2()
        .pr_1()
        .border_b_1()
        .border_color(rgb(theme::ACTION_SEPARATOR))
        .child(ui.heading(title))
        .child(close);
    ui.view
        .panel_popup(column().gap_0().w(px(width)).child(header).child(content))
}

fn catalogue(ui: &mut PanelUi, p: &UiProjection, width: f32) -> Div {
    let columns = ((width - 12.) / 104.).floor().clamp(2., 4.);
    let tile_width = ((width - 16. - 6. * (columns - 1.)) / columns).floor();
    let mut list = Vec::new();
    let recent = ui
        .view
        .panels
        .brushes
        .entries
        .iter()
        .take(columns as usize)
        .copied()
        .collect();
    let mut section = |label: &'static str, choices: Vec<Brush>| {
        if !choices.is_empty() {
            let mut tiles = row().gap(px(6.)).w_full();
            for brush in choices {
                tiles = tiles.child(tile(ui, p, brush, tile_width, false));
            }
            list.push(
                column()
                    .gap_1()
                    .id(label)
                    .child(ui.heading(label))
                    .child(tiles),
            );
        }
    };
    let smoothing = p.brush_settings.smoothing;
    section("최근 고른 붓", recent);
    section(
        "저장한 붓",
        p.brush_presets
            .iter()
            .map(|b| Brush::saved(b.name, b.values))
            .collect(),
    );
    for (tool, mode, label) in [
        (DrawingTool::Pencil, BrushMode::Soft, "연필"),
        (DrawingTool::Pen, BrushMode::Soft, "펜"),
        (DrawingTool::Brush, BrushMode::Soft, "브러시"),
        (DrawingTool::Brush, BrushMode::Smudge, "문지르기와 흐리기"),
        (DrawingTool::Eraser, BrushMode::Soft, "지우개"),
    ] {
        section(label, builtins(tool, mode, smoothing).collect());
    }
    column().w_full().children(list)
}

pub(super) fn button(ui: &mut PanelUi, p: &UiProjection) -> impl IntoElement {
    let open = ui.view.panels.brush_property_open == Some("모든 붓");
    let view = ui.cx.weak_entity();
    let trigger = compact_button("all-brushes")
        .px_1()
        .tooltip("모든 붓과 저장한 붓에서 고르기")
        .accessibility_label("모든 붓")
        .selected(open)
        .when(is_panel_rail(ui), |b| b.child(icon(IconName::Paintbrush)))
        .when(!is_panel_rail(ui), |b| {
            b.child(
                row()
                    .gap(px(2.))
                    .flex_nowrap()
                    .child("전체 보기")
                    .child(icon(IconName::ChevronDown)),
            )
        })
        .when(ui.view.compact_workspace, |b| b.min_h(px(44.)));
    Popover::new("brush-library")
        .appearance(false)
        .anchor(Anchor::TopLeft)
        .trigger(trigger)
        .open(open)
        .on_open_change(move |open, _, cx| {
            let _ = view.update(cx, |v, cx| {
                if *open || v.panels.brush_property_open == Some("모든 붓") {
                    v.panels.brush_property_open = open.then_some("모든 붓");
                    cx.notify();
                }
            });
        })
        .p_0()
        .when(open, |pop| {
            let size = ui.window.viewport_size();
            let width = (f32::from(size.width) - 24.).clamp(220., 446.);
            let scroll = ui.view.pen_scroll_target("brush-library-scroll");
            let content = catalogue(ui, p, width)
                .id("brush-library-scroll")
                .w(px(width))
                .p_2()
                .text_sm()
                .max_h((size.height - px(142.)).min(px(580.)))
                .track_scroll(scroll.handle())
                .overflow_y_scroll();
            pop.child(popup(ui, "모든 붓", width, scroll.vertical(content)))
        })
}
