//! Exercise the source-facing runtime through a verified v1 bundle.
#![cfg(all(feature = "source", feature = "hot-reload"))]

use fret_core::{
    ChangeSource, EventKind, NodeId, NodeKind, NodeStyle, PseudoState, UiTree,
    behaviors::{Layer, LayerKind},
};
use fret_data::{
    DataStore, ReadScopedPath, UiValue,
    blueprint::parse_blueprint_with_tags,
    frame::{EditSettlement, SurfaceFrameInput},
    parse_blueprint,
    patch::{
        ControllerCandidate, ControllerProjections, CustomTagSpec, MountOptions, MountPublication,
        SubtreeBindings, patch_blueprint,
    },
    runtime::MountedBundle,
    schema::{ControlPortSpec, PartSpec, PortKind, PortPhase, PropSpec, PropType},
};

#[path = "blueprint_bundle_api_matrix/composition.rs"]
mod composition;
#[path = "blueprint_bundle_api_matrix/host_inputs.rs"]
mod host_inputs;
#[path = "blueprint_bundle_api_matrix/resources.rs"]
mod resources;
#[path = "blueprint_bundle_api_matrix/virtual_cells.rs"]
mod virtual_cells;

fn mount(
    tree: &mut UiTree,
    store: &mut DataStore,
    source: &str,
    tags: &[CustomTagSpec],
) -> MountedBundle {
    let module = parse_blueprint_with_tags(source, tags)
        .unwrap()
        .compile(tags)
        .unwrap();
    assert!(module.fretb_bytes().is_some());
    module
        .mount(
            tree,
            store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap()
}

#[test]
fn transition_overrides_are_allocation_free_after_warmup() {
    use fret_core::behaviors::MotionProperty;

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
state alpha: Number = 1.0
export component Main() {
    col {
        frame &card(size: 24px, scale_x: 1.5, scale_y: 1.25)
        frame &other(opacity: alpha)
    }
}
"#,
        &[],
    );
    let card = view.named_node("card").unwrap();
    let other = view.named_node("other").unwrap();
    let alpha = view.state_path(None, "alpha").unwrap();
    let mut sample = |value: Option<f64>| {
        view.set_transition_value(
            &mut tree,
            &mut store,
            card,
            "scale-x",
            value.map(UiValue::F64),
        )
    };
    for value in [2.0, 3.0, 2.0] {
        assert!(sample(Some(value)));
    }
    let identical = allocation_counter::measure(|| {
        for _ in 0..64 {
            assert!(!sample(Some(2.0)));
        }
    });
    let continuous = allocation_counter::measure(|| {
        for step in 1..=64 {
            assert!(sample(Some(2.0 + f64::from(step) / 64.0)));
        }
    });
    assert_eq!(identical.count_total, 0, "{identical:?}");
    assert_eq!(continuous.count_total, 0, "{continuous:?}");
    assert_eq!(
        tree.motion_sample(card, MotionProperty::ScaleX).unwrap()[0],
        3.0
    );
    assert_eq!(
        tree.motion_sample(card, MotionProperty::ScaleY).unwrap()[0],
        1.25
    );

    assert!(store.set(alpha, 0.5.into()));
    assert!(view.set_transition_value(&mut tree, &mut store, card, "scale-x", None));
    assert_eq!(
        tree.motion_sample(card, MotionProperty::ScaleX).unwrap()[0],
        1.5
    );
    assert_eq!(tree.style(other).unwrap().opacity, 1.0);
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(other).unwrap().opacity, 0.5);
}

const DIALOG: CustomTagSpec = CustomTagSpec::new("dialog", &[])
    .with_properties(&[PropSpec::new("open", PropType::Bool)])
    .with_parts(&[PartSpec::required("content")])
    .with_control_metadata(
        &[ControlPortSpec {
            name: "open",
            kind: PortKind::Bool,
            phase: PortPhase::Presence,
            default_prop: None,
            request_action: None,
        }],
        &[],
    );

const SWITCH: CustomTagSpec =
    CustomTagSpec::new("switch", &[]).with_properties(&[PropSpec::new("value", PropType::Bool)]);

const TOGGLE: CustomTagSpec = CustomTagSpec::new("toggle", &[])
    .with_properties(&[PropSpec::new("value", PropType::Bool)])
    .with_parts(&[PartSpec::required("trigger")])
    .with_control_metadata(
        &[ControlPortSpec {
            default_prop: None,
            request_action: None,
            ..ControlPortSpec::value(PortKind::Bool)
        }],
        &[],
    );

const PRESENCE: &str = r#"@fret(1)
state shown: Bool = true
state message: String = "opening"
export component Main() {
    dialog &dialog(open: shown) {
        row &panel @wire(headless::Dialog::Content) as export part content {
            text &message(message)
            if shown { frame &detail }
        }
    }
}
"#;

