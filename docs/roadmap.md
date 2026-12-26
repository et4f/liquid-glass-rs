# Roadmap

Status as of 2026-12-23.

## Milestone 0 — repository and feasibility study

- [x] Environment check: rustc/cargo 1.100.0 stable-x86_64-pc-windows-msvc,
      VS Build Tools 2022, D3D11 hardware device, 2560x1600 output (200 % scaling).
- [x] Candidate repositories re-checked via GitHub API (`repo-survey.md`), with
      licenses: one unlicensed, two GPL-3.0, the rest MIT/Apache-2.0.
- [x] Architecture decision records: `decisions/0001`–`0004`.
- [x] First-stage GPU backend chosen: native D3D11 (ADR 0001).
- [x] License policy: `MIT OR Apache-2.0`, LICENSE-MIT and LICENSE-APACHE in the root.
- [x] Deliverables: `docs/architecture.md`, `docs/optical-model.md`,
      `docs/rendering-backends.md`, `docs/decisions/`, `docs/dependency-audit.md`,
      `docs/repo-survey.md`.

## Milestone 1 — static-texture optical core

- [x] Cargo workspace with `liquidglass-core` (zero runtime dependencies).
- [x] Material and geometry types (`Material`, `Circle`, `RoundedRect`,
      `ShapeGroup` with smooth-min fusion).
- [x] Analytic SDF shapes, sharp at any resolution.
- [x] Normal field (`normal.rs`: bevel slope → 3D normal, cos_i; centre flat,
      edge curvature from the bevel profile).
- [x] Screen-space Snell refraction, per-channel IOR for dispersion (`optics.rs`).
- [x] Fresnel approximation (`fresnel.rs`, Schlick F0 = 0.04, normalised rim),
      shared by the CPU reference and `GlassPS`.
- [x] Edge highlight, rim shadow, drop shadow, exposure/saturation/tint, blur.
- [x] Material ranges, sanitising and `normalized()`; unit tests.
- [x] Animation helpers (`blend`, `blend_eased`, `Easing`); no clock in the core.
- [x] Static-texture examples: `reference` (fused panel + circles),
      `static-image-lens` (rounded rect and circle, optional `--bg image.png`).
- [x] Material playground: `playground` binary (GPU, static texture, live tuning
      of 10 parameters from the keyboard).
- [x] Unit tests (27 in `liquidglass-core`) and image regression tests
      (`tests/image_regression.rs`, 8 golden PNGs: grid/text/gradient/edge ×
      rounded-rect/circle).
- [x] Performance baseline recorded (`docs/performance.md`).
- [x] No DXGI, DWM or capture dependency in `liquidglass-core`.

## Milestone 2 — Windows desktop runtime

- [x] DXGI Desktop Duplication capture with dirty-rect copies and echo filter.
      Ignored-rect content verification (`set_verify_ignored_changes`, GPU
      compute bit-exact compare, on by default for `GlassOverlay` when
      `exclude_from_capture` is on): real changes underneath the overlay
      (typing, IME candidate list, animation) are copied and rendered instead
      of freezing the mirror; confirmed echoes are still dropped.
- [x] GPU texture path, no per-frame CPU readback.
- [x] Transparent top-most overlay window + DirectComposition swap chain,
      one frame in flight.
- [x] ROI-limited blur and relevance filter for changed regions.
- [x] Per-monitor DPI awareness v2, physical-pixel geometry.
- [x] Capture-loss recovery (recreate duplication on mode change / unlock;
      demo retries and recenters, verified via `--simulate-lost-after`).
- [x] Windows Graphics Capture fallback (`liquidglass-backdrop::wgc::WgcCapture`):
      monitor-scoped capture (`WgcCapture::new`, `--wgc`) and window-scoped
      capture (`WgcCapture::new_for_window`, `--wgc-window TITLE`), same
      `acquire` interface, same recovery path. Verified: monitor frames,
      exclusion, swap-chain output, `--simulate-lost-after` recovery, window
      mirror/shot of another app's window, window closed mid-run → ACCESS_LOST
      → recovery retries until deadline. WGC has no echo filter (monitor capture
      relies on `WDA_EXCLUDEFROMCAPTURE`; window capture needs none).
      `SystemRelativeTime` is mapped to QPC so WGC capture→present latency is
      reported by `--stats` (measured P50 0.4–0.7 ms).
- [x] Output enumeration and DPI-aware sizing: `liquidglass_backdrop::list_outputs`
      (rect, primary, DPI, bits per color, HDR, color space), demo `--list-outputs`;
      `Material::scaled` + `--scale F` (default = host output DPI / 96), panel
      logical size kept across 100/150/200 % scaling.
