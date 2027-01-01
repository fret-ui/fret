use super::accessibility::{dock_chrome_node_id, edge_mode_label};
use super::theme::contrast_ratio;
use super::workspace::policy;
use super::*;
use dockspace::{DockNode, DockRoot, DockSurface, FloatingId, FloatingSpec, RootId};

fn floats() -> DockContainer {
    let mut surface = DockSurface::new(
        DOCK_SURFACE,
        DockRoot::new(
            RootId::const_new::<3>(),
            DockNode::tabs([ItemId::const_new::<3>()]),
        ),
    );
    surface.main = None;
    for id in [1, 2] {
        surface.floating.push(FloatingSpec::new(
            FloatingId::try_new(id).unwrap(),
            DockRoot::new(
                RootId::try_new(id).unwrap(),
                DockNode::pane(ItemId::try_new(id).unwrap()),
            ),
            LogicalRect::new(0., 0., 300., 200.).unwrap(),
        ));
    }
    DockContainer::new(
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), policy()).unwrap(),
        None,
        HashMap::new(),
    )
    .unwrap()
}

#[test]
fn no_main_show_and_dock_back_allocate_around_floats_and_reject_atomically() {
    let mut dock = floats();
    dock.show(SurfaceId(3)).unwrap();
    let layout = dock.dock.to_layout();
    let main = layout.surfaces[0].main.as_ref().unwrap();
    assert!(![1, 2].contains(&main.id.get()));
    assert_eq!(layout.surfaces[0].floating.len(), 2);
    let mut dock = floats();
    dock.dock_back(SurfaceId(2)).unwrap();
    let layout = dock.dock.to_layout();
    assert_eq!(layout.surfaces[0].floating.len(), 1);
    assert_ne!(layout.surfaces[0].main.as_ref().unwrap().id.get(), 1);
    let before = format!("{:?}", dock.dock);
    let focus = (dock.pending_focus, dock.pending_reveal);
    assert!(dock.dock_back(SurfaceId(2)).is_err());
    assert_eq!(format!("{:?}", dock.dock), before);
    assert_eq!(focus, (dock.pending_focus, dock.pending_reveal));
    dock.dock_back(SurfaceId(1)).unwrap();
    assert!(dock.dock.to_layout().surfaces[0].floating.is_empty());
}

#[test]
fn last_central_tab_docks_back_and_reopens_in_the_same_root() {
    let item = ItemId::const_new::<1>();
    let surface = SurfaceId(item.get());
    let mut dock = DockContainer::new(
        Dockspace::from_layout(DockLayout::single(DockNode::central_tabs([item])), policy())
            .unwrap(),
        None,
        HashMap::new(),
    )
    .unwrap();
    let original = dock.dock.item_location(item).unwrap();
    for _ in 0..3 {
        dock.float(surface).unwrap();
        assert_ne!(dock.dock.item_location(item).unwrap().root, original.root);
        assert_eq!(dock.dock.main_root(DOCK_SURFACE), Some(original.root));
        assert!(dock.dock.items_in_root(original.root).is_empty());
        dock.dock_back(surface).unwrap();
        assert_eq!(dock.dock.item_location(item), Some(original));
        assert!(dock.dock.to_layout().surfaces[0].floating.is_empty());

        Arc::make_mut(&mut dock.titles.visuals)
            .tabs
            .insert(item, DockTabDecoration::default().with_dirty(true));
        dock.request_close(surface).unwrap();
        let close = dock.pending_closes.pop().unwrap();
        dock.resolve_close_plan(close.request_id, CloseDecision::Allow);
        assert!(!dock.titles.visuals.tabs.contains_key(&item));
        assert!(dock.closing.remove(&surface));
        assert!(dock.dock.item_location(item).is_none());
        assert_eq!(dock.dock.main_root(DOCK_SURFACE), Some(original.root));
        assert!(dock.dock.items_in_root(original.root).is_empty());
        dock.show(surface).unwrap();
        assert_eq!(dock.dock.item_location(item), Some(original));
        assert_eq!(dock.pending_focus, Some(item));
        assert_eq!(dock.pending_reveal, Some(item));
    }
}

