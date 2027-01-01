use super::*;
use crate::fixtures::spawn_input;
use fret_a11y::{
    VirtualItem, VirtualViewport,
    accesskit::{Node, Role, Uuid},
};
use fret_core::{
    DirtyFlags, Rect,
    behaviors::{Layer, LayerKind, OpenPresentation},
    layout::Overflow,
    semantics::{A11yLagged, SemanticsNode, SemanticsRole as R},
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::num::NonZeroUsize;

// Check the raw graph before handing it to AccessKit. A consumer can otherwise
// discard an unreachable node or panic while dereferencing a broken relation.
#[derive(Default)]
struct Graph {
    nodes: FxHashMap<AccessId, Node>,
    focus: Option<AccessId>,
    retired: FxHashSet<AccessId>,
}
impl Graph {
    fn apply(&mut self, bridge: &Accessibility, update: &TreeUpdate) {
        let mut changed = FxHashSet::default();
        if let Some(info) = &update.tree {
            assert_eq!(info.root, ROOT);
            self.retired
                .extend(self.nodes.keys().copied().filter(|&id| id != ROOT));
            self.nodes.clear();
        }
        for (id, node) in &update.nodes {
            assert!(changed.insert(*id), "duplicate {id:?}");
            self.nodes.insert(*id, node.clone());
        }
        let mut seen = FxHashSet::default();
        let mut pending = vec![ROOT];
        while let Some(id) = pending.pop() {
            assert!(seen.insert(id), "multiple parents or cycle at {id:?}");
            pending.extend_from_slice(self.nodes[&id].children());
        }
        assert!(changed.is_subset(&seen), "unreachable emission");
        assert!(seen.contains(&update.focus));
        self.focus = Some(update.focus);
        self.nodes.retain(|&id, _| {
            if !seen.contains(&id) {
                self.retired.insert(id);
                return false;
            }
            true
        });
        for id in &self.retired {
            assert_eq!(
                bridge.published_node(update.tree_id, *id),
                None,
                "stale {id:?}"
            );
        }
        for (&id, node) in &self.nodes {
            if let Some(owner) = bridge.published_node(update.tree_id, id)
                && node.role() != Role::TextRun
            {
                assert_eq!(bridge.published_id(owner), Some(id));
            }
            for target in node
                .labelled_by()
                .iter()
                .chain(node.controls())
                .chain(node.described_by())
                .chain(node.owns())
                .copied()
                .chain(node.active_descendant())
                .chain(node.member_of())
                .chain(node.error_message())
                .chain(node.next_on_line())
                .chain(node.previous_on_line())
            {
                assert_ne!(target, id);
                assert!(seen.contains(&target), "dangling {id:?} -> {target:?}");
            }
            if let Some(selection) = node.text_selection() {
                for end in [selection.anchor, selection.focus] {
                    let run = &self.nodes[&end.node];
                    assert_eq!(run.role(), Role::TextRun);
                    assert!(end.character_index <= run.character_lengths().len());
                    assert!(node.children().contains(&end.node));
                }
            }
        }
    }

    fn compare(&self, projection: &Projection, tree: &mut UiTree, root: NodeId) {
        let mut fresh = Projection::new(projection.target.tree_id);
        let mut expected = Self::default();
        for update in fresh.updates(tree, root) {
            if update.tree_id == fresh.target.tree_id {
                expected.apply(&fresh.bridge, &update);
            }
        }
        let mut ids = FxHashMap::default();
        let mut pending = vec![(ROOT, ROOT)];
        while let Some((a, b)) = pending.pop() {
            assert!(ids.insert(a, b).is_none());
            assert_eq!(
                fresh.bridge.published_node(fresh.target.tree_id, a),
                projection
                    .bridge
                    .published_node(projection.target.tree_id, b)
            );
            let (a, b) = (&expected.nodes[&a], &self.nodes[&b]);
            assert_eq!(a.children().len(), b.children().len(), "{a:?} vs {b:?}");
            pending.extend(
                a.children()
                    .iter()
                    .copied()
                    .zip(b.children().iter().copied()),
            );
        }
        assert_eq!(self.focus, expected.focus.map(|id| ids[&id]));
        for (id, mut node) in expected.nodes {
            macro_rules! list { ($($read:ident => $set:ident),*) => {$(
                if !node.$read().is_empty() {node.$set(node.$read().iter().map(|id|ids[id]).collect::<Vec<_>>());}
            )*} }
            macro_rules! single { ($($read:ident => $set:ident),*) => {$(
                if let Some(id) = node.$read() {node.$set(ids[&id]);}
            )*} }
            list!(children=>set_children, labelled_by=>set_labelled_by, described_by=>set_described_by, controls=>set_controls, owns=>set_owns);
            single!(active_descendant=>set_active_descendant,member_of=>set_member_of,error_message=>set_error_message,next_on_line=>set_next_on_line,previous_on_line=>set_previous_on_line);
            if let Some(&mut_selection) = node.text_selection() {
                let mut selection = mut_selection;
                selection.anchor.node = ids[&selection.anchor.node];
                selection.focus.node = ids[&selection.focus.node];
                node.set_text_selection(selection);
            }
            assert_eq!(self.nodes[&ids[&id]], node, "different payload at {id:?}");
        }
    }
}

struct Replay {
    projection: Projection,
    graph: Graph,
    consumer: Option<Tree>,
}
impl Replay {
    fn new(budget: usize) -> Self {
        let mut projection = Projection::new(TreeId::ROOT);
        projection
            .bridge
            .set_frame_node_budget(NonZeroUsize::new(budget));
        Self {
            projection,
            graph: Graph::default(),
            consumer: None,
        }
    }
    fn tick(&mut self, tree: &mut UiTree, root: NodeId) {
        for update in self.projection.updates(tree, root) {
            self.graph.apply(&self.projection.bridge, &update);
            if let Some(consumer) = &mut self.consumer {
                replay(consumer, update);
            } else {
                self.consumer = Some(Tree::new(update, true));
            }
        }
    }
    fn settle(&mut self, tree: &mut UiTree, root: NodeId) {
        for _ in 0..1024 {
            if !self.projection.bridge.has_pending_projection() {
                assert!(self.projection.updates(tree, root).is_empty());
                self.graph.compare(&self.projection, tree, root);
                return;
            }
            self.tick(tree, root);
        }
        panic!("projection never converged");
    }
}
fn semantics(tree: &mut UiTree, id: NodeId, node: SemanticsNode) {
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(node))
        .unwrap();
}
fn linked(target: NodeId) -> SemanticsNode {
    SemanticsNode::new(R::ComboBox).with(|s| {
        s.labelled_by = Some(target);
        s.described_by = Some(target);
        s.controls.push(target);
        s.owns.push(target);
        s.row_parent = Some(target);
        s.set_column_header_targets([target]);
        s.active_descendant = Some(target);
        s.properties_mut().error_message = Some(target);
    })
}

