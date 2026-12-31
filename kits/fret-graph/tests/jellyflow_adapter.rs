#![forbid(unsafe_code)]

use std::{path::Path, time::Duration};

use fret_base::CONTROL_TAGS;
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, WakeDemand,
    input::{PointerPhase, ScrollPhase, ShortcutPlatform},
    paint::{PaintCache, extract_draw_list_with_overlay},
    semantics::SemanticsFlags,
};
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_data::parse_blueprint;
use fret_graph::{GraphPaint, jellyflow_adapter::JellyflowFretBridge};
use fret_render::{BorderWidths, Color, DamageRegion, DrawCmd, DrawList, QuadPaint, Rect};
use fret_test::{FretTester, golden::RgbaImage, measure_allocations};
use jellyflow::{
    ApplyOutcome, CanvasEffects, CanvasEngine, CanvasEvent, CanvasPoint, CanvasProfile, CanvasRect,
    CanvasSize, ChangeBatch, DebugOverlayLayers, Edge, EdgeCrossingPolicy, EdgeMarkerKind,
    EdgeRoute, Graph, GraphChange, GraphSource, GraphStore, MotionProfile, Node,
    NodeId as GraphNodeId, NodeLayoutItem, NodeMeasurement, OffscreenIndicatorPolicy,
    PortMeasurement,
};

const WIDTH: u32 = 680;
const HEIGHT: u32 = 450;
const FRAME_NS: u64 = 16_000_000;
const PRIMARY: PointerButton = PointerButton::Primary;
const MIDDLE: PointerButton = PointerButton::Middle;

const UI: &str = r#"@fret(1)
export component Main() {
    col(pad: 16dp, gap: 4dp) {
        stack(key: "pane", w: 640dp, h: 384dp, focusable: true, hit: .opaque, a11y_label: "Graph") {
            frame(key: "card", w: 1dp, h: 1dp, hit: .none, a11y_label: "Card")
        }
        button(key: "other", w: 100dp, h: 26dp, a11y_label: "Other control")
    }
}
"#;

struct Fixture {
    ui: FretTester,
    bridge: JellyflowFretBridge<String>,
    pane: NodeId,
    bounds: Rect,
    node: GraphNodeId,
    now: u64,
}

impl Fixture {
    fn new(profile: CanvasProfile) -> Self {
        Self::with_ui(profile, UI)
    }

    fn with_ui(profile: CanvasProfile, source: &str) -> Self {
        let mut graph = Graph::new();
        graph.add_node(Node::container_frame(
            "Frame",
            CanvasRect::new(CanvasPoint::new(43.0, 52.0), CanvasSize::new(479.0, 218.0)),
            "Pipeline".into(),
        ));
        let [a, b, c, d, _] = [
            (70.0, 80.0, "Input"),
            (400.0, 80.0, "Output"),
            (250.0, 10.0, "Blend"),
            (250.0, 224.0, "Preview"),
            (1600.0, 160.0, "Offscreen"),
        ]
        .map(|(x, y, title)| {
            graph.add_node(
                Node::new("Operator", CanvasPoint::new(x, y), title.to_owned())
                    .with_fixed_size(CanvasSize::new(90.0, 54.0)),
            )
        });
        graph.add_edge(
            Edge::between_nodes(a, b)
                .with_id(jellyflow::EdgeId::from_u64(1))
                .with_route(EdgeRoute::Straight)
                .with_target_marker(EdgeMarkerKind::ArrowClosed),
        );
        graph.add_edge(
            Edge::between_nodes(c, d)
                .with_id(jellyflow::EdgeId::from_u64(2))
                .with_route(EdgeRoute::Straight),
        );
        Self::mount(profile, graph, a, source)
    }

    fn with_graph(profile: CanvasProfile, graph: Graph<String>, node: GraphNodeId) -> Self {
        Self::mount(profile, graph, node, UI)
    }

    fn mount(
        profile: CanvasProfile,
        graph: Graph<String>,
        node: GraphNodeId,
        source: &str,
    ) -> Self {
        let mut fixture = Self::unframed(profile, graph, node, source);
        fixture.frame();
        fixture
    }

    fn unframed(
        profile: CanvasProfile,
        graph: Graph<String>,
        node: GraphNodeId,
        source: &str,
    ) -> Self {
        let mut ui = FretTester::mount(
            parse_blueprint(source).unwrap(),
            "Main",
            (WIDTH as f32, HEIGHT as f32),
            CONTROL_TAGS,
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        ui.tree.set_shortcut_platform(ShortcutPlatform::Control);
        let pane = ui.tree.find_by_key(ui.root(), "pane").unwrap();
        let bounds = ui.tree.visual_bounds(pane).unwrap();
        assert_eq!(bounds, Rect::new(16.0, 16.0, 640.0, 384.0));
        let bridge = ui
            .with_mount(|tree, _, _, mounted| {
                JellyflowFretBridge::mount(
                    tree,
                    mounted,
                    pane,
                    CanvasEngine::new(profile),
                    GraphStore::new(graph),
                )
                .unwrap()
                .with_node_title(String::as_str)
            })
            .unwrap();
        Self {
            ui,
            bridge,
            pane,
            bounds,
            node,
            now: 0,
        }
    }

    fn frame(&mut self) {
        self.bridge.update_frame(self.bounds, |_, _, _| {}).unwrap();
    }

    fn send(&mut self, event: InputEvent) -> CanvasEffects {
        self.send_with_editor(event, false)
    }

    fn send_with_editor(&mut self, event: InputEvent, editing: bool) -> CanvasEffects {
        self.now += FRAME_NS;
        let root = self.ui.root();
        let response = self.ui.dispatch_raw(event.clone());
        self.bridge.handle_input(
            &mut self.ui.tree,
            root,
            &event,
            &response,
            self.now,
            editing,
        )
    }

    fn serve(&mut self, now: u64) -> CanvasEffects {
        self.now = now;
        let result = self.bridge.advance(&mut self.ui.tree, now);
        self.frame();
        result
    }

    fn park(&mut self) {
        for _ in 0..180 {
            match self.bridge.wake_demand() {
                WakeDemand::Parked => return,
                WakeDemand::ContinuousFrame => self.serve(self.now + FRAME_NS),
                WakeDemand::OneShotDeadline { deadline_ns } => {
                    self.serve(self.now.max(deadline_ns))
                }
            };
        }
        panic!(
            "canvas failed to park: {:?}",
            self.bridge.engine().diagnostics()
        );
    }

    fn origin(&self) -> CanvasPoint {
        self.bridge.store().graph().nodes[&self.node].pos
    }

    fn item(&self) -> NodeLayoutItem {
        *self
            .bridge
            .frame()
            .unwrap()
            .foreground_nodes
            .iter()
            .find(|item| item.id == self.node)
            .unwrap()
    }

    fn surface_point(&self, point: [f32; 2]) -> [f32; 2] {
        [self.bounds.x + point[0], self.bounds.y + point[1]]
    }

    fn node_center(&self) -> [f32; 2] {
        let center = self.item().screen_rect().center().unwrap();
        self.surface_point([center.x, center.y])
    }

    fn click(&mut self, point: [f32; 2]) -> CanvasEffects {
        let mut effects = self.send(mouse(PointerPhase::Down(PRIMARY), point));
        let up = self.send(mouse(PointerPhase::Up(PRIMARY), point));
        effects.redraw |= up.redraw;
        effects.consumed |= up.consumed;
        effects.events.extend(up.events);
        effects
    }

    fn apply_remote(&mut self, changes: Vec<GraphChange>) -> CanvasEffects {
        let batch = ChangeBatch::new(changes).with_source_id(self.bridge.store().source_id());
        self.now += FRAME_NS;
        self.bridge
            .apply_remote(&mut self.ui.tree, self.now, &batch)
    }
}

fn instant() -> CanvasProfile {
    CanvasProfile::workflow().with_motion(MotionProfile::instant())
}

fn mouse(phase: PointerPhase, point: [f32; 2]) -> InputEvent {
    phase.at(PointerId::Mouse, point)
}

fn key(key: KeyCode, modifiers: Modifiers) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, modifiers),
        repeat: false,
    }
}

#[test]
fn initial_zero_size_parks_with_an_unpresented_document() {
    let mut graph = Graph::new();
    let id = graph.add_node(Node::new(
        "Operator",
        CanvasPoint::new(0., 0.),
        "Input".into(),
    ));
    let mut f = Fixture::unframed(instant(), graph, id, UI);
    for now in [0, FRAME_NS] {
        assert!(f.bridge.begin_frame(Rect::default()).is_none());
        f.bridge.advance(&mut f.ui.tree, now);
        assert_eq!(f.bridge.wake_demand(), WakeDemand::Parked);
    }
}

#[test]
fn collapsed_pane_parks_even_after_visual_invalidation() {
    let mut f = Fixture::new(instant());
    assert!(f.bridge.frame().is_some());
    assert!(
        f.bridge
            .begin_frame(Rect {
                height: 0.,
                ..f.bounds
            })
            .is_none()
    );
    f.bridge.request_frame();
    assert!(f.bridge.frame().is_none());
    assert_eq!(f.bridge.wake_demand(), WakeDemand::Parked);
}

