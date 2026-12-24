# ADR 0002: DXGI Desktop Duplication with dirty rects and an echo filter

- Status: accepted
- Date: 2026-12-23

## Context

A desktop overlay needs the pixels behind it every time they change. Options
considered: DXGI Desktop Duplication, Windows Graphics Capture, DWM composition
brushes (blur only, no refraction), Magnification API, DWM thumbnails.

The first implementation copied the whole frame per acquired frame and treated
every `LastPresentTime != 0` frame as new content. Measured result: 598 frames
in 5 s (~120 fps) on a static desktop — a self-sustained loop:

```text
our Present -> DWM recomposes -> duplication reports dirty rects for our window
             -> we copy and redraw -> our Present -> ...
```

## Decision

Use DXGI Desktop Duplication as the primary backdrop source and make the
capture loop region-aware:

1. Read `GetFrameDirtyRects` / `GetFrameMoveRects`; copy only those regions into
   the mirror with `CopySubresourceRegion` (move destinations before dirty rects).
2. Caller passes an **ignore set** of output-local rectangles: its own overlay
   window box, plus `pointer_rect()` (hardware cursor box from
   `PointerPosition - HotSpot` and `GetFramePointerShape`). The cursor is not in
   the duplicated image; the compositor only marks its box dirty as a side
   effect of rebuilding the frame around it.
3. A frame whose changed rects all fall inside the ignore set → `Frame::Echo`,
   nothing copied, caller does nothing — the loop is broken.
4. A frame with real rects → `Frame::Changed`, only the non-ignored rects are
   copied. The overlay demo further checks whether any copied rect intersects
   the glass ROI; if not, it skips blur and redraw.

## Evidence

- Static desktop, 4 s: 9 changed frames, 9 echo frames and 9 echo rects skipped
  (before: 464–598 frames in 4–5 s).
- Busy desktop (browser animating at 120 Hz): 451 changed frames in 4 s, 449 echo
  rects skipped — echo tiles are filtered while real content still flows.
- `--no-render` (capture loop only) on the same busy desktop: ~116 fps of genuine
  desktop changes, proving the remaining rate is real content, not our loop.

## Consequences

- The default mode sets `WDA_EXCLUDEFROMCAPTURE`, so the overlay never shows up
  in any capture, including user screenshots and recordings. `--no-exclude`
  exists for cases where being visible matters; with it the overlay's own pixels
  enter the mirror only where real dirt overlaps it, and echo filtering still
  prevents a loop.
- Known edge case: a real change whose dirty rect lies *entirely* under the
  overlay is indistinguishable from an echo by rectangles alone and is skipped,
  leaving the mirror slightly stale in that spot. Changes crossing the overlay
  boundary (normal window repaints) are copied. A time-window heuristic after
  `Present` can refine this if it matters in practice.
- Pointer-only frames (`LastPresentTime == 0`) and `DXGI_ERROR_WAIT_TIMEOUT`
  return `Frame::Idle`; the overlay sleeps on the blocking acquire, so an idle
  desktop costs no CPU.
- WGC stays the planned fallback: window-scoped capture, and systems where
  duplication is denied. The `Backdrop` boundary is the mirror's SRV, so a WGC
  source only has to produce the same texture view.