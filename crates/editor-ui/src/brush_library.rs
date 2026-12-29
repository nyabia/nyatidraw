use nyatidraw_api::{
    BrushMaterial, BrushMode, BrushPresetValues, BrushSettings, DrawingTool, Grain, PencilTemplate,
    TipDirection, TipShape,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum BrushShelf {
    #[default]
    Basic,
    Media,
    Motifs,
}

impl BrushShelf {
    #[must_use]
    pub fn for_material(m: BrushMaterial) -> Self {
        if matches!(
            m.shape,
            TipShape::Leaf
                | TipShape::Grass
                | TipShape::Cloud
                | TipShape::Petal
                | TipShape::Star
                | TipShape::Spark
                | TipShape::Stamp
        ) || matches!(m.grain, Grain::Hatch | Grain::Dots)
        {
            Self::Motifs
        } else if m.without_taper() == BrushMaterial::PLAIN {
            Self::Basic
        } else {
            Self::Media
        }
    }
}

pub struct BrushChoice {
    /// Stable across shelf reordering and translations.
    pub id: &'static str,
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
    hardness_u16: percent(41),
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
    id: &'static str,
    tool: DrawingTool,
    name: &'static str,
    description: &'static str,
    diameter_px: u16,
    opacity_percent: u16,
    settings: BrushSettings,
) -> BrushChoice {
    BrushChoice {
        id,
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

const PLAIN: BrushMaterial = BrushMaterial::PLAIN;

const fn media(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    diameter: u16,
    strength: u16,
    hardness: u16,
    material: BrushMaterial,
) -> BrushChoice {
    brush(
        id,
        DrawingTool::Brush,
        name,
        description,
        diameter,
        strength,
        BrushSettings {
            opacity_pressure: true,
            size_minimum_u16: percent(50),
            opacity_minimum_u16: percent(15),
            hardness_u16: percent(hardness),
            material,
            ..SOFT
        },
    )
}

const fn motif(
    id: &'static str,
    name: &'static str,
    description: &'static str,
    diameter: u16,
    (shape, direction): (TipShape, TipDirection),
    spacing: u8,
    scatter: u8,
) -> BrushChoice {
    brush(
        id,
        DrawingTool::Brush,
        name,
        description,
        diameter,
        100,
        BrushSettings {
            size_pressure: false,
            opacity_pressure: false,
            material: BrushMaterial {
                shape,
                direction,
                spacing,
                scatter,
                size_jitter: if scatter > 0 { 42 } else { 0 },
                ..PLAIN
            },
            ..HARD
        },
    )
}

const PENCILS: &[BrushChoice] = &[
    brush(
        "pencil.2h",
        DrawingTool::Pencil,
        "2H 샤프펜슬",
        "가늘고 옅게 밑그림을 그립니다",
        2,
        100,
        BrushSettings::for_pencil_template(PencilTemplate::Mechanical2H),
    ),
    {
        let mut pencil = brush(
            "pencil.2b",
            DrawingTool::Pencil,
            "2B 연필",
            "진한 선으로 그리거나 명암을 쌓습니다",
            5,
            100,
            BrushSettings::for_pencil_template(PencilTemplate::Graphite2B),
        );
        pencil.values.pencil_template = PencilTemplate::Graphite2B;
        pencil
    },
];

const PENS: &[BrushChoice] = &[
    brush(
        "pen.1",
        DrawingTool::Pen,
        "잉크 펜",
        "필압에 따라 굵기와 농도가 변합니다",
        10,
        100,
        PEN,
    ),
    brush(
        "pen.2",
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
        "pen.3",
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
        "pen.4",
        DrawingTool::Pen,
        "반투명 마커",
        "일정한 폭으로 칠하고 획을 겹쳐 농도를 쌓습니다",
        28,
        9,
        BrushSettings {
            size_pressure: false,
            opacity_pressure: false,
            hardness_u16: percent(56),
            material: BrushMaterial {
                spacing: 10,
                ..PLAIN
            },
            ..PEN
        },
    ),
    brush(
        "pen.5",
        DrawingTool::Pen,
        "드라이 잉크",
        "종이 결이 드러나는 잉크 선",
        12,
        100,
        BrushSettings {
            opacity_pressure: false,
            material: BrushMaterial {
                grain: Grain::Paper,
                depth: 94,
                flow: 70,
                ..PLAIN
            },
            ..PEN
        },
    ),
    brush(
        "pen.6",
        DrawingTool::Pen,
        "넓은 펜촉",
        "사선으로 깎인 펜촉으로 방향에 따라 굵기를 바꿉니다",
        24,
        100,
        BrushSettings {
            opacity_pressure: false,
            size_pressure: false,
            material: BrushMaterial {
                shape: TipShape::Flat,
                angle: 224,
                aspect: 27,
                spacing: 6,
                ..PLAIN
            },
            ..PEN
        },
    ),
];

const PAINT: &[BrushChoice] = &[
    brush(
        "brush.1",
        DrawingTool::Brush,
        "단단한 원형",
        "또렷한 가장자리로 칠하고 필압으로 굵기를 바꿉니다",
        5,
        100,
        HARD,
    ),
    brush(
        "brush.23",
        DrawingTool::Brush,
        "기본 원형",
        "가운데 절반은 진하게, 가장자리는 투명하게 칠합니다. 경도로 중심 폭을 바꿉니다",
        40,
        100,
        BrushSettings {
            hardness_u16: percent(50),
            opacity_pressure: false,
            ..HARD
        },
    ),
    brush(
        "brush.2",
        DrawingTool::Brush,
        "부드러운 원형",
        "필압으로 굵기와 농도를 함께 조절합니다",
        24,
        100,
        SOFT,
    ),
    brush(
        "brush.3",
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
        "brush.4",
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
        "brush.5",
        DrawingTool::Brush,
        "겹칠 붓",
        "색을 반투명하게 쌓고 필압으로 폭을 조절합니다",
        32,
        18,
        BrushSettings {
            opacity_pressure: false,
            size_minimum_u16: percent(25),
            hardness_u16: percent(57),
            ..SOFT
        },
    ),
    brush(
        "brush.6",
        DrawingTool::Brush,
        "명암 붓",
        "가볍게 눌러도 폭을 유지하며 명암을 넣습니다",
        64,
        21,
        BrushSettings {
            size_minimum_u16: percent(70),
            hardness_u16: percent(54),
            ..SOFT
        },
    ),
    media(
        "brush.7",
        "혼색 붓",
        "살짝 누르면 밑색을 끌고 강하게 누르면 전경색을 얹습니다",
        44,
        100,
        73,
        BrushMaterial {
            direction: TipDirection::Path,
            aspect: 80,
            pickup: 96,
            flow: 68,
            spacing: 14,
            ..PLAIN
        },
    ),
    media(
        "brush.8",
        "거친 유채",
        "붓털과 캔버스 결을 남기면서 현재 레이어의 색을 섞습니다",
        62,
        96,
        89,
        BrushMaterial {
            shape: TipShape::Bristle,
            direction: TipDirection::Path,
            aspect: 65,
            grain: Grain::Canvas,
            depth: 92,
            pickup: 53,
            flow: 67,
            spacing: 12,
            ..PLAIN
        },
    ),
    media(
        "brush.9",
        "납작 붓",
        "넓고 각진 면을 한 방향으로 쌓습니다",
        48,
        88,
        65,
        BrushMaterial {
            shape: TipShape::Flat,
            angle: 235,
            aspect: 52,
            spacing: 11,
            flow: 62,
            ..PLAIN
        },
    ),
    media(
        "brush.10",
        "목탄",
        "펜을 기울여 종이 위에 넓은 명암을 쌓습니다",
        38,
        88,
        82,
        BrushMaterial {
            shape: TipShape::Chalk,
            direction: TipDirection::Tilt,
            aspect: 74,
            grain: Grain::Paper,
            flow: 48,
            depth: 97,
            scale: 2,
            spacing: 13,
            ..PLAIN
        },
    ),
    media(
        "brush.11",
        "마른 붓",
        "평행한 붓털 자국을 획 방향으로 남깁니다",
        45,
        93,
        80,
        BrushMaterial {
            shape: TipShape::Bristle,
            direction: TipDirection::Path,
            grain: Grain::Paper,
            depth: 88,
            flow: 58,
            spacing: 17,
            ..PLAIN
        },
    ),
    media(
        "brush.12",
        "옅은 번짐",
        "흐린 가장자리로 밑색을 가볍게 끌어 덧칠합니다",
        80,
        45,
        39,
        BrushMaterial {
            grain: Grain::Paper,
            depth: 43,
            scale: 2,
            pickup: 80,
            flow: 22,
            spacing: 15,
            ..PLAIN
        },
    ),
    media(
        "brush.13",
        "모래",
        "고운 입자를 흩뿌립니다",
        64,
        96,
        72,
        BrushMaterial {
            grain: Grain::Speckle,
            depth: 100,
            flow: 65,
            spacing: 26,
            ..PLAIN
        },
    ),
    media(
        "brush.14",
        "망점",
        "문서에 고정된 망점으로 채웁니다",
        55,
        100,
        92,
        BrushMaterial {
            grain: Grain::Dots,
            depth: 100,
            scale: 2,
            ..PLAIN
        },
    ),
    media(
        "brush.15",
        "사선",
        "일정한 사선으로 명암을 넣습니다",
        52,
        100,
        92,
        BrushMaterial {
            grain: Grain::Hatch,
            depth: 100,
            scale: 2,
            ..PLAIN
        },
    ),
    motif(
        "brush.16",
        "풀숲",
        "높이가 다른 풀을 심습니다",
        64,
        (TipShape::Grass, TipDirection::Fixed),
        27,
        28,
    ),
    motif(
        "brush.17",
        "잎사귀",
        "방향이 다른 잎을 흩뿌립니다",
        38,
        (TipShape::Leaf, TipDirection::Random),
        42,
        90,
    ),
    motif(
        "brush.18",
        "구름",
        "뭉게구름의 외곽을 만듭니다",
        110,
        (TipShape::Cloud, TipDirection::Fixed),
        36,
        32,
    ),
    motif(
        "brush.19",
        "별",
        "크기와 각도가 다른 별을 찍습니다",
        38,
        (TipShape::Star, TipDirection::Random),
        108,
        78,
    ),
    motif(
        "brush.20",
        "반짝임",
        "가느다란 빛을 흩뿌립니다",
        52,
        (TipShape::Spark, TipDirection::Fixed),
        90,
        98,
    ),
    motif(
        "brush.21",
        "꽃잎",
        "꽃 모양을 무작위로 돌려 찍습니다",
        40,
        (TipShape::Petal, TipDirection::Random),
        92,
        64,
    ),
    motif(
        "brush.22",
        "내 도장",
        "붓끝에서 16 × 16 도안을 편집하고 프리셋으로 저장하세요",
        32,
        (TipShape::Stamp, TipDirection::Fixed),
        115,
        0,
    ),
];

const WET: &[BrushChoice] = &[
    brush(
        "wet.1",
        DrawingTool::Brush,
        "문지르기",
        "기존 색을 획 방향으로 끕니다",
        5,
        100,
        SMUDGE,
    ),
    brush(
        "wet.2",
        DrawingTool::Brush,
        "흐리기",
        "붓이 닿은 색의 경계를 흐립니다",
        20,
        100,
        BLUR,
    ),
    brush(
        "wet.3",
        DrawingTool::Brush,
        "살짝 섞기",
        "넓은 붓으로 색을 조금씩 끌어 섞습니다",
        40,
        28,
        BrushSettings {
            size_minimum_u16: percent(65),
            hardness_u16: percent(25),
            ..SMUDGE
        },
    ),
    brush(
        "wet.4",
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
        "eraser.1",
        DrawingTool::Eraser,
        "단단한 지우개",
        "선명한 경계로 지웁니다",
        5,
        100,
        ERASER,
    ),
    brush(
        "eraser.2",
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
        "eraser.3",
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
        "eraser.4",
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
    brush(
        "eraser.5",
        DrawingTool::Eraser,
        "목탄 지우개",
        "종이 결을 남겨가며 옅게 지웁니다",
        36,
        54,
        BrushSettings {
            material: BrushMaterial {
                grain: Grain::Paper,
                depth: 91,
                scale: 2,
                flow: 56,
                ..PLAIN
            },
            ..ERASER
        },
    ),
];

#[must_use]
pub const fn choices(tool: DrawingTool, mode: BrushMode) -> &'static [BrushChoice] {
    match tool {
        DrawingTool::Pencil => PENCILS,
        DrawingTool::Pen => PENS,
        DrawingTool::Brush if mode.is_wet() => WET,
        DrawingTool::Brush => PAINT,
        DrawingTool::Eraser => ERASERS,
        _ => &[],
    }
}
