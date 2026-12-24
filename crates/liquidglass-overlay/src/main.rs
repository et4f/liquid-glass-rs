//! CLI demo: a live liquid-glass panel floating above the Windows desktop.
//!
//! Thin command-line wrapper around the `liquidglass_overlay` library: parses flags into a
//! [`liquidglass_overlay::Config`], pumps the overlay, handles diagnostics (screenshots,
//! mirror dumps, tracing, simulated capture loss) and prints `--stats`.
//!
//! Usage: `liquidglass-overlay [--seconds N] [--output INDEX] [--list-outputs] [--scale F]
//!         [--wgc | --wgc-window TITLE] [--hdr-output auto|off|force] [--no-exclude]
//!         [--click-through] [--shot PATH] [--dump-mirror PATH] [--trace N]
//!         [--no-render] [--simulate-lost-after SECONDS] [--stats]
//!         [--pacing on-demand|adaptive|refresh] [--pacing-idle MS]
//!         [--ignore-system-prefs]`

use std::time::{Duration, Instant};

use liquidglass_core::Material;
use liquidglass_d3d11::Device;
use liquidglass_overlay::{Config, GlassOverlay, HdrOutput, Pacing, Source};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// Write RGBA8 pixels to a PNG. With `checker`, the image is alpha-composited over a
/// two-tone checkerboard so transparency (rounded corners, shadow) stays visible.
fn save_rgba(path: &str, w: u32, h: u32, rgba: &[u8], checker: bool) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    if checker {
        let mut out = rgba.to_vec();
        let w = w as usize;
        for y in 0..h as usize {
            for x in 0..w {
                let o = (y * w + x) * 4;
                let a = out[o + 3] as u32;
                let bg = if ((x / 16) + (y / 16)) % 2 == 0 {
                    0x30u32
                } else {
                    0x52u32
                };
                for c in 0..3 {
                    out[o + c] = (out[o + c] as u32 + bg * (255 - a) / 255) as u8;
                }
                out[o + 3] = 255;
            }
        }
        writer.write_image_data(&out).map_err(std::io::Error::other)
    } else {
        writer.write_image_data(rgba).map_err(std::io::Error::other)
    }
}

/// Print the outputs of the adapter (`--list-outputs`).
fn print_outputs(outputs: &[liquidglass_backdrop::OutputInfo]) {
    println!("outputs: {}", outputs.len());
    for o in outputs {
        let r = o.desktop_rect;
        println!(
            "  [{}] {} {}x{} at ({}, {}){}{} dpi {} ({}%), {}-bit color, color space {}",
            o.index,
            o.device_name,
            r.right - r.left,
            r.bottom - r.top,
            r.left,
            r.top,
            if o.primary { " primary" } else { "" },
            if o.hdr { " HDR" } else { "" },
            o.dpi,
            o.dpi * 100 / 96,
            o.bits_per_color,
            o.color_space
        );
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("liquidglass-overlay failed: {err}");
        std::process::exit(1);
    }
}

