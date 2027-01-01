use super::*;

#[test]
fn contained_panes_and_overflow_popup_paint_in_back_to_front_order_and_occlude_hits() {
    let fl_id = FloatingId::const_new::<1>();
    let mut dock = make_dock([FloatingSpec::new(
        fl_id,
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(FLOAT)),
        LogicalRect::new(70.0, 65.0, 200.0, 160.0).unwrap(),
    )]);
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
        .expect("narrow tab bar should expose overflow menu button");
    let (route, outcome) = input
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
    assert_eq!(route, PointerRoute::Dock);
    assert!(outcome.repaint);

    let with_popup = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    assert!(with_popup.popup().is_some());

    // Paint order: main tabs -> main pane -> floating frame -> floating pane -> popup last.
    let mut recorder = Recorder::default();
    paint_surface(&with_popup, &mut recorder).unwrap();
    assert_eq!(
        recorder.0,
        vec![
            PaintOp::Tabs,
            PaintOp::Pane(MAIN),
            PaintOp::Floating(fl_id),
            PaintOp::Pane(FLOAT),
            PaintOp::Popup,
        ]
    );

    // While popup is open, clicking backdrop blocks pane hits and dismisses popup.
    let float_pane = with_popup.placement(FLOAT).unwrap();
    let outside_popup = LogicalPoint::new(
        f64::from(float_pane.layout_bounds().x + 12.0),
        f64::from(float_pane.layout_bounds().y + float_pane.layout_bounds().height - 12.0),
    )
    .unwrap();
    assert!(with_popup.pane_hit(outside_popup).is_none());
    let (route, outcome) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &with_popup,
            outside_popup,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Blocked);
    assert!(outcome.repaint);
    assert!(!chrome.has_open_popup());
}

#[test]
fn floating_tabs_hide_their_strip_and_dismiss_its_popup_for_one_visible_tab() {
    let floating = FloatingId::const_new::<1>();
    let mut dock = make_dock([FloatingSpec::new(
        floating,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([FLOAT, FRONT])),
        LogicalRect::new(70.0, 65.0, 150.0, 160.0).unwrap(),
    )]);
    let mut chrome = DockChromeState::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let initial = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    let tabs = initial.layout().contained[0].tree.tabs[0].node;
    let strip = initial.strip(tabs).unwrap();
    let slot = initial.tab_drop_slot_at(center(strip.viewport)).unwrap();
    assert_eq!(slot.tabs_node, tabs);
    chrome.open_popup(tabs, strip.header_bounds);
    assert!(
        solve(&dock, &mut chrome, &mut titles, &mut text, 320.0)
            .popup()
            .is_some()
    );

    assert!(dock.set_item_visibility(FRONT, false).unwrap());
    let single = solve(&dock, &mut chrome, &mut titles, &mut text, 320.0);
    let frame = &single.layout().contained[0];
    assert_eq!(frame.tree.tabs[0].header_bounds, None);
    assert_eq!(
        frame.title_target(),
        Some(fret_dockspace::FloatingTitleTarget::Tab {
            tabs,
            key: TabKey::Item(FLOAT)
        })
    );
    assert_eq!(
        single.floating_header(floating).unwrap().member().item,
        Some(FLOAT)
    );
    assert!(single.strip(tabs).is_none());
    assert!(single.popup().is_none());
    assert!(!chrome.has_open_popup());
    assert_eq!(single.tab_drop_slot_at(center(strip.viewport)), None);
    assert_eq!(
        single.hit_test(center(frame.title_bounds)),
        Some(SurfaceHit::FloatingTitle { floating })
    );
    assert_eq!(
        single
            .pane_hit(center(frame.content_bounds))
            .unwrap()
            .0
            .item(),
        FLOAT
    );
}

