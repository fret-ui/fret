use crate::craft_harness::keyed as node;

use std::time::Duration;

use fret_base::PartId;
use fret_core::{
    Modifiers, NodeId, PointerButton, PointerId, SeatId, UiAction, input::PointerPhase,
    layout::ViewportMetrics, paint::PaintOverlay, semantics::SemanticsRole, text::TextContent,
};
use fret_data::{DataStore, UiValue};
use fret_graph::{
    GraphBinding, GraphProjection, JellyflowFretBridge,
    jellyflow::{
        self as jf, CanvasEngine, CanvasPoint, CanvasProfile, CanvasSize, Graph, GraphStore,
        MotionProfile, Node,
    },
};
use fret_render::Rect;
use fret_test::{Finder, FretTester};
use fret_timeline::{
    FrameRate, LoopRegion, RulerLabel, TimelineController, TimelineMode, TimelineMount,
    TimelinePanes, TimelineRenderer, TimelineSelectId, TimelineSnapshot, TimelineTrack, TrackId,
};
use fret_tooling::{
    DocumentIndex, catalog::TagScope, source_diagnostics, standard_descriptor_catalog,
    standard_tags,
};

fn mount(source: &str, size: (f32, f32), store: DataStore) -> FretTester {
    let source = format!("@fret(1)\nimport \"@fret_ui/studio\"\n{source}");
    let mut ui = crate::package_fixtures::mount(&source, "Fixture", size, &standard_tags(), store);
    ui.pump(Duration::ZERO).unwrap();
    ui
}

fn bounds(ui: &FretTester, node: NodeId) -> Rect {
    ui.tree.bounds(node).unwrap()
}

#[track_caller]
fn assert_text(ui: &FretTester, expected: &str) {
    let mut nodes = ui.mounted().unwrap().live_nodes().filter(|&node| {
        matches!(ui.tree.text_content(node), Some(TextContent::Plain(text)) if text == expected)
    });
    assert!(nodes.next().is_some(), "missing text {expected:?}");
    assert!(nodes.next().is_none(), "duplicate text {expected:?}");
}

type Bridge = JellyflowFretBridge<String>;
fn send_graph(
    ui: &mut FretTester,
    bridge: &mut Bridge,
    event: fret_core::InputEvent,
) -> jf::CanvasEffects {
    let root = ui.root();
    let response = ui.dispatch_raw(event.clone());
    bridge.handle_input(&mut ui.tree, root, &event, &response, 0, false)
}

#[test]
fn node_graph_uses_live_graph_mount_projection() {
    let mut store = DataStore::new();
    let path = store.path("graph.view");
    assert!(store.set(path, GraphProjection::default().to_value()));
    let mut ui = mount(
        r#"
extern readonly graph_view: GraphViewState = "graph.view"
export component Fixture() {
    NodeGraph(projection: graph_view, h: 180px)
}
"#,
        (480.0, 180.0),
        store,
    );
    let canvas = node(&ui, "graph-canvas");

    let pane = ui.tree.bounds(canvas).unwrap();
    let mut doc = Graph::new();
    let mut add = |x, name: &str| {
        doc.add_node(
            Node::new("Operator", CanvasPoint::new(x, 30.), name.to_owned())
                .with_fixed_size(CanvasSize::new(96., 56.)),
        )
    };
    let texture = add(30., "Texture");
    let mut profile = CanvasProfile::shader_graph().with_motion(MotionProfile::instant());
    profile.scene.overview_zoom = Some(0.3);
    profile.bindings.arrow_key_mode = jf::ArrowKeyMode::NudgeSelection;
    let (mut graph, mut binding) = ui
        .with_mount(|tree, store, _, mounted| {
            (
                JellyflowFretBridge::mount(
                    tree,
                    mounted,
                    canvas,
                    CanvasEngine::new(profile),
                    GraphStore::new(doc),
                )
                .unwrap()
                .with_node_title(String::as_str),
                GraphBinding::bind(tree, store, mounted, canvas, path).unwrap(),
            )
        })
        .unwrap();
    let mut publish = |ui: &mut FretTester, graph: &mut Bridge| {
        graph.update_frame(pane, |_, _, _| {}).unwrap();
        assert!(
            ui.with_mount(|tree, store, _, mounted| binding.publish(graph, tree, store, mounted))
                .unwrap()
        );
        ui.pump(Duration::ZERO).unwrap();
    };
    publish(&mut ui, &mut graph);
    assert!(graph.store().graph().nodes.contains_key(&texture));
    assert_eq!(ui.tree.state_attr(canvas, "data-graph-lod"), Some("full"));
    assert_text(&ui, "100%");
    assert_text(&ui, "0 selected");

    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        send_graph(
            &mut ui,
            &mut graph,
            phase.at(PointerId::Mouse, [pane.x + 78., pane.y + 58.]),
        );
    }
    graph.set_viewport(
        &mut ui.tree,
        jf::ViewportTransform::new(CanvasPoint::default(), 0.2).unwrap(),
    );
    publish(&mut ui, &mut graph);
    assert_eq!(
        ui.tree.state_attr(canvas, "data-graph-lod"),
        Some("overview")
    );
    assert_eq!(
        ui.tree.state_attr(canvas, "data-graph-selection"),
        Some("true")
    );
    assert_text(&ui, "20%");
    assert_text(&ui, "Overview");
    assert_text(&ui, "1 selected");
}

