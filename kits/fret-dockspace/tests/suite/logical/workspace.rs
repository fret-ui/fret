use super::*;

#[test]
fn dock_08_slots_preserve_dirty_cues_and_clipped_scroll_geometry() {
    use fret_dockspace::{TabStripConfigPatch, reveal_scroll_offset};
    let dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([MAIN])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut text = TextLayoutCache::new();
    let mut titles = TabTextNodes::new();
    titles.set_title(MAIN, "Assets");
    assert!(titles.set_tab_slots(MAIN, 16., 6.));
    assert!(!titles.set_tab_slots(MAIN, 16., 6.));
    let style = TextStyle::default();
    let mut measurer = TabLabelMeasurer::new(
        &mut text,
        &mut titles,
        style.resolve(Direction::Ltr, None, 13.),
        1.,
    );
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for width in [32., 48., 64., 160.] {
            let mut chrome = DockChromeState::new();
            chrome.strip_config.apply_patch(&TabStripConfigPatch {
                min_tab_width: Some(width),
                max_tab_width: Some(width),
                leading_slot_spacing: Some(4.),
                status_slot_spacing: Some(5.),
                ..Default::default()
            });
            let frame = chrome
                .solve(
                    &dock,
                    SURFACE,
                    LogicalRect::new(5., 8., width, 140.).unwrap(),
                    direction,
                    &DefaultMetrics,
                    &mut measurer,
                )
                .unwrap();
            let tab = &frame.strips().values().next().unwrap().tabs[0];
            assert_eq!(tab.slots.leading.is_some(), width >= 64.);
            assert_eq!(tab.slots.status.is_some(), width >= 48.);
            let slots = [
                tab.slots.leading,
                Some(tab.slots.text),
                tab.slots.status,
                tab.slots.trailing,
            ];
            let mut previous: Option<LogicalRect> = None;
            for slot in slots.into_iter().flatten().filter_map(|s| s.visible_bounds) {
                if let Some(prev) = previous {
                    assert!(prev.intersect(slot).is_none());
                    assert_eq!(prev.x() < slot.x(), direction == LayoutDirection::Ltr);
                }
                previous = Some(slot);
            }
            if width == 160. {
                assert_eq!(tab.text_layout_bounds().width(), 91.);
                assert_eq!(tab.slots.status.unwrap().layout_bounds.width(), 6.);
            }
        }
    }
    assert_eq!(reveal_scroll_offset(20., 80., 30., 45., 90.), 45.);
    assert_eq!(reveal_scroll_offset(60., 20., 30., 0., 90.), 50.);
}

#[test]
fn dock_08_collapsed_edges_separate_expand_and_release_to_toggle() {
    use fret_dockspace::{
        EdgeStripHit,
        dockspace::{DockSide, EdgeDockMode, EdgeDockSpec},
    };
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for side in [
            DockSide::Top,
            DockSide::Bottom,
            DockSide::Left,
            DockSide::Right,
        ] {
            let edge = EdgeDockSpec::new(
                side,
                DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([FLOAT])),
                160.,
            )
            .with_open(false)
            .with_collapsed_strip(28.);
            let surface = DockSurface::new(
                SURFACE,
                DockRoot::new(RootId::const_new::<1>(), DockNode::tabs([MAIN])),
            )
            .with_edge_dock(edge);
            let mut dock =
                Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default())
                    .unwrap();
            let mut chrome = DockChromeState::new();
            let mut input = DockInputController::new();
            let mut text = TextLayoutCache::new();
            let mut titles = TabTextNodes::new();
            let style = TextStyle::default();
            let mut measurer = TabLabelMeasurer::new(
                &mut text,
                &mut titles,
                style.resolve(Direction::Ltr, None, 13.),
                1.,
            );
            let horizontal = matches!(side, DockSide::Top | DockSide::Bottom);
            for expected in [EdgeDockMode::Island, EdgeDockMode::Docked] {
                let frame = chrome
                    .solve(
                        &dock,
                        SURFACE,
                        LogicalRect::new(0., 0., 360., 300.).unwrap(),
                        direction,
                        &DefaultMetrics,
                        &mut measurer,
                    )
                    .unwrap();
                let strip = frame.edge_strip(side).unwrap();
                let toggle = strip.mode_bounds.unwrap().center();
                let expand = strip.expand_bounds.center();
                assert_eq!(strip.hit_test(toggle), Some(EdgeStripHit::ModeToggle));
                assert_eq!(strip.hit_test(expand), Some(EdgeStripHit::Expand));
                assert_eq!(
                    frame.hit_test(toggle),
                    Some(SurfaceHit::EdgeDockMode { side })
                );
                assert_eq!(
                    frame.hit_test(expand),
                    Some(SurfaceHit::EdgeDockStrip {
                        side,
                        auto_collapsed: false
                    })
                );
                if horizontal {
                    assert_eq!(toggle.x() > expand.x(), direction == LayoutDirection::Ltr);
                } else {
                    assert!(toggle.y() > expand.y());
                }
                for release in [expand, toggle] {
                    let (_, press) = input
                        .pointer_down(
                            &mut dock,
                            &mut chrome,
                            &frame,
                            toggle,
                            PointerButton::Primary,
                            CLEAR,
                            &DefaultMetrics,
                        )
                        .unwrap();
                    assert!(press.manipulating);
                    let outcome = input
                        .pointer_up(
                            &mut dock,
                            &mut chrome,
                            &frame,
                            release,
                            PointerButton::Primary,
                            &DefaultMetrics,
                        )
                        .unwrap();
                    assert_eq!(outcome.repaint, release == toggle);
                }
                assert_eq!(dock.edge_dock_mode(SURFACE, side), Some(expected));
            }
            let (w, h) = if horizontal { (15., 180.) } else { (180., 15.) };
            let frame = chrome
                .solve(
                    &dock,
                    SURFACE,
                    LogicalRect::new(0., 0., w, h).unwrap(),
                    direction,
                    &DefaultMetrics,
                    &mut measurer,
                )
                .unwrap();
            let strip = frame.edge_strip(side).unwrap();
            assert!(strip.mode_bounds.is_none());
            let point = strip.bounds.center();
            let (_, outcome) = input
                .pointer_down(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    point,
                    PointerButton::Primary,
                    CLEAR,
                    &DefaultMetrics,
                )
                .unwrap();
            assert!(outcome.repaint);
            assert_eq!(
                dock.edge_dock_mode(SURFACE, side),
                Some(EdgeDockMode::Docked)
            );
        }
    }
}

