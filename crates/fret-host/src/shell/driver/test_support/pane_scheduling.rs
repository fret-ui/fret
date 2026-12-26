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
    ui.commit_pane(output.commit);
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

#[test]
fn failed_pane_b_and_aborted_window_commit_preserve_pane_a_dirty_flags_and_siblings() {
    use dockspace::{Axis, DockLayout, DockNode};

    const PANE_A: SurfaceId = SurfaceId::ROOT;
    const PANE_B: SurfaceId = SurfaceId(2);
    const PANE_C: SurfaceId = SurfaceId(3);

    let mut host = session();
    assert!(host.add_tab(PANE_B, surface(), KeepLifecycle::Keep));
    assert!(host.add_tab(PANE_C, surface(), KeepLifecycle::Keep));
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [PANE_A, PANE_B, PANE_C].map(|id| DockNode::pane(ItemId::try_new(id.0).unwrap())),
        )
        .unwrap(),
    );
    host.set_dockspace(layout).unwrap();

    let coords = SurfaceCoordinates::new([900, 300], 1., 1.);
    let mut app = App::default();
    host.step_dock_frame(&mut app, coords).unwrap();
    for id in [PANE_A, PANE_B, PANE_C] {
        host.reset_pane_wake_stats(id).unwrap();
    }

    // Mark pane A with explicit redraw and pane B with explicit redraw; pane A emits a sibling
    // request for pane C, then pane B fails with a recoverable HostError.
    host.surface_mut(PANE_A).unwrap().pane.redraw();
    host.surface_mut(PANE_B).unwrap().pane.redraw();
    let now = Instant::now();
    let mut ran_on_failed_frame = Vec::new();
    let err = host.step_dock_frame_inner(&mut app, coords, now, 0., |_, id, _, _, _| {
        ran_on_failed_frame.push(id);
        if id == PANE_A {
            Ok(FrameRequests::new(RedrawPolicy::OnDemand, vec![PANE_C]))
        } else if id == PANE_B {
            Err(HostError::Dock)
        } else {
            Ok(FrameRequests::default())
        }
    });
    assert!(err.is_err());
    assert_eq!(ran_on_failed_frame, vec![PANE_A, PANE_B]);
    // Because the window frame failed to commit, stats were not falsely recorded yet.
    assert_eq!(host.pane_wake_stats(PANE_A).unwrap().wake_count(), 0);
    assert_eq!(host.pane_wake_stats(PANE_C).unwrap().wake_count(), 0);

    // On the next successful frame, pane A MUST re-run (explicit flag + uncommitted preserved),
    // pane B MUST re-run, AND pane C MUST wake from the retained undelivered sibling request!
    let mut ran_on_recovery = Vec::new();
    host.step_dock_frame_inner(&mut app, coords, now, 0., |_, id, _, _, _| {
        ran_on_recovery.push(id);
        Ok(FrameRequests::default())
    })
    .unwrap();
    assert_eq!(ran_on_recovery, vec![PANE_A, PANE_B, PANE_C]);
    assert_eq!(
        host.pane_wake_stats(PANE_A).unwrap().wake_reason(),
        Some(PaneWakeReason::ExplicitRedraw)
    );
    assert_eq!(
        host.pane_wake_stats(PANE_C).unwrap().wake_reason(),
        Some(PaneWakeReason::SiblingRedraw)
    );

    // Next clean frame must reuse all 3 panes.
    let mut ran_on_idle = Vec::new();
    host.step_dock_frame_inner(&mut app, coords, now, 0., |_, id, _, _, _| {
        ran_on_idle.push(id);
        Ok(FrameRequests::default())
    })
    .unwrap();
    assert!(ran_on_idle.is_empty());
}

