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

fn surface() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn layout(session: &mut HostSession) {
    for pane in [INACTIVE, FLOATING] {
        assert!(session.add_tab(pane, surface(), KeepLifecycle::Keep));
    }
    session
        .set_dockspace(
            DockLayout::new([DockSurface::new(
                DockSurfaceId::new(1),
                DockRoot::new(
                    RootId::new(1),
                    DockNode::tabs([ItemId::new(DOCUMENT.0), ItemId::new(INACTIVE.0)]),
                ),
            )
            .with_floating(FloatingSpec::new(
                FloatingId::new(1),
                DockRoot::new(RootId::new(2), DockNode::pane(ItemId::new(FLOATING.0))),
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

#[cfg(feature = "backend-cpu")]
impl Driver<()> {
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
            .open_layer(ui.root, Layer::new(modal, LayerKind::Modal))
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
        let pane = driver
            .session
            .dock
            .as_ref()
            .unwrap()
            .placement(DOCUMENT)
            .unwrap();
        driver.native_test_move(
            events,
            [pane.layout_bounds.x + 20.0, pane.layout_bounds.y + 20.0],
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
