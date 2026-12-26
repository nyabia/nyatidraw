use nyatidraw_api::{BrushMode, BrushPresetValues, BrushSettings, DrawingTool, PencilTemplate};

pub struct BrushChoice {
    pub name: &'static str,
    pub description: &'static str,
    values: BrushPresetValues,
}

impl BrushChoice {
    #[must_use]
    pub fn with_smoothing(&self, smoothing: u8) -> BrushPresetValues {
        let mut values = self.values;
        values.settings.smoothing = smoothing;
        values
    }
}

const PEN: BrushSettings = BrushSettings::for_tool(DrawingTool::Pen);
const HARD: BrushSettings = BrushSettings::for_tool(DrawingTool::Brush);
const SOFT: BrushSettings = BrushSettings {
    mode: BrushMode::Soft,
    ..HARD
};
const SMUDGE: BrushSettings = BrushSettings::for_smudge();
const BLUR: BrushSettings = BrushSettings {
    mode: BrushMode::Blur,
    ..SMUDGE
};
const ERASER: BrushSettings = BrushSettings::for_tool(DrawingTool::Eraser);

#[expect(
    clippy::cast_possible_truncation,
    reason = "The input is checked at compile time and 100% maps to u16::MAX"
)]
const fn percent(value: u16) -> u16 {
    assert!(value <= 100);
    ((value as u32 * u16::MAX as u32 + 50) / 100) as u16
}

const fn brush(
    tool: DrawingTool,
    name: &'static str,
    description: &'static str,
    diameter_px: u16,
    opacity_percent: u16,
    settings: BrushSettings,
) -> BrushChoice {
    BrushChoice {
        name,
        description,
        values: BrushPresetValues {
            tool,
            pencil_template: PencilTemplate::Mechanical2H,
            size_tenths: diameter_px * 10,
            opacity_u16: percent(opacity_percent),
            settings,
        },
    }
}

const PENS: &[BrushChoice] = &[
    brush(
        DrawingTool::Pen,
        "잉크 펜",
        "필압에 따라 굵기와 농도가 변합니다",
        10,
        100,
        PEN,
    ),
    brush(
        DrawingTool::Pen,
        "균일 펜",
        "일정한 굵기와 농도로 가는 선을 긋습니다",
        3,
        100,
        BrushSettings {
            size_pressure: false,
            opacity_pressure: false,
            hardness_u16: u16::MAX,
            ..PEN
        },
    ),
    brush(
        DrawingTool::Pen,
        "G펜",
        "진한 선을 유지하며 필압으로 굵기만 바꿉니다",
        14,
        100,
        BrushSettings {
            opacity_pressure: false,
            hardness_u16: u16::MAX,
            ..PEN
        },
    ),
    brush(
        DrawingTool::Pen,
        "반투명 마커",
        "일정한 폭으로 칠하고 획을 겹쳐 농도를 쌓습니다",
        28,
        9,
        BrushSettings {
            size_pressure: false,
            opacity_pressure: false,
            ..PEN
        },
    ),
];

const PAINT: &[BrushChoice] = &[
    brush(
        DrawingTool::Brush,
        "단단한 원형",
        "또렷한 가장자리로 칠하고 필압으로 굵기를 바꿉니다",
        5,
        100,
        HARD,
    ),
    brush(
        DrawingTool::Brush,
        "부드러운 원형",
        "필압으로 굵기와 농도를 함께 조절합니다",
        24,
        100,
        SOFT,
    ),
    brush(
        DrawingTool::Brush,
        "밑색 붓",
        "폭과 농도를 유지하며 넓은 면을 채웁니다",
        56,
        100,
        BrushSettings {
            size_pressure: false,
            opacity_pressure: false,
            ..HARD
        },
    ),
    brush(
        DrawingTool::Brush,
        "에어브러시",
        "넓고 흐린 가장자리로 색을 옅게 얹습니다",
        96,
        14,
        BrushSettings {
            size_pressure: false,
            hardness_u16: 0,
            ..SOFT
        },
    ),
    brush(
        DrawingTool::Brush,
        "겹칠 붓",
        "색을 반투명하게 쌓고 필압으로 폭을 조절합니다",
        32,
        16,
        BrushSettings {
            opacity_pressure: false,
            size_minimum_u16: percent(25),
            hardness_u16: percent(76),
            ..SOFT
        },
    ),
    brush(
        DrawingTool::Brush,
        "명암 붓",
        "가볍게 눌러도 폭을 유지하며 명암을 넣습니다",
        64,
        21,
        BrushSettings {
            size_minimum_u16: percent(70),
            hardness_u16: percent(34),
            ..SOFT
        },
    ),
];

const WET: &[BrushChoice] = &[
    brush(
        DrawingTool::Brush,
        "문지르기",
        "기존 색을 획 방향으로 끕니다",
        5,
        100,
        SMUDGE,
    ),
    brush(
        DrawingTool::Brush,
        "흐리기",
        "붓이 닿은 색의 경계를 흐립니다",
        20,
        100,
        BLUR,
    ),
    brush(
        DrawingTool::Brush,
        "살짝 섞기",
        "넓은 붓으로 색을 조금씩 끌어 섞습니다",
        40,
        28,
        BrushSettings {
            size_minimum_u16: percent(65),
            hardness_u16: percent(35),
            ..SMUDGE
        },
    ),
    brush(
        DrawingTool::Brush,
        "경계 풀기",
        "폭을 유지하며 경계를 약하게 풉니다",
        56,
        32,
        BrushSettings {
            size_pressure: false,
            hardness_u16: 0,
            ..BLUR
        },
    ),
];

const ERASERS: &[BrushChoice] = &[
    brush(
        DrawingTool::Eraser,
        "단단한 지우개",
        "선명한 경계로 지웁니다",
        5,
        100,
        ERASER,
    ),
    brush(
        DrawingTool::Eraser,
        "부드러운 지우개",
        "가장자리를 부드럽게 지웁니다",
        36,
        100,
        BrushSettings {
            hardness_u16: BrushSettings::SOFT_ERASER_HARDNESS_U16,
            ..ERASER
        },
    ),
    brush(
        DrawingTool::Eraser,
        "가는 지우개",
        "일정한 폭으로 작은 부분을 정리합니다",
        2,
        100,
        BrushSettings {
            size_pressure: false,
            ..ERASER
        },
    ),
    brush(
        DrawingTool::Eraser,
        "반죽 지우개",
        "스케치를 한 번에 지우지 않고 옅게 만듭니다",
        48,
        12,
        BrushSettings {
            opacity_pressure: true,
            size_minimum_u16: percent(55),
            hardness_u16: percent(45),
            ..ERASER
        },
    ),
];

#[must_use]
pub const fn choices(tool: DrawingTool, mode: BrushMode) -> &'static [BrushChoice] {
    match tool {
        DrawingTool::Pen => PENS,
        DrawingTool::Brush if mode.is_wet() => WET,
        DrawingTool::Brush => PAINT,
        DrawingTool::Eraser => ERASERS,
        _ => &[],
    }
}
