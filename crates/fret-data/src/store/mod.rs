//! Fine-grained reactive [`DataStore`] (`ADR-0006`).

mod attribution;
pub(crate) mod bundle_changes;
mod columns;
mod computed;
mod diagnostics;
mod edits;
mod eval;
mod fallback;
mod format;
mod gpu;
mod ingress;
mod inputs;
mod journal;
pub(crate) mod keyed;
pub use keyed::KeyedTableId;
mod mounts;
mod patch_value;
mod projections;
mod snapshot;
mod subscriptions;
mod types;

#[cfg(test)]
mod patch_value_tests;
#[cfg(test)]
mod tests;

pub use attribution::{WriteAttribution, WriteSource};
pub(crate) use columns::ValueColumns;
pub use diagnostics::{
    BindingSubscriber, InspectedValue, InspectionWriteError, PathInspection, PublicWrite,
    PublicWriteCursor, PublicWriteKind,
};
pub use fallback::SharedReadStore;
pub use ingress::StoreIngressQueue;
pub use patch_value::ValueStep;
pub use snapshot::DataSnapshot;

pub use eval::EvaluationFaultCounts;
pub use subscriptions::{BindingExpr, FlushStats};
pub use types::{StoreError, StoreId};

pub(crate) use eval::Computed;
pub(crate) use journal::{OverlayRelease, StagedWrites};
pub(crate) use mounts::DroppedMounts;
pub(crate) use projections::{RowWatches, ValueField};
pub(crate) use subscriptions::in_closing_layer;
pub(crate) use types::{Extern, MountToken, PathState, SecretSlot, next_id};

use edits::{LocalAddress, LocalEdit};
use eval::{ParkedReaders, Topology};
use inputs::{Environment, MountInput, PublishedSurfaceEnvironment, SurfaceRemovals};
use journal::{Journal, PublicationBatch, TouchedPaths};
use mounts::MountRuntime;
use projections::{
    ProjectionUpdates, RowKeyFields, RowLists, RowProjection, ValueLens, edit_row_field,
};
use subscriptions::{BindingId, TreeSubscriptions};

use attribution::{AttributionUndo, Attributions};
use columns::SavedValue;
use computed::{DependentList, RankedWork};
use diagnostics::PublicWriteLog;
use format::BufferedFormat;
use ingress::Ingress;

use crate::{
    SourceSpan,
    asset::material::{
        MaterialGeneration, MaterialLayoutDigest, MaterialRegistry, MaterialRegistryError,
        MaterialResolution,
    },
    environment::{NAMES as SURFACE_ENV_NAMES, SurfaceEnvironment},
    expr::{CompiledExpr as Expr, EvalError, EvalFault, EvalScratch, PathAccess, VectorChannel},
    frame::{ConfirmationRequest, PublishedAction, SettlementOutcome},
    i18n::Localizer,
    macros::{accessors, data_records},
    patch::{
        GpuAdmissionBudget, MountChanges, PublicationStage, PublishBatchId,
        events::RegisteredEvents,
    },
    sandbox::{Checked, GpuAdmissionLimits, ValidationIssue},
    value::{
        MountId, PathId, PathInterner, PathKey, PathOrigin,
        PathOrigin::{Asset, Host, Local, Token},
        PathPrivacy, UiValue, UiValueCodec, ValueKey, ValueKind, ValueSlots, borrow_stored_scalar,
        borrow_stored_text, computed_values_equal, is_asset_path, is_system_token,
        replace_row_field, row_field, row_key, token_path, unique_row_index, value_at,
        value_is_finite, values_equal,
    },
};
use UiValue::{Bool, I64, Null, Str};
use fret_core::{
    ActionInterner, CoreEditProposal, EditMode, EditPhase, FrameDiagnosticRecord,
    MaterialPaintLease, NodeId, NodeKind, OccupantId, PseudoState, RemovalCursor, SeatId,
    TransactionId, TreeId, UiAction, UiTree, WriterAuthority,
    input::{AuthoredInputRoute, InputRoleBinding},
    layout::Direction,
};
use fret_render::MaterialId;
use rustc_hash::{FxHashMap, FxHashSet};
use slotmap::{SlotMap, SparseSecondaryMap, new_key_type};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::{
    borrow::Cow,
    collections::{BTreeMap, hash_map::Entry},
    fmt,
    iter::successors,
    mem,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use thiserror::Error;
#[derive(Default)]
struct StoreState {
    keyed: keyed::Tables,
    interner: PathInterner,
    actions: ActionInterner,
    values: ValueColumns,
    paths: Vec<PathState>,
    topology: Topology,
    derived_work: RankedWork,
    localizer: Option<Box<dyn Localizer>>,
    environment: Environment,
    projections: FxHashMap<PathId, RowProjection>,
    rows: FxHashMap<PathId, RowLists>,
    channels: FxHashMap<PathId, (PathId, VectorChannel, MountToken)>,
    channel_readers: FxHashMap<PathId, FxHashMap<(VectorChannel, MountToken), PathId>>,
}

/// Host authorization to disclose one derived attribute for a live secret field.
/// Keeping or dropping this credential is the host's publication decision.
#[derive(Debug)]
pub struct SecretFieldAttrGrant {
    editor: OccupantId,
    path: PathId,
    target: OccupantId,
    store: StoreId,
    privacy_generation: u64,
    attribute: SmolStr,
}

pub(crate) struct Publication<'a>(&'a mut DataStore);

