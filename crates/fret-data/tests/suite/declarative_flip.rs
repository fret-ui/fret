use fret_core::{
    FrameClockSample, NodeId, UiTree, WakeDemand,
    layout::{Length, ViewportMetrics},
    paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput, SurfaceFrameResult},
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{DrawList, Rect};

struct Scene {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    text: TextLayoutCache,
    paint: PaintCache,
    draw: DrawList,
    epoch: u64,
    now: u64,
}

impl Scene {
    fn new(source: &str, values: &[(&str, UiValue)]) -> Self {
        let bundle = FretBundle::compile_single_module(source).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let paths: Vec<_> = values
            .iter()
            .map(|(name, value)| {
                let path = store.path(name);
                assert!(store.set(path, value.clone()));
                path
            })
            .collect();
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        Self {
            tree,
            store,
            mount,
            text: TextLayoutCache::new(),
            paint: PaintCache::default(),
            draw: DrawList::default(),
            epoch: 0,
            now: 0,
        }
    }

    fn node(&self, name: &str) -> NodeId {
        self.mount.named_node(name).unwrap()
    }

    fn set(&mut self, name: &str, value: impl Into<UiValue>) {
        let path = self.store.path(name);
        assert!(self.store.set(path, value.into()));
        self.mount.flush(&mut self.tree, &mut self.store).unwrap();
    }

    fn frame(&mut self, dt: f32) -> SurfaceFrameResult {
        self.mount.flush(&mut self.tree, &mut self.store).unwrap();
        self.epoch += 1;
        self.now += (f64::from(dt) * 1e9).round() as u64;
        SurfaceFrame::new(
            &mut self.tree,
            &mut self.store,
            &mut self.text,
            &mut self.paint,
            &mut self.draw,
        )
        .finish_with_mount_context(
            SurfaceFrameInput::new(
                self.mount.root(),
                ViewportMetrics::new([400.0, 300.0]),
                1.0,
                0.0,
            )
            .with_clock(FrameClockSample {
                frame_epoch: self.epoch,
                monotonic_ns: self.now,
                dt_seconds: dt,
            }),
            &mut [&mut self.mount],
            (),
            |(), input, tree, text| input.layout(tree, text),
            |(), _, _, _| panic!("FLIP requested a feedback layout"),
            |()| None,
        )
        .unwrap()
    }

    fn keyed(&self, root: NodeId) -> Vec<NodeId> {
        let mut pending = vec![root];
        let mut nodes = Vec::new();
        while let Some(node) = pending.pop() {
            if self.tree.is_painted(node) && self.tree.shared_element_key(node).is_some() {
                nodes.push(node);
            }
            pending.extend_from_slice(self.tree.children(node));
        }
        nodes
    }
}

#[test]
fn keyed_order_sort_reuses_all_rows_and_parks_after_layout() {
    let source = r#"@fret(1)
extern readonly orders: List<Int>
export component Main() {
    col &table {
        for order in orders key order { row(h: 24px) { text(f"ID {order}") } }
    }
}
"#;
    let mut rows = (0..3000).map(UiValue::I64).collect::<Vec<_>>();
    let mut scene = Scene::new(source, &[("orders", rows.clone().into())]);
    scene.frame(0.);
    let table = scene.node("table");
    let mut expected = scene.tree.children(table).to_vec();
    assert_eq!(expected.len(), 3000);
    rows.reverse();
    expected.reverse();
    scene.set("orders", rows);
    assert_eq!(scene.mount.last_flush_node_count(), 0);
    assert_eq!(scene.tree.children(table), expected);
    scene.frame(0.);
    assert_eq!(scene.frame(0.).wake(), WakeDemand::Parked);
}

#[test]
fn sorted_record_components_keep_their_bindings_parked() {
    let source = r#"@fret(1)
struct Order { id: Int, title: String }
extern readonly orders: List<Order>
component OrderItem(order: Order) {
    row(h: 24px, bg: order.id == 1 ? #123456 : #abcdef) {
        text(order.title, w: 20px, hit: .none)
    }
}
export component Main() {
    col &table { for order in orders key order.id { OrderItem(order: order) } }
}
"#;
    let mut rows: Vec<UiValue> = (0..32)
        .map(|i| UiValue::from(vec![UiValue::I64(i), format!("Row {i}").into()]))
        .collect();
    let mut scene = Scene::new(source, &[("orders", rows.clone().into())]);
    scene.frame(0.);
    let table = scene.node("table");
    let mut expected = scene.tree.children(table).to_vec();
    rows.reverse();
    expected.reverse();
    scene.set("orders", rows);
    assert_eq!(scene.mount.last_flush_node_count(), 0);
    assert_eq!(scene.tree.children(table), expected);
    scene.frame(0.);
    assert_eq!(scene.frame(0.).wake(), WakeDemand::Parked);
}

