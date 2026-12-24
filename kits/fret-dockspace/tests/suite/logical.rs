use std::{convert::Infallible, time::Duration};

use fret_core::{
    Direction, InputDeviceId, KeyCode, NavDirection, PointerButton, PointerId, SeatId,
    text::{TextLayoutCache, TextStyle},
};
use fret_dockspace::{
    DockChromeState, DockInputController, DockPainter, DockPointerButton, DockPress, PanePlacement,
    PointerClearance, PointerRoute, SolvedOpenPopup, SolvedSurface, SurfaceHit, TabLabelMeasurer,
    TabSpringLoad, TabTextNodes,
    dockspace::{
        Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
        DragModifiers, FloatingId, FloatingSpec, ItemId, LayoutDirection, LogicalPoint,
        LogicalRect, RootId, SolvedFloating, SolvedOverlay, SolvedTabs, SurfaceId, TabKey,
    },
    dockspace_chrome::{SolvedTabStrip, TabStripHit},
    paint_surface,
};

const SURFACE: SurfaceId = SurfaceId::const_new::<1>();
const MAIN: ItemId = ItemId::const_new::<1>();
const FLOAT: ItemId = ItemId::const_new::<20>();
const FRONT: ItemId = ItemId::const_new::<21>();
const CLEAR: PointerClearance = PointerClearance::Unobstructed;

fn make_dock(contained: impl IntoIterator<Item = FloatingSpec>) -> Dockspace {
    let mut surface = DockSurface::new(
        SURFACE,
        DockRoot::new(
            RootId::const_new::<1>(),
            DockNode::tabs((1..=8).map(|id| ItemId::try_new(id).unwrap())),
        ),
    );
    for frame in contained {
        surface = surface.with_floating(frame);
    }
    Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap()
}

fn solve(
    dock: &Dockspace,
    chrome: &mut DockChromeState,
    titles: &mut TabTextNodes,
    text: &mut TextLayoutCache,
    width: f64,
) -> SolvedSurface {
    let authored = TextStyle::default();
    let style = authored.resolve(Direction::Ltr, None, 13.0);
    let mut measurer = TabLabelMeasurer::new(text, titles, style, 1.0);
    chrome
        .solve(
            dock,
            SURFACE,
            LogicalRect::new(0.0, 0.0, width, 300.0).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut measurer,
        )
        .unwrap()
}

fn center(rect: LogicalRect) -> LogicalPoint {
    LogicalPoint::new(
        rect.x() + rect.width() * 0.5,
        rect.y() + rect.height() * 0.5,
    )
    .unwrap()
}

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
            .key,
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
            (popup.menu.viewport, popup.menu.max_scroll_offset)
        } else {
            let strip = geometry.strip(tabs).unwrap();
            (strip.viewport, strip.max_scroll_offset)
        };
        assert!(limit > 20.0);
        let offset = |surface: &SolvedSurface| {
            surface.popup().map_or_else(
                || surface.strip(tabs).unwrap().scroll_offset,
                |popup| popup.menu.scroll_offset,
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

#[derive(Debug, Clone, Copy, PartialEq)]
enum PaintOp {
    Tabs,
    Pane(ItemId),
    Floating(FloatingId),
    Overlay,
    Popup,
}

#[derive(Debug, Default)]
struct Recorder(Vec<PaintOp>);

impl DockPainter for Recorder {
    type Error = Infallible;

    fn paint_floating_frame(
        &mut self,
        _: SurfaceId,
        floating: &SolvedFloating,
    ) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Floating(floating.id));
        Ok(())
    }

    fn paint_tabs_chrome(
        &mut self,
        _: SurfaceId,
        _: &SolvedTabs,
        _: Option<&SolvedTabStrip>,
    ) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Tabs);
        Ok(())
    }

    fn paint_pane(&mut self, placement: PanePlacement) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Pane(placement.item));
        Ok(())
    }

    fn paint_overlay(&mut self, _: SurfaceId, _: &SolvedOverlay) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Overlay);
        Ok(())
    }

    fn paint_popup(&mut self, _: SurfaceId, _: &SolvedOpenPopup) -> Result<(), Self::Error> {
        self.0.push(PaintOp::Popup);
        Ok(())
    }
}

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
        f64::from(float_pane.layout_bounds.x + 12.0),
        f64::from(float_pane.layout_bounds.y + float_pane.layout_bounds.height - 12.0),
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
            .item,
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
            let scroll_edge = DockPointerButton {
                device: InputDeviceId(2),
                pointer: PointerId::Touch(7),
                button: PointerButton::Primary,
            };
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
        .find(|t| t.item == Some(MAIN))
        .copied()
        .unwrap();
    let start = LogicalPoint::new(
        f64::from(tab.bounds.x + 12.0),
        f64::from(tab.bounds.y + tab.bounds.height * 0.5),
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

fn tab_center(surface: &SolvedSurface, item: ItemId) -> LogicalPoint {
    let bounds = surface
        .tabs()
        .iter()
        .find(|tab| tab.item == Some(item))
        .unwrap()
        .bounds;
    LogicalPoint::new(
        f64::from(bounds.x + bounds.width * 0.5),
        f64::from(bounds.y + bounds.height * 0.5),
    )
    .unwrap()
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
        .find(|tab| tab.item == Some(sibling))
        .unwrap();
    let target = LogicalPoint::new(
        f64::from(target.bounds.x + target.bounds.width * 0.75),
        f64::from(target.bounds.y + target.bounds.height * 0.5),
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
        .find(|tab| tab.item == Some(MAIN))
        .unwrap();
    let second = actual
        .tabs()
        .iter()
        .find(|tab| tab.item == Some(sibling))
        .unwrap();
    assert_eq!(first.tabs_node, second.tabs_node);
    assert!(first.bounds.x > second.bounds.x);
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
        .find(|tab| tab.item.is_some() && !tab.selected)
        .unwrap();
    let point = [
        tab.bounds.x + tab.bounds.width * 0.5,
        tab.bounds.y + tab.bounds.height * 0.5,
    ];
    let dwell = Duration::from_millis(180);
    let mut spring = TabSpringLoad::new(dwell);
    assert_eq!(spring.update(&initial, true, Some(point), dwell / 2), None);
    assert_eq!(spring.update(&with_popup, true, Some(point), dwell), None);
    assert_eq!(spring.update(&initial, true, Some(point), dwell / 2), None);
    assert_eq!(
        spring.update(&initial, true, Some(point), dwell / 2),
        tab.item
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
    let edge = DockPointerButton {
        pointer: PointerId::Touch(7),
        ..PointerButton::Primary.into()
    };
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
    assert_eq!(island.pane_hit(point).unwrap().0.item, FRONT);
    assert_eq!(island.panes().last().unwrap().item, FRONT);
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
        let menu = &frame.popup().unwrap().menu;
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
        matches!(frame.hit_test(overlap),Some(SurfaceHit::Pane{placement,..}) if placement.item == FRONT)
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
        matches!(after.hit_test(overlap),Some(SurfaceHit::Pane{placement,..}) if placement.item == FLOAT)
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
