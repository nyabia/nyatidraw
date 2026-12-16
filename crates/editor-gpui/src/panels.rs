use std::{collections::BTreeMap, ops::RangeInclusive, sync::Arc};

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

mod artwork;
mod layers;
mod reference;
mod timeline;

fn icon(name: IconName) -> Svg {
    editor_icon(name).unwrap_or_else(svg).size(px(14.))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Thumbnail {
    Brush,
    Layer(LayerId),
    Mask(MaskId),
    Frame(FrameId),
}

struct SliderControl {
    binding: EditorCommand,
    range: RangeInclusive<i32>,
    authority: i32,
    state: Entity<SliderState>,
    _subscription: Subscription,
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
        value: ColorAdjustment,
        commit: bool,
    },
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewSession {
    Transform(u64, Option<LayerId>),
    Correction(u64, LayerId),
}

pub(crate) fn cancel_pending_preview(view: &mut EditorView) {
    view.panels.pending_preview = None;
    view.panels.pending_correction = None;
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
    if view.panels.preview_session != session {
        view.panels.preview_session = session;
        view.panels.pending_preview = None;
        view.panels.pending_correction = None;
        view.panels.failed_preview = false;
        view.panels.fields.retain(|_, field| !field.preview);
    }
    let Some(pending) = view.panels.pending_preview else {
        return;
    };
    if p.edit.error.is_some() {
        cancel_pending_preview(view);
        return;
    }
    let acknowledged = match pending {
        PendingPreview::Transform { value, .. } => p
            .edit
            .transform
            .as_ref()
            .is_some_and(|t| t.transform == value && t.can_commit),
        PendingPreview::Correction { value, .. } => p
            .edit
            .color_adjustment
            .as_ref()
            .is_some_and(|a| a.adjustment == value && a.can_commit),
    };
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
            (commit && t.can_commit && t.transform == value).then_some(EditorCommand::Edit(
                EditCommand::FreeTransform(TransformCommand::Commit {
                    generation: t.generation,
                }),
            ))
        }
        PendingPreview::Correction {
            epoch: expected,
            target,
            value,
            commit,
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
            (commit && a.can_commit && a.adjustment == value).then_some(EditorCommand::Edit(
                EditCommand::ColorAdjustment(ColorAdjustmentCommand::Commit {
                    generation: a.generation,
                }),
            ))
        }
    };
    if acknowledged && !view.panels.has_unapplied_preview() {
        view.panels.pending_preview = None;
        if let Some(command) = command {
            view.send_at(p.revision, command, cx);
        }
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
            PendingPreview::Transform { commit, .. }
            | PendingPreview::Correction { commit, .. } => *commit = true,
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
    let command = if let Some(t) = &p.edit.transform {
        t.can_commit
            .then_some(EditorCommand::Edit(EditCommand::FreeTransform(
                TransformCommand::Commit {
                    generation: t.generation,
                },
            )))
    } else if let Some(a) = &p.edit.color_adjustment {
        a.can_commit
            .then_some(EditorCommand::Edit(EditCommand::ColorAdjustment(
                ColorAdjustmentCommand::Commit {
                    generation: a.generation,
                },
            )))
    } else {
        None
    };
    if let Some(command) = command {
        view.send_at(p.revision, command, cx);
    }
}