const SAME_NODE: &str = r##"@fret(1)
extern readonly offset: Length = "offset"
extern readonly width: Length = "width"
export component Main() {
    row(w: 400px, h: 100px) {
        frame(w: offset, h: 20px)
        frame &marker(w: width, h: 20px, bg: #f00) @flip(duration: 160ms, curve: .linear, mode: .redraw) {
            frame &child(w: 4px, h: 4px)
        }
    }
}
"##;

fn same_node(source: &str) -> Scene {
    Scene::new(
        source,
        &[
            ("offset", Length::Px(0.0).into()),
            ("width", Length::Px(20.0).into()),
        ],
    )
}

fn close(actual: Rect, expected: Rect) {
    for (actual, expected) in [actual.x, actual.y, actual.width, actual.height]
        .into_iter()
        .zip([expected.x, expected.y, expected.width, expected.height])
    {
        assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
    }
}

#[test]
fn first_frame_is_settled_and_both_modes_preserve_crisp_or_scaled_children() {
    for mode in ["redraw", "scale"] {
        let mut scene = same_node(&SAME_NODE.replace(".redraw", &format!(".{mode}")));
        scene.frame(0.0);
        let node = scene.node("marker");
        let child = scene.node("child");
        assert_eq!(scene.tree.flip_state(node), None);
        close(
            scene.tree.paint_bounds(node).unwrap(),
            Rect::new(0.0, 0.0, 20.0, 20.0),
        );
        scene.set("offset", Length::Px(100.0));
        scene.set("width", Length::Px(80.0));
        scene.frame(0.0);
        assert!(scene.tree.flip_state(node).is_some());
        close(
            scene.tree.paint_bounds(node).unwrap(),
            Rect::new(0.0, 0.0, 20.0, 20.0),
        );
        let width = scene.tree.paint_bounds(child).unwrap().width;
        assert!((width - if mode == "redraw" { 4.0 } else { 1.0 }).abs() < 0.01);
        scene.frame(0.08);
        close(
            scene.tree.paint_bounds(node).unwrap(),
            Rect::new(50.0, 0.0, 50.0, 20.0),
        );
        scene.frame(0.08);
        close(
            scene.tree.paint_bounds(node).unwrap(),
            Rect::new(100.0, 0.0, 80.0, 20.0),
        );
        assert_eq!(scene.tree.flip_state(node), None);
        assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
    }
}

