//! Authored event routes for verified App ROM and the store's frame publication.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock, PoisonError, RwLock},
};

use fret_core::{
    ActionId, AuthoredEvent, EventKind, FrameDiagnosticRecord, NodeId, PseudoState, SeatId,
    UiAction, WriteBinding, layout::Length,
};
use fret_loader::{
    ActionDesc, Blake3Hasher, DagOwnerKind, EXTERN_FLAG_READONLY, OP_CONST_COLOR, OP_CONST_SCALAR,
    OP_FIELD_OR_TUPLE_GET, OP_HAS_SLOT, OP_INDEX_LIST, OP_IS_PROVIDED, OP_LOAD_CONTAINER,
    OP_LOAD_CONTEXT, OP_LOAD_EXTERN, OP_LOAD_PARAM, OP_LOAD_PSEUDO_STATE, OP_LOAD_STATE,
    OP_LOAD_TOKEN, OP_SELECT, TY_BOOL_ID, blake3_64, type_assignable_to_slot,
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    MountId, PathId, PathPrivacy, SurfaceEnvironment,
    store::{MountToken, StagedWrites, ValueField, next_id},
};

use super::{
    BundleError, DataStore, FretBundle, Instance, MountedBundle, Pools, UiTree, UiValue,
    WriteChannel, WriteTarget, pools, rom, vm,
};

type Effects = SmallVec<[UiAction; 4]>;
type Faults = SmallVec<[FrameDiagnosticRecord; 1]>;
type EmitSpans = Arc<[(u32, fret_core::semantics::SourceSpan)]>;
type Cell = (usize, u8, u16);
type Values = BTreeMap<Cell, UiValue>;
struct Lens {
    path: PathId,
    readers: usize,
}
type Lenses = BTreeMap<PathId, BTreeMap<SmallVec<[ValueField; 2]>, Lens>>;
fn retain_lens(
    lenses: &mut Lenses,
    image: &Image,
    channel: &WriteChannel,
    prior: Option<&Scope>,
    token: MountToken,
    store: &mut DataStore,
) {
    if channel.fields.is_empty() {
        return;
    }
    let Some(base) = image.path(channel.target) else {
        return;
    };
    let paths = lenses.entry(base).or_default();
    if let Some(lens) = paths.get_mut(&channel.fields) {
        lens.readers += 1;
        return;
    }
    let previous = prior.and_then(|scope| {
        let path = scope.lenses.get(&base)?.get(&channel.fields)?.path;
        store
            .transfer_bundle_state(scope.token(), token, path)
            .then_some(path)
    });
    if let Some(path) =
        previous.or_else(|| store.allocate_value_lens(token, base, channel.fields.clone()))
    {
        paths.insert(channel.fields.clone(), Lens { path, readers: 1 });
    }
}

type ThemeScopes = BTreeMap<usize, ThemeScope>;

#[derive(Debug, Clone)]
struct ThemeScope {
    hud_factor: f32,
    parent: Option<usize>,
    themes: SmallVec<[u64; 4]>,
}

const MAX_OPERATIONS: usize = 1024;
const MAX_DEPTH: usize = 96;

pub(super) struct Scope {
    environment: Option<SurfaceEnvironment>,
    has_handlers: bool,
    roots: HandlerRoots,
    registration: super::MountRegistration,
    _lifetime: Arc<()>,
    image: Arc<Image>,
    lenses: Lenses,
}

impl Scope {
    pub(super) fn renew(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        owner: Option<MountToken>,
        node: &super::Retained,
    ) {
        let input =
            owner.and_then(|owner| store.bundle_input_route(owner, node.input_role.as_deref()));
        store.renew_bundle_events(tree, node.node, &self._lifetime, input);
    }

    pub(super) fn token(&self) -> MountToken {
        self.registration.token
    }

    pub(super) fn retire(self, tree: &UiTree, store: &mut DataStore) {
        store.preserve_bundle_edit_paths(tree, self.token());
        store.remove_mount(self.token());
    }

    pub(super) fn refresh_emit_spans(&self, bundle: &FretBundle) {
        let spans = bundle.emit_spans();
        self.image
            .update_snapshot(|snapshot| snapshot.emit_spans = spans);
    }
}

type Signature = Vec<(Option<SmolStr>, u16)>;

struct Handler {
    kind: EventKind,
    frame: usize,
    theme_parent: Option<usize>,
    body: usize,
    signature: Option<Signature>,
}

pub(super) struct RowEvents {
    pub(super) frames: Vec<usize>,
    entering: Vec<Site>,
    sites: BTreeMap<usize, Vec<Handler>>,
}

impl RowEvents {
    pub(super) fn without_handlers(frames: Vec<usize>) -> Self {
        Self {
            frames,
            entering: Vec::new(),
            sites: BTreeMap::new(),
        }
    }

    pub(super) fn can_attach(&self, mount: &MountedBundle) -> bool {
        self.entering.is_empty() || mount.has_event_handlers()
    }
}

pub(super) struct PreparedEvents {
    registration: super::MountRegistration,
    sites: BTreeMap<usize, Vec<Handler>>,
    actions: BTreeMap<u64, (ActionId, ActionDesc)>,
}

pub(super) struct EventSurvivors<'a> {
    scope: &'a Scope,
    frames: super::reload::PriorSlots<'a>,
}

impl<'a> EventSurvivors<'a> {
    pub(super) fn reload(
        image: &'a super::MountedImage,
        indices: &'a super::reload::PriorIndices,
    ) -> Option<Self> {
        Some(Self {
            scope: image.lifecycle.events.event_scope.as_ref()?,
            frames: super::reload::PriorSlots { image, indices },
        })
    }

    fn state(&self, next: &MountedBundle, index: usize, slot: u16) -> Option<PathId> {
        let key = self.frames.component_slot(next, index, slot)?;
        self.scope.image.read_snapshot().state.get(&key).copied()
    }

    fn backing(&self, next: &MountedBundle, index: usize, slot: u16) -> Option<PathId> {
        let key = self.frames.backing_slot(next, index, slot)?;
        self.scope.image.read_snapshot().backing.get(&key).copied()
    }

    fn global(&self, next: &MountedBundle, owner: u16, slot: u16) -> Option<PathId> {
        let slot = self.frames.image.global_slot(next, owner, slot)?;
        self.scope.image.global_state.get(&slot).copied()
    }
}

// Dispatch pins one revision and releases the lock before evaluating the VM.
// A host input-prompt callback can reenter the runtime or wait for a publisher.
type EventSnapshot = Arc<EventInputs>;

#[derive(Debug, Clone)]
struct EventInputs {
    state: BTreeMap<(usize, u16), PathId>,
    backing: BTreeMap<(usize, u16), PathId>,
    emit_spans: EmitSpans,
    globals: rustc_hash::FxHashMap<u16, UiValue>,
    frames: Frames,
    theme_scopes: ThemeScopes,
    inherited_themes: SmallVec<[u64; 4]>,
    root_style: super::RootStyle,
    environment: Option<SurfaceEnvironment>,
    input_roles: Vec<(SmolStr, SeatId)>,
    presentation_seat: SeatId,
}

impl EventInputs {
    fn refresh_input_seats(&mut self, mount: &MountedBundle) {
        self.input_roles.clone_from(&mount.host.inputs.input_roles);
        self.presentation_seat = mount.host.inputs.presentation_seat;
    }
}

#[derive(Debug)]
struct Image {
    bundle: FretBundle,
    rom: Option<Arc<rom::Templates>>,
    pools: Arc<Pools>,
    externs: BTreeMap<u16, (PathId, u16)>,
    actions: BTreeMap<u64, (ActionId, ActionDesc)>,
    fields: Arc<BTreeMap<u16, Vec<SmolStr>>>,
    global_state: rustc_hash::FxHashMap<u16, PathId>,
    global_computed: BTreeMap<u16, PathId>,
    sandboxed: bool,
    allow_mod_hdr_headroom: bool,
    snapshot: RwLock<EventSnapshot>,
}

impl Image {
    fn read_snapshot(&self) -> EventSnapshot {
        Arc::clone(&self.snapshot.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn captures(&self, index: usize) -> bool {
        self.snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .frames
            .contains_key(&index)
    }

    fn update_snapshot<T>(&self, update: impl FnOnce(&mut EventInputs) -> T) -> T {
        let mut snapshot = self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        // Reuse published storage unless an in-flight dispatch pins this revision.
        update(Arc::make_mut(&mut snapshot))
    }

    fn has_component_event(&self, frame: &Frame, name: &str) -> bool {
        self.rom
            .as_ref()
            .and_then(|rom| rom.owners.get(&frame.owner))
            .is_some_and(|owner| {
                owner
                    .children(0)
                    .filter(|(_, item)| item.tag == rom::COMPONENT_BODY)
                    .flat_map(|(body, _)| owner.children(body))
                    .any(|(_, item)| {
                        item.tag == rom::EVENT && self.bundle.string(item.symbol) == Some(name)
                    })
            })
    }

    fn component_event_name<'a>(&self, frame: &Frame, name: &'a str) -> Option<&'a str> {
        name.strip_prefix("self::")
            .or_else(|| self.has_component_event(frame, name).then_some(name))
    }

    fn forwarded_handler(
        &self,
        frames: &Frames,
        frame: usize,
        name: &str,
    ) -> Option<(usize, usize)> {
        let (caller, call) = frames.get(&frame)?.caller?;
        let owner = self.rom.as_ref()?.owners.get(&frames.get(&caller)?.owner)?;
        let (handler, _) = owner
            .children(call)
            .filter(|(_, record)| record.tag == rom::NODE_BODY)
            .flat_map(|(body, _)| owner.children(body))
            .find(|(_, record)| {
                record.tag == rom::ON && self.bundle.string(record.symbol) == Some(name)
            })?;
        Some((caller, handler))
    }

    fn path(&self, target: WriteTarget) -> Option<PathId> {
        self.snapshot_path(&self.read_snapshot(), target)
    }

    fn snapshot_path(&self, inputs: &EventInputs, target: WriteTarget) -> Option<PathId> {
        match target {
            WriteTarget::Extern(path) => Some(path),
            WriteTarget::State { instance, slot } => inputs
                .state
                .get(&(instance, slot))
                .or_else(|| self.global_state.get(&slot))
                .copied(),
            WriteTarget::Backing { instance, slot } => {
                inputs.backing.get(&(instance, slot)).copied()
            }
        }
    }
}

struct Reachability<'a> {
    image: &'a Image,
    frames: &'a Frames,
    visited: FxHashSet<(usize, usize, usize)>,
    remaining: usize,
}

impl Reachability<'_> {
    fn visit(&mut self) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        Some(())
    }

    fn constant_condition(&self, dag: u32) -> Option<bool> {
        use crate::runtime::bundle::ConstantValue;
        let constant = rom::literal(&self.image.bundle, dag)?;
        match (constant.ty, constant.value) {
            (TY_BOOL_ID, ConstantValue::Bits(bits)) => Some(bits != 0),
            _ => None,
        }
    }

    fn block(&mut self, frame: usize, block: usize, depth: usize) -> Option<bool> {
        if depth >= MAX_DEPTH || !self.visited.insert((frame, block, MAX_DEPTH - depth)) {
            return Some(false);
        }
        let owner = self
            .image
            .rom
            .as_ref()?
            .owners
            .get(&self.frames.get(&frame)?.owner)?;
        for (child, record) in owner.children(block) {
            self.visit()?;
            let reachable = match record.tag {
                rom::SET => true,
                rom::EMIT if record.flags == 1 => true,
                rom::EMIT => {
                    let name = self.image.bundle.string(record.symbol)?;
                    if let Some(name) = self.image.component_event_name(&self.frames[&frame], name)
                    {
                        if let Some((caller, handler)) =
                            self.image.forwarded_handler(self.frames, frame, name)
                        {
                            self.block(caller, handler, depth + 1)?
                        } else {
                            false
                        }
                    } else {
                        self.image.actions.contains_key(&blake3_64(name.as_bytes()))
                    }
                }
                rom::HANDLER | rom::ELSE_HANDLER => self.block(frame, child, depth + 1)?,
                rom::IF_HANDLER => {
                    let &[dag, yes, no] = owner.payload(record) else {
                        return None;
                    };
                    let condition = self.constant_condition(dag);
                    (condition != Some(false)
                        && yes != rom::NO_REF
                        && self.block(frame, yes as usize, depth + 1)?)
                        || (condition != Some(true)
                            && no != rom::NO_REF
                            && self.block(frame, no as usize, depth + 1)?)
                }
                rom::MATCH_HANDLER => {
                    let mut reachable = false;
                    for (arm, record) in owner.children(child) {
                        self.visit()?;
                        if record.tag != rom::HANDLER_ARM {
                            continue;
                        }
                        let condition = self.constant_condition(*owner.payload(record).first()?);
                        if condition != Some(false) {
                            reachable = self.block(frame, arm, depth + 1)?;
                            if reachable || condition == Some(true) {
                                break;
                            }
                        }
                    }
                    reachable
                }
                _ => false,
            };
            if reachable {
                return Some(true);
            }
        }
        Some(false)
    }
}

pub(super) type PreservedRoutes = BTreeMap<NodeId, SmallVec<[(EventKind, u64, u64); 2]>>;

struct RouteFingerprint<'a> {
    snapshot: &'a EventInputs,
    image: &'a Image,
    frames: &'a Frames,
    visited: FxHashSet<(usize, usize)>,
    remaining: usize,
    hash: Blake3Hasher,
}

