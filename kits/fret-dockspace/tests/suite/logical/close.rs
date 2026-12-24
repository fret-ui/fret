use super::*;

#[test]
fn middle_click_closes_tab_respecting_close_policy_and_draining_effects() {
    use fret_dockspace::dockspace::{CloseOutcome, ClosePolicy, DockEffect, ItemPolicyRule};

    let mut policy = DockPolicy::default();
    policy.item_rules.insert(
        ItemId::const_new::<2>(),
        ItemPolicyRule {
            close: Some(ClosePolicy::Disabled),
            ..Default::default()
        },
    );
    let surface = DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([
                ItemId::const_new::<1>(),
                ItemId::const_new::<2>(),
                ItemId::const_new::<3>(),
            ]),
        ),
    );
    let mut dock = Dockspace::from_layout(DockLayout::new([surface]).unwrap(), policy).unwrap();
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();

    let solved = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
    let strip = solved.strips().values().next().unwrap();
    let [closable, protected, ..] = strip.tabs.as_slice() else {
        panic!("expected a closable and a protected tab");
    };
    let close_bounds = closable.close_bounds().unwrap();
    assert_eq!(closable.trailing_slot_bounds(), Some(close_bounds));
    assert_eq!(
        strip.hit_test(center(close_bounds)),
        Some(TabStripHit::TabClose(closable.key))
    );
    assert_eq!(protected.close_bounds(), None);
    assert_eq!(
        strip.hit_test(center(protected.trailing_slot_bounds().unwrap())),
        Some(TabStripHit::TabBody(protected.key))
    );
    let mut click = |id| {
        let point = tab_center(&solved, id);
        let (route, press) = input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &solved,
                point,
                PointerButton::Middle,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(route, PointerRoute::Dock);
        assert_eq!(press.close_outcome, None);
        assert!(!press.repaint);
        assert!(dock.item_location(id).is_some());
        input
            .pointer_up(
                &mut dock,
                &mut chrome,
                &solved,
                point,
                PointerButton::Middle,
                &DefaultMetrics,
            )
            .unwrap()
    };
    let outcome = click(ItemId::const_new::<2>());
    assert_eq!(outcome.close_outcome, Some(CloseOutcome::Vetoed));
    assert!(!outcome.repaint);
    let outcome = click(ItemId::const_new::<1>());
    assert!(matches!(
        outcome.close_outcome,
        Some(CloseOutcome::Closed { .. })
    ));
    assert!(outcome.repaint);
    assert!(dock.item_location(ItemId::const_new::<1>()).is_none());
    assert!(dock.item_location(ItemId::const_new::<2>()).is_some());
    let leftover: Vec<DockEffect> = dock.drain_effects();
    assert!(
        leftover.is_empty(),
        "middle-click tab close must drain DockEffect outbox, found {leftover:?}"
    );
}

#[test]
fn middle_press_cannot_close_after_a_different_release_leave_or_cancel() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let solved = solve(
        &dock,
        &mut chrome,
        &mut TabTextNodes::new(),
        &mut TextLayoutCache::new(),
        640.0,
    );
    let tab = tab_center(&solved, MAIN);
    let other = tab_center(&solved, ItemId::const_new::<2>());
    let outside = LogicalPoint::new(40.0, 120.0).unwrap();
    for (release, leave, cancel) in [
        (outside, false, false),
        (other, false, false),
        (tab, true, false),
        (tab, false, true),
    ] {
        let (route, pressed) = input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &solved,
                tab,
                PointerButton::Middle,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(route, PointerRoute::Dock);
        assert_eq!(pressed.close_outcome, None);
        input
            .pointer_move(
                &mut dock,
                &mut chrome,
                &solved,
                release,
                DragModifiers::default(),
                DockPress::new(PointerButton::Primary, SeatId::PRIMARY, Duration::ZERO),
                &DefaultMetrics,
            )
            .unwrap();
        if leave {
            input.pointer_leave(SURFACE);
        }
        if cancel {
            assert!(input.cancel(&mut dock, &mut chrome));
        }
        for point in [release, tab] {
            let outcome = input
                .pointer_up(
                    &mut dock,
                    &mut chrome,
                    &solved,
                    point,
                    PointerButton::Middle,
                    &DefaultMetrics,
                )
                .unwrap();
            assert_eq!(outcome.close_outcome, None);
        }
        assert!(dock.item_location(MAIN).is_some());
        assert!(dock.item_location(ItemId::const_new::<2>()).is_some());
    }
}

