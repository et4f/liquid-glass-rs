# liquid-glass-rs

[![CI](https://github.com/et4f/liquid-glass-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/et4f/liquid-glass-rs/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Platform](https://img.shields.io/badge/platform-Windows-0078D6.svg)](https://github.com/et4f/liquid-glass-rs)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-000000.svg?logo=rust)](Cargo.toml)

Real-time liquid glass for Windows, written in Rust: lensing, colour dispersion,
frost and rim light, for both in-app controls and desktop overlays.

**中文说明**：面向 Windows 的 Rust 实时液态玻璃库，同时支持应用内控件（`GlassControl`，含多控件批量 API）和桌面悬浮层（`GlassOverlay` 一行启动，DXGI Desktop Duplication 主源 + Windows Graphics Capture 兜底/单窗口捕获，合成走 DirectComposition，HDR 输出走 FP16 scRGB 交换链）。光学内核与平台无关，GPU 后端为原生 D3D11。已完成 Milestone 0/1，Milestone 2 的桌面捕获（含回声过滤、捕获丢失自动恢复）、应用内控件、WGC 单窗口捕获、DPI 感知缩放、HDR 镜像与 HDR 输出、逐帧 CPU/GPU/延迟统计已可实时运行。

## Architecture in one glance

| Crate | Layer | Purpose |
|---|---|---|
| [`liquidglass-core`](crates/liquidglass-core) | optics | SDF shapes, normal field, Snell refraction + dispersion, Schlick Fresnel rim, material ranges, animation, CPU reference renderer. Zero runtime dependencies, no Windows types. |
| [`liquidglass-d3d11`](crates/liquidglass-d3d11) | GPU render + compositor | HLSL `GlassPS` + half-res ROI blur chain, D3D11 renderer (`BackdropEncoding::Srgb` / `Linear` for HDR float backdrops; `OutputEncoding::Srgb` / `Scrgb` for 8-bit sRGB or FP16 linear HDR composition), `GpuTimer` (D3D11 timestamp queries, async readback), DirectComposition overlay window (`OverlayConfig`: capture exclusion, click-through, FP16 scRGB HDR swap chain, premultiplied flip swap chain, one frame in flight, per-frame back-buffer RTV; two-window hit-testing with `HitRegion` / `hit_region` + `input_hwnd` / `set_hit_region` so only the rounded panel takes mouse input and the shadow margin passes clicks through), a frame-latency waitable object on the swap chain (`is_frame_paced` / `wait_for_frame`; the swap chain is created with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` so maximum frame latency 1 actually applies), display-clock pacing helpers (`wait_for_vblank` for the output hosting the window, `composition_rate`), `GlassControl` for in-app glass over the app's own scene texture, with a batch API (`GlassItem` / `draw_batch`) that merges the ROIs of many controls into shared blur passes. |
| [`liquidglass-backdrop`](crates/liquidglass-backdrop) | capture | DXGI Desktop Duplication: dirty/move-rect copies, content-verified echo filter (GPU bit-exact compare of ignored *and* ordinary dirty rects so changes underneath the overlay are not lost and other capture-excluded windows do not trigger redraws), hardware cursor box, output-rect tracking, QPC frame timestamp, HDR float mirror. `list_outputs`: per-output rect, DPI, HDR/color-space info. `wgc::WgcCapture`: Windows Graphics Capture fallback, monitor-scoped (`new`) or window-scoped (`new_for_window`), HDR-aware, frame timestamp mapped to QPC. Capture-loss recovery in the demo for all modes. |
| [`liquidglass-overlay`](crates/liquidglass-overlay) | runtime library + demos | Library `liquidglass_overlay`: high-level `GlassOverlay` (one line: `GlassOverlay::new(Source::dxgi())?.run()`, or `Source::wgc_monitor()` / `Source::wgc_window("title")` / `Source::wgc_hwnd(hwnd)`; `Config` for material/panel/scale/exclusion/click-through/HDR output/pacing and `respect_system_preferences`; `prefs::SystemPreferences` + opaque solid fallback for reduced transparency / high contrast and reduced-motion pacing; `pump`/`run`/`run_for`; `move_panel_to` to reposition the panel at runtime; `Pacing::{OnDemand, RefreshLocked, Adaptive}` + `set_paced`/`keep_paced`/`is_paced` for refresh-locked present; opt-in `Stats`; screenshots; automatic capture-loss recovery and HDR-state swap chain rebuild). Binaries: `liquidglass-overlay` CLI demo, `inapp-demo`, `playground`. Example: `one_liner`. |

Design docs: [architecture](docs/architecture.md) · [optical model](docs/optical-model.md) ·
[rendering backends](docs/rendering-backends.md) · [performance](docs/performance.md) ·
[usage scenarios & theme/UI test tooling](docs/scenarios.md) ·
[roadmap](docs/roadmap.md) · [API review](docs/api-review.md) · [dependency audit](docs/dependency-audit.md) ·
[reference repos](docs/repo-survey.md) · [ADRs](docs/decisions/).

## How it works

1. **Backdrop**: DXGI Desktop Duplication hands over the composed desktop plus the regions that changed. The first frame seeds the entire GPU mirror. Later frames copy only changed regions, with a full refresh if region metadata is unavailable. Frames whose changes fall entirely inside our own overlay window (or the hardware cursor box) are checked against the mirror on the GPU: identical pixels are our own presentation echoing back and are dropped (breaking the Present → duplicate → redraw loop); differing pixels are a real change underneath the overlay (typing, an IME candidate list, an animation) and are copied and rendered.
2. **Blur**: a half-resolution Gaussian chain (downsample decodes sRGB → linear), rebuilt only over the *ROI* around the glass (padded for refraction and kernel reach), so cost scales with panel size, not screen resolution.
3. **Glass**: one pixel shader applies analytic rounded-rect SDF, bevel normals, per-channel Snell refraction with dispersion, Schlick Fresnel rim (F0 = 0.04), edge hairline, drop shadow, then encodes sRGB and writes premultiplied alpha into the composition swap chain.
4. **Relevance filter**: a desktop change that does not touch the glass ROI is copied into the mirror but does not trigger a blur or redraw.

The CPU reference renderer in `liquidglass-core` implements the same equations and is
pinned by unit tests and golden images; the HLSL shader mirrors it.

## Status

| Area | State |
|---|---|
| `liquidglass-core` optics, tests, goldens | done: 29 unit tests, 8 golden images |
| `liquidglass-d3d11` renderer + overlay window | working; 3 batch-API unit tests, HDR/sRGB backdrop equivalence test, HDR output tests (FP16 scRGB keeps highlights > 1.0; FP16 composition swap chain presents; SDR path unchanged) |
| `liquidglass-backdrop` DXGI capture with content-verified echo filter | working: ignored rects and ordinary dirty rects are compared bit-exactly on the GPU (compute shader + 4-byte read-back per group, only when a frame has candidate rects) so real changes under the overlay keep the glass live while echoes and other capture-excluded windows (e.g. a second glass overlay) are dropped; automatic capture-loss recovery in the demo; HDR float mirror (`is_hdr()`) |
| `liquidglass-backdrop` WGC (`--wgc` / `--wgc-window TITLE`) | working: monitor and single-window capture, capture-loss recovery, frame timestamp mapped to QPC so capture→present latency is measured for WGC too; no echo filter (use the default exclusion for monitor capture) |
| `liquidglass-backdrop::list_outputs` + DPI-aware layout | working: per-output rect/DPI/HDR listing (`--list-outputs`); demo scales panel and material by output DPI (`--scale` overrides) |
| `liquidglass_overlay` library (`GlassOverlay`) + demo + `playground` | working: one-line DXGI/WGC overlay entry, `Config`/`pump`/`run`/`run_for`, `move_panel_to` runtime repositioning, built-in `Stats` + `--stats`, screenshots, recovery incl. HDR state change; unit tests for layout, pacing, system preferences and HDR, plus opt-in desktop recovery tests |
| In-app control path (`GlassControl` + `inapp-demo`) | working: glass over the app's own scene texture, premultiplied blend; batch API for many controls (`draw_batch`, 3 ROI-merge unit tests) |
| Multi-monitor / mixed DPI / HDR | `list_outputs`, `--output INDEX`, per-monitor v2 physical pixels, DPI-scaled panel/material; HDR desktop mirror + linear blur chain + **FP16 scRGB composition swap chain** (`--hdr-output auto|off|force`). **Multi-monitor verified** on a 2-output layout (2560×1600 @ 200 % primary + 2560×1440 @ 125 % secondary at negative desktop Y): DXGI and WGC monitor capture on both outputs, scale follows the host output DPI (2.0 / 1.25), panel centred on each output, two overlays running at once, capture-loss recovery and `--hdr-output force` on the secondary. **Not** verified on a real HDR display (both outputs SDR) |
| Refresh-locked pacing (`Pacing`) | working: `OnDemand` (default; idle when the backdrop is still), `RefreshLocked` (one frame per display refresh), `Adaptive` (refresh-locked while the panel moves or `keep_paced` is active, back to on-demand `pacing_idle` — default 500 ms — after the last activity). `pump` first waits for the vertical blank of the display hosting the window (`Overlay::wait_for_vblank`, falling back to the swap chain's frame-latency waitable object when no output matches) before rendering, and presents with `Present(1)`. On the 120 Hz primary (move+present applied atomically, see `move_panel_to`) a 2.5 s drag rendered 300 frames (120 fps): present gap mean 8.33 ms, p50 8.33, p95 8.64; CPU draw 0.09 ms, `Present` call 0.95 ms, GPU blur 1.38 ms, glass 0.53 ms. On the 100 Hz secondary (primary at 120 Hz) a 1.2 s drag rendered 120 frames (100 fps): gap mean 10.00 ms, p50 10.00, p95 10.05; GPU blur 0.27 ms, glass 0.69 ms. At 60 Hz (primary set to 60 Hz) the cadence was a steady 16.67 ms (p50 16.67, p95 16.71); a 100 Hz secondary while the primary was 60 Hz ran at ~60 fps with uneven 10/20/30 ms gaps and recovered 100 fps once the primary was 120 Hz. The wait is reported separately (`wait_ms`) and stays outside the GPU timestamps; GPU costs at 2560×1600 @ 200 % stay around 0.5–1.5 ms per frame. Adaptive fallback observed ~500 ms after the last move. Verified on DXGI and WGC, 60 Hz and 120 Hz primary (display-side scanout not independently measured) |
| Two overlapping overlays on one output | verified with two processes (default 860×480 DIP panel → 1720×960 px panel in a 1928×1168 window at 200 %): both stay idle when nothing moves (0 cross-triggered redraws; CPU ~0.05 s per 3 s each), one or both moved continuously at a 16 ms tick keep ~60 fps each (mean present interval 16.6 ms) with ~90 MB working set each and ~8–10 % GPU 3D-engine utilization for the pair; see [docs/performance.md](docs/performance.md). Each overlay excludes itself from capture, so each glass samples the real desktop beneath both panels: in the overlap the upper glass occludes the lower one; the upper glass does not refract the lower glass |
| C ABI SDK, DWM research crate | planned (Milestone 3/4) |

Measured (2560×1600 at 200 % scaling, 860×480 panel in a 966×586 window,
`--stats`): GPU glass cost (blur chain + glass pass) P50 0.34 ms (dev, DXGI) /
0.90 ms (release, DXGI under background GPU load); CPU after-acquire→draw end
P50 0.07 ms, DXGI capture→present latency P50 0.8 ms / P95 1.9 ms, working set
~92 MB in the release overlay demo (release-build numbers and memory in
[docs/performance.md](docs/performance.md)); ~0.5 ms CPU per changed frame for the
capture loop; near zero when nothing changes; no desktop pixel readback in the
frame path (echo verification reads back one 4-byte flag on echo frames only).

## Overlay options

- `WDA_EXCLUDEFROMCAPTURE` hides the overlay from every capture path (DXGI, screenshots, screen recording), so the glass never samples itself. Cost: it also disappears from user screenshots/recordings. `--no-exclude` keeps it visible to captures; echo filtering still prevents a feedback loop as long as the content behind it is not repainting across the panel every frame.
- Content-verified echo filter: with exclusion on, a frame whose dirty rects all lie inside the overlay window (or cursor box) is not dropped blindly, and neither is a dirty rect that comes from another capture-excluded window (a second glass overlay, protected content) whose pixels never change in the duplicated surface. A compute pass compares the candidate pixels of the duplicated surface with the mirror bit for bit: equal → skip; different → copy and render (for ignored rects that is a real change underneath the overlay — typing in a window below, an IME candidate list appearing/disappearing, an animation). This fixes the glass freezing inside the panel, keeps a vanished IME candidate from staying baked in, and stops two overlapping overlays from waking each other every frame. Cost: one dispatch for the candidate rects plus a 4-byte read-back per group (ordinary rects, ignored rects), only on frames that have candidate rects; automatically off with `--no-exclude` (where the overlay's own pixels are captured). WGC has no echo filter and needs none. IME candidate windows are separate top-most windows: whether they appear above or below the overlay is decided by the compositor, and this filter only guarantees the glass no longer keeps stale copies of them. After a capture recovery the first frame is the whole screen, so with `--no-exclude` it already contains the overlay; keep the default exclusion for production.
- Frame pacing (`--pacing on-demand|adaptive|refresh`, `--pacing-idle MS`): `on-demand` (default) renders only when the desktop behind the glass changed, the panel moved or a frame was requested. `refresh` keeps one frame per display refresh: each `pump` waits for the vertical blank of the display the window is on (`Overlay::wait_for_vblank`; the swap chain's frame-latency waitable object is the fallback when no output matches or in headless style setups) and presents with vsync, even when the desktop is still. `adaptive` does that only while the panel is moved (`move_panel_to`) or `keep_paced` is active, then returns to `on-demand` after `--pacing-idle` ms without activity. `--stats` reports the vblank/frame-slot wait separately (`wait_ms`), so blur/glass GPU timestamps no longer include the vsync wait in paced mode.
- Capture-loss recovery: if the duplication is lost (display mode change, lock screen, desktop switch) the demo drops it and retries every 250 ms. Each `pump` attempts to reopen at most once and returns `StepKind::Idle` while waiting. On recovery it recreates the renderer when the output size changed, recenters the panel (or returns to the position last set with `move_panel_to`) and continues. `--simulate-lost-after SECONDS` forces the path once for testing.
- Multi-window stacking / overlapping overlays: every overlay excludes itself from capture (`WDA_EXCLUDEFROMCAPTURE`), so no overlay captures itself or another glass overlay; each glass refracts the real desktop underneath the whole stack. Where two overlap, the upper window's glass occludes the lower one (you see the upper glass, not the lower glass through it). Changes on screen behind either panel are still picked up by both. Moving one panel does not repaint the other: its dirty rects are verified pixel-identical and dropped. Glass from other apps is different: only windows marked capture-excluded are omitted from the desktop duplication; a normal glass window of another app is part of the captured desktop.
- WGC fallback (`--wgc`): Windows Graphics Capture delivers full frames only when the captured content changes (a `Direct3D11CaptureFramePool` on a worker, copied into the mirror). It has **no dirty-rect / echo filtering**, so for monitor capture it relies on `WDA_EXCLUDEFROMCAPTURE` (the default `exclude_from_capture=true`): with `--wgc --no-exclude` the overlay captures itself and turns into a black feedback panel. Capture loss (display mode change, lock, window closed) arrives as `DXGI_ERROR_ACCESS_LOST` and uses the same recovery path as DXGI. WGC frames carry a `SystemRelativeTime`, mapped to QPC so `--stats` reports capture→present latency for WGC as well.
- WGC window capture (`--wgc-window TITLE`): captures the first visible top-level window whose title contains `TITLE` (own process excluded), so the glass refracts only that window's pixels (`WgcCapture::new_for_window(device, ctx, hwnd)`). `output_rect()` is the window's screen rectangle; the mirror holds the window content including its frame. When the window closes, the item closes, `acquire` reports `DXGI_ERROR_ACCESS_LOST` and the demo retries finding the window until its run time ends. Resizing the captured window recreates the frame pool and mirror at the new content size. Window capture is always 8-bit sRGB (no HDR).
- DPI-aware layout (`--scale F`): the demo sizes the panel in logical pixels (860×480 DIP) and scales it, together with the material lengths (`Material::scaled`), by the DPI of the output hosting the target (`--scale 1` restores the old fixed physical size). At 200 % the panel is 1720×960 physical px; blur ROI and GPU cost scale with it.
- HDR (`is_hdr()`): on HDR outputs DXGI requests FP16 scRGB with a BGRA8 fallback. The selected capture format determines the input encoding. WGC monitor capture uses FP16 on HDR outputs, and WGC window capture stays 8-bit. The renderer uses `BackdropEncoding::Linear` (blur downsample skips the sRGB decode). HDR **output** (`--hdr-output auto|off|force`, default `auto` = on when the captured output is HDR): the composition swap chain becomes `R16G16B16A16_FLOAT` with `DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709` (linear scRGB, premultiplied alpha), the blur chain is FP16 linear and the glass shader writes linear light unscaled, so highlights above 1.0 (up to the FP16 range) reach the compositor instead of clipping at SDR white. `off` keeps the 8-bit sRGB swap chain (clips); `force` uses FP16 scRGB even on an SDR output (DWM converts; used to test the path on this machine). Not verified on a real HDR display.

## Using it as a library

```rust
// Desktop overlay in one line: DXGI output 0, regular material, 860x480 DIP panel
// centred on the output, scaled by its DPI, excluded from capture, HDR output auto.
liquidglass_overlay::GlassOverlay::new(liquidglass_overlay::Source::dxgi())?.run()?;

// Any backdrop source: DXGI output N, WGC monitor, WGC first window matching a title,
// or a specific window handle.
let mut glass = liquidglass_overlay::GlassOverlay::new(liquidglass_overlay::Source::wgc_window("Notepad"))?;

// Full control: material, panel, scale, exclusion, click-through, HDR policy.
use liquidglass_overlay::{Config, GlassOverlay, HdrOutput, Pacing, Source};
let mut glass = GlassOverlay::with_config(Config {
    source: Source::wgc_monitor(),
    material: liquidglass_core::Material::regular(),
    scale: Some(2.0),
    click_through: true,
    hdr_output: HdrOutput::Auto,
    pacing: Pacing::Adaptive,                    // refresh-locked while moving, idle 500 ms after
    pacing_idle: Duration::from_millis(500),
    ..Config::default()
})?;
glass.enable_stats(true);                        // opt-in timing samples (incl. frame-slot wait)
glass.request_screenshot();                      // request a redraw and read premultiplied RGBA8
while !quit { let step = glass.pump(16)?; /* step.kind, step.changed, timings */ }
println!("{}", glass.stats_report());
glass.move_panel_to(100, 80);                    // window top-left in desktop pixels; no-op if unchanged
glass.keep_paced(Duration::from_millis(300));    // host-driven animation: hold 1 frame/refresh for 300 ms
glass.set_paced(true);                           // or: refresh-locked until set_paced(false)
// or: glass.run_for(Duration::from_secs(8))?;  /  glass.run()?; (blocks until WM_QUIT)
// diagnostics: glass.mirror_rgba8(), glass.info(), glass.is_hdr_output(), glass.hwnd() ...
```

```rust
// Lower-level pieces (what GlassOverlay is built from).
let device = liquidglass_d3d11::Device::new()?;
let mut capture = liquidglass_backdrop::DesktopCapture::new(&device.device, &device.context, 0)?;
let (w, h) = capture.size();
let renderer = liquidglass_d3d11::GlassRenderer::new(&device.device, w, h)?;
let mut overlay = liquidglass_d3d11::Overlay::new(&device.device, x, y, win_w, win_h, true)?;
// per frame:
//   capture.acquire(16, &ignore)? -> Frame::Changed, last_copied() touches ROI
//   renderer.update_blur_roi(&ctx, capture.srv(), material.blur, roi)
//   renderer.draw_glass(&ctx, overlay.rtv()?, win_w, win_h, &GlassParams::new(&material, origin, shape, [w, h]))
//   overlay.present()

// HDR desktop: linear backdrop encoding, and FP16 scRGB composition output.
let renderer = liquidglass_d3d11::GlassRenderer::new_with_encodings(
    &device.device, w, h,
    liquidglass_d3d11::BackdropEncoding::Linear,
    liquidglass_d3d11::OutputEncoding::Scrgb,
)?;
let overlay = liquidglass_d3d11::Overlay::new_with(
    &device.device, x, y, win_w, win_h,
    &liquidglass_d3d11::OverlayConfig { exclude_from_capture: true, hdr: true, click_through: false, hit_region: None },
)?;

// Window-scoped WGC capture: glass over one window's own pixels.
let mut capture = liquidglass_backdrop::wgc::WgcCapture::new_for_window(&device.device, &device.context, hwnd)?;
// (same acquire / srv / mirror / last_present_time interface as DesktopCapture)

// Outputs with rect, DPI and HDR info; pick one by geometry and scale the panel.
let outputs = liquidglass_backdrop::list_outputs(&device.device)?;
let dpi = outputs[0].dpi;                       // 96 = 100 %
let material = liquidglass_core::Material::regular().scaled(dpi as f32 / 96.0);
```

```rust
// In-app control: glass over your own scene texture (no capture, no extra latency).
// Scene and output are 8-bit sRGB; use `GlassControl::with_encodings(device, w, h,
// BackdropEncoding::Linear, OutputEncoding::Scrgb)` for an FP16 linear scRGB scene.
let control = liquidglass_d3d11::GlassControl::new(&device.device, scene_w, scene_h)?;
let rect = liquidglass_core::RoundedRect::from_rect(190.0, 130.0, 420.0, 280.0, 40.0);
// per frame, after rendering the scene into `scene` (RENDER_TARGET | SHADER_RESOURCE):
control.blit_scene(&ctx, &scene_srv, backbuffer_rtv, (scene_w, scene_h));
control.draw(&ctx, &scene_srv, backbuffer_rtv, (scene_w, scene_h), rect, &material);
// Many controls in one frame share blur passes: overlapping/touching padded ROIs
// are merged, so two nearby panels cost fewer than two separate blur chains.
let items = [
    liquidglass_d3d11::GlassItem::new(panel_rect, &panel),
    liquidglass_d3d11::GlassItem::new(pill_rect, &pill),
];
control.draw_batch(&ctx, &scene_srv, backbuffer_rtv, (scene_w, scene_h), panel.blur, &items);
```

## Development

```
cargo test --workspace
# Interactive Windows desktop only. Runs DXGI recovery and WGC resize checks serially.
cargo test -p liquidglass-overlay --lib -- --ignored --test-threads=1
cargo run -p liquidglass-core --example reference             # CPU reference: out/reference.png
cargo run -p liquidglass-core --example static_image_lens     # rounded rect + circle: out/static-image-lens.png
cargo run -p liquidglass-core --example static_image_lens -- --bg photo.png
cargo run -p liquidglass-overlay --bin liquidglass-overlay           # live desktop glass (excluded from capture)
cargo run -p liquidglass-overlay --example one_liner -- dxgi   # one-line library entry (also: wgc | window:TITLE)
cargo run -p liquidglass-overlay --bin inapp-demo              # in-app glass over an offscreen scene, Esc to quit
cargo run -p liquidglass-overlay --bin playground              # live parameter tuning, Esc to quit
```

Demo flags: `--seconds N` `--output INDEX` `--list-outputs` (print outputs with rect/DPI/HDR and exit) `--scale F` (DPI scale override; default = output DPI / 96) `--wgc` (WGC monitor capture) `--wgc-window TITLE` (WGC capture of the first visible window whose title contains TITLE) `--hdr-output auto|off|force` (HDR composition policy) `--no-exclude` `--click-through` (let clicks pass to windows below) `--shot PATH` `--dump-mirror PATH` `--trace N` `--no-render` `--simulate-lost-after SECONDS` (exercise capture recovery) `--stats` (per-frame CPU time, GPU blur/glass pass times, capture→present latency and present cadence P50/P95/P99 on exit). `inapp-demo` takes `--seconds N` `--shot PATH` `--clear` `--stats`.
Goldens: `UPDATE_GOLDEN=1 cargo test -p liquidglass-core --test image_regression` (`$env:UPDATE_GOLDEN='1'` in PowerShell).

Requires Rust **1.85** or newer (`windows` 0.101 uses the 2024 edition and declares
1.85 as its MSRV), the MSVC target and Visual Studio C++ Build Tools. All public
items are documented (`missing_docs` is a warning and CI treats warnings as
errors): `cargo doc --workspace --no-deps`. The `png` dependency is an optional
`cli` feature (on by default) of `liquidglass-overlay`, used only by its demo
binaries; library users can set `default-features = false`.

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Third-party dependencies are all
permissively licensed (MIT / Apache-2.0 / Zlib / 0BSD / Unicode-3.0); no GPL code
is used. See [docs/dependency-audit.md](docs/dependency-audit.md).