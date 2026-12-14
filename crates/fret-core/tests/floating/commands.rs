use std::sync::Arc;

use fret_core::behaviors::{
    Layer, LayerKind, OpenPresentation, OutsidePressPolicy, PresentationSource,
};
use fret_core::input::PointerPhase;
use fret_core::{
    ActionId, ChangeSource, CommandDescriptor, ContextFallback, PointerButton, PointerId, SeatId,
    TreeError, UiTree,
};
use fret_render::Rect;

use super::fixtures::{child, host, managed, overlay, pass, snapshot, surface};

#[test]
fn closing_a_source_opening_revokes_commands_in_derived_openings() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let invoker = child(&mut tree, root, [0.0, 0.0, 30.0, 30.0]);
    let source = child(&mut tree, root, [35.0, 35.0, 40.0, 35.0]);
    let derived = child(&mut tree, root, [75.0, 35.0, 40.0, 35.0]);
    let leaf = child(&mut tree, root, [115.0, 35.0, 40.0, 35.0]);
    let candidate = child(&mut tree, root, [155.0, 35.0, 40.0, 35.0]);
    let action = ActionId(1);
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Select"));
    let original = Arc::new(
        tree.capture_command_context(root, SeatId::PRIMARY, Some(invoker))
            .unwrap(),
    );
    let open = |tree: &mut UiTree, node, context| {
        let mut request = OpenPresentation::surface(root, Layer::new(node, LayerKind::Popover));
        request.source = PresentationSource::CommandContext(context);
        tree.open_presentation(request)
    };
    let source_opening = open(&mut tree, source, Arc::clone(&original)).unwrap();
    let source_context = tree
        .layer_command_context(source, SeatId::PRIMARY)
        .unwrap()
        .clone();
    let derived_opening = open(&mut tree, derived, Arc::clone(&source_context)).unwrap();
    let derived_context = tree
        .layer_command_context(derived, SeatId::PRIMARY)
        .unwrap()
        .clone();
    let leaf_opening = open(&mut tree, leaf, Arc::clone(&derived_context)).unwrap();
    let leaf_context = tree
        .layer_command_context(leaf, SeatId::PRIMARY)
        .unwrap()
        .clone();
    assert!(tree.command_enabled(action, &leaf_context, None));

    assert!(tree.close_presentation(source_opening));
    assert_eq!(tree.opening_id(derived), Some(derived_opening));
    assert_eq!(tree.opening_id(leaf), Some(leaf_opening));
    assert!(original.is_valid_in(&tree));
    for stale in [source_context, derived_context, leaf_context] {
        assert!(!stale.is_valid_in(&tree));
        assert!(!tree.execute_command(action, &stale, None, ChangeSource::Programmatic));
        assert_eq!(
            open(&mut tree, candidate, stale),
            Err(TreeError::InvalidLayer)
        );
    }
    assert!(tree.pending_actions().is_empty());
    assert_eq!(tree.opening_id(candidate), None);
}

#[test]
fn a_recycled_layer_root_drops_its_queued_command_opener() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let invoker = child(&mut tree, root, [0.0, 0.0, 30.0, 30.0]);
    let parked = child(&mut tree, root, [35.0, 35.0, 40.0, 35.0]);
    tree.park_layer(parked).unwrap();
    let context = Arc::new(
        tree.capture_command_context(root, SeatId::PRIMARY, Some(invoker))
            .unwrap(),
    );
    assert!(tree.set_next_layer_command_context(parked, Arc::clone(&context)));
    let previous = tree.occupant_id(parked).unwrap();
    tree.retire_occupant(parked).unwrap();
    assert!(!previous.is_live_in(&tree));
    assert!(context.is_valid_in(&tree));
    assert!(!tree.clear_next_command_opener(parked));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        root,
        Layer::new(parked, LayerKind::Popover),
    ))
    .unwrap();
    assert_eq!(tree.layer_logical_opener(parked), None);
}

#[test]
fn queued_command_context_rechecks_the_fallback_revision() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let opener = child(&mut tree, root, [0.0, 0.0, 30.0, 30.0]);
    let popup = child(&mut tree, root, [40.0, 40.0, 30.0, 30.0]);
    let context = Arc::new(
        tree.capture_command_context(root, SeatId::PRIMARY, Some(opener))
            .unwrap(),
    );
    assert!(tree.set_next_layer_command_context(popup, Arc::clone(&context)));
    tree.push_context_fallback(ContextFallback::new([("document", 1_i64.into())]));
    assert!(!context.is_valid_in(&tree));
    let before = snapshot(&tree);
    let layer = Layer::new(popup, LayerKind::Popover);
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer)),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer)),
        Err(TreeError::InvalidLayer)
    );
    assert!(tree.clear_next_command_opener(popup));
    assert!(!tree.clear_next_command_opener(popup));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
        .unwrap();
    assert_eq!(tree.layer_logical_opener(popup), None);
    assert!(tree.close_layer(popup));
    let context = Arc::new(
        tree.capture_command_context(root, SeatId::PRIMARY, Some(opener))
            .unwrap(),
    );
    assert!(tree.set_next_layer_command_context(popup, context));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(root, layer))
        .unwrap();
    assert_eq!(tree.layer_logical_opener(popup), tree.occupant_id(opener));
}

