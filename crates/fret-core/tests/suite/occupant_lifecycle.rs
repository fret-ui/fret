use fret_core::{
    CandidateState, FocusMode, GestureDelivery, GestureRegistration, GestureSpec, InputDeviceId,
    InputEvent, NodeKind, NodeStyle, OwnerStamp, PhysicalSequenceId, PointerButton, PointerId,
    SeatId, UiTree,
};
use fret_core::{
    behaviors::{Layer, LayerKind},
    input::PointerSequenceKey,
};
use std::sync::Arc;

#[test]
fn retiring_an_opener_closes_its_popup_chain_and_recovers_focus() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, Default::default());
    let [outside, opener, popup, nested] = [(); 4].map(|_| {
        tree.spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap()
    });
    let nested_opener = tree
        .spawn_child(popup, NodeKind::Box, Default::default())
        .unwrap();
    for node in [outside, nested_opener, nested] {
        tree.node_mut(node)
            .unwrap()
            .edit_style(|style| style.focus_mode = FocusMode::All)
            .unwrap();
    }
    tree.set_focus(Some(outside));
    for (panel, anchor) in [(popup, opener), (nested, nested_opener)] {
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(panel, LayerKind::Popover).with(|layer| layer.anchor = Some(anchor)),
        ))
        .unwrap();
    }
    tree.set_focus(Some(nested));
    assert_eq!(tree.focused(), Some(nested));
    let hops = [popup, nested].map(|panel| tree.popup_hop_credential(surface, panel).unwrap());
    assert!(hops.iter().all(|&hop| tree.validate_popup_hop(hop)));

    tree.retire_occupant(opener).unwrap();

    assert_eq!(tree.layer_open_generation(popup), None);
    assert_eq!(tree.layer_open_generation(nested), None);
    assert!(hops.iter().all(|&hop| !tree.validate_popup_hop(hop)));
    assert_eq!(tree.focused(), Some(outside));
}

#[test]
fn mount_local_modal_revokes_blocked_gestures_without_cancelling_a_sibling_mount() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let [left, right] = [(); 2].map(|_| {
        tree.spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap()
    });
    let lifetime = Arc::new(());
    for mount in [left, right] {
        tree.set_mount_interaction_limits(mount, Arc::downgrade(&lifetime), 4, 4)
            .unwrap();
    }
    let modal = tree
        .spawn_child(left, NodeKind::Box, Default::default())
        .unwrap();
    let [
        (left_key, left_id, left_candidate),
        (right_key, right_id, right_candidate),
    ] = [(left, 1), (right, 2)].map(|(node, serial)| {
        let key = PointerSequenceKey {
            device: InputDeviceId(serial),
            pointer: PointerId::Mouse,
            button: PointerButton::Primary,
            sequence: PhysicalSequenceId(serial),
        };
        let id = tree
            .begin_pointer_sequence(surface, SeatId::PRIMARY, key, [0.0; 2], 0)
            .unwrap();
        let candidate = tree
            .register_gesture_candidate(
                id,
                GestureRegistration {
                    owner: OwnerStamp {
                        node,
                        occupant: tree.occupant_epoch(node).unwrap(),
                        registration_gen: 0,
                    },
                    spec: GestureSpec::FreeDrag { slop: 5.0 },
                    depth: 1,
                    immediate: false,
                    strict_tap: false,
                },
            )
            .unwrap();
        assert!(tree.seal_pointer_sequence(id).is_empty());
        (key, id, candidate)
    });

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert_eq!(
        tree.gesture_arena()
            .candidate_state(left_id, left_candidate),
        Some(CandidateState::Rejected)
    );
    assert_ne!(
        tree.gesture_arena()
            .candidate_state(right_id, right_candidate),
        Some(CandidateState::Rejected)
    );
    assert!(
        tree.advance_pointer_sequence(left_key, [20.0, 0.0], 1)
            .is_empty()
    );
    let events = tree.advance_pointer_sequence(right_key, [20.0, 0.0], 1);
    assert!(events.iter().any(|event| event.candidate == right_candidate
        && event.delivery == GestureDelivery::Begin { delta: [20.0, 0.0] }));

    let occupant = tree.occupant_id(right).unwrap();
    tree.retire_occupant(right).unwrap();
    assert_eq!(tree.cancel_gestures_for_occupant(occupant), 0);
    assert!(
        tree.end_pointer_sequence(right_key, [20.0, 0.0], 2, true)
            .is_empty()
    );
}

#[test]
fn retiring_a_focused_editor_invalidates_ime_and_keeps_the_focus_slot() {
    let mut tree = UiTree::new();
    let editor = tree.spawn(
        NodeKind::Text("original".into()),
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    );
    tree.set_text_input(editor, Some(Default::default()));
    tree.set_focus(Some(editor));
    assert!(tree.is_text_editing(editor));
    let edit = tree.text_edit(editor).unwrap();
    let revision = edit.doc_revision();
    let incarnation = edit.editor_incarnation();
    let ime_epoch = tree.text_ime_epoch(editor).unwrap();

    tree.retire_occupant(editor).unwrap();

    assert_eq!(tree.focused(), Some(editor));
    let edit = tree.text_edit(editor).unwrap();
    assert!(edit.doc_revision() > revision);
    assert_ne!(edit.editor_incarnation(), incarnation);
    assert_ne!(tree.text_ime_epoch(editor).unwrap(), ime_epoch);
    assert!(!tree.is_text_editing(editor));
    assert!(
        !tree
            .dispatch(
                editor,
                InputEvent::TextCommit("stale".into()),
                Default::default()
            )
            .consumed
    );
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "original");
    tree.set_text_editing(editor, true);
    tree.resume_text_ime(editor, editor);
    assert!(
        tree.dispatch(
            editor,
            InputEvent::TextCommit("new".into()),
            Default::default()
        )
        .consumed
    );
}
