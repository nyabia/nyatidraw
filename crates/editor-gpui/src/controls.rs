use super::EditorView;
use crate::theme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    assets::IconName,
    component::{
        Disableable, Selectable, Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};
use nyatidraw_api::{EditorCommand, ViewportCommand};

pub(super) struct RotationField {
    angle: i32,
    input: Entity<InputState>,
    _events: Subscription,
}

impl RotationField {
    fn degrees(angle: i32) -> String {
        let signed = (angle.rem_euclid(360_000) + 180_000) % 360_000 - 180_000;
        (f64::from(signed) / 1_000.).to_string()
    }

    pub(super) fn new(angle: i32, window: &mut Window, cx: &mut Context<EditorView>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(Self::degrees(angle)));
        let events = cx.subscribe_in(&input, window, |view, field, event, window, cx| {
            if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                return;
            }
            let value = field.read(cx).value().trim().parse::<f64>();
            let current = view.host.snapshot().viewport.rotation_millidegrees;
            if let Ok(degrees) = value
                && degrees.is_finite()
            {
                let angle = ((degrees.rem_euclid(360.0) * 1_000.0).round() as i32) % 360_000;
                if angle != current.rem_euclid(360_000) {
                    view.send(
                        EditorCommand::Viewport(ViewportCommand::SetRotationMillidegrees(angle)),
                        cx,
                    );
                }
            } else {
                field.update(cx, |f, cx| f.set_value(Self::degrees(current), window, cx));
            }
            if matches!(event, InputEvent::PressEnter { .. }) {
                window.focus(&view.focus, cx);
            }
        });
        Self {
            angle,
            input,
            _events: events,
        }
    }

    pub(super) fn render(
        &mut self,
        angle: i32,
        enabled: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        if self.angle != angle {
            self.angle = angle;
            self.input
                .update(cx, |f, cx| f.set_value(Self::degrees(angle), window, cx));
        }
        div().w(px(71.)).child(
            Input::new(&self.input)
                .small()
                .text_right()
                .suffix("°")
                .disabled(!enabled),
        )
    }
}

gpui_kit::assets::icon_assets!(
    EditorIcons,
    [
        CircleAlert,
        Check,
        LogOut,
        QrCode,
        RefreshCw,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        ArrowUp,
        ArrowLeftRight,
        ChevronUp,
        ClipboardPaste,
        Clock,
        Download,
        Film,
        Focus,
        FolderPlus,
        Image,
        ImagePlus,
        Layers,
        LayoutDashboard,
        Lock,
        Palette,
        PanelBottomClose,
        PanelBottomOpen,
        PinOff,
        Play,
        Repeat,
        RotateCcw,
        SaveAll,
        Scan,
        Scissors,
        Settings,
        SlidersHorizontal,
        SquarePlus,
        SquareStop,
        Trash,
        Wrench,
        Blend,
        ChevronDown,
        ChevronRight,
        Copy,
        Droplets,
        Ellipsis,
        Eraser,
        Eye,
        EyeOff,
        FilePlus,
        FlipHorizontal2,
        Folder,
        FolderOpen,
        Frame,
        GripVertical,
        Hand,
        Lasso,
        Maximize,
        Menu,
        Minus,
        Move,
        PaintBucket,
        Paintbrush,
        PenTool,
        Pencil,
        Pin,
        Pipette,
        Plus,
        Redo2,
        Save,
        Scaling,
        Square,
        SquareDashed,
        SquareX,
        Undo2,
        Wand,
        X,
    ]
);

pub(super) fn editor_icon(name: IconName) -> Option<Svg> {
    let bytes = EditorIcons.load(name.path().as_ref()).ok().flatten()?;
    Some(svg().data(&bytes).text_color(rgb(theme::FOREGROUND)))
}

pub(super) fn compact_button(id: impl Into<ElementId>) -> Button {
    icon_face(Button::new(id).small().compact())
}

pub(super) fn compact_ghost_button(id: impl Into<ElementId>) -> Button {
    compact_button(id)
}

pub(super) fn icon_face(button: Button) -> Button {
    button.ghost().rounded(px(4.)).border_0()
}

pub(super) fn separator(vertical_bar: bool) -> Div {
    div()
        .flex_shrink_0()
        .bg(rgb(theme::ACTION_SEPARATOR))
        .when(vertical_bar, |d| d.w(px(1.)).h(px(16.)).mx(px(3.)))
        .when(!vertical_bar, |d| d.h(px(1.)).w(px(20.)).my(px(3.)))
}

