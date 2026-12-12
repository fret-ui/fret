use super::*;
use crate::session::{HostConfig, HostSession};
use dockspace::{Axis, DockLayout, DockNode};
use fret_core::{
    FocusMode, NodeKind, NodeStyle,
    behaviors::KeepLifecycle,
    input::{DragKindId, DropTarget},
    layout::Length,
};

const LEFT: SurfaceId = SurfaceId::ROOT;
const TAB: SurfaceId = SurfaceId(2);
const RIGHT: SurfaceId = SurfaceId(3);

fn pane() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(80.0);
            style.height = Length::Px(80.0);
            style.focus_mode = FocusMode::All;
            style.cursor = Some(CursorIcon::Crosshair);
        }),
    );
    tree.set_drop_target(
        root,
        Some(DropTarget {
            accepts: [DragKindId::EXTERNAL_FILES].into_iter().collect(),
            zones: Default::default(),
            allow_ui_descendant: false,
        }),
    );
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn session(config: HostConfig) -> HostSession {
    let [left, tab, right] = [LEFT, TAB, RIGHT].map(|id| ItemId::new(id.0));
    let mut host = HostSession::new_with_fonts(config, pane(), crate::FontPolicy::BundledOnly);
    for id in [TAB, RIGHT] {
        assert!(host.add_tab(id, pane(), KeepLifecycle::Keep));
    }
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([left, tab]), DockNode::pane(right)],
    )
    .unwrap();
    host.set_dockspace(DockLayout::single(split)).unwrap();
    host
}

fn present(host: &mut HostSession, mapping: SurfaceMapping) {
    let dock = host.dock.as_mut().unwrap();
    let solved = dock
        .prepare(&(), &mut host.text, mapping.logical_size(), mapping.scale())
        .unwrap();
    dock.commit_presentation(solved, mapping);
}

fn pane_point(host: &HostSession, surface: SurfaceId) -> [f32; 2] {
    let bounds = host
        .dock
        .as_ref()
        .unwrap()
        .placement(surface)
        .unwrap()
        .layout_bounds;
    [bounds.x + 20.0, bounds.y + 20.0]
}

#[derive(Debug, Clone, Copy)]
enum Change {
    TabSwitch,
    PaneClose,
    Float,
}

impl Change {
    const ALL: [Self; 3] = [Self::TabSwitch, Self::PaneClose, Self::Float];

    fn apply(self, dock: &mut DockContainer) {
        match self {
            Self::TabSwitch => dock.show(TAB).unwrap(),
            Self::PaneClose => assert!(dock.dock.remove_item(dock.item(LEFT)).unwrap()),
            Self::Float => dock.float(LEFT).unwrap(),
        }
    }
}

#[test]
fn a_delayed_file_result_cannot_retarget_after_dock_layout_changes() {
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    for change in Change::ALL {
        let mut host = session(HostConfig::default());
        present(&mut host, mapping);
        let cursor = PhysicalPosition::from(
            mapping
                .physical_point(pane_point(&host, LEFT))
                .map(f64::from),
        );
        let pick =
            |host: &HostSession| FileDropHit::at(host.dock.as_deref(), None, mapping, cursor);
        let hit = pick(&host).unwrap();
        assert_eq!(hit.surface, LEFT);
        assert_eq!(hit.point, [20.0, 20.0]);

        change.apply(host.dock.as_mut().unwrap());
        if matches!(change, Change::TabSwitch) {
            assert_eq!(
                pick(&host),
                Some(hit),
                "the unpresented selection still has the old hit"
            );
        }
        present(&mut host, mapping);
        assert_ne!(
            pick(&host),
            Some(hit),
            "{change:?} invalidates the release point's receipt"
        );
        assert_eq!(pick(&host).unwrap().surface, TAB);
    }
}

