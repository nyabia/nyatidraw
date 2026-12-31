#[cfg(not(target_os = "linux"))]
pub(crate) mod backdrop;
mod close;

use std::{
    cell::{Cell, RefCell},
    path::Path,
    process::{Command, Stdio},
    rc::Rc,
    sync::Arc,
};

#[cfg(not(target_os = "linux"))]
use gpui_kit::Pixels;
use gpui_kit::{
    AnyElement, App, AppContext as _, AsyncApp, Bounds, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions, px, size,
};
#[cfg(windows)]
use gpui_kit::{
    InteractiveElement as _, IntoElement as _, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, canvas, div,
};
use nyatidraw_api::{
    CanvasSpec, EditCommand, EditorCommand, LayerId, ProjectCommand, Revision, TransformCommand,
    TransformScaleMode, UiProjection,
};
use nyatidraw_editor_gpui::{EditorHost, EditorView, FileAction, PenScroll};
use nyatidraw_editor_ui::layout_store::PanelHeights;
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
#[cfg(windows)]
use std::os::windows::process::CommandExt as _;
#[cfg(windows)]
use windows::Win32::{Foundation::HWND, System::Threading::DETACHED_PROCESS};

use crate::{
    desktop_canvas::DesktopCanvasHandle,
    live_ink::{CloseStatus, LiveInkBridge},
    palette_preferences::{PalettePreferences, Pins},
};

pub(crate) const NEW_CANVAS_SPEC_ENV: &str = "NAYATI_NEW_CANVAS_SPEC";