#[test]
fn clicking_background_contained_pane_raises_its_frame_while_delivering_the_press() {
    let back_id = FloatingId::const_new::<1>();
    let front_id = FloatingId::const_new::<2>();
    let mut dock = make_dock([
        FloatingSpec::new(
            back_id,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(FLOAT)),
            LogicalRect::new(40.0, 60.0, 220.0, 160.0).unwrap(),
        ),
        FloatingSpec::new(
            front_id,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(FRONT)),
            LogicalRect::new(150.0, 90.0, 200.0, 150.0).unwrap(),
        ),
    ]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();

    let solved = solve(&dock, &mut chrome, &mut titles, &mut text, 500.0);
    assert_eq!(solved.background_floating_for(FLOAT), Some(back_id));
    assert_eq!(solved.background_floating_for(FRONT), None);

    let exposed_back = LogicalPoint::new(60.0, 120.0).unwrap();
    let (route, outcome) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &solved,
            exposed_back,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(matches!(
        route,
        PointerRoute::Pane {
            item,
            raise_floating: Some(fid),
            ..
        } if item == FLOAT && fid == back_id
    ));
    assert!(outcome.repaint);

    let after = solve(&dock, &mut chrome, &mut titles, &mut text, 500.0);
    assert_eq!(after.background_floating_for(FLOAT), None);
    assert_eq!(after.background_floating_for(FRONT), Some(front_id));
}

#[test]
fn clicking_background_floating_title_focuses_its_selected_tab_without_dragging() {
    let back_id = FloatingId::const_new::<1>();
    let front_id = FloatingId::const_new::<2>();
    let inactive_tab = ItemId::const_new::<22>();
    let bounds = LogicalRect::new(40.0, 60.0, 220.0, 160.0).unwrap();
    let mut dock = make_dock([
        FloatingSpec::new(
            back_id,
            DockRoot::new(
                RootId::const_new::<2>(),
                DockNode::tabs([inactive_tab, FLOAT]).with_selected(1),
            ),
            bounds,
        ),
        FloatingSpec::new(
            front_id,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(FRONT)),
            LogicalRect::new(150.0, 90.0, 200.0, 150.0).unwrap(),
        ),
    ]);
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let solved = solve(&dock, &mut chrome, &mut titles, &mut text, 500.0);
    assert_eq!(solved.background_floating_for(FLOAT), Some(back_id));
    let title = center(solved.layout().contained[0].title_bounds);

    let (route, down) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &solved,
            title,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Dock);
    assert!(down.repaint && down.manipulating);
    assert!(input.has_active_gesture(&dock));
    assert!(!dock.has_active_gesture());
    let up = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &solved,
            title,
            PointerButton::Primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(down.focus_item, Some(FLOAT));
    assert_eq!(up.focus_item, None);
    assert!(!input.has_active_gesture(&dock));
    assert_eq!(dock.contained_floatings(SURFACE), [front_id, back_id]);
    assert_eq!(dock.floating_bounds(SURFACE, back_id), Some(bounds));
    let front = solve(&dock, &mut chrome, &mut titles, &mut text, 500.0);
    let (_, down) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &front,
            title,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(down.focus_item, Some(FLOAT));
    assert!(down.repaint);
}

#[test]
fn removed_floating_drag_failure_clears_active_button() {
    use fret_dockspace::dockspace::CloseScope;

    let fl_id = FloatingId::const_new::<1>();
    let surface = DockSurface::new(
        SURFACE,
        DockRoot::new(RootId::const_new::<1>(), DockNode::pane(MAIN)),
    )
    .with_floating(FloatingSpec::new(
        fl_id,
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(FLOAT)),
        LogicalRect::new(40.0, 50.0, 200.0, 140.0).unwrap(),
    ));
    let mut dock =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();

    let solved = solve(&dock, &mut chrome, &mut titles, &mut text, 500.0);
    let title_center = center(solved.layout().contained[0].title_bounds);
    let (route, _) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &solved,
            title_center,
            PointerButton::Primary,
            CLEAR,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Dock);
    assert!(input.has_active_gesture(&dock));

    // Close the floating pane before drag threshold is crossed so both begin_drag and
    // begin_floating_move fail; active_button must be cleared cleanly.
    let _ = dock.request_close(CloseScope::Item(FLOAT)).unwrap();
    let moved = LogicalPoint::new(title_center.x() + 20.0, title_center.y() + 20.0).unwrap();
    let _ = input
        .pointer_move(
            &mut dock,
            &mut chrome,
            &solved,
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
    assert!(!input.has_active_gesture(&dock));
    let up = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &solved,
            moved,
            PointerButton::Primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(!up.repaint);
}

