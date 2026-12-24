# ADR 0001: D3D11 native first, wgpu later

- Status: accepted
- Date: 2026-12-23

## Context

The brief asks to pick one GPU path to validate the optics quickly and not to
force everything into a cross-platform abstraction on day one. Candidates:

1. **wgpu** — one API for D3D11/D3D12/Vulkan/Metal, good for cross-platform apps.
2. **D3D11 native (`windows` crate)** — shares textures and devices directly with
   DXGI Desktop Duplication and DirectComposition, no interop layer.

## Decision

Start with native D3D11. Keep the optics (`liquidglass-core`) and the shader model
free of any graphics API; add wgpu only after a prototype measures the real
cost of sharing textures between the capture path and a wgpu device.

## Reasons

- DXGI Desktop Duplication produces a D3D11 texture; DirectComposition consumes
  a D3D11 swap chain. With wgpu on Windows (D3D12) both would need shared
  handles or a copy through staging resources before any rendering happens,
  which works against the latency and footprint goals.
- HLSL is compiled at runtime with `D3DCompile`, so there is no build-time
  shader toolchain dependency in the first milestone.
- The brief explicitly allows a staged approach: "第一阶段按实际后端选择，不强制双写".

## Consequences

- Windows-only until a wgpu backend exists.
- Shader source is HLSL only; if wgpu is added, WGSL or naga translation must
  be evaluated (naga can consume a subset of HLSL, but the glass shader would
  likely be ported by hand and pinned by the same golden/reference tests).
- `GlassParams` and the blur constants are the seam: any new backend must pack
  the same values and reproduce `docs/optical-model.md`.