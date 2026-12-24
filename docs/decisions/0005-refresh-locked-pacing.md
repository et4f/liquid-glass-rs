# 5. Refresh-locked pacing through the swap chain's frame-latency waitable object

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
- Timings: `Step::wait_ms` / `Stats::wait_ms` record the frame-slot wait;
  `draw_ms` is measured from the start of the render phase (after the wait);
  GPU timestamps start after the wait, so they measure the blur/glass passes
  instead of the vsync wait. On-demand frames keep the previous semantics
  (capture timestamp → Present return for `capture_latency_ms`, absent on
  move/paced frames not caused by a captured change).

## Consequences

- Motion is locked to the display refresh: with the panel moving in adaptive
  mode, 91 frames in 1.5 s (mean interval 16.62 ms); GPU blur p50 1.55 ms +
  glass p50 0.59 ms; CPU draw 0.04 ms, `Present` call 0.04 ms, the rest of the
  frame is the frame-slot wait (`wait_ms` mean 13.4 ms).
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
- Cadence: with the dev machine's primary output at 60 Hz (`DwmFlush` steady
  10 ms) the waitable releases in a 20 / 20 / 10 ms pattern on the CPU side
  (mean 16.6 ms ≈ 60 fps) while frames still land on consecutive display
  refreshes. With the primary switched to its 120 Hz mode the cadence is a
  steady 8.33 ms (240 frames in 2.0 s `RefreshLocked`; 181 frames in 1.5 s
  moving `Adaptive`; GPU glass ~0.5–1.1 ms mean). The composition cadence
  follows the primary output: a 100 Hz secondary ran at ~60 fps while the
  primary was 60 Hz and at 8.33 ms ticks while the primary was 120 Hz.
  `present_gaps_ms` reports CPU submit ticks, not the display-side interval;
  scanout on the 100 Hz panel at a 120 Hz compositor cadence was not measured
  independently.
- WGC works with the same pacing (waitable is on the swap chain, independent of
  the capture source); after an adaptive fallback WGC returns to its own
  frame-delivery cadence (WGC has no echo/dirty filter).