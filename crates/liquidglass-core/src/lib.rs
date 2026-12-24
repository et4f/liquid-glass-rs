//! Platform-independent optics for liquid glass.
//!
//! The core never touches a GPU or a window. It works on linear-light RGBA
//! pixels and plain `f32` math, so the same equations can be unit-tested on the
//! CPU and ported verbatim to the shader in `liquidglass-d3d11`.
//!
//! Layers inside this crate:
//! * [`geometry`] – analytic SDF shapes and shape groups.
//! * [`normal`] – screen-space normal field derived from the bevel profile.
//! * [`optics`] – Snell refraction of the bevel, per-channel dispersion offsets.
//! * [`fresnel`] – Schlick Fresnel reflectance for the rim.
//! * [`material`] – material parameters, defaults, ranges and sanitising.
//! * [`animation`] – time-driven material transitions (caller supplies `t`).
//! * [`blur`] / [`backdrop`] / [`color`] – CPU reference plumbing.
//! * [`render`] – CPU reference compositor used by tests and examples.

#![warn(missing_docs)]

pub mod animation;
pub mod backdrop;
pub mod blur;
pub mod color;
pub mod fresnel;
pub mod geometry;
pub mod material;
pub mod normal;
pub mod optics;
pub mod render;

pub use animation::{blend, blend_eased, Easing};
pub use fresnel::{rim_strength, schlick};
pub use geometry::{Circle, RoundedRect, Shape, ShapeGroup, ShapeKind};
pub use material::Material;
pub use normal::{normal_at, SurfaceNormal};
pub use optics::{refraction, surface_slope, MAX_SLOPE};
pub use render::{composite, Glass};
