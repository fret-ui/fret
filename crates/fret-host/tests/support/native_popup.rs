use super::{
    HostEnvironment, HostedSurface, InTreePopups, NativePopup, NativePopupPolicy, Target,
    anchor_bounds, popup_dismissals, present_popup,
};
use crate::session::{
    HostApp, HostError, SurfaceCoordinates, UiSurfaceRuntime, driver::suspend_surface, frame_input,
};
use crate::{HostWindowId, SurfaceId};
use fret_core::behaviors::{KeepLifecycle, Layer, LayerKind, Placement, PlacementSide};
use fret_core::input::PointerPhase;
use fret_core::layout::{AvailableSpace, Display, Length, Size};
use fret_core::semantics::{SemanticsFlags, SemanticsNode};
use fret_core::text::{ResolvedTextStyle, TextLayoutCache};
use fret_core::{
    FocusMode, InputEvent, KeyCode, KeyStroke, NodeId, NodeKind, NodeStyle, PointerButton,
    PointerId, UiTree,
};
use fret_data::patch::{MountedBlueprint, mount_blueprint};
use fret_data::{BlueprintError, DataStore, parse_blueprint};
use fret_render::{Color, Rect, UiSurface};
use winit::dpi::PhysicalSize;

fn physical_target(anchor: Rect, area: Rect, scale: f32) -> Target {
    Target {
        anchor,
        area,
        scale,
        backing: 1.0,
    }
}

fn frame_position(frame: super::Frame) -> [i32; 2] {
    [
        frame.bounds.x().round() as i32,
        frame.bounds.y().round() as i32,
    ]
}

#[test]
fn mixed_dpi_anchors_select_the_display_in_global_desktop_points() {
    use dockspace::{MonitorWorkArea, PhysicalRect, ScaleFactor};

    let rect = |x, y, w, h| PhysicalRect::new(x, y, w, h).unwrap();
    let primary = rect(0.0, 0.0, 1440.0, 900.0);
    let anchor_size = [20.0, 12.0];
    for (other, client, owner_dpi, other_dpi, local, expected) in [
        (
            rect(1440.0, 0.0, 1280.0, 900.0),
            [1360.0, 180.0],
            2.0,
            1.0,
            [95.0, 20.0],
            [1455, 212],
        ),
        (
            rect(-1280.0, 0.0, 1280.0, 900.0),
            [-110.0, 120.0],
            1.0,
            2.0,
            [14.0, 40.0],
            [-96, 172],
        ),
        (
            rect(0.0, -900.0, 1280.0, 900.0),
            [200.0, -140.0],
            2.0,
            1.0,
            [20.0, 35.0],
            [220, -93],
        ),
        (
            rect(0.0, 900.0, 1280.0, 900.0),
            [230.0, 820.0],
            1.0,
            2.0,
            [40.0, 110.0],
            [270, 942],
        ),
    ] {
        let monitors = [
            MonitorWorkArea::logical_desktop(
                primary,
                primary,
                ScaleFactor::new(owner_dpi).unwrap(),
                true,
            ),
            MonitorWorkArea::logical_desktop(
                other,
                other,
                ScaleFactor::new(other_dpi).unwrap(),
                false,
            ),
        ];
        let mapping = SurfaceCoordinates::new([800, 600], owner_dpi, 1.0).mapping();
        let client = rect(client[0], client[1], 250.0, 250.0);
        let anchor = super::desktop_anchor(
            Rect::new(local[0], local[1], anchor_size[0], anchor_size[1]),
            mapping,
            client,
            owner_dpi,
        );
        let target = super::select_target(anchor, client, &monitors, None, 1.0, || None).unwrap();
        assert_eq!(target.area, super::desktop_rect(other));
        let frame = target.frame([80.0, 45.0], Placement::default()).unwrap();
        assert_eq!(frame_position(frame), expected);
        assert_eq!(frame.bounds.size(), rect(0.0, 0.0, 80.0, 45.0).size());
        assert_eq!(
            frame.size,
            PhysicalSize::new((80.0 * other_dpi) as u32, (45.0 * other_dpi) as u32)
        );
    }
}

