//! HDR output path: an FP16 scRGB composition back buffer must keep highlights
//! above 1.0 from a linear float backdrop (no clipping in the blur chain or in the
//! glass pass), and an FP16 composition swap chain must be creatable and
//! presentable on the dev machine.
//!
//! Needs a D3D11 hardware device (skipped quietly if it cannot be created).
//! Creating the FP16 composition swap chain does not require an HDR display; DWM
//! converts it. Whether highlights are actually shown brighter is only visible on
//! an HDR display enabled in Windows.

use liquidglass_core::{Material, RoundedRect};
use liquidglass_d3d11::{
    read_texture_scrgb_f32, BackdropEncoding, Device, GlassParams, GlassRenderer, OutputEncoding,
    Overlay, OverlayConfig,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};

const SIZE: u32 = 64;

/// IEEE 754 binary32 -> binary16 (round to nearest even).
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | ((mant != 0) as u16);
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (mant | 0x80_0000) >> (14 - e);
        return sign | (m as u16);
    }
    sign | ((e as u16) << 10) | ((mant >> 13) as u16)
}

/// Uniform linear-light RGBA16F backdrop texture with the given scRGB color
/// (values above 1.0 represent HDR highlights).
fn backdrop_f16(
    device: &ID3D11Device,
    rgba: [f32; 4],
) -> (ID3D11Texture2D, ID3D11ShaderResourceView) {
    let n = (SIZE * SIZE) as usize;
    let mut bytes: Vec<u8> = Vec::with_capacity(n * 8);
    for _ in 0..n {
        for c in rgba {
            bytes.extend_from_slice(&f32_to_f16(c).to_le_bytes());
        }
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: SIZE,
        Height: SIZE,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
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
        pSysMem: bytes.as_ptr() as *const core::ffi::c_void,
        SysMemPitch: SIZE * 8,
        SysMemSlicePitch: 0,
    };
    unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
            .unwrap();
        let tex = tex.unwrap();
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        device
            .CreateShaderResourceView(&tex, None, Some(&mut srv))
            .unwrap();
        (tex, srv.unwrap())
    }
}

/// Render the glass covering the whole texture into an FP16 render target and
/// return the centre pixel (linear scRGB RGBA).
fn render_scrgb_centre(device: &Device, srv: &ID3D11ShaderResourceView) -> [f32; 4] {
    let material = Material::regular();
    let renderer = GlassRenderer::new_with_encodings(
        &device.device,
        SIZE,
        SIZE,
        BackdropEncoding::Linear,
        OutputEncoding::Scrgb,
    )
    .unwrap();
    let target_desc = D3D11_TEXTURE2D_DESC {
        Width: SIZE,
        Height: SIZE,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let (target, rtv) = unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .device
            .CreateTexture2D(&target_desc, None, Some(&mut tex))
            .unwrap();
        let tex = tex.unwrap();
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        device
            .device
            .CreateRenderTargetView(&tex, None, Some(&mut rtv))
            .unwrap();
        (tex, rtv.unwrap())
    };
    renderer.update_blur_roi(&device.context, srv, material.blur, [0, 0, SIZE, SIZE]);
    let shape = RoundedRect {
        cx: SIZE as f32 / 2.0,
        cy: SIZE as f32 / 2.0,
        hw: SIZE as f32 / 2.0,
        hh: SIZE as f32 / 2.0,
        r: 0.0,
    };
    let params = GlassParams::new(&material, [0.0, 0.0], shape, [SIZE as f32, SIZE as f32]);
    renderer.draw_glass(&device.context, &rtv, SIZE, SIZE, &params);
    let (w, h, px) = read_texture_scrgb_f32(&device.device, &device.context, &target).unwrap();
    let (cx, cy) = (w as usize / 2, h as usize / 2);
    let o = (cy * w as usize + cx) * 4;
    [px[o], px[o + 1], px[o + 2], px[o + 3]]
}

#[test]
fn scrgb_output_keeps_highlights_above_one() {
    let Ok(device) = Device::new() else {
        eprintln!("no D3D11 device available; skipping");
        return;
    };
    // scRGB highlight: red 4.0 (4x SDR white), green 2.0, blue 0.25, opaque.
    let (_tex, srv) = backdrop_f16(&device.device, [4.0, 2.0, 0.25, 1.0]);
    let centre = render_scrgb_centre(&device, &srv);
    eprintln!("scRGB output centre RGBA (linear): {centre:?}");
    assert!(
        (centre[3] - 1.0).abs() < 0.02,
        "centre not opaque: {centre:?}"
    );
    // The 8-bit path would clip every channel at 1.0; the FP16 path must not.
    assert!(centre[0] > 2.0, "red highlight was clipped: {centre:?}");
    assert!(centre[1] > 1.2, "green highlight was clipped: {centre:?}");
    // Saturation > 1 over a bright red highlight pulls blue below zero; the
    // linear output clamps negative light to 0 instead of wrapping.
    assert!(
        centre[2] >= 0.0 && centre[2] < 0.8,
        "blue out of range: {centre:?}"
    );
}

