use super::*;
use crate::runtime::mount::style::DirectPlan;
use fret_core::{
    PseudoState,
    layout::{LayoutPass, ViewportMetrics},
};

const ORDERS: &str = r#"@fret(1)
extern readonly orders: List<Int>
skin Choice {
    bg: #22334b
    when .hover { bg: #365787 } else when .selected { bg: #225eb4 }
}
export component Main() {
    state chosen: Int = 0
    col {
        text &result(f"{chosen}")
        scroll_view &table(axis: .y, w: 600px, h: 400px) {
            for order in orders key order {
                row(w: 100%, h: 72px, pad_x: 8px, gap: 12px, align_y: .center, skin: Choice, hit: .opaque) {
                    on click => set chosen = order
                    col(w: 96px) {
                        text(f"ID {order}")
                        text("Web store", color: #a3c4da)
                    }
                    row(w: 78px, h: 26px, radius: 12px, align_x: .center, align_y: .center, bg: order % 2 == 0 ? #176355 : #684320) {
                        text(order % 2 == 0 ? "Open" : "Sent")
                    }
                    text(f"Order {order} — Check delivery address and confirm the requested shipping date before dispatch.", w: 1fr, wrap: true, max_lines: 3)
                }
            }
        }
    }
}"#;

struct Scene {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    path: crate::PathId,
}

impl Scene {
    fn new(bundle: &FretBundle, name: &str, value: UiValue) -> Self {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let path = store.path(name);
        assert!(store.set(path, value));
        let tags = [crate::patch::TagSpec::new("unrelated", &[]); 50];
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[path])
                    .with_tags(&tags)
                    .with(|o| o.capture_properties = true),
            )
            .unwrap();
        Self {
            tree,
            store,
            mount,
            path,
        }
    }

    fn tag_slice_reads(&self) -> usize {
        self.mount
            .bundle
            .tags
            .slice_reads
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn force_cascade(&mut self) {
        for node in self.mount.bundle.nodes.iter_mut() {
            node.direct = DirectPlan::CASCADE;
        }
    }

    fn update(&mut self, value: UiValue) {
        assert!(self.store.set(self.path, value));
        self.mount.flush(&mut self.tree, &mut self.store).unwrap();
    }

    fn prepare(&mut self, items: &[i64]) -> Box<PreparedReload> {
        assert!(self.store.set(self.path, int_items(items)));
        self.mount
            .prepare_structure(
                &mut self.tree,
                &mut self.store,
                None,
                None,
                Default::default(),
            )
            .unwrap()
            .unwrap()
    }

    fn publish(&mut self, plan: PreparedReload) {
        self.mount
            .publish_reconciliation(plan, &mut self.tree, &mut self.store)
            .unwrap();
    }

    fn table(&self) -> NodeId {
        self.mount.named_node("table").unwrap()
    }

    fn check(&mut self, other: &mut Self) {
        for scene in [&mut *self, &mut *other] {
            scene
                .tree
                .layout(LayoutPass::new(ViewportMetrics::new([800., 600.])));
        }
        assert_eq!(self.mount.lower_faults(), other.mount.lower_faults());
        assert_eq!(
            self.mount.bundle.nodes.live_len(),
            other.mount.bundle.nodes.live_len()
        );
        for (i, node) in self.mount.bundle.nodes.indexed() {
            let peer = &other.mount.bundle.nodes[i];
            let (a, b) = (node.node, peer.node);
            assert_eq!(node.identity, peer.identity);
            assert_eq!(node.parent, peer.parent);
            assert_eq!(self.tree.style(a), other.tree.style(b));
            assert_eq!(self.tree.bounds(a), other.tree.bounds(b));
            assert_eq!(self.tree.semantic_node(a), other.tree.semantic_node(b));
            assert_eq!(
                self.tree.text_content(a).map(|t| t.as_str().to_owned()),
                other.tree.text_content(b).map(|t| t.as_str().to_owned())
            );
            let left = &self.mount.bundle.lifecycle.tables.properties[&a];
            let right = &other.mount.bundle.lifecycle.tables.properties[&b];
            assert!(left == right, "samples for {i} {}", node.tag);
            for sample in left {
                assert_eq!(
                    self.mount.active_property(&self.store, a, &sample.name),
                    other.mount.active_property(&other.store, b, &sample.name)
                );
            }
        }
    }
}

#[test]
fn hud_direct_patches_preserve_samples_and_static_keys() {
    use std::fmt::Write;
    let mut source =
        String::from("@fret(1)\nextern readonly x: Int\nexport component Main() { col {\n");
    for n in 0..40 {
        writeln!(
            source,
            r#"text(f"P{n:02}   {{x}}", w: 76px, h: 20px)
            frame(key: "bar-{n}", w: x * 1px, h: 8px, radius: 4px, bg: x < 25 ? #ff9050 : #57dbc5)"#
        )
        .unwrap();
    }
    source.push_str("} }");
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let new = || Scene::new(&bundle, "x", 10.into());
    let (mut fast, mut full) = (new(), new());
    full.force_cascade();
    let key = |scene: &Scene| {
        let bar = scene.mount.bundle.nodes[2].node;
        let UiValue::Str(text) = scene
            .mount
            .active_property(&scene.store, bar, "key")
            .unwrap()
        else {
            panic!()
        };
        text.clone()
    };
    let original = key(&fast);
    for x in [11, 25, 60, 0] {
        let reads = (fast.tag_slice_reads(), full.tag_slice_reads());
        fast.update(x.into());
        full.update(x.into());
        assert_eq!(reads, (fast.tag_slice_reads(), full.tag_slice_reads()));
        fast.check(&mut full);
        assert_eq!(fast.mount.scratch.direct_nodes, 80);
        assert!(Arc::ptr_eq(&original, &key(&fast)));
    }
}

#[test]
fn invalid_second_axis_falls_back_before_publication() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly x: Int
export component Main() { frame(w: x * 1px, h: (100 % x) * 1px, opacity: x > 1 ? 0.8 : 0.3) }"#,
    )
    .unwrap();
    let new = || Scene::new(&bundle, "x", 4.into());
    let (mut fast, mut full) = (new(), new());
    full.force_cascade();
    for x in [3, 0, 5] {
        let reads = (fast.tag_slice_reads(), full.tag_slice_reads());
        fast.update(x.into());
        full.update(x.into());
        assert_eq!(reads, (fast.tag_slice_reads(), full.tag_slice_reads()));
        fast.check(&mut full);
        assert_eq!(fast.mount.scratch.direct_nodes, usize::from(x != 0));
    }
    assert!(fast.mount.lower_fault_count() > 0);
}

