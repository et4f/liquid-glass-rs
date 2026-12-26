# Rendering backends

## Current backend: D3D11 + DirectComposition (Windows)

`crates/liquidglass-d3d11` is the only backend. It targets Windows 10+ with D3D11
feature level 11.0/11.1 hardware, flip-model composition swap chains and
DirectComposition. wgpu is deliberately deferred (see
`decisions/0001-d3d11-first-wgpu-later.md`).

### Device and resources

- One `ID3D11Device` (created with `D3D11_CREATE_DEVICE_BGRA_SUPPORT`) shared by
  the capture, the blur chain, the glass pass and the swap chain, so no resource
  crosses devices and nothing is shared across adapters.
- Blur chain: three `B8G8R8A8_UNORM` textures at half the backdrop resolution
  (`down`, `h`, `v`), each with a render-target view and a shader-resource view.
- Two dynamic constant buffers: `BlurParams` (48 B) and `GlassParams` (112 B).
- One linear clamp sampler.
- Shaders compiled at runtime from `shader.rs` via `D3DCompile` (`vs_5_0`,
  `ps_5_0`); a single full-screen triangle is drawn with `Draw(3, 0)` and no
  vertex or index buffers.

### Passes per redraw

1. **Downsample** (full backdrop → `down`, half resolution): one bilinear tap per
   half-res pixel, no offsets, and `sRGB → linear` decode (flag in `WeightsB.y`;
   skipped for a linear HDR backdrop).
2. **Horizontal Gaussian** (`down` → `h`, 9 taps).
3. **Vertical Gaussian** (`h` → `v`, 9 taps).
   `sigma_half = max(0.2 * blur_px, 0.35)`, weights normalised on the CPU.
   `down`, `h`, `v` are `B8G8R8A8_UNORM` for SDR output and `R16G16B16A16_FLOAT`
   for HDR output (`OutputEncoding::Scrgb`), where they hold linear light
   unclipped.
4. **GlassPS** into the swap chain back buffer: analytic rounded-rect SDF, bevel
   normals, Snell refraction with per-channel IOR, Schlick Fresnel rim, edge
   hairline, drop shadow, then either `linear → sRGB` encode (`OutputEncoding::Srgb`)
   or linear scRGB output with negatives clamped (`OutputEncoding::Scrgb`,
   `P6.w = 1.0` set by the renderer), premultiplied alpha output. `P7.w = 1.0`
   switches to the opaque fallback fill `P7.rgb` (linear), skipping the backdrop
   sample (reduced transparency / high contrast; shadow stays controlled by the
   material, opaque alpha).

Passes 1–3 run only over the **ROI** covering the overlay window padded by
`backdrop_margin(material)` (refraction reach + blur kernel + slack), so GPU
cost tracks the glass size instead of the screen resolution: on a 2560×1600
output with an 860×480 panel the blur covers about 1076×696 px at half
resolution.

Timing: `liquidglass_d3d11::GpuTimer` (module `timer`) brackets frames with a
`D3D11_QUERY_TIMESTAMP_DISJOINT` query and up to 4 `D3D11_QUERY_TIMESTAMP`
marks in a ring of 8 slots; `collect` reads finished frames with
`D3D11_ASYNC_GETDATA_DONOTFLUSH` and returns the milliseconds between marks, so
it can measure blur vs glass passes without stalling the pipeline. The demos
use it behind `--stats` (numbers in `performance.md`).

### Composition

