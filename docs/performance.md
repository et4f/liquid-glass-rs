# Performance baseline

Measured 2026-12-23 on the development machine:

- Windows, desktop 2560×1600 physical at 200 % scaling (120 Hz-capable panel, Windows output mode 60 Hz during the
  baseline below; 120 Hz paced runs are in the pacing section), 16 logical cores.
- Build profile: `[profile.dev]` with `opt-level = 1` for workspace crates and
  `opt-level = 3` for dependencies (i.e. **not** a release build — numbers are
  indicative, not final).
- Panel 860×480, overlay window 966×586, output 0.

## CPU reference renderer (`liquidglass-core`, dev profile)

| Case | Time |
|---|---|
| `reference` example, 1200×640 with fused panel + 2 circles | 47.5 ms |
| `static-image-lens`, rounded-rect panel on 480×320 | 19.9 ms |
| `static-image-lens`, circle (r = 96) on 480×320 | 11.0 ms |
| `tests/image_regression` (8 renders, 240×180) | ~0.2 s total |

The CPU renderer is a correctness reference, not a shipping path.

## Desktop overlay (`liquidglass-overlay`, GPU path, dev profile)

Desktop state during measurement: browser animating continuously at ~120 Hz
(the desktop genuinely changes at that rate, see ADR 0002).

| Configuration | CPU time over 4 s wall | Share |
|---|---|---|
| Capture loop only (`--no-render`, ~116 fps) | 0.281 s | ~7 % of one core (~0.5 ms/frame) |
| Full pipeline (~120 fps changed frames) | 0.719 s | ~18 % of one core (~1.1 % of all 16 logical cores) |
| Static desktop (4 s) | not re-measured after echo fix; 9 frames in 4 s | near 0 % while blocked in `AcquireNextFrame` |

Other counters from the same runs:

- Echo filter: 9 echo frames / 9 echo rects skipped in 4 s on a static desktop;
  449 echo rects skipped in 4 s on the busy desktop.
- Echo verification (added later, measured separately): a 400×300 window under
  the overlay repainting every 100 ms gives 34 changed / 34 rendered frames in
  3 s (was 1 / 1) with 32 confirmed echoes; at 16 ms repaint 123 changed /
  121 rendered in 3 s (~40 fps, present cadence P50 25 ms, capture→present P50
  1.8 ms / P95 4.3 ms), so verification does not starve a 40–60 fps stream.
- Texture copies: one `CopySubresourceRegion` per non-ignored dirty/move rect
  (1–4 typical per changed frame), no full-frame copy since the dirty-rect change.
- Blur ROI for an 860×480 panel: ~1076×696 full-res px → 538×348 half-res px per pass
  (3 passes) instead of 1280×800 for the full screen.
- CPU pixel readbacks in the frame path: **0** of desktop pixels (readbacks exist
  only behind `--shot` / `--dump-mirror`). Echo verification adds a single
  4-byte "any pixel differs" read-back on frames that would otherwise have been
  skipped as an echo, i.e. once per overlay present on an otherwise quiet
  desktop; real changes skip it.

## Per-frame timing (`--stats`, dev profile)

`liquidglass-overlay --stats` prints three sets of percentiles over the rendered frames:

- `after-acquire->draw end`: CPU time from the moment `acquire` returns a changed
  frame to the end of `draw_glass` (blur ROI update + glass pass submission).
- `Present call`: wall time spent inside `Overlay::present`.
- `capture->present latency` (DXGI only): desktop frame timestamp
  (`DXGI_OUTDUPL_FRAME_INFO::LastPresentTime`, QPC) to the return of our
  `Present` — includes queueing/acquire wait, blur, draw and present submission.
  WGC frames carry a different clock, so no value is printed for `--wgc`.

Run 1 — DXGI, 6 s, desktop mostly static (a small video card animating), 860×480
panel, 2560×1600 output (n = 5 rendered frames):

| Metric (ms) | P50 | P95 | P99 |
|---|---|---|---|
| after-acquire → draw end | 0.37 | 0.63 | 0.63 |
| Present call | 1.18 | 2.67 | 2.67 |
| capture → present (DXGI) | 2.4 | 7.4 | 7.4 |

Run 2 — WGC (`--wgc`), 6 s, same panel, video playing behind (n = 336 frames,
~56 fps delivered):