#[test]
fn suspended_pane_delivers_the_pending_settle_timer_once() {
    let mut f = Fixture::new(instant());
    f.send(mouse(
        PointerPhase::TrackpadScroll([10., 15.], Modifiers::default(), ScrollPhase::Ended),
        f.surface_point([300., 160.]),
    ));
    f.frame();
    let deadline = f.bridge.wake_demand().deadline_ns().unwrap();
    assert!(deadline > f.now);
    assert!(f.bridge.begin_frame(Rect::default()).is_none());
    assert_eq!(f.bridge.wake_demand().deadline_ns(), Some(deadline));
    let effects = f.bridge.advance(&mut f.ui.tree, deadline);
    assert!(
        effects
            .events
            .iter()
            .any(|event| matches!(event, CanvasEvent::ViewportSettled(_)))
    );
    assert_eq!(f.bridge.wake_demand(), WakeDemand::Parked);
}

#[test]
fn expanding_the_same_pane_rebuilds_once_and_parks() {
    let mut f = Fixture::new(instant());
    assert!(f.bridge.begin_frame(Rect::default()).is_none());
    let mut passes = 0;
    for _ in 0..2 {
        let frame = f
            .bridge
            .update_frame(f.bounds, |_, _, _| passes += 1)
            .unwrap();
        assert!(frame.foreground_nodes.iter().any(|item| item.id == f.node));
    }
    assert_eq!(passes, 1);
    assert_eq!(f.bridge.wake_demand(), WakeDemand::Parked);
}

#[test]
fn authored_estimates_yield_to_measurements_per_axis_and_socket() {
    use jellyflow::{
        HandlePosition, MeasuredPort, NodeSizing, Port, PortDirection, ViewPoint, ViewRect,
        ViewSize,
    };
    let mut graph = Graph::new();
    let id = graph.add_node(
        Node::new("Operator", CanvasPoint::new(30., 40.), "Auto".into())
            .with_sizing(NodeSizing::fixed_width(120.).with_fallback(CanvasSize::new(200., 80.))),
    );
    let port = graph.add_port(Port::new(id, "Input", PortDirection::In).with_fallback_ratio(0.25));
    let mut f = Fixture::with_graph(instant(), graph, id);
    let anchor = |f: &Fixture| {
        f.bridge
            .engine()
            .view()
            .port_anchor(f.bridge.store(), port)
            .unwrap()
            .point
    };
    assert_eq!(f.item().screen_size, ViewSize::new(120., 80.));
    assert_eq!(anchor(&f), CanvasPoint::new(30., 60.));
    f.bridge.request_frame();
    f.bridge
        .update_frame(f.bounds, |_, mount, measurements| {
            let origin = mount.foreground_nodes[0].screen_top_left;
            let socket = MeasuredPort::from_view_rect(
                port,
                HandlePosition::Left,
                ViewRect::new(
                    ViewPoint::new(origin.x, origin.y + 32.),
                    ViewSize::new(6., 12.),
                ),
                origin,
                mount.viewport.zoom,
            )
            .unwrap();
            measurements.push(NodeMeasurement::new(
                id,
                CanvasSize::new(180., 64.),
                PortMeasurement::Measured(vec![socket]),
            ));
        })
        .unwrap();
    assert_eq!(f.item().screen_size, ViewSize::new(120., 64.));
    assert_eq!(anchor(&f), CanvasPoint::new(30., 78.));
}

#[test]
fn mount_measurements_flow_into_the_completed_plan_once_per_dirty_frame() {
    let mut graph = Graph::new();
    let node = graph.add_node(Node::new(
        "Auto",
        CanvasPoint::new(30.0, 40.0),
        "Auto size".into(),
    ));
    let mut fixture = Fixture::with_graph(instant(), graph, node);
    fixture.bridge.request_frame();
    let frame = fixture
        .bridge
        .update_frame(fixture.bounds, |store, mount, measurements| {
            assert_eq!(mount.document(), store.source_id());
            assert_eq!(mount.foreground_nodes[0].id, node);
            measurements.push(NodeMeasurement::new(
                node,
                CanvasSize::new(133.0, 56.0),
                PortMeasurement::Unreported,
            ));
        })
        .unwrap();
    assert!(frame.geometry_measured);
    assert_eq!(frame.foreground_nodes[0].screen_size.width, 133.0);
    assert_eq!(frame.foreground_nodes[0].screen_size.height, 56.0);
    let revision = frame.frame_rev;
    let repeated = fixture
        .bridge
        .update_frame(fixture.bounds, |_, _, _| panic!("idle mount pass"))
        .unwrap();
    assert_eq!(repeated.frame_rev, revision);
    assert_eq!(fixture.bridge.wake_demand(), WakeDemand::Parked);
}

