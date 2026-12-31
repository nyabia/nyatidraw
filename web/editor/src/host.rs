use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui_kit::{
    AnyElement, App, AppContext, Application, ApplicationHandle, Bounds, Entity, IntoElement,
    Pixels, Styled, Window, WindowOptions, canvas,
    web::{CanvasFontFallback, WebBackendPreference, WebPlatform},
};
use nyatidraw_api::{CanvasSpec, EditorCommand, FrameId, Revision, UiProjection};
use nyatidraw_editor_gpui::{
    BrowserSaveStatus, CanvasDialog, CanvasDialogAction, EditorHost, EditorView, FileAction,
    PenScroll, PenScrollResult,
};
use nyatidraw_editor_ui::{
    preview::{FrameThumbnailSnapshot, LayerThumbnailSnapshot},
    workspace_appearance::WorkspaceAppearance,
};
use nyatidraw_input::{CanvasInputMode, PressurePreset};
use nyatidraw_web::host::{
    BrowserEditor, EditorModal, MAX_CANVAS_EDGE, RecoveryStatus, can_start_standalone,
    download_recovery_file, host_toolbar_active, install_host_toolbar,
};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[wasm_bindgen(module = "/src/platform.js")]
extern "C" {
    fn position_canvas(x: f32, y: f32, width: f32, height: f32);
    fn show_canvas(visible: bool);
    fn canvas_dock_drag(active: bool);
    fn clip_for_overlays(edges: &[f32]);
    fn publish_protected_touch_bounds(width: f32, height: f32, edges: &[f32]);
    fn clip_for_quick_tools(edges: &[f32]);
    fn install_pen_scroll(handler: &JsValue);
    fn panel_visible(key: &str) -> bool;
    fn add_canvas_preset(
        index: usize,
        name: &str,
        ratio: &str,
        width: u32,
        height: u32,
        more: bool,
    );
    fn close_canvas_dialog();
    #[allow(clippy::too_many_arguments)]
    fn update_canvas_dialog(
        creating: bool,
        width: &str,
        height: &str,
        source: &str,
        selected_preset: &str,
        help: &str,
        error: &str,
        invalid_dimensions: bool,
        busy: bool,
        can_apply: bool,
        can_crop: bool,
        can_undo: bool,
        can_double: bool,
        can_triple: bool,
        can_quintuple: bool,
    );
    fn display_status(
        status: &str,
        notice: Option<String>,
        modal: &str,
        ready: bool,
        busy: bool,
        integration_bar: bool,
    );
    fn prompt_clipboard();
    fn dismiss_host_action();
    fn display_recovery(description: &str, available: bool);
    fn display_picker(x: f64, y: f64, image: Option<String>, color: Option<String>, visible: bool);
    fn startup_error(error: &str);
}

thread_local! {
    static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
    static EDITOR: RefCell<Option<WebSession>> = const { RefCell::new(None) };
    static REFRESH_PENDING: Cell<bool> = const { Cell::new(false) };
}

type PenScrollRoute = dyn Fn(u8, u32, f32, f32) -> u8;

struct WebSession {
    host: Rc<WebHost>,
    view: Entity<EditorView>,
    window: gpui_kit::AnyWindowHandle,
    _host_toolbar: Closure<dyn Fn(String)>,
    _pen_scroll: Closure<PenScrollRoute>,
}

struct WebHost {
    editor: Rc<BrowserEditor>,
    pen_scroll: PenScroll,
}

fn panel_edges(bounds: &[Bounds<Pixels>]) -> Vec<f32> {
    bounds
        .iter()
        .flat_map(|bounds| {
            let end = bounds.bottom_right();
            [bounds.origin.x, bounds.origin.y, end.x, end.y].map(f32::from)
        })
        .collect()
}

