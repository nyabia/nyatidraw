use super::*;
use gpui_kit::component::popover::Popover;

#[derive(Default)]
pub(super) struct TipPanel {
    tab: Tab,
    draft: Option<Stamp>,
    contact: Option<(u8, u8, bool)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Shape,
    Paper,
    Dynamics,
    Stamp,
}

const SHAPES: &[(TipShape, &str)] = &[
    (TipShape::Round, "원형"),
    (TipShape::Flat, "납작"),
    (TipShape::Bristle, "붓털"),
    (TipShape::Chalk, "목탄"),
    (TipShape::Grass, "풀숲"),
    (TipShape::Leaf, "잎사귀"),
    (TipShape::Cloud, "구름"),
    (TipShape::Star, "별"),
    (TipShape::Spark, "반짝임"),
    (TipShape::Petal, "꽃잎"),
    (TipShape::Stamp, "내 도장"),
];

pub(super) fn available(p: &UiProjection) -> bool {
    matches!(
        p.drawing_tool,
        DrawingTool::Pen | DrawingTool::Brush | DrawingTool::Eraser
    ) && !p.brush_settings.mode.is_wet()
}

fn apply(mut values: BrushPresetValues, material: BrushMaterial) -> EditorCommand {
    values.settings.material = material;
    EditorCommand::Tool(ToolCommand::ApplyBrushPreset(values))
}

pub(super) fn button(ui: &mut PanelUi, p: &UiProjection, narrow: bool) -> impl IntoElement {
    let m = p.brush_settings.material;
    let shape = SHAPES
        .iter()
        .find(|(shape, _)| *shape == m.shape)
        .map_or("붓끝", |(_, label)| *label);
    let open = ui.view.panels.brush_property_open == Some("붓끝");
    let view = ui.cx.weak_entity();
    let trigger = compact_ghost_button("brush-tip-button")
        .accessibility_label("모양과 질감 편집")
        .tooltip("붓끝 · 질감 · 간격과 혼색 · 나만의 도장")
        .disabled(busy(p))
        .selected(open)
        .when(!narrow, |b| b.w_full())
        .child(icon(IconName::Paintbrush))
        .when(!narrow, |b| {
            b.child(format!("모양과 질감 · {shape}"))
                .child(icon(IconName::ChevronDown))
        });
    Popover::new("brush-tip-popover")
        .appearance(false)
        .anchor(Anchor::TopLeft)
        .trigger(trigger)
        .open(open)
        .on_open_change(move |open, _, cx| {
            let _ = view.update(cx, |v, cx| {
                if *open || v.panels.brush_property_open == Some("붓끝") {
                    v.panels.brush_property_open = open.then_some("붓끝");
                    v.panels.brush_tip = TipPanel {
                        tab: if m.shape == TipShape::Stamp {
                            Tab::Stamp
                        } else {
                            Tab::Shape
                        },
                        ..TipPanel::default()
                    };
                    cx.notify();
                }
            });
        })
        .p_0()
        .when(open, |pop| {
            let scroll = ui.view.pen_scroll_target("brush-tip-scroll");
            let controls = contents(ui, p)
                .id("brush-tip-scroll")
                .p_2()
                .w(px(262.))
                .text_sm()
                .max_h((ui.window.viewport_size().height - px(128.)).min(px(492.)))
                .track_scroll(scroll.handle())
                .overflow_y_scroll();
            pop.child(brush_picker::popup(
                ui,
                "모양과 질감",
                262.,
                scroll.vertical(controls),
            ))
        })
}

fn contents(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let mut tabs = crate::controls::switch_track(row().w_full());
    let tab = ui.view.panels.brush_tip.tab;
    for (value, label) in [
        (Tab::Shape, "모양"),
        (Tab::Paper, "질감"),
        (Tab::Dynamics, "표현"),
        (Tab::Stamp, "도장"),
    ] {
        tabs = tabs.child(
            crate::controls::segment(
                compact_button(("tip-tab", value as usize))
                    .flex_1()
                    .min_w_0()
                    .child(label),
                tab == value,
            )
            .on_click(ui.cx.listener(move |view, _, window, cx| {
                view.panels.brush_tip.tab = value;
                window.focus(&view.focus, cx);
                cx.notify();
            })),
        );
    }
    let values = BrushPresetValues::from_projection(p);
    let m = values.settings.material;
    let pane = match tab {
        Tab::Shape => shapes(ui, values),
        Tab::Paper => grain(ui, values),
        Tab::Dynamics => dynamics(ui, values),
        Tab::Stamp => stamp_editor(ui, values),
    };
    let mut body = column().child(tabs).child(pane);
    if tab != Tab::Stamp {
        body = body.child(
            ui.command_button(
                "tip-reset",
                apply(
                    values,
                    BrushMaterial {
                        taper: m.taper,
                        ..BrushMaterial::PLAIN
                    },
                ),
                m.without_taper() != BrushMaterial::PLAIN,
            )
            .child(icon(IconName::RotateCcw))
            .child("붓끝 초기화")
            .tooltip("붓끝과 질감, 표현을 기본 원형으로 되돌립니다"),
        );
    }
    body
}

