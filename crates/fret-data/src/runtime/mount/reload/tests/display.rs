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
            assert_eq!(
                node.identity(&self.mount.bundle),
                peer.identity(&other.mount.bundle)
            );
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
            assert!(
                left.matches(node.instance, right, peer.instance),
                "samples for {i} {}",
                node.tag
            );
            for sample in left.iter() {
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
fn retirement_probes_only_registered_events_and_motion() {
    use super::keyed_loop::MOTION_PROBES;
    let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
    let mut scene = Scene::new(&bundle, "orders", int_items(&[1, 2, 3]));
    MOTION_PROBES.set(0);
    for _ in 0..4 {
        for ids in [&[2][..], &[2, 4, 5], &[], &[1, 2, 3]] {
            scene.update(int_items(ids));
            let events = &scene.mount.bundle.lifecycle.events;
            assert_eq!(events.event_sites.len(), ids.len());
            assert_eq!(events.event_positions.len(), ids.len());
            assert_eq!(events.registered.iter().filter(|&&b| b).count(), ids.len());
            for (i, site) in events.event_sites.iter().enumerate() {
                assert!(events.has_site(site.node));
                assert_eq!(&events.event_positions[&site.node][..], &[i]);
            }
        }
    }
    assert_eq!(MOTION_PROBES.take(), 0);
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly items: List<Int>
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() { col &table { for n in items key n {
    row { frame(w: 10px, h: 10px, bg: #123456) @animation(frames: leave, track: "leave", duration: 200ms, curve: .linear, phase: .exit) }
} } }
"#).unwrap();
    let mut scene = Scene::new(&bundle, "items", int_items(&[1, 2]));
    scene
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([200., 100.])));
    let row = scene.tree.children(scene.table())[0];
    let plan = scene.prepare(&[2]);
    assert!(matches!(plan.payload, ReloadPayload::KeyedLoops(_)));
    scene.publish(*plan);
    assert!(MOTION_PROBES.take() > 0);
    assert!(scene.tree.is_exiting_snapshot(row));
    assert!(scene.mount.node_index(row).is_none());

    // Host-registered exit animations on a non-motion keyed row must also retain exits.
    let plain = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col &table { for n in items key n {
    row { frame(w: 10px, h: 10px, bg: #123456) }
} } }
"#,
    )
    .unwrap();
    let mut host_scene = Scene::new(&plain, "items", int_items(&[1, 2]));
    host_scene
        .tree
        .layout(LayoutPass::new(ViewportMetrics::new([200., 100.])));
    let host_row = host_scene.tree.children(host_scene.table())[0];
    let host_child = host_scene.tree.children(host_row)[0];
    let exit_anim = Arc::new(
        fret_core::behaviors::Animation::default().with(|animation| {
            animation.duration = 0.2;
            animation.tracks = vec![
                fret_core::behaviors::KeyframeTrack::new(
                    fret_core::behaviors::MotionProperty::Opacity,
                    vec![(0., 1.0.into()), (1., 0.0.into())],
                )
                .unwrap(),
            ];
        }),
    );
    host_scene
        .tree
        .set_exit_animation(host_child, Some(exit_anim));
    MOTION_PROBES.set(0);
    let plan = host_scene.prepare(&[2]);
    assert!(matches!(plan.payload, ReloadPayload::KeyedLoops(_)));
    host_scene.publish(*plan);
    assert!(MOTION_PROBES.take() > 0);
    assert!(host_scene.tree.is_exiting_snapshot(host_row));
    assert!(host_scene.mount.node_index(host_row).is_none());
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
    // The cascade is also valid for display insertion. Require staging on
    // the reference side by making the template non-positional during prepare.
    let first = full
        .mount
        .node_index(full.tree.children(full.table())[0])
        .unwrap();
    assert!(full.mount.bundle.nodes[first].positional);
    full.mount.bundle.nodes[first].positional = false;
    let plan = full.prepare(&items);
    full.mount.bundle.nodes[first].positional = true;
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
    // Seven nodes per display row, plus the column, result and scroll view.
    let limit = crate::runtime::DEFAULT_MAX_MOUNT_NODES;
    let rows = limit / 7 + 1;
    let items = int_items(&(0..rows as i64).collect::<Vec<_>>());
    assert!(fast.store.set(fast.path, items));
    let error = fast
        .mount
        .prepare_structure(
            &mut fast.tree,
            &mut fast.store,
            None,
            None,
            Default::default(),
        )
        .err()
        .expect("display growth exceeds the retained node budget");
    assert!(
        matches!(error, BundleError::MountLimit {
        resource: MountLimitResource::Nodes, attempted, limit: actual,
    } if attempted == rows * 7 + 3 && actual == limit),
        "{error}"
    );
    assert_eq!(fast.tree.children(parent), before);
}

impl Scene {
    fn environment(&mut self, env: crate::SurfaceEnvironment) {
        self.mount.set_surface_environment(env);
        self.mount.flush(&mut self.tree, &mut self.store).unwrap();
        assert!(!self.mount.scratch.updating_environment);
    }

    fn style(&self, name: &str) -> fret_core::NodeStyle {
        self.tree
            .style(self.mount.named_node(name).unwrap())
            .unwrap()
    }
}

#[test]
fn inline_hover_with_data_colors_uses_live_pseudo_state() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly hover_ink: Color
export component Main() {
    state idle_ink: Color = #222
    frame &card(w: 100px, h: 40px, bg: idle_ink) {
        when .hover { bg: hover_ink }
    }
}"#,
    )
    .unwrap();
    let ink = fret_render::Color::from_srgb8(255, 128, 0, 255);
    let new = || Scene::new(&bundle, "hover_ink", UiValue::Color(ink));
    let (mut fast, mut full) = (new(), new());
    full.force_cascade();
    let idle = fast.style("card").background;
    assert_ne!(idle, ink);
    for hovered in [true, false] {
        for scene in [&mut fast, &mut full] {
            let id = scene.mount.named_node("card").unwrap();
            scene
                .tree
                .set_pseudo_state(id, PseudoState::HOVERED, hovered);
            scene
                .mount
                .flush(&mut scene.tree, &mut scene.store)
                .unwrap();
            assert_eq!(
                scene.style("card").background,
                if hovered { ink } else { idle }
            );
        }
        fast.check(&mut full);
        assert_eq!(fast.mount.scratch.direct_nodes, 0);
    }
}

