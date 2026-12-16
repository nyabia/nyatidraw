use super::*;
use gpui_kit::component::{
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
};

mod appearance;
mod menu;

const LAYER_INLINE_WIDTH: f32 = 224.;
const LAYER_RAIL_TILE: f32 = 36.;

#[derive(Default)]
pub(super) struct LayerInteraction {
    rows: BTreeMap<LayerTreeNodeId, LayerRow>,
    menu: Option<menu::LayerMenu>,
    rename: Option<LayerRename>,
    correction: Option<LayerId>,
    settings: Option<LayerSettings>,
    short_panel: Option<bool>,
}

struct LayerSettings {
    node: LayerTreeNodeId,
    anchored: bool,
}

#[derive(Clone)]
struct LayerRow {
    focus: FocusHandle,
    options: FocusHandle,
    rendered: bool,
}

struct LayerRename {
    node: LayerTreeNodeId,
    input: Entity<InputState>,
    _events: Subscription,
}

// The row has its own hit target. Child controls, including disabled controls,
// consume presses before the row starts tracking a click.
fn row_control(id: &'static str, control: impl IntoElement) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .child(control)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
}

fn select_row(
    v: &mut EditorView,
    id: LayerTreeNodeId,
    focus: &FocusHandle,
    active_raster: bool,
    revision: Revision,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) {
    window.focus(focus, cx);
    match id {
        LayerTreeNodeId::Raster(layer) if !active_raster => {
            v.send_at(
                revision,
                EditorCommand::Layer(LayerCommand::SetActive(layer)),
                cx,
            );
            if v.notice.is_none() {
                v.panels.group = None;
            }
        }
        LayerTreeNodeId::Raster(_) => {
            if v.panels.group.take().is_some() {
                cx.notify();
            }
        }
        LayerTreeNodeId::Group(group) => {
            if v.panels.group != Some(group) {
                v.panels.group = Some(group);
                cx.notify();
            }
        }
    }
}

pub(super) fn target_button(
    ui: &PanelUi,
    p: &UiProjection,
    layer: &LayerProjection,
    target: RasterEditTarget,
) -> Button {
    target_button_with_focus(ui, p, layer, target, ui.view.focus.clone())
}

fn target_button_with_focus(
    ui: &PanelUi,
    p: &UiProjection,
    layer: &LayerProjection,
    target: RasterEditTarget,
    focus: FocusHandle,
) -> Button {
    let (label, command) = match target {
        RasterEditTarget::Image(id) => (
            "이미지 편집",
            if layer.mask.is_some() {
                EditorCommand::Mask(MaskCommand::SelectImage(id))
            } else {
                EditorCommand::Layer(LayerCommand::SetActive(id))
            },
        ),
        RasterEditTarget::Mask { layer: id, .. } => (
            "마스크 편집",
            EditorCommand::Mask(MaskCommand::SelectMask(id)),
        ),
    };
    let active = p.raster_target == Some(target);
    let disabled_mask = matches!(target, RasterEditTarget::Mask { .. })
        && layer.mask.is_some_and(|mask| !mask.enabled);
    compact_ghost_button(label)
        .accessibility_label(if disabled_mask {
            format!("{} {label} · 사용 중지", layer.name)
        } else {
            format!("{} {label}", layer.name)
        })
        .tooltip(if disabled_mask {
            "마스크 사용 중지"
        } else {
            label
        })
        .toggled(active)
        .disabled(
            busy(p)
                || (matches!(target, RasterEditTarget::Mask { .. }) && layer.locked)
                || !ui.view.host.supports_command(&command),
        )
        .on_click(ui.cx.listener({
            let revision = p.revision;
            move |v, _, window, cx| {
                cx.stop_propagation();
                window.focus(&focus, cx);
                if !active {
                    v.send_at(revision, command.clone(), cx);
                    if v.notice.is_some() {
                        return;
                    }
                }
                if v.panels.group.take().is_some() {
                    cx.notify();
                }
            }
        }))
}

