//! Persistent CPU presentation for X11 windows.

use std::fmt;

/// Error returned by `X11ShmPresenter` operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum X11PresentError {
    /// A presentation call nested inside another active presentation on this thread.
    Reentrant,
    /// Requested physical dimensions exceed X11 `i16` drawable or addressable slice limits.
    InvalidSize(String),
    /// Native backing allocation failed before painting started.
    Backing(String),
    /// X11 connection, visual setup, or upload failed.
    Platform(String),
}

impl X11PresentError {
    /// Whether this failure happened while acquiring the native backing store,
    /// making a one-shot fallback to another software presenter appropriate.
    pub fn is_backing(&self) -> bool {
        matches!(self, Self::Backing(_))
    }
}

impl fmt::Display for X11PresentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reentrant => f.write_str("reentrant present"),
            Self::InvalidSize(msg) | Self::Backing(msg) | Self::Platform(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for X11PresentError {}

/// Physical layout and damage history of a top-down BGRX8 sRGB frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct X11FrameMeta {
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
    /// Byte offset between adjacent rows.
    pub bytes_per_row: usize,
    /// One for the last presented frame. Zero requires a full repaint.
    pub buffer_age: usize,
}

#[cfg(target_os = "linux")]
pub use native::X11ShmPresenter;

#[cfg(any(target_os = "linux", test))]
mod frame {
    use super::{X11FrameMeta, X11PresentError};
    use std::cell::Cell;

    thread_local! {
        static PRESENTING: Cell<bool> = const { Cell::new(false) };
    }

    struct PresentGuard;

    impl PresentGuard {
        fn enter() -> Result<Self, X11PresentError> {
            if PRESENTING.replace(true) {
                return Err(X11PresentError::Reentrant);
            }
            Ok(Self)
        }
    }

    impl Drop for PresentGuard {
        fn drop(&mut self) {
            PRESENTING.set(false);
        }
    }

    /// Cap dimensions at `i16::MAX` (32767, matching Xorg's `MAXSHORT` drawable limit)
    /// so both `ShmPutImage` and multi-strip `PutImage` signed `i16` origins stay in range.
    pub(super) const MAX_X11_DIM: u32 = i16::MAX as u32;

    pub(super) fn validate_x11_size(width: u32, height: u32) -> Result<usize, X11PresentError> {
        let range = 1..=MAX_X11_DIM;
        if !range.contains(&width) || !range.contains(&height) {
            return Err(X11PresentError::InvalidSize(
                "invalid X11 frame dimensions".into(),
            ));
        }
        let stride = u64::from(width) * 4;
        let len = stride * u64::from(height);
        if stride > i32::MAX as u64 || len > isize::MAX as u64 {
            return Err(X11PresentError::InvalidSize(
                "X11 frame exceeds addressable pixel storage".into(),
            ));
        }
        Ok(len as usize)
    }

    pub(super) fn supports_bgrx(
        depth: u8,
        color_visual: bool,
        bits_per_rgb: u8,
        lsb_first: bool,
        bits_per_pixel: u8,
        masks: [u32; 3],
    ) -> bool {
        matches!(depth, 24 | 32)
            && color_visual
            && bits_per_rgb >= 8
            && lsb_first
            && bits_per_pixel == 32
            && masks == [0x00ff0000, 0x0000ff00, 0x000000ff]
    }

    impl X11FrameMeta {
        pub(super) fn resize(&mut self, width: u32, height: u32) -> bool {
            if (width, height) == (self.width, self.height) {
                return false;
            }
            *self = Self {
                width,
                height,
                ..Self::default()
            };
            true
        }

        pub(super) fn submit(
            &mut self,
            operation: impl FnOnce(Self, usize) -> Result<bool, X11PresentError>,
        ) -> Result<bool, X11PresentError> {
            let _guard = PresentGuard::enter()?;
            let len = validate_x11_size(self.width, self.height)?;
            self.bytes_per_row = self.width as usize * 4;
            let previous = *self;
            // Paint can overwrite pixels before declining or unwinding. Only a
            // successful flush restores the history, even on a partial upload.
            self.buffer_age = 0;
            let committed = operation(previous, len)?;
            self.buffer_age = usize::from(committed);
            Ok(committed)
        }

