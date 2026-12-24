# ADR 0003: Crate layout and naming

- Status: accepted
- Date: 2026-12-23

## Context

The brief proposes the crates `liquidglass-core`, `liquidglass-shader`, `liquidglass-render`,
`liquidglass-capture`, `liquidglass-compositor`, `liquidglass-runtime`, `liquidglass-sdk`, `glass-dwm`
and also says: do not create every crate up front; build boundaries as
milestones need them.

The workspace currently has `liquidglass-core`, `liquidglass-d3d11`, `liquidglass-backdrop`,
`liquidglass-overlay` (plus the `playground` binary in `liquidglass-overlay`).

## Decision

Keep the four existing crates and their names for now, with this mapping:

| Brief layer | Workspace crate / module |
|---|---|
| `liquidglass-core` | `liquidglass-core` |
| `liquidglass-shader` | `liquidglass-d3d11::shader` |
| `liquidglass-render` | `liquidglass-d3d11::render` |
| `liquidglass-compositor` | `liquidglass-d3d11::overlay` |
| `liquidglass-capture` | `liquidglass-backdrop` |
| `liquidglass-runtime` | `liquidglass-overlay` binaries (`liquidglass-overlay`, `playground`) |
| `liquidglass-sdk`, `glass-dwm` | not created |

## Reasons

- One backend exists (D3D11). Splitting shader/render/compositor into three
  crates now would add three `Cargo.toml`s and three public boundaries with a
  single implementation behind them. The module boundaries inside `liquidglass-d3d11`
  already follow the brief's layering.
- `liquidglass-d3d11` says *which API* it is, not *what it does*; when a second backend
  arrives, the generic parts (`GlassParams`, blur constants, ROI logic) move to
  a backend-neutral `liquidglass-render` and D3D11-specific code stays in `liquidglass-d3d11`.
- `liquidglass-backdrop` (source of backdrop pixels) and `liquidglass-overlay` (windowing /
  runtime demo) already match the brief's capture/runtime split. `liquidglass-overlay`
  is a demo package, not a published runtime yet; it will grow into
  `liquidglass-runtime` when configuration, lifecycle and recovery are needed.

## Consequences

- Renames will happen once, when a second backend or the SDK lands; the public
  Rust API that will be frozen is `liquidglass-core` (already backend-neutral) plus
  the future `liquidglass-render` types.
- `liquidglass-shader` as a separate crate is where WGSL/HLSL sources and their
  golden parity tests will live if/when multiple backends exist.