- [x] Multi-output overlays and mixed-DPI layout: verified on a 2-output setup
      (2560×1600 @ 200 % at (0, 0) + 2560×1440 @ 125 % at (2560, −706), both SDR):
      `--output 0/1` on DXGI and WGC monitor capture, scale from the host output
      DPI (2.0 / 1.25), panel centred on the host output, negative virtual-desktop
      coordinates, capture-loss recovery on the secondary output, `--hdr-output
      force` (FP16 scRGB) on the secondary output, and two `--output` processes
      running at the same time (one `GlassOverlay` per output). There is no
      single-process multi-output API: one instance owns one output.
- [x] HDR desktop backdrops: `R16G16B16A16_FLOAT` scRGB mirror in `DesktopCapture`
      (format taken from output color space, re-created from the first frame's
      actual format) and in `WgcCapture` (monitor; window capture stays 8-bit);
      `is_hdr()`; `GlassRenderer::new_with_encoding(.., BackdropEncoding::Linear)`
      skips the sRGB decode; equivalence test `liquidglass-d3d11/tests/hdr_backdrop.rs`
      (float linear backdrop vs sRGB-encoded backdrop, centre pixel within 6/255).
- [x] HDR output: `OverlayConfig::hdr` creates an `R16G16B16A16_FLOAT` composition
      swap chain with `DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709`; `OutputEncoding::Scrgb`
      (`GlassRenderer::new_with_encodings`) switches the blur chain to FP16 linear and
      the glass pass to linear scRGB output with no clipping at 1.0 (negatives
      clamped). `HdrOutput::{Auto, Off, Force}` policy (`--hdr-output`), re-evaluated
      on recovery (swap chain rebuilt if the HDR state changed). Verified by
      `liquidglass-d3d11/tests/hdr_output.rs` (highlights 4.0/2.0 survive the blur chain and
      the FP16 swap chain back buffer, SDR path unchanged) and by `--hdr-output force`
      on the SDR dev machine (renders, presents, screenshot identical to SDR path).
      Not verified on a real HDR display: final highlight brightness / SDR-white
      mapping by DWM, and HDR10 (PQ) output encoding (only scRGB linear is used; the
      captured PQ HDR10 backdrop arrives as scRGB from DXGI/WGC, so output stays
      scRGB).
- [x] Quantified latency/timing: `GpuTimer` (D3D11 timestamp queries, async
      readback, no stall) records GPU blur/glass pass times; `liquidglass-overlay --stats`
      and `inapp-demo --stats` print CPU, GPU, capture→present latency (DXGI
      `LastPresentTime`, WGC `SystemRelativeTime`→QPC) and present cadence
      (interval between rendered frames) P50/P95/P99; release-build numbers and
      memory footprint recorded in `performance.md`.
- [x] Refresh-locked pacing (paced present): composition swap chain created with
      `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`, maximum frame latency
      1 and a frame-latency waitable object; `Pacing::{OnDemand, RefreshLocked,
      Adaptive}` (`Config::{pacing, pacing_idle}`, `set_paced`, `keep_paced`,
      `is_paced`). In paced mode `pump` waits for the vertical blank of the
      display hosting the window before any GPU work (`Overlay::wait_for_vblank`,
      falling back to the frame-latency waitable object when no output matches)
      and presents one frame per display refresh independent of desktop content;
      `move_panel_to` records the target and `pump` moves the window right before
      presenting the frame rendered for the new position. `Adaptive` falls back
      to on-demand `pacing_idle` (default 500 ms) after the last move /
      `keep_paced`; a shorter hold never truncates a longer one. Blur is cached
      when the backdrop is still; `wait_ms` reported separately. Measured on the
      dev machine (60 Hz and 120 Hz primary, 100 Hz secondary, DXGI and WGC) in
      `performance.md`;
      composition cadence follows the primary output (100 Hz secondary not
      independently scanout-verified).
- [x] In-app control entry point: `GlassControl` (glass over the application's own
      scene texture, premultiplied blend, ROI blur) + `inapp-demo` binary.
- [x] `GlassControl` batch API: `GlassItem`, `blur_items`, `draw_items`,
      `draw_batch`; overlapping or touching padded ROIs are merged so many
      controls share blur passes (3 `merge_rois` unit tests; `inapp-demo` uses it).
