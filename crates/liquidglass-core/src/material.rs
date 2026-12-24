//! Glass material parameters.
//!
//! All lengths are in pixels at 1x scale; callers scale them by the display
//! scale factor before use. Every field has a documented range; [`Material::sanitized`]
//! clamps values into those ranges and [`Material::normalized`] additionally
//! normalises `light_dir`.
//!
//! | field | meaning | range | default (`regular`) |
//! |---|---|---|---|
//! | `bevel` | width of the curved rim (lensing only happens here) | `0..=512` | 28 |
//! | `thickness` | optical thickness of the slab | `0..=256` | 14 |
//! | `ior` | refractive index for green | `1.0..=2.5` | 1.5 |
//! | `dispersion` | refractive index spread, blue minus red | `0.0..=0.5` | 0.06 |
//! | `blur` | backdrop blur radius over the whole surface | `0..=128` | 6 |
//! | `exposure` | multiplier on the lensed backdrop | `0.0..=4.0` | 1.08 |
//! | `saturation` | saturation multiplier on the lensed backdrop | `0.0..=4.0` | 1.15 |
//! | `tint` | transmission colour multiplied into the glass | `0.0..=2.0` | 1,1,1 |
//! | `tint_amount` | how strongly `tint` is applied | `0.0..=1.0` | 0 |
//! | `rim_light` | strength of the lit rim | `0.0..=4.0` | 0.9 |
//! | `rim_shadow` | strength of the shaded rim | `0.0..=4.0` | 0.35 |
//! | `light_dir` | direction from the glass to the light, screen space y down | unit | (-0.4,-0.8) |
//! | `shadow_alpha` | drop shadow opacity | `0.0..=1.0` | 0.28 |
//! | `shadow_blur` | drop shadow blur radius | `0..=256` | 18 |
//! | `shadow_offset` | drop shadow offset | `-512..=512` | (0,6) |

/// Documented legal range of [`Material::ior`].
pub const IOR_RANGE: [f32; 2] = [1.0, 2.5];
/// Documented legal range of [`Material::dispersion`].
pub const DISPERSION_RANGE: [f32; 2] = [0.0, 0.5];
/// Documented legal range of [`Material::bevel`] and [`Material::thickness`], in pixels.
pub const SIZE_RANGE: [f32; 2] = [0.0, 512.0];
/// Documented legal range of [`Material::blur`], in pixels.
pub const BLUR_RANGE: [f32; 2] = [0.0, 128.0];

/// Glass material parameters (fields, ranges and defaults in the module table).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Width of the curved rim. Lensing only happens inside this band. Range `0..=512` px.
    pub bevel: f32,
    /// Optical thickness of the slab. Larger values push the lensed sample further. Range `0..=256` px.
    pub thickness: f32,
    /// Refractive index for green. Range `1.0..=2.5`.
    pub ior: f32,
    /// Refractive index spread, blue minus red. Produces colour fringes at the rim. Range `0.0..=0.5`.
    pub dispersion: f32,
    /// Blur radius in pixels over the whole surface. Range `0..=128`.
    pub blur: f32,
    /// Multiplier applied to the lensed backdrop. Range `0.0..=4.0`.
    pub exposure: f32,
    /// Saturation multiplier applied to the lensed backdrop. Range `0.0..=4.0`.
    pub saturation: f32,
    /// Tint colour multiplied into the glass, blended by `tint_amount`. Range `0.0..=2.0` per channel.
    pub tint: [f32; 3],
    /// How strongly `tint` is applied. Range `0.0..=1.0`.
    pub tint_amount: f32,
    /// Strength of the bright rim on the side facing the light. Range `0.0..=4.0`.
    pub rim_light: f32,
    /// Strength of the dark rim on the side away from the light. Range `0.0..=4.0`.
    pub rim_shadow: f32,
    /// Unit direction from the glass towards the light source. Screen space, y down.
    pub light_dir: [f32; 2],
    /// Drop shadow opacity. Range `0.0..=1.0`.
    pub shadow_alpha: f32,
    /// Drop shadow blur radius in pixels. Range `0..=256`.
    pub shadow_blur: f32,
    /// Drop shadow offset in pixels. Range `-512..=512`.
    pub shadow_offset: [f32; 2],
}

impl Material {
    /// The everyday material: lightly frosted, soft lensing at the rim.
    pub fn regular() -> Self {
        Self {
            bevel: 28.0,
            thickness: 14.0,
            ior: 1.5,
            dispersion: 0.06,
            blur: 6.0,
            exposure: 1.08,
            saturation: 1.15,
            tint: [1.0, 1.0, 1.0],
            tint_amount: 0.0,
            rim_light: 0.9,
            rim_shadow: 0.35,
            light_dir: [-0.4, -0.8],
            shadow_alpha: 0.28,
            shadow_blur: 18.0,
            shadow_offset: [0.0, 6.0],
        }
    }

    /// Nearly clear, with stronger lensing for use over rich imagery.
    pub fn clear() -> Self {
        Self {
            blur: 1.5,
            thickness: 16.0,
            exposure: 1.12,
            saturation: 1.2,
            rim_shadow: 0.25,
            ..Self::regular()
        }
    }