impl RouteFingerprint<'_> {
    fn visit(&mut self) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        Some(())
    }

    fn hash_str(&mut self, text: Option<&str>) {
        match text {
            Some(text) => {
                self.hash.update(&[1]);
                self.hash.update(&(text.len() as u32).to_le_bytes());
                self.hash.update(text.as_bytes());
            }
            None => self.hash.update(&[0]),
        }
    }

    fn hash_dag(&mut self, frame: usize, dag_id: u32) -> Option<()> {
        if dag_id == rom::NO_REF {
            self.hash.update(&[0]);
            return Some(());
        }
        let dag = self.image.bundle.dag(dag_id)?;
        self.hash.update(&[1]);
        self.hash.update(&(dag.ops.len() as u32).to_le_bytes());
        let (ops, tail) = dag.ops.as_chunks::<8>();
        if !tail.is_empty() {
            return None;
        }
        for &raw in ops {
            self.visit()?;
            let op = raw[0];
            let flags = raw[1];
            let a = u16::from_le_bytes([raw[2], raw[3]]);
            let b = u16::from_le_bytes([raw[4], raw[5]]);
            self.hash.update(&[op, flags]);
            match op {
                OP_CONST_SCALAR | OP_CONST_COLOR => {
                    use crate::runtime::bundle::ConstantValue;
                    let id = dag.const_base.checked_add(u32::from(a))?;
                    let constant = self.image.bundle.constant(id)?;
                    match constant.value {
                        ConstantValue::Bits(bits) => {
                            self.hash.update(&[1]);
                            self.hash.update(&bits.to_le_bytes());
                        }
                        ConstantValue::String(text) => {
                            let offset = text.byte_offset();
                            let bytes = self
                                .image
                                .bundle
                                .text_bytes()
                                .get(offset..offset.checked_add(text.len as usize)?)?;
                            self.hash.update(&[2]);
                            self.hash.update(&(bytes.len() as u32).to_le_bytes());
                            self.hash.update(bytes);
                        }
                        ConstantValue::Color(words) => {
                            self.hash.update(&[3]);
                            for word in words {
                                self.hash.update(&word.to_le_bytes());
                            }
                        }
                    }
                }
                OP_LOAD_EXTERN => {
                    let &(path, extern_flags) = self.image.externs.get(&a)?;
                    self.hash.update(&path.0.to_le_bytes());
                    self.hash.update(&extern_flags.to_le_bytes());
                }
                OP_LOAD_STATE => {
                    let scope = self.frames.get(&frame)?.state_scope;
                    let path = self
                        .snapshot
                        .state
                        .get(&(scope, a))
                        .or_else(|| self.image.global_state.get(&a))
                        .copied();
                    self.hash
                        .update(&path.map_or(u32::MAX, |path| path.0).to_le_bytes());
                }
                OP_LOAD_PARAM => {
                    if let Some(&path) = self.snapshot.backing.get(&(frame, a)) {
                        self.hash.update(&[1]);
                        self.hash.update(&path.0.to_le_bytes());
                    } else {
                        self.hash.update(&[2]);
                        self.hash.update(&a.to_le_bytes());
                    }
                }
                OP_LOAD_TOKEN => {
                    self.hash.update(&a.to_le_bytes());
                    self.hash.update(&b.to_le_bytes());
                    if let Some(token) = self.image.pools.value(a, b, None) {
                        self.hash.update(&[token.tag]);
                        for word in token.words {
                            self.hash.update(&word.to_le_bytes());
                        }
                    }
                }
                _ => self.hash.update(&raw[2..]),
            }
        }
        Some(())
    }

    fn block(&mut self, frame: usize, block: usize, depth: usize) -> Option<()> {
        if depth >= MAX_DEPTH || !self.visited.insert((frame, block)) {
            return Some(());
        }
        let owner = self
            .image
            .rom
            .as_ref()?
            .owners
            .get(&self.frames.get(&frame)?.owner)?;
        for (child, record) in owner.children(block) {
            self.visit()?;
            self.hash.update(&record.tag.to_le_bytes());
            self.hash.update(&record.flags.to_le_bytes());
            self.hash_str(self.image.bundle.string(record.symbol));
            match record.tag {
                rom::SET => {
                    for &dag in owner.payload(record) {
                        self.hash_dag(frame, dag)?;
                    }
                }
                rom::EMIT if record.flags == 1 => {
                    for &dag in owner.payload(record) {
                        self.hash_dag(frame, dag)?;
                    }
                }
                rom::EMIT => {
                    let payload = owner.payload(record);
                    let (args, tail) = payload.as_chunks::<3>();
                    if !tail.is_empty() {
                        return None;
                    }
                    for &[dag, slot, key] in args {
                        self.hash.update(&slot.to_le_bytes());
                        self.hash_str(if key == rom::NO_REF {
                            None
                        } else {
                            self.image.bundle.string(key)
                        });
                        self.hash_dag(frame, dag)?;
                    }
                    if let Some(name) = self.image.bundle.string(record.symbol)
                        && let Some(event) =
                            self.image.component_event_name(&self.frames[&frame], name)
                        && let Some((caller, handler)) =
                            self.image.forwarded_handler(self.frames, frame, event)
                    {
                        self.hash.update(&[0xFE]);
                        self.block(caller, handler, depth + 1)?;
                    }
                }
                rom::HANDLER | rom::ELSE_HANDLER => self.block(frame, child, depth + 1)?,
                rom::IF_HANDLER => {
                    let &[dag, yes, no] = owner.payload(record) else {
                        return None;
                    };
                    self.hash_dag(frame, dag)?;
                    if yes != rom::NO_REF {
                        self.block(frame, yes as usize, depth + 1)?;
                    }
                    if no != rom::NO_REF {
                        self.block(frame, no as usize, depth + 1)?;
                    }
                }
                rom::MATCH_HANDLER => {
                    let &[dag, _, count] = owner.payload(record) else {
                        return None;
                    };
                    self.hash_dag(frame, dag)?;
                    self.hash.update(&count.to_le_bytes());
                    for (arm, arm_record) in owner.children(child) {
                        self.visit()?;
                        if arm_record.tag != rom::HANDLER_ARM {
                            continue;
                        }
                        if let Some(&arm_dag) = owner.payload(arm_record).first() {
                            self.hash_dag(frame, arm_dag)?;
                        }
                        self.block(frame, arm, depth + 1)?;
                    }
                }
                _ => {}
            }
        }
        Some(())
    }
}

#[derive(Debug, Clone, Default)]
struct Frame {
    references: usize,
    owner: u16,
    caller: Option<(usize, usize)>,
    lexical_parent: Option<usize>,
    entry_theme_scope: Option<usize>,
    state_scope: usize,
    parameters: rustc_hash::FxHashMap<u16, UiValue>,
    host_parameters: SmallVec<[u16; 4]>,
    provided: SmallVec<[u16; 4]>,
    supplied_slots: SmallVec<[u32; 4]>,
    values: rustc_hash::FxHashMap<u16, UiValue>,
    contexts: rustc_hash::FxHashMap<u16, UiValue>,
    channels: BTreeMap<u16, WriteChannel>,
    computed: BTreeMap<(u8, u16), Expression>,
}

#[derive(Debug, Clone, Copy)]
struct Expression {
    frame: usize,
    dag: u32,
    theme_scope: Option<usize>,
}

type Frames = FxHashMap<usize, Frame>;
type HandlerRoots = FxHashMap<usize, SmallVec<[usize; 4]>>;

struct Routes {
    node: usize,
    handlers: Vec<Handler>,
    readbacks: Arc<BTreeMap<SmolStr, Expression>>,
}

// Count owning route sites, never links between frames. A default slot can
// consume a context from its own callee, forming a cycle through the caller.
// Recording each site's transitive closure once also makes release independent
// of the current occupant of a frame slot.
fn capture_handlers(
    mount: &MountedBundle,
    sites: BTreeMap<usize, Vec<Handler>>,
    roots: &mut HandlerRoots,
    frames: &mut Frames,
) -> Vec<Routes> {
    let mut routes = Vec::with_capacity(sites.len());
    let mut pending = SmallVec::<[usize; 8]>::new();
    let mut visited = FxHashSet::default();
    for (node, handlers) in sites {
        let site = &mount.bundle.nodes[node];
        let theme_scope = mount.nearest_theme_index(Some(node));
        let readbacks = Arc::new(crate::collect_btree_map(
            site.props()
                .iter()
                .filter(|prop| !site.secret && prop.guards.is_empty() && prop.directive.is_none())
                .filter_map(|prop| {
                    let name = mount.bundle.program.string(prop.binding.name)?;
                    Some((
                        SmolStr::new(name),
                        Expression {
                            frame: site.prop_instance(prop),
                            dag: prop.binding.dag,
                            theme_scope,
                        },
                    ))
                }),
        ));
        pending.extend(handlers.iter().map(|handler| handler.frame));
        pending.extend(readbacks.values().map(|expression| expression.frame));
        let owned = roots.entry(node).or_default();
        visited.clear();
        while let Some(index) = pending.pop() {
            if !visited.insert(index) {
                continue;
            }
            let frame = frames.entry(index).or_insert_with(|| {
                Frame::from_instance(mount, index, &mount.bundle.instances[index])
            });
            frame.references += 1;
            owned.push(index);
            pending.extend(frame.dependencies(index));
        }
        routes.push(Routes {
            node,
            handlers,
            readbacks,
        });
    }
    routes
}

impl Frame {
    fn dependencies(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        self.lexical_parent
            .into_iter()
            .chain(self.caller.map(|(caller, _)| caller))
            .chain([self.state_scope])
            .chain(self.computed.values().map(|expr| expr.frame))
            .filter(move |&frame| frame != index)
    }

    fn from_instance(mount: &MountedBundle, index: usize, instance: &Instance) -> Self {
        let mut computed = BTreeMap::new();
        for &live in &instance.live_bindings {
            let (source, theme_parent, binding) = live.input(Some(index));
            if let Some((target, frame)) = live.target().zip(source) {
                computed.insert(
                    target,
                    Expression {
                        frame,
                        dag: binding.dag,
                        theme_scope: mount.nearest_theme_index(theme_parent),
                    },
                );
            }
        }
        for actual in &instance.actuals {
            computed.insert(
                (OP_LOAD_PARAM, actual.slot),
                Expression {
                    frame: actual.source,
                    dag: actual.binding.dag,
                    theme_scope: mount.nearest_theme_index(actual.theme_parent),
                },
            );
        }
        let mut supplied_slots = SmallVec::new();
        if mount.bundle.program.owner_uses_has_slot(instance.owner)
            && let Some(def) = mount.bundle.rom.owners.get(&instance.owner)
        {
            for record in &def.records {
                if record.tag == rom::SLOT
                    && !supplied_slots.contains(&record.symbol)
                    && mount.has_slot(index, record.symbol)
                {
                    supplied_slots.push(record.symbol);
                }
            }
        }
        Self {
            references: 0,
            owner: instance.owner,
            caller: instance.caller,
            lexical_parent: instance.lexical_parent,
            entry_theme_scope: mount
                .nearest_theme_index(mount.bundle.instances[instance.state_scope].theme_parent),
            state_scope: instance.state_scope,
            computed,
            parameters: instance.parameters.clone(),
            host_parameters: instance.host_parameters.clone(),
            provided: instance.provided.clone(),
            supplied_slots,
            values: instance.values.clone(),
            contexts: instance.contexts.clone(),
            channels: instance.channels.clone(),
        }
    }

    fn refresh(&mut self, instance: &Instance) {
        refresh_slots(&mut self.parameters, &instance.parameters);
        refresh_slots(&mut self.values, &instance.values);
        refresh_slots(&mut self.contexts, &instance.contexts);
    }
}

fn lexical_cell(frames: &Frames, key @ (mut frame, opcode, slot): Cell) -> Cell {
    loop {
        let instance = &frames[&frame];
        let declared = match opcode {
            OP_LOAD_STATE => instance.values.contains_key(&slot),
            OP_LOAD_CONTEXT => instance.contexts.contains_key(&slot),
            OP_LOAD_PARAM => {
                instance.parameters.contains_key(&slot)
                    || instance.channels.contains_key(&slot)
                    || instance.computed.contains_key(&(opcode, slot))
            }
            _ => return key,
        };
        if declared {
            return (frame, opcode, slot);
        }
        let Some(parent) = instance.lexical_parent else {
            return key;
        };
        frame = parent;
    }
}

fn refresh_slots(
    slots: &mut rustc_hash::FxHashMap<u16, UiValue>,
    source: &rustc_hash::FxHashMap<u16, UiValue>,
) {
    // Slot membership stays fixed for the lifetime of the instantiated ROM.
    for (&slot, value) in source {
        slots.entry(slot).or_default().clone_from(value);
    }
}

#[derive(Debug)]
pub(crate) struct BundleEventRoute {
    kind: EventKind,
    node: NodeId,
    containers: [Option<fret_core::OccupantId>; 2],
    theme_scope: Option<usize>,
    image: Arc<Image>,
    frame: usize,
    handler: usize,
    signature: Option<Signature>,
    readbacks: Arc<BTreeMap<SmolStr, Expression>>,
    reachable: OnceLock<bool>,
}

fn frame_paths<'a>(
    index: usize,
    instance: &'a Instance,
    owner: &'a rom::Owner,
) -> impl Iterator<Item = (WriteTarget, &'a UiValue)> {
    let state = owner
        .records
        .iter()
        .filter(|r| r.tag == rom::STATE)
        .flat_map(|r| owner.refs(r))
        .filter_map(move |binding| {
            let slot = binding.slot?;
            Some((
                WriteTarget::State {
                    instance: index,
                    slot,
                },
                instance.values.get(&slot)?,
            ))
        });
    (instance.state_scope == index && !instance.values.is_empty())
        .then_some(state)
        .into_iter()
        .flatten()
        .chain(
            instance
                .channels
                .iter()
                .filter_map(move |(&slot, channel)| {
                    let target = WriteTarget::Backing {
                        instance: index,
                        slot,
                    };
                    (channel.target == target).then_some((target, instance.parameters.get(&slot)?))
                }),
        )
}

fn initial_value(cold: Option<super::ColdSecret>, value: &UiValue) -> UiValue {
    match cold {
        Some(super::ColdSecret::Initial(text)) => UiValue::from(text.as_str()),
        Some(super::ColdSecret::InitialValue(initial)) => initial,
        _ => value.clone(),
    }
}

pub(super) struct Site {
    pub(super) node: usize,
    pub(super) frame: usize,
    pub(super) theme_parent: Option<usize>,
    pub(super) body: usize,
    pub(super) native: Option<u16>,
}

impl MountedBundle {
    pub(crate) fn publication_owner(&self) -> Option<MountToken> {
        self.bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .map(Scope::token)
    }
    pub(crate) fn scoped_state_path(
        &self,
        node: Option<NodeId>,
        name: &str,
        module: Option<&str>,
    ) -> Option<PathId> {
        let index = match node {
            Some(node) => self.bundle.nodes[self.node_index(node)?].instance,
            None => 0,
        };
        let owner = self
            .bundle
            .rom
            .owners
            .get(&self.bundle.instances.get(index)?.owner)?;
        let binding = owner
            .records
            .iter()
            .filter(|record| record.tag == rom::STATE)
            .flat_map(|record| owner.refs(record))
            .find(|binding| self.bundle.program.string(binding.name) == Some(name));
        let image = &self.bundle.lifecycle.events.event_scope.as_ref()?.image;
        if let Some(binding) = binding {
            return image
                .read_snapshot()
                .state
                .get(&(self.bundle.instances[index].state_scope, binding.slot?))
                .copied();
        }
        if let Ok(params) = super::build::parameters(&self.bundle.program, owner)
            && let Some(slot) = params
                .into_iter()
                .find_map(|(slot, param, _, mode)| (mode != 0 && param == name).then_some(slot))
            && let Some(path) = self.diagnostic_target_path(super::WriteTarget::Backing {
                instance: self.bundle.instances[index].state_scope,
                slot,
            })
        {
            return Some(path);
        }
        self.global_path(Some(module?), name, false)
    }

    /// Returns the direct public store path of an unguarded property binding.
    pub fn public_binding_path(&self, node: NodeId, name: &str) -> Option<PathId> {
        let retained = &self.bundle.nodes[self.live_node_index(node)?];
        let property = crate::schema::canonical_property(&retained.tag, name);
        let declaration = retained.props().iter().rev().find(|prop| {
            self.bundle
                .program
                .string(prop.binding.name)
                .is_some_and(|name| super::style::property_key(&retained.tag, name) == property)
        })?;
        if !declaration.guards.is_empty() || retained.secret {
            return None;
        }
        let dag = self.bundle.program.dag(declaration.binding.dag)?;
        let source = dag.sources().next()?;
        (dag.reg_types.len() == 1).then_some(())?;
        self.diagnostic_input_path(
            Some(retained.prop_instance(declaration)),
            source.opcode,
            source.a,
        )
    }

    pub(super) fn diagnostic_target_path(&self, target: WriteTarget) -> Option<PathId> {
        match target {
            WriteTarget::Extern(path) => Some(path),
            _ => self
                .bundle
                .lifecycle
                .events
                .event_scope
                .as_ref()?
                .image
                .path(target),
        }
    }

