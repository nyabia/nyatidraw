use super::*;
use crate::panels::AdjustmentMode;
use gpui_kit::assets::IconName;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Command {
    New,
    Open,
    Recent,
    Save,
    SaveAs,
    Import,
    CopyPng,
    Export,
    ExportSized,
    Sheet,
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    ClearLayer,
    Transform,
    Cancel,
    Canvas,
    SelectAll,
    Invert,
    Deselect,
    SelectAlpha,
    DeletePixels,
    Crop,
    NewLayer,
    DuplicateLayer,
    NewGroup,
    White,
    Hue,
    Brightness,
    Blur,
    Fit,
    Actual,
    ZoomOut,
    ZoomIn,
    ResetAngle,
    Mirror,
    Swap,
    Timeline,
    EnableAnimation,
    Playback,
    ResetDock,
    Settings,
}

pub(super) enum Target {
    File(FileAction),
    Dispatch(EditorCommand),
    Recent,
    Sized,
    Canvas,
    Settings,
    Adjustment(LayerId, AdjustmentMode),
    Timeline,
}

pub(super) struct Action {
    pub label: &'static str,
    pub icon: IconName,
    pub shortcut: &'static str,
    pub enabled: bool,
    pub selected: bool,
    pub target: Option<Target>,
}

impl Command {
    fn description(self, playing: bool) -> (&'static str, IconName, &'static str) {
        use Command::*;
        match self {
            New => ("새 그림", IconName::FilePlus, "Ctrl N"),
            Open => ("열기", IconName::FolderOpen, "Alt O"),
            Recent => ("최근 그림", IconName::Clock, ""),
            Save => ("저장", IconName::Save, "S"),
            SaveAs => ("다른 이름으로 저장", IconName::SaveAll, "Shift S"),
            Import => ("레이어로 가져오기", IconName::ImagePlus, ""),
            CopyPng => ("PNG로 복사", IconName::Copy, ""),
            Export => ("PNG 내보내기", IconName::Download, ""),
            ExportSized => ("PNG 크기 지정", IconName::Scaling, ""),
            Sheet => ("스프라이트 시트", IconName::Frame, ""),
            Undo => ("실행 취소", IconName::Undo2, "Z"),
            Redo => ("다시 실행", IconName::Redo2, "Shift Z"),
            Copy => ("선택 복사", IconName::Copy, "Ctrl C"),
            Cut => ("선택 오리기", IconName::Scissors, "Ctrl X"),
            Paste => ("붙여넣기", IconName::ClipboardPaste, "Ctrl V"),
            ClearLayer => ("레이어 비우기", IconName::SquareX, ""),
            Transform => ("변형", IconName::Scaling, ""),
            Cancel => ("취소", IconName::X, "Esc"),
            Canvas => ("캔버스 설정", IconName::Frame, ""),
            SelectAll => ("전체 선택", IconName::SquareDashed, "Ctrl A"),
            Invert => ("선택 반전", IconName::Contrast, "Ctrl Shift I"),
            Deselect => ("선택 해제", IconName::X, "Ctrl D"),
            SelectAlpha => ("레이어에서 선택", IconName::Scan, ""),
            DeletePixels => ("선택 픽셀 삭제", IconName::Trash, "Del"),
            Crop => ("선택 영역으로 자르기", IconName::Crop, ""),
            NewLayer => ("새 레이어", IconName::Plus, ""),
            DuplicateLayer => ("레이어 복제", IconName::Copy, ""),
            NewGroup => ("새 그룹", IconName::FolderPlus, ""),
            White => ("흰 배경 추가", IconName::SquarePlus, ""),
            Hue => ("색조·채도·명도", IconName::Palette, ""),
            Brightness => ("밝기·대비", IconName::Contrast, ""),
            Blur => ("블러", IconName::Droplets, ""),
            Fit => ("화면 맞춤", IconName::Maximize, ""),
            Actual => ("실제 픽셀 (1:1)", IconName::Focus, ""),
            ZoomOut => ("축소", IconName::Minus, ""),
            ZoomIn => ("확대", IconName::Plus, ""),
            ResetAngle => ("회전 초기화", IconName::RotateCcw, ""),
            Mirror => ("좌우 반전", IconName::FlipHorizontal2, ""),
            Swap => ("전경·배경색 교환", IconName::ArrowLeftRight, "X"),
            Timeline => ("타임라인", IconName::Film, ""),
            EnableAnimation => ("애니메이션 시작", IconName::Frame, ""),
            Playback => (
                if playing { "정지" } else { "재생" },
                if playing {
                    IconName::SquareStop
                } else {
                    IconName::Play
                },
                "",
            ),
            ResetDock => ("도킹 초기화", IconName::LayoutDashboard, ""),
            Settings => ("환경 설정", IconName::Settings, ""),
        }
    }

