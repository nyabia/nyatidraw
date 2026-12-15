use super::EditorView;
use crate::theme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    assets::IconName,
    component::{
        Disableable, Sizable,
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
        ArrowLeftRight,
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
    Button::new(id).small().compact()
}

pub(super) fn compact_ghost_button(id: impl Into<ElementId>) -> Button {
    compact_button(id).ghost()
}

pub(super) fn control(label: &'static str, enabled: bool) -> Button {
    compact_ghost_button(label).disabled(!enabled).label(label)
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
