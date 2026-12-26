# Changelog

All notable changes to `liquid-glass-rs` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **liquidglass-d3d11**: `Overlay::wait_for_vblank` (waits for the vertical
  blank of the output that hosts the window, re-resolved by window center on
  move), `Overlay::composition_rate` (DWM compositor frame rate from
  `IDCompositionDevice::GetFrameStatistics`) and `Overlay::rect()` returning the
  live window rectangle.
- **liquidglass-backdrop**: DXGI capture seeds the whole mirror on the first
  frame and after any mirror rebuild; when dirty/move region metadata is
  unavailable it falls back to a full-frame copy. HDR outputs request FP16 scRGB
  through `IDXGIOutput5::DuplicateOutput1` with an `B8G8R8A8_UNORM` fallback, and
  `is_hdr()` follows the negotiated capture format.
- **liquidglass-overlay**: opt-in desktop tests (`--ignored`) for capture-loss
  recovery/re-seeding and WGC window-resize mirror rebuild; unit tests for
  shadow offset, radius clamping, pacing holds and read-back format checks.

### Changed

- Refresh-locked / adaptive pacing now waits on the hosted display's vblank
  instead of the swap chain frame-latency waitable (the waitable keeps waking on
  the compositor clock, which is not the display's refresh rate in mixed-refresh
  multi-monitor setups). Falls back to `wait_for_frame` when no output matches.
  Measured cadence: steady 8.33 ms on a 120 Hz primary and 10.00 ms on a 100 Hz
  secondary; 16.67 ms on a 60 Hz primary.
- `Overlay::move_to` uses `SWP_NOREDRAW | SWP_NOSENDCHANGING` so the window move
  does not repaint on its own before the new frame is presented; `move_to`
  checks `EndDeferWindowPos` and falls back to per-window moves if batching
  fails.
- `GlassOverlay` capture recovery yields: each `pump` attempts to reopen the
  capture at most once, retries 250 ms apart and returns `StepKind::Idle` while
  waiting (honouring `timeout_ms` and the `run`/`run_for` deadline instead of
  blocking the host loop). Rendering waits for the replacement mirror to be
  seeded (`backdrop_ready`) before drawing or blurring; `sync_targets` re-creates
  the renderer and HDR swap chain when the first frame's format differs from the
  initial output description. `move_panel_to` works while the capture is down.
- WGC window capture checks the frame's `ContentSize` and reports
  `DXGI_ERROR_ACCESS_LOST` when the captured window was resized, so the mirror
  and frame pool are rebuilt at the new size; DXGI capture also reports capture
  loss when the duplicated surface size no longer matches the mirror.
- Pacing holds (`keep_paced`, adaptive `on_move`) never shorten a longer lock or
  an indefinite `set_paced(true)`.
- Layout and optics: rounded radii are clamped to half the shorter side in the
  CPU SDF, `GlassParams` and layout/hit region; the shadow margin accounts for
  both X and Y shadow offsets; the drop shadow is drawn only outside the glass,
  with a hard antialiased edge for zero shadow blur (CPU reference and HLSL
  agree); solid fallback skips glass refraction; the playground uses the
  margin-corrected panel origin. Golden images updated accordingly.
- `Overlay::is_click_through` state is reused when recovery rebuilds the
  overlay; `read_texture_rgba8` rejects textures that are not 4-byte BGRA;
  `request_screenshot` requests a redraw and a failed read-back yields `None`
  instead of aborting `pump`; `last_present_time` is reset per `acquire`;
  `read_move_rects` returns whether the query succeeded.

### Fixed

- A dragged overlay no longer jitters: `GlassOverlay::move_panel_to` records the
  target position and `pump` moves the window right before presenting the frame
  rendered for that position, so the shown pixels and the window's place on
  screen change in the same composition (previously the window jumped to the
  new position while still showing the old frame until the next present).
- Echo verification never compares against an uninitialised mirror (the first
  frame and any format/size change seed the whole mirror), and missing move-rect
  metadata no longer causes partial copies that leave stale pixels.