#[derive(Default)]
struct Presence(Vec<NodeId>);

impl MountPublication for Presence {
    fn commit(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        nodes: &[NodeId],
        _: &[EditSettlement],
    ) {
        self.0.extend_from_slice(nodes);
        retire_layer(tree, store, mount, nodes);
    }
}

fn retire_layer(tree: &mut UiTree, store: &mut DataStore, mount: &MountedBundle, nodes: &[NodeId]) {
    let owner = mount.named_node("dialog").unwrap();
    let panel = mount.named_node("panel").unwrap();
    let message = mount.named_node("message").unwrap();
    assert_eq!(nodes, [owner]);
    assert_eq!(mount.presence_value(store, owner), Some(&false.into()));
    assert_eq!(tree.text_content(message).unwrap().as_str(), "opening");
    assert_eq!(tree.children(panel).len(), 2);
    assert!(tree.retire_layer(panel));
}

#[test]
fn presence_callbacks_read_the_same_published_sample_and_freeze_the_layer() {
    for batch in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut view = mount(&mut tree, &mut store, PRESENCE, &[DIALOG]);
        let owner = view.named_node("dialog").unwrap();
        let panel = view.named_node("panel").unwrap();
        let detail = view.named_node("detail").unwrap();
        assert!(view.take_delta(&mut store).spawned.contains(&detail));
        assert_eq!(view.presence_value(&store, owner), Some(&true.into()));
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            view.root(),
            Layer::new(panel, LayerKind::Modal),
        ))
        .unwrap();
        tree.set_exit_transition(panel, true);
        let shown = view.state_path(None, "shown").unwrap();
        let message = view.state_path(None, "message").unwrap();
        assert!(store.set(shown, false.into()));
        assert!(store.set(message, "changed".into()));
        assert_eq!(view.presence_value(&store, owner), Some(&true.into()));
        if batch {
            let mut callback = Presence::default();
            store
                .publish_mounts_with(&mut tree, [&mut view], None, true, &mut callback)
                .unwrap();
            assert_eq!(callback.0, [owner]);
        } else {
            let mut calls = 0;
            view.flush_with_presence(&mut tree, &mut store, |tree, store, mount, nodes| {
                calls += 1;
                retire_layer(tree, store, mount, nodes);
            })
            .unwrap();
            assert_eq!(calls, 1);
        }
        assert!(tree.pseudo_state(panel).contains(PseudoState::EXITING));
        assert!(!view.is_live_node(detail));
        assert!(!view.live_nodes().any(|node| node == detail));
        assert_eq!(
            view.take_delta(&mut store)
                .removed
                .iter()
                .filter(|&&node| node == detail)
                .count(),
            1
        );
    }
}

const SLOTS: &str = r#"@fret(1)
state shown: Bool = true
component Pane() {
    col {
        host_slot(key: "content") { text("authored") }
    }
}
export component Main() {
    col &page {
        Pane &first()
        if shown { Pane &second() }
    }
}
"#;