#[test]
fn material_registry_retirement_wakes_on_dirty_pane_and_removes_retired_material() {
    use fret_data::runtime::{
        BundleMaterialBinding, BundleMountOptions, FretBundle, MountedBundle,
    };
    use fret_render::{DrawCmd, MaterialId};

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() { frame &surface(w: 40px, h: 40px) @material("effect") }
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), fret_data::DataStore::new());
    let effect = store.path("host.effect");
    let material = BundleMaterialBinding::new("effect", effect, &[]).unwrap();
    let layout = material.layout().clone();
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_materials(&[material]),
        )
        .unwrap();
    let root = mount.root();
    let material_id = MaterialId(7);
    let generation = store
        .material_registry_mut()
        .register(material_id, layout)
        .unwrap();
    assert!(
        store
            .set_registered_material(effect, material_id, generation)
            .unwrap()
    );
    let mut host = HostSession::new_with_fonts(
        Default::default(),
        HostedSurface::new(tree, store, Default::default(), root),
        crate::FontPolicy::BundledOnly,
    );
    host.set_dockspace(dockspace::DockLayout::single(dockspace::DockNode::pane(
        ItemId::try_new(SurfaceId::ROOT.0).unwrap(),
    )))
    .unwrap();

    struct MaterialApp {
        mount: MountedBundle,
    }
    impl HostApp for MaterialApp {
        fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
            PaneScheduling::OnDirty
        }
        fn frame_mount_group(
            &mut self,
            _: SurfaceId,
        ) -> (
            impl Iterator<Item = &mut fret_data::patch::MountedBlueprint>,
            impl Iterator<Item = &mut MountedBundle>,
        ) {
            (std::iter::empty(), std::iter::once(&mut self.mount))
        }
    }

    let id = SurfaceId::ROOT;
    let coords = SurfaceCoordinates::new([400, 200], 1., 1.);
    let mut app = MaterialApp { mount };
    host.step_dock_frame(&mut app, coords).unwrap();
    assert!(host.surface(id).unwrap().list.commands().iter().any(
        |cmd| matches!(cmd, DrawCmd::CustomMaterial { material, .. } if *material == material_id)
    ));
    host.reset_pane_wake_stats(id).unwrap();

    // Idle frame reuses cached draw list.
    host.step_dock_frame(&mut app, coords).unwrap();
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 0);
    assert_eq!(host.pane_wake_stats(id).unwrap().skipped_frames(), 1);

    // Retiring the material bumps only MaterialRegistry::revision, yet MUST wake the OnDirty
    // pane and re-extract its DrawList without the retired material.
    assert!(
        host.surface_mut(id)
            .unwrap()
            .store
            .material_registry_mut()
            .retire(material_id, generation)
    );
    host.step_dock_frame(&mut app, coords).unwrap();
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 1);
    assert!(
        !host
            .surface(id)
            .unwrap()
            .list
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::CustomMaterial { .. }))
    );

    // Subsequent frame settles back to idle reuse.
    host.step_dock_frame(&mut app, coords).unwrap();
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 1);
    assert_eq!(host.pane_wake_stats(id).unwrap().skipped_frames(), 2);
}

