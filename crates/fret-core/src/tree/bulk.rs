//! Stage one parent-first forest. Only the infallible publication phase owns slots.
use super::*;

#[derive(Debug)]
struct Entry<'a> {
    parent: Option<usize>,
    kind: &'a NodeKind,
    style: &'a NodeStyle,
    children: usize,
    foreground: bool,
    sticky: bool,
    focus_candidate: bool,
}

/// An unpublished forest of borrowed primitives. Dropping it leaves even the
/// allocator free list untouched. Ordinals never escape as speculative NodeIds.
#[doc(hidden)]
#[must_use]
#[derive(Debug)]
pub struct SubtreeBatch<'tree, 'a> {
    tree: &'tree mut UiTree,
    parent: NodeId,
    entries: Vec<Entry<'a>>,
    expected: usize,
    roots: usize,
    failed: bool,
}

impl UiTree {
    /// Stages exactly one template under a live parent, without mutating the tree.
    #[doc(hidden)]
    pub fn begin_subtree_batch<'a>(
        &mut self,
        parent: NodeId,
        expected_nodes: usize,
    ) -> Result<SubtreeBatch<'_, 'a>, TreeError> {
        self.links.get(parent).ok_or(TreeError::MissingNode)?;
        self.check_batch_size(expected_nodes)?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(expected_nodes)
            .map_err(|_| TreeError::InvalidChildOrder)?;
        Ok(SubtreeBatch {
            tree: self,
            parent,
            entries,
            expected: expected_nodes,
            roots: 0,
            failed: false,
        })
    }

    fn check_slot_layouts(slots: usize) -> Result<(), TreeError> {
        use std::alloc::Layout;
        let fits = StyleColumns::can_fit_slots(slots)
            && LayoutState::can_fit_slots(slots)
            && Layout::array::<(u64, NodeLinks)>(slots).is_ok()
            && Layout::array::<Rect>(slots).is_ok()
            && Layout::array::<(Dirty, u32)>(slots).is_ok()
            && Layout::array::<u64>(slots).is_ok()
            && Layout::array::<u32>(slots).is_ok()
            && Layout::array::<NodeId>(slots).is_ok();
        if !fits {
            return Err(TreeError::InvalidChildOrder);
        }
        Ok(())
    }

    fn check_batch_size(&self, count: usize) -> Result<(), TreeError> {
        // Slot zero is the sentinel. Queue indices also fit in u32.
        let slots = self
            .links
            .len()
            .checked_add(count)
            .and_then(|total| total.checked_add(1))
            .ok_or(TreeError::InvalidChildOrder)?;
        if slots > u32::MAX as usize {
            return Err(TreeError::InvalidChildOrder);
        }
        Self::check_slot_layouts(slots)
    }

    fn reserve_children(&mut self, parent: NodeId, additional: usize) {
        if additional != 0 {
            self.links[parent].note(Caps::CHILDREN);
            if let Some(entry) = self.child_lists.entry(parent) {
                let children = entry.or_default();
                if children.is_empty() {
                    children.reserve_exact(additional);
                } else {
                    children.reserve(additional);
                }
            }
        }
    }
}

