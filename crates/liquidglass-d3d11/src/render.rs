//! D3D11 renderer for glass: device helper, blur chain, glass pass.

use liquidglass_core::{Material, RoundedRect};
use windows::core::{Error, Result};
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_R16G16B16A16_FLOAT,
};

use crate::shader;

/// A D3D11 device and its immediate context.
pub struct Device {
    /// The device shared by capture, renderer and composition.
    pub device: ID3D11Device,
    /// Its immediate context (single-threaded use assumed).
    pub context: ID3D11DeviceContext,
}

impl Device {
    /// Create a hardware D3D11 device (feature level 11.1, falling back to 11.0)
    /// with `D3D11_CREATE_DEVICE_BGRA_SUPPORT`, needed for composition swap chains.
    pub fn new() -> Result<Self> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let levels = [
            windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_1,
            windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
        ];
        unsafe {
            D3D11CreateDevice(
                None::<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>,
                windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.ok_or_else(|| Error::from(E_FAIL))?;
        let context = context.ok_or_else(|| Error::from(E_FAIL))?;
        Ok(Self { device, context })
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurConstants {
    step_inv_size: [f32; 4],
    weights_a: [f32; 4],
    weights_b: [f32; 4],
}

/// Uniforms of the glass pass. Field order matches `GlassParams` in the shader.
///
/// Built with [`GlassParams::new`]; the fields are `float4` rows in the order the
/// HLSL constant buffer reads them (P0..P7). `p6[3]` is reserved for the output
/// encoding flag and is overwritten by [`GlassRenderer::draw_glass`]; `p7[3] != 0`
/// switches the glass pass to the opaque fallback colour in `p7[..3]` (reduced
/// transparency / high contrast), bypassing the backdrop sample.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GlassParams {
    /// P0: window origin xy (desktop px), shape centre xy (window px).
    pub p0: [f32; 4],
    /// P1: half size xy, corner radius, bevel width.
    pub p1: [f32; 4],
    /// P2: thickness, ior, dispersion, exposure.
    pub p2: [f32; 4],
    /// P3: saturation, tint amount, rim light, rim shadow.
    pub p3: [f32; 4],
    /// P4: light direction xy, shadow alpha, shadow blur.
    pub p4: [f32; 4],
    /// P5: shadow offset xy, 1 / backdrop width, 1 / backdrop height.
    pub p5: [f32; 4],
    /// P6: tint rgb, output encoding flag (1 = linear scRGB).
    pub p6: [f32; 4],
    /// P7: opaque fallback fill linear rgb, enabled flag (1 = solid fill).
    pub p7: [f32; 4],
}

impl GlassParams {
    /// Build the shader uniforms for one rounded-rect glass over a live backdrop.
    ///
    /// * `window_origin`: top-left of the overlay window relative to the captured output, in pixels.
    /// * `shape`: glass shape in window-local pixels.
    /// * `backdrop_size`: size of the captured output texture in pixels.
    pub fn new(
        material: &Material,
        window_origin: [f32; 2],
        shape: RoundedRect,
        backdrop_size: [f32; 2],
    ) -> Self {
        let m = material.normalized();
        Self {
            p0: [window_origin[0], window_origin[1], shape.cx, shape.cy],
            p1: [
                shape.hw,
                shape.hh,
                shape.r.max(0.0).min(shape.hw).min(shape.hh),
                m.bevel,
            ],
            p2: [m.thickness, m.ior, m.dispersion, m.exposure],
            p3: [m.saturation, m.tint_amount, m.rim_light, m.rim_shadow],
            p4: [
                m.light_dir[0],
                m.light_dir[1],
                m.shadow_alpha,
                m.shadow_blur,
            ],
            p5: [
                m.shadow_offset[0],
                m.shadow_offset[1],
                1.0 / backdrop_size[0],
                1.0 / backdrop_size[1],
            ],
            p6: [m.tint[0], m.tint[1], m.tint[2], 0.0],
            p7: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

/// How the backdrop texture encodes its pixel values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackdropEncoding {
    /// 8-bit sRGB-encoded desktop or scene (the normal case): the blur downsample
    /// decodes sRGB into linear light before blurring.
    Srgb,
    /// Linear-light float backdrop, e.g. the `R16G16B16A16_FLOAT` scRGB mirror of an
    /// HDR desktop: no sRGB decode is applied. With [`OutputEncoding::Srgb`] values
    /// above 1.0 are clipped where they enter the 8-bit blur chain; with
    /// [`OutputEncoding::Scrgb`] the blur chain is FP16 and they are preserved.
    Linear,
}

/// How the composition target (the swap chain back buffer) stores pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OutputEncoding {
    /// 8-bit `B8G8R8A8_UNORM` swap chain, sRGB-encoded, premultiplied alpha.
    /// The normal SDR case.
    #[default]
    Srgb,
    /// `R16G16B16A16_FLOAT` swap chain in linear scRGB
    /// (`DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709`), premultiplied alpha. The blur
    /// chain is FP16 linear too and the glass pass writes linear light unscaled,
    /// so highlights above 1.0 survive from an HDR scRGB backdrop to the
    /// compositor. Use with an HDR [`crate::Overlay`] (`OverlayConfig::hdr`).
    Scrgb,
}

/// Holds the shaders and the half-resolution blur chain.
///
/// Blur chain: full-res backdrop -> half-res copy -> horizontal blur -> vertical blur.
/// The glass pass samples the last texture.
pub struct GlassRenderer {
    vs: ID3D11VertexShader,
    blur_ps: ID3D11PixelShader,
    glass_ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    blur_cb: ID3D11Buffer,
    glass_cb: ID3D11Buffer,
    backdrop_encoding: BackdropEncoding,
    output_encoding: OutputEncoding,
    full_w: u32,
    full_h: u32,
    half_w: u32,
    half_h: u32,
    down_rtv: ID3D11RenderTargetView,
    _down_srv: ID3D11ShaderResourceView,
    h_rtv: ID3D11RenderTargetView,
    h_srv: ID3D11ShaderResourceView,
    v_rtv: ID3D11RenderTargetView,
    v_srv: ID3D11ShaderResourceView,
    _textures: Vec<ID3D11Texture2D>,
}

fn create_texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> Result<(
    ID3D11Texture2D,
    ID3D11RenderTargetView,
    ID3D11ShaderResourceView,
)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    let mut rtv: Option<ID3D11RenderTargetView> = None;
    let mut srv: Option<ID3D11ShaderResourceView> = None;
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.ok_or_else(|| Error::from(E_FAIL))?;
        device.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
        device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
        Ok((
            tex,
            rtv.ok_or_else(|| Error::from(E_FAIL))?,
            srv.ok_or_else(|| Error::from(E_FAIL))?,
        ))
    }
}

fn create_constant_buffer(device: &ID3D11Device, size: u32) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: size,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut cb: Option<ID3D11Buffer> = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut cb))? };
    cb.ok_or_else(|| Error::from(E_FAIL))
}