#[test]
fn timeline_mount_drives_both_panes_and_transport() {
    let track = TrackId(1);
    let snapshot = TimelineSnapshot::new(vec![TimelineTrack::group(track, "Camera rig")])
        .unwrap()
        .with_loop_region(LoopRegion {
            start: 0.0,
            end: 4.0,
            enabled: true,
        })
        .unwrap();
    let mut timeline = TimelineController::new(snapshot);
    timeline.set_mode(TimelineMode::Split);
    timeline.set_frame_rate(FrameRate::Fps24);
    let mut store = DataStore::new();
    let binding = TimelineMount::new(&mut store, "timeline", RulerLabel::Timecode);
    binding.publish(&timeline, &mut store, Rect::new(0.0, 0.0, 1.0, 1.0));
    let mut ui = mount(
        r#"
extern readonly rows: List<TimelineTrackRow> = "timeline.rows"
extern readonly ruler: List<TimelineRulerTick> = "timeline.ruler"
extern readonly loop_region: TimelineLoopRegion? = "timeline.loop_region"
extern readonly playhead: Number = "timeline.playhead"
extern readonly selection_count: Number = "timeline.selection_count"
extern readonly mode: String = "timeline.mode"
action change_mode(String) = "timeline.change_mode"
export component Fixture() {
    TimelineEditor(
        rows: rows,
        ruler: ruler,
        loop_region: loop_region,
        mode: mode,
        playhead: playhead,
        selection_count: selection_count,
        fps: 24,
        snap_enabled: true,
        h: 266px,
    ) {
        on mode_change(next) => emit change_mode(next)
    }
}
"#,
        (520.0, 266.0),
        store,
    );
    let sheet = node(&ui, "timeline-dope-sheet");
    let curve = node(&ui, "timeline-curve-editor");
    let panes = TimelinePanes::bind(&ui.tree, ui.mounted().unwrap(), Some(sheet), Some(curve));
    let mut renderer = TimelineRenderer::default();
    let pane = bounds(&ui, sheet);
    let curve_bounds = bounds(&ui, curve);
    let overlay = renderer.overlay(&timeline, panes);
    assert_eq!(overlay.bounds(sheet, pane), Some(pane));
    assert_eq!(overlay.bounds(curve, curve_bounds), Some(curve_bounds));
    assert_eq!(pane.x, curve_bounds.x);
    assert_eq!(pane.width, curve_bounds.width);
    assert!(pane.y + pane.height < curve_bounds.y);
    assert_text(&ui, "Frame 0");
    assert_text(&ui, "0 selected");
    assert_text(&ui, "Loop on");
    assert_text(&ui, "Snap on");
    assert_text(&ui, "24 fps");

    let scrub = timeline
        .begin_scrub(timeline.time_axis().time_to_screen(1.5))
        .unwrap();
    assert_eq!(
        timeline.begin_loop_drag(fret_timeline::TimeRangePart::End, f64::from(pane.x)),
        Err(fret_timeline::TimelineError::Busy)
    );
    ui.with_mount(|tree, store, base, mounted| {
        binding.flush(&timeline, pane, base, tree, store, mounted)
    })
    .unwrap()
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_text(&ui, "Frame 36");
    assert_text(&ui, "Loop on");
    assert!(timeline.cancel(scrub.id).is_some());
    let original_loop = timeline.snapshot().loop_region().unwrap();
    let end = timeline.time_axis().time_to_screen(original_loop.end);
    let drag = timeline
        .begin_loop_drag(fret_timeline::TimeRangePart::End, end)
        .unwrap();
    assert!(timeline.drag_transport(drag.id, end + 50.0).is_some());
    assert_eq!(
        timeline.begin_scrub(end),
        Err(fret_timeline::TimelineError::Busy)
    );
    assert_ne!(
        timeline.loop_region_view(pane).unwrap().region,
        original_loop
    );
    assert!(timeline.cancel(drag.id).is_some());
    assert_eq!(
        timeline.loop_region_view(pane).unwrap().region,
        original_loop
    );
    assert_eq!(timeline.playhead(), 0.0);

    ui.click(
        &Finder::Label("Curve").and(Finder::Role(SemanticsRole::RadioButton)),
        true,
    )
    .unwrap();
    let actions = ui.take_output().actions;
    let [UiAction::Trigger { payload, .. }] = actions.as_slice() else {
        panic!("expected one view mode request, got {actions:?}");
    };
    assert_eq!(
        payload.as_ref().and_then(UiValue::as_str),
        Some("CurveEditor")
    );
    assert!(ui.tree.is_painted(sheet));
    timeline.set_mode(TimelineMode::CurveEditor);
    assert!(timeline.set_playhead(1.75));
    timeline.select(
        SeatId::PRIMARY,
        TimelineSelectId::Track(track),
        Modifiers::default(),
    );
    ui.with_mount(|tree, store, base, mounted| {
        binding.flush(&timeline, pane, base, tree, store, mounted)
    })
    .unwrap()
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_text(&ui, "Frame 42");
    assert_text(&ui, "1 selected");
    assert_eq!(node(&ui, "timeline-curve-editor"), curve);
    assert!(!ui.tree.is_painted(sheet));
    assert!(ui.tree.is_painted(curve));
    let overlay = renderer.overlay(&timeline, panes);
    assert_eq!(overlay.bounds(sheet, pane), None);
    assert_eq!(
        overlay.bounds(curve, bounds(&ui, curve)),
        Some(bounds(&ui, curve))
    );
}

