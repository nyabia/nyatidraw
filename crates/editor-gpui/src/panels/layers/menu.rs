use super::*;

const BACKDROP_PRIORITY: usize = 100;

fn check_mark(checked: bool) -> Div {
    div()
        .size(px(14.))
        .flex_shrink_0()
        .rounded(px(3.))
        .border_1()
        .border_color(rgb(if checked {
            theme::ACTIVE_TAB_LINE
        } else {
            theme::DIALOG_BUTTON_BORDER
        }))
        .bg(rgb(if checked {
            theme::ACTIVE_PANEL
        } else {
            theme::DIALOG_SURFACE
        }))
        .text_center()
        .text_color(rgb(theme::FOREGROUND))
        .text_size(px(12.))
        .line_height(px(12.))
        .when(checked, |d| d.child("✓"))
}

pub(super) struct LayerMenu {
    node: LayerTreeNodeId,
    focus: FocusHandle,
    buttons: Vec<FocusHandle>,
    enabled: Vec<usize>,
    scroll: PenScrollTarget,
    removal: Option<Removal>,
    anchored: bool,
    initial_focus: bool,
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum Removal {
    Node,
    Mask(MaskId),
}

impl Removal {
    fn command(self, layer: &LayerProjection) -> Option<EditorCommand> {
        match (self, layer.id) {
            (Self::Node, node) => Some(EditorCommand::Layer(LayerCommand::Delete(node))),
            (Self::Mask(id), LayerTreeNodeId::Raster(layer_id))
                if layer.mask.is_some_and(|mask| mask.id == id) =>
            {
                Some(EditorCommand::Mask(MaskCommand::Remove(layer_id)))
            }
            _ => None,
        }
    }

    fn label(self, node: LayerTreeNodeId) -> &'static str {
        match (self, node) {
            (Self::Node, LayerTreeNodeId::Group(_)) => "그룹 삭제",
            (Self::Node, LayerTreeNodeId::Raster(_)) => "레이어 삭제",
            (Self::Mask(_), _) => "마스크 제거",
        }
    }

    fn question(self, p: &UiProjection, layer: &LayerProjection) -> String {
        let name = &layer.name;
        match (self, layer.id) {
            (Self::Mask(_), _) => {
                format!("‘{name}’의 마스크를 제거할까요? 원본 그림은 유지됩니다.")
            }
            (Self::Node, LayerTreeNodeId::Group(_)) => {
                format!("‘{name}’ 그룹을 삭제할까요? 그룹 안의 레이어와 하위 그룹도 삭제됩니다.")
            }
            (Self::Node, LayerTreeNodeId::Raster(_)) => p
                .layers
                .iter()
                .find(|node| node.id == LayerTreeNodeId::Group(layer.parent))
                .map_or_else(
                    || format!("‘{name}’ 레이어를 삭제할까요?"),
                    |parent| format!("‘{}’ 그룹의 ‘{name}’ 레이어를 삭제할까요?", parent.name),
                ),
        }
    }
}

enum Action {
    Rename,
    Command(EditorCommand),
    Correction(LayerId),
    Ask(Removal),
    Remove(Removal),
    Close,
}

struct Item {
    label: SharedString,
    action: Action,
    enabled: bool,
    checked: Option<bool>,
}

impl Item {
    fn new(label: impl Into<SharedString>, action: Action, enabled: bool) -> Self {
        Self {
            label: label.into(),
            action,
            enabled,
            checked: None,
        }
    }

    fn command(
        ui: &PanelUi,
        label: impl Into<SharedString>,
        command: EditorCommand,
        enabled: bool,
        checked: Option<bool>,
    ) -> Self {
        let enabled = enabled && ui.view.host.supports_command(&command);
        Self {
            label: label.into(),
            action: Action::Command(command),
            enabled,
            checked,
        }
    }