#[test]
fn a_lower_half_x11_anchor_stays_on_the_portrait_secondary_monitor() {
    use crate::session::docking::native_dock::crtc_reply_bounds;
    use dockspace::{MonitorWorkArea, PhysicalRect, ScaleFactor};

    let rect = |x, y, w, h| PhysicalRect::new(x, y, w, h).unwrap();
    let primary = rect(0.0, 0.0, 1920.0, 1080.0);
    let mode = rect(-1080.0, 0.0, 1920.0, 1080.0);
    let mut reply = [0; 32];
    reply[0] = 1;
    reply[12..14].copy_from_slice(&(-1080_i16).to_ne_bytes());
    reply[16..18].copy_from_slice(&1080_u16.to_ne_bytes());
    reply[18..20].copy_from_slice(&1920_u16.to_ne_bytes());
    let portrait = crtc_reply_bounds(&reply).unwrap();
    assert_eq!(portrait, rect(-1080.0, 0.0, 1080.0, 1920.0));
    let client = rect(-900.0, 1400.0, 600.0, 400.0);
    let anchor = Rect::new(-700.0, 1640.0, 48.0, 20.0);
    let monitors = |secondary| {
        [primary, secondary].map(|bounds| {
            MonitorWorkArea::physical(
                bounds,
                bounds,
                ScaleFactor::new(1.0).unwrap(),
                bounds == primary,
            )
        })
    };
    let target = super::select_target(anchor, client, &monitors(portrait), None, 1.0, || {
        panic!("CRTC bounds should contain the anchor")
    })
    .unwrap();
    assert_eq!(target.area, super::desktop_rect(portrait));
    let frame = target.frame([100.0, 60.0], Placement::default()).unwrap();
    assert_eq!(frame_position(frame), [-700, 1660]);

    let fallback = super::select_target(anchor, client, &monitors(mode), None, 1.0, || {
        Some(mode.min())
    })
    .unwrap();
    assert_eq!(fallback.area, super::desktop_rect(mode));
}

#[test]
fn a_work_area_change_invalidates_popup_placement_at_the_same_dpi_and_resolution() {
    use dockspace::{MonitorWorkArea, PhysicalRect, ScaleFactor};

    let bounds = PhysicalRect::new(-1200.0, 0.0, 1200.0, 800.0).unwrap();
    let client = PhysicalRect::new(-240.0, 500.0, 240.0, 280.0).unwrap();
    let anchor = Rect::new(-220.0, 688.0, 30.0, 20.0);
    let scale = ScaleFactor::new(2.0).unwrap();
    let before = MonitorWorkArea::logical_desktop(bounds, bounds, scale, false);
    let after = MonitorWorkArea::logical_desktop(
        PhysicalRect::new(-1200.0, 20.0, 1200.0, 700.0).unwrap(),
        bounds,
        scale,
        false,
    );
    let [before, after] = [before, after].map(|monitor| {
        super::select_target(anchor, client, &[monitor], None, 1.0, || None).unwrap()
    });
    assert!(!after.same_constraints(before));
    let placement = Placement::default();
    let frames = [before, after].map(|target| target.frame([120.0, 70.0], placement).unwrap());
    assert_eq!(frame_position(frames[0]), [-220, 708]);
    assert_eq!(frame_position(frames[1]), [-220, 618]);
    assert_eq!(frames[0].size, frames[1].size);
}

#[test]
fn owner_dpi_repositions_the_popup_and_its_measured_size_wins_over_the_platform() {
    let origin = [100.0, 200.0];
    let anchor = Rect::new(40.0, 20.0, 40.0, 16.0);
    let area = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let [before, after] = [1.0, 1.5].map(|scale| {
        let coordinates = SurfaceCoordinates::new([800, 600], scale.into(), 1.0);
        let anchor = coordinates
            .mapping()
            .physical_rect(anchor)
            .translated(origin);
        physical_target(anchor, area, scale)
            .frame([100.0, 50.0], Placement::default())
            .unwrap()
    });
    assert_eq!(frame_position(before), [140, 236]);
    assert_eq!(frame_position(after), [160, 254]);
    assert_eq!(before.size, PhysicalSize::new(100, 50));
    assert_eq!(after.size, PhysicalSize::new(150, 75));

    assert!(after.needs_resize(before, None));
    assert!(after.needs_resize(after, Some(PhysicalSize::new(160, 80))));
    assert!(!after.needs_resize(after, Some(after.size)));
    assert!(!after.needs_resize(after, None));
}

