use std::fmt;

use fret_core::{
    DispatchOptions, InputResponse, InputSample, NodeId, UiTree, paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::{
    BlueprintError, DataStore, UiBlueprint,
    frame::{PublishedBatch, SurfaceFrame, SurfaceFrameInput, SurfaceFrameResult},
    patch::MountOptions,
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{DamageRegion, DrawList, UiSurface};

use crate::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};

/// Returned when [`UiSession::unmount_bundle`] rejects a bundle owned by another session.
///
/// The bundle handle is returned intact so the caller can unmount it from its owning session.
/// Implements `Into<BundleError>` so callers using `?` on `BundleError` keep working directly.
#[derive(Debug)]
pub struct UnmountBundleError {
    error: BundleError,
    mount: Box<MountedBundle>,
}

impl UnmountBundleError {
    /// Returns the underlying bundle ownership error.
    pub fn error(&self) -> &BundleError {
        &self.error
    }

    /// Splits this error into its underlying [`BundleError`] and recovered [`MountedBundle`].
    pub fn into_parts(self) -> (BundleError, MountedBundle) {
        (self.error, *self.mount)
    }
}

impl fmt::Display for UnmountBundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for UnmountBundleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

impl From<UnmountBundleError> for BundleError {
    fn from(value: UnmountBundleError) -> Self {
        value.error
    }
}

/// Owns the retained state for one hostless UI surface.
///
/// Mount UI once and keep the mount handle alongside the session. Each frame,
/// supply your viewport and elapsed time, then read the [`DrawList`] for your
/// renderer. The session reuses its caches and borrows its fields directly
/// through [`UiSurfaceRuntime`].
///
/// Use [`Self::runtime`] for split publication, custom measurement or overlays.
/// Retire a bundle and its controls with [`Self::unmount_bundle`].
#[derive(Debug)]
pub struct UiSession {
    tree: UiTree,
    store: DataStore,
    text: TextLayoutCache,
    paint_cache: PaintCache,
    draw_list: DrawList,
    controls: BaseRuntime,
    last_damage: DamageRegion,
    last_surface: Option<(NodeId, [f32; 2], UiSurface)>,
}

impl Default for UiSession {
    fn default() -> Self {
        Self::new()
    }
}

impl UiSession {
    /// Creates an empty surface with a text cache ready for host-supplied fonts.
    pub fn new() -> Self {
        Self::with_text(TextLayoutCache::new())
    }

    /// Creates an empty surface with the caller's configured text cache.
    pub fn with_text(text: TextLayoutCache) -> Self {
        let mut paint_cache = PaintCache::new();
        paint_cache.enable_damage_tracking();
        Self {
            tree: UiTree::new(),
            store: DataStore::new(),
            text,
            paint_cache,
            draw_list: DrawList::new(),
            controls: BaseRuntime::default(),
            last_damage: DamageRegion::FULL,
            last_surface: None,
        }
    }

    /// Mounts a verified bundle entry and attaches its built-in controls.
    ///
    /// An empty tag list uses [`CONTROL_TAGS`]. If you supply a custom tag list,
    /// include the built-in definitions your bundle uses. Set
    /// [`BundleMountOptions::capture_properties`] to retain authored part properties.
    ///
    /// # Errors
    ///
    /// Returns an error if the bundle cannot mount or its controls cannot attach.
    pub fn mount_bundle(
        &mut self,
        bundle: &FretBundle,
        entry: &str,
        mut options: BundleMountOptions<'_>,
    ) -> Result<MountedBundle, BundleError> {
        if options.tags.is_empty() {
            options.tags = CONTROL_TAGS;
        }
        let mut mount = bundle.mount(entry, &mut self.tree, &mut self.store, options)?;
        if let Err(error) = self
            .controls
            .attach_bundle(&mut self.tree, &mut self.store, &mount)
        {
            mount.unmount_with_delta(&mut self.tree, &mut self.store)?;
            return Err(error);
        }
        Ok(mount)
    }

    /// Unmounts a bundle from this session and retires its attached controls.
    ///
    /// # Errors
    ///
    /// Returns an [`UnmountBundleError`] carrying the untouched bundle handle if the bundle
    /// belongs to a different session or cannot be unmounted.
    pub fn unmount_bundle(&mut self, mount: MountedBundle) -> Result<(), UnmountBundleError> {
        if let Err(error) =
            self.controls
                .check_bundle_owner_identity(&self.tree, &self.store, &mount)
        {
            return Err(UnmountBundleError {
                error,
                mount: Box::new(mount),
            });
        }
        self.controls
            .unmount_bundle(&mut self.tree, &mut self.store, mount)
            .expect("owner identity checked before unmount");
        Ok(())
    }

    /// Compiles and mounts a blueprint, enabling change tracking and attaching its controls.
    ///
    /// # Errors
    ///
    /// Returns an error if the blueprint fails compilation, mounting or control attachment.
    pub fn mount_blueprint(
        &mut self,
        blueprint: UiBlueprint,
        template: &str,
        options: MountOptions,
    ) -> Result<MountedBundle, BlueprintError> {
        self.controls.mount(
            &mut self.tree,
            &mut self.store,
            blueprint,
            template,
            options,
        )
    }

    /// Publishes pending authored events and host actions for one mounted bundle.
    ///
    /// Call this after dispatching input to settle authored `on ... => set ...` handlers
    /// and collect emitted host actions before [`Self::step_bundle`].
    ///
    /// # Errors
    ///
    /// Returns an error if publication fails.
    #[inline]
    pub fn publish_bundle(
        &mut self,
        mount: &mut MountedBundle,
    ) -> Result<PublishedBatch, BundleError> {
        self.publish_bundles([mount])
    }

    /// Publishes pending authored events and host actions for all supplied bundle mounts.
    ///
    /// # Errors
    ///
    /// Returns an error if publication fails.
    #[inline]
    pub fn publish_bundles<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
    ) -> Result<PublishedBatch, BundleError> {
        self.runtime()
            .publish(mounts, |_, _, _, _| {})
            .map_err(|error| BundleError::Sandbox(error.into()))
    }

    /// Advances controls and bindings, lays out the surface, and updates its draw list.
    ///
    /// Pass the presenting root in [`SurfaceFrameInput`]. Use [`Self::step_bundles`]
    /// when several bundle mounts contribute to that surface.
    ///
    /// # Errors
    ///
    /// Returns an error if frame publication or layout feedback fails.
    #[inline]
    pub fn step_bundle(
        &mut self,
        mount: &mut MountedBundle,
        input: SurfaceFrameInput,
    ) -> Result<SurfaceFrameResult, BundleError> {
        self.step_bundles([mount], input)
    }

    /// Steps all supplied bundle mounts together and paints the single presenting root.
    ///
    /// Host actions remain queued until publication through
    /// [`UiSurfaceRuntime::publish`].
    ///
    /// # Errors
    ///
    /// Returns an error if frame publication or layout feedback fails.
    #[inline]
    pub fn step_bundles<'mount>(
        &mut self,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        input: SurfaceFrameInput,
    ) -> Result<SurfaceFrameResult, BundleError> {
        let surface_key = (input.root, input.viewport.size(), input.render_surface());
        let surface_changed = self.last_surface != Some(surface_key);
        let mut result = self
            .runtime()
            .step_with_bundles(input, mounts, SurfaceFrameInput::layout)
            .map_err(|error| BundleError::Sandbox(error.into()))?;
        if surface_changed {
            result = result.with_damage(DamageRegion::FULL);
            self.last_surface = Some(surface_key);
        }
        self.last_damage = result.damage();
        Ok(result)
    }

    /// Routes a surface-local input event or sample to the given presenting root.
    ///
    /// For pointer hit testing, step the surface once to establish its layout.
    #[inline]
    pub fn dispatch(
        &mut self,
        root: NodeId,
        event: impl Into<InputSample>,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.controls
            .dispatch(&mut self.tree, &mut self.store, root, event, options)
    }

    /// Borrows the retained tree for inspection.
    #[inline]
    pub fn tree(&self) -> &UiTree {
        &self.tree
    }

    /// Borrows the retained tree for host-owned changes.
    #[inline]
    pub fn tree_mut(&mut self) -> &mut UiTree {
        &mut self.tree
    }

    /// Borrows the data store for reads.
    #[inline]
    pub fn store(&self) -> &DataStore {
        &self.store
    }

    /// Borrows the data store for host values and services.
    #[inline]
    pub fn store_mut(&mut self) -> &mut DataStore {
        &mut self.store
    }

    /// Borrows the text cache, which can resolve glyphs for a renderer.
    #[inline]
    pub fn text(&self) -> &TextLayoutCache {
        &self.text
    }

    /// Borrows the text cache to configure fonts and shaping.
    #[inline]
    pub fn text_mut(&mut self) -> &mut TextLayoutCache {
        &mut self.text
    }

    /// Borrows the draw list produced by the last successful frame.
    #[inline]
    pub fn draw_list(&self) -> &DrawList {
        &self.draw_list
    }

    /// Borrows the retained draw list for renderer preparation.
    #[inline]
    pub fn draw_list_mut(&mut self) -> &mut DrawList {
        &mut self.draw_list
    }

    /// Returns the logical surface damage produced by the last [`Self::step_bundle`] or
    /// [`Self::step_bundles`] frame.
    ///
    /// Returns [`DamageRegion::FULL`] before the first frame or when the presenting root,
    /// viewport extent, or render surface changes, [`DamageRegion::EMPTY`] on idle frames,
    /// and a conservative dirty region in logical surface coordinates on incremental updates.
    #[inline]
    pub fn damage(&self) -> DamageRegion {
        self.last_damage
    }

    /// Borrows the attached controller runtime for reads.
    #[inline]
    pub fn controls(&self) -> &BaseRuntime {
        &self.controls
    }

    /// Borrows the attached controller runtime for host-driven updates.
    #[inline]
    pub fn controls_mut(&mut self) -> &mut BaseRuntime {
        &mut self.controls
    }

    /// Borrows the session's fields independently for one frame of work.
    #[inline]
    pub fn runtime(&mut self) -> UiSurfaceRuntime<'_> {
        UiSurfaceRuntime::new(
            SurfaceFrame::new(
                &mut self.tree,
                &mut self.store,
                &mut self.text,
                &mut self.paint_cache,
                &mut self.draw_list,
            ),
            &mut self.controls,
        )
    }
}
