use crate::{BrushMode, DrawingTool};

macro_rules! brush_options {
    ($name:ident, $($value:ident),+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum $name { $($value),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$value),+];
            #[must_use]
            pub fn from_tag(tag: u8) -> Option<Self> {
                Self::ALL.get(usize::from(tag)).copied()
            }
        }
    };
}

// Wire tags also index the GPU brush functions. Append new options only.
brush_options!(
    TipShape, Round, Flat, Bristle, Leaf, Grass, Cloud, Star, Spark, Petal, Chalk, Stamp
);
brush_options!(Grain, Smooth, Paper, Canvas, Hatch, Dots, Speckle);
brush_options!(TipDirection, Fixed, Path, Tilt, Random);
brush_options!(TaperLength, Off, Short, Medium, Long);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StrokeTaper {
    pub start: TaperLength,
    pub end: TaperLength,
    pub by_speed: bool,
}

impl StrokeTaper {
    pub const NONE: Self = Self {
        start: TaperLength::Off,
        end: TaperLength::Off,
        by_speed: false,
    };

    #[must_use]
    pub fn active(self) -> bool {
        self.start != TaperLength::Off || self.end != TaperLength::Off
    }

    // Old records store just the two-bit direction. The high bit marks an
    // extended tag, so old readers reject it instead of dropping the taper.
    fn direction_tag(self, direction: TipDirection) -> u8 {
        if self.active() {
            0x80 | (u8::from(self.by_speed) << 6)
                | ((self.end as u8) << 4)
                | ((self.start as u8) << 2)
                | direction as u8
        } else {
            direction as u8
        }
    }

    fn decode_direction(tag: u8) -> Option<(TipDirection, Self)> {
        let direction = TipDirection::from_tag(tag & 3)?;
        let taper = Self {
            start: TaperLength::from_tag((tag >> 2) & 3)?,
            end: TaperLength::from_tag((tag >> 4) & 3)?,
            by_speed: tag & 0x40 != 0,
        };
        (taper.direction_tag(direction) == tag).then_some((direction, taper))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrushMaterial {
    pub taper: StrokeTaper,
    pub shape: TipShape,
    pub grain: Grain,
    pub direction: TipDirection,
    /// One turn is 256 steps.
    pub angle: u8,
    pub aspect: u8,
    pub depth: u8,
    pub scale: u8,
    /// In percent of the contact diameter. Zero inherits the tool's spacing.
    pub spacing: u8,
    pub flow: u8,
    pub scatter: u8,
    pub size_jitter: u8,
    pub pickup: u8,
    pub stamp: Stamp,
}

/// One bit per cell, row-major. The entire nib travels with the stroke.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Stamp(pub [u32; 8]);

impl Stamp {
    pub const HEART: Self = Self([
        0x0000_0000,
        0x3e7c_1c38,
        0x7ffe_7ffe,
        0x7ffe_7ffe,
        0x1ff8_3ffc,
        0x07e0_0ff0,
        0x0180_03c0,
        0x0000_0000,
    ]);
    #[must_use]
    pub fn get(self, x: u8, y: u8) -> bool {
        x < 16 && y < 16 && (self.0[usize::from(y / 2)] >> (x + (y % 2) * 16)) & 1 == 1
    }
    pub fn set(&mut self, x: u8, y: u8, on: bool) {
        if x < 16 && y < 16 {
            let row = &mut self.0[usize::from(y / 2)];
            let bit = 1 << (x + (y % 2) * 16);
            if on {
                *row |= bit;
            } else {
                *row &= !bit;
            }
        }
    }
    #[must_use]
    pub fn bytes(self) -> [u8; 32] {
        let mut bytes = [0; 32];
        for (dst, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(self.0) {
            *dst = word.to_le_bytes();
        }
        bytes
    }
}

impl BrushMaterial {
    pub const BYTES: usize = 12 + 32;
    pub const PLAIN: Self = Self {
        taper: StrokeTaper::NONE,
        shape: TipShape::Round,
        grain: Grain::Smooth,
        direction: TipDirection::Fixed,
        angle: 0,
        aspect: 100,
        depth: 0,
        scale: 1,
        spacing: 0,
        flow: 100,
        scatter: 0,
        size_jitter: 0,
        pickup: 0,
        stamp: Stamp::HEART,
    };

    #[must_use]
    pub fn without_taper(self) -> Self {
        Self {
            taper: StrokeTaper::NONE,
            ..self
        }
    }

    #[must_use]
    pub fn valid_for(self, tool: DrawingTool, mode: BrushMode) -> bool {
        self == Self::PLAIN
            || (tool == DrawingTool::Pencil && self.valid() && self.without_taper() == Self::PLAIN)
            || (self.valid()
                && !mode.is_wet()
                && matches!(
                    tool,
                    DrawingTool::Pen | DrawingTool::Brush | DrawingTool::Eraser
                )
                && (self.pickup == 0 || tool == DrawingTool::Brush))
    }

    #[must_use]
    pub fn valid(self) -> bool {
        (!self.taper.by_speed || self.taper.active())
            && (1..=100).contains(&self.aspect)
            && (1..=16).contains(&self.scale)
            && (1..=100).contains(&self.flow)
            && self.depth <= 100
            && self.scatter <= 100
            && self.pickup <= 100
            && self.size_jitter <= 95
            && (self.shape != TipShape::Stamp || self.stamp != Stamp::default())
    }

    #[must_use]
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        bytes[..12].copy_from_slice(&[
            self.shape as u8,
            self.grain as u8,
            self.taper.direction_tag(self.direction),
            self.angle,
            self.aspect,
            self.depth,
            self.scale,
            self.spacing,
            self.flow,
            self.scatter,
            self.size_jitter,
            self.pickup,
        ]);
        bytes[12..].copy_from_slice(&self.stamp.bytes());
        bytes
    }

    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (settings, image) = bytes.split_at_checked(12)?;
        let &[
            shape,
            grain,
            direction,
            angle,
            aspect,
            depth,
            scale,
            spacing,
            flow,
            scatter,
            size_jitter,
            pickup,
        ] = settings
        else {
            return None;
        };
        let image: &[[u8; 4]; 8] = image.as_chunks::<4>().0.try_into().ok()?;
        if bytes.len() != Self::BYTES {
            return None;
        }
        let (direction, taper) = StrokeTaper::decode_direction(direction)?;
        let value = Self {
            taper,
            shape: TipShape::from_tag(shape)?,
            grain: Grain::from_tag(grain)?,
            direction,
            angle,
            aspect,
            depth,
            scale,
            spacing,
            flow,
            scatter,
            size_jitter,
            pickup,
            stamp: Stamp(image.map(u32::from_le_bytes)),
        };
        value.valid().then_some(value)
    }
}

impl Default for BrushMaterial {
    fn default() -> Self {
        Self::PLAIN
    }
}
