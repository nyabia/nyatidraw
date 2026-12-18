mod canvas_dialog;
mod canvas_workspace;
mod color_wheel;
mod compact_workspace;
mod controls;
mod dialog;
mod dock;
mod outlink;
mod panels;
mod pen_scroll;
mod preferences;
mod quick_tools;
mod theme;
mod touch_regions;
mod work_menu;
pub use canvas_dialog::{CanvasDialog, CanvasDialogAction};
use controls::{action_control, control};
use pen_scroll::PenScrollAxis;
pub use pen_scroll::{PenScroll, PenScrollResult, PenScrollTarget};

use gpui_kit::{
    component::{button::Button, input::InputState},
    prelude::*,
    *,
};
use nyatidraw_api::*;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileAction {
    New(CanvasSpec),
    Open,
    Save,
    SaveAs,
    ExportPng,
    CopyPng,
    ImportLayer,
    ExportSizedPng([u32; 2]),
    ExportSpriteSheet,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserSaveStatus {
    Idle,
    Pending,
    Saving,
    Saved,
    Failed,
    Disconnected,
}

#[derive(Clone, Default)]
pub struct OutlinkView {
    pub port: u16,
    pub origin: String,
    pub certificate_path: String,
    pub fingerprint: String,
    pub url: String,
    pub connected: bool,
    pub revision: u64,
    pub image: Option<std::sync::Arc<Image>>,
    pub warning: Option<String>,
}

pub type PreviewTask = Task<nyatidraw_editor_ui::preview::PreviewResult>;

pub trait EditorHost {
    fn browser_save_status(&self) -> Option<BrowserSaveStatus> {
        None
    }
    fn outlink_session(&self) -> bool {
        false
    }
    fn change_outlink_port(&self, _port: u16) -> Result<(), String> {
        Err("Outlink를 사용할 수 없습니다.".into())
    }
    fn finish_outlink(&self) -> Result<(), String> {
        Err("Outlink를 사용할 수 없습니다.".into())
    }
    fn start_outlink(&self) -> Result<(), String> {
        Err("Outlink를 사용할 수 없습니다.".into())
    }
    fn supports_outlink(&self) -> bool {
        false
    }
    fn outlink_view(&self) -> Option<OutlinkView> {
        None
    }
    fn brush_preview(&self, _snapshot: &UiProjection, _cx: &mut App) -> Option<PreviewTask> {
        None
    }
    fn layer_thumbnails(&self) -> nyatidraw_editor_ui::preview::LayerThumbnailSnapshot {
        Default::default()
    }
    fn frame_thumbnails(&self) -> nyatidraw_editor_ui::preview::FrameThumbnailSnapshot {
        Default::default()
    }
    fn request_frame_thumbnails(&self, _frames: &[FrameId]) {}
    fn supports_recent_project_picker(&self) -> bool {
        false
    }
    fn open_recent_project_picker(&self) {}
    fn recent_projects(&self) -> Vec<String> {
        Vec::new()
    }
    fn open_recent(&self, _path: &str) -> Result<(), String> {
        Err("최근 파일을 열 수 없습니다.".into())
    }
    fn can_file(&self, _action: FileAction) -> bool {
        true
    }
    fn file_status(&self) -> Option<(String, bool)> {
        None
    }
    fn update_control(&self) -> Option<AnyElement> {
        None
    }
    fn pen_scroll(&self) -> &PenScroll;
    fn input_mode(&self) -> nyatidraw_input::CanvasInputMode;
    fn set_input_mode(&self, mode: nyatidraw_input::CanvasInputMode) -> Result<(), String>;
    fn transform_scale_mode(&self) -> TransformScaleMode;
    fn set_transform_scale_mode(&self, mode: TransformScaleMode);
    fn pressure_preset(&self) -> nyatidraw_input::PressurePreset;
    fn set_pressure_preset(&self, preset: nyatidraw_input::PressurePreset) -> Result<(), String>;
    fn appearance(&self) -> nyatidraw_editor_ui::workspace_appearance::WorkspaceAppearance;
    fn set_appearance(
        &self,
        appearance: nyatidraw_editor_ui::workspace_appearance::WorkspaceAppearance,
    );
    fn project_epoch(&self) -> u64 {
        0
    }
    fn snapshot(&self) -> UiProjection;
    fn view_update(&self) -> (UiProjection, Option<CommandRejectReason>) {
        (self.snapshot(), None)
    }
    fn dispatch(&self, based_on: Revision, command: EditorCommand) -> Result<(), String>;
    fn begin_tracked_command(
        &self,
        revision: Revision,
        command: EditorCommand,
    ) -> Result<Option<u128>, String> {
        self.dispatch(revision, command).map(|()| None)
    }
    fn take_command_result(&self, _id: u128) -> Option<Result<(), String>> {
        None
    }
    fn abandon_command_result(&self, _id: u128) {}
    fn supports_command(&self, _command: &EditorCommand) -> bool {
        true
    }
    fn panel_visible(&self, _key: &str) -> bool {
        true
    }
    fn take_legacy_panel_heights(&self) -> Option<nyatidraw_editor_ui::layout_store::PanelHeights> {
        None
    }
    fn picker_label(&self) -> Option<String> {
        None
    }
    fn palette_pins(&self) -> [Option<[u8; 4]>; 10] {
        [None; 10]
    }
    fn save_palette_pins(&self, _pins: [Option<[u8; 4]>; 10]) -> Result<(), String> {
        Err("팔레트 고정을 지원하지 않습니다.".into())
    }
    fn new_canvas_spec(&self) -> CanvasSpec {
        CanvasSpec::DEFAULT
    }
    fn canvas_edge_limit(&self) -> Option<u32> {
        None
    }
    fn uses_browser_canvas_dialog(&self) -> bool {
        false
    }
    fn present_canvas_dialog(&self, _dialog: Option<CanvasDialog<'_>>) {}
    fn document_canvas_visible(&self, _visible: bool) {}
    fn document_canvas_dock_drag(&self, _active: bool) {}
    fn menus_over_live_canvas(&self) -> bool {
        false
    }
    fn paint_menu_bounds(&self, _bounds: Bounds<Pixels>) {}
    /// Replaces the protected touch regions for the just-painted editor workspace.
    /// Bounds are clipped, window-local logical pixels with exclusive right/bottom edges.
    fn protected_touch_bounds(&self, _window: &Window, _bounds: &[Bounds<Pixels>]) {}
    fn quick_tool_bounds(&self, _bounds: &[Bounds<Pixels>]) {}
    fn close_screen(&self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        None
    }
    fn canvas(&self, window: &mut Window, cx: &mut App) -> AnyElement;
    fn navigator_revision(&self) -> Option<(u64, u64)> {
        None
    }
    fn panel_preview(
        &self,
        _sample: nyatidraw_api::PanelSample,
        _cx: &mut App,
    ) -> Option<PreviewTask> {
        None
    }
    fn navigator_quad(&self) -> Option<[[i32; 2]; 4]> {
        None
    }
    fn file_action(&self, action: FileAction) -> Result<(), String>;
}

pub struct EditorView {
    pub(crate) host: Rc<dyn EditorHost>,
    projection: Rc<UiProjection>,
    pub(crate) panels: panels::PanelState,
    focus: FocusHandle,
    wheel: color_wheel::Wheel,
    rotation: Option<controls::RotationField>,
    outlink_port: Option<outlink::PortField>,
    epoch: u64,
    resizing: Option<(usize, u16)>,
    pending_dock_resize: Option<dock::PendingResize>,
    dock_hint: Option<(PanelKind, DockPosition)>,
    compact_dock: bool,
    compact_panels: dock::CompactPanels,
    compact_workspace: bool,
    compact_page: compact_workspace::Page,
    quick_tools_open: bool,
    canvas_drawn: bool,
    touch_regions: Rc<std::cell::RefCell<touch_regions::TouchRegions>>,
    pen_scroll_targets: std::cell::RefCell<std::collections::HashMap<ElementId, PenScrollTarget>>,
    dismissed: Option<String>,
    menu: Option<work_menu::WorkMenu>,
    settings: Option<preferences::BackgroundPicker>,
    timeline: bool,
    notice: Option<String>,
    page: Option<canvas_dialog::PageDraft>,
}

impl EditorView {
    pub fn new(host: Rc<dyn EditorHost>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, Some(window), cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            projection: Rc::new(UiProjection::empty()),
            wheel: color_wheel::Wheel::new(cx),
            rotation: None,
            outlink_port: None,
            resizing: None,
            pending_dock_resize: None,
            dock_hint: None,
            compact_dock: false,
            compact_panels: dock::CompactPanels::default(),
            compact_workspace: false,
            compact_page: compact_workspace::Page::Canvas,
            quick_tools_open: false,
            canvas_drawn: false,
            touch_regions: Default::default(),
            pen_scroll_targets: Default::default(),
            epoch: host.project_epoch(),
            dismissed: None,
            host,
            panels: Default::default(),
            focus,
            settings: None,
            menu: None,
            timeline: true,
            notice: None,
            page: None,
        }
    }

    fn blocking_overlay(&self) -> bool {
        self.outlink_locked()
            || self.page.is_some()
            || self.settings.is_some()
            || self.recent_menu_open()
            || self.layer_menu_open()
    }

    fn recent_menu_open(&self) -> bool {
        self.menu.as_ref().is_some_and(|menu| menu.recent_open)
    }

    fn send(&mut self, command: EditorCommand, cx: &mut Context<Self>) {
        self.send_at(self.host.snapshot().revision, command, cx);
    }

    fn send_at(&mut self, based_on: Revision, command: EditorCommand, cx: &mut Context<Self>) {
        if self.outlink_locked() {
            return;
        }
        if matches!(command, EditorCommand::Dock(_)) {
            self.panels.expanded_dock = None;
        }
        if matches!(
            command,
            EditorCommand::Edit(
                EditCommand::FreeTransform(TransformCommand::Cancel)
                    | EditCommand::ColorAdjustment(ColorAdjustmentCommand::Cancel)
            )
        ) {
            panels::cancel_pending_preview(self);
        }
        let commits_preview = matches!(
            command,
            EditorCommand::Edit(
                EditCommand::FreeTransform(TransformCommand::Commit { .. })
                    | EditCommand::ColorAdjustment(ColorAdjustmentCommand::Commit { .. })
            )
        );
        let switches_tool = matches!(
            command,
            EditorCommand::Tool(
                ToolCommand::Select(_)
                    | ToolCommand::SelectSmudge
                    | ToolCommand::SelectPencilTemplate(_)
                    | ToolCommand::CycleBrushFamily
                    | ToolCommand::CycleSmudgeFamily
                    | ToolCommand::CycleSelectionFamily
                    | ToolCommand::CycleFillFamily
                    | ToolCommand::ApplyBrushPreset(_)
            )
        );
        if (commits_preview || switches_tool) && self.panels.preview_not_ready() {
            self.notice = Some("입력한 값을 먼저 미리보기에서 확인하세요.".into());
            cx.notify();
            return;
        }
        if self.host.supports_command(&command) {
            self.notice = self.host.dispatch(based_on, command).err();
        }
        cx.notify();
    }

    fn file(&mut self, action: FileAction, cx: &mut Context<Self>) {
        if self.outlink_locked()
            || (self.host.outlink_session()
                && matches!(
                    action,
                    FileAction::Open | FileAction::New(_) | FileAction::SaveAs
                ))
        {
            return;
        }
        self.menu = None;
        if !self.host.can_file(action) {
            self.notice = Some("현재 이 작업을 실행할 수 없습니다.".into());
            cx.notify();
            return;
        }
        self.notice = self.host.file_action(action).err();
        cx.notify();
    }

    fn file_button_action(
        &mut self,
        action: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.outlink_locked()
            || (self.host.outlink_session()
                && matches!(
                    action,
                    FileAction::Open | FileAction::New(_) | FileAction::SaveAs
                ))
        {
            return;
        }
        if let FileAction::New(canvas) = action {
            if self.host.can_file(action) {
                self.menu = None;
                self.open_new_page(canvas, window, cx);
            }
        } else {
            self.file(action, cx);
        }
    }

    fn command_button(
        &self,
        label: &'static str,
        command: EditorCommand,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Button {
        let enabled = enabled && self.host.supports_command(&command);
        let base = self.projection.revision;
        action_control(label, enabled).when(enabled, |el| {
            el.on_click(cx.listener(move |view, _, window, cx| {
                window.focus(&view.focus, cx);
                view.send_at(base, command.clone(), cx);
            }))
        })
    }

    fn toolbar(
        &mut self,
        kind: PanelKind,
        top_row: bool,
        vertical: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let snap = self.projection.clone();
        let mut bar = div()
            .flex()
            .items_center()
            .gap_1()
            .when(top_row, |d| d.flex_shrink_0().whitespace_nowrap())
            .when(!top_row && !vertical, |d| d.flex_wrap())
            .when(vertical, |d| {
                d.flex_col().flex_nowrap().w_full().gap(px(3.))
            });
        match kind {
            PanelKind::CanvasActions => {
                bar = bar
                    .child(self.command_button(
                        "비우기",
                        EditorCommand::Edit(EditCommand::ClearActiveLayer),
                        snap.active_layer.is_some() && !snap.edit.busy,
                        cx,
                    ))
                    .child(self.command_button(
                        "흰 배경",
                        EditorCommand::Layer(LayerCommand::AddWhiteBackground),
                        !snap.edit.busy,
                        cx,
                    ))
                    .child(self.command_button(
                        "변형",
                        EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::Begin)),
                        nyatidraw_editor_ui::can_begin_transform(&snap),
                        cx,
                    ))
                    .child(
                        action_control("캔버스", true).on_click(
                            cx.listener(|view, _, window, cx| view.open_page(window, cx)),
                        ),
                    )
                    .child(self.command_button(
                        "취소",
                        EditorCommand::Tool(ToolCommand::CancelGesture),
                        snap.edit.can_cancel || snap.edit.has_selection,
                        cx,
                    ));
            }
            PanelKind::Viewport => {
                for (label, command) in [
                    ("맞춤", ViewportCommand::FitDocument),
                    ("1:1", ViewportCommand::ActualPixels),
                    ("−", ViewportCommand::ZoomSteps(-1)),
                    ("+", ViewportCommand::ZoomSteps(1)),
                ] {
                    bar = bar.child(self.command_button(
                        label,
                        EditorCommand::Viewport(command),
                        true,
                        cx,
                    ));
                }
                let angle = snap.viewport.rotation_millidegrees;
                let enabled = self.host.supports_command(&EditorCommand::Viewport(
                    ViewportCommand::SetRotationMillidegrees(0),
                ));
                let rotation = self
                    .rotation
                    .get_or_insert_with(|| controls::RotationField::new(angle, window, cx))
                    .render(angle, enabled, window, cx);
                bar = bar
                    .child(format!("{}%", snap.viewport.zoom_ppm / 10_000))
                    .child(controls::separator(!vertical))
                    .child(self.pen_native(rotation))
                    .child(self.command_button(
                        "0°",
                        EditorCommand::Viewport(ViewportCommand::ResetRotation),
                        true,
                        cx,
                    ))
                    .child(
                        self.command_button(
                            "좌우 반전",
                            EditorCommand::Viewport(ViewportCommand::ToggleMirrorHorizontal),
                            true,
                            cx,
                        )
                        .toggled(snap.viewport.mirrored_horizontal),
                    );
            }
            _ => return panels::panel(kind, self, window, cx),
        }
        bar.into_any_element()
    }

    fn drawing_actions(
        &mut self,
        top: &[PanelKind],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut bar = div()
            .flex()
            .items_center()
            .min_h(px(36.))
            .flex_shrink_0()
            .whitespace_nowrap()
            .gap_1();
        for (label, action) in [
            ("새 그림", FileAction::New(self.host.new_canvas_spec())),
            ("열기", FileAction::Open),
            ("저장", FileAction::Save),
            ("PNG 복사", FileAction::CopyPng),
        ] {
            if self.host.outlink_session()
                && matches!(action, FileAction::Open | FileAction::New(_))
            {
                continue;
            }
            let enabled = self.host.can_file(action);
            let button = action_control(label, enabled);
            bar = bar.child(button.when(enabled, |b| {
                b.on_click(cx.listener(move |v, _, w, cx| v.file_button_action(action, w, cx)))
            }));
        }
        let s = self.projection.clone();
        bar = bar
            .child(controls::separator(true))
            .child(self.command_button(
                "실행 취소",
                EditorCommand::History(HistoryCommand::Undo),
                s.history.entries.len() > 1 || s.history.has_older_entries,
                cx,
            ))
            .child(self.command_button(
                "다시 실행",
                EditorCommand::History(HistoryCommand::Redo),
                true,
                cx,
            ));
        for &kind in top {
            if !self.visible(kind) {
                continue;
            }
            let content = self.toolbar(kind, true, false, window, cx);
            bar = bar.child(self.top_toolbar_target(kind, content, cx));
        }
        if !s.animation.frames.is_empty() {
            bar = bar.child(
                control("타임라인", true).on_click(cx.listener(|v, _, _, cx| {
                    v.toggle_timeline(cx);
                })),
            );
        }
        if let Some((status, retry)) = self.host.file_status() {
            let mut caption = self.projection.document_title.to_string();
            if self.projection.dirty {
                caption.push_str(" *");
            }
            if !status.is_empty() {
                caption.push_str(" · ");
                caption.push_str(&status);
            }
            bar = bar.child(div().px_1().text_sm().child(caption));
            if retry {
                bar = bar.child(
                    control("PNG 재시도", true)
                        .on_click(cx.listener(|view, _, _, cx| view.file(FileAction::Save, cx))),
                );
            }
        }
        bar
    }

    fn actions(&mut self, top: &[PanelKind], window: &mut Window, cx: &mut Context<Self>) -> Div {
        let bar = if let Some(menu) = &self.menu {
            self.work_menu(menu, window, cx)
        } else {
            self.drawing_actions(top, window, cx)
        };
        let scroll_id = if self.menu.is_some() {
            "work-menu-scroll"
        } else {
            "actions-scroll"
        };
        let scroll = self.pen_scroll_target(scroll_id);
        div()
            .relative()
            .flex()
            .items_center()
            .min_w_0()
            .flex_shrink_0()
            .bg(rgb(theme::TOOLBAR))
            .on_drop(cx.listener(|view, drag: &dock::PanelDrag, _, cx| {
                if drag.0.is_toolbar() {
                    view.send(
                        EditorCommand::Dock(DockCommand::MoveToolbarToTop {
                            panel: drag.0,
                            before: None,
                        }),
                        cx,
                    );
                }
            }))
            .child(
                action_control("메뉴", true)
                    .flex_shrink_0()
                    .on_click(cx.listener(|v, _, w, cx| v.toggle_work_menu(w, cx))),
            )
            .child(controls::separator(true))
            .child(touch_regions::pen_scroll(
                div()
                    .id(scroll_id)
                    .min_h(px(36.))
                    .items_center()
                    .whitespace_nowrap()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(scroll.handle())
                    .child(bar),
                &scroll,
                PenScrollAxis::Horizontal,
            ))
            .when(self.compact_dock, |d| {
                d.child(self.compact_dock_controls(cx))
            })
            .when_some(self.host.picker_label(), |bar, label| {
                bar.child(
                    div()
                        .min_w_0()
                        .max_w(px(180.))
                        .truncate()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(rgb(theme::DIALOG_SURFACE))
                        .text_color(rgb(theme::FOREGROUND))
                        .text_sm()
                        .child(label),
                )
            })
            .children(self.browser_save_control(cx))
            .when(self.host.supports_outlink(), |bar| {
                bar.child(self.start_outlink_button(cx))
            })
            .children(self.host.update_control())
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.outlink_locked() {
            cx.stop_propagation();
            return;
        }
        let key = e.keystroke.key.as_str();
        if self.handle_layer_key(e, window, cx) {
            return;
        }
        if self.recent_menu_open() {
            return;
        }
        if key == "escape" && self.menu.is_some() {
            self.close_work_menu(window, cx);
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.panels.cancel_reference_contact() {
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.settings.is_some() {
            if key == "escape" {
                self.settings = None;
                window.focus(&self.focus, cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.page.is_some() {
            if self.native_size_dialog_open() && key != "escape" {
                return;
            }
            match key {
                "enter" if !e.is_held => self.commit_page(false, window, cx),
                "escape" => self.close_page(window, cx),
                "tab" => self.focus_page_field(e.keystroke.modifiers.shift, window, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if self.compact_workspace
            && self.compact_page != compact_workspace::Page::Canvas
            && key == "escape"
        {
            self.compact_page = compact_workspace::Page::Canvas;
            window.focus(&self.focus, cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if !(self.focus.is_focused(window)
            || self.layer_row_has_focus(window)
            || self.wheel.has_keyboard_focus(window)
            || self.panels.frames_have_focus(window))
            || e.keystroke.modifiers.platform
        {
            return;
        }
        if e.keystroke.modifiers.alt {
            if key == "o" && !e.is_held {
                self.file(FileAction::Open, cx);
                cx.stop_propagation();
            }
            return;
        }
        let ctrl = e.keystroke.modifiers.control;
        let shift = e.keystroke.modifiers.shift;
        let command = match (ctrl, key) {
            (false, "enter") if !e.is_held && !self.panels.preview_not_ready() => {
                let Some(transform) = self.host.snapshot().edit.transform.filter(|t| t.can_commit)
                else {
                    return;
                };
                EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::Commit {
                    generation: transform.generation,
                }))
            }
            (false, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "f6") => {
                let kind = match key {
                    "1" | "f6" => PanelKind::Canvas,
                    "2" => PanelKind::Tools,
                    "3" => PanelKind::Brush,
                    "4" => PanelKind::Navigator,
                    "5" => PanelKind::Color,
                    "6" => PanelKind::Layers,
                    _ => PanelKind::History,
                };
                EditorCommand::Dock(DockCommand::ActivatePanel(kind))
            }
            (true, "o") => {
                self.file(FileAction::Open, cx);
                cx.stop_propagation();
                return;
            }
            (true, "n") => {
                self.file_button_action(FileAction::New(self.host.new_canvas_spec()), window, cx);
                cx.stop_propagation();
                return;
            }
            (true, "a") => EditorCommand::Edit(EditCommand::SelectAll),
            (true, "d") => EditorCommand::Edit(EditCommand::ClearSelection),
            (true, "i") if shift => EditorCommand::Edit(EditCommand::InvertSelection),
            (true, "c") => EditorCommand::Edit(EditCommand::CopySelection),
            (true, "x") => EditorCommand::Edit(EditCommand::CutSelection),
            (true, "v") => EditorCommand::Edit(EditCommand::PasteSelection),
            (false, "b" | "r") if key == "b" || !shift => {
                if e.is_held {
                    cx.stop_propagation();
                    return;
                }
                EditorCommand::Tool(if key == "b" {
                    ToolCommand::CycleBrushFamily
                } else {
                    ToolCommand::CycleSmudgeFamily
                })
            }
            (false, "g") => EditorCommand::Tool(ToolCommand::CycleSelectionFamily),
            (false, "f") => EditorCommand::Tool(ToolCommand::CycleFillFamily),
            (false, "c") => EditorCommand::Tool(ToolCommand::Select(DrawingTool::Eyedropper)),
            (false, "e") => EditorCommand::Tool(ToolCommand::Select(DrawingTool::Eraser)),
            (false, "x") => EditorCommand::Tool(ToolCommand::SwapColors),
            (false, "[" | "]") => EditorCommand::Tool(ToolCommand::AdjustSizeSteps {
                tool: self.host.snapshot().drawing_tool,
                steps: if key == "[" { -1 } else { 1 },
            }),
            (_, "z") => EditorCommand::History(if shift {
                HistoryCommand::Redo
            } else {
                HistoryCommand::Undo
            }),
            (_, "s") => {
                self.file(
                    if shift {
                        FileAction::SaveAs
                    } else {
                        FileAction::Save
                    },
                    cx,
                );
                cx.stop_propagation();
                return;
            }
            (false, "escape") if !e.is_held => EditorCommand::Tool(ToolCommand::CancelGesture),
            (false, "delete") => EditorCommand::Edit(EditCommand::DeleteSelectedPixels),
            _ => return,
        };
        self.send(command, cx);
        cx.stop_propagation();
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(screen) = self.outlink_screen(window, cx) {
            self.touch_regions
                .borrow_mut()
                .clear_quick(self.host.as_ref());
            self.host.document_canvas_visible(false);
            return self.pen_frame(screen);
        }
        if let Some(screen) = self.host.close_screen(window, cx) {
            self.touch_regions
                .borrow_mut()
                .clear_quick(self.host.as_ref());
            self.host.document_canvas_visible(false);
            return self.pen_frame(div().size_full().child(screen));
        }
        if !cx.has_active_drag() {
            self.resizing = None;
            self.dock_hint = None;
        }
        let epoch = self.host.project_epoch();
        if self.epoch != epoch {
            self.host.pen_scroll().invalidate_contact();
            self.epoch = epoch;
            self.panels.reset_document(window, cx);
            self.wheel.cancel();
            self.rotation = None;
            self.page = None;
            self.menu = None;
            self.settings = None;
            self.notice = None;
            self.dismissed = None;
            self.pending_dock_resize = None;
            self.compact_page = compact_workspace::Page::Canvas;
            self.quick_tools_open = false;
        }
        self.poll_dock_resize();
        self.poll_page_result(window, cx);
        let (projection, rejected) = self.host.view_update();
        if self.projection.drawing_tool != projection.drawing_tool {
            self.panels.brush_property_open = None;
        }
        self.projection = Rc::new(projection);
        if let Some(reason) = rejected {
            panels::cancel_pending_preview(self);
            self.notice = Some(nyatidraw_editor_ui::reject_label(reason).to_owned());
        }
        self.poll_timeline_close();
        panels::reconcile_preview(self, cx);
        let state = self.projection.clone();
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width);
        let height = f32::from(viewport.height);
        self.compact_workspace = width < 680. || (width < 1100. && height < 520.);
        if !self.compact_workspace {
            self.compact_page = compact_workspace::Page::Canvas;
        }
        self.compact_dock =
            !self.compact_workspace && width < self.dock_min_width(state.dock.root(), false);
        if !self.show_quick_tools() {
            self.quick_tools_open = false;
        }
        self.canvas_drawn = false;
        if self.dismissed != state.edit.error {
            self.dismissed = None;
        }
        let mut root = div()
            .id("editor")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_drop(
                cx.listener(|view, drag: &dock::SplitDrag, _, cx| view.finish_resize(drag, cx)),
            )
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(rgb(theme::WORKSPACE))
            .text_color(rgb(theme::FOREGROUND))
            .text_size(px(12.));
        if self.compact_workspace {
            let safe_area = window.insets().safe_area;
            root = root
                .pt(safe_area.top)
                .pb(safe_area.bottom)
                .pl(safe_area.left)
                .pr(safe_area.right)
                .child(self.compact_workspace(window, cx));
        } else {
            root = root
                .when(self.host.panel_visible("toolbar"), |d| {
                    d.child(self.actions(state.dock.top(), window, cx))
                })
                .when(
                    self.compact_dock && !self.host.panel_visible("toolbar"),
                    |d| d.child(self.compact_dock_controls(cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .pt(px(4.))
                        .child(self.dock_node(state.dock.root(), 1, width, window, cx)),
                );
        }
        if !self.compact_workspace && self.timeline && !state.animation.frames.is_empty() {
            root = root.child(panels::animation(self, window, cx));
        }
        let recent_open = self.recent_menu_open();
        let menu_open = recent_open || self.layer_menu_open();
        let show_canvas = self.canvas_drawn
            && self.page.is_none()
            && self.settings.is_none()
            && !recent_open
            && ((!self.layer_menu_open()
                && self.panels.color_popup.is_none()
                && self.panels.palette_menu.is_none()
                && self.panels.brush_property_open.is_none())
                || self.host.menus_over_live_canvas());
        self.host.document_canvas_visible(show_canvas);
        self.host
            .document_canvas_dock_drag(cx.has_active_drag() || menu_open);
        if self.host.uses_browser_canvas_dialog() {
            self.host
                .present_canvas_dialog(self.browser_canvas_dialog());
        }
        if let Some(dialog) = self.page_dialog(window, cx) {
            root = root.child(self.pen_overlay(dialog));
        }
        if let Some(picker) = &self.settings {
            root = root.child(self.pen_overlay(self.preferences(picker, cx)));
        }
        if let Some(message) = self
            .notice
            .as_ref()
            .or(self.panels.input_error.as_ref())
            .or_else(|| {
                state
                    .edit
                    .error
                    .as_ref()
                    .filter(|error| Some(*error) != self.dismissed.as_ref())
            })
        {
            root = root.child(
                self.exclude_notice_touch(
                    div()
                        .absolute()
                        .right_2()
                        .bottom_2()
                        .p_2()
                        .bg(rgb(theme::NOTICE_SURFACE))
                        .child(
                            div()
                                .id("editor-notice")
                                .role(Role::Status)
                                .aria_label(message.clone())
                                .child(message.clone()),
                        )
                        .child(control("닫기", true).on_click(cx.listener(|v, _, _, cx| {
                            v.notice = None;
                            v.panels.input_error = None;
                            v.dismissed = v.host.snapshot().edit.error;
                            cx.notify();
                        }))),
                ),
            );
        }
        if let Some(menu) = self.render_layer_menu(window, cx) {
            root = root.child(menu);
        }
        self.pen_frame(self.track_touch_geometry(root))
    }
}
