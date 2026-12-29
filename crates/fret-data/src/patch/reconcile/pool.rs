use super::MountedBlueprint;
use crate::patch::{
    CompiledModule, EnvironmentScope, MountOptions, ThemeStack, VirtualAdapters,
    row_pool::{InitialRowSeed, RowDefault, VirtualRowPoolError},
};
use crate::runtime::{
    BundleMountOptions,
    mount::{
        BundleReconcile, PreparedReload, ReconcileAdmission, ReconcileMode,
        row_pool::{PreparedRowMount, RetainedRowLayout, RowSeed, theme_hashes},
    },
};
use crate::{BlueprintError, DataStore, sandbox::Sandbox};
use fret_core::{NodeId, UiTree};
use smol_str::SmolStr;
use std::sync::Arc;

pub(in crate::patch) struct PreparedPoolSlot {
    prepared: Option<Box<PreparedReload>>,
    environment: Option<crate::SurfaceEnvironment>,
}

pub(in crate::patch) enum PoolSlotUpdate {
    Refresh,
    FieldsChanged,
    Rebind,
    Reload,
}

impl std::fmt::Debug for PreparedPoolSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedPoolSlot").finish_non_exhaustive()
    }
}

impl PreparedPoolSlot {
    pub(in crate::patch) fn closing_layers(&self) -> &[NodeId] {
        &[]
    }

    pub(in crate::patch) fn parent_overlay_changes(
        &mut self,
        slot: &MountedBlueprint,
        tree: &UiTree,
        store: &DataStore,
        rebind: bool,
    ) -> (usize, &[NodeId]) {
        if let (Some(prepared), Some(mount)) = (&mut self.prepared, slot.mounted_bundle()) {
            return prepared.row_parent_overlay_changes(mount, tree, store, rebind);
        }
        (0, &[])
    }
}

pub(in crate::patch) struct PreparedNewPoolSlot(Box<PreparedRowMount>);
type PublishedRowFields = (Box<[crate::PathId]>, Box<[RowDefault]>);

impl std::fmt::Debug for PreparedNewPoolSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedNewPoolSlot")
            .finish_non_exhaustive()
    }
}

impl PreparedNewPoolSlot {
    pub(in crate::patch) fn row_template(&self) -> RowTemplateCandidate<'_> {
        RowTemplateCandidate(&self.0)
    }
    pub(in crate::patch) fn new_theme_scopes(&self) -> usize {
        self.0.theme_scopes()
    }
    pub(in crate::patch) fn new_parent_overlays(&self) -> usize {
        self.0.parent_overlays()
    }
    pub(in crate::patch) fn closing_layers(&self) -> &[NodeId] {
        &[]
    }
}

/// The prepared, fixed row structure before publication to the live tree.
#[doc(hidden)]
#[derive(Debug)]
pub struct RowTemplateCandidate<'a>(&'a PreparedRowMount);

#[doc(hidden)]
#[derive(Debug)]
pub struct RowTemplatePart<'a> {
    mount: &'a PreparedRowMount,
    index: usize,
    name: &'a str,
}

impl RowTemplateCandidate<'_> {
    /// Nominal endpoints in a detached row template, before its controller mounts.
    pub fn wire_parts(
        &self,
        spec: super::super::CustomTagSpec,
    ) -> impl Iterator<Item = RowTemplatePart<'_>> {
        self.0.wires().filter_map(move |(index, wire)| {
            Some(RowTemplatePart {
                mount: self.0,
                index,
                name: spec.wire_role(wire)?,
            })
        })
    }

    pub fn parts(&self) -> impl Iterator<Item = RowTemplatePart<'_>> {
        self.0.parts().map(|(index, name)| RowTemplatePart {
            mount: self.0,
            index,
            name,
        })
    }
}

impl RowTemplatePart<'_> {
    pub fn name(&self) -> &str {
        self.name
    }
    pub fn is_within(&self, parent: &Self) -> bool {
        std::ptr::eq(self.mount, parent.mount) && self.mount.contains_part(parent.index, self.index)
    }
    pub fn is_unbound_text(&self, _store: &mut DataStore) -> bool {
        self.mount.is_unbound_text(self.index)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::patch) struct PoolMountContract {
    sandbox: Option<Sandbox>,
    host_schema_pin: Option<[u8; 16]>,
}

impl PoolMountContract {
    pub(in crate::patch) fn new(module: &CompiledModule) -> Self {
        Self {
            sandbox: module.sandbox.clone(),
            host_schema_pin: module.host_schema_pin(),
        }
    }

