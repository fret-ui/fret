use super::support::{Canvas, PRIMARY};
use fret_core::{InputEvent, PointerId, input::PointerPhase::*};
use fret_graph::jellyflow::*;
#[test]
fn large_coordinates_round_trip_and_keep_portable_subpixel_hits() {
    let mut graph = Graph::new();
    let pos = CanvasPoint::new(1000000.25, -999999.5);
    let id = graph.add_node(Node::new("Tiny", pos, ()).with_fixed_size(CanvasSize::new(4., 4.)));
    let mut e = CanvasEngine::new(CanvasProfile::workflow());
    let v = ViewportTransform::new(CanvasPoint::new(-999960., 1000080.), 2.).unwrap();
    e.set_viewport(v);
    let s = Canvas::new(GraphStore::new(graph), e);
    let p = v.screen_point_for_canvas(pos).unwrap();
    assert_eq!(p.to_canvas_point(v), Some(pos));
    assert_eq!(s.pick([p.x + 4., p.y + 4.]), HitTarget::Node(id));
    assert_eq!(s.pick([p.x + 36., p.y + 36.]), HitTarget::Background);
}
#[test]
fn grid_snap_preserves_a_multi_move_and_undo_is_atomic() {
    let mut g = Graph::new();
    let [a, b] = [40., 180.].map(|x| {
        g.add_node(
            Node::new("Card", CanvasPoint::new(x, 60.), ())
                .with_fixed_size(CanvasSize::new(80., 40.)),
        )
    });
    let store = GraphStore::new(g);
    let mut e = CanvasEngine::new(CanvasProfile::workflow().with_motion(MotionProfile::instant()));
    e.set_grid_snap(Some(CanvasSize::new(20., 20.)));
    e.set_alignment_snap(None);
    let mut selection = Selection::default();
    selection.nodes.extend([a, b]);
    e.sync(&store);
    e.set_selection(&store, selection);
    let mut s = Canvas::new(store, e);
    s.pointer(Down(PRIMARY), [60., 80.]);
    s.pointer(Move([39., 4.]), [99., 84.]);
    s.pointer(Up(PRIMARY), [99., 84.]);
    let nodes = &s.bridge.store().graph().nodes;
    assert_eq!(nodes[&a].pos, CanvasPoint::new(80., 60.));
    assert_eq!(nodes[&b].pos.x - nodes[&a].pos.x, 140.);
    assert_eq!(s.bridge.store().undo_len(), 1);
    s.key(
        fret_core::KeyCode::Character("z".into()),
        fret_core::Modifiers {
            ctrl: true,
            ..Default::default()
        },
    );
    let nodes = &s.bridge.store().graph().nodes;
    assert_eq!(nodes[&a].pos.x, 40.);
    assert_eq!(nodes[&b].pos.x, 180.);
}
#[test]
fn marquee_and_lasso_retire_on_capture_loss_and_window_blur() {
    for tool in [ToolMode::Select, ToolMode::Lasso] {
        let mut e = CanvasEngine::new(CanvasProfile::workflow());
        e.set_tool_mode(tool);
        let mut s = Canvas::new(GraphStore::new(Graph::new()), e);
        s.pointer(Down(PRIMARY), [40., 60.]);
        s.pointer(Move([140., 100.]), [180., 160.]);
        let p = &s.frame().presentation;
        assert!(p.marquee_rect.is_some() || !p.lasso_polygon.is_empty());
        s.send(if tool == ToolMode::Select {
            InputEvent::WindowFocus(false)
        } else {
            InputEvent::PointerCancel {
                id: PointerId::Mouse,
            }
        });
        assert!(s.ui.tree.pointer_capture(PointerId::Mouse).is_none());
        let p = &s.frame().presentation;
        assert!(p.marquee_rect.is_none() && p.lasso_polygon.is_empty());
    }
}
