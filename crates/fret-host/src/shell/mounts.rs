use std::time::Duration;

use fret_core::{FrameStage, text::TextLayoutCache};
use fret_data::{
    frame::{FrameEnvironment, PublishedBatch, SurfaceFrameInput},
    runtime::{BundleError, MountedBundle},
};

use super::{HostApp, HostError, HostedSurface};
use crate::SurfaceId;

#[cfg(test)]
#[path = "test_support/mixed_mounts.rs"]
mod tests;

impl HostedSurface {
    pub(super) fn flush_mounts_with_app(
        &mut self,
        surface: SurfaceId,
        input: Option<SurfaceFrameInput>,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
    ) -> Result<(), HostError> {
        self.flush_mounts_with_app_for_stage(surface, input, text, app, FrameStage::Publication)
    }

    pub(super) fn flush_mounts_with_app_for_stage(
        &mut self,
        surface: SurfaceId,
        input: Option<SurfaceFrameInput>,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
        stage: FrameStage,
    ) -> Result<(), HostError> {
        if input.is_none() && self.store.has_pending_publication(&self.tree) {
            return Ok(());
        }
        let epoch = self.join_frame_epoch(input.and_then(SurfaceFrameInput::frame_epoch));
        let (_, error) =
            self.flush_app_mounts_for_stage(surface, input, epoch, text, app, false, stage)?;
        error.map_or(Ok(()), Err)
    }

    pub(super) fn publish_mounts_with_app(
        &mut self,
        surface: SurfaceId,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
        (input, epoch): (Option<SurfaceFrameInput>, u64),
    ) -> Result<(Option<PublishedBatch>, Option<HostError>), HostError> {
        self.flush_app_mounts(surface, input, epoch, text, app, true)
    }

    pub(super) fn flush_app_mounts(
        &mut self,
        surface: SurfaceId,
        input: Option<SurfaceFrameInput>,
        epoch: u64,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
        publish_actions: bool,
    ) -> Result<(Option<PublishedBatch>, Option<HostError>), HostError> {
        self.flush_app_mounts_for_stage(
            surface,
            input,
            epoch,
            text,
            app,
            publish_actions,
            FrameStage::Publication,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_app_mounts_for_stage(
        &mut self,
        surface: SurfaceId,
        input: Option<SurfaceFrameInput>,
        epoch: u64,
        text: &mut TextLayoutCache,
        app: &mut impl HostApp,
        publish_actions: bool,
        stage: FrameStage,
    ) -> Result<(Option<PublishedBatch>, Option<HostError>), HostError> {
        let pending_environment = self.pending_environment.take();
        let root = self.root;
        let mut runtime = self.control_frame(text);
        runtime.set_frame_epoch(epoch);
        if let Some(environment) = &pending_environment {
            runtime.set_frame_environment(FrameEnvironment {
                root,
                surface: environment.surface,
                system_locale: environment.locale.as_deref(),
            });
        }
        if let Some(input) = input {
            let input = input.with_frame_epoch(epoch);
            runtime.set_frame_metrics(input);
            if input.clock().is_some() {
                runtime.advance(Duration::ZERO);
            }
        }
        match stage {
            FrameStage::InputArbitration => runtime.use_host_input_preparation(),
            _ => runtime.use_host_publication(publish_actions),
        }
        let result = flush_surface_mounts(app, surface, &mut runtime);
        let committed = runtime.has_flushed();
        if committed {
            runtime.refresh_input_state();
        }
        let batch = runtime.take_publication();
        #[cfg(feature = "devtools")]
        let retired = runtime.take_retired_bundles();
        drop(runtime);
        if !committed {
            self.pending_environment = pending_environment;
        }
        #[cfg(feature = "devtools")]
        for instance in retired {
            self.inspector.forget_unmounted_bundle(instance);
        }
        if committed {
            // A host hook can fail after its mount flush has already committed.
            Ok((batch, result.err().map(HostError::from)))
        } else {
            result?;
            Ok((batch, None))
        }
    }

    /// Unmounts a direct bundle and releases its controller and inspector state.
    pub fn unmount_bundle(&mut self, mount: MountedBundle) -> Result<(), BundleError> {
        #[cfg(feature = "devtools")]
        let instance = mount.root_instance();
        self.controls
            .unmount_bundle(&mut self.tree, &mut self.store, mount)?;
        #[cfg(feature = "devtools")]
        self.inspector.forget_unmounted_bundle(instance);
        Ok(())
    }
}

pub(super) fn flush_surface_mounts(
    app: &mut impl HostApp,
    surface: SurfaceId,
    runtime: &mut super::UiSurfaceRuntime<'_>,
) -> Result<(), fret_data::BlueprintError> {
    app.flush_surface_mounts(surface, runtime)?;
    if !runtime.has_flushed() && !runtime.has_checked_feedback() {
        let (mounts, bundles) = app.frame_mount_group(surface);
        runtime.flush_with_bundles(mounts, bundles, |_, _, _, _| {})?;
    }
    Ok(())
}