    pub(super) fn row_lens_path(
        &self,
        base: PathId,
        fields: &[crate::store::ValueField],
    ) -> Option<PathId> {
        self.bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()?
            .lenses
            .get(&base)?
            .get(fields)
            .map(|lens| lens.path)
    }

    pub(super) fn channel_target(&self, index: usize, slot: u16) -> Option<WriteTarget> {
        let channel = self.channel(index, slot)?;
        channel.fields.is_empty().then_some(channel.target)
    }

    pub(super) fn channel_path(&self, index: usize, slot: u16) -> Option<PathId> {
        match self.channel_target(index, slot)? {
            WriteTarget::Extern(path) => Some(path),
            other => self.diagnostic_target_path(other),
        }
    }

    pub(super) fn state_target(&self, instance: Option<usize>, slot: u16) -> WriteTarget {
        if let Some(scope) = instance
            .and_then(|index| self.bundle.instances.get(index))
            .map(|frame| frame.state_scope)
            && self.bundle.instances.get(scope).is_some_and(|frame| {
                frame.values.contains_key(&slot)
                    || self
                        .bundle
                        .rom
                        .survivor_keys
                        .contains_key(&(frame.owner, slot))
            })
        {
            return WriteTarget::State {
                instance: scope,
                slot,
            };
        }
        WriteTarget::State {
            instance: usize::MAX,
            slot,
        }
    }

    pub(super) fn classify_secret_targets(
        &mut self,
        store: &DataStore,
        prior: Option<&super::reload::PriorState<'_>>,
    ) {
        self.bundle.secret_targets.clear();
        for node in self.bundle.nodes.iter().filter(|n| n.secret) {
            for (_, write) in &node.writebacks {
                *self.bundle.secret_targets.entry(write.target).or_default() += 1;
            }
        }
        self.bundle.cold_secrets.clear();
        let targets: SmallVec<[WriteTarget; 4]> =
            self.bundle.secret_targets.keys().copied().collect();
        for target in targets {
            let slot_value = match target {
                WriteTarget::Extern(_) => continue,
                WriteTarget::State {
                    instance: usize::MAX,
                    slot,
                } => self.bundle.globals.get_mut(&slot),
                WriteTarget::State { instance, slot } => self
                    .bundle
                    .instances
                    .get_mut(instance)
                    .and_then(|frame| frame.values.get_mut(&slot)),
                WriteTarget::Backing { instance, slot } => self
                    .bundle
                    .instances
                    .get_mut(instance)
                    .and_then(|frame| frame.parameters.get_mut(&slot)),
            };
            let existing = slot_value.map(|value| std::mem::replace(value, UiValue::Null));
            if let Some(path) = prior
                .and_then(|prior| prior.surviving_path(self, target))
                .filter(|&path| store.privacy(path) == Some(PathPrivacy::Secret))
            {
                self.bundle
                    .cold_secrets
                    .insert(target, super::ColdSecret::Surviving(path));
            } else if let Some(initial) = existing {
                let cold = match initial {
                    UiValue::Str(text) => {
                        super::ColdSecret::Initial(zeroize::Zeroizing::new(text.to_string()))
                    }
                    other => super::ColdSecret::InitialValue(other),
                };
                self.bundle.cold_secrets.insert(target, cold);
            }
        }
    }

    pub(super) fn diagnostic_input_path(
        &self,
        instance: Option<usize>,
        opcode: u8,
        slot: u16,
    ) -> Option<PathId> {
        if opcode == OP_LOAD_EXTERN {
            return self.extern_path(slot);
        }
        let image = &self.bundle.lifecycle.events.event_scope.as_ref()?.image;
        let snapshot = image.read_snapshot();
        let scope =
            instance.and_then(|index| self.bundle.instances.get(index).map(|f| f.state_scope));
        match opcode {
            OP_LOAD_PARAM => snapshot.backing.get(&(scope?, slot)).copied(),
            OP_LOAD_STATE => scope
                .and_then(|scope| snapshot.state.get(&(scope, slot)))
                .or_else(|| image.global_state.get(&slot))
                .copied(),
            _ => None,
        }
    }

    pub(super) fn bind_structure_reads(&mut self, store: &DataStore) {
        self.bundle.structural_paths.clear();
        self.bundle
            .structural_paths
            .extend(self.bundle.port_schedule.structural_native_paths());
        // Once linked, the structural graph owns the current path set. A
        // presentation rebind may follow arbitrary local slot replacements.
        if self.bundle.lifecycle.invalidation.is_some() {
            return;
        }
        for &target in &self.bundle.structural_reads {
            if let Some(path) = self.diagnostic_target_path(target) {
                self.bundle.structural_paths.insert(path);
            }
        }
        self.bundle.loop_revisions =
            crate::collect_btree_map(self.bundle.loop_reads.iter().filter_map(|&target| {
                let path = self.diagnostic_target_path(target)?;
                Some((path, store.revision(path)))
            }));
    }

    pub(super) fn watch_structure_reads(&self, store: &mut DataStore) {
        if let Some(owner) = self.publication_owner() {
            if self.host.binding_mount.is_some() {
                return;
            }
            store.watch(
                owner,
                self.bundle.structural_paths.iter().copied().collect(),
            );
        }
    }

    pub(crate) fn bind_event_input(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        input_mount: MountToken,
    ) {
        self.host.binding_mount = Some(input_mount);
        if let Some(icons) = &self.bundle.lifecycle.resources.icon_inputs {
            icons.set_binding_owner(input_mount);
        }
        if let Some(textures) = &self.bundle.lifecycle.resources.texture_inputs {
            textures.set_binding_owner(input_mount);
        }
        if let Some(scope) = &self.bundle.lifecycle.events.event_scope {
            store.watch(scope.token(), FxHashSet::default());
            store.link_bundle_mount(scope.token(), input_mount);
            for site in &self.bundle.lifecycle.events.event_sites {
                let node = &self.bundle.nodes[site.node];
                store.bind_bundle_event_input(
                    tree,
                    node.node,
                    input_mount,
                    node.input_role.as_deref(),
                    &scope._lifetime,
                );
            }
        }
    }

    pub(super) fn prepare_events(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
    ) -> Result<Option<PreparedEvents>, BundleError> {
        if !self.needs_event_scope() {
            return Ok(None);
        }
        let mut sites = BTreeMap::new();
        self.link_handlers(&mut sites, Some, Some)?;
        self.register_events(tree, store, sites).map(Some)
    }

    // A dormant handler may become live at any structural anchor. Keep the
    // same dispatch image for the lifetime of this program, even before its
    // first handler is attached.
    fn dynamic_handlers(&self) -> bool {
        !self.bundle.scopes.is_empty()
            && self
                .bundle
                .rom
                .owners
                .values()
                .any(|owner| owner.records.iter().any(|r| r.tag == rom::ON))
    }

    fn needs_event_scope(&self) -> bool {
        let needs_scope = self.bundle.nodes.iter().any(|node| {
            node.writebacks.iter().any(|(_, write)| {
                !matches!(write.target, WriteTarget::Extern(_)) || !write.fields.is_empty()
            })
        });
        let has_state = self
            .bundle
            .rom
            .globals
            .iter()
            .copied()
            .chain(self.bundle.instances.iter().map(|instance| instance.owner))
            .any(|id| {
                let owner = &self.bundle.rom.owners[&id];
                owner.records.iter().any(|record| {
                    owner
                        .refs(record)
                        .any(|_| record.tag == rom::STATE || record.tag == rom::COMPUTED)
                })
            });
        let has_backing = self.bundle.instances.indexed().any(|(index, instance)| {
            instance.channels.iter().any(|(&slot, channel)| {
                channel.target
                    == WriteTarget::Backing {
                        instance: index,
                        slot,
                    }
                    && instance.parameters.contains_key(&slot)
            })
        });
        !self.bundle.lifecycle.events.event_sites.is_empty()
            || self.dynamic_handlers()
            || needs_scope
            || !self.bundle.bus.externs.is_empty()
            || has_state
            || has_backing
            || self.bundle.port_schedule.has_native_outputs()
            || self.has_token_readbacks()
            || !self.bundle.scopes.is_empty()
                && self.bundle.rom.owners.values().any(|owner| {
                    owner
                        .records
                        .iter()
                        .any(|r| r.tag == rom::STATE || r.tag == rom::PARAM && r.flags & 3 != 0)
                })
    }

    pub(super) fn event_site_container_axes(&self, site: &Site) -> u8 {
        struct Walker<'a> {
            mount: &'a MountedBundle,
            steps: usize,
            axes: u8,
        }

        impl Walker<'_> {
            fn visit(&mut self) -> bool {
                self.steps += 1;
                self.steps <= MAX_OPERATIONS
            }

            fn dag(&mut self, dag: u32) {
                if dag != rom::NO_REF {
                    self.axes |= super::queries::container_axes(&self.mount.bundle.program, dag);
                }
            }

            fn component_event_name<'a>(&'a self, frame: usize, name: &'a str) -> Option<&'a str> {
                let owner = self
                    .mount
                    .bundle
                    .rom
                    .owners
                    .get(&self.mount.bundle.instances.get(frame)?.owner)?;
                owner
                    .children(0)
                    .filter(|(_, item)| item.tag == rom::COMPONENT_BODY)
                    .flat_map(|(body, _)| owner.children(body))
                    .any(|(_, item)| {
                        item.tag == rom::EVENT
                            && self.mount.bundle.program.string(item.symbol) == Some(name)
                    })
                    .then_some(name)
            }

            fn forwarded_handler(&self, frame: usize, name: &str) -> Option<(usize, usize)> {
                let (caller, call) = self.mount.bundle.instances.get(frame)?.caller?;
                let owner = self
                    .mount
                    .bundle
                    .rom
                    .owners
                    .get(&self.mount.bundle.instances.get(caller)?.owner)?;
                let (handler, _) = owner
                    .children(call)
                    .filter(|(_, record)| record.tag == rom::NODE_BODY)
                    .flat_map(|(body, _)| owner.children(body))
                    .find(|(_, record)| {
                        record.tag == rom::ON
                            && self.mount.bundle.program.string(record.symbol) == Some(name)
                    })?;
                Some((caller, handler))
            }