#[test]
fn delayed_links_resolve_on_the_following_tick_and_demands_close_the_path() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut state = Replay::new(1);
    state.tick(&mut tree, root);
    let source = box_node(&mut tree, Some(root));
    let target = box_node(&mut tree, Some(root));
    semantics(&mut tree, source, linked(target));
    state.tick(&mut tree, root);
    let id = state.projection.id(source);
    assert!(state.graph.nodes[&id].controls().is_empty());
    assert_eq!(state.projection.bridge.published_id(target), None);
    state.tick(&mut tree, root);
    assert!(state.projection.bridge.has_pending_projection());
    assert!(state.graph.nodes[&id].controls().is_empty());
    state.tick(&mut tree, root);
    assert_eq!(
        state.graph.nodes[&id].controls(),
        [state.projection.id(target)]
    );
    for _ in 0..4 {
        box_node(&mut tree, Some(root));
    }
    let a = box_node(&mut tree, Some(root));
    let b = box_node(&mut tree, Some(a));
    let c = box_node(&mut tree, Some(b));
    state.projection.bridge.ensure_node_projected(c);
    state.tick(&mut tree, root);
    for id in [a, b, c] {
        state.projection.id(id);
    }
    state.settle(&mut tree, root);
    state.projection.bridge.ensure_node_projected(c);
    state.projection.bridge.reset();
    assert_eq!(
        state.projection.bridge.frame_node_budget(),
        NonZeroUsize::new(1)
    );
    assert!(!state.projection.bridge.has_pending_projection());
}

#[test]
fn wide_fifo_charges_at_admission_and_declined_factories_make_no_progress() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut state = Replay::new(8);
    state.tick(&mut tree, root);
    let ids: Vec<_> = (0..2000).map(|_| box_node(&mut tree, Some(root))).collect();
    for count in (8..=2000).step_by(8) {
        let p = &mut state.projection;
        let mut declined = false;
        p.bridge
            .update_if_active(&tree, root, &mut p.text, p.target, |_| declined = true);
        assert!(declined);
        assert_eq!(p.bridge.published_id(ids[count - 8]), None);
        state.tick(&mut tree, root);
        state.projection.id(ids[count - 1]);
        if count < 2000 {
            assert_eq!(state.projection.bridge.published_id(ids[count]), None);
        }
    }
    assert!(!state.projection.bridge.has_pending_projection());
    state.settle(&mut tree, root);
}

