# Changelog

All notable changes to `liquid-glass-rs` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-24

First public snapshot. Workspace crates: `liquidglass-core`, `liquidglass-d3d11`,
`liquidglass-backdrop`, `liquidglass-overlay`.

### Added

- **liquidglass-core**: platform-independent optics with zero runtime
  dependencies — SDF shapes (`Circle`, `RoundedRect`, `ShapeGroup`), bevel normal
  field, Snell refraction with per-channel dispersion, Schlick Fresnel rim light,
  frosted blur pyramid, material parameters with ranges/sanitising, time-driven
  material animation and a CPU reference compositor used by tests and examples.
- **liquidglass-d3d11**: native Direct3D 11 backend — HLSL `GlassPS` shader,
  half-resolution ROI blur chain, `GlassRenderer` with `BackdropEncoding::Srgb` /
  `Linear` and `OutputEncoding::Srgb` / `Scrgb`, `GpuTimer` (D3D11 timestamp
  queries), DirectComposition overlay window (`OverlayConfig`: capture exclusion,
  click-through, FP16 scRGB HDR swap chain), and the in-app `GlassControl`
  (single and batch `draw_batch` API) for glass over an application's own scene
  texture.
- **liquidglass-backdrop**: DXGI Desktop Duplication capture (dirty/move-rect
  copies, echo-frame filter with optional GPU content verification —
  `DesktopCapture::set_verify_ignored_changes` compares ignored rects and
  `set_verify_all_changes` ordinary dirty rects bit for bit against the mirror so
  real changes underneath the overlay are not lost and other capture-excluded
  windows do not trigger redraws —
  hardware cursor box, output-rect tracking, QPC frame timestamp, HDR float
  mirror), Windows Graphics Capture fallback for monitors and single windows,
  `list_outputs` with per-output rect/DPI/HDR info.
- **liquidglass-overlay**: one-call `GlassOverlay` API (`Source::{dxgi, wgc_monitor,
  wgc_window, wgc_hwnd}`, `Config`, `HdrOutput`, `pump`/`run`/`run_for`,
  `move_panel_to` runtime repositioning, `Stats`, screenshots, automatic
  capture-loss recovery) plus the `liquidglass-overlay` CLI
  demo, `inapp-demo` and `playground` binaries and the `one_liner` example.
- Docs (`README.md`, `docs/`), tests (unit, GPU, HDR, image regression goldens),
  CI (fmt, clippy, test, msrv, docs, release build), dual MIT OR Apache-2.0
  licensing.

### Fixed

- Glass overlay no longer freezes inside its own panel when content underneath
  it changes (typing in a window below, an IME candidate list appearing or
  disappearing, an animation): ignored-rect content verification copies those
  frames and re-renders, so a vanished IME candidate is no longer left baked into
  the glass. Enabled automatically for `GlassOverlay` when `exclude_from_capture`
  is on; `--no-exclude` keeps the previous rectangle-only behaviour.
- Echo filter no longer counts verified real changes as skipped rectangles.
- Two overlapping overlays no longer redraw each other: presenting one overlay
  dirties its window rectangle in the other's DXGI duplication stream even though
  no captured pixel changes. `set_verify_all_changes` (enabled by `GlassOverlay`
  with exclusion) compares the rects against the mirror and drops pixel-identical
  frames; a static pair now stays idle instead of rendering ~35-40 fps each.
- `GlassOverlay::move_panel_to` repositions a panel at runtime; move-triggered
  frames re-blur at the new ROI together with the glass pass and are timed like
  any other rendered frame (no capture latency sample, since no captured frame
  caused them). Moving to the current position is a no-op.

### Known limitations

- A real HDR display (wide luminance range, SDR-white brightness mapping) was not
  verified; both test outputs are SDR and the HDR composition path is exercised
  through `--hdr-output force` only. Multi-monitor and mixed-DPI layout were
  verified on a two-output setup (2560×1600 @ 200 % + 2560×1440 @ 125 %).
- No DWM hook: only public APIs (D3D11, DirectComposition, DXGI, WGC) are used.

[0.1.0]: https://github.com/et4f/liquid-glass-rs/releases/tag/v0.1.0