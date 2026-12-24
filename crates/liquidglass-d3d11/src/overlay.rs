//! Borderless overlay window backed by a composition swap chain and DirectComposition.
//!
//! The window uses `WS_EX_NOREDIRECTIONBITMAP`, so DWM does not allocate a
//! redirection surface for it; the content goes straight from the swap chain to
//! the compositor. The swap chain uses premultiplied alpha, which is what lets
//! the rounded corners and drop shadow blend over the desktop.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{Error, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, E_FAIL, HANDLE, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0,
    WPARAM,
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
    IDXGIDevice, IDXGIFactory2, IDXGIOutput, IDXGISwapChain1, IDXGISwapChain2, IDXGISwapChain3,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
    RegisterClassExW, TranslateMessage, MSG, PM_REMOVE, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE,
    WM_QUIT, WNDCLASSEXW,
};

static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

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

/// Options for [`Overlay::new_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayConfig {
    /// Hide the window from every screen capture (`WDA_EXCLUDEFROMCAPTURE`), so the
    /// glass never appears in its own backdrop. Best effort.
    pub exclude_from_capture: bool,
    /// Use an `R16G16B16A16_FLOAT` swap chain in linear scRGB
    /// (`DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709`) for HDR composition. Pair with
    /// [`crate::OutputEncoding::Scrgb`] on the renderer.
    pub hdr: bool,
    /// Let mouse input fall through to the windows below.
    pub click_through: bool,
}

/// A borderless, top-most overlay window showing a composition swap chain.
///
/// Clicks reach the overlay by default (a glass panel is normally a real surface).
/// Call [`Overlay::set_click_through`] to let them pass to what is underneath.
pub struct Overlay {
    hwnd: HWND,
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
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if let Some(handle) = self.frame_wait.take() {
            let _ = unsafe { CloseHandle(handle) };
        }
        // DestroyWindow also destroys owned child/popup windows; safe to call here
        // because the overlay lives on the thread that created it.
        let _ = unsafe { DestroyWindow(self.hwnd) };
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
    /// capture exclusion, click-through).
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
        let title = wide("Liquid Glass");
        let hmodule: HMODULE = unsafe { GetModuleHandleW(None)? };
        let ex_style = WINDOW_EX_STYLE(
            windows::Win32::UI::WindowsAndMessaging::WS_EX_NOREDIRECTIONBITMAP.0
                | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOPMOST.0
                | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW.0
                | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE.0,
        );
        let style = windows::Win32::UI::WindowsAndMessaging::WS_POPUP
            | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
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

        if config.exclude_from_capture {
            // Best effort: older systems without this API simply skip the exclusion.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(
                    hwnd,
                    WDA_EXCLUDEFROMCAPTURE,
                )
            };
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
            if let Err(e) = unsafe { sc3.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709) } {
                let _ = unsafe { DestroyWindow(hwnd) };
                return Err(e);
            }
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

        let overlay = Self {
            hwnd,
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
        };
        if config.click_through {
            overlay.set_click_through(true);
        }
        Ok(overlay)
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

    /// Handle of the overlay window.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Move the overlay window to a new position in desktop pixels (keeps size).
    pub fn move_to(&self, x: i32, y: i32) {
        let _ = unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            )
        };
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

    /// Let mouse input fall through to the windows below instead of hitting the overlay.
    pub fn set_click_through(&self, enable: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TRANSPARENT,
        };
        unsafe {
            let mut ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            if enable {
                ex |= WS_EX_TRANSPARENT.0;
            } else {
                ex &= !WS_EX_TRANSPARENT.0;
            }
            let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex as isize);
        }
    }

    /// Window size in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The current swap chain back buffer (for diagnostics / readback).
    pub fn back_buffer(&self) -> Result<ID3D11Texture2D> {
        unsafe { self.swapchain.GetBuffer(0) }
    }

    /// Rectangle in desktop pixels.
    pub fn rect(&self) -> RECT {
        self.rect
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

    /// Present the rendered frame, synced to the compositor. Returns false if DXGI asked to recreate.
    pub fn present(&self) -> bool {
        let hr = unsafe { self.swapchain.Present(1, DXGI_PRESENT(0)) };
        hr.is_ok()
    }
}

/// Drain pending window messages (handles WM_QUIT). Returns false when the app should exit.
pub fn pump_messages() -> bool {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}
