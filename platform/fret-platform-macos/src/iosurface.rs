//! Main-thread, zero-copy CPU presentation through a private Core Animation layer.
use std::cell::Cell;
use std::time::{Duration, Instant};
use std::{fmt, ptr, slice};

use objc2::{MainThreadMarker, rc::Retained};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CGPoint};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfacePurgeabilityState as Purge, IOSurfaceRef,
    kIOSurfaceBytesPerElement, kIOSurfaceColorSpace, kIOSurfaceHeight, kIOSurfacePixelFormat,
    kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityTopLeft};
use raw_window_handle::RawWindowHandle;

const MAX_SURFACES: usize = 3;
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const WAIT_LIMIT: Duration = Duration::from_millis(4);
const IDLE_DELAY: Duration = Duration::from_millis(100);
const SPARE_DELAY: Duration = Duration::from_secs(2);

// A zero delay yields the CPU. Once the budget expires, drop this frame.
fn acquire_delay(attempt: usize, elapsed: Duration) -> Option<Duration> {
    let remaining = WAIT_LIMIT.saturating_sub(elapsed);
    if remaining.is_zero() {
        None
    } else if attempt < 8 {
        Some(Duration::ZERO)
    } else {
        Some(remaining.min(Duration::from_micros(250)))
    }
}

/// Physical layout and damage history of a locked BGRA8 sRGB frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IosurfaceFrameMeta {
    /// Visible width in pixels, excluding row padding.
    pub width: u32,
    /// Visible height in pixels.
    pub height: u32,
    /// Byte offset between adjacent rows, including any alignment padding.
    pub bytes_per_row: usize,
    /// Age in successful presentations. One denotes the last presented frame,
    /// two its predecessor, and zero requires a full repaint (new, resized,
    /// reclaimed, invalidated or incompletely painted storage).
    pub buffer_age: usize,
}

/// Presents CPU-painted BGRA8 sRGB pixels directly from up to three IOSurfaces.
///
/// The presenter owns a child layer and stays on the AppKit main thread. Keep
/// the view attached while presenting and drop the presenter before replacing
/// the view's backing layer. Dropping it removes only the child layer.
pub struct IosurfacePresenter {
    _main: MainThreadMarker,
    layer: Retained<CALayer>,
    width: u32,
    height: u32,
    backing_scale: f64,
    ring: Ring,
}

impl fmt::Debug for IosurfacePresenter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IosurfacePresenter")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("backing_scale", &self.backing_scale)
            .field("surfaces", &self.ring.surfaces.len())
            .field("serial", &self.ring.serial)
            .field("shown", &self.ring.shown)
            .field("spare", &self.ring.spare)
            .finish_non_exhaustive()
    }
}

fn transaction(update: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    update();
    CATransaction::commit();
}

fn size_layer(layer: &CALayer, root: &CALayer, scale: f64) {
    layer.setFrame(root.bounds());
    layer.setContentsScale(if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    });
}

// A paint callback may spin a nested event loop or call another presenter.
thread_local! {
    static PRESENTING: Cell<bool> = const { Cell::new(false) };
}

struct PresentGuard;

impl PresentGuard {
    fn enter() -> Result<Self, String> {
        if PRESENTING.replace(true) {
            return Err("reentrant present".into());
        }
        Ok(Self)
    }
}

impl Drop for PresentGuard {
    fn drop(&mut self) {
        PRESENTING.set(false);
    }
}

impl IosurfacePresenter {
    /// Attach to a live AppKit window's content view or one of its descendants.
    /// Dimensions are physical pixels. Pass the window's native backing scale
    /// in pixels per point (`window.scale_factor()` or `root.contentsScale()`).
    /// UI zoom belongs in the painted pixels and must be excluded from this scale.
    /// Invalid scales fall back to one. Either dimension may be zero to suspend painting.
    ///
    /// Returns an error off the main thread, for a non-AppKit or unattached
    /// handle, or if AppKit cannot provide a backing layer.
    pub fn new(
        handle: RawWindowHandle,
        width: u32,
        height: u32,
        backing_scale: f64,
    ) -> Result<Self, String> {
        let main = MainThreadMarker::new().ok_or("presentation requires the AppKit main thread")?;
        let RawWindowHandle::AppKit(handle) = handle else {
            return Err("expected an AppKit window handle".into());
        };
        let view = crate::window::find_view(main, handle)
            .ok_or("AppKit view is not attached to a window")?;
        view.setWantsLayer(true);
        let root = view.layer().ok_or("AppKit view has no backing layer")?;
        let layer = CALayer::new();
        transaction(|| {
            layer.setAnchorPoint(CGPoint::ZERO);
            layer.setGeometryFlipped(true);
            // SAFETY: QuartzCore exports this immutable gravity constant.
            layer.setContentsGravity(unsafe { kCAGravityTopLeft });
            layer.setOpaque(true);
            size_layer(&layer, &root, backing_scale);
            root.addSublayer(&layer);
        });
        Ok(Self {
            _main: main,
            layer,
            width,
            height,
            backing_scale,
            ring: Ring::default(),
        })
    }