#[test]
fn seven_node_recycle_rotates_static_nodes_and_clears_hover() {
    let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
    let new = || Scene::new(&bundle, "orders", int_items(&[1]));
    let (mut fast, mut full) = (new(), new());
    let row = fast.tree.children(fast.table())[0];
    let resting = fast.tree.style(row).unwrap().background;
    let stamps: Vec<_> = fast
        .mount
        .bundle
        .nodes
        .iter()
        .filter(|n| n.keyed_row)
        .map(|n| fast.tree.occupant_id(n.node).unwrap())
        .collect();
    assert_eq!(stamps.len(), 7);
    for scene in [&mut fast, &mut full] {
        let row = scene.tree.children(scene.table())[0];
        scene.tree.set_pseudo_state(row, PseudoState::HOVERED, true);
        scene
            .mount
            .flush(&mut scene.tree, &mut scene.store)
            .unwrap();
        assert_ne!(scene.tree.style(row).unwrap().background, resting);
        let _ = scene.mount.take_delta(&mut scene.store);
    }
    full.force_cascade();
    for scene in [&mut fast, &mut full] {
        let plan = scene.prepare(&[2]);
        let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
            panic!()
        };
        assert_eq!(keyed.staged_nodes(), 0);
        assert_eq!(keyed.recycled_nodes().count(), 7);
        let reads = scene.tag_slice_reads();
        scene.publish(*plan);
        assert_eq!(scene.tag_slice_reads(), reads);
        let delta = scene.mount.take_delta(&mut scene.store);
        assert!(delta.spawned.is_empty() && delta.sessions_reset.is_empty());
    }
    fast.check(&mut full);
    assert_eq!(fast.mount.last_flush_node_count(), 5);
    assert_eq!(fast.mount.scratch.direct_nodes, 4);
    assert!(stamps.iter().all(|stamp| !stamp.is_live_in(&fast.tree)));
    assert_eq!(fast.tree.style(row).unwrap().background, resting);
    let status = fast.tree.children(fast.tree.children(row)[1])[0];
    assert_eq!(fast.tree.text_content(status).unwrap().as_str(), "Open");
    let badge = |scene: &Scene| {
        let UiValue::Str(text) = scene
            .mount
            .active_property(&scene.store, status, "text")
            .unwrap()
        else {
            panic!()
        };
        text.clone()
    };
    let old = badge(&fast);
    fast.update(int_items(&[4]));
    full.update(int_items(&[4]));
    fast.check(&mut full);
    assert!(Arc::ptr_eq(&old, &badge(&fast)));
}

#[test]
fn display_growth_matches_staged_events_and_rejects_invalid_preparations() {
    let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
    let new = || Scene::new(&bundle, "orders", int_items(&(0..100).collect::<Vec<_>>()));
    let (mut fast, mut full) = (new(), new());
    let parent = fast.table();
    let before = fast.tree.children(parent).to_vec();
    let duplicate = fast.prepare(&(0..100).chain([100, 100]).collect::<Vec<_>>());
    let ReloadPayload::KeyedLoops(keyed) = &duplicate.payload else {
        panic!()
    };
    assert_eq!(keyed.staged_nodes(), 14);
    drop(duplicate);
    assert_eq!(fast.tree.children(parent), before);
    let items = (0..300).collect::<Vec<_>>();
    let plan = fast.prepare(&items);
    assert_eq!(fast.tree.children(parent), before);
    let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
        panic!()
    };
    assert_eq!(keyed.staged_nodes(), 0);
    fast.publish(*plan);
    full.force_cascade();
    let plan = full.prepare(&items);
    let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
        panic!()
    };
    assert_eq!(keyed.staged_nodes(), 1400);
    full.publish(*plan);
    fast.check(&mut full);
    for scene in [&mut fast, &mut full] {
        let target = scene.tree.children(scene.table())[267];
        assert!(scene.tree.trigger(
            target,
            &fret_core::EventKind::Click,
            fret_core::ChangeSource::Mouse
        ));
        scene
            .store
            .publish_frame(&mut scene.tree, [&mut scene.mount])
            .unwrap();
        assert_eq!(
            scene
                .tree
                .text_content(scene.mount.named_node("result").unwrap())
                .unwrap()
                .as_str(),
            "267"
        );
    }
    let before = fast.tree.children(parent).to_vec();
    assert!(
        fast.store
            .set(fast.path, int_items(&(0..5000).collect::<Vec<_>>()))
    );
    assert!(
        fast.mount
            .prepare_structure(
                &mut fast.tree,
                &mut fast.store,
                None,
                None,
                Default::default()
            )
            .is_err()
    );
    assert_eq!(fast.tree.children(parent), before);
}