fn gaussian_weights(sigma: f32) -> [f32; 5] {
    let s = sigma.max(0.3);
    let mut w = [0.0f32; 5];
    for (k, slot) in w.iter_mut().enumerate() {
        *slot = (-((k * k) as f32) / (2.0 * s * s)).exp();
    }
    let total = w[0] + 2.0 * (w[1] + w[2] + w[3] + w[4]);
    for slot in w.iter_mut() {
        *slot /= total;
    }
    w
}

impl GlassRenderer {
    /// Renderer for an sRGB-encoded backdrop (8-bit desktop/scene textures).
    pub fn new(device: &ID3D11Device, full_w: u32, full_h: u32) -> Result<Self> {
        Self::new_with_encoding(device, full_w, full_h, BackdropEncoding::Srgb)
    }

    /// Renderer for a backdrop with the given pixel encoding. Use
    /// [`BackdropEncoding::Linear`] with a float mirror from an HDR desktop
    /// (`DesktopCapture::is_hdr()` / `WgcCapture::is_hdr()`). Output is the SDR
    /// sRGB 8-bit path; see [`GlassRenderer::new_with_encodings`] for HDR output.
    pub fn new_with_encoding(
        device: &ID3D11Device,
        full_w: u32,
        full_h: u32,
        backdrop_encoding: BackdropEncoding,
    ) -> Result<Self> {
        Self::new_with_encodings(
            device,
            full_w,
            full_h,
            backdrop_encoding,
            OutputEncoding::Srgb,
        )
    }

