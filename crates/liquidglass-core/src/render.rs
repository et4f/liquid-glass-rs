//! CPU reference renderer. It draws one piece of glass over a backdrop in
//! place: soft drop shadow outside, lensing, frost, tint and rim light inside.
//!
//! This exists to validate the optics without a GPU. The GPU pipeline will run
//! the same steps in a single pass over the glass bounding box.

use crate::backdrop::Backdrop;
use crate::blur::BlurPyramid;
use crate::color::{clamp01, luma, smoothstep};
use crate::geometry::ShapeGroup;
use crate::material::Material;
use crate::optics::refraction;

/// One piece of glass on the CPU reference renderer: a shape group and a material.
pub struct Glass {
    /// The glass outline.
    pub shape: ShapeGroup,
    /// The material (normalised on construction).
    pub material: Material,
}

impl Glass {
    /// Glass with the given shape and material (material is normalised).
    pub fn new(shape: ShapeGroup, material: Material) -> Self {
        Self {
            shape,
            material: material.normalized(),
        }
    }
}

/// Composite `glass` onto `backdrop`.
pub fn composite(backdrop: &mut Backdrop, pyramid: &BlurPyramid, glass: &Glass) {
    let m = &glass.material;
    let [x0, y0, x1, y1] = glass.shape.bbox();
    let reach = m.shadow_blur * 2.5 + m.shadow_offset[0].abs().max(m.shadow_offset[1].abs()) + 2.0;
    let min_x = (x0 - reach).max(0.0).floor() as usize;
    let min_y = (y0 - reach).max(0.0).floor() as usize;
    let max_x = (x1 + reach).min(backdrop.width as f32).ceil() as usize;
    let max_y = (y1 + reach).min(backdrop.height as f32).ceil() as usize;
    let light = m.light_dir;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let (d, outward) = glass.shape.sdf_gradient(px, py);

            // Drop shadow, only where there is no glass.
            let mut base = backdrop.px[y * backdrop.width + x];
            let coverage = clamp01(0.5 - d);
            if coverage < 1.0 && m.shadow_alpha > 0.0 {
                let shadow_d = glass
                    .shape
                    .sdf(px - m.shadow_offset[0], py - m.shadow_offset[1]);
                let mask = if m.shadow_blur > 0.0 {
                    1.0 - smoothstep(-m.shadow_blur, m.shadow_blur * 2.5, shadow_d)
                } else {
                    clamp01(0.5 - shadow_d)
                };
                let a = m.shadow_alpha * mask;
                for b in base.iter_mut().take(3) {
                    *b *= 1.0 - a;
                }
            }

            if coverage <= 0.0 {
                backdrop.px[y * backdrop.width + x] = base;
                continue;
            }

            // Lensing: each channel samples the blurred backdrop at its own offset.
            let inward = [-outward[0], -outward[1]];
            let (offsets, cos_i) = refraction(-d, inward, m);
            let mut col = [0.0f32; 3];
            for (c, o) in offsets.iter().enumerate().take(3) {
                col[c] = pyramid.sample_channel(px + o[0], py + o[1], m.blur, c);
            }

            // Tone: exposure and saturation.
            let lum = luma(col);
            for c in col.iter_mut() {
                *c = (lum + (*c - lum) * m.saturation) * m.exposure;
            }
            // Tint.
            let tint_strength = m.tint_amount;
            for (c, t) in col.iter_mut().zip(m.tint) {
                *c *= 1.0 + (t - 1.0) * tint_strength;
            }

            // Rim light and rim shadow. Strength comes from the Fresnel
            // approximation (0 on the flat centre, 1 at the steepest bevel) and is
            // split into a lit and a shaded side by the light direction.
            let facing = outward[0] * light[0] + outward[1] * light[1];
            let rim = crate::fresnel::rim_strength(cos_i);
            let lit = facing.max(0.0).powf(1.5) * rim * m.rim_light;
            let shade = (-facing).max(0.0).powf(1.5) * rim * m.rim_shadow;

            // The rim picks up the colour of what is behind it.
            let rim_lum = luma(col).clamp(0.0, 1.5);
            for c in col.iter_mut() {
                *c = *c * (1.0 - shade) + lit * (0.35 + rim_lum * 0.65);
            }

            // Thin specular line sitting just inside the edge, on the lit side.
            let edge_line = (-(d + 1.25) * (d + 1.25) / 0.9).exp()
                * facing.max(0.0).powf(0.75)
                * m.rim_light
                * 0.9;
            for c in col.iter_mut() {
                *c += edge_line;
            }

            let idx = y * backdrop.width + x;
            for c in 0..3 {
                backdrop.px[idx][c] = base[c] * (1.0 - coverage) + col[c] * coverage;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Circle;

    #[test]
    fn shadow_follows_horizontal_offset_outside_the_glass() {
        for blur in [0.0, 1.0] {
            let mut bg = Backdrop::new(40, 20, [1.0; 4]);
            let pyramid = BlurPyramid::new(&bg, 0);
            let shape = ShapeGroup::new([Circle {
                cx: 20.5,
                cy: 10.5,
                r: 5.0,
            }
            .into()]);
            let glass = Glass::new(
                shape,
                Material {
                    shadow_offset: [6.0, 0.0],
                    shadow_blur: blur,
                    shadow_alpha: 0.5,
                    ..Material::regular()
                },
            );
            composite(&mut bg, &pyramid, &glass);
            assert_eq!(bg.px[10 * 40 + 28][0], 0.5);
            assert_eq!(bg.px[10 * 40 + 12][0], 1.0);
            assert!(bg.px.iter().flatten().all(|c| c.is_finite()));
        }
    }

    #[test]
    fn far_pixels_are_untouched() {
        let mut bg = Backdrop::new(64, 64, [0.2, 0.4, 0.6, 1.0]);
        let pyramid = BlurPyramid::new(&bg, 3);
        let glass = Glass::new(
            ShapeGroup::new([Circle {
                cx: 20.0,
                cy: 20.0,
                r: 8.0,
            }
            .into()]),
            Material::regular(),
        );
        composite(&mut bg, &pyramid, &glass);
        assert_eq!(bg.px[63 * 64 + 63], [0.2, 0.4, 0.6, 1.0]);
    }

    #[test]
    fn glass_brightens_a_flat_backdrop() {
        let mut bg = Backdrop::new(128, 128, [0.2, 0.2, 0.2, 1.0]);
        let pyramid = BlurPyramid::new(&bg, 3);
        let glass = Glass::new(
            ShapeGroup::new([Circle {
                cx: 64.0,
                cy: 64.0,
                r: 40.0,
            }
            .into()]),
            Material::regular(),
        );
        composite(&mut bg, &pyramid, &glass);
        let centre = bg.px[64 * 128 + 64];
        assert!(
            centre[0] > 0.2 && (centre[0] - 0.2 * 1.08).abs() < 1e-3,
            "{centre:?}"
        );
        assert_eq!(centre[3], 1.0);
    }
}
