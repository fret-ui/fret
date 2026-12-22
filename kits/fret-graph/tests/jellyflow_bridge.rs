mod support;

use fret_canvas::{SdfCurveInstance, sample_cubic_at_t};
use fret_core::{EditPhase, TransactionSink};
use fret_graph::{
    ConnectionRejectReason, ConnectionTarget, EdgeCrossingPolicy, EdgeDraft, EdgeId, GraphConfig,
    GraphController, GraphEdge, GraphGroup, GraphHit, GraphInput, GraphLayoutEdge, GraphLayoutNode,
    GraphLayoutSolver, GraphLodConfig, GraphMinimap, GraphNode, GraphNodeId, GraphPaint,
    GraphPoint, GraphRenderOptions, GraphRenderOutput, GraphSnapshot, GraphTransaction,
    GraphValidator, GraphWirePaint, GroupId, LayeredLayoutSolver, MotionPreset, MotionProfile,
    OffscreenIndicatorPolicy, PortDirection, PortId, PortRef, PortSide, PortSlot, PortSpec,
    SideAnchorFanOutPolicy, ViewInsets, ViewportTransition, build_graph_sandwich,
    build_graph_scene,
};
use fret_render::{Color, DrawCmd, MaterialId, Rect, StrokeLineCap};
use fret_test::measure_allocations;
use support::{MOUSE, movement, press, release, screen, send};

const PANE: Rect = Rect::new(10.0, 20.0, 160.0, 120.0);
const SOURCE: GraphNodeId = GraphNodeId(1);
const TARGET: GraphNodeId = GraphNodeId(2);
const OTHER: GraphNodeId = GraphNodeId(3);
const WIRE: EdgeId = EdgeId(1);
const PORT: PortId = PortId(1);
const GROUP: GroupId = GroupId(1);

struct Rules;

impl GraphValidator for Rules {
    fn can_connect(
        &self,
        _: &GraphSnapshot,
        draft: EdgeDraft,
    ) -> Result<(), ConnectionRejectReason> {
        if draft.to.node == OTHER {
            Err(ConnectionRejectReason::TypeMismatch)
        } else {
            Ok(())
        }
    }
}

#[derive(Default)]
struct Host(Vec<GraphTransaction>);

impl TransactionSink<GraphTransaction> for Host {
    type Receipt = ();
    type Rejection = &'static str;

    fn apply(&mut self, tx: GraphTransaction) -> Result<(), Self::Rejection> {
        self.0.push(tx);
        Ok(())
    }
}

fn card(id: GraphNodeId, position: GraphPoint) -> GraphNode {
    GraphNode::new(id, "Card", position, [30.0, 40.0])
}

fn port(key: PortId, direction: PortDirection, slot: PortSlot) -> PortSpec {
    PortSpec {
        key,
        direction,
        slot,
        label: "Signal".into(),
        type_tag: "signal".into(),
    }
}

fn terminal(id: GraphNodeId, position: GraphPoint, direction: PortDirection) -> GraphNode {
    let mut node = card(id, position);
    let side = if direction == PortDirection::Output {
        PortSide::Right
    } else {
        PortSide::Left
    };
    node.ports.push(port(
        PORT,
        direction,
        PortSlot::Anchored {
            side,
            fraction: 0.5,
        },
    ));
    node
}

fn edge(id: EdgeId, from: GraphNodeId, to: GraphNodeId) -> GraphEdge {
    GraphEdge::new(id, PortRef::new(from, PORT), PortRef::new(to, PORT))
}

fn controller(snapshot: GraphSnapshot) -> GraphController {
    let config = GraphConfig {
        lod: GraphLodConfig::new(0.6, 0.35).unwrap(),
        ..GraphConfig::default()
    };
    let mut graph = GraphController::new(snapshot, PANE, config).unwrap();
    assert!(graph.set_view([90.0, 80.0], 1.0));
    graph
}

#[test]
fn spring_frames_the_safe_area_and_yields_to_direct_navigation() {
    use fret_graph::{ViewInsets, ViewportTransition};

    let mut graph = controller(GraphSnapshot::default());
    let bounds = Rect::new(200.0, 400.0, 100.0, 100.0);
    let insets = ViewInsets::new(10.0, 10.0, 10.0, 50.0);
    let start = graph.view().center();
    assert!(!graph.frame_bounds(bounds, ViewInsets::all(100.0), ViewportTransition::SPRING));
    assert!(graph.frame_bounds(bounds, insets, ViewportTransition::SPRING));
    assert_eq!(graph.view().center(), start);
    assert!(graph.is_viewport_moving());
    assert!(!graph.advance_viewport(f32::NAN));
    assert!(graph.advance_viewport(0.016));
    assert_ne!(graph.view().center(), start);
    let (_, allocations) = measure_allocations(|| {
        for _ in 0..240 {
            if !graph.is_viewport_moving() {
                break;
            }
            assert!(graph.advance_viewport(1.0 / 60.0));
        }
    });
    assert_eq!(allocations, 0);
    assert!(!graph.is_viewport_moving());
    assert_eq!(graph.view().center(), [230.0, 450.0]);
    assert_eq!(graph.view().zoom(), 1.0);
    assert!(graph.frame_bounds(bounds, ViewInsets::ZERO, ViewportTransition::SPRING));
    assert!(graph.set_view(start, 1.0));
    assert!(!graph.advance_viewport(0.016));
    assert_eq!(graph.view().center(), start);
}