#[test]
fn surface_units_refresh_before_direct_data_patches_resume() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly x: Int
export component Main() { col {
    frame &bar(w: x * 1px, h: 20dp, pad: 8dp, radius: 4dp)
    frame &label(w: x * 1px, h: 2rem, pad: 1vw, radius: 1rem)
    frame &view(w: x * 1px, h: 1vh, radius: 1vw)
} }"#,
    )
    .unwrap();
    let new = || Scene::new(&bundle, "x", 100.into());
    let (mut fast, mut full) = (new(), new());
    full.force_cascade();
    let env = |size| crate::SurfaceEnvironment::new(ViewportMetrics::new(size), 1., 1.);
    let base = env([800., 600.]);
    let dense = base.with_hud_scale(2.);
    for (i, next) in [
        base,
        dense,
        dense.with_font_scale(1.5),
        env([1200., 900.]).with_hud_scale(2.).with_font_scale(1.5),
    ]
    .into_iter()
    .enumerate()
    {
        let bar = fast.style("bar");
        let label = fast.style("label");
        let view = fast.style("view");
        fast.environment(next);
        full.environment(next);
        fast.check(&mut full);
        assert_eq!(fast.mount.scratch.direct_nodes, 0);
        match i {
            1 => {
                assert_ne!(fast.style("bar").h, bar.h);
                assert_ne!(fast.style("bar").padding, bar.padding);
                assert_ne!(fast.style("bar").corners, bar.corners);
            }
            2 => assert_ne!(fast.style("label").corners, label.corners),
            3 => {
                assert_ne!(fast.style("view").corners, view.corners);
            }
            _ => {}
        }
        let x = 101 + i as i64;
        fast.update(x.into());
        full.update(x.into());
        fast.check(&mut full);
        assert_eq!(fast.mount.scratch.direct_nodes, 3);
    }
}

