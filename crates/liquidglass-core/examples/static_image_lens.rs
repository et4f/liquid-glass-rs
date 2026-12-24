//! Static-image lens: the same photograph (or built-in test pattern) seen through
//! a rounded-rect panel and through a circle, rendered by the CPU reference optics.
//!
//! ```text
//! cargo run -p liquidglass-core --example static_image_lens
//! cargo run -p liquidglass-core --example static_image_lens -- --bg path/to/image.png
//! ```
//!
//! Output: `out/static-image-lens.png` (original | rounded rect | circle).

use std::path::PathBuf;

use liquidglass_core::backdrop::{from_srgb8, to_srgb8};
use liquidglass_core::blur::BlurPyramid;
use liquidglass_core::{composite, Circle, Glass, Material, RoundedRect, ShapeGroup};

fn paint(w: usize, h: usize) -> Vec<[u8; 3]> {
    let mut px = vec![[0u8; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let u = x as f32 / (w - 1) as f32;
            let v = y as f32 / (h - 1) as f32;
            px[y * w + x] = [
                (30.0 + 40.0 * u) as u8,
                (34.0 + 26.0 * v) as u8,
                (76.0 + 90.0 * (1.0 - v)) as u8,
            ];
        }
    }
    // Thin grid to reveal the lensing.
    for y in 0..h {
        for x in 0..w {
            if x % 32 == 0 || y % 32 == 0 {
                px[y * w + x] = [86, 122, 168];
            }
        }
    }
    // Colour blobs.
    for (cx, cy, r, col) in [
        (
            w as f32 * 0.76,
            h as f32 * 0.28,
            h as f32 * 0.13,
            [255u8, 176, 32],
        ),
        (
            w as f32 * 0.82,
            h as f32 * 0.46,
            h as f32 * 0.09,
            [236, 64, 122],
        ),
        (
            w as f32 * 0.16,
            h as f32 * 0.82,
            h as f32 * 0.10,
            [64, 156, 255],
        ),
    ] {
        for y in 0..h {
            for x in 0..w {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= r * r {
                    px[y * w + x] = col;
                }
            }
        }
    }
    // Text-like bars.
    for row in 0..6 {
        let y0 = (h as f32 * 0.34) as usize + row * 20;
        let mut x = (w as f32 * 0.07) as usize;
        for (i, base) in [26usize, 58, 40, 12, 74, 33].iter().enumerate() {
            let bw = base + row * 3 + (i * 7) % 9;
            let shade = if row == 0 { 255u8 } else { 225 };
            for y in y0..(y0 + 9).min(h) {
                for xx in x..(x + bw).min(w) {
                    px[y * w + xx] = [shade, shade, shade];
                }
            }
            x += bw + 7;
            if x > w.saturating_sub(20) {
                break;
            }
        }
    }
    px
}

#[allow(clippy::type_complexity)]
fn read_png(path: &str) -> Result<(usize, usize, Vec<[u8; 3]>), Box<dyn std::error::Error>> {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
    let mut reader = decoder.read_info()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => return Err(format!("unsupported PNG colour type {other:?}").into()),
    };
    let px = buf
        .chunks_exact(channels)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    Ok((info.width as usize, info.height as usize, px))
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
    let args: Vec<String> = std::env::args().collect();
    let bg_path = args
        .iter()
        .position(|a| a == "--bg")
        .and_then(|i| args.get(i + 1))
        .cloned();

    let (w, h, pattern) = match &bg_path {
        Some(p) => read_png(p).map_err(|e| format!("cannot read {p}: {e}"))?,
        None => (480, 320, paint(480, 320)),
    };
    let backdrop = from_srgb8(w, h, &pattern);
    let pyramid = BlurPyramid::new(&backdrop, 6);

    // Scale the shapes to the image so the example works for any input size.
    let fw = w as f32;
    let fh = h as f32;
    let shapes: [(&str, ShapeGroup); 2] = [
        (
            "rounded-rect",
            ShapeGroup::new([RoundedRect {
                cx: fw / 2.0,
                cy: fh / 2.0,
                hw: fw * 0.30,
                hh: fh * 0.26,
                r: fh * 0.13,
            }
            .into()]),
        ),
        (
            "circle",
            ShapeGroup::new([Circle {
                cx: fw / 2.0,
                cy: fh / 2.0,
                r: fh * 0.30,
            }
            .into()]),
        ),
    ];

    let mut panels: Vec<(String, Vec<[u8; 3]>, std::time::Duration)> =
        vec![("original".into(), to_srgb8(&backdrop), Default::default())];
    for (name, shape) in &shapes {
        let started = std::time::Instant::now();
        let mut out = backdrop.clone();
        composite(
            &mut out,
            &pyramid,
            &Glass::new(shape.clone(), Material::regular()),
        );
        let elapsed = started.elapsed();
        println!("{name}: composite in {elapsed:?}");
        panels.push(((*name).into(), to_srgb8(&out), elapsed));
    }

    // Side by side, separated by a one-pixel white line.
    let width = w * panels.len() + (panels.len() - 1);
    let mut rgb = Vec::with_capacity(width * h);
    for y in 0..h {
        for (i, (_, px, _)) in panels.iter().enumerate() {
            if i > 0 {
                rgb.push([255; 3]);
            }
            rgb.extend_from_slice(&px[y * w..(y + 1) * w]);
        }
    }

    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out");
    std::fs::create_dir_all(&out_dir)?;
    let path = out_dir.join("static-image-lens.png");
    write_png(&path, width, h, &rgb)?;
    println!("wrote {} ({width}x{h})", path.display());
    Ok(())
}
