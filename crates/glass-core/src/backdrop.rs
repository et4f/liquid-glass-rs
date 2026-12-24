//! A backdrop image in linear RGBA. This is what a glass surface samples.

/// Row-major linear RGBA pixels, non-premultiplied, alpha in `0..=1`.
#[derive(Clone, Debug, PartialEq)]
pub struct Backdrop {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Row-major pixels, `width * height` entries of linear RGBA.
    pub px: Vec<[f32; 4]>,
}

impl Backdrop {
    /// A backdrop of the given size filled with one colour.
    pub fn new(width: usize, height: usize, fill: [f32; 4]) -> Self {
        Self {
            width,
            height,
            px: vec![fill; width * height],
        }
    }

    /// Nearest-neighbour sample with edge clamp. Coordinates are pixel centres.
    pub fn get(&self, x: i32, y: i32) -> [f32; 4] {
        let x = x.clamp(0, self.width as i32 - 1) as usize;
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        self.px[y * self.width + x]
    }

    /// Bilinear sample with edge clamp.
    pub fn sample(&self, x: f32, y: f32) -> [f32; 4] {
        let x = x - 0.5;
        let y = y - 0.5;
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        let x0 = x0 as i32;
        let y0 = y0 as i32;
        let a = self.get(x0, y0);
        let b = self.get(x0 + 1, y0);
        let c = self.get(x0, y0 + 1);
        let d = self.get(x0 + 1, y0 + 1);
        let mut out = [0.0; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bot = c[i] + (d[i] - c[i]) * fx;
            out[i] = top + (bot - top) * fy;
        }
        out
    }
}

/// Build a backdrop from 8-bit sRGB RGB pixels.
pub fn from_srgb8(width: usize, height: usize, rgb: &[[u8; 3]]) -> Backdrop {
    let mut px = Vec::with_capacity(width * height);
    for p in rgb {
        px.push([
            crate::color::srgb_to_linear(p[0] as f32 / 255.0),
            crate::color::srgb_to_linear(p[1] as f32 / 255.0),
            crate::color::srgb_to_linear(p[2] as f32 / 255.0),
            1.0,
        ]);
    }
    Backdrop { width, height, px }
}

/// Convert linear RGBA to 8-bit sRGB RGB.
pub fn to_srgb8(img: &Backdrop) -> Vec<[u8; 3]> {
    img.px
        .iter()
        .map(|p| {
            let mut out = [0u8; 3];
            for i in 0..3 {
                out[i] = (crate::color::linear_to_srgb(p[i].clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
            }
            out
        })
        .collect()
}