pub(crate) fn launch() -> Result<(), String> {
    let error = Rc::new(RefCell::new(None));
    let launch_error = error.clone();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        #[cfg(not(target_os = "linux"))]
        nyatidraw_editor_gpui::install_overlay_surfaces(cx);
        let live_ink = LiveInkBridge::with_capacity(512, LayerId(1));
        crate::mcp::start_visible_session(&live_ink);
        #[cfg(windows)]
        crate::updates::initialize(live_ink.clone());
        let legacy_heights = live_ink.enable_layout_persistence();
        let display_id = pointer_display(cx);
        let options = WindowOptions {
            display_id,
            window_bounds: Some(WindowBounds::Maximized(Bounds::centered(
                display_id,
                size(px(1280.), px(800.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("NyatiDraw".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let startup_error = launch_error.clone();
        let opened = cx.open_window(options, move |window, cx| {
            let host = DesktopHost::new(window, cx, live_ink, legacy_heights);
            let content: gpui_kit::AnyView = match host {
                Ok(host) => Rc::new(host).start(window, cx).into(),
                Err(reason) => {
                    *startup_error.borrow_mut() = Some(reason);
                    cx.new(|_| gpui_kit::Empty).into()
                }
            };
            cx.new(|cx| gpui_kit::base::Root::new(content, window, cx))
        });
        cx.spawn(async move |cx| {
            if let Err(error) = opened.await {
                launch_error
                    .borrow_mut()
                    .get_or_insert_with(|| error.to_string());
            }
            if launch_error.borrow().is_some() {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
    error.take().map_or(Ok(()), Err)
}

#[cfg(unix)]
fn pointer_display(_: &App) -> Option<gpui_kit::DisplayId> {
    None
}

#[cfg(windows)]
fn pointer_display(cx: &App) -> Option<gpui_kit::DisplayId> {
    use windows::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint},
        UI::WindowsAndMessaging::GetCursorPos,
    };
    let mut cursor = POINT::default();
    // SAFETY: cursor is writable storage and MonitorFromPoint accepts any screen point.
    unsafe {
        GetCursorPos(&raw mut cursor).ok()?;
    }
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_invalid() {
        return None;
    }
    let id = gpui_kit::DisplayId::new(monitor.0 as u64);
    cx.displays()
        .iter()
        .any(|display| display.id() == id)
        .then_some(id)
}

#[cfg(not(target_os = "linux"))]
#[derive(PartialEq)]
struct OverlayClip {
    width: i32,
    height: i32,
    holes: Vec<[i32; 4]>,
}

struct DesktopHost {
    ink: LiveInkBridge,
    canvas: DesktopCanvasHandle,
    #[cfg(windows)]
    geometry: Rc<Cell<Option<[f64; 5]>>>,
    #[cfg(windows)]
    visible: Rc<Cell<bool>>,
    #[cfg(not(target_os = "linux"))]
    overlay_clip: RefCell<Option<OverlayClip>>,
    #[cfg(windows)]
    backdrop: Rc<RefCell<backdrop::Backdrop>>,
    link: RefCell<Option<Arc<crate::outlink::Link>>>,
    close: RefCell<Option<close::CloseScreen>>,
    dialog: rfd::AsyncFileDialog,
    dialog_open: Rc<Cell<bool>>,
    app: AsyncApp,
    palette: PalettePreferences,
    pins: Cell<Pins>,
    legacy_heights: Cell<Option<PanelHeights>>,
}

impl DesktopHost {
    fn new(
        window: &Window,
        cx: &App,
        ink: LiveInkBridge,
        legacy_heights: Option<PanelHeights>,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        let canvas = {
            let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window)
                .map_err(|e| e.to_string())?
                .as_raw()
            else {
                return Err("GPUI did not supply a Win32 window".into());
            };
            let parent = HWND(handle.hwnd.get() as *mut _);
            DesktopCanvasHandle::create(parent, &ink)?
        };
        #[cfg(unix)]
        let canvas = DesktopCanvasHandle::create(&ink, window, cx)?;
        let notify_ink = ink.clone();
        let (palette, pins) = PalettePreferences::open(Arc::new(move || notify_ink.notify_ui()));
        Ok(Self {
            legacy_heights: Cell::new(legacy_heights),
            ink,
            canvas,
            #[cfg(windows)]
            geometry: Rc::default(),
            #[cfg(windows)]
            visible: Rc::new(Cell::new(true)),
            #[cfg(not(target_os = "linux"))]
            overlay_clip: RefCell::default(),
            #[cfg(windows)]
            backdrop: Rc::default(),
            close: RefCell::default(),
            dialog: rfd::AsyncFileDialog::new().set_parent(window),
            dialog_open: Rc::default(),
            app: cx.to_async(),
            link: RefCell::default(),
            palette,
            pins: Cell::new(pins),
        })
    }

    fn start(self: Rc<Self>, window: &mut Window, cx: &mut App) -> Entity<EditorView> {
        let (sender, receiver) = async_channel::bounded(1);
        self.ink.set_ui_notifier(Arc::new(move || {
            let _ = sender.try_send(());
        }));
        let editor = cx.new(|cx| EditorView::new(self.clone(), window, cx));
        let weak_editor = editor.downgrade();
        cx.spawn(async move |cx| {
            while receiver.recv().await.is_ok() {
                if weak_editor.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        #[cfg(windows)]
        self.canvas.start_render_worker();
        #[cfg(unix)]
        self.canvas.install_close_handler(window, cx);
        println!("desktop-shell event=gpui-editor-ready");
        editor
    }

    #[cfg(unix)]
    fn paste_image(&self, revision: Revision) -> Result<(), String> {
        if self.dialog_open.replace(true) {
            return Err("진행 중인 가져오기를 먼저 마쳐주세요.".into());
        }
        let busy = self.dialog_open.clone();
        let ink = self.ink.clone();
        let canvas = self.canvas.clone();
        let epoch = ink.project_epoch();
        self.app
            .spawn(async move |cx| {
                let result = async {
                    let clipboard = cx
                        .update(|cx| cx.read_from_clipboard_async())
                        .await
                        .map_err(|_| "시스템 클립보드를 읽지 못했습니다.")?
                        .ok_or("클립보드에 그림이 없습니다.")?;
                    let import = cx
                        .background_executor()
                        .spawn(
                            async move { crate::image_import::decode_clipboard(clipboard, epoch) },
                        )
                        .await?;
                    if ink.is_closing() || epoch != ink.project_epoch() {
                        return Err("그림이 바뀌어 붙여넣기를 취소했습니다.".into());
                    }
                    let command =
                        EditCommand::FreeTransform(TransformCommand::ImportRaster(import));
                    ink.push_editor_command(revision, EditorCommand::Edit(command))
                        .map_err(|_| "캔버스가 처리 중입니다. 다시 시도하세요.")?;
                    canvas.wake_for_command();
                    Ok::<(), String>(())
                }
                .await;
                busy.set(false);
                if let Err(error) = result {
                    ink.publish_activation_notice(error);
                }
            })
            .detach();
        Ok(())
    }

    fn select_file(&self, action: FileAction) -> Result<(), String> {
        if self.dialog_open.replace(true) {
            return Err("파일 선택 창이 열려 있습니다.".into());
        }
        let busy = self.dialog_open.clone();
        let dialog = self.dialog.clone();
        let canvas = self.canvas.clone();
        let ink = self.ink.clone();
        let epoch = ink.project_epoch();
        self.app
            .spawn(async move |cx| {
                let file = select_path(dialog, action).await;
                let result = async {
                    let Some(file) = file else {
                        return Ok(());
                    };
                    let mut path = file.path().to_owned();
                    if ink.is_closing()
                        || (action != FileAction::Open && epoch != ink.project_epoch())
                    {
                        return Err("그림이 바뀌어 파일 작업을 취소했습니다.".to_owned());
                    }
                    match action {
                        FileAction::Open => launch_drawing(&path, None),
                        FileAction::SaveAs => {
                            if path.extension().is_none() {
                                path.set_extension("ntdr");
                            }
                            if !path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("ntdr"))
                                || path.exists()
                                || path.with_extension("png").exists()
                            {
                                return Err("새 .ntdr 파일 이름을 선택해주세요.".into());
                            }
                            canvas.save_as(path)
                        }
                        FileAction::ExportPng | FileAction::ExportSizedPng(_) => {
                            if path.extension().is_none() {
                                path.set_extension("png");
                            }
                            crate::scaled_export::validate_target(&path)?;
                            let dimensions = ink.protocol_snapshot().0.canvas;
                            let size = if let FileAction::ExportSizedPng(size) = action {
                                size
                            } else {
                                [dimensions.width_px, dimensions.height_px]
                            };
                            send(
                                &ink,
                                EditorCommand::Project(ProjectCommand::ExportScaledPng {
                                    path,
                                    size,
                                    project_epoch: epoch,
                                }),
                            )
                        }
                        FileAction::ExportSpriteSheet => {
                            let directory = path.with_extension("frames");
                            crate::sprite_export::validate_target(&directory)?;
                            send(
                                &ink,
                                EditorCommand::Project(ProjectCommand::ExportSpriteSheet {
                                    directory,
                                    columns: None,
                                    project_epoch: epoch,
                                }),
                            )
                        }
                        FileAction::ImportLayer => {
                            let import = cx
                                .background_executor()
                                .spawn(
                                    async move { crate::image_import::decode_import(&path, epoch) },
                                )
                                .await?;
                            if epoch != ink.project_epoch() || ink.is_closing() {
                                return Err("그림이 바뀌어 이미지 가져오기를 취소했습니다.".into());
                            }
                            send(
                                &ink,
                                EditorCommand::Edit(EditCommand::FreeTransform(
                                    TransformCommand::ImportRaster(import),
                                )),
                            )
                        }
                        _ => unreachable!(),
                    }
                }
                .await;
                busy.set(false);
                if let Err(reason) = result {
                    ink.publish_activation_notice(reason);
                }
            })
            .detach();
        Ok(())
    }
}

fn launch_drawing(path: &Path, new_canvas: Option<CanvasSpec>) -> Result<(), String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("NyatiDraw 실행 파일을 찾지 못했습니다: {error}"))?;
    let mut command = Command::new(executable);
    #[cfg(windows)]
    command.creation_flags(DETACHED_PROCESS.0);
    command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(canvas) = new_canvas {
        command.env(
            NEW_CANVAS_SPEC_ENV,
            format!(
                "{},{},{}",
                canvas.width_px, canvas.height_px, canvas.pixels_per_inch,
            ),
        );
    } else {
        command.env_remove(NEW_CANVAS_SPEC_ENV);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("새 창에서 {} 열기 실패: {error}", path.display()))
}

fn new_drawing(canvas: CanvasSpec) -> Result<(), String> {
    let pixels = u64::from(canvas.width_px) * u64::from(canvas.height_px);
    let edge_limit = wgpu::Limits::default().max_texture_dimension_2d;
    if canvas.validate().is_err()
        || canvas.width_px > edge_limit
        || canvas.height_px > edge_limit
        || pixels > nyatidraw_tiles::MAX_FLATTENED_PIXELS
    {
        return Err("새 그림 크기가 출력 한도를 넘거나 잘못되었습니다.".into());
    }
    let path = crate::sketchbook::reserve_new_drawing()?;
    launch_drawing(&path, Some(canvas))
}

async fn select_path(dialog: rfd::AsyncFileDialog, action: FileAction) -> Option<rfd::FileHandle> {
    match action {
        FileAction::Open => {
            dialog
                .set_title("그림 열기")
                .add_filter("그림 / 프로젝트", &["png", "ntdr"])
                .pick_file()
                .await
        }
        FileAction::SaveAs => {
            dialog
                .set_title("다른 이름으로 저장")
                .add_filter("NyatiDraw 프로젝트", &["ntdr"])
                .set_file_name("새 그림.ntdr")
                .save_file()
                .await
        }
        FileAction::ExportPng | FileAction::ExportSizedPng(_) => {
            dialog
                .set_title("PNG 내보내기")
                .add_filter("PNG 이미지", &["png"])
                .set_file_name("그림.png")
                .save_file()
                .await
        }
        FileAction::ExportSpriteSheet => {
            dialog
                .set_title("스프라이트 시트 내보내기")
                .set_file_name("그림.frames")
                .save_file()
                .await
        }
        FileAction::ImportLayer => {
            dialog
                .set_title("PNG를 레이어로 가져오기")
                .add_filter("PNG 이미지", &["png"])
                .pick_file()
                .await
        }
        _ => unreachable!("only dialog actions are scheduled"),
    }
}

fn send(ink: &LiveInkBridge, command: EditorCommand) -> Result<(), String> {
    ink.push_ui_editor_command(command)
        .map(|_| ())
        .map_err(|_| "캔버스가 처리 중입니다. 잠시 후 다시 시도하세요.".into())
}

impl EditorHost for DesktopHost {
    fn supports_outlink(&self) -> bool {
        true
    }

    fn start_outlink(&self) -> Result<(), String> {
        if self.dialog_open.get() {
            return Err("파일 선택을 먼저 마쳐주세요.".into());
        }
        let link = Arc::new(crate::outlink::Link::default());
        self.canvas.outlink(link.clone())?;
        *self.link.borrow_mut() = Some(link);
        Ok(())
    }

    fn change_outlink_port(&self, port: u16) -> Result<(), String> {
        let link = self.link.borrow();
        link.as_ref()
            .ok_or("Outlink 연결이 종료되었습니다.")?
            .change_port(port);
        Ok(())
    }

    fn finish_outlink(&self) -> Result<(), String> {
        if let Some(link) = self.link.borrow().as_ref() {
            link.stop();
        }
        Ok(())
    }

    fn outlink_view(&self) -> Option<nyatidraw_editor_gpui::OutlinkView> {
        if !self.ink.is_saving_as() {
            self.link.borrow_mut().take();
        }
        self.link.borrow().as_ref().map(|link| link.view())
    }
    #[cfg(windows)]
    fn update_control(&self) -> Option<AnyElement> {
        use crate::updates::Status;
        use gpui_kit::component::{Disableable, Sizable, button::Button};

        let status = crate::updates::status();
        let (label, detail) = match &status {
            Status::Development => return None,
            Status::Checking => ("업데이트 확인 중", None),
            Status::Downloading => ("업데이트 받는 중", None),
            Status::Current(version) => ("업데이트 확인", Some(version)),
            Status::Ready(version) => ("저장 후 업데이트 및 재시작", Some(version)),
            Status::Failed(error) => ("업데이트 재시도", Some(error)),
        };
        let ready = matches!(status, Status::Ready(_));
        let control = self.canvas.clone();
        let button = Button::new("desktop-updates")
            .small()
            .compact()
            .flex_shrink_0()
            .label(label)
            .tooltip(detail.map_or_else(|| label.to_owned(), |value| format!("{label} · {value}")))
            .disabled(matches!(status, Status::Checking | Status::Downloading))
            .on_click(move |_, _, _| {
                if ready && matches!(crate::updates::status(), Status::Ready(_)) {
                    control.request_close();
                } else if !ready {
                    crate::updates::check();
                }
            });
        Some(button.into_any_element())
    }

    fn brush_preview(
        &self,
        projection: &UiProjection,
        curve: Option<nyatidraw_input::PressurePreset>,
        cx: &mut App,
    ) -> Option<nyatidraw_editor_gpui::PreviewTask> {
        let device = self.ink.sample_device()?;
        let sample = nyatidraw_editor_ui::brush_preview::prepare(
            crate::native_canvas::preset_for_ui_preview(projection),
            projection,
            curve,
        );
        Some(
            cx.background_executor()
                .spawn(async move { device.render(&sample) }),
        )
    }
    fn recent_projects(&self) -> Vec<String> {
        crate::recent_projects::list()
            .unwrap_or_default()
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }

    fn open_recent(&self, label: &str) -> Result<(), String> {
        let mut matches = crate::recent_projects::list()?
            .into_iter()
            .filter(|path| path.to_string_lossy() == label);
        let path = matches.next().ok_or("최근 파일 목록이 바뀌었습니다.")?;
        if matches.next().is_some() {
            return Err("이름이 같은 경로가 있습니다. 파일 열기를 사용해주세요.".into());
        }
        launch_drawing(&path, None)
    }

    fn pen_scroll(&self) -> &PenScroll {
        self.canvas.pen_scroll()
    }
    fn input_mode(&self) -> nyatidraw_input::CanvasInputMode {
        self.ink.canvas_input_mode()
    }
    fn set_input_mode(&self, mode: nyatidraw_input::CanvasInputMode) -> Result<(), String> {
        self.ink.set_canvas_input_mode(mode)
    }
    fn transform_scale_mode(&self) -> TransformScaleMode {
        self.ink.transform_scale_mode()
    }
    fn set_transform_scale_mode(&self, mode: TransformScaleMode) {
        self.ink.set_transform_scale_mode(mode);
    }
    fn pressure_preset(&self) -> nyatidraw_input::PressurePreset {
        self.ink.pressure_preset()
    }
    fn set_pressure_preset(&self, preset: nyatidraw_input::PressurePreset) -> Result<(), String> {
        self.ink.set_pressure_preset(preset)
    }
    fn appearance(&self) -> nyatidraw_editor_ui::workspace_appearance::WorkspaceAppearance {
        let current = self.ink.workspace_appearance();
        nyatidraw_editor_ui::workspace_appearance::WorkspaceAppearance {
            checkerboard: current.checkerboard,
            solid_rgb: current.solid_rgb,
        }
    }
    fn set_appearance(
        &self,
        appearance: nyatidraw_editor_ui::workspace_appearance::WorkspaceAppearance,
    ) {
        let mut native = self.ink.workspace_appearance();
        native.checkerboard = appearance.checkerboard;
        native.solid_rgb = appearance.solid_rgb;
        self.ink.set_workspace_appearance(native);
        #[cfg(windows)]
        self.backdrop.borrow_mut().invalidate();
    }
    fn canvas_edge_limit(&self) -> Option<u32> {
        Some(wgpu::Limits::default().max_texture_dimension_2d)
    }
    fn snapshot(&self) -> UiProjection {
        self.ink.protocol_snapshot().0
    }
    fn view_update(&self) -> (UiProjection, Option<nyatidraw_api::CommandRejectReason>) {
        self.ink.view_update()
    }
    fn project_epoch(&self) -> u64 {
        self.ink.project_epoch()
    }
    fn layer_thumbnails(&self) -> nyatidraw_editor_ui::preview::LayerThumbnailSnapshot {
        self.ink.layer_thumbnail_snapshot()
    }

    fn frame_thumbnails(&self) -> nyatidraw_editor_ui::preview::FrameThumbnailSnapshot {
        self.ink.frame_thumbnail_snapshot()
    }

    fn request_frame_thumbnails(&self, frames: &[nyatidraw_api::FrameId]) {
        self.ink.request_frame_thumbnails(frames);
    }

    fn dispatch(&self, based_on: Revision, command: EditorCommand) -> Result<(), String> {
        #[cfg(unix)]
        if command == EditorCommand::Edit(EditCommand::PasteSelection) {
            return self.paste_image(based_on);
        }
        self.ink
            .push_editor_command(based_on, command)
            .map(|_| ())
            .map_err(|_| "캔버스가 처리 중입니다. 잠시 후 다시 시도하세요.".to_owned())
    }

    fn picker_label(&self) -> Option<String> {
        let sample = self.ink.picker_snapshot()?;
        Some(if let Some(error) = sample.error {
            format!("스포이트 · {error}")
        } else if sample.pending {
            "스포이트 · 색을 읽는 중…".to_owned()
        } else {
            match sample.frame?.candidate {
                Some([r, g, b, _]) => format!("스포이트 · #{r:02X}{g:02X}{b:02X}"),
                None => "스포이트 · 투명 · 현재 색 유지".to_owned(),
            }
        })
    }
    fn file_status(&self) -> Option<(String, bool)> {
        use crate::live_ink::ExportStatus;
        let (label, retry) = match self.ink.export_status_snapshot() {
            ExportStatus::Idle => ("", false),
            ExportStatus::Waiting { .. } => ("PNG 저장 대기", false),
            ExportStatus::Queued { .. } => ("PNG 대기", false),
            ExportStatus::Running { .. } => ("PNG 저장 중", false),
            ExportStatus::Current { .. } if self.ink.png_outdated() => ("", false),
            ExportStatus::Current { .. } => ("PNG 저장됨", false),
            ExportStatus::Failed { .. } => ("PNG 실패", true),
        };
        Some((
            if self.ink.is_saving_as() {
                format!("다른 이름으로 저장 중… {label}")
            } else {
                label.to_owned()
            },
            retry,
        ))
    }
    fn begin_tracked_command(
        &self,
        revision: Revision,
        command: EditorCommand,
    ) -> Result<Option<u128>, String> {
        let id = self
            .ink
            .push_tracked_command(revision, command)
            .map_err(|_| "캔버스가 처리 중입니다. 잠시 후 다시 시도하세요.".to_owned())?;
        self.canvas.wake_for_command();
        Ok(Some(id.0))
    }
    fn take_command_result(&self, id: u128) -> Option<Result<(), String>> {
        self.ink.take_command_receipt(id)
    }

    fn abandon_command_result(&self, id: u128) {
        self.ink.abandon_command_receipt(id);
    }

    fn take_legacy_panel_heights(&self) -> Option<PanelHeights> {
        self.legacy_heights.take()
    }

    fn supports_command(&self, command: &EditorCommand) -> bool {
        use nyatidraw_api::HistoryCommand;
        #[cfg(unix)]
        {
            use nyatidraw_api::EditCommand::{CopySelection, CutSelection};
            if matches!(command, EditorCommand::Edit(CopySelection | CutSelection)) {
                return false;
            }
        }
        let EditorCommand::History(command @ (HistoryCommand::Undo | HistoryCommand::Redo)) =
            command
        else {
            return true;
        };
        let history = self.ink.protocol_snapshot().0.history;
        if *command == HistoryCommand::Undo {
            history.entries.len() > 1 || history.has_older_entries
        } else {
            !history.redo_branches.is_empty() || history.redo_page_after.is_some()
        }
    }

    fn palette_pins(&self) -> Pins {
        self.pins.get()
    }

    fn save_palette_pins(&self, pins: Pins) -> Result<(), String> {
        self.palette.save(pins)?;
        self.pins.set(pins);
        Ok(())
    }

    fn close_screen(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        #[cfg(unix)]
        if self.ink.close_status() == CloseStatus::Ready && self.canvas.renderer_stopped() {
            window.defer(cx, |window, _| window.remove_window());
        }
        self.render_close_screen(window, cx)
    }

    #[cfg(windows)]
    fn canvas(&self, _: &mut Window, _: &mut App) -> AnyElement {
        let control = self.canvas.clone();
        let geometry = self.geometry.clone();
        let visible = self.visible.clone();
        let backdrop = self.backdrop.clone();
        let ink = self.ink.clone();
        let mut area = div().size_full().flex().flex_col();
        if self.ink.workspace_failed()
            && let nyatidraw_api::WorkspaceProjection::Error { summary } =
                self.ink.protocol_snapshot().0.workspace
        {
            area = area.child(
                div()
                    .id("desktop-workspace-error")
                    .role(gpui_kit::Role::Alert)
                    .child(summary),
            );
        }
        area.children(
            self.ink
                .activation_notice_snapshot()
                .or_else(|| self.palette.notice())
                .or_else(|| self.ink.layout_notice())
                .map(|message| div().child(message)),
        )
        .child(
            canvas(
                move |bounds, window, cx| {
                    if !visible.get() {
                        return backdrop
                            .borrow_mut()
                            .prepaint(bounds, &control, &ink, window, cx);
                    }
                    backdrop.borrow_mut().clear(window, cx);
                    let rect = [
                        f64::from(f32::from(bounds.origin.x)),
                        f64::from(f32::from(bounds.origin.y)),
                        f64::from(f32::from(bounds.size.width)),
                        f64::from(f32::from(bounds.size.height)),
                        f64::from(window.scale_factor()),
                    ];
                    if geometry.replace(Some(rect)) != Some(rect) {
                        control.set_geometry(rect[0], rect[1], rect[2], rect[3], rect[4]);
                    }
                    None
                },
                backdrop::paint,
            )
            .w_full()
            .flex_1(),
        )
        .into_any_element()
    }

    #[cfg(windows)]
    fn document_canvas_visible(&self, visible: bool) {
        if self.visible.replace(visible) && !visible {
            self.geometry.set(None);
            self.canvas.hide_for_overlay();
        }
    }

    fn document_canvas_dock_drag(&self, active: bool) {
        self.canvas.set_dock_drag(active);
    }

    #[cfg(windows)]
    fn clips_live_overlays(&self) -> bool {
        true
    }

    #[cfg(target_os = "linux")]
    fn menus_over_live_canvas(&self) -> bool {
        true
    }

    #[cfg(target_os = "macos")]
    fn clips_live_overlays(&self) -> bool {
        self.canvas.clips_live_overlays()
    }

    #[cfg(not(target_os = "linux"))]
    #[allow(clippy::cast_possible_truncation)]
    fn overlay_surface_bounds(&self, _: &Window, bounds: &[Bounds<Pixels>]) {
        if !self.clips_live_overlays() {
            return;
        }
        #[cfg(windows)]
        let geometry = self.geometry.get();
        #[cfg(unix)]
        let geometry = self.canvas.overlay_geometry();
        let clip = geometry.and_then(|[x, y, width, height, scale]| {
            let x = (x * scale).round();
            let y = (y * scale).round();
            let width = ((width * scale).round() as i32).max(1);
            let height = ((height * scale).round() as i32).max(1);
            let mut holes: Vec<_> = bounds
                .iter()
                .filter_map(|bounds| {
                    let end = bounds.bottom_right();
                    let physical = |v: Pixels| f64::from(f32::from(v)) * scale;
                    let left = ((physical(bounds.origin.x) - x).floor() as i32).clamp(0, width);
                    let top = ((physical(bounds.origin.y) - y).floor() as i32).clamp(0, height);
                    let right = ((physical(end.x) - x).ceil() as i32).clamp(0, width);
                    let bottom = ((physical(end.y) - y).ceil() as i32).clamp(0, height);
                    (left < right && top < bottom).then_some([left, top, right, bottom])
                })
                .collect();
            holes.sort_unstable();
            holes.dedup();
            (!holes.is_empty()).then_some(OverlayClip {
                width,
                height,
                holes,
            })
        });
        if *self.overlay_clip.borrow() != clip {
            if self.canvas.set_overlay_clip(
                clip.as_ref()
                    .map(|region| (region.width, region.height, region.holes.as_slice())),
            ) {
                *self.overlay_clip.borrow_mut() = clip;
            } else {
                eprintln!("desktop-shell event=canvas-overlay-clip-failed");
            }
        }
    }

    #[cfg(windows)]
    #[allow(clippy::cast_possible_truncation)]
    fn protected_touch_bounds(&self, window: &Window, bounds: &[Bounds<Pixels>]) {
        let scale = f64::from(window.scale_factor());
        let physical = bounds
            .iter()
            .map(|bounds| {
                let end = bounds.bottom_right();
                // Integer client points are >= the leading edge and < the trailing edge.
                [bounds.origin.x, bounds.origin.y, end.x, end.y]
                    .map(|edge| (f64::from(f32::from(edge)) * scale).ceil() as i32)
            })
            .collect();
        self.canvas.set_protected_touch_bounds(physical);
    }

    #[cfg(unix)]
    fn canvas(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        self.canvas.element(window, cx)
    }
    #[cfg(unix)]
    fn can_file(&self, action: FileAction) -> bool {
        action != FileAction::CopyPng
    }
    #[cfg(unix)]
    fn document_canvas_visible(&self, visible: bool) {
        self.canvas.set_visible(visible);
    }

    fn navigator_quad(&self) -> Option<[[i32; 2]; 4]> {
        self.ink
            .navigator_snapshot()
            .viewport
            .map(|viewport| viewport.quad_page_10k)
    }

    fn navigator_revision(&self) -> Option<(u64, u64)> {
        let revision = self.ink.navigator_snapshot().revision;
        (revision != 0).then(|| (self.ink.project_epoch(), revision))
    }

    fn panel_preview(
        &self,
        sample: nyatidraw_api::PanelSample,
        cx: &mut App,
    ) -> Option<nyatidraw_editor_gpui::PreviewTask> {
        let (tx, rx) = async_channel::bounded(1);
        self.ink.request_panel(sample, tx);
        Some(cx.background_executor().spawn(async move {
            let plane = rx.recv().await.map_err(|e| e.to_string())??;
            let result = plane.resolve().map_err(|e| format!("{e:?}"))?;
            Ok((result.width, result.height, result.pixels))
        }))
    }

    fn file_action(&self, action: FileAction) -> Result<(), String> {
        match action {
            FileAction::New(canvas) => new_drawing(canvas),
            FileAction::Save => send(&self.ink, EditorCommand::Project(ProjectCommand::Save)),
            FileAction::CopyPng => send(&self.ink, EditorCommand::Project(ProjectCommand::CopyPng)),
            other => self.select_file(other),
        }
    }
}
