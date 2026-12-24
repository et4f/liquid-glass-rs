//! The lens model.
//!
//! The rim of the glass is modelled as a quarter-round bevel rising from the
//! edge towards the centre. A view ray enters the bevel, bends by Snell's law,
//! and lands on the backdrop at a displaced position. The slab is treated as
//! having uniform optical thickness, so the displacement follows the surface
//! slope instead of the local height. That keeps the lensing strongest near the
//! edge, which is what the effect looks like on Apple's glass.
//!
//! ```text
//! profile, seen from the side with the edge on the left
//!
//!         ________________
//!        /                |
//!       /   bevel         |   flat centre: no displacement
//!      /
//! ```

/// Steepest surface slope allowed, tan(75°). Past this the bevel turns into the
/// near-vertical edge of the glass, where the model stops being useful.
pub const MAX_SLOPE: f32 = 3.7321;

/// Refractive index offsets for red, green and blue. Dispersion scales these.
pub const CHANNEL_IOR: [f32; 3] = [-0.5, 0.0, 0.5];

/// Slope of the bevel surface at `depth` pixels inside the edge.
/// Zero at the inner end of the bevel and steepest at the edge.
pub fn surface_slope(depth: f32, bevel: f32) -> f32 {
    if depth >= bevel || bevel <= 0.0 {
        return 0.0;
    }
    let t = (depth.max(0.0) / bevel).clamp(0.0, 1.0);
    // Quarter-circle height profile h(t) = sqrt(1 - (1 - t)^2).
    let h = (1.0 - (1.0 - t) * (1.0 - t)).max(1e-4).sqrt();
    ((1.0 - t) / h).min(MAX_SLOPE)
}

/// Per-channel sample offsets for red, green and blue, in pixels.
pub type ChannelOffsets = [[f32; 2]; 3];

/// Compute where each colour channel should sample the backdrop.
///
/// * `depth`: distance inside the glass edge in pixels.
/// * `inward`: unit vector from this point towards the interior.
///
/// Returns the per-channel sample offsets, plus the cosine of the angle between
/// the view ray and the surface normal. Offsets point inward, so the rim shows
/// a slightly magnified view of what is behind it.
pub fn refraction(
    depth: f32,
    inward: [f32; 2],
    material: &crate::material::Material,
) -> (ChannelOffsets, f32) {
    let slope = surface_slope(depth, material.bevel);
    if slope <= 0.0 {
        return ([[0.0; 2]; 3], 1.0);
    }
    // The normal field owns the geometry: tilt outwards along the SDF gradient.
    let outward = [-inward[0], -inward[1]];
    let surface = crate::normal::normal_at(depth, material.bevel, outward);
    let n_out = [surface.normal[0], surface.normal[1]];
    let cos_i = surface.cos_i;

    let mut offsets: ChannelOffsets = [[0.0; 2]; 3];
    for c in 0..3 {
        let ior = (material.ior + material.dispersion * CHANNEL_IOR[c]).max(1.0);
        let eta = 1.0 / ior;
        let sin2_t = eta * eta * (1.0 - cos_i * cos_i);
        let cos_t = (1.0 - sin2_t).max(0.0).sqrt();
        // Refracted direction t = eta * i + (eta * cos_i - cos_t) * n, with i = (0, 0, -1).
        let k = eta * cos_i - cos_t;
        let t_xy = [k * n_out[0], k * n_out[1]];
        let t_z = -eta + k * cos_i;
        let run = material.thickness / (-t_z).max(1e-4);
        offsets[c] = [t_xy[0] * run, t_xy[1] * run];
    }
    (offsets, cos_i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::Material;

    #[test]
    fn slope_peaks_at_the_edge() {
        let m = Material::regular();
        assert_eq!(surface_slope(m.bevel, m.bevel), 0.0);
        assert_eq!(surface_slope(m.bevel * 2.0, m.bevel), 0.0);
        assert!(surface_slope(0.0, m.bevel) > surface_slope(m.bevel * 0.5, m.bevel));
    }

    #[test]
    fn centre_is_not_displaced() {
        let m = Material::regular();
        let (offsets, cos_i) = refraction(m.bevel + 1.0, [1.0, 0.0], &m);
        assert_eq!(offsets, [[0.0; 2]; 3]);
        assert_eq!(cos_i, 1.0);
    }

    #[test]
    fn rim_displaces_inwards() {
        let m = Material::regular();
        let (offsets, cos_i) = refraction(m.bevel * 0.15, [1.0, 0.0], &m);
        let g = offsets[1];
        assert!(g[0] > 2.0 && g[1].abs() < 1e-3, "green offset {g:?}");
        assert!(cos_i < 1.0);
    }

    #[test]
    fn blue_bends_more_than_red() {
        let m = Material::regular();
        let (offsets, _) = refraction(m.bevel * 0.15, [1.0, 0.0], &m);
        assert!(offsets[2][0] > offsets[1][0] && offsets[1][0] > offsets[0][0]);
        // Fringes should stay small relative to the lensing itself.
        assert!(offsets[2][0] - offsets[0][0] < offsets[1][0] * 0.2);
    }

    #[test]
    fn higher_ior_bends_more() {
        let m = Material::regular();
        let dense = Material { ior: 1.8, ..m };
        let (a, _) = refraction(m.bevel * 0.15, [1.0, 0.0], &m);
        let (b, _) = refraction(m.bevel * 0.15, [1.0, 0.0], &dense);
        assert!(b[1][0] > a[1][0]);
    }
}
