use super::*;

#[test]
fn only_the_splitter_press_is_admitted_to_the_host_continuation_set() {
    for scroll_first in [true, false] {
        for forward in [true, false] {
            let split = DockNode::split(
                Axis::Horizontal,
                [
                    (
                        DockNode::tabs((1..=8).map(|id| ItemId::try_new(id).unwrap())),
                        0.5,
                    ),
                    (DockNode::pane(FLOAT), 0.5),
                ],
            )
            .unwrap();
            let layout = DockLayout::new([DockSurface::new(
                SURFACE,
                DockRoot::new(RootId::const_new::<1>(), split),
            )])
            .unwrap();
            let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
            let mut chrome = DockChromeState::new();
            let mut input = DockInputController::new();
            let mut titles = TabTextNodes::new();
            let mut text = TextLayoutCache::new();
            for id in 1..=8 {
                titles.set_title(ItemId::try_new(id).unwrap(), format!("Long Tab Title {id}"));
            }
            let frame = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
            let splitter = frame.layout().all_splitters().next().unwrap();
            let start = center(splitter.hit_bounds);
            let resized = LogicalPoint::new(start.x() + 60.0, start.y()).unwrap();
            let released = LogicalPoint::new(start.x() + 96.0, start.y()).unwrap();
            let scroll = center(
                frame
                    .strips()
                    .values()
                    .find_map(|s| {
                        if forward {
                            s.scroll_forward
                        } else {
                            s.scroll_backward
                        }
                    })
                    .unwrap(),
            );
            let scroll_edge = DockPointerButton::new(
                InputDeviceId(2),
                PointerId::Touch(7),
                PointerButton::Primary,
            );
            let down = |input: &mut DockInputController,
                        dock: &mut Dockspace,
                        chrome: &mut DockChromeState,
                        point| {
                input
                    .pointer_down(
                        dock,
                        chrome,
                        &frame,
                        point,
                        if point == scroll {
                            scroll_edge
                        } else {
                            PointerButton::Primary.into()
                        },
                        CLEAR,
                        &DefaultMetrics,
                    )
                    .unwrap()
            };
            let move_to = |input: &mut DockInputController,
                           dock: &mut Dockspace,
                           chrome: &mut DockChromeState,
                           point| {
                input
                    .pointer_move(
                        dock,
                        chrome,
                        &frame,
                        point,
                        DragModifiers::default(),
                        DockPress::new(PointerButton::Primary, SeatId::PRIMARY, Duration::ZERO),
                        &DefaultMetrics,
                    )
                    .unwrap()
            };

            let mut second = scroll_first.then(|| down(&mut input, &mut dock, &mut chrome, scroll));
            let (route, owner) = down(&mut input, &mut dock, &mut chrome, start);
            assert_eq!(route, PointerRoute::Dock);
            assert!(owner.manipulating);
            assert!(move_to(&mut input, &mut dock, &mut chrome, resized).repaint);
            let (route, other) = second
                .take()
                .unwrap_or_else(|| down(&mut input, &mut dock, &mut chrome, scroll));
            // Scroll controls consume their click without claiming a drag continuation.
            assert!(dock.is_resizing(), "the competing press ended the resize");
            assert_eq!(
                route,
                if scroll_first {
                    PointerRoute::Dock
                } else {
                    PointerRoute::Blocked
                }
            );
            assert_eq!(other.repaint, scroll_first && forward);
            assert!(!other.manipulating);
            assert!(!input.owns_press(scroll_edge));
            for foreign in [
                DockPress::new(scroll_edge, SeatId::PRIMARY, Duration::ZERO),
                DockPress::new(PointerButton::Primary, SeatId(9), Duration::ZERO),
            ] {
                assert!(
                    !input
                        .pointer_move(
                            &mut dock,
                            &mut chrome,
                            &frame,
                            released,
                            DragModifiers::default(),
                            foreign,
                            &DefaultMetrics
                        )
                        .unwrap()
                        .repaint
                );
                assert!(!input.cancel_pointer(&mut dock, foreign));
                assert!(
                    !input
                        .pointer_up(
                            &mut dock,
                            &mut chrome,
                            &frame,
                            released,
                            foreign,
                            &DefaultMetrics
                        )
                        .unwrap()
                        .repaint
                );
                assert!(dock.is_resizing());
            }
            assert!(
                input
                    .handle_key(&mut dock, &mut chrome, &frame, SeatId(9), &KeyCode::Escape)
                    .unwrap()
                    .is_none()
            );
            assert!(input.owns_press(PointerButton::Primary));
            assert!(
                input
                    .pointer_up(
                        &mut dock,
                        &mut chrome,
                        &frame,
                        released,
                        PointerButton::Primary,
                        &DefaultMetrics
                    )
                    .unwrap()
                    .repaint
            );
            assert!(!input.has_active_gesture(&dock));
            assert!(
                !input
                    .pointer_up(
                        &mut dock,
                        &mut chrome,
                        &frame,
                        released,
                        PointerButton::Primary,
                        &DefaultMetrics
                    )
                    .unwrap()
                    .repaint
            );
            let settled = solve(&dock, &mut chrome, &mut titles, &mut text, 640.0);
            let settled_splitter = settled.layout().all_splitters().next().unwrap();
            assert!(
                (settled_splitter.draw_bounds.x() - splitter.draw_bounds.x() - 96.0).abs() < 0.01
            );
        }
    }
}