/// Dense, interned values and their reactive graph.
pub struct DataStore {
    id: StoreId,
    value_revision: u64,
    pub(crate) bundle_changes: bundle_changes::BundleChanges,
    pub(crate) icon_registry: crate::runtime::mount::resources::IconRegistry,
    pub(crate) compiled_texture_inputs:
        FxHashMap<TreeId, Vec<std::sync::Weak<crate::runtime::mount::resources::TextureInputs>>>,
    privacy_generation: u64,
    evaluation_faults: EvaluationFaultCounts,
    materials: MaterialRegistry,
    material_sources: FxHashMap<PathId, (u64, MaterialGeneration)>,
    material_paint_revisions: FxHashMap<TreeId, u64>,
    gpu_device_limits: Option<GpuAdmissionLimits>,
    gpu_surface_limits: FxHashMap<(TreeId, NodeId), GpuAdmissionLimits>,
    state: StoreState,
    trees: FxHashMap<TreeId, TreeSubscriptions>,
    surface_env: BTreeMap<(TreeId, NodeId), PublishedSurfaceEnvironment>,
    surface_removals: FxHashMap<TreeId, SurfaceRemovals>,
    local_edits: FxHashMap<LocalAddress, LocalEdit>,
    value_lenses: FxHashMap<PathId, ValueLens>,
    nested_vector_readers: FxHashMap<PathId, SmallVec<[PathId; 2]>>,
    pub(crate) published_begins: FxHashMap<(TreeId, TransactionId), SmallVec<[PublishedAction; 2]>>,
    pub(crate) confirmation_decisions: Vec<(ConfirmationRequest, bool)>,
    pub(crate) deferred_frame_actions: FxHashMap<TreeId, crate::patch::events::StagedActions>,
    settled_text_writes: FxHashMap<PathId, (u64, TransactionId)>,
    local_receipts: FxHashMap<TreeId, SmallVec<[crate::frame::EditSettlement; 4]>>,
    retiring_projections: FxHashMap<TreeId, FxHashSet<PathId>>,
    pub(crate) events: FxHashMap<(TreeId, NodeId), RegisteredEvents>,
    scratch: EvalScratch,
    formatted: String,
    parked_readers: ParkedReaders,
    projection_work: ProjectionUpdates,
    fallback: Option<Box<fallback::Fallback>>,
    ingress: Option<Ingress>,
    attributions: Option<Attributions>,
    public_writes: PublicWriteLog,
    journal: Option<Journal>,
    touched_path_buffers: Vec<TouchedPaths>,
    bundle_change_buffers: Vec<FxHashSet<PathId>>,
    batch: Option<PublicationBatch>,
    batch_buffer: PublicationBatch,
    pub(crate) mount_workspaces: Vec<crate::patch::MountWorkspace>,
    retired_deltas: FxHashMap<MountToken, crate::patch::MountDelta>,
    mounts: FxHashMap<MountToken, MountRuntime>,
    mount_roots: FxHashMap<(TreeId, NodeId), MountToken>,
    watches: FxHashMap<PathId, FxHashSet<MountToken>>,
    row_watches: FxHashMap<PathId, FxHashMap<MountToken, RowKeyFields>>,
    dropped_mounts: Arc<DroppedMounts>,
    pub(crate) bundle_choreography: crate::runtime::mount::choreography::Store,
}
impl Default for DataStore {
    accessors! {
        fn default() -> Self = Self {
            id: StoreId(next_id()), value_revision: 0, privacy_generation: 0, evaluation_faults: EvaluationFaultCounts::default(), trees: FxHashMap::default(), surface_env: BTreeMap::new(), surface_removals: FxHashMap::default(), scratch: EvalScratch::default(),
            formatted: String::new(), parked_readers: ParkedReaders::default(), projection_work: SmallVec::new(), fallback: None, ingress: None, attributions: None, public_writes: PublicWriteLog::default(), bundle_changes: Default::default(), compiled_texture_inputs: FxHashMap::default(), icon_registry: Default::default(),
            journal: None, batch: None, retired_deltas: FxHashMap::default(), mounts: FxHashMap::default(), mount_roots: FxHashMap::default(), watches: FxHashMap::default(),
            row_watches: FxHashMap::default(), dropped_mounts: Arc::default(), local_edits: FxHashMap::default(), value_lenses: FxHashMap::default(), nested_vector_readers: FxHashMap::default(),
            retiring_projections: FxHashMap::default(), events: FxHashMap::default(),
            touched_path_buffers: Vec::new(), bundle_change_buffers: Vec::new(), batch_buffer: PublicationBatch::default(), mount_workspaces: Vec::new(),
            published_begins: FxHashMap::default(), confirmation_decisions: Vec::new(),
            deferred_frame_actions: FxHashMap::default(),
            settled_text_writes: FxHashMap::default(),
            local_receipts: FxHashMap::default(),
            bundle_choreography: Default::default(),
            materials: Default::default(), material_sources: FxHashMap::default(), material_paint_revisions: FxHashMap::default(),
            gpu_device_limits: None, gpu_surface_limits: FxHashMap::default(),
            state: StoreState {
                values: ValueColumns::with_locale(), environment: Environment { locale_revision: Some(None), ..Environment::default() },
                paths: vec![PathState { origin: Token, initialized: true, ..PathState::default() }],
                ..StoreState::default()
            },
        };
    }
}
impl fmt::Debug for DataStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataStore")
            .field("id", &self.id)
            .field("value_revision", &self.value_revision)
            .finish_non_exhaustive()
    }
}