#[test]
fn a_measured_popup_can_outgrow_its_owner_and_fit_a_negative_coordinate_monitor() {
    const POPUP: SurfaceId = SurfaceId(4);
    struct App;
    impl HostApp for App {
        fn measure(
            &mut self,
            surface: SurfaceId,
            _: NodeId,
            _: &NodeKind,
            _: ResolvedTextStyle<'_>,
            _: Size<Option<f32>>,
            available: Size<AvailableSpace>,
        ) -> Size<f32> {
            assert_eq!(surface, POPUP);
            let width = available.width.into_option().unwrap_or(0.0);
            Size {
                width,
                height: width * 0.25 + 5.0,
            }
        }
    }

    let working_area = Rect::new(-1600.0, 40.0, 1600.0, 850.0);
    let anchor = Rect::new(-480.0, 780.0, 65.0, 30.0);
    let placement = Placement {
        side: PlacementSide::Below,
        gap: 10.0,
        margin: 8.0,
        ..Default::default()
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(340.0);
        }),
    );
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = TextLayoutCache::new();
    let scale = 1.25;
    let request = NativePopup {
        owner: HostWindowId::PRIMARY,
        surface: POPUP,
        anchor: root,
        placement,
        working_area: None,
        fallback_root: root,
    };
    let frame = request
        .measure(
            &mut ui,
            &mut App,
            physical_target(anchor, working_area, scale),
            (&HostEnvironment::default(), 1.0),
            &mut text,
        )
        .unwrap();
    assert_eq!(frame_position(frame), [-480, 655]);
    assert_eq!(frame.size, PhysicalSize::new(425, 112));
    assert!(
        frame.size.width > 300,
        "popup would be clipped to its owner's 300px client area"
    );

    let narrow_area = Rect::new(-780.0, 40.0, 400.0, 850.0);
    let frame = request
        .measure(
            &mut ui,
            &mut App,
            physical_target(anchor, narrow_area, scale),
            (&HostEnvironment::default(), 1.0),
            &mut text,
        )
        .unwrap();
    assert_eq!(frame.size, PhysicalSize::new(380, 101));
    let input = request.frame_input(root, physical_target(anchor, narrow_area, scale), 0.0);
    ui.step_with_app(POPUP, input, &mut text, &mut App).unwrap();
    assert_eq!(ui.tree.bounds(root), Some(Rect::new(0.0, 0.0, 304.0, 81.0)));
}