            fn block(&mut self, frame: usize, block: usize, depth: usize) {
                if depth > MAX_DEPTH || self.axes == 0b11 {
                    return;
                }
                let Some(owner) = self
                    .mount
                    .bundle
                    .instances
                    .get(frame)
                    .and_then(|instance| self.mount.bundle.rom.owners.get(&instance.owner))
                else {
                    return;
                };
                for (child, record) in owner.children(block) {
                    if !self.visit() || self.axes == 0b11 {
                        return;
                    }
                    match record.tag {
                        rom::SET => {
                            for &dag in owner.payload(record) {
                                self.dag(dag);
                            }
                        }
                        rom::EMIT if record.flags == 1 => {
                            for &dag in owner.payload(record) {
                                self.dag(dag);
                            }
                        }
                        rom::EMIT => {
                            let (args, tail) = owner.payload(record).as_chunks::<3>();
                            if tail.is_empty() {
                                for &[dag, _, _] in args {
                                    self.dag(dag);
                                }
                            }
                            if let Some(name) = self.mount.bundle.program.string(record.symbol)
                                && let Some(event) = self.component_event_name(frame, name)
                                && let Some((caller, handler)) =
                                    self.forwarded_handler(frame, event)
                            {
                                self.block(caller, handler, depth + 1);
                            }
                        }
                        rom::HANDLER | rom::ELSE_HANDLER => self.block(frame, child, depth + 1),
                        rom::IF_HANDLER => {
                            if let &[dag, yes, no] = owner.payload(record) {
                                self.dag(dag);
                                if yes != rom::NO_REF {
                                    self.block(frame, yes as usize, depth + 1);
                                }
                                if no != rom::NO_REF {
                                    self.block(frame, no as usize, depth + 1);
                                }
                            }
                        }
                        rom::MATCH_HANDLER => {
                            if let &[dag, _, _] = owner.payload(record) {
                                self.dag(dag);
                                for (arm, arm_record) in owner.children(child) {
                                    if !self.visit() || self.axes == 0b11 {
                                        return;
                                    }
                                    if arm_record.tag != rom::HANDLER_ARM {
                                        continue;
                                    }
                                    if let Some(&arm_dag) = owner.payload(arm_record).first() {
                                        self.dag(arm_dag);
                                    }
                                    self.block(frame, arm, depth + 1);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let Some(owner) = self
            .bundle
            .instances
            .get(site.frame)
            .and_then(|instance| self.bundle.rom.owners.get(&instance.owner))
        else {
            return 0;
        };
        let mut walker = Walker {
            mount: self,
            steps: 0,
            axes: 0,
        };
        for (handler, _) in owner
            .children(site.body)
            .filter(|(_, record)| record.tag == rom::ON)
        {
            walker.block(site.frame, handler, 0);
            if walker.axes == 0b11 {
                break;
            }
        }
        walker.axes
    }

    pub(crate) fn has_authored_event(&self, id: NodeId, name: &str) -> bool {
        let Some(node_index) = self.node_index(id) else {
            return false;
        };
        for &Site {
            node, frame, body, ..
        } in &self.bundle.lifecycle.events.event_sites
        {
            if node != node_index {
                continue;
            }
            let Some(owner) = self
                .bundle
                .instances
                .get(frame)
                .and_then(|instance| self.bundle.rom.owners.get(&instance.owner))
            else {
                continue;
            };
            for (_, record) in owner
                .children(body)
                .filter(|(_, record)| record.tag == rom::ON)
            {
                if self.bundle.program.string(record.symbol) == Some(name) {
                    return true;
                }
            }
        }
        false
    }

    fn link_handlers(
        &self,
        sites: &mut BTreeMap<usize, Vec<Handler>>,
        nodes: impl Fn(usize) -> Option<usize>,
        frames: impl Fn(usize) -> Option<usize>,
    ) -> Result<(), BundleError> {
        self.link_event_sites(
            &self.bundle.lifecycle.events.event_sites,
            sites,
            nodes,
            frames,
        )
    }

    fn link_event_sites(
        &self,
        events: &[Site],
        sites: &mut BTreeMap<usize, Vec<Handler>>,
        nodes: impl Fn(usize) -> Option<usize>,
        frames: impl Fn(usize) -> Option<usize>,
    ) -> Result<(), BundleError> {
        for &Site {
            node,
            frame,
            theme_parent,
            body,
            native,
        } in events
        {
            let Some(node) = nodes(node) else {
                continue;
            };
            let owner = &self.bundle.rom.owners[&self.bundle.instances[frame].owner];
            let frame = frames(frame).ok_or(rom::INVALID)?;
            for (handler, record) in owner
                .children(body)
                .filter(|(_, record)| record.tag == rom::ON)
            {
                let name = self
                    .bundle
                    .program
                    .string(record.symbol)
                    .ok_or(rom::INVALID)?;
                let kind = EventKind::named(name);
                let handlers = sites.entry(node).or_default();
                if !handlers.iter().any(|prior| prior.kind == kind) {
                    let signature = native
                        .map(|callee| self.event_signature(callee, name))
                        .transpose()?;
                    handlers.push(Handler {
                        kind,
                        frame,
                        theme_parent: theme_parent.and_then(&nodes),
                        body: handler,
                        signature,
                    });
                }
            }
        }
        Ok(())
    }

    fn register_events(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        sites: BTreeMap<usize, Vec<Handler>>,
    ) -> Result<PreparedEvents, BundleError> {
        let bus = self.bundle.program.host_bus().ok_or(rom::INVALID)?;
        let actions =
            crate::collect_btree_map((0..bus.header.action_count as usize).filter_map(|index| {
                let desc = bus.action(index)?;
                Some((
                    desc.key_hash(),
                    (*self.bundle.bus.actions.get(&desc.action_id())?, desc),
                ))
            }));
        let token = MountToken(next_id());
        let namespace = MountId(SmolStr::new(format!("bundle-events.{}", token.0)));
        let dropped = store
            .register_mount(tree.id(), token, &namespace)
            .ok_or(rom::INVALID)?;
        Ok(PreparedEvents {
            registration: super::MountRegistration { token, dropped },
            sites,
            actions,
        })
    }

    pub(super) fn activate_events(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        prepared: Option<PreparedEvents>,
        previous: Option<EventSurvivors<'_>>,
        reset: bool,
        preserved: Option<&PreservedRoutes>,
    ) {
        let Some(PreparedEvents {
            registration,
            sites,
            actions,
        }) = prepared
        else {
            self.install_write_bindings(tree);
            return;
        };
        let token = registration.token;
        store.set_bundle_publication_root(token, self.bundle.root);
        self.refresh_token_readbacks(store, token);
        store.set_bundle_action_confirmations(token, &self.bundle.bus.action_prompts);
        for external in self.bundle.bus.externs.values() {
            store.retain_bundle_extern(token, external.path, external.contract.clone());
        }
        let secret_targets = &self.bundle.secret_targets;
        let mut cold_secrets = std::mem::take(&mut self.bundle.cold_secrets);
        let prior_scope = previous.as_ref().map(|prior| prior.scope);
        let mut bind_state = |store: &mut DataStore,
                              target: WriteTarget,
                              old: Option<PathId>,
                              value: &UiValue,
                              secret: bool| {
            let cold = cold_secrets.remove(&target);
            // The host may have tightened the privacy of a surviving slot;
            // never downgrade a secret slot back to public across reloads.
            if let Some((path, scope)) = old.zip(prior_scope)
                && (!secret || store.privacy(path) == Some(PathPrivacy::Secret))
                && store.transfer_bundle_state(scope.registration.token, token, path)
            {
                if reset {
                    let initial = initial_value(cold, value);
                    let _ = store.set(path, initial);
                }
                Some(path)
            } else if secret {
                let initial = initial_value(cold, value);
                store.allocate_bundle_secret_state(token, initial)
            } else {
                store.allocate_bundle_state(token, value.clone())
            }
        };
        let mut state = BTreeMap::new();
        let mut backing = BTreeMap::new();
        let entry_contracts = self.entry_port_contracts();
        for (index, instance) in self.bundle.instances.indexed() {
            let owner = &self.bundle.rom.owners[&instance.owner];
            for (target, value) in frame_paths(index, instance, owner) {
                let prior = previous.as_ref();
                let (slot, old, table) = match target {
                    WriteTarget::State { slot, .. } => (
                        slot,
                        prior.and_then(|p| p.state(self, index, slot)),
                        &mut state,
                    ),
                    WriteTarget::Backing { slot, .. } => (
                        slot,
                        prior.and_then(|p| p.backing(self, index, slot)),
                        &mut backing,
                    ),
                    WriteTarget::Extern(_) => continue,
                };
                if let Some(path) = bind_state(
                    store,
                    target,
                    old,
                    value,
                    secret_targets.contains_key(&target),
                ) {
                    if index == 0 && matches!(target, WriteTarget::Backing { .. }) {
                        if instance.provided.contains(&slot) {
                            store.claim_bundle_entry_port(token, path);
                        }
                        if let Some(contract) = entry_contracts.get(&slot) {
                            store.retain_bundle_extern(token, path, contract.clone());
                        }
                    }
                    table.insert((index, slot), path);
                }
            }
        }
        let mut global_state = rustc_hash::FxHashMap::default();
        let mut global_computed = BTreeMap::new();
        let prior_computed =
            prior_scope.filter(|scope| self.bundle.program.same_image(&scope.image.bundle));
        for &id in &self.bundle.rom.globals {
            let owner = &self.bundle.rom.owners[&id];
            let declaration = &owner.records[0];
            if declaration.tag == rom::COMPUTED {
                for binding in owner.refs(declaration) {
                    if let Some(slot) = binding.slot
                        && let Some(value) = self.bundle.globals.get(&slot)
                    {
                        let fault = self
                            .scratch
                            .computed_faults
                            .get(&slot)
                            .copied()
                            .map(Into::into);
                        let path = if let Some(scope) = prior_computed
                            && let Some(&path) = scope.image.global_computed.get(&slot)
                            && store.transfer_bundle_state(scope.registration.token, token, path)
                        {
                            if fault.is_none() && store.get(path) != Some(value) {
                                store.set_bundle_sample_slot(path, Some(value.clone()));
                            }
                            Some(path)
                        } else {
                            store.allocate_bundle_readback(token, value.clone())
                        };
                        if let Some(path) = path {
                            store.set_path_fault(path, fault);
                            global_computed.insert(slot, path);
                        }
                    }
                }
            }
            if declaration.tag != rom::STATE {
                continue;
            }
            for binding in owner.refs(declaration) {
                if let Some(slot) = binding.slot
                    && let Some(value) = self.bundle.globals.get(&slot)
                {
                    let old = previous
                        .as_ref()
                        .and_then(|prior| prior.global(self, id, slot));
                    let target = WriteTarget::State {
                        instance: usize::MAX,
                        slot,
                    };
                    let is_secret = secret_targets.contains_key(&target);
                    if let Some(path) = bind_state(store, target, old, value, is_secret) {
                        global_state.insert(slot, path);
                    }
                }
            }
        }
        let has_handlers = !sites.is_empty() || self.dynamic_handlers();
        self.bundle.lifecycle.events.event_positions.clear();
        self.bundle.lifecycle.events.registered.clear();
        self.bundle.lifecycle.events.index_from(0);
        let mut frames = Frames::default();
        let mut roots = HandlerRoots::default();
        let routes = capture_handlers(self, sites, &mut roots, &mut frames);
        let image =
            Image {
                bundle: self.bundle.program.clone(),
                rom: has_handlers.then(|| Arc::clone(&self.bundle.rom)),
                pools: self.bundle.pools.clone(),
                externs: crate::collect_btree_map(
                    self.bundle.bus.externs.iter().map(|(&slot, external)| {
                        (slot, (external.path, external.descriptor.flags()))
                    }),
                ),
                actions,
                fields: self.bundle.record_fields.clone(),
                global_state,
                global_computed,
                sandboxed: self.bundle.sandbox.is_some(),
                allow_mod_hdr_headroom: self.host.inputs.profile.allow_mod_hdr_headroom,
                snapshot: RwLock::new(Arc::new(EventInputs {
                    state,
                    backing,
                    emit_spans: self.bundle.program.emit_spans(),
                    globals: if has_handlers {
                        self.bundle.globals.clone()
                    } else {
                        Default::default()
                    },
                    frames,
                    theme_scopes: if has_handlers {
                        crate::collect_btree_map(
                            self.bundle
                                .nodes
                                .indexed()
                                .filter(|(_, node)| node.has_lexical_style())
                                .map(|(index, node)| {
                                    (
                                        index,
                                        ThemeScope {
                                            hud_factor: node.effective_hud_scale,
                                            parent: self.nearest_theme_index(node.theme_parent),
                                            themes: node.themes.clone(),
                                        },
                                    )
                                }),
                        )
                    } else {
                        ThemeScopes::new()
                    },
                    inherited_themes: self.bundle.inherited_row_themes.clone(),
                    root_style: self.root_style().clone(),
                    environment: self.host.environment,
                    input_roles: self.host.inputs.input_roles.clone(),
                    presentation_seat: self.host.inputs.presentation_seat,
                })),
            };
        let mut lenses = Lenses::new();
        for node in self.bundle.nodes.iter() {
            for (_, channel) in &node.writebacks {
                retain_lens(&mut lenses, &image, channel, prior_scope, token, store);
            }
        }
        let image = Arc::new(image);
        let lifetime = Arc::new(());
        self.install_routes(tree, store, routes, (&image, &lifetime, token), preserved);
        self.bundle.lifecycle.events.event_scope = Some(Scope {
            environment: self.host.environment,
            has_handlers,
            roots,
            registration,
            _lifetime: lifetime,
            lenses,
            image,
        });
        self.bind_native_outputs(store, token);
        self.install_write_bindings(tree);
        store.retain_published_mount(token);
    }

    fn install_routes(
        &self,
        tree: &mut UiTree,
        store: &mut DataStore,
        routes: Vec<Routes>,
        (image, lifetime, token): (&Arc<Image>, &Arc<()>, MountToken),
        preserved: Option<&PreservedRoutes>,
    ) {
        for Routes {
            node: retained_index,
            handlers,
            readbacks,
        } in routes
        {
            let node = &self.bundle.nodes[retained_index];
            let containers = self
                .bundle
                .lifecycle
                .queries
                .hosts(retained_index)
                .map(|host| host.and_then(|node| tree.occupant_id(node)));
            let routes = handlers.into_iter().map(|handler| BundleEventRoute {
                kind: handler.kind,
                node: node.node,
                containers,
                theme_scope: self.nearest_theme_index(handler.theme_parent),
                image: image.clone(),
                frame: handler.frame,
                handler: handler.body,
                signature: handler.signature,
                readbacks: readbacks.clone(),
                reachable: OnceLock::new(),
            });
            store.install_bundle_events(
                tree,
                node.node,
                token,
                lifetime,
                routes,
                preserved
                    .and_then(|map| map.get(&node.node))
                    .map(SmallVec::as_slice),
            );
        }
    }

    pub(super) fn has_event_handlers(&self) -> bool {
        self.bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .is_some_and(|s| s.has_handlers)
    }

    pub(super) fn release_scoped_lenses(
        &mut self,
        nodes: &[usize],
    ) -> Vec<(PathId, SmallVec<[ValueField; 2]>)> {
        let mut unused = Vec::new();
        if let Some(scope) = &mut self.bundle.lifecycle.events.event_scope
            && !scope.lenses.is_empty()
        {
            for &i in nodes {
                for (_, channel) in &self.bundle.nodes[i].writebacks {
                    if !channel.fields.is_empty()
                        && let Some(base) = scope.image.path(channel.target)
                        && let Some(lens) = scope
                            .lenses
                            .get_mut(&base)
                            .and_then(|ls| ls.get_mut(&channel.fields))
                    {
                        lens.readers -= 1;
                        if lens.readers == 0 {
                            unused.push((base, channel.fields.clone()));
                        }
                    }
                }
            }
        }
        unused
    }

    // Retain paths by surviving declaration, independently of slot reuse. A
    // pinned dispatch keeps the prior paths together with its prior frames.
    pub(super) fn patch_scoped_paths(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        old: &[usize],
        prior: &rustc_hash::FxHashMap<usize, Option<usize>>,
        nodes: &[usize],
        unused: Vec<(PathId, SmallVec<[ValueField; 2]>)>,
    ) {
        let Some(scope) = &mut self.bundle.lifecycle.events.event_scope else {
            return;
        };
        let token = scope.token();
        let mut retired = Vec::new();
        if !prior.is_empty() || !old.is_empty() {
            scope.image.update_snapshot(|inputs| {
                let mut paths = BTreeMap::new();
                for &i in old {
                    for (backing, map) in [(false, &mut inputs.state), (true, &mut inputs.backing)]
                    {
                        while let Some((&key, _)) = map.range((i, 0)..=(i, u16::MAX)).next() {
                            if let Some(path) = map.remove(&key) {
                                paths.insert((backing, key), path);
                            }
                        }
                    }
                }
                for (&index, &previous) in prior {
                    let instance = &self.bundle.instances[index];
                    let owner = &self.bundle.rom.owners[&instance.owner];
                    for (target, value) in frame_paths(index, instance, owner) {
                        let (backing, slot, table) = match target {
                            WriteTarget::State { slot, .. } => (false, slot, &mut inputs.state),
                            WriteTarget::Backing { slot, .. } => (true, slot, &mut inputs.backing),
                            WriteTarget::Extern(_) => continue,
                        };
                        let secret = self.bundle.secret_targets.contains_key(&target);
                        let cold = self.bundle.cold_secrets.remove(&target);
                        let existing = previous
                            .and_then(|i| paths.remove(&(backing, (i, slot))))
                            .filter(|&path| {
                                if secret && store.privacy(path) != Some(PathPrivacy::Secret) {
                                    retired.push(path);
                                    return false;
                                }
                                true
                            });
                        let path = existing.or_else(|| {
                            if secret {
                                store
                                    .allocate_bundle_secret_state(token, initial_value(cold, value))
                            } else {
                                store.allocate_bundle_state(token, value.clone())
                            }
                        });
                        if let Some(path) = path {
                            table.insert((index, slot), path);
                        }
                    }
                }
                retired.extend(paths.into_values());
            });
        }
        for &i in nodes {
            for (_, channel) in &self.bundle.nodes[i].writebacks {
                retain_lens(&mut scope.lenses, &scope.image, channel, None, token, store);
            }
        }
        for (base, fields) in unused {
            if let Some(paths) = scope.lenses.get_mut(&base)
                && paths.get(&fields).is_some_and(|l| l.readers == 0)
                && let Some(lens) = paths.remove(&fields)
            {
                retired.push(lens.path);
                if paths.is_empty() {
                    scope.lenses.remove(&base);
                }
            }
        }
        store.retire_bundle_paths(tree, token, retired);
    }

    pub(super) fn remove_row_events(
        &mut self,
        removed: &[usize],
        tree: &mut UiTree,
        store: &mut DataStore,
    ) {
        let events = &mut self.bundle.lifecycle.events;
        let Some(scope) = &mut events.event_scope else {
            return;
        };
        if events.event_positions.is_empty() {
            return;
        }
        // Retire only actual sites. A swap can move another site of the
        // same node, so keep its position list indexed until the last pop.
        let mut pending = SmallVec::<[usize; 8]>::new();
        for &id in removed {
            if !events.registered.get_mut(id).is_some_and(std::mem::take) {
                continue;
            }
            if let Some(roots) = scope.roots.remove(&id) {
                pending.extend(roots);
            }
            while let Some(index) = events
                .event_positions
                .get_mut(&id)
                .and_then(|slots| slots.pop())
            {
                let last = events.event_sites.len() - 1;
                events.event_sites.swap_remove(index);
                if let Some(moved) = events.event_sites.get(index)
                    && let Some(slots) = events.event_positions.get_mut(&moved.node)
                    && let Some(slot) = slots.iter_mut().find(|slot| **slot == last)
                {
                    *slot = index;
                }
            }
            events.event_positions.remove(&id);
            store.retire_node_events(tree, self.bundle.nodes[id].node);
        }
        // Avoid copying a pinned snapshot for a display-only removal.
        if !pending.is_empty() {
            scope.image.update_snapshot(|snapshot| {
                for index in pending {
                    let Some(frame) = snapshot.frames.get_mut(&index) else {
                        continue;
                    };
                    frame.references -= 1;
                    if frame.references == 0 {
                        snapshot.frames.remove(&index);
                    }
                }
            });
        }
    }

    pub(super) fn has_row_events(&self, nodes: &[usize]) -> bool {
        nodes
            .iter()
            .any(|&i| self.bundle.lifecycle.events.has_site(i))
    }

    /// Link handlers from a verified template before any live slots change.
    pub(super) fn prepare_display_events(
        &self,
        original: &[usize],
        original_frames: &[usize],
        nodes: &[usize],
        frames: Vec<usize>,
    ) -> Result<Option<RowEvents>, BundleError> {
        let mut result = RowEvents::without_handlers(frames);
        let events = &self.bundle.lifecycle.events;
        for (offset, &index) in original.iter().enumerate() {
            let Some(positions) = events.event_positions.get(&index) else {
                continue;
            };
            for &position in positions {
                let event = &events.event_sites[position];
                let Some(frame) = original_frames.iter().position(|&f| f == event.frame) else {
                    return Ok(None);
                };
                if event.node != index
                    || event.theme_parent != Some(index)
                    || event.native.is_some()
                    || self.event_site_container_axes(event) != 0
                {
                    return Ok(None);
                }
                for (slots, row) in result
                    .frames
                    .chunks_exact(original_frames.len())
                    .zip(nodes.chunks_exact(original.len()))
                {
                    let target = slots[frame];
                    let node = row[offset];
                    self.link_event_sites(
                        std::slice::from_ref(event),
                        &mut result.sites,
                        |_| Some(node),
                        |_| Some(target),
                    )?;
                    result.entering.push(Site {
                        node,
                        frame: target,
                        theme_parent: Some(node),
                        body: event.body,
                        native: None,
                    });
                }
            }
        }
        Ok(result.can_attach(self).then_some(result))
    }

    pub(super) fn prepare_row_events(
        &mut self,
        prefix: usize,
        nodes: &[usize],
        frames: &[usize],
    ) -> Result<RowEvents, BundleError> {
        let mut sites = BTreeMap::new();
        self.link_handlers(
            &mut sites,
            |i| nodes.get(i).copied(),
            |i| frames.get(i).copied(),
        )?;
        let mut entering = std::mem::take(&mut self.bundle.lifecycle.events.event_sites);
        for site in &mut entering {
            site.node = *nodes.get(site.node).ok_or(rom::INVALID)?;
            site.frame = *frames.get(site.frame).ok_or(rom::INVALID)?;
            if let Some(parent) = &mut site.theme_parent {
                *parent = *nodes.get(*parent).ok_or(rom::INVALID)?;
            }
        }
        Ok(RowEvents {
            frames: frames[prefix..].to_vec(),
            entering,
            sites,
        })
    }

    pub(super) fn add_scoped_events(
        &mut self,
        RowEvents {
            frames: _,
            entering,
            sites,
        }: RowEvents,
        tree: &mut UiTree,
        store: &mut DataStore,
        preserved: Option<&PreservedRoutes>,
    ) -> Result<(), BundleError> {
        let Some(scope) = &self.bundle.lifecycle.events.event_scope else {
            return if entering.is_empty() {
                Ok(())
            } else {
                Err(rom::INVALID.into())
            };
        };
        if entering.is_empty() {
            return Ok(());
        }
        let mut roots = HandlerRoots::default();
        let routes = scope.image.update_snapshot(|snapshot| {
            capture_handlers(self, sites, &mut roots, &mut snapshot.frames)
        });
        self.install_routes(
            tree,
            store,
            routes,
            (&scope.image, &scope._lifetime, scope.registration.token),
            preserved,
        );
        let first = self.bundle.lifecycle.events.event_sites.len();
        for site in entering {
            if let Some(input) = self.host.binding_mount {
                let node = &self.bundle.nodes[site.node];
                store.bind_bundle_event_input(
                    tree,
                    node.node,
                    input,
                    node.input_role.as_deref(),
                    &scope._lifetime,
                );
            }
            self.bundle.lifecycle.events.event_sites.push(site);
        }
        self.bundle.lifecycle.events.index_from(first);
        if let Some(scope) = &mut self.bundle.lifecycle.events.event_scope {
            scope.roots.extend(roots);
        }
        Ok(())
    }

    pub(super) fn deactivate_events(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        self.clear_event_routes(tree, store);
        self.retire_events(tree, store);
    }

    pub(super) fn clear_event_routes(&self, tree: &mut UiTree, store: &mut DataStore) {
        if self.bundle.lifecycle.events.event_scope.is_some() {
            for Site { node, .. } in &self.bundle.lifecycle.events.event_sites {
                store.retire_node_events(tree, self.bundle.nodes[*node].node);
            }
        }
    }

    pub(super) fn preserve_event_edit_paths(&self, tree: &UiTree, store: &mut DataStore) {
        if let Some(scope) = &self.bundle.lifecycle.events.event_scope {
            store.preserve_bundle_edit_paths(tree, scope.registration.token);
        }
    }

    pub(super) fn retire_events(&mut self, tree: &UiTree, store: &mut DataStore) {
        // Surviving lenses transfer to the next scope before we hold the retiring ones.
        if let Some(scope) = self.bundle.lifecycle.events.event_scope.take() {
            scope.retire(tree, store);
        }
    }

    fn event_signature(&self, callee: u16, name: &str) -> Result<Signature, BundleError> {
        let owner = self.bundle.rom.owners.get(&callee).ok_or(rom::INVALID)?;
        let declaration = owner
            .children(0)
            .filter(|(_, item)| item.tag == rom::COMPONENT_BODY)
            .flat_map(|(body, _)| owner.children(body))
            .find_map(|(_, item)| {
                (item.tag == rom::EVENT && self.bundle.program.string(item.symbol) == Some(name))
                    .then_some(item)
            })
            .ok_or(rom::INVALID)?;
        let (fields, remainder) = owner.payload(declaration).as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(rom::INVALID.into());
        }
        fields
            .iter()
            .map(|&[name, ty]| {
                let name = if name == rom::NO_REF {
                    None
                } else {
                    Some(SmolStr::new(
                        self.bundle.program.string(name).ok_or(rom::INVALID)?,
                    ))
                };
                let ty = u16::try_from(ty).map_err(|_| rom::INVALID)?;
                if !self.bundle.program.is_valid_type(ty) {
                    return Err(rom::INVALID.into());
                }
                Ok((name, ty))
            })
            .collect()
    }

    pub(super) fn event_state<'a>(
        &self,
        store: &'a DataStore,
        instance: usize,
        slot: u16,
    ) -> Option<&'a UiValue> {
        store.public_value(
            *self
                .bundle
                .lifecycle
                .events
                .event_scope
                .as_ref()?
                .image
                .read_snapshot()
                .state
                .get(&(instance, slot))?,
        )
    }

    pub(super) fn backing_value<'a>(
        &self,
        store: &'a DataStore,
        index: usize,
        slot: u16,
    ) -> Option<&'a UiValue> {
        store.public_value(self.diagnostic_input_path(Some(index), OP_LOAD_PARAM, slot)?)
    }

