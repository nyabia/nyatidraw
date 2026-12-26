use nyatidraw_api::{DrawingTool, ToolCommand, ToolGroup};

pub const GROUPS: [(u8, ToolGroup); 4] = [
    (b'G', ToolGroup::Move),
    (b'R', ToolGroup::Select),
    (b'B', ToolGroup::Draw),
    (b'F', ToolGroup::Fill),
];

fn group_for_key(key: u8) -> Option<ToolGroup> {
    GROUPS
        .iter()
        .find(|(letter, _)| letter.eq_ignore_ascii_case(&key))
        .map(|&(_, group)| group)
}

#[derive(Default)]
pub struct ToolShortcuts {
    held: Option<ToolGroup>,
}

pub enum KeyAction {
    Pass,
    Consume,
    Select(ToolCommand),
}

impl ToolShortcuts {
    pub fn press(&mut self, key: u8, shift: bool, repeat: bool) -> KeyAction {
        let command = if let Some(group) = group_for_key(key) {
            if !repeat {
                self.held = Some(group);
            }
            ToolCommand::Cycle {
                group,
                reverse: shift,
            }
        } else if let Some(group) = self.held
            && key.is_ascii_digit()
        {
            let Some(&tool) = key
                .checked_sub(b'1')
                .and_then(|i| group.members().get(usize::from(i)))
            else {
                return KeyAction::Consume;
            };
            tool
        } else {
            match key.to_ascii_uppercase() {
                b'C' => ToolCommand::Select(DrawingTool::Eyedropper),
                b'E' => ToolCommand::Select(DrawingTool::Eraser),
                _ => return KeyAction::Pass,
            }
        };
        if repeat {
            KeyAction::Consume
        } else {
            KeyAction::Select(command)
        }
    }

    pub fn release(&mut self, key: u8) {
        if group_for_key(key) == self.held {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        self.held = None;
    }
}