#[test]
fn virtual_branches_and_pinned_stubs_commit_together() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut state = Replay::new(1);
    state.tick(&mut tree, root);
    let list = box_node(&mut tree, Some(root));
    let branch = box_node(&mut tree, Some(list));
    let item = box_node(&mut tree, Some(branch));
    state.projection.bridge.set_virtual_viewport(
        &tree,
        VirtualViewport::new(list, 100, 0..2)
            .with_focused_item(Some((90, VirtualItem::new("pin", None)))),
        |i| Some(VirtualItem::new(i.to_string(), (i == 0).then_some(item))),
    );
    state.tick(&mut tree, root);
    let list_id = state.projection.id(list);
    assert!(state.graph.nodes[&list_id].active_descendant().is_some());
    state.projection.id(item);
    state.projection.id(branch);
    assert!(!state.projection.bridge.has_pending_projection());
    state.projection.bridge.clear_virtual_viewport(list);
    state.tick(&mut tree, root);
    state.settle(&mut tree, root);
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn pick(&mut self, len: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % len as u64) as usize
    }
}

fn interrupted_graft(tree: &mut UiTree, root: NodeId, budget: usize) {
    let mut p = Projection::new(TreeId(Uuid::from_u128(budget as u128)));
    p.bridge.set_frame_node_budget(NonZeroUsize::new(budget));
    let mut window = Graph::default();
    let mut graft = Graph::default();
    let mut first = None;
    p.bridge
        .update_if_active(tree, root, &mut p.text, p.target, |produce| {
            if first.is_none() {
                first = Some(produce());
            }
        });
    window.apply(&p.bridge, &first.unwrap());
    assert!(p.bridge.published_id(root).is_none());
    let updates = p.updates(tree, root);
    assert_eq!(updates.len(), 3);
    for update in updates {
        if update.tree_id == TreeId::ROOT {
            window.apply(&p.bridge, &update);
        } else {
            graft.apply(&p.bridge, &update);
        }
    }
    assert!(!p.bridge.has_pending_projection());
    graft.compare(&p, tree, root);
}