#[test]
fn tab_reveal_interrupts_a_spring_in_both_directions() {
    use fret_core::{KeyCode, Modifiers};
    use fret_graph::{ViewInsets, ViewportTransition};

    let nodes = [card(SOURCE, [-500., 60.]), card(TARGET, [500., 60.])];
    let mut graph = controller(GraphSnapshot::new(nodes, [], []).unwrap());
    let mut host = Host::default();
    for (shift, center) in [(false, -485.), (false, 515.), (true, -485.)] {
        assert!(graph.frame_bounds(
            Rect::new(0., 0., 120., 120.),
            ViewInsets::ZERO,
            ViewportTransition::SPRING
        ));
        assert!(graph.advance_viewport(0.016));
        send(
            &mut graph,
            GraphInput::Key {
                key: KeyCode::Tab,
                modifiers: Modifiers {
                    shift,
                    ..Modifiers::default()
                },
                pressed: true,
            },
            &Rules,
            &mut host,
        );
        assert_eq!(graph.view().center(), [center, 80.]);
        assert!(!graph.is_viewport_moving());
        assert!(!graph.advance_viewport(0.016));
        assert_eq!(graph.view().center(), [center, 80.]);
    }
}

#[test]
fn viewport_culls_geometry_in_paint_order_and_picks_overhanging_ports() {
    let upper = GraphNodeId(8);
    let overhang = GraphNodeId(9);
    let far = GraphNodeId(10);
    let mut overhanging_card = card(overhang, [736.0, 100.0]);
    let local = PortSlot::Local {
        offset: [-563.0, -25.0],
        normal: [-1.0, 0.0],
    };
    let last = PortId(0);
    overhanging_card.ports.extend([
        port(PORT, PortDirection::Input, local),
        port(last, PortDirection::Input, local),
    ]);
    let mut hidden = terminal(far, [35.0, 46.0], PortDirection::Input);
    hidden.group = Some(GROUP);
    let nodes = [
        card(upper, [30.0, 40.0]),
        card(OTHER, [30.0, 40.0]),
        overhanging_card,
        hidden,
        terminal(SOURCE, [-1050.0, 67.0], PortDirection::Output),
        terminal(TARGET, [1060.0, 67.0], PortDirection::Input),
    ];
    let second = EdgeId(2);
    let snapshot = GraphSnapshot::new(
        nodes
            .into_iter()
            .chain((11..1011).map(|key| card(GraphNodeId(key), [key as f32 * 600.0, 1000.0]))),
        [edge(second, SOURCE, TARGET), edge(WIRE, SOURCE, TARGET)],
        [GraphGroup {
            id: GROUP,
            title: "Hidden members".into(),
            rect: Rect::new(20.0, 32.0, 120.0, 110.0),
            padding: 0.0,
            collapsed: true,
        }],
    )
    .unwrap();
    let mut graph = controller(snapshot);
    assert_eq!(
        graph
            .visible_nodes()
            .map(|(node, _)| node.id)
            .collect::<Vec<_>>(),
        [OTHER, upper]
    );
    assert_eq!(
        graph
            .visible_wires(0.0)
            .map(|(edge, _)| edge.id)
            .collect::<Vec<_>>(),
        [WIRE, second]
    );
    assert_eq!(
        graph
            .visible_ports()
            .map(|(node, port, anchor)| (node.id, port.key, anchor.point))
            .collect::<Vec<_>>(),
        [
            (overhang, PORT, [173.0, 75.0]),
            (overhang, last, [173.0, 75.0]),
        ]
    );
    assert_eq!(
        graph.hit_test([169.0, 75.0]),
        GraphHit::Port(PortRef::new(overhang, last))
    );
    assert_eq!(graph.hit_test([171.0, 75.0]), GraphHit::Canvas);
    assert_eq!(graph.hit_test([45.0, 50.0]), GraphHit::NodeHeader(upper));
    assert_eq!(graph.hit_test([100.0, 87.0]), GraphHit::Edge(second));
    assert_eq!(graph.hit_test([100.0, 50.0]), GraphHit::Group(GROUP));

    let (_, allocations) = measure_allocations(|| {
        for _ in 0..20 {
            assert_eq!(graph.visible_nodes().count(), 2);
            assert_eq!(graph.visible_wires(0.0).count(), 2);
            assert_eq!(graph.visible_ports().count(), 2);
            assert_eq!(graph.hit_test([100.0, 87.0]), GraphHit::Edge(second));
        }
    });
    assert_eq!(allocations, 0);
    assert!(graph.set_view([90.0, 80.0], 0.25));
    assert_eq!(graph.visible_ports().count(), 0);
}

