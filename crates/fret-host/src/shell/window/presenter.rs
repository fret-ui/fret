#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_render::Color;
#[cfg(feature = "backend-wgpu")]
use std::time::{Duration, Instant};
use winit::{dpi::PhysicalSize, event::SurfaceSizeWriter, window::Theme};

use super::super::HostConfig;
#[cfg(feature = "backend-wgpu")]
use super::super::{HostError, SharedGpuContext};
#[cfg(feature = "backend-wgpu")]
use super::PlatformWindowSeam;
#[cfg(all(test, feature = "backend-wgpu"))]
use super::SurfaceCoordinates;
use super::{NativeWindow, window_seam::clamped_pixels};
#[cfg(feature = "backend-wgpu")]
pub(in crate::session) use crate::surface::WindowGpu;
#[cfg(feature = "backend-wgpu")]
use crate::surface::{
    BackoffAction, GpuError, GpuOptions, SurfaceAcquireOutcome, SurfaceBackoff, SwapchainPolicy,
};
use fret_core::{UiScalePolicy, UiScaleSnap};

#[derive(Clone, Copy)]
pub(in crate::session) struct WindowOptions {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) clear_color: Color,
    #[cfg(feature = "backend-wgpu")]
    pub(super) present_mode: wgpu::PresentMode,
    #[cfg(feature = "backend-wgpu")]
    pub(super) display_color: crate::surface::DisplayColor,
    #[cfg(feature = "backend-wgpu")]
    pub(super) transparent: bool,
    pub(in crate::session) theme: Option<Theme>,
    #[cfg(feature = "devtools")]
    pub(in crate::session) visual_inspector: bool,
    pub(in crate::session) scale_policy: UiScalePolicy,
    pub(in crate::session) scale_snap: UiScaleSnap,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) crisp_edges: bool,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(in crate::session) text_render_mode: fret_render::TextRenderMode,
}

impl From<&HostConfig> for WindowOptions {
    fn from(config: &HostConfig) -> Self {
        Self {
            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
            clear_color: config.clear_color,
            #[cfg(feature = "backend-wgpu")]
            present_mode: config.present_mode,
            #[cfg(feature = "backend-wgpu")]
            display_color: config.display_color,
            #[cfg(feature = "backend-wgpu")]
            transparent: config.transparent,
            theme: config.theme,
            #[cfg(feature = "devtools")]
            visual_inspector: config.visual_inspector,
            scale_policy: config.ui_scale_policy,
            scale_snap: config.ui_scale_snap,
            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
            crisp_edges: config.crisp_edges,
            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
            text_render_mode: config.text_render_mode,
        }
    }
}

#[cfg(feature = "backend-cpu")]
impl WindowOptions {
    pub(in crate::session) fn apply_cpu_renderer(self, renderer: &mut fret_cpu::CpuUiRenderer) {
        renderer.set_crisp_edges(self.crisp_edges);
        renderer
            .glyph_cache_mut()
            .set_text_render_mode(self.text_render_mode);
    }
}

#[cfg(feature = "backend-wgpu")]
impl WindowOptions {
    pub(in crate::session) fn gpu(self) -> GpuOptions {
        GpuOptions::new(
            self.clear_color,
            self.present_mode,
            self.transparent,
            self.display_color,
        )
    }
}

#[cfg(feature = "backend-wgpu")]
fn configured_pixels(size: PhysicalSize<u32>, config: &wgpu::SurfaceConfiguration) -> [u32; 2] {
    [size.width.min(config.width), size.height.min(config.height)]
}

#[cfg(feature = "backend-wgpu")]
#[derive(Default)]
pub(in crate::session) struct SurfaceSchedule {
    backoff: SurfaceBackoff,
    pub(in crate::session) retry_at: Option<Instant>,
    pub(in crate::session) reconfigure_at: Option<Instant>,
    pub(in crate::session) configuration_rejected: bool,
    glyph_due: Option<Instant>,
    glyph_peer_retries: u32,
}

// WindowGpu currently flattens wgpu's scoped error into GpuError and broadcasts it.
#[cfg(feature = "backend-wgpu")]
const SCOPED_CONFIGURATION_ERROR: &str = "surface configuration failed: ";
#[cfg(feature = "backend-wgpu")]
const CONFIGURATION_WAIT_TIMEOUT: &str =
    "Failed to wait for GPU to come idle before reconfiguring the Surface";
#[cfg(feature = "backend-wgpu")]
const INVALID_SURFACE: &str = "Invalid surface";

