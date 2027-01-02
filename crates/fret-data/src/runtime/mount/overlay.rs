//! Installs focus and decorator attachments after handles are bound.

#[cfg(all(test, feature = "source"))]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use fret_core::{
    NodeId, UiTree,
    behaviors::{FocusScope, NavNeighbors, NavTarget},
    value::NodeKey,
};
use fret_loader::{OP_LOAD_TOKEN, blake3_64};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    BundleError, DataStore, MountedBundle, Retained, mount_error, style, virtual_window::RowReveal,
    vm,
};
use crate::{
    ValueKey,
    patch::{DecoratorAttachment, TagSpec},
    schema::PartRole,
};

pub(super) type Dependencies = BTreeMap<usize, SmallVec<[usize; 2]>>;

pub(super) struct ScrollReveal {
    key: SmolStr,
    occupant: fret_core::OccupantId,
    decoded: ValueKey,
    user_revision: u64,
    stage: RevealStage,
}

enum RevealStage {
    Search(Option<(u64, u64)>),
    Waiting {
        reveal: RowReveal,
        remaining: u8,
        wait_left: u8,
        layout_revision: u64,
    },
    Done,
}

// Bound ownership even when the provider never publishes the requested window.
const REVEAL_WAIT_REFRESHES: u8 = 16;

impl ScrollReveal {
    pub(super) fn owns_scroll(&self, tree: &UiTree) -> bool {
        self.occupant.is_live_in(tree)
            && matches!(&self.stage, RevealStage::Waiting { reveal, .. }
                if self.user_revision == tree.user_scroll_revision(self.occupant.node())
                    && reveal.offset == tree.scroll_offset_f64(self.occupant.node())
                    && tree.scroll_write_lease(self.occupant.node(), reveal.axis).is_none())
    }

    pub(super) fn adapter_changed(&mut self) {
        if let RevealStage::Search(searched) = &mut self.stage {
            *searched = None;
        }
    }
}

fn reveal_key(key: &str) -> Option<ValueKey> {
    Some(match NodeKey::decode(key)? {
        NodeKey::Text(key) => ValueKey::Str(key.into()),
        NodeKey::Signed(key) => ValueKey::I64(key),
        NodeKey::Unsigned(key) => ValueKey::U64(key),
    })
}

impl MountedBundle {
    pub(super) fn update_scroll_reveal(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        key: Option<SmolStr>,
    ) {
        let Some((key, occupant)) = key.zip(tree.occupant_id(node)) else {
            self.bundle.lifecycle.tables.scroll_reveals.remove(&node);
            return;
        };
        if self
            .bundle
            .lifecycle
            .tables
            .scroll_reveals
            .get(&node)
            .is_some_and(|old| old.key == key && old.occupant == occupant)
        {
            return;
        }
        let Some(decoded) = reveal_key(&key) else {
            self.bundle.lifecycle.tables.scroll_reveals.remove(&node);
            return;
        };
        self.bundle.lifecycle.tables.scroll_reveals.insert(
            node,
            ScrollReveal {
                key,
                occupant,
                decoded,
                user_revision: tree.user_scroll_revision(node),
                stage: RevealStage::Search(None),
            },
        );
    }