#[test]
fn stateful_budgeted_projection_matches_fresh_after_each_mutation_sequence() {
    for budget in [1, 8, 32, 128] {
        let mut random = SplitMix64(0x7465_7374_6162_6c65 ^ budget as u64);
        let mut tree = UiTree::new();
        let root = box_node(&mut tree, None);
        let wide = box_node(&mut tree, Some(root));
        for _ in 0..32 {
            box_node(&mut tree, Some(wide));
        }
        let mut pool: Vec<_> = (0..12).map(|_| box_node(&mut tree, Some(root))).collect();
        let mut state = Replay::new(budget);
        state.tick(&mut tree, root);
        assert!(!state.projection.bridge.has_pending_projection());
        state.graph.compare(&state.projection, &mut tree, root);
        for round in 0..4 {
            let extra = box_node(&mut tree, Some(wide));
            state.tick(&mut tree, root);
            let next = box_node(&mut tree, Some(wide));
            state.tick(&mut tree, root);
            let contents = state.graph.nodes[&state.projection.id(wide)].children()[0];
            assert_eq!(state.graph.nodes[&contents].children().len(), 34);
            assert!(tree.remove_subtree(extra));
            state.tick(&mut tree, root);
            assert!(tree.remove_subtree(next));
            state.tick(&mut tree, root);
            assert_eq!(
                state.graph.nodes[&state.projection.id(wide)]
                    .children()
                    .len(),
                32
            );
            let branch = box_node(&mut tree, Some(root));
            let slots: Vec<_> = (0..(budget * 2 + 12))
                .map(|_| box_node(&mut tree, Some(branch)))
                .collect();
            let last = slots[slots.len() - 1];
            let target = spawn_input(&mut tree, last, "caret");
            let label = slots[slots.len() - 2];
            semantics(&mut tree, target, linked(label));
            state.tick(&mut tree, root);
            assert!(state.projection.bridge.published_id(target).is_none());
            assert!(tree.set_focus_in(root, target));
            state.tick(&mut tree, root);
            assert_eq!(state.graph.focus, Some(state.projection.id(target)));
            state.projection.id(label);
            let grid = box_node(&mut tree, Some(branch));
            semantics(&mut tree, grid, SemanticsNode::new(R::Grid));
            let mut cells: Vec<_> = (0..6)
                .map(|_| {
                    let cell = box_node(&mut tree, Some(grid));
                    semantics(&mut tree, cell, SemanticsNode::new(R::GridCell));
                    cell
                })
                .collect();
            tree.node_mut(grid)
                .unwrap()
                .edit_style(|s| s.overflow_y = Overflow::Scroll)
                .unwrap();
            state.projection.bridge.ensure_node_projected(grid);
            state.tick(&mut tree, root);
            for &cell in &cells {
                state.projection.id(cell);
            }
            let mut ops: Vec<_> = (0..11).collect();
            while !ops.is_empty() {
                let op = ops.swap_remove(random.pick(ops.len()));
                let i = random.pick(pool.len());
                let slot = slots[random.pick(slots.len())];
                match op {
                    0 => {
                        assert!(tree.remove_subtree(pool[i]));
                        pool[i] = box_node(&mut tree, Some(root));
                    }
                    1 => {
                        let moved = pool[i];
                        state.projection.bridge.ensure_node_projected(moved);
                        state.tick(&mut tree, root);
                        let before = state.projection.id(moved);
                        let destination = box_node(&mut tree, Some(slot));
                        tree.append_child(destination, moved).unwrap();
                        state.tick(&mut tree, root);
                        assert_eq!(state.projection.id(moved), before);
                        assert!(
                            state.graph.nodes[&state.projection.id(destination)]
                                .children()
                                .contains(&before)
                        );
                    }
                    2 => {
                        let modal = box_node(&mut tree, None);
                        box_node(&mut tree, Some(modal));
                        tree.open_presentation(OpenPresentation::surface(
                            root,
                            Layer::new(modal, LayerKind::Modal),
                        ))
                        .unwrap();
                        state.tick(&mut tree, root);
                        assert_eq!(state.projection.bridge.published_id(root), None);
                        state.projection.id(modal);
                        assert!(tree.close_layer(modal));
                    }
                    3 => {
                        tree.retire_occupant(pool[i]).unwrap();
                    }
                    4 => {
                        tree.mark_dirty(root, DirtyFlags::A11Y);
                        let p = &mut state.projection;
                        let before = p.bridge.published_id(slot);
                        p.bridge
                            .update_if_active(&tree, root, &mut p.text, p.target, |_| {});
                        assert_eq!(p.bridge.published_id(slot), before);
                    }
                    5 => {
                        let mut cursor = tree.subscribe_a11y();
                        for _ in 0..65_537 {
                            tree.mark_dirty(grid, DirtyFlags::A11Y);
                        }
                        assert!(matches!(cursor.changes(&tree), Err(A11yLagged)));
                    }
                    6 => {
                        for overflow in [Overflow::Visible, Overflow::Scroll] {
                            tree.node_mut(grid)
                                .unwrap()
                                .edit_style(|s| s.overflow_y = overflow)
                                .unwrap();
                            state.tick(&mut tree, root);
                        }
                    }
                    7 => {
                        cells.rotate_left(1 + random.pick(5));
                        tree.reorder_children(grid, &cells).unwrap();
                        for (index, &cell) in cells.iter().enumerate() {
                            tree.node_mut(cell)
                                .unwrap()
                                .set_bounds(Rect::new(
                                    (index % 2) as f32 * 12.,
                                    (index / 2) as f32 * 12.,
                                    10.,
                                    10.,
                                ))
                                .unwrap();
                        }
                    }
                    8 => {
                        state.projection.bridge.ensure_node_projected(slot);
                    }
                    9 => {
                        interrupted_graft(&mut tree, root, budget);
                    }
                    _ => semantics(&mut tree, pool[i], linked(slot)),
                }
                state.tick(&mut tree, root);
                if op == 8 {
                    state.projection.id(slot);
                }
            }
            state.settle(&mut tree, root);
            for &node in &pool {
                tree.append_child(root, node).unwrap();
            }
            assert!(tree.remove_subtree(branch));
            state.tick(&mut tree, root);
            state.settle(&mut tree, root);
            eprintln!("verified budget {budget}, round {round}");
        }
    }
}

