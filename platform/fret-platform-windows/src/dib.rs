//! Persistent, top-down CPU presentation through a private Win32 DIB section.

use std::fmt;

#[cfg(target_os = "windows")]
pub use native::DibPresenter;

/// Error returned by `DibPresenter` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DibError {
    /// A presentation call nested inside another active presentation on this thread.
    Reentrant,
    /// Requested physical dimensions exceed Win32 GDI or addressable slice limits.
    InvalidSize(String),
    /// Native DIB backing creation failed before painting started.
    Backing(String),
    /// Target window validation, DC acquisition, or blit failed.
    Platform(String),
}

impl DibError {
    /// Whether this failure happened while acquiring the native DIB backing store,
    /// making a one-shot fallback to another software presenter appropriate.
    pub fn is_backing(&self) -> bool {
        matches!(self, Self::Backing(_))
    }
}

impl fmt::Display for DibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reentrant => f.write_str("reentrant present"),
            Self::InvalidSize(msg) | Self::Backing(msg) | Self::Platform(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DibError {}

/// Physical layout and damage history of a top-down BGRX8 sRGB frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DibFrameMeta {
    /// Visible width in pixels.
    pub width: u32,
    /// Visible height in pixels.
    pub height: u32,
    /// Byte offset between adjacent rows.
    pub bytes_per_row: usize,
    /// One denotes the last presented frame. Zero requires a full repaint.
    pub buffer_age: usize,
}

#[cfg(any(target_os = "windows", test))]
mod frame {
    use super::DibError;
    use std::cell::Cell;

    pub(super) fn validate_dib_size(width: u32, height: u32) -> Result<(usize, usize), DibError> {
        if width == 0 || height == 0 || width > i32::MAX as u32 / 4 || height > i32::MAX as u32 {
            return Err(DibError::InvalidSize(
                "invalid DIB dimensions or row stride".into(),
            ));
        }
        let stride = width as usize * 4;
        Ok((stride, pixel_len(stride, height as usize)?))
    }

    pub(super) fn pixel_len(stride: usize, height: usize) -> Result<usize, DibError> {
        stride
            .checked_mul(height)
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or_else(|| DibError::InvalidSize("DIB pixel length overflow".into()))
    }

    pub(super) fn clip_damage(
        [x, y, w, h]: [u32; 4],
        (width, height): (u32, u32),
    ) -> Option<[i32; 4]> {
        let w = w.min(width.saturating_sub(x));
        let h = h.min(height.saturating_sub(y));
        (w != 0 && h != 0).then_some([x as i32, y as i32, w as i32, h as i32])
    }

    pub(super) struct FrameState {
        pub(super) size: (u32, u32),
        valid: bool,
    }

    impl FrameState {
        pub(super) fn new(width: u32, height: u32) -> Self {
            Self {
                size: (width, height),
                valid: false,
            }
        }

        pub(super) fn resize(&mut self, width: u32, height: u32) -> bool {
            if self.size == (width, height) {
                return false;
            }
            *self = Self::new(width, height);
            true
        }

        pub(super) fn invalidate(&mut self) {
            self.valid = false;
        }

        pub(super) fn valid_for(&self, size: (u32, u32)) -> bool {
            self.valid && self.size == size
        }

        pub(super) fn present(
            &mut self,
            publish: impl FnOnce(usize) -> Result<bool, DibError>,
        ) -> Result<bool, DibError> {
            // Paint can overwrite the last good pixels before declining or unwinding.
            // Only a successful paint and blit together restore the history.
            let age = usize::from(std::mem::take(&mut self.valid));
            self.valid = publish(age)?;
            Ok(self.valid)
        }
    }

    // A paint callback may spin a nested event loop or call another presenter.
    thread_local! {
        static PRESENTING: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) struct PresentGuard;

    impl PresentGuard {
        pub(super) fn enter() -> Result<Self, DibError> {
            if PRESENTING.replace(true) {
                return Err(DibError::Reentrant);
            }
            Ok(Self)
        }
    }