#[test]
fn splitter_escape_restores_and_only_a_matching_double_click_balances() {
    let split = DockNode::split(
        Axis::Horizontal,
        [(DockNode::pane(MAIN), 0.3), (DockNode::pane(FLOAT), 0.7)],
    )
    .unwrap();
    let layout = DockLayout::new([DockSurface::new(
        SURFACE,
        DockRoot::new(RootId::const_new::<1>(), split),
    )])
    .unwrap();
    let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let mut chrome = DockChromeState::new();
    let mut input = DockInputController::new();
    let frame = solve(
        &dock,
        &mut chrome,
        &mut TabTextNodes::new(),
        &mut TextLayoutCache::new(),
        640.0,
    );
    let splitter = frame.layout().all_splitters().next().unwrap();
    let point = center(splitter.hit_bounds);
    let fraction = |dock: &Dockspace| {
        dock.splitter_range(
            SURFACE,
            splitter.id,
            frame.layout().bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap()
        .current
    };
    let before = fraction(&dock);
    assert!((before - 0.5).abs() > 0.1);
    for (seat, time) in [(1, 0), (1, 50), (2, 100), (2, 1000), (2, 1100)] {
        let edge = DockPress::new(
            PointerButton::Primary,
            SeatId(seat),
            Duration::from_millis(time),
        );
        input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                point,
                edge,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        if time == 0 {
            let moved = LogicalPoint::new(point.x() + 60.0, point.y()).unwrap();
            input
                .pointer_move(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    moved,
                    DragModifiers::default(),
                    edge,
                    &DefaultMetrics,
                )
                .unwrap();
            assert_ne!(fraction(&dock), before);
            assert!(
                input
                    .handle_key(
                        &mut dock,
                        &mut chrome,
                        &frame,
                        SeatId(seat),
                        &KeyCode::Escape
                    )
                    .unwrap()
                    .is_some()
            );
        }
        input
            .pointer_up(&mut dock, &mut chrome, &frame, point, edge, &DefaultMetrics)
            .unwrap();
        assert!(!input.has_active_gesture(&dock));
        let expected = if time == 1100 { 0.5 } else { before };
        assert!((fraction(&dock) - expected).abs() < 0.001);
    }
}

#[test]
fn sub_slop_resize_on_motion_or_release_invalidates_double_click() {
    for motion in [true, false] {
        let split = DockNode::split(
            Axis::Horizontal,
            [(DockNode::pane(MAIN), 0.3), (DockNode::pane(FLOAT), 0.7)],
        )
        .unwrap();
        let layout = DockLayout::new([DockSurface::new(
            SURFACE,
            DockRoot::new(RootId::const_new::<1>(), split),
        )])
        .unwrap();
        let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let mut chrome = DockChromeState::new();
        let mut input = DockInputController::new();
        let frame = solve(
            &dock,
            &mut chrome,
            &mut TabTextNodes::new(),
            &mut TextLayoutCache::new(),
            640.0,
        );
        let splitter = frame.layout().all_splitters().next().unwrap();
        let point = center(splitter.hit_bounds);
        let moved = LogicalPoint::new(point.x() + 2.0, point.y()).unwrap();
        let press =
            DockPress::new(PointerButton::Primary, SeatId::PRIMARY, Duration::ZERO).with_slop(4.0);
        input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                point,
                press,
                CLEAR,
                &DefaultMetrics,
            )
            .unwrap();
        if motion {
            assert!(
                input
                    .pointer_move(
                        &mut dock,
                        &mut chrome,
                        &frame,
                        moved,
                        DragModifiers::default(),
                        press,
                        &DefaultMetrics
                    )
                    .unwrap()
                    .repaint
            );
        }
        let end = if motion { point } else { moved };
        input
            .pointer_up(&mut dock, &mut chrome, &frame, end, press, &DefaultMetrics)
            .unwrap();
        let next = DockPress::new(
            PointerButton::Primary,
            SeatId::PRIMARY,
            Duration::from_millis(80),
        );
        assert!(
            input
                .pointer_down(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    end,
                    next,
                    CLEAR,
                    &DefaultMetrics
                )
                .unwrap()
                .1
                .manipulating
        );
        assert!(dock.is_resizing());
    }
}