#[test]
fn point_hit_preserves_port_radius_at_a_spatial_cell_boundary() {
    let pane = Rect::new(0.0, 0.0, 128.0, 128.0);
    let node = terminal(TARGET, [-1e-8, 20.0], PortDirection::Input);
    let snapshot = GraphSnapshot::new([node], [], []).unwrap();
    let mut graph = GraphController::new(snapshot, pane, GraphConfig::default()).unwrap();
    assert!(graph.set_view([64.0, 64.0], 1.0));
    assert_eq!(
        graph.hit_test([graph.port_radius(), 40.0]),
        GraphHit::Port(PortRef::new(TARGET, PORT))
    );
}

#[test]
fn explicit_port_rejection_takes_priority_over_magnetic_snap() {
    let snapshot = GraphSnapshot::new(
        [
            terminal(SOURCE, [20.0, 40.0], PortDirection::Output),
            terminal(OTHER, [126.0, 40.0], PortDirection::Input),
            terminal(TARGET, [132.0, 40.0], PortDirection::Input),
        ],
        [],
        [],
    )
    .unwrap();
    let mut graph = controller(snapshot);
    let mut host = Host::default();
    send(&mut graph, press([50.0, 60.0]), &Rules, &mut host);
    send(&mut graph, movement([126.0, 60.0]), &Rules, &mut host);
    assert_eq!(
        graph.connection_preview().unwrap().target,
        Some(ConnectionTarget::Rejected {
            port: PortRef::new(OTHER, PORT),
            reason: ConnectionRejectReason::TypeMismatch,
        })
    );
    send(&mut graph, movement([120.0, 60.0]), &Rules, &mut host);
    let preview = graph.connection_preview().unwrap();
    assert_eq!(
        preview.target.as_ref().map(ConnectionTarget::port),
        Some(PortRef::new(TARGET, PORT))
    );
    assert_eq!(preview.cubic[3], [132.0, 60.0]);
    send(&mut graph, release([120.0, 60.0]), &Rules, &mut host);
    assert_eq!(
        host.0.iter().map(|tx| tx.phase).collect::<Vec<_>>(),
        [EditPhase::Begin, EditPhase::Live, EditPhase::Commit]
    );
    assert!(host.0.iter().all(|tx| tx.id == host.0[0].id));
}

#[test]
fn live_group_drag_and_cancel_refresh_every_spatial_layer() {
    let mut source = terminal(SOURCE, [35.0, 60.0], PortDirection::Output);
    let mut target = terminal(TARGET, [105.0, 60.0], PortDirection::Input);
    source.group = Some(GROUP);
    target.group = Some(GROUP);
    let snapshot = GraphSnapshot::new(
        [source, target],
        [edge(WIRE, SOURCE, TARGET)],
        [GraphGroup {
            id: GROUP,
            title: "Group".into(),
            rect: Rect::new(24.0, 50.0, 116.0, 88.0),
            padding: 0.0,
            collapsed: false,
        }],
    )
    .unwrap();
    let mut graph = controller(snapshot.clone());
    let mut host = Host::default();
    assert_eq!(graph.hit_test([28.0, 70.0]), GraphHit::Group(GROUP));
    send(&mut graph, press([28.0, 70.0]), &Rules, &mut host);
    send(&mut graph, movement([728.0, 70.0]), &Rules, &mut host);
    assert_eq!(graph.visible_nodes().count(), 0);
    assert_eq!(graph.visible_ports().count(), 0);
    assert_eq!(graph.visible_wires(0.0).count(), 0);
    assert_eq!(graph.hit_test([28.0, 70.0]), GraphHit::Canvas);
    assert!(graph.advance_auto_pan(0.5, &Rules, &mut host).unwrap());
    assert_eq!(graph.view().center(), [111.0, 80.0]);
    send(
        &mut graph,
        GraphInput::PointerCancel { pointer: MOUSE },
        &Rules,
        &mut host,
    );
    assert_eq!(graph.snapshot(), &snapshot);
    assert_eq!(graph.visible_nodes().count(), 2);
    assert_eq!(graph.visible_ports().count(), 2);
    assert_eq!(graph.visible_wires(0.0).count(), 1);
    assert_eq!(
        graph.hit_test(screen(&graph, [28.0, 110.0])),
        GraphHit::Canvas
    );
    assert_eq!(
        graph.hit_test(screen(&graph, [45.0, 110.0])),
        GraphHit::Group(GROUP)
    );
    assert_eq!(
        host.0.iter().map(|tx| tx.phase).collect::<Vec<_>>(),
        [
            EditPhase::Begin,
            EditPhase::Live,
            EditPhase::Live,
            EditPhase::Cancel,
        ]
    );
    assert!(host.0.iter().all(|tx| tx.id == host.0[0].id));
}

