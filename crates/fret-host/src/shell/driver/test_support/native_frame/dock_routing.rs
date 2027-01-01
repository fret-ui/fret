use accesskit::{Action, ActionRequest};
use dockspace::{Axis, DockLayout, DockNode, ItemId, TabKey};
use fret_core::text::TextLayoutCache;
use fret_core::{
    ActionId, InputDeviceId, NodeKind, NodeStyle, PointerButton, PointerId, UiTree,
    behaviors::KeepLifecycle,
};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_render::{DrawCmd, DrawList};

use super::accessibility::Consumer;
use super::helpers::SURFACE;
use crate::SurfaceId;
use crate::session::{
    HostApp, HostSession, HostedSurface, SurfaceCoordinates,
    docking::{DockA11yChrome, DockChromeAction},
};

const SIBLING: SurfaceId = SurfaceId(2);

fn empty_surface() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn session(layout: DockNode) -> HostSession {
    let button = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        );
        tree.set_click_action(root, Some(ActionId(7)));
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut host =
        HostSession::new_with_fonts(Default::default(), button(), crate::FontPolicy::BundledOnly);
    assert!(host.add_tab(SIBLING, button(), KeepLifecycle::Keep));
    host.set_dockspace(DockLayout::single(layout)).unwrap();
    host
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn header_slots_survive_metric_changes_and_invalidate_cached_headers() {
    use fret_dockspace::dockspace_chrome::{HeaderActionId, HeaderActionSlot};
    let items = [SURFACE, SIBLING].map(|s| ItemId::try_new(s.0).unwrap());
    let mut host = session(DockNode::tabs(items));
    let group = host.dock_tabs_node(SURFACE).unwrap();
    let prepare = |host: &mut HostSession| {
        host.dock
            .as_mut()
            .unwrap()
            .prepare(&(), &mut host.text, [800., 600.], 1.)
            .unwrap()
    };
    let before = prepare(&mut host);
    let action = HeaderActionId::Pin;
    host.set_dock_header_actions(group, &[], &[HeaderActionSlot::new(action, 24., 1)])
        .unwrap();
    let after = prepare(&mut host);
    assert!(before.strip(group).unwrap().action_bounds(action).is_none());
    assert_eq!(
        after
            .strip(group)
            .unwrap()
            .action_bounds(action)
            .unwrap()
            .max()
            .x(),
        800.
    );
    let metrics = crate::session::DockMetrics {
        direction: dockspace::LayoutDirection::Rtl,
        ..Default::default()
    };
    host.set_dock_chrome(None, metrics).unwrap();
    let rtl = prepare(&mut host);
    assert_eq!(
        rtl.strip(group).unwrap().action_bounds(action).unwrap().x(),
        0.
    );
    host.set_dock_header_actions(group, &[], &[]).unwrap();
    assert!(
        prepare(&mut host)
            .strip(group)
            .unwrap()
            .action_bounds(action)
            .is_none()
    );
}

