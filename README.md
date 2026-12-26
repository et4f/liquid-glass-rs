# liquid-glass-rs

[![CI](https://github.com/et4f/liquid-glass-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/et4f/liquid-glass-rs/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Platform](https://img.shields.io/badge/platform-Windows-0078D6.svg)](https://github.com/et4f/liquid-glass-rs)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-000000.svg?logo=rust)](Cargo.toml)

Real-time liquid glass for Windows in Rust. Refract a texture inside your app or place a glass panel over the desktop. The renderer combines a soft background with curved edges, colour dispersion and directional highlights.

> [!IMPORTANT]
> **AI-generated project · AI 生成项目**
>
> AI generated the implementation, tests and documentation. Review the code before integrating it, especially the unsafe Win32 and D3D11 calls and the desktop capture path. Passing tests cover specific configurations and do not guarantee compatibility with your hardware.
>
> 本项目的实现、测试和文档由 AI 生成。接入前请审阅原生接口和桌面捕获代码，并在目标设备上验证。当前版本为实验性实现，API 仍可能调整。

[Quick start](#quick-start) · [Tiny Notes](#showcase--tiny-notes) · [Architecture](docs/architecture.md) · [中文使用说明](#中文使用说明)

## Showcase · Tiny Notes

[**Tiny Notes · Liquid Glass 2.7.0**](https://github.com/et4f/tiny-notes/releases/tag/glass-v2.7.0) uses two `GlassControl::draw_batch` passes. The shell and buttons keep sharp refraction. The list, editor and menu use a softer backdrop. Text is drawn after the glass pass.

<p>
  <img src="docs/tiny-notes-light.png" width="340" alt="Tiny Notes in light mode, with a warm band of light refracted around the list">
  <img src="docs/tiny-notes-dark.png" width="340" alt="The same sample notes and backdrop with the dark material">
</p>

These images use synthetic notes and a fixed backdrop rendered by the Windows app. [View the material code](https://github.com/et4f/tiny-notes/blob/glass-v2.7.0/glass/src/glass/optics.rs) or open the offline comparison included with the application.

## Quick start

Use Windows 10 or 11, the Rust MSVC toolchain (1.85 or newer), Visual Studio C++ Build Tools and a Windows SDK. GPU examples require D3D11. Start with the in-app demo, which uses its own scene texture.

```powershell
git clone https://github.com/et4f/liquid-glass-rs.git
cd liquid-glass-rs
cargo run --locked -p liquidglass-overlay --bin inapp-demo
```

Press Esc to exit. For a desktop overlay, start a timed run on an interactive desktop.

```powershell
cargo run --locked -p liquidglass-overlay --bin liquidglass-overlay -- --seconds 8 --stats
```

For a Rust app in a sibling directory, add the local dependency under `[dependencies]`.

```toml
liquidglass-overlay = { path = "../liquid-glass-rs/crates/liquidglass-overlay", default-features = false }
```

```rust
use liquidglass_overlay::{GlassOverlay, Source};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut overlay = GlassOverlay::new(Source::dxgi())?;
    overlay.run_for(std::time::Duration::from_secs(8))?;
    Ok(())
}
```

See the [minimal example](crates/liquidglass-overlay/examples/one_liner.rs) for DXGI, WGC monitor and single-window sources. See the [in-app demo](crates/liquidglass-overlay/src/bin/inapp-demo.rs) to draw over an existing texture.

## Choose a layer

| Crate | Use it for |
| --- | --- |
| [liquidglass-core](crates/liquidglass-core) | Geometry, materials, animation and CPU reference images without Windows types |
| [liquidglass-d3d11](crates/liquidglass-d3d11) | In-app controls, shared blur regions, GPU timing and DirectComposition |
| [liquidglass-backdrop](crates/liquidglass-backdrop) | DXGI Desktop Duplication or Windows Graphics Capture (WGC) |
| [liquidglass-overlay](crates/liquidglass-overlay) | Desktop panels, DPI scaling, pacing, capture recovery and system preferences |

## Capture and display limits

- Desktop mode reads the selected display or window. In-app rendering can use only your own textures. The demo's `--shot` and `--dump-mirror` options save images, which may contain private content.
- Capture exclusion helps prevent feedback and can hide overlays from recording tools. Avoid `--no-exclude` with WGC monitor capture. Protected content, remote sessions and some drivers can limit capture.
- The library supports FP16 scRGB composition. Automated tests cover linear input and output. Physical HDR displays still need validation. Tiny Notes outputs SDR.
- Frame pacing depends on the host display, GPU and refresh-rate combination. See [measurements and test conditions](docs/performance.md) and [overlay options](docs/overlay-guide.md).

## 中文使用说明

这是一个面向 Windows 的 Rust 液态玻璃库。只给应用内按钮或卡片加玻璃时，可直接传入自己的纹理。需要折射桌面或指定窗口时，再选择 DXGI 或 WGC 捕获。先运行上面的 `inapp-demo`，按 Esc 退出。

[极简便签玻璃版](https://github.com/et4f/tiny-notes/tree/glass-v2.7.0/glass) 是实际接入示例。打开[发布包](https://github.com/et4f/tiny-notes/releases/tag/glass-v2.7.0)中的「材质展示.html」，可离线对比浅深色、五档磨砂和两版折射。展示图使用虚构便签。桌面捕获可能让悬浮窗在录屏中消失，导出截图前请先移除个人信息。

## Development

```powershell
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo doc --locked --workspace --no-deps
cargo build --locked --workspace --release
```

Some tests require an interactive Windows desktop. See the [test commands](docs/overlay-guide.md#commands-from-the-repository-root). When reporting a rendering issue, include the Windows build, GPU driver, display scale, capture source and a minimal example using synthetic data.

[Optics](docs/optical-model.md) · [Backends](docs/rendering-backends.md) · [Usage scenarios](docs/scenarios.md) · [API review](docs/api-review.md) · [Decisions](docs/decisions/) · [Roadmap](docs/roadmap.md) · [Changelog](CHANGELOG.md)

## License

Choose either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). See the [dependency review](docs/dependency-audit.md) for third-party components.