fn with_shape(m: BrushMaterial, shape: TipShape) -> BrushMaterial {
    let separate = |tip| {
        matches!(
            tip,
            TipShape::Stamp | TipShape::Petal | TipShape::Spark | TipShape::Star
        )
    };
    let spacing = match (separate(m.shape), separate(shape)) {
        (false, true) if m.spacing < 60 => 110,
        (true, false) if m.spacing >= 60 => 0,
        _ => m.spacing,
    };
    BrushMaterial {
        shape,
        spacing,
        ..m
    }
}

fn shapes(ui: &mut PanelUi, values: BrushPresetValues) -> Div {
    let m = values.settings.material;
    let mut buttons = row();
    for &(shape, name) in SHAPES {
        let next = with_shape(m, shape);
        buttons = buttons.child(ui.button(name, apply(values, next), m.shape == shape, true));
    }
    let mut directions = row();
    for (direction, name) in [
        (TipDirection::Fixed, "고정"),
        (TipDirection::Path, "획 방향"),
        (TipDirection::Tilt, "펜 기울기"),
        (TipDirection::Random, "무작위"),
    ] {
        directions = directions.child(ui.button(
            name,
            apply(values, BrushMaterial { direction, ..m }),
            m.direction == direction,
            true,
        ));
    }
    column()
        .child(buttons)
        .child(ui.heading("방향"))
        .child(directions)
        .child(ui.integer_slider(
            "회전",
            (i32::from(m.angle) * 360 + 128) / 256,
            0..=359,
            "°",
            m.direction != TipDirection::Random,
            move |n| {
                apply(
                    values,
                    BrushMaterial {
                        angle: ((n * 256 + 180) / 360) as u8,
                        ..m
                    },
                )
            },
        ))
        .child(ui.integer_slider(
            "두께 비율",
            m.aspect.into(),
            1..=100,
            "%",
            true,
            move |n| {
                apply(
                    values,
                    BrushMaterial {
                        aspect: n as u8,
                        ..m
                    },
                )
            },
        ))
}

fn grain(ui: &mut PanelUi, values: BrushPresetValues) -> Div {
    let m = values.settings.material;
    let mut buttons = row();
    for (grain, name) in [
        (Grain::Smooth, "없음"),
        (Grain::Paper, "종이"),
        (Grain::Canvas, "캔버스"),
        (Grain::Hatch, "사선"),
        (Grain::Dots, "망점"),
        (Grain::Speckle, "모래"),
    ] {
        let depth = if grain != Grain::Smooth && m.depth == 0 {
            85
        } else {
            m.depth
        };
        buttons = buttons.child(ui.button(
            name,
            apply(values, BrushMaterial { grain, depth, ..m }),
            m.grain == grain,
            true,
        ));
    }
    let enabled = m.grain != Grain::Smooth;
    column()
        .child(buttons)
        .child(ui.integer_slider(
            "질감 강도",
            m.depth.into(),
            0..=100,
            "%",
            enabled,
            move |n| {
                apply(
                    values,
                    BrushMaterial {
                        depth: n as u8,
                        ..m
                    },
                )
            },
        ))
        .child(ui.integer_slider(
            "질감 크기",
            m.scale.into(),
            1..=16,
            "배",
            enabled,
            move |n| {
                apply(
                    values,
                    BrushMaterial {
                        scale: n as u8,
                        ..m
                    },
                )
            },
        ))
}

fn dynamics(ui: &mut PanelUi, values: BrushPresetValues) -> Div {
    let m = values.settings.material;
    let mut body = column()
        .child(
            ui.integer_slider("간격", m.spacing.into(), 0..=255, "%", true, move |n| {
                apply(
                    values,
                    BrushMaterial {
                        spacing: n as u8,
                        ..m
                    },
                )
            }),
        )
        .when(m.spacing == 0, |d| {
            d.child("간격 0은 도구의 기본 간격입니다.")
        })
        .child(
            ui.integer_slider("물감량", m.flow.into(), 1..=100, "%", true, move |n| {
                apply(values, BrushMaterial { flow: n as u8, ..m })
            }),
        )
        .child(ui.integer_slider(
            "흩뿌리기",
            m.scatter.into(),
            0..=100,
            "%",
            true,
            move |n| {
                apply(
                    values,
                    BrushMaterial {
                        scatter: n as u8,
                        ..m
                    },
                )
            },
        ))
        .child(ui.integer_slider(
            "크기 변화",
            m.size_jitter.into(),
            0..=95,
            "%",
            true,
            move |n| {
                apply(
                    values,
                    BrushMaterial {
                        size_jitter: n as u8,
                        ..m
                    },
                )
            },
        ));
    if values.tool == DrawingTool::Brush {
        body = body
            .child(ui.integer_slider(
                "밑색 섞기",
                m.pickup.into(),
                0..=100,
                "%",
                true,
                move |n| {
                    apply(
                        values,
                        BrushMaterial {
                            pickup: n as u8,
                            ..m
                        },
                    )
                },
            ))
            .when(m.pickup > 0, |d| {
                d.child("가볍게 누를수록 같은 레이어의 밑색을 많이 섞습니다.")
            });
    }
    body
}