        pub(super) fn damage(self, rects: &[[u32; 4]]) -> impl Iterator<Item = [u16; 4]> {
            let full = self.buffer_age == 0 || rects.is_empty();
            let whole = [0, 0, self.width, self.height];
            let rects = if full { &[] } else { rects };
            full.then_some(whole)
                .into_iter()
                .chain(rects.iter().copied())
                .filter_map(move |[x, y, w, h]| {
                    let right = x.saturating_add(w).min(self.width);
                    let bottom = y.saturating_add(h).min(self.height);
                    if right <= x || bottom <= y {
                        return None;
                    }
                    Some([x as u16, y as u16, (right - x) as u16, (bottom - y) as u16])
                })
        }
    }

    pub(super) fn put_image_strip_rows(row_bytes: usize, budget: usize) -> usize {
        // PutImage has a 24-byte header. BIG-REQUESTS adds a 32-bit length.
        let header = if budget > usize::from(u16::MAX) * 4 {
            28
        } else {
            24
        };
        budget
            .saturating_sub(header)
            .checked_div(row_bytes)
            .unwrap_or(0)
    }

    pub(super) fn put_image_strips(
        meta: X11FrameMeta,
        rect: [u16; 4],
        pixels: &[u8],
        strip: &mut Vec<u8>,
        budget: usize,
        mut send: impl FnMut(i16, i16, u16, u16, &[u8]) -> Result<(), X11PresentError>,
    ) -> Result<(), X11PresentError> {
        let [x, y, width, height] = rect.map(usize::from);
        // Even a single wide row may exceed a server's core request limit.
        let columns = width.min(put_image_strip_rows(4, budget));
        if columns == 0 {
            return Err(X11PresentError::Platform(
                "X11 PutImage request limit too small".into(),
            ));
        }
        for left in (x..x + width).step_by(columns) {
            let w = columns.min(x + width - left);
            let row = w * 4;
            let stride = meta.bytes_per_row;
            // Bound reusable packing space for partial-width rectangles.
            let limit = if row == stride {
                budget
            } else {
                budget.min(1024 * 1024)
            };
            let rows = put_image_strip_rows(row, limit);
            for top in (y..y + height).step_by(rows) {
                let h = rows.min(y + height - top);
                let start = top * stride + left * 4;
                let data = if row == stride || h == 1 {
                    &pixels[start..start + h * row]
                } else {
                    strip.clear();
                    for line in pixels[start..].chunks(stride).take(h) {
                        strip.extend_from_slice(&line[..row]);
                    }
                    strip.as_slice()
                };
                let left = i16::try_from(left)
                    .map_err(|_| X11PresentError::Platform("X11 strip x out of range".into()))?;
                let top = i16::try_from(top)
                    .map_err(|_| X11PresentError::Platform("X11 strip y out of range".into()))?;
                send(left, top, w as u16, h as u16, data)?;
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod native {
    use super::{X11FrameMeta, X11PresentError, frame::*};
    use std::{fmt, ptr, rc::Rc, slice};
    use x11rb::connection::{Connection, RequestConnection};
    use x11rb::protocol::xproto::{
        self, ConnectionExt, CreateGCAux, ImageFormat, ImageOrder, VisualClass,
    };
    use x11rb::protocol::{Event, shm};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    fn platform_err(e: impl fmt::Display) -> X11PresentError {
        X11PresentError::Platform(e.to_string())
    }

    fn backing_err(e: impl fmt::Display) -> X11PresentError {
        X11PresentError::Backing(e.to_string())
    }

    /// Presents a persistent BGRX8 sRGB buffer over a private X11 connection.
    /// Uses MIT-SHM when available and ordinary PutImage otherwise.
    pub struct X11ShmPresenter {
        target: Target,
        meta: X11FrameMeta,
        backing: Option<Backing>,
        use_shm: bool,
    }

    impl fmt::Debug for X11ShmPresenter {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("X11ShmPresenter")
                .field("window", &self.target.window)
                .field("meta", &self.meta)
                .field("use_shm", &self.use_shm)
                .finish_non_exhaustive()
        }
    }

    impl X11ShmPresenter {
        /// Connect to a live window on the default display. Dimensions must be
        /// nonzero physical pixel counts that fit the X11 protocol.
        pub fn new(window_xid: u32, width: u32, height: u32) -> Result<Self, X11PresentError> {
            if window_xid == 0 {
                return Err(X11PresentError::Platform("invalid X11 window ID".into()));
            }
            validate_x11_size(width, height)?;
            let (conn, _) = x11rb::connect(None).map_err(platform_err)?;
            let geometry = conn.get_geometry(window_xid).map_err(platform_err)?;
            let attributes = conn
                .get_window_attributes(window_xid)
                .map_err(platform_err)?;
            let geometry = geometry.reply().map_err(platform_err)?;
            let attributes = attributes.reply().map_err(platform_err)?;
            let depth = geometry.depth;
            let setup = conn.setup();
            let visual = setup
                .roots
                .iter()
                .find(|s| s.root == geometry.root)
                .and_then(|s| s.allowed_depths.iter().find(|d| d.depth == depth))
                .and_then(|d| d.visuals.iter().find(|v| v.visual_id == attributes.visual))
                .ok_or_else(|| X11PresentError::Platform("unknown X11 window visual".into()))?;
            let format = setup
                .pixmap_formats
                .iter()
                .find(|f| f.depth == depth)
                .ok_or_else(|| X11PresentError::Platform("unknown X11 pixmap format".into()))?;
            if !supports_bgrx(
                depth,
                matches!(
                    visual.class,
                    VisualClass::TRUE_COLOR | VisualClass::DIRECT_COLOR
                ),
                visual.bits_per_rgb_value,
                setup.image_byte_order == ImageOrder::LSB_FIRST,
                format.bits_per_pixel,
                [visual.red_mask, visual.green_mask, visual.blue_mask],
            ) {
                return Err(X11PresentError::Platform(
                    "X11 window does not support BGRX8".into(),
                ));
            }
            let gc = conn.generate_id().map_err(platform_err)?;
            conn.create_gc(gc, window_xid, &CreateGCAux::new().graphics_exposures(0))
                .map_err(platform_err)?
                .check()
                .map_err(platform_err)?;
            let use_shm = shm::query_version(&conn).is_ok_and(|cookie| cookie.reply().is_ok());
            Ok(Self {
                target: Target {
                    conn: Rc::new(conn),
                    window: window_xid,
                    depth,
                    gc,
                },
                meta: X11FrameMeta {
                    width,
                    height,
                    ..Default::default()
                },
                backing: None,
                use_shm,
            })
        }

        /// Discard storage only when the physical size changes. The next paint
        /// validates the new dimensions and acquires matching storage.
        pub fn resize(&mut self, width: u32, height: u32) {
            if self.meta.resize(width, height) {
                self.backing = None;
            }
        }

        /// Require a full repaint without reallocating the backing store.
        pub fn invalidate(&mut self) {
            self.meta.buffer_age = 0;
        }

        /// Whether the complete last frame is available for exposure redraws.
        pub fn has_valid_frame(&self) -> bool {
            self.meta.buffer_age == 1
        }

        /// Copy the intact frame to the window without invoking a painter.
        /// Returns `Ok(false)` when a fresh paint is required.
        pub fn reblit(&mut self) -> Result<bool, X11PresentError> {
            if !self.has_valid_frame() {
                return Ok(false);
            }
            self.meta.submit(|meta, _| {
                let backing = self
                    .backing
                    .as_mut()
                    .ok_or_else(|| X11PresentError::Platform("missing X11 frame".into()))?;
                // Exposures can repeat indefinitely without another paint.
                poll_uploads(&self.target.conn, None)?;
                backing.blit(&self.target, meta, &[])?;
                Ok(true)
            })
        }

        /// Paint top-down `[B, G, R, X]` pixels and submit `[x, y, width, height]`
        /// damage in physical pixels. Repaint the whole frame at age zero. Age
        /// zero or an empty damage list sends the whole frame. Returning false
        /// or unwinding invalidates the buffer. Nested presentation is rejected.
        pub fn present(
            &mut self,
            damage_rects: &[[u32; 4]],
            paint: impl FnOnce(&mut [u8], X11FrameMeta) -> bool,
        ) -> Result<bool, X11PresentError> {
            self.meta.submit(|meta, len| {
                if self.backing.is_none() {
                    let shared = self
                        .use_shm
                        .then(|| ShmMapping::new(&self.target.conn, len))
                        .flatten();
                    self.use_shm = shared.is_some();
                    self.backing = Some(match shared {
                        Some(mapping) => Backing::Shared(mapping),
                        None => {
                            let mut pixels = Vec::new();
                            pixels.try_reserve_exact(len).map_err(backing_err)?;
                            pixels.resize(len, 0);
                            Backing::Local {
                                pixels,
                                strip: Vec::new(),
                            }
                        }
                    });
                }
                let backing = self
                    .backing
                    .as_mut()
                    .ok_or_else(|| X11PresentError::Platform("missing X11 frame".into()))?;
                let pixels = match backing {
                    Backing::Shared(mapping) => mapping.pixels()?,
                    Backing::Local { pixels, .. } => {
                        poll_uploads(&self.target.conn, None)?;
                        pixels.as_mut_slice()
                    }
                };
                if !paint(pixels, meta) {
                    return Ok(false);
                }
                backing.blit(&self.target, meta, damage_rects)?;
                Ok(true)
            })
        }
    }

    struct Target {
        conn: Rc<RustConnection>,
        window: u32,
        depth: u8,
        gc: u32,
    }

    impl Drop for Target {
        fn drop(&mut self) {
            let _ = self.conn.free_gc(self.gc);
            let _ = self.conn.flush();
        }
    }

    enum Backing {
        Shared(ShmMapping),
        Local { pixels: Vec<u8>, strip: Vec<u8> },
    }

    impl Backing {
        fn blit(
            &mut self,
            target: &Target,
            meta: X11FrameMeta,
            rects: &[[u32; 4]],
        ) -> Result<(), X11PresentError> {
            let mut damage = meta.damage(rects).peekable();
            while let Some(rect) = damage.next() {
                match self {
                    Self::Shared(mapping) => {
                        mapping.put(target, meta, rect, damage.peek().is_none())?
                    }
                    Self::Local { pixels, strip } => put_image_strips(
                        meta,
                        rect,
                        pixels,
                        strip,
                        target.conn.maximum_request_bytes(),
                        |x, y, w, h, data| {
                            xproto::put_image(
                                &*target.conn,
                                ImageFormat::Z_PIXMAP,
                                target.window,
                                target.gc,
                                w,
                                h,
                                x,
                                y,
                                0,
                                target.depth,
                                data,
                            )
                            .map_err(platform_err)?;
                            Ok(())
                        },
                    )?,
                }
            }
            target.conn.flush().map_err(platform_err)
        }
    }

    // Only this presenter consumes events on the dedicated connection. A
    // reblit can leave several completions for one segment, so match the full
    // request sequence and reject synthetic SendEvent notifications.
    fn poll_uploads(
        conn: &RustConnection,
        expected: Option<(shm::Seg, u64)>,
    ) -> Result<bool, X11PresentError> {
        let mut complete = false;
        while let Some((event, seq)) = conn.poll_for_event_with_sequence().map_err(platform_err)? {
            match event {
                Event::ShmCompletion(e) if e.response_type & 0x80 == 0 => {
                    complete |= expected == Some((e.shmseg, seq));
                }
                Event::Error(e) => {
                    return Err(X11PresentError::Platform(format!(
                        "X11 upload error: {e:?}"
                    )));
                }
                _ => {}
            }
        }
        Ok(complete)
    }

    struct ShmMapping {
        conn: Rc<RustConnection>,
        seg: shm::Seg,
        addr: *mut libc::c_void,
        len: usize,
        pending_completion: Option<u64>,
    }

    // Own the kernel ID separately so a failed shmat, rejected X attachment,
    // or early return cannot leave an unmarked segment behind.
    struct SegmentId(libc::c_int);

    impl SegmentId {
        #[allow(unsafe_code)]
        fn remove(&mut self) -> bool {
            // SAFETY: IPC_RMID ignores the third argument. Only this guard
            // removes the private ID, which is retired on success.
            if self.0 >= 0 && unsafe { libc::shmctl(self.0, libc::IPC_RMID, ptr::null_mut()) } == 0
            {
                self.0 = -1;
            }
            self.0 < 0
        }
    }

    impl Drop for SegmentId {
        fn drop(&mut self) {
            self.remove();
        }
    }

    impl ShmMapping {
        #[allow(unsafe_code)]
        fn new(conn: &Rc<RustConnection>, len: usize) -> Option<Self> {
            let seg = conn.generate_id().ok()?;
            // SAFETY: The validated nonzero length fits a Rust slice. IPC_PRIVATE
            // creates a fresh, zero-filled mapping accessible only to this user.
            let id = unsafe { libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600) };
            if id < 0 {
                return None;
            }
            let mut id = SegmentId(id);
            // SAFETY: Let the kernel choose a free address for the owned ID.
            let addr = unsafe { libc::shmat(id.0, ptr::null(), 0) };
            if addr == (-1isize) as *mut libc::c_void {
                return None;
            }
            let mut mapping = Self {
                conn: Rc::clone(conn),
                seg: 0,
                addr,
                len,
                pending_completion: None,
            };
            if addr.is_null() {
                return None;
            }
            let attach = shm::attach(&**conn, seg, id.0 as u32, false).ok()?;
            // Also queue a best-effort detach if the sync itself fails.
            mapping.seg = seg;
            conn.sync().ok()?;
            if attach.check().is_err() {
                mapping.seg = 0;
                return None;
            }
            // From here on, even abrupt client death releases the segment
            // once the server drops its attachment to the closed connection.
            id.remove().then_some(mapping)
        }

        #[allow(unsafe_code)]
        fn pixels(&mut self) -> Result<&mut [u8], X11PresentError> {
            if let Some(sequence) = self.pending_completion {
                if !poll_uploads(&self.conn, Some((self.seg, sequence)))? {
                    // GetInputFocus is ordered after all preceding reads, even
                    // if the last request failed before asking for an event.
                    self.conn.sync().map_err(platform_err)?;
                    poll_uploads(&self.conn, None)?;
                }
                self.pending_completion = None;
            }
            // SAFETY: The kernel initialized all len bytes. This mapping is
            // live and exclusively borrowed. X11 only reads via PutImage and
            // all outstanding reads completed before this mutable borrow.
            Ok(unsafe { slice::from_raw_parts_mut(self.addr.cast(), self.len) })
        }

        fn put(
            &mut self,
            target: &Target,
            meta: X11FrameMeta,
            [x, y, w, h]: [u16; 4],
            last: bool,
        ) -> Result<(), X11PresentError> {
            let cookie = shm::put_image(
                &*self.conn,
                target.window,
                target.gc,
                meta.width as u16,
                meta.height as u16,
                x,
                y,
                w,
                h,
                x as i16,
                y as i16,
                target.depth,
                ImageFormat::Z_PIXMAP.into(),
                last,
                self.seg,
                0,
            )
            .map_err(platform_err)?;
            // Track every queued read, including a prefix of a failed batch.
            self.pending_completion = Some(cookie.sequence_number());
            Ok(())
        }
    }

    impl Drop for ShmMapping {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            if self.seg != 0 {
                let _ = shm::detach(&*self.conn, self.seg);
                let _ = self.conn.flush();
            }
            // SAFETY: One successful shmat belongs to this mapping. No local
            // slice survives Drop. The server has its own kernel attachment.
            unsafe { libc::shmdt(self.addr) };
        }
    }

    #[test]
    #[ignore = "run under 24-bit Xvfb with +extension and -extension MIT-SHM"]
    fn xvfb_round_trip_damage_and_exposure() {
        let (owner, screen) = x11rb::connect(None).unwrap();
        let root = &owner.setup().roots[screen];
        let window = owner.generate_id().unwrap();
        owner
            .create_window(
                root.root_depth,
                window,
                root.root,
                0,
                0,
                8,
                4,
                0,
                xproto::WindowClass::INPUT_OUTPUT,
                root.root_visual,
                &xproto::CreateWindowAux::new().background_pixel(0),
            )
            .unwrap()
            .check()
            .unwrap();
        owner.map_window(window).unwrap().check().unwrap();
        let mut presenter = X11ShmPresenter::new(window, 8, 4).unwrap();
        let conn = Rc::clone(&presenter.target.conn);
        let read = || {
            conn.get_image(ImageFormat::Z_PIXMAP, window, 0, 0, 8, 4, u32::MAX)
                .unwrap()
                .reply()
                .unwrap()
                .data
        };
        let shared = presenter.use_shm;
        assert!(!presenter.reblit().unwrap());
        assert!(
            presenter
                .present(&[[0, 0, 1, 1]], |pixels, meta| {
                    assert_eq!(meta.buffer_age, 0);
                    pixels.as_chunks_mut::<4>().0.fill([65, 40, 25, 255]);
                    true
                })
                .unwrap()
        );
        assert_eq!(
            matches!(presenter.backing, Some(Backing::Shared(_))),
            shared
        );
        eprintln!("MIT-SHM active: {shared}");
        // Deliberately clear a server pixel outside both dirty rectangles.
        // A partial upload must leave it cleared until the full reblit.
        conn.clear_area(false, window, 4, 2, 1, 1).unwrap();
        presenter.resize(8, 4);
        assert!(
            presenter
                .present(
                    &[[1, 0, 1, 2], [7, 3, 9, 9], [8, 0, 1, 1]],
                    |pixels, meta| {
                        assert_eq!(meta.buffer_age, 1);
                        assert_eq!(pixels[4], 65);
                        pixels[4..7].copy_from_slice(&[220, 180, 30]);
                        pixels[36..39].copy_from_slice(&[80, 210, 70]);
                        pixels[124..127].copy_from_slice(&[45, 110, 255]);
                        true
                    }
                )
                .unwrap()
        );
        let mut image = read();
        assert_eq!(&image[4..7], &[220, 180, 30]);
        assert_eq!(&image[36..39], &[80, 210, 70]);
        assert_eq!(&image[124..127], &[45, 110, 255]);
        assert_eq!(&image[120..123], &[65, 40, 25]);
        assert_eq!(&image[80..83], &[0; 3]);
        image.copy_within(120..124, 80);
        conn.clear_area(false, window, 0, 0, 8, 4)
            .unwrap()
            .check()
            .unwrap();
        assert_eq!(read()[4], 0);
        for _ in 0..3 {
            assert!(presenter.reblit().unwrap());
        }
        assert_eq!(read(), image);
        presenter.invalidate();
        assert!(!presenter.reblit().unwrap());
        assert!(
            !presenter
                .present(&[], |_, meta| {
                    assert_eq!(meta.buffer_age, 0);
                    false
                })
                .unwrap()
        );
        assert!(!presenter.has_valid_frame());
        presenter.resize(4, 2);
        assert!(
            presenter
                .present(&[], |pixels, meta| {
                    assert_eq!((pixels.len(), meta.buffer_age), (32, 0));
                    true
                })
                .unwrap()
        );
        drop(presenter);
        conn.sync().unwrap();
        poll_uploads(&conn, None).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::{X11FrameMeta, X11PresentError, frame::*};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn frame(width: u32, height: u32) -> X11FrameMeta {
        X11FrameMeta {
            width,
            height,
            bytes_per_row: width as usize * 4,
            buffer_age: 1,
        }
    }

    #[test]
    fn size_respects_protocol_and_slice_limits() {
        let max = MAX_X11_DIM;
        assert_eq!(max, i16::MAX as u32);
        assert_eq!(validate_x11_size(17, 3), Ok(204));
        assert_eq!(validate_x11_size(max, 1), Ok(max as usize * 4));
        assert_eq!(validate_x11_size(1, max), Ok(max as usize * 4));
        assert_eq!(validate_x11_size(max, max).is_ok(), usize::BITS >= 64);
        for (w, h) in [
            (0, 1),
            (1, 0),
            (max + 1, 1),
            (1, max + 1),
            (u32::from(u16::MAX), 1),
            (u32::MAX, 1),
        ] {
            assert!(matches!(
                validate_x11_size(w, h),
                Err(X11PresentError::InvalidSize(_))
            ));
        }
    }

    #[test]
    fn bgrx_requires_the_wire_layout_and_color_masks() {
        let masks = [0xff0000, 0xff00, 0xff];
        for depth in [24, 32] {
            assert!(supports_bgrx(depth, true, 8, true, 32, masks));
        }
        assert!(!supports_bgrx(30, true, 8, true, 32, masks));
        assert!(!supports_bgrx(24, false, 8, true, 32, masks));
        assert!(!supports_bgrx(24, true, 6, true, 32, masks));
        assert!(!supports_bgrx(24, true, 8, false, 32, masks));
        assert!(!supports_bgrx(24, true, 8, true, 24, masks));
        assert!(!supports_bgrx(
            32,
            true,
            8,
            true,
            32,
            [0xff, 0xff00, 0xff0000]
        ));
    }

    #[test]
    fn damage_clips_before_selecting_the_last_request() {
        let mut meta = frame(11, 8);
        let rects = [
            [2, 3, 4, 1],
            [0, 0, 0, 1],
            [10, 5, u32::MAX, u32::MAX],
            [11, 3, 1, 1],
            [0, 8, 1, 1],
        ];
        assert!(meta.damage(&rects).eq([[2, 3, 4, 1], [10, 5, 1, 3]]));
        assert!(meta.damage(&[]).eq([[0, 0, 11, 8]]));
        assert!(meta.damage(&rects[3..]).next().is_none());
        meta.buffer_age = 0;
        assert!(meta.damage(&rects).eq([[0, 0, 11, 8]]));
        assert!(
            frame(MAX_X11_DIM, 1)
                .damage(&[[MAX_X11_DIM - 1, 0, 1, 1]])
                .eq([[MAX_X11_DIM as u16 - 1, 0, 1, 1]])
        );
    }

    #[test]
    fn strip_budget_includes_header_and_big_request_length() {
        assert_eq!(put_image_strip_rows(16, 23), 0);
        assert_eq!(put_image_strip_rows(16, 39), 0);
        assert_eq!(put_image_strip_rows(16, 40), 1);
        assert_eq!(put_image_strip_rows(16, 71), 2);
        assert_eq!(put_image_strip_rows(16, 72), 3);
        assert_eq!(put_image_strip_rows(4, 262140), 65529);
        assert_eq!(put_image_strip_rows(4, 262144), 65529);
    }

    #[test]
    fn strips_cover_only_the_requested_pixels_even_with_tiny_budgets() {
        let pixels: Vec<u8> = (0..120).collect();
        let mut strip = Vec::new();
        for rect in [[0, 0, 6, 5], [1, 1, 3, 4], [4, 2, 2, 3]] {
            for budget in [28, 36, 48, 72, 144] {
                let mut covered = [0; 30];
                put_image_strips(
                    frame(6, 5),
                    rect,
                    &pixels,
                    &mut strip,
                    budget,
                    |x, y, w, h, bytes| {
                        assert!(bytes.len() + 24 <= budget);
                        assert_eq!(bytes.len(), (w * h * 4) as usize);
                        for (i, pixel) in bytes.as_chunks::<4>().0.iter().enumerate() {
                            let index =
                                (y as usize + i / w as usize) * 6 + x as usize + i % w as usize;
                            assert_eq!(pixel, &pixels[index * 4..index * 4 + 4]);
                            covered[index] += 1;
                        }
                        Ok(())
                    },
                )
                .unwrap();
                let [x, y, w, h] = rect.map(usize::from);
                for (i, count) in covered.into_iter().enumerate() {
                    assert_eq!(
                        count,
                        usize::from((x..x + w).contains(&(i % 6)) && (y..y + h).contains(&(i / 6)))
                    );
                }
            }
        }
    }

    #[test]
    fn only_successful_submissions_preserve_the_previous_frame() {
        let mut meta = X11FrameMeta::default();
        assert!(meta.resize(11, 8));
        assert!(
            meta.submit(|m, len| {
                assert_eq!((m.buffer_age, m.bytes_per_row, len), (0, 44, 352));
                Ok(true)
            })
            .unwrap()
        );
        assert!(!meta.resize(11, 8));
        assert!(
            !meta
                .submit(|m, _| {
                    assert_eq!(m.buffer_age, 1);
                    Ok(false)
                })
                .unwrap()
        );
        assert_eq!(meta.buffer_age, 0);
        meta.submit(|_, _| Ok(true)).unwrap();
        assert!(
            meta.submit(|_, _| Err(X11PresentError::Platform("upload failed".into())))
                .is_err()
        );
        assert_eq!(meta.buffer_age, 0);
        meta.submit(|_, _| Ok(true)).unwrap();
        assert!(meta.resize(12, 8));
        assert_eq!(meta.buffer_age, 0);
        meta.resize(0, 8);
        assert!(matches!(
            meta.submit(|_, _| unreachable!()),
            Err(X11PresentError::InvalidSize(_))
        ));
    }

    #[test]
    fn panic_invalidates_history_and_releases_the_thread_guard() {
        let mut first = frame(1, 1);
        let mut second = first;
        first
            .submit(|_, _| {
                assert_eq!(
                    second.submit(|_, _| unreachable!()).unwrap_err(),
                    X11PresentError::Reentrant
                );
                Ok(true)
            })
            .unwrap();
        let result = catch_unwind(AssertUnwindSafe(|| {
            first.submit(|_, _| {
                panic!("interrupted paint");
            })
        }));
        assert!(result.is_err());
        assert_eq!(first.buffer_age, 0);
        assert_eq!(second.buffer_age, 1);
        assert!(second.submit(|_, _| Ok(true)).unwrap());
    }
}
