//! Borderless overlay backed by a composition swap chain and DirectComposition.
//!
//! The overlay is made of two windows that move together:
//!
//! * a **visual window** — `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED |
//!   WS_EX_TRANSPARENT`, hosting the DirectComposition visual with the swap chain.
//!   DWM does not allocate a redirection surface for it (the content goes straight
//!   from the swap chain to the compositor), and the layered + transparent styles
//!   make the whole window pass mouse input through to whatever is below without
//!   affecting what is rendered. The swap chain uses premultiplied alpha, which is
//!   what lets the rounded corners and drop shadow blend over the desktop.
//! * an **input window** — a second `WS_EX_NOREDIRECTIONBITMAP` window (no content,
//!   invisible) placed directly above the visual window. Its window region is the
//!   rounded glass panel, so when `click_through` is false only the panel takes
//!   mouse input and the transparent shadow margin / corners still pass clicks
//!   through. When `click_through` is true the input window is hidden and every
//!   click reaches the windows underneath.
//!
//! Why this shape: `WM_NCHITTEST` returning `HTTRANSPARENT` only forwards input
//! between windows of the same thread (verified: a cross-process click still hits
//! the overlay), and `SetWindowRgn` on the visual window would clip the drop
//! shadow (clipping the DComp visual). Layered + transparent gives true
//! cross-process pass-through for the compositor content; the separate input
//! window gives a pixel-accurate interactive panel without touching the visual.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{Error, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, E_FAIL, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT,
    WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11RenderTargetView, ID3D11Texture2D};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGIOutput, IDXGISwapChain1, IDXGISwapChain2,
    IDXGISwapChain3, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, CreateWindowExW, DefWindowProcW, DeferWindowPos, DestroyWindow,
    DispatchMessageW, EndDeferWindowPos, GetWindowRect, PeekMessageW, RegisterClassExW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage, LWA_ALPHA, MSG,
    PM_REMOVE, SWP_NOACTIVATE, SWP_NOREDRAW, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WM_QUIT, WM_SETTINGCHANGE,
    WM_THEMECHANGED, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

/// Title of the visual window (kept for `FindWindow` compatibility).
const VISUAL_TITLE: &str = "Liquid Glass";
/// Title of the invisible input-only window layered above the visual window.
const INPUT_TITLE: &str = "Liquid Glass Input";

/// A rounded-rectangle input region in window-local physical pixels (the same
/// coordinate space as the window's client area, which for a `WS_POPUP` window
/// starts at the window's top-left corner).
///
/// Used with [`OverlayConfig::hit_region`] so only the visible glass panel takes
/// mouse input and the transparent shadow margin / rounded corners outside it let
/// clicks fall through to the windows below.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitRegion {
    /// Left edge of the region, in window-local pixels.
    pub x: f32,
    /// Top edge of the region, in window-local pixels.
    pub y: f32,
    /// Width of the region, in physical pixels.
    pub width: f32,
    /// Height of the region, in physical pixels.
    pub height: f32,
    /// Corner radius in physical pixels (clamped to half the smaller side).
    pub radius: f32,
}

impl HitRegion {
    /// True when the window-local point `(x, y)` lies inside the rounded rectangle.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        if x < self.x || y < self.y || x >= self.x + self.width || y >= self.y + self.height {
            return false;
        }
        let r = self
            .radius
            .max(0.0)
            .min(self.width * 0.5)
            .min(self.height * 0.5);
        if r <= 0.0 {
            return true;
        }
        // Distance to the nearest point of the inset rectangle that is the union of
        // the straight edges; inside the corner squares the nearest point is the
        // corner arc's centre, so this is the rounded-rect signed distance test.
        let cx = x.clamp(self.x + r, self.x + self.width - r);
        let cy = y.clamp(self.y + r, self.y + self.height - r);
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= r * r
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_QUIT {
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn register_class() -> Result<()> {
    if CLASS_REGISTERED.load(Ordering::Acquire) {
        return Ok(());
    }
    let hmodule: HMODULE = unsafe { GetModuleHandleW(None)? };
    let class_name = wide("LiquidGlassOverlay");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: windows::Win32::UI::WindowsAndMessaging::CS_HREDRAW
            | windows::Win32::UI::WindowsAndMessaging::CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: HINSTANCE(hmodule.0),
        hIcon: Default::default(),
        hCursor: Default::default(),
        hbrBackground: Default::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        hIconSm: Default::default(),
    };
    unsafe {
        if RegisterClassExW(&wc) == 0 {
            return Err(Error::from(E_FAIL));
        }
    }
    CLASS_REGISTERED.store(true, Ordering::Release);
    Ok(())
}

