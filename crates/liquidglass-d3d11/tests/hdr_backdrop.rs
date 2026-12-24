//! HDR backdrop path: a linear float (`R16G16B16A16_FLOAT`, scRGB) backdrop rendered
//! with `BackdropEncoding::Linear` must produce the same glass pixel as an 8-bit
//! sRGB backdrop carrying the sRGB encoding of the same linear colour rendered with
//! `BackdropEncoding::Srgb`.
//!
//! Needs a D3D11 hardware device (the dev machine has one); skipped quietly if the
//! device cannot be created.

use liquidglass_core::{Material, RoundedRect};
use liquidglass_d3d11::{read_texture_rgba8, BackdropEncoding, Device, GlassParams, GlassRenderer};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};

const SIZE: u32 = 64;

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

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

/// Create a uniform-colour backdrop texture: BGRA8 sRGB when `linear` is false,
/// RGBA16F linear when `linear` is true.
fn backdrop(
    device: &ID3D11Device,
    linear_rgb: [f32; 3],
    linear_format: bool,
) -> (ID3D11Texture2D, ID3D11ShaderResourceView) {
    let n = (SIZE * SIZE) as usize;
    let mut bytes: Vec<u8> = Vec::new();
    if linear_format {
        for _ in 0..n {
            for c in [linear_rgb[0], linear_rgb[1], linear_rgb[2], 1.0] {
                bytes.extend_from_slice(&f32_to_f16(c).to_le_bytes());
            }
        }
    } else {
        let srgb = [
            (linear_to_srgb(linear_rgb[0]) * 255.0).round() as u8,
            (linear_to_srgb(linear_rgb[1]) * 255.0).round() as u8,
            (linear_to_srgb(linear_rgb[2]) * 255.0).round() as u8,
            255u8,
        ];
        for _ in 0..n {
            bytes.extend_from_slice(&[srgb[2], srgb[1], srgb[0], srgb[3]]);
        }
    }
    let desc = D3D11_TEXTURE2D_DESC {
        Width: SIZE,
        Height: SIZE,
        MipLevels: 1,
        ArraySize: 1,
        Format: if linear_format {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        },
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
        SysMemPitch: SIZE * if linear_format { 8 } else { 4 },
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

/// Render the glass over a backdrop and return the RGBA of the centre pixel.
fn render_centre(
    device: &Device,
    srv: &ID3D11ShaderResourceView,
    encoding: BackdropEncoding,
) -> [u8; 4] {
    let material = Material::regular();
    let renderer = GlassRenderer::new_with_encoding(&device.device, SIZE, SIZE, encoding).unwrap();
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
    renderer.update_blur_roi(&device.context, srv, material.blur, [0, 0, SIZE, SIZE]);
    let shape = RoundedRect {
        cx: SIZE as f32 / 2.0,
        cy: SIZE as f32 / 2.0,
        hw: 30.0,
        hh: 30.0,
        r: 8.0,
    };
    let params = GlassParams::new(&material, [0.0, 0.0], shape, [SIZE as f32, SIZE as f32]);
    renderer.draw_glass(&device.context, &rtv, SIZE, SIZE, &params);
    let (w, h, px) = read_texture_rgba8(&device.device, &device.context, &target).unwrap();
    let (cx, cy) = (w as usize / 2, h as usize / 2);
    let o = (cy * w as usize + cx) * 4;
    [px[o], px[o + 1], px[o + 2], px[o + 3]]
}

#[test]
fn hdr_linear_backdrop_matches_srgb_backdrop() {
    let Ok(device) = Device::new() else {
        eprintln!("no D3D11 device available; skipping");
        return;
    };
    let linear_rgb = [0.5f32, 0.25, 0.125];
    let (_sdr_tex, sdr_srv) = backdrop(&device.device, linear_rgb, false);
    let (_hdr_tex, hdr_srv) = backdrop(&device.device, linear_rgb, true);

    let sdr = render_centre(&device, &sdr_srv, BackdropEncoding::Srgb);
    let hdr = render_centre(&device, &hdr_srv, BackdropEncoding::Linear);
    eprintln!("sRGB backdrop centre RGBA: {sdr:?}; HDR linear backdrop: {hdr:?}");

    // Fully covered at the centre: opaque.
    assert_eq!(sdr[3], 255);
    assert_eq!(hdr[3], 255);
    for c in 0..3 {
        let diff = (sdr[c] as i32 - hdr[c] as i32).abs();
        assert!(
            diff <= 6,
            "channel {c}: sRGB {sdr:?} vs HDR {hdr:?} differ by {diff}"
        );
    }

    // Sanity: the glass centre is brighter than the raw 0.5 linear value would be
    // only if exposure > 1; `regular()` has exposure 1.08 so red must be > 0.5 in sRGB.
    assert!(hdr[0] > 150, "red channel unexpectedly dark: {hdr:?}");
}