#[cfg(feature = "backend-wgpu")]
pub(in crate::session) fn configuration_error_was_reported(error: &HostError) -> bool {
    matches!(error, HostError::Gpu(message) if message.starts_with(SCOPED_CONFIGURATION_ERROR))
}

#[cfg(feature = "backend-wgpu")]
impl SurfaceSchedule {
    pub(in crate::session) fn defer_glyphs(
        &mut self,
        pressure: fret_wgpu::GlyphAtlasPressure,
        now: Instant,
    ) -> bool {
        use fret_wgpu::GlyphAtlasPressure;

        if pressure != GlyphAtlasPressure::PinnedByPeer {
            self.glyph_peer_retries = 0;
        }
        self.glyph_due = match pressure {
            GlyphAtlasPressure::AwaitingSubmit => Some(now + Duration::from_millis(16)),
            GlyphAtlasPressure::PinnedByPeer => {
                let delay = Duration::from_millis(16 << self.glyph_peer_retries);
                self.glyph_peer_retries = (self.glyph_peer_retries + 1).min(4);
                Some(now + delay)
            }
            _ => None,
        };
        pressure == GlyphAtlasPressure::WorkQuota
    }

    pub(in crate::session) fn finish_configuration<T>(
        &mut self,
        result: Result<Option<T>, GpuError>,
        graphics: &mut Option<impl Sized>,
        now: Instant,
    ) -> Result<Option<T>, HostError> {
        if graphics.is_none() || result.is_err() {
            self.reconfigure_at = None;
        }
        match result {
            Err(error) => {
                if let Some(message) = error.message().strip_prefix(SCOPED_CONFIGURATION_ERROR) {
                    for cause in message.lines().map(str::trim) {
                        match cause {
                            INVALID_SURFACE => {
                                // wgpu-core folds swapchain surface loss into InvalidSurface.
                                *graphics = None;
                            }
                            CONFIGURATION_WAIT_TIMEOUT => {}
                            _ => continue,
                        }
                        // Both configuration failures need a timed wake, even on a static UI.
                        self.advance(SurfaceAcquireOutcome::Timeout, now);
                        return Ok(None);
                    }
                }
                self.retry_at = None;
                self.configuration_rejected = true;
                Err(error.into())
            }
            result => Ok(result?),
        }
    }

    fn reconfigure_due(&self, now: Instant) -> bool {
        self.reconfigure_at.is_some_and(|at| at <= now)
    }

    pub(super) fn update_surface(
        &mut self,
        now: Instant,
        current: [u32; 2],
        update: impl FnOnce(bool) -> Result<Option<[u32; 2]>, GpuError>,
    ) -> Result<Option<[u32; 2]>, GpuError> {
        let due = self.reconfigure_due(now);
        let result = update(due);
        // A coalesced resize or a calibration-only update leaves the same
        // swapchain in service. It has not satisfied a future recovery request.
        if due || !matches!(result, Ok(Some(size)) if size == current) {
            self.reconfigure_at = None;
        }
        result
    }

    pub(super) fn resize(
        &mut self,
        pacing: &mut super::WindowPacing,
        old: [u32; 2],
        new: [u32; 2],
    ) {
        // A pending callback or timer already covers the new extent. Preserve its original
        // deadline and any outstanding suboptimal/outdated configuration request.
        if old.contains(&0) != new.contains(&0) {
            pacing.reset();
        }
        self.configuration_rejected = false;
    }

    fn wake(&mut self, now: Instant, mut request: impl FnMut()) -> Option<Instant> {
        if self.configuration_rejected {
            return None;
        }
        if let Some(at) = self.retry_at {
            if at > now {
                return Some(at);
            }
            self.retry_at = None;
            request();
        }
        if self.reconfigure_at.is_some_and(|at| at <= now) {
            request();
        }
        if self.glyph_due.is_some_and(|at| at <= now) {
            self.glyph_due = None;
            request();
        }
        self.reconfigure_at
            .filter(|&at| at > now)
            .into_iter()
            .chain(self.glyph_due)
            .min()
    }

