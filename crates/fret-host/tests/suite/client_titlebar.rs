use std::time::{Duration, Instant};

use dockspace::{DockLayout, DockNode, ItemId};
use fret_base::BaseRuntime;
use fret_core::{
    ActionId, CursorIcon, Direction, EventKind, FocusMode, InputEvent, InputResponse, NodeKind,
    NodeStyle, PointerButton, PointerId, UiTree,
    behaviors::{KeepLifecycle, Layer, LayerKind, OpenPresentation},
    input::PointerPhase,
    layout::{LayoutPass, Length, ViewportMetrics},
};
use fret_data::{DataStore, parse_blueprint};
use fret_host::{
    ClientTitlebarConfig, HostApp, HostCommand, HostConfig, HostSession, HostWindowId,
    ResizeDirection, SurfaceId, TitlebarPlatform, TitlebarSafeInsets, TitlebarState,
    WindowChromeSlots, frameless_resize_direction, resize_direction_cursor,
    session::{HostedSurface, SurfaceCoordinates},
};

const WINDOW: HostWindowId = HostWindowId::PRIMARY;
const TOP: SurfaceId = SurfaceId(2);
const SIZE: [f32; 2] = [400., 200.];
const EMPTY: [f32; 2] = [240., 24.];
const EDGES: [([f32; 2], ResizeDirection, CursorIcon); 8] = {
    use CursorIcon::*;
    use ResizeDirection::*;
    [
        ([0., 0.], NorthWest, NwseResize),
        ([398., 3.], NorthEast, NeswResize),
        ([1., 199.], SouthWest, NeswResize),
        ([394., 194.], SouthEast, NwseResize),
        ([220., 5.], North, NsResize),
        ([200., 198.], South, NsResize),
        ([4., 80.], West, EwResize),
        ([399., 80.], East, EwResize),
    ]
};

#[test]
fn defaults_and_invalid_dimensions_are_stable_on_apply() {
    assert!(!HostConfig::default().client_titlebar);
    assert_eq!(WindowChromeSlots::default().client_titlebar(), None);
    let config = ClientTitlebarConfig::default();
    assert!(config.drag_empty_top_chrome() && config.double_click_maximize());
    assert_eq!(config.resize_border_width(), 6.);
    assert_eq!(config.double_click_max_interval_ms(), 500);
    assert_eq!(config.double_click_max_distance(), 4.);
    assert_eq!(config.caption_buttons_width(), 138.);
    assert_eq!(config.macos_traffic_lights_width(), 78.);
    for bad in [-1., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let cfg = config
            .with_resize_border_width(bad)
            .with_double_click_max_distance(bad)
            .with_caption_buttons_width(bad)
            .with_macos_traffic_lights_width(bad);
        assert_eq!(cfg.resize_border_width(), 0.);
        assert_eq!(cfg.double_click_max_distance(), 0.);
        assert_eq!(cfg.caption_buttons_width(), 0.);
        assert_eq!(cfg.macos_traffic_lights_width(), 0.);
        assert_eq!(slots(cfg).client_titlebar(), Some(cfg));
        let host = Fixture::new(cfg).host;
        let insets = host.window_titlebar_safe_insets(WINDOW);
        assert_eq!(
            [
                insets.leading(),
                insets.trailing(),
                insets.top(),
                insets.height()
            ],
            [0., 0., 0., 40.]
        );
        assert_eq!(
            TitlebarSafeInsets::resolve(TitlebarPlatform::Windows, Direction::Ltr, bad, config),
            TitlebarSafeInsets::default()
        );
    }
}