#[test]
fn edge_mode_blocks_tab_tear_off_and_foreign_keyboard_resize_commit() {
    use fret_dockspace::dockspace::{DockSide, DragHoverState, EdgeDockSpec};
    let side = DockSide::Right;
    let split = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::tabs([MAIN, ItemId::const_new::<2>()]), 0.5),
            (DockNode::pane(FRONT), 0.5),
        ],
    )
    .unwrap();
    let edge = EdgeDockSpec::new(
        side,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([FLOAT])),
        160.,
    )
    .with_open(false)
    .with_collapsed_strip(28.);
    let surface = DockSurface::new(SURFACE, DockRoot::new(RootId::const_new::<1>(), split))
        .with_edge_dock(edge);
    let mut dock =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let frame = solve(
        &dock,
        &mut chrome,
        &mut TabTextNodes::new(),
        &mut TextLayoutCache::new(),
        720.,
    );
    let toggle = frame
        .edge_strip(side)
        .unwrap()
        .mode_bounds
        .unwrap()
        .center();
    let before = dock.to_layout();
    let primary = PointerButton::Primary;
    input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &frame,
            tab_center(&frame, MAIN),
            primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    let moved = input
        .pointer_move(
            &mut dock,
            &mut chrome,
            &frame,
            toggle,
            DragModifiers::default(),
            Duration::from_millis(25),
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(moved.drag_hover, Some(DragHoverState::OwnChrome));
    input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &frame,
            toggle,
            primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(dock.to_layout(), before);

    for key in [KeyCode::Function(6), KeyCode::Arrow(NavDirection::Right)] {
        assert!(
            input
                .handle_key(&mut dock, &mut chrome, &frame, SeatId::PRIMARY, &key)
                .unwrap()
                .is_some()
        );
    }
    let other = DockPress::new(primary, SeatId(2), Duration::ZERO);
    let (route, _) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &frame,
            toggle,
            other,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Blocked);
    input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &frame,
            toggle,
            other,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(input.focused_splitter().is_some() && dock.is_resizing());
    input
        .handle_key(
            &mut dock,
            &mut chrome,
            &frame,
            SeatId::PRIMARY,
            &KeyCode::Escape,
        )
        .unwrap();
    assert_eq!(dock.to_layout(), before);
}

#[test]
fn dock_08_bare_title_budgets_actions_before_laying_out_content() {
    use fret_dockspace::{
        FloatingTitleTarget,
        dockspace_chrome::{HeaderActionId as Id, HeaderActionSlot as Slot},
    };
    let id = FloatingId::const_new::<1>();
    let mut dock = make_dock([FloatingSpec::new(
        id,
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(FLOAT)),
        LogicalRect::new(70., 55., 154., 130.).unwrap(),
    )]);
    let group = dock.item_location(FLOAT).unwrap().node;
    let mut chrome = DockChromeState::new();
    chrome.set_header_actions(
        group,
        &[Slot::new(Id::Pin, 100., 1)],
        &[Slot::new(Id::Close, 32., 9)],
    );
    let mut titles = TabTextNodes::new();
    titles.set_tab_slots(FLOAT, 16., 6.);
    let frame = solve(
        &dock,
        &mut chrome,
        &mut titles,
        &mut TextLayoutCache::new(),
        440.,
    );
    assert_eq!(
        frame.layout().contained[0].title_target(),
        Some(FloatingTitleTarget::Pane(FLOAT))
    );
    let title = frame.floating_header(id).unwrap();
    assert_eq!(title.header().hidden_actions, [Id::Pin]);
    let slots = title.slots();
    assert!(slots.leading.is_some() && slots.text.is_visible() && slots.status.is_some());
    let button = title.header().action_bounds(Id::Close).unwrap();
    assert!(button.intersect(slots.text.layout_bounds).is_none());
    let mut input = DockInputController::new();
    input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &frame,
            button.center(),
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    let out = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &frame,
            button.center(),
            PointerButton::Primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(out.header_action, Some((group, Id::Close)));
}