    pub(super) fn refresh_scroll_reveals(&mut self, tree: &mut UiTree, store: &DataStore) {
        let mut requests = std::mem::take(&mut self.bundle.lifecycle.tables.scroll_reveals);
        let revision = (tree.settled_layout_revision(), store.value_revision());
        requests.retain(|&node, request| {
            if !request.occupant.is_live_in(tree) {
                return false;
            }
            let surface = tree.interaction_root(node);
            if request.user_revision != tree.user_scroll_revision(node)
                || matches!(request.stage, RevealStage::Waiting { .. })
                    && !request.owns_scroll(tree)
            {
                request.stage = RevealStage::Done;
                return true;
            }
            if let RevealStage::Waiting { wait_left, .. } = &mut request.stage {
                *wait_left -= 1;
                if *wait_left == 0 {
                    request.stage = RevealStage::Done;
                    return true;
                }
            }
            if !tree.has_settled_surface_layout(surface) || !tree.is_available(node) {
                return true;
            }
            request.stage = match &mut request.stage {
                RevealStage::Search(searched) if *searched != Some(revision) => {
                    if let Some(target) = self.scroll_reveal_target(node, &request.key, tree, store)
                    {
                        let _ = tree.scroll_into_view(surface, target);
                        RevealStage::Done
                    } else if let Some(reveal) =
                        self.virtual_row_reveal(tree, node, &request.decoded)
                    {
                        RevealStage::Waiting {
                            reveal: reveal.scroll(tree, node),
                            remaining: 1,
                            wait_left: REVEAL_WAIT_REFRESHES,
                            layout_revision: revision.0,
                        }
                    } else {
                        RevealStage::Search(Some(revision))
                    }
                }
                RevealStage::Waiting {
                    reveal,
                    remaining,
                    wait_left,
                    layout_revision,
                } => {
                    let Some(next_revision) = self
                        .host
                        .virtual_adapters
                        .get(&reveal.adapter)
                        .map(super::adapter_revision)
                    else {
                        request.stage = RevealStage::Done;
                        return true;
                    };
                    if next_revision.generation != reveal.revision.generation {
                        request.stage = RevealStage::Done;
                        return true;
                    }
                    if next_revision == reveal.revision && *layout_revision == revision.0 {
                        return true;
                    }
                    let Some((window, snapshot)) = self.reveal_window(node, reveal) else {
                        request.stage = RevealStage::Done;
                        return true;
                    };
                    if let Some(target) =
                        self.virtual_reveal_node(window, node, &request.decoded, tree)
                    {
                        let _ = tree.scroll_into_view(surface, target);
                        RevealStage::Done
                    } else if next_revision == reveal.revision {
                        *layout_revision = revision.0;
                        return true;
                    } else if *remaining != 0
                        && let Some(offset) = window.reveal_offset(
                            &self.bundle.nodes,
                            tree,
                            node,
                            snapshot,
                            &request.decoded,
                        )
                    {
                        let next = RowReveal {
                            revision: next_revision,
                            offset,
                            ..reveal.clone()
                        };
                        RevealStage::Waiting {
                            reveal: next.scroll(tree, node),
                            remaining: *remaining - 1,
                            wait_left: *wait_left,
                            layout_revision: revision.0,
                        }
                    } else {
                        RevealStage::Done
                    }
                }
                _ => return true,
            };
            true
        });
        self.bundle.lifecycle.tables.scroll_reveals = requests;
    }

