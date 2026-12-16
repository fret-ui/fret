use super::*;
use fret_graph::{AutoPan, MarqueeMatch};

fn across_screens() -> GraphController {
    let mut first = card(A, [40.0, 75.0]);
    let mut last = card(C, [1060.0, 115.0]);
    add_port(&mut first, PortSide::Right);
    add_port(&mut last, PortSide::Left);
    let wire = GraphEdge::new(EdgeId(1), PortRef::new(A, OUT), PortRef::new(C, IN));
    let mut hidden = card(D, [530.0, 100.0]);
    hidden.group = Some(GROUP);
    let group = GraphGroup {
        id: GROUP,
        title: "Closed".into(),
        rect: Rect::new(510.0, 50.0, 100.0, 130.0),
        padding: 0.0,
        collapsed: true,
    };
    let snapshot = GraphSnapshot::new(
        [first, card(B, [450.0, 80.0]), last, hidden],
        [wire],
        [group],
    )
    .unwrap();
    graph(
        snapshot,
        GraphConfig {
            auto_pan: AutoPan {
                margin: 32.0,
                speed: 800.0,
            },
            ..Default::default()
        },
    )
}

fn pan(graph: &mut GraphController, host: &mut Host, point: GraphPoint, frames: usize) {
    send(graph, host, movement(point));
    for _ in 0..frames {
        assert!(graph.advance_auto_pan(0.05, &Wires, host).unwrap());
    }
}

#[test]
fn b01_three_screen_marquee_and_b02_shrink_back_use_the_final_world_extent() {
    for shrink in [false, true] {
        let mut graph = across_screens();
        let mut host = Host::default();
        graph.set_marquee_match(MarqueeMatch::Directional);
        send(
            &mut graph,
            &mut host,
            press([10.0, 40.0], SelectionTool::Marquee),
        );
        pan(&mut graph, &mut host, [400.0, 200.0], 20);
        assert_eq!(graph.visible_nodes().count(), 1);
        if shrink {
            pan(&mut graph, &mut host, [0.0, 200.0], 5);
        }
        send(
            &mut graph,
            &mut host,
            release(if shrink {
                [50.0, 200.0]
            } else {
                [390.0, 200.0]
            }),
        );
        for id in [A, B] {
            assert!(graph.selection().contains(GraphSelectId::Node(id)));
        }
        assert!(graph.selection().contains(GraphSelectId::Group(GROUP)));
        assert!(!graph.selection().contains(GraphSelectId::Node(D)));
        assert_eq!(graph.selection().contains(GraphSelectId::Node(C)), !shrink);
        assert_eq!(
            graph.selection().contains(GraphSelectId::Edge(EdgeId(1))),
            !shrink
        );
        assert_eq!(graph.selection().len(), if shrink { 3 } else { 5 });
    }
}

#[test]
fn b03_lasso_and_crossing_wire_survive_pan() {
    let mut graph = across_screens();
    let mut host = Host::default();
    send(
        &mut graph,
        &mut host,
        press([10.0, 40.0], SelectionTool::Lasso),
    );
    pan(&mut graph, &mut host, [400.0, 40.0], 20);
    send(&mut graph, &mut host, movement([390.0, 200.0]));
    send(&mut graph, &mut host, release([-790.0, 200.0]));
    assert_eq!(graph.selection().len(), 5);
    graph.set_marquee_match(MarqueeMatch::Directional);
    send(
        &mut graph,
        &mut host,
        press([180.0, 45.0], SelectionTool::Marquee),
    );
    pan(&mut graph, &mut host, [0.0, 180.0], 15);
    send(&mut graph, &mut host, release([15.0, 180.0]));
    assert!(graph.selection().contains(GraphSelectId::Edge(EdgeId(1))));
    assert!(!graph.selection().contains(GraphSelectId::Node(A)));
    assert!(!graph.selection().contains(GraphSelectId::Node(C)));
}

