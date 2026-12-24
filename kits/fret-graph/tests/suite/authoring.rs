use super::support::{Canvas, PRIMARY};
use fret_core::{InputEvent, KeyCode, Modifiers, PointerId, input::PointerPhase::*};
use fret_graph::jellyflow::*;
fn canvas(tool: ToolMode) -> Canvas {
    let mut graph = Graph::new();
    let [a, b] = [48., 352.].map(|x| {
        graph.add_node(
            Node::new("Node", CanvasPoint::new(x, 80.), ())
                .with_fixed_size(CanvasSize::new(80., 48.))
                .with_resizable(true),
        )
    });
    graph.add_edge(Edge::between_nodes(a, b).with_route(EdgeRoute::Straight));
    let mut e = CanvasEngine::new(CanvasProfile::workflow().with_motion(MotionProfile::instant()));
    e.set_tool_mode(tool);
    Canvas::new(GraphStore::new(graph), e)
}
#[test]
fn cancelled_knife_preserves_wires_and_a_completed_cut_undoes_once() {
    let mut s = canvas(ToolMode::Cut);
    for cancel in [true, false] {
        s.pointer(Down(PRIMARY), [225., 42.]);
        s.pointer(Move([0., 130.]), [225., 172.]);
        assert_eq!(s.frame().presentation.cut_edges.len(), 1);
        if cancel {
            s.send(InputEvent::PointerCancel {
                id: PointerId::Mouse,
            });
        } else {
            s.pointer(Up(PRIMARY), [225., 172.]);
        }
        assert_eq!(s.bridge.store().graph().edges.len(), usize::from(cancel));
    }
    assert_eq!(s.bridge.store().undo_len(), 1);
    s.key(
        KeyCode::Character("z".into()),
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
    );
    assert_eq!(s.bridge.store().graph().edges.len(), 1);
}
#[test]
fn deleting_one_selected_node_also_removes_incident_edges() {
    let mut s = canvas(ToolMode::Select);
    for phase in [Down(PRIMARY), Up(PRIMARY)] {
        s.pointer(phase, [80., 100.]);
    }
    s.key(KeyCode::Delete, Modifiers::default());
    let graph = s.bridge.store().graph();
    assert_eq!(graph.nodes.len(), 1);
    assert!(graph.edges.is_empty());
    assert_eq!(s.bridge.store().undo_len(), 1);
}
#[test]
fn resize_keeps_the_opposite_corner_fixed_and_cancel_preserves_history() {
    let mut s = canvas(ToolMode::Select);
    for phase in [Down(PRIMARY), Up(PRIMARY)] {
        s.pointer(phase, [80., 100.]);
    }
    let handle = *s
        .frame()
        .resize_handles()
        .iter()
        .find(|h| h.handle == ResizeHandle::BottomRight)
        .unwrap();
    let at = [handle.screen_pos.x, handle.screen_pos.y];
    let end = [at[0] + 20., at[1] + 16.];
    s.pointer(Down(PRIMARY), at);
    s.pointer(Move([20., 16.]), end);
    let item = s
        .frame()
        .foreground_nodes
        .iter()
        .find(|n| n.id == handle.node)
        .unwrap();
    assert!(item.resizing);
    assert_eq!(item.screen_top_left, ViewPoint::new(48., 80.));
    assert!(item.screen_size.width > 80.);
    s.key(KeyCode::Escape, Modifiers::default());
    assert_eq!(s.bridge.store().undo_len(), 0);
    assert!(!s.bridge.engine().has_active_gesture());
}