    /// Clamp every field into its documented range without touching `light_dir` length.
    pub fn sanitized(mut self) -> Self {
        self.bevel = self.bevel.clamp(0.0, 512.0);
        self.thickness = self.thickness.clamp(0.0, 256.0);
        self.ior = self.ior.clamp(IOR_RANGE[0], IOR_RANGE[1]);
        self.dispersion = self
            .dispersion
            .clamp(DISPERSION_RANGE[0], DISPERSION_RANGE[1]);
        self.blur = self.blur.clamp(BLUR_RANGE[0], BLUR_RANGE[1]);
        self.exposure = self.exposure.clamp(0.0, 4.0);
        self.saturation = self.saturation.clamp(0.0, 4.0);
        for c in &mut self.tint {
            *c = c.clamp(0.0, 2.0);
        }
        self.tint_amount = self.tint_amount.clamp(0.0, 1.0);
        self.rim_light = self.rim_light.clamp(0.0, 4.0);
        self.rim_shadow = self.rim_shadow.clamp(0.0, 4.0);
        self.shadow_alpha = self.shadow_alpha.clamp(0.0, 1.0);
        self.shadow_blur = self.shadow_blur.clamp(0.0, 256.0);
        self.shadow_offset = [
            self.shadow_offset[0].clamp(-512.0, 512.0),
            self.shadow_offset[1].clamp(-512.0, 512.0),
        ];
        self
    }

    /// Scale the pixel-valued length fields for a display scale factor (e.g. 1.5 at
    /// 150 % DPI scaling). `bevel`, `thickness`, `blur`, `shadow_blur` and
    /// `shadow_offset` are multiplied by `factor`; `ior`, `dispersion`, `exposure`,
    /// `saturation`, `tint`, `tint_amount`, `rim_light`, `rim_shadow` and
    /// `light_dir` are dimensionless and left untouched. The result is sanitised.
    pub fn scaled(mut self, factor: f32) -> Self {
        let f = if factor.is_finite() {
            factor.max(0.0)
        } else {
            1.0
        };
        self.bevel *= f;
        self.thickness *= f;
        self.blur *= f;
        self.shadow_blur *= f;
        self.shadow_offset = [self.shadow_offset[0] * f, self.shadow_offset[1] * f];
        self.sanitized()
    }

    /// Sanitise all fields and normalise `light_dir` to unit length.
    pub fn normalized(mut self) -> Self {
        self = self.sanitized();
        let [x, y] = self.light_dir;
        let len = (x * x + y * y).sqrt();
        if len > 1e-6 {
            self.light_dir = [x / len, y / len];
        } else {
            self.light_dir = [-0.4, -0.8];
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_dir_is_unit_length() {
        let m = Material::regular().normalized();
        let [x, y] = m.light_dir;
        assert!((x * x + y * y - 1.0).abs() < 1e-5);
    }

    #[test]
    fn presets_are_already_in_range() {
        for m in [Material::regular(), Material::clear()] {
            assert_eq!(m.sanitized(), m);
        }
    }

    #[test]
    fn scaled_multiplies_only_length_fields() {
        let m = Material::regular();
        let s = m.scaled(2.0);
        assert_eq!(s.bevel, m.bevel * 2.0);
        assert_eq!(s.thickness, m.thickness * 2.0);
        assert_eq!(s.blur, m.blur * 2.0);
        assert_eq!(s.shadow_blur, m.shadow_blur * 2.0);
        assert_eq!(
            s.shadow_offset,
            [m.shadow_offset[0] * 2.0, m.shadow_offset[1] * 2.0]
        );
        assert_eq!(s.ior, m.ior);
        assert_eq!(s.dispersion, m.dispersion);
        assert_eq!(s.exposure, m.exposure);
        assert_eq!(s.saturation, m.saturation);
        assert_eq!(s.rim_light, m.rim_light);
        assert_eq!(s.rim_shadow, m.rim_shadow);
        assert_eq!(s.light_dir, m.light_dir);
        // Unit scale is the identity for an in-range preset.
        assert_eq!(m.scaled(1.0), m);
        // Extreme factors are clamped into the documented ranges, never NaN.
        let big = m.scaled(1000.0);
        assert_eq!(big.shadow_offset, [0.0, 512.0]);
        assert_eq!(m.scaled(f32::NAN).ior, m.ior);
    }

    #[test]
    fn sanitized_clamps_out_of_range_values() {
        let wild = Material {
            bevel: -5.0,
            thickness: 9999.0,
            ior: 0.2,
            dispersion: 9.0,
            blur: -1.0,
            exposure: 100.0,
            saturation: -2.0,
            tint: [5.0, -1.0, 1.0],
            tint_amount: 3.0,
            rim_light: 99.0,
            rim_shadow: -3.0,
            light_dir: [0.0, 0.0],
            shadow_alpha: 2.0,
            shadow_blur: 1e6,
            shadow_offset: [-9999.0, 9999.0],
        };
        let s = wild.sanitized();
        assert_eq!(s.bevel, 0.0);
        assert_eq!(s.thickness, 256.0);
        assert_eq!(s.ior, IOR_RANGE[0]);
        assert_eq!(s.dispersion, DISPERSION_RANGE[1]);
        assert_eq!(s.blur, 0.0);
        assert_eq!(s.exposure, 4.0);
        assert_eq!(s.saturation, 0.0);
        assert_eq!(s.tint, [2.0, 0.0, 1.0]);
        assert_eq!(s.tint_amount, 1.0);
        assert_eq!(s.rim_light, 4.0);
        assert_eq!(s.rim_shadow, 0.0);
        assert_eq!(s.shadow_alpha, 1.0);
        assert_eq!(s.shadow_blur, 256.0);
        assert_eq!(s.shadow_offset, [-512.0, 512.0]);
        // A zero light direction falls back to the default instead of producing NaNs.
        assert_eq!(wild.normalized().light_dir, [-0.4, -0.8]);
    }
}
