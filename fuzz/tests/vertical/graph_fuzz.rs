use std::time::Duration;

use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, PointerButton,
    PointerId, SeatId, WakeDemand,
    input::{PointerPhase, ScrollPhase},
};
use fret_data::{DataStore, patch::MountOptions};
use fret_graph::{
    GRAPH_CANVAS_TAG, GraphPaint, GraphProjection, JellyflowFretBridge,
    jellyflow::{
        CanvasEngine, CanvasPoint, CanvasProfile, CanvasRect, CanvasSize, Edge, EdgeId,
        EdgeMarkerKind, EdgeRoute, Graph, GraphStore, Node, NodeId, Port, PortDirection,
        ViewportTransform, ZoomDetent,
    },
};
use fret_render::{DrawList, Rect};
use fret_test::FretTester;

const PANE: Rect = Rect::new(0.0, 0.0, 480.0, 320.0);
const FRAME_NS: u64 = 16_000_000;

const GRAPH_UI: &str = r#"@fret(1)
export component Main() {
    stack(key: "pane", w: 480px, h: 320px, focusable: true, hit: .opaque, a11y_label: "Graph") {
        frame(key: "card", w: 1px, h: 1px, hit: .none, a11y_label: "Card")
    }
}
"#;

fn make_graph() -> Graph<String> {
    let mut graph = Graph::new();
    graph.add_node(Node::container_frame(
        "Group",
        CanvasRect::new(CanvasPoint::new(20.0, 20.0), CanvasSize::new(400.0, 110.0)),
        "Pipeline".into(),
    ));
    let mut ports = Vec::new();
    for idx in 1..=6u64 {
        let col = ((idx - 1) % 3) as f32;
        let row = ((idx - 1) / 3) as f32;
        let node = Node::new(
            "Operator",
            CanvasPoint::new(40.0 + col * 140.0, 40.0 + row * 120.0),
            format!("Node {idx}"),
        )
        .with_id(NodeId::from_u64(idx))
        .with_fixed_size(CanvasSize::new(80.0, 48.0));
        let id = graph.add_node(node);
        let in_id = graph.add_port(Port::new(id, "in", PortDirection::In));
        let out_id = graph.add_port(Port::new(id, "out", PortDirection::Out));
        ports.push((id, in_id, out_id));
    }
    for (edge_idx, (src, dst)) in [(0usize, 1usize), (1, 2), (3, 4)].into_iter().enumerate() {
        graph.add_edge(
            Edge::between_ports(ports[src].0, ports[src].2, ports[dst].0, ports[dst].1)
                .with_id(EdgeId::from_u64((edge_idx + 1) as u64))
                .with_route(EdgeRoute::shader_noodle())
                .with_target_marker(EdgeMarkerKind::None),
        );
    }
    graph
}