#[test]
fn dock_08_popup_clamps_on_both_reading_edges_and_reveals_the_last_row() {
    use fret_dockspace::{PopupPlacementRequest, solve_popup_placement};
    let dock = make_dock([]);
    let plane = LogicalRect::new(15., 10., 170., 112.).unwrap();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut chrome = DockChromeState::new();
        let mut text = TextLayoutCache::new();
        let mut titles = TabTextNodes::new();
        let style = TextStyle::default();
        let mut measurer = TabLabelMeasurer::new(
            &mut text,
            &mut titles,
            style.resolve(Direction::Ltr, None, 13.),
            1.,
        );
        let frame = chrome
            .solve(
                &dock,
                SURFACE,
                plane,
                direction,
                &DefaultMetrics,
                &mut measurer,
            )
            .unwrap();
        let (&node, strip) = frame.strips().first_key_value().unwrap();
        let anchor = strip.overflow_menu.unwrap();
        chrome.open_popup(node, anchor);
        let frame = chrome
            .solve(
                &dock,
                SURFACE,
                plane,
                direction,
                &DefaultMetrics,
                &mut measurer,
            )
            .unwrap();
        let menu = frame.popup().unwrap().menu();
        let mut request = PopupPlacementRequest::new(anchor, plane, 26. * 8.);
        request.direction = direction;
        request.max_height = 120.;
        request.min_row_height = 26.;
        let expected = solve_popup_placement(request);
        assert_eq!(menu.bounds, expected.bounds);
        assert_eq!(menu.viewport, expected.viewport);
        assert_eq!(plane.intersect(menu.bounds), Some(menu.bounds));
        assert_eq!(
            menu.ensure_row_visible(menu.rows.last().unwrap().key),
            menu.max_scroll_offset
        );
    }
}

#[test]
fn dock_08_restricted_auto_collapse_preserves_open_intent() {
    use fret_dockspace::dockspace::{DockSide, EdgeDockSpec};
    let side = DockSide::Left;
    let mut edge = EdgeDockSpec::new(
        side,
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(FLOAT)),
        160.,
    )
    .with_collapsed_strip(28.)
    .with_auto_collapse_below_main_min(true);
    edge.allow_mode_change = false;
    let surface = DockSurface::new(
        SURFACE,
        DockRoot::new(RootId::const_new::<1>(), DockNode::tabs([MAIN])),
    )
    .with_edge_dock(edge);
    let mut dock =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut chrome = DockChromeState::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    // At the main pane minimum there is no strip, even though a drawer exists.
    let minimum = dock.config().minimum_pane_size.width();
    let empty = solve(&dock, &mut chrome, &mut titles, &mut text, minimum);
    assert!(empty.edge_strip(side).is_none());
    let frame = solve(&dock, &mut chrome, &mut titles, &mut text, minimum + 28.);
    let strip = frame.edge_strip(side).unwrap();
    assert_eq!(strip.mode_bounds, None);
    assert_eq!(strip.expand_bounds, strip.bounds);
    let point = strip.expand_bounds.center();
    assert_eq!(
        frame.hit_test(point),
        Some(SurfaceHit::EdgeDockStrip {
            side,
            auto_collapsed: true
        })
    );
    DockInputController::new()
        .pointer_down(
            &mut dock,
            &mut chrome,
            &frame,
            point,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        solve(&dock, &mut chrome, &mut titles, &mut text, 640.)
            .layout()
            .edge_docks[0]
            .open
    );
}

#[test]
fn workspace_persistence_tracks_placement_but_skips_zoom_and_equivalent_rebuilds() {
    use fret_dockspace::dockspace::{DragSource, PhysicalRect, ViewportPlacement, ZoomTarget};
    let mut dock = make_dock([]);
    let saved = dock.durable_version();
    dock.zoom(SURFACE, ZoomTarget::Item(MAIN)).unwrap();
    assert_eq!(dock.durable_version(), saved);
    assert!(dock.unzoom(SURFACE).unwrap());
    dock.reset_layout(dock.to_layout()).unwrap();
    assert_eq!(dock.durable_version(), saved);
    dock.policy_mut().allow_multiview = true;
    let source = DragSource::Tab {
        tabs: dock.item_location(MAIN).unwrap().node,
        key: TabKey::Item(MAIN),
    };
    let pop = dock.pop_out(source, None, None).unwrap();
    let before = dock.revision();
    dock.record_viewport_placement(
        pop,
        ViewportPlacement::physical(PhysicalRect::new(20., 50., 720., 520.).unwrap()),
    )
    .unwrap();
    assert_eq!(dock.durable_version(), before.durable + 1);
    assert_eq!(dock.version(), before.version);
}
