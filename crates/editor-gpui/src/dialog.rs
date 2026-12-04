use crate::{controls::compact_ghost_button, theme};
use gpui_kit::component::{Disableable, button::Button};
use gpui_kit::{prelude::*, *};

pub(super) fn overlay() -> Div {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .justify_center()
        .items_center()
        .bg(rgba(theme::DIALOG_SCRIM))
}

pub(super) fn surface(id: &'static str, title: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Dialog)
        .aria_label(title)
        .occlude()
        .flex()
        .flex_col()
        .rounded_md()
        .bg(rgb(theme::DIALOG_SURFACE))
}

pub(super) fn button(id: impl Into<ElementId>, enabled: bool) -> Button {
    compact_ghost_button(id)
        .border_1()
        .border_color(rgb(theme::DIALOG_BUTTON_BORDER).opacity(if enabled { 1. } else { 0.38 }))
        .disabled(!enabled)
}

pub(super) fn control(label: &'static str, enabled: bool) -> Button {
    button(label, enabled).label(label)
}