impl EditorHost for WebHost {
    fn browser_save_status(&self) -> Option<BrowserSaveStatus> {
        Some(match self.editor.recovery_status() {
            RecoveryStatus::Idle => BrowserSaveStatus::Idle,
            RecoveryStatus::Pending => BrowserSaveStatus::Pending,
            RecoveryStatus::Saving => BrowserSaveStatus::Saving,
            RecoveryStatus::Saved => BrowserSaveStatus::Saved,
            RecoveryStatus::Failed => BrowserSaveStatus::Failed,
            RecoveryStatus::Disconnected => BrowserSaveStatus::Disconnected,
        })
    }
    fn outlink_session(&self) -> bool {
        self.editor.outlink_session()
    }
    fn finish_outlink(&self) -> Result<(), String> {
        self.editor.finish_outlink();
        Ok(())
    }
    fn transform_scale_mode(&self) -> nyatidraw_api::TransformScaleMode {
        self.editor.transform_scale_mode()
    }
    fn set_transform_scale_mode(&self, mode: nyatidraw_api::TransformScaleMode) {
        self.editor.set_transform_scale_mode(mode);
    }
    fn navigator_quad(&self) -> Option<[[i32; 2]; 4]> {
        self.editor
            .navigator_snapshot()
            .viewport
            .map(|v| v.quad_page_10k)
    }
    fn brush_preview(
        &self,
        snapshot: &UiProjection,
        example: nyatidraw_editor_ui::brush_preview::Example,
        cx: &mut App,
    ) -> Option<nyatidraw_editor_gpui::PreviewTask> {
        let sample = nyatidraw_editor_ui::brush_preview::prepare(
            BrowserEditor::preview_preset(snapshot),
            snapshot,
            example,
        );
        let pending = self.editor.brush_sample(&sample)?;
        Some(cx.spawn(async move |_| pending.await))
    }
    fn pen_scroll(&self) -> &PenScroll {
        &self.pen_scroll
    }
    fn input_mode(&self) -> CanvasInputMode {
        self.editor.canvas_input_mode()
    }
    fn set_input_mode(&self, mode: CanvasInputMode) -> Result<(), String> {
        self.editor.set_canvas_input_mode(mode)
    }
    fn pressure_preset(&self) -> PressurePreset {
        self.editor.pressure_preset()
    }
    fn set_pressure_preset(&self, preset: PressurePreset) -> Result<(), String> {
        self.editor.set_pressure_preset(preset)
    }
    fn appearance(&self) -> WorkspaceAppearance {
        self.editor.workspace_appearance()
    }
    fn set_appearance(&self, appearance: WorkspaceAppearance) {
        self.editor.set_workspace_appearance(appearance);
    }
    fn layer_thumbnails(&self) -> LayerThumbnailSnapshot {
        self.editor.layer_thumbnail_snapshot()
    }
    fn frame_thumbnails(&self) -> FrameThumbnailSnapshot {
        self.editor.frame_thumbnail_snapshot()
    }
    fn request_frame_thumbnails(&self, frames: &[FrameId]) {
        self.editor.request_frame_thumbnails(frames);
    }
    fn take_legacy_panel_heights(&self) -> Option<nyatidraw_editor_ui::layout_store::PanelHeights> {
        self.editor.take_legacy_panel_heights()
    }
    fn supports_recent_project_picker(&self) -> bool {
        self.editor.recent_projects_enabled()
    }
    fn open_recent_project_picker(&self) {
        self.editor.open_recent_project();
    }
    fn can_file(&self, _: FileAction) -> bool {
        self.editor.ready() && !self.editor.busy() && self.editor.modal().is_none()
    }
    fn project_epoch(&self) -> u64 {
        self.editor.project_epoch()
    }
    fn snapshot(&self) -> UiProjection {
        self.editor.snapshot()
    }

    fn dispatch(&self, based_on: Revision, command: EditorCommand) -> Result<(), String> {
        self.editor.dispatch(based_on, command)
    }

    fn uses_paste_event(&self) -> bool {
        !self.editor.prefers_local_copy()
    }