#[test]
fn popup_measurement_flushes_conditional_content_before_sizing() {
    const POPUP: SurfaceId = SurfaceId(4);
    struct App {
        mount: MountedBlueprint,
        fail_next: bool,
    }
    impl HostApp for App {
        fn flush_surface_mounts(
            &mut self,
            surface: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            assert_eq!(surface, POPUP);
            if std::mem::take(&mut self.fail_next) {
                return Err(BlueprintError::new(
                    Default::default(),
                    "popup refresh failed",
                ));
            }
            runtime.flush([&mut self.mount])
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let expanded = store.key::<bool>("expanded");
    assert!(store.set_typed(expanded, false));
    let source = parse_blueprint(
        r#"
            @fret(1)

            extern readonly expanded: Bool

            export component Popup() {
                col {
                    frame(w: 32px, h: 20px)
                    if expanded && $view.w >= 96px {
                        frame(w: 96px, h: 40px)
                    }
                }
            }
            "#,
    )
    .unwrap();
    let mount = mount_blueprint(&mut tree, &mut store, source, "Popup", None).unwrap();
    let root = mount.root();
    let mut app = App {
        mount,
        fail_next: false,
    };
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    let mut text = TextLayoutCache::new();
    let request = NativePopup {
        owner: HostWindowId::PRIMARY,
        surface: POPUP,
        anchor: root,
        placement: Placement::default(),
        working_area: None,
        fallback_root: root,
    };
    let area = Rect::new(0.0, 0.0, 500.0, 300.0);
    let anchor = Rect::new(40.0, 30.0, 20.0, 10.0);
    let preferences = HostEnvironment::default();
    let content = ui.tree.children(root)[0];
    for (value, size) in [
        (true, PhysicalSize::new(120, 75)),
        (false, PhysicalSize::new(40, 25)),
    ] {
        assert!(ui.store.set_typed(expanded, value));
        let target = physical_target(anchor, area, 1.25);
        if !value {
            let previous = ui.tree.bounds(root);
            app.fail_next = true;
            assert!(matches!(
                request.measure(&mut ui, &mut app, target, (&preferences, 1.0), &mut text),
                Err(HostError::Blueprint(error)) if error.message == "popup refresh failed"
            ));
            assert_eq!(ui.tree.bounds(root), previous);
            assert_eq!(ui.tree.children(content).len(), 2);
        }
        let frame = request
            .measure(&mut ui, &mut app, target, (&preferences, 1.0), &mut text)
            .unwrap();
        assert_eq!(frame.size, size);
        let client = SurfaceCoordinates::new([size.width, size.height], 1.25, 1.0);
        let mut input = frame_input(root, client.surface(), 0.0);
        preferences.sync(POPUP, &mut ui, &mut app, &mut input, client);
        ui.step_with_app(POPUP, input, &mut text, &mut app).unwrap();
        let path = ui
            .store
            .surface_environment_path(ui.tree.id(), root, "$env.vw")
            .unwrap();
        assert_eq!(
            ui.store.get(path),
            Some(&fret_data::UiValue::F64(f64::from(size.width) / 1.25))
        );
    }
}

#[test]
fn anchor_must_stay_visible_on_the_original_surface() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let other = tree.spawn(NodeKind::Box, NodeStyle::default());
    let anchor = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.append_child(root, anchor).unwrap();
    let rect = Rect::new(40.0, 20.0, 100.0, 32.0);
    tree.node_mut(anchor)
        .and_then(|mut node| node.set_bounds(rect))
        .unwrap();
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    assert_eq!(anchor_bounds(&ui, anchor), Some(rect));
    let removed = ui
        .tree
        .spawn_child(root, NodeKind::Box, NodeStyle::default())
        .unwrap();
    ui.tree.node_mut(removed).unwrap().set_bounds(rect).unwrap();
    assert_eq!(anchor_bounds(&ui, removed), Some(rect));
    assert!(ui.tree.remove_subtree(removed));
    assert_eq!(anchor_bounds(&ui, removed), None);

    ui.tree
        .node_mut(root)
        .and_then(|mut node| node.edit_style(|style| style.display = Display::None))
        .unwrap();
    assert_eq!(anchor_bounds(&ui, anchor), None);
    ui.tree
        .node_mut(root)
        .and_then(|mut node| node.edit_style(|style| style.display = Display::Flex))
        .unwrap();
    ui.tree.append_child(other, anchor).unwrap();
    assert_eq!(anchor_bounds(&ui, anchor), None);

    let menu = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
    ui.tree.append_child(menu, anchor).unwrap();
    ui.tree
        .open_layer(root, Layer::new(menu, LayerKind::Menu))
        .unwrap();
    assert_eq!(anchor_bounds(&ui, anchor), Some(rect));
    ui.tree
        .node_mut(root)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::default()
                    .with(|semantics| semantics.flags = SemanticsFlags::DISABLED),
            ))
        })
        .unwrap();
    assert_eq!(anchor_bounds(&ui, anchor), None);
}

