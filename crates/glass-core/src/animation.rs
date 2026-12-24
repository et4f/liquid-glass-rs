//! Time-driven material transitions.
//!
//! The core never reads a clock. Callers turn elapsed time into a normalised
//! progress value `t` in `0..=1` with whatever timer their platform provides and
//! pass it to [`blend`] / [`blend_eased`], which keeps the optics testable and
//! deterministic.

use crate::material::Material;

/// Easing curves for progress values in `0..=1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Easing {
    /// Constant speed.
    Linear,
    /// Slow start, slow end (cubic).
    EaseInOutCubic,
    /// Fast start, slow end (cubic).
    EaseOutCubic,
}

impl Easing {
    /// Map linear progress `t` to eased progress. Input is clamped to `0..=1`.
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Easing::Linear => t,
            Easing::EaseInOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            Easing::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
        }
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp2(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t)]
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp(a[0], b[0], t),
        lerp(a[1], b[1], t),
        lerp(a[2], b[2], t),
    ]
}

/// Interpolate every parameter between two materials. `t` is clamped to `0..=1`.
pub fn blend(from: &Material, to: &Material, t: f32) -> Material {
    let t = t.clamp(0.0, 1.0);
    Material {
        bevel: lerp(from.bevel, to.bevel, t),
        thickness: lerp(from.thickness, to.thickness, t),
        ior: lerp(from.ior, to.ior, t),
        dispersion: lerp(from.dispersion, to.dispersion, t),
        blur: lerp(from.blur, to.blur, t),
        exposure: lerp(from.exposure, to.exposure, t),
        saturation: lerp(from.saturation, to.saturation, t),
        tint: lerp3(from.tint, to.tint, t),
        tint_amount: lerp(from.tint_amount, to.tint_amount, t),
        rim_light: lerp(from.rim_light, to.rim_light, t),
        rim_shadow: lerp(from.rim_shadow, to.rim_shadow, t),
        light_dir: lerp2(from.light_dir, to.light_dir, t),
        shadow_alpha: lerp(from.shadow_alpha, to.shadow_alpha, t),
        shadow_blur: lerp(from.shadow_blur, to.shadow_blur, t),
        shadow_offset: lerp2(from.shadow_offset, to.shadow_offset, t),
    }
}

/// [`blend`] with an easing curve applied to `t` first.
pub fn blend_eased(from: &Material, to: &Material, t: f32, easing: Easing) -> Material {
    blend(from, to, easing.apply(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easings_hit_endpoints_and_stay_in_range() {
        for e in [Easing::Linear, Easing::EaseInOutCubic, Easing::EaseOutCubic] {
            assert!((e.apply(0.0) - 0.0).abs() < 1e-6);
            assert!((e.apply(1.0) - 1.0).abs() < 1e-6);
            for i in 0..=20 {
                let v = e.apply(i as f32 / 20.0);
                assert!((0.0..=1.0).contains(&v), "{e:?} at {i}: {v}");
            }
        }
        // Easing is clamped outside 0..=1.
        assert_eq!(Easing::EaseOutCubic.apply(2.0), 1.0);
        assert_eq!(Easing::EaseOutCubic.apply(-1.0), 0.0);
    }

    #[test]
    fn blend_endpoints_and_midpoint() {
        let a = Material::regular();
        let b = Material::clear();
        assert_eq!(blend(&a, &b, 0.0), a);
        assert_eq!(blend(&a, &b, 1.0), b);
        let mid = blend(&a, &b, 0.5);
        assert!((mid.blur - (a.blur + b.blur) * 0.5).abs() < 1e-5);
        assert!((mid.ior - a.ior).abs() < 1e-6);
        let m2 = blend_eased(&a, &b, 0.25, Easing::EaseOutCubic);
        let expected = blend(&a, &b, Easing::EaseOutCubic.apply(0.25));
        assert_eq!(m2, expected);
    }
}
