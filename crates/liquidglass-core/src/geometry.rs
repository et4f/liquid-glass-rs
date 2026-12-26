//! Shape geometry as signed distance fields (SDF).
//!
//! Simple shapes use analytic SDFs, so no distance-field texture is needed and
//! the result stays sharp at any resolution. A group fuses its shapes with a
//! smooth minimum, which produces the "drops of liquid merge" look.

/// Signed distance: negative inside the shape. Coordinates are in pixels.
pub trait Shape {
    /// Signed distance from `(x, y)` to the shape edge; negative inside.
    fn sdf(&self, x: f32, y: f32) -> f32;
    /// `[min_x, min_y, max_x, max_y]`
    fn bbox(&self) -> [f32; 4];
}

/// A circle: centre `(cx, cy)` and radius `r`, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    /// Centre x in pixels.
    pub cx: f32,
    /// Centre y in pixels.
    pub cy: f32,
    /// Radius in pixels.
    pub r: f32,
}

impl Shape for Circle {
    fn sdf(&self, x: f32, y: f32) -> f32 {
        ((x - self.cx).powi(2) + (y - self.cy).powi(2)).sqrt() - self.r
    }
    fn bbox(&self) -> [f32; 4] {
        [
            self.cx - self.r,
            self.cy - self.r,
            self.cx + self.r,
            self.cy + self.r,
        ]
    }
}

/// A rectangle centred at `(cx, cy)` with half extents and a corner radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundedRect {
    /// Centre x in pixels.
    pub cx: f32,
    /// Centre y in pixels.
    pub cy: f32,
    /// Half width in pixels.
    pub hw: f32,
    /// Half height in pixels.
    pub hh: f32,
    /// Corner radius in pixels (clamped to the half extents).
    pub r: f32,
}

impl RoundedRect {
    /// Build from a top-left corner, a size and a corner radius, all in pixels.
    pub fn from_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Self {
        Self {
            cx: x + w * 0.5,
            cy: y + h * 0.5,
            hw: w * 0.5,
            hh: h * 0.5,
            r,
        }
    }
}

impl Shape for RoundedRect {
    fn sdf(&self, x: f32, y: f32) -> f32 {
        let r = self.r.max(0.0).min(self.hw).min(self.hh);
        let qx = (x - self.cx).abs() - self.hw + r;
        let qy = (y - self.cy).abs() - self.hh + r;
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
    }
    fn bbox(&self) -> [f32; 4] {
        [
            self.cx - self.hw,
            self.cy - self.hh,
            self.cx + self.hw,
            self.cy + self.hh,
        ]
    }
}

/// One of the basic shapes, for collections that mix circles and rectangles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShapeKind {
    /// A circle.
    Circle(Circle),
    /// A rounded rectangle.
    RoundedRect(RoundedRect),
}

impl Shape for ShapeKind {
    fn sdf(&self, x: f32, y: f32) -> f32 {
        match self {
            ShapeKind::Circle(s) => s.sdf(x, y),
            ShapeKind::RoundedRect(s) => s.sdf(x, y),
        }
    }
    fn bbox(&self) -> [f32; 4] {
        match self {
            ShapeKind::Circle(s) => s.bbox(),
            ShapeKind::RoundedRect(s) => s.bbox(),
        }
    }
}

impl From<Circle> for ShapeKind {
    fn from(s: Circle) -> Self {
        ShapeKind::Circle(s)
    }
}
impl From<RoundedRect> for ShapeKind {
    fn from(s: RoundedRect) -> Self {
        ShapeKind::RoundedRect(s)
    }
}

/// Polynomial smooth minimum (quadratic). `k` is the blend width in pixels.
pub fn smooth_min(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b + (a - b) * h - k * h * (1.0 - h)
}

/// A set of shapes drawn as one piece of glass.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeGroup {
    /// Shapes fused into this group.
    pub shapes: Vec<ShapeKind>,
    /// Width of the liquid bridge between overlapping shapes. `0` keeps hard edges.
    pub blend: f32,
}

