use super::*;
use gpui_kit::component::popover::Popover;
use std::time::Duration;

const RECENT_EDGE: f32 = 32.;
const SWATCH_GAP: f32 = 3.;
const SWATCH_COLUMN_HEIGHT: f32 = 3. * RECENT_EDGE + 2. * SWATCH_GAP;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ColorMode {
    #[default]
    Wheel,
    Rgb,
    Hsv,
}

fn set_pin(view: &mut EditorView, index: usize, color: [u8; 4], cx: &mut Context<EditorView>) {
    let mut next = view.palette.clone();
    let Some(pins) = next.toggle_pin(index, color) else {
        return;
    };
    match view.host.save_palette_pins(pins) {
        Ok(()) => view.palette = next,
        Err(message) => view.notice = Some(message),
    }
    cx.notify();
}

fn recent(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let slots = ui.view.palette.slots;
    let vertical = ui.narrow_rail && !ui.horizontal_rail;
    let mut bar = row()
        .gap(px(3.))
        .flex_shrink_0()
        .items_center()
        .when(vertical, |d| d.flex_col().w_full())
        .flex_nowrap();
    let swap = ui
        .command_button(
            "quick-swap-colors",
            EditorCommand::Tool(ToolCommand::SwapColors),
            true,
        )
        .size(px(RECENT_EDGE))
        .p_0()
        .tooltip("전경/배경 색상 교환 (X)")
        .accessibility_label("전경/배경 색상 교환")
        .child(
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .absolute()
                        .size(px(20.))
                        .bottom_0()
                        .right_0()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(0x555555))
                        .bg(rgba(u32::from_be_bytes(p.background_color))),
                )
                .child(
                    div()
                        .absolute()
                        .size(px(20.))
                        .top_0()
                        .left_0()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(0x555555))
                        .bg(rgba(u32::from_be_bytes(p.brush_color))),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .text_xs()
                        .bg(rgb(0x343434))
                        .child("X"),
                ),
        );
    bar = bar.child(swap);
    for (index, entry) in slots.into_iter().enumerate() {
        let Some(entry) = entry else {
            bar = bar.child(
                div()
                    .size(px(RECENT_EDGE))
                    .flex_shrink_0()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(0x555555))
                    .bg(rgb(0x3c3c40)),
            );
            continue;
        };
        let color = entry.color;
        let pinned = entry.pinned;
        let label = format!("#{:08X}", u32::from_be_bytes(color));
        let open = ui.view.panels.palette_menu == Some(index);
        let swatch = compact_ghost_button(("recent-color", index))
            .tooltip(label.clone())
            .accessibility_label(label)
            .p_0()
            .size(px(RECENT_EDGE))
            .flex_shrink_0()
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded_sm()
                    .border_1()
                    .border_color(if color == p.brush_color {
                        white()
                    } else {
                        rgb(0x555555).into()
                    })
                    .bg(rgba(u32::from_be_bytes(color)))
                    .when(pinned, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .bg(rgb(0x343434))
                                .rounded_sm()
                                .child(icon(IconName::Pin).size(px(10.))),
                        )
                    }),
            )
            .on_click(ui.cx.listener(move |view, _, window, cx| {
                view.panels.palette_hold = None;
                if view.panels.palette_press.take().is_none() {
                    window.focus(&view.focus, cx);
                    view.send(EditorCommand::Tool(ToolCommand::SetColor(color)), cx);
                }
            }));
        let weak = ui.cx.weak_entity();
        let release = ui.cx.listener(move |view, _: &MouseUpEvent, _, _| {
            if view.panels.palette_down == Some(index) {
                view.panels.palette_down = None;
                view.panels.palette_hold = None;
            }
        });
        let motion = ui.cx.listener(move |view, _: &MouseMoveEvent, _, _| {
            if view.panels.palette_down == Some(index) {
                view.panels.palette_down = None;
                view.panels.palette_hold = None;
            }
        });
        let capture = canvas(
            |bounds, _, _| bounds,
            move |_, bounds, window, _| {
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        release(e, window, cx);
                    }
                });
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture()
                        && (e.pressed_button != Some(MouseButton::Left)
                            || !bounds.contains(&e.position))
                    {
                        motion(e, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        bar =
            bar.child(
                div()
                    .id(("palette-slot", index))
                    .relative()
                    .child(capture)
                    .flex_shrink_0()
                    .size(px(RECENT_EDGE))
                    .on_mouse_down(
                        MouseButton::Left,
                        ui.cx.listener(move |view, _, _, cx| {
                            view.panels.palette_press = None;
                            view.panels.palette_down = Some(index);
                            view.panels.palette_hold = Some(cx.spawn(async move |view, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(500))
                                    .await;
                                let _ = view.update(cx, |view, cx| {
                                    if view.panels.palette_down == Some(index) {
                                        view.panels.palette_press = Some(index);
                                        set_pin(view, index, color, cx);
                                    }
                                });
                            }));
                        }),
                    )
                    .child(
                        Popover::new(("palette-menu", index))
                            .appearance(false)
                            .mouse_button(MouseButton::Right)
                            .anchor(Anchor::TopRight)
                            .trigger(swatch)
                            .open(open)
                            .on_open_change(move |open, _, cx| {
                                let _ = weak.update(cx, |view, cx| {
                                    if *open || view.panels.palette_menu == Some(index) {
                                        view.panels.palette_menu = open.then_some(index);
                                        cx.notify();
                                    }
                                });
                            })
                            .when(open, |pop| {
                                let (glyph, label) = if pinned {
                                    (IconName::PinOff, "색상 고정 해제")
                                } else {
                                    (IconName::Pin, "색상 고정")
                                };
                                let menu = crate::controls::labeled(
                                    compact_button(("palette-pin", index)),
                                    glyph,
                                    label,
                                )
                                .on_click(ui.cx.listener(move |view, _, _, cx| {
                                    set_pin(view, index, color, cx);
                                    view.panels.palette_menu = None;
                                }));
                                pop.child(ui.view.panel_popup(div().p_1().child(menu)))
                            }),
                    ),
            );
    }
    if ui.view.palette.extra_colors().next().is_some() {
        let open = ui.view.panels.palette_more_open;
        let weak = ui.cx.weak_entity();
        let trigger = compact_ghost_button("quick-colors-more")
            .size(px(RECENT_EDGE))
            .p_0()
            .tooltip("더 많은 최근 색상")
            .accessibility_label("더 많은 최근 색상")
            .children(editor_icon(IconName::Ellipsis).map(|icon| icon.size(px(16.))));
        let extra_colors: Vec<_> = if open {
            ui.view.palette.extra_colors().collect()
        } else {
            Vec::new()
        };
        let mut grid = column().gap(px(3.));
        for (row_index, colors) in extra_colors.chunks(5).enumerate() {
            let mut line = row().gap(px(3.));
            for (column_index, &color) in colors.iter().enumerate() {
                let label = format!("#{:08X}", u32::from_be_bytes(color));
                line = line.child(
                    compact_ghost_button(("extra-color", row_index * 5 + column_index))
                        .size(px(RECENT_EDGE))
                        .p_0()
                        .tooltip(label.clone())
                        .accessibility_label(label)
                        .child(
                            div()
                                .size_full()
                                .rounded_sm()
                                .border_1()
                                .border_color(rgb(0x555555))
                                .bg(rgba(u32::from_be_bytes(color))),
                        )
                        .on_click(ui.cx.listener(move |view, _, window, cx| {
                            view.panels.palette_more_open = false;
                            window.focus(&view.focus, cx);
                            view.send(EditorCommand::Tool(ToolCommand::SetColor(color)), cx);
                        })),
                );
            }
            grid = grid.child(line);
        }
        bar = bar.child(
            Popover::new("quick-colors-more-menu")
                .appearance(false)
                .anchor(Anchor::TopRight)
                .trigger(trigger)
                .open(open)
                .on_open_change(move |open, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.panels.palette_more_open = *open;
                        cx.notify();
                    });
                })
                .when(open, |pop| {
                    pop.child(ui.view.panel_popup(div().p_2().child(grid)))
                }),
        );
    } else {
        bar = bar.child(div().size(px(RECENT_EDGE)).flex_shrink_0());
    }
    let scroll = ui.view.pen_scroll_target("quick-colors-scroll");
    let surface = div()
        .id("quick-colors-scroll")
        .min_w_0()
        .min_h_0()
        .track_scroll(scroll.handle())
        .child(bar);
    if vertical {
        div()
            .w_full()
            .h_full()
            .min_h_0()
            .child(scroll.vertical(surface.h_full().w_full().overflow_y_scroll()))
    } else {
        div()
            .w_full()
            .min_w_0()
            .child(crate::touch_regions::pen_scroll(
                surface.w_full().overflow_x_scroll(),
                &scroll,
                crate::pen_scroll::PenScrollAxis::Horizontal,
            ))
    }
}