fn publish_accessibility(host: &mut HostSession, focused: SurfaceId) {
    let dock = host.dock.as_mut().unwrap();
    let frame = dock.presented.as_ref().unwrap();
    let panes: Vec<_> = frame
        .surface
        .panes()
        .iter()
        .map(|&pane| (dock.surface(pane.item()), pane))
        .collect();
    dock.a11y.publish_with_chrome(
        (
            &panes,
            Some(DockA11yChrome {
                surface: &frame.surface,
                dock: &dock.dock,
                bindings: &dock.bindings,
            }),
            |_| true,
        ),
        Some(focused),
        frame.mapping,
        (&mut host.surfaces, &mut host.text, &mut ()),
        std::time::Instant::now(),
        |_| {},
    );
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn single_tab_floating_pane_paints_its_title_and_offers_close() {
    use crate::session::{
        docking::dock_metrics,
        driver::dock_paint::{DockPalette, Painter},
    };
    use dockspace::{CloseOutcome, CloseScope};
    use fret_dockspace::{PointerRoute, SurfaceHit, dockspace_chrome::TabStripHit};

    struct App;
    impl HostApp for App {
        fn pane_title(&self, surface: SurfaceId) -> Option<&str> {
            Some(if surface == SIBLING {
                "Floating tools"
            } else {
                ""
            })
        }
    }

    let [main, floating] = [SURFACE, SIBLING].map(|s| ItemId::try_new(s.0).unwrap());
    let mut host = session(DockNode::tabs([main, floating]));
    assert_eq!(host.text.register_font_bytes(ttf_noto_sans::REGULAR), 1);
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let dock = host.dock.as_mut().unwrap();
    dock.float(SIBLING).unwrap();
    let frame = dock
        .prepare(
            &App,
            &mut host.text,
            mapping.logical_size(),
            mapping.scale(),
        )
        .unwrap();
    let tabs = &frame.layout().contained[0].tree.tabs[0];
    let key = TabKey::Item(floating);
    let strip = frame
        .strip(tabs.node)
        .expect("the floating tab bar is visible");
    let [tab] = strip.tabs.as_slice() else {
        panic!("expected one visible floating tab");
    };
    assert_eq!(tab.key, key);
    assert_eq!(dock.titles.title(&tabs.members[0]), "Floating tools");
    let close = tab.close_bounds().unwrap().center();
    assert!(matches!(
        frame.hit_test(close),
        Some(SurfaceHit::TabStrip { hit: TabStripHit::TabClose(hit), .. }) if hit == key
    ));

    let mut list = DrawList::new();
    fret_dockspace::paint_surface(
        &frame,
        &mut Painter {
            list: &mut list,
            text: &mut host.text,
            titles: &mut dock.titles,
            strips: frame.strips(),
            layout: Some(frame.layout()),
            scale: mapping.scale(),
            palette: DockPalette::from_environment(None, false),
            #[cfg(feature = "backend-cpu")]
            chrome: None,
            pane: |_: fret_dockspace::PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| {
                Ok(())
            },
        },
    )
    .unwrap();
    assert!(list.glyphs().iter().any(|glyph| glyph.key.glyph_id != 0));
    assert!(list.commands().iter().any(|cmd| matches!(cmd,
        DrawCmd::GlyphRun { source: fret_render::GlyphRunSource::Icon { bounds, .. }, .. }
            if bounds.contains(close.x() as f32, close.y() as f32)
    )));

    dock.present_for_test(frame, mapping).unwrap();
    dock.a11y.set_active(true);
    publish_accessibility(&mut host, SIBLING);
    let dock = host.dock.as_mut().unwrap();
    let action = DockChromeAction::CloseTab { key };
    let node = dock.a11y.published_chrome_node(action).unwrap();
    assert_eq!(dock.published_chrome_action(node), Some(action));

    let frame = &dock.presented.as_ref().unwrap().surface;
    let (route, press) = dock
        .input
        .pointer_down(
            &mut dock.dock,
            &mut dock.chrome,
            frame,
            close,
            PointerButton::Primary,
            crate::session::PointerClearance::Unobstructed,
            &dock_metrics(),
        )
        .unwrap();
    assert_eq!(route, PointerRoute::Dock);
    assert!(press.manipulating);
    assert!(press.close_outcome.is_none());
    assert!(dock.is_item_open(floating));
    let release = dock
        .input
        .pointer_up(
            &mut dock.dock,
            &mut dock.chrome,
            frame,
            close,
            PointerButton::Primary,
            &dock_metrics(),
        )
        .unwrap();
    let Some(CloseOutcome::Pending(plan)) = release.close_outcome else {
        panic!("the close button must request approval");
    };
    assert_eq!(plan.scope, CloseScope::Item(floating));
    assert!(dock.is_item_open(floating));
}

#[test]
fn floating_resize_uses_the_last_presented_viewport() {
    use crate::session::docking::dock_metrics;
    use dockspace::{LogicalPoint, LogicalRect, ResizeEdge};
    use fret_dockspace::PointerRoute;

    let [main, floating] = [SURFACE, SIBLING].map(|s| ItemId::try_new(s.0).unwrap());
    for present_shrink in [false, true] {
        let mut host = session(DockNode::tabs([main, floating]));
        let dock = host.dock.as_mut().unwrap();
        dock.float(SIBLING).unwrap();
        let before = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
        let after = SurfaceCoordinates::new([160, 600], 1.0, 1.0).mapping();
        let frame = dock
            .prepare(&(), &mut host.text, before.logical_size(), before.scale())
            .unwrap();
        let original_x = frame.layout().contained[0].outer_bounds.x();
        dock.present_for_test(frame, before).unwrap();
        let candidate = dock
            .prepare(&(), &mut host.text, after.logical_size(), after.scale())
            .unwrap();
        assert!(candidate.layout().contained[0].outer_bounds.x() < original_x);
        if present_shrink {
            dock.present_for_test(candidate, after).unwrap();
        }

        let frame = &dock.presented.as_ref().unwrap().surface;
        let floating = &frame.layout().contained[0];
        let origin = floating
            .resize_edges
            .iter()
            .find(|slot| slot.edge == ResizeEdge::Bottom && slot.operable)
            .unwrap()
            .hit_bounds
            .center();
        let metrics = dock_metrics();
        let (route, press) = dock
            .input
            .pointer_down(
                &mut dock.dock,
                &mut dock.chrome,
                frame,
                origin,
                PointerButton::Primary,
                crate::session::PointerClearance::Unobstructed,
                &metrics,
            )
            .unwrap();
        assert_eq!(route, PointerRoute::Dock);
        assert!(press.manipulating);
        let delta = 12.0;
        let end = LogicalPoint::new(origin.x(), origin.y() + delta).unwrap();
        dock.input
            .pointer_up(
                &mut dock.dock,
                &mut dock.chrome,
                frame,
                end,
                PointerButton::Primary,
                &metrics,
            )
            .unwrap();

        let bounds = floating.outer_bounds;
        assert_eq!(
            dock.dock.floating_bounds(frame.surface(), floating.id),
            Some(
                LogicalRect::new(
                    bounds.x(),
                    bounds.y(),
                    bounds.width(),
                    bounds.height() + delta
                )
                .unwrap()
            ),
            "floating resize jumped with present_shrink = {present_shrink}"
        );
    }
}

#[test]
fn window_blur_stops_wheel_glides_in_both_visible_panes() {
    use fret_core::{
        input::PointerPhase,
        layout::{LayoutPass, Length, Overflow, ViewportMetrics},
    };
    let panes = [SURFACE, SIBLING].map(|id| DockNode::pane(ItemId::try_new(id.0).unwrap()));
    let pane = || {
        let mut tree = UiTree::new();
        let style = |height| {
            NodeStyle::default().with(|s| {
                s.width = Length::Px(100.);
                s.height = Length::Px(height);
                s.flex_shrink = 0.;
            })
        };
        let root = tree.spawn(
            NodeKind::Box,
            style(100.).with(|s| s.overflow_y = Overflow::Scroll),
        );
        tree.spawn_child(root, NodeKind::Box, style(300.)).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut host =
        HostSession::new_with_fonts(Default::default(), pane(), crate::FontPolicy::BundledOnly);
    assert!(host.add_tab(SIBLING, pane(), KeepLifecycle::Keep));
    host.set_dockspace(DockLayout::single(
        DockNode::equal_split(Axis::Horizontal, panes).unwrap(),
    ))
    .unwrap();
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
        .unwrap();
    dock.present_for_test(frame, mapping).unwrap();
    for id in [SURFACE, SIBLING] {
        let (ui, _) = host.surfaces.get_mut(&id).unwrap();
        assert_eq!(ui.tree.scroll_limit(ui.root)[1], 200.);
        ui.tree.set_wheel_glide(ui.root, true);
        let event =
            PointerPhase::Wheel([0., 24.], Default::default()).at(PointerId::Mouse, [10.; 2]);
        assert!(
            ui.tree
                .dispatch(ui.root, event, Default::default())
                .consumed
        );
        assert_eq!(ui.tree.wheel_glide_target_f64(ui.root, 1), Some(24.));
    }
    host.blur_window_scroll(crate::HostWindowId::PRIMARY);
    for id in [SURFACE, SIBLING] {
        let ui = &host.surfaces[&id].0;
        assert_eq!(ui.tree.wheel_glide_target_f64(ui.root, 1), None);
        assert_eq!(ui.tree.scroll_offset(ui.root)[1], 0.);
    }
}

#[test]
fn dropped_candidate_preserves_published_pane_routes_and_defers_focus() {
    let [visible, hidden] = [SURFACE, SIBLING].map(|surface| ItemId::try_new(surface.0).unwrap());
    let mut host = session(DockNode::tabs([visible, hidden]));
    let [old_tree, new_tree] = [SURFACE, SIBLING].map(|surface| host.surfaces[&surface].0.tree_id);
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let dock = host.dock.as_mut().unwrap();
    let first = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
        .unwrap();
    let tabs_node = first.layout().all_tabs().next().unwrap().node;
    dock.present_for_test(first, mapping).unwrap();
    dock.a11y.set_active(true);
    publish_accessibility(&mut host, SURFACE);

    let dock = host.dock.as_mut().unwrap();
    let action = DockChromeAction::ActivateTab {
        tabs_node,
        key: TabKey::Item(hidden),
    };
    let chrome_node = dock.a11y.published_chrome_node(action).unwrap();
    assert_eq!(dock.published_chrome_action(chrome_node), Some(action));
    assert_eq!(dock.published_pane(old_tree, &host.surfaces), Some(SURFACE));

    dock.show(SIBLING).unwrap();
    let candidate = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
        .unwrap();
    assert!(candidate.placement(hidden).is_some());
    assert!(candidate.placement(visible).is_none());
    assert_eq!(dock.pending_focus, Some(hidden));
    assert_eq!(dock.presented_focus_request(), None);
    assert_eq!(dock.published_chrome_action(chrome_node), None);
    assert_eq!(dock.published_pane(old_tree, &host.surfaces), Some(SURFACE));
    assert_eq!(dock.published_pane(new_tree, &host.surfaces), None);

    let (ui, _) = host.surfaces.get_mut(&SURFACE).unwrap();
    let bridge = &dock.a11y.panes[&SURFACE].bridge;
    let request = ActionRequest {
        action: Action::Click,
        target_tree: old_tree,
        target_node: bridge.published_id(ui.root).unwrap(),
        data: None,
    };
    assert!(ui.accessibility_action(SURFACE, &mut (), bridge, request));

    let next = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
        .unwrap();
    dock.present_for_test(next, mapping).unwrap();
    assert_eq!(dock.presented_focus_request(), Some(SIBLING));
    assert_eq!(dock.published_pane(old_tree, &host.surfaces), None);
    assert_eq!(dock.published_pane(new_tree, &host.surfaces), None);
    publish_accessibility(&mut host, SIBLING);
    let dock = host.dock.as_ref().unwrap();
    assert_eq!(dock.published_pane(new_tree, &host.surfaces), Some(SIBLING));
}

#[test]
fn middle_pane_capture_survives_primary_and_other_device_releases() {
    let [origin, adjacent] = [SURFACE, SIBLING].map(|surface| ItemId::try_new(surface.0).unwrap());
    let mut host = session(
        DockNode::equal_split(Axis::Horizontal, [origin, adjacent].map(DockNode::pane)).unwrap(),
    );
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
        .unwrap();
    let placement = frame.placement(origin).unwrap();
    let adjacent_bounds = frame.placement(adjacent).unwrap().layout_bounds();
    dock.present_for_test(frame, mapping).unwrap();
    let contact = (InputDeviceId(1), PointerId::Mouse);
    let other_device = (InputDeviceId(2), PointerId::Mouse);
    let primary = Some(PointerButton::Primary);
    let middle = Some(PointerButton::Middle);

    dock.update_pane_capture(contact, origin, [20.0, 20.0], middle);
    assert!(dock.release_pane_capture(contact, primary).is_none());
    assert!(dock.release_pane_capture(other_device, middle).is_none());

    let point = [adjacent_bounds.x + 20.0, adjacent_bounds.y + 20.0];
    assert_eq!(dock.mouse_pane_hit(point).unwrap().0, SIBLING);
    let local = placement.captured_point(point);
    dock.update_pane_capture(contact, origin, local, primary);
    let primary_capture = dock.release_pane_capture(contact, primary).unwrap();
    assert_eq!(primary_capture.placement(), placement);
    assert!(dock.captures[&contact].owns(PointerButton::Middle));
    let middle_capture = dock.release_pane_capture(contact, middle).unwrap();
    assert_eq!(middle_capture.placement(), placement);
    assert_eq!(middle_capture.local(), local);
    assert!(!dock.captures.contains_key(&contact));
}

#[test]
fn workspace_restore_rebinds_panes_and_keeps_the_default_layout_on_legacy_json() {
    use crate::session::{HostConfig, HostSession};
    use dockspace::{DockLayout, DockNode, ItemId, ItemKeyMap};
    use fret_core::behaviors::KeepLifecycle;

    struct App;
    impl HostApp for App {}

    let session = || {
        HostSession::new_with_fonts(
            HostConfig::default(),
            empty_surface(),
            crate::FontPolicy::BundledOnly,
        )
    };
    let [old_preview, preview] = [SurfaceId(2), SurfaceId(42)];
    let mut original = session();
    assert!(original.add_tab(old_preview, empty_surface(), KeepLifecycle::Keep));
    let document = || {
        let mut keys = ItemKeyMap::new();
        let editor_item = keys.ensure_item("editor");
        let preview_item = keys.ensure_item("preview");
        let tabs = DockNode::tabs([editor_item, preview_item]).with_selected(1);
        let layout = DockLayout::single(tabs);
        (keys, layout, editor_item, preview_item)
    };
    let (keys, layout, editor_item, preview_item) = document();
    assert_eq!(preview_item.get(), old_preview.0);
    assert!(
        original
            .set_dockspace_document(layout, keys, [(editor_item, SURFACE)])
            .is_err()
    );
    let (keys, layout, editor_item, preview_item) = document();
    original
        .set_dockspace_document(
            layout,
            keys,
            [(editor_item, SURFACE), (preview_item, old_preview)],
        )
        .unwrap();
    let saved = original.snapshot_workspace().unwrap();

    let mut restored = session();
    assert!(restored.add_tab(old_preview, empty_surface(), KeepLifecycle::Keep));
    assert!(restored.add_tab(preview, empty_surface(), KeepLifecycle::Keep));
    restored
        .set_dockspace(DockLayout::single(DockNode::pane(
            ItemId::try_new(SURFACE.0).unwrap(),
        )))
        .unwrap();
    let lookup = |key: &str| match key {
        "editor" => Some(SURFACE),
        "preview" => Some(preview),
        _ => None,
    };
    for version in [1, 2] {
        let old = serde_json::json!({
            "schema_version": version,
            "windows": [{
                "mode": "windowed",
                "size": [800, 600],
                "active": "preview",
                "layout": {"kind": "tabs", "panels": ["editor", "preview"], "active": "preview"},
            }],
        });
        assert!(
            restored
                .restore_dockspace_document(old.to_string().as_bytes(), lookup)
                .is_err()
        );
        assert_eq!(restored.dock.as_ref().unwrap().open_surfaces(), [SURFACE]);
    }
    restored.restore_dockspace_document(&saved, lookup).unwrap();

    let dock = restored.dock.as_mut().unwrap();
    let solved = dock
        .prepare(&App, &mut restored.text, [800.0, 600.0], 1.0)
        .unwrap();
    let mapping = crate::session::SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    dock.present_for_test(solved, mapping).unwrap();
    assert_eq!(dock.open_surfaces(), [SURFACE, preview]);
    assert!(dock.placement(preview).is_some());
    assert!(dock.placement(old_preview).is_none());
    assert!(dock.placement(SURFACE).is_none());
    assert!(restored.window_for_surface(old_preview).is_none());
}

#[test]
fn dock_chrome_publishes_tablist_tabs_close_and_overflow_actions() {
    use std::collections::HashMap;
    use std::time::Instant;

    use accesskit::Role;
    use dockspace::{
        DockLayout, DockNode, DockPolicy, Dockspace, ItemId, LayoutDirection, LogicalRect,
    };
    use fret_core::behaviors::KeepLifecycle;
    use fret_dockspace::{DockChromeState, StaticMetrics, TabLabelMeasurer, TabTextNodes};

    use crate::session::{
        SurfaceCoordinates, Surfaces,
        docking::{DockA11yChrome, DockAccessibility, DockChromeAction},
    };

    let s1 = SurfaceId(10);
    let s2 = SurfaceId(11);
    let s3 = SurfaceId(12);
    let s4 = SurfaceId(13);
    let items = [s1, s2, s3, s4].map(|s| ItemId::try_new(s.0).unwrap());
    let hidden = ItemId::const_new::<14>();
    let mut dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs(items.into_iter().chain([hidden]))),
        DockPolicy::default(),
    )
    .unwrap();
    let mut chrome = DockChromeState::new();
    assert!(dock.set_item_visibility(hidden, false).unwrap());
    let pinned = TabKey::Item(items[0]);
    dock.pin_tab(dock.item_location(items[0]).unwrap().node, pinned)
        .unwrap();
    chrome.strip_config.min_tab_width = 120.0;
    chrome.strip_config.max_tab_width = 120.0;
    let mut text = TextLayoutCache::new();
    let mut titles = TabTextNodes::new();
    let text_style = fret_core::text::TextStyle::default();
    let style = text_style.resolve(fret_core::layout::Direction::Ltr, None, 14.0);
    let mut measurer = TabLabelMeasurer::new(&mut text, &mut titles, style, 1.0);
    // Narrow 260px viewport forces tabs 3..4 to overflow and exposes the overflow trigger button.
    let solved = chrome
        .solve(
            &dock,
            dock.primary_surface(),
            LogicalRect::new(0.0, 0.0, 260.0, 200.0).unwrap(),
            LayoutDirection::Ltr,
            &StaticMetrics::default(),
            &mut measurer,
        )
        .unwrap();

    let mut surfaces = Surfaces::from([
        (s1, (Box::new(empty_surface()), KeepLifecycle::Keep)),
        (s2, (Box::new(empty_surface()), KeepLifecycle::Keep)),
        (s3, (Box::new(empty_surface()), KeepLifecycle::Keep)),
        (s4, (Box::new(empty_surface()), KeepLifecycle::Keep)),
    ]);
    let panes: Vec<_> = solved
        .panes()
        .iter()
        .copied()
        .map(|pane| (SurfaceId(pane.item().get()), pane))
        .collect();
    let mapping = SurfaceCoordinates::new([260, 200], 1.0, 1.0).mapping();
    let bindings = HashMap::new();
    let mut a11y = DockAccessibility::default();
    a11y.set_active(true);
    let mut updates = Vec::new();
    a11y.publish_with_chrome(
        (
            &panes,
            Some(DockA11yChrome {
                surface: &solved,
                dock: &dock,
                bindings: &bindings,
            }),
            |_| true,
        ),
        Some(s1),
        mapping,
        (&mut surfaces, &mut text, &mut ()),
        Instant::now(),
        |update| updates.push(update),
    );

    let root_update = updates
        .iter()
        .find(|u| u.tree_id == accesskit::TreeId::ROOT && !u.nodes.is_empty())
        .expect("root accesskit update with dock chrome");
    let tablists: Vec<_> = root_update
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::TabList)
        .collect();
    let tabs: Vec<_> = root_update
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::Tab)
        .collect();
    let buttons: Vec<_> = root_update
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::Button)
        .collect();

    assert_eq!(tablists.len(), 1);
    assert_eq!(
        tabs.len(),
        4,
        "visible tabs including overflowed members must be exposed to AT"
    );
    assert!(
        a11y.published_chrome_node(DockChromeAction::CloseTab { key: pinned })
            .is_none()
    );
    let group = dock.item_location(hidden).unwrap().node;
    let key = TabKey::Item(hidden);
    assert!(
        a11y.published_chrome_node(DockChromeAction::ActivateTab {
            tabs_node: group,
            key
        })
        .is_none()
    );
    assert!(
        a11y.published_chrome_node(DockChromeAction::CloseTab { key })
            .is_none()
    );
    assert!(
        tabs.iter()
            .any(|(_, node)| node.is_selected() == Some(true))
    );
    assert!(tabs.iter().all(|(id, _)| matches!(
        a11y.chrome_action(*id),
        Some(DockChromeAction::ActivateTab { .. })
    )));
    assert!(buttons.iter().any(|(id, node)| {
        node.label() == Some("More tabs")
            && matches!(
                a11y.chrome_action(*id),
                Some(DockChromeAction::ToggleOverflow { .. })
            )
    }));
    assert!(buttons.iter().any(|(id, _)| {
        matches!(
            a11y.chrome_action(*id),
            Some(DockChromeAction::CloseTab { .. })
        )
    }));
}

