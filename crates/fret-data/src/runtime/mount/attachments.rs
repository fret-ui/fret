//! Link verified nominal roles and same-tree state readers in retained preorder.
use super::{
    BundleError, FretBundle, MountedBundle, NodeId,
    rom::{self, INVALID},
};
use fret_loader::{self as abi, LoadError, RomRecordTag as Tag, WireAttachment};
use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Site {
    pub(super) group: bool,
    pub(super) patch: Option<abi::ThemeContextId>,
    portal: bool,
    pub(super) wire: WireAttachment,
    providers: Vec<u16>,
    consumers: Vec<Watch>,
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct Watch {
    scope: u16,
    mask: u32,
    negated: bool,
    dag: Option<u32>,
    anchor: usize,
}

impl Site {
    pub(super) fn has_bindings(&self) -> bool {
        self.portal
            || self.patch.is_some()
            || !self.providers.is_empty()
            || !self.consumers.is_empty()
    }
    pub(super) fn merge(&mut self, other: &Self) -> Result<(), LoadError> {
        self.group |= other.group;
        self.portal |= other.portal;
        if let Some(id) = other.patch
            && self.patch.replace(id).is_some()
        {
            return Err(INVALID);
        }
        self.attach(other.wire)?;
        self.providers.extend_from_slice(&other.providers);
        self.consumers.extend_from_slice(&other.consumers);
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
    radii: FxHashMap<u32, abi::RomCornerRadiusSpec>,
    wires: bool,
}
impl Index {
    pub(super) fn radius(&self, dag: u32) -> Option<abi::RomCornerRadiusSpec> {
        self.radii.get(&dag).copied()
    }
    pub(super) fn has_controller(&self, id: u8) -> bool {
        id != 0 && self.sites.values().any(|s| s.wire.controller_id() == id)
    }
    pub(super) fn has_wires(&self) -> bool {
        self.wires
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
                            .insert(binding.dag, spec)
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
                        if let Some(&edge) = owner.payload(r).first() {
                            let edge = bundle.wire_edges().get(edge as usize).ok_or(INVALID)?;
                            if edge.owner_id != owner.id
                                || edge.source_wire != wire
                                || edge.node_record_index as usize != node
                            {
                                return Err(INVALID);
                            }
                        }
                        result.sites.entry(key).or_default().attach(wire)?;
                        aliases.insert((owner.id, i), key);
                        result.wires = true;
                    }
                    Tag::ThemePatch => {
                        let patch =
                            abi::ThemeContextId::new(u16::try_from(r.handle).map_err(|_| INVALID)?);
                        if bundle.theme_patch(patch).is_none()
                            || result
                                .sites
                                .entry(key)
                                .or_default()
                                .patch
                                .replace(patch)
                                .is_some()
                        {
                            return Err(INVALID);
                        }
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
            let owner = &rom.owners[&key.0];
            let record = &owner.records[binding.consumer_record_index as usize];
            let dag = if record.tag == rom::WHEN {
                Some(*owner.payload(record).first().ok_or(INVALID)?)
            } else {
                None
            };
            result.sites.entry(key).or_default().consumers.push(Watch {
                scope: binding.scope_id,
                mask: binding.watched_mask.bits(),
                negated: binding.flags & abi::STATE_SCOPE_BINDING_NEGATED != 0,
                dag,
                anchor: usize::MAX,
            });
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
    pub(super) fn patch(&self, index: usize) -> Option<abi::ThemeContextId> {
        self.sites.get(&index)?.patch
    }
}

impl MountedBundle {
    /// Returns the nominal endpoint on this mounted node, independently of its visual part.
    pub fn wire_attachment(&self, node: NodeId) -> Option<WireAttachment> {
        let wire = self.nodes[self.node_index(node)?].wire;
        wire.is_present().then_some(wire)
    }
    /// Nearest structural controller for a nominal endpoint, including a self role.
    pub fn wire_owner(&self, node: NodeId) -> Option<NodeId> {
        Some(self.nodes[*self.attachments.owners.get(&self.node_index(node)?)?].node)
    }
    /// Behavioral role after controller-local Freeze A fallback.
    pub fn controller_part(&self, node: NodeId) -> Option<&str> {
        self.nodes[self.node_index(node)?].part_name.as_deref()
    }
    /// Static patch installed at this lexical boundary.
    pub fn theme_patch_id(&self, node: NodeId) -> Option<abi::ThemeContextId> {
        self.attachments.patch(self.node_index(node)?)
    }
    /// Returns the retained anchor of a same-tree subscription.
    pub fn state_scope_anchor(&self, node: NodeId, scope: u16) -> Option<NodeId> {
        let watch = self
            .attachments
            .sites
            .get(&self.node_index(node)?)?
            .consumers
            .iter()
            .find(|w| w.scope == scope)?;
        Some(self.nodes.get(watch.anchor)?.node)
    }
    pub(super) fn bind_attachments(&mut self) -> Result<(), BundleError> {
        if self.attachments.sites.is_empty() && !self.rom.attachments.has_wires() {
            return Ok(());
        }
        let mut stack = Vec::new();
        let mut active = FxHashMap::default();
        let mut undo = Vec::new();
        let mut portal = None;
        let mut boundaries = Vec::with_capacity(self.nodes.len());
        let mut wired = FxHashSet::default();
        for (index, node) in self.nodes.iter().enumerate() {
            while stack.last().map(|&(i, _, _)| i) != node.parent {
                let (_, mark, previous) = stack.pop().ok_or(INVALID)?;
                portal = previous;
                while undo.len() > mark {
                    let (scope, old) = undo.pop().ok_or(INVALID)?;
                    if let Some(old) = old {
                        active.insert(scope, old);
                    } else {
                        active.remove(&scope);
                    }
                }
            }
            stack.push((index, undo.len(), portal));
            let parent = node.parent.and_then(|p| boundaries[p]);
            let spec = crate::schema::registered_tag(&self.tags, &node.tag)
                .filter(|s| s.is_part_boundary());
            boundaries.push(spec.map(|s| (index, s)).or(parent));
            if let Some(site) = self.attachments.sites.get_mut(&index) {
                if site.portal || self.portal_sites.binary_search(&index).is_ok() {
                    portal = Some(index);
                }
                for watch in &mut site.consumers {
                    let &(anchor, boundary) = active.get(&watch.scope).ok_or(INVALID)?;
                    if boundary != portal {
                        return Err(LoadError::ModPolicyOrBoundsViolation.into());
                    }
                    watch.anchor = anchor;
                }
                for &scope in &site.providers {
                    undo.push((scope, active.insert(scope, (index, portal))));
                }
            } else if self.portal_sites.binary_search(&index).is_ok() {
                portal = Some(index);
            }
            if node.wire.is_present() {
                let owner = spec
                    .filter(|s| s.wire_id() == node.wire.controller_id())
                    .map(|s| (index, s))
                    .or(parent);
                if let Some((root, spec)) = owner {
                    spec.wire_role(node.wire).ok_or(INVALID)?;
                    wired.insert(root);
                    self.attachments.owners.insert(index, root);
                } else if !self.tags.is_empty() {
                    return Err(INVALID.into());
                }
            }
        }
        // Resolve after expansion so a late or optional endpoint also suppresses
        // visual names earlier in the same controller, never in a sibling instance.
        for (i, node) in self.nodes.iter_mut().enumerate() {
            let parent = node.parent.and_then(|p| boundaries[p]);
            let owner = self.attachments.owners.get(&i).copied();
            let role = owner.and_then(|root| boundaries[root]?.1.wire_role(node.wire));
            if parent.is_some_and(|(root, _)| wired.contains(&root)) || owner.is_some() {
                let next = role.filter(|_| owner != Some(i)).map(SmolStr::new);
                if node.part_name != next {
                    self.attachments
                        .visual
                        .insert(i, std::mem::replace(&mut node.part_name, next));
                }
            }
            if wired.contains(&i) {
                node.self_part = role.filter(|_| owner == Some(i)).map(SmolStr::new);
            }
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
        let left = self.attachments.sites.get(&old);
        let right = next.attachments.sites.get(&new);
        if self.nodes[old].wire != next.nodes[new].wire {
            return false;
        }
        if left.is_none() && right.is_none() && self.nodes[old].wire.is_absent() {
            return true;
        }
        if let Some(&owner) = next.attachments.owners.get(&new) {
            let prior = if owner == new {
                Some(old)
            } else {
                previous[owner]
            };
            if self.attachments.owners.get(&old).copied() != prior {
                return false;
            }
        }
        let a = left.map_or(&[][..], |s| s.consumers.as_slice());
        let b = right.map_or(&[][..], |s| s.consumers.as_slice());
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                let name = |m: &Self, id: u16| {
                    m.bundle
                        .state_scopes()
                        .get(usize::from(id))
                        .and_then(|scope| m.bundle.string(scope.name_sym_id))
                        .map(|s| abi::blake3_64(s.as_bytes()))
                };
                a.scope == b.scope
                    && name(self, a.scope) == name(next, b.scope)
                    && a.mask == b.mask
                    && a.negated == b.negated
                    && previous.get(b.anchor) == Some(&Some(a.anchor))
            })
    }
    pub(super) fn scope_bits(
        &self,
        index: usize,
        dag: u32,
        tree: &super::UiTree,
        mut state: fret_core::PseudoState,
    ) -> fret_core::PseudoState {
        let Some(site) = self.attachments.sites.get(&index) else {
            return state;
        };
        for w in &site.consumers {
            if w.dag.is_some_and(|id| id != dag) {
                continue;
            }
            let mask = fret_core::PseudoState::from_bits_retain(w.mask);
            let anchor = self.nodes[w.anchor].node;
            let observed = tree.pseudo_state(anchor) | self.preview_pseudo(tree, anchor);
            state.remove(mask);
            if w.negated {
                state.set(mask, !observed.contains(mask));
            } else {
                state |= observed & mask;
            }
        }
        state
    }
}