    pub(in crate::patch) fn tightened(
        &self,
        module: &CompiledModule,
    ) -> Result<Self, VirtualRowPoolError> {
        let actual = module
            .bundle()
            .and_then(crate::runtime::FretBundle::host_schema_hash);
        let requested = module.host_schema_pin();
        if [self.host_schema_pin, requested]
            .into_iter()
            .flatten()
            .any(|pin| actual != Some(pin))
        {
            let error =
                crate::runtime::BundleError::from(fret_loader::LoadError::BindingOrVersionMismatch);
            return Err(
                BlueprintError::new(crate::SourceSpan::default(), error.to_string()).into(),
            );
        }
        let sandbox = Sandbox::for_reload(self.sandbox.as_ref(), module.sandbox.as_ref())
            .map_err(BlueprintError::from)?;
        Ok(Self {
            sandbox,
            host_schema_pin: self.host_schema_pin.or(requested),
        })
    }

    fn options<'a>(&'a self, options: BundleMountOptions<'a>) -> BundleMountOptions<'a> {
        BundleMountOptions {
            sandbox: self.sandbox.as_ref().map(|sandbox| sandbox.policy.as_ref()),
            namespace: self.sandbox.as_ref().map(|sandbox| &sandbox.namespace),
            host_schema_hash: self.host_schema_pin,
            ..options
        }
    }
}

impl MountedBlueprint {
    pub(in crate::patch) fn flush_pool_projections(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        let environment = store.surface_environment(self.tree, self.source_info().surface);
        if let Some(mount) = self.mounted_bundle_mut() {
            self.source_info_mut().bundle_projection_error =
                mount.update_row(tree, store, None, environment).err();
            self.inner.finish_control_update(store);
        }
    }

    pub(in crate::patch) fn stage_pool_retirement(&self, tree: &UiTree, store: &mut DataStore) {
        if let Some(mount) = self.mounted_bundle() {
            mount.stage_row_retirement(tree, store);
        }
    }

    pub(in crate::patch) fn prepare_pool_update(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        update: PoolSlotUpdate,
    ) -> Result<PreparedPoolSlot, VirtualRowPoolError> {
        self.prepare_bundle_pool_update(
            (tree, store),
            &self.source_info().program,
            &self.source_info().row_themes,
            update,
            None,
        )
    }

    pub(in crate::patch) fn prepare_pool_themes(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        overrides: &[SmolStr],
    ) -> Result<Option<PreparedPoolSlot>, VirtualRowPoolError> {
        self.prepare_bundle_pool_update(
            (tree, store),
            &self.source_info().program,
            overrides,
            PoolSlotUpdate::Reload,
            None,
        )
        .map(Some)
    }