#[test]
fn dock_modal_projection_withdraws_background_panes_tabs_and_close_actions() {
    use crate::session::{
        HostSession, SurfaceCoordinates,
        docking::{DockA11yChrome, DockChromeAction, DockModalScope},
    };
    use accesskit::{NodeId as AccessId, Role, TreeId};
    use dockspace::{Axis, DockLayout, DockNode, ItemId, TabKey};
    use fret_core::behaviors::KeepLifecycle;

    let surface = || {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let [modal, hidden, background] = [SurfaceId::ROOT, SurfaceId(2), SurfaceId(3)];
    let [modal_item, hidden_item, background_item] =
        [modal, hidden, background].map(|s| ItemId::try_new(s.0).unwrap());
    let mut host = HostSession::new_with_fonts(
        crate::HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    for id in [hidden, background] {
        assert!(host.add_tab(id, surface(), KeepLifecycle::Keep));
    }
    host.set_dockspace(DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([modal_item, hidden_item]),
                DockNode::pane(background_item),
            ],
        )
        .unwrap(),
    ))
    .unwrap();
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
        .unwrap();
    let tabs_node = frame.layout().all_tabs().next().unwrap().node;
    let panes: Vec<_> = frame
        .panes()
        .iter()
        .map(|&pane| (dock.surface(pane.item()), pane))
        .collect();
    let activate = DockChromeAction::ActivateTab {
        tabs_node,
        key: TabKey::Item(hidden_item),
    };
    let close = DockChromeAction::CloseTab {
        key: TabKey::Item(hidden_item),
    };
    let mut consumer = Consumer::default();
    let mut node_ids = None;
    dock.a11y.set_active(true);
    for scope in [
        DockModalScope::Open,
        DockModalScope::Pane(modal),
        DockModalScope::Blocked,
        DockModalScope::Open,
    ] {
        dock.a11y.set_modal_scope(scope);
        let mut root_nodes = Vec::new();
        dock.a11y.publish_with_chrome(
            (
                &panes,
                Some(DockA11yChrome {
                    surface: &frame,
                    dock: &dock.dock,
                    bindings: &dock.bindings,
                }),
                |_| true,
            ),
            Some(background),
            mapping,
            (&mut host.surfaces, &mut host.text, &mut ()),
            std::time::Instant::now(),
            |update| {
                if update.tree_id == TreeId::ROOT && !update.nodes.is_empty() {
                    root_nodes = update
                        .nodes
                        .iter()
                        .map(|(id, node)| (*id, node.role()))
                        .collect();
                }
                consumer.deliver(update);
            },
        );
        let open = scope == DockModalScope::Open;
        assert_eq!(root_nodes.iter().any(|(_, role)| *role == Role::Tab), open);
        assert_eq!(
            root_nodes.iter().any(|(_, role)| *role == Role::Button),
            open
        );
        assert_eq!(
            root_nodes
                .iter()
                .any(|(id, _)| *id == AccessId(background.0)),
            open
        );
        assert_eq!(dock.a11y.panes.contains_key(&background), open);
        assert_eq!(
            dock.a11y.panes.contains_key(&modal),
            scope != DockModalScope::Blocked
        );
        let published = dock
            .a11y
            .published_chrome_node(activate)
            .zip(dock.a11y.published_chrome_node(close));
        if open {
            assert_eq!(
                *node_ids.get_or_insert(published.unwrap()),
                published.unwrap()
            );
        } else {
            assert!(published.is_none());
            let (tab, close) = node_ids.unwrap();
            assert!(dock.a11y.chrome_action(tab).is_none());
            assert!(dock.a11y.chrome_action(close).is_none());
        }
    }
}

