//! Admission and publication of fixed-topology App rows.

use std::{collections::BTreeMap, fmt, iter::successors};

use fret_core::{
    Direction, NodeId, NodeKind, UiTree, semantics::SemanticsFlags, text::TextContent,
};
use fret_loader::{
    NULLABLE_TYPE_BIT, TY_RICH_SPAN_ID, TY_RICH_TEXT_ID, blake3_64, schema::BuiltinProp,
};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{DataStore, PathId, UiValue, patch::VirtualRowPoolError, store::MountToken};

use super::{
    BundleError, BundleMountOptions, FretBundle, MountedBundle, PreparedReload, WriteTarget,
    dirty::Features, events, mount_error, rom, style::PropKey, tree_error, vm,
};

pub(crate) struct RetainedRowLayout<'a> {
    pub(crate) names: &'a [SmolStr],
    pub(crate) fields: &'a [PathId],
    pub(crate) defaults: &'a [(PathId, UiValue)],
    pub(crate) secret_resets: &'a [PathId],
}

struct RowState {
    ty: u16,
    initializer: Option<u32>,
}

pub(crate) struct RowSeed<'a> {
    names: &'a [SmolStr],
    values: &'a [UiValue],
    fallback: Option<(usize, &'a UiValue)>,
    defaults: SmallVec<[(WriteTarget, UiValue); 4]>,
    pub(crate) used_fallback: bool,
    pub(crate) rejection: Option<VirtualRowPoolError>,
}

