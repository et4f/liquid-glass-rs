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
//!
//! Rectangles alone cannot tell an echo from a real change happening *underneath*
//! the overlay (typing in a window below it, an IME candidate list, an animation).
//! When the caller hides the overlay from capture (`WDA_EXCLUDEFROMCAPTURE`) the
//! duplicated surface holds the real desktop below it, so
//! [`DesktopCapture::set_verify_ignored_changes`] lets a compute pass compare the
//! ignored rectangles pixel by pixel against the mirror: equal pixels are an echo,
//! different pixels are a real change that is copied like any other.

#![warn(missing_docs)]

pub mod wgc;

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use windows::core::{Error, Interface, Result, PCSTR};
use windows::Win32::Foundation::{E_FAIL, POINT, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, ID3DInclude};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11ClassLinkage, ID3D11ComputeShader, ID3D11Device, ID3D11DeviceContext,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11UnorderedAccessView,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD, D3D11_TEX2D_UAV, D3D11_TEXTURE2D_DESC,
    D3D11_UAV_DIMENSION_TEXTURE2D, D3D11_UNORDERED_ACCESS_VIEW_DESC,
    D3D11_UNORDERED_ACCESS_VIEW_DESC_0, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
    DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
    DXGI_FORMAT_R32_UINT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIOutput1, IDXGIOutput5, IDXGIOutput6, IDXGIOutputDuplication, IDXGIResource,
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
    /// The desktop did not change outside the ignored rectangles. The mirror was
    /// left untouched. With [`DesktopCapture::set_verify_ignored_changes`] enabled,
    /// the ignored rectangles were also compared against the mirror and were
    /// bit-identical, so this is a confirmed echo (or a pointer-only frame).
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
    mirror_ready: bool,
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
    /// Compare ignored rectangles against the mirror before calling a frame an echo.
    verify_ignored: bool,
    /// Compare ordinary dirty/move rects against the mirror before accepting them.
    verify_all: bool,
    /// Lazily created compute pass used by `verify_ignored`.
    verifier: Option<EchoVerifier>,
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
            // Request FP16 explicitly on HDR outputs, but select the renderer
            // encoding from the negotiated texture format, even on fallback.
            let hdr_output = output
                .cast::<IDXGIOutput6>()
                .and_then(|o| o.GetDesc1())
                .is_ok_and(|d| is_hdr_color_space(d.ColorSpace));
            let duplication = if hdr_output {
                output
                    .cast::<IDXGIOutput5>()
                    .and_then(|o| {
                        o.DuplicateOutput1(
                            device,
                            0,
                            &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM],
                        )
                    })
                    .or_else(|_| output1.DuplicateOutput(device))?
            } else {
                output1.DuplicateOutput(device)?
            };
            let desc: DXGI_OUTDUPL_DESC = duplication.GetDesc();
            let width = desc.ModeDesc.Width;
            let height = desc.ModeDesc.Height;
            if width == 0 || height == 0 {
                return Err(Error::from(E_FAIL));
            }
            let mirror_format = desc.ModeDesc.Format;
            let hdr = mirror_format == DXGI_FORMAT_R16G16B16A16_FLOAT;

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
                mirror_ready: false,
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
                verify_ignored: false,
                verify_all: false,
                verifier: None,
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
    /// The first desktop frame seeds the full mirror. Subsequent changes use
    /// incremental copies whenever both dirty and move metadata are available.
    ///
    /// With [`set_verify_ignored_changes`](Self::set_verify_ignored_changes) enabled, the
    /// ignored rectangles are compared against the mirror instead of being skipped
    /// blindly, so real changes underneath the overlay are not dropped (see there).
    pub fn acquire(&mut self, timeout_ms: u32, ignore: &[RECT]) -> Result<Frame> {
        self.last_present_time = 0;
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

    /// Verify ignored rectangles instead of skipping them blindly. Default: `false`.
    ///
    /// Only enable this when the overlay is hidden from capture
    /// (`WDA_EXCLUDEFROMCAPTURE`): then the duplicated surface contains the real
    /// desktop *below* the overlay, so a frame whose changes all fall inside
    /// `ignore` can be classified exactly by comparing those pixels against the
    /// mirror on the GPU:
    ///
    /// * identical pixels -> our own presentation echoing back ([`Frame::Echo`]);
    /// * any differing pixel -> a real change under the overlay (typing, an IME
    ///   candidate list, an animation). The rectangles are copied into the mirror
    ///   and the frame is reported as [`Frame::Changed`].
    ///
    /// Without verification, such changes are dropped and the mirror keeps showing
    /// stale content inside the overlay rectangle. Do not enable it when the
    /// overlay is itself part of the captured image: every present would then look
    /// like a difference and redraw forever.
    ///
    /// The comparison is one compute dispatch per ignored rectangle plus a 4-byte
    /// read-back, and only runs on frames that would otherwise have been an echo.
    /// If the device cannot run it (no compute support, shader error) the capture
    /// silently falls back to the rectangle-only filter.
    pub fn set_verify_ignored_changes(&mut self, enabled: bool) {
        self.verify_ignored = enabled;
        if !enabled && !self.verify_all {
            self.verifier = None;
        }
    }

    /// Verify every changed rectangle against the mirror before accepting it as a
    /// change. Default: `false`.
    ///
    /// Only enable this when the overlay is hidden from capture: the duplicated
    /// surface then omits every capture-excluded window, while the compositor still
    /// reports those windows' rectangles as dirty. That includes a *second*
    /// glass overlay of this library on the same output: presenting it dirties its
    /// window rectangle in every other client's duplication stream even though the
    /// captured pixels did not change. Without verification such a frame is
    /// reported as [`Frame::Changed`] with the other overlay's rectangle, which
    /// triggers a blur and a redraw and lets two overlapping overlays wake each
    /// other forever.
    ///
    /// With verification on, the candidate rectangles are compared bit for bit
    /// against the mirror (one compute dispatch for all of them, one 4-byte
    /// read-back) and the frame is reported as [`Frame::Echo`] when nothing
    /// differs; rectangles are copied only when at least one pixel differs. If the
    /// verification pass is unavailable (no compute support, shader error) the
    /// capture falls back to accepting every rectangle, i.e. the old behaviour.
    ///
    /// Like [`set_verify_ignored_changes`](Self::set_verify_ignored_changes) this
    /// must stay off when the overlay is itself part of the captured image.
    pub fn set_verify_all_changes(&mut self, enabled: bool) {
        self.verify_all = enabled;
        if !enabled && !self.verify_ignored {
            self.verifier = None;
        }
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
        if (src_desc.Width, src_desc.Height) != self.size() {
            return Err(Error::from(DXGI_ERROR_ACCESS_LOST));
        }
        if src_desc.Format != self.mirror_format {
            self.rebuild_mirror(src_desc.Format)?;
        }

        let have_dirty = self.read_dirty_rects();
        let have_moves = self.read_move_rects();
        if !self.mirror_ready || !have_dirty || !have_moves {
            // Never compare against uninitialised pixels. The overlay uses
            // last_copied() to decide whether its blur cache is still valid.
            unsafe { self.context.CopyResource(&self.mirror, &source) };
            self.mirror_ready = true;
            self.copied.clear();
            self.copied.push(RECT {
                left: 0,
                top: 0,
                right: self.width as i32,
                bottom: self.height as i32,
            });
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
        // Clipped rects that fell entirely inside `ignore` are held back; rects outside
        // it are candidates for copying (and for verification when `verify_all` is on).
        let mut ignored: Vec<RECT> = Vec::new();
        let mut outside: Vec<RECT> = Vec::new();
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
                ignored.push(clipped);
            } else {
                outside.push(clipped);
            }
        }
        self.moves = moves;
        self.dirty = dirty;

        let need_verify = (self.verify_all && !outside.is_empty())
            || (self.verify_ignored && !ignored.is_empty());
        let src_srv = if need_verify {
            self.source_srv(&source)
        } else {
            None
        };

        if !outside.is_empty() {
            // With the overlay excluded from capture, dirty rects can also come from
            // other capture-excluded windows (another glass overlay, protected content)
            // whose pixels never change in the duplicated surface. Verify the pixels
            // so those frames do not trigger redraws; if verification is unavailable
            // fall back to accepting the rects.
            let keep = if self.verify_all {
                !matches!(self.rects_differ(src_srv.as_ref(), &outside), Some(false))
            } else {
                true
            };
            if keep {
                for rect in outside {
                    self.copy_rect(&source, rect);
                    copied.push(rect);
                }
                changed = true;
            }
        }

        if !ignored.is_empty() {
            // Everything here lies inside the ignore set: either our own presentation
            // echoed back, or a real change below the overlay. When the overlay is
            // excluded from capture the duplicated surface holds the real desktop below
            // it, so comparing pixels tells the two apart.
            let real_change = self.verify_ignored
                && matches!(self.rects_differ(src_srv.as_ref(), &ignored), Some(true));
            if real_change {
                for rect in ignored {
                    self.copy_rect(&source, rect);
                    copied.push(rect);
                }
                changed = true;
            } else {
                self.skipped_rects = self.skipped_rects.wrapping_add(ignored.len() as u32);
            }
        }

        self.copied = copied;
        Ok(if changed { Frame::Changed } else { Frame::Echo })
    }

    /// Copy one clipped, output-local rectangle from `source` into the mirror.
    fn copy_rect(&self, source: &ID3D11Texture2D, rect: RECT) {
        let bx = D3D11_BOX {
            left: rect.left as u32,
            top: rect.top as u32,
            front: 0,
            right: rect.right as u32,
            bottom: rect.bottom as u32,
            back: 1,
        };
        unsafe {
            self.context.CopySubresourceRegion(
                &self.mirror,
                0,
                rect.left as u32,
                rect.top as u32,
                0,
                source,
                0,
                Some(&bx),
            );
        }
    }

    /// Shader resource view of the frame's duplicated surface, for verification.
    fn source_srv(&self, source: &ID3D11Texture2D) -> Option<ID3D11ShaderResourceView> {
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        unsafe {
            self.device
                .CreateShaderResourceView(source, None, Some(&mut srv))
        }
        .ok()?;
        srv
    }

    /// Compare `rects` of `source` against the mirror. `Some(true)` when at least one
    /// pixel differs, `Some(false)` when they are identical, `None` when verification is
    /// unavailable (the caller then keeps the old rectangle-only behaviour).
    fn rects_differ(
        &mut self,
        src_srv: Option<&ID3D11ShaderResourceView>,
        rects: &[RECT],
    ) -> Option<bool> {
        let src_srv = src_srv?;
        if self.verifier.is_none() {
            match EchoVerifier::new(&self.device) {
                Ok(v) => self.verifier = Some(v),
                Err(_) => {
                    // No compute support (or shader compile failure): stay on the
                    // rectangle-only filter rather than failing frames.
                    self.verify_ignored = false;
                    self.verify_all = false;
                    return None;
                }
            }
        }
        let verifier = self.verifier.as_ref()?;
        verifier
            .any_difference(&self.context, src_srv, &self.srv, rects)
            .ok()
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

    /// A failed query is distinct from a successful query with no moves.
    fn read_move_rects(&mut self) -> bool {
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
                    return true;
                }
                Err(e) if e.code() == DXGI_ERROR_MORE_DATA => {
                    let needed = (got as usize / rect_size).max(self.moves.len() * 2);
                    self.moves.resize(needed, DXGI_OUTDUPL_MOVE_RECT::default());
                }
                Err(_) => {
                    self.moves.clear();
                    return false;
                }
            }
        }
        self.moves.clear();
        false
    }

    /// Recreate the mirror (and its SRV) in `format`, discarding the old content.
    /// The current frame will seed the entire replacement mirror.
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
        self.mirror_ready = false;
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

    /// True when capture delivers HDR: the mirror (and every copied frame) is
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