impl DataStore {
    pub(crate) fn authorize_field_attr(
        &self,
        editor: OccupantId,
        path: PathId,
        target: OccupantId,
        attribute: &str,
    ) -> SecretFieldAttrGrant {
        SecretFieldAttrGrant {
            editor,
            path,
            target,
            store: self.id,
            privacy_generation: self.privacy_generation,
            attribute: attribute.into(),
        }
    }

    /// Gates derived field state before it is exposed to controls or public semantics.
    pub fn allows_derived_field_attr(
        &self,
        tree: &UiTree,
        (editor, path): (NodeId, Option<PathId>),
        target: NodeId,
        attribute: &str,
        authorization: Option<&SecretFieldAttrGrant>,
    ) -> bool {
        if tree.kind(editor).is_none() || tree.kind(target).is_none() {
            return false;
        }
        let private = path.is_some_and(|path| self.is_diagnostic_redacted(path))
            || tree
                .semantic_flags(editor)
                .contains(fret_core::semantics::SemanticsFlags::SECRET);
        !private
            || authorization.is_some_and(|grant| {
                grant.store == self.id
                    && grant.privacy_generation == self.privacy_generation
                    && Some(grant.path) == path
                    && self.privacy(grant.path) == Some(PathPrivacy::Secret)
                    && grant.editor.node == editor
                    && grant.editor.is_live_in(tree)
                    && grant.target.node == target
                    && grant.target.is_live_in(tree)
                    && grant.attribute == attribute
            })
    }

    /// Returns the retained material registration table.
    pub fn material_registry(&self) -> &MaterialRegistry {
        &self.materials
    }

    /// Returns mutable access to the retained material registration table.
    pub fn material_registry_mut(&mut self) -> &mut MaterialRegistry {
        &mut self.materials
    }

    pub(crate) fn sync_material_paint(&mut self, tree: &mut UiTree) {
        let revision = self.materials.revision();
        if revision == 0 {
            return;
        }
        let seen = self.material_paint_revisions.entry(tree.id()).or_default();
        if *seen != revision {
            tree.invalidate_revoked_material_paint();
            *seen = revision;
        }
    }

    /// Publishes a host registration to a source, including when the renderer reuses its ID.
    /// Publish zero with [`Self::set`] to return the source to pending.
    pub fn set_registered_material(
        &mut self,
        path: PathId,
        id: MaterialId,
        generation: MaterialGeneration,
    ) -> Result<bool, MaterialRegistryError> {
        self.materials.check_generation(id, generation)?;
        let value = I64(i64::from(id.0));
        let valid_source = self.slot(path).is_some_and(|slot| {
            slot.origin == Host && slot.computed.is_none() && slot.secret.is_none()
        });
        if !valid_source || self.journal.is_some() || !self.can_set_value(path, &value) {
            return Err(MaterialRegistryError::InvalidSource);
        }
        let changed = self.set(path, value);
        let revision = self
            .slot(path)
            .ok_or(MaterialRegistryError::InvalidSource)?
            .revision;
        let previous = self.material_sources.insert(path, (revision, generation));
        let generation_changed = previous != Some((revision, generation));
        if generation_changed && !changed {
            self.value_changed(path, Some(&I64(i64::from(id.0))), None);
        }
        Ok(changed || generation_changed)
    }

    pub(crate) fn resolve_material(
        &self,
        value: &UiValue,
        path: Option<PathId>,
        layout: &MaterialLayoutDigest,
    ) -> Result<Option<MaterialPaintLease>, MaterialRegistryError> {
        resolve_material(
            &self.materials,
            &self.material_sources,
            &self.state,
            value,
            path,
            layout,
        )
    }

    /// Maximum collection members exposed by a bounded inspection.
    pub const INSPECT_COLLECTION_LIMIT: usize = 50;

    pub(crate) fn icon_changed(&mut self, name: &str) {
        self.value_revision = self.value_revision.wrapping_add(1);
        self.icon_registry.changed(name);
    }

    /// A change detector for hosts that schedule binding flushes on demand.
    pub fn value_revision(&self) -> u64 {
        self.value_revision
    }

    /// Returns the generation of the store's privacy policies.
    pub fn privacy_generation(&self) -> u64 {
        self.privacy_generation
    }

