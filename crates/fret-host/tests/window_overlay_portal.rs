#![forbid(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]

use dockspace::{DockLayout, DockNode, ItemId};
use fret_core::{
    ActionId, InputDeviceId, NodeKind, NodeStyle, PointerButton, PointerFilter, PointerId, UiTree,
    behaviors::{KeepLifecycle, Layer, LayerKind, OpenPresentation},
    input::PointerPhase,
    layout::{LayoutPass, Length, ViewportMetrics},
};
use fret_host::{HostError, HostSession, SurfaceId, WindowChromeSlots, session::HostedSurface};
use fret_render::{Color, Rect};

#[path = "../src/shell/driver/input/dock_router/overlay.rs"]
mod overlay;

const SCENE: SurfaceId = SurfaceId::ROOT;
const TOP: SurfaceId = SurfaceId(2);
const OVERLAY: SurfaceId = SurfaceId(3);
const SCENE_RGB: [u8; 3] = [26, 36, 50];
const TOP_RGB: [u8; 3] = [18, 86, 90];
const PANEL_RGB: [u8; 3] = [234, 142, 40];
const SIZE: [f32; 2] = [320., 200.];

fn solid([red, green, blue]: [u8; 3]) -> Color {
    Color::from_srgb8(red, green, blue, 255)
}

fn surface(id: SurfaceId) -> HostedSurface {
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.);
            style.height = Length::Percent(100.);
            if id == OVERLAY {
                style.pointer_filter = PointerFilter::IgnoreSelf;
                style.padding.start = Length::Px(16.);
                style.padding.top = Length::Px(38.);
            } else {
                style.background = solid(if id == TOP { TOP_RGB } else { SCENE_RGB });
            }
        }),
    );
    let target = if id == OVERLAY {
        tree.spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.);
                style.height = Length::Px(100.);
                style.background = solid(PANEL_RGB);
            }),
        )
        .unwrap()
    } else {
        root
    };
    tree.set_click_action(target, Some(ActionId(1)));
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn slots() -> WindowChromeSlots {
    WindowChromeSlots::default().with_top(TOP, 38.)
}

fn session() -> HostSession {
    let mut host = HostSession::new(Default::default(), surface(SCENE));
    for id in [TOP, OVERLAY] {
        assert!(host.add_tab(id, surface(id), KeepLifecycle::Keep));
    }
    host.set_dockspace(DockLayout::single(DockNode::pane(
        ItemId::try_new(SCENE.0).unwrap(),
    )))
    .unwrap();
    host.set_window_chrome_slots(slots().with_overlay(OVERLAY))
        .unwrap();
    host
}

#[test]
fn validates_overlay_without_reserving_work_area() {
    let mut host = session();
    let config = slots().with_overlay(OVERLAY);
    assert_eq!(config.overlay(), Some(OVERLAY));
    assert_eq!(config.work_rect(SIZE), Rect::new(0., 38., 320., 162.));
    assert_eq!(
        config.with_bottom(SurfaceId(4), 12.).work_rect(SIZE),
        Rect::new(0., 38., 320., 150.)
    );
    for invalid in [
        slots().with_overlay(TOP),
        config.with_bottom(OVERLAY, 12.),
        slots().with_overlay(SCENE),
    ] {
        assert!(matches!(
            host.set_window_chrome_slots(invalid),
            Err(HostError::Dock)
        ));
    }
    assert!(matches!(
        host.set_window_chrome_slots(slots().with_overlay(SurfaceId(99))),
        Err(HostError::MissingSurface(SurfaceId(99)))
    ));
    host.set_window_chrome_slots(slots()).unwrap();
    assert_eq!(slots().overlay(), None);
}

#[cfg(feature = "backend-cpu")]
#[test]
fn dropdown_paints_below_the_header_and_clears_on_removal() {
    use fret_host::session::SurfaceCoordinates;
    let mut host = session();
    let coordinates = SurfaceCoordinates::new([320, 200], 1., 1.);
    let image = host.capture_dock_composite(&mut (), coordinates).unwrap();
    let pixel = |image: &fret_host::DockComposite, x: usize, y: usize| {
        let offset = (y * 320 + x) * 4;
        let rgba = &image.rgba()[offset..offset + 4];
        assert_eq!(rgba[3], 255);
        [rgba[0], rgba[1], rgba[2]]
    };
    assert_eq!(pixel(&image, 4, 10), TOP_RGB);
    assert_eq!(pixel(&image, 40, 80), PANEL_RGB);
    assert_eq!(pixel(&image, 200, 100), SCENE_RGB);
    assert_eq!(pixel(&image, 135, 137), PANEL_RGB);
    assert_eq!(pixel(&image, 136, 138), SCENE_RGB);
    if let Some(path) = std::env::var_os("FRET_P38_W1_PNG") {
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), 320, 200);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(image.rgba())
            .unwrap();
    }
    host.set_window_chrome_slots(slots()).unwrap();
    let cleared = host.capture_dock_composite(&mut (), coordinates).unwrap();
    assert_eq!(pixel(&cleared, 40, 80), SCENE_RGB);
}

