use std::cell::Cell;

use nyatidraw_editor_ui::layout_store::{PanelHeights, minimum_width};

use super::*;

const DIVIDER_WIDTH: f32 = 4.;
const TAB_STRIP_HEIGHT: f32 = 29.;
const GRIP_EXTENT: f32 = 14.;
const HORIZONTAL_RAIL_THRESHOLD: f32 = 96.;

fn icon_rail(panel: PanelKind) -> bool {
    matches!(panel, PanelKind::Tools | PanelKind::BrushSizes)
}

#[derive(Clone, Copy)]
pub(super) struct PanelLayout {
    pub width: f32,
    pub height: f32,
    pub horizontal: bool,
    pub narrow: bool,
    pub padding: f32,
}

impl PanelLayout {
    fn new(kind: PanelKind, extent: Size<f32>, tabbed: bool) -> Self {
        let height = extent.height - if tabbed { TAB_STRIP_HEIGHT } else { 0. };
        let horizontal = kind != PanelKind::Canvas
            && height <= HORIZONTAL_RAIL_THRESHOLD
            && extent.width > height;
        let breakpoint = match kind {
            PanelKind::Layers => 230.,
            PanelKind::Viewport | PanelKind::ToolProperties => 168.,
            PanelKind::QuickColors | PanelKind::CanvasActions => 130.,
            PanelKind::Adjustments | PanelKind::Filters | PanelKind::Timeline => 90.,
            PanelKind::Navigator => 160.,
            PanelKind::History => 125.,
            PanelKind::Brush | PanelKind::Color => 102.,
            _ => 0.,
        };
        let narrow = !horizontal && extent.width < breakpoint;
        let rail = narrow || horizontal || icon_rail(kind);
        let padding = if rail { 2. } else { 8. };
        let grip = if tabbed {
            0.
        } else if rail {
            GRIP_EXTENT
        } else {
            22.
        };
        let inset = 2. + 2. * padding;
        Self {
            width: (extent.width - inset - if horizontal { grip } else { 0. }).max(0.),
            height: (height - inset - if horizontal { 0. } else { grip }).max(0.),
            horizontal,
            narrow,
            padding,
        }
    }
}

fn minimum_panel_height(panel: PanelKind) -> f32 {
    match panel {
        PanelKind::Canvas => 96.,
        PanelKind::Layers => 112.,
        PanelKind::Brush => 52.,
        _ => 48.,
    }
}

fn minimum_extent(
    node: &DockNode,
    measure_axis: DockAxis,
    panel_extent: impl Fn(PanelKind) -> f32 + Copy,
) -> f32 {
    match node {
        DockNode::Panel(panel) => panel_extent(*panel),
        DockNode::Tabs { panels, .. } => {
            let (visible, extent) = panels
                .iter()
                .copied()
                .map(panel_extent)
                .filter(|&extent| extent > 0.)
                .fold((0, 0_f32), |(count, max), extent| {
                    (count + 1, max.max(extent))
                });
            if visible > 1 && measure_axis == DockAxis::Vertical {
                extent + TAB_STRIP_HEIGHT
            } else {
                extent
            }
        }
        DockNode::Split {
            axis,
            first,
            second,
            ..
        } => {
            let first = minimum_extent(first, measure_axis, panel_extent);
            let second = minimum_extent(second, measure_axis, panel_extent);
            if *axis == measure_axis && first > 0. && second > 0. {
                first + second + DIVIDER_WIDTH
            } else {
                first.max(second)
            }
        }
    }
}

fn stack_min_height(node: &DockNode) -> f32 {
    minimum_extent(node, DockAxis::Vertical, minimum_panel_height)
}

