//! Plan the complete address space before emitting any AccessKit nodes.
use super::*;
use std::collections::VecDeque;

#[derive(Debug, Default)]
pub(super) struct ProjectionScratch {
    pub membership: FxHashMap<NodeId, Option<NodeId>>,
    pub path: Vec<NodeId>,
    pub admitted: FxHashMap<NodeId, Option<(AccessId, F)>>,
    pub window_changes: Vec<(NodeId, A11yChange)>,
    pub work: ProjectionWork,
}

impl ProjectionScratch {
    pub fn clear(&mut self) {
        self.membership.clear();
        self.admitted.clear();
        self.work.queue.full.clear();
        self.work.transforms.clear();
        self.work.seen_transforms.clear();
        self.work.immediate.clear();
        self.work.extensions.clear();
    }
}

#[derive(Debug, Default)]
pub(super) struct ProjectionWork {
    pub queue: Queue,
    pub transforms: Vec<NodeId>,
    pub ready_scroll: Vec<NodeId>,
    pub seen_transforms: FxHashSet<NodeId>,
    pub prepared: Vec<Prepared>,
    pub extended_shells: FxHashSet<NodeId>,
    immediate: FxHashSet<NodeId>,
    extensions: Vec<(NodeId, usize, NodeId)>,
    retired: Vec<NodeId>,
}

#[derive(Debug)]
pub(super) struct Prepared {
    pub id: NodeId,
    pub semantic: SemanticsNode,
    pub exposure: Exposure,
    pub children: Vec<NodeId>,
    pub flow_grid: bool,
    pub virtual_row: Option<(AccessId, bool)>,
}

#[derive(Debug, Default)]
pub(super) struct Queue {
    pending: Vec<NodeId>,
    pub full: FxHashSet<NodeId>,
}

impl Queue {
    pub fn rebuild(&mut self, ids: impl IntoIterator<Item = NodeId>) {
        self.pending
            .extend(ids.into_iter().filter(|&id| self.full.insert(id)));
    }

    // A missing edge requires a new child list even if the first existing ancestor
    // has no change record (e.g. an explicit demand deep in a deferred branch).
    fn path(
        &mut self,
        pass: &mut ProjectionPass<'_>,
        nodes: &FxHashMap<NodeId, PublishedNode>,
        target: NodeId,
    ) {
        if self.full.contains(&target) || pass.flags(target).is_none() {
            return;
        }
        for id in successors(Some(target), |&id| pass.scope.parent(pass.tree, id)) {
            if !self.full.insert(id) {
                break;
            }
            self.pending.push(id);
            if nodes.contains_key(&id) {
                break;
            }
        }
    }
}

// Only missing edges are queued. Their ranks include already visible siblings,
// including any out-of-order focus or demand. A structural refresh replaces the
// ranks in place, retaining the container's FIFO position.
#[derive(Debug, Default)]
pub(super) struct Frontier {
    order: VecDeque<(NodeId, u64)>,
    remaining: FxHashMap<NodeId, DeferredChildren>,
    generation: u64,
}

#[derive(Debug)]
struct DeferredChildren {
    generation: u64,
    edges: VecDeque<(usize, NodeId)>,
}

impl Frontier {
    pub fn is_empty(&self) -> bool {
        self.remaining.is_empty()
    }

    fn lost_edges(&self, parent: NodeId, children: &[NodeId]) -> bool {
        self.remaining.get(&parent).is_some_and(|entry| {
            entry
                .edges
                .iter()
                .any(|&(rank, child)| children.get(rank) != Some(&child))
        })
    }

    fn compact(&mut self) {
        if self.order.len() > self.remaining.len().saturating_mul(2).max(16) {
            self.order.retain(|(parent, generation)| {
                self.remaining
                    .get(parent)
                    .is_some_and(|entry| entry.generation == *generation)
            });
        }
    }

