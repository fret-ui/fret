#![forbid(unsafe_code)]

use std::{num::NonZeroUsize, time::Instant};

use fret_a11y::{
    Accessibility, GraftTarget,
    accesskit::{TreeId, TreeUpdate},
};
use fret_bench::fret_support::{layout_with_text, spawn_child, text_cache};
use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{FlexDirection, Length, Overflow},
    semantics::{SemanticsActions, SemanticsFlags, SemanticsNode, SemanticsRole},
};
use serde::Serialize;

const SECTIONS: usize = 13;
const ITEMS_PER_SECTION: usize = 1_000; // 13 * 1000 * 3 = 39,000 nodes (+ root + sections)

#[derive(Default)]
struct BenchConsumer {
    tree: Option<accesskit_consumer::Tree>,
    live_nodes: usize,
}

struct LiveDelta {
    live_nodes: usize,
}

impl accesskit_consumer::TreeChangeHandler for LiveDelta {
    fn node_added(&mut self, _: &accesskit_consumer::NodeRef<'_>) {
        self.live_nodes += 1;
    }

    fn node_updated(
        &mut self,
        _: &accesskit_consumer::NodeRef<'_>,
        _: &accesskit_consumer::NodeRef<'_>,
    ) {
    }

    fn focus_moved(
        &mut self,
        _: Option<&accesskit_consumer::NodeRef<'_>>,
        _: Option<&accesskit_consumer::NodeRef<'_>>,
    ) {
    }

    fn node_removed(&mut self, _: &accesskit_consumer::NodeRef<'_>) {
        self.live_nodes = self.live_nodes.saturating_sub(1);
    }
}

impl BenchConsumer {
    fn apply(&mut self, update: TreeUpdate) {
        if let Some(tree) = &mut self.tree {
            let mut delta = LiveDelta {
                live_nodes: self.live_nodes,
            };
            tree.update_and_process_changes(update, &mut delta);
            self.live_nodes = delta.live_nodes;
        } else {
            self.live_nodes = update.nodes.len();
            self.tree = Some(accesskit_consumer::Tree::new(update, false));
        }
    }
}

#[derive(Serialize)]
struct A11yBenchRow {
    scenario: &'static str,
    ui_nodes: usize,
    wall_ms: f64,
    allocations: u64,
    updates: usize,
    emitted_nodes: usize,
    max_update_nodes: usize,
    consumer_live_nodes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    convergence_ticks: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_tick_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tick_ms: Option<f64>,
}

struct RowNodes {
    button: NodeId,
    label: NodeId,
}

struct FixtureScene {
    tree: UiTree,
    root: NodeId,
    sections: Vec<NodeId>,
    items: Vec<RowNodes>,
}