fn picker(ui: &mut PanelUi, p: &UiProjection, width: f32, height: f32, background: bool) -> Div {
    let color = if background {
        p.background_color
    } else {
        p.brush_color
    };
    let command = move |rgba| {
        EditorCommand::Tool(if background {
            ToolCommand::SetBackgroundColor(rgba)
        } else {
            ToolCommand::SetColor(rgba)
        })
    };
    let can_pick = ui.view.host.supports_command(&command(color));
    let mode = ui.view.panels.color_mode;
    let mut tabs = crate::controls::switch_track(row().w_full());
    for (value, label) in [
        (ColorMode::Wheel, "색상환"),
        (ColorMode::Rgb, "RGB"),
        (ColorMode::Hsv, "HSV"),
    ] {
        tabs = tabs.child(
            crate::controls::segment(
                compact_button(label).flex_1().min_w_0().child(label),
                mode == value,
            )
            .on_click(ui.cx.listener(move |view, _, _, cx| {
                view.panels.color_mode = value;
                cx.notify();
            })),
        );
    }
    let controls = if mode == ColorMode::Wheel {
        let edge = (width - 24.).min(height - 34.).clamp(48., 230.);
        let (wheel, _) = ui.view.color_wheel(color, edge, background, ui.cx);
        column().items_center().child(wheel)
    } else {
        let hsv = ui.view.wheel.channels(color);
        let (labels, values, maxima) = match mode {
            ColorMode::Rgb => (
                ["R", "G", "B"],
                [color[0], color[1], color[2]].map(i32::from),
                [255, 255, 255],
            ),
            _ => (
                ["H", "S", "V"],
                [
                    (hsv[0] * 360.).round() as i32 % 360,
                    (hsv[1] * 100.).round() as i32,
                    (hsv[2] * 100.).round() as i32,
                ],
                [359, 100, 100],
            ),
        };
        let mut controls = column().gap(px(2.)).w_full();
        for index in 0..3 {
            controls = controls.child(ui.bound_slider(
                labels[index],
                values[index],
                0..=maxima[index],
                values[index].to_string(),
                can_pick,
                command([0; 4]),
                move |view, value, released, _, cx| {
                    if !released {
                        return;
                    }
                    let state = view.host.snapshot();
                    let mut next = if background {
                        state.background_color
                    } else {
                        state.brush_color
                    };
                    if mode == ColorMode::Rgb {
                        next[index] = value as u8;
                    } else {
                        let channel = value as f32 / if index == 0 { 360. } else { 100. };
                        next = view.wheel.set_channel(next, index, channel);
                        cx.notify();
                    }
                    view.send(command(next), cx);
                },
            ));
        }
        controls
    };
    column().w_full().gap(px(4.)).child(tabs).child(controls)
}