    fn install_write_bindings(&self, tree: &mut UiTree) {
        for (index, _) in self.bundle.nodes.indexed() {
            self.install_node_write_bindings(tree, index);
        }
    }

    pub(super) fn install_node_write_bindings(&self, tree: &mut UiTree, index: usize) {
        let node = &self.bundle.nodes[index];
        let bindings: SmallVec<[_; 2]> = node
            .writebacks
            .iter()
            .filter_map(|(name, channel)| Some((name.clone(), self.resolve_channel(channel)?)))
            .collect();
        tree.set_write_bindings(node.node, &bindings);
    }

    pub(super) fn resolve_channel(&self, channel: &WriteChannel) -> Option<WriteBinding> {
        let path = if channel.fields.is_empty() {
            match channel.target {
                WriteTarget::Extern(path) => path,
                target => self
                    .bundle
                    .lifecycle
                    .events
                    .event_scope
                    .as_ref()?
                    .image
                    .path(target)?,
            }
        } else {
            let base = self.diagnostic_target_path(channel.target)?;
            self.row_lens_path(base, &channel.fields)?
        };
        Some(WriteBinding::new(path, channel.commit))
    }

    pub(super) fn global_value<'a>(
        &'a self,
        store: &'a DataStore,
        slot: u16,
    ) -> Option<&'a UiValue> {
        if let Some(path) = self
            .bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .and_then(|scope| scope.image.global_state.get(&slot).copied())
        {
            return store.public_value(path);
        }
        (!self
            .bundle
            .secret_targets
            .contains_key(&WriteTarget::State {
                instance: usize::MAX,
                slot,
            }))
        .then(|| self.bundle.globals.get(&slot))
        .flatten()
    }

    pub(super) fn refresh_event_inputs(&mut self) {
        if let Some(scope) = &mut self.bundle.lifecycle.events.event_scope {
            scope.environment = self.host.environment;
        }
        if let Some(scope) = self
            .bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .filter(|scope| scope.has_handlers)
        {
            scope.image.update_snapshot(|snapshot| {
                for (&index, frame) in &mut snapshot.frames {
                    if !self.bundle.parked_frames.contains(&index) {
                        frame.refresh(&self.bundle.instances[index]);
                    }
                }
                refresh_slots(&mut snapshot.globals, &self.bundle.globals);
                snapshot.environment = self.host.environment;
                snapshot.refresh_input_seats(self);
            });
        }
    }

    pub(super) fn refresh_event_input_seats(&self) {
        if let Some(scope) = self
            .bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .filter(|scope| scope.has_handlers)
        {
            scope
                .image
                .update_snapshot(|snapshot| snapshot.refresh_input_seats(self));
        }
    }

    pub(super) fn refresh_event_source_metadata(&self) {
        if let Some(scope) = &self.bundle.lifecycle.events.event_scope {
            scope.refresh_emit_spans(&self.bundle.program);
        }
    }

    pub(super) fn global_readback_path(&self, slot: u16) -> Option<PathId> {
        let image = &self.bundle.lifecycle.events.event_scope.as_ref()?.image;
        image
            .global_state
            .get(&slot)
            .or_else(|| image.global_computed.get(&slot))
            .copied()
    }

    pub(super) fn publish_computed_readbacks(&mut self, store: &mut DataStore, full: bool) {
        if let Some(scope) = &self.bundle.lifecycle.events.event_scope {
            let paths = &scope.image.global_computed;
            let changed = |slot: u16| paths.get(&slot).map(|&path| (slot, path));
            let mut publish = |(slot, path)| {
                let fault = self
                    .scratch
                    .computed_faults
                    .get(&slot)
                    .copied()
                    .map(Into::into);
                store.set_path_fault(path, fault);
                if fault.is_none()
                    && let Some(value) = self.bundle.globals.get(&slot)
                    && store.get(path) != Some(value)
                {
                    store.set_bundle_sample_slot(path, Some(value.clone()));
                }
            };
            if full {
                paths
                    .iter()
                    .for_each(|(&slot, &path)| publish((slot, path)));
            } else {
                self.scratch
                    .computed_readbacks_dirty
                    .iter()
                    .copied()
                    .filter_map(changed)
                    .for_each(publish);
            }
        }
        self.scratch.computed_readbacks_dirty.clear();
    }

    pub(super) fn refresh_event_environment(&mut self) {
        if let Some(scope) = &mut self.bundle.lifecycle.events.event_scope
            && scope.has_handlers
            && scope.environment != self.host.environment
        {
            scope.environment = self.host.environment;
            scope
                .image
                .update_snapshot(|snapshot| snapshot.environment = scope.environment);
        }
    }

    pub(super) fn refresh_event_theme(&self, index: usize) {
        if let Some(scope) = self
            .bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .filter(|scope| scope.has_handlers)
        {
            scope.image.update_snapshot(|snapshot| {
                if let Some(themes) = snapshot.theme_scopes.get_mut(&index) {
                    themes.hud_factor = self.bundle.nodes[index].effective_hud_scale;
                    themes.themes.clone_from(&self.bundle.nodes[index].themes);
                }
            });
        }
    }

    pub(super) fn refresh_event_inherited_themes(&self) {
        if let Some(scope) = &self.bundle.lifecycle.events.event_scope {
            scope.image.update_snapshot(|snapshot| {
                snapshot.root_style.clone_from(self.root_style());
                snapshot
                    .inherited_themes
                    .clone_from(&self.bundle.inherited_row_themes);
            });
        }
    }

    // Keep lexical routing metadata and capacity for renewal, but no row samples.
    pub(super) fn clear_row_event_values(&self, index: usize) {
        if let Some(scope) = self
            .bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .filter(|s| s.has_handlers && s.image.captures(index))
        {
            scope.image.update_snapshot(|snapshot| {
                if let Some(frame) = snapshot.frames.get_mut(&index) {
                    frame.parameters.clear();
                    frame.values.clear();
                    frame.contexts.clear();
                }
            });
        }
    }

    pub(super) fn queue_event_value(&mut self, target: super::ports::ProbeSlot) {
        if let Some(scope) = &self.bundle.lifecycle.events.event_scope
            && scope.has_handlers
            && target.0.is_none_or(|index| scope.image.captures(index))
        {
            self.scratch.event_values.push(target);
        }
    }

    pub(super) fn publish_event_values(&mut self) {
        if self.scratch.event_values.is_empty() {
            return;
        }
        let values = self.scratch.event_values.drain(..);
        let Some(scope) = self
            .bundle
            .lifecycle
            .events
            .event_scope
            .as_ref()
            .filter(|scope| scope.has_handlers)
        else {
            return;
        };
        scope.image.update_snapshot(|snapshot| {
            for (frame, opcode, slot) in values {
                if let Some(index) = frame {
                    let Some(frame) = snapshot.frames.get_mut(&index) else {
                        continue;
                    };
                    let instance = &self.bundle.instances[index];
                    let (samples, current) = match opcode {
                        OP_LOAD_PARAM => (&mut frame.parameters, &instance.parameters),
                        OP_LOAD_CONTEXT => (&mut frame.contexts, &instance.contexts),
                        _ => (&mut frame.values, &instance.values),
                    };
                    if let Some(value) = current.get(&slot) {
                        samples.entry(slot).or_default().clone_from(value);
                    }
                } else if let Some(value) = self.bundle.globals.get(&slot) {
                    snapshot.globals.entry(slot).or_default().clone_from(value);
                }
            }
        });
    }
}

impl BundleEventRoute {
    pub(crate) fn kind(&self) -> &EventKind {
        &self.kind
    }

