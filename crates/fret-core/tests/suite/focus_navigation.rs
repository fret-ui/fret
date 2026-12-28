use fret_core::behaviors::{
    FocusCause, FocusDirection, Interaction, Layer, LayerKind, NavNeighbors, NavTarget,
};
use fret_core::layout::{FlexDirection, LayoutPass, Length, RootSizing, ViewportMetrics};
use fret_core::{
    ActiveInputDevice, FocusMode, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId,
    NodeKind, NodeStyle, SeatId, UiTree,
};

fn focusable(tree: &mut UiTree, parent: NodeId) -> NodeId {
    tree.spawn_child(
        parent,
        NodeKind::Box,
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    )
    .unwrap()
}

fn tab(shift: bool) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Tab,
            Modifiers {
                shift,
                ..Default::default()
            },
        ),
        repeat: false,
    }
}

fn layout_focus_surface(tree: &mut UiTree, surface: NodeId) {
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([160.0, 120.0]))
            .for_root(surface, RootSizing::Surface),
    );
}

#[test]
fn tab_reveals_logical_rows_in_both_directions_and_waits_for_layout() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let from = focusable(&mut tree, surface);
    let next = focusable(&mut tree, surface);
    let seat = SeatId::PRIMARY;
    layout_focus_surface(&mut tree, surface);

    for (shift, direction, key) in [
        (false, FocusDirection::Forward, "after"),
        (true, FocusDirection::Backward, "before"),
    ] {
        assert!(tree.set_focus_in(surface, from));
        tree.set_logical_tab_target(from, direction, Some((surface, key.into())));
        let revision = tree.focus_revision_for_seat(seat);
        assert!(
            tree.dispatch(surface, tab(shift), Default::default())
                .consumed
        );
        assert_eq!(tree.focused(), Some(from));
        assert_eq!(tree.focus_revision_for_seat(seat), revision);
        let (request, pending_key) = tree.pending_logical_focus(surface, seat, surface).unwrap();
        assert_eq!(pending_key, key);

        let row = focusable(&mut tree, surface);
        let occupant = tree.occupant_id(row).unwrap();
        tree.set_logical_focus_item(row, surface, key.into(), 0);
        assert!(!tree.complete_logical_focus(surface, seat, request, occupant));
        layout_focus_surface(&mut tree, surface);
        assert!(tree.complete_logical_focus(surface, seat, request, occupant));
        assert_eq!(tree.focused(), Some(row));
        assert_eq!(tree.focus_cause(), FocusCause::Navigated);
        assert!(tree.pending_logical_focus(surface, seat, surface).is_none());
        assert!(!tree.complete_logical_focus(surface, seat, request, occupant));
    }

    assert!(tree.set_focus_in(surface, from));
    tree.set_logical_tab_target(from, FocusDirection::Forward, None);
    assert!(
        tree.dispatch(surface, tab(false), Default::default())
            .consumed
    );
    assert_eq!(tree.focused(), Some(next));
}

#[test]
fn gamepad_reveal_uses_its_seat_and_respects_explicit_spatial_links() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.flex_direction = FlexDirection::Column),
    );
    let from = focusable(&mut tree, surface);
    let next = focusable(&mut tree, surface);
    for node in [from, next] {
        tree.node_mut(node)
            .unwrap()
            .edit_style(|style| style.height = Length::Px(20.0))
            .unwrap();
    }
    layout_focus_surface(&mut tree, surface);
    let seat = SeatId(1);
    let down = || InputEvent::Navigate {
        seat,
        direction: NavDirection::Down,
        device: ActiveInputDevice::Gamepad,
    };
    assert!(tree.set_focus_for_seat(surface, seat, from));
    assert!(tree.set_focus_in(surface, next));
    tree.set_logical_nav_target(from, NavDirection::Down, Some((surface, "latent".into())));

    for (link, expected) in [(NavTarget::Block, from), (NavTarget::Node(next), next)] {
        assert!(tree.set_focus_for_seat(surface, seat, from));
        tree.set_nav_neighbors(
            from,
            Some(NavNeighbors {
                down: link,
                ..Default::default()
            }),
        );
        assert!(tree.dispatch(surface, down(), Default::default()).consumed);
        assert_eq!(tree.focused_for_seat(seat), Some(expected));
        assert!(tree.pending_logical_focus(surface, seat, surface).is_none());
    }

    tree.set_nav_neighbors(from, None);
    assert!(tree.set_focus_for_seat(surface, seat, from));
    assert!(tree.dispatch(surface, down(), Default::default()).consumed);
    let (request, key) = tree.pending_logical_focus(surface, seat, surface).unwrap();
    assert_eq!(key, "latent");
    assert_eq!(tree.focused_for_seat(seat), Some(from));
    assert!(
        tree.pending_logical_focus(surface, SeatId::PRIMARY, surface)
            .is_none()
    );
    assert!(tree.dispatch(surface, down(), Default::default()).consumed);
    assert_eq!(
        tree.pending_logical_focus(surface, seat, surface),
        Some((request, "latent"))
    );

    let row = focusable(&mut tree, surface);
    tree.set_logical_focus_item(row, surface, "latent".into(), 2);
    layout_focus_surface(&mut tree, surface);
    let occupant = tree.occupant_id(row).unwrap();
    assert!(!tree.complete_logical_focus(surface, SeatId::PRIMARY, request, occupant));
    assert!(tree.complete_logical_focus(surface, seat, request, occupant));
    assert_eq!(tree.focused_for_seat(seat), Some(row));
    assert_eq!(tree.focused(), Some(next));
}

