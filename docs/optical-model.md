# Optical model

This is a **screen-space refraction approximation** for 2D screen content. A
desktop capture carries colour only, with no depth or 3D geometry behind it, so
the glass is modelled as a thin slab with a rounded bevel at its edge, and the
lensing is a displacement of the backdrop sample computed from the bevel
normal. It is not a full 3D ray tracer and does not claim to be physically
exact in every scene.

All equations live in `crates/liquidglass-core` and are mirrored one-to-one in
`crates/liquidglass-d3d11/src/shader.rs` (`GlassPS`). The CPU version is the
reference: tests and golden images pin its behaviour.

## Coordinate system and units

- Pixels, physical (DPI-aware) coordinates, x right, y down.
- The view ray is `(0, 0, 1)` (towards the viewer). Snell's law is applied in
  the plane of the bevel normal and the view direction.
- Lengths are in pixels at 1x scale for the material; GPU callers pass physical
  pixels and a display scale > 1 should scale `bevel`, `thickness`,
  `shadow_blur`, `shadow_offset` and the shape extents together.
- Colour: linear light everywhere inside the optics. sRGB is decoded on input
  and encoded on output only.

## Geometry (`geometry.rs`)

Shapes are analytic signed distance fields (negative inside):

- Circle: `d(p) = |p - c| - r`
- Rounded rect: `q = |p - c| - (hw, hh) + r`,
  `d = |max(q, 0)| + min(max(q.x, q.y), 0) - r`
- `ShapeGroup`: several shapes combined with the quadratic polynomial
  `smooth_min(a, b, k)`; `k > 0` produces the liquid "merge" bridge between
  overlapping shapes.

No SDF texture is involved, so edges stay sharp at any resolution. The outward
gradient `∇d` is computed with central differences and gives the wall direction.

## Normal field (`normal.rs`)

Near the edge the surface rises with a quarter-circle bevel profile
`h(t) = sqrt(1 - (1 - t)^2)`, `t = depth / bevel ∈ [0, 1]`, where `depth` is the
distance inside the shape. Its slope `dh/dd = (1 - t) / h(t)` is clipped at
`MAX_SLOPE = tan 75° ≈ 3.7321` and is zero beyond the bevel (flat centre).

```text
slope  = surface_slope(depth, bevel)
inv    = 1 / sqrt(1 + slope^2)                 // = cos_i
normal = (outward.x * slope * inv, outward.y * slope * inv, inv)
```

`cos_i` is the cosine between the view ray and the normal and is the only
surface angle the rest of the model needs. `normal_at` returns both.
The **edge curvature** is controlled by the bevel profile (its width and the
steepest slope); the **centre curvature** is zero (flat centre). A dome-shaped
centre curvature term is not implemented; the API keeps the normal field in
one place so it can be added without touching refraction, Fresnel or shading.

## Refraction and dispersion (`optics.rs`)

For a point `depth` inside the edge:

```text
eta   = 1 / ior_c
sin2t = eta^2 * (1 - cos_i^2)
cos_t = sqrt(max(1 - sin2t, 0))
k     = eta * cos_i - cos_t
t_xy  = k * normal.xy
t_z   = -eta + k * cos_i
run   = thickness / max(-t_z, 1e-4)
offset_c = t_xy * run
```

Each colour channel has its own index `ior_c = ior + dispersion * c` with
`c ∈ {-0.5, 0.0, +0.5}` for R, G, B. Dispersion is therefore a *spread* of the
refraction, not a fixed pixel offset: on the flat centre all three channels
agree exactly (no fringes), and at the rim the blue channel bends slightly more
than red. Typical offsets at the bevel are a few pixels; the default
`dispersion = 0.06` gives only a few percent blue/red separation relative to
the lensing itself (asserted by a unit test).

Sample coordinates stay in range because every sampler clamps to the backdrop
edge, so refraction near the screen border shows edge-extended pixels rather
than black or wrapped content.

## Fresnel rim (`fresnel.rs`)

Reflection is approximated with Schlick's formula for a dielectric with
normal-incidence reflectance `F0 = 0.04` (n = 1.5):

```text
F(cos) = F0 + (1 - F0) * (1 - cos)^5
rim    = clamp((F(cos_i) - F0) / (F(cos 75°) - F0), 0, 1)
```

`rim` is 0 on the flat centre and 1 at the steepest bevel, concentrating the
reflection into the curved rim. The light direction `light_dir` (unit vector
towards the light) splits it into two lobes:

```text
facing = dot(outward, light_dir)
lit    = max(facing, 0)^1.5  * rim * rim_light
shade  = max(-facing, 0)^1.5 * rim * rim_shadow
col    = col * (1 - shade) + lit * (0.35 + 0.65 * rimLuma)
```

A thin specular hairline sits 1.25 px inside the edge on the lit side:

