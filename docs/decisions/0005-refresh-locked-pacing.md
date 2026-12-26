# 5. Refresh-locked pacing on the display's vertical blank (frame-latency waitable as fallback)

> Amended 2026-12-24: the pacing wait moved from the swap chain's frame-latency
> waitable to the hosted display's vblank, and a window move is now applied in
> the same composition as the frame rendered for the new position. The original
> decision text is kept below with the amendments marked.

## Context

Frames were only presented when the DXGI/WGC capture delivered a change that
touched the glass ROI, or when `move_panel_to` / a screenshot asked for one.
That keeps occupancy near zero while the desktop is still, but it ties the rhythm
to the desktop: when the glass itself is in motion (panel dragged, material
parameters animated) the cadence follows the host loop, and the GPU timestamp
queries include the `Present(1)` vsync wait (a moving overlay reported ~15 ms
"glass" time for ~0.6 ms of real GPU work).

Refresh-locked pacing needs a waitable swap chain: create the composition swap
chain with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`, call
`IDXGISwapChain2::SetMaximumFrameLatency(1)`, obtain the handle from
`GetFrameLatencyWaitableObject`, wait on it before rendering and present with
`Present(1)`. Without the creation flag `SetMaximumFrameLatency` returns
`DXGI_ERROR_INVALID_CALL` and `GetFrameLatencyWaitableObject` returns NULL — the
first implementation called both without the flag, so the frame-latency limit
silently never applied and there was no waitable object to wait on.

## Decision

- `Overlay` creates its composition swap chain with
  `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`, sets maximum frame
  latency 1, stores the waitable handle (closed in `Drop`) and exposes
  `is_frame_paced()` / `wait_for_frame(timeout_ms)` (a `WaitForSingleObject` on
  the handle, returning `true` immediately if there is no handle).
- *(Amended)* In paced mode `pump` first waits for the vertical blank of the
  display hosting the window: `Overlay::wait_for_vblank()` finds the output
  whose rectangle contains the window's centre (cached, re-resolved on move) and
  calls `IDXGIOutput::WaitForVBlank`. Only when no output matches does it fall
  back to `wait_for_frame(1000)`. Reason: the waitable is tied to the DWM
  compositor clock, which in a mixed-refresh multi-monitor setup is not the
  hosted display's refresh rate — on a 60 Hz primary the 100 Hz secondary woke in
  an uneven 10/20/30 ms pattern and ran at ~60 fps, while vblank waiting gave
  the primary a steady 16.67 ms and, with the primary at 120 Hz, gave both the
  120 Hz primary (8.33 ms) and the 100 Hz secondary (10.00 ms) one present per
  panel refresh. `Overlay::composition_rate()` (DComp `GetFrameStatistics`) is
  available for diagnostics; the waitable stays as the fallback for setups where
  no output can be matched.
- `Pacing` (in `Config::pacing`, default `OnDemand`) selects when the overlay
  renders on the display clock:
  - `OnDemand`: unchanged event-driven presenting.
  - `RefreshLocked`: refresh-locked from the start until `set_paced(false)`.
  - `Adaptive`: refresh-locked while the panel moves (`move_panel_to`) or
    `keep_paced(duration)` is active; falls back to on-demand `pacing_idle`
    (default 500 ms) after the last activity. An explicit `set_paced(true)` is
    indefinite (moves do not shorten it).
- `PacingState` is a pure state machine (mode, idle window, active flag,
  deadline) so `expire` / `on_move` / `keep` / `set` are unit-testable without
  a GPU or window.
- In refresh-locked mode `pump` makes the backdrop acquire non-blocking
  (`timeout_ms = 0`, the capture callback still re-runs every refresh), waits
  for the frame slot **before** any GPU work, then blurs only if the backdrop
  changed inside the glass or the panel moved, runs the glass pass and presents
  with `Present(1)`. Frames over a still backdrop reuse the cached blur chain
  and only re-run the glass pass.
- Timings: `Step::wait_ms` / `Stats::wait_ms` record the vblank (or fallback
  waitable) wait; `draw_ms` is measured from the start of the render phase
  (after the wait); GPU timestamps start after the wait, so they measure the
  blur/glass passes instead of the vsync wait. On-demand frames keep the
  previous semantics (capture timestamp → Present return for
  `capture_latency_ms`, absent on move/paced frames not caused by a captured
  change).
- *(Amended)* `move_panel_to` records the target and updates the layout, but
  the window itself is moved in `pump` right before `present()`, so the frame
  drawn for the new position and the window's place on screen change in the
  same composition. Previously the window jumped first while still showing the
  previous frame, which made a dragged panel look like it jittered by one step.
  Echo filtering ignores both the future and the applied window rectangle while
  a move is pending.

## Consequences

- Motion is locked to the display refresh (amended measurements, release
  build, primary 120 Hz, 2560×1600 @ 200 %): moving `Adaptive` 2.5 s rendered
  300 frames (120 fps), present gap mean 8.33 ms / p50 8.33 / p95 8.64, GPU blur
  1.38 ms + glass 0.53 ms, CPU draw 0.09 ms, `Present` call 0.95 ms; on the
  100 Hz secondary 1.2 s rendered 120 frames (100 fps) at gap mean 10.00 /
  p50 10.00 / p95 10.05 ms, blur 0.27 ms + glass 0.69 ms. At primary 60 Hz the
  cadence was a steady 16.67 ms (p50 16.67, p95 16.71). The waitable-era 60 Hz
  numbers (91 frames in 1.5 s, mean 16.62 ms with a 20/20/10 CPU wait pattern)
  are kept in `performance.md` for history; the 20/20/10 pattern disappeared
  with the vblank wait.
- Static desktop in `RefreshLocked`: 180 frames in 3.0 s (~59.8 fps), GPU glass
  p50 1.11 ms, blur 0 ms (cached), CPU draw 0.02 ms; the blur chain is not
  re-run when nothing behind the glass changed.
- `Adaptive` falls back on schedule (paced observed `true` at +439 ms, `false`
  at +639 ms after the last move with a 500 ms idle window) and stops drawing;
  the default `OnDemand` stays idle (1 initial frame then 0 rendered in 1.5 s).
- Cost: refresh-locked mode inherently runs one glass pass per refresh; on this
  machine that is ~1.1 ms GPU and a thread sleeping ~16 ms on the waitable per
  frame. That is why pacing is opt-in / adaptive and the default remains
  on-demand.
- Cadence (amended): with the vblank wait the CPU-side rhythm follows the
  hosted display's refresh — 16.67 ms steady on a 60 Hz primary, 8.33 ms on a
  120 Hz primary and 10.00 ms on a 100 Hz secondary while the primary was
  120 Hz. With the primary set to 60 Hz the 100 Hz secondary was limited to
  ~60 fps with uneven 10/20/30 ms gaps and recovered 100 fps after the primary
  was switched to 120 Hz; the exact compositor interaction behind that limit
  was not isolated. `present_gaps_ms` reports CPU submit ticks, not the
  display-side interval; scanout was not measured independently.
- WGC works with the same pacing (vblank wait and waitable are independent of
  the capture source); after an adaptive fallback WGC returns to its own
  frame-delivery cadence (WGC has no echo/dirty filter).