/// Apply `region` (or the whole window when `None`) as the window region of the
/// input window. Mouse hit-testing outside a window region falls through to the
/// windows below, cross-process.
unsafe fn apply_hit_region(hwnd: HWND, region: Option<HitRegion>) {
    match region {
        Some(r) => {
            let left = r.x.floor() as i32;
            let top = r.y.floor() as i32;
            let right = (r.x + r.width).ceil() as i32 + 1;
            let bottom = (r.y + r.height).ceil() as i32 + 1;
            let diameter = (r.radius.max(0.0) * 2.0).round() as i32;
            let hrgn = unsafe { CreateRoundRectRgn(left, top, right, bottom, diameter, diameter) };
            let _ = unsafe { SetWindowRgn(hwnd, Some(hrgn), true) };
        }
        None => {
            let _ = unsafe { SetWindowRgn(hwnd, None, true) };
        }
    }
}

/// Options for [`Overlay::new_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OverlayConfig {
    /// Hide the window from every screen capture (`WDA_EXCLUDEFROMCAPTURE`), so the
    /// glass never appears in its own backdrop. Best effort.
    pub exclude_from_capture: bool,
    /// Use an `R16G16B16A16_FLOAT` swap chain in linear scRGB
    /// (`DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709`) for HDR composition. Pair with
    /// [`crate::OutputEncoding::Scrgb`] on the renderer.
    pub hdr: bool,
    /// Let every mouse event fall through to the windows below (the overlay becomes
    /// a purely visual layer).
    pub click_through: bool,
    /// Optional rounded-rectangle panel (window-local physical pixels) that keeps
    /// mouse input while `click_through` is false. Clicks outside it — the
    /// transparent shadow margin and the area outside the rounded corners — reach
    /// the windows below. `None` (default) makes the whole window rectangle
    /// interactive.
    pub hit_region: Option<HitRegion>,
}