    fn supports_command(&self, command: &EditorCommand) -> bool {
        self.editor.supports_command(command)
    }

    fn palette_pins(&self) -> [Option<[u8; 4]>; 10] {
        self.editor.palette_pins()
    }
    fn save_palette_pins(&self, pins: [Option<[u8; 4]>; 10]) -> Result<(), String> {
        self.editor.save_palette_pins(pins);
        Ok(())
    }

    fn navigator_revision(&self) -> Option<(u64, u64)> {
        self.editor.navigator_revision()
    }
    fn panel_preview(
        &self,
        sample: nyatidraw_api::PanelSample,
        cx: &mut App,
    ) -> Option<nyatidraw_editor_gpui::PreviewTask> {
        let pending = self.editor.panel_image(sample)?;
        Some(cx.spawn(async move |_| pending.await))
    }

    fn canvas(&self, _: &mut Window, _: &mut App) -> AnyElement {
        canvas(
            |bounds, window, _| {
                let bounds = bounds.intersect(&window.content_mask().bounds);
                position_canvas(
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                );
            },
            |_, (), _, _| {},
        )
        .size_full()
        .into_any_element()
    }

    fn panel_visible(&self, key: &str) -> bool {
        panel_visible(key)
    }
    fn document_canvas_visible(&self, visible: bool) {
        show_canvas(visible);
    }
    fn document_canvas_dock_drag(&self, active: bool) {
        canvas_dock_drag(active);
    }
    fn menus_over_live_canvas(&self) -> bool {
        true
    }
    fn clips_live_overlays(&self) -> bool {
        true
    }
    fn overlay_surface_bounds(&self, _: &Window, bounds: &[Bounds<Pixels>]) {
        clip_for_overlays(&panel_edges(bounds));
    }
    fn protected_touch_bounds(&self, window: &Window, bounds: &[Bounds<Pixels>]) {
        let size = window.viewport_size();
        publish_protected_touch_bounds(size.width.into(), size.height.into(), &panel_edges(bounds));
    }
    fn quick_tool_bounds(&self, bounds: &[Bounds<Pixels>]) {
        clip_for_quick_tools(&panel_edges(bounds));
    }
    fn new_canvas_spec(&self) -> CanvasSpec {
        CanvasSpec {
            width_px: 1280,
            height_px: 720,
            ..CanvasSpec::DEFAULT
        }
    }
    fn canvas_edge_limit(&self) -> Option<u32> {
        Some(MAX_CANVAS_EDGE)
    }
    fn uses_browser_canvas_dialog(&self) -> bool {
        true
    }
    fn present_canvas_dialog(&self, dialog: Option<CanvasDialog<'_>>) {
        if let Some(dialog) = dialog {
            let [can_double, can_triple, can_quintuple] = dialog.can_scale;
            update_canvas_dialog(
                dialog.creating,
                dialog.dimensions[0],
                dialog.dimensions[1],
                &dialog.source,
                dialog.selected_preset.unwrap_or_default(),
                dialog.help,
                dialog.error.unwrap_or_default(),
                dialog.invalid_dimensions,
                dialog.busy,
                dialog.can_apply,
                dialog.can_crop,
                dialog.can_undo,
                can_double,
                can_triple,
                can_quintuple,
            );
        } else {
            close_canvas_dialog();
        }
    }