#[test]
fn geometry_and_deferred_edges_share_one_shell_and_unlimited_resumes_the_frontier() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut state = Replay::new(1);
    state.tick(&mut tree, root);
    for _ in 0..42 {
        box_node(&mut tree, Some(root));
    }
    for step in 1..=3 {
        tree.node_mut(root)
            .unwrap()
            .set_bounds(Rect::new(1., 2., 20. + step as f32, 4.))
            .unwrap();
        state.tick(&mut tree, root);
        let shell = &state.graph.nodes[&state.projection.id(root)];
        assert_eq!(shell.children().len(), step);
        assert_eq!(shell.bounds().unwrap().width(), 20. + step as f64);
    }
    state.projection.bridge.set_frame_node_budget(None);
    state.tick(&mut tree, root);
    assert!(!state.projection.bridge.has_pending_projection());
    state.settle(&mut tree, root);
}

#[test]
fn table_metadata_tracks_deferred_rows_without_crossing_nested_tables() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut state = Replay::new(1);
    state.tick(&mut tree, root);
    let table = box_node(&mut tree, Some(root));
    semantics(&mut tree, table, SemanticsNode::new(R::Table));
    let nested = box_node(&mut tree, Some(table));
    semantics(&mut tree, nested, SemanticsNode::new(R::Table));
    let unrelated = box_node(&mut tree, Some(nested));
    semantics(
        &mut tree,
        unrelated,
        SemanticsNode::new(R::Row).with(|s| s.size_of_set = Some(12)),
    );
    let group = box_node(&mut tree, Some(table));
    let row = box_node(&mut tree, Some(group));
    for count in [5, 7] {
        semantics(
            &mut tree,
            row,
            SemanticsNode::new(R::Row).with(|s| s.size_of_set = Some(count)),
        );
        state.tick(&mut tree, root);
        assert_eq!(state.projection.bridge.published_id(row), None);
        assert_eq!(
            state.graph.nodes[&state.projection.id(table)].column_count(),
            Some(count)
        );
    }
    state.settle(&mut tree, root);
}

#[test]
fn inactive_bridge_ignores_demands() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut bridge = Accessibility::default();
    bridge.ensure_node_projected(root);
    assert!(!bridge.has_pending_projection());
    bridge.set_active(true);
    bridge.ensure_node_projected(root);
    assert!(bridge.has_pending_projection());
    bridge.set_active(false);
    bridge.ensure_node_projected(root);
    assert!(!bridge.has_pending_projection());
}

#[test]
fn focused_link_user_resolves_a_deferred_label_without_an_extra_tick() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut state = Replay::new(1);
    state.tick(&mut tree, root);
    let source = spawn_input(&mut tree, root, "input");
    let label = box_node(&mut tree, Some(root));
    semantics(
        &mut tree,
        source,
        SemanticsNode::new(R::TextInput).with(|s| s.labelled_by = Some(label)),
    );
    state.tick(&mut tree, root);
    assert!(state.projection.bridge.published_id(label).is_none());
    assert!(tree.set_focus_in(root, source));
    state.tick(&mut tree, root);
    assert_eq!(
        state.graph.nodes[&state.projection.id(source)].labelled_by(),
        [state.projection.id(label)]
    );
    assert!(!state.projection.bridge.has_pending_projection());
    let p = &mut state.projection;
    p.bridge
        .update_if_active(&tree, root, &mut p.text, p.target, |_| {
            panic!("unexpected follow-up factory")
        });
    assert!(p.updates(&mut tree, root).is_empty());
}

#[test]
fn exact_value_intents_do_not_outlive_deferred_nodes() {
    use fret_a11y::{A11yFrame, A11yValueUpdate};
    use fret_core::semantics::SemanticsFlags as F;
    for policy in [A11yValueUpdate::Commit, A11yValueUpdate::Cancel] {
        for change in ["delete", "hide", "recycle", "reinsert"] {
            let mut tree = UiTree::new();
            let root = box_node(&mut tree, None);
            let mut p = Projection::new(TreeId::ROOT);
            p.bridge.set_frame_node_budget(NonZeroUsize::new(1));
            let mut consumer = Tree::new(p.update(&mut tree, root), true);
            let first = box_node(&mut tree, Some(root));
            let deferred = box_node(&mut tree, Some(root));
            let mut tick = |p: &mut Projection, tree: &UiTree, frame| {
                for update in p
                    .bridge
                    .update_with_dt(tree, root, &mut p.text, p.target, frame)
                {
                    replay(&mut consumer, update);
                }
                assert_eq!(p.bridge.next_update_after(), None, "{policy:?}, {change}");
            };
            let values = [(deferred, policy)];
            tick(&mut p, &tree, A11yFrame::default().with_values(&values));
            p.id(first);
            assert!(p.bridge.published_id(deferred).is_none());
            match change {
                "delete" | "reinsert" => assert!(tree.remove_subtree(deferred)),
                "hide" => semantics(
                    &mut tree,
                    deferred,
                    SemanticsNode::default().with(|s| s.flags = F::HIDDEN),
                ),
                "recycle" => {
                    tree.retire_occupant(deferred).unwrap();
                }
                _ => unreachable!(),
            }
            tick(&mut p, &tree, A11yFrame::default());
            assert!(!p.bridge.has_pending_projection());
            if change == "reinsert" {
                let replacement = box_node(&mut tree, Some(root));
                tick(&mut p, &tree, A11yFrame::default());
                p.id(replacement);
                assert!(!p.bridge.has_pending_projection());
            }
        }
    }
}

