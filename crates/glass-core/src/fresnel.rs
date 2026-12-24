//! Fresnel reflection approximation for the glass rim.
//!
//! The glass is a dielectric with a small normal-incidence reflectance `F0`
//! (about 0.04 for n = 1.5). Reflection strength follows Schlick's approximation
//! `F(θ) = F0 + (1 - F0) (1 - cosθ)^5`. Both the CPU reference renderer and the
//! GPU shader use [`rim_strength`], which is 0 on the flat centre of the glass
//! and 1 at the steepest bevel angle the lens model allows.

use crate::color::clamp01;

/// Normal-incidence reflectance of ordinary glass (n = 1.5).
pub const GLASS_F0: f32 = 0.04;

/// Cosine of the steepest bevel slope (75°, i.e. `1 / sqrt(1 + MAX_SLOPE^2)`).
pub const COS_I_STEEPEST: f32 = 0.2588;

/// Schlick's approximation of Fresnel reflectance for a dielectric.
pub fn schlick(cos_theta: f32, f0: f32) -> f32 {
    let c = clamp01(cos_theta);
    let m = 1.0 - c;
    f0 + (1.0 - f0) * m * m * m * m * m
}

/// Reflection strength of the rim in `0..=1`.
///
/// `cos_i` is the cosine of the angle between the view ray and the surface
/// normal. Flat glass (face-on) gives 0; the steepest bevel gives 1. The
/// result only depends weakly on the refractive index through `F0`, so it is
/// normalised against the steepest slope instead of exposing `F0`.
pub fn rim_strength(cos_i: f32) -> f32 {
    let f = schlick(cos_i, GLASS_F0);
    let f_steep = schlick(COS_I_STEEPEST, GLASS_F0);
    ((f - GLASS_F0) / (f_steep - GLASS_F0)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schlick_endpoints_and_monotonicity() {
        assert!((schlick(1.0, GLASS_F0) - GLASS_F0).abs() < 1e-6);
        assert!((schlick(0.0, GLASS_F0) - 1.0).abs() < 1e-6);
        let mut prev = schlick(0.0, GLASS_F0);
        for i in 0..=10 {
            let c = i as f32 / 10.0;
            let f = schlick(c, GLASS_F0);
            assert!(
                f <= prev + 1e-6,
                "schlick must not grow as cos grows (cos {c}: {f} > {prev})"
            );
            prev = f;
        }
    }

    #[test]
    fn rim_is_zero_on_flat_glass_and_one_at_the_steepest_bevel() {
        assert_eq!(rim_strength(1.0), 0.0);
        assert!((rim_strength(COS_I_STEEPEST) - 1.0).abs() < 1e-4);
        let mid = rim_strength(0.6);
        assert!(mid > 0.0 && mid < 1.0, "mid {mid}");
    }

    #[test]
    fn rim_stays_in_range_when_clamped() {
        for c in [-1.0, 0.0, 0.2, 1.0, 2.0] {
            let r = rim_strength(c);
            assert!((0.0..=1.0).contains(&r), "cos {c} -> {r}");
        }
    }
}
