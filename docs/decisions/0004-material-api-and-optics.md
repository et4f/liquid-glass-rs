# ADR 0004: Material API, colour space and optics approximations

- Status: accepted
- Date: 2026-12-23

## Context

The brief sketches a `GlassMaterial` draft and asks for: unified colour space
and units, defaults, legal ranges and documentation, backend-independent
parameters, a normal field with controllable curvature, a Fresnel approximation
and lightness of the core.

## Decision

1. **Type name and fields.** Keep `liquidglass_core::Material` (shorter, already used
   by CPU reference, golden tests and shader packing). Field mapping to the
   draft is documented in `docs/optical-model.md`. `edge_width → bevel`,
   `edge_highlight → rim_light/rim_shadow`, `tint[4] → tint[3] + tint_amount`.
   `roughness` is **not** in the struct yet: there is no microfacet model, and an
   ignored field is worse than an absent one.
2. **Ranges and sanitising.** Every field has a documented range; constants
   `IOR_RANGE`, `DISPERSION_RANGE`, `SIZE_RANGE`, `BLUR_RANGE` exist in
   `material.rs`. `Material::sanitized()` clamps fields, `Material::normalized()`
   also normalises `light_dir` (zero → default). Both render paths normalise
   before use, so wild inputs cannot produce NaNs or runaway offsets. Unit tests
   pin the clamping.
3. **Colour space.** All optics run in linear light. CPU converts at the
   boundary with `from_srgb8` / `to_srgb8`. GPU decodes sRGB in the blur
   downsample pass and encodes in the final glass pass (`srgbToLinear` /
   `linearToSrgb` in `shader.rs`); intermediate half-resolution textures hold
   linear values in 8-bit UNORM (accepted: small banding risk in very dark
   gradients, revisit with R16G16B16A16_FLOAT when HDR lands).
4. **Fresnel.** Rim reflection uses Schlick with F0 = 0.04 normalised so flat
   centre = 0 and the steepest bevel (75°) = 1; `fresnel.rs` and the HLSL
   `rimStrength` are the same three lines. This replaces the earlier empirical
   `(facing * (1 - cos_i))^1.5` band term. Lit and shaded lobes are multiplied
   by `rim_light` / `rim_shadow` as before.
5. **Normal field.** `normal.rs::normal_at(depth, bevel, outward)` is the single
   source of surface normals; `optics::refraction` consumes it instead of
   recomputing the tilt. Centre curvature is 0 (flat centre); edge curvature is
   the quarter-circle bevel profile clipped at `MAX_SLOPE`.
6. **Animation.** `animation.rs` provides `blend`, `blend_eased` and `Easing`;
   the core never reads a clock, callers pass normalised progress `t`.

## Consequences

- CPU reference and GPU shader share one model; golden images pin the CPU side,
  and the GPU side is checked visually with `--shot` readbacks at each change.
- Visual defaults were tuned before the Fresnel change. The new rim is narrower
  and brighter at the edge on the lit side; `reference.png` and the goldens
  were regenerated on 2026-12-23. Calibration against Apple's renderer on real
  hardware is still an open task; values live in `Material::regular()`.
- `roughness` and centre curvature can be added without breaking the API:
  `Material` is `#[derive(PartialEq)]` and `sanitized()` is the only place that
  knows ranges.