    /// Renderer for a backdrop encoding and an output encoding.
    ///
    /// With [`OutputEncoding::Scrgb`] the blur chain is FP16 linear light and the
    /// glass pass writes linear scRGB to an FP16 render target; pair it with an
    /// FP16 overlay (`OverlayConfig { hdr: true, .. }`). With
    /// [`OutputEncoding::Srgb`] the blur chain is 8-bit BGRA and the output is
    /// sRGB-encoded.
    pub fn new_with_encodings(
        device: &ID3D11Device,
        full_w: u32,
        full_h: u32,
        backdrop_encoding: BackdropEncoding,
        output_encoding: OutputEncoding,
    ) -> Result<Self> {
        let vs_bytes = shader::compile("VSMain", "vs_5_0")?;
        let blur_bytes = shader::compile("BlurPS", "ps_5_0")?;
        let glass_bytes = shader::compile("GlassPS", "ps_5_0")?;

        let mut vs: Option<ID3D11VertexShader> = None;
        let mut blur_ps: Option<ID3D11PixelShader> = None;
        let mut glass_ps: Option<ID3D11PixelShader> = None;
        unsafe {
            device.CreateVertexShader(&vs_bytes, None, Some(&mut vs))?;
            device.CreatePixelShader(&blur_bytes, None, Some(&mut blur_ps))?;
            device.CreatePixelShader(&glass_bytes, None, Some(&mut glass_ps))?;
        }

        let mut sampler: Option<ID3D11SamplerState> = None;
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        unsafe { device.CreateSamplerState(&sampler_desc, Some(&mut sampler))? };

        let blur_cb = create_constant_buffer(device, std::mem::size_of::<BlurConstants>() as u32)?;
        let glass_cb = create_constant_buffer(device, std::mem::size_of::<GlassParams>() as u32)?;

        let half_w = full_w.div_ceil(2);
        let half_h = full_h.div_ceil(2);
        // FP16 linear blur chain for HDR output so values above 1.0 are not
        // clipped between the passes; 8-bit BGRA for SDR output.
        let chain_format = if output_encoding == OutputEncoding::Scrgb {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        };
        let (down_tex, down_rtv, down_srv) = create_texture(device, half_w, half_h, chain_format)?;
        let (h_tex, h_rtv, h_srv) = create_texture(device, half_w, half_h, chain_format)?;
        let (v_tex, v_rtv, v_srv) = create_texture(device, half_w, half_h, chain_format)?;

        Ok(Self {
            vs: vs.ok_or_else(|| Error::from(E_FAIL))?,
            blur_ps: blur_ps.ok_or_else(|| Error::from(E_FAIL))?,
            glass_ps: glass_ps.ok_or_else(|| Error::from(E_FAIL))?,
            sampler: sampler.ok_or_else(|| Error::from(E_FAIL))?,
            blur_cb,
            glass_cb,
            backdrop_encoding,
            output_encoding,
            full_w,
            full_h,
            half_w,
            half_h,
            down_rtv,
            _down_srv: down_srv,
            h_rtv,
            h_srv,
            v_rtv,
            v_srv,
            _textures: vec![down_tex, h_tex, v_tex],
        })
    }

