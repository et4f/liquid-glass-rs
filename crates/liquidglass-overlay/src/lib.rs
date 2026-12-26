#![warn(missing_docs)]
//! High-level entry point for a live liquid-glass overlay on the Windows desktop.
//!
//! ```no_run
//! use liquidglass_overlay::{GlassOverlay, Source};
//!
//! fn main() -> windows::core::Result<()> {
//!     // DXGI Desktop Duplication of output 0, regular material, 860x480 DIP panel
//!     // centred on the output, scaled by its DPI, excluded from capture.
//!     GlassOverlay::new(Source::dxgi())?.run()
//! }
//! ```
//!
//! Pick any backdrop with one constructor call:
//!
//! * [`Source::dxgi`] / [`Source::dxgi_output`] — DXGI Desktop Duplication of one output.
//! * [`Source::wgc_monitor`] / [`Source::wgc_monitor_output`] — Windows Graphics Capture of one monitor.
//! * [`Source::wgc_window`] / [`Source::wgc_hwnd`] — Windows Graphics Capture of one window.
//!
//! [`GlassOverlay::with_config`] exposes the material, panel geometry, scale, capture
//! exclusion, click-through, HDR output policy and frame pacing ([`Pacing`]:
//! on-demand by default; refresh-locked — one frame per display refresh by
//! waiting for the hosted output's vertical blank, with the swap chain's
//! frame-latency waitable object as fallback — while the panel moves or the host
//! animates it). The per-frame work is also
//! available step by step through [`GlassOverlay::pump`] (for a host-owned message
//! loop), with opt-in timing statistics ([`GlassOverlay::enable_stats`]) and
//! diagnostic screenshots ([`GlassOverlay::request_screenshot`]).
//!
//! What happens per frame: the backdrop source waits for the desktop to change and
//! copies the new pixels into a GPU mirror; the mirror is blurred into a
//! half-resolution chain; the glass shader refracts the blurred mirror inside the
//! panel shape and writes a premultiplied frame to a DirectComposition swap chain
//! (8-bit sRGB, or FP16 linear scRGB when HDR output is active). When the capture
//! is lost (display mode change, lock screen, desktop switch, captured window
//! closed) the source is recreated and the layout recomputed, so the panel comes
//! back on its own.

use std::time::{Duration, Instant};

use liquidglass_backdrop::wgc::WgcCapture;
use liquidglass_backdrop::{is_access_lost, DesktopCapture, Frame};
use liquidglass_core::RoundedRect;
use liquidglass_d3d11::overlay::pump_messages_tracked;
use liquidglass_d3d11::{
    backdrop_margin, read_texture_rgba8, read_texture_scrgb_f32, BackdropEncoding, Device,
    GlassParams, GlassRenderer, GpuTimer, HitRegion, OutputEncoding, Overlay, OverlayConfig,
};
use windows::core::{Error, BOOL};
use windows::Win32::Foundation::{E_FAIL, FALSE, HWND, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Direct3D11::{ID3D11ShaderResourceView, ID3D11Texture2D};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};

pub use liquidglass_backdrop::{list_outputs, OutputInfo};
pub use liquidglass_core::Material;

pub mod prefs;

use prefs::SystemPreferences;

/// Where the backdrop behind the glass comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// DXGI Desktop Duplication of one output (`output` = index from [`list_outputs`]).
    Dxgi {
        /// Output index as listed by [`list_outputs`].
        output: u32,
    },
    /// Windows Graphics Capture of one monitor.
    WgcMonitor {
        /// Output index as listed by [`list_outputs`].
        output: u32,
    },
    /// Windows Graphics Capture of the first visible top-level window (not owned by
    /// this process) whose title contains `title`, ASCII case-insensitive. The
    /// first such window is captured; if it closes, capture is lost and recovery
    /// looks for a matching window again.
    WgcWindow {
        /// Case-insensitive substring of the window title.
        title: String,
    },
    /// Windows Graphics Capture of a specific window handle.
    WgcHwnd {
        /// `HWND` of the window to capture.
        hwnd: isize,
    },
}

impl Default for Source {
    fn default() -> Self {
        Self::dxgi()
    }
}

impl Source {
    /// DXGI Desktop Duplication of output 0.
    pub fn dxgi() -> Self {
        Self::Dxgi { output: 0 }
    }

    /// DXGI Desktop Duplication of one output.
    pub fn dxgi_output(output: u32) -> Self {
        Self::Dxgi { output }
    }

    /// Windows Graphics Capture of monitor 0.
    pub fn wgc_monitor() -> Self {
        Self::WgcMonitor { output: 0 }
    }

    /// Windows Graphics Capture of one monitor.
    pub fn wgc_monitor_output(output: u32) -> Self {
        Self::WgcMonitor { output }
    }

    /// Windows Graphics Capture of a window found by title substring.
    pub fn wgc_window(title: impl Into<String>) -> Self {
        Self::WgcWindow {
            title: title.into(),
        }
    }

    /// Windows Graphics Capture of a window handle.
    pub fn wgc_hwnd(hwnd: HWND) -> Self {
        Self::WgcHwnd {
            hwnd: hwnd.0 as isize,
        }
    }

    /// Output index used for DXGI / WGC monitor capture (0 for window capture).
    pub fn output_index(&self) -> u32 {
        match self {
            Self::Dxgi { output } | Self::WgcMonitor { output } => *output,
            Self::WgcWindow { .. } | Self::WgcHwnd { .. } => 0,
        }
    }

    /// Human-readable description (used in logs).
    pub fn describe(&self) -> String {
        match self {
            Self::Dxgi { .. } => "DXGI Desktop Duplication".to_string(),
            Self::WgcMonitor { .. } => "Windows Graphics Capture (monitor)".to_string(),
            Self::WgcWindow { title } => format!("Windows Graphics Capture (window \"{title}\")"),
            Self::WgcHwnd { hwnd } => format!("Windows Graphics Capture (hwnd {hwnd:#x})"),
        }
    }
}

/// Panel geometry in device-independent pixels (96 dpi logical pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelSpec {
    /// Panel width in DIP. Default: 860.
    pub width: f32,
    /// Panel height in DIP. Default: 480.
    pub height: f32,
    /// Corner radius in DIP. Default: 44.
    pub radius: f32,
}

impl Default for PanelSpec {
    fn default() -> Self {
        Self {
            width: 860.0,
            height: 480.0,
            radius: 44.0,
        }
    }
}

/// When to compose on an FP16 linear scRGB swap chain (HDR output).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HdrOutput {
    /// FP16 scRGB when the captured output is HDR, 8-bit sRGB otherwise.
    #[default]
    Auto,
    /// Always 8-bit sRGB (highlights above 1.0 are clipped to SDR white).
    Off,
    /// Always FP16 scRGB, even when the backdrop is 8-bit and even on an SDR
    /// display (DWM converts). Useful for testing the HDR composition path.
    Force,
}

/// How frames are paced relative to the display refresh.
///
/// The default is [`Pacing::OnDemand`]: nothing is drawn while the desktop behind
/// the glass is still, which keeps CPU/GPU occupancy near zero. When the glass
/// itself is in motion (or the host animates material parameters) the glass should
/// keep a steady, display-synchronised rhythm instead — that is refresh-locked
/// pacing: `pump` waits for the vertical blank of the display hosting the window
/// (falling back to the swap chain's frame-latency waitable object when no output
/// matches) before rendering and presents one frame per display refresh
/// (`Present(1)` with maximum frame latency 1), independent of backdrop changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pacing {
    /// Draw only when the backdrop changed inside the glass, when the panel moved
    /// ([`GlassOverlay::move_panel_to`]), or when a frame is requested. Frames are
    /// still presented with vsync (`Present(1)`), but the rhythm follows the
    /// desktop, not the display. Lowest occupancy.
    #[default]
    OnDemand,
    /// Start refresh-locked and stay there until [`GlassOverlay::set_paced`]`(false)`
    /// (or a capture-loss recovery; the pacing state is kept across recovery).
    RefreshLocked,
    /// Refresh-locked while the panel is being moved (`move_panel_to`) or while
    /// [`GlassOverlay::keep_paced`] is active, falling back to [`Pacing::OnDemand`]
    /// after [`Config::pacing_idle`] without activity. An explicit
    /// [`GlassOverlay::set_paced`]`(true)` holds refresh-locked pacing until turned off.
    Adaptive,
}

/// Pacing state machine, independent of any GPU resource so it can be unit tested.
#[derive(Clone, Copy, Debug)]
struct PacingState {
    mode: Pacing,
    idle: Duration,
    active: bool,
    /// `None` = active indefinitely (or inactive); `Some(t)` = fall back at `t`.
    until: Option<Instant>,
}

impl PacingState {
    fn new(mode: Pacing, idle: Duration) -> Self {
        Self {
            mode,
            idle,
            active: mode == Pacing::RefreshLocked,
            until: None,
        }
    }

    /// Fall back to on-demand once the idle window has elapsed.
    fn expire(&mut self, now: Instant) {
        if self.active {
            if let Some(t) = self.until {
                if now >= t {
                    self.active = false;
                    self.until = None;
                }
            }
        }
    }

    /// The panel moved: in adaptive mode keep (or start) refresh-locked pacing for
    /// one idle window from now. An explicit indefinite `set_paced(true)` is left
    /// alone, and the other modes do not react to movement.
    fn on_move(&mut self, now: Instant) {
        if self.mode == Pacing::Adaptive {
            self.keep(now, self.idle);
        }
    }

    /// Explicit request to keep refresh-locked pacing for at least `duration`.
    fn keep(&mut self, now: Instant, duration: Duration) {
        if self.active && self.until.is_none() {
            return; // Already locked indefinitely.
        }
        self.active = true;
        // A shorter hold or a drag must not truncate an existing animation.
        self.until = now
            .checked_add(duration)
            .map(|end| self.until.map_or(end, |old| old.max(end)));
    }

