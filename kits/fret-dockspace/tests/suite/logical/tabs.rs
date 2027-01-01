use super::*;

#[test]
fn activated_clipped_tab_is_revealed_with_new_geometry_and_manual_scroll_persists() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let target = ItemId::const_new::<8>();
    let key = TabKey::Item(target);

    let initial = solve(&dock, &mut chrome, &mut titles, &mut text, 500.0);
    let tabs_node = initial.layout().all_tabs().next().unwrap().node;
    let old_strip = initial.strip(tabs_node).unwrap();
    assert!(old_strip.hidden_tabs.contains(&key));
    assert!(initial.placement(MAIN).is_some());
    assert!(initial.placement(target).is_none());

    dock.set_item_visibility(target, true).unwrap();
    assert!(dock.activate_item(target).unwrap());
    let activated = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    let strip = activated.strip(tabs_node).unwrap();
    assert!(strip.scroll_offset > old_strip.max_scroll_offset);
    assert_eq!(strip.scroll_offset, strip.max_scroll_offset);
    let tab = strip.tabs.iter().find(|tab| tab.key == key).unwrap();
    assert!(tab.selected);
    assert_eq!(tab.visible_bounds, tab.full_bounds);
    let tab_center = center(tab.visible_bounds);
    assert_eq!(
        activated
            .tab_at([tab_center.x() as f32, tab_center.y() as f32])
            .unwrap()
            .key(),
        key
    );
    assert!(activated.placement(target).is_some());

    let (route, scroll) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &activated,
            center(strip.scroll_backward.unwrap()),
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Dock);
    assert!(!input.has_active_gesture(&dock));
    assert!(scroll.repaint);
    let scrolled = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    let scrolled_strip = scrolled.strip(tabs_node).unwrap();
    assert!(scrolled_strip.scroll_offset < strip.scroll_offset);
    let tab = scrolled_strip.tabs.iter().find(|tab| tab.key == key);
    assert!(tab.is_none_or(|tab| tab.visible_bounds.width() < tab.full_bounds.width()));
    assert!(scrolled.placement(target).is_some());

    let redrawn = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    assert_eq!(redrawn.strip(tabs_node), Some(scrolled_strip));
    assert!(redrawn.placement(target).is_some());
}

#[test]
fn wheel_deltas_accumulate_and_clamp_against_one_solved_snapshot() {
    let dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let initial = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    let tabs = initial.layout().all_tabs().next().unwrap().node;
    let anchor = initial.strip(tabs).unwrap().overflow_menu.unwrap();
    for popup in [false, true] {
        if popup {
            chrome.open_popup(tabs, anchor);
        }
        let geometry = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
        let (bounds, limit) = if let Some(popup) = geometry.popup() {
            (popup.menu().viewport, popup.menu().max_scroll_offset)
        } else {
            let strip = geometry.strip(tabs).unwrap();
            (strip.viewport, strip.max_scroll_offset)
        };
        assert!(limit > 20.0);
        let offset = |surface: &SolvedSurface| {
            surface.popup().map_or_else(
                || surface.strip(tabs).unwrap().scroll_offset,
                |popup| popup.menu().scroll_offset,
            )
        };
        assert_eq!(offset(&geometry), 0.0);
        for delta in [6.0, 9.0, -4.0] {
            assert_eq!(
                input.pointer_scroll(&mut chrome, &geometry, center(bounds), [0.0, delta], CLEAR),
                (PointerRoute::Dock, true),
            );
        }
        assert_eq!(
            offset(&solve(&dock, &mut chrome, &mut titles, &mut text, 320.0)),
            11.0
        );
        for (delta, changed, expected) in [
            (1000.0, true, limit),
            (1000.0, false, limit),
            (-4.0, true, limit - 4.0),
            (-1000.0, true, 0.0),
            (-1000.0, false, 0.0),
        ] {
            let actual =
                input.pointer_scroll(&mut chrome, &geometry, center(bounds), [0.0, delta], CLEAR);
            assert_eq!(actual, (PointerRoute::Dock, changed));
            assert_eq!(
                offset(&solve(&dock, &mut chrome, &mut titles, &mut text, 320.0)),
                expected,
            );
        }
        for _ in 0..2048 {
            assert_eq!(
                input.pointer_scroll(
                    &mut chrome,
                    &geometry,
                    center(bounds),
                    [0.0, 1.0 / 1024.0],
                    CLEAR
                ),
                (PointerRoute::Dock, true),
            );
        }
        assert_eq!(
            offset(&solve(&dock, &mut chrome, &mut titles, &mut text, 320.0)),
            2.0
        );
    }
}

#[test]
fn tab_drag_shows_overlay_and_cancel_restores_layout() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let initial = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
    let tab = initial
        .tabs()
        .iter()
        .find(|t| t.item() == Some(MAIN))
        .copied()
        .unwrap();
    let start = LogicalPoint::new(
        f64::from(tab.bounds().x + 12.0),
        f64::from(tab.bounds().y + tab.bounds().height * 0.5),
    )
    .unwrap();
    let (route, _) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &initial,
            start,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Dock);

    let (route, outcome) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &initial,
            start,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Blocked);
    assert!(!outcome.manipulating);

    let moved = LogicalPoint::new(320.0, 180.0).unwrap();
    let move_out = input
        .pointer_move(
            &mut dock,
            &mut chrome,
            &initial,
            moved,
            DragModifiers::default(),
            DockPress::new(
                PointerButton::Primary,
                SeatId::PRIMARY,
                Duration::from_millis(50),
            ),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(move_out.repaint);
    assert!(dock.is_dragging());

    let dragging = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
    assert!(dragging.layout().overlay.is_some());

    assert!(input.cancel(&mut dock, &mut chrome));
    assert!(!dock.is_dragging());
    let settled = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
    assert!(settled.layout().overlay.is_none());
    assert!(settled.layout().contained.is_empty());
}