#[test]
fn rapid_reversal_keeps_position_and_velocity_then_parks_without_allocations() {
    let mut scene = same_node(SAME_NODE);
    scene.frame(0.0);
    let node = scene.node("marker");
    scene.set("offset", Length::Px(100.0));
    scene.frame(0.0);
    scene.frame(0.04);
    let before = scene.tree.paint_bounds(node).unwrap();
    let velocity = scene.tree.flip_state(node).unwrap().velocity();
    scene.set("offset", Length::Px(0.0));
    scene.frame(0.0);
    close(scene.tree.paint_bounds(node).unwrap(), before);
    assert_eq!(scene.tree.flip_state(node).unwrap().velocity(), velocity);
    scene.tree.track_layout_solves(true);
    scene.frame(0.01);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..24 {
            scene.frame(0.01);
        }
        for _ in 0..120 {
            assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(scene.tree.layout_solve_count(), 0);
    assert_eq!(scene.tree.flip_state(node), None);
}

const ITEMS: &str = r##"@fret(1)
extern readonly selected: Int = "selected"
component Choices(value: Int) {
    row(w: 200px, h: 40px) {
        for item in [1, 2] key item {
            frame(w: 100px, h: 40px) {
                if value == item {
                    frame(w: 20px, h: 4px, bg: #f00) @flip(key: "selection", duration: 160ms, curve: .linear)
                }
            }
        }
    }
}
export component Main() { Choices(value: selected) }
"##;

#[test]
fn constant_key_hands_off_across_loop_items_without_a_first_frame_fly_in() {
    let mut scene = Scene::new(ITEMS, &[("selected", UiValue::I64(1))]);
    scene.frame(0.0);
    let first = scene.keyed(scene.mount.root())[0];
    assert_eq!(scene.tree.flip_state(first), None);
    let key = scene.tree.shared_element_key(first);
    let before = scene.tree.paint_bounds(first).unwrap();
    scene.set("selected", UiValue::I64(2));
    scene.frame(0.0);
    let second = scene.keyed(scene.mount.root())[0];
    assert_ne!(first, second);
    assert_eq!(scene.tree.shared_element_key(second), key);
    close(scene.tree.paint_bounds(second).unwrap(), before);
    scene.frame(0.08);
    assert!((scene.tree.paint_bounds(second).unwrap().x - 50.0).abs() < 0.01);
    let before = scene.tree.paint_bounds(second).unwrap();
    scene.set("selected", UiValue::I64(1));
    scene.frame(0.0);
    let returned = scene.keyed(scene.mount.root())[0];
    close(scene.tree.paint_bounds(returned).unwrap(), before);
    scene.frame(0.16);
    assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
}

#[test]
fn sibling_component_instances_do_not_share_selection_keys() {
    let source = ITEMS.replace(
        "Choices(value: selected) }",
        "col { Choices(value: selected); Choices(value: selected) } }",
    );
    let mut scene = Scene::new(&source, &[("selected", UiValue::I64(1))]);
    scene.frame(0.0);
    let nodes = scene.keyed(scene.mount.root());
    assert_eq!(nodes.len(), 2);
    assert_ne!(
        scene.tree.shared_element_key(nodes[0]),
        scene.tree.shared_element_key(nodes[1])
    );
    let initial: Vec<_> = nodes
        .iter()
        .map(|&node| {
            (
                scene.tree.shared_element_key(node),
                scene.tree.paint_bounds(node).unwrap(),
            )
        })
        .collect();
    scene.set("selected", UiValue::I64(2));
    scene.frame(0.0);
    for node in scene.keyed(scene.mount.root()) {
        let (_, bounds) = initial
            .iter()
            .find(|(key, _)| *key == scene.tree.shared_element_key(node))
            .unwrap();
        close(scene.tree.paint_bounds(node).unwrap(), *bounds);
    }
}

#[test]
fn tree_and_surface_reduced_motion_snap_running_and_future_flights() {
    for surface in [false, true] {
        let mut scene = same_node(SAME_NODE);
        scene.frame(0.0);
        let node = scene.node("marker");
        scene.set("offset", Length::Px(100.0));
        scene.frame(0.0);
        scene.frame(0.04);
        assert!(scene.tree.flip_state(node).is_some());
        if surface {
            let mut environment =
                SurfaceEnvironment::new(ViewportMetrics::new([400.0, 300.0]), 1.0, 1.0);
            environment.reduced_motion = Some(true);
            scene.mount.set_surface_environment(environment);
        } else {
            scene.tree.set_reduced_motion(true);
        }
        scene.frame(0.0);
        assert_eq!(scene.tree.flip_state(node), None);
        close(
            scene.tree.paint_bounds(node).unwrap(),
            Rect::new(100.0, 0.0, 20.0, 20.0),
        );
        scene.set("offset", Length::Px(200.0));
        scene.frame(0.0);
        assert_eq!(scene.tree.flip_state(node), None);
        close(
            scene.tree.paint_bounds(node).unwrap(),
            Rect::new(200.0, 0.0, 20.0, 20.0),
        );
        assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
    }
}

#[test]
fn both_reload_paths_preserve_flights_and_clear_removed_directives() {
    for streaming in [false, true] {
        let source = SAME_NODE.replace("@flip(duration:", r#"@flip(key: "selection", duration:"#);
        let mut scene = same_node(&source);
        scene.frame(0.0);
        let node = scene.node("marker");
        scene.set("offset", Length::Px(100.0));
        scene.frame(0.0);
        scene.frame(0.04);
        let before = scene.tree.flip_state(node).unwrap();
        let key = scene.tree.shared_element_key(node);
        for remove in [false, true] {
            let replacement = if remove {
                source.replace(
                    r#"@flip(key: "selection", duration: 160ms, curve: .linear, mode: .redraw)"#,
                    "",
                )
            } else {
                source.replace("#f00", "#0f0")
            };
            let bundle = FretBundle::compile_single_module(&replacement).unwrap();
            let paths = ["offset", "width"].map(|name| scene.store.path(name));
            let options = BundleMountOptions::default().with_extern_paths(&paths);
            if streaming {
                scene
                    .mount
                    .reload_streaming(&bundle, "Main", &mut scene.tree, &mut scene.store, options)
                    .unwrap();
            } else {
                scene
                    .mount
                    .reload(&bundle, "Main", &mut scene.tree, &mut scene.store, options)
                    .unwrap();
            }
            assert_eq!(scene.node("marker"), node);
            if remove {
                assert_eq!(scene.tree.shared_element_key(node), None);
                assert_eq!(scene.tree.flip_state(node), None);
                scene.set("offset", Length::Px(200.0));
                scene.frame(0.0);
                assert_eq!(scene.tree.flip_state(node), None);
                assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
            } else {
                assert_eq!(scene.tree.shared_element_key(node), key);
                assert_eq!(scene.tree.flip_state(node), Some(before));
            }
        }
    }
}

#[test]
fn node_and_component_root_attachments_install_before_geometry_changes() {
    for directive in [
        r#"frame &marker(w: width, h: 20px, bg: #f00, @flip(duration: 160ms, curve: .linear))"#,
        r#"Marker &marker(w: width, @flip(duration: 160ms, curve: .linear))"#,
        r#"frame &marker(w: width, h: 20px, bg: #f00) @flip(duration: 160ms, curve: .linear, mode: .redraw)"#,
        r#"Marker &marker(w: width) @flip(duration: 160ms, curve: .linear)"#,
    ] {
        let source = SAME_NODE
            .replace(
                "export component Main()",
                "component Marker(w: Length) { frame(w: w, h: 20px, bg: #f00) }\nexport component Main()",
            )
            .replace(
                r#"frame &marker(w: width, h: 20px, bg: #f00) @flip(duration: 160ms, curve: .linear, mode: .redraw)"#,
                directive,
            )
            .replace(" {\n            frame &child(w: 4px, h: 4px)\n        }", "");
        let mut scene = same_node(&source);
        scene.frame(0.0);
        let node = scene.node("marker");
        assert_eq!(scene.tree.flip_state(node), None);
        let before = scene.tree.paint_bounds(node).unwrap();
        scene.set("offset", Length::Px(100.0));
        scene.frame(0.0);
        assert!(scene.tree.flip_state(node).is_some());
        close(scene.tree.paint_bounds(node).unwrap(), before);
        scene.frame(0.16);
        assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
    }
}

#[test]
fn hidden_items_keep_their_keys_and_handoff_only_to_a_visible_arrival() {
    let source = ITEMS.replace(
        r##"if value == item {
                    frame(w: 20px, h: 4px, bg: #f00) @flip(key: "selection", duration: 160ms, curve: .linear)
                }"##,
        r##"frame(w: 20px, h: 4px, bg: #f00, display: value == item ? .auto : .none)
                    @flip(key: "selection", duration: 160ms, curve: .linear)"##,
    );
    assert_ne!(source, ITEMS);
    let mut scene = Scene::new(&source, &[("selected", UiValue::I64(1))]);
    scene.frame(0.0);
    let first = scene.keyed(scene.mount.root())[0];
    let key = scene.tree.shared_element_key(first);
    let before = scene.tree.paint_bounds(first).unwrap();
    scene.set("selected", UiValue::I64(0));
    let hidden = scene.frame(0.0);
    assert!(scene.keyed(scene.mount.root()).is_empty());
    assert!(scene.tree.kind(first).is_some());
    assert_eq!(scene.tree.shared_element_key(first), key);
    assert_eq!(scene.tree.flip_state(first), None);
    assert_eq!(hidden.wake(), WakeDemand::Parked);
    scene.set("selected", UiValue::I64(2));
    scene.frame(0.0);
    let second = scene.keyed(scene.mount.root())[0];
    assert_eq!(scene.tree.shared_element_key(second), key);
    close(scene.tree.paint_bounds(second).unwrap(), before);
    scene.frame(0.16);
    close(
        scene.tree.paint_bounds(second).unwrap(),
        Rect::new(100.0, 0.0, 20.0, 4.0),
    );
    assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
}

#[test]
fn reload_rekey_uses_the_new_namespace_without_restarting_settled_geometry() {
    for streaming in [false, true] {
        let source = SAME_NODE.replace("@flip(duration:", r#"@flip(key: "selection", duration:"#);
        let mut scene = same_node(&source);
        scene.frame(0.0);
        let node = scene.node("marker");
        let key = scene.tree.shared_element_key(node).unwrap();
        let replacement =
            FretBundle::compile_single_module(&source.replace("selection", "other")).unwrap();
        let paths = ["offset", "width"].map(|name| scene.store.path(name));
        let options = BundleMountOptions::default().with_extern_paths(&paths);
        if streaming {
            scene
                .mount
                .reload_streaming(
                    &replacement,
                    "Main",
                    &mut scene.tree,
                    &mut scene.store,
                    options,
                )
                .unwrap();
        } else {
            scene
                .mount
                .reload(
                    &replacement,
                    "Main",
                    &mut scene.tree,
                    &mut scene.store,
                    options,
                )
                .unwrap();
        }
        scene.frame(0.0);
        assert_ne!(scene.tree.shared_element_key(node), Some(key));
        assert!(scene.tree.shared_element_key(node).is_some());
        assert_eq!(scene.tree.flip_state(node), None);
        scene.set("offset", Length::Px(100.0));
        scene.frame(0.0);
        close(
            scene.tree.paint_bounds(node).unwrap(),
            Rect::new(0.0, 0.0, 20.0, 20.0),
        );
        scene.frame(0.16);
        assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked);
    }
}

#[test]
fn component_instances_created_by_an_outer_loop_still_have_distinct_keys() {
    let source = ITEMS.replace(
        "Choices(value: selected) }",
        "col { for group in [1, 2] key group { Choices(value: selected) } } }",
    );
    let mut scene = Scene::new(&source, &[("selected", UiValue::I64(1))]);
    scene.frame(0.0);
    let nodes = scene.keyed(scene.mount.root());
    assert_eq!(nodes.len(), 2);
    assert_ne!(
        scene.tree.shared_element_key(nodes[0]),
        scene.tree.shared_element_key(nodes[1])
    );
    scene.set("selected", UiValue::I64(2));
    scene.frame(0.0);
    for node in scene.keyed(scene.mount.root()) {
        assert!(scene.tree.flip_state(node).is_some());
        assert!(scene.tree.paint_bounds(node).unwrap().x.abs() < 0.01);
    }
}

#[test]
fn dynamic_skin_transforms_yield_to_the_nodes_flip() {
    for option in [
        "phase: .enter",
        "phase: .exit",
        "iterations: .infinite",
        "reduced_motion: .keep",
    ] {
        let source = format!(
            r#"@fret(1)
extern readonly flag: Bool = "flag"
extern readonly width: Length = "width"
keyframes fade {{ from {{ x: 0px }} to {{ x: 10px }} }}
skin Arrival {{ @animation(track: "fade", frames: fade, duration: 400ms, {option}) }}
skin Plain {{ opacity: 1 }}
export component Main() {{ stack {{ frame &marker(skin: flag ? Arrival : Plain, w: width, h: 20px) @flip(duration: 100ms) }} }}
"#
        );
        let mut scene = Scene::new(
            &source,
            &[
                ("flag", UiValue::Bool(false)),
                ("width", UiValue::Length(Length::Px(20.0))),
            ],
        );
        scene.frame(0.0);
        let marker = scene.node("marker");
        scene.set("flag", true);
        scene.set("width", Length::Px(100.0));
        scene.frame(0.0);
        assert!(scene.tree.flip_state(marker).is_some());
        assert!(!scene.tree.animation_running(marker));
        scene.frame(0.15);
        assert_eq!(scene.frame(0.0).wake(), WakeDemand::Parked, "{option}");
        assert!(!scene.tree.can_retain_exit(marker));
    }
}

#[test]
fn controller_flip_namespace_isolates_generic_skin_parts_nested_controllers_and_hot_reload() {
    use fret_data::{patch::CustomTagSpec, schema::PartSpec};

    const DIALOG_PARTS: [PartSpec; 2] = [
        PartSpec::required("content").with_max_count(1),
        PartSpec::optional("close"),
    ];
    const TABS_PARTS: [PartSpec; 2] = [PartSpec::at_least("tab", 1), PartSpec::optional("panel")];
    let tags = [
        CustomTagSpec::new("custom_dialog", &[]).with_parts(&DIALOG_PARTS),
        CustomTagSpec::new("custom_tabs", &[]).with_parts(&TABS_PARTS),
    ];

    let source = r##"@fret(1)
extern readonly selected: Int = "selected"
component CustomPill(active: Bool) {
    row(w: 80px, h: 30px) as export part surface: Skin<Paint> {
        if active {
            frame(w: 20px, h: 4px, bg: #f00) @flip(key: "selection", duration: 160ms, curve: .linear)
        }
    }
}
component DialogHost() wraps custom_dialog {
    custom_dialog(w: 240px, h: 120px) {
        col(w: 240px, h: 120px) as export part content: Skin<Paint> {
            slot
        }
    }
}
component TabTrigger(active: Bool) {
    row(w: 80px, h: 30px) as export part tab: Skin<Paint> {
        if active {
            frame(w: 20px, h: 4px, bg: #0f0) @flip(key: "selection", duration: 160ms, curve: .linear)
        }
    }
}
component TabsHost() wraps custom_tabs {
    custom_tabs(w: 240px, h: 40px) {
        row(w: 240px, h: 40px) {
            slot
        }
    }
}
export component Main() {
    col(w: 320px, h: 240px) {
        DialogHost() {
            CustomPill(active: selected == 1)
            CustomPill(active: selected == 1)
        }
        TabsHost() {
            TabTrigger(active: selected == 1)
            TabTrigger(active: selected == 2)
            DialogHost() {
                TabTrigger(active: selected == 1)
            }
        }
        TabsHost() {
            TabTrigger(active: selected == 1)
        }
    }
}
"##;

    let bundle = FretBundle::compile_single_module_with_tags(source, &tags).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let selected_path = store.path("selected");
    assert!(store.set(selected_path, UiValue::I64(1)));
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[selected_path])
                .with_tags(&tags),
        )
        .unwrap();
    let mut scene = Scene {
        tree,
        store,
        mount,
        text: TextLayoutCache::new(),
        paint: PaintCache::default(),
        draw: DrawList::default(),
        epoch: 0,
        now: 0,
    };
    scene.frame(0.0);

    // Collect keyed FLIP nodes in tree order:
    // 0, 1 = the two sibling CustomPills inside DialogHost (generic `surface` part)
    // 2    = TabTrigger #1 inside outer TabsHost #1
    // 3    = TabTrigger nested inside DialogHost inside TabsHost #1
    // 4    = TabTrigger inside sibling TabsHost #2
    let mut initial = Vec::new();
    let mut stack = vec![scene.mount.root()];
    while let Some(node) = stack.pop() {
        if scene.tree.is_painted(node) && scene.tree.shared_element_key(node).is_some() {
            initial.push(node);
        }
        for &child in scene.tree.children(node).iter().rev() {
            stack.push(child);
        }
    }
    assert_eq!(initial.len(), 5, "expected 5 keyed FLIP markers");
    let keys: Vec<_> = initial
        .iter()
        .map(|&n| scene.tree.shared_element_key(n).unwrap())
        .collect();

    // 1. Two sibling CustomPills with generic `as export part surface` inside one DialogHost
    //    MUST stay isolated (distinct keys).
    assert_ne!(
        keys[0], keys[1],
        "sibling custom components with `as export part surface` must not share DialogHost FLIP namespace"
    );
    // 2. TabTrigger nested inside an inner DialogHost MUST NOT leap over DialogHost into outer TabsHost #1.
    assert_ne!(
        keys[3], keys[2],
        "nested DialogHost boundary must isolate inner TabTrigger from outer TabsHost"
    );
    // 3. Separate sibling TabsHost instances MUST stay isolated from one another.
    assert_ne!(
        keys[4], keys[2],
        "separate TabsHost instances must not share FLIP keys"
    );

    // 4. Switching selected 1 -> 2 hands off within TabsHost #1 using the SAME controller key!
    let tabs1_key = keys[2];
    scene.set("selected", UiValue::I64(2));
    scene.frame(0.0);
    let after_switch = scene.keyed(scene.mount.root());
    assert_eq!(after_switch.len(), 1);
    assert_eq!(
        scene.tree.shared_element_key(after_switch[0]),
        Some(tabs1_key),
        "sibling TabTriggers inside the same TabsHost must share controller FLIP key"
    );
    assert!(
        scene.tree.flip_state(after_switch[0]).is_some(),
        "TabsHost #1 must animate FLIP handoff across TabTrigger instances"
    );

    // 5. Hot-reload (both full & streaming) keeps CustomPills isolated and TabsHost #1 shared.
    scene.set("selected", UiValue::I64(1));
    scene.frame(0.2);
    for streaming in [false, true] {
        let replacement = FretBundle::compile_single_module_with_tags(source, &tags).unwrap();
        let extern_paths = [selected_path];
        let options = BundleMountOptions::default()
            .with_extern_paths(&extern_paths)
            .with_tags(&tags);
        if streaming {
            scene
                .mount
                .reload_streaming(
                    &replacement,
                    "Main",
                    &mut scene.tree,
                    &mut scene.store,
                    options,
                )
                .unwrap();
        } else {
            scene
                .mount
                .reload(
                    &replacement,
                    "Main",
                    &mut scene.tree,
                    &mut scene.store,
                    options,
                )
                .unwrap();
        }
        scene.frame(0.0);
        let mut post = Vec::new();
        let mut stack = vec![scene.mount.root()];
        while let Some(node) = stack.pop() {
            if scene.tree.is_painted(node) && scene.tree.shared_element_key(node).is_some() {
                post.push(node);
            }
            for &child in scene.tree.children(node).iter().rev() {
                stack.push(child);
            }
        }
        assert_eq!(post.len(), 5);
        assert_ne!(
            scene.tree.shared_element_key(post[0]),
            scene.tree.shared_element_key(post[1]),
            "reload(streaming={streaming}) must preserve sibling CustomPill isolation"
        );
        assert_ne!(
            scene.tree.shared_element_key(post[3]),
            scene.tree.shared_element_key(post[2]),
            "reload(streaming={streaming}) must preserve nested DialogHost isolation"
        );
    }
}

#[test]
fn shared_flip_composes_with_enter_and_freezes_during_exit() {
    let source=ITEMS.replace("component Choices",r#"keyframes fade_in { from { opacity: 0 } to { opacity: 1 } }
keyframes fade_out { from { opacity: 1 } to { opacity: 0 } }
component Choices"#).replace("curve: .linear)", r#"curve: .linear)
        @animation(track: "appear", frames: fade_in, duration: 160ms, phase: .enter, curve: .linear)
        @animation(track: "leave", frames: fade_out, duration: 160ms, phase: .exit, curve: .linear)"#);
    let mut scene = Scene::new(&source, &[("selected", UiValue::I64(1))]);
    assert!(scene.tree.reserve_exit_snapshots(2));
    scene.frame(0.0);
    scene.frame(0.2);
    scene.set("selected", UiValue::I64(2));
    scene.frame(0.0);
    let second = scene
        .keyed(scene.mount.root())
        .into_iter()
        .find(|&n| !scene.tree.is_exiting_snapshot(n))
        .unwrap();
    assert!(scene.tree.flip_state(second).is_some());
    scene.frame(0.08);
    let mid = scene.tree.paint_bounds(second).unwrap();
    assert!((mid.x - 50.).abs() < 0.01, "{mid:?}");
    let opacity = scene.tree.style(second).unwrap().opacity;
    assert!((opacity - 0.5).abs() < 0.01, "{opacity}");
    scene.set("selected", UiValue::I64(0));
    scene.frame(0.0);
    assert!(scene.tree.is_exiting_snapshot(second));
    assert!(scene.tree.flip_state(second).is_none());
    close(scene.tree.paint_bounds(second).unwrap(), mid);
    let start = scene.tree.style(second).unwrap().opacity;
    scene.frame(0.04);
    close(scene.tree.paint_bounds(second).unwrap(), mid);
    assert!(scene.tree.style(second).unwrap().opacity < start);
    scene.tree.set_reduced_motion(true);
    scene.frame(0.0);
    assert!(!scene.tree.is_exiting_snapshot(second));
    assert!(!scene.tree.animation_running(second));
}