fn constrained_frame(
    dock: &Dockspace,
    width: f64,
    direction: LayoutDirection,
    first: f64,
) -> SolvedSurface {
    use fret_dockspace::{PaneMetrics, dockspace::PaneSizing};
    let mut metrics = PaneMetrics::default();
    for (id, w, h) in [(MAIN, first, 68.), (FLOAT, 320., 200.), (FRONT, 160., 80.)] {
        let mut sizing = PaneSizing::builder().min_width(w).min_height(h);
        if id == MAIN {
            sizing = sizing.max_width(480.);
        }
        metrics.set(id, sizing.build().unwrap());
    }
    let style = TextStyle::default();
    DockChromeState::new()
        .solve_panes(
            dock,
            SURFACE,
            LogicalRect::new(0., 0., width, 720.).unwrap(),
            direction,
            metrics,
            &mut TabLabelMeasurer::new(
                &mut TextLayoutCache::new(),
                &mut TabTextNodes::new(),
                style.resolve(Direction::Ltr, None, 13.),
                1.,
            ),
        )
        .unwrap()
}

fn three_panes() -> Dockspace {
    let mut dock = Dockspace::from_layout(
        DockLayout::single(
            DockNode::split(
                Axis::Horizontal,
                [MAIN, FLOAT, FRONT].map(|id| (DockNode::pane(id), 1.)),
            )
            .unwrap(),
        ),
        DockPolicy::default(),
    )
    .unwrap();
    dock.config_mut().overflow_policy = fret_dockspace::dockspace::PaneOverflowPolicy::Compress;
    dock
}

#[test]
fn pane_constraints_degrade_deterministically_recover_and_tighten_monotonically() {
    let dock = three_panes();
    let frame = |width, first| constrained_frame(&dock, width, LayoutDirection::Ltr, first);
    let original = frame(1050., 280.);
    for width in [750., 430., 40., 2.] {
        let narrow = frame(width, 280.);
        assert_eq!(narrow, frame(width, 280.));
        let panes = &narrow.layout().main.as_ref().unwrap().panes;
        if width > 2. {
            assert_eq!(panes.len(), 3);
            assert!(panes.iter().all(|pane| pane.clip_bounds.width() > 0.));
        }
        for pane in panes {
            assert!(pane.layout_bounds.width().is_finite() && pane.layout_bounds.width() >= 0.);
        }
    }
    assert_eq!(original, frame(1050., 280.));
    let mut last = 0.;
    for min in [280., 340., 380., 410., 460.] {
        let solved = frame(1050., min);
        let panes = &solved.layout().main.as_ref().unwrap().panes;
        assert_eq!(panes.len(), 3);
        let [a, b, c] = [0, 1, 2].map(|i| panes[i].layout_bounds.width());
        assert!(
            a >= min && a >= last && a <= 480. && b >= 320. && c >= 160.,
            "{a} {b} {c}"
        );
        last = a;
    }
}

