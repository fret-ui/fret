//! Shared expansion of a checked preorder template for new and retained trees.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

use fret_core::{CommitPolicy, NodeId, UiTree, semantics::SemanticsFlags};
use fret_loader::{
    NULLABLE_TYPE_BIT, OP_BRANCH_FALSE, OP_FIELD_OR_TUPLE_GET, OP_INDEX_LIST, OP_IS_PROVIDED,
    OP_LOAD_CONTEXT, OP_LOAD_EXTERN, OP_LOAD_PARAM, OP_LOAD_STATE, OP_PHI_MERGE, OP_SELECT,
    blake3_64,
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    ValueKey,
    patch::{
        AdmittedWindow, VirtualAdapterSnapshot, VirtualAdmission, VirtualItemKey, WindowBudget,
    },
    store::ValueField,
};

use super::rom::{NO_REF, Owner};
use super::{
    Binding, BundleError, DataStore, FretBundle, Guard, Instance, LiveBinding, MountLimitResource,
    MountedBundle, NodeDefaults, ParameterBinding, QUOTA, Retained, UiValue, WriteChannel,
    WriteTarget, rom, style, tree_error,
    virtual_window::{
        AdmittedItems, EditPin, EditPins, Occupant, WindowGeometry, admit_window, occupant_value,
    },
    vm,
};

pub(super) const MAX_SLOT_RELAY_DEPTH: usize = 64;
const MAX_SETTLE_PASSES: usize = 96;
const MAX_EXPANSION_DEPTH: usize = 256;

pub(super) struct VirtualSource {
    pub(super) name: SmolStr,
    pub(super) ty: u16,
    pub(super) handle: UiValue,
}