| Metric (ms) | P50 | P95 | P99 |
|---|---|---|---|
| after-acquire → draw end | 0.06 | 0.14 | 0.28 |
| Present call | 0.06 | 0.17 | 0.48 |

Interpretation: CPU submission per frame is well under 1 ms; on the DXGI path
the capture→present latency on a mostly idle desktop is a few milliseconds for
P50 with tail up to ~7 ms (the wait until the next changed desktop frame is
delivered). These are **CPU-side** numbers: the runs are dev-profile builds with
small sample counts, so treat them as indicative.

## GPU pass times (`--stats`, D3D11 timestamp queries)

`liquidglass_d3d11::GpuTimer` wraps the GPU work of a frame with a disjoint query and up
to 4 timestamp marks, and reads them back asynchronously
(`D3D11_ASYNC_GETDATA_DONOTFLUSH`) a frame later, so reading never stalls the
pipeline. `liquidglass-overlay --stats` records 3 marks (blur start, after blur, after
glass) → `blur` and `glass` intervals; `inapp-demo --stats` records 4 marks
(after scene blit, after `blur_items`, after `draw_items`) →
`scene blit`, `blur`, `glass (2 items)`.

Dev profile (same runs as above, 860×480 panel in a 966×586 window,
2560×1600 output):

| Run | blur P50/P95 | glass P50/P95 | total P50/P95 |
|---|---|---|---|
| DXGI (n = 18) | 0.13 / 0.17 ms | 0.16 / 0.35 ms | 0.34 / 0.50 ms |
| WGC (n = 343) | 0.09 / 0.14 ms | 0.12 / 0.46 ms | 0.23 / 0.54 ms |

`inapp-demo --stats`, batched two controls (420×280 panel + 240×92 pill, one
merged blur ROI) on a 1000×620 window, dev profile, n = 458:
scene blit 0.14 ms, blur 0.07 ms, glass for both items 0.15 ms (P50).

## Release build and memory (measured 2026-12-23)

`cargo build --release --workspace`, same machine and panel (860×480 in 966×586,
2560×1600 output), 8 s runs (in-app: 6 s, 1000×620 window):

| Metric | DXGI overlay | WGC overlay | in-app (2 controls, batched) |
|---|---|---|---|
| changed / delivered frames | 365 changed, 280 rendered | 464 | 697 |
| after-acquire → draw end P50 / P95 | 0.07 / 0.17 ms | 0.06 / 0.17 ms | — |
| Present call P50 / P95 | 0.06 / 0.23 ms | 0.06 / 0.18 ms | — |
| capture → present latency P50 / P95 / P99 | 0.8 / 1.9 / 8.4 ms | — | — |
| GPU blur P50 / P95 | 0.38 / 1.42 ms | 0.09 / 0.18 ms | 0.07 / 0.08 ms |
| GPU glass P50 / P95 | 0.51 / 14.68 ms | 0.13 / 0.56 ms | 0.15 / 0.16 ms |
| working set / private bytes (sampled mid-run) | 91.6 / 71.9 MB | 96.0 / 69.6 MB | 65.1 / 45.4 MB |
| process CPU time over the run | 0.80 s / 8 s | 0.67 s / 8 s | 0.62 s / 6 s |

Observations:

- GPU cost of the glass itself (blur chain + glass pass) is sub-millisecond at
  P50 on this hardware for an 860×480 panel at 2560×1600; the GPU tail in the
  DXGI run (P95 ~15 ms) coincides with other desktop GPU load (the browser was
  playing video behind the panel during that run) and with timestamp intervals
  including any wait for the next command batch — treat tails as shared-GPU
  noise, not as fixed cost of the passes.
- Working set of the overlay demo is ~90 MB including the D3D11 driver, DXGI
  duplication resources and the 2560×1600 mirror texture (~16 MB); the in-app
  demo without capture is ~65 MB.
- CPU time is ~10 % of one core at ~35–58 rendered frames/s; idle frames cost
  only the blocked `AcquireNextFrame` / channel wait.

### Release re-measure after WGC window capture / latency / DPI / HDR work (2026-12-24)

`cargo build --workspace --release` (0 warnings), 4 s runs; default DPI-aware
scale 2.0 (1720×960 panel in 1928×1168 window) unless noted; working set is the
peak sampled every 100 ms from outside (not private bytes):