fn edit_target(
    ui: &PanelUi,
    p: &UiProjection,
    layer: &LayerProjection,
    target: RasterEditTarget,
    image: Option<Img>,
    row_focus: FocusHandle,
) -> Stateful<Div> {
    let mask = matches!(target, RasterEditTarget::Mask { .. });
    let active = p.raster_target == Some(target);
    let rail = is_panel_rail(ui);
    let (width, height) = if rail {
        (LAYER_RAIL_TILE, LAYER_RAIL_TILE)
    } else if ui.panel_width < LAYER_INLINE_WIDTH {
        (if mask { 34. } else { 42. }, 42.)
    } else {
        (if mask { 36. } else { 50. }, 50.)
    };
    let backdrop = div().relative().size_full();
    let backdrop = if mask {
        backdrop.bg(black())
    } else {
        backdrop.child(checkerboard())
    };
    let button = target_button_with_focus(ui, p, layer, target, row_focus)
        .w(px(width))
        .h(px(height))
        .p_0()
        .child(
            div()
                .relative()
                .size_full()
                .overflow_hidden()
                .child(backdrop.when_some(image, |b, img| {
                    b.child(img.absolute().inset_0().size_full())
                }))
                .when(mask && !rail, |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .bg(rgba(0x202020dd))
                            .text_color(white())
                            .text_size(px(10.))
                            .line_height(px(13.))
                            .text_center()
                            .child("마스크"),
                    )
                })
                .when(mask && layer.mask.is_some_and(|mask| !mask.enabled), |d| {
                    d.child(disabled_mask_mark())
                })
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(rgb(0x363636))
                        .when(active, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset(px(1.))
                                    .border_2()
                                    .border_color(rgb(0xf5f5f5)),
                            )
                        }),
                ),
        );
    row_control(
        if mask {
            "mask-control"
        } else {
            "image-control"
        },
        button,
    )
}

fn raster_edit_targets(
    ui: &mut PanelUi,
    p: &UiProjection,
    layer: &LayerProjection,
    layer_id: LayerId,
    thumbnails: &nyatidraw_editor_ui::preview::LayerThumbnailSnapshot,
    focus: &FocusHandle,
) -> [Option<Stateful<Div>>; 2] {
    let frame = thumbnails.frames.get(&layer_id);
    let image_key = Thumbnail::Layer(layer_id);
    let image = frame
        .and_then(|f| ui.thumbnail(image_key, &f.data_uri))
        .or_else(|| ui.cached_thumbnail(image_key));
    let image = edit_target(
        ui,
        p,
        layer,
        RasterEditTarget::Image(layer_id),
        image,
        focus.clone(),
    );
    let mask = layer.mask.map(|mask| {
        let mask_key = Thumbnail::Mask(mask.id);
        let image = frame
            .and_then(|f| f.mask.as_ref())
            .filter(|f| f.mask == mask.id)
            .and_then(|f| ui.thumbnail(mask_key, &f.data_uri))
            .or_else(|| ui.cached_thumbnail(mask_key));
        edit_target(
            ui,
            p,
            layer,
            RasterEditTarget::Mask {
                layer: layer_id,
                mask: mask.id,
            },
            image,
            focus.clone(),
        )
    });
    [Some(image), mask]
}

fn disabled_mask_mark() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds, (), window, _| {
            let mut slash = PathBuilder::stroke(px(2.));
            slash.move_to(point(bounds.left() + px(2.), bounds.top() + px(2.)));
            slash.line_to(point(bounds.right() - px(2.), bounds.bottom() - px(2.)));
            if let Ok(path) = slash.build() {
                window.paint_path(path, rgb(0xf27575));
            }
        },
    )
    .absolute()
    .inset_0()
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum DropPosition {
    Above,
    Inside,
    Below,
}

#[derive(Clone)]
struct LayerDrag {
    node: LayerTreeNodeId,
    revision: Revision,
    label: String,
}

impl Render for LayerDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(cx.theme().background)
            .px_2()
            .py_1()
            .child(self.label.clone())
    }
}