    /// Updates visibility and invalidates readers of the previous public value.
    #[must_use]
    pub fn set_privacy(&mut self, path: PathId, privacy: PathPrivacy) -> bool {
        self.reap_dropped_mounts();
        if self.state.projections.contains_key(&path) || self.state.channels.contains_key(&path) {
            return false;
        }
        let Some(index) = self.state.interner.index(path) else {
            return false;
        };
        let slot = &self.state.paths[index];
        if matches!(slot.origin, Token | Asset)
            || privacy == PathPrivacy::Public
                && slot
                    .extern_refs
                    .as_ref()
                    .is_some_and(|(contract, _)| contract.secret)
        {
            return false;
        }
        match (privacy, slot.secret.as_ref()) {
            (PathPrivacy::Secret, None) => {
                let inherited = self.state.values.shared(index).is_some();
                let secret = if let Some(formatted) = self.state.values.take_formatted_text(index) {
                    SecretSlot::from_string(formatted)
                } else {
                    let Some(value) = self.state.values.owned(index) else {
                        return false;
                    };
                    SecretSlot::from_value(value)
                };
                self.touch(path);
                if !self.write(path, Null) {
                    let slot = &mut self.state.paths[index];
                    slot.revision = slot.revision.wrapping_add(1);
                    self.value_revision = self.value_revision.wrapping_add(1);
                }
                if inherited {
                    self.state.values.replace(index, Null);
                    self.state.paths[index].initialized = false;
                }
                self.state.paths[index].secret = Some(secret);
                let dependents = self.path_dependents(path).collect();
                self.clear_derived_cache(dependents);
            }
            (PathPrivacy::Public, Some(_)) => {
                self.touch(path);
                let value = self.state.paths[index]
                    .secret
                    .take()
                    .map_or_else(UiValue::default, SecretSlot::into_ui_value);
                let value = if self.state.paths[index].initialized {
                    value
                } else {
                    Null
                };
                if !self.write(path, value) {
                    let slot = &mut self.state.paths[index];
                    slot.revision = slot.revision.wrapping_add(1);
                    self.value_revision = self.value_revision.wrapping_add(1);
                    self.record_public_write(path, PublicWriteKind::Store);
                }
            }
            _ => return false,
        }
        self.subscribe_fallback(path);
        self.privacy_generation = self.privacy_generation.wrapping_add(1);
        let mut affected: FxHashSet<PathId> = FxHashSet::default();
        affected.insert(path);
        affected.extend(self.path_dependents(path));
        let channel_paths: SmallVec<[PathId; 4]> = affected
            .iter()
            .filter_map(|path| self.state.channel_readers.get(path))
            .flat_map(|ids| ids.values().copied())
            .collect();
        affected.extend(channel_paths);
        for affected_path in affected {
            self.mark_bundle_change(affected_path);
            for tree in self.trees.values_mut() {
                let ids: SmallVec<[BindingId; 4]> = tree
                    .subs
                    .paths
                    .get(&affected_path)
                    .map(|readers| readers.iter().map(|&(id, _)| id).collect())
                    .unwrap_or_default();
                for id in ids {
                    let Some(binding) = tree.subs.bindings.get_mut(id) else {
                        continue;
                    };
                    if let Some(mount) = self.mounts.get_mut(&binding.owner) {
                        mount.changes.changed(binding.node);
                        if privacy == PathPrivacy::Secret {
                            mount.changes.privacy_dirty = true;
                        }
                    }
                }
            }
        }
        true
    }
    accessors! {
        /// Creates a store with no application paths or mounted trees.
        pub fn new() -> Self = Self::default();
        /// Returns the identity used to associate a mount with this store.
        pub fn id(&self) -> StoreId = self.id;
        /// Returns the action names and IDs registered in this store.
        pub fn action_interner(&self) -> &ActionInterner = &self.state.actions;
        /// Returns the interner used to register additional application actions.
        pub fn action_interner_mut(&mut self) -> &mut ActionInterner = &mut self.state.actions;
        /// Finds a path without interning a new entry.
        pub fn find_path(&self, path: &str) -> Option<PathId> = self.state.interner.id(path);
        /// Resolves a live path ID to its interned spelling.
        pub fn resolve_path(&self, id: PathId) -> Option<&str> = self.state.interner.resolve(id);
        /// Returns the live source category, following field lenses through host claims.
        pub fn origin(&self, mut path: PathId) -> Option<PathOrigin> = {
            while let Some(lens) = self.value_lenses.get(&path) {
                path = lens.base;
            }
            Some(self.slot(path)?.origin)
        };
        /// Whether edits may write directly to an interned host path.
        pub fn is_host_source(&self, path: PathId) -> bool = self.origin(path) == Some(Host) && self.is_writable(path);
        /// Reads the value through the trusted host API.
        pub fn get(&self, path: PathId) -> Option<&UiValue> = {
            if let Some(lens) = self.value_lenses.get(&path) {
                let base = self.public_value(lens.base)?;
                if lens.vector_input(base).is_none() {
                    return lens.fields.iter().try_fold(base, |value, field| field.get(value));
                }
            }
            let index = self.state.interner.index(path)?;
            self.state.paths[index]
                .secret
                .as_ref()
                .map(SecretSlot::as_ui_value)
                .or_else(|| self.state.values.get(index))
        };
        /// Borrows a secret string directly from its zeroized storage without materializing
        /// an unzeroized `UiValue::Str(Arc<str>)` copy.
        pub fn secret_str(&self, path: PathId) -> Option<&str> = {
            let index = self.state.interner.index(path)?;
            self.state.paths[index].secret.as_ref()?.as_str()
        };
        /// Updates a `PathPrivacy::Secret` path directly in its zeroized string buffer
        /// without allocating an intermediate `Arc<str>`. Returns whether the value changed.
        #[must_use]
        pub fn set_secret_str(&mut self, path: PathId, text: &str) -> bool = {
            self.reap_dropped_mounts();
            if self.value_lenses.contains_key(&path)
                || self.vector_projection(path).is_some()
                || self.state.projections.contains_key(&path)
            {
                return false;
            }
            let Some(index) = self.state.interner.index(path) else { return false; };
            let slot = &self.state.paths[index];
            if path == PathId::LOCALE_REV
                || slot.computed.is_some()
                || slot.bundle_readback
                || slot.secret.is_none()
                || !self.accepts(path, ValueKind::Str)
            {
                return false;
            }
            let initialized = slot.initialized;
            if slot.secret.as_ref().and_then(SecretSlot::as_str) == Some(text) {
                if !initialized {
                    self.touch(path);
                    self.state.paths[index].initialized = true;
                }
                return false;
            }
            self.touch(path);
            let slot = &mut self.state.paths[index];
            slot.initialized = true;
            slot.revision = slot.revision.wrapping_add(1);
            if let Some(secret) = &mut slot.secret {
                let _ = secret.replace_str(text);
            }
            self.value_revision = self.value_revision.wrapping_add(1);
            self.mark_bundle_change(path);
            true
        };
        /// Reads a path through the same privacy boundary as a declarative binding.
        pub fn public_value(&self, path: PathId) -> Option<&UiValue> = {
            if self.value_lenses.contains_key(&path) { return self.get(path); }
            let index = self.state.interner.index(path)?;
            if self.state.paths[index].secret.is_some() { return None; }
            self.state.values.get(index)
        };
        /// Returns the observation policy of a live path.
        pub fn privacy(&self, path: PathId) -> Option<PathPrivacy> = Some(match self.slot(path)?.secret {
            Some(_) => PathPrivacy::Secret, None => PathPrivacy::Public,
        });
        /// Returns the revision of the value at a live path.
        pub fn revision(&self, path: PathId) -> Option<u64> = {
            let base = self.value_lenses.get(&path)
                .filter(|_| self.vector_projection(path).is_none())
                .map_or(path, |lens| lens.base);
            Some(self.slot(base)?.revision)
        };
        fn slot(&self, path: PathId) -> Option<&PathState> = self.state.paths.get(self.state.interner.index(path)?);
        pub(crate) fn is_initialized(&self, path: PathId) -> bool = self.slot(path).is_some_and(|slot| slot.initialized);
        pub(crate) fn is_local_state(&self, path: PathId) -> bool =
            self.origin(path) == Some(Local) && self.slot(path).is_some_and(|slot| slot.computed.is_none());
        fn writable_slot(&self, path: PathId) -> bool = self.slot(path).is_some_and(|slot|
            matches!(slot.origin, Host | Local) && slot.computed.is_none()
                && !slot.extern_refs.as_ref().is_some_and(|(contract, _)| contract.read_only));
        fn public_writable_slot(&self, path: PathId) -> bool = self.slot(path).is_some_and(|slot|
            matches!(slot.origin, Host | Local) && slot.computed.is_none() && slot.secret.is_none()
                && !slot.extern_refs.as_ref().is_some_and(|(contract, _)| contract.read_only));
        pub(crate) fn is_writable(&self, mut path: PathId) -> bool = {
            while self.writable_slot(path) {
                if let Some(row) = self.state.projections.get(&path) {
                    if row.writes_key() || self.state.row_index(row).is_none() { return false; }
                    path = row.list;
                } else if let Some(lens) = self.value_lenses.get(&path) {
                    if lens.owner.is_none() || self.get(path).is_none() { return false; }
                    path = lens.base;
                } else if let Some((base, _)) = self.vector_projection(path) {
                    path = base;
                } else {
                    return true;
                }
            }
            false
        };
        /// Interns a host path or returns the ID already associated with its name.
        pub fn path(&mut self, path: &str) -> PathId = self.path_with_origin(path, Host);
        /// Interns a typed path for reads and writes using the `T` codec.
        pub fn key<T: UiValueCodec>(&mut self, path: &str) -> PathKey<T> = PathKey::new(self.path(path));
        /// Interns a typed path after checking any live extern contract.
        pub fn try_key<T: UiValueCodec>(&mut self, path: &str) -> Result<PathKey<T>, StoreError> = {
            self.reap_dropped_mounts();
            if let Some(id) = self.find_path(path) && !self.accepts(id, T::KIND) {
                return Err(StoreError::Extern(id));
            }
            Ok(self.key(path))
        };
        /// Reads a host value and decodes it with the key's codec.
        pub fn get_typed<T: UiValueCodec>(&self, key: PathKey<T>) -> Option<T> = {
            let index = self.state.interner.index(key.id())?;
            if let Some(secret) = &self.state.paths[index].secret { return T::decode(secret.as_ui_value()); }
            if let Some(value) = self.state.values.unboxed(index) { return T::decode(&value); }
            T::decode(self.state.values.get(index)?)
        };
        /// Reads through a typed key without cloning or allocating an owned value.
        pub fn get_typed_ref<T: UiValueCodec>(&self, key: PathKey<T>) -> Option<T::Borrowed<'_>> = {
            let index = self.state.interner.index(key.id())?;
            if let Some(secret) = &self.state.paths[index].secret {
                return match secret.as_str() {
                    Some(text) => borrow_stored_text::<T>(text),
                    None => T::borrow(secret.as_ui_value()),
                };
            }
            let values = &self.state.values;
            if let Some(value) = values.unboxed(index) { return borrow_stored_scalar::<T>(value); }
            match values.text(index) {
                Some(text) => borrow_stored_text::<T>(text),
                None => T::borrow(values.get(index)?),
            }
        };
        /// A recoverable fault on a public path, independent of the last successful value.
        pub fn path_fault(&self, path: PathId) -> Option<EvalFault> = {
            let fault = self.slot(path)?.fault?;
            (!self.is_diagnostic_redacted(path)).then_some(fault)
        };
        /// Encodes and sets a value through the typed host path.
        #[must_use]
        pub fn set_typed<T: UiValueCodec>(&mut self, key: PathKey<T>, value: T) -> bool =
            value.encode().is_some_and(|value| self.set(key.id(), value));
        /// Sets a default only if the path has not been initialized.
        pub fn set_default(&mut self, path: PathId, default: UiValue) -> () = {
            self.reap_dropped_mounts();
            if !self.is_initialized(path) { let _ = self.set(path, default); }
        };
        pub(crate) fn reset_source(&mut self, path: PathId) -> () = {
            let Some(index) = self.state.interner.index(path) else { return; };
            self.touch(path);
            let slot = &mut self.state.paths[index];
            slot.initialized = false;
            let cleared = slot.fault.take().is_some() && slot.secret.is_none();
            if !self.write(path, Null) && cleared { self.value_changed(path, None, None); }
        };
        pub(crate) fn can_set_value(&self, path: PathId, value: &UiValue) -> bool = {
            if let Some(lens) = self.value_lenses.get(&path) {
                return self.public_value(lens.base)
                    .and_then(|base| ValueField::replace(&lens.fields, base.clone(), value.clone()))
                    .is_some_and(|value| self.can_set_value(lens.base, &value));
            }
            self.prepare_write_value(path, Cow::Borrowed(value)).is_ok()
        };
        pub(crate) fn path_kind(&self, path: PathId) -> Option<ValueKind> = {
            let index = self.state.interner.index(path)?;
            let slot = &self.state.paths[index];
            if slot.secret.is_some() { return None; }
            let kind = self.state.values.kind(index);
            (kind != ValueKind::Null).then_some(kind)
        };
        pub(crate) fn release_extern(&mut self, path: PathId) -> () = {
            let Some(index) = self.state.interner.index(path) else { return; };
            self.touch(path);
            let external = &mut self.state.paths[index].extern_refs;
            let Some((_, refs)) = external else { return; };
            *refs -= 1;
            if *refs == 0 {
                *external = None;
                if self.fallback.is_some() { self.subscribe_fallback(path); }
            }
        };
        fn accepts(&self, path: PathId, kind: ValueKind) -> bool = self.slot(path).is_some_and(|slot|
            slot.extern_refs.as_ref().is_none_or(|(contract, _)| contract.accepts_kind(kind)));
        fn accepts_value(&self, path: PathId, value: &UiValue) -> bool =
            valid_host_value(value) && self.slot(path).is_some_and(|slot|
                slot.extern_refs.as_ref().is_none_or(|(contract, _)| contract.accepts_value(value)));
        /// Interns a fully qualified path and declares its origin.
        pub fn path_with_origin(&mut self, path: &str, origin: PathOrigin) -> PathId = {
            self.reap_dropped_mounts();
            if let Some(id) = self.find_path(path) { return id; }
            let origin = if is_asset_path(path) { Asset } else if token_path(path) { Token } else { origin };
            let temporary = matches!(origin, Local | Token) && !is_system_token(path)
                && self.journal.as_ref().and_then(|journal| self.mounts.get(&journal.mount))
                    .is_some_and(|mount| mount.namespace.contains(path));
            let (id, index) = self.state.interner.insert(path, temporary);
            self.init_path_slot(id, index, PathState { origin, ..PathState::default() }, Null);
            if origin == Host && self.fallback.is_some() { self.subscribe_fallback(id); }
            id
        };
    }

    /// Supplies named public host inputs to a fallible mount operation. On failure, restore
    /// their previous values, including uninitialized slots and previously absent names.
    /// The operation must unwind its own mounts before returning an error. Other writes
    /// and change notifications are independent of this value rollback.
    pub fn with_mount_inputs<T, E, const N: usize>(
        &mut self,
        names: [&str; N],
        mount: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let previous = names.map(|name| {
            let path = self.find_path(name)?;
            let index = self.state.interner.index(path)?;
            let slot = &self.state.paths[index];
            let saved = (slot.origin == Host && slot.secret.is_none())
                .then(|| self.state.values.save(index))
                .flatten();
            Some((path, slot.initialized, saved))
        });
        let result = mount(self);
        if result.is_err() {
            for (name, prior) in names.into_iter().zip(previous) {
                match prior {
                    Some((path, initialized, Some(saved))) if self.origin(path) == Some(Host) => {
                        let Some(index) = self.state.interner.index(path) else {
                            continue;
                        };
                        self.touch(path);
                        let old = self.state.values.owned(index);
                        let changed = !self.state.value_equals_at(index, &saved.value);
                        self.state.values.restore(index, saved);
                        let slot = &mut self.state.paths[index];
                        slot.initialized = initialized;
                        if changed {
                            slot.revision = slot.revision.wrapping_add(1);
                            self.value_changed(path, old.as_ref(), None);
                        }
                        self.mark_fallback_shadowed(path);
                    }
                    None => {
                        if let Some(path) = self.find_path(name)
                            && self.slot(path).is_some_and(|slot| {
                                slot.origin == Host
                                    && slot.extern_refs.is_none()
                                    && slot.computed.is_none()
                                    && slot.secret.is_none()
                            })
                        {
                            self.remove_path_slot(path);
                        }
                    }
                    _ => {}
                }
            }
        }
        result
    }

    pub(crate) fn can_bind_bundle_extern(
        &self,
        path: PathId,
        contract: &Extern,
        replacing: bool,
    ) -> bool {
        self.slot(path).is_some_and(|slot| {
            slot.origin == Host
                && slot.computed.is_none()
                && slot
                    .extern_refs
                    .as_ref()
                    .is_none_or(|(active, count)| *active == *contract || replacing && *count == 1)
                && self
                    .get(path)
                    .is_some_and(|value| !slot.initialized || contract.accepts_value(value))
        })
    }

    pub(crate) fn retain_bundle_extern(
        &mut self,
        token: MountToken,
        path: PathId,
        contract: Extern,
    ) {
        let Some(index) = self.state.interner.index(path) else {
            return;
        };
        if !self.mounts.contains_key(&token) {
            return;
        }
        self.touch(path);
        let (active, refs) = self.state.paths[index]
            .extern_refs
            .get_or_insert_with(|| (contract.clone(), 0));
        if *active != contract {
            debug_assert_eq!(*refs, 1);
            *active = contract;
        }
        *refs += 1;
        if let Some(mount) = self.mounts.get_mut(&token) {
            mount.externs.push(path);
        }
    }

    fn prepare_write_value<'a>(
        &self,
        path: PathId,
        value: Cow<'a, UiValue>,
    ) -> Result<Cow<'a, UiValue>, InspectionWriteError> {
        if !value_is_finite(&value) {
            return Err(InspectionWriteError::NonFinite);
        }
        if !self.accepts_value(path, &value) {
            return Err(InspectionWriteError::InvalidProjection);
        }
        Ok(value)
    }

    pub(crate) fn restore_pooled_default(&mut self, path: PathId, value: UiValue) {
        self.write(path, value);
    }

    fn init_path_slot(&mut self, path: PathId, index: usize, slot: PathState, value: UiValue) {
        if index == self.state.values.len() {
            self.state.values.push(value);
            self.state.paths.push(slot);
        } else {
            self.state.values.replace(index, value);
            self.state.paths[index] = slot;
            self.mark_bundle_change(path);
        }
        if let Some(journal) = &mut self.journal {
            journal.added.push(path);
        }
    }

    accessors! {
    /// Updates a source and reports whether its value changed. Rejects non-finite numeric values.
    #[must_use]
    pub fn set(&mut self, path: PathId, value: UiValue) -> bool = self.set_from(path, value, None);
    /// Writes a projection, distinguishing an accepted equal value from rejection.
    pub fn try_set(&mut self, path: PathId, value: UiValue) -> Result<bool, crate::BlueprintError> = self.checked_set_from(path, value, None).ok_or_else(|| crate::BlueprintError::new(Default::default(), format!("rejected projection write to {path:?}")));
    fn set_from(&mut self, path: PathId, value: UiValue, source: Option<(WriteSource, Option<TransactionId>)>) -> bool = self.checked_set_from(path, value, source).unwrap_or(false);
    fn checked_set_from(&mut self, mut path: PathId, mut value: UiValue, source: Option<(WriteSource, Option<TransactionId>)>) -> Option<bool> = {
        self.reap_dropped_mounts();
        if let Some(lens) = self.value_lenses.get(&path) {
            if !self.is_writable(path) { return None; }
            let merged = self.public_value(lens.base)
                .and_then(|base| ValueField::replace(&lens.fields, base.clone(), value))?;
            path = lens.base;
            value = merged;
        }
        while let Some((base, channel)) = self.vector_projection(path) {
            if !self.writable_slot(path) { return None; }
            let merged = self.get(base).and_then(|current| channel.merge(current, &value))?;
            if !self.writable_slot(base) { return None; }
            path = base;
            value = merged;
        }
        if self.state.projections.contains_key(&path) { return self.set_row_field(path, value, source); }
        let changed = self.checked_set_source_from(path, value, source)?;
        if changed && !self.surface_env.is_empty() && self.state.interner.resolve(path).is_none()
            && let Some((&key, _)) = self.surface_env.iter().find(|(_, entry)| entry.paths.contains(&path))
        {
            self.touch_surface(key);
            if let Some(published) = self.surface_env.get_mut(&key) {
                published.metrics_published = false;
                published.preferences_published = false;
            }
        }
        Some(changed)
    };
    fn set_source(&mut self, path: PathId, value: UiValue) -> bool = self.set_source_from(path, value, None);
    fn set_source_from(&mut self, path: PathId, value: UiValue, source: Option<(WriteSource, Option<TransactionId>)>) -> bool = self.checked_set_source_from(path, value, source).unwrap_or(false);
    fn checked_set_source_from(&mut self, path: PathId, value: UiValue, source: Option<(WriteSource, Option<TransactionId>)>) -> Option<bool> = {
        let index = self.state.interner.index(path)?;
        let slot = &self.state.paths[index];
        if path == PathId::LOCALE_REV || slot.computed.is_some() || slot.bundle_readback { return None; }
        let value = self.prepare_write_value(path, Cow::Owned(value)).ok()?;
        let cause = self.source_write_attribution(path, source);
        Some(self.publish_source(path, index, value.into_owned(), cause))
    }; }

    fn source_write_attribution(
        &self,
        path: PathId,
        source: Option<(WriteSource, Option<TransactionId>)>,
    ) -> Option<WriteAttribution> {
        self.attributions.as_ref()?;
        let (source, transaction) = source.unwrap_or_else(|| {
            let source = match self.origin(path) {
                Some(Host) => WriteSource::Host,
                Some(Local) => WriteSource::Local,
                _ => WriteSource::Runtime,
            };
            (source, None)
        });
        let epoch = self.batch.as_ref().map(|batch| batch.id);
        Some(WriteAttribution::new(source, path, epoch, transaction))
    }

    fn publish_source(
        &mut self,
        path: PathId,
        index: usize,
        value: UiValue,
        cause: Option<WriteAttribution>,
    ) -> bool {
        // An equal write still claims the local slot without waking readers.
        if self.state.values.shared(index).is_some() && self.state.value_equals_at(index, &value) {
            self.touch(path);
            self.state.values.replace(index, value);
            self.mark_fallback_shadowed(path);
            return false;
        }
        let claimed = !self.state.paths[index].initialized;
        if claimed {
            self.touch(path);
            self.state.paths[index].initialized = true;
        }
        let changed = self.write_from(path, value, cause);
        if claimed {
            self.mark_fallback_shadowed(path);
        }
        changed
    }

    fn write(&mut self, path: PathId, value: UiValue) -> bool {
        self.write_from(path, value, None)
    }

    fn write_from(
        &mut self,
        path: PathId,
        value: UiValue,
        cause: Option<WriteAttribution>,
    ) -> bool {
        match self.replace_value(path, value) {
            Some(Some(old)) => self.value_changed_from(path, Some(&old), None, cause),
            Some(None) => {}
            None => return false,
        }
        true
    }

    fn replace_value(&mut self, path: PathId, value: UiValue) -> Option<Option<UiValue>> {
        let idx = self.state.interner.index(path)?;
        let slot = &self.state.paths[idx];
        if slot.secret.as_ref().map_or_else(
            || self.state.value_equals_at(idx, &value),
            |secret| secret.equals_value(&value, |left, right| slot.values_equal(left, right)),
        ) {
            return None;
        }
        self.touch(path);
        let slot = &mut self.state.paths[idx];
        slot.revision = slot.revision.wrapping_add(1);
        if let Some(secret) = &mut slot.secret {
            secret.replace_value(value);
            self.value_revision = self.value_revision.wrapping_add(1);
            self.mark_bundle_change(path);
            return Some(None);
        }
        Some(Some(self.state.values.replace(idx, value)))
    }
}