#[test]
fn retained_input_pans_zooms_and_commits_one_node_drag() {
    let mut profile = instant();
    profile.gestures.alignment_snap_px = None;
    let mut fixture = Fixture::new(profile);
    let before = fixture.item();
    let point = fixture.surface_point([20.0, 24.0]);
    let pan_end = [point[0] + 40.0, point[1] + 28.0];
    assert!(
        fixture
            .send(mouse(PointerPhase::Down(MIDDLE), point))
            .consumed
    );
    assert_eq!(
        fixture
            .ui
            .tree
            .pointer_capture(PointerId::Mouse)
            .unwrap()
            .target,
        fixture.pane
    );
    fixture.send(mouse(PointerPhase::Move([40.0, 28.0]), pan_end));
    fixture.send(mouse(PointerPhase::Up(MIDDLE), pan_end));
    fixture.frame();
    let panned = fixture.item();
    assert_eq!(panned.screen_top_left.x - before.screen_top_left.x, 40.0);
    assert_eq!(panned.screen_top_left.y - before.screen_top_left.y, 28.0);

    let anchor = fixture.node_center();
    assert!(
        fixture
            .send(mouse(
                PointerPhase::Wheel([0.0, -40.0], Modifiers::default()),
                anchor
            ))
            .consumed
    );
    fixture.frame();
    let zoomed = fixture.item();
    assert!(zoomed.screen_size.width > panned.screen_size.width);
    let fixed = fixture.node_center();
    assert!((fixed[0] - anchor[0]).abs() < 0.01 && (fixed[1] - anchor[1]).abs() < 0.01);

    let zoom = fixture.bridge.engine().viewport().zoom;
    let origin = fixture.origin();
    let end = [fixed[0] + 40.0, fixed[1] + 32.0];
    fixture.send(mouse(PointerPhase::Down(PRIMARY), fixed));
    fixture.send(mouse(PointerPhase::Move([40.0, 32.0]), end));
    fixture.frame();
    assert_eq!(fixture.origin(), origin);
    assert!((fixture.item().screen_top_left.x - zoomed.screen_top_left.x - 40.0).abs() < 0.05);
    let effects = fixture.send(mouse(PointerPhase::Up(PRIMARY), end));
    assert!(matches!(
        effects.apply_outcomes.last(),
        Some(ApplyOutcome::Applied(_))
    ));
    assert!(fixture.ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(fixture.bridge.store().undo_len(), 1);
    let new = fixture.origin();
    assert!((new.x - origin.x - 40.0 / zoom).abs() < 0.01);
    assert!((new.y - origin.y - 32.0 / zoom).abs() < 0.01);
    fixture.frame();
    assert_eq!(fixture.item().canonical_pos, new);
    assert_eq!(fixture.bridge.frame().unwrap().stats.routed_edges, 2);
}

#[test]
fn capture_cancels_on_pointer_cancel_and_window_blur() {
    let mut fixture = Fixture::new(instant());
    let start = fixture.node_center();
    let origin = fixture.origin();
    for terminal in [
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        InputEvent::WindowFocus(false),
    ] {
        fixture.send(mouse(PointerPhase::Down(PRIMARY), start));
        fixture.send(mouse(
            PointerPhase::Move([20.0, 12.0]),
            [start[0] + 20.0, start[1] + 12.0],
        ));
        assert!(fixture.bridge.engine().has_active_gesture());
        fixture.send(terminal);
        assert!(!fixture.bridge.engine().has_active_gesture());
        assert!(fixture.ui.tree.pointer_capture(PointerId::Mouse).is_none());
        assert_eq!(fixture.origin(), origin);
        assert_eq!(fixture.bridge.store().undo_len(), 0);
        fixture.send(mouse(PointerPhase::Up(PRIMARY), start));
        fixture.frame();
    }
}

#[test]
fn phase_aware_scroll_and_pinch_rearm_one_shots_and_park() {
    let mut fixture = Fixture::new(instant());
    let anchor = fixture.surface_point([300.0, 160.0]);
    fixture.send(mouse(
        PointerPhase::TrackpadScroll([10.0, 15.0], Modifiers::default(), ScrollPhase::Started),
        anchor,
    ));
    fixture.frame();
    assert_eq!(
        fixture.bridge.engine().viewport().pan,
        CanvasPoint::new(-10.0, -15.0)
    );
    let first = fixture.bridge.wake_demand().deadline_ns().unwrap();
    fixture.send(mouse(
        PointerPhase::TrackpadScroll([3.0, 7.0], Modifiers::default(), ScrollPhase::Ended),
        anchor,
    ));
    fixture.frame();
    let second = fixture.bridge.wake_demand().deadline_ns().unwrap();
    assert!(second > first);
    assert_eq!(fixture.bridge.engine().viewport().zoom, 1.0);
    let settled = |effects: CanvasEffects| {
        effects
            .events
            .iter()
            .filter(|e| matches!(e, CanvasEvent::ViewportSettled(_)))
            .count()
    };
    assert_eq!(settled(fixture.serve(first)), 0);
    assert!(
        fixture
            .send(mouse(
                PointerPhase::Pinch(0.25, ScrollPhase::Started),
                anchor
            ))
            .consumed
    );
    let expected_pinch = fret_core::input::pinch_magnification_factor(0.25) as f32;
    assert_eq!(fixture.bridge.engine().viewport().zoom, expected_pinch);
    fixture.send(mouse(
        PointerPhase::Pinch(0.8, ScrollPhase::Cancelled),
        anchor,
    ));
    fixture.frame();
    assert_eq!(fixture.bridge.engine().viewport().zoom, expected_pinch);
    let pinch = fixture.bridge.wake_demand().deadline_ns().unwrap();
    assert!(pinch > second);
    assert_eq!(settled(fixture.serve(pinch)), 1);
    assert_eq!(fixture.bridge.wake_demand(), WakeDemand::Parked);
    let idle = fixture.serve(pinch + 10 * FRAME_NS);
    assert!(!idle.redraw);
    assert_eq!(settled(idle), 0);
}

#[test]
fn reduced_motion_finishes_camera_layout_and_exiting_ink() {
    let mut fixture = Fixture::new(CanvasProfile::workflow().with_motion(MotionProfile::fluid()));
    let point = fixture.node_center();
    let deleted = fixture
        .bridge
        .frame()
        .unwrap()
        .foreground_nodes
        .iter()
        .find(|item| item.id != fixture.node)
        .unwrap()
        .id;
    fixture.send(mouse(PointerPhase::Move([0.0; 2]), point));
    let node = fixture.node;
    fixture.apply_remote(vec![GraphChange::MoveNodes(vec![(
        node,
        CanvasPoint::new(99.0, 61.0),
    )])]);
    fixture.apply_remote(vec![GraphChange::Delete {
        nodes: vec![deleted],
        edges: vec![],
    }]);
    fixture.send(mouse(
        PointerPhase::Wheel([0.0, -100.0], Modifiers::default()),
        point,
    ));
    fixture.frame();
    assert!(fixture.bridge.engine().is_layout_animating());
    let ghost = fixture.bridge.frame().unwrap().exiting_nodes[0];
    let rect = ghost.scaled_screen_rect();
    let expected = Rect::new(
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    );
    let mut draw = DrawList::new();
    fixture.bridge.record_sandwich(&mut draw, |_, _, _| {});
    assert!(draw.commands().iter().any(|cmd| matches!(cmd,
        DrawCmd::SdfQuad { bounds, fill, border_width, .. }
            if *bounds == expected && fill.a == ghost.opacity && *border_width == BorderWidths::all(1.5))));
    let destination = fixture.bridge.engine().viewport_destination();
    assert_ne!(fixture.bridge.engine().viewport(), destination);
    assert_eq!(fixture.bridge.wake_demand(), WakeDemand::ContinuousFrame);

    fixture.ui.tree.set_reduced_motion(true);
    fixture.serve(fixture.now + FRAME_NS);
    let frame = fixture.bridge.frame().unwrap();
    assert_eq!(frame.viewport, destination);
    assert_eq!(fixture.item().pos, fixture.origin());
    assert!(frame.exiting_nodes.is_empty() && frame.exiting_edges.is_empty());
    assert!(!fixture.bridge.engine().needs_visual_frame());
    assert!(!fixture.bridge.engine().needs_tick());
    assert_eq!(fixture.bridge.wake_demand(), WakeDemand::Parked);
    fixture.send(mouse(
        PointerPhase::Wheel([0.0, -30.0], Modifiers::default()),
        point,
    ));
    assert_eq!(
        fixture.bridge.engine().viewport(),
        fixture.bridge.engine().viewport_destination()
    );
    fixture.park();
}

#[test]
fn cached_minimap_reuses_cards_and_debug_overlay_is_opt_in() {
    let mut profile = instant();
    profile.scene.offscreen_indicators = OffscreenIndicatorPolicy::standard();
    let mut fixture = Fixture::new(profile);
    let frame = fixture.bridge.frame().unwrap();
    assert!(!frame.offscreen_indicators().is_empty());
    assert!(fixture.bridge.debug_scene().is_none());
    let minimap = fixture.bridge.minimap_scene().unwrap();
    let cards = minimap.nodes.as_ptr();
    let edges = minimap.edges.as_ptr();
    let lens = minimap.viewport_rect;
    let anchor = fixture.node_center();
    fixture.send(mouse(
        PointerPhase::Wheel([0.0, -40.0], Modifiers::default()),
        anchor,
    ));
    fixture.frame();
    let minimap = fixture.bridge.minimap_scene().unwrap();
    assert_eq!(cards, minimap.nodes.as_ptr());
    assert_eq!(edges, minimap.edges.as_ptr());
    assert_ne!(lens, minimap.viewport_rect);

    let mut layers = DebugOverlayLayers::default();
    layers.spatial_bounds = true;
    fixture.bridge.set_debug_overlay(Some(layers));
    fixture.frame();
    assert!(
        !fixture
            .bridge
            .debug_scene()
            .unwrap()
            .spatial_bounds
            .is_empty()
    );
    let mut draw = DrawList::new();
    fixture.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let debug_commands = draw.commands().len();
    fixture.bridge.set_debug_overlay(None);
    fixture.frame();
    assert!(fixture.bridge.debug_scene().is_none());
    draw.clear();
    fixture.bridge.record_sandwich(&mut draw, |_, _, _| {});
    assert!(draw.commands().len() < debug_commands);
}

#[test]
fn a11y_titles_selection_and_editor_fence_follow_the_retained_focus() {
    let mut fixture = Fixture::new(instant());
    let surface = fixture.ui.root();
    let mut announcements = fixture.ui.tree.subscribe_a11y_announcements(surface);
    let point = fixture.node_center();
    assert!(
        fixture
            .click(point)
            .events
            .iter()
            .any(|event| matches!(event, CanvasEvent::SelectionChanged { .. }))
    );
    fixture.frame();
    assert_eq!(fixture.ui.tree.focused(), Some(fixture.pane));
    let card = fixture.ui.tree.find_by_key(surface, "card").unwrap();
    let item = fixture.item();
    assert!(
        fixture
            .bridge
            .project_card_semantics(&mut fixture.ui.tree, &item, card)
    );
    let semantics = fixture.ui.tree.semantics_projection().node(card).unwrap();
    assert_eq!(
        semantics.label.as_deref(),
        Some("Input, Operator, selected")
    );
    assert!(semantics.flags.contains(SemanticsFlags::SELECTED));
    let delivered = announcements.pull(&fixture.ui.tree);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].text.as_str(), "Input selected");

    assert!(
        !fixture
            .send_with_editor(key(KeyCode::Delete, Modifiers::default()), true)
            .consumed
    );
    assert!(
        fixture
            .bridge
            .store()
            .graph()
            .nodes
            .contains_key(&fixture.node)
    );
    let other = fixture.ui.tree.find_by_key(surface, "other").unwrap();
    fixture.ui.tree.set_focus(Some(other));
    assert_eq!(fixture.ui.tree.focused(), Some(other));
    assert!(
        !fixture
            .send(key(KeyCode::Delete, Modifiers::default()))
            .consumed
    );
    assert!(
        fixture
            .bridge
            .store()
            .graph()
            .nodes
            .contains_key(&fixture.node)
    );
    fixture.ui.tree.set_focus(Some(fixture.pane));
    assert_eq!(fixture.ui.tree.focused(), Some(fixture.pane));
    assert!(
        fixture
            .send(key(KeyCode::Delete, Modifiers::default()))
            .consumed
    );
    assert!(
        !fixture
            .bridge
            .store()
            .graph()
            .nodes
            .contains_key(&fixture.node)
    );
}