    pub(in crate::session) fn advance(
        &mut self,
        outcome: SurfaceAcquireOutcome,
        now: Instant,
    ) -> BackoffAction {
        let action = self.backoff.advance(outcome);
        match action {
            BackoffAction::Present
            | BackoffAction::SuspendUntilVisible
            | BackoffAction::RecreateDevice => {
                self.retry_at = None;
                self.reconfigure_at = None;
            }
            BackoffAction::PresentAndReconfigureImmediate | BackoffAction::ReconfigureImmediate => {
                self.reconfigure_at = Some(now);
            }
            BackoffAction::PresentThenRetryReconfigureAfter(delay) => {
                self.reconfigure_at.get_or_insert(now + delay);
            }
            BackoffAction::RetryAfter(delay) => {
                let retry = now + delay;
                self.retry_at = Some(retry);
                match outcome {
                    SurfaceAcquireOutcome::Outdated => self.reconfigure_at = Some(retry),
                    SurfaceAcquireOutcome::SurfaceLost => self.reconfigure_at = None,
                    _ => {}
                }
            }
            BackoffAction::RecreateSurface => {
                self.reconfigure_at = None;
            }
        }
        action
    }
}

impl NativeWindow {
    pub(in crate::session) fn confirm_popup_size(
        &mut self,
        size: PhysicalSize<u32>,
        limit: Option<u32>,
    ) {
        if self.inner_size != size {
            self.resize(size, limit);
        }
    }

