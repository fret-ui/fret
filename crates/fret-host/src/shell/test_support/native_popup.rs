use super::{
    HostEnvironment, HostedSurface, InTreePopups, NativePopup, NativePopupHop, NativePopupPolicy,
    OutsidePressRoute, PopupBacking, PopupBackingStep, PopupContentRevision, PopupCreationError,
    PopupGeometryCommit, PopupOutsidePresses, Target, anchor_bounds, popup_dismissals,
    popup_opener, popup_release_hit, present_popup,
};
use crate::session::{
    HostApp, HostError, SurfaceCoordinates, UiSurfaceRuntime, driver::suspend_surface, frame_input,
};
use crate::{HostWindowId, SurfaceId};
use fret_core::behaviors::{
    KeepLifecycle, Layer, LayerKind, Placement, PlacementAlign, PlacementSide,
};
use fret_core::input::PointerPhase;
use fret_core::layout::{
    AvailableSpace, AxisSizing, ContainerTopology, Display, LayoutDirection, Length, Overflow, Size,
};
use fret_core::semantics::{SemanticsFlags, SemanticsNode};
use fret_core::text::{ResolvedTextStyle, TextLayoutCache};
use fret_core::{
    ActionId, EventKind, FocusMode, InputDeviceId, InputEvent, KeyCode, KeyStroke, NodeId,
    NodeKind, NodeStyle, PointerButton, PointerId, UiTree,
};
use fret_data::{BlueprintError, DataStore, UiValue, parse_blueprint};
use fret_data::{patch::mount_blueprint, runtime::MountedBundle};
use fret_render::{Color, Rect, UiSurface};
use winit::dpi::{PhysicalPosition, PhysicalSize};

fn physical_target(anchor: Rect, area: Rect, scale: f32) -> Target {
    Target {
        anchor,
        area,
        scale,
        backing: 1.0,
        dpi: f64::from(scale),
        rtl: false,
    }
}

fn frame_position(frame: super::Frame) -> [i32; 2] {
    [
        frame.bounds.x().round() as i32,
        frame.bounds.y().round() as i32,
    ]
}

const POPUP_SCREEN: UiSurface = UiSurface::ScreenOverlay {
    width: 320.0,
    height: 240.0,
    scale_factor: 1.0,
};
const POPUP_AREA: Rect = Rect::new(0.0, 0.0, 320.0, 240.0);

fn popup_box([x, y, width, height]: [f32; 4]) -> NodeStyle {
    NodeStyle::default().with(|style| {
        style.topology = Some(ContainerTopology::Stack);
        style.w = Some(AxisSizing::Length(Length::Px(width)));
        style.h = Some(AxisSizing::Length(Length::Px(height)));
        style.offset_x = Some(Length::Px(x));
        style.offset_y = Some(Length::Px(y));
        style.focus_mode = FocusMode::All;
    })
}

fn popup_request(anchor: NodeId, fallback_root: NodeId) -> NativePopup {
    NativePopup {
        owner: HostWindowId::PRIMARY,
        surface: SurfaceId(4),
        anchor,
        fallback_root,
        placement: Placement {
            gap: 6.0,
            ..Placement::default()
        },
        working_area: None,
    }
}

fn scroll_popup_fixture() -> (HostedSurface, NodeId, NativePopup) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, popup_box([0.0, 0.0, 320.0, 240.0]));
    let scroller = tree
        .spawn_child(
            root,
            NodeKind::Box,
            popup_box([40.0, 50.0, 150.0, 65.0]).with(|style| style.overflow_y = Overflow::Scroll),
        )
        .unwrap();
    let content = tree
        .spawn_child(scroller, NodeKind::Box, popup_box([0.0, 0.0, 140.0, 220.0]))
        .unwrap();
    let anchor = tree
        .spawn_child(
            content,
            NodeKind::Box,
            popup_box([10.0, 40.0, 80.0, 40.0])
                .with(|style| style.direction = LayoutDirection::Rtl),
        )
        .unwrap();
    let popup = tree.spawn(NodeKind::Box, popup_box([0.0, 0.0, 56.0, 24.0]));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    ui.step(
        frame_input(root, POPUP_SCREEN, 0.0),
        &mut TextLayoutCache::new(),
        None,
    )
    .unwrap();
    (ui, scroller, popup_request(anchor, popup))
}