    impl Drop for PresentGuard {
        fn drop(&mut self) {
            PRESENTING.set(false);
        }
    }
}

#[cfg(target_os = "windows")]
mod native {
    use super::frame::{FrameState, PresentGuard, clip_damage, validate_dib_size};
    use super::{DibError, DibFrameMeta};
    use std::{fmt, num::NonZeroIsize, ptr, slice};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
        SRCCOPY, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    /// Presents CPU-painted BGRX8 sRGB pixels from one persistent DIB section.
    /// Keep the presenter on the window's UI thread and drop it before destroying the window.
    pub struct DibPresenter {
        hwnd: HWND,
        frame: FrameState,
        buffer: Option<DibBuffer>,
    }

    impl fmt::Debug for DibPresenter {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("DibPresenter")
                .field("size", &self.frame.size)
                .field("has_valid_frame", &self.has_valid_frame())
                .finish_non_exhaustive()
        }
    }

    impl DibPresenter {
        /// Target a live HWND at the given physical pixel size. Allocate on first paint.
        /// Rejects invalid handles, zero sizes and unrepresentable frame layouts.
        pub fn new(hwnd: NonZeroIsize, width: u32, height: u32) -> Result<Self, DibError> {
            validate_dib_size(width, height)?;
            let hwnd = HWND(hwnd.get() as *mut _);
            if !is_window(hwnd) {
                return Err(DibError::Platform("invalid presentation window".into()));
            }
            Ok(Self {
                hwnd,
                frame: FrameState::new(width, height),
                buffer: None,
            })
        }

        /// Change the physical size for the next paint. An unchanged size preserves the frame.
        pub fn resize(&mut self, width: u32, height: u32) {
            if self.frame.resize(width, height) {
                // Release the previous DIB before allocating a replacement to avoid 2x peak memory.
                self.buffer = None;
            }
        }

        /// Require a full repaint without reallocating the DIB.
        pub fn invalidate(&mut self) {
            self.frame.invalidate();
        }

        /// Whether the DIB holds a complete frame at the configured size.
        pub fn has_valid_frame(&self) -> bool {
            self.buffer
                .as_ref()
                .is_some_and(|b| self.frame.valid_for(b.size))
        }

        /// Restore the entire client image after exposure without calling the painter.
        /// Returns `Ok(false)` if the frame is stale or the window no longer exists.
        pub fn reblit(&mut self) -> Result<bool, DibError> {
            let _guard = PresentGuard::enter()?;
            let Some(buffer) = &self.buffer else {
                return Ok(false);
            };
            if !self.frame.valid_for(buffer.size) || !is_window(self.hwnd) {
                return Ok(false);
            }
            let dc = WindowDc::acquire(self.hwnd)?;
            buffer.blit(dc.handle, &[buffer.full_rect()])?;
            Ok(true)
        }

        /// Paint directly into top-down `[B, G, R, X]` pixels. Repaint the whole frame
        /// at age zero. At age one, supply changed `[x, y, width, height]` rectangles
        /// in physical pixels. An empty list then copies no pixels.
        ///
        /// Return `true` from `paint` to commit. Cancellation returns `Ok(false)`.
        /// Cancellation, panic or a failed commit requires a full repaint next time.
        /// Invalid sizes, nested presentations and native failures return errors.
        pub fn present(
            &mut self,
            damage_rects: &[[u32; 4]],
            paint: impl FnOnce(&mut [u8], DibFrameMeta) -> bool,
        ) -> Result<bool, DibError> {
            let hwnd = self.hwnd;
            self.present_to(
                |buffer, rects| {
                    let dc = WindowDc::acquire(hwnd)?;
                    buffer.blit(dc.handle, rects)
                },
                damage_rects,
                paint,
            )
        }

        fn present_to(
            &mut self,
            blit: impl FnOnce(&DibBuffer, &[[u32; 4]]) -> Result<(), DibError>,
            damage_rects: &[[u32; 4]],
            paint: impl FnOnce(&mut [u8], DibFrameMeta) -> bool,
        ) -> Result<bool, DibError> {
            let _guard = PresentGuard::enter()?;
            let size = self.frame.size;
            if self.buffer.as_ref().is_some_and(|b| b.size != size) {
                self.frame.invalidate();
                self.buffer = None;
            }
            let buffer = match &mut self.buffer {
                Some(buffer) => buffer,
                None => {
                    self.frame.invalidate();
                    self.buffer.insert(DibBuffer::new(size)?)
                }
            };
            self.frame.present(|age| {
                let meta = DibFrameMeta {
                    width: size.0,
                    height: size.1,
                    bytes_per_row: buffer.stride,
                    buffer_age: age,
                };
                if !paint(buffer.pixels(), meta) {
                    return Ok(false);
                }
                // The callback may have destroyed the window in a nested event loop.
                if !is_window(self.hwnd) {
                    return Err(DibError::Platform("invalid presentation window".into()));
                }
                let full = [buffer.full_rect()];
                blit(buffer, if age == 0 { &full } else { damage_rects })?;
                Ok(true)
            })
        }
    }

    fn is_window(hwnd: HWND) -> bool {
        // SAFETY: IsWindow accepts an arbitrary candidate window handle.
        unsafe { IsWindow(Some(hwnd)).as_bool() }
    }

    struct WindowDc {
        hwnd: HWND,
        handle: HDC,
    }

    impl WindowDc {
        fn acquire(hwnd: HWND) -> Result<Self, DibError> {
            // SAFETY: The caller checked the window after any user callback.
            let handle = unsafe { GetDC(Some(hwnd)) };
            if handle.is_invalid() {
                return Err(DibError::Platform("GetDC failed".into()));
            }
            Ok(Self { hwnd, handle })
        }
    }

    impl Drop for WindowDc {
        fn drop(&mut self) {
            // SAFETY: Pair GetDC with ReleaseDC on the same thread and HWND.
            let _ = unsafe { ReleaseDC(Some(self.hwnd), self.handle) };
        }
    }

    struct MemDc(HDC);

    impl Drop for MemDc {
        fn drop(&mut self) {
            // SAFETY: This guard owns one successful CreateCompatibleDC result.
            let _ = unsafe { DeleteDC(self.0) };
        }
    }

    struct Bitmap(HBITMAP);

    impl Drop for Bitmap {
        fn drop(&mut self) {
            // SAFETY: The bitmap is unselected, including on construction failure.
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }

    struct DibBuffer {
        // Drop the deselected bitmap before its memory DC.
        _bitmap: Bitmap,
        dc: MemDc,
        previous: HGDIOBJ,
        bits: ptr::NonNull<u8>,
        size: (u32, u32),
        stride: usize,
        len: usize,
    }

    impl DibBuffer {
        fn new(size: (u32, u32)) -> Result<Self, DibError> {
            let (width, height) = size;
            let (stride, len) = validate_dib_size(width, height)?;
            // SAFETY: None requests a screen-compatible DC owned by this thread.
            let handle = unsafe { CreateCompatibleDC(None) };
            if handle.is_invalid() {
                return Err(DibError::Backing("CreateCompatibleDC failed".into()));
            }
            let dc = MemDc(handle);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = ptr::null_mut();
            // SAFETY: The checked top-down 32-bit layout needs no palette. GDI
            // owns the storage and writes its address into a live output slot.
            let bitmap =
                unsafe { CreateDIBSection(Some(dc.0), &info, DIB_RGB_COLORS, &mut bits, None, 0) }
                    .map(Bitmap)
                    .map_err(|e| DibError::Backing(format!("CreateDIBSection failed: {e}")))?;
            let bits = ptr::NonNull::new(bits.cast::<u8>())
                .ok_or_else(|| DibError::Backing("null DIB bits".into()))?;
            // SAFETY: Each row is already DWORD-aligned. Initialize every byte
            // before exposing the fresh, still unselected allocation to Rust.
            unsafe { bits.as_ptr().write_bytes(0, len) };
            // SAFETY: Both objects are private and the bitmap is not selected elsewhere.
            let previous = unsafe { SelectObject(dc.0, bitmap.0.into()) };
            if previous.is_invalid() {
                return Err(DibError::Backing("SelectObject failed".into()));
            }
            Ok(Self {
                _bitmap: bitmap,
                dc,
                previous,
                bits,
                size,
                stride,
                len,
            })
        }

        fn pixels(&mut self) -> &mut [u8] {
            // SAFETY: Only this thread can issue GDI reads from our memory DC.
            // GdiFlush unconditionally flushes this thread's batch before returning;
            // its BOOL return reflects unrelated earlier batched GDI calls on the
            // thread rather than flush failure, so ignore it.
            let _ = unsafe { GdiFlush() };
            // SAFETY: The initialized, checked allocation lives as long as the
            // selected bitmap. Its exclusive borrow ends before the next blit.
            unsafe { slice::from_raw_parts_mut(self.bits.as_ptr(), self.len) }
        }

        fn full_rect(&self) -> [u32; 4] {
            [0, 0, self.size.0, self.size.1]
        }

        fn blit(&self, target: HDC, rects: &[[u32; 4]]) -> Result<(), DibError> {
            for &rect in rects {
                let Some([x, y, w, h]) = clip_damage(rect, self.size) else {
                    continue;
                };
                // SAFETY: Both DCs are live. The clipped source is inside the
                // selected bitmap and the paint callback has released its slice.
                unsafe { BitBlt(target, x, y, w, h, Some(self.dc.0), x, y, SRCCOPY) }
                    .map_err(|e| DibError::Platform(format!("BitBlt failed: {e}")))?;
            }
            Ok(())
        }
    }

    impl Drop for DibBuffer {
        fn drop(&mut self) {
            // SAFETY: Restore the original bitmap in the same private DC before
            // the field destructors delete the DIB and then the DC.
            let _ = unsafe { SelectObject(self.dc.0, self.previous) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::Graphics::Gdi::{
            BITMAP, GetCurrentObject, GetObjectW, GetPixel, OBJ_BITMAP, SetPixel,
        };
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        use windows::core::w;

        struct HiddenWindow(HWND);

        impl Drop for HiddenWindow {
            fn drop(&mut self) {
                // SAFETY: This thread owns the hidden test window.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        fn bitmap_info_size(bitmap: HBITMAP) -> i32 {
            let mut info = BITMAP::default();
            // SAFETY: GetObjectW checks the handle and writes at most one BITMAP.
            unsafe {
                GetObjectW(
                    bitmap.into(),
                    size_of::<BITMAP>() as i32,
                    Some(ptr::from_mut(&mut info).cast()),
                )
            }
        }

        fn handles(buffer: &DibBuffer) -> (HBITMAP, HDC) {
            let bitmap = buffer._bitmap.0;
            let dc = buffer.dc.0;
            assert!(bitmap_info_size(bitmap) > 0);
            // SAFETY: The memory DC is owned by the live buffer.
            assert_eq!(unsafe { GetCurrentObject(dc, OBJ_BITMAP) }, bitmap.into());
            (bitmap, dc)
        }

        fn assert_released((bitmap, dc): (HBITMAP, HDC)) {
            // GetObjectType can still decode the type bits in a stale handle.
            // Query the actual objects without relying on process-wide counts.
            assert_eq!(bitmap_info_size(bitmap), 0);
            // SAFETY: An invalid DC has no current bitmap, even a stock one.
            assert!(unsafe { GetCurrentObject(dc, OBJ_BITMAP) }.is_invalid());
        }

        #[test]
        fn top_down_bgrx_damage_resize_and_release() -> Result<(), DibError> {
            // SAFETY: STATIC is a system class. No user procedure or payload is installed.
            let window = HiddenWindow(
                unsafe {
                    CreateWindowExW(
                        Default::default(),
                        w!("STATIC"),
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        16,
                        16,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .unwrap(),
            );
            let hwnd = NonZeroIsize::new(window.0.0 as isize).unwrap();
            let mut presenter = DibPresenter::new(hwnd, 3, 2)?;
            // A hidden window can lack a display device in a noninteractive session.
            // Exercise the same paint and damage path against a readable GDI target.
            let target = DibBuffer::new((3, 4))?;
            let blit = |source: &DibBuffer, rects: &[[u32; 4]]| source.blit(target.dc.0, rects);
            let pixel = |x, y| {
                // SAFETY: The target owns a selected bitmap covering these coordinates.
                unsafe { GetPixel(target.dc.0, x, y) }.0
            };
            assert!(!presenter.reblit()?);
            assert!(presenter.present_to(blit, &[], |bytes, meta| {
                assert_eq!(
                    (meta.bytes_per_row, meta.buffer_age, bytes.len()),
                    (12, 0, 24)
                );
                bytes.fill(0);
                bytes[..4].copy_from_slice(&[12, 34, 56, 255]);
                true
            })?);
            let original = handles(presenter.buffer.as_ref().unwrap());
            presenter.resize(3, 2);
            assert!(presenter.has_valid_frame());
            assert_eq!(pixel(0, 0), 0x0c2238);
            assert_eq!(pixel(0, 1), 0);
            // Clear just the destination. A spurious full blit would restore this pixel.
            // SAFETY: The private target is a selected 3x4 DIB and (0, 0) is in bounds.
            assert_eq!(unsafe { SetPixel(target.dc.0, 0, 0, COLORREF(0)) }.0, 0);
            let damage = [[2, 1, u32::MAX, 1], [3, 0, 1, 1]];
            assert!(presenter.present_to(blit, &damage, |bytes, meta| {
                assert_eq!(meta.buffer_age, 1);
                assert_eq!(bytes[..4], [12, 34, 56, 255]);
                bytes[20..].copy_from_slice(&[90, 80, 70, 0]);
                true
            })?);
            let source = presenter.buffer.as_ref().unwrap();
            assert_eq!(handles(source), original);
            assert_eq!(pixel(0, 0), 0);
            assert_eq!(pixel(2, 1), 0x5a5046);
            source.blit(target.dc.0, &[source.full_rect()])?;
            assert_eq!(pixel(0, 0), 0x0c2238);
            // Exercise GetDC and ReleaseDC without requiring a visible clip region.
            assert!(presenter.present(&[], |_, meta| meta.buffer_age == 1)?);

            presenter.resize(2, 4);
            // Resize releases the previous DIB immediately instead of holding 2x GDI memory.
            assert_released(original);
            assert!(!presenter.reblit()?);
            assert!(presenter.present_to(blit, &[], |bytes, meta| {
                assert_eq!((meta.width, meta.height, meta.buffer_age), (2, 4, 0));
                assert_eq!(bytes.len(), 32);
                bytes.fill(0);
                true
            })?);
            let resized = handles(presenter.buffer.as_ref().unwrap());
            assert!(presenter.has_valid_frame());
            let mut nested = DibPresenter::new(hwnd, 2, 4)?;
            assert!(!presenter.present(&[], |bytes, meta| {
                assert_eq!(meta.buffer_age, 1);
                assert_eq!(nested.reblit(), Err(DibError::Reentrant));
                assert_eq!(
                    nested.present(&[], |_, _| unreachable!()),
                    Err(DibError::Reentrant)
                );
                bytes[0] = 42;
                false
            })?);
            assert!(!presenter.reblit()?);
            assert!(presenter.present_to(blit, &[], |bytes, meta| {
                assert_eq!(meta.buffer_age, 0);
                bytes.fill(0);
                true
            })?);
            let target_handles = handles(&target);
            drop(target);
            assert_released(target_handles);
            drop(window);
            assert!(!presenter.reblit()?);
            assert!(DibPresenter::new(hwnd, 1, 1).is_err());
            assert!(presenter.present(&[], |_, _| true).is_err());
            assert!(!presenter.has_valid_frame());
            drop(presenter);
            assert_released(resized);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DibError;
    use super::frame::{FrameState, PresentGuard, clip_damage, pixel_len, validate_dib_size};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn dimensions_fit_signed_gdi_coordinates_row_stride_and_slice() {
        // On 64-bit hosts the GDI dimension limits already preclude these lengths.
        assert!(pixel_len(isize::MAX as usize + 1, 1).is_err());
        assert!(pixel_len(usize::MAX, 2).is_err());
        let limit = i32::MAX as u32;
        let widest = limit / 4;
        for (width, height) in [
            (0, 1),
            (1, 0),
            (widest + 1, 1),
            (limit + 1, 1),
            (1, limit + 1),
            (u32::MAX, u32::MAX),
        ] {
            assert!(validate_dib_size(width, height).is_err());
        }
        for (width, height) in [
            (1, 1),
            (17, 3),
            (widest, 1),
            (widest, 2),
            (widest, 3),
            (1, limit),
            (widest, limit),
        ] {
            let stride = u64::from(width) * 4;
            let len = stride * u64::from(height);
            let result = validate_dib_size(width, height);
            if len > isize::MAX as u64 {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), (stride as usize, len as usize));
            }
        }
    }

    #[test]
    fn damage_intersection_filters_empty_rects_without_adding_extents() {
        let clip = |rect| clip_damage(rect, (10, 7));
        assert_eq!(clip([1, 2, 3, 4]), Some([1, 2, 3, 4]));
        assert_eq!(clip([9, 5, u32::MAX, u32::MAX]), Some([9, 5, 1, 2]));
        for rect in [
            [0, 0, 0, 1],
            [0, 0, 1, 0],
            [10, 0, 1, 1],
            [0, 7, 1, 1],
            [u32::MAX; 4],
        ] {
            assert_eq!(clip(rect), None);
        }
    }

    fn commit(frame: &mut FrameState, expected_age: usize) {
        assert!(
            frame
                .present(|age| {
                    assert_eq!(age, expected_age);
                    Ok(true)
                })
                .unwrap()
        );
        assert!(frame.valid_for(frame.size));
    }

    #[test]
    fn reblit_requires_a_committed_frame_of_the_configured_size() {
        let mut frame = FrameState::new(3, 2);
        assert!(!frame.valid_for((3, 2)));
        commit(&mut frame, 0);
        frame.resize(3, 2);
        assert!(frame.valid_for((3, 2)));
        assert!(!frame.valid_for((2, 3)));
        commit(&mut frame, 1);
        frame.resize(3, 4);
        assert!(!frame.valid_for((3, 4)));
        frame.resize(3, 2);
        assert!(!frame.valid_for((3, 2)));
        commit(&mut frame, 0);
        frame.invalidate();
        assert!(!frame.valid_for((3, 2)));
        commit(&mut frame, 0);
    }

    #[test]
    fn cancellation_failed_blit_and_panic_discard_history() {
        let mut frame = FrameState::new(3, 2);
        commit(&mut frame, 0);
        assert!(!frame.present(|_| Ok(false)).unwrap());
        assert!(!frame.valid_for((3, 2)));
        commit(&mut frame, 0);
        assert!(
            frame
                .present(|_| Err(DibError::Platform("blit failed".into())))
                .is_err()
        );
        assert!(!frame.valid_for((3, 2)));
        commit(&mut frame, 0);
        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _guard = PresentGuard::enter().unwrap();
            frame.present(|_| panic!("interrupted paint"))
        }));
        assert!(panic.is_err());
        let _guard = PresentGuard::enter().unwrap();
        assert!(!frame.valid_for((3, 2)));
        commit(&mut frame, 0);
    }

    #[test]
    fn nested_present_cannot_release_the_outer_guard() {
        let guard = PresentGuard::enter().unwrap();
        for _ in 0..2 {
            assert_eq!(PresentGuard::enter().err(), Some(DibError::Reentrant));
        }
        drop(guard);
        let _guard = PresentGuard::enter().unwrap();
    }
}