#[test]
fn middle_button_close_cannot_mix_pointer_ids_or_devices() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let solved = solve(
        &dock,
        &mut chrome,
        &mut TabTextNodes::new(),
        &mut TextLayoutCache::new(),
        640.0,
    );
    let tab = tab_center(&solved, MAIN);
    let chrome_point = center(
        solved
            .strips()
            .values()
            .find_map(|strip| strip.trailing_space.or(strip.overflow_menu))
            .unwrap(),
    );
    assert!(matches!(
        solved.hit_test(chrome_point),
        Some(SurfaceHit::TabStrip {
            hit: TabStripHit::EmptySpace | TabStripHit::OverflowMenu,
            ..
        })
    ));
    for (point, expected) in [
        (chrome_point, PointerRoute::Dock),
        (tab, PointerRoute::Blocked),
    ] {
        assert_eq!(
            input
                .pointer_down(
                    &mut dock,
                    &mut chrome,
                    &solved,
                    point,
                    PointerButton::Middle,
                    CLEAR,
                    &DefaultMetrics
                )
                .unwrap()
                .0,
            expected,
        );
    }
    let release = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &solved,
            tab,
            PointerButton::Middle,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(release.close_outcome, None);
    let edge = DockPointerButton {
        device: InputDeviceId(1),
        pointer: PointerId::Mouse,
        button: PointerButton::Middle,
    };
    let press = |input: &mut DockInputController,
                 dock: &mut Dockspace,
                 chrome: &mut DockChromeState,
                 edge| {
        input
            .pointer_down(dock, chrome, &solved, tab, edge, CLEAR, &DefaultMetrics)
            .unwrap()
            .0
    };
    assert_eq!(
        press(&mut input, &mut dock, &mut chrome, edge),
        PointerRoute::Dock
    );
    for other in [
        DockPointerButton {
            device: InputDeviceId(2),
            ..edge
        },
        DockPointerButton {
            pointer: PointerId::Touch(1),
            ..edge
        },
    ] {
        assert_eq!(
            press(&mut input, &mut dock, &mut chrome, other),
            PointerRoute::Blocked
        );
        input.pointer_leave_for(SURFACE, other.device, other.pointer);
        let release = input
            .pointer_up(&mut dock, &mut chrome, &solved, tab, other, &DefaultMetrics)
            .unwrap();
        assert_eq!(release.close_outcome, None);
        assert!(dock.item_location(MAIN).is_some());
    }
    let release = input
        .pointer_up(&mut dock, &mut chrome, &solved, tab, edge, &DefaultMetrics)
        .unwrap();
    assert!(release.close_outcome.is_some());
    assert!(dock.item_location(MAIN).is_none());
}

#[test]
fn reopening_overflow_cancels_the_previous_close_even_with_identical_bounds() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let initial = solve(&dock, &mut chrome, &mut titles, &mut text, 320.);
    let node = initial.layout().all_tabs().next().unwrap().node;
    let anchor = initial.strip(node).unwrap().overflow_menu.unwrap();
    chrome.open_popup(node, anchor);
    let old = solve(&dock, &mut chrome, &mut titles, &mut text, 320.);
    let close = center(old.popup().unwrap().menu.rows[2].close_bounds().unwrap());
    let press = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &old,
            close,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap()
        .1;
    assert!(press.manipulating);
    assert!(!input.needs_desktop_drag(&dock));
    assert!(chrome.close_popup());
    chrome.open_popup(node, anchor);
    let fresh = solve(&dock, &mut chrome, &mut titles, &mut text, 320.);
    assert_ne!(old.popup_id(), fresh.popup_id());
    assert_eq!(old.geometry_version(), fresh.geometry_version());
    let up = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &fresh,
            close,
            PointerButton::Primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(up.close_outcome.is_none());
    assert!(chrome.has_open_popup());
    let stale = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &old,
            close,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap()
        .1;
    assert!(!stale.manipulating);
}