/// Fuzzes `fret-graph` (`JellyflowFretBridge` + `jellyflow 0.19`) across pan/zoom (including
/// NaN/zero rejection and zero-size park invariants), pointer/touch/wheel/pinch gestures,
/// cancel/window-blur recovery, keyboard navigation, multi-device isolation, minimap toggling,
/// projection reads, and `record_sandwich` rendering.
pub(super) fn fuzz_graph(stream: &[u8]) {
    let mut ui = FretTester::mount_with_options(
        fret_data::blueprint::parse_blueprint_with_tags(GRAPH_UI, &[GRAPH_CANVAS_TAG]).unwrap(),
        "Main",
        (PANE.width, PANE.height),
        &[GRAPH_CANVAS_TAG],
        DataStore::new(),
        MountOptions {
            track_changes: true,
            ..Default::default()
        },
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let pane = ui.tree.find_by_key(ui.root(), "pane").unwrap();
    let mut bounds = ui.tree.visual_bounds(pane).unwrap_or(PANE);
    let mut profile = CanvasProfile::shader_graph();
    profile.camera = profile
        .camera
        .with_zoom_detent(Some(ZoomDetent::hundred_percent()));
    let store = GraphStore::new(make_graph())
        .with_edge_defaults(EdgeRoute::shader_noodle(), EdgeMarkerKind::None);
    let mut bridge = ui
        .with_mount(|tree, _, _, mounted| {
            JellyflowFretBridge::mount(tree, mounted, pane, CanvasEngine::new(profile), store)
                .unwrap()
                .with_node_title(String::as_str)
        })
        .unwrap();

    // Non-finite or non-positive viewport transforms must be rejected cleanly.
    assert!(ViewportTransform::new(CanvasPoint::new(f32::NAN, 100.0), 1.0).is_none());
    assert!(ViewportTransform::new(CanvasPoint::new(100.0, 100.0), f32::NAN).is_none());
    assert!(ViewportTransform::new(CanvasPoint::new(100.0, 100.0), 0.0).is_none());

    // Initial zero-size layout must park instead of spinning redraw wakes.
    assert!(bridge.begin_frame(Rect::default()).is_none());
    assert_eq!(bridge.wake_demand(), WakeDemand::Parked);
    let _ = bridge.update_frame(bounds, |_, _, _| {});

    let mut now = FRAME_NS;
    let mut draw = DrawList::new();

    for chunk in stream.chunks(4).take(28) {
        let op = chunk[0] % 9;
        let a = chunk.get(1).copied().unwrap_or(0);
        let b = chunk.get(2).copied().unwrap_or(0);
        let c = chunk.get(3).copied().unwrap_or(0);
        let pt = [
            f32::from(a) * (PANE.width / 255.0),
            f32::from(b) * (PANE.height / 255.0),
        ];
        let pt2 = [
            (pt[0] + f32::from(c as i8) * 0.8).clamp(0.0, PANE.width),
            (pt[1] + f32::from(a as i8) * 0.6).clamp(0.0, PANE.height),
        ];

        let mut dispatch = |event: InputEvent, editing: bool| {
            now += FRAME_NS;
            let root = ui.root();
            let response = ui.dispatch_raw(event.clone());
            let _ = bridge.handle_input(&mut ui.tree, root, &event, &response, now, editing);
        };

        match op {
            0 => {
                // Pointer press -> drag -> release or PointerCancel across mouse and touch.
                let pointer = if b & 1 == 0 {
                    PointerId::Mouse
                } else {
                    PointerId::Touch(u64::from(b % 4) + 1)
                };
                dispatch(
                    PointerPhase::Down(PointerButton::Primary).at(pointer, pt),
                    false,
                );
                dispatch(
                    PointerPhase::Move([pt2[0] - pt[0], pt2[1] - pt[1]]).at(pointer, pt2),
                    false,
                );
                if c & 1 == 0 {
                    dispatch(
                        PointerPhase::Up(PointerButton::Primary).at(pointer, pt2),
                        false,
                    );
                } else {
                    dispatch(InputEvent::PointerCancel { id: pointer }, false);
                }
            }
            1 => {
                // Keyboard navigation, selection, Space pan modifier, and Escape cancellation.
                let key = match a % 9 {
                    0 => KeyCode::Tab,
                    1 => KeyCode::Enter,
                    2 => KeyCode::Escape,
                    3 => KeyCode::Arrow(NavDirection::Right),
                    4 => KeyCode::Arrow(NavDirection::Down),
                    5 => KeyCode::Arrow(NavDirection::Left),
                    6 => KeyCode::Arrow(NavDirection::Up),
                    7 => KeyCode::Space,
                    _ => KeyCode::Character("f".into()),
                };
                let modifiers = Modifiers {
                    shift: b & 1 != 0,
                    ..Modifiers::default()
                };
                let stroke = KeyStroke::logical(key, modifiers);
                dispatch(
                    InputEvent::KeyDown {
                        stroke: stroke.clone(),
                        repeat: false,
                    },
                    c & 1 != 0,
                );
                dispatch(InputEvent::KeyUp { stroke }, false);
            }
            2 => {
                // Pan/zoom viewport including extreme bounds and clamping checks.
                let zoom = match a % 5 {
                    0 => 0.1,
                    1 => 0.5,
                    2 => 1.0,
                    3 => 2.5,
                    _ => 8.0,
                };
                let pan = CanvasPoint::new(f32::from(b) * 2.0 - 128.0, f32::from(c) * 2.0 - 128.0);
                if let Some(vp) = ViewportTransform::new(pan, zoom) {
                    let _ = bridge.set_viewport(&mut ui.tree, vp);
                }
                let vp = bridge.engine().view().viewport();
                assert!(vp.zoom.is_finite() && vp.zoom > 0.0);
                assert!(vp.pan.x.is_finite() && vp.pan.y.is_finite());
            }
            3 => {
                // Wheel zoom and trackpad scroll samples.
                let delta = [f32::from(a as i8) * 0.5, f32::from(b as i8) * 0.5];
                let modifiers = Modifiers {
                    ctrl: c & 1 != 0,
                    ..Modifiers::default()
                };
                if c & 2 == 0 {
                    dispatch(
                        PointerPhase::Wheel(delta, modifiers).at(PointerId::Mouse, pt),
                        false,
                    );
                } else {
                    dispatch(
                        InputEvent::TrackpadScroll {
                            id: PointerId::Mouse,
                            point: pt,
                            delta,
                            modifiers,
                            phase: ScrollPhase::Moved,
                        },
                        false,
                    );
                    dispatch(
                        InputEvent::TrackpadScroll {
                            id: PointerId::Mouse,
                            point: pt,
                            delta: [0.0, 0.0],
                            modifiers,
                            phase: ScrollPhase::Ended,
                        },
                        false,
                    );
                }
            }
            4 => {
                // Pinch gesture start -> update -> end/cancel.
                let delta = f64::from(a as i8) * 0.005;
                dispatch(
                    InputEvent::Pinch {
                        pointer: PointerId::Mouse,
                        position: pt,
                        delta,
                        phase: ScrollPhase::Started,
                    },
                    false,
                );
                dispatch(
                    InputEvent::Pinch {
                        pointer: PointerId::Mouse,
                        position: pt2,
                        delta,
                        phase: if c & 1 == 0 {
                            ScrollPhase::Ended
                        } else {
                            ScrollPhase::Cancelled
                        },
                    },
                    false,
                );
            }
            5 => {
                // Advance engine clock and exercise zero-size collapse -> re-expand cycle.
                now += FRAME_NS * u64::from((a % 4) + 1);
                let _ = bridge.advance(&mut ui.tree, now);
                if b & 1 != 0 {
                    assert!(bridge.begin_frame(Rect::default()).is_none());
                    // Zero-size collapse must never busy-spin on immediate redraw deadlines,
                    // though real motion or future settle timers may still finish cleanly.
                    if let WakeDemand::OneShotDeadline { deadline_ns } = bridge.wake_demand() {
                        assert!(deadline_ns > now, "collapsed canvas spun immediate wake");
                    }
                }
                let _ = bridge.update_frame(bounds, |_, _, _| {});
            }
            6 => {
                // Resize viewport and toggle minimap override cleanly without dropping history.
                let w = f32::from(a).max(32.0) * 2.0;
                let h = f32::from(b).max(32.0) * 1.5;
                bounds = Rect::new(0.0, 0.0, w, h);
                bridge.set_minimap_visible(c & 1 == 0);
                let _ = bridge.update_frame(bounds, |_, _, _| {});
                if let Some(frame) = bridge.frame()
                    && let Some(mini) = &frame.minimap_projection
                {
                    let r = mini.panel_rect;
                    assert!(
                        r.origin.x.is_finite()
                            && r.origin.y.is_finite()
                            && r.size.width.is_finite()
                            && r.size.height.is_finite()
                    );
                }
            }
            7 => {
                // Record full sandwich draw commands & verify projection stays finite.
                let _ = bridge.update_frame(bounds, |_, _, _| {});
                draw.clear();
                bridge.set_paint(GraphPaint::default());
                bridge.record_sandwich(&mut draw, |_, _, _| {});
                if let Some(proj) = GraphProjection::read(&bridge) {
                    assert!(!proj.lod().is_empty());
                    let _ = proj.to_value();
                }
            }
            _ => {
                // Window blur / seat cancellation recovery.
                if c & 1 == 0 {
                    dispatch(InputEvent::WindowFocus(false), false);
                } else {
                    dispatch(
                        InputEvent::Cancel {
                            device: ActiveInputDevice::Keyboard,
                            seat: SeatId::PRIMARY,
                        },
                        false,
                    );
                }
            }
        }
    }

    // Verify every surviving node retains finite coordinates after the torture stream.
    for node in bridge.store().graph().nodes.values() {
        assert!(node.pos.x.is_finite() && node.pos.y.is_finite());
    }
}