#[test]
fn dock_container_show_reveals_clipped_tab_via_ensure_tab_visible() {
    use dockspace::{DockLayout, DockNode, ItemId, LayoutDirection, LogicalRect};
    use fret_core::behaviors::KeepLifecycle;
    use fret_dockspace::{StaticMetrics, TabLabelMeasurer, TabTextNodes};

    use crate::session::HostSession;

    let s1 = SurfaceId::ROOT;
    let s2 = SurfaceId(21);
    let s3 = SurfaceId(22);
    let s4 = SurfaceId(23);
    let mut session = HostSession::new(crate::HostConfig::default(), empty_surface());
    for s in [s2, s3, s4] {
        assert!(session.add_tab(s, empty_surface(), KeepLifecycle::Keep));
    }
    session
        .set_dockspace(DockLayout::single(DockNode::tabs([
            ItemId::try_new(s1.0).unwrap(),
            ItemId::try_new(s2.0).unwrap(),
            ItemId::try_new(s3.0).unwrap(),
            ItemId::try_new(s4.0).unwrap(),
        ])))
        .unwrap();

    let dock = session.dock.as_mut().unwrap();
    dock.chrome.strip_config.min_tab_width = 120.0;
    dock.chrome.strip_config.max_tab_width = 120.0;
    let mut text = TextLayoutCache::new();
    let mut titles = TabTextNodes::new();
    let text_style = fret_core::text::TextStyle::default();
    let style = text_style.resolve(fret_core::layout::Direction::Ltr, None, 14.0);
    let bounds = LogicalRect::new(0.0, 0.0, 260.0, 200.0).unwrap();

    // First solve shows tab 1 (scroll_offset == 0); tab 4 is clipped off the right edge.
    let initial = {
        let mut measurer = TabLabelMeasurer::new(&mut text, &mut titles, style, 1.0);
        dock.chrome
            .solve(
                &dock.dock,
                dock.dock.primary_surface(),
                bounds,
                LayoutDirection::Ltr,
                &StaticMetrics::default(),
                &mut measurer,
            )
            .unwrap()
    };
    let tabs_node = initial.layout().all_tabs().next().unwrap().node;
    assert_eq!(initial.strip(tabs_node).unwrap().scroll_offset, 0.0);

    // Programmatically activating clipped tab 4 marks pending_reveal and scrolls it into view on prepare.
    dock.show(s4).unwrap();
    assert_eq!(dock.pending_reveal, Some(ItemId::try_new(s4.0).unwrap()));
    let empty_app = ();
    let prepared = dock
        .prepare(&empty_app, &mut text, [260.0, 200.0], 1.0)
        .unwrap();
    assert_eq!(dock.pending_reveal, None);
    let strip = prepared.strip(tabs_node).unwrap();
    assert!(
        strip.scroll_offset > 0.0,
        "ensure_tab_visible must advance strip scroll_offset to reveal clipped tab"
    );
    assert!(
        strip
            .tabs
            .iter()
            .any(|tab| tab.key == dockspace::TabKey::Item(ItemId::try_new(s4.0).unwrap())),
        "activated tab must appear in visible strip tabs after reveal"
    );
}