#[test]
fn transparent_root_yields_to_bar_and_scene_while_capture_and_modal_hold_input() {
    let mut host = session();
    for (id, size) in [(TOP, [320., 38.]), (SCENE, [320., 162.]), (OVERLAY, SIZE)] {
        let ui = host.surface_mut(id).unwrap();
        ui.tree.layout(LayoutPass::new(ViewportMetrics::new(size)));
    }
    let claims = |ui: &HostedSurface, point| {
        overlay::claims_pointer(
            &ui.tree,
            ui.root,
            (InputDeviceId::DEFAULT, PointerId::Mouse),
            point,
        )
    };
    let send = |ui: &mut HostedSurface, phase: PointerPhase, point| {
        ui.tree
            .dispatch_surface_pointer(
                ui.root,
                phase.at(PointerId::Mouse, point),
                Default::default(),
            )
            .consumed
    };
    let down = PointerPhase::Down(PointerButton::Primary);
    let up = PointerPhase::Up(PointerButton::Primary);
    for (id, point, local) in [
        (TOP, [4., 10.], [4., 10.]),
        (SCENE, [200., 100.], [200., 62.]),
    ] {
        assert!(!claims(host.surface_mut(OVERLAY).unwrap(), point));
        let ui = host.surface_mut(id).unwrap();
        assert!(send(ui, down, local));
        assert!(send(ui, up, local));
    }
    let ui = host.surface_mut(OVERLAY).unwrap();
    let panel = [40., 80.];
    assert!(claims(ui, panel));
    assert!(send(ui, down, panel));
    assert!(claims(ui, [4., 10.]));
    assert!(send(ui, up, panel));
    assert!(!claims(ui, [4., 10.]));

    let modal = ui.tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(80.);
            style.height = Length::Px(60.);
        }),
    );
    ui.tree.set_click_action(modal, Some(ActionId(2)));
    ui.tree
        .open_presentation(OpenPresentation::surface(
            ui.root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    ui.tree.layout(LayoutPass::new(ViewportMetrics::new(SIZE)));
    for point in [[4., 10.], [200., 100.]] {
        assert!(claims(ui, point));
        let _ = send(ui, down, point);
        let _ = send(ui, up, point);
    }
    let bounds = ui.tree.visual_bounds(modal).unwrap();
    let center = [bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.];
    assert_eq!(ui.tree.hit_test(ui.root, center), Some(modal));
    assert!(send(ui, down, center));
    assert!(send(ui, up, center));
    assert!(ui.tree.close_layer(modal));
    assert!(!claims(ui, [200., 100.]));
}

#[test]
fn staged_overlay_slot_stays_uncommitted_until_presented_and_rejects_popup_reuse() {
    use fret_host::{AnchoredMenuPopup, MenuPopupFallback};

    let mut host = session();
    for (id, size) in [(TOP, [320., 38.]), (SCENE, [320., 162.]), (OVERLAY, SIZE)] {
        let ui = host.surface_mut(id).unwrap();
        ui.tree.layout(LayoutPass::new(ViewportMetrics::new(size)));
    }
    let anchor = host.surface(TOP).unwrap().root;

    // Staging OVERLAY via set_window_chrome_slots keeps it uncommitted until presentation,
    // while reserving it against popup reuse in the same batch.
    assert_eq!(host.overlay_surface(), None);
    let reuse_overlay_as_popup = AnchoredMenuPopup::new(TOP, anchor, OVERLAY)
        .with_fallback(MenuPopupFallback::WindowOverlay);
    assert!(matches!(
        host.open_menu_in_overlay(&reuse_overlay_as_popup),
        Err(HostError::PopupAlreadyOpen(OVERLAY))
    ));
}
