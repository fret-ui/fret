//! Link verified nominal roles and same-tree state readers in retained preorder.
use super::{
    BundleError, FretBundle, MountedBundle, NodeId,
    rom::{self, INVALID},
};
use fret_loader::{self as abi, LoadError, RomRecordTag as Tag, WireAttachment};
use rustc_hash::FxHashMap;
use smol_str::SmolStr;

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Site {
    pub(super) group: bool,
    pub(super) patches: smallvec::SmallVec<[abi::ThemeContextId; 1]>,
    portal: bool,
    pub(super) wire: WireAttachment,
    pub(super) custom: Option<u32>,
    multi_role: Option<abi::WireEndpoint>,
    routes: Vec<(abi::WireEdgeKind, abi::WireEndpoint)>,
    providers: Vec<u16>,
    consumers: Vec<Watch>,
}
/// A watch slot is relative to the consumer table of its declaring site.
/// Caller slots follow the callee's own slots on the physical root.
#[derive(Clone, Copy)]
pub(super) struct WatchOwner {
    pub(super) node: usize,
    pub(super) base: usize,
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct Watch {
    scope: u16,
    mask: u32,
    negated: bool,
    sibling: bool,
    // Projected subscriptions retain the declaring frame, even on a callee root.
    caller: Option<usize>,

    anchor: usize,
}

impl Site {
    pub(super) fn has_bindings(&self) -> bool {
        self.portal
            || self.custom.is_some()
            || !self.routes.is_empty()
            || self.multi_role.is_some()
            || !self.patches.is_empty()
            || !self.providers.is_empty()
            || !self.consumers.is_empty()
    }
    pub(super) fn merge(
        &mut self,
        other: &Self,
        instance: usize,
        own_controller: Option<u8>,
    ) -> Result<(), LoadError> {
        self.routes.extend_from_slice(&other.routes);
        self.group |= other.group;
        self.portal |= other.portal;
        self.patches.extend_from_slice(&other.patches);
        if let Some(multi) = other.multi_role {
            self.attach_multi_role(multi)?;
        }
        self.merge_wire(other.wire, own_controller)?;
        if let Some(index) = other.custom {
            self.attach_custom(index)?;
        }
        self.providers.extend_from_slice(&other.providers);
        self.consumers
            .extend(other.consumers.iter().map(|&watch| Watch {
                caller: Some(instance),
                ..watch
            }));
        Ok(())
    }
    pub(super) fn caller_base(&self, instance: usize) -> Option<usize> {
        self.consumers
            .iter()
            .position(|watch| watch.caller == Some(instance))
    }
    fn attach_multi_role(&mut self, wire: abi::WireEndpoint) -> Result<(), LoadError> {
        if !matches!(wire,abi::WireEndpoint::BuiltIn(w) if !w.is_present()) {
            if self.multi_role.is_some_and(|existing| existing != wire) {
                return Err(INVALID);
            }
            self.multi_role = Some(wire);
        }
        Ok(())
    }
    fn merge_wire(
        &mut self,
        wire: WireAttachment,
        own_controller: Option<u8>,
    ) -> Result<(), LoadError> {
        if !wire.is_present() || self.wire == wire {
            return Ok(());
        }
        if !self.wire.is_present() {
            self.wire = wire;
            return Ok(());
        }
        // A wrapper control's concrete root can participate in one enclosing controller role
        // (`self.wire` -> `part_name`) while keeping its own wrapped controller role
        // (`self.multi_role` -> `self_part`), matching `KitMultiRole`.
        if own_controller == Some(self.wire.controller_id())
            && wire.controller_id() != self.wire.controller_id()
        {
            let self_wire = std::mem::replace(&mut self.wire, wire);
            return self.attach_multi_role(abi::WireEndpoint::BuiltIn(self_wire));
        }
        if own_controller == Some(wire.controller_id())
            && self.wire.controller_id() != wire.controller_id()
        {
            return self.attach_multi_role(abi::WireEndpoint::BuiltIn(wire));
        }
        Err(INVALID)
    }
    fn attach_custom(&mut self, index: u32) -> Result<(), LoadError> {
        if !self.wire.is_custom() || self.custom.is_some_and(|old| old != index) {
            return Err(INVALID);
        }
        self.custom = Some(index);
        Ok(())
    }
    fn attach(&mut self, wire: WireAttachment) -> Result<(), LoadError> {
        if wire.is_present() {
            if self.wire.is_present() && self.wire != wire {
                return Err(INVALID);
            }
            self.wire = wire;
        }
        Ok(())
    }
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Index {
    sites: FxHashMap<(u16, usize), Site>,
    radii: FxHashMap<(u16, u32), abi::RomCornerRadiusSpec>,
    wires: bool,
    routed: rustc_hash::FxHashSet<abi::WireEndpoint>,
    paired_roles: rustc_hash::FxHashSet<abi::WireEndpoint>,
}
impl Index {
    pub(super) fn radius(&self, owner: u16, binding: u32) -> Option<abi::RomCornerRadiusSpec> {
        self.radii.get(&(owner, binding)).copied()
    }
    pub(super) fn get(&self, owner: u16, index: usize) -> Option<&Site> {
        self.sites.get(&(owner, index))
    }
    pub(super) fn read(bundle: &FretBundle, rom: &rom::Templates) -> Result<Self, LoadError> {
        let mut result = Self::default();
        let mut aliases = FxHashMap::default();
        let mut required = Vec::new();
        for owner in rom.owners.values() {
            let mut stack = Vec::new();
            for (i, r) in owner.records.iter().enumerate() {
                while stack.last().is_some_and(|&(end, _)| end <= i) {
                    stack.pop();
                }
                if r.tag == Tag::Node {
                    stack.push((r.end, i));
                    if r.flags & abi::ROM_NODE_ITEM_GROUP != 0 {
                        result.sites.entry((owner.id, i)).or_default().group = true;
                    }
                }
                if matches!(r.tag, rom::ACTUAL | rom::PROPERTY | rom::BINDING)
                    && !owner.payload(r).is_empty()
                {
                    for binding in owner
                        .refs(r)
                        .filter(|b| b.key.builtin() == Some(abi::BuiltinProp::Radius))
                    {
                        let mut bytes = [0; abi::ROM_CORNER_RADIUS_SPEC_LEN];
                        let words = owner.payload(r);
                        if !matches!(words.len(), 1 | 5) {
                            return Err(INVALID);
                        }
                        for (word, chunk) in words.iter().zip(bytes.as_chunks_mut::<4>().0) {
                            chunk.copy_from_slice(&word.to_le_bytes());
                        }
                        let spec = abi::RomCornerRadiusSpec::decode(&bytes)?;
                        if result
                            .radii
                            .insert((binding.owner_id, binding.binding_index), spec)
                            .is_some_and(|old| old != spec)
                        {
                            return Err(INVALID);
                        }
                    }
                }
                let Some(&(_, node)) = stack.last() else {
                    continue;
                };
                let key = (owner.id, node);
                match r.tag {
                    Tag::WireAttach => {
                        let wire = WireAttachment::from_present_u16(r.flags)?;
                        let site = result.sites.entry(key).or_default();
                        site.attach(wire)?;
                        if wire.is_custom() {
                            let &[index] = owner.payload(r) else {
                                return Err(INVALID);
                            };
                            bundle.custom_endpoint(index).ok_or(INVALID)?;
                            site.attach_custom(index)?;
                        } else if let Some(&edge) = owner.payload(r).first() {
                            let edge = bundle.wire_edges().get(edge as usize).ok_or(INVALID)?;
                            if edge.owner_id != owner.id
                                || edge.source_wire != abi::WireEndpoint::BuiltIn(wire)
                                || edge.node_record_index as usize != node
                            {
                                return Err(INVALID);
                            }
                        }
                        aliases.insert((owner.id, i), key);
                        result.wires = true;
                    }
                    Tag::ThemePatch => {
                        let patch =
                            abi::ThemeContextId::new(u16::try_from(r.handle).map_err(|_| INVALID)?);
                        if bundle.theme_patch(patch).is_none() {
                            return Err(INVALID);
                        }
                        result.sites.entry(key).or_default().patches.push(patch);
                    }
                    Tag::StateScope => {
                        aliases.insert((owner.id, i), key);
                        let id = u16::try_from(r.handle).map_err(|_| INVALID)?;
                        if r.flags == abi::ROM_STATE_SCOPE_PROVIDER {
                            result.sites.entry(key).or_default().providers.push(id);
                        } else {
                            required.push((key, id));
                        }
                    }
                    rom::WHEN if !bundle.state_scope_bindings().is_empty() => {
                        aliases.insert((owner.id, i), key);
                    }
                    Tag::Directive | Tag::DirectiveAttachment
                        if r.flags & abi::ROM_DIRECTIVE_PORTAL != 0
                            && !bundle.state_scopes().is_empty() =>
                    {
                        result.sites.entry(key).or_default().portal = true;
                    }
                    _ => {}
                }
            }
        }
        let resolve = |owner: u16, index: u32| {
            let key = (owner, index as usize);
            let record = rom
                .owners
                .get(&owner)
                .and_then(|o| o.records.get(key.1))
                .ok_or(INVALID)?;
            if record.tag == Tag::Node {
                Ok(key)
            } else {
                aliases.get(&key).copied().ok_or(INVALID)
            }
        };
        let inline = result.wires;
        for row in bundle.wire_attachments() {
            let key = resolve(row.owner_id, row.record_index)?;
            let site = result.sites.entry(key).or_default();
            if inline && site.wire != row.wire {
                return Err(INVALID);
            }
            site.attach(row.wire)?;
            result.wires = true;
        }
        for scope in bundle.state_scopes() {
            let key = resolve(scope.owner_id, scope.anchor_record_index)?;
            let providers = &mut result.sites.entry(key).or_default().providers;
            if !providers.contains(&scope.scope_id) {
                providers.push(scope.scope_id);
            }
        }
        for binding in bundle.state_scope_bindings() {
            let key = resolve(binding.owner_id, binding.consumer_record_index)?;
            result.sites.entry(key).or_default().consumers.push(Watch {
                scope: binding.scope_id,
                mask: binding.watched_mask.bits(),
                sibling: binding.flags & abi::STATE_SCOPE_BINDING_SIBLING != 0,
                negated: binding.flags & abi::STATE_SCOPE_BINDING_NEGATED != 0,
                caller: None,
                anchor: 0,
            });
        }
        for edge in bundle.wire_edges() {
            if matches!(
                edge.kind,
                abi::WireEdgeKind::PairedRole | abi::WireEdgeKind::DelegatedTrigger
            ) {
                result.paired_roles.insert(edge.target_wire);
            }
            if edge.kind != abi::WireEdgeKind::KitMultiRole {
                result.routed.insert(edge.target_wire);
            }
            let owner = rom.owners.get(&edge.owner_id).ok_or(INVALID)?;
            let record = owner
                .records
                .get(edge.node_record_index as usize)
                .ok_or(INVALID)?;
            if record.tag != Tag::Node {
                return Err(INVALID);
            }
            let site = result
                .sites
                .get_mut(&(edge.owner_id, edge.node_record_index as usize))
                .ok_or(INVALID)?;
            let source = site
                .custom
                .and_then(|idx| bundle.wire_index(idx))
                .unwrap_or(abi::WireEndpoint::BuiltIn(site.wire));
            if source != edge.source_wire {
                return Err(INVALID);
            }
            site.routes.push((edge.kind, edge.target_wire));
            if edge.kind == abi::WireEdgeKind::KitMultiRole {
                let site = result
                    .sites
                    .entry((edge.owner_id, edge.node_record_index as usize))
                    .or_default();
                if site.multi_role.replace(edge.target_wire).is_some() {
                    return Err(INVALID);
                }
            }
        }
        if bundle
            .section(fret_loader::SectionKind::ModOverrides)
            .is_some()
        {
            for override_owner in super::rom::overrides(bundle, rom)? {
                let owner = override_owner.owner;
                for record in &owner.records {
                    if !matches!(record.tag, rom::ACTUAL | rom::PROPERTY | rom::BINDING)
                        || owner.payload(record).is_empty()
                    {
                        continue;
                    }
                    for binding in owner
                        .refs(record)
                        .filter(|b| b.key.builtin() == Some(abi::BuiltinProp::Radius))
                    {
                        let words = owner.payload(record);
                        if !matches!(words.len(), 1 | 5) {
                            return Err(INVALID);
                        }
                        let mut bytes = [0; abi::ROM_CORNER_RADIUS_SPEC_LEN];
                        for (word, chunk) in words.iter().zip(bytes.as_chunks_mut::<4>().0) {
                            chunk.copy_from_slice(&word.to_le_bytes());
                        }
                        let spec = abi::RomCornerRadiusSpec::decode(&bytes)?;
                        if result
                            .radii
                            .insert((binding.owner_id, binding.binding_index), spec)
                            .is_some()
                        {
                            return Err(INVALID);
                        }
                    }
                }
            }
        }
        for (key, id) in required {
            if !result
                .get(key.0, key.1)
                .is_some_and(|s| s.consumers.iter().any(|w| w.scope == id))
            {
                return Err(INVALID);
            }
        }
        Ok(result)
    }
}

type ScopeKey = (bool, u64);
type Anchor = (usize, Option<usize>);

struct Frame {
    index: usize,
    boundary: Option<u8>,
    mark: usize,
    portal: Option<usize>,
}

#[derive(Default)]
pub(super) struct Cursor {
    stack: Vec<Frame>,
    active: FxHashMap<ScopeKey, Anchor>,
    undo: Vec<(ScopeKey, Option<Anchor>)>,
    portals: FxHashMap<usize, usize>,
    handles: FxHashMap<NodeId, usize>,
    siblings: bool,
    pending: FxHashMap<usize, Vec<PendingWatch>>,
    portal: Option<usize>,
}

#[derive(Default)]
pub(super) struct Mounted {
    pub(super) sites: FxHashMap<usize, Site>,
    pub(super) visual: FxHashMap<usize, Option<SmolStr>>,
    owners: FxHashMap<usize, usize>,
    controllers: FxHashMap<usize, FxHashMap<u16, u32>>,
    pub(super) pairs: PairIndex,
    targets: FxHashMap<(usize, abi::WireEndpoint), Vec<usize>>,
}
#[derive(Default)]
pub(super) struct PairIndex {
    resolved: FxHashMap<(usize, abi::WireEndpoint), usize>,
    targets: FxHashMap<(usize, abi::WireEndpoint, Option<crate::ValueKey>), usize>,
    used: rustc_hash::FxHashSet<(abi::WireEndpoint, usize)>,
}
struct PendingWatch {
    reader: usize,
    slot: usize,
    name: SmolStr,
}
impl PendingWatch {
    fn resolve(
        &self,
        sites: &mut Mounted,
        cursor: &Cursor,
        target: usize,
    ) -> Result<(), BundleError> {
        if cursor.portals.get(&self.reader) != cursor.portals.get(&target) {
            return Err(LoadError::ModPolicyOrBoundsViolation.into());
        }
        sites
            .sites
            .get_mut(&self.reader)
            .and_then(|s| s.consumers.get_mut(self.slot))
            .ok_or(INVALID)?
            .anchor = target;
        Ok(())
    }
}
impl Cursor {
    pub(super) fn new(bundle: &FretBundle) -> Self {
        Self {
            siblings: bundle.header().abi_contract.required_features & abi::ABI_FEAT_SIBLING_WATCH
                != 0,
            ..Self::default()
        }
    }
    pub(super) fn publish_handle(&mut self, node: NodeId, index: usize) {
        if self.siblings {
            self.handles.insert(node, index);
        }
    }
}
impl Mounted {
    pub(super) fn watches(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        self.sites
            .get(&index)
            .into_iter()
            .flat_map(|s| s.consumers.iter().map(|w| w.anchor))
    }
    pub(super) fn patches(&self, index: usize) -> &[abi::ThemeContextId] {
        self.sites.get(&index).map_or(&[], |site| &site.patches)
    }
}

impl MountedBundle {
    pub(super) fn link_pairing_inputs(&self, reads: &mut Vec<super::build::LoopRead>) {
        let paired = &self.bundle.rom.attachments.paired_roles;
        if paired.is_empty() {
            return;
        }
        for (&index, site) in &self.bundle.lifecycle.attachments.sites {
            let Some(endpoint) = site
                .custom
                .and_then(|id| self.bundle.program.wire_index(id))
            else {
                continue;
            };
            if !paired.contains(&endpoint)
                && !site.routes.iter().any(|(kind, _)| {
                    matches!(
                        kind,
                        abi::WireEdgeKind::PairedRole | abi::WireEdgeKind::DelegatedTrigger
                    )
                })
            {
                continue;
            }
            let node = &self.bundle.nodes[index];
            let read = |instance, dag| super::build::LoopRead {
                instance,
                dag,
                theme_parent: Some(index),
                scope: None,
            };
            for prop in node
                .props()
                .iter()
                .filter(|prop| self.bundle.program.string(prop.binding.name) == Some("item_key"))
            {
                reads.push(read(node.prop_instance(prop), prop.binding.dag));
                reads.extend(
                    prop.guards
                        .iter()
                        .map(|guard| read(guard.instance, guard.dag)),
                );
            }
        }
    }