    fn replace(&mut self, parent: NodeId, edges: VecDeque<(usize, NodeId)>) {
        if edges.is_empty() {
            if self.remaining.remove(&parent).is_some() {
                self.compact();
            }
        } else if let Some(entry) = self.remaining.get_mut(&parent) {
            entry.edges = edges;
        } else {
            self.generation += 1;
            self.order.push_back((parent, self.generation));
            self.remaining.insert(
                parent,
                DeferredChildren {
                    generation: self.generation,
                    edges,
                },
            );
            self.compact();
        }
    }

    fn next(&mut self, available: bool) -> Option<(NodeId, usize, NodeId)> {
        while let Some(&(parent, generation)) = self.order.front() {
            if let Some(entry) = self.remaining.get_mut(&parent)
                && entry.generation == generation
            {
                if !available {
                    return None;
                }
                let (rank, child) = entry.edges.pop_front().unwrap();
                if entry.edges.is_empty() {
                    self.remaining.remove(&parent);
                    self.order.pop_front();
                    self.compact();
                }
                return Some((parent, rank, child));
            }
            self.order.pop_front();
        }
        None
    }
}

impl Accessibility {
    fn prioritize(
        &mut self,
        pass: &mut ProjectionPass<'_>,
        work: &mut ProjectionWork,
        limited: bool,
        snapshot: bool,
    ) {
        let tree = pass.tree;
        let scope = pass.scope;
        let queue = &mut work.queue;
        // A Full on an unmaterialized descendant is a discovery request, never a
        // second route around the budget. Resume at its first visible ancestor.
        if limited {
            let mut index = 0;
            while index < queue.pending.len() {
                let id = queue.pending[index];
                if self.nodes.contains_key(&id) || scope.openings.contains_key(&id) {
                    index += 1;
                    continue;
                }
                queue.pending.swap_remove(index);
                queue.full.remove(&id);
                self.scheduler.retire(id);
                if live_node(tree, id) {
                    work.immediate.insert(id);
                } else if let Some(parent) = scope.parent(tree, id) {
                    if self.nodes.contains_key(&parent) {
                        queue.rebuild([parent]);
                    } else if !snapshot
                        && let Some(table) = pass.table_ancestor(parent)
                        && self.nodes.contains_key(&table)
                    {
                        // A deferred row can change an already exposed column count.
                        queue.rebuild([table]);
                    }
                }
            }
            if let Some(focus) = pass.value_focus
                && let Some(semantic) = pass.node(focus)
            {
                for target in link_targets(tree, focus, &semantic, None) {
                    if !self.nodes.contains_key(&target) && pass.flags(target).is_some() {
                        work.immediate.insert(target);
                        if self.nodes.contains_key(&focus) {
                            queue.rebuild([focus]);
                        }
                    }
                }
                work.immediate.insert(focus);
            }
            for layer in tree
                .layers()
                .paint_order()
                .filter(|l| scope.openings.contains_key(&l.root))
            {
                work.immediate.extend(layer.anchor);
            }
        }
        for id in self.demands.drain().chain(work.immediate.iter().copied()) {
            if !self.nodes.contains_key(&id) {
                queue.path(pass, &self.nodes, id);
            }
        }
    }

