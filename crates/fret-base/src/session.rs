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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SurfaceKey {
    root: NodeId,
    viewport_bits: [u32; 2],
    surface: SurfaceBits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceBits {
    ScreenOverlay {
        width: u32,
        height: u32,
        scale_factor: u32,
    },
    Offscreen {
        width: u32,
        height: u32,
        scale_factor: u32,
    },
    WorldSpace3D {
        width: u32,
        height: u32,
        pixels_per_unit: u32,
        raster_scale: u32,
        model_matrix: [[u32; 4]; 4],
    },
}

impl SurfaceKey {
    fn from_input(input: SurfaceFrameInput) -> Self {
        let surface = match input.render_surface() {
            UiSurface::ScreenOverlay {
                width,
                height,
                scale_factor,
            } => SurfaceBits::ScreenOverlay {
                width: width.to_bits(),
                height: height.to_bits(),
                scale_factor: scale_factor.to_bits(),
            },
            UiSurface::Offscreen {
                width,
                height,
                scale_factor,
            } => SurfaceBits::Offscreen {
                width: width.to_bits(),
                height: height.to_bits(),
                scale_factor: scale_factor.to_bits(),
            },
            UiSurface::WorldSpace3D {
                width,
                height,
                pixels_per_unit,
                raster_scale,
                model_matrix,
            } => SurfaceBits::WorldSpace3D {
                width: width.to_bits(),
                height: height.to_bits(),
                pixels_per_unit: pixels_per_unit.to_bits(),
                raster_scale: raster_scale.to_bits(),
                model_matrix: model_matrix.map(|col| col.map(f32::to_bits)),
            },
        };
        Self {
            root: input.root,
            viewport_bits: input.viewport.size().map(f32::to_bits),
            surface,
        }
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
    last_surface: Option<SurfaceKey>,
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
        self.runtime_internal()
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
        mut input: SurfaceFrameInput,
    ) -> Result<SurfaceFrameResult, BundleError> {
        let surface_key = SurfaceKey::from_input(input);
        let surface_changed = self.last_surface != Some(surface_key);
        if surface_changed {
            input.force_extract = true;
        }
        let result = self
            .runtime_internal()
            .step_with_bundles(input, mounts, SurfaceFrameInput::layout)
            .map_err(|error| BundleError::Sandbox(error.into()))?;
        self.last_surface = Some(surface_key);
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
    ///
    /// Invalidates the cached surface identity so the next [`Self::step_bundle`] or
    /// [`Self::step_bundles`] frame re-extracts if the caller mutated the draw list.
    #[inline]
    pub fn draw_list_mut(&mut self) -> &mut DrawList {
        self.last_surface = None;
        &mut self.draw_list
    }

    /// Enables or disables incremental per-command damage tracking for this session.
    ///
    /// Damage tracking is enabled by default for CPU and partial-update hosts. GPU-only hosts
    /// that ignore [`SurfaceFrameResult::damage`] can disable it to skip per-command damage
    /// scanning and keep retained-frame and scroll-paint fast paths active.
    #[inline]
    pub fn set_damage_tracking(&mut self, enabled: bool) {
        if enabled {
            self.paint_cache.enable_damage_tracking();
        } else {
            self.paint_cache.disable_damage_tracking();
            self.last_damage = DamageRegion::FULL;
        }
    }

    /// Reports whether incremental damage tracking is currently enabled for this session.
    #[inline]
    pub fn is_damage_tracking_enabled(&self) -> bool {
        self.paint_cache.is_damage_tracking_enabled()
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
    ///
    /// Clears the cached presenting surface identity so a subsequent [`Self::step_bundle`] or
    /// [`Self::step_bundles`] call re-extracts cleanly if the caller drove another root or
    /// modified the draw list directly through the runtime.
    #[inline]
    pub fn runtime(&mut self) -> UiSurfaceRuntime<'_> {
        self.last_surface = None;
        self.runtime_internal()
    }

    #[inline]
    fn runtime_internal(&mut self) -> UiSurfaceRuntime<'_> {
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