#[test]
fn localizer_and_computed_on_null_wake_on_dirty_pane_then_settle() {
    use fret_core::layout::Direction;
    use fret_data::{
        expr::CompiledExpr,
        i18n::{L10nRequest, Localizer},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    struct TestLocalizer(Arc<AtomicU64>);
    impl Localizer for TestLocalizer {
        fn revision(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
        fn locale(&self) -> &str {
            "en-US"
        }
        fn direction(&self) -> Direction {
            Direction::Ltr
        }
        fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
            out.push_str(req.key);
            true
        }
    }

    let mut host = session();
    let id = SurfaceId::ROOT;
    let (src, derived) = {
        let ui = host.surface_mut(id).unwrap();
        let src = ui.store.path("src");
        let derived = ui.store.path("derived");
        assert!(ui.store.set(src, 123_i64.into()));
        (src, derived)
    };
    let mut app = App::default();
    redraw(&mut host, id, &mut app, 100.);
    host.reset_pane_wake_stats(id).unwrap();

    // 1. Installing a localizer wakes OnDirty, then settles.
    let rev = Arc::new(AtomicU64::new(1));
    host.surface_mut(id)
        .unwrap()
        .store
        .set_localizer(Some(Box::new(TestLocalizer(Arc::clone(&rev)))));
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 1);
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 1);
    assert_eq!(host.pane_wake_stats(id).unwrap().skipped_frames(), 1);

    // 2. Bumping the installed localizer's revision wakes OnDirty, then settles.
    rev.store(2, Ordering::Relaxed);
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 2);
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 2);

    // 3. replace_computed on a Null path with CompiledExpr::Direct wakes OnDirty and settles value.
    host.surface_mut(id)
        .unwrap()
        .store
        .replace_computed([(derived, Some(CompiledExpr::Direct(src)))])
        .unwrap();
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 3);
    assert_eq!(
        host.surface(id).unwrap().store.get(derived),
        Some(&123_i64.into())
    );
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(host.pane_wake_stats(id).unwrap().wake_count(), 3);
}

#[test]
fn focused_text_input_pane_stays_idle_between_caret_blinks_and_wakes_on_blink_deadline() {
    use dockspace::{Axis, DockLayout, DockNode};
    use fret_core::{FocusMode, SeatId, text::TextEditConfig};

    const VIEWPORT: SurfaceId = SurfaceId::ROOT;
    const EDITOR: SurfaceId = SurfaceId(2);

    struct EditorApp;
    impl HostApp for EditorApp {
        fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
            PaneScheduling::OnDirty
        }
        fn sim_clock_active(&self, id: SurfaceId) -> bool {
            id == VIEWPORT
        }
    }

    let mut editor = surface();
    let input = editor
        .tree
        .spawn_child(
            editor.root,
            NodeKind::Text("hello".into()),
            NodeStyle::default().with(|style| {
                style.focus_mode = FocusMode::All;
                style.width = fret_core::layout::Length::Px(120.);
                style.height = fret_core::layout::Length::Px(24.);
            }),
        )
        .unwrap();
    editor.tree.set_text_input(
        input,
        Some(TextEditConfig::default().with(|config| {
            config.caret_blink_interval_ms = Some(500);
        })),
    );
    assert!(
        editor
            .tree
            .set_focus_for_seat(editor.root, SeatId::PRIMARY, input)
    );

    let mut host = session();
    assert!(host.add_tab(EDITOR, editor, KeepLifecycle::Keep));
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [VIEWPORT, EDITOR].map(|id| DockNode::pane(ItemId::try_new(id.0).unwrap())),
        )
        .unwrap(),
    );
    host.set_dockspace(layout).unwrap();

    let coords = SurfaceCoordinates::new([800, 300], 1., 1.);
    let mut app = EditorApp;
    host.step_dock_frame_with_dt(&mut app, coords, 0.).unwrap();
    // Confirm the text input actually has an active future caret blink deadline.
    let half_period = host
        .surface(EDITOR)
        .unwrap()
        .tree
        .caret_redraw_after(host.surface(EDITOR).unwrap().root)
        .expect("focused text input should report a future blink deadline");
    assert!(half_period > 0.1);

    host.reset_pane_wake_stats(VIEWPORT).unwrap();
    host.reset_pane_wake_stats(EDITOR).unwrap();

    // Advance 5 frames at 1/60s (~83ms < half_period) while VIEWPORT redraws every frame.
    let frame_dt = (half_period * 0.1).min(1.0 / 60.0);
    for _ in 0..5 {
        host.step_dock_frame_with_dt(&mut app, coords, frame_dt)
            .unwrap();
    }
    assert_eq!(host.pane_wake_stats(VIEWPORT).unwrap().wake_count(), 5);
    let idle_stats = host.pane_wake_stats(EDITOR).unwrap();
    assert_eq!(idle_stats.wake_count(), 0);
    assert_eq!(idle_stats.skipped_frames(), 5);

    // Advance past the caret blink deadline: EDITOR MUST wake once to flip caret visibility.
    host.step_dock_frame_with_dt(&mut app, coords, half_period)
        .unwrap();
    let woken = host.pane_wake_stats(EDITOR).unwrap();
    assert_eq!(woken.wake_count(), 1);

    // Next short frame before the following blink stays idle again.
    host.step_dock_frame_with_dt(&mut app, coords, frame_dt)
        .unwrap();
    assert_eq!(host.pane_wake_stats(EDITOR).unwrap().wake_count(), 1);
    assert_eq!(host.pane_wake_stats(EDITOR).unwrap().skipped_frames(), 6);
}