    /// Match the parent bounds using the window's native backing scale in pixels
    /// per point (`window.scale_factor()` or `root.contentsScale()`), excluding UI zoom.
    /// A physical resize forces a full repaint. The last frame stays visible
    /// until the next successful presentation unless either dimension is zero.
    /// A scale-only change preserves the pixels. Invalid scales fall back to one.
    pub fn resize(&mut self, width: u32, height: u32, backing_scale: f64) {
        let changed = (width, height) != (self.width, self.height);
        self.backing_scale = backing_scale;
        transaction(|| {
            if let Some(root) = self.layer.superlayer() {
                size_layer(&self.layer, &root, self.backing_scale);
            }
            if width == 0 || height == 0 {
                // SAFETY: nil clears the layer's retained contents.
                unsafe { self.layer.setContents(None) };
            }
        });
        if changed {
            self.width = width;
            self.height = height;
            // The layer retains its displayed IOSurface independently of the ring.
            self.ring = Ring::default();
        }
    }

    /// Discard the damage history of every cached buffer without reallocating.
    pub fn invalidate(&mut self) {
        self.ring.invalidate();
    }

    /// Paint directly into a locked, top-left-origin slice of `bytes_per_row * height`
    /// bytes. Each pixel is `[B, G, R, A]` in sRGB. Respect the stride and repaint
    /// the entire frame at age zero. Return `true` from `paint` to publish the frame.
    ///
    /// Returns `Ok(false)` on cancellation, zero size, or if no writable buffer
    /// becomes available within the 4 ms wait budget. Only `Ok(true)` advances
    /// damage history. A cancelled or panicking callback invalidates its buffer.
    /// Nested presentations on this thread and native surface failures return errors.
    pub fn present<F>(&mut self, paint: F) -> Result<bool, String>
    where
        F: FnOnce(&mut [u8], IosurfaceFrameMeta) -> bool,
    {
        let _guard = PresentGuard::enter()?;
        if self.width == 0 || self.height == 0 {
            return Ok(false);
        }
        let Some(index) = self.ring.acquire(self.width, self.height)? else {
            return Ok(false);
        };
        let surface = &mut self.ring.surfaces[index];
        if !surface.paint(self.ring.serial, paint)? {
            return Ok(false);
        }
        transaction(|| {
            // The parent can move or resize without a change in pixel dimensions.
            if let Some(root) = self.layer.superlayer() {
                size_layer(&self.layer, &root, self.backing_scale);
            }
            // SAFETY: CALayer accepts and retains a bridged IOSurface. The
            // write lock and the exclusive pixel borrow ended inside paint.
            unsafe { self.layer.setContents(Some((*surface.raw).as_ref())) };
        });
        self.ring.committed(index, Instant::now());
        Ok(true)
    }

    /// Next time to call [`Self::mark_idle_purgeable`], or `None` when no
    /// undisplayed buffer needs reclamation. Busy buffers retry after 100 ms.
    pub fn next_idle_purge_deadline(&self) -> Option<Instant> {
        self.ring.next_idle_purge_deadline()
    }

    /// After 100 ms idle, allow reclamation of cold buffers. After two seconds
    /// include the spare. Never mark the visible buffer here. Returns whether
    /// any buffer became volatile during this call.
    pub fn mark_idle_purgeable(&mut self, now: Instant) -> bool {
        self.ring.mark_idle(now)
    }

    /// Invalidate all buffers while hidden and allow reclamation of any buffer
    /// no longer in use, including the visible one. Present again on reveal.
    pub fn mark_occluded_purgeable(&mut self) {
        self.ring.mark_occluded();
    }
}

impl Drop for IosurfacePresenter {
    fn drop(&mut self) {
        transaction(|| {
            // SAFETY: nil clears the layer's retained contents.
            unsafe { self.layer.setContents(None) };
            self.layer.removeFromSuperlayer();
        });
    }
}