#[test]
fn auto_pan_preserves_the_long_axis_band_and_fractional_world_center() {
    let pane = Rect::new(40.0, 30.0, 160.0, 24.0);
    let mut graph =
        GraphController::new(GraphSnapshot::default(), pane, GraphConfig::default()).unwrap();
    let center_x = 16_777_216.5;
    assert!(graph.set_view([center_x, 0.0], 4.0));
    let mut host = Host::default();
    send(&mut graph, press([120.0, 42.0]), &Rules, &mut host);
    send(&mut graph, movement([184.0, 42.0]), &Rules, &mut host);
    let (_, allocations) = measure_allocations(|| {
        assert!(graph.advance_auto_pan(0.5, &Rules, &mut host).unwrap());
    });
    assert_eq!(allocations, 0);
    assert_eq!(graph.view().center(), [center_x + 2.625, 0.0]);
    assert!(host.0.is_empty());
}

#[test]
fn layered_layout_is_stable_and_keeps_feedback_cycles_together() {
    let free = GraphNodeId(4);
    let sink = GraphNodeId(5);
    let nodes = [sink, TARGET, free, OTHER, SOURCE].map(|id| GraphLayoutNode {
        id,
        bounds: Rect::new(654.0, -80.0, 10.0 * id.0 as f32, 15.0),
    });
    let edges = [
        (SOURCE, TARGET),
        (TARGET, OTHER),
        (OTHER, TARGET),
        (OTHER, sink),
        (SOURCE, sink),
        (SOURCE, TARGET),
        (sink, sink),
    ]
    .map(|(from, to)| GraphLayoutEdge { from, to });
    let solver = LayeredLayoutSolver {
        origin: [10.0, 20.0],
        layer_gap: 5.0,
        node_gap: 3.0,
    };
    let placed = solver.solve(&nodes, &edges).unwrap();
    let mut reversed_nodes = nodes;
    reversed_nodes.reverse();
    let mut reversed_edges = edges;
    reversed_edges.reverse();
    assert_eq!(
        solver.solve(&reversed_nodes, &reversed_edges).unwrap(),
        placed
    );
    assert_eq!(
        placed
            .iter()
            .map(|node| (node.id, node.bounds))
            .collect::<Vec<_>>(),
        [
            (SOURCE, Rect::new(10.0, 20.0, 10.0, 15.0)),
            (TARGET, Rect::new(55.0, 20.0, 20.0, 15.0)),
            (OTHER, Rect::new(55.0, 38.0, 30.0, 15.0)),
            (free, Rect::new(10.0, 38.0, 40.0, 15.0)),
            (sink, Rect::new(90.0, 20.0, 50.0, 15.0)),
        ]
    );
    assert!(solver.solve(&[nodes[0], nodes[0]], &edges).is_none());

    let snapshot = GraphSnapshot::new([card(SOURCE, [50.0, 70.0])], [], []).unwrap();
    let graph = controller(snapshot.clone());
    assert_eq!(
        graph.solve_layout(&solver).unwrap()[0].bounds,
        Rect::new(10.0, 20.0, 30.0, 40.0)
    );
    assert_eq!(graph.snapshot(), &snapshot);
}

#[test]
fn smooth_zoom_retargets_the_displayed_world_before_the_first_tick() {
    let mut graph = GraphController::new(
        GraphSnapshot::default(),
        Rect::new(0., 0., 320., 240.),
        GraphConfig::default(),
    )
    .unwrap();
    graph.set_motion_profile(MotionProfile::fluid());
    let cursor = [200., 120.];
    let anchor = graph.view().screen_to_data(cursor);
    assert!(graph.zoom_at([100., 120.], 1.25));
    assert!(graph.zoom_at([200., 120.], 1.2));
    assert_eq!(graph.view().zoom(), 1.0);
    graph.set_reduced_motion(true);
    assert_eq!(graph.view().zoom(), 1.5);
    for (actual, expected) in graph.view().screen_to_data(cursor).into_iter().zip(anchor) {
        assert!((actual - expected).abs() < 0.0001);
    }
}

