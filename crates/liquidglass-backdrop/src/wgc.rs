//! Windows Graphics Capture (WGC) fallback backdrop source.
//!
//! Captures one monitor or one window through `Windows.Graphics.Capture` on a
//! free-threaded frame pool bound to the caller's D3D11 device. Each delivered
//! frame is copied (GPU only) into a mirror texture owned by this struct, so the
//! glass shader sees the same interface as with Desktop Duplication:
//! [`WgcCapture::mirror`] and [`WgcCapture::srv`].
//!
//! Targets:
//! * Monitor: [`WgcCapture::new`] resolves the DXGI output like
//!   [`crate::DesktopCapture::new`] and captures that display. On an HDR display
//!   the pool uses `R16G16B16A16Float` and [`WgcCapture::is_hdr`] is true.
//! * Window: [`WgcCapture::new_for_window`] captures one window by `HWND`. The
//!   mirror holds the window's pixels; [`WgcCapture::output_rect`] is the window's
//!   screen rectangle so callers can place an overlay above it.
//!
//! Differences from DXGI Desktop Duplication:
//! * No dirty rectangles: every delivered frame is copied in full and reported as
//!   `Frame::Changed`. WGC only delivers a frame when the captured content actually
//!   changed, so an idle desktop or window still costs nothing.
//! * The hardware cursor is not included (`SetIsCursorCaptureEnabled(false)`), so
//!   there is no cursor box to ignore; [`WgcCapture::pointer_rect`] is always `None`.
//! * Session loss (capture stopped, monitor removed, window closed, display mode
//!   change) is reported from [`WgcCapture::acquire`] as the same
//!   `DXGI_ERROR_ACCESS_LOST` error code that Desktop Duplication uses, so
//!   [`crate::is_access_lost`] and the same recovery loop work for both sources.
//!
//! Requires Windows 10 2004 (build 19041) or later and capture being allowed;
//! [`WgcCapture::is_supported`] reports whether the OS offers WGC.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use windows::core::{factory, Error, IInspectable, Interface, Ref, Result};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Win32::Foundation::{E_FAIL, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput6, DXGI_ERROR_ACCESS_LOST, DXGI_OUTPUT_DESC,
};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WindowsProgramming::QueryInterruptTime;
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::{is_hdr_color_space, Frame};

/// A live WGC capture of one display or one window.
pub struct WgcCapture {
    context: ID3D11DeviceContext,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    token: i64,
    rx: Receiver<Direct3D11CaptureFrame>,
    closed: Arc<AtomicBool>,
    mirror: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
    output_rect: RECT,
    hdr: bool,
    copied: [RECT; 1],
    frames: u64,
    present_qpc: i64,
}

impl WgcCapture {
    /// True when this Windows build offers `Windows.Graphics.Capture`.
    pub fn is_supported() -> bool {
        GraphicsCaptureSession::IsSupported().unwrap_or(false)
    }