fn scrub_frame(ui: &FretTester, label: &str) -> NodeId {
    let matches = Finder::Role(SemanticsRole::SpinButton)
        .and(Finder::Label(label))
        .find(&ui.snapshot());
    let [input] = matches.as_slice() else {
        panic!("expected one input for {label}, got {matches:?}");
    };
    let control = super::common::control_for_part(ui, *input);
    let root = ui.base.state(control).unwrap().node();
    ui.tree.find_by_key(root, "scrub-frame").unwrap()
}

fn assert_vector_row_scrub_and_reflow(theme: &str) {
    let palette = if theme == "slate_dark" {
        theme.to_owned()
    } else {
        format!("studio_{theme}")
    };
    let cases = [("VectorRowsLtr", "ltr"), ("VectorRowsRtl", "rtl")];
    let entries = cases.map(|(entry, direction)| {
        format!(
            r#"
export component {entry}() {{
    col(w: 100vw, direction: .{direction}, gap: 8px) @theme(apply: {palette}) {{
        frame(anchor: .top_start,size: 0dp, key: "ink-X", bg: $StudioTokens.axis.x.ink)
        frame(anchor: .top_start,size: 0dp, key: "ink-Y", bg: $StudioTokens.axis.y.ink)
        frame(anchor: .top_start,size: 0dp, key: "ink-Z", bg: $StudioTokens.axis.z.ink)
        frame(anchor: .top_start,size: 0dp, key: "ink-W", bg: $StudioTokens.axis.w.ink)
        frame(anchor: .top_start,size: 0dp, key: "ink-disabled", bg: $StudioTokens.text.disabled)
        Vec2Row(value <=> offset, drag_speed: 0.125, disabled: muted)
        Vec4Row(value <=> rotation, drag_speed: 0.125, disabled: muted)
    }}
}}
"#,
        )
    });
    let source = format!(
        r#"@fret(1)
import {{ StudioTokens, Vec2, Vec2Row, Vec4, Vec4Row }} from "@fret_ui/studio"
import {{ {palette} }} from "@fret_ui/studio/themes"
extern muted: Bool
extern readonly initial_offset: Vec2
extern readonly initial_rotation: Vec4
state offset: Vec2 = initial_offset
state rotation: Vec4 = initial_rotation
{}
"#,
        entries.join("\n")
    );
    let module =
        crate::package_fixtures::compile(&source, crate::package_fixtures::standard_tags());
    for (entry, direction) in cases {
        let mut store = DataStore::new();
        let muted = store.path("muted");
        assert!(store.set(muted, false.into()));
        let offset = store.path("initial_offset");
        let rotation = store.path("initial_rotation");
        assert!(store.set(offset, UiValue::Vec2([1.0, 2.0])));
        assert!(store.set(rotation, UiValue::Vec4([1.0, 2.0, 3.0, 4.0])));
        let mut ui = FretTester::mount_compiled(
            std::sync::Arc::clone(&module),
            entry,
            (480.0, 124.0),
            store,
            Default::default(),
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let mounted = ui.mounted().unwrap();
        let offset = mounted.state_path(None, "offset").unwrap();
        let rotation = mounted.state_path(None, "rotation").unwrap();
        let offsets = ["Offset X", "Offset Y"].map(|label| scrub_frame(&ui, label));
        let axes = ["Rotation X", "Rotation Y", "Rotation Z", "Rotation W"]
            .map(|label| scrub_frame(&ui, label));
        let wide = axes.map(|node| bounds(&ui, node));
        assert!(
            wide.iter()
                .all(|axis| axis.y == wide[0].y && axis.width > 0.0),
            "{theme}/{direction}: {wide:?}"
        );

        ui.set_viewport(ViewportMetrics::new([280.0, 124.0]));
        ui.pump(Duration::ZERO).unwrap();
        let [x, y, z, w] = axes.map(|node| bounds(&ui, node));
        assert_eq!([x.y, z.y], [y.y, w.y], "{theme}/{direction}");
        assert_eq!([x.x, y.x], [z.x, w.x], "{theme}/{direction}");
        assert!(x.y < z.y, "{theme}/{direction}: expected two rows");
        for [first, second] in [offsets.map(|node| bounds(&ui, node)), [x, y], [z, w]] {
            assert_eq!(first.y, second.y, "{theme}/{direction}");
            assert!(first.x < second.x, "{theme}/{direction}");
            for axis in [first, second] {
                assert_eq!(axis.height, 28.0, "{theme}/{direction}");
                assert!(
                    axis.x >= 0.0 && axis.x + axis.width <= 280.0 && axis.width > 42.0,
                    "{theme}/{direction}: {axis:?}"
                );
            }
        }
        for disabled in [false, true] {
            if disabled {
                assert!(ui.store.set(muted, true.into()));
                ui.pump_until_settled().unwrap();
            }
            for (frame, axis) in offsets
                .into_iter()
                .chain(axes)
                .zip(["X", "Y", "X", "Y", "Z", "W"])
            {
                let control = ui.base.control(ui.tree.parent(frame).unwrap()).unwrap();
                let state = ui.base.state(control).unwrap();
                let handle = state.part(PartId("handle")).unwrap();
                let input = state.part(PartId("input")).unwrap();
                assert_eq!(ui.tree.style(input).unwrap().border_color.a, 0.0);
                assert_eq!(ui.tree.style(frame).unwrap().border_color.a, 1.0);
                let text = ui.tree.children(handle)[0];
                assert_eq!(ui.tree.text_content(text).unwrap().as_str(), axis);
                let token = if disabled { "disabled" } else { axis };
                let sample = ui
                    .tree
                    .find_by_key(ui.root(), &format!("ink-{token}"))
                    .unwrap();
                assert_eq!(
                    ui.tree.style(text).unwrap().text_color,
                    ui.tree.style(sample).unwrap().background,
                    "{theme}/{direction}/{token}"
                );
            }
        }
        assert!(ui.store.set(muted, false.into()));
        ui.pump_until_settled().unwrap();

        for frame in [offsets[0], axes[3]] {
            let control = ui.base.control(ui.tree.parent(frame).unwrap()).unwrap();
            let handle = ui
                .base
                .state(control)
                .unwrap()
                .part(PartId("handle"))
                .unwrap();
            let rect = bounds(&ui, handle);
            let start = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
            let end = [start[0] + 8.0, start[1]];
            let pointer = PointerId::Mouse;
            let button = PointerButton::Primary;
            ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(pointer, start));
            ui.dispatch(PointerPhase::Down(button).at(pointer, start));
            ui.dispatch(PointerPhase::Move([8.0, 0.0]).at(pointer, end));
            ui.dispatch(PointerPhase::Up(button).at(pointer, end));
            ui.pump_until_settled().unwrap();
        }
        assert_eq!(
            ui.store.get(offset),
            Some(&UiValue::Vec2([2.0, 2.0])),
            "{theme}/{direction}"
        );
        assert_eq!(
            ui.store.get(rotation),
            Some(&UiValue::Vec4([1.0, 2.0, 3.0, 5.0])),
            "{theme}/{direction}"
        );
        fret_test::check_a11y_invariants(&ui.snapshot()).unwrap();
    }
}

