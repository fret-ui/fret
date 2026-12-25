//! Source and precompiled mounts for desktop applications.

use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{NodeId, UiTree};
use fret_data::{
    BlueprintError, DataStore, HostBindableMount, MountId, PathId, RawTokenHandle, TokenHandle,
    TokenValue, UiBlueprint, UiValue,
    patch::{CompiledModule, MountDelta, MountOptions, MountedBlueprint},
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
};

use crate::{HostEventProxy, SurfaceId, UiSurfaceRuntime};

#[cfg(feature = "hot-reload")]
use {
    crate::{
        HostCommand,
        hot_reload::{FsAssetError, FsAssetProvider, LiveBlueprint, ReloadError, ReloadOutcome},
        session::HostEvent,
    },
    fret_data::asset::{AssetUri, LoadOutcome, load_blueprint},
    fret_data::patch::{MountAdmission, ResidentMountCandidate},
    std::{
        path::Path,
        sync::{Arc, Mutex, PoisonError},
    },
};

#[derive(Debug)]
enum Mount {
    Blueprint(Box<MountedBlueprint>),
    Bundle(Box<MountedBundle>),
}

/// Keep frame publication and inspection in the same order, including the builder mount.
pub(crate) fn mount_group<'a>(
    (sources, bundles): (
        impl Iterator<Item = &'a mut MountedBlueprint>,
        impl Iterator<Item = &'a mut MountedBundle>,
    ),
    live: Option<&'a mut LiveMount>,
) -> (
    impl Iterator<Item = &'a mut MountedBlueprint>,
    impl Iterator<Item = &'a mut MountedBundle>,
) {
    let (source, bundle) = live.map(LiveMount::mounts_mut).unwrap_or_default();
    (sources.chain(source), bundles.chain(bundle))
}

#[cfg(feature = "hot-reload")]
type WakeTarget = Arc<Mutex<Option<std::task::Waker>>>;

#[cfg(feature = "hot-reload")]
struct RedrawOnSave(HostEventProxy, SurfaceId);

#[cfg(feature = "hot-reload")]
impl std::task::Wake for RedrawOnSave {
    fn wake(self: Arc<Self>) {
        let _ = self
            .0
            .send_event(HostEvent::Commands(vec![HostCommand::Redraw(self.1)]));
    }
}

#[cfg(feature = "hot-reload")]
#[derive(Debug)]
struct Watch {
    assets: FsAssetProvider,
    live: LiveBlueprint,
    wake: WakeTarget,
    expected_host_schema_hash: Option<[u8; 16]>,
}

#[cfg(feature = "hot-reload")]
struct PinnedReload<F> {
    expected: [u8; 16],
    receive: F,
}

#[cfg(feature = "hot-reload")]
impl<F: FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta)> MountAdmission
    for PinnedReload<F>
{
    fn prepare(
        &mut self,
        _: &UiTree,
        _: &mut DataStore,
        _: &MountedBlueprint,
        candidate: &ResidentMountCandidate<'_>,
    ) -> Result<(), BlueprintError> {
        if candidate.program().host_schema_hash_bytes() != Some(self.expected) {
            return Err(BlueprintError::new(
                Default::default(),
                "host schema hash mismatch on reload. Rebuild the host bindings before loading this ABI.",
            ));
        }
        Ok(())
    }

    fn commit(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &MountedBlueprint,
        delta: &MountDelta,
    ) {
        if delta != &MountDelta::default() {
            (self.receive)(tree, store, mount, delta);
        }
    }
}

/// A retained desktop mount loaded from source or an offline bundle.
#[derive(Debug)]
pub struct LiveMount {
    mount: Mount,
    #[cfg(feature = "hot-reload")]
    watch: Option<Box<Mutex<Watch>>>,
}