    pub(in crate::patch) fn publish_pool_themes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        (program, overrides): (&Arc<CompiledModule>, &[SmolStr]),
        prepared: Option<PreparedPoolSlot>,
    ) -> Result<(), VirtualRowPoolError> {
        if let Some(plan) = prepared {
            self.publish_pool_slot(tree, store, plan)?;
        }
        self.source_info_mut().program = Arc::clone(program);
        if self.source_info().row_themes.as_ref() != overrides {
            self.source_info_mut().row_themes = overrides.into();
        }
        Ok(())
    }

    pub(in crate::patch) fn prepare_pool_reload(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        program: &Arc<CompiledModule>,
        (contract, same_initializers): (&PoolMountContract, bool),
        overrides: &[SmolStr],
        layout: RetainedRowLayout<'_>,
    ) -> Result<PreparedPoolSlot, VirtualRowPoolError> {
        self.prepare_bundle_pool_update(
            (tree, store),
            program,
            overrides,
            PoolSlotUpdate::Reload,
            Some((layout, same_initializers, contract)),
        )
    }

    fn prepare_bundle_pool_update(
        &self,
        (tree, store): (&mut UiTree, &mut DataStore),
        program: &CompiledModule,
        overrides: impl IntoIterator<Item = impl AsRef<str>>,
        update: PoolSlotUpdate,
        retained: Option<(RetainedRowLayout<'_>, bool, &PoolMountContract)>,
    ) -> Result<PreparedPoolSlot, VirtualRowPoolError> {
        let mount = self.mounted_bundle().ok_or(VirtualRowPoolError::Detached)?;
        let environment = store.surface_environment(self.tree, self.source_info().surface);
        let admission = match update {
            PoolSlotUpdate::Reload => Some(ReconcileAdmission::Standalone),
            PoolSlotUpdate::Rebind => Some(ReconcileAdmission::RowWindow),
            PoolSlotUpdate::FieldsChanged
                if mount.row_fields_need_admission(tree, store, environment) =>
            {
                Some(ReconcileAdmission::RowWindow)
            }
            PoolSlotUpdate::Refresh
                if mount.row_has_dynamic_key()
                    && mount.row_has_pending_projection(tree, store, environment) =>
            {
                Some(ReconcileAdmission::RowWindow)
            }
            PoolSlotUpdate::FieldsChanged | PoolSlotUpdate::Refresh => mount
                .row_needs_portal_admission(tree, store, environment)
                .then_some(ReconcileAdmission::RowWindow),
        };
        let prepared = if let Some(admission) = admission {
            let bundle = program
                .bundle()
                .ok_or(VirtualRowPoolError::IncompatibleTemplate)?;
            let inherited_row_themes = theme_hashes(overrides);
            let options = BundleMountOptions {
                environment,
                inherited_row_themes: &inherited_row_themes,
                capture_properties: true,
                ..Default::default()
            };
            let mode = if std::ptr::eq(program, &*self.source_info().program) {
                ReconcileMode::Update
            } else {
                ReconcileMode::Reload
            };
            let options = match &retained {
                Some((_, _, contract)) => contract.options(options),
                None => options,
            };
            let (prepared, _) = store
                .prepare_mount(self.token(), |store| {
                    super::bundle::with_options(program, store, options, |store, options| {
                        mount.prepare_row_reload(
                            bundle,
                            &self.source_info().template,
                            (tree, store),
                            options,
                            BundleReconcile {
                                mode,
                                admission,
                                ..Default::default()
                            },
                        )
                    })
                    .map_err(|error| self.bundle_source_error(&program.source, error).into())
                })
                .map_err(BlueprintError::from)?;
            if !mount.row_reload_compatible(&prepared)
                || retained.is_some_and(|(layout, same_initializers, _)| {
                    !mount.row_layout_compatible(&prepared, store, layout, same_initializers)
                })
            {
                return Err(VirtualRowPoolError::IncompatibleTemplate);
            }
            Some(prepared)
        } else {
            None
        };
        Ok(PreparedPoolSlot {
            prepared,
            environment,
        })
    }

    pub(in crate::patch) fn publish_pool_slot(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        PreparedPoolSlot {
            prepared,
            environment,
        }: PreparedPoolSlot,
    ) -> Result<(), VirtualRowPoolError> {
        let token = self.token();
        let mount = self
            .mounted_bundle_mut()
            .ok_or(VirtualRowPoolError::Detached)?;
        let prepared_reload = prepared.is_some();
        let error = mount.update_row(tree, store, prepared, environment).err();
        if error.is_none() && prepared_reload {
            mount.bind_row_scope(tree, store, token);
        }
        self.source_info_mut().bundle_projection_error = error;
        self.inner.finish_control_update(store);
        if let Some(error) = &self.source_info().bundle_projection_error {
            return Err(self.bundle_error(error).into());
        }
        Ok(())
    }

    pub(in crate::patch) fn accepts_pool_field(
        &self,
        store: &DataStore,
        path: crate::PathId,
        name: &str,
        value: &crate::UiValue,
    ) -> bool {
        if let Some(mount) = self.mounted_bundle()
            && !mount.accepts_row_field(name, value)
        {
            return false;
        }
        store.is_writable(path) && store.can_set_value(path, value)
    }

    pub(in crate::patch) fn accepts_pool_write(
        &self,
        store: &DataStore,
        path: crate::PathId,
        value: &crate::UiValue,
    ) -> bool {
        if let Some(mount) = self.mounted_bundle()
            && !mount.accepts_row_write(path, value)
        {
            return false;
        }
        store.is_writable(path) && store.can_set_value(path, value)
    }

    pub(in crate::patch) fn admit_guarded_row_write(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        write: impl FnOnce(&mut DataStore) -> bool,
    ) -> Result<bool, VirtualRowPoolError> {
        let mount = self.mounted_bundle().ok_or(VirtualRowPoolError::Detached)?;
        if !mount.row_has_dynamic_key() {
            return Ok(write(store));
        }
        store.admit_source_write(VirtualRowPoolError::Detached, |store| {
            if !write(store) {
                return Ok(false);
            }
            let bundle = self
                .source_info()
                .program
                .bundle()
                .ok_or(VirtualRowPoolError::IncompatibleTemplate)?;
            let inherited_row_themes = theme_hashes(&self.source_info().row_themes);
            let options = BundleMountOptions {
                environment: store.surface_environment(self.tree, self.source_info().surface),
                inherited_row_themes: &inherited_row_themes,
                ..Default::default()
            };
            let prepared = super::bundle::with_options(
                &self.source_info().program,
                store,
                options,
                |store, options| {
                    mount.prepare_row_identity_check(
                        bundle,
                        &self.source_info().template,
                        (tree, store),
                        options,
                    )
                },
            )
            .map_err(|error| self.bundle_error(error))?;
            if !mount.row_reload_compatible(&prepared) {
                return Err(VirtualRowPoolError::IncompatibleTemplate);
            }
            Ok(true)
        })
    }

    pub(in crate::patch) fn suspend_pool_slot(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        if let Some(mount) = self.mounted_bundle_mut() {
            mount.suspend_row(tree, store);
        }
    }

    pub(in crate::patch) fn pool_has_pending_projection(
        &self,
        tree: &UiTree,
        store: &DataStore,
    ) -> bool {
        if let Some(mount) = self.mounted_bundle() {
            return mount.row_has_pending_projection(
                tree,
                store,
                store.surface_environment(self.tree, self.source_info().surface),
            );
        }
        false
    }

    pub(in crate::patch) fn pool_needs_frame_projection(
        &self,
        tree: &UiTree,
        store: &DataStore,
    ) -> bool {
        self.sandbox().is_some() || self.pool_has_pending_projection(tree, store)
    }

    pub(in crate::patch) fn rebase_pool_effects(
        &mut self,
        tree: &mut UiTree,
        _store: &mut DataStore,
    ) {
        if let Some(mount) = self.mounted_bundle_mut() {
            mount.rebase_row_effects(tree);
        }
    }
}