#[test]
fn logical_completion_requires_the_latest_request_and_live_key_binding() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let seat = SeatId::PRIMARY;
    let from = focusable(&mut tree, surface);
    let row = focusable(&mut tree, surface);
    let old = tree.occupant_id(row).unwrap();
    assert!(tree.set_focus_in(surface, from));
    tree.set_logical_focus_item(row, surface, "row".into(), 1);
    let first = tree
        .request_logical_focus(surface, seat, surface, "row".into())
        .unwrap();
    let request = tree
        .request_logical_focus(surface, seat, surface, "row".into())
        .unwrap();
    assert_ne!(request, first);
    layout_focus_surface(&mut tree, surface);
    assert!(!tree.complete_logical_focus(surface, seat, first, old));

    assert!(tree.retire_occupant(row).is_some());
    let current = tree.occupant_id(row).unwrap();
    tree.set_logical_focus_item(row, surface, "different".into(), 1);
    layout_focus_surface(&mut tree, surface);
    assert!(!tree.complete_logical_focus(surface, seat, request, current));
    tree.set_logical_focus_item(row, surface, "row".into(), 1);
    assert!(!tree.complete_logical_focus(surface, seat, request, old));
    assert_eq!(tree.focused(), Some(from));
    assert!(tree.complete_logical_focus(surface, seat, request, current));
}

#[test]
fn logical_reveals_end_with_focus_seat_or_window_lifetime() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let from = focusable(&mut tree, surface);
    let row = focusable(&mut tree, surface);
    let seat = SeatId(1);
    let primary = SeatId::PRIMARY;
    tree.set_logical_focus_item(row, surface, "row".into(), 1);
    layout_focus_surface(&mut tree, surface);
    let occupant = tree.occupant_id(row).unwrap();
    assert!(tree.set_focus_in(surface, from));
    assert!(tree.set_focus_for_seat(surface, seat, from));
    let request = |tree: &mut UiTree, seat| {
        tree.request_logical_focus(surface, seat, surface, "row".into())
            .unwrap()
    };
    let keyboard = request(&mut tree, primary);
    let gamepad = request(&mut tree, seat);

    assert!(tree.set_focus_in(surface, from));
    assert!(!tree.complete_logical_focus(surface, primary, keyboard, occupant));
    assert_eq!(
        tree.pending_logical_focus(surface, seat, surface),
        Some((gamepad, "row"))
    );
    tree.retire_input_seat(seat);
    assert!(tree.set_focus_for_seat(surface, seat, from));
    assert!(!tree.complete_logical_focus(surface, seat, gamepad, occupant));

    let keyboard = request(&mut tree, primary);
    let gamepad = request(&mut tree, seat);
    let _ = tree.dispatch(surface, InputEvent::WindowFocus(false), Default::default());
    assert!(
        tree.pending_logical_focus(surface, primary, surface)
            .is_none()
    );
    let _ = tree.dispatch(surface, InputEvent::WindowFocus(true), Default::default());
    assert_eq!(tree.focused(), Some(from));
    assert_eq!(tree.focused_for_seat(seat), Some(from));
    assert!(!tree.complete_logical_focus(surface, primary, keyboard, occupant));
    assert!(!tree.complete_logical_focus(surface, seat, gamepad, occupant));
}