#[test]
fn native_popup_bottom_start_matches_in_tree_rtl_placement() {
    for (align, x) in [(PlacementAlign::Start, 74), (PlacementAlign::End, 50)] {
        let (mut ui, scroller, mut request) = scroll_popup_fixture();
        request.placement.align = align;
        assert!(ui.tree.set_scroll_offset(scroller, [0.0, 24.0]));
        let mut popups = InTreePopups::default();
        popups
            .open(&mut ui, request, NativePopupPolicy::Menu)
            .unwrap();
        ui.step(
            frame_input(ui.root, POPUP_SCREEN, 0.0),
            &mut TextLayoutCache::new(),
            None,
        )
        .unwrap();
        let reference = anchor_bounds(&ui, request.anchor).unwrap();
        let mut target = physical_target(reference, POPUP_AREA, 1.0);
        target.rtl = ui.tree.resolved_layout_direction(request.anchor).is_rtl();
        let native = target.frame([56.0, 24.0], request.placement).unwrap();
        let fallback = ui
            .tree
            .layer_placement(request.fallback_root)
            .unwrap()
            .bounds;
        assert_eq!(frame_position(native), [x, 112]);
        assert_eq!(super::desktop_rect(native.bounds), fallback);
    }
}

#[test]
fn native_popup_retires_when_its_anchor_leaves_a_scrollport() {
    let (mut ui, scroller, request) = scroll_popup_fixture();
    let child = HostedSurface::new(
        UiTree::new(),
        Default::default(),
        Default::default(),
        NodeId::default(),
    );
    let opener = popup_opener(&ui, request.anchor).unwrap();
    let hop = NativePopupHop::new(HostWindowId(2), &child, opener);
    assert!(hop.opener_is_current(&ui));
    assert!(ui.tree.set_scroll_offset(scroller, [0.0, 88.0]));
    assert_eq!(ui.tree.occupant_id(request.anchor), Some(opener.0));
    assert!(
        POPUP_AREA
            .intersection(ui.tree.visual_bounds(request.anchor).unwrap())
            .is_some()
    );
    assert_eq!(anchor_bounds(&ui, request.anchor), None);
    assert!(!hop.opener_is_current(&ui));
}

#[test]
fn native_popup_uses_the_visible_fragment_of_a_partially_clipped_anchor() {
    let (ui, _, request) = scroll_popup_fixture();
    assert_eq!(
        ui.tree.visual_bounds(request.anchor),
        Some(Rect::new(50.0, 90.0, 80.0, 40.0))
    );
    let visible = anchor_bounds(&ui, request.anchor).unwrap();
    assert_eq!(visible, Rect::new(50.0, 90.0, 80.0, 25.0));
    let target = physical_target(visible, POPUP_AREA, 1.0);
    let frame = target.frame([56.0, 24.0], request.placement).unwrap();
    assert_eq!(frame_position(frame), [50, 121]);
}