fn valid_host_value(value: &UiValue) -> bool {
    (!fret_core::layout::CalcLengths::has_expression_tag(value)
        || fret_core::layout::CalcLengths::is_expression(value))
        && !matches!(value, UiValue::Length(fret_core::layout::Length::Calc(_)))
}

fn resolve_material(
    registry: &MaterialRegistry,
    sources: &FxHashMap<PathId, (u64, MaterialGeneration)>,
    state: &StoreState,
    value: &UiValue,
    path: Option<PathId>,
    layout: &MaterialLayoutDigest,
) -> Result<Option<MaterialPaintLease>, MaterialRegistryError> {
    let id = match value {
        Null => 0,
        I64(id) => u32::try_from(*id).map_err(|_| MaterialRegistryError::InvalidSource)?,
        _ => return Err(MaterialRegistryError::InvalidSource),
    };
    let generation = path.and_then(|path| {
        let &(revision, generation) = sources.get(&path)?;
        let slot = &state.paths[state.interner.index(path)?];
        (slot.revision == revision && slot.computed.is_none() && slot.secret.is_none())
            .then_some(generation)
    });
    match registry.resolve(MaterialId(id), generation, layout)? {
        MaterialResolution::Pending => Ok(None),
        MaterialResolution::Ready(lease) => Ok(registry.paint_lease(lease)),
    }
}