#[test]
fn splitter_state_defaults_contrast_with_each_backdrop() {
    for theme in [
        DockChromeTheme::dark(),
        DockChromeTheme::light(),
        DockChromeTheme::high_contrast_dark(),
        DockChromeTheme::high_contrast_light(),
    ] {
        for dragging in [false, true] {
            assert!(contrast_ratio(theme.splitter_highlight(dragging), theme.chrome) >= 3.);
        }
    }
}

#[test]
fn high_contrast_precedes_dock_overrides_and_normal_theme_follows_environment() {
    struct App(Option<DockChromeTheme>);
    impl HostApp for App {
        fn dock_chrome_theme(&self) -> Option<DockChromeTheme> {
            self.0
        }
    }
    let mut dock = floats();
    let mut environment = super::super::HostEnvironment {
        theme: Some(Theme::Light),
        ..Default::default()
    };
    assert_eq!(
        dock.chrome_theme(&App(None), &environment),
        DockChromeTheme::light()
    );
    dock.theme = Some(DockChromeTheme::dark());
    assert_eq!(
        dock.chrome_theme(&App(None), &environment),
        DockChromeTheme::dark()
    );
    assert_eq!(
        dock.chrome_theme(&App(Some(DockChromeTheme::light())), &environment),
        DockChromeTheme::light()
    );
    environment.high_contrast = true;
    assert_eq!(
        dock.chrome_theme(
            &App(Some(DockChromeTheme::studio_slate_dark())),
            &environment
        ),
        DockChromeTheme::from_environment(Some(Theme::Light), true)
    );
    environment.theme = Some(Theme::Dark);
    assert_eq!(
        dock.chrome_theme(&App(Some(DockChromeTheme::light())), &environment),
        DockChromeTheme::from_environment(Some(Theme::Dark), true)
    );
}

#[test]
fn unknown_plugin_prunes_and_reports_without_losing_the_scene() {
    use super::super::HostedSurface;
    use fret_core::{NodeKind, NodeStyle, UiTree, behaviors::KeepLifecycle};
    let pane = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut session =
        HostSession::new_with_fonts(Default::default(), pane(), crate::FontPolicy::BundledOnly);
    assert!(session.add_tab(SurfaceId(2), pane(), KeepLifecycle::Keep));
    let mut keys = ItemKeyMap::new();
    let scene = keys.ensure_item("scene");
    let plugin = keys.ensure_item("plugin");
    session
        .set_dockspace_document(
            DockLayout::single(DockNode::tabs([scene, plugin]).with_selected(1)),
            keys,
            [(scene, SurfaceId::ROOT), (plugin, SurfaceId(2))],
        )
        .unwrap();
    let before = session.snapshot_workspace().unwrap();
    let lookup = |name: &str| (name == "scene").then_some(SurfaceId::ROOT);
    assert!(session.restore_dockspace_document(&before, lookup).is_err());
    assert_eq!(session.snapshot_workspace().unwrap(), before);
    let skipped = session
        .restore_dockspace_document_with_policy(&before, lookup, UnknownPanePolicy::PruneAndReport)
        .unwrap();
    assert_eq!(
        skipped.iter().map(ExternalKey::as_str).collect::<Vec<_>>(),
        ["plugin"]
    );
    assert_eq!(
        session.dock.as_ref().unwrap().open_surfaces(),
        [SurfaceId::ROOT]
    );
}

#[test]
fn escape_discards_the_highlight_without_changing_the_active_tab_or_pane_focus() {
    let ids = [
        ItemId::const_new::<1>(),
        ItemId::const_new::<2>(),
        ItemId::const_new::<3>(),
    ];
    let mut dock = DockContainer::new(
        Dockspace::from_layout(DockLayout::single(DockNode::tabs(ids)), policy()).unwrap(),
        None,
        HashMap::new(),
    )
    .unwrap();
    let node = dock.dock.item_location(ids[0]).unwrap().node;
    dock.pending_focus = Some(ids[0]);
    let before = dock.dock.to_layout();
    dock.chrome
        .open_popup(node, LogicalRect::new(0., 0., 32., 32.).unwrap());
    dock.popup_highlight = Some(TabKey::Item(ids[2]));
    dock.titles.focus = Some((
        node,
        fret_dockspace::dockspace_chrome::TabStripHit::OverflowMenu,
    ));
    dock.dismiss_overflow();
    assert_eq!(before, dock.dock.to_layout());
    assert_eq!(dock.pending_focus, Some(ids[0]));
    assert!(!dock.chrome.has_open_popup());
    assert_eq!(dock.popup_highlight, None);
    assert_eq!(dock.titles.focus, None);
}