    fn file_action(&self, action: FileAction) -> Result<(), String> {
        if !self.editor.ready() || self.editor.busy() || self.editor.modal().is_some() {
            return Err("작업을 준비하거나 확인을 기다리는 중입니다.".to_owned());
        }
        if self.editor.outlink_session()
            && matches!(
                action,
                FileAction::New(_) | FileAction::Open | FileAction::SaveAs
            )
        {
            return Err("Outlink 연결에서는 현재 그림만 편집할 수 있습니다.".into());
        }
        match action {
            FileAction::New(canvas) => self.editor.create_document(canvas)?,
            FileAction::Open => self.editor.open(),
            FileAction::Save | FileAction::SaveAs => self.editor.save(),
            FileAction::ExportPng => self.editor.export_png(),
            FileAction::ExportSizedPng(size) => self.editor.export_sized_png(size),
            FileAction::ExportSpriteSheet => self.editor.export_sprite_sheet(),
            FileAction::CopyPng => self.editor.copy_png(),
            FileAction::ImportLayer => {
                let editor = self.editor.clone();
                spawn_local(async move { editor.import_layer().await });
            }
        }
        Ok(())
    }
}

fn schedule_refresh() {
    if REFRESH_PENDING.with(|pending| pending.replace(true)) {
        return;
    }
    spawn_local(async {
        REFRESH_PENDING.with(|pending| pending.set(false));
        EDITOR.with_borrow(|editor| {
            let Some(WebSession { host, view, .. }) = editor else {
                return;
            };
            let editor = &host.editor;
            let modal = match editor.modal() {
                None | Some(EditorModal::NewDocument) => "",
                Some(EditorModal::ReplaceDocument) => "replace",
                Some(EditorModal::CancelIntegration) => "cancel",
                Some(EditorModal::Help) => "help",
            };
            display_status(
                &editor.status(),
                editor.notice(),
                modal,
                editor.ready(),
                editor.busy(),
                editor.hosted() && !host_toolbar_active(),
            );
            display_recovery("", editor.recovery_available());
            if let Some(picker) = editor.picker() {
                let [x, y] = picker.cursor_css;
                let image = picker
                    .frame
                    .as_ref()
                    .map(|frame| frame.data_uri.to_string());
                let color = picker
                    .frame
                    .as_ref()
                    .and_then(|frame| frame.candidate)
                    .map(|[r, g, b, _]| format!("#{r:02x}{g:02x}{b:02x}"));
                display_picker(x, y, image, color, true);
            } else {
                display_picker(0., 0., None, None, false);
            }
            APPLICATION.with_borrow(|app| {
                if let Some(app) = app {
                    app.update(|cx| view.update(cx, |_, cx| cx.notify()));
                }
            });
        });
    });
}

#[wasm_bindgen]
pub fn replace_selection(text: String) -> bool {
    EDITOR.with_borrow(|editor| {
        let Some(session) = editor else { return false };
        APPLICATION.with_borrow(|app| {
            app.as_ref().is_some_and(|app| {
                app.update(|cx| {
                    session
                        .window
                        .update(cx, |_, window, cx| {
                            window.dispatch_keystroke(
                                gpui_kit::Keystroke {
                                    key_char: Some(text),
                                    ..Default::default()
                                },
                                cx,
                            )
                        })
                        .unwrap_or(false)
                })
            })
        })
    })
}

#[wasm_bindgen]
pub fn paste_image(file: &JsValue, on_canvas: bool) -> bool {
    EDITOR.with_borrow(|editor| {
        let Some(WebSession {
            host, view, window, ..
        }) = editor
        else {
            return false;
        };
        if !host.editor.ready() || host.editor.busy() || host.editor.modal().is_some() {
            return false;
        }
        let accepts = APPLICATION.with_borrow(|app| {
            app.as_ref().is_some_and(|app| {
                app.update(|cx| {
                    window
                        .update(cx, |_, window, cx| {
                            view.read(cx).accepts_image_paste(window, on_canvas)
                        })
                        .unwrap_or(false)
                })
            })
        });
        if accepts {
            host.editor.paste_image(file);
        }
        accepts
    })
}