    fn target(self, view: &EditorView) -> Option<Target> {
        use Command::*;
        use EditorCommand::{Edit, History, Layer, Viewport};
        use Target::{Dispatch, File};
        let p = &view.projection;
        let edit = &p.edit;
        let busy = edit.busy || edit.transform.is_some() || edit.color_adjustment.is_some();
        let idle = !busy && !p.animation.playing;
        let image = !matches!(p.raster_target, Some(RasterEditTarget::Mask { .. }));
        let selected = image && idle && edit.has_selection && edit.selected_pixels > 0;
        let active = p.active_layer;
        let editable = || {
            idle && image
                && active.is_some_and(|id| {
                    p.layers
                        .iter()
                        .any(|l| l.id == LayerTreeNodeId::Raster(id) && !l.locked)
                })
        };
        let playing = p.animation.playing;
        let frames = !p.animation.frames.is_empty();
        let (target, allowed) = match self {
            New => (File(FileAction::New(view.host.new_canvas_spec())), !busy),
            Open => (File(FileAction::Open), !busy),
            Recent => (
                Target::Recent,
                !busy && view.host.can_file(FileAction::Open),
            ),
            Save => (File(FileAction::Save), !busy),
            SaveAs => (File(FileAction::SaveAs), !busy),
            Import => (File(FileAction::ImportLayer), idle),
            CopyPng => (File(FileAction::CopyPng), !busy),
            Export => (File(FileAction::ExportPng), !busy),
            ExportSized => (Target::Sized, idle),
            Sheet => (File(FileAction::ExportSpriteSheet), !busy),
            Undo => (
                Dispatch(History(HistoryCommand::Undo)),
                idle && (p.history.entries.len() > 1 || p.history.has_older_entries),
            ),
            Redo => (
                Dispatch(History(HistoryCommand::Redo)),
                idle && (!p.history.redo_branches.is_empty()
                    || p.history.redo_page_after.is_some()),
            ),
            Copy => (Dispatch(Edit(EditCommand::CopySelection)), selected),
            Cut => (Dispatch(Edit(EditCommand::CutSelection)), selected),
            Paste => (Dispatch(Edit(EditCommand::PasteSelection)), idle && image),
            ClearLayer => (Dispatch(Edit(EditCommand::ClearActiveLayer)), editable()),
            Transform => (
                Dispatch(Edit(EditCommand::FreeTransform(TransformCommand::Begin))),
                nyatidraw_editor_ui::can_begin_transform(p),
            ),
            Cancel => (
                Dispatch(if edit.color_adjustment.is_some() {
                    Edit(EditCommand::ColorAdjustment(ColorAdjustmentCommand::Cancel))
                } else {
                    EditorCommand::Tool(ToolCommand::CancelGesture)
                }),
                edit.can_cancel || (idle && edit.has_selection),
            ),
            Canvas => (Target::Canvas, idle),
            SelectAll => (Dispatch(Edit(EditCommand::SelectAll)), idle),
            Invert => (
                Dispatch(Edit(EditCommand::InvertSelection)),
                idle && edit.has_selection,
            ),
            Deselect => (
                Dispatch(Edit(EditCommand::ClearSelection)),
                idle && edit.has_selection,
            ),
            SelectAlpha => (
                Dispatch(Edit(EditCommand::SelectLayerAlpha)),
                idle && image && active.is_some(),
            ),
            DeletePixels => (
                Dispatch(Edit(EditCommand::DeleteSelectedPixels)),
                selected && editable(),
            ),
            Crop => (Dispatch(Edit(EditCommand::CropPageToSelection)), selected),
            NewLayer => (Dispatch(Layer(LayerCommand::AddRaster)), idle),
            DuplicateLayer => (
                Dispatch(Layer(LayerCommand::DuplicateRaster(active?))),
                idle,
            ),
            NewGroup => (Dispatch(Layer(LayerCommand::AddGroup)), idle),
            White => (Dispatch(Layer(LayerCommand::AddWhiteBackground)), idle),
            Hue => (Target::Adjustment(active?, AdjustmentMode::Hue), editable()),
            Brightness => (
                Target::Adjustment(active?, AdjustmentMode::Brightness),
                editable(),
            ),
            Blur => (
                Target::Adjustment(active?, AdjustmentMode::Blur),
                editable(),
            ),
            Fit => (Dispatch(Viewport(ViewportCommand::FitDocument)), true),
            Actual => (Dispatch(Viewport(ViewportCommand::ActualPixels)), true),
            ZoomOut => (Dispatch(Viewport(ViewportCommand::ZoomSteps(-1))), true),
            ZoomIn => (Dispatch(Viewport(ViewportCommand::ZoomSteps(1))), true),
            ResetAngle => (Dispatch(Viewport(ViewportCommand::ResetRotation)), true),
            Mirror => (
                Dispatch(Viewport(ViewportCommand::ToggleMirrorHorizontal)),
                true,
            ),
            Swap => (Dispatch(EditorCommand::Tool(ToolCommand::SwapColors)), true),
            Timeline => (Target::Timeline, true),
            EnableAnimation => (
                Dispatch(EditorCommand::Animation(AnimationCommand::Enable)),
                idle && !frames,
            ),
            Playback => (
                Dispatch(EditorCommand::Animation(if playing {
                    AnimationCommand::Stop
                } else {
                    AnimationCommand::Play
                })),
                !busy && frames,
            ),
            ResetDock => (
                Dispatch(EditorCommand::Dock(DockCommand::ResetToSafeDefault)),
                true,
            ),
            Settings => (Target::Settings, !busy),
        };
        if !allowed {
            return None;
        }
        let supported = match &target {
            File(f) => view.host.can_file(*f),
            Dispatch(cmd) => view.host.supports_command(cmd),
            Target::Adjustment(layer, _) => {
                view.host
                    .supports_command(&Edit(EditCommand::ColorAdjustment(
                        ColorAdjustmentCommand::BeginLayer(*layer),
                    )))
            }
            _ => true,
        };
        supported.then_some(target)
    }

    pub(super) fn resolve(self, view: &EditorView) -> Action {
        let (label, icon, shortcut) = self.description(view.projection.animation.playing);
        let target = self.target(view);
        let enabled = target.is_some();
        let p = &view.projection;
        use Command::*;
        let selected = match self {
            Mirror => p.viewport.mirrored_horizontal,
            Timeline => view.timeline_visible(),
            Hue => view.adjusting(AdjustmentMode::Hue),
            Brightness => view.adjusting(AdjustmentMode::Brightness),
            Blur => view.adjusting(AdjustmentMode::Blur),
            _ => false,
        };
        Action {
            label,
            icon,
            shortcut,
            target,
            enabled,
            selected,
        }
    }

    pub(super) fn available_in(self, view: &EditorView) -> bool {
        !view.host.outlink_session()
            || !matches!(self, Self::Open | Self::New | Self::SaveAs | Self::Recent)
    }
}
