use nyatidraw_api::PanelKind;
pub const PANELS: [PanelKind; 12] = [
    PanelKind::Canvas,
    PanelKind::Tools,
    PanelKind::Navigator,
    PanelKind::Layers,
    PanelKind::Brush,
    PanelKind::Color,
    PanelKind::History,
    PanelKind::CanvasActions,
    PanelKind::Viewport,
    PanelKind::QuickColors,
    PanelKind::ToolProperties,
    PanelKind::BrushSizes,
];
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelHeights {
    pub values: [u16; 12],
}
impl PanelHeights {
    #[must_use]
    pub fn get(&self, panel: PanelKind) -> Option<u16> {
        PANELS
            .iter()
            .position(|p| *p == panel)
            .map(|i| self.values[i])
            .filter(|v| *v != 0)
    }
}

#[must_use]
pub const fn minimum_width(panel: PanelKind) -> u16 {
    match panel {
        PanelKind::Canvas => 240,
        PanelKind::Viewport => 92,
        PanelKind::Tools => 48,
        _ => 60,
    }
}