#[test]
fn unavailable_global_origin_opens_an_anchored_owner_layer_without_a_window() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let anchor = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(64.0);
                style.height = Length::Px(28.0);
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    let fallback_root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(120.0);
            style.height = Length::Px(40.0);
        }),
    );
    let prior_focus = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    let popup_focus = tree
        .spawn_child(
            fallback_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Percent(100.0);
                style.height = Length::Percent(100.0);
                style.focus_mode = FocusMode::All;
                style.autofocus = true;
            }),
        )
        .unwrap();
    let request = NativePopup {
        owner: HostWindowId::PRIMARY,
        surface: SurfaceId(4),
        anchor,
        placement: Placement {
            gap: 6.0,
            ..Placement::default()
        },
        working_area: None,
        fallback_root,
    };
    let mut state = (
        HostedSurface::new(tree, Default::default(), Default::default(), root),
        InTreePopups::default(),
    );
    let mut text = TextLayoutCache::new();
    let screen = UiSurface::ScreenOverlay {
        width: 320.0,
        height: 240.0,
        scale_factor: 1.0,
    };
    let mut window_creations = 0;
    let mut open = |state: &mut (HostedSurface, InTreePopups), policy| {
        present_popup(
            state,
            None,
            |_, ()| {
                window_creations += 1;
                Ok(())
            },
            |(ui, popups)| popups.open(ui, request, policy),
        )
        .unwrap();
    };

    state
        .0
        .step(frame_input(root, screen, 0.0), &mut text, None)
        .unwrap();
    assert!(state.0.tree.set_focus_in(root, prior_focus));

    let escape = || InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
        repeat: false,
    };
    let outside = |phase: PointerPhase| phase.at(PointerId::Mouse, [300.0, 200.0]);
    for (index, dismiss) in [
        escape(),
        outside(PointerPhase::Up(PointerButton::Primary)),
        InputEvent::WindowFocus(false),
    ]
    .into_iter()
    .enumerate()
    {
        let _ = state
            .0
            .tree
            .dispatch(root, InputEvent::WindowFocus(true), Default::default());
        open(&mut state, NativePopupPolicy::Menu);
        let (ui, popups) = &mut state;
        ui.step(frame_input(root, screen, 0.0), &mut text, None)
            .unwrap();
        assert!(popups.contains(ui, request.surface));
        assert_eq!(ui.tree.layer_surface(fallback_root), Some(root));
        let anchor_bounds = ui.tree.visual_bounds(anchor).unwrap();
        let rect = ui.tree.visual_bounds(fallback_root).unwrap();
        assert_eq!(rect.x, anchor_bounds.x);
        assert_eq!(rect.y, anchor_bounds.y + anchor_bounds.height + 6.0);
        assert_eq!(
            ui.tree.hit_test(root, [rect.x + 1.0, rect.y + 1.0]),
            Some(popup_focus)
        );
        assert_eq!(ui.tree.focused(), Some(popup_focus));
        if index == 0 {
            ui.tree
                .node_mut(anchor)
                .unwrap()
                .edit_style(|style| style.height = Length::Px(36.0))
                .unwrap();
            ui.step(frame_input(root, screen, 0.0), &mut text, None)
                .unwrap();
            assert_eq!(
                ui.tree.visual_bounds(fallback_root).unwrap().y,
                rect.y + 8.0
            );
        }

        if matches!(dismiss, InputEvent::PointerUp { .. }) {
            let _ = ui.tree.dispatch(
                root,
                outside(PointerPhase::Down(PointerButton::Primary)),
                Default::default(),
            );
            assert!(popups.contains(ui, request.surface));
        }
        let _ = ui.tree.dispatch(root, dismiss, Default::default());
        assert!(!popups.contains(ui, request.surface));
        assert_eq!(ui.tree.layer_surface(fallback_root), None);
        assert_eq!(ui.tree.focused(), Some(anchor));
    }

    let _ = state
        .0
        .tree
        .dispatch(root, InputEvent::WindowFocus(true), Default::default());
    open(&mut state, NativePopupPolicy::Menu);
    assert!(state.1.close(&mut state.0, request.surface));
    assert_eq!(state.0.tree.focused(), Some(anchor));

    open(&mut state, NativePopupPolicy::Menu);
    assert!(state.1.close_all(Some(&mut state.0)));
    assert_eq!(state.0.tree.focused(), Some(anchor));

    struct InterceptBlur;
    impl HostApp for InterceptBlur {
        fn intercept_input(
            &mut self,
            _: SurfaceId,
            _: &mut HostedSurface,
            event: &InputEvent,
        ) -> bool {
            matches!(event, InputEvent::WindowFocus(false))
        }
    }

    open(&mut state, NativePopupPolicy::Menu);
    let (ui, popups) = &mut state;
    ui.step(frame_input(root, screen, 0.0), &mut text, None)
        .unwrap();
    let blur = InputEvent::WindowFocus(false);
    let intercepted = InterceptBlur.intercept_input(SurfaceId::ROOT, ui, &blur);
    if !intercepted {
        let _ = ui.tree.dispatch(root, blur, Default::default());
    }
    assert!(intercepted && ui.tree.window_has_focus(root));
    assert!(popups.contains(ui, request.surface));
    assert!(!popups.sync_owner(Some(ui), true, None));
    assert!(!popups.sync_owner(Some(ui), true, Some(true)));
    assert!(popups.sync_owner(Some(ui), true, Some(false)));
    assert!(!popups.contains(ui, request.surface));
    assert_eq!(ui.tree.layer_surface(fallback_root), None);
    assert_eq!(ui.tree.focused(), Some(anchor));

    assert!(state.0.tree.set_focus_in(root, prior_focus));
    open(&mut state, NativePopupPolicy::NonActivating);
    let (ui, popups) = &mut state;
    ui.step(frame_input(root, screen, 0.0), &mut text, None)
        .unwrap();
    assert_eq!(ui.tree.focused(), Some(prior_focus));
    for event in [
        escape(),
        outside(PointerPhase::Down(PointerButton::Primary)),
        outside(PointerPhase::Up(PointerButton::Primary)),
        InputEvent::WindowFocus(false),
    ] {
        let _ = ui.tree.dispatch(root, event, Default::default());
        assert!(popups.contains(ui, request.surface));
    }
    assert!(!popups.sync_owner(Some(ui), true, Some(false)));
    assert!(popups.contains(ui, request.surface));
    assert!(popups.sync_owner(Some(ui), false, None));
    assert!(!popups.contains(ui, request.surface));
    assert_eq!(window_creations, 0);
}

