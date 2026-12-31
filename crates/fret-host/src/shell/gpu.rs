use std::sync::Arc;

use crate::surface::DeviceWakeSubscription;
#[cfg(feature = "vello")]
use fret_render::TextureId;

#[cfg(feature = "vello")]
pub use crate::surface::VectorFrame;
pub use crate::surface::{DeviceErrorState, SharedGpuConfig, SharedGpuContext};
pub(super) use crate::surface::{GpuOwnership, GpuRecovery};

use super::window::WindowGpu;
use super::{HostApp, HostBackend, HostError, HostEvent, HostEventProxy, HostSession};

fn observe_gpu(
    proxy: Option<&HostEventProxy>,
    gpu: &SharedGpuContext,
) -> Option<DeviceWakeSubscription> {
    let proxy = proxy?.clone();
    Some(gpu.errors.attach(Arc::new(move |device, error, lost| {
        let _ = proxy.send_event(HostEvent::GpuError {
            device,
            error,
            lost,
        });
    })))
}

impl HostSession {
    pub(super) fn prefers_hardware_gpu(&self) -> bool {
        cfg!(feature = "backend-cpu")
            && self.config.backend == HostBackend::Auto
            && matches!(&self.rendering.gpu_ownership, GpuOwnership::Owned(_))
    }

    /// Evicts a host-owned vector layer and its texture registration. Remove UI references
    /// to this ID before preparing that surface again.
    #[cfg(feature = "vello")]
    #[must_use]
    pub fn remove_vello_layer(&mut self, texture: TextureId) -> bool {
        if !self
            .rendering
            .vectors
            .as_mut()
            .is_some_and(|layers| layers.remove(fret_wgpu::VelloLayerId(texture.0)))
        {
            return false;
        }
        if let Some(gpu) = &mut self.rendering.gpu {
            let _ = gpu.renderer.unregister_external_texture(texture);
        }
        true
    }

