use std::time::Duration;

use fret_core::{
    Direction, PointerButton,
    text::{TextLayoutCache, TextStyle},
};
use fret_dockspace::dockspace::{
    CloseDecision, CloseOutcome, CloseResolution, CloseScope, DefaultMetrics, DesktopDragInput,
    DockEffect, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace, DragModifiers,
    DropZone, ItemId, LayoutDirection, LogicalPoint, LogicalRect, MonitorWorkArea, PhysicalPoint,
    PhysicalRect, RootId, ScaleFactor, SurfaceId, ViewportPlacement,
};
use fret_dockspace::native::{fit_to_monitors, native_pane};
use fret_dockspace::{
    DockChromeState, DockInputController, PointerClearance, PointerRoute, TabLabelMeasurer,
    TabTextNodes,
};

#[test]
fn a_tab_drag_cancels_its_preview_or_opens_exactly_one_native_window() {
    let main = SurfaceId::const_new::<1>();
    let pane = ItemId::const_new::<1>();
    let layout = DockLayout::new([DockSurface::new(
        main,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([pane, ItemId::const_new::<2>()]),
        ),
    )])
    .unwrap();
    let mut dock = Dockspace::from_layout(
        layout,
        DockPolicy {
            allow_multiview: true,
            ..Default::default()
        },
    )
    .unwrap();
    let area = PhysicalRect::new(-1920.0, 0.0, 1920.0, 1200.0).unwrap();
    let desktop = DesktopDragInput {
        cursor: PhysicalPoint::new(-960.0, 200.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: vec![MonitorWorkArea::physical(
            area,
            area,
            ScaleFactor::new(1.5).unwrap(),
            false,
        )],
        viewports: Vec::new(),
    };
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut text = TextLayoutCache::new();
    let mut titles = TabTextNodes::new();
    let style = TextStyle::default();
    let mut labels = TabLabelMeasurer::new(
        &mut text,
        &mut titles,
        style.resolve(Direction::Ltr, None, 13.0),
        1.0,
    );
    let outside = LogicalPoint::new(-300.0, 200.0).unwrap();

    for cancel in [true, false] {
        let frame = chrome
            .solve(
                &dock,
                main,
                LogicalRect::new(0.0, 0.0, 640.0, 480.0).unwrap(),
                LayoutDirection::Ltr,
                &DefaultMetrics,
                &mut labels,
            )
            .unwrap();
        let tab = frame
            .tabs()
            .iter()
            .find(|tab| tab.item() == Some(pane))
            .unwrap();
        let start = LogicalPoint::new(
            f64::from(tab.bounds().x + 10.0),
            f64::from(tab.bounds().y + tab.bounds().height * 0.5),
        )
        .unwrap();
        let (route, _) = input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                start,
                PointerButton::Primary,
                PointerClearance::Unobstructed,
                &DefaultMetrics,
            )
            .unwrap();
        assert_eq!(route, PointerRoute::Dock);
        input
            .pointer_move_on_desktop(
                &mut dock,
                &frame,
                outside,
                DragModifiers::default(),
                fret_dockspace::DockPress::new(
                    PointerButton::Primary,
                    fret_core::SeatId::PRIMARY,
                    Duration::from_millis(50),
                ),
                &DefaultMetrics,
                Some(desktop.clone()),
            )
            .unwrap();
        let effects = dock.drain_effects();
        let [
            DockEffect::CreateProvisionalSurface {
                surface, bounds, ..
            },
            DockEffect::SetSurfacePassthrough {
                surface: passthrough,
                passthrough: true,
            },
        ] = effects.as_slice()
        else {
            panic!("expected one passthrough preview, got {effects:?}");
        };
        assert_eq!(surface, passthrough);
        assert_eq!(bounds.width(), 540.0);
        assert_eq!(dock.item_location(pane).unwrap().surface, main);
        if cancel {
            assert!(input.cancel(&mut dock, &mut chrome));
            assert_eq!(
                dock.drain_effects(),
                [DockEffect::CloseSurface { surface: *surface }]
            );
        }
        let finished = input
            .pointer_up(
                &mut dock,
                &mut chrome,
                &frame,
                outside,
                PointerButton::Primary,
                &DefaultMetrics,
            )
            .unwrap();
        if cancel {
            assert!(finished.window_effects.is_empty());
            assert_eq!(dock.item_location(pane).unwrap().surface, main);
        } else {
            let popped = dock.item_location(pane).unwrap().surface;
            assert_ne!(popped, main);
            assert!(
                finished
                    .window_effects
                    .contains(&DockEffect::CloseSurface { surface: *surface })
            );
            assert!(
                finished.window_effects.contains(&DockEffect::OpenSurface {
                    surface: popped,
                    placement: Some(
                        ViewportPlacement::physical(*bounds)
                            .with_scale_factor(1.5)
                            .unwrap()
                    ),
                    title: None
                })
            );
            assert!(
                finished
                    .window_effects
                    .contains(&DockEffect::ActivateSurface { surface: popped })
            );
        }
        assert!(
            input
                .pointer_up(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    outside,
                    PointerButton::Primary,
                    &DefaultMetrics
                )
                .unwrap()
                .window_effects
                .is_empty()
        );
    }
}