#[test]
fn reservations_mirror_and_clamp_to_visible_bar_height() {
    use TitlebarPlatform::*;
    let cfg = ClientTitlebarConfig::default()
        .with_caption_buttons_width(104.)
        .with_macos_traffic_lights_width(60.);
    for (platform, left, right) in [(MacOs, 60., 0.), (Windows, 0., 104.), (Linux, 0., 104.)] {
        for (direction, expected) in [
            (Direction::Ltr, [left, right]),
            (Direction::Rtl, [right, left]),
        ] {
            let insets = TitlebarSafeInsets::resolve(platform, direction, 4., cfg);
            assert_eq!([insets.leading(), insets.trailing()], expected);
            assert_eq!(insets.height(), 4.);
            assert_eq!(insets.top(), if platform == MacOs { 0. } else { 4. });
        }
    }
    let mut f = Fixture::new(cfg);
    let mut metrics = fret_host::session::DockMetrics::default();
    metrics.direction = dockspace::LayoutDirection::Rtl;
    f.host.set_dock_chrome(None, metrics).unwrap();
    f.present();
    let platform = if cfg!(target_os = "macos") {
        MacOs
    } else if cfg!(target_os = "windows") {
        Windows
    } else {
        Linux
    };
    assert_eq!(
        f.host.window_titlebar_safe_insets(WINDOW),
        TitlebarSafeInsets::resolve(platform, Direction::Rtl, 40., cfg)
    );
    assert_eq!(
        f.host.window_titlebar_safe_insets(HostWindowId(2)),
        TitlebarSafeInsets::default()
    );
}

#[test]
fn border_geometry_is_half_open_and_corners_win() {
    for (point, edge, cursor) in EDGES {
        assert_eq!(frameless_resize_direction(point, SIZE, 6.), Some(edge));
        assert_eq!(resize_direction_cursor(edge), cursor);
    }
    for point in [[6., 6.], [-1., 1.], [400., 0.], [1., 200.], [f32::NAN, 0.]] {
        assert_eq!(frameless_resize_direction(point, SIZE, 6.), None);
    }
    for bad in [0., -1., f32::NAN, f32::INFINITY] {
        assert_eq!(frameless_resize_direction([1., 1.], SIZE, bad), None);
        assert_eq!(frameless_resize_direction([1., 1.], [bad, 30.], 6.), None);
    }
    assert_eq!(
        frameless_resize_direction([3., 3.], [4., 4.], 6.),
        Some(ResizeDirection::SouthEast)
    );
}

fn plain() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Percent(100.);
            style.height = Length::Percent(100.);
        }),
    );
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn slots(config: ClientTitlebarConfig) -> WindowChromeSlots {
    WindowChromeSlots::default()
        .with_top(TOP, 40.)
        .with_client_titlebar(config)
}

struct Fixture {
    host: HostSession,
    state: TitlebarState,
    start: Instant,
}

impl Fixture {
    fn new(cfg: ClientTitlebarConfig) -> Self {
        Self::with_top(cfg, plain())
    }

    fn with_top(cfg: ClientTitlebarConfig, top: HostedSurface) -> Self {
        let mut config = HostConfig::new("Editor", 400, 200);
        config.client_titlebar = true;
        let state = TitlebarState::new(WINDOW, &config).with_platform(TitlebarPlatform::Windows);
        let mut host = HostSession::new(config, plain());
        host.text_cache_mut()
            .register_font_bytes(ttf_noto_sans::REGULAR);
        assert!(host.add_tab(TOP, top, KeepLifecycle::Keep));
        host.set_dockspace(DockLayout::single(DockNode::pane(
            ItemId::try_new(SurfaceId::ROOT.0).unwrap(),
        )))
        .unwrap();
        host.set_window_chrome_slots(slots(cfg)).unwrap();
        let mut fixture = Self {
            host,
            state,
            start: Instant::now(),
        };
        fixture.present();
        fixture
    }

    fn present(&mut self) {
        self.host
            .present_dock_layout(&(), SurfaceCoordinates::new([800, 400], 2., 1.))
            .unwrap();
    }