/// A borderless, top-most overlay showing a composition swap chain.
///
/// Input behaviour:
///
/// * `click_through = false` (default): clicks inside [`OverlayConfig::hit_region`]
///   (whole window if `None`) go to the overlay's invisible input window; clicks
///   outside the rounded panel fall through to the windows underneath.
/// * `click_through = true`: the input window is hidden and the pick-through
///   visual window lets every mouse event reach the windows underneath.
///
/// [`Overlay::set_click_through`] switches between the two at runtime.
pub struct Overlay {
    /// The visual window (`WS_EX_LAYERED | WS_EX_TRANSPARENT`), returned by
    /// [`Overlay::hwnd`]. It never takes mouse input.
    hwnd: HWND,
    /// Invisible input window layered directly above `hwnd`, shaped by the hit
    /// region; hidden while `click_through` is true.
    hit_hwnd: HWND,
    click_through: AtomicBool,
    device: ID3D11Device,
    swapchain: IDXGISwapChain1,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    /// Flip-model buffers rotate on every Present, so `GetBuffer(0)` is a different
    /// resource each frame. One RTV per physical buffer is cached and looked up by
    /// resource identity. With `BufferCount: 2` there are never more than two.
    rtvs: Vec<(ID3D11Texture2D, ID3D11RenderTargetView)>,
    width: u32,
    height: u32,
    rect: RECT,
    hdr: bool,
    /// Frame-latency waitable object of the swap chain (signalled when a frame slot
    /// is free); `None` if the swap chain does not expose one.
    frame_wait: Option<HANDLE>,
    /// Adapter of the device, used to find the output under the window for
    /// [`Overlay::wait_for_vblank`].
    adapter: Option<IDXGIAdapter>,
    /// Cached `(output, desktop rect)` under the window centre.
    output: RefCell<Option<(IDXGIOutput, RECT)>>,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if let Some(handle) = self.frame_wait.take() {
            let _ = unsafe { CloseHandle(handle) };
        }
        // DestroyWindow also destroys owned child/popup windows; safe to call here
        // because the overlay lives on the thread that created it.
        let _ = unsafe { DestroyWindow(self.hit_hwnd) };
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// Destroys whichever windows were created if construction fails part-way.
struct WindowGuard {
    visual: Option<HWND>,
    input: Option<HWND>,
}

impl Drop for WindowGuard {
    fn drop(&mut self) {
        if let Some(hwnd) = self.input.take() {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        if let Some(hwnd) = self.visual.take() {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }
}

impl Overlay {
    /// Create the overlay at `(x, y)` in desktop pixels.
    ///
    /// When `exclude_from_capture` is true the window is hidden from every
    /// screen capture, including DXGI Desktop Duplication and user screenshots.
    /// That is what keeps the glass out of its own backdrop; it also means the
    /// window will not appear in recordings.
    pub fn new(
        device: &ID3D11Device,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        exclude_from_capture: bool,
    ) -> Result<Self> {
        Self::new_with(
            device,
            x,
            y,
            width,
            height,
            &OverlayConfig {
                exclude_from_capture,
                ..Default::default()
            },
        )
    }

    /// Create the overlay with explicit [`OverlayConfig`] (SDR or HDR swap chain,
    /// capture exclusion, click-through, hit region).
    ///
    /// With `config.hdr == true` the composition swap chain is
    /// `R16G16B16A16_FLOAT` with color space `RGB_FULL_G10_NONE_P709` (linear
    /// scRGB, premultiplied alpha) — the format the compositor expects for HDR
    /// surfaces. Values above 1.0 are preserved to the display's HDR pipeline.
    /// `SetColorSpace1` failure is returned as an error (the float swap chain alone
    /// would be interpreted as linear scRGB only with that color space set).
    pub fn new_with(
        device: &ID3D11Device,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        config: &OverlayConfig,
    ) -> Result<Self> {
        register_class()?;
        let class_name = wide("LiquidGlassOverlay");
        let title = wide(VISUAL_TITLE);
        let input_title = wide(INPUT_TITLE);
        let hmodule: HMODULE = unsafe { GetModuleHandleW(None)? };
        let base_ex =
            WS_EX_NOREDIRECTIONBITMAP.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
        // The visual window is layered + transparent: DWM still composes the
        // DirectComposition swap chain on top, but every mouse event passes through
        // it to the windows below (or to our input window above it).
        let visual_ex = WINDOW_EX_STYLE(base_ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0);
        let style = WS_POPUP | WS_VISIBLE;
        let hwnd = unsafe {
            CreateWindowExW(
                visual_ex,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                style,
                x,
                y,
                width as i32,
                height as i32,
                None,
                None,
                Some(HINSTANCE(hmodule.0)),
                None::<*const c_void>,
            )?
        };
        let mut guard = WindowGuard {
            visual: Some(hwnd),
            input: None,
        };
        if config.exclude_from_capture {
            // Best effort: older systems without this API simply skip the exclusion.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(
                    hwnd,
                    WDA_EXCLUDEFROMCAPTURE,
                )
            };
        }
        // A layered window must set its layered attributes before it is shown;
        // alpha 255 leaves the per-pixel alpha of the composition swap chain intact.
        unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)? };