#[test]
fn revoking_a_domain_hit_invalidates_queued_commands_and_pending_pointer_dismissals() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [0.0, 0.0, 125.0, 125.0]);
    let canvas = child(&mut tree, panel, [0.0, 0.0, 30.0, 30.0]);
    let popup = child(&mut tree, panel, [15.0, 15.0, 25.0, 20.0]);
    let deferred = child(&mut tree, root, [0.0, 0.0, 25.0, 20.0]);
    tree.layout(pass(root));
    let host = host(&tree, root, panel);
    let registration = tree
        .register_domain_hit(
            host,
            canvas,
            1_i64.into(),
            1,
            Rect::new(10.0, 10.0, 8.0, 9.0),
        )
        .unwrap();
    let hit = registration.hit();
    let layer = managed(popup, LayerKind::Popover)
        .with(|layer| layer.outside_press = OutsidePressPolicy::Sloppy);
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::portal_panel(
            host,
            layer,
            tree.capture_presentation_seat(SeatId::PRIMARY),
        )
        .with_source(fret_core::behaviors::PresentationSource::DomainHit(&hit)),
    )
    .unwrap();
    tree.layout(pass(root));
    let context = Arc::clone(tree.layer_command_context(popup, SeatId::PRIMARY).unwrap());
    assert_eq!(context.target(), canvas);
    assert!(tree.set_next_layer_command_context(deferred, Arc::clone(&context)));
    let point = [100.0, 100.0];
    let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    let _ = tree.dispatch_surface_pointer(root, down, Default::default());
    assert!(tree.has_pending_outside_press(popup));
    assert!(tree.has_pending_dismiss_attempt(popup));
    let occupant = tree.occupant_id(canvas).unwrap();
    drop(registration);
    assert!(occupant.is_live_in(&tree));
    assert!(!context.is_valid_in(&tree));
    assert_eq!(tree.opening_id(popup), None);
    assert!(!tree.has_pending_outside_press(popup));
    assert!(!tree.has_pending_dismiss_attempt(popup));
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            Layer::new(deferred, LayerKind::Popover)
        )),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(tree.opening_id(deferred), None);
    assert!(tree.drain_dismiss_attempts().next().is_none());
    let up = PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point);
    let _ = tree.dispatch_surface_pointer(root, up, Default::default());
    assert!(!tree.layers().contains(popup));
}

#[test]
fn a_queued_command_cannot_open_a_portal_for_a_different_seat() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [0.0, 0.0, 150.0, 130.0]);
    let opener = child(&mut tree, panel, [0.0, 0.0, 30.0, 30.0]);
    let popup = child(&mut tree, panel, [50.0, 50.0, 25.0, 20.0]);
    let host = host(&tree, root, panel);
    let seat = SeatId(7);
    let context = Arc::new(
        tree.capture_command_context(root, seat, Some(opener))
            .unwrap(),
    );
    assert!(tree.set_next_layer_command_context(popup, context));
    let before = snapshot(&tree);
    let layer = Layer::new(popup, LayerKind::Popover);
    assert_eq!(
        tree.open_presentation(fret_core::behaviors::OpenPresentation::portal_overlay(
            host,
            layer,
            tree.capture_presentation_seat(SeatId(8))
        )),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    tree.open_presentation(fret_core::behaviors::OpenPresentation::portal_overlay(
        host,
        layer,
        tree.capture_presentation_seat(seat),
    ))
    .unwrap();
    assert_eq!(tree.presentation_seat(popup), Some(tree.seat_stamp(seat)));
    assert_eq!(
        tree.layer_command_context(popup, seat).unwrap().seat(),
        seat
    );
}

#[test]
fn a_parked_portal_cannot_hide_its_own_lexical_command_owner() {
    let mut tree = UiTree::new();
    let root = surface(&mut tree);
    let panel = child(&mut tree, root, [0.0, 0.0, 150.0, 130.0]);
    let parent = child(&mut tree, root, [0.0, 0.0, 120.0, 120.0]);
    let popup = child(&mut tree, parent, [0.0, 0.0, 25.0, 20.0]);
    let shared = Arc::new(());
    let independent = Arc::new(());
    tree.set_command_scope_owner(root, Arc::downgrade(&shared));
    tree.set_command_scope_owner(popup, Arc::downgrade(&independent));
    tree.park_layer(popup).unwrap();
    let host = host(&tree, root, panel);
    let request = overlay(&tree, host, Layer::new(popup, LayerKind::Popover));
    let before = snapshot(&tree);
    assert_eq!(
        tree.open_presentation(request),
        Err(TreeError::InvalidLayer)
    );
    assert_eq!(snapshot(&tree), before);
    assert_eq!(tree.layer_surface(popup), None);
    assert_eq!(tree.portal_host(popup), None);
}