- `Overlay` creates a `WS_POPUP | WS_VISIBLE` window with
  `WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
- Swap chain: `CreateSwapChainForComposition`, `DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL`,
  `DXGI_ALPHA_MODE_PREMULTIPLIED`, 2 buffers, created with
  `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` so
  `SetMaximumFrameLatency(1)` applies (without the flag the call fails with
  `DXGI_ERROR_INVALID_CALL`) and `GetFrameLatencyWaitableObject` returns a
  waitable handle (stored by `Overlay`, closed in `Drop`).
  Format is `B8G8R8A8_UNORM` (sRGB output) or, with `OverlayConfig { hdr: true }`,
  `R16G16B16A16_FLOAT` plus `SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)`
  (linear scRGB HDR output; see the HDR output section below).
- `IDCompositionDevice::CreateTargetForHwnd(hwnd, topmost=true)`, one visual
  bound to the swap chain as content; `Present(1, 0)` syncs to the compositor.
- Refresh-locked pacing (`Pacing::RefreshLocked` / `Adaptive`, see ADR 0005):
  `Overlay::wait_for_vblank()` waits for the vertical blank of the output whose
  rectangle contains the window's centre (re-resolved automatically when the
  window moves to another output; `IDXGIOutput::WaitForVBlank`) *before* any GPU
  work; if no output matches it falls back to
  `Overlay::wait_for_frame(timeout_ms)`, the frame-latency waitable object
  (signalled when the swap chain has a free frame slot, about once per refresh
  on a single-display setup). The frame is then drawn and presented with
  `Present(1, 0)`. The wait is reported as `Step::wait_ms` / `Stats::wait_ms`;
  GPU timestamps and `draw_ms` start after it, so they measure the passes
  instead of the vsync wait. `Overlay::is_frame_paced()` reports whether the
  waitable handle exists; `Overlay::composition_rate()` reports the DWM
  compositor frame rate. On-demand frames skip the wait and keep the previous
  `Present(1, 0)` behaviour. The vblank wait is preferred because the frame-
  latency waitable wakes on the compositor clock, which in mixed-refresh
  multi-monitor setups is not the hosted display's refresh rate.
- Flip-model buffers rotate on every `Present`, so `Overlay::rtv()` re-queries
  `GetBuffer(0)` each frame and caches one RTV per physical buffer (two in
  total). Drawing through a stale RTV would present an outdated or blank frame.
- Hit-testing uses two windows. The *visual* window (`Overlay::hwnd()`) is
  `WS_EX_LAYERED | WS_EX_TRANSPARENT` (plus `WS_EX_NOREDIRECTIONBITMAP |
  WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`) with
  `SetLayeredWindowAttributes(0, 255, LWA_ALPHA)`: DWM still composes its
  DirectComposition swap chain, but the window never receives mouse input, so
  clicks pass to the windows below across processes (plain `WS_EX_TRANSPARENT`
  without `WS_EX_LAYERED` did not, and `WM_NCHITTEST -> HTTRANSPARENT` only works
  within the same thread). Directly above it sits the invisible *input* window
  (`Overlay::input_hwnd()`), identical class/title-except-`.input`, with no
  content; its input region is `OverlayConfig::hit_region` (`HitRegion`, a
  rounded rectangle in window-local pixels) applied with
  `SetWindowRgn(CreateRoundRectRgn(..))`, or the whole window when `None`. Only
  the rounded panel takes mouse input; the shadow margin and the corner squares
  outside the arc click through. `Overlay::set_hit_region` / `set_click_through`
  update it at runtime (`click_through = true` hides the input window, so the
  whole panel passes clicks). `Overlay::move_to(x, y)` moves both windows
  together with `BeginDeferWindowPos` / `DeferWindowPos` (no one-frame
  misalignment) and never resizes. Verified against a target window with real
  `SendInput` clicks (panel centre intercepted, margin passes through) and
  pixel-identical swap-chain output. `liquidglass-d3d11::overlay::
  pump_messages_tracked` reports `WM_SETTINGCHANGE` / `WM_THEMECHANGED` for
  hosts that follow system preferences.
- `WDA_EXCLUDEFROMCAPTURE` hides the window from every capture path (DXGI
  duplication, screenshots, recording). It is optional (`--no-exclude` in the
  demo) and it is what keeps the overlay out of its own backdrop.
- Dropping an `Overlay` destroys its window (`Drop` -> `DestroyWindow`).

### Backdrop sources

| Level | Source | Status |
|---|---|---|
| 1 | Application's own scene texture (in-app control, same frame) | implemented (`GlassControl::draw`, batch `draw_batch`) |
| 2 | DXGI Desktop Duplication (full screen, dirty rects) | implemented (`liquidglass-backdrop`) |
| 3 | Windows Graphics Capture (monitor- or window-scoped fallback) | implemented (`liquidglass-backdrop::wgc::WgcCapture`: `new` for a monitor, `new_for_window` for an `HWND`; `--wgc` / `--wgc-window`); no echo filter |
| 4 | DWM composition brush, Acrylic/Mica, Magnification/Thumbnail | fallback ideas, not implemented |
| 5 | Procedural / static texture | used by the playground and tests |

### "Zero copy" vocabulary

The brief asks to be precise about copies. In this engine:

- **No CPU pixel readback** of the desktop in the frame path: the only
  readbacks are the diagnostic `--shot` / `--dump-mirror` helpers. The one
  exception is echo verification (below): a 4-byte "did anything differ" flag
  read back on frames that would otherwise have been dismissed as an echo.
- **GPU-internal copy**: Desktop Duplication hands over a GPU texture; we copy
  only the dirty rectangles into our own mirror texture with
  `CopySubresourceRegion` on the same device and context. This is cheap but it
  is a copy — it is not literally zero-copy.
- **No cross-device or cross-API sharing** is involved yet. If wgpu is added,
  the D3D11↔wgpu share path must be measured before claiming any cost.

### Capture loop (`liquidglass-overlay` library -> `liquidglass-backdrop` + `liquidglass-d3d11`)

The orchestration lives in the `liquidglass_overlay` library (`crates/liquidglass-overlay/src/lib.rs`,
`GlassOverlay`); the `liquidglass-overlay` binary is a thin CLI demo on top of it.
`GlassOverlay::new(Source::dxgi())?.run()` is the one-line entry; `Source` also
selects WGC monitor, WGC window by title, or WGC by `HWND`. `pump(timeout_ms)` is
one step of the loop below and returns a `Step` (kind, changed flag, timings);
`run` / `run_for` loop around it.

1. `AcquireNextFrame(timeout)` on the duplication object. `timeout` is
   `timeout_ms` in on-demand pacing, and 0 in refresh-locked pacing (the frame
   rhythm comes from the display vblank wait instead; the capture is still
   polled every refresh). `acquire_timeout` stays `timeout_ms` while no
   backdrop is ready yet (initial seed after creation or recovery), so the first
   frame is waited for even in paced mode.
2. `LastPresentTime == 0` → pointer-only frame, release and skip.
3. Read dirty rects (`GetFrameDirtyRects`) and move rects (`GetFrameMoveRects`).
4. Process move destinations, then dirty rects: clamp to the output, split into
   rects fully inside the ignore set (overlay window box + hardware cursor box)
   and ordinary rects.
5. Content verification (`exclude_from_capture` is on) compares each group of
   rects of the duplicated surface with the mirror bit for bit in one compute
   pass (one 4-byte read-back per group):
   - ordinary rects: identical → dropped (a capture-excluded window such as a
     second glass overlay was repainted; no captured pixel changed). Differing →
     copied with `CopySubresourceRegion` and reported as `Frame::Changed`.
   - held-back rects: identical → `Frame::Echo` (own presentation echoed back) →
     skip. Any differing pixel → real change underneath the overlay: copy those
     rects and report `Frame::Changed`.
   With verification off (`--no-exclude`), ordinary rects are copied and
   held-back rects are simply skipped as before.
   The caller tests whether any copied rect intersects the glass ROI and only
   then marks the blur dirty and redraws. The blur itself runs at the start of
   the render phase, so blur and glass are submitted together; a paced frame
   over a still backdrop reuses the cached blur chain and only runs the glass
   pass.
6. `DXGI_ERROR_ACCESS_LOST` is reported by `is_access_lost`. `GlassOverlay`
   drops the old capture, retries opening the source every 250 ms (pumping window
   messages) until the run deadline (`run_for`) or the window quits, recreates the
   renderer if the output size or the backdrop/output encoding changed, re-creates
   the overlay swap chain if the HDR state changed, otherwise only moves the
   window (`Overlay::move_to`), and recomputes the layout; the first frame from
   the new capture re-blurs and redraws. `GlassOverlay::simulate_capture_loss()`
   (`--simulate-lost-after SECONDS`) forces this path once for testing.

The hardware cursor is tracked through `PointerPosition` and
`GetFramePointerShape`; its bounding box is `Position - HotSpot` plus the shape
size. The cursor is not part of the duplicated image, so changes confined to
its box never need a copy.

### WGC fallback (`liquidglass-backdrop::wgc::WgcCapture`)

- `WgcCapture::new(device, context, output_index)` (monitor): `IDXGIOutput` →
  `DesktopCoordinates` centre → `MonitorFromPoint` → `IGraphicsCaptureItemInterop::CreateForMonitor`
  → `Direct3D11CaptureFramePool::CreateFreeThreaded(format, 2, size)` →
  `CreateCaptureSession` + `StartCapture`. `format` is `R16G16B16A16Float`
  (mirror `R16G16B16A16_FLOAT`, `is_hdr() == true`) when the output's
  `IDXGIOutput6::GetDesc1().ColorSpace` is HDR (scRGB G10 or PQ G2084), otherwise
  `B8G8R8A8UIntNormalized` (mirror `B8G8R8A8_UNORM`). Cursor capture and the
  capture border are turned off.
- `WgcCapture::new_for_window(device, context, hwnd)` (window): same start-up
  with `CreateForWindow(hwnd)`; `output_rect()` is `GetWindowRect(hwnd)` resized
  to `item.Size()`; always 8-bit sRGB. The mirror holds that window's pixels
  (including its title bar/frame), independent of what is on top of it — so the
  glass can refract one specific window even when other windows overlap it.
  Closing the window closes the item → `DXGI_ERROR_ACCESS_LOST`.
- A `FrameArrived` handler on a worker pushes the frame into an `mpsc` channel;
  `acquire(timeout, _ignore)` waits on the channel (timeout → `Frame::Idle`),
  copies the newest frame into the mirror (`CopyResource`, or
  `CopySubresourceRegion` if the size changed), closes the frame and returns
  `Frame::Changed`. Frames arrive only when the captured content changes.
- `item.Closed` or a closed channel is mapped to `DXGI_ERROR_ACCESS_LOST`, so the
  demo's recovery path is identical for every mode.
- No dirty rects and **no echo filtering**: WGC always returns whole frames and
  the glass overlay is part of the screen unless it is excluded. For monitor
  capture with the default `WDA_EXCLUDEFROMCAPTURE` that is fine; with
  `--no-exclude` the overlay captures itself and renders a black panel
  (expected). Window capture needs no exclusion: the overlay is not part of the
  captured window. `last_copied()` / `last_dirty()` report the whole capture, so
  every delivered frame counts as relevant. `pointer_rect()` is `None` (cursor
  capture is disabled).
- Latency: each frame's `SystemRelativeTime` (100 ns on the interrupt clock) is
  mapped into QPC ticks in `acquire` by sampling `QueryInterruptTime` and
  `QueryPerformanceCounter` together and subtracting the frame age;
  `last_present_time()` returns that QPC value, so `--stats` reports
  capture→present latency for WGC exactly like DXGI's `LastPresentTime`.
- Cost per delivered frame: one GPU copy of the full capture into the mirror, no
  CPU readback. Negligible against a 60 fps stream, more than DXGI's dirty-rect
  copies when the screen is mostly static.

### Multi-monitor, DPI, HDR

- The demo is per-monitor DPI aware v2 and works in physical pixels.
- Two overlays on the same output: each excludes itself from capture, so each
  mirror holds the real desktop beneath the whole stack; in the overlap the upper
  glass window occludes the lower one, and the upper glass does not refract the
  lower glass. Presenting one overlay dirties its window rect in the other's
  duplication stream; content verification (step 5) compares those pixels and
  drops them, so a static overlay is not woken by a moving sibling, and a moving
  overlay does not redraw the static one. One or both moving at a 16 ms tick keep
  ~60 fps each (measurements in `docs/performance.md`).
- `liquidglass_backdrop::list_outputs(&device.device)` enumerates the adapter's
  outputs (`EnumOutputs` order) with index, GDI name, desktop rect, primary flag,
  effective DPI (`GetDpiForMonitor(MDT_EFFECTIVE_DPI)`), `BitsPerColor`, HDR flag
  and raw `DXGI_COLOR_SPACE_TYPE` from `IDXGIOutput6::GetDesc1()`. The demo's
  `--list-outputs` prints this table and exits; `--output INDEX` selects the
  output for DXGI and WGC monitor capture.
- DPI-aware sizing: the demo takes `scale = output_dpi / 96` of the output that
  hosts the captured target (override with `--scale F`), lays out the panel in
  logical pixels (860×480 DIP → physical `860·scale` × `480·scale`) and scales
  the pixel-valued material lengths with `Material::scaled(scale)` (bevel,
  thickness, blur, shadow blur/offset; dimensionless fields unchanged). On this
  200 % machine the panel is 1720×960 physical px; `--scale 1` gives the old
  fixed physical size. The overlay window itself is positioned with physical
  desktop coordinates (`SetWindowPos`), so negative virtual-desktop coordinates of
  secondary outputs left/above the primary work in the same conversion.
- Multi-monitor test (2026-12-24, two outputs, mixed DPI, both SDR): output 0 is
  2560×1600 at (0, 0), 200 % (panel 1720×960, window 1928×1168 at (316, 216));
  output 1 is 2560×1440 at (2560, −706), 125 % (panel 1075×600, window 1207×732
  at (3236, −352) — negative Y). For both outputs the window centre equals the
  host output rect centre (output 1: (3839.5, 14) vs (3840, 14)), the shadow
  margin scales with the DPI (104 px per side at 2.0, 66 px at 1.25), and
  `--scale 1` on the 125 % output gives the logical 860×480 panel in a 966×586
  window at (3357, −279). DXGI and WGC monitor capture were run on each output
  (WGC screenshots match the DXGI ones), a capture loss simulated on output 1
  recovered back to output 1 at (2560, −706), `--hdr-output force` (FP16 scRGB
  swap chain) rendered and presented on output 1, and two overlay processes
  (`--output 0` and `--output 1`) ran at the same time for 6 s with both exiting
  cleanly. One process = one `GlassOverlay` = one output; multi-output means one
  instance per output.
- HDR backdrops: an HDR output (color space scRGB G10 or HDR10 PQ) is captured
  as `R16G16B16A16_FLOAT` scRGB-linear: `DesktopCapture` picks the mirror format
  from the output color space and re-creates the mirror if the first frame's
  actual format differs (`rebuild_mirror`); `WgcCapture` uses the
  `R16G16B16A16Float` pixel format. `is_hdr()` reports it. The renderer is told
  how to read the backdrop with `BackdropEncoding::Linear` (no sRGB decode in the
  blur downsample; `BackdropEncoding::Srgb` is the default). Verified without an
  HDR display by `crates/liquidglass-d3d11/tests/hdr_backdrop.rs`, which renders the
  same linear colour from an `R16G16B16A16_FLOAT` linear backdrop and from its
  8-bit sRGB encoding and requires the resulting glass pixels to match within
  6/255. In-app scenes are sRGB by default; `GlassControl::with_encodings` sets
  the scene and output encodings (`BackdropEncoding::Linear` /
  `OutputEncoding::Scrgb` for an FP16 linear scRGB scene and target).
- HDR output: with `HdrOutput::Auto` (the default) and an HDR backdrop — or
  `HdrOutput::Force` regardless of the backdrop — the composition swap chain is
  created as `R16G16B16A16_FLOAT` with `DXGI_ALPHA_MODE_PREMULTIPLIED`
  (`OverlayConfig { hdr: true, .. }`) and `IDXGISwapChain3::SetColorSpace1(
  DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)` is called on it: linear scRGB where
  1.0 is SDR white and values above 1.0 are highlights. The renderer is built with
  `OutputEncoding::Scrgb` (`GlassRenderer::new_with_encodings`): the half-res blur
  chain textures become `R16G16B16A16_FLOAT` linear (so the blur passes do not
  clip or gamma-encode), and `GlassPS` writes linear light unscaled
  (`P6.w = 1.0` in `GlassParams`, set by the renderer; negatives from saturation
  overshoot are clamped to 0). The captured scRGB mirror values (desktop
  duplication scRGB uses the same SDR-white = 1.0 reference) pass through blur
  and refraction to the compositor unclipped. `HdrOutput::Off` keeps the 8-bit
  sRGB swap chain (clips at 1.0). On recovery the policy is re-evaluated; if the
  HDR state changed the overlay swap chain is rebuilt. Verified without an HDR
  display by `crates/liquidglass-d3d11/tests/hdr_output.rs`: highlights (red 4.0,
  green 2.0 scRGB) survive both the blur chain and the FP16 swap chain back
  buffer (red > 2.0, alpha 1.0); the SDR path is unchanged; `--hdr-output force`
  on the SDR dev machine renders and presents, and its screenshot (converted
  linear→sRGB in the library) looks identical to the SDR path. What is **not**
  done/verified: an HDR display was not available, so the final brightness of
  highlights (HDR10 output metadata / SDR white level scaling by DWM) is
  unverified; in-app scenes remain SDR.

## Diagnostics

| flag | effect |
|---|---|
| `--seconds N` | run time |
| `--output INDEX` | which DXGI output to duplicate (or which monitor WGC captures) |
| `--list-outputs` | print every output (rect, primary, DPI, bits per color, HDR, color space) and exit |
| `--scale F` | panel/material scale factor (physical px per 96-dpi DIP); default = host output DPI / 96 |
| `--wgc` | use the Windows Graphics Capture monitor source instead of Desktop Duplication (requires exclusion; no echo filter) |
| `--wgc-window TITLE` | use Windows Graphics Capture on the first visible top-level window whose title contains TITLE (own process excluded); implies WGC |
| `--hdr-output auto\|off\|force` | HDR composition policy: `auto` (default) FP16 scRGB swap chain when the captured output is HDR, `off` always 8-bit sRGB, `force` always FP16 scRGB (for testing on SDR displays) |
| `--pacing on-demand\|adaptive\|refresh` | frame pacing (default `on-demand`): `refresh` = one vsync-aligned frame per display refresh by waiting for the hosted output's vblank (frame-latency waitable as fallback), `adaptive` = that while the panel moves, falling back to `on-demand` after `--pacing-idle` |
| `--pacing-idle MS` | idle window of `--pacing adaptive` in milliseconds (default 500) |
| `--stats` | print per-frame timing percentiles on exit: vblank / frame-slot wait (paced frames), CPU render start→draw end, Present call, capture→present latency (DXGI LastPresentTime or WGC SystemRelativeTime mapped to QPC), present cadence (interval between rendered frames), and GPU blur/glass pass times (D3D11 timestamp queries via `GpuTimer`) |
| `--no-exclude` | do not set `WDA_EXCLUDEFROMCAPTURE` (window visible in screenshots) |
| `--click-through` | hide the input window so clicks pass through the whole panel to windows below |
| `--ignore-system-prefs` | always draw live glass instead of following Windows preferences (transparency off / high contrast -> opaque solid fill, animations off -> no adaptive pacing after moves) |
| `--shot PATH` | read the swap chain back buffer to PNG once (alpha over checkerboard); FP16 HDR back buffers are read as scRGB and converted to SDR sRGB for the PNG |
| `--dump-mirror PATH` | read the desktop mirror to PNG once |
| `--trace N` | print dirty/move rect counts of the first N changed frames |
| `--no-render` | capture loop only, for measuring capture overhead |
| `--simulate-lost-after SECONDS` | drop the duplication once to exercise recovery |

`inapp-demo` (same crate) exercises the in-app path: it renders an animated
procedural scene into an offscreen texture, blits it to the window, and draws a
420x280 panel and a 240x92 pill with `GlassControl`. Flags: `--seconds N`,
`--shot PATH`, `--clear` (lighter material), `--stats` (GPU pass times: scene
blit, merged-ROI blur, glass for both items).

## In-app control path (`liquidglass-d3d11::app::GlassControl`)

- `GlassControl::new(device, scene_w, scene_h)` builds a `GlassRenderer` and a
  premultiplied-alpha blend state (`ONE, INV_SRC_ALPHA`). Both scene and output
  are 8-bit sRGB. `GlassControl::with_encodings(device, w, h, scene, output)`
  chooses `BackdropEncoding` (`Srgb` / `Linear`) and `OutputEncoding`
  (`Srgb` / `Scrgb`) when the app renders into an FP16 linear scRGB target.
- Per frame: render the scene into an offscreen `RENDER_TARGET | SHADER_RESOURCE`
  texture, `blit_scene(context, &scene_srv, &target_rtv, (w, h))`, then
  `draw(context, &scene_srv, &target_rtv, (w, h), rect, &material)` (or
  `blur_scene` once + `draw_glass` whenever the glass moves over a static scene).
- `blur_scene` unbinds render targets before sampling the scene, so the scene may
  be the texture the caller just drew into; it blurs only the padded ROI around
  `rect` at half resolution.
- `rect` is a `RoundedRect` in scene pixels (`RoundedRect::from_rect(x, y, w, h, r)`).
- Target and scene texture must have the same size; the shader passes the scene
  origin `(0, 0)` and the scene size as uniforms. No capture, no desktop, no extra
  frame of latency.
- Batch API for many controls in one frame: `GlassItem::new(rect, &material)`
  pairs a shape with its material; `blur_items(context, scene_srv, blur_px, &items)`
  computes the padded ROI of every item, merges ROIs that overlap or touch
  (transitively) and runs one blur pass over each merged ROI; `draw_items(...)`
  draws each item in painter's order under one blend-state binding;
  `draw_batch(...)` = `blur_items` + `draw_items`. Example: two controls at
  190,130 420×280 and 600,370 240×92 merge into one padded ROI, so the blur chain
  runs 3 passes instead of 6 (verified in `inapp-demo`).
- `merge_rois` is covered by 3 unit tests (disjoint, overlapping/touching,
  transitive).

## Future backends

- **wgpu**: generic backend for cross-platform and for apps already on wgpu.
  It needs a full-screen pass with an externally provided texture; on Windows
  it will most likely sit on D3D12, so D3D11↔wgpu texture sharing (keyed mutex
  or shared handle) has to be prototyped and measured first.
- **D3D12**: only if wgpu or a customer needs explicit control. Not planned
  before the public API is stable.