| Metric | DXGI, `--scale 1` (860×480) | DXGI, scale 2.0 | WGC monitor, scale 2.0 | WGC window "clash" (2059×1077), scale 2.0 | in-app (2 controls, 1000×620) |
|---|---|---|---|---|---|
| changed / rendered frames | 48 / 6 (little desktop change) | 24 / 24 | 211 / 211 | 37 / 37 | 468 frames |
| after-acquire → draw end P50 / P95 | 0.34 / 0.51 ms | 0.09 / 0.34 ms | 0.06 / 0.23 ms | 0.09 / 0.31 ms | — |
| Present call P50 / P95 | 0.42 / 5.11 ms | 0.10 / 0.63 ms | 0.06 / 0.26 ms | 0.08 / 0.84 ms | — |
| capture → present latency P50 / P95 / P99 | 1.8 / 56.2 / 56.2 ms | 1.1 / 1.6 / 43.3 ms | 0.5 / 1.0 / 2.0 ms | 0.6 / 1.4 / 9.8 ms | — |
| present cadence P50 / mean | 790 / 583 ms (6 frames) | 8.5 / 18.5 ms (~54 fps) | 17.2 / 19.0 ms (~53 fps) | 18.1 / 100.6 ms (content-driven) | ~8.5 ms (468 in 4 s) |
| GPU blur P50 / P95 | 0.14 / 0.20 ms | 0.53 / 0.91 ms | 0.32 / 0.45 ms | 0.36 / 0.53 ms | 0.08 / 0.08 ms |
| GPU glass P50 / P95 | 0.16 / 0.16 ms | 0.48 / 0.57 ms | 0.32 / 0.58 ms | 0.29 / 0.59 ms | 0.15 / 0.16 ms |
| peak working set | 88.5 MB | 92.6 MB | 96.4 MB | 85.0 MB | 64.7 MB |

- WGC capture→present P50 0.5–0.6 ms shows the `SystemRelativeTime`→QPC mapping
  works and is in the same range as DXGI's `LastPresentTime` latency.
- The 4× pixel area at scale 2.0 raises GPU glass P50 from 0.16 ms to 0.48 ms
  (DXGI) / 0.32 ms (WGC) and blur from 0.14 ms to 0.53 / 0.32 ms on the same
  hardware; fine for a 60 fps budget of 16.7 ms.
- Present cadence is content-driven (frames render only when the backdrop
  changes); the 17 ms P50 on monitor capture is the 54 fps desktop stream.
- Tails (e.g. 43 ms single frames in capture→present, 9.8 ms in the window run)
  come from occasional Present/DWM stalls shared with other desktop activity;
  they are not tied to a specific pass.

### HDR output (FP16 scRGB swap chain) and the `GlassOverlay` library path — release (2026-12-24)

The demo binary is now a thin CLI over `liquidglass_overlay::GlassOverlay`; the table
above still reflects this code path (same pipeline, same numbers). HDR output was
compared on the same SDR machine with `--hdr-output force` (FP16 blur chain +
FP16 `RGB_FULL_G10_NONE_P709` swap chain, DWM converts to SDR):

| Metric (release, DXGI, 4 s) | SDR path, scale 2.0 | HDR output (`--hdr-output force`), scale 2.0 | HDR output, `--scale 1` |
|---|---|---|---|
| after-acquire → draw end P50 / P95 | 0.07 / 0.22 ms | 0.07 / 0.29 ms | 0.07 / 0.27 ms |
| Present call P50 / P95 | 0.07 / 0.66 ms | 0.06 / 0.34 ms | 0.05 / 0.45 ms |
| capture → present latency P50 / P95 / P99 | 0.9 / 1.6 / 12.0 ms | 0.9 / 1.7 / 7.7 ms | 0.8 / 1.5 / 6.0 ms |
| GPU blur P50 / P95 | 0.32 / 1.39 ms | 0.42 / 0.58 ms | 0.12 / 0.15 ms |
| GPU glass P50 / P95 | 0.21 / 0.55 ms | 0.28 / 0.59 ms | 0.10 / 0.15 ms |
| GPU total P50 / P95 | 0.53 / 1.60 ms | 0.75 / 1.06 ms | 0.23 / 0.30 ms |