#[test]
fn native_popup_family_survives_focus_entering_the_popup_until_focus_leaves() {
    let owner = HostWindowId::PRIMARY;
    let popup = HostWindowId(2);
    let submenu = HostWindowId(3);
    let other = HostWindowId(4);
    let other_popup = HostWindowId(5);
    let popups = [(popup, owner), (submenu, popup), (other_popup, other)];

    for focused in [owner, popup, submenu] {
        assert_eq!(
            popup_dismissals(&popups, Some(focused), |_| true, |_| true),
            [other_popup]
        );
    }
    assert_eq!(
        popup_dismissals(&popups, Some(other), |_| true, |_| true),
        [popup, submenu]
    );
    assert_eq!(
        popup_dismissals(&popups, None, |_| true, |_| true),
        [popup, submenu, other_popup]
    );
}

#[test]
fn minimizing_the_owner_dismisses_even_its_focused_popup_descendants() {
    let owner = HostWindowId::PRIMARY;
    let popup = HostWindowId(2);
    let submenu = HostWindowId(3);
    assert_eq!(
        popup_dismissals(
            &[(popup, owner), (submenu, popup)],
            Some(submenu),
            |id| id != owner,
            |id| id != popup
        ),
        [popup, submenu]
    );
}

#[test]
fn closing_a_popup_applies_its_surface_lifecycle() {
    struct App;
    impl HostApp for App {}

    let id = SurfaceId(4);
    let screen = UiSurface::ScreenOverlay {
        width: 90.0,
        height: 60.0,
        scale_factor: 1.0,
    };
    for (lifecycle, retained_paint) in [
        (KeepLifecycle::Keep, Some(true)),
        (KeepLifecycle::Release, Some(false)),
        (KeepLifecycle::Destroy, None),
    ] {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.focus_mode = fret_core::FocusMode::All;
                style.width = Length::Px(40.0);
                style.height = Length::Px(20.0);
                style.background = Color::from_srgb8(40, 82, 100, 255);
            }),
        );
        tree.set_focus(Some(root));
        let tree_id = tree.id();
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut text = TextLayoutCache::new();
        ui.step(frame_input(root, screen, 0.0), &mut text, None)
            .unwrap();
        let paint = ui.draw_list().commands().to_vec();
        assert!(!paint.is_empty());
        let mut surfaces = [(id, (Box::new(ui), lifecycle))].into_iter().collect();

        let _ = suspend_surface(
            &mut App,
            &mut Default::default(),
            &mut surfaces,
            (crate::HostWindowId::PRIMARY, id),
            &mut text,
        );

        let Some(retained_paint) = retained_paint else {
            assert!(!surfaces.contains_key(&id));
            continue;
        };
        let (ui, _) = &surfaces[&id];
        assert_eq!(ui.tree.id(), tree_id);
        assert_eq!(ui.tree.focused(), None);
        assert_eq!(ui.focused, Some(root));
        if retained_paint {
            assert_eq!(ui.draw_list().commands(), paint);
        } else {
            assert!(ui.draw_list().commands().is_empty());
        }

        // Closing a reopened popup before its first presentation keeps the remembered focus.
        let _ = suspend_surface(
            &mut App,
            &mut Default::default(),
            &mut surfaces,
            (crate::HostWindowId::PRIMARY, id),
            &mut text,
        );
        assert_eq!(surfaces[&id].0.focused, Some(root));
    }
}

