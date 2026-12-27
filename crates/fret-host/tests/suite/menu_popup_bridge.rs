use dockspace::{DockLayout, DockNode, ItemId};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_base::{BaseRuntime, ControlEvent, ControlInput};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_core::{
    ChangeSource, SeatId,
    behaviors::{Layer, LayerKind, OpenPresentation},
};
use fret_core::{
    FocusMode, NodeId, NodeKind, NodeStyle, PointerFilter, UiTree,
    behaviors::KeepLifecycle,
    layout::{FlexDirection, LayoutPass, Length, ViewportMetrics},
};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_data::{DataStore, parse_blueprint};
use fret_host::{
    AnchoredMenuPopup, HostError, HostSession, HostWindowId, MenuPopupFallback, SurfaceId,
    WindowChromeSlots, session::HostedSurface,
};
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_host::{HostCommand, MenuPopupBridge, MenuPopupPresentation, session::NativePopupPolicy};
use fret_render::Color;
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_render::Rect;

const SCENE: SurfaceId = SurfaceId::ROOT;
const TOP: SurfaceId = SurfaceId(2);
const OVERLAY: SurfaceId = SurfaceId(3);
const FILE_POPUP: SurfaceId = SurfaceId(10);
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
const EDIT_POPUP: SurfaceId = SurfaceId(11);
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
const TOOL_POPUP: SurfaceId = SurfaceId(12);

const SCENE_RGB: [u8; 3] = [26, 36, 50];
const TOP_RGB: [u8; 3] = [18, 86, 90];
const TRIGGER_RGB: [u8; 3] = [34, 124, 130];
const PANEL_RGB: [u8; 3] = [234, 142, 40];
const WINDOW_SIZE: [f32; 2] = [320., 200.];

fn solid([red, green, blue]: [u8; 3]) -> Color {
    Color::from_srgb8(red, green, blue, 255)
}

fn layout_surface(host: &mut HostSession, id: SurfaceId, size: [f32; 2]) {
    let ui = host.surface_mut(id).unwrap();
    ui.tree.layout(LayoutPass::new(ViewportMetrics::new(size)));
}

fn solid_surface(rgb: [u8; 3]) -> HostedSurface {
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.);
            style.height = Length::Percent(100.);
            style.background = solid(rgb);
        }),
    );
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

struct TopBarSurface {
    surface: HostedSurface,
    file_trigger: NodeId,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    edit_trigger: NodeId,
}

fn top_bar_surface() -> TopBarSurface {
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.);
            style.height = Length::Percent(100.);
            style.flex_direction = FlexDirection::Row;
            style.padding.start = Length::Px(16.);
            style.background = solid(TOP_RGB);
        }),
    );
    let file_trigger = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(64.);
                style.height = Length::Px(38.);
                style.background = solid(TRIGGER_RGB);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.node_mut(file_trigger)
        .unwrap()
        .set_key("file")
        .unwrap();
    let edit_trigger = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(64.);
                style.height = Length::Px(38.);
                style.background = solid(TRIGGER_RGB);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.node_mut(edit_trigger)
        .unwrap()
        .set_key("edit")
        .unwrap();
    TopBarSurface {
        surface: HostedSurface::new(tree, Default::default(), Default::default(), root),
        file_trigger,
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        edit_trigger,
    }
}

struct OverlaySurface {
    surface: HostedSurface,
    file_panel: NodeId,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    file_item: NodeId,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    edit_panel: NodeId,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    modal_dialog: NodeId,
}

fn overlay_surface() -> OverlaySurface {
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.);
            style.height = Length::Percent(100.);
            style.pointer_filter = PointerFilter::IgnoreSelf;
        }),
    );
    let file_panel = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(120.);
            style.height = Length::Px(100.);
            style.background = solid(PANEL_RGB);
            style.focus_mode = FocusMode::All;
        }),
    );
    let _file_item = tree
        .spawn_child(
            file_panel,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.);
                style.height = Length::Px(28.);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    let _edit_panel = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(120.);
            style.height = Length::Px(100.);
            style.background = solid(PANEL_RGB);
            style.focus_mode = FocusMode::All;
        }),
    );
    let _modal_dialog = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(140.);
            style.height = Length::Px(80.);
        }),
    );
    OverlaySurface {
        surface: HostedSurface::new(tree, Default::default(), Default::default(), root),
        file_panel,
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        file_item: _file_item,
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        edit_panel: _edit_panel,
        #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
        modal_dialog: _modal_dialog,
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
fn make_session(top: HostedSurface, overlay: HostedSurface) -> HostSession {
    let mut host = HostSession::new(Default::default(), solid_surface(SCENE_RGB));
    assert!(host.add_tab(TOP, top, KeepLifecycle::Keep));
    assert!(host.add_tab(OVERLAY, overlay, KeepLifecycle::Keep));
    host.set_dockspace(DockLayout::single(DockNode::pane(
        ItemId::try_new(SCENE.0).unwrap(),
    )))
    .unwrap();
    host.set_window_chrome_slots(
        WindowChromeSlots::default()
            .with_top(TOP, 38.)
            .with_overlay(OVERLAY),
    )
    .unwrap();
    host.present_dock_layout(
        &(),
        fret_host::session::SurfaceCoordinates::new([320, 200], 1., 1.),
    )
    .unwrap();
    layout_surface(&mut host, TOP, [320., 38.]);
    layout_surface(&mut host, SCENE, [320., 162.]);
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);
    host
}