    /// Verifies the active role hosts, routes, owners and cardinalities at host attachment.
    pub fn validate_protocols(
        &self,
        protocols: &[abi::ControllerProtocol],
    ) -> Result<(), BundleError> {
        if !self.bundle.program.has_protocols() {
            return Ok(());
        }
        if !self.bundle.program.accepts_protocols(protocols) {
            return Err(INVALID.into());
        }
        let attached = &self.bundle.lifecycle.attachments;
        for (&i, site) in &self.bundle.lifecycle.attachments.sites {
            if site.custom.is_none() {
                continue;
            }
            let node = self.bundle.nodes.get(i).ok_or(INVALID)?.node;
            let Some(ep) = self.custom_wire_endpoint(node) else {
                continue;
            };
            let owner = self.wire_owner(node).ok_or(INVALID)?;
            let p = protocols
                .iter()
                .find(|p| p.namespace() == ep.namespace() && p.controller() == ep.controller())
                .ok_or(INVALID)?;
            let role = p.role_index(ep.role()).ok_or(INVALID)?;
            let spec = p.roles().get(role).ok_or(INVALID)?;
            let routes = self.wire_routes(node);
            let host = self.live_tag(node).ok_or(INVALID)?;
            if !spec.accepts(host)
                || routes.len() != spec.edges().count()
                || !spec.edges().all(|(kind, target)| {
                    if kind == abi::WireEdgeKind::KitMultiRole
                        && !p
                            .role_index(target)
                            .is_some_and(|i| p.roles()[i].accepts(host))
                    {
                        return false;
                    }
                    routes.iter().any(|&(k, e)| {
                        k == kind
                            && self.resolve_wire(e).is_some_and(|dest| {
                                dest.protocol_hash() == ep.protocol_hash() && dest.role() == target
                            })
                    })
                })
            {
                return Err(INVALID.into());
            }
            if !attached
                .controllers
                .contains_key(&self.live_node_index(owner).ok_or(INVALID)?)
            {
                return Err(INVALID.into());
            }
        }
        for (&index, counts) in &attached.controllers {
            let node = self.bundle.nodes.get(index).ok_or(INVALID)?;
            let name = self
                .bundle
                .program
                .string(node.wrapped_symbol.ok_or(INVALID)?)
                .ok_or(INVALID)?;
            let p = protocols
                .iter()
                .find(|p| name.rsplit_once("::") == Some((p.namespace(), p.controller())))
                .ok_or(INVALID)?;
            if !self.controller_wraps().iter().any(|wrap| {
                wrap.controller_tag_hash() == p.tag_hash()
                    && wrap.protocol_hash() == p.protocol_hash()
            }) {
                return Err(INVALID.into());
            }
            for (ordinal, role) in p.roles().iter().enumerate() {
                let count = counts.get(&(ordinal as u16)).copied().unwrap_or_default();
                if !role.accepts_range(count, count) {
                    return Err(INVALID.into());
                }
            }
            if !self.is_live_node(node.node) {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }
    /// Target of an instance-scoped route resolved during topology validation.
    pub fn paired_wire_target(&self, source: NodeId, target: abi::WireEndpoint) -> Option<NodeId> {
        let index = self.live_node_index(source)?;
        let dest = *self
            .bundle
            .lifecycle
            .attachments
            .pairs
            .resolved
            .get(&(index, target))?;
        let node = self.bundle.nodes.get(dest)?.node;
        self.is_live_node(node).then_some(node)
    }
    pub(super) fn pair_routes(
        &self,
        tree: &mut super::UiTree,
        store: &super::DataStore,
        pairs: &mut PairIndex,
    ) -> Result<(), BundleError> {
        let attached = &self.bundle.lifecycle.attachments;
        let PairIndex {
            resolved,
            targets: keyed,
            used,
        } = pairs;
        resolved.clear();
        keyed.clear();
        used.clear();
        let mut instance = |index: usize| -> Result<Option<crate::ValueKey>, BundleError> {
            let node = self.bundle.nodes.get(index).ok_or(INVALID)?;
            if let Some(prop) = node.props().iter().rev().find(|prop| {
                self.bundle.program.string(prop.binding.name) == Some("item_key")
                    && super::style::gates_pass(self, &prop.guards, store, tree, index)
            }) {
                let input = super::style::Inputs::app(
                    self,
                    store,
                    Some(node.prop_instance(prop)),
                    Some(index),
                    Some(tree),
                );
                let value = super::vm::evaluate_with(
                    &self.bundle.program,
                    prop.binding.dag,
                    &input,
                    tree,
                    |result, scratch| result.value().to_owned_value(scratch),
                )
                .map_err(|_| INVALID)?
                .map_err(|_| INVALID)?;
                if value != crate::UiValue::Null {
                    return Ok(Some(
                        crate::ValueKey::try_from(&value).map_err(|_| INVALID)?,
                    ));
                }
            }
            let mut frame = node.instance;
            loop {
                let current = self.bundle.instances.get(frame).ok_or(INVALID)?;
                if let Some(inputs) = &current.loop_inputs
                    && let Some((_, key)) = &inputs.row_key
                {
                    return Ok(Some(key.clone()));
                }
                let Some((parent, _)) = current.caller else {
                    break;
                };
                frame = parent;
            }
            Ok(tree
                .key(node.node)
                .filter(|key| !key.is_empty())
                .map(|s| crate::ValueKey::Str(s.into())))
        };
        for (&(owner, role), targets) in &attached.targets {
            if !matches!(role, abi::WireEndpoint::Custom { .. })
                || !self.bundle.rom.attachments.paired_roles.contains(&role)
            {
                continue;
            }
            for &i in targets {
                let id = instance(i)?;
                if (id.is_none() && targets.len() != 1)
                    || keyed.insert((owner, role, id), i).is_some()
                {
                    return Err(INVALID.into());
                }
            }
        }
        for (&source, site) in &attached.sites {
            if site.custom.is_none() {
                continue;
            }
            for &(kind, target) in &site.routes {
                if !matches!(
                    kind,
                    abi::WireEdgeKind::PairedRole | abi::WireEdgeKind::DelegatedTrigger
                ) {
                    continue;
                }
                let owner = *attached.owners.get(&source).ok_or(INVALID)?;
                let targets = attached.targets.get(&(owner, target)).ok_or(INVALID)?;
                let dest = if let [only] = targets.as_slice()
                    && kind == abi::WireEdgeKind::DelegatedTrigger
                {
                    *only
                } else {
                    *keyed
                        .get(&(owner, target, instance(source)?))
                        .ok_or(INVALID)?
                };
                if kind == abi::WireEdgeKind::PairedRole
                    && !used.insert((
                        site.custom
                            .and_then(|idx| self.bundle.program.wire_index(idx))
                            .ok_or(INVALID)?,
                        dest,
                    ))
                {
                    return Err(INVALID.into());
                }
                resolved.insert((source, target), dest);
            }
        }
        Ok(())
    }
    /// Returns the active built-in or nominal endpoint of a retained node.
    pub fn wire_endpoint(&self, node: NodeId) -> Option<abi::WireEndpoint> {
        let wire = self.wire_attachment(node)?;
        if wire.is_custom() {
            let site = self
                .bundle
                .lifecycle
                .attachments
                .sites
                .get(&self.live_node_index(node)?)?;
            self.bundle.program.wire_index(site.custom?)
        } else {
            Some(abi::WireEndpoint::BuiltIn(wire))
        }
    }
    /// Iterates active targets in this controller instance in retained order.
    pub fn wire_targets(
        &self,
        owner: NodeId,
        endpoint: abi::WireEndpoint,
    ) -> impl Iterator<Item = NodeId> + '_ {
        self.live_node_index(owner)
            .and_then(|index| {
                self.bundle
                    .lifecycle
                    .attachments
                    .targets
                    .get(&(index, endpoint))
            })
            .into_iter()
            .flatten()
            .filter_map(|&index| {
                let node = self.bundle.nodes.get(index)?.node;
                self.is_live_node(node).then_some(node)
            })
    }
    /// Relationships originating at this node, resolved in the active bundle.
    pub fn wire_routes(&self, node: NodeId) -> &[(abi::WireEdgeKind, abi::WireEndpoint)] {
        self.live_node_index(node)
            .and_then(|i| self.bundle.lifecycle.attachments.sites.get(&i))
            .map_or(&[], |s| s.routes.as_slice())
    }
    /// Returns the nominal role identified by a route destination.
    pub fn resolve_wire(
        &self,
        endpoint: abi::WireEndpoint,
    ) -> Option<crate::runtime::CustomWireEndpoint<'_>> {
        self.bundle.program.resolve_custom_wire(endpoint)
    }
    /// Resolves a live custom attachment. Built-in and unwired nodes return None.
    pub fn custom_wire_endpoint(
        &self,
        node: NodeId,
    ) -> Option<crate::runtime::CustomWireEndpoint<'_>> {
        let index = self.live_node_index(node)?;
        let site = self.bundle.lifecycle.attachments.sites.get(&index)?;
        self.bundle.program.custom_endpoint(site.custom?)
    }
    /// Returns the compact wire pair or custom sentinel independently of the visual part.
    pub fn wire_attachment(&self, node: NodeId) -> Option<WireAttachment> {
        let wire = self.bundle.nodes[self.live_node_index(node)?].wire;
        wire.is_present().then_some(wire)
    }
    /// Nearest structural controller for a nominal endpoint, including a self role.
    pub fn wire_owner(&self, node: NodeId) -> Option<NodeId> {
        let index = self.live_node_index(node)?;
        let owner = self.bundle.nodes[*self.bundle.lifecycle.attachments.owners.get(&index)?].node;
        self.is_live_node(owner).then_some(owner)
    }
    /// Behavioral role from a nominal wire or a custom tag part.
    pub fn controller_part(&self, node: NodeId) -> Option<&str> {
        self.live_part(node)
    }
    /// Static patch installed at this lexical boundary.
    pub fn theme_patch_id(&self, node: NodeId) -> Option<abi::ThemeContextId> {
        self.bundle
            .lifecycle
            .attachments
            .patches(self.node_index(node)?)
            .first()
            .copied()
    }
    /// Returns the retained anchor of a same-tree subscription.
    pub fn state_scope_anchor(&self, node: NodeId, scope: u16) -> Option<NodeId> {
        let watch = self
            .bundle
            .lifecycle
            .attachments
            .sites
            .get(&self.node_index(node)?)?
            .consumers
            .iter()
            .find(|w| w.scope == scope)?;
        Some(self.bundle.nodes.get(watch.anchor)?.node)
    }
    /// Close direct references as soon as a row or component has published
    /// its endpoints. Only reads from an enclosing lexical frame need deferral.
    pub(super) fn finish_state_handles(
        &mut self,
        cursor: &mut Cursor,
        instance: usize,
    ) -> Result<(), BundleError> {
        let Some(pending) = cursor.pending.remove(&instance) else {
            return Ok(());
        };
        let frame = &self.bundle.instances[instance];
        let mut unresolved = Vec::new();
        for watch in pending {
            if let Some(&target) = frame
                .named_handle(&watch.name)
                .and_then(|id| cursor.handles.get(&id))
            {
                watch.resolve(&mut self.bundle.lifecycle.attachments, cursor, target)?;
            } else {
                unresolved.push(watch);
            }
        }
        if !unresolved.is_empty() {
            cursor.pending.insert(instance, unresolved);
        }
        Ok(())
    }
    /// Only forward references survive until all projections have published their handles.
    pub(super) fn link_state_handles(&mut self, cursor: &mut Cursor) -> Result<(), BundleError> {
        if cursor.pending.is_empty() {
            return Ok(());
        }
        // Visit only the lexical frames needed by unresolved reads. Shared
        // prefixes are indexed once, including nested loops and caller fills.
        let mut children = FxHashMap::<usize, Vec<usize>>::default();
        let mut work = Vec::new();
        for &instance in cursor.pending.keys() {
            let mut current = instance;
            while let std::collections::hash_map::Entry::Vacant(entry) = children.entry(current) {
                entry.insert(Vec::new());
                let Some(parent) = self.bundle.instances[current].lexical_parent else {
                    work.push((current, None));
                    break;
                };
                current = parent;
            }
        }
        let frames = children.keys().copied().collect::<Vec<_>>();
        for instance in frames {
            if let Some(parent) = self.bundle.instances[instance].lexical_parent {
                children.get_mut(&parent).ok_or(INVALID)?.push(instance);
            }
        }
        let mut active = FxHashMap::default();
        let mut undo = Vec::new();
        while let Some((instance, mark)) = work.pop() {
            if let Some(mark) = mark {
                while undo.len() > mark {
                    let (name, previous) = undo.pop().ok_or(INVALID)?;
                    if let Some(node) = previous {
                        active.insert(name, node);
                    } else {
                        active.remove(name);
                    }
                }
                continue;
            }
            work.push((instance, Some(undo.len())));
            for (name, id) in self.bundle.instances[instance].handles.values() {
                undo.push((name.as_str(), active.insert(name.as_str(), *id)));
            }
            for watch in cursor.pending.remove(&instance).into_iter().flatten() {
                let target = active
                    .get(watch.name.as_str())
                    .and_then(|id| self.node_index(*id))
                    .ok_or(INVALID)?;
                watch.resolve(&mut self.bundle.lifecycle.attachments, cursor, target)?;
            }
            work.extend(
                children
                    .remove(&instance)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|child| (child, None)),
            );
        }
        Ok(())
    }
    /// Link a newly appended node while all its lexical ancestors are on the stack.
    pub(super) fn bind_attachment(
        &mut self,
        index: usize,
        cursor: &mut Cursor,
    ) -> Result<(), BundleError> {
        let node = &self.bundle.nodes[index];
        let Cursor {
            stack,
            active,
            undo,
            portals,
            handles,
            pending,
            siblings,
            portal,
        } = cursor;
        while stack.last().map(|frame| frame.index) != node.parent {
            let frame = stack.pop().ok_or(INVALID)?;
            *portal = frame.portal;
            while undo.len() > frame.mark {
                let (scope, old) = undo.pop().ok_or(INVALID)?;
                if let Some(old) = old {
                    active.insert(scope, old);
                } else {
                    active.remove(&scope);
                }
            }
        }
        let boundary = crate::schema::registered_tag(&self.bundle.tags, &node.tag)
            .filter(|spec| spec.is_part_boundary())
            .map(|spec| spec.wire_id());
        stack.push(Frame {
            index,
            boundary,
            mark: undo.len(),
            portal: *portal,
        });
        let key = |id: u16| -> Result<_, LoadError> {
            let desc = self
                .bundle
                .program
                .state_scopes()
                .get(usize::from(id))
                .ok_or(INVALID)?;
            Ok(
                if desc.flags & abi::STATE_SCOPE_FLAG_EXPORTED_WITHIN_TREE != 0 {
                    (
                        true,
                        abi::blake3_64(
                            self.bundle
                                .program
                                .string(desc.name_sym_id)
                                .ok_or(INVALID)?
                                .as_bytes(),
                        ),
                    )
                } else {
                    (false, u64::from(id))
                },
            )
        };
        let mut site = self.bundle.lifecycle.attachments.sites.get_mut(&index);
        if site.as_ref().is_some_and(|site| site.portal)
            || self.bundle.lifecycle.structure.portal_sites.last() == Some(&index)
        {
            *portal = Some(index);
        }
        if *siblings && let Some(boundary) = *portal {
            portals.insert(index, boundary);
        }
        if let Some(site) = site.as_deref_mut() {
            for &scope in &site.providers {
                let scope = key(scope)?;
                undo.push((scope, active.insert(scope, (index, *portal))));
            }
            for (slot, watch) in site.consumers.iter_mut().enumerate() {
                if watch.sibling {
                    let declaring = watch.caller.unwrap_or(node.instance);
                    let frame = &self.bundle.instances[declaring];
                    let desc = self
                        .bundle
                        .program
                        .state_scopes()
                        .get(usize::from(watch.scope))
                        .ok_or(INVALID)?;
                    let name = self
                        .bundle
                        .program
                        .string(desc.name_sym_id)
                        .and_then(|s| s.strip_prefix('&'))
                        .ok_or(INVALID)?;
                    if let Some(target) = frame
                        .named_handle(name)
                        .and_then(|id| handles.get(&id))
                        .copied()
                    {
                        if portals.get(&target).copied() != *portal {
                            return Err(LoadError::ModPolicyOrBoundsViolation.into());
                        }
                        watch.anchor = target;
                    } else {
                        pending.entry(declaring).or_default().push(PendingWatch {
                            reader: index,
                            slot,
                            name: SmolStr::new(name),
                        });
                    }
                    continue;
                }
                let &(anchor, boundary) = active.get(&key(watch.scope)?).ok_or(INVALID)?;
                if boundary != *portal {
                    return Err(LoadError::ModPolicyOrBoundsViolation.into());
                }
                watch.anchor = anchor;
            }
        }
        if let Some(name) = node
            .wrapped_symbol
            .and_then(|sym| self.bundle.program.string(sym))
            && self.bundle.program.has_protocols()
            && self.bundle.program.is_custom_controller(name)
        {
            self.bundle
                .lifecycle
                .attachments
                .controllers
                .entry(index)
                .or_default();
        }
        if node.wire.is_custom() {
            let endpoint = site
                .as_ref()
                .and_then(|s| self.bundle.program.custom_endpoint(s.custom?))
                .ok_or(INVALID)?;
            if let Some((frame, wrapper)) = stack.iter().rev().find_map(|frame| {
                Some((
                    frame,
                    self.bundle
                        .program
                        .string(self.bundle.nodes[frame.index].wrapped_symbol?)?,
                ))
            }) {
                if wrapper.rsplit_once("::") != Some((endpoint.namespace(), endpoint.controller()))
                {
                    return Err(INVALID.into());
                }
                self.bundle
                    .lifecycle
                    .attachments
                    .owners
                    .insert(index, frame.index);
                let role = site
                    .as_ref()
                    .and_then(|s| self.bundle.program.wire_index(s.custom?))
                    .ok_or(INVALID)?;
                let abi::WireEndpoint::Custom { role_idx, .. } = role else {
                    return Err(INVALID.into());
                };
                let secondary = site.as_ref().ok_or(INVALID)?.multi_role;
                let attached = &mut self.bundle.lifecycle.attachments;
                let counts = attached.controllers.get_mut(&frame.index).ok_or(INVALID)?;
                *counts.entry(role_idx).or_default() += 1;
                if let Some(abi::WireEndpoint::Custom { role_idx, .. }) = secondary {
                    *counts.entry(role_idx).or_default() += 1;
                }
                if self.bundle.rom.attachments.routed.contains(&role) {
                    attached
                        .targets
                        .entry((frame.index, role))
                        .or_default()
                        .push(index);
                }
            }
            // Unowned leaves are inspectable in a raw bundle. Host admission
            // requires a live owner before any endpoint can receive input.
        }
        if node.wire.is_builtin_present() {
            let controller = node.wire.controller_id();
            // A native tag may carry a role of an enclosing instance of the
            // same kind. Only a wrapper root can wire itself.
            let owner = stack.iter().rev().find(|frame| {
                frame.boundary == Some(controller)
                    && (frame.index != index
                        || node.wrapped_symbol.is_some()
                        || node.parent.is_none())
            });
            let spec = if let Some(frame) = owner {
                crate::schema::registered_tag(
                    &self.bundle.tags,
                    &self.bundle.nodes[frame.index].tag,
                )
            } else {
                self.bundle
                    .tags
                    .iter()
                    .find(|spec| spec.wire_id() == controller)
            };
            if let Some(spec) = spec {
                spec.wire_role(node.wire).ok_or(INVALID)?;
                self.bundle
                    .lifecycle
                    .attachments
                    .owners
                    .insert(index, owner.map_or(index, |frame| frame.index));
                let role = abi::WireEndpoint::BuiltIn(node.wire);
                if self.bundle.rom.attachments.routed.contains(&role) {
                    self.bundle
                        .lifecycle
                        .attachments
                        .targets
                        .entry((owner.map_or(index, |frame| frame.index), role))
                        .or_default()
                        .push(index);
                }
            }
        }
        self.bind_part_name(index)
    }

