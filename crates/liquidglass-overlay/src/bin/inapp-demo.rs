//! In-app glass demo: glass controls over the application's *own* scene.
//!
//! No desktop capture is involved. Each frame:
//!   1. A procedural animated scene is rendered into an offscreen texture.
//!   2. The scene is blitted to the window back buffer.
//!   3. `GlassControl` blurs the part of the scene under each control and blends
//!      the glass on top of the back buffer.
//!
//! Usage: `inapp-demo [--seconds N] [--shot PATH] [--clear] [--stats]`
//!   --clear   use the lighter `Material::clear()` look instead of `Material::regular()`
//!   --stats   print GPU per-pass time (blit, blur, glass) P50/P95/P99 on exit
//! Keys: Esc quits.

use std::time::{Duration, Instant};

use liquidglass_core::{Material, RoundedRect};
use liquidglass_d3d11::overlay::pump_messages;
use liquidglass_d3d11::shader;
use liquidglass_d3d11::{read_texture_rgba8, Device, GlassControl, GlassItem, GpuTimer, Overlay};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_WRITE,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

const WIN_W: u32 = 1000;
const WIN_H: u32 = 620;

const SCENE_HLSL: &str = r#"
cbuffer SceneParams : register(b0) {
    float4 TimeRes; // x: time (s), y: width, z: height
};

float4 ScenePS(float4 pos : SV_Position) : SV_Target {
    float2 res = TimeRes.yz;
    float2 p = pos.xy / res;
    float aspect = res.x / res.y;
    float t = TimeRes.x;
    float3 col = lerp(float3(0.05, 0.07, 0.13), float3(0.10, 0.13, 0.22), p.y);

    // Drifting coloured blobs.
    float2 c1 = float2(0.30 + 0.10 * sin(t * 0.9), 0.45 + 0.12 * cos(t * 0.7));
    float2 c2 = float2(0.68 + 0.08 * cos(t * 0.6), 0.38 + 0.10 * sin(t * 1.1));
    float2 c3 = float2(0.50 + 0.14 * sin(t * 0.5 + 1.7), 0.72 + 0.08 * cos(t * 0.8));
    float2 q = float2(p.x * aspect, p.y);
    col += float3(1.00, 0.62, 0.16) * smoothstep(0.26, 0.0, distance(q, float2(c1.x * aspect, c1.y)));
    col += float3(0.92, 0.25, 0.52) * smoothstep(0.20, 0.0, distance(q, float2(c2.x * aspect, c2.y)));
    col += float3(0.22, 0.62, 1.00) * smoothstep(0.24, 0.0, distance(q, float2(c3.x * aspect, c3.y)));

    // Thin grid and a sweeping bright bar, so refraction and blur are easy to see.
    float2 g = frac(p * float2(16.0 * aspect, 16.0));
    float gx = min(g.x, 1.0 - g.x);
    float gy = min(g.y, 1.0 - g.y);
    float gridEdge = min(gx, gy);
    col = lerp(col, float3(0.85, 0.92, 1.0), smoothstep(0.035, 0.0, gridEdge) * 0.45);
    float bar = exp(-pow((p.x - frac(t * 0.12)) / 0.012, 2.0));
    col += bar * float3(0.9, 0.95, 1.0) * 0.6;

    return float4(saturate(col), 1.0);
}
"#;

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn key_down(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(key.0 as i32) } & 0x8000u16 as i16) != 0
}

fn save_rgba(path: &str, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    writer.write_image_data(rgba).map_err(std::io::Error::other)
}

/// P50 / P95 / P99 of a sample list. Empty list → zeros.
fn percentiles(samples: &mut [f32]) -> (f32, f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let at = |q: f32| samples[((samples.len() - 1) as f32 * q).round() as usize];
    (at(0.50), at(0.95), at(0.99))
}

fn main() {
    if let Err(err) = run() {
        eprintln!("inapp-demo failed: {err}");
        std::process::exit(1);
    }
}