    fn send(
        &mut self,
        phase: PointerPhase,
        point: [f32; 2],
        ms: u64,
    ) -> (InputResponse, Option<HostCommand>) {
        self.host
            .dispatch_titlebar_input(
                &mut (),
                &mut self.state,
                &phase.at(PointerId::Mouse, point),
                self.start + Duration::from_millis(ms),
            )
            .unwrap()
    }

    fn click(&mut self, point: [f32; 2], ms: u64) -> Option<HostCommand> {
        let (response, command) = self.send(PointerPhase::Down(PointerButton::Primary), point, ms);
        if command.is_some() {
            assert!(response.consumed);
        }
        assert!(
            self.send(PointerPhase::Up(PointerButton::Primary), point, ms + 1)
                .1
                .is_none()
        );
        command
    }

    fn drag(&mut self, point: [f32; 2], ms: u64) {
        assert!(matches!(
            self.click(point, ms),
            Some(HostCommand::DragWindow { window: WINDOW })
        ));
    }
}

#[test]
fn empty_borders_share_cursor_and_press_ownership() {
    let mut f = Fixture::new(Default::default());
    for (point, direction, cursor) in EDGES {
        assert!(f.send(PointerPhase::Move([0.; 2]), point, 0).1.is_none());
        assert_eq!(f.state.resize_cursor(), Some(cursor));
        let (response, cmd) = f.send(PointerPhase::Down(PointerButton::Primary), point, 1);
        assert!(response.consumed && response.target.is_none());
        assert!(
            matches!(cmd, Some(HostCommand::DragResizeWindow { window: WINDOW, direction: actual }) if direction == actual)
        );
        assert!(
            f.host
                .surface(TOP)
                .unwrap()
                .tree
                .pointer_capture(PointerId::Mouse)
                .is_none()
        );
    }
    f.send(PointerPhase::Move([0.; 2]), EMPTY, 2);
    assert_eq!(f.state.resize_cursor(), None);
}

#[test]
fn resize_requires_an_eligible_window_and_nonzero_band() {
    for (maximized, fullscreen, resizable, width) in [
        (true, false, true, 6.),
        (false, true, true, 6.),
        (false, false, false, 6.),
        (false, false, true, 0.),
    ] {
        let mut f = Fixture::new(ClientTitlebarConfig::default().with_resize_border_width(width));
        f.state.set_window_state(maximized, fullscreen, resizable);
        for (point, _, _) in EDGES {
            f.send(PointerPhase::Move([0.; 2]), point, 0);
            assert_eq!(f.state.resize_cursor(), None);
            assert!(!matches!(
                f.click(point, 10),
                Some(HostCommand::DragResizeWindow { .. })
            ));
        }
    }
}

#[test]
fn empty_presses_use_inclusive_time_and_distance_and_reset_after_toggle() {
    let mut f = Fixture::new(Default::default());
    f.drag(EMPTY, 0);
    assert!(matches!(
        f.click([244., 24.], 500),
        Some(HostCommand::SetMaximized {
            window: WINDOW,
            maximized: true
        })
    ));
    f.drag(EMPTY, 510);
    assert!(matches!(
        f.click(EMPTY, 520),
        Some(HostCommand::SetMaximized {
            window: WINDOW,
            maximized: false
        })
    ));
    f.drag(EMPTY, 530);
    f.drag(EMPTY, 1031);
    f.drag([243., 27.], 1040);
    assert!(f.click([240., 80.], 1050).is_none());
    f.drag([243., 27.], 1060);
}