#[test]
fn text_background_crossing_transparency_recomputes_implicit_hit() {
    use fret_core::PointerFilter;
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly x: Int
export component Main() { col {
    text &label("Label", bg: x > 0 ? #f00 : #00000000)
    text &explicit("Explicit", hit: .passthrough, bg: x > 0 ? #f00 : #00000000)
} }"#,
    )
    .unwrap();
    let new = || Scene::new(&bundle, "x", 0.into());
    let (mut fast, mut full) = (new(), new());
    full.force_cascade();
    for x in [1, 2, 0] {
        fast.update(x.into());
        full.update(x.into());
        fast.check(&mut full);
        assert_eq!(
            fast.style("label").pointer_filter,
            if x > 0 {
                PointerFilter::Pass
            } else {
                PointerFilter::IgnoreSelf
            }
        );
        assert_eq!(
            fast.style("explicit").pointer_filter,
            PointerFilter::IgnoreSelf
        );
        assert_eq!(fast.mount.scratch.direct_nodes, if x == 2 { 2 } else { 1 });
    }
}

#[test]
fn leaving_split_lead_clears_layout_flags_and_resumes_direct_width() {
    use fret_core::runtime::LayoutNodeFlags;
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly x: Int
export component Main() {
    row(w: 200px, split_scope: { ratio: ratio(0.5), min_split: 30px, max_split: 80px }) {
        frame &lead(w: x == 0 ? .split_lead : x * 1px, h: 20px)
        frame(w: 1fr)
    }
}"#,
    )
    .unwrap();
    let new = || Scene::new(&bundle, "x", 0.into());
    let (mut fast, mut full) = (new(), new());
    full.force_cascade();
    for x in [25, 40, 0, 30] {
        fast.update(x.into());
        full.update(x.into());
        fast.check(&mut full);
        for scene in [&fast, &full] {
            let id = scene.mount.named_node("lead").unwrap();
            assert_eq!(
                scene
                    .tree
                    .node_layout_flags(id)
                    .contains(LayoutNodeFlags::IS_SPLIT_LEAD),
                x == 0
            );
            assert_eq!(
                scene.tree.bounds(id).unwrap().width,
                if x == 0 { 80. } else { x as f32 }
            );
        }
        assert_eq!(fast.mount.scratch.direct_nodes, usize::from(x == 40));
    }
}

#[test]
fn rejected_size_does_not_duplicate_text_in_frame_scratch() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly x: String
export component Main() { text(x, w: x == "bad" ? 1fr : 10px) }"#,
    )
    .unwrap();
    let new = || Scene::new(&bundle, "x", "ok".into());
    let (mut fast, mut full) = (new(), new());
    full.force_cascade();
    assert_ne!(fast.mount.bundle.nodes[0].direct, DirectPlan::CASCADE);
    fast.update("bad".into());
    full.update("bad".into());
    assert_eq!(
        fast.tree.push_scratch_str("probe"),
        full.tree.push_scratch_str("probe")
    );
    fast.check(&mut full);
}

#[test]
fn recycled_editors_and_focusable_rows_reset_only_interactive_sessions() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    col &table { for item in items key item {
        row(focusable: true) { text(f"{item}") }
        row { text("Plain") }
    } }
}"#,
    )
    .unwrap();
    let mut scene = Scene::new(&bundle, "items", int_items(&[1]));
    let row = scene.tree.children(scene.table())[0];
    let _ = scene.mount.take_delta(&mut scene.store);
    let plan = scene.prepare(&[2]);
    let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
        panic!()
    };
    assert_eq!(keyed.recycled_nodes().count(), 4);
    scene.publish(*plan);
    assert_eq!(
        scene.mount.take_delta(&mut scene.store).sessions_reset,
        [row]
    );

    // Virtual rebinds can recycle editors. Keyed swaps reject active text edits.
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly x: Int
export component Main() { col { text_input &editor(w: 120px)
    text(f"{x}") } }"#,
    )
    .unwrap();
    let mut scene = Scene::new(&bundle, "x", 1.into());
    let editor = scene.mount.named_node("editor").unwrap();
    let index = scene.mount.node_index(editor).unwrap();
    let _ = scene.mount.take_delta(&mut scene.store);
    scene.tree.retire_reset_occupant(editor).unwrap();
    scene
        .mount
        .recycle_node(&mut scene.tree, &mut scene.store, index);
    assert_eq!(
        scene.mount.take_delta(&mut scene.store).sessions_reset,
        [editor]
    );
}

