use rustc_hash::{FxHashMap, FxHashSet};
use std::{
    collections::{HashMap, hash_map::Entry},
    ops::Range,
};

use accesskit::{Action, Node, NodeId as AccessId, Role};
use fret_core::{
    NodeEligibility, NodeId, OccupantId, UiTree, behaviors::Interaction, layout::RevealAlignment,
};

use crate::{
    ExposureIdentity, F, SemanticPresentation, ancestors, next_exposure, without_inline_objects,
};

const MAX_ITEMS: usize = 500;
const OVERSCAN: usize = 12;

/// An item supplied by the collection owner at a position in the current order.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct VirtualItem {
    /// Stable business key within the collection. It must distinguish different items.
    pub key: Box<str>,
    /// Current retained semantic row, a descendant of the container, if mounted.
    pub node: Option<NodeId>,
    /// Optional estimated or measured logical bounds in the container's content coordinates.
    pub estimated_bounds: Option<fret_core::Rect>,
    estimated_bounds_f64: Option<[f64; 4]>,
}

impl VirtualItem {
    /// Creates a virtual item with its stable key and optional retained semantic node.
    pub fn new(key: impl Into<Box<str>>, node: Option<NodeId>) -> Self {
        Self {
            key: key.into(),
            node,
            estimated_bounds: None,
            estimated_bounds_f64: None,
        }
    }

    /// Attaches estimated or measured logical bounds for unrealized stub projection.
    #[must_use]
    pub fn with_estimated_bounds(mut self, bounds: fret_core::Rect) -> Self {
        self.estimated_bounds = Some(bounds);
        self.estimated_bounds_f64 = None;
        self
    }

    /// Attaches full-precision `[x0, y0, x1, y1]` logical bounds in container content coordinates,
    /// avoiding `f32` precision collapse at large scroll offsets.
    #[must_use]
    pub fn with_estimated_bounds_f64(mut self, x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        self.estimated_bounds_f64 = Some([x0, y0, x1, y1]);
        self.estimated_bounds = Some(fret_core::Rect::new(
            x0 as f32,
            y0 as f32,
            (x1 - x0) as f32,
            (y1 - y0) as f32,
        ));
        self
    }
}

/// The collection owner's committed viewport. Indices are zero-based.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualViewport<'a> {
    pub(crate) container: NodeId,
    pub(crate) total_count: usize,
    pub(crate) visible: Range<usize>,
    pub(crate) fixed_nodes: &'a [NodeId],
    pub(crate) a11y_focused_item: Option<(usize, VirtualItem)>,
}

impl<'a> VirtualViewport<'a> {
    /// Describes the visible range of a collection without fixed branches or pinned focus.
    pub fn new(container: NodeId, total_count: usize, visible: Range<usize>) -> Self {
        Self {
            container,
            total_count,
            visible,
            fixed_nodes: &[],
            a11y_focused_item: None,
        }
    }

    /// Keeps these retained branches exposed alongside the virtual rows.
    pub fn with_fixed_nodes(mut self, nodes: &'a [NodeId]) -> Self {
        self.fixed_nodes = nodes;
        self
    }

    /// Carries logical focus even when the corresponding row is unrealized.
    pub fn with_focused_item(mut self, item: Option<(usize, VirtualItem)>) -> Self {
        self.a11y_focused_item = item;
        self
    }

    /// Retained collection node that owns the logical rows.
    pub fn container(&self) -> NodeId {
        self.container
    }

    /// Number of items in the collection, including unrealized rows.
    pub fn total_count(&self) -> usize {
        self.total_count
    }

    /// Committed range of visible item indices, with an exclusive end.
    pub fn visible(&self) -> &Range<usize> {
        &self.visible
    }

    /// Retained branches that stay exposed, such as column headers or a scrollbar.
    pub fn fixed_nodes(&self) -> &'a [NodeId] {
        self.fixed_nodes
    }

    /// The owner's logical accessibility focus, including an item outside the window.
    /// Keep the collection container focused while its focused row is unrealized.
    pub fn a11y_focused_item(&self) -> Option<&(usize, VirtualItem)> {
        self.a11y_focused_item.as_ref()
    }
}

