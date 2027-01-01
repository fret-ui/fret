use super::*;
use crate::session::{SurfaceCoordinates, docking::DockA11yChrome};
use accesskit::{Action, ActionData, ActionRequest, Role, TreeId};
use dockspace::{Axis, DockLayout, DockNode, ItemId, LayoutDirection};
use fret_core::{FocusMode, NodeKind, NodeStyle, UiTree};

struct App;
impl HostApp for App {
    fn pane_sizing(&self, _: SurfaceId) -> Option<dockspace::PaneSizing> {
        Some(
            dockspace::PaneSizing::builder()
                .min_width(120.)
                .min_height(90.)
                .build()
                .unwrap(),
        )
    }
}

fn driver_with_panes(axis: Axis, direction: LayoutDirection, count: u64) -> Driver<App> {
    let pane = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.set_control_focus_mode(root, Some(FocusMode::All));
        assert!(tree.set_focus_in(root, root));
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut session =
        HostSession::new_with_fonts(Default::default(), pane(), crate::FontPolicy::BundledOnly);
    for index in 1..count {
        assert!(session.add_tab(
            SurfaceId(SurfaceId::ROOT.0 + index),
            pane(),
            KeepLifecycle::Keep
        ));
    }
    let pair = DockNode::split(
        axis,
        (0..count)
            .map(|index| SurfaceId(SurfaceId::ROOT.0 + index))
            .map(|sid| (DockNode::pane(ItemId::try_new(sid.0).unwrap()), 1.)),
    )
    .unwrap();
    session.set_dockspace(DockLayout::single(pair)).unwrap();
    session
        .set_dock_chrome(
            None,
            crate::session::docking::DockMetrics {
                direction,
                ..Default::default()
            },
        )
        .unwrap();
    session.dock.as_mut().unwrap().a11y.set_active(true);
    Driver::new(session, App)
}

fn send(
    driver: &mut Driver<App>,
    target_node: accesskit::NodeId,
    action: Action,
    data: Option<ActionData>,
) {
    let ui = &driver.session.surfaces[&SurfaceId::ROOT].0;
    driver.dispatch_dock_chrome(
        &native_shutdown::NoWindows,
        ui.tree.window_has_focus(ui.root),
        ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node,
            data,
        },
    );
}

fn publish(driver: &mut Driver<App>) -> (accesskit::NodeId, accesskit::Node) {
    present(driver, 800);
    refresh(driver).into_iter().next().unwrap()
}

fn present(driver: &mut Driver<App>, width: u32) {
    let session = &mut driver.session;
    let dock = session.dock.as_mut().unwrap();
    let mapping = SurfaceCoordinates::new([width, 600], 1., 1.).mapping();
    let frame = dock
        .prepare(&driver.app, &mut session.text, mapping.logical_size(), 1.)
        .unwrap();
    dock.present_for_test(frame, mapping).unwrap();
    driver.validate_presented_splitter();
}

fn refresh(driver: &mut Driver<App>) -> Vec<(accesskit::NodeId, accesskit::Node)> {
    let session = &mut driver.session;
    let dock = session.dock.as_mut().unwrap();
    let mapping = dock.presented.as_ref().unwrap().mapping;
    let mut dividers = Vec::new();
    dock.a11y.publish_with_chrome(
        (
            &[],
            Some(DockA11yChrome {
                surface: &dock.presented.as_ref().unwrap().surface,
                dock: &dock.dock,
                bindings: &dock.bindings,
            }),
            |_| true,
        ),
        None,
        mapping,
        (&mut session.surfaces, &mut session.text, &mut driver.app),
        Instant::now(),
        |update| {
            dividers.extend(
                update
                    .nodes
                    .into_iter()
                    .filter(|(_, node)| node.role() == Role::Splitter),
            );
        },
    );
    dividers
}