#[test]
fn tab_drag_uses_release_position_instead_of_the_last_motion_candidate() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let solved = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
    let sibling = ItemId::const_new::<2>();
    let source = tab_center(&solved, MAIN);
    let target = solved
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(sibling))
        .unwrap();
    let target = LogicalPoint::new(
        f64::from(target.bounds().x + target.bounds().width * 0.75),
        f64::from(target.bounds().y + target.bounds().height * 0.5),
    )
    .unwrap();
    input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &solved,
            source,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    input
        .pointer_move(
            &mut dock,
            &mut chrome,
            &solved,
            LogicalPoint::new(8.0, 140.0).unwrap(),
            DragModifiers::default(),
            DockPress::new(
                PointerButton::Primary,
                SeatId::PRIMARY,
                Duration::from_millis(50),
            ),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(dock.is_dragging());
    let result = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &solved,
            target,
            PointerButton::Primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(result.repaint);
    let actual = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
    let first = actual
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(MAIN))
        .unwrap();
    let second = actual
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(sibling))
        .unwrap();
    assert_eq!(first.tabs_node(), second.tabs_node());
    assert!(first.bounds().x > second.bounds().x);
}

#[test]
fn secondary_click_on_popup_backdrop_dismisses_overflow_popup() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    for id in 1..=8 {
        titles.set_title(ItemId::try_new(id).unwrap(), format!("Long Tab Title {id}"));
    }

    let initial = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    let menu_btn = initial
        .strips()
        .values()
        .find_map(|s| s.overflow_menu)
        .unwrap();
    let _ = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &initial,
            center(menu_btn),
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    let with_popup = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    assert!(with_popup.popup().is_some());
    let tab = initial
        .tabs()
        .iter()
        .find(|tab| tab.item().is_some() && !tab.selected())
        .unwrap();
    let point = [
        tab.bounds().x + tab.bounds().width * 0.5,
        tab.bounds().y + tab.bounds().height * 0.5,
    ];
    let dwell = Duration::from_millis(180);
    let mut spring = TabSpringLoad::new(dwell);
    assert_eq!(spring.update(&initial, true, Some(point), dwell / 2), None);
    assert_eq!(spring.update(&with_popup, true, Some(point), dwell), None);
    assert_eq!(spring.update(&initial, true, Some(point), dwell / 2), None);
    assert_eq!(
        spring.update(&initial, true, Some(point), dwell / 2),
        tab.item()
    );

    let outside = LogicalPoint::new(20.0, 260.0).unwrap();
    let (route, outcome) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &with_popup,
            outside,
            PointerButton::Secondary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Blocked);
    assert!(outcome.repaint);
    assert!(!chrome.has_open_popup());
}

#[test]
fn touch_slop_and_escape_cancel_an_active_tab_drag() {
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
    let start = tab_center(&frame, MAIN);
    let edge = DockPointerButton::new(
        Default::default(),
        PointerId::Touch(7),
        PointerButton::Primary,
    );
    input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &frame,
            start,
            edge,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    for distance in [5.0, 12.0] {
        let point = LogicalPoint::new(start.x(), start.y() + distance).unwrap();
        input
            .pointer_move(
                &mut dock,
                &mut chrome,
                &frame,
                point,
                DragModifiers::default(),
                DockPress::new(edge, SeatId::PRIMARY, Duration::ZERO),
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(dock.is_dragging(), distance > 8.0);
    }
    assert!(
        input
            .handle_key(
                &mut dock,
                &mut chrome,
                &frame,
                SeatId::PRIMARY,
                &KeyCode::Escape
            )
            .unwrap()
            .unwrap()
            .repaint
    );
    assert!(!input.has_active_gesture(&dock));
}

#[test]
fn overflow_arrows_preview_enter_selects_and_escape_dismisses() {
    let mut dock = make_dock([]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let frame = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    let (&tabs, strip) = frame.strips().iter().next().unwrap();
    for key in [KeyCode::Escape, KeyCode::Enter] {
        chrome.open_popup(tabs, strip.header_bounds);
        let popup = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
        for (edge, expected) in [(KeyCode::End, 8), (KeyCode::Home, 1)] {
            assert!(
                input
                    .handle_key(&mut dock, &mut chrome, &popup, SeatId::PRIMARY, &edge)
                    .unwrap()
                    .is_some()
            );
            assert_eq!(
                chrome.popup_cursor(),
                Some(TabKey::Item(ItemId::try_new(expected).unwrap()))
            );
        }
        for direction in [NavDirection::Up, NavDirection::Down, NavDirection::Down] {
            assert!(
                input
                    .handle_key(
                        &mut dock,
                        &mut chrome,
                        &popup,
                        SeatId::PRIMARY,
                        &KeyCode::Arrow(direction)
                    )
                    .unwrap()
                    .is_some()
            );
        }
        let second = ItemId::const_new::<2>();
        assert_eq!(chrome.popup_cursor(), Some(TabKey::Item(second)));
        let outcome = input
            .handle_key(&mut dock, &mut chrome, &popup, SeatId::PRIMARY, &key)
            .unwrap()
            .unwrap();
        assert_eq!(
            outcome.focus_item,
            (key == KeyCode::Enter).then_some(second)
        );
        assert!(!chrome.has_open_popup());
    }
}