#[test]
fn native_popup_remeasures_before_reposition_when_content_and_anchor_change() {
    let (mut ui, _, request) = scroll_popup_fixture();
    let root = ui.root;
    let target = physical_target(Rect::new(120.0, 80.0, 40.0, 20.0), POPUP_AREA, 1.0);
    let committed = PopupGeometryCommit {
        target,
        content: PopupContentRevision::read(&ui),
        frame: target.frame([56.0, 24.0], request.placement).unwrap(),
    };
    let moved = Target {
        anchor: target.anchor.translated([20.0, 10.0]),
        ..target
    };
    let reused = committed
        .update(moved, committed.content, false, request.placement, || {
            Err(HostError::PopupUnavailable)
        })
        .unwrap();
    assert_eq!(reused.frame.size, committed.frame.size);
    assert_eq!(frame_position(reused.frame), [140, 116]);

    ui.tree
        .node_mut(root)
        .unwrap()
        .edit_style(|style| style.w = Some(AxisSizing::Length(Length::Px(88.0))))
        .unwrap();
    assert!(!ui.tree.has_settled_surface_layout(root));
    let measure = |ui: &mut HostedSurface, target: Target| {
        Ok((
            target.frame([88.0, 38.0], request.placement).unwrap(),
            PopupContentRevision::read(ui),
        ))
    };
    for (target, invalidated, size) in [
        (moved, true, PhysicalSize::new(88, 38)),
        (
            Target {
                scale: 1.5,
                dpi: 1.5,
                area: Rect::new(20.0, 10.0, 280.0, 180.0),
                ..moved
            },
            false,
            PhysicalSize::new(132, 57),
        ),
        (
            Target {
                area: Rect::new(20.0, 10.0, 280.0, 180.0),
                ..moved
            },
            false,
            PhysicalSize::new(88, 38),
        ),
    ] {
        let mut calls = 0;
        let prepared = committed
            .update(
                target,
                committed.content,
                invalidated,
                request.placement,
                || {
                    calls += 1;
                    measure(&mut ui, target)
                },
            )
            .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(prepared.frame.size, size);
        assert_eq!(
            prepared.frame,
            target.frame([88.0, 38.0], request.placement).unwrap()
        );
        assert_eq!(frame_position(committed.frame), [120, 106]);
    }
}

#[test]
fn native_popup_geometry_survives_unrelated_before_frame_store_writes() {
    let (mut ui, _, request) = scroll_popup_fixture();
    let target = physical_target(anchor_bounds(&ui, request.anchor).unwrap(), POPUP_AREA, 1.0);
    let geometry = PopupGeometryCommit {
        target,
        content: PopupContentRevision::read(&ui),
        frame: target.frame([56.0, 24.0], request.placement).unwrap(),
    };
    let path = ui.store.path("telemetry.frames");
    for frame in 1..=4 {
        let previous = ui.store.value_revision();
        assert!(ui.store.set(path, UiValue::I64(frame)));
        ui.request_publication_after(previous);
        assert!(ui.store.value_revision() > previous);
        assert!(geometry.matches_content(&ui), "frame {frame}");
    }
    ui.tree
        .node_mut(ui.root)
        .unwrap()
        .edit_style(|style| {
            style.h = Some(AxisSizing::Length(Length::Px(160.0)));
        })
        .unwrap();
    assert!(!geometry.matches_content(&ui));
}

#[test]
fn native_popup_moves_to_150_percent_dpi_before_confirming_its_backing() {
    use PopupBackingStep::{Move, Ready, Resize, Wait};

    let (ui, _, request) = scroll_popup_fixture();
    let from = physical_target(Rect::new(80.0, 80.0, 30.0, 20.0), POPUP_AREA, 1.0);
    let to = physical_target(
        Rect::new(460.0, 80.0, 45.0, 30.0),
        Rect::new(320.0, 0.0, 480.0, 360.0),
        1.5,
    );
    let original = PopupGeometryCommit {
        target: from,
        frame: from.frame([56.0, 24.0], request.placement).unwrap(),
        content: PopupContentRevision::read(&ui),
    };
    let prepared = original
        .update(to, original.content, false, request.placement, || {
            Ok((
                to.frame([56.0, 24.0], request.placement).unwrap(),
                original.content,
            ))
        })
        .unwrap();
    assert_eq!(original.frame.size, PhysicalSize::new(56, 24));
    assert_eq!(prepared.frame.size, PhysicalSize::new(84, 36));
    assert_eq!(frame_position(prepared.frame), [460, 119]);

    let mut backing = PopupBacking::default();
    let desired = prepared.frame.size;
    // Even an already matching physical extent at 100% cannot confirm the commit.
    assert_eq!(backing.prepare(prepared, 1.0, desired, false), Move);
    assert_eq!(backing.prepare(prepared, 1.0, desired, true), Wait);
    assert_eq!(backing.on_scale_changed(prepared, 1.5), Some(desired));
    let suggested = PhysicalSize::new(126, 54);
    assert_eq!(backing.prepare(prepared, 1.5, suggested, false), Resize);
    assert_eq!(backing.prepare(prepared, 1.5, suggested, false), Wait);
    assert_eq!(backing.prepare(prepared, 1.5, desired, false), Move);
    assert_eq!(backing.prepare(prepared, 1.5, desired, false), Wait);
    assert_eq!(backing.prepare(prepared, 1.5, desired, true), Ready);
}