fn reorder(
    p: &UiProjection,
    source: LayerTreeNodeId,
    target: LayerTreeNodeId,
    position: DropPosition,
) -> Option<LayerCommand> {
    if source == target {
        return None;
    }
    let moving = p.layers.iter().find(|l| l.id == source)?;
    let destination = p.layers.iter().find(|l| l.id == target)?;
    let (parent, mut index) = match position {
        DropPosition::Above => (destination.parent, destination.index + 1),
        DropPosition::Below => (destination.parent, destination.index),
        DropPosition::Inside => {
            let LayerTreeNodeId::Group(group) = target else {
                return None;
            };
            (group, p.layers.iter().filter(|l| l.parent == group).count())
        }
    };
    let mut ancestor = parent;
    while let Some(node) = p
        .layers
        .iter()
        .find(|n| n.id == LayerTreeNodeId::Group(ancestor))
    {
        if node.id == source {
            return None;
        }
        ancestor = node.parent;
    }
    if moving.parent == parent {
        if moving.index < index {
            index -= 1;
        }
        if moving.index == index {
            return None;
        }
    }
    Some(LayerCommand::Reorder {
        node: source,
        new_parent: parent,
        index,
    })
}

fn action_face(button: Button) -> Button {
    use gpui_kit::component::button::ButtonVariants;
    button
        .secondary()
        .outline()
        .h(px(26.))
        .border_color(rgb(theme::DIALOG_BUTTON_BORDER))
}

fn short_header_button(
    button: Button,
    glyph: IconName,
    label: &'static str,
    compact: bool,
) -> Button {
    action_face(button)
        .w(px(if compact { 40. } else { 32. }))
        .when(compact, |b| b.min_h(px(36.)))
        .p_0()
        .flex_shrink_0()
        .accessibility_label(label)
        .tooltip(label)
        .child(icon(glyph).size_4())
}

fn layer_settings(ui: &mut PanelUi, p: &UiProjection, layer: &LayerProjection) -> Popover {
    let node = layer.id;
    let open = ui
        .view
        .panels
        .layer_interaction
        .settings
        .as_mut()
        .is_some_and(|settings| {
            settings.anchored = settings.node == node;
            settings.anchored
        });
    let view = ui.cx.weak_entity();
    let trigger = short_header_button(
        compact_button("layer-settings-button"),
        IconName::Blend,
        "레이어 설정",
        ui.view.compact_workspace,
    );
    Popover::new("layer-settings")
        .anchor(Anchor::TopRight)
        .trigger(trigger)
        .open(open)
        .on_open_change(move |open, _, cx| {
            let _ = view.update(cx, |view, cx| {
                view.panels.layer_interaction.settings = open.then_some(LayerSettings {
                    node,
                    anchored: false,
                });
                cx.notify();
            });
        })
        .p_0()
        .when(open, |popover| {
            let viewport = ui.window.viewport_size();
            let width = px(ui.panel_width).min((viewport.width - px(16.)).max(px(1.)));
            let controls = style_controls(ui, p, layer).flex_shrink_0();
            let scroll = ui.view.pen_scroll_target("layer-settings-scroll");
            let surface = div()
                .id("layer-settings-scroll")
                .w(width)
                .max_h((viewport.height - px(24.)).max(px(1.)))
                .overflow_y_scroll()
                .track_scroll(scroll.handle())
                .p_1()
                .text_sm()
                .child(controls);
            popover.child(
                ui.view
                    .measure_menu_surface(ui.view.pen_native(scroll.vertical(surface))),
            )
        })
}

fn layer_controls(
    ui: &mut PanelUi,
    p: &UiProjection,
    selected: Option<LayerTreeNodeId>,
    short: bool,
) -> Div {
    let compact = ui.view.compact_workspace;
    let layer = p.layers.iter().find(|l| Some(l.id) == selected);
    let actions = [
        ("레이어 추가", IconName::Plus, LayerCommand::AddRaster),
        ("그룹 추가", IconName::Folder, LayerCommand::AddGroup),
        (
            "흰 배경",
            IconName::Square,
            LayerCommand::AddWhiteBackground,
        ),
    ];
    let enabled = !busy(p);
    let icon_faces = short && ui.panel_width < 260.;
    let mut add = row()
        .when(icon_faces, |r| r.justify_between())
        .children(actions.map(|(label, glyph, cmd)| {
            let command = EditorCommand::Layer(cmd);
            if icon_faces {
                short_header_button(
                    ui.command_button(label, command, enabled),
                    glyph,
                    label,
                    compact,
                )
            } else {
                action_face(ui.button(label, command, false, enabled))
                    .flex_grow(1.)
                    .when(compact, |button| button.min_h(px(36.)))
            }
        }));
    let style = if short {
        if let Some(layer) = layer {
            add = add.child(layer_settings(ui, p, layer));
        }
        None
    } else {
        layer.map(|layer| style_controls(ui, p, layer))
    };
    column().gap_1().flex_shrink_0().child(add).children(style)
}