fn run() -> windows::core::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let seconds: f32 = arg_value(&args, "--seconds")
        .and_then(|v| v.parse().ok())
        .unwrap_or(12.0);
    let output_index: u32 = arg_value(&args, "--output")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let exclude = !args.iter().any(|a| a == "--no-exclude");
    let shot_path = arg_value(&args, "--shot");
    let mirror_path = arg_value(&args, "--dump-mirror");
    let trace: u32 = arg_value(&args, "--trace")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let no_render = args.iter().any(|a| a == "--no-render");
    let click_through = args.iter().any(|a| a == "--click-through");
    let ignore_system_prefs = args.iter().any(|a| a == "--ignore-system-prefs");
    let stats = args.iter().any(|a| a == "--stats");
    let scale_arg: Option<f32> = arg_value(&args, "--scale").and_then(|v| v.parse().ok());
    let simulate_lost_after: Option<f32> =
        arg_value(&args, "--simulate-lost-after").and_then(|v| v.parse().ok());
    let hdr_output = match arg_value(&args, "--hdr-output").as_deref() {
        Some("off") => HdrOutput::Off,
        Some("force") => HdrOutput::Force,
        Some("auto") | None => HdrOutput::Auto,
        Some(other) => {
            eprintln!("unknown --hdr-output value \"{other}\" (expected auto, off or force)");
            std::process::exit(2);
        }
    };
    let pacing = match arg_value(&args, "--pacing").as_deref() {
        Some("on-demand") | None => Pacing::OnDemand,
        Some("adaptive") => Pacing::Adaptive,
        Some("refresh") | Some("locked") => Pacing::RefreshLocked,
        Some(other) => {
            eprintln!(
                "unknown --pacing value \"{other}\" (expected on-demand, adaptive or refresh)"
            );
            std::process::exit(2);
        }
    };
    let pacing_idle_ms: u64 = arg_value(&args, "--pacing-idle")
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let source = if let Some(title) = arg_value(&args, "--wgc-window") {
        Source::wgc_window(title)
    } else if args.iter().any(|a| a == "--wgc") {
        Source::wgc_monitor_output(output_index)
    } else {
        Source::dxgi_output(output_index)
    };

    if args.iter().any(|a| a == "--list-outputs") {
        liquidglass_overlay::set_dpi_awareness();
        let device = Device::new()?;
        let outputs = liquidglass_backdrop::list_outputs(&device.device).unwrap_or_default();
        print_outputs(&outputs);
        return Ok(());
    }

    let config = Config {
        source: source.clone(),
        material: Material::regular(),
        scale: scale_arg,
        exclude_from_capture: exclude,
        click_through,
        hdr_output,
        pacing,
        pacing_idle: Duration::from_millis(pacing_idle_ms),
        respect_system_preferences: !ignore_system_prefs,
        ..Default::default()
    };
    let mut app = match GlassOverlay::with_config(config) {
        Ok(app) => app,
        Err(e) => {
            if let Source::WgcWindow { title } = &source {
                eprintln!(
                    "no visible window whose title contains \"{title}\" (or window capture failed)"
                );
            }
            return Err(e);
        }
    };
    if no_render {
        app.set_render(false);
    }
    if stats {
        app.enable_stats(true);
    }
    if shot_path.is_some() {
        app.request_screenshot();
    }

    let info = app.info();
    {
        let mut wr = windows::Win32::Foundation::RECT::default();
        let _ = unsafe { GetWindowRect(app.hwnd(), &mut wr) };
        let dpi = unsafe { GetDpiForWindow(app.hwnd()) };
        eprintln!(
            "window rect on screen: ({}, {}) - ({}, {}), dpi={dpi}, requested=({},{}) {}x{}",
            wr.left,
            wr.top,
            wr.right,
            wr.bottom,
            info.x,
            info.y,
            info.window_width,
            info.window_height
        );
    }
    println!(
        "glass panel {}x{} (scale {:.2}, output dpi {}) at ({}, {}), window {}x{}, source {} ({}x{}, hdr={}), exclude_from_capture={}, hdr_output={}",
        info.panel_width,
        info.panel_height,
        info.scale,
        info.output_dpi,
        info.x,
        info.y,
        info.window_width,
        info.window_height,
        source.describe(),
        info.capture_size.0,
        info.capture_size.1,
        info.backdrop_hdr,
        exclude,
        if info.hdr_output { "scRGB FP16" } else { "sRGB 8-bit" }
    );
    eprintln!(
        "pacing: {pacing:?} (idle {pacing_idle_ms} ms), frame-latency waitable: {}",
        app.overlay().is_frame_paced()
    );
    {
        let prefs = app.system_preferences();
        eprintln!(
            "system prefs ({}): high_contrast={}, transparency={}, animations={}, ui_effects={}, light_theme={} -> {}",
            if ignore_system_prefs { "ignored" } else { "respected" },
            prefs.high_contrast,
            prefs.transparency_enabled,
            prefs.animations_enabled,
            prefs.ui_effects_enabled,
            prefs.light_theme,
            if app.uses_opaque_fallback() { "opaque solid fallback" } else { "live glass" }
        );
    }

    let started = Instant::now();
    let mut debug_dumped = false;
    let mut traced = 0u32;
    let mut simulated = false;
    while started.elapsed().as_secs_f32() < seconds {
        if let Some(at) = simulate_lost_after {
            if !simulated && started.elapsed().as_secs_f32() >= at {
                simulated = true;
                app.simulate_capture_loss();
                eprintln!("simulating capture loss at {:?}", started.elapsed());
            }
        }
        let step = app.pump(16)?;
        match step.kind {
            liquidglass_overlay::StepKind::Quit => break,
            liquidglass_overlay::StepKind::RecoveryFailed => {
                eprintln!("capture recovery did not succeed before the demo ended; stopping");
                break;
            }
            liquidglass_overlay::StepKind::Recovered => {
                let info = app.info();
                eprintln!(
                    "capture recovered ({}): output {}x{} at ({}, {}), panel at ({}, {})",
                    source.describe(),
                    info.capture_size.0,
                    info.capture_size.1,
                    info.output_rect.left,
                    info.output_rect.top,
                    info.x,
                    info.y
                );
            }
            _ => {}
        }
        if step.changed && traced < trace {
            traced += 1;
            let dirty: Vec<_> = app
                .last_dirty()
                .iter()
                .take(6)
                .map(|r| format!("[{} {} {} {}]", r.left, r.top, r.right, r.bottom))
                .collect();
            eprintln!(
                "frame #{traced} at {:?}: {} dirty rects, {} move rects, first: {}",
                started.elapsed(),
                app.last_dirty().len(),
                app.last_moves_len(),
                dirty.join(" ")
            );
        }
        if step.kind == liquidglass_overlay::StepKind::Rendered && !debug_dumped {
            debug_dumped = true;
            if let Some(path) = &mirror_path {
                let (mw, mh, px) = app.mirror_rgba8()?;
                let _ = save_rgba(path, mw, mh, &px, false);
                eprintln!("mirror dump {mw}x{mh} -> {path}");
            }
            if let Some(path) = &shot_path {
                if let Some((sw, sh, px)) = app.take_screenshot() {
                    let _ = save_rgba(path, sw, sh, &px, true);
                    eprintln!("swapchain shot {sw}x{sh} -> {path}");
                }
            }
        }
    }

    println!(
        "done in {:.1}s: {} changed frames, {} echo frames skipped, {} echo rects skipped, {} frames rendered, {} capture recoveries",
        started.elapsed().as_secs_f32(),
        app.frames_changed(),
        app.frames_echo(),
        app.skipped_rects(),
        app.frames_rendered(),
        app.recoveries()
    );
    if stats {
        print!("{}", app.stats_report());
    }
    Ok(())
}
