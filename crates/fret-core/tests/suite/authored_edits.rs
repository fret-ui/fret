use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use fret_core::input::{AuthoredEventInput, AuthoredInputRoute, InputRoleBinding};
use fret_core::value::VectorChannel;
use fret_core::{
    ActionId, ChangeReason, ChangeSource, EditMode, EditPhase, EventKind, NodeId, NodeKind,
    NodeStyle, PathId, SeatId, TransactionId, UiAction, UiTree, UiValue,
};
use smallvec::smallvec;
const HANDLER: u64 = 123;
const SEAT: SeatId = SeatId(6);
const TX: TransactionId = TransactionId(81);

fn input(tree: &UiTree, surface: NodeId) -> AuthoredEventInput {
    AuthoredEventInput {
        source_kind: ChangeSource::Pen,
        seat: SEAT,
        surface: tree.surface_origin(surface),
        tx: TX,
        point: Some([3.0, 5.0]),
        command_context: None,
        payload: Some(UiValue::I64(42)),
    }
}

#[test]
fn authored_dispatch_round_trips_every_edit_phase_and_mode() {
    let mut tree = UiTree::new();
    let source = tree.spawn(NodeKind::Box, NodeStyle::default());
    let origin = tree
        .spawn_child(source, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let owner = Arc::new(());
    let kind = EventKind::named("change");
    tree.set_authored_event_handlers(source, &[(kind.clone(), HANDLER)], Arc::downgrade(&owner));
    let source_occupant = tree.occupant_id(source).unwrap();
    let origin_occupant = tree.occupant_id(origin).unwrap();
    let surface = tree.surface_origin(source);
    let path = PathId(9);
    let channel = Some(VectorChannel::Y);
    let phases = [
        EditPhase::Begin,
        EditPhase::Live,
        EditPhase::Commit,
        EditPhase::Cancel,
    ];
    tree.emit_trigger(source, ActionId(4), None, ChangeSource::Programmatic, SEAT);
    for (phase, delta) in phases.into_iter().zip([0.0, 2.0, 5.0, 0.0]) {
        for mode in [
            EditMode::Absolute(UiValue::I64(12)),
            EditMode::RelativeDelta(delta),
        ] {
            let input = input(&tree, source);
            let proposal = input.edit_proposal(phase, mode, ChangeReason::Drag);
            assert!(
                tree.queue_scoped_authored_edit(source, origin, &kind, HANDLER, input, proposal)
            );
        }
    }

    let events = tree.take_authored_events();
    assert_eq!(events.len(), 8);
    tree.resolve_action_queue_with_provenance(|tree, mut actions, mut stamps| {
        for ((offset, event), (phase, delta)) in events.into_iter().zip(
            phases
                .into_iter()
                .zip([0.0, 2.0, 5.0, 0.0])
                .flat_map(|(phase, delta)| [(phase, None), (phase, Some(delta))]),
        ) {
            assert_eq!(offset, 1);
            assert!(event.input_is_current(tree));
            assert_eq!(event.source_occupant(), source_occupant);
            assert_eq!(event.origin_occupant(), origin_occupant);
            assert_eq!(event.seat, SEAT);
            assert_eq!(event.surface, surface);
            assert_eq!(event.tx, TX);
            assert_eq!(event.point, Some([3.0, 5.0]));
            assert_eq!(event.payload, Some(UiValue::I64(42)));
            let proposal = event.edit_proposal().unwrap();
            assert_eq!(proposal.relative_delta(), delta);
            assert_eq!(
                proposal.absolute_value(),
                delta.is_none().then_some(&UiValue::I64(12))
            );
            assert_eq!(proposal.occupant(), Some(origin_occupant));
            assert_eq!(proposal.phase(), phase);

            let action = event.path_edit(path, UiValue::I64(21), channel);
            assert_eq!(
                action,
                UiAction::SetPath {
                    source: origin,
                    path,
                    phase,
                    mode: delta.map_or(
                        EditMode::Absolute(UiValue::I64(21)),
                        EditMode::RelativeDelta
                    ),
                    source_kind: ChangeSource::Pen,
                    reason: ChangeReason::Drag,
                    seat: SEAT,
                    surface,
                    tx: TX,
                    channel,
                }
            );
            let stamp = event.action_stamp(actions.len()).unwrap();
            assert_eq!(stamp.occupant, Some(source_occupant));
            assert_eq!(stamp.origin_occupant, Some(origin_occupant));
            assert_eq!(stamp.surface_occupant, Some(source_occupant));
            assert_eq!(stamp.tx, Some(TX));
            assert_eq!(stamp.edit.as_ref(), Some(proposal));
            assert_eq!(stamp.transition_epoch, None);
            assert!(stamp.occupants_are_current(tree));
            stamps.push(stamp);
            actions.push(action);
        }
        (actions, stamps)
    });

    tree.retain_actions(|action| matches!(action, UiAction::SetPath { .. }));
    tree.resolve_action_queue_with_provenance(|_, actions, stamps| {
        assert_eq!(actions.len(), 8);
        assert_eq!(stamps.len(), actions.len());
        for (index, (action, stamp)) in actions.iter().zip(&stamps).enumerate() {
            assert_eq!(stamp.offset, index);
            let UiAction::SetPath { tx, .. } = action else {
                panic!("expected a path edit");
            };
            assert_eq!(Some(*tx), stamp.tx);
            assert_eq!(stamp.edit.as_ref().unwrap().phase(), phases[index / 2]);
        }
        (actions, stamps)
    });
}

#[test]
fn scoped_edit_credentials_expire_independently() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let source = tree.spawn(NodeKind::Box, NodeStyle::default());
    let origin = tree
        .spawn_child(source, NodeKind::Box, NodeStyle::default())
        .unwrap();
    let edit_owner = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = Arc::new(());
    let kind = EventKind::named("change");
    let generation = Arc::new(AtomicU64::new(3));
    let role_seat = SeatId(7);
    let role = Arc::new(InputRoleBinding::new(role_seat));
    tree.set_scoped_authored_event_handlers(
        source,
        &[(kind.clone(), HANDLER)],
        Arc::downgrade(&owner),
        smallvec![(
            HANDLER,
            AuthoredInputRoute {
                surface_generation: generation.clone(),
                origin_seat: true,
                roles: smallvec![role.clone()],
            }
        )],
    );
    let capture = |tree: &mut UiTree| {
        let input = input(tree, surface);
        let proposal = input
            .edit_proposal(
                EditPhase::Live,
                EditMode::RelativeDelta(2.0),
                ChangeReason::Drag,
            )
            .with_occupant(tree.occupant_id(edit_owner).unwrap());
        assert!(tree.queue_scoped_authored_edit(source, origin, &kind, HANDLER, input, proposal));
        let (_, event) = tree.take_authored_events().pop().unwrap();
        assert!(event.input_is_current(tree));
        event
    };

    let event = capture(&mut tree);
    assert!(role.rebind(SeatId(8)));
    assert!(role.rebind(role_seat));
    assert!(!event.input_is_current(&tree));

    let event = capture(&mut tree);
    tree.retire_input_seat(role_seat);
    assert!(!event.input_is_current(&tree));
    let event = capture(&mut tree);
    tree.retire_input_seat(SEAT);
    assert!(!event.input_is_current(&tree));
    let event = capture(&mut tree);
    generation.fetch_add(1, Ordering::Relaxed);
    assert!(!event.input_is_current(&tree));

    for node in [surface, origin, edit_owner, source] {
        let event = capture(&mut tree);
        tree.retire_occupant(node).unwrap();
        assert!(!event.input_is_current(&tree));
    }
    let stale_owner = capture(&mut tree)
        .edit_proposal()
        .unwrap()
        .occupant()
        .unwrap();
    tree.retire_occupant(edit_owner).unwrap();
    let input = input(&tree, surface);
    let proposal = input.edit_proposal(
        EditPhase::Commit,
        EditMode::RelativeDelta(2.0),
        ChangeReason::Drag,
    );
    assert!(!tree.queue_scoped_authored_edit(
        source,
        origin,
        &kind,
        HANDLER,
        input,
        proposal.with_occupant(stale_owner)
    ));
}
