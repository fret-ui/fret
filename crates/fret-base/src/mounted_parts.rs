use std::sync::{Arc, Weak};

use fret_core::{NodeId, OccupantEpoch, OccupantId, TreeId, UiTree};
use fret_data::{
    patch::{CompiledModule, CustomTagSpec, MountDelta},
    runtime::MountedBundle,
    schema::PartSpec,
};
use smallvec::SmallVec;

use crate::{CONTROL_SPECS, ControlProjector, ControlSpec, PartId};

/// The authored parts belonging to one custom tag instance.
#[derive(Debug)]
pub struct MountedParts {
    tree: TreeId,
    root: NodeId,
    tag: &'static str,
    spec: &'static [PartSpec],
    bindings: SmallVec<[(PartId, OccupantId); 6]>,
    generation: u32,
    source: Option<OccupantId>,
    module: Option<Weak<CompiledModule>>,
}

impl MountedParts {
    /// Resolve parts once for a new instance, including a consumer attached after the first delta.
    pub fn new(tree: &UiTree, mount: &MountedBundle, root: NodeId, spec: &CustomTagSpec) -> Self {
        let source = (mount.tree_id() == tree.id()
            && mount.is_live_node(root)
            && mount.live_tag(root) == Some(spec.tag))
        .then(|| tree.occupant_id(root))
        .flatten();
        let mut parts = Self {
            tree: tree.id(),
            root,
            tag: spec.tag,
            spec: spec.parts(),
            bindings: SmallVec::new(),
            generation: 0,
            source,
            module: mount.module().map(Arc::downgrade),
        };
        if source.is_some() {
            for node in owned_descendants(tree, mount, root, root) {
                parts.update(tree, mount, node, |_| {});
            }
            parts
                .bindings
                .sort_unstable_by_key(|&(_, occupant)| occupant.node());
        }
        parts
    }

    /// Returns the node originally attached as the custom control root.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// Returns the generation used to invalidate work after a binding or session reset.
    pub fn binding_generation(&self) -> u32 {
        self.generation
    }

    pub(crate) fn source(&self) -> Option<OccupantId> {
        self.source
    }

    /// Checks whether the node is the live root or a currently bound part occupant.
    pub fn owns(&self, tree: &UiTree, node: NodeId) -> bool {
        self.projection_occupants(tree, node).is_some()
    }