fn main() {
    let FixtureScene {
        mut tree,
        root,
        sections,
        mut items,
    } = build_39k_tree();
    let mut text = text_cache();
    layout_with_text(&mut tree, &mut text, (1280.0, 720.0));
    let ui_nodes = tree.len();
    let target = GraftTarget::new(TreeId::ROOT, 1.0);

    let mut rows = Vec::new();

    // 1. Idle off: mutate one node with A11y inactive.
    {
        let mut bridge = Accessibility::default();
        let target_label = items[0].label;
        let mut wall_ms = 0.0;
        let mut count = 0usize;
        let alloc = allocation_counter::measure(|| {
            let start = Instant::now();
            tree.set_text_authoritative(target_label, "Idle off tick")
                .unwrap();
            let updates = bridge.update(&tree, root, &mut text, target);
            count = updates.len();
            wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        });
        rows.push(A11yBenchRow {
            scenario: "A11y-39k-IdleOff",
            ui_nodes,
            wall_ms: round3(wall_ms),
            allocations: alloc.count_total,
            updates: count,
            emitted_nodes: 0,
            max_update_nodes: 0,
            consumer_live_nodes: 0,
            convergence_ticks: None,
            first_tick_ms: None,
            max_tick_ms: None,
        });
    }

    // 2. Initial activation (39k UI nodes -> ~52k AccessKit nodes).
    let mut bridge = Accessibility::default();
    let mut consumer = BenchConsumer::default();
    bridge.set_active(true);
    {
        let mut emitted = 0usize;
        let mut max_update = 0usize;
        let mut count = 0usize;
        let mut wall_ms = 0.0;
        let alloc = allocation_counter::measure(|| {
            let start = Instant::now();
            let updates = bridge.update(&tree, root, &mut text, target);
            count = updates.len();
            for u in updates {
                emitted += u.nodes.len();
                max_update = max_update.max(u.nodes.len());
                consumer.apply(u);
            }
            wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        });
        rows.push(A11yBenchRow {
            scenario: "A11y-39k-InitialActivate",
            ui_nodes,
            wall_ms: round3(wall_ms),
            allocations: alloc.count_total,
            updates: count,
            emitted_nodes: emitted,
            max_update_nodes: max_update,
            consumer_live_nodes: consumer.live_nodes,
            convergence_ticks: None,
            first_tick_ms: None,
            max_tick_ms: None,
        });
    }

    // 3. Steady scroll transform tick (small incremental update).
    {
        let scroll_section = sections[0];
        let mut emitted = 0usize;
        let mut max_update = 0usize;
        let mut count = 0usize;
        let mut wall_ms = 0.0;
        let alloc = allocation_counter::measure(|| {
            let start = Instant::now();
            let _ = tree.set_scroll_offset(scroll_section, [0.0, 48.0]);
            let updates = bridge.update(&tree, root, &mut text, target);
            count = updates.len();
            for u in updates {
                emitted += u.nodes.len();
                max_update = max_update.max(u.nodes.len());
                consumer.apply(u);
            }
            wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        });
        rows.push(A11yBenchRow {
            scenario: "A11y-39k-ScrollSteady",
            ui_nodes,
            wall_ms: round3(wall_ms),
            allocations: alloc.count_total,
            updates: count,
            emitted_nodes: emitted,
            max_update_nodes: max_update,
            consumer_live_nodes: consumer.live_nodes,
            convergence_ticks: None,
            first_tick_ms: None,
            max_tick_ms: None,
        });
    }

    // 4. Tab switch: remove 1 section (3,000 nodes) + mount 1 fresh section (3,000 nodes) = 6,000 structural ops.
    {
        let tab_host = sections[SECTIONS - 1];
        let removed_count = tree.remove_children(tab_host).unwrap();
        assert_eq!(removed_count, ITEMS_PER_SECTION);
        let mut fresh = Vec::with_capacity(ITEMS_PER_SECTION);
        for i in 0..ITEMS_PER_SECTION {
            fresh.push(spawn_row(&mut tree, tab_host, 900_000 + i));
        }
        items.truncate((SECTIONS - 1) * ITEMS_PER_SECTION);
        items.extend(fresh);
        layout_with_text(&mut tree, &mut text, (1280.0, 720.0));

        let mut emitted = 0usize;
        let mut max_update = 0usize;
        let mut count = 0usize;
        let mut wall_ms = 0.0;
        let alloc = allocation_counter::measure(|| {
            let start = Instant::now();
            let updates = bridge.update(&tree, root, &mut text, target);
            count = updates.len();
            for u in updates {
                emitted += u.nodes.len();
                max_update = max_update.max(u.nodes.len());
                consumer.apply(u);
            }
            wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        });
        rows.push(A11yBenchRow {
            scenario: "A11y-39k-TabSwitch-6k",
            ui_nodes: tree.len(),
            wall_ms: round3(wall_ms),
            allocations: alloc.count_total,
            updates: count,
            emitted_nodes: emitted,
            max_update_nodes: max_update,
            consumer_live_nodes: consumer.live_nodes,
            convergence_ticks: None,
            first_tick_ms: None,
            max_tick_ms: None,
        });
    }

    // 5. 10k burst mutations (>4,096 old cap, <65,536 new cap).
    {
        for i in 0..10_000usize {
            let btn = items[i % items.len()].button;
            set_button_semantics(&mut tree, btn, format!("Burst item {i}"));
        }
        let mut emitted = 0usize;
        let mut max_update = 0usize;
        let mut count = 0usize;
        let mut wall_ms = 0.0;
        let alloc = allocation_counter::measure(|| {
            let start = Instant::now();
            let updates = bridge.update(&tree, root, &mut text, target);
            count = updates.len();
            for u in updates {
                emitted += u.nodes.len();
                max_update = max_update.max(u.nodes.len());
                consumer.apply(u);
            }
            wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        });
        rows.push(A11yBenchRow {
            scenario: "A11y-39k-Burst-10k",
            ui_nodes: tree.len(),
            wall_ms: round3(wall_ms),
            allocations: alloc.count_total,
            updates: count,
            emitted_nodes: emitted,
            max_update_nodes: max_update,
            consumer_live_nodes: consumer.live_nodes,
            convergence_ticks: None,
            first_tick_ms: None,
            max_tick_ms: None,
        });
    }

    // 6. Post-activation budgeted tab switch (budget = 512 nodes/tick).
    {
        bridge.set_frame_node_budget(NonZeroUsize::new(512));
        let tab_host = sections[SECTIONS - 2];
        let removed_count = tree.remove_children(tab_host).unwrap();
        assert_eq!(removed_count, ITEMS_PER_SECTION);
        let mut fresh = Vec::with_capacity(ITEMS_PER_SECTION);
        for i in 0..ITEMS_PER_SECTION {
            fresh.push(spawn_row(&mut tree, tab_host, 950_000 + i));
        }
        let start_idx = (SECTIONS - 2) * ITEMS_PER_SECTION;
        items.splice(start_idx..start_idx + ITEMS_PER_SECTION, fresh);
        layout_with_text(&mut tree, &mut text, (1280.0, 720.0));

        let mut emitted = 0usize;
        let mut max_update = 0usize;
        let mut count = 0usize;
        let mut ticks = 0usize;
        let mut first_tick_ms = 0.0f64;
        let mut max_tick_ms = 0.0f64;
        let mut total_ms = 0.0f64;
        let alloc = allocation_counter::measure(|| {
            loop {
                let start = Instant::now();
                let updates = bridge.update(&tree, root, &mut text, target);
                count += updates.len();
                for u in updates {
                    emitted += u.nodes.len();
                    max_update = max_update.max(u.nodes.len());
                    consumer.apply(u);
                }
                let dt = start.elapsed().as_secs_f64() * 1000.0;
                if ticks == 0 {
                    first_tick_ms = dt;
                }
                max_tick_ms = max_tick_ms.max(dt);
                total_ms += dt;
                ticks += 1;
                if !bridge.has_pending_projection() {
                    break;
                }
                assert!(ticks < 512, "budgeted convergence exceeded safety cap");
            }
        });
        bridge.set_frame_node_budget(None);
        rows.push(A11yBenchRow {
            scenario: "A11y-39k-TabSwitch-6k-Budget512",
            ui_nodes: tree.len(),
            wall_ms: round3(total_ms),
            allocations: alloc.count_total,
            updates: count,
            emitted_nodes: emitted,
            max_update_nodes: max_update,
            consumer_live_nodes: consumer.live_nodes,
            convergence_ticks: Some(ticks),
            first_tick_ms: Some(round3(first_tick_ms)),
            max_tick_ms: Some(round3(max_tick_ms)),
        });
    }

    // 7. True overflow (>65,536 queued changes): verify clean full-rebuild fallback.
    {
        for i in 0..70_000usize {
            let btn = items[i % items.len()].button;
            set_button_semantics(&mut tree, btn, format!("Overflow {i}"));
        }
        let mut emitted = 0usize;
        let mut max_update = 0usize;
        let mut count = 0usize;
        let mut wall_ms = 0.0;
        let alloc = allocation_counter::measure(|| {
            let start = Instant::now();
            let updates = bridge.update(&tree, root, &mut text, target);
            count = updates.len();
            for u in updates {
                emitted += u.nodes.len();
                max_update = max_update.max(u.nodes.len());
                consumer.apply(u);
            }
            wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        });
        rows.push(A11yBenchRow {
            scenario: "A11y-39k-Overflow-70k",
            ui_nodes: tree.len(),
            wall_ms: round3(wall_ms),
            allocations: alloc.count_total,
            updates: count,
            emitted_nodes: emitted,
            max_update_nodes: max_update,
            consumer_live_nodes: consumer.live_nodes,
            convergence_ticks: None,
            first_tick_ms: None,
            max_tick_ms: None,
        });
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&rows).expect("serialize a11y bench")
    );
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn set_button_semantics(tree: &mut UiTree, id: NodeId, label: String) {
    tree.node_mut(id)
        .unwrap()
        .set_semantics(Some(SemanticsNode::default().with(|s| {
            s.role = SemanticsRole::Button;
            s.flags = SemanticsFlags::FOCUSABLE;
            s.actions = SemanticsActions::ACTIVATE | SemanticsActions::FOCUS;
            s.label = Some(label.into());
        })))
        .unwrap();
}