    pub(crate) fn route_fingerprint(&self) -> Option<u64> {
        let snapshot = self.image.read_snapshot();
        let mut fingerprint = RouteFingerprint {
            snapshot: &snapshot,
            image: &self.image,
            frames: &snapshot.frames,
            visited: FxHashSet::default(),
            remaining: MAX_OPERATIONS,
            hash: Blake3Hasher::new(),
        };
        if let Some(signature) = &self.signature {
            fingerprint
                .hash
                .update(&(signature.len() as u32).to_le_bytes());
            for (name, _) in signature {
                fingerprint.hash_str(name.as_deref());
            }
        }
        fingerprint.block(self.frame, self.handler, 0)?;
        let digest = fingerprint.hash.finalize();
        Some(u64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]))
    }

    pub(crate) fn delivers(&self) -> bool {
        *self.reachable.get_or_init(|| {
            let snapshot = self.image.read_snapshot();
            Reachability {
                image: &self.image,
                frames: &snapshot.frames,
                visited: FxHashSet::default(),
                remaining: MAX_OPERATIONS,
            }
            .block(self.frame, self.handler, 0)
            .unwrap_or(false)
        })
    }

    pub(crate) fn prepare(
        &self,
        tree: &UiTree,
        store: &DataStore,
        event: &AuthoredEvent,
    ) -> Option<(StagedWrites, Effects, Faults)> {
        let snapshot = self.image.read_snapshot();
        let environment = store
            .surface_environment(event.surface.tree(), event.surface.root())
            .or(snapshot.environment);
        let rtl = tree
            .layout_direction_for(
                self.node,
                store
                    .locale_direction()
                    .unwrap_or_else(|| tree.root_direction()),
            )
            .is_rtl();
        let mut script = Script {
            image: &self.image,
            snapshot: &snapshot,
            store,
            tree,
            node: Some(self.node),
            container: super::queries::read_extents(
                tree,
                self.containers.map(|host| {
                    host.filter(|host| host.is_live_in(tree))
                        .map(|host| host.node())
                }),
            ),
            theme_scope: self.theme_scope,
            environment,
            rtl,
            event,
            scratch: Default::default(),
            remaining: MAX_OPERATIONS,
            captures: Values::new(),
            locals: StagedWrites::default(),
            host_writes: StagedWrites::default(),
            actions: SmallVec::new(),
            faults: SmallVec::new(),
        };
        if let Some(signature) = &self.signature {
            let values = script.native_payload(signature, event.payload.as_ref())?;
            script.handler(self.frame, self.handler, Payload::Forwarded(&values), 0)?;
        } else {
            script.handler(
                self.frame,
                self.handler,
                Payload::Native(event.payload.as_ref()),
                0,
            )?;
        }
        script
            .actions
            .iter()
            .all(|action| tree.accepts_action(action))
            .then_some((script.locals, script.actions, script.faults))
    }

    pub(crate) fn changes_request_readback(
        &self,
        store: &DataStore,
        staged: &StagedWrites,
        event: &AuthoredEvent,
        prop: &str,
    ) -> bool {
        if staged.is_empty() {
            return false;
        }
        let Some(&Expression {
            frame,
            dag,
            theme_scope,
        }) = self.readbacks.get(prop)
        else {
            return false;
        };
        let snapshot = self.image.read_snapshot();
        let tree = UiTree::new();
        let mut before_script = Script {
            image: &self.image,
            snapshot: &snapshot,
            store,
            tree: &tree,
            node: None,
            container: [None; 2],
            theme_scope,
            environment: snapshot.environment,
            rtl: false,
            event,
            scratch: Default::default(),
            remaining: MAX_OPERATIONS,
            captures: Values::new(),
            locals: StagedWrites::default(),
            host_writes: StagedWrites::default(),
            actions: SmallVec::new(),
            faults: SmallVec::new(),
        };
        let before = before_script.eval(frame, dag);
        before_script.locals = staged.clone();
        let after = before_script.eval(frame, dag);
        matches!((before, after), (Some(before), Some(after)) if before != after)
    }
}

enum Payload<'a> {
    Native(Option<&'a UiValue>),
    Forwarded(&'a [UiValue]),
}

#[derive(Clone, Copy)]
enum Projection {
    Local,
    Host,
    Index(u16),
}

struct Script<'a> {
    image: &'a Image,
    snapshot: &'a EventInputs,
    store: &'a DataStore,
    tree: &'a UiTree,
    node: Option<NodeId>,
    container: [Option<f32>; 2],
    theme_scope: Option<usize>,
    environment: Option<SurfaceEnvironment>,
    rtl: bool,
    event: &'a AuthoredEvent,
    scratch: fret_core::runtime::FrameScratchBytes,
    remaining: usize,
    captures: Values,
    locals: StagedWrites,
    host_writes: StagedWrites,
    actions: Effects,
    faults: Faults,
}

impl<'a> Script<'a> {
    fn native_payload(
        &self,
        signature: &[(Option<SmolStr>, u16)],
        payload: Option<&UiValue>,
    ) -> Option<SmallVec<[UiValue; 4]>> {
        let fields = RecordFields(&self.image.fields);
        match (signature, payload) {
            ([], None) => Some(SmallVec::new()),
            ([(_, ty)], None)
                if vm::accepts_ui(&self.image.bundle, &fields, *ty, &UiValue::Null) =>
            {
                Some(smallvec::smallvec![UiValue::Null])
            }
            ([(_, ty)], Some(value)) if vm::accepts_ui(&self.image.bundle, &fields, *ty, value) => {
                Some(smallvec::smallvec![value.clone()])
            }
            (signature, Some(UiValue::Object(values))) if values.len() == signature.len() => {
                signature
                    .iter()
                    .map(|(name, ty)| {
                        let value = values.get(name.as_ref()?)?;
                        vm::accepts_ui(&self.image.bundle, &fields, *ty, value)
                            .then(|| value.clone())
                    })
                    .collect()
            }
            _ => None,
        }
    }

    fn owner(&self, frame: usize) -> Option<&'a rom::Owner> {
        self.image
            .rom
            .as_ref()?
            .owners
            .get(&self.snapshot.frames.get(&frame)?.owner)
    }

    fn handler(
        &mut self,
        frame: usize,
        index: usize,
        payload: Payload<'_>,
        depth: usize,
    ) -> Option<()> {
        let owner = self.owner(frame)?;
        for (_, binder) in owner
            .children(index)
            .filter(|(_, record)| record.tag == rom::BIND_FIELD)
        {
            let &[ordinal, slot] = owner.payload(binder) else {
                continue;
            };
            let ordinal = ordinal as usize;
            let slot = u16::try_from(slot).ok()?;
            let value = match &payload {
                Payload::Forwarded(values) => values.get(ordinal),
                Payload::Native(Some(UiValue::Object(fields))) => self
                    .image
                    .bundle
                    .string(binder.symbol)
                    .and_then(|name| fields.get(name)),
                Payload::Native(Some(value)) if ordinal == 0 => Some(*value),
                _ => None,
            }?;
            self.captures
                .insert((frame, OP_LOAD_PARAM, slot), value.clone());
        }
        self.block(frame, index, depth)
    }

    fn block(&mut self, frame: usize, index: usize, depth: usize) -> Option<()> {
        if depth >= MAX_DEPTH {
            return None;
        }
        let owner = self.owner(frame)?;
        for (child, record) in owner.children(index) {
            self.remaining = self.remaining.checked_sub(1)?;
            match record.tag {
                rom::HANDLER | rom::ELSE_HANDLER => self.block(frame, child, depth + 1)?,
                rom::LET => {
                    for binding in owner.refs(record) {
                        let value = self.eval(frame, binding.dag)?;
                        self.captures
                            .insert((frame, OP_LOAD_STATE, binding.slot?), value);
                    }
                }
                rom::SET => {
                    let &[value, target] = owner.payload(record) else {
                        return None;
                    };
                    self.write(frame, value, &[target], false)?;
                }
                rom::EMIT if record.flags == 1 => {
                    let (&value, targets) = owner.payload(record).split_first()?;
                    self.write(frame, value, targets, true)?;
                }
                rom::EMIT => self.emit(frame, child, depth + 1)?,
                rom::IF_HANDLER => {
                    let &[dag, yes, no] = owner.payload(record) else {
                        return None;
                    };
                    let branch = match self.eval(frame, dag)? {
                        UiValue::Bool(true) => yes,
                        UiValue::Bool(false) => no,
                        _ => return None,
                    };
                    if branch != rom::NO_REF {
                        let branch = branch as usize;
                        if branch <= child || branch >= record.end {
                            return None;
                        }
                        self.block(frame, branch, depth + 1)?;
                    }
                }
                rom::MATCH_HANDLER => {
                    let &scrutinee = owner.payload(record).first()?;
                    let binding = owner
                        .refs(record)
                        .find(|binding| binding.dag == scrutinee)?;
                    let value = self.eval(frame, scrutinee)?;
                    self.captures
                        .insert((frame, OP_LOAD_STATE, binding.slot?), value);
                    for (arm, record) in owner
                        .children(child)
                        .filter(|(_, record)| record.tag == rom::HANDLER_ARM)
                    {
                        if self.eval(frame, *owner.payload(record).first()?)
                            == Some(UiValue::Bool(true))
                        {
                            self.block(frame, arm, depth + 1)?;
                            break;
                        }
                    }
                }
                _ => (),
            }
        }
        Some(())
    }

    fn emit(&mut self, frame: usize, index: usize, depth: usize) -> Option<()> {
        let owner = self.owner(frame)?;
        let record = owner.records.get(index)?;
        let name = self.image.bundle.string(record.symbol)?;
        let (args, remainder) = owner.payload(record).as_chunks::<3>();
        if !remainder.is_empty() || record.flags & !2 != 0 {
            return None;
        }
        let named = record.flags == 2;
        let component_event = self
            .image
            .component_event_name(self.snapshot.frames.get(&frame)?, name);
        let (projection, host_target) = if component_event.is_some() {
            (Projection::Local, None)
        } else {
            let Some(&(action, descriptor)) = self.image.actions.get(&blake3_64(name.as_bytes()))
            else {
                return Some(());
            };
            if descriptor.flags() != 0 || (descriptor.payload_layout_hash() == 0) != args.is_empty()
            {
                return None;
            }
            (Projection::Host, Some((action, descriptor)))
        };
        let mut values = SmallVec::<[Option<(u32, UiValue)>; 4]>::from_elem(None, args.len());
        for &[dag, ordinal, key] in args {
            let value = match self.evaluate_result(frame, dag, projection) {
                Ok(value) => value,
                Err(fault) => {
                    let spans = &self.snapshot.emit_spans;
                    let span = spans
                        .binary_search_by_key(&dag, |&(id, _)| id)
                        .ok()
                        .map(|index| spans[index].1);
                    self.faults.push(FrameDiagnosticRecord::Fault {
                        node: self.event.source,
                        dag,
                        span,
                        message: fault.message(),
                    });
                    return Some(());
                }
            };
            if values
                .get_mut(ordinal as usize)?
                .replace((key, value))
                .is_some()
            {
                return None;
            }
        }
        let values: SmallVec<[_; 4]> = values.into_iter().collect::<Option<_>>()?;
        if let Some(event_name) = component_event {
            if let Some((caller, handler)) =
                self.image
                    .forwarded_handler(&self.snapshot.frames, frame, event_name)
            {
                let values: SmallVec<[_; 4]> = values.into_iter().map(|(_, value)| value).collect();
                let theme_scope = std::mem::replace(
                    &mut self.theme_scope,
                    self.snapshot.frames[&frame].entry_theme_scope,
                );
                let result = self.handler(caller, handler, Payload::Forwarded(&values), depth);
                self.theme_scope = theme_scope;
                result?;
            }
            return Some(());
        }
        let Some((action, _descriptor)) = host_target else {
            return Some(());
        };
        let payload = if named {
            let mut object = BTreeMap::new();
            for (key, value) in values {
                let name = self.image.bundle.string(key)?;
                object.insert(SmolStr::new(name), value);
            }
            Some(UiValue::from(object))
        } else {
            let mut values = values.into_iter();
            let payload = values.next().map(|(_, value)| value);
            if values.next().is_some() {
                return None;
            }
            payload
        };
        self.actions.push(UiAction::Trigger {
            source: self.event.origin,
            action,
            payload,
            source_kind: self.event.source_kind,
            seat: self.event.seat,
            surface: self.event.surface,
            tx: self.event.tx,
            point: self.event.point,
            command_context: self.event.command_context.clone(),
        });
        Some(())
    }

    fn write(&mut self, frame: usize, value: u32, targets: &[u32], intent: bool) -> Option<()> {
        let Some((place, ty)) = targets
            .iter()
            .find_map(|&dag| self.place(frame, dag, intent))
        else {
            return intent.then_some(());
        };
        let host = self.store.is_host_source(place.path);
        let actual_dag = self.image.bundle.dag(value)?;
        let actual = actual_dag.result_ty;
        let privacy = self.store.privacy(place.path)?;
        if !type_assignable_to_slot(actual, ty)
            || (privacy == PathPrivacy::Secret && !place.fields.is_empty())
            || (host && privacy == PathPrivacy::Secret && self.image.sandboxed)
        {
            return None;
        }
        // Event RHS expressions never gain read access to PathPrivacy::Secret slots.
        let value = self.evaluate_result(frame, value, Projection::Local).ok()?;
        let staged = if host {
            &mut self.host_writes
        } else {
            &mut self.locals
        };
        let value = if place.fields.is_empty() {
            value
        } else {
            let current = staged
                .get(place.path)
                .or_else(|| self.store.public_value(place.path))?
                .clone();
            ValueField::replace(&place.fields, current, value)?
        };
        if privacy == PathPrivacy::Secret {
            self.store
                .stage_bundle_secret_write(staged, place.path, value.clone())
                .ok()?;
        } else {
            self.store
                .stage_event_write(
                    staged,
                    crate::expr::PathAccess::whole(place.path),
                    value.clone(),
                )
                .ok()?;
        }
        if host {
            self.actions
                .push(self.event.path_edit(place.path, value, None));
        }
        Some(())
    }

    fn place(&mut self, index_of_frame: usize, id: u32, intent: bool) -> Option<(Place, u16)> {
        let frame = self.snapshot.frames.get(&index_of_frame)?;
        let dag = self.image.bundle.dag(id)?;
        if dag.owner != frame.owner || dag.kind != DagOwnerKind::AppComponent {
            return None;
        }
        let ops = dag.ops.as_chunks::<8>().0;
        let mut index = ops.len().checked_sub(1)?;
        let mut fields: SmallVec<[_; 2]> = SmallVec::new();
        let mut prefix = &[][..];
        let path = loop {
            let &[opcode, flags, a0, a1, b0, b1, _, _] = ops.get(index)?;
            let a = u16::from_le_bytes([a0, a1]);
            let b = u16::from_le_bytes([b0, b1]);
            match opcode {
                OP_LOAD_EXTERN if intent => {
                    let &(path, extern_flags) = self.image.externs.get(&a)?;
                    if extern_flags & EXTERN_FLAG_READONLY != 0 || !self.store.is_host_source(path)
                    {
                        return None;
                    }
                    break path;
                }
                OP_LOAD_CONTEXT | OP_LOAD_PARAM if intent => {
                    let channel = std::iter::successors(Some(frame), |frame| {
                        self.snapshot.frames.get(&frame.lexical_parent?)
                    })
                    .find_map(|frame| frame.channels.get(&a))?;
                    prefix = &channel.fields;
                    break self.image.snapshot_path(self.snapshot, channel.target)?;
                }
                OP_LOAD_STATE => {
                    break *self
                        .snapshot
                        .state
                        .get(&(frame.state_scope, a))
                        .or_else(|| self.image.global_state.get(&a))?;
                }
                OP_SELECT if a == b && usize::from(a) < index => index = usize::from(a),
                OP_FIELD_OR_TUPLE_GET if flags & 7 == 1 && usize::from(a) < index => {
                    let ordinal = usize::from(b);
                    let ty = *dag.reg_types.get(usize::from(a))? & !fret_loader::NULLABLE_TYPE_BIT;
                    let name = self
                        .image
                        .fields
                        .get(&ty)
                        .and_then(|fields| fields.get(ordinal))
                        .cloned();
                    fields.push(ValueField { ordinal, name });
                    index = usize::from(a);
                }
                OP_INDEX_LIST if flags & 7 == 3 && usize::from(a) < index => {
                    let ordinal = match self.evaluate(index_of_frame, id, Projection::Index(b))? {
                        UiValue::U64(index) => usize::try_from(index).ok()?,
                        UiValue::I64(index) => usize::try_from(index).ok()?,
                        _ => return None,
                    };
                    fields.push(ValueField {
                        ordinal,
                        name: None,
                    });
                    index = usize::from(a);
                }
                _ => return None,
            }
        };
        fields.reverse();
        if !prefix.is_empty() {
            fields.insert_many(0, prefix.iter().cloned());
        }
        Some((Place { path, fields }, dag.result_ty))
    }

    fn eval(&mut self, frame: usize, id: u32) -> Option<UiValue> {
        self.evaluate(frame, id, Projection::Local)
    }

    fn evaluate(&mut self, frame: usize, id: u32, projection: Projection) -> Option<UiValue> {
        self.evaluate_result(frame, id, projection).ok()
    }

    fn evaluate_result(
        &mut self,
        frame: usize,
        id: u32,
        projection: Projection,
    ) -> vm::VmResult<UiValue> {
        let mut cache = Values::new();
        self.eval_with(
            Expression {
                frame,
                dag: id,
                theme_scope: self.theme_scope,
            },
            &mut cache,
            &mut BTreeSet::new(),
            0,
            projection,
        )
    }

    fn eval_with(
        &mut self,
        Expression {
            frame,
            dag: id,
            theme_scope,
        }: Expression,
        cache: &mut Values,
        pending: &mut BTreeSet<Cell>,
        depth: usize,
        projection: Projection,
    ) -> vm::VmResult<UiValue> {
        let slot = self
            .snapshot
            .frames
            .get(&frame)
            .ok_or(vm::VmFault::InvalidDag)?;
        let dag = self.image.bundle.dag(id).ok_or(vm::VmFault::InvalidDag)?;
        if depth >= MAX_DEPTH {
            return Err(vm::VmFault::Budget);
        }
        if dag.owner != slot.owner || dag.kind != DagOwnerKind::AppComponent {
            return Err(vm::VmFault::InvalidDag);
        }
        let split = self
            .image
            .rom
            .as_deref()
            .map_or(&[][..], |rom| rom.split_lets(&self.image.bundle, id));
        let sources = dag.sources().chain(
            split
                .iter()
                .filter_map(|chunk| self.image.bundle.dag(chunk.dag))
                .flat_map(|chunk| chunk.sources().collect::<SmallVec<[_; 4]>>()),
        );
        for source in sources {
            let local = (frame, source.opcode, source.a);
            let key = lexical_cell(&self.snapshot.frames, local);
            if cache.contains_key(&key) || self.captures.contains_key(&local) {
                continue;
            }
            if let Some(&expression) = self.snapshot.frames[&key.0]
                .computed
                .get(&(source.opcode, source.a))
            {
                if !pending.insert(key) {
                    return Err(vm::VmFault::InvalidDag);
                }
                let value =
                    self.eval_with(expression, cache, pending, depth + 1, Projection::Local)?;
                pending.remove(&key);
                cache.insert(key, value);
            }
        }
        let pseudo = self
            .node
            .map_or_else(super::style::PseudoBits::default, |node| {
                event_pseudo_bits(self.tree, node)
            });
        let input = Inputs {
            image: self.image,
            snapshot: self.snapshot,
            store: self.store,
            tree: self.tree,
            theme_scope,
            environment: self.environment,
            rtl: self.rtl,
            pseudo,
            container: self.container,
            index: frame,
            captures: &self.captures,
            locals: &self.locals,
            cache,
        };
        self.scratch.reset_frame();
        if !split.is_empty() && matches!(projection, Projection::Local) {
            return vm::evaluate_split(
                &self.image.bundle,
                id,
                &input,
                &mut vm::Scratch::Detached(self.tree, &mut self.scratch),
                split,
            );
        }
        vm::evaluate_in_with(
            &self.image.bundle,
            id,
            &input,
            &mut vm::Scratch::Detached(self.tree, &mut self.scratch),
            |result, scratch| match projection {
                Projection::Local => result.value().to_owned_value(scratch),
                Projection::Host => host_action_value(result.value(), &self.image.fields, scratch),
                Projection::Index(register) => {
                    let value = result.register_value(register).ok_or(vm::VmFault::Bounds)?;
                    value
                        .as_u64()
                        .map(UiValue::U64)
                        .or_else(|| value.as_i64().map(UiValue::I64))
                        .ok_or(vm::VmFault::Type)
                }
            },
        )?
    }
}

