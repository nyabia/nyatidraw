use crate::{BrushDab, BrushMaterial, BrushPreset, PencilGrain, RoundBrushStroke, unit};
use nyatidraw_api::{Grain, TipDirection, TipShape};
use nyatidraw_input::StylusSample;
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DabSurface {
    Smooth,
    Graphite(PencilGrain),
    Material(Imprint),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Imprint {
    pub shape: TipShape,
    pub stamp: nyatidraw_api::Stamp,
    pub grain: Grain,
    pub angle: u16,
    pub aspect: u8,
    pub variant: u8,
    pub depth: u8,
    pub scale: u8,
    pub pickup: u8,
    pub origin: [u16; 2],
}

impl Imprint {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(super) fn translate_paper(&mut self, delta: [i64; 2]) {
        let repeat = match self.grain {
            Grain::Smooth => return,
            Grain::Hatch => 6,
            Grain::Dots => 5,
            Grain::Canvas | Grain::Paper | Grain::Speckle => {
                for (base, shift) in self.origin.iter_mut().zip(delta) {
                    *base = base.wrapping_add(shift as u16);
                }
                return;
            }
        };
        // A 16-bit wrap would split periods such as 10 px at the document origin.
        let period = repeat * i64::from(self.scale.max(1));
        for (base, shift) in self.origin.iter_mut().zip(delta) {
            *base = (i64::from(*base) + shift.rem_euclid(period)).rem_euclid(period) as u16;
        }
    }
}

impl BrushPreset {
    #[must_use]
    pub fn with_material(mut self, material: BrushMaterial) -> Self {
        if material == BrushMaterial::PLAIN {
            return self;
        }
        self.engine_version = match (
            material.taper.active(),
            material.taper.by_speed,
            self.engine_version,
        ) {
            (false, _, _) => crate::MATERIAL_ENGINE_VERSION,
            (true, true, crate::PENCIL_ENGINE_VERSION) => crate::SPEED_TAPER_PENCIL_ENGINE_VERSION,
            (true, true, crate::CONTINUOUS_PENCIL_ENGINE_VERSION) => {
                crate::SPEED_TAPER_CONTINUOUS_PENCIL_ENGINE_VERSION
            }
            (true, true, _) => crate::SPEED_TAPER_ENGINE_VERSION,
            (true, false, crate::PENCIL_ENGINE_VERSION) => crate::TAPERED_PENCIL_ENGINE_VERSION,
            (true, false, crate::CONTINUOUS_PENCIL_ENGINE_VERSION) => {
                crate::TAPERED_CONTINUOUS_PENCIL_ENGINE_VERSION
            }
            (true, false, _) => crate::TAPERED_ENGINE_VERSION,
        };
        self.material = material;
        if material.without_taper() == BrushMaterial::PLAIN {
            return self;
        }
        self.flow = f32::from(material.flow) / 100.0;
        if material.spacing != 0 {
            self.spacing_ratio = f32::from(material.spacing) / 100.0;
        }
        self
    }

    #[must_use]
    pub fn wide_contact(&self) -> bool {
        self.engine_version == crate::WIDE_ROUND_ENGINE_VERSION
            || (matches!(
                self.engine_version,
                crate::MATERIAL_ENGINE_VERSION
                    | crate::TAPERED_ENGINE_VERSION
                    | crate::SPEED_TAPER_ENGINE_VERSION
            ) && self.size_px > 400.0)
    }

    pub(super) fn imprinted(&self) -> bool {
        self.engine_version == crate::MATERIAL_ENGINE_VERSION
            || (matches!(
                self.engine_version,
                crate::TAPERED_ENGINE_VERSION | crate::SPEED_TAPER_ENGINE_VERSION
            ) && self.material.without_taper() != BrushMaterial::PLAIN)
    }
}

fn variation(seed: u64, index: u64) -> u64 {
    let mut n = seed.wrapping_add(index.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    n ^ (n >> 31)
}

impl RoundBrushStroke {
    pub(super) fn contact(
        &self,
        sample: StylusSample,
        index: u64,
        direction: [f64; 2],
    ) -> BrushDab {
        let mut dab = crate::base_dab(&self.preset, sample);
        if self.preset.imprinted() {
            let random = variation(self.random_seed, index);
            apply(
                self.preset.material,
                &mut dab,
                sample,
                index,
                direction,
                random,
            );
        }
        dab
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn apply(
    material: BrushMaterial,
    dab: &mut BrushDab,
    sample: StylusSample,
    index: u64,
    [dx, dy]: [f64; 2],
    random: u64,
) {
    let noise = random.to_le_bytes();
    let mut aspect = material.aspect;
    let rotation = match material.direction {
        TipDirection::Path if dx != 0.0 || dy != 0.0 => dy.atan2(dx) as f32,
        TipDirection::Fixed | TipDirection::Path => 0.0,
        TipDirection::Tilt => sample
            .tilt
            .filter(|axes| axes.iter().all(|a| a.is_finite()))
            .map_or(0.0, |[x, y]| {
                let tilt = unit(x.hypot(y) / 75.0);
                aspect = (f32::from(material.aspect) * (1.0 - 0.67 * tilt))
                    .round()
                    .max(1.0) as u8;
                if tilt > 0.01 { y.atan2(x) } else { 0.0 }
            }),
        TipDirection::Random => TAU * f32::from(noise[0]) / 256.0,
    };
    if index > 0 && material.scatter > 0 {
        let radius = f64::from(dab.radius_px) * f64::from(material.scatter) / 100.;
        let offset = |v: u8| radius * (f64::from(v) / 127.5 - 1.);
        dab.center.x += offset(noise[1]);
        dab.center.y += offset(noise[2]);
    }
    dab.radius_px *= 1.0 - (f32::from(material.size_jitter) / 100.) * f32::from(noise[3]) / 255.;
    dab.surface = DabSurface::Material(Imprint {
        shape: material.shape,
        stamp: material.stamp,
        grain: material.grain,
        aspect,
        angle: ((rotation.rem_euclid(TAU) * (65_536.0 / TAU)) as u16)
            .wrapping_add(u16::from(material.angle) << 8),
        depth: material.depth,
        scale: material.scale,
        variant: noise[4],
        pickup: (f32::from(material.pickup) * (1.0 - unit(sample.pressure) * 0.85)).round() as u8,
        origin: [0; 2],
    });
}