#[test]
fn b04_toggle_escape_blur_and_capture_loss_retire_the_overlay() {
    let mut graph = wiring(false);
    let mut host = Host::default();
    for (shift, ctrl, count) in [(false, false, 2), (true, false, 0), (false, true, 2)] {
        let mut down = press([5.0, 5.0], SelectionTool::Marquee);
        if let GraphInput::Press { modifiers, .. } = &mut down {
            modifiers.shift = shift;
            modifiers.ctrl = ctrl;
        }
        send(&mut graph, &mut host, down);
        send(&mut graph, &mut host, release([350.0, 96.0]));
        assert_eq!(graph.selection().len(), count);
    }
    send(
        &mut graph,
        &mut host,
        press([5.0, 5.0], SelectionTool::Marquee),
    );
    send(&mut graph, &mut host, movement([390.0, 290.0]));
    send(&mut graph, &mut host, key(KeyCode::Escape, false, true));
    release_key(&mut graph, &mut host, KeyCode::Escape);
    assert!(graph.selection_overlay().is_none());
    for blur in [true, false] {
        let (mut tree, canvas) = routed_canvas();
        for event in [
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, [5.0, 5.0]),
            PointerPhase::Move([385.0, 285.0]).at(PointerId::Mouse, [390.0, 290.0]),
        ] {
            assert!(send_routed(&mut tree, canvas, &mut graph, &mut host, event, None).0);
        }
        assert!(graph.selection_overlay().is_some());
        if blur {
            assert!(
                send_routed(
                    &mut tree,
                    canvas,
                    &mut graph,
                    &mut host,
                    InputEvent::WindowFocus(false),
                    None
                )
                .0
            );
        } else {
            assert!(tree.release_pointer_capture(PointerId::Mouse, canvas));
            assert!(
                graph
                    .advance_routed_auto_pan(&mut tree, 0.05, &Wires, &mut host)
                    .unwrap()
            );
        }
        assert!(tree.pointer_capture(PointerId::Mouse).is_none());
        assert!(graph.selection_overlay().is_none());
        assert_eq!(graph.selection().len(), 2);
        assert!(!graph.advance_auto_pan(0.05, &Wires, &mut host).unwrap());
    }
}

fn snapping(tolerance: f32) -> GraphConfig {
    GraphConfig {
        snap: SnapConfig {
            snap_enabled: true,
            guide_tolerance: tolerance,
            grid_step: 16.0,
        },
        ..Default::default()
    }
}

#[test]
fn b05_rendered_lines_are_centered_on_the_snap_grid() {
    use fret_graph::{GraphPaint, GraphRenderOutput, build_graph_scene};
    use fret_render::{DrawCmd, MaterialId};
    let mut config = snapping(0.0);
    config.max_zoom = 16.0;
    let mut graph = graph(GraphSnapshot::default(), config);
    let paint = GraphPaint::default();
    let mut scene = GraphRenderOutput::default();
    for zoom in [0.1, 1.0, 4.0, 16.0] {
        assert!(graph.set_view([0.0, 0.0], zoom));
        build_graph_scene(&graph, &paint, MaterialId(1), &mut scene);
        let mut lines = 0;
        for cmd in scene.draw_list().commands() {
            if let DrawCmd::SdfQuad { bounds, fill, .. } = cmd
                && (*fill == paint.grid_minor || *fill == paint.grid_major)
            {
                let axis = usize::from(bounds.height == 1.0);
                let world = graph
                    .view()
                    .screen_to_data([f64::from(bounds.x) + 0.5, f64::from(bounds.y) + 0.5]);
                let units = world[axis] / 16.0;
                assert!((units - units.round()).abs() < 0.00002);
                lines += 1;
            }
        }
        assert!(lines >= 2);
    }
}