#[test]
fn tab_crosses_a_popover_in_both_directions_and_wraps_inside_its_modal() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let background = focusable(&mut tree, surface);
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    let opener = focusable(&mut tree, modal);
    let next = focusable(&mut tree, modal);
    let popup = tree.spawn(NodeKind::Box, NodeStyle::default());
    let first = focusable(&mut tree, popup);
    let last = focusable(&mut tree, popup);

    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert!(tree.set_focus_in(surface, opener));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(popup, LayerKind::Popover).with(|layer| layer.anchor = Some(opener)),
    ))
    .unwrap();
    assert!(tree.set_focus_for_seat(surface, SeatId(1), next));
    tree.set_logical_tab_target(
        opener,
        FocusDirection::Forward,
        Some((modal, "latent".into())),
    );

    for (shift, expected) in [
        (false, first),
        (false, last),
        (true, first),
        (true, opener),
        (true, next),
        (false, opener),
        (false, first),
        (false, last),
        (false, next),
        (false, opener),
        (false, first),
    ] {
        assert!(
            tree.dispatch(surface, tab(shift), Default::default())
                .consumed
        );
        assert_eq!(tree.focused(), Some(expected));
        assert!(
            tree.pending_logical_focus(surface, SeatId::PRIMARY, modal)
                .is_none()
        );
        assert_eq!(tree.focused_for_seat(SeatId(1)), Some(next));
        assert!(!tree.can_interact_in(surface, background, Interaction::Focus));
    }
    assert!(tree.close_layer(popup));
    assert_eq!(tree.focused(), Some(opener));
    assert_eq!(tree.focused_for_seat(SeatId(1)), Some(next));
}

#[test]
fn closing_a_modal_restores_each_seat_without_using_a_recycled_return_address() {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let recycled = focusable(&mut tree, surface);
    let stable = focusable(&mut tree, surface);
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    let item = focusable(&mut tree, modal);
    let second = SeatId(1);
    assert!(tree.set_focus_in(surface, recycled));
    assert!(tree.set_focus_for_seat(surface, second, stable));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    assert_eq!(tree.focused(), Some(item));
    assert_eq!(tree.focused_for_seat(second), Some(item));

    assert!(tree.retire_occupant(recycled).is_some());
    assert!(tree.close_layer(modal));
    assert_eq!(tree.focused(), Some(stable));
    assert_eq!(tree.focused_for_seat(second), Some(stable));
}

#[test]
fn recycled_focus_cannot_cross_owners_reselections_or_modal_openings() {
    use fret_core::behaviors::OpenPresentation;
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    let owner = focusable(&mut tree, modal);
    let row = focusable(&mut tree, owner);
    let other = focusable(&mut tree, modal);
    let open = OpenPresentation::surface(surface, Layer::new(modal, LayerKind::Modal));
    tree.open_presentation(open.clone()).unwrap();
    let seat = SeatId::PRIMARY;
    let request = |tree: &mut UiTree, from| {
        assert!(tree.set_focus_in(surface, from));
        let request = tree
            .request_logical_focus(surface, seat, owner, "far".into())
            .unwrap();
        tree.reset_virtual_subtrees([from]);
        tree.retire_occupant(from).unwrap();
        request
    };
    request(&mut tree, other);
    assert!(tree.pending_logical_focus(surface, seat, owner).is_none());
    let first = request(&mut tree, row);
    assert_eq!(
        tree.pending_logical_focus(surface, seat, owner),
        Some((first, "far"))
    );
    assert!(tree.set_focus_in(surface, owner));
    assert!(tree.pending_logical_focus(surface, seat, owner).is_none());
    let second = request(&mut tree, row);
    assert!(tree.close_layer(modal));
    tree.open_presentation(open).unwrap();
    tree.set_logical_focus_item(row, owner, "far".into(), 7420);
    layout_focus_surface(&mut tree, surface);
    let current = tree.occupant_id(row).unwrap();
    assert!(!tree.complete_logical_focus(surface, seat, second, current));
    request(&mut tree, row);
    tree.retire_occupant(owner).unwrap();
    assert!(tree.pending_logical_focus(surface, seat, owner).is_none());
}