#[test]
fn slot_lookup_and_retirement_follow_authored_ownership() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount(&mut tree, &mut store, SLOTS, &[]);
    let root = view.root();
    let first = view.named_node("first").unwrap();
    let second = view.named_node("second").unwrap();
    let a = tree.children(first)[0];
    let b = tree.children(second)[0];
    assert_eq!(view.host_slot("content"), Some(a));
    assert_eq!(view.host_slots("content"), [a, b]);
    assert_eq!(view.host_slot_in(root, "content"), Some(a));
    assert_eq!(view.host_slot_in(second, "content"), Some(b));
    assert!(view.is_host_container(a));
    let authored = tree.children(a)[0];
    let host = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.append_child(a, host).unwrap();
    assert!(view.check_ownership(&tree).next().is_none());
    assert!(
        !view
            .revoke_host_attachment(&mut tree, &mut store, a, authored)
            .unwrap()
    );
    assert_eq!(tree.parent(authored), Some(a));
    view.revoke_host_attachment(&mut tree, &mut store, a, host)
        .unwrap();
    assert!(tree.kind(host).is_none());
    let initial = view.take_delta(&mut store);
    assert!(initial.spawned.contains(&a) && initial.spawned.contains(&b));
    let shown = view.module_local_path(&store, first, "shown").unwrap();
    assert!(store.set(shown, false.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(view.host_slots("content"), [a]);
    assert_eq!(view.host_slot_in(second, "content"), None);
    let mut delta = initial;
    view.take_delta_into(&mut store, &mut delta);
    assert!(delta.spawned.is_empty());
    assert_eq!(delta.removed.iter().filter(|&&node| node == b).count(), 1);
    assert!(view.unmount(&mut tree, &mut store).removed.contains(&a));
    assert!(view.host_slots("content").is_empty());
}

#[test]
fn scoped_access_and_controller_candidates_use_the_verified_instance() {
    use fret_core::layout::ViewportMetrics;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let supplied = store.path("supplied");
    assert!(store.set(supplied, false.into()));
    let rows = store.path("rows");
    assert!(store.set(rows, UiValue::List([UiValue::U64(u64::MAX)].into())));
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
extern readonly supplied: Bool
extern readonly rows: List<RowKey>
state source: Int = 2
computed doubled: Int = source * 2
export component Main() {
    state local_value: String = "first"
    col &page {
        switch &toggle(value: supplied) { row @wire(headless::Switch::Trigger) as export part trigger }
        text_input &editor(value <=> local_value)
        text &summary(f"{doubled}")
        col &records {
            for id in rows key id { frame }
        }
    }
}
"#,
        &[SWITCH],
    );
    let toggle = view.named_node("toggle").unwrap();
    let editor = view.named_node("editor").unwrap();
    let page = view.named_node("page").unwrap();
    let local = view.root_instance();
    assert_eq!(view.tree_id(), tree.id());
    assert!(view.tracks_changes(&store));
    assert_eq!(view.tag(toggle), Some("switch"));
    assert_eq!(view.instance(editor), Some(local));
    assert!(view.source_span(toggle).is_some());
    assert!(view.property_source(toggle, "value").is_some());
    assert!(view.bundle_projection_error().is_none());
    assert_eq!(view.entry_name(), "Main");
    let row = tree.children(view.named_node("records").unwrap())[0];
    assert_eq!(view.authored_row_key(&store, row), Some(u64::MAX));
    assert_eq!(view.authored_row_key(&store, editor), None);
    let path = view.local_path(local, "local_value").unwrap();
    assert_eq!(
        view.local_path_for("Main", local, "local_value"),
        Some(path)
    );
    assert_eq!(view.public_binding_path(editor, "value"), Some(path));
    assert_eq!(view.read_binding(editor, "value"), Some(path));
    assert_eq!(view.write_binding(editor, "value").unwrap().path, path);
    assert_eq!(
        view.get_local(&store, local, "local_value"),
        Some(&"first".into())
    );
    assert!(view.set_local_for(&mut store, "Main", local, "local_value", "second".into()));
    assert_eq!(
        view.get_local_for(&store, "Main", local, "local_value"),
        Some(&"second".into())
    );
    assert!(view.set_local(&mut store, local, "local_value", "third".into()));
    assert!(view.set_subtree_bindings(&mut store, page, SubtreeBindings::KeepActive));
    let source = view.module_local_path(&store, toggle, "source").unwrap();
    let computed = view.module_local_path(&store, toggle, "doubled").unwrap();
    assert_eq!(store.get(computed), Some(&UiValue::I64(4)));
    assert!(!store.set(computed, 999_i64.into()));
    assert!(store.set(source, 3_i64.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.get(computed), Some(&UiValue::I64(6)));
    let prior = view.presenting_surface();
    let peer = tree.spawn(NodeKind::Box, NodeStyle::default());
    let metrics = SurfaceFrameInput::new(peer, ViewportMetrics::new([250.0, 120.0]), 2.0, 1.0);
    store
        .publish_mounts_with(&mut tree, [], Some(metrics), false, &mut ())
        .unwrap();
    view.set_presentation_surface(&mut tree, &mut store, peer)
        .unwrap();
    assert_eq!(view.presenting_surface(), peer);
    let scale = ReadScopedPath::<f64>::environment("$env.dpi");
    assert_eq!(
        scale.id_at(&store, &view, toggle),
        store.surface_environment_path(tree.id(), peer, "$env.dpi")
    );
    assert_eq!(scale.get_at(&store, &view, toggle), Some(2.0));
    view.set_presentation_surface(&mut tree, &mut store, prior)
        .unwrap();
    assert_eq!(view.presenting_surface(), prior);
    view.hard_reset_state(&mut tree, &mut store).unwrap();
    assert_eq!(
        view.get_local(&store, local, "local_value"),
        Some(&"first".into())
    );
}

#[test]
fn live_controller_query_and_phase_a_projection_share_the_same_output_port() {
    struct Project {
        candidate: usize,
        commits: usize,
        anchor: Option<fret_data::patch::ControllerAnchor>,
    }
    impl MountPublication for Project {
        fn pending(
            &self,
            _: &UiTree,
            _: &DataStore,
            _: &fret_data::runtime::MountedBundle,
        ) -> bool {
            true
        }
        fn prepare(
            &mut self,
            tree: &UiTree,
            store: &mut DataStore,
            mount: &fret_data::runtime::MountedBundle,
            candidate: ControllerCandidate<'_>,
            edits: &mut ControllerProjections<'_>,
        ) {
            if candidate.tag() != "toggle" {
                return;
            }
            self.candidate += 1;
            assert!(candidate.has_output("value"));
            assert!(candidate.property_is_bound("value"));
            assert_eq!(candidate.property(store, "value"), Some(true.into()));
            assert!(
                candidate
                    .evaluated_properties(store)
                    .iter()
                    .any(|(name, value)| *name == "value" && *value == true.into())
            );
            assert_eq!(candidate.key(), Some("toggle-key"));
            assert_eq!(candidate.previous(), mount.named_node("toggle"));
            assert!(candidate.is_host_container());
            assert!(candidate.span().len > 0);
            assert_eq!(candidate.resolve_entry_template("Spare"), Some("Spare"));
            let flag = store.find_path("flag").unwrap();
            assert_eq!(candidate.write_binding("value").unwrap().path, flag);
            assert_eq!(candidate.read_binding("value"), Some(flag));
            assert_eq!(candidate.row_themes().as_slice(), ["accent"]);
            assert_eq!(
                candidate
                    .bundle_parts()
                    .filter(|p| p.is_part("trigger"))
                    .count(),
                1
            );
            let trigger = candidate.owned_parts(tree, mount).next().unwrap();
            assert!(trigger.is_part("trigger"));
            assert_eq!(
                candidate.vertical_scroll_viewport(&trigger, tree, mount, store),
                Some((
                    mount.named_node("viewport"),
                    Some(fret_core::layout::AxisSizing::Length(
                        fret_core::layout::Length::Px(50.0)
                    ))
                ))
            );
            self.anchor = Some(candidate.anchor());
            edits.value("value", false.into());
        }
        fn commit(
            &mut self,
            _: &mut UiTree,
            _: &mut DataStore,
            _: &mut MountedBundle,
            nodes: &[NodeId],
            _: &[EditSettlement],
        ) {
            assert!(nodes.is_empty());
            self.commits += 1;
        }
    }
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let flag = store.path("flag");
    assert!(store.set(flag, false.into()));
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
extern flag: Bool
action clicked()
tokens Accent { ink: Color = #000000 }
theme accent for Accent { ink = #ffffff }
export component Spare() { frame }
export component Main() {
    col @theme(apply: accent) {
        toggle &toggle(value <=> flag, key: "toggle-key") {
            col &viewport(h: 50px, overflow_y: .scroll) { row @wire(headless::Toggle::Trigger) as export part trigger }
        }
        row &status(opacity: (&toggle.value ?? false) ? 1.0 : 0.5)
        button &button { on click => emit clicked() }
    }
}
"#,
        &[TOGGLE],
    );
    assert!(view.reads_path(flag));
    let toggle = view.named_node("toggle").unwrap();
    let button = view.named_node("button").unwrap();
    assert!(view.event_route(&tree, button, &EventKind::Click).is_some());
    assert!(
        view.request_route(&tree, &store, button, &EventKind::Click)
            .is_some()
    );
    assert!(view.host_action("clicked").is_some());
    assert!(view.has_controller_output(toggle, "value"));
    assert!(!view.publish_controller_output(&mut store, toggle, "value", &"invalid".into()));
    assert_eq!(
        view.active_prop(&store, toggle, "value"),
        Some(false.into())
    );
    assert!(store.set(flag, true.into()));
    assert_eq!(
        view.projected_property(&tree, &store, toggle, "value"),
        Some(true.into())
    );
    let mut pending = Vec::new();
    view.visit_pending_control_bindings(
        &store,
        |node, _| node == toggle,
        |node| pending.push(node),
    );
    assert_eq!(pending, [toggle]);
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Programmatic));
    let mut publication = Project {
        candidate: 0,
        commits: 0,
        anchor: None,
    };
    let result = store
        .publish_mounts_with(&mut tree, [&mut view], None, true, &mut publication)
        .unwrap();
    assert!(publication.candidate > 0);
    assert_eq!(publication.commits, 1);
    assert_eq!(publication.anchor.unwrap().node(), Some(toggle));
    assert_eq!(result.actions.len(), 1);
    let status = view.named_node("status").unwrap();
    assert_eq!(tree.style(status).unwrap().opacity, 0.5);
    assert_eq!(view.active_prop(&store, toggle, "value"), Some(true.into()));
    assert!(view.publish_controller_output(&mut store, toggle, "value", &true.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(status).unwrap().opacity, 1.0);
    assert!(view.publish_controller_output(&mut store, toggle, "value", &false.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(status).unwrap().opacity, 0.5);
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut view,
        parse_blueprint(
            r#"@fret(1)
export component Main() { col { text("updated") } }
"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert!(view.reload_impact().is_some());
}

#[test]
fn module_local_lookup_disambiguates_identical_names_and_keeps_computed_read_only() {
    use fret_data::UiBlueprint;
    let package = |right, reversed| {
        let mut files = [
            ("fret.toml", "[package]\nname = 'scoped'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n".into()),
            ("src/main.fret", r#"@fret(1)
import { Left } from "./left.fret"
import { Right } from "./right.fret"
state count: Int = 100
export component Main() { col &page { Left &left(); Right &right() } }
"#.into()),
            ("src/left.fret", r#"@fret(1)
state count: Int = 3
state left_only: Int = 19
computed label: Int = count * 10
export component Left() { text(f"{label}") }
"#.into()),
            ("src/right.fret", format!(r#"@fret(1)
state count: Int = {right}
computed label: Int = count * 2
export component Right() {{ text(f"{{label}}") }}
"#)),
        ];
        if reversed {
            files.swap(2, 3);
        }
        UiBlueprint::from_package_files(
            "",
            files
                .into_iter()
                .map(|(path, source): (&str, String)| (path.into(), source.into_bytes())),
        )
        .unwrap()
    };
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = package(7, false)
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let [page, left, right] = ["page", "left", "right"].map(|name| view.named_node(name).unwrap());
    let [root_count, left_count, right_count] =
        [page, left, right].map(|node| view.module_local_path(&store, node, "count").unwrap());
    assert_eq!(view.state_path(None, "count"), Some(root_count));
    for (node, path) in [(page, root_count), (left, left_count), (right, right_count)] {
        assert_eq!(view.state_path(Some(node), "count"), Some(path));
        assert_eq!(view.state_path(Some(node), "label"), None);
    }
    assert!(view.state_path(Some(left), "left_only").is_some());
    for node in [None, Some(page), Some(right)] {
        assert_eq!(view.state_path(node, "left_only"), None);
    }
    for (path, value) in [(root_count, 100_i64), (left_count, 3), (right_count, 7)] {
        assert_eq!(store.get(path), Some(&value.into()));
    }
    assert_eq!(view.module_local_path(&store, page, "label"), None);
    let left_label = view.module_local_path(&store, left, "label").unwrap();
    let right_label = view.module_local_path(&store, right, "label").unwrap();
    assert!(!store.set(right_label, 90_i64.into()));
    assert!(store.set(left_count, 4_i64.into()));
    assert!(store.set(right_count, 8_i64.into()));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.get(left_label), Some(&40_i64.into()));
    assert_eq!(store.get(right_label), Some(&16_i64.into()));
    let left_span = view.source_span(left).unwrap();
    let left_origin = view.node_debug_origin(left).unwrap();
    assert_eq!(left_origin.component(), "Left");
    assert_eq!(left_origin.module_path(), "src/left.fret");
    assert_eq!(tree.node_source_span(left), Some(left_span));
    let equivalent = package(7, true);
    assert_eq!(
        view.module().unwrap().fretb_bytes(),
        equivalent.clone().compile(&[]).unwrap().fretb_bytes()
    );
    patch_blueprint(&mut tree, &mut store, &mut view, equivalent).unwrap();
    assert_ne!(view.source_span(left).unwrap().file_id, left_span.file_id);
    assert_eq!(tree.node_source_span(left), view.source_span(left));
    assert_eq!(tree.node_debug_origin(left), view.node_debug_origin(left));
    for (node, count, label, observed, next) in [
        (left, left_count, left_label, 4_i64, 12_i64),
        (right, right_count, right_label, 8, 13),
    ] {
        assert_eq!(view.module_local_path(&store, node, "count"), Some(count));
        assert_eq!(view.state_path(Some(node), "count"), Some(count));
        assert_eq!(view.module_local_path(&store, node, "label"), Some(label));
        assert_eq!(store.get(count), Some(&observed.into()));
        assert!(store.set(count, next.into()));
        assert!(!store.set(label, 90_i64.into()));
    }
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(store.get(left_label), Some(&120_i64.into()));
    assert_eq!(store.get(right_label), Some(&26_i64.into()));
    assert_eq!(store.get(root_count), Some(&100_i64.into()));
    patch_blueprint(&mut tree, &mut store, &mut view, package(99, true)).unwrap();
    assert_eq!(
        view.module_local_path(&store, left, "count"),
        Some(left_count)
    );
    assert_eq!(
        view.module_local_path(&store, right, "count"),
        Some(right_count)
    );
    assert_eq!(store.get(right_count), Some(&13_i64.into()));
    assert_eq!(view.state_path(Some(right), "count"), Some(right_count));
    assert_eq!(
        store.get(view.module_local_path(&store, right, "label").unwrap()),
        Some(&26_i64.into())
    );
}

#[test]
fn transition_style_inspection_and_choreography_clock_use_live_bundle_nodes() {
    use fret_core::{
        ClockDomain, behaviors::MotionProperty, layout::ViewportMetrics, paint::PaintCache,
        text::TextLayoutCache,
    };
    use fret_data::frame::SurfaceFrame;
    use fret_render::DrawList;

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = mount(
        &mut tree,
        &mut store,
        r#"@fret(1)
state running: Bool = false
state alpha: Number = 0.75
keyframes fade { from { opacity: 0.75 } to { opacity: 0.25 } }
export component Main() {
    choreography flow(running) {
        from false -> true {
            &card { play fade duration: 100ms curve: .linear }
        }
    }
    frame &card(opacity: alpha) { when .hover { opacity: 0.5 } }
}
"#,
        &[],
    );
    let card = view.named_node("card").unwrap();
    let alpha = view.state_path(None, "alpha").unwrap();
    view.inspect_style(&mut tree, &store, Some(card)).unwrap();
    let observed = view
        .style_trace(&tree, &store, card)
        .unwrap()
        .find(|(name, ..)| *name == "opacity")
        .unwrap();
    assert_eq!(
        observed,
        ("opacity", Some(&UiValue::F64(0.75)), "inline", vec![alpha])
    );
    assert!(
        view.force_pseudo(&mut tree, &store, card, Some(PseudoState::HOVERED))
            .unwrap()
    );
    assert_eq!(tree.style(card).unwrap().opacity, 0.5);
    assert!(!tree.pseudo_state(card).contains(PseudoState::HOVERED));
    assert!(view.force_pseudo(&mut tree, &store, card, None).unwrap());
    assert_eq!(tree.style(card).unwrap().opacity, 0.75);
    assert!(view.set_transition_value(&mut tree, &mut store, card, "opacity", Some(0.875.into())));
    assert_eq!(tree.style(card).unwrap().opacity, 0.875);
    assert!(view.set_transition_value(&mut tree, &mut store, card, "opacity", None));
    assert_eq!(tree.style(card).unwrap().opacity, 0.75);
    assert!(view.set_choreography_clock_domain(
        &tree,
        &mut store,
        view.root_instance(),
        "flow",
        ClockDomain::Sim
    ));
    assert!(!view.set_choreography_clock_domain(
        &tree,
        &mut store,
        view.root_instance(),
        "other",
        ClockDomain::Sim
    ));
    let running = view.state_path(None, "running").unwrap();
    assert!(store.set(running, true.into()));
    view.flush(&mut tree, &mut store).unwrap();
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::new();
    let mut draw_list = DrawList::new();
    for (epoch, real, sim, expected) in [(1, 1.0, 0.0, 0.75), (2, 0.0, 0.05, 0.5)] {
        let input =
            SurfaceFrameInput::new(view.root(), ViewportMetrics::new([160.0, 120.0]), 1.0, real)
                .with_frame_epoch(epoch);
        SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        }
        .step(input, [&mut view], |tree| {
            let _ = tree.tick_animations_domains_for_frame(epoch, real, sim);
        })
        .unwrap();
        let actual = tree.motion_sample(card, MotionProperty::Opacity).unwrap()[0];
        assert!((actual - expected).abs() < 0.001, "frame {epoch}: {actual}");
    }
}

#[test]
fn input_scope_and_dormant_children_are_scoped_to_the_verified_mount() {
    use fret_core::SeatId;

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let source = r#"@fret(1)
export component Main() {
    col {
        col &scope @input_seat(.operator) { button &scoped }
        button &unscoped
    }
}
"#;
    let first = SeatId(1);
    let second = SeatId(2);
    let mut view = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                track_changes: true,
                input_roles: vec![("operator".into(), first)],
                ..Default::default()
            },
        )
        .unwrap();
    let [scope, child, unscoped] =
        ["scope", "scoped", "unscoped"].map(|name| view.named_node(name).unwrap());
    assert_eq!(view.input_seat_role(scope), Some("operator"));
    assert_eq!(view.input_seat_role(child), Some("operator"));
    assert_eq!(
        view.live_input_scope_seat(&tree, &store, scope),
        Some(first)
    );
    assert_eq!(view.input_seat(&tree, &store, child), Some(first));
    view.set_input_role(&tree, &mut store, "operator", second)
        .unwrap();
    assert_eq!(
        view.live_input_scope_seat(&tree, &store, scope),
        Some(second)
    );
    view.set_presentation_seat(&tree, &mut store, first)
        .unwrap();
    assert_eq!(view.input_seat(&tree, &store, unscoped), Some(first));
    assert_eq!(view.input_seat(&tree, &store, child), Some(second));
    assert!(view.set_children_mounted(&mut store, scope, false));
    view.flush(&mut tree, &mut store).unwrap();
    assert!(tree.children(scope).is_empty());
    assert!(!view.is_live_node(child));
    assert!(view.set_children_mounted(&mut store, scope, true));
    view.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(scope), [view.named_node("scoped").unwrap()]);
    assert_eq!(
        view.input_seat(&tree, &store, tree.children(scope)[0]),
        Some(second)
    );
}

#[test]
fn source_origin_tracks_revisions_and_retires_with_the_mount() {
    let source = r#"@fret(1)
export component Main() {
    frame &tank(w: 32px) {}
}"#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut view = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let id = view.named_node("tank").unwrap();
    let origin = view.node_debug_origin(id).unwrap();
    assert_eq!(origin.component(), "Main");
    assert_eq!(origin.handle(), Some("tank"));
    assert_eq!(origin.module_path(), "src/blueprint.fret");
    assert_eq!((origin.line(), origin.column()), (3, 5));
    assert_eq!(origin.byte_span().start, source.find("frame").unwrap());
    assert_eq!(
        tree.authored_semantics(id).unwrap().source_span,
        Some(origin.byte_span())
    );
    assert_eq!(tree.node_debug_origin(id), Some(origin));
    assert_eq!(tree.node_debug_label(id), Some("Main::&tank"));
    assert_eq!(tree.node_debug_label(view.root()), Some("Main"));
    let next = source.replace("    frame", "\n /*é*/ frame");
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut view,
        parse_blueprint(&next).unwrap(),
    )
    .unwrap();
    assert_eq!(view.named_node("tank"), Some(id));
    let updated = view.node_debug_origin(id).unwrap();
    assert_eq!(updated.to_string(), "Main(&tank) @ src/blueprint.fret:4:8");
    assert_eq!(tree.node_debug_origin(id), Some(updated));
    assert_eq!(
        tree.authored_semantics(id).unwrap().source_span,
        Some(updated.byte_span())
    );
    view.unmount(&mut tree, &mut store);
    assert!(view.node_debug_origin(id).is_none());
    assert!(tree.node_debug_label(id).is_none());
    assert!(tree.node_debug_origin(id).is_none());
}

#[test]
fn retained_bundle_owns_leases_and_stages_only_the_latest_window() {
    use fret_data::{
        ValueKey,
        patch::{
            MountDelta, VirtualAdapterSnapshot, VirtualAdapters, VirtualItemKey, VirtualRowSize,
        },
        runtime::{BundleMountOptions, FretBundle, MountedBundle},
    };
    let source = r#"@fret(1)
extern readonly items: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 80px) {
        for item in @virtual(items, extent: 20px, capacity: 2, overscan: 0) {
            row(h: 20px) { text(f"{item}") }
        }
    }
}
"#;
    let snapshot = |revision, keys: [u64; 2]| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            keys.into_iter()
                .map(|key| (ValueKey::U64(key), i64::try_from(key).unwrap().into()))
                .collect(),
            0..2,
            VirtualRowSize::Fixed(20.0),
        )
        .unwrap()
    };
    let program = fret_data::parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap();
    for from_source in [true, false] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut adapters = VirtualAdapters::default();
        adapters.insert("items", snapshot(1, [7, 8])).unwrap();

        let mut bundle: MountedBundle = if from_source {
            program
                .mount_with_virtual_adapters(
                    &mut tree,
                    &mut store,
                    "Main",
                    MountOptions {
                        track_changes: true,
                        ..Default::default()
                    },
                    adapters,
                )
                .unwrap()
        } else {
            FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default())
                .unwrap()
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default().with_virtual_adapters(&adapters),
                )
                .unwrap()
        };
        assert_eq!(bundle.module().is_some(), from_source);
        assert_eq!(bundle.namespace().is_some(), from_source);
        let list = bundle.named_node("list").unwrap();
        let first = tree.children(list)[0];
        let label = tree.children(first)[0];
        assert!(bundle.owns_live_node(&tree, label));
        assert!(!bundle.owns_live_node(&UiTree::new(), label));
        assert!(bundle.check_ownership(&tree).next().is_none());
        let lease = bundle.virtual_row_lease_for_node(&tree, label).unwrap();
        let key = VirtualItemKey::Row(ValueKey::U64(7));
        assert_eq!(bundle.virtual_item_key(&tree, first), Some(&key));
        let pin = bundle
            .lease_virtual_row_key(&tree, first, "items", 1)
            .unwrap()
            .unwrap();
        let mut delta = MountDelta::default();
        bundle.take_delta_into(&mut store, &mut delta);
        assert!(delta.spawned.contains(&label));
        let capacity = delta.spawned.capacity();
        bundle
            .stage_virtual_adapter("items", snapshot(2, [7, 10]))
            .unwrap();
        bundle
            .stage_virtual_adapter("items", snapshot(3, [8, 7]))
            .unwrap();
        assert_eq!(
            bundle.virtual_viewport_snapshot(list).unwrap().revision(),
            1
        );
        assert_eq!(
            bundle.resolve_virtual_key_lease("items", &pin).unwrap(),
            Some((1, None))
        );
        assert!(bundle.accepts_virtual_row_lease(&tree, lease));
        store.publish_frames([(&mut tree, [&mut bundle])]).unwrap();
        assert_eq!(
            bundle.virtual_viewport_snapshot(list).unwrap().revision(),
            3
        );
        assert_eq!(tree.children(list)[1], first);
        assert!(bundle.accepts_virtual_row_lease(&tree, lease));
        bundle.take_delta_into(&mut store, &mut delta);
        assert_eq!(delta.reordered, [list]);
        assert!(delta.spawned.is_empty() && delta.removed.is_empty());
        assert_eq!(delta.spawned.capacity(), capacity);
        let sample = allocation_counter::measure(|| bundle.take_delta_into(&mut store, &mut delta));
        assert_eq!(sample.bytes_total, 0);
        assert_eq!(delta, MountDelta::default());
        bundle.flush(&mut tree, &mut store).unwrap();
        let final_delta = bundle.unmount_with_delta(&mut tree, &mut store).unwrap();
        assert!(final_delta.removed.contains(&label));
        assert!(tree.kind(first).is_none());
        assert!(!bundle.owns_live_node(&tree, label));
        assert_eq!(bundle.take_delta(&mut store), MountDelta::default());
    }
}