#[test]
fn spacing_and_island_layers_follow_engine_paint_and_hit_order() {
    use fret_dockspace::{
        WorkspaceManager,
        dockspace::{
            DockEvent, DockSide, EdgeDockMode, EdgeDockSpec, EdgeInsets, LayoutConfig,
            SurfaceHitOwner,
        },
    };
    let split = DockNode::split(
        Axis::Horizontal,
        [(DockNode::pane(MAIN), 1.), (DockNode::pane(FLOAT), 1.)],
    )
    .unwrap();
    let root = RootId::const_new::<2>();
    let side = DockSide::Left;
    let surface =
        DockSurface::new(SURFACE, DockRoot::new(RootId::const_new::<1>(), split)).with_edge_dock(
            EdgeDockSpec::new(side, DockRoot::new(root, DockNode::pane(FRONT)), 160.),
        );
    let mut dock =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    assert_eq!(dock.config(), &LayoutConfig::docked());
    let frame = |dock: &Dockspace| {
        solve(
            dock,
            &mut DockChromeState::new(),
            &mut TabTextNodes::new(),
            &mut TextLayoutCache::new(),
            800.,
        )
    };
    let original = frame(&dock);
    let config = LayoutConfig {
        surface_padding: EdgeInsets::uniform(10.),
        pane_gap: 14.,
        edge_dock_gap: 6.,
        island_inset: EdgeInsets::uniform(12.),
        ..LayoutConfig::island()
    };
    assert!(WorkspaceManager::set_layout_config(&mut dock, config.clone()).unwrap());
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.] {
        let mut invalid = config.clone();
        invalid.tabs_chrome.left = bad;
        assert!(WorkspaceManager::set_layout_config(&mut dock, invalid).is_err());
        let mut invalid = config.clone();
        invalid.island_inset.bottom = bad;
        assert!(WorkspaceManager::set_layout_config(&mut dock, invalid).is_err());
        let mut invalid = config.clone();
        invalid.guide_hysteresis = bad;
        assert!(WorkspaceManager::set_layout_config(&mut dock, invalid).is_err());
        assert_eq!(dock.config(), &config);
    }
    assert!(!original.matches(&dock));
    assert!(!WorkspaceManager::set_layout_config(&mut dock, config).unwrap());
    let reserved = frame(&dock);
    assert_eq!(
        reserved.layout().padded_bounds,
        LogicalRect::new(10., 10., 780., 280.).unwrap()
    );
    assert_eq!(reserved.layout().main_bounds.x(), 176.);
    let split = reserved.layout().all_splitters().next().unwrap();
    assert_eq!(split.after_bounds.x() - split.before_bounds.max().x(), 14.);
    assert!(
        reserved
            .hit_test(LogicalPoint::new(4., 100.).unwrap())
            .is_none()
    );
    assert!(
        WorkspaceManager::set_edge_dock_mode(&mut dock, SURFACE, side, EdgeDockMode::Island)
            .unwrap()
    );
    assert!(
        dock.drain_events()
            .contains(&DockEvent::EdgeDockModeChanged {
                surface: SURFACE,
                side,
                mode: EdgeDockMode::Island
            })
    );
    let island = frame(&dock);
    let layout = island.layout();
    assert_eq!(layout.main_bounds, layout.padded_bounds);
    let edge = &layout.edge_docks[0];
    assert_eq!(edge.mode, EdgeDockMode::Island);
    assert_eq!(edge.bounds.x(), 22.);
    let handle = LogicalPoint::new(edge.bounds.max().x() + 1., edge.bounds.center().y()).unwrap();
    assert_eq!(
        island.hit_test(handle),
        Some(SurfaceHit::EdgeDockResize { side })
    );
    let point = edge.bounds.center();
    assert_eq!(
        layout.topmost_hit_owner(point),
        Some(SurfaceHitOwner::IslandEdge(root))
    );
    assert_eq!(island.pane_hit(point).unwrap().0.item(), FRONT);
    assert_eq!(island.panes().last().unwrap().item(), FRONT);
    let mut recorder = Recorder::default();
    paint_surface(&island, &mut recorder).unwrap();
    assert_eq!(
        recorder.0,
        [
            PaintOp::Pane(MAIN),
            PaintOp::Pane(FLOAT),
            PaintOp::Pane(FRONT)
        ]
    );

    use fret_dockspace::dockspace::EdgeDockPolicy;
    let mut locked = dock.to_layout();
    let mut policy = EdgeDockPolicy::default_for(side);
    policy.forced_mode = Some(EdgeDockMode::Docked);
    assert!(
        locked
            .apply_edge_dock_policy(SURFACE, side, policy)
            .unwrap()
    );
    let mut dock = Dockspace::from_layout(locked, DockPolicy::default()).unwrap();
    assert!(!frame(&dock).layout().edge_docks[0].allow_mode_change);
    assert!(
        WorkspaceManager::set_edge_dock_mode(&mut dock, SURFACE, side, EdgeDockMode::Island)
            .is_err()
    );
    assert_eq!(
        dock.edge_dock_mode(SURFACE, side),
        Some(EdgeDockMode::Docked)
    );
    assert!(dock.drain_events().is_empty());
}

