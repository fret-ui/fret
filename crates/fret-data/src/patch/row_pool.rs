use std::{
    collections::BTreeMap,
    fmt,
    hash::{BuildHasher, Hash},
    iter::successors,
    sync::Arc,
};

use fret_core::{
    NodeId, OccupantEpoch, OccupantId, TreeError, TreeId, UiAction, UiTree,
    input::SurfaceOrigin,
    layout::{Display, FlexDirection, RootSizing},
};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;
use thiserror::Error;

use super::reconcile::pool::{
    PoolMountContract, PoolSlotUpdate, PreparedNewPoolSlot, PreparedPoolSlot, RowTemplateCandidate,
};
use super::virtual_adapter::{
    VirtualAdapterError, VirtualItemKey, VirtualRowLease, VirtualWindowItem,
};
use super::{CompiledModule, MountedBlueprint, PublicationStage, PublishBatchId, ThemeStack};
use crate::runtime::mount::row_pool::RetainedRowLayout;
use crate::{
    BlueprintError, DataStore, PathId, SourceSpan, UiValue,
    expr::PathAccess,
    store::{MountToken, StoreId, next_id},
};

/// A host-owned writable field or vector channel. The provider assigns each base path to a
/// single business key for its lifetime and uses a fresh path and generation when rebinding it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VirtualFieldSource {
    pub(super) field: SmolStr,
    pub(super) target: PathAccess<PathId>,
    generation: u64,
    store: StoreId,
}

impl VirtualFieldSource {
    /// Creates a source descriptor for a writable field in a virtual row.
    pub fn new(
        store: &DataStore,
        field: impl Into<SmolStr>,
        target: PathAccess<PathId>,
        generation: u64,
    ) -> Result<Self, VirtualAdapterError> {
        let field = field.into();
        let source = Self {
            field,
            target,
            generation,
            store: store.id(),
        };
        let path = target.base;
        if generation == 0
            || !source
                .field
                .split('.')
                .all(crate::blueprint::namespace_segment)
            || store.row_source_path(path) != path
            || store.resolve_path(path).is_none()
            || !store.is_initialized(path)
            || source.value(store).is_none()
        {
            return Err(VirtualAdapterError::InvalidWriteSource);
        }
        Ok(source)
    }

    /// Returns the relative field path supplied by the adapter.
    pub fn field(&self) -> &str {
        &self.field
    }

    /// Returns the source provider generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the writable path and optional channel projection.
    pub fn target(&self) -> PathAccess<PathId> {
        self.target
    }

    pub(in crate::patch) fn value(&self, store: &DataStore) -> Option<UiValue> {
        (self.store == store.id() && store.is_host_source(self.target.base)).then_some(())?;
        let base = store.public_value(self.target.base)?;
        self.target
            .channel
            .map_or_else(|| Some(base.clone()), |channel| channel.project(base))
    }

    fn matches_path(&self, store: &DataStore, path: PathId) -> bool {
        self.value(store).is_some()
            && match store.vector_projection(path) {
                Some((base, channel)) => {
                    base == self.target.base
                        && self
                            .target
                            .channel
                            .is_none_or(|expected| expected == channel)
                }
                None => path == self.target.base && self.target.channel.is_none(),
            }
    }
}

#[derive(Default)]
pub(super) struct VirtualWriteTargets {
    owners: FxHashMap<(StoreId, PathId), FieldOwner>,
}

struct FieldOwner {
    coordinate: (usize, Option<usize>),
    channels: u8,
}

impl VirtualWriteTargets {
    pub(super) fn admit(&mut self, item: &VirtualWindowItem) -> Result<(), VirtualAdapterError> {
        let mut names = FxHashSet::default();
        for field in &item.fields {
            let coordinate = (item.row, item.column);
            let owner = self
                .owners
                .entry((field.store, field.target.base))
                .or_insert(FieldOwner {
                    coordinate,
                    channels: 0,
                });
            let mask = field
                .target
                .channel
                .map_or(0b1111, |channel| 1 << channel.index());
            if owner.coordinate != coordinate
                || owner.channels & mask != 0
                || !names.insert(&field.field)
            {
                return Err(VirtualAdapterError::InvalidWriteSource);
            }
            owner.channels |= mask;
        }
        Ok(())
    }
}

/// Captures a deferred write's business key, live occupant, source generation, and path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualWriteScope {
    lease: VirtualRowLease,
    key: VirtualItemKey,
    source: VirtualFieldSource,
    node: NodeId,
    binding_generation: u64,
    path: PathId,
}

/// A terminal drag action captured for deferred delivery against both endpoints.
#[derive(Debug)]
pub struct GuardedVirtualDrop {
    action: UiAction,
    source: VirtualDropEndpoint,
    target: VirtualDropEndpoint,
}

#[derive(Debug, PartialEq, Eq)]
struct VirtualDropEndpoint {
    identity: OccupantId,
    occupant: Option<VirtualRowLease>,
}

impl VirtualDropEndpoint {
    fn capture(
        (mount, tree): (&MountedBlueprint, &UiTree),
        surface: SurfaceOrigin,
        node: NodeId,
    ) -> Option<Self> {
        (tree.id() == surface.tree
            && tree.id() == mount.tree_id()
            && mount.is_live_node(node)
            && tree.kind(node).is_some()
            && tree.is_available(node)
            && tree.interaction_root(node) == surface.root)
            .then_some(())?;
        Some(Self {
            identity: tree.occupant_id(node)?,
            occupant: mount.virtual_row_lease_for_node(tree, node),
        })
    }
}

impl GuardedVirtualDrop {
    /// Captures a `DragEnd` from the input drain. Either endpoint may be in a virtual row.
    pub fn capture(
        action: UiAction,
        source_owner: (&MountedBlueprint, &UiTree),
        target_owner: (&MountedBlueprint, &UiTree),
    ) -> Option<Self> {
        let (source, target) = Self::endpoints(&action, source_owner, target_owner)?;
        (source.occupant.is_some() || target.occupant.is_some()).then_some(Self {
            action,
            source,
            target,
        })
    }

    /// Releases the action if both logical occupants still own their endpoints.
    pub fn into_valid_action(
        self,
        source_owner: (&MountedBlueprint, &UiTree),
        target_owner: (&MountedBlueprint, &UiTree),
    ) -> Option<UiAction> {
        let (source, target) = Self::endpoints(&self.action, source_owner, target_owner)?;
        (self.source == source && self.target == target).then_some(self.action)
    }

    fn endpoints(
        action: &UiAction,
        source_owner: (&MountedBlueprint, &UiTree),
        target_owner: (&MountedBlueprint, &UiTree),
    ) -> Option<(VirtualDropEndpoint, VirtualDropEndpoint)> {
        let UiAction::DragEnd {
            source,
            destination,
            surface,
            ..
        } = action
        else {
            return None;
        };
        let source = VirtualDropEndpoint::capture(source_owner, *surface, *source)?;
        let target =
            VirtualDropEndpoint::capture(target_owner, destination.surface, destination.target)?;
        destination
            .is_valid_in(target_owner.1)
            .then_some((source, target))
    }
}

impl VirtualWriteScope {
    pub(crate) fn capture(
        store: &DataStore,
        lease: VirtualRowLease,
        key: &VirtualItemKey,
        fields: &[VirtualFieldSource],
        writer: (NodeId, u64, PathId),
    ) -> Option<Self> {
        let (node, binding_generation, path) = writer;
        let source = fields
            .iter()
            .find(|field| field.matches_path(store, path))?;
        Some(Self {
            lease,
            key: key.clone(),
            source: source.clone(),
            node,
            binding_generation,
            path,
        })
    }

    /// Returns the stable key of the virtual item.
    pub fn key(&self) -> &VirtualItemKey {
        &self.key
    }

    /// Returns the adapter's declared field source.
    pub fn source(&self) -> &VirtualFieldSource {
        &self.source
    }

    /// Returns the lease identifying the current live occupant.
    pub fn lease(&self) -> VirtualRowLease {
        self.lease
    }

    /// Returns the path through which the row projects the field.
    pub fn path(&self) -> PathId {
        self.path
    }

    pub(super) fn matches_action(&self, store: &DataStore, action: &UiAction) -> bool {
        let UiAction::SetPath {
            source,
            path,
            channel,
            ..
        } = action
        else {
            return false;
        };
        if *source != self.node {
            return false;
        }
        match store.vector_projection(self.path) {
            Some((base, projected)) => {
                (*path == base && *channel == Some(projected))
                    || (*path == self.path && channel.is_none())
            }
            None => *path == self.path && channel.is_none(),
        }
    }
}

/// Identifies a physical slot within a particular pool lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotId {
    pool: u64,
    index: usize,
}

/// The logical identity of a pooled row at the time an operation was captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SlotToken {
    /// Slot that owns the current row occupant.
    pub slot: SlotId,
    /// The owning tree's occupant epoch for this slot.
    pub generation: OccupantEpoch,
    tree: TreeId,
    root: NodeId,
}

impl SlotToken {
    /// Returns the generation-sensitive identity of the row's root node.
    pub fn occupant(self) -> OccupantId {
        OccupantId {
            tree: self.tree,
            node: self.root,
            epoch: self.generation,
        }
    }
}