    /// Explicit on/off; overrides any idle deadline.
    fn set(&mut self, active: bool) {
        self.active = active;
        self.until = None;
    }

    fn is_active(&self) -> bool {
        self.active
    }
}

/// Configuration of a [`GlassOverlay`]. [`Config::new`] sets sensible defaults; use
/// struct update syntax to change fields.
#[derive(Clone, Debug)]
pub struct Config {
    /// Backdrop source (DXGI or WGC). Default: DXGI output 0.
    pub source: Source,
    /// Base 1x material; scaled by the display scale before use. Default: `Material::regular()`.
    pub material: Material,
    /// Panel size in DIP; multiplied by the display scale. Default: 860x480, radius 44.
    pub panel: PanelSpec,
    /// Physical pixels per 96-dpi DIP. `None` = follow the DPI of the output that
    /// hosts the captured target. Clamped to 0.25..=8.
    pub scale: Option<f32>,
    /// Hide the overlay from screen capture (`WDA_EXCLUDEFROMCAPTURE`) so the glass
    /// never shows up in its own backdrop. Default: true. Window capture does not
    /// need it.
    pub exclude_from_capture: bool,
    /// Let mouse input fall through to the windows below. Default: false.
    pub click_through: bool,
    /// HDR composition policy. Default: [`HdrOutput::Auto`].
    pub hdr_output: HdrOutput,
    /// Frame pacing relative to the display refresh. Default: [`Pacing::OnDemand`].
    pub pacing: Pacing,
    /// Idle window of [`Pacing::Adaptive`]: refresh-locked pacing falls back to
    /// on-demand this long after the last `move_panel_to` / `keep_paced`. Default: 500 ms.
    pub pacing_idle: Duration,
    /// Follow the Windows accessibility / appearance preferences
    /// ([`prefs::SystemPreferences`]): when transparency effects are off or high
    /// contrast is on, draw the panel as an opaque solid fill (high contrast uses
    /// the system window colour and drops the shadow) instead of live glass; when
    /// animations are off, [`Pacing::Adaptive`] does not stay refresh-locked after
    /// a move. Preferences are re-read on `WM_SETTINGCHANGE` / `WM_THEMECHANGED`.
    /// Set to `false` to always draw live glass (the CLI's
    /// `--ignore-system-prefs`). Default: true.
    pub respect_system_preferences: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            source: Source::default(),
            material: Material::regular(),
            panel: PanelSpec::default(),
            scale: None,
            exclude_from_capture: true,
            click_through: false,
            hdr_output: HdrOutput::Auto,
            pacing: Pacing::OnDemand,
            pacing_idle: Duration::from_millis(500),
            respect_system_preferences: true,
        }
    }
}

impl Config {
    /// Defaults (regular material, 860x480 panel, capture exclusion on, HDR auto)
    /// with the given backdrop source.
    pub fn new(source: Source) -> Self {
        Self {
            source,
            ..Default::default()
        }
    }
}

/// Geometry and format state of the running overlay ([`GlassOverlay::info`]).
#[derive(Clone, Debug)]
pub struct LayoutInfo {
    /// Physical pixels per 96-dpi DIP currently used for panel and material.
    pub scale: f32,
    /// Effective DPI of the output that hosts the captured target.
    pub output_dpi: u32,
    /// Overlay window position in desktop pixels (x).
    pub x: i32,
    /// Overlay window position in desktop pixels (y).
    pub y: i32,
    /// Overlay window width in physical pixels.
    pub window_width: i32,
    /// Overlay window height in physical pixels.
    pub window_height: i32,
    /// Glass panel width in physical pixels (window minus shadow margin).
    pub panel_width: i32,
    /// Glass panel height in physical pixels (window minus shadow margin).
    pub panel_height: i32,
    /// Desktop rectangle of the captured output / window.
    pub output_rect: RECT,
    /// Size of the captured pixels (mirror texture).
    pub capture_size: (u32, u32),
    /// True when the backdrop is linear scRGB FP16 (HDR desktop).
    pub backdrop_hdr: bool,
    /// True when the composition swap chain is FP16 linear scRGB (HDR output).
    pub hdr_output: bool,
}

/// Result of one [`GlassOverlay::pump`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepKind {
    /// Nothing needed to be presented on this tick.
    #[default]
    Idle,
    /// A glass frame was drawn and presented.
    Rendered,
    /// The capture delivered a frame that was only our own overlay echoed back.
    Echo,
    /// Capture was lost and has been recreated (layout recomputed, panel moved).
    Recovered,
    /// Capture recovery could not finish before the run deadline.
    RecoveryFailed,
    /// `WM_QUIT` was received.
    Quit,
}

/// What one [`GlassOverlay::pump`] call did, with per-frame timings when statistics
/// are enabled.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    /// What the tick did.
    pub kind: StepKind,
    /// True when this tick received a changed backdrop frame (even if the change
    /// did not touch the glass, so nothing was rendered).
    pub changed: bool,
    /// Time waited for the hosted display's vertical blank (or the fallback
    /// frame-latency waitable) before rendering (ms): only set on refresh-locked
    /// paced frames, `None` otherwise.
    pub wait_ms: Option<f32>,
    /// CPU time from the start of the render phase (after `acquire`, and after the
    /// display-clock wait in paced mode) to the end of the draw (ms).
    pub draw_ms: Option<f32>,
    /// Duration of the `Present` call (ms).
    pub present_ms: Option<f32>,
    /// Captured frame timestamp -> `Present` return (ms), end-to-end capture latency.
    pub capture_latency_ms: Option<f32>,
}

impl Step {
    fn new(kind: StepKind) -> Self {
        Self {
            kind,
            changed: false,
            wait_ms: None,
            draw_ms: None,
            present_ms: None,
            capture_latency_ms: None,
        }
    }
}

/// Timing samples collected when statistics are enabled
/// ([`GlassOverlay::enable_stats`]); see [`Stats::report`].
#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Time waited for the hosted display's vertical blank (or the fallback
    /// frame-latency waitable) before rendering (ms), per refresh-locked paced
    /// frame. This is the vsync wait: rendering and the GPU timestamps only start
    /// after it.
    pub wait_ms: Vec<f32>,
    /// CPU time from the start of the render phase (after `acquire`, and after the
    /// display-clock wait in paced mode) to the end of the draw (ms), per rendered
    /// frame.
    pub draw_ms: Vec<f32>,
    /// Duration of the `Present` call (ms), per rendered frame.
    pub present_ms: Vec<f32>,
    /// Frame timestamp -> `Present` return (ms), per rendered frame with a timestamp.
    pub capture_latency_ms: Vec<f32>,
    /// Interval between consecutive rendered frames (ms).
    pub present_gaps_ms: Vec<f32>,
    /// GPU blur-chain time (ms) from D3D11 timestamp queries.
    pub gpu_blur_ms: Vec<f32>,
    /// GPU glass-pass time (ms) from D3D11 timestamp queries.
    pub gpu_glass_ms: Vec<f32>,
}

/// P50 / P95 / P99 of a sample list (does not modify the input). Empty -> zeros.
pub fn percentiles(samples: &[f32]) -> (f32, f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut v = samples.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let at = |q: f32| v[((v.len() - 1) as f32 * q).round() as usize];
    (at(0.50), at(0.95), at(0.99))
}

impl Stats {
    /// Drop all recorded samples (counters are kept).
    pub fn clear(&mut self) {
        self.wait_ms.clear();
        self.draw_ms.clear();
        self.present_ms.clear();
        self.capture_latency_ms.clear();
        self.present_gaps_ms.clear();
        self.gpu_blur_ms.clear();
        self.gpu_glass_ms.clear();
    }

    /// Human-readable percentile report, one line per group (empty when no samples).
    pub fn report(&self) -> String {
        let mut out = String::new();
        if !self.wait_ms.is_empty() {
            let (w50, w95, w99) = percentiles(&self.wait_ms);
            out.push_str(&format!(
                "swapchain frame-slot wait, paced frames (ms): p50 {w50:.2} p95 {w95:.2} p99 {w99:.2} (n={})\n",
                self.wait_ms.len()
            ));
        }
        if !self.draw_ms.is_empty() || !self.present_ms.is_empty() {
            let (d50, d95, d99) = percentiles(&self.draw_ms);
            let (p50, p95, p99) = percentiles(&self.present_ms);
            out.push_str(&format!(
                "cpu per rendered frame (ms): render start->draw end p50 {d50:.2} p95 {d95:.2} p99 {d99:.2}; Present call p50 {p50:.2} p95 {p95:.2} p99 {p99:.2} (n={})\n",
                self.draw_ms.len()
            ));
        }
        if !self.capture_latency_ms.is_empty() {
            let (c50, c95, c99) = percentiles(&self.capture_latency_ms);
            out.push_str(&format!(
                "capture->present latency, frame timestamp to Present return (ms): p50 {c50:.1} p95 {c95:.1} p99 {c99:.1} (n={})\n",
                self.capture_latency_ms.len()
            ));
        }
        if !self.present_gaps_ms.is_empty() {
            let mean = self.present_gaps_ms.iter().sum::<f32>() / self.present_gaps_ms.len() as f32;
            let (g50, g95, g99) = percentiles(&self.present_gaps_ms);
            out.push_str(&format!(
                "present cadence over rendered frames: interval p50 {g50:.2} p95 {g95:.2} p99 {g99:.2} ms, mean {mean:.2} ms (~{:.1} fps, n={})\n",
                1000.0 / mean.max(1e-3),
                self.present_gaps_ms.len()
            ));
        }
        if !self.gpu_blur_ms.is_empty() && self.gpu_blur_ms.len() == self.gpu_glass_ms.len() {
            let total: Vec<f32> = self
                .gpu_blur_ms
                .iter()
                .zip(&self.gpu_glass_ms)
                .map(|(a, b)| a + b)
                .collect();
            let (b50, b95, b99) = percentiles(&self.gpu_blur_ms);
            let (g50, g95, g99) = percentiles(&self.gpu_glass_ms);
            let (t50, t95, t99) = percentiles(&total);
            out.push_str(&format!(
                "gpu per rendered frame (ms, D3D11 timestamps): blur p50 {b50:.2} p95 {b95:.2} p99 {b99:.2}; glass p50 {g50:.2} p95 {g95:.2} p99 {g99:.2}; total p50 {t50:.2} p95 {t95:.2} p99 {t99:.2} (n={})\n",
                total.len()
            ));
        }
        out
    }
}