#[derive(Clone, Copy)]
pub(super) enum VirtualExtent {
    Static(vm::LengthValue<'static>),
    Dynamic {
        dag: u32,
        instance: usize,
        theme_parent: Option<usize>,
        cached: Option<vm::LengthValue<'static>>,
    },
}

pub(super) struct VirtualWindow {
    pub(super) budget: WindowBudget,
    pub(super) admitted: Arc<AdmittedWindow>,
    pub(super) item_ty: u16,
    pub(super) rows: Vec<VirtualRow>,
    pub(super) recycling_reserved: bool,
    pub(super) identity: SiteIdentity,
    pub(super) parent: Option<usize>,
    pub(super) extents: [Option<VirtualExtent>; 2],
    pub(super) geometry: WindowGeometry,
    pub(super) grid_placements: Option<Vec<super::virtual_window::Placement>>,
    pub(super) edit_pins: SmallVec<[EditPin; 1]>,
    pub(super) max_items: u64,
}

#[derive(Clone)]
pub(super) struct VirtualRow {
    pub(super) frames: Range<usize>,
    pub(super) nodes: Range<usize>,
    pub(super) occupant: Occupant,
    pub(super) lease: crate::patch::VirtualKeyLease,
    pub(super) public_geometry: bool,
}

pub(super) struct VirtualRowRoot {
    pub(super) adapter: SmolStr,
    pub(super) generation: u64,
    pub(super) frame: usize,
    pub(super) occupant: Occupant,
    pub(super) region: Option<crate::patch::VirtualRegion>,
}

pub(super) fn virtual_sources(
    bundle: &FretBundle,
    rom: &rom::Templates,
) -> Result<BTreeMap<u16, VirtualSource>, BundleError> {
    let mut sources = BTreeMap::new();
    for &id in &rom.globals {
        let owner = &rom.owners[&id];
        let record = &owner.records[0];
        if record.tag != rom::EXTERN {
            continue;
        }
        let Some(binding) = owner
            .refs(record)
            .find(|binding| bundle.string(binding.name) == Some("virtual_adapter"))
        else {
            continue;
        };
        let slot = binding.slot.ok_or(rom::INVALID)?;
        let ty = bundle.dag(binding.dag).ok_or(rom::INVALID)?.result_ty;
        if bundle.nominal_kind(ty) != Some(fret_loader::NominalTypeKind::Struct)
            || bundle.child_count(ty) != Some(2)
            || !bundle.child_type(ty, 0).is_some_and(|items| {
                bundle.nominal_kind(items) == Some(fret_loader::NominalTypeKind::List)
            })
            || bundle.child_type(ty, 1) != Some(fret_loader::TY_U64_ID)
        {
            return Err(rom::INVALID.into());
        }
        let name = bundle.string(owner.name).ok_or(rom::INVALID)?.into();
        let handle = UiValue::List([UiValue::empty_list(), UiValue::U64(u64::from(slot))].into());
        sources.insert(slot, VirtualSource { name, ty, handle });
    }
    Ok(sources)
}

/// Immutable inputs to a display node. No live occupant or published state
/// crosses from a verified row into a fresh one.
#[derive(Clone)]
pub(super) struct DisplayTemplate {
    pub(super) item_group: bool,
    pub(super) structural_branch: bool,
    pub(super) record: u32,
    pub(super) tag: SmolStr,
    pub(super) defaults: Arc<NodeDefaults>,
    pub(super) input_role: Option<SmolStr>,
    pub(super) props: Vec<super::Property>,
    pub(super) direct: style::DirectPlan,
    pub(super) initial: Option<Arc<style::InitialPlan>>,
    pub(super) features: super::dirty::Features,
}

pub(super) struct AdmittedNode {
    pub(super) id: NodeId,
    published: u16,
}

impl AdmittedNode {
    pub(super) fn install(self, node: &mut Retained) {
        node.node = self.id;
        node.features.set_admitted(self.published);
    }
}

impl DisplayTemplate {
    pub(super) fn instantiate(
        mut self,
        admitted: AdmittedNode,
        identity: SiteIdentity,
        instance: usize,
        parent: Option<usize>,
    ) -> Retained {
        self.features.set_admitted(admitted.published);
        Retained {
            record: self.record,
            tag: self.tag,
            defaults: self.defaults,
            input_role: self.input_role,
            features: self.features,
            initial: self.initial,
            props: self.props,
            direct: self.direct,
            node: admitted.id,
            identity,
            instance,
            parent,
            theme_parent: parent,
            wire: fret_loader::WireAttachment::ABSENT,
            wrapped_symbol: None,
            part_name: None,
            self_part: None,
            host_slot: None,
            host_container: false,
            registered_tag: None,
            positional: true,
            keyed_row: true,
            structural_branch: self.structural_branch,
            row_structural_branch: false,
            writebacks: Default::default(),
            local_hud_scale: 1.0,
            effective_hud_scale: 1.0,
            visual_sources: Vec::new(),
            gates: SmallVec::new(),
            theme_scope: None,
            themes: SmallVec::new(),
            theme_context: 0,
            parts: SmallVec::new(),
            portal_host: false,
            secret: false,
            visible: false,
            exiting: false,
            transform: false,
            gradient: false,
            material: false,
            text_reveal_mask: 0,
            media_mask: 0,
            authored_pseudo_mask: fret_core::PseudoState::empty(),
            authored_semantics_mask: 0,
            authored_display: None,
            projected_text_hash: None,
            motion: None,
            host_slot_style: None,
        }
    }
}

impl super::Property {
    fn linked(binding: Binding, instance: usize) -> Self {
        Self {
            capture: Default::default(),
            binding,
            instance,
            guards: SmallVec::new(),
            directive: None,
        }
    }
}

impl NodeDefaults {
    // Reload may need the staged kind (for example a resolved material).
    // Reparent survivors only after all identities have been resolved.
    pub(super) fn admit_node(
        &self,
        tree: &mut UiTree,
        retained: Option<NodeId>,
        kind: &super::NodeKind,
        initial: Option<&style::InitialPlan>,
        parent: Option<NodeId>,
        key: Option<&str>,
    ) -> Result<AdmittedNode, BundleError> {
        let mut published = 0;
        let node = if let Some(node) = retained {
            node
        } else {
            let (kind, style) = if let Some(seed) = initial.and_then(|plan| plan.spawn_values(kind))
            {
                published |= super::dirty::Features::SEEDED_STYLE;
                seed
            } else {
                (kind, &self.style)
            };
            // UiTree installs a foreground override at spawn. The first cascade
            // must own it even when the winning declaration is .inherit.
            if style.text_color != fret_render::Color::BLACK {
                published |=
                    super::dirty::Features::TYPOGRAPHY | super::dirty::Features::SEEDED_FOREGROUND;
            }
            let node = match parent {
                Some(parent) => tree
                    .spawn_child(parent, kind.clone(), style.clone())
                    .map_err(tree_error)?,
                None => tree.spawn(kind.clone(), style.clone()),
            };
            // Visual readers link before the first window projection. Expose the
            // editor here, leaving survivor configurations and sessions intact.
            if let Some(config) = self.editor {
                tree.set_text_input(node, Some(config));
            }
            if self.semantics.is_some() {
                tree.node_mut(node)
                    .map_err(tree_error)?
                    .set_semantics(self.semantics.clone())
                    .map_err(tree_error)?;
            }
            node
        };
        if tree.key(node) != key {
            let mut target = tree.node_mut(node).map_err(tree_error)?;
            match key {
                Some(key) => target.set_key(key),
                None => target.clear_key(),
            }
            .map_err(tree_error)?;
        }
        Ok(AdmittedNode {
            id: node,
            published,
        })
    }
}

pub(super) fn initial_theme_scope(
    tree: &mut UiTree,
    node: NodeId,
) -> Result<fret_core::runtime::ThemeScopeId, BundleError> {
    tree.mount_theme_scope(node, super::ThemeContextId(0), [0; 4])
        .ok_or_else(|| QUOTA.into())
}

/// Only local value actuals have a frame-independent winner. Spreads,
/// optional ports and writes must consult the actual caller each time.
struct PrimitiveRecord {
    props: Vec<super::Property>,
    body: Option<usize>,
    event_body: Option<usize>,
    direct: style::DirectPlan,
    initial: Option<Arc<style::InitialPlan>>,
    features: super::dirty::Features,
    key: Option<usize>,
}

struct Argument {
    slot: u16,
    name: SmolStr,
    default: Option<Binding>,
    mode: u16,
    actuals: SmallVec<[Actual; 1]>,
}

struct Build<'a> {
    primitives: FxHashMap<(u16, usize), Arc<PrimitiveRecord>>,
    calls: FxHashMap<(u16, usize), Arc<[Argument]>>,
    attachments: super::attachments::Cursor,
    mount: &'a mut MountedBundle,
    tree: &'a mut UiTree,
    store: &'a DataStore,
    defaults: BTreeMap<(u32, u16, Option<&'static str>), Arc<NodeDefaults>>,
    input_roles: &'a [(SmolStr, fret_core::SeatId)],
    branches: Vec<Branch>,
    loop_dags: Vec<LoopRead>,
    scopes: Vec<StructureScope>,
    expansions: Vec<Expansion>,
    ports: BTreeMap<(usize, u16), super::ports::Read>,
    controller_scopes: BTreeMap<usize, usize>,
    slot_theme_roots: BTreeMap<usize, SlotThemeRoot>,
    public_parts: BTreeMap<(usize, u32), SmallVec<[usize; 1]>>,
    settled_branches: BTreeMap<(u64, usize), u32>,
    edit_pins: Option<&'a EditPins>,
    mode: super::reload::ReconcileMode,
    defer_children: Option<&'a super::reload::DeferChildren<'a>>,
    prior_state: Option<&'a super::reload::PriorState<'a>>,
    prior_layout: Option<(&'a super::reload::PriorState<'a>, &'a UiTree)>,
    entering: Option<&'a [(usize, u32)]>,
    deferred_admission: bool,
    deferred_nodes: usize,
    deferred_frames: usize,
    defer_display: bool,
    cold_display: bool,
    scoped: bool,
    non_isolated: bool,
    seeded_entry: bool,
}

#[derive(Clone, Copy)]
pub(super) struct LoopRead {
    pub(super) instance: usize,
    pub(super) theme_parent: Option<usize>,
    pub(super) dag: u32,
    pub(super) scope: Option<usize>,
}

impl LoopRead {
    fn new(site: &Site, dag: u32) -> Self {
        Self {
            instance: site.instance,
            theme_parent: site.theme_parent,
            dag,
            scope: site.scope,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Branch {
    pub(super) instance: usize,
    pub(super) parent: Option<usize>,
    pub(super) theme_parent: Option<usize>,
    pub(super) scope: Option<usize>,
    record: usize,
    pub(super) selected: u32,
}

#[derive(Clone, Default)]
pub(super) struct Expansion {
    pub(super) nodes: Range<usize>,
    pub(super) frames: Range<usize>,
    pub(super) branches: Range<usize>,
    pub(super) loops: Range<usize>,
    pub(super) scopes: Range<usize>,
}

// Each slot belongs directly to one anchor. Descendant anchors are traversed
// only when their enclosing expansion is selected for replacement.
#[derive(Clone, Default)]
pub(super) struct Members {
    pub(super) nodes: Vec<usize>,
    pub(super) frames: Vec<usize>,
    pub(super) branches: Vec<usize>,
    pub(super) loops: Vec<usize>,
    pub(super) scopes: Vec<usize>,
}

// Authored child offsets distinguish adjacent empty scopes even when physical
// slots are allocated in reverse order.
#[derive(Clone, Copy)]
pub(super) struct Boundary {
    pub(super) scope: usize,
    pub(super) offset: usize,
    pub(super) open: bool,
}
pub(super) type Boundaries = rustc_hash::FxHashMap<Option<usize>, Vec<Boundary>>;

impl MountedBundle {
    pub(super) fn scope_members(&self, index: usize) -> Members {
        let mut all = Members::default();
        all.scopes.push(index);
        let mut i = 0;
        while i < all.scopes.len() {
            let direct = &self.bundle.scopes[all.scopes[i]].members;
            all.nodes.extend_from_slice(&direct.nodes);
            all.frames.extend_from_slice(&direct.frames);
            all.branches.extend_from_slice(&direct.branches);
            all.loops.extend_from_slice(&direct.loops);
            all.scopes.extend_from_slice(&direct.scopes);
            i += 1;
        }
        all
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ScopeSelection<'a> {
    pub(super) indices: &'a [usize],
    pub(super) frames: &'a [usize],
    pub(super) entering: Option<&'a [(usize, u32)]>,
}

#[derive(Clone)]
pub(super) struct StructureScope {
    pub(super) parent: Option<usize>,
    pub(super) members: Members,
    pub(super) first_node: usize,
    pub(super) local: bool,
    pub(super) keyed: Option<Box<super::reload::RetainedKeyedLoop>>,
    record: usize,
    site: Site,
}

impl StructureScope {
    pub(super) fn flat_body(&self, owner: &Owner) -> Option<Range<usize>> {
        let record = owner.records.get(self.record)?;
        let &[_, _, body, ..] = owner.payload(record) else {
            return None;
        };
        let start = body as usize;
        let end = owner.records.get(start)?.end;
        (record.tag == rom::FOR && start > self.record && end <= record.end).then_some(start..end)
    }

    pub(super) fn enclosing(&self) -> Option<usize> {
        self.site.scope
    }

    pub(super) fn attach(&mut self, parent: Option<usize>, enclosing: Option<usize>) {
        self.site.parent = self.site.parent.or(parent);
        self.site.theme_parent = self.site.theme_parent.or(parent);
        self.site.scope = self.site.scope.or(enclosing);
        self.parent = self.site.parent;
    }

    pub(super) fn rebase_scope(&mut self, scopes: impl Fn(usize) -> usize) {
        self.site.scope = self.site.scope.map(scopes);
    }

    pub(super) fn rebase(
        &mut self,
        frames: impl Fn(usize) -> usize,
        nodes: impl Fn(usize) -> usize,
    ) {
        if let Some(keyed) = &mut self.keyed {
            keyed.rebase(&frames, &nodes);
        }
        self.site.rebase_frames(&frames);
        self.site.parent = self.site.parent.map(&nodes);
        self.site.theme_parent = self.site.theme_parent.map(&nodes);
        for provider in &mut self.site.providers {
            provider.theme_parent = provider.theme_parent.map(&nodes);
        }
        self.parent = self.site.parent;
    }
}

impl Branch {
    pub(super) fn selection_key(self, mount: &MountedBundle) -> (u64, usize) {
        (
            mount.bundle.instances[self.instance].identity.reload,
            self.record,
        )
    }

    pub(super) fn dags(self, mount: &MountedBundle) -> impl Iterator<Item = u32> + '_ {
        let owner = &mount.bundle.rom.owners[&mount.bundle.instances[self.instance].owner];
        let record = &owner.records[self.record];
        owner.payload(record).first().copied().into_iter().chain(
            owner.children(self.record).filter_map(move |(_, arm)| {
                (record.tag == rom::MATCH && arm.tag == rom::ARM)
                    .then(|| owner.payload(arm).first().copied())
                    .flatten()
            }),
        )
    }

    fn select(
        self,
        owner: &Owner,
        mut evaluate: impl FnMut(u32) -> Result<Option<bool>, BundleError>,
    ) -> Result<u32, BundleError> {
        let record = owner.records.get(self.record).ok_or(rom::INVALID)?;
        if record.tag == rom::FILL {
            let &[dag] = owner.payload(record) else {
                return Err(rom::INVALID.into());
            };
            return Ok(if evaluate(dag)? == Some(true) {
                self.record as u32
            } else {
                NO_REF
            });
        }
        let &[dag, yes, no] = owner.payload(record) else {
            return Err(rom::INVALID.into());
        };
        if record.tag == rom::IF {
            for branch in [yes, no].into_iter().filter(|&branch| branch != NO_REF) {
                if branch as usize <= self.record || branch as usize >= record.end {
                    return Err(rom::INVALID.into());
                }
            }
            return Ok(if evaluate(dag)? == Some(true) {
                yes
            } else {
                no
            });
        }
        // A successful scrutinee can be null. A fault admits no arm, including
        // patterns whose compiled predicate is the constant true.
        if evaluate(dag)?.is_some() {
            for (index, arm) in owner
                .children(self.record)
                .filter(|(_, arm)| arm.tag == rom::ARM)
            {
                let dag = *owner.payload(arm).first().ok_or(rom::INVALID)?;
                if evaluate(dag)? == Some(true) {
                    return Ok(index as u32);
                }
            }
        }
        Ok(NO_REF)
    }

    pub(super) fn resolve(
        self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
        environment: Option<crate::SurfaceEnvironment>,
        values: Option<&super::ports::ProbeValues>,
    ) -> Result<u32, BundleError> {
        let owner = &mount.bundle.rom.owners[&mount.bundle.instances[self.instance].owner];
        self.select(owner, |dag| {
            let input = style::Inputs::app(
                mount,
                store,
                Some(self.instance),
                self.theme_parent,
                Some(tree),
            )
            .with_structure_inputs(environment, values);
            Ok(
                super::vm::evaluate_with(&mount.bundle.program, dag, &input, tree, |result, _| {
                    result.value().as_bool().unwrap_or(false)
                })
                .ok(),
            )
        })
    }
}

#[derive(Clone)]
pub(super) struct LoopInputs {
    pub(super) frame: usize,
    pub(super) group: u64,
    pub(super) duplicate_group: bool,
    pub(super) row_key: Option<(u32, crate::ValueKey)>,
    pub(super) parent: usize,
    pub(super) source: Option<u32>,
    pub(super) item: Option<u16>,
    pub(super) index: Option<u16>,
}

#[derive(Clone, Copy)]
pub(super) struct CallerStyle {
    pub(super) watch_owner: Option<super::attachments::WatchOwner>,
    pub(super) instance: usize,
    pub(super) record: usize,
    pub(super) theme_parent: Option<usize>,
}

#[derive(Clone)]
struct Site {
    instance: usize,
    parent: Option<usize>,
    theme_parent: Option<usize>,
    parent_node: NodeId,
    parent_identity: Option<SiteIdentity>,
    boundary_input_role: Option<SmolStr>,
    scope: Option<usize>,
    gates: SmallVec<[Guard; 2]>,
    depth: usize,
    caller: Option<(usize, usize)>,
    providers: SmallVec<[Provider; 4]>,
    projection: Option<Projection>,
    keyed_row: bool,
    structural_branch: bool,
    row_structural_branch: bool,
    controller: Option<(&'static str, usize)>,
    wrapped_symbol: Option<u32>,
    root_directives: SmallVec<[(usize, usize); 2]>,
}

impl Site {
    fn rebase_frames(&mut self, frames: impl Fn(usize) -> usize) {
        self.instance = frames(self.instance);
        self.caller = self.caller.map(|(frame, record)| (frames(frame), record));
        self.controller = self.controller.map(|(tag, frame)| (tag, frames(frame)));
        for gate in &mut self.gates {
            gate.instance = frames(gate.instance);
        }
        for provider in &mut self.providers {
            provider.source = frames(provider.source);
        }
        for (frame, _) in &mut self.root_directives {
            *frame = frames(*frame);
        }
    }
}

#[derive(Clone, Copy)]
struct Projection {
    identity: SiteIdentity,
    repeated: bool,
}

#[derive(Clone, Copy)]
struct SlotThemeRoot {
    first: usize,
    parent: Option<usize>,
}

#[derive(Clone, Copy)]
struct Actual {
    value: Binding,
    flags: u16,
}

#[derive(Clone, Copy)]
struct Provider {
    context: u16,
    source: usize,
    theme_parent: Option<usize>,
    actual: Actual,
}

enum Step {
    Record {
        index: usize,
        site: Site,
    },
    Items {
        remaining_rev: SmallVec<[usize; 16]>,
        site: Site,
        handle_provide: bool,
    },
    FinishComponent(Box<FinishComponent>),
    FinishSlot {
        index: usize,
        site: Site,
        first: usize,
    },
    Loop(Box<LoopFrame>),
    FinishScope(usize),
}

struct FinishComponent {
    index: usize,
    site: Site,
    callee: u16,
    instance: usize,
    before: usize,
    first_scope: usize,
    body: Option<usize>,
    handle: Option<SmolStr>,
    projects_directives: bool,
}

struct LoopFrame {
    event_start: usize,
    site: Site,
    source: u32,
    key: u32,
    body: usize,
    item_slot: Option<u16>,
    index_slot: Option<u16>,
    virtualized: bool,
    loop_identity: SiteIdentity,
    group: u64,
    duplicate_group: bool,
    items: Option<Arc<[UiValue]>>,
    window: Option<(
        SmolStr,
        VirtualAdapterSnapshot,
        VirtualWindow,
        Vec<Occupant>,
    )>,
    count: usize,
    ordinal: usize,
    duplicates: BTreeMap<u64, u32>,
    active_row: Option<(usize, usize, usize)>,
}

pub(super) fn has_default_fill(owner: &Owner, body: usize) -> bool {
    let mut children = owner.children(body).peekable();
    children.peek().is_none()
        || children.any(|(_, record)| {
            matches!(
                record.tag,
                rom::NODE | rom::IF | rom::MATCH | rom::FOR | rom::SLOT
            )
        })
}

fn children_rev(owner: &Owner, index: usize) -> SmallVec<[usize; 16]> {
    let mut items: SmallVec<[usize; 16]> = owner.children(index).map(|(i, _)| i).collect();
    items.reverse();
    items
}

pub(super) enum InstantiationOutcome {
    Complete,
    NonIsolated {
        #[cfg(all(test, feature = "source"))]
        staged_nodes: usize,
    },
}

impl MountedBundle {
    pub(super) fn instantiate(
        &mut self,
        (tree, store): (&mut UiTree, &DataStore),
        entry: u16,
        parameters: &[(&str, UiValue)],
        input_roles: &[(SmolStr, fret_core::SeatId)],
        previous: Option<(&MountedBundle, super::BundleReconcile<'_>)>,
        mut row_seed: Option<&mut super::row_pool::RowSeed<'_>>,
    ) -> Result<InstantiationOutcome, BundleError> {
        if let Some((current, reconcile)) = previous
            && let Some(scopes) = reconcile.scopes
        {
            return self.instantiate_scopes((tree, store), current, reconcile, scopes);
        }
        let prior_state = previous.map(|(mount, reconcile)| {
            super::reload::PriorState::capture(mount, reconcile, &self.host.virtual_adapters)
        });
        self.bundle.prior_indices = prior_state.as_ref().map(|prior| Arc::clone(&prior.indices));
        let reset = previous.is_some_and(|(_, reconcile)| reconcile.reset);
        let retained_state = prior_state.as_ref().filter(|_| !reset);
        if let Some(prior) = retained_state {
            prior.seed_globals(self, store);
        }
        self.refresh_globals(tree, store, true);
        let root = self.bundle.root;
        let mut build = Build::new(
            self,
            tree,
            store,
            input_roles,
            prior_state.as_ref(),
            previous.map(|(_, reconcile)| reconcile),
        );
        build.cold_display &= row_seed.is_none();
        if reset
            || !previous.is_some_and(|(prior, ..)| {
                Arc::ptr_eq(&prior.bundle.rom, &build.mount.bundle.rom)
                    && prior.host.inputs.entry.name == build.mount.host.inputs.entry.name
                    && prior.host.inputs.input_roles == input_roles
            })
        {
            build.validate_input_roles(entry)?;
        }
        for pass in 0..MAX_SETTLE_PASSES {
            let instance = build.instance(entry, None, None, None, parameters)?;
            let site = Site {
                instance,
                parent: None,
                theme_parent: None,
                parent_node: root,
                parent_identity: None,
                boundary_input_role: None,
                scope: None,
                gates: SmallVec::new(),
                depth: 0,
                caller: None,
                providers: SmallVec::new(),
                projection: None,
                keyed_row: false,
                structural_branch: false,
                row_structural_branch: false,
                controller: build.controller(entry).map(|tag| (tag, instance)),
                wrapped_symbol: build.wrapped_symbol(entry),
                root_directives: SmallVec::new(),
            };
            if let Some(seed) = row_seed.as_deref_mut() {
                build.seed_entry(&site, seed)?;
            }
            build.walk(0, &site)?;
            build.mount.bundle.port_schedule =
                super::ports::Schedule::build(build.mount, std::mem::take(&mut build.ports))?;
            if !build.settle_branches()? {
                break;
            }
            if pass + 1 == MAX_SETTLE_PASSES {
                return Err(super::mount_error(
                    "E216",
                    "structural output dependencies did not settle",
                ));
            }
            if row_seed.is_some() {
                return Err(super::mount_error(
                    "E410",
                    "a pooled row cannot have dynamic structure",
                ));
            }
            build.clear_cold_projection()?;
        }
        build.finish()?;
        Ok(InstantiationOutcome::Complete)
    }

    #[inline(never)]
    fn instantiate_scopes(
        &mut self,
        (tree, store): (&mut UiTree, &DataStore),
        current: &Self,
        reconcile: super::BundleReconcile<'_>,
        scopes: ScopeSelection<'_>,
    ) -> Result<InstantiationOutcome, BundleError> {
        self.bundle.globals.clone_from(&current.bundle.globals);
        self.scratch
            .computed_faults
            .clone_from(&current.scratch.computed_faults);
        for (&slot, value) in &mut self.bundle.globals {
            if current
                .diagnostic_input_path(None, OP_LOAD_STATE, slot)
                .is_some_and(|path| store.privacy(path) == Some(crate::PathPrivacy::Secret))
            {
                *value = UiValue::Null;
            } else if let Some(current) = current.global_value(store, slot) {
                *value = current.clone();
            }
        }
        let frame_indices: rustc_hash::FxHashMap<_, _> =
            scopes.frames.iter().copied().zip(0..).collect();
        let frame_index = |index| frame_indices[&index];
        for &index in scopes.frames {
            let frame = &current.bundle.instances[index];
            let mut entry = Instance {
                owner: frame.owner,
                identity: frame.identity,
                state_scope: frame.state_scope,
                lexical_parent: frame.lexical_parent,
                caller: frame.caller,
                theme_parent: None,
                values: frame.values.clone(),
                contexts: frame.contexts.clone(),
                parameters: frame.parameters.clone(),
                provided: frame.provided.clone(),
                host_parameters: frame.host_parameters.clone(),
                channels: frame.channels.clone(),
                live_bindings: frame.live_bindings.clone(),
                actuals: frame.actuals.clone(),
                inactive_fills: frame.inactive_fills.clone(),
                loop_inputs: frame.loop_inputs.clone(),
                ..Instance::default()
            };
            for (&slot, value) in &mut entry.values {
                if current
                    .diagnostic_input_path(Some(index), OP_LOAD_STATE, slot)
                    .is_some_and(|path| store.privacy(path) == Some(crate::PathPrivacy::Secret))
                {
                    *value = UiValue::Null;
                } else if let Some(current) = current.event_state(store, index, slot) {
                    *value = current.clone();
                }
            }
            for (&slot, value) in &mut entry.parameters {
                if current
                    .diagnostic_input_path(Some(index), OP_LOAD_PARAM, slot)
                    .is_some_and(|path| store.privacy(path) == Some(crate::PathPrivacy::Secret))
                {
                    *value = UiValue::Null;
                } else if let Some(current) = current.backing_value(store, index, slot) {
                    *value = current.clone();
                }
            }
            entry.rebase_indices(frame_index, |_| None);
            self.bundle.instances.push(entry);
        }
        self.refresh_values(tree, store)?;
        let prior =
            super::reload::PriorState::capture(current, reconcile, &self.host.virtual_adapters);
        self.bundle.prior_indices = Some(Arc::clone(&prior.indices));
        let settled_branches = current
            .bundle
            .lifecycle
            .invalidation
            .as_ref()
            .map_or_else(BTreeMap::new, |dirty| {
                dirty.scope_branch_selections(current, scopes.indices)
            });
        let mut build = Build::new(
            self,
            tree,
            store,
            &current.host.inputs.input_roles,
            Some(&prior),
            Some(reconcile),
        );
        build.settled_branches = settled_branches;
        let staging_direction = build.tree.root_direction();
        let locale = build.tree.root_locale().map(SmolStr::new);
        for &index in scopes.indices {
            let scope = &current.bundle.scopes[index];
            if let Some(live) = reconcile.prior_tree {
                let anchor = scope
                    .site
                    .theme_parent
                    .map_or(current.bundle.root, |index| {
                        current.bundle.nodes[index].node
                    });
                let direction = live.layout_direction_for(anchor, staging_direction);
                build.tree.set_root_language(direction, locale.clone());
            }
            let mut site = Site {
                parent: None,
                theme_parent: None,
                parent_node: build.mount.bundle.root,
                parent_identity: scope
                    .parent
                    .map(|parent| current.bundle.nodes[parent].identity),
                boundary_input_role: scope
                    .parent
                    .and_then(|parent| current.bundle.nodes[parent].input_role.clone()),
                scope: None,
                ..scope.site.clone()
            };
            site.rebase_frames(frame_index);
            build.walk(scope.record, &site)?;
            if build.non_isolated {
                break;
            }
        }
        build.tree.set_root_language(staging_direction, locale);
        if build.non_isolated {
            #[cfg(all(test, feature = "source"))]
            let staged_nodes = build.mount.bundle.nodes.len();
            return Ok(InstantiationOutcome::NonIsolated {
                #[cfg(all(test, feature = "source"))]
                staged_nodes,
            });
        }
        build.mount.bundle.port_schedule =
            super::ports::Schedule::build(build.mount, std::mem::take(&mut build.ports))?;
        build.finish()?;
        Ok(InstantiationOutcome::Complete)
    }

    pub(super) fn scope_context_frames(&self, scopes: &[usize]) -> Vec<usize> {
        let mut frames = BTreeSet::new();
        let mut pending = SmallVec::<[usize; 8]>::from_slice(&[0]);
        for &index in scopes {
            let site = &self.bundle.scopes[index].site;
            pending.push(site.instance);
            pending.extend(site.caller.map(|(frame, _)| frame));
            pending.extend(site.gates.iter().map(|gate| gate.instance));
        }
        while let Some(index) = pending.pop() {
            if !frames.insert(index) {
                continue;
            }
            let frame = &self.bundle.instances[index];
            pending.push(frame.state_scope);
            pending.extend(frame.lexical_parent);
            pending.extend(frame.caller.map(|(frame, _)| frame));
            pending.extend(frame.actuals.iter().map(|actual| actual.source));
            if let Some(inputs) = &frame.loop_inputs {
                pending.extend([inputs.frame, inputs.parent]);
            }
            pending.extend(
                frame
                    .live_bindings
                    .iter()
                    .filter_map(|binding| match binding {
                        LiveBinding::Context { source, .. } => Some(*source),
                        LiveBinding::Value { .. } => None,
                    }),
            );
            pending.extend(
                frame
                    .channels
                    .values()
                    .filter_map(|channel| match channel.target {
                        WriteTarget::State { instance, .. }
                        | WriteTarget::Backing { instance, .. }
                            if instance != usize::MAX =>
                        {
                            Some(instance)
                        }
                        _ => None,
                    }),
            );
        }
        frames.into_iter().collect()
    }
}

impl<'a> Build<'a> {
    fn new(
        mount: &'a mut MountedBundle,
        tree: &'a mut UiTree,
        store: &'a DataStore,
        input_roles: &'a [(SmolStr, fret_core::SeatId)],
        prior: Option<&'a super::reload::PriorState<'a>>,
        reconcile: Option<super::BundleReconcile<'a>>,
    ) -> Self {
        let super::BundleReconcile {
            mode,
            reset,
            force: _,
            inherited_themes: _,
            dormant_children: _,
            defer_children,
            retained_output,
            allows_deferred_display_staging,
            controller_outputs: _,
            input_seats: _,
            admission,
            restricted_interaction: _,
            edit_pins,
            window_only,
            prior_tree,
            scopes,
        } = reconcile.unwrap_or_default();
        let attachments = super::attachments::Cursor::new(&mount.bundle.program);
        Self {
            mount,
            tree,
            store,
            input_roles,
            attachments,
            defaults: BTreeMap::new(),
            primitives: Default::default(),
            calls: Default::default(),
            branches: Vec::new(),
            loop_dags: Vec::new(),
            scopes: Vec::new(),
            expansions: Vec::new(),
            ports: BTreeMap::new(),
            controller_scopes: BTreeMap::new(),
            slot_theme_roots: BTreeMap::new(),
            public_parts: BTreeMap::new(),
            settled_branches: BTreeMap::new(),
            edit_pins,
            mode,
            defer_children,
            prior_state: prior.filter(|_| !reset),
            prior_layout: prior.zip(prior_tree),
            entering: scopes.and_then(|s| s.entering),
            deferred_admission: admission == super::ReconcileAdmission::Deferred,
            deferred_nodes: 0,
            deferred_frames: 0,
            // Direct controller callbacks supply a retained output reader but
            // have no publication capability. They need every candidate.
            cold_display: prior.is_none(),
            defer_display: !window_only
                && !mode.replaces_image()
                && (retained_output.is_none() || allows_deferred_display_staging),
            scoped: scopes.is_some(),
            non_isolated: false,
            seeded_entry: scopes.is_some(),
        }
    }

    fn staging_limit(&self) -> usize {
        self.mount.staging_node_limit(self.deferred_admission)
    }

    fn check_staging_nodes(&self, attempted: usize) -> Result<(), BundleError> {
        self.mount.check_mount_nodes_with_limit(
            attempted.saturating_add(self.deferred_nodes),
            self.staging_limit(),
        )
    }

    fn check_staging_frames(&self, attempted: usize) -> Result<(), BundleError> {
        self.mount.check_mount_frames_with_limit(
            attempted.saturating_add(self.deferred_frames),
            self.staging_limit(),
        )
    }

    fn check_scoped_isolation(&mut self, node: Option<usize>) -> bool {
        if !self.scoped {
            return true;
        }
        let lifecycle = &self.mount.bundle.lifecycle;
        let ok = !self.non_isolated
            && self.ports.is_empty()
            && self.mount.bundle.virtual_windows.is_empty()
            && self.mount.bundle.choreography.is_empty()
            && self.mount.bundle.dormant_children.is_empty()
            && lifecycle.structure.portal_sites.is_empty()
            && lifecycle.structure.decorator_sites.is_empty()
            && lifecycle.attachments.sites.is_empty()
            && lifecycle.attachments.visual.is_empty()
            && node.is_none_or(|i| super::reload::isolated_node(&self.mount.bundle.nodes[i]));
        if !ok {
            self.non_isolated = true;
        }
        ok
    }

    fn finish(mut self) -> Result<(), BundleError> {
        let mount = self.mount;
        mount.link_pairing_inputs(&mut self.loop_dags);
        // Dense ranges exist only during the ROM walk. Subtract direct child
        // intervals once so even deeply nested expansions have linear storage.
        for (mut scope, range) in self.scopes.into_iter().zip(&self.expansions) {
            let mut start = range.clone();
            let mut child = range.scopes.start + 1;
            let owned = &mut scope.members;
            while child < range.scopes.end {
                let next = &self.expansions[child];
                owned.scopes.push(child);
                owned.nodes.extend(start.nodes.start..next.nodes.start);
                owned.frames.extend(start.frames.start..next.frames.start);
                owned
                    .branches
                    .extend(start.branches.start..next.branches.start);
                owned.loops.extend(start.loops.start..next.loops.start);
                start.nodes.start = next.nodes.end;
                start.frames.start = next.frames.end;
                start.branches.start = next.branches.end;
                start.loops.start = next.loops.end;
                child = next.scopes.end;
            }
            owned.nodes.extend(start.nodes);
            owned.frames.extend(start.frames);
            owned.branches.extend(start.branches);
            owned.loops.extend(start.loops);
            mount.bundle.scopes.push(scope);
        }
        mount.bundle.branches.extend(self.branches);
        mount.bundle.loop_dags.extend(self.loop_dags);

        // Scoped builds link once, after their lexical context is joined to the live mount.
        if !self.scoped {
            mount.link_structure()?;
        } else {
            mount.rebuild_selector_schemas();
        }
        mount.reindex_nodes();
        if !mount.bundle.instances.is_empty() {
            mount.finish_state_handles(&mut self.attachments, 0)?;
        }
        mount.link_state_handles(&mut self.attachments)?;
        mount.classify_secret_targets(self.store, self.prior_state);
        Ok(())
    }
    fn settle_branches(&mut self) -> Result<bool, BundleError> {
        if self.mount.bundle.port_schedule.is_empty()
            || self.branches.is_empty()
            || !self.branches.iter().any(|&branch| {
                branch.dags(self.mount).any(|dag| {
                    self.mount
                        .bundle
                        .port_schedule
                        .dag_reads_port(self.mount, branch.instance, dag)
                })
            })
        {
            return Ok(false);
        }
        self.mount.refresh_values(self.tree, self.store)?;
        let mut changed = false;
        for &branch in &self.branches {
            let selected = branch.resolve(
                self.mount,
                self.store,
                self.tree,
                self.mount.host.environment,
                None,
            )?;
            changed |= selected != branch.selected;
            self.settled_branches
                .insert(branch.selection_key(self.mount), selected);
        }
        Ok(changed)
    }

    fn clear_cold_projection(&mut self) -> Result<(), BundleError> {
        while let Some(&child) = self.tree.children(self.mount.bundle.root).last() {
            if !self.tree.remove_subtree(child) {
                return Err(rom::INVALID.into());
            }
        }
        self.mount.clear_staging();
        self.mount.scratch.deferred_parts.clear();
        self.attachments = super::attachments::Cursor::new(&self.mount.bundle.program);
        self.mount.bundle.nodes.clear();
        self.mount.bundle.instances.clear();
        self.mount.bundle.secret_targets.clear();
        self.mount.bundle.cold_secrets.clear();
        self.mount.bundle.virtual_windows.clear();
        self.mount.bundle.port_schedule = Default::default();
        {
            self.mount.bundle.virtual_budgets.clear();
            self.mount.bundle.virtual_row_roots.clear();
        }
        self.branches.clear();
        self.loop_dags.clear();
        self.scopes.clear();
        self.expansions.clear();
        self.deferred_nodes = 0;
        self.deferred_frames = 0;
        self.mount.bundle.boundaries.clear();
        self.controller_scopes.clear();
        self.slot_theme_roots.clear();
        self.public_parts.clear();
        Ok(())
    }

    fn seed_entry(
        &mut self,
        site: &Site,
        seed: &mut super::row_pool::RowSeed<'_>,
    ) -> Result<(), BundleError> {
        if seed.is_empty() {
            return Ok(());
        }
        // Resolve declarations against their defaults before seeding the row.
        // Child calls and live bindings then see the initialized values.
        let owner = self.owner(site)?;
        let declarations: SmallVec<[usize; 8]> = owner
            .children(0)
            .filter(|(_, record)| record.tag == rom::COMPONENT_BODY)
            .flat_map(|(body, _)| owner.children(body))
            .filter(|(_, record)| {
                matches!(
                    record.tag,
                    rom::STATE
                        | rom::LET
                        | rom::COMPUTED
                        | rom::OUT
                        | rom::PURE_ALIAS
                        | rom::CONSUME
                )
            })
            .map(|(index, _)| index)
            .collect();
        for index in declarations {
            self.walk(index, site)?;
        }
        self.mount.bundle.instances[site.instance]
            .live_bindings
            .clear();
        seed.apply(self.mount, site.instance)?;
        self.mount.refresh_globals(self.tree, self.store, false);
        self.seeded_entry = true;
        Ok(())
    }

    fn validate_input_roles(&mut self, entry: u16) -> Result<(), BundleError> {
        let mut pending = vec![entry];
        let mut visited = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            let owner = self.mount.bundle.rom.owners.get(&id).ok_or(rom::INVALID)?;
            for (index, record) in owner.records.iter().enumerate() {
                if record.tag == rom::NODE && record.flags & rom::NODE_COMPONENT != 0 {
                    let callee = *owner.payload(record).first().ok_or(rom::INVALID)?;
                    pending.push(u16::try_from(callee).map_err(|_| rom::INVALID)?);
                }
                if record.tag != rom::DIRECTIVE_ATTACHMENT
                    || self.mount.bundle.program.string(record.symbol) != Some("input_seat")
                {
                    continue;
                }
                for binding in owner.directive_bindings(index) {
                    if !matches!(
                        self.mount.bundle.program.string(binding.name),
                        Some("@input_seat:" | "@input_seat:seat")
                    ) {
                        continue;
                    }
                    let input = style::Inputs::app(self.mount, self.store, None, None, None);
                    let role = style::owned(&self.mount.bundle.program, binding, &input, self.tree);
                    if !role
                        .as_ref()
                        .and_then(UiValue::as_str)
                        .is_some_and(|role| self.input_roles.iter().any(|(name, _)| name == role))
                    {
                        return Err(BundleError::UnknownInputSeatRole);
                    }
                }
            }
        }
        Ok(())
    }

    fn controller(&self, owner: u16) -> Option<&'static str> {
        super::anatomy::wrapped_controller(
            &self.mount.bundle.program,
            self.mount.bundle.rom.owners.get(&owner)?,
            &self.mount.bundle.tags,
        )
        .map(|spec| spec.tag)
    }

    fn wrapped_symbol(&self, owner: u16) -> Option<u32> {
        super::anatomy::wrapper_symbol(self.mount.bundle.rom.owners.get(&owner)?)
    }

    fn instance(
        &mut self,
        owner: u16,
        caller: Option<(usize, usize)>,
        theme_parent: Option<usize>,
        projection: Option<SiteIdentity>,
        provided: &[(&str, UiValue)],
    ) -> Result<usize, BundleError> {
        let id = self.mount.bundle.instances.len();
        self.check_staging_frames(id + 1)?;
        let definition = self
            .mount
            .bundle
            .rom
            .owners
            .get(&owner)
            .ok_or(rom::INVALID)?;
        let definition_name = definition.name;
        let name = self
            .mount
            .bundle
            .program
            .string(definition_name)
            .ok_or(rom::INVALID)?;
        let mut identity = if let Some((parent, record)) = caller {
            let parent = self
                .mount
                .bundle
                .instances
                .get(parent)
                .ok_or(rom::INVALID)?;
            let caller_owner = self
                .mount
                .bundle
                .rom
                .owners
                .get(&parent.owner)
                .ok_or(rom::INVALID)?;
            site_identity(
                &self.mount.bundle.program,
                parent.identity,
                caller_owner,
                record,
            )?
        } else {
            let root = blake3_64(name.as_bytes());
            SiteIdentity {
                reload: root,
                streaming: root,
            }
        };
        if let Some(projection_id) = projection {
            identity = identity.scoped(projection_id);
        }
        let bundle = self.mount.bundle.program.clone();
        let site = caller.map(|(frame, record)| (self.mount.bundle.instances[frame].owner, record));
        let params = if let Some(linked) = site.and_then(|site| self.calls.get(&site)) {
            Arc::clone(linked)
        } else {
            let actuals = site
                .map(|(caller, record)| {
                    actual_properties(&self.mount.bundle.rom.owners[&caller], record)
                })
                .unwrap_or_default();
            let linked: Arc<[Argument]> = parameters(&bundle, definition)?
                .into_iter()
                .map(|(slot, name, default, mode)| Argument {
                    slot,
                    name: name.into(),
                    default,
                    mode,
                    actuals: actuals
                        .iter()
                        .copied()
                        .filter(|a| bundle.string(a.value.name) == Some(name))
                        .collect(),
                })
                .collect();
            if let Some(site) = site {
                self.calls.insert(site, Arc::clone(&linked));
            }
            linked
        };
        self.mount.bundle.instances.push(Instance {
            owner,
            identity,
            state_scope: id,
            caller,
            theme_parent,
            parameters: definition
                .outputs
                .keys()
                .map(|&slot| (slot, UiValue::Null))
                .collect(),
            ..Instance::default()
        });
        for param in params.iter() {
            let (slot, name, default, mode) =
                (param.slot, param.name.as_str(), param.default, param.mode);
            let value = if let Some((_, value)) = provided.iter().find(|(n, _)| *n == name) {
                self.mount.bundle.instances[id].provided.push(slot);
                if mode == 0 {
                    self.mount.bundle.instances[id].host_parameters.push(slot);
                    Some(value.clone())
                } else {
                    self.mount.bundle.instances[id].channels.insert(
                        slot,
                        WriteChannel {
                            target: WriteTarget::Backing { instance: id, slot },
                            commit: CommitPolicy::Change,
                            fields: SmallVec::new(),
                        },
                    );
                    // A supplied inout seeds its backing only on first admission or reset.
                    // Structural expressions run before the surviving paths are rebound.
                    Some(
                        self.prior_state
                            .and_then(|prior| prior.backing_value(self.mount, self.store, id, slot))
                            .unwrap_or(value)
                            .clone(),
                    )
                }
            } else if let Some((parent, _)) = caller
                && let Some(actual) = param
                    .actuals
                    .iter()
                    .find(|actual| self.has_actual(parent, **actual))
            {
                let channel = self.write_channel(parent, *actual);
                self.mount.bundle.instances[id].provided.push(slot);
                let argument = ParameterBinding {
                    read_only: mode == 0,
                    source: parent,
                    theme_parent,
                    slot,
                    binding: actual.value,
                };
                self.mount.bundle.instances[id].actuals.push(argument);
                if let Some(channel) = channel {
                    self.mount.bundle.instances[id]
                        .channels
                        .insert(slot, channel);
                }
                let inputs = style::Inputs::app(
                    self.mount,
                    self.store,
                    Some(parent),
                    theme_parent,
                    Some(self.tree),
                );
                style::argument(id, argument, &inputs, self.tree)
            } else if let Some(default) = default {
                if mode == 0 {
                    self.mount.bundle.instances[id]
                        .actuals
                        .push(ParameterBinding {
                            read_only: true,
                            source: id,
                            theme_parent,
                            slot,
                            binding: default,
                        });
                } else {
                    self.mount.bundle.instances[id].channels.insert(
                        slot,
                        WriteChannel {
                            target: WriteTarget::Backing { instance: id, slot },
                            commit: CommitPolicy::Change,
                            fields: SmallVec::new(),
                        },
                    );
                }
                let inputs = style::Inputs::app(
                    self.mount,
                    self.store,
                    Some(id),
                    theme_parent,
                    Some(self.tree),
                );
                let previous = (mode != 0)
                    .then(|| {
                        self.prior_state?
                            .backing_value(self.mount, self.store, id, slot)
                    })
                    .flatten();
                previous.cloned().or_else(|| {
                    style::owned(&self.mount.bundle.program, default, &inputs, self.tree)
                })
            } else {
                None
            };
            if mode == 2 && !self.mount.bundle.instances[id].channels.contains_key(&slot) {
                return Err(BundleError::EntryParameter {
                    entry: bundle.string(definition_name).ok_or(rom::INVALID)?.into(),
                    parameter: name.into(),
                    issue: crate::runtime::EntryParameterError::MissingRequired,
                });
            }
            if let Some(value) = value {
                self.mount.bundle.instances[id]
                    .parameters
                    .insert(slot, value);
            }
        }
        Ok(id)
    }

    fn walk(&mut self, index: usize, site: &Site) -> Result<(), BundleError> {
        let mut stack = vec![Step::Record {
            index,
            site: site.clone(),
        }];
        while let Some(step) = stack.pop() {
            if self.non_isolated {
                break;
            }
            match step {
                Step::Record { index, site } => self.step_record(index, site, &mut stack)?,
                Step::Items {
                    mut remaining_rev,
                    mut site,
                    handle_provide,
                } => {
                    while let Some(child) = remaining_rev.pop() {
                        if handle_provide && self.try_provide(child, &mut site)? {
                            continue;
                        }
                        if !remaining_rev.is_empty() {
                            let child_site = site.clone();
                            stack.push(Step::Items {
                                remaining_rev,
                                site,
                                handle_provide,
                            });
                            stack.push(Step::Record {
                                index: child,
                                site: child_site,
                            });
                        } else {
                            stack.push(Step::Record { index: child, site });
                        }
                        break;
                    }
                }
                Step::FinishComponent(finish) => self.finish_component_node(*finish)?,
                Step::FinishSlot { index, site, first } => {
                    self.finish_slot(index, &site, first)?;
                }
                Step::Loop(mut frame) => {
                    if let Some((body, row_site)) = self.step_loop(&mut frame)? {
                        stack.push(Step::Loop(frame));
                        stack.push(Step::Record {
                            index: body,
                            site: row_site,
                        });
                    } else if let Some((adapter, _, window, _)) = frame.window {
                        self.mount
                            .bundle
                            .virtual_windows
                            .entry(adapter)
                            .or_default()
                            .push(window);
                    }
                }
                Step::FinishScope(index) => {
                    let end = self.scopes.len();
                    let scope = &self.scopes[index];
                    self.mount
                        .bundle
                        .boundaries
                        .entry(scope.parent)
                        .or_default()
                        .push(Boundary {
                            scope: index,
                            offset: self.tree.children(scope.site.parent_node).len(),
                            open: false,
                        });
                    let range = &mut self.expansions[index];
                    range.nodes.end = self.mount.bundle.nodes.len();
                    range.frames.end = self.mount.bundle.instances.len();
                    range.branches.end = self.branches.len();
                    range.loops.end = self.loop_dags.len();
                    range.scopes.end = end;
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn step_record(
        &mut self,
        index: usize,
        mut site: Site,
        stack: &mut Vec<Step>,
    ) -> Result<(), BundleError> {
        MountLimitResource::ExpansionDepth.check(site.depth + 1, MAX_EXPANSION_DEPTH)?;
        let (tag, flags) = {
            let owner = self.owner(&site)?;
            let record = owner.records.get(index).ok_or(rom::INVALID)?;
            (record.tag, record.flags)
        };
        if matches!(tag, rom::IF | rom::MATCH) || tag == rom::FOR && flags & 1 == 0 {
            let owner = self.owner(&site)?;
            let local = site.parent == site.theme_parent
                && site.projection.is_none()
                && site.providers.is_empty()
                && site.controller.is_none()
                && site.root_directives.is_empty()
                && owner.records[index..owner.records[index].end]
                    .iter()
                    .all(|record| {
                        // Detached subtrees have no way to reconstruct an external
                        // skin host, including a part in an initially empty arm.
                        if record.tag == rom::PART
                            && std::iter::successors(site.parent, |&i| {
                                self.mount.bundle.nodes[i].parent
                            })
                            .any(|i| {
                                self.mount.bundle.nodes[i].props().iter().any(|p| {
                                    p.binding.key
                                        == style::PropKey::Builtin(
                                            fret_loader::schema::BuiltinProp::Skin,
                                        )
                                        && self.mount.skin_has_part(p.binding.dag, record.symbol)
                                })
                            })
                        {
                            return false;
                        }
                        !matches!(
                            record.tag,
                            rom::STATE
                                | rom::LET
                                | rom::COMPUTED
                                | rom::OUT
                                | rom::PURE_ALIAS
                                | rom::PROVIDE
                                | rom::CONSUME
                                | rom::SLOT
                        ) && !(record.tag == rom::FOR && record.flags & 1 != 0)
                    });
            let scope = self.scopes.len();
            stack.push(Step::FinishScope(scope));
            self.scopes.push(StructureScope {
                parent: site.parent,
                record: index,
                site: site.clone(),
                local,
                keyed: None,
                first_node: self.mount.bundle.nodes.len(),
                members: Members::default(),
            });
            self.mount
                .bundle
                .boundaries
                .entry(site.parent)
                .or_default()
                .push(Boundary {
                    scope,
                    offset: self.tree.children(site.parent_node).len(),
                    open: true,
                });
            self.expansions.push(Expansion {
                nodes: self.mount.bundle.nodes.len()..self.mount.bundle.nodes.len(),
                frames: self.mount.bundle.instances.len()..self.mount.bundle.instances.len(),
                branches: self.branches.len()..self.branches.len(),
                loops: self.loop_dags.len()..self.loop_dags.len(),
                scopes: scope..scope,
            });
            site.scope = Some(scope);
        }
        site.depth += 1;
        match tag {
            rom::NODE => {
                if flags & rom::NODE_COMPONENT != 0 {
                    let (finish, callee_site) = self.enter_component_node(index, site)?;
                    stack.push(Step::FinishComponent(Box::new(finish)));
                    stack.push(Step::Record {
                        index: 0,
                        site: callee_site,
                    });
                } else if let Some((body, body_site)) = self.enter_primitive_node(index, &site)? {
                    stack.push(Step::Record {
                        index: body,
                        site: body_site,
                    });
                }
            }
            rom::COMPONENT
            | rom::COMPONENT_BODY
            | rom::NODE_BODY
            | rom::BODY
            | rom::FILL
            | rom::ELSE
            | rom::ARM
            | rom::WHEN => {
                let owner = self.owner(&site)?;
                if tag == rom::WHEN {
                    let dag = *owner
                        .payload(&owner.records[index])
                        .first()
                        .ok_or(rom::INVALID)?;
                    if style::container_condition(&self.mount.bundle.program, dag) {
                        return Ok(());
                    }
                    site.gates.push(Guard {
                        tier: (owner.records[index].flags & fret_loader::WHEN_TIER_MASK) as u8,
                        auto_disabled_gate: owner.records[index].flags
                            & fret_loader::WHEN_AUTO_DISABLED
                            != 0,
                        instance: site.instance,
                        dag,
                        sense: true,
                    });
                }
                let remaining_rev = children_rev(owner, index);
                if !remaining_rev.is_empty() {
                    stack.push(Step::Items {
                        remaining_rev,
                        site,
                        handle_provide: !matches!(tag, rom::ELSE | rom::ARM | rom::WHEN),
                    });
                }
            }
            rom::CONSUME => self.consume(index, &site)?,
            rom::STATE | rom::LET | rom::COMPUTED | rom::OUT | rom::PURE_ALIAS => {
                self.eval_decl(index, tag, &site)?;
            }
            rom::IF | rom::MATCH => {
                let mut branch = Branch {
                    instance: site.instance,
                    parent: site.parent,
                    theme_parent: site.theme_parent,
                    scope: site.scope,
                    record: index,
                    selected: NO_REF,
                };
                branch.selected = if let Some(&selected) =
                    self.settled_branches.get(&branch.selection_key(self.mount))
                {
                    selected
                } else {
                    let image = self.mount.bundle.rom.clone();
                    let owner = &image.owners[&self.mount.bundle.instances[site.instance].owner];
                    branch.select(owner, |dag| self.condition(&site, dag))?
                };
                self.branches.push(branch);
                if branch.selected != NO_REF {
                    site.structural_branch = true;
                    site.row_structural_branch = true;
                    stack.push(Step::Record {
                        index: branch.selected as usize,
                        site,
                    });
                }
            }
            rom::FOR => {
                if let Some(frame) = self.enter_loop(index, site)? {
                    stack.push(Step::Loop(frame));
                }
            }
            rom::SLOT => {
                let first = self.mount.bundle.nodes.len();
                let projected = self.project_slot(index, &site)?;
                stack.push(Step::FinishSlot { index, site, first });
                if let Some(step) = projected {
                    stack.push(step);
                }
            }
            _ => {}
        }
        Ok(())
    }

    #[inline(never)]
    fn eval_decl(
        &mut self,
        index: usize,
        tag: fret_loader::RomRecordTag,
        site: &Site,
    ) -> Result<(), BundleError> {
        if tag == rom::STATE && site.instance == 0 && self.seeded_entry {
            return Ok(());
        }
        let owner = self.owner(site)?;
        let record = owner.records.get(index).ok_or(rom::INVALID)?;
        let bindings: SmallVec<[_; 1]> = owner.refs(record).collect();
        for binding in bindings {
            if tag == rom::STATE
                && let Some(slot) = binding.slot
                && let Some(value) = self.prior_state.and_then(|prior| {
                    prior.component_value(self.mount, self.store, site.instance, slot)
                })
            {
                self.mount.bundle.instances[site.instance]
                    .values
                    .insert(slot, value.clone());
                continue;
            }
            let live = LiveBinding::Value {
                binding,
                theme_parent: site.theme_parent,
            };
            self.evaluate_live(site.instance, live);
            if tag != rom::STATE {
                self.mount.bundle.instances[site.instance]
                    .live_bindings
                    .push(live);
            }
        }
        Ok(())
    }

    fn condition(&mut self, site: &Site, dag: u32) -> Result<Option<bool>, BundleError> {
        super::ports::refresh_cold_dag(
            self.mount,
            self.store,
            self.tree,
            &self.ports,
            site.instance,
            dag,
        )?;
        let inputs = style::Inputs::app(
            self.mount,
            self.store,
            Some(site.instance),
            site.theme_parent,
            Some(self.tree),
        );
        Ok(super::vm::evaluate_with(
            &self.mount.bundle.program,
            dag,
            &inputs,
            self.tree,
            |result, _| result.value().as_bool().unwrap_or(false),
        )
        .ok())
    }

    #[inline(never)]
    fn try_provide(&mut self, index: usize, site: &mut Site) -> Result<bool, BundleError> {
        let owner = self.owner(site)?;
        let record = owner.records.get(index).ok_or(rom::INVALID)?;
        if record.tag != rom::PROVIDE {
            return Ok(false);
        }
        let &[context] = owner.payload(record) else {
            return Err(rom::INVALID.into());
        };
        let context = u16::try_from(context).map_err(|_| rom::INVALID)?;
        let actual = Actual {
            value: owner.refs(record).next().ok_or(rom::INVALID)?,
            flags: record.flags,
        };
        if self.has_actual(site.instance, actual) {
            site.providers.push(Provider {
                context,
                source: site.instance,
                theme_parent: site.theme_parent,
                actual,
            });
        }
        Ok(true)
    }

    fn consume(&mut self, index: usize, site: &Site) -> Result<(), BundleError> {
        let owner = self.owner(site)?;
        let record = owner.records.get(index).ok_or(rom::INVALID)?;
        let &[context, slot] = owner.payload(record) else {
            return Err(rom::INVALID.into());
        };
        let context = u16::try_from(context).map_err(|_| rom::INVALID)?;
        let slot = u16::try_from(slot).map_err(|_| rom::INVALID)?;
        let provider = site
            .providers
            .iter()
            .rev()
            .find(|entry| entry.context == context);
        let inout = record.flags & 1 != 0;
        let (source, theme_parent, binding) = if let Some(provider) = provider {
            let channel = inout
                .then(|| self.write_channel(provider.source, provider.actual))
                .flatten();
            let instance = &mut self.mount.bundle.instances[site.instance];
            instance.provided.push(slot);
            if let Some(channel) = channel {
                instance.channels.insert(slot, channel);
            }
            (
                provider.source,
                provider.theme_parent,
                provider.actual.value,
            )
        } else if let Some(fallback) = owner.refs(record).next() {
            (site.instance, site.theme_parent, fallback)
        } else {
            return Ok(());
        };
        let live = LiveBinding::Context {
            slot,
            source,
            theme_parent,
            binding,
        };
        self.evaluate_live(site.instance, live);
        self.mount.bundle.instances[site.instance]
            .live_bindings
            .push(live);
        Ok(())
    }

    fn evaluate_live(&mut self, instance: usize, live: LiveBinding) {
        self.mount
            .evaluate_live(instance, live, self.store, self.tree);
    }

    #[inline(never)]
    fn finish_slot(&mut self, index: usize, site: &Site, first: usize) -> Result<(), BundleError> {
        let owner = self.owner(site)?;
        let mut part = None;
        let mut handle = None;
        let mut required_wire = None;
        for (_, arg) in owner
            .children(index)
            .filter(|(_, args)| args.tag == rom::SLOT_ARGS)
            .flat_map(|(args, _)| owner.children(args))
            .filter(|(_, arg)| arg.tag == rom::SLOT_HEAD_ARG)
        {
            let words = owner.payload(arg);
            if !words.is_empty() && owner.refs(arg).next().is_none() {
                let word =
                    u16::try_from(*words.first().ok_or(rom::INVALID)?).map_err(|_| rom::INVALID)?;
                let wire = fret_loader::WireAttachment::from_present_u16(word)?;
                if words.len() != 1 + usize::from(wire.is_custom())
                    || required_wire
                        .replace((wire, words.get(1).copied()))
                        .is_some()
                {
                    return Err(rom::INVALID.into());
                }
            } else if let Some(name) = self.mount.bundle.program.string(arg.handle) {
                handle = Some(SmolStr::new(name));
            } else if owner.refs(arg).next().is_none() {
                part = self
                    .mount
                    .bundle
                    .program
                    .string(arg.symbol)
                    .filter(|name| *name != "anchor")
                    .map(|name| (SmolStr::new(name), arg.symbol))
                    .or(part);
            }
        }
        if let Some((wire, path)) = required_wire {
            let mut active = 0;
            for (i, node) in self.mount.bundle.nodes.iter().enumerate().skip(first) {
                if node.parent != site.parent {
                    continue;
                }
                if node.wire != wire {
                    return Err(rom::INVALID.into());
                }
                if let Some(symbol) = path {
                    let program = &self.mount.bundle.program;
                    let endpoint = self
                        .mount
                        .bundle
                        .lifecycle
                        .attachments
                        .sites
                        .get(&i)
                        .and_then(|s| program.custom_endpoint(s.custom?))
                        .ok_or(rom::INVALID)?;
                    let names = program.string(symbol).ok_or(rom::INVALID)?.split("::");
                    if !names.eq([endpoint.namespace(), endpoint.controller(), endpoint.role()]) {
                        return Err(rom::INVALID.into());
                    }
                }
                if style::gates_pass(self.mount, &node.gates, self.store, self.tree, i) {
                    active += 1;
                }
            }
            if active != 1 {
                return Err(BundleError::Mount {
                    code: "E410",
                    message: "a wired slot must resolve to exactly one active root",
                });
            }
        }
        if part.is_some() || handle.is_some() {
            let owner = self.owner(site)?;
            // A single native fallback exporting the slot's visual part supplies
            // its base skin to a replacement of the same primitive. Keep the
            // skin's lexical bindings but evaluate pseudo states on the fill.
            let base_skin = part.as_ref().and_then(|(name, _)| {
                let name = name.as_str();
                let (body, _) = owner.children(index).find(|(_, r)| r.tag == rom::BODY)?;
                let mut children = owner.children(body);
                let (root, record) = children.next()?;
                if children.next().is_some()
                    || record.tag != rom::NODE
                    || record.flags & rom::NODE_COMPONENT != 0
                    || !owner.children(root).any(|(_, r)| {
                        r.tag == rom::PART
                            && r.flags == 1
                            && self.mount.bundle.program.string(r.symbol) == Some(name)
                    })
                {
                    return None;
                }
                let tag = self.mount.bundle.program.string(record.symbol)?;
                let skin = actual_records(owner, root)
                    .filter(|(_, r)| r.tag == rom::ACTUAL)
                    .flat_map(|(_, r)| owner.refs(r))
                    .find(|binding| {
                        binding.key
                            == style::PropKey::Builtin(fret_loader::schema::BuiltinProp::Skin)
                    })?;
                Some((SmolStr::new(tag), skin))
            });
            for index in first..self.mount.bundle.nodes.len() {
                let node = &mut self.mount.bundle.nodes[index];
                if node.parent != site.parent {
                    continue;
                }
                if let Some((tag, binding)) = &base_skin
                    && node.instance != site.instance
                    && node.tag == *tag
                {
                    node.detach_properties();
                    node.props
                        .insert(0, super::Property::linked(*binding, site.instance));
                    node.features.relink(&node.props);
                    node.direct = style::DirectPlan::CASCADE;
                }
                if let Some((part, symbol)) = &part {
                    self.mount.set_visual_part_name(index, part.clone())?;
                    self.link_part_skin(index, site.parent, site.instance, *symbol);
                }
                if let Some(handle) = &handle
                    && style::gates_pass(
                        self.mount,
                        &self.mount.bundle.nodes[index].gates,
                        self.store,
                        self.tree,
                        index,
                    )
                {
                    let node = self.mount.bundle.nodes[index].node;
                    self.attachments.publish_handle(node, index);
                    self.mount.bundle.instances[site.instance].bind_handle(handle.clone(), node);
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    fn project_slot(&mut self, index: usize, site: &Site) -> Result<Option<Step>, BundleError> {
        let owner = self.owner(site)?;
        let record = owner.records.get(index).ok_or(rom::INVALID)?;
        let name = self.mount.bundle.program.string(record.symbol);
        let mut fallback: SmallVec<[usize; 16]> = owner.children(index).map(|(i, _)| i).collect();
        if let Some((caller, call)) = site.caller {
            let callee = &self.mount.bundle.instances[site.instance];
            let repeated = callee
                .loop_inputs
                .as_ref()
                .is_some_and(|inputs| inputs.frame == site.instance)
                || site
                    .projection
                    .is_some_and(|projection| projection.repeated);
            let identity =
                site_identity(&self.mount.bundle.program, callee.identity, owner, index)?;
            let mut caller_site = Site {
                instance: caller,
                caller: self.mount.bundle.instances[caller].caller,
                projection: Some(Projection { identity, repeated }),
                theme_parent: self.slot_theme_parent(callee.state_scope, site.parent),
                ..site.clone()
            };
            let caller_owner = self.owner(&caller_site)?;
            let body = caller_owner
                .children(call)
                .find_map(|(index, record)| (record.tag == rom::NODE_BODY).then_some(index));
            if let Some(body) = body {
                let fill = caller_owner.children(body).find_map(|(index, record)| {
                    (record.tag == rom::FILL
                        && self.mount.bundle.program.string(record.symbol) == name)
                        .then_some(index)
                });
                if let Some(fill) = fill
                    && self
                        .mount
                        .resolve_slot(site.instance, record.symbol)?
                        .supplied()
                {
                    let bindings = caller_owner
                        .children(fill)
                        .filter(|(_, r)| r.tag == rom::FILL_ARG);
                    let fields = owner
                        .children(index)
                        .filter(|(_, r)| r.tag == rom::SLOT_ARGS)
                        .flat_map(|(args, _)| owner.children(args))
                        .filter(|(_, r)| r.tag == rom::SLOT_HEAD_ARG)
                        .flat_map(|(_, r)| owner.refs(r))
                        .collect::<SmallVec<[Binding; 4]>>();
                    let mut actuals = SmallVec::<[ParameterBinding; 4]>::new();
                    for (_, record) in bindings {
                        match caller_owner.payload(record) {
                            [] => (),
                            &[field, slot] => {
                                let binding = fields
                                    .iter()
                                    .find(|binding| binding.slot.map(u32::from) == Some(field))
                                    .ok_or(rom::INVALID)?;
                                actuals.push(ParameterBinding {
                                    // A fill local is not a declared component parameter.
                                    read_only: false,
                                    source: site.instance,
                                    theme_parent: site.theme_parent,
                                    slot: u16::try_from(slot).map_err(|_| rom::INVALID)?,
                                    binding: *binding,
                                });
                            }
                            _ => return Err(rom::INVALID.into()),
                        }
                    }
                    if repeated || !actuals.is_empty() {
                        caller_site.instance =
                            self.project_instance(&caller_site, identity, &actuals)?;
                    }
                    return Ok(Some(Step::Record {
                        index: fill,
                        site: caller_site,
                    }));
                }
                if name.is_none() && has_default_fill(caller_owner, body) {
                    let mut children: SmallVec<[usize; 16]> = caller_owner
                        .children(body)
                        .filter(|(_, r)| {
                            matches!(
                                r.tag,
                                rom::NODE
                                    | rom::IF
                                    | rom::MATCH
                                    | rom::FOR
                                    | rom::SLOT
                                    | rom::LET
                                    | rom::PROVIDE
                                    | rom::CONSUME
                            )
                        })
                        .map(|(index, _)| index)
                        .collect();
                    if repeated && !children.is_empty() {
                        caller_site.instance =
                            self.project_instance(&caller_site, identity, &[])?;
                    }
                    children.reverse();
                    return Ok((!children.is_empty()).then_some(Step::Items {
                        remaining_rev: children,
                        site: caller_site,
                        handle_provide: true,
                    }));
                }
            }
        }
        fallback.reverse();
        Ok((!fallback.is_empty()).then_some(Step::Items {
            remaining_rev: fallback,
            site: site.clone(),
            handle_provide: true,
        }))
    }

    fn slot_theme_parent(&self, callee: usize, parent: Option<usize>) -> Option<usize> {
        // A call-site directive lives on the retained root. An entry that
        // delegates its root also uses that retained node as its surface scope.
        // Select the root of this branch so sibling roots keep independent themes.
        let root = self.slot_theme_roots.get(&callee).and_then(|call| {
            let nodes = &self.mount.bundle.nodes;
            std::iter::successors(parent, |&index| nodes[index].parent)
                .take_while(|&index| index >= call.first)
                .find(|&index| nodes[index].parent == call.parent)
                .filter(|&index| nodes[index].theme_scope.is_some())
        });
        root.or(self.mount.bundle.instances[callee].theme_parent)
    }

    fn project_instance(
        &mut self,
        site: &Site,
        identity: SiteIdentity,
        actuals: &[ParameterBinding],
    ) -> Result<usize, BundleError> {
        let id = self.mount.bundle.instances.len();
        self.check_staging_frames(id + 1)?;
        let original = self
            .mount
            .bundle
            .instances
            .get(site.instance)
            .ok_or(rom::INVALID)?;
        let mut frame = Instance {
            owner: original.owner,
            identity,
            state_scope: original.state_scope,
            lexical_parent: Some(site.instance),
            caller: original.caller,
            theme_parent: site.theme_parent,
            ..Instance::default()
        };
        for &actual in actuals {
            let inputs = style::Inputs::app(
                self.mount,
                self.store,
                Some(actual.source),
                actual.theme_parent,
                None,
            );
            let value = style::owned(
                &self.mount.bundle.program,
                actual.binding,
                &inputs,
                self.tree,
            )
            .unwrap_or_default();
            frame.parameters.insert(actual.slot, value);
        }
        frame.actuals.extend_from_slice(actuals);
        self.mount.bundle.instances.push(frame);
        Ok(id)
    }

    #[inline(never)]
    fn enter_component_node(
        &mut self,
        index: usize,
        site: Site,
    ) -> Result<(FinishComponent, Site), BundleError> {
        let owner = self.owner(&site)?;
        let record = owner.records.get(index).ok_or(rom::INVALID)?;
        let handle = self
            .mount
            .bundle
            .program
            .string(record.handle)
            .map(SmolStr::new);
        let body = owner.children(index).find_map(|(body, item)| {
            (item.tag == rom::NODE_BODY
                && owner.children(body).any(|(_, child)| child.tag == rom::ON))
            .then_some(body)
        });
        let Some((&callee, ports)) = owner.payload(record).split_first() else {
            return Err(rom::INVALID.into());
        };
        let callee = u16::try_from(callee).map_err(|_| rom::INVALID)?;
        let before = self.mount.bundle.nodes.len();
        let caller = (site.instance, index);
        let mut root_directives = site.root_directives.clone();
        let inherited_directives = root_directives.len();
        root_directives.extend(owner.node_directives(index).filter_map(|(index, record)| {
            matches!(
                self.mount.bundle.program.string(record.symbol),
                Some(
                    "attach_to"
                        | "input_seat"
                        | "theme"
                        | "portal"
                        | "portal_host"
                        | "anchor_to"
                        | "visual_from"
                        | "focus"
                        | "focus_scope"
                        | "container"
                        | "scroll_scope"
                        | "flip"
                )
            )
            .then_some((site.instance, index))
        }));
        let metadata = self.mount.bundle.rom.attachments.get(owner.id, index);
        if metadata.is_some() {
            root_directives.push((site.instance, index));
        }
        let projects_theme = metadata.is_some_and(|m| !m.patches.is_empty())
            || root_directives[inherited_directives..]
                .iter()
                .any(|&(_, index)| {
                    self.mount
                        .bundle
                        .program
                        .string(owner.records[index].symbol)
                        == Some("theme")
                });
        let projects_directives = !root_directives.is_empty();
        let ports = super::ports::decode(self.mount, callee, ports)?;
        let instance = self.instance(
            callee,
            Some(caller),
            site.theme_parent,
            site.projection.map(|projection| projection.identity),
            &[],
        )?;
        let image = self.mount.bundle.rom.clone();
        let owner = &image.owners[&self.mount.bundle.instances[site.instance].owner];
        for (record, fill) in owner
            .children(index)
            .filter(|(_, r)| r.tag == rom::NODE_BODY)
            .flat_map(|(body, _)| owner.children(body))
            .filter(|(_, r)| r.tag == rom::FILL && !owner.payload(r).is_empty())
        {
            let mut branch = Branch {
                instance: site.instance,
                parent: site.parent,
                theme_parent: site.theme_parent,
                scope: site.scope,
                record,
                selected: NO_REF,
            };
            if owner.refs(fill).next().is_none_or(|binding| {
                owner.payload(fill) != [binding.dag]
                    || self
                        .mount
                        .bundle
                        .program
                        .dag(binding.dag)
                        .is_none_or(|dag| dag.result_ty != fret_loader::TY_BOOL_ID)
            }) {
                return Err(rom::INVALID.into());
            }
            branch.selected =
                if let Some(&v) = self.settled_branches.get(&branch.selection_key(self.mount)) {
                    v
                } else {
                    branch.select(owner, |dag| self.condition(&site, dag))?
                };
            if branch.selected == NO_REF {
                self.mount.bundle.instances[instance]
                    .inactive_fills
                    .push(record);
            }
            self.branches.push(branch);
        }
        if projects_theme || site.parent.is_none() {
            self.slot_theme_roots.insert(
                instance,
                SlotThemeRoot {
                    first: before,
                    parent: site.parent,
                },
            );
        }
        for port in ports {
            if self
                .ports
                .insert(
                    (site.instance, port.slot),
                    super::ports::Read {
                        instance,
                        output: port.output,
                        ty: port.ty,
                        guards: site.gates.clone(),
                    },
                )
                .is_some()
            {
                return Err(rom::INVALID.into());
            }
        }
        let callee_site = Site {
            instance,
            caller: Some(caller),
            projection: None,
            controller: self
                .controller(callee)
                .map(|tag| (tag, instance))
                .or(site.controller),
            wrapped_symbol: self.wrapped_symbol(callee).or(site.wrapped_symbol),
            root_directives,
            ..site.clone()
        };
        let finish = FinishComponent {
            index,
            site,
            callee,
            instance,
            before,
            first_scope: self.scopes.len(),
            body,
            handle,
            projects_directives,
        };
        Ok((finish, callee_site))
    }

    #[inline(never)]
    fn finish_component_node(&mut self, finish: FinishComponent) -> Result<(), BundleError> {
        let FinishComponent {
            index,
            site,
            callee,
            instance,
            before,
            first_scope,
            body,
            handle,
            projects_directives,
        } = finish;
        self.mount
            .finish_state_handles(&mut self.attachments, instance)?;
        for (&(caller, slot), read) in &self.ports {
            if caller == site.instance
                && read.instance == instance
                && let super::ports::Output::Component(binding) = read.output
                && let Some(value) = binding
                    .slot
                    .and_then(|slot| self.mount.bundle.instances[instance].values.get(&slot))
                    .cloned()
            {
                self.mount.bundle.instances[caller]
                    .parameters
                    .insert(slot, value);
            }
        }
        if projects_directives
            && self
                .mount
                .bundle
                .nodes
                .iter()
                .skip(before)
                .filter(|node| node.parent == site.parent)
                .nth(1)
                .is_some()
        {
            return Err(super::mount_error(
                "E205",
                "component directive requires one retained root",
            ));
        }
        self.link_call_parts(index, &site, instance, before, first_scope)?;
        if handle.is_some() || body.is_some() {
            // The caller binds its handle and wrapped events to the first
            // retained root, including when the component currently has none.
            for scope in &mut self.scopes[first_scope..] {
                scope.local &= scope.first_node != before;
            }
        }
        if let Some(body) = body
            && self.mount.bundle.nodes.len() > before
            && self
                .mount
                .bundle
                .rom
                .owners
                .get(&callee)
                .is_some_and(|owner| owner.children(0).any(|(_, r)| r.tag == rom::WRAPS))
        {
            self.mount
                .bundle
                .lifecycle
                .events
                .event_sites
                .push(super::events::Site {
                    node: before,
                    frame: site.instance,
                    theme_parent: site.theme_parent,
                    body,
                    native: Some(callee),
                });
        }
        if let Some(handle) = handle
            && let Some(node) = self.mount.bundle.nodes.get(before)
        {
            self.attachments.publish_handle(node.node, before);
            self.mount.bundle.instances[site.instance].bind_handle(handle, node.node);
        }
        Ok(())
    }

    #[inline(never)]
    fn enter_primitive_node(
        &mut self,
        index: usize,
        site: &Site,
    ) -> Result<Option<(usize, Site)>, BundleError> {
        let owner = self.owner(site)?;
        let record = owner.records.get(index).ok_or(rom::INVALID)?;
        let handle = self
            .mount
            .bundle
            .program
            .string(record.handle)
            .map(SmolStr::new);
        self.check_staging_nodes(self.mount.bundle.nodes.len() + 1)?;
        let bundle = self.mount.bundle.program.clone();
        let symbol = bundle.string(record.symbol).ok_or(rom::INVALID)?;
        let controller = site.controller.map(|(tag, _)| tag);
        let tag = controller.unwrap_or(symbol);
        let mut identity = site_identity(
            &self.mount.bundle.program,
            self.mount.bundle.instances[site.instance].identity,
            owner,
            index,
        )?;
        if let Some(projection) = site.projection {
            identity = identity.scoped(projection.identity);
        }
        let defaults_key = (record.symbol, record.flags, controller);
        let secret = record.flags & rom::NODE_SECRET != 0;
        let authored_part = owner.children(index).find_map(|(_, part)| {
            if part.tag != rom::PART {
                return None;
            }
            Some((bundle.string(part.symbol)?, part.flags))
        });
        // A wrapper's root export belongs to its own skin or its own wrapped
        // controller (`self_part`). Only the caller or a slot can assign that
        // root a behavioral part in an enclosing control (`part_name`).
        let part_name = authored_part
            .filter(|_| site.controller.is_none())
            .filter(|(name, _)| !self.root_owns_part(site.parent, site.instance, name))
            .map(|(name, _)| SmolStr::new(name));
        let self_part = authored_part
            .filter(|(name, _)| {
                controller
                    .and_then(|tag| crate::schema::registered_tag(&self.mount.bundle.tags, tag))
                    .is_some_and(|spec| {
                        spec.wire_id() == 0 && spec.parts().iter().any(|part| part.name() == *name)
                    })
            })
            .map(|(name, _)| SmolStr::new(name));
        let site_key = (owner.id, index);
        let local = controller.is_none() && site.root_directives.is_empty();
        let linked = local
            .then(|| self.primitives.get(&site_key).cloned())
            .flatten();
        let mut writebacks = Vec::new();
        let mut portal_host = false;
        let mut cacheable = false;
        let (mut props, body) = if let Some(linked) = &linked {
            let mut props = linked.props.clone();
            for prop in &mut props {
                prop.instance = site.instance;
            }
            (props, linked.body)
        } else {
            let actuals = self.projected_actuals(owner, index, site.instance);
            cacheable = local
                && actuals.iter().all(|(_, a)| a.flags & 3 < 2)
                && !actual_records(owner, index).any(|(_, r)| r.tag == rom::ROOT_SPREAD);
            // Walk backwards so the last supplied declaration wins, preserving
            // declaration order for aliases and overlapping style shorthands.
            let mut seen = FxHashSet::default();
            let mut props = Vec::with_capacity(actuals.len());
            for (instance, actual) in actuals.into_iter().rev() {
                if !self.has_actual(instance, actual) {
                    continue;
                }
                if let Some(name) = actual.value.property_name(&bundle) {
                    let property = style::property_key(tag, name);
                    let winner = seen.insert(property.clone());
                    // Validate every writer, including one shadowed by an override.
                    if let Some(binding) = self.write_channel(instance, actual) {
                        if secret && !binding.fields.is_empty() {
                            return Err(super::mount_error(
                                "E410",
                                "secret text editor cannot bind a composite field projection; bind a dedicated string state or host path",
                            ));
                        }
                        if winner {
                            writebacks.push((property, binding));
                        }
                    }
                    if !winner {
                        continue;
                    }
                }
                props.push(super::Property::linked(actual.value, instance));
            }
            props.reverse();
            writebacks.reverse();
            let owner = self.owner(site)?;
            let mut body = None;
            for (directive, _) in owner.node_directives(index) {
                collect_directive(
                    owner,
                    directive,
                    site.instance,
                    &bundle,
                    &mut props,
                    &mut portal_host,
                    &SmallVec::new(),
                );
            }
            for (child, _) in owner
                .children(index)
                .filter(|(_, record)| record.tag == rom::NODE_BODY)
            {
                collect_body(
                    owner,
                    child,
                    site.instance,
                    &mut props,
                    &bundle,
                    &mut portal_host,
                    SmallVec::new(),
                );
                body = Some(child);
            }
            (props, body)
        };
        let owner = self.owner(site)?;
        let mut metadata = self
            .mount
            .bundle
            .rom
            .attachments
            .get(owner.id, index)
            .cloned()
            .unwrap_or_default();
        let own_controller = controller
            .and_then(|name| crate::schema::registered_tag(&self.mount.bundle.tags, name))
            .map(|spec| spec.wire_id())
            .filter(|&id| id != 0);
        for &(instance, directive) in site.root_directives.iter().rev() {
            let owner = &self.mount.bundle.rom.owners[&self.mount.bundle.instances[instance].owner];
            if let Some(outer) = self.mount.bundle.rom.attachments.get(owner.id, directive) {
                metadata.merge(outer, instance, own_controller)?;
                continue;
            }
            collect_directive(
                owner,
                directive,
                instance,
                &bundle,
                &mut props,
                &mut portal_host,
                &SmallVec::new(),
            );
        }
        let event_body = linked.as_ref().map_or_else(
            || body.filter(|&body| owner.children(body).any(|(_, item)| item.tag == rom::ON)),
            |p| p.event_body,
        );
        let tag = SmolStr::new(tag);
        let spec = crate::schema::registered_tag(&self.mount.bundle.tags, &tag);
        let registered_tag = spec.and_then(|spec| {
            let index = self
                .mount
                .bundle
                .tags
                .iter()
                .position(|tag| std::ptr::eq(tag, spec))?;
            std::num::NonZeroU32::new(u32::try_from(index + 1).ok()?)
        });
        if linked.is_none() {
            for prop in &mut props {
                prop.capture = style::Capture::link(spec, &tag, &bundle, prop.binding);
            }
        }
        let host_container = tag == "host_slot" || spec.is_some();
        let node_record = u32::try_from(index).map_err(|_| QUOTA)?;
        if let Some(spec) = spec {
            validate_host_properties(&bundle, spec, &props, (owner.id, node_record))?;
        }
        let mut initial = |name| {
            if let Some(record) = &linked {
                (name == "key")
                    .then_some(record.key)
                    .flatten()
                    .map(|i| &props[i])
            } else {
                props
                    .iter()
                    .rev()
                    .find(|prop| bundle.string(prop.binding.name) == Some(name))
            }
            .and_then(|prop| {
                let input =
                    style::Inputs::app(self.mount, self.store, Some(prop.instance), None, None);
                style::owned(&self.mount.bundle.program, prop.binding, &input, self.tree)
            })
        };
        let node_key = initial("key");
        let host_slot = if tag == "host_slot" {
            let Some(key) = node_key
                .as_ref()
                .and_then(UiValue::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Err(super::mount_error(
                    "E205",
                    "host_slot requires a non-empty literal key",
                ));
            };
            Some(SmolStr::new(key))
        } else {
            None
        };
        let input_role = match initial("@input_seat:").or_else(|| initial("@input_seat:seat")) {
            Some(UiValue::Str(role)) => {
                if !self
                    .input_roles
                    .iter()
                    .any(|(name, _)| name == role.as_ref())
                {
                    return Err(BundleError::UnknownInputSeatRole);
                }
                Some(SmolStr::new(role.as_ref()))
            }
            _ => site.parent.map_or_else(
                || site.boundary_input_role.clone(),
                |parent| self.mount.bundle.nodes[parent].input_role.clone(),
            ),
        };
        let has_theme = !metadata.patches.is_empty()
            || linked.is_none()
                && props.iter().any(|p| {
                    self.mount.bundle.program.string(p.binding.name) == Some("@theme:apply")
                });
        let visual_sources = if linked.is_some() {
            Vec::new()
        } else {
            style::visual_sources(&bundle, &props)
        };
        let defaults = self.defaults.entry(defaults_key).or_insert_with(|| {
            let (mut kind, mut style) = style::primitive(symbol, defaults_key.1);
            let spec = spec.or_else(|| crate::schema::builtin_tag(&tag));
            let mut semantics = spec.and_then(|spec| spec.bundle_defaults(&mut kind, &mut style));
            if secret {
                style.overflow_x = fret_core::layout::Overflow::Clip;
                style.overflow_y = fret_core::layout::Overflow::Clip;
                semantics
                    .get_or_insert_default()
                    .flags
                    .insert(SemanticsFlags::SECRET);
            }
            Arc::new(NodeDefaults {
                kind,
                style,
                semantics,
                editor: style::text_editor_config(symbol),
                scroll_container: matches!(symbol, "scroll" | "scroll_view"),
                scroll_view: symbol == "scroll_view",
            })
        });
        let admitted = defaults.admit_node(
            self.tree,
            None,
            &defaults.kind,
            // Entering-only candidates skip projection. Their live admission
            // seeds the resting style and takes ownership of its foreground.
            linked
                .as_ref()
                .filter(|_| self.entering.is_none())
                .and_then(|record| record.initial.as_deref()),
            Some(site.parent_node),
            node_key.as_ref().and_then(UiValue::as_str),
        )?;
        let node = admitted.id;
        let item_group = metadata.group;
        if item_group {
            self.tree.set_item_group(node, true);
        }
        if site.theme_parent != site.parent {
            let parent = site.theme_parent.map_or(self.mount.bundle.root, |index| {
                self.mount.bundle.nodes[index].node
            });
            self.tree.set_node_theme_parent(node, Some(parent));
        }
        let theme_scope = has_theme
            .then(|| initial_theme_scope(self.tree, node))
            .transpose()?;
        let parent = self.mount.bundle.nodes.len();
        if spec.is_some_and(crate::patch::TagSpec::is_part_boundary) {
            let scope = site.controller.map_or(site.instance, |(_, scope)| scope);
            self.controller_scopes
                .insert(parent, self.mount.bundle.instances[scope].state_scope);
        }
        let owner =
            &self.mount.bundle.rom.owners[&self.mount.bundle.instances[site.instance].owner];
        let visual_parts = owner
            .children(index)
            .filter(|(_, r)| r.tag == rom::PART)
            .map(|(_, r)| r.symbol)
            .collect::<SmallVec<[u32; 1]>>();
        let parts = owner
            .children(index)
            .filter(|(_, record)| record.tag == rom::PART && record.flags == 1)
            .map(|(_, part)| part.symbol)
            .collect::<SmallVec<[u32; 1]>>();
        if linked.is_none()
            && props
                .iter()
                .any(|prop| bundle.string(prop.binding.name) == Some("@portal:to"))
        {
            self.mount
                .bundle
                .lifecycle
                .structure
                .portal_sites
                .push(parent);
        }
        if linked.is_none()
            && props.iter().any(|prop| {
                matches!(
                    bundle.string(prop.binding.name),
                    Some("@attach_to:" | "@attach_to:target")
                )
            })
        {
            self.mount
                .bundle
                .lifecycle
                .structure
                .decorator_sites
                .push(parent);
        }
        if let Some(body) = event_body {
            self.mount
                .bundle
                .lifecycle
                .events
                .event_sites
                .push(super::events::Site {
                    node: parent,
                    frame: site.instance,
                    theme_parent: Some(parent),
                    body,
                    native: None,
                });
        }
        let wire = metadata.wire;
        if metadata.has_bindings() {
            self.mount
                .bundle
                .lifecycle
                .attachments
                .sites
                .insert(parent, metadata);
        }
        let (direct, features, initial) = if let Some(record) = linked {
            (record.direct, record.features, record.initial.clone())
        } else {
            let direct = style::DirectPlan::link(&bundle, &props);
            let features = super::dirty::Features::read(&props);
            let mut initial = None;
            if cacheable
                && !host_container
                && !portal_host
                && visual_sources.is_empty()
                && props.iter().all(|p| {
                    p.instance == site.instance
                        && p.directive.is_none()
                        && p.guards.is_empty()
                        && p.binding.key.builtin().is_some()
                })
            {
                initial = style::InitialPlan::link(self.mount, &tag, &mut props);
                self.primitives.insert(
                    site_key,
                    Arc::new(PrimitiveRecord {
                        props: props.clone(),
                        body,
                        event_body,
                        direct,
                        features,
                        initial: initial.clone(),
                        key: props
                            .iter()
                            .rposition(|prop| bundle.string(prop.binding.name) == Some("key")),
                    }),
                );
            }
            (direct, features, initial)
        };
        let template = DisplayTemplate {
            structural_branch: site.structural_branch,
            item_group,
            record: node_record,
            tag,
            defaults: Arc::clone(defaults),
            input_role,
            direct,
            features,
            initial,
            props,
        };
        self.mount.bundle.nodes.push(Retained {
            wire,
            wrapped_symbol: site.wrapped_symbol,
            part_name,
            self_part,
            host_slot,
            host_container,
            registered_tag,
            positional: handle.is_none(),
            keyed_row: site.keyed_row,
            structural_branch: site.structural_branch,
            row_structural_branch: site.row_structural_branch,
            writebacks: writebacks.into_boxed_slice(),
            theme_parent: site.theme_parent,
            visual_sources,
            gates: site.gates.clone(),
            theme_scope,
            portal_host,
            secret,
            ..template.instantiate(admitted, identity, site.instance, site.parent)
        });
        for symbol in visual_parts {
            self.link_part_skin(parent, site.parent, site.instance, symbol);
        }
        if let Some(plan) = &self.mount.bundle.nodes[parent].initial {
            plan.prepare(self.mount, parent, self.tree, self.store);
        }
        self.mount.bind_attachment(parent, &mut self.attachments)?;
        if let Some(prior) = self.prior_layout {
            self.mount
                .stage_container_extents(parent, self.tree, self.store, prior);
        }
        for part in parts {
            self.publish_part(site.instance, part, parent)?;
        }
        let owner =
            &self.mount.bundle.rom.owners[&self.mount.bundle.instances[site.instance].owner];
        let record = &owner.records[index];
        if record.flags & rom::NODE_TEXT == 0 && !owner.payload(record).is_empty() {
            let rom = Arc::clone(&self.mount.bundle.rom);
            let owner = &rom.owners[&owner.id];
            let ports = owner.payload(record);
            super::ports::link_native(
                self.mount,
                self.store,
                self.tree,
                parent,
                ports,
                self.prior_state,
                &mut self.ports,
            )?;
        }
        if theme_scope.is_some() {
            self.mount.refresh_theme(parent, self.store, self.tree)?;
        }
        self.mount.refresh_hud_scale(parent, self.store, self.tree);
        if let Some(handle) = handle {
            self.attachments.publish_handle(node, parent);
            self.mount.bundle.instances[site.instance].bind_handle(handle, node);
        }
        if !self.check_scoped_isolation(Some(parent)) {
            return Ok(None);
        }
        let Some(body) = body else {
            return Ok(None);
        };
        if self
            .mount
            .bundle
            .dormant_children
            .contains(&identity.reload)
        {
            return Ok(None);
        }
        if let Some(defer) = self.defer_children
            && wire.is_present()
            && let Some(role) = self.mount.bundle.nodes[parent].part_name.as_deref()
            && (self.mode.replaces_image()
                || self
                    .prior_state
                    .is_none_or(|prior| prior.node(&self.mount.bundle.nodes[parent]).is_none()))
            && defer(identity.reload, wire.controller_id(), role)
        {
            self.mount.scratch.deferred_parts.push(parent);
            return Ok(None);
        }
        Ok(Some((
            body,
            Site {
                parent: Some(parent),
                parent_node: node,
                gates: site.gates.clone(),
                theme_parent: Some(parent),
                controller: None,
                wrapped_symbol: None,
                root_directives: SmallVec::new(),
                ..site.clone()
            },
        )))
    }

    /// Resolve a part in the publishing scope, even when its endpoint belongs
    /// to a projected slot or a different component. Keep cached templates local.
    fn link_part_skin(
        &mut self,
        endpoint: usize,
        mut parent: Option<usize>,
        instance: usize,
        symbol: u32,
    ) {
        let scope = self.mount.bundle.instances[instance].state_scope;
        let mut inherited = Vec::new();
        while let Some(host) = parent {
            let source = &self.mount.bundle.nodes[host];
            if self.mount.bundle.instances[source.instance].state_scope != scope {
                break;
            }
            if self.mount.bundle.nodes[endpoint]
                .props()
                .iter()
                .any(|p| p.capture == (style::Capture::SkinPart { symbol, host }))
            {
                parent = source.parent;
                continue;
            }
            for prop in source.props() {
                if prop.binding.key
                    == style::PropKey::Builtin(fret_loader::schema::BuiltinProp::Skin)
                    && !matches!(prop.capture, style::Capture::SkinPart { .. })
                    && self.mount.skin_has_part(prop.binding.dag, symbol)
                {
                    let mut linked = prop.clone();
                    linked.instance = source.prop_instance(prop);
                    linked.capture = style::Capture::SkinPart { symbol, host };
                    inherited.push(linked);
                }
            }
            parent = source.parent;
        }
        if !inherited.is_empty() {
            let node = &mut self.mount.bundle.nodes[endpoint];
            node.detach_properties();
            node.props.splice(..0, inherited);
            node.features.relink(&node.props);
            node.direct = style::DirectPlan::link(&self.mount.bundle.program, &node.props);
        }
    }

    fn link_call_parts(
        &mut self,
        call: usize,
        site: &Site,
        callee: usize,
        root: usize,
        first_scope: usize,
    ) -> Result<(), BundleError> {
        let frame = &self.mount.bundle.instances[site.instance];
        let caller = frame.state_scope;
        let rom = Arc::clone(&self.mount.bundle.rom);
        let owner = &rom.owners[&frame.owner];
        let records: SmallVec<[_; 4]> = owner
            .children(call)
            .flat_map(|(index, item)| {
                let direct = (item.tag == rom::PART).then_some((index, item));
                direct
                    .into_iter()
                    .chain(owner.children(index).filter(move |(_, child)| {
                        item.tag == rom::NODE_BODY
                            && matches!(
                                child.tag,
                                rom::EXPORT_PART | rom::OVERRIDE_PART | rom::COMMAND_CONTEXT
                            )
                    }))
            })
            .collect();
        let links_parts = records.iter().any(|(_, record)| {
            matches!(record.tag, rom::EXPORT_PART | rom::OVERRIDE_PART)
                || record.tag == rom::PART && !owner.payload(record).is_empty()
        });
        if !records.is_empty() {
            for scope in &mut self.scopes[first_scope..] {
                // Forwarding and overrides can see any callee endpoint. A
                // direct part or command context is attached to the root.
                scope.local &= !links_parts && scope.first_node != root;
            }
        }
        for (index, record) in records {
            if record.tag == rom::COMMAND_CONTEXT {
                if let Some(node) = self.mount.bundle.nodes.get_mut(root) {
                    node.detach_properties();
                    collect_command_context(
                        owner,
                        index,
                        site.instance,
                        &SmallVec::new(),
                        &mut node.props,
                    );
                    node.features.relink(&node.props);
                    node.direct = style::DirectPlan::CASCADE;
                }
                continue;
            }
            let endpoints = match (record.tag, owner.payload(record)) {
                (rom::OVERRIDE_PART, []) => {
                    self.public_parts.get(&(callee, record.symbol)).cloned()
                }
                (rom::PART | rom::EXPORT_PART, &[inner]) => {
                    self.public_parts.get(&(callee, inner)).cloned()
                }
                (rom::PART, []) if root < self.mount.bundle.nodes.len() => {
                    Some(SmallVec::from_slice(&[root]))
                }
                _ => return Err(rom::INVALID.into()),
            }
            .unwrap_or_default();
            if record.tag == rom::OVERRIDE_PART {
                let watch_owner = self
                    .mount
                    .bundle
                    .lifecycle
                    .attachments
                    .sites
                    .get(&root)
                    .and_then(|metadata| metadata.caller_base(site.instance))
                    .map(|base| super::attachments::WatchOwner { node: root, base });
                for endpoint in endpoints {
                    self.mount
                        .bundle
                        .lifecycle
                        .structure
                        .caller_styles
                        .entry(endpoint)
                        .or_default()
                        .push(CallerStyle {
                            watch_owner,
                            instance: site.instance,
                            record: index,
                            theme_parent: site.theme_parent,
                        });
                }
            } else {
                let name = SmolStr::new(
                    self.mount
                        .bundle
                        .program
                        .string(record.symbol)
                        .ok_or(rom::INVALID)?,
                );
                for &endpoint in &endpoints {
                    self.link_part_skin(endpoint, site.parent, site.instance, record.symbol);
                    let local = record.tag == rom::PART
                        && (record.flags == 0 || owner.payload(record).is_empty());
                    let forwarded = !local
                        && self.forwarded_behavior_part(
                            endpoint,
                            root,
                            caller,
                            record.tag == rom::PART,
                            record.flags != 0,
                        );
                    if (local || forwarded)
                        && !self.root_owns_part(
                            self.mount.bundle.nodes[endpoint].parent,
                            site.instance,
                            name.as_str(),
                        )
                        && style::gates_pass(
                            self.mount,
                            &self.mount.bundle.nodes[endpoint].gates,
                            self.store,
                            self.tree,
                            endpoint,
                        )
                    {
                        self.mount.set_visual_part_name(endpoint, name.clone())?;
                    }
                }
                if record.tag != rom::PART || record.flags != 0 {
                    let symbol = record.symbol;
                    for endpoint in endpoints {
                        self.publish_part(site.instance, symbol, endpoint)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn nearest_controller(&self, node: Option<usize>) -> Option<(usize, usize)> {
        std::iter::successors(node, |&index| self.mount.bundle.nodes[index].parent)
            .find_map(|index| Some((index, *self.controller_scopes.get(&index)?)))
    }

    // A component inside a slot may export its own skin part with the same name
    // as an exclusive endpoint already claimed by the wrapping controller root.
    // Keep the export local. Duplicates authored by the controller still fail validation.
    fn root_owns_part(&self, parent: Option<usize>, instance: usize, name: &str) -> bool {
        let Some((index, scope)) = self.nearest_controller(parent) else {
            return false;
        };
        let root = &self.mount.bundle.nodes[index];
        scope != self.mount.bundle.instances[instance].state_scope
            && root.self_part.as_deref() == Some(name)
            && crate::schema::registered_tag(&self.mount.bundle.tags, &root.tag).is_some_and(
                |spec| {
                    spec.parts()
                        .iter()
                        .any(|part| part.name() == name && part.max_count() == Some(1))
                },
            )
    }

    fn forwarded_behavior_part(
        &self,
        endpoint: usize,
        callee_root: usize,
        caller: usize,
        is_part: bool,
        exported: bool,
    ) -> bool {
        match self.nearest_controller(Some(endpoint)) {
            // A nested controller root tracks its own role via `self_part`. An
            // unexported `as part X = Y` always targets the enclosing controller,
            // whereas `as export part` / `export part` binds only when the
            // enclosing controller itself owns the call.
            Some((root, _)) if root == endpoint => {
                (is_part && !exported)
                    || self
                        .nearest_controller(self.mount.bundle.nodes[root].parent)
                        .is_some_and(|(_, scope)| scope == caller)
            }
            boundary => is_part && boundary.is_none_or(|(root, _)| root < callee_root),
        }
    }

    fn publish_part(
        &mut self,
        instance: usize,
        symbol: u32,
        endpoint: usize,
    ) -> Result<(), BundleError> {
        let frame = &self.mount.bundle.instances[instance];
        let owner = &self.mount.bundle.rom.owners[&frame.owner];
        let part = |symbol| {
            self.mount
                .bundle
                .program
                .string(symbol)
                .map(|name| blake3_64(name.as_bytes()))
                .ok_or(rom::INVALID)
        };
        let owner_name = self
            .mount
            .bundle
            .program
            .string(owner.name)
            .ok_or(rom::INVALID)?;
        let component = match owner_name.rsplit_once('#') {
            Some((name, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7")) => name,
            _ => owner_name,
        };
        let name = (blake3_64(component.as_bytes()), part(symbol)?);
        let endpoints = self
            .public_parts
            .entry((frame.state_scope, symbol))
            .or_default();
        if !endpoints.contains(&endpoint) {
            endpoints.push(endpoint);
        }
        let names = &mut self.mount.bundle.nodes[endpoint].parts;
        if !names.contains(&name) {
            names.push(name);
        }
        Ok(())
    }

    fn projected_actuals(
        &self,
        owner: &Owner,
        record: usize,
        instance: usize,
    ) -> SmallVec<[(usize, Actual); 8]> {
        let mut actuals = SmallVec::new();
        for (index, record) in actual_records(owner, record) {
            match record.tag {
                rom::ACTUAL => {
                    actuals.extend(
                        actual_bindings(owner, index, record).map(|actual| (instance, actual)),
                    );
                }
                rom::ROOT_SPREAD => {
                    self.for_each_root_actual(instance, owner, record, &mut |caller, actual| {
                        actuals.push((caller, actual));
                    })
                }
                _ => (),
            }
        }
        actuals
    }

    fn for_each_root_actual(
        &self,
        mut instance: usize,
        target: &Owner,
        spread: &rom::Record,
        append: &mut impl FnMut(usize, Actual),
    ) {
        // Each actual must pass one complete partition at every call site.
        // Keep the chain linear even if an image repeats overlapping spreads.
        let mut path = SmallVec::<[(&Owner, usize); 4]>::new();
        while let Some(frame) = self.mount.bundle.instances.get(instance) {
            let Some((caller, call)) = frame.caller else {
                break;
            };
            let Some(owner) = self.mount.bundle.rom.owners.get(&frame.owner) else {
                break;
            };
            let Some(caller_owner) = self
                .mount
                .bundle
                .instances
                .get(caller)
                .and_then(|frame| self.mount.bundle.rom.owners.get(&frame.owner))
            else {
                break;
            };
            let mut forwarded = false;
            for (index, record) in actual_records(caller_owner, call) {
                forwarded |= record.tag == rom::ROOT_SPREAD;
                if record.tag == rom::ACTUAL {
                    for actual in actual_bindings(caller_owner, index, record) {
                        if parameter_records(owner)
                            .any(|(_, param)| param.symbol == actual.value.name)
                        {
                            continue;
                        }
                        let allows = |owner: &Owner, r: &rom::Record, key: style::PropKey| {
                            let caps = key.builtin().map_or(0, |key| key.root_caps());
                            r.flags == 0
                                || (caps != 0
                                    && caps & !r.flags == 0
                                    && !owner.payload(r).iter().any(|&symbol| {
                                        let excluded = self.mount.bundle.program.string(symbol);
                                        key.builtin().is_some_and(|key| {
                                            fret_loader::schema::root_keys(key.as_str())
                                                .any(|atom| Some(atom) == excluded)
                                        })
                                    }))
                        };
                        let forwarded = |key| {
                            allows(target, spread, key)
                                && path.iter().all(|&(owner, site)| {
                                    actual_records(owner, site).any(|(_, r)| {
                                        r.tag == rom::ROOT_SPREAD && allows(owner, r, key)
                                    })
                                })
                        };
                        if forwarded(actual.value.key) {
                            append(caller, actual);
                        } else if let Some(key) = actual.value.key.builtin() {
                            for atom in fret_loader::schema::root_atoms(key.as_str()) {
                                let projected = style::PropKey::read(atom);
                                if projected != actual.value.key && forwarded(projected) {
                                    let mut split = actual;
                                    split.value.key = projected;
                                    append(caller, split);
                                }
                            }
                        }
                    }
                }
            }
            if !forwarded {
                break;
            }
            path.push((caller_owner, call));
            instance = caller;
        }
    }

    fn write_channel(&mut self, instance: usize, actual: Actual) -> Option<WriteChannel> {
        if actual.flags & 3 < 2 {
            return None;
        }
        let (opcode, slot, fields) = self.actual_source(instance, actual.value)?;
        let mut channel = match opcode {
            OP_LOAD_PARAM | OP_LOAD_CONTEXT => self.mount.channel(instance, slot)?.clone(),
            OP_LOAD_EXTERN => {
                let external = self.mount.bundle.bus.externs.get(&slot)?;
                if external.descriptor.flags() & fret_loader::EXTERN_FLAG_READONLY != 0 {
                    return None;
                }
                let path = external.path;
                if !self.store.is_host_source(path)
                    || (self.mount.bundle.sandbox.is_some()
                        && self.store.privacy(path) == Some(crate::PathPrivacy::Secret))
                {
                    return None;
                }
                WriteChannel {
                    target: WriteTarget::Extern(path),
                    commit: CommitPolicy::Change,
                    fields: SmallVec::new(),
                }
            }
            OP_LOAD_STATE => {
                let state_scope = self.mount.bundle.instances.get(instance)?.state_scope;
                let is_local = self
                    .mount
                    .bundle
                    .instances
                    .get(state_scope)
                    .is_some_and(|frame| {
                        frame.values.contains_key(&slot)
                            || self
                                .mount
                                .bundle
                                .rom
                                .survivor_keys
                                .contains_key(&(frame.owner, slot))
                    });
                let target_instance =
                    if !is_local && self.mount.bundle.rom.global_owners.contains_key(&slot) {
                        usize::MAX
                    } else {
                        state_scope
                    };
                WriteChannel {
                    target: WriteTarget::State {
                        instance: target_instance,
                        slot,
                    },
                    commit: CommitPolicy::Change,
                    fields: SmallVec::new(),
                }
            }
            _ => return None,
        };
        channel.fields.extend(fields);
        channel.commit = match actual.flags >> 2 {
            0 => channel.commit,
            1 => CommitPolicy::Change,
            2 => CommitPolicy::Blur,
            4 => CommitPolicy::Enter,
            _ => return None,
        };
        Some(channel)
    }

    fn has_actual(&mut self, instance: usize, actual: Actual) -> bool {
        if actual.flags & 3 == 3
            && let Some((OP_LOAD_PARAM | OP_LOAD_CONTEXT, slot, _)) =
                self.actual_source(instance, actual.value)
        {
            // An omitted state-backed port is uncontrolled at its declaration,
            // but its local channel is a live target for downstream bindings.
            return self.mount.provided(instance, slot)
                || self.mount.channel(instance, slot).is_some();
        }
        true
    }

    // Forwarding can choose a place with a structured branch on channel supply.
    // Other branches are ordinary value expressions and never supply a writer.
    fn actual_source(
        &mut self,
        instance: usize,
        binding: Binding,
    ) -> Option<(u8, u16, SmallVec<[ValueField; 2]>)> {
        let dag = self.mount.bundle.program.dag(binding.dag)?;
        let ops = dag.ops.as_chunks::<8>().0;
        let operands = |op: &[u8; 8]| {
            [
                u16::from_le_bytes([op[2], op[3]]),
                u16::from_le_bytes([op[4], op[5]]),
                u16::from_le_bytes([op[6], op[7]]),
            ]
        };
        let mut index = ops.len().checked_sub(1)?;
        let mut fields = SmallVec::new();
        loop {
            let op = ops.get(index)?;
            let [a, b, c] = operands(op);
            let next = match op[0] {
                OP_LOAD_PARAM | OP_LOAD_CONTEXT | OP_LOAD_EXTERN | OP_LOAD_STATE => {
                    fields.reverse();
                    return Some((op[0], a, fields));
                }
                OP_FIELD_OR_TUPLE_GET if op[1] & 7 == 1 => {
                    let ordinal = usize::from(b);
                    let ty = *dag.reg_types.get(usize::from(a))? & !NULLABLE_TYPE_BIT;
                    let name = self
                        .mount
                        .bundle
                        .record_fields
                        .get(&ty)
                        .and_then(|fields| fields.get(ordinal))
                        .cloned();
                    fields.push(ValueField { ordinal, name });
                    a
                }
                OP_INDEX_LIST if op[1] & 7 == 3 => {
                    let inputs =
                        style::Inputs::app(self.mount, self.store, Some(instance), None, None);
                    let ordinal = super::vm::evaluate_with(
                        &self.mount.bundle.program,
                        binding.dag,
                        &inputs,
                        self.tree,
                        |result, _| {
                            let value = result.register_value(b)?;
                            if let Some(value) = value.as_u64() {
                                usize::try_from(value).ok()
                            } else {
                                usize::try_from(value.as_i64()?).ok()
                            }
                        },
                    )
                    .ok()
                    .flatten()?;
                    fields.push(ValueField {
                        ordinal,
                        name: None,
                    });
                    a
                }
                OP_SELECT if a == b => a,
                OP_PHI_MERGE => {
                    let branch = ops
                        .get(usize::from(c))
                        .filter(|op| op[0] == OP_BRANCH_FALSE)?;
                    let test = ops.get(usize::from(operands(branch)[0]))?;
                    if test[0] != OP_IS_PROVIDED {
                        return None;
                    }
                    let [slot, ..] = operands(test);
                    if self.mount.provided(instance, slot) {
                        a
                    } else {
                        b
                    }
                }
                _ => return None,
            };
            if usize::from(next) >= index {
                return None;
            }
            index = usize::from(next);
        }
    }

    #[inline(never)]
    fn enter_loop(
        &mut self,
        index: usize,
        site: Site,
    ) -> Result<Option<Box<LoopFrame>>, BundleError> {
        let owner = self.owner(&site)?;
        let record = owner.records.get(index).ok_or(rom::INVALID)?;
        let &[source, key, body, item_slot, index_slot, lo, hi] = owner.payload(record) else {
            return Err(rom::INVALID.into());
        };
        let virtualized = record.flags & 1 != 0;
        if self.scoped && virtualized {
            self.non_isolated = true;
            return Ok(None);
        }
        if body as usize <= index || body as usize >= record.end {
            return Err(rom::INVALID.into());
        }
        let bundle = self.mount.bundle.program.clone();
        let max = {
            let mut bounds = owner.children(index).filter(|(_, record)| {
                record.tag == rom::DIRECTIVE_ATTACHMENT
                    && bundle.string(record.symbol) == Some("bounded")
            });
            if let Some((directive, _)) = bounds.next() {
                let mut bindings = owner.directive_bindings(directive);
                let binding = bindings.next().ok_or(rom::INVALID)?;
                if bounds.next().is_some()
                    || bindings.next().is_some()
                    || bundle.string(binding.name) != Some("@bounded:max")
                {
                    return Err(rom::INVALID.into());
                }
                let Some(crate::runtime::bundle::Constant {
                    ty: fret_loader::TY_INT_ID,
                    value: crate::runtime::bundle::ConstantValue::Bits(max),
                }) = rom::literal(&bundle, binding.dag)
                else {
                    return Err(rom::INVALID.into());
                };
                if (max as i64) <= 0 {
                    return Err(rom::INVALID.into());
                }
                max
            } else {
                u64::MAX
            }
        };
        let slot = |raw| {
            (raw != NO_REF)
                .then(|| u16::try_from(raw).map_err(|_| rom::INVALID))
                .transpose()
        };
        let (item_slot, index_slot) = (slot(item_slot)?, slot(index_slot)?);
        if item_slot.is_some() && item_slot == index_slot {
            return Err(rom::INVALID.into());
        }
        let outer = self
            .mount
            .bundle
            .instances
            .get(site.instance)
            .ok_or(rom::INVALID)?;
        let parent = site.parent.map_or_else(
            || site.parent_identity.unwrap_or(outer.identity),
            |parent| self.mount.bundle.nodes[parent].identity,
        );
        let duplicate_loop = record.duplicate_loop;
        let image_digest = bundle.header().content_blake3_128;
        let duplicate_group = duplicate_loop.then(|| {
            // Without authored correspondence, ordinals are valid only in this image.
            bundle
                .string(record.symbol)
                .and_then(|symbol| symbol.strip_prefix("loop-group:"))
                .map_or(image_digest.as_slice(), str::as_bytes)
        });
        let (group, loop_identity) = super::reload::loop_identity(
            u64::from(lo) | u64::from(hi) << 32,
            outer.identity.reload,
            parent.reload,
            site.projection.map(|projection| projection.identity.reload),
            record.loop_ordinal,
            duplicate_group,
        );
        let (_, streaming_loop_identity) = super::reload::loop_identity(
            u64::from(lo) | u64::from(hi) << 32,
            outer.identity.streaming,
            parent.streaming,
            site.projection
                .map(|projection| projection.identity.streaming),
            0,
            None,
        );
        let loop_identity = SiteIdentity {
            reload: loop_identity,
            streaming: scoped_identity(streaming_loop_identity, record.streaming_site),
        };
        let staging_limit = self.staging_limit();
        let deferred_frames = self.deferred_frames;
        let check_count = |mount: &MountedBundle, count| {
            MountLimitResource::check_bounded(count, max)?;
            // Every iteration creates a frame, but its body may emit zero or many nodes.
            let frames = mount
                .bundle
                .instances
                .len()
                .saturating_add(deferred_frames)
                .saturating_add(count);
            mount.check_mount_frames_with_limit(frames, staging_limit)
        };
        let (items, window) = if virtualized {
            let Some((
                adapter,
                snapshot,
                budget,
                item_ty,
                extents,
                AdmittedItems {
                    admitted,
                    occupants,
                    pins,
                    grid_placements,
                },
            )) = self.virtual_window(index, &site, source, loop_identity)?
            else {
                return Ok(None);
            };
            check_count(self.mount, occupants.len())?;
            (
                None,
                Some((
                    adapter,
                    snapshot,
                    VirtualWindow {
                        budget,
                        item_ty,
                        rows: Vec::with_capacity(occupants.len()),
                        recycling_reserved: false,
                        admitted,
                        identity: loop_identity,
                        parent: site.parent,
                        extents,
                        geometry: WindowGeometry::default(),
                        grid_placements,
                        edit_pins: pins,
                        max_items: max,
                    },
                    occupants,
                )),
            )
        } else {
            self.loop_dags.push(LoopRead::new(&site, source));
            let inputs = style::Inputs::app(
                self.mount,
                self.store,
                Some(site.instance),
                site.theme_parent,
                Some(self.tree),
            );
            let Some(items) = style::loop_items(&bundle, source, inputs, self.tree, |count| {
                check_count(self.mount, count)
            })?
            else {
                return Ok(None);
            };
            (Some(items), None)
        };
        let count = window.as_ref().map_or_else(
            || items.as_ref().map_or(0, |items| items.len()),
            |(_, _, _, occupants)| occupants.len(),
        );
        if !virtualized && let Some(scope) = site.scope {
            self.scopes[scope].keyed = Some(Box::new(super::reload::RetainedKeyedLoop::new(
                site.instance,
                site.parent_node,
                loop_identity,
                self.tree.children(site.parent_node).len(),
                [source, key],
                [item_slot, index_slot],
                max,
            )));
        }
        Ok(Some(Box::new(LoopFrame {
            event_start: self.mount.bundle.lifecycle.events.event_sites.len(),
            site,
            source,
            key,
            body: body as usize,
            item_slot,
            index_slot,
            virtualized,
            loop_identity,
            group,
            duplicate_group: duplicate_loop,
            items,
            window,
            count,
            ordinal: 0,
            duplicates: BTreeMap::new(),
            active_row: None,
        })))
    }

    #[inline(never)]
    fn step_loop(&mut self, frame: &mut LoopFrame) -> Result<Option<(usize, Site)>, BundleError> {
        if let Some((id, _, _)) = frame.active_row {
            self.mount.finish_state_handles(&mut self.attachments, id)?;
        }
        if let Some((id, first, _)) = frame.active_row
            && !frame.virtualized
            && let Some(scope) = frame.site.scope
            && let Some(keyed) = &mut self.scopes[scope].keyed
        {
            keyed.finish_row(
                first..self.mount.bundle.nodes.len(),
                id..self.mount.bundle.instances.len(),
                self.mount,
                frame.site.parent,
            );
        }
        if frame.ordinal == 1
            && frame.count >= 2
            && !frame.site.keyed_row
            && (self.cold_display || self.defer_display && self.prior_state.is_some())
            // Only the prototype has run since loop entry, including any
            // forwarded component handlers. Earlier siblings are irrelevant.
            && self.mount.bundle.lifecycle.events.event_sites.len() == frame.event_start
            && self.entering.is_none()
            && let Some(items) = &frame.items
            && let Some(scope) = frame.site.scope
        {
            let limit = self.staging_limit();
            let nodes = self.mount.bundle.nodes.len() + self.deferred_nodes;
            let frames = self.mount.bundle.instances.len() + self.deferred_frames;
            if self.mount.defer_display_rows(
                &mut self.scopes[scope],
                self.tree,
                self.store,
                self.prior_state,
                items,
                |extra_nodes, extra_frames| {
                    MountLimitResource::Nodes.check(nodes.saturating_add(extra_nodes), limit)?;
                    MountLimitResource::Frames.check(frames.saturating_add(extra_frames), limit)
                },
            )? {
                if self.cold_display {
                    // Insert before closing the expansion so its dense ranges
                    // own the new frames, nodes and sibling offsets exactly once.
                    self.mount
                        .insert_cold_rows(&mut self.scopes[scope], self.tree, self.store)?;
                    return Ok(None);
                }
                let (nodes, frames) = self.scopes[scope].deferred_counts();
                self.deferred_nodes += nodes;
                self.deferred_frames += frames;
                return Ok(None);
            }
        }
        if let Some((id, first_node, row_ordinal)) = frame.active_row.take()
            && let Some((adapter, snapshot, window, occupants)) = &mut frame.window
        {
            let occupant = occupants.get(row_ordinal).ok_or(rom::INVALID)?.clone();
            {
                let generation = snapshot.generation();
                for index in first_node..self.mount.bundle.nodes.len() {
                    if self.mount.bundle.nodes[index].parent == frame.site.parent {
                        self.mount
                            .bundle
                            .virtual_row_roots
                            .entry(index)
                            .or_insert_with(|| VirtualRowRoot {
                                adapter: adapter.clone(),
                                generation,
                                frame: id,
                                region: occupant.region(window.budget),
                                occupant: occupant.clone(),
                            });
                    }
                }
            }
            let lease = self
                .mount
                .host
                .virtual_adapters
                .lease_admitted_key(adapter, occupant.key.clone())
                .ok_or(rom::INVALID)?;
            window.rows.push(VirtualRow {
                frames: id..self.mount.bundle.instances.len(),
                nodes: first_node..self.mount.bundle.nodes.len(),
                occupant,
                lease,
                public_geometry: self
                    .mount
                    .bundle
                    .nodes
                    .iter()
                    .skip(first_node)
                    .all(|node| !node.secret),
            });
        }
        let selected = self.entering.filter(|_| frame.site.scope == Some(0));
        if frame.ordinal >= selected.map_or(frame.count, <[_]>::len) {
            return Ok(None);
        }
        let ordinal = selected.map_or(frame.ordinal, |slots| slots[frame.ordinal].0);
        frame.ordinal += 1;
        let id = self.mount.bundle.instances.len();
        let (item, virtual_key, item_index) =
            if let Some((adapter, snapshot, window, occupants)) = &frame.window {
                let occupant = occupants.get(ordinal).ok_or(rom::INVALID)?;
                let value = occupant_value(snapshot, &window.edit_pins, occupant)?;
                let item = occupant.project_value(value, window.budget)?;
                let index = occupant.index()?;
                (
                    item,
                    Some((
                        adapter.as_str(),
                        snapshot.generation(),
                        occupant.key.clone(),
                    )),
                    index,
                )
            } else {
                (
                    frame
                        .items
                        .as_ref()
                        .and_then(|items| items.get(ordinal))
                        .ok_or(rom::INVALID)?
                        .clone(),
                    None,
                    UiValue::I64(i64::try_from(ordinal).map_err(|_| rom::INVALID)?),
                )
            };
        self.check_staging_frames(id + 1)?;
        let outer = self
            .mount
            .bundle
            .instances
            .get(frame.site.instance)
            .ok_or(rom::INVALID)?;
        let mut parameters = rustc_hash::FxHashMap::default();
        if let Some(slot) = frame.item_slot {
            parameters.insert(slot, item);
        }
        if let Some(slot) = frame.index_slot {
            parameters.insert(slot, item_index);
        }
        self.mount.bundle.instances.push(Instance {
            owner: outer.owner,
            state_scope: outer.state_scope,
            lexical_parent: Some(frame.site.instance),
            caller: outer.caller,
            theme_parent: frame.site.theme_parent,
            parameters,
            loop_inputs: Some(LoopInputs {
                frame: id,
                group: frame.group,
                duplicate_group: frame.duplicate_group,
                row_key: None,
                parent: frame.site.instance,
                source: (!frame.virtualized).then_some(frame.source),
                item: frame.item_slot,
                index: frame.index_slot,
            }),
            ..Instance::default()
        });
        let bundle = self.mount.bundle.program.clone();
        let input = style::Inputs::app(
            self.mount,
            self.store,
            Some(id),
            frame.site.theme_parent,
            Some(self.tree),
        );
        let key_hash = if let Some((adapter, generation, key)) = virtual_key {
            scoped_identity(
                virtual_key_hash(generation, &key).ok_or(rom::INVALID)?,
                blake3_64(adapter.as_bytes()),
            )
        } else {
            if ordinal == 0 || self.mount.bundle.rom.reads_keyed_table(&bundle, frame.key) {
                self.loop_dags.push(LoopRead {
                    instance: id,
                    ..LoopRead::new(&frame.site, frame.key)
                });
            }
            let value = style::owned_dag(&bundle, frame.key, &input, self.tree);
            if let Some(inputs) = &mut self.mount.bundle.instances[id].loop_inputs {
                inputs.row_key = value
                    .as_ref()
                    .and_then(|v| crate::ValueKey::try_from(v).ok())
                    .map(|key| (frame.key, key));
            }
            match value {
                Some(UiValue::Str(value)) => blake3_64(value.as_bytes()),
                Some(UiValue::I64(value)) => blake3_64(&value.to_le_bytes()),
                Some(UiValue::U64(value)) => blake3_64(&value.to_le_bytes()),
                _ => ordinal as u64,
            }
        };
        let duplicate = frame.duplicates.entry(key_hash).or_default();
        if let Some(selected) = selected {
            *duplicate = selected[frame.ordinal - 1].1;
        }
        if !frame.virtualized
            && let Some(scope) = frame.site.scope
            && let Some(keyed) = &mut self.scopes[scope].keyed
        {
            keyed.begin_row(key_hash, *duplicate);
        }
        let identity = row_identity(frame.loop_identity, key_hash, *duplicate);
        *duplicate += 1;
        self.mount.bundle.instances[id].identity = identity;
        let first_node = self.mount.bundle.nodes.len();
        frame.active_row = Some((id, first_node, ordinal));
        let row_site = Site {
            instance: id,
            keyed_row: true,
            // Only branches inside this slot can vary between its occupants.
            structural_branch: !frame.virtualized && frame.site.structural_branch,
            row_structural_branch: false,
            ..frame.site.clone()
        };
        Ok(Some((frame.body, row_site)))
    }

    fn virtual_window(
        &mut self,
        index: usize,
        site: &Site,
        source: u32,
        identity: SiteIdentity,
    ) -> Result<Option<AdmittedLoop>, BundleError> {
        let owner = self.owner(site)?;
        let bundle = self.mount.bundle.program.clone();
        let dag = bundle.dag(source).ok_or(rom::INVALID)?;
        let directive = owner
            .children(index)
            .flat_map(|(index, _)| owner.children(index))
            .find_map(|(index, record)| {
                (record.tag == rom::DIRECTIVE_ATTACHMENT
                    && bundle.string(record.symbol) == Some("virtual"))
                .then_some(index)
            })
            .ok_or(rom::INVALID)?;
        let bindings: SmallVec<[Binding; 8]> = owner.directive_bindings(directive).collect();
        let binding = |name| {
            bindings
                .iter()
                .find(|value| bundle.string(value.name) == Some(name))
        };
        let integer = |name, default| -> Result<usize, BundleError> {
            let Some(binding) = binding(name) else {
                return Ok(default);
            };
            let Some(crate::runtime::bundle::Constant {
                ty: fret_loader::TY_INT_ID,
                value: crate::runtime::bundle::ConstantValue::Bits(n),
            }) = rom::literal(&bundle, binding.dag)
            else {
                return Err(rom::INVALID.into());
            };
            usize::try_from(n as i64).map_err(|_| rom::INVALID.into())
        };
        let admitted_limit = self.mount.max_mount_nodes();
        let staging_limit = self.staging_limit();
        let capacity = integer("@virtual:capacity", admitted_limit)?;
        MountLimitResource::VirtualCapacity.check(capacity, staging_limit)?;
        let grid = binding("@virtual:col_extent").is_some();
        let budget = WindowBudget {
            rows: integer("@virtual:rows", capacity)?,
            columns: grid
                .then(|| integer("@virtual:cols", capacity))
                .transpose()?,
            cells: capacity,
            frozen_rows: integer("@virtual:frozen_rows", 0)?,
            frozen_columns: integer("@virtual:frozen_cols", 0)?,
            overscan: integer("@virtual:overscan", 0)?,
        };
        let visible = if let Some(when) = binding("@virtual:when") {
            self.loop_dags.push(LoopRead::new(site, when.dag));
            let input = style::Inputs::app(
                self.mount,
                self.store,
                Some(site.instance),
                site.theme_parent,
                Some(self.tree),
            )
            .with_default_root_font_size();
            style::owned(&bundle, *when, &input, self.tree).and_then(|value| value.as_bool())
                == Some(true)
        } else {
            true
        };
        self.loop_dags.push(LoopRead::new(site, source));
        let input = style::Inputs::app(
            self.mount,
            self.store,
            Some(site.instance),
            site.theme_parent,
            None,
        );
        let handle = style::owned_dag(&bundle, source, &input, self.tree);
        let adapter = handle
            .as_ref()
            .and_then(UiValue::as_list)
            .and_then(|fields| {
                let [_, UiValue::U64(slot)] = fields else {
                    return None;
                };
                self.mount
                    .bundle
                    .virtual_sources
                    .get(&u16::try_from(*slot).ok()?)
            })
            .filter(|adapter| adapter.ty & !NULLABLE_TYPE_BIT == dag.result_ty);
        let Some(adapter) = adapter else {
            return if visible {
                Err(super::mount_error(
                    "E410",
                    "virtual adapter is not supplied",
                ))
            } else {
                Ok(None)
            };
        };
        let adapter = adapter.name.clone();
        if let Some(parent) = site.parent {
            self.mount
                .bundle
                .virtual_budgets
                .entry(parent)
                .or_default()
                .insert(adapter.clone(), budget);
        }
        if !visible {
            return Ok(None);
        }
        let mut extent = |name| -> Result<Option<VirtualExtent>, BundleError> {
            let Some(binding) = binding(name) else {
                return Ok(None);
            };
            if let Some(crate::runtime::bundle::Constant {
                ty: fret_loader::TY_LENGTH_ID,
                value: crate::runtime::bundle::ConstantValue::Bits(bits),
            }) = rom::literal(&bundle, binding.dag)
            {
                let length = vm::LengthValue::from_bits(bits).ok_or(rom::INVALID)?;
                validate_virtual_extent_length(
                    length,
                    self.mount.host.environment,
                    self.mount.hud_factor(site.theme_parent),
                )?;
                return Ok(Some(VirtualExtent::Static(length)));
            }
            self.loop_dags.push(LoopRead::new(site, binding.dag));
            let input = style::Inputs::app(
                self.mount,
                self.store,
                Some(site.instance),
                site.theme_parent,
                Some(self.tree),
            )
            .with_default_root_font_size();
            match vm::evaluate_with(&bundle, binding.dag, &input, self.tree, |value, _| {
                value.value().as_length()?.linear()
            }) {
                Ok(Some(length)) => {
                    validate_virtual_extent_length(
                        length,
                        self.mount.host.environment,
                        self.mount.hud_factor(site.theme_parent),
                    )?;
                    Ok(Some(VirtualExtent::Dynamic {
                        dag: binding.dag,
                        instance: site.instance,
                        theme_parent: site.theme_parent,
                        cached: Some(length),
                    }))
                }
                // A viewport-dependent selection can now return a calc program.
                // Extents need a scalar, so probe with metrics before accepting
                // it and keep using the adapter estimate until the first layout.
                Ok(None) | Err(vm::VmFault::MissingInput)
                    if self.mount.host.environment.is_none() =>
                {
                    let probe = input
                        .with_viewport(fret_core::layout::ViewportMetrics::new([100.0, 100.0]));
                    let viewport_only =
                        vm::evaluate_with(&bundle, binding.dag, &probe, self.tree, |value, _| {
                            value.value().as_length()?.linear()
                        })
                        .ok()
                        .flatten()
                        .is_some();
                    if viewport_only {
                        Ok(Some(VirtualExtent::Dynamic {
                            dag: binding.dag,
                            instance: site.instance,
                            theme_parent: site.theme_parent,
                            cached: None,
                        }))
                    } else {
                        Err(super::mount_error(
                            "E205",
                            "active virtual extent could not be evaluated",
                        ))
                    }
                }
                _ => Err(super::mount_error(
                    "E205",
                    "active virtual extent could not be evaluated",
                )),
            }
        };
        let row = if binding("@virtual:extent").is_some() {
            "@virtual:extent"
        } else {
            "@virtual:row_extent"
        };
        let extents = [extent(row)?, extent("@virtual:col_extent")?];
        let snapshot = self
            .mount
            .host
            .virtual_adapters
            .get(&adapter)
            .ok_or_else(|| super::mount_error("E410", "virtual adapter snapshot is missing"))?;
        let pins = self
            .edit_pins
            .and_then(|pins| pins.get(&identity.key(self.mode)))
            .cloned()
            .unwrap_or_default();
        let admitted = admit_window(
            &mut VirtualAdmission::default(),
            &adapter,
            snapshot,
            budget,
            pins,
        )?;
        let adapter_items = bundle.child_type(dag.result_ty, 0).ok_or(rom::INVALID)?;
        let item_ty = bundle.child_type(adapter_items, 0).ok_or(rom::INVALID)?;
        for occupant in &admitted.occupants {
            let item = occupant_value(snapshot, &admitted.pins, occupant)?;
            self.mount.check_virtual_item(item_ty, item)?;
        }
        Ok(Some((
            adapter,
            snapshot.clone(),
            budget,
            item_ty,
            extents,
            admitted,
        )))
    }

    fn owner(&self, site: &Site) -> Result<&Owner, BundleError> {
        let id = self
            .mount
            .bundle
            .instances
            .get(site.instance)
            .ok_or(rom::INVALID)?
            .owner;
        self.mount
            .bundle
            .rom
            .owners
            .get(&id)
            .ok_or_else(|| rom::INVALID.into())
    }
}

fn validate_virtual_extent_length(
    length: vm::LengthValue,
    environment: Option<crate::SurfaceEnvironment>,
    factor: f32,
) -> Result<(), BundleError> {
    if length.has_percent()
        || matches!(length, vm::LengthValue::Unit(_, amount) if !amount.is_finite() || amount <= 0.0)
    {
        return Err(super::mount_error(
            "E205",
            "virtual extent requires a positive non-percent length",
        ));
    }
    let has_viewport = length.terms().any(|(unit, _)| unit.viewport());
    if !has_viewport || environment.is_some() {
        let viewport = environment.map(|env| env.viewport);
        let root_font_size = Some(environment.map_or_else(
            || fret_core::layout::ViewportMetrics::new([0.0; 2]).root_font_size(),
            |env| env.viewport.root_font_size(),
        ));
        let density = vm::UnitScale::new(environment, factor);
        let pixels = length
            .pixels_with(viewport, root_font_size, density)
            .map_err(|_| {
                super::mount_error(
                    "E205",
                    "virtual extent requires a positive non-percent length",
                )
            })? as f32;
        if !pixels.is_finite() || pixels <= 0.0 {
            return Err(super::mount_error(
                "E205",
                "virtual extent requires a positive non-percent length",
            ));
        }
    }
    Ok(())
}

type AdmittedLoop = (
    SmolStr,
    VirtualAdapterSnapshot,
    WindowBudget,
    u16,
    [Option<VirtualExtent>; 2],
    AdmittedItems,
);

impl MountedBundle {
    fn rebuild_selector_schemas(&mut self) {
        let mut selectors = self
            .bundle
            .nodes
            .iter()
            .flat_map(|node| node.props().iter().map(move |p| (node, p)))
            .filter(|(_, prop)| {
                matches!(
                    self.bundle.program.string(prop.binding.name),
                    Some("@theme:apply" | "key" | "open" | "visible" | "display")
                )
            })
            .flat_map(|(node, prop)| {
                prop.guards
                    .iter()
                    .map(|guard| (Some(guard.instance), guard.dag))
                    .chain(std::iter::once((
                        Some(node.prop_instance(prop)),
                        prop.binding.dag,
                    )))
            })
            .collect();
        let schemas = self.walk_property_reads(&mut selectors).theme_schemas;
        self.bundle.structural_theme_schemas = schemas;
    }

    pub(super) fn link_structure(&mut self) -> Result<(), BundleError> {
        self.rebuild_selector_schemas();
        self.bundle.structural_virtual_rows.clear();
        let branch_dags: Vec<_> = self
            .bundle
            .branches
            .iter()
            .flat_map(|branch| branch.dags(self).map(|dag| (branch.instance, dag)))
            .collect();
        self.bundle.has_structure =
            !self.bundle.branches.is_empty() || !self.bundle.loop_dags.is_empty();
        let loops = std::mem::take(&mut self.bundle.loop_dags);
        self.bundle.loop_reads =
            self.collect_structure_reads(loops.iter().map(|read| (read.instance, read.dag)));
        self.bundle.loop_dags = loops;
        self.bundle.structural_reads = self.collect_structure_reads(branch_dags.iter().copied());
        self.bundle.structural_reads.extend(&self.bundle.loop_reads);
        self.scratch.branch_probe = super::ports::BranchProbe::new(self, &branch_dags)?;
        self.link_output_probe()
    }

    pub(super) fn check_virtual_item(&self, ty: u16, item: &UiValue) -> Result<(), BundleError> {
        if super::vm::accepts_ui(
            &self.bundle.program,
            &super::events::RecordFields(&self.bundle.record_fields),
            ty,
            item,
        ) {
            Ok(())
        } else {
            Err(super::mount_error(
                "E205",
                "virtual item does not match the declared adapter type",
            ))
        }
    }
}

pub(super) fn virtual_row_identity(
    loop_id: SiteIdentity,
    adapter: &str,
    generation: u64,
    key: &VirtualItemKey,
) -> Option<SiteIdentity> {
    let key = scoped_identity(
        virtual_key_hash(generation, key)?,
        blake3_64(adapter.as_bytes()),
    );
    Some(row_identity(loop_id, key, 0))
}

pub(super) fn row_identity(loop_id: SiteIdentity, key: u64, duplicate: u32) -> SiteIdentity {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&loop_id.reload.to_le_bytes());
    bytes[8..16].copy_from_slice(&key.to_le_bytes());
    bytes[16..].copy_from_slice(&u64::from(duplicate).to_le_bytes());
    let reload = blake3_64(&bytes);
    bytes[..8].copy_from_slice(&loop_id.streaming.to_le_bytes());
    SiteIdentity {
        reload,
        streaming: blake3_64(&bytes),
    }
}

fn virtual_key_hash(generation: u64, key: &VirtualItemKey) -> Option<u64> {
    let mut hash = fret_loader::Blake3Hasher::new();
    hash.update(&generation.to_le_bytes());
    let mut feed = |key: &ValueKey| {
        match key {
            ValueKey::I64(value) => {
                hash.update(b"i");
                hash.update(&value.to_le_bytes());
            }
            ValueKey::U64(value) => {
                hash.update(b"u");
                hash.update(&value.to_le_bytes());
            }
            ValueKey::Str(value) => {
                hash.update(b"s");
                hash.update(&(value.len() as u64).to_le_bytes());
                hash.update(value.as_bytes());
            }
            _ => return None,
        }
        Some(())
    };
    match key {
        VirtualItemKey::Row(row) => feed(row)?,
        VirtualItemKey::Cell { row, column } => {
            feed(row)?;
            feed(column)?;
        }
    };
    let [a, b, c, d, e, f, g, h, ..] = hash.finalize();
    Some(u64::from_le_bytes([a, b, c, d, e, f, g, h]))
}

fn actual_properties(owner: &Owner, index: usize) -> Vec<Actual> {
    actual_records(owner, index)
        .filter(|(_, actual)| actual.tag == rom::ACTUAL)
        .flat_map(|(index, record)| actual_bindings(owner, index, record))
        .collect()
}

fn actual_records(owner: &Owner, index: usize) -> impl Iterator<Item = (usize, &rom::Record)> {
    owner
        .children(index)
        .filter(|(_, r)| r.tag == rom::ACTUALS)
        .flat_map(|(i, _)| owner.children(i))
}

fn actual_bindings<'a>(
    owner: &'a Owner,
    index: usize,
    record: &'a rom::Record,
) -> impl Iterator<Item = Actual> + 'a {
    let flags = owner
        .children(index)
        .find_map(|(_, binding)| (binding.tag == rom::BINDING).then_some(binding.flags))
        .unwrap_or_default();
    owner.refs(record).map(move |value| Actual { value, flags })
}

fn validate_host_properties(
    bundle: &FretBundle,
    spec: &crate::patch::TagSpec,
    props: &[super::Property],
    site: (u16, u32),
) -> Result<(), BundleError> {
    use crate::ValueKind;
    use fret_loader::*;

    for property in spec.properties() {
        let key = style::property_key(spec.tag, property.name());
        let error = |missing| BundleError::ControlProperty {
            tag: spec.tag,
            property: property.name(),
            missing,
            site,
        };
        let mut unconditional = false;
        for prop in props.iter().filter(|prop| {
            bundle
                .string(prop.binding.name)
                .is_some_and(|name| style::property_key(spec.tag, name) == key)
        }) {
            unconditional |= prop.guards.is_empty();
            let Some(expected) = spec
                .authored_property_kind(property.name())
                .and_then(crate::schema::PropType::value_kind)
            else {
                continue;
            };
            let ty = bundle.dag(prop.binding.dag).ok_or(rom::INVALID)?.result_ty;
            let nominal = bundle.nominal_kind(ty);
            let actual = match ty & !NULLABLE_TYPE_BIT {
                TY_BOOL_ID => Some(ValueKind::Bool),
                TY_INT_ID => Some(ValueKind::I64),
                TY_U64_ID => Some(ValueKind::U64),
                TY_NUMBER_ID | TY_RATIO_ID | TY_RATIO_SCALE_ID => Some(ValueKind::F64),
                TY_LENGTH_ID => Some(ValueKind::Length),
                TY_COLOR_ID => Some(ValueKind::Color),
                TY_STRING_ID => Some(ValueKind::Str),
                _ if nominal == Some(NominalTypeKind::List) => Some(ValueKind::List),
                _ if nominal == Some(NominalTypeKind::Struct) => Some(ValueKind::Object),
                _ => None,
            };
            if actual.is_some_and(|kind| kind != expected)
                || ty == TY_NULL_LITERAL && property.required()
            {
                return Err(error(false));
            }
        }
        if property.required() && !unconditional {
            return Err(error(true));
        }
    }
    Ok(())
}

fn collect_directive(
    owner: &Owner,
    index: usize,
    instance: usize,
    bundle: &FretBundle,
    props: &mut Vec<super::Property>,
    portal_host: &mut bool,
    guards: &SmallVec<[Guard; 2]>,
) {
    *portal_host |= owner
        .records
        .get(index)
        .and_then(|r| bundle.string(r.symbol))
        == Some("portal_host");
    props.extend(
        owner
            .directive_bindings(index)
            .map(|binding| super::Property {
                capture: Default::default(),
                binding,
                instance,
                guards: guards.clone(),
                directive: Some(index),
            }),
    );
}

fn collect_body(
    owner: &Owner,
    index: usize,
    instance: usize,
    props: &mut Vec<super::Property>,
    bundle: &FretBundle,
    portal_host: &mut bool,
    guards: SmallVec<[Guard; 2]>,
) {
    let mut pending = SmallVec::<[_; 4]>::new();
    pending.push((owner.children(index), guards));
    while let Some((mut children, guards)) = pending.pop() {
        while let Some((i, record)) = children.next() {
            match record.tag {
                rom::PROPERTY | rom::BINDING => {
                    props.extend(owner.refs(record).map(|binding| super::Property {
                        capture: Default::default(),
                        binding,
                        instance,
                        guards: guards.clone(),
                        directive: None,
                    }))
                }
                rom::DIRECTIVE => {
                    for (index, _) in owner
                        .children(i)
                        .filter(|(_, r)| r.tag == rom::DIRECTIVE_ATTACHMENT)
                    {
                        collect_directive(
                            owner,
                            index,
                            instance,
                            bundle,
                            props,
                            portal_host,
                            &guards,
                        );
                    }
                }
                rom::COMMAND_CONTEXT => collect_command_context(owner, i, instance, &guards, props),
                rom::WHEN => {
                    let Some(&dag) = owner.payload(record).first() else {
                        continue;
                    };
                    let mut nested = guards.clone();
                    nested.push(Guard {
                        tier: (record.flags & fret_loader::WHEN_TIER_MASK) as u8,
                        auto_disabled_gate: record.flags & fret_loader::WHEN_AUTO_DISABLED != 0,
                        instance,
                        dag,
                        sense: true,
                    });
                    pending.push((children, guards));
                    pending.push((owner.children(i), nested));
                    break;
                }
                _ => {}
            }
        }
    }
}

fn collect_command_context(
    owner: &Owner,
    index: usize,
    instance: usize,
    guards: &SmallVec<[Guard; 2]>,
    props: &mut Vec<super::Property>,
) {
    props.extend(
        owner
            .children(index)
            .filter(|(_, entry)| matches!(entry.tag, rom::CONTEXT_ENTRY | rom::CONTEXT_MASK))
            .flat_map(|(_, entry)| owner.refs(entry))
            .map(|binding| super::Property {
                capture: Default::default(),
                binding,
                instance,
                guards: guards.clone(),
                directive: None,
            }),
    );
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SiteIdentity {
    pub(super) reload: u64,
    pub(super) streaming: u64,
}

impl SiteIdentity {
    fn scoped(self, scope: Self) -> Self {
        Self {
            reload: scoped_identity(self.reload, scope.reload),
            streaming: scoped_identity(self.streaming, scope.streaming),
        }
    }

    pub(super) fn key(self, mode: super::reload::ReconcileMode) -> u64 {
        match mode {
            super::reload::ReconcileMode::Update | super::reload::ReconcileMode::Reload => {
                self.reload
            }
            super::reload::ReconcileMode::Streaming => self.streaming,
        }
    }
}

// The parent is the first eight bytes, so no compressed prefix is shared
// across rows. Copy a short message instead of cloning the hasher's CV stack.
// Keep the streaming suffix in place and overwrite it for the shorter hash.
#[derive(Clone, Copy)]
pub(super) enum IdentitySite {
    Anonymous {
        message: [u8; 32],
        end: u8,
        ordinal: u32,
    },
    General {
        owner: u16,
        record: usize,
    },
}

impl IdentitySite {
    pub(super) fn link(mount: &MountedBundle, owner: u16, record: usize) -> Option<Self> {
        let site = mount.bundle.rom.owners.get(&owner)?.records.get(record)?;
        let bundle = &mount.bundle.program;
        let symbol = bundle.string(site.symbol).unwrap_or_default().as_bytes();
        let mut message = [0; 32];
        // parent | tag | symbol | absent handle | lexical site
        let end = 10 + symbol.len() + 1;
        if bundle.string(site.handle).is_some() || end + 8 > message.len() {
            return Some(Self::General { owner, record });
        }
        message[8..10].copy_from_slice(&site.tag.to_le_bytes());
        message[10..end - 1].copy_from_slice(symbol);
        message[end..end + 8].copy_from_slice(&site.streaming_site.to_le_bytes());
        Some(Self::Anonymous {
            message,
            end: end as u8,
            ordinal: site.site_ordinal,
        })
    }

    pub(super) fn identity(
        self,
        mount: &MountedBundle,
        parent: SiteIdentity,
    ) -> Result<SiteIdentity, BundleError> {
        match self {
            Self::Anonymous {
                mut message,
                end,
                ordinal,
            } => {
                let end = usize::from(end);
                message[..8].copy_from_slice(&parent.streaming.to_le_bytes());
                let streaming = blake3_64(&message[..end + 8]);
                message[..8].copy_from_slice(&parent.reload.to_le_bytes());
                message[end..end + 4].copy_from_slice(&ordinal.to_le_bytes());
                Ok(SiteIdentity {
                    reload: blake3_64(&message[..end + 4]),
                    streaming,
                })
            }
            Self::General { owner, record } => site_identity(
                &mount.bundle.program,
                parent,
                &mount.bundle.rom.owners[&owner],
                record,
            ),
        }
    }
}

pub(super) fn site_identity(
    bundle: &FretBundle,
    instance: SiteIdentity,
    owner: &Owner,
    record: usize,
) -> Result<SiteIdentity, BundleError> {
    use fret_loader::Blake3Hasher;
    let site = owner.records.get(record).ok_or(rom::INVALID)?;
    let symbol = bundle.string(site.symbol);
    let handle = bundle.string(site.handle);
    let identity = |instance: u64, lexical_site: &[u8]| {
        let mut hash = Blake3Hasher::new();
        hash.update(&instance.to_le_bytes());
        hash.update(&site.tag.to_le_bytes());
        if let Some(symbol) = symbol {
            hash.update(symbol.as_bytes());
        }
        if let Some(handle) = handle {
            hash.update(&[1]);
            hash.update(handle.as_bytes());
        } else {
            hash.update(&[0]);
            hash.update(lexical_site);
        }
        let [a, b, c, d, e, f, g, h, ..] = hash.finalize();
        u64::from_le_bytes([a, b, c, d, e, f, g, h])
    };
    let reload = identity(instance.reload, &site.site_ordinal.to_le_bytes());
    // Handled sites omit the lexical suffix. Anonymous sites encode different
    // widths (u32 and u64), even when their ordinals happen to compare equal.
    let streaming = if handle.is_some() && instance.reload == instance.streaming {
        reload
    } else {
        identity(instance.streaming, &site.streaming_site.to_le_bytes())
    };
    Ok(SiteIdentity { reload, streaming })
}

fn scoped_identity(identity: u64, scope: u64) -> u64 {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&identity.to_le_bytes());
    bytes[8..].copy_from_slice(&scope.to_le_bytes());
    blake3_64(&bytes)
}

pub(super) fn parameter_records(owner: &Owner) -> impl Iterator<Item = (usize, &rom::Record)> {
    owner
        .children(0)
        .filter(|(_, r)| r.tag == rom::COMPONENT_PARAMS)
        .flat_map(|(i, _)| owner.children(i))
        .filter(|(_, r)| r.tag == rom::PARAM && r.flags & 3 != 3)
}

type Parameter<'a> = (u16, &'a str, Option<Binding>, u16);

pub(super) fn parameters<'a>(
    bundle: &'a FretBundle,
    owner: &Owner,
) -> Result<Vec<Parameter<'a>>, BundleError> {
    parameter_records(owner)
        .map(|(_, record)| {
            let (&[slot] | &[slot, _]) = owner.payload(record) else {
                return Err(rom::INVALID.into());
            };
            let slot = u16::try_from(slot).map_err(|_| rom::INVALID)?;
            let fallback = owner
                .refs(record)
                .find(|binding| binding.slot == Some(slot));
            Ok((
                slot,
                bundle.string(record.symbol).ok_or(rom::INVALID)?,
                fallback,
                record.flags & 3,
            ))
        })
        .collect()
}