pub(super) struct RecordFields<'a>(pub(super) &'a BTreeMap<u16, Vec<SmolStr>>);

impl vm::VmInputs for RecordFields<'_> {
    fn load(&self, _: vm::Source) -> Option<vm::InputValue<'_>> {
        None
    }

    fn record_field<'a>(&self, ty: u16, value: &'a UiValue, ordinal: usize) -> Option<&'a UiValue> {
        let UiValue::Object(fields) = value else {
            return None;
        };
        fields.get(
            self.0
                .get(&(ty & !fret_loader::NULLABLE_TYPE_BIT))?
                .get(ordinal)?,
        )
    }
}

pub(super) fn host_value(
    value: vm::ValueRef<'_>,
    fields: &BTreeMap<u16, Vec<SmolStr>>,
    tree: &impl vm::ResolveText,
    depth: usize,
) -> Option<UiValue> {
    host_value_inner(value, fields, tree, depth, None, None)
}

pub(super) fn host_action_value(
    value: vm::ValueRef<'_>,
    fields: &BTreeMap<u16, Vec<SmolStr>>,
    tree: &impl vm::ResolveText,
) -> vm::VmResult<UiValue> {
    value.to_host_action_value(tree, fields)
}

pub(super) fn controller_value(
    value: vm::ValueRef<'_>,
    fields: &BTreeMap<u16, Vec<SmolStr>>,
    tree: &impl vm::ResolveText,
    bundle: &FretBundle,
    (previous, spare): (Option<&UiValue>, Option<UiValue>),
    expect_vec2: bool,
    degree_scalar: bool,
) -> Option<UiValue> {
    let base_ty = value.ty() & !fret_loader::NULLABLE_TYPE_BIT;
    if degree_scalar
        && base_ty == fret_loader::TY_NUMBER_ID
        && let Some(degrees) = value.as_f64()
        && degrees.is_finite()
    {
        return Some(UiValue::F64(degrees.to_radians()));
    }
    if expect_vec2
        && !fields.contains_key(&base_ty)
        && value.len() == Some(2)
        && matches!(
            bundle.nominal_kind(value.ty()),
            Some(fret_loader::NominalTypeKind::Tuple | fret_loader::NominalTypeKind::Struct)
        )
        && let (Some(x), Some(y)) = (
            value.field(0).and_then(super::style::number),
            value.field(1).and_then(super::style::number),
        )
    {
        return Some(UiValue::Vec2([x, y]));
    }
    host_value_inner(value, fields, tree, 0, previous, spare)
}

fn host_length_value(value: vm::ValueRef<'_>, length: vm::LengthValue<'_>) -> Option<UiValue> {
    use fret_core::layout::{CalcLengths, CalcOp, CalcOperator};

    let density = value.density();
    if let Some(core) = length.to_core(density) {
        return Some(UiValue::Length(core));
    }
    if let Some(encoded) = value
        .with_calc_program(length, density, CalcLengths::encode_program)
        .flatten()
    {
        return Some(encoded);
    }
    let mut ops = smallvec::SmallVec::<[CalcOp; 16]>::new();
    for (i, term) in length.core_terms(density).enumerate() {
        ops.push(CalcOp::Length(term));
        if i > 0 {
            ops.push(CalcOp::Operator(CalcOperator::Add));
        }
    }
    CalcLengths::encode_program(&ops)
}

fn host_value_inner(
    value: vm::ValueRef<'_>,
    fields: &BTreeMap<u16, Vec<SmolStr>>,
    tree: &impl vm::ResolveText,
    depth: usize,
    previous: Option<&UiValue>,
    spare: Option<UiValue>,
) -> Option<UiValue> {
    if depth >= MAX_DEPTH {
        return None;
    }
    if let Some(length) = value.as_length() {
        return host_length_value(value, length);
    }
    match value.as_size() {
        Some(vm::SizeValue::Simple(vm::SizeAtom::Length(length))) => {
            return host_length_value(value, length);
        }
        Some(vm::SizeValue::Simple(vm::SizeAtom::Auto)) => {
            return Some(UiValue::Length(Length::Auto));
        }
        Some(_) => return None,
        None => {}
    }
    if let Some(color) = value.as_color() {
        return Some(UiValue::Color(color));
    }
    if let Some(names) = fields.get(&(value.ty() & !fret_loader::NULLABLE_TYPE_BIT))
        && value.len() == Some(names.len())
    {
        if let Some(UiValue::Object(previous)) = previous
            && previous.len() == names.len()
            && names.iter().enumerate().all(|(i, name)| {
                value
                    .field(i)
                    .zip(previous.get(name))
                    .is_some_and(|(value, old)| {
                        host_value_inner(value, fields, tree, depth + 1, Some(old), None).as_ref()
                            == Some(old)
                    })
            })
        {
            return Some(UiValue::Object(previous.clone()));
        }
        let mut object = BTreeMap::new();
        for (i, name) in names.iter().enumerate() {
            let field = host_value_inner(value.field(i)?, fields, tree, depth + 1, None, None)?;
            object.insert(name.clone(), field);
        }
        return Some(UiValue::from(object));
    }
    if !fields.is_empty()
        && value.is_list_or_tuple()
        && let Some(len) = value.len()
    {
        if let Some(UiValue::List(previous)) = previous
            && previous.len() == len
            && (0..len).all(|i| {
                value.field(i).is_some_and(|item| {
                    host_value_inner(item, fields, tree, depth + 1, Some(&previous[i]), None)
                        .as_ref()
                        == Some(&previous[i])
                })
            })
        {
            return Some(UiValue::List(previous.clone()));
        }
        return (0..len)
            .map(|i| host_value_inner(value.field(i)?, fields, tree, depth + 1, None, None))
            .collect::<Option<Vec<_>>>()
            .map(|items| UiValue::List(items.into()));
    }
    if !fields.is_empty()
        && let Some((variant, payload)) = value.as_enum_variant()
    {
        let tag = UiValue::U64(u64::from(variant));
        return match payload {
            None => Some(tag),
            Some(payload) => Some(UiValue::List(
                [
                    tag,
                    host_value_inner(payload, fields, tree, depth + 1, None, None)?,
                ]
                .into(),
            )),
        };
    }
    // Unreflected records use the VM's stored representation. Refill the
    // retired buffer without mutating the snapshot used by change detection.
    if let Some(mut buffer @ UiValue::List(_)) = spare
        && value.len().is_some()
    {
        value.store_in(tree, &mut buffer).ok()?;
        return Some(buffer);
    }
    if let Some(previous @ (UiValue::Str(_) | UiValue::List(_))) = previous
        && value.matches_stored(tree, previous)
    {
        return Some(previous.clone());
    }
    value.to_owned_value(tree).ok()
}

struct Place {
    path: PathId,
    fields: SmallVec<[ValueField; 2]>,
}

struct Inputs<'a> {
    image: &'a Image,
    snapshot: &'a EventInputs,
    store: &'a DataStore,
    tree: &'a UiTree,
    theme_scope: Option<usize>,
    environment: Option<SurfaceEnvironment>,
    rtl: bool,
    pseudo: super::style::PseudoBits,
    container: [Option<f32>; 2],
    index: usize,
    captures: &'a Values,
    locals: &'a StagedWrites,
    cache: &'a Values,
}

impl<'a> Inputs<'a> {
    fn local_input(&self, path: PathId) -> Option<vm::Input<'_>> {
        if self.store.privacy(path)? == PathPrivacy::Secret {
            return None;
        }
        self.locals
            .get(path)
            .or_else(|| self.store.public_value(path))
            .map(vm::Input::Stored)
    }

    fn channel_is_secret(&self, frame_index: usize, slot: u16) -> bool {
        let Some(frame) = self.snapshot.frames.get(&frame_index) else {
            return false;
        };
        std::iter::successors(Some(frame), |frame| {
            self.snapshot.frames.get(&frame.lexical_parent?)
        })
        .find_map(|frame| frame.channels.get(&slot))
        .and_then(|channel| self.image.snapshot_path(self.snapshot, channel.target))
        .is_some_and(|path| self.store.privacy(path) == Some(PathPrivacy::Secret))
    }

    fn token(&self, schema: u16, slot: u16) -> Option<pools::ResolvedToken<'_>> {
        let mut address = (schema, slot);
        let scopes = std::iter::successors(
            self.theme_scope
                .and_then(|scope| self.snapshot.theme_scopes.get(&scope)),
            |scope| self.snapshot.theme_scopes.get(&scope.parent?),
        );
        for scope in scopes {
            if let Some(value) = self.image.pools.theme_override(&scope.themes, &mut address) {
                return Some(pools::TokenValue::Packed(value));
            }
        }
        self.image.pools.root_token(
            &self.snapshot.inherited_themes,
            &self.snapshot.root_style,
            address,
        )
    }
}