    // Slots and exports can supply a visual name after the node was linked.
    // Clear any prior visual override before re-evaluating wire vs visual ownership.
    pub(super) fn set_visual_part_name(
        &mut self,
        i: usize,
        name: SmolStr,
    ) -> Result<(), BundleError> {
        self.bundle.lifecycle.attachments.visual.remove(&i);
        self.bundle.nodes[i].part_name = Some(name);
        self.bind_part_name(i)
    }

    pub(super) fn bind_part_name(&mut self, i: usize) -> Result<(), BundleError> {
        let node = &self.bundle.nodes[i];
        let owner = self.bundle.lifecycle.attachments.owners.get(&i).copied();
        let boundary = |index: usize| {
            crate::schema::registered_tag(&self.bundle.tags, &self.bundle.nodes[index].tag)
                .filter(|spec| spec.is_part_boundary())
        };
        let role = if node.wire.is_custom() {
            self.custom_wire_endpoint(node.node).map(|p| p.role())
        } else {
            owner.and_then(|root| boundary(root)?.wire_role(node.wire))
        };
        let role = role.map(SmolStr::new);
        let builtin_parent = node.part_name.is_some()
            && std::iter::successors(node.parent, |&index| self.bundle.nodes[index].parent)
                .find_map(boundary)
                .is_some_and(|spec| spec.wire_id() != 0);
        let node = &mut self.bundle.nodes[i];
        if builtin_parent || owner.is_some() {
            let next = role.clone().filter(|_| owner != Some(i));
            if node.part_name != next {
                self.bundle
                    .lifecycle
                    .attachments
                    .visual
                    .insert(i, std::mem::replace(&mut node.part_name, next));
            }
        }
        if owner == Some(i) {
            node.self_part = role;
        }
        if let Some(abi::WireEndpoint::BuiltIn(wire)) = self
            .bundle
            .lifecycle
            .attachments
            .sites
            .get(&i)
            .and_then(|site| site.multi_role)
        {
            let spec = crate::schema::registered_tag(&self.bundle.tags, &node.tag)
                .filter(|spec| spec.wire_id() == wire.controller_id())
                .ok_or(INVALID)?;
            node.self_part = Some(SmolStr::new(spec.wire_role(wire).ok_or(INVALID)?));
        }
        Ok(())
    }
}

