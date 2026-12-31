use std::time::Duration;

use fret_base::{BaseRuntime, WriteOutcome};
use fret_core::{FrameStage, UiAction, UiTree, text::TextLayoutCache};
use fret_data::{
    DataStore, HostBindableMount, PathId, PathOrigin, StackPath, UiValue,
    frame::{
        FrameEnvironment, PublishedAction, PublishedBatch, SettlementOutcome, SurfaceFrameInput,
    },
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
        self.event_proxy = Some((proxy.clone(), id));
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

    /// Publishes every active `@virtual` viewport owned by this surface's mounted live blueprint
    /// or bundle directly into the accessibility bridge, including estimated/measured stub bounds.
    /// Clears previously auto-published containers that exited `@virtual`.
    pub fn publish_mounted_virtual_viewports(&self, bridge: &mut crate::a11y::Accessibility) {
        bridge.begin_auto_virtual_viewport_pass();
        self.publish_mounted_virtual_viewports_inner(bridge);
        bridge.finish_auto_virtual_viewport_pass();
    }

    /// Publishes every active `@virtual` viewport owned by this surface's mounted live blueprint
    /// or bundle inside an active host accessibility pass started by
    /// `Accessibility::begin_virtual_viewport_publish`, respecting host-claimed containers.
    pub fn publish_mounted_virtual_viewports_in_pass(
        &self,
        bridge: &mut crate::a11y::Accessibility,
    ) {
        self.publish_mounted_virtual_viewports_inner(bridge);
    }

    pub(super) fn publish_mounted_virtual_viewports_inner(
        &self,
        bridge: &mut crate::a11y::Accessibility,
    ) {
        if let Some(mount) = &self.live_mount {
            mount.visit_virtual_viewports(&self.tree, |summary| {
                publish_virtual_viewport_summary(&self.tree, &summary, bridge);
            });
        }
    }

    /// Publishes active virtual viewports from a retained mount.
    pub fn publish_bundle_virtual_viewports(
        &self,
        mount: &MountedBundle,
        bridge: &mut crate::a11y::Accessibility,
    ) {
        mount.visit_virtual_viewports(&self.tree, |summary| {
            publish_virtual_viewport_summary(&self.tree, &summary, bridge);
        });
    }

    /// Borrows the builder-owned mount and its surface for atomic route publication.
    pub fn mount_parts_mut(
        &mut self,
    ) -> Option<(
        &mut UiTree,
        &mut DataStore,
        &mut BaseRuntime,
        &mut MountedBundle,
    )> {
        let mount = self.live_mount.as_mut()?.mount_mut();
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
        let result = flush_surface_mounts(app, surface, &mut runtime, live_mount);
        let committed = runtime.has_flushed();
        if committed {
            runtime.refresh_input_state();
        }
        let batch = runtime.take_publication();
        #[cfg(feature = "devtools")]
        let retired = runtime.take_retired_bundles();
        drop(runtime);
        self.synced_store =
            (committed && result.is_ok()).then(|| (self.store.id(), self.store.value_revision()));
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
    } else if let UiAction::SetPath {
        source,
        tx,
        surface,
        ..
    } = *action
        && surface.tree == tree.id()
        && let Some(editor) = tree.occupant_id(source)
    {
        let result = match &outcome {
            Ok((_, revision)) => SettlementOutcome::Applied {
                revision: *revision,
            },
            Err(_) => SettlementOutcome::Rejected,
        };
        if store.acknowledge_text_edit(tree, action, outcome) {
            controls.settle_native_form_submission(tree, editor, tx, result);
        }
    }
}

impl HostedSurface {
    fn owns_write_root(&self, path: PathId) -> bool {
        match &self.live_mount {
            Some(mount) => mount.owns_write_root(&self.tree, &self.store, path),
            None => self.store.origin(path) == Some(PathOrigin::Host),
        }
    }
}

impl SettleBackend for HostedSurface {
    fn mounted_entry_name(&self) -> Option<&str> {
        self.live_mount.as_ref()?.mounted_entry_name()
    }

    fn resolve_published_write(&self, published: &PublishedAction) -> Option<UiAction> {
        match &self.live_mount {
            Some(mount) => published.resolve_mount_write(mount, &self.tree, &self.store),
            None => published.resolve_write(&self.tree, &self.store),
        }
    }

    fn resolve_write_lens(&self, path: PathId) -> Option<(PathId, StackPath)> {
        self.store
            .resolve_write_lens(path)
            .filter(|(root, _)| self.owns_write_root(*root))
    }

    fn resolve_cancel_lens(&self, path: PathId) -> Option<(PathId, StackPath)> {
        self.store
            .resolve_cancel_lens(&self.tree, path)
            .filter(|(root, _)| self.owns_write_root(*root))
    }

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
    mut live_mount: Option<&mut LiveMount>,
) -> Result<(), fret_data::BlueprintError> {
    match live_mount.as_deref_mut() {
        Some(mount) => app.flush_live_mounts(surface, runtime, mount)?,
        None => app.flush_surface_mounts(surface, runtime)?,
    }
    if !runtime.has_flushed() && !runtime.has_checked_feedback() {
        let group = app.frame_mounts(surface);
        if let Some(mount) = live_mount.as_deref_mut() {
            mount.flush_with_mount_deltas(runtime, group, |_, _, _, _| {})?;
        } else {
            runtime.flush(group)?;
        }
    }
    if let Some(source) = live_mount
        .map(LiveMount::mount_mut)
        .filter(|mount| mount.module().is_some())
    {
        app.after_source_flush(surface, runtime, source)?;
    }
    Ok(())
}