    fn scroll_reveal_target(
        &self,
        scroll: NodeId,
        key: &str,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Option<NodeId> {
        let key = NodeKey::decode(key)?;
        let mut children: SmallVec<[NodeId; 16]> =
            tree.children(scroll).iter().rev().copied().collect();
        while let Some(node) = children.pop() {
            if tree.portal_host(node).is_some() || !tree.is_available(node) {
                continue;
            }
            if tree.bounds(node).is_some()
                && (tree.key(node).and_then(NodeKey::decode) == Some(key)
                    || self.item_key_matches(node, key, tree, store))
            {
                return Some(node);
            }
            children.extend(tree.children(node).iter().rev().copied());
        }
        None
    }

    fn item_key_matches(
        &self,
        node: NodeId,
        key: NodeKey<'_>,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> bool {
        let Some(index) = self.node_index(node) else {
            return false;
        };
        let Some(prop) = self.bundle.nodes[index].props().iter().rev().find(|prop| {
            self.bundle.program.string(prop.binding.name) == Some("item_key")
                && style::gates_pass(self, &prop.guards, store, tree, index)
        }) else {
            return false;
        };
        let inputs = style::Inputs::app(
            self,
            store,
            Some(self.bundle.nodes[index].prop_instance(prop)),
            Some(index),
            Some(tree),
        );
        vm::evaluate_with(
            &self.bundle.program,
            prop.binding.dag,
            &inputs,
            tree,
            |output, tree| style::node_key(output.value(), &self.bundle.program, tree) == Some(key),
        )
        .unwrap_or(false)
    }

    pub(crate) fn collect_closing_layers(
        &self,
        tree: &UiTree,
        store: &DataStore,
        closing: &mut SmallVec<[NodeId; 4]>,
    ) {
        self.collect_layer_closes(tree, store, closing, |owner, property| {
            self.projected_property(tree, store, self.bundle.nodes[owner].node, property)
                == Some(crate::UiValue::Bool(false))
        });
    }

    pub(super) fn collect_layer_closes(
        &self,
        tree: &UiTree,
        store: &DataStore,
        closing: &mut SmallVec<[NodeId; 4]>,
        closes: impl Fn(usize, &'static str) -> bool,
    ) {
        for layer in tree.layers().paint_order() {
            let root = layer.root;
            if tree.layer_open_generation(root).is_none() || !tree.can_retain_exit(root) {
                continue;
            }
            let Some(owner) = self
                .node_index(root)
                .and_then(|index| self.layer_part_owner(index))
            else {
                continue;
            };
            let Some(property) = self.presence_property(owner) else {
                continue;
            };
            let node = self.bundle.nodes[owner].node;
            if self.active_property(store, node, property) == Some(&crate::UiValue::Bool(true))
                && closes(owner, property)
            {
                closing.push(root);
            }
        }
    }

    pub(super) fn presence_property(&self, index: usize) -> Option<&'static str> {
        crate::schema::registered_tag(&self.bundle.tags, &self.bundle.nodes[index].tag)?
            .presence_property()
    }

    /// Returns the last published value of a registered controller presence port.
    pub fn presence_value(&self, store: &DataStore, node: NodeId) -> Option<&crate::UiValue> {
        let index = self.live_node_index(node)?;
        self.active_property(store, node, self.presence_property(index)?)
    }

    pub(super) fn layer_part_owner(&self, index: usize) -> Option<usize> {
        let node = &self.bundle.nodes[index];
        let part = node.part_name.as_deref()?;
        let owner = self.part_owner_index(node.parent)?;
        let spec = crate::schema::registered_tag(&self.bundle.tags, &self.bundle.nodes[owner].tag)?;
        spec.parts()
            .iter()
            .any(|entry| entry.name() == part)
            .then_some(owner)
    }

    pub(super) fn portal_controller(&self, index: usize) -> Option<(usize, TagSpec)> {
        // A presence port governs the controller's content part. Trigger and action
        // parts can still declare independent portals of their own.
        let node = &self.bundle.nodes[index];
        if node.part_name.as_deref() != Some("content") {
            return None;
        }
        let owner = self.layer_part_owner(index)?;
        let spec = crate::schema::registered_tag(&self.bundle.tags, &self.bundle.nodes[owner].tag)?;
        spec.presence_property()?;
        Some((owner, *spec))
    }

    pub(super) fn freeze_closing_layers(&mut self, tree: &UiTree, owner: usize) {
        let closing: SmallVec<[_; 4]> = tree
            .layers()
            .paint_order()
            .filter_map(|layer| {
                let index = self.node_index(layer.root)?;
                (self.layer_part_owner(index) == Some(owner)
                    && tree.layer_open_generation(layer.root).is_some()
                    && tree.can_retain_exit(layer.root))
                .then_some(layer.root)
            })
            .collect();
        self.scratch.closing_layers.extend(closing);
    }

    pub(super) fn observe_focus_requests(&mut self, tree: &mut UiTree, store: &mut DataStore) {
        for &index in &self.bundle.lifecycle.structure.focus_sites {
            let index = index as usize;
            let node = &self.bundle.nodes[index];
            let Some(prop) = self.directive_property(node, "@focus:request") else {
                continue;
            };
            if self.host.environment.is_none()
                && self
                    .bundle
                    .program
                    .dag(prop.binding.dag)
                    .is_some_and(|dag| {
                        dag.sources()
                            .any(|source| source.opcode == OP_LOAD_TOKEN && source.a < 2)
                    })
            {
                continue;
            }
            let next = self.evaluate_directive(prop, index, tree, store, |value| {
                value.as_i64().map(crate::UiValue::I64)
            });
            let Some(next) = next else {
                store.cancel_focus_request(tree.id(), node.node);
                continue;
            };
            let previous = self
                .bundle
                .lifecycle
                .tables
                .focus_observations
                .insert(node.node, next.clone());
            let seat = node
                .input_role
                .as_ref()
                .and_then(|role| {
                    self.host
                        .inputs
                        .input_roles
                        .iter()
                        .find_map(|(name, seat)| (name == role).then_some(*seat))
                })
                .unwrap_or(self.host.inputs.presentation_seat);
            if crate::motion::impulse_fired(previous.as_ref(), Some(&next))
                && self.host.inputs.seat_generations.get(&seat)
                    == Some(&tree.input_seat_generation(seat))
                && let Some(request) = crate::patch::FocusRequest::capture(tree, node.node, seat)
            {
                store.queue_focus_request(tree, node.node, request);
            }
        }
    }

    pub(super) fn install_layout_scopes(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        previous: Option<&Self>,
    ) -> Result<(), BundleError> {
        self.install_focus_scopes(tree, store);
        self.install_decorators(tree, store)?;
        self.validate_parts(tree, store, previous)?;
        self.validate_portal_topology(tree, store)?;
        self.refresh_portals(tree, store)?;
        if previous.is_none() {
            self.install_queries(tree, store)?;
        }
        Ok(())
    }

    /// Returns the admitted interaction attachments of the active projection.
    pub fn decorator_attachments(&self) -> &[DecoratorAttachment] {
        &self.bundle.lifecycle.structure.decorators
    }

    fn install_decorators(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let mut edges = Vec::with_capacity(self.bundle.lifecycle.structure.decorator_sites.len());
        let mut graph = Dependencies::new();
        let mut counts = BTreeMap::<usize, usize>::new();
        let mut claims = BTreeSet::new();
        let spec = |node: &Retained| {
            crate::schema::registered_tag(&self.bundle.tags, &node.tag)
                .or_else(|| crate::schema::builtin_tag(&node.tag))
        };
        for &index in &self.bundle.lifecycle.structure.decorator_sites {
            let node = &self.bundle.nodes[index];
            let target = self
                .directive(node, index, "@attach_to:", tree, store)
                .or_else(|| self.directive(node, index, "@attach_to:target", tree, store))
                .ok_or_else(attachment_error)?;
            // The target is a lexical handle and can be absent from this projection.
            let Some((primary_index, primary)) = self.find_handle(target) else {
                continue;
            };
            let secondary = spec(node).ok_or_else(attachment_error)?;
            let owner = spec(primary).ok_or_else(attachment_error)?;
            if attachment_routes(secondary, PartRole::Decorator)
                .next()
                .is_none()
                || attachment_routes(owner, PartRole::Primary).next().is_none()
            {
                return Err(attachment_error());
            }
            let route = self
                .directive(node, index, "@attach_to:route", tree, store)
                .map(|(_, hash)| {
                    attachment_routes(secondary, PartRole::Decorator)
                        .flatten()
                        .copied()
                        .find(|route| blake3_64(route.as_bytes()) == hash)
                        .filter(|route| {
                            attachment_routes(owner, PartRole::Primary)
                                .flatten()
                                .copied()
                                .any(|grant| grant == *route)
                        })
                        .ok_or_else(attachment_error)
                })
                .transpose()?;
            let count = counts.entry(primary_index).or_default();
            *count += 1;
            if *count > 8 {
                return Err(attachment_error());
            }
            if route.is_some_and(|route| !claims.insert((primary_index, route))) {
                return Err(mount_error(
                    "E205",
                    "conflicting exclusive attachment route",
                ));
            }
            graph.entry(index).or_default().push(primary_index);
            edges.push(DecoratorAttachment {
                decorator: node.node,
                primary: primary.node,
                route: route.map(Into::into),
            });
        }
        if cyclic(&graph) {
            return Err(attachment_error());
        }
        self.bundle.lifecycle.structure.decorators = edges;
        Ok(())
    }

    pub(super) fn install_focus_scopes(&self, tree: &mut UiTree, store: &DataStore) {
        self.refresh_focus_policies(tree, store, |_| true, &Default::default());
    }

    pub(crate) fn row_focus_policies(
        &self,
        tree: &UiTree,
    ) -> BTreeMap<NodeId, fret_core::ScopePolicy> {
        crate::collect_btree_map(
            self.bundle
                .lifecycle
                .structure
                .focus_policy_sites
                .iter()
                .filter_map(|&index| {
                    let node = self.bundle.nodes.get(index as usize)?.node;
                    let scope = tree
                        .scope_tree()
                        .scope_for(node, fret_core::ScopeKind::FocusScope)?;
                    let policy = tree.scope_record(scope)?.policy;
                    (policy.pointer || !policy.dir_nav.is_empty()).then_some((node, policy))
                }),
        )
    }

    pub(crate) fn restore_row_focus_policies(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        policies: &BTreeMap<NodeId, fret_core::ScopePolicy>,
    ) {
        if !policies.is_empty() {
            self.refresh_focus_policies(tree, store, |node| policies.contains_key(&node), policies);
        }
    }

    pub(super) fn refresh_focus_policies(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        refresh_scope: impl Fn(NodeId) -> bool,
        policies: &BTreeMap<NodeId, fret_core::ScopePolicy>,
    ) {
        let indices = self
            .bundle
            .lifecycle
            .structure
            .focus_policy_sites
            .iter()
            .map(|&index| index as usize);
        for index in indices.clone().rev() {
            let node = &self.bundle.nodes[index];
            if !refresh_scope(node.node) {
                continue;
            }
            let scope = self.directive(node, index, "@focus:scope", tree, store);
            let remember = self
                .directive_property(node, "@focus:remember")
                .and_then(|prop| {
                    self.evaluate_directive(prop, index, tree, store, |value| value.as_bool())
                })
                == Some(true);
            if scope.is_some() || remember {
                let hash = scope.map(|(_, hash)| hash);
                if hash == Some(blake3_64(b"none")) {
                    tree.set_focus_scope(node.node, None);
                    continue;
                }
                if hash == Some(blake3_64(b"inherit")) && !remember {
                    continue;
                }
                let roving = hash == Some(blake3_64(b"roving"));
                let restore = hash == Some(blake3_64(b"restore"));
                let mut tab_order = Vec::new();
                if roving {
                    let mut children: Vec<_> =
                        tree.children(node.node).iter().rev().copied().collect();
                    while let Some(child) = children.pop() {
                        if tree.navigation_scope(child) == child {
                            continue;
                        }
                        if tree.focus_mode(child) == fret_core::FocusMode::All {
                            tab_order.push(child);
                        }
                        children.extend(tree.children(child).iter().rev().copied());
                    }
                }
                tree.set_focus_scope(
                    node.node,
                    Some(FocusScope::default().with(|scope| {
                        scope.trap = hash == Some(blake3_64(b"trap"));
                        scope.roving = roving;
                        scope.remember_last = remember || restore;
                        scope.trap_pointer = policies
                            .get(&node.node)
                            .is_some_and(|policy| policy.pointer);
                        scope.tab_order = tab_order;
                    })),
                );
                if let Some(policy) = policies.get(&node.node) {
                    tree.set_nav_trap(node.node, policy.dir_nav);
                }
            }
        }
        #[derive(Clone, Copy)]
        enum UnavailablePolicy {
            Skip,
            Fallback,
            Clear,
            Block,
        }
        for index in indices {
            let node = &self.bundle.nodes[index];
            let unavailable = match self
                .directive(node, index, "@focus:unavailable", tree, store)
                .map(|(_, hash)| hash)
            {
                Some(h) if h == blake3_64(b"block") => UnavailablePolicy::Block,
                Some(h) if h == blake3_64(b"fallback") => UnavailablePolicy::Fallback,
                Some(h) if h == blake3_64(b"clear") => UnavailablePolicy::Clear,
                _ => UnavailablePolicy::Skip,
            };
            let mut authored = false;
            let mut link = |name| {
                let Some(prop) = self.directive_property(node, name) else {
                    return NavTarget::Auto;
                };
                authored = true;
                let Some(hash) =
                    self.evaluate_directive(prop, index, tree, store, |value| value.as_u64())
                else {
                    return NavTarget::Auto;
                };
                if hash == blake3_64(b"auto") {
                    return NavTarget::Auto;
                }
                if hash == blake3_64(b"block") {
                    return NavTarget::Block;
                }
                match (
                    self.find_handle((node.prop_instance(prop), hash)),
                    unavailable,
                ) {
                    (Some((_, target)), UnavailablePolicy::Skip) => NavTarget::Node(target.node),
                    (Some((_, target)), UnavailablePolicy::Fallback) => {
                        NavTarget::NodeOrFallback(target.node)
                    }
                    (Some((_, target)), UnavailablePolicy::Clear) => {
                        NavTarget::NodeOrClear(target.node)
                    }
                    (Some((_, target)), UnavailablePolicy::Block) => {
                        NavTarget::NodeOrBlock(target.node)
                    }
                    (None, UnavailablePolicy::Block) => NavTarget::Block,
                    (None, UnavailablePolicy::Clear) => NavTarget::Clear,
                    (None, UnavailablePolicy::Skip | UnavailablePolicy::Fallback) => {
                        NavTarget::Auto
                    }
                }
            };
            let links = NavNeighbors::default().with(|neighbors| {
                neighbors.up = link("@focus:up");
                neighbors.down = link("@focus:down");
                neighbors.left = link("@focus:left");
                neighbors.right = link("@focus:right");
            });
            if authored {
                tree.set_nav_neighbors(
                    node.node,
                    (links != NavNeighbors::default()).then_some(links),
                );
            }
        }
    }

    pub(super) fn directive(
        &self,
        node: &Retained,
        index: usize,
        name: &str,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Option<(usize, u64)> {
        let prop = self.directive_property(node, name)?;
        let result = self.evaluate_directive(prop, index, tree, store, |value| value.as_u64())?;
        Some((node.prop_instance(prop), result))
    }

    pub(super) fn directive_property<'a>(
        &self,
        node: &'a Retained,
        name: &str,
    ) -> Option<&'a super::Property> {
        node.props()
            .iter()
            .rev()
            .find(|prop| self.bundle.program.string(prop.binding.name) == Some(name))
    }