#[test]
fn fp16_composition_overlay_presents_hdr_frame() {
    let Ok(device) = Device::new() else {
        eprintln!("no D3D11 device available; skipping");
        return;
    };
    let material = Material::regular();
    let mut overlay = Overlay::new_with(
        &device.device,
        64,
        64,
        SIZE,
        SIZE,
        &OverlayConfig {
            exclude_from_capture: true,
            hdr: true,
            click_through: false,
            hit_region: None,
        },
    )
    .unwrap();
    assert!(overlay.is_hdr());
    assert_eq!(overlay.format(), DXGI_FORMAT_R16G16B16A16_FLOAT);

    let renderer = GlassRenderer::new_with_encodings(
        &device.device,
        SIZE,
        SIZE,
        BackdropEncoding::Linear,
        OutputEncoding::Scrgb,
    )
    .unwrap();
    assert_eq!(renderer.output_encoding(), OutputEncoding::Scrgb);
    let (_tex, srv) = backdrop_f16(&device.device, [4.0, 2.0, 0.25, 1.0]);
    renderer.update_blur_roi(&device.context, &srv, material.blur, [0, 0, SIZE, SIZE]);
    let shape = RoundedRect {
        cx: SIZE as f32 / 2.0,
        cy: SIZE as f32 / 2.0,
        hw: SIZE as f32 / 2.0,
        hh: SIZE as f32 / 2.0,
        r: 0.0,
    };
    let params = GlassParams::new(&material, [0.0, 0.0], shape, [SIZE as f32, SIZE as f32]);
    let backbuffer = overlay.back_buffer().unwrap();
    renderer.draw_glass(&device.context, overlay.rtv().unwrap(), SIZE, SIZE, &params);
    let (w, h, px) = read_texture_scrgb_f32(&device.device, &device.context, &backbuffer).unwrap();
    let (cx, cy) = (w as usize / 2, h as usize / 2);
    let o = (cy * w as usize + cx) * 4;
    let centre = [px[o], px[o + 1], px[o + 2], px[o + 3]];
    eprintln!("FP16 swap chain centre RGBA (linear): {centre:?}");
    assert!(
        (centre[3] - 1.0).abs() < 0.02,
        "centre not opaque: {centre:?}"
    );
    assert!(
        centre[0] > 2.0,
        "red highlight was clipped in the FP16 swap chain: {centre:?}"
    );
    assert!(
        overlay.present(),
        "Present failed on the FP16 composition swap chain"
    );
}

/// The SDR path must be unaffected: an sRGB 8-bit backdrop rendered with
/// `OutputEncoding::Srgb` into a BGRA8 target still yields an sRGB-encoded opaque pixel.
#[test]
fn sdr_output_path_unchanged() {
    let Ok(device) = Device::new() else {
        eprintln!("no D3D11 device available; skipping");
        return;
    };
    let material = Material::regular();
    let renderer =
        GlassRenderer::new_with_encoding(&device.device, SIZE, SIZE, BackdropEncoding::Linear)
            .unwrap();
    assert_eq!(renderer.output_encoding(), OutputEncoding::Srgb);
    let (_tex, srv) = backdrop_f16(&device.device, [0.5, 0.25, 0.125, 1.0]);
    let target_desc = D3D11_TEXTURE2D_DESC {
        Width: SIZE,
        Height: SIZE,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let (target, rtv) = unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .device
            .CreateTexture2D(&target_desc, None, Some(&mut tex))
            .unwrap();
        let tex = tex.unwrap();
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        device
            .device
            .CreateRenderTargetView(&tex, None, Some(&mut rtv))
            .unwrap();
        (tex, rtv.unwrap())
    };
    renderer.update_blur_roi(&device.context, &srv, material.blur, [0, 0, SIZE, SIZE]);
    let shape = RoundedRect {
        cx: SIZE as f32 / 2.0,
        cy: SIZE as f32 / 2.0,
        hw: 30.0,
        hh: 30.0,
        r: 8.0,
    };
    let params = GlassParams::new(&material, [0.0, 0.0], shape, [SIZE as f32, SIZE as f32]);
    renderer.draw_glass(&device.context, &rtv, SIZE, SIZE, &params);
    let (w, h, px) =
        liquidglass_d3d11::read_texture_rgba8(&device.device, &device.context, &target).unwrap();
    let (cx, cy) = (w as usize / 2, h as usize / 2);
    let o = (cy * w as usize + cx) * 4;
    let centre = [px[o], px[o + 1], px[o + 2], px[o + 3]];
    eprintln!("SDR output centre RGBA (sRGB): {centre:?}");
    assert_eq!(centre[3], 255);
    assert!(centre[0] > 150, "red channel unexpectedly dark: {centre:?}");
}