#[derive(Default)]
pub(crate) struct PanelState {
    reference: reference::Reference,
    navigating: bool,
    pending_center: Option<ViewportCommand>,
    sliders: BTreeMap<&'static str, SliderControl>,
    fields: BTreeMap<&'static str, TextControl>,
    palette: Option<nyatidraw_editor_ui::palette::Palette>,
    group: Option<GroupId>,
    last_active_layer: Option<LayerId>,
    layer_interaction: layers::LayerInteraction,
    collapsed_groups: std::collections::BTreeSet<GroupId>,
    layer_drop: Option<(LayerTreeNodeId, layers::DropPosition)>,
    managed_preset: Option<BrushPresetName>,
    selected_brush_preset: Option<BrushPresetName>,
    pending_correction: Option<(LayerId, ColorAdjustment)>,
    pending_preview: Option<PendingPreview>,
    preview_session: Option<PreviewSession>,
    failed_preview: bool,
    preset_management: bool,
    brush_options_open: bool,
    confirm_preset: Option<(BrushPresetName, bool)>,
    selection_radius: Option<u8>,
    pub(super) input_error: Option<String>,
    pub(super) dock_height: Option<Pixels>,
    pub(super) expanded_dock: Option<PanelKind>,
    thumbnails: BTreeMap<Thumbnail, (Arc<str>, Arc<RenderImage>)>,
    frames_collapsed: bool,
    timeline_play_requested: bool,
    timeline_close_receipt: Option<(u128, bool)>,
    frames_page: usize,
    tracks_scroll: UniformListScrollHandle,
    tracks_pen_scroll: Option<PenScrollTarget>,
    last_track: Option<TrackId>,
    frames_focus: Option<FocusHandle>,
    last_frame: Option<FrameId>,
    requested: Option<(u64, u64, Vec<FrameId>)>,
    brush_sample: Option<(BrushSampleKey, Result<Arc<str>, String>)>,
    preset_samples: Vec<(BrushSampleKey, Option<Arc<RenderImage>>)>,
}

