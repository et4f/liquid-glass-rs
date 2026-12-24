# Reference repository survey

Checked on 2026-12-23 through the GitHub REST API (`/repos/{owner}/{repo}` and
`/search/repositories`). Stars and push dates are as reported at that time.
Fields checked: existence, license (SPDX id), last push, archived flag,
description. Source code was read only for reference; nothing was copied.

## Repositories named in the brief

| Repository | Stars | License | Last push | What it is | Decision |
|---|---|---|---|---|---|
| `han1548772930/liquid-glass` | 12 | **none** (no SPDX id) | 2026-07-31 | "windows liquid glass" | Reference only. **No license = all rights reserved; no code may be reused.** Studied for feature ideas. |
| `RobbyV2/dxgi-capture-rs` | 12 | MIT | 2026-04-07 | "Screen capturing with DXGI for Windows in Rust" | Reference for capture API usage. Our `liquidglass-backdrop` was written directly against `windows-rs`; not vendored. |
| `DreY85/OpenFluidGlass` | 30 | **GPL-3.0** | 2026-12-15 | Real refraction for Windows glass, fork of OpenGlass | Algorithm study only (DWM-side refraction). GPL code must not enter this MIT/Apache workspace. |
| `ALTaleX531/OpenGlass` | 832 | **GPL-3.0** | 2026-12-08 | "Aero Glass For Windows 10+" (DWM) | Milestone 4 research only. Not a dependency, no code copied. |

## Other Rust liquid-glass repositories found in the same search

| Repository | Stars | License | Last push | What it is | Decision |
|---|---|---|---|---|---|
| `MasterKPG/rust-glass` | 606 | Apache-2.0 | 2026-12-12 | GPU-rendered UI framework in Rust, Liquid Glass style, immediate-mode API | Reference for Rust GPU UI integration; license permits reuse with attribution if ever needed |
| `al1h3n/liquid-rust` | 36 | Apache-2.0 | 2026-11-14 | wgpu-based liquid glass library | Reference for the future wgpu backend |
| `cloakyard/glassloom` | 30 | MIT | 2026-12-23 | GPUI-based Rust UI framework with liquid glass (macOS/Win/Linux) | Reference |
| `GEORGEWWWU/Wacisland` | 50 | MIT | 2026-12-22 | Pure-Rust GPU-accelerated Dynamic Island for Windows (D3D11/Direct2D) | Reference for D3D11 window/composition practice |
| `AndrewQng/DynamicRust` | 152 | **GPL-3.0** | 2026-12-19 | Native Rust dynamic island app, multi-platform | Study only; GPL-3.0, no code |

## Conclusions

1. No Rust project in this survey offers a reusable MIT/Apache, Windows-native,
   public-API-only, real-time refracting glass engine. The closest items are
   either GPL DWM hooks, UI frameworks with glass styling, or unlicensed code.
   This confirms the project's niche: a permissively licensed optical core plus
   a public-API Windows runtime.
2. The only unlicensed repository (`han1548772930/liquid-glass`) and the GPL
   ones are quarantined: feature ideas only, no code, no copied shaders.
3. Re-check before any code reuse: the brief explicitly warns that stars, APIs
   and licenses change. Re-run the API query and read the LICENSE file of the
   specific commit before copying anything.