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
    configured: ([u32; 2], f32),
    pending: DamageRegion,
}

#[derive(Debug)]
struct Softbuffer {
    surface: softbuffer::Surface<OwnedDisplayHandle, Arc<dyn Window>>,
    configured: Option<[NonZeroU32; 2]>,
    retained: Option<Vec<u32>>,
}

impl CpuPresenter {
    /// Create a software presentation surface for the supplied display and window.
    pub fn new(
        display: OwnedDisplayHandle,
        window: Arc<dyn Window>,
    ) -> Result<Self, CpuPresentError> {
        let display = softbuffer::Context::new(display)?;
        Self::with_display(&display, window)
    }

    pub(crate) fn with_display(
        display: &softbuffer::Context<OwnedDisplayHandle>,
        window: Arc<dyn Window>,
    ) -> Result<Self, CpuPresentError> {
        let raw = window.window_handle().ok().map(|handle| handle.as_raw());
        #[cfg(target_os = "macos")]
        if let Some(raw) = raw {
            let size = window.surface_size();
            let scale = window.scale_factor();
            if let Ok(surface) =
                fret_platform_macos::IosurfacePresenter::new(raw, size.width, size.height, scale)
            {
                return Ok(Self::from_backend(Backend::Iosurface(Iosurface {
                    surface,
                    window,
                    configured: ([size.width, size.height], scale as f32),
                    pending: DamageRegion::EMPTY,
                })));
            }
        }
        // Winit coalesces exposure events and app redraws on these platforms.
        let reblit_on_redraw = matches!(
            raw,
            Some(RawWindowHandle::Win32(_) | RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))
        );
        Ok(Self::from_backend(Backend::Softbuffer(Softbuffer {
            surface: softbuffer::Surface::new(display, window)?,
            configured: None,
            retained: reblit_on_redraw.then(Vec::new),
        })))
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

    /// Allows reclamation of all IOSurfaces and forces a repaint on reveal.
    pub fn mark_occluded_purgeable(&mut self) {
        #[cfg(target_os = "macos")]
        if let Backend::Iosurface(iosurface) = &mut self.backend {
            iosurface.surface.mark_occluded_purgeable();
        }
        self.invalidate();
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
            if iosurface.configured != geometry {
                if iosurface.configured.0 != frame.size {
                    self.history.clear();
                }
                iosurface
                    .surface
                    .resize(frame.size[0], frame.size[1], frame.scale_factor.into());
                iosurface.configured = geometry;
                frame.damage = DamageRegion::FULL;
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
        let result = match &mut self.backend {
            #[cfg(target_os = "macos")]
            Backend::Iosurface(iosurface) => {
                iosurface.present(renderer, &frame, &self.history, can_present)
            }
            Backend::Softbuffer(soft) => {
                let result = soft.present(
                    renderer,
                    &frame,
                    [width, height],
                    &mut self.history,
                    can_present,
                );
                if result.is_err() {
                    soft.configured = None;
                }
                if matches!(result, Ok(None)) {
                    // A cancelled write may have modified an age-one buffer.
                    self.invalidate();
                }
                result
            }
        };
        match &result {
            Ok(Some(_)) => {
                self.history.record(frame.damage);
                self.presented = Some(geometry);
            }
            Ok(None) => {}
            Err(_) => self.invalidate(),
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
        CpuPixelFormat::Bgra8Srgb,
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
            let len = (width.get() as usize)
                .checked_mul(height.get() as usize)
                .ok_or(CpuPresentError::BufferSize)?;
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

    #[cfg(target_os = "macos")]
    #[test]
    fn iosurface_paint_respects_age_stride_and_commit_gate() {
        let mut meta = fret_platform_macos::IosurfaceFrameMeta::default();
        meta.width = 3;
        meta.height = 2;
        meta.bytes_per_row = 16;
        meta.buffer_age = 2;
        let mut history = DamageHistory::<3>::new();
        history.record(Rect::new(0.0, 0.0, 1.0, 1.0).into());
        let mut renderer = CpuUiRenderer::new();
        renderer.set_clear_color(Color::from_srgb8(255, 0, 0, 255));
        let frame = PresentFrame {
            list: &DrawList::new(),
            size: [3, 2],
            scale_factor: 1.0,
            damage: Rect::new(2.0, 1.0, 1.0, 1.0).into(),
            fonts: &font_resolver(|_| None),
        };
        let mut pixels = [0xaa; 32];
        let cancelled =
            paint_iosurface(&mut renderer, &frame, &history, &mut pixels, meta, || false).unwrap();
        assert!(cancelled.is_none());
        assert_eq!(pixels[..4], [0, 0, 255, 255]);
        assert_eq!(pixels[4..24], [0xaa; 20]);
        assert_eq!(pixels[24..28], [0, 0, 255, 255]);
        assert_eq!(pixels[28..], [0xaa; 4]);
        meta.buffer_age = 0;
        let committed =
            paint_iosurface(&mut renderer, &frame, &history, &mut pixels, meta, || true)
                .unwrap()
                .unwrap();
        assert_eq!(committed.pixels_touched, 6);
        assert_eq!(pixels[12..16], [0xaa; 4]);
        assert_eq!(pixels[28..], [0xaa; 4]);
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