/// An action and the identities of its pooled endpoints when first captured.
#[derive(Debug, Clone)]
pub struct GuardedRowAction {
    action: UiAction,
    tokens: SmallVec<[SlotToken; 2]>,
}

#[derive(Debug, Error)]
/// A virtual row pool could not admit an operation.
#[non_exhaustive]
pub enum VirtualRowPoolError {
    #[error("row pool belongs to a different tree, store, or container")]
    /// The tree or store differs from the one that owns this pool.
    ForeignOwner,
    #[error("a resident row mount was removed or detached")]
    /// The pool or its attachment point has been removed.
    Detached,
    #[error("row window exceeds the pool's capacity of {0}")]
    /// The requested window exceeds the pool capacity.
    Capacity(usize),
    #[error("row window contains a duplicate key")]
    /// The requested window repeats a row key.
    DuplicateKey,
    #[error("row window requires {0} values per row")]
    /// The number of supplied values differs from the row schema.
    ValueCount(usize),
    #[error("`{0}` must name a writable local row field")]
    /// The adapter named a field outside the row schema.
    UnknownField(SmolStr),
    #[error("invalid value for row field `{0}`")]
    /// An adapter value violates the declared field kind.
    InvalidValue(SmolStr),
    #[error("a pooled row template must have a fixed structure")]
    /// The template can change its retained topology at runtime.
    DynamicTemplate,
    #[error("the module change cannot preserve the resident row templates")]
    /// The replacement template does not fit the retained row structure.
    IncompatibleTemplate,
    #[error("a row pool reload must be prepared during publication staging")]
    /// The requested operation is invalid at the current publication stage.
    PublicationStage,
    #[error(transparent)]
    /// The compiled row blueprint failed validation or mounting.
    Blueprint(#[from] BlueprintError),
    #[error(transparent)]
    /// The retained tree could not apply the row change.
    Tree(#[from] TreeError),
}

impl From<VirtualRowPoolError> for BlueprintError {
    fn from(error: VirtualRowPoolError) -> Self {
        match error {
            VirtualRowPoolError::Blueprint(error) => error,
            error => Self::new(SourceSpan::default(), error.to_string()),
        }
    }
}

#[derive(Debug)]
struct Slot<K> {
    mount: MountedBlueprint,
    current_key: Option<K>,
    template: usize,
    epoch: OccupantEpoch,
    fields: Box<[PathId]>,
    defaults: Box<[RowDefault]>,
    focus_policies: BTreeMap<NodeId, fret_core::ScopePolicy>,
}

pub(super) type RowDefault = (PathId, UiValue);

pub(super) struct InitialRowSeed<'a> {
    pub(super) names: &'a [SmolStr],
    pub(super) values: &'a [UiValue],
    pub(super) fallback: Option<(usize, &'a UiValue)>,
    pub(super) used_fallback: bool,
}

impl<'a> InitialRowSeed<'a> {
    fn new(names: &'a [SmolStr], values: &'a [UiValue]) -> Self {
        Self {
            names,
            values,
            fallback: None,
            used_fallback: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Owner {
    tree: TreeId,
    store: StoreId,
    container: NodeId,
}

/// A fixed-topology template and its independent resident slot budget.
#[derive(Debug)]
pub struct RowPoolTemplate {
    name: SmolStr,
    capacity: usize,
    fields: Box<[SmolStr]>,
}

impl RowPoolTemplate {
    /// Creates a row pool restricted to the supplied slot capacity and schema.
    pub fn new(
        template: impl Into<SmolStr>,
        capacity: usize,
        fields: impl IntoIterator<Item = impl Into<SmolStr>>,
    ) -> Self {
        Self {
            name: template.into(),
            capacity,
            fields: fields.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Default)]
struct WindowPartition {
    count: usize,
    free: SmallVec<[usize; 32]>,
}

#[derive(Debug)]
struct WindowScratch<K> {
    partitions: SmallVec<[WindowPartition; 1]>,
    retained: SmallVec<[bool; 32]>,
    seen: FxHashMap<u64, usize>,
    rows: SmallVec<[WindowRow<K>; 32]>,
    values: Vec<UiValue>,
    ordered: SmallVec<[usize; 32]>,
    child_order: SmallVec<[NodeId; 32]>,
}

impl<K> Default for WindowScratch<K> {
    fn default() -> Self {
        Self {
            partitions: SmallVec::new(),
            retained: SmallVec::new(),
            seen: FxHashMap::default(),
            rows: SmallVec::new(),
            values: Vec::new(),
            ordered: SmallVec::new(),
            child_order: SmallVec::new(),
        }
    }
}

#[derive(Debug)]
struct WindowRow<K> {
    key: K,
    slot: usize,
    same_hash: Option<usize>,
    survivor: Option<usize>,
    template: usize,
    values: std::ops::Range<usize>,
}

/// Retains a bounded window of template mounts for one container and store.
/// Row data uses fixed local paths. Use property bindings to vary presentation without
/// changing the template's topology. Call [`Self::unmount`] before discarding the pool.
#[derive(Debug)]
pub struct VirtualRowPool<K> {
    id: u64,
    module: Arc<CompiledModule>,
    contract: PoolMountContract,
    templates: SmallVec<[RowPoolTemplate; 1]>,
    template_indices: FxHashMap<SmolStr, usize>,
    capacity: usize,
    axis: FlexDirection,
    surface: Option<NodeId>,
    themes: ThemeStack,
    owner: Option<Owner>,
    slots: Vec<Slot<K>>,
    live: FxHashMap<K, usize>,
    roots: FxHashMap<NodeId, usize>,
    window_scratch: WindowScratch<K>,
    window_changes: WindowChanges<K>,
    validations: std::sync::atomic::AtomicUsize,
    flush_plans: Vec<(usize, PreparedPoolSlot)>,
}

#[derive(Debug)]
struct NewPoolSlot<K> {
    key: Option<K>,
    template: usize,
    mount: MountedBlueprint,
    plan: PreparedNewPoolSlot,
}

#[derive(Debug)]
enum SlotChange<K> {
    Existing {
        key: K,
        index: usize,
        rebind: bool,
        plan: PreparedPoolSlot,
    },
    New(Box<NewPoolSlot<K>>),
}

#[derive(Debug)]
struct WindowChanges<K> {
    slots: SmallVec<[SlotChange<K>; 8]>,
    retiring: SmallVec<[usize; 32]>,
    parked: SmallVec<[usize; 32]>,
}

impl<K> Default for WindowChanges<K> {
    fn default() -> Self {
        Self {
            slots: SmallVec::new(),
            retiring: SmallVec::new(),
            parked: SmallVec::new(),
        }
    }
}

/// A window update staged in the same publication as its owner.
#[doc(hidden)]
#[derive(Debug)]
pub struct PreparedRowWindow<K> {
    owner: Owner,
    batch: PublishBatchId,
    pool: u64,
    changes: WindowChanges<K>,
}

impl<K> PreparedRowWindow<K> {
    pub fn closing_layers(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.changes
            .slots
            .iter()
            .flat_map(|change| match change {
                SlotChange::Existing { plan, .. } => plan.closing_layers(),
                SlotChange::New(slot) => slot.plan.closing_layers(),
            })
            .copied()
    }

    pub fn new_templates(&self) -> impl Iterator<Item = RowTemplateCandidate<'_>> {
        self.changes.slots.iter().filter_map(|change| match change {
            SlotChange::New(slot) => Some(slot.plan.row_template()),
            SlotChange::Existing { .. } => None,
        })
    }
}

/// A fresh window admitted with its parent. The Core container is bound in Phase B.
#[doc(hidden)]
#[derive(Debug)]
pub struct PreparedRowPoolMount<K> {
    owner: (TreeId, StoreId),
    batch: PublishBatchId,
    pool: u64,
    themes: ThemeStack,
    slots: Vec<NewPoolSlot<K>>,
    used_fallback: bool,
}

impl<K> PreparedRowPoolMount<K> {
    pub fn used_fallback(&self) -> bool {
        self.used_fallback
    }
}

/// Resident row candidates staged for one parent publication batch.
#[doc(hidden)]
pub struct PreparedRowPoolReload {
    batch: PublishBatchId,
    pool: u64,
    tree: TreeId,
    module: Arc<CompiledModule>,
    contract: PoolMountContract,
    themes: ThemeStack,
    slots: Vec<Option<PreparedPoolSlot>>,
}

impl fmt::Debug for PreparedRowPoolReload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedRowPoolReload")
            .field("batch", &self.batch)
            .field("pool", &self.pool)
            .field("slots", &self.slots.len())
            .finish_non_exhaustive()
    }
}

impl PreparedRowPoolReload {
    pub fn closing_layers(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.slots
            .iter()
            .flatten()
            .flat_map(PreparedPoolSlot::closing_layers)
            .copied()
    }
}

impl<K: Clone + Eq + Hash> VirtualRowPool<K> {
    /// Creates a persistent row pool under a retained parent.
    pub fn new(
        module: Arc<CompiledModule>,
        template: impl Into<SmolStr>,
        capacity: usize,
        fields: impl IntoIterator<Item = impl Into<SmolStr>>,
    ) -> Self {
        Self::with_templates(
            module,
            smallvec::smallvec![RowPoolTemplate::new(template, capacity, fields)],
            FxHashMap::default(),
            capacity,
        )
    }

    /// Registers templates from one compiled module, each with its own physical slots.
    /// Template names also serve as partition keys. The first template is the default
    /// for callers using the single-template window methods.
    pub fn new_heterogeneous(
        module: Arc<CompiledModule>,
        templates: impl IntoIterator<Item = RowPoolTemplate>,
    ) -> Result<Self, VirtualRowPoolError> {
        let templates: SmallVec<[_; 1]> = templates.into_iter().collect();
        if templates.is_empty() {
            return Err(VirtualRowPoolError::IncompatibleTemplate);
        }
        let mut indices = FxHashMap::default();
        let mut capacity = 0usize;
        for (index, template) in templates.iter().enumerate() {
            if indices.insert(template.name.clone(), index).is_some() {
                return Err(BlueprintError::new(
                    SourceSpan::default(),
                    format!(
                        "row template `{}` is already registered in this pool",
                        template.name
                    ),
                )
                .into());
            }
            capacity = capacity
                .checked_add(template.capacity)
                .ok_or(VirtualRowPoolError::Capacity(usize::MAX))?;
        }
        Ok(Self::with_templates(module, templates, indices, capacity))
    }

    fn with_templates(
        module: Arc<CompiledModule>,
        templates: SmallVec<[RowPoolTemplate; 1]>,
        template_indices: FxHashMap<SmolStr, usize>,
        capacity: usize,
    ) -> Self {
        Self {
            id: next_id(),
            contract: PoolMountContract::new(&module),
            module,
            templates,
            template_indices,
            capacity,
            axis: FlexDirection::Column,
            surface: None,
            themes: ThemeStack::new(),
            owner: None,
            slots: Vec::new(),
            live: FxHashMap::default(),
            roots: FxHashMap::default(),
            window_scratch: WindowScratch::default(),
            window_changes: WindowChanges::default(),
            validations: Default::default(),
            flush_plans: Vec::new(),
        }
    }

    /// Sets the main axis for roots created when the pool grows.
    pub fn with_axis(mut self, axis: FlexDirection) -> Self {
        self.axis = axis;
        self
    }

    /// Reads this surface's environment for every slot, including mounts made before attachment.
    pub fn with_presenting_surface(mut self, surface: NodeId) -> Self {
        self.surface = Some(surface);
        self
    }

    /// Applies the parent's named theme overrides to resident and future slots.
    pub fn inherit_themes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        parent: &MountedBlueprint,
        container: NodeId,
    ) -> Result<(), VirtualRowPoolError> {
        if parent.tree_id() != tree.id()
            || !parent.is_live_node(container)
            || self
                .owner
                .is_some_and(|owner| owner.tree != tree.id() || owner.store != store.id())
        {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        let themes = parent.row_theme_overrides(container, &self.module);
        if self.has_theme_overrides(store, &themes) {
            return Ok(());
        }
        if self.slots.is_empty() {
            self.themes = themes;
            return Ok(());
        }
        self.reload_with_themes(tree, store, Arc::clone(&self.module), themes)
    }

    #[doc(hidden)]
    pub fn has_theme_overrides(&self, _store: &DataStore, themes: &[SmolStr]) -> bool {
        self.themes.as_slice() == themes
    }

    /// Counts mounted slots, including parked slots that are hidden and ready to reuse.
    pub fn resident_slots(&self) -> usize {
        self.slots.len()
    }

    /// Iterates resident mounts in physical slot order. Parked slots have no key.
    pub fn slots(&self) -> impl Iterator<Item = (Option<&K>, &MountedBlueprint)> + '_ {
        self.slots
            .iter()
            .map(|slot| (slot.current_key.as_ref(), &slot.mount))
    }

    /// Returns the live blueprint mount currently serving the key.
    pub fn row_mount(&self, key: &K) -> Option<&MountedBlueprint> {
        Some(&self.slots[*self.live.get(key)?].mount)
    }

    /// Resolves one of the row fields supplied at construction.
    pub fn row_path(&self, key: &K, name: &str) -> Option<PathId> {
        let slot = &self.slots[*self.live.get(key)?];
        let field = self.templates[slot.template]
            .fields
            .iter()
            .position(|field| field == name)?;
        Some(slot.fields[field])
    }

    /// Returns a live row's field paths in its template's registration order.
    pub fn row_field_paths(&self, key: &K) -> Option<&[PathId]> {
        Some(&self.slots[*self.live.get(key)?].fields)
    }

    /// Reports whether a value fits the resident template's field domain.
    #[doc(hidden)]
    pub fn accepts_field_value(&self, store: &DataStore, index: usize, value: &UiValue) -> bool {
        self.slots
            .iter()
            .find(|slot| slot.template == 0)
            .and_then(|slot| Some((slot, *slot.fields.get(index)?)))
            .is_none_or(|(slot, path)| {
                slot.mount
                    .accepts_pool_field(store, path, &self.templates[0].fields[index], value)
            })
    }

    /// Returns a token for the active slot currently serving the key.
    pub fn slot_token(&self, key: &K) -> Option<SlotToken> {
        Some(self.token(*self.live.get(key)?))
    }

    /// Reports whether the token still identifies a live slot assignment.
    pub fn accepts_slot_token(&self, token: SlotToken) -> bool {
        token.slot.pool == self.id
            && self.slots.get(token.slot.index).is_some_and(|slot| {
                slot.current_key.is_some() && self.token(token.slot.index) == token
            })
    }

    /// Checks the live occupant, its attachment to the pool, and its presenting surface.
    pub fn accepts_slot_token_in(&self, tree: &UiTree, token: SlotToken) -> bool {
        self.accepts_slot_token(token)
            && self
                .owner
                .is_some_and(|owner| self.slot_is_attached(tree, token, owner.container))
    }

    /// Writes an owned row-local source if the slot still represents the captured row.
    /// Returns whether the value changed. Flush the pool to project the value into the tree.
    #[must_use]
    pub fn set_guarded(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        token: SlotToken,
        path: PathId,
        value: UiValue,
    ) -> bool {
        let Some(slot) = self.guarded_slot(tree, store, token) else {
            return false;
        };
        slot.owns_path(store.row_source_path(path))
            && slot.mount.accepts_pool_write(store, path, &value)
            && slot
                .mount
                .admit_guarded_row_write(tree, store, |store| store.set(path, value))
                .unwrap_or(false)
    }

    /// Refreshes only the configured model fields of a captured row. Other locals,
    /// its retained nodes, and its occupant are unchanged. Flush to project the values.
    pub fn refresh_guarded(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        token: SlotToken,
        values: &[UiValue],
    ) -> Result<bool, VirtualRowPoolError> {
        let Some(slot) = self.guarded_slot(tree, store, token) else {
            return Ok(false);
        };
        self.validate_values(store, slot, values)?;
        slot.mount.admit_guarded_row_write(tree, store, |store| {
            write_fields(store, &slot.fields, values)
        })
    }

    /// Stamp an action when capturing it for deferred delivery. A drag between rows in
    /// this pool stamps both endpoints. The action must involve at least one live row.
    pub fn guard_action(
        &self,
        tree: &UiTree,
        store: &DataStore,
        action: UiAction,
    ) -> Option<GuardedRowAction> {
        let owner = self.owner?;
        if owner.tree != tree.id() || owner.store != store.id() {
            return None;
        }
        let local = action.surface().tree == tree.id();
        if !local
            && !matches!(&action, UiAction::DragEnd { destination, .. } if destination.surface.tree == tree.id())
        {
            return None;
        }
        let mut tokens = SmallVec::<[SlotToken; 2]>::new();
        let mut endpoints = SmallVec::<[NodeId; 4]>::new();
        match &action {
            UiAction::Trigger {
                source,
                command_context,
                ..
            } => {
                endpoints.push(*source);
                for context in successors(command_context.as_deref(), |context| context.opener()) {
                    endpoints.push(context.target());
                    endpoints.extend(context.focus());
                }
            }
            UiAction::SetPath { source, path, .. } => {
                let path = store.row_source_path(*path);
                if let Some(index) = self.slots.iter().position(|slot| slot.owns_path(path)) {
                    self.slots[index].current_key.as_ref()?;
                    tokens.push(self.token(index));
                }
                endpoints.push(*source);
            }
            UiAction::DragCancel { source, .. } => endpoints.push(*source),
            UiAction::DragDrop { source, target, .. } => {
                endpoints.extend(*source);
                endpoints.push(*target);
            }
            UiAction::DragEnd {
                source,
                destination,
                ..
            } => {
                if local {
                    endpoints.push(*source);
                }
                if destination.surface.tree == tree.id() {
                    if !destination.is_valid_in(tree) {
                        return None;
                    }
                    endpoints.push(destination.target);
                }
            }
            UiAction::ExternalFileDrop { target, .. } => endpoints.push(*target),
            _ => return None,
        }
        for endpoint in endpoints {
            let Some(index) = successors(Some(endpoint), |&node| tree.parent(node))
                .find_map(|node| self.roots.get(&node).copied())
            else {
                continue;
            };
            self.slots[index].current_key.as_ref()?;
            let token = self.token(index);
            if !tokens.contains(&token) {
                tokens.push(token);
            }
        }
        (!tokens.is_empty()
            && tokens
                .iter()
                .all(|&token| self.guarded_slot(tree, store, token).is_some()))
        .then_some(GuardedRowAction { action, tokens })
    }

    /// Releases a deferred action for routing after checking every captured slot identity.
    pub fn validate_action(&self, tree: &UiTree, guarded: GuardedRowAction) -> Option<UiAction> {
        let owner = self.owner?;
        if owner.tree != tree.id()
            || guarded
                .tokens
                .iter()
                .any(|&token| !self.accepts_slot_token_in(tree, token))
        {
            return None;
        }
        match &guarded.action {
            UiAction::Trigger {
                command_context: Some(context),
                ..
            } if !context.is_valid_in(tree) => None,
            UiAction::DragEnd { destination, .. }
                if destination.surface.tree == tree.id() && !destination.is_valid_in(tree) =>
            {
                None
            }
            _ => Some(guarded.action),
        }
    }

    /// Assigns the requested keys in display order. Surviving keys keep their local state.
    /// Each new key gets the template defaults plus the supplied fields, in constructor order.
    /// Stage the whole window before publishing any writes or flushing mounted bindings.
    pub fn reconcile<'values>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, &'values [UiValue])>,
    ) -> Result<(), VirtualRowPoolError> {
        self.reconcile_window(
            tree,
            store,
            container,
            rows.into_iter().map(|(key, values)| (key, None, values)),
            false,
        )
    }