#[test]
fn native_popup_uses_the_release_point_when_the_owner_holds_mouse_capture() {
    use dockspace::PhysicalRect;

    let owner = HostWindowId::PRIMARY;
    let popup = HostWindowId(2);
    let client = PhysicalRect::new(-480.0, 40.0, 470.0, 300.0).unwrap();
    let bounds = PhysicalRect::new(-50.0, 100.0, 90.0, 40.0).unwrap();
    let contact = (InputDeviceId::DEFAULT, PointerId::Mouse);
    let outside = Some((popup, NativePopupPolicy::Menu.outside_press().unwrap()));
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    let mut presses = PopupOutsidePresses::default();
    assert_eq!(
        presses.route(owner, contact, down, outside),
        OutsidePressRoute::Consume
    );
    let release = |x, y| {
        popup_release_hit(
            owner,
            PhysicalPosition::new(x, y),
            client,
            1.5,
            [(popup, bounds)].into_iter(),
        )
    };
    // The owner receives both events. The release lies past the owner's right edge in desktop space.
    let over_popup = release(750.0, 105.0);
    assert_eq!(over_popup, popup);
    assert_eq!(
        presses.route(over_popup, contact, up, None),
        OutsidePressRoute::Consume
    );
    assert_eq!(
        presses.route(owner, contact, down, outside),
        OutsidePressRoute::Consume
    );
    let over_owner = release(30.0, 105.0);
    assert_eq!(over_owner, owner);
    assert_eq!(
        presses.route(over_owner, contact, up, outside),
        OutsidePressRoute::Dismiss(popup)
    );
}