- Across repeated release runs the FP16 composition path costs about the same as
  the 8-bit one (blur ~0.1–0.15 ms at scale 1, glass ~0.1–0.3 ms).
  One `--hdr-output force` run reported GPU glass P50 4.60 ms while every other
  run of the same binary reported 0.28–0.59 ms; it was not reproducible and is
  treated like the other shared-GPU tails (background desktop load), not as a
  fixed cost of FP16 composition.
- On the SDR dev machine the FP16 scRGB swap chain is converted by DWM. An actual
  HDR display (wide luminance range, SDR-white brightness mapping) was not
  available, so only correctness of the values (test `hdr_output.rs`) and the
  SDR equivalence of the screenshot are verified.

## Window capture, WGC latency and DPI-scaled panel (dev profile)

Runs on 2026-12-24 with the default DPI-aware scale (output 192 dpi → scale
2.0, panel 1720×960 in a 1928×1168 window) unless noted:

| Configuration | Frames | capture→present P50/P95 | GPU blur / glass P50 | cadence P50 |
|---|---|---|---|---|
| DXGI, scale 2.0, 4 s | 127 rendered / 131 changed | 0.9 / 2.2 ms | 0.54 / 3.25 ms | 8.4 ms (mean 19.3, ~52 fps) |
| WGC monitor, scale 2.0, 4 s | 210 / 210 | 0.5 / 0.9 ms | 0.27 / 0.27 ms | 17.3 ms (~52 fps) |
| WGC window (`--wgc-window clash`, 2059×1077 capture), 4 s | 39 / 39 | 0.7 / 1.9 ms | 0.24 / 0.21 ms | 23.3 ms (content-driven) |

- WGC capture→present latency comes from mapping the frame's
  `SystemRelativeTime` to QPC via `QueryInterruptTime` + `QueryPerformanceCounter`
  (see `rendering-backends.md`); P50 is in the same sub-millisecond range as DXGI.
- Present cadence is the wall time between consecutive rendered frames; frames
  are only rendered when the backdrop changes, so it reflects the captured
  content's update rate (plus our processing) rather than a fixed refresh rate.
- At scale 2.0 the panel covers 4× the pixels of the 860×480 case: GPU glass P50
  rises from 0.16 ms to ~3.25 ms (DXGI run under background GPU load) / 0.27 ms
  (WGC run), blur from 0.13 ms to 0.54 / 0.27 ms.
- `--scale 1` restores the 860×480 panel (same as the earlier tables).

## Multi-monitor, mixed DPI (release, 2026-12-24)

Two SDR outputs: `[0]` 2560×1600 at (0, 0), primary, 192 dpi (scale 2.0, panel
1720×960, window 1928×1168); `[1]` 2560×1440 at (2560, −706), 120 dpi (scale
1.25, panel 1075×600, window 1207×732). Intel Arc integrated graphics, 3 s runs
(6 s for the two-process run). A 3D application was animating on output 1 during
these runs.

| Run | Rendered / changed | capture→present P50 / P95 / P99 | GPU blur / glass / total P50 | Cadence P50 |
|---|---|---|---|---|
| `--output 0` DXGI, 3 s | 52 / 107 | 0.4 / 0.9 / 8.1 ms | 0.46 / 0.58 / 1.09 ms | 21.6 ms |
| `--output 1` DXGI, 3 s | 179 / 179 | 0.3 / 0.6 / 3.9 ms | 0.18 / 7.10 / 7.28 ms | 19.9 ms (~59.7 fps) |
| `--output 1` DXGI, `--hdr-output force`, 3 s | 178 / 178 | 0.3 / 0.7 / 1.0 ms | 0.19 / 8.52 / 8.69 ms | 19.9 ms (~59.7 fps) |
| `--output 1` DXGI, loss at 1 s, 4 s | 242 / 242, 1 recovery | 0.3 / 0.5 / 0.8 ms | 0.18 / 7.22 / 7.40 ms | 19.9 ms (~60.2 fps) |
| `--output 1` WGC monitor, 3 s | 152 / 152 | 0.2 / 0.4 / 1.0 ms | 0.18 / 0.24 / 0.43 ms | 20.0 ms (~50 fps) |
| `--output 0` WGC monitor, 3 s | 147 / 147 | 0.2 / 0.5 / 0.7 ms | 0.26 / 0.38 / 0.67 ms | 19.9 ms (~48 fps) |
| both outputs at once (2 processes), 6 s | 62/180 + 357/357 | — (p50 0.3 ms both) | 0.51/0.58 + 0.18/6.91 | 35.8 ms + 19.2 ms |