    pub(super) fn ensure_gpu(
        &mut self,
        surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<(), HostError> {
        let prefer_hardware = self.prefers_hardware_gpu();
        if self.rendering.ensure_gpu(surface, prefer_hardware)?
            && let Some(gpu) = &self.rendering.gpu
        {
            self.gpu_wake = observe_gpu(self.proxy.as_ref(), gpu);
        }
        Ok(())
    }

    pub(super) fn lost_gpu(&self) -> Option<&Arc<DeviceErrorState>> {
        self.rendering.lost_gpu()
    }

    fn install_gpu(&mut self, gpu: SharedGpuContext) {
        self.gpu_wake = None;
        self.gpu_wake = observe_gpu(self.proxy.as_ref(), &gpu);
        self.rendering.install_gpu(gpu);
    }

    pub(super) fn recover_gpu(
        &mut self,
        app: &mut impl HostApp,
        lost: &DeviceErrorState,
    ) -> Result<(), HostError> {
        if lost.is_destroyed() {
            return Ok(());
        }
        self.rebuild_gpu(app, Some(lost))
    }

    pub(super) fn suspend_graphics(&mut self, app: &mut impl HostApp) {
        if self.config.backend == HostBackend::Cpu || self.rendering.gpu_suspended {
            return;
        }
        #[cfg(feature = "backend-cpu")]
        if self.rendering.cpu.is_some() {
            return;
        }
        self.drop_gpu_attachments();
        self.gpu_wake = None;
        self.rendering.suspend_gpu();
        app.purge_gpu_resources();
    }

    pub(super) fn resume_graphics(&mut self, app: &mut impl HostApp) -> Result<(), HostError> {
        if !self.rendering.gpu_suspended {
            return Ok(());
        }
        let lost = self.lost_gpu().cloned();
        if lost.as_ref().is_some_and(|device| device.is_destroyed()) {
            return Ok(());
        }
        self.rebuild_gpu(app, lost.as_deref())?;
        self.rendering.gpu_suspended = false;
        Ok(())
    }

    pub(super) fn release_gpu(&mut self, preserve_external_device: bool) {
        self.drop_gpu_attachments();
        self.gpu_wake = None;
        self.rendering.release_gpu(preserve_external_device);
    }

    fn drop_gpu_attachments(&mut self) {
        for window in self.windows.values_mut() {
            window.gpu = None;
            window.frame = None;
            window.surface_schedule = Default::default();
            window.pacing.reset();
        }
    }

    fn rebuild_gpu(
        &mut self,
        app: &mut impl HostApp,
        lost: Option<&DeviceErrorState>,
    ) -> Result<(), HostError> {
        self.rendering.recovery_observer = None;
        self.release_gpu(lost.is_none());

        let (instance, shared) = match &mut self.rendering.gpu_ownership {
            GpuOwnership::Owned(_) => (
                wgpu::Instance::new(
                    wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
                ),
                None,
            ),
            GpuOwnership::External {
                requirements,
                startup,
            } => {
                if let Some(lost) = lost {
                    let config = app
                        .recover_shared_gpu(lost)
                        .ok_or_else(|| gpu_error("engine replacement GPU is unavailable"))?;
                    *startup = Some(Box::new(config));
                }
                let config = startup
                    .as_ref()
                    .ok_or_else(|| gpu_error("engine resume GPU is unavailable"))?;
                self.rendering.recovery_observer = Some(Arc::clone(&config.errors));
                config.requirements().validate(&config.device)?;
                requirements.validate(&config.device)?;
                if config.errors.is_lost() {
                    return Err(gpu_error("engine replacement device is already lost"));
                }
                (config.instance.clone(), Some(config.as_ref()))
            }
        };
        let surfaces = self
            .windows
            .iter()
            .filter(|(_, window)| !window.retiring)
            .map(|(&id, window)| {
                crate::surface::create_surface(&instance, Arc::clone(&window.window))
                    .map(|surface| {
                        (
                            id,
                            window.window.surface_size(),
                            surface,
                            window.swapchain_policy(),
                        )
                    })
                    .map_err(HostError::from)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut gpu = if let Some(config) = shared {
            SharedGpuContext::from_shared(config)?
                .ok_or_else(|| gpu_error("engine replacement device is already lost"))?
        } else if let GpuOwnership::Owned(requirements) = &self.rendering.gpu_ownership {
            SharedGpuContext::request(
                &instance,
                surfaces.first().map(|(_, _, surface, _)| surface),
                requirements,
                false,
            )?
        } else {
            return Err(gpu_error("replacement GPU ownership is unavailable"));
        };
        self.rendering.recovery_observer = Some(Arc::clone(&gpu.errors));
        let windows = surfaces
            .into_iter()
            .map(|(id, size, surface, policy)| {
                let graphics = WindowGpu::new_with_policy(surface, &gpu, size.into(), policy)?
                    .ok_or_else(|| gpu_error("replacement GPU lost while configuring windows"))?;
                Ok((id, size, graphics))
            })
            .collect::<Result<Vec<_>, HostError>>()?;
        if gpu.errors.is_lost() {
            return Err(gpu_error("replacement GPU lost before recovery completed"));
        }
        #[cfg(feature = "vello")]
        let vectors = fret_wgpu::VelloLayerRenderer::new(&gpu.device, &gpu.queue);
        app.on_gpu_recovered(&mut gpu);
        if gpu.errors.is_lost() {
            app.purge_gpu_resources();
            return Err(gpu_error(
                "replacement GPU lost during rebuild of application resources",
            ));
        }
        for (id, size, graphics) in windows {
            if let Some(window) = self.windows.get_mut(&id) {
                window.install_gpu(graphics, size);
                window.request_redraw();
            }
        }
        self.rendering.instance = Some(instance);
        #[cfg(feature = "vello")]
        {
            self.rendering.vectors = Some(vectors);
        }
        if let GpuOwnership::External { startup, .. } = &mut self.rendering.gpu_ownership {
            *startup = None;
        }
        self.install_gpu(gpu);
        for (ui, _) in self.surfaces.values_mut() {
            ui.pane.redraw();
        }
        self.rendering.recovery_observer = None;
        Ok(())
    }
}

pub(super) fn gpu_error(error: impl std::fmt::Display) -> HostError {
    HostError::Gpu(error.to_string())
}

#[cfg(test)]
#[path = "test_support/gpu_recovery.rs"]
mod tests;
