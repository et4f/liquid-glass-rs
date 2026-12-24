//! One-line entry point demo.
//!
//! `GlassOverlay::new(source)?.run()` blocks until `WM_QUIT`; pick the backdrop with
//! the command-line argument:
//!
//! ```text
//! cargo run -p liquidglass-overlay --example one_liner -- dxgi
//! cargo run -p liquidglass-overlay --example one_liner -- wgc
//! cargo run -p liquidglass-overlay --example one_liner -- window:Notepad
//! ```
//!
//! Stop it with Ctrl+C or by closing the console.

use liquidglass_overlay::{GlassOverlay, Source};

fn main() -> windows::core::Result<()> {
    let source = match std::env::args().nth(1).as_deref() {
        Some("wgc") => Source::wgc_monitor(),
        Some(arg) if arg.starts_with("window:") => Source::wgc_window(&arg["window:".len()..]),
        _ => Source::dxgi(),
    };
    GlassOverlay::new(source)?.run()
}
