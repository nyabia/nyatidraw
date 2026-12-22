use super::*;

impl EditorView {
    pub(crate) fn timeline_visible(&self) -> bool {
        if self.compact_workspace {
            self.compact_page == crate::compact_workspace::Page::Timeline
        } else {
            self.timeline
                .unwrap_or(!self.projection.animation.frames.is_empty())
        }
    }

    pub(crate) fn show_timeline(&mut self) {
        if self.compact_workspace {
            self.compact_page = crate::compact_workspace::Page::Timeline;
        } else {
            self.timeline = Some(true);
        }
    }

    pub(crate) fn toggle_timeline_view(&mut self, cx: &mut Context<Self>) {
        if self.panels.timeline_close_receipt.is_some() {
            return;
        }
        if self.timeline_visible() {
            self.hide_timeline(self.compact_workspace);
        } else {
            self.show_timeline();
        }
        cx.notify();
    }

    pub(crate) fn stop_and_close_timeline(&mut self, cx: &mut Context<Self>) {
        if self.panels.timeline_close_receipt.is_some() {
            return;
        }
        self.notice = None;
        let compact = self.compact_workspace;
        {
            let snapshot = self.host.snapshot();
            if !snapshot.animation.playing && !self.panels.timeline_play_requested {
                self.hide_timeline(compact);
            } else {
                let stop = EditorCommand::Animation(AnimationCommand::Stop);
                match self.host.begin_tracked_command(snapshot.revision, stop) {
                    Ok(Some(receipt)) => {
                        self.panels.timeline_close_receipt = Some((receipt, compact));
                        cx.spawn(async move |view, cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_secs(5))
                                .await;
                            let _ = view.update(cx, |view, cx| {
                                view.poll_timeline_close();
                                if view.panels.timeline_close_receipt == Some((receipt, compact)) {
                                    view.host.abandon_command_result(receipt);
                                    view.panels.timeline_close_receipt = None;
                                    view.timeline_close_unconfirmed();
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    Ok(None) => self.finish_timeline_close(compact),
                    Err(error) => self.timeline_close_failed(&error),
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn poll_timeline_close(&mut self) {
        if self.projection.animation.playing {
            self.panels.timeline_play_requested = false;
        }
        let Some((receipt, compact)) = self.panels.timeline_close_receipt else {
            return;
        };
        if let Some(result) = self.host.take_command_result(receipt) {
            self.panels.timeline_close_receipt = None;
            if self.host.project_epoch() != self.epoch {
                return;
            }
            match result {
                Ok(()) => self.finish_timeline_close(compact),
                Err(error) => self.timeline_close_failed(&error),
            }
        }
    }

    fn finish_timeline_close(&mut self, compact: bool) {
        if self.host.snapshot().animation.playing {
            self.timeline_close_unconfirmed();
        } else {
            self.panels.timeline_play_requested = false;
            self.hide_timeline(compact);
        }
    }

    fn hide_timeline(&mut self, compact: bool) {
        if compact {
            use crate::compact_workspace::Page;
            if self.compact_page == Page::Timeline {
                self.compact_page = Page::Canvas;
            }
        } else {
            self.timeline = Some(false);
        }
    }

    fn timeline_close_unconfirmed(&mut self) {
        self.timeline_close_failed("재생 정지를 확인하지 못했습니다. 다시 시도하세요.");
    }

    fn timeline_close_failed(&mut self, reason: &str) {
        self.notice = Some(format!("타임라인을 닫지 못했습니다. {reason}"));
    }
}

pub(super) fn animation(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let animation = &p.animation;
    let busy = p.edit.busy || p.edit.transform.is_some() || p.edit.color_adjustment.is_some();
    let enabled = !busy && !animation.playing;
    let Some((index, active)) = animation
        .frames
        .iter()
        .enumerate()
        .find(|(_, f)| Some(f.id) == animation.active_frame)
    else {
        return row()
            .justify_between()
            .w_full()
            .flex_shrink_0()
            .bg(rgb(theme::SELECTION_BAR))
            .p_1()
            .child(ui.button(
                "애니메이션 시작",
                EditorCommand::Animation(AnimationCommand::Enable),
                false,
                !busy,
            ))
            .child(
                crate::controls::ribbon_button(
                    "timeline-empty-close",
                    "타임라인 닫기",
                    IconName::X,
                    "",
                    true,
                )
                .on_click(ui.cx.listener(|view, _, window, cx| {
                    window.focus(&view.focus, cx);
                    view.toggle_timeline_view(cx);
                })),
            );
    };
    let id = active.id;
    let default_ms = ui.view.panels.timeline_default_ms;
    let fps = ui.view.panels.timeline_fps;
    let collapsed = ui.view.panels.frames_collapsed;
    let closing = ui.view.panels.timeline_close_receipt.is_some();
    let list_toggle = crate::controls::labeled(
        compact_button("timeline-toggle-frames"),
        if collapsed {
            IconName::PanelBottomOpen
        } else {
            IconName::PanelBottomClose
        },
        if collapsed {
            "레이어 타임라인 펼치기"
        } else {
            "레이어 타임라인 접기"
        },
    )
    .on_click(ui.cx.listener(|view, _, window, cx| {
        window.focus(&view.focus, cx);
        view.panels.frames_collapsed = !view.panels.frames_collapsed;
        cx.notify();
    }));
    let close = crate::controls::labeled(
        compact_button("timeline-close"),
        IconName::X,
        if closing {
            "재생 정지 확인 중"
        } else if animation.playing {
            "정지 후 닫기"
        } else {
            "타임라인 닫기"
        },
    )
    .disabled(closing)
    .on_click(ui.cx.listener(|view, _, window, cx| {
        window.focus(&view.focus, cx);
        view.stop_and_close_timeline(cx);
    }));
    let starting = !animation.playing;
    let transport = EditorCommand::Animation(if starting {
        AnimationCommand::Play
    } else {
        AnimationCommand::Stop
    });
    let revision = p.revision;
    let playback = crate::controls::labeled(
        compact_button("timeline-playback"),
        if starting {
            IconName::Play
        } else {
            IconName::SquareStop
        },
        if starting { "재생" } else { "정지" },
    )
    .selected(animation.playing)
    .disabled(busy || closing || !ui.view.host.supports_command(&transport))
    .on_click(ui.cx.listener(move |view, _, window, cx| {
        window.focus(&view.focus, cx);
        view.send_at(revision, transport.clone(), cx);
        // A queued Play can still be waiting when Close reads an idle projection.
        if starting && view.notice.is_none() {
            view.panels.timeline_play_requested = true;
        }
    }));
    let controls = row()
        .child(ui.heading("프레임"))
        .child(playback)
        .child(crate::controls::separator(true))
        .children(
            [
                (
                    "반복",
                    AnimationCommand::SetLoop(!animation.looping),
                    animation.looping,
                    !busy,
                ),
                (
                    "어니언 스킨",
                    AnimationCommand::SetOnionSkin(!animation.onion_skin),
                    animation.onion_skin,
                    enabled,
                ),
                (
                    "빈 셀로 추가",
                    default_ms.map_or(AnimationCommand::InsertBlank { after: id }, |duration_ms| {
                        AnimationCommand::InsertTimed {
                            after: id,
                            duplicate: false,
                            duration_ms,
                        }
                    }),
                    false,
                    enabled,
                ),
                (
                    "셀 복제로 추가",
                    default_ms.map_or(AnimationCommand::Duplicate(id), |duration_ms| {
                        AnimationCommand::InsertTimed {
                            after: id,
                            duplicate: true,
                            duration_ms,
                        }
                    }),
                    false,
                    enabled,
                ),
                (
                    "프레임 삭제",
                    AnimationCommand::Delete(id),
                    false,
                    enabled && animation.frames.len() > 1,
                ),
                (
                    "앞으로",
                    AnimationCommand::Move {
                        frame: id,
                        index: u16::try_from(index.saturating_sub(1)).unwrap_or(0),
                    },
                    false,
                    enabled && index > 0,
                ),
                (
                    "뒤로",
                    AnimationCommand::Move {
                        frame: id,
                        index: u16::try_from(index + 1).unwrap_or(u16::MAX),
                    },
                    false,
                    enabled && index + 1 < animation.frames.len(),
                ),
            ]
            .map(|(label, cmd, active, enabled)| {
                ui.button(label, EditorCommand::Animation(cmd), active, enabled)
            }),
        );
    let controls = controls.children(animation.active_track.map(|track| {
        let unlocked = p.layers.iter().any(|layer| {
            matches!(layer.id, LayerTreeNodeId::Raster(r) if Some(r) == p.active_layer)
                && !layer.locked
        });
        let has_other_layer = p
            .layers
            .iter()
            .filter(|layer| matches!(layer.id, LayerTreeNodeId::Raster(_)))
            .nth(1)
            .is_some();
        ui.button(
            "선택 셀 삭제",
            EditorCommand::Animation(AnimationCommand::DeleteExposure { track, frame: id }),
            false,
            enabled && unlocked && has_other_layer,
        )
    }));
    let duration_editable = enabled
        && ui.view.host.supports_command(&EditorCommand::Animation(
            AnimationCommand::SetDuration {
                frame: id,
                duration_ms: active.duration_ms,
            },
        ));
    let mode = crate::controls::labeled(
        compact_button("timeline-time-unit"),
        IconName::Clock,
        if fps { "FPS" } else { "ms" },
    )
    .on_click(ui.cx.listener(|view, _, window, cx| {
        window.focus(&view.focus, cx);
        view.panels.timeline_fps = !view.panels.timeline_fps;
        cx.notify();
    }));
    let duration = ui.field(
        if fps {
            "프레임 FPS · Enter"
        } else {
            "프레임 ms · Enter"
        },
        id.0.to_string(),
        timing_value(active.duration_ms, fps),
        duration_editable,
        move |view, t, cx| {
            let duration_ms = parse_timing(t, fps)?;
            view.send(
                EditorCommand::Animation(AnimationCommand::SetDuration {
                    frame: id,
                    duration_ms,
                }),
                cx,
            );
            Ok(())
        },
    );
    let all = ui.field(
        if fps {
            "전체 FPS · Enter"
        } else {
            "전체 ms · Enter"
        },
        "all-frames".into(),
        if animation
            .frames
            .iter()
            .all(|frame| frame.duration_ms == active.duration_ms)
        {
            timing_value(active.duration_ms, fps)
        } else {
            String::new()
        },
        enabled
            && ui.view.host.supports_command(&EditorCommand::Animation(
                AnimationCommand::SetAllDurations {
                    duration_ms: active.duration_ms,
                },
            )),
        move |view, t, cx| {
            let duration_ms = parse_timing(t, fps)?;
            view.send(
                EditorCommand::Animation(AnimationCommand::SetAllDurations { duration_ms }),
                cx,
            );
            Ok(())
        },
    );
    let default = ui.field(
        if fps {
            "새 프레임 FPS · Enter"
        } else {
            "새 프레임 ms · Enter"
        },
        "new-frame-time".into(),
        default_ms.map_or_else(String::new, |ms| timing_value(ms, fps)),
        enabled,
        move |view, t, cx| {
            view.panels.timeline_default_ms = if t.trim().is_empty() {
                None
            } else {
                Some(parse_timing(t, fps)?)
            };
            cx.notify();
            Ok(())
        },
    );
    let panel = column()
        .gap_1()
        .flex_shrink_0()
        .child(
            row()
                .child(list_toggle)
                .child(crate::controls::separator(true))
                .child(controls)
                .child(crate::controls::separator(true))
                .child(ui.heading(format!("{} / {}", index + 1, animation.frames.len())))
                .child(close),
        )
        .child(
            row()
                .child(mode)
                .child(div().w(px(136.)).child(duration))
                .child(div().w(px(136.)).child(all))
                .child(div().w(px(160.)).child(default)),
        );
    if collapsed {
        return panel;
    }
    exposure_grid(ui, panel, animation, index, enabled)
}

fn timing_value(duration_ms: u32, fps: bool) -> String {
    if fps {
        let rate = 1000.0 / f64::from(duration_ms);
        (0..=9)
            .map(|digits| format!("{rate:.digits$}"))
            .find(|label| parse_timing(label, true) == Ok(duration_ms))
            .unwrap_or_else(|| rate.to_string())
    } else {
        duration_ms.to_string()
    }
}

fn parse_timing(text: &str, fps: bool) -> Result<u32, &'static str> {
    let value = text
        .trim()
        .parse::<f64>()
        .map_err(|_| "올바른 숫자를 입력하세요.")?;
    if fps && !(0.0..=1000.0).contains(&value) {
        return Err("FPS는 0보다 크고 1000 이하여야 합니다.");
    }
    let duration = if fps { (1000.0 / value).round() } else { value };
    if !duration.is_finite() || duration.fract() != 0.0 || !(1.0..=60_000.0).contains(&duration) {
        return Err("프레임 시간은 1~60000 ms입니다.");
    }
    Ok(duration as u32)
}

fn exposure_grid(
    ui: &mut PanelUi,
    panel: Div,
    animation: &AnimationProjection,
    index: usize,
    enabled: bool,
) -> Div {
    let id = animation.frames[index].id;
    let revision = ui.revision;
    let compact = ui.view.compact_workspace;
    let width = f32::from(ui.window.viewport_size().width);
    let name_width = if compact { 98. } else { 142. };
    let cell_width = if compact { 52. } else { 76. };
    let page_size = ((width - name_width - 16.) / cell_width).clamp(1., 12.) as usize;
    let pages = animation.frames.len().div_ceil(page_size);
    let follow_active = ui.view.panels.last_frame != Some(id);
    if follow_active {
        ui.view.panels.frames_page = index / page_size;
        ui.view.panels.last_frame = Some(id);
    }
    let page = ui.view.panels.frames_page.min(pages - 1);
    let first = page * page_size;
    let visible = &animation.frames[first..(first + page_size).min(animation.frames.len())];
    let snapshot = ui.view.host.frame_thumbnails();
    let ids: Vec<_> = visible.iter().map(|frame| frame.id).collect();
    ui.keep_thumbnails(|key| match key {
        Thumbnail::Frame(id) => ids.contains(&id),
        _ => true,
    });
    let request = (snapshot.project_epoch, snapshot.generation, ids);
    if !animation.playing && ui.view.panels.requested.as_ref() != Some(&request) {
        ui.view.host.request_frame_thumbnails(&request.2);
        ui.view.panels.requested = Some(request);
    }
    let focus = ui
        .view
        .panels
        .frames_focus
        .get_or_insert_with(|| ui.cx.focus_handle().tab_stop(true))
        .clone();
    let mut header = row()
        .flex_nowrap()
        .gap_0()
        .bg(rgb(theme::PANEL_HEADER))
        .child(div().w(px(name_width)).px_2().child("레이어 / 프레임"));
    let grid = div()
        .id("animation-grid")
        .track_focus(&focus)
        .on_key_down(ui.cx.listener(move |v, event: &KeyDownEvent, _, cx| {
            if !enabled || event.keystroke.modifiers.modified() {
                return;
            }
            let snapshot = v.host.snapshot();
            let animation = &snapshot.animation;
            let Some(current) = animation
                .frames
                .iter()
                .position(|f| Some(f.id) == animation.active_frame)
            else {
                return;
            };
            let key = event.keystroke.key.as_str();
            if let ("up" | "down", Some(track)) = (key, animation.active_track) {
                let frame = animation.frames[current].id;
                if let Some(row) = animation.tracks.iter().position(|t| t.id == track) {
                    let adjacent = if key == "up" {
                        animation.tracks[..row]
                            .iter()
                            .rev()
                            .find(|t| t.frames.contains(&frame))
                    } else {
                        animation.tracks[row + 1..]
                            .iter()
                            .find(|t| t.frames.contains(&frame))
                    };
                    if let Some(target) = adjacent {
                        v.send_at(
                            snapshot.revision,
                            EditorCommand::Animation(AnimationCommand::SelectExposure {
                                track: target.id,
                                frame,
                            }),
                            cx,
                        );
                    }
                }
                cx.stop_propagation();
                return;
            }
            let next = match event.keystroke.key.as_str() {
                "left" => current.saturating_sub(1),
                "right" => (current + 1).min(animation.frames.len() - 1),
                "home" => 0,
                "end" => animation.frames.len() - 1,
                _ => return,
            };
            if next != current {
                v.send_at(
                    snapshot.revision,
                    EditorCommand::Animation(AnimationCommand::Select(animation.frames[next].id)),
                    cx,
                );
            }
            cx.stop_propagation();
        }));
    for (n, frame) in visible.iter().enumerate() {
        let number = first + n + 1;
        let frame_id = frame.id;
        let focus = focus.clone();
        let select = EditorCommand::Animation(AnimationCommand::Select(frame_id));
        let mut frame_button = compact_ghost_button(("timeline-frame", n))
            .label(number.to_string())
            .accessibility_label(format!("프레임 {number}, {} ms", frame.duration_ms))
            .tooltip(format!("프레임 {number} · {} ms", frame.duration_ms))
            .w(px(cell_width))
            .selected(frame_id == id)
            .disabled(!enabled || !ui.view.host.supports_command(&select))
            .flex_shrink_0()
            .on_click(ui.cx.listener(move |v, _, window, cx| {
                window.focus(&focus, cx);
                v.send_at(revision, select.clone(), cx);
            }));
        if let Some(preview) = snapshot.displayed_frame(frame.id)
            && let Some(image) = ui.thumbnail(Thumbnail::Frame(frame.id), &preview.surface)
        {
            frame_button = frame_button.child(image.w(px(24.)).h(px(18.)));
        }
        header = header.child(frame_button);
    }
    let tracks = &animation.tracks;
    let scroll = &ui.view.panels.tracks_scroll;
    if animation.active_track != ui.view.panels.last_track {
        if let Some(index) = tracks
            .iter()
            .position(|t| Some(t.id) == animation.active_track)
        {
            scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        ui.view.panels.last_track = animation.active_track;
    }
    let row_height = if compact { 42. } else { 29. };
    let viewport_height = f32::from(ui.window.viewport_size().height);
    let height =
        (row_height * tracks.len() as f32).min(viewport_height * if compact { 0.5 } else { 0.23 });
    let projection = ui.view.projection.clone();
    let rows = uniform_list(
        "animation-tracks",
        tracks.len(),
        ui.cx
            .processor(move |view, range: std::ops::Range<usize>, _, cx| {
                let animation = &projection.animation;
                let visible =
                    &animation.frames[first..(first + page_size).min(animation.frames.len())];
                range
                    .map(|index| {
                        let track = &animation.tracks[index];
                        let current = animation.active_track == Some(track.id);
                        let mut line = row()
                            .id(("animation-track", index))
                            .flex_nowrap()
                            .gap_0()
                            .h(px(row_height))
                            .child(
                                div()
                                    .w(px(name_width))
                                    .h_full()
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .bg(rgb(if current {
                                        theme::ACTIVE_PANEL
                                    } else {
                                        theme::TAB_STRIP
                                    }))
                                    .child(div().min_w_0().truncate().child(track.name.clone())),
                            );
                        for (n, frame) in visible.iter().enumerate() {
                            let present = track.frames.contains(&frame.id);
                            let selected = current && frame.id == id;
                            let select =
                                EditorCommand::Animation(AnimationCommand::SelectExposure {
                                    track: track.id,
                                    frame: frame.id,
                                });
                            let focus = focus.clone();
                            let label = format!(
                                "{} · 프레임 {} · {}",
                                track.name,
                                first + n + 1,
                                if present {
                                    "셀 선택"
                                } else {
                                    "빈 셀 만들기"
                                }
                            );
                            let cell = compact_ghost_button(("cell", n))
                                .w(px(cell_width))
                                .h_full()
                                .flex_shrink_0()
                                .border_1()
                                .border_color(rgb(if selected {
                                    theme::ACTIVE_TAB_LINE
                                } else {
                                    theme::PANEL_DIVIDER
                                }))
                                .when(selected, |b| b.bg(rgb(theme::ACTIVE_PANEL)))
                                .when(present, |b| {
                                    b.child(
                                        div()
                                            .size(px(8.))
                                            .rounded_full()
                                            .bg(rgb(theme::FOREGROUND)),
                                    )
                                })
                                .when(!present, |b| b.label("+"))
                                .accessibility_label(label.clone())
                                .tooltip(label)
                                .selected(selected)
                                .disabled(!enabled || !view.host.supports_command(&select))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    window.focus(&focus, cx);
                                    view.send_at(revision, select.clone(), cx);
                                }));
                            line = line.child(cell);
                        }
                        line
                    })
                    .collect::<Vec<_>>()
            }),
    )
    .track_scroll(scroll)
    .w_full()
    .h(px(height));
    let page_controls = (pages > 1).then(|| {
        row()
            .child(
                crate::controls::labeled(
                    compact_button("previous-frame-page"),
                    IconName::ArrowLeft,
                    "이전 목록",
                )
                .disabled(page == 0)
                .on_click(ui.cx.listener(move |v, _, _, cx| {
                    v.panels.frames_page = page.saturating_sub(1);
                    cx.notify();
                })),
            )
            .child(format!("{} / {}", page + 1, pages))
            .child(
                crate::controls::labeled(
                    compact_button("next-frame-page"),
                    IconName::ArrowRight,
                    "다음 목록",
                )
                .disabled(page + 1 >= pages)
                .on_click(ui.cx.listener(move |v, _, _, cx| {
                    v.panels.frames_page = page + 1;
                    cx.notify();
                })),
            )
    });
    let pen = ui.view.host.pen_scroll();
    let tracks_pen_scroll = ui
        .view
        .panels
        .tracks_pen_scroll
        .get_or_insert_with(|| pen.track(scroll.0.borrow().base_handle.clone()));
    panel
        .children(page_controls)
        .child(grid.child(header).child(tracks_pen_scroll.vertical(rows)))
}