#[test]
fn rejects_uncommitted_overlay_and_secondary_window_before_presentation() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = HostSession::new(Default::default(), solid_surface(SCENE_RGB));
    assert!(host.add_tab(TOP, top.surface, KeepLifecycle::Keep));
    assert!(host.add_tab(OVERLAY, overlay.surface, KeepLifecycle::Keep));
    host.set_dockspace(DockLayout::single(DockNode::pane(
        ItemId::try_new(SCENE.0).unwrap(),
    )))
    .unwrap();
    host.set_window_chrome_slots(
        WindowChromeSlots::default()
            .with_top(TOP, 38.)
            .with_overlay(OVERLAY),
    )
    .unwrap();
    layout_surface(&mut host, TOP, [320., 38.]);
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);

    // Overlay is only staged in pending_slots (not committed): open_menu_in_overlay must reject.
    assert_eq!(host.overlay_surface(), None);
    let uncommitted = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_overlay_surface(OVERLAY)
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&uncommitted),
        Err(HostError::PopupUnavailable)
    ));

    // Secondary windows cannot borrow the primary window's overlay portal.
    let secondary = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_owner(HostWindowId(2))
        .with_overlay_surface(OVERLAY)
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&secondary),
        Err(HostError::PopupUnavailable)
    ));
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn resolves_anchor_rects_across_top_chrome_bar_bottom_bar_and_dock_panes() {
    use dockspace::Axis;
    use fret_host::session::SurfaceCoordinates;

    const INSPECTOR: SurfaceId = SurfaceId(4);
    const BOTTOM: SurfaceId = SurfaceId(5);

    let top = top_bar_surface();
    let overlay = overlay_surface();

    let mut bottom_tree = UiTree::new();
    bottom_tree.set_reduced_motion(true);
    let bottom_root = bottom_tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.);
            style.height = Length::Percent(100.);
            style.padding.start = Length::Px(8.);
            style.padding.top = Length::Px(2.);
        }),
    );
    let bottom_trigger = bottom_tree
        .spawn_child(
            bottom_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(80.);
                style.height = Length::Px(20.);
            }),
        )
        .unwrap();
    let bottom_surface = HostedSurface::new(
        bottom_tree,
        Default::default(),
        Default::default(),
        bottom_root,
    );

    let make_pane = || {
        let mut tree = UiTree::new();
        tree.set_reduced_motion(true);
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.);
                style.height = Length::Percent(100.);
                style.padding.start = Length::Px(10.);
                style.padding.top = Length::Px(12.);
            }),
        );
        let button = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(50.);
                    style.height = Length::Px(24.);
                }),
            )
            .unwrap();
        (
            HostedSurface::new(tree, Default::default(), Default::default(), root),
            button,
        )
    };
    let (scene_surface, scene_button) = make_pane();
    let (inspector_surface, inspector_button) = make_pane();

    let mut host = HostSession::new(Default::default(), scene_surface);
    assert!(host.add_tab(INSPECTOR, inspector_surface, KeepLifecycle::Keep));
    assert!(host.add_tab(TOP, top.surface, KeepLifecycle::Keep));
    assert!(host.add_tab(BOTTOM, bottom_surface, KeepLifecycle::Keep));
    assert!(host.add_tab(OVERLAY, overlay.surface, KeepLifecycle::Keep));

    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::pane(ItemId::try_new(SCENE.0).unwrap()),
                DockNode::pane(ItemId::try_new(INSPECTOR.0).unwrap()),
            ],
        )
        .unwrap(),
    );
    host.set_dockspace(layout).unwrap();
    host.set_window_chrome_slots(
        WindowChromeSlots::default()
            .with_top(TOP, 38.)
            .with_bottom(BOTTOM, 24.)
            .with_overlay(OVERLAY),
    )
    .unwrap();
    host.present_dock_layout(&(), SurfaceCoordinates::new([400, 240], 1., 1.))
        .unwrap();
    assert_eq!(host.overlay_surface(), Some(OVERLAY));

    layout_surface(&mut host, TOP, [400., 38.]);
    layout_surface(&mut host, BOTTOM, [400., 24.]);
    layout_surface(&mut host, SCENE, [200., 178.]);
    layout_surface(&mut host, INSPECTOR, [200., 178.]);
    layout_surface(&mut host, OVERLAY, [400., 240.]);

    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, TOP, top.file_trigger),
        Some(Rect::new(16., 0., 64., 38.))
    );
    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, TOP, top.edit_trigger),
        Some(Rect::new(80., 0., 64., 38.))
    );
    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, BOTTOM, bottom_trigger),
        Some(Rect::new(8., 218., 80., 20.))
    );

    let scene_rect = host
        .surface_node_window_rect(HostWindowId::PRIMARY, SCENE, scene_button)
        .expect("left dock pane anchor rect");
    let inspector_rect = host
        .surface_node_window_rect(HostWindowId::PRIMARY, INSPECTOR, inspector_button)
        .expect("right dock pane anchor rect");
    assert!(scene_rect.y >= 38. && scene_rect.y + scene_rect.height <= 216.);
    assert!(scene_rect.x >= 10. && scene_rect.x + scene_rect.width <= 200.);
    assert!(inspector_rect.x > scene_rect.x + scene_rect.width);
    assert!(inspector_rect.y >= 38. && inspector_rect.y + inspector_rect.height <= 216.);
    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, SurfaceId(99), top.file_trigger),
        None
    );
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn declarative_bridge_switches_menus_and_replaces_prior_opening() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    let mut bridge = MenuPopupBridge::new(TOP)
        .with_overlay_surface(OVERLAY)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    bridge
        .register_menu_with_overlay_root("file", FILE_POPUP, overlay.file_panel)
        .register_menu_with_overlay_root("edit", EDIT_POPUP, overlay.edit_panel);

    let open_file = bridge.open_menu_by_key(&host, "file").unwrap();
    assert_eq!(open_file.len(), 1);
    let HostCommand::OpenAnchoredMenu(file_req) = &open_file[0] else {
        panic!("expected OpenAnchoredMenu for file menu");
    };
    assert_eq!(file_req.anchor_surface(), TOP);
    assert_eq!(file_req.anchor(), top.file_trigger);
    assert_eq!(file_req.popup_surface(), FILE_POPUP);
    assert_eq!(file_req.overlay_content_root(), Some(overlay.file_panel));
    assert_eq!(file_req.fallback(), MenuPopupFallback::WindowOverlay);

    let file_pres = host.open_menu_in_overlay(file_req).unwrap();
    assert!(matches!(
        file_pres,
        MenuPopupPresentation::WindowOverlay {
            overlay_surface: OVERLAY,
            ..
        }
    ));
    assert!(bridge.is_open());
    assert_eq!(bridge.owner(), HostWindowId::PRIMARY);
    assert_eq!(bridge.active().unwrap().menu_key(), Some("file"));
    assert_eq!(bridge.active().unwrap().popup_surface(), FILE_POPUP);
    assert_eq!(
        bridge.active().unwrap().anchor_rect_in_window(),
        Rect::new(16., 0., 64., 38.)
    );
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );

    let switch_cmds = bridge.open_menu_by_key(&host, "edit").unwrap();
    assert_eq!(switch_cmds.len(), 2);
    assert!(matches!(
        switch_cmds[0],
        HostCommand::CloseAnchoredMenu(FILE_POPUP)
    ));
    let HostCommand::OpenAnchoredMenu(edit_req) = &switch_cmds[1] else {
        panic!("expected OpenAnchoredMenu for edit menu");
    };
    assert_eq!(edit_req.anchor(), top.edit_trigger);
    assert_eq!(edit_req.popup_surface(), EDIT_POPUP);
    assert_eq!(edit_req.overlay_content_root(), Some(overlay.edit_panel));

    assert!(host.close_menu_in_overlay(FILE_POPUP, false));
    let edit_pres = host.open_menu_in_overlay(edit_req).unwrap();
    assert!(matches!(
        edit_pres,
        MenuPopupPresentation::WindowOverlay {
            overlay_surface: OVERLAY,
            ..
        }
    ));
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.edit_panel)
    );
    assert_eq!(bridge.active().unwrap().menu_key(), Some("edit"));
    assert_eq!(bridge.active().unwrap().popup_surface(), EDIT_POPUP);
    assert!(matches!(
        host.open_menu_in_overlay(edit_req),
        Err(HostError::PopupAlreadyOpen(EDIT_POPUP))
    ));

    let dismiss_cmds = bridge.dismiss(&mut host);
    assert_eq!(dismiss_cmds.len(), 1);
    assert!(matches!(
        dismiss_cmds[0],
        HostCommand::CloseAnchoredMenu(EDIT_POPUP)
    ));
    assert!(!bridge.is_open());
    assert_eq!(
        host.surface(TOP).unwrap().tree.focused(),
        Some(top.edit_trigger)
    );
    assert!(host.close_menu_in_overlay(EDIT_POPUP, true));
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.edit_panel)
    );
}