#[test]
fn live_splitter_requests_preserve_logical_direction_constraints_and_pane_focus() {
    for (axis, direction) in [
        (Axis::Horizontal, LayoutDirection::Ltr),
        (Axis::Horizontal, LayoutDirection::Rtl),
        (Axis::Vertical, LayoutDirection::Rtl),
    ] {
        let mut driver = driver_with_panes(axis, direction, 2);
        let (node, initial) = publish(&mut driver);
        let focused =
            |driver: &Driver<App>| driver.session.surfaces[&SurfaceId::ROOT].0.tree.focused();
        let before = focused(&driver).unwrap();
        send(&mut driver, accesskit::NodeId(999), Action::Focus, None);
        send(
            &mut driver,
            node,
            Action::SetValue,
            Some(ActionData::NumericValue(f64::NAN)),
        );
        assert_eq!(focused(&driver), Some(before));
        let resizing = |driver: &mut Driver<App>, enabled| {
            let dock = driver.session.dock.as_mut().unwrap();
            dock.dock.policy_mut().allow_resizing = enabled;
        };
        resizing(&mut driver, false);
        // The previous tree still advertises the old action until publication.
        send(&mut driver, node, Action::Focus, None);
        assert_eq!(focused(&driver), Some(before));
        let (_, disabled) = publish(&mut driver);
        assert!(disabled.is_disabled());
        assert!(!disabled.supports_action(Action::Focus));
        resizing(&mut driver, true);
        send(&mut driver, node, Action::Increment, None);
        assert_eq!(focused(&driver), Some(before));
        let (node, _) = publish(&mut driver);
        send(&mut driver, node, Action::Focus, None);
        assert_eq!(focused(&driver), None);
        let dock = driver.session.dock.as_ref().unwrap();
        assert_eq!(dock.saved_focus.unwrap().1.node(), before);
        assert!(dock.input.focused_splitter().is_some());
        assert_eq!(dock.titles.splitter_focus, dock.input.focused_splitter());
        send(&mut driver, node, Action::Increment, None);
        let version = driver.session.dock.as_ref().unwrap().dock.version();
        send(&mut driver, node, Action::Increment, None);
        assert_eq!(
            driver.session.dock.as_ref().unwrap().dock.version(),
            version,
            "stale presentation"
        );
        let (_, increased) = publish(&mut driver);
        assert!(increased.numeric_value().unwrap() > initial.numeric_value().unwrap());
        let old = initial.bounds().unwrap();
        let new = increased.bounds().unwrap();
        match axis {
            Axis::Horizontal => assert_eq!(
                new.x0 - old.x0,
                if direction == LayoutDirection::Rtl {
                    -8.
                } else {
                    8.
                }
            ),
            Axis::Vertical => assert_eq!(new.y0 - old.y0, 8.),
        }
        send(&mut driver, node, Action::Decrement, None);
        let (_, restored) = publish(&mut driver);
        assert!(
            (restored.numeric_value().unwrap() - initial.numeric_value().unwrap()).abs() < 1e-6
        );
        for target in [0.65, 2., -1.] {
            send(
                &mut driver,
                node,
                Action::SetValue,
                Some(ActionData::NumericValue(target)),
            );
            let (_, updated) = publish(&mut driver);
            let expected = target.clamp(
                initial.min_numeric_value().unwrap(),
                initial.max_numeric_value().unwrap(),
            );
            assert!((updated.numeric_value().unwrap() - expected).abs() < 1e-6);
        }
    }
}
#[test]
fn second_splitter_focus_is_version_neutral_and_delayed_refresh_keeps_presented_values() {
    let mut driver = driver_with_panes(Axis::Horizontal, LayoutDirection::Ltr, 3);
    present(&mut driver, 800);
    let dividers = refresh(&mut driver);
    let second = dividers[1].0;
    let version = driver.session.dock.as_ref().unwrap().dock.version();
    for node in [dividers[0].0, second] {
        send(&mut driver, node, Action::Focus, None);
        assert_eq!(
            driver.session.dock.as_ref().unwrap().dock.version(),
            version
        );
    }
    send(&mut driver, second, Action::Increment, None);
    let dock = driver.session.dock.as_ref().unwrap();
    assert!(dock.dock.version() > version);
    // Only focus may change before presentation. A numeric or bounds change
    // would deliver new root nodes even on a semantics-only refresh.
    assert!(refresh(&mut driver).is_empty());
    present(&mut driver, 800);
    let moved = refresh(&mut driver);
    assert_eq!(moved[1].0, second);
    assert_eq!(moved[0].1.bounds(), dividers[0].1.bounds());
    assert!(moved[1].1.numeric_value() > dividers[1].1.numeric_value());
    send(
        &mut driver,
        second,
        Action::SetValue,
        Some(ActionData::NumericValue(0.6)),
    );
    present(&mut driver, 800);
    let set = refresh(&mut driver);
    assert_eq!(set[1].0, second);
    assert!((set[1].1.numeric_value().unwrap() - 0.6).abs() < 1e-6);
}

