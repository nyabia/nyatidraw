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
        CONTINUOUS_PENCIL_ENGINE_VERSION
        | PENCIL_ENGINE_VERSION
        | crate::TAPERED_PENCIL_ENGINE_VERSION
        | crate::TAPERED_CONTINUOUS_PENCIL_ENGINE_VERSION
        | crate::SPEED_TAPER_PENCIL_ENGINE_VERSION
        | crate::SPEED_TAPER_CONTINUOUS_PENCIL_ENGINE_VERSION => Some(PENCIL_GRAIN_VERSION),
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
        material: crate::BrushMaterial::PLAIN,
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
    let modern = matches!(
        preset.engine_version,
        PENCIL_ENGINE_VERSION
            | crate::TAPERED_PENCIL_ENGINE_VERSION
            | crate::SPEED_TAPER_PENCIL_ENGINE_VERSION
    );
    let (size_response, tone_response) = if !modern {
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
    let no_contact =
        modern && effective == 0.0 && (preset.size_pressure || preset.opacity_pressure);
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
        surface: crate::DabSurface::Graphite(PencilGrain {
            deposit: (minimum + range * if continuous { 1.0 } else { deposit_pressure }).round()
                as u8,
            origin: [0, 0],
            undercoat: preset.engine_version == 5,
            continuous,
        }),
    }
}
