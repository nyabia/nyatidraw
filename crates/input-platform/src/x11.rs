/// Undo the XI2 divisor in `gpui_platform_linux` 0.3.0. Recheck on upgrade.
#[must_use]
pub fn x11_physical_pixel(logical: f32, scale: f64) -> f64 {
    f64::from(logical) * scale * (65535.0 / 65536.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xi2_conversion_keeps_subpixel_detail_across_display_scaling() {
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
                assert!((actual - f64::from(p)).abs() <= f64::from(p.abs() * f32::EPSILON));
            }
        }
    }
}