#[test]
fn contrast_skin_stages_and_tracks_the_environment_on_entering_rows() {
    let source = ORDERS.replace(
        "when .hover { bg: #365787 } else when .selected { bg: #225eb4 }",
        "when .high_contrast { bg: #fff }",
    );
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let mut fast = Scene::new(&bundle, "orders", int_items(&[1]));
    let mut full = Scene::new(&bundle, "orders", int_items(&[1, 2]));
    full.force_cascade();
    let plan = fast.prepare(&[1, 2]);
    let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
        panic!()
    };
    assert_eq!(keyed.staged_nodes(), 7);
    fast.publish(*plan);
    let id = fast.tree.children(fast.table())[1];
    let idle = fast.tree.style(id).unwrap().background;
    for contrast in [true, false] {
        let env = crate::SurfaceEnvironment::new(ViewportMetrics::new([800., 600.]), 1., 1.)
            .with(|env| env.high_contrast = contrast);
        fast.environment(env);
        full.environment(env);
        fast.check(&mut full);
        assert_eq!(fast.tree.style(id).unwrap().background != idle, contrast);
    }
}

#[test]
fn incompatible_display_event_sites_stage_instead_of_failing_admission() {
    let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
    for mismatch in 0..4 {
        let mut scene = Scene::new(&bundle, "orders", int_items(&[1]));
        let event = &mut scene.mount.bundle.lifecycle.events.event_sites[0];
        match mismatch {
            0 => event.frame += 1,
            1 => event.node += 1,
            2 => event.theme_parent = None,
            _ => event.native = Some(0),
        }
        let plan = scene.prepare(&[1, 2]);
        let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
            panic!()
        };
        assert_eq!(keyed.staged_nodes(), 7);
        assert_eq!(scene.tree.children(scene.table()).len(), 1);
    }
    let mut scene = Scene::new(&bundle, "orders", int_items(&[1]));
    let events = &mut scene.mount.bundle.lifecycle.events;
    let scope = events.event_scope.take();
    let event = &events.event_sites[0];
    let (node, frame) = (event.node, event.frame);
    assert!(
        scene
            .mount
            .prepare_display_events(&[node], &[frame], &[12], vec![2])
            .unwrap()
            .is_none()
    );
    scene.mount.bundle.lifecycle.events.event_scope = scope;
}

#[test]
fn failed_display_commit_preserves_live_rows_and_allows_retry() {
    let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
    for fault in 0..4 {
        let mut scene = Scene::new(&bundle, "orders", int_items(&[1]));
        let _ = scene.mount.take_delta(&mut scene.store);
        let parent = scene.table();
        let row = scene.tree.children(parent)[0];
        let stamp = scene.tree.occupant_id(row).unwrap();
        let live_ids = |scene: &Scene| {
            scene
                .mount
                .bundle
                .nodes
                .iter()
                .map(|node| (node.node, node.identity(&scene.mount.bundle)))
                .collect::<Vec<_>>()
        };
        let before = live_ids(&scene);
        let generation = scene.mount.structure_generation();
        let counts = (
            scene.mount.bundle.nodes.live_len(),
            scene.mount.bundle.instances.live_len(),
        );
        let mut plan = scene.prepare(&[2, 3, 4]);
        let ReloadPayload::KeyedLoops(keyed) = &mut plan.payload else {
            panic!()
        };
        let (identities, frames, nodes) = keyed.display_slots_mut();
        let mut missing_routes = None;
        match fault {
            0 => {
                identities.pop();
            }
            1 => frames[1] += 1,
            2 => nodes[10] += 1,
            _ => {
                // No current sites to trip the older live-route check. The
                // prepared entering handlers still need a valid scope.
                let events = &mut scene.mount.bundle.lifecycle.events;
                missing_routes = Some((
                    events.event_scope.take(),
                    std::mem::take(&mut events.event_sites),
                ));
            }
        }
        assert!(
            scene
                .mount
                .publish_reconciliation(*plan, &mut scene.tree, &mut scene.store)
                .is_err()
        );
        assert_eq!(live_ids(&scene), before);
        if let Some((scope, sites)) = missing_routes {
            let events = &mut scene.mount.bundle.lifecycle.events;
            events.event_scope = scope;
            events.event_sites = sites;
        }
        assert_eq!(scene.tree.children(parent), [row]);
        assert!(stamp.is_live_in(&scene.tree));
        crate::runtime::mount::presentation_reload::tests::assert_matches_rebuild(
            &scene.mount,
            &bundle,
        );
        assert_eq!(scene.mount.structure_generation(), generation);
        assert_eq!(
            counts,
            (
                scene.mount.bundle.nodes.live_len(),
                scene.mount.bundle.instances.live_len()
            )
        );
        assert!(scene.mount.has_authored_event(row, "click"));
        let delta = scene.mount.take_delta(&mut scene.store);
        assert!(
            delta.spawned.is_empty() && delta.removed.is_empty() && delta.sessions_reset.is_empty()
        );
        scene
            .mount
            .flush(&mut scene.tree, &mut scene.store)
            .unwrap();
        assert_eq!(scene.tree.children(parent).len(), 3);
        for &id in scene.tree.children(parent) {
            assert!(scene.mount.has_authored_event(id, "click"));
        }
    }
}