- A capture that cannot be reopened (anymore) no longer traps `pump` in an
  infinite retry loop.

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
  click-through, FP16 scRGB HDR swap chain), a frame-latency waitable object on
  the swap chain (`Overlay::is_frame_paced` / `wait_for_frame`; the chain is
  created with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` so
  `SetMaximumFrameLatency(1)` applies), and the in-app `GlassControl`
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
  `move_panel_to` runtime repositioning, `Pacing::{OnDemand, RefreshLocked,
  Adaptive}` with `Config::{pacing, pacing_idle}`, `set_paced`/`keep_paced`/
  `is_paced` for refresh-locked present, `Stats`, screenshots, automatic
  capture-loss recovery) plus the `liquidglass-overlay` CLI
  demo (`--pacing on-demand|adaptive|refresh`, `--pacing-idle MS`),
  `inapp-demo` and `playground` binaries and the `one_liner` example.
- **Input hit-testing without blocking the desktop**: the overlay window is now
  split into a visual window (layered + transparent, never takes mouse input) and
  an invisible input window whose `SetWindowRgn` region is the glass panel's
  rounded rectangle (`OverlayConfig::hit_region` / `HitRegion`, `Overlay::input_hwnd`,
  `Overlay::set_hit_region`, `Overlay::set_click_through`). Clicks on the shadow
  margin and outside the rounded corners pass through to the windows below;
  `Config::click_through` still makes the whole panel click-through. Both windows
  move together through `DeferWindowPos` (`Overlay::move_to`). Verified with real
  `SendInput` clicks against a target window and pixel-identical swap-chain output.
  `liquidglass-d3d11::overlay::pump_messages_tracked` reports
  `WM_SETTINGCHANGE` / `WM_THEMECHANGED` alongside `WM_QUIT`.
- **System preference fallback** (`liquidglass_overlay::prefs::SystemPreferences`):
  reads high contrast (`SPI_GETHIGHCONTRAST`), transparency effects
  (`Personalize\EnableTransparency`), client-area animations / UI effects and the
  app theme. `Config::respect_system_preferences` (default on) switches the panel to
  an opaque solid fill (glass shader `P7`; high contrast uses the system
  `COLOR_WINDOW` colour and no shadow, transparency off uses the theme surface) and
  keeps `Pacing::Adaptive` from staying refresh-locked after a move when animations
  are off. The opaque fallback skips backdrop re-blurs/redraws on desktop changes.
  Preferences re-apply live on `WM_SETTINGCHANGE` / `WM_THEMECHANGED`;
  `GlassOverlay::system_preferences`, `uses_opaque_fallback`,
  `refresh_system_preferences`; CLI `--ignore-system-prefs`.
- **Refresh-locked pacing**: `pump` waits for the swap chain's frame-latency
  waitable object before rendering and presents one frame per display refresh
  independent of backdrop changes, so motion keeps a display-synchronised
  rhythm; `Adaptive` enables it while the panel moves or `keep_paced` is active
  and falls back to on-demand after `pacing_idle` (default 500 ms). The vsync
  wait is reported separately in `Step::wait_ms` / `Stats::wait_ms`, so GPU
  blur/glass timestamps no longer include it; see
  `docs/decisions/0005-refresh-locked-pacing.md` and `docs/performance.md`.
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
- Composition swap chain maximum frame latency is now actually enforced: the
  chain is created with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`
  before `SetMaximumFrameLatency(1)` (without the flag that call failed with
  `DXGI_ERROR_INVALID_CALL` and no waitable handle existed).
- Blur is only re-run when the backdrop changed inside the glass or the panel
  moved; paced frames over a still backdrop reuse the cached blur chain and run
  only the glass pass.
- `draw_ms` is measured from the start of the render phase (after the
  frame-slot wait in paced mode) to the end of the draw.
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
- Refresh-locked pacing measured at 60 Hz and 120 Hz: 180 frames in 3.0 s
  (~59.8 fps) with the output at 60 Hz and 240 frames in 2.0 s (120 fps,
  8.33 ms cadence, GPU glass ~0.7–1.1 ms) with the primary switched to its
  120 Hz mode; adaptive motion 181 frames in 1.5 s at 120 Hz. Composition
  cadence follows the primary output (a 100 Hz secondary was capped at 60 fps
  when the primary was 60 Hz and ticked at 8.33 ms when it was 120 Hz). The
  actual scanout interval on the 100 Hz panel was not measured independently.

[0.1.0]: https://github.com/et4f/liquid-glass-rs/releases/tag/v0.1.0