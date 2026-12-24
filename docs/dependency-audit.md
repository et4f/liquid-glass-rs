# Dependency audit

- Date: 2026-12-23
- Tool: `cargo tree --workspace --format '{p}|{l}' -e normal,build`
- Toolchain: rustc / cargo 1.100.0 stable-x86_64-pc-windows-msvc

## Direct dependencies

| Crate | Version | License | Used by | Notes |
|---|---|---|---|---|
| `windows` | 0.101.0 | MIT OR Apache-2.0 | `liquidglass-d3d11`, `liquidglass-backdrop`, `liquidglass-overlay` | official Microsoft Rust bindings, generated from Win32 metadata. Cargo features enabled in the workspace root: `Win32_Foundation`, `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common`, `Win32_Graphics_DirectComposition`, `Win32_System_LibraryLoader`, `Win32_System_Performance`, `Win32_System_Threading`, `Win32_System_WindowsProgramming` (for `QueryInterruptTime`, WGC latency mapping), `Win32_UI_HiDpi` (incl. `GetDpiForMonitor`), `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Dwm`, `Win32_Graphics_Gdi` (monitor/cursor helpers), plus the WinRT set used by `liquidglass-backdrop::wgc` (`Foundation`, `Graphics`, `Graphics_Capture`, `Graphics_DirectX`, `Graphics_DirectX_Direct3D11`, `Win32_System_WinRT`, `Win32_System_WinRT_Direct3D11`, `Win32_System_WinRT_Graphics`, `Win32_System_WinRT_Graphics_Capture`). Adding the WGC fallback introduced **no new crates**, only more features of the same `windows` crate. The HDR output path (FP16 scRGB swap chain: `IDXGISwapChain3::SetColorSpace1`, `DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709`, `DXGI_FORMAT_R16G16B16A16_FLOAT`, `DestroyWindow`, `PostQuit`-free message pumping) and the `liquidglass_overlay` library API also added **no new crates and no new features**. |
| `png` | 0.17.16 | MIT OR Apache-2.0 | `liquidglass-core` (dev only), `liquidglass-overlay` optional feature `cli` (on by default, needed only by the `liquidglass-overlay` and `inapp-demo` binaries for `--shot` / `--dump-mirror`); library consumers can use `default-features = false` and never build it | PNG encode/decode for examples, golden tests, screenshots |

`liquidglass-core` has **no** runtime dependencies (`[dependencies]` is empty), so the
optics crate is platform-independent and audit-trivial.

## Transitive dependencies

| Family | Crates | License |
|---|---|---|
| `windows-*` | `windows-core`, `windows-link`, `windows-result`, `windows-strings`, `windows-collections`, `windows-future`, `windows-numerics`, `windows-reference`, `windows-implement`, `windows-interface`, `windows-threading`, `windows-time` | MIT OR Apache-2.0 |
| proc-macro | `proc-macro2` 1.0.107, `quote` 1.0.47, `syn` 2.0.119 | MIT OR Apache-2.0 |
| unicode | `unicode-ident` 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| png chain | `bitflags` 1.3.2 | MIT/Apache-2.0 |
| png chain | `crc32fast` 1.5.6, `fdeflate` 0.3.7, `flate2` 1.11.11, `cfg-if` 1.0.5 | MIT OR Apache-2.0 |
| png chain | `miniz_oxide` 0.8.9 / 0.9.1 | MIT OR Zlib OR Apache-2.0 |
| png chain | `adler2` 2.0.1 | 0BSD OR MIT OR Apache-2.0 |
| png chain | `simd-adler32` 0.3.10 | MIT |

## Findings

- No GPL, LGPL, AGPL, SSPL or other copyleft dependency anywhere in the graph.
- `unicode-ident` is the only dependency with an additional license term
  (Unicode-3.0, permissive, Unicode License). Compatible with MIT OR Apache-2.0.
- All licenses are compatible with the project's dual license `MIT OR Apache-2.0`.
- No third-party source code has been vendored or copied into this workspace.
  Reference repositories are listed in `docs/repo-survey.md`; GPL-3.0 and
  unlicensed repositories were studied only, never copied.

## Rules for future dependencies

1. Check the crate's `license` field and the actual LICENSE file; record version,
   license and reason here before adding it.
2. No GPL/LGPL/AGPL/SSPL in `liquidglass-core`, `liquidglass-render`, `liquidglass-sdk`.
   Research-only tools may live outside the workspace.
3. Prefer zero dependencies in `liquidglass-core`; platform crates stay behind the
   `liquidglass-d3d11` / `liquidglass-backdrop` boundary.
4. Re-run this audit at every milestone and before the first crates.io release.