use std::time::Duration;

use fret_base::{BaseRuntime, WriteOutcome};
use fret_core::{FrameStage, NodeId, UiAction, UiTree, text::TextLayoutCache};
use fret_data::{
    DataStore, HostBindableMount, UiValue,
    frame::{FrameEnvironment, PublishedBatch, SurfaceFrameInput},
    patch::MountedBlueprint,
    runtime::{BundleError, MountedBundle},
    settle::{
        MountSettleContext, PathStep, SettleBackend, TargetSlot, WriteReceipt, WriteRejection,
        read_extern_subpath, read_mount_subpath, write_extern_subpath,
    },
};

use super::{HostApp, HostError, HostedSurface};
use crate::{LiveMount, SurfaceId};

#[cfg(test)]
#[path = "test_support/mixed_mounts.rs"]
mod tests;

impl HostedSurface {
    pub(super) fn connect_event_proxy(&mut self, proxy: &crate::HostEventProxy, id: SurfaceId) {
        proxy.wake_on_publication(&mut self.store, id);
        if let Some(mount) = &mut self.live_mount {
            mount.set_event_proxy(proxy.clone(), id);
        }
    }

    /// Borrows the tree, data store, and built-in controls together.
    pub fn parts_mut(&mut self) -> (&mut UiTree, &mut DataStore, &mut BaseRuntime) {
        (&mut self.tree, &mut self.store, &mut self.controls)
    }

    /// Creates a surface from the same parts used to create its retained mount.
    pub fn from_live_mount(
        tree: UiTree,
        store: DataStore,
        controls: BaseRuntime,
        mount: LiveMount,
    ) -> Self {
        let mut surface = Self::new(tree, store, controls, mount.root());
        surface.live_mount = Some(mount);
        surface
    }

    /// Returns the mount installed by the application builder, if present.
    pub fn live_mount(&self) -> Option<&LiveMount> {
        self.live_mount.as_ref()
    }

    /// Borrows the builder-owned source mount and its surface for atomic route publication.
    pub fn source_parts_mut(
        &mut self,
    ) -> Option<(
        &mut UiTree,
        &mut DataStore,
        &mut BaseRuntime,
        &mut MountedBlueprint,
    )> {
        let mount = self.live_mount.as_mut()?.mounts_mut().0?;
        Some((&mut self.tree, &mut self.store, &mut self.controls, mount))
    }

    /// Borrows a backend for an application-owned source or bundle mount.
    pub fn settle_for<'a>(
        &'a mut self,
        mount: &'a (impl HostBindableMount + ?Sized),
    ) -> impl SettleBackend + 'a {
        let (tree, store, controls) = self.parts_mut();
        settle_context(mount, tree, store, controls)
    }

    pub(crate) fn flush_mounts_with_app(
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
        let (mut runtime, live_mount) = self.control_frame_with_mount(text);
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
        let result = flush_surface_mounts(app, surface, &mut runtime, root, live_mount);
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

fn settle_context<'a>(
    mount: &'a (impl HostBindableMount + ?Sized),
    tree: &'a mut UiTree,
    store: &'a mut DataStore,
    controls: &'a mut BaseRuntime,
) -> impl SettleBackend + 'a {
    MountSettleContext::new(
        mount,
        tree,
        store,
        move |tree: &mut UiTree, store: &mut DataStore, action: &UiAction, outcome| {
            acknowledge(controls, tree, store, action, outcome);
        },
    )
}

fn acknowledge(
    controls: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    action: &UiAction,
    outcome: WriteReceipt,
) {
    if let Some(key) = controls.edit_key_for_action(action) {
        let outcome = match outcome {
            Ok((canonical, revision)) => WriteOutcome::Accepted {
                canonical,
                revision,
            },
            Err(WriteRejection { code, message }) => {
                WriteOutcome::Rejected(fret_base::WriteRejection { code, message })
            }
        };
        controls.acknowledge_write(tree, store, key, outcome);
    }
}

impl SettleBackend for HostedSurface {
    fn expected_host_schema_hash(&self) -> Option<[u8; 16]> {
        self.live_mount.as_ref()?.host_schema_hash()
    }

    fn write_subpath(
        &mut self,
        slot: TargetSlot,
        steps: &[PathStep],
        value: UiValue,
    ) -> Result<u64, WriteRejection> {
        if let Some(mount) = &self.live_mount {
            return settle_context(mount, &mut self.tree, &mut self.store, &mut self.controls)
                .write_subpath(slot, steps, value);
        }
        match slot {
            TargetSlot::Extern(path) => write_extern_subpath(&mut self.store, path, steps, value),
            TargetSlot::EntryPort { .. } => Err(WriteRejection {
                code: "stale_target".into(),
                message: "Write target is stale".into(),
            }),
        }
    }

    fn read_subpath(&self, slot: TargetSlot, steps: &[PathStep]) -> Option<UiValue> {
        if let Some(mount) = &self.live_mount {
            return read_mount_subpath(mount, &self.tree, &self.store, slot, steps);
        }
        match slot {
            TargetSlot::Extern(path) => read_extern_subpath(&self.store, path, steps),
            TargetSlot::EntryPort { .. } => None,
        }
    }

    fn acknowledge_port(&mut self, action: &UiAction, outcome: WriteReceipt) {
        acknowledge(
            &mut self.controls,
            &mut self.tree,
            &mut self.store,
            action,
            outcome,
        );
    }
}

pub(super) fn flush_surface_mounts(
    app: &mut impl HostApp,
    surface: SurfaceId,
    runtime: &mut super::UiSurfaceRuntime<'_>,
    root: NodeId,
    live_mount: Option<&mut LiveMount>,
) -> Result<(), fret_data::BlueprintError> {
    if let Some(mount) = live_mount {
        mount.poll_reload(runtime, root);
        let (blueprint, bundle) = mount.mounts_mut();
        let (mounts, bundles) = app.frame_mount_group(surface);
        runtime.flush_with_bundles(
            mounts.chain(blueprint),
            bundles.chain(bundle),
            |_, _, _, _| {},
        )?;
        if let (Some(source), _) = mount.mounts_mut() {
            app.after_source_flush(surface, runtime, source)?;
        }
        return Ok(());
    }
    app.flush_surface_mounts(surface, runtime)?;
    if !runtime.has_flushed() && !runtime.has_checked_feedback() {
        let (mounts, bundles) = app.frame_mount_group(surface);
        runtime.flush_with_bundles(mounts, bundles, |_, _, _, _| {})?;
    }
    Ok(())
}