#[test]
fn motion_presets_coordinate_framing_zoom_and_coast() {
    let bounds = Rect::new(200.0, 400.0, 100.0, 100.0);
    let sample = |preset| {
        let mut graph = controller(GraphSnapshot::default());
        graph.set_motion_profile(MotionProfile::for_preset(preset));
        assert!(graph.frame_bounds_with_motion(bounds, ViewInsets::ZERO));
        assert_eq!(graph.is_viewport_moving(), preset != MotionPreset::Instant);
        graph.advance_viewport(0.04);
        graph.view().center()[0]
    };
    let fluid = sample(MotionPreset::Fluid);
    let snappy = sample(MotionPreset::Snappy);
    assert!(90.0 < fluid && fluid < snappy && snappy < 250.0);
    assert_eq!(sample(MotionPreset::Instant), 250.0);

    let mut graph = controller(GraphSnapshot::default());
    graph.set_motion_profile(MotionProfile::fluid());
    assert!(graph.set_view([16_777_216.5, 80.0], 1.0));
    let cursor = [61.0, 107.0];
    let anchor = graph.view().screen_to_data(cursor);
    assert!(graph.zoom_at([61.0, 107.0], 1.25));
    assert!(graph.zoom_at([61.0, 107.0], 1.2));
    assert_eq!(graph.view().zoom(), 1.0);
    assert!(graph.advance_viewport(0.03));
    assert!(graph.view().zoom() > 1.0);
    graph.set_reduced_motion(true);
    assert_eq!(graph.view().zoom(), 1.5);
    assert!(!graph.is_viewport_moving());
    assert!(!graph.advance_viewport(0.03));
    let actual = graph.view().screen_to_data(cursor);
    assert!((actual[0] - anchor[0]).abs() < 0.0001);
    assert!((actual[1] - anchor[1]).abs() < 0.0001);
    assert!(!graph.coast_pan([480.0, 0.0]));
    assert!(graph.frame_bounds(bounds, ViewInsets::ZERO, ViewportTransition::SPRING));
    assert_eq!(graph.view().center(), [250.0, 450.0]);
    assert!(!graph.is_viewport_moving());
    assert!(graph.zoom_at([90.0, 80.0], 1.5));
    assert!((graph.view().zoom() - 1.8).abs() < 0.0001);
    assert!(!graph.is_viewport_moving());

    graph.set_reduced_motion(false);
    assert!(graph.coast_pan([480.0, 0.0]));
    let (_, allocations) = measure_allocations(|| {
        for _ in 0..120 {
            graph.advance_viewport(1.0 / 60.0);
        }
    });
    assert_eq!(allocations, 0);
    assert!(graph.view().center()[0] < 250.0);
    assert!(!graph.is_viewport_moving());
}

#[test]
fn minimap_lens_tracks_pan_and_zoom_and_refreshes_after_edits() {
    let snapshot =
        GraphSnapshot::new([card(SOURCE, [0., 0.]), card(TARGET, [170., 60.])], [], []).unwrap();
    let mut graph = controller(snapshot);
    let frame = Rect::new(5., 10., 100., 100.);
    let world = Rect::new(0., 0., 200., 100.);
    let map = GraphMinimap::new(&graph, frame).unwrap();
    assert_eq!(map.world_bounds, world);
    assert_eq!(map.content_rect, Rect::new(5., 35., 100., 50.));
    assert_eq!(map.viewport_rect, Rect::new(10., 45., 80., 60.));
    let (_, allocations) = measure_allocations(|| {
        for offset in 0..64 {
            let x = offset as f32;
            assert!(graph.set_view([90. + f64::from(x), 80.], 2.));
            let map = GraphMinimap::new(&graph, frame).unwrap();
            assert_eq!(map.world_bounds, world);
            assert_eq!(map.viewport_rect, Rect::new(30. + x * 0.5, 60., 40., 30.));
        }
    });
    assert_eq!(allocations, 0);

    assert!(graph.set_view([80., 60.], 1.));
    let mut host = Host::default();
    send(&mut graph, press([18., 29.]), &Rules, &mut host);
    send(&mut graph, movement([268., 29.]), &Rules, &mut host);
    assert_eq!(
        GraphMinimap::new(&graph, frame).unwrap().world_bounds,
        Rect::new(170., 0., 110., 100.),
    );
    send(
        &mut graph,
        GraphInput::PointerCancel { pointer: MOUSE },
        &Rules,
        &mut host,
    );
    assert_eq!(
        GraphMinimap::new(&graph, frame).unwrap().world_bounds,
        world
    );
    graph
        .replace_snapshot(GraphSnapshot::default(), &mut host)
        .unwrap();
    assert!(GraphMinimap::new(&graph, frame).is_none());
}