#[test]
fn dark_vector_rows_scrub_and_reflow_in_both_directions() {
    assert_vector_row_scrub_and_reflow("dark");
}

#[test]
fn slate_dark_vector_rows_scrub_and_reflow_in_both_directions() {
    assert_vector_row_scrub_and_reflow("slate_dark");
}

#[test]
fn light_vector_rows_scrub_and_reflow_in_both_directions() {
    assert_vector_row_scrub_and_reflow("light");
}

#[test]
fn high_contrast_vector_rows_scrub_and_reflow_in_both_directions() {
    assert_vector_row_scrub_and_reflow("high_contrast");
}

#[test]
fn studio_canvas_sources_have_no_diagnostics() {
    let catalog = standard_descriptor_catalog();
    for (file, source) in [
        (
            "index.fret",
            include_str!("../../../../registries/fret-ui-studio/src/index.fret"),
        ),
        (
            "node_graph.fret",
            include_str!("../../../../registries/fret-ui-studio/src/components/node_graph.fret"),
        ),
        (
            "timeline_editor.fret",
            include_str!(
                "../../../../registries/fret-ui-studio/src/components/timeline_editor.fret"
            ),
        ),
        (
            "vec_rows.fret",
            include_str!("../../../../registries/fret-ui-studio/src/components/vec_rows.fret"),
        ),
        (
            "canvas_workspace.fret",
            include_str!("../../../../registries/stories/src/studio/canvas_workspace.fret"),
        ),
    ] {
        let diagnostics = source_diagnostics(
            &DocumentIndex::new(file, source),
            &catalog,
            &TagScope::default(),
        );
        assert!(diagnostics.is_empty(), "{file}: {diagnostics:#?}");
    }
}

