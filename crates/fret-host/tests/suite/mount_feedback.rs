use fret_base::{BaseRuntime, CONTROL_TAGS, ControlKind, UiSurfaceRuntime};
use fret_core::{
    ChangeSource, EventKind, NodeId, UiTree,
    layout::ViewportMetrics,
    paint::{PaintOverlay, PaintOverlayContext},
    text::TextLayoutCache,
};
use fret_data::{
    BlueprintError, DataStore,
    blueprint::parse_blueprint_with_tags,
    frame::SurfaceFrameInput,
    parse_blueprint,
    patch::{MountDelta, MountOptions},
    runtime::MountedBundle,
};
use fret_host::{HostApp, SurfaceId, session::HostedSurface};

use fret_render::{DrawList, Rect};
#[path = "../../src/shell/test_support/panels.rs"]
mod panels;
use panels::{KIT_PANEL, Panels, SOURCE, fixture};

struct PanelOverlay {
    panel: NodeId,
    painted_height: Option<f32>,
}

impl PaintOverlay for PanelOverlay {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.panel).then_some(bounds)
    }

    fn paint(&mut self, _: &UiTree, context: PaintOverlayContext, _: &mut DrawList) {
        self.painted_height = Some(context.bounds.height);
    }
}

#[test]
fn hosted_surface_dispatches_tracked_mounts_before_layout_and_overlay() {
    let (mut ui, mut mount, input, panel) =
        fixture(parse_blueprint_with_tags(SOURCE, &[KIT_PANEL]).unwrap());
    let mut text = TextLayoutCache::new();
    let mut panels = Panels::default();
    ui.flush_with_mount_deltas(&mut text, [&mut mount], panels.receive())
        .unwrap();
    assert_eq!(panels.heights.get(&panel), Some(&12));
    assert_eq!(mount.take_delta(&mut ui.store), MountDelta::default());

    let height = ui.store.key::<i64>("height");
    assert!(ui.store.set_typed(height, 24));
    ui.step_with_mount_deltas(input, &mut text, [&mut mount], panels.receive())
        .unwrap();
    assert_eq!(panels.heights.get(&panel), Some(&24));
    assert_eq!(ui.tree.bounds(panel).unwrap().height, 24.0);

    let mut overlay = PanelOverlay {
        panel,
        painted_height: None,
    };
    assert!(ui.store.set_typed(height, 32));
    assert!(
        ui.step_with_overlay_and_mount_deltas(
            input,
            &mut text,
            [&mut mount],
            &mut overlay,
            panels.receive(),
        )
        .unwrap()
        .repainted
    );
    assert_eq!(overlay.painted_height, Some(32.0));

    let visible = ui.store.key::<bool>("visible");
    assert!(ui.store.set_typed(visible, false));
    ui.step_with_mount_deltas(input, &mut text, [&mut mount], panels.receive())
        .unwrap();
    assert!(panels.heights.is_empty());
    assert!(ui.tree.kind(panel).is_none());
}

fn input(ui: &HostedSurface, width: f32) -> SurfaceFrameInput {
    SurfaceFrameInput::new(ui.root, ViewportMetrics::new([width, 180.0]), 1.0, 0.0)
}

#[test]
fn structural_feedback_delivers_external_mount_deltas() {
    #[derive(Debug, Default)]
    struct Changes {
        spawned: Vec<NodeId>,
        removed: Vec<NodeId>,
        parts_changed: Vec<NodeId>,
    }

    struct CustomMount {
        mount: MountedBundle,
        feedback: Vec<Changes>,
    }

    impl HostApp for CustomMount {
        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            let feedback = runtime.is_layout_feedback();
            runtime.flush_with_mount_deltas([&mut self.mount], |_, _, _, delta| {
                if feedback {
                    self.feedback.push(Changes {
                        spawned: delta.spawned.clone(),
                        removed: delta.removed.clone(),
                        parts_changed: delta.parts_changed.clone(),
                    });
                }
            })
        }
    }

    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mount = parse_blueprint(
        r#"@fret(1)
action activated()
export component Main() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &button(w: 20px, h: 12px) { on click => emit activated() }
        toggle &toggle(value: false) {
            if container.w > 100px { frame &wide(w: 40px, h: 20px) @wire(headless::Toggle::Trigger) as part trigger }
            else { frame &narrow(w: 20px, h: 20px) @wire(headless::Toggle::Trigger) as part trigger }
        }
    }
}
"#,
    )
    .unwrap()
    .compile(CONTROL_TAGS)
    .unwrap()
    .mount(
        &mut tree,
        &mut store,
        "Main",
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    controls.attach(&mut tree, &mut store, &mount).unwrap();
    let root = mount.root();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let mut app = CustomMount {
        mount,
        feedback: Vec::new(),
    };
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SurfaceId::ROOT, input(&ui, 80.0), &mut text, &mut app)
        .unwrap();
    app.feedback.clear();
    let narrow = app.mount.named_node("narrow").unwrap();
    let toggle = app.mount.named_node("toggle").unwrap();
    assert!(ui.tree.trigger(
        app.mount.named_node("button").unwrap(),
        &EventKind::Click,
        ChangeSource::Programmatic
    ));
    ui.layout_with_app(SurfaceId::ROOT, input(&ui, 160.0), &mut text, &mut app)
        .unwrap();
    let wide = app.mount.named_node("wide").unwrap();
    let [changes] = app.feedback.as_slice() else {
        panic!("{:?}", app.feedback)
    };
    assert!(changes.spawned.contains(&wide));
    assert!(changes.removed.contains(&narrow));
    assert!(
        changes
            .parts_changed
            .iter()
            .all(|&node| ui.tree.kind(node).is_some())
    );
    assert!(ui.controls.part_owner(narrow).is_none());
    assert_eq!(
        ui.controls.part_owner(wide).unwrap().control,
        ui.controls.control(toggle).unwrap()
    );
    assert!(ui.tree.has_input_output());
}