/// A request for the collection owner to reveal a logical row before settling focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VirtualReveal {
    /// Retained collection that owns the row.
    pub container: NodeId,
    /// Focus or scroll action requested by the accessibility consumer.
    pub action: Action,
    /// Preferred physical horizontal and vertical reveal alignment.
    pub alignment: [RevealAlignment; 2],
    pub(super) address: AccessId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Binding {
    pub(super) occupant: OccupantId,
    semantics_id: u64,
}

impl Binding {
    fn new(tree: &UiTree, node: NodeId) -> Option<Self> {
        Some(Self {
            occupant: tree.occupant_id(node)?,
            semantics_id: tree.semantics_id(node),
        })
    }

    pub(super) fn is_current(self, tree: &UiTree) -> bool {
        self.occupant.is_live_in(tree)
            && self.semantics_id == tree.semantics_id(self.occupant.node())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct WindowItem {
    pub(super) index: usize,
    pub(super) id: AccessId,
    pub(super) binding: Option<Binding>,
    pub(super) estimated_bounds: Option<[u64; 4]>,
    pub(super) pinned: bool,
    pub(super) overscan: bool,
    pub(super) revoked: bool,
}

fn encode_bounds(rect: Option<fret_core::Rect>, bounds_f64: Option<[f64; 4]>) -> Option<[u64; 4]> {
    let [x0, y0, x1, y1] = if let Some(bounds) = bounds_f64 {
        bounds
    } else {
        let rect = rect?;
        let x0 = f64::from(rect.x);
        let y0 = f64::from(rect.y);
        let w = f64::from(rect.width);
        let h = f64::from(rect.height);
        if !w.is_finite() || !h.is_finite() || w < 0.0 || h < 0.0 {
            return None;
        }
        [x0, y0, x0 + w, y0 + h]
    };
    if !x0.is_finite()
        || !y0.is_finite()
        || !x1.is_finite()
        || !y1.is_finite()
        || x1 < x0
        || y1 < y0
    {
        return None;
    }
    let norm = |value: f64| if value == 0.0 { 0.0_f64 } else { value }.to_bits();
    Some([norm(x0), norm(y0), norm(x1), norm(y1)])
}

impl WindowItem {
    pub(super) fn estimated_bounds_f64(&self) -> Option<[f64; 4]> {
        let [x0, y0, x1, y1] = self.estimated_bounds?;
        Some([
            f64::from_bits(x0),
            f64::from_bits(y0),
            f64::from_bits(x1),
            f64::from_bits(y1),
        ])
    }

    pub(super) fn stub(&self, owner: Role, count: usize, available: bool) -> Node {
        let mut node = Node::new(match owner {
            role if super::table_like(role) => Role::Row,
            Role::Tree => Role::TreeItem,
            Role::ListBox => Role::ListBoxOption,
            _ => Role::ListItem,
        });
        self.place(&mut node, count);
        if let Some([x0, y0, x1, y1]) = self.estimated_bounds_f64() {
            node.set_bounds(accesskit::Rect::new(x0, y0, x1, y1));
        }
        // Keep the placeholder discoverable beyond the clip while it awaits a retained row.
        node.set_label(format!("Row {}", self.index + 1));
        node.set_live(accesskit::Live::Off);
        if available {
            node.add_action(Action::Focus);
            node.add_action(Action::ScrollIntoView);
        } else {
            node.set_disabled();
        }
        node
    }

    pub(super) fn place(&self, node: &mut Node, count: usize) {
        node.set_position_in_set(self.index);
        if node.role() == Role::Row {
            node.set_row_index(self.index);
        } else {
            node.set_size_of_set(count);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Window {
    owner: Binding,
    opening: Option<u64>,
    provider_identity: Option<u64>,
    pub(super) total_count: usize,
    items: Vec<WindowItem>,
    keys: HashMap<Box<str>, usize>,
    slots: FxHashMap<NodeId, usize>,
    fixed_nodes: Vec<NodeId>,
    branches: FxHashMap<NodeId, Vec<NodeId>>,
    parents: FxHashMap<NodeId, NodeId>,
}

impl Window {
    fn new(owner: Binding) -> Self {
        Self {
            owner,
            opening: None,
            provider_identity: None,
            total_count: 0,
            items: Vec::new(),
            keys: HashMap::default(),
            slots: FxHashMap::default(),
            fixed_nodes: Vec::new(),
            branches: FxHashMap::default(),
            parents: FxHashMap::default(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stage(
        &mut self,
        tree: &UiTree,
        owner: Binding,
        provider_identity: Option<u64>,
        input: VirtualViewport<'_>,
        extra_pinned: &[(usize, VirtualItem)],
        mut item_at: impl FnMut(usize) -> Option<VirtualItem>,
        previous: Option<&Self>,
        branch_scratch: &mut Vec<Vec<NodeId>>,
    ) {
        let VirtualViewport {
            container,
            total_count,
            visible,
            fixed_nodes,
            a11y_focused_item,
        } = input;
        self.owner = owner;
        self.opening = opening(tree, container);
        self.provider_identity = provider_identity;
        self.total_count = total_count;
        self.items.clear();
        self.keys.clear();
        self.slots.clear();
        self.fixed_nodes.clear();
        self.fixed_nodes.extend_from_slice(fixed_nodes);
        let previous = previous.filter(|old| {
            old.owner == owner
                && old.opening == self.opening
                && old.provider_identity == self.provider_identity
        });
        let public = is_public(tree, container);
        let pin = a11y_focused_item.filter(|(index, _)| public && *index < total_count);
        let visible = visible.start.min(total_count)..visible.end.min(total_count);
        let visible_budget =
            visible.start..visible.end.min(visible.start.saturating_add(MAX_ITEMS));
        let pin_index = pin.as_ref().map(|(index, _)| *index);
        let extra_outside_count = if public {
            extra_pinned
                .iter()
                .filter(|(index, _)| {
                    *index < total_count
                        && Some(*index) != pin_index
                        && !visible_budget.contains(index)
                })
                .count()
        } else {
            0
        };
        let reserved = usize::from(
            pin.as_ref()
                .is_some_and(|(index, _)| !visible_budget.contains(index)),
        )
        .saturating_add(extra_outside_count);
        let budget = MAX_ITEMS.saturating_sub(reserved);
        let before = OVERSCAN.min(budget.saturating_sub(visible.len()));
        let start = visible.start.saturating_sub(before);
        let end = visible
            .end
            .saturating_add(OVERSCAN)
            .min(total_count)
            .min(start.saturating_add(budget));
        let band = if visible.is_empty() || !public {
            0..0
        } else {
            start..end
        };
        // Give the focus pin precedence, then sticky/pinned realized rows, then the visible band.
        let extra_iter = extra_pinned
            .iter()
            .filter(|(index, _)| public && *index < total_count && Some(*index) != pin_index)
            .map(|(index, item)| (*index, item.clone(), false, false));
        let band_iter = band
            .filter(|&index| {
                Some(index) != pin_index && !extra_pinned.iter().any(|(extra, _)| *extra == index)
            })
            .filter_map(|index| Some((index, item_at(index)?, false, !visible.contains(&index))));
        for (index, item, pinned, overscan) in pin
            .into_iter()
            .map(|(i, item)| (i, item, true, !visible.contains(&i)))
            .chain(extra_iter)
            .chain(band_iter)
        {
            let Entry::Vacant(key) = self.keys.entry(item.key) else {
                continue;
            };
            let binding = item.node.and_then(|node| {
                if node == container || !within(tree, node, container) || !is_public(tree, node) {
                    return None;
                }
                let Entry::Vacant(slot) = self.slots.entry(node) else {
                    return None;
                };
                let binding = Binding::new(tree, node)?;
                slot.insert(self.items.len());
                Some(binding)
            });
            if item.node.is_some() && binding.is_none() && !pinned {
                continue;
            }
            let withheld = item.node.is_some() && binding.is_none();
            let id = previous
                .and_then(|old| {
                    old.keys
                        .get(key.key().as_ref())
                        .map(|&index| &old.items[index])
                })
                .filter(|previous| !previous.revoked && !(withheld && previous.binding.is_some()))
                .filter(|previous| match (previous.binding, binding) {
                    (Some(old), Some(new)) if old.occupant.node() == new.occupant.node() => {
                        old == new
                    }
                    _ => true,
                })
                .map_or_else(next_exposure, |previous| previous.id);
            key.insert(self.items.len());
            self.items.push(WindowItem {
                index,
                id,
                binding,
                estimated_bounds: encode_bounds(item.estimated_bounds, item.estimated_bounds_f64),
                pinned,
                overscan,
                revoked: false,
            });
        }
        // Keep items in ascending logical index order and update lookup indices when reordered.
        if !self.items.is_sorted_by_key(|item| item.index) {
            let mut perm: Vec<usize> = (0..self.items.len()).collect();
            perm.sort_by_key(|&old_idx| self.items[old_idx].index);
            let mut inv = vec![0usize; perm.len()];
            for (new_idx, &old_idx) in perm.iter().enumerate() {
                inv[old_idx] = new_idx;
            }
            let mut sorted = Vec::with_capacity(self.items.len());
            let mut old_items: Vec<Option<WindowItem>> = self.items.drain(..).map(Some).collect();
            for old_idx in perm {
                sorted.push(old_items[old_idx].take().unwrap());
            }
            self.items = sorted;
            for idx in self.keys.values_mut() {
                *idx = inv[*idx];
            }
            for idx in self.slots.values_mut() {
                *idx = inv[*idx];
            }
        }
        self.rebuild_branches(tree, branch_scratch);
    }

    pub(super) fn items(&self) -> impl Iterator<Item = &WindowItem> {
        self.items.iter()
    }

    pub(super) fn exposure_dependencies(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.items()
            .filter(|item| !item.revoked && (item.pinned || item.overscan))
            .filter_map(|item| Some(item.binding?.occupant.node()))
    }

    pub(super) fn slot(&self, node: NodeId) -> Option<&WindowItem> {
        self.slots.get(&node).map(|&index| &self.items[index])
    }

    pub(super) fn children(&self, node: NodeId) -> Option<&[NodeId]> {
        self.branches.get(&node).map(Vec::as_slice)
    }

    pub(super) fn branch_for(&self, mut node: NodeId) -> Option<NodeId> {
        while let Some(&parent) = self.parents.get(&node) {
            if parent == self.owner.occupant.node() {
                return Some(node);
            }
            node = parent;
        }
        None
    }

    fn allows_child(&self, parent: NodeId, child: NodeId) -> bool {
        self.children(parent).is_none() || self.parents.get(&child) == Some(&parent)
    }

    fn rebuild_branches(&mut self, tree: &UiTree, scratch: &mut Vec<Vec<NodeId>>) {
        for children in self.branches.values_mut() {
            children.clear();
        }
        self.parents.clear();
        let container = self.owner.occupant.node();
        self.branches
            .entry(container)
            .or_insert_with(|| scratch.pop().unwrap_or_default());
        let admitted = self.fixed_nodes.iter().copied().chain(
            self.items
                .iter()
                .filter_map(|item| (!item.revoked).then_some(item.binding?.occupant.node())),
        );
        for node in admitted.filter(|&node| within(tree, node, container)) {
            for child in ancestors(tree, node).take_while(|&node| node != container) {
                let Some(parent) = tree.parent(child) else {
                    break;
                };
                if self.parents.insert(child, parent).is_some() {
                    break;
                }
                self.branches
                    .entry(parent)
                    .or_insert_with(|| scratch.pop().unwrap_or_default())
                    .push(child);
            }
        }
        self.branches.retain(|&node, children| {
            if node == container || !children.is_empty() {
                true
            } else {
                scratch.push(std::mem::take(children));
                false
            }
        });
    }

    fn mark_dirty(&self, dirty: &mut FxHashSet<NodeId>) {
        dirty.extend(self.branches.keys().copied());
        dirty.extend(self.slots.keys().copied());
    }

    fn mark_changes(&self, previous: &Self, dirty: &mut FxHashSet<NodeId>) {
        if self.owner != previous.owner
            || self.opening != previous.opening
            || self.provider_identity != previous.provider_identity
        {
            previous.mark_dirty(dirty);
            self.mark_dirty(dirty);
            return;
        }
        dirty.insert(self.owner.occupant.node());
        for (current, old) in [(self, previous), (previous, self)] {
            dirty.extend(current.branches.iter().filter_map(|(&parent, children)| {
                (old.branches.get(&parent) != Some(children)).then_some(parent)
            }));
            dirty.extend(current.slots.keys().copied().filter(|&node| {
                self.total_count != previous.total_count || current.slot(node) != old.slot(node)
            }));
        }
    }

    fn is_current(&self, tree: &UiTree) -> bool {
        self.owner.is_current(tree) && self.opening == opening(tree, self.owner.occupant.node())
    }

    pub(super) fn describe(&self, node: &mut Node) {
        let count = self.total_count;
        let description = node.description().map_or_else(
            || format!("{count} rows"),
            |description| format!("{description}. {count} rows"),
        );
        node.set_description(without_inline_objects(&description).as_ref());
        if super::table_like(node.role()) {
            node.set_row_count(count);
        } else {
            node.set_size_of_set(count);
        }
    }
}

fn within(tree: &UiTree, node: NodeId, container: NodeId) -> bool {
    ancestors(tree, node).any(|node| node == container)
}

fn opening(tree: &UiTree, node: NodeId) -> Option<u64> {
    ancestors(tree, node).find_map(|parent| tree.layer_open_generation(parent))
}

fn is_public(tree: &UiTree, node: NodeId) -> bool {
    let flags = tree.semantic_flags(node);
    NodeEligibility::projects_semantics(flags) && !flags.contains(F::SECRET)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RevealTarget {
    pub(super) container: NodeId,
    pub(super) item: AccessId,
    pub(super) binding: Option<Binding>,
}

/// Committed virtual viewport membership for a semantic adapter.
#[derive(Debug, Default)]
pub struct VirtualWindows {
    windows: FxHashMap<NodeId, Window>,
    dirty: FxHashSet<NodeId>,
    scratch: Option<Window>,
    branch_scratch: Vec<Vec<NodeId>>,
    auto_published: FxHashSet<NodeId>,
    auto_stamps: FxHashMap<NodeId, [u64; 6]>,
    host_touched: FxHashSet<NodeId>,
    auto_seen: FxHashSet<NodeId>,
    stale_auto_scratch: Vec<NodeId>,
}

impl VirtualWindows {
    /// Stages a collection's visible items, overscan, focus pin, and fixed branches.
    pub fn set(
        &mut self,
        tree: &UiTree,
        input: VirtualViewport<'_>,
        item_at: impl FnMut(usize) -> Option<VirtualItem>,
    ) {
        let container = input.container;
        self.host_touched.insert(container);
        self.auto_published.remove(&container);
        self.auto_stamps.remove(&container);
        self.set_inner(tree, None, input, &[], item_at);
    }

    /// Stages an automatically published `@virtual` viewport bound to `provider_identity`
    /// with optional extra pinned/sticky realized items outside `visible`.
    pub(crate) fn set_auto(
        &mut self,
        tree: &UiTree,
        provider_identity: u64,
        stamp: [u64; 6],
        input: VirtualViewport<'_>,
        extra_pinned: &[(usize, VirtualItem)],
        item_at: impl FnMut(usize) -> Option<VirtualItem>,
    ) {
        let container = input.container;
        self.auto_seen.insert(container);
        self.auto_published.insert(container);
        self.auto_stamps.insert(container, stamp);
        self.set_inner(tree, Some(provider_identity), input, extra_pinned, item_at);
    }

    pub(crate) fn begin_publish_cycle(&mut self) {
        self.host_touched.clear();
        self.auto_seen.clear();
    }

    pub(crate) fn begin_auto_pass(&mut self) {
        self.auto_seen.clear();
    }

    pub(crate) fn is_host_managed(&self, container: NodeId) -> bool {
        self.host_touched.contains(&container)
    }

    pub(crate) fn auto_stamp_matches(&mut self, container: NodeId, stamp: [u64; 6]) -> bool {
        if self.windows.contains_key(&container) && self.auto_stamps.get(&container) == Some(&stamp)
        {
            self.auto_seen.insert(container);
            true
        } else {
            false
        }
    }

    pub(crate) fn finish_auto_pass(&mut self) {
        self.stale_auto_scratch.clear();
        for &container in &self.auto_published {
            if !self.auto_seen.contains(&container) && !self.host_touched.contains(&container) {
                self.stale_auto_scratch.push(container);
            }
        }
        for i in 0..self.stale_auto_scratch.len() {
            let container = self.stale_auto_scratch[i];
            self.auto_published.remove(&container);
            self.auto_stamps.remove(&container);
            if let Some(old) = self.windows.remove(&container) {
                old.mark_dirty(&mut self.dirty);
            }
        }
        self.stale_auto_scratch.clear();
    }

    fn set_inner(
        &mut self,
        tree: &UiTree,
        provider_identity: Option<u64>,
        input: VirtualViewport<'_>,
        extra_pinned: &[(usize, VirtualItem)],
        item_at: impl FnMut(usize) -> Option<VirtualItem>,
    ) {
        let container = input.container;
        let Some(owner) = Binding::new(tree, container) else {
            self.clear(container);
            return;
        };
        let old = self.windows.get(&container);
        let mut next = self.scratch.take().unwrap_or_else(|| Window::new(owner));
        next.stage(
            tree,
            owner,
            provider_identity,
            input,
            extra_pinned,
            item_at,
            old,
            &mut self.branch_scratch,
        );
        let mut scratch = if old == Some(&next) {
            Some(next)
        } else {
            if let Some(old) = old {
                next.mark_changes(old, &mut self.dirty);
            } else {
                next.mark_dirty(&mut self.dirty);
            }
            self.windows.insert(container, next)
        };
        if let Some(window) = &mut scratch {
            window.keys.clear();
        }
        self.scratch = scratch;
    }

    /// Restores ordinary retained children for this collection.
    pub fn clear(&mut self, container: NodeId) {
        self.host_touched.insert(container);
        self.auto_published.remove(&container);
        self.auto_stamps.remove(&container);
        if let Some(old) = self.windows.remove(&container) {
            old.mark_dirty(&mut self.dirty);
        }
    }

    pub(super) fn enclosing(&self, tree: &UiTree, node: NodeId) -> Option<&Window> {
        if self.windows.is_empty() {
            return None;
        }
        ancestors(tree, node).find_map(|node| self.windows.get(&node))
    }

    pub(super) fn allows_edge(&self, tree: &UiTree, parent: NodeId, child: NodeId) -> bool {
        self.enclosing(tree, parent).is_none_or(|window| {
            window.allows_child(parent, child)
                && window.slot(child).is_none_or(|item| {
                    !item.revoked
                        && item.binding.is_some_and(|binding| binding.is_current(tree))
                        && is_public(tree, child)
                })
        })
    }

    pub(super) fn allows_path(&self, tree: &UiTree, node: NodeId) -> bool {
        self.windows.is_empty()
            || ancestors(tree, node).all(|child| {
                tree.parent(child).is_none_or(|parent| {
                    tree.layers().is_layer_root(child) || self.allows_edge(tree, parent, child)
                })
            })
    }

    /// Revalidates retained rows before an adapter publishes a complete snapshot.
    pub fn refresh(&mut self, tree: &UiTree, presentation: &SemanticPresentation) {
        self.revoke_stale(tree, presentation);
        self.clear_dirty();
    }

    /// Retire exposures affected by discrete retained changes before constructing the delta.
    pub(super) fn revoke_stale(&mut self, tree: &UiTree, scope: &SemanticPresentation) {
        self.windows.retain(|&container, window| {
            if window.owner.occupant.tree() != tree.id() || tree.kind(container).is_none() {
                window.mark_dirty(&mut self.dirty);
                return false;
            }
            let live = window.is_current(tree)
                && is_public(tree, container)
                && scope.presented_root(tree, container).is_some();
            let mut changed = false;
            for item in &mut window.items {
                if live
                    && item.pinned
                    && !item.revoked
                    && let Some(binding) = item.binding
                {
                    let node = binding.occupant.node();
                    if !within(tree, node, container) || !is_public(tree, node) {
                        // Keep the logical focus without reusing the retained row's address.
                        item.binding = None;
                        item.id = next_exposure();
                        window.slots.remove(&node);
                        self.dirty.insert(node);
                        changed = true;
                    }
                }
                if !item.revoked
                    && (!live
                        || item.binding.is_some_and(|binding| {
                            let node = binding.occupant.node();
                            !binding.is_current(tree)
                                || !within(tree, node, container)
                                || !is_public(tree, node)
                                || ancestors(tree, node)
                                    .take_while(|&node| node != container)
                                    .any(|node| {
                                        window.parents.get(&node).copied() != tree.parent(node)
                                    })
                        }))
                {
                    item.revoked = true;
                    changed = true;
                }
            }
            if changed {
                window.mark_dirty(&mut self.dirty);
                window.rebuild_branches(tree, &mut self.branch_scratch);
                window.mark_dirty(&mut self.dirty);
            }
            true
        });
    }

    pub(super) fn slot(&self, tree: &UiTree, node: NodeId) -> Option<(&Window, &WindowItem)> {
        let window = self.enclosing(tree, tree.parent(node)?)?;
        let item = window.slot(node)?;
        (!item.revoked).then_some((window, item))
    }

    pub(super) fn dirty(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.dirty.iter().copied()
    }

    pub(super) fn clear_dirty(&mut self) {
        self.dirty.clear();
    }

    pub(super) fn has_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    pub(super) fn item_containing(&self, tree: &UiTree, node: NodeId) -> Option<&WindowItem> {
        if self.windows.is_empty() {
            return None;
        }
        ancestors(tree, node).find_map(|node| self.slot(tree, node).map(|(_, item)| item))
    }

    pub(super) fn get(&self, container: NodeId) -> Option<&Window> {
        self.windows.get(&container)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    pub(super) fn children<'a>(&'a self, tree: &'a UiTree, node: NodeId) -> &'a [NodeId] {
        self.enclosing(tree, node)
            .and_then(|window| window.children(node))
            .unwrap_or_else(|| tree.children(node))
    }

    pub(super) fn rotate_exposures(&mut self) {
        for window in self.windows.values_mut() {
            for item in &mut window.items {
                if !item.revoked {
                    item.id = next_exposure();
                }
            }
        }
    }

    pub(super) fn reveal_key(
        &self,
        tree: &UiTree,
        surface: NodeId,
        scope: &SemanticPresentation,
        target: RevealTarget,
        identity: ExposureIdentity,
    ) -> Option<&str> {
        let container = target.container;
        let window = self.windows.get(&container)?;
        let presenting = scope.presented_root(tree, container)?;
        let flags = tree.semantic_flags(container);
        if !window.is_current(tree)
            || !self.allows_path(tree, container)
            || flags.contains(F::SECRET)
            || !NodeEligibility::semantics_allow_interaction(flags)
            || identity
                != ExposureIdentity::current(tree, container, scope.openings[&presenting], flags)?
        {
            return None;
        }
        let owner = if presenting == surface {
            surface
        } else {
            tree.layer_surface(presenting)?
        };
        if !tree.can_interact_in(owner, container, Interaction::Activate) {
            return None;
        }
        let (key, item) = window
            .keys
            .iter()
            .map(|(key, &index)| (key, &window.items[index]))
            .find(|(_, item)| !item.revoked && item.id == target.item)?;
        if item.binding != target.binding || item.binding.is_some() && !item.overscan {
            return None;
        }
        if let Some(binding) = item.binding {
            let node = binding.occupant.node();
            if !binding.is_current(tree)
                || !within(tree, node, container)
                || !self.allows_path(tree, node)
                || !is_public(tree, node)
                || !tree.can_interact_in(owner, node, Interaction::Activate)
            {
                return None;
            }
        }
        Some(key)
    }
}