    /// Start capturing `output_index` of the adapter that `device` belongs to.
    ///
    /// `output_index` has the same meaning as in [`crate::DesktopCapture::new`]:
    /// the DXGI output is resolved first, then its HMONITOR is captured. On an
    /// HDR display the capture and the mirror use `R16G16B16A16_FLOAT` (scRGB
    /// linear); [`WgcCapture::is_hdr`] then returns true.
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        output_index: u32,
    ) -> Result<Self> {
        if !Self::is_supported() {
            return Err(Error::from(E_FAIL));
        }
        unsafe {
            let dxgi_device: IDXGIDevice = device.cast()?;
            let adapter = dxgi_device.GetAdapter()?;
            let output = adapter.EnumOutputs(output_index)?;
            let desc: DXGI_OUTPUT_DESC = output.GetDesc()?;
            let output_rect = desc.DesktopCoordinates;
            let hdr = output
                .cast::<IDXGIOutput6>()
                .and_then(|o| o.GetDesc1())
                .map(|d| is_hdr_color_space(d.ColorSpace))
                .unwrap_or(false);
            let center = POINT {
                x: (output_rect.left + output_rect.right) / 2,
                y: (output_rect.top + output_rect.bottom) / 2,
            };
            let monitor = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
            let interop: IGraphicsCaptureItemInterop =
                factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForMonitor(monitor)?;
            Self::start(device, context, item, output_rect, hdr)
        }
    }

    /// Start capturing one window (`HWND`).
    ///
    /// The captured window must be visible and not minimized; when it is closed
    /// the item closes and [`WgcCapture::acquire`] reports `DXGI_ERROR_ACCESS_LOST`.
    /// [`WgcCapture::output_rect`] is the window's screen rectangle (whose size may
    /// be clamped to the item size returned by the compositor).
    pub fn new_for_window(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        hwnd: HWND,
    ) -> Result<Self> {
        if !Self::is_supported() {
            return Err(Error::from(E_FAIL));
        }
        unsafe {
            let interop: IGraphicsCaptureItemInterop =
                factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForWindow(hwnd)?;
            let mut wr = RECT::default();
            GetWindowRect(hwnd, &mut wr)?;
            let size = item.Size()?;
            let width = size.Width.max(0);
            let height = size.Height.max(0);
            if width == 0 || height == 0 {
                return Err(Error::from(E_FAIL));
            }
            let output_rect = RECT {
                left: wr.left,
                top: wr.top,
                right: wr.left + width,
                bottom: wr.top + height,
            };
            // Window capture always delivers 8-bit sRGB content.
            Self::start(device, context, item, output_rect, false)
        }
    }

    /// Shared start-up for monitor and window captures.
    fn start(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        item: GraphicsCaptureItem,
        output_rect: RECT,
        hdr: bool,
    ) -> Result<Self> {
        unsafe {
            let size = item.Size()?;
            let width = size.Width.max(0) as u32;
            let height = size.Height.max(0) as u32;
            if width == 0 || height == 0 {
                return Err(Error::from(E_FAIL));
            }
            let dxgi_device: IDXGIDevice = device.cast()?;
            // The frame pool must write into the caller's device so the frames can be
            // copied with our own immediate context.
            let rt_device: IDirect3DDevice =
                CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device)?.cast()?;
            let pixel_format = if hdr {
                DirectXPixelFormat::R16G16B16A16Float
            } else {
                DirectXPixelFormat::B8G8R8A8UIntNormalized
            };
            let frame_pool =
                Direct3D11CaptureFramePool::CreateFreeThreaded(&rt_device, pixel_format, 2, size)?;
            let session = frame_pool.CreateCaptureSession(&item)?;
            // Best effort: cursor off (the glass takes the scene without the pointer),
            // and no capture border on Windows 11.
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false);

            let (tx, rx) = channel::<Direct3D11CaptureFrame>();
            let closed = Arc::new(AtomicBool::new(false));
            let token = frame_pool.FrameArrived(&TypedEventHandler::new(
                move |pool: Ref<Direct3D11CaptureFramePool>, _: Ref<IInspectable>| {
                    if let Some(pool) = pool.as_ref() {
                        if let Ok(frame) = pool.TryGetNextFrame() {
                            let _ = Sender::send(&tx, frame);
                        }
                    }
                    Ok(())
                },
            ))?;
            // The item closes when the monitor is removed, the window is closed or
            // the capture is stopped from outside; the next `acquire` then reports
            // ACCESS_LOST.
            let closed_flag = closed.clone();
            let _closed_token = item.Closed(&TypedEventHandler::new(
                move |_: Ref<GraphicsCaptureItem>, _: Ref<IInspectable>| {
                    closed_flag.store(true, Ordering::Release);
                    Ok(())
                },
            ))?;

            let mirror_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: if hdr {
                    DXGI_FORMAT_R16G16B16A16_FLOAT
                } else {
                    DXGI_FORMAT_B8G8R8A8_UNORM
                },
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut mirror: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&mirror_desc, None, Some(&mut mirror))?;
            let mirror = mirror.ok_or_else(|| Error::from(E_FAIL))?;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            device.CreateShaderResourceView(&mirror, None, Some(&mut srv))?;
            let srv = srv.ok_or_else(|| Error::from(E_FAIL))?;

            session.StartCapture()?;

            Ok(Self {
                context: context.clone(),
                frame_pool,
                session,
                _item: item,
                token,
                rx,
                closed,
                mirror,
                srv,
                width,
                height,
                output_rect,
                hdr,
                copied: [RECT {
                    left: 0,
                    top: 0,
                    right: width as i32,
                    bottom: height as i32,
                }],
                frames: 0,
                present_qpc: 0,
            })
        }
    }

    /// Wait up to `timeout_ms` for a new frame and copy it into the mirror.
    ///
    /// `ignore` is accepted for interface parity with [`crate::DesktopCapture::acquire`]
    /// and is not used: WGC delivers no dirty rectangles and the overlay is kept out
    /// of the capture by `WDA_EXCLUDEFROMCAPTURE` (for monitor capture) or is not part
    /// of the captured window (window capture).
    ///
    /// Returns `Frame::Changed` after copying a delivered frame (the full capture was
    /// copied), `Frame::Idle` on timeout, and `Err(DXGI_ERROR_ACCESS_LOST)` when the
    /// capture session ended or its content size changed (then recreate the capture).
    pub fn acquire(&mut self, timeout_ms: u32, _ignore: &[RECT]) -> Result<Frame> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
        }
        let mut frame = match self
            .rx
            .recv_timeout(Duration::from_millis(timeout_ms as u64))
        {
            Ok(f) => f,
            Err(RecvTimeoutError::Timeout) => return Ok(Frame::Idle),
            Err(RecvTimeoutError::Disconnected) => return Err(Error::from(DXGI_ERROR_ACCESS_LOST)),
        };
        // Keep only the newest queued frame: older ones are released right away.
        while let Ok(next) = self.rx.try_recv() {
            let _ = frame.Close();
            frame = next;
        }
        // `SystemRelativeTime` (100 ns units on the system interrupt clock) is mapped
        // into QPC ticks so capture-to-present latency can be measured like DXGI's
        // LastPresentTime.
        self.present_qpc = frame
            .SystemRelativeTime()
            .ok()
            .map(|t| system_relative_to_qpc(t.duration))
            .unwrap_or(0);
        let result = self.copy_frame(&frame);
        let _ = frame.Close();
        result?;
        self.frames += 1;
        Ok(Frame::Changed)
    }

    fn copy_frame(&self, frame: &Direct3D11CaptureFrame) -> Result<()> {
        // The pool texture can retain its old dimensions after the target
        // resizes. Its contents outside ContentSize are undefined.
        let size = frame.ContentSize()?;
        if (size.Width, size.Height) != (self.width as i32, self.height as i32) {
            return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
        }
        unsafe {
            let surface = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
            let texture: ID3D11Texture2D = access.GetInterface()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            if desc.Width < self.width || desc.Height < self.height {
                return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
            }
            if (desc.Width, desc.Height) == self.size() {
                self.context.CopyResource(&self.mirror, &texture);
            } else {
                let bbox = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: self.width,
                    bottom: self.height,
                    back: 1,
                };
                self.context.CopySubresourceRegion(
                    &self.mirror,
                    0,
                    0,
                    0,
                    0,
                    &texture,
                    0,
                    Some(&bbox),
                );
            }
        }
        Ok(())
    }

    /// Mouse input is not applicable to WGC; kept for parity with the DXGI source.
    pub fn pointer_rect(&self) -> Option<RECT> {
        None
    }

    /// Regions copied by the last frame: the whole capture, every time.
    pub fn last_copied(&self) -> &[RECT] {
        &self.copied
    }

    /// WGC reports no dirty rectangles; the copied region is the whole capture.
    pub fn last_dirty(&self) -> &[RECT] {
        &self.copied
    }

    /// The mirror texture holding the latest captured frame.
    pub fn mirror(&self) -> &ID3D11Texture2D {
        &self.mirror
    }

    /// Shader resource view of the mirror texture.
    pub fn srv(&self) -> &ID3D11ShaderResourceView {
        &self.srv
    }

    /// Size of the capture (and of the mirror texture) in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Screen rectangle of the captured target: the monitor's desktop rect, or the
    /// captured window's rectangle.
    pub fn output_rect(&self) -> RECT {
        self.output_rect
    }

    /// True when the capture (and mirror) is `R16G16B16A16_FLOAT` scRGB linear, as
    /// on an HDR monitor.
    pub fn is_hdr(&self) -> bool {
        self.hdr
    }

    /// Number of frames copied into the mirror so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// QPC timestamp (same clock as `QueryPerformanceCounter`) mapped from the most
    /// recent frame's `SystemRelativeTime`; 0 when the platform gave no timestamp.
    /// Use it to measure capture-to-present latency the same way as
    /// [`crate::DesktopCapture::last_present_time`].
    pub fn last_present_time(&self) -> i64 {
        self.present_qpc
    }
}

/// Convert a `SystemRelativeTime` value (100 ns units since boot on the interrupt
/// clock) into the QPC clock by sampling both clocks now and subtracting the age.
fn system_relative_to_qpc(frame_100ns: i64) -> i64 {
    let mut qpf = 0i64;
    let mut qpc = 0i64;
    let ok_freq = unsafe { QueryPerformanceFrequency(&mut qpf) }.is_ok() && qpf > 0;
    let ok_qpc = unsafe { QueryPerformanceCounter(&mut qpc) }.is_ok();
    if !ok_freq || !ok_qpc {
        return 0;
    }
    let interrupt_now = unsafe { QueryInterruptTime() };
    let age_100ns = (interrupt_now as i64 - frame_100ns).max(0) as i128;
    let age_qpc = (age_100ns * qpf as i128 / 10_000_000) as i64;
    qpc - age_qpc
}

impl Drop for WgcCapture {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        let _ = self.frame_pool.RemoveFrameArrived(self.token);
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}