#[cfg(feature = "backend-cpu")]
impl super::Driver<()> {
    pub(in crate::session) fn native_popup_retry(
        events: &dyn winit::event_loop::ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use crate::session::{ActiveDocumentPane, HostCommand, driver::Driver};
        use winit::event::WindowEvent;

        const PRIMARY: HostWindowId = HostWindowId::PRIMARY;
        const POPUP: SurfaceId = SurfaceId(4);
        const ABORT: &str = "injected first popup frame failure";

        #[derive(Default)]
        struct App {
            fail_flush: bool,
            errors: Vec<(HostWindowId, String)>,
            presentations: Vec<(HostWindowId, SurfaceId)>,
            documents: Vec<Option<ActiveDocumentPane>>,
        }
        impl HostApp for App {
            fn flush_surface_mounts(
                &mut self,
                id: SurfaceId,
                runtime: &mut UiSurfaceRuntime<'_>,
            ) -> Result<(), BlueprintError> {
                if id == POPUP && std::mem::take(&mut self.fail_flush) {
                    return Err(BlueprintError::new(Default::default(), ABORT));
                }
                runtime.flush(std::iter::empty())
            }

            fn cpu_presented(
                &mut self,
                surface: SurfaceId,
                window: HostWindowId,
                _: fret_cpu::CpuFrameStats,
            ) -> Vec<HostCommand> {
                self.presentations.push((window, surface));
                Vec::new()
            }

            fn active_document_context(&mut self, document: Option<ActiveDocumentPane>) {
                self.documents.push(document);
            }

            fn on_error(&mut self, id: HostWindowId, error: &str) {
                self.errors.push((id, error.into()));
            }
        }

        fn box_surface(width: f32, height: f32, background: Color) -> HostedSurface {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(width);
                    style.height = Length::Px(height);
                    style.background = background;
                }),
            );
            HostedSurface::new(tree, Default::default(), Default::default(), root)
        }

        let mut owner = box_surface(400.0, 300.0, Color::from_srgb8(40, 82, 100, 255));
        let anchor = owner.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(40.0);
                style.height = Length::Px(20.0);
                style.background = Color::from_srgb8(146, 211, 237, 255);
            }),
        );
        owner.tree.append_child(owner.root, anchor).unwrap();
        let fallback = owner.tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut session = Driver::<App>::native_test_session(owner);
        let popup_content = box_surface(90.0, 32.0, Color::from_srgb8(247, 186, 94, 255));
        assert!(session.add_tab(POPUP, popup_content, KeepLifecycle::Keep));
        let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
        let document = Some(ActiveDocumentPane {
            window: PRIMARY,
            surface: SurfaceId::ROOT,
        });
        assert_eq!(driver.app.documents, [document]);
        assert_eq!(driver.session.active_document_context(), document);

        driver.native_test_command(
            events,
            HostCommand::OpenPopup(NativePopup {
                owner: PRIMARY,
                surface: POPUP,
                anchor,
                placement: Placement::default(),
                working_area: None,
                fallback_root: fallback,
            }),
        );
        assert!(driver.app.errors.is_empty(), "{:?}", driver.app.errors);
        let popup = driver
            .session
            .window_for_surface(POPUP)
            .expect("native popup window");
        assert_ne!(popup, PRIMARY);
        let native = driver.session.windows[&popup].window.id();
        assert_eq!(driver.session.windows[&popup].pending, Some(POPUP));

        driver.app.fail_flush = true;
        driver.native_test_event(events, popup, WindowEvent::RedrawRequested);
        assert!(
            matches!(driver.app.errors.as_slice(), [(id, error)] if *id == popup && error.contains(ABORT))
        );
        let window = &driver.session.windows[&popup];
        assert!(!window.retiring);
        assert!(!window.revealed);
        assert_eq!(window.pending, Some(POPUP));
        assert_eq!(window.active, None);
        assert_eq!(driver.app.presentations, [(PRIMARY, SurfaceId::ROOT)]);
        assert_eq!(driver.session.active_document_context(), document);

        driver.native_test_command(events, HostCommand::Redraw(POPUP));
        driver.native_test_event(events, popup, WindowEvent::RedrawRequested);
        let window = &driver.session.windows[&popup];
        assert_eq!(window.window.id(), native);
        assert_eq!(window.active, Some(POPUP));
        assert_eq!(window.pending, None);
        assert!(window.revealed);
        assert_eq!(driver.app.errors.len(), 1);
        assert_eq!(
            driver.app.presentations,
            [(PRIMARY, SurfaceId::ROOT), (popup, POPUP)]
        );
        if let Some(directory) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
            capture_popup_frame(
                &driver.session,
                [PRIMARY, popup],
                std::path::Path::new(&directory),
            );
        }
        driver.native_test_event(events, PRIMARY, WindowEvent::Focused(false));
        driver.native_test_event(events, popup, WindowEvent::Focused(true));
        assert_eq!(driver.session.active_document_context(), document);
        driver.native_test_event(events, popup, WindowEvent::CloseRequested);
        assert!(driver.session.window_for_surface(POPUP).is_none());
        assert_eq!(driver.session.active_document_context(), document);
        assert_eq!(driver.app.documents, [document]);
    }
}