#[test]
fn diagnostics_follow_cached_geometry_selection_and_camera_without_idle_allocations() {
    let source = terminal(SOURCE, [32., 45.], PortDirection::Output);
    let target = terminal(TARGET, [130., 45.], PortDirection::Input);
    let mut hidden = terminal(OTHER, [510., 45.], PortDirection::Input);
    hidden.group = Some(GROUP);
    let snapshot = GraphSnapshot::new(
        [source, target, hidden],
        [edge(WIRE, SOURCE, TARGET), edge(EdgeId(2), SOURCE, OTHER)],
        [GraphGroup {
            id: GROUP,
            title: "Hidden member".into(),
            rect: Rect::new(490., 30., 100., 90.),
            padding: 0.,
            collapsed: true,
        }],
    )
    .unwrap();
    let mut graph = controller(snapshot);
    let before = graph.diagnostics();
    assert_eq!((before.total_nodes, before.total_edges), (3, 2));
    assert_eq!(
        (before.node_index_entries, before.edge_index_entries),
        (2, 1)
    );
    assert_eq!((before.cached_routes, before.dirty_edges), (1, 0));
    assert!(before.spatial_cells > 0 && before.spatial_levels > 0);
    assert!(!before.content_bounds_cached);
    GraphMinimap::new(&graph, Rect::new(0., 0., 100., 80.)).unwrap();
    let mut host = Host::default();
    send(&mut graph, press([42., 52.]), &Rules, &mut host);
    send(&mut graph, release([42., 52.]), &Rules, &mut host);
    assert!(graph.set_view([88., 70.], 1.25));
    let after = graph.diagnostics();
    assert!(after.content_bounds_cached);
    assert_eq!(after.selected_nodes, 1);
    assert!(after.revisions.selection > before.revisions.selection);
    assert!(after.revisions.camera > before.revisions.camera);
    assert_eq!(after.revisions.geometry, before.revisions.geometry);
    let (_, allocations) = measure_allocations(|| {
        for _ in 0..64 {
            assert!(!graph.advance_viewport(1. / 60.));
            assert_eq!(graph.diagnostics(), after);
        }
    });
    assert_eq!(allocations, 0);
    graph
        .replace_snapshot(GraphSnapshot::default(), &mut host)
        .unwrap();
    let empty = graph.diagnostics();
    assert_eq!(
        (empty.total_nodes, empty.cached_routes, empty.selected_nodes),
        (0, 0, 0)
    );
    assert!(empty.revisions.geometry > after.revisions.geometry);
    assert!(!empty.content_bounds_cached);
}

#[test]
fn side_anchor_fan_out_spreads_handles_without_moving_port_targets() {
    let snapshot = GraphSnapshot::new(
        [
            terminal(SOURCE, [20., 55.], PortDirection::Output),
            terminal(TARGET, [130., 28.], PortDirection::Input),
            terminal(OTHER, [130., 105.], PortDirection::Input),
        ],
        [edge(WIRE, SOURCE, TARGET), edge(EdgeId(2), SOURCE, OTHER)],
        [],
    )
    .unwrap();
    let mut graph = controller(snapshot);
    let base = graph.geometry().wire(WIRE).unwrap().cubic;
    let mut options = GraphRenderOptions::default();
    options.side_anchor_fan_out = SideAnchorFanOutPolicy::balanced();
    assert!(graph.set_render_options(options));
    let first = graph.geometry().wire(WIRE).unwrap().cubic;
    let second = graph.geometry().wire(EdgeId(2)).unwrap().cubic;
    assert_eq!([first[0], first[3]], [base[0], base[3]]);
    assert!(first[1][1] < base[1][1] && second[1][1] > base[1][1]);
    assert_eq!(
        graph.hit_test(first[0]),
        GraphHit::Port(PortRef::new(SOURCE, PORT))
    );
    assert!(graph.set_render_options(GraphRenderOptions::default()));
    assert_eq!(graph.geometry().wire(WIRE).unwrap().cubic, base);
}