pub(super) fn switch_track(container: Div) -> Div {
    container
        .flex_nowrap()
        .gap(px(2.))
        .p(px(2.))
        .rounded_full()
        .bg(rgb(theme::SWITCH_TRACK))
}

pub(super) fn segment(button: Button, selected: bool) -> Button {
    button
        .ghost()
        .selected(selected)
        .toggled(selected)
        .border_0()
        .rounded(px(18.))
        .px(px(6.))
        .bg(rgb(if selected {
            theme::SWITCH_THUMB
        } else {
            theme::SWITCH_TRACK
        }))
}

pub(super) fn labeled(button: Button, glyph: IconName, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    icon_face(button).accessibility_label(label.clone()).child(
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .min_w_0()
            .children(editor_icon(glyph).map(|svg| svg.size(px(14.)).flex_shrink_0()))
            .child(div().min_w_0().truncate().child(label)),
    )
}

pub(super) fn named_button(button: Button, label: impl Into<SharedString>) -> Button {
    use IconName::*;
    let label = label.into();
    let glyph = match label.as_ref() {
        "새 그림" | "빈 셀로 추가" => FilePlus,
        "열기" => FolderOpen,
        "저장" => Save,
        "다른 이름으로 저장" => SaveAll,
        "레이어로 가져오기" => ImagePlus,
        "PNG 복사" | "선택 복사" | "셀 복제로 추가" => Copy,
        "PNG 내보내기" => Download,
        "PNG 크기 지정" => Scaling,
        "스프라이트 시트" => Frame,
        "최근 프로젝트" | "최근 그림 ▾" => Clock,
        "선택 오리기" => Scissors,
        "붙여넣기" => ClipboardPaste,
        "설정" => Settings,
        "애니메이션" | "애니메이션 시작" => Film,
        "도킹 초기화" => LayoutDashboard,
        "타임라인" => Film,
        "PNG 재시도" => RotateCcw,
        "반복" => Repeat,
        "어니언 스킨" => Layers,
        "프레임 삭제" | "선택 셀 삭제" | "삭제" => Trash,
        "앞으로" | "처음 분기" => ArrowLeft,
        "뒤로" | "다음 분기" => ArrowRight,
        "선택 해제" | "닫기" | "취소" => X,
        "변형" | "자유 변형 시작" => Scaling,
        "전체 선택" => SquareDashed,

        "초기화" => RotateCcw,
        _ => {
            return button.label(label);
        }
    };
    labeled(button, glyph, label)
}

pub(super) fn control(label: &'static str, enabled: bool) -> Button {
    named_button(compact_button(label).disabled(!enabled), label)
}

pub(super) fn action_control(label: &'static str, enabled: bool) -> Button {
    use IconName::*;
    let (icon, shortcut) = match label {
        "메뉴" => (Menu, ""),
        "새 그림" => (FilePlus, ""),
        "열기" => (FolderOpen, "Alt O"),
        "저장" => (Save, "S"),
        "PNG 복사" => (Copy, ""),
        "실행 취소" => (Undo2, "Z"),
        "다시 실행" => (Redo2, "Shift Z"),
        "비우기" => (SquareX, ""),
        "흰 배경" => (Square, ""),
        "변형" => (Scaling, ""),
        "캔버스" => (Frame, ""),
        "취소" => (X, "Esc"),
        "맞춤" => (Maximize, ""),
        "1:1" => {
            return labeled(compact_button(label).disabled(!enabled), Focus, label)
                .tooltip("실제 픽셀");
        }
        "0°" => {
            return labeled(compact_button(label).disabled(!enabled), RotateCcw, label)
                .tooltip("회전 초기화");
        }
        "−" => (Minus, ""),
        "+" => (Plus, ""),
        "좌우 반전" => (FlipHorizontal2, ""),
        _ => return control(label, enabled),
    };
    let tooltip: SharedString = if shortcut.is_empty() {
        label.into()
    } else {
        format!("{label} ({shortcut})").into()
    };
    let button = compact_ghost_button(label)
        .disabled(!enabled)
        .accessibility_label(label)
        .tooltip(tooltip);
    match editor_icon(icon) {
        Some(icon) => button.child(
            div()
                .flex()
                .items_end()
                .gap(px(2.))
                .child(icon.size_4())
                .when(!shortcut.is_empty(), |d| {
                    d.child(div().text_size(px(11.)).child(shortcut))
                }),
        ),
        _ => button.label(label),
    }
}