#[test]
fn source_mount_rejects_raw_images_and_keeps_controller_changes_scoped() {
    use fret_data::runtime::{BundleMountOptions, FretBundle};
    let source = r#"@fret(1)
export component Main() { col &panel { row &child } }"#;
    let module = parse_blueprint(source).unwrap().compile(&[]).unwrap();
    let image = FretBundle::compile_single_module(
        "@fret(1)\nexport component Main() { text(\"replacement\") }",
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut direct = image
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let root = direct.root();
    assert!(
        direct
            .reload_module(&mut tree, &mut store, module.clone())
            .is_err()
    );
    assert!(
        fret_data::patch::patch_blueprint(
            &mut tree,
            &mut store,
            &mut direct,
            parse_blueprint(source).unwrap()
        )
        .is_err()
    );
    assert!(
        direct
            .set_presentation_surface(&mut tree, &mut store, root)
            .is_err()
    );
    assert!(direct.module().is_none());
    assert_eq!(direct.root(), root);
    store.publish_frame(&mut tree, [&mut direct]).unwrap();

    for track_changes in [true, false] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut bundle = module
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes,
                    ..Default::default()
                },
            )
            .unwrap();
        let panel = bundle.named_node("panel").unwrap();
        let child = bundle.named_node("child").unwrap();
        let root = bundle.root();
        bundle.take_delta(&mut store);
        assert!(bundle.set_children_mounted(&mut store, panel, false));
        let options = BundleMountOptions::default();
        assert!(
            bundle
                .reload(&image, "Main", &mut tree, &mut store, options)
                .is_err()
        );
        assert!(
            bundle
                .reload_with_impact(&image, "Main", &mut tree, &mut store, options)
                .is_err()
        );
        assert!(
            bundle
                .reload_streaming(&image, "Main", &mut tree, &mut store, options)
                .is_err()
        );
        assert!(
            bundle
                .reload_streaming_with_impact(&image, "Main", &mut tree, &mut store, options)
                .is_err()
        );
        assert!(
            store
                .reload_bundle_with(&mut tree, &mut bundle, &image, "Main", options, &mut ())
                .is_err()
        );
        assert!(std::sync::Arc::ptr_eq(bundle.module().unwrap(), &module));
        assert_eq!(bundle.root(), root);
        assert_eq!(bundle.named_node("child"), Some(child));
        bundle
            .flush_with_controllers(&mut tree, &mut store, false, &|_, _| None, |_, _, _| {})
            .unwrap();
        assert!(tree.children(panel).is_empty());
        assert_eq!(
            bundle.take_delta(&mut store).removed.contains(&child),
            track_changes
        );
    }
}
