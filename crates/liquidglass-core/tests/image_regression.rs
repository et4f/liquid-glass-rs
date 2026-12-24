//! Image regression tests for the CPU reference renderer.
//!
//! Four fixed backdrops (grid, high-frequency text bars, colour gradient,
//! light/dark edge) are rendered with a rounded-rect and with a circle glass and
//! compared against golden PNGs in `tests/golden/`.
//!
//! Regenerate the goldens after an intentional optics change:
//!
//! ```text
//! UPDATE_GOLDEN=1 cargo test -p liquidglass-core --test image_regression
//! ```
//!
//! On Windows PowerShell: `$env:UPDATE_GOLDEN = '1'; cargo test ...`.

use std::path::{Path, PathBuf};

use liquidglass_core::backdrop::{from_srgb8, to_srgb8};
use liquidglass_core::blur::BlurPyramid;
use liquidglass_core::{composite, Circle, Glass, Material, RoundedRect, ShapeGroup};

const W: usize = 240;
const H: usize = 180;

/// Maximum allowed per-channel difference (0..255) against the golden image.
/// The renderer is deterministic, so this only absorbs tiny libm differences
/// between platforms/toolchains.
const MAX_CHANNEL_DIFF: i32 = 3;
/// Maximum allowed mean absolute difference over all channels.
const MAX_MEAN_DIFF: f32 = 0.5;

fn paint_grid() -> Vec<[u8; 3]> {
    let mut px = vec![[18u8, 24, 48]; W * H];
    for y in 0..H {
        for x in 0..W {
            if x % 24 == 0 || y % 24 == 0 {
                px[y * W + x] = [70, 110, 160];
            }
        }
    }
    // Two saturated blocks so tint/exposure changes are visible too.
    for y in 130..170 {
        for x in 150..230 {
            px[y * W + x] = [38, 198, 148];
        }
    }
    px
}

fn paint_text() -> Vec<[u8; 3]> {
    let mut px = vec![[14u8, 14, 16]; W * H];
    let widths = [22usize, 30, 12, 36, 18, 26];
    for row in 0..7 {
        let y0 = 20 + row * 22;
        let mut x = 16;
        for (i, w) in widths.iter().enumerate() {
            let w = w + (row * 3 + i * 5) % 11;
            let shade = if row == 0 {
                255
            } else {
                210 + ((row * 7 + i * 13) % 40) as u8
            };
            for y in y0..(y0 + 9).min(H) {
                for xx in x..(x + w).min(W) {
                    px[y * W + xx] = [shade, shade, shade];
                }
            }
            x += w + 7;
            if x > W - 12 {
                break;
            }
        }
    }
    px
}

fn paint_gradient() -> Vec<[u8; 3]> {
    let mut px = vec![[0u8; 3]; W * H];
    for y in 0..H {
        for x in 0..W {
            let u = x as f32 / (W - 1) as f32;
            let v = y as f32 / (H - 1) as f32;
            px[y * W + x] = [
                (u * 255.0) as u8,
                ((1.0 - v) * 140.0 + 40.0) as u8,
                (((1.0 - u) * 0.7 + v * 0.3) * 255.0) as u8,
            ];
        }
    }
    px
}

fn paint_edge() -> Vec<[u8; 3]> {
    let mut px = vec![[0u8; 3]; W * H];
    for y in 0..H {
        for x in 0..W {
            // Hard vertical edge through the middle plus fine alternating stripes near it.
            let mut c = if x < W / 2 {
                [248u8, 246, 240]
            } else {
                [10, 10, 14]
            };
            if (W / 2 - 23..W / 2 + 23).contains(&x) && (x / 2) % 2 == 0 {
                c = if x < W / 2 {
                    [20, 20, 24]
                } else {
                    [240, 240, 240]
                };
            }
            // A bright red bar crossing the edge.
            if (64..76).contains(&y) {
                c = [255, 60, 40];
            }
            px[y * W + x] = c;
        }
    }
    px
}

fn patterns() -> [(&'static str, Vec<[u8; 3]>); 4] {
    [
        ("grid", paint_grid()),
        ("text", paint_text()),
        ("gradient", paint_gradient()),
        ("edge", paint_edge()),
    ]
}

fn shapes() -> [(&'static str, ShapeGroup); 2] {
    [
        (
            "rounded-rect",
            ShapeGroup::new([RoundedRect {
                cx: W as f32 / 2.0,
                cy: H as f32 / 2.0,
                hw: 78.0,
                hh: 52.0,
                r: 22.0,
            }
            .into()]),
        ),
        (
            "circle",
            ShapeGroup::new([Circle {
                cx: W as f32 / 2.0,
                cy: H as f32 / 2.0,
                r: 58.0,
            }
            .into()]),
        ),
    ]
}

fn render(pattern: &[[u8; 3]], shape: &ShapeGroup) -> Vec<[u8; 3]> {
    let backdrop = from_srgb8(W, H, pattern);
    let pyramid = BlurPyramid::new(&backdrop, 5);
    let mut out = backdrop.clone();
    composite(
        &mut out,
        &pyramid,
        &Glass::new(shape.clone(), Material::regular()),
    );
    to_srgb8(&out)
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn write_png(path: &Path, rgb: &[[u8; 3]]) {
    let file = std::fs::File::create(path).expect("create golden");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), W as u32, H as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().expect("png header");
    let mut buf = Vec::with_capacity(W * H * 3);
    for p in rgb {
        buf.extend_from_slice(p);
    }
    w.write_image_data(&buf).expect("png data");
}

fn read_png(path: &Path) -> Vec<[u8; 3]> {
    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(path).expect("open golden"),
    ));
    let mut reader = decoder.read_info().expect("png info");
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).expect("png frame");
    assert_eq!(
        (info.width as usize, info.height as usize),
        (W, H),
        "golden size mismatch: {}",
        path.display()
    );
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => panic!("unsupported golden colour type {other:?}"),
    };
    buf.chunks_exact(channels)
        .map(|p| [p[0], p[1], p[2]])
        .collect()
}

#[test]
fn glass_matches_golden_images() {
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    let dir = golden_dir();
    std::fs::create_dir_all(&dir).expect("golden dir");
    let mut failures = Vec::new();

    for (pat_name, pat) in patterns() {
        for (shape_name, shape) in shapes() {
            let rendered = render(&pat, &shape);
            let file = dir.join(format!("{pat_name}-{shape_name}.png"));
            if update || !file.exists() {
                write_png(&file, &rendered);
                eprintln!("wrote golden {}", file.display());
                continue;
            }
            let golden = read_png(&file);
            let mut max_diff = 0i32;
            let mut sum_diff = 0f64;
            for (a, b) in rendered.iter().zip(golden.iter()) {
                for c in 0..3 {
                    let d = (a[c] as i32 - b[c] as i32).abs();
                    max_diff = max_diff.max(d);
                    sum_diff += d as f64;
                }
            }
            let mean_diff = (sum_diff / (W * H * 3) as f64) as f32;
            if max_diff > MAX_CHANNEL_DIFF || mean_diff > MAX_MEAN_DIFF {
                failures.push(format!(
                    "{pat_name}-{shape_name}: max diff {max_diff}, mean diff {mean_diff:.3} (allowed {MAX_CHANNEL_DIFF} / {MAX_MEAN_DIFF})"
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "golden mismatch:\n{}\nregenerate with UPDATE_GOLDEN=1 if the change was intentional",
        failures.join("\n")
    );
}
