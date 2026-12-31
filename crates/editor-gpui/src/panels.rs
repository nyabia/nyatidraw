use std::{cell::Cell, collections::BTreeMap, ops::RangeInclusive, rc::Rc, sync::Arc};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Selectable, Sizable,
    button::Button,
    input::{Input, InputEvent, InputState},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
};
use gpui_kit::{prelude::*, *};
use nyatidraw_api::*;

use crate::{
    EditorView, PenScrollTarget,
    controls::{compact_button, compact_ghost_button, editor_icon},
    theme,
};

mod adjustment;
pub(crate) use adjustment::AdjustmentMode;
mod edit_overlay;
pub(crate) use edit_overlay::edit_overlay;
mod artwork;
mod brush_picker;
mod brush_tip;
mod colors;
mod layers;
mod reference;
mod timeline;

impl EditorView {
    fn panel_popup(&self, content: impl IntoElement) -> AnyElement {
        self.measure_menu_surface(
            div()
                .occlude()
                .rounded_md()
                .border_1()
                .border_color(rgb(theme::PANEL))
                .bg(rgb(theme::DIALOG_SURFACE))
                .text_color(rgb(theme::FOREGROUND))
                .child(content),
        )
    }
}

fn icon(name: IconName) -> Svg {
    editor_icon(name).unwrap_or_else(svg).size(px(14.))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Thumbnail {
    Layer(LayerId),
    Mask(MaskId),
    Frame(FrameId),
}

struct SliderControl {
    binding: EditorCommand,
    range: RangeInclusive<i32>,
    authority: i32,
    state: Entity<SliderState>,
    pressed_x: Rc<Cell<Option<Pixels>>>,
    _subscription: Subscription,
}

impl SliderControl {
    fn track(&self, slider: AnyElement, enabled: bool) -> Div {
        let track = div().min_w_0().px(px(8.)).child(slider);
        if !enabled {
            self.pressed_x.take();
            return track;
        }

        let down = self.pressed_x.clone();
        let cancel = self.pressed_x.clone();
        let up = self.pressed_x.clone();
        let state = self.state.clone();
        let finish = move |event: &MouseUpEvent, window: &mut Window, cx: &mut App| {
            if event.button != MouseButton::Left {
                return;
            }
            let Some(start) = up.take() else { return };
            if (start - event.position.x).abs() < px(1.) {
                return;
            }
            // A fast drag can reach mouse-up before GPUI delivers its first drag-move.
            state.update(cx, |state, cx| {
                state.update_value_by_position(Axis::Horizontal, event.position, false, window, cx);
                state.handle_release(cx);
            });
        };
        track
            .capture_any_mouse_down(move |e, _, _| {
                if e.button == MouseButton::Left {
                    down.set(Some(e.position.x));
                }
            })
            .on_mouse_down_out(move |e, _, _| {
                if e.button == MouseButton::Left {
                    cancel.take();
                }
            })
            .capture_any_mouse_up(finish.clone())
            .on_mouse_up_out(MouseButton::Left, finish)
    }
}

struct TextControl {
    target: String,
    authority: String,
    state: Entity<InputState>,
    _subscription: Subscription,
    preview: bool,
    commit: FieldCommit,
    dirty: bool,
}
type FieldCommit = std::rc::Rc<
    dyn Fn(&mut EditorView, &str, &mut Context<EditorView>) -> Result<(), &'static str>,
>;

fn commit_field(view: &mut EditorView, label: &'static str, cx: &mut Context<EditorView>) -> bool {
    let Some(field) = view.panels.fields.get(label) else {
        return false;
    };
    let text = field.state.read(cx).value().to_string();
    let commit = field.commit.clone();
    let error = commit(view, &text, cx).err().map(str::to_owned);
    let ok = error.is_none() && view.notice.is_none();
    if ok && let Some(field) = view.panels.fields.get_mut(label) {
        field.dirty = false;
        field.authority.clear();
    }
    view.panels.input_error = error;
    cx.notify();
    ok
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CorrectionIntent {
    Preview,
    Commit,
    Cancel,
}

#[derive(Clone, Copy)]
enum PendingPreview {
    Transform {
        epoch: u64,
        layer: Option<LayerId>,
        value: AffineTransform,
        commit: bool,
    },
    Correction {
        epoch: u64,
        target: LayerId,
        generation: u64,
        sent: ColorAdjustment,
        requested: ColorAdjustment,
        intent: CorrectionIntent,
    },
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewSession {
    Transform(u64, Option<LayerId>),
    Correction(u64, LayerId),
}

pub(crate) fn cancel_pending_preview(view: &mut EditorView) {
    view.panels.pending_preview = None;
    view.panels.failed_preview = view.panels.preview_session.is_some();
}

pub(crate) fn reconcile_preview(view: &mut EditorView, cx: &mut Context<EditorView>) {
    let p = view.projection.clone();
    let epoch = view.host.project_epoch();
    let session = if let Some(a) = &p.edit.color_adjustment {
        Some(PreviewSession::Correction(epoch, a.target))
    } else if p.edit.transform.is_some() {
        Some(PreviewSession::Transform(epoch, p.active_layer))
    } else {
        None
    };
    if session.is_none() && !p.edit.has_selection {
        view.panels.overlay = Default::default();
    }
    if view.panels.preview_session != session {
        view.panels.preview_session = session;
        view.panels.pending_preview = None;
        view.panels.failed_preview = false;
        view.panels.fields.retain(|_, field| !field.preview);
        view.panels.initial_filter = ImageFilter::None;
        if let Some(a) = &p.edit.color_adjustment
            && let Some((expected, layer, filter)) = view.panels.next_filter.take()
            && expected == epoch
            && a.target == layer
            && a.adjustment == ColorAdjustment::default()
        {
            view.panels.initial_filter = filter;
            adjustment::submit_correction(
                view,
                p.revision,
                a,
                ColorAdjustment {
                    filter,
                    ..Default::default()
                },
                CorrectionIntent::Preview,
                cx,
            );
            return;
        }
    }
    let Some(pending) = view.panels.pending_preview else {
        return;
    };
    if p.edit.error.is_some() {
        cancel_pending_preview(view);
        return;
    }
    let command = match pending {
        PendingPreview::Transform {
            epoch: expected,
            layer,
            value,
            commit,
        } => {
            let Some(t) = p
                .edit
                .transform
                .as_ref()
                .filter(|_| epoch == expected && p.active_layer == layer)
            else {
                view.panels.pending_preview = None;
                return;
            };
            if !t.can_commit || t.transform != value {
                return;
            }
            commit.then_some(EditorCommand::Edit(EditCommand::FreeTransform(
                TransformCommand::Commit {
                    generation: t.generation,
                },
            )))
        }
        PendingPreview::Correction {
            epoch: expected,
            target,
            generation,
            sent,
            requested,
            intent,
        } => {
            let Some(a) = p
                .edit
                .color_adjustment
                .as_ref()
                .filter(|a| epoch == expected && a.target == target)
            else {
                view.panels.pending_preview = None;
                return;
            };
            if !a.can_commit || a.generation <= generation || a.adjustment != sent {
                return;
            }
            if intent == CorrectionIntent::Cancel {
                view.panels.pending_preview = None;
                view.send_at(
                    p.revision,
                    EditorCommand::Edit(EditCommand::ColorAdjustment(
                        ColorAdjustmentCommand::Cancel,
                    )),
                    cx,
                );
                return;
            }
            if requested != sent {
                adjustment::submit_correction(view, p.revision, a, requested, intent, cx);
                return;
            }
            (intent == CorrectionIntent::Commit).then_some(EditorCommand::Edit(
                EditCommand::ColorAdjustment(ColorAdjustmentCommand::Commit {
                    generation: a.generation,
                }),
            ))
        }
    };
    if !view.panels.has_unapplied_preview() {
        view.panels.pending_preview = None;
        if let Some(command) = command {
            view.send_at(p.revision, command, cx);
        }
    }
}

pub(crate) fn finish_edit(
    view: &mut EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) {
    let correction = view
        .projection
        .edit
        .color_adjustment
        .as_ref()
        .map(|a| a.target);
    apply_preview(
        view,
        view.epoch,
        view.projection.active_layer,
        correction,
        cx,
    );
    if !view.panels.has_unapplied_preview() {
        window.focus(&view.focus, cx);
    }
}

fn apply_preview(
    view: &mut EditorView,
    epoch: u64,
    layer: Option<LayerId>,
    correction: Option<LayerId>,
    cx: &mut Context<EditorView>,
) {
    let current = view.host.snapshot();
    if view.host.project_epoch() != epoch
        || match correction {
            Some(target) => current
                .edit
                .color_adjustment
                .as_ref()
                .is_none_or(|a| a.target != target),
            None => current.active_layer != layer || current.edit.transform.is_none(),
        }
    {
        view.panels.input_error = Some("편집 대상이 변경되었습니다.".into());
        cx.notify();
        return;
    }
    let labels: Vec<_> = view
        .panels
        .fields
        .iter()
        .filter_map(|(label, field)| (field.preview && field.dirty).then_some(*label))
        .collect();
    for label in labels {
        if !commit_field(view, label, cx) {
            return;
        }
    }
    if let Some(pending) = &mut view.panels.pending_preview {
        match pending {
            PendingPreview::Transform { commit, .. } => *commit = true,
            PendingPreview::Correction { intent, .. } => {
                if *intent == CorrectionIntent::Cancel {
                    return;
                }
                *intent = CorrectionIntent::Commit;
            }
        }
        reconcile_preview(view, cx);
        return;
    }
    if view.panels.failed_preview {
        view.panels.input_error =
            Some("미리보기가 거절되었습니다. 값을 다시 변경하거나 취소하세요.".into());
        cx.notify();
        return;
    }
    let p = view.host.snapshot();
    if let Some(command) = p.edit.commit_preview() {
        view.send_at(p.revision, EditorCommand::Edit(command), cx);
    }
}

#[derive(Default)]
pub(crate) struct PanelState {
    reference: reference::Reference,
    navigating: bool,
    pending_center: Option<ViewportCommand>,
    sliders: BTreeMap<&'static str, SliderControl>,
    fields: BTreeMap<&'static str, TextControl>,
    color_mode: colors::ColorMode,
    pub(super) color_popup: Option<bool>,
    color_background: bool,
    pub(super) palette_menu: Option<usize>,
    pub(super) palette_more_open: bool,
    palette_press: Option<usize>,
    palette_down: Option<usize>,
    palette_hold: Option<Task<()>>,
    group: Option<GroupId>,
    last_active_layer: Option<LayerId>,
    layer_interaction: layers::LayerInteraction,
    collapsed_groups: std::collections::BTreeSet<GroupId>,
    layer_drop: Option<(LayerTreeNodeId, layers::DropPosition)>,
    managed_preset: Option<BrushPresetName>,
    pub(super) brushes: brush_picker::BrushSession,
    pub(crate) adjustment_mode: AdjustmentMode,
    initial_filter: ImageFilter,
    next_filter: Option<(u64, LayerId, ImageFilter)>,
    overlay: edit_overlay::EditOverlay,
    pending_preview: Option<PendingPreview>,
    preview_session: Option<PreviewSession>,
    failed_preview: bool,
    pub(super) preset_page: artwork::PresetPage,
    brush_options_open: bool,
    pub(super) brush_shelf: Option<nyatidraw_editor_ui::brush_library::BrushShelf>,
    brush_tip: brush_tip::TipPanel,
    pub(super) brush_property_open: Option<&'static str>,
    confirm_preset: Option<(BrushPresetName, bool)>,
    selection_radius: Option<u8>,
    pub(super) input_error: Option<String>,
    pub(super) dock_height: Option<Pixels>,
    pub(super) expanded_dock: Option<PanelKind>,
    thumbnails: BTreeMap<Thumbnail, (Arc<nyatidraw_tiles::FlattenedRgba8>, Arc<RenderImage>)>,
    frames_collapsed: bool,
    timeline_fps: bool,
    timeline_default_ms: Option<u32>,
    timeline_play_requested: bool,
    timeline_close_receipt: Option<(u128, bool)>,
    frames_page: usize,
    tracks_scroll: UniformListScrollHandle,
    tracks_pen_scroll: Option<PenScrollTarget>,
    last_track: Option<TrackId>,
    frames_focus: Option<FocusHandle>,
    last_frame: Option<FrameId>,
    requested: Option<(u64, u64, Vec<FrameId>)>,
    sampled: BTreeMap<Option<LayerId>, PanelSlot>,
    brush_example: nyatidraw_editor_ui::brush_preview::Example,
    pending_samples: Vec<BrushSampleKey>,
    preset_samples: Vec<(BrushSampleKey, Option<Arc<RenderImage>>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum PanelKey {
    Navigator(u64, u64),
    Layer(u64, nyatidraw_tiles::ObjectHash, nyatidraw_api::PanelSample),
}

#[derive(Default)]
struct PanelSlot {
    requested: Option<PanelKey>,
    latest: Option<PanelKey>,
    pending: bool,
    image: Option<Arc<RenderImage>>,
}

type BrushSampleKey = (
    BrushPresetValues,
    [u8; 4],
    nyatidraw_editor_ui::brush_preview::Example,
);

impl PanelState {
    pub(crate) fn frames_have_focus(&self, window: &Window) -> bool {
        !self.frames_collapsed
            && self
                .frames_focus
                .as_ref()
                .is_some_and(|f| f.is_focused(window))
    }

    pub(crate) fn cancel_reference_contact(&mut self) -> bool {
        self.reference.cancel_contact()
    }
    pub(super) fn preview_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.fields
            .values()
            .any(|field| field.preview && field.state.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn has_unapplied_preview(&self) -> bool {
        self.fields
            .values()
            .any(|field| field.preview && field.dirty)
    }
    pub(crate) fn preview_not_ready(&self) -> bool {
        self.has_unapplied_preview() || self.pending_preview.is_some() || self.failed_preview
    }

    pub(crate) fn defer_correction_cancel(&mut self) -> bool {
        let Some(PendingPreview::Correction { intent, .. }) = &mut self.pending_preview else {
            return false;
        };
        *intent = CorrectionIntent::Cancel;
        true
    }

    pub(crate) fn reset_document(&mut self, window: &mut Window, cx: &mut App) {
        for image in std::mem::take(&mut self.sampled)
            .into_values()
            .filter_map(|slot| slot.image)
        {
            cx.drop_image(image, Some(window));
        }
        for (_, pixels) in std::mem::take(&mut self.thumbnails).into_values() {
            cx.drop_image(pixels, Some(window));
        }
        for (_, pixels) in std::mem::take(&mut self.preset_samples) {
            if let Some(pixels) = pixels {
                cx.drop_image(pixels, Some(window));
            }
        }
        let mut reference = std::mem::take(&mut self.reference);
        reference.cancel_contact();
        *self = Self {
            reference,
            ..Self::default()
        };
    }
}

struct PanelUi<'a, 'cx> {
    view: &'a mut EditorView,
    window: &'a mut Window,
    cx: &'a mut Context<'cx, EditorView>,
    revision: Revision,
    preview_fields: bool,
    panel_width: f32,
    panel_height: f32,
    horizontal_rail: bool,
    narrow_rail: bool,
}

#[derive(Clone, Copy, Debug)]
enum NumberTarget {
    Brush(DrawingTool),
    Layer(LayerTreeNodeId),
}

enum NumberScale {
    BrushSize(DrawingTool),
    Percent { min: i32 },
    Strength,
}

fn column() -> Div {
    div().flex().flex_col().gap_2().min_w_0()
}

fn row() -> Div {
    div().flex().flex_row().items_center().flex_wrap().gap_1()
}

fn busy(p: &UiProjection) -> bool {
    p.edit.busy
        || p.edit.transform.is_some()
        || p.edit.color_adjustment.is_some()
        || p.animation.playing
}

impl PanelUi<'_, '_> {
    fn integer_slider(
        &mut self,
        label: &'static str,
        value: i32,
        range: RangeInclusive<i32>,
        unit: &'static str,
        enabled: bool,
        command: impl Fn(i32) -> EditorCommand + Copy + 'static,
    ) -> Div {
        let tool = self.view.host.snapshot().drawing_tool;
        let limits = range.clone();
        let input = self.field_input(
            label,
            format!("{tool:?}"),
            value.to_string(),
            enabled,
            true,
            move |view, text, cx| {
                if view.host.snapshot().drawing_tool != tool {
                    return Err("도구가 변경되었습니다.");
                }
                let number = text
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| "숫자를 입력하세요.")?
                    .clamp(*limits.start(), *limits.end());
                view.send(command(number), cx);
                Ok(())
            },
        );
        let display = row()
            .flex_nowrap()
            .child(self.view.pen_native(input.w(px(52.)).text_right()))
            .child(unit);
        self.slider(label, value, range, display, enabled, command)
    }

    fn number_slider(
        &mut self,
        label: &'static str,
        target: NumberTarget,
        value: i32,
        scale: NumberScale,
        enabled: bool,
        command: impl Fn(i32) -> EditorCommand + Copy + 'static,
    ) -> Div {
        let (range, factor, unit) = match scale {
            NumberScale::BrushSize(tool) => (1..=i32::from(tool.max_size_tenths()), 10., "px"),
            NumberScale::Percent { min } => (min..=100, 1., "%"),
            NumberScale::Strength => (0..=100, 1., ""),
        };
        let enabled = enabled && self.view.host.supports_command(&command(value));
        let edit_range = range.clone();
        let input = self.field_input(
            label,
            format!("{target:?}"),
            (value as f32 / factor).to_string(),
            enabled,
            true,
            move |v, text, cx| {
                let p = v.host.snapshot();
                let same_target = match target {
                    NumberTarget::Brush(tool) => p.drawing_tool == tool,
                    NumberTarget::Layer(id) => layers::selected_layer(v, &p) == Some(id),
                };
                if !same_target {
                    return Ok(());
                }
                let number = text
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or("숫자를 입력하세요.")?;
                let value = ((number * factor).round() as i32)
                    .clamp(*edit_range.start(), *edit_range.end());
                v.send(command(value), cx);
                Ok(())
            },
        );
        let value_editor = row()
            .flex_nowrap()
            .gap(px(3.))
            .child(self.view.pen_native(input.w(px(52.)).text_right()))
            .when(!unit.is_empty(), |r| r.child(unit));
        if matches!(scale, NumberScale::BrushSize(_)) {
            let maximum = *range.end() as f32;
            let position = (1000. * (value as f32).ln() / maximum.ln()).round() as i32;
            self.bound_slider(
                label,
                position,
                0..=1000,
                value_editor,
                enabled,
                command(1),
                move |view, tick, released, window, cx| {
                    let size = maximum.powf(tick as f32 / 1000.).round() as i32;
                    if released {
                        view.send(command(size), cx);
                    } else if let Some(field) = view.panels.fields.get(label) {
                        field.state.update(cx, |input, cx| {
                            input.set_value((size as f32 / 10.).to_string(), window, cx);
                        });
                    }
                },
            )
        } else if matches!(scale, NumberScale::Strength) {
            self.bound_slider(
                label,
                value,
                range,
                value_editor,
                enabled,
                command(0),
                move |view, value, released, window, cx| {
                    if released {
                        view.send(command(value), cx);
                    } else if let Some(field) = view.panels.fields.get(label) {
                        field.state.update(cx, |input, cx| {
                            input.set_value(value.to_string(), window, cx);
                        });
                    }
                },
            )
        } else {
            self.slider(label, value, range, value_editor, enabled, command)
        }
    }

    fn cached_thumbnail(&self, key: Thumbnail) -> Option<Img> {
        let (_, pixels) = self.view.panels.thumbnails.get(&key)?;
        Some(img(pixels.clone()).object_fit(ObjectFit::Contain))
    }

    fn thumbnail(
        &mut self,
        key: Thumbnail,
        frame: &Arc<nyatidraw_tiles::FlattenedRgba8>,
    ) -> Option<Img> {
        let cache = &mut self.view.panels.thumbnails;
        if !cache
            .get(&key)
            .is_some_and(|(cached, _)| Arc::ptr_eq(cached, frame) || cached == frame)
        {
            let pixels = panel_image((frame.width, frame.height, frame.pixels.clone()))?;
            if let Some((_, old)) = cache.insert(key, (frame.clone(), pixels)) {
                self.cx.drop_image(old, Some(self.window));
            }
        }
        self.cached_thumbnail(key)
    }

    fn keep_thumbnails(&mut self, keep: impl Fn(Thumbnail) -> bool) {
        self.view.panels.sampled.retain(|id, slot| {
            if id.is_none_or(|id| keep(Thumbnail::Layer(id))) {
                return true;
            }
            if let Some(image) = slot.image.take() {
                self.cx.drop_image(image, Some(self.window));
            }
            false
        });
        self.view.panels.thumbnails.retain(|key, (_, source)| {
            if keep(*key) {
                true
            } else {
                self.cx.drop_image(source.clone(), Some(self.window));
                false
            }
        });
    }
    fn button(
        &self,
        label: impl Into<SharedString>,
        command: EditorCommand,
        selected: bool,
        enabled: bool,
    ) -> Button {
        let label = label.into();
        crate::controls::named_button(self.command_button(label.clone(), command, enabled), label)
            .selected(selected)
    }

    fn option_toggle(
        &self,
        label: &'static str,
        command: EditorCommand,
        checked: bool,
        enabled: bool,
    ) -> Button {
        self.command_button(label, command, enabled)
            .min_h(px(if self.view.compact_workspace {
                38.
            } else {
                26.
            }))
            .accessibility_label(label)
            .toggled(checked)
            .child(crate::controls::check_mark(checked))
            .child(label)
    }

    fn command_button(
        &self,
        id: impl Into<ElementId>,
        command: EditorCommand,
        enabled: bool,
    ) -> Button {
        let based_on = self.revision;
        compact_ghost_button(id)
            .disabled(!enabled || !self.view.host.supports_command(&command))
            .on_click(self.cx.listener(move |view, _, window, cx| {
                window.focus(&view.focus, cx);
                view.send_at(based_on, command.clone(), cx);
            }))
    }

    fn heading(&self, label: impl Into<SharedString>) -> Div {
        div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0xdfdfdf))
            .child(label.into())
    }

    // Each target owns its pending drag. Replacing the target drops the old subscription.
    fn slider(
        &mut self,
        label: &'static str,
        value: i32,
        range: RangeInclusive<i32>,
        display: impl IntoElement,
        enabled: bool,
        command: impl Fn(i32) -> EditorCommand + 'static,
    ) -> Div {
        let enabled = enabled && self.view.host.supports_command(&command(value));
        let binding = command(*range.start());
        self.bound_slider(
            label,
            value,
            range,
            display,
            enabled,
            binding,
            move |view, value, released, _, cx| {
                if released {
                    view.send(command(value), cx);
                }
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn bound_slider(
        &mut self,
        label: &'static str,
        value: i32,
        range: RangeInclusive<i32>,
        display: impl IntoElement,
        enabled: bool,
        binding: EditorCommand,
        update: impl Fn(&mut EditorView, i32, bool, &mut Window, &mut Context<EditorView>) + 'static,
    ) -> Div {
        let controls = &mut self.view.panels.sliders;
        if controls
            .get(label)
            .is_none_or(|c| c.binding != binding || c.range != range)
        {
            let state = self.cx.new(|_| {
                SliderState::new()
                    .min(*range.start() as f32)
                    .max(*range.end() as f32)
                    .step(1.0)
                    .default_value(value as f32)
            });
            let subscription =
                self.cx
                    .subscribe_in(
                        &state,
                        self.window,
                        move |view, _, event, window, cx| match event {
                            SliderEvent::Change(SliderValue::Single(value)) => {
                                update(view, value.round() as i32, false, window, cx);
                            }
                            SliderEvent::Release(SliderValue::Single(value)) => {
                                update(view, value.round() as i32, true, window, cx);
                            }
                            _ => {}
                        },
                    );
            controls.insert(
                label,
                SliderControl {
                    binding,
                    range,
                    authority: value,
                    state,
                    pressed_x: Rc::default(),
                    _subscription: subscription,
                },
            );
        }
        let control = controls.get_mut(label).expect("slider was installed");
        if control.authority != value {
            control.authority = value;
            control
                .state
                .update(self.cx, |s, cx| s.set_value(value as f32, self.window, cx));
        }
        let slider = Slider::new(&control.state)
            .accessibility_label(label)
            .disabled(!enabled);
        let inline = matches!(
            control.binding,
            EditorCommand::Layer(nyatidraw_api::LayerCommand::SetOpacity { .. })
        );
        let slider = crate::touch_regions::pen_control(slider, self.view.host.pen_scroll());
        let track = control.track(slider, enabled);
        let track = if matches!(
            control.binding,
            EditorCommand::Edit(EditCommand::ColorAdjustment(_))
        ) {
            track.on_key_down(self.cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.edit_preview_key(event, window, cx);
            }))
        } else {
            track
        };
        if inline {
            return row().flex_nowrap().child(track.flex_1()).child(display);
        }
        column()
            .gap_0()
            .child(
                row()
                    .flex_nowrap()
                    .justify_between()
                    .child(label)
                    .child(display),
            )
            .child(track)
    }

    fn field(
        &mut self,
        label: &'static str,
        target: String,
        value: String,
        enabled: bool,
        commit: impl Fn(&mut EditorView, &str, &mut Context<EditorView>) -> Result<(), &'static str>
        + 'static,
    ) -> Div {
        let input = self.field_input(label, target, value, enabled, false, commit);
        column()
            .gap_0()
            .child(self.heading(label))
            .child(self.view.pen_native(input))
    }

    fn field_input(
        &mut self,
        label: &'static str,
        target: String,
        value: String,
        enabled: bool,
        commit_on_blur: bool,
        commit: impl Fn(&mut EditorView, &str, &mut Context<EditorView>) -> Result<(), &'static str>
        + 'static,
    ) -> Input {
        let fields = &mut self.view.panels.fields;
        if fields.get(label).is_none_or(|field| field.target != target) {
            let state = self.cx.new(|cx| {
                InputState::new(self.window, cx)
                    .placeholder(label)
                    .default_value(value.clone())
            });
            let commit: FieldCommit = std::rc::Rc::new(commit);
            let subscription = self.cx.subscribe_in(
                &state,
                self.window,
                move |view, input, event: &InputEvent, window, cx| {
                    let Some(field) = view.panels.fields.get_mut(label) else {
                        return;
                    };
                    if field.state.entity_id() != input.entity_id() {
                        return;
                    }
                    if matches!(event, InputEvent::Change) {
                        field.dirty = input.read(cx).value().as_str() != field.authority;
                        if field.preview {
                            if field.dirty
                                && let Some(pending) = &mut view.panels.pending_preview
                            {
                                match pending {
                                    PendingPreview::Transform { commit, .. } => *commit = false,
                                    PendingPreview::Correction { intent, .. }
                                        if *intent == CorrectionIntent::Commit =>
                                    {
                                        *intent = CorrectionIntent::Preview
                                    }
                                    PendingPreview::Correction { .. } => {}
                                }
                            }
                            cx.notify();
                        }
                    }
                    match event {
                        InputEvent::PressEnter { .. } if field.preview => {
                            finish_edit(view, window, cx)
                        }
                        InputEvent::PressEnter { .. } => {
                            if commit_field(view, label, cx) {
                                window.focus(&view.focus, cx);
                            }
                        }
                        InputEvent::Blur if commit_on_blur && field.dirty => {
                            commit_field(view, label, cx);
                        }
                        _ => {}
                    }
                },
            );
            fields.insert(
                label,
                TextControl {
                    target,
                    authority: value.clone(),
                    state,
                    _subscription: subscription,
                    commit,
                    preview: self.preview_fields,
                    dirty: false,
                },
            );
        } else if let Some(field) = fields.get_mut(label) {
            field.commit = Rc::new(commit);
        }
        let control = fields.get_mut(label).expect("field was installed");
        if control.authority != value && !control.dirty {
            control.authority.clone_from(&value);
            control
                .state
                .update(self.cx, |input, cx| input.set_value(value, self.window, cx));
        }
        Input::new(&control.state)
            .small()
            .aria_label(label)
            .disabled(!enabled)
    }
}

pub(crate) fn panel(
    kind: PanelKind,
    view: &mut EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> AnyElement {
    panel_with_layout(kind, None, view, window, cx)
}

pub(super) fn docked_panel(
    kind: PanelKind,
    layout: crate::dock::PanelLayout,
    view: &mut EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> AnyElement {
    panel_with_layout(kind, Some(layout), view, window, cx)
}

fn panel_with_layout(
    kind: PanelKind,
    docked: Option<crate::dock::PanelLayout>,
    view: &mut EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> AnyElement {
    let horizontal_rail = docked.is_some_and(|layout| layout.horizontal);
    let narrow_rail = docked.is_some_and(|layout| layout.narrow);
    let viewport = window.viewport_size();
    let p = view.projection.clone();
    let preview_fields = kind == PanelKind::ToolProperties && p.edit.transform.is_some();
    if p.edit.transform.is_none() && p.edit.color_adjustment.is_none() {
        view.panels.fields.retain(|_, field| !field.preview);
    }
    let panel_width = docked.map_or_else(
        || {
            let width = f32::from(viewport.width);
            if view.compact_workspace
                && viewport.width > viewport.height
                && kind == PanelKind::Brush
            {
                (width * 0.66).min(318.) - 16.
            } else {
                width - 16.
            }
        },
        |layout| layout.width,
    );
    let mut ui = PanelUi {
        view,
        window,
        cx,
        revision: p.revision,
        preview_fields,
        panel_width,
        panel_height: docked.map_or(f32::from(viewport.height) - 16., |layout| layout.height),
        horizontal_rail,
        narrow_rail,
    };
    let content = match kind {
        PanelKind::Tools => artwork::tools(&ui, &p),
        PanelKind::Brush => artwork::presets(&mut ui, &p),
        PanelKind::BrushSizes => artwork::sizes(&ui, &p),
        PanelKind::ToolProperties => artwork::properties(&mut ui, &p),
        PanelKind::Color => colors(&mut ui, &p, false),
        PanelKind::QuickColors => colors(&mut ui, &p, true),
        PanelKind::Layers => layers::layers(&mut ui, &p),
        PanelKind::History => history(&ui, &p),
        PanelKind::Navigator => navigator(&mut ui, &p),
        PanelKind::Canvas
        | PanelKind::CanvasActions
        | PanelKind::Viewport
        | PanelKind::Adjustments
        | PanelKind::Filters
        | PanelKind::Timeline => {
            unreachable!("rendered by workspace")
        }
    };
    if kind == PanelKind::QuickColors {
        return content.into_any_element();
    }
    let panel_id = match kind {
        PanelKind::ToolProperties if p.edit.transform.is_some() => {
            "panel-ToolProperties-transform".to_owned()
        }
        PanelKind::ToolProperties => format!("panel-ToolProperties-{:?}", p.drawing_tool),
        _ => format!("panel-{kind:?}"),
    };
    let fixed_brush = kind == PanelKind::Brush && artwork::fixed_preset_header(&ui, &p);
    if let Some(layout) = docked {
        let content = div()
            .id(panel_id)
            .flex()
            .flex_shrink_0()
            .when(!horizontal_rail, |d| d.w_full().flex_col())
            .when(
                horizontal_rail
                    || kind == PanelKind::Layers
                    || fixed_brush
                    || (!narrow_rail && kind == PanelKind::Navigator),
                |d| d.h_full(),
            )
            .when(kind == PanelKind::Layers, |d| {
                d.w_full().min_h_0().min_w_0()
            })
            .when(horizontal_rail, |d| d.items_center())
            .p(px(layout.padding))
            .text_sm()
            .child(content);
        return ui.view.protect_panel_touch(kind, content);
    }
    let panel_id = SharedString::from(panel_id);
    let panel = div()
        .id(panel_id.clone())
        .size_full()
        .p_2()
        .text_sm()
        .child(content);
    let panel = if fixed_brush || matches!(kind, PanelKind::Layers | PanelKind::Navigator) {
        panel.into_any_element()
    } else {
        let scroll = ui.view.pen_scroll_target(panel_id);
        scroll.vertical(panel.overflow_y_scroll().track_scroll(scroll.handle()))
    };
    ui.view.protect_panel_touch(kind, panel)
}

pub(crate) fn animation(
    view: &mut EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> AnyElement {
    let p = view.projection.clone();
    let viewport = window.viewport_size();
    timeline::animation(
        &mut PanelUi {
            view,
            window,
            cx,
            revision: p.revision,
            preview_fields: false,
            panel_width: f32::from(viewport.width),
            panel_height: f32::from(viewport.height),
            horizontal_rail: false,
            narrow_rail: false,
        },
        &p,
    )
    .into_any_element()
}

const PANEL_RAIL_CONTROL: f32 = 32.;
const NAVIGATOR_LABEL_WIDTH: f32 = 200.;

fn is_panel_rail(ui: &PanelUi) -> bool {
    ui.horizontal_rail || ui.narrow_rail
}

fn panel_rail(ui: &PanelUi) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(3.))
        .flex_shrink_0()
        .when(!ui.horizontal_rail, |d| d.w_full().flex_col())
}

fn panel_icon_button(button: Button, label: &'static str, glyph: IconName) -> Button {
    button
        .w(px(PANEL_RAIL_CONTROL))
        .h(px(PANEL_RAIL_CONTROL))
        .p_0()
        .accessibility_label(label)
        .tooltip(label)
        .child(icon(glyph).size_4())
}

fn colors(ui: &mut PanelUi, p: &UiProjection, quick: bool) -> Div {
    colors::colors(ui, p, quick)
}

fn history(ui: &PanelUi, p: &UiProjection) -> Div {
    let rail = is_panel_rail(ui);
    let mut controls = if rail { panel_rail(ui) } else { row() };
    for (id, label, command, glyph) in [
        (
            "history-undo",
            "실행 취소",
            HistoryCommand::Undo,
            IconName::Undo2,
        ),
        (
            "history-redo",
            "다시 실행",
            HistoryCommand::Redo,
            IconName::Redo2,
        ),
    ] {
        let button =
            if command == HistoryCommand::Undo && p.edit.has_preview() {
                let item = crate::commands::Command::Undo.resolve(ui.view);
                compact_ghost_button(id)
                    .disabled(!item.enabled)
                    .tooltip(format!("{} (Z)", item.label))
                    .on_click(ui.cx.listener(|v, _, w, cx| {
                        v.run_command(crate::commands::Command::Undo, w, cx)
                    }))
            } else {
                ui.command_button(id, EditorCommand::History(command), !busy(p))
            };
        controls = controls.child(if rail {
            panel_icon_button(button, label, glyph)
        } else {
            crate::controls::labeled(button, glyph, label)
                .when(ui.view.compact_workspace, |b| b.min_h(px(36.)))
        });
    }
    if rail {
        return controls;
    }
    let h = &p.history;
    let mut panel = column().gap(px(5.)).child(controls.justify_center()).child(
        div()
            .flex_shrink_0()
            .w_full()
            .h(px(1.))
            .bg(rgb(theme::ACTION_SEPARATOR)),
    );
    let touch_target = |b: Button| b.when(ui.view.compact_workspace, |b| b.min_h(px(36.)));
    let name = |op, origin| match (op, origin) {
        (HistoryOperationLabel::Stroke, HistoryOrigin::Assistant) => "AI · 스트로크",
        (HistoryOperationLabel::Structural, HistoryOrigin::Assistant) => "AI · 구조 변경",
        (op, _) => match op {
            HistoryOperationLabel::Initial => "보관 시작점",
            HistoryOperationLabel::Stroke => "스트로크",
            HistoryOperationLabel::Structural => "구조 변경",
        },
    };
    for branch in &h.redo_branches {
        panel = panel.child(touch_target(ui.button(
            format!(
                "{} · 분기 {}",
                name(branch.operation, branch.origin),
                branch.node.0
            ),
            EditorCommand::History(HistoryCommand::RedoTo(branch.node)),
            false,
            !busy(p),
        )));
    }
    if h.redo_page_after.is_some() {
        panel = panel.child(touch_target(ui.button(
            "처음 분기",
            EditorCommand::History(HistoryCommand::ShowRedoBranches { after: None }),
            false,
            true,
        )));
    }
    if h.has_more_redo_branches {
        panel = panel.child(touch_target(ui.button(
            "다음 분기",
            EditorCommand::History(HistoryCommand::ShowRedoBranches {
                after: h.redo_branches.last().map(|b| b.node),
            }),
            false,
            true,
        )));
    }
    for (index, entry) in h.entries.iter().enumerate() {
        let glyph = match entry.operation {
            HistoryOperationLabel::Initial => IconName::Clock,
            HistoryOperationLabel::Stroke => IconName::PenTool,
            HistoryOperationLabel::Structural => IconName::Layers,
        };
        let line = row()
            .w_full()
            .px_1()
            .py_1()
            .gap(px(6.))
            .child(icon(glyph))
            .child(name(entry.operation, entry.origin))
            .when(index == h.current, |d| {
                d.bg(rgb(theme::ACTIVE_PANEL)).child(ui.heading("현재"))
            });
        panel = panel.child(line);
    }
    panel.when(h.has_older_entries, |d| {
        d.child(ui.heading("이전 작업 생략"))
    })
}

fn checkerboard() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |b, (), w, _| {
            w.paint_quad(fill(b, rgb(0xe5e5e5)));
            let cell = 6.;
            let rows = (f32::from(b.size.height) / cell).ceil() as i32;
            let columns = (f32::from(b.size.width) / cell).ceil() as i32;
            for row in 0..rows {
                for col in ((row % 2)..columns).step_by(2) {
                    let rect = Bounds::new(
                        b.origin + point(px(col as f32 * cell), px(row as f32 * cell)),
                        size(px(cell), px(cell)),
                    );
                    w.paint_quad(fill(rect.intersect(&b), rgb(0xbbbbbb)));
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

fn center_at(point: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<ViewportCommand> {
    if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
        return None;
    }
    let p = point - bounds.origin;
    let unit = |v: Pixels, extent: Pixels| {
        ((f32::from(v) / f32::from(extent)).clamp(0., 1.) * 10_000.).round() as i32
    };
    Some(ViewportCommand::CenterPageAt {
        page_x_10k: unit(p.x, bounds.size.width),
        page_y_10k: unit(p.y, bounds.size.height),
    })
}

fn navigator_controls(ui: &PanelUi, p: &UiProjection) -> Div {
    let rail = is_panel_rail(ui);
    let controls = if rail { panel_rail(ui) } else { row() };
    let touch_target = |b: Button| {
        b.when(ui.view.compact_workspace, |b| {
            b.min_h(px(36.)).min_w(px(36.))
        })
    };
    let viewport_button =
        |id, command| ui.command_button(id, EditorCommand::Viewport(command), true);
    let icon = |id, label, command, glyph| {
        touch_target(panel_icon_button(
            viewport_button(id, command),
            label,
            glyph,
        ))
    };
    let actual_button = viewport_button("navigator-actual-pixels", ViewportCommand::ActualPixels);
    let actual = touch_target(if rail {
        panel_icon_button(actual_button, "실제 픽셀 (1:1)", IconName::Focus)
    } else {
        crate::controls::labeled(actual_button, IconName::Focus, "1:1").tooltip("실제 픽셀 (1:1)")
    });
    let fit = icon(
        "navigator-fit",
        "맞춤",
        ViewportCommand::FitDocument,
        IconName::Maximize,
    );
    let zoom_out = icon(
        "navigator-zoom-out",
        "축소",
        ViewportCommand::ZoomSteps(-1),
        IconName::Minus,
    );
    let zoom_in = icon(
        "navigator-zoom-in",
        "확대",
        ViewportCommand::ZoomSteps(1),
        IconName::Plus,
    );
    let zoom = if rail {
        panel_rail(ui)
    } else {
        row().flex_nowrap()
    }
    .gap(px(2.))
    .child(zoom_out)
    .when(!rail || ui.horizontal_rail, |d| {
        d.child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .child(format!("{}%", p.viewport.zoom_ppm / 10_000)),
        )
    })
    .child(zoom_in);
    let mirror = icon(
        "navigator-mirror",
        "좌우 반전",
        ViewportCommand::ToggleMirrorHorizontal,
        IconName::FlipHorizontal2,
    )
    .selected(p.viewport.mirrored_horizontal)
    .toggled(p.viewport.mirrored_horizontal);
    controls
        .when(!rail, |d| d.w_full().justify_center())
        .flex_shrink_0()
        .child(actual)
        .child(fit)
        .child(zoom)
        .child(mirror)
}

fn panel_image((w, h, mut pixels): (u32, u32, Vec<u8>)) -> Option<Arc<RenderImage>> {
    let transfer = nyatidraw_tiles::color::layer_color_transfer_tables();
    for bytes in pixels.as_chunks_mut::<4>().0 {
        let [red, green, blue, alpha] = *bytes;
        let offset = usize::from(alpha) * 256;
        let channel =
            |value: u8| u8::try_from(transfer[offset + usize::from(value)]).unwrap_or_default();
        *bytes = [channel(blue), channel(green), channel(red), alpha];
    }
    let data = ::image::RgbaImage::from_raw(w, h, pixels)?;
    Some(Arc::new(RenderImage::new([::image::Frame::new(data)])))
}

fn navigator_image(ui: &mut PanelUi) -> Option<Img> {
    let (epoch, revision) = ui.view.host.navigator_revision()?;
    let sample = nyatidraw_api::PanelSample::Navigator {
        longest_edge: nyatidraw_editor_ui::preview::NAVIGATOR_MAX_EDGE,
    };
    let image = sampled_image(ui, sample, PanelKey::Navigator(epoch, revision))?;
    Some(img(image).size_full().object_fit(ObjectFit::Fill))
}

fn layer_image(
    ui: &mut PanelUi,
    layer: LayerId,
    frame: Option<&nyatidraw_editor_ui::preview::LayerThumbnailFrame>,
) -> Option<Img> {
    let image = if let Some(frame) = frame {
        let sample = nyatidraw_api::PanelSample::Layer {
            layer,
            crop: frame.crop,
            size: [frame.width, frame.height],
        };
        let key = PanelKey::Layer(ui.view.host.project_epoch(), frame.source, sample);
        sampled_image(ui, sample, key)?
    } else {
        ui.view.panels.sampled.get(&Some(layer))?.image.clone()?
    };
    Some(img(image).object_fit(ObjectFit::Contain))
}

fn sampled_image(
    ui: &mut PanelUi,
    sample: nyatidraw_api::PanelSample,
    key: PanelKey,
) -> Option<Arc<RenderImage>> {
    let id = sample.layer();
    let slot = ui.view.panels.sampled.entry(id).or_default();
    slot.latest = Some(key);
    if !slot.pending
        && slot.requested != Some(key)
        && let Some(task) = ui.view.host.panel_preview(sample, ui.cx)
    {
        slot.pending = true;
        slot.requested = Some(key);
        ui.cx
            .spawn(async move |view, cx| {
                let image = task.await.ok().and_then(panel_image);
                let _ = view.update(cx, |editor, cx| {
                    let Some(slot) = editor.panels.sampled.get_mut(&id) else {
                        return;
                    };
                    if slot.requested != Some(key) {
                        return;
                    }
                    slot.pending = false;
                    if slot.latest != Some(key) {
                        slot.requested = None;
                    } else if let Some(image) = image
                        && let Some(old) = slot.image.replace(image)
                    {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                });
            })
            .detach();
    }
    slot.image.clone()
}

fn navigator(ui: &mut PanelUi, p: &UiProjection) -> Div {
    let reference_tabs = reference::tabs(ui);
    if is_panel_rail(ui) {
        let controls = if ui.view.panels.reference.show {
            reference::panel(ui, p)
        } else {
            navigator_controls(ui, p)
        };
        return panel_rail(ui).child(reference_tabs).child(controls);
    }
    if ui.view.panels.reference.show {
        return column()
            .size_full()
            .min_h_0()
            .gap_1()
            .child(reference_tabs)
            .child(reference::panel(ui, p));
    }
    let preview = navigator_image(ui).map(|image| {
        let ratio = p.canvas.width_px.max(1) as f32 / p.canvas.height_px.max(1) as f32;
        let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let capture = bounds.clone();
        let press = bounds.clone();
        let motion = bounds.clone();
        let quad = ui.view.host.navigator_quad();
        let center = EditorCommand::Viewport(ViewportCommand::CenterPageAt {
            page_x_10k: 5000,
            page_y_10k: 5000,
        });
        let frame = div()
            .id("navigator-image")
            .relative()
            .overflow_hidden()
            .child(checkerboard())
            .child(image)
            .child(
                canvas(
                    move |r, _, _| capture.set(r),
                    move |area, _, window, _| {
                        let Some(points) = quad else {
                            return;
                        };
                        let mut outline = PathBuilder::stroke(px(1.4));
                        for (n, [x, y]) in points.into_iter().enumerate() {
                            let point = area.origin
                                + gpui_kit::point(
                                    area.size.width * (x as f32 / 10_000.),
                                    area.size.height * (y as f32 / 10_000.),
                                );
                            if n == 0 {
                                outline.move_to(point)
                            } else {
                                outline.line_to(point)
                            }
                        }
                        outline.close();
                        if let Ok(path) = outline.build() {
                            window.paint_path(path, rgb(0xc94546));
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border_1()
                    .border_color(rgb(0x242424)),
            )
            .when(ui.view.host.supports_command(&center), |frame| {
                frame
                    .cursor_crosshair()
                    .on_mouse_down(
                        MouseButton::Left,
                        ui.cx.listener(move |v, e: &MouseDownEvent, window, cx| {
                            v.panels.navigating = true;
                            window.focus(&v.focus, cx);
                            if let Some(cmd) = center_at(e.position, press.get()) {
                                v.send(EditorCommand::Viewport(cmd), cx);
                            }
                        }),
                    )
                    .on_mouse_move(ui.cx.listener(move |v, e: &MouseMoveEvent, window, cx| {
                        if !v.panels.navigating || e.pressed_button != Some(MouseButton::Left) {
                            return;
                        }
                        let Some(cmd) = center_at(e.position, motion.get()) else {
                            return;
                        };
                        if v.panels.pending_center.replace(cmd).is_none() {
                            let view = cx.weak_entity();
                            window.on_next_frame(move |_, cx| {
                                let _ = view.update(cx, |v, cx| {
                                    if let Some(cmd) = v.panels.pending_center.take() {
                                        v.send(EditorCommand::Viewport(cmd), cx);
                                    }
                                });
                            });
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        ui.cx.listener(move |v, e: &MouseUpEvent, _, cx| {
                            if std::mem::take(&mut v.panels.navigating) {
                                v.panels.pending_center = None;
                                if let Some(cmd) = center_at(e.position, bounds.get()) {
                                    v.send(EditorCommand::Viewport(cmd), cx);
                                }
                            }
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        ui.cx.listener(|v, _, _, _| {
                            v.panels.navigating = false;
                            v.panels.pending_center = None;
                        }),
                    )
            });
        let pen_scroll = ui.view.host.pen_scroll().clone();
        container_query(move |available, _, _| {
            let width = available.width.min(available.height * ratio);
            let height = width / ratio;
            div()
                .w(available.width)
                .h(available.height)
                .flex()
                .items_center()
                .justify_center()
                .when(width > px(0.) && height > px(0.), |slot| {
                    slot.child(crate::touch_regions::pen_control(
                        frame.w(width).h(height).flex_shrink_0(),
                        &pen_scroll,
                    ))
                })
        })
        .flex_1()
        .min_h_0()
    });
    column()
        .size_full()
        .min_h_0()
        .gap_1()
        .child(reference_tabs)
        .children(preview)
        .child(navigator_controls(ui, p))
}
