//! GPU timing for the glass passes, built on D3D11 timestamp queries.
//!
//! Wrap the GPU work of one frame with [`GpuTimer::begin`] / [`GpuTimer::mark`] /
//! [`GpuTimer::end`], then poll [`GpuTimer::collect`] (non-blocking) to get the
//! milliseconds between consecutive marks.
//!
//! ```ignore
//! let mut timer = GpuTimer::new(&device.device)?;
//! timer.begin(&ctx);              // start of frame
//! timer.mark(&ctx);               // t0
//! renderer.update_blur_roi(..);   // blur passes
//! timer.mark(&ctx);               // t1 -> interval 0 = blur time
//! renderer.draw_glass(..);        // glass pass
//! timer.mark(&ctx);               // t2 -> interval 1 = glass time
//! timer.end(&ctx);
//! overlay.present();
//! while let Some(intervals) = timer.collect(&ctx) {
//!     // e.g. intervals = [blur_ms, glass_ms]
//! }
//! ```
//!
//! Reading is deferred: `collect` uses `D3D11_ASYNC_GETDATA_DONOTFLUSH`, returns
//! `None` while the GPU has not finished the frame, and never stalls the
//! pipeline. Frames whose timestamps are invalid (driver-reported disjoint
//! counter, or fewer than two marks) come back as an empty vector.

use std::collections::VecDeque;
use std::ffi::c_void;

use windows::core::{Error, Result};
use windows::Win32::Foundation::{E_FAIL, FALSE};
use windows::Win32::Graphics::Direct3D11::*;

/// Number of frames that can be in flight before the oldest slot is dropped.
const RING: usize = 8;
/// Maximum number of timestamps (marks) per frame.
pub const MAX_MARKS: usize = 4;

struct Slot {
    disjoint: ID3D11Query,
    stamps: Vec<ID3D11Query>,
}

#[derive(Clone, Copy)]
struct Inflight {
    slot: usize,
    marks: usize,
}

/// Non-blocking GPU pass timer (see module docs).
pub struct GpuTimer {
    slots: Vec<Slot>,
    inflight: VecDeque<Inflight>,
    next_slot: usize,
    active: Option<(usize, usize)>,
}

fn create_query(device: &ID3D11Device, kind: D3D11_QUERY) -> Result<ID3D11Query> {
    let desc = D3D11_QUERY_DESC {
        Query: kind,
        MiscFlags: 0,
    };
    let mut query: Option<ID3D11Query> = None;
    unsafe { device.CreateQuery(&desc, Some(&mut query))? };
    query.ok_or_else(|| Error::from(E_FAIL))
}

impl GpuTimer {
    /// Create the query ring on `device` (8 frames × 4 timestamps + disjoint counters).
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let mut slots = Vec::with_capacity(RING);
        for _ in 0..RING {
            let disjoint = create_query(device, D3D11_QUERY_TIMESTAMP_DISJOINT)?;
            let mut stamps = Vec::with_capacity(MAX_MARKS);
            for _ in 0..MAX_MARKS {
                stamps.push(create_query(device, D3D11_QUERY_TIMESTAMP)?);
            }
            slots.push(Slot { disjoint, stamps });
        }
        Ok(Self {
            slots,
            inflight: VecDeque::with_capacity(RING),
            next_slot: 0,
            active: None,
        })
    }

    /// Start timing a frame. Ignored if a frame is already open.
    pub fn begin(&mut self, context: &ID3D11DeviceContext) {
        if self.active.is_some() {
            return;
        }
        if self.inflight.len() == RING {
            // The caller did not collect for a full ring: drop the oldest frame.
            self.inflight.pop_front();
        }
        let slot = self.next_slot;
        self.next_slot = (self.next_slot + 1) % RING;
        unsafe { context.Begin(&self.slots[slot].disjoint) };
        self.active = Some((slot, 0));
    }

    /// Record a timestamp at the current point in the GPU command stream.
    /// Marks beyond [`MAX_MARKS`] in one frame are ignored.
    pub fn mark(&mut self, context: &ID3D11DeviceContext) {
        if let Some((slot, marks)) = self.active {
            if marks < MAX_MARKS {
                unsafe { context.End(&self.slots[slot].stamps[marks]) };
                self.active = Some((slot, marks + 1));
            }
        }
    }

    /// Close the current frame (after the last mark). Ignored if no frame is open.
    pub fn end(&mut self, context: &ID3D11DeviceContext) {
        if let Some((slot, marks)) = self.active.take() {
            unsafe { context.End(&self.slots[slot].disjoint) };
            self.inflight.push_back(Inflight { slot, marks });
        }
    }

    /// Try to read the oldest finished frame without stalling.
    ///
    /// Returns `None` if no frame is pending or the oldest one is not finished
    /// yet. Returns `Some(intervals)` in milliseconds between consecutive marks
    /// (`marks - 1` values); the vector is empty when the frame's timestamps
    /// were invalid (disjoint counter, or fewer than two marks) and should be
    /// skipped by the caller.
    pub fn collect(&mut self, context: &ID3D11DeviceContext) -> Option<Vec<f32>> {
        let front = *self.inflight.front()?;
        let slot = &self.slots[front.slot];
        let flags = D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32;

        // `GetData` maps S_FALSE (not ready) to Ok(()), so the output buffers are
        // pre-set to sentinels and checked afterwards.
        let mut disjoint = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT {
            Frequency: 0,
            Disjoint: FALSE,
        };
        let ok = unsafe {
            context.GetData(
                &slot.disjoint,
                Some(&mut disjoint as *mut _ as *mut c_void),
                std::mem::size_of::<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>() as u32,
                flags,
            )
        }
        .is_ok();
        if !ok || disjoint.Frequency == 0 {
            return None;
        }
        let frame = self.inflight.pop_front()?;
        if disjoint.Disjoint.as_bool() || frame.marks < 2 || disjoint.Frequency == 0 {
            return Some(Vec::new());
        }
        let mut ticks = [u64::MAX; MAX_MARKS];
        for (i, slot) in ticks.iter_mut().enumerate().take(frame.marks) {
            let mut t = u64::MAX;
            if unsafe {
                context.GetData(
                    &self.slots[frame.slot].stamps[i],
                    Some(&mut t as *mut _ as *mut c_void),
                    std::mem::size_of::<u64>() as u32,
                    flags,
                )
            }
            .is_err()
            {
                return Some(Vec::new());
            }
            *slot = t;
        }
        let freq = disjoint.Frequency as f64;
        let mut out = Vec::with_capacity(frame.marks - 1);
        for i in 0..frame.marks - 1 {
            let (a, b) = (ticks[i], ticks[i + 1]);
            if a == u64::MAX || b == u64::MAX || b < a {
                return Some(Vec::new());
            }
            out.push(((b - a) as f64 * 1000.0 / freq) as f32);
        }
        Some(out)
    }

    /// Number of frames recorded but not yet collected.
    pub fn pending(&self) -> usize {
        self.inflight.len()
    }
}