#[wasm_bindgen]
pub fn canvas_key(key: String, modifiers: u8, repeat: bool, released: bool) -> bool {
    use gpui_kit::{Focusable, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, PlatformInput};
    EDITOR.with_borrow(|editor| {
        let Some(WebSession {
            host,
            view,
            window: handle,
            ..
        }) = editor
        else {
            return false;
        };
        if !released && (host.editor.busy() || host.editor.modal().is_some()) {
            return false;
        }
        APPLICATION.with_borrow(|app| {
            app.as_ref().is_some_and(|app| {
                app.update(|cx| {
                    handle
                        .update(cx, |_, window, cx| {
                            if !released {
                                window.focus(&view.read(cx).focus_handle(cx), cx);
                            }
                            let key = Keystroke {
                                key,
                                modifiers: Modifiers {
                                    control: modifiers & 1 != 0,
                                    shift: modifiers & 2 != 0,
                                    alt: modifiers & 4 != 0,
                                    platform: modifiers & 8 != 0,
                                    ..Default::default()
                                },
                                ..Default::default()
                            };
                            let input = if released {
                                PlatformInput::KeyUp(KeyUpEvent { keystroke: key })
                            } else {
                                PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke: key,
                                    is_held: repeat,
                                    prefer_character_input: false,
                                })
                            };
                            let result = window.dispatch_event(input, cx);
                            !result.propagate || result.default_prevented
                        })
                        .unwrap_or(false)
                })
            })
        })
    })
}

#[wasm_bindgen]
pub fn canvas_dialog_action(action: &str, value: String) {
    let action = match action {
        "width" => CanvasDialogAction::Width(value),
        "height" => CanvasDialogAction::Height(value),
        "preset" => match value.parse() {
            Ok(index) => CanvasDialogAction::Preset(index),
            Err(_) => return,
        },
        "swap" => CanvasDialogAction::Swap,
        "scale" => match value.parse() {
            Ok(factor) => CanvasDialogAction::Scale(factor),
            Err(_) => return,
        },
        "undo" => CanvasDialogAction::Undo,
        "apply" => CanvasDialogAction::Apply,
        "crop" => CanvasDialogAction::Crop,
        "cancel" => CanvasDialogAction::Cancel,
        _ => return,
    };
    EDITOR.with_borrow(|state| {
        let Some(WebSession { view, window, .. }) = state else {
            return;
        };
        APPLICATION.with_borrow(|app| {
            if let Some(app) = app {
                app.update(|cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        view.update(cx, |editor, cx| {
                            editor.canvas_dialog_action(action, window, cx);
                        });
                    });
                });
            }
        });
    });
}

fn host_toolbar_action(command: &str) {
    EDITOR.with_borrow(|state| {
        let Some(WebSession { host, .. }) = state else {
            return;
        };
        let editor = &host.editor;
        if !editor.ready() || editor.busy() || editor.modal().is_some() {
            return;
        }
        dismiss_host_action();
        match command {
            "request-complete" => editor.complete(),
            "request-project-download" => editor.save(),
            "request-png-download" => editor.export_png(),
            "request-png-copy" => prompt_clipboard(),
            _ => {}
        }
    });
}

#[wasm_bindgen]
pub fn browser_action(action: &str) {
    EDITOR.with_borrow(|state| {
        let Some(WebSession { host, .. }) = state else {
            if action == "recovery" && can_start_standalone() {
                spawn_local(async {
                    if let Err(error) = download_recovery_file().await {
                        startup_error(&error);
                    }
                });
            }
            return;
        };
        let editor = &host.editor;
        if editor.busy() {
            return;
        }
        match (action, editor.modal()) {
            ("dismiss-notice", _) => editor.dismiss_notice(),
            ("recovery", None) if editor.recovery_available() => editor.download_recovery(),
            ("save", None) if editor.ready() => editor.save(),
            ("png", None) if editor.hosted() && editor.ready() => editor.export_png(),
            ("copy", None) if editor.hosted() && editor.ready() => editor.copy_png(),
            ("host-copy", None) if host_toolbar_active() && editor.ready() => {
                dismiss_host_action();
                editor.copy_png();
            }
            ("host-png", None) if host_toolbar_active() && editor.ready() => {
                dismiss_host_action();
                editor.export_png();
            }
            ("dismiss-host-action", _) => dismiss_host_action(),
            ("close", Some(_)) => editor.close_modal(),
            ("replace", Some(EditorModal::ReplaceDocument)) => editor.accept_replacement(),
            ("cancel", Some(EditorModal::CancelIntegration)) => editor.cancel(),
            ("request-cancel", None) if editor.hosted() && editor.ready() => editor.show_cancel(),
            ("complete", None) if editor.hosted() && editor.ready() => editor.complete(),
            _ => {}
        }
    });
}