- Per-output placement matches the host output: the window centre equals the
  output rect centre on both outputs (including the secondary's negative Y), and
  `--scale 1` on output 1 gives the expected 966×586 window at (3357, −279).
- The high GPU glass P50 on output 1 (7 ms in DXGI runs, 0.24 ms in the WGC run
  on the same output and the same window) is GPU-queue wait from the animating
  3D application on that output, the same effect as the shared-GPU tails noted
  above; it is not a cost of the secondary output, the 125 % scaling or the FP16
  swap chain (`--hdr-output force` has the same numbers as the SDR run).
- Both simultaneous processes exited with code 0 and reported 0 capture
  recoveries; neither overlay appeared in the other's capture (each captures
  only its own output, and both are excluded from capture).

## Two overlapping overlays (one output)

Two processes, each a default `GlassOverlay` on output 0 (DXGI Desktop
Duplication, 2560×1600 at 200 %, both excluded from capture): panel 1720×960 px
in a 1928×1168 window, initial positions overlapping by most of the panel
(A at 150,150; B at 520,330; desktop physical pixels). Release build, same
Intel Arc iGPU. `frames_changed / frames_echo / frames_rendered`, CPU =
`TotalProcessorTime` delta. The desktop was in light interactive use during the
runs (browser/chat repainting in the background), so a static overlay still has
a handful of real changes.

| Scenario | A changed / echo / rendered | B changed / echo / rendered | A CPU | B CPU |
|---|---|---|---|---|
| Static, both overlapping (3.5-4 s) | 25 / 25 / 14 | 23 / 25 / 23 | 0.05 s | 0.05 s |
| Both moving (4 s) | 25 / 183 / 241 | 24 / 188 / 241 | 0.25 s | 0.42 s |
| Only A moving (3.1 s window) | 241 rendered (60.1 fps) | 35 rendered | 0.41 s | 0.08 s |

Both moving over 5 s: 302 rendered each (~60.1 fps), mean present interval
16.60 ms (A) / 16.64 ms (B), p50 19.6 ms, p95 27.5 ms; capture→present for
frames caused by a captured change: p50 13.0 ms, p95 22.5 ms; CPU `draw` p50
0.02 ms. GPU 3D-engine utilization (`GPU Engine(*) Utilization Percentage`,
`engtype_3D`, all processes summed) sampled 8–10.1 % for the pair. Working set
~88–90 MB per process.

Before `set_verify_all_changes`, the static pair rendered 130 (A) and 113 (B)
frames in 3.5 s (~35-40 fps each): each overlay's present dirtied its window in
the other's duplication stream and was treated as real content. With
verification those rects are bit-identical to the mirror and dropped; the only
redraws left come from real desktop changes.

Semantics: each overlay's mirror does not contain either glass window, so both
glass panels refract the real desktop underneath the stack. In the overlap the
upper window occludes the lower glass (it is not seen through the upper
panel); the lower panel stays visible where it is not covered. Glass over
another app's normal (non-excluded) glass window is not separated: that window
is part of the captured desktop.

Notes: in `OnDemand` pacing the GPU timestamp on a moving overlay's frames
includes the `Present(1)` vsync/flip-queue wait, so blur/glass pass numbers from
such a run are not directly comparable to the single-overlay static benchmark
above; the present interval (16.6 ms mean, ~60 Hz) is the limiting factor. In
refresh-locked pacing the wait is explicit (`wait_ms`, see the section below)
and the GPU timestamps measure the passes. Move-triggered and paced frames have
no captured frame timestamp and are excluded from the capture→present latency
percentile.

## Refresh-locked pacing (paced present)

One default `GlassOverlay` on output 0 (DXGI, 2560×1600 at 200 %, panel
1720×960 px in a 1928×1168 window), release build, Intel Arc iGPU. The table
below was measured while Windows had the primary output at 60 Hz (the panel is
120 Hz-capable); the 120 Hz and 100 Hz secondary runs follow in the next
subsection. `frame-waitable true` (`Overlay::is_frame_paced()`); stats from
`--stats` / the test driver (`Step::wait_ms` = time spent waiting for a free
swap chain frame slot before rendering).