impl ShapeGroup {
    /// Shapes that keep their individual outlines.
    pub fn new(shapes: impl IntoIterator<Item = ShapeKind>) -> Self {
        Self {
            shapes: shapes.into_iter().collect(),
            blend: 0.0,
        }
    }

    /// Shapes that fuse like drops of liquid where they come within `blend` px.
    pub fn fused(shapes: impl IntoIterator<Item = ShapeKind>, blend: f32) -> Self {
        Self {
            shapes: shapes.into_iter().collect(),
            blend,
        }
    }

    /// Signed distance of the fused group: the smooth minimum over all shapes.
    pub fn sdf(&self, x: f32, y: f32) -> f32 {
        let mut iter = self.shapes.iter();
        let Some(first) = iter.next() else {
            return f32::INFINITY;
        };
        iter.fold(first.sdf(x, y), |d, s| {
            smooth_min(d, s.sdf(x, y), self.blend)
        })
    }

    /// Signed distance plus its normalised gradient (pointing outward).
    pub fn sdf_gradient(&self, x: f32, y: f32) -> (f32, [f32; 2]) {
        let d = self.sdf(x, y);
        const E: f32 = 0.35;
        let gx = self.sdf(x + E, y) - self.sdf(x - E, y);
        let gy = self.sdf(x, y + E) - self.sdf(x, y - E);
        let len = (gx * gx + gy * gy).sqrt();
        let g = if len > 1e-6 {
            [gx / len, gy / len]
        } else {
            [0.0, -1.0]
        };
        (d, g)
    }

    /// `[min_x, min_y, max_x, max_y]` covering every shape and the blend width.
    pub fn bbox(&self) -> [f32; 4] {
        let mut out = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for s in &self.shapes {
            let b = s.bbox();
            out[0] = out[0].min(b[0]);
            out[1] = out[1].min(b[1]);
            out[2] = out[2].max(b[2]);
            out[3] = out[3].max(b[3]);
        }
        let pad = self.blend * 0.5;
        [out[0] - pad, out[1] - pad, out[2] + pad, out[3] + pad]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_distance() {
        let r = RoundedRect {
            cx: 100.0,
            cy: 100.0,
            hw: 50.0,
            hh: 40.0,
            r: 10.0,
        };
        assert_eq!(r.sdf(100.0, 100.0), -40.0);
        assert!((r.sdf(150.0, 100.0)).abs() < 1e-3);
        assert!((r.sdf(200.0, 100.0) - 50.0).abs() < 1e-3);
    }

    #[test]
    fn corner_radius_rounds_the_corner() {
        let r = RoundedRect {
            cx: 0.0,
            cy: 0.0,
            hw: 50.0,
            hh: 50.0,
            r: 20.0,
        };
        // The sharp corner of the bounding box lies outside a rounded rect.
        assert!(r.sdf(50.0, 50.0) > 5.0);
    }

    #[test]
    fn from_rect_matches_centre_form() {
        let a = RoundedRect::from_rect(10.0, 20.0, 100.0, 40.0, 8.0);
        let b = RoundedRect {
            cx: 60.0,
            cy: 40.0,
            hw: 50.0,
            hh: 20.0,
            r: 8.0,
        };
        assert_eq!(a, b);
    }

    #[test]
    fn fused_shapes_grow_a_bridge() {
        let a = Circle {
            cx: 0.0,
            cy: 0.0,
            r: 30.0,
        };
        let b = Circle {
            cx: 64.0,
            cy: 0.0,
            r: 30.0,
        };
        let mid = (32.0, 0.0);
        assert!(ShapeGroup::new([a.into(), b.into()]).sdf(mid.0, mid.1) > 0.0);
        assert!(ShapeGroup::fused([a.into(), b.into()], 20.0).sdf(mid.0, mid.1) < 0.0);
    }

    #[test]
    fn gradient_points_outward() {
        let g = ShapeGroup::new([Circle {
            cx: 0.0,
            cy: 0.0,
            r: 50.0,
        }
        .into()]);
        let (d, grad) = g.sdf_gradient(50.0, 0.0);
        assert!(d.abs() < 1e-2);
        assert!((grad[0] - 1.0).abs() < 1e-2 && grad[1].abs() < 1e-2);
    }
}
