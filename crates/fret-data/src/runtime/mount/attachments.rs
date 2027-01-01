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
    custom: Option<u32>,
    multi_role: Option<WireAttachment>,
    providers: Vec<u16>,
    consumers: Vec<Watch>,
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct Watch {
    scope: u16,
    mask: u32,
    negated: bool,

    anchor: usize,
}

impl Site {
    pub(super) fn has_bindings(&self) -> bool {
        self.portal
            || self.custom.is_some()
            || self.multi_role.is_some()
            || !self.patches.is_empty()
            || !self.providers.is_empty()
            || !self.consumers.is_empty()
    }
    pub(super) fn merge(
        &mut self,
        other: &Self,
        own_controller: Option<u8>,
    ) -> Result<(), LoadError> {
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
        self.consumers.extend_from_slice(&other.consumers);
        Ok(())
    }
    fn attach_multi_role(&mut self, wire: WireAttachment) -> Result<(), LoadError> {
        if wire.is_present() {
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
            return self.attach_multi_role(self_wire);
        }
        if own_controller == Some(wire.controller_id())
            && self.wire.controller_id() != wire.controller_id()
        {
            return self.attach_multi_role(wire);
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
}
impl Index {
    pub(super) fn radius(&self, owner: u16, binding: u32) -> Option<abi::RomCornerRadiusSpec> {
        self.radii.get(&(owner, binding)).copied()
    }
    pub(super) fn is_empty(&self) -> bool {
        self.sites.is_empty()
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
                                || edge.source_wire != wire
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
                negated: binding.flags & abi::STATE_SCOPE_BINDING_NEGATED != 0,
                anchor: 0,
            });
        }
        for edge in bundle.wire_edges() {
            let owner = rom.owners.get(&edge.owner_id).ok_or(INVALID)?;
            let record = owner
                .records
                .get(edge.node_record_index as usize)
                .ok_or(INVALID)?;
            if record.tag != Tag::Node {
                return Err(INVALID);
            }
            let wire = result
                .get(edge.owner_id, edge.node_record_index as usize)
                .map_or(WireAttachment::default(), |site| site.wire);
            if wire != edge.source_wire {
                return Err(INVALID);
            }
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
            for override_owner in super::rom::overrides(bundle)? {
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
    portal: Option<usize>,
}

#[derive(Default)]
pub(super) struct Mounted {
    pub(super) sites: FxHashMap<usize, Site>,
    pub(super) visual: FxHashMap<usize, Option<SmolStr>>,
    owners: FxHashMap<usize, usize>,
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
        let site = self.bundle.lifecycle.attachments.sites.get_mut(&index);
        if site.as_ref().is_some_and(|site| site.portal)
            || self.bundle.lifecycle.structure.portal_sites.last() == Some(&index)
        {
            *portal = Some(index);
        }
        if let Some(site) = site {
            for &scope in &site.providers {
                let scope = key(scope)?;
                undo.push((scope, active.insert(scope, (index, *portal))));
            }
            for watch in &mut site.consumers {
                let &(anchor, boundary) = active.get(&key(watch.scope)?).ok_or(INVALID)?;
                if boundary != *portal {
                    return Err(LoadError::ModPolicyOrBoundsViolation.into());
                }
                watch.anchor = anchor;
            }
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
        let role = owner.and_then(|root| boundary(root)?.wire_role(node.wire));
        let builtin_parent = node.part_name.is_some()
            && std::iter::successors(node.parent, |&index| self.bundle.nodes[index].parent)
                .find_map(boundary)
                .is_some_and(|spec| spec.wire_id() != 0);
        let node = &mut self.bundle.nodes[i];
        if builtin_parent || owner.is_some() {
            let next = role.filter(|_| owner != Some(i)).map(SmolStr::new);
            if node.part_name != next {
                self.bundle
                    .lifecycle
                    .attachments
                    .visual
                    .insert(i, std::mem::replace(&mut node.part_name, next));
            }
        }
        if owner == Some(i) {
            node.self_part = role.map(SmolStr::new);
        }
        if let Some(wire) = self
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
        if left.and_then(|s| s.multi_role) != right.and_then(|s| s.multi_role) {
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
                    && a.negated == b.negated
                    && previous.get(b.anchor) == Some(&Some(a.anchor))
            })
    }
    pub(super) fn watched_pseudo(
        &self,
        index: usize,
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
            .get(usize::from(slot.checked_sub(1)?))?;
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
