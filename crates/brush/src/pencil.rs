//! `NyatiDraw`'s bounded upright dry-pencil model, not a physical graphite solver.
//! No external brush implementation or image assets are used.
use crate::{BrushDab, BrushPreset, BrushPresetId, pressure_factor, unit};
use nyatidraw_input::{Point, StylusSample};

pub const CONTINUOUS_PENCIL_ENGINE_VERSION: u32 = 7;
pub const PENCIL_ENGINE_VERSION: u32 = 8;
pub const PENCIL_PRESET_SCHEMA_VERSION: u32 = 3;
pub const PENCIL_GRAIN_VERSION: u8 = 3;
/// One immutable procedural paper for v3. It does not restart for each stroke.
pub const PENCIL_PAPER_SEED: u32 = 0x4e59_4154;

#[must_use]
pub const fn pencil_grain_version(engine: u32) -> Option<u8> {
    match engine {
        3 => Some(1),
        5 => Some(2),
        CONTINUOUS_PENCIL_ENGINE_VERSION | PENCIL_ENGINE_VERSION => Some(PENCIL_GRAIN_VERSION),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PencilKind {
    Mechanical2H,
    Graphite2B,
}

impl PencilKind {
    #[must_use]
    pub const fn preset_id(self) -> BrushPresetId {
        BrushPresetId(match self {
            Self::Mechanical2H => 0x4e59_4154_4950_454e_4349_4c00_0000_0001,
            Self::Graphite2B => 0x4e59_4154_4950_454e_4349_4c00_0000_0002,
        })
    }

    #[must_use]
    pub const fn from_preset_id(id: BrushPresetId) -> Option<Self> {
        if id.0 == Self::Mechanical2H.preset_id().0 {
            Some(Self::Mechanical2H)
        } else if id.0 == Self::Graphite2B.preset_id().0 {
            Some(Self::Graphite2B)
        } else {
            None
        }
    }
}

/// The two supported immutable material identities; UI controls may override
/// size/opacity and pressure axes, but identity never means round-tip hardness.
#[must_use]
pub const fn pencil_preset(kind: PencilKind) -> BrushPreset {
    let (size_px, flow, spacing_ratio, size_min_ratio) = match kind {
        PencilKind::Mechanical2H => (2.0, 0.32, 0.15, 0.82),
        PencilKind::Graphite2B => (5.0, 0.65, 0.12, 0.35),
    };
    BrushPreset {
        id: kind.preset_id(),
        schema_version: PENCIL_PRESET_SCHEMA_VERSION,
        engine_version: PENCIL_ENGINE_VERSION,
        size_px,
        opacity: 1.0,
        flow,
        spacing_ratio,
        size_pressure: true,
        opacity_pressure: true,
        size_min_ratio,
        opacity_min_ratio: 0.05,
        hardness: 1.0,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PencilGrain {
    /// Pressure-mapped graphite reaching paper valleys, in integer [0,255].
    pub deposit: u8,
    /// Raster surface origin modulo 2^32 document pixels. Never a view origin.
    pub origin: [u32; 2],
    /// v5 retains a one-UNORM-step graphite undercoat inside the tip footprint.
    pub undercoat: bool,
    /// v7 modulates continuous graphite with paper instead of thresholding it.
    pub continuous: bool,
}

pub(super) fn valid_preset(preset: &BrushPreset) -> bool {
    preset.schema_version == PENCIL_PRESET_SCHEMA_VERSION
        && PencilKind::from_preset_id(preset.id).is_some()
        && preset.size_px.is_finite()
        && (0.1..=200.0).contains(&preset.size_px)
        && preset.spacing_ratio.is_finite()
        && (0.01..=4.0).contains(&preset.spacing_ratio)
        && [
            preset.opacity,
            preset.flow,
            preset.size_min_ratio,
            preset.opacity_min_ratio,
        ]
        .into_iter()
        .all(|value| value.is_finite() && (0.0..=1.0).contains(&value))
        && preset.hardness.to_bits() == 1.0_f32.to_bits()
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn dab_for(preset: &BrushPreset, sample: StylusSample) -> BrushDab {
    let continuous = preset.engine_version >= CONTINUOUS_PENCIL_ENGINE_VERSION;
    let effective = unit(sample.pressure);
    let pressure = if continuous {
        effective.sqrt()
    } else {
        effective
    };
    let kind = PencilKind::from_preset_id(preset.id).unwrap_or(PencilKind::Mechanical2H);
    let (size_response, tone_response) = if preset.engine_version < PENCIL_ENGINE_VERSION {
        (pressure, pressure)
    } else if effective == 0.0 {
        (0.0, 0.0)
    } else {
        let contact_width = match kind {
            PencilKind::Mechanical2H => 0.68,
            PencilKind::Graphite2B => 0.32,
        };
        (
            contact_width + (1.0 - contact_width) * pressure,
            0.08 + 0.92 * pressure.sqrt(),
        )
    };
    let size = pressure_factor(preset.size_pressure, preset.size_min_ratio, size_response);
    let deposit_pressure = pressure_factor(
        preset.opacity_pressure,
        preset.opacity_min_ratio,
        tone_response,
    );
    let no_contact = preset.engine_version == PENCIL_ENGINE_VERSION
        && effective == 0.0
        && (preset.size_pressure || preset.opacity_pressure);
    let (minimum, range) = match kind {
        PencilKind::Mechanical2H => (80.0, 128.0),
        PencilKind::Graphite2B => (128.0, 127.0),
    };
    // Upright fallback is intentional for ALL v3 inputs. Raw tilt is currently
    // screen-space degrees, not a document-space tip direction; do not invent it.
    // A 1/16 px grid makes circle membership identical in CPU and WGSL integers.
    let quantize = |value: f64| (value * 16.0).round() / 16.0;
    BrushDab {
        center: Point {
            x: quantize(sample.position_document.x),
            y: quantize(sample.position_document.y),
        },
        radius_px: if continuous {
            preset.size_px * size * 0.5
        } else {
            ((preset.size_px * size * 0.5 * 16.0).round() / 16.0).max(0.0)
        },
        opacity: if no_contact {
            0.0
        } else {
            unit(preset.opacity) * deposit_pressure
        },
        flow: unit(preset.flow),
        hardness: 1.0,
        grain: Some(PencilGrain {
            deposit: (minimum + range * if continuous { 1.0 } else { deposit_pressure }).round()
                as u8,
            origin: [0, 0],
            undercoat: preset.engine_version == 5,
            continuous,
        }),
    }
}

/// Paper hash uses only wrapping integer operations shared verbatim as a
/// mathematical contract with WGSL. Tile signs and draw batching cannot reseed it.
#[must_use]
pub fn paper_tooth(x: u32, y: u32) -> u32 {
    let mut value = x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x85eb_ca6b) ^ PENCIL_PAPER_SEED;
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb_352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846c_a68b);
    value ^= value >> 16;
    value >> 24
}

/// Exact integer numerator for pencil coverage, denominator 16 * 255 = 4080.
/// Call with raster-local pixels and dabs translated using `BrushDab::to_local`.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn pencil_coverage_units(dab: BrushDab, x: u32, y: u32) -> u32 {
    let Some(grain) = dab.grain else {
        return 0;
    };
    let tooth = paper_tooth(
        x.wrapping_add(grain.origin[0]),
        y.wrapping_add(grain.origin[1]),
    );
    if grain.continuous {
        return continuous_coverage_units(dab, x, y, tooth);
    }
    let deposit = u32::from(grain.deposit)
        .saturating_sub(tooth)
        .max(u32::from(grain.undercoat));
    if deposit == 0 {
        return 0;
    }
    let cx = (dab.center.x * 16.0).round() as i64;
    let cy = (dab.center.y * 16.0).round() as i64;
    let radius = (f64::from(dab.radius_px) * 16.0).round() as i64;
    let mut count = 0;
    for dy in [2_i64, 6, 10, 14] {
        for dx in [2_i64, 6, 10, 14] {
            let dx = i64::from(x) * 16 + dx - cx;
            let dy = i64::from(y) * 16 + dy - cy;
            if dx * dx + dy * dy <= radius * radius {
                count += 1;
            }
        }
    }
    count * deposit
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn continuous_coverage_units(dab: BrushDab, x: u32, y: u32, tooth: u32) -> u32 {
    let pigment = u32::from(dab.grain.map_or(0, |grain| grain.deposit)) * (255 - tooth / 2) / 255;
    let radius = dab.radius_px;
    let left = x as f32 - dab.center.x as f32;
    let bottom = y as f32 - dab.center.y as f32;
    let mut area = 0.0;
    if radius < 1.0 {
        // Integrate the actual tiny circle, so a footprint between sample points
        // cannot disappear. Eight strips remain bounded to at most nine pixels.
        let low = bottom.max(-radius);
        let high = (bottom + 1.0).min(radius);
        let step = (high - low).max(0.0) / 8.0;
        for index in 0..8 {
            let ordinate = low + (index as f32 + 0.5) * step;
            let half_width = (radius * radius - ordinate * ordinate).max(0.0).sqrt();
            area += ((left + 1.0).min(half_width) - left.max(-half_width)).max(0.0) * step;
        }
    } else {
        for dy in [0.125_f32, 0.375, 0.625, 0.875] {
            for dx in [0.125_f32, 0.375, 0.625, 0.875] {
                let dx = left + dx;
                let dy = bottom + dy;
                if dx * dx + dy * dy <= radius * radius {
                    area += 1.0 / 16.0;
                }
            }
        }
    }
    (area.clamp(0.0, 1.0) * pigment as f32 * 16.0).round() as u32
}
