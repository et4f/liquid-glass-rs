//! Desktop capture backdrops.
//!
//! The first implementation uses DXGI Desktop Duplication: the OS hands over a
//! GPU texture of the composed desktop plus the regions that changed. Only those
//! regions are copied into a mirror owned by this crate, which the glass shader
//! then samples. Nothing ever touches the CPU.
//!
//! Frames whose changes all fall inside the caller's own overlay window are the
//! compositor echoing our own presentation back into the duplication stream.
//! They are reported as [`Frame::Echo`] and the mirror is left untouched, which
//! breaks the Present -> duplicate -> redraw feedback loop.

#![warn(missing_docs)]

pub mod wgc;

use windows::core::{Error, Interface, Result};
use windows::Win32::Foundation::{E_FAIL, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutput6, IDXGIOutputDuplication, IDXGIResource,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_MORE_DATA, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_DESC,
    DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT, DXGI_OUTDUPL_POINTER_POSITION,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTPUT_DESC,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

/// True when a DXGI output color space is HDR: scRGB linear (G10, what Desktop
/// Duplication and WGC deliver as `R16G16B16A16_FLOAT`) or HDR10 PQ (G2084).
pub fn is_hdr_color_space(cs: DXGI_COLOR_SPACE_TYPE) -> bool {
    cs == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
        || cs == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
}

/// One display output of the adapter that owns the device.
#[derive(Clone, Debug)]
pub struct OutputInfo {
    /// Index for [`DesktopCapture::new`], [`wgc::WgcCapture::new`] and `--output`.
    pub index: u32,
    /// GDI device name, e.g. `\\.\DISPLAY1`.
    pub device_name: String,
    /// Position and size on the virtual desktop, in physical pixels.
    pub desktop_rect: RECT,
    /// True for the output that contains the virtual-desktop origin (0, 0).
    pub primary: bool,
    /// Effective DPI (96 = 100 % scaling). Falls back to 96 when unavailable.
    pub dpi: u32,
    /// Bits per color channel reported by `IDXGIOutput6::GetDesc1` (8, 10, ...).
    pub bits_per_color: u32,
    /// True when the output is in an HDR color space (see [`is_hdr_color_space`]).
    pub hdr: bool,
    /// Raw `DXGI_COLOR_SPACE_TYPE` value.
    pub color_space: i32,
}

/// Enumerate the outputs of the adapter that `device` belongs to.
///
/// The order matches `EnumOutputs` and therefore the `output_index` accepted by
/// [`DesktopCapture::new`] and [`wgc::WgcCapture::new`], so a caller can list the
/// outputs, pick one by geometry or DPI, and pass its `index` on.
pub fn list_outputs(device: &ID3D11Device) -> Result<Vec<OutputInfo>> {
    unsafe {
        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = dxgi_device.GetAdapter()?;
        let mut outputs = Vec::new();
        let mut index = 0u32;
        while let Ok(output) = adapter.EnumOutputs(index) {
            let desc: DXGI_OUTPUT_DESC = output.GetDesc()?;
            let name_len = desc
                .DeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.DeviceName.len());
            let device_name = String::from_utf16_lossy(&desc.DeviceName[..name_len]);
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let _ = GetDpiForMonitor(desc.Monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let (mut bits_per_color, mut hdr, mut color_space) = (32u32, false, 0i32);
            if let Ok(output6) = output.cast::<IDXGIOutput6>() {
                if let Ok(d1) = output6.GetDesc1() {
                    bits_per_color = d1.BitsPerColor;
                    color_space = d1.ColorSpace.0;
                    hdr = is_hdr_color_space(d1.ColorSpace);
                }
            }
            let r = desc.DesktopCoordinates;
            outputs.push(OutputInfo {
                index,
                device_name,
                desktop_rect: r,
                primary: r.left == 0 && r.top == 0 && r.right > 0 && r.bottom > 0,
                dpi: if dpi_x == 0 { 96 } else { dpi_x },
                bits_per_color,
                hdr,
                color_space,
            });
            index += 1;
        }
        Ok(outputs)
    }
}

/// What one [`DesktopCapture::acquire`] call saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// Nothing changed within the timeout (or only the pointer moved).
    Idle,
    /// The desktop changed only inside the ignored rectangle: the compositor is
    /// echoing our own overlay back at us. The mirror was not touched.
    Echo,
    /// Real desktop pixels changed; the mirror now holds the new content.
    Changed,
}