#[test]
fn dock_accessibility_keeps_the_failed_pane_and_publishes_the_healthy_pane() {
    use fret_core::semantics::{SemanticsNode, SemanticsRole};
    use std::time::Instant;

    let ids = [SURFACE, SIBLING];
    let mut host = session(
        DockNode::equal_split(
            Axis::Horizontal,
            ids.map(|id| DockNode::pane(ItemId::try_new(id.0).unwrap())),
        )
        .unwrap(),
    );
    let label = |ui: &mut HostedSurface, label: &str| {
        ui.tree
            .node_mut(ui.root)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.role = SemanticsRole::Status;
                node.label = Some(label.into());
            })))
            .unwrap();
    };
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let tree_ids = ids.map(|id| {
        let (ui, _) = host.surfaces.get_mut(&id).unwrap();
        label(ui, "Published");
        ui.tree_id
    });
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.0)
        .unwrap();
    let panes: Vec<_> = frame
        .panes()
        .iter()
        .map(|&pane| (dock.surface(pane.item()), pane))
        .collect();
    dock.a11y.set_active(true);
    let mut publish = |surfaces: &mut crate::session::Surfaces,
                       failed: Option<SurfaceId>,
                       consumer: &mut Consumer| {
        dock.a11y.publish_with_chrome(
            (
                &panes,
                Some(DockA11yChrome {
                    surface: &frame,
                    dock: &dock.dock,
                    bindings: &dock.bindings,
                }),
                |id| failed != Some(id),
            ),
            Some(SURFACE),
            mapping,
            (surfaces, &mut host.text, &mut ()),
            Instant::now(),
            |update| consumer.deliver(update),
        );
        ids.map(|id| {
            dock.a11y.panes[&id]
                .bridge
                .published_id(surfaces[&id].0.root)
                .unwrap()
        })
    };
    let mut consumer = Consumer::default();
    let nodes = publish(&mut host.surfaces, None, &mut consumer);
    label(
        &mut host.surfaces.get_mut(&SURFACE).unwrap().0,
        "Partial failed update",
    );
    label(
        &mut host.surfaces.get_mut(&SIBLING).unwrap().0,
        "Healthy update",
    );
    assert_eq!(
        publish(&mut host.surfaces, Some(SURFACE), &mut consumer),
        nodes
    );
    let labels = |consumer: &Consumer| {
        std::array::from_fn::<_, 2, _>(|i| {
            consumer
                .tree()
                .state()
                .node_by_tree_local_id(nodes[i], tree_ids[i])
                .unwrap()
                .label()
                .unwrap()
        })
    };
    assert_eq!(labels(&consumer), ["Published", "Healthy update"]);
    label(
        &mut host.surfaces.get_mut(&SURFACE).unwrap().0,
        "Recovered update",
    );
    publish(&mut host.surfaces, None, &mut consumer);
    assert_eq!(labels(&consumer), ["Recovered update", "Healthy update"]);
}