#[derive(Default)]
struct Ring {
    surfaces: Vec<Surface>,
    shown: Option<usize>,
    spare: Option<usize>,
    next: usize,
    serial: usize,
    last_present: Option<Instant>,
    last_idle_check: Option<Instant>,
}

impl Ring {
    fn invalidate(&mut self) {
        for surface in &mut self.surfaces {
            surface.drawn = 0;
        }
    }

    fn acquire(&mut self, width: u32, height: u32) -> Result<Option<usize>, String> {
        let start = Instant::now();
        let mut attempt = 0;
        loop {
            // A just-committed layer can still be pending submission even if
            // WindowServer hasn't incremented the surface use count yet.
            let free = |i: &usize| Some(*i) != self.shown && !self.surfaces[*i].raw.is_in_use();
            let len = self.surfaces.len();
            if let Some(index) = self
                .spare
                .filter(free)
                .or_else(|| (0..len).map(|i| (self.next + i) % len).find(free))
            {
                return Ok(Some(index));
            }
            if len < MAX_SURFACES {
                self.surfaces.push(Surface::new(width, height)?);
                return Ok(Some(len));
            }
            match acquire_delay(attempt, start.elapsed()) {
                None => return Ok(None),
                Some(Duration::ZERO) => std::thread::yield_now(),
                Some(delay) => std::thread::sleep(delay),
            }
            attempt += 1;
        }
    }

    fn committed(&mut self, index: usize, now: Instant) {
        if self.serial == usize::MAX {
            self.invalidate();
            self.serial = 0;
        }
        self.serial += 1;
        self.surfaces[index].drawn = self.serial;
        self.spare = self.shown.replace(index);
        self.next = (index + 1) % MAX_SURFACES;
        self.last_present = Some(now);
        self.last_idle_check = None;
    }

    fn next_idle_purge_deadline(&self) -> Option<Instant> {
        let last = self.last_present?;
        if self.surfaces.len() <= 1 {
            return None;
        }
        self.surfaces
            .iter()
            .enumerate()
            .filter(|(i, surface)| Some(*i) != self.shown && !surface.volatile)
            .map(|(i, _)| {
                let due = last
                    + if Some(i) == self.spare {
                        SPARE_DELAY
                    } else {
                        IDLE_DELAY
                    };
                // Only defer buffers already due at the last attempt. A busy
                // cold buffer must not delay the spare's first opportunity.
                match self.last_idle_check {
                    Some(check) if check >= due => check + IDLE_DELAY,
                    _ => due,
                }
            })
            .min()
    }

    fn mark_idle(&mut self, now: Instant) -> bool {
        let Some(last) = self.last_present else {
            return false;
        };
        let idle = now.saturating_duration_since(last);
        if idle < IDLE_DELAY {
            return false;
        }
        self.last_idle_check = Some(now);
        let mut changed = false;
        for (i, surface) in self.surfaces.iter_mut().enumerate() {
            if Some(i) != self.shown && (Some(i) != self.spare || idle >= SPARE_DELAY) {
                changed |= surface.mark_volatile();
            }
        }
        changed
    }

    fn mark_occluded(&mut self) {
        self.invalidate();
        for surface in &mut self.surfaces {
            surface.mark_volatile();
        }
    }
}

struct Surface {
    raw: CFRetained<IOSurfaceRef>,
    drawn: usize,
    volatile: bool,
}