#[test]
fn quarter_crossings_cut_both_wire_paths_at_the_same_screen_point() {
    for fraction in [0.25, 0.75] {
        let x = 40.0 + 200.0 * fraction;
        let mut lower = edge(WIRE, SOURCE, TARGET);
        lower.style.color = Color::from_srgb8(255, 0, 0, 255);
        lower.style.width = 4.;
        lower.style.directed = false;
        let mut upper = edge(EdgeId(2), OTHER, GraphNodeId(4));
        upper.style.color = Color::from_srgb8(0, 255, 0, 255);
        let snapshot = GraphSnapshot::new(
            [
                terminal(SOURCE, [10., 100.], PortDirection::Output),
                terminal(TARGET, [240., 100.], PortDirection::Input),
                terminal(OTHER, [x - 50., 40.], PortDirection::Output),
                terminal(GraphNodeId(4), [x + 20., 160.], PortDirection::Input),
            ],
            [lower, upper],
            [],
        )
        .unwrap();
        let mut graph = GraphController::new(
            snapshot,
            Rect::new(0., 0., 320., 240.),
            GraphConfig::default(),
        )
        .unwrap();
        graph.set_view([160., 120.], 1.);
        let mut options = GraphRenderOptions::default();
        options.edge_crossings = EdgeCrossingPolicy::subtle();
        graph.set_render_options(options);
        let mut output = GraphRenderOutput::default();
        let paint = GraphPaint::default();
        let stroke = MaterialId(4);
        let curve = MaterialId(5);
        build_graph_sandwich(
            &graph,
            &paint,
            GraphWirePaint::Analytic { curve, stroke },
            &mut output,
            |_, _| {},
        );
        let draw = output.draw_list();
        let mut fragments = draw.commands().iter().filter_map(|cmd| match cmd {
            DrawCmd::CustomMaterial {
                material, payload, ..
            } if *material == curve => draw.material_payload(*payload),
            _ => None,
        });
        let mut edges = [0.; 2];
        for (edge, offset) in edges.iter_mut().zip([6, 0]) {
            let (words, _) = fragments.next().unwrap().as_chunks::<4>();
            *edge = f32::from_le_bytes(words[offset]);
        }
        assert!(edges[0] < x - 3. && edges[1] > x + 3.);
        assert!((edges[0].midpoint(edges[1]) - x).abs() < 0.05, "{edges:?}");
        build_graph_scene(&graph, &paint, stroke, &mut output);
        let mut left = f32::NEG_INFINITY;
        let mut right = f32::INFINITY;
        for vertex in output
            .wire_mesh()
            .vertices
            .iter()
            .filter(|v| v.color[0] > 0.)
        {
            let px = vertex.position[0];
            if px < x {
                left = left.max(px);
            } else {
                right = right.min(px);
            }
        }
        assert!(left < x - 2.5 && right > x + 2.5);
        assert!((left.midpoint(right) - x).abs() < 0.1, "{left} {right}");
    }
}