#[test]
fn overflow_close_uses_the_decorated_row_without_selecting_it() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let target = ItemId::const_new::<3>();
    titles.set_tab_slots(target, 16., 6.);
    let initial = solve(&dock, &mut chrome, &mut titles, &mut text, 320.);
    let node = initial.layout().all_tabs().next().unwrap().node;
    chrome.open_popup(node, initial.strip(node).unwrap().overflow_menu.unwrap());
    let frame = solve(&dock, &mut chrome, &mut titles, &mut text, 320.);
    let popup = frame.popup().unwrap();
    let row = &popup.menu.rows[2];
    assert_eq!(row.key, TabKey::Item(target));
    assert!(row.closable && !row.selected);
    assert_eq!(row.slots.leading.unwrap().layout_bounds.width(), 16.);
    assert_eq!(row.slots.status.unwrap().layout_bounds.width(), 6.);
    let close = center(row.close_bounds().unwrap());
    assert!(
        matches!(frame.hit_test(close), Some(SurfaceHit::PopupClose { key, .. }) if key == row.key)
    );
    for end in [
        row.bounds.center(),
        center(popup.menu.rows[1].close_bounds().unwrap()),
        close,
    ] {
        let (_, press) = input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                close,
                PointerButton::Primary,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        assert!(press.manipulating && press.close_outcome.is_none());
        let up = input
            .pointer_up(
                &mut dock,
                &mut chrome,
                &frame,
                end,
                PointerButton::Primary,
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(up.close_outcome.is_some(), end == close);
        assert_eq!(chrome.has_open_popup(), end != close);
        assert_eq!(dock.item_location(target).is_none(), end == close);
    }
    let after = solve(&dock, &mut chrome, &mut titles, &mut text, 320.);
    assert!(after.placement(MAIN).is_some());
    assert!(after.popup().is_none());
}

#[test]
fn primary_close_requires_release_on_the_same_close_button() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let frame = solve(
        &dock,
        &mut chrome,
        &mut TabTextNodes::new(),
        &mut TextLayoutCache::new(),
        640.0,
    );
    let tabs = &frame.strips().values().next().unwrap().tabs;
    let close = center(tabs[0].close_bounds().unwrap());
    let other = center(tabs[1].close_bounds().unwrap());
    for end in [other, tab_center(&frame, MAIN), close] {
        let (route, press) = input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                close,
                PointerButton::Primary,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(route, PointerRoute::Dock);
        assert_eq!(press.close_outcome, None);
        assert!(dock.item_location(MAIN).is_some());
        input
            .pointer_move(
                &mut dock,
                &mut chrome,
                &frame,
                end,
                DragModifiers::default(),
                DockPress::new(PointerButton::Primary, SeatId::PRIMARY, Duration::ZERO),
                &DefaultMetrics,
            )
            .unwrap();
        let up = input
            .pointer_up(
                &mut dock,
                &mut chrome,
                &frame,
                end,
                PointerButton::Primary,
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(up.close_outcome.is_some(), end == close);
        assert_eq!(dock.item_location(MAIN).is_none(), end == close);
        assert!(!input.has_active_gesture(&dock));
    }
}

#[test]
fn stale_close_cannot_cross_a_reset_or_a_live_pin_change() {
    use fret_dockspace::dockspace::CloseOutcome;
    for reset in [true, false] {
        let mut dock = make_dock([]);
        let mut chrome = DockChromeState::new();
        let mut input = DockInputController::new();
        let frame = solve(
            &dock,
            &mut chrome,
            &mut TabTextNodes::new(),
            &mut TextLayoutCache::new(),
            640.,
        );
        let point = tab_center(&frame, MAIN);
        input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                point,
                PointerButton::Middle,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        let expected = if reset {
            dock.reset_layout(dock.to_layout()).unwrap();
            None
        } else {
            dock.pin_tab(dock.item_location(MAIN).unwrap().node, TabKey::Item(MAIN))
                .unwrap();
            Some(CloseOutcome::Vetoed)
        };
        let release = input
            .pointer_up(
                &mut dock,
                &mut chrome,
                &frame,
                point,
                PointerButton::Middle,
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(release.close_outcome, expected);
        assert!(dock.is_item_open(MAIN));
        assert!(!input.owns_press(PointerButton::Middle));
    }
}

#[test]
fn stale_close_hit_cannot_close_a_removed_tab() {
    for button in [PointerButton::Primary, PointerButton::Middle] {
        let mut dock = make_dock([]);
        let mut chrome = DockChromeState::new();
        let mut input = DockInputController::new();
        let frame = solve(
            &dock,
            &mut chrome,
            &mut TabTextNodes::new(),
            &mut TextLayoutCache::new(),
            640.0,
        );
        let point = center(
            frame.strips().values().next().unwrap().tabs[0]
                .close_bounds()
                .unwrap(),
        );
        input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                point,
                button,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        assert!(dock.remove_item(MAIN).unwrap());
        assert_eq!(
            input
                .pointer_up(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    point,
                    button,
                    &DefaultMetrics
                )
                .unwrap()
                .close_outcome,
            None
        );
        assert!(!input.owns_press(button));
    }
}