#[test]
fn losing_the_last_deferred_row_refreshes_enclosing_table_metadata() {
    use fret_core::semantics::SemanticsFlags as F;
    for (role, tree_grid) in [(R::Table, false), (R::Grid, false), (R::Grid, true)] {
        for change in ["delete", "hide", "move"] {
            let mut tree = UiTree::new();
            let root = box_node(&mut tree, None);
            let mut state = Replay::new(1);
            state.tick(&mut tree, root);
            let table = box_node(&mut tree, Some(root));
            semantics(
                &mut tree,
                table,
                SemanticsNode::new(role).with(|s| s.tree_grid = tree_grid),
            );
            let group = box_node(&mut tree, Some(table));
            let row = box_node(&mut tree, Some(group));
            let row_semantics = SemanticsNode::new(R::Row).with(|s| s.size_of_set = Some(7));
            semantics(&mut tree, row, row_semantics.clone());
            state.tick(&mut tree, root);
            let id = state.projection.id(table);
            assert_eq!(state.graph.nodes[&id].column_count(), Some(7));
            state.tick(&mut tree, root);
            state.projection.id(group);
            assert!(state.projection.bridge.published_id(row).is_none());
            match change {
                "delete" => assert!(tree.remove_subtree(row)),
                "hide" => semantics(&mut tree, row, row_semantics.with(|s| s.flags = F::HIDDEN)),
                "move" => tree.append_child(root, row).unwrap(),
                _ => unreachable!(),
            }
            state.tick(&mut tree, root);
            state.settle(&mut tree, root);
            assert_eq!(state.graph.nodes[&id].column_count(), None);
        }
    }
}

#[test]
fn deferred_cell_entering_flow_rebuilds_the_grid() {
    use fret_core::{layout::Position, semantics::A11yChange};
    for moved in [true, false] {
        let mut tree = UiTree::new();
        let root = box_node(&mut tree, None);
        let mut state = Replay::new(1);
        state.tick(&mut tree, root);
        let grid = box_node(&mut tree, Some(root));
        semantics(&mut tree, grid, SemanticsNode::new(R::Grid));
        let sibling = box_node(&mut tree, Some(grid));
        semantics(&mut tree, sibling, SemanticsNode::new(R::GridCell));
        let cell = box_node(&mut tree, Some(grid));
        semantics(&mut tree, cell, SemanticsNode::new(R::GridCell));
        let position = |tree: &mut UiTree, position| {
            tree.node_mut(cell)
                .unwrap()
                .edit_style(|s| s.position = position)
                .unwrap();
        };
        for (node, x) in [(sibling, 0.), (cell, 20.)] {
            tree.node_mut(node)
                .unwrap()
                .set_bounds(Rect::new(x, 0., 10., 10.))
                .unwrap();
        }
        position(&mut tree, Position::Absolute);
        state.tick(&mut tree, root);
        assert!(state.projection.bridge.published_id(cell).is_none());
        let mut cursor = tree.subscribe_a11y();
        position(&mut tree, Position::Relative);
        if moved {
            tree.node_mut(cell)
                .unwrap()
                .set_bounds(Rect::new(10., 0., 10., 10.))
                .unwrap();
            assert_eq!(
                cursor.pull(&tree).unwrap().collect::<Vec<_>>(),
                [(cell, A11yChange::Transform)]
            );
        }
        state.tick(&mut tree, root);
        if moved {
            assert!(!state.projection.bridge.has_pending_projection());
        }
        state.settle(&mut tree, root);
        assert_eq!(
            state.graph.nodes[&state.projection.id(grid)].row_count(),
            Some(1)
        );
    }
}
