//! Material playground: a live glass panel over a static GPU texture, with every
//! optical parameter adjustable from the keyboard. No desktop capture involved.
//!
//! Keys (polled globally, the panel does not take focus):
//!   Up / Down     select a parameter
//!   Left / Right  decrease / increase it
//!   Esc           quit
//!
//! Usage: `playground [--seconds N]`

use std::ffi::c_void;
use std::time::{Duration, Instant};

use liquidglass_core::{Material, RoundedRect};
use liquidglass_d3d11::overlay::pump_messages;
use liquidglass_d3d11::{Device, GlassParams, GlassRenderer, Overlay};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11ShaderResourceView, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_IMMUTABLE,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

const BG_W: u32 = 640;
const BG_H: u32 = 400;

fn paint_backdrop() -> Vec<u8> {
    let (w, h) = (BG_W as usize, BG_H as usize);
    let mut rgb = vec![[0u8; 3]; w * h];
    for y in 0..h {
        for x in 0..w {
            let u = x as f32 / (w - 1) as f32;
            let v = y as f32 / (h - 1) as f32;
            rgb[y * w + x] = [
                (24.0 + 36.0 * u) as u8,
                (28.0 + 24.0 * v) as u8,
                (64.0 + 96.0 * (1.0 - v)) as u8,
            ];
        }
    }
    for y in 0..h {
        for x in 0..w {
            if x % 36 == 0 || y % 36 == 0 {
                rgb[y * w + x] = [80, 116, 160];
            }
        }
    }
    for (cx, cy, r, col) in [
        (0.78f32, 0.26f32, 0.14f32, [255u8, 176, 32]),
        (0.84, 0.46, 0.09, [236, 64, 122]),
        (0.14, 0.84, 0.10, [64, 156, 255]),
        (0.30, 0.16, 0.07, [38, 198, 148]),
    ] {
        let (cx, cy, r) = (cx * w as f32, cy * h as f32, r * h as f32);
        for y in 0..h {
            for x in 0..w {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= r * r {
                    rgb[y * w + x] = col;
                }
            }
        }
    }
    for row in 0..7 {
        let y0 = 120 + row * 22;
        let mut x = 44;
        for (i, base) in [26usize, 58, 40, 12, 74, 33, 48].iter().enumerate() {
            let bw = base + row * 3 + (i * 7) % 9;
            let shade = if row == 0 { 255u8 } else { 222 };
            for y in y0..(y0 + 9).min(h) {
                for xx in x..(x + bw).min(w) {
                    rgb[y * w + xx] = [shade, shade, shade];
                }
            }
            x += bw + 8;
            if x > w.saturating_sub(24) {
                break;
            }
        }
    }
    // BGRA8 byte order for D3D11.
    let mut bgra = Vec::with_capacity(w * h * 4);
    for p in rgb {
        bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    bgra
}

fn create_backdrop_texture(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
) -> windows::core::Result<ID3D11ShaderResourceView> {
    let pixels = paint_backdrop();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: BG_W,
        Height: BG_H,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr() as *const c_void,
        SysMemPitch: BG_W * 4,
        SysMemSlicePitch: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    let mut srv: Option<ID3D11ShaderResourceView> = None;
    unsafe {
        device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
        device.CreateShaderResourceView(tex.as_ref().unwrap(), None, Some(&mut srv))?;
    }
    Ok(srv.unwrap())
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

struct Knob {
    name: &'static str,
    get: fn(&Material) -> f32,
    set: fn(&mut Material, f32),
    step: f32,
}

fn knobs() -> Vec<Knob> {
    vec![
        Knob {
            name: "ior",
            get: |m| m.ior,
            set: |m, v| m.ior = v,
            step: 0.05,
        },
        Knob {
            name: "thickness",
            get: |m| m.thickness,
            set: |m, v| m.thickness = v,
            step: 2.0,
        },
        Knob {
            name: "dispersion",
            get: |m| m.dispersion,
            set: |m, v| m.dispersion = v,
            step: 0.02,
        },
        Knob {
            name: "bevel",
            get: |m| m.bevel,
            set: |m, v| m.bevel = v,
            step: 4.0,
        },
        Knob {
            name: "blur",
            get: |m| m.blur,
            set: |m, v| m.blur = v,
            step: 1.0,
        },
        Knob {
            name: "exposure",
            get: |m| m.exposure,
            set: |m, v| m.exposure = v,
            step: 0.05,
        },
        Knob {
            name: "saturation",
            get: |m| m.saturation,
            set: |m, v| m.saturation = v,
            step: 0.05,
        },
        Knob {
            name: "rim_light",
            get: |m| m.rim_light,
            set: |m, v| m.rim_light = v,
            step: 0.1,
        },
        Knob {
            name: "rim_shadow",
            get: |m| m.rim_shadow,
            set: |m, v| m.rim_shadow = v,
            step: 0.1,
        },
        Knob {
            name: "tint_amount",
            get: |m| m.tint_amount,
            set: |m, v| m.tint_amount = v,
            step: 0.05,
        },
    ]
}

fn print_state(material: &Material, knobs: &[Knob], selected: usize) {
    let mut line = String::new();
    for (i, k) in knobs.iter().enumerate() {
        let v = (k.get)(material);
        if i == selected {
            line.push_str(&format!("[{}= {:.2}] ", k.name, v));
        } else {
            line.push_str(&format!("{}={:.2} ", k.name, v));
        }
    }
    println!("{line}");
}

fn main() {
    if let Err(err) = run() {
        eprintln!("playground failed: {err}");
        std::process::exit(1);
    }
}

fn run() -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().collect();
    let seconds: f32 = arg_value(&args, "--seconds")
        .and_then(|v| v.parse().ok())
        .unwrap_or(60.0);

    let device = Device::new()?;
    let backdrop_srv = create_backdrop_texture(&device.device)?;
    let renderer = GlassRenderer::new(&device.device, BG_W, BG_H)?;

    let mut material = Material::regular();
    let knobs = knobs();
    let mut selected = 0usize;

    let margin = (material.shadow_blur * 2.5 + material.shadow_offset[1].abs()).ceil() as i32 + 2;
    let win_w = BG_W as i32 + 2 * margin;
    let win_h = BG_H as i32 + 2 * margin;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let x = (screen_w - win_w) / 2;
    let y = (screen_h - win_h) / 2;
    // Not excluded from capture: a playground should show up in screenshots.
    let mut overlay = Overlay::new(&device.device, x, y, win_w as u32, win_h as u32, false)?;
    let shape = RoundedRect {
        cx: win_w as f32 / 2.0,
        cy: win_h as f32 / 2.0,
        hw: BG_W as f32 / 2.0,
        hh: BG_H as f32 / 2.0,
        r: 36.0,
    };

    println!("Material playground — Up/Down select, Left/Right adjust, Esc quit");
    print_state(&material, &knobs, selected);

    let started = Instant::now();
    let mut dirty = true;
    let mut prev_keys = [false; 4]; // left, right, up, down
    while started.elapsed().as_secs_f32() < seconds && !key_down(VK_ESCAPE) {
        if !pump_messages() {
            break;
        }
        let keys = [
            key_down(VK_LEFT),
            key_down(VK_RIGHT),
            key_down(VK_UP),
            key_down(VK_DOWN),
        ];
        let pressed = |i: usize| keys[i] && !prev_keys[i];
        if pressed(2) {
            selected = (selected + knobs.len() - 1) % knobs.len();
            print_state(&material, &knobs, selected);
        }
        if pressed(3) {
            selected = (selected + 1) % knobs.len();
            print_state(&material, &knobs, selected);
        }
        let knob = &knobs[selected];
        if pressed(0) || pressed(1) {
            let dir = if pressed(1) { 1.0 } else { -1.0 };
            let v = (knob.get)(&material) + dir * knob.step;
            (knob.set)(&mut material, v);
            material = material.sanitized();
            print_state(&material, &knobs, selected);
            dirty = true;
        }
        prev_keys = keys;

        if dirty {
            renderer.update_blur(&device.context, &backdrop_srv, material.blur);
            // The generated backdrop starts at the panel, inside the window's shadow margin.
            let params = GlassParams::new(
                &material,
                [-(margin as f32); 2],
                shape,
                [BG_W as f32, BG_H as f32],
            );
            let rtv = overlay.rtv()?;
            renderer.draw_glass(&device.context, rtv, win_w as u32, win_h as u32, &params);
            overlay.present();
            dirty = false;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    Ok(())
}
