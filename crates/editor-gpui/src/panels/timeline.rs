use super::*;

impl EditorView {
    pub(crate) fn toggle_timeline(&mut self, cx: &mut Context<Self>) {
        if self.panels.timeline_close_receipt.is_some() {
            return;
        }
        self.notice = None;
        let compact = self.compact_workspace;
        if !compact && !self.timeline {
            self.timeline = true;
        } else {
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
            self.timeline = false;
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
        return row().child(ui.button(
            "애니메이션 시작",
            EditorCommand::Animation(AnimationCommand::Enable),
            false,
            !busy,
        ));
    };
    let id = active.id;
    let collapsed = ui.view.panels.frames_collapsed;
    let closing = ui.view.panels.timeline_close_receipt.is_some();
    let list_toggle = compact_ghost_button("timeline-toggle-frames")
        .label(if collapsed {
            "프레임 목록 펼치기"
        } else {
            "프레임 목록 접기"
        })
        .on_click(ui.cx.listener(|view, _, window, cx| {
            window.focus(&view.focus, cx);
            view.panels.frames_collapsed = !view.panels.frames_collapsed;
            cx.notify();
        }));
    let close = compact_ghost_button("timeline-close")
        .label(if closing {
            "재생 정지 확인 중"
        } else {
            "타임라인 닫기"
        })
        .disabled(closing)
        .on_click(ui.cx.listener(|view, _, window, cx| {
            window.focus(&view.focus, cx);
            view.toggle_timeline(cx);
        }));
    let starting = !animation.playing;
    let transport = EditorCommand::Animation(if starting {
        AnimationCommand::Play
    } else {
        AnimationCommand::Stop
    });
    let revision = p.revision;
    let playback = compact_ghost_button("timeline-playback")
        .label(if starting { "재생" } else { "정지" })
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
    let controls = row().child(ui.heading("프레임")).child(playback).children(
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
                "빈 프레임",
                AnimationCommand::InsertBlank { after: id },
                false,
                enabled,
            ),
            ("복제", AnimationCommand::Duplicate(id), false, enabled),
            (
                "삭제",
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
    let duration_editable = enabled
        && ui.view.host.supports_command(&EditorCommand::Animation(
            AnimationCommand::SetDuration {
                frame: id,
                duration_ms: active.duration_ms,
            },
        ));
    let duration = ui.field(
        "재생 시간 (ms) · Enter",
        id.0.to_string(),
        active.duration_ms.to_string(),
        duration_editable,
        move |view, t, cx| {
            let duration_ms = t
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=60_000).contains(n))
                .ok_or("프레임 시간은 1~60000 ms입니다.")?;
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
    let panel = column().gap_1().flex_shrink_0().child(
        row()
            .child(list_toggle)
            .child(controls)
            .child(div().w(px(136.)).child(duration))
            .child(ui.heading(format!("{} / {}", index + 1, animation.frames.len())))
            .child(close),
    );
    if collapsed {
        return panel;
    }
    const PAGE_SIZE: usize = 12;
    let pages = animation.frames.len().div_ceil(PAGE_SIZE);
    let follow_active = ui.view.panels.last_frame != Some(id);
    if follow_active {
        ui.view.panels.frames_page = index / PAGE_SIZE;
        ui.view.panels.last_frame = Some(id);
    }
    let page = ui.view.panels.frames_page.min(pages - 1);
    let first = page * PAGE_SIZE;
    let visible = &animation.frames[first..(first + PAGE_SIZE).min(animation.frames.len())];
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
    let scroll = &ui.view.panels.frames_scroll;
    if follow_active {
        scroll.scroll_to_item(index - first);
    }
    let mut frames = div()
        .flex()
        .flex_row()
        .gap_1()
        .items_center()
        .id("animation-frames")
        .overflow_x_scroll()
        .track_scroll(scroll)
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
        let frame_id = frame.id;
        let focus = focus.clone();
        let select = EditorCommand::Animation(AnimationCommand::Select(frame_id));
        let mut frame_button = compact_ghost_button(("timeline-frame", n))
            .label(format!("{} · {} ms", first + n + 1, frame.duration_ms))
            .selected(frame_id == id)
            .disabled(!enabled || !ui.view.host.supports_command(&select))
            .flex_shrink_0()
            .on_click(ui.cx.listener(move |v, _, window, cx| {
                window.focus(&focus, cx);
                v.send(select.clone(), cx);
            }));
        if let Some(preview) = snapshot.displayed_frame(frame.id)
            && let Some(image) = ui.thumbnail(Thumbnail::Frame(frame.id), &preview.data_uri)
        {
            frame_button = frame_button.child(image.w(px(34.)).h(px(24.)));
        }
        frames = frames.child(frame_button);
    }
    let page_controls = (pages > 1).then(|| {
        row()
            .child(
                compact_button("previous-frame-page")
                    .label("이전 목록")
                    .disabled(page == 0)
                    .on_click(ui.cx.listener(move |v, _, _, cx| {
                        v.panels.frames_page = page.saturating_sub(1);
                        cx.notify();
                    })),
            )
            .child(format!("{} / {}", page + 1, pages))
            .child(
                compact_button("next-frame-page")
                    .label("다음 목록")
                    .disabled(page + 1 >= pages)
                    .on_click(ui.cx.listener(move |v, _, _, cx| {
                        v.panels.frames_page = page + 1;
                        cx.notify();
                    })),
            )
    });
    panel.children(page_controls).child(frames)
}
