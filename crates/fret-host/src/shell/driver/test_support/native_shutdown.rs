use dockspace::{
    DockLayout, DockNode, DockRoot, DockSurface, FloatingId, FloatingSpec, ItemId, LogicalRect,
    RootId, SurfaceId as DockSurfaceId,
};
use fret_core::{NodeKind, NodeStyle, UiTree, behaviors::KeepLifecycle};

use super::*;
use crate::session::HostConfig;
use crate::{HostWindowId, SurfaceId};

const PRIMARY: HostWindowId = HostWindowId::PRIMARY;
const DOCUMENT: SurfaceId = SurfaceId::ROOT;
const INACTIVE: SurfaceId = SurfaceId(2);
const FLOATING: SurfaceId = SurfaceId(3);

#[cfg(feature = "backend-cpu")]
#[derive(Default)]
struct CloseApp {
    allow_window_close: bool,
    allow_exit: bool,
    plans: Vec<ClosePlan>,
    destroyed: Vec<SurfaceId>,
    restored: Vec<SurfaceId>,
    reopen: Option<(SurfaceId, SurfaceId, HostConfig)>,
    on_blur: Option<(SurfaceId, HostCommand)>,
    #[cfg(feature = "backend-wgpu")]
    exit_on_leave: Option<SurfaceId>,
    errors: Vec<String>,
}

#[cfg(feature = "backend-cpu")]
impl HostApp for CloseApp {
    fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
        self.plans.push(plan.clone());
        if (reason == CloseReason::Window && self.allow_window_close)
            || (reason == CloseReason::SessionExit && self.allow_exit)
        {
            CloseDecision::Allow
        } else {
            CloseDecision::Defer
        }
    }

    fn restore_tab(&mut self, id: SurfaceId) -> Option<HostedSurface> {
        self.restored.push(id);
        Some(surface())
    }

    fn on_surface_destroyed(&mut self, id: SurfaceId, _: &mut HostedSurface) {
        self.destroyed.push(id);
    }

    fn on_actions(
        &mut self,
        id: SurfaceId,
        _: &mut HostedSurface,
        event: Option<&InputEvent>,
        _: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut fret_core::text::TextLayoutCache,
    ) -> Vec<HostCommand> {
        if matches!(event, Some(InputEvent::WindowFocus(false)))
            && let Some((_, command)) = self.on_blur.take_if(|(origin, _)| *origin == id)
        {
            return vec![command];
        }
        #[cfg(feature = "backend-wgpu")]
        if matches!(event, Some(InputEvent::PointerLeave { .. }))
            && self.exit_on_leave.take_if(|origin| *origin == id).is_some()
        {
            return vec![HostCommand::Exit, HostCommand::SuspendGraphics];
        }
        self.reopen
            .take_if(|(closing, _, _)| *closing == id)
            .map_or_else(Vec::new, |(_, surface, config)| {
                vec![
                    HostCommand::OpenWindow { surface, config },
                    HostCommand::Show(surface),
                ]
            })
    }

    fn on_error(&mut self, _: HostWindowId, error: &str) {
        self.errors.push(error.to_owned());
    }
}

fn surface() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = fret_core::layout::Length::Px(100.0);
            style.height = fret_core::layout::Length::Px(80.0);
        }),
    );
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn layout(session: &mut HostSession) {
    for pane in [INACTIVE, FLOATING] {
        assert!(session.add_tab(pane, surface(), KeepLifecycle::Keep));
    }
    session
        .set_dockspace(
            DockLayout::new([DockSurface::new(
                DockSurfaceId::const_new::<1>(),
                DockRoot::new(
                    RootId::const_new::<1>(),
                    DockNode::tabs([
                        ItemId::try_new(DOCUMENT.0).unwrap(),
                        ItemId::try_new(INACTIVE.0).unwrap(),
                    ]),
                ),
            )
            .with_floating(FloatingSpec::new(
                FloatingId::const_new::<1>(),
                DockRoot::new(
                    RootId::const_new::<2>(),
                    DockNode::pane(ItemId::try_new(FLOATING.0).unwrap()),
                ),
                LogicalRect::new(80.0, 60.0, 300.0, 200.0).unwrap(),
            ))])
            .unwrap(),
        )
        .unwrap();
}