#[wasm_bindgen]
pub fn run() -> Result<(), JsValue> {
    if APPLICATION.with_borrow(Option::is_some) {
        return Err("이미 열린 편집기입니다.".into());
    }
    display_recovery("", can_start_standalone());
    gpui_kit::platform::web_init();
    let platform = Rc::new(WebPlatform::new_with_backend_and_font_fallback(
        false,
        WebBackendPreference::Auto,
        CanvasFontFallback::EmojiAndCjk,
    ));
    let app = Application::with_platform(platform);
    let handle = app.run_embedded(|cx| {
        gpui_kit::init(cx);
        nyatidraw_editor_gpui::install_overlay_surfaces(cx);
        for (index, (preset, more)) in CanvasDialog::presets().enumerate() {
            let [width, height] = preset.size;
            add_canvas_preset(index, preset.name, preset.ratio, width, height, more);
        }
        if let Err(error) = cx.text_system().add_fonts(vec![Cow::Borrowed(
            include_bytes!("../assets/IBMPlexSans-Regular.ttf").as_slice(),
        )]) {
            startup_error(&error.to_string());
            return;
        }
        let editor = Rc::new(BrowserEditor::new(Rc::new(schedule_refresh)));
        let host = Rc::new(WebHost {
            editor: editor.clone(),
            pen_scroll: PenScroll::default(),
        });
        let window_host = host.clone();
        let opened = gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| EditorView::new(window_host, window, cx))
        });
        spawn_local(async move {
            let (window_handle, view) = match opened.await {
                Ok(window) => window,
                Err(error) => return startup_error(&error.to_string()),
            };
            let host_toolbar = Closure::<dyn Fn(String)>::new(|command: String| {
                host_toolbar_action(&command);
            });
            install_host_toolbar(host_toolbar.as_ref().unchecked_ref());
            let scroll = host.pen_scroll.clone();
            let scroll_view = view.downgrade();
            let pen_scroll = Closure::<PenScrollRoute>::new(move |phase, id, x, y| {
                let at = gpui_kit::point(gpui_kit::px(x), gpui_kit::px(y));
                let result = match phase {
                    0 => return u8::from(scroll.begin(id, at)),
                    1 => scroll.update(id, at),
                    2 => scroll.end(id, at),
                    _ => return u8::from(scroll.cancel(id)),
                };
                match result {
                    PenScrollResult::Pass => 0,
                    PenScrollResult::Consumed => 1,
                    PenScrollResult::Scrolled => {
                        APPLICATION.with_borrow(|app| {
                            if let Some(app) = app {
                                app.update(|cx| {
                                    let _ = scroll_view.update(cx, |_, cx| cx.notify());
                                });
                            }
                        });
                        1
                    }
                    PenScrollResult::Tap => 2,
                }
            });
            install_pen_scroll(pen_scroll.as_ref());
            EDITOR.with_borrow_mut(|state| {
                *state = Some(WebSession {
                    host,
                    view,
                    window: window_handle,
                    _host_toolbar: host_toolbar,
                    _pen_scroll: pen_scroll,
                });
            });
            schedule_refresh();
            Box::pin(editor.initialize()).await;
        });
    });
    APPLICATION.with_borrow_mut(|app| *app = Some(handle));
    Ok(())
}
