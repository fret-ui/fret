use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
use fret_cpu::CpuPixelFormat;
use fret_cpu::{CpuFrameStats, CpuTarget, CpuUiRenderer};
use fret_render::{DamageHistory, DamageRegion, DrawList, FontResolver};
use winit::event_loop::OwnedDisplayHandle;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::{CpuPresentError, PresentFrame, pixel_rects};

/// Conservative byte ceiling for Wayland `wl_shm` pools in `softbuffer 0.4.8`,
/// which rounds `i32` byte sizes up to a 4 KiB page before mapping.
const WAYLAND_SHM_MAX_BYTES: u64 = (i32::MAX as u64) & !4095;

/// Presents software frames directly into native desktop buffers.
/// macOS uses IOSurface, Win32 uses a persistent DIB section, X11 uses a
/// persistent MIT-SHM / PutImage surface, and Wayland (plus fallback) uses
/// `softbuffer`.
#[derive(Debug)]
pub struct CpuPresenter {
    backend: Backend,
    history: DamageHistory<3>,
    presented: Option<([u32; 2], f32)>,
}

#[derive(Debug)]
enum Backend {
    #[cfg(target_os = "macos")]
    Iosurface(Iosurface),
    #[cfg(target_os = "windows")]
    Dib(PersistentBackend<fret_platform_windows::DibPresenter>),
    #[cfg(target_os = "linux")]
    X11Shm(PersistentBackend<fret_platform_linux::X11ShmPresenter>),
    Softbuffer(Softbuffer),
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
struct Iosurface {
    surface: fret_platform_macos::IosurfacePresenter,
    // Keep the view alive until the child layer has been removed.
    window: Arc<dyn Window>,
    fallback_display: Arc<softbuffer::Context<OwnedDisplayHandle>>,
    backing_configured: ([u32; 2], f64),
    pending: DamageRegion,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
#[derive(Debug)]
struct PersistentBackend<S> {
    surface: S,
    // Keep the native window alive until the presenter drops its OS handles.
    window: Arc<dyn Window>,
    fallback_display: Arc<softbuffer::Context<OwnedDisplayHandle>>,
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
#[derive(Debug)]
enum PersistentError {
    /// Backing creation failed before painting started; safe to fall back once to `Softbuffer`.
    Backing(String),
    /// Non-fallback failure (reentrancy, invalid dimensions, or post-paint/window error).
    Fatal(String),
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
trait PersistentSurface {
    fn resize(&mut self, width: u32, height: u32);
    fn has_valid_frame(&self) -> bool;
    fn reblit(&mut self) -> Result<bool, PersistentError>;
    fn present_bgrx(
        &mut self,
        damage_rects: &[[u32; 4]],
        paint: impl FnOnce(&mut [u8], u32, u32, usize, usize) -> bool,
    ) -> Result<bool, PersistentError>;
}

#[cfg(target_os = "windows")]
impl From<fret_platform_windows::DibError> for PersistentError {
    fn from(err: fret_platform_windows::DibError) -> Self {
        if err.is_backing() {
            Self::Backing(err.to_string())
        } else {
            Self::Fatal(err.to_string())
        }
    }
}

#[cfg(target_os = "windows")]
impl PersistentSurface for fret_platform_windows::DibPresenter {
    fn resize(&mut self, width: u32, height: u32) {
        fret_platform_windows::DibPresenter::resize(self, width, height);
    }

    fn has_valid_frame(&self) -> bool {
        fret_platform_windows::DibPresenter::has_valid_frame(self)
    }

    fn reblit(&mut self) -> Result<bool, PersistentError> {
        Ok(fret_platform_windows::DibPresenter::reblit(self)?)
    }

    fn present_bgrx(
        &mut self,
        damage_rects: &[[u32; 4]],
        paint: impl FnOnce(&mut [u8], u32, u32, usize, usize) -> bool,
    ) -> Result<bool, PersistentError> {
        Ok(fret_platform_windows::DibPresenter::present(
            self,
            damage_rects,
            |pixels, meta| {
                paint(
                    pixels,
                    meta.width,
                    meta.height,
                    meta.bytes_per_row,
                    meta.buffer_age,
                )
            },
        )?)
    }
}

#[cfg(target_os = "linux")]
impl From<fret_platform_linux::X11PresentError> for PersistentError {
    fn from(err: fret_platform_linux::X11PresentError) -> Self {
        if err.is_backing() {
            Self::Backing(err.to_string())
        } else {
            Self::Fatal(err.to_string())
        }
    }
}

#[cfg(target_os = "linux")]
impl PersistentSurface for fret_platform_linux::X11ShmPresenter {
    fn resize(&mut self, width: u32, height: u32) {
        fret_platform_linux::X11ShmPresenter::resize(self, width, height);
    }

    fn has_valid_frame(&self) -> bool {
        fret_platform_linux::X11ShmPresenter::has_valid_frame(self)
    }

    fn reblit(&mut self) -> Result<bool, PersistentError> {
        Ok(fret_platform_linux::X11ShmPresenter::reblit(self)?)
    }