fn restore_stack_heights(node: &mut DockNode, height: f32, heights: &PanelHeights) -> bool {
    let DockNode::Split {
        axis,
        first,
        second,
        first_per_mille,
    } = node
    else {
        return false;
    };
    if *axis == DockAxis::Horizontal {
        return restore_stack_heights(first, height, heights)
            | restore_stack_heights(second, height, heights);
    }
    let extent = (height - DIVIDER_WIDTH).max(0.);
    let mut changed = false;
    if let DockNode::Panel(panel) = **first
        && let Some(saved) = heights.get(panel)
    {
        let min = stack_min_height(first);
        let max = extent - stack_min_height(second);
        if min <= max {
            let ratio = resize_ratio(f32::from(saved).clamp(min, max), extent);
            changed = *first_per_mille != ratio;
            *first_per_mille = ratio;
        }
    }
    let first_height = split_offset(
        extent,
        *first_per_mille,
        stack_min_height(first),
        stack_min_height(second),
    );
    changed
        | restore_stack_heights(first, first_height, heights)
        | restore_stack_heights(second, extent - first_height, heights)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum CompactPanels {
    #[default]
    Tools,
    Artwork,
    Collapsed,
}

pub(super) struct PendingResize {
    receipt: u128,
    split: usize,
    ratio: u16,
    previous: Rc<DockTree>,
}

#[derive(Clone, Copy)]
pub(crate) struct PanelDrag(pub PanelKind);

impl Render for PanelDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .bg(rgb(crate::theme::ACTIVE_PANEL))
            .text_color(white())
            .child(title(self.0))
    }
}

fn drag_handle(kind: PanelKind, cx: &Context<EditorView>) -> Stateful<Div> {
    let view = cx.weak_entity();
    div()
        .id(("panel-handle", kind as usize))
        .px_1()
        .cursor_move()
        .bg(rgb(crate::theme::PANEL_HEADER))
        .on_drag(PanelDrag(kind), move |drag, _, _, cx| {
            let _ = view.update(cx, |v, cx| {
                v.host.document_canvas_dock_drag(true);
                cx.notify();
            });
            cx.new(|_| *drag)
        })
}

pub(crate) fn handle(
    kind: PanelKind,
    label: &'static str,
    cx: &Context<EditorView>,
) -> Stateful<Div> {
    drag_handle(kind, cx)
        .when(label != "⠿", |d| d.child(label))
        .when(label == "⠿", |d| {
            d.h(px(26.))
                .justify_center()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(
                    (0..4).map(|_| div().w(px(3.)).h(px(2.)).bg(rgb(crate::theme::DRAG_GRIP))),
                )
        })
}

fn rail_handle(kind: PanelKind, horizontal_rail: bool, cx: &Context<EditorView>) -> Stateful<Div> {
    drag_handle(kind, cx)
        .aria_label(title(kind))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .when(horizontal_rail, |d| {
            d.w(px(GRIP_EXTENT)).h_full().flex_col()
        })
        .when(!horizontal_rail, |d| d.w_full().h(px(GRIP_EXTENT)))
        .children((0..4).map(move |_| {
            let (width, height) = if horizontal_rail { (4., 2.) } else { (2., 4.) };
            div()
                .w(px(width))
                .h(px(height))
                .bg(rgb(crate::theme::DRAG_GRIP))
        }))
}

pub(super) fn title(panel: PanelKind) -> &'static str {
    match panel {
        PanelKind::Canvas => "캔버스",
        PanelKind::Tools => "도구",
        PanelKind::Brush => "세부 도구",
        PanelKind::ToolProperties => "도구 속성",
        PanelKind::BrushSizes => "크기 빠른 선택",
        PanelKind::Color => "색상",
        PanelKind::Layers => "레이어",
        PanelKind::History => "히스토리",
        PanelKind::Navigator => "내비게이터",
        PanelKind::CanvasActions => "레이어·편집",
        PanelKind::Adjustments => "색상 보정",
        PanelKind::Filters => "필터",
        PanelKind::Timeline => "타임라인",
        PanelKind::Viewport => "보기",
        PanelKind::QuickColors => "최근 색상",
    }
}

