//! Direct3D 11 and DirectComposition renderer for liquid glass.

#![warn(missing_docs)]

pub mod app;
pub mod overlay;
pub mod render;
pub mod shader;
pub mod timer;

pub use app::{GlassControl, GlassItem};
pub use overlay::{HitRegion, Overlay, OverlayConfig};
pub use render::{
    backdrop_margin, read_texture_rgba8, read_texture_scrgb_f32, BackdropEncoding, Device,
    GlassParams, GlassRenderer, OutputEncoding,
};
pub use timer::GpuTimer;