impl Surface {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        // Reject unrepresentable slices before asking the kernel to allocate.
        pixel_len(width as usize * 4, height as usize)?;
        // SAFETY: These are immutable framework property keys, all numeric.
        let keys = unsafe {
            [
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfaceBytesPerElement,
                kIOSurfacePixelFormat,
            ]
        };
        let numbers = [width, height, 4, BGRA].map(|n| CFNumber::new_i64(i64::from(n)));
        let properties = CFDictionary::from_slices(&keys, &numbers.each_ref().map(|n| &**n));
        // SAFETY: The dictionary contains CFString keys and CFNumber values
        // describing a single, tightly packed BGRA pixel per element.
        let raw =
            unsafe { IOSurfaceRef::new(properties.as_opaque()) }.ok_or("IOSurfaceCreate failed")?;
        if raw.width() != width as usize
            || raw.height() != height as usize
            || raw.bytes_per_element() != 4
            || raw.pixel_format() != BGRA
            || raw.bytes_per_row() < width as usize * 4
        {
            return Err("unexpected IOSurface layout".into());
        }
        // SAFETY: IOSurface accepts a named color space as a CFString attachment.
        unsafe { raw.set_value(kIOSurfaceColorSpace, kCGColorSpaceSRGB) };
        Ok(Self {
            raw,
            drawn: 0,
            volatile: false,
        })
    }

    fn set_purgeable(&mut self, state: Purge) -> Result<Purge, String> {
        let mut old = 0;
        // SAFETY: The output is a writable u32 for this synchronous call.
        let status = unsafe { self.raw.set_purgeable(state.bits(), &mut old) };
        if status != 0 {
            return Err(format!("IOSurfaceSetPurgeable failed: {status}"));
        }
        self.volatile = state == Purge::PurgeableVolatile || state == Purge::PurgeableEmpty;
        let old = Purge(old);
        if old == Purge::PurgeableEmpty {
            self.drawn = 0;
        }
        Ok(old)
    }

    fn mark_volatile(&mut self) -> bool {
        if self.volatile || self.raw.is_in_use() {
            return false;
        }
        self.set_purgeable(Purge::PurgeableVolatile) == Ok(Purge::PurgeableNonVolatile)
    }

    fn paint(
        &mut self,
        serial: usize,
        paint: impl FnOnce(&mut [u8], IosurfaceFrameMeta) -> bool,
    ) -> Result<bool, String> {
        if self.volatile {
            self.set_purgeable(Purge::PurgeableNonVolatile)?;
        }
        let raw = &*self.raw;
        // SAFETY: A null seed is supported. The guard pairs every successful
        // lock with an unlock using the same options, including during unwind.
        let status = unsafe { raw.lock(IOSurfaceLockOptions::empty(), ptr::null_mut()) };
        if status != 0 {
            return Err(format!("IOSurfaceLock failed: {status}"));
        }
        let mut status = 0;
        let lock = WriteLock {
            raw,
            status: &mut status,
        };
        let stride = raw.bytes_per_row();
        let len = pixel_len(stride, raw.height())?;
        if len > raw.alloc_size() {
            return Err("IOSurface rows exceed allocation".into());
        }
        let meta = IosurfaceFrameMeta {
            width: raw.width() as u32,
            height: raw.height() as u32,
            bytes_per_row: stride,
            buffer_age: buffer_age(serial, self.drawn),
        };
        // A cancelled or unwinding paint may already have overwritten pixels.
        // Only Ring::committed can make this history valid again.
        self.drawn = 0;
        // SAFETY: base_address checks for null and returns NonNull. This
        // private, non-planar allocation is locked, nonvolatile and not in use.
        // The checked slice includes row padding and cannot escape the callback.
        let pixels =
            unsafe { slice::from_raw_parts_mut(raw.base_address().cast::<u8>().as_ptr(), len) };
        let commit = paint(pixels, meta);
        drop(lock);
        if status != 0 {
            return Err(format!("IOSurfaceUnlock failed: {status}"));
        }
        Ok(commit)
    }
}

struct WriteLock<'a> {
    raw: &'a IOSurfaceRef,
    status: &'a mut i32,
}

impl Drop for WriteLock<'_> {
    fn drop(&mut self) {
        // SAFETY: This guard owns one write lock. No seed is requested.
        *self.status = unsafe {
            self.raw
                .unlock(IOSurfaceLockOptions::empty(), ptr::null_mut())
        };
    }
}

fn pixel_len(stride: usize, height: usize) -> Result<usize, String> {
    stride
        .checked_mul(height)
        .filter(|&n| n <= isize::MAX as usize)
        .ok_or_else(|| "IOSurface pixel length overflow".into())
}

