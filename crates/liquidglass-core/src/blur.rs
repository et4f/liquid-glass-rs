//! A reference blur pyramid.
//!
//! Each level is a progressively blurrier copy of the backdrop. A sample at an
//! arbitrary blur radius takes the two nearest levels and blends them, which is
//! how the GPU version will sample a mip chain. Levels here are built with box
//! filters at full resolution: fine for validating the look on the CPU, not for
//! shipping.

use crate::backdrop::Backdrop;

/// A stack of progressively blurrier copies of a backdrop (see module docs).
pub struct BlurPyramid {
    sharp: Backdrop,
    /// Level `i` has an approximate blur radius of `2^i` pixels.
    levels: Vec<Backdrop>,
}

impl BlurPyramid {
    /// Build `levels` blur levels from `src` (box filters at full resolution).
    pub fn new(src: &Backdrop, levels: usize) -> Self {
        let mut built = Vec::with_capacity(levels);
        let mut current = src.clone();
        for i in 0..levels {
            let radius = if i == 0 { 1 } else { 1 << (i - 1) };
            current = box_blur(&box_blur(&current, radius), radius);
            built.push(current.clone());
        }
        Self {
            sharp: src.clone(),
            levels: built,
        }
    }

    /// Sample one colour channel at a given blur radius.
    pub fn sample_channel(&self, x: f32, y: f32, radius: f32, c: usize) -> f32 {
        let n = self.levels.len();
        if n == 0 || radius < 1.0 {
            return self.sharp.sample(x, y)[c];
        }
        let pos = radius.log2().min((n - 1) as f32);
        let i = pos.floor() as usize;
        let frac = pos - i as f32;
        // Level `i` has radius 2^i; the level below it is the sharp image at i = 0.
        let a = if i == 0 {
            self.sharp.sample(x, y)[c]
        } else {
            self.levels[i - 1].sample(x, y)[c]
        };
        let b = self.levels[i].sample(x, y)[c];
        a + (b - a) * frac
    }
}

/// Separable box blur with a running sum in each direction.
fn box_blur(src: &Backdrop, radius: usize) -> Backdrop {
    if radius == 0 {
        return src.clone();
    }
    let w = src.width;
    let h = src.height;
    let span = (2 * radius + 1) as f32;
    let mut tmp = src.px.clone();

    for y in 0..h {
        let row = y * w;
        let mut sum = [0.0f32; 4];
        // The window is clamped at the borders, so index 0 is counted several times.
        for k in -(radius as i32)..=(radius as i32) {
            let x = k.clamp(0, w as i32 - 1) as usize;
            for ch in 0..4 {
                sum[ch] += src.px[row + x][ch];
            }
        }
        for x in 0..w {
            let out = &mut tmp[row + x];
            *out = sum;
            for v in out.iter_mut() {
                *v /= span;
            }
            let add = src.px[row + (x + radius + 1).min(w - 1)];
            let sub = src.px[row + x.saturating_sub(radius)];
            for (s, (a, b)) in sum.iter_mut().zip(add.iter().zip(sub.iter())) {
                *s += a - b;
            }
        }
    }

    let mut out = tmp.clone();
    for x in 0..w {
        let mut sum = [0.0f32; 4];
        for k in -(radius as i32)..=(radius as i32) {
            let y = k.clamp(0, h as i32 - 1) as usize;
            for (s, t) in sum.iter_mut().zip(&tmp[y * w + x]) {
                *s += t;
            }
        }
        for y in 0..h {
            let o = &mut out[y * w + x];
            *o = sum;
            for v in o.iter_mut() {
                *v /= span;
            }
            let add = tmp[(y + radius + 1).min(h - 1) * w + x];
            let sub = tmp[y.saturating_sub(radius) * w + x];
            for (s, (a, b)) in sum.iter_mut().zip(add.iter().zip(sub.iter())) {
                *s += a - b;
            }
        }
    }
    Backdrop {
        width: w,
        height: h,
        px: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_image_stays_flat() {
        let src = Backdrop::new(16, 16, [0.25, 0.5, 0.75, 1.0]);
        let p = BlurPyramid::new(&src, 4);
        for r in [1.0, 2.5, 6.0, 12.0] {
            let v = p.sample_channel(7.3, 9.1, r, 1);
            assert!((v - 0.5).abs() < 1e-4);
        }
    }

    #[test]
    fn blur_averages_a_contrasting_image() {
        let mut src = Backdrop::new(64, 1, [1.0; 4]);
        for px in &mut src.px[32..64] {
            *px = [0.0, 0.0, 0.0, 1.0];
        }
        let p = BlurPyramid::new(&src, 5);
        let mid = p.sample_channel(32.0, 0.5, 8.0, 0);
        assert!((mid - 0.5).abs() < 0.05, "mid {mid}");
    }

    #[test]
    fn larger_radius_blurs_more() {
        let mut src = Backdrop::new(64, 1, [1.0; 4]);
        for px in &mut src.px[32..64] {
            *px = [0.0, 0.0, 0.0, 1.0];
        }
        let p = BlurPyramid::new(&src, 5);
        // 4 px from the edge on the white side: a small radius still sees mostly white,
        // a large one averages in the black side.
        let near_edge = p.sample_channel(28.0, 0.5, 2.0, 0) - p.sample_channel(28.0, 0.5, 16.0, 0);
        assert!(near_edge > 0.1, "difference {near_edge}");
    }
}