#[test]
fn crossing_gaps_cut_paint_and_leave_hit_geometry_intact() {
    let mut lower = edge(WIRE, SOURCE, TARGET);
    lower.style.color = Color::from_srgb8(255, 0, 0, 255);
    lower.style.width = 14.0;
    let lower_style = lower.style;
    let mut upper = edge(EdgeId(2), OTHER, GraphNodeId(4));
    upper.style.color = Color::from_srgb8(0, 255, 0, 255);
    let snapshot = GraphSnapshot::new(
        [
            terminal(SOURCE, [24., 35.], PortDirection::Output),
            terminal(TARGET, [244., 155.], PortDirection::Input),
            terminal(OTHER, [24., 155.], PortDirection::Output),
            terminal(GraphNodeId(4), [244., 35.], PortDirection::Input),
        ],
        [lower, upper],
        [],
    )
    .unwrap();
    let pane = Rect::new(0., 0., 320., 240.);
    let mut graph = GraphController::new(snapshot, pane, GraphConfig::default()).unwrap();
    assert!(graph.set_view([160., 120.], 1.));
    let crossing = [149., 115.];
    let before_hit = graph.hit_test([145., 112.]);
    assert_eq!(before_hit, GraphHit::Edge(WIRE));
    let geometry = *graph.geometry().wire(WIRE).unwrap();
    let paint = GraphPaint::default();
    let stroke = MaterialId(4);
    let curve = MaterialId(5);
    let mode = GraphWirePaint::Analytic { curve, stroke };
    let mut output = GraphRenderOutput::default();
    let count_curves =
        |output: &GraphRenderOutput| {
            output.draw_list().commands().iter().filter(|cmd| {
            matches!(cmd, DrawCmd::CustomMaterial { material, .. } if *material == curve)
        }).count()
        };
    build_graph_sandwich(&graph, &paint, mode, &mut output, |_, _| {});
    assert_eq!(count_curves(&output), 2);
    let default_draws = output.draw_list().commands().to_vec();

    let mut options = GraphRenderOptions::default();
    options.edge_crossings = EdgeCrossingPolicy::subtle();
    graph.set_render_options(options);
    build_graph_sandwich(&graph, &paint, mode, &mut output, |_, _| {});
    assert_eq!(count_curves(&output), 3);
    let draw = output.draw_list();
    let lower_fragments = draw
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::CustomMaterial {
                material, payload, ..
            } if *material == curve => draw.material_payload(*payload),
            _ => None,
        })
        .take(2);
    for payload in lower_fragments {
        let (words, _) = payload.as_chunks::<4>();
        let points = std::array::from_fn(|i| {
            std::array::from_fn(|axis| f32::from_le_bytes(words[2 * i + axis]))
        });
        let fragment = SdfCurveInstance::new(
            points,
            lower_style.width,
            StrokeLineCap::Round,
            lower_style.color,
        )
        .unwrap();
        assert!(fragment.signed_distance(crossing, 1.0) > 3.0);
    }
    assert_eq!(*graph.geometry().wire(WIRE).unwrap(), geometry);
    assert_eq!(graph.hit_test([145., 112.]), before_hit);

    build_graph_scene(&graph, &paint, stroke, &mut output);
    let [tx, ty] = sample_cubic_at_t(geometry.cubic, 0.5).tangent;
    let red = || {
        output
            .wire_mesh()
            .vertices
            .iter()
            .filter(|v| v.color[0] > 0.0)
            .map(|v| (v.position[0] - crossing[0]).mul_add(tx, (v.position[1] - crossing[1]) * ty))
    };
    assert!(red().any(|distance| distance < 0.0));
    assert!(red().any(|distance| distance > 0.0));
    assert!(red().all(|distance| distance.abs() > 2.5));
    let (_, allocations) = measure_allocations(|| {
        for _ in 0..64 {
            build_graph_scene(&graph, &paint, stroke, &mut output);
        }
    });
    assert_eq!(allocations, 0);
    graph.set_render_options(GraphRenderOptions::default());
    build_graph_sandwich(&graph, &paint, mode, &mut output, |_, _| {});
    assert_eq!(output.draw_list().commands(), default_draws);
}

#[test]
fn offscreen_indicators_cluster_at_the_pane_edge_and_stay_out_of_picking() {
    let snapshot = GraphSnapshot::new(
        [
            card(SOURCE, [15., 40.]),
            card(TARGET, [700., 60.]),
            card(OTHER, [760., 60.]),
        ],
        [],
        [],
    )
    .unwrap();
    let mut graph = controller(snapshot);
    let paint = GraphPaint::default();
    let mut output = GraphRenderOutput::default();
    let wire = MaterialId(4);
    build_graph_scene(&graph, &paint, wire, &mut output);
    let base = output.draw_list().commands().to_vec();
    let mut options = GraphRenderOptions::default();
    options.offscreen_indicators = OffscreenIndicatorPolicy::Active {
        max_indicators: 8,
        cluster_distance_px: 48.0,
        selected_only: true,
        include_containers: false,
    };
    graph.set_render_options(options);
    build_graph_scene(&graph, &paint, wire, &mut output);
    assert_eq!(output.draw_list().commands(), base);
    options.offscreen_indicators = OffscreenIndicatorPolicy::standard();
    graph.set_render_options(options);
    build_graph_scene(&graph, &paint, wire, &mut output);
    let added = &output.draw_list().commands()[base.len() - 1..];
    let Some((DrawCmd::PopClip, strokes)) = added.split_last() else {
        panic!("expected indicator strokes and the pane clip");
    };
    assert_eq!(strokes.len(), 6);
    for segment in strokes.as_chunks::<3>().0 {
        let [
            DrawCmd::PushTransform(transform),
            DrawCmd::SdfQuad { bounds, .. },
            DrawCmd::PopTransform,
        ] = segment
        else {
            panic!("expected a transformed stroke");
        };
        let matrix = output.draw_list().transform(*transform).unwrap();
        let start_x = matrix[3][0];
        let tip_x = start_x + matrix[0][0] * bounds.width;
        assert!((140.0..tip_x).contains(&start_x) && tip_x < 170.0);
    }
    assert_eq!(graph.hit_test([156., 80.]), GraphHit::Canvas);
    for offset in 0..32 {
        assert!(graph.set_view([90. + f64::from(offset), 80.], 1.));
        build_graph_scene(&graph, &paint, wire, &mut output);
    }
    let (_, allocations) = measure_allocations(|| {
        for offset in 0..32 {
            assert!(graph.set_view([90. + f64::from(offset), 80.], 1.));
            build_graph_scene(&graph, &paint, wire, &mut output);
        }
    });
    assert_eq!(allocations, 0);
}