#[test]
fn native_and_fallback_menu_handle_the_same_outside_pointer_sequence() {
    for native in [false, true] {
        let (mut ui, _, request) = scroll_popup_fixture();
        let root = ui.root;
        let button = ui
            .tree
            .spawn_child(root, NodeKind::Box, popup_box([220.0, 40.0, 60.0, 32.0]))
            .unwrap();
        let action = ActionId(13);
        ui.tree
            .set_event_actions(button, &[(EventKind::Click, action)]);
        let owner = request.owner;
        let window = HostWindowId(2);
        let policy = NativePopupPolicy::Menu;
        let mut popups = InTreePopups::default();
        let mut shown = native;
        if !native {
            popups.open(&mut ui, request, policy).unwrap();
        }
        ui.step(
            frame_input(root, POPUP_SCREEN, 0.0),
            &mut TextLayoutCache::new(),
            None,
        )
        .unwrap();
        let outside_point = [235.0, 55.0];
        let inside_point =
            ui.tree
                .layer_placement(request.fallback_root)
                .map_or([100.0, 128.0], |placed| {
                    let bounds = placed.bounds;
                    [
                        bounds.x + bounds.width / 2.0,
                        bounds.y + bounds.height / 2.0,
                    ]
                });
        if !native {
            assert_eq!(
                ui.tree.hit_test(root, inside_point),
                Some(request.fallback_root)
            );
        }
        let mut presses = PopupOutsidePresses::default();
        let contact = (InputDeviceId::DEFAULT, PointerId::Mouse);
        let down = PointerPhase::Down(PointerButton::Primary);
        let up = PointerPhase::Up(PointerButton::Primary);
        let mut route = |phase, inside, expected_open| {
            let point = if inside { inside_point } else { outside_point };
            let mut forward = true;
            if native {
                let hit = if inside { window } else { owner };
                let outside = (shown && !inside).then(|| (window, policy.outside_press().unwrap()));
                match presses.route(hit, contact, phase, outside) {
                    OutsidePressRoute::Pass => forward = !inside,
                    OutsidePressRoute::Consume => forward = false,
                    OutsidePressRoute::Dismiss(id) => {
                        assert_eq!(id, window);
                        shown = false;
                        forward = false;
                    }
                }
            }
            if forward {
                let _ = ui
                    .tree
                    .dispatch(root, phase.at(contact.1, point), Default::default());
            }
            assert_eq!(
                if native {
                    shown
                } else {
                    popups.contains(&ui, request.surface)
                },
                expected_open,
                "native={native}, phase={phase:?}, inside={inside}"
            );
            ui.tree.pending_actions().iter().filter(|action| matches!(action, fret_core::UiAction::Trigger { source, .. } if *source == button)).count()
        };
        assert_eq!(route(down, false, true), 0);
        assert_eq!(route(up, true, true), 0);
        assert_eq!(route(down, false, true), 0);
        assert_eq!(route(PointerPhase::Move([1.0, 1.0]), false, true), 0);
        assert_eq!(route(up, false, false), 0);
        assert_eq!(route(down, false, false), 0);
        assert_eq!(route(up, false, false), 1);
    }
}

#[test]
fn native_popup_creation_failure_falls_back_only_for_recoverable_errors() {
    use winit::error::CreateWindowError;

    let mut fallbacks = 0;
    let fallback = |fallbacks: &mut usize| {
        *fallbacks += 1;
        Ok(())
    };
    for error in [
        HostError::Window(CreateWindowError::PopupNotSupported),
        HostError::Gpu("surface rejected".into()),
    ] {
        present_popup(
            &mut fallbacks,
            Some(()),
            |_, ()| Err(PopupCreationError::from_window(error)),
            fallback,
        )
        .unwrap();
    }
    let error = HostError::Blueprint(BlueprintError::new(
        Default::default(),
        "invalid popup mount",
    ));
    assert!(
        matches!(present_popup(&mut fallbacks, Some(()), |_, ()| Err(PopupCreationError::from_window(error)), fallback), Err(HostError::Blueprint(error)) if error.message == "invalid popup mount")
    );
    assert!(matches!(
        present_popup(
            &mut fallbacks,
            Some(()),
            |_, ()| Err(PopupCreationError::from_window(HostError::MissingSurface(
                SurfaceId(4)
            ))),
            fallback
        ),
        Err(HostError::MissingSurface(SurfaceId(4)))
    ));
    assert_eq!(fallbacks, 2);
}