    /// How the backdrop texture passed to the blur chain is encoded.
    pub fn backdrop_encoding(&self) -> BackdropEncoding {
        self.backdrop_encoding
    }

    /// How the glass pass writes its output (SDR sRGB or HDR scRGB linear).
    pub fn output_encoding(&self) -> OutputEncoding {
        self.output_encoding
    }

    /// Rebuild the blur chain from a fresh full-resolution backdrop.
    /// `blur_px` is the blur radius of the material in full-resolution pixels.
    /// This blurs the whole backdrop; prefer [`GlassRenderer::update_blur_roi`].
    pub fn update_blur(
        &self,
        context: &ID3D11DeviceContext,
        backdrop_srv: &ID3D11ShaderResourceView,
        blur_px: f32,
    ) {
        self.update_blur_roi(
            context,
            backdrop_srv,
            blur_px,
            [0, 0, self.full_w, self.full_h],
        );
    }

    /// Rebuild only the part of the blur chain covering `roi`, given in full-resolution
    /// backdrop pixels as `[left, top, right, bottom]`.
    ///
    /// The caller should pad the ROI by the blur kernel reach plus the refraction reach of
    /// the material, so the glass never samples texels whose blur was cut off at the ROI border.
    /// Cost then scales with the glass area instead of the screen resolution.
    pub fn update_blur_roi(
        &self,
        context: &ID3D11DeviceContext,
        backdrop_srv: &ID3D11ShaderResourceView,
        blur_px: f32,
        roi: [u32; 4],
    ) {
        let left = roi[0].min(self.full_w);
        let top = roi[1].min(self.full_h);
        let right = roi[2].clamp(left, self.full_w);
        let bottom = roi[3].clamp(top, self.full_h);
        // Full-res ROI -> half-res texel range (round outward).
        let hl = left / 2;
        let ht = top / 2;
        let hr = right.div_ceil(2).max(hl).min(self.half_w);
        let hb = bottom.div_ceil(2).max(ht).min(self.half_h);
        if hr <= hl || hb <= ht {
            return;
        }
        let vp = [hl, ht, hr - hl, hb - ht];

        // Sigma in half-resolution texels.
        let sigma = (blur_px * 0.2).max(0.35);
        let w = gaussian_weights(sigma);
        // Downsample: one bilinear tap at each half-res pixel centre, no offsets.
        // An sRGB-encoded backdrop is decoded to linear light here; a linear
        // backdrop (HDR scRGB float) is used as-is.
        let half_inv = [1.0 / self.half_w as f32, 1.0 / self.half_h as f32];
        let decode_srgb = self.backdrop_encoding == BackdropEncoding::Srgb;
        self.blur_pass(
            context,
            backdrop_srv,
            &self.down_rtv,
            [0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0, 0.0],
            vp,
            half_inv,
            decode_srgb,
        );
        // Horizontal then vertical Gaussian at half resolution (already linear).
        let step_x = half_inv[0];
        let step_y = half_inv[1];
        self.blur_pass(
            context,
            &self._down_srv,
            &self.h_rtv,
            [step_x, 0.0],
            w,
            vp,
            half_inv,
            false,
        );
        self.blur_pass(
            context,
            &self.h_srv,
            &self.v_rtv,
            [0.0, step_y],
            w,
            vp,
            half_inv,
            false,
        );
    }

