//! HLSL sources and the compile helper.
//!
//! Two pipelines share one full-screen triangle:
//!   * `BlurPS`  – separable Gaussian on the half-resolution backdrop chain.
//!   * `GlassPS` – the optics from `liquidglass-core`, ported to one pixel shader.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use windows::core::{Error, PCSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, ID3DInclude};

/// The HLSL source of both pipelines (`VSMain`, `BlurPS`, `GlassPS`), compiled at
/// run time with `D3DCompile` (see [`compile`]).
pub const SOURCE: &str = r#"
Texture2D<float4> Src : register(t0);
SamplerState Lin : register(s0);

struct VSOut {
    float4 pos : SV_Position;
};

VSOut VSMain(uint id : SV_VertexID) {
    VSOut o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.pos = float4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    return o;
}

// sRGB <-> linear. All optics run in linear light (same as liquidglass-core).
float3 srgbToLinear(float3 c) {
    float3 lo = c / 12.92;
    float3 hi = pow((c + 0.055) / 1.055, 2.4);
    return lerp(lo, hi, step(0.04045, c));
}

float3 linearToSrgb(float3 c) {
    c = saturate(c);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(c, 1.0 / 2.4) - 0.055;
    return lerp(lo, hi, step(0.0031308, c));
}

// Schlick Fresnel reflectance of a dielectric, and the rim strength used by liquidglass-core.
float schlickFresnel(float cosTheta, float f0) {
    float m = 1.0 - saturate(cosTheta);
    float m2 = m * m;
    return f0 + (1.0 - f0) * m2 * m2 * m;
}

float rimStrength(float cosI) {
    const float F0 = 0.04;
    const float STEEPEST = 0.2588;
    return saturate((schlickFresnel(cosI, F0) - F0) / (schlickFresnel(STEEPEST, F0) - F0));
}

cbuffer BlurParams : register(b0) {
    float4 StepInvSize; // xy: uv step per tap, zw: 1 / output size
    float4 WeightsA;    // x: centre, y..w: taps 1..3
    float4 WeightsB;    // x: tap 4, y: 1 when the input is sRGB-encoded (downsample pass)
};

float4 BlurPS(VSOut i) : SV_Target {
    float2 uv = i.pos.xy * StepInvSize.zw;
    float2 s = StepInvSize.xy;
    float4 c = Src.Sample(Lin, uv) * WeightsA.x;
    c += (Src.Sample(Lin, uv + s)       + Src.Sample(Lin, uv - s))       * WeightsA.y;
    c += (Src.Sample(Lin, uv + s * 2.0) + Src.Sample(Lin, uv - s * 2.0)) * WeightsA.z;
    c += (Src.Sample(Lin, uv + s * 3.0) + Src.Sample(Lin, uv - s * 3.0)) * WeightsA.w;
    c += (Src.Sample(Lin, uv + s * 4.0) + Src.Sample(Lin, uv - s * 4.0)) * WeightsB.x;
    // The backdrop arrives sRGB-encoded; the blur chain stores linear light.
    if (WeightsB.y > 0.5) c.rgb = srgbToLinear(c.rgb);
    return c;
}

cbuffer GlassParams : register(b0) {
    float4 P0; // windowOrigin.xy (desktop px), centre.xy (window px)
    float4 P1; // halfSize.xy, radius, bevel
    float4 P2; // thickness, ior, dispersion, exposure
    float4 P3; // saturation, tintAmount, rimLight, rimShadow
    float4 P4; // lightDir.xy, shadowAlpha, shadowBlur
    float4 P5; // shadowOffset.xy, 1 / backdropWidth, 1 / backdropHeight
    float4 P6; // tint.rgb, P6.w = 1 writes linear scRGB (HDR float target) instead of sRGB-encoded output
    float4 P7; // opaque fallback fill linear rgb (reduced transparency / high contrast), P7.w = 1 enables it
};

float sdRoundRect(float2 q, float2 b, float r) {
    float2 d = abs(q) - b + r;
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - r;
}

float glassSdf(float2 p, float2 c, float2 hs, float r) {
    return sdRoundRect(p - c, hs, r);
}

float2 refractOffset(float ior, float cosI, float2 nOut, float slopeInv, float thickness) {
    float eta = 1.0 / max(ior, 1.0);
    float sin2T = eta * eta * (1.0 - cosI * cosI);
    float cosT = sqrt(max(1.0 - sin2T, 0.0));
    float k = eta * cosI - cosT;
    float2 txy = k * nOut;
    float tz = -eta + k * slopeInv;
    return txy * (thickness / max(-tz, 1e-4));
}