#[test]
fn a_file_drop_credential_expires_with_its_tree_occupant_or_registration() {
    let mapping = SurfaceCoordinates::new([180, 120], 1.0, 1.0).mapping();
    let cursor = PhysicalPosition::new(20.0, 20.0);
    let mut ui = pane();
    ui.layout(mapping.render_surface(), &mut TextLayoutCache::new());
    let hit = FileDropHit::at(None, Some(LEFT), mapping, cursor).unwrap();
    assert_eq!(ui.tree.hit_test(ui.root, hit.point), Some(ui.root));
    let capture = |ui: &mut HostedSurface| FileDropTarget::capture(ui, hit, cursor).unwrap();
    let target = capture(&mut ui);
    assert!(target.is_current_in(&ui));
    assert!(!target.is_current_in(&pane()));
    ui.tree.set_drop_target(ui.root, None);
    assert!(!target.is_current_in(&ui));

    let target = capture(&mut ui);
    ui.tree.retire_occupant(ui.root).unwrap();
    assert!(!target.is_current_in(&ui));
}

#[cfg(feature = "backend-cpu")]
mod native {
    use super::*;
    use crate::session::{ClipboardService, CloseDecision, ClosePlan, CloseReason, HostEventProxy};
    use fret_core::{PseudoState, UiAction};
    use winit::{data_transfer::DataTransferId, event_loop::AsyncRequestSerial};

    const PRIMARY: HostWindowId = HostWindowId::PRIMARY;

    #[derive(Default)]
    struct App {
        pointer: Vec<(SurfaceId, InputDeviceId, InputEvent)>,
        leaves: Vec<SurfaceId>,
        drops: Vec<SurfaceId>,
        close: Vec<SurfaceId>,
        invalidate_drop_on_input: bool,
    }

    impl HostApp for App {
        fn intercept_input_for_device(
            &mut self,
            surface: SurfaceId,
            ui: &mut HostedSurface,
            device: InputDeviceId,
            event: &InputEvent,
        ) -> bool {
            if event.pointer_id().is_some() {
                self.pointer.push((surface, device, event.clone()));
            }
            if self.invalidate_drop_on_input && matches!(event, InputEvent::ExternalFileDrop { .. })
            {
                ui.tree.invalidate_drop_destination(ui.root);
            }
            matches!(event, InputEvent::PointerLeave { .. })
        }

        fn on_actions(
            &mut self,
            surface: SurfaceId,
            _: &mut HostedSurface,
            event: Option<&InputEvent>,
            _: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<crate::HostCommand> {
            if matches!(event, Some(InputEvent::PointerLeave { .. })) {
                self.leaves.push(surface);
            }
            Vec::new()
        }

        fn unhandled_action(&mut self, surface: SurfaceId, action: UiAction) {
            if matches!(action, UiAction::ExternalFileDrop { .. }) {
                self.drops.push(surface);
            }
        }

        fn on_close(&mut self, plan: &ClosePlan, _: CloseReason) -> CloseDecision {
            self.close.extend(plan.surfaces());
            CloseDecision::Cancel
        }

        fn on_error(&mut self, _: HostWindowId, error: &str) {
            panic!("{error}");
        }
    }