/// A live view of one display's composed desktop.
pub struct DesktopCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    mirror: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    mirror_format: DXGI_FORMAT,
    width: u32,
    height: u32,
    output_rect: RECT,
    dirty: Vec<RECT>,
    moves: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    /// Regions actually copied into the mirror by the last [`Frame::Changed`].
    copied: Vec<RECT>,
    pointer_shape: DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    pointer_pos: POINT,
    pointer_visible: bool,
    skipped_rects: u32,
    last_present_time: i64,
    hdr: bool,
}

impl DesktopCapture {
    /// Start duplicating `output_index` of the adapter that `device` belongs to.
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        output_index: u32,
    ) -> Result<Self> {
        unsafe {
            let dxgi_device: IDXGIDevice = device.cast()?;
            let adapter = dxgi_device.GetAdapter()?;
            let output = adapter.EnumOutputs(output_index)?;
            let output_desc: DXGI_OUTPUT_DESC = output.GetDesc()?;
            let output1: IDXGIOutput1 = output.cast()?;
            let duplication = output1.DuplicateOutput(device)?;
            let desc: DXGI_OUTDUPL_DESC = duplication.GetDesc();
            let width = desc.ModeDesc.Width;
            let height = desc.ModeDesc.Height;
            if width == 0 || height == 0 {
                return Err(Error::from(E_FAIL));
            }
            // HDR desktops are delivered as scRGB linear `R16G16B16A16_FLOAT`; SDR desktops as
            // `B8G8R8A8_UNORM`. The color space of the output tells us which one to
            // expect; the first acquired frame corrects the mirror format if the OS
            // actually delivers something else (see `ingest`).
            let hdr = output
                .cast::<IDXGIOutput6>()
                .and_then(|o| o.GetDesc1())
                .map(|d| is_hdr_color_space(d.ColorSpace))
                .unwrap_or(false);
            let mirror_format = if hdr {
                DXGI_FORMAT_R16G16B16A16_FLOAT
            } else {
                desc.ModeDesc.Format
            };

            let mirror_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: mirror_format,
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

            Ok(Self {
                device: device.clone(),
                context: context.clone(),
                duplication,
                mirror,
                srv: srv.ok_or_else(|| Error::from(E_FAIL))?,
                mirror_format,
                width,
                height,
                output_rect: output_desc.DesktopCoordinates,
                dirty: Vec::new(),
                moves: Vec::new(),
                copied: Vec::new(),
                pointer_shape: DXGI_OUTDUPL_POINTER_SHAPE_INFO::default(),
                pointer_pos: POINT::default(),
                pointer_visible: false,
                skipped_rects: 0,
                last_present_time: 0,
                hdr,
            })
        }
    }

    /// Wait up to `timeout_ms` for the desktop to change and update the mirror.
    ///
    /// `ignore` lists rectangles in mirror (output-local) pixels whose changes should not
    /// count as desktop updates: normally our own overlay window plus the hardware cursor
    /// box (the cursor is not part of the duplicated image, it is only marked dirty as a
    /// side effect of the compositor rebuilding the frame around it). A frame whose
    /// changed regions lie entirely inside those rectangles is reported as
    /// [`Frame::Echo`] and skipped, which breaks the Present -> duplicate -> redraw loop.
    /// On [`Frame::Changed`] only the changed regions are copied into the mirror, so GPU
    /// work per frame is proportional to what actually changed on screen.
    pub fn acquire(&mut self, timeout_ms: u32, ignore: &[RECT]) -> Result<Frame> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match unsafe {
            self.duplication
                .AcquireNextFrame(timeout_ms, &mut info, &mut resource)
        } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Frame::Idle),
            Err(e) => return Err(e),
        }
        self.last_present_time = info.LastPresentTime;
        self.update_pointer(&info);
        let result = self.ingest(&info, resource.as_ref(), ignore);
        // Always release the frame, even if the copy failed.
        let _ = unsafe { self.duplication.ReleaseFrame() };
        result
    }

    /// Track where the hardware cursor is and what it looks like.
    ///
    /// `DXGI_OUTDUPL_POINTER_POSITION::Position` is where the cursor's hot spot sits,
    /// relative to the output; the drawn image starts at `Position - HotSpot`.
    fn update_pointer(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO) {
        let pos: DXGI_OUTDUPL_POINTER_POSITION = info.PointerPosition;
        self.pointer_visible = pos.Visible.as_bool();
        self.pointer_pos = pos.Position;
        let bytes = info.PointerShapeBufferSize;
        if bytes > 0 {
            let mut buf = vec![0u8; bytes as usize];
            let mut needed = 0u32;
            let mut shape = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let ok = unsafe {
                self.duplication.GetFramePointerShape(
                    bytes,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    &mut needed,
                    &mut shape,
                )
            };
            if ok.is_ok() && shape.Width > 0 && shape.Height > 0 {
                self.pointer_shape = shape;
            }
        }
    }

    /// Bounding box of the hardware cursor in mirror (output-local) pixels, with a small
    /// margin for rounding. `None` when the cursor is hidden or its shape is unknown.
    pub fn pointer_rect(&self) -> Option<RECT> {
        if !self.pointer_visible || self.pointer_shape.Width == 0 || self.pointer_shape.Height == 0
        {
            return None;
        }
        // `PointerPosition.Position` is already relative to this output's top-left.
        const PAD: i32 = 2;
        let left = self.pointer_pos.x - self.pointer_shape.HotSpot.x - PAD;
        let top = self.pointer_pos.y - self.pointer_shape.HotSpot.y - PAD;
        Some(RECT {
            left,
            top,
            right: left + self.pointer_shape.Width as i32 + 2 * PAD,
            bottom: top + self.pointer_shape.Height as i32 + 2 * PAD,
        })
    }

    fn ingest(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        resource: Option<&IDXGIResource>,
        ignore: &[RECT],
    ) -> Result<Frame> {
        // A frame with no present time only moved the pointer; the desktop image is unchanged.
        if info.LastPresentTime == 0 {
            return Ok(Frame::Idle);
        }
        let resource = resource.ok_or_else(|| Error::from(E_FAIL))?;
        let source: ID3D11Texture2D = resource.cast()?;
        // The mirror must have the same format as the duplicated surface. Check the
        // first frame (and any format change, e.g. HDR toggled on/off) here.
        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut src_desc) };
        if src_desc.Format != self.mirror_format {
            self.rebuild_mirror(src_desc.Format)?;
        }

        let have_dirty = self.read_dirty_rects();
        self.read_move_rects();
        if !have_dirty {
            // No region information: fall back to copying the whole frame.
            unsafe { self.context.CopyResource(&self.mirror, &source) };
            return Ok(Frame::Changed);
        }
        if self.dirty.is_empty() && self.moves.is_empty() {
            return Ok(Frame::Idle);
        }

        let max_x = self.width as i32;
        let max_y = self.height as i32;
        // Per MSDN, move rects must be processed before dirty rects.
        let moves = std::mem::take(&mut self.moves);
        let dirty = std::mem::take(&mut self.dirty);
        let mut changed = false;
        let mut copied = std::mem::take(&mut self.copied);
        copied.clear();
        let move_dests = moves.iter().map(|m| m.DestinationRect);
        for rect in move_dests.chain(dirty.iter().copied()) {
            let clipped = RECT {
                left: rect.left.clamp(0, max_x),
                top: rect.top.clamp(0, max_y),
                right: rect.right.clamp(0, max_x),
                bottom: rect.bottom.clamp(0, max_y),
            };
            if clipped.right <= clipped.left || clipped.bottom <= clipped.top {
                continue;
            }
            if ignore.iter().any(|ig| {
                clipped.left >= ig.left
                    && clipped.top >= ig.top
                    && clipped.right <= ig.right
                    && clipped.bottom <= ig.bottom
            }) {
                self.skipped_rects += 1;
                continue;
            }
            let bx = D3D11_BOX {
                left: clipped.left as u32,
                top: clipped.top as u32,
                front: 0,
                right: clipped.right as u32,
                bottom: clipped.bottom as u32,
                back: 1,
            };
            unsafe {
                self.context.CopySubresourceRegion(
                    &self.mirror,
                    0,
                    clipped.left as u32,
                    clipped.top as u32,
                    0,
                    &source,
                    0,
                    Some(&bx),
                );
            }
            copied.push(clipped);
            changed = true;
        }
        self.moves = moves;
        self.dirty = dirty;
        self.copied = copied;
        Ok(if changed { Frame::Changed } else { Frame::Echo })
    }

    /// Fill `self.dirty` with the frame's dirty rects. Returns false when the OS gave no usable list.
    fn read_dirty_rects(&mut self) -> bool {
        let rect_size = std::mem::size_of::<RECT>();
        if self.dirty.is_empty() {
            self.dirty.resize(64, RECT::default());
        }
        for _ in 0..4 {
            let mut got = 0u32;
            let cap = (self.dirty.len() * rect_size) as u32;
            match unsafe {
                self.duplication
                    .GetFrameDirtyRects(cap, self.dirty.as_mut_ptr(), &mut got)
            } {
                Ok(()) => {
                    let n = (got as usize / rect_size).min(self.dirty.len());
                    self.dirty.truncate(n);
                    return true;
                }
                Err(e) if e.code() == DXGI_ERROR_MORE_DATA => {
                    let needed = (got as usize / rect_size).max(self.dirty.len() * 2);
                    self.dirty.resize(needed, RECT::default());
                }
                Err(_) => {
                    self.dirty.clear();
                    return false;
                }
            }
        }
        self.dirty.clear();
        false
    }

    /// Fill `self.moves` with the frame's move rects. Best effort: an empty list on failure.
    fn read_move_rects(&mut self) {
        let rect_size = std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>();
        if self.moves.is_empty() {
            self.moves.resize(8, DXGI_OUTDUPL_MOVE_RECT::default());
        }
        for _ in 0..4 {
            let mut got = 0u32;
            let cap = (self.moves.len() * rect_size) as u32;
            match unsafe {
                self.duplication
                    .GetFrameMoveRects(cap, self.moves.as_mut_ptr(), &mut got)
            } {
                Ok(()) => {
                    let n = (got as usize / rect_size).min(self.moves.len());
                    self.moves.truncate(n);
                    return;
                }
                Err(e) if e.code() == DXGI_ERROR_MORE_DATA => {
                    let needed = (got as usize / rect_size).max(self.moves.len() * 2);
                    self.moves.resize(needed, DXGI_OUTDUPL_MOVE_RECT::default());
                }
                Err(_) => {
                    self.moves.clear();
                    return;
                }
            }
        }
        self.moves.clear();
    }

    /// Recreate the mirror (and its SRV) in `format`, discarding the old content.
    /// The next dirty rects overwrite what changed; callers treat the frame that
    /// triggered this as a full change (all rects are copied as usual).
    fn rebuild_mirror(&mut self, format: DXGI_FORMAT) -> Result<()> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: self.width,
            Height: self.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut mirror: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut mirror))?;
            let mirror = mirror.ok_or_else(|| Error::from(E_FAIL))?;
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            self.device
                .CreateShaderResourceView(&mirror, None, Some(&mut srv))?;
            self.mirror = mirror;
            self.srv = srv.ok_or_else(|| Error::from(E_FAIL))?;
        }
        self.mirror_format = format;
        self.hdr = format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        Ok(())
    }

    /// Number of changed rectangles ignored so far (overlay echoes and cursor boxes).
    pub fn skipped_rects(&self) -> u32 {
        self.skipped_rects
    }

    /// QPC timestamp (same clock as `QueryPerformanceCounter`) of the desktop frame
    /// most recently returned by `AcquireNextFrame`; 0 when the last call timed out.
    /// Use it to measure capture-to-present latency:
    /// `(now_qpc - last_present_time()) / qpc_frequency`.
    pub fn last_present_time(&self) -> i64 {
        self.last_present_time
    }

    /// Dirty rects of the last acquired frame (diagnostics). Includes ignored ones.
    pub fn last_dirty(&self) -> &[RECT] {
        &self.dirty
    }

    /// Regions that were actually copied into the mirror by the last changed frame,
    /// with echo and cursor rects already removed. Use these to decide whether a
    /// re-blur is needed.
    pub fn last_copied(&self) -> &[RECT] {
        &self.copied
    }

    /// Move rects of the last acquired frame (diagnostics).
    pub fn last_moves(&self) -> &[DXGI_OUTDUPL_MOVE_RECT] {
        &self.moves
    }

    /// Texture view of the mirror, ready for the glass shader.
    pub fn srv(&self) -> &ID3D11ShaderResourceView {
        &self.srv
    }

    /// The mirror texture itself (for diagnostics / readback).
    pub fn mirror(&self) -> &ID3D11Texture2D {
        &self.mirror
    }

    /// Size of the duplicated output (and of the mirror texture) in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Where this output sits on the virtual desktop, in pixels.
    pub fn output_rect(&self) -> RECT {
        self.output_rect
    }

    /// True when the desktop is HDR: the mirror (and every copied frame) is
    /// `R16G16B16A16_FLOAT` holding scRGB-linear light, so the renderer must use a
    /// linear (non-sRGB) backdrop, see `BackdropEncoding::Linear` in `liquidglass-d3d11`.
    pub fn is_hdr(&self) -> bool {
        self.hdr
    }

    /// Raw DXGI format of the mirror: `B8G8R8A8_UNORM` (SDR) or
    /// `R16G16B16A16_FLOAT` (HDR).
    pub fn mirror_format(&self) -> i32 {
        self.mirror_format.0
    }
}

/// True when the error means the duplication session was lost (display mode
/// change, lock screen, another session taking over) and must be recreated.
pub fn is_access_lost(err: &Error) -> bool {
    err.code() == DXGI_ERROR_ACCESS_LOST
}
