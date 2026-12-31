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
    let width = (f32::from(ui.window.viewport_size().width) - 20.).clamp(250., 310.);
    let trigger = compact_ghost_button("brush-tip-button")
        .accessibility_label("모양과 질감 편집")
        .tooltip("붓끝 · 질감 · 간격과 혼색 · 나만의 도장")
        .disabled(busy(p))
        .selected(open)
        .when(narrow, |b| b.child(icon(IconName::Paintbrush)))
        .when(!narrow, |b| {
            b.w_full()
                .px_0()
                .min_h(px(if ui.view.compact_workspace { 42. } else { 28. }))
                .child(artwork::property_choice(
                    "모양과 질감",
                    shape,
                    IconName::ChevronRight,
                ))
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
            let controls = contents(ui, p, width);
            pop.child(brush_picker::popup(ui, "모양과 질감", width, controls))
        })
}

fn contents(ui: &mut PanelUi, p: &UiProjection, width: f32) -> Div {
    let mut tabs = crate::controls::switch_track(row().w_full());
    let tab = ui.view.panels.brush_tip.tab;
    for (value, label) in [
        (Tab::Shape, "모양"),
        (Tab::Paper, "질감"),
        (
            Tab::Dynamics,
            if p.drawing_tool == DrawingTool::Brush {
                "간격·혼색"
            } else {
                "간격·농도"
            },
        ),
        (Tab::Stamp, "도장"),
    ] {
        tabs = tabs.child(
            crate::controls::segment(
                compact_button(("tip-tab", value as usize))
                    .flex_1()
                    .min_w_0()
                    .min_h(px(if ui.view.compact_workspace { 38. } else { 26. }))
                    .child(div().text_size(px(12.)).child(label)),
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
    let preview = artwork::brush_image(ui, p);
    let sample = row()
        .w_full()
        .h(px(48.))
        .flex_nowrap()
        .justify_center()
        .overflow_hidden()
        .bg(rgb(artwork::sample_paper(p.brush_color, p.drawing_tool)))
        .children(preview.map(|image| image.w_full().max_w(px(160.)).h(px(48.))));
    let cell = ((width - 16. - 12.) / 3.).floor();
    let pane = match tab {
        Tab::Shape => shapes(ui, values, cell),
        Tab::Paper => grain(ui, values, cell),
        Tab::Dynamics => dynamics(ui, values),
        Tab::Stamp => stamp_editor(ui, values),
    };
    let height = (ui.window.viewport_size().height - px(100.)).clamp(px(190.), px(566.));
    let scroll_id = ("tip-options", tab as usize);
    let scroll = ui.view.pen_scroll_target(scroll_id);
    let pane = pane
        .id(scroll_id)
        .flex_1()
        .min_h_0()
        .track_scroll(scroll.handle())
        .overflow_y_scroll();
    let mut body = column()
        .w(px(width))
        .h(height)
        .p_2()
        .child(sample.flex_shrink_0())
        .child(tabs.flex_shrink_0())
        .child(scroll.vertical(pane));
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
            .flex_shrink_0()
            .child(icon(IconName::RotateCcw))
            .child("모양과 질감 초기화")
            .tooltip("모양, 질감, 간격과 혼색을 기본 원형으로 되돌립니다"),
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
    let aspect = match (m.shape, shape, m.aspect) {
        (TipShape::Flat, TipShape::Flat, old) => old,
        (_, TipShape::Flat, 100) => 42,
        (TipShape::Flat, _, 42) => 100,
        _ => m.aspect,
    };
    BrushMaterial {
        shape,
        spacing,
        aspect,
        ..m
    }
}

fn swatch(
    ui: &mut PanelUi,
    name: &'static str,
    width: f32,
    material: BrushMaterial,
    command: EditorCommand,
    selected: bool,
) -> Button {
    let mut sample = UiProjection::empty();
    sample.drawing_tool = DrawingTool::Pen;
    sample.brush_color = [20, 20, 20, 255];
    sample.brush_size_tenths = 220;
    sample.brush_opacity_u16 = u16::MAX;
    sample.brush_settings = BrushSettings::for_tool(DrawingTool::Pen);
    sample.brush_settings.material = material;
    let image = artwork::sample_image(
        ui,
        &sample,
        nyatidraw_editor_ui::brush_preview::Example::Mouse,
    );
    ui.command_button(name, command, !busy(&ui.view.projection))
        .accessibility_label(name)
        .w(px(width))
        .h(px(51.))
        .flex_shrink_0()
        .p_0()
        .selected(selected)
        .toggled(selected)
        .child(
            column()
                .w_full()
                .gap(px(2.))
                .items_center()
                .child(
                    row()
                        .w_full()
                        .h(px(27.))
                        .justify_center()
                        .overflow_hidden()
                        .bg(rgb(0xf4f4f4))
                        .children(image.map(|image| image.w_full().h(px(27.)))),
                )
                .child(
                    row()
                        .gap(px(2.))
                        .flex_nowrap()
                        .when(selected, |r| r.child(icon(IconName::Check)))
                        .child(div().text_size(px(12.)).child(name)),
                ),
        )
}

fn shapes(ui: &mut PanelUi, values: BrushPresetValues, width: f32) -> Div {
    let m = values.settings.material;
    let mut buttons = row().gap(px(5.));
    for &(shape, name) in SHAPES {
        let preview = BrushMaterial {
            shape,
            aspect: with_shape(BrushMaterial::PLAIN, shape).aspect,
            spacing: 110,
            stamp: m.stamp,
            ..BrushMaterial::PLAIN
        };
        buttons = buttons.child(swatch(
            ui,
            name,
            width,
            preview,
            apply(values, with_shape(m, shape)),
            m.shape == shape,
        ));
    }
    buttons = buttons.child(
        compact_button("edit-tip-stamp")
            .w(px(width))
            .h(px(51.))
            .p_0()
            .child(
                column()
                    .items_center()
                    .gap(px(2.))
                    .child(icon(IconName::Pencil))
                    .child(div().text_xs().child("도장 편집")),
            )
            .on_click(ui.cx.listener(|view, _, window, cx| {
                view.panels.brush_tip.tab = Tab::Stamp;
                window.focus(&view.focus, cx);
                cx.notify();
            })),
    );
    let mut directions = crate::controls::switch_track(row().w_full());
    for (direction, name) in [
        (TipDirection::Fixed, "고정"),
        (TipDirection::Path, "획 방향"),
        (TipDirection::Tilt, "펜 기울기"),
        (TipDirection::Random, "무작위"),
    ] {
        let button = ui
            .command_button(
                name,
                apply(values, BrushMaterial { direction, ..m }),
                !busy(&ui.view.projection),
            )
            .flex_1()
            .min_w_0()
            .min_h(px(if ui.view.compact_workspace { 38. } else { 26. }))
            .child(div().text_size(px(12.)).child(name));
        directions = directions.child(crate::controls::segment(button, m.direction == direction));
    }
    column()
        .child(buttons)
        .child(ui.heading("붓끝 방향"))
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
            "붓끝 두께",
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

fn grain(ui: &mut PanelUi, values: BrushPresetValues, width: f32) -> Div {
    let m = values.settings.material;
    let mut buttons = row().gap(px(5.));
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
        let preview = BrushMaterial {
            grain,
            depth: if grain == Grain::Smooth { 0 } else { 95 },
            scale: 2,
            ..BrushMaterial::PLAIN
        };
        buttons = buttons.child(swatch(
            ui,
            name,
            width,
            preview,
            apply(values, BrushMaterial { grain, depth, ..m }),
            m.grain == grain,
        ));
    }
    let enabled = m.grain != Grain::Smooth;
    column()
        .child(buttons)
        .child(div().text_xs().child(if enabled {
            "강도를 높이면 종이 결이 더 드러납니다."
        } else {
            "질감을 고르면 강도와 크기를 조절할 수 있습니다."
        }))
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
        .child(ui.integer_slider(
            "자국 간격",
            m.spacing.into(),
            0..=255,
            "%",
            true,
            move |n| {
                apply(
                    values,
                    BrushMaterial {
                        spacing: n as u8,
                        ..m
                    },
                )
            },
        ))
        .child(
            div()
                .text_xs()
                .child("0은 기본 간격입니다. 넓히면 자국이 하나씩 보입니다."),
        )
        .child(ui.integer_slider(
            "자국 하나의 농도",
            m.flow.into(),
            1..=100,
            "%",
            true,
            move |n| apply(values, BrushMaterial { flow: n as u8, ..m }),
        ))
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
            "무작위 크기 변화",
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
            .child(
                div()
                    .text_xs()
                    .child("0은 혼색 끔. 가볍게 누를수록 같은 레이어의 색을 더 섞습니다."),
            );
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
