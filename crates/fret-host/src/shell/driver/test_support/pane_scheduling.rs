use super::*;
use crate::session::{
    HostEnvironment, PaneScheduling, PaneWakeReason, SurfaceCoordinates, window::pane_frame_input,
};
use dockspace::ItemId;
use fret_core::{NodeKind, NodeStyle, UiTree, behaviors::KeepLifecycle};
use fret_data::SharedReadStore;
use fret_dockspace::PanePlacement;
use fret_render::{Color, Rect};

#[derive(Default)]
struct App {
    calls: usize,
    continuous: bool,
    pending: bool,
}

impl HostApp for App {
    fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
        PaneScheduling::OnDirty
    }

    fn pane_has_pending_work(&self, _: SurfaceId) -> bool {
        self.pending
    }
}

fn surface() -> HostedSurface {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.background = Color::WHITE),
    );
    HostedSurface::new(tree, Default::default(), Default::default(), root)
}

fn session() -> HostSession {
    HostSession::new_with_fonts(
        Default::default(),
        surface(),
        crate::FontPolicy::BundledOnly,
    )
}

fn redraw(host: &mut HostSession, id: SurfaceId, app: &mut App, width: f32) -> u64 {
    let ui = &mut host.surfaces.get_mut(&id).unwrap().0;
    let coords = SurfaceCoordinates::new([800, 100], 1., 1.);
    let mapping = coords.mapping();
    let bounds = Rect::new((id.0 - 1) as f32 * 100., 0., width, 100.);
    let pane = PanePlacement {
        surface: crate::session::docking::DOCK_SURFACE,
        item: ItemId::try_new(id.0).unwrap(),
        layout_bounds: bounds,
        clip: bounds,
    };
    let mut input = pane_frame_input(pane, ui, 0., mapping);
    HostEnvironment::default().sync(id, ui, app, &mut input, coords);
    let frame = PaneFrame {
        surface: id,
        pane,
        input,
        mapping,
        now: Instant::now(),
        #[cfg(feature = "backend-cpu")]
        track_damage: true,
    };
    let calls = app.calls;
    let output = frame
        .redraw(
            ui,
            app,
            &mut host.text,
            &mut RedrawActions {
                profiler: &mut host.profiler,
                services: (&mut host.clipboard).into(),
                commands: &mut Vec::new(),
            },
            |app, id, _, _, _| {
                app.calls += 1;
                let redraw = if app.continuous && id == SurfaceId::ROOT {
                    RedrawPolicy::Continuous
                } else {
                    RedrawPolicy::OnDemand
                };
                Ok(FrameRequests::new(redraw, Vec::new()))
            },
        )
        .unwrap();
    if calls == app.calls {
        assert!(!output.next && output.siblings.is_empty());
        #[cfg(feature = "backend-cpu")]
        assert!(output.damage.is_empty());
    }
    let mut list = DrawList::new();
    list.set_font_scope(ui.list.font_scope());
    compose_pane(&mut list, &ui.list, pane, |slot| slot).unwrap();
    assert!(!list.commands().is_empty());
    list.fingerprint()
}

#[test]
fn viewport_reuses_seven_idle_panes_and_publications_target_only_subscribers() {
    let mut host = session();
    let publisher = SharedReadStore::new();
    host.set_shared_store(Some(&publisher));
    for id in 2..=8 {
        assert!(host.add_tab(SurfaceId(id), surface(), KeepLifecycle::Keep));
    }
    let reader = SurfaceId(2);
    let key = host.surface_mut(reader).unwrap().store.path("selection");
    let local = host.surface_mut(SurfaceId(3)).unwrap().store.path("other");
    let mut app = App {
        continuous: true,
        ..Default::default()
    };
    let ids = (1..=8).map(SurfaceId);
    let initial: Vec<_> = ids
        .clone()
        .map(|id| {
            let result = redraw(&mut host, id, &mut app, 100.);
            let stats = host.reset_pane_wake_stats(id).unwrap();
            assert_eq!(stats.wake_reason(), Some(PaneWakeReason::InitialMount));
            assert!(stats.rebuilt_slots() > 0);
            result
        })
        .collect();
    for _ in 0..60 {
        for (id, &expected) in ids.clone().zip(&initial) {
            assert_eq!(redraw(&mut host, id, &mut app, 100.), expected);
        }
    }
    assert_eq!(app.calls, 68);
    for id in ids.clone().skip(1) {
        let stats = host.pane_wake_stats(id).unwrap();
        assert_eq!(stats.wake_count(), 0);
        assert_eq!(stats.rebuilt_slots(), 0);
        assert_eq!(stats.skipped_frames(), 60);
    }
    assert!(publisher.set("selection", 42_i64.into()));
    assert!(publisher.set("selection", 43_i64.into()));
    for id in ids.clone() {
        redraw(&mut host, id, &mut app, 100.);
    }
    assert_eq!(
        host.pane_wake_stats(reader).unwrap().wake_reason(),
        Some(PaneWakeReason::SharedFallback { key })
    );
    assert_eq!(
        host.surface(reader).unwrap().store.get(key),
        Some(&43_i64.into())
    );
    assert_eq!(app.calls, 70);
    let writer = SurfaceId(3);
    assert!(
        host.surface_mut(writer)
            .unwrap()
            .store
            .set(local, 8_i64.into())
    );
    redraw(&mut host, writer, &mut app, 100.);
    assert_eq!(
        host.pane_wake_stats(writer).unwrap().wake_reason(),
        Some(PaneWakeReason::StoreWrite { key: local })
    );
    assert!(publisher.set("other", 11_i64.into()));
    redraw(&mut host, writer, &mut app, 100.);
    assert_eq!(host.pane_wake_stats(writer).unwrap().wake_count(), 1);
}

#[test]
fn explicit_sibling_input_geometry_and_one_shot_requests_reenter_the_frame() {
    let mut host = session();
    let id = SurfaceId::ROOT;
    let mut app = App::default();
    redraw(&mut host, id, &mut app, 100.);
    host.surface_mut(id).unwrap().pane.redraw();
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::ExplicitRedraw)
    );
    host.surface_mut(id).unwrap().pane.sibling();
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::SiblingRedraw)
    );
    host.surface_mut(id).unwrap().pane.input();
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::Input)
    );
    redraw(&mut host, id, &mut app, 90.);
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::GeometryOrEnvironment)
    );
    let ui = host.surface_mut(id).unwrap();
    ui.tree.request_anim_frame(ui.root);
    redraw(&mut host, id, &mut app, 90.);
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::AnimationOrTimer)
    );
    app.pending = true;
    redraw(&mut host, id, &mut app, 90.);
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::PendingWork)
    );
    assert_eq!(app.calls, 7);
    assert_eq!(().pane_scheduling(id), PaneScheduling::AlwaysBeforeFrame);
}