pub(super) fn layers(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let enabled = !busy(p);
    if ui.view.panels.last_active_layer != p.active_layer {
        ui.view.panels.last_active_layer = p.active_layer;
        ui.view.panels.group = None;
    }
    let thumbnails = ui.view.host.layer_thumbnails();
    let mut live_targets = std::collections::BTreeSet::new();
    for layer in &p.layers {
        if let LayerTreeNodeId::Raster(id) = layer.id {
            live_targets.insert(Thumbnail::Layer(id));
            if let Some(mask) = layer.mask {
                live_targets.insert(Thumbnail::Mask(mask.id));
            }
        }
    }
    ui.keep_thumbnails(|key| {
        matches!(key, Thumbnail::Frame(_) | Thumbnail::Brush) || live_targets.contains(&key)
    });
    let selected = selected_layer(ui.view, p);
    let rail = is_panel_rail(ui);
    let inline = ui.panel_width >= LAYER_INLINE_WIDTH;
    let min_inline_height = px(if ui.panel_width < 240. { 420. } else { 340. });
    let short = ui
        .view
        .panels
        .layer_interaction
        .short_panel
        .unwrap_or(px(ui.panel_height) < min_inline_height);
    let panel = if rail {
        panel_rail(ui).child(
            panel_icon_button(
                ui.command_button(
                    "add-layer-rail",
                    EditorCommand::Layer(LayerCommand::AddRaster),
                    enabled,
                ),
                "레이어 추가",
                IconName::Plus,
            )
            .flex_shrink_0(),
        )
    } else {
        let view = ui.cx.weak_entity();
        column()
            .gap_1()
            .child(layer_controls(ui, p, selected, short))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let measured = bounds.size.height < min_inline_height;
                        if short != measured {
                            window.defer(cx, move |_, cx| {
                                let _ = view.update(cx, |view, cx| {
                                    view.panels.layer_interaction.short_panel = Some(measured);
                                    cx.notify();
                                });
                            });
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }
    .relative()
    .size_full()
    .min_w_0()
    .min_h_0()
    .overflow_hidden();
    let mut hidden_below = None;
    let based_on = p.revision;
    let rows = &mut ui.view.panels.layer_interaction.rows;
    rows.values_mut().for_each(|row| row.rendered = false);
    let mut list = if rail {
        panel_rail(ui)
    } else {
        column().gap_1()
    }
    .id("layer-tiles");
    for layer in &p.layers {
        if hidden_below.is_some_and(|depth| layer.depth > depth) {
            continue;
        }
        hidden_below = None;
        let id = layer.id;
        if let LayerTreeNodeId::Group(group) = id
            && ui.view.panels.collapsed_groups.contains(&group)
        {
            hidden_below = Some(layer.depth);
        }
        if rail {
            match id {
                LayerTreeNodeId::Group(group) => {
                    let collapsed = hidden_below.is_some();
                    let label = format!(
                        "{} · {}",
                        layer.name,
                        if collapsed {
                            "그룹 펼치기"
                        } else {
                            "그룹 접기"
                        },
                    );
                    let tile = compact_ghost_button(format!("layer-rail-{id:?}"))
                        .w(px(LAYER_RAIL_TILE))
                        .h(px(LAYER_RAIL_TILE))
                        .p_0()
                        .selected(selected == Some(id))
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .child(icon(IconName::Folder).size(px(16.)))
                        .child(icon(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        }))
                        .on_click(ui.cx.listener(move |v, _, window, cx| {
                            window.focus(&v.focus, cx);
                            if !v.panels.collapsed_groups.remove(&group) {
                                v.panels.collapsed_groups.insert(group);
                            }
                            cx.notify();
                        }));
                    list = list.child(tile);
                }
                LayerTreeNodeId::Raster(layer_id) => {
                    let focus = ui.view.focus.clone();
                    let targets = raster_edit_targets(ui, p, layer, layer_id, &thumbnails, &focus);
                    list = list.child(
                        panel_rail(ui)
                            .id(format!("layer-rail-{id:?}"))
                            .children(targets.into_iter().flatten()),
                    );
                }
            }
            continue;
        }
        let focus = ui
            .view
            .panels
            .layer_interaction
            .rows
            .entry(id)
            .or_insert_with(|| LayerRow {
                focus: ui.cx.focus_handle(),
                options: ui.cx.focus_handle(),
                rendered: false,
            });
        focus.rendered = true;
        let focus = focus.clone();
        let can_select = match id {
            LayerTreeNodeId::Raster(r) => {
                enabled
                    && ui
                        .view
                        .host
                        .supports_command(&EditorCommand::Layer(LayerCommand::SetActive(r)))
            }
            LayerTreeNodeId::Group(_) => true,
        };
        let active_raster = matches!(id, LayerTreeNodeId::Raster(r) if p.active_layer == Some(r));
        let selected_group = matches!(id, LayerTreeNodeId::Group(_)) && selected == Some(id);
        let name = if let Some(rename) = ui
            .view
            .panels
            .layer_interaction
            .rename
            .as_ref()
            .filter(|rename| rename.node == id)
        {
            ui.view.pen_native(
                row_control(
                    "layer-rename-control",
                    Input::new(&rename.input)
                        .small()
                        .w_full()
                        .h(px(24.))
                        .aria_label(format!("{} 이름 변경", layer.name)),
                )
                .w_full(),
            )
        } else {
            let name_focus = focus.focus.clone();
            compact_ghost_button("layer-name")
                .min_w_0()
                .max_w_full()
                .p_0()
                .h(px(24.))
                .accessibility_label(layer.name.clone())
                .toggled(selected == Some(id))
                .disabled(!can_select)
                .child(div().min_w_0().truncate().child(layer.name.clone()))
                .on_click(ui.cx.listener(move |v, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count() == 2 {
                        v.begin_layer_rename(id, window, cx);
                    } else {
                        select_row(v, id, &name_focus, active_raster, based_on, window, cx);
                    }
                }))
                .into_any_element()
        };
        let mut line = row()
            .id(format!("layer-{id:?}"))
            .w_full()
            .track_focus(&focus.focus)
            .min_w_0()
            .when(inline, |d| d.flex_nowrap().min_h(px(58.)))
            .gap(px(2.))
            .pr(px(2.))
            .py(px(3.))
            .pl(px(2.
                + (f32::from(layer.depth.saturating_sub(1)) * 9.)
                    .min(((ui.panel_width - 160.) * 0.5).clamp(0., 36.))))
            .border_1()
            .border_color(rgb(0x555555))
            .when(active_raster, |d| {
                d.bg(rgb(0x666666)).border_color(rgb(0xdddddd))
            })
            .when(selected_group, |d| {
                d.bg(rgb(0x5b6368)).border_color(rgb(0xaec6d2))
            })
            .focus_visible(|s| s.border_color(rgb(theme::ACTIVE_TAB_LINE)))
            .when(!active_raster && !selected_group, |d| {
                d.hover(|s| s.bg(rgb(0x797979)))
            })
            .when(can_select, |d| {
                d.cursor_pointer().on_click(ui.cx.listener({
                    let focus = focus.focus.clone();
                    move |v, _, window, cx| {
                        select_row(v, id, &focus, active_raster, based_on, window, cx);
                    }
                }))
            })
            .on_mouse_down(MouseButton::Right, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_up(
                MouseButton::Right,
                ui.cx.listener(move |v, _, window, cx| {
                    cx.stop_propagation();
                    v.open_layer_menu(id, window, cx);
                }),
            );
        let visibility = EditorCommand::Layer(LayerCommand::SetVisibility {
            node: id,
            visible: !layer.visible,
        });
        let eye = compact_ghost_button("visibility")
            .p_0()
            .w(px(21.))
            .h(px(26.))
            .tooltip(if layer.visible {
                "숨기기"
            } else {
                "표시하기"
            })
            .accessibility_label(format!("{} 가시성", layer.name))
            .toggled(layer.visible)
            .disabled(!enabled || !ui.view.host.supports_command(&visibility))
            .child(
                icon(if layer.visible {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                })
                .size(px(16.)),
            )
            .on_click(ui.cx.listener({
                let focus = focus.focus.clone();
                move |v, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&focus, cx);
                    v.send_at(based_on, visibility.clone(), cx);
                }
            }));
        line = line.child(row_control("visibility-control", eye));
        match id {
            LayerTreeNodeId::Group(group) => {
                let collapsed = hidden_below.is_some();
                let expander = compact_ghost_button("collapse-group")
                    .p_0()
                    .w(px(16.))
                    .h(px(24.))
                    .accessibility_label(if collapsed {
                        "그룹 펼치기"
                    } else {
                        "그룹 접기"
                    })
                    .child(icon(if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    }))
                    .on_click(ui.cx.listener({
                        let focus = focus.focus.clone();
                        move |v, _, window, cx| {
                            cx.stop_propagation();
                            window.focus(&focus, cx);
                            if !v.panels.collapsed_groups.remove(&group) {
                                v.panels.collapsed_groups.insert(group);
                            }
                            cx.notify();
                        }
                    }));
                line = line
                    .child(row_control("expand-control", expander))
                    .child(icon(IconName::Folder).size(px(16.)));
            }
            LayerTreeNodeId::Raster(layer_id) => {
                let targets =
                    raster_edit_targets(ui, p, layer, layer_id, &thumbnails, &focus.focus);
                line = line.children(targets.into_iter().flatten());
            }
        }
        let details = div()
            .when(inline, |d| d.flex_1())
            .when(!inline, |d| d.w_full())
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .items_start()
            .child(name)
            .child(
                div()
                    .w_full()
                    .text_xs()
                    .whitespace_normal()
                    .line_height(px(13.))
                    .text_color(rgb(0xe0e0e0))
                    .child(appearance::layer_status(p, layer, selected_group)),
            );
        let mut details = Some(details);
        if inline {
            line = line.children(details.take());
        }
        let show = ui.view.layer_menu_target() == Some(id);
        let menu = compact_ghost_button("layer-options")
            .p_0()
            .w(px(20.))
            .h(px(26.))
            .track_focus(&focus.options)
            .selected(show)
            .accessibility_label(format!("{} 옵션", layer.name))
            .tooltip("레이어 옵션 · Shift+F10")
            .child(icon(IconName::Ellipsis))
            .on_click(ui.cx.listener(move |v, _, window, cx| {
                cx.stop_propagation();
                v.open_layer_menu(id, window, cx);
            }));
        let popup = show.then(|| menu::popup(ui, p, layer));
        line = line.child(
            row_control("options-control", menu)
                .relative()
                .children(popup.map(|popup| div().absolute().right_0().top_0().child(popup))),
        );
        let enable_drag = enabled
            && ui
                .view
                .host
                .supports_command(&EditorCommand::Layer(LayerCommand::Reorder {
                    node: id,
                    new_parent: layer.parent,
                    index: layer.index,
                }));
        if enable_drag {
            let hint = ui
                .view
                .panels
                .layer_drop
                .filter(|(node, _)| *node == id)
                .map(|(_, position)| position);
            line = line
                .child(
                    ui.view.pen_native(row_control(
                        "drag-control",
                        div()
                            .id("move-layer")
                            .cursor_move()
                            .flex_shrink_0()
                            .w(px(16.))
                            .h(px(26.))
                            .flex()
                            .items_center()
                            .child(icon(IconName::GripVertical))
                            .on_drag(
                                LayerDrag {
                                    node: id,
                                    revision: based_on,
                                    label: layer.name.clone(),
                                },
                                |drag, _, _, cx| cx.new(|_| drag.clone()),
                            ),
                    )),
                )
                .drag_over::<LayerDrag>(move |style, _, _, _| {
                    let style = style.border_color(rgb(0x71aee1));
                    match hint {
                        Some(DropPosition::Above) => style.border_t_2(),
                        Some(DropPosition::Below) => style.border_b_2(),
                        Some(DropPosition::Inside) => style.border_2(),
                        None => style,
                    }
                })
                .on_drag_move(
                    ui.cx
                        .listener(move |v, e: &DragMoveEvent<LayerDrag>, _, cx| {
                            if e.drag(cx).node == id || !e.bounds.contains(&e.event.position) {
                                return;
                            }
                            let y = f32::from(e.event.position.y - e.bounds.origin.y)
                                / f32::from(e.bounds.size.height).max(1.);
                            let position = if matches!(id, LayerTreeNodeId::Group(_))
                                && (0.3..0.7).contains(&y)
                            {
                                DropPosition::Inside
                            } else if y < 0.5 {
                                DropPosition::Above
                            } else {
                                DropPosition::Below
                            };
                            if v.panels.layer_drop != Some((id, position)) {
                                v.panels.layer_drop = Some((id, position));
                                cx.notify();
                            }
                        }),
                )
                .on_drop(ui.cx.listener(move |v, drag: &LayerDrag, _, cx| {
                    let Some((target, position)) = v.panels.layer_drop.take() else {
                        return;
                    };
                    if target != id {
                        return;
                    }
                    let snapshot = v.host.snapshot();
                    if snapshot.revision != drag.revision {
                        v.notice =
                            Some("드래그 도중 문서가 변경됐습니다. 다시 옮겨 주세요.".into());
                        cx.notify();
                    } else if let Some(command) = reorder(&snapshot, drag.node, id, position) {
                        v.send_at(drag.revision, EditorCommand::Layer(command), cx);
                    }
                }));
        }
        list = list.child(line.children(details));
    }
    ui.view
        .panels
        .layer_interaction
        .rows
        .retain(|_, row| row.rendered);
    let horizontal = ui.horizontal_rail;
    let scroll = ui.view.pen_scroll_target(match (rail, horizontal) {
        (true, true) => "layer-rail-x",
        (true, false) => "layer-rail-y",
        (false, _) => "layer-list",
    });
    let port = div()
        .id("layer-list")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .track_scroll(scroll.handle())
        .child(list);
    let port = if horizontal {
        crate::touch_regions::pen_scroll(
            port.h_full().flex().items_center().overflow_x_scroll(),
            &scroll,
            crate::PenScrollAxis::Horizontal,
        )
    } else {
        scroll.vertical(port.w_full().overflow_y_scroll())
    };
    panel.child(port)
}