/// Backdrop source: DXGI Desktop Duplication or Windows Graphics Capture.
enum CapturedSource {
    Dxgi(DesktopCapture),
    Wgc(WgcCapture),
}

impl CapturedSource {
    fn open(device: &Device, spec: &Source, verify_ignored: bool) -> windows::core::Result<Self> {
        match spec {
            Source::Dxgi { output } => {
                let mut capture = DesktopCapture::new(&device.device, &device.context, *output)?;
                // The overlay is hidden from capture, so the duplicated surface holds
                // the real desktop below it: compare ignored rects instead of dropping
                // changes underneath the overlay.
                capture.set_verify_ignored_changes(verify_ignored);
                // Other capture-excluded windows (a second glass overlay) also show
                // up as dirty rects without changing any captured pixel; verify
                // those too so overlapping overlays do not redraw each other.
                capture.set_verify_all_changes(verify_ignored);
                Ok(Self::Dxgi(capture))
            }
            Source::WgcMonitor { output } => Ok(Self::Wgc(WgcCapture::new(
                &device.device,
                &device.context,
                *output,
            )?)),
            Source::WgcWindow { title } => {
                // Silent on failure: recovery retries this every 250 ms.
                let hwnd = find_window_by_title(title).ok_or_else(|| Error::from(E_FAIL))?;
                Ok(Self::Wgc(WgcCapture::new_for_window(
                    &device.device,
                    &device.context,
                    hwnd,
                )?))
            }
            Source::WgcHwnd { hwnd } => Ok(Self::Wgc(WgcCapture::new_for_window(
                &device.device,
                &device.context,
                HWND(*hwnd as *mut core::ffi::c_void),
            )?)),
        }
    }

    fn is_hdr(&self) -> bool {
        match self {
            Self::Dxgi(c) => c.is_hdr(),
            Self::Wgc(c) => c.is_hdr(),
        }
    }

    fn size(&self) -> (u32, u32) {
        match self {
            Self::Dxgi(c) => c.size(),
            Self::Wgc(c) => c.size(),
        }
    }

    fn output_rect(&self) -> RECT {
        match self {
            Self::Dxgi(c) => c.output_rect(),
            Self::Wgc(c) => c.output_rect(),
        }
    }

    fn srv(&self) -> &ID3D11ShaderResourceView {
        match self {
            Self::Dxgi(c) => c.srv(),
            Self::Wgc(c) => c.srv(),
        }
    }

    fn mirror(&self) -> &ID3D11Texture2D {
        match self {
            Self::Dxgi(c) => c.mirror(),
            Self::Wgc(c) => c.mirror(),
        }
    }

    /// QPC timestamp of the last acquired frame (DXGI LastPresentTime, or WGC
    /// SystemRelativeTime mapped to QPC); 0 when no timestamp is available.
    fn last_present_time(&self) -> i64 {
        match self {
            Self::Dxgi(c) => c.last_present_time(),
            Self::Wgc(c) => c.last_present_time(),
        }
    }

    fn acquire(&mut self, timeout_ms: u32, ignore: &[RECT]) -> windows::core::Result<Frame> {
        match self {
            Self::Dxgi(c) => c.acquire(timeout_ms, ignore),
            Self::Wgc(c) => c.acquire(timeout_ms, ignore),
        }
    }

    fn last_copied(&self) -> &[RECT] {
        match self {
            Self::Dxgi(c) => c.last_copied(),
            Self::Wgc(c) => c.last_copied(),
        }
    }

    fn last_dirty(&self) -> &[RECT] {
        match self {
            Self::Dxgi(c) => c.last_dirty(),
            Self::Wgc(c) => c.last_dirty(),
        }
    }

    fn moves_len(&self) -> usize {
        match self {
            Self::Dxgi(c) => c.last_moves().len(),
            Self::Wgc(_) => 0,
        }
    }

    fn pointer_rect(&self) -> Option<RECT> {
        match self {
            Self::Dxgi(c) => c.pointer_rect(),
            Self::Wgc(c) => c.pointer_rect(),
        }
    }

    fn skipped_rects(&self) -> u32 {
        match self {
            Self::Dxgi(c) => c.skipped_rects(),
            Self::Wgc(_) => 0,
        }
    }
}

struct WindowSearch {
    needle: String,
    pid: u32,
    found: Option<HWND>,
}

/// Find the first visible top-level window (not owned by this process) whose title
/// contains `needle`, ASCII case-insensitive.
fn find_window_by_title(needle: &str) -> Option<HWND> {
    let needle = needle.to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let mut search = WindowSearch {
        needle,
        pid: unsafe { GetCurrentProcessId() },
        found: None,
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_window_proc),
            LPARAM(&mut search as *mut WindowSearch as isize),
        )
    };
    search.found
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut WindowSearch) };
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return TRUE;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == search.pid {
        return TRUE;
    }
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return TRUE;
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        return TRUE;
    }
    let title = String::from_utf16_lossy(&buf[..n as usize]).to_lowercase();
    if title.contains(&search.needle) {
        search.found = Some(hwnd);
        return FALSE;
    }
    TRUE
}