/// HLSL compute shader for [`EchoVerifier`]: bit-exact comparison of one rectangle
/// between two same-format textures (`float4` load keeps BGRA8 and FP16 both valid;
/// `asuint` compares the stored bits for all four channels).
const DIFF_SHADER: &str = r#"
cbuffer Rect : register(b0) { uint4 g_rect; }; // left, top, width, height
Texture2D<float4> g_src : register(t0);
Texture2D<float4> g_dst : register(t1);
RWTexture2D<uint> g_out : register(u0);

[numthreads(16, 16, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= g_rect.z || tid.y >= g_rect.w) return;
    uint2 p = g_rect.xy + tid.xy;
    float4 a = g_src.Load(int3((int)p.x, (int)p.y, 0));
    float4 b = g_dst.Load(int3((int)p.x, (int)p.y, 0));
    if (asuint(a.x) != asuint(b.x) || asuint(a.y) != asuint(b.y) ||
        asuint(a.z) != asuint(b.z) || asuint(a.w) != asuint(b.w)) {
        g_out[uint2(0, 0)] = 1;
    }
}
"#;

/// GPU pixel comparison used to tell an overlay echo from a real change below it.
struct EchoVerifier {
    cs: ID3D11ComputeShader,
    cb: ID3D11Buffer,
    out_tex: ID3D11Texture2D,
    uav: ID3D11UnorderedAccessView,
    staging: ID3D11Texture2D,
}