type BrushSampleKey = (BrushPresetValues, [u8; 4], nyatidraw_input::PressurePreset);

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
    pub(crate) fn has_unapplied_preview(&self) -> bool {
        self.fields
            .values()
            .any(|field| field.preview && field.dirty)
    }
    pub(crate) fn preview_not_ready(&self) -> bool {
        self.has_unapplied_preview() || self.pending_preview.is_some() || self.failed_preview
    }

    pub(crate) fn reset_document(&mut self, window: &mut Window, cx: &mut App) {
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
            palette: self.palette.take(),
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
        if matches!(scale, NumberScale::Strength) {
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

    fn thumbnail(&mut self, key: Thumbnail, uri: &Arc<str>) -> Option<Img> {
        use base64::Engine as _;
        let cache = &mut self.view.panels.thumbnails;
        if !cache
            .get(&key)
            .is_some_and(|(cached, _)| Arc::ptr_eq(cached, uri) || cached == uri)
        {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(uri.strip_prefix("data:image/png;base64,")?)
                .ok()?;
            // These bounded panel previews are ready to paint on the frame that swaps them.
            let pixels = Image::from_bytes(ImageFormat::Png, bytes)
                .to_image_data(self.cx.svg_renderer())
                .ok()?;
            if let Some((_, old)) = cache.insert(key, (uri.clone(), pixels)) {
                self.cx.drop_image(old, Some(self.window));
            }
        }
        self.cached_thumbnail(key)
    }

    fn keep_thumbnails(&mut self, keep: impl Fn(Thumbnail) -> bool) {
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
        self.command_button(label.clone(), command, enabled)
            .label(label)
            .selected(selected)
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
        column()
            .gap_0()
            .child(
                row()
                    .flex_nowrap()
                    .justify_between()
                    .child(label)
                    .child(display),
            )
            .child(self.view.pen_native(slider))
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
            let on_commit = commit.clone();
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
                                    PendingPreview::Transform { commit, .. }
                                    | PendingPreview::Correction { commit, .. } => *commit = false,
                                }
                            }
                            cx.notify();
                        }
                    }
                    let enter = matches!(event, InputEvent::PressEnter { .. });
                    if enter || (commit_on_blur && field.dirty && matches!(event, InputEvent::Blur))
                    {
                        let text = input.read(cx).value();
                        let error = on_commit(view, text.as_str(), cx).err().map(str::to_owned);
                        let ok = error.is_none() && view.notice.is_none();
                        if ok && let Some(field) = view.panels.fields.get_mut(label) {
                            field.authority.clear();
                            field.dirty = false;
                        }
                        if enter && ok {
                            window.focus(&view.focus, cx);
                        }
                        view.panels.input_error = error;
                        cx.notify();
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
    let preview_fields = kind == PanelKind::ToolProperties
        && (p.edit.transform.is_some() || p.edit.color_adjustment.is_some());
    if p.edit.transform.is_none() && p.edit.color_adjustment.is_none() {
        view.panels.fields.retain(|_, field| !field.preview);
    }
    if p.edit.color_adjustment.is_none() {
        view.panels.pending_correction = None;
    }
    let mut ui = PanelUi {
        view,
        window,
        cx,
        revision: p.revision,
        preview_fields,
        panel_width: docked.map_or(f32::from(viewport.width) - 16., |layout| layout.width),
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
        PanelKind::Canvas | PanelKind::CanvasActions | PanelKind::Viewport => {
            unreachable!("rendered by workspace")
        }
    };
    if kind == PanelKind::QuickColors {
        return content.into_any_element();
    }
    let panel_id = match kind {
        PanelKind::ToolProperties if p.edit.color_adjustment.is_some() => {
            "panel-ToolProperties-color-adjustment".to_owned()
        }
        PanelKind::ToolProperties if p.edit.transform.is_some() => {
            "panel-ToolProperties-transform".to_owned()
        }
        PanelKind::ToolProperties => format!("panel-ToolProperties-{:?}", p.drawing_tool),
        _ => format!("panel-{kind:?}"),
    };
    if let Some(layout) = docked {
        let content = div()
            .id(panel_id)
            .flex()
            .flex_shrink_0()
            .when(!horizontal_rail, |d| d.w_full().flex_col())
            .when(
                horizontal_rail
                    || kind == PanelKind::Layers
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
    let panel = if matches!(kind, PanelKind::Layers | PanelKind::Navigator) {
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
const NAVIGATOR_LABEL_WIDTH: f32 = 160.;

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
    const TOUCH: f32 = 44.;
    const SWATCH: f32 = 40.;
    const BUTTON_GAP: f32 = 2.;
    const SLOT_WIDTH: f32 = SWATCH + BUTTON_GAP + TOUCH;
    const GRID_GAP: f32 = 4.;
    const PICKER_GAP: f32 = 6.;
    const PREVIEW_HEIGHT: f32 = 30.;
    const VALUE_STRIP_WIDTH: f32 = 24.;

    fn contains(node: &DockNode, kind: PanelKind) -> bool {
        match node {
            DockNode::Panel(panel) => *panel == kind,
            DockNode::Tabs { panels, .. } => panels.contains(&kind),
            DockNode::Split { first, second, .. } => {
                contains(first, kind) || contains(second, kind)
            }
        }
    }

    fn palette_on_left(mut node: &DockNode) -> bool {
        while let DockNode::Split {
            axis,
            first,
            second,
            ..
        } = node
        {
            let color_first = contains(first, PanelKind::Color);
            let (color_side, other_side) = if color_first {
                (first, second)
            } else {
                (second, first)
            };
            if contains(other_side, PanelKind::Canvas) {
                return *axis != DockAxis::Horizontal || !color_first;
            }
            node = color_side;
        }
        true
    }

    let color_chip = |color: [u8; 4], selected: bool| {
        div()
            .relative()
            .size_full()
            .rounded_sm()
            .overflow_hidden()
            .when(color[3] != 255, |d| d.child(checkerboard()))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_sm()
                    .border_1()
                    .border_color(if selected {
                        white()
                    } else {
                        rgb(0x555555).into()
                    })
                    .bg(rgba(u32::from_be_bytes(color))),
            )
    };
    let can_pick = ui
        .view
        .host
        .supports_command(&EditorCommand::Tool(ToolCommand::SetColor(p.brush_color)));
    let palette = ui.view.panels.palette.get_or_insert_with(|| {
        nyatidraw_editor_ui::palette::Palette::new(ui.view.host.palette_pins())
    });
    palette.observe(&p.recent_colors);
    let slots = palette.slots;
    let rail = !quick && is_panel_rail(ui);
    let full = !quick && !rail;
    let count = slots.iter().flatten().count();
    let mut recent = if rail {
        panel_rail(ui)
    } else if quick {
        row()
            .gap(px(3.))
            .flex_shrink_0()
            .flex_nowrap()
            .h(px(22.))
            .w(px(237.))
            .max_w_full()
    } else {
        div().flex().items_start().gap(px(GRID_GAP))
    };
    let mut focused_slot = None;
    let mut visible_index = 0;
    for (index, slot_color) in slots.into_iter().enumerate() {
        if !quick && slot_color.is_none() {
            continue;
        }
        let slot = div()
            .id(("palette-slot", index))
            .when(quick, |d| {
                d.group("palette-slot").flex_1().min_w_0().h_full()
            })
            .when(rail, |d| d.size(px(PANEL_RAIL_CONTROL)).flex_shrink_0())
            .when(full, |d| {
                d.flex()
                    .gap(px(BUTTON_GAP))
                    .w(px(SLOT_WIDTH))
                    .h(px(TOUCH))
                    .flex_shrink_0()
            })
            .when(!full, |d| {
                d.relative()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(0x444444))
                    .bg(rgb(0x505050))
            });
        let Some(entry) = slot_color else {
            recent = recent.child(slot);
            continue;
        };
        let color = entry.color;
        let label = format!("#{:08X}", u32::from_be_bytes(color));
        let focus = full.then(|| {
            ui.window
                .use_keyed_state(("palette-control-focus", index), ui.cx, |_, cx| {
                    [cx.focus_handle(), cx.focus_handle()]
                })
        });
        let focus = focus.as_ref().map(|focus| focus.read(ui.cx));
        if focus.is_some_and(|handles| handles.iter().any(|h| h.is_focused(ui.window))) {
            focused_slot = Some(visible_index);
        }
        visible_index += 1;
        let swatch = compact_ghost_button(("recent-color", index))
            .tooltip(label.clone())
            .accessibility_label(label)
            .disabled(!can_pick)
            .p_0()
            .when_some(focus, |b, [swatch, _]| b.track_focus(swatch))
            .when(full, |b| {
                b.w(px(SWATCH))
                    .h(px(TOUCH))
                    .flex_shrink_0()
                    .child(color_chip(color, color == p.brush_color))
            })
            .when(!full, |b| {
                b.size_full().child(
                    div()
                        .size_full()
                        .rounded_sm()
                        .when(color == p.brush_color, |d| {
                            d.border_1().border_color(white())
                        })
                        .bg(rgba(u32::from_be_bytes(color))),
                )
            })
            .on_click(ui.cx.listener(move |view, _, window, cx| {
                window.focus(&view.focus, cx);
                view.send(EditorCommand::Tool(ToolCommand::SetColor(color)), cx)
            }));
        let pinned = entry.pinned;
        if rail {
            recent = recent.child(slot.child(swatch).when(pinned, |d| {
                d.child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .rounded_sm()
                        .bg(rgb(0x343434))
                        .child(icon(IconName::Pin).size(px(10.))),
                )
            }));
            continue;
        }
        let pin_label = if pinned {
            "색상 고정 해제"
        } else {
            "색상 고정"
        };
        let pin = compact_button("pin-color")
            .p_0()
            .tooltip(pin_label)
            .when_some(focus, |b, [_, pin]| b.track_focus(pin))
            .when(full, |b| {
                b.w(px(TOUCH))
                    .h(px(TOUCH))
                    .flex_shrink_0()
                    .selected(pinned)
                    .toggled(pinned)
                    .when(pinned, |button| {
                        button
                            .bg(rgb(theme::ACTIVE_PANEL))
                            .border_color(rgb(theme::ACTIVE_TAB_LINE))
                    })
                    .accessibility_label(format!("{pin_label} #{:08X}", u32::from_be_bytes(color)))
                    .child(icon(IconName::Pin).size(px(20.)))
            })
            .when(quick, |b| {
                b.size_full()
                    .accessibility_label(pin_label)
                    .child(icon(IconName::Pin).size(px(10.)))
            })
            .on_click(ui.cx.listener(move |v, _, window, cx| {
                cx.stop_propagation();
                let Some(mut next) = v.panels.palette.clone() else {
                    return;
                };
                let Some(pins) = next.toggle_pin(index, color) else {
                    return;
                };
                match v.host.save_palette_pins(pins) {
                    Ok(()) => v.panels.palette = Some(next),
                    Err(message) => v.notice = Some(message),
                }
                window.focus(&v.focus, cx);
                cx.notify();
            }));
        let slot = slot.child(swatch);
        recent = if quick {
            recent.child(
                slot.child(
                    div()
                        .absolute()
                        .occlude()
                        .right_0()
                        .top_0()
                        .size(px(12.))
                        .when(!pinned, |d| {
                            d.opacity(0.).group_hover("palette-slot", |s| s.opacity(1.))
                        })
                        .child(pin),
                ),
            )
        } else {
            recent.child(slot.child(pin))
        };
    }
    if quick {
        let chip = |color: [u8; 4]| {
            div()
                .absolute()
                .size(px(23.))
                .rounded_sm()
                .border_1()
                .border_color(rgb(0x343434))
                .bg(rgba(u32::from_be_bytes(color)))
        };
        let cmd = EditorCommand::Tool(ToolCommand::SwapColors);
        let based_on = p.revision;
        let swap = compact_ghost_button("swap-colors")
            .w(px(39.))
            .h(px(30.))
            .p_0()
            .accessibility_label("전경/배경 색상 교환")
            .tooltip("전경/배경 색상 교환 (X)")
            .disabled(!ui.view.host.supports_command(&cmd))
            .child(
                div()
                    .relative()
                    .w(px(35.))
                    .h(px(29.))
                    .child(chip(p.background_color).right_0().bottom_0())
                    .child(chip(p.brush_color).left_0().top_0())
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .text_size(px(10.))
                            .line_height(px(11.))
                            .bg(rgb(0x454545))
                            .text_color(white())
                            .child("X"),
                    ),
            )
            .on_click(ui.cx.listener(move |v, _, window, cx| {
                window.focus(&v.focus, cx);
                v.send_at(based_on, cmd.clone(), cx);
            }));
        row().flex_nowrap().child(swap).child(recent)
    } else if rail {
        let color = p.brush_color;
        let label = format!(
            "전경색 #{:08X} · 전경/배경 색상 교환 (X)",
            u32::from_be_bytes(color)
        );
        let swap = ui
            .command_button(
                "color-rail-foreground",
                EditorCommand::Tool(ToolCommand::SwapColors),
                true,
            )
            .accessibility_label(label.clone())
            .tooltip(label)
            .w(px(PANEL_RAIL_CONTROL))
            .h(px(PANEL_RAIL_CONTROL))
            .p_0()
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
                            .border_2()
                            .border_color(rgb(theme::FOREGROUND))
                            .bg(rgba(u32::from_be_bytes(color))),
                    ),
            );
        panel_rail(ui).child(swap).child(recent)
    } else {
        let (width, height) = if ui.view.compact_workspace {
            ui.view
                .wheel
                .panel_size()
                .map_or((ui.panel_width, ui.panel_height - 88.), |size| {
                    (size.width - 16., size.height - 16.)
                })
        } else {
            (ui.panel_width, ui.panel_height)
        };
        let show_wheel = can_pick && width >= 72.;
        let edge = |width: f32, height: f32| {
            (width - VALUE_STRIP_WIDTH)
                .min(height - PREVIEW_HEIGHT - PICKER_GAP)
                .clamp(48., 210.)
                .floor()
        };
        let side_edge = edge(width - SLOT_WIDTH - PICKER_GAP, height);
        let bottom_edge = edge(
            width,
            height - if count > 0 { TOUCH + PICKER_GAP } else { 0. },
        );
        let side = show_wheel
            && count > 0
            && height >= 2. * TOUCH + GRID_GAP
            && side_edge >= 72.
            && (side_edge >= 112. || side_edge >= bottom_edge);
        let edge = if side { side_edge } else { bottom_edge };
        let (wheel, live_color, picker_width) = if show_wheel {
            let (wheel, live_color) = ui.view.color_wheel(p.brush_color, edge, ui.cx);
            (Some(wheel), live_color, edge + VALUE_STRIP_WIDTH)
        } else {
            (None, p.brush_color, width.min(210.))
        };
        let picker = column()
            .w(px(picker_width))
            .flex_shrink_0()
            .gap(px(PICKER_GAP))
            .child(
                div()
                    .id("current-color")
                    .role(Role::Group)
                    .aria_label(format!("현재 색상 #{:08X}", u32::from_be_bytes(live_color)))
                    .h(px(PREVIEW_HEIGHT))
                    .w_full()
                    .child(color_chip(live_color, false)),
            )
            .children(wheel);
        if count == 0 {
            return column().w_full().items_center().child(picker);
        }

        let recents = recent
            .id("recent-colors")
            .role(Role::Group)
            .aria_label("최근 색상")
            .flex_shrink_0();
        let slots_in_width = |width: f32| ((width + GRID_GAP) / (SLOT_WIDTH + GRID_GAP)) as usize;
        let rows_in_height = |height: f32| ((height + GRID_GAP) / (TOUCH + GRID_GAP)) as usize;
        let scroll = |ui: &mut PanelUi, key: &'static str| {
            let scroll = ui.view.pen_scroll_target(key);
            let previous = ui.window.use_keyed_state(
                ("recent-colors-focused-slot", usize::from(side)),
                ui.cx,
                |_, _| std::cell::Cell::new(None),
            );
            if previous.read(ui.cx).replace(focused_slot) != focused_slot
                && let Some(index) = focused_slot
            {
                scroll.handle().scroll_to_item(index);
            }
            scroll
        };
        if side {
            let rows = rows_in_height(height);
            let columns = count
                .div_ceil(rows)
                .min(slots_in_width(width - picker_width - PICKER_GAP));
            let recents = recents
                .w(px(columns as f32 * (SLOT_WIDTH + GRID_GAP) - GRID_GAP))
                .flex_wrap();
            let recents = if count > columns * rows {
                let scroll = scroll(ui, "recent-colors-vertical");
                scroll.vertical(
                    recents
                        .h(px(rows as f32 * (TOUCH + GRID_GAP) - GRID_GAP))
                        .overflow_y_scroll()
                        .track_scroll(scroll.handle()),
                )
            } else {
                recents.into_any_element()
            };
            let layout = div()
                .flex()
                .w_full()
                .items_start()
                .justify_center()
                .gap(px(PICKER_GAP));
            if ui.view.compact_workspace || palette_on_left(p.dock.root()) {
                layout.child(recents).child(picker)
            } else {
                layout.child(picker).child(recents)
            }
        } else {
            let height = height
                - PREVIEW_HEIGHT
                - PICKER_GAP
                - if show_wheel { edge + PICKER_GAP } else { 0. };
            let recents = recents.w_full();
            let recents = if count <= slots_in_width(width) * rows_in_height(height) {
                recents.flex_wrap().justify_center().into_any_element()
            } else {
                let scroll = scroll(ui, "recent-colors-horizontal");
                crate::touch_regions::pen_scroll(
                    recents
                        .h(px(TOUCH))
                        .flex_nowrap()
                        .overflow_x_scroll()
                        .track_scroll(scroll.handle()),
                    &scroll,
                    crate::PenScrollAxis::Horizontal,
                )
            };
            column()
                .w_full()
                .items_center()
                .gap(px(PICKER_GAP))
                .child(picker)
                .child(recents)
        }
    }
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
        let button = ui.command_button(id, EditorCommand::History(command), !busy(p));
        controls = controls.child(if rail {
            panel_icon_button(button, label, glyph)
        } else {
            button
                .label(label)
                .when(ui.view.compact_workspace, |b| b.min_h(px(36.)))
        });
    }
    if rail {
        return controls;
    }
    let h = &p.history;
    let mut panel = column().child(controls);
    let touch_target = |b: Button| b.when(ui.view.compact_workspace, |b| b.min_h(px(36.)));
    let name = |op| match op {
        HistoryOperationLabel::Initial => "보관 시작점",
        HistoryOperationLabel::Stroke => "스트로크",
        HistoryOperationLabel::Structural => "구조 변경",
    };
    for branch in &h.redo_branches {
        panel = panel.child(touch_target(ui.button(
            format!("{} · 분기 {}", name(branch.operation), branch.node.0),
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
        let mut line = row().child(name(entry.operation));
        if index == h.current {
            line = line.child(ui.heading("현재"));
        }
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
    let actual = touch_target(
        viewport_button("navigator-actual-pixels", ViewportCommand::ActualPixels)
            .label("1:1")
            .accessibility_label("실제 픽셀 (1:1)")
            .tooltip("실제 픽셀 (1:1)")
            .when(rail, |b| {
                b.w(px(PANEL_RAIL_CONTROL)).h(px(PANEL_RAIL_CONTROL)).p_0()
            }),
    );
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
        .flex_shrink_0()
        .child(actual)
        .child(fit)
        .child(zoom)
        .child(mirror)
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
    let preview = ui
        .view
        .host
        .navigator_preview(ui.window, ui.cx)
        .map(|image| {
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