| Scenario | Rendered | Present gap mean | Frame-slot wait | CPU draw | Present call | GPU blur | GPU glass |
|---|---|---|---|---|---|---|---|
| `RefreshLocked`, static desktop, 3.0 s (`liquidglass-overlay --pacing refresh --seconds 3 --stats`) | 180 (59.8 fps) | 16.71 ms | p50 17.32, p95 19.87 ms | p50 0.02 ms | p50 0.03 ms | p50 0.00 ms (cached) | p50 1.11, p95 1.85 ms |
| `Adaptive`, panel moving 1.5 s (tight `move_panel_to` + `pump` loop) | 91 (60.5 fps) | 16.62 ms | mean 13.38, p50 16.29 ms | mean 0.04 ms | mean 0.04 ms | mean 1.23, p50 1.55 ms | mean 0.58, p50 0.59 ms |
| `RefreshLocked`, static desktop, 2.0 s (driver) | 122 (61 fps) | 16.64 ms | mean 14.69, p50 17.35 ms | mean 0.03 ms | mean 0.04 ms | 0.00 ms (cached) | mean 1.03, p50 1.11 ms |
| `OnDemand` + `keep_paced(700 ms)`, static desktop | 43 (paced ~700 ms) | 16.56 ms | mean 14.25, p50 17.19 ms | mean 0.04 ms | mean 0.09 ms | 0.00 ms (cached) | mean 1.27, p50 1.22 ms |

Fallback and idle checks (same driver, `pacing_idle` = 500 ms):

- `Adaptive`, stop moving at t = 0: `is_paced()` true at +20/+239/+439 ms,
  false at +639 ms; rendered stops at 121 frames (30 paced frames in the 500 ms
  tail ≈ 60 fps) and stays there for the rest of the 1.6 s hold.
- `OnDemand`, static desktop, 1.5 s: 1 frame rendered (initial capture), then 0.
- `OnDemand` + `keep_paced(700 ms)`: 43 frames (paced for ~700 ms), 0 after
  fallback.
- WGC monitor (`--source wgc`), `Adaptive`, moving 1.0 s: 61 frames (60.3 fps),
  wait mean 15.49 ms, GPU blur p50 1.41 ms, glass p50 0.59 ms; falls back at
  ~500 ms after the last move. After fallback WGC keeps delivering frames (it
  has no echo/dirty filter), the same as its on-demand behaviour.

Comparison with on-demand motion (same moving loop, `Pacing::OnDemand`): 75
frames in 1.2 s, `Present` call mean 0.04 ms, but the GPU timestamp reported
`glass` mean 14.52 ms p50 17.64 ms — that is the flip queue / vsync drain
waiting ahead of the GPU commands, not shader time. In paced mode the wait is
explicit (`wait_ms`) and happens before any GPU work, so the GPU timestamps
measure the passes: 0.59 ms glass + 1.55 ms blur for the same motion.

Cadence caveat at 60 Hz: with the primary configured at 60 Hz the waitable
releases in a 20 / 20 / 10 ms pattern on the CPU side (mean 16.6 ms ≈ 60 fps)
even though the average present interval is one display refresh; `present_gaps_ms`
measures CPU submit ticks, so its p50 is ~20 ms and p95 ~20 ms. `DwmFlush` was
also 10 ms at that time.

### High-refresh and mixed-refresh outputs (measured 2026-12-24)

Setup: primary `\\.\DISPLAY1` 2560×1600 @ 200 % (panel modes include 120 Hz,
Windows was set to 60 Hz), secondary `\\.\DISPLAY2` 2560×1440 @ 125 % at 100 Hz.
The primary was temporarily switched to 2560×1600 @ 120 Hz with
`ChangeDisplaySettingsEx` for these runs and then restored to 60 Hz.

With the primary still at 60 Hz, an overlay on the 100 Hz secondary rendered
~60 fps with the same 20 / 20 / 10 ms pattern (120 frames in 2.0 s, gaps mean
16.70 ms, p50 19.98, p95 20.04) — the compositor cadence was limited by the
60 Hz primary, not by the secondary panel.

Primary at 120 Hz (secondary at 100 Hz):