impl MountedBundle {
    pub(super) fn validate_survivors(&self, next: &Self, previous: &mut [Option<usize>]) {
        let edges = &next.bundle.lifecycle.attachments;
        let mut dependents = FxHashMap::<usize, Vec<usize>>::default();
        let mut invalid = Vec::new();
        for (index, &old) in previous.iter().enumerate() {
            let Some(old) = old else { continue };
            if !self.compatible_attachments(old, next, index, previous) {
                invalid.push(index);
                continue;
            }
            for anchor in edges
                .watches(index)
                .chain(edges.owners.get(&index).copied())
            {
                if anchor != index {
                    dependents.entry(anchor).or_default().push(index);
                }
            }
        }
        while let Some(index) = invalid.pop() {
            if previous[index].take().is_some()
                && let Some(readers) = dependents.remove(&index)
            {
                invalid.extend(readers);
            }
        }
    }
    pub(super) fn compatible_attachments(
        &self,
        old: usize,
        next: &Self,
        new: usize,
        previous: &[Option<usize>],
    ) -> bool {
        let left = self.bundle.lifecycle.attachments.sites.get(&old);
        let right = next.bundle.lifecycle.attachments.sites.get(&new);
        // A role added or removed can reuse the visual node. The reload plan
        // retires its session before rebinding. Distinct endpoints cannot share a node.
        if self.bundle.nodes[old].wire.is_present()
            && next.bundle.nodes[new].wire.is_present()
            && self.bundle.nodes[old].wire != next.bundle.nodes[new].wire
        {
            return false;
        }
        let left_role = left.and_then(|s| s.multi_role);
        let right_role = right.and_then(|s| s.multi_role);
        let same_role = match (left_role, right_role) {
            (
                Some(a @ abi::WireEndpoint::Custom { .. }),
                Some(b @ abi::WireEndpoint::Custom { .. }),
            ) => self.resolve_wire(a) == next.resolve_wire(b),
            _ => left_role == right_role,
        };
        if !same_role {
            return false;
        }
        if self.bundle.nodes[old].wire.is_custom()
            && next.bundle.nodes[new].wire.is_custom()
            && left.and_then(|s| self.bundle.program.custom_endpoint(s.custom?))
                != right.and_then(|s| next.bundle.program.custom_endpoint(s.custom?))
        {
            return false;
        }
        if left.is_none() && right.is_none() && self.bundle.nodes[old].wire.is_absent() {
            return true;
        }
        if self.bundle.nodes[old].wire.is_present()
            && let Some(&owner) = next.bundle.lifecycle.attachments.owners.get(&new)
        {
            let prior = if owner == new {
                Some(old)
            } else {
                previous[owner]
            };
            if self.bundle.lifecycle.attachments.owners.get(&old).copied() != prior {
                return false;
            }
        }
        let a = left.map_or(&[][..], |s| s.consumers.as_slice());
        let b = right.map_or(&[][..], |s| s.consumers.as_slice());
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                let name = |m: &Self, id: u16| {
                    m.bundle
                        .program
                        .state_scopes()
                        .get(usize::from(id))
                        .and_then(|scope| m.bundle.program.string(scope.name_sym_id))
                        .map(|s| abi::blake3_64(s.as_bytes()))
                };
                (match (name(self, a.scope), name(next, b.scope)) {
                    (Some(left), Some(right)) => left == right,
                    (None, None) => a.scope == b.scope,
                    _ => false,
                }) && a.mask == b.mask
                    && a.sibling == b.sibling
                    && a.negated == b.negated
                    && previous.get(b.anchor) == Some(&Some(a.anchor))
            })
    }
    pub(super) fn watched_pseudo(
        &self,
        WatchOwner { node: index, base }: WatchOwner,
        slot: u16,
        mask: u32,
        tree: &super::UiTree,
    ) -> Option<bool> {
        let watch = self
            .bundle
            .lifecycle
            .attachments
            .sites
            .get(&index)?
            .consumers
            .get(base.checked_add(usize::from(slot.checked_sub(1)?))?)?;
        if mask == 0 || mask & !watch.mask != 0 {
            return None;
        }
        let anchor = self.bundle.nodes.get(watch.anchor)?.node;
        let observed = super::style::canonical_pseudo_for_node(
            tree,
            anchor,
            self.preview_pseudo(tree, anchor),
        );
        Some((observed.bits() & mask == mask) != watch.negated)
    }
}