#[cfg(feature = "backend-cpu")]
#[test]
fn overlay_portal_fallback_renders_menu_below_38px_header_without_clipping() {
    use fret_host::{DockComposite, session::SurfaceCoordinates};

    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);
    let coordinates = SurfaceCoordinates::new([320, 200], 1., 1.);
    assert_eq!(host.overlay_surface(), Some(OVERLAY));

    // Omit `.with_overlay_surface(...)` so `open_menu_in_overlay` discovers `WindowChromeSlots::overlay()`.
    let mut bridge = MenuPopupBridge::new(TOP).with_fallback(MenuPopupFallback::WindowOverlay);
    bridge.register_menu_with_overlay_root("file", FILE_POPUP, overlay.file_panel);

    let cmds = bridge.open_menu_by_key(&host, "file").unwrap();
    let HostCommand::OpenAnchoredMenu(req) = &cmds[0] else {
        panic!("expected OpenAnchoredMenu");
    };
    assert_eq!(
        bridge.active().unwrap().anchor_rect_in_window(),
        Rect::new(16., 0., 64., 38.)
    );
    let pres = host.open_menu_in_overlay(req).unwrap();
    assert!(matches!(
        pres,
        MenuPopupPresentation::WindowOverlay {
            overlay_surface: OVERLAY,
            ..
        }
    ));

    let image = host.capture_dock_composite(&mut (), coordinates).unwrap();
    let pixel = |image: &DockComposite, x: usize, y: usize| {
        let offset = (y * 320 + x) * 4;
        let rgba = &image.rgba()[offset..offset + 4];
        assert_eq!(rgba[3], 255);
        [rgba[0], rgba[1], rgba[2]]
    };

    // Header chrome and trigger sit in y in [0, 38).
    assert_eq!(pixel(&image, 4, 10), TOP_RGB);
    assert_eq!(pixel(&image, 30, 18), TRIGGER_RGB);
    // Menu panel is placed bottom-start below (16, 0, 64, 38) -> (16..136, 38..138).
    assert_eq!(pixel(&image, 20, 40), PANEL_RGB);
    assert_eq!(pixel(&image, 60, 90), PANEL_RGB);
    assert_eq!(pixel(&image, 135, 137), PANEL_RGB);
    assert_eq!(pixel(&image, 136, 138), SCENE_RGB);
    assert_eq!(pixel(&image, 8, 60), SCENE_RGB);
    assert_eq!(pixel(&image, 220, 110), SCENE_RGB);

    let placed = host
        .surface(OVERLAY)
        .unwrap()
        .tree
        .layer_placement(overlay.file_panel)
        .expect("placed overlay menu layer");
    assert_eq!(placed.bounds, Rect::new(16., 38., 120., 100.));

    if let Some(path) = std::env::var_os("FRET_P38_W4_PNG") {
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), 320, 200);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(image.rgba())
            .unwrap();
    }

    assert!(host.close_menu_in_overlay(FILE_POPUP, true));
    let cleared = host.capture_dock_composite(&mut (), coordinates).unwrap();
    assert_eq!(pixel(&cleared, 60, 90), SCENE_RGB);
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn escape_and_outside_press_dismiss_overlay_menu_and_restore_bar_focus() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    let mut bridge = MenuPopupBridge::new(TOP)
        .with_overlay_surface(OVERLAY)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    bridge
        .register_menu_with_overlay_root("file", FILE_POPUP, overlay.file_panel)
        .register_menu_with_overlay_root("edit", EDIT_POPUP, overlay.edit_panel);

    // 1. Escape dismissal restores focus to the invoking trigger and sync clears bridge state.
    let open_file = bridge.open_menu_by_key(&host, "file").unwrap();
    let HostCommand::OpenAnchoredMenu(file_req) = &open_file[0] else {
        panic!("expected OpenAnchoredMenu");
    };
    host.open_menu_in_overlay(file_req).unwrap();
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);
    {
        let overlay_ui = host.surface_mut(OVERLAY).unwrap();
        assert!(
            overlay_ui
                .tree
                .set_focus_in(overlay_ui.root, overlay.file_item)
        );
    }
    host.surface_mut(TOP)
        .unwrap()
        .tree
        .clear_focus_for_seat(SeatId::PRIMARY);
    assert_eq!(host.surface(TOP).unwrap().tree.focused(), None);

    assert!(host.dismiss_overlay_menu_on_escape(FILE_POPUP));
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    assert_eq!(
        host.surface(TOP).unwrap().tree.focused(),
        Some(top.file_trigger)
    );

    let synced = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(synced.len(), 1);
    assert!(matches!(
        synced[0],
        HostCommand::CloseAnchoredMenu(FILE_POPUP)
    ));
    assert!(!bridge.is_open());

    // 2. Inside press keeps the menu open; outside press dismisses it and restores focus.
    let open_edit = bridge.open_menu_by_key(&host, "edit").unwrap();
    let HostCommand::OpenAnchoredMenu(edit_req) = &open_edit[0] else {
        panic!("expected OpenAnchoredMenu");
    };
    host.open_menu_in_overlay(edit_req).unwrap();
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);
    host.surface_mut(TOP)
        .unwrap()
        .tree
        .clear_focus_for_seat(SeatId::PRIMARY);

    assert!(!host.dismiss_overlay_menu_on_outside_press([100., 60.]));
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.edit_panel)
    );

    assert!(host.dismiss_overlay_menu_on_outside_press([280., 180.]));
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.edit_panel)
    );
    assert_eq!(
        host.surface(TOP).unwrap().tree.focused(),
        Some(top.edit_trigger)
    );

    // 3. NonActivating popups do not light-dismiss on Escape or outside press.
    let tool_req = AnchoredMenuPopup::new(TOP, top.file_trigger, TOOL_POPUP)
        .with_overlay_surface(OVERLAY)
        .with_overlay_content_root(overlay.file_panel)
        .with_policy(NativePopupPolicy::NonActivating)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    host.open_menu_in_overlay(&tool_req).unwrap();
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);
    assert!(!host.dismiss_overlay_menu_on_escape(TOOL_POPUP));
    assert!(!host.dismiss_overlay_menu_on_outside_press([280., 180.]));
    assert!(host.close_menu_in_overlay(TOOL_POPUP, true));
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn modal_fence_blocks_menu_promotion() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    let mut bridge = MenuPopupBridge::new(TOP)
        .with_overlay_surface(OVERLAY)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    bridge.register_menu_with_overlay_root("file", FILE_POPUP, overlay.file_panel);

    // 1. A live modal on the overlay blocks both declarative lookup and direct overlay open.
    {
        let overlay_ui = host.surface_mut(OVERLAY).unwrap();
        overlay_ui
            .tree
            .open_presentation(OpenPresentation::surface(
                overlay_ui.root,
                Layer::new(overlay.modal_dialog, LayerKind::Modal),
            ))
            .unwrap();
    }
    assert!(matches!(
        bridge.open_menu_by_key(&host, "file"),
        Err(HostError::PopupUnavailable)
    ));
    let direct_req = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_overlay_surface(OVERLAY)
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&direct_req),
        Err(HostError::PopupUnavailable)
    ));

    // Even if a bar layer opens locally while a modal fence is active, sync refuses promotion.
    let bar_layer = {
        let bar_ui = host.surface_mut(TOP).unwrap();
        let layer_root = bar_ui.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(100.);
                style.height = Length::Px(60.);
            }),
        );
        let layer = Layer::new(layer_root, LayerKind::Menu).with(|layer| {
            layer.anchor = Some(top.file_trigger);
        });
        bar_ui
            .tree
            .open_presentation(OpenPresentation::surface(bar_ui.root, layer))
            .unwrap();
        layer_root
    };
    let blocked = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert!(blocked.is_empty());
    assert!(!bridge.is_open());
    assert!(!host.surface(TOP).unwrap().tree.layers().contains(bar_layer));

    // 2. Lift the overlay modal, open the menu, then raise a modal on SCENE: sync closes the menu.
    assert!(
        host.surface_mut(OVERLAY)
            .unwrap()
            .tree
            .close_layer(overlay.modal_dialog)
    );
    let open_cmds = bridge.open_menu_by_key(&host, "file").unwrap();
    let HostCommand::OpenAnchoredMenu(req) = &open_cmds[0] else {
        panic!("expected OpenAnchoredMenu");
    };
    host.open_menu_in_overlay(req).unwrap();
    assert!(bridge.is_open());

    let scene_modal = {
        let scene_ui = host.surface_mut(SCENE).unwrap();
        let modal = scene_ui.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.);
                style.height = Length::Px(80.);
            }),
        );
        scene_ui
            .tree
            .open_presentation(OpenPresentation::surface(
                scene_ui.root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();
        modal
    };
    let close_cmds = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(close_cmds.len(), 1);
    assert!(matches!(
        close_cmds[0],
        HostCommand::CloseAnchoredMenu(FILE_POPUP)
    ));
    assert!(!bridge.is_open());

    assert!(
        host.surface_mut(SCENE)
            .unwrap()
            .tree
            .close_layer(scene_modal)
    );
    assert!(host.close_menu_in_overlay(FILE_POPUP, true));
    assert!(bridge.open_menu_by_key(&host, "file").is_ok());
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn sync_from_live_menu_bar_detects_open_menu_layer_and_promotes_trigger() {
    const MENU_BAR_SOURCE: &str = r#"@fret(1)
export component Main() {
    menu_bar(w: 320px, h: 38px) {
        row(w: 320px, h: 38px) {
            menu(key: "file") @wire(headless::MenuBar::Entry) as export part entry {
                row(key: "file-trigger", w: 70px, h: 38px) @wire(headless::Menu::Trigger) as export part trigger
                col(key: "file-panel", w: 120px, h: 80px) @wire(headless::Menu::Content) as export part content {
                    row(w: 100px, h: 28px) @wire(headless::Menu::Item) as export part item
                }
            }
            menu(key: "edit") @wire(headless::MenuBar::Entry) as export part entry {
                row(key: "edit-trigger", w: 70px, h: 38px) @wire(headless::Menu::Trigger) as export part trigger
                col(key: "edit-panel", w: 120px, h: 80px) @wire(headless::Menu::Content) as export part content {
                    row(w: 100px, h: 28px) @wire(headless::Menu::Item) as export part item
                }
            }
        }
    }
}
"#;

    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(MENU_BAR_SOURCE).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let bar_root = mount.root();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320., 38.])));
    controls.sync_layout(&mut tree);

    let file_trigger = tree.find_by_key(bar_root, "file-trigger").unwrap();
    let file_panel = tree.find_by_key(bar_root, "file-panel").unwrap();
    let edit_trigger = tree.find_by_key(bar_root, "edit-trigger").unwrap();
    let edit_panel = tree.find_by_key(bar_root, "edit-panel").unwrap();

    let bar_surface = HostedSurface::new(tree, store, controls, bar_root);
    let overlay = overlay_surface();
    let mut host = make_session(bar_surface, overlay.surface);

    let mut bridge = MenuPopupBridge::new(TOP)
        .with_overlay_surface(OVERLAY)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    bridge
        .register_menu_with_overlay_root("file", FILE_POPUP, overlay.file_panel)
        .register_menu_with_overlay_root("edit", EDIT_POPUP, overlay.edit_panel);

    // 1. Activating "file-trigger" opens the headless Menu layer in the 38 px bar.
    {
        let bar_ui = host.surface_mut(TOP).unwrap();
        let edit = bar_ui.controls.handle(
            &mut bar_ui.tree,
            &mut bar_ui.store,
            bar_ui.root,
            ControlInput {
                target: file_trigger,
                seat: SeatId::PRIMARY,
                source: ChangeSource::Keyboard,
                event: ControlEvent::Activate,
            },
        );
        assert!(edit.is_some());
        assert!(bar_ui.tree.layers().contains(file_panel));
    }

    // 2. Sync promotes the clipped bar layer to the window overlay and closes the in-bar layer.
    let promoted = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(promoted.len(), 1);
    let HostCommand::OpenAnchoredMenu(file_req) = &promoted[0] else {
        panic!("expected OpenAnchoredMenu from menu_bar sync");
    };
    assert_eq!(file_req.anchor(), file_trigger);
    assert_eq!(file_req.popup_surface(), FILE_POPUP);
    assert_eq!(file_req.overlay_content_root(), Some(overlay.file_panel));
    assert!(
        !host
            .surface(TOP)
            .unwrap()
            .tree
            .layers()
            .contains(file_panel)
    );

    host.open_menu_in_overlay(file_req).unwrap();
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    let file_rect = bridge.active().unwrap().anchor_rect_in_window();
    assert_eq!(bridge.active().unwrap().menu_key(), Some("file"));
    assert_eq!(file_rect.y, 0.);
    assert_eq!(file_rect.width, 70.);
    assert_eq!(file_rect.height, 38.);

    // 3. Activating "edit-trigger" promotes "edit" and atomically closes "file".
    {
        let bar_ui = host.surface_mut(TOP).unwrap();
        let edit = bar_ui.controls.handle(
            &mut bar_ui.tree,
            &mut bar_ui.store,
            bar_ui.root,
            ControlInput {
                target: edit_trigger,
                seat: SeatId::PRIMARY,
                source: ChangeSource::Keyboard,
                event: ControlEvent::Activate,
            },
        );
        assert!(edit.is_some());
        assert!(bar_ui.tree.layers().contains(edit_panel));
    }
    let switched = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(switched.len(), 2);
    assert!(matches!(
        switched[0],
        HostCommand::CloseAnchoredMenu(FILE_POPUP)
    ));
    let HostCommand::OpenAnchoredMenu(edit_req) = &switched[1] else {
        panic!("expected OpenAnchoredMenu for edit");
    };
    assert_eq!(edit_req.anchor(), edit_trigger);
    assert_eq!(edit_req.popup_surface(), EDIT_POPUP);
    assert!(
        !host
            .surface(TOP)
            .unwrap()
            .tree
            .layers()
            .contains(edit_panel)
    );

    assert!(host.close_menu_in_overlay(FILE_POPUP, false));
    host.open_menu_in_overlay(edit_req).unwrap();
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.edit_panel)
    );
    let edit_rect = bridge.active().unwrap().anchor_rect_in_window();
    assert_eq!(bridge.active().unwrap().menu_key(), Some("edit"));
    assert_eq!(edit_rect.x, file_rect.x + file_rect.width);
    assert_eq!(edit_rect.y, 0.);
    assert_eq!(edit_rect.height, 38.);

    // 4. Dismissing the overlay clears bridge state on the next sync, and re-opening "file" works.
    assert!(host.dismiss_overlay_menu_on_escape(EDIT_POPUP));
    let closed = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(closed.len(), 1);
    assert!(matches!(
        closed[0],
        HostCommand::CloseAnchoredMenu(EDIT_POPUP)
    ));
    assert!(!bridge.is_open());

    {
        let bar_ui = host.surface_mut(TOP).unwrap();
        let reopen = bar_ui.controls.handle(
            &mut bar_ui.tree,
            &mut bar_ui.store,
            bar_ui.root,
            ControlInput {
                target: file_trigger,
                seat: SeatId::PRIMARY,
                source: ChangeSource::Keyboard,
                event: ControlEvent::Activate,
            },
        );
        assert!(reopen.is_some());
        assert!(bar_ui.tree.layers().contains(file_panel));
    }
    let reopened = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(reopened.len(), 1);
    assert!(matches!(
        reopened[0],
        HostCommand::OpenAnchoredMenu(ref req) if req.popup_surface() == FILE_POPUP
    ));
    drop(mount);
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn rejects_secondary_window_and_mismatched_overlay_surface_after_presentation() {
    const OTHER: SurfaceId = SurfaceId(30);

    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);
    let other_overlay = overlay_surface();
    assert!(host.add_tab(OTHER, other_overlay.surface, KeepLifecycle::Keep));
    layout_surface(&mut host, OTHER, WINDOW_SIZE);

    // Secondary window cannot open into primary window's committed overlay.
    let secondary = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_owner(HostWindowId(2))
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&secondary),
        Err(HostError::PopupUnavailable)
    ));

    // Arbitrary unpresented `with_overlay_surface(OTHER)` must be rejected even though OTHER exists.
    let mismatched = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_overlay_surface(OTHER)
        .with_overlay_content_root(other_overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&mismatched),
        Err(HostError::PopupUnavailable)
    ));
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn overlay_menu_closes_on_slot_removal_and_anchor_detach_and_tracks_anchor_move() {
    use fret_host::session::SurfaceCoordinates;

    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    let req = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);

    // 1. Removing the overlay slot immediately closes the menu, and reattaching does not resurrect it.
    let MenuPopupPresentation::WindowOverlay { opening: first, .. } =
        host.open_menu_in_overlay(&req).unwrap()
    else {
        panic!("expected WindowOverlay");
    };
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    host.set_window_chrome_slots(WindowChromeSlots::default().with_top(TOP, 38.))
        .unwrap();
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    host.set_window_chrome_slots(
        WindowChromeSlots::default()
            .with_top(TOP, 38.)
            .with_overlay(OVERLAY),
    )
    .unwrap();
    host.present_dock_layout(&(), SurfaceCoordinates::new([320, 200], 1., 1.))
        .unwrap();
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    assert!(!host.close_overlay_menu_opening(OVERLAY, first, false));

    // 2. Moving the anchor updates the overlay layer's placement rect in place (same OpeningId).
    let MenuPopupPresentation::WindowOverlay {
        opening: moved_opening,
        ..
    } = host.open_menu_in_overlay(&req).unwrap()
    else {
        panic!("expected WindowOverlay");
    };
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);
    let initial = host
        .surface(OVERLAY)
        .unwrap()
        .tree
        .layer_placement(overlay.file_panel)
        .unwrap();
    assert_eq!(initial.bounds.x, 16.);

    {
        let top_ui = host.surface_mut(TOP).unwrap();
        let root = top_ui.root;
        top_ui
            .tree
            .node_mut(root)
            .unwrap()
            .edit_style(|style| style.padding.start = Length::Px(48.))
            .unwrap();
    }
    layout_surface(&mut host, TOP, [320., 38.]);
    assert!(host.sync_overlay_menus());
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);
    assert_eq!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .opening_id(overlay.file_panel),
        Some(moved_opening)
    );
    let moved = host
        .surface(OVERLAY)
        .unwrap()
        .tree
        .layer_placement(overlay.file_panel)
        .unwrap();
    assert_eq!(moved.bounds.x, 48.);

    // 3. Detaching the anchor closes the overlay menu on sync.
    {
        let top_ui = host.surface_mut(TOP).unwrap();
        top_ui.tree.detach_subtree(top.file_trigger).unwrap();
    }
    layout_surface(&mut host, TOP, [320., 38.]);
    assert!(host.sync_overlay_menus());
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn dock_pane_modal_rejects_window_overlay_menu_admission() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    // Raise a modal inside SCENE dock pane; an overlay menu anchored on SCENE's trigger
    // cannot escape into OVERLAY while SCENE owns the modal lock.
    let (scene_modal, scene_trigger) = {
        let scene_ui = host.surface_mut(SCENE).unwrap();
        let modal = scene_ui.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(140.);
                s.height = Length::Px(80.);
            }),
        );
        let trigger = scene_ui
            .tree
            .spawn_child(
                modal,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(60.);
                    s.height = Length::Px(24.);
                    s.focus_mode = FocusMode::All;
                }),
            )
            .unwrap();
        scene_ui
            .tree
            .open_presentation(OpenPresentation::surface(
                scene_ui.root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();
        (modal, trigger)
    };
    layout_surface(&mut host, SCENE, [320., 162.]);

    let req = AnchoredMenuPopup::new(SCENE, scene_trigger, FILE_POPUP)
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&req),
        Err(HostError::PopupUnavailable)
    ));
    assert!(
        host.surface_mut(SCENE)
            .unwrap()
            .tree
            .close_layer(scene_modal)
    );
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn sync_from_menu_bar_handoff_preserves_writable_open_binding_until_dismissal() {
    use fret_data::UiValue;

    const BOUND_MENU_BAR: &str = r#"@fret(1)
extern file_open: Bool = "file_open"
export component Main() {
    menu_bar(w: 320px, h: 38px) {
        row(w: 320px, h: 38px) {
            menu(key: "file", open <=> file_open) @wire(headless::MenuBar::Entry) as export part entry {
                row(key: "file-trigger", w: 70px, h: 38px) @wire(headless::Menu::Trigger) as export part trigger
                col(key: "file-panel", w: 120px, h: 80px) @wire(headless::Menu::Content) as export part content {
                    row(w: 100px, h: 28px) @wire(headless::Menu::Item) as export part item
                }
            }
        }
    }
}
"#;

    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut store = DataStore::new();
    let file_open = store.path("file_open");
    assert!(store.set(file_open, UiValue::Bool(false)));
    let mut controls = BaseRuntime::default();
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(BOUND_MENU_BAR).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let bar_root = mount.root();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320., 38.])));
    controls.sync_layout(&mut tree);

    let file_trigger = tree.find_by_key(bar_root, "file-trigger").unwrap();
    let file_panel = tree.find_by_key(bar_root, "file-panel").unwrap();

    let bar_surface = HostedSurface::new(tree, store, controls, bar_root);
    let overlay = overlay_surface();
    let mut host = make_session(bar_surface, overlay.surface);

    let mut bridge = MenuPopupBridge::new(TOP).with_fallback(MenuPopupFallback::WindowOverlay);
    bridge.register_menu_with_overlay_root("file", FILE_POPUP, overlay.file_panel);

    // 1. Activating file-trigger emits one `SetPath(file_open, true)` intent; settling it opens the bar layer.
    {
        let bar_ui = host.surface_mut(TOP).unwrap();
        let edit = bar_ui.controls.handle(
            &mut bar_ui.tree,
            &mut bar_ui.store,
            bar_ui.root,
            ControlInput {
                target: file_trigger,
                seat: SeatId::PRIMARY,
                source: ChangeSource::Keyboard,
                event: ControlEvent::Activate,
            },
        );
        let edit = edit.expect("activating file-trigger should return an EditKey");
        let actions: Vec<_> = bar_ui
            .store
            .publish_frame(&mut bar_ui.tree, [])
            .unwrap()
            .into_actions()
            .collect();
        assert!(
            actions.iter().any(|action| matches!(
                action,
                fret_core::UiAction::SetPath {
                    path,
                    phase: fret_core::EditPhase::Commit,
                    mode: fret_core::EditMode::Absolute(UiValue::Bool(true)),
                    ..
                } if *path == file_open
            )),
            "expected SetPath(file_open, true), got {actions:?}"
        );
        assert!(bar_ui.store.set(file_open, UiValue::Bool(true)));
        let open_rev = bar_ui.store.revision(file_open).unwrap();
        assert!(bar_ui.controls.acknowledge_write(
            &mut bar_ui.tree,
            &mut bar_ui.store,
            edit,
            fret_base::WriteOutcome::Accepted {
                canonical: UiValue::Bool(true),
                revision: open_rev,
            },
        ));
        bar_ui
            .controls
            .flush(&mut bar_ui.tree, &mut bar_ui.store, &mut mount)
            .unwrap();
        assert_eq!(bar_ui.store.get(file_open), Some(&UiValue::Bool(true)));
        assert!(bar_ui.tree.layers().contains(file_panel));
    }
    let rev_after_open = host.surface(TOP).unwrap().store.value_revision();

    // 2. Promoting to WindowOverlay closes ONLY the clipped in-bar layer WITHOUT emitting `SetPath(false)`.
    let promoted = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(promoted.len(), 1);
    let HostCommand::OpenAnchoredMenu(file_req) = &promoted[0] else {
        panic!("expected OpenAnchoredMenu");
    };
    {
        let bar_ui = host.surface_mut(TOP).unwrap();
        assert!(!bar_ui.tree.layers().contains(file_panel));
        assert_eq!(bar_ui.store.get(file_open), Some(&UiValue::Bool(true)));
        assert_eq!(bar_ui.store.value_revision(), rev_after_open);
        let handoff_actions: Vec<_> = bar_ui
            .store
            .publish_frame(&mut bar_ui.tree, [])
            .unwrap()
            .into_actions()
            .collect();
        assert!(
            handoff_actions.is_empty(),
            "handoff must not emit a spurious close write: {handoff_actions:?}"
        );

        // Flushing controls while handed off does not re-open the clipped bar layer or emit `false`.
        bar_ui
            .controls
            .flush(&mut bar_ui.tree, &mut bar_ui.store, &mut mount)
            .unwrap();
        assert!(!bar_ui.tree.layers().contains(file_panel));
        assert_eq!(bar_ui.store.get(file_open), Some(&UiValue::Bool(true)));
        assert_eq!(bar_ui.store.value_revision(), rev_after_open);
        assert!(
            bar_ui
                .store
                .publish_frame(&mut bar_ui.tree, [])
                .unwrap()
                .actions
                .is_empty()
        );
    }

    host.open_menu_in_overlay(file_req).unwrap();

    // 3. Genuinely dismissing the overlay menu emits `SetPath(file_open, false)` once on sync.
    assert!(host.dismiss_overlay_menu_on_escape(FILE_POPUP));
    let closed = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(closed.len(), 1);
    assert!(matches!(
        closed[0],
        HostCommand::CloseAnchoredMenu(FILE_POPUP)
    ));
    assert!(!bridge.is_open());
    {
        let bar_ui = host.surface_mut(TOP).unwrap();
        let dismiss_actions: Vec<_> = bar_ui
            .store
            .publish_frame(&mut bar_ui.tree, [])
            .unwrap()
            .into_actions()
            .collect();
        let closes = dismiss_actions
            .iter()
            .filter(|action| {
                matches!(
                    action,
                    fret_core::UiAction::SetPath {
                        path,
                        phase: fret_core::EditPhase::Commit,
                        mode: fret_core::EditMode::Absolute(UiValue::Bool(false)),
                        ..
                    } if *path == file_open
                )
            })
            .count();
        assert_eq!(
            closes, 1,
            "expected exactly one close write on genuine dismissal, got {dismiss_actions:?}"
        );
        assert!(bar_ui.store.set(file_open, UiValue::Bool(false)));
        bar_ui
            .controls
            .flush(&mut bar_ui.tree, &mut bar_ui.store, &mut mount)
            .unwrap();
        assert_eq!(bar_ui.store.get(file_open), Some(&UiValue::Bool(false)));
    }
    drop(mount);
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn failed_open_bumps_epoch_and_clears_bridge_active_state() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    let mut bridge = MenuPopupBridge::new(TOP).with_fallback(MenuPopupFallback::WindowOverlay);
    // Register with no parked or explicit content root so opening fails cleanly.
    bridge.register_menu("file", FILE_POPUP);

    let cmds = bridge.open_menu_by_key(&host, "file").unwrap();
    assert!(bridge.is_open());
    let HostCommand::OpenAnchoredMenu(req) = &cmds[0] else {
        panic!("expected OpenAnchoredMenu");
    };
    assert!(matches!(
        host.open_menu_in_overlay(req),
        Err(HostError::PopupUnavailable)
    ));

    // Epoch advanced on failed open, so sync clears the stale active entry instead of staying stuck.
    let synced = bridge.sync_from_menu_bar(&mut host).unwrap();
    assert_eq!(synced.len(), 1);
    assert!(matches!(
        synced[0],
        HostCommand::CloseAnchoredMenu(FILE_POPUP)
    ));
    assert!(!bridge.is_open());

    // Direct acknowledgment also clears active state immediately.
    let _ = bridge.open_menu_by_key(&host, "file").unwrap();
    assert!(bridge.is_open());
    assert!(bridge.acknowledge_open_failed(FILE_POPUP));
    assert!(!bridge.is_open());
    assert!(!bridge.acknowledge_open_failed(FILE_POPUP));
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn rejects_duplicate_overlay_content_root_and_enforces_credentialed_opening_close() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    let file_req = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    let duplicate_root_req = AnchoredMenuPopup::new(TOP, top.edit_trigger, EDIT_POPUP)
        .with_overlay_content_root(overlay.file_panel)
        .with_fallback(MenuPopupFallback::WindowOverlay);

    let MenuPopupPresentation::WindowOverlay { opening: first, .. } =
        host.open_menu_in_overlay(&file_req).unwrap()
    else {
        panic!("expected WindowOverlay");
    };
    assert!(matches!(
        host.open_menu_in_overlay(&duplicate_root_req),
        Err(HostError::PopupAlreadyOpen(FILE_POPUP))
    ));

    assert!(host.close_menu_in_overlay(FILE_POPUP, false));
    let MenuPopupPresentation::WindowOverlay {
        opening: second, ..
    } = host.open_menu_in_overlay(&file_req).unwrap()
    else {
        panic!("expected WindowOverlay");
    };
    assert_ne!(first, second);

    // Stale credential must not close the newer opening.
    assert!(!host.close_overlay_menu_opening(OVERLAY, first, true));
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
    assert!(host.close_overlay_menu_opening(OVERLAY, second, true));
    assert!(
        !host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(overlay.file_panel)
    );
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn rejects_unparked_overlay_child_and_supports_parked_default_root() {
    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    // Attach an ordinary child directly under overlay root (renders/catches hits before open).
    let attached = {
        let overlay_ui = host.surface_mut(OVERLAY).unwrap();
        let root = overlay_ui.root;
        overlay_ui
            .tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(120.);
                    s.height = Length::Px(80.);
                }),
            )
            .unwrap()
    };

    // Omitting explicit root must NOT select an ordinary attached child.
    let implicit_req = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&implicit_req),
        Err(HostError::PopupUnavailable)
    ));

    // Passing an attached non-layer child explicitly must also be rejected.
    let explicit_attached = AnchoredMenuPopup::new(TOP, top.file_trigger, FILE_POPUP)
        .with_overlay_content_root(attached)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&explicit_attached),
        Err(HostError::PopupUnavailable)
    ));

    // Parking the root registers it as a closed layer root and default overlay menu root.
    host.park_overlay_menu_root(OVERLAY, attached).unwrap();
    layout_surface(&mut host, OVERLAY, WINDOW_SIZE);
    {
        let overlay_ui = host.surface(OVERLAY).unwrap();
        assert!(overlay_ui.tree.layers().is_layer_root(attached));
        assert!(!overlay_ui.tree.layers().contains(attached));
        assert_eq!(overlay_ui.tree.hit_test(overlay_ui.root, [40., 40.]), None);
    }
    let pres = host.open_menu_in_overlay(&implicit_req).unwrap();
    assert!(matches!(
        pres,
        MenuPopupPresentation::WindowOverlay {
            overlay_surface: OVERLAY,
            ..
        }
    ));
    assert!(
        host.surface(OVERLAY)
            .unwrap()
            .tree
            .layers()
            .contains(attached)
    );
    assert!(host.close_menu_in_overlay(FILE_POPUP, false));
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[test]
fn rtl_anchor_bottom_start_aligns_identically_in_overlay_and_native_popup() {
    use fret_core::behaviors::{
        FloatingEngine, GeometryInput, Placement, PlacementAlign, PlacementPipeline, PlacementSide,
        PlacementSize, PlacementTarget,
    };
    use fret_core::layout::LayoutDirection;

    for overlay_dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut top_tree = UiTree::new();
        top_tree.set_reduced_motion(true);
        let top_root = top_tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.padding.start = Length::Px(160.);
            }),
        );
        let trigger = top_tree
            .spawn_child(
                top_root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(64.);
                    s.height = Length::Px(38.);
                    s.direction = LayoutDirection::Rtl;
                    s.focus_mode = FocusMode::All;
                }),
            )
            .unwrap();
        let top_ui = HostedSurface::new(top_tree, Default::default(), Default::default(), top_root);

        let mut overlay_tree = UiTree::new();
        overlay_tree.set_reduced_motion(true);
        let overlay_root = overlay_tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.direction = overlay_dir;
                s.pointer_filter = PointerFilter::IgnoreSelf;
            }),
        );
        let panel = overlay_tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.);
                s.height = Length::Px(80.);
                s.direction = overlay_dir;
            }),
        );
        let overlay_ui = HostedSurface::new(
            overlay_tree,
            Default::default(),
            Default::default(),
            overlay_root,
        );

        let mut host = make_session(top_ui, overlay_ui);
        let anchor_rect = host
            .surface_node_window_rect(HostWindowId::PRIMARY, TOP, trigger)
            .unwrap();
        assert_eq!(anchor_rect, Rect::new(160., 0., 64., 38.));

        let placement = Placement {
            side: PlacementSide::Below,
            align: PlacementAlign::Start,
            ..Placement::default()
        };
        let mut native_input = GeometryInput::new(
            overlay_root,
            PlacementTarget::Rect(anchor_rect),
            Rect::new(0., 0., WINDOW_SIZE[0], WINDOW_SIZE[1]),
            [120., 80.],
        );
        native_input.rtl = true;
        let pipeline = PlacementPipeline::from_placement(placement, PlacementSize::empty(), false);
        let plan = FloatingEngine::resolve(native_input, &pipeline);
        let expected_native = FloatingEngine::finish(&plan, [120., 80.])
            .placed()
            .unwrap()
            .bounds;

        let req = AnchoredMenuPopup::new(TOP, trigger, FILE_POPUP)
            .with_placement(placement)
            .with_overlay_content_root(panel)
            .with_fallback(MenuPopupFallback::WindowOverlay);
        host.open_menu_in_overlay(&req).unwrap();
        layout_surface(&mut host, OVERLAY, WINDOW_SIZE);

        let placed = host
            .surface(OVERLAY)
            .unwrap()
            .tree
            .layer_placement(panel)
            .unwrap();
        assert_eq!(placed.bounds, expected_native);
        assert_eq!(placed.bounds.x, 104.);
    }
}