fn run() -> windows::core::Result<()> {
    match unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        Ok(()) => {}
        Err(e) => eprintln!("dpi awareness call failed: {e:?}"),
    }
    let args: Vec<String> = std::env::args().collect();
    let seconds: f32 = arg_value(&args, "--seconds")
        .and_then(|v| v.parse().ok())
        .unwrap_or(8.0);
    let shot_path = arg_value(&args, "--shot");
    let material = if args.iter().any(|a| a == "--clear") {
        Material::clear()
    } else {
        Material::regular()
    };
    let stats = args.iter().any(|a| a == "--stats");

    let device = Device::new()?;

    // --- Offscreen scene texture (the application's own content) ---
    let scene_desc = D3D11_TEXTURE2D_DESC {
        Width: WIN_W,
        Height: WIN_H,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut scene_tex: Option<ID3D11Texture2D> = None;
    let mut scene_rtv: Option<ID3D11RenderTargetView> = None;
    let mut scene_srv: Option<ID3D11ShaderResourceView> = None;
    unsafe {
        device
            .device
            .CreateTexture2D(&scene_desc, None, Some(&mut scene_tex))?;
        let scene_tex = scene_tex.unwrap();
        device
            .device
            .CreateRenderTargetView(&scene_tex, None, Some(&mut scene_rtv))?;
        device
            .device
            .CreateShaderResourceView(&scene_tex, None, Some(&mut scene_srv))?;
    }
    let scene_rtv = scene_rtv.unwrap();
    let scene_srv = scene_srv.unwrap();

    // --- Scene shader objects ---
    let vs_bytes = shader::compile("VSMain", "vs_5_0")?;
    let scene_ps_bytes = shader::compile_source(SCENE_HLSL, "ScenePS", "ps_5_0")?;
    let mut vs: Option<ID3D11VertexShader> = None;
    let mut scene_ps: Option<ID3D11PixelShader> = None;
    unsafe {
        device
            .device
            .CreateVertexShader(&vs_bytes, None, Some(&mut vs))?;
        device
            .device
            .CreatePixelShader(&scene_ps_bytes, None, Some(&mut scene_ps))?;
    }
    let vs = vs.unwrap();
    let scene_ps = scene_ps.unwrap();

    let cb_desc = D3D11_BUFFER_DESC {
        ByteWidth: 16,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut scene_cb: Option<ID3D11Buffer> = None;
    unsafe {
        device
            .device
            .CreateBuffer(&cb_desc, None, Some(&mut scene_cb))?
    };
    let scene_cb = scene_cb.unwrap();

    // --- Window + glass control ---
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let x = (screen_w - WIN_W as i32) / 2;
    let y = (screen_h - WIN_H as i32) / 2;
    let mut overlay = Overlay::new(&device.device, x, y, WIN_W, WIN_H, false)?;
    let control = GlassControl::new(&device.device, WIN_W, WIN_H)?;

    // Two glass controls over the same scene.
    let panel = RoundedRect::from_rect(190.0, 130.0, 420.0, 280.0, 40.0);
    let pill = RoundedRect::from_rect(640.0, 380.0, 240.0, 92.0, 46.0);

    println!("in-app glass demo: {WIN_W}x{WIN_H} window, panel 420x280 + pill 240x92 over an offscreen scene texture");

    let started = Instant::now();
    let mut shot_done = false;
    let mut frames = 0u32;
    // GPU pass times (D3D11 timestamps): scene blit, merged-ROI blur, glass blend.
    let mut gpu = if stats {
        GpuTimer::new(&device.device).ok()
    } else {
        None
    };
    let mut blit_ms: Vec<f32> = Vec::new();
    let mut blur_ms: Vec<f32> = Vec::new();
    let mut glass_ms: Vec<f32> = Vec::new();

    while started.elapsed().as_secs_f32() < seconds && !key_down(VK_ESCAPE) {
        if !pump_messages() {
            break;
        }
        let t = started.elapsed().as_secs_f32();
        let ctx = &device.context;

        // 1. Render the animated scene into the offscreen texture.
        unsafe {
            let viewport = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: WIN_W as f32,
                Height: WIN_H as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            ctx.RSSetViewports(Some(&[viewport]));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.OMSetRenderTargets(
                Some(&[Some(scene_rtv.clone())]),
                None::<&windows::Win32::Graphics::Direct3D11::ID3D11DepthStencilView>,
            );
            ctx.VSSetShader(&vs, None);
            ctx.PSSetShader(&scene_ps, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx
                .Map(&scene_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .is_ok()
            {
                let data = mapped.pData as *mut f32;
                data.add(0).write(t);
                data.add(1).write(WIN_W as f32);
                data.add(2).write(WIN_H as f32);
                data.add(3).write(0.0);
                ctx.Unmap(&scene_cb, 0);
            }
            ctx.PSSetConstantBuffers(0, Some(&[Some(scene_cb.clone())]));
            ctx.Draw(3, 0);
        }

        // 2. Show the scene, then composite both glass controls over it.
        //    `draw_batch` blurs the merged ROI of both controls once (3 passes
        //    instead of 6), then blends each control in painter's order.
        let rtv = overlay.rtv()?;
        if let Some(t) = gpu.as_mut() {
            t.begin(ctx);
            t.mark(ctx); // t0
        }
        control.blit_scene(ctx, &scene_srv, rtv, (WIN_W, WIN_H));
        if let Some(t) = gpu.as_mut() {
            t.mark(ctx); // t1: interval 0 = scene blit
        }
        let items = [
            GlassItem::new(panel, &material),
            GlassItem::new(pill, &material),
        ];
        // Same work as `draw_batch`, split so the blur and the glass pass can be timed.
        control.blur_items(ctx, &scene_srv, material.blur, &items);
        if let Some(t) = gpu.as_mut() {
            t.mark(ctx); // t2: interval 1 = blur
        }
        control.draw_items(ctx, rtv, (WIN_W, WIN_H), &items);
        if let Some(t) = gpu.as_mut() {
            t.mark(ctx); // t3: interval 2 = glass pass(es)
            t.end(ctx);
        }

        if let Some(path) = &shot_path {
            if !shot_done {
                shot_done = true;
                let (sw, sh, px) =
                    read_texture_rgba8(&device.device, ctx, &overlay.back_buffer()?)?;
                let _ = save_rgba(path, sw, sh, &px);
                eprintln!("swapchain shot {sw}x{sh} -> {path}");
            }
        }
        if !overlay.present() {
            eprintln!("present failed; stopping");
            break;
        }
        if let Some(t) = gpu.as_mut() {
            let mut ivs: Vec<Vec<f32>> = Vec::new();
            while let Some(iv) = t.collect(ctx) {
                ivs.push(iv);
            }
            for iv in ivs {
                // 4 marks (start, after blit, after blur, after glass) -> 3 intervals.
                if iv.len() >= 3 {
                    blit_ms.push(iv[0]);
                    blur_ms.push(iv[1]);
                    glass_ms.push(iv[2]);
                }
            }
        }
        frames += 1;
        std::thread::sleep(Duration::from_millis(8));
    }
    println!(
        "done: {frames} frames in {:.1}s",
        started.elapsed().as_secs_f32()
    );
    if !blur_ms.is_empty() {
        let (b50, b95, b99) = percentiles(&mut blit_ms);
        let (r50, r95, r99) = percentiles(&mut blur_ms);
        let (g50, g95, g99) = percentiles(&mut glass_ms);
        println!(
            "gpu per frame (ms, D3D11 timestamps, batched 2 controls): scene blit p50 {b50:.2} p95 {b95:.2} p99 {b99:.2}; blur p50 {r50:.2} p95 {r95:.2} p99 {r99:.2}; glass (2 items) p50 {g50:.2} p95 {g95:.2} p99 {g99:.2} (n={})",
            blur_ms.len()
        );
    }
    Ok(())
}
