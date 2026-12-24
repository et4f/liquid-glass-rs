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
3. A frame whose changed rects all fall inside the ignore set is classified.
   With content verification (`DesktopCapture::set_verify_ignored_changes(true)`,
   enabled by `GlassOverlay` when `exclude_from_capture` is on) a compute pass
   compares those pixels of the duplicated surface with the mirror bit for bit.
   Identical → `Frame::Echo`, nothing copied, caller does nothing — the loop is
   broken. Different → a real change underneath the overlay; the rects are copied
   like any other and the frame is `Frame::Changed`.
   With `set_verify_all_changes(true)` ordinary dirty rects are verified the same
   way: a rect that comes from *another* capture-excluded window (a second glass
   overlay, protected content) has the same pixels as the mirror and is dropped
   instead of being copied and triggering a redraw. Frames with candidate rects
   pay one compute dispatch for the group plus one 4-byte read-back (one for
   ordinary rects, one for ignored rects).
   Verification is off by default and stays off with `--no-exclude`: the
   overlay's own pixels are then in the duplicated surface, so every present
   would look like a difference and redraw forever.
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
- Two overlapping overlays on one output (two processes, 1928×1168 windows at
  200 %, both excluded), 4 s: static pair changed 25/23 frames, rendered 14/23,
  CPU 0.05 s each — before `set_verify_all_changes` the static pair rendered
  130/113 frames (~35-40 fps each) because each overlay's present dirtied its
  window in the other's duplication stream. Only A moving: A 60.1 fps (241 frames
  in 4 s), B 35 renders (only real desktop changes), B CPU 0.08 s. Both moving:
  60.1 / 60.2 fps (302 frames in 5 s each), mean present interval 16.6 ms, CPU
  0.25-0.42 s per 4 s, ~90 MB each, GPU 3D engine 8-10 % total for the pair.
- Real change under the overlay (a 400×300 window inside the overlay rect
  repainting red/lime every 100 ms), 3 s: 34 changed frames, 34 rendered,
  32 echo frames confirmed. Before verification: 1 changed / 1 rendered, the
  mirror stayed frozen on the first frame. At 16 ms repaint: 123 changed /
  121 rendered in 3 s (~40 fps, 25 ms cadence), 58 echoes. `--no-exclude`:
  80 echo frames, 8 rendered, no loop.

## Consequences

- The default mode sets `WDA_EXCLUDEFROMCAPTURE`, so the overlay never shows up
  in any capture, including user screenshots and recordings. `--no-exclude`
  exists for cases where being visible matters; with it the overlay's own pixels
  enter the mirror only where real dirt overlaps it, and echo filtering still
  prevents a loop.
- Real changes lying *entirely* under the overlay (typing in a window below it,
  an IME candidate list, an animation) are indistinguishable from an echo by
  rectangles alone, and skipping them froze the mirror inside the overlay box
  (an IME candidate that vanished stayed baked into the glass). With
  `WDA_EXCLUDEFROMCAPTURE` the duplicated surface holds the real desktop below
  the overlay, so `set_verify_ignored_changes(true)` compares the ignored rects
  against the mirror on the GPU (compute shader, bit-exact) and treats them as
  an echo only when they are identical. Cost: one dispatch per ignored rect plus
  a 4-byte read-back, only on frames that would otherwise have been an echo.
  With `--no-exclude` the check is disabled and rectangle-only filtering stays
  in force. WGC has no echo filter at all and is unaffected.
- Pointer-only frames (`LastPresentTime == 0`) and `DXGI_ERROR_WAIT_TIMEOUT`
  return `Frame::Idle`; the overlay sleeps on the blocking acquire, so an idle
  desktop costs no CPU.
- WGC stays the planned fallback: window-scoped capture, and systems where
  duplication is denied. The `Backdrop` boundary is the mirror's SRV, so a WGC
  source only has to produce the same texture view.