    fn present_bgrx(
        &mut self,
        damage_rects: &[[u32; 4]],
        paint: impl FnOnce(&mut [u8], u32, u32, usize, usize) -> bool,
    ) -> Result<bool, PersistentError> {
        Ok(fret_platform_linux::X11ShmPresenter::present(
            self,
            damage_rects,
            |pixels, meta| {
                paint(
                    pixels,
                    meta.width,
                    meta.height,
                    meta.bytes_per_row,
                    meta.buffer_age,
                )
            },
        )?)
    }
}

#[cfg(any(target_os = "linux", test))]
fn x11_window_xid(raw: RawWindowHandle) -> Option<u32> {
    match raw {
        RawWindowHandle::Xlib(handle) => {
            #[allow(clippy::useless_conversion)]
            // c_ulong is u32 on Windows/32-bit and u64 on 64-bit Unix.
            let xid = u32::try_from(handle.window).ok();
            xid.filter(|&id| id != 0)
        }
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

#[derive(Debug)]
struct Softbuffer {
    surface: softbuffer::Surface<OwnedDisplayHandle, Arc<dyn Window>>,
    configured: Option<[NonZeroU32; 2]>,
    retained: Option<Vec<u32>>,
    is_wayland: bool,
}

/// Validates target dimensions before invoking `softbuffer::Surface::resize`
/// or `buffer_mut`, preventing `i32` stride/dimension and `isize` overflow inside the backend.
fn validate_softbuffer_size(size: [u32; 2], is_wayland: bool) -> Result<usize, CpuPresentError> {
    let [width, height] = size;
    if u64::from(width).saturating_mul(4) > i32::MAX as u64 || height > i32::MAX as u32 {
        return Err(CpuPresentError::BufferSize);
    }
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or(CpuPresentError::BufferSize)?;
    let bytes = pixels.checked_mul(4).ok_or(CpuPresentError::BufferSize)?;
    if bytes > isize::MAX as usize {
        return Err(CpuPresentError::BufferSize);
    }
    if is_wayland {
        let bytes_u64 = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|n| n.checked_mul(4))
            .ok_or(CpuPresentError::BufferSize)?;
        if bytes_u64 > WAYLAND_SHM_MAX_BYTES {
            return Err(CpuPresentError::BufferSize);
        }
    }
    Ok(pixels)
}

impl CpuPresenter {
    /// Create a software presentation surface for the supplied display and window.
    pub fn new(
        display: OwnedDisplayHandle,
        window: Arc<dyn Window>,
    ) -> Result<Self, CpuPresentError> {
        let display = Arc::new(softbuffer::Context::new(display)?);
        Self::with_display(&display, window)
    }

    pub(crate) fn with_display(
        display: &Arc<softbuffer::Context<OwnedDisplayHandle>>,
        window: Arc<dyn Window>,
    ) -> Result<Self, CpuPresentError> {
        let raw = window.window_handle().ok().map(|handle| handle.as_raw());
        #[cfg(target_os = "macos")]
        if let Some(raw) = raw {
            let size = window.surface_size();
            let backing_scale = window.scale_factor();
            if let Ok(surface) = fret_platform_macos::IosurfacePresenter::new(
                raw,
                size.width,
                size.height,
                backing_scale,
            ) {
                return Ok(Self::from_backend(Backend::Iosurface(Iosurface {
                    surface,
                    window,
                    fallback_display: Arc::clone(display),
                    backing_configured: ([size.width, size.height], backing_scale),
                    pending: DamageRegion::EMPTY,
                })));
            }
        }
        #[cfg(target_os = "windows")]
        if let Some(RawWindowHandle::Win32(handle)) = raw {
            let size = window.surface_size();
            if let Ok(surface) = fret_platform_windows::DibPresenter::new(
                handle.hwnd,
                size.width.max(1),
                size.height.max(1),
            ) {
                return Ok(Self::from_backend(Backend::Dib(PersistentBackend {
                    surface,
                    window,
                    fallback_display: Arc::clone(display),
                })));
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(xid) = raw.and_then(x11_window_xid) {
            let size = window.surface_size();
            if let Ok(surface) = fret_platform_linux::X11ShmPresenter::new(
                xid,
                size.width.max(1),
                size.height.max(1),
            ) {
                return Ok(Self::from_backend(Backend::X11Shm(PersistentBackend {
                    surface,
                    window,
                    fallback_display: Arc::clone(display),
                })));
            }
        }
        Ok(Self::from_backend(Backend::Softbuffer(
            Self::new_softbuffer(display, window, raw)?,
        )))
    }

    fn new_softbuffer(
        display: &softbuffer::Context<OwnedDisplayHandle>,
        window: Arc<dyn Window>,
        raw: Option<RawWindowHandle>,
    ) -> Result<Softbuffer, CpuPresentError> {
        // Winit coalesces exposure events and app redraws on these platforms.
        let reblit_on_redraw = matches!(
            raw,
            Some(RawWindowHandle::Win32(_) | RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))
        );
        let is_wayland = matches!(raw, Some(RawWindowHandle::Wayland(_)));
        Ok(Softbuffer {
            surface: softbuffer::Surface::new(display, window)?,
            configured: None,
            retained: reblit_on_redraw.then(Vec::new),
            is_wayland,
        })
    }

    fn from_backend(backend: Backend) -> Self {
        Self {
            backend,
            history: DamageHistory::new(),
            presented: None,
        }
    }

    /// Forces a complete update on the next call to [`Self::present`].
    pub fn invalidate(&mut self) {
        self.presented = None;
        self.history.clear();
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &mut self.backend {
            iosurface.surface.invalidate();
            iosurface.pending = DamageRegion::EMPTY;
        }
        #[cfg(target_os = "windows")]
        if let Backend::Dib(dib) = &mut self.backend {
            dib.surface.invalidate();
        }
        #[cfg(target_os = "linux")]
        if let Backend::X11Shm(x11) = &mut self.backend {
            x11.surface.invalidate();
        }
    }

    /// Allows reclamation of idle, nonvisible IOSurfaces. Returns whether any became volatile.
    pub fn mark_idle_purgeable(&mut self, now: Instant) -> bool {
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &mut self.backend {
            return iosurface.surface.mark_idle_purgeable(now);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = now;
        false
    }

    /// Returns the next deadline at which an idle IOSurface becomes eligible for reclamation.
    pub fn next_idle_purge_deadline(&self) -> Option<Instant> {
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &self.backend {
            return iosurface.surface.next_idle_purge_deadline();
        }
        None
    }

    /// Allows reclamation of all IOSurfaces and forces a repaint on reveal.
    pub fn mark_occluded_purgeable(&mut self) {
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &mut self.backend {
            iosurface.surface.mark_occluded_purgeable();
        }
        self.invalidate();
    }

    pub(crate) fn has_pending_present(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &self.backend {
            return !iosurface.pending.is_empty();
        }
        false
    }

    /// Renders logical `damage` at `scale_factor` and presents to the physical `size`.
    /// Returns `None` when no frame was committed.
    pub fn present(
        &mut self,
        renderer: &mut CpuUiRenderer,
        list: &DrawList,
        size: [u32; 2],
        scale_factor: f32,
        damage: DamageRegion,
        fonts: &dyn FontResolver,
    ) -> Result<Option<CpuFrameStats>, CpuPresentError> {
        self.present_if(
            renderer,
            PresentFrame {
                list,
                size,
                scale_factor,
                damage,
                fonts,
            },
            || true,
        )
    }

    pub(crate) fn present_if(
        &mut self,
        renderer: &mut CpuUiRenderer,
        mut frame: PresentFrame<'_>,
        can_present: impl FnOnce() -> bool,
    ) -> Result<Option<CpuFrameStats>, CpuPresentError> {
        let geometry = (frame.size, frame.scale_factor);
        if self.presented != Some(geometry) {
            frame.damage = DamageRegion::FULL;
        }
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &mut self.backend {
            let backing_scale = iosurface.window.scale_factor();
            let backing = (frame.size, backing_scale);
            if iosurface.backing_configured != backing {
                if iosurface.backing_configured.0 != frame.size {
                    self.history.clear();
                    frame.damage = DamageRegion::FULL;
                }
                iosurface
                    .surface
                    .resize(frame.size[0], frame.size[1], backing_scale);
                iosurface.backing_configured = backing;
            }
            // The next extraction may report only changes since a dropped frame.
            frame.damage.merge(iosurface.pending);
        }
        let [Some(width), Some(height)] = frame.size.map(NonZeroU32::new) else {
            self.invalidate();
            return Ok(None);
        };
        let reblit = match &self.backend {
            Backend::Softbuffer(soft) => soft.retained.is_some(),
            #[cfg(target_os = "macos")]
            Backend::Iosurface(_) => false,
            #[cfg(target_os = "windows")]
            Backend::Dib(_) => true,
            #[cfg(target_os = "linux")]
            Backend::X11Shm(_) => true,
        };
        if !reblit
            && pixel_rects(&frame.damage, frame.size, frame.scale_factor)
                .next()
                .is_none()
        {
            return Ok(None);
        }

        let mut can_present = Some(can_present);
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &mut self.backend {
            let result = iosurface.present(renderer, &frame, &self.history, || {
                can_present.take().is_some_and(|gate| gate())
            });
            match result {
                Ok(Some(stats)) => {
                    self.history.record(frame.damage);
                    self.presented = Some(geometry);
                    return Ok(Some(stats));
                }
                Ok(None) => return Ok(None),
                Err(CpuPresentError::Platform(platform_err)) => {
                    // Recoverable native IOSurface failure (e.g., IOSurfaceCreate rejected
                    // lazily on first present): switch once to softbuffer and retry full frame.
                    if can_present.is_none() {
                        self.invalidate();
                        return Err(CpuPresentError::Platform(platform_err));
                    }
                    let window = Arc::clone(&iosurface.window);
                    let display = Arc::clone(&iosurface.fallback_display);
                    let raw = window.window_handle().ok().map(|handle| handle.as_raw());
                    let fallback = Self::new_softbuffer(&display, window, raw)
                        .map_err(|_| CpuPresentError::Platform(platform_err))?;
                    self.backend = Backend::Softbuffer(fallback);
                    self.invalidate();
                    frame.damage = DamageRegion::FULL;
                }
                Err(err) => {
                    self.invalidate();
                    return Err(err);
                }
            }
        }

        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if let Some(outcome) =
            self.present_native_persistent(renderer, &mut frame, geometry, &mut can_present)
        {
            return outcome;
        }

        // Softbuffer path (Wayland or native-presenter fallback).
        // Guard invalidates presented/history/configured on error, cancellation, or unwind panic.
        struct SoftGuard<'a> {
            presenter: &'a mut CpuPresenter,
            disarmed: bool,
        }
        impl Drop for SoftGuard<'_> {
            fn drop(&mut self) {
                if !self.disarmed {
                    self.presenter.invalidate();
                    if let Backend::Softbuffer(soft) = &mut self.presenter.backend {
                        soft.configured = None;
                    }
                }
            }
        }
        let mut guard = SoftGuard {
            presenter: self,
            disarmed: false,
        };
        let result = match &mut guard.presenter.backend {
            Backend::Softbuffer(soft) => soft.present(
                renderer,
                &frame,
                [width, height],
                &mut guard.presenter.history,
                || can_present.take().is_some_and(|gate| gate()),
            ),
            #[cfg(target_os = "macos")]
            Backend::Iosurface(_) => unreachable!("handled above"),
            #[cfg(target_os = "windows")]
            Backend::Dib(_) => unreachable!("handled above"),
            #[cfg(target_os = "linux")]
            Backend::X11Shm(_) => unreachable!("handled above"),
        };
        if matches!(result, Ok(Some(_))) {
            guard.presenter.history.record(frame.damage);
            guard.presenter.presented = Some(geometry);
            guard.disarmed = true;
        }
        result
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn present_native_persistent<F: FnOnce() -> bool>(
        &mut self,
        renderer: &mut CpuUiRenderer,
        frame: &mut PresentFrame<'_>,
        geometry: ([u32; 2], f32),
        can_present: &mut Option<F>,
    ) -> Option<Result<Option<CpuFrameStats>, CpuPresentError>> {
        struct InvalidateGuard<'a> {
            presenter: &'a mut CpuPresenter,
            disarmed: bool,
        }
        impl Drop for InvalidateGuard<'_> {
            fn drop(&mut self) {
                if !self.disarmed {
                    self.presenter.invalidate();
                }
            }
        }

        let is_persistent = match &self.backend {
            #[cfg(target_os = "windows")]
            Backend::Dib(_) => true,
            #[cfg(target_os = "linux")]
            Backend::X11Shm(_) => true,
            _ => false,
        };
        if !is_persistent {
            return None;
        }

        let mut guard = InvalidateGuard {
            presenter: self,
            disarmed: false,
        };
        let (result, has_valid_frame, fallback_handles) = match &mut guard.presenter.backend {
            #[cfg(target_os = "windows")]
            Backend::Dib(dib) => {
                let window = Arc::clone(&dib.window);
                let result = present_persistent(
                    &mut dib.surface,
                    renderer,
                    frame,
                    &guard.presenter.history,
                    || can_present.take().is_some_and(|gate| gate()),
                    || window.pre_present_notify(),
                );
                let valid = dib.surface.has_valid_frame();
                let handles = (window, Arc::clone(&dib.fallback_display));
                (result, valid, handles)
            }
            #[cfg(target_os = "linux")]
            Backend::X11Shm(x11) => {
                let window = Arc::clone(&x11.window);
                let result = present_persistent(
                    &mut x11.surface,
                    renderer,
                    frame,
                    &guard.presenter.history,
                    || can_present.take().is_some_and(|gate| gate()),
                    || window.pre_present_notify(),
                );
                let valid = x11.surface.has_valid_frame();
                let handles = (window, Arc::clone(&x11.fallback_display));
                (result, valid, handles)
            }
            _ => unreachable!("checked above"),
        };

        match result {
            Ok(Some(stats)) => {
                guard.presenter.history.record(frame.damage);
                guard.presenter.presented = Some(geometry);
                guard.disarmed = true;
                Some(Ok(Some(stats)))
            }
            Ok(None) => {
                if has_valid_frame {
                    // Exposure reblit was skipped before mutating the surface.
                    guard.disarmed = true;
                }
                Some(Ok(None))
            }
            Err(PersistentCallError::Backing(platform_err)) if can_present.is_some() => {
                // Recoverable lazy backing failure before committing: switch once
                // to softbuffer and retry a full frame.
                let (window, display) = fallback_handles;
                let raw = window.window_handle().ok().map(|handle| handle.as_raw());
                match Self::new_softbuffer(&display, window, raw) {
                    Ok(fallback) => {
                        guard.presenter.backend = Backend::Softbuffer(fallback);
                        guard.presenter.invalidate();
                        frame.damage = DamageRegion::FULL;
                        guard.disarmed = true;
                        None
                    }
                    Err(_) => Some(Err(CpuPresentError::Platform(platform_err))),
                }
            }
            Err(PersistentCallError::Backing(err)) => Some(Err(CpuPresentError::Platform(err))),
            Err(PersistentCallError::Present(err)) => Some(Err(err)),
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
#[derive(Debug)]
enum PersistentCallError {
    Backing(String),
    Present(CpuPresentError),
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
impl From<PersistentError> for PersistentCallError {
    fn from(err: PersistentError) -> Self {
        match err {
            PersistentError::Backing(msg) => Self::Backing(msg),
            PersistentError::Fatal(msg) => Self::Present(CpuPresentError::Platform(msg)),
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
impl From<CpuPresentError> for PersistentCallError {
    fn from(err: CpuPresentError) -> Self {
        Self::Present(err)
    }
}

#[cfg(any(target_os = "windows", target_os = "linux", test))]
fn present_persistent<S: PersistentSurface>(
    surface: &mut S,
    renderer: &mut CpuUiRenderer,
    frame: &PresentFrame<'_>,
    history: &DamageHistory<3>,
    mut can_present: impl FnMut() -> bool,
    mut pre_present_notify: impl FnMut(),
) -> Result<Option<CpuFrameStats>, PersistentCallError> {
    surface.resize(frame.size[0], frame.size[1]);
    let effective_damage = if surface.has_valid_frame() {
        frame.damage
    } else {
        DamageRegion::FULL
    };
    let has_damage = pixel_rects(&effective_damage, frame.size, frame.scale_factor)
        .any(|rect| rect[2] != 0 && rect[3] != 0);
    if !has_damage {
        if !can_present() {
            return Ok(None);
        }
        pre_present_notify();
        return match surface.reblit()? {
            true => Ok(Some(CpuFrameStats::default())),
            false => Ok(None),
        };
    }

    let effective_frame = PresentFrame {
        damage: effective_damage,
        ..*frame
    };
    // Winit coalesces OS WM_PAINT/Expose events and app redraws into one
    // RedrawRequested without exposing dirty OS rects. CPU rasterization still
    // paints only needed damage (buffer_age == 1) directly into the persistent
    // DIB/SHM buffer; blitting the full persistent buffer guarantees uncovered
    // regions never retain stale pixels when exposure coincides with partial
    // app damage.
    let full_blit = [[0, 0, frame.size[0], frame.size[1]]];
    let mut painted = None;
    let committed = surface.present_bgrx(
        &full_blit,
        |pixels, width, height, bytes_per_row, buffer_age| {
            let result = paint_bgrx8_frame(
                renderer,
                &effective_frame,
                history,
                pixels,
                width,
                height,
                bytes_per_row,
                buffer_age,
                &mut can_present,
            );
            let commit = matches!(result, Ok(Some(_)));
            painted = Some(result);
            if commit {
                pre_present_notify();
            }
            commit
        },
    )?;
    let painted = painted.transpose()?;
    Ok(committed.then(|| painted.flatten()).flatten())
}

#[cfg(target_os = "macos")]
impl Iosurface {
    fn present(
        &mut self,
        renderer: &mut CpuUiRenderer,
        frame: &PresentFrame<'_>,
        history: &DamageHistory<3>,
        can_present: impl FnOnce() -> bool,
    ) -> Result<Option<CpuFrameStats>, CpuPresentError> {
        let mut painted = None;
        let committed = self
            .surface
            .present(|pixels, meta| {
                let result = paint_iosurface(renderer, frame, history, pixels, meta, can_present);
                let commit = matches!(result, Ok(Some(_)));
                painted = Some(result);
                if commit {
                    self.window.pre_present_notify();
                }
                commit
            })
            .map_err(CpuPresentError::Platform)?;
        let painted = painted.transpose()?;
        if committed {
            self.pending = DamageRegion::EMPTY;
            Ok(painted.flatten())
        } else {
            self.pending = frame.damage;
            if painted.is_none() {
                // All buffers were busy. A static window may have no other redraw pending.
                self.window.request_redraw();
            }
            Ok(None)
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
#[allow(clippy::too_many_arguments)]
fn paint_bgrx8_frame(
    renderer: &mut CpuUiRenderer,
    frame: &PresentFrame<'_>,
    history: &DamageHistory<3>,
    pixels: &mut [u8],
    width: u32,
    height: u32,
    bytes_per_row: usize,
    buffer_age: usize,
    can_present: impl FnOnce() -> bool,
) -> Result<Option<CpuFrameStats>, CpuPresentError> {
    let needed = history.damage_for_age(frame.damage, buffer_age);
    let target = CpuTarget::new(
        pixels,
        width,
        height,
        bytes_per_row,
        CpuPixelFormat::Bgrx8Srgb,
        frame.scale_factor,
    );
    let stats = renderer.render(frame.list, target, needed, frame.fonts)?;
    Ok(can_present().then_some(stats))
}

#[cfg(target_os = "macos")]
fn paint_iosurface(
    renderer: &mut CpuUiRenderer,
    frame: &PresentFrame<'_>,
    history: &DamageHistory<3>,
    pixels: &mut [u8],
    meta: fret_platform_macos::IosurfaceFrameMeta,
    can_present: impl FnOnce() -> bool,
) -> Result<Option<CpuFrameStats>, CpuPresentError> {
    paint_bgrx8_frame(
        renderer,
        frame,
        history,
        pixels,
        meta.width,
        meta.height,
        meta.bytes_per_row,
        meta.buffer_age,
        can_present,
    )
}

impl Softbuffer {
    fn present(
        &mut self,
        renderer: &mut CpuUiRenderer,
        frame: &PresentFrame<'_>,
        size: [NonZeroU32; 2],
        history: &mut DamageHistory<3>,
        can_present: impl FnOnce() -> bool,
    ) -> Result<Option<CpuFrameStats>, CpuPresentError> {
        let len = validate_softbuffer_size(frame.size, self.is_wayland)?;
        let [width, height] = size;
        if self.configured != Some(size) {
            self.surface.resize(width, height)?;
            self.configured = Some(size);
            history.clear();
        }
        let window = Arc::clone(self.surface.window());
        let mut buffer = self.surface.buffer_mut()?;
        let needed = history.damage_for_age(frame.damage, usize::from(buffer.age()));
        let stats = if let Some(pixels) = &mut self.retained {
            pixels.try_reserve(len.saturating_sub(pixels.len()))?;
            pixels.resize(len, 0);
            render_xrgb(renderer, frame, pixels, frame.damage)?
        } else {
            render_xrgb(renderer, frame, &mut buffer, needed)?
        };
        if !can_present() {
            return Ok(None);
        }
        if let Some(pixels) = &self.retained {
            copy_xrgb_rows(pixels, &mut buffer, frame.size, frame.scale_factor, needed);
        }
        window.pre_present_notify();
        if self.retained.is_some() || frame.damage.is_full() {
            buffer.present()
        } else {
            const PLACEHOLDER: softbuffer::Rect = softbuffer::Rect {
                x: 0,
                y: 0,
                width: NonZeroU32::MIN,
                height: NonZeroU32::MIN,
            };
            let mut rects = [PLACEHOLDER; DamageRegion::MAX_RECTS];
            let mut count = 0;
            for [x, y, width, height] in pixel_rects(&frame.damage, frame.size, frame.scale_factor)
            {
                let [Some(width), Some(height)] = [width, height].map(NonZeroU32::new) else {
                    continue;
                };
                rects[count] = softbuffer::Rect {
                    x,
                    y,
                    width,
                    height,
                };
                count += 1;
            }
            buffer.present_with_damage(&rects[..count])
        }?;
        Ok(Some(stats))
    }
}

impl From<softbuffer::SoftBufferError> for CpuPresentError {
    fn from(error: softbuffer::SoftBufferError) -> Self {
        Self::Platform(error.to_string())
    }
}

fn render_xrgb(
    renderer: &mut CpuUiRenderer,
    frame: &PresentFrame<'_>,
    pixels: &mut [u32],
    damage: DamageRegion,
) -> Result<CpuFrameStats, CpuPresentError> {
    let [width, height] = frame.size;
    let target = CpuTarget::from_xrgb32(pixels, width, height, width as usize, frame.scale_factor);
    Ok(renderer.render(frame.list, target, damage, frame.fonts)?)
}

fn copy_xrgb_rows(
    pixels: &[u32],
    buffer: &mut [u32],
    extent: [u32; 2],
    scale: f32,
    damage: DamageRegion,
) {
    let stride = extent[0] as usize;
    for rect in pixel_rects(&damage, extent, scale) {
        let [x, y, width, height] = rect.map(|value| value as usize);
        for row in y..y + height {
            let start = row * stride + x;
            let end = start + width;
            buffer[start..end].copy_from_slice(&pixels[start..end]);
        }
    }
}

#[cfg(test)]
mod tests {
    use fret_render::{Color, Rect, font_resolver};

    use super::*;

    #[test]
    fn softbuffer_size_validation_rejects_overflow_and_wayland_shm_limits() {
        assert_eq!(
            validate_softbuffer_size([1920, 1080], false).unwrap(),
            1920 * 1080
        );
        assert_eq!(
            validate_softbuffer_size([5528, 3320], true).unwrap(),
            5528 * 3320
        );
        assert!(matches!(
            validate_softbuffer_size([u32::MAX, 2], false),
            Err(CpuPresentError::BufferSize)
        ));
        // Wayland shm pool rounds byte size up to 4 KiB inside i32.
        assert!(matches!(
            validate_softbuffer_size([1 << 16, 1 << 14], true),
            Err(CpuPresentError::BufferSize)
        ));
        assert!(matches!(
            validate_softbuffer_size([536_870_912, 1], true),
            Err(CpuPresentError::BufferSize)
        ));
        assert!(validate_softbuffer_size([536_869_888, 1], true).is_ok());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn iosurface_paint_respects_age_stride_opaque_black_and_commit_gate() {
        let mut meta = fret_platform_macos::IosurfaceFrameMeta::default();
        meta.width = 3;
        meta.height = 2;
        meta.bytes_per_row = 16;
        meta.buffer_age = 2;
        let mut history = DamageHistory::<3>::new();
        history.record(Rect::new(0.0, 0.0, 1.0, 1.0).into());
        let mut renderer = CpuUiRenderer::new();
        renderer.set_clear_color(Color::TRANSPARENT);
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, 3.0, 2.0),
            Color::from_srgb8(255, 0, 0, 128),
            Default::default(),
            1.0,
            Default::default(),
        );
        let frame = PresentFrame {
            list: &list,
            size: [3, 2],
            scale_factor: 1.0,
            damage: Rect::new(2.0, 1.0, 1.0, 1.0).into(),
            fonts: &font_resolver(|_| None),
        };
        let mut pixels = [0xaa; 32];
        let cancelled =
            paint_iosurface(&mut renderer, &frame, &history, &mut pixels, meta, || false).unwrap();
        assert!(cancelled.is_none());
        // Linear premul red at alpha 128/255 over black encodes to sRGB 188 with opaque alpha 255.
        assert_eq!(pixels[..4], [0, 0, 188, 255]);
        assert_eq!(pixels[4..24], [0xaa; 20]);
        assert_eq!(pixels[24..28], [0, 0, 188, 255]);
        assert_eq!(pixels[28..], [0xaa; 4]);
        meta.buffer_age = 0;
        let committed =
            paint_iosurface(&mut renderer, &frame, &history, &mut pixels, meta, || true)
                .unwrap()
                .unwrap();
        assert_eq!(committed.pixels_touched, 6);
        assert_eq!(pixels[12..16], [0xaa; 4]);
        assert_eq!(pixels[28..], [0xaa; 4]);
        // Compare against XRGB32 output: exact RGB byte parity.
        let mut xrgb = [0u32; 6];
        render_xrgb(&mut renderer, &frame, &mut xrgb, DamageRegion::FULL).unwrap();
        assert_eq!(xrgb[0], 0x00bc_0000);
        assert_eq!([pixels[2], pixels[1], pixels[0]], [0xbc, 0x00, 0x00]);
        assert!(matches!(
            paint_iosurface(&mut renderer, &frame, &history, &mut [], meta, || panic!(
                "commit gate called on a failed render"
            )),
            Err(CpuPresentError::Render(_))
        ));
    }

    #[test]
    fn aged_xrgb_buffer_replays_only_missed_damage() {
        let mut history = DamageHistory::<3>::new();
        let first = Rect::new(0.0, 0.0, 1.0, 1.0);
        let second = Rect::new(2.0, 0.0, 1.0, 1.0);
        let mut list = DrawList::new();
        for (rect, color) in [
            (first, Color::from_srgb8(255, 0, 0, 128)),
            (second, Color::from_srgb8(0, 0, 255, 255)),
        ] {
            list.push_quad(rect, color, Default::default(), 1.0, Default::default());
        }
        let frame = PresentFrame {
            list: &list,
            size: [3, 1],
            scale_factor: 1.0,
            damage: second.into(),
            fonts: &font_resolver(|_| None),
        };
        history.record(first.into());
        let mut renderer = CpuUiRenderer::new();
        let mut buffer = [0, 0x00ff00, 0];
        let needed = history.damage_for_age(frame.damage, 2);
        let stats = render_xrgb(&mut renderer, &frame, &mut buffer, needed).unwrap();
        assert_eq!(stats.pixels_touched, 2);
        assert_eq!(buffer, [0xbc0000, 0x00ff00, 0x0000ff]);
        let needed = history.damage_for_age(frame.damage, 0);
        let stats = render_xrgb(&mut renderer, &frame, &mut buffer, needed).unwrap();
        assert_eq!(stats.pixels_touched, 3);
        assert_eq!(buffer, [0xbc0000, 0, 0x0000ff]);
    }

    #[test]
    fn copy_xrgb_rows_preserves_words_and_untouched_pixels() {
        let pixels = std::array::from_fn::<_, 12, _>(|i| 0x123400 + i as u32);
        let mut buffer = [0; 12];
        let damage = Rect::new(0.5, 0.5, 1.0, 1.5).into();
        copy_xrgb_rows(&pixels, &mut buffer, [4, 3], 2.0, damage);
        assert_eq!(
            buffer,
            [
                0, 0, 0, 0, 0, pixels[5], pixels[6], 0, 0, pixels[9], pixels[10], 0
            ]
        );
        copy_xrgb_rows(&pixels, &mut buffer, [4, 3], 2.0, DamageRegion::FULL);
        assert_eq!(buffer, pixels);
    }

    #[derive(Default)]
    struct FakePersistentSurface {
        size: (u32, u32),
        valid: bool,
        pixels: Vec<u8>,
        reblits: usize,
        last_damage: Vec<[u32; 4]>,
        fail_before_paint: Option<PersistentError>,
        fail_on_reblit: Option<PersistentError>,
        reblit_result: Option<bool>,
    }

    impl FakePersistentSurface {
        fn new(width: u32, height: u32) -> Self {
            Self {
                size: (width, height),
                valid: false,
                pixels: vec![0xaa; (width * height * 4) as usize],
                reblits: 0,
                last_damage: Vec::new(),
                fail_before_paint: None,
                fail_on_reblit: None,
                reblit_result: None,
            }
        }
    }

    impl PersistentSurface for FakePersistentSurface {
        fn resize(&mut self, width: u32, height: u32) {
            if self.size != (width, height) {
                self.size = (width, height);
                self.valid = false;
                self.pixels.resize((width * height * 4) as usize, 0xaa);
            }
        }

        fn has_valid_frame(&self) -> bool {
            self.valid
        }

        fn reblit(&mut self) -> Result<bool, PersistentError> {
            if let Some(err) = self.fail_on_reblit.take() {
                return Err(err);
            }
            if !self.valid {
                return Ok(false);
            }
            if let Some(res) = self.reblit_result.take() {
                return Ok(res);
            }
            self.reblits += 1;
            Ok(true)
        }

        fn present_bgrx(
            &mut self,
            damage_rects: &[[u32; 4]],
            paint: impl FnOnce(&mut [u8], u32, u32, usize, usize) -> bool,
        ) -> Result<bool, PersistentError> {
            if let Some(err) = self.fail_before_paint.take() {
                return Err(err);
            }
            let age = usize::from(std::mem::take(&mut self.valid));
            let stride = self.size.0 as usize * 4;
            if !paint(&mut self.pixels, self.size.0, self.size.1, stride, age) {
                return Ok(false);
            }
            self.last_damage = if age == 0 {
                vec![[0, 0, self.size.0, self.size.1]]
            } else {
                damage_rects.to_vec()
            };
            self.valid = true;
            Ok(true)
        }
    }

    #[test]
    fn persistent_surface_handles_full_partial_exposure_cancel_and_resize() {
        let mut surface = FakePersistentSurface::new(4, 2);
        let mut history = DamageHistory::<3>::new();
        let mut renderer = CpuUiRenderer::new();
        renderer.set_clear_color(Color::TRANSPARENT);
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::from_srgb8(255, 0, 0, 255),
            Default::default(),
            1.0,
            Default::default(),
        );
        let fonts = font_resolver(|_| None);

        // First frame (age 0) repaints full surface even if caller passes empty/partial damage.
        let mut notifies = 0;
        let frame_full = PresentFrame {
            list: &list,
            size: [4, 2],
            scale_factor: 1.0,
            damage: DamageRegion::EMPTY,
            fonts: &fonts,
        };
        let stats = present_persistent(
            &mut surface,
            &mut renderer,
            &frame_full,
            &history,
            || true,
            || notifies += 1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(stats.pixels_touched, 8);
        assert_eq!(surface.last_damage, vec![[0, 0, 4, 2]]);
        assert_eq!(notifies, 1);
        assert!(surface.has_valid_frame());
        history.record(DamageRegion::FULL);

        // Empty-damage exposure redraw uses zero-raster reblit.
        let stats = present_persistent(
            &mut surface,
            &mut renderer,
            &frame_full,
            &history,
            || true,
            || notifies += 1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(stats.pixels_touched, 0);
        assert_eq!(surface.reblits, 1);
        assert_eq!(notifies, 2);

        // Exposure cancelled by gate keeps surface valid and skips notify/reblit.
        let skipped = present_persistent(
            &mut surface,
            &mut renderer,
            &frame_full,
            &history,
            || false,
            || notifies += 1,
        )
        .unwrap();
        assert!(skipped.is_none());
        assert!(surface.has_valid_frame());
        assert_eq!(surface.reblits, 1);
        assert_eq!(notifies, 2);

        // Partial damage at age 1 paints and blits only the damaged pixel rect.
        let mut list2 = DrawList::new();
        list2.push_quad(
            Rect::new(0.0, 0.0, 4.0, 2.0),
            Color::from_srgb8(0, 0, 255, 255),
            Default::default(),
            1.0,
            Default::default(),
        );
        let partial = PresentFrame {
            list: &list2,
            size: [4, 2],
            scale_factor: 1.0,
            damage: Rect::new(2.0, 1.0, 2.0, 1.0).into(),
            fonts: &fonts,
        };
        let stats = present_persistent(
            &mut surface,
            &mut renderer,
            &partial,
            &history,
            || true,
            || notifies += 1,
        )
        .unwrap()
        .unwrap();
        // Partial damage at age 1 rasterizes only the damaged rect while blitting the full
        // persistent buffer so coalesced OS exposure events never leave stale pixels.
        assert_eq!(stats.pixels_touched, 2);
        assert_eq!(surface.last_damage, vec![[0, 0, 4, 2]]);
        assert_eq!(notifies, 3);
        // Untouched pixel (0, 0) stays red BGRX; damaged pixel (2, 1) becomes blue BGRX.
        assert_eq!(&surface.pixels[0..4], &[0, 0, 255, 255]);
        assert_eq!(&surface.pixels[(4 + 2) * 4..(4 + 3) * 4], &[255, 0, 0, 255]);

        // Cancellation during paint invalidates surface so the next frame repaints fully.
        let cancelled = present_persistent(
            &mut surface,
            &mut renderer,
            &partial,
            &history,
            || false,
            || notifies += 1,
        )
        .unwrap();
        assert!(cancelled.is_none());
        assert!(!surface.has_valid_frame());
        assert_eq!(notifies, 3);

        // Resize forces full repaint on the new dimensions.
        let resized = PresentFrame {
            list: &list2,
            size: [3, 2],
            scale_factor: 1.0,
            damage: Rect::new(0.0, 0.0, 1.0, 1.0).into(),
            fonts: &fonts,
        };
        let stats = present_persistent(
            &mut surface,
            &mut renderer,
            &resized,
            &history,
            || true,
            || notifies += 1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(stats.pixels_touched, 6);
        assert_eq!(surface.last_damage, vec![[0, 0, 3, 2]]);
        assert_eq!(notifies, 4);

        // Lazy backing failure surfaces as Backing before invoking can_present gate.
        surface.fail_before_paint = Some(PersistentError::Backing("backing alloc failed".into()));
        let mut gate_called = false;
        let err = present_persistent(
            &mut surface,
            &mut renderer,
            &resized,
            &history,
            || {
                gate_called = true;
                true
            },
            || notifies += 1,
        );
        assert!(matches!(
            err,
            Err(PersistentCallError::Backing(msg)) if msg == "backing alloc failed"
        ));
        assert!(!gate_called);

        // Non-backing pre-paint failure (e.g. reentrancy) surfaces as Present (no fallback).
        surface.fail_before_paint = Some(PersistentError::Fatal("reentrant present".into()));
        let err = present_persistent(
            &mut surface,
            &mut renderer,
            &resized,
            &history,
            || {
                gate_called = true;
                true
            },
            || notifies += 1,
        );
        assert!(matches!(
            err,
            Err(PersistentCallError::Present(CpuPresentError::Platform(msg)))
                if msg == "reentrant present"
        ));
        assert!(!gate_called);
    }

    #[test]
    fn x11_window_xid_accepts_xlib_and_xcb_only() {
        use winit::raw_window_handle::{WaylandWindowHandle, XcbWindowHandle, XlibWindowHandle};

        let xlib = RawWindowHandle::Xlib(XlibWindowHandle::new(42));
        assert_eq!(x11_window_xid(xlib), Some(42));

        let xlib_zero = RawWindowHandle::Xlib(XlibWindowHandle::new(0));
        assert_eq!(x11_window_xid(xlib_zero), None);

        let xcb = RawWindowHandle::Xcb(XcbWindowHandle::new(NonZeroU32::new(77).unwrap()));
        assert_eq!(x11_window_xid(xcb), Some(77));

        let wayland =
            RawWindowHandle::Wayland(WaylandWindowHandle::new(std::ptr::NonNull::dangling()));
        assert_eq!(x11_window_xid(wayland), None);
    }
}