impl EditorView {
    pub(super) fn top_toolbar_target(
        &self,
        kind: PanelKind,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(("top-toolbar", kind as usize))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .drag_over::<PanelDrag>(move |style, drag, _, _| {
                if drag.0.is_toolbar() && drag.0 != kind {
                    style.bg(rgb(crate::theme::DOCK_TARGET))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |view, drag: &PanelDrag, _, cx| {
                if drag.0.is_toolbar() && drag.0 != kind {
                    view.send(
                        EditorCommand::Dock(DockCommand::MoveToolbarToTop {
                            panel: drag.0,
                            before: Some(kind),
                        }),
                        cx,
                    );
                }
            }))
            .child(self.pen_native(handle(kind, "⠿", cx)))
            .child(content)
    }

    pub(super) fn visible(&self, panel: PanelKind) -> bool {
        self.enabled_panel(panel)
            && (!self.compact_dock
                || match panel {
                    PanelKind::Canvas | PanelKind::Tools => true,
                    PanelKind::Brush | PanelKind::BrushSizes | PanelKind::ToolProperties => {
                        self.compact_panels == CompactPanels::Tools
                    }
                    _ => panel.is_toolbar() || self.compact_panels == CompactPanels::Artwork,
                })
    }

    pub(super) fn enabled_panel(&self, panel: PanelKind) -> bool {
        self.host.panel_visible(match panel {
            PanelKind::Tools => "tools",
            PanelKind::Brush | PanelKind::BrushSizes | PanelKind::ToolProperties => "brush",
            PanelKind::Color | PanelKind::QuickColors => "colors",
            PanelKind::Layers => "layers",
            PanelKind::History => "history",
            PanelKind::Navigator => "navigator",
            PanelKind::Canvas => return true,
            PanelKind::CanvasActions
            | PanelKind::Viewport
            | PanelKind::Adjustments
            | PanelKind::Filters
            | PanelKind::Timeline => "toolbar",
        })
    }
    pub(super) fn dock_min_width(&self, node: &DockNode, compact: bool) -> f32 {
        self.dock_min_extent(node, DockAxis::Horizontal, compact)
    }

    fn dock_min_extent(&self, node: &DockNode, measure_axis: DockAxis, compact: bool) -> f32 {
        minimum_extent(node, measure_axis, |kind| {
            if !(if compact {
                self.visible(kind)
            } else {
                self.enabled_panel(kind)
            }) {
                return 0.;
            }
            if compact && self.panels.expanded_dock == Some(kind) {
                return match measure_axis {
                    DockAxis::Horizontal => 300.,
                    DockAxis::Vertical => 352.,
                };
            }
            match measure_axis {
                DockAxis::Vertical => minimum_panel_height(kind),
                DockAxis::Horizontal if !compact => match kind {
                    PanelKind::Brush | PanelKind::ToolProperties => 180.,
                    PanelKind::Layers => 230.,
                    PanelKind::Navigator | PanelKind::Color => 214.,
                    _ => f32::from(minimum_width(kind)),
                },
                DockAxis::Horizontal
                    if compact && self.compact_dock && kind == PanelKind::Canvas =>
                {
                    96.
                }
                DockAxis::Horizontal => f32::from(minimum_width(kind)),
            }
        })
    }

    pub(super) fn compact_dock_controls(&self, cx: &mut Context<Self>) -> Div {
        let mut controls = div().flex().flex_shrink_0().items_center().gap_1().px_1();
        for (label, group) in [
            ("속성", CompactPanels::Tools),
            ("색·레이어", CompactPanels::Artwork),
        ] {
            let opened = self.compact_panels == group;
            controls = controls.child(
                action_control(label, true)
                    .when(opened, |button| button.bg(rgb(crate::theme::ACTIVE_PANEL)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.compact_panels = if opened {
                            CompactPanels::Collapsed
                        } else {
                            group
                        };
                        cx.notify();
                    })),
            );
        }
        controls
    }
    pub(super) fn dock_node(
        &mut self,
        node: &DockNode,
        id: usize,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let measured = self.panels.dock_height;
        let height = f32::from(measured.unwrap_or(window.viewport_size().height));
        let view = cx.weak_entity();
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .children(self.legacy_height_seed(cx))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let height = bounds.size.height;
                        if measured != Some(height) {
                            let view = view.clone();
                            window.defer(cx, move |_, cx| {
                                let _ = view.update(cx, |view, cx| {
                                    if view.panels.dock_height != Some(height) {
                                        view.panels.dock_height = Some(height);
                                        cx.notify();
                                    }
                                });
                            });
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(self.dock_subtree(node, id, size(width, height), window, cx))
            .into_any_element()
    }

    fn dock_subtree(
        &mut self,
        node: &DockNode,
        id: usize,
        extent: Size<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            DockNode::Split {
                axis,
                first_per_mille,
                first,
                second,
            } => {
                let min_first = self.dock_min_extent(first, *axis, true);
                let min_second = self.dock_min_extent(second, *axis, true);
                if min_first == 0. {
                    return self.dock_subtree(second, id * 2 + 1, extent, window, cx);
                }
                if min_second == 0. {
                    return self.dock_subtree(first, id * 2, extent, window, cx);
                }
                let horizontal = *axis == DockAxis::Horizontal;
                let resize = self
                    .resizing
                    .or_else(|| {
                        self.pending_dock_resize.as_ref().and_then(|pending| {
                            (*pending.previous == self.projection.dock)
                                .then_some((pending.split, pending.ratio))
                        })
                    })
                    .filter(|(key, _)| *key == id);
                let ratio = resize.map_or(*first_per_mille, |(_, ratio)| ratio);
                let length = if horizontal {
                    extent.width
                } else {
                    extent.height
                };
                let room = (length - DIVIDER_WIDTH).max(0.);
                let mut offset = split_offset(room, ratio, min_first, min_second);
                if !self.compact_dock && resize.is_none() && node.uses_default_column_width() {
                    let min = self.dock_min_width(first, false).max(min_first);
                    let max = room - self.dock_min_width(second, false).max(min_second);
                    if min <= max {
                        offset = offset.clamp(min, max);
                    }
                }
                let (first_extent, second_extent) = if horizontal {
                    (
                        size(offset, extent.height),
                        size(room - offset, extent.height),
                    )
                } else {
                    (
                        size(extent.width, offset),
                        size(extent.width, room - offset),
                    )
                };
                let projection = self.projection.clone();
                let divider = div()
                    .id(("split-handle", id))
                    .focusable()
                    .tab_index(0)
                    .flex_shrink_0()
                    .bg(rgb(crate::theme::PANEL_DIVIDER))
                    .cursor(if horizontal {
                        CursorStyle::ResizeLeftRight
                    } else {
                        CursorStyle::ResizeUpDown
                    })
                    .when(horizontal, |d| d.w(px(DIVIDER_WIDTH)).h_full())
                    .when(!horizontal, |d| d.h(px(DIVIDER_WIDTH)).w_full())
                    .hover(|s| s.bg(rgb(crate::theme::DOCK_TARGET)))
                    .focus_visible(|s| s.bg(rgb(crate::theme::DOCK_TARGET)))
                    .on_key_down(cx.listener(move |view, e: &KeyDownEvent, _, cx| {
                        let key = e.keystroke.key.as_str();
                        let step = if e.keystroke.modifiers.shift {
                            40.
                        } else {
                            12.
                        };
                        let high = room - min_second;
                        let next = match (horizontal, key) {
                            (_, "home") => min_first,
                            (_, "end") => high,
                            (true, "left") | (false, "up") => offset - step,
                            (true, "right") | (false, "down") => offset + step,
                            _ => return,
                        };
                        cx.stop_propagation();
                        if min_first >= high {
                            return;
                        }
                        let ratio = resize_ratio(next.clamp(min_first, high), room);
                        view.save_split_ratio(id, ratio, None, cx);
                    }))
                    .on_drag(SplitDrag { id, projection }, |drag, _, _, cx| {
                        cx.new(|_| drag.clone())
                    });

                div()
                    .relative()
                    .size_full()
                    .flex()
                    .min_w_0()
                    .min_h_0()
                    .when(!horizontal, |d| d.flex_col())
                    .on_drag_move(cx.listener(move |v, e: &DragMoveEvent<SplitDrag>, _, cx| {
                        if e.drag(cx).id != id {
                            return;
                        }
                        let (offset, length) = if horizontal {
                            (e.event.position.x - e.bounds.origin.x, e.bounds.size.width)
                        } else {
                            (e.event.position.y - e.bounds.origin.y, e.bounds.size.height)
                        };
                        if length <= px(0.) {
                            return;
                        }
                        let ratio = resize_ratio(
                            f32::from(offset) - DIVIDER_WIDTH / 2.,
                            f32::from(length) - DIVIDER_WIDTH,
                        );
                        if v.resizing != Some((id, ratio)) {
                            v.resizing = Some((id, ratio));
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .when(horizontal, |d| d.w(px(offset)).h_full())
                            .when(!horizontal, |d| d.w_full().h(px(offset)))
                            .flex_shrink_0()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.dock_subtree(first, id * 2, first_extent, window, cx)),
                    )
                    .child(divider)
                    .child(
                        div().flex_1().min_w_0().min_h_0().overflow_hidden().child(
                            self.dock_subtree(second, id * 2 + 1, second_extent, window, cx),
                        ),
                    )
                    .into_any_element()
            }
            DockNode::Panel(p) => self.dock_panel(*p, extent, None, window, cx),
            DockNode::Tabs { active, panels } => {
                let Some(selected) = panels
                    .get(*active)
                    .copied()
                    .filter(|p| self.visible(*p))
                    .or_else(|| panels.iter().copied().find(|p| self.visible(*p)))
                else {
                    return div().into_any_element();
                };
                let mut visible = panels.iter().copied().filter(|p| self.visible(*p));
                let (Some(first_tab), Some(_)) = (visible.next(), visible.next()) else {
                    return self.dock_panel(selected, extent, None, window, cx);
                };
                let scroll = self.pen_scroll_target(("dock-tab-scroll", first_tab as usize));
                let mut tabs = div()
                    .id(("dock-tabs", id))
                    .flex()
                    .flex_nowrap()
                    .overflow_hidden()
                    .overflow_x_scroll()
                    .track_scroll(scroll.handle())
                    .h(px(TAB_STRIP_HEIGHT))
                    .flex_shrink_0()
                    .px_1()
                    .pt(px(2.))
                    .gap(px(3.))
                    .role(Role::TabList)
                    .bg(rgb(crate::theme::TAB_STRIP));
                for p in panels.iter().copied().filter(|p| self.visible(*p)) {
                    tabs = tabs.child(
                        self.pen_native(
                            self.protect_panel_touch(
                                p,
                                handle(p, title(p), cx)
                                    .role(Role::Tab)
                                    .aria_label(title(p))
                                    .aria_selected(p == selected)
                                    .focusable()
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .flex()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .items_center()
                                    .h(px(25.))
                                    .px(px(10.))
                                    .rounded_none()
                                    .hover(|s| s.bg(rgb(crate::theme::PANEL)))
                                    .focus_visible(|s| {
                                        s.border_b_2().border_color(rgb(crate::theme::FOREGROUND))
                                    })
                                    .when(p == selected, |d| {
                                        d.bg(rgb(crate::theme::PANEL))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .border_b_2()
                                            .border_color(rgb(crate::theme::ACTIVE_TAB_LINE))
                                    })
                                    .when(p != selected, |tab| {
                                        tab.on_key_down(cx.listener(
                                            move |view, e: &KeyDownEvent, _, cx| {
                                                if matches!(
                                                    e.keystroke.key.as_str(),
                                                    "enter" | "space"
                                                ) {
                                                    cx.stop_propagation();
                                                    view.send(
                                                        EditorCommand::Dock(
                                                            DockCommand::ActivatePanel(p),
                                                        ),
                                                        cx,
                                                    );
                                                }
                                            },
                                        ))
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                view.send(
                                                    EditorCommand::Dock(
                                                        DockCommand::ActivatePanel(p),
                                                    ),
                                                    cx,
                                                )
                                            }),
                                        )
                                    }),
                            ),
                        ),
                    );
                }
                let tabs = crate::touch_regions::pen_scroll(
                    tabs,
                    &scroll,
                    crate::PenScrollAxis::Horizontal,
                );
                self.dock_panel(selected, extent, Some(tabs), window, cx)
            }
        }
    }

    fn legacy_height_seed(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.compact_dock
            || cx.has_active_drag()
            || !matches!(self.projection.workspace, WorkspaceProjection::Ready)
        {
            return None;
        }
        let heights = self.host.take_legacy_panel_heights()?;
        let layout = DockTree::safe_default();
        if layout != self.projection.dock {
            return None;
        }
        let view = cx.weak_entity();
        let revision = self.projection.revision;
        let epoch = self.epoch;
        Some(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let mut root = layout.root().clone();
                    let height = f32::from(bounds.size.height);
                    if height < stack_min_height(&root)
                        || !restore_stack_heights(&mut root, height, &heights)
                    {
                        return;
                    }
                    let Ok(restored) = DockTree::with_top(root, layout.top().to_vec()) else {
                        return;
                    };
                    window.defer(cx, move |_, cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.host.project_epoch() != epoch {
                                return;
                            }
                            let snapshot = view.host.snapshot();
                            if snapshot.revision == revision && snapshot.dock == layout {
                                view.send_at(
                                    revision,
                                    EditorCommand::Dock(DockCommand::Replace(restored)),
                                    cx,
                                );
                            }
                        });
                    });
                },
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    fn dock_panel(
        &mut self,
        kind: PanelKind,
        extent: Size<f32>,
        header: Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.visible(kind) {
            return div().into_any_element();
        }
        let layout = PanelLayout::new(kind, extent, header.is_some());
        let horizontal_rail = layout.horizontal;
        let strip = layout.narrow || horizontal_rail;
        let expanded = self.panels.expanded_dock == Some(kind);
        let toggle = (expanded || (strip && !icon_rail(kind) && !kind.is_toolbar())).then(|| {
            let label = if expanded {
                "원래 크기로"
            } else {
                "패널 펼치기"
            };
            let button = controls::compact_ghost_button(("expand-panel", kind as usize))
                .flex_shrink_0()
                .accessibility_label(format!("{} {label}", title(kind)))
                .tooltip(label)
                .label(if expanded { label } else { "↗" })
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.panels.expanded_dock = (!expanded).then_some(kind);
                    window.focus(&view.focus, cx);
                    cx.notify();
                }));
            self.protect_panel_touch(kind, button)
        });
        let grip = (header.is_none() && kind != PanelKind::Canvas).then(|| {
            let handle = if icon_rail(kind) || strip {
                rail_handle(kind, horizontal_rail, cx)
            } else {
                handle(kind, title(kind), cx).w_full().flex_shrink_0()
            };
            self.protect_panel_touch(kind, handle)
        });
        let panel = if kind == PanelKind::Canvas {
            self.canvas_drawn = true;
            self.canvas_workspace(window, cx)
        } else if kind.is_toolbar() && kind != PanelKind::QuickColors {
            div()
                .flex_shrink_0()
                .child(self.toolbar(kind, horizontal_rail, layout.narrow, window, cx))
                .into_any_element()
        } else {
            panels::docked_panel(kind, layout, self, window, cx)
        };
        let body = div()
            .id(("panel-scroll", kind as usize))
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(kind == PanelKind::Color && !strip, |d| {
                d.child(self.wheel.measure_panel())
            })
            .child(panel);
        let body = if kind == PanelKind::Layers {
            body.overflow_hidden().into_any_element()
        } else if !strip && matches!(kind, PanelKind::Canvas | PanelKind::Navigator) {
            body.into_any_element()
        } else {
            let key = if horizontal_rail {
                "dock-panel-scroll-x"
            } else {
                "dock-panel-scroll-y"
            };
            let scroll = self.pen_scroll_target((key, kind as usize));
            let (body, axis) = if horizontal_rail {
                (
                    body.flex()
                        .items_center()
                        .overflow_hidden()
                        .overflow_x_scroll(),
                    crate::PenScrollAxis::Horizontal,
                )
            } else {
                (
                    body.flex().flex_col().overflow_hidden().overflow_y_scroll(),
                    crate::PenScrollAxis::Vertical,
                )
            };
            crate::touch_regions::pen_scroll(body.track_scroll(scroll.handle()), &scroll, axis)
        };
        let hint = self
            .dock_hint
            .filter(|(target, _)| *target == kind)
            .map(|(_, position)| position);
        let drop_bounds = Rc::new(Cell::new(None));
        let measure_bounds = drop_bounds.clone();
        div()
            .id(("dock-panel", kind as usize))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .border_1()
            .border_color(rgb(crate::theme::PANEL_DIVIDER))
            // The separate canvas surface cannot display GPUI above itself.
            .when(kind == PanelKind::Canvas, |d| d.p(px(3.)))
            .bg(rgb(crate::theme::PANEL))
            .overflow_hidden()
            .on_drag_move(
                cx.listener(move |view, e: &DragMoveEvent<PanelDrag>, _, cx| {
                    if e.drag(cx).0 == kind {
                        return;
                    }
                    let target = dock_position(e.bounds, e.event.position).map(|pos| (kind, pos));
                    if view.dock_hint != target
                        && (target.is_some()
                            || view.dock_hint.is_some_and(|(target, _)| target == kind))
                    {
                        view.dock_hint = target;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(move |view, drag: &PanelDrag, window, cx| {
                if drag.0 != kind
                    && let Some(position) = drop_bounds
                        .get()
                        .and_then(|bounds| dock_position(bounds, window.mouse_position()))
                {
                    view.send(
                        EditorCommand::Dock(DockCommand::MovePanel {
                            panel: drag.0,
                            target: kind,
                            position,
                        }),
                        cx,
                    );
                }
            }))
            .child(
                canvas(
                    move |bounds, _, _| measure_bounds.set(Some(bounds)),
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .when(!horizontal_rail, |d| d.flex_col())
                    .children(grip)
                    .children(toggle)
                    .child(body),
            )
            .children(hint.map(drop_marker))
            .into_any_element()
    }
}

#[derive(Clone)]
pub(super) struct SplitDrag {
    id: usize,
    projection: Rc<UiProjection>,
}

impl Render for SplitDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn dock_position(bounds: Bounds<Pixels>, point: Point<Pixels>) -> Option<DockPosition> {
    if !bounds.contains(&point) {
        return None;
    }
    let relative = point - bounds.origin;
    let x = f32::from(relative.x) / f32::from(bounds.size.width).max(1.);
    let y = f32::from(relative.y) / f32::from(bounds.size.height).max(1.);
    Some(if x < 0.25 {
        DockPosition::Left
    } else if x > 0.75 {
        DockPosition::Right
    } else if y < 0.25 {
        DockPosition::Top
    } else if y > 0.75 {
        DockPosition::Bottom
    } else {
        DockPosition::Tab
    })
}

fn split_offset(room: f32, ratio: u16, min_first: f32, min_second: f32) -> f32 {
    if min_first + min_second <= room {
        (room * f32::from(ratio) / 1000.).clamp(min_first, room - min_second)
    } else {
        room * min_first / (min_first + min_second)
    }
}

fn resize_ratio(offset: f32, room: f32) -> u16 {
    (offset / room.max(1.) * 1000.).clamp(1., 999.).round() as u16
}

fn drop_marker(position: DockPosition) -> Div {
    let marker = div().absolute().bg(rgb(crate::theme::DOCK_TARGET));
    match position {
        DockPosition::Left => marker.left_0().top_0().bottom_0().w(px(3.)),
        DockPosition::Right => marker.right_0().top_0().bottom_0().w(px(3.)),
        DockPosition::Top => marker.top_0().left_0().right_0().h(px(3.)),
        DockPosition::Bottom => marker.bottom_0().left_0().right_0().h(px(3.)),
        DockPosition::Tab => div()
            .absolute()
            .inset_0()
            .border(px(3.))
            .border_color(rgb(crate::theme::DOCK_TARGET)),
    }
}

impl EditorView {
    pub(super) fn finish_resize(&mut self, drag: &SplitDrag, cx: &mut Context<Self>) {
        let Some((id, ratio)) = self.resizing.take() else {
            return;
        };
        if id != drag.id {
            return;
        }
        self.panels.expanded_dock = None;
        self.save_split_ratio(id, ratio, Some(&drag.projection.dock), cx);
    }

    pub(super) fn poll_dock_resize(&mut self) {
        if let Some(receipt) = self
            .pending_dock_resize
            .as_ref()
            .map(|pending| pending.receipt)
            && let Some(result) = self.host.take_command_result(receipt)
        {
            self.pending_dock_resize = None;
            self.notice = result.err();
        }
    }

    fn save_split_ratio(
        &mut self,
        id: usize,
        ratio: u16,
        expected: Option<&DockTree>,
        cx: &mut Context<Self>,
    ) {
        self.poll_dock_resize();
        let snapshot = self.host.snapshot();
        let dock = snapshot.dock;
        if self.pending_dock_resize.is_some() || expected.is_some_and(|expected| *expected != dock)
        {
            return;
        }
        let mut root = dock.root().clone();
        let mut node = &mut root;
        let depth = id.ilog2();
        for shift in (0..depth).rev() {
            let DockNode::Split { first, second, .. } = node else {
                return;
            };
            node = if id & (1 << shift) == 0 {
                first
            } else {
                second
            };
        }
        if let DockNode::Split {
            first_per_mille, ..
        } = node
        {
            if *first_per_mille == ratio {
                return;
            }
            *first_per_mille = ratio;
            if let Ok(layout) = DockTree::with_top(root, dock.top().to_vec()) {
                let command = EditorCommand::Dock(DockCommand::Replace(layout));
                if expected.is_some() {
                    match self.host.begin_tracked_command(snapshot.revision, command) {
                        Ok(Some(receipt)) => {
                            self.pending_dock_resize = Some(PendingResize {
                                receipt,
                                split: id,
                                ratio,
                                previous: Rc::new(dock),
                            })
                        }
                        Ok(None) => self.notice = None,
                        Err(error) => self.notice = Some(error),
                    }
                    cx.notify();
                } else {
                    self.send_at(snapshot.revision, command, cx);
                }
            }
        }
    }
}
