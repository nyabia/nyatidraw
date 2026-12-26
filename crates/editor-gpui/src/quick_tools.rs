use super::*;
use gpui_kit::{
    assets::IconName,
    component::{Disableable, Selectable},
};

pub(super) const TOOLS: [(ToolCommand, &str, IconName, &str); 5] = [
    (
        ToolCommand::Select(DrawingTool::Pen),
        "펜",
        IconName::PenTool,
        "단단한 선 그리기",
    ),
    (
        ToolCommand::Select(DrawingTool::Brush),
        "브러시",
        IconName::Paintbrush,
        "채색 또는 부드러운 음영",
    ),
    (
        ToolCommand::Select(DrawingTool::Eraser),
        "지우개",
        IconName::Eraser,
        "현재 레이어 지우기",
    ),
    (
        ToolCommand::Select(DrawingTool::Fill),
        "채우기",
        IconName::PaintBucket,
        "연결된 영역 채우기",
    ),
    (
        ToolCommand::Select(DrawingTool::Eyedropper),
        "스포이트",
        IconName::Pipette,
        "그림에서 색 채취",
    ),
];

pub(super) fn shortcut(command: ToolCommand) -> (char, Option<usize>) {
    use nyatidraw_editor_ui::tool_shortcuts::GROUPS;
    for (key, group) in GROUPS {
        if let Some(index) = group.members().iter().position(|&tool| tool == command) {
            return (char::from(key), Some(index + 1));
        }
    }
    match command {
        ToolCommand::Select(DrawingTool::Eraser) => ('E', None),
        ToolCommand::Select(DrawingTool::Eyedropper) => ('C', None),
        _ => unreachable!("unknown tool button"),
    }
}

pub(super) fn tool_hint(command: ToolCommand, label: &str, help: &str) -> String {
    let (key, slot) = shortcut(command);
    match slot {
        Some(n) => format!("{label} ({key}+{n}) · {help} · {key} 순환 / Shift+{key} 역순"),
        None => format!("{label} ({key}) · {help}"),
    }
}

impl EditorView {
    pub(super) fn show_quick_tools(&self) -> bool {
        self.enabled_panel(PanelKind::Tools)
            && (self.compact_workspace || !self.dock_tools_visible(self.projection.dock.root()))
    }

    fn dock_tools_visible(&self, node: &DockNode) -> bool {
        match node {
            DockNode::Panel(panel) => *panel == PanelKind::Tools && self.visible(*panel),
            DockNode::Split { first, second, .. } => {
                self.dock_tools_visible(first) || self.dock_tools_visible(second)
            }
            DockNode::Tabs { active, panels } => {
                let selected = panels
                    .get(*active)
                    .copied()
                    .filter(|p| self.visible(*p))
                    .or_else(|| panels.iter().copied().find(|p| self.visible(*p)));
                selected == Some(PanelKind::Tools)
            }
        }
    }

    pub(super) fn quick_tools(&self, cx: &Context<Self>) -> AnyElement {
        let p = &self.projection;
        let enabled = !p.edit.busy
            && !p.animation.playing
            && p.edit
                .transform
                .as_ref()
                .is_none_or(|draft| draft.can_commit)
            && p.edit.color_adjustment.is_none();
        let wet = p.drawing_tool == DrawingTool::Brush && p.brush_settings.mode.is_wet();
        let mut stack = div()
            .id("quick-tools-stack")
            .rounded(px(22.))
            .bg(rgb(theme::COMPACT_TOOLBAR))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(3.))
            .min_h_0()
            .overflow_y_scroll();
        if self.quick_tools_open {
            for (index, &(command, label, icon, help)) in TOOLS.iter().enumerate() {
                let selected =
                    matches!(command, ToolCommand::Select(tool) if p.drawing_tool == tool && !wet);
                let help = tool_hint(command, label, help);
                let command = EditorCommand::Tool(command);
                let base = p.revision;
                let button = controls::compact_ghost_button(("quick-tool", index))
                    .disabled(!enabled || !self.host.supports_command(&command))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        window.focus(&view.focus, cx);
                        view.send_at(base, command.clone(), cx);
                    }))
                    .flex_shrink_0()
                    .w(px(44.))
                    .h(px(44.))
                    .px_0()
                    .py_0()
                    .rounded_full()
                    .selected(selected)
                    .toggled(selected)
                    .when(selected, |button| {
                        button
                            .bg(rgb(theme::ACTIVE_PANEL))
                            .border_color(rgb(theme::ACTIVE_TAB_LINE))
                    })
                    .tooltip(help)
                    .accessibility_label(label)
                    .children(controls::editor_icon(icon).map(|icon| icon.size(px(21.))));
                stack = stack.child(self.pen_native(self.protect_canvas_control(button)));
            }
        }
        let open = self.quick_tools_open;
        let label = if open {
            "빠른 도구 접기"
        } else {
            "빠른 도구 펼치기"
        };
        let path: &[u8] = if open {
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="m6 9 6 6 6-6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        } else {
            br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="m6 15 6-6 6 6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        };
        let toggle = controls::compact_ghost_button("quick-tools-toggle")
            .w(px(44.))
            .h(px(44.))
            .px_0()
            .py_0()
            .rounded_full()
            .bg(rgb(theme::COMPACT_TOOLBAR))
            .accessibility_label(label)
            .tooltip(label)
            .child(
                svg()
                    .data(path)
                    .size(px(21.))
                    .text_color(rgb(theme::FOREGROUND)),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.quick_tools_open = !open;
                window.focus(&view.focus, cx);
                cx.notify();
            }));
        div()
            .absolute()
            .left(px(8.))
            .top(px(0.))
            .bottom(px(8.))
            .flex()
            .flex_col()
            .items_start()
            .justify_end()
            .gap(px(3.))
            .when(open, |container| container.child(stack))
            .child(self.pen_native(self.protect_canvas_control(toggle)))
            .into_any_element()
    }
}