#[test]
fn focus_resize_slot_removal_and_other_buttons_break_click_sequences() {
    let mut f = Fixture::new(Default::default());
    f.drag(EMPTY, 0);
    f.host
        .dispatch_titlebar_input(
            &mut (),
            &mut f.state,
            &InputEvent::WindowFocus(false),
            f.start + Duration::from_millis(10),
        )
        .unwrap();
    f.drag(EMPTY, 20);
    for (i, button) in [PointerButton::Middle, PointerButton::Secondary]
        .into_iter()
        .enumerate()
    {
        let ms = 30 + 20 * i as u64;
        assert!(f.send(PointerPhase::Down(button), EMPTY, ms).1.is_none());
        assert!(f.send(PointerPhase::Up(button), EMPTY, ms + 1).1.is_none());
        f.drag(EMPTY, ms + 5);
    }
    f.host
        .present_dock_layout(&(), SurfaceCoordinates::new([450, 200], 1., 1.))
        .unwrap();
    f.drag(EMPTY, 70);
    f.present();
    f.drag(EMPTY, 75);
    f.host
        .set_window_chrome_slots(WindowChromeSlots::default())
        .unwrap();
    f.present();
    assert_eq!(
        f.host.window_titlebar_safe_insets(WINDOW),
        TitlebarSafeInsets::default()
    );
    f.host
        .set_window_chrome_slots(slots(Default::default()))
        .unwrap();
    f.present();
    f.drag(EMPTY, 80);
}

#[test]
fn optional_gestures_and_custom_thresholds_apply_independently() {
    let config = ClientTitlebarConfig::default()
        .with_drag_empty_top_chrome(false)
        .with_double_click_max_interval_ms(100)
        .with_double_click_max_distance(1.);
    let mut f = Fixture::new(config);
    assert!(f.click(EMPTY, 0).is_none());
    assert!(f.click(EMPTY, 101).is_none());
    assert!(f.click([242., 24.], 120).is_none());
    assert!(matches!(
        f.click([243., 24.], 220),
        Some(HostCommand::SetMaximized {
            maximized: true,
            ..
        })
    ));
    f.host
        .set_window_chrome_slots(slots(
            config
                .with_drag_empty_top_chrome(true)
                .with_double_click_maximize(false),
        ))
        .unwrap();
    f.present();
    f.drag(EMPTY, 240);
    f.drag(EMPTY, 250);
}

#[test]
fn secondary_windows_have_independent_frames_and_no_primary_bar() {
    let mut f = Fixture::new(Default::default());
    let secondary = HostWindowId(9);
    let mut config = HostConfig::new("Tool", 300, 160);
    f.state = TitlebarState::new(secondary, &config);
    assert!(f.click([299., 80.], 1).is_none());
    config.client_titlebar = true;
    f.state = TitlebarState::new(secondary, &config).with_platform(TitlebarPlatform::Linux);
    assert!(f.click(EMPTY, 10).is_none());
    assert!(
        matches!(f.click([299.,80.], 20), Some(HostCommand::DragResizeWindow { window, direction: ResizeDirection::East }) if window == secondary)
    );
}

#[test]
fn border_respects_host_clearance_and_never_leaks_a_release_to_caption_controls() {
    struct Blocked;
    impl HostApp for Blocked {
        fn pointer_clearance(
            &mut self,
            _: SurfaceId,
            _: &HostedSurface,
            _: [f32; 2],
        ) -> fret_host::session::PointerClearance {
            fret_host::session::PointerClearance::Blocked
        }
    }
    let mut top = plain();
    top.tree
        .set_event_actions(top.root, &[(EventKind::PointerUp, ActionId(12))]);
    let mut f = Fixture::with_top(Default::default(), top);
    let point = [250., 2.];
    let event = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point);
    let (response, command) = f
        .host
        .dispatch_titlebar_input(&mut Blocked, &mut f.state, &event, f.start)
        .unwrap();
    assert!(response.consumed && command.is_none());
    assert_eq!(f.state.resize_cursor(), None);
    f.send(PointerPhase::Move([0.; 2]), point, 90);
    assert_eq!(f.state.resize_cursor(), None);
    assert!(f.click(point, 100).is_none());
    assert_eq!(
        f.host
            .surface_mut(TOP)
            .unwrap()
            .tree
            .drain_actions()
            .count(),
        1
    );
    assert!(f.click(EMPTY, 150).is_none());
    assert_eq!(f.host.surface(TOP).unwrap().tree.pending_actions().len(), 1);
}

