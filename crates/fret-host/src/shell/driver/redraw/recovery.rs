//! Surface acquisition, retry policy and device recovery.

use super::*;
use crate::surface::{BackoffAction, SurfaceAcquireOutcome};

#[cfg(feature = "backend-wgpu")]
pub(super) fn acquire_window_texture(
    window: &mut NativeWindow,
    gpu: &mut crate::session::SharedGpuContext,
) -> Result<Option<(wgpu::SurfaceTexture, GpuErrorScopes)>, HostError> {
    use wgpu::CurrentSurfaceTexture as Acquire;

    let Some(graphics) = &window.gpu else {
        return Ok(None);
    };
    #[cfg(test)]
    {
        window.gpu_acquires += 1;
    }
    #[cfg(test)]
    let injected = window.next_acquire_override.take();
    #[cfg(not(test))]
    let injected: Option<SurfaceAcquireOutcome> = None;
    let (scopes, (outcome, frame)) = if let Some(outcome) = injected {
        (None, (outcome, None))
    } else {
        // wgpu reports acquisition OOM through the error scope and device loss via its observer.
        let mut scopes = Some(GpuErrorScopes::new(&gpu.device));
        let acquired = graphics.surface.get_current_texture();
        let error = (!matches!(acquired, Acquire::Success(_) | Acquire::Suboptimal(_)))
            .then(|| scopes.take().and_then(GpuErrorScopes::resolve))
            .flatten();
        let result = match (acquired, error) {
            _ if gpu.errors.is_lost() => {
                let _ = scopes.take().and_then(GpuErrorScopes::resolve);
                (SurfaceAcquireOutcome::DeviceLost, None)
            }
            (_, Some(wgpu::Error::OutOfMemory { .. })) => {
                (SurfaceAcquireOutcome::OutOfMemory, None)
            }
            (_, Some(error)) => return Err(gpu_error(error)),
            (Acquire::Success(frame), None) => (SurfaceAcquireOutcome::Ok, Some(frame)),
            (Acquire::Suboptimal(frame), None) => (SurfaceAcquireOutcome::Suboptimal, Some(frame)),
            (Acquire::Timeout, None) => (SurfaceAcquireOutcome::Timeout, None),
            (Acquire::Occluded, None) => (SurfaceAcquireOutcome::Occluded, None),
            (Acquire::Outdated, None) => (SurfaceAcquireOutcome::Outdated, None),
            (Acquire::Lost, None) => (SurfaceAcquireOutcome::SurfaceLost, None),
            (Acquire::Validation, None) => {
                return Err(gpu_error("invalid surface configuration"));
            }
        };
        (scopes, result)
    };
    let now = Instant::now();
    let action = window.surface_schedule.advance(outcome, now);
    match action {
        BackoffAction::Present | BackoffAction::PresentThenRetryReconfigureAfter(_) => {}
        BackoffAction::PresentAndReconfigureImmediate | BackoffAction::ReconfigureImmediate => {
            window.request_redraw();
        }
        BackoffAction::RetryAfter(_) => {
            window.pacing.reset();
            if outcome == SurfaceAcquireOutcome::SurfaceLost {
                window.gpu = None;
            }
        }
        BackoffAction::RecreateSurface => {
            window.gpu = None;
            window.request_redraw();
        }
        BackoffAction::SuspendUntilVisible => {
            window.pacing.reset();
            if !window.revealed && window.window.is_visible() != Some(true) {
                window.reveal();
                window.request_redraw();
            } else {
                window.occluded = true;
            }
        }
        BackoffAction::RecreateDevice => {
            gpu.errors
                .request_recovery("surface acquisition requires GPU recovery");
            gpu.staging.mark_device_lost();
        }
    }
    Ok(frame.zip(scopes))
}

impl<A: HostApp> Driver<A> {
    #[cfg(feature = "backend-wgpu")]
    pub(in crate::session::driver) fn gpu_error(&mut self, error: &str) {
        for (&id, window) in &self.session.windows {
            if !window.retiring {
                self.app.on_error(id, error);
            }
        }
    }

    #[cfg(feature = "backend-wgpu")]
    pub(in crate::session) fn recover_gpu(&mut self, now: Instant) -> Result<(), HostError> {
        if self.session.rendering.gpu_suspended {
            return Ok(());
        }
        if self.gpu_recovery.deadline().is_none()
            && let Some(device) = self.session.rendering.recoverable_gpu().cloned()
        {
            for (&id, window) in &mut self.session.windows {
                window.clear_compositor_layers(id, &mut self.app);
            }
            let retirements: Vec<_> = self
                .session
                .windows
                .iter()
                .filter_map(|(&id, window)| window.retiring.then_some(id))
                .collect();
            for ticket in retirements {
                self.finish_retirement(ticket);
            }
            if self.session.exiting {
                return Ok(());
            }
            self.app.purge_gpu_resources();
            let reason = device.latest();
            let reason = reason.as_deref().unwrap_or("device lost");
            self.gpu_recovery.begin(device, now, reason)?;
        }
        if self.session.exiting {
            return Ok(());
        }
        let Some(device) = self.gpu_recovery.take_due(now) else {
            return Ok(());
        };
        match self.session.recover_gpu(&mut self.app, &device) {
            Ok(()) => self.gpu_recovery.recovered(Instant::now()),
            Err(error) => {
                let reason = error.to_string();
                let device = self
                    .session
                    .rendering
                    .recovery_observer
                    .take()
                    .filter(|candidate| candidate.is_lost())
                    .unwrap_or(device);
                if device.is_destroyed() {
                    self.session.rendering.recovery_observer = Some(device);
                } else {
                    self.gpu_recovery
                        .schedule(device, Instant::now(), &reason)?;
                }
            }
        }
        Ok(())
    }
}
