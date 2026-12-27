#![forbid(unsafe_code)]
mod support;
use fret_core::{KeyCode, Modifiers, input::PointerPhase::*};
use fret_graph::{EdgeInk, GraphProjection, jellyflow::*};
use fret_render::{ClipShape, Color, DrawCmd, DrawList};
use fret_test::measure_allocations;
use support::{Canvas, PRIMARY};
fn node(graph: &mut Graph, x: f32, y: f32) -> NodeId {
    graph.add_node(
        Node::new("Shader", CanvasPoint::new(x, y), ()).with_fixed_size(CanvasSize::new(108., 68.)),
    )
}
fn engine() -> CanvasEngine {
    let mut profile = CanvasProfile::shader_graph().with_motion(MotionProfile::instant());
    profile.scene.compact_zoom = Some(0.7);
    profile.scene.overview_zoom = Some(0.3);
    CanvasEngine::new(profile)
}
#[test]
fn shader_wiring_rejects_types_and_cycles_and_commits_one_snapped_edge() {
    let mut graph = Graph::new();
    let a = node(&mut graph, 32., 48.);
    let b = node(&mut graph, 360., 120.);
    let c = node(&mut graph, 340., 240.);
    let [output, input, wrong, back, first] = [
        (a, PortDirection::Out, "rgb"),
        (b, PortDirection::In, "rgb"),
        (c, PortDirection::In, "scalar"),
        (b, PortDirection::Out, "result"),
        (a, PortDirection::In, "source"),
    ]
    .map(|(id, d, key)| graph.add_port(Port::new(id, key, d)));
    let store = GraphStore::new(graph)
        .with_policy(GraphPolicy::dag())
        .with_connection_validator(move |_, _, to, _| {
            if to.node == c {
                Err("Expected scalar".into())
            } else {
                Ok(())
            }
        });
    let mut s = Canvas::new(store, engine());
    assert_eq!(s.pick([140., 82.]), HitTarget::Port(output));
    s.pointer(Down(PRIMARY), [140., 82.]);
    s.pointer(Move([200., 192.]), [340., 274.]);
    assert_eq!(s.bridge.port_compatibility(wrong), Some(false));
    assert_eq!(s.bridge.port_compatibility(input), Some(true));
    assert_eq!(
        GraphProjection::read(&s.bridge).unwrap().connection_state(),
        Some("rejected")
    );
    s.pointer(Up(PRIMARY), [340., 274.]);
    assert_eq!(s.bridge.store().undo_len(), 0);
    s.pointer(Down(PRIMARY), [140., 82.]);
    s.pointer(Move([215., 72.]), [355., 154.]);
    assert_eq!(
        GraphProjection::read(&s.bridge).unwrap().connection_state(),
        Some("valid")
    );
    s.pointer(Up(PRIMARY), [355., 154.]);
    assert_eq!(s.bridge.store().undo_len(), 1);
    assert!(matches!(
        s.bridge.store().evaluate_port_connection(back, first, None),
        ConnectionDecision::Rejected(ConnectionRejection::CycleDetected)
    ));
    s.key(
        KeyCode::Character("z".into()),
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
    );
    assert!(s.bridge.store().graph().edges.is_empty());
}
#[test]
fn splice_and_dissolve_are_atomic_and_restore_the_original_route() {
    let mut graph = Graph::new();
    let a = node(&mut graph, 20., 40.);
    let b = node(&mut graph, 350., 40.);
    let c = node(&mut graph, 180., 40.);
    let id = graph.add_edge(Edge::between_nodes(a, b).with_route(EdgeRoute::shader_noodle()));
    let mut store = GraphStore::new(graph).with_policy(GraphPolicy::dag());
    store
        .splice_node_onto_edge(id, c, EdgeAnchor::default(), EdgeAnchor::default())
        .unwrap();
    assert_eq!(store.graph().edges.len(), 2);
    assert_eq!(store.undo_len(), 1);
    store.dissolve_node(c).unwrap();
    assert_eq!(store.graph().edges.len(), 1);
    let mut s = Canvas::new(store, engine());
    s.pointer(Down(PRIMARY), [50., 70.]);
    s.pointer(Up(PRIMARY), [50., 70.]);
    for count in [2, 1] {
        s.key(
            KeyCode::Character("z".into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(s.bridge.store().graph().edges.len(), count);
    }
    assert_eq!(
        s.bridge.store().graph().edges[&id].route,
        EdgeRoute::shader_noodle()
    );
}
#[test]
fn overview_reuses_500_keyed_cards_and_a_thousand_wires() {
    check_overview(500);
}

#[test]
fn rebuilding_a_warm_overview_is_allocation_free() {
    check_overview(200);
}

fn check_overview(count: usize) {
    let mut graph = Graph::new();
    let nodes: Vec<_> = (0..count)
        .map(|i| {
            graph.add_node(
                Node::new(
                    "Op",
                    CanvasPoint::new((i % 25) as f32 * 120., (i / 25) as f32 * 84.),
                    (),
                )
                .with_fixed_size(CanvasSize::new(80., 52.)),
            )
        })
        .collect();
    for (i, &a) in nodes.iter().enumerate() {
        for step in [1, 25] {
            graph.add_edge(
                Edge::between_nodes(a, nodes[(i + step) % count])
                    .with_route(EdgeRoute::shader_noodle()),
            );
        }
    }
    let mut e = engine();
    e.set_viewport(ViewportTransform::new(CanvasPoint::default(), 0.2).unwrap());
    let mut s = Canvas::new(GraphStore::new(graph), e);
    let plan = s.frame();
    assert_eq!(plan.lod, NodeLod::Overview);
    assert_eq!(plan.foreground_nodes.len(), count);
    assert!(plan.foreground_nodes.iter().all(|n| !n.shows_full_detail()));
    assert_eq!(plan.edge_plan.resting_edges.len(), count * 2);
    let mut draw = DrawList::new();
    let mut record = || {
        s.bridge.request_frame();
        s.frame();
        draw.clear();
        s.bridge.record_sandwich(&mut draw, |_, frame, _| {
            assert_eq!(frame.foreground_nodes.len(), count)
        });
    };
    for _ in 0..5 {
        record();
    }
    // Compare the same document against an unwrapped engine. Jellyflow 0.19.2+
    // eliminates the large-scene sort spill, so both 200- and 500-node rebuilds stay zero-alloc.
    let mut direct = engine();
    direct.hide_minimap_override();
    direct.set_viewport(ViewportTransform::new(CanvasPoint::default(), 0.2).unwrap());
    direct.sync(s.bridge.store());
    let mut mount = MountPlan::default();
    let mut frame = FramePlan::default();
    let mut hits = FrameHits::default();
    let mut baseline = |store: &GraphStore| {
        let (_, begin) = measure_allocations(|| {
            direct.begin_frame_into(store, ViewSize::new(640., 360.), &mut mount);
        });
        let (status, finish) = measure_allocations(|| {
            direct.finish_frame_measurements_into(store, &mut mount, &[], &mut frame)
        });
        assert_eq!(status, FinishFrameStatus::Accepted);
        assert_eq!(frame.foreground_nodes.len(), count);
        let (status, publish) =
            measure_allocations(|| direct.publish_frame_hits_reusing(&mut frame, &mut hits));
        assert_eq!(status, PublishHitsOutcome::Published);
        (begin, finish, publish)
    };
    for _ in 0..5 {
        baseline(s.bridge.store());
    }
    for _ in 0..4 {
        let (begin, finish, publish) = baseline(s.bridge.store());
        assert_eq!((begin, finish, publish), (0, 0, 0));
        let (_, idle) = measure_allocations(|| {
            s.frame();
        });
        s.bridge.request_frame();
        let (_, update) = measure_allocations(|| {
            s.frame();
        });
        let (_, paint) = measure_allocations(|| {
            draw.clear();
            s.bridge.record_sandwich(&mut draw, |_, _, _| {});
        });
        assert_eq!((idle, update, paint), (0, 0, 0));
    }
    assert!(draw.commands().len() > count * 3);
}
#[test]
fn shared_stems_keep_their_ink_through_warm_redraws_and_deletion() {
    for route in [EdgeRoute::fork_spine(), EdgeRoute::organic_trunk()] {
        let mut graph = Graph::new();
        let root = node(&mut graph, 20., 140.);
        let edges = [40., 240.].map(|y| {
            let child = node(&mut graph, 400., y);
            graph.add_edge(
                Edge::with_anchors(
                    root,
                    EdgeAnchor::side(HandlePosition::Right),
                    child,
                    EdgeAnchor::side(HandlePosition::Left),
                    (),
                )
                .with_id(EdgeId::from_u64(if y == 40. { 1 } else { 2 }))
                .with_route(route),
            )
        });
        let mut profile = CanvasProfile::default();
        profile.motion.exit_ghost.enabled = true;
        let mut scene = Canvas::new(GraphStore::new(graph), CanvasEngine::new(profile));
        scene.bridge = scene.bridge.with_edge_style(|graph, id, _, _| {
            assert!(graph.edges.contains_key(&id));
            let red = Color::from_srgb8(255, 0, 0, 255);
            let blue = Color::from_srgb8(0, 0, 255, 255);
            let width = if id == EdgeId::from_u64(1) { 10. } else { 6. };
            Some(EdgeInk::gradient(red, blue).with_width(width))
        });
        assert_eq!(scene.frame().edge_plan.shared_trunks.len(), 1);
        let mut draw = DrawList::new();
        let mut record = || {
            draw.clear();
            scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
        };
        record();
        let (_, allocations) = measure_allocations(record);
        assert_eq!(allocations, 0);

        // Only the shared horizontal stem starts at the root's right midpoint.
        let stem_alpha = |draw: &DrawList| {
            draw.commands()
                .iter()
                .find_map(|cmd| match cmd {
                    DrawCmd::SdfQuad { bounds, fill, .. }
                        if bounds.x == 128.
                            && bounds.y == 171.
                            && bounds.height == 6.
                            && fill.r == 1.
                            && fill.b == 0. =>
                    {
                        Some(fill.a)
                    }
                    _ => None,
                })
                .expect("missing styled stem")
        };
        // The wider leg starts at the stem's narrow width. Its first ribbon section
        // must survive deletion even though the host can no longer look up the edge.
        let junction_width = |draw: &DrawList| {
            draw.commands()
                .iter()
                .find_map(|cmd| {
                    let DrawCmd::PushClip(ClipShape::Polygon(key)) = cmd else {
                        return None;
                    };
                    let [a, _, _, b] = draw.clip_polygon(*key)?.vertices() else {
                        return None;
                    };
                    Some((a[0] - b[0]).hypot(a[1] - b[1]))
                })
                .unwrap()
        };
        assert!((junction_width(&draw) - 6.).abs() < 0.01);
        assert_eq!(stem_alpha(&draw), 1.);
        let batch = ChangeBatch::new(vec![GraphChange::Delete {
            nodes: vec![],
            edges: edges.to_vec(),
        }])
        .with_source_id(scene.bridge.store().source_id());
        scene.bridge.apply_remote(&mut scene.ui.tree, 1, &batch);
        assert_eq!(scene.frame().exiting_trunks.len(), 1);
        for now in [16_000_000, 32_000_000] {
            scene.bridge.advance(&mut scene.ui.tree, now);
            scene.frame();
            draw.clear();
            scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
            assert!((0.0..1.0).contains(&stem_alpha(&draw)));
            assert!((junction_width(&draw) - 6.).abs() < 0.01);
            let (_, allocations) = measure_allocations(|| {
                draw.clear();
                scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
            });
            assert_eq!(allocations, 0);
        }
    }
}

#[test]
fn resting_summary_bracket_paints_above_authored_edges() {
    let mut graph = Graph::new();
    let root = node(&mut graph, 20., 130.);
    let [a, b] = [40., 220.].map(|y| {
        graph.add_node(
            Node::new("Branch", CanvasPoint::new(200., y), ())
                .with_fixed_size(CanvasSize::new(90., 54.))
                .with_branch_parent(root, y as i64),
        )
    });
    let summary = graph.add_node(
        Node::new("Summary", CanvasPoint::new(440., 130.), ())
            .with_fixed_size(CanvasSize::new(100., 60.))
            .with_branch_summary(BranchSummary::new(root, [a, b])),
    );
    graph.add_edge(Edge::between_nodes(root, summary).with_route(EdgeRoute::Straight));
    let mut scene = Canvas::new(
        GraphStore::new(graph),
        CanvasEngine::new(CanvasProfile::mindmap()),
    );
    scene.bridge = scene
        .bridge
        .with_edge_style(|_, _, _, _| Some(EdgeInk::solid(Color::WHITE)));
    let plan = &scene.frame().edge_plan;
    assert_eq!(
        plan.draw_order().last(),
        Some(EdgePaintOrderItem::RestingBracket(0))
    );
    let mut draw = DrawList::new();
    scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let port = fret_graph::GraphPaint::default().port;
    // Brackets use the structural width multiplier, including for vertical segments.
    let width = resolve_edge_visual_spec(EdgeVisualOptions::new(EdgeKind::Structural, 1., 1.5))
        .unwrap()
        .width_px;
    let wire = draw
        .commands()
        .iter()
        .rposition(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::WHITE))
        .unwrap();
    assert!(draw.commands()[wire + 1..].iter().any(|cmd| {
        matches!(cmd, DrawCmd::SdfQuad { fill, bounds, .. }
            if *fill == port && ((bounds.height - width).abs() < 0.001 || (bounds.width - width).abs() < 0.001))
    }));
}

#[test]
fn straight_taper_clips_distant_endpoints_before_emitting_geometry() {
    let mut graph = Graph::new();
    let a = node(&mut graph, -100_000., 100.);
    let b = node(&mut graph, 100_000., 100.);
    graph.add_edge(Edge::between_nodes(a, b).with_route(EdgeRoute::Straight));
    let mut scene = Canvas::new(GraphStore::new(graph), engine());
    scene.bridge = scene
        .bridge
        .with_edge_style(|_, _, _, _| Some(EdgeInk::solid(Color::WHITE).with_taper(8., 2.)));
    let mut draw = DrawList::new();
    scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let bounds = draw
        .commands()
        .iter()
        .find_map(|cmd| match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. } if *fill == Color::WHITE => Some(*bounds),
            _ => None,
        })
        .unwrap();
    assert!(
        bounds.x.abs() < 0.01 && (bounds.width - support::PANE.width).abs() < 0.01,
        "{bounds:?}"
    );
    assert!((bounds.height - 5.).abs() < 0.05, "{bounds:?}");
}