fn spawn_row(tree: &mut UiTree, parent: NodeId, idx: usize) -> RowNodes {
    let row = spawn_child(
        tree,
        parent,
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(1200.0);
            s.height = Length::Px(28.0);
        }),
    );
    tree.node_mut(row)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::default().with(|s| s.role = SemanticsRole::ListItem),
        ))
        .unwrap();

    let button = spawn_child(
        tree,
        row,
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(80.0);
            s.height = Length::Px(24.0);
        }),
    );
    set_button_semantics(tree, button, format!("Action {idx}"));

    let label = spawn_child(
        tree,
        row,
        NodeKind::Text(format!("Row {idx}").into()),
        NodeStyle::default(),
    );
    RowNodes { button, label }
}

fn build_39k_tree() -> FixtureScene {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(1280.0);
            s.height = Length::Px(720.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    let mut sections = Vec::with_capacity(SECTIONS);
    let mut items = Vec::with_capacity(SECTIONS * ITEMS_PER_SECTION);
    for s in 0..SECTIONS {
        let section = spawn_child(
            &mut tree,
            root,
            NodeKind::Box,
            NodeStyle::default().with(|st| {
                st.width = Length::Px(1280.0);
                st.height = Length::Px(54.0);
                st.flex_direction = FlexDirection::Column;
                st.overflow_y = Overflow::Scroll;
            }),
        );
        tree.node_mut(section)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|sem| {
                sem.role = SemanticsRole::List;
                sem.label = Some(format!("Section {s}").into());
            })))
            .unwrap();
        sections.push(section);
        for i in 0..ITEMS_PER_SECTION {
            items.push(spawn_row(&mut tree, section, s * ITEMS_PER_SECTION + i));
        }
    }
    FixtureScene {
        tree,
        root,
        sections,
        items,
    }
}