fn rect_center(r: RECT) -> (i32, i32) {
    ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

fn rect_contains(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Overlay position, shader uniforms and blur ROI for one output rectangle.
/// Recomputed when the capture is recovered (the output may have changed size).
struct Layout {
    x: i32,
    y: i32,
    win_w: i32,
    win_h: i32,
    glass_w: i32,
    glass_h: i32,
    /// Rounded glass panel in window-local pixels; mouse input outside it (shadow
    /// margin, outside the rounded corners) passes through to the windows below.
    hit_region: HitRegion,
    blur: f32,
    params: GlassParams,
    overlay_rect: RECT,
    roi: [u32; 4],
    roi_i: [i32; 4],
}

/// `base` is the 1x material; `scale` is the display scale factor (physical px per
/// 96 dpi DIP), so the panel keeps the same logical size on every monitor.
fn compute_layout(
    base: &Material,
    panel: &PanelSpec,
    scale: f32,
    out: RECT,
    cap_w: u32,
    cap_h: u32,
) -> Layout {
    compute_layout_at(base, panel, scale, out, cap_w, cap_h, None)
}

/// Like [`compute_layout`], but `pos` pins the window's top-left corner in desktop
/// physical pixels instead of centring it on the output.
fn compute_layout_at(
    base: &Material,
    panel: &PanelSpec,
    scale: f32,
    out: RECT,
    cap_w: u32,
    cap_h: u32,
    pos: Option<(i32, i32)>,
) -> Layout {
    let material = base.scaled(scale);
    let glass_w = (panel.width * scale).round() as i32;
    let glass_h = (panel.height * scale).round() as i32;
    let radius = (panel.radius * scale)
        .max(0.0)
        .min(glass_w.min(glass_h) as f32 * 0.5);
    // Panel size in physical pixels; the window adds room for the shadow.
    let [dx, dy] = material.shadow_offset;
    let margin = (material.shadow_blur * 2.5 + dx.abs().max(dy.abs())).ceil() as i32 + 2;
    let win_w = glass_w + 2 * margin;
    let win_h = glass_h + 2 * margin;
    let (x, y) = pos.unwrap_or_else(|| {
        (
            out.left + ((out.right - out.left) - win_w) / 2,
            out.top + ((out.bottom - out.top) - win_h) / 2,
        )
    });

    let shape = RoundedRect {
        cx: win_w as f32 / 2.0,
        cy: win_h as f32 / 2.0,
        hw: glass_w as f32 / 2.0,
        hh: glass_h as f32 / 2.0,
        r: radius,
    };
    // The panel is centred in the window; the rest is the shadow margin. Hit-testing
    // uses this rounded rectangle so clicks on the transparent margin / corners go
    // to whatever window is underneath the glass.
    let hit_region = HitRegion {
        x: margin as f32,
        y: margin as f32,
        width: glass_w as f32,
        height: glass_h as f32,
        radius,
    };
    let params = GlassParams::new(
        &material,
        [(x - out.left) as f32, (y - out.top) as f32],
        shape,
        [cap_w as f32, cap_h as f32],
    );
    // Our own window in mirror (output-local) coordinates: changes confined to it are echoes.
    let overlay_rect = RECT {
        left: x - out.left,
        top: y - out.top,
        right: x - out.left + win_w,
        bottom: y - out.top + win_h,
    };
    // Blur ROI: window rect in mirror coordinates, padded for refraction + blur reach.
    let pad = backdrop_margin(&material) as i32;
    let l = (x - out.left - pad).clamp(0, cap_w as i32) as u32;
    let t = (y - out.top - pad).clamp(0, cap_h as i32) as u32;
    let r = (x - out.left + win_w + pad).clamp(0, cap_w as i32) as u32;
    let b = (y - out.top + win_h + pad).clamp(0, cap_h as i32) as u32;
    Layout {
        x,
        y,
        win_w,
        win_h,
        glass_w,
        glass_h,
        hit_region,
        blur: material.blur,
        params,
        overlay_rect,
        roi: [l, t, r, b],
        roi_i: [l as i32, t as i32, r as i32, b as i32],
    }
}

/// Apply the system-preference appearance to the user's base material: unchanged
/// for normal live glass, otherwise a solid-fill fallback colour (linear RGB) and,
/// under high contrast, no drop shadow.
fn effective_appearance(
    base: &Material,
    prefs: SystemPreferences,
    respect: bool,
) -> (Material, Option<[f32; 3]>) {
    if !respect || !prefs.reduced_transparency() {
        return (*base, None);
    }
    let mut m = *base;
    if prefs.high_contrast {
        m.shadow_alpha = 0.0;
    }
    (m, Some(prefs.solid_panel_linear()))
}

/// Write the solid-fill fallback into the layout's shader parameters.
fn apply_solid(layout: &mut Layout, solid: Option<[f32; 3]>) {
    layout.params.p7 = match solid {
        Some(c) => [c[0], c[1], c[2], 1.0],
        None => [0.0; 4],
    };
}

/// Set per-monitor DPI awareness v2 for the process (best effort; a no-op error if
/// the process already has a different awareness). [`GlassOverlay::with_config`]
/// calls this, and standalone code that only uses [`list_outputs`] should call it
/// first so that output rectangles and DPI are reported in real pixels.
pub fn set_dpi_awareness() {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

fn wants_hdr_output(policy: HdrOutput, backdrop_hdr: bool) -> bool {
    match policy {
        HdrOutput::Auto => backdrop_hdr,
        HdrOutput::Off => false,
        HdrOutput::Force => true,
    }
}

fn encodings(backdrop_hdr: bool, hdr_out: bool) -> (BackdropEncoding, OutputEncoding) {
    let backdrop = if backdrop_hdr {
        BackdropEncoding::Linear
    } else {
        BackdropEncoding::Srgb
    };
    let output = if hdr_out {
        OutputEncoding::Scrgb
    } else {
        OutputEncoding::Srgb
    };
    (backdrop, output)
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Convert a premultiplied linear scRGB FP16 image to premultiplied 8-bit sRGB RGBA
/// (what the 8-bit composition path would show, with highlights clipped at SDR white).
fn scrgb_to_sdr_rgba8(w: u32, h: u32, px: &[f32]) -> (u32, u32, Vec<u8>) {
    let n = (w as usize) * (h as usize);
    let mut out = vec![0u8; n * 4];
    for i in 0..n {
        let a = px[i * 4 + 3].clamp(0.0, 1.0);
        let inv = if a > 1e-4 { 1.0 / a } else { 0.0 };
        for c in 0..3 {
            let straight = (px[i * 4 + c].max(0.0)) * inv;
            let s = linear_to_srgb(straight);
            out[i * 4 + c] = (s * a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        out[i * 4 + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    (w, h, out)
}

/// A live liquid-glass panel floating above the Windows desktop.
///
/// Owns the D3D11 device, the backdrop capture, the blur/glass renderer and the
/// composition overlay window. See the module docs for the one-line entry.
pub struct GlassOverlay {
    device: Device,
    overlay: Overlay,
    renderer: GlassRenderer,
    /// `None` only while the capture is being recovered.
    source: Option<CapturedSource>,
    source_spec: Source,
    /// Material as requested by the user (before system-preference fallback).
    base_material: Material,
    /// Material currently in effect (possibly with shadow removed for high contrast).
    material: Material,
    /// Solid fill colour (linear RGB) when reduced transparency is in effect.
    solid: Option<[f32; 3]>,
    /// Last queried system preferences.
    prefs: SystemPreferences,
    respect_system_preferences: bool,
    panel: PanelSpec,
    scale: f32,
    output_dpi: u32,
    hdr_output_policy: HdrOutput,
    hdr_out: bool,
    exclude_from_capture: bool,
    /// Refresh pacing state (mode from [`Config::pacing`], current activity, deadline).
    pacing: PacingState,
    capture_size: (u32, u32),
    /// (backdrop encoding, output encoding) the renderer and overlay were built for.
    encodings: (BackdropEncoding, OutputEncoding),
    layout: Layout,
    /// Window top-left (desktop physical px) when pinned by [`GlassOverlay::move_panel_to`];
    /// `None` = centred on the captured output.
    panel_pos: Option<(i32, i32)>,
    /// Window top-left waiting to be applied together with the frame drawn for it.
    /// `move_panel_to` only records the target here; `pump` moves the window right
    /// before presenting the frame rendered for the new position (or at the end of
    /// the tick when no frame is drawn), so the window position and the pixels
    /// shown never disagree — moving the window earlier would show the previous
    /// frame, rendered for the old position, at the new position and make a dragged
    /// panel visibly shake.
    pending_move: Option<(i32, i32)>,
    /// Overlay window rect (captured-output coordinates) that is currently on
    /// screen; kept alongside `pending_move` so the capture echo filter ignores the
    /// old position as well while a move is pending.
    applied_overlay_rect: RECT,
    ignore: Vec<RECT>,
    need_render: bool,
    /// The blur ROI and glass parameters moved (`move_panel_to`) since the last blur;
    /// the blur chain is re-run just before the next draw.
    need_blur: bool,
    // Lifetime frame counters cannot tell us whether a replacement mirror is ready.
    backdrop_ready: bool,
    retry_at: Option<Instant>,
    capture_rect: RECT,
    render_enabled: bool,
    frames_changed: u32,
    frames_echo: u32,
    frames_rendered: u32,
    recoveries: u32,
    force_lost: bool,
    deadline: Option<Instant>,
    qpf: i64,
    frame_qpc: i64,
    t_after_acquire: Instant,
    stats_enabled: bool,
    stats: Stats,
    gpu: Option<GpuTimer>,
    last_present_at: Option<Instant>,
    screenshot_requested: bool,
    screenshot: Option<(u32, u32, Vec<u8>)>,
}

impl GlassOverlay {
    /// Create the overlay for `source` with default configuration: regular
    /// material, 860x480 DIP panel centred on the captured output, scale from its
    /// DPI, capture-excluded, HDR output automatic.
    pub fn new(source: Source) -> windows::core::Result<Self> {
        Self::with_config(Config::new(source))
    }

    /// Create the overlay with full configuration ([`Config`]).
    ///
    /// Sets per-monitor DPI awareness v2 for the process (best effort; ignored if
    /// already set differently), creates the D3D11 device, opens the backdrop
    /// source and creates the overlay window.
    pub fn with_config(config: Config) -> windows::core::Result<Self> {
        // Work in physical pixels everywhere.
        set_dpi_awareness();
        let device = Device::new()?;
        let outputs = list_outputs(&device.device).unwrap_or_default();
        let source = CapturedSource::open(&device, &config.source, config.exclude_from_capture)?;
        let capture_size = source.size();
        let out = source.output_rect();
        // Panel scale: physical pixels per 96-dpi logical pixel. Default follows the
        // DPI of the output that hosts the captured target, so the panel keeps the
        // same logical size on 100 %, 150 %, 200 % ... monitors.
        let (cx, cy) = rect_center(out);
        let host = outputs
            .iter()
            .find(|o| rect_contains(o.desktop_rect, cx, cy));
        let output_dpi = host.map(|o| o.dpi).unwrap_or(96);
        let scale = config
            .scale
            .unwrap_or(output_dpi as f32 / 96.0)
            .clamp(0.25, 8.0);
        let backdrop_hdr = source.is_hdr();
        let hdr_out = wants_hdr_output(config.hdr_output, backdrop_hdr);
        let encs = encodings(backdrop_hdr, hdr_out);
        let renderer = GlassRenderer::new_with_encodings(
            &device.device,
            capture_size.0,
            capture_size.1,
            encs.0,
            encs.1,
        )?;
        let prefs = if config.respect_system_preferences {
            SystemPreferences::query()
        } else {
            SystemPreferences::default()
        };
        let (material, solid) =
            effective_appearance(&config.material, prefs, config.respect_system_preferences);
        let mut layout = compute_layout(
            &material,
            &config.panel,
            scale,
            out,
            capture_size.0,
            capture_size.1,
        );
        apply_solid(&mut layout, solid);
        let overlay = Overlay::new_with(
            &device.device,
            layout.x,
            layout.y,
            layout.win_w as u32,
            layout.win_h as u32,
            &OverlayConfig {
                exclude_from_capture: config.exclude_from_capture,
                hdr: hdr_out,
                click_through: config.click_through,
                hit_region: Some(layout.hit_region),
            },
        )?;
        let mut qpf = 0i64;
        let _ = unsafe { QueryPerformanceFrequency(&mut qpf) };
        let applied_overlay_rect = layout.overlay_rect;
        Ok(Self {
            device,
            overlay,
            renderer,
            source: Some(source),
            source_spec: config.source,
            base_material: config.material,
            material,
            solid,
            prefs,
            respect_system_preferences: config.respect_system_preferences,
            panel: config.panel,
            scale,
            output_dpi,
            hdr_output_policy: config.hdr_output,
            hdr_out,
            exclude_from_capture: config.exclude_from_capture,
            pacing: PacingState::new(config.pacing, config.pacing_idle),
            capture_size,
            encodings: encs,
            layout,
            panel_pos: None,
            pending_move: None,
            applied_overlay_rect,
            ignore: Vec::with_capacity(2),
            need_render: solid.is_some(),
            need_blur: false,
            backdrop_ready: false,
            retry_at: None,
            capture_rect: out,
            render_enabled: true,
            frames_changed: 0,
            frames_echo: 0,
            frames_rendered: 0,
            recoveries: 0,
            force_lost: false,
            deadline: None,
            qpf,
            frame_qpc: 0,
            t_after_acquire: Instant::now(),
            stats_enabled: false,
            stats: Stats::default(),
            gpu: None,
            last_present_at: None,
            screenshot_requested: false,
            screenshot: None,
        })
    }

    /// Run until `WM_QUIT` (blocking). This is the one-line entry point:
    /// `GlassOverlay::new(Source::dxgi())?.run()?`.
    pub fn run(&mut self) -> windows::core::Result<()> {
        loop {
            if self.pump(16)?.kind == StepKind::Quit {
                return Ok(());
            }
        }
    }

    /// Run for `duration` (or until `WM_QUIT` / recovery deadline), pumping messages
    /// and presenting frames in between.
    pub fn run_for(&mut self, duration: Duration) -> windows::core::Result<()> {
        let end = Instant::now() + duration;
        self.deadline = Some(end);
        let mut result = Ok(());
        while Instant::now() < end {
            match self.pump(16) {
                Ok(step) if matches!(step.kind, StepKind::Quit | StepKind::RecoveryFailed) => break,
                Ok(_) => {}
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        self.deadline = None;
        result
    }

    /// Advance the overlay by one step: pump window messages, acquire a backdrop
    /// frame, blur/redraw/present if needed, and recover the capture if it was lost.
    ///
    /// In the default on-demand pacing this blocks at most about `timeout_ms`
    /// waiting for a backdrop change. In refresh-locked pacing (see [`Pacing`],
    /// [`GlassOverlay::set_paced`], [`GlassOverlay::keep_paced`]) the backdrop
    /// acquire is non-blocking, `pump` waits for the hosted display's vertical
    /// blank (falling back to the swap chain's frame-latency waitable, normally
    /// about one display refresh) and presents a frame, so calling it in a loop
    /// yields a refresh-aligned frame rhythm independent of desktop changes; the
    /// wait is reported in [`Step::wait_ms`].
    ///
    /// After capture loss each call attempts to reopen at most once. Between
    /// attempts (250 ms apart) this returns [`StepKind::Idle`], waiting up to
    /// `timeout_ms`. A missing window cannot trap the host in a retry loop.
    ///
    /// Use this when the host owns the message loop or needs per-frame control;
    /// [`GlassOverlay::run`] and [`GlassOverlay::run_for`] are loops around it.
    pub fn pump(&mut self, timeout_ms: u32) -> windows::core::Result<Step> {
        let (alive, settings_changed) = pump_messages_tracked();
        if !alive {
            return Ok(Step::new(StepKind::Quit));
        }
        if settings_changed {
            self.refresh_system_preferences();
        }
        // Adaptive pacing: fall back to on-demand after the idle window.
        self.pacing.expire(Instant::now());
        let paced = self.pacing.is_active();
        // Reset the per-frame capture timestamp; only a frame acquired below sets it.
        self.frame_qpc = 0;
        let mut step = Step::new(StepKind::Idle);
        let mut lost = std::mem::take(&mut self.force_lost) || self.source.is_none();
        if !lost {
            if let Some(source) = self.source.as_mut() {
                self.ignore.clear();
                self.ignore.push(self.layout.overlay_rect);
                if self.pending_move.is_some() {
                    // The window has not moved to the new layout yet; ignore the
                    // position it is still at as well (matters with capture exclusion
                    // off, where the overlay can appear in its own mirror).
                    self.ignore.push(self.applied_overlay_rect);
                }
                if let Some(p) = source.pointer_rect() {
                    self.ignore.push(p);
                }
                // Paced frames wait for the display refresh below, and a pending
                // move already knows a frame must be drawn, so the backdrop acquire
                // must not block first.
                let drawable = self.backdrop_ready || self.solid.is_some();
                let acquire_timeout = if self.pending_move.is_some()
                    || (self.render_enabled && drawable && (paced || self.need_render))
                {
                    0
                } else {
                    timeout_ms
                };
                match source.acquire(acquire_timeout, &self.ignore) {
                    Ok(Frame::Changed) => {
                        step.changed = true;
                        self.frames_changed += 1;
                        self.backdrop_ready = true;
                        self.t_after_acquire = Instant::now();
                        self.frame_qpc = source.last_present_time();
                        // Only re-blur and redraw when a real change touches the glass backdrop.
                        // Changes elsewhere were still copied into the mirror, so the next
                        // relevant frame already sees them. The blur itself runs in the render
                        // phase below, so it is submitted together with the glass pass.
                        let roi = self.layout.roi_i;
                        let touches = source.last_copied().iter().any(|r| {
                            r.left < roi[2]
                                && r.right > roi[0]
                                && r.top < roi[3]
                                && r.bottom > roi[1]
                        });
                        if touches && self.solid.is_none() {
                            self.need_blur = true;
                            self.need_render = true;
                        }
                    }
                    Ok(Frame::Echo) => {
                        self.frames_echo += 1;
                        step.kind = StepKind::Echo;
                    }
                    Ok(Frame::Idle) => {}
                    Err(e) if is_access_lost(&e) => lost = true,
                    Err(e) => return Err(e),
                }
            }
        }
        if lost {
            return self.recover(timeout_ms);
        }

        // A negotiated DXGI surface can differ from the initial output description.
        if step.changed {
            if let Some(hdr) = self.source.as_ref().map(CapturedSource::is_hdr) {
                if hdr != self.is_hdr_backdrop() {
                    self.sync_targets(self.capture_size, hdr)?;
                    self.need_render = true;
                    self.need_blur = true;
                }
            }
        }

        if (self.need_render || paced)
            && self.render_enabled
            && (self.backdrop_ready || self.solid.is_some())
        {
            if paced {
                // Refresh-locked pacing: wait for the vblank of the display the
                // window is on (steady one tick per refresh of that display,
                // even in mixed-refresh multi-monitor setups where the
                // frame-latency waitable wakes unevenly); if no output can be
                // matched, fall back to the swap chain's frame-latency waitable.
                // The wait stays out of the GPU timestamps and out of `draw_ms`.
                let t_wait = Instant::now();
                if !self.overlay.wait_for_vblank() {
                    self.overlay.wait_for_frame(1000);
                }
                let ms = t_wait.elapsed().as_secs_f32() * 1000.0;
                step.wait_ms = Some(ms);
                if self.stats_enabled {
                    self.stats.wait_ms.push(ms);
                }
            }
            // Render-phase timing starts after the frame-slot wait (and after
            // acquire for a moved panel / paced frame with a still backdrop).
            if paced || !step.changed {
                self.t_after_acquire = Instant::now();
            }
            let (sw, sh) = self.overlay.size();
            // The blur chain (re)runs only when the backdrop changed inside the
            // glass or the panel moved; a paced frame over a still backdrop reuses
            // the cached blur result and only re-runs the glass pass.
            if let Some(t) = self.gpu.as_mut() {
                t.begin(&self.device.context);
                t.mark(&self.device.context); // t0: start of the blur chain
            }
            if self.need_blur {
                // The opaque fallback does not sample the blurred backdrop.
                if self.solid.is_none() {
                    if let Some(source) = self.source.as_ref() {
                        let srv = source.srv().clone();
                        let blur = self.layout.blur;
                        let roi = self.layout.roi;
                        self.renderer
                            .update_blur_roi(&self.device.context, &srv, blur, roi);
                    }
                }
                self.need_blur = false;
            }
            if let Some(t) = self.gpu.as_mut() {
                t.mark(&self.device.context); // t1: end of blur
            }
            let rtv = self.overlay.rtv()?;
            self.renderer
                .draw_glass(&self.device.context, rtv, sw, sh, &self.layout.params);
            if self.stats_enabled {
                let ms = self.t_after_acquire.elapsed().as_secs_f32() * 1000.0;
                self.stats.draw_ms.push(ms);
                step.draw_ms = Some(ms);
            }
            if let Some(t) = self.gpu.as_mut() {
                t.mark(&self.device.context); // t2: end of glass pass
                t.end(&self.device.context);
            }
            if self.screenshot_requested {
                // Diagnostic only: a failed read-back must not abort the frame.
                self.screenshot_requested = false;
                self.screenshot = self.read_overlay_rgba8().ok();
            }
            let t_present = Instant::now();
            // Apply a pending window move in the same composition as the frame
            // that was just drawn for the new position: the swap chain content
            // and the window's place on screen change together, so the glass
            // never shows the previous frame's backdrop at the new location.
            if let Some((mx, my)) = self.pending_move.take() {
                self.overlay.move_to(mx, my);
                self.applied_overlay_rect = self.layout.overlay_rect;
            }
            if !self.overlay.present() {
                return Err(Error::from(E_FAIL));
            }
            let present_ms = t_present.elapsed().as_secs_f32() * 1000.0;
            if self.stats_enabled {
                self.stats.present_ms.push(present_ms);
                step.present_ms = Some(present_ms);
                if let Some(prev) = self.last_present_at {
                    self.stats
                        .present_gaps_ms
                        .push(t_present.duration_since(prev).as_secs_f32() * 1000.0);
                }
                self.last_present_at = Some(t_present);
                if self.frame_qpc > 0 && self.qpf > 0 {
                    let mut now_qpc = 0i64;
                    let _ = unsafe { QueryPerformanceCounter(&mut now_qpc) };
                    let ms = ((now_qpc - self.frame_qpc) as f64 * 1000.0 / self.qpf as f64) as f32;
                    self.stats.capture_latency_ms.push(ms);
                    step.capture_latency_ms = Some(ms);
                }
                if let Some(t) = self.gpu.as_mut() {
                    while let Some(iv) = t.collect(&self.device.context) {
                        // 3 marks (blur start, after blur, after glass) -> 2 intervals.
                        if iv.len() >= 2 {
                            self.stats.gpu_blur_ms.push(iv[0]);
                            self.stats.gpu_glass_ms.push(iv[1]);
                        }
                    }
                }
            }
            self.frames_rendered += 1;
            self.need_render = false;
            step.kind = StepKind::Rendered;
        }
        // No frame was drawn this tick (render disabled, or the capture has not
        // delivered a backdrop yet): still follow the requested position so the
        // overlay never stays behind a move the host already made.
        if let Some((mx, my)) = self.pending_move.take() {
            self.overlay.move_to(mx, my);
            self.applied_overlay_rect = self.layout.overlay_rect;
        }
        Ok(step)
    }
    // Keep the texture encoding, renderer and composition target in sync, including
    // when the first frame corrects an HDR/SDR format reported by the driver.
    fn sync_targets(&mut self, size: (u32, u32), backdrop_hdr: bool) -> windows::core::Result<()> {
        let hdr_out = wants_hdr_output(self.hdr_output_policy, backdrop_hdr);
        let encs = encodings(backdrop_hdr, hdr_out);
        if size != self.capture_size || encs != self.encodings {
            self.renderer = GlassRenderer::new_with_encodings(
                &self.device.device,
                size.0,
                size.1,
                encs.0,
                encs.1,
            )?;
            self.capture_size = size;
            self.encodings = encs;
        }
        if self.overlay.is_hdr() != hdr_out {
            self.overlay = Overlay::new_with(
                &self.device.device,
                self.layout.x,
                self.layout.y,
                self.layout.win_w as u32,
                self.layout.win_h as u32,
                &OverlayConfig {
                    exclude_from_capture: self.exclude_from_capture,
                    hdr: hdr_out,
                    click_through: self.overlay.is_click_through(),
                    hit_region: Some(self.layout.hit_region),
                },
            )?;
        }
        self.hdr_out = hdr_out;
        Ok(())
    }

    fn recover(&mut self, timeout_ms: u32) -> windows::core::Result<Step> {
        self.source = None;
        self.backdrop_ready = false;
        let now = Instant::now();
        if self.deadline.is_some_and(|end| now >= end) {
            return Ok(Step::new(StepKind::RecoveryFailed));
        }
        if let Some(retry) = self.retry_at {
            let wake = self.deadline.map_or(retry, |end| end.min(retry));
            if now < wake {
                let wait = (wake - now).min(Duration::from_millis(timeout_ms.into()));
                if !wait.is_zero() {
                    std::thread::sleep(wait);
                }
                return Ok(Step::new(StepKind::Idle));
            }
        }
        let Ok(source) =
            CapturedSource::open(&self.device, &self.source_spec, self.exclude_from_capture)
        else {
            self.retry_at = Some(Instant::now() + Duration::from_millis(250));
            return Ok(Step::new(StepKind::Idle));
        };
        self.retry_at = None;
        let size = source.size();
        self.capture_rect = source.output_rect();
        self.layout = compute_layout_at(
            &self.material,
            &self.panel,
            self.scale,
            self.capture_rect,
            size.0,
            size.1,
            self.panel_pos,
        );
        apply_solid(&mut self.layout, self.solid);
        self.sync_targets(size, source.is_hdr())?;
        self.overlay.move_to(self.layout.x, self.layout.y);
        self.pending_move = None;
        self.applied_overlay_rect = self.layout.overlay_rect;
        self.source = Some(source);
        // A paced tick must not present the previous capture's blur. Opaque
        // fallback, on the other hand, can draw without any desktop pixels.
        self.need_render = true;
        self.need_blur = true;
        self.recoveries += 1;
        Ok(Step::new(StepKind::Recovered))
    }

    /// Force the capture to be recreated on the next [`GlassOverlay::pump`] call
    /// (same path as a real capture loss). Useful for testing recovery.
    pub fn simulate_capture_loss(&mut self) {
        self.force_lost = true;
    }

    /// Move the overlay window so its top-left corner sits at `(x, y)` in desktop
    /// physical pixels. The panel keeps its size and shadow margin; the blur ROI,
    /// shader origin and echo-filter rectangle follow the window.
    ///
    /// The move is applied by the next [`pump`](Self::pump): the frame is rendered
    /// for the new position first and the window is moved right before that frame
    /// is presented, so the window position and the shown pixels change together
    /// (the panel never displays an old frame, rendered for another backdrop, at
    /// the new position). Several calls before a `pump` coalesce into the last
    /// position. In refresh-locked / adaptive pacing the call also starts (or
    /// extends) paced frames, so calling `move_panel_to` then `pump` in a loop
    /// gives a display-synchronised drag at one frame per refresh.
    ///
    /// Pass the window top-left, not the glass panel corner: the window includes
    /// the shadow margin around the panel (see [`GlassOverlay::info`]). The position
    /// is remembered across capture recovery (for example a display mode change),
    /// which otherwise re-centres the panel on the output. Moving to the current
    /// position is a no-op (no redraw).
    pub fn move_panel_to(&mut self, x: i32, y: i32) -> windows::core::Result<()> {
        if self.panel_pos == Some((x, y)) {
            return Ok(());
        }
        let out = self.capture_rect;
        let mut layout = compute_layout_at(
            &self.material,
            &self.panel,
            self.scale,
            out,
            self.capture_size.0,
            self.capture_size.1,
            Some((x, y)),
        );
        apply_solid(&mut layout, self.solid);
        // Record the target only: the window is moved in `pump` right before the
        // frame rendered for the new position is presented, so the pixels on screen
        // and the window's position always match (see `pending_move`).
        self.pending_move = Some((layout.x, layout.y));
        self.layout = layout;
        self.panel_pos = Some((x, y));
        // The blur chain is re-run for the new ROI right before the next draw (see
        // `pump`), so it lands in the same GPU submission burst as the glass pass.
        // In adaptive pacing a move is interaction: keep refresh-locked frames for
        // one idle window from now (an explicit `set_paced(true)` stays indefinite).
        // With reduced motion requested by the system and preferences respected, the
        // move does not extend refresh-locked pacing.
        if self.motion_allowed() {
            self.pacing.on_move(Instant::now());
        }
        self.need_blur = true;
        self.need_render = true;
        Ok(())
    }

    /// Turn refresh-locked pacing on or off explicitly, overriding the idle fallback
    /// of [`Pacing::Adaptive`] (see [`Pacing`]). With `true`, every
    /// [`pump`](Self::pump) waits for the hosted display's vertical blank (the
    /// frame-latency waitable as fallback) and presents one frame — one frame per
    /// display refresh, independent of backdrop changes —
    /// until `set_paced(false)`. With `false`, frames are presented only on backdrop
    /// changes, panel moves or [`keep_paced`](Self::keep_paced) again.
    pub fn set_paced(&mut self, paced: bool) {
        self.pacing.set(paced);
    }

    /// Keep refresh-locked pacing active for at least `duration` from now: while it
    /// runs, [`pump`](Self::pump) presents one vsync-aligned frame per display
    /// refresh even if the backdrop is still. Use it while the host animates
    /// material parameters or the panel; afterwards the configured pacing resumes
    /// ([`Pacing::OnDemand`] goes idle again, [`Pacing::Adaptive`] falls back after
    /// its idle window).
    pub fn keep_paced(&mut self, duration: Duration) {
        self.pacing.keep(Instant::now(), duration);
    }

    /// True while refresh-locked pacing is active: frames are presented every
    /// display refresh (see [`Pacing`]).
    pub fn is_paced(&self) -> bool {
        self.pacing.is_active()
    }

    /// The Windows preferences last applied (queried at construction and again
    /// whenever `WM_SETTINGCHANGE` / `WM_THEMECHANGED` arrives, if
    /// [`Config::respect_system_preferences`] is true).
    pub fn system_preferences(&self) -> SystemPreferences {
        self.prefs
    }

    /// True while the panel is drawn as an opaque solid fallback because the system
    /// asked for reduced transparency (transparency effects off or high contrast).
    /// False when [`Config::respect_system_preferences`] is off.
    pub fn uses_opaque_fallback(&self) -> bool {
        self.solid.is_some()
    }

    /// Re-read the system preferences now and apply any change (solid fallback on or
    /// off, high-contrast shadow removal) to the running overlay. Called
    /// automatically on `WM_SETTINGCHANGE` / `WM_THEMECHANGED`; hosts that own the
    /// message loop without calling [`pump`](Self::pump) can call it directly.
    pub fn refresh_system_preferences(&mut self) {
        if !self.respect_system_preferences {
            return;
        }
        let prefs = SystemPreferences::query();
        if prefs == self.prefs {
            return;
        }
        self.prefs = prefs;
        let (material, solid) = effective_appearance(&self.base_material, prefs, true);
        self.material = material;
        self.solid = solid;
        if let Some(out) = self.source.as_ref().map(|s| s.output_rect()) {
            let mut layout = compute_layout_at(
                &self.material,
                &self.panel,
                self.scale,
                out,
                self.capture_size.0,
                self.capture_size.1,
                self.panel_pos,
            );
            apply_solid(&mut layout, self.solid);
            // Only shadow_alpha can change with preferences, so the window geometry
            // is the same; keep the windows where they are and just repaint.
            let same_geometry = layout.x == self.layout.x
                && layout.y == self.layout.y
                && layout.win_w == self.layout.win_w
                && layout.win_h == self.layout.win_h;
            self.layout = layout;
            if !same_geometry {
                self.pending_move = Some((self.layout.x, self.layout.y));
            }
            self.need_blur = true;
            self.need_render = true;
        }
    }

    /// Motion is allowed unless reduced motion was requested and preferences are
    /// respected.
    fn motion_allowed(&self) -> bool {
        !(self.respect_system_preferences && self.prefs.reduce_motion())
    }

    /// Enable per-frame timing statistics (CPU draw/present, capture latency,
    /// present cadence and GPU blur/glass pass times). Clears previous samples.
    pub fn enable_stats(&mut self, enable: bool) {
        self.stats_enabled = enable;
        self.stats.clear();
        self.last_present_at = None;
        self.gpu = if enable && self.render_enabled {
            GpuTimer::new(&self.device.device).ok()
        } else {
            None
        };
    }

    /// Enable or disable drawing/presenting (capture, echo filtering and recovery
    /// keep running). Disabling drops the GPU timer.
    pub fn set_render(&mut self, enabled: bool) {
        self.render_enabled = enabled;
        if !enabled {
            self.gpu = None;
        } else if self.stats_enabled && self.gpu.is_none() {
            self.gpu = GpuTimer::new(&self.device.device).ok();
        }
    }

    /// Timing samples collected so far (see [`Stats::report`]).
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// [`Stats::report`] of the samples collected so far.
    pub fn stats_report(&self) -> String {
        self.stats.report()
    }

    /// Request a redraw and capture the next presented frame as premultiplied RGBA8 pixels
    /// (SDR sRGB; HDR frames are clamped to SDR white). Retrieve it with
    /// [`GlassOverlay::take_screenshot`]. Diagnostic only.
    pub fn request_screenshot(&mut self) {
        self.need_render = true;
        self.screenshot_requested = true;
        self.screenshot = None;
    }

    /// The screenshot requested with [`GlassOverlay::request_screenshot`], once the
    /// next frame has been read back. Returns `None` until then.
    pub fn take_screenshot(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.screenshot.take()
    }

    /// Read the current backdrop mirror as RGBA8 (SDR sRGB; FP16 HDR mirrors are
    /// converted and clamped). Diagnostic only; stalls the pipeline.
    pub fn mirror_rgba8(&self) -> windows::core::Result<(u32, u32, Vec<u8>)> {
        let source = self.source.as_ref().ok_or_else(|| Error::from(E_FAIL))?;
        match self.renderer.backdrop_encoding() {
            BackdropEncoding::Srgb => {
                read_texture_rgba8(&self.device.device, &self.device.context, source.mirror())
            }
            BackdropEncoding::Linear => {
                let (w, h, px) = read_texture_scrgb_f32(
                    &self.device.device,
                    &self.device.context,
                    source.mirror(),
                )?;
                Ok(scrgb_to_sdr_rgba8(w, h, &px))
            }
        }
    }

    fn read_overlay_rgba8(&self) -> windows::core::Result<(u32, u32, Vec<u8>)> {
        let back = self.overlay.back_buffer()?;
        if self.overlay.is_hdr() {
            let (w, h, px) =
                read_texture_scrgb_f32(&self.device.device, &self.device.context, &back)?;
            Ok(scrgb_to_sdr_rgba8(w, h, &px))
        } else {
            read_texture_rgba8(&self.device.device, &self.device.context, &back)
        }
    }

    /// Current geometry and format state.
    pub fn info(&self) -> LayoutInfo {
        LayoutInfo {
            scale: self.scale,
            output_dpi: self.output_dpi,
            x: self.layout.x,
            y: self.layout.y,
            window_width: self.layout.win_w,
            window_height: self.layout.win_h,
            panel_width: self.layout.glass_w,
            panel_height: self.layout.glass_h,
            output_rect: self.capture_rect,
            capture_size: self.capture_size,
            backdrop_hdr: self.renderer.backdrop_encoding() == BackdropEncoding::Linear,
            hdr_output: self.hdr_out,
        }
    }

    /// The D3D11 device and immediate context behind the overlay.
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// The composition overlay window.
    pub fn overlay(&self) -> &Overlay {
        &self.overlay
    }

    /// Overlay window handle.
    pub fn hwnd(&self) -> HWND {
        self.overlay.hwnd()
    }

    /// True when the backdrop is linear scRGB FP16 (HDR desktop).
    pub fn is_hdr_backdrop(&self) -> bool {
        self.renderer.backdrop_encoding() == BackdropEncoding::Linear
    }

    /// True when the composition swap chain is FP16 linear scRGB (HDR output).
    pub fn is_hdr_output(&self) -> bool {
        self.hdr_out
    }

    /// Frames received from the capture that changed the backdrop.
    pub fn frames_changed(&self) -> u32 {
        self.frames_changed
    }

    /// Frames that carried only our own overlay echoed back (nothing drawn).
    pub fn frames_echo(&self) -> u32 {
        self.frames_echo
    }

    /// Glass frames drawn and presented.
    pub fn frames_rendered(&self) -> u32 {
        self.frames_rendered
    }

    /// Completed capture recoveries so far.
    pub fn recoveries(&self) -> u32 {
        self.recoveries
    }

    /// Dirty rectangles of the last changed capture frame (mirror-local pixels).
    pub fn last_dirty(&self) -> &[RECT] {
        self.source.as_ref().map(|s| s.last_dirty()).unwrap_or(&[])
    }

    /// Regions actually copied into the mirror by the last changed frame.
    pub fn last_copied(&self) -> &[RECT] {
        self.source.as_ref().map(|s| s.last_copied()).unwrap_or(&[])
    }

    /// Number of move rectangles in the last changed frame (DXGI only; 0 for WGC).
    pub fn last_moves_len(&self) -> usize {
        self.source.as_ref().map(|s| s.moves_len()).unwrap_or(0)
    }

    /// Rects skipped by the DXGI move optimization in the last frame (0 for WGC).
    pub fn skipped_rects(&self) -> u32 {
        self.source.as_ref().map(|s| s.skipped_rects()).unwrap_or(0)
    }

    /// QPC timestamp of the last acquired frame (0 when unavailable).
    pub fn last_present_time(&self) -> i64 {
        self.source
            .as_ref()
            .map(|s| s.last_present_time())
            .unwrap_or(0)
    }
}

/// A complete one-line program: `GlassOverlay::new(Source::dxgi())?.run()?`.
///
/// Run with `cargo run -p liquidglass-overlay --example one_liner -- [dxgi | wgc | window:TITLE]`.
fn _one_liner_doc_example(source: Source) -> windows::core::Result<()> {
    GlassOverlay::new(source)?.run()
}

#[cfg(test)]
#[allow(missing_docs)]
mod tests {
    use super::*;

    #[test]
    fn source_constructors_and_descriptions() {
        assert_eq!(Source::dxgi(), Source::Dxgi { output: 0 });
        assert_eq!(Source::dxgi_output(2).output_index(), 2);
        assert_eq!(Source::wgc_monitor().output_index(), 0);
        assert_eq!(Source::wgc_monitor_output(1).output_index(), 1);
        assert_eq!(Source::wgc_window("clash").output_index(), 0);
        assert!(Source::wgc_window("clash").describe().contains("\"clash\""));
        assert!(Source::dxgi().describe().contains("DXGI"));
        assert!(Source::wgc_hwnd(HWND(0x1234 as *mut core::ffi::c_void))
            .describe()
            .contains("0x1234"));
    }

    #[test]
    fn hdr_policy_selection() {
        assert!(!wants_hdr_output(HdrOutput::Auto, false));
        assert!(wants_hdr_output(HdrOutput::Auto, true));
        assert!(!wants_hdr_output(HdrOutput::Off, true));
        assert!(wants_hdr_output(HdrOutput::Force, false));
        assert_eq!(
            encodings(false, false),
            (BackdropEncoding::Srgb, OutputEncoding::Srgb)
        );
        assert_eq!(
            encodings(true, true),
            (BackdropEncoding::Linear, OutputEncoding::Scrgb)
        );
        assert_eq!(
            encodings(true, false),
            (BackdropEncoding::Linear, OutputEncoding::Srgb)
        );
    }

    #[test]
    fn scrgb_to_sdr_clamps_highlights_and_unpremultiplies() {
        // One pixel: premultiplied linear (2.0, 0.5, 0.0) with alpha 1.0 -> red clips
        // to SDR white, green 0.5 linear is ~188 in sRGB, blue 0.
        let (_, _, out) = scrgb_to_sdr_rgba8(1, 1, &[2.0, 0.5, 0.0, 1.0]);
        assert_eq!(out[0], 255);
        assert!((out[1] as i32 - 188).abs() <= 1, "green {}", out[1]);
        assert_eq!(out[2], 0);
        assert_eq!(out[3], 255);
        // Half-transparent premultiplied pixel: straight = premult / alpha, then
        // re-premultiplied in sRGB space.
        let (_, _, out) = scrgb_to_sdr_rgba8(1, 1, &[0.25, 0.25, 0.25, 0.5]);
        // straight linear = 0.5 -> sRGB ~0.7354 -> * 0.5 * 255 ~ 94
        assert!((out[0] as i32 - 94).abs() <= 2, "half alpha {}", out[0]);
        assert!(out[3] == 128 || out[3] == 127, "alpha {}", out[3]);
        // Zero alpha must not produce NaN or non-zero colour.
        let (_, _, out) = scrgb_to_sdr_rgba8(1, 1, &[0.0, 0.0, 0.0, 0.0]);
        assert_eq!(out, vec![0, 0, 0, 0]);
    }

    #[test]
    fn system_preference_appearance_applies_solid_fallback() {
        let base = Material::regular();
        // Normal settings: untouched live glass, no solid fill.
        let (m, solid) = effective_appearance(&base, SystemPreferences::default(), true);
        assert_eq!(solid, None);
        assert_eq!(m.shadow_alpha, base.shadow_alpha);

        // Transparency off: solid fill, shadow kept.
        let off = SystemPreferences {
            transparency_enabled: false,
            ..Default::default()
        };
        let (m, solid) = effective_appearance(&base, off, true);
        assert!(solid.is_some());
        assert_eq!(m.shadow_alpha, base.shadow_alpha);
        // Ignoring preferences leaves the live glass untouched.
        assert_eq!(effective_appearance(&base, off, false).1, None);

        // High contrast: solid fill and no drop shadow.
        let hc = SystemPreferences {
            high_contrast: true,
            ..Default::default()
        };
        let (m, solid) = effective_appearance(&base, hc, true);
        assert!(solid.is_some());
        assert_eq!(m.shadow_alpha, 0.0);

        // apply_solid writes (or clears) the shader's P7 fallback row.
        let out = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1600,
        };
        let mut layout = compute_layout(&base, &PanelSpec::default(), 1.0, out, 2560, 1600);
        assert_eq!(layout.params.p7, [0.0; 4]);
        apply_solid(&mut layout, Some([0.1, 0.2, 0.3]));
        assert_eq!(layout.params.p7, [0.1, 0.2, 0.3, 1.0]);
        apply_solid(&mut layout, None);
        assert_eq!(layout.params.p7, [0.0; 4]);
    }

    #[test]
    fn layout_fits_side_shadow_and_clamps_pill_radius() {
        let material = Material {
            shadow_blur: 0.0,
            shadow_offset: [-40.0, 2.0],
            ..Material::regular()
        };
        let panel = PanelSpec {
            width: 80.0,
            height: 20.0,
            radius: 100.0,
        };
        let out = RECT {
            right: 640,
            bottom: 480,
            ..Default::default()
        };
        let layout = compute_layout(&material, &panel, 1.5, out, 640, 480);
        assert!(layout.hit_region.x >= 60.0);
        assert_eq!(layout.hit_region.radius, 15.0);
        assert_eq!(layout.params.p1[2], 15.0);
    }

    #[test]
    fn layout_center_and_pinned_position() {
        let material = Material::regular();
        let panel = PanelSpec::default();
        let out = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1600,
        };
        let centred = compute_layout(&material, &panel, 1.0, out, 2560, 1600);
        assert_eq!(centred.x, (2560 - centred.win_w) / 2);
        assert_eq!(centred.overlay_rect.left, centred.x);
        let pinned = compute_layout_at(&material, &panel, 1.0, out, 2560, 1600, Some((100, 80)));
        assert_eq!((pinned.x, pinned.y), (100, 80));
        assert_eq!(pinned.overlay_rect.left, 100);
        assert_eq!(pinned.overlay_rect.right, 100 + pinned.win_w);
        // On a secondary output the origin is stored relative to the output for the shader.
        let out2 = RECT {
            left: 2560,
            top: -706,
            right: 5120,
            bottom: 734,
        };
        let pinned2 =
            compute_layout_at(&material, &panel, 1.0, out2, 2560, 1440, Some((3000, -500)));
        assert_eq!(pinned2.overlay_rect.left, 3000 - 2560);
        assert_eq!(pinned2.overlay_rect.top, -500 + 706);
    }

    #[test]
    fn percentiles_and_report() {
        let (p50, p95, p99) = percentiles(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!((p50, p95, p99), (3.0, 5.0, 5.0));
        assert_eq!(percentiles(&[]), (0.0, 0.0, 0.0));

        let stats = Stats {
            wait_ms: vec![8.0, 9.0],
            draw_ms: vec![0.1, 0.2],
            present_ms: vec![0.05, 0.15],
            capture_latency_ms: vec![1.0, 2.0],
            present_gaps_ms: vec![16.0, 16.0],
            gpu_blur_ms: vec![0.3, 0.4],
            gpu_glass_ms: vec![0.2, 0.5],
        };
        let report = stats.report();
        assert!(report.contains("frame-slot wait"));
        assert!(report.contains("cpu per rendered frame"));
        assert!(report.contains("capture->present latency"));
        assert!(report.contains("present cadence"));
        assert!(report.contains("gpu per rendered frame"));
        assert!(report.contains("~62.5 fps"));
        assert_eq!(Stats::default().report(), "");
    }

    #[test]
    fn pacing_state_on_demand_adaptive_and_manual() {
        let t0 = Instant::now();
        let idle = Duration::from_millis(500);

        // On-demand: moves do not start pacing; only an explicit request does.
        let mut on_demand = PacingState::new(Pacing::OnDemand, idle);
        assert!(!on_demand.is_active());
        on_demand.on_move(t0);
        assert!(!on_demand.is_active());

        // Refresh-locked: active from the start; an explicit off wins and moves do
        // not revive it.
        let mut locked = PacingState::new(Pacing::RefreshLocked, idle);
        assert!(locked.is_active());
        locked.expire(t0 + Duration::from_secs(5));
        assert!(locked.is_active());
        locked.set(false);
        locked.on_move(t0);
        assert!(!locked.is_active());

        // Adaptive: a move starts pacing for the idle window, a later move extends it,
        // and it falls back once the window has passed.
        let mut adaptive = PacingState::new(Pacing::Adaptive, idle);
        assert!(!adaptive.is_active());
        adaptive.on_move(t0);
        assert!(adaptive.is_active());
        adaptive.expire(t0 + Duration::from_millis(400));
        assert!(adaptive.is_active());
        adaptive.on_move(t0 + Duration::from_millis(300));
        adaptive.expire(t0 + Duration::from_millis(700));
        assert!(adaptive.is_active(), "extended by the second move");
        adaptive.expire(t0 + Duration::from_millis(801));
        assert!(!adaptive.is_active(), "fell back after the idle window");

        // An explicit indefinite set(true) is not cut short by moves or expiry.
        adaptive.set(true);
        adaptive.on_move(t0 + Duration::from_secs(1));
        adaptive.expire(t0 + Duration::from_secs(10));
        assert!(adaptive.is_active());

        // keep_paced starts pacing in any mode and expires after its duration.
        on_demand.keep(t0, Duration::from_millis(100));
        assert!(on_demand.is_active());
        on_demand.expire(t0 + Duration::from_millis(99));
        assert!(on_demand.is_active());
        on_demand.expire(t0 + Duration::from_millis(100));
        assert!(!on_demand.is_active());
    }

    #[test]
    fn pacing_holds_never_shorten_a_longer_lock() {
        let now = Instant::now();
        let mut adaptive = PacingState::new(Pacing::Adaptive, Duration::from_millis(100));
        adaptive.keep(now, Duration::from_secs(2));
        adaptive.keep(now, Duration::from_millis(20));
        adaptive.on_move(now);
        adaptive.expire(now + Duration::from_secs(1));
        assert!(adaptive.is_active());
        adaptive.expire(now + Duration::from_secs(2));
        assert!(!adaptive.is_active());
        let mut locked = PacingState::new(Pacing::RefreshLocked, Duration::ZERO);
        locked.keep(now, Duration::from_millis(50));
        locked.expire(now + Duration::from_secs(1));
        assert!(locked.is_active());
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop with DXGI duplication"]
    fn desktop_recovery_yields_and_reseeds_the_mirror() -> windows::core::Result<()> {
        let mut glass = GlassOverlay::with_config(Config {
            panel: PanelSpec {
                width: 120.0,
                height: 64.0,
                radius: 18.0,
            },
            scale: Some(1.0),
            click_through: true,
            respect_system_preferences: false,
            ..Default::default()
        })?;
        glass.run_for(Duration::from_millis(500))?;
        assert!(glass.frames_rendered() > 0);
        glass.request_screenshot();
        assert_eq!(glass.pump(0)?.kind, StepKind::Rendered);
        assert!(glass.take_screenshot().is_some());

        // An unavailable source must return control, even in paced mode.
        glass.source_spec = Source::dxgi_output(u32::MAX);
        glass.set_paced(true);
        glass.simulate_capture_loss();
        glass.deadline = Some(Instant::now() + Duration::from_secs(2));
        assert_eq!(glass.pump(0)?.kind, StepKind::Idle);
        assert!(!glass.backdrop_ready);
        let retry = glass.retry_at.unwrap();
        glass.source_spec = Source::dxgi();
        glass.move_panel_to(100, 80)?;
        assert_eq!(glass.pump(0)?.kind, StepKind::Idle);
        assert_eq!(glass.retry_at, Some(retry));
        glass.retry_at = Some(Instant::now());
        assert_eq!(glass.pump(0)?.kind, StepKind::Recovered);
        assert!(!glass.backdrop_ready);
        let rect = glass.overlay().rect();
        assert_eq!((rect.left, rect.top), (100, 80));
        let before = glass.frames_rendered();
        let end = Instant::now() + Duration::from_secs(2);
        while !glass.backdrop_ready && Instant::now() < end {
            assert_eq!(glass.frames_rendered(), before);
            glass.pump(16)?;
        }
        assert!(glass.backdrop_ready && glass.frames_rendered() > before);
        let (w, h) = glass.capture_size;
        assert_eq!(
            glass.last_copied(),
            &[RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32
            }]
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop with WGC window capture"]
    fn wgc_resize_rebuilds_the_mirror() -> windows::core::Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
        };
        set_dpi_awareness();
        // Use a test-owned, solid-colour window so no user content is needed.
        let device = Device::new()?;
        let mut target = Overlay::new_with(
            &device.device,
            20,
            20,
            240,
            160,
            &OverlayConfig {
                click_through: true,
                ..Default::default()
            },
        )?;
        unsafe {
            device
                .context
                .ClearRenderTargetView(target.rtv()?, &[0.2, 0.3, 0.5, 1.0])
        };
        assert!(target.present());
        let hwnd = target.hwnd();
        let mut glass = GlassOverlay::with_config(Config {
            source: Source::wgc_hwnd(hwnd),
            panel: PanelSpec {
                width: 96.0,
                height: 48.0,
                radius: 10.0,
            },
            scale: Some(1.0),
            click_through: true,
            respect_system_preferences: false,
            ..Default::default()
        })?;
        glass.run_for(Duration::from_millis(500))?;
        assert!(glass.frames_rendered() > 0);
        for (w, h) in [(320, 200), (180, 120)] {
            let before = glass.frames_rendered();
            unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER,
                )?;
            }
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                glass.pump(16)?;
                if glass.capture_size == (w as u32, h as u32) && glass.backdrop_ready {
                    break;
                }
            }
            assert_eq!(glass.capture_size, (w as u32, h as u32));
            assert!(glass.backdrop_ready && glass.frames_rendered() > before);
        }
        Ok(())
    }

    #[test]
    fn pacing_config_defaults() {
        let cfg = Config::default();
        assert_eq!(cfg.pacing, Pacing::OnDemand);
        assert_eq!(cfg.pacing_idle, Duration::from_millis(500));
        assert_eq!(Config::new(Source::dxgi()).pacing, Pacing::OnDemand);
    }
}