#[test]
fn splitter_ids_retire_on_removal_and_reorder_even_at_the_same_ordinal() {
    let mut driver = driver_with_panes(Axis::Horizontal, LayoutDirection::Ltr, 3);
    let (first, _) = publish(&mut driver);
    let dock = driver.session.dock.as_mut().unwrap();
    assert!(
        dock.dock
            .remove_item(ItemId::try_new(SurfaceId::ROOT.0).unwrap())
            .unwrap()
    );
    let (replacement, _) = publish(&mut driver);
    assert_ne!(first, replacement);
    let dock = driver.session.dock.as_mut().unwrap();
    let version = dock.dock.version();
    send(&mut driver, first, Action::Increment, None);
    let dock = driver.session.dock.as_mut().unwrap();
    assert_eq!(dock.dock.version(), version);
    let panes = dock.presented.as_ref().unwrap().surface.panes();
    let nodes: Vec<_> = dock
        .presented
        .as_ref()
        .unwrap()
        .surface
        .layout()
        .all_panes()
        .map(|pane| pane.node)
        .collect();
    assert_eq!(panes.len(), 2);
    dock.dock.swap_nodes(nodes[0], nodes[1]).unwrap();
    let (reordered, _) = publish(&mut driver);
    assert_ne!(reordered, replacement);
    assert_ne!(reordered, first);
    assert!(
        driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .published_chrome_action(replacement)
            .is_none()
    );
}

#[test]
fn delayed_splitter_actions_cannot_reclaim_a_blurred_window() {
    let mut driver = driver_with_panes(Axis::Horizontal, LayoutDirection::Ltr, 2);
    let (node, _) = publish(&mut driver);
    let version = driver.session.dock.as_ref().unwrap().dock.version();
    let ui = &mut driver.session.surfaces.get_mut(&SurfaceId::ROOT).unwrap().0;
    let _ = ui
        .tree
        .dispatch(ui.root, InputEvent::WindowFocus(false), Default::default());
    assert!(!ui.tree.window_has_focus(ui.root));
    let before = ui.tree.focused();
    for (action, data) in [
        (Action::Focus, None),
        (Action::Increment, None),
        (Action::Decrement, None),
        (Action::SetValue, Some(ActionData::NumericValue(0.6))),
    ] {
        send(&mut driver, node, action, data);
        let dock = driver.session.dock.as_ref().unwrap();
        assert_eq!(dock.input.focused_splitter(), None);
        assert_eq!(dock.dock.version(), version);
        assert!(dock.saved_focus.is_none());
        assert_eq!(
            driver.session.surfaces[&SurfaceId::ROOT].0.tree.focused(),
            before
        );
    }
}

#[test]
fn pane_focus_handoff_retires_resize_without_restoring_the_previous_widget() {
    for target in [SurfaceId::ROOT, SurfaceId(SurfaceId::ROOT.0 + 1)] {
        let mut driver = driver_with_panes(Axis::Horizontal, LayoutDirection::Ltr, 2);
        let (node, _) = publish(&mut driver);
        send(&mut driver, node, Action::Focus, None);
        assert!(driver.session.dock.as_ref().unwrap().saved_focus.is_some());
        let ui = &mut driver.session.surfaces.get_mut(&target).unwrap().0;
        let next = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        ui.tree.set_control_focus_mode(next, Some(FocusMode::All));
        ui.tree.append_child(ui.root, next).unwrap();
        assert!(ui.tree.set_focus_in(ui.root, next));
        driver.focus_accessible_pane(&native_shutdown::NoWindows, target);
        driver.sync_splitter_focus();
        let dock = driver.session.dock.as_ref().unwrap();
        assert_eq!(dock.input.focused_splitter(), None);
        assert_eq!(dock.titles.splitter_focus, None);
        assert!(dock.saved_focus.is_none());
        assert!(!dock.dock.has_active_gesture());
        assert_eq!(
            driver.session.surfaces[&target].0.tree.focused(),
            Some(next)
        );
    }
}

#[test]
fn fixed_range_after_shrink_disables_splitter_and_restores_pane_focus() {
    let mut driver = driver_with_panes(Axis::Horizontal, LayoutDirection::Ltr, 2);
    let (node, divider) = publish(&mut driver);
    let before = driver.session.surfaces[&SurfaceId::ROOT]
        .0
        .tree
        .focused()
        .unwrap();
    send(&mut driver, node, Action::Focus, None);
    let dock = driver.session.dock.as_ref().unwrap();
    let frame = &dock.presented.as_ref().unwrap().surface;
    let split = frame.layout().all_splitters().next().unwrap();
    let id = split.id;
    let gap = 800. - split.before_bounds.width() - split.after_bounds.width();
    assert!(divider.supports_action(Action::Focus));
    present(&mut driver, (240. + gap) as u32);
    let fixed = refresh(&mut driver);
    assert!(fixed[0].1.is_disabled());
    let dock = driver.session.dock.as_ref().unwrap();
    let range = dock
        .presented
        .as_ref()
        .unwrap()
        .surface
        .splitter_range(id)
        .unwrap();
    assert_eq!(range.min, range.max);
    assert_eq!(dock.input.focused_splitter(), None);
    assert_eq!(dock.titles.splitter_focus, None);
    assert!(dock.saved_focus.is_none());
    assert_eq!(
        driver.session.surfaces[&SurfaceId::ROOT].0.tree.focused(),
        Some(before)
    );
}