#[test]
fn b06_all_node_and_group_handles_keep_opposite_edges_fixed() {
    use ResizeHandle::*;
    for group in [false, true] {
        for (handle, x, y) in [
            (Left, -1, 0),
            (Right, 1, 0),
            (Top, 0, -1),
            (Bottom, 0, 1),
            (TopLeft, -1, -1),
            (TopRight, 1, -1),
            (BottomLeft, -1, 1),
            (BottomRight, 1, 1),
        ] {
            let rect = Rect::new(99.0, 99.0, 60.0, 40.0);
            let snapshot = if group {
                GraphSnapshot::new(
                    [],
                    [],
                    [GraphGroup {
                        id: GROUP,
                        title: "Area".into(),
                        rect,
                        padding: 5.0,
                        collapsed: false,
                    }],
                )
                .unwrap()
            } else {
                GraphSnapshot::new([card(A, [99.0, 99.0])], [], []).unwrap()
            };
            let mut graph = graph(snapshot, snapping(0.0));
            let mut host = Host::default();
            select(&mut graph, &mut host, [112.0, 110.0]);
            let grip = graph
                .resize_grips()
                .find(|g| g.handle == handle)
                .unwrap()
                .rect;
            let start = [grip.x + 4.0, grip.y + 4.0];
            send(&mut graph, &mut host, press(start, SelectionTool::Marquee));
            send(
                &mut graph,
                &mut host,
                release([start[0] + 13.0 * x as f32, start[1] + 13.0 * y as f32]),
            );
            let after = if group {
                graph.snapshot().group(GROUP).unwrap().rect
            } else {
                fret_graph::geometry::node_rect(graph.snapshot().node(A).unwrap())
            };
            assert_eq!(
                [
                    after.x,
                    after.y,
                    after.x + after.width,
                    after.y + after.height
                ],
                [
                    if x < 0 { 80.0 } else { 99.0 },
                    if y < 0 { 80.0 } else { 99.0 },
                    if x > 0 { 176.0 } else { 159.0 },
                    if y > 0 { 160.0 } else { 139.0 }
                ]
            );
        }
    }
}

#[test]
fn b07_group_and_minimum_override_guides_and_grid_and_multi_move_keeps_offsets() {
    let mut a = card(A, [103.0, 100.0]);
    a.group = Some(GROUP);
    let group = GraphGroup {
        id: GROUP,
        title: "Area".into(),
        rect: Rect::new(51.0, 50.0, 150.0, 150.0),
        padding: 0.0,
        collapsed: false,
    };
    let mut graph = graph(
        GraphSnapshot::new(
            [a, card(B, [117.0, 230.0]), card(C, [207.0, 230.0])],
            [],
            [group],
        )
        .unwrap(),
        snapping(5.0),
    );
    let mut host = Host::default();
    select(&mut graph, &mut host, [120.0, 112.0]);
    send(
        &mut graph,
        &mut host,
        press([173.0, 120.0], SelectionTool::Marquee),
    );
    for (x, right, guides) in [(128.0, 127.0, 0), (186.0, 177.0, 1), (216.0, 201.0, 0)] {
        send(&mut graph, &mut host, movement([x, 120.0]));
        let node = graph.snapshot().node(A).unwrap();
        assert_eq!(node.position[0] + node.size[0], right);
        assert_eq!(graph.alignment_guides().len(), guides);
    }
    assert!(graph.cancel_gesture(&mut host).unwrap());
    send(
        &mut graph,
        &mut host,
        press([80.0, 220.0], SelectionTool::Marquee),
    );
    send(&mut graph, &mut host, release([300.0, 285.0]));
    send(
        &mut graph,
        &mut host,
        press([130.0, 240.0], SelectionTool::Marquee),
    );
    send(&mut graph, &mut host, release([147.0, 251.0]));
    assert_eq!(graph.snapshot().node(B).unwrap().position, [128.0, 240.0]);
    assert_eq!(graph.snapshot().node(C).unwrap().position, [218.0, 240.0]);
    send(
        &mut graph,
        &mut host,
        press([20.0, 20.0], SelectionTool::Marquee),
    );
    send(&mut graph, &mut host, release([190.0, 290.0]));
    send(
        &mut graph,
        &mut host,
        press([120.0, 112.0], SelectionTool::Marquee),
    );
    send(&mut graph, &mut host, release([250.0, 112.0]));
    assert_eq!(graph.snapshot().node(A).unwrap().position[0], 141.0);
    assert_eq!(graph.snapshot().node(B).unwrap().position[0], 166.0);
}