    /// Publishes a window and refreshes the configured model fields of surviving rows.
    /// Surviving rows keep their occupant and all other local state.
    pub fn reconcile_authoritative<'values>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, &'values [UiValue])>,
    ) -> Result<(), VirtualRowPoolError> {
        self.reconcile_window(
            tree,
            store,
            container,
            rows.into_iter().map(|(key, values)| (key, None, values)),
            true,
        )
    }

    /// Publishes rows in display order, selecting a registered template for each key.
    /// A key may occur only once, regardless of template. Changing its template retires
    /// the old occupant and initializes the key from the destination template's defaults.
    pub fn reconcile_templated<'values>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, &'values str, &'values [UiValue])>,
    ) -> Result<(), VirtualRowPoolError> {
        self.reconcile_window(
            tree,
            store,
            container,
            rows.into_iter()
                .map(|(key, template, values)| (key, Some(template), values)),
            false,
        )
    }

    /// Like [`Self::reconcile_templated`], also refreshes model fields of surviving rows.
    pub fn reconcile_templated_authoritative<'values>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, &'values str, &'values [UiValue])>,
    ) -> Result<(), VirtualRowPoolError> {
        self.reconcile_window(
            tree,
            store,
            container,
            rows.into_iter()
                .map(|(key, template, values)| (key, Some(template), values)),
            true,
        )
    }

    /// Validate new templates in the same staging transaction as their field values.
    pub fn reconcile_authoritative_checked<'values, E: From<VirtualRowPoolError>>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, &'values [UiValue])>,
        check: impl FnMut(&mut DataStore, RowTemplateCandidate<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.reconcile_checked(
            tree,
            store,
            container,
            rows.into_iter().map(|(key, values)| (key, None, values)),
            true,
            check,
        )
    }

    fn reconcile_window<'values>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, Option<&'values str>, &'values [UiValue])>,
        authoritative: bool,
    ) -> Result<(), VirtualRowPoolError> {
        self.reconcile_checked(tree, store, container, rows, authoritative, |_, _| Ok(()))
    }

    fn reconcile_checked<'values, E: From<VirtualRowPoolError>>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, Option<&'values str>, &'values [UiValue])>,
        authoritative: bool,
        mut check: impl FnMut(&mut DataStore, RowTemplateCandidate<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut store = store
            .begin_publication()
            .map_err(BlueprintError::from)
            .map_err(VirtualRowPoolError::from)?;
        let mut scratch = std::mem::take(&mut self.window_scratch);
        let mut changes = std::mem::take(&mut self.window_changes);
        let staged = self.stage_window(
            (tree, &mut store),
            container,
            rows,
            authoritative,
            (&mut scratch, &mut changes),
        );
        self.window_scratch = scratch;
        let staged = staged.and_then(|(owner, batch)| {
            store
                .validate_gpu_reservations()
                .map_err(BlueprintError::from)?;
            Ok(PreparedRowWindow {
                owner,
                batch,
                pool: self.id,
                changes: std::mem::take(&mut changes),
            })
        });
        let mut prepared = match staged {
            Ok(prepared) => prepared,
            Err(error) => {
                self.recycle_window_changes(changes);
                store.reject_publication(tree);
                return Err(error.into());
            }
        };
        let admission = prepared
            .new_templates()
            .try_for_each(|candidate| check(&mut store, candidate));
        if let Err(error) = admission {
            self.recycle_window_changes(prepared.changes);
            store.reject_publication(tree);
            return Err(error);
        }
        store.start_projection(prepared.closing_layers());
        let published = self
            .validate_window(tree, &store, &prepared)
            .and_then(|()| {
                store.release_reserved_overlays(tree);
                self.publish_staged_window((tree, &mut store), &mut prepared)
            });
        self.recycle_window_changes(prepared.changes);
        if let Err(error) = published {
            store.reject_publication(tree);
            return Err(error.into());
        }
        store.commit_publication_inputs();
        store.settle_focus_requests(tree, Some(tree.interaction_root(container)));
        store.finish_publication(tree);
        drop(store);
        tree.flush_observer_invalidations();
        Ok(())
    }

    /// Prepares an update without consuming the resident pool or opening a nested publication.
    #[doc(hidden)]
    pub fn prepare_window<'values>(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        rows: impl IntoIterator<Item = (K, &'values [UiValue])>,
        authoritative: bool,
    ) -> Result<PreparedRowWindow<K>, VirtualRowPoolError> {
        let mut changes = WindowChanges::default();
        let (owner, batch) = self.stage_window(
            (tree, store),
            container,
            rows.into_iter().map(|(key, values)| (key, None, values)),
            authoritative,
            (&mut WindowScratch::default(), &mut changes),
        )?;
        Ok(PreparedRowWindow {
            owner,
            batch,
            pool: self.id,
            changes,
        })
    }

    fn stage_window<'values>(
        &self,
        (tree, store): (&mut UiTree, &mut DataStore),
        container: NodeId,
        rows: impl IntoIterator<Item = (K, Option<&'values str>, &'values [UiValue])>,
        authoritative: bool,
        (scratch, changes): (&mut WindowScratch<K>, &mut WindowChanges<K>),
    ) -> Result<(Owner, PublishBatchId), VirtualRowPoolError> {
        let result = self.prepare_window_inner(
            (tree, store),
            container,
            rows,
            authoritative,
            (scratch, changes),
        );
        scratch.rows.clear();
        scratch.values.clear();
        result
    }

    fn prepare_window_inner<'values>(
        &self,
        (tree, store): (&mut UiTree, &mut DataStore),
        container: NodeId,
        rows: impl IntoIterator<Item = (K, Option<&'values str>, &'values [UiValue])>,
        authoritative: bool,
        (scratch, changes): (&mut WindowScratch<K>, &mut WindowChanges<K>),
    ) -> Result<(Owner, PublishBatchId), VirtualRowPoolError> {
        let WindowChanges {
            slots: changes,
            retiring,
            parked,
        } = changes;
        let Some((batch, PublicationStage::PhaseAStaging)) = store.publication_stage() else {
            return Err(VirtualRowPoolError::PublicationStage);
        };
        let owner = Owner {
            tree: tree.id(),
            store: store.id(),
            container,
        };
        self.check_owner(tree, store, owner)?;
        let resident = self.slots.len();
        scratch.retained.clear();
        scratch.retained.resize(resident, false);
        scratch.seen.clear();
        scratch
            .partitions
            .resize_with(self.templates.len(), Default::default);
        for partition in &mut scratch.partitions {
            partition.count = 0;
            partition.free.clear();
        }

        for (key, name, values) in rows {
            if scratch.rows.len() == self.capacity {
                return Err(VirtualRowPoolError::Capacity(self.capacity));
            }
            let template = match name {
                Some(name) if self.templates[0].name != name => {
                    *self.template_indices.get(name).ok_or_else(|| {
                        BlueprintError::new(
                            SourceSpan::default(),
                            format!("row template `{name}` is not registered in this pool"),
                        )
                    })?
                }
                _ => 0,
            };
            let spec = &self.templates[template];
            let partition = &mut scratch.partitions[template];
            if partition.count == spec.capacity {
                return Err(VirtualRowPoolError::Capacity(spec.capacity));
            }
            if values.len() != spec.fields.len() {
                return Err(VirtualRowPoolError::ValueCount(spec.fields.len()));
            }
            let same_hash = scratch
                .seen
                .insert(FxBuildHasher.hash_one(&key), scratch.rows.len());
            if successors(same_hash, |&index| scratch.rows[index].same_hash)
                .any(|index| scratch.rows[index].key == key)
            {
                return Err(VirtualRowPoolError::DuplicateKey);
            }
            let survivor = self
                .live
                .get(&key)
                .copied()
                .filter(|&index| self.slots[index].template == template);
            if let Some(index) = survivor {
                scratch.retained[index] = true;
            }
            partition.count += 1;
            let start = scratch.values.len();
            scratch.values.extend_from_slice(values);
            scratch.rows.push(WindowRow {
                key,
                slot: 0,
                survivor,
                template,
                values: start..scratch.values.len(),
                same_hash,
            });
        }

        for (index, slot) in self.slots.iter().enumerate().rev() {
            if !scratch.retained[index] {
                scratch.partitions[slot.template].free.push(index);
                if slot.current_key.is_some() {
                    retiring.push(index);
                }
            }
        }
        retiring.reverse();
        let mut next_slot = resident;
        for row in &mut scratch.rows {
            let index = row.survivor.unwrap_or_else(|| {
                scratch.partitions[row.template]
                    .free
                    .pop()
                    .unwrap_or_else(|| {
                        let fresh = next_slot;
                        next_slot += 1;
                        fresh
                    })
            });
            if index < resident {
                self.validate_values(
                    store,
                    &self.slots[index],
                    &scratch.values[row.values.clone()],
                )?;
                scratch.retained[index] = true;
            }
            row.slot = index;
        }
        parked.extend(
            scratch
                .retained
                .iter()
                .enumerate()
                .filter_map(|(index, &assigned)| (!assigned).then_some(index)),
        );
        store
            .prepare_mount(MountToken::default(), |store| {
                for row in &scratch.rows {
                    let values = &scratch.values[row.values.clone()];
                    if let Some(slot) = self.slots.get(row.slot) {
                        if row.survivor.is_none() {
                            slot.write(store, values);
                        } else if authoritative {
                            write_fields(store, &slot.fields, values);
                        }
                    }
                }
                for &index in parked.iter() {
                    self.slots[index].write(store, &[]);
                }
                Ok(())
            })
            .map_err(BlueprintError::from)?;
        let mut scopes = 0;
        let mut overlays = 0usize;
        let mut closing = SmallVec::<[NodeId; 4]>::new();
        for row in scratch.rows.drain(..) {
            let WindowRow {
                key,
                slot: index,
                survivor,
                template,
                values,
                ..
            } = row;
            let values = &scratch.values[values];
            let rebind = survivor.is_none();
            let change = if index < resident {
                let slot = &self.slots[index];
                let update = if rebind {
                    PoolSlotUpdate::Rebind
                } else if slot
                    .fields
                    .iter()
                    .any(|&path| store.staged_path_changed(path))
                {
                    PoolSlotUpdate::FieldsChanged
                } else {
                    PoolSlotUpdate::Refresh
                };
                let mut plan = slot.mount.prepare_pool_update(tree, store, update)?;
                let (openings, releases) =
                    plan.parent_overlay_changes(&slot.mount, tree, store, rebind);
                overlays = overlays.saturating_add(openings);
                closing.extend_from_slice(releases);
                SlotChange::Existing {
                    key,
                    index,
                    rebind,
                    plan,
                }
            } else {
                let spec = &self.templates[template];
                let surface = self
                    .surface
                    .unwrap_or_else(|| presenting_surface(tree, container));
                let mount = MountedBlueprint::init_pool_slot(
                    tree,
                    store,
                    Arc::clone(&self.module),
                    &spec.name,
                    surface,
                    &self.themes,
                )?;
                let mut seed = InitialRowSeed::new(&spec.fields, values);
                let plan = mount.prepare_pool_slot(
                    tree,
                    store,
                    (Some(container), None),
                    &mut seed,
                    &self.contract,
                )?;
                scopes += plan.new_theme_scopes();
                overlays = overlays.saturating_add(plan.new_parent_overlays());
                SlotChange::New(Box::new(NewPoolSlot {
                    key: Some(key),
                    template,
                    mount,
                    plan,
                }))
            };
            changes.push(change);
        }
        store.admit_overlay_growth(
            tree,
            container,
            overlays,
            retiring.iter().map(|&index| self.slots[index].mount.root()),
            &closing,
        )?;
        store.admit_row_theme_growth(tree, container, scopes)?;
        self.stage_owner(tree, store, owner)?;
        Ok((owner, batch))
    }

    /// Installs a resident window in the publication that staged it.
    #[doc(hidden)]
    pub fn publish_window(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: PreparedRowWindow<K>,
    ) {
        if let Err(error) = self.try_publish_window(tree, store, prepared) {
            store.record_row_publication_error(error.into());
        }
    }

    fn validate_window(
        &self,
        tree: &UiTree,
        store: &DataStore,
        prepared: &PreparedRowWindow<K>,
    ) -> Result<(), VirtualRowPoolError> {
        if store.publication_stage()
            != Some((prepared.batch, PublicationStage::PhaseBAtomicPublish))
        {
            return Err(VirtualRowPoolError::PublicationStage);
        }
        let owner = prepared.owner;
        if (tree.id(), store.id(), self.id) != (owner.tree, owner.store, prepared.pool) {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        self.check_owner(tree, store, owner)
    }

    /// Installs an admitted resident window and propagates publication errors.
    #[doc(hidden)]
    pub fn try_publish_window(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mut prepared: PreparedRowWindow<K>,
    ) -> Result<(), VirtualRowPoolError> {
        let result = self
            .validate_window(tree, store, &prepared)
            .and_then(|()| self.publish_staged_window((tree, store), &mut prepared));
        self.recycle_window_changes(prepared.changes);
        result
    }

    fn recycle_window_changes(&mut self, mut changes: WindowChanges<K>) {
        if changes.slots.capacity() >= self.window_changes.slots.capacity()
            && changes.retiring.capacity() >= self.window_changes.retiring.capacity()
            && changes.parked.capacity() >= self.window_changes.parked.capacity()
        {
            changes.slots.clear();
            changes.retiring.clear();
            changes.parked.clear();
            self.window_changes = changes;
        }
    }

    fn publish_staged_window(
        &mut self,
        (tree, store): (&mut UiTree, &mut DataStore),
        prepared: &mut PreparedRowWindow<K>,
    ) -> Result<(), VirtualRowPoolError> {
        let PreparedRowWindow {
            owner,
            batch: _,
            pool: _,
            changes:
                WindowChanges {
                    slots: changes,
                    retiring,
                    parked,
                },
        } = prepared;
        let container = owner.container;
        self.owner = Some(*owner);
        for &index in retiring.iter() {
            let slot = &mut self.slots[index];
            // Keep host-configured focus constraints through parking and occupant retirement.
            slot.focus_policies = slot
                .mount
                .mounted_bundle()
                .map_or_else(BTreeMap::new, |mount| mount.row_focus_policies(tree));
            slot.mount.suspend_pool_slot(tree, store);
        }
        tree.reset_interactive_subtrees(
            retiring.iter().map(|&index| self.slots[index].mount.root()),
        );
        store.retire_pooled_edits(
            tree,
            retiring
                .iter()
                .flat_map(|&index| self.slots[index].defaults.iter().map(|(path, _)| *path)),
        );
        for &index in retiring.iter() {
            let slot = &mut self.slots[index];
            let root = slot.mount.root();
            slot.epoch = tree
                .retire_reset_occupant(root)
                .ok_or(VirtualRowPoolError::Detached)?;
            if let Some(key) = slot.current_key.take() {
                self.live.remove(&key);
            }
            slot.mount.record_session_reset(store);
        }

        self.window_scratch.ordered.clear();
        for change in changes.drain(..) {
            let index = match change {
                SlotChange::New(slot) => self.publish_new_slot(tree, store, container, *slot)?,
                SlotChange::Existing {
                    key,
                    index,
                    rebind,
                    plan,
                } => {
                    let slot = &mut self.slots[index];
                    if rebind {
                        set_visible(tree, slot.mount.root(), true)?;
                        slot.mount.rebase_pool_effects(tree, store);
                    }
                    slot.mount.publish_pool_slot(tree, store, plan)?;
                    if rebind {
                        if let Some(mount) = slot.mount.mounted_bundle() {
                            mount.restore_row_focus_policies(tree, store, &slot.focus_policies);
                        }
                        slot.focus_policies.clear();
                        self.live.insert(key.clone(), index);
                        slot.current_key = Some(key);
                    }
                    index
                }
            };
            self.window_scratch.ordered.push(index);
        }
        for &index in parked.iter() {
            let slot = &self.slots[index];
            set_visible(tree, slot.mount.root(), false)?;
        }
        self.reorder_resident_slots(tree, container, parked.iter().copied())
    }

    fn reorder_resident_slots(
        &mut self,
        tree: &mut UiTree,
        container: NodeId,
        parked: impl IntoIterator<Item = usize>,
    ) -> Result<(), VirtualRowPoolError> {
        let mut ordered = self.window_scratch.ordered.iter().copied().chain(parked);
        self.window_scratch.child_order.clear();
        self.window_scratch
            .child_order
            .extend(tree.children(container).iter().map(|&child| {
                if self.roots.contains_key(&child) {
                    ordered
                        .next()
                        .map_or(child, |index| self.slots[index].mount.root())
                } else {
                    child
                }
            }));
        tree.reorder_children(container, &self.window_scratch.child_order)?;
        Ok(())
    }

    /// Stages the initial slots for a new pool in the current parent publication.
    /// `container_anchor` is the target container or its nearest retained ancestor.
    /// A row with no key is prebuilt and parked. The optional alternate value is
    /// used only when a supplied field cannot be stored in the declared field domain.
    #[doc(hidden)]
    pub fn prepare_initial_window<'values>(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container_anchor: NodeId,
        (themes, rtl): (ThemeStack, bool),
        rows: impl IntoIterator<
            Item = (
                Option<K>,
                &'values [UiValue],
                Option<(usize, &'values UiValue)>,
            ),
        >,
        mut validate: impl FnMut(&mut DataStore, RowTemplateCandidate<'_>) -> Result<(), BlueprintError>,
    ) -> Result<PreparedRowPoolMount<K>, VirtualRowPoolError> {
        let Some((batch, PublicationStage::PhaseAStaging)) = store.publication_stage() else {
            return Err(VirtualRowPoolError::PublicationStage);
        };
        let surface = self
            .surface
            .filter(|&surface| tree.kind(surface).is_some())
            .ok_or(VirtualRowPoolError::Detached)?;
        if self.owner.is_some() || !self.slots.is_empty() {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        let mut prepared = PreparedRowPoolMount {
            owner: (tree.id(), store.id()),
            batch,
            pool: self.id,
            themes,
            slots: Vec::new(),
            used_fallback: false,
        };
        let mut keys = FxHashSet::default();
        let mut scopes = 0;
        let template = &self.templates[0];
        for (key, values, fallback) in rows {
            if prepared.slots.len() == template.capacity {
                return Err(VirtualRowPoolError::Capacity(template.capacity));
            }
            if key.as_ref().is_some_and(|key| !keys.insert(key.clone())) {
                return Err(VirtualRowPoolError::DuplicateKey);
            }
            if values.len() != template.fields.len() {
                return Err(VirtualRowPoolError::ValueCount(template.fields.len()));
            }
            let mount = MountedBlueprint::init_pool_slot(
                tree,
                store,
                Arc::clone(&self.module),
                &template.name,
                surface,
                &prepared.themes,
            )?;
            let mut seed = InitialRowSeed::new(&template.fields, values);
            seed.fallback = fallback;
            let plan = mount.prepare_pool_slot(
                tree,
                store,
                (None, Some(rtl)),
                &mut seed,
                &self.contract,
            )?;
            validate(store, plan.row_template())?;
            prepared.used_fallback |= seed.used_fallback;
            scopes += plan.new_theme_scopes();
            prepared.slots.push(NewPoolSlot {
                key,
                template: 0,
                mount,
                plan,
            });
        }
        store.admit_row_theme_growth(tree, container_anchor, scopes)?;
        let anchor = tree
            .occupant_id(container_anchor)
            .ok_or(VirtualRowPoolError::Detached)?;
        store.stage_row_owners(anchor, []);
        Ok(prepared)
    }

    /// Credits resident slots that will be removed by the admitted parent change.
    #[doc(hidden)]
    pub fn stage_retirement(&self, tree: &UiTree, store: &mut DataStore) {
        for slot in &self.slots {
            slot.mount.stage_pool_retirement(tree, store);
        }
    }

    /// Installs a fresh window as part of the publication that admitted it.
    #[doc(hidden)]
    pub fn publish_initial_window(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        prepared: PreparedRowPoolMount<K>,
    ) {
        if let Err(error) = self.try_publish_initial_window(tree, store, container, prepared) {
            store.record_row_publication_error(error.into());
        }
    }

    /// Installs an admitted fresh window and propagates publication errors.
    #[doc(hidden)]
    pub fn try_publish_initial_window(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        prepared: PreparedRowPoolMount<K>,
    ) -> Result<(), VirtualRowPoolError> {
        if store.publication_stage()
            != Some((prepared.batch, PublicationStage::PhaseBAtomicPublish))
        {
            return Err(VirtualRowPoolError::PublicationStage);
        }
        if prepared.owner != (tree.id(), store.id())
            || prepared.pool != self.id
            || self.owner.is_some()
            || !self.slots.is_empty()
        {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        if tree.kind(container).is_none() {
            return Err(VirtualRowPoolError::Detached);
        }
        self.owner = Some(Owner {
            tree: tree.id(),
            store: store.id(),
            container,
        });
        self.themes = prepared.themes;
        for slot in prepared.slots {
            self.publish_new_slot(tree, store, container, slot)?;
        }
        Ok(())
    }

    fn publish_new_slot(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        container: NodeId,
        slot: NewPoolSlot<K>,
    ) -> Result<usize, VirtualRowPoolError> {
        let NewPoolSlot {
            key,
            template,
            mut mount,
            plan,
        } = slot;
        let (fields, defaults) =
            mount.publish_new_pool_slot(tree, store, (container, key.is_some()), plan)?;
        let root = mount.root();
        tree.set_root_sizing(root, RootSizing::IntrinsicCrossFill { axis: self.axis })?;
        let epoch = tree
            .occupant_epoch(root)
            .ok_or(VirtualRowPoolError::Detached)?;
        let index = self.slots.len();
        if let Some(key) = &key {
            self.live.insert(key.clone(), index);
        } else {
            mount.suspend_pool_slot(tree, store);
            set_visible(tree, root, false)?;
        }
        self.roots.insert(root, index);
        self.slots.push(Slot {
            mount,
            fields,
            defaults,
            focus_policies: BTreeMap::new(),
            current_key: key,
            template,
            epoch,
        });
        Ok(index)
    }

    /// Updates resident mounts for a compatible module without recycling any keys.
    /// Incompatible modules require a new pool.
    pub fn reload_module(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        module: Arc<CompiledModule>,
    ) -> Result<(), VirtualRowPoolError> {
        if Arc::ptr_eq(&module, &self.module) {
            return self
                .owner
                .map_or(Ok(()), |owner| self.check_owner(tree, store, owner));
        }
        self.reload_with_themes(tree, store, module, self.themes.clone())
    }

    fn reload_with_themes(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        module: Arc<CompiledModule>,
        themes: ThemeStack,
    ) -> Result<(), VirtualRowPoolError> {
        let mut store = store.begin_publication().map_err(BlueprintError::from)?;
        let prepared = self
            .prepare_module_reload_with_themes(tree, &mut store, module, themes)
            .and_then(|prepared| prepared.ok_or(VirtualRowPoolError::IncompatibleTemplate))
            .and_then(|prepared| {
                store
                    .validate_gpu_reservations()
                    .map_err(BlueprintError::from)?;
                Ok(prepared)
            });
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                store.reject_publication(tree);
                return Err(error);
            }
        };
        store.start_projection(prepared.closing_layers());
        if let Err(error) = self.try_publish_module_reload(tree, &mut store, prepared) {
            store.reject_publication(tree);
            return Err(error);
        }
        store.commit_publication_inputs();
        store.finish_publication(tree);
        drop(store);
        tree.flush_observer_invalidations();
        Ok(())
    }

    /// Stages resident row candidates and inherited themes in the active parent publication.
    /// Returns `None` for a source change found incompatible before staging. An error
    /// rejects the parent publication, which may already contain journaled row changes.
    #[doc(hidden)]
    pub fn prepare_module_reload(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        module: Arc<CompiledModule>,
    ) -> Result<Option<PreparedRowPoolReload>, VirtualRowPoolError> {
        self.prepare_module_reload_with_themes(tree, store, module, self.themes.clone())
    }

    #[doc(hidden)]
    pub fn prepare_module_reload_with_themes(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        module: Arc<CompiledModule>,
        themes: ThemeStack,
    ) -> Result<Option<PreparedRowPoolReload>, VirtualRowPoolError> {
        let Some((batch, PublicationStage::PhaseAStaging)) = store.publication_stage() else {
            return Err(VirtualRowPoolError::PublicationStage);
        };
        if let Some(owner) = self.owner {
            self.check_owner(tree, store, owner)?;
        }
        let contract = self.contract.tightened(&module)?;
        let slots = if Arc::ptr_eq(&module, &self.module) {
            if self.has_theme_overrides(store, &themes) {
                Vec::new()
            } else {
                self.slots
                    .iter()
                    .map(|slot| slot.mount.prepare_pool_themes(tree, store, &themes))
                    .collect::<Result<_, _>>()?
            }
        } else {
            if self
                .templates
                .iter()
                .any(|template| !module.is_row_pool_template(&template.name))
            {
                return Ok(None);
            }
            let same_initializers = self.contract == contract
                && self.module.bundle_bindings == module.bundle_bindings
                && self
                    .module
                    .fretb_bytes()
                    .zip(module.fretb_bytes())
                    .is_some_and(|(old, new)| old == new);
            self.slots
                .iter()
                .map(|slot| {
                    slot.mount
                        .prepare_pool_reload(
                            tree,
                            store,
                            &module,
                            (&contract, same_initializers),
                            &themes,
                            RetainedRowLayout {
                                names: &self.templates[slot.template].fields,
                                fields: &slot.fields,
                                defaults: &slot.defaults,
                            },
                        )
                        .map(Some)
                })
                .collect::<Result<_, _>>()?
        };
        if let Some(owner) = self.owner {
            self.stage_owner(tree, store, owner)?;
        }
        Ok(Some(PreparedRowPoolReload {
            batch,
            pool: self.id,
            tree: tree.id(),
            module,
            contract,
            themes,
            slots,
        }))
    }

    /// Stages dirty resident bindings even when the pool's source and window stay stable.
    #[doc(hidden)]
    pub fn prepare_resident_flush(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<Option<PreparedRowPoolReload>, VirtualRowPoolError> {
        let Some((batch, PublicationStage::PhaseAStaging)) = store.publication_stage() else {
            return Err(VirtualRowPoolError::PublicationStage);
        };
        let dirty: SmallVec<[usize; 8]> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                (slot.current_key.is_some() && slot.mount.pool_has_pending_projection(tree, store))
                    .then_some(index)
            })
            .collect();
        if dirty.is_empty() {
            return Ok(None);
        }
        if let Some(owner) = self.owner {
            self.check_owner(tree, store, owner)?;
        }
        let mut slots: Vec<_> = (0..self.slots.len()).map(|_| None).collect();
        for index in dirty {
            slots[index] = Some(self.slots[index].mount.prepare_pool_update(
                tree,
                store,
                PoolSlotUpdate::Refresh,
            )?);
        }
        if let Some(owner) = self.owner {
            self.stage_owner(tree, store, owner)?;
        }
        Ok(Some(PreparedRowPoolReload {
            batch,
            pool: self.id,
            tree: tree.id(),
            module: Arc::clone(&self.module),
            contract: self.contract.clone(),
            themes: self.themes.clone(),
            slots,
        }))
    }

    /// Installs a plan in Phase B of the same publication that staged it.
    #[doc(hidden)]
    pub fn publish_module_reload(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: PreparedRowPoolReload,
    ) {
        if let Err(error) = self.try_publish_module_reload(tree, store, prepared) {
            store.record_row_publication_error(error.into());
        }
    }

    /// Installs an admitted module reload and propagates publication errors.
    #[doc(hidden)]
    pub fn try_publish_module_reload(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: PreparedRowPoolReload,
    ) -> Result<(), VirtualRowPoolError> {
        if store.publication_stage()
            != Some((prepared.batch, PublicationStage::PhaseBAtomicPublish))
        {
            return Err(VirtualRowPoolError::PublicationStage);
        }
        if prepared.pool != self.id || prepared.tree != tree.id() {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        if let Some(owner) = self.owner {
            self.check_owner(tree, store, owner)?;
        }
        for (slot, plan) in self.slots.iter_mut().zip(prepared.slots) {
            slot.mount.publish_pool_themes(
                tree,
                store,
                (&prepared.module, &prepared.themes),
                plan,
            )?;
            if slot.current_key.is_none() {
                slot.mount.suspend_pool_slot(tree, store);
            }
        }
        self.module = prepared.module;
        self.contract = prepared.contract;
        self.themes = prepared.themes;
        Ok(())
    }

    /// Applies retained configuration changes produced by controllers during Phase B.
    #[doc(hidden)]
    pub fn flush_admitted_selectors(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        for slot in &mut self.slots {
            if slot.current_key.is_some() && slot.mount.pool_has_pending_projection(tree, store) {
                slot.mount.flush_pool_projections(tree, store);
            }
        }
    }

    fn stage_owner(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        owner: Owner,
    ) -> Result<(), VirtualRowPoolError> {
        let anchor = tree
            .occupant_id(owner.container)
            .ok_or(VirtualRowPoolError::Detached)?;
        store.stage_row_owners(
            anchor,
            self.slots.iter().map(|slot| {
                (
                    OccupantId {
                        tree: owner.tree,
                        node: slot.mount.root(),
                        epoch: slot.epoch,
                    },
                    slot.mount.token,
                )
            }),
        );
        Ok(())
    }

    fn check_owner(
        &self,
        tree: &UiTree,
        store: &DataStore,
        owner: Owner,
    ) -> Result<(), VirtualRowPoolError> {
        self.check_slots(tree, store, owner, 0..self.slots.len())
    }

    /// Cumulative slot inspections, including rejected attempts.
    pub fn slot_validations(&self) -> usize {
        self.validations.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn check_slots(
        &self,
        tree: &UiTree,
        store: &DataStore,
        owner: Owner,
        indices: std::ops::Range<usize>,
    ) -> Result<(), VirtualRowPoolError> {
        if owner.tree != tree.id()
            || owner.store != store.id()
            || self.owner.is_some_and(|current| current != owner)
        {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        if tree.kind(owner.container).is_none() {
            return Err(VirtualRowPoolError::Detached);
        }
        for index in indices {
            self.validations
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if !self.slot_is_attached(tree, self.token(index), owner.container) {
                return Err(VirtualRowPoolError::Detached);
            }
            self.slots[index]
                .mount
                .ensure_mounted(store)
                .map_err(BlueprintError::from)?;
        }
        Ok(())
    }

    fn validate_values(
        &self,
        store: &DataStore,
        slot: &Slot<K>,
        values: &[UiValue],
    ) -> Result<(), VirtualRowPoolError> {
        let paths = &slot.fields;
        if values.len() != paths.len() {
            return Err(VirtualRowPoolError::ValueCount(paths.len()));
        }
        let fields = &self.templates[slot.template].fields;
        for ((&path, value), name) in paths.iter().zip(values).zip(fields) {
            if !slot.mount.accepts_pool_field(store, path, name, value) {
                return Err(VirtualRowPoolError::InvalidValue(name.clone()));
            }
        }
        Ok(())
    }

    /// Projects pending data and semantic changes for the live window as one publication.
    pub fn flush(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), VirtualRowPoolError> {
        self.flush_slots(tree, store, 0..self.slots.len(), None)
    }

    /// Publishes only the specified live row. Other pending rows stay pending.
    pub fn flush_row(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        key: &K,
    ) -> Result<(), VirtualRowPoolError> {
        let index = *self.live.get(key).ok_or(VirtualRowPoolError::Detached)?;
        self.flush_slots(tree, store, index..index + 1, None)
    }

    /// Stage a field and its projection together so a failed admission also rejects the write.
    pub fn publish_row_field(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        key: &K,
        field: usize,
        value: UiValue,
    ) -> Result<(), VirtualRowPoolError> {
        let index = *self.live.get(key).ok_or(VirtualRowPoolError::Detached)?;
        let slot = &self.slots[index];
        let path = *slot
            .fields
            .get(field)
            .ok_or(VirtualRowPoolError::ValueCount(slot.fields.len()))?;
        let name = &self.templates[slot.template].fields[field];
        if !slot.mount.accepts_pool_field(store, path, name, &value) {
            return Err(VirtualRowPoolError::InvalidValue(name.clone()));
        }
        self.flush_slots(tree, store, index..index + 1, Some((path, value)))
    }

    fn flush_slots(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        indices: std::ops::Range<usize>,
        write: Option<(PathId, UiValue)>,
    ) -> Result<(), VirtualRowPoolError> {
        if let Some(owner) = self.owner {
            self.check_slots(tree, store, owner, indices.clone())?;
        }
        if self.live.is_empty() {
            return Ok(());
        }
        let mut store = store.begin_publication().map_err(BlueprintError::from)?;
        self.flush_plans.clear();
        let writing = write.is_some();
        if let Some((path, value)) = write
            && let Err(error) = store.prepare_mount(MountToken::default(), |store| {
                let _ = store.set(path, value);
                Ok(())
            })
        {
            store.reject_publication(tree);
            return Err(BlueprintError::from(error).into());
        }
        let prepared = indices
            .map(|i| (i, &self.slots[i]))
            .filter(|(_, slot)| slot.current_key.is_some())
            .try_for_each(|(index, slot)| {
                if !writing && !slot.mount.pool_needs_frame_projection(tree, &store) {
                    return Ok(());
                }
                let mut plan = slot.mount.prepare_pool_update(
                    tree,
                    &mut store,
                    if writing {
                        PoolSlotUpdate::FieldsChanged
                    } else {
                        PoolSlotUpdate::Refresh
                    },
                )?;
                if writing && let Some(owner) = self.owner {
                    let (openings, closing) =
                        plan.parent_overlay_changes(&slot.mount, tree, &store, false);
                    if openings != 0 || !closing.is_empty() {
                        store.admit_overlay_growth(
                            tree,
                            owner.container,
                            openings,
                            std::iter::empty(),
                            closing,
                        )?;
                    }
                }
                self.flush_plans.push((index, plan));
                Ok::<_, VirtualRowPoolError>(())
            })
            .and_then(|()| {
                store
                    .validate_gpu_reservations()
                    .map_err(|error| BlueprintError::from(error).into())
            });
        if let Err(error) = prepared {
            self.flush_plans.clear();
            store.reject_publication(tree);
            return Err(error);
        }
        let plans = self.flush_plans.drain(..);
        store.start_projection(
            plans
                .as_slice()
                .iter()
                .flat_map(|(_, plan)| plan.closing_layers())
                .copied(),
        );
        if writing {
            store.release_reserved_overlays(tree);
        }
        for (index, plan) in plans {
            if let Err(error) = self.slots[index]
                .mount
                .publish_pool_slot(tree, &mut store, plan)
            {
                store.reject_publication(tree);
                return Err(error);
            }
        }
        store.commit_publication_inputs();
        if let Some(owner) = self.owner {
            store.settle_focus_requests(tree, Some(tree.interaction_root(owner.container)));
        }
        store.finish_publication(tree);
        drop(store);
        tree.flush_observer_invalidations();
        Ok(())
    }

    /// Removes retained rows and releases the paths owned by this pool.
    pub fn unmount(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), VirtualRowPoolError> {
        if self
            .owner
            .is_some_and(|owner| owner.tree != tree.id() || owner.store != store.id())
        {
            return Err(VirtualRowPoolError::ForeignOwner);
        }
        for mut slot in self.slots.drain(..) {
            slot.mount.unmount(tree, store);
        }
        self.owner = None;
        self.roots.clear();
        self.live.clear();
        self.id = next_id();
        Ok(())
    }

    fn token(&self, index: usize) -> SlotToken {
        let slot = &self.slots[index];
        SlotToken {
            slot: SlotId {
                pool: self.id,
                index,
            },
            generation: slot.epoch,
            tree: slot.mount.tree_id(),
            root: slot.mount.root(),
        }
    }

    fn slot_is_attached(&self, tree: &UiTree, token: SlotToken, container: NodeId) -> bool {
        token.occupant().is_live_in(tree)
            && tree.parent(token.root) == Some(container)
            && tree
                .kind(self.slots[token.slot.index].mount.presenting_surface())
                .is_some()
    }

    fn guarded_slot(&self, tree: &UiTree, store: &DataStore, token: SlotToken) -> Option<&Slot<K>> {
        if !self.accepts_slot_token_in(tree, token) {
            return None;
        }
        let slot = &self.slots[token.slot.index];
        slot.mount.ensure_mounted(store).ok()?;
        Some(slot)
    }
}

fn presenting_surface(tree: &UiTree, container: NodeId) -> NodeId {
    let mut surface = container;
    for node in successors(Some(container), |&id| tree.parent(id)) {
        if let Some(root) = tree.layer_surface(node) {
            return root;
        }
        surface = node;
    }
    surface
}

fn write_fields(store: &mut DataStore, fields: &[PathId], values: &[UiValue]) -> bool {
    let mut changed = false;
    for (&path, value) in fields.iter().zip(values) {
        changed |= store.set(path, value.clone());
    }
    changed
}

impl<K> Slot<K> {
    fn owns_path(&self, path: PathId) -> bool {
        self.defaults
            .binary_search_by_key(&path.0, |(owned, _)| owned.0)
            .is_ok()
    }

    fn write(&self, store: &mut DataStore, values: &[UiValue]) {
        for (path, default) in &self.defaults {
            let value = self
                .fields
                .iter()
                .zip(values)
                .rev()
                .find_map(|(field, value)| (field == path).then_some(value));
            if let Some(value) = value {
                let _ = store.set(*path, value.clone());
            } else {
                store.restore_pooled_default(*path, default.clone());
            }
        }
    }
}

fn set_visible(tree: &mut UiTree, root: NodeId, visible: bool) -> Result<(), TreeError> {
    tree.node_mut(root)?.edit_style(|style| {
        style.display = if visible {
            Display::Flex
        } else {
            Display::None
        }
    })
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use fret_core::{NodeKind, NodeStyle};

    #[test]
    fn warm_large_resident_order_is_allocation_free() {
        let module = crate::parse_blueprint("@fret(1)\nexport component Row() { frame }")
            .unwrap()
            .compile(&[])
            .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let count = 128;
        let mut pool = VirtualRowPool::new(module, "Row", count, [] as [&str; 0]);
        pool.reconcile(
            &mut tree,
            &mut store,
            root,
            (0..count).map(|key| (key, [].as_slice())),
        )
        .unwrap();
        let initial = tree.children(root).to_vec();
        pool.window_scratch.ordered.clear();
        pool.window_scratch.ordered.extend((0..count).rev());
        pool.reorder_resident_slots(&mut tree, root, []).unwrap();
        let allocations = allocation_counter::measure(|| {
            for step in 0..count {
                pool.window_scratch.ordered.rotate_left(1);
                pool.reorder_resident_slots(&mut tree, root, []).unwrap();
                let expected = initial[count - 1 - (step + 1) % count];
                assert_eq!(tree.children(root)[0], expected);
            }
        });
        assert_eq!(allocations.bytes_total, 0);
    }

    #[test]
    fn occupant_retirement_between_staging_and_publication_rejects_the_entire_batch() {
        use crate::patch::{MountOptions, MountPublication, ResidentMountCandidate};
        use fret_core::{ChangeSource, EventKind};

        struct Resident {
            owner: crate::InstanceId,
            container: NodeId,
            pool: VirtualRowPool<u32>,
            row: NodeId,
            field: PathId,
            retired: bool,
        }
        impl MountPublication for Resident {
            fn has_resident_mounts(&self, mount: &MountedBlueprint, _: bool) -> bool {
                mount.root_instance() == self.owner
            }
            fn prepare_resident_mounts(
                &mut self,
                tree: &mut UiTree,
                store: &mut DataStore,
                _: &MountedBlueprint,
                _: &ResidentMountCandidate<'_>,
            ) -> Result<SmallVec<[NodeId; 4]>, BlueprintError> {
                // Admission runs again after the first staging pass changes the field.
                let converged = store.get(self.field) == Some(&2.into());
                let plan = self.pool.prepare_window(
                    tree,
                    store,
                    self.container,
                    [(2, &[2.into()][..])],
                    false,
                )?;
                assert_eq!(store.get(self.field), Some(&2.into()));
                if converged {
                    assert!(tree.retire_occupant(self.row).is_some());
                    self.retired = true;
                }
                Ok(plan.closing_layers().collect())
            }
            fn try_publish_resident_mounts(
                &mut self,
                _: &mut UiTree,
                _: &mut DataStore,
                _: &MountedBlueprint,
            ) -> Result<(), BlueprintError> {
                panic!("row owner validation must precede mount projection");
            }
        }

        let module = crate::parse_blueprint(
            r#"@fret(1)
extern readonly peer_value: Int
export component Peer() { text &label(f"{peer_value}") }
export component Main() { col &rows }
export component Row() {
    state field: Int = 0
    text &label(f"{field}")
}
"#,
        )
        .unwrap()
        .compile(&[])
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let peer_value = store.path("peer_value");
        assert!(store.set(peer_value, 10.into()));
        let mut peer = module
            .mount(&mut tree, &mut store, "Peer", MountOptions::default())
            .unwrap();
        let mut owner = module
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap();
        let container = owner.named_node("rows").unwrap();
        let mut pool = VirtualRowPool::new(module, "Row", 1, ["field"]);
        pool.reconcile(&mut tree, &mut store, container, [(1, &[1.into()][..])])
            .unwrap();
        let row = pool.row_mount(&1).unwrap().root();
        let label = pool.row_mount(&1).unwrap().named_node("label").unwrap();
        let field = pool.row_field_paths(&1).unwrap()[0];
        let mut resident = Resident {
            owner: owner.root_instance(),
            container,
            pool,
            row,
            field,
            retired: false,
        };
        let peer_label = peer.named_node("label").unwrap();
        tree.set_click_action(peer_label, Some(fret_core::ActionId(7)));
        assert!(tree.trigger(peer_label, &EventKind::Click, ChangeSource::Mouse));
        assert_eq!(tree.pending_actions().len(), 1);
        let ingress = store.enable_ingress();
        ingress.submit(peer_value, 20.into());

        let error = store
            .publish_mounts_with(
                &mut tree,
                [&mut peer, &mut owner],
                None,
                true,
                &mut resident,
            )
            .unwrap_err();
        assert!(resident.retired);
        assert!(error.to_string().contains("removed or detached"), "{error}");
        assert!(store.publication_stage().is_none());
        assert_eq!(store.get(field), Some(&1.into()));
        assert_eq!(store.get(peer_value), Some(&10.into()));
        assert_eq!(tree.text_content(label).unwrap().as_str(), "1");
        assert_eq!(tree.text_content(peer_label).unwrap().as_str(), "10");
        assert!(resident.pool.row_mount(&2).is_none());
        assert!(!ingress.is_empty());
        assert_eq!(tree.pending_actions().len(), 1);
    }

    #[test]
    fn staged_windows_share_the_parent_overlay_quota() {
        let module = crate::parse_blueprint(
            r#"@fret(1)
component Row() {
    col {
        frame &panel @portal_host(modal: .local, space: .local, clip: .panel)
        text("layer") @portal(to: &panel)
    }
}
"#,
        )
        .unwrap()
        .compile(&[])
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let parent = tree.spawn(NodeKind::Box, NodeStyle::default());
        let [first, second] = std::array::from_fn(|_| {
            tree.spawn_child(parent, NodeKind::Box, NodeStyle::default())
                .unwrap()
        });
        let lifetime = Arc::new(());
        tree.set_mount_interaction_limits(parent, Arc::downgrade(&lifetime), 1, 0)
            .unwrap();
        let first_pool = VirtualRowPool::new(Arc::clone(&module), "Row", 1, [] as [&str; 0]);
        let mut second_pool = VirtualRowPool::new(module, "Row", 1, [] as [&str; 0]);
        let mut publication = store.begin_publication().unwrap();
        let plan = first_pool
            .prepare_window(&mut tree, &mut publication, first, [(1, &[][..])], false)
            .unwrap();
        assert!(matches!(
            second_pool.prepare_window(&mut tree, &mut publication, second, [(2, &[][..])], false),
            Err(VirtualRowPoolError::Tree(TreeError::MountOverlayLimit(1)))
        ));
        drop(plan);
        publication.reject_publication(&mut tree);
        drop(publication);
        assert_eq!(tree.len(), 3);
        assert!(tree.layers().paint_order().next().is_none());
        second_pool
            .reconcile(&mut tree, &mut store, second, [(2, &[][..])])
            .unwrap();
        assert_eq!(tree.layers().paint_order().count(), 1);
    }
}