    /// Copy `source` into `target` 1:1 over `width x height` pixels (linear filter,
    /// exact at texel centres). Useful for showing an offscreen scene texture before
    /// glass is blended over it; see [`crate::GlassControl`].
    pub fn blit(
        &self,
        context: &ID3D11DeviceContext,
        source: &ID3D11ShaderResourceView,
        target: &ID3D11RenderTargetView,
        width: u32,
        height: u32,
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let inv = [1.0 / width as f32, 1.0 / height as f32];
        self.blur_pass(
            context,
            source,
            target,
            [0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0, 0.0],
            [0, 0, width, height],
            inv,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn blur_pass(
        &self,
        context: &ID3D11DeviceContext,
        input: &ID3D11ShaderResourceView,
        target: &ID3D11RenderTargetView,
        step: [f32; 2],
        weights: [f32; 5],
        vp: [u32; 4],
        inv: [f32; 2],
        decode_srgb: bool,
    ) {
        let constants = BlurConstants {
            step_inv_size: [step[0], step[1], inv[0], inv[1]],
            weights_a: [weights[0], weights[1], weights[2], weights[3]],
            weights_b: [weights[4], if decode_srgb { 1.0 } else { 0.0 }, 0.0, 0.0],
        };
        let viewport = D3D11_VIEWPORT {
            TopLeftX: vp[0] as f32,
            TopLeftY: vp[1] as f32,
            Width: vp[2] as f32,
            Height: vp[3] as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        unsafe {
            context.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            );
            context.VSSetShader(&self.vs, None);
            context.PSSetShader(&self.blur_ps, None);
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.RSSetViewports(Some(&[viewport]));
            context.OMSetRenderTargets(
                Some(&[Some(target.clone())]),
                None::<&ID3D11DepthStencilView>,
            );

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if context
                .Map(
                    &self.blur_cb,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped),
                )
                .is_ok()
            {
                (mapped.pData as *mut BlurConstants).write(constants);
                context.Unmap(&self.blur_cb, 0);
            }
            context.PSSetConstantBuffers(0, Some(&[Some(self.blur_cb.clone())]));
            context.PSSetShaderResources(0, Some(&[Some(input.clone())]));
            context.Draw(3, 0);
            // Unbind inputs so the next pass can render into them.
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
        }
    }

    /// Draw the glass layer over the current blur chain into `target` (the swap chain buffer).
    pub fn draw_glass(
        &self,
        context: &ID3D11DeviceContext,
        target: &ID3D11RenderTargetView,
        width: u32,
        height: u32,
        params: &GlassParams,
    ) {
        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        unsafe {
            context.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            );
            context.VSSetShader(&self.vs, None);
            context.PSSetShader(&self.glass_ps, None);
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.RSSetViewports(Some(&[viewport]));
            context.OMSetRenderTargets(
                Some(&[Some(target.clone())]),
                None::<&ID3D11DepthStencilView>,
            );

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if context
                .Map(
                    &self.glass_cb,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut mapped),
                )
                .is_ok()
            {
                // P6.w selects the composition encoding: 1.0 = FP16 linear scRGB.
                let mut uploaded = *params;
                uploaded.p6[3] = if self.output_encoding == OutputEncoding::Scrgb {
                    1.0
                } else {
                    0.0
                };
                (mapped.pData as *mut GlassParams).write(uploaded);
                context.Unmap(&self.glass_cb, 0);
            }
            context.PSSetConstantBuffers(0, Some(&[Some(self.glass_cb.clone())]));
            context.PSSetShaderResources(0, Some(&[Some(self.v_srv.clone())]));
            context.Draw(3, 0);
            context.PSSetShaderResources(0, Some(&[None]));
        }
    }
}