#[test]
fn b10_thousand_live_guided_moves_allocate_nothing() {
    let mut graph = graph(
        GraphSnapshot::new([card(A, [30.0, 40.0]), card(B, [106.0, 8000.0])], [], []).unwrap(),
        snapping(5.0),
    );
    let mut host = Host::default();
    host.phases.reserve(1010);
    send(
        &mut graph,
        &mut host,
        press([40.0, 50.0], SelectionTool::Marquee),
    );
    let mut sample = |i| {
        send(
            &mut graph,
            &mut host,
            movement([115.0, 70.0 + (i % 2) as f32 * 16.0]),
        );
        assert_eq!(graph.alignment_guides().len(), 1);
        assert_eq!(graph.snapshot().node(A).unwrap().position[0], 106.0);
    };
    sample(0);
    sample(1);
    let (_, allocations) = fret_test::measure_allocations(|| {
        for i in 0..1000 {
            sample(i);
        }
    });
    assert_eq!(allocations, 0);
    assert_eq!(host.phases.len(), 1003);
}

#[test]
fn single_unit_world_cards_survive_all_drag_directions_and_pan() {
    for base in [16_777_216.0_f32, -16_777_216.0, -16_777_218.0] {
        for tool in [SelectionTool::Marquee, SelectionTool::Lasso] {
            for (sx, sy) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
                for auto_pan in [false, true] {
                    let mut node = card(A, [base; 2]);
                    node.size = [1.0; 2];
                    let mut graph = graph(
                        GraphSnapshot::new([node], [], []).unwrap(),
                        GraphConfig::default(),
                    );
                    assert!(graph.set_view([f64::from(base) + 0.5; 2], 4.0));
                    graph.set_marquee_match(MarqueeMatch::Contains);
                    let mut host = Host::default();
                    let start = [200.0 - sx * 3.0, 150.0 - sy * 3.0];
                    let end = [200.0 + sx * 3.0, 150.0 + sy * 3.0];
                    send(&mut graph, &mut host, press(start, tool));
                    if tool == SelectionTool::Lasso {
                        send(&mut graph, &mut host, movement([end[0], start[1]]));
                    }
                    if auto_pan {
                        pan(&mut graph, &mut host, [200.0 + sx * 200.0, end[1]], 2);
                    }
                    let last = if tool == SelectionTool::Lasso {
                        if !auto_pan {
                            send(&mut graph, &mut host, movement(end));
                        }
                        let x = graph
                            .view()
                            .data_to_screen([f64::from(base) + 0.5 - f64::from(sx) * 0.75, 0.0])[0];
                        [x as f32, end[1]]
                    } else if auto_pan {
                        [200.0 + sx * 190.0, end[1]]
                    } else {
                        end
                    };
                    send(&mut graph, &mut host, release(last));
                    assert!(
                        graph.selection().contains(GraphSelectId::Node(A)),
                        "{base} {tool:?} {sx} {sy} pan {auto_pan}"
                    );
                }
            }
        }
    }
}

#[test]
fn captured_lasso_and_crossing_marquee_include_only_visited_boundary_contacts() {
    for (axis, sign) in [(0, 1.0), (0, -1.0), (1, 1.0), (1, -1.0)] {
        for tool in [SelectionTool::Lasso, SelectionTool::Marquee] {
            let point = |along, across| {
                if axis == 0 {
                    [along, across]
                } else {
                    [across, along]
                }
            };
            let extent = [400.0, 300.0][axis];
            let edge = if sign > 0.0 { extent } else { 0.0 };
            let start = if sign > 0.0 {
                edge
            } else {
                -[60.0, 40.0][axis]
            };
            let snapshot = GraphSnapshot::new(
                [
                    card(A, point(start, 100.0)),
                    card(B, point(start + sign, 100.0)),
                ],
                [],
                [],
            )
            .unwrap();
            let mut graph = graph(snapshot, GraphConfig::default());
            let mut host = Host::default();
            let inside = edge - sign * 40.0;
            let outside = edge + sign * 1_000_000.0;
            send(&mut graph, &mut host, press(point(inside, 80.0), tool));
            if tool == SelectionTool::Lasso {
                send(&mut graph, &mut host, movement(point(outside, 80.0)));
                send(&mut graph, &mut host, movement(point(outside, 180.0)));
                send(&mut graph, &mut host, release(point(inside, 180.0)));
            } else {
                send(&mut graph, &mut host, release(point(outside, 180.0)));
            }
            assert!(
                graph.selection().contains(GraphSelectId::Node(A)),
                "{tool:?} {axis} {sign}"
            );
            assert!(!graph.selection().contains(GraphSelectId::Node(B)));
        }
    }
}
