//! Screen-space normal field of the glass surface.
//!
//! The surface is described by a height profile near the edge (see [`crate::optics`]).
//! From that profile each pixel gets a 3D normal: the xy part tilts outwards along
//! the SDF gradient, the z part faces the viewer. The normal feeds refraction, the
//! Fresnel rim term and the specular edge line, so all three agree on where the
//! bevel is and how steep it is.

use crate::optics::surface_slope;

/// Surface normal at one pixel of the glass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceNormal {
    /// Unit normal in screen space: x right, y down, z towards the viewer.
    pub normal: [f32; 3],
    /// Cosine of the angle between the view ray `(0, 0, 1)` and the normal.
    pub cos_i: f32,
}

impl SurfaceNormal {
    /// The flat, face-on normal of the glass centre.
    pub const FLAT: Self = Self {
        normal: [0.0, 0.0, 1.0],
        cos_i: 1.0,
    };
}

/// Normal at `depth` pixels inside the glass edge.
///
/// `outward` is the unit SDF gradient at the point (pointing out of the shape).
/// The flat centre of the glass has zero slope and therefore the face-on normal;
/// the slope, and with it the tilt, grows towards the edge and peaks at the bevel.
pub fn normal_at(depth: f32, bevel: f32, outward: [f32; 2]) -> SurfaceNormal {
    let slope = surface_slope(depth, bevel);
    if slope <= 0.0 {
        return SurfaceNormal::FLAT;
    }
    let inv = 1.0 / (1.0 + slope * slope).sqrt();
    SurfaceNormal {
        normal: [outward[0] * slope * inv, outward[1] * slope * inv, inv],
        cos_i: inv,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optics::MAX_SLOPE;

    #[test]
    fn centre_normal_is_face_on() {
        let n = normal_at(100.0, 28.0, [1.0, 0.0]);
        assert_eq!(n, SurfaceNormal::FLAT);
        assert_eq!(n.cos_i, 1.0);
    }

    #[test]
    fn normal_is_unit_length_and_tilts_outward() {
        let n = normal_at(0.0, 28.0, [0.0, -1.0]);
        let len = (n.normal[0].powi(2) + n.normal[1].powi(2) + n.normal[2].powi(2)).sqrt();
        assert!((len - 1.0).abs() < 1e-4, "len {len}");
        // Tilt follows the outward direction, not its opposite.
        assert!(
            n.normal[1] < -0.5 && n.normal[0].abs() < 1e-5,
            "n {:?}",
            n.normal
        );
        assert!((n.normal[2] - n.cos_i).abs() < 1e-6);
    }

    #[test]
    fn steepest_bevel_matches_the_reference_angle() {
        let n = normal_at(0.0, 28.0, [1.0, 0.0]);
        let expected = 1.0 / (1.0 + MAX_SLOPE * MAX_SLOPE).sqrt();
        assert!(
            (n.cos_i - expected).abs() < 1e-4,
            "cos_i {} vs {expected}",
            n.cos_i
        );
    }
}