/// Creating a file-watched mount failed.
#[cfg(feature = "hot-reload")]
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LiveMountError {
    /// The filesystem provider could not be initialized.
    #[error(transparent)]
    Watch(#[from] FsAssetError),
    /// The source could not be loaded or mounted.
    #[error(transparent)]
    Blueprint(#[from] BlueprintError),
    /// The initial source or a dependency is still pending.
    #[error("initial live source is pending")]
    Pending,
}

impl LiveMount {
    /// Mounts source and attaches its controllers to the supplied surface parts.
    pub fn mount_blueprint(
        (tree, store, controls): (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        blueprint: UiBlueprint,
        entry: &str,
        options: MountOptions,
    ) -> Result<Self, BlueprintError> {
        let mounted = controls.mount(tree, store, blueprint, entry, options)?;
        Ok(Self {
            mount: Mount::Blueprint(Box::new(mounted)),
            #[cfg(feature = "hot-reload")]
            watch: None,
        })
    }

    /// Mounts a compiled module with change tracking for external controllers.
    /// Use [CompiledModule::from_verified_bundle] for an offline App image, or
    /// [CompiledModule::from_verified_bundle_with_options] for explicit host bindings.
    pub fn mount_compiled(
        (tree, store, controls): (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        module: &std::sync::Arc<CompiledModule>,
        entry: &str,
        mut options: MountOptions,
    ) -> Result<Self, BlueprintError> {
        options.track_changes = true;
        let mut mounted = module.mount(tree, store, entry, options)?;
        if let Err(error) = controls.attach(tree, store, &mounted) {
            mounted.unmount(tree, store);
            return Err(error);
        }
        Ok(Self {
            mount: Mount::Blueprint(Box::new(mounted)),
            #[cfg(feature = "hot-reload")]
            watch: None,
        })
    }

    /// Mounts a verified bundle and attaches its built-in controllers.
    /// For external controllers that consume this image's deltas use [Self::mount_compiled].
    pub fn mount_bundle(
        (tree, store, controls): (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        bundle: &FretBundle,
        entry: &str,
        mut options: BundleMountOptions<'_>,
    ) -> Result<Self, BundleError> {
        if options.tags.is_empty() {
            options.tags = CONTROL_TAGS;
        }
        let mounted = bundle.mount(entry, tree, store, options)?;
        if let Err(error) = controls.attach_bundle(tree, store, &mounted) {
            mounted.unmount(tree, store)?;
            return Err(error);
        }
        Ok(Self {
            mount: Mount::Bundle(Box::new(mounted)),
            #[cfg(feature = "hot-reload")]
            watch: None,
        })
    }

    /// Loads source from a directory and watches its full dependency set.
    #[cfg(feature = "hot-reload")]
    pub fn watch_source(
        parts: (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        directory: impl AsRef<Path>,
        uri: AssetUri,
        entry: &str,
        options: MountOptions,
    ) -> Result<Self, LiveMountError> {
        let wake = WakeTarget::default();
        let proxy = Arc::clone(&wake);
        let mut assets = FsAssetProvider::with_atomic_save_wakeup(directory, move || {
            let target = proxy.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(waker) = target {
                waker.wake();
            }
        })?;
        let LoadOutcome::Ready(blueprint) = load_blueprint(&mut assets, &uri)? else {
            return Err(LiveMountError::Pending);
        };
        let live = LiveBlueprint::new(uri, &blueprint);
        let mut mount = Self::mount_blueprint(parts, blueprint, entry, options)?;
        mount.watch = Some(Box::new(Mutex::new(Watch {
            assets,
            live,
            wake,
            expected_host_schema_hash: None,
        })));
        Ok(mount)
    }

    /// Pins the full host ABI of future watched saves. Has no effect on unwatched mounts.
    #[cfg(feature = "hot-reload")]
    #[must_use]
    pub fn with_expected_host_schema_hash(mut self, hash: [u8; 16]) -> Self {
        if let Some(watch) = &mut self.watch {
            watch
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .expected_host_schema_hash = Some(hash);
        }
        self
    }

    /// Routes file changes to a custom event loop. Replaces any previous wake target.
    /// Call [`Self::reload_if_changed`] on the owning thread after waking.
    #[cfg(feature = "hot-reload")]
    pub fn set_reload_waker(&mut self, waker: std::task::Waker) {
        if let Some(watch) = &mut self.watch {
            let watch = watch.get_mut().unwrap_or_else(PoisonError::into_inner);
            *watch.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
        }
    }

    /// Connects file watcher wakeups to the surface's native event queue.
    pub fn set_event_proxy(&mut self, proxy: HostEventProxy, surface: SurfaceId) {
        #[cfg(feature = "hot-reload")]
        if self.watch.is_some() {
            self.set_reload_waker(Arc::new(RedrawOnSave(proxy, surface)).into());
        }
        #[cfg(not(feature = "hot-reload"))]
        let _ = (proxy, surface);
    }

    /// Polls watched changes and reconciles the entry in place, preserving it on a failed save.
    #[cfg(feature = "hot-reload")]
    pub fn reload_if_changed(
        &mut self,
        parts: (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        surface_root: NodeId,
    ) -> Result<Option<ReloadOutcome>, ReloadError> {
        self.reload_with_deltas(parts, surface_root, |_, _, _, _| {})
    }

    #[cfg(feature = "hot-reload")]
    fn reload_with_deltas(
        &mut self,
        (tree, store, controls): (&mut UiTree, &mut DataStore, &mut BaseRuntime),
        surface_root: NodeId,
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<Option<ReloadOutcome>, ReloadError> {
        let (Some(watch), Mount::Blueprint(mount)) = (&mut self.watch, &mut self.mount) else {
            return Ok(None);
        };
        let watch = watch.get_mut().unwrap_or_else(PoisonError::into_inner);
        let changes = watch.assets.poll_changes();
        if changes.errors.is_empty()
            && !changes.changed.iter().any(|uri| watch.live.watches(uri))
            && !changes
                .directories
                .iter()
                .any(|directory| watch.live.watches_directory(directory))
        {
            return Ok(None);
        }
        let result = watch.live.reload_with(
            &mut watch.assets,
            tree,
            surface_root,
            store,
            mount,
            |tree, store, mount, replacement| {
                if let Some(expected) = watch.expected_host_schema_hash {
                    return controls.reload_with_mount_admission(
                        tree,
                        store,
                        mount,
                        replacement,
                        [],
                        &mut PinnedReload { expected, receive },
                    );
                }
                controls.reload_with_mount_deltas(tree, store, mount, replacement, receive)
            },
        );
        watch.assets.retain_active(watch.live.watched_uris());
        watch
            .assets
            .retain_directories(watch.live.watched_directories());
        result.map(Some)
    }

    /// Flushes this mount using the current surface's controller and publication settings.
    pub fn flush(&mut self, runtime: &mut UiSurfaceRuntime<'_>) -> Result<(), BlueprintError> {
        self.flush_with_mount_deltas(runtime, ([], []), |_, _, _, _| {})
    }

    /// Flushes this mount and the application's other mounts in a single publication.
    /// The receiver sees committed source and [Self::mount_compiled] deltas, including
    /// successful watched reloads. Direct bundles participate in the same flush but
    /// their deltas are consumed internally by Base.
    pub fn flush_with_mount_deltas<'a>(
        &'a mut self,
        runtime: &mut UiSurfaceRuntime<'_>,
        (sources, bundles): (
            impl IntoIterator<Item = &'a mut MountedBlueprint>,
            impl IntoIterator<Item = &'a mut MountedBundle>,
        ),
        receive: impl FnMut(&mut UiTree, &DataStore, &MountedBlueprint, &MountDelta),
    ) -> Result<(), BlueprintError> {
        #[cfg(feature = "hot-reload")]
        let mut receive = receive;
        #[cfg(feature = "hot-reload")]
        if !runtime.is_layout_feedback() {
            // The live reloader presents source diagnostics while the retained mount keeps running.
            let _ = self.reload_with_deltas(
                (runtime.frame.tree, runtime.frame.store, runtime.controls),
                self.root(),
                &mut receive,
            );
        }
        let (sources, bundles) =
            mount_group((sources.into_iter(), bundles.into_iter()), Some(self));
        runtime.flush_with_bundles(sources, bundles, receive)
    }

    pub(crate) fn mounts_mut(
        &mut self,
    ) -> (Option<&mut MountedBlueprint>, Option<&mut MountedBundle>) {
        match &mut self.mount {
            Mount::Blueprint(mount) => (Some(mount.as_mut()), None),
            Mount::Bundle(mount) => (None, Some(mount.as_mut())),
        }
    }

    /// Returns the retained entry root.
    pub fn root(&self) -> NodeId {
        match &self.mount {
            Mount::Blueprint(mount) => mount.root(),
            Mount::Bundle(mount) => mount.root(),
        }
    }

    /// Returns the mount namespace.
    pub fn mount_id(&self) -> MountId {
        self.binding().mount_id()
    }

    /// Resolves an entry handle to a retained node.
    pub fn named_node(&self, name: &str) -> Option<NodeId> {
        self.binding().named_node(name)
    }

    /// Resolves a typed token in the current lexical theme.
    pub fn resolve_token<T: TokenValue>(
        &self,
        tree: &UiTree,
        node: NodeId,
        handle: TokenHandle<T>,
    ) -> Option<T> {
        T::decode_token(self.resolve_raw_token(tree, node, handle.raw())?)
    }

    fn binding(&self) -> &dyn HostBindableMount {
        match &self.mount {
            Mount::Blueprint(mount) => mount.as_ref(),
            Mount::Bundle(mount) => mount.as_ref(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn has_pending_container_feedback(&self, tree: &UiTree, root: NodeId) -> bool {
        match &self.mount {
            Mount::Blueprint(mount) => mount.has_pending_container_feedback(tree, root),
            Mount::Bundle(mount) => mount.has_pending_container_feedback(tree, root),
        }
    }

    pub(crate) fn visit_virtual_viewports(
        &self,
        tree: &UiTree,
        visit: impl FnMut(fret_data::runtime::VirtualViewportSummary<'_>),
    ) {
        match &self.mount {
            Mount::Blueprint(mount) => mount.visit_virtual_viewports(tree, visit),
            Mount::Bundle(mount) => mount.visit_virtual_viewports(tree, visit),
        }
    }
}

impl HostBindableMount for LiveMount {
    fn mount_id(&self) -> MountId {
        LiveMount::mount_id(self)
    }
    fn host_schema_hash(&self) -> Option<[u8; 16]> {
        self.binding().host_schema_hash()
    }
    fn named_node(&self, name: &str) -> Option<NodeId> {
        LiveMount::named_node(self, name)
    }
    fn resolve_raw_token(
        &self,
        tree: &UiTree,
        node: NodeId,
        handle: RawTokenHandle,
    ) -> Option<UiValue> {
        self.binding().resolve_raw_token(tree, node, handle)
    }
    fn owns_extern(&self, tree: &UiTree, store: &DataStore, path: PathId) -> bool {
        self.binding().owns_extern(tree, store, path)
    }
    fn entry_port_path(&self, tree: &UiTree, store: &DataStore, id: u16) -> Option<PathId> {
        self.binding().entry_port_path(tree, store, id)
    }
    fn claim_entry_port(&self, tree: &UiTree, store: &mut DataStore, id: u16) -> Option<PathId> {
        self.binding().claim_entry_port(tree, store, id)
    }
}