#[test]
fn dropped_chrome_candidate_keeps_modal_fence_until_visibility_commit() {
    use crate::{SurfaceRole, WindowChromeSlots};
    use fret_core::behaviors::{Layer, LayerKind, OpenPresentation};
    struct DocumentBar;
    impl HostApp for DocumentBar {
        fn surface_role(&self, _: SurfaceId) -> SurfaceRole {
            SurfaceRole::Document
        }
    }
    let mut host = session(DockNode::pane(ItemId::try_new(SURFACE.0).unwrap()));
    host.set_window_chrome_slots(WindowChromeSlots::default().with_bottom(SIBLING, 36.))
        .unwrap();
    let mapping = SurfaceCoordinates::new([800, 400], 1., 1.).mapping();
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
        .unwrap();
    dock.present_for_test(frame, mapping).unwrap();
    assert_eq!(
        host.resolved_surface_role(&(), SIBLING),
        SurfaceRole::Utility
    );
    assert_eq!(
        host.resolved_surface_role(&DocumentBar, SIBLING),
        SurfaceRole::Document
    );
    let ui = host.surface_mut(SIBLING).unwrap();
    let panel = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
    ui.tree
        .open_presentation(OpenPresentation::surface(
            ui.root,
            Layer::new(panel, LayerKind::Modal),
        ))
        .unwrap();
    assert_eq!(host.dock_modal_pane(), Some(SIBLING));
    for config in [
        WindowChromeSlots::default(),
        WindowChromeSlots::default().with_bottom(SIBLING, 0.),
    ] {
        host.set_window_chrome_slots(config).unwrap();
        let dock = host.dock.as_mut().unwrap();
        let candidate = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        assert!(candidate.bars.iter().all(Option::is_none));
        drop(candidate);
        assert_eq!(host.dock_modal_pane(), Some(SIBLING));
    }
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
        .unwrap();
    assert_eq!(
        dock.admit_presentation(&frame).unwrap(),
        [None, Some(SIBLING), None]
    );
    dock.commit_presentation(frame, mapping);
    assert!(host.dock_modal_pane().is_none());
    assert!(host.dock.as_ref().unwrap().placement(SIBLING).is_none());
}