#[cfg(feature = "backend-cpu")]
#[test]
fn mismatched_size_capture_dock_composite_invalidates_stale_anchor_rects_until_relayout() {
    use fret_host::session::SurfaceCoordinates;

    let top = top_bar_surface();
    let overlay = overlay_surface();
    let mut host = make_session(top.surface, overlay.surface);

    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, TOP, top.file_trigger),
        Some(Rect::new(16., 0., 64., 38.))
    );

    // Capturing at a different size mutates the surface tree's layout; surface_node_window_rect
    // must refuse stale mismatched-size rects instead of intersecting wrong geometry.
    let _ = host
        .capture_dock_composite(&mut (), SurfaceCoordinates::new([640, 400], 1., 1.))
        .unwrap();
    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, TOP, top.file_trigger),
        None
    );

    // Re-laying out TOP at its committed size restores anchor rect resolution.
    layout_surface(&mut host, TOP, [320., 38.]);
    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, TOP, top.file_trigger),
        Some(Rect::new(16., 0., 64., 38.))
    );

    // Capturing at the matching committed size keeps anchor rects valid.
    let _ = host
        .capture_dock_composite(&mut (), SurfaceCoordinates::new([320, 200], 1., 1.))
        .unwrap();
    assert_eq!(
        host.surface_node_window_rect(HostWindowId::PRIMARY, TOP, top.file_trigger),
        Some(Rect::new(16., 0., 64., 38.))
    );
}