    fn remove(
        ui: &PanelUi,
        layer: &LayerProjection,
        removal: Removal,
        confirmed: bool,
        enabled: bool,
    ) -> Self {
        let enabled = enabled
            && !layer.locked
            && removal
                .command(layer)
                .is_some_and(|command| ui.view.host.supports_command(&command));
        let label = removal.label(layer.id);
        if confirmed {
            Self::new(label, Action::Remove(removal), enabled)
        } else {
            Self::new(format!("{label}…"), Action::Ask(removal), enabled)
        }
    }
}

impl EditorView {
    pub(crate) fn layer_menu_open(&self) -> bool {
        let interaction = &self.panels.layer_interaction;
        interaction.menu.is_some() || interaction.settings.is_some()
    }

    pub(super) fn layer_menu_target(&self) -> Option<LayerTreeNodeId> {
        self.panels
            .layer_interaction
            .menu
            .as_ref()
            .map(|menu| menu.node)
    }

    pub(super) fn open_layer_menu(
        &mut self,
        node: LayerTreeNodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.layer_menu_open() {
            return;
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.panels.layer_interaction.menu = Some(LayerMenu {
            node,
            focus,
            buttons: Vec::new(),
            enabled: Vec::new(),
            scroll: self.host.pen_scroll().target(),
            removal: None,
            anchored: false,
            initial_focus: true,
            error: None,
        });
        cx.notify();
    }

    fn dismiss_layer_menu(
        &mut self,
        restore_row: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = self.panels.layer_interaction.menu.take() {
            let focus = restore_row
                .then(|| self.panels.layer_interaction.rows.get(&menu.node))
                .flatten()
                .map_or(&self.focus, |row| &row.options);
            window.focus(focus, cx);
            cx.notify();
        }
    }

    pub(crate) fn render_layer_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(target) = self.panels.layer_interaction.correction
            && self
                .projection
                .edit
                .color_adjustment
                .as_ref()
                .is_some_and(|edit| edit.target == target)
        {
            self.panels.layer_interaction.correction = None;
            self.reveal_layer_correction(cx);
        }
        let settings = &mut self.panels.layer_interaction.settings;
        if settings
            .as_mut()
            .is_some_and(|settings| !std::mem::take(&mut settings.anchored))
        {
            *settings = None;
            window.focus(&self.focus, cx);
            cx.notify();
        }
        if !std::mem::take(&mut self.panels.layer_interaction.menu.as_mut()?.anchored) {
            self.dismiss_layer_menu(false, window, cx);
            return None;
        }
        // Closing on release keeps the input surface underneath shielded for the whole click.
        let backdrop = div()
            .id("layer-menu-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            });
        let backdrop = [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
            .into_iter()
            .fold(backdrop, |backdrop, button| {
                backdrop.on_mouse_up(
                    button,
                    cx.listener(|view, _, window, cx| {
                        cx.stop_propagation();
                        view.dismiss_layer_menu(true, window, cx);
                    }),
                )
            });
        Some(
            deferred(self.pen_overlay(backdrop))
                .with_priority(BACKDROP_PRIORITY)
                .into_any_element(),
        )
    }

    pub(crate) fn handle_layer_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        if self.panels.layer_interaction.settings.is_some() {
            if key == "escape" {
                self.panels.layer_interaction.settings = None;
                cx.notify();
                cx.stop_propagation();
            }
            return true;
        }
        if let Some(menu) = &self.panels.layer_interaction.menu {
            if key == "escape" {
                self.dismiss_layer_menu(true, window, cx);
            } else if !menu.enabled.is_empty() {
                let current = menu
                    .enabled
                    .iter()
                    .position(|&i| menu.buttons[i].is_focused(window));
                let len = menu.enabled.len();
                let reverse = key == "up" || key == "tab" && event.keystroke.modifiers.shift;
                let next = match key {
                    "home" => Some(0),
                    "end" => Some(len - 1),
                    "up" | "down" | "tab" if reverse => {
                        Some(current.map_or(len - 1, |i| (i + len - 1) % len))
                    }
                    "down" | "tab" => Some(current.map_or(0, |i| (i + 1) % len)),
                    _ => None,
                };
                if let Some(index) = next.map(|i| menu.enabled[i]) {
                    menu.scroll
                        .handle()
                        .scroll_to_item(index + usize::from(menu.removal.is_some()));
                    window.focus(&menu.buttons[index], cx);
                    window.refresh();
                }
            }
            cx.stop_propagation();
            return true;
        }
        if self
            .panels
            .layer_interaction
            .rename
            .as_ref()
            .is_some_and(|rename| rename.input.read(cx).focus_handle(cx).is_focused(window))
        {
            if key == "escape" {
                self.cancel_layer_rename(window, cx);
                cx.stop_propagation();
                return true;
            }
            if key == "enter" {
                // The input emits PressEnter before ordinary editor shortcuts.
                cx.stop_propagation();
                return true;
            }
            return false;
        }
        let mods = event.keystroke.modifiers;
        if event.is_held || mods.platform || mods.control || mods.alt {
            return false;
        }
        let context = matches!(key, "menu" | "contextmenu") || key == "f10" && mods.shift;
        let rename = matches!(key, "f2" | "enter") && !mods.shift;
        if !context && !rename {
            return false;
        }
        let Some((&node, row)) = self
            .panels
            .layer_interaction
            .rows
            .iter()
            .find(|(_, row)| row.focus.contains_focused(window, cx))
        else {
            return false;
        };
        if key == "enter" && !row.focus.is_focused(window) {
            return false;
        }
        if context {
            self.open_layer_menu(node, window, cx);
        } else {
            self.begin_layer_rename(node, window, cx);
        }
        cx.stop_propagation();
        true
    }

    fn reveal_layer_correction(&mut self, cx: &mut Context<Self>) {
        if self.compact_workspace && self.enabled_panel(PanelKind::ToolProperties) {
            let page = crate::compact_workspace::Page::Panel(PanelKind::ToolProperties);
            if self.compact_page != page {
                self.compact_page = page;
                cx.notify();
            }
        } else if self.compact_dock && self.compact_panels != crate::dock::CompactPanels::Tools {
            self.compact_panels = crate::dock::CompactPanels::Tools;
            cx.notify();
        }
    }

    fn invoke_layer_action(
        &mut self,
        node: LayerTreeNodeId,
        action: &Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.layer_menu_target() != Some(node) {
            return;
        }
        match action {
            Action::Close => self.dismiss_layer_menu(true, window, cx),
            Action::Rename => {
                self.dismiss_layer_menu(true, window, cx);
                self.begin_layer_rename(node, window, cx);
            }
            Action::Ask(removal) => {
                let menu = self
                    .panels
                    .layer_interaction
                    .menu
                    .as_mut()
                    .expect("menu target checked");
                menu.removal = Some(*removal);
                menu.error = None;
                menu.scroll = self.host.pen_scroll().target();
                // Cancel is always first and gets focus, never the destructive button.
                if let Some(cancel) = menu.buttons.first() {
                    window.focus(cancel, cx);
                }
                cx.notify();
            }
            Action::Remove(removal) => {
                let p = &self.projection;
                let command = p
                    .layers
                    .iter()
                    .find(|layer| layer.id == node)
                    .filter(|layer| !busy(p) && !layer.locked)
                    .and_then(|layer| removal.command(layer));
                if let Some(command) = command {
                    self.send_at(p.revision, command, cx);
                    self.finish_layer_command(!matches!(removal, Removal::Node), window, cx);
                }
            }
            Action::Command(command) => {
                self.send_at(self.projection.revision, command.clone(), cx);
                self.finish_layer_command(true, window, cx);
            }
            Action::Correction(layer) => {
                self.send_at(
                    self.projection.revision,
                    EditorCommand::Edit(EditCommand::ColorAdjustment(
                        ColorAdjustmentCommand::BeginLayer(*layer),
                    )),
                    cx,
                );
                if self.finish_layer_command(false, window, cx) {
                    self.panels.layer_interaction.correction = Some(*layer);
                }
            }
        }
    }

    fn finish_layer_command(
        &mut self,
        restore_row: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(error) = self.notice.take() {
            if let Some(menu) = &mut self.panels.layer_interaction.menu {
                menu.error = Some(error);
            }
            false
        } else {
            self.dismiss_layer_menu(restore_row, window, cx);
            true
        }
    }
}

pub(super) fn popup(
    ui: &mut PanelUi,
    p: &UiProjection,
    layer: &LayerProjection,
) -> impl IntoElement + use<> {
    let target = layer.id;
    let removal = ui
        .view
        .panels
        .layer_interaction
        .menu
        .as_ref()
        .and_then(|menu| menu.removal);
    let items = if let Some(removal) = removal {
        vec![
            Item::new("취소", Action::Close, true),
            Item::remove(ui, layer, removal, true, !busy(p)),
        ]
    } else {
        items(ui, p, layer)
    };
    let menu = ui
        .view
        .panels
        .layer_interaction
        .menu
        .as_mut()
        .expect("rendered menu has a target");
    menu.anchored = true;
    menu.enabled.clear();
    menu.buttons
        .resize_with(items.len(), || ui.cx.focus_handle());
    let viewport = ui.window.viewport_size();
    let mut list = div()
        .id("layer-menu-actions")
        .flex()
        .flex_col()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(menu.scroll.handle())
        .p_1()
        .when_some(removal, |list, removal| {
            list.child(div().px_2().py_1().child(removal.question(p, layer)))
        });
    for (index, item) in items.into_iter().enumerate() {
        if item.enabled {
            menu.enabled.push(index);
        }
        let action = item.action;
        list = list.child(
            compact_ghost_button(("layer-action", index))
                .track_focus(&menu.buttons[index])
                .tab_stop(item.enabled)
                .disabled(!item.enabled)
                .w_full()
                .min_h(px(27.))
                .flex_shrink_0()
                .accessibility_label(item.label.clone())
                .when_some(item.checked, |button, checked| {
                    button.toggled(checked).selected(checked)
                })
                .child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_nowrap()
                        .gap_2()
                        .child(
                            div()
                                .w(px(14.))
                                .flex_shrink_0()
                                .children(item.checked.map(check_mark)),
                        )
                        .child(div().min_w_0().truncate().child(item.label)),
                )
                .on_click(ui.cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.invoke_layer_action(target, &action, window, cx);
                })),
        );
    }
    if std::mem::take(&mut menu.initial_focus)
        && let Some(first) = menu.enabled.first().copied()
    {
        let popup = menu.focus.clone();
        let first = menu.buttons[first].clone();
        ui.window.on_next_frame(move |window, cx| {
            if popup.is_focused(window) {
                window.focus(&first, cx);
            }
        });
    }
    let title = if let Some(removal) = removal {
        format!("{} · {}", removal.label(target), layer.name)
    } else {
        format!("{} 옵션", layer.name)
    };
    let popup = div()
        .id("layer-menu")
        .role(Role::Dialog)
        .aria_label(title.clone())
        .track_focus(&menu.focus)
        .occlude()
        .flex_shrink_0()
        .w(px(226.).min((viewport.width - px(16.)).max(px(1.))))
        .max_h(px(450.).min((viewport.height - px(16.)).max(px(1.))))
        .flex()
        .flex_col()
        .rounded_md()
        .overflow_hidden()
        .border_1()
        .border_color(rgb(theme::DIALOG_BUTTON_BORDER))
        .bg(rgb(theme::DIALOG_SURFACE))
        .when(viewport.height > px(88.), |popup| {
            popup.child(
                div()
                    .px_2()
                    .py_1()
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(theme::PANEL_HEADER))
                    .truncate()
                    .child(title),
            )
        })
        .child(menu.scroll.vertical(list))
        .when_some(menu.error.as_ref(), |d, error| {
            d.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(ui.cx.theme().danger)
                    .child(error.clone()),
            )
        });
    deferred(
        anchored()
            .anchor(Anchor::TopRight)
            .snap_to_window_with_margin(px(8.))
            .child(ui.view.measure_menu_surface(popup)),
    )
    .with_priority(BACKDROP_PRIORITY + 1)
}