#[test]
fn header_actions_route_only_matching_clicks_and_block_drops_in_both_directions() {
    use fret_dockspace::{
        dockspace::DragHoverState,
        dockspace_chrome::{HeaderActionId, HeaderActionSlot},
    };
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut dock = make_dock([]);
        let node = dock.item_location(MAIN).unwrap().node;
        let mut chrome = DockChromeState::new();
        chrome.strip_config.action_spacing = 4.;
        let pin = HeaderActionId::Pin;
        let menu = HeaderActionId::PaneMenu;
        chrome.set_header_actions(
            node,
            &[
                HeaderActionSlot::new(pin, f64::NAN, 10),
                HeaderActionSlot::new(pin, 36., 1),
            ],
            &[HeaderActionSlot::new(menu, 36., 9)],
        );
        let render = |chrome: &mut DockChromeState, dock: &Dockspace, width| {
            chrome
                .solve(
                    dock,
                    SURFACE,
                    LogicalRect::new(0., 0., width, 300.).unwrap(),
                    direction,
                    &DefaultMetrics,
                    &mut TabLabelMeasurer::new(
                        &mut TextLayoutCache::new(),
                        &mut TabTextNodes::new(),
                        TextStyle::default().resolve(Direction::Ltr, None, 13.),
                        1.,
                    ),
                )
                .unwrap()
        };
        assert_eq!(chrome, chrome.clone());
        let narrow = render(&mut chrome, &dock, 110.);
        let strip = narrow.strip(node).unwrap();
        assert_eq!(strip.hidden_actions, [pin]);
        assert!(strip.leading_actions.is_empty());
        assert_eq!(strip.trailing_actions[0].id, menu);
        assert!(
            narrow
                .tab_drop_slot_at(strip.overflow_menu.unwrap().center())
                .is_none()
        );
        let frame = render(&mut chrome, &dock, 360.);
        let strip = frame.strip(node).unwrap();
        assert!(strip.hidden_actions.is_empty());
        let first = strip.leading_actions[0].bounds.center();
        let last = strip.trailing_actions[0].bounds.center();
        assert_eq!(first.x() < last.x(), direction == LayoutDirection::Ltr);
        let mut input = DockInputController::new();
        let primary = PointerButton::Primary;
        for (start, end, action) in [
            (first, last, None),
            (first, first, Some(pin)),
            (last, last, Some(menu)),
        ] {
            assert!(frame.tab_drop_slot_at(start).is_none());
            assert!(
                matches!(frame.hit_test(start), Some(SurfaceHit::TabStrip { tabs_node, hit: TabStripHit::Action(_), .. }) if tabs_node == node)
            );
            let (route, down) = input
                .pointer_down(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    start,
                    primary,
                    CLEAR,
                    &DefaultMetrics,
                )
                .unwrap();
            assert_eq!(route, PointerRoute::Dock);
            assert!(input.owns_press(primary));
            assert!(down.header_action.is_none());
            let up = input
                .pointer_up(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    end,
                    primary,
                    &DefaultMetrics,
                )
                .unwrap();
            assert_eq!(up.header_action, action.map(|id| (node, id)));
            assert!(!input.has_active_gesture(&dock));
        }
        input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                first,
                primary,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        assert!(input.cancel_pointer(&mut dock, primary));
        let cancelled = input
            .pointer_up(
                &mut dock,
                &mut chrome,
                &frame,
                first,
                primary,
                &DefaultMetrics,
            )
            .unwrap();
        assert!(cancelled.header_action.is_none());
        let start = tab_center(&frame, MAIN);
        assert_eq!(
            frame.tab_drop_slot_at(start).unwrap().hovered_tab,
            Some(TabKey::Item(MAIN))
        );
        let before = dock.to_layout();
        input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                start,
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
                last,
                DragModifiers::default(),
                Duration::from_millis(25),
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(moved.drag_hover, Some(DragHoverState::OwnChrome));
        let up = input
            .pointer_up(
                &mut dock,
                &mut chrome,
                &frame,
                last,
                primary,
                &DefaultMetrics,
            )
            .unwrap();
        assert!(up.header_action.is_none());
        assert_eq!(dock.to_layout(), before);
    }
}