fn style_controls(ui: &mut PanelUi, p: &UiProjection, l: &LayerProjection) -> Div {
    let id = l.id;
    let modes = appearance::BLEND_MODES;
    let selected = l.blend_mode;
    let name = appearance::blend_name(selected);
    let host = ui.view.host.clone();
    let view = ui.cx.weak_entity();
    let revision = p.revision;
    let enabled = !busy(p);
    let blend = compact_button("blend-mode")
        .child(
            row()
                .flex_nowrap()
                .child(name)
                .child(icon(IconName::ChevronDown)),
        )
        .accessibility_label("합성 모드")
        .disabled(!enabled)
        .dropdown_menu(move |mut menu, _, cx| {
            host.pen_scroll().block_stock_popup(cx);
            for (label, mode) in modes {
                let cmd = EditorCommand::Layer(LayerCommand::SetBlendMode {
                    node: id,
                    blend_mode: mode,
                });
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
        });
    column()
        .gap_1()
        .child(ui.number_slider(
            "레이어 불투명도",
            NumberTarget::Layer(id),
            artwork::percent(l.opacity_u16),
            NumberScale::Percent { min: 0 },
            enabled,
            move |n| {
                EditorCommand::Layer(LayerCommand::SetOpacity {
                    node: id,
                    opacity_u16: artwork::ratio(n),
                })
            },
        ))
        .child(
            row()
                .gap(px(8.))
                .child(blend)
                .child(appearance::editing_buttons(ui, p, l))
                .when(matches!(id, LayerTreeNodeId::Group(_)), |d| {
                    d.child(
                        action_face(compact_button("return-to-raster"))
                            .label("그리는 레이어 설정")
                            .on_click(ui.cx.listener(|v, _, window, cx| {
                                v.panels.group = None;
                                window.focus(&v.focus, cx);
                                cx.notify();
                            })),
                    )
                }),
        )
        .child(appearance::style_actions(ui, p, l))
}

pub(super) fn selected_layer(view: &EditorView, p: &UiProjection) -> Option<LayerTreeNodeId> {
    view.panels
        .group
        .filter(|_| view.panels.last_active_layer == p.active_layer)
        .map(LayerTreeNodeId::Group)
        .filter(|id| p.layers.iter().any(|l| l.id == *id))
        .or_else(|| p.active_layer.map(LayerTreeNodeId::Raster))
}

impl EditorView {
    pub(crate) fn layer_row_has_focus(&self, window: &Window) -> bool {
        self.panels
            .layer_interaction
            .rows
            .values()
            .any(|row| row.focus.is_focused(window))
    }

    fn begin_layer_rename(
        &mut self,
        node: LayerTreeNodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = self.host.snapshot();
        let Some(layer) = p
            .layers
            .iter()
            .find(|layer| layer.id == node)
            .filter(|_| !busy(&p))
        else {
            return;
        };
        let command = EditorCommand::Layer(LayerCommand::Rename {
            node,
            name: layer.name.clone(),
        });
        if !self.host.supports_command(&command) {
            return;
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).default_value(layer.name.clone());
            input.select_all(window, cx);
            input
        });
        let events = cx.subscribe_in(&input, window, move |view, input, event, window, cx| {
            if view
                .panels
                .layer_interaction
                .rename
                .as_ref()
                .is_none_or(|rename| rename.input.entity_id() != input.entity_id())
            {
                return;
            }
            let enter = matches!(event, InputEvent::PressEnter { .. });
            if enter || matches!(event, InputEvent::Blur) {
                let value = input.read(cx).value();
                view.commit_layer_name(value.as_str(), enter, window, cx);
            }
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        self.panels.layer_interaction.rename = Some(LayerRename {
            node,
            input,
            _events: events,
        });
        self.panels.input_error = None;
        cx.notify();
    }

    fn cancel_layer_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rename) = self.panels.layer_interaction.rename.take() {
            self.panels.input_error = None;
            self.focus_renamed_row(rename.node, window, cx);
            cx.notify();
        }
    }

    fn commit_layer_name(
        &mut self,
        text: &str,
        enter: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self
            .panels
            .layer_interaction
            .rename
            .as_ref()
            .map(|rename| rename.node)
        else {
            return;
        };
        let name = text.trim();
        if name.is_empty() && enter {
            self.panels.input_error = Some("레이어 이름을 입력하세요.".into());
            cx.notify();
            return;
        }
        if !name.is_empty() {
            let p = self.host.snapshot();
            if !busy(&p)
                && p.layers
                    .iter()
                    .any(|layer| layer.id == node && layer.name != name)
            {
                self.send_at(
                    p.revision,
                    EditorCommand::Layer(LayerCommand::Rename {
                        node,
                        name: name.to_owned(),
                    }),
                    cx,
                );
                if enter && self.notice.is_some() {
                    return;
                }
            }
        }
        self.panels.layer_interaction.rename = None;
        self.panels.input_error = None;
        if enter {
            self.focus_renamed_row(node, window, cx);
        }
        cx.notify();
    }

    fn focus_renamed_row(&self, node: LayerTreeNodeId, window: &mut Window, cx: &mut App) {
        let focus = self
            .panels
            .layer_interaction
            .rows
            .get(&node)
            .map_or(&self.focus, |row| &row.focus);
        window.focus(focus, cx);
    }
}