fn items(ui: &PanelUi, p: &UiProjection, layer: &LayerProjection) -> Vec<Item> {
    let id = layer.id;
    let enabled = !busy(p);
    let rename = LayerCommand::Rename {
        node: id,
        name: layer.name.clone(),
    };
    let mut result = vec![Item::new(
        "이름 변경 (F2)",
        Action::Rename,
        enabled && ui.view.host.supports_command(&EditorCommand::Layer(rename)),
    )];
    let mut push = |label, command, allowed, checked| {
        result.push(Item::command(
            ui,
            label,
            command,
            enabled && allowed,
            checked,
        ));
    };
    push(
        "표시",
        EditorCommand::Layer(LayerCommand::SetVisibility {
            node: id,
            visible: !layer.visible,
        }),
        true,
        Some(layer.visible),
    );
    push(
        "단독 표시",
        EditorCommand::Layer(LayerCommand::ToggleSolo(id)),
        true,
        Some(p.solo_node == Some(id)),
    );
    let (duplicate, up, down) = appearance::editing_commands(p, layer);
    push("복제", EditorCommand::Layer(duplicate), true, None);
    if let Some(up) = up {
        push("위로 이동", EditorCommand::Layer(up), true, None);
    }
    if let Some(down) = down {
        push("아래로 이동", EditorCommand::Layer(down), true, None);
    }
    for (label, command, checked) in appearance::style_toggles(layer) {
        push(label, EditorCommand::Layer(command), true, Some(checked));
    }
    match id {
        LayerTreeNodeId::Group(group) => push(
            "그룹 변형",
            EditorCommand::Edit(EditCommand::FreeTransform(TransformCommand::BeginGroup(
                group,
            ))),
            true,
            None,
        ),
        LayerTreeNodeId::Raster(raster) => {
            if let Some(mask) = layer.mask {
                push(
                    "마스크 사용",
                    EditorCommand::Mask(MaskCommand::SetEnabled {
                        layer: raster,
                        enabled: !mask.enabled,
                    }),
                    !layer.locked,
                    Some(mask.enabled),
                );
                result.push(Item::remove(
                    ui,
                    layer,
                    Removal::Mask(mask.id),
                    false,
                    enabled,
                ));
            } else {
                push(
                    "마스크 추가",
                    EditorCommand::Mask(MaskCommand::AddRevealAll(raster)),
                    !layer.locked,
                    None,
                );
                push(
                    "선택에서 마스크",
                    EditorCommand::Mask(MaskCommand::AddFromSelection(raster)),
                    !layer.locked && p.edit.has_selection,
                    None,
                );
            }
            let correction = EditorCommand::Edit(EditCommand::ColorAdjustment(
                ColorAdjustmentCommand::BeginLayer(raster),
            ));
            result.insert(
                1,
                Item::new(
                    "색 조정",
                    Action::Correction(raster),
                    enabled && !layer.locked && ui.view.host.supports_command(&correction),
                ),
            );
        }
    }
    result.push(Item::remove(ui, layer, Removal::Node, false, enabled));
    if let Some(parent) = p
        .layers
        .iter()
        .find(|node| node.id == LayerTreeNodeId::Group(layer.parent))
    {
        result.push(Item::command(
            ui,
            "그룹 밖으로",
            EditorCommand::Layer(LayerCommand::Reorder {
                node: id,
                new_parent: parent.parent,
                index: parent.index + 1,
            }),
            enabled,
            None,
        ));
    }
    for group in p
        .layers
        .iter()
        .filter(|node| matches!(node.id, LayerTreeNodeId::Group(_)))
    {
        if group.id == LayerTreeNodeId::Group(layer.parent) {
            continue;
        }
        if let Some(command) = reorder(p, id, group.id, DropPosition::Inside) {
            result.push(Item::command(
                ui,
                format!("{} 안으로", group.name),
                EditorCommand::Layer(command),
                enabled,
                None,
            ));
        }
    }
    result.push(Item::new("닫기 (Esc)", Action::Close, true));
    result
}