#[test]
fn keyboard_steps_cancel_equalize_and_match_constrained_pointer_in_both_directions() {
    use fret_core::{KeyStroke, Modifiers};
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut dock = three_panes();
        let frame = constrained_frame(&dock, 1120., direction, 280.);
        let split = frame.layout().all_splitters().next().unwrap();
        let mut chrome = DockChromeState::new();
        let mut input = DockInputController::new();
        let mut press = |dock: &mut Dockspace, key, shift| {
            assert!(
                input
                    .handle_stroke(
                        dock,
                        &mut chrome,
                        &frame,
                        SeatId::PRIMARY,
                        &KeyStroke::logical(
                            key,
                            Modifiers {
                                shift,
                                ..Default::default()
                            }
                        )
                    )
                    .unwrap()
                    .is_some()
            );
        };
        let solve = |dock: &Dockspace| constrained_frame(dock, 1120., direction, 280.);
        let x = |dock: &Dockspace| {
            solve(dock)
                .layout()
                .all_splitters()
                .next()
                .unwrap()
                .draw_bounds
                .x()
        };
        let origin = x(&dock);
        for end in [KeyCode::Escape, KeyCode::Enter] {
            press(&mut dock, KeyCode::Function(6), false);
            for (fast, delta) in [(false, 8.), (true, 40.)] {
                press(&mut dock, KeyCode::Arrow(NavDirection::Right), fast);
                assert!((x(&dock) - origin - delta).abs() < 0.01);
            }
            press(&mut dock, end.clone(), false);
            if end == KeyCode::Escape {
                assert_eq!(x(&dock), origin);
            }
        }
        let mut pointer = three_panes();
        let pointer_frame = solve(&pointer);
        let mut mouse = DockInputController::new();
        let start = center(split.hit_bounds);
        let destination = LogicalPoint::new(start.x() + 40., start.y()).unwrap();
        mouse
            .pointer_down(
                &mut pointer,
                &mut DockChromeState::new(),
                &pointer_frame,
                start,
                PointerButton::Primary,
                CLEAR,
                pointer_frame.pane_metrics(),
            )
            .unwrap();
        mouse
            .pointer_move(
                &mut pointer,
                &mut DockChromeState::new(),
                &pointer_frame,
                destination,
                DragModifiers::default(),
                PointerButton::Primary,
                pointer_frame.pane_metrics(),
            )
            .unwrap();
        mouse
            .pointer_up(
                &mut pointer,
                &mut DockChromeState::new(),
                &pointer_frame,
                destination,
                PointerButton::Primary,
                pointer_frame.pane_metrics(),
            )
            .unwrap();
        assert_eq!(solve(&pointer).layout(), solve(&dock).layout());
        press(&mut dock, KeyCode::Function(6), false);
        press(&mut dock, KeyCode::Space, false);
        assert!((x(&dock) - origin).abs() < 0.01);
        press(&mut dock, KeyCode::Function(6), false);
        for _ in 0..10 {
            press(&mut dock, KeyCode::Arrow(NavDirection::Right), true);
        }
        let clamped = x(&dock);
        let limit = solve(&dock);
        let panes = &limit.layout().main.as_ref().unwrap().panes;
        assert!((280.0..=480.0).contains(&panes[0].layout_bounds.width()));
        assert!(panes[1].layout_bounds.width() >= 320. && panes[2].layout_bounds.width() >= 160.);
        press(&mut dock, KeyCode::Arrow(NavDirection::Left), false);
        assert!((x(&dock) - clamped + 8.).abs() < 0.01);
    }
}

#[test]
fn keyboard_cycles_nested_and_contained_vertical_dividers() {
    let pair = |a, b| {
        DockNode::split(
            Axis::Vertical,
            [(DockNode::pane(a), 1.), (DockNode::pane(b), 1.)],
        )
        .unwrap()
    };
    let root = DockNode::split(
        Axis::Horizontal,
        [(DockNode::pane(MAIN), 1.), (pair(FLOAT, FRONT), 1.)],
    )
    .unwrap();
    let float = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(
            RootId::const_new::<2>(),
            pair(ItemId::const_new::<31>(), ItemId::const_new::<32>()),
        ),
        LogicalRect::new(50., 60., 450., 360.).unwrap(),
    );
    let surface = DockSurface::new(SURFACE, DockRoot::new(RootId::const_new::<1>(), root))
        .with_floating(float);
    let mut dock =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let frame = constrained_frame(&dock, 1200., LayoutDirection::Rtl, 280.);
    let mut input = DockInputController::new();
    let mut chrome = DockChromeState::new();
    let mut moved = 0;
    for split in frame.layout().all_splitters() {
        input
            .handle_key(
                &mut dock,
                &mut chrome,
                &frame,
                SeatId::PRIMARY,
                &KeyCode::Function(6),
            )
            .unwrap()
            .unwrap();
        assert_eq!(input.focused_splitter(), Some(split.id));
        if split.axis == Axis::Vertical {
            input
                .handle_key(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    SeatId::PRIMARY,
                    &KeyCode::Arrow(NavDirection::Down),
                )
                .unwrap()
                .unwrap();
            let next = constrained_frame(&dock, 1200., LayoutDirection::Rtl, 280.);
            let y = next
                .layout()
                .all_splitters()
                .find(|s| s.id == split.id)
                .unwrap()
                .draw_bounds
                .y();
            assert!((y - split.draw_bounds.y() - 8.).abs() < 0.01);
            moved += 1;
        }
    }
    assert_eq!(moved, 2);
}