    pub(crate) fn projection_occupants(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<(OccupantId, OccupantEpoch)> {
        let source = self.source.filter(|source| source.is_live_in(tree))?;
        let target = if node == self.root {
            source
        } else {
            let target = tree.occupant_id(node)?;
            self.bindings
                .iter()
                .any(|&(_, bound)| bound == target)
                .then_some(target)?
        };
        Some((source, target.epoch()))
    }

    pub(crate) fn owns_part(&self, tree: &UiTree, node: NodeId, part: Option<PartId>) -> bool {
        self.owns(tree, node)
            && part.map_or(node == self.root, |part| {
                self.nodes(part).any(|bound| bound == node)
            })
    }

    /// Return the nominal role only if this instance owns the endpoint.
    pub fn wire_attachment(
        &self,
        mount: &MountedBundle,
        node: NodeId,
    ) -> Option<fret_data::WireAttachment> {
        self.source.as_ref()?;
        if mount.tree_id() != self.tree || mount.wire_owner(node) != Some(self.root) {
            return None;
        }
        mount.wire_attachment(node)
    }

    /// Enumerate nominal endpoints for this controller instance.
    pub fn wire_nodes<'a>(
        &'a self,
        mount: &'a MountedBundle,
        wire: fret_data::WireAttachment,
    ) -> impl Iterator<Item = NodeId> + 'a {
        let live = self.source.is_some();
        std::iter::once(self.root)
            .chain(self.bindings.iter().map(|(_, o)| o.node()))
            .filter(move |&n| live && self.wire_attachment(mount, n) == Some(wire))
    }

    /// Returns the first node bound to a role. Use [`Self::nodes`] for repeating parts.
    pub fn part(&self, part: PartId) -> Option<NodeId> {
        self.nodes(part).next()
    }

    /// Iterates the cached bindings for a role. Call [`Self::sync`] after mount changes.
    pub fn nodes(&self, part: PartId) -> impl Iterator<Item = NodeId> + '_ {
        self.bindings
            .iter()
            .filter(move |(name, _)| *name == part)
            .map(|&(_, occupant)| occupant.node())
    }

    /// Refresh only changed bindings. Returns whether the instance or its part bindings changed.
    pub fn sync(
        &mut self,
        tree: &mut UiTree,
        mount: &MountedBundle,
        delta: &MountDelta,
        projector: &ControlProjector,
    ) -> bool {
        if mount.tree_id() != tree.id() || self.tree != tree.id() {
            return false;
        }
        let reloaded = self.module.as_ref().map(Weak::as_ptr) != mount.module().map(Arc::as_ptr);
        if reloaded {
            self.module = mount.module().map(Arc::downgrade);
        }
        let source = (mount.is_live_node(self.root) && mount.live_tag(self.root) == Some(self.tag))
            .then(|| tree.occupant_id(self.root))
            .flatten();
        if source != self.source {
            if let Some(previous) = std::mem::replace(&mut self.source, source) {
                self.clear_projections(tree, projector, previous);
            }
            if source.is_some() {
                for node in owned_descendants(tree, mount, self.root, self.root) {
                    self.update(tree, mount, node, |_| {});
                }
                self.bindings
                    .sort_unstable_by_key(|&(_, occupant)| occupant.node());
            }
            self.generation = self.generation.wrapping_add(1);
            return true;
        }
        let Some(source) = source else {
            return false;
        };
        let mut changed = delta.sessions_reset.contains(&self.root);
        let mut released: SmallVec<[OccupantId; 6]> = SmallVec::new();
        if reloaded || !delta.parts_changed.is_empty() || !delta.dirty_parents.is_empty() {
            self.bindings.retain(|&mut (part, occupant)| {
                let node = occupant.node();
                let keep = mount.is_live_node(node)
                    && mount.live_part(node) == Some(part.0)
                    && boundary(tree, mount, node) == Some(self.root);
                if !keep {
                    released.push(occupant);
                    changed = true;
                }
                keep
            });
        }
        if reloaded {
            for node in owned_descendants(tree, mount, self.root, self.root) {
                changed |= self.update(tree, mount, node, |occupant| released.push(occupant));
            }
        }
        for &node in delta
            .removed
            .iter()
            .chain(&delta.parts_changed)
            .chain(&delta.spawned)
            .chain(&delta.sessions_reset)
        {
            changed |= self.update(tree, mount, node, |occupant| released.push(occupant));
        }
        changed |= self
            .bindings
            .iter()
            .any(|&(_, occupant)| delta.sessions_reset.contains(&occupant.node()));
        for &wrapper in &delta.parts_changed {
            if wrapper == self.root
                || !mount.is_live_node(wrapper)
                || boundary(tree, mount, wrapper) != Some(self.root)
                || mounted_spec(mount, self.root)
                    .is_some_and(|spec| is_boundary_for(mount, wrapper, spec.wire_id()))
            {
                continue;
            }
            for node in owned_descendants(tree, mount, wrapper, self.root) {
                changed |= self.update(tree, mount, node, |occupant| released.push(occupant));
            }
        }
        for target in released {
            projector.clear_owned(tree, source, target);
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
            self.bindings
                .sort_unstable_by_key(|&(_, occupant)| occupant.node());
        }
        changed
    }

    fn update(
        &mut self,
        tree: &UiTree,
        mount: &MountedBundle,
        node: NodeId,
        release: impl FnOnce(OccupantId),
    ) -> bool {
        let previous = self
            .bindings
            .iter()
            .position(|&(_, bound)| bound.node() == node);
        let next = if mount.is_live_node(node) && boundary(tree, mount, node) == Some(self.root) {
            mount
                .live_part(node)
                .and_then(|name| self.spec.iter().find(|spec| spec.name() == name))
                .map(|spec| PartId(spec.name()))
                .zip(tree.occupant_id(node))
        } else {
            None
        };
        if previous.map(|index| self.bindings[index]) == next {
            return false;
        }
        if let Some(index) = previous {
            let (_, target) = self.bindings.swap_remove(index);
            release(target);
        }
        if let Some(binding) = next {
            self.bindings.push(binding);
        }
        true
    }

    /// Retires this attachment and clears its owned projections in the same tree.
    pub fn clear(&mut self, tree: &mut UiTree, projector: &ControlProjector) {
        if self.tree != tree.id() {
            return;
        }
        let Some(source) = self.source.take() else {
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        self.clear_projections(tree, projector, source);
    }

    fn clear_projections(
        &mut self,
        tree: &mut UiTree,
        projector: &ControlProjector,
        source: OccupantId,
    ) {
        for (_, occupant) in self.bindings.drain(..) {
            projector.clear_owned(tree, source, occupant);
        }
        projector.clear_owned(tree, source, source);
    }
}