    pub(super) fn admit(
        &mut self,
        pass: &mut ProjectionPass<'_>,
        snapshot: bool,
        roots_changed: &mut bool,
        work: &mut ProjectionWork,
    ) {
        let tree = pass.tree;
        let scope = pass.scope;
        let limited = self.scope.is_some() && self.frame_node_budget.is_some();
        let mut left = self.frame_node_budget.map_or(usize::MAX, NonZeroUsize::get);
        if snapshot {
            self.deferred_frontier = Frontier::default();
        }

        self.prioritize(pass, work, limited, snapshot);
        let queue = &mut work.queue;
        loop {
            // Finish all urgent paths before spending another ordinary slot. An
            // admitted child either belongs to a prepared parent or extends an
            // already committed container at its recorded semantic rank.
            let (id, edge) = if let Some(id) = queue.pending.pop() {
                (id, None)
            } else {
                let Some((parent, rank, child)) =
                    self.deferred_frontier.next(!limited || left != 0)
                else {
                    break;
                };
                if queue.full.contains(&child) || self.nodes.contains_key(&child) {
                    continue;
                }
                (child, Some((parent, rank)))
            };
            let old = self.nodes.get(&id);
            let root = pass.presented_root(id);
            let next = root.and_then(|root| {
                let mut semantic = pass.semantics.node(id)?;
                semantic.flags = scope.project_flags(id, semantic.flags)?;
                let exposure = pass.exposure(old, id, semantic.flags, root)?;
                Some((semantic, exposure))
            });
            if let Some((parent, rank)) = edge {
                if scope.parent(tree, id) != Some(parent) || next.is_none() {
                    self.scheduler.retire(id);
                    queue.rebuild([parent]);
                    queue.rebuild(self.published_table_ancestor(parent));
                    continue;
                }
                left = left.saturating_sub(1);
                queue.full.insert(id);
                // Position changes need not move the layout box. Recheck grouping
                // once at completion even if no geometry change was recorded.
                if !self.deferred_frontier.remaining.contains_key(&parent)
                    && self
                        .nodes
                        .get(&parent)
                        .is_some_and(|n| n.shell.role() == Role::Grid)
                    && next
                        .as_ref()
                        .is_some_and(|(s, _)| s.role == SemanticsRole::GridCell)
                {
                    queue.rebuild([parent]);
                } else if !queue.full.contains(&parent) {
                    work.extensions.push((parent, rank, id));
                }
            }
            let address = next.as_ref().map(|(sem, exposure)| (*exposure, sem.flags));
            pass.admitted.insert(id, address.map(|(e, f)| (e.id, f)));
            let rotated = old.is_some_and(|old| Some(old.exposure) != address.map(|(e, _)| e));
            let changed =
                old.map_or(F::empty(), |n| n.flags) ^ address.map_or(F::empty(), |(_, f)| f);
            let old_parent = old.and_then(|n| n.parent);
            let parent = address.and_then(|_| scope.parent(tree, id));
            if scope.openings.contains_key(&id) && (rotated || old_parent != parent) {
                *roots_changed = true;
            }
            if rotated
                || old_parent != parent
                    && (old.is_some() || !limited || scope.openings.contains_key(&id))
            {
                queue.rebuild(old_parent);
                if let Some(parent) = parent {
                    queue.path(pass, &self.nodes, parent);
                }
            }
            if let Some(users) = self.link_users.get(&id) {
                if old.is_none() && next.is_some() && limited {
                    // Realized pins and reveal actions must be current before focus resolves.
                    for &user in users {
                        if pass
                            .windows
                            .get(user)
                            .is_some_and(|window| window.slot(id).is_some())
                        {
                            queue.rebuild([user]);
                        } else {
                            self.retry_links.insert(user);
                        }
                    }
                } else if rotated
                    || old.is_some() != next.is_some()
                    || changed.intersects(F::SECRET | F::DISABLED | F::AGENT_HIDDEN)
                {
                    queue.rebuild(users.iter().copied());
                }
            }
            let children: Vec<_> = if next.is_some() {
                scope
                    .children(tree, id, pass.windows)
                    .filter(|&child| {
                        // Ordinary child edges inherit the already checked membership.
                        // Submenus have their own opening and membership boundary.
                        if !scope.openings.contains_key(&child) {
                            pass.membership.insert(child, root);
                        }
                        scope
                            .project_flags(child, pass.semantics.flags(child))
                            .is_some()
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let semantic = next.as_ref().map(|(s, _)| s);
            // A queued row was already counted when its container was scanned.
            if !snapshot && edge.is_none() {
                let old_columns = old
                    .filter(|n| n.shell.role() == Role::Row)
                    .and_then(|n| n.shell.size_of_set());
                let columns = semantic
                    .filter(|s| s.role == SemanticsRole::Row)
                    .and_then(|s| s.size_of_set);
                let boundary = |r| table_like(r) || r == Role::Row;
                // Rows contribute to metadata before their edges are committed. In
                // particular, both published and candidate lists can now be empty.
                if self.deferred_frontier.lost_edges(id, &children)
                    || old_columns != columns
                    || old.is_some_and(|n| boundary(n.shell.role()))
                        != semantic.is_some_and(|s| boundary(role(s, false)))
                    || old.is_some_and(|n| n.children != children || old_parent != parent)
                {
                    queue.rebuild(old_parent.and_then(|p| self.published_table_ancestor(p)));
                    queue.rebuild(
                        parent
                            .and_then(|p| pass.table_ancestor(p))
                            .filter(|p| self.nodes.contains_key(p)),
                    );
                }
            }
            if let Some(old) = old
                && !old.children.is_empty()
                && old.children != children
            {
                let projected = (children.len().min(old.children.len()) > INLINE_CHILD_LIMIT)
                    .then(|| children.iter().copied().collect::<FxHashSet<_>>());
                queue.rebuild(old.children.iter().copied().filter(|child| {
                    !projected
                        .as_ref()
                        .map_or_else(|| children.contains(child), |set| set.contains(child))
                }));
            }
            let Some((semantic, exposure)) = next else {
                self.deferred_frontier.replace(id, VecDeque::new());
                work.retired.push(id);
                continue;
            };
            let virtual_row = pass
                .windows
                .slot(tree, id)
                .map(|(_, item)| (item.id, !item.overscan));
            let prior_row = old.and_then(|old| old.virtual_row);
            if prior_row != virtual_row {
                queue.rebuild(
                    prior_row
                        .into_iter()
                        .chain(virtual_row)
                        .flat_map(|(item, _)| self.virtual_live_users.get(&item))
                        .flatten()
                        .copied(),
                );
            }
            let inherited = A::SHOW_CONTEXT_MENU | A::SCROLL_INTO_VIEW | A::SET_SCROLL_OFFSET;
            let cascade = snapshot
                || changed.intersects(INHERITED_FLAGS)
                || old.is_some_and(|old| {
                    (old.actions ^ semantic.actions).intersects(inherited)
                        || old.exposure.identity.opening != exposure.identity.opening
                        || old.exposure.logical != exposure.logical
                        || old.virtual_row != virtual_row
                        || old.parent != parent
                });
            // Inspect the full candidate set before filtering to committed edges.
            let flow_grid = role(&semantic, false) == Role::Grid
                && !children.is_empty()
                && pass.windows.get(id).is_none()
                && children.iter().all(|&cell| {
                    pass.semantics
                        .node(cell)
                        .is_some_and(|s| s.role == SemanticsRole::GridCell)
                        && tree
                            .style(cell)
                            .is_some_and(|s| s.position != fret_core::layout::Position::Absolute)
                });
            let composite = flow_grid
                || pass
                    .windows
                    .enclosing(tree, id)
                    .is_some_and(|w| w.children(id).is_some());
            let urgent = scope.modals.contains(&id) || semantic.role == SemanticsRole::Menu;
            let mut missing = VecDeque::new();
            for (rank, &child) in children.iter().enumerate() {
                if let Some(published) = self.nodes.get(&child) {
                    if cascade || published.parent != Some(id) {
                        queue.rebuild([child]);
                    }
                } else if !queue.full.contains(&child) {
                    if !limited || urgent || live_node(tree, child) {
                        queue.rebuild([child]);
                    } else if composite {
                        // An indivisible composite can overrun, but cannot leave
                        // ordinary slots available after exhausting the budget.
                        left = left.saturating_sub(1);
                        queue.rebuild([child]);
                    } else {
                        missing.push_back((rank, child));
                    }
                }
            }
            self.deferred_frontier.replace(id, missing);
            work.prepared.push(Prepared {
                id,
                semantic,
                exposure,
                children,
                flow_grid,
                virtual_row,
            });
        }
        // Emission resolves every prepared shell against the complete admission map.
        self.retry_links.retain(|id| !queue.full.contains(id));
    }

    pub(super) fn commit_extensions(
        &mut self,
        pass: &ProjectionPass<'_>,
        work: &mut ProjectionWork,
        output: &mut Nodes,
    ) {
        // Withdraw all old addresses before installing any replacements. A virtual
        // item may move from one retained slot to another in the same update.
        for id in work
            .prepared
            .iter()
            .map(|p| p.id)
            .chain(work.retired.iter().copied())
        {
            let address = pass.admitted[&id];
            self.scheduler.published(id);
            if let Some(old) = self.nodes.get(&id) {
                if address.map(|(id, _)| id) != Some(old.exposure.id) {
                    self.addressed.remove(&old.exposure.id);
                }
                for action in &old.virtual_actions {
                    self.virtual_targets.remove(action);
                }
            }
        }
        for id in work.retired.drain(..) {
            if let Some(old) = self.nodes.remove(&id) {
                Self::track_links(&mut self.link_users, id, &old.links, &[]);
                self.track_virtual_live(id, old.virtual_live, None);
            }
            self.scheduler.retire(id);
        }
        // Only the new edges require semantic work. AccessKit takes an owned,
        // complete child list, so copy that list once per changed container.
        for batch in work.extensions.chunk_by(|a, b| a.0 == b.0) {
            let parent = batch[0].0;
            if work.queue.full.contains(&parent) {
                continue;
            }
            let old = self.nodes.get_mut(&parent).unwrap();
            let mut inline = Vec::new();
            let ids = if let Some((_, ids)) = &mut old.contents {
                ids
            } else {
                inline.extend_from_slice(old.shell.children());
                &mut inline
            };
            for &(_, rank, child) in batch {
                let (exposure, _) = pass.admitted[&child].unwrap();
                old.children.insert(rank, child);
                ids.insert(rank, exposure);
            }
            if let Some((contents, ids)) = &old.contents {
                let mut group = Node::new(Role::GenericContainer);
                group.set_children(ids.clone());
                output.push((*contents, group));
                continue;
            }
            let scroll = pass.tree.node_scrolls(parent);
            if !old.exposure.custom && (scroll || old.children.len() > INLINE_CHILD_LIMIT) {
                let contents = synthetic_id(&mut self.next_synthetic);
                let mut group = Node::new(Role::GenericContainer);
                group.set_children(inline.clone());
                output.push((contents, group));
                old.contents = Some((contents, inline));
                if scroll {
                    let id = synthetic_id(&mut self.next_synthetic);
                    let mut wrapper = Node::new(Role::GenericContainer);
                    wrapper.set_children([contents]);
                    wrapper.set_transform(content_transform(pass.tree, parent));
                    output.push((id, wrapper.clone()));
                    old.scroll = Some((id, wrapper));
                    old.shell.set_children([id]);
                } else {
                    old.shell.set_children([contents]);
                }
            } else {
                old.shell.set_children(inline);
            }
            work.extended_shells.insert(parent);
        }
    }
}

fn live_node(tree: &UiTree, id: NodeId) -> bool {
    tree.control_semantics(id)
        .and_then(|c| c.live)
        .or_else(|| tree.authored_semantics(id).and_then(|s| s.live))
        .is_some_and(|live| live != LiveRegion::Off)
}

#[test]
fn frontier_requeues_at_the_tail_and_bounds_stale_tickets() {
    use fret_core::{NodeKind, NodeStyle};
    let mut tree = UiTree::new();
    let [a, b, c, child] = std::array::from_fn(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    let mut frontier = Frontier::default();
    for parent in [a, b, c] {
        frontier.replace(parent, [(0, child)].into());
    }
    for _ in 0..100 {
        frontier.replace(b, VecDeque::new());
        frontier.replace(b, [(0, child)].into());
        assert!(frontier.order.len() <= 16);
    }
    frontier.replace(a, [(1, child)].into());
    for parent in [a, c, b] {
        assert_eq!(frontier.next(true).unwrap().0, parent);
    }
    assert_eq!(frontier.next(true), None);
}