#[test]
fn pane_constraints_are_sampled_once_and_owned_by_the_presented_frame() {
    use dockspace::{Axis, LayoutMetrics, PaneSizing};
    use std::cell::Cell;
    struct App {
        inspector: SurfaceId,
        minimum: f64,
        calls: Cell<usize>,
    }
    impl HostApp for App {
        fn pane_sizing(&self, surface: SurfaceId) -> Option<PaneSizing> {
            self.calls.set(self.calls.get() + 1);
            (surface == self.inspector).then(|| {
                PaneSizing::builder()
                    .min_width(self.minimum)
                    .max_width(500.)
                    .min_height(160.)
                    .build()
                    .unwrap()
            })
        }
    }
    let [a, b] = [ItemId::const_new::<1>(), ItemId::const_new::<2>()];
    let split = DockNode::split(
        Axis::Horizontal,
        [(DockNode::pane(a), 0.1), (DockNode::pane(b), 0.9)],
    )
    .unwrap();
    let mut dock = DockContainer::new(
        Dockspace::from_layout(DockLayout::single(split), policy()).unwrap(),
        None,
        HashMap::new(),
    )
    .unwrap();
    let mut app = App {
        inspector: dock.surface(a),
        minimum: 280.,
        calls: Cell::new(0),
    };
    let mut text = TextLayoutCache::new();
    let frame = dock.prepare(&app, &mut text, [1000., 600.], 1.).unwrap();
    let mapping = super::super::SurfaceCoordinates::new([1000, 600], 1., 1.).mapping();
    dock.present_for_test(frame, mapping).unwrap();
    app.minimum = 410.;
    let pending = dock.prepare(&app, &mut text, [1000., 600.], 1.).unwrap();
    let old = &dock.presented.as_ref().unwrap().surface;
    assert_eq!(app.calls.get(), 4);
    assert_eq!(
        old.pane_metrics().pane_sizing(b),
        dock_metrics().pane_sizing
    );
    for (frame, min) in [(old, 280.), (&pending, 410.)] {
        assert_eq!(frame.pane_metrics().pane_sizing(a).width().minimum(), min);
        let width = frame.layout().main.as_ref().unwrap().panes[0]
            .layout_bounds
            .width();
        assert!((width - min).abs() < 0.01);
    }
}

#[test]
fn splitter_publishes_accessible_bounds_range_actions_and_focus() {
    use accesskit::{Action, Orientation, Role};
    for (axis, orientation) in [
        (dockspace::Axis::Horizontal, Orientation::Vertical),
        (dockspace::Axis::Vertical, Orientation::Horizontal),
    ] {
        let pair = DockNode::split(
            axis,
            [ItemId::const_new::<1>(), ItemId::const_new::<2>()].map(|id| (DockNode::pane(id), 1.)),
        )
        .unwrap();
        let mut dock = DockContainer::new(
            Dockspace::from_layout(DockLayout::single(pair), policy()).unwrap(),
            None,
            HashMap::new(),
        )
        .unwrap();
        let mut text = TextLayoutCache::new();
        let frame = dock.prepare(&(), &mut text, [1000., 600.], 1.).unwrap();
        let split = frame.layout().all_splitters().next().unwrap();
        let mapping = super::super::SurfaceCoordinates::new([1000, 600], 1., 1.).mapping();
        dock.a11y.set_active(true);
        dock.a11y.focus_splitter(Some(split.id));
        let mut updates = Vec::new();
        dock.a11y.publish_with_chrome(
            (
                &[],
                Some(DockA11yChrome {
                    surface: &frame,
                    dock: &dock.dock,
                    bindings: &dock.bindings,
                }),
                |_| true,
            ),
            None,
            mapping,
            (&mut Surfaces::default(), &mut text, &mut ()),
            Instant::now(),
            |u| updates.push(u),
        );
        let (id, node) = updates
            .iter()
            .flat_map(|u| &u.nodes)
            .find(|(_, n)| n.role() == Role::Splitter)
            .unwrap();
        assert_eq!(*id, updates.last().unwrap().focus);
        assert_eq!(node.orientation(), Some(orientation));
        assert_eq!(node.bounds(), Some(dock_rect(split.hit_bounds, mapping)));
        let value = node.numeric_value().unwrap();
        assert!(
            node.min_numeric_value().unwrap() < value && value < node.max_numeric_value().unwrap()
        );
        for action in [
            Action::Focus,
            Action::Increment,
            Action::Decrement,
            Action::SetValue,
        ] {
            assert!(node.supports_action(action));
        }
    }
}