#[test]
fn local_undo_respects_remote_receipts_and_active_drag_cancellation() {
    let mut fixture = Fixture::new(instant());
    let origin = fixture.origin();
    let point = fixture.node_center();
    let end = [point[0] + 36.0, point[1] + 12.0];
    fixture.send(mouse(PointerPhase::Down(PRIMARY), point));
    fixture.send(mouse(PointerPhase::Move([36.0, 12.0]), end));
    fixture.send(mouse(PointerPhase::Up(PRIMARY), end));
    fixture.frame();
    assert_eq!(fixture.bridge.store().undo_len(), 1);
    let moved = fixture.origin();
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    assert!(
        fixture
            .send(key(KeyCode::Character("z".into()), ctrl))
            .consumed
    );
    assert_eq!(fixture.origin(), origin);
    assert!(
        fixture
            .send(key(KeyCode::Character("y".into()), ctrl))
            .consumed
    );
    assert_eq!(fixture.origin(), moved);
    let remote = CanvasPoint::new(140.0, 160.0);
    let node = fixture.node;
    assert!(matches!(
        fixture
            .apply_remote(vec![GraphChange::MoveNodes(vec![(node, remote)])])
            .apply_outcomes
            .last(),
        Some(ApplyOutcome::Applied(_))
    ));
    assert_eq!(fixture.bridge.store().undo_len(), 1);
    fixture.send(key(KeyCode::Character("z".into()), ctrl));
    assert_eq!(fixture.origin(), origin);
    assert_eq!(fixture.bridge.store().undo_len(), 0);
    // Guarded redo restores the live remote position rather than the pre-remote local drag.
    fixture.send(key(KeyCode::Character("y".into()), ctrl));
    assert_eq!(fixture.origin(), remote);
    fixture.frame();

    let point = fixture.node_center();
    fixture.send(mouse(PointerPhase::Down(PRIMARY), point));
    fixture.send(mouse(
        PointerPhase::Move([24.0, 0.0]),
        [point[0] + 24.0, point[1]],
    ));
    assert!(fixture.bridge.engine().has_active_gesture());
    fixture.apply_remote(vec![GraphChange::Delete {
        nodes: vec![node],
        edges: vec![],
    }]);
    assert!(!fixture.bridge.engine().has_active_gesture());
    assert!(fixture.ui.tree.pointer_capture(PointerId::Mouse).is_none());
    let stale = fixture.send(mouse(PointerPhase::Up(PRIMARY), point));
    assert!(stale.apply_outcomes.last().is_none());
    assert!(!fixture.bridge.store().graph().nodes.contains_key(&node));
}

#[test]
fn idle_update_and_draw_have_separate_allocation_budgets() {
    let mut profile = instant();
    profile.scene.edge_crossings = EdgeCrossingPolicy::subtle();
    let mut fixture = Fixture::new(profile);
    let mut draw = DrawList::new();
    let anchor = fixture.node_center();
    for pass in 0..12 {
        let gesture = if pass % 2 == 0 {
            PointerPhase::Wheel([0.0, -12.0], Modifiers::default())
        } else {
            PointerPhase::TrackpadScroll([3.0, 5.0], Modifiers::default(), ScrollPhase::Ended)
        };
        assert!(fixture.send(mouse(gesture, anchor)).consumed);
        let (_, update) = measure_allocations(|| fixture.frame());
        let (_, idle) = measure_allocations(|| {
            let effects = fixture.bridge.advance(&mut fixture.ui.tree, fixture.now);
            assert!(!effects.redraw);
            fixture.frame();
        });
        assert_eq!(idle, 0);
        if pass >= 4 {
            assert_eq!(update, 0, "camera update {pass}");
        }
        let (_, allocations) = measure_allocations(|| {
            draw.clear();
            fixture.bridge.record_sandwich(&mut draw, |_, _, _| {});
        });
        if pass >= 4 {
            assert_eq!(allocations, 0, "projection of changing frame {pass}");
        }
    }
}

#[test]
fn endpoint_bridge_keeps_the_original_shaft_continuous() {
    let mut profile = instant();
    // The horizontal shaft spans x=160..400. The crossing at x=295 reaches the target.
    profile.scene.edge_crossings = EdgeCrossingPolicy::Bridge {
        width_px: 220.,
        max_crossings: 8,
    };
    let mut f = Fixture::new(profile);
    f.bridge = f.bridge.with_edge_style(|_, id, _, _| {
        (id == jellyflow::EdgeId::from_u64(1)).then(|| {
            fret_graph::EdgeInk::solid(Color::WHITE).with_target_marker(EdgeMarkerKind::None)
        })
    });
    let frame = f.bridge.frame().unwrap();
    let plan = &frame.edge_plan;
    let edge = &plan.resting_edges[0];
    let gaps = plan.crossing_gaps(edge);
    assert_eq!(gaps.len(), 1);
    assert!(!jellyflow::build_bridge_path_into(
        plan.paint_commands(edge, f.bridge.engine().view()).unwrap(),
        frame.viewport,
        gaps,
        &mut Default::default(),
        &mut Vec::new(),
    ));
    let mut draw = DrawList::new();
    f.bridge.record_sandwich(&mut draw, |_, _, _| {});
    assert!(draw.commands().iter().any(|cmd| matches!(cmd,
        DrawCmd::SdfQuad { bounds, fill, .. } if *fill == Color::WHITE && bounds.x == 160. && bounds.width == 240.
    )));
}

#[test]
fn selected_minimap_container_without_accent_keeps_translucent_fill() {
    let mut f = Fixture::new(instant());
    let group = f.bridge.minimap_scene().unwrap().containers[0].node;
    f.bridge.focus_node(
        &mut f.ui.tree,
        group,
        jellyflow::FocusOptions::default().with_select(true),
    );
    f.frame();
    let item = &f.bridge.minimap_scene().unwrap().containers[0];
    assert!(item.selected);
    let r = item.rect;
    let expected = Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height);
    let mut draw = DrawList::new();
    f.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let fill = draw
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. } if *bounds == expected => Some(*fill),
            _ => None,
        })
        .unwrap();
    let paint = GraphPaint::default();
    assert_ne!(fill, paint.selection);
    assert!(fill.a > 0. && fill.a < 1.);
    assert_eq!(fill, paint.selection_fill);
}

#[test]
fn crossing_policies_preserve_tapers_and_reuse_pane_buffers() {
    for policy in [
        EdgeCrossingPolicy::Gap {
            width_px: 24.,
            max_crossings: 8,
        },
        EdgeCrossingPolicy::Halo {
            width_px: 24.,
            max_crossings: 8,
        },
        EdgeCrossingPolicy::Bridge {
            width_px: 24.,
            max_crossings: 8,
        },
    ] {
        let mut profile = instant();
        profile.scene.edge_crossings = policy;
        let mut f = Fixture::new(profile);
        f.bridge = f.bridge.with_edge_style(|_, id, _, _| {
            (id == jellyflow::EdgeId::from_u64(1))
                .then(|| fret_graph::EdgeInk::solid(Color::WHITE).with_taper(6., 2.))
        });
        let plan = &f.bridge.frame().unwrap().edge_plan;
        let center = plan.crossing_gaps(&plan.resting_edges[0])[0].center_canvas;
        let mut draw = DrawList::new();
        let mut record = || {
            draw.clear();
            f.bridge.record_sandwich(&mut draw, |_, _, _| {});
        };
        record();
        assert_eq!(measure_allocations(record).1, 0, "{policy:?}");
        let strips = draw.commands().iter().filter_map(|cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. }
                if fill.r == 1. && fill.g == 1. && fill.b == 1. =>
            {
                Some((*bounds, fill.a))
            }
            _ => None,
        });
        let feather = strips.clone().any(|(_, alpha)| alpha > 0. && alpha < 1.);
        let raised = strips.clone().any(|(r, _)| r.y + r.height < center.y - 4.);
        assert_eq!(feather, matches!(policy, EdgeCrossingPolicy::Halo { .. }));
        assert_eq!(raised, matches!(policy, EdgeCrossingPolicy::Bridge { .. }));
        if !raised {
            assert!(
                strips
                    .clone()
                    .any(|(r, _)| r.x + r.width < center.x && r.height > 5.)
            );
            assert!(strips.clone().any(|(r, _)| r.x > center.x && r.height < 5.));
            assert!(
                strips
                    .clone()
                    .all(|(r, _)| r.x > center.x || r.x + r.width < center.x)
            );
        }
    }
}

#[test]
fn raster_smoke_paints_the_crossing_gap_arrowhead_and_minimap_in_a_retained_pane() {
    let mut profile = instant();
    profile.scene.edge_crossings = EdgeCrossingPolicy::subtle();
    let mut fixture = Fixture::new(profile);
    fixture.bridge = fixture.bridge.with_node_accent(|node, _, _| {
        Some(match node.data.as_str() {
            "Input" => Color::from_srgb8(255, 153, 76, 255),
            "Output" => Color::from_srgb8(89, 181, 255, 255),
            "Preview" => Color::from_srgb8(85, 206, 161, 255),
            _ => Color::from_srgb8(169, 148, 235, 255),
        })
    });
    let mut paint = GraphPaint::default();
    paint.show_grid = false;
    fixture.bridge.set_paint(paint);
    fixture.frame();
    let frame = fixture.bridge.frame().unwrap();
    assert_eq!(
        frame
            .edge_plan
            .crossing_gaps(&frame.edge_plan.resting_edges[0])
            .len(),
        1
    );
    let minimap = frame.minimap_projection.unwrap().panel_rect;

    let root = fixture.ui.root();
    let (tree, text) = fixture.ui.tree_and_text_cache();
    let mut draw = DrawList::new();
    extract_draw_list_with_overlay(
        tree,
        root,
        text,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
        &mut fixture.bridge,
    );
    let mut bytes = vec![0; (WIDTH * HEIGHT * 4) as usize];
    let mut cpu = CpuUiRenderer::new();
    cpu.set_threads(1);
    cpu.render(
        &draw,
        CpuTarget {
            pixels: &mut bytes,
            width: WIDTH,
            height: HEIGHT,
            stride: WIDTH as usize * 4,
            format: CpuPixelFormat::Rgba8Srgb,
            scale_factor: 1.0,
        },
        DamageRegion::FULL,
        text,
    )
    .unwrap();
    let image = RgbaImage::from_rgba8([WIDTH, HEIGHT], bytes).unwrap();
    let local = |x, y| image.pixel(x + 16, y + 16).unwrap();
    assert_eq!(image.pixel(12, 12).unwrap(), [0; 4]);
    assert_ne!(local(90, 105), local(65, 105));
    assert_ne!(local(250, 106), local(250, 102));
    // Translucent backdrop dithering may differ by one sRGB step.
    assert!(
        local(292, 106)
            .into_iter()
            .zip(local(292, 102))
            .all(|(a, b)| a.abs_diff(b) <= 1)
    );
    assert_ne!(local(392, 109), local(392, 113));
    let x = minimap.origin.x as u32;
    let y = (minimap.origin.y + minimap.size.height * 0.5) as u32;
    assert_ne!(local(x, y), local(x - 3, y));
    let map = fixture.bridge.minimap_scene().unwrap();
    let input = map
        .nodes
        .iter()
        .find(|n| n.node == fixture.node)
        .unwrap()
        .rect;
    let [r, _, b, _] = local(
        (input.origin.x + input.size.width * 0.5) as u32,
        (input.origin.y + input.size.height * 0.5) as u32,
    );
    assert!(r > b && r > 150, "input thumbnail lost its orange accent");
    if let Some(path) = std::env::var_os("FRET_JELLYFLOW_BRIDGE_PNG") {
        image.save_png(Path::new(&path)).unwrap();
    }
}

