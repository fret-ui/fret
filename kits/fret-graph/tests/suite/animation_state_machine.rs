use super::support::{Canvas, PRIMARY};
use fret_core::{KeyCode, Modifiers, input::PointerPhase::*};
use fret_graph::jellyflow::*;
#[test]
fn animation_transitions_use_shared_curve_picking_and_explicit_arrows() {
    let mut g = Graph::new();
    let [idle, run] = [48., 352.].map(|x| {
        g.add_node(
            Node::new("State", CanvasPoint::new(x, 80.), ())
                .with_fixed_size(CanvasSize::new(80., 48.)),
        )
    });
    let edge = g.add_edge(
        Edge::between_nodes(idle, run)
            .with_route(EdgeRoute::bezier())
            .with_target_marker(EdgeMarkerKind::ArrowClosed),
    );
    let mut s = Canvas::new(
        GraphStore::new(g),
        CanvasEngine::new(CanvasProfile::workflow().with_motion(MotionProfile::instant())),
    );
    assert_eq!(s.pick([240., 104.]), HitTarget::Edge(edge));
    assert_eq!(
        s.frame().edge_plan.resting_edges[0].target_marker,
        EdgeMarkerKind::ArrowClosed
    );
    for phase in [Down(PRIMARY), Up(PRIMARY)] {
        s.pointer(phase, [240., 104.]);
    }
    assert!(s.bridge.engine().view().selection().edges.contains(&edge));
    let knob = s
        .frame()
        .reconnect_knobs()
        .iter()
        .find(|k| k.endpoint == EdgeEndpoint::Target)
        .unwrap()
        .screen_pos;
    s.pointer(Down(PRIMARY), [knob.x, knob.y]);
    s.pointer(Move([0., 80.]), [knob.x, knob.y + 80.]);
    assert!(s.bridge.engine().is_connecting());
    s.key(KeyCode::Escape, Modifiers::default());
    assert_eq!(s.bridge.store().undo_len(), 0);
    assert_eq!(s.bridge.store().graph().edges[&edge].target, run);
    let mut out = fret_render::DrawList::new();
    s.bridge.record_sandwich(&mut out, |_, _, _| {});
    assert!(!out.commands().is_empty());
}