#[test]
fn overflow_close_feedback_tracks_leave_reentry_cancel_and_reopen() {
    let mut titles = DockTitles::default();
    let key = TabKey::Item(ItemId::const_new::<1>());
    let close = Some((1, key));
    assert!(titles.update_popup_close(close, Some(true)));
    assert!(titles.clear_hover());
    assert_eq!(titles.popup_hover, None);
    assert_eq!(titles.popup_pressed, close);
    assert!(titles.update_popup_close(close, None));
    assert_eq!(titles.popup_hover, titles.popup_pressed);
    assert!(titles.update_popup_close(Some((2, key)), None));
    assert_ne!(titles.popup_hover, titles.popup_pressed);
    titles.cancel_buttons();
    assert_eq!(titles.popup_pressed, None);
    assert!(titles.clear_hover());
    assert_eq!(titles.popup_hover, None);
}

#[test]
fn overflow_accessibility_tracks_the_presented_row_then_restores_the_strip() {
    use super::super::SurfaceCoordinates;
    let item = ItemId::const_new::<1>();
    let items = [
        item,
        ItemId::const_new::<2>(),
        ItemId::const_new::<3>(),
        ItemId::const_new::<4>(),
    ];
    let mut dock = DockContainer::new(
        Dockspace::from_layout(DockLayout::single(DockNode::tabs(items)), policy()).unwrap(),
        None,
        HashMap::new(),
    )
    .unwrap();
    let group = dock.dock.item_location(item).unwrap().node;
    let mut text = TextLayoutCache::new();
    let mapping = SurfaceCoordinates::new([180, 240], 1., 1.).mapping();
    dock.a11y.set_active(true);
    for opened in [false, true, false] {
        if opened {
            let anchor = dock
                .presented
                .as_ref()
                .unwrap()
                .surface
                .strip(group)
                .unwrap()
                .overflow_menu
                .unwrap();
            dock.chrome.open_popup(group, anchor);
        } else {
            dock.dismiss_overflow();
        }
        let frame = dock
            .prepare(&(), &mut text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        let frame = &dock.presented.as_ref().unwrap().surface;
        let key = TabKey::Item(item);
        let (bounds, close) = if opened {
            let row = frame
                .popup()
                .unwrap()
                .menu()
                .rows
                .iter()
                .find(|row| row.key == key)
                .unwrap();
            (row.visible_bounds.unwrap(), row.close_bounds().unwrap())
        } else {
            let tab = frame
                .strip(group)
                .unwrap()
                .tabs
                .iter()
                .find(|tab| tab.key == key)
                .unwrap();
            (
                tab.visible_bounds,
                tab.close_bounds().unwrap_or(tab.visible_bounds),
            )
        };
        let mut nodes = Vec::new();
        dock.a11y.publish_with_chrome(
            (
                &[],
                Some(DockA11yChrome {
                    surface: frame,
                    dock: &dock.dock,
                    bindings: &dock.bindings,
                }),
                |_| true,
            ),
            None,
            mapping,
            (&mut Surfaces::default(), &mut text, &mut ()),
            Instant::now(),
            |update| nodes.extend(update.nodes),
        );
        for (role, expected) in [(2, bounds), (3, close)] {
            let id = dock_chrome_node_id(role, group, Some(key));
            let node = nodes.iter().find(|entry| entry.0 == id).unwrap();
            assert_eq!(node.1.bounds(), Some(dock_rect(expected, mapping)));
        }
    }
}

#[test]
fn dock_accessibility_preserves_titles_and_describes_visible_header_actions() {
    use super::super::SurfaceCoordinates;
    use accesskit::Role;
    let item = ItemId::const_new::<1>();
    let mut dock = DockContainer::new(
        Dockspace::from_layout(DockLayout::single(DockNode::tabs([item])), policy()).unwrap(),
        None,
        HashMap::new(),
    )
    .unwrap();
    let group = dock.dock.item_location(item).unwrap().node;
    let custom = HeaderActionId::Custom(42);
    dock.chrome.set_header_actions(
        group,
        &[HeaderActionSlot::new(custom, 28., 1)],
        &[HeaderActionSlot::new(HeaderActionId::Pin, 28., 1)],
    );
    let visuals = Arc::make_mut(&mut dock.titles.visuals);
    visuals.set_tab(item, DockTabDecoration::default().with_dirty(true));
    Arc::make_mut(&mut visuals.actions).global.insert(
        custom,
        DockHeaderActionVisual::default().with_label("Default preview"),
    );
    Arc::make_mut(&mut visuals.actions).groups.insert(
        (group, custom),
        DockHeaderActionVisual::default()
            .with_label("Run preview")
            .with_tooltip("Preview scene"),
    );
    let mut text = TextLayoutCache::new();
    let mapping = SurfaceCoordinates::new([480, 180], 1., 1.).mapping();
    let frame = dock
        .prepare(&(), &mut text, mapping.logical_size(), 1.)
        .unwrap();
    dock.present_for_test(frame, mapping).unwrap();
    dock.a11y.set_active(true);
    let frame = &dock.presented.as_ref().unwrap().surface;
    let strip = frame.strip(group).unwrap();
    let mut nodes = Vec::new();
    dock.a11y.publish_with_chrome(
        (
            &[],
            Some(DockA11yChrome {
                surface: frame,
                dock: &dock.dock,
                bindings: &dock.bindings,
            }),
            |_| true,
        ),
        None,
        mapping,
        (&mut Surfaces::default(), &mut text, &mut ()),
        Instant::now(),
        |update| nodes.extend(update.nodes),
    );
    let tab = nodes
        .iter()
        .find(|(_, node)| node.role() == Role::Tab)
        .unwrap();
    assert_eq!(tab.1.label(), Some("Pane"));
    assert_eq!(tab.1.description(), Some("Unsaved changes"));
    for (name, slot) in [
        ("Run preview", strip.leading_actions[0]),
        ("Pin pane", strip.trailing_actions[0]),
    ] {
        let (_, button) = nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name))
            .unwrap();
        assert_eq!(button.role(), Role::Button);
        assert_eq!(button.bounds(), Some(dock_rect(slot.bounds, mapping)));
        assert!(button.supports_action(accesskit::Action::Click));
        if slot.id == custom {
            assert_eq!(button.description(), Some("Preview scene"));
        }
    }
    use super::super::{
        HostedSurface,
        driver::{Driver, native_shutdown::NoWindows},
    };
    #[derive(Default)]
    struct App(Vec<(dockspace::NodeId, HeaderActionId)>);
    impl HostApp for App {
        fn on_dock_header_action(&mut self, node: dockspace::NodeId, action: HeaderActionId) {
            self.0.push((node, action));
        }
    }
    let mut tree = fret_core::UiTree::new();
    let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    let pane = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut host =
        HostSession::new_with_fonts(Default::default(), pane, crate::FontPolicy::BundledOnly);
    let target_node = dock
        .a11y
        .published_chrome_node(DockChromeAction::HeaderAction {
            group,
            action: custom,
        })
        .unwrap();
    #[derive(Debug)]
    struct Wake;
    impl winit::event_loop::EventLoopProxyProvider for Wake {
        fn wake_up(&self) {}
    }
    let (proxy, receiver) = super::super::HostEventProxy::channel(
        winit::event_loop::EventLoopProxy::new(Arc::new(Wake)),
    );
    host.proxy = Some(proxy);
    host.dock = Some(Box::new(dock));
    let mut driver = Driver::new(host, App::default());
    let click = |driver: &mut Driver<App>| {
        driver.dispatch_dock_chrome(
            &NoWindows,
            true,
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target_node,
                target_tree: accesskit::TreeId::ROOT,
                data: None,
            },
        );
    };
    click(&mut driver);
    assert_eq!(driver.app.0, [(group, custom)]);
    let event = receiver.try_recv().unwrap();
    assert!(
        matches!(event, super::super::HostEvent::DockHeaderAction {window: HostWindowId::PRIMARY,node,action} if node==group && action==custom)
    );
    driver.handle_host_event(&NoWindows, event);
    driver
        .session
        .dock
        .as_mut()
        .unwrap()
        .a11y
        .set_modal_scope(DockModalScope::Blocked);
    click(&mut driver);
    let dock = driver.session.dock.as_mut().unwrap();
    dock.a11y.set_modal_scope(DockModalScope::Open);
    dock.chrome.set_header_actions(group, &[], &[]);
    click(&mut driver);
    let dock = driver.session.dock.as_mut().unwrap();
    dock.chrome
        .set_header_actions(group, &[HeaderActionSlot::new(custom, 500., 1)], &[]);
    let hidden = dock
        .prepare(&(), &mut text, mapping.logical_size(), 1.)
        .unwrap();
    assert!(hidden.strip(group).unwrap().action_bounds(custom).is_none());
    dock.present_for_test(hidden, mapping).unwrap();
    click(&mut driver);
    let dock = driver.session.dock.as_mut().unwrap();
    dock.chrome
        .set_header_actions(group, &[HeaderActionSlot::new(custom, 28., 1)], &[]);
    let visible = dock
        .prepare(&(), &mut text, mapping.logical_size(), 1.)
        .unwrap();
    dock.present_for_test(visible, mapping).unwrap();
    dock.dock.config_mut().pane_gap += 1.;
    click(&mut driver);
    assert_eq!(driver.app.0, [(group, custom)]);
    assert!(receiver.try_recv().is_err());
}