#[test]
fn retained_widgets_paint_inside_the_sandwich_before_marquee_feedback() {
    let mut fixture = Fixture::new(instant());
    let point = fixture.surface_point([18.0, 24.0]);
    fixture.send(mouse(PointerPhase::Down(PRIMARY), point));
    fixture.send(mouse(
        PointerPhase::Move([20.0, 28.0]),
        [point[0] + 20.0, point[1] + 28.0],
    ));
    fixture.frame();
    assert!(
        fixture
            .bridge
            .frame()
            .unwrap()
            .presentation
            .marquee_rect
            .is_some()
    );
    let mut draw = DrawList::new();
    let mut retained_start = 0;
    fixture
        .bridge
        .record_sandwich(&mut draw, |out, frame, opacity| {
            assert_eq!(opacity, 1.0);
            assert!(!frame.foreground_nodes.is_empty());
            retained_start = out.commands().len();
            out.push_quad(
                Rect::new(19.0, 25.0, 6.0, 8.0),
                Color::WHITE,
                BorderWidths::default(),
                1.0,
                QuadPaint::default(),
            );
        });
    assert!(matches!(draw.commands()[0], DrawCmd::PushClip(_)));
    assert!(matches!(
        draw.commands()[retained_start],
        DrawCmd::SdfQuad { .. }
    ));
    assert!(matches!(
        draw.commands()[retained_start + 1],
        DrawCmd::SdfQuad { .. }
    ));
    assert!(matches!(draw.commands().last(), Some(DrawCmd::PopClip)));
}