fn stamp_editor(ui: &mut PanelUi, values: BrushPresetValues) -> Div {
    let m = values.settings.material;
    let stamp = ui.view.panels.brush_tip.draft.unwrap_or(m.stamp);
    let next = with_shape(BrushMaterial { stamp, ..m }, TipShape::Stamp);
    let pad = stamp_pad(ui, stamp);
    let command = apply(values, next);
    let revision = ui.revision;
    let can_apply = next != m
        && next.valid()
        && !busy(&ui.view.projection)
        && ui.view.host.supports_command(&command);
    column()
        .items_center()
        .child("칸을 드래그해 그리거나 지우세요.")
        .child(ui.view.pen_native(pad))
        .child(
            row()
                .child(
                    compact_ghost_button("clear-stamp")
                        .child(icon(IconName::Eraser))
                        .child("비우기")
                        .on_click(ui.cx.listener(|view, _, _, cx| {
                            view.panels.brush_tip.draft = Some(Stamp::default());
                            cx.notify();
                        })),
                )
                .child(
                    compact_ghost_button("revert-stamp")
                        .child(icon(IconName::RotateCcw))
                        .child("복원")
                        .on_click(ui.cx.listener(|view, _, _, cx| {
                            view.panels.brush_tip.draft = None;
                            cx.notify();
                        })),
                )
                .child(
                    compact_button("stamp-apply")
                        .child(icon(IconName::Check))
                        .child("도장 적용")
                        .disabled(!can_apply)
                        .on_click(ui.cx.listener(move |v, _, window, cx| {
                            window.focus(&v.focus, cx);
                            v.send_at(revision, command.clone(), cx);
                            if v.notice.is_none() {
                                v.panels.brush_property_open = None;
                                v.panels.brush_shelf = None;
                                cx.notify();
                            }
                        })),
                ),
        )
        .child(if ui.view.compact_workspace {
            "프리셋의 +로 이 붓을 저장하세요."
        } else {
            "세부 도구의 +로 이 붓을 저장하세요."
        })
}

fn stamp_cell(position: Point<Pixels>, bounds: Bounds<Pixels>) -> (u8, u8) {
    let d = position - bounds.origin;
    (
        (d.x / bounds.size.width * 16.).clamp(0., 15.) as u8,
        (d.y / bounds.size.height * 16.).clamp(0., 15.) as u8,
    )
}

fn stamp_pad(ui: &PanelUi, stamp: Stamp) -> impl IntoElement {
    let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let capture = bounds.clone();
    let down = bounds.clone();
    div()
        .id("stamp-grid")
        .size(px(208.))
        .flex_shrink_0()
        .bg(rgb(0x999999))
        .child(
            canvas(
                move |b, _, _| capture.set(b),
                move |b, _, w, _| {
                    let cell = b.size.width / 16.;
                    for y in 0..16 {
                        for x in 0..16 {
                            let origin = b.origin + point(cell * f32::from(x), cell * f32::from(y));
                            let side = cell - px(1.);
                            let color = if stamp.get(x, y) { 0x212121 } else { 0xf4f4f4 };
                            w.paint_quad(fill(Bounds::new(origin, size(side, side)), rgb(color)));
                        }
                    }
                },
            )
            .size_full(),
        )
        .on_mouse_down(
            MouseButton::Left,
            ui.cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                w.focus(&v.focus, cx);
                let (x, y) = stamp_cell(e.position, down.get());
                let t = &mut v.panels.brush_tip;
                let on = !stamp.get(x, y);
                t.draft.get_or_insert(stamp).set(x, y, on);
                t.contact = Some((x, y, on));
                cx.notify();
            }),
        )
        .on_mouse_move(ui.cx.listener(move |v, e: &MouseMoveEvent, _, cx| {
            let t = &mut v.panels.brush_tip;
            let Some((x, y, on)) = t.contact else {
                return;
            };
            let (nx, ny) = stamp_cell(e.position, bounds.get());
            let length = x.abs_diff(nx).max(y.abs_diff(ny));
            if length == 0 {
                return;
            }
            for i in 1..=length {
                let step = |a, b| {
                    ((a as f32 * f32::from(length - i) + b as f32 * f32::from(i))
                        / f32::from(length))
                    .round() as u8
                };
                t.draft
                    .get_or_insert(stamp)
                    .set(step(x, nx), step(y, ny), on);
            }
            t.contact = Some((nx, ny, on));
            cx.notify();
        }))
        .on_mouse_up(
            MouseButton::Left,
            ui.cx
                .listener(|v, _, _, _| v.panels.brush_tip.contact = None),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            ui.cx
                .listener(|v, _, _, _| v.panels.brush_tip.contact = None),
        )
}
