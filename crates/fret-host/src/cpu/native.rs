use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

#[cfg(target_os = "macos")]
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
/// Win32 and X11 retain one XRGB frame to repaint exposed windows.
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
        let reblit = matches!(&self.backend, Backend::Softbuffer(soft) if soft.retained.is_some());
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

        // Softbuffer path (native Windows/Linux or macOS fallback).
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
        };
        if matches!(result, Ok(Some(_))) {
            guard.presenter.history.record(frame.damage);
            guard.presenter.presented = Some(geometry);
            guard.disarmed = true;
        }
        result
    }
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

#[cfg(target_os = "macos")]
fn paint_iosurface(
    renderer: &mut CpuUiRenderer,
    frame: &PresentFrame<'_>,
    history: &DamageHistory<3>,
    pixels: &mut [u8],
    meta: fret_platform_macos::IosurfaceFrameMeta,
    can_present: impl FnOnce() -> bool,
) -> Result<Option<CpuFrameStats>, CpuPresentError> {
    let needed = history.damage_for_age(frame.damage, meta.buffer_age);
    let target = CpuTarget::new(
        pixels,
        meta.width,
        meta.height,
        meta.bytes_per_row,
        CpuPixelFormat::Bgrx8Srgb,
        frame.scale_factor,
    );
    let stats = renderer.render(frame.list, target, needed, frame.fonts)?;
    Ok(can_present().then_some(stats))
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
}