    pub(super) fn portal_bool(
        &self,
        index: usize,
        name: &str,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Option<bool> {
        let property = self.bundle.nodes[index].props().iter().rev().find(|prop| {
            self.bundle.program.string(prop.binding.name) == Some(name)
                && style::gates_pass(self, &prop.guards, store, tree, index)
        })?;
        self.evaluate_directive(property, index, tree, store, |value| value.as_bool())
    }

    pub(super) fn evaluate_directive<T>(
        &self,
        prop: &super::Property,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
        project: impl FnOnce(vm::ValueRef<'_>) -> Option<T>,
    ) -> Option<T> {
        let input = style::Inputs::app(
            self,
            store,
            Some(self.bundle.nodes[index].prop_instance(prop)),
            Some(index),
            Some(tree),
        );
        vm::evaluate_with(
            &self.bundle.program,
            prop.binding.dag,
            &input,
            tree,
            |result, _| project(result.value()),
        )
        .ok()
        .flatten()
    }

    pub(super) fn find_handle(&self, (instance, hash): (usize, u64)) -> Option<(usize, &Retained)> {
        let id = self.scoped_handle(instance, hash)?;
        let index = self.node_index(id)?;
        Some((index, &self.bundle.nodes[index]))
    }
}

fn attachment_error() -> BundleError {
    mount_error("E205", "invalid or conflicting decorator attachment")
}

fn attachment_routes(
    spec: &TagSpec,
    role: PartRole,
) -> impl Iterator<Item = &'static [&'static str]> {
    spec.root_part
        .filter(move |(part, _)| *part == role)
        .map(|(_, routes)| routes)
        .into_iter()
        .chain(
            spec.parts()
                .iter()
                .filter(move |part| part.role() == role)
                .map(|part| part.routes()),
        )
}

pub(super) fn cyclic(graph: &Dependencies) -> bool {
    let mut active = BTreeSet::new();
    let mut done = BTreeSet::new();
    for &start in graph.keys() {
        let mut visits = SmallVec::<[(usize, bool); 16]>::from_slice(&[(start, false)]);
        while let Some((node, leaving)) = visits.pop() {
            if leaving {
                active.remove(&node);
                done.insert(node);
            } else if !done.contains(&node) {
                if !active.insert(node) {
                    return true;
                }
                visits.push((node, true));
                visits.extend(
                    graph
                        .get(&node)
                        .into_iter()
                        .flatten()
                        .map(|&node| (node, false)),
                );
            }
        }
    }
    false
}