#[test]
fn pointer_up_on_desktop_preserves_tear_off_across_subpixel_release_delta() {
    let main = SurfaceId::const_new::<1>();
    let pane = ItemId::const_new::<1>();
    let layout = DockLayout::new([DockSurface::new(
        main,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs([pane, ItemId::const_new::<2>()]),
        ),
    )])
    .unwrap();
    let mut dock = Dockspace::from_layout(
        layout,
        DockPolicy {
            allow_multiview: true,
            ..Default::default()
        },
    )
    .unwrap();
    let area = PhysicalRect::new(-1920.0, 0.0, 1920.0, 1200.0).unwrap();
    let move_desktop = DesktopDragInput {
        cursor: PhysicalPoint::new(-960.0, 200.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: vec![MonitorWorkArea::physical(
            area,
            area,
            ScaleFactor::new(1.5).unwrap(),
            false,
        )],
        viewports: Vec::new(),
    };
    let mut release_desktop = move_desktop.clone();
    release_desktop.cursor = PhysicalPoint::new(-959.5, 200.25).unwrap();

    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut text = TextLayoutCache::new();
    let mut titles = TabTextNodes::new();
    let style = TextStyle::default();
    let mut labels = TabLabelMeasurer::new(
        &mut text,
        &mut titles,
        style.resolve(Direction::Ltr, None, 13.0),
        1.0,
    );
    let frame = chrome
        .solve(
            &dock,
            main,
            LogicalRect::new(0.0, 0.0, 640.0, 480.0).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut labels,
        )
        .unwrap();
    let tab = frame
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(pane))
        .unwrap();
    let start = LogicalPoint::new(
        f64::from(tab.bounds().x + 10.0),
        f64::from(tab.bounds().y + tab.bounds().height * 0.5),
    )
    .unwrap();
    let (route, _) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &frame,
            start,
            PointerButton::Primary,
            PointerClearance::Unobstructed,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Dock);

    let outside = LogicalPoint::new(-300.0, 200.0).unwrap();
    input
        .pointer_move_on_desktop(
            &mut dock,
            &frame,
            outside,
            DragModifiers::default(),
            fret_dockspace::DockPress::new(
                PointerButton::Primary,
                fret_core::SeatId::PRIMARY,
                Duration::from_millis(50),
            ),
            &DefaultMetrics,
            Some(move_desktop),
        )
        .unwrap();
    let _ = dock.drain_effects();

    let released = LogicalPoint::new(-299.75, 200.25).unwrap();
    let finished = input
        .pointer_up_on_desktop(
            &mut dock,
            &mut chrome,
            &frame,
            released,
            PointerButton::Primary,
            &DefaultMetrics,
            Some(release_desktop),
        )
        .unwrap();
    let popped = dock.item_location(pane).unwrap().surface;
    assert_ne!(popped, main);
    assert!(
        finished
            .window_effects
            .iter()
            .any(|effect| matches!(effect, DockEffect::OpenSurface { surface, .. } if *surface == popped))
    );
}