#[test]
fn removing_host_slot_retires_child_mount_and_flushes_later_sibling() {
    let parent_module = parse_blueprint(
        r#"
            @fret(1)

            extern readonly show_child: Bool = "show_child"
            export component Main() {
                if show_child {
                    host_slot &child(key: "child")
                }
                host_slot &sibling(key: "sibling")
            }
            "#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let toggle = *CONTROL_TAGS.iter().find(|tag| tag.tag == "toggle").unwrap();
    let panel_module = parse_blueprint_with_tags(
        r#"
            @fret(1)

            extern readonly height: Int = "height"
            export component Main() {
                kit_panel(w: 80dp, panel_height: height)
                toggle(w: 80dp, h: 8dp) {
                    button @wire(headless::Toggle::Trigger) as part trigger
                }
            }
            "#,
        &[KIT_PANEL, toggle],
    )
    .unwrap()
    .compile(&[KIT_PANEL, toggle])
    .unwrap();
    for child_first in [false, true] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let show_child = store.key::<bool>("show_child");
        let height = store.key::<i64>("height");
        assert!(store.set_typed(show_child, true));
        assert!(store.set_typed(height, 12));
        let mut parent = parent_module
            .mount(&mut tree, &mut store, "Main", MountOptions::default())
            .unwrap();
        let options = || MountOptions {
            track_changes: true,
            ..Default::default()
        };
        let mut child = panel_module
            .mount(&mut tree, &mut store, "Main", options())
            .unwrap();
        let mut sibling = panel_module
            .mount(&mut tree, &mut store, "Main", options())
            .unwrap();
        let child_panel = tree.children(child.root())[0];
        let child_toggle = tree.children(child.root())[1];
        let sibling_panel = tree.children(sibling.root())[0];
        let sibling_toggle = tree.children(sibling.root())[1];
        tree.append_child(parent.host_slot("child").unwrap(), child.root())
            .unwrap();
        tree.append_child(parent.host_slot("sibling").unwrap(), sibling.root())
            .unwrap();
        let mut ui = HostedSurface::new(tree, store, Default::default(), parent.root());
        let mut text = TextLayoutCache::new();
        let input = SurfaceFrameInput::new(ui.root, ViewportMetrics::new([96.0, 80.0]), 1.0, 0.0);
        let mut panels = Panels::default();
        for mount in [&mut child, &mut sibling] {
            ui.controls
                .attach(&mut ui.tree, &mut ui.store, mount)
                .unwrap();
        }
        ui.flush_with_mount_deltas(
            &mut text,
            [&mut parent, &mut child, &mut sibling],
            panels.receive(),
        )
        .unwrap();
        assert_eq!(panels.heights.get(&child_panel), Some(&12));
        assert_eq!(panels.heights.get(&sibling_panel), Some(&12));
        assert_eq!(
            ui.controls
                .control(child_toggle)
                .and_then(|id| ui.controls.state(id))
                .map(|state| state.spec().kind),
            Some(ControlKind::Toggle)
        );

        assert!(ui.store.set_typed(show_child, false));
        assert!(ui.store.set_typed(height, 24));
        let mounts = if child_first {
            [&mut child, &mut parent, &mut sibling]
        } else {
            [&mut parent, &mut child, &mut sibling]
        };
        ui.step_with_mount_deltas(input, &mut text, mounts, panels.receive())
            .unwrap();
        assert_eq!(child.root(), NodeId::default());
        assert!(ui.tree.kind(child_panel).is_none());
        assert!(!panels.heights.contains_key(&child_panel));
        assert_eq!(
            ui.controls
                .control(child_toggle)
                .and_then(|id| ui.controls.state(id))
                .map(|state| state.spec().kind),
            None
        );
        assert_eq!(
            ui.controls
                .control(sibling_toggle)
                .and_then(|id| ui.controls.state(id))
                .map(|state| state.spec().kind),
            Some(ControlKind::Toggle)
        );
        assert_eq!(panels.heights.get(&sibling_panel), Some(&24));
        assert_eq!(ui.tree.bounds(sibling_panel).unwrap().height, 24.0);

        ui.flush_with_mount_deltas(
            &mut text,
            [&mut parent, &mut child, &mut sibling],
            |_, _, _, delta| {
                panic!("unexpected delta after retirement: {delta:?}");
            },
        )
        .unwrap();
    }
}
