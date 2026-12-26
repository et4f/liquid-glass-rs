# Public API review — 0.1.0

Scope: every public item of the four workspace crates, as listed by
`cargo doc --workspace --no-deps` (all items carry documentation;
`missing_docs` is a warning in every crate).

## Surface

| Crate | Entry points |
|---|---|
| `liquidglass-core` | Modules `geometry`, `normal`, `optics`, `fresnel`, `material`, `animation`, `blur`, `backdrop`, `color`, `render`; types `Material`, `Circle`, `RoundedRect`, `ShapeKind`, `ShapeGroup`, `SurfaceNormal`, `Backdrop`, `BlurPyramid`, `Glass`, `Easing`; `Material::regular/clear/thin/scaled/blend/blend_eased`; pure functions `refraction`, `normal_at`, `surface_slope`, `schlick`, `rim_strength`, `smooth_min`, `srgb_to_linear`, `linear_to_srgb`, `luma`, `clamp01`, `smoothstep`, `composite`, `from_srgb8`, `to_srgb8`; range constants (`BLUR_RANGE`, `SIZE_RANGE`, `IOR_RANGE`, `DISPERSION_RANGE`, `CHANNEL_IOR`, `GLASS_F0`, `COS_I_STEEPEST`, `MAX_SLOPE`). |
| `liquidglass-d3d11` | `Device`, `GlassRenderer` (`new`, `new_with_encodings`, `update_blur_roi`, `draw_glass`, `blur_items`, …), `GlassParams`, `GlassControl` (`new`, `with_encodings`, `blit_scene`, `blur_scene`, `draw`, `draw_batch`), `GlassItem`, `Overlay` (`new`, `new_with`, `rtv`, `present`, `move_to`, `rect`, `wait_for_vblank`, `composition_rate`, `wait_for_frame`, `is_frame_paced`, `is_hdr`, `format`, `hwnd`, `input_hwnd`, `set_hit_region`, `set_click_through`, …), `OverlayConfig` (`hit_region`), `HitRegion` (`contains`), `GpuTimer`, `BackdropEncoding`, `OutputEncoding`, `backdrop_margin`, `rect_offset`, `read_texture_rgba8`, `read_texture_scrgb_f32`, module `shader` (`SOURCE`, `compile`, `compile_source`), module `overlay` (`pump_messages`, `pump_messages_tracked`). |
| `liquidglass-backdrop` | `DesktopCapture` (`new`, `acquire`, `set_verify_ignored_changes`, `set_verify_all_changes`, `mirror`, `srv`, `size`, …), `Frame`, `wgc::WgcCapture` (`new`, `new_for_window`, `acquire`, `mirror`, `srv`, `size`, …), `list_outputs`, `OutputInfo`, `is_access_lost`, `is_hdr_color_space`. |
| `liquidglass-overlay` | `GlassOverlay` (`new`, `with_config`, `run`, `run_for`, `pump`, `enable_stats`, `set_render`, `move_panel_to`, `set_paced`, `keep_paced`, `is_paced`, `system_preferences`, `uses_opaque_fallback`, `refresh_system_preferences`, `stats`, `stats_report`, `request_screenshot`, `take_screenshot`, `mirror_rgba8`, `info`, `device`, `overlay`, `hwnd`, `is_hdr_backdrop`, `is_hdr_output`, `recoveries`, `frames_*`, `last_*`, …), `Source` (`dxgi`, `dxgi_output`, `wgc_monitor`, `wgc_monitor_output`, `wgc_window`, `wgc_hwnd`), `Config` (`pacing`, `pacing_idle`, `respect_system_preferences`, …), module `prefs` (`SystemPreferences`), `Pacing`, `PanelSpec`, `HdrOutput`, `Step` (`wait_ms`, …), `StepKind`, `Stats` (`wait_ms`, …), `LayoutInfo`, `set_dpi_awareness`, `percentiles`, re-exports `list_outputs`, `OutputInfo`, `Material`. |

## Review notes

- **Layering holds.** `liquidglass-core` has no runtime dependencies and no
  Windows types; only `liquidglass-d3d11`, `liquidglass-backdrop` and
  `liquidglass-overlay` mention `windows::*`. `liquidglass-overlay` only
  re-exports types it actually hands back (`Material`, `OutputInfo`,
  `list_outputs`).
- **Encoding switches are consistent.** The same `BackdropEncoding` /
  `OutputEncoding` enums drive both `GlassRenderer::new_with_encodings` and
  `GlassControl::with_encodings`; the `new` constructors are the sRGB defaults.
- **Error handling.** Constructors and per-frame calls return
  `windows::core::Result`; no panics on bad input (dimensions and material
  parameters are clamped, see `Material::sanitised`). `Overlay` releases its
  window in `Drop`.
- **Ownership.** `GlassOverlay` owns device, capture, renderer, overlay and
  window; callers that need the pieces individually use `liquidglass-d3d11`
  and `liquidglass-backdrop` directly, as shown in the README.
- **Feature gating.** `png` is confined to the `cli` feature (default on) of
  `liquidglass-overlay`, used only by its two demo binaries.
- **Extension points left open on purpose.** Multiple outputs (one
  `GlassOverlay` per output), a C ABI and a non-Rust example are tracked in
  `docs/roadmap.md`; none of them requires a breaking change to the current
  types. Refresh-locked present is exposed through `Pacing` /
  `set_paced` / `keep_paced` (a host that wants its own vsync loop can still
  call `Overlay::wait_for_vblank` directly, with `Overlay::wait_for_frame` as the
  frame-latency waitable fallback).

## Stability statement

The listed items are the intended 0.1.x API: no breaking changes are planned
for 0.1.x patch releases. A final freeze (removing or renaming anything that
changes) will be declared before 1.0.0; additions such as new `Source`
variants or new `Config` fields are the only expected changes until then.