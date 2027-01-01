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
    let [left, tab, right] = [LEFT, TAB, RIGHT].map(|id| ItemId::try_new(id.0).unwrap());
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
    dock.present_for_test(solved, mapping).unwrap();
}

fn pane_point(host: &HostSession, surface: SurfaceId) -> [f32; 2] {
    let bounds = host
        .dock
        .as_ref()
        .unwrap()
        .placement(surface)
        .unwrap()
        .layout_bounds();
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
            Self::PaneClose => {
                let item = dock.bound_item(LEFT).unwrap();
                assert!(dock.dock.remove_item(item).unwrap());
            }
            Self::Float => dock.float(LEFT).unwrap(),
        }
    }
}

#[test]
fn file_negotiation_uses_the_presented_pane_or_receiving_windows_own_surface() {
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let mut host = session(HostConfig::default());
    present(&mut host, mapping);
    for (surface, accept) in [(LEFT, ".png"), (RIGHT, ".txt"), (TAB, ".png")] {
        let (ui, _) = host.surfaces.get_mut(&surface).unwrap();
        let channel = ui.tree.intern_state_attr_channel("file-policy");
        ui.tree
            .set_state_attr(ui.root, channel, "data-accept", Some(accept));
        ui.layout(mapping.render_surface(), &mut host.text).unwrap();
    }
    let accepts = |dock: Option<&DockContainer>, active, cursor, paths: &[PathBuf]| {
        let hit = FileDropHit::at(dock, active, mapping, cursor);
        hit.and_then(|hit| hit.receiver(&host.surfaces))
            .is_some_and(|(ui, point)| ui.tree.accepts_external_files(ui.root, point, paths, &[]))
    };
    let dock = host.dock.as_deref();
    let [left, right] = [LEFT, RIGHT].map(|surface| {
        PhysicalPosition::from(
            mapping
                .physical_point(pane_point(&host, surface))
                .map(f64::from),
        )
    });
    let paths = [PathBuf::from("image.png")];
    assert!(accepts(dock, None, right, &[]));
    assert_eq!(
        [left, right, left].map(|cursor| accepts(dock, None, cursor, &paths)),
        [true, false, true]
    );
    let local = PhysicalPosition::new(20.0, 20.0);
    assert_eq!(
        [Some(TAB), Some(RIGHT), None, Some(TAB)]
            .map(|active| accepts(None, active, local, &paths)),
        [true, false, false, true]
    );
    assert!(!accepts(
        None,
        Some(TAB),
        PhysicalPosition::new(-1.0, 20.0),
        &paths
    ));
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
fn a_file_drop_tracks_only_the_receiving_panes_presentation() {
    let mapping = SurfaceCoordinates::new([800, 600], 1.0, 1.0).mapping();
    let mut host = session(HostConfig::default());
    present(&mut host, mapping);
    let [left, right] = [LEFT, RIGHT].map(|surface| {
        PhysicalPosition::from(
            mapping
                .physical_point(pane_point(&host, surface))
                .map(f64::from),
        )
    });
    let hit =
        |host: &HostSession, cursor| FileDropHit::at(host.dock.as_deref(), None, mapping, cursor);
    let before = [left, right].map(|cursor| hit(&host, cursor).unwrap());

    host.dock.as_mut().unwrap().show(TAB).unwrap();
    present(&mut host, mapping);
    assert_eq!(hit(&host, right), Some(before[1]));
    host.dock.as_mut().unwrap().show(LEFT).unwrap();
    present(&mut host, mapping);
    assert_eq!(hit(&host, right), Some(before[1]));
    assert_eq!(hit(&host, left).unwrap().surface, LEFT);
    assert_ne!(hit(&host, left), Some(before[0]));
}

#[test]
fn a_file_drop_credential_expires_with_its_tree_occupant_or_registration() {
    let mapping = SurfaceCoordinates::new([180, 120], 1.0, 1.0).mapping();
    let cursor = PhysicalPosition::new(20.0, 20.0);
    let mut ui = pane();
    ui.layout(mapping.render_surface(), &mut TextLayoutCache::new())
        .unwrap();
    let hit = FileDropHit::at(None, Some(LEFT), mapping, cursor).unwrap();
    assert_eq!(ui.tree.hit_test(ui.root, hit.point), Some(ui.root));
    let capture = |ui: &mut HostedSurface| FileDropTarget::capture(ui, hit, cursor).unwrap();
    let target = capture(&mut ui);
    assert!(target.is_current_in(&mut ui));
    assert!(!target.is_current_in(&mut pane()));
    let target_after_retirement = capture(&mut ui);
    ui.tree.retire_occupant(ui.root).unwrap();
    assert!(!target_after_retirement.is_current_in(&mut ui));
    ui.tree.set_drop_target(ui.root, None);
    assert!(!target.is_current_in(&mut ui));
}

#[test]
fn a_file_drop_survives_distant_layout_changes_but_cannot_fall_back_to_an_ancestor() {
    let mut ui = pane();
    let mut text = TextLayoutCache::new();
    let mapping = SurfaceCoordinates::new([180, 120], 1.0, 1.0).mapping();
    ui.tree
        .node_mut(ui.root)
        .unwrap()
        .edit_style(|style| style.width = Length::Px(180.0))
        .unwrap();
    let child = |ui: &mut HostedSurface| {
        ui.tree
            .spawn_child(
                ui.root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(60.0);
                    style.height = Length::Px(30.0);
                }),
            )
            .unwrap()
    };
    let receiver = child(&mut ui);
    let distant = child(&mut ui);
    let owner = std::sync::Arc::new(());
    ui.tree.set_owned_drop_target(
        receiver,
        Some(DropTarget::new(DragKindId::EXTERNAL_FILES)),
        std::sync::Arc::downgrade(&owner),
    );
    ui.tree
        .set_drop_target(ui.root, Some(DropTarget::new(DragKindId::EXTERNAL_FILES)));
    ui.layout(mapping.render_surface(), &mut text).unwrap();
    let point = [20.0, 15.0];
    let cursor = PhysicalPosition::from(point.map(f64::from));
    let hit = FileDropHit::at(None, Some(LEFT), mapping, cursor).unwrap();
    let target = FileDropTarget::capture(&mut ui, hit, cursor).unwrap();
    assert_eq!(target.occupant.node(), receiver);
    let geometry = ui.tree.surface_geometry_revision(ui.root);

    ui.tree
        .node_mut(distant)
        .unwrap()
        .edit_style(|style| style.width = Length::Px(70.0))
        .unwrap();
    ui.layout(mapping.render_surface(), &mut text).unwrap();
    assert_ne!(ui.tree.surface_geometry_revision(ui.root), geometry);
    assert_eq!(ui.tree.visual_bounds(receiver), target.bounds);
    assert!(target.is_current_in(&mut ui));
    drop(owner);
    assert!(target.destination.is_valid_in(&ui.tree));
    let mut announcements = ui.tree.subscribe_a11y_announcements(ui.root);
    assert_eq!(FileDropTarget::receiver(&ui, point), Some(ui.root));
    assert!(announcements.pull(&ui.tree).is_empty());
    assert!(!target.is_current_in(&mut ui));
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
        drops: Vec<(SurfaceId, Vec<PathBuf>)>,
        close: Vec<SurfaceId>,
        invalidate_drop_on_input: bool,
        fail_flush: Option<SurfaceId>,
        failed_publications: usize,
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
            matches!(
                event,
                InputEvent::PointerLeave { .. } | InputEvent::ExternalFileLeave
            )
        }

        fn flush_surface_mounts(
            &mut self,
            surface: SurfaceId,
            runtime: &mut crate::session::UiSurfaceRuntime<'_>,
        ) -> Result<(), fret_data::BlueprintError> {
            if self
                .fail_flush
                .take_if(|&mut target| surface == target)
                .is_some()
            {
                return Err(fret_data::BlueprintError::new(
                    Default::default(),
                    "injected publication failure",
                ));
            }
            runtime.flush(std::iter::empty())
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
            if let UiAction::ExternalFileDrop { paths, .. } = action {
                self.drops.push((surface, paths));
            }
        }

        fn on_close(&mut self, plan: &ClosePlan, _: CloseReason) -> CloseDecision {
            self.close.extend(plan.surfaces());
            CloseDecision::Cancel
        }

        fn on_error(&mut self, _: HostWindowId, error: &str) {
            if error.contains("injected publication failure") {
                self.failed_publications += 1;
            } else {
                panic!("{error}");
            }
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
                        vec![(LEFT, paths().unwrap())]
                    } else {
                        Vec::new()
                    }
                );
                if invalidate_drop {
                    assert!(!drag_over(&driver));
                }
                assert!(!driver.session.windows[&PRIMARY].files.pending());
                assert!(driver.session.dock.as_ref().unwrap().file_target.is_none());
            }

            let mut driver = start();
            let begin = |driver: &mut Driver<App>, id, surface, name: &str| {
                let mapping = driver.session.windows[&PRIMARY].input_mapping();
                let cursor = PhysicalPosition::from(
                    mapping
                        .physical_point(pane_point(&driver.session, surface))
                        .map(f64::from),
                );
                let serial = AsyncRequestSerial::get();
                let files = &mut driver.session.windows.get_mut(&PRIMARY).unwrap().files;
                files.begin(id, serial, Some(cursor));
                files.received(id, serial, || Ok(vec![name.into()]));
            };
            for (id, surface, name) in [(1, LEFT, "first.fret"), (2, RIGHT, "second.fret")] {
                let offer = DataTransferId::from_raw(id);
                begin(&mut driver, offer, surface, name);
                driver.native_test_event(
                    events,
                    PRIMARY,
                    WindowEvent::DragDropped {
                        id: offer,
                        proposed_action: None,
                    },
                );
            }
            begin(
                &mut driver,
                DataTransferId::from_raw(3),
                RIGHT,
                "hover.fret",
            );
            assert!(driver.dispatch_file_batch(events));
            assert_eq!(
                driver.app.drops,
                [
                    (LEFT, vec!["first.fret".into()]),
                    (RIGHT, vec!["second.fret".into()]),
                ]
            );
            let highlighted = |driver: &Driver<App>, surface| {
                let ui = &driver.session.surfaces[&surface].0;
                ui.tree
                    .pseudo_state(ui.root)
                    .contains(PseudoState::DRAG_OVER)
            };
            assert!(!highlighted(&driver, LEFT));
            assert!(highlighted(&driver, RIGHT));

            driver.app.fail_flush = Some(RIGHT);
            queue_action(&mut driver, RIGHT);
            driver
                .session
                .windows
                .get_mut(&PRIMARY)
                .unwrap()
                .files
                .leave();
            assert!(!driver.dispatch_file_batch(events));
            assert!(!highlighted(&driver, RIGHT));
            assert_eq!(driver.app.failed_publications, 1);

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

            driver.app.leaves.clear();
            driver.app.fail_flush = Some(RIGHT);
            queue_action(&mut driver, RIGHT);
            mouse(&mut driver, a, Mouse::Move([left[0] - right[0], 0.0]), left);
            let ui = &driver.session.surfaces[&RIGHT].0;
            assert_eq!(
                ui.tree
                    .pointer_hit_in_for_device(ui.root, a, PointerId::Mouse),
                None
            );
            assert_eq!(driver.app.failed_publications, 1);

            mouse(
                &mut driver,
                a,
                Mouse::Move([right[0] - left[0], 0.0]),
                right,
            );
            assert_eq!(driver.session.windows[&PRIMARY].active, Some(LEFT));
            driver.app.leaves.clear();
            driver.native_test_event(events, PRIMARY, WindowEvent::Focused(false));
            assert!(driver.app.leaves.contains(&RIGHT));
            let ui = &driver.session.surfaces[&RIGHT].0;
            assert_eq!(
                ui.tree
                    .pointer_hit_in_for_device(ui.root, a, PointerId::Mouse),
                None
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

    fn queue_action(driver: &mut Driver<App>, surface: SurfaceId) {
        use fret_core::{ActionId, ChangeSource, EventKind};
        let ui = driver.session.surface_mut(surface).unwrap();
        ui.tree.set_click_action(ui.root, Some(ActionId(1)));
        assert!(
            ui.tree
                .trigger(ui.root, &EventKind::Click, ChangeSource::Mouse)
        );
        assert!(ui.store.has_pending_publication(&ui.tree));
    }
}