fn owned_descendants<'a>(
    tree: &'a UiTree,
    mount: &'a MountedBundle,
    start: NodeId,
    owner: NodeId,
) -> impl Iterator<Item = NodeId> + 'a {
    let controller_id = mounted_spec(mount, owner).map(ControlSpec::wire_id);
    let mut pending: SmallVec<[(NodeId, bool); 8]> = owned_children(tree, mount, start)
        .map(|child| (child, false))
        .collect();
    std::iter::from_fn(move || {
        while let Some((node, crossed_other)) = pending.pop() {
            let is_same = controller_id.is_some_and(|id| is_boundary_for(mount, node, id));
            let is_any = is_any_boundary(mount, node);
            if !is_same {
                let next_crossed = crossed_other || is_any;
                pending
                    .extend(owned_children(tree, mount, node).map(|child| (child, next_crossed)));
            }
            if !crossed_other || mount.wire_owner(node) == Some(owner) {
                return Some(node);
            }
        }
        None
    })
}

pub(crate) fn owned_children<'a>(
    tree: &'a UiTree,
    mount: &'a MountedBundle,
    node: NodeId,
) -> impl Iterator<Item = NodeId> + 'a {
    tree.children(node)
        .iter()
        .copied()
        .filter(|&child| mount.is_live_node(child))
}

pub(crate) fn mounted_spec(
    mount: &fret_data::runtime::MountedBundle,
    node: NodeId,
) -> Option<&'static ControlSpec> {
    if !mount.is_live_node(node) {
        return None;
    }
    let tag = mount.live_tag(node)?;
    let spec = CONTROL_SPECS.iter().find(|spec| spec.tag == tag)?;
    let expected = spec.to_custom_tag_spec();
    mount
        .registered_tags()
        .iter()
        .find(|descriptor| descriptor.tag == tag)
        .is_some_and(|descriptor| descriptor.is_compatible_with(&expected))
        .then_some(spec)
}

pub(crate) fn boundary(
    tree: &UiTree,
    mount: &fret_data::runtime::MountedBundle,
    node: NodeId,
) -> Option<NodeId> {
    if !mount.is_live_node(node) || tree.kind(node).is_none() {
        return None;
    }
    if mount.wire_attachment(node).is_some() {
        return mount
            .wire_owner(node)
            .filter(|&id| id != node && mount.is_live_node(id));
    }
    std::iter::successors(tree.parent(node), |&parent| tree.parent(parent))
        .take_while(|&parent| mount.is_live_node(parent))
        .find(|&parent| is_any_boundary(mount, parent))
        .filter(|&parent| is_boundary_for(mount, parent, 0))
}

fn is_boundary_for(
    mount: &fret_data::runtime::MountedBundle,
    node: NodeId,
    controller_id: u8,
) -> bool {
    mount.live_tag(node).is_some_and(|name| {
        mount
            .registered_tags()
            .iter()
            .any(|tag| tag.tag == name && tag.is_part_boundary() && tag.wire_id() == controller_id)
    })
}

fn is_any_boundary(mount: &fret_data::runtime::MountedBundle, node: NodeId) -> bool {
    mount.live_tag(node).is_some_and(|name| {
        mount
            .registered_tags()
            .iter()
            .any(|tag| tag.tag == name && tag.is_part_boundary())
    })
}