#[test]
fn wake_attribution_handles_secret_transition_mixed_fallback_and_mount_feedback() {
    use fret_data::{PathPrivacy, parse_blueprint};

    // Case (a) & (b): Secret transition never misattributes later paths, and receiving shared
    // fallback key B while before_frame mutates local key A reports SharedFallback(B).
    let mut host = session();
    let publisher = SharedReadStore::new();
    host.set_shared_store(Some(&publisher));
    let id = SurfaceId::ROOT;
    let (secret_path, local_a, shared_b) = {
        let ui = host.surface_mut(id).unwrap();
        let s = ui.store.path("a_secret");
        let a = ui.store.path("b_local_a");
        let b = ui.store.path("c_shared_b");
        assert!(ui.store.set(s, 1_i64.into()));
        assert!(ui.store.set(a, 10_i64.into()));
        (s, a, b)
    };
    let mut app = App::default();
    redraw(&mut host, id, &mut app, 100.);
    host.reset_pane_wake_stats(id).unwrap();

    // (a) Mark earlier path Secret: must not leak secret_path and must not misattribute local_a.
    assert!(
        host.surface_mut(id)
            .unwrap()
            .store
            .set_privacy(secret_path, PathPrivacy::Secret)
    );
    redraw(&mut host, id, &mut app, 100.);
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::PendingWork)
    );

    // (b) Publish shared key B, and during before_frame mutate local key A.
    assert!(publisher.set("c_shared_b", 99_i64.into()));
    {
        let ui = &mut host.surfaces.get_mut(&id).unwrap().0;
        let coords = SurfaceCoordinates::new([800, 100], 1., 1.);
        let mapping = coords.mapping();
        let bounds = Rect::new(0., 0., 100., 100.);
        let pane = PanePlacement {
            surface: crate::session::docking::DOCK_SURFACE,
            item: ItemId::try_new(id.0).unwrap(),
            layout_bounds: bounds,
            clip: bounds,
        };
        let mut input = pane_frame_input(pane, ui, 0., mapping);
        HostEnvironment::default().sync(id, ui, &mut app, &mut input, coords);
        let output = PaneFrame {
            surface: id,
            pane,
            input,
            mapping,
            now: Instant::now(),
            #[cfg(feature = "backend-cpu")]
            track_damage: true,
        }
        .redraw(
            ui,
            &mut app,
            &mut host.text,
            &mut RedrawActions {
                profiler: &mut host.profiler,
                services: (&mut host.clipboard).into(),
                commands: &mut Vec::new(),
            },
            |_, _, ui, _, _| {
                assert!(ui.store.set(local_a, 20_i64.into()));
                Ok(FrameRequests::default())
            },
        )
        .unwrap();
        ui.commit_pane(output.commit);
    }
    assert_eq!(
        host.pane_wake_stats(id).unwrap().wake_reason(),
        Some(PaneWakeReason::SharedFallback { key: shared_b })
    );

    // (c) Mount container feedback wakes OnDirty as PendingWork, never AlwaysBeforeFrame.
    let source = r##"@fret(1)
