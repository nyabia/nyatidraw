/// Undo gpui-pre-linux 0.3.12's XI2 divisor. Recheck the adapter on upgrade.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn x11_physical_pixel(logical: f32, scale: f64) -> f64 {
    const FIXED_ONE: f32 = 65536.0;
    const GPUI_DIVISOR: f32 = 65535.0;
    let physical = f64::from(logical) * scale * f64::from(GPUI_DIVISOR / FIXED_ONE);
    let nearest = physical.round();
    // Only a bit-identical round trip is evidence of an integer hardware position.
    let encoded = nearest as f32 * FIXED_ONE / GPUI_DIVISOR / scale as f32;
    if encoded.to_bits() == logical.to_bits() {
        nearest
    } else {
        physical
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xi2_conversion_separates_real_subpixels_from_integer_stair_steps() {
        for scale in [1_f32, 1.25, 1.5, 2.] {
            for p in [
                502_f32,
                -335.,
                1543.,
                0.,
                502.25,
                -335.5,
                502. + 1. / 256.,
                1. / 65536.,
            ] {
                let logical = p * 65536. / 65535. / scale;
                let actual = x11_physical_pixel(logical, f64::from(scale));
                assert_eq!(
                    actual.fract().abs() < f64::EPSILON,
                    p.fract().abs() < f32::EPSILON
                );
                assert!((actual - f64::from(p)).abs() <= f64::from(p.abs() * f32::EPSILON));
            }
        }
    }
}