#[cfg(feature = "backend-cpu")]
fn capture_popup_frame(
    host: &crate::session::HostSession,
    windows: [HostWindowId; 2],
    directory: &std::path::Path,
) {
    use super::{PlatformWindowSeam, client_bounds};
    use crate::cpu::{HeadlessCpuPresenter, PresentFrame};
    use fret_render::DamageRegion;

    let frames = windows.map(|id| {
        let window = &host.windows[&id];
        let ui = &host.surfaces[&window.active.unwrap()].0;
        let bounds = client_bounds(window.window.as_ref()).unwrap();
        let position = [bounds.x(), bounds.y()].map(|axis| axis.round() as i32);
        let size = [bounds.width(), bounds.height()].map(|axis| axis.round() as u32);
        let mut renderer = HeadlessCpuPresenter::default();
        renderer.present(PresentFrame {
            list: &ui.list,
            size,
            scale_factor: (window.coordinates.scale() / window.window.desktop_scale()) as f32,
            damage: DamageRegion::FULL,
            fonts: &host.text,
        });
        (position, size, renderer)
    });
    let origin = [0, 1].map(|axis| frames[0].0[axis].min(frames[1].0[axis]));
    let [width, height] = [0, 1].map(|axis| {
        frames
            .iter()
            .map(|(position, size, _)| (position[axis] - origin[axis]) as u32 + size[axis])
            .max()
            .unwrap()
    });
    let mut image = vec![0; (width * height * 4) as usize];
    for (position, [cols, rows], renderer) in frames {
        let [x, y] = [0, 1].map(|axis| (position[axis] - origin[axis]) as u32);
        for row in 0..rows {
            let source = (row * cols * 4) as usize;
            let destination = ((y + row) * width * 4 + x * 4) as usize;
            let length = (cols * 4) as usize;
            image[destination..destination + length]
                .copy_from_slice(&renderer.pixels()[source..source + length]);
        }
    }
    std::fs::create_dir_all(directory).unwrap();
    let file = std::fs::File::create(directory.join("native-popup.png")).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&image)
        .unwrap();
}
