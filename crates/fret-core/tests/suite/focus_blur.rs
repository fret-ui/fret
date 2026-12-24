use fret_core::{ActionId, FocusMode, NodeKind, NodeStyle, SeatId, UiTree};

#[test]
fn blur_event_fires_when_last_seat_leaves_and_skips_lifecycle_restore() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let focusable = NodeStyle::default().with(|style| style.focus_mode = FocusMode::All);
    let first = tree
        .spawn_child(surface, NodeKind::Box, focusable.clone())
        .unwrap();
    let second = tree.spawn_child(surface, NodeKind::Box, focusable).unwrap();
    tree.set_event_actions(first, &[(fret_core::EventKind::Blur, ActionId(1))]);
    tree.set_event_actions(second, &[(fret_core::EventKind::Blur, ActionId(2))]);
    let blurred = |tree: &mut UiTree| {
        tree.drain_actions()
            .filter_map(|action| match action {
                fret_core::UiAction::Trigger { source, action, .. } => Some((source, action)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    assert!(tree.set_focus_in(surface, first));
    assert!(blurred(&mut tree).is_empty());

    // A second seat leaving while the primary seat still holds focus does not blur the node.
    let seat2 = SeatId(1);
    assert!(tree.set_focus_for_seat(surface, seat2, first));
    assert!(tree.set_focus_for_seat(surface, seat2, second));
    assert!(blurred(&mut tree).is_empty());

    // Moving the last focused seat away emits Blur on the node that lost focus.
    assert!(tree.set_focus_in(surface, second));
    assert_eq!(blurred(&mut tree), vec![(first, ActionId(1))]);

    // Lifecycle removal recovers focus with FocusCause::Restored and must not emit Blur.
    tree.clear_focus_for_seat(seat2);
    assert!(blurred(&mut tree).is_empty());
    assert!(tree.set_focus_in(surface, first));
    assert_eq!(blurred(&mut tree), vec![(second, ActionId(2))]);
    assert!(tree.remove_subtree(first));
    assert!(blurred(&mut tree).is_empty());
}
#[test]
fn blur_event_fires_when_opening_layer_displaces_live_focus() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let focusable = NodeStyle::default().with(|style| style.focus_mode = FocusMode::All);
    let editor = tree
        .spawn_child(surface, NodeKind::Box, focusable.clone())
        .unwrap();
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    let child = tree.spawn_child(modal, NodeKind::Box, focusable).unwrap();
    tree.set_event_actions(editor, &[(fret_core::EventKind::Blur, ActionId(7))]);
    assert!(tree.set_focus_in(surface, editor));
    let _ = tree.drain_actions().count();

    let layer = fret_core::behaviors::Layer::new(modal, fret_core::behaviors::LayerKind::Modal)
        .with(|layer| layer.initial_focus = Some(child));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    assert_eq!(tree.focused(), Some(child));
    let blurs: Vec<_> = tree
        .drain_actions()
        .filter_map(|action| match action {
            fret_core::UiAction::Trigger { source, action, .. } => Some((source, action)),
            _ => None,
        })
        .collect();
    assert_eq!(blurs, vec![(editor, ActionId(7))]);
}