#[test]
fn canvas_key_claims_never_capture_retained_descendants() {
    use fret_core::{ActionId, NavDirection, SeatId};
    use jellyflow::EndEditFocusPolicy;
    let source = UI.replace(
        "            frame(",
        r#"
            button(key: "child", w: 80dp, h: 26dp, a11y_label: "Run")
            text_input(key: "editor", w: 120dp, h: 26dp, a11y_label: "Name")
            frame("#,
    );
    let mut f = Fixture::with_ui(instant(), &source);
    let root = f.ui.root();
    let child = f.ui.tree.find_by_key(root, "child").unwrap();
    let editor = f.ui.tree.find_by_key(root, "editor").unwrap();
    f.ui.tree.set_click_action(child, Some(ActionId(88)));
    for code in [KeyCode::Enter, KeyCode::Space] {
        f.ui.tree.set_focus(Some(f.pane));
        f.send(key(
            KeyCode::Arrow(NavDirection::Right),
            Modifiers::default(),
        ));
        assert_eq!(f.ui.tree.input_control_key(), Some(f.pane));
        f.ui.tree.set_focus(Some(child));
        assert!(!f.send(key(code.clone(), Modifiers::default())).consumed);
        let activated = f.ui.tree.input_activation() == Some(child);
        f.send(InputEvent::KeyUp {
            stroke: KeyStroke::logical(code, Modifiers::default()),
        });
        assert!(activated || f.ui.tree.input_activation() == Some(child));
        assert_eq!(f.ui.tree.drain_actions().count(), 1);
    }
    f.ui.tree.set_focus(Some(editor));
    f.ui.tree.set_text_editing(editor, true);
    assert!(f.ui.tree.set_semantic_text_value(root, editor, "abc"));
    assert!(f.ui.tree.set_text_selection_utf16(editor, [2, 2]));
    assert!(
        !f.send(key(
            KeyCode::Arrow(NavDirection::Left),
            Modifiers::default()
        ))
        .consumed
    );
    assert_eq!(f.ui.tree.text_edit(editor).unwrap().caret(), 1);
    assert!(!f.send(key(KeyCode::Space, Modifiers::default())).consumed);
    assert_ne!(f.ui.tree.input_control_key(), Some(f.pane));
    f.bridge.end_edit_with_policy(
        &mut f.ui.tree,
        SeatId::PRIMARY,
        editor,
        EndEditFocusPolicy::Preserve,
    );
    assert_eq!(f.ui.tree.focused(), Some(editor));
    f.send_with_editor(key(KeyCode::Enter, Modifiers::default()), true);
    f.bridge.end_edit_with_policy(
        &mut f.ui.tree,
        SeatId::PRIMARY,
        editor,
        EndEditFocusPolicy::RestoreIfOwned,
    );
    assert_eq!(f.ui.tree.focused(), Some(f.pane));
    for code in [
        KeyCode::Enter,
        KeyCode::Space,
        KeyCode::Arrow(NavDirection::Down),
    ] {
        f.send(key(code, Modifiers::default()));
        assert_eq!(f.ui.tree.input_control_key(), Some(f.pane));
    }
}

#[test]
fn tab_cycles_exits_or_delegates_to_the_host() {
    use jellyflow::TabNavigationPolicy::*;
    for policy in [CycleNodes, ExitAtBoundary, Host] {
        let mut profile = instant();
        profile.bindings.tab_navigation = policy;
        let mut f = Fixture::new(profile);
        f.ui.tree.set_focus(Some(f.pane));
        let other = f.ui.tree.find_by_key(f.ui.root(), "other").unwrap();
        for index in 0..10 {
            f.send(key(KeyCode::Tab, Modifiers::default()));
            if f.ui.tree.focused() != Some(f.pane) {
                assert_eq!(f.ui.tree.focused(), Some(other));
                assert_eq!(index == 0, policy == Host);
                break;
            }
        }
        assert_eq!(f.ui.tree.focused() == Some(f.pane), policy == CycleNodes);
    }
}

#[test]
fn pinch_respects_listener_capture_and_consumed_terminal_samples() {
    use fret_core::{ActionId, CaptureIntercept, CaptureRule, EventKind};
    let mut f = Fixture::new(instant());
    let anchor = f.node_center();
    let pinch = |phase| mouse(PointerPhase::Pinch(0.25, phase), anchor);
    let listener = [(EventKind::Pinch, ActionId(77))];
    f.ui.tree.set_event_actions(f.pane, &listener);
    f.send(pinch(ScrollPhase::Started));
    f.send(pinch(ScrollPhase::Moved));
    f.send(pinch(ScrollPhase::Ended));
    assert_eq!(f.ui.tree.drain_actions().count(), 3);
    assert_eq!(f.bridge.engine().viewport().zoom, 1.);
    f.ui.tree.set_event_actions(f.pane, &[]);
    // Opaque hits truncate even the capture path. Allow the parent to participate.
    f.ui.tree
        .node_mut(f.pane)
        .unwrap()
        .edit_style(|style| style.pointer_filter = fret_core::PointerFilter::Pass)
        .unwrap();
    let parent = f.ui.tree.parent(f.pane).unwrap();
    f.ui.tree.set_capture_rules(
        parent,
        &[CaptureRule {
            events: CaptureIntercept::POINTER,
            action: Some(ActionId(78)),
            stop: true,
        }],
    );
    f.send(pinch(ScrollPhase::Started));
    f.send(pinch(ScrollPhase::Ended));
    assert_eq!(f.bridge.engine().viewport().zoom, 1.);
    assert_eq!(f.ui.tree.drain_actions().count(), 2);
    f.ui.tree.set_capture_rules(parent, &[]);
    f.ui.tree
        .node_mut(f.pane)
        .unwrap()
        .edit_style(|style| style.pointer_filter = fret_core::PointerFilter::Stop)
        .unwrap();
    for phase in [ScrollPhase::Ended, ScrollPhase::Cancelled] {
        let before = f.bridge.engine().viewport().zoom;
        assert!(f.send(pinch(ScrollPhase::Started)).consumed);
        f.ui.tree.set_event_actions(f.pane, &listener);
        f.send(pinch(ScrollPhase::Moved));
        f.send(pinch(phase));
        f.ui.tree.set_event_actions(f.pane, &[]);
        f.send(pinch(ScrollPhase::Ended));
        let expected_factor = fret_core::input::pinch_magnification_factor(0.25) as f32;
        assert!(
            (f.bridge.engine().viewport().zoom - before * expected_factor).abs() < 1e-5,
            "expected {} got {}",
            before * expected_factor,
            f.bridge.engine().viewport().zoom
        );
    }
}

#[test]
fn formatter_names_cards_announcements_and_the_visible_minimap_group() {
    use jellyflow::{CanvasA11yElement, CanvasA11yFormatter, default_a11y_label};
    struct Labels;
    impl CanvasA11yFormatter for Labels {
        fn format(&self, element: CanvasA11yElement<'_>) -> String {
            match element {
                CanvasA11yElement::Node {
                    title: Some(title), ..
                } => format!("Card {title}"),
                CanvasA11yElement::Selection {
                    focused_title: Some(title),
                    ..
                } => format!("Selected {title}"),
                CanvasA11yElement::MiniMap { total_nodes, .. } => {
                    format!("Overview of {total_nodes}")
                }
                _ => default_a11y_label(element),
            }
        }
    }
    let mut f = Fixture::new(instant());
    f.bridge = f.bridge.with_a11y_formatter(std::rc::Rc::new(Labels));
    let root = f.ui.root();
    let mut announcements = f.ui.tree.subscribe_a11y_announcements(root);
    f.click(f.node_center());
    f.frame();
    assert_eq!(
        announcements.pull(&f.ui.tree)[0].text.as_str(),
        "Selected Input"
    );
    let card = f.ui.tree.find_by_key(root, "card").unwrap();
    let item = f.item();
    assert!(f.bridge.project_card_semantics(&mut f.ui.tree, &item, card));
    assert_eq!(
        f.ui.tree.authored_semantics(card).unwrap().label.as_deref(),
        Some("Card Input")
    );
    assert!(f.bridge.project_minimap_semantics(&mut f.ui.tree, card));
    let group = f.ui.tree.authored_semantics(card).unwrap();
    assert_eq!(group.role, fret_core::semantics::SemanticsRole::Group);
    assert_eq!(group.label.as_deref(), Some("Overview of 6"));
}

#[test]
fn indicator_hit_frames_its_representative_and_focus_can_use_a_safe_anchor() {
    let mut profile = instant();
    profile.scene.offscreen_indicators = OffscreenIndicatorPolicy::standard();
    let mut f = Fixture::new(profile);
    let indicator = &f.bridge.frame().unwrap().offscreen_indicators()[0];
    let id = indicator.representative;
    let center = indicator.screen_rect.center().unwrap();
    let arrow = jellyflow::resolve_indicator_geometry(indicator, None, &Default::default(), 1.)
        .arrow
        .map(|p| [p.x, p.y]);
    let mut draw = DrawList::new();
    f.bridge.record_sandwich(&mut draw, |_, _, _| {});
    assert!(draw.commands().iter().any(|cmd| matches!(cmd,
        DrawCmd::PushClip(fret_render::ClipShape::Polygon(key)) if draw.clip_polygon(*key).unwrap().vertices() == arrow)));
    let effects = f.click(f.surface_point([center.x, center.y]));
    assert!(effects.events.iter().any(|event| matches!(event, CanvasEvent::OffscreenIndicatorClicked {representative, ..} if *representative == id)));
    f.frame();
    assert!(
        f.bridge
            .frame()
            .unwrap()
            .foreground_nodes
            .iter()
            .any(|item| item.id == id)
    );
    let options = jellyflow::FocusOptions::default()
        .with_viewport_anchor(jellyflow::ViewportAnchor::new(0.25, 0.5))
        .with_select(true);
    f.bridge.focus_node(&mut f.ui.tree, f.node, options);
    f.frame();
    assert!(f.item().selected);
    let point = f.item().screen_rect().center().unwrap();
    assert!(
        (point.x - 160.).abs() < 0.1 && (point.y - 192.).abs() < 0.1,
        "{point:?}"
    );
}

#[test]
fn motion_preferences_are_independent_and_blur_and_retire_finish_wakes() {
    let mut f = Fixture::new(CanvasProfile::workflow().with_motion(MotionProfile::fluid()));
    f.bridge.set_host_reduce_motion(&mut f.ui.tree, true);
    f.serve(FRAME_NS);
    assert!(f.bridge.engine().host_reduce_motion());
    assert!(!f.bridge.engine().system_reduce_motion());
    f.ui.tree.set_reduced_motion(true);
    f.bridge.set_host_reduce_motion(&mut f.ui.tree, false);
    assert!(f.bridge.engine().system_reduce_motion());
    assert!(f.bridge.engine().is_motion_disabled());
    f.ui.tree.set_reduced_motion(false);
    f.serve(2 * FRAME_NS);
    assert!(!f.bridge.engine().is_motion_disabled());
    for retire in [false, true] {
        let anchor = f.node_center();
        f.send(mouse(
            PointerPhase::Wheel([0., -40.], Modifiers::default()),
            anchor,
        ));
        assert!(f.bridge.engine().is_camera_active());
        if retire {
            f.bridge.retire(&mut f.ui.tree);
        } else {
            f.send(InputEvent::WindowFocus(false));
            f.frame();
        }
        assert!(!f.bridge.engine().needs_visual_frame());
        assert!(f.bridge.engine().pending_viewport_settle_wake().is_none());
        assert_eq!(f.bridge.wake_demand(), WakeDemand::Parked);
        if !retire {
            f.send(InputEvent::WindowFocus(true));
            f.frame();
        }
    }
}

#[test]
fn undo_reports_skipped_history_after_remote_deletion() {
    let mut f = Fixture::new(instant());
    let point = f.node_center();
    let end = [point[0] + 40., point[1]];
    f.send(mouse(PointerPhase::Down(PRIMARY), point));
    f.send(mouse(PointerPhase::Move([40., 0.]), end));
    f.send(mouse(PointerPhase::Up(PRIMARY), end));
    assert_eq!(f.bridge.store().undo_len(), 1);
    f.apply_remote(vec![GraphChange::Delete {
        nodes: vec![f.node],
        edges: vec![],
    }]);
    let effects = f.send(key(
        KeyCode::Character("z".into()),
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
    ));
    assert!(
        effects.events.iter().any(|event| matches!(
            event,
            CanvasEvent::UndoConflict {
                skipped_conflicted: 1,
                ..
            }
        )),
        "{effects:?}"
    );
}

#[test]
fn pinch_magnification_is_exponential_symmetric_and_spike_safe() {
    let mut f = Fixture::new(instant());
    let anchor = f.node_center();
    let initial_zoom = f.bridge.engine().viewport().zoom;

    // Positive pinch followed by negative pinch restores initial zoom symmetrically.
    f.send(mouse(
        PointerPhase::Pinch(0.35, ScrollPhase::Started),
        anchor,
    ));
    let zoomed = f.bridge.engine().viewport().zoom;
    assert!(zoomed > initial_zoom);
    f.send(mouse(
        PointerPhase::Pinch(-0.35, ScrollPhase::Moved),
        anchor,
    ));
    f.send(mouse(PointerPhase::Pinch(0.0, ScrollPhase::Ended), anchor));
    let restored = f.bridge.engine().viewport().zoom;
    assert!(
        (restored - initial_zoom).abs() < 1e-3,
        "expected symmetric zoom restore: {initial_zoom} -> {zoomed} -> {restored}"
    );

    // Extreme negative spike (-5.0) must never produce non-positive factor or NaN zoom.
    f.send(mouse(
        PointerPhase::Pinch(-5.0, ScrollPhase::Started),
        anchor,
    ));
    f.send(mouse(PointerPhase::Pinch(0.0, ScrollPhase::Ended), anchor));
    let after_spike = f.bridge.engine().viewport().zoom;
    assert!(
        after_spike.is_finite() && after_spike > 0.0,
        "{after_spike}"
    );
}

#[test]
fn host_history_round_trips_a_graph_without_speculative_edits() {
    use fret_graph::{GraphIntent, GraphProjection};
    use std::{cell::RefCell, rc::Rc};

    let mut f = Fixture::new(instant());
    let requests = Rc::new(RefCell::new(Vec::new()));
    let sink = requests.clone();
    f.bridge = f.bridge.with_host_intents(move |intent| {
        sink.borrow_mut().push(match intent {
            GraphIntent::Edit(batch) => Ok(batch.clone()),
            GraphIntent::Undo => Err("undo"),
            GraphIntent::Redo => Err("redo"),
            _ => panic!("unexpected graph intent"),
        });
    });
    let original = f.bridge.store().graph().clone();
    let initial_view = GraphProjection::read(&f.bridge).unwrap().to_value();
    let point = f.node_center();
    f.send(mouse(PointerPhase::Down(PRIMARY), point));
    f.send(mouse(PointerPhase::Up(PRIMARY), point));
    f.frame();
    assert_eq!(
        GraphProjection::read(&f.bridge).unwrap().selection_count(),
        1
    );
    f.send(key(KeyCode::Delete, Modifiers::default()));
    let batch = requests.borrow_mut().pop().unwrap().unwrap();
    assert!(
        matches!(batch.changes.as_slice(), [GraphChange::Delete { nodes, .. }] if nodes == &[f.node])
    );
    assert!(f.bridge.store().graph().nodes.contains_key(&f.node));
    assert_eq!(f.bridge.store().graph().edges.len(), 2);
    let effects = f.bridge.apply_remote(&mut f.ui.tree, f.now, &batch);
    assert!(matches!(
        effects.apply_outcomes.last(),
        Some(ApplyOutcome::Applied(_))
    ));
    f.frame();
    let deleted = f.bridge.store().graph().clone();
    assert!(!deleted.nodes.contains_key(&f.node));
    assert_eq!(deleted.edges.len(), 1);
    let deleted_view = GraphProjection::read(&f.bridge).unwrap().to_value();
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    for (key_name, intent, snapshot, view) in [
        ("z", "undo", &original, &initial_view),
        ("y", "redo", &deleted, &deleted_view),
        ("z", "undo", &original, &initial_view),
    ] {
        let before = f.bridge.store().graph().edges.len();
        f.send(key(KeyCode::Character(key_name.into()), ctrl));
        assert_eq!(requests.borrow_mut().pop(), Some(Err(intent)));
        assert_eq!(f.bridge.store().graph().edges.len(), before);
        assert!(
            f.bridge
                .replace_graph(&mut f.ui.tree, snapshot.clone())
                .unwrap()
        );
        assert!(f.bridge.frame().is_none());
        f.frame();
        assert_eq!(f.bridge.store().graph().edges.len(), snapshot.edges.len());
        assert_eq!(
            f.bridge.store().graph().nodes.contains_key(&f.node),
            snapshot.nodes.contains_key(&f.node)
        );
        assert_eq!(&GraphProjection::read(&f.bridge).unwrap().to_value(), view);
        assert_eq!(f.bridge.store().undo_len(), 0);
        assert_eq!(f.bridge.store().redo_len(), 0);
        assert!(requests.borrow().is_empty());
    }
}

#[test]
fn host_can_reject_duplicate_and_clipboard_shortcuts_without_local_edits() {
    use fret_graph::{GraphIntent, GraphPastePlacement, GraphProjection};
    use std::{cell::RefCell, rc::Rc};
    let mut f = Fixture::new(instant());
    let requests = Rc::new(RefCell::new(Vec::new()));
    let sink = requests.clone();
    let selected = f.node;
    f.bridge = f.bridge.with_host_intents(move |intent| {
        sink.borrow_mut().push(match intent {
            GraphIntent::Duplicate { nodes, offset } if nodes == [selected] && offset.is_finite() => "d",
            GraphIntent::Copy(nodes) if nodes == [selected] => "c",
            GraphIntent::Cut(batch) if matches!(batch.changes.as_slice(), [GraphChange::Delete {nodes, edges}] if nodes == &[selected] && edges.is_empty()) => "x",
            GraphIntent::Paste(GraphPastePlacement::Step(p) | GraphPastePlacement::Center(p)) if p.is_finite() => "v",
            other => panic!("unexpected intent {other:?}"),
        });
    });
    let point = f.node_center();
    f.send(mouse(PointerPhase::Down(PRIMARY), point));
    f.send(mouse(PointerPhase::Up(PRIMARY), point));
    f.frame();
    let original = GraphProjection::read(&f.bridge).unwrap().to_value();
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    for shortcut in ["d", "c", "x", "v"] {
        f.send(key(KeyCode::Character(shortcut.into()), ctrl));
        assert_eq!(requests.take(), [shortcut]);
        f.frame();
        assert_eq!(
            GraphProjection::read(&f.bridge).unwrap().to_value(),
            original
        );
        assert_eq!(f.bridge.store().undo_len(), 0);
        assert_eq!(f.bridge.store().redo_len(), 0);
    }
}

#[test]
fn uniform_halo_crossings_avoid_clip_polygons_and_keep_zero_allocs() {
    let mut profile = instant();
    profile.scene.edge_crossings = EdgeCrossingPolicy::Halo {
        width_px: 24.,
        max_crossings: 8,
    };
    let mut f = Fixture::new(profile);
    f.bridge.set_minimap_visible(false);
    let mut paint = fret_graph::GraphPaint::dark();
    paint.show_grid = false;
    f.bridge.set_paint(paint);
    f.bridge = f.bridge.with_edge_style(|_, _, _, _| {
        Some(
            fret_graph::EdgeInk::solid(Color::from_srgb8(255, 16, 16, 255))
                .with_width(6.0)
                .with_target_marker(EdgeMarkerKind::None),
        )
    });
    f.frame();
    let mut draw = DrawList::new();
    draw.clear();
    f.bridge.record_sandwich(&mut draw, |_, _, _| {});
    assert_eq!(
        measure_allocations(|| {
            draw.clear();
            f.bridge.record_sandwich(&mut draw, |_, _, _| {});
        })
        .1,
        0
    );
    let polygon_clips = draw
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::PushClip(fret_render::ClipShape::Polygon(_))))
        .count();
    assert_eq!(
        polygon_clips, 0,
        "uniform Halo-crossing wires must emit zero polygon clip changes"
    );
    let feathered = draw.commands().iter().any(|cmd| {
        matches!(cmd, DrawCmd::SdfQuad { fill, .. }
            if fill.r > 0.9 && fill.g < 0.05 && fill.b < 0.05 && fill.a > 0.05 && fill.a < 0.95)
    });
    assert!(
        feathered,
        "uniform Halo-crossing wires must preserve feathered translucent alpha around crossings"
    );

    // On the batched GPU wire path, verify Halo ramps encode Seam/Butt caps (never Round caps
    // invading a crossing gap) and preserve endpoint alpha interpolation with zero allocs.
    paint.wire_material = Some(fret_render::MaterialId(77));
    f.bridge.set_paint(paint);
    f.frame();
    draw.clear();
    f.bridge.record_sandwich(&mut draw, |_, _, _| {});
    assert_eq!(
        measure_allocations(|| {
            draw.clear();
            f.bridge.record_sandwich(&mut draw, |_, _, _| {});
        })
        .1,
        0
    );
    let mut saw_gpu_fade = false;
    for cmd in draw.commands() {
        if let DrawCmd::CustomMaterial {
            material, payload, ..
        } = cmd
            && *material == fret_render::MaterialId(77)
        {
            let bytes = draw.material_payload(*payload).unwrap();
            let floats: [f32; 16] = std::array::from_fn(|i| {
                f32::from_le_bytes(bytes[i * 4..(i + 1) * 4].try_into().unwrap())
            });
            let (start_cap, end_cap, alpha_a, alpha_b) =
                (floats[6], floats[7], floats[11], floats[15]);
            if alpha_a == 0.0 || alpha_b == 0.0 || (alpha_a - alpha_b).abs() > 0.1 {
                saw_gpu_fade = true;
                assert!(
                    (start_cap - 1.0).abs() > 0.1 && (end_cap - 1.0).abs() > 0.1,
                    "Halo fade ramp must not use Round caps (start={start_cap}, end={end_cap})"
                );
            }
        }
    }
    assert!(saw_gpu_fade, "expected GPU Halo fade ramp segments");
}

