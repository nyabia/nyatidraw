/// Filters are mutually exclusive. The existing HSV and brightness adjustments
/// can still be combined with one another.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ImageFilter {
    #[default]
    None,
    Levels {
        black: u8,
        white: u8,
        gamma_percent: u16,
    },
    Balance {
        red: i16,
        green: i16,
        blue: i16,
    },
    Grayscale {
        amount: u8,
    },
    Invert {
        amount: u8,
    },
    GradientMap {
        shadows: [u8; 3],
        lights: [u8; 3],
        amount: u8,
    },
    Threshold {
        cutoff: u8,
        amount: u8,
    },
    Posterize {
        steps: u8,
        amount: u8,
    },
    Noise {
        amount: u8,
        scale: u8,
    },
    Mosaic {
        block: u8,
        amount: u8,
    },
    Sharpen {
        radius: u8,
        amount: u16,
    },
    PixelOutline {
        width: u8,
        color: [u8; 3],
        amount: u8,
    },
}

impl ImageFilter {
    #[must_use]
    pub fn is_valid(self) -> bool {
        match self {
            Self::None => true,
            Self::Levels {
                black,
                white,
                gamma_percent,
            } => black < white && (10..=300).contains(&gamma_percent),
            Self::Balance { red, green, blue } => [red, green, blue]
                .into_iter()
                .all(|v| (-100..=100).contains(&v)),
            Self::Grayscale { amount }
            | Self::Invert { amount }
            | Self::GradientMap { amount, .. }
            | Self::Threshold { amount, .. } => amount <= 100,
            Self::Posterize { steps, amount } => (2..=64).contains(&steps) && amount <= 100,
            Self::Noise { amount, scale } => (1..=16).contains(&scale) && amount <= 100,
            Self::Mosaic { block, amount } => {
                block.is_power_of_two() && (2..=64).contains(&block) && amount <= 100
            }
            Self::Sharpen { radius, amount } => (1..=16).contains(&radius) && amount <= 300,
            Self::PixelOutline { width, amount, .. } => (1..=16).contains(&width) && amount <= 100,
        }
    }

    #[must_use]
    pub fn is_identity(self) -> bool {
        match self {
            Self::None => true,
            Self::Levels {
                black,
                white,
                gamma_percent,
            } => (black, white, gamma_percent) == (0, 255, 100),
            Self::Balance { red, green, blue } => [red, green, blue] == [0; 3],
            Self::Sharpen { amount, .. } => amount == 0,
            Self::Grayscale { amount }
            | Self::Invert { amount }
            | Self::GradientMap { amount, .. }
            | Self::Threshold { amount, .. }
            | Self::Posterize { amount, .. }
            | Self::Noise { amount, .. }
            | Self::Mosaic { amount, .. }
            | Self::PixelOutline { amount, .. } => amount == 0,
        }
    }
}