#[test]
fn splitter_reanchors_on_constraint_window_and_direction_changes() {
    use LayoutDirection::{Ltr, Rtl};
    use fret_core::KeyStroke;
    for keyboard in [true, false] {
        let mut dock = three_panes();
        let mut chrome = DockChromeState::new();
        let mut input = DockInputController::new();
        let initial = constrained_frame(&dock, 1120., Ltr, 280.);
        let selected = initial.layout().all_splitters().next().unwrap();
        let mut point = center(selected.hit_bounds);
        // RTL reverses physical enumeration, while the controlled divider keeps its id.
        let x = |frame: &SolvedSurface| {
            frame
                .layout()
                .all_splitters()
                .find(|s| s.id == selected.id)
                .unwrap()
                .draw_bounds
                .x()
        };
        let key = |input: &mut DockInputController,
                   dock: &mut Dockspace,
                   chrome: &mut DockChromeState,
                   frame: &SolvedSurface,
                   key| {
            assert!(
                input
                    .handle_stroke(
                        dock,
                        chrome,
                        frame,
                        SeatId::PRIMARY,
                        &KeyStroke::logical(key, Default::default())
                    )
                    .unwrap()
                    .is_some()
            );
        };
        if keyboard {
            key(
                &mut input,
                &mut dock,
                &mut chrome,
                &initial,
                KeyCode::Function(6),
            );
        } else {
            input
                .pointer_down(
                    &mut dock,
                    &mut chrome,
                    &initial,
                    point,
                    PointerButton::Primary,
                    CLEAR,
                    initial.pane_metrics(),
                )
                .unwrap();
        }
        for (width, direction, min, delta) in [
            (1120., Ltr, 280., 8.),
            (1120., Ltr, 420., 8.),
            (1160., Ltr, 420., 8.),
            (1160., Rtl, 420., -8.),
        ] {
            let frame = constrained_frame(&dock, width, direction, min);
            if keyboard {
                let arrow = if delta > 0. {
                    NavDirection::Right
                } else {
                    NavDirection::Left
                };
                key(
                    &mut input,
                    &mut dock,
                    &mut chrome,
                    &frame,
                    KeyCode::Arrow(arrow),
                );
            } else {
                point = LogicalPoint::new(point.x() + delta, point.y()).unwrap();
                input
                    .pointer_move(
                        &mut dock,
                        &mut chrome,
                        &frame,
                        point,
                        Default::default(),
                        PointerButton::Primary,
                        frame.pane_metrics(),
                    )
                    .unwrap();
            }
            let actual = x(&constrained_frame(&dock, width, direction, min)) - x(&frame);
            assert!(
                (actual - delta).abs() < 0.01,
                "keyboard={keyboard} {width} {direction:?} {min} {actual}"
            );
        }
        if keyboard {
            key(
                &mut input,
                &mut dock,
                &mut chrome,
                &initial,
                KeyCode::Escape,
            );
        } else {
            assert!(input.cancel(&mut dock, &mut chrome));
        }
        assert_eq!(
            constrained_frame(&dock, 1120., Ltr, 280.).layout(),
            initial.layout()
        );
    }
}

