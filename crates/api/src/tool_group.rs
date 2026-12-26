use crate::{DrawingTool, ToolCommand};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolGroup {
    Move,
    Select,
    Draw,
    Fill,
}

impl ToolGroup {
    #[must_use]
    pub const fn members(self) -> &'static [ToolCommand] {
        use DrawingTool::{
            Brush, Fill, Gradient, Lasso, Move, MoveArtwork, MoveSelection, Pen, Pencil,
            RectangleSelection, Wand,
        };
        use ToolCommand::{Select, SelectSmudge};
        match self {
            Self::Move => &[Select(MoveArtwork), Select(Move), Select(MoveSelection)],
            Self::Select => &[Select(Wand), Select(Lasso), Select(RectangleSelection)],
            Self::Draw => &[Select(Pencil), Select(Pen), Select(Brush), SelectSmudge],
            Self::Fill => &[Select(Fill), Select(Gradient)],
        }
    }

    #[must_use]
    pub fn step(self, current: DrawingTool, wet: bool, reverse: bool) -> ToolCommand {
        let active = if current == DrawingTool::Brush && wet {
            ToolCommand::SelectSmudge
        } else {
            ToolCommand::Select(current)
        };
        let tools = self.members();
        let index = tools.iter().position(|&item| item == active);
        let next = if reverse {
            (index.unwrap_or(0) + tools.len() - 1) % tools.len()
        } else {
            index.map_or(0, |i| (i + 1) % tools.len())
        };
        tools[next]
    }
}