```text
edge = exp(-(d + 1.25)^2 / 0.9) * max(facing, 0)^0.75 * rim_light * 0.9
```

## Tone, tint, shadow

- Exposure and saturation are applied to the lensed backdrop in linear light:
  `col = (luma + (col - luma) * saturation) * exposure`.
- Tint multiplies the glass by `1 + (tint - 1) * tint_amount`.
- Drop shadow: outside the shape, `alpha = shadow_alpha * (1 - smoothstep(-shadow_blur, 2.5 * shadow_blur, d_shifted))`,
  where `d_shifted` is the SDF evaluated at `p - shadow_offset`.
- Coverage from the SDF: `coverage = saturate(0.5 - d)`.

## Blur

Blur is a material property, separate from refraction, applied to the backdrop
before the refraction offsets are sampled.

- CPU reference: `BlurPyramid`, a mip-like stack of box-blur levels with
  radius `2^i` px; sampling at radius `r` blends the two nearest levels.
- GPU: half-resolution chain, downsample (bilinear, also decodes sRGB to linear)
  then a separable 9-tap Gaussian with `sigma_half = max(0.2 * blur_px, 0.35)`.
  Only the ROI around the glass is rendered (see `rendering-backends.md`).

## Material parameters

`Material` (`material.rs`) and its documented ranges:

| field | meaning | range | `regular()` | `clear()` |
|---|---|---|---|---|
| `bevel` | width of the curved rim, lensing only happens here | 0..=512 px | 28 | 28 |
| `thickness` | optical thickness of the slab | 0..=256 px | 14 | 16 |
| `ior` | refractive index (green) | 1.0..=2.5 | 1.5 | 1.5 |
| `dispersion` | index spread, blue minus red | 0..=0.5 | 0.06 | 0.06 |
| `blur` | backdrop blur radius | 0..=128 px | 6 | 1.5 |
| `exposure` | multiplier on lensed backdrop | 0..=4 | 1.08 | 1.12 |
| `saturation` | saturation multiplier | 0..=4 | 1.15 | 1.2 |
| `tint` (rgb) | transmission colour multiplier | 0..=2 per channel | 1,1,1 | 1,1,1 |
| `tint_amount` | strength of `tint` | 0..=1 | 0 | 0 |
| `rim_light` | lit Fresnel rim strength | 0..=4 | 0.9 | 0.9 |
| `rim_shadow` | shaded Fresnel rim strength | 0..=4 | 0.35 | 0.25 |
| `light_dir` | unit vector towards the light | unit | (-0.4,-0.8) | same |
| `shadow_alpha` | drop shadow opacity | 0..=1 | 0.28 | 0.28 |
| `shadow_blur` | drop shadow blur radius | 0..=256 px | 18 | 18 |
| `shadow_offset` | drop shadow offset | -512..=512 px | (0,6) | (0,6) |

`Material::sanitized()` clamps every field into range; `Material::normalized()`
also normalises `light_dir` (zero vectors fall back to the default). Both the
CPU renderer and the GPU parameter packing call `normalized()`.

### Mapping from the brief's draft `GlassMaterial`

| Brief draft | `Material` | Note |
|---|---|---|
| `ior` | `ior` | same meaning |
| `thickness` | `thickness` | same meaning |
| `dispersion` | `dispersion` | index spread across R..B |
| `blur` | `blur` | separate from refraction |
| `edge_width` | `bevel` | width of the curved rim |
| `edge_highlight` | `rim_light` (+ `rim_shadow`) | split into lit and shaded lobes |
| `tint: [f32; 4]` | `tint: [f32; 3]` + `tint_amount` | alpha is carried by coverage |
| `roughness` | **not implemented** | no microfacet BRDF; surface roughness would blur the rim reflection. Reserved as a future field. |

Additional fields beyond the draft: `exposure`, `saturation` (tone mapping of the
lensed backdrop), `light_dir`, drop shadow parameters.

## Animation (`animation.rs`)

The core never reads a clock. `blend(from, to, t)` interpolates every material
field; `blend_eased` applies `Easing::{Linear, EaseInOutCubic, EaseOutCubic}`
to `t` first. Callers compute `t = elapsed / duration` from their own timer.

## Known approximations

1. Screen-space 2D refraction: no scene depth, so content behind the glass is
   displaced as a flat image; nothing is occluded or revealed in 3D.
2. A uniform slab thickness times the bevel slope stands in for path length; no
   internal multiple reflections or absorption (Beer–Lambert) are modelled.
3. Surface roughness is not modelled (only whole-surface `blur` of the backdrop).
4. Centre curvature is zero; edge curvature is set by the bevel profile.
5. GPU pass supports a single rounded rect; CPU `ShapeGroup` supports circles,
   rounded rects and smooth-min fusion. Multi-shape GPU output lives in the
   CPU reference and golden tests only for now.
6. The rim is lit by a single directional light, no environment reflection.