impl<'a> RowSeed<'a> {
    pub(crate) fn new(
        names: &'a [SmolStr],
        values: &'a [UiValue],
        fallback: Option<(usize, &'a UiValue)>,
    ) -> Self {
        Self {
            names,
            values,
            fallback,
            defaults: SmallVec::new(),
            used_fallback: false,
            rejection: None,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub(super) fn apply(
        &mut self,
        mount: &mut MountedBundle,
        instance: usize,
    ) -> Result<(), BundleError> {
        let mut writes = SmallVec::<[(bool, u16, &UiValue); 4]>::new();
        for (index, (name, value)) in self.names.iter().zip(self.values).enumerate() {
            let state = mount
                .row_field(instance, name)
                .and_then(|(global, slot, ty)| {
                    let values = if global {
                        &mount.bundle.globals
                    } else {
                        &mount.bundle.instances[instance].values
                    };
                    Some((global, slot, ty, values.get(&slot)?))
                });
            let Some((global, slot, ty, default)) = state else {
                return Err(self.reject(VirtualRowPoolError::UnknownField(name.clone())));
            };
            let value = if mount.accepts_row_value(ty, value) {
                value
            } else if let Some((field, alternate)) = self.fallback
                && field == index
                && mount.accepts_row_value(ty, alternate)
            {
                self.used_fallback = true;
                alternate
            } else {
                return Err(self.reject(VirtualRowPoolError::InvalidValue(name.clone())));
            };
            let target = WriteTarget::State {
                instance: if global {
                    usize::MAX
                } else {
                    mount.bundle.instances[instance].state_scope
                },
                slot,
            };
            self.defaults.push((target, default.clone()));
            writes.push((global, slot, value));
        }
        for (global, slot, value) in writes {
            let values = if global {
                &mut mount.bundle.globals
            } else {
                &mut mount.bundle.instances[instance].values
            };
            values.insert(slot, value.clone());
        }
        Ok(())
    }

    fn reject(&mut self, error: VirtualRowPoolError) -> BundleError {
        self.rejection = Some(error);
        mount_error("E410", "invalid row field")
    }
}

pub(crate) struct PreparedRowMount {
    mount: Box<MountedBundle>,
    staging: Box<UiTree>,
    events: Option<events::PreparedEvents>,
    defaults: SmallVec<[(WriteTarget, UiValue); 4]>,
}

pub(super) struct RowAdmissionState {
    inputs: RowInputs,
    fields_need_admission: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct RowInputs {
    privacy: u64,
    direction: Direction,
    reduced_motion: bool,
    environment: Option<crate::SurfaceEnvironment>,
}

impl RowInputs {
    fn capture(
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> Self {
        Self {
            privacy: store.privacy_generation(),
            direction: tree.root_direction(),
            reduced_motion: tree.reduced_motion(),
            environment,
        }
    }
}

impl fmt::Debug for PreparedRowMount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedRowMount")
            .field("nodes", &self.mount.bundle.nodes.len())
            .finish_non_exhaustive()
    }
}

pub(crate) struct PublishedRowMount {
    pub(crate) mount: MountedBundle,
    pub(crate) fields: Box<[PathId]>,
    pub(crate) defaults: Box<[(PathId, UiValue)]>,
    pub(crate) secret_resets: Box<[PathId]>,
}

impl FretBundle {
    pub(crate) fn prepare_row_mount(
        &self,
        entry: &str,
        (tree, store, surface): (&UiTree, &mut DataStore, NodeId),
        options: BundleMountOptions<'_>,
        direction: Direction,
        seed: &mut RowSeed<'_>,
    ) -> Result<PreparedRowMount, BundleError> {
        let mut staging = super::reload::MountCommitPipeline::new_row_staging(tree, direction);
        let mut mount = self.mount_candidate_with_state(
            entry,
            (&mut staging, store),
            options,
            None,
            Some(seed),
            None,
        )?;
        if mount.bundle.has_structure {
            return Err(seed.reject(VirtualRowPoolError::DynamicTemplate));
        }
        if seed
            .defaults
            .iter()
            .any(|(target, _)| mount.bundle.secret_targets.contains_key(target))
        {
            return Err(mount_error(
                "E410",
                "pooled row input field cannot bind a secret state slot",
            ));
        }
        mount.bundle.sandbox_surface = Some(surface);
        mount.prepare_sandbox_gpu(
            None,
            tree,
            store,
            mount.sandbox_presentation_surface(tree),
            Default::default(),
        )?;
        let events = mount.prepare_events(tree, store)?;
        Ok(PreparedRowMount {
            mount,
            staging,
            events,
            defaults: std::mem::take(&mut seed.defaults),
        })
    }
}

impl PreparedRowMount {
    pub(crate) fn theme_scopes(&self) -> usize {
        self.mount
            .bundle
            .nodes
            .iter()
            .filter(|node| node.theme_scope.is_some())
            .count()
    }

    pub(crate) fn parent_overlays(&self) -> usize {
        if self.mount.bundle.sandbox.is_some() {
            return 0;
        }
        self.staging.layers().paint_order().count()
    }

    pub(crate) fn wires(&self) -> impl Iterator<Item = (usize, fret_loader::WireAttachment)> {
        self.mount
            .bundle
            .nodes
            .indexed()
            .filter_map(|(index, node)| node.wire.is_present().then_some((index, node.wire)))
    }

    pub(crate) fn parts(&self) -> impl Iterator<Item = (usize, &str)> {
        self.mount
            .bundle
            .nodes
            .indexed()
            .filter_map(|(index, node)| Some((index, node.part_name.as_deref()?)))
    }

    pub(crate) fn contains_part(&self, outer: usize, inner: usize) -> bool {
        successors(Some(inner), |&node| self.mount.bundle.nodes[node].parent)
            .any(|node| node == outer)
    }

    pub(crate) fn is_unbound_text(&self, part: usize) -> bool {
        let node = &self.mount.bundle.nodes[part];
        matches!(
            self.staging.text_content(node.node),
            Some(TextContent::Plain(_))
        ) && !node.secret
            && !self
                .staging
                .semantic_flags(node.node)
                .contains(SemanticsFlags::SECRET)
            && !node.writebacks.iter().any(|(name, _)| name == "value")
    }

    pub(crate) fn publish(
        self,
        tree: &mut UiTree,
        store: &mut DataStore,
        (parent, token): (NodeId, MountToken),
        active: bool,
    ) -> Result<PublishedRowMount, BundleError> {
        let Self {
            mut mount,
            staging,
            events,
            defaults,
        } = self;
        mount.host.tree = tree.id();
        mount.bundle.root = tree.spawn(
            NodeKind::Box,
            staging.style(mount.bundle.root).ok_or(rom::INVALID)?,
        );
        let result = (|| {
            tree.append_child(parent, mount.bundle.root)
                .map_err(tree_error)?;
            mount.install_sandbox_scope(tree)?;
            mount.publish_initial_nodes(&staging, tree, store)?;
            mount.refresh(tree, store)?;
            mount.install_shortcuts(tree, store)?;
            mount.link_choreography(tree, store)?;
            mount.install_layout_scopes(tree, store, None)?;
            if active {
                mount.update_choreography(tree, store, None)?;
            }
            super::reload::MountCommitPipeline::publish_row(
                &mut mount, tree, store, events, active,
            )?;
            let mut fields = Vec::with_capacity(defaults.len());
            let crate::store::PoolDefaults {
                defaults: reset,
                secret_resets,
            } = mount.bind_row_scope(tree, store, token);
            let mut reset = reset.into_vec();
            for (target, default) in defaults {
                let path = mount.diagnostic_target_path(target).ok_or(rom::INVALID)?;
                if secret_resets
                    .binary_search_by_key(&path.0, |secret| secret.0)
                    .is_ok()
                    || store.privacy(path) == Some(crate::PathPrivacy::Secret)
                {
                    return Err(mount_error(
                        "E410",
                        "pooled row input field cannot bind a secret state slot",
                    ));
                }
                let index = reset
                    .binary_search_by_key(&path.0, |(path, _)| path.0)
                    .map_err(|_| rom::INVALID)?;
                fields.push(path);
                reset[index].1 = default;
            }
            mount.record_row_admission(tree, store);
            Ok((
                fields.into_boxed_slice(),
                reset.into_boxed_slice(),
                secret_resets,
            ))
        })();
        match result {
            Ok((fields, defaults, secret_resets)) => Ok(PublishedRowMount {
                mount: *mount,
                fields,
                defaults,
                secret_resets,
            }),
            Err(error) => {
                let _ = mount.unmount(tree, store);
                Err(error)
            }
        }
    }
}

impl MountedBundle {
    pub(crate) fn inherited_themes(&self) -> &[u64] {
        &self.bundle.inherited_row_themes
    }

    pub(crate) fn has_bundle_theme(&self, name: u64) -> bool {
        self.bundle.pools.themes.contains_key(&name)
    }

    pub(crate) fn row_needs_portal_admission(
        &self,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        !self.bundle.lifecycle.structure.portal_sites.is_empty()
            && self
                .bundle
                .lifecycle
                .invalidation
                .as_ref()
                .is_none_or(|dirty| dirty.needs_portal_admission(self, tree, store, environment))
    }

    pub(crate) fn row_has_pending_projection(
        &self,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        self.bundle.row_admission.as_ref().is_none_or(|projection| {
            projection.inputs != RowInputs::capture(tree, store, environment)
        }) || self
            .bundle
            .lifecycle
            .invalidation
            .as_ref()
            .is_none_or(|dirty| dirty.has_pending_values(self, store))
            || tree.has_pending_selector_changes(|node| self.node_index(*node).is_some())
            || !self.bundle.lifecycle.structure.portal_sites.is_empty()
            || !self.host.mods.is_empty()
            || !self.bundle.choreography.is_empty()
            || self.bundle.nodes.iter().any(|node| {
                tree.kind(node.node).is_none()
                    || !node.visual_sources.is_empty()
                    || node.motion.is_some()
                    || node.features.has(super::dirty::Features::FOCUS_REQUEST)
            })
    }

    pub(crate) fn row_fields_need_admission(
        &self,
        tree: &UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        self.bundle.row_admission.as_ref().is_none_or(|projection| {
            projection.fields_need_admission
                || projection.inputs != RowInputs::capture(tree, store, environment)
        }) || !self.host.mods.is_empty()
            || !self.bundle.lifecycle.tables.pseudo_previews.is_empty()
            || self
                .bundle
                .lifecycle
                .invalidation
                .as_ref()
                .is_none_or(|dirty| dirty.has_missing_nodes(self, tree))
    }

    fn record_row_admission(&mut self, tree: &UiTree, store: &DataStore) {
        let inputs = RowInputs::capture(tree, store, self.host.environment);
        if let Some(projection) = &mut self.bundle.row_admission {
            projection.inputs = inputs;
        } else {
            // Classify the admitted template once. Field-only publication uses
            // the dirty projector and keeps its state and buffers in place.
            self.bundle.row_admission = Some(RowAdmissionState {
                inputs,
                fields_need_admission: self.row_has_admission_sites(),
            });
        }
    }

    fn row_has_admission_sites(&self) -> bool {
        // A candidate is needed when new data can change identity, writeback
        // targets, registrations, or the resources admitted for the row.
        self.bundle.sandbox.is_some()
            || !self.bundle.lifecycle.structure.portal_sites.is_empty()
            || !self.bundle.lifecycle.structure.decorator_sites.is_empty()
            || !self.bundle.choreography.is_empty()
            || !self.bundle.lifecycle.structure.caller_styles.is_empty()
            || self.bundle.lifecycle.queries.has_subscribers()
            || self
                .bundle
                .instances
                .iter()
                .any(|frame| !frame.channels.is_empty())
            || self
                .bundle
                .rom
                .globals
                .iter()
                .any(|id| self.bundle.rom.owners[id].records[0].tag == rom::KEYMAP)
            || self.bundle.nodes.iter().any(|node| {
                node.host_container
                    || node.portal_host
                    || node.theme_scope.is_some()
                    || node.defaults.editor.is_some()
                    || !node.writebacks.is_empty()
                    || node.features.has(Features::SKIN)
                    || matches!(node.tag.as_str(), "rich" | "rich_text")
                    || node.props().iter().any(|prop| match prop.binding.key {
                        PropKey::PortalHost
                        | PropKey::FocusScope
                        | PropKey::Animation
                        | PropKey::Transition
                        | PropKey::Material
                        | PropKey::Editor(_)
                        | PropKey::Builtin(
                            BuiltinProp::Key | BuiltinProp::Rich | BuiltinProp::RichText,
                        ) => true,
                        PropKey::Builtin(
                            BuiltinProp::Text | BuiltinProp::Content | BuiltinProp::Value,
                        ) => self.bundle.program.dag(prop.binding.dag).is_none_or(|dag| {
                            matches!(
                                dag.result_ty & !NULLABLE_TYPE_BIT,
                                TY_RICH_SPAN_ID | TY_RICH_TEXT_ID
                            )
                        }),
                        PropKey::Directive => matches!(
                            self.bundle.program.string(prop.binding.name),
                            Some("@input_seat:" | "@input_seat:seat" | "@container:axis")
                        ),
                        _ => false,
                    })
            })
    }

    pub(crate) fn stage_row_retirement(&self, tree: &UiTree, store: &mut DataStore) {
        if let Some(lease) = &self.host.sandbox_gpu_lease {
            store.stage_gpu_reservation(
                lease.token,
                self.sandbox_presentation_surface(tree),
                Default::default(),
            );
        }
    }

    pub(super) fn publish_initial_nodes(
        &mut self,
        staging: &UiTree,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), BundleError> {
        let mut ids = rustc_hash::FxHashMap::default();
        ids.reserve(self.bundle.nodes.len());
        self.clear_staged_node_tables();
        self.bundle.lifecycle.queries.clear_staged_extents();
        self.clear_control_nodes();
        for index in 0..self.bundle.nodes.len() {
            let parent = self.bundle.nodes[index]
                .parent
                .map_or(self.bundle.root, |index| self.bundle.nodes[index].node);
            let node = &mut self.bundle.nodes[index];
            let staged = node.node;
            let admitted = node.defaults.admit_node(
                tree,
                None,
                &node.defaults.kind,
                node.initial.as_deref(),
                Some(parent),
                staging.key(staged),
            )?;
            admitted.install(node);
            self.attach_node(tree, store, index, super::AttachMode::Fresh);
            let node = &mut self.bundle.nodes[index];
            if node.theme_scope.is_some() {
                node.theme_scope = Some(super::build::initial_theme_scope(tree, node.node)?);
                node.themes.clear();
                node.theme_context = 0;
            }
            node.restore_projection(tree, None, None, false, None);
            tree.set_item_group(node.node, staging.is_item_group(staged));
            ids.insert(staged, node.node);
        }
        super::reload::remap_handles(
            self.bundle.instances.iter_mut(),
            &ids,
            super::reload::MissingHandle::Error,
        )?;
        Ok(())
    }

    pub(crate) fn row_theme_names(&self, container: NodeId) -> crate::patch::ThemeStack {
        let nearest = self.node_index(container);
        // Layout wrappers add ancestry, but only theme providers affect pooled rows.
        let mut scopes: SmallVec<[_; 4]> =
            successors(nearest, |&index| self.bundle.nodes[index].theme_parent)
                .filter(|&index| !self.bundle.nodes[index].themes.is_empty())
                .collect();
        scopes.reverse();
        let mut style = self.bundle.root_style.clone();
        style.scale = nearest.map(|_| self.hud_factor(nearest)).or(style.scale);
        let name_of = |name: &u64| {
            let theme = self.bundle.pools.themes.get(name)?;
            theme.patch_id.map_or_else(
                || self.bundle.program.string(theme.name).map(SmolStr::new),
                |patch| {
                    let context = self
                        .bundle
                        .program
                        .theme_patches()
                        .get(fret_loader::ThemeContextId::new(patch).patch_index()?)?;
                    Some(SmolStr::new(format!(
                        "@fret-hash:{}",
                        context.canonical_hash
                    )))
                },
            )
        };
        let inherited = &self.bundle.inherited_row_themes;
        let (base, lexical) =
            inherited.split_at(inherited.len().saturating_sub(style.lexical_count));
        let mut names: SmallVec<[_; 4]> = base.iter().filter_map(name_of).collect();
        let base_count = names.len();
        names.extend(
            lexical
                .iter()
                .chain(
                    scopes
                        .into_iter()
                        .flat_map(|index| self.bundle.nodes[index].themes.iter()),
                )
                .filter_map(name_of),
        );
        style.lexical_count = names.len() - base_count;
        crate::patch::ThemeStack { names, style }
    }

    fn row_states(&self, owner: u16) -> impl Iterator<Item = (&str, u16, u16)> + '_ {
        self.bundle
            .rom
            .owners
            .get(&owner)
            .into_iter()
            .flat_map(|owner| {
                owner
                    .records
                    .iter()
                    .filter(|record| record.tag == rom::STATE)
                    .flat_map(move |record| {
                        owner
                            .refs(record)
                            .map(move |binding| (owner, record, binding))
                    })
            })
            .filter_map(|(owner, record, binding)| {
                let ty = owner.state_type(&self.bundle.program, record, binding)?;
                Some((self.bundle.program.string(binding.name)?, binding.slot?, ty))
            })
    }

    fn row_field(&self, instance: usize, name: &str) -> Option<(bool, u16, u16)> {
        let frame = self.bundle.instances.get(instance)?;
        self.row_states(frame.owner)
            .map(|(field, slot, ty)| (false, field, slot, ty))
            .chain(self.bundle.rom.globals.iter().flat_map(|&owner| {
                self.row_states(owner)
                    .map(|(field, slot, ty)| (true, field, slot, ty))
            }))
            .find_map(|(global, field, slot, ty)| (field == name).then_some((global, slot, ty)))
    }

    fn accepts_row_value(&self, ty: u16, value: &UiValue) -> bool {
        vm::accepts_ui(
            &self.bundle.program,
            &events::RecordFields(&self.bundle.record_fields),
            ty,
            value,
        )
    }

    pub(crate) fn accepts_row_field(&self, name: &str, value: &UiValue) -> bool {
        self.row_field(0, name)
            .is_some_and(|(_, _, ty)| self.accepts_row_value(ty, value))
    }

    pub(crate) fn accepts_row_write(&self, path: PathId, value: &UiValue) -> bool {
        self.bundle
            .instances
            .indexed()
            .filter(|(index, instance)| *index == instance.state_scope)
            .flat_map(|(instance, frame)| {
                self.row_states(frame.owner)
                    .map(move |(_, slot, ty)| (WriteTarget::State { instance, slot }, ty))
            })
            .chain(self.bundle.rom.globals.iter().flat_map(|&owner| {
                self.row_states(owner).map(|(_, slot, ty)| {
                    (
                        WriteTarget::State {
                            instance: usize::MAX,
                            slot,
                        },
                        ty,
                    )
                })
            }))
            .find_map(|(target, ty)| {
                (self.diagnostic_target_path(target) == Some(path)).then_some(ty)
            })
            .is_none_or(|ty| self.accepts_row_value(ty, value))
    }

    pub(crate) fn bind_row_scope(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        token: MountToken,
    ) -> crate::store::PoolDefaults {
        self.bind_event_input(tree, store, token);
        self.bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .and_then(|scope| store.pool_defaults(scope.token()))
            .unwrap_or_default()
    }

    pub(crate) fn prepare_row_reload(
        &self,
        bundle: &FretBundle,
        entry: &str,
        (tree, store): (&mut UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
        reconcile: super::BundleReconcile<'_>,
    ) -> Result<Box<PreparedReload>, BundleError> {
        self.prepare_reconciliation(bundle, entry, (tree, store), options, reconcile)
    }

    pub(crate) fn prepare_row_identity_check(
        &self,
        bundle: &FretBundle,
        entry: &str,
        (tree, store): (&UiTree, &mut DataStore),
        options: BundleMountOptions<'_>,
    ) -> Result<Box<PreparedReload>, BundleError> {
        self.check_owner(tree, store)?;
        self.prepare_full_reconciliation(bundle, entry, (tree, store), options, Default::default())
    }

    pub(crate) fn row_has_dynamic_key(&self) -> bool {
        self.bundle.nodes.iter().any(|node| {
            node.props().iter().any(|prop| {
                prop.binding.key == PropKey::Builtin(BuiltinProp::Key)
                    && (rom::literal(&self.bundle.program, prop.binding.dag).is_none()
                        || !prop.guards.is_empty())
            })
        })
    }

    pub(crate) fn row_reload_compatible(&self, prepared: &PreparedReload) -> bool {
        let Some(candidate) = prepared.candidate() else {
            return false;
        };
        !candidate.bundle.has_structure
            && prepared.retains_all_nodes(self.bundle.nodes.len())
            && self
                .bundle
                .nodes
                .iter()
                .zip(candidate.bundle.nodes.iter())
                .all(|(old, new)| {
                    old.identity(&self.bundle) == new.identity(&candidate.bundle)
                        && old.parent == new.parent
                        && old.part_name == new.part_name
                        && old.self_part == new.self_part
                        && old.host_slot == new.host_slot
                })
    }

    fn row_state_layout(&self) -> Option<BTreeMap<WriteTarget, RowState>> {
        let mut states = BTreeMap::new();
        let mut add_states =
            |owner: u16, instance, values: &rustc_hash::FxHashMap<u16, UiValue>| {
                let template = self.bundle.rom.owners.get(&owner)?;
                for record in template
                    .records
                    .iter()
                    .filter(|record| record.tag == rom::STATE)
                {
                    for binding in template.refs(record) {
                        let slot = binding.slot?;
                        if values.contains_key(&slot) {
                            let state = RowState {
                                ty: template.state_type(&self.bundle.program, record, binding)?,
                                initializer: Some(binding.dag),
                            };
                            if states
                                .insert(WriteTarget::State { instance, slot }, state)
                                .is_some()
                            {
                                return None;
                            }
                        }
                    }
                }
                Some(())
            };
        for (index, instance) in self.bundle.instances.indexed() {
            if instance.state_scope == index {
                add_states(instance.owner, index, &instance.values)?;
            }
        }
        for &owner in &self.bundle.rom.globals {
            add_states(owner, usize::MAX, &self.bundle.globals)?;
        }
        for (index, instance) in self.bundle.instances.indexed() {
            for (&slot, channel) in &instance.channels {
                let target = WriteTarget::Backing {
                    instance: index,
                    slot,
                };
                if channel.target != target || !instance.parameters.contains_key(&slot) {
                    continue;
                }
                let owner = self.bundle.rom.owners.get(&instance.owner)?;
                let (_, _, default, _) = super::build::parameters(&self.bundle.program, owner)
                    .ok()?
                    .into_iter()
                    .find(|&(param, ..)| param == slot)?;
                states.insert(
                    target,
                    RowState {
                        ty: self.bundle.program.dag(default?.dag)?.result_ty,
                        // The caller's argument can participate in initialization.
                        initializer: None,
                    },
                );
            }
        }
        Some(states)
    }

    pub(crate) fn row_layout_compatible(
        &self,
        prepared: &PreparedReload,
        store: &DataStore,
        layout: RetainedRowLayout<'_>,
        same_initializers: bool,
    ) -> bool {
        self.validate_row_layout(prepared, store, layout, same_initializers)
            .is_some()
    }

    // Use the same survivor mapping as event activation so Phase B can retain the
    // paths already recorded by the pool. The candidate's values may have been
    // seeded from the live row, so defaults come from ROM initializers.
    fn validate_row_layout(
        &self,
        prepared: &PreparedReload,
        store: &DataStore,
        layout: RetainedRowLayout<'_>,
        same_initializers: bool,
    ) -> Option<()> {
        let next = prepared.candidate()?;
        let old_layout = self.row_state_layout()?;
        let new_layout = next.row_state_layout()?;
        if old_layout.len() != new_layout.len() || layout.names.len() != layout.fields.len() {
            return None;
        }
        let prior = prepared.prior(self);
        let mut migrated = BTreeMap::new();
        let mut used = FxHashSet::default();
        for (target, state) in new_layout {
            if matches!(target, WriteTarget::Extern(_)) {
                return None;
            }
            let old_target = prior.target(next, target)?;
            let before = old_layout.get(&old_target)?;
            if !same_initializers
                && !same_literal_initializer(
                    (&self.bundle.program, before.initializer?),
                    (&next.bundle.program, state.initializer?),
                )
            {
                return None;
            }
            let path = self.diagnostic_target_path(old_target)?;
            if !store.owns_bundle_state(self.publication_owner()?, path) || !used.insert(path) {
                return None;
            }
            if !next.bundle.program.is_valid_type(state.ty) {
                return None;
            }
            let next_secret = next.bundle.secret_targets.contains_key(&target);
            if next_secret && store.privacy(path) != Some(crate::PathPrivacy::Secret) {
                return None;
            }
            if let Some(value) = store.public_value(path) {
                if !next.accepts_row_value(state.ty, value) {
                    return None;
                }
                if let Ok(index) = layout
                    .defaults
                    .binary_search_by_key(&path.0, |(path, _)| path.0)
                    && !next.accepts_row_value(state.ty, &layout.defaults[index].1)
                {
                    return None;
                }
            }
            migrated.insert(target, path);
        }
        for (name, &path) in layout.names.iter().zip(layout.fields) {
            let (global, slot, _) = next.row_field(0, name)?;
            let instance = if global { usize::MAX } else { 0 };
            if migrated.get(&WriteTarget::State { instance, slot }) != Some(&path) {
                return None;
            }
        }
        for channel in next
            .bundle
            .nodes
            .iter()
            .flat_map(|node| node.writebacks.iter().map(|(_, channel)| channel))
        {
            if channel.fields.is_empty() || matches!(channel.target, WriteTarget::Extern(_)) {
                continue;
            }
            let base = migrated
                .get(&channel.target)
                .or_else(|| match channel.target {
                    WriteTarget::State { slot, .. } => migrated.get(&WriteTarget::State {
                        instance: usize::MAX,
                        slot,
                    }),
                    _ => None,
                })?;
            let lens = self.row_lens_path(*base, &channel.fields)?;
            if !store.owns_bundle_state(self.publication_owner()?, lens) {
                return None;
            }
            used.insert(lens);
        }
        let mut used_public = FxHashSet::default();
        let mut used_secret = FxHashSet::default();
        for path in used {
            if !store.is_local_state(path) || !store.is_writable(path) {
                continue;
            }
            if store.privacy(path) == Some(crate::PathPrivacy::Secret) {
                used_secret.insert(path);
            } else if store.public_value(path).is_some() {
                used_public.insert(path);
            }
        }
        (used_public.len() == layout.defaults.len()
            && layout
                .defaults
                .iter()
                .all(|(path, _)| used_public.contains(path))
            && used_secret.len() == layout.secret_resets.len()
            && layout
                .secret_resets
                .iter()
                .all(|path| used_secret.contains(path)))
        .then_some(())
    }

    pub(crate) fn suspend_row(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        self.bundle.row_admission = None;
        self.suspend_row_nodes(tree, store);
        tree.uninstall_keymap(self.bundle.root);
        self.forget_choreography(store);
    }

    pub(crate) fn rebase_row_effects(&mut self, tree: &mut UiTree) {
        let owner = std::sync::Arc::downgrade(&self.host.lifetime);
        for (&node, config) in &self.bundle.lifecycle.tables.drag {
            config.renew_source(tree, node, owner.clone());
        }
    }

    pub(crate) fn update_row(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: Option<Box<PreparedReload>>,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> Result<(), BundleError> {
        self.host.environment = environment;
        if let Some(prepared) = prepared {
            self.publish_reconciliation(*prepared, tree, store)?;
        } else {
            self.refresh_dirty(tree, store)?;
            self.refresh_dirty_effects(tree, store)?;
            self.refresh_event_environment();
            self.publish_motion_faults(store);
        }
        self.record_row_admission(tree, store);
        Ok(())
    }
}

fn literal_initializer(bundle: &FretBundle, dag: u32) -> Option<super::super::bundle::Constant> {
    use fret_loader::*;

    let dag = bundle.dag(dag)?;
    let &[opcode, _, a0, a1, _, _, _, _] = dag.ops else {
        return None;
    };
    if !matches!(opcode, OP_CONST_SCALAR | OP_CONST_COLOR) {
        return None;
    }
    let constant = bundle.constant(
        dag.const_base
            .checked_add(u32::from(u16::from_le_bytes([a0, a1])))?,
    )?;
    // Asset IDs are image-local even if their numeric values coincide.
    (!matches!(
        constant.ty,
        TY_ASSET_ICON_ID
            | TY_ASSET_IMAGE_ID
            | TY_ASSET_CUE_ID
            | TY_ASSET_FONT_ID
            | TY_ASSET_CURSOR_ID
    ))
    .then_some(constant)
}

fn same_literal_initializer(old: (&FretBundle, u32), new: (&FretBundle, u32)) -> bool {
    use super::super::bundle::ConstantValue;

    let compare = || {
        let before = literal_initializer(old.0, old.1)?;
        let after = literal_initializer(new.0, new.1)?;
        let equal = match (before.value, after.value) {
            (ConstantValue::String(a), ConstantValue::String(b)) => {
                let a = a.byte_offset()..a.byte_offset().checked_add(a.len as usize)?;
                let b = b.byte_offset()..b.byte_offset().checked_add(b.len as usize)?;
                old.0.text_bytes().get(a)? == new.0.text_bytes().get(b)?
            }
            _ => before.value == after.value,
        };
        Some(before.ty == after.ty && equal)
    };
    compare() == Some(true)
}

pub(crate) fn theme_hashes(
    themes: impl IntoIterator<Item = impl AsRef<str>>,
) -> SmallVec<[u64; 4]> {
    themes
        .into_iter()
        .map(|name| {
            let name = name.as_ref();
            name.strip_prefix("@fret-hash:")
                .and_then(|hash| hash.parse().ok())
                .unwrap_or_else(|| blake3_64(name.as_bytes()))
        })
        .collect()
}