impl EchoVerifier {
    fn new(device: &ID3D11Device) -> Result<Self> {
        let entry_c = CString::new("CSMain").unwrap();
        let target_c = CString::new("cs_5_0").unwrap();
        let mut blob: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let compiled = unsafe {
            D3DCompile(
                DIFF_SHADER.as_ptr() as *const core::ffi::c_void,
                DIFF_SHADER.len(),
                PCSTR::null(),
                None,
                None::<&ID3DInclude>,
                PCSTR(entry_c.as_ptr() as *const u8),
                PCSTR(target_c.as_ptr() as *const u8),
                0,
                0,
                &mut blob,
                Some(&mut errors),
            )
        };
        if compiled.is_err() || blob.is_none() {
            if let Some(err) = &errors {
                let msg = unsafe { CStr::from_ptr(err.GetBufferPointer() as *const c_char) };
                eprintln!("echo verifier shader error: {}", msg.to_string_lossy());
            }
            return Err(Error::from(E_FAIL));
        }
        let blob = blob.unwrap();
        let bytes = unsafe {
            std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
        };
        unsafe {
            let mut cs: Option<ID3D11ComputeShader> = None;
            device.CreateComputeShader(bytes, None::<&ID3D11ClassLinkage>, Some(&mut cs))?;
            let cs = cs.ok_or_else(|| Error::from(E_FAIL))?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cb: Option<ID3D11Buffer> = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cb))?;
            let cb = cb.ok_or_else(|| Error::from(E_FAIL))?;