#[test]
fn admission_rejects_unreplayed_frame_state() {
    use crate::runtime::mount::ParameterBinding;
    let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
    for case in 0..5 {
        let mut scene = Scene::new(&bundle, "orders", int_items(&[1]));
        let image = &mut scene.mount.bundle;
        let node = image.nodes.iter().find(|n| n.keyed_row).unwrap();
        let frame = &mut image.instances[node.instance];
        match case {
            0 => {
                frame.values.insert(99, 1.into());
            }
            1 => {
                frame.contexts.insert(99, 1.into());
            }
            2 => frame.actuals.push(ParameterBinding {
                read_only: false,
                source: 0,
                theme_parent: None,
                slot: 99,
                binding: node.props()[0].binding,
            }),
            3 => frame.provided.push(99),
            _ => frame.host_parameters.push(99),
        }
        let plan = scene.prepare(&[1, 2]);
        let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
            panic!("case {case}")
        };
        assert_eq!(keyed.staged_nodes(), 7, "case {case}");
    }
}

#[test]
fn display_body_rejects_unknown_constructs_and_native_port_payloads() {
    let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
    let scene = Scene::new(&bundle, "orders", int_items(&[1]));
    let image = &scene.mount.bundle;
    let mut templates = rom::Templates::read(&bundle).unwrap();
    let owner = templates.owners.get_mut(&image.instances[0].owner).unwrap();
    let body = image.scopes[0].flat_body(owner).unwrap();
    assert!(owner.supports_display_body(body.clone()));
    let original = owner.records[body.start].tag;
    owner.records[body.start].tag = rom::LET;
    assert!(!owner.supports_display_body(body.clone()));
    owner.records[body.start].tag = original;
    let i = body
        .clone()
        .find(|&i| {
            owner.records[i].tag == rom::NODE && owner.records[i].flags & rom::NODE_TEXT != 0
        })
        .unwrap();
    assert!(!owner.payload(&owner.records[i]).is_empty());
    owner.records[i].flags &= !rom::NODE_TEXT;
    assert!(!owner.supports_display_body(body));
}

#[test]
fn direct_text_bg_with_auto_hit_still_updates_pointer_filter() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly alert: Bool
export component Main() {
    col { text &label("Label", hit: .auto, bg: alert ? #ff0000 : #00000000) }
}"#,
    )
    .unwrap();
    let mut fast = Scene::new(&bundle, "alert", false.into());
    let mut full = Scene::new(&bundle, "alert", false.into());
    full.force_cascade();
    for alert in [true, false, true] {
        fast.update(alert.into());
        full.update(alert.into());
        fast.check(&mut full);
    }
}

#[test]
fn recycled_control_focus_mode_and_tab_index_rows_reset_sessions() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    col &table { for item in items key item {
        row { text(f"ctrl {item}") }
        row(tab_index: 0) { text(f"tab {item}") }
        row { text("Plain") }
    } }
}"#,
    )
    .unwrap();
    let mut scene = Scene::new(&bundle, "items", int_items(&[1]));
    let children = scene.tree.children(scene.table()).to_vec();
    let (ctrl_row, tab_row) = (children[0], children[1]);
    scene
        .tree
        .set_control_focus_mode(ctrl_row, Some(fret_core::FocusMode::All));
    let _ = scene.mount.take_delta(&mut scene.store);
    let plan = scene.prepare(&[2]);
    scene.publish(*plan);
    let mut reset = scene.mount.take_delta(&mut scene.store).sessions_reset;
    reset.sort_unstable();
    let mut expected = vec![ctrl_row, tab_row];
    expected.sort_unstable();
    assert_eq!(reset, expected);
}