#[test]
fn procedural_grid_material_emits_single_quad_and_keeps_zero_allocs() {
    let mut f = Fixture::new(instant());
    let mut cpu_draw = DrawList::new();
    f.bridge.record_sandwich(&mut cpu_draw, |_, _, _| {});
    let cpu_quads = cpu_draw
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::SdfQuad { .. }))
        .count();

    let mut paint = fret_graph::GraphPaint::dark();
    paint.grid_material = Some(fret_render::MaterialId(42));
    f.bridge.set_paint(paint);
    f.frame();

    let mut gpu_draw = DrawList::new();
    let mut record = || {
        gpu_draw.clear();
        f.bridge.record_sandwich(&mut gpu_draw, |_, _, _| {});
    };
    record();
    assert_eq!(measure_allocations(record).1, 0);
    let gpu_quads = gpu_draw
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::SdfQuad { .. }))
        .count();
    let material_cmds: Vec<_> = gpu_draw
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::CustomMaterial {
                material,
                payload,
                vertex_count,
                ..
            } if *material == fret_render::MaterialId(42) => Some((
                *vertex_count,
                gpu_draw.material_payload(*payload).unwrap().len(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(material_cmds, vec![(4, 64)]);
    assert!(
        cpu_quads > gpu_quads + 200,
        "procedural grid should eliminate hundreds of dot SdfQuads (cpu={cpu_quads}, gpu={gpu_quads})"
    );
}

#[test]
fn graph_paint_presets_meet_wcag_contrast_floors() {
    let contrast = |fg: Color, bg: Color| {
        fret_render::color::measure_contrast(fg, bg, Some(bg))
            .unwrap()
            .wcag_ratio
    };
    for (name, p, floor) in [
        ("dark", fret_graph::GraphPaint::dark(), 4.5),
        ("light", fret_graph::GraphPaint::light(), 4.5),
        (
            "high_contrast",
            fret_graph::GraphPaint::high_contrast(),
            7.0,
        ),
    ] {
        for (pair, fg, bg) in [
            ("port/background", p.port, p.background),
            ("selection/background", p.selection, p.background),
            ("connection_ok/background", p.connection_ok, p.background),
            (
                "connection_rejected/background",
                p.connection_rejected,
                p.background,
            ),
            ("port/node", p.port, p.node),
        ] {
            let ratio = contrast(fg, bg);
            assert!(
                ratio >= floor,
                "{name} {pair} contrast {ratio:.2}:1 < {floor}:1"
            );
        }
    }
}

#[test]
fn batched_wire_material_eliminates_per_segment_transforms_and_keeps_zero_allocs() {
    let mut profile = instant();
    profile.scene.edge_crossings = jellyflow::EdgeCrossingPolicy::subtle();
    let mut fixture = Fixture::new(profile);
    fixture.bridge = fixture.bridge.with_edge_style(|_, _, _, _| {
        Some(
            fret_graph::EdgeInk::gradient(
                Color::from_srgb8(255, 161, 80, 255),
                Color::from_srgb8(98, 177, 255, 255),
            )
            .with_target_marker(jellyflow::EdgeMarkerKind::None),
        )
    });
    let mut paint = fret_graph::GraphPaint::dark();
    paint.show_grid = false;
    paint.wire_material = Some(fret_render::MaterialId(99));
    fixture.bridge.set_paint(paint);
    fixture.frame();

    let mut draw = DrawList::new();
    let mut record = || {
        draw.clear();
        fixture.bridge.record_sandwich(&mut draw, |_, _, _| {});
    };
    for _ in 0..4 {
        record();
    }
    let (_, allocs) = measure_allocations(record);
    assert_eq!(allocs, 0);

    let push_transforms = draw
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::PushTransform(_)))
        .count();
    let wire_materials = draw
        .commands()
        .iter()
        .filter(|cmd| {
            matches!(
                cmd,
                DrawCmd::CustomMaterial {
                    material,
                    vertex_count: 4,
                    ..
                } if *material == fret_render::MaterialId(99)
            )
        })
        .count();
    // Only the outer pane translation PushTransform should be emitted — zero per-segment wire transforms!
    assert!(
        push_transforms <= 1,
        "batched wire material must emit zero per-segment transforms, saw {push_transforms}"
    );
    assert!(
        wire_materials > 0,
        "expected batched wire CustomMaterial commands"
    );
}