impl vm::VmInputs for Inputs<'_> {
    fn keyed_entry(
        &self,
        table: crate::KeyedTableId,
        key: crate::store::keyed::KeyRef<'_>,
    ) -> Option<&UiValue> {
        self.store.keyed_entry(table, key, |_, _| {})
    }

    fn load(&self, source: vm::Source) -> Option<vm::InputValue<'_>> {
        let vm::Source {
            opcode, a, b, ty, ..
        } = source;
        let frame = &self.snapshot.frames[&self.index];
        let key = (self.index, opcode, a);
        let cell = lexical_cell(&self.snapshot.frames, key);
        let declaration = &self.snapshot.frames[&cell.0];
        let value = if let Some(value) = self.captures.get(&key).or_else(|| self.cache.get(&cell)) {
            vm::Input::Stored(value)
        } else {
            match opcode {
                OP_LOAD_EXTERN => {
                    let Some(&(path, _flags)) = self.image.externs.get(&a) else {
                        return (ty & fret_loader::NULLABLE_TYPE_BIT != 0).then_some(
                            vm::InputValue {
                                ty,
                                value: vm::Input::Ui(&UiValue::Null),
                            },
                        );
                    };
                    let privacy = self.store.privacy(path)?;
                    if privacy == PathPrivacy::Secret {
                        return None;
                    }
                    match self.store.public_value(path) {
                        Some(value) => vm::Input::Ui(value),
                        None if ty & fret_loader::NULLABLE_TYPE_BIT != 0 => {
                            vm::Input::Ui(&UiValue::Null)
                        }
                        None => return None,
                    }
                }
                OP_LOAD_PARAM if declaration.host_parameters.contains(&a) => {
                    vm::Input::Ui(declaration.parameters.get(&a)?)
                }
                OP_LOAD_PARAM => {
                    if let Some(&path) = self.snapshot.backing.get(&(declaration.state_scope, a)) {
                        self.local_input(path)?
                    } else if self.channel_is_secret(self.index, a) {
                        return None;
                    } else {
                        vm::Input::Stored(declaration.parameters.get(&a)?)
                    }
                }
                OP_LOAD_CONTEXT => {
                    if self.channel_is_secret(self.index, a) {
                        return None;
                    }
                    vm::Input::Stored(declaration.contexts.get(&a)?)
                }
                OP_LOAD_STATE => {
                    if let Some(&path) = self
                        .snapshot
                        .state
                        .get(&(frame.state_scope, a))
                        .or_else(|| self.image.global_state.get(&a))
                    {
                        self.local_input(path)?
                    } else {
                        vm::Input::Stored(
                            declaration
                                .values
                                .get(&a)
                                .or_else(|| self.snapshot.globals.get(&a))?,
                        )
                    }
                }
                OP_IS_PROVIDED => vm::Input::Bits(u64::from(
                    std::iter::successors(Some(frame), |frame| {
                        self.snapshot.frames.get(&frame.lexical_parent?)
                    })
                    .any(|frame| frame.provided.contains(&a)),
                )),
                OP_HAS_SLOT => {
                    let symbol = u32::from(a) | (u32::from(b) << 16);
                    vm::Input::Bits(u64::from(
                        std::iter::successors(Some(frame), |frame| {
                            self.snapshot.frames.get(&frame.lexical_parent?)
                        })
                        .any(|frame| frame.supplied_slots.contains(&symbol)),
                    ))
                }
                OP_LOAD_TOKEN if a < 2 => crate::runtime::builtin_token_input(
                    self.environment,
                    self.density(),
                    a,
                    b,
                    self.rtl,
                    self.tree.reduced_motion(),
                )?,
                OP_LOAD_TOKEN => {
                    let token = match self.token(a, b)? {
                        pools::TokenValue::Packed(value) => value,
                        pools::TokenValue::Text(text) => {
                            return Some(vm::InputValue {
                                ty,
                                value: vm::Input::Text(text),
                            });
                        }
                    };
                    match token.tag {
                        0 => vm::Input::PremultipliedColor(token.words.map(f32::from_bits)),
                        9 => vm::Input::Text(self.image.bundle.string(token.words[0])?),
                        _ => vm::Input::Bits(token.bits()),
                    }
                }
                OP_LOAD_PSEUDO_STATE => vm::Input::Bits(u64::from(self.pseudo.test(
                    a,
                    b,
                    self.image.bundle.wide_pseudo(),
                ))),
                OP_LOAD_CONTAINER => super::queries::extent_input(self.container, a)?,
                _ => return None,
            }
        };
        Some(vm::InputValue { ty, value })
    }

    fn record_field<'v>(&self, ty: u16, value: &'v UiValue, ordinal: usize) -> Option<&'v UiValue> {
        let key = self
            .image
            .fields
            .get(&(ty & !fret_loader::NULLABLE_TYPE_BIT))?
            .get(ordinal)?;
        let UiValue::Object(fields) = value else {
            return None;
        };
        fields.get(key)
    }

    fn viewport(&self) -> Option<fret_core::layout::ViewportMetrics> {
        self.environment.map(|env| env.viewport)
    }

    fn root_font_size(&self) -> Option<f32> {
        super::queries::extent_root_font_size(self.environment, self.container, false)
    }

    fn localize(
        &self,
        request: vm::LocaleRequest<'_>,
        writer: &mut vm::TextScratch<'_, '_>,
    ) -> Option<vm::Localized> {
        super::localize::format(
            &self.image.bundle,
            self.store,
            &self.snapshot.input_roles,
            self.snapshot.presentation_seat,
            request,
            writer,
        )
    }

    fn density(&self) -> vm::UnitScale {
        let factor = self
            .theme_scope
            .and_then(|i| self.snapshot.theme_scopes.get(&i))
            .map(|scope| scope.hud_factor)
            .or(self.snapshot.root_style.scale)
            .unwrap_or(1.0);
        vm::UnitScale::new(self.environment, factor)
    }

    fn allow_mod_hdr_headroom(&self) -> bool {
        self.image.allow_mod_hdr_headroom
    }
}

fn event_pseudo_bits(tree: &UiTree, id: NodeId) -> super::style::PseudoBits {
    super::style::PseudoBits {
        packed: super::style::pseudo_bits_for_node(tree, id, PseudoState::empty()),
        state: tree.pseudo_state(id),
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use fret_core::{
        ChangeSource, EventKind, UiAction, UiTree,
        layout::{Direction, LayoutPass, ViewportMetrics},
    };

    use crate::{
        DataStore, SurfaceEnvironment, UiValue,
        i18n::{InputPrompt, L10nRequest, Localizer},
        runtime::{BundleMountOptions, FretBundle},
    };

    #[test]
    fn display_event_readbacks_use_the_owning_row_frame() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    state selection: Int = 0
    col { for n in items key n {
        row(w: 1px * n, h: 30px) { on click => set selection = n }
    } }
}"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let path = store.path("items");
        assert!(store.set(path, UiValue::List([1.into(), 2.into()].into())));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[path]),
            )
            .unwrap();
        for count in [2, 3] {
            if count == 3 {
                assert!(store.set(path, UiValue::List([2.into(), 3.into(), 1.into()].into())));
                mount.flush(&mut tree, &mut store).unwrap();
            }
            let mut sites = std::collections::BTreeMap::new();
            mount.link_handlers(&mut sites, Some, Some).unwrap();
            let routes = super::capture_handlers(
                &mount,
                sites,
                &mut Default::default(),
                &mut Default::default(),
            );
            assert_eq!(routes.len(), count);
            for route in routes {
                let node = &mount.bundle.nodes[route.node];
                assert!(node.initial.is_some() && node.props.is_empty());
                assert_eq!(route.readbacks["w"].frame, node.instance);
                assert_eq!(route.readbacks["h"].frame, node.instance);
            }
        }
    }

    struct UpdatingPrompts {
        image: Arc<super::Image>,
        calls: Arc<AtomicUsize>,
    }

    impl Localizer for UpdatingPrompts {
        fn revision(&self) -> u64 {
            0
        }

        fn locale(&self) -> &str {
            "en"
        }

        fn direction(&self) -> Direction {
            Direction::Ltr
        }

        fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
            false
        }

        fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
            assert_eq!(action, "accept");
            // Fail immediately if dispatch holds the gate across the callback.
            assert!(self.image.snapshot.try_write().is_ok());
            if self.calls.fetch_add(1, Ordering::Relaxed) == 0 {
                let before = self.image.read_snapshot();
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            self.image.update_snapshot(|snapshot| {
                                snapshot.input_roles.clear();
                            })
                        })
                        .join()
                        .unwrap();
                });
                self.image.update_snapshot(|snapshot| {
                    snapshot.environment.as_mut().unwrap().high_contrast = true;
                });
                let after = self.image.read_snapshot();
                assert_eq!(before.input_roles.len(), 1);
                assert!(!before.environment.unwrap().high_contrast);
                assert!(after.input_roles.is_empty());
                assert!(after.environment.unwrap().high_contrast);
            }
            Some(InputPrompt {
                width: 16.0,
                height: 16.0,
                alt: "Enter".into(),
            })
        }
    }

    #[test]
    fn default_slot_context_cycles_release_before_scoped_slot_reuse() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
context supplied: Int = 0
extern readonly shown: Bool
action report(Int)
component Provider() {
    provide supplied: 71
    col { slot }
}
component A() {
    Provider() {
        consume supplied as current
        button { on click => emit report(current) }
    }
}
component B() { button { on click => emit report(29) } }
export component Main() { col &root { if shown { A() } else { B() } } }
"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, true.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_actions(&["report"])
                    .with_extern_paths(&[shown]),
            )
            .unwrap();
        let image = Arc::clone(
            &mount
                .bundle
                .lifecycle
                .events
                .event_scope
                .as_ref()
                .unwrap()
                .image,
        );
        let root = mount.named_node("root").unwrap();
        let mut slot = None;
        for cycle in 0..33 {
            let active = cycle % 2 == 0;
            if cycle != 0 {
                assert!(store.set(shown, active.into()));
                mount.flush(&mut tree, &mut store).unwrap();
            }
            assert!(Arc::ptr_eq(
                &image,
                &mount
                    .bundle
                    .lifecycle
                    .events
                    .event_scope
                    .as_ref()
                    .unwrap()
                    .image
            ));
            let snapshot = image.read_snapshot();
            assert_eq!(snapshot.frames.len(), if active { 3 } else { 2 });
            for (&index, frame) in &snapshot.frames {
                assert_eq!(frame.owner, mount.bundle.instances[index].owner);
            }
            let child = tree.children(root)[0];
            let button = if active {
                tree.children(child)[0]
            } else {
                child
            };
            let instance = mount.bundle.nodes[mount.node_index(child).unwrap()].instance;
            if active {
                assert_eq!(*slot.get_or_insert(instance), instance);
            }
            assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
            let actions: Vec<_> = store
                .publish_frame(&mut tree, [&mut mount])
                .unwrap()
                .into_actions()
                .collect();
            let expected = if active { 71 } else { 29 };
            assert!(
                matches!(actions.as_slice(), [UiAction::Trigger {payload: Some(UiValue::I64(n)), ..}] if *n == expected),
                "{actions:?}"
            );
        }
    }

    #[test]
    fn dormant_forwarded_handlers_capture_only_their_lexical_chain() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly items: List<Int>
extern readonly shown: Bool
extern readonly amount: Int
action report(Int)
component Label(value: Int) { text(f"{value}") }
component Trigger(value: Int) {
    event confirm(count: Int)
    button { on click => emit self::confirm(count: value) }
}
component Forward(value: Int) { Trigger(value: value) { on confirm(count: n) => emit report(n) } }
export component Main() {
    col {
        for item in items key item { Label(value: item) }
        if shown { Forward &trigger(value: amount) }
    }
}"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [items, shown, amount] = ["items", "shown", "amount"].map(|name| store.path(name));
        assert!(store.set(items, (0..128).map(UiValue::I64).collect::<Vec<_>>().into()));
        assert!(store.set(shown, false.into()));
        assert!(store.set(amount, 17_i64.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_actions(&["report"])
                    .with_extern_paths(&[items, shown, amount]),
            )
            .unwrap();
        let snapshot = |mount: &super::MountedBundle| {
            mount
                .bundle
                .lifecycle
                .events
                .event_scope
                .as_ref()
                .unwrap()
                .image
                .read_snapshot()
        };
        assert!(snapshot(&mount).frames.is_empty());
        for value in [17, 23] {
            assert!(store.set(shown, true.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            let button = mount.named_node("trigger").unwrap();
            let pinned = snapshot(&mount);
            assert_eq!(pinned.frames.len(), 3);
            assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
            let actions: Vec<_> = store
                .publish_frame(&mut tree, [&mut mount])
                .unwrap()
                .into_actions()
                .collect();
            assert!(
                matches!(actions.as_slice(), [UiAction::Trigger {payload: Some(UiValue::I64(n)), ..}] if *n == value),
                "{actions:?}"
            );
            assert!(store.set(shown, false.into()));
            assert!(store.set(amount, UiValue::I64(value + 6)));
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(snapshot(&mount).frames.is_empty());
            assert!(
                pinned
                    .frames
                    .values()
                    .any(|frame| frame.parameters.values().any(|v| v == &UiValue::I64(value)))
            );
        }
    }

    #[test]
    fn dispatch_pins_one_snapshot_across_reentrant_and_concurrent_publication() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
state shared_count: Int = 10
action accept()
action report(Int)
export component Main() {
    state local_count: Int = 20
    button &trigger {
        on click => {
            let first = input_prompt(accept)
            let second = input_prompt(accept, seat: .player)
            set shared_count = shared_count + ($env.prefers_high_contrast ? 100 : 1)
            set local_count = local_count + 2
            emit report(shared_count + local_count)
        }
    }
}"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let environment = SurfaceEnvironment::new(ViewportMetrics::new([240.0, 120.0]), 1.0, 1.0);
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_actions(&["accept", "report"])
                    .with_input_roles(&[("player".into(), fret_core::SeatId::PRIMARY)])
                    .with_environment(environment),
            )
            .unwrap();
        let button = mount.named_node("trigger").unwrap();
        let local = mount
            .scoped_state_path(Some(button), "local_count", None)
            .unwrap();
        let global = mount.public_global_path("shared_count").unwrap();
        assert_ne!(global, local);
        let image = Arc::clone(
            &mount
                .bundle
                .lifecycle
                .events
                .event_scope
                .as_ref()
                .unwrap()
                .image,
        );
        let calls = Arc::new(AtomicUsize::new(0));
        store.set_localizer(Some(Box::new(UpdatingPrompts {
            image,
            calls: Arc::clone(&calls),
        })));

        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
        let actions: Vec<_> = store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .into_actions()
            .collect();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(store.get(global), Some(&11_i64.into()));
        assert_eq!(store.get(local), Some(&22_i64.into()));
        assert!(
            matches!(
                actions.as_slice(),
                [UiAction::Trigger {
                    payload: Some(UiValue::I64(33)),
                    ..
                }]
            ),
            "{actions:?}"
        );
    }

    #[test]
    fn event_reads_the_nearest_compatible_container_on_each_axis() {
        let source = r#"@fret(1)
action report(Number) = "report"
export component Main() {
    col &outer(w: 100vw, h: 200px) @container(axis: .size) {
        col &inner(w: 120px, h: 80px) @container(axis: .block) {
            button &probe(w: 20px, h: 20px) {
                on click => emit report((container.w + container.h) / 1px)
            }
        }
    }
}
"#;
        let bundle = crate::runtime::FretBundle::compile_single_module(source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                crate::runtime::BundleMountOptions {
                    actions: &["report"],
                    ..Default::default()
                },
            )
            .unwrap();
        let [outer, inner, button] =
            ["outer", "inner", "probe"].map(|name| mount.named_node(name).unwrap());
        let button_index = mount.node_index(button).unwrap();
        assert_eq!(
            mount.bundle.lifecycle.queries.hosts(button_index),
            [Some(outer), Some(inner)]
        );
        for width in [160.0, 200.0] {
            tree.layout(LayoutPass::new(ViewportMetrics::new([width, 240.0])));
            assert_eq!(
                mount.bundle.lifecycle.queries.extents(button_index, &tree),
                [Some(width), Some(80.0)]
            );
            assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
            let actions: Vec<_> = store
                .publish_frame(&mut tree, [&mut mount])
                .unwrap()
                .into_actions()
                .collect();
            assert!(
                matches!(actions.as_slice(),
                    [UiAction::Trigger { payload: Some(UiValue::F64(value)), .. }] if *value == f64::from(width) + 80.0
                ),
                "{actions:?}"
            );
        }
    }

    #[test]
    fn unrelated_event_handler_in_parked_layer_ignores_sibling_container_queries() {
        let source = r#"@fret(1)
action report(Int) = "report"
export component Main() {
    state tick: Int = 0
    col &host(w: 100vw, h: 200px) @container(axis: .inline) {
        frame &sized(w: 10px, h: 10px) {
            when container.w > 100px { w: 40px }
        }
        button &panel(w: 20px, h: 20px) {
            on click => emit report(tick)
        }
    }
}
"#;
        let bundle = crate::runtime::FretBundle::compile_single_module(source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                crate::runtime::BundleMountOptions {
                    actions: &["report"],
                    ..Default::default()
                },
            )
            .unwrap();
        let panel = mount.named_node("panel").unwrap();
        let panel_index = mount.node_index(panel).unwrap();
        assert_eq!(
            mount.bundle.lifecycle.queries.hosts(panel_index),
            [None, None]
        );
        tree.park_layer(panel).unwrap();
        mount
            .reload(
                &bundle,
                "Main",
                &mut tree,
                &mut store,
                crate::runtime::BundleMountOptions {
                    actions: &["report"],
                    ..Default::default()
                },
            )
            .unwrap();
    }
}