export component Main() {
    col &outer(w: 240px, h: 120px) @container(axis: .inline) {
        frame &leaf(w: 20px, h: 20px, bg: #000) {
            when container.w >= 100px { bg: #fff }
        }
    }
}
"##;
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let root = mount.root();
    let mut mount_host = HostSession::new_with_fonts(
        Default::default(),
        HostedSurface::new(tree, store, Default::default(), root),
        crate::FontPolicy::BundledOnly,
    );
    struct MountedApp {
        mount: fret_data::patch::MountedBlueprint,
        expose_mount: bool,
    }
    impl HostApp for MountedApp {
        fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
            PaneScheduling::OnDirty
        }
        fn frame_mounts(
            &mut self,
            _: SurfaceId,
        ) -> impl Iterator<Item = &mut fret_data::patch::MountedBlueprint> {
            self.expose_mount.then_some(&mut self.mount).into_iter()
        }
    }
    let mut mounted_app = MountedApp {
        mount,
        expose_mount: false,
    };
    let coords = SurfaceCoordinates::new([400, 200], 1., 1.);
    mount_host
        .set_dockspace(dockspace::DockLayout::single(dockspace::DockNode::pane(
            ItemId::try_new(SurfaceId::ROOT.0).unwrap(),
        )))
        .unwrap();
    // Initial frame settles layout (outer width 240 >= 100) without flushing the mount yet.
    mount_host
        .step_dock_frame(&mut mounted_app, coords)
        .unwrap();
    mount_host.reset_pane_wake_stats(SurfaceId::ROOT).unwrap();
    {
        let ui = mount_host.surface(SurfaceId::ROOT).unwrap();
        assert!(
            mounted_app
                .mount
                .has_pending_container_feedback(&ui.tree, ui.root),
            "container feedback should be pending before the mount flushes"
        );
    }
    // Expose the mount so ONLY `has_mount_feedback` wakes the otherwise clean OnDirty pane.
    mounted_app.expose_mount = true;
    mount_host
        .step_dock_frame(&mut mounted_app, coords)
        .unwrap();
    let stats = mount_host.pane_wake_stats(SurfaceId::ROOT).unwrap();
    assert_eq!(stats.wake_count(), 1);
    assert_eq!(stats.wake_reason(), Some(PaneWakeReason::PendingWork));
}