#[test]
fn floating_header_click_survives_stacking_changes_and_hides_occluded_actions() {
    use crate::session::{PointerClearance, docking::dock_metrics};
    use dockspace::{DockRoot, DockSurface, FloatingId, FloatingSpec, LogicalRect, RootId};
    use fret_dockspace::dockspace_chrome::{HeaderActionId, HeaderActionSlot};
    let [back, front] = [SURFACE, SIBLING].map(|s| ItemId::try_new(s.0).unwrap());
    let mapping = SurfaceCoordinates::new([800, 600], 1., 1.).mapping();
    for (overlap, external_change) in [(true, false), (false, false), (false, true), (true, true)] {
        let mut host = session(DockNode::tabs([back, front]));
        let mut surface = DockSurface::new(
            dockspace::MAIN_SURFACE,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(back)),
        );
        surface.main = None;
        for (item, x) in [(back, 20.), (front, if overlap { 20. } else { 400. })] {
            surface.floating.push(FloatingSpec::new(
                FloatingId::try_new(item.get()).unwrap(),
                DockRoot::new(RootId::try_new(item.get()).unwrap(), DockNode::pane(item)),
                LogicalRect::new(x, 50., 280., 190.).unwrap(),
            ));
        }
        // Start the overlapping external-raise case with the action on top.
        let starts_on_top = overlap && external_change;
        if starts_on_top {
            surface.floating.reverse();
        }
        host.set_dockspace(DockLayout::new([surface]).unwrap())
            .unwrap();
        let dock = host.dock.as_mut().unwrap();
        let group = dock.dock.item_location(back).unwrap().node;
        let action = HeaderActionId::Pin;
        dock.chrome
            .set_header_actions(group, &[], &[HeaderActionSlot::new(action, 28., 1)]);
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        let point = frame
            .floating_header(FloatingId::try_new(back.get()).unwrap())
            .unwrap()
            .header()
            .action_bounds(action)
            .unwrap()
            .center();
        dock.present_for_test(frame, mapping).unwrap();
        dock.a11y.set_active(true);
        publish_accessibility(&mut host, SURFACE);
        let dock = host.dock.as_mut().unwrap();
        let published = dock
            .a11y
            .published_chrome_node(DockChromeAction::HeaderAction { group, action });
        assert_eq!(published.is_some(), !overlap || starts_on_top);
        if overlap && !starts_on_top {
            continue;
        }
        let frame = &dock.presented.as_ref().unwrap().surface;
        let (_, press) = dock
            .input
            .pointer_down(
                &mut dock.dock,
                &mut dock.chrome,
                frame,
                point,
                PointerButton::Primary,
                PointerClearance::Unobstructed,
                &dock_metrics(),
            )
            .unwrap();
        assert!(press.manipulating);
        assert_eq!(frame.matches(&dock.dock), starts_on_top);
        if external_change {
            assert!(
                dock.dock
                    .bring_floating_to_front(
                        dockspace::MAIN_SURFACE,
                        FloatingId::try_new(front.get()).unwrap()
                    )
                    .unwrap()
            );
        }
        assert!(dock.published_chrome_action(published.unwrap()).is_none());
        let release = dock
            .input
            .pointer_up(
                &mut dock.dock,
                &mut dock.chrome,
                frame,
                point,
                PointerButton::Primary,
                &dock_metrics(),
            )
            .unwrap();
        assert!(frame.matches_geometry(&dock.dock));
        assert_eq!(release.header_action, (!overlap).then_some((group, action)));
        assert_eq!(dock.header_action_visible(group, action), !overlap);
        if overlap {
            // A second click against the same stale frame must not raise the hidden action.
            let (route, _) = dock
                .input
                .pointer_down(
                    &mut dock.dock,
                    &mut dock.chrome,
                    frame,
                    point,
                    PointerButton::Primary,
                    PointerClearance::Unobstructed,
                    &dock_metrics(),
                )
                .unwrap();
            assert_eq!(route, fret_dockspace::PointerRoute::Blocked);
        }
    }
}