const COMPONENTS: &str = r#"@fret(1)
struct Item { id: Int, status: Int }
extern readonly orders: List<Item>
extern readonly suffix: String
skin Card {
    w: 240px
    h: 48px
    pad_x: 8px
    align_y: .center
    bg: #234567
    border_bottom: { width: 1px, color: #fedcba }
    box_shadow: { offset_y: 2px, blur: 4px, color: #112233 }
    when .hover { bg: #456789 }
}
skin Pill { w: 100%
    h: 24px
    radius: 8px
    pad_x: 4px
    align_y: .center }
component Badge(status: Int, tail: String) {
    row(skin: Pill) { text(f"{status} {tail}") }
}
component CardRow(item: Item) {
    row(skin: Card) {
        text(f"{item.id}")
        Badge(status: item.status, tail: suffix)
    }
}
export component Main() { col &table { for item in orders key item.id { CardRow(item: item) } } }
"#;

fn orders(items: &[(i64, i64)]) -> UiValue {
    items
        .iter()
        .map(|&(id, status)| UiValue::List([id.into(), status.into()].into()))
        .collect::<Vec<_>>()
        .into()
}

fn component_scene(bundle: &FretBundle, items: &[(i64, i64)], suffix: &str, limit: usize) -> Scene {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("orders");
    let tail = store.path("suffix");
    assert!(store.set(path, orders(items)));
    assert!(store.set(tail, suffix.into()));
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[path, tail])
                .with_max_mount_nodes(limit)
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    Scene {
        tree,
        store,
        mount,
        path,
    }
}

#[test]
fn component_display_growth_recycle_and_argument_edges_match_cold() {
    let bundle = FretBundle::compile_single_module(COMPONENTS).unwrap();
    let mut scene = component_scene(&bundle, &[(1, 10)], "x", 16);
    for (items, recycled) in [([(1, 10), (2, 20)], 0), ([(3, 30), (2, 21)], 4)] {
        let parent = scene.table();
        let first = scene.tree.children(parent)[0];
        let stamp = scene.tree.occupant_id(first).unwrap();
        assert!(scene.store.set(scene.path, orders(&items)));
        let mut plan = scene
            .mount
            .prepare_structure(
                &mut scene.tree,
                &mut scene.store,
                None,
                None,
                Default::default(),
            )
            .unwrap()
            .unwrap();
        let ReloadPayload::KeyedLoops(keyed) = &mut plan.payload else {
            panic!("expected keyed plan")
        };
        assert_eq!(keyed.recycled_nodes().count(), recycled);
        if recycled == 0 {
            let (ids, frames, nodes) = keyed.display_slots_mut();
            assert_eq!((ids.len(), frames.len(), nodes.len()), (3, 3, 4));
        }
        scene.publish(*plan);
        assert_eq!(first, scene.tree.children(parent)[0]);
        assert_eq!(stamp.is_live_in(&scene.tree), recycled == 0);
        let mut fresh = component_scene(&bundle, &items, "x", 16);
        scene.check(&mut fresh);
        for (i, frame) in scene.mount.bundle.instances.indexed() {
            let other = &fresh.mount.bundle.instances[i];
            assert_eq!(frame.identity, other.identity);
            assert_eq!(frame.parameters, other.parameters);
        }
        for (i, node) in scene.mount.bundle.nodes.indexed() {
            assert_eq!(node.direct, fresh.mount.bundle.nodes[i].direct);
        }
        let target = usize::from(recycled == 0);
        let hovered = scene.tree.children(parent)[target];
        let idle = scene.tree.style(hovered).unwrap().background;
        for s in [&mut scene, &mut fresh] {
            let row = s.tree.children(s.table())[target];
            s.tree.set_pseudo_state(row, PseudoState::HOVERED, true);
            s.mount.flush(&mut s.tree, &mut s.store).unwrap();
        }
        scene.check(&mut fresh);
        assert_ne!(scene.tree.style(hovered).unwrap().background, idle);
        for s in [&mut scene, &mut fresh] {
            let row = s.tree.children(s.table())[target];
            s.tree.set_pseudo_state(row, PseudoState::HOVERED, false);
            s.mount.flush(&mut s.tree, &mut s.store).unwrap();
        }
        scene.check(&mut fresh);
        assert_eq!(scene.tree.style(hovered).unwrap().background, idle);
    }
    let tail = scene.store.path("suffix");
    assert!(scene.store.set(tail, "updated".into()));
    scene
        .mount
        .flush(&mut scene.tree, &mut scene.store)
        .unwrap();
    scene.check(&mut component_scene(
        &bundle,
        &[(3, 30), (2, 21)],
        "updated",
        16,
    ));
    scene.update(orders(&[(3, 31), (2, 22)]));
    scene.check(&mut component_scene(
        &bundle,
        &[(3, 31), (2, 22)],
        "updated",
        16,
    ));
    let row = scene.tree.children(scene.table())[1];
    let text = scene.tree.children(scene.tree.children(row)[1])[0];
    assert_eq!(
        scene.tree.text_content(text).unwrap().as_str(),
        "22 updated"
    );
    let before = scene.tree.children(scene.table()).to_vec();
    assert!(
        scene
            .store
            .set(scene.path, orders(&[(3, 31), (2, 22), (4, 40), (5, 50)]))
    );
    assert!(
        scene
            .mount
            .flush(&mut scene.tree, &mut scene.store)
            .is_err()
    );
    assert_eq!(scene.tree.children(scene.table()), before);
    assert_eq!(scene.mount.bundle.instances.live_len(), 7);
    scene.update(orders(&[(3, 31), (2, 23)]));
    assert_eq!(
        scene.tree.text_content(text).unwrap().as_str(),
        "23 updated"
    );
}

#[test]
fn order_item_display_append_and_vacant_rows_match_cold() {
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
struct Order { id: Int, number: String, avatar_idx: Int, status: Int, progress_px: Int }
extern readonly orders: List<Order>
fn avatar_color(index: Int) -> Color = index == 0 ? #c7d2fe : #fef3c7
fn status_bg(status: Int) -> Color = status == 0 ? #dcfce7 : #ffe4e6
fn status_fg(status: Int) -> Color = status == 0 ? #166534 : #9f1239
skin OrderRowSkin {
    w: 100%
    h: 52px
    pad_x: 24px
    align_y: .center
    bg: #fff
    border_bottom: { width: 1px, color: #f3f4f6 }
    when .hover { bg: #eef2ff }
}
skin StatusPillSkin {
    pad_x: 8px
    h: 24px
    radius: 12px
    align_y: .center
    box_shadow: { offset_y: 1px, blur: 2px, color: #112233 }
}
component OrderItem(order: Order) {
    row(skin: OrderRowSkin, hit: .opaque) @item_group {
        text(order.number, w: 116px, font_size: 14px, color: #6b7280, selectable: false, hit: .none)
        row(w: 300px, gap: 12px, align_y: .center, hit: .none) {
            row(w: 28px, h: 28px, radius: 14px, bg: avatar_color(order.avatar_idx), align_x: .center, align_y: .center, hit: .none) {
                text(f"{order.id}", font_weight: 600, hit: .none)
            }
            text(order.number, font_size: 0.875rem, hit: .none)
        }
        row(skin: StatusPillSkin, bg: status_bg(order.status), color: status_fg(order.status), hit: .none) {
            text(order.status == 0 ? "Paid" : "Pending", font_weight: 500, hit: .none)
        }
        frame(w: 1px * order.progress_px, h: 6px, radius: 3px, bg: #4f46e5, hit: .none, a11y: .decorative)
    }
}
export component Main() { col &table(w: 800px) { for order in orders key order.id { OrderItem(order: order) } } }
"#).unwrap();
    let items = |ids: &[i64]| {
        UiValue::from(
            ids.iter()
                .map(|&id| {
                    UiValue::List(
                        [
                            id.into(),
                            format!("Order {id}").into(),
                            (id % 2).into(),
                            (id % 3).into(),
                            (id + 10).into(),
                        ]
                        .into(),
                    )
                })
                .collect::<Vec<_>>(),
        )
    };
    let all: Vec<_> = (0..100).collect();
    let filtered: Vec<_> = all.iter().copied().filter(|i| i % 4 != 0).collect();
    let mut scene = Scene::new(&bundle, "orders", items(&all[..4]));
    for retained in [None, Some(filtered.as_slice()), Some(&all[48..52])] {
        if let Some(ids) = retained {
            scene.update(items(ids));
        }
        let high = scene.mount.bundle.nodes.len();
        let before = scene.tree.children(scene.table()).len();
        assert_eq!(before, retained.map_or(4, |ids| ids.len()));
        assert!(scene.store.set(scene.path, items(&all)));
        let mut plan = scene
            .mount
            .prepare_structure(
                &mut scene.tree,
                &mut scene.store,
                None,
                None,
                Default::default(),
            )
            .unwrap()
            .unwrap();
        let ReloadPayload::KeyedLoops(keyed) = &mut plan.payload else {
            panic!("expected a keyed append")
        };
        let (_, frames, nodes) = keyed.display_slots_mut();
        assert_eq!(frames.len(), (100 - before) * 2);
        assert_eq!(nodes.len(), (100 - before) * 9);
        if retained.is_some() {
            assert!(nodes.iter().all(|&index| index < high));
        }
        scene.publish(*plan);
        let mut cold = Scene::new(&bundle, "orders", items(&all));
        let target = if before == 75 { 96 } else { 99 };
        let hovered = scene.tree.children(scene.table())[target];
        let idle = scene.tree.style(hovered).unwrap().background;
        for hover in [false, true, false] {
            for s in [&mut scene, &mut cold] {
                let row = s.tree.children(s.table())[target];
                s.tree.set_pseudo_state(row, PseudoState::HOVERED, hover);
                s.mount.flush(&mut s.tree, &mut s.store).unwrap();
                s.tree
                    .layout(LayoutPass::new(ViewportMetrics::new([800., 5400.])));
                assert!(s.tree.is_item_group(row));
                let children = s.tree.children(row);
                for (i, &id) in children.iter().enumerate() {
                    let state = s.tree.pseudo_state(id);
                    assert_eq!(state.contains(PseudoState::FIRST_ITEM), i == 0);
                    assert_eq!(
                        state.contains(PseudoState::LAST_ITEM),
                        i + 1 == children.len()
                    );
                }
            }
            assert_eq!(scene.tree.style(hovered).unwrap().background != idle, hover);
            // Slot order may differ after filtering. Compare in rendered order.
            let mut work = vec![(scene.table(), cold.table())];
            let mut visited = 0;
            while let Some((a, b)) = work.pop() {
                visited += 1;
                let left = &scene.mount.bundle.nodes[scene.mount.node_index(a).unwrap()];
                let right = &cold.mount.bundle.nodes[cold.mount.node_index(b).unwrap()];
                assert_eq!(
                    left.identity(&scene.mount.bundle),
                    right.identity(&cold.mount.bundle)
                );
                assert_eq!(
                    scene.mount.bundle.instances[left.instance].identity,
                    cold.mount.bundle.instances[right.instance].identity
                );
                assert_eq!(scene.tree.style(a), cold.tree.style(b));
                assert_eq!(scene.tree.bounds(a), cold.tree.bounds(b));
                assert_eq!(scene.tree.is_item_group(a), cold.tree.is_item_group(b));
                assert_eq!(scene.tree.pseudo_state(a), cold.tree.pseudo_state(b));
                assert_eq!(
                    scene.tree.text_content(a).map(|s| s.as_str()),
                    cold.tree.text_content(b).map(|s| s.as_str())
                );
                assert_eq!(scene.tree.children(a).len(), cold.tree.children(b).len());
                work.extend(
                    scene
                        .tree
                        .children(a)
                        .iter()
                        .copied()
                        .zip(cold.tree.children(b).iter().copied()),
                );
            }
            assert_eq!(visited, 901);
        }
    }
}

#[test]
fn display_admission_stages_theme_metrics_and_guarded_properties() {
    for prop in [
        r#"text(f"{value}", font_size: $ui.body)"#,
        r#"text(f"{value}", color: $ui.ink)"#,
        r#"text(f"{value}") { when .hover { color: #fedcba } }"#,
    ] {
        let source = r#"@fret(1)
tokens Palette as ui { body: Length = 14px; ink: Color = #123456 }
extern readonly orders: List<Int>
component Item(value: Int) { PROP }
export component Main() { col &table { for order in orders key order { Item(value: order) } } }
"#
        .replace("PROP", prop);
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let mut scene = Scene::new(&bundle, "orders", int_items(&[1]));
        let plan = scene.prepare(&[1, 2]);
        let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
            panic!("expected a keyed append")
        };
        assert!(keyed.staged_nodes() > 0, "{prop}");
    }
}
