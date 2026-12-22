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
        SurfaceFrame {
            tree: &mut self.tree,
            store: &mut self.store,
            text: &mut self.text,
            paint_cache: &mut self.paint,
            draw_list: &mut self.draw,
        }
        .finish_with_bundle_context(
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
        assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
    let velocity = scene.tree.flip_state(node).unwrap().velocity;
    scene.set("offset", Length::Px(0.0));
    scene.frame(0.0);
    close(scene.tree.paint_bounds(node).unwrap(), before);
    assert_eq!(scene.tree.flip_state(node).unwrap().velocity, velocity);
    scene.tree.track_layout_solves(true);
    scene.frame(0.01);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..24 {
            scene.frame(0.01);
        }
        for _ in 0..120 {
            assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
    assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
        assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
                assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
        assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
    assert_eq!(hidden.wake, WakeDemand::Parked);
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
    assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
        assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked);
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
fn dynamic_skin_lifecycles_yield_to_the_nodes_flip() {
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
keyframes fade {{ from {{ opacity: 0 }} to {{ opacity: 1 }} }}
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
        assert_eq!(scene.frame(0.0).wake, WakeDemand::Parked, "{option}");
        assert!(!scene.tree.can_retain_exit(marker));
    }
}