#[test]
fn dock_08_accesskit_click_switches_only_the_presented_edge_mode() {
    use crate::session::{
        DockMetrics,
        driver::{Driver, native_shutdown::NoWindows},
    };
    use dockspace::{
        DockRoot, DockSide, DockSurface, EdgeDockMode, EdgeDockSpec, LayoutDirection, RootId,
    };
    let [main, drawer] = [SURFACE, SIBLING].map(|s| ItemId::try_new(s.0).unwrap());
    let mut driver = Driver::new(session(DockNode::tabs([main, drawer])), ());
    for side in [DockSide::Right, DockSide::Bottom] {
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let edge = EdgeDockSpec::new(
                side,
                DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([drawer])),
                160.,
            )
            .with_collapsed_strip(28.)
            .with_open(false);
            let surface = DockSurface::new(
                dockspace::MAIN_SURFACE,
                DockRoot::new(RootId::const_new::<1>(), DockNode::tabs([main])),
            )
            .with_edge_dock(edge);
            let host = &mut driver.session;
            host.set_dockspace(DockLayout::new([surface]).unwrap())
                .unwrap();
            let metrics = DockMetrics {
                direction,
                ..Default::default()
            };
            host.set_dock_chrome(None, metrics).unwrap();
            let mapping = SurfaceCoordinates::new([800, 600], 2., 1.).mapping();
            for mode in [EdgeDockMode::Island, EdgeDockMode::Docked] {
                let host = &mut driver.session;
                let dock = host.dock.as_mut().unwrap();
                let frame = dock
                    .prepare(&(), &mut host.text, mapping.logical_size(), mapping.scale())
                    .unwrap();
                assert!(frame.edge_strip(side).unwrap().mode_bounds.is_some());
                dock.present_for_test(frame, mapping).unwrap();
                dock.a11y.set_active(true);
                publish_accessibility(host, SURFACE);
                let dock = host.dock.as_mut().unwrap();
                let action = DockChromeAction::ToggleEdgeMode { side };
                let target_node = dock.a11y.published_chrome_node(action).unwrap();
                let request = |action| ActionRequest {
                    action,
                    target_tree: accesskit::TreeId::ROOT,
                    target_node,
                    data: None,
                };
                let previous = host.edge_dock_mode(side);
                driver.dispatch_dock_chrome(&NoWindows, true, request(Action::Focus));
                assert_eq!(driver.session.edge_dock_mode(side), previous);
                driver.dispatch_dock_chrome(&NoWindows, true, request(Action::Click));
                assert_eq!(driver.session.edge_dock_mode(side), Some(mode));
                // A second request against stale geometry cannot immediately undo the change.
                driver.dispatch_dock_chrome(&NoWindows, true, request(Action::Click));
                assert_eq!(driver.session.edge_dock_mode(side), Some(mode));

                let present = |host: &mut HostSession, open| {
                    let dock = host.dock.as_mut().unwrap();
                    dock.dock
                        .set_edge_dock_open(dockspace::MAIN_SURFACE, side, open)
                        .unwrap();
                    let frame = dock
                        .prepare(&(), &mut host.text, mapping.logical_size(), mapping.scale())
                        .unwrap();
                    dock.present_for_test(frame, mapping).unwrap();
                    publish_accessibility(host, SURFACE);
                    host.dock
                        .as_ref()
                        .unwrap()
                        .a11y
                        .published_chrome_node(action)
                };
                assert_eq!(present(&mut driver.session, false), Some(target_node));
                assert_eq!(present(&mut driver.session, true), None);
                let replacement = present(&mut driver.session, false).unwrap();
                assert_ne!(replacement, target_node);
                driver.dispatch_dock_chrome(&NoWindows, true, request(Action::Click));
                assert_eq!(driver.session.edge_dock_mode(side), Some(mode));
            }
        }
    }
}