#[test]
fn unconfigured_top_slot_keeps_ordinary_pointer_routing() {
    let mut f = Fixture::new(Default::default());
    f.host
        .set_window_chrome_slots(WindowChromeSlots::default().with_top(TOP, 40.))
        .unwrap();
    f.present();
    assert_eq!(
        f.host.window_titlebar_safe_insets(WINDOW),
        TitlebarSafeInsets::default()
    );
    for ms in [10, 20] {
        assert!(f.click(EMPTY, ms).is_none());
    }
}

#[test]
fn passive_title_text_drags_but_ancestor_routes_focus_and_capture_win() {
    let mut ui = plain();
    let row = ui
        .tree
        .spawn_child(
            ui.root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
            }),
        )
        .unwrap();
    let title = ui
        .tree
        .spawn_child(
            row,
            NodeKind::Text("Editor".into()),
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
            }),
        )
        .unwrap();
    let mut f = Fixture::with_top(Default::default(), ui);
    f.drag(EMPTY, 0);
    assert_eq!(
        f.host
            .surface(TOP)
            .unwrap()
            .tree
            .hit_test(f.host.surface(TOP).unwrap().root, EMPTY),
        Some(title)
    );
    f.host
        .surface_mut(TOP)
        .unwrap()
        .tree
        .set_click_action(row, Some(ActionId(7)));
    let (response, cmd) = f.send(PointerPhase::Down(PointerButton::Primary), EMPTY, 10);
    assert!(cmd.is_none() && response.consumed);
    assert!(
        f.host
            .surface(TOP)
            .unwrap()
            .tree
            .pointer_capture(PointerId::Mouse)
            .is_some()
    );
    f.send(PointerPhase::Move([0.; 2]), [1., 12.], 12);
    assert_eq!(f.state.resize_cursor(), None);
    assert!(
        f.send(PointerPhase::Up(PointerButton::Primary), EMPTY, 14)
            .1
            .is_none()
    );
    let ui = f.host.surface_mut(TOP).unwrap();
    assert_eq!(ui.tree.drain_actions().count(), 1);
    ui.tree.set_click_action(row, None);
    f.drag(EMPTY, 20);
    let ui = f.host.surface_mut(TOP).unwrap();
    ui.tree
        .set_event_actions(row, &[(EventKind::PointerDown, ActionId(9))]);
    assert!(f.click(EMPTY, 30).is_none());
    let ui = f.host.surface_mut(TOP).unwrap();
    assert_eq!(ui.tree.drain_actions().count(), 1);
    ui.tree.set_event_actions(row, &[]);
    ui.tree.set_control_focus_mode(row, Some(FocusMode::All));
    assert!(f.click(EMPTY, 40).is_none());
    assert_eq!(f.host.surface(TOP).unwrap().tree.focused(), Some(row));
}

#[test]
fn application_interception_claims_an_otherwise_empty_press() {
    #[derive(Default)]
    struct App(usize);
    impl HostApp for App {
        fn intercept_input(
            &mut self,
            surface: SurfaceId,
            _: &mut HostedSurface,
            _: &InputEvent,
        ) -> bool {
            assert_eq!(surface, TOP);
            self.0 += 1;
            true
        }
    }
    let mut app = App::default();
    let mut f = Fixture::new(Default::default());
    f.drag(EMPTY, 0);
    let event = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, EMPTY);
    let (response, cmd) = f
        .host
        .dispatch_titlebar_input(
            &mut app,
            &mut f.state,
            &event,
            f.start + Duration::from_millis(10),
        )
        .unwrap();
    assert!(response.consumed && cmd.is_none());
    assert_eq!(app.0, 1);
    f.drag(EMPTY, 20);
}