    impl Driver<()> {
        pub(in crate::session) fn native_h1_dock_input(
            events: &dyn ActiveEventLoop,
            proxy: &HostEventProxy,
        ) {
            let config = HostConfig {
                backend: crate::HostBackend::Cpu,
                ..HostConfig::new("Fret dock input regression", 800, 600)
            };
            let start = || {
                let mut driver = Driver::open_native_test_window(
                    session(config.clone()),
                    App::default(),
                    events,
                    proxy,
                );
                driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
                driver
            };

            for (change, invalidate_drop) in [(None, false), (None, true)]
                .into_iter()
                .chain(Change::ALL.map(|change| (Some(change), false)))
            {
                let mut driver = start();
                driver.app.invalidate_drop_on_input = invalidate_drop;
                let position = pane_point(&driver.session, LEFT);
                let mapping = driver.session.windows[&PRIMARY].input_mapping();
                let cursor =
                    PhysicalPosition::from(mapping.physical_point(position).map(f64::from));
                let offer = DataTransferId::from_raw(1);
                let serial = AsyncRequestSerial::get();
                driver
                    .session
                    .windows
                    .get_mut(&PRIMARY)
                    .unwrap()
                    .files
                    .begin(offer, serial, Some(cursor));
                let paths = || Ok(vec![PathBuf::from("notes.fret")]);
                let drag_over = |driver: &Driver<App>| {
                    let ui = &driver.session.surfaces[&LEFT].0;
                    ui.tree
                        .pseudo_state(ui.root)
                        .contains(PseudoState::DRAG_OVER)
                };
                if invalidate_drop {
                    driver
                        .session
                        .windows
                        .get_mut(&PRIMARY)
                        .unwrap()
                        .files
                        .received(offer, serial, paths);
                    assert!(driver.dispatch_file_batch(events));
                    assert!(drag_over(&driver));
                }
                driver.native_test_event(
                    events,
                    PRIMARY,
                    WindowEvent::DragDropped {
                        id: offer,
                        proposed_action: None,
                    },
                );
                if !invalidate_drop {
                    assert!(!driver.dispatch_file_batch(events));
                    assert!(driver.app.drops.is_empty());
                    if let Some(change) = change {
                        change.apply(driver.session.dock.as_mut().unwrap());
                        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
                    }
                    driver
                        .session
                        .windows
                        .get_mut(&PRIMARY)
                        .unwrap()
                        .files
                        .received(offer, serial, paths);
                }
                assert!(!driver.dispatch_file_batch(events));
                assert_eq!(
                    driver.app.drops,
                    if change.is_none() && !invalidate_drop {
                        &[LEFT][..]
                    } else {
                        &[]
                    }
                );
                if invalidate_drop {
                    assert!(!drag_over(&driver));
                }
                assert!(!driver.session.windows[&PRIMARY].files.pending());
                assert!(driver.session.dock.as_ref().unwrap().file_target.is_none());
            }

            let mut driver = start();
            let [left, right] = [LEFT, RIGHT].map(|surface| pane_point(&driver.session, surface));
            let [a, b] = [InputDeviceId(11), InputDeviceId(12)];
            let mouse = |driver: &mut Driver<App>, device, phase: Mouse, point| {
                driver.dispatch_native_pointer(
                    events,
                    PRIMARY,
                    phase.at(PointerId::Mouse, point),
                    device,
                    None,
                );
            };
            mouse(&mut driver, a, Mouse::Down(PointerButton::Primary), left);
            mouse(
                &mut driver,
                a,
                Mouse::Move([right[0] - left[0], 0.0]),
                right,
            );
            driver.app.pointer.clear();
            mouse(&mut driver, a, Mouse::Up(PointerButton::Primary), right);
            assert!(matches!(driver.app.pointer.as_slice(), [
                (LEFT, up, InputEvent::PointerUp { .. }),
                (LEFT, leave, InputEvent::PointerLeave { .. }),
                (RIGHT, moved, InputEvent::PointerMove { .. }),
            ] if [up, leave, moved] == [&a; 3]));
            assert_eq!(driver.app.leaves, [LEFT]);
            assert_eq!(driver.session.windows[&PRIMARY].active, Some(LEFT));
            let ui = &driver.session.surfaces[&RIGHT].0;
            assert_eq!(
                ui.tree
                    .pointer_hit_in_for_device(ui.root, a, PointerId::Mouse),
                Some(ui.root)
            );
            assert_eq!(
                ui.tree.cursor_icon_for_device(a, PointerId::Mouse),
                CursorIcon::Crosshair
            );

            let frame = driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .presented
                .as_ref()
                .unwrap();
            let tabs = frame.surface.layout().all_tabs().next().unwrap();
            let tab = frame.surface.strip(tabs.node).unwrap().tabs[0].visible_bounds;
            let point = [tab.x() as f32 + 5.0, tab.y() as f32 + 5.0];
            mouse(&mut driver, a, Mouse::Down(PointerButton::Middle), point);
            mouse(&mut driver, b, Mouse::Down(PointerButton::Middle), point);
            driver.dispatch_native_pointer(
                events,
                PRIMARY,
                InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                },
                b,
                None,
            );
            mouse(&mut driver, b, Mouse::Up(PointerButton::Middle), point);
            assert!(driver.app.close.is_empty());
            mouse(&mut driver, a, Mouse::Up(PointerButton::Middle), point);
            assert_eq!(driver.app.close, [LEFT]);
        }
    }
}