#[test]
fn dock_tab_re_reveal_a_b_a_snaps_hidden_data_changes_with_headless_parity() {
    use fret_core::PseudoState;
    use fret_data::parse_blueprint;

    const TAB_A: SurfaceId = SurfaceId::ROOT;
    const TAB_B: SurfaceId = SurfaceId(2);

    let source = r##"@fret(1)
extern readonly tone: String = "pane.tone"
tokens PaneTokens { bg: Color = #f8f8fc }
theme dark for PaneTokens { bg = #101018 }
skin CardSkin {
    bg: $PaneTokens.bg
    @transition(prop: .bg, duration: 200ms, curve: .linear)
    when .hover { bg: #3b82f6 }
}
export component Main() {
    col @theme(apply: tone == "dark" ? dark : null) {
        frame &card(skin: CardSkin, w: 120px, h: 60px)
    }
}
"##;
    let module = parse_blueprint(source).unwrap().compile(&[]).unwrap();

    let mut tree_a = UiTree::new();
    let mut store_a = fret_data::DataStore::new();
    let tone_a = store_a.path("pane.tone");
    assert!(store_a.set(tone_a, "light".into()));
    let mount_a = module
        .mount(
            &mut tree_a,
            &mut store_a,
            "Main",
            fret_data::patch::MountOptions::default(),
        )
        .unwrap();
    let root_a = mount_a.root();
    let card_a = mount_a.named_node("card").unwrap();
    let ui_a = HostedSurface::new(tree_a, store_a, Default::default(), root_a);

    let mut host =
        HostSession::new_with_fonts(Default::default(), ui_a, crate::FontPolicy::BundledOnly);
    assert!(host.add_tab(TAB_B, surface(), KeepLifecycle::Keep));
    let item_a = ItemId::try_new(TAB_A.0).unwrap();
    let item_b = ItemId::try_new(TAB_B.0).unwrap();
    let layout = dockspace::DockLayout::single(dockspace::DockNode::tabs([item_a, item_b]));
    host.set_dockspace(layout).unwrap();

    struct DockParityApp {
        mount_a: fret_data::patch::MountedBlueprint,
        shared_tone: &'static str,
        prepared: Vec<SurfaceId>,
    }
    impl HostApp for DockParityApp {
        fn pane_scheduling(&self, _: SurfaceId) -> PaneScheduling {
            PaneScheduling::OnDirty
        }
        fn frame_mounts(
            &mut self,
            surface: SurfaceId,
        ) -> impl Iterator<Item = &mut fret_data::patch::MountedBlueprint> {
            (surface == TAB_A).then_some(&mut self.mount_a).into_iter()
        }
        fn prepare_surface(&mut self, surface: SurfaceId, ui: &mut HostedSurface) {
            self.prepared.push(surface);
            if surface == TAB_A {
                let path = ui.store.path("pane.tone");
                let _ = ui.store.set(path, self.shared_tone.into());
            }
        }
    }

    let mut app = DockParityApp {
        mount_a,
        shared_tone: "light",
        prepared: Vec::new(),
    };
    let coords = SurfaceCoordinates::new([600, 300], 1., 1.);

    // 1. Initial frame with Tab A active -> light background, prepare_surface called in headless dock!
    host.step_dock_frame_with_dt(&mut app, coords, 0.016)
        .unwrap();
    assert!(app.prepared.contains(&TAB_A));
    assert_eq!(
        host.surface(TAB_A)
            .unwrap()
            .tree
            .style(card_a)
            .unwrap()
            .background,
        fret_render::Color::from_hex("#f8f8fc").unwrap()
    );

    // 2. Switch to Tab B (hiding Tab A) and mutate shared tone to "dark" while A is hidden.
    assert_eq!(host.prepare_show(&mut app, TAB_B).unwrap(), None);
    host.step_dock_frame_with_dt(&mut app, coords, 0.016)
        .unwrap();
    app.shared_tone = "dark";
    app.prepared.clear();

    // 3. Re-reveal Tab A (`A -> B -> A`) via headless `step_dock_frame_with_dt` WITHOUT calling
    //    `prepare_show` manually (simulating tab click directly in dockspace):
    //    `compose_dock_panes` MUST detect `was_hidden`, invoke `prepare_surface`, and snap frame 0!
    let dock = host.dock.as_mut().unwrap();
    dock.show(TAB_A).unwrap();
    host.step_dock_frame_with_dt(&mut app, coords, 0.016)
        .unwrap();
    assert!(
        app.prepared.contains(&TAB_A),
        "headless compose_dock_panes must invoke prepare_surface just like native dock frames"
    );
    let ui_a = host.surface(TAB_A).unwrap();
    assert_eq!(
        ui_a.tree.style(card_a).unwrap().background,
        fret_render::Color::from_hex("#101018").unwrap(),
        "re-revealed Tab A (A -> B -> A) must snap to hidden data change on frame 0"
    );
    assert!(
        !ui_a.tree.has_active_animations(),
        "re-revealed Tab A must not play a stale light-to-dark fade"
    );

    // 4. Subsequent hover on Tab A transitions smoothly!
    host.surface_mut(TAB_A)
        .unwrap()
        .tree
        .set_pseudo_state(card_a, PseudoState::HOVERED, true);
    host.step_dock_frame_with_dt(&mut app, coords, 0.016)
        .unwrap();
    assert!(
        host.surface(TAB_A).unwrap().tree.has_active_animations(),
        "hover after A -> B -> A reveal frame must animate smoothly"
    );
}