#[test]
fn keyboard_modal_dismissal_breaks_the_empty_click_sequence() {
    use fret_core::{KeyCode, KeyStroke};
    let mut f = Fixture::new(Default::default());
    f.drag(EMPTY, 0);
    let ui = f.host.surface_mut(SurfaceId::ROOT).unwrap();
    let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
    ui.tree
        .open_presentation(OpenPresentation::surface(
            ui.root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    let escape = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
        repeat: false,
    };
    f.host
        .dispatch_titlebar_input(
            &mut (),
            &mut f.state,
            &escape,
            f.start + Duration::from_millis(50),
        )
        .unwrap();
    assert!(
        f.host
            .surface_mut(SurfaceId::ROOT)
            .unwrap()
            .tree
            .close_layer(modal)
    );
    f.drag(EMPTY, 100);
    assert!(matches!(
        f.click(EMPTY, 200),
        Some(HostCommand::SetMaximized { .. })
    ));
}

#[test]
fn modal_popup_and_overlay_prevent_resize_and_drag() {
    for kind in [LayerKind::Modal, LayerKind::Popover, LayerKind::Menu] {
        let mut f = Fixture::new(Default::default());
        let ui = f.host.surface_mut(SurfaceId::ROOT).unwrap();
        let popup = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        ui.tree
            .open_presentation(OpenPresentation::surface(ui.root, Layer::new(popup, kind)))
            .unwrap();
        assert!(f.click(EMPTY, 0).is_none());
        f.send(PointerPhase::Move([0.; 2]), [1., 1.], 10);
        assert_eq!(f.state.resize_cursor(), None);
        assert!(f.click([1., 1.], 20).is_none());
    }
    let mut f = Fixture::new(Default::default());
    let overlay = SurfaceId(3);
    let mut ui = plain();
    ui.tree.layout(LayoutPass::new(ViewportMetrics::new(SIZE)));
    assert!(f.host.add_tab(overlay, ui, KeepLifecycle::Keep));
    f.host
        .set_window_chrome_slots(slots(Default::default()).with_overlay(overlay))
        .unwrap();
    f.present();
    assert!(f.click(EMPTY, 100).is_none());
    assert!(f.click([1., 1.], 120).is_none());
    assert_eq!(f.state.resize_cursor(), None);
}

#[test]
fn mounted_button_menu_trigger_and_editor_keep_their_clicks() {
    let source = r#"@fret(1)
export component Main() {
    row(w: 400dp, h: 40dp) {
        button(key: "save", a11y_label: "Save", focus_mode: .all, w: 70dp, h: 40dp)
        text_input(key: "editor", w: 100dp, h: 40dp)
        menu_bar(w: 70dp, h: 40dp) {
            row(w: 70dp, h: 40dp) {
                menu(key: "file") @wire(headless::MenuBar::Entry) as export part entry {
                    row(key: "trigger", w: 70dp, h: 40dp) @wire(headless::Menu::Trigger) as export part trigger
                    col(key: "panel", w: 100dp, h: 60dp) @wire(headless::Menu::Content) as export part content {
                        row(w: 100dp, h: 28dp) @wire(headless::Menu::Item) as export part item
                    }
                }
            }
        }
    }
}"#;
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let save = tree.find_by_key(root, "save").unwrap();
    let editor = tree.find_by_key(root, "editor").unwrap();
    let panel = tree.find_by_key(root, "panel").unwrap();
    tree.set_click_action(save, Some(ActionId(8)));
    let mut f = Fixture::with_top(
        Default::default(),
        HostedSurface::new(tree, store, controls, root),
    );
    for (ms, y) in [(0, 2.), (100, 20.)] {
        f.send(PointerPhase::Move([0.; 2]), [35., y], ms);
        assert_eq!(f.state.resize_cursor(), None);
        assert!(f.click([35., y], ms).is_none());
        assert_eq!(
            f.host
                .surface_mut(TOP)
                .unwrap()
                .tree
                .drain_actions()
                .count(),
            1
        );
    }
    for (ms, y) in [(200, 2.), (300, 20.)] {
        f.send(PointerPhase::Move([0.; 2]), [110., y], ms);
        assert_eq!(f.state.resize_cursor(), None);
        assert!(f.click([110., y], ms).is_none());
        assert_eq!(f.host.surface(TOP).unwrap().tree.focused(), Some(editor));
    }
    f.send(PointerPhase::Move([0.; 2]), [200., 2.], 395);
    assert_eq!(f.state.resize_cursor(), None);
    assert!(f.click([200., 2.], 400).is_none());
    assert!(f.host.surface(TOP).unwrap().tree.layers().contains(panel));
    assert!(f.click([200., 20.], 500).is_none());
    assert!(!f.host.surface(TOP).unwrap().tree.layers().contains(panel));
}

#[test]
fn integrated_appkit_frame_leaves_native_edges_alone() {
    let mut f = Fixture::new(Default::default());
    f.state = f.state.with_platform(TitlebarPlatform::MacOs);
    for (point, _, _) in EDGES {
        f.send(PointerPhase::Move([0.; 2]), point, 0);
        assert_eq!(f.state.resize_cursor(), None);
        assert!(!matches!(
            f.click(point, 10),
            Some(HostCommand::DragResizeWindow { .. })
        ));
    }
    f.drag(EMPTY, 100);
}

#[test]
fn only_resizable_windowed_double_clicks_toggle_maximization() {
    for (fullscreen, resizable) in [(true, true), (false, false)] {
        let mut f = Fixture::new(Default::default());
        f.state.set_window_state(false, fullscreen, resizable);
        f.drag(EMPTY, 0);
        f.drag(EMPTY, 100);
        f.state.set_window_state(true, false, true);
        f.drag(EMPTY, 200);
        assert!(matches!(
            f.click(EMPTY, 300),
            Some(HostCommand::SetMaximized {
                maximized: false,
                ..
            })
        ));
    }
}

#[test]
fn resize_uses_client_dpi_outside_the_canvas_and_ignores_inner_edges() {
    use ResizeDirection::*;
    use fret_core::{UiScalePolicy, UiScaleSnap};
    for (size, dpi, zoom, edge, direction) in [
        ([1600, 900], 1., 1., [4., 450.], West),
        ([1200, 1200], 1., 1., [600., 1196.], South),
        ([1600, 900], 2., 0.5, [1590., 450.], East),
        ([1200, 1200], 2., 1., [600., 10.], North),
    ] {
        let mut f = Fixture::new(Default::default());
        let coordinates = SurfaceCoordinates::new(size, dpi, zoom).with_policy(
            UiScalePolicy::ContainAspect {
                reference: [800., 600.],
            },
            UiScaleSnap::Continuous,
        );
        f.host.present_dock_layout(&(), coordinates).unwrap();
        let mapping = coordinates.mapping();
        assert!(mapping.hit_point(edge).is_none());
        let point = mapping.logical_point(edge);
        f.send(PointerPhase::Move([0.; 2]), point, 0);
        assert_eq!(
            f.state.resize_cursor(),
            Some(resize_direction_cursor(direction))
        );
        assert!(
            matches!(f.click(point, 10), Some(HostCommand::DragResizeWindow {direction: actual, ..}) if actual == direction)
        );
        let inner = match direction {
            West => [1., 300.],
            East => [799., 300.],
            North => [400., 1.],
            South => [400., 599.],
            _ => unreachable!(),
        };
        f.send(PointerPhase::Move([0.; 2]), inner, 20);
        assert_eq!(f.state.resize_cursor(), None);
        assert!(!matches!(
            f.click(inner, 30),
            Some(HostCommand::DragResizeWindow { .. })
        ));
    }
}