#[test]
fn primary_close_plan_covers_hidden_tabs_and_contained_panes() {
    struct App;
    impl HostApp for App {}

    let mut session = HostSession::new_with_fonts(
        HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    layout(&mut session);

    let mut driver = Driver::new(session, App);
    let plan = driver.make_close_plan(PRIMARY, driver.session.window_surfaces(PRIMARY));
    assert_eq!(plan.window(), PRIMARY);
    assert_eq!(plan.surfaces(), [DOCUMENT, INACTIVE, FLOATING]);
    assert_eq!(driver.session.window_for_surface(FLOATING), Some(PRIMARY));
}

#[test]
fn pinned_tab_vetoes_shortcut_and_accessibility_but_not_explicit_shutdown() {
    let mut session = HostSession::new_with_fonts(
        HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    layout(&mut session);
    let dock = session.dock.as_mut().unwrap();
    let item = ItemId::try_new(INACTIVE.0).unwrap();
    let tabs = dock.dock.item_location(item).unwrap().node;
    let key = dockspace::TabKey::Item(item);
    dock.dock.pin_tab(tabs, key).unwrap();
    dock.request_close(INACTIVE).unwrap();
    dock.request_interactive_close(key.close_scope()).unwrap();
    assert!(dock.pending_closes.is_empty());
    assert!(!dock.dock.has_pending_closes());
    let root = dockspace::CloseScope::Root(RootId::const_new::<1>());
    dock.request_close_scope(root).unwrap();
    dock.request_close_scope(root).unwrap();
    assert_eq!(dock.pending_closes.len(), 1);
    let plan = dock.pending_closes.pop().unwrap();
    dock.resolve_close_plan(plan.request_id, CloseDecision::Allow);
    assert!(dock.closing.contains(&INACTIVE));
}

#[test]
fn dock_close_plan_settles_all_panes_in_its_scope() {
    let mut session = HostSession::new_with_fonts(
        HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    layout(&mut session);
    let dock = session.dock.as_mut().unwrap();
    let scope = dockspace::CloseScope::Root(RootId::const_new::<1>());
    dock.request_close_scope(scope).unwrap();
    let plan = dock.pending_closes.pop().unwrap();
    assert_eq!(plan.pending_items.len(), 2);
    dock.resolve_close_plan(plan.request_id, CloseDecision::Defer);
    assert!(dock.dock.has_pending_closes());
    dock.resolve_close_plan(plan.request_id, CloseDecision::Cancel);
    assert!(!dock.dock.has_pending_closes());
    assert!(dock.closing.is_empty());
    assert_eq!(dock.open_surfaces(), [DOCUMENT, INACTIVE, FLOATING]);

    dock.request_close_scope(scope).unwrap();
    let plan = dock.pending_closes.pop().unwrap();
    assert_eq!(plan.pending_items.len(), 2);
    dock.resolve_close_plan(plan.request_id, CloseDecision::Allow);
    assert!(!dock.dock.has_pending_closes());
    assert_eq!(dock.closing, [DOCUMENT, INACTIVE].into_iter().collect());
    assert_eq!(dock.open_surfaces(), [FLOATING]);
}

#[derive(Debug)]
pub(in crate::session) struct NoWindows;

impl ActiveEventLoop for NoWindows {
    fn create_proxy(&self) -> winit::event_loop::EventLoopProxy {
        unreachable!()
    }
    fn create_window(
        &self,
        _: WindowAttributes,
    ) -> Result<Box<dyn winit::window::Window>, winit::error::CreateWindowError> {
        unreachable!()
    }
    fn create_custom_cursor(
        &self,
        _: winit::cursor::CustomCursorSource,
    ) -> Result<winit::cursor::CustomCursor, winit::error::CustomCursorError> {
        unreachable!()
    }
    fn available_monitors(&self) -> Box<dyn Iterator<Item = winit::monitor::MonitorHandle>> {
        unreachable!()
    }
    fn primary_monitor(&self) -> Option<winit::monitor::MonitorHandle> {
        unreachable!()
    }
    fn listen_device_events(&self, _: winit::event_loop::DeviceEvents) {
        unreachable!()
    }
    fn system_theme(&self) -> Option<winit::window::Theme> {
        unreachable!()
    }
    fn set_control_flow(&self, _: ControlFlow) {
        unreachable!()
    }
    fn control_flow(&self) -> ControlFlow {
        unreachable!()
    }
    fn exit(&self) {
        unreachable!()
    }
    fn exiting(&self) -> bool {
        unreachable!()
    }
    fn owned_display_handle(&self) -> winit::event_loop::OwnedDisplayHandle {
        unreachable!()
    }
    fn rwh_06_handle(&self) -> &dyn raw_window_handle::HasDisplayHandle {
        unreachable!()
    }
}

#[test]
fn floating_a_pane_releases_an_invalidated_deferred_group_close() {
    #[derive(Default)]
    struct App(Vec<ClosePlan>);
    impl HostApp for App {
        fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
            assert_eq!(reason, CloseReason::Window);
            self.0.push(plan.clone());
            CloseDecision::Defer
        }
    }

    let mut session = HostSession::new_with_fonts(
        HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    layout(&mut session);
    let mut driver = Driver::new(session, App::default());
    driver
        .session
        .dock
        .as_mut()
        .unwrap()
        .request_close_scope(dockspace::CloseScope::Root(RootId::const_new::<1>()))
        .unwrap();
    driver.approve_dock_closes(&NoWindows).unwrap();
    let stale = driver.app.0[0].clone();
    assert_eq!(stale.surfaces(), [DOCUMENT, INACTIVE]);

    let dock = driver.session.dock.as_mut().unwrap();
    dock.float(INACTIVE).unwrap();
    assert!(!dock.dock.has_pending_closes());
    driver.close_tab(&NoWindows, DOCUMENT).unwrap();
    let [_, fresh] = driver.app.0.as_slice() else {
        panic!("the remaining pane must get a new close plan");
    };
    assert_eq!(fresh.surfaces(), [DOCUMENT]);
    let fresh = fresh.clone();
    assert_eq!(driver.session.deferred_pane_close.len(), 1);

    driver.close(&NoWindows, stale, CloseDecision::Allow);
    let dock = driver.session.dock.as_ref().unwrap();
    assert_eq!(dock.open_surfaces(), [DOCUMENT, FLOATING, INACTIVE]);
    assert!(dock.closing.is_empty());
    assert!(dock.dock.has_pending_closes());

    driver.close(&NoWindows, fresh, CloseDecision::Allow);
    let dock = driver.session.dock.as_ref().unwrap();
    assert_eq!(dock.open_surfaces(), [FLOATING, INACTIVE]);
    assert_eq!(dock.closing, [DOCUMENT].into_iter().collect());
    assert!(driver.session.deferred_pane_close.is_empty());
    assert!(!dock.dock.has_pending_closes());
}

#[test]
fn undocked_close_covers_live_keep_release_and_pending_tabs_per_window() {
    let mut session = HostSession::new_with_fonts(
        HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    let [keep, release, pending, unopened, independent] = [2, 3, 4, 5, 6].map(SurfaceId);
    let other = HostWindowId(2);
    for (id, lifecycle) in [
        (keep, KeepLifecycle::Keep),
        (release, KeepLifecycle::Release),
        (pending, KeepLifecycle::Destroy),
        (unopened, KeepLifecycle::Keep),
        (independent, KeepLifecycle::Keep),
    ] {
        assert!(session.add_tab(id, surface(), lifecycle));
    }
    session.tab_owners.extend([
        (DOCUMENT, PRIMARY),
        (keep, PRIMARY),
        (release, PRIMARY),
        (independent, other),
    ]);
    assert_eq!(
        session.window_tabs(PRIMARY, Some(DOCUMENT), Some(pending)),
        [DOCUMENT, keep, release, pending]
    );
    assert_eq!(
        session.window_tabs(other, Some(independent), Some(independent)),
        [independent]
    );
    assert!(session.surface_mut(unopened).is_some());
}

#[cfg(all(
    target_os = "macos",
    any(feature = "backend-wgpu", feature = "backend-cpu")
))]
#[test]
fn macos_menu_wakes_only_its_quiet_on_dirty_owner_even_when_hidden() {
    use crate::session::{PaneScheduling, SurfaceCoordinates};
    struct App {
        menu: crate::services::NativeMenuBridge,
        delivered: Vec<(SurfaceId, fret_core::ActionId)>,
        refreshed: Vec<SurfaceId>,
    }
    impl HostApp for App {
        fn refresh_native_menu(&mut self, id: SurfaceId, _: &mut HostedSurface) {
            self.refreshed.push(id);
        }
        fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
            PaneScheduling::OnDirty
        }
        fn on_native_menu(&mut self, id: SurfaceId, _: &mut HostedSurface) {
            self.delivered.extend(
                self.menu
                    .poll_activations()
                    .into_iter()
                    .map(|action| (id, action)),
            );
        }
    }
    for owner in [DOCUMENT, INACTIVE] {
        let mut session = HostSession::new_with_fonts(
            Default::default(),
            surface(),
            crate::FontPolicy::BundledOnly,
        );
        layout(&mut session);
        let menu = session
            .macos_menus
            .get_or_insert_default()
            .queue_test_bar(owner);
        let mut driver = Driver::new(
            session,
            App {
                menu,
                delivered: Vec::new(),
                refreshed: Vec::new(),
            },
        );
        let frame = |driver: &mut Driver<App>| {
            let mut prepared = Vec::new();
            driver
                .session
                .step_dock_frame_inner(
                    &mut driver.app,
                    SurfaceCoordinates::new([800, 600], 1., 1.),
                    Instant::now(),
                    0.,
                    |_, id, _, _, _| {
                        prepared.push(id);
                        Ok(Default::default())
                    },
                )
                .unwrap();
            prepared
        };
        assert!(frame(&mut driver).contains(&DOCUMENT));
        assert!(frame(&mut driver).is_empty());
        driver.proxy_wake_up(&NoWindows);
        assert_eq!(driver.app.delivered, [(owner, fret_core::ActionId(1))]);
        assert_eq!(
            frame(&mut driver),
            if owner == DOCUMENT {
                vec![owner]
            } else {
                vec![]
            }
        );
        driver.proxy_wake_up(&NoWindows);
        assert!(frame(&mut driver).is_empty());
        assert_eq!(driver.app.delivered.len(), 1);
        driver
            .command(&NoWindows, HostCommand::Redraw(INACTIVE))
            .unwrap();
        assert_eq!(
            driver.app.refreshed,
            if owner == INACTIVE {
                vec![INACTIVE]
            } else {
                vec![]
            }
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn native_menu_quit_honors_unsaved_document_veto() {
    struct Unsaved(bool);
    impl HostApp for Unsaved {
        fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
            assert_eq!(plan.window(), PRIMARY);
            assert_eq!(reason, CloseReason::SessionExit);
            assert!(plan.surfaces().contains(&DOCUMENT));
            self.0 = true;
            CloseDecision::Cancel
        }
    }
    let mut session = HostSession::new_with_fonts(
        HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    layout(&mut session);
    let mut driver = Driver::new(session, Unsaved(false));
    let menus = crate::services::MacOsMenus::with_queued_quit();
    let (_, Some(HostCommand::Exit)) = menus.pump() else {
        panic!("missing native quit")
    };
    // Supply the live window list directly in this WindowServer-free fixture.
    driver.begin_exit_vote(&NoWindows, vec![PRIMARY]);
    assert!(driver.app.0);
    assert!(!driver.session.exiting && driver.session.exit_pending.is_none());
    assert!(driver.session.surface(DOCUMENT).is_some());
}

#[test]
fn adopted_window_close_preserves_its_approval_across_exit_decisions() {
    struct App(CloseDecision);
    impl HostApp for App {
        fn on_close(&mut self, _: &ClosePlan, reason: CloseReason) -> CloseDecision {
            assert_eq!(reason, CloseReason::SessionExit);
            self.0
        }
    }
    use CloseDecision::{Allow, Cancel, Defer};

    let session = HostSession::new_with_fonts(
        HostConfig::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    let mut driver = Driver::new(session, App(Defer));
    let window = HostWindowId(2);
    for window_result in [Allow, Cancel, Defer] {
        for exit_result in [Allow, Cancel, Defer] {
            for exit_first in [false, true] {
                let plan = driver.make_close_plan(window, vec![INACTIVE]);
                driver.session.deferred_close.insert(window, plan.clone());
                let mut adopted = driver.request_exit_close(window);
                let mut exit = driver.request_exit_close(PRIMARY);
                assert!(driver.session.deferred_close.is_empty());
                if exit_first {
                    exit.resolve(exit_result);
                }
                if !exit_first || exit_result != Cancel {
                    adopted.resolve(window_result);
                    // A repeated deferred reply cannot reopen a settled approval.
                    adopted.resolve(Defer);
                }
                if !exit_first {
                    exit.resolve(exit_result);
                }
                let window_result = if exit_first && exit_result == Cancel {
                    Defer
                } else {
                    window_result
                };
                let expected = match (window_result, exit_result) {
                    (Cancel, _) | (_, Cancel) => Cancel,
                    (Allow, Allow) => Allow,
                    _ => Defer,
                };
                let pending = [adopted, exit];
                assert_eq!(ExitClose::session_decision(&pending), expected);
                let [adopted, exit] = pending;
                assert_eq!(adopted.resume_window_close(), Some((plan, window_result)));
                assert!(exit.resume_window_close().is_none());
            }
        }
    }
}

fn restored_popout() -> DockLayout {
    popout_layout(DockNode::pane(ItemId::try_new(INACTIVE.0).unwrap()))
}

fn pinned_popout() -> DockLayout {
    popout_layout(DockNode::tabs([ItemId::try_new(INACTIVE.0).unwrap()]).with_pinned_count(1))
}

fn popout_layout(secondary: DockNode) -> DockLayout {
    let window = |surface: SurfaceId, node| {
        DockSurface::new(
            DockSurfaceId::try_new(surface.0).unwrap(),
            DockRoot::new(RootId::try_new(surface.0).unwrap(), node),
        )
    };
    DockLayout::new([
        window(
            DOCUMENT,
            DockNode::pane(ItemId::try_new(DOCUMENT.0).unwrap()),
        ),
        window(INACTIVE, secondary),
    ])
    .unwrap()
}

#[test]
fn exit_adopts_only_whole_popout_tokens_and_rolls_back_on_veto() {
    use crate::session::docking::native_dock::DockWindowBinding;
    use CloseDecision::{Allow, Cancel, Defer};
    use dockspace::CloseScope;
    #[derive(Default)]
    struct Prompts(Vec<HostWindowId>);
    impl HostApp for Prompts {
        fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
            assert_eq!(reason, CloseReason::SessionExit);
            self.0.push(plan.window());
            Defer
        }
    }
    let window = HostWindowId(2);
    let popout = DockSurfaceId::try_new(INACTIVE.0).unwrap();
    let whole = CloseScope::Surface(popout);
    let tab = CloseScope::Item(ItemId::try_new(INACTIVE.0).unwrap());
    for (scope, vote, exit) in [
        (whole, Cancel, Allow),
        (whole, Allow, Allow),
        (whole, Allow, Cancel),
        (whole, Defer, Cancel),
        (tab, Defer, Cancel),
    ] {
        let mut session = HostSession::new_with_fonts(
            HostConfig::default(),
            surface(),
            crate::FontPolicy::BundledOnly,
        );
        assert!(session.add_tab(INACTIVE, surface(), KeepLifecycle::Keep));
        session
            .set_dockspace(if scope == whole {
                pinned_popout()
            } else {
                restored_popout()
            })
            .unwrap();
        let identity = session.surface(INACTIVE).unwrap().paint_identity(INACTIVE);
        let dock = session.dock.as_mut().unwrap();
        let mut binding = DockWindowBinding::staging(popout, identity);
        assert!(binding.admit(identity));
        dock.native.windows.insert(window, binding);
        if scope == whole {
            dock.request_close(INACTIVE).unwrap();
            assert!(dock.pending_closes.is_empty());
        }
        dock.request_close_scope(scope).unwrap();
        let upstream = dock.pending_closes.pop().unwrap();
        let token = upstream.pending_items[0].token;
        let original = session.plan_close(window, vec![INACTIVE]);
        session.deferred_pane_close.insert(
            original.generation,
            PaneClose {
                plan: original.clone(),
                upstream,
                decision: Defer,
            },
        );
        let mut driver = Driver::new(session, Prompts::default());
        let mut pending = [
            driver.request_exit_close(PRIMARY),
            driver.request_exit_close(window),
        ];
        if scope == tab {
            assert_ne!(pending[1].plan, original);
            assert_eq!(driver.app.0, [PRIMARY, window]);
        } else {
            assert_eq!(pending[1].plan, original);
            assert_eq!(driver.app.0, [PRIMARY]);
        }
        pending[0].resolve(exit);
        pending[1].resolve(vote);
        let decision = ExitClose::session_decision(&pending);
        driver.session.exit_pending = Some(Vec::from(pending));
        if (vote, exit) == (Allow, Allow) {
            assert_eq!(decision, Allow);
            // No native windows exist in this fixture. Commit the validated
            // vote directly and verify upstream and host retirement together.
            driver.finish_exit_vote(&NoWindows, decision);
            assert!(driver.session.exiting && driver.session.surfaces.is_empty());
            assert!(
                !driver
                    .session
                    .dock
                    .as_ref()
                    .unwrap()
                    .dock
                    .has_pending_closes()
            );
            continue;
        }
        assert_eq!(decision, Cancel);
        driver.resolve_exit(&NoWindows);
        assert!(!driver.session.exiting && driver.session.exit_pending.is_none());
        let dock = driver.session.dock.as_ref().unwrap();
        assert_eq!(dock.dock.is_close_token_valid(token), scope == tab);
        assert!(
            dock.dock
                .item_location(ItemId::try_new(INACTIVE.0).unwrap())
                .is_some()
        );
        assert!(driver.session.deferred_close.is_empty());
    }
}

#[cfg(all(target_os = "windows", feature = "backend-cpu"))]
#[test]
#[ignore = "requires a native desktop session"]
fn native_popout_hit_test() {
    use winit::application::ApplicationHandler;
    use winit::event_loop::EventLoop;
    use winit::platform::windows::EventLoopBuilderExtWindows;

    struct Suite(Option<crate::session::HostEventProxy>);
    impl ApplicationHandler for Suite {
        fn can_create_surfaces(&mut self, events: &dyn ActiveEventLoop) {
            if let Some(proxy) = self.0.take() {
                verify(events, &proxy);
                events.exit();
            }
        }

        fn window_event(
            &mut self,
            _: &dyn ActiveEventLoop,
            _: winit::window::WindowId,
            _: WindowEvent,
        ) {
        }
    }

    fn verify(events: &dyn ActiveEventLoop, proxy: &crate::session::HostEventProxy) {
        use crate::{LivePopoutTitlebar, PopoutHitTestRegistration, PopoutTitlebar};
        use std::{cell::Cell, rc::Rc};

        #[derive(Default)]
        struct App {
            adapter: Option<LivePopoutTitlebar>,
            removed: Rc<Cell<bool>>,
        }

        impl HostApp for App {
            fn popout_titlebar(&self, _: SurfaceId) -> Option<PopoutTitlebar> {
                Some(PopoutTitlebar::default())
            }

            fn install_popout_hit_test(
                &mut self,
                _: HostWindowId,
                window: &dyn winit::window::Window,
                titlebar: LivePopoutTitlebar,
            ) -> Result<Option<PopoutHitTestRegistration>, String> {
                assert_eq!(window.is_visible(), Some(false));
                assert!(self.adapter.replace(titlebar).is_none());
                let removed = self.removed.clone();
                Ok(Some(PopoutHitTestRegistration::new(move || {
                    assert!(!removed.replace(true));
                })))
            }
        }

        let mut session = Driver::<App>::native_test_session(surface());
        assert!(session.add_tab(INACTIVE, surface(), KeepLifecycle::Keep));
        session.set_dockspace(restored_popout()).unwrap();
        let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        let window = driver.session.window_for_surface(INACTIVE).unwrap();
        assert!(driver.session.popout_hit_test_installed(window));
        let adapter = driver.app.adapter.clone().unwrap();
        driver.native_test_event(events, window, WindowEvent::RedrawRequested);
        assert!(adapter.current().is_some());
        let size = driver.session.windows[&window].window.surface_size();
        driver.native_test_event(events, window, WindowEvent::SurfaceResized(size));
        assert!(adapter.current().is_none());
        driver.native_test_event(events, window, WindowEvent::RedrawRequested);
        assert!(adapter.current().is_some());
        driver.native_test_event(events, window, WindowEvent::Destroyed);
        assert!(adapter.current().is_none());
        assert!(driver.app.removed.get());
        assert!(!driver.session.popout_hit_test_installed(window));
    }

    let mut events = EventLoop::builder().with_any_thread(true).build().unwrap();
    let (proxy, _receiver) = crate::session::HostEventProxy::channel(events.create_proxy());
    let mut suite = Suite(Some(proxy));
    events
        .run_on_demand_ext()
        .unwrap()
        .run_app_on_demand(&mut suite)
        .unwrap();
    assert!(suite.0.is_none());
}

#[cfg(feature = "backend-cpu")]
impl Driver<()> {
    fn native_popout_exit(events: &dyn ActiveEventLoop, proxy: &crate::session::HostEventProxy) {
        use CloseDecision::{Allow, Cancel, Defer};
        for (restore, vote, exit) in [
            (false, Cancel, Allow),
            (true, Allow, Allow),
            (true, Allow, Cancel),
            (false, Defer, Cancel),
        ] {
            let mut session = Driver::<CloseApp>::native_test_session(surface());
            session.config.client_titlebar = true;
            session.config.decorations = false;
            assert!(session.add_tab(INACTIVE, surface(), KeepLifecycle::Keep));
            let layout = if restore {
                pinned_popout()
            } else {
                DockLayout::single(DockNode::tabs(
                    [INACTIVE, DOCUMENT].map(|id| ItemId::try_new(id.0).unwrap()),
                ))
            };
            session.set_dockspace(layout).unwrap();
            let mut driver =
                Driver::open_native_test_window(session, CloseApp::default(), events, proxy);
            driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
            if !restore {
                driver
                    .command(events, HostCommand::TearOutPane(INACTIVE))
                    .unwrap();
            }
            let window = driver.session.window_for_surface(INACTIVE).unwrap();
            assert_ne!(window, PRIMARY);
            driver.native_test_event(events, window, WindowEvent::RedrawRequested);
            driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
            let popout = &driver.session.windows[&window];
            assert!(popout.window.is_decorated() && !popout.titlebar.enabled);
            assert!(driver.session.windows[&PRIMARY].titlebar.enabled);
            if restore {
                driver
                    .command(events, HostCommand::CloseTab(INACTIVE))
                    .unwrap();
                assert!(
                    driver.app.plans.is_empty(),
                    "a pinned tab must reject CloseTab"
                );
            }
            driver.request_close(events, window);
            let original = driver.app.plans[0].clone();
            assert_eq!(original.window(), window);
            driver.request_exit(events);
            assert_eq!(driver.app.plans.len(), 2);
            let primary = driver.app.plans[1].clone();
            assert_eq!(primary.window(), PRIMARY);
            if exit == Allow {
                driver.close(events, primary.clone(), Allow);
                assert!(!driver.session.exiting);
            }
            if vote != Defer {
                driver.close(events, original.clone(), vote);
            }
            if exit == Cancel {
                driver.close(events, primary, Cancel);
            }
            assert!(driver.session.exit_pending.is_none());
            assert!(driver.session.deferred_pane_close.is_empty());
            assert!(
                !driver
                    .session
                    .dock
                    .as_ref()
                    .unwrap()
                    .dock
                    .has_pending_closes()
            );
            assert_eq!(driver.session.exiting, vote == Allow && exit == Allow);
            if driver.session.exiting {
                assert!(driver.session.surfaces.is_empty());
            } else {
                driver.close(events, original, Allow);
                assert_eq!(driver.session.window_for_surface(INACTIVE), Some(window));
                assert!(!driver.session.windows[&window].retiring);
                assert!(driver.app.destroyed.is_empty());
            }
        }
    }

    fn native_titlebar_history(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use fret_core::{
            PointerButton, PointerId,
            behaviors::{Layer, LayerKind, OpenPresentation},
            input::PointerPhase,
        };
        let mut session = Driver::<CloseApp>::native_test_session(surface());
        session.config.client_titlebar = true;
        assert!(session.add_tab(INACTIVE, surface(), KeepLifecycle::Keep));
        session
            .set_dockspace(DockLayout::single(DockNode::pane(
                ItemId::try_new(DOCUMENT.0).unwrap(),
            )))
            .unwrap();
        session
            .set_window_chrome_slots(
                crate::WindowChromeSlots::default()
                    .with_top(INACTIVE, 40.)
                    .with_client_titlebar(Default::default()),
            )
            .unwrap();
        let mut driver =
            Driver::open_native_test_window(session, CloseApp::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        let start = std::time::Instant::now();
        let click = |driver: &mut Driver<CloseApp>, ms| {
            let mut state = driver.session.windows[&PRIMARY].titlebar;
            let down = PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, [60., 20.]);
            let (_, command) = driver
                .session
                .dispatch_titlebar_input(
                    &mut driver.app,
                    &mut state,
                    &down,
                    start + std::time::Duration::from_millis(ms),
                )
                .unwrap();
            driver
                .session
                .windows
                .get_mut(&PRIMARY)
                .unwrap()
                .set_titlebar(state);
            command
        };
        assert!(matches!(
            click(&mut driver, 0),
            Some(HostCommand::DragWindow { .. })
        ));
        driver.native_test_event(
            events,
            PRIMARY,
            WindowEvent::Moved(winit::dpi::PhysicalPosition::new(140, 80)),
        );
        assert!(matches!(
            click(&mut driver, 100),
            Some(HostCommand::DragWindow { .. })
        ));
        let ui = driver.session.surface_mut(DOCUMENT).unwrap();
        let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        ui.tree
            .open_presentation(OpenPresentation::surface(
                ui.root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();
        assert!(driver.session.modal_input_lock().is_some());
        assert!(
            driver
                .session
                .surface_mut(DOCUMENT)
                .unwrap()
                .tree
                .close_layer(modal)
        );
        assert!(driver.session.modal_input_lock().is_none());
        assert!(matches!(
            click(&mut driver, 200),
            Some(HostCommand::DragWindow { .. })
        ));
        assert!(matches!(
            click(&mut driver, 300),
            Some(HostCommand::SetMaximized { .. })
        ));
    }

    pub(in crate::session) fn native_h2_exit_and_retirement(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        Self::native_popout_exit(events, proxy);
        Self::native_titlebar_history(events, proxy);
        use CloseDecision::{Allow, Cancel};
        let start =
            |session| Driver::open_native_test_window(session, CloseApp::default(), events, proxy);
        let redraw = |driver: &mut Driver<CloseApp>, id| {
            driver.native_test_event(events, id, WindowEvent::RedrawRequested)
        };
        let close = |driver: &mut Driver<CloseApp>, plan, decision| {
            driver.handle_host_event(events, HostEvent::ResolveClose { plan, decision });
        };

        let mut session = Driver::<CloseApp>::native_test_session(surface());
        layout(&mut session);
        let registered = SurfaceId(4);
        assert!(session.add_tab(registered, surface(), KeepLifecycle::Keep));
        let mut driver = start(session);
        redraw(&mut driver, PRIMARY);
        driver.request_exit(events);
        let exit = driver.app.plans[0].clone();
        let unopened = SurfaceId(5);
        for unapproved in [registered, unopened] {
            assert!(!exit.surfaces().contains(&unapproved));
            assert!(matches!(
                driver.command(events, HostCommand::Show(unapproved)),
                Err(HostError::SessionClosing)
            ));
            assert!(matches!(
                driver.session.restore_surface(&mut driver.app, unapproved),
                Err(HostError::SessionClosing)
            ));
            assert!(driver.session.window_for_surface(unapproved).is_none());
        }
        assert!(driver.app.restored.is_empty());
        close(&mut driver, exit, Allow);
        assert!(driver.session.exiting);
        assert!(!driver.app.destroyed.contains(&unopened));
        drop(driver);

        let mut session = Driver::<CloseApp>::native_test_session(surface());
        layout(&mut session);
        let mut driver = start(session);
        redraw(&mut driver, PRIMARY);
        driver.app.allow_window_close = true;
        driver.close_tab(events, INACTIVE).unwrap();
        assert!(
            driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .closing
                .contains(&INACTIVE)
        );
        let config = driver.session.config.clone();
        assert!(matches!(
            driver.command(
                events,
                HostCommand::OpenWindow {
                    surface: INACTIVE,
                    config
                }
            ),
            Err(HostError::SurfaceAlreadyPresented(INACTIVE))
        ));
        let root = driver.session.surfaces[&DOCUMENT].0.root;
        let fallback_root = driver
            .session
            .surface_mut(DOCUMENT)
            .unwrap()
            .tree
            .spawn(NodeKind::Box, NodeStyle::default());
        assert!(matches!(
            driver.command(
                events,
                HostCommand::OpenPopup(crate::session::NativePopup {
                    owner: PRIMARY,
                    surface: INACTIVE,
                    anchor: root,
                    placement: Default::default(),
                    working_area: None,
                    fallback_root,
                })
            ),
            Err(HostError::PopupAlreadyOpen(INACTIVE))
        ));
        redraw(&mut driver, PRIMARY);
        assert_eq!(driver.app.destroyed, [INACTIVE]);
        assert!(driver.session.dock.as_ref().unwrap().closing.is_empty());
        drop(driver);

        let mut session = Driver::<CloseApp>::native_test_session(surface());
        for id in [INACTIVE, FLOATING] {
            assert!(session.add_tab(id, surface(), KeepLifecycle::Keep));
        }
        let config = session.config.clone();
        let mut driver = start(session);
        redraw(&mut driver, PRIMARY);
        let open = |driver: &mut Driver<CloseApp>, surface| {
            driver
                .command(
                    events,
                    HostCommand::OpenWindow {
                        surface,
                        config: config.clone(),
                    },
                )
                .unwrap();
            driver.session.window_for_surface(surface).unwrap()
        };
        let first = open(&mut driver, INACTIVE);
        let second = open(&mut driver, FLOATING);
        for id in [first, second] {
            redraw(&mut driver, id);
            driver.request_close(events, id);
        }
        let [first_close, second_close] = [0, 1].map(|index| driver.app.plans[index].clone());
        driver.request_exit(events);
        let exit = driver.app.plans[2].clone();
        close(&mut driver, first_close, Allow);
        close(&mut driver, second_close, Allow);
        driver.app.reopen = Some((INACTIVE, FLOATING, config.clone()));
        close(&mut driver, exit, Cancel);
        assert_eq!(
            driver.app.errors,
            vec![HostError::SurfaceAlreadyPresented(FLOATING).to_string(); 2]
        );
        assert_eq!(driver.app.destroyed, [INACTIVE, FLOATING]);
        assert!(
            driver.session.windows[&first].retiring && driver.session.windows[&second].retiring
        );
        assert!(!driver.session.exiting && driver.session.closing_surfaces.is_empty());
        assert_eq!(driver.session.windows.len(), 3);
        assert!(driver.session.windows[&PRIMARY].pending.is_none());

        let staged = open(&mut driver, INACTIVE);
        driver.close_tab(events, INACTIVE).unwrap();
        let stale = driver.app.plans.last().unwrap().clone();
        assert!(driver.session.deferred_close.contains_key(&staged));
        // The exit plan absorbs the staged window's defer before its first frame fails.
        driver.request_exit(events);
        driver.drop_frame(events, staged);
        driver.resolve_exit(events);
        assert!(driver.session.exit_pending.is_none());
        assert!(!driver.session.deferred_close.contains_key(&staged));
        let live = open(&mut driver, INACTIVE);
        redraw(&mut driver, live);
        close(&mut driver, stale, Allow);
        assert_eq!(driver.session.windows[&live].active, Some(INACTIVE));

        assert!(
            driver
                .session
                .add_tab(FLOATING, surface(), KeepLifecycle::Keep)
        );
        let owner = driver.session.surface_mut(DOCUMENT).unwrap();
        let fallback_root = owner.tree.spawn(NodeKind::Box, NodeStyle::default());
        let popup = crate::session::NativePopup {
            owner: PRIMARY,
            surface: FLOATING,
            anchor: owner.root,
            placement: Default::default(),
            working_area: None,
            fallback_root,
        };
        driver
            .command(events, HostCommand::OpenPopup(popup))
            .unwrap();
        let popup_window = driver.session.window_for_surface(FLOATING).unwrap();
        redraw(&mut driver, popup_window);
        driver.close_tab(events, FLOATING).unwrap();
        let stale = driver.app.plans.last().unwrap().clone();
        assert_eq!(
            driver.session.deferred_close.get(&popup_window),
            Some(&stale)
        );
        driver
            .command(events, HostCommand::ClosePopup(FLOATING))
            .unwrap();
        assert!(!driver.session.deferred_close.contains_key(&popup_window));
        let live = open(&mut driver, FLOATING);
        redraw(&mut driver, live);
        close(&mut driver, stale, Allow);
        assert_eq!(driver.session.windows[&live].active, Some(FLOATING));
        assert_eq!(driver.app.destroyed, [INACTIVE, FLOATING]);
    }

    pub(in crate::session) fn native_h2_modal_transfer_and_background_restore(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use fret_core::behaviors::{Layer, LayerKind};
        let mut session = Driver::<CloseApp>::native_test_session(surface());
        for id in [INACTIVE, FLOATING] {
            assert!(session.add_tab(id, surface(), KeepLifecycle::Keep));
        }
        let layout = DockLayout::new([DOCUMENT, INACTIVE, FLOATING].map(|surface| {
            DockSurface::new(
                DockSurfaceId::try_new(surface.0).unwrap(),
                DockRoot::new(
                    RootId::try_new(surface.0).unwrap(),
                    DockNode::pane(ItemId::try_new(surface.0).unwrap()),
                ),
            )
        }))
        .unwrap();
        session.set_dockspace(layout).unwrap();
        let mut driver =
            Driver::open_native_test_window(session, CloseApp::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        let [later_presented, focused] =
            [INACTIVE, FLOATING].map(|surface| driver.session.window_for_surface(surface).unwrap());
        // Restore order is reversed at presentation. Only the real focus event activates a document.
        driver.native_test_event(events, focused, WindowEvent::RedrawRequested);
        driver.native_test_event(events, focused, WindowEvent::Focused(true));
        driver.native_test_event(events, later_presented, WindowEvent::Focused(false));
        let document = Some(ActiveDocumentPane {
            window: focused,
            surface: FLOATING,
        });
        assert_eq!(driver.session.active_document_context(), document);
        driver.native_test_event(events, later_presented, WindowEvent::RedrawRequested);
        assert_eq!(
            driver.session.windows[&later_presented].active,
            Some(INACTIVE)
        );
        assert_eq!(driver.session.active_document_context(), document);

        let open_modal = |driver: &mut Driver<CloseApp>, id| {
            let ui = driver.session.surface_mut(id).unwrap();
            let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
            ui.tree
                .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    ui.root,
                    Layer::new(modal, LayerKind::Modal),
                ))
                .unwrap();
            modal
        };
        let modal = open_modal(&mut driver, DOCUMENT);
        assert!(matches!(
            driver.command(events, HostCommand::TearOutPane(DOCUMENT)),
            Err(HostError::Dock)
        ));
        assert!(driver.session.modal_blocks_target(focused, Some(FLOATING)));
        assert_eq!(driver.session.window_for_surface(DOCUMENT), Some(PRIMARY));
        driver.native_test_event(events, focused, WindowEvent::CloseRequested);
        assert!(driver.app.plans.is_empty());
        let ui = driver.session.surface_mut(DOCUMENT).unwrap();
        assert!(ui.tree.close_layer(modal));
        let dock_pane_published = |driver: &Driver<CloseApp>| {
            driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .a11y
                .panes
                .contains_key(&DOCUMENT)
        };
        driver.session.dock.as_mut().unwrap().a11y.set_active(true);
        driver.native_test_event(events, PRIMARY, WindowEvent::Occluded(true));
        driver.wait(events);
        assert!(dock_pane_published(&driver));
        let modal = open_modal(&mut driver, FLOATING);
        for command in [
            HostCommand::DockPane(FLOATING),
            HostCommand::FloatPane(FLOATING),
        ] {
            assert!(matches!(
                driver.command(events, command),
                Err(HostError::Dock)
            ));
        }
        assert!(driver.session.modal_blocks_target(PRIMARY, Some(DOCUMENT)));
        assert_eq!(driver.session.window_for_surface(FLOATING), Some(focused));
        driver.wait(events);
        assert!(!dock_pane_published(&driver));
        assert!(
            driver
                .session
                .surface_mut(FLOATING)
                .unwrap()
                .tree
                .close_layer(modal)
        );
        driver.wait(events);
        assert!(dock_pane_published(&driver));
        assert!(driver.session.windows[&PRIMARY].occluded);
    }

    pub(in crate::session) fn native_h2_cleanup_close_plans(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use CloseDecision::{Allow, Cancel};
        let start =
            |session| Driver::open_native_test_window(session, CloseApp::default(), events, proxy);
        let redraw = |driver: &mut Driver<CloseApp>, id| {
            driver.native_test_event(events, id, WindowEvent::RedrawRequested);
        };

        let mut session = Driver::<CloseApp>::native_test_session(surface());
        assert!(session.add_tab(INACTIVE, surface(), KeepLifecycle::Destroy));
        let mut driver = start(session);
        redraw(&mut driver, PRIMARY);
        driver.command(events, HostCommand::Show(INACTIVE)).unwrap();
        redraw(&mut driver, PRIMARY);
        driver.request_exit(events);
        let plan = driver.app.plans[0].clone();
        assert_eq!(plan.surfaces(), [DOCUMENT, INACTIVE]);
        driver.command(events, HostCommand::Show(DOCUMENT)).unwrap();
        redraw(&mut driver, PRIMARY);
        assert_eq!(driver.app.destroyed, [INACTIVE]);
        assert!(matches!(
            driver.command(events, HostCommand::Show(INACTIVE)),
            Err(HostError::SessionClosing)
        ));
        assert!(driver.app.restored.is_empty());
        driver.close(events, plan, Allow);
        assert!(!driver.session.exiting);
        assert!(driver.session.exit_pending.is_none());
        drop(driver);

        for decision in [Allow, Cancel] {
            let mut session = Driver::<CloseApp>::native_test_session(surface());
            assert!(session.add_tab(FLOATING, surface(), KeepLifecycle::Keep));
            let mut driver = start(session);
            redraw(&mut driver, PRIMARY);
            let owner = driver.session.surface_mut(DOCUMENT).unwrap();
            let popup = crate::session::NativePopup {
                owner: PRIMARY,
                surface: FLOATING,
                anchor: owner.root,
                placement: Default::default(),
                working_area: None,
                fallback_root: owner.tree.spawn(NodeKind::Box, NodeStyle::default()),
            };
            driver
                .command(
                    events,
                    HostCommand::OpenPopupWithPolicy {
                        popup,
                        policy: crate::session::NativePopupPolicy::NonActivating,
                    },
                )
                .unwrap();
            let popup_window = driver.session.window_for_surface(FLOATING).unwrap();
            redraw(&mut driver, popup_window);
            driver.close_tab(events, FLOATING).unwrap();
            let popup_plan = driver.app.plans[0].clone();
            driver.request_exit(events);
            let exit = driver.app.plans[1].clone();
            assert_eq!(exit.surfaces(), [DOCUMENT]);
            driver.close(events, popup_plan, decision);
            assert!(driver.session.exit_pending.is_some());
            driver.close(events, exit, Cancel);
            assert!(driver.session.exit_pending.is_none());
            assert!(!driver.session.deferred_close.contains_key(&popup_window));
            assert_eq!(
                driver.session.windows[&popup_window].retiring,
                decision == Allow
            );
            assert_eq!(
                driver.session.surfaces.contains_key(&FLOATING),
                decision == Cancel
            );
        }

        let mut session = Driver::<CloseApp>::native_test_session(surface());
        assert!(session.add_tab(INACTIVE, surface(), KeepLifecycle::Keep));
        let mut driver = start(session);
        redraw(&mut driver, PRIMARY);
        driver.command(events, HostCommand::Show(INACTIVE)).unwrap();
        redraw(&mut driver, PRIMARY);
        assert_eq!(
            driver.session.window_surfaces(PRIMARY),
            [DOCUMENT, INACTIVE]
        );
        driver.native_test_event(events, PRIMARY, WindowEvent::Destroyed);
        assert!(driver.session.exiting);
        assert!(driver.session.surfaces.is_empty());
        assert!(driver.session.tab_owners.is_empty());
        driver.finish_retirement(PRIMARY);
        assert!(driver.session.windows.is_empty());
    }

    pub(in crate::session) fn native_h2_cleanup_reentrant_closes(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        let start = || {
            let mut session = Driver::<CloseApp>::native_test_session(surface());
            layout(&mut session);
            let app = CloseApp {
                allow_window_close: true,
                allow_exit: true,
                ..CloseApp::default()
            };
            let mut driver = Driver::open_native_test_window(session, app, events, proxy);
            driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
            assert_eq!(driver.session.windows[&PRIMARY].active, Some(DOCUMENT));
            driver
        };
        let redraw = |driver: &mut Driver<CloseApp>| {
            driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        };

        let mut driver = start();
        driver.app.on_blur = Some((DOCUMENT, HostCommand::CloseTab(INACTIVE)));
        driver.command(events, HostCommand::Show(INACTIVE)).unwrap();
        redraw(&mut driver);
        assert!(driver.app.on_blur.is_none());
        assert!(
            driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .closing
                .contains(&INACTIVE)
        );
        assert!(driver.session.surfaces.contains_key(&INACTIVE));
        assert!(driver.app.destroyed.is_empty());
        redraw(&mut driver);
        assert!(driver.session.dock.as_ref().unwrap().closing.is_empty());
        assert_eq!(driver.app.destroyed, [INACTIVE]);
        assert!(!driver.session.surfaces.contains_key(&INACTIVE));
        assert!(driver.app.errors.is_empty(), "{:?}", driver.app.errors);
        drop(driver);

        #[cfg(feature = "backend-wgpu")]
        {
            let mut driver = start();
            let pane = driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .placement(DOCUMENT)
                .unwrap();
            driver.native_test_move(
                events,
                [pane.layout_bounds().x + 20.0, pane.layout_bounds().y + 20.0],
            );
            driver.flush_mouse_motion(events);
            assert!(
                driver
                    .session
                    .dock
                    .as_ref()
                    .unwrap()
                    .hovered
                    .values()
                    .any(|item| *item == pane.item())
            );
            driver.app.exit_on_leave = Some(DOCUMENT);
            driver
                .command(events, HostCommand::CloseTab(DOCUMENT))
                .unwrap();
            redraw(&mut driver);
            assert!(driver.app.exit_on_leave.is_none());
            assert!(driver.session.exiting);
            assert!(driver.session.windows.is_empty());
            assert!(driver.session.surfaces.is_empty());
            assert!(driver.app.errors.is_empty(), "{:?}", driver.app.errors);
        }
    }

    pub(in crate::session) fn destroyed_secondary_window_cleans_up_hidden_tabs(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        let mut session = Driver::<CloseApp>::native_test_session(surface());
        for tab in [INACTIVE, FLOATING] {
            assert!(session.add_tab(tab, surface(), KeepLifecycle::Keep));
        }
        let config = session.config.clone();
        let mut driver =
            Driver::open_native_test_window(session, CloseApp::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        driver.native_test_command(
            events,
            HostCommand::OpenWindow {
                surface: INACTIVE,
                config,
            },
        );
        let secondary = driver.session.window_for_surface(INACTIVE).unwrap();
        driver.native_test_event(events, secondary, WindowEvent::RedrawRequested);
        driver.session.windows.get_mut(&secondary).unwrap().pending = Some(FLOATING);
        driver.native_test_event(events, secondary, WindowEvent::RedrawRequested);
        assert_eq!(driver.session.windows[&secondary].active, Some(FLOATING));
        assert_eq!(driver.session.window_for_surface(INACTIVE), None);
        let tabs = driver.session.window_surfaces(secondary);
        assert_eq!(tabs, [INACTIVE, FLOATING]);

        driver.native_test_event(events, secondary, WindowEvent::Destroyed);
        assert!(!driver.session.exiting);
        assert!(driver.app.plans.is_empty());
        assert_eq!(driver.app.destroyed, tabs);
        assert!(driver.session.closing_surfaces.is_empty());
        assert_eq!(driver.session.surfaces.len(), 1);
        assert_eq!(driver.session.tab_owners.len(), 1);
        assert_eq!(driver.session.tab_owners[&DOCUMENT], PRIMARY);
        assert_eq!(driver.session.windows[&PRIMARY].active, Some(DOCUMENT));
        driver.finish_retirement(secondary);
        assert_eq!(driver.session.windows.len(), 1);
    }

    pub(in crate::session) fn native_undocked_close_ownership(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        #[derive(Default)]
        struct App(Vec<(ClosePlan, CloseReason)>);
        impl HostApp for App {
            fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
                self.0.push((plan.clone(), reason));
                CloseDecision::Defer
            }
            fn on_error(&mut self, _: HostWindowId, error: &str) {
                panic!("{error}");
            }
        }
        use CloseDecision::{Allow, Cancel, Defer};

        let [keep, release, pending, unopened, first, second] = [2, 3, 4, 5, 6, 7].map(SurfaceId);
        let mut session = Driver::<App>::native_test_session(surface());
        for id in [keep, release, pending, unopened, first, second] {
            let lifecycle = if id == release {
                KeepLifecycle::Release
            } else {
                KeepLifecycle::Keep
            };
            assert!(session.add_tab(id, surface(), lifecycle));
        }
        let config = session.config.clone();
        let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        for id in [keep, release, DOCUMENT] {
            driver.native_test_command(events, HostCommand::Show(id));
            driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        }
        for surface in [first, second] {
            driver.native_test_command(
                events,
                HostCommand::OpenWindow {
                    surface,
                    config: config.clone(),
                },
            );
            let window = driver.session.window_for_surface(surface).unwrap();
            driver.native_test_event(events, window, WindowEvent::RedrawRequested);
        }
        let first_window = driver.session.window_for_surface(first).unwrap();
        let second_window = driver.session.window_for_surface(second).unwrap();
        driver.native_test_command(events, HostCommand::Show(pending));
        driver.native_test_event(events, first_window, WindowEvent::CloseRequested);
        driver.native_test_event(events, second_window, WindowEvent::CloseRequested);
        let first_plan = driver.app.0[0].0.clone();
        let second_plan = driver.app.0[1].0.clone();
        assert_eq!(first_plan.surfaces(), [first]);
        assert_eq!(second_plan.surfaces(), [second]);

        driver.native_test_command(events, HostCommand::Exit);
        assert_eq!(driver.app.0.len(), 3);
        let (exit_plan, reason) = driver.app.0[2].clone();
        assert_eq!(reason, CloseReason::SessionExit);
        assert_eq!(exit_plan.surfaces(), [DOCUMENT, keep, release, pending]);
        assert!(driver.session.deferred_close.is_empty());

        let resolve = |driver: &mut Driver<App>, plan, decision| {
            driver.handle_host_event(events, HostEvent::ResolveClose { plan, decision });
        };
        resolve(&mut driver, first_plan.clone(), Allow);
        resolve(&mut driver, first_plan, Defer);
        assert!(!driver.session.windows[&first_window].retiring);
        resolve(&mut driver, exit_plan.clone(), Cancel);
        assert!(driver.session.exit_pending.is_none());
        assert!(driver.session.windows[&first_window].retiring);
        assert!(!driver.session.surfaces.contains_key(&first));
        assert_eq!(
            driver.session.deferred_close.get(&second_window),
            Some(&second_plan)
        );

        // The imported cancellation terminates both approvals. A later close gets a fresh plan.
        driver.native_test_command(events, HostCommand::Exit);
        resolve(&mut driver, second_plan.clone(), Cancel);
        assert!(driver.session.exit_pending.is_none());
        assert!(driver.session.deferred_close.is_empty());
        resolve(&mut driver, exit_plan, Allow);
        resolve(&mut driver, second_plan.clone(), Allow);
        assert!(!driver.session.windows[&second_window].retiring);
        driver.native_test_event(events, second_window, WindowEvent::CloseRequested);
        let (new_plan, reason) = driver.app.0.last().cloned().unwrap();
        assert_eq!(reason, CloseReason::Window);
        assert_eq!(new_plan.window(), second_window);
        assert_ne!(new_plan, second_plan);
        resolve(&mut driver, new_plan, Allow);
        assert!(driver.session.windows[&second_window].retiring);
        assert!(!driver.session.exiting);
    }

    pub(in crate::session) fn native_modal_blocks_background_close(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        use fret_core::behaviors::{Layer, LayerKind};

        #[derive(Default)]
        struct App(Vec<(HostWindowId, CloseReason)>);
        impl HostApp for App {
            fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
                self.0.push((plan.window(), reason));
                CloseDecision::Defer
            }

            fn on_error(&mut self, window: HostWindowId, error: &str) {
                panic!("{window:?}: {error}");
            }
        }

        let mut session = Driver::<App>::native_test_session(surface());
        assert!(session.add_tab(FLOATING, surface(), KeepLifecycle::Keep));
        let config = session.config.clone();
        let mut driver = Driver::open_native_test_window(session, App::default(), events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        driver.native_test_command(
            events,
            HostCommand::OpenWindow {
                surface: FLOATING,
                config,
            },
        );
        let foreground = driver.session.window_for_surface(FLOATING).unwrap();
        driver.native_test_event(events, foreground, WindowEvent::RedrawRequested);
        let ui = &mut driver.session.surfaces.get_mut(&FLOATING).unwrap().0;
        let modal = ui.tree.spawn(NodeKind::Box, NodeStyle::default());
        ui.tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                ui.root,
                Layer::new(modal, LayerKind::Modal),
            ))
            .unwrap();

        driver.native_test_event(events, PRIMARY, WindowEvent::CloseRequested);
        assert!(driver.app.0.is_empty());
        assert!(driver.session.exit_pending.is_none());
        assert!(!driver.session.exiting && !driver.session.windows[&PRIMARY].retiring);

        driver.native_test_command(events, HostCommand::Exit);
        assert_eq!(
            driver.app.0,
            [
                (PRIMARY, CloseReason::SessionExit),
                (foreground, CloseReason::SessionExit),
            ]
        );
        assert!(driver.session.exit_pending.is_some());
    }

    pub(in crate::session) fn native_close_approval(
        events: &dyn ActiveEventLoop,
        proxy: &crate::session::HostEventProxy,
    ) {
        struct App {
            pane_decision: CloseDecision,
            plans: Vec<(ClosePlan, CloseReason)>,
            destroyed: Vec<SurfaceId>,
            documents: Vec<Option<ActiveDocumentPane>>,
        }
        impl HostApp for App {
            fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
                self.plans.push((plan.clone(), reason));
                match reason {
                    CloseReason::Window => self.pane_decision,
                    CloseReason::SessionExit => CloseDecision::Defer,
                }
            }

            fn surface_role(&self, id: SurfaceId) -> SurfaceRole {
                if id == DOCUMENT {
                    SurfaceRole::Document
                } else {
                    SurfaceRole::Utility
                }
            }

            fn on_surface_destroyed(&mut self, id: SurfaceId, _: &mut HostedSurface) {
                self.destroyed.push(id);
            }

            fn active_document_context(&mut self, document: Option<ActiveDocumentPane>) {
                self.documents.push(document);
            }

            fn on_error(&mut self, window: HostWindowId, error: &str) {
                panic!("{window:?}: {error}");
            }
        }

        let mut session = Driver::<App>::native_test_session(surface());
        layout(&mut session);
        let app = App {
            pane_decision: CloseDecision::Cancel,
            plans: Vec::new(),
            destroyed: Vec::new(),
            documents: Vec::new(),
        };
        let mut driver = Driver::open_native_test_window(session, app, events, proxy);
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        driver.native_test_event(events, PRIMARY, WindowEvent::Focused(true));
        let pane = driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .placement(DOCUMENT)
            .unwrap();
        driver.native_test_move(
            events,
            [pane.layout_bounds().x + 20.0, pane.layout_bounds().y + 20.0],
        );
        driver.native_test_button(events, winit::event::ElementState::Pressed);
        driver.native_test_button(events, winit::event::ElementState::Released);
        let document = Some(ActiveDocumentPane {
            window: PRIMARY,
            surface: DOCUMENT,
        });
        assert_eq!(driver.session.active_document_context(), document);

        driver.native_test_command(events, HostCommand::CloseTab(DOCUMENT));
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        assert_eq!(driver.app.plans.len(), 1);
        assert_eq!(driver.app.plans[0].1, CloseReason::Window);
        assert_eq!(driver.app.plans[0].0.surfaces(), [DOCUMENT]);
        assert!(driver.app.destroyed.is_empty());
        assert!(
            driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .placement(DOCUMENT)
                .is_some()
        );
        assert_eq!(driver.session.active_document_context(), document);

        driver.app.pane_decision = CloseDecision::Defer;
        driver.native_test_command(events, HostCommand::CloseTab(DOCUMENT));
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        assert_eq!(driver.app.plans.len(), 2);
        let (pane_plan, reason) = driver.app.plans[1].clone();
        assert_eq!(reason, CloseReason::Window);
        assert_eq!(pane_plan.surfaces(), [DOCUMENT]);
        assert!(
            driver
                .session
                .dock
                .as_ref()
                .unwrap()
                .placement(DOCUMENT)
                .is_some()
        );

        driver.native_test_event(events, PRIMARY, WindowEvent::CloseRequested);
        assert_eq!(driver.app.plans.len(), 3);
        let (exit_plan, reason) = driver.app.plans[2].clone();
        assert_eq!(reason, CloseReason::SessionExit);
        assert_eq!(exit_plan.surfaces(), [DOCUMENT, INACTIVE, FLOATING]);
        driver.handle_host_event(
            events,
            HostEvent::ResolveClose {
                plan: pane_plan,
                decision: CloseDecision::Allow,
            },
        );
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        assert!(driver.app.destroyed.is_empty());
        assert_eq!(driver.session.active_document_context(), document);

        driver.handle_host_event(
            events,
            HostEvent::ResolveClose {
                plan: exit_plan,
                decision: CloseDecision::Cancel,
            },
        );
        assert!(driver.app.destroyed.is_empty());
        driver.native_test_event(events, PRIMARY, WindowEvent::RedrawRequested);
        assert_eq!(driver.app.plans.len(), 3);
        assert_eq!(driver.app.destroyed, [DOCUMENT]);
        assert_eq!(driver.app.documents, [document, None]);
        assert_eq!(driver.session.active_document_context(), None);
        assert!(driver.session.surfaces.contains_key(&INACTIVE));
        assert!(driver.session.surfaces.contains_key(&FLOATING));
        assert!(!driver.session.windows[&PRIMARY].retiring);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_menu_proxy_wakes_during_tracking_never_reenter_the_handler() {
    use fret_platform_macos::MacOsPopup;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };
    use winit::event_loop::{EventLoopProxy, EventLoopProxyProvider};
    #[derive(Default, Debug)]
    struct Signals(AtomicUsize);
    impl EventLoopProxyProvider for Signals {
        fn wake_up(&self) {
            self.0.fetch_add(1, Relaxed);
        }
    }
    struct App {
        bridge: crate::services::NativeMenuBridge,
        proxy: EventLoopProxy,
        dismissed: usize,
    }
    impl HostApp for App {
        fn on_native_menu(&mut self, id: SurfaceId, _: &mut HostedSurface) {
            assert_eq!(id, INACTIVE);
            assert!(MacOsPopup::tracking_deferred());
            self.proxy.wake_up(); // Another proxy signal while the driver is borrowed.
            assert!(self.bridge.poll_selections().is_empty());
            self.dismissed += usize::from(self.bridge.take_context_dismissed());
        }
    }
    let signals = Arc::new(Signals::default());
    let proxy = EventLoopProxy::new(signals.clone());
    let mut host = HostSession::new_with_fonts(
        Default::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    );
    layout(&mut host);
    let (bridge, track) = host
        .macos_menus
        .get_or_insert_default()
        .test_popup(INACTIVE);
    let mut driver = Driver::new(
        host,
        App {
            bridge,
            proxy: proxy.clone(),
            dismissed: 0,
        },
    );

    {
        let _scope = MacOsPopup::defer_tracking();
        driver.session.macos_menus.as_ref().unwrap().schedule();
        proxy.wake_up();
        assert!(driver.app.bridge.has_active_context_menu());
    }
    // A nested tracking loop can dispatch a proxy turn before the menu closes.
    // A signal posted by the handler itself must wait for a separate turn.
    let turn = |driver: &mut Driver<App>, expected| {
        assert_eq!(signals.0.swap(0, Relaxed), expected);
        assert!(!MacOsPopup::tracking_deferred());
        driver.proxy_wake_up(&NoWindows);
        assert!(!MacOsPopup::tracking_deferred());
    };
    track(&mut || {
        proxy.wake_up();
        turn(&mut driver, 2);
        assert!(driver.app.bridge.has_active_context_menu());
        assert_eq!(driver.app.dismissed, 0);
    });
    proxy.wake_up();
    turn(&mut driver, 1);
    turn(&mut driver, 1);
    assert_eq!(signals.0.load(Relaxed), 0);
    assert_eq!(driver.app.dismissed, 1);
    assert!(!driver.app.bridge.has_active_context_menu());
}

#[cfg(all(target_os = "macos", panic = "abort", feature = "native-ime-replay"))]
#[test]
#[ignore = "requires WindowServer and the main-thread test harness"]
fn macos_menu_dispatches_hidden_actions_and_routes_quit_through_the_live_exit_vote() {
    use crate::services::{MacOsMenus, NativeMenuBridge};
    #[derive(Default)]
    struct App {
        menu: NativeMenuBridge,
        actions: Vec<SurfaceId>,
        vetoes: usize,
    }
    impl HostApp for App {
        fn on_native_menu(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
            assert_eq!(id, INACTIVE);
            for action in self.menu.poll_activations() {
                ui.tree.emit_trigger(
                    ui.root,
                    action,
                    None,
                    fret_core::ChangeSource::Mouse,
                    fret_core::SeatId::PRIMARY,
                );
            }
        }
        fn unhandled_action(&mut self, id: SurfaceId, _: fret_core::UiAction) {
            self.actions.push(id);
        }
        fn on_close(&mut self, plan: &ClosePlan, reason: CloseReason) -> CloseDecision {
            assert_eq!(reason, CloseReason::SessionExit);
            assert!(plan.surfaces().contains(&INACTIVE));
            self.vetoes += 1;
            CloseDecision::Cancel
        }
    }
    let events = winit::platform::macos::EventLoop::new(&Default::default()).unwrap();
    let target = events.window_target();
    let (proxy, _receiver) = crate::session::HostEventProxy::channel(target.create_proxy());
    let mut session = Driver::<App>::native_test_session(surface());
    layout(&mut session);
    let mut driver = Driver::open_native_test_window(session, App::default(), target, &proxy);
    driver.app.menu = driver
        .session
        .macos_menus
        .get_or_insert_default()
        .queue_test_bar(INACTIVE);
    driver.proxy_wake_up(target);
    assert_eq!(driver.app.actions, [INACTIVE]);
    assert_ne!(driver.session.windows[&PRIMARY].active, Some(INACTIVE));
    driver.session.macos_menus = Some(MacOsMenus::with_queued_quit());
    driver.proxy_wake_up(target);
    assert_eq!(driver.app.vetoes, 1);
    assert!(!driver.session.exiting && driver.session.exit_pending.is_none());
    assert!(driver.session.surface(INACTIVE).is_some());
}