#[test]
fn hit_test_stays_valid_on_hover_and_invalidates_on_viewport_or_document_change() {
    let mut f = Fixture::new(instant());
    let first_node = *f.bridge.frame().unwrap().foreground_nodes.first().unwrap();
    let node_local = jellyflow::ViewPoint::new(
        first_node.screen_top_left.x + first_node.screen_size.width * 0.5,
        first_node.screen_top_left.y + first_node.screen_size.height * 0.5,
    );
    let bg_local = jellyflow::ViewPoint::new(8.0, 8.0);
    assert!(matches!(
        f.bridge.hit_test(node_local),
        Some(jellyflow::HitTarget::Node(id)) if id == first_node.id
    ));
    assert_eq!(
        f.bridge.hit_test(bg_local),
        Some(jellyflow::HitTarget::Background)
    );

    // Pure hover move dirties visual state (frame() becomes None) without invalidating hit_test.
    let hover_pt = [f.bounds.x + node_local.x, f.bounds.y + node_local.y];
    let mv = PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, hover_pt);
    let resp = f.ui.dispatch(mv.clone());
    let root = f.ui.root();
    f.bridge
        .handle_input(&mut f.ui.tree, root, &mv, &resp, f.now, false);
    assert!(f.bridge.frame().is_none());
    assert!(matches!(
        f.bridge.hit_test(node_local),
        Some(jellyflow::HitTarget::Node(id)) if id == first_node.id
    ));

    // Same-frame viewport change invalidates published hit_test instead of misreporting Background.
    let zoomed = jellyflow::ViewportTransform::new(CanvasPoint::new(20.0, 10.0), 1.25).unwrap();
    f.bridge.set_viewport(&mut f.ui.tree, zoomed);
    assert_eq!(f.bridge.hit_test(node_local), None);
    f.frame();
    assert!(f.bridge.hit_test(bg_local).is_some());

    // Toggling minimap visibility in either direction invalidates published hit_test immediately
    // so the old minimap/background occluder layout cannot be misreported before the next frame.
    f.bridge.set_minimap_visible(false);
    assert_eq!(f.bridge.hit_test(bg_local), None);
    f.frame();
    assert!(f.bridge.hit_test(bg_local).is_some());
    f.bridge.set_minimap_visible(true);
    assert_eq!(f.bridge.hit_test(bg_local), None);
    f.frame();
    assert!(f.bridge.hit_test(bg_local).is_some());

    // Replacing the document also invalidates published hit_test until the next frame publishes.
    let _ = f.bridge.replace_graph(&mut f.ui.tree, Graph::new());
    assert_eq!(f.bridge.hit_test(bg_local), None);
}

#[test]
fn cpu_wire_gradient_interpolates_premultiplied_without_transparent_chroma_bleed() {
    let mut profile = instant();
    profile.scene.edge_crossings = EdgeCrossingPolicy::None;
    let mut graph = Graph::new();
    let a = graph.add_node(
        Node::new("Op", CanvasPoint::new(20.0, 80.0), "A".to_owned())
            .with_fixed_size(CanvasSize::new(20.0, 20.0)),
    );
    let b = graph.add_node(
        Node::new("Op", CanvasPoint::new(220.0, 80.0), "B".to_owned())
            .with_fixed_size(CanvasSize::new(20.0, 20.0)),
    );
    graph.add_edge(
        Edge::between_nodes(a, b)
            .with_route(EdgeRoute::Straight)
            .with_target_marker(EdgeMarkerKind::None),
    );
    let mut f = Fixture::with_graph(profile, graph, a);
    f.bridge.set_minimap_visible(false);
    let mut paint = GraphPaint::dark();
    paint.show_grid = false;
    f.bridge.set_paint(paint);
    f.bridge = f.bridge.with_edge_style(|_, _, _, _| {
        Some(
            fret_graph::EdgeInk::gradient(
                Color::from_linear(1.0, 0.0, 0.0, 1.0),
                Color::from_linear(0.0, 0.0, 1.0, 0.0),
            )
            .with_width(6.0)
            .with_target_marker(EdgeMarkerKind::None),
        )
    });
    f.frame();
    let mut draw = DrawList::new();
    f.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let mut saw_translucent_red = false;
    for cmd in draw.commands() {
        if let DrawCmd::SdfQuad { fill, .. } = cmd
            && fill.r > 0.8
            && fill.a > 0.1
            && fill.a < 0.9
        {
            saw_translucent_red = true;
            assert!(
                fill.b < 1e-4,
                "premultiplied linear gradient leaked transparent blue chroma: {fill:?}"
            );
        }
    }
    assert!(
        saw_translucent_red,
        "expected translucent CPU gradient segments along wire"
    );
}

#[test]
fn opaque_hairline_wire_uses_half_open_joins_below_one_physical_pixel() {
    let mut graph = Graph::new();
    let [a, b] = [(20., 40.), (320., 200.)].map(|(x, y)| {
        graph.add_node(
            Node::new("Op", CanvasPoint::new(x, y), "Op".to_owned())
                .with_fixed_size(CanvasSize::new(20., 20.)),
        )
    });
    graph.add_edge(Edge::between_nodes(a, b).with_route(EdgeRoute::bezier()));
    let mut f = Fixture::with_graph(instant(), graph, a);
    f.bridge.set_minimap_visible(false);
    f.bridge = f.bridge.with_edge_style(|_, _, _, _| {
        Some(
            fret_graph::EdgeInk::solid(Color::WHITE)
                .with_width(1.0)
                .with_target_marker(EdgeMarkerKind::None),
        )
    });
    let mut paint = GraphPaint::dark();
    let wire = fret_render::MaterialId(99);
    paint.wire_material = Some(wire);
    for scale in [0.5, 1.0] {
        paint.scale_factor = scale;
        f.bridge.set_paint(paint);
        f.frame();
        let mut draw = DrawList::new();
        f.bridge.record_sandwich(&mut draw, |_, _, _| {});
        let mut caps = Vec::new();
        for cmd in draw.commands() {
            if let DrawCmd::CustomMaterial {
                material, payload, ..
            } = cmd
                && *material == wire
            {
                let words = draw.material_payload(*payload).unwrap().as_chunks::<4>().0;
                assert_eq!(f32::from_le_bytes(words[4]), 0.5);
                assert_eq!(f32::from_le_bytes(words[5]), scale);
                caps.extend([words[6], words[7]].map(f32::from_le_bytes));
            }
        }
        assert!(caps.len() > 2);
        let joins = &caps[1..caps.len() - 1];
        if scale < 1.0 {
            assert!(joins.iter().all(|&cap| cap >= 8.75), "{joins:?}");
        } else {
            assert!(joins.contains(&1.0));
        }
    }
}
