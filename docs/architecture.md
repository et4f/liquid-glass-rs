# Architecture

LiquidGlass Engine is a Rust workspace for real-time optical glass on Windows.
It is layered so that the optics never depend on an operating system, the GPU
backend never depends on how the backdrop is produced, and system integration
(desktop capture, composition, later DWM) is replaceable.

## Layers and crates

```text
                       liquidglass-core
        optics / material / geometry / normal / fresnel / animation
                       (no OS dependencies, zero third-party crates)
                              |
              +---------------+----------------+
              |                                |
        liquidglass-d3d11                       liquidglass-backdrop
  HLSL shader + D3D11 renderer      DXGI Desktop Duplication capture
  + DirectComposition overlay       (dirty rects, content-verified echo filter, pointer box)
              |                                |
              +---------------+----------------+
                              |
                        liquidglass-overlay
       desktop runtime library `liquidglass_overlay` (GlassOverlay, one-line entry:
        DXGI or WGC source, recovery, stats, HDR output policy) + CLI demo
       material playground (playground binary) / one_liner example
```

| Brief's layer | This workspace | Notes |
|---|---|---|
| `liquidglass-core` | `crates/liquidglass-core` | identical boundary: no Windows types, pure `f32` math |
| `liquidglass-shader` + `liquidglass-render` + `liquidglass-compositor` | `crates/liquidglass-d3d11` (`shader.rs`, `render.rs`, `overlay.rs`) | one D3D11 backend for now; split into separate crates when a second backend (wgpu) or a second compositor exists |
| `liquidglass-capture` | `crates/liquidglass-backdrop` | DXGI Desktop Duplication primary, Windows Graphics Capture (`wgc::WgcCapture`) fallback |
| `liquidglass-runtime` | `crates/liquidglass-overlay` | library `liquidglass_overlay`: `GlassOverlay::new(Source::dxgi/wgc_monitor/wgc_window/wgc_hwnd)?.run()`, `Config`, `pump`/`run`/`run_for`, `Step`, `Stats`, recovery; plus the demo binaries (`liquidglass-overlay`, `inapp-demo`, `playground`) and the `one_liner` example |
| `liquidglass-sdk` (C ABI) | not created | planned after the Rust API is stable (Milestone 3) |
| `glass-dwm` | not created | optional, experimental, never a dependency of the crates above (Milestone 4) |

The rename/merge is recorded in `decisions/0003-crate-layout-and-naming.md`.

## Data flow: desktop overlay (implemented)

```text
desktop (DWM composed) --DXGI Desktop Duplication--> acquired frame + dirty/move rects
        |                                                    |
        |                        copy only dirty regions (CopySubresourceRegion)
        v                                                    v
   our overlay window (excluded from capture) <---- mirror texture (GPU, BGRA8)
        ^                                                    |
        |                              ROI blur chain: downsample(sRGB->linear) -> H -> V
        |                                  (half resolution, only around the glass)
        |                                                    v
        +---- composition swap chain <---- GlassPS (SDF, bevel normals, Snell + dispersion,
              (premultiplied, flip,         Fresnel rim, shadow, linear->sRGB)
               1 frame in flight)                    ^
                                                     |
                                       liquidglass-core: same equations on the CPU
                                       (unit tests, golden images, reference PNGs)
```

Key rules:

- Dirty regions are accepted only when their pixels differ from the mirror (GPU
  bit-exact compare, enabled when the overlay is hidden from capture). That holds
  for the ignore set (our overlay window plus the hardware cursor box): a real
  change underneath the overlay — typing, an IME candidate list, an animation —
  is copied and reaches blur and shader, a confirmed echo is dropped. It also
  holds for ordinary dirty rects: a repaint of another capture-excluded window
  (a second glass overlay) leaves the captured pixels unchanged and is dropped
  instead of triggering a redraw.
- A real change that does not intersect the glass ROI updates the mirror but
  does not trigger a blur or a redraw.
- Nothing in the per-frame path reads pixels back to the CPU. Readback exists
  only behind the diagnostic flags `--shot` / `--dump-mirror`.
- Colour: optics run in linear light. sRGB backdrops are decoded in the downsample
  pass and the final glass pass encodes to sRGB for the 8-bit swap chain
  (`OutputEncoding::Srgb`). For HDR output (`OutputEncoding::Scrgb`, overlay
  `hdr: true`) the backdrop is the FP16 scRGB mirror (no decode), the blur chain is
  FP16 linear and the final pass writes linear scRGB to an FP16
  `DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709` swap chain without clipping at 1.0.
  `liquidglass-core` converts with `from_srgb8` / `to_srgb8` (SDR path only).

## Data flow: in-app control (implemented)

The same `GlassPS` samples a texture the application rendered itself. `GlassControl`
(`liquidglass-d3d11::app`) owns a `GlassRenderer` sized to the scene texture and blends the
glass over the target in the same frame, so there is no capture and no extra frame of
latency:

```text
app scene texture (BGRA8, RENDER_TARGET | SHADER_RESOURCE)
        |-- blit_scene --> window back buffer (opaque copy)
        |-- blur_scene --> half-res ROI blur of the scene under the glass rect
        +-- draw_glass --> premultiplied glass blended over the back buffer
```

- `blur_scene` unbinds any render target first: when the scene is the texture the
  caller just drew into, it cannot be bound as an input at the same time.
- The glass pass uses a premultiplied-alpha blend state (`ONE, INV_SRC_ALPHA`) so
  the scene stays visible outside the shape and the drop shadow darkens it.
- Coordinates are scene pixels; the target and the scene texture must have the
  same size. `inapp-demo` shows two controls over an animated offscreen scene
  drawn through `draw_batch` (one blur chain for both, because their padded ROIs
  overlap).

## Planned layers

- `liquidglass-overlay`: multi-output placement (one `GlassOverlay` per output) is
  verified with one process per output; refresh-locked present is implemented
  (`Pacing`, display-vblank wait with frame-latency waitable fallback, see ADR
  0005). Fine-grained
  per-control scissor when merged ROIs are large and controls are few. `GlassControl::with_encodings` selects the
  scene and output encodings (`OutputEncoding::Scrgb` writes linear scRGB into an
  FP16 target); the app owns that target, so no swap chain is created here.
- `glass-wgpu`: generic backend, added only after measuring real interop cost.
- `liquidglass-sdk`: C ABI on top of the Rust API.
- `glass-dwm`: separate, opt-in, build-specific experiments. Never linked into the core.