#[test]
fn graph_mount_retires_wire_preview_on_escape_and_port_removal() {
    use fret_core::{InputEvent, KeyCode, KeyStroke};
    use jf::{ChangeBatch, GraphChange, GraphSource, Port, PortDirection};
    let mut store = DataStore::new();
    let path = store.path("graph.view");
    assert!(store.set(path, GraphProjection::default().to_value()));
    let mut ui = mount(
        r#"
extern readonly graph_view: GraphViewState = "graph.view"
export component Fixture() {
    NodeGraph(projection: graph_view, h: 220px)
}
"#,
        (520.0, 220.0),
        store,
    );
    let canvas = node(&ui, "graph-canvas");
    let pane = ui.tree.bounds(canvas).unwrap();
    let mut doc = Graph::new();
    let mut add = |x, name: &str| {
        doc.add_node(
            Node::new("Operator", CanvasPoint::new(x, 30.), name.to_owned())
                .with_fixed_size(CanvasSize::new(96., 56.)),
        )
    };
    let texture = add(30., "Texture");
    let material = add(220., "Material");
    let output = doc.add_port(Port::new(texture, "Color", PortDirection::Out));
    let input = doc.add_port(Port::new(material, "Base Color", PortDirection::In));
    let mut profile = CanvasProfile::shader_graph().with_motion(MotionProfile::instant());
    profile.scene.overview_zoom = Some(0.3);
    profile.bindings.arrow_key_mode = jf::ArrowKeyMode::NudgeSelection;
    let (mut graph, mut binding) = ui
        .with_mount(|tree, store, _, mounted| {
            (
                JellyflowFretBridge::mount(
                    tree,
                    mounted,
                    canvas,
                    CanvasEngine::new(profile),
                    GraphStore::new(doc),
                )
                .unwrap()
                .with_node_title(String::as_str),
                GraphBinding::bind(tree, store, mounted, canvas, path).unwrap(),
            )
        })
        .unwrap();
    let mut publish = |ui: &mut FretTester, graph: &mut Bridge| {
        graph.update_frame(pane, |_, _, _| {}).unwrap();
        assert!(
            ui.with_mount(|tree, store, _, mounted| binding.publish(graph, tree, store, mounted))
                .unwrap()
        );
        ui.pump(Duration::ZERO).unwrap();
    };
    publish(&mut ui, &mut graph);
    assert!(ui.tree.set_focus_in(ui.root(), canvas));
    let [start, end] = [output, input].map(|id| {
        let p = graph
            .engine()
            .view()
            .port_anchor(graph.store(), id)
            .unwrap()
            .point;
        [pane.x + p.x, pane.y + p.y]
    });
    let pointer = PointerId::Mouse;
    let button = PointerButton::Primary;
    #[cfg(not(target_arch = "wasm32"))]
    let native = |ui: &FretTester| {
        use fret_a11y::{Accessibility, GraftTarget, accesskit};
        use fret_core::text::TextLayoutCache;

        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let update = bridge
            .update(
                &ui.tree,
                ui.root(),
                &mut TextLayoutCache::new(),
                GraftTarget {
                    tree_id: accesskit::TreeId::ROOT,
                    scale: 1.0,
                },
            )
            .pop()
            .unwrap();
        assert_eq!(Some(update.focus), bridge.published_id(canvas));
        update
    };
    for remove_port in [false, true] {
        send_graph(
            &mut ui,
            &mut graph,
            PointerPhase::Down(button).at(pointer, start),
        );
        send_graph(
            &mut ui,
            &mut graph,
            PointerPhase::Move([end[0] - start[0], 0.]).at(pointer, end),
        );
        publish(&mut ui, &mut graph);
        assert_eq!(
            ui.tree.state_attr(canvas, "data-graph-connection"),
            Some("valid")
        );
        let status = Finder::Role(SemanticsRole::Status).find(&ui.snapshot());
        assert_eq!(status.len(), 1);
        assert!(
            matches!(ui.tree.text_content(status[0]), Some(TextContent::Plain(text)) if text == "Valid connection")
        );
        assert_eq!(ui.tree.focused(), Some(canvas));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let update = native(&ui);
            let statuses: Vec<_> = update
                .nodes
                .iter()
                .filter(|(_, node)| node.role() == fret_a11y::accesskit::Role::Status)
                .collect();
            assert!(
                statuses
                    .iter()
                    .any(|(_, node)| { node.value().or(node.label()) == Some("Valid connection") }),
                "{statuses:?}"
            );
        }

        if remove_port {
            let batch = ChangeBatch::new(vec![GraphChange::Delete {
                nodes: vec![texture],
                edges: vec![],
            }])
            .with_source_id(graph.store().source_id());
            graph.apply_remote(&mut ui.tree, 1, &batch);
        } else {
            send_graph(
                &mut ui,
                &mut graph,
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
                    repeat: false,
                },
            );
        }
        publish(&mut ui, &mut graph);
        assert!(!graph.engine().is_connecting());
        assert!(
            ui.tree
                .state_attr(canvas, "data-graph-connection")
                .is_none()
        );
        assert!(
            Finder::Role(SemanticsRole::Status)
                .find(&ui.snapshot())
                .is_empty()
        );
        #[cfg(not(target_arch = "wasm32"))]
        assert!(
            !native(&ui)
                .nodes
                .iter()
                .any(|(_, node)| { node.role() == fret_a11y::accesskit::Role::Status })
        );
        send_graph(
            &mut ui,
            &mut graph,
            PointerPhase::Up(button).at(pointer, end),
        );
        assert!(graph.store().graph().edges.is_empty());
        assert_eq!(graph.store().undo_len(), 0);
        assert!(ui.tree.pointer_capture(pointer).is_none());
    }
}