impl super::SourceMount {
    pub(in crate::patch) fn init_pool_slot(
        tree: &UiTree,
        store: &mut DataStore,
        program: Arc<CompiledModule>,
        template: &str,
        surface: NodeId,
        themes: &ThemeStack,
    ) -> Result<Box<Self>, VirtualRowPoolError> {
        let (mut mount, _) = super::init_compiled_mount(
            tree,
            store,
            Arc::clone(&program),
            template,
            MountOptions {
                environment: EnvironmentScope::Shared(surface),
                track_changes: true,
                ..MountOptions::default()
            },
            VirtualAdapters::default(),
            true,
        )
        .map_err(|error| program.source.attach_error_source(error.into()))?;
        mount.row_themes = themes.as_slice().into();
        Ok(mount)
    }

    pub(in crate::patch) fn prepare_pool_slot(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        (container, inherited_rtl): (Option<NodeId>, Option<bool>),
        seed: &mut InitialRowSeed<'_>,
        contract: &PoolMountContract,
    ) -> Result<PreparedNewPoolSlot, VirtualRowPoolError> {
        let bundle = self
            .program
            .bundle()
            .ok_or(VirtualRowPoolError::IncompatibleTemplate)?;
        let inherited_row_themes = theme_hashes(&self.row_themes);
        let rtl = inherited_rtl.unwrap_or_else(|| {
            container.map_or_else(
                || tree.root_direction().is_rtl(),
                |node| fret_core::layout::logical_axis::is_rtl(tree, node),
            )
        });
        let direction = if rtl {
            fret_core::Direction::Rtl
        } else {
            fret_core::Direction::Ltr
        };
        let options = BundleMountOptions {
            capture_properties: true,
            environment: store.surface_environment(tree.id(), self.surface),
            inherited_row_themes: &inherited_row_themes,
            ..Default::default()
        };
        let mut row = RowSeed::new(seed.names, seed.values, seed.fallback);
        let prepared = store.prepare_mount(self.registration.token, |store| {
            let mount = super::bundle::with_options(
                &self.program,
                store,
                contract.options(options),
                |store, options| {
                    bundle.prepare_row_mount(
                        &self.template,
                        (tree, store, self.surface),
                        options,
                        direction,
                        &mut row,
                    )
                },
            )
            .map_err(|error| self.bundle_error(error))?;
            Ok(mount)
        });
        let (prepared, _) = prepared.map_err(|error| {
            row.rejection
                .take()
                .unwrap_or_else(|| VirtualRowPoolError::Blueprint(error.into()))
        })?;
        seed.used_fallback = row.used_fallback;
        Ok(PreparedNewPoolSlot(Box::new(prepared)))
    }

    pub(in crate::patch) fn publish_new_pool_slot(
        self: Box<Self>,
        tree: &mut UiTree,
        store: &mut DataStore,
        (parent, active): (NodeId, bool),
        plan: PreparedNewPoolSlot,
    ) -> Result<(MountedBlueprint, PublishedRowFields), VirtualRowPoolError> {
        let published = plan
            .0
            .publish(tree, store, (parent, self.registration.token), active)
            .map_err(|error| self.bundle_error(error))?;
        store.set_mount_root(self.registration.token, published.mount.root());
        store.retain_published_mount(self.registration.token);
        Ok((
            self.attach(published.mount, store),
            (published.fields, published.defaults),
        ))
    }
}