fn format_virtual_key(key: &fret_data::ValueKey) -> Box<str> {
    match key {
        fret_data::ValueKey::Str(text) => format!("s:{text}").into(),
        fret_data::ValueKey::U64(id) => format!("u:{id}").into(),
        fret_data::ValueKey::I64(id) => format!("i:{id}").into(),
        other => format!("o:{other:?}").into(),
    }
}

fn mix_u64(mut state: u64, value: u64) -> u64 {
    state ^= value.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    state.rotate_left(27).wrapping_mul(0x94d0_49bb_1331_11eb)
}

fn hash_str(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in text.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn node_is_within(tree: &UiTree, mut node: fret_core::NodeId, ancestor: fret_core::NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = tree.parent(node) else {
            return false;
        };
        node = parent;
    }
}

fn publish_virtual_viewport_summary(
    tree: &UiTree,
    summary: &fret_data::runtime::VirtualViewportSummary<'_>,
    bridge: &mut crate::a11y::Accessibility,
) {
    // Skip 1D row-only auto-publish for 2D cell grids so all realized columns remain exposed.
    if summary.is_two_dimensional() {
        return;
    }
    let container = summary.container();
    // Respect host-managed custom virtual viewports without overwrite churn.
    if bridge.is_host_managed_virtual_viewport(container) {
        return;
    }
    let provider_identity = mix_u64(hash_str(summary.adapter()), summary.provider_generation());
    let focused_node = tree.focused();
    let mut focused_row: Option<(usize, fret_core::NodeId)> = None;
    let mut rows_hash = 0x517c_c1b7_2722_0a95_u64;
    summary.visit_mounted_rows(|index, _, row_node| {
        let occ = tree.occupant_id(row_node).map_or(0, |id| id.epoch.get());
        rows_hash = mix_u64(rows_hash, index as u64);
        rows_hash = mix_u64(rows_hash, occ);
        rows_hash = mix_u64(rows_hash, tree.semantics_id(row_node));
        if focused_row.is_none()
            && let Some(focus) = focused_node
            && node_is_within(tree, focus, row_node)
        {
            focused_row = Some((index, row_node));
        }
    });
    let mut children_hash = 0x2545_f491_4f6c_dd1d_u64;
    for &child in tree.children(container) {
        let occ = tree.occupant_id(child).map_or(0, |id| id.epoch.get());
        children_hash = mix_u64(children_hash, occ);
        children_hash = mix_u64(children_hash, tree.semantics_id(child));
    }
    let visible = summary.visible();
    let owner_occ = tree.occupant_id(container).map_or(0, |id| id.epoch.get());
    let focus_hash = focused_row.map_or(0, |(idx, node)| {
        mix_u64(idx as u64 + 1, tree.semantics_id(node))
    });
    let stamp = [
        provider_identity,
        summary.snapshot_revision(),
        summary.geometry_version(),
        mix_u64(owner_occ, tree.semantics_id(container)),
        mix_u64(rows_hash, children_hash),
        mix_u64(
            mix_u64(summary.total_count() as u64, visible.start as u64),
            mix_u64(visible.end as u64, focus_hash),
        ),
    ];
    if bridge.touch_auto_virtual_viewport_stamp(container, stamp) {
        return;
    }

    // Build virtual row membership in O(rows) and fixed children in O(children).
    let mut virtual_rows = std::collections::HashSet::with_capacity(summary.mounted_row_count());
    let mut focused_item: Option<(usize, crate::a11y::VirtualItem)> = None;
    let mut extra_pinned: Vec<(usize, crate::a11y::VirtualItem)> = Vec::new();
    summary.visit_mounted_rows(|index, key, row_node| {
        virtual_rows.insert(row_node);
        let is_focused =
            focused_row.is_some_and(|(f_idx, f_node)| f_idx == index && f_node == row_node);
        if is_focused {
            let mut item = crate::a11y::VirtualItem::new(format_virtual_key(key), Some(row_node));
            if let Some([x0, y0, x1, y1]) = summary.item_bounds_f64(index) {
                item = item.with_estimated_bounds_f64(x0, y0, x1, y1);
            }
            focused_item = Some((index, item));
        } else if !visible.contains(&index) && summary.is_pinned_or_sticky(index) {
            let mut item = crate::a11y::VirtualItem::new(format_virtual_key(key), Some(row_node));
            if let Some([x0, y0, x1, y1]) = summary.item_bounds_f64(index) {
                item = item.with_estimated_bounds_f64(x0, y0, x1, y1);
            }
            extra_pinned.push((index, item));
        }
    });
    let mut fixed = Vec::new();
    for &child in tree.children(container) {
        if !virtual_rows.contains(&child) {
            fixed.push(child);
        }
    }
    bridge.set_auto_virtual_viewport(
        tree,
        provider_identity,
        stamp,
        crate::a11y::VirtualViewport {
            container,
            total_count: summary.total_count(),
            visible,
            fixed_nodes: &fixed,
            a11y_focused_item: focused_item,
        },
        &extra_pinned,
        |index| {
            let key = summary.row_key(index)?;
            let mut item =
                crate::a11y::VirtualItem::new(format_virtual_key(&key), summary.row_node(index));
            if let Some([x0, y0, x1, y1]) = summary.item_bounds_f64(index) {
                item = item.with_estimated_bounds_f64(x0, y0, x1, y1);
            }
            Some(item)
        },
    );
}
