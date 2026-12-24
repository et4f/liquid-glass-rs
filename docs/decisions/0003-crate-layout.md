# ADR 0003: Crate layout and naming

- Status: accepted
- Date: 2026-12-23

## Context

The brief proposes the crates `glass-core`, `glass-shader`, `glass-render`,
`glass-capture`, `glass-compositor`, `glass-runtime`, `glass-sdk`, `glass-dwm`
and also says: do not create every crate up front; build boundaries as
milestones need them.

The workspace currently has `glass-core`, `glass-d3d11`, `glass-backdrop`,
`glass-overlay` (plus the `playground` binary in `glass-overlay`).

## Decision

Keep the four existing crates and their names for now, with this mapping:

| Brief layer | Workspace crate / module |
|---|---|
| `glass-core` | `glass-core` |
| `glass-shader` | `glass-d3d11::shader` |
| `glass-render` | `glass-d3d11::render` |
| `glass-compositor` | `glass-d3d11::overlay` |
| `glass-capture` | `glass-backdrop` |
| `glass-runtime` | `glass-overlay` binaries (`glass-overlay`, `playground`) |
| `glass-sdk`, `glass-dwm` | not created |

## Reasons

- One backend exists (D3D11). Splitting shader/render/compositor into three
  crates now would add three `Cargo.toml`s and three public boundaries with a
  single implementation behind them. The module boundaries inside `glass-d3d11`
  already follow the brief's layering.
- `glass-d3d11` says *which API* it is, not *what it does*; when a second backend
  arrives, the generic parts (`GlassParams`, blur constants, ROI logic) move to
  a backend-neutral `glass-render` and D3D11-specific code stays in `glass-d3d11`.
- `glass-backdrop` (source of backdrop pixels) and `glass-overlay` (windowing /
  runtime demo) already match the brief's capture/runtime split. `glass-overlay`
  is a demo package, not a published runtime yet; it will grow into
  `glass-runtime` when configuration, lifecycle and recovery are needed.

## Consequences

- Renames will happen once, when a second backend or the SDK lands; the public
  Rust API that will be frozen is `glass-core` (already backend-neutral) plus
  the future `glass-render` types.
- `glass-shader` as a separate crate is where WGSL/HLSL sources and their
  golden parity tests will live if/when multiple backends exist.