#[test]
fn straight_taper_uses_one_convex_outline_and_preserves_explicit_arrows() {
    let mut graph = Graph::new();
    let a = node(&mut graph, 20., 100.);
    let b = node(&mut graph, 400., 100.);
    graph.add_edge(Edge::between_nodes(a, b).with_route(EdgeRoute::Straight));
    let mut scene = Canvas::new(GraphStore::new(graph), engine());
    scene.bridge = scene
        .bridge
        .with_edge_style(|_, _, _, _| Some(EdgeInk::solid(Color::WHITE).with_taper(8., 2.)));
    let mut draw = DrawList::new();
    let mut record = || {
        draw.clear();
        scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
    };
    record();
    assert_eq!(measure_allocations(record).1, 0);
    let mut clips = draw.commands().iter().filter_map(|cmd| match cmd {
        DrawCmd::PushClip(ClipShape::Polygon(key)) => draw.clip_polygon(*key),
        _ => None,
    });
    let points = clips.next().unwrap().vertices();
    assert_eq!(points.len(), 4);
    assert_eq!((points[0][1] - points[3][1]).abs(), 8.);
    assert_eq!((points[1][1] - points[2][1]).abs(), 2.);
    assert!(clips.next().is_none());
    scene.bridge = scene.bridge.with_edge_style(|_, _, _, _| {
        Some(
            EdgeInk::solid(Color::WHITE)
                .with_taper(8., 2.)
                .with_target_marker(EdgeMarkerKind::Arrow),
        )
    });
    draw.clear();
    scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let white_quads = draw
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == Color::WHITE));
    assert_eq!(white_quads.count(), 3);
}