impl<'a> SubtreeBatch<'_, 'a> {
    /// Returns a template ordinal. None attaches to the live parent. Other
    /// parents must be earlier ordinals, so cycles are impossible by construction.
    pub fn spawn_child(
        &mut self,
        parent: Option<usize>,
        kind: &'a NodeKind,
        style: &'a NodeStyle,
    ) -> Result<usize, TreeError> {
        let index = self.entries.len();
        if self.failed || index == self.expected || parent.is_some_and(|p| p >= index) {
            self.failed = true;
            return Err(TreeError::InvalidChildOrder);
        }
        if let Some(p) = parent {
            self.entries[p].children += 1;
        } else {
            self.roots += 1;
        }
        self.entries.push(Entry {
            parent,
            kind,
            style,
            children: 0,
            foreground: style.text_color != Color::BLACK,
            sticky: style.position == crate::layout::Position::Sticky,
            focus_candidate: style.focus_mode == FocusMode::All || style.autofocus,
        });
        Ok(index)
    }

    /// Publishes one forest and returns its generational IDs in staging order.
    pub fn commit(self) -> Result<Vec<NodeId>, TreeError> {
        self.commit_repeated(1)
    }

    /// Publishes independent copies in one topology change, returning row-major IDs.
    pub fn commit_repeated(self, copies: usize) -> Result<Vec<NodeId>, TreeError> {
        let Self {
            tree,
            parent,
            entries,
            expected,
            roots,
            failed,
        } = self;
        if failed || entries.len() != expected {
            return Err(TreeError::InvalidChildOrder);
        }
        let count = expected
            .checked_mul(copies)
            .ok_or(TreeError::InvalidChildOrder)?;
        tree.check_batch_size(count)?;
        if count == 0 {
            return Ok(Vec::new());
        }
        let payloads = entries
            .iter()
            .filter(|e| !matches!(e.kind, NodeKind::Box))
            .count()
            .checked_mul(copies)
            .ok_or(TreeError::InvalidChildOrder)?;
        let containers = entries
            .iter()
            .filter(|e| e.children != 0)
            .count()
            .checked_mul(copies)
            .and_then(|n| n.checked_add(1))
            .ok_or(TreeError::InvalidChildOrder)?;
        let root_children = roots
            .checked_mul(copies)
            .ok_or(TreeError::InvalidChildOrder)?;
        {
            use std::alloc::Layout;
            let total_payloads = tree
                .kinds
                .payloads
                .len()
                .checked_add(payloads)
                .ok_or(TreeError::InvalidChildOrder)?;
            let total_dirty = tree
                .dirty_queue
                .len()
                .checked_add(count)
                .ok_or(TreeError::InvalidChildOrder)?;
            let total_parent_children = tree
                .children(parent)
                .len()
                .checked_add(root_children)
                .ok_or(TreeError::InvalidChildOrder)?;
            let total_containers = tree
                .child_lists
                .len()
                .checked_add(containers)
                .ok_or(TreeError::InvalidChildOrder)?;
            let fits = total_payloads <= u32::MAX as usize
                && total_dirty <= u32::MAX as usize
                && Layout::array::<(NodeId, NodeKind)>(total_payloads).is_ok()
                && Layout::array::<NodeId>(total_dirty).is_ok()
                && Layout::array::<NodeId>(total_parent_children).is_ok()
                && Layout::array::<(NodeId, SmallVec<[NodeId; 4]>)>(total_containers).is_ok();
            if !fits {
                return Err(TreeError::InvalidChildOrder);
            }
        }
        let mut ids = Vec::new();
        ids.try_reserve_exact(count)
            .map_err(|_| TreeError::InvalidChildOrder)?;
        let slots = tree.len() + count + 1;
        tree.links.reserve(count);
        tree.styles.reserve_slots(slots);
        tree.dirty.reserve_slots(slots);
        tree.subtree_paint_rev.reserve_slots(slots);
        tree.dirty_queue.reserve(count);
        if payloads != 0 {
            tree.kinds.indices.reserve_slots(slots);
            if tree.kinds.payloads.is_empty() {
                tree.kinds.payloads.reserve_exact(payloads);
            } else {
                tree.kinds.payloads.reserve(payloads);
            }
        }
        tree.child_lists.reserve(containers);
        tree.reserve_children(parent, root_children);
        let observe = tree.observer().is_some();
        let parent_exiting = tree.is_exiting_snapshot(parent);
        let inherited = tree
            .pseudo_state(parent)
            .intersects(PseudoState::DISABLED | PseudoState::READ_ONLY);
        let groups = tree.flow_indices.contains_key(parent);
        let mut batch_typography = tree.begin_batch_typography(parent);
        for _ in 0..copies {
            let base = ids.len();
            for entry in &entries {
                let owner = entry.parent.map_or(parent, |p| ids[base + p]);
                let id = tree.allocate_node(Some(owner), entry.kind.clone(), entry.style.clone());
                ids.push(id);
                if entry.foreground && !parent_exiting {
                    tree.seed_display_foreground_batched(id, &mut batch_typography);
                }
                if batch_typography.depends_on_tokens() {
                    tree.refresh_typography_node(id, true);
                }
                if entry.sticky {
                    tree.sync_sticky_node(id);
                }
                if entry.focus_candidate {
                    tree.update_focus_candidate(id);
                }
                // Newly allocated nodes have no cached hit/ink bands. Only the
                // existing parent path needs a surface, paint or pointer invalidation.
                if tree.dirty[id].0.is_empty() {
                    tree.dirty[id].1 = tree.dirty_queue.len() as u32;
                    tree.dirty_queue.push(id);
                }
                tree.dirty[id].0 = Dirty::ALL;
                tree.mark_semantics(id);
                tree.invalidate_authored_direction(id);
                tree.layout.invalidate(id, Dirty::ALL);
                if observe {
                    tree.observe_invalidation(id, Dirty::ALL, InvalidationCause::Topology);
                }
                tree.reserve_children(id, entry.children);
                tree.child_lists[owner].push(id);
                if tree.styles.flags[id].z_index != 0 {
                    tree.update_child_z(owner, true);
                }
                if inherited {
                    tree.refresh_pseudo_sources(id);
                }
                if groups {
                    tree.on_item_group_child_appended(owner, id);
                }
            }
        }
        if batch_typography.seeded_foreground() {
            tree.dirty_visuals = true;
            tree.layout.dirty_all_surfaces();
        }
        tree.track_observation(|stats| stats.spawned += count);
        tree.children_changed([parent]);
        let paint_rev = tree.paint_mutation_rev;
        for &id in &ids {
            tree.subtree_paint_rev[id] = paint_rev;
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PointerButton, PointerId,
        behaviors::{Animation, Layer, LayerKind, OpenPresentation},
        input::{CaptureRequest, PointerCapture},
        layout::{LayoutPass, Length, ViewportMetrics},
        observe::SnapshotMode,
        paint::{PaintCache, extract_draw_list},
        text::TextLayoutCache,
    };
    use fret_render::DrawList;

    #[test]
    fn rejected_or_abandoned_forest_does_not_consume_a_generation() {
        let mut tree = UiTree::new();
        let style = NodeStyle::default();
        let root = tree.spawn(NodeKind::Box, style.clone());
        let old = tree
            .spawn_child(root, NodeKind::Box, style.clone())
            .unwrap();
        assert!(tree.remove_subtree(old));
        tree.clear_dirty();
        let cursor = tree.subscribe_a11y();
        let mut removals = tree.removal_cursor();
        let before = format!("{tree:?}");
        let text = NodeKind::Text("abandoned".into());
        for mode in 0..3 {
            let mut batch = tree.begin_subtree_batch(root, 2).unwrap();
            batch.spawn_child(None, &text, &style).unwrap();
            if mode == 0 {
                continue;
            }
            if mode == 1 {
                assert!(batch.spawn_child(Some(1), &text, &style).is_err());
                assert!(batch.spawn_child(Some(0), &text, &style).is_err());
            }
            assert!(batch.commit().is_err());
        }
        assert!(tree.begin_subtree_batch(old, 1).is_err());
        assert!(tree.begin_subtree_batch(root, usize::MAX).is_err());
        assert_eq!(before, format!("{tree:?}"));
        assert!(!cursor.has_pending(&tree));
        assert_eq!(tree.drain_removals(&mut removals).unwrap().count(), 0);
        let next = tree.spawn_child(root, text, style).unwrap();
        assert_eq!(slot_index(next), slot_index(old));
        assert_eq!(next.data().as_ffi(), old.data().as_ffi() + (2u64 << 32));
    }

    #[test]
    fn repeated_forest_matches_individual_children() {
        let mut batch_tree = UiTree::new();
        let mut reference = UiTree::new();
        let row = NodeStyle::default().with(|s| {
            s.width = Length::Px(120.0);
            s.height = Length::Px(32.0);
            s.text_color = Color::from_srgb8(25, 90, 140, 255);
            s.direction = LayoutDirection::Rtl;
            s.background = Color::WHITE;
        });
        let leaf = NodeStyle::default().with(|s| s.z_index = 2);
        let text = NodeKind::Text("hello".into());
        let root = batch_tree.spawn(NodeKind::Box, NodeStyle::default());
        assert_eq!(reference.spawn(NodeKind::Box, NodeStyle::default()), root);
        for tree in [&mut batch_tree, &mut reference] {
            tree.set_pseudo_state(root, PseudoState::READ_ONLY, true);
            tree.clear_dirty();
        }
        let cursor = batch_tree.subscribe_a11y();
        let revision = batch_tree.paint_order_revision();
        let mut batch = batch_tree.begin_subtree_batch(root, 2).unwrap();
        let parent = batch.spawn_child(None, &NodeKind::Box, &row).unwrap();
        batch.spawn_child(Some(parent), &text, &leaf).unwrap();
        let ids = batch.commit_repeated(6).unwrap();
        assert_eq!(batch_tree.paint_order_revision(), revision + 1);
        assert!(cursor.has_pending(&batch_tree));
        for pair in ids.as_chunks::<2>().0 {
            let p = reference.spawn(NodeKind::Box, NodeStyle::default());
            reference.set_style(p, row.clone()).unwrap();
            reference.append_child(root, p).unwrap();
            let child = reference.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
            reference.set_style(child, leaf.clone()).unwrap();
            reference.set_text(child, "hello").unwrap();
            reference.append_child(p, child).unwrap();
            assert_eq!(*pair, [p, child]);
        }
        let render = |tree: &mut UiTree| {
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(font_test_data::AHEM);
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([240., 240.])).with_text(&mut cache, 1.),
            );
            let mut draw = DrawList::new();
            extract_draw_list(
                tree,
                root,
                &mut cache,
                &mut PaintCache::new(),
                1.,
                &mut draw,
            );
            draw
        };
        let a = render(&mut batch_tree);
        let b = render(&mut reference);
        assert!(!a.glyphs().is_empty());
        assert_eq!(a.commands(), b.commands());
        assert_eq!(a.glyphs(), b.glyphs());
        assert_eq!(
            batch_tree.snapshot(SnapshotMode::Public).fingerprint(),
            reference.snapshot(SnapshotMode::Public).fingerprint()
        );
        for id in ids {
            assert_eq!(batch_tree.children(id), reference.children(id));
            assert_eq!(batch_tree.bounds(id), reference.bounds(id));
            assert_eq!(
                batch_tree.resolved_layout_direction(id),
                reference.resolved_layout_direction(id)
            );
            assert_eq!(
                batch_tree.node_typography_slots(id),
                reference.node_typography_slots(id)
            );
            assert_eq!(batch_tree.pseudo_state(id), reference.pseudo_state(id));
            assert_eq!(
                batch_tree.semantics_projection().flags(id),
                reference.semantics_projection().flags(id)
            );
            let point = reference.center(id);
            assert_eq!(
                batch_tree.hit_test(root, point),
                reference.hit_test(root, point)
            );
        }
    }

    #[test]
    fn batched_authored_tree_keeps_heap_and_warm_layout_budgets() {
        use crate::layout::{EdgeInsets, FlexDirection};
        use allocation_counter::measure;
        let mut fixture = None;
        let authored = measure(|| {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| s.flex_direction = FlexDirection::Column),
            );
            let row = NodeStyle::default();
            let cell = NodeStyle::default().with(|s| {
                s.width = Length::Px(24.);
                s.height = Length::Px(16.);
                s.padding = EdgeInsets::all(Length::Px(2.));
                s.background = Color::WHITE;
            });
            let mut batch = tree.begin_subtree_batch(root, 101).unwrap();
            batch.spawn_child(None, &NodeKind::Box, &row).unwrap();
            for _ in 0..100 {
                batch.spawn_child(Some(0), &NodeKind::Box, &cell).unwrap();
            }
            batch.commit_repeated(99).unwrap();
            tree.clear_dirty();
            fixture = Some((tree, root));
        });
        let (mut tree, root) = fixture.unwrap();
        assert_eq!(tree.len(), 10_000);
        let viewport = ViewportMetrics::new([2400., 1600.]);
        let layout = measure(|| {
            tree.layout(LayoutPass::new(viewport));
            tree.clear_dirty();
        });
        assert!(tree.bounds(root).is_some_and(|bounds| bounds.height > 0.));
        let live = authored.bytes_current + layout.bytes_current;
        if cfg!(target_pointer_width = "64") {
            assert!(authored.bytes_current <= 8_350_000, "{authored:?}");
            assert!(live <= 8_600_000, "{live}");
        }
        let steady = measure(|| tree.layout(LayoutPass::new(viewport)));
        assert_eq!(steady.count_total, 0);
        let teardown = measure(|| drop(tree));
        assert_eq!(live + steady.bytes_current + teardown.bytes_current, 0);
        assert_eq!(
            authored.count_current
                + layout.count_current
                + steady.count_current
                + teardown.count_current,
            0
        );
    }

    #[test]
    fn observers_receive_each_new_node_and_one_parent_change() {
        use crate::observe::{CoreFrameStats, UiObserver};
        use std::sync::Mutex;
        #[derive(Default)]
        struct Changes(Mutex<Vec<NodeId>>);
        impl UiObserver for Changes {
            fn on_frame(&self, _: CoreFrameStats) {}
            fn on_invalidation(&self, id: NodeId, _: DirtyFlags, cause: InvalidationCause) {
                if cause == InvalidationCause::Topology {
                    self.0.lock().unwrap().push(id);
                }
            }
        }
        let mut tree = UiTree::new();
        let style = NodeStyle::default();
        let root = tree.spawn(NodeKind::Box, style.clone());
        let changes = Arc::new(Changes::default());
        tree.set_observer(Some(changes.clone()));
        let mut batch = tree.begin_subtree_batch(root, 2).unwrap();
        batch.spawn_child(None, &NodeKind::Box, &style).unwrap();
        batch.spawn_child(Some(0), &NodeKind::Box, &style).unwrap();
        let mut expected = batch.commit_repeated(64).unwrap();
        expected.push(root);
        tree.flush_observer_invalidations();
        assert_eq!(*changes.0.lock().unwrap(), expected);
    }

    #[test]
    fn retirement_rechecks_host_relationships_and_reuses_slots() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let popup = tree.spawn(NodeKind::Box, NodeStyle::default());
        let style = NodeStyle::default().with(|s| s.focus_mode = FocusMode::All);
        let mut cursor = tree.removal_cursor();
        let mut previous = Vec::new();
        for _ in 0..16 {
            let mut batch = tree.begin_subtree_batch(root, 1).unwrap();
            batch.spawn_child(None, &NodeKind::Box, &style).unwrap();
            let mut ids = batch.commit_repeated(8).unwrap();
            assert!(previous.iter().all(|&id| tree.style(id).is_none()));
            assert!(tree.set_focus_in(root, ids[0]));
            assert!(
                tree.capture_pointer(CaptureRequest::edit(PointerCapture::new(
                    PointerId::Mouse,
                    PointerButton::Primary,
                    ids[1]
                )))
            );
            tree.set_exit_animation(ids[2], Some(Arc::new(Animation::default())));
            assert!(tree.has_registered_exits());
            tree.open_presentation(OpenPresentation::surface(
                root,
                Layer::new(popup, LayerKind::Popover).with(|l| l.anchor = Some(ids[3])),
            ))
            .unwrap();
            tree.remove_child_subtrees(root, &ids).unwrap();
            assert!(tree.focused().is_none());
            assert_eq!(tree.pointer_captures().count(), 0);
            assert!(!tree.has_registered_exits());
            assert_eq!(tree.layer_surface(popup), None);
            assert_eq!(tree.len(), 2);
            assert!(tree.children(root).is_empty());
            let mut removed: Vec<_> = tree.drain_removals(&mut cursor).unwrap().collect();
            removed.sort_unstable();
            ids.sort_unstable();
            assert_eq!(removed, ids);
            assert!(ids.iter().all(|&id| slot_index(id) <= 10));
            previous = ids;
        }
    }

    #[test]
    fn incremental_batch_appends_stay_logarithmic_in_allocations() {
        use allocation_counter::measure;
        let row_style = NodeStyle::default();
        let text = NodeKind::Text("row".into());
        for (chunk, rounds) in [(1usize, 512usize), (8, 128), (16, 64)] {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            // Warm initial container slots so we measure incremental growth.
            let mut seed = tree.begin_subtree_batch(root, 2).unwrap();
            seed.spawn_child(None, &NodeKind::Box, &row_style).unwrap();
            seed.spawn_child(Some(0), &text, &row_style).unwrap();
            seed.commit_repeated(chunk).unwrap();
            let mut total_bytes_moved = 0u64;
            let mut column_reallocs = 0usize;
            let mut prev_caps = (
                tree.styles.visual.0.capacity(),
                tree.styles.layout.0.capacity(),
                tree.dirty.0.capacity(),
                tree.kinds.indices.0.capacity(),
                tree.kinds.payloads.capacity(),
                tree.child_lists[root].capacity(),
            );
            let counts = measure(|| {
                for _ in 0..rounds {
                    let mut batch = tree.begin_subtree_batch(root, 2).unwrap();
                    batch.spawn_child(None, &NodeKind::Box, &row_style).unwrap();
                    batch.spawn_child(Some(0), &text, &row_style).unwrap();
                    let _ = batch.commit_repeated(chunk).unwrap();
                    let next_caps = (
                        tree.styles.visual.0.capacity(),
                        tree.styles.layout.0.capacity(),
                        tree.dirty.0.capacity(),
                        tree.kinds.indices.0.capacity(),
                        tree.kinds.payloads.capacity(),
                        tree.child_lists[root].capacity(),
                    );
                    column_reallocs += usize::from(next_caps.0 != prev_caps.0)
                        + usize::from(next_caps.1 != prev_caps.1)
                        + usize::from(next_caps.2 != prev_caps.2)
                        + usize::from(next_caps.3 != prev_caps.3)
                        + usize::from(next_caps.4 != prev_caps.4)
                        + usize::from(next_caps.5 != prev_caps.5);
                    prev_caps = next_caps;
                }
            });
            total_bytes_moved += counts.bytes_total;
            assert_eq!(tree.children(root).len(), chunk * (rounds + 1));
            // 6 growing columns with geometric growth reallocate O(log N) times total,
            // never O(rounds). For 512 rounds, 6 * ~20 = ~120 << 6 * 512 = 3072.
            let max_reallocs = 180;
            assert!(
                column_reallocs <= max_reallocs,
                "chunk={chunk} rounds={rounds}: column_reallocs={column_reallocs} > {max_reallocs} (bytes={total_bytes_moved})"
            );
            // Total heap allocations (including `entries` + `ids` per batch = 2 * rounds)
            // should stay close to 2 * rounds + O(log N), far below O(N^2) churn.
            assert!(
                counts.count_total <= (2 * rounds + 400) as u64,
                "chunk={chunk} rounds={rounds}: count_total={} (column_reallocs={column_reallocs})",
                counts.count_total
            );
        }
    }

    #[test]
    fn exiting_snapshot_parent_foreground_matches_spawn_child() {
        let mut batch_tree = UiTree::new();
        let mut reference = UiTree::new();
        let red = NodeStyle::default().with(|s| s.text_color = Color::from_srgb8(220, 40, 40, 255));
        let white = NodeStyle::default().with(|s| s.text_color = Color::WHITE);
        let text = NodeKind::Text("frozen".into());

        assert!(batch_tree.reserve_exit_snapshots(4));
        assert!(reference.reserve_exit_snapshots(4));
        let b_root = batch_tree.spawn(NodeKind::Box, NodeStyle::default());
        let r_root = reference.spawn(NodeKind::Box, NodeStyle::default());
        let b_parent = batch_tree
            .spawn_child(b_root, NodeKind::Box, red.clone())
            .unwrap();
        let r_parent = reference.spawn_child(r_root, NodeKind::Box, red).unwrap();
        let b_ticket = batch_tree.begin_exit_snapshot(b_parent, 1).unwrap();
        let r_ticket = reference.begin_exit_snapshot(r_parent, 1).unwrap();
        assert!(batch_tree.is_exiting_snapshot(b_parent));
        assert!(reference.is_exiting_snapshot(r_parent));

        let mut batch = batch_tree.begin_subtree_batch(b_parent, 1).unwrap();
        batch.spawn_child(None, &text, &white).unwrap();
        let b_child = batch.commit().unwrap()[0];
        let r_child = reference.spawn_child(r_parent, text, white).unwrap();

        // Parity both while frozen and after cancelling the exit snapshot.
        for phase in ["frozen", "cancelled"] {
            if phase == "cancelled" {
                assert!(batch_tree.cancel_exit_snapshot(b_ticket));
                assert!(reference.cancel_exit_snapshot(r_ticket));
            }
            assert_eq!(
                batch_tree.node_text_color_spec(b_child),
                reference.node_text_color_spec(r_child),
                "phase={phase}"
            );
            assert_eq!(
                batch_tree.node_typography_slots(b_child),
                reference.node_typography_slots(r_child),
                "phase={phase}"
            );
            assert_eq!(
                batch_tree.node_foreground(b_child),
                reference.node_foreground(r_child),
                "phase={phase}"
            );
        }
    }

    #[test]
    fn zero_slot_reservations_and_huge_copies_reject_without_allocating() {
        use allocation_counter::measure;
        let mut tree = UiTree::new();
        tree.styles.reserve_slots(0);
        tree.dirty.reserve_slots(0);
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let style = NodeStyle::default();
        let text = NodeKind::Text("x".into());

        // Zero expected nodes and zero copies succeed cleanly.
        assert!(
            tree.begin_subtree_batch(root, 0)
                .unwrap()
                .commit_repeated(0)
                .unwrap()
                .is_empty()
        );
        let mut zero_copies = tree.begin_subtree_batch(root, 1).unwrap();
        zero_copies.spawn_child(None, &text, &style).unwrap();
        assert!(zero_copies.commit_repeated(0).unwrap().is_empty());

        // Byte-capacity overflow guard rejects slot counts that exceed isize::MAX bytes.
        let visual_overflow = (isize::MAX as usize / std::mem::size_of::<style::VisualStyle>()) + 1;
        assert_eq!(
            UiTree::check_slot_layouts(visual_overflow),
            Err(TreeError::InvalidChildOrder)
        );
        assert_eq!(
            UiTree::check_slot_layouts(usize::MAX),
            Err(TreeError::InvalidChildOrder)
        );

        // Huge copies fail cleanly without allocating giant buffers or mutating the tree.
        let before = format!("{tree:?}");
        for huge in [usize::MAX, u32::MAX as usize, visual_overflow] {
            let mut batch = tree.begin_subtree_batch(root, 1).unwrap();
            batch.spawn_child(None, &text, &style).unwrap();
            let stats = measure(|| {
                assert_eq!(
                    batch.commit_repeated(huge),
                    Err(TreeError::InvalidChildOrder)
                );
            });
            assert_eq!(stats.bytes_total, 0, "huge={huge} allocated {stats:?}");
        }
        assert_eq!(before, format!("{tree:?}"));
    }

    #[test]
    fn commit_repeated_with_foreground_color_preserves_global_paint_rev() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let style = NodeStyle {
            text_color: fret_render::Color::WHITE,
            ..Default::default()
        };
        let text = NodeKind::Text("colored".into());
        let rev_before = tree.global_paint_rev;
        let mut batch = tree.begin_subtree_batch(root, 1).unwrap();
        batch.spawn_child(None, &text, &style).unwrap();
        let ids = batch.commit_repeated(4).unwrap();
        assert_eq!(ids.len(), 4);
        assert_eq!(
            tree.global_paint_rev, rev_before,
            "batched display foreground admission must not nuke unrelated spatial paint caches"
        );
    }
}