            // 1x1 R32_UINT result texture: any differing pixel sets it to 1.
            let out_desc = D3D11_TEXTURE2D_DESC {
                Width: 1,
                Height: 1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R32_UINT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut out_tex: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&out_desc, None, Some(&mut out_tex))?;
            let out_tex = out_tex.ok_or_else(|| Error::from(E_FAIL))?;

            let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_UINT,
                ViewDimension: D3D11_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_UAV { MipSlice: 0 },
                },
            };
            let mut uav: Option<ID3D11UnorderedAccessView> = None;
            device.CreateUnorderedAccessView(&out_tex, Some(&uav_desc), Some(&mut uav))?;
            let uav = uav.ok_or_else(|| Error::from(E_FAIL))?;

            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..out_desc
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
            let staging = staging.ok_or_else(|| Error::from(E_FAIL))?;

            Ok(Self {
                cs,
                cb,
                out_tex,
                uav,
                staging,
            })
        }
    }

    /// True when any pixel inside any rect of `rects` differs between `src` and `dst`.
    /// `src` and `dst` must have the same format and be at least as large as every rect.
    fn any_difference(
        &self,
        context: &ID3D11DeviceContext,
        src: &ID3D11ShaderResourceView,
        dst: &ID3D11ShaderResourceView,
        rects: &[RECT],
    ) -> Result<bool> {
        unsafe {
            context.ClearUnorderedAccessViewUint(&self.uav, &[0, 0, 0, 0]);
            context.CSSetShader(&self.cs, None);
            context.CSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            context.CSSetShaderResources(0, Some(&[Some(src.clone())]));
            context.CSSetShaderResources(1, Some(&[Some(dst.clone())]));
            let uav_slot: Option<ID3D11UnorderedAccessView> = Some(self.uav.clone());
            context.CSSetUnorderedAccessViews(0, 1, Some(&uav_slot as *const _), None);
            for rect in rects {
                let w = (rect.right - rect.left).max(0) as u32;
                let h = (rect.bottom - rect.top).max(0) as u32;
                if w == 0 || h == 0 {
                    continue;
                }
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
                let data = [rect.left.max(0) as u32, rect.top.max(0) as u32, w, h];
                std::ptr::copy_nonoverlapping(data.as_ptr(), mapped.pData as *mut u32, data.len());
                context.Unmap(&self.cb, 0);
                context.Dispatch(w.div_ceil(16), h.div_ceil(16), 1);
            }
            // Unbind everything before copying out and before the caller writes the mirror.
            let no_srvs: [Option<ID3D11ShaderResourceView>; 2] = [None, None];
            context.CSSetShaderResources(0, Some(&no_srvs));
            let no_uav: Option<ID3D11UnorderedAccessView> = None;
            context.CSSetUnorderedAccessViews(0, 1, Some(&no_uav as *const _), None);
            let no_cbs: [Option<ID3D11Buffer>; 1] = [None];
            context.CSSetConstantBuffers(0, Some(&no_cbs));
            context.CSSetShader(None::<&ID3D11ComputeShader>, None);

            context.CopyResource(&self.staging, &self.out_tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let value = *(mapped.pData as *const u32);
            context.Unmap(&self.staging, 0);
            Ok(value != 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use liquidglass_d3d11::Device;
    use windows::Win32::Graphics::Direct3D11::D3D11_SUBRESOURCE_DATA;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    fn textured(
        device: &ID3D11Device,
        format: DXGI_FORMAT,
        w: u32,
        h: u32,
        bpp: usize,
        data: Vec<u8>,
    ) -> (ID3D11Texture2D, ID3D11ShaderResourceView) {
        assert_eq!(data.len(), (w * h) as usize * bpp);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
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
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: data.as_ptr() as *const core::ffi::c_void,
            SysMemPitch: w * bpp as u32,
            SysMemSlicePitch: 0,
        };
        unsafe {
            let mut tex: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                .unwrap();
            let tex = tex.unwrap();
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))
                .unwrap();
            (tex, srv.unwrap())
        }
    }

    #[test]
    fn diff_detects_real_changes_inside_the_ignored_rect() {
        let Ok(device) = Device::new() else {
            eprintln!("no D3D11 device available; skipping");
            return;
        };
        let (w, h) = (64u32, 64u32);
        let base: Vec<u8> = (0..w * h)
            .flat_map(|i| [i as u8, 0x20, 0x40, 0xff])
            .collect();
        let mut changed = base.clone();
        let idx = ((10 * w + 10) * 4) as usize;
        changed[idx] ^= 0x01;
        let mut outside = base.clone();
        let idx = ((50 * w + 50) * 4) as usize;
        outside[idx] ^= 0x80;

        let (_ta, sa) = textured(
            &device.device,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            w,
            h,
            4,
            base.clone(),
        );
        let (_tb, sb) = textured(
            &device.device,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            w,
            h,
            4,
            base.clone(),
        );
        let (_tc, sc) = textured(&device.device, DXGI_FORMAT_B8G8R8A8_UNORM, w, h, 4, changed);
        let (_td, sd) = textured(&device.device, DXGI_FORMAT_B8G8R8A8_UNORM, w, h, 4, outside);

        let verifier = EchoVerifier::new(&device.device).unwrap();
        let rect = RECT {
            left: 8,
            top: 8,
            right: 24,
            bottom: 24,
        };
        let identical = verifier
            .any_difference(&device.context, &sa, &sb, &[rect])
            .unwrap();
        assert!(!identical, "identical pixels must compare equal");
        let one_bit = verifier
            .any_difference(&device.context, &sa, &sc, &[rect])
            .unwrap();
        assert!(one_bit, "a single changed bit inside the rect must be seen");
        let elsewhere = verifier
            .any_difference(&device.context, &sa, &sd, &[rect])
            .unwrap();
        assert!(!elsewhere, "pixels outside the rect must not count");
        // A second call must return to "no difference" (the result is cleared per call).
        let again = verifier
            .any_difference(&device.context, &sa, &sb, &[rect])
            .unwrap();
        assert!(!again, "result must be reset between calls");
    }

    #[test]
    fn diff_works_on_fp16_scrgb_textures() {
        let Ok(device) = Device::new() else {
            eprintln!("no D3D11 device available; skipping");
            return;
        };
        let (w, h) = (32u32, 32u32);
        let base: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let v = ((i % 7) as u16) << 8 | 0x3c;
                let mut b = [0u8; 8];
                b[0..2].copy_from_slice(&v.to_le_bytes());
                b[2..4].copy_from_slice(&v.to_le_bytes());
                b[4..6].copy_from_slice(&v.to_le_bytes());
                b[6..8].copy_from_slice(&0x3c00u16.to_le_bytes());
                b
            })
            .collect();
        let mut changed = base.clone();
        changed[((5 * w + 9) * 8 + 1) as usize] ^= 0x40;
        let (_ta, sa) = textured(
            &device.device,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            w,
            h,
            8,
            base,
        );
        let (_tb, sb) = textured(
            &device.device,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            w,
            h,
            8,
            changed,
        );
        let verifier = EchoVerifier::new(&device.device).unwrap();
        let rect = RECT {
            left: 0,
            top: 0,
            right: 32,
            bottom: 32,
        };
        assert!(verifier
            .any_difference(&device.context, &sa, &sb, &[rect])
            .unwrap());
    }
}