#[test]
fn native_window_lifecycle_uses_the_workspace_outbox_and_close_tokens() {
    let main = SurfaceId::const_new::<1>();
    let (source, sibling) = (ItemId::const_new::<1>(), ItemId::const_new::<2>());
    let mut dock = Dockspace::from_layout(
        DockLayout::new([DockSurface::new(
            main,
            DockRoot::new(RootId::const_new::<1>(), DockNode::tabs([source, sibling])),
        )])
        .unwrap(),
        DockPolicy {
            allow_multiview: true,
            close: fret_dockspace::dockspace::ClosePolicy::Confirm,
            ..DockPolicy::default()
        },
    )
    .unwrap();

    let bounds = PhysicalRect::new(0.0, 0.0, 500.0, 300.0).unwrap();
    let pop_out = |dock: &mut Dockspace| {
        let surface = dock
            .pop_out(
                native_pane(dock, source).unwrap(),
                Some(bounds),
                Some("Pane".into()),
            )
            .unwrap();
        assert_eq!(dock.item_location(source).unwrap().surface, surface);
        assert_eq!(dock.item_location(sibling).unwrap().surface, main);
        assert!(dock.drain_effects().contains(&DockEffect::OpenSurface {
            surface,
            placement: Some(ViewportPlacement::physical(bounds)),
            title: Some("Pane".into()),
        }));
        surface
    };

    let surface = pop_out(&mut dock);
    let CloseOutcome::Pending(plan) = dock.request_close(CloseScope::Surface(surface)).unwrap()
    else {
        panic!("the window close requires confirmation");
    };
    let token = plan.pending_items[0].token;
    assert!(dock.drain_effects().is_empty());
    assert!(matches!(
        dock.resolve_close(token, CloseDecision::Veto),
        CloseResolution::Cancelled { .. }
    ));
    assert_eq!(
        dock.resolve_close(token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert_eq!(dock.item_location(source).unwrap().surface, surface);

    let target = dock.item_location(sibling).unwrap().node;
    dock.dock_back(surface, target, DropZone::Center).unwrap();
    assert!(
        dock.drain_effects()
            .contains(&DockEffect::CloseSurface { surface })
    );
    assert_eq!(dock.item_location(source).unwrap().surface, main);

    let surface = pop_out(&mut dock);
    dock.recover_surface_to_primary(surface).unwrap();
    assert_eq!(dock.item_location(source).unwrap().surface, main);
    assert!(
        dock.drain_effects()
            .contains(&DockEffect::CloseSurface { surface })
    );

    let surface = pop_out(&mut dock);
    let CloseOutcome::Pending(plan) = dock.request_close(CloseScope::Surface(surface)).unwrap()
    else {
        panic!("the window close requires confirmation");
    };
    assert!(matches!(
        dock.resolve_close(plan.pending_items[0].token, CloseDecision::Approve),
        CloseResolution::Completed { closed_surface: Some(closed), .. } if closed == surface
    ));
    assert!(dock.item_location(source).is_none());
    assert!(
        dock.drain_effects()
            .contains(&DockEffect::CloseSurface { surface })
    );
}

#[test]
fn closing_last_tab_on_native_surface_via_input_surfaces_close_surface_effect() {
    let main = SurfaceId::const_new::<1>();
    let source = ItemId::const_new::<1>();
    let sibling = ItemId::const_new::<2>();
    let layout = DockLayout::new([DockSurface::new(
        main,
        DockRoot::new(RootId::const_new::<1>(), DockNode::tabs([source, sibling])),
    )])
    .unwrap();
    let mut dock = Dockspace::from_layout(
        layout,
        DockPolicy {
            allow_multiview: true,
            ..Default::default()
        },
    )
    .unwrap();
    let surface = dock
        .pop_out(
            native_pane(&dock, source).unwrap(),
            Some(PhysicalRect::new(80.0, 60.0, 420.0, 320.0).unwrap()),
            None,
        )
        .unwrap();
    let _ = dock.drain_effects();

    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let mut text = TextLayoutCache::new();
    let mut titles = TabTextNodes::new();
    let style = TextStyle::default();
    let mut labels = TabLabelMeasurer::new(
        &mut text,
        &mut titles,
        style.resolve(Direction::Ltr, None, 13.0),
        1.0,
    );
    let frame = chrome
        .solve(
            &dock,
            surface,
            LogicalRect::new(0.0, 0.0, 420.0, 320.0).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut labels,
        )
        .unwrap();
    let tab = frame
        .tabs()
        .iter()
        .find(|tab| tab.item() == Some(source))
        .expect("popped-out tab");
    let strip = frame.strip(tab.tabs_node()).expect("tab strip");
    let close_rect = strip
        .tabs
        .iter()
        .find(|entry| entry.key == tab.key())
        .and_then(|entry| entry.close_bounds())
        .expect("closable tab close button");
    let close_center = LogicalPoint::new(
        close_rect.x() + close_rect.width() * 0.5,
        close_rect.y() + close_rect.height() * 0.5,
    )
    .unwrap();
    let (route, outcome) = input
        .pointer_down(
            &mut dock,
            &mut chrome,
            &frame,
            close_center,
            PointerButton::Primary,
            PointerClearance::Unobstructed,
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Dock);
    assert!(outcome.close_outcome.is_none());
    assert!(outcome.window_effects.is_empty());
    let outcome = input
        .pointer_up(
            &mut dock,
            &mut chrome,
            &frame,
            close_center,
            PointerButton::Primary,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(!input.has_active_gesture(&dock));
    assert!(matches!(
        outcome.close_outcome,
        Some(CloseOutcome::Closed { .. })
    ));
    assert!(
        outcome
            .window_effects
            .contains(&DockEffect::CloseSurface { surface }),
        "TabClose must drain CloseSurface effect into outcome.window_effects, got {:?}",
        outcome.window_effects
    );
    assert!(dock.drain_effects().is_empty());
}

#[test]
fn restore_clamps_to_the_nearest_monitor_after_disconnect() {
    let saved = PhysicalRect::new(-1850.0, 70.0, 640.0, 400.0).unwrap();
    let main = PhysicalRect::new(0.0, 24.0, 1920.0, 1056.0).unwrap();
    let secondary = PhysicalRect::new(1920.0, 24.0, 1280.0, 1000.0).unwrap();
    let expected = PhysicalRect::new(0.0, 70.0, 640.0, 400.0).unwrap();
    assert_eq!(fit_to_monitors(saved, [secondary, main]), Some(expected));
    assert_eq!(fit_to_monitors(saved, []), None);
}

#[test]
fn surface_batch_veto_keeps_both_native_panes_and_their_bindings() {
    use fret_dockspace::dockspace::{ClosePolicy, SurfaceCloseBatch, SurfaceCloseStart};
    let first = SurfaceId::const_new::<1>();
    let items = [ItemId::const_new::<1>(), ItemId::const_new::<2>()];
    let mut dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs(items)),
        DockPolicy {
            allow_multiview: true,
            close: ClosePolicy::Confirm,
            ..Default::default()
        },
    )
    .unwrap();
    let second = dock
        .pop_out(native_pane(&dock, items[1]).unwrap(), None, None)
        .unwrap();
    dock.drain_effects();
    let surfaces = [first, second];
    let before = dock.to_layout();
    let SurfaceCloseStart::Pending {
        mut batch,
        new_plans,
    } = SurfaceCloseBatch::begin(&mut dock, surfaces).unwrap()
    else {
        panic!("expected confirmation")
    };
    assert_eq!(new_plans.len(), 2);
    let token = |i: usize| new_plans[i].pending_items[0].token;
    assert!(matches!(
        batch.resolve(&mut dock, &surfaces, token(0), CloseDecision::Approve, true),
        Some(CloseResolution::Waiting { remaining: 1, .. })
    ));
    assert!(matches!(
        batch.resolve(&mut dock, &surfaces, token(1), CloseDecision::Veto, true),
        Some(CloseResolution::Cancelled { .. })
    ));
    assert_eq!(dock.to_layout(), before);
    assert!(dock.drain_effects().is_empty());
}

#[test]
fn monitor_coordinate_space_is_explicit_even_at_unit_density() {
    use fret_dockspace::dockspace::ViewportCoordinateSpace;
    let area = PhysicalRect::new(-640., 0., 640., 480.).unwrap();
    let scale = ScaleFactor::new(1.).unwrap();
    let physical = MonitorWorkArea::physical(area, area, scale, true);
    let logical = MonitorWorkArea::logical_desktop(area, area, scale, true);
    assert_eq!(physical.desktop_unit_scale, logical.desktop_unit_scale);
    assert_eq!(physical.coordinate_space, ViewportCoordinateSpace::Physical);
    assert_eq!(logical.coordinate_space, ViewportCoordinateSpace::Logical);
}

#[test]
fn dock_08_restore_selects_destination_dpi_and_clamps_in_desktop_units() {
    use fret_dockspace::dockspace::{
        MonitorWorkArea, PlacementOptions, ResolvedPlacement, ScaleFactor, ViewportCoordinateSpace,
        ViewportPlacement, ViewportWindowState,
    };
    let left = PhysicalRect::new(-1500., 0., 1500., 1000.).unwrap();
    let right = PhysicalRect::new(0., 0., 1920., 1080.).unwrap();
    let monitors = [
        MonitorWorkArea::physical(right, right, ScaleFactor::ONE, true),
        MonitorWorkArea::physical(left, left, ScaleFactor::new(2.).unwrap(), false),
    ];
    let placement =
        ViewportPlacement::physical(PhysicalRect::new(-900., 550., 600., 400.).unwrap())
            .with_state(ViewportWindowState::Maximized);
    let resolved: ResolvedPlacement = placement
        .resolve_for_monitors(
            &monitors,
            PlacementOptions::new(ViewportCoordinateSpace::Physical),
        )
        .unwrap();
    assert_eq!(resolved.monitor_index, Some(1));
    assert_eq!(
        resolved.bounds,
        PhysicalRect::new(-1200., 200., 1200., 800.).unwrap()
    );
    assert_eq!(resolved.desktop_unit_scale.get(), 2.);
    assert_eq!(resolved.state, ViewportWindowState::Maximized);
}