/// IEEE 754 binary16 -> binary32.
fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) & 1) as u32;
    let exp = ((h >> 10) & 0x1f) as u32;
    let mant = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign << 31
        } else {
            let mut m = mant;
            let mut e: i32 = 127 - 15 + 1;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            (sign << 31) | ((e as u32) << 23) | (m << 13)
        }
    } else if exp == 0x1f {
        (sign << 31) | (0xff << 23) | (mant << 13)
    } else {
        (sign << 31) | ((exp + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

/// Copy an `R16G16B16A16_FLOAT` scRGB texture back to the CPU as tightly packed
/// RGBA `f32` pixels in linear light, top row first.
///
/// Diagnostic helper for HDR output paths (FP16 swap chain back buffers, FP16
/// mirrors); like [`read_texture_rgba8`] it stalls the pipeline, so never call it
/// per frame. Returns an error if `texture` is not `R16G16B16A16_FLOAT`.
pub fn read_texture_scrgb_f32(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) -> Result<(u32, u32, Vec<f32>)> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    if desc.Format != DXGI_FORMAT_R16G16B16A16_FLOAT {
        return Err(Error::from(E_FAIL));
    }
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: desc.Width,
        Height: desc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe {
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| Error::from(E_FAIL))?;
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let w = desc.Width as usize;
        let h = desc.Height as usize;
        let pitch = mapped.RowPitch as usize;
        let src = mapped.pData as *const u16;
        let mut out = vec![0f32; w * h * 4];
        for y in 0..h {
            let row = std::slice::from_raw_parts(src.add(y * pitch / 2), w * 4);
            for x in 0..w {
                let o = (y * w + x) * 4;
                for c in 0..4 {
                    out[o + c] = f16_to_f32(row[x * 4 + c]);
                }
            }
        }
        context.Unmap(&staging, 0);
        Ok((desc.Width, desc.Height, out))
    }
}

/// Copy a BGRA8 texture back to the CPU and return tightly packed RGBA8 pixels, top row first.
///
/// Diagnostic helper (screenshots, tests). It stalls the pipeline for one readback,
/// so never call it in the per-frame path. For FP16 scRGB textures use
/// [`read_texture_scrgb_f32`].
pub fn read_texture_rgba8(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) -> Result<(u32, u32, Vec<u8>)> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    // The readback loop assumes exactly four bytes per pixel in BGRA order.
    if !matches!(
        desc.Format,
        DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
            | DXGI_FORMAT_B8G8R8A8_TYPELESS
    ) {
        return Err(Error::from(E_FAIL));
    }
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: desc.Width,
        Height: desc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe {
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| Error::from(E_FAIL))?;
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let w = desc.Width as usize;
        let h = desc.Height as usize;
        let pitch = mapped.RowPitch as usize;
        let src = mapped.pData as *const u8;
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let row = std::slice::from_raw_parts(src.add(y * pitch), w * 4);
            for x in 0..w {
                let o = (y * w + x) * 4;
                out[o] = row[x * 4 + 2]; // R
                out[o + 1] = row[x * 4 + 1]; // G
                out[o + 2] = row[x * 4]; // B
                out[o + 3] = row[x * 4 + 3]; // A
            }
        }
        context.Unmap(&staging, 0);
        Ok((desc.Width, desc.Height, out))
    }
}

/// How far outside the glass shape the backdrop has to stay valid, in full-resolution pixels.
///
/// Covers the refraction reach of the bevel (`thickness` scaled by the worst-case offset)
/// plus the blur kernel footprint, with some slack. Use it to pad the ROI passed to
/// [`GlassRenderer::update_blur_roi`].
pub fn backdrop_margin(material: &Material) -> u32 {
    let m = material.normalized();
    (m.thickness * 0.8 + m.blur * 2.0 + 24.0).ceil() as u32
}

/// Desktop-space rectangle helper used by callers that place overlays relative to an output.
pub fn rect_offset(outer: RECT, inner: RECT) -> [f32; 2] {
    [
        (inner.left - outer.left) as f32,
        (inner.top - outer.top) as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_readback_rejects_a_different_pixel_layout() {
        let Ok(device) = Device::new() else { return };
        let (texture, _, _) =
            create_texture(&device.device, 8, 8, DXGI_FORMAT_R16G16B16A16_FLOAT).unwrap();
        assert!(read_texture_rgba8(&device.device, &device.context, &texture).is_err());
    }

    #[test]
    fn shader_radius_fits_short_side() {
        for (radius, expected) in [(-1.0, 0.0), (5.0, 5.0), (200.0, 12.0)] {
            let shape = RoundedRect::from_rect(0.0, 0.0, 100.0, 24.0, radius);
            let params = GlassParams::new(&Material::regular(), [0.0; 2], shape, [128.0; 2]);
            assert_eq!(params.p1[2], expected);
        }
    }
}