float4 GlassPS(VSOut i) : SV_Target {
    float2 p = i.pos.xy;
    float2 c = P0.zw;
    float2 hs = P1.xy;
    float r = P1.z;
    float bevel = P1.w;
    float thickness = P2.x;
    float ior = P2.y;
    float dispersion = P2.z;
    float exposure = P2.w;
    float saturation = P3.x;
    float tintAmount = P3.y;
    float rimLight = P3.z;
    float rimShadow = P3.w;
    float2 lightDir = P4.xy;
    float shadowAlpha = P4.z;
    float shadowBlur = P4.w;
    float2 shadowOffset = P5.xy;
    float2 invDesk = P5.zw;

    float d = glassSdf(p, c, hs, r);
    float coverage = saturate(0.5 - d);

    // Drop shadow: outside the shape, shifted by the offset.
    float sd = sdRoundRect(p - c - shadowOffset, hs, r);
    // Zero blur is a hard, pixel-antialiased shadow. Avoid coincident smoothstep edges.
    float shadowMask = shadowBlur > 0.0
        ? 1.0 - smoothstep(-shadowBlur, shadowBlur * 2.5, sd)
        : saturate(0.5 - sd);
    float shadowA = shadowAlpha * shadowMask;

    float3 col = float3(0.0, 0.0, 0.0);
    if (coverage > 0.0 && P7.w <= 0.5) {
        const float E = 0.5;
        float gx = glassSdf(p + float2(E, 0.0), c, hs, r) - glassSdf(p - float2(E, 0.0), c, hs, r);
        float gy = glassSdf(p + float2(0.0, E), c, hs, r) - glassSdf(p - float2(0.0, E), c, hs, r);
        float gl = length(float2(gx, gy));
        float2 outward = gl > 1e-6 ? float2(gx, gy) / gl : float2(0.0, -1.0);
        float2 inward = -outward;

        float depth = max(-d, 0.0);
        float slope = 0.0;
        if (bevel > 0.0 && depth < bevel) {
            float t = depth / bevel;
            float h = sqrt(max(1.0 - (1.0 - t) * (1.0 - t), 1e-4));
            slope = min((1.0 - t) / h, 3.7321);
        }
        float slopeInv = 1.0 / sqrt(1.0 + slope * slope);
        float cosI = slopeInv;
        float2 nOut = -inward * slope * slopeInv;

        float2 desk = p + P0.xy;
        float2 offG = refractOffset(ior, cosI, nOut, slopeInv, thickness);
        float2 offR = refractOffset(ior - 0.5 * dispersion, cosI, nOut, slopeInv, thickness);
        float2 offB = refractOffset(ior + 0.5 * dispersion, cosI, nOut, slopeInv, thickness);

        col.r = Src.Sample(Lin, (desk + offR + 0.5) * invDesk).r;
        col.g = Src.Sample(Lin, (desk + offG + 0.5) * invDesk).g;
        col.b = Src.Sample(Lin, (desk + offB + 0.5) * invDesk).b;

        float lum = dot(col, float3(0.2126, 0.7152, 0.0722));
        col = (lum + (col - lum) * saturation) * exposure;
        col *= 1.0 + (P6.rgb - 1.0) * tintAmount;

        // Rim light and rim shadow: Fresnel strength splits into a lit and a shaded side.
        float facing = dot(outward, lightDir);
        float rim = rimStrength(cosI);
        float lit = pow(max(facing, 0.0), 1.5) * rim * rimLight;
        float shade = pow(max(-facing, 0.0), 1.5) * rim * rimShadow;
        float rimLum = saturate(lum * exposure);
        col = col * (1.0 - shade) + lit * (0.35 + rimLum * 0.65);

        float edge = exp(-(d + 1.25) * (d + 1.25) / 0.9) * pow(max(facing, 0.0), 0.75) * rimLight * 0.9;
        col += edge;
    }

    // Two composition targets:
    //   * P6.w <= 0.5: 8-bit sRGB swap chain, premultiplied alpha (sRGB-encoded).
    //   * P6.w >  0.5: FP16 linear scRGB swap chain (HDR composition), premultiplied
    //     alpha. Values > 1.0 are kept: linear light is written unscaled, so
    //     highlights from an HDR scRGB backdrop pass through unclipped.
    float outAlpha = coverage + shadowA * (1.0 - coverage);
    // Opaque fallback (reduced transparency / high contrast): the panel is filled
    // with a solid colour instead of sampling the backdrop. The drop shadow outside
    // the shape is kept (shadowAlpha is controlled by the material).
    // Linear output cannot represent negative light (saturation > 1 over a bright
    // highlight overshoots below zero); clamp to 0. The sRGB branch saturates too.
    float3 outColor = (P7.w > 0.5) ? P7.rgb : max(col, 0.0);
    outColor = (P6.w > 0.5) ? outColor : linearToSrgb(outColor);
    return float4(outColor * coverage, outAlpha);
}
"#;

/// Compile one entry point. Target is e.g. `vs_5_0` or `ps_5_0`.
pub fn compile(entry: &str, target: &str) -> Result<Vec<u8>, Error> {
    compile_source(SOURCE, entry, target)
}

/// Compile one entry point from an arbitrary HLSL source (for custom scene shaders
/// that share the caller's device with this crate).
pub fn compile_source(source: &str, entry: &str, target: &str) -> Result<Vec<u8>, Error> {
    let entry_c = CString::new(entry).unwrap();
    let target_c = CString::new(target).unwrap();
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let result = unsafe {
        D3DCompile(
            source.as_ptr() as *const core::ffi::c_void,
            source.len(),
            PCSTR::null(),
            None,
            None::<&ID3DInclude>,
            PCSTR(entry_c.as_ptr() as *const u8),
            PCSTR(target_c.as_ptr() as *const u8),
            0,
            0,
            &mut blob,
            Some(&mut errors),
        )
    };
    if result.is_err() || blob.is_none() {
        if let Some(err) = &errors {
            let msg = unsafe { CStr::from_ptr(err.GetBufferPointer() as *const c_char) };
            eprintln!("shader compile error in {entry}: {}", msg.to_string_lossy());
        }
        return Err(Error::from(E_FAIL));
    }
    let blob = blob.unwrap();
    let bytes = unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
    };
    Ok(bytes.to_vec())
}
