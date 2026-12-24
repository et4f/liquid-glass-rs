//! Reference render: a test pattern with and without glass, side by side.
//!
//! Run with `cargo run -p liquidglass-core --example reference`.
//! The image is written to `out/reference.png` next to the workspace root.

use std::path::PathBuf;

use liquidglass_core::backdrop::{from_srgb8, to_srgb8};
use liquidglass_core::blur::BlurPyramid;
use liquidglass_core::color::{linear_to_srgb, srgb_to_linear};
use liquidglass_core::{composite, Circle, Glass, Material, RoundedRect, ShapeGroup};

const HALF_W: usize = 600;
const HEIGHT: usize = 640;

struct Canvas {
    width: usize,
    height: usize,
    px: Vec<[u8; 3]>,
}

impl Canvas {
    fn new(width: usize, height: usize, fill: [u8; 3]) -> Self {
        Self {
            width,
            height,
            px: vec![fill; width * height],
        }
    }

    fn rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, color: [u8; 3]) {
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                self.px[y * self.width + x] = color;
            }
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, color: [u8; 3]) {
        let (x0, y0) = (
            (cx - r - 1.0).max(0.0) as usize,
            (cy - r - 1.0).max(0.0) as usize,
        );
        let (x1, y1) = ((cx + r + 1.0) as usize, (cy + r + 1.0) as usize);
        for y in y0..y1.min(self.height) {
            for x in x0..x1.min(self.width) {
                if ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() <= r {
                    self.px[y * self.width + x] = color;
                }
            }
        }
    }

    /// A row of short bars standing in for a line of text.
    fn text_line(&mut self, x0: usize, y: usize, widths: &[usize], color: [u8; 3]) {
        let mut x = x0;
        for w in widths {
            self.rect(x, y, x + w, y + 10, color);
            x += w + 6;
        }
    }
}

/// A backdrop with features that make lensing easy to see: thin lines, text-like
/// bars, colour patches and a smooth gradient.
fn paint_backdrop() -> Canvas {
    let mut c = Canvas::new(HALF_W, HEIGHT, [0, 0, 0]);
    // Vertical gradient from navy to violet.
    for y in 0..HEIGHT {
        let t = y as f32 / HEIGHT as f32;
        let a = srgb_to_linear(0.07) * (1.0 - t) + srgb_to_linear(0.42) * t;
        let b = srgb_to_linear(0.20) * (1.0 - t) + srgb_to_linear(0.78) * t;
        let rgb = [a, a * 0.72, b].map(|v| (linear_to_srgb(v) * 255.0) as u8);
        c.rect(0, y, HALF_W, y + 1, rgb);
    }
    // Thin grid.
    for x in (0..HALF_W).step_by(50) {
        c.rect(x, 0, x + 1, HEIGHT, [70, 100, 140]);
    }
    for y in (0..HEIGHT).step_by(50) {
        c.rect(0, y, HALF_W, y + 1, [70, 100, 140]);
    }
    // Colour patches.
    c.circle(470.0, 150.0, 46.0, [255, 176, 32]);
    c.circle(520.0, 232.0, 34.0, [236, 64, 122]);
    c.rect(380, 420, 560, 470, [38, 198, 148]);
    c.rect(60, 520, 300, 580, [64, 156, 255]);
    // Text-like lines under the big panel.
    for row in 0..7 {
        let y = 170 + row * 30;
        let widths: Vec<usize> = [26, 58, 40, 12, 74, 33]
            .iter()
            .map(|w| w + row * 2)
            .collect();
        c.text_line(90, y, &widths, if row == 0 { [255; 3] } else { [225; 3] });
    }
    // A few coloured dots to reveal dispersion at the rim.
    for i in 0..6 {
        c.circle(330.0 + i as f32 * 22.0, 350.0, 5.0, [255, 255, 255]);
    }
    c
}

fn write_png(
    path: &PathBuf,
    width: usize,
    height: usize,
    rgb: &[[u8; 3]],
) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    let mut buf = Vec::with_capacity(width * height * 3);
    for p in rgb {
        buf.extend_from_slice(p);
    }
    writer.write_image_data(&buf)?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pattern = paint_backdrop();
    let backdrop = from_srgb8(HALF_W, HEIGHT, &pattern.px);
    let pyramid = BlurPyramid::new(&backdrop, 6);

    // One piece of glass: a panel fused with two circles, like a panel with a badge.
    let shape = ShapeGroup::fused(
        [
            RoundedRect {
                cx: 220.0,
                cy: 250.0,
                hw: 150.0,
                hh: 96.0,
                r: 30.0,
            }
            .into(),
            Circle {
                cx: 470.0,
                cy: 150.0,
                r: 58.0,
            }
            .into(),
            Circle {
                cx: 520.0,
                cy: 232.0,
                r: 44.0,
            }
            .into(),
        ],
        36.0,
    );
    let glass = Glass::new(shape, Material::regular());

    let started = std::time::Instant::now();
    let mut right = backdrop.clone();
    composite(&mut right, &pyramid, &glass);
    let elapsed = started.elapsed();

    // Side by side: original on the left, glass on the right.
    let width = HALF_W * 2;
    let mut rgb = Vec::with_capacity(width * HEIGHT);
    let left = to_srgb8(&backdrop);
    let right_px = to_srgb8(&right);
    for y in 0..HEIGHT {
        for x in 0..HALF_W {
            rgb.push(if x == HALF_W - 1 {
                [255; 3]
            } else {
                left[y * HALF_W + x]
            });
        }
        for x in 0..HALF_W {
            rgb.push(right_px[y * HALF_W + x]);
        }
    }

    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out");
    std::fs::create_dir_all(&out_dir)?;
    let path = out_dir.join("reference.png");
    write_png(&path, width, HEIGHT, &rgb)?;

    println!(
        "wrote {} ({}x{}) in {elapsed:?}",
        path.display(),
        width,
        HEIGHT
    );
    Ok(())
}
