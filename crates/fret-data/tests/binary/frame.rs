use fret_core::{
    ActionId, FrameClockSample, NodeId, NodeKind, NodeStyle, UiAction, UiTree, WakeDemand,
    layout::ViewportMetrics, paint::PaintCache, text::TextLayoutCache,
};
use fret_data::{
    DataStore,
    frame::{PublishedAction, SurfaceFrame, SurfaceFrameInput},
};
use fret_render::DrawList;

#[test]
fn frame_construction_and_split_borrows_allocate_nothing() {
    use std::hint::black_box;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    let mut draw = DrawList::new();
    let allocations = allocation_counter::measure(|| {
        let mut frame = SurfaceFrame::new(&mut tree, &mut store, &mut text, &mut paint, &mut draw);
        black_box(frame.tree_store_mut());
        black_box(frame.tree_text_mut());
        black_box(frame.reborrow().into_parts());
        black_box(frame.into_parts());
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn idle_wakeup_catches_up_real_tracks_before_a_new_target_and_caps_sim_independently() {
    use fret_core::{
        ClockDomain,
        behaviors::{Animation, KeyframeTrack, MotionProperty},
    };

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let [real, sim, new] = [(); 3].map(|_| {
        tree.spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap()
    });
    let animation = |delay| {
        Animation::default().with(|animation| {
            animation.delay = delay;
            animation.tracks = vec![
                KeyframeTrack::new(
                    MotionProperty::Opacity,
                    vec![(0.0, 0.25.into()), (1.0, 1.0.into())],
                )
                .unwrap(),
            ];
        })
    };
    let mut caches = (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let mut step =
        |tree: &mut UiTree, store: &mut DataStore, clock, publish: fn(&mut UiTree, NodeId)| {
            SurfaceFrame::new(tree, store, &mut caches.0, &mut caches.1, &mut caches.2)
                .step(
                    SurfaceFrameInput::new(root, ViewportMetrics::new([60.0, 30.0]), 1.0, 0.0)
                        .with_wall_clock(clock),
                    [],
                    |tree| publish(tree, new),
                )
                .unwrap()
        };
    tree.sample_frame_time(1_000_000_000);
    tree.set_animation(real, Some(animation(0.5)));
    let first = step(
        &mut tree,
        &mut store,
        FrameClockSample {
            frame_epoch: 1,
            monotonic_ns: 1_000_000_000,
            dt_seconds: 0.0,
        },
        |_, _| {},
    );
    assert_eq!(
        first.wake(),
        WakeDemand::OneShotDeadline {
            deadline_ns: 1_500_000_000
        }
    );
    assert!(!first.motion_busy());
    tree.set_motion_clock_domain(sim, ClockDomain::Sim);
    tree.set_animation(sim, Some(animation(0.0)));
    let second = step(
        &mut tree,
        &mut store,
        FrameClockSample {
            frame_epoch: 2,
            monotonic_ns: 1_500_000_000,
            dt_seconds: 0.1,
        },
        |tree, new| {
            assert_eq!(tree.motion_time_in(ClockDomain::Real).as_secs_f32(), 0.5);
            assert_eq!(tree.motion_time_in(ClockDomain::Sim).as_secs_f32(), 0.1);
            tree.set_animation(
                new,
                Some(Animation::default().with(|animation| {
                    animation.duration = 0.05;
                    animation.tracks = vec![
                        KeyframeTrack::new(
                            MotionProperty::Opacity,
                            vec![(0.0, 0.25.into()), (1.0, 1.0.into())],
                        )
                        .unwrap(),
                    ];
                })),
            );
        },
    );
    assert_eq!(second.wake(), WakeDemand::ContinuousFrame);
    assert_eq!(tree.style(real).unwrap().opacity, 0.25);
    assert!((tree.style(sim).unwrap().opacity - 0.325).abs() < 1e-6);
    assert_eq!(tree.style(new).unwrap().opacity, 0.25);
}

#[test]
fn frame_clock_advances_caret_and_publishes_expired_shortcut_prefixes() {
    use fret_core::{
        FocusMode, FrameDiagnosticRecord, FrameDiagnosticSink, FrameStage, InputEvent, KeyCode,
        KeyStroke, TreeId,
        input::{KeyBinding, KeyChord},
        text::TextEditConfig,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct PublicationStages(Mutex<Vec<(u64, FrameStage)>>);
    impl FrameDiagnosticSink for PublicationStages {
        fn on_stage_boundary(
            &self,
            _: TreeId,
            epoch: u64,
            stage: FrameStage,
            records: &[FrameDiagnosticRecord],
        ) {
            if records
                .iter()
                .any(|record| matches!(record, FrameDiagnosticRecord::PublicationBatch { .. }))
            {
                self.0.lock().unwrap().push((epoch, stage));
            }
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::default();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = tree
        .spawn_child(
            root,
            NodeKind::Text("Edit".into()),
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_text_input(editor, Some(TextEditConfig::default()));
    tree.set_focus(Some(editor));
    tree.set_text_editing(editor, true);
    let stages = Arc::<PublicationStages>::default();
    tree.set_diagnostic_sink(Some(stages.clone()));
    let viewport = ViewportMetrics::new([120.0, 80.0]);
    let mut step =
        |tree: &mut UiTree, store: &mut DataStore, frame_epoch, dt_seconds, monotonic_ns| {
            let input =
                SurfaceFrameInput::new(root, viewport, 1.0, 0.0).with_clock(FrameClockSample {
                    frame_epoch,
                    dt_seconds,
                    monotonic_ns,
                });
            SurfaceFrame::new(tree, store, &mut text, &mut paint_cache, &mut draw_list)
                .step(input, [], |_| {})
                .unwrap();
        };
    let now = 5_000_000_000;
    step(&mut tree, &mut store, 1, 0.0, now);
    let start = tree.caret_redraw_after(root).unwrap();
    let prefix = KeyStroke::logical(KeyCode::Function(2), Default::default());
    let second = KeyStroke::logical(KeyCode::Function(3), Default::default());
    let single = KeyBinding::new(KeyChord::single(prefix.clone()), ActionId(1))
        .with_allow_in_text_input(true);
    let chord = KeyBinding::new(
        KeyChord::new([prefix.clone().into(), second.into()]).unwrap(),
        ActionId(2),
    )
    .with_allow_in_text_input(true);
    tree.keymap_mut().bind(single);
    tree.keymap_mut().bind(chord);
    assert!(
        tree.dispatch(
            root,
            InputEvent::KeyDown {
                stroke: prefix,
                repeat: false
            },
            Default::default()
        )
        .consumed
    );
    let deadline = u64::try_from(tree.key_chord_deadline().unwrap().as_nanos()).unwrap();
    assert!(deadline > now + 200_000_000);

    step(&mut tree, &mut store, 2, 0.1, now + 100_000_000);
    let after_frame = tree.caret_redraw_after(root).unwrap();
    assert!((after_frame - (start - 0.1)).abs() < 0.001);
    assert!(tree.pending_key_chord().is_some());

    // A native adapter may already have sampled this frame's input clock.
    let _ = tree.tick_caret(0.1);
    let after_input = tree.caret_redraw_after(root).unwrap();
    step(&mut tree, &mut store, 3, 0.1, now + 200_000_000);
    assert_eq!(tree.caret_redraw_after(root), Some(after_input));

    step(&mut tree, &mut store, 4, 0.0, deadline);
    assert!(tree.pending_key_chord().is_none());
    let batch = store.publish_frame(&mut tree, []).unwrap();
    assert!(matches!(
        batch.actions(),
        [PublishedAction {
            action: UiAction::Trigger {
                action: ActionId(1),
                ..
            },
            ..
        }]
    ));
    assert!(
        stages
            .0
            .lock()
            .unwrap()
            .contains(&(4, FrameStage::Publication))
    );
    assert!(
        stages
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|&(_, stage)| stage == FrameStage::Publication)
    );
}

#[test]
fn frame_admission_keeps_requests_made_after_publication_and_on_other_surfaces() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::default();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let other = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.request_anim_frame(root);
    tree.request_anim_frame(other);
    let viewport = ViewportMetrics::new([120.0, 80.0]);
    for frame_epoch in [1, 2] {
        let monotonic_ns = frame_epoch * 1_000_000_000;
        let input = SurfaceFrameInput::new(root, viewport, 1.0, 0.0).with_clock(FrameClockSample {
            frame_epoch,
            dt_seconds: 0.0,
            monotonic_ns,
        });
        SurfaceFrame::new(
            &mut tree,
            &mut store,
            &mut text,
            &mut paint_cache,
            &mut draw_list,
        )
        .step(input, [], |tree| {
            assert_eq!(tree.frame_monotonic_ns(), monotonic_ns);
            assert_eq!(
                tree.surface_wake_demand(root, monotonic_ns).demand(),
                WakeDemand::Parked
            );
            if frame_epoch == 1 {
                tree.request_anim_frame(root);
            }
        })
        .unwrap();
        let requested = WakeDemand::OneShotDeadline {
            deadline_ns: monotonic_ns,
        };
        assert_eq!(
            tree.surface_wake_demand(other, monotonic_ns).demand(),
            requested
        );
        assert_eq!(
            tree.surface_wake_demand(root, monotonic_ns).demand(),
            if frame_epoch == 1 {
                requested
            } else {
                WakeDemand::Parked
            }
        );
    }
}

#[test]
fn geometry_refresh_and_shared_surface_epochs_advance_time_once() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::default();
    let roots = [(); 2].map(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    let viewport = ViewportMetrics::new([120.0, 80.0]);
    let initial_time = tree.motion_time();
    for (index, root) in roots.into_iter().enumerate() {
        let input = SurfaceFrameInput::new(root, viewport, 1.0, 0.125).with_frame_epoch(1);
        let before = tree.motion_time();
        let mut frame = SurfaceFrame::new(
            &mut tree,
            &mut store,
            &mut text,
            &mut paint_cache,
            &mut draw_list,
        );
        frame.flush(std::iter::empty()).unwrap();
        let (frame_tree, frame_text) = frame.tree_text_mut();
        input.layout(frame_tree, frame_text);
        assert_eq!(frame.tree().motion_time(), before);
        frame.step(input, std::iter::empty(), |_| {}).unwrap();
        assert_eq!(
            (tree.motion_time() - initial_time).as_millis(),
            125,
            "surface {index}"
        );
    }
    SurfaceFrame::new(
        &mut tree,
        &mut store,
        &mut text,
        &mut paint_cache,
        &mut draw_list,
    )
    .step(
        SurfaceFrameInput::new(roots[0], viewport, 1.0, 0.125).with_frame_epoch(2),
        std::iter::empty(),
        |_| {},
    )
    .unwrap();
    assert_eq!((tree.motion_time() - initial_time).as_millis(), 250);
}