#[test]
fn floating_reference_and_title_clamp_survive_a_frame_and_preset_round_trip() {
    use fret_dockspace::{
        WorkspaceManager,
        dockspace::{FloatingChromeQuery, LayoutConfig, LayoutMetrics},
    };
    struct InvalidTitle;
    impl LayoutMetrics for InvalidTitle {
        fn floating_title_height(&self, _: FloatingChromeQuery<'_>, _: &LayoutConfig) -> f64 {
            f64::NAN
        }
    }
    let work = LogicalRect::new(0., 28., 640., 360.).unwrap();
    let mut dock = make_dock([FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(FLOAT)),
        LogicalRect::new(24., 48., 320., 180.).unwrap(),
    )
    .with_work_rect(work)]);
    let mut workspace = WorkspaceManager::new();
    workspace.save_preset("float", &dock);
    workspace.apply_preset("float", &mut dock).unwrap();
    assert_eq!(
        dock.to_layout().surfaces[0].floating[0].work_rect,
        Some(work)
    );
    let solved = DockChromeState::new()
        .solve_frame(
            &mut dock,
            SURFACE,
            work,
            LayoutDirection::Ltr,
            &InvalidTitle,
            &mut TabLabelMeasurer::new(
                &mut TextLayoutCache::new(),
                &mut TabTextNodes::new(),
                TextStyle::default().resolve(Direction::Ltr, None, 13.),
                1.,
            ),
        )
        .unwrap();
    let replay = dock
        .solve(SURFACE, work, LayoutDirection::Ltr, solved.pane_metrics())
        .unwrap();
    assert_eq!(&replay, solved.layout());
    assert_eq!(
        replay.contained[0].title_bounds.height(),
        dock.config().floating_title_height
    );
}

#[test]
fn raised_header_keeps_its_first_click_but_reorders_paint_and_hits() {
    use fret_dockspace::{
        dockspace::DockEvent,
        dockspace_chrome::{HeaderActionId as Id, HeaderActionSlot as Slot},
    };
    let back = FloatingId::const_new::<1>();
    let front = FloatingId::const_new::<2>();
    let mut dock = make_dock([
        FloatingSpec::new(
            back,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(FLOAT)),
            LogicalRect::new(40., 30., 240., 190.).unwrap(),
        ),
        FloatingSpec::new(
            front,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(FRONT)),
            LogicalRect::new(160., 90., 240., 180.).unwrap(),
        ),
    ]);
    let group = dock.item_location(FLOAT).unwrap().node;
    let mut chrome = DockChromeState::new();
    chrome.set_header_actions(group, &[], &[Slot::new(Id::Close, 32., 9)]);
    let mut titles = TabTextNodes::new();
    let mut text = TextLayoutCache::new();
    let frame = solve(&dock, &mut chrome, &mut titles, &mut text, 500.);
    let point = frame
        .floating_header(back)
        .unwrap()
        .header()
        .action_bounds(Id::Close)
        .unwrap()
        .center();
    let overlap = LogicalPoint::new(210., 160.).unwrap();
    assert!(
        matches!(frame.hit_test(overlap),Some(SurfaceHit::Pane{placement,..}) if placement.item() == FRONT)
    );
    let before = frame.revision();
    dock.drain_events();
    let mut input = DockInputController::new();
    let (_, down) = input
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
    assert!(down.repaint && frame.matches_geometry(&dock) && !frame.matches(&dock));
    assert_eq!(dock.geometry_version(), before.geometry);
    assert_eq!(dock.z_order_version(), before.z_order + 1);
    assert_eq!(dock.durable_version(), before.durable + 1);
    assert_eq!(
        dock.drain_events(),
        [
            DockEvent::FloatingRaised {
                surface: SURFACE,
                floating: back
            },
            DockEvent::LayoutChanged {
                version: before.version + 1
            }
        ]
    );
    let after = solve(&dock, &mut chrome, &mut titles, &mut text, 500.);
    assert_eq!(after.layout().contained.last().unwrap().id, back);
    assert!(
        matches!(after.hit_test(overlap),Some(SurfaceHit::Pane{placement,..}) if placement.item() == FLOAT)
    );
    let up = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &after,
            point,
            PointerButton::Primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(up.header_action, Some((group, Id::Close)));
}