| Scenario | Rendered | Present gap | Frame-slot wait | CPU draw | Present call | GPU blur | GPU glass |
|---|---|---|---|---|---|---|---|
| Output 0 (120 Hz), `RefreshLocked`, static 2.0 s | 240 (120.0 fps) | mean 8.34, p50 8.33, p95 8.42 ms | mean 6.48, p50 6.86, p95 8.09 ms | mean 0.04 ms | mean 0.06 ms | mean 0.11, p50 0.00 ms (cached) | mean 0.72, p50 0.56, p95 2.34 ms |
| Output 0 (120 Hz), `Adaptive`, moving 1.5 s | 181 (120.7 fps) | mean 8.30, p50 8.33, p95 8.39 ms | mean 4.76, p50 4.67, p95 6.82 ms | mean 0.05 ms | mean 0.06 ms | mean 1.07, p50 0.38, p95 3.39 ms | mean 0.49, p50 0.24, p95 1.89 ms |
| Output 1 (100 Hz panel), `RefreshLocked`, static 1.5 s | 181 (120.7 fps) | mean 8.30, p50 8.33, p95 8.40 ms | mean 6.36, p50 5.95, p95 8.04 ms | mean 0.05 ms | mean 0.06 ms | mean 0.29, p50 0.10 ms | mean 0.49, p50 0.16 ms |
| Output 1 (100 Hz panel), `Adaptive`, moving 1.2 s | 145 (120.8 fps) | mean 8.30, p50 8.33, p95 8.39 ms | mean 5.40, p50 5.17, p95 6.91 ms | mean 0.07 ms | mean 0.07 ms | mean 0.19, p50 0.11 ms | mean 0.18, p50 0.09 ms |

- On the 120 Hz output the wait/present cadence is a steady 8.33 ms (120 fps);
  raw wait alternates ~8.0 / ~4.5 ms as the waitable is re-armed, and GPU cost
  at 2560×1600 @ 200 % stays around 0.5–1.1 ms mean per frame.
- `Adaptive` fallback: after stopping the move, paced frames continued for the
  500 ms idle window (`paced=false` at +612 ms; rendered stopped at 241 after
  181 move frames ≈ 60 paced frames in the tail) and then went idle (`paced=false`
  at +815/+1017 ms, only a single stray desktop-change frame).
- The 100 Hz secondary also receives 8.33 ms ticks from the compositor while the
  primary is 120 Hz — DWM's composition cadence follows the primary output. What
  the 100 Hz panel actually scans out (some of the 120 compositor frames per
  second skipped) was not measured independently; see open items.
- `DwmFlush` measured ~8.3 ms mean (alternating 7.8 / 8.8 ms) at primary 120 Hz
  vs a steady ~10 ms at primary 60 Hz.

## Not yet measured (open items)

- Display-side frame interval measured independently of CPU submit ticks (e.g.
  `IDXGISwapChain::GetFrameStatistics` or a capture card), in particular what a
  100 Hz secondary panel scans out while DWM composes at the 120 Hz primary
  cadence.
- Discrete GPU / non-Intel-GPU and real-HDR-display runs of the two-overlay
  scenario (only Intel Arc iGPU with two SDR outputs was measured).
- GPU timestamp query overhead isolated (one disjoint + three timestamp queries
  per frame).
- A real HDR display configuration (dev machine: two 2560-wide SDR outputs,
  200 % + 125 %; HDR output was only exercised through `--hdr-output force`).
- GPU memory (Windows GPU process accounting not sampled; working set reported
  above is system memory).

## How to reproduce

```text
cargo run -p liquidglass-core --example reference
cargo run -p liquidglass-core --example static_image_lens
cargo test -p liquidglass-core --test image_regression
cargo run -p liquidglass-overlay --bin liquidglass-overlay -- --seconds 10 --trace 5
cargo run -p liquidglass-overlay --bin liquidglass-overlay -- --seconds 6 --stats
cargo run -p liquidglass-overlay --bin liquidglass-overlay -- --seconds 6 --wgc --stats
cargo run -p liquidglass-overlay --bin inapp-demo -- --seconds 4 --stats
```

CPU share of the overlay binary was sampled from PowerShell with
`(Get-Process).TotalProcessorTime` before/after a 4 s window while the process
ran for 8 s.