        // Input-only window directly above the visual window. It has no content
        // (no redirection bitmap, no composition visual), so it is invisible; its
        // window region decides where clicks are taken.
        let hit_hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(base_ex),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(input_title.as_ptr()),
                style,
                x,
                y,
                width as i32,
                height as i32,
                None,
                None,
                Some(HINSTANCE(hmodule.0)),
                None::<*const c_void>,
            )?
        };
        guard.input = Some(hit_hwnd);
        unsafe { apply_hit_region(hit_hwnd, config.hit_region) };
        if config.click_through {
            let _ = unsafe { ShowWindow(hit_hwnd, SW_HIDE) };
        }

        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = unsafe { dxgi_device.GetAdapter()? };
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
        let format = if config.hdr {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        };
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: format,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        };
        let swapchain =
            unsafe { factory.CreateSwapChainForComposition(device, &desc, None::<&IDXGIOutput>)? };
        if config.hdr {
            // scRGB linear (G10): 1.0 = SDR white, >1.0 = HDR highlights, no gamma encoding.
            let sc3: IDXGISwapChain3 = swapchain.cast()?;
            unsafe { sc3.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)? };
        }
        // One frame in flight keeps the latency at the minimum the compositor allows.
        // The frame-latency waitable object is signalled when a frame slot is free (once
        // per refresh while presenting). Paced loops wait on it before rendering, so
        // each frame lands on a display refresh and `Present` does not block to wait
        // for one; GPU timestamps then measure the passes, not the vsync wait.
        let mut frame_wait = None;
        if let Ok(sc2) = swapchain.cast::<IDXGISwapChain2>() {
            // Both calls require the swap chain to be created with
            // DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT (see `desc` above).
            let _ = unsafe { sc2.SetMaximumFrameLatency(1) };
            let handle = unsafe { sc2.GetFrameLatencyWaitableObject() };
            if !handle.is_invalid() {
                frame_wait = Some(handle);
            }
        }

        let backbuffer: ID3D11Texture2D = unsafe { swapchain.GetBuffer(0)? };
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        unsafe { device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))? };
        let rtv = rtv.ok_or_else(|| Error::from(E_FAIL))?;

        let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };
        let target = unsafe { dcomp.CreateTargetForHwnd(hwnd, true)? };
        let visual = unsafe { dcomp.CreateVisual()? };
        unsafe {
            visual.SetContent(&swapchain)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
        }

        guard.visual = None;
        guard.input = None;
        Ok(Self {
            hwnd,
            hit_hwnd,
            click_through: AtomicBool::new(config.click_through),
            device: device.clone(),
            swapchain,
            _dcomp: dcomp,
            _target: target,
            _visual: visual,
            rtvs: vec![(backbuffer, rtv)],
            width,
            height,
            rect: RECT {
                left: x,
                top: y,
                right: x + width as i32,
                bottom: y + height as i32,
            },
            hdr: config.hdr,
            frame_wait,
            adapter: Some(adapter),
            output: RefCell::new(None),
        })
    }

    /// True when the composition swap chain is FP16 linear scRGB (HDR).
    pub fn is_hdr(&self) -> bool {
        self.hdr
    }

    /// Format of the swap chain back buffers (`B8G8R8A8_UNORM` or `R16G16B16A16_FLOAT`).
    pub fn format(&self) -> windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT {
        if self.hdr {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        }
    }

    /// Current DWM composition frame rate reported by DirectComposition as
    /// `(numerator, denominator)` (for example `(60, 1)`), or `None` if the query
    /// fails. In a mixed-refresh multi-monitor setup this is the rate DWM composes
    /// at, which can differ from the refresh rate of the output hosting the window.
    pub fn composition_rate(&self) -> Option<(u32, u32)> {
        let stats = unsafe { self._dcomp.GetFrameStatistics() }.ok()?;
        let r = stats.currentCompositionRate;
        Some((r.Numerator, r.Denominator))
    }

    /// Handle of the visual overlay window (the one hosting the swap chain). It is
    /// layered + transparent to mouse input; see [`Overlay::input_hwnd`] for the
    /// invisible window that takes clicks when `click_through` is false.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Handle of the invisible input-only window layered above the visual window.
    /// It is hidden while `click_through` is true; its window region equals the
    /// configured hit region (or the whole window when none is set).
    pub fn input_hwnd(&self) -> HWND {
        self.hit_hwnd
    }

    /// Move the overlay window to a new position in desktop pixels (keeps size).
    /// Moves the visual window and its input window together in one deferred
    /// z-order batch, so DWM sees a single move per call rather than two.
    pub fn move_to(&self, x: i32, y: i32) {
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW | SWP_NOSENDCHANGING;
        unsafe {
            if let Ok(mut hdwp) = BeginDeferWindowPos(2) {
                let mut ok = true;
                for hwnd in [self.hwnd, self.hit_hwnd] {
                    match DeferWindowPos(hdwp, hwnd, None, x, y, 0, 0, flags) {
                        Ok(next) => hdwp = next,
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                // A failed DeferWindowPos invalidates the batch handle.
                if ok && EndDeferWindowPos(hdwp).is_ok() {
                    return;
                }
            }
            for hwnd in [self.hwnd, self.hit_hwnd] {
                let _ = SetWindowPos(hwnd, None, x, y, 0, 0, flags);
            }
        }
    }

    /// Render target view of the *current* back buffer.
    ///
    /// Must be called once per frame right before drawing: in the flip model the
    /// back buffer rotates on every [`Overlay::present`], and drawing into a stale
    /// buffer shows an outdated frame (or a blank one).
    pub fn rtv(&mut self) -> Result<&ID3D11RenderTargetView> {
        let buffer: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0)? };
        if let Some(i) = self.rtvs.iter().position(|(tex, _)| *tex == buffer) {
            return Ok(&self.rtvs[i].1);
        }
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        unsafe {
            self.device
                .CreateRenderTargetView(&buffer, None, Some(&mut rtv))?
        };
        let rtv = rtv.ok_or_else(|| Error::from(E_FAIL))?;
        self.rtvs.push((buffer, rtv));
        let i = self.rtvs.len() - 1;
        Ok(&self.rtvs[i].1)
    }

    /// Let every mouse event fall through to the windows below (`true`), turning
    /// the overlay into a purely visual layer, or make the input window (its hit
    /// region, or the whole window when none is set) receive mouse input again
    /// (`false`).
    ///
    /// Implemented with a hidden/shown input window layered above the visual
    /// window, so pass-through works across processes and does not disturb the
    /// rendered pixels. Takes effect immediately.
    pub fn set_click_through(&self, enable: bool) {
        self.click_through.store(enable, Ordering::Relaxed);
        let cmd = if enable { SW_HIDE } else { SW_SHOWNOACTIVATE };
        let _ = unsafe { ShowWindow(self.hit_hwnd, cmd) };
    }

    /// True when all mouse input currently passes through the overlay.
    pub fn is_click_through(&self) -> bool {
        self.click_through.load(Ordering::Relaxed)
    }

    /// Replace the rounded-rectangle panel that keeps mouse input while
    /// `click_through` is false (window-local physical pixels). `None` makes the
    /// whole window interactive. Takes effect on the next hit test.
    pub fn set_hit_region(&self, region: Option<HitRegion>) {
        unsafe { apply_hit_region(self.hit_hwnd, region) };
    }

    /// Window size in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The current swap chain back buffer (for diagnostics / readback).
    pub fn back_buffer(&self) -> Result<ID3D11Texture2D> {
        unsafe { self.swapchain.GetBuffer(0) }
    }

    /// Current rectangle in desktop pixels, falling back to the initial rectangle
    /// if the window is no longer available.
    pub fn rect(&self) -> RECT {
        let mut rect = self.rect;
        if unsafe { GetWindowRect(self.hwnd, &mut rect) }.is_ok() {
            rect
        } else {
            self.rect
        }
    }

    /// True when the swap chain exposes a frame-latency waitable object
    /// (`IDXGISwapChain2::GetFrameLatencyWaitableObject`), which
    /// [`Overlay::wait_for_frame`] and refresh-locked pacing rely on. True on
    /// Windows 8.1+ WDDM flip-model composition swap chains.
    pub fn is_frame_paced(&self) -> bool {
        self.frame_wait.is_some()
    }

    /// Wait until the swap chain can accept the next frame: the frame-latency
    /// waitable object is signalled when a frame slot is free (with
    /// [`Overlay::present`] and maximum frame latency 1 this happens about once per
    /// display refresh). Returns `true` when the slot is free, `false` on timeout.
    ///
    /// Without a waitable object it returns `true` immediately, so callers simply
    /// render as usual. Waiting here instead of inside [`Overlay::present`] keeps the
    /// vsync wait out of the GPU timestamp measurements.
    pub fn wait_for_frame(&self, timeout_ms: u32) -> bool {
        match self.frame_wait {
            Some(handle) => unsafe { WaitForSingleObject(handle, timeout_ms) == WAIT_OBJECT_0 },
            None => true,
        }
    }

    /// Block until the vertical blank of the output that currently contains the
    /// centre of the overlay window — normally one display refresh of *that* output
    /// (about 16.7 ms on a 60 Hz display, 10 ms on 100 Hz). Returns `false` when no
    /// output could be matched or the wait failed; the caller should then fall
    /// back to [`Overlay::wait_for_frame`].
    ///
    /// The frame-latency waitable alone can wake at an uneven cadence in a
    /// mixed-refresh multi-monitor setup (e.g. 10/20/20 ms on a 60 Hz output while
    /// DWM's composition clock runs at 100 Hz/120 Hz). Waiting on the target
    /// output's vblank gives `pump` a steady sampling rhythm — one tick per display
    /// refresh of the display the glass is actually on — which is what keeps a
    /// dragged panel moving evenly. The output is re-located when the window moves
    /// to another monitor.
    pub fn wait_for_vblank(&self) -> bool {
        let mut wr = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut wr) }.is_err() {
            return false;
        }
        let cx = wr.left + (wr.right - wr.left) / 2;
        let cy = wr.top + (wr.bottom - wr.top) / 2;
        {
            let cached = self.output.borrow();
            if let Some((output, rect)) = cached.as_ref() {
                if cx >= rect.left && cx < rect.right && cy >= rect.top && cy < rect.bottom {
                    return unsafe { output.WaitForVBlank() }.is_ok();
                }
            }
        }
        let Some(adapter) = self.adapter.as_ref() else {
            return false;
        };
        let mut i = 0;
        while let Ok(output) = unsafe { adapter.EnumOutputs(i) } {
            i += 1;
            if let Ok(desc) = unsafe { output.GetDesc() } {
                let rect = desc.DesktopCoordinates;
                if cx >= rect.left && cx < rect.right && cy >= rect.top && cy < rect.bottom {
                    let ok = unsafe { output.WaitForVBlank() }.is_ok();
                    *self.output.borrow_mut() = Some((output, rect));
                    return ok;
                }
            }
        }
        false
    }

    /// Present the rendered frame, synced to the compositor. Returns false if DXGI asked to recreate.
    pub fn present(&self) -> bool {
        let hr = unsafe { self.swapchain.Present(1, DXGI_PRESENT(0)) };
        hr.is_ok()
    }
}