#[test]
fn unavailable_native_geometry_does_not_mask_a_missing_popup_surface() {
    use crate::session::{HostConfig, HostSession, driver::native_shutdown::NoWindows};

    let (ui, _, request) = scroll_popup_fixture();
    let mut host =
        HostSession::new_with_fonts(HostConfig::default(), ui, crate::FontPolicy::BundledOnly);
    let (available, _, _) = scroll_popup_fixture();
    let registered = SurfaceId(5);
    assert!(host.add_tab(registered, available, KeepLifecycle::Keep));
    let mut driver = super::Driver::new(host, ());
    assert!(matches!(
        driver.open_unpresented_popup(&NoWindows, None, request, NativePopupPolicy::Menu, true),
        Err(HostError::MissingSurface(surface)) if surface == request.surface
    ));
    let valid = NativePopup {
        surface: registered,
        ..request
    };
    assert!(matches!(
        driver.open_unpresented_popup(&NoWindows, None, valid, NativePopupPolicy::Menu, true),
        Err(HostError::PopupUnavailable)
    ));
    assert!(driver.session.surfaces.contains_key(&registered));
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
fn popup_layout_is_profiled_on_initial_measure_and_failed_remeasure() {
    use fret_render::{ProfileEvent::*, ProfileSpan::Layout, RecordingProfiler};
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, popup_box([0.0, 0.0, 80.0, 30.0]));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = TextLayoutCache::new();
    let request = popup_request(root, root);
    let target = physical_target(Rect::new(10.0, 10.0, 10.0, 10.0), POPUP_AREA, 1.0);
    let mut log = RecordingProfiler::default();
    request
        .measure(
            &mut ui,
            &mut (),
            target,
            (&HostEnvironment::default(), 1.0),
            &mut text,
            Some(&mut log),
        )
        .unwrap();
    assert_eq!(log.events(), [Enter(Layout), Exit(Layout)]);
    log.clear();
    let mut tree = UiTree::new();
    let empty = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), empty);
    let input = request.frame_input(empty, target, 0.0);
    assert!(matches!(
        request.measure_published(&mut ui, &mut (), target, input, &mut text, Some(&mut log)),
        Err(HostError::PopupUnavailable)
    ));
    assert_eq!(log.events(), [Enter(Layout), Exit(Layout)]);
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
            None,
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
            None,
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
        mount: MountedBundle,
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
                request.measure(&mut ui, &mut app, target, (&preferences, 1.0), &mut text, None),
                Err(HostError::Blueprint(error)) if error.message == "popup refresh failed"
            ));
            assert_eq!(ui.tree.bounds(root), previous);
            assert_eq!(ui.tree.children(content).len(), 2);
        }
        let frame = request
            .measure(
                &mut ui,
                &mut app,
                target,
                (&preferences, 1.0),
                &mut text,
                None,
            )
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
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 200.0, 120.0))
        .unwrap();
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
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            Layer::new(menu, LayerKind::Menu),
        ))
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
    for (index, dismiss) in [escape(), outside(PointerPhase::Up(PointerButton::Primary))]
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
    let opening = ui.tree.opening_id(fallback_root).unwrap();
    assert!(!popups.sync_owner(Some(ui), true));
    assert!(!popups.dismiss_blur(ui, request.surface, opening, true));
    assert!(popups.dismiss_blur(ui, request.surface, opening, false));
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
    let opening = ui.tree.opening_id(fallback_root).unwrap();
    assert!(!popups.dismiss_blur(ui, request.surface, opening, false));
    assert!(popups.contains(ui, request.surface));
    assert!(popups.sync_owner(Some(ui), false));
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
        use crate::session::{
            ActiveDocumentPane, FrameRequests, HostCommand, HostEvent, HostEventProxy,
            PopupOpening, SharedCpuContext, driver::Driver,
        };
        use winit::event::{ButtonSource, ElementState, MouseButton, WindowEvent};

        use super::{PlatformWindowSeam, client_bounds};

        const PRIMARY: HostWindowId = HostWindowId::PRIMARY;
        const POPUP: SurfaceId = SurfaceId(4);
        const CLICK: ActionId = ActionId(79);
        const ABORT: &str = "injected first popup frame failure";

        #[derive(Default)]
        struct App {
            fail_flush: bool,
            errors: Vec<(HostWindowId, String)>,
            presentations: Vec<(HostWindowId, SurfaceId)>,
            documents: Vec<Option<ActiveDocumentPane>>,
            before_popup_frames: i64,
            owner_clicks: usize,
            restorable: Option<(SurfaceId, HostedSurface)>,
            openings: Vec<(SurfaceId, PopupOpening)>,
        }
        impl HostApp for App {
            fn on_popup_opened(&mut self, surface: SurfaceId, opening: PopupOpening) {
                self.openings.push((surface, opening));
            }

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

            fn before_cpu_frame(
                &mut self,
                surface: SurfaceId,
                ui: &mut HostedSurface,
                _: &mut SharedCpuContext,
                _: fret_data::frame::SurfaceFrameInput,
                _: &mut TextLayoutCache,
            ) -> FrameRequests {
                if surface == POPUP {
                    self.before_popup_frames += 1;
                    let path = ui.store.path("telemetry.frames");
                    assert!(ui.store.set(path, UiValue::I64(self.before_popup_frames)));
                    let blue = if self.before_popup_frames % 2 == 0 {
                        88
                    } else {
                        94
                    };
                    ui.tree
                        .node_mut(ui.root)
                        .unwrap()
                        .set_background(Color::from_srgb8(247, 186, blue, 255))
                        .unwrap();
                }
                FrameRequests::default()
            }

            fn unhandled_action(&mut self, surface: SurfaceId, action: fret_core::UiAction) {
                if surface == SurfaceId::ROOT
                    && matches!(action, fret_core::UiAction::Trigger { action: CLICK, .. })
                {
                    self.owner_clicks += 1;
                }
            }

            fn restore_tab(&mut self, id: SurfaceId) -> Option<HostedSurface> {
                self.restorable
                    .take_if(|(surface, _)| *surface == id)
                    .map(|(_, ui)| ui)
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
        owner
            .tree
            .set_event_actions(anchor, &[(EventKind::Click, CLICK)]);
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

        let request = NativePopup {
            owner: PRIMARY,
            surface: POPUP,
            anchor,
            placement: Placement::default(),
            working_area: None,
            fallback_root: fallback,
        };
        driver.native_test_command(events, HostCommand::OpenPopup(request));
        assert!(driver.app.errors.is_empty(), "{:?}", driver.app.errors);
        let popup = driver
            .session
            .window_for_surface(POPUP)
            .expect("native popup window");
        assert_ne!(popup, PRIMARY);
        assert!(matches!(driver.app.openings.as_slice(), [(POPUP, _)]));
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
        for count in 2..=4 {
            driver.native_test_event(events, popup, WindowEvent::RedrawRequested);
            assert_eq!(driver.app.before_popup_frames, count);
            assert_eq!(driver.app.presentations.len(), count as usize + 1);
            assert_eq!(driver.app.presentations.last(), Some(&(popup, POPUP)));
        }

        let owner = &driver.session.windows[&PRIMARY];
        let at_anchor = {
            let ui = &driver.session.surfaces[&SurfaceId::ROOT].0;
            let anchor = anchor_bounds(ui, anchor).unwrap();
            let [x, y] = owner.input_mapping().physical_point([
                anchor.x + anchor.width / 2.0,
                anchor.y + anchor.height / 2.0,
            ]);
            PhysicalPosition::new(f64::from(x), f64::from(y))
        };
        let owner_client = client_bounds(owner.window.as_ref()).unwrap();
        let popup_client = client_bounds(driver.session.windows[&popup].window.as_ref()).unwrap();
        let scale = owner.window.desktop_scale();
        let over_popup = PhysicalPosition::new(
            (popup_client.x() + popup_client.width() / 2.0 - owner_client.x()) * scale,
            (popup_client.y() + popup_client.height() / 2.0 - owner_client.y()) * scale,
        );
        let button = |state, position| WindowEvent::PointerButton {
            device_id: None,
            state,
            position,
            primary: true,
            button: ButtonSource::Mouse(MouseButton::Left),
            is_macos_activation_click: false,
        };
        driver.native_test_event(events, PRIMARY, button(ElementState::Pressed, at_anchor));
        driver.native_test_event(events, PRIMARY, button(ElementState::Released, over_popup));
        assert_eq!(driver.session.window_for_surface(POPUP), Some(popup));
        assert_eq!(driver.app.owner_clicks, 0);

        driver.native_test_event(events, PRIMARY, WindowEvent::Focused(false));
        driver.native_test_event(events, popup, WindowEvent::Focused(true));
        assert_eq!(driver.session.active_document_context(), document);
        driver.native_test_event(events, popup, WindowEvent::CloseRequested);
        assert!(driver.session.window_for_surface(POPUP).is_none());
        assert_eq!(driver.session.active_document_context(), document);
        assert_eq!(driver.app.documents, [document]);

        let unavailable_geometry = NativePopup {
            surface: SurfaceId(5),
            working_area: Some(Rect::new(-1_000_000.0, -1_000_000.0, 100.0, 100.0)),
            ..request
        };
        assert!(matches!(
            driver.open_popup(
                events,
                unavailable_geometry,
                NativePopupPolicy::NonActivating
            ),
            Err(HostError::MissingSurface(SurfaceId(5)))
        ));
        let ui = &driver.session.surfaces[&SurfaceId::ROOT].0;
        assert_eq!(ui.tree.layer_surface(fallback), None);

        driver.app.restorable = Some((
            unavailable_geometry.surface,
            box_surface(90.0, 32.0, Color::BLACK),
        ));
        driver
            .open_popup(
                events,
                unavailable_geometry,
                NativePopupPolicy::NonActivating,
            )
            .unwrap();
        assert!(
            !driver
                .session
                .surfaces
                .contains_key(&unavailable_geometry.surface)
        );
        let ui = &driver.session.surfaces[&SurfaceId::ROOT].0;
        assert_eq!(ui.tree.layer_surface(fallback), Some(ui.root));

        let surface = unavailable_geometry.surface;
        let (opened_surface, first) = *driver.app.openings.last().unwrap();
        assert_eq!(opened_surface, surface);
        let (commands, receiver) = HostEventProxy::channel(events.create_proxy());
        driver.session.events = Some(receiver);
        let proxy_command = |driver: &mut Driver<App>, command| {
            use winit::application::ApplicationHandler;
            commands
                .send_event(HostEvent::Commands(vec![command]))
                .unwrap();
            driver.proxy_wake_up(events);
            driver.session.events.as_mut().unwrap().finish_tick();
        };
        let ui = driver.session.surface_mut(SurfaceId::ROOT).unwrap();
        ui.tree.set_exit_transition(fallback, true);
        proxy_command(&mut driver, HostCommand::ClosePopupOpening(first));
        assert!(
            driver.session.surfaces[&SurfaceId::ROOT]
                .0
                .tree
                .opening_id(fallback)
                .is_none()
        );
        driver.app.restorable = Some((surface, box_surface(90.0, 32.0, Color::BLACK)));
        driver.native_test_command(events, HostCommand::OpenPopup(unavailable_geometry));
        let (opened_surface, second) = *driver.app.openings.last().unwrap();
        assert_eq!(opened_surface, surface);
        assert_ne!(second, first);
        proxy_command(&mut driver, HostCommand::ClosePopupOpening(first));
        assert_eq!(driver.session.popup_opening(surface), Some(second));

        driver.capture_popup_blurs(PRIMARY, false);
        driver.native_test_command(events, HostCommand::ClosePopup(surface));
        driver.app.restorable = Some((surface, box_surface(90.0, 32.0, Color::BLACK)));
        driver.native_test_command(events, HostCommand::OpenPopup(unavailable_geometry));
        let third = driver.session.popup_opening(surface).unwrap();
        assert_ne!(third, second);
        driver
            .session
            .windows
            .get_mut(&PRIMARY)
            .unwrap()
            .set_focused(false);
        driver.dismiss_inactive_popups(events);
        assert_eq!(driver.session.popup_opening(surface), Some(third));
        assert!(
            driver.session.surfaces[&SurfaceId::ROOT]
                .0
                .tree
                .opening_id(fallback)
                .is_some()
        );
        let (_, third) = *driver.app.openings.last().unwrap();
        proxy_command(&mut driver, HostCommand::ClosePopupOpening(third));
        assert!(
            driver.session.surfaces[&SurfaceId::ROOT]
                .0
                .tree
                .opening_id(fallback)
                .is_none()
        );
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