fn gradient() -> Canvas {
    let mut graph = Graph::new();
    graph.add_node(Node::container_frame(
        "Comment",
        CanvasRect::new(CanvasPoint::new(18., 32.), CanvasSize::new(595., 286.)),
        (),
    ));
    let a = node(&mut graph, 44., 88.);
    let b = node(&mut graph, 460., 204.);
    graph.add_edge(Edge::between_nodes(a, b).with_route(EdgeRoute::shader_noodle()));
    let mut scene = Canvas::new(GraphStore::new(graph), engine());
    scene.bridge = scene.bridge.with_edge_style(|_, _, _, _| {
        Some(EdgeInk::gradient(
            Color::from_srgb8(255, 161, 80, 255),
            Color::from_srgb8(98, 177, 255, 255),
        ))
    });
    scene
}
#[test]
fn shader_noodle_has_two_ink_stops_and_no_implicit_markers() {
    let mut scene = gradient();
    let frame = scene.bridge.frame().unwrap();
    let edge = &frame.edge_plan.resting_edges[0];
    assert_eq!(edge.target_marker, EdgeMarkerKind::Arrow);
    let path = frame
        .edge_plan
        .path(edge, scene.bridge.engine().view())
        .unwrap();
    assert!(
        path.commands
            .iter()
            .any(|c| matches!(c, PathCommand::CubicTo { .. }))
    );
    let mut draw = DrawList::new();
    scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let unmarked = draw.commands().len();
    let colors = || {
        draw.commands().iter().filter_map(|cmd| match cmd {
            DrawCmd::SdfQuad { fill, .. } => Some(*fill),
            _ => None,
        })
    };
    assert!(colors().any(|c| c.r > 0.9 && c.b < 0.2));
    assert!(colors().any(|c| c.b > 0.9 && c.r < 0.2));
    let mut paint = fret_graph::GraphPaint::default();
    paint.show_default_arrows = true;
    scene.bridge.set_paint(paint);
    scene.frame();
    draw.clear();
    scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
    assert!(draw.commands().len() > unmarked);
}
#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_gradient_and_dot_grid_are_visible() {
    let mut scene = gradient();
    let mut draw = DrawList::new();
    scene.bridge.record_sandwich(&mut draw, |_, _, _| {});
    let capture = fret_test::golden::GoldenRenderer::new()
        .unwrap()
        .capture_draw_list(&draw, [640, 360], 1.)
        .unwrap();
    let image = capture.image;
    if let Some(path) = std::env::var_os("FRET_GRAPH_GPU_PNG") {
        image.save_png(std::path::Path::new(&path)).unwrap();
    }
    assert_ne!(image.pixel(24, 24), image.pixel(30, 24));
    for x in [175, 440] {
        assert!((100..260).any(|y| {
            let [r, _, b, _] = image.pixel(x, y).unwrap();
            if x < 200 {
                r > b && r > 140
            } else {
                b > r && b > 140
            }
        }));
    }
}