    pub(in crate::session) fn resize(&mut self, size: PhysicalSize<u32>, limit: Option<u32>) {
        self.inner_size = size;
        let pixels = clamped_pixels(size, limit.unwrap_or(u32::MAX));
        if self.coordinates.pixels != pixels {
            #[cfg(target_os = "windows")]
            self.invalidate_ime_area();
            #[cfg(feature = "backend-wgpu")]
            {
                self.surface_dirty = true;
                self.surface_schedule
                    .resize(&mut self.pacing, self.coordinates.pixels, pixels);
            }
            self.coordinates.pixels = pixels;
            self.extracted = None;
            #[cfg(feature = "backend-cpu")]
            if let Some(cpu) = &mut self.cpu {
                cpu.invalidate();
            }
        }
        if !pixels.contains(&0) {
            #[cfg(feature = "backend-wgpu")]
            if self.occluded {
                self.occluded = false;
                self.surface_schedule = SurfaceSchedule::default();
                self.pacing.reset();
            }
            self.request_redraw();
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(in crate::session) fn swapchain_policy(&self) -> SwapchainPolicy {
        let options = self.options.gpu();
        if self.popup.is_some() {
            SwapchainPolicy::transient(options)
        } else {
            SwapchainPolicy::new(options)
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(in crate::session) fn configure_surface(
        &mut self,
        gpu: &SharedGpuContext,
        now: Instant,
    ) -> Result<bool, HostError> {
        if self.surface_dirty || self.surface_schedule.reconfigure_due(now) {
            let policy = self.swapchain_policy();
            if let Some(graphics) = &mut self.gpu {
                self.surface_dirty = true;
                let size = self.window.surface_size();
                if size.width == 0 || size.height == 0 {
                    graphics.invalidate_configuration();
                    self.surface_schedule.reconfigure_at = None;
                    self.resize(size, None);
                    return Ok(false);
                }
                let current = [graphics.config.width, graphics.config.height];
                let result = self.surface_schedule.update_surface(now, current, |due| {
                    let ready = if due {
                        graphics.reconfigure(gpu, size.into(), policy)
                    } else {
                        graphics.resize(gpu, size.into(), policy)
                    }?;
                    Ok(ready.then(|| configured_pixels(size, &graphics.config)))
                });
                let Some(pixels) = self.surface_schedule.finish_configuration(
                    result,
                    &mut self.gpu,
                    Instant::now(),
                )?
                else {
                    return Ok(false);
                };
                self.inner_size = size;
                if self.coordinates.pixels != pixels {
                    self.coordinates.pixels = pixels;
                    self.extracted = None;
                }
                self.surface_dirty = false;
            }
        }
        Ok(!gpu.errors.is_lost())
    }

    #[cfg(feature = "backend-wgpu")]
    pub(in crate::session) fn surface_wake(&mut self, now: Instant) -> Option<Instant> {
        self.surface_schedule.wake(now, || {
            self.pacing.request(now, || self.window.redraw());
        })
    }

    pub(in crate::session) fn scale_factor_changed(
        &mut self,
        scale_factor: f64,
        mut surface_size_writer: SurfaceSizeWriter,
        limit: Option<u32>,
    ) {
        self.invalidate_display_refresh();
        let size = if let Some(popup) = &mut self.popup {
            self.coordinates
                .change_dpi(scale_factor, self.inner_size, None);
            popup.size_after_scale_change(scale_factor)
        } else {
            let limit = limit.filter(|_| {
                !self.window.is_maximized()
                    && self.window.fullscreen().is_none()
                    && self.window.is_minimized() != Some(true)
            });
            if let Ok(proposed) = surface_size_writer.surface_size() {
                self.coordinates
                    .change_dpi(scale_factor, self.inner_size, None);
                limit.and_then(|limit| super::window_seam::oversized_proposal(proposed, limit))
            } else {
                self.coordinates
                    .change_dpi(scale_factor, self.inner_size, limit)
            }
        };
        if let Some(size) = size {
            // Winit applies the request after the callback. Configure on SurfaceResized.
            let _ = surface_size_writer.request_surface_size(size);
        }
        self.invalidate_ime_area();
        self.extracted = None;
        self.request_redraw();
    }

    #[cfg(feature = "backend-wgpu")]
    pub(in crate::session) fn install_gpu(&mut self, graphics: WindowGpu, size: PhysicalSize<u32>) {
        self.inner_size = size;
        self.coordinates.pixels = configured_pixels(size, &graphics.config);
        self.gpu = Some(graphics);
        self.surface_dirty = false;
        self.extracted = None;
    }
}

#[cfg(all(test, feature = "backend-wgpu"))]
#[path = "test_support/native_gpu_window.rs"]
mod native_gpu_window;

#[cfg(all(test, feature = "backend-wgpu"))]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn suboptimal_frames_keep_presenting_without_postponing_reconfiguration() {
        use BackoffAction::*;
        use SurfaceAcquireOutcome as Outcome;

        let now = Instant::now();
        let mut schedule = SurfaceSchedule::default();
        assert_eq!(
            schedule.advance(Outcome::Suboptimal, now),
            PresentAndReconfigureImmediate
        );
        assert_eq!(schedule.reconfigure_at.take(), Some(now));

        let delay = SurfaceBackoff::MIN_RETRY;
        assert_eq!(
            schedule.advance(Outcome::Suboptimal, now),
            PresentThenRetryReconfigureAfter(delay)
        );
        assert_eq!(
            schedule.advance(Outcome::Suboptimal, now + Duration::from_millis(1)),
            PresentThenRetryReconfigureAfter(delay * 2)
        );
        assert_eq!(schedule.reconfigure_at, Some(now + delay));
        assert_eq!(schedule.retry_at, None);
        assert_eq!(schedule.advance(Outcome::Ok, now + delay), Present);
        assert_eq!(schedule.reconfigure_at, None);
    }

    #[test]
    fn timeout_parks_until_its_deadline_and_occlusion_clears_timed_work() {
        use BackoffAction::*;
        use SurfaceAcquireOutcome as Outcome;

        let now = Instant::now();
        let delay = SurfaceBackoff::MIN_RETRY;
        let mut schedule = SurfaceSchedule::default();
        assert_eq!(schedule.advance(Outcome::Timeout, now), RetryAfter(delay));
        assert_eq!(schedule.retry_at, Some(now + delay));
        assert_eq!(schedule.reconfigure_at, None);
        assert_eq!(
            schedule.advance(Outcome::Outdated, now + delay),
            ReconfigureImmediate
        );
        assert_eq!(schedule.reconfigure_at, Some(now + delay));
        assert_eq!(
            schedule.advance(Outcome::Occluded, now + delay),
            SuspendUntilVisible
        );
        assert_eq!((schedule.retry_at, schedule.reconfigure_at), (None, None));
        assert_eq!(schedule.advance(Outcome::Ok, now + delay * 2), Present);
    }

    #[test]
    fn a_static_window_wakes_and_reconfigures_after_a_gpu_wait_timeout() {
        let now = Instant::now();
        let mut schedule = SurfaceSchedule::default();
        let mut graphics = Some(());
        schedule.advance(SurfaceAcquireOutcome::Outdated, now);
        let timeout = || {
            GpuError::new(format!(
                "{SCOPED_CONFIGURATION_ERROR}Validation Error\n\nCaused by:\n    {CONFIGURATION_WAIT_TIMEOUT}\n"
            ))
        };
        assert_eq!(
            schedule
                .finish_configuration::<()>(Err(timeout()), &mut graphics, now)
                .unwrap(),
            None
        );
        assert_eq!(graphics, Some(()));
        let mut redraws = 0;
        let first_retry = now + SurfaceBackoff::MIN_RETRY;
        assert_eq!(schedule.wake(now, || redraws += 1), Some(first_retry));
        assert_eq!(redraws, 0);
        assert_eq!(schedule.wake(first_retry, || redraws += 1), None);
        assert_eq!(redraws, 1);
        assert_eq!(
            schedule
                .finish_configuration(Ok(Some(())), &mut graphics, first_retry)
                .unwrap(),
            Some(())
        );
        assert_eq!(
            schedule.advance(SurfaceAcquireOutcome::Ok, first_retry),
            BackoffAction::Present
        );
        assert_eq!(schedule.wake(first_retry, || redraws += 1), None);
        assert_eq!(redraws, 1);

        let rejected = GpuError::new(format!("{SCOPED_CONFIGURATION_ERROR}Unsupported format"));
        let error = schedule
            .finish_configuration::<()>(Err(rejected), &mut graphics, now)
            .unwrap_err();
        assert!(configuration_error_was_reported(&error));
        assert!(schedule.configuration_rejected);
        assert_eq!(schedule.wake(now, || redraws += 1), None);
        assert_eq!(redraws, 1);
    }

    #[test]
    fn a_static_window_recreates_its_surface_after_invalid_configuration() {
        let mut now = Instant::now();
        let mut schedule = SurfaceSchedule::default();
        let mut graphics = Some("stale surface");
        let mut redraws = 0;
        schedule.advance(SurfaceAcquireOutcome::Outdated, now);
        for delay in [4, 8, 16, 32, 64, 128, 250, 250].map(Duration::from_millis) {
            let error = GpuError::new(format!(
                "{SCOPED_CONFIGURATION_ERROR}Validation Error\n\nCaused by:\n    Invalid surface\n"
            ));
            let result: Option<&str> = schedule
                .finish_configuration(Err(error), &mut graphics, now)
                .unwrap();
            assert_eq!(result, None);
            assert_eq!(graphics, None);
            assert!(!schedule.configuration_rejected);
            assert_eq!(schedule.reconfigure_at, None);
            let next = now + delay;
            let previous_redraws = redraws;
            assert_eq!(schedule.wake(now, || redraws += 1), Some(next));
            assert_eq!(redraws, previous_redraws);
            assert_eq!(schedule.wake(next, || redraws += 1), None);
            assert_eq!(redraws, previous_redraws + 1);
            now = next;
        }
        graphics = schedule
            .finish_configuration(Ok(Some("recreated surface")), &mut graphics, now)
            .unwrap();
        assert_eq!(graphics, Some("recreated surface"));
        assert_eq!(
            schedule.advance(SurfaceAcquireOutcome::Ok, now),
            BackoffAction::Present
        );
        assert_eq!(schedule.wake(now, || redraws += 1), None);
        assert_eq!(redraws, 8);
    }

    #[test]
    fn wide_sdr_survives_the_native_options_snapshot() {
        let config = HostConfig {
            display_color: crate::surface::DisplayColor::WideSdr,
            ..Default::default()
        };
        let options = WindowOptions::from(&config).gpu();
        let normal = SwapchainPolicy::new(options);
        let popup = SwapchainPolicy::transient(options);
        assert_eq!((normal.max_frame_latency, popup.max_frame_latency), (2, 1));
        for policy in [normal, popup] {
            assert_eq!(policy.options.color, crate::surface::DisplayColor::WideSdr);
        }
    }
}

#[cfg(all(test, feature = "backend-wgpu"))]
#[test]
fn peer_pinned_glyphs_schedule_bounded_retries() {
    use fret_wgpu::GlyphAtlasPressure;

    let mut schedule = SurfaceSchedule::default();
    let mut now = Instant::now();
    for millis in [16, 32, 64, 128, 256, 256] {
        assert!(!schedule.defer_glyphs(GlyphAtlasPressure::PinnedByPeer, now));
        let due = now + Duration::from_millis(millis);
        assert_eq!(schedule.wake(now, || panic!("early redraw")), Some(due));
        let mut requested = false;
        assert_eq!(schedule.wake(due, || requested = true), None);
        assert!(requested);
        now = due;
    }
    assert!(schedule.defer_glyphs(GlyphAtlasPressure::WorkQuota, now));
    assert!(!schedule.defer_glyphs(GlyphAtlasPressure::PinnedByPeer, now));
    assert_eq!(
        schedule.wake(now, || panic!("early redraw")),
        Some(now + Duration::from_millis(16))
    );
    assert!(!schedule.defer_glyphs(GlyphAtlasPressure::BudgetExhausted, now));
    assert!(schedule.glyph_due.is_none());
    assert!(!schedule.defer_glyphs(GlyphAtlasPressure::None, now));
    assert_eq!(schedule.wake(now, || panic!("unexpected redraw")), None);
}