fn buffer_age(serial: usize, drawn: usize) -> usize {
    if drawn == 0 { 0 } else { serial - drawn + 1 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::CFString;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn worker_thread_rejects_handles_before_calling_appkit() {
        let handle = raw_window_handle::AppKitWindowHandle::new(ptr::NonNull::dangling());
        let err = IosurfacePresenter::new(handle.into(), 1, 1, 1.0).unwrap_err();
        assert!(err.contains("main thread"));
    }

    #[test]
    fn age_counts_successful_presentations_inclusively() {
        assert_eq!(buffer_age(5, 0), 0);
        assert_eq!(buffer_age(5, 5), 1);
        assert_eq!(buffer_age(5, 4), 2);
        assert_eq!(buffer_age(5, 1), 5);
    }

    #[test]
    fn reject_lengths_exceeding_slice_or_address_space_limits() {
        assert!(pixel_len(usize::MAX, 2).is_err());
        assert!(pixel_len(isize::MAX as usize + 1, 1).is_err());
    }

    #[test]
    fn bgra_srgb_round_trip_includes_row_padding() {
        let mut surface = Surface::new(17, 3).unwrap();
        // SAFETY: Both constants are exported immutable CFStrings.
        let (key, srgb) = unsafe { (kIOSurfaceColorSpace, kCGColorSpaceSRGB) };
        let tag = surface.raw.value(key).unwrap();
        assert_eq!(tag.downcast_ref::<CFString>(), Some(srgb));
        assert_eq!(surface.raw.pixel_format().to_be_bytes(), *b"BGRA");
        let pixel = [12, 34, 56, 255];
        assert!(
            surface
                .paint(0, |bytes, frame| {
                    assert_eq!((frame.width, frame.height, frame.buffer_age), (17, 3, 0));
                    assert!(frame.bytes_per_row >= 17 * 4);
                    assert_eq!(bytes.len(), frame.bytes_per_row * 3);
                    for row in bytes.chunks_exact_mut(frame.bytes_per_row) {
                        row[64..68].copy_from_slice(&pixel);
                    }
                    true
                })
                .unwrap()
        );
        surface.drawn = 1;
        assert!(
            !surface
                .paint(1, |bytes, frame| {
                    assert_eq!(frame.buffer_age, 1);
                    for row in bytes.chunks_exact(frame.bytes_per_row) {
                        assert_eq!(row[64..68], pixel);
                    }
                    bytes[0] = 42;
                    false
                })
                .unwrap()
        );
        assert_eq!(surface.drawn, 0);
    }

    #[test]
    fn panic_unlocks_and_invalidates_the_frame_and_resets_reentry_guard() {
        let mut surface = Surface::new(8, 8).unwrap();
        surface.drawn = 2;
        let seed = surface.raw.seed();
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _guard = PresentGuard::enter().unwrap();
            surface
                .paint(2, |bytes, _| {
                    bytes[0] = 13;
                    panic!("interrupted paint");
                })
                .unwrap();
        }));
        assert!(panic.is_err());
        // IOSurface increments its modification seed on write unlock.
        assert_ne!(seed, surface.raw.seed());
        let _guard = PresentGuard::enter().unwrap();
        assert_eq!(
            PresentGuard::enter().err().as_deref(),
            Some("reentrant present")
        );
        surface
            .paint(2, |_, frame| {
                assert_eq!(frame.buffer_age, 0);
                true
            })
            .unwrap();
    }

    #[test]
    fn reclaimed_storage_requires_full_repaint() {
        let mut surface = Surface::new(8, 8).unwrap();
        surface.drawn = 5;
        assert!(surface.mark_volatile());
        assert!(surface.volatile);
        assert!(!surface.mark_volatile());
        let previous = surface.set_purgeable(Purge::PurgeableNonVolatile).unwrap();
        assert!(!surface.volatile);
        assert!(matches!(
            previous,
            Purge::PurgeableVolatile | Purge::PurgeableEmpty
        ));
        // Force an actual discard without relying on system memory pressure.
        surface.set_purgeable(Purge::PurgeableEmpty).unwrap();
        surface
            .paint(5, |_, frame| {
                assert_eq!(frame.buffer_age, 0);
                true
            })
            .unwrap();
    }

    #[test]
    fn cached_volatile_surface_skips_the_kernel_transition() {
        let mut surface = Surface::new(8, 8).unwrap();
        // Leave the native state nonvolatile as a probe for redundant calls.
        surface.volatile = true;
        assert!(!surface.mark_volatile());
        assert_eq!(
            surface.set_purgeable(Purge::PurgeableNonVolatile).unwrap(),
            Purge::PurgeableNonVolatile
        );
    }

    #[test]
    fn acquire_yields_eight_times_then_sleeps_within_the_remaining_budget() {
        for attempt in 0..8 {
            assert_eq!(acquire_delay(attempt, Duration::ZERO), Some(Duration::ZERO));
        }
        assert_eq!(
            acquire_delay(8, Duration::ZERO),
            Some(Duration::from_micros(250))
        );
        let tail = Duration::from_micros(50);
        assert_eq!(acquire_delay(9, WAIT_LIMIT - tail), Some(tail));
        assert_eq!(acquire_delay(10, WAIT_LIMIT), None);
        assert_eq!(acquire_delay(0, WAIT_LIMIT + tail), None);
    }

    #[test]
    fn ring_prefers_spare_and_stops_waiting_when_all_surfaces_are_busy() {
        let mut ring = Ring::default();
        let now = Instant::now();
        for i in 0..MAX_SURFACES {
            assert_eq!(ring.acquire(8, 8).unwrap(), Some(i));
            ring.committed(i, now);
            ring.surfaces[i].raw.increment_use_count();
        }
        let start = Instant::now();
        assert_eq!(ring.acquire(8, 8).unwrap(), None);
        assert!(start.elapsed() >= WAIT_LIMIT);
        assert_eq!(ring.surfaces.len(), MAX_SURFACES);
        for surface in &ring.surfaces {
            surface.raw.decrement_use_count();
        }
        assert_eq!(ring.acquire(8, 8).unwrap(), Some(1));
    }

    fn full_ring(now: Instant) -> Ring {
        let mut ring = Ring::default();
        for i in 0..MAX_SURFACES {
            ring.surfaces.push(Surface::new(8, 8).unwrap());
            ring.committed(i, now);
        }
        ring
    }

    #[test]
    fn idle_deadlines_follow_cold_then_spare_and_reset_on_commit() {
        let now = Instant::now();
        let mut ring = Ring::default();
        assert_eq!(ring.next_idle_purge_deadline(), None);
        assert!(!ring.mark_idle(now));
        ring.surfaces.push(Surface::new(8, 8).unwrap());
        ring.committed(0, now);
        assert_eq!(ring.next_idle_purge_deadline(), None);

        let mut ring = full_ring(now);
        assert_eq!(ring.next_idle_purge_deadline(), Some(now + IDLE_DELAY));
        assert!(!ring.mark_idle(now + Duration::from_millis(99)));
        assert!(ring.mark_idle(now + IDLE_DELAY));
        assert_eq!(ring.next_idle_purge_deadline(), Some(now + SPARE_DELAY));
        assert!(!ring.mark_idle(now + Duration::from_millis(1999)));
        assert!(ring.mark_idle(now + SPARE_DELAY));
        assert!(!ring.mark_idle(now + SPARE_DELAY));
        assert_eq!(ring.next_idle_purge_deadline(), None);
        assert!(!ring.surfaces[2].volatile);

        let resumed = now + Duration::from_secs(3);
        ring.surfaces[1].paint(ring.serial, |_, _| true).unwrap();
        assert!(!ring.surfaces[1].volatile);
        ring.committed(1, resumed);
        assert_eq!(ring.next_idle_purge_deadline(), Some(resumed + SPARE_DELAY));
    }

    #[test]
    fn busy_cold_buffer_retries_without_postponing_the_spare() {
        let now = Instant::now();
        let mut ring = full_ring(now);
        ring.surfaces[0].raw.increment_use_count();
        assert!(!ring.mark_idle(now + IDLE_DELAY));
        assert!(!ring.surfaces[0].volatile);
        assert_eq!(ring.next_idle_purge_deadline(), Some(now + 2 * IDLE_DELAY));
        assert!(!ring.mark_idle(now + Duration::from_millis(1950)));
        assert_eq!(ring.next_idle_purge_deadline(), Some(now + SPARE_DELAY));
        assert!(ring.mark_idle(now + SPARE_DELAY));
        let retry = now + SPARE_DELAY + IDLE_DELAY;
        assert_eq!(ring.next_idle_purge_deadline(), Some(retry));
        ring.surfaces[0].raw.decrement_use_count();
        assert!(ring.mark_idle(retry));
        assert_eq!(ring.next_idle_purge_deadline(), None);
    }

    #[test]
    fn occlusion_invalidates_even_busy_buffers_and_purges_them_when_free() {
        let mut ring = full_ring(Instant::now());
        ring.surfaces[1].raw.increment_use_count();
        ring.surfaces[2].raw.increment_use_count();
        ring.mark_occluded();
        assert!(ring.surfaces.iter().all(|s| s.drawn == 0));
        assert!(ring.surfaces[0].volatile);
        assert!(!ring.surfaces[1].volatile);
        assert!(!ring.surfaces[2].volatile);
        ring.surfaces[1].raw.decrement_use_count();
        ring.surfaces[2].raw.decrement_use_count();
        ring.mark_occluded();
        assert!(ring.surfaces.iter().all(|s| s.volatile));
        assert_eq!(ring.next_idle_purge_deadline(), None);
    }
}