#[test]
fn floating_splitter_uses_presented_title_and_container_chrome() {
    use fret_dockspace::dockspace::{
        ChromeInsets, ContainerChromeQuery, FloatingChromeQuery, LayoutConfig, LayoutMetrics,
    };
    struct Custom(f64);
    impl LayoutMetrics for Custom {
        fn chrome_insets(&self, _: ContainerChromeQuery, _: &LayoutConfig) -> ChromeInsets {
            ChromeInsets {
                header_height: self.0,
                ..ChromeInsets::ZERO
            }
        }
        fn floating_title_height(&self, _: FloatingChromeQuery<'_>, _: &LayoutConfig) -> f64 {
            self.0 + 10.
        }
    }
    let pair = DockNode::split(
        Axis::Vertical,
        [(DockNode::pane(FLOAT), 1.), (DockNode::pane(FRONT), 1.)],
    )
    .unwrap();
    let mut dock = make_dock([FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), pair),
        LogicalRect::new(20., 20., 400., 530.).unwrap(),
    )]);
    let solve = |dock: &Dockspace, height| {
        DockChromeState::new()
            .solve(
                dock,
                SURFACE,
                LogicalRect::new(0., 0., 900., 650.).unwrap(),
                LayoutDirection::Ltr,
                &Custom(height),
                &mut TabLabelMeasurer::new(
                    &mut TextLayoutCache::new(),
                    &mut TabTextNodes::new(),
                    TextStyle::default().resolve(Direction::Ltr, None, 13.),
                    1.,
                ),
            )
            .unwrap()
    };
    let y = |frame: &SolvedSurface| {
        frame
            .layout()
            .all_splitters()
            .next()
            .unwrap()
            .draw_bounds
            .y()
    };
    let mut input = DockInputController::new();
    let mut chrome = DockChromeState::new();
    let original = solve(&dock, 40.);
    for (height, key) in [
        (40., KeyCode::Function(6)),
        (40., KeyCode::Arrow(NavDirection::Down)),
        (64., KeyCode::Arrow(NavDirection::Down)),
        (64., KeyCode::Escape),
    ] {
        let frame = solve(&dock, height);
        assert_eq!(
            &dock
                .solve(
                    SURFACE,
                    frame.layout().bounds,
                    LayoutDirection::Ltr,
                    frame.pane_metrics()
                )
                .unwrap(),
            frame.layout()
        );
        let arrow = matches!(key, KeyCode::Arrow(_));
        input
            .handle_stroke(
                &mut dock,
                &mut chrome,
                &frame,
                SeatId::PRIMARY,
                &fret_core::KeyStroke::logical(key, Default::default()),
            )
            .unwrap()
            .unwrap();
        if arrow {
            assert!((y(&solve(&dock, height)) - y(&frame) - 8.).abs() < 0.01);
        }
    }
    assert_eq!(original.layout(), solve(&dock, 40.).layout());
}

#[test]
fn non_primary_pointer_down_commits_keyboard_splitter_and_escape_dismisses_popup() {
    for button in [PointerButton::Secondary, PointerButton::Middle] {
        let mut dock = three_panes();
        let mut chrome = DockChromeState::new();
        let mut input = DockInputController::new();
        let frame = constrained_frame(&dock, 1120., LayoutDirection::Ltr, 280.);
        input
            .handle_key(
                &mut dock,
                &mut chrome,
                &frame,
                SeatId::PRIMARY,
                &KeyCode::Function(6),
            )
            .unwrap()
            .unwrap();
        assert!(input.focused_splitter().is_some());
        assert!(dock.is_resizing());

        let (_, outcome) = input
            .pointer_down(
                &mut dock,
                &mut chrome,
                &frame,
                LogicalPoint::new(20., 60.).unwrap(),
                button,
                PointerClearance::Unobstructed,
                &DefaultMetrics,
            )
            .unwrap();
        assert!(outcome.repaint);
        assert_eq!(input.focused_splitter(), None);
        assert!(!dock.is_resizing());

        let mut tab_dock = Dockspace::from_layout(
            DockLayout::single(DockNode::tabs([MAIN, FLOAT, FRONT])),
            DockPolicy::default(),
        )
        .unwrap();
        let mut titles = TabTextNodes::new();
        let mut text = TextLayoutCache::new();
        let tab_frame = solve(&tab_dock, &mut chrome, &mut titles, &mut text, 640.0);
        let (&tabs_node, strip) = tab_frame.strips().iter().next().unwrap();
        chrome.open_popup(tabs_node, strip.header_bounds);
        assert!(chrome.has_open_popup());
        let dismissed = input
            .handle_stroke(
                &mut tab_dock,
                &mut chrome,
                &tab_frame,
                SeatId::PRIMARY,
                &fret_core::KeyStroke::logical(KeyCode::Escape, Default::default()),
            )
            .unwrap();
        assert!(dismissed.is_some_and(|o| o.repaint));
        assert!(!chrome.has_open_popup());
    }
}