/// Drain pending window messages (handles WM_QUIT). Returns false when the app should exit.
pub fn pump_messages() -> bool {
    pump_messages_tracked().0
}

/// Like [`pump_messages`], and also reports whether a system setting or theme
/// change (`WM_SETTINGCHANGE`, `WM_THEMECHANGED`) was seen in the queue since the
/// last call. Hosts that follow system preferences (for example
/// `liquidglass-overlay`'s reduced-transparency / high-contrast fallback) re-query
/// them when the flag is true.
///
/// Returns `(alive, settings_changed)`; `alive` is false once `WM_QUIT` arrived.
pub fn pump_messages_tracked() -> (bool, bool) {
    let mut msg = MSG::default();
    let mut settings_changed = false;
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return (false, settings_changed);
            }
            if msg.message == WM_SETTINGCHANGE || msg.message == WM_THEMECHANGED {
                settings_changed = true;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    (true, settings_changed)
}

#[cfg(test)]
mod tests {
    use super::HitRegion;

    #[test]
    fn hit_region_whole_panel_and_rounded_corners() {
        let r = HitRegion {
            x: 65.0,
            y: 65.0,
            width: 1075.0,
            height: 600.0,
            radius: 50.0,
        };
        // Inside the straight edges and the centre.
        assert!(r.contains(65.0, 65.0 + 50.0));
        assert!(r.contains(600.0, 300.0));
        assert!(r.contains(65.0 + 1075.0 - 0.5, 65.0 + 300.0));
        // The extreme bottom-right pixel lies in the corner square outside the arc.
        assert!(!r.contains(65.0 + 1075.0 - 0.5, 65.0 + 600.0 - 0.5));
        // Shadow margin outside the panel rectangle.
        assert!(!r.contains(64.9, 300.0));
        assert!(!r.contains(10.0, 10.0));
        assert!(!r.contains(600.0, 65.0 + 600.0));
        // Corner square, just outside the arc (corner centre is (115, 115)).
        assert!(!r.contains(66.0, 66.0));
        // Corner arc is inside at the diagonal (115 - 50/sqrt2, same), outside just
        // beyond the 45-degree point of the arc.
        let d = 50.0 / 2.0_f32.sqrt();
        assert!(r.contains(115.0 - d + 0.5, 115.0 - d + 0.5));
        assert!(!r.contains(115.0 - d - 0.5, 115.0 - d - 0.5));
    }

    #[test]
    fn hit_region_zero_radius_is_rectangle() {
        let r = HitRegion {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
            radius: 0.0,
        };
        assert!(r.contains(0.0, 0.0));
        assert!(r.contains(9.9, 9.9));
        assert!(!r.contains(10.0, 5.0));
        assert!(!r.contains(-0.1, 5.0));
    }
}