- [x] High-level library API `liquidglass_overlay::GlassOverlay` in the `liquidglass-overlay`
      crate: one-line start `GlassOverlay::new(Source::dxgi())?.run()`, sources
      `Source::{dxgi, dxgi_output, wgc_monitor, wgc_monitor_output, wgc_window,
      wgc_hwnd}`, `Config` (material, `PanelSpec`, scale, exclusion, click-through,
      `HdrOutput`), `pump`/`run`/`run_for`, `Step`/`StepKind`, opt-in `Stats`
      (`enable_stats`, `stats_report`), `request_screenshot`/`take_screenshot`,
      `mirror_rgba8`, `info()`, `simulate_capture_loss`, `move_panel_to`;
      recovery (including HDR swap chain rebuild) moves into the library. The `liquidglass-overlay` binary is now
      a thin CLI demo over it; `one_liner` example; 4 library unit tests. API
      reviewed for 0.1.0 (`docs/api-review.md`); several `GlassOverlay` instances
      (one per output) running concurrently was verified on two outputs; a
      host-owned paced present is now available (`Pacing`, `set_paced`,
      `keep_paced`), verified at 60 Hz and 120 Hz primary refresh.
- [x] Overlapping overlays on one output: two `GlassOverlay` processes whose
      panels overlap by most of their area; content verification of ordinary
      dirty rects (`set_verify_all_changes`) stops them from waking each other
      (static pair idle apart from real desktop changes); one or both moving at a
      16 ms tick keep ~60 fps each on the Intel Arc iGPU with ~90 MB working set
      each and 8-10 % GPU 3D-engine utilization for the pair
      (`docs/performance.md`). Verified semantics: each glass refracts the desktop
      beneath both panels; the upper glass occludes the lower one in the overlap.
- [x] Shape-aware hit-testing: two-window overlay (layered+transparent visual
      window + invisible `SetWindowRgn` rounded-rect input window), `HitRegion`,
      `OverlayConfig::hit_region`, `Overlay::{input_hwnd, set_hit_region,
      set_click_through}`, batched `DeferWindowPos` moves; shadow margin and
      corners click through, real `SendInput` click test verified, pixels unchanged.
- [x] System preference policy: `prefs::SystemPreferences` (high contrast,
      transparency effects, client animations / UI effects, app theme);
      `Config::respect_system_preferences` (default on) applies opaque solid fill
      (shader `P7`; high contrast uses `COLOR_WINDOW` and no shadow) and reduced
      motion for `Pacing::Adaptive`; live refresh on `WM_SETTINGCHANGE` /
      `WM_THEMECHANGED` via `pump_messages_tracked`; CLI `--ignore-system-prefs`.
      Verified on the dev machine (transparency off -> solid fallback, 1 frame
      rendered vs live glass), one unit test suite (`prefs`, `effective_appearance`).

## Milestone 3 — SDK

- [x] API docs on every public item: all four crates carry `#![warn(missing_docs)]`
      and build warning-free; CI fails on any warning (`RUSTFLAGS=-D warnings`,
      clippy `-D warnings`, `rustdoc -D warnings`).
- [x] Release hygiene: crate metadata (readme, keywords, categories), CI
      workflow (fmt / clippy / test / doc / release build artifact), `.gitignore`.
- [x] Rust public API reviewed for 0.1.0 (`docs/api-review.md`); 0.1.x keeps it
      compatible, final freeze before 1.0.0 (review `GlassOverlay`, `Config`, `Source`,
      `HdrOutput`, `Stats`, `OverlayConfig`, `OutputEncoding`).
- [x] Project renamed to `liquid-glass-rs` with crates `liquidglass-core`,
      `liquidglass-d3d11`, `liquidglass-backdrop`, `liquidglass-overlay`.
- [x] MSRV verified: `windows` 0.101 (edition 2024) requires Rust 1.85, so
      `rust-version = "1.85"`; `cargo +1.85 check --workspace --all-targets --locked`
      passes (CI job `msrv`).
- [x] `png` is an optional feature `cli` (default on) of `liquidglass-overlay`,
      needed only by the demo binaries; the library builds with
      `--no-default-features`.
- [x] Publish prep: `repository` metadata and README badges point to
      `https://github.com/et4f/liquid-glass-rs`. crates.io publishing is still
      undecided (the repository is private for now; the `liquidglass-*` crate
      names were free on crates.io when checked on 2026-12-24).
- [ ] C ABI crate.
- [ ] At least one non-Rust example.
- [ ] Versioning and API docs.

## Milestone 4 — DWM experimental integration

- [ ] Separate, opt-in research crate; build compatibility table; kill switch.
- [ ] Never a dependency of the core crates.