#[test]
fn dock_decoration_measurement_and_dirty_edits_are_local() {
    use super::super::{HostedSurface, SurfaceCoordinates};
    use fret_core::behaviors::KeepLifecycle;
    let pane = || {
        let mut tree = fret_core::UiTree::new();
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut host =
        HostSession::new_with_fonts(Default::default(), pane(), crate::FontPolicy::BundledOnly);
    assert!(host.text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    for id in 2..=16 {
        assert!(host.add_tab(SurfaceId(id), pane(), KeepLifecycle::Keep));
    }
    host.set_dockspace(DockLayout::single(DockNode::tabs(
        (1..=16).map(|id| ItemId::try_new(id).unwrap()),
    )))
    .unwrap();
    let group = host.dock_tabs_node(SurfaceId::ROOT).unwrap();
    let mapping = SurfaceCoordinates::new([2400, 180], 1., 1.).mapping();
    let prepare = |host: &mut HostSession| {
        let dock = host.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        let solved = frame.dock.clone();
        dock.present_for_test(frame, mapping).unwrap();
        solved
    };
    let before = prepare(&mut host);
    let width =
        |frame: &SolvedSurface, i: usize| frame.strip(group).unwrap().tabs[i].full_bounds.width();
    let icon = |path: &'static str| {
        fret_render::Icon::new([fret_render::IconPath::new(
            path,
            fret_render::IconStyle::Fill,
        )])
    };
    let decorated = DockTabDecoration::default()
        .with_icon(Some(icon("M0 0H9V9Z")))
        .with_dirty(true);
    host.set_dock_tab_decoration(SurfaceId::ROOT, decorated.clone())
        .unwrap();
    let after = prepare(&mut host);
    assert!(width(&after, 0) > width(&before, 0));
    assert_eq!(width(&after, 1), width(&before, 1));
    host.set_dock_tab_decoration(
        SurfaceId::ROOT,
        decorated.clone().with_icon(Some(icon("M0 0H8V8Z"))),
    )
    .unwrap();
    host.set_dock_group_header_action_visual(
        group,
        HeaderActionId::Pin,
        DockHeaderActionVisual::default().with_tooltip("Pin"),
    );
    assert!(std::ptr::eq(after.layout(), prepare(&mut host).layout()));
    for id in 2..=16 {
        host.set_dock_tab_decoration(SurfaceId(id), decorated.clone())
            .unwrap();
    }
    prepare(&mut host);
    let allocations = allocation_counter::measure(|| {
        for i in 0..64 {
            host.set_dock_tab_decoration(SurfaceId::ROOT, decorated.clone().with_dirty(i % 2 == 1))
                .unwrap();
            host.dock.as_mut().unwrap().commit_visuals();
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn edge_mode_labels_need_no_formatting_allocations_on_redraw() {
    use dockspace::{DockSide, EdgeDockMode};
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            for side in [
                DockSide::Left,
                DockSide::Right,
                DockSide::Top,
                DockSide::Bottom,
            ] {
                for mode in [EdgeDockMode::Docked, EdgeDockMode::Island] {
                    std::hint::black_box(edge_mode_label(side, mode));
                }
            }
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn warm_native_solve_reuses_constraints_titles_and_frame() {
    struct App;
    impl HostApp for App {
        fn pane_sizing(&self, _: SurfaceId) -> Option<dockspace::PaneSizing> {
            Some(
                dockspace::PaneSizing::builder()
                    .min_width(128.)
                    .build()
                    .unwrap(),
            )
        }
    }
    let mut dock = floats();
    let mut text = TextLayoutCache::new();
    let warm = dock.prepare(&App, &mut text, [1200., 800.], 1.).unwrap();
    let metrics = warm.pane_metrics().clone();
    let mapping = super::super::SurfaceCoordinates::new([1200, 800], 1., 1.).mapping();
    dock.present_for_test(warm, mapping).unwrap();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            let frame = dock.prepare(&App, &mut text, [1200., 800.], 1.).unwrap();
            assert_eq!(frame.pane_metrics(), &metrics);
            dock.present_for_test(frame, mapping).unwrap();
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn chrome_scales_mirrors_and_retains_full_cjk_titles() {
    struct App(DockMetrics);
    const TITLE: &str = "很长的工作区标题和详细的场景属性编辑器 · Scene";
    impl HostApp for App {
        fn pane_title(&self, _: SurfaceId) -> Option<&str> {
            Some(TITLE)
        }
        fn dock_metrics(&self) -> Option<DockMetrics> {
            Some(self.0)
        }
    }
    let ids = [ItemId::const_new::<1>(), ItemId::const_new::<2>()];
    let mut dock = DockContainer::new(
        Dockspace::from_layout(DockLayout::single(DockNode::tabs(ids)), policy()).unwrap(),
        None,
        HashMap::new(),
    )
    .unwrap();
    let mut text = TextLayoutCache::new();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for font_scale in [1., 1.5, 2.] {
            let mut app = App(DockMetrics {
                direction,
                font_scale,
                ..Default::default()
            });
            let frame = dock.prepare(&app, &mut text, [1000., 500.], 1.).unwrap();
            let tabs = frame.layout().all_tabs().next().unwrap();
            let strip = frame.strip(tabs.node).unwrap();
            assert_eq!(strip.direction, direction);
            assert_eq!(strip.header_bounds.height(), 32. * f64::from(font_scale));
            assert_eq!(
                strip.tabs[0].full_bounds.x() < strip.tabs[1].full_bounds.x(),
                direction == LayoutDirection::Ltr
            );
            assert_eq!(dock.titles.title(&tabs.members[0]), TITLE);
            assert_eq!(dock.titles.metrics.style().font_size, 13. * font_scale);
            let mapping = super::super::SurfaceCoordinates::new([1000, 500], 1., 1.).mapping();
            dock.a11y.set_active(true);
            let mut labels = Vec::new();
            dock.a11y.publish_with_chrome(
                (
                    &[],
                    Some(DockA11yChrome {
                        surface: &frame,
                        dock: &dock.dock,
                        bindings: &dock.bindings,
                    }),
                    |_| true,
                ),
                None,
                mapping,
                (&mut Surfaces::default(), &mut text, &mut app),
                Instant::now(),
                |update| {
                    labels.extend(
                        update
                            .nodes
                            .into_iter()
                            .filter(|(_, node)| node.role() == accesskit::Role::Tab)
                            .map(|(_, node)| {
                                (node.label().unwrap().to_owned(), node.bounds().unwrap())
                            }),
                    );
                },
            );
            assert_eq!(labels.len(), 2);
            for ((label, bounds), tab) in labels.iter().zip(&strip.tabs) {
                assert_eq!(label, TITLE);
                assert_eq!(*bounds, dock_rect(tab.visible_bounds, mapping));
            }
            for tab in &strip.tabs {
                let close = tab.close_bounds().unwrap();
                assert!(
                    matches!(frame.hit_test(close.center()),Some(fret_dockspace::SurfaceHit::TabStrip{hit:fret_dockspace::dockspace_chrome::TabStripHit::TabClose(key),..}) if key==tab.key)
                );
            }
        }
    }
}