fn chip(id: &'static str, color: [u8; 4], label: &'static str) -> Button {
    compact_ghost_button(id)
        .size(px(RECENT_EDGE))
        .p_0()
        .tooltip(label)
        .accessibility_label(label)
        .child(
            div()
                .relative()
                .size_full()
                .rounded_sm()
                .overflow_hidden()
                .child(checkerboard())
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(theme::FOREGROUND))
                        .bg(rgba(u32::from_be_bytes(color))),
                ),
        )
}

pub(super) fn colors(ui: &mut PanelUi, p: &UiProjection, quick: bool) -> Div {
    if quick {
        return recent(ui, p);
    }
    let rail = is_panel_rail(ui);
    let (width, height) = if ui.view.compact_workspace && !rail {
        ui.view
            .wheel
            .panel_size()
            .map_or((ui.panel_width, ui.panel_height - 88.), |s| {
                (s.width - 16., s.height - 16.)
            })
    } else {
        (ui.panel_width, ui.panel_height)
    };
    let collapsed = rail || width < 180. || height < SWATCH_COLUMN_HEIGHT;
    let mut chips = if ui.narrow_rail {
        row().flex_nowrap()
    } else {
        column()
    };
    for (id, color, label, background) in [
        ("foreground-color", p.brush_color, "전경색", false),
        ("background-color", p.background_color, "배경색", true),
    ] {
        let button = chip(id, color, label)
            .when(ui.narrow_rail, |button| {
                button.w(px(((width - SWATCH_GAP) / 2.).clamp(16., 28.)))
            })
            .when(ui.horizontal_rail, |button| {
                button.h(px(((height - SWATCH_GAP) / 2.).clamp(16., 28.)))
            })
            .selected(!collapsed && ui.view.panels.color_background == background);
        let child = if collapsed {
            let open = ui.view.panels.color_popup == Some(background);
            let weak = ui.cx.weak_entity();
            Popover::new(id)
                .appearance(false)
                .anchor(Anchor::TopRight)
                .trigger(button)
                .open(open)
                .on_open_change(move |open, _, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if *open || view.panels.color_popup == Some(background) {
                            view.panels.color_popup = open.then_some(background);
                        }
                        cx.notify();
                    });
                })
                .when(open, |pop| {
                    let content = div()
                        .w(px(270.))
                        .p_2()
                        .child(picker(ui, p, 250., 285., background));
                    pop.child(ui.view.panel_popup(content))
                })
                .into_any_element()
        } else {
            button
                .on_click(ui.cx.listener(move |view, _, _, cx| {
                    view.panels.color_background = background;
                    cx.notify();
                }))
                .into_any_element()
        };
        chips = chips.child(child);
    }
    let swap = ui
        .command_button(
            "swap-colors",
            EditorCommand::Tool(ToolCommand::SwapColors),
            true,
        )
        .size(px(RECENT_EDGE))
        .tooltip("전경/배경 색상 교환 (X)")
        .child(icon(IconName::ArrowLeftRight));
    let pair = chips.gap(px(SWATCH_GAP)).flex_shrink_0();
    let controls = if ui.horizontal_rail {
        row().flex_nowrap()
    } else {
        column()
    };
    let controls = controls
        .gap(px(SWATCH_GAP))
        .items_center()
        .flex_shrink_0()
        .child(pair)
        .child(swap);
    if collapsed {
        return controls;
    }
    let background = ui.view.panels.color_background;
    row()
        .w_full()
        .items_start()
        .flex_nowrap()
        .gap(px(6.))
        .child(controls)
        .child(div().min_w_0().flex_1().child(picker(
            ui,
            p,
            width - RECENT_EDGE - 6.,
            height,
            background,
        )))
}
