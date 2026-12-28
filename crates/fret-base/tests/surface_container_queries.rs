#![forbid(unsafe_code)]

use fret_base::{BaseRuntime, UiSurfaceRuntime};
use fret_core::text::RevealLimit;
use fret_core::{
    ChangeSource, EventKind, NodeKind, SeatId, UiAction, UiTree,
    layout::{AvailableSpace, AxisSizing, Length, Size, ViewportMetrics},
    paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput},
    parse_blueprint,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{Color, DrawCmd, DrawList};

#[derive(Default)]
struct Scene {
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    text: TextLayoutCache,
    paint_cache: PaintCache,
    draw_list: DrawList,
}

impl Scene {
    fn mount(&mut self, source: &str, actions: &[&str]) -> MountedBundle {
        FretBundle::compile_single_module(source)
            .unwrap()
            .mount(
                "Main",
                &mut self.tree,
                &mut self.store,
                BundleMountOptions::default().with_actions(actions),
            )
            .unwrap()
    }

    fn surface(&mut self) -> UiSurfaceRuntime<'_> {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut self.text,
                paint_cache: &mut self.paint_cache,
                draw_list: &mut self.draw_list,
            },
            &mut self.controls,
        )
    }
}

#[test]
fn host_layout_feedback_publishes_scroll_progress_on_resize() {
    let mut scene = Scene::default();
    let mut mount = scene.mount(
        r#"@fret(1)
export component Main() {
    stack(@scroll_scope, w: 100px, h: 100vh) {
        scroll_view &scroll(axis: .y, w: 100px, h: 100vh) { frame(w: 100px, h: 300px) }
        frame &indicator(w: 100px, h: 10px, opacity: scroll.progress_y)
    }
}
"#,
        &[],
    );
    let root = mount.root();
    let scroll = mount.named_node("scroll").unwrap();
    let indicator = mount.named_node("indicator").unwrap();
    for (height, progress) in [(100.0, 0.0), (200.0, 0.5), (300.0, 0.0)] {
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, height]), 1.0, 0.0);
        scene
            .surface()
            .step_with_bundles(input, [], [&mut mount], SurfaceFrameInput::layout)
            .unwrap();
        assert_eq!(scene.tree.style(indicator).unwrap().opacity, progress);
        if height == 100.0 {
            assert!(scene.tree.set_scroll_offset(scroll, [0.0, 50.0]));
        }
    }
}

#[test]
fn focus_reveal_updates_scroll_readers_before_drawing_the_same_frame() {
    let mut scene = Scene::default();
    let sequence = scene.store.path("sequence");
    assert!(scene.store.set(sequence, 0_i64.into()));
    let mut mount = FretBundle::compile_single_module(
        r##"@fret(1)
extern readonly sequence: Int
export component Main() {
    stack(w: 100px, h: 100vh) @scroll_scope {
        scroll_view &scroll(axis: .y, w: 100px, h: 100vh) {
            col(w: 100px, h: 290px, align_y: .end) {
                row &target(w: 100px, h: 40px, focusable: true) @focus(request: sequence)
            }
        }
        frame &indicator(w: 10px, h: 10px, bg: #ffffff, opacity: scroll.progress_y)
    }
}
"##,
    )
    .unwrap()
    .mount(
        "Main",
        &mut scene.tree,
        &mut scene.store,
        BundleMountOptions::default().with_extern_paths(&[sequence]),
    )
    .unwrap();
    let [scroll, target, indicator] =
        ["scroll", "target", "indicator"].map(|name| mount.named_node(name).unwrap());
    let root = mount.root();
    let frame =
        |height| SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, height]), 1.0, 0.0);
    scene
        .surface()
        .step_with_bundles(frame(300.0), [], [&mut mount], SurfaceFrameInput::layout)
        .unwrap();
    assert_eq!(scene.tree.scroll_limit(scroll)[1], 0.0);
    assert_eq!(scene.tree.style(indicator).unwrap().opacity, 0.0);
    assert!(scene.store.set(sequence, 1_i64.into()));
    let mut layouts = 0;
    scene
        .surface()
        .step_with_bundles(frame(80.0), [], [&mut mount], |input, tree, text| {
            layouts += 1;
            input.layout(tree, text);
        })
        .unwrap();
    assert_eq!(layouts, 1);
    assert_eq!(scene.tree.focus_mode(target), fret_core::FocusMode::All);
    let limit = scene.tree.scroll_limit(scroll)[1];
    assert_eq!(limit, 210.0);
    assert_eq!(scene.tree.focused(), Some(target));
    assert_eq!(scene.tree.scroll_offset(scroll)[1], limit);
    assert_eq!(scene.tree.style(indicator).unwrap().opacity, 1.0);
    assert!(scene.draw_list.commands().iter().any(|command| matches!(
        command,
        DrawCmd::SdfQuad {
            opacity: 1.0,
            fill: Color::WHITE,
            ..
        }
    )));
}

#[test]
fn feedback_does_not_emit_transient_pointer_transitions() {
    use fret_core::{ActionId, InputEvent, PointerId, PseudoState};
    use fret_data::BlueprintError;

    for reject in [false, true] {
        let mut scene = Scene::default();
        let mut mount = scene.mount(
            r#"@fret(1)
export component Main() {
    row(w: 100vw, h: 40px) @container(axis: .inline) {
        frame(w: $view.w > 100px ? 0px : 40px, h: 20px)
        if container.w > 100px { frame(w: 40px, h: 20px) }
        frame &button(w: 20px, h: 20px)
    }
}
"#,
            &[],
        );
        let root = mount.root();
        let button = mount.named_node("button").unwrap();
        let frame =
            |width| SurfaceFrameInput::new(root, ViewportMetrics::new([width, 40.0]), 1.0, 0.0);
        scene
            .surface()
            .step_with_bundles(frame(80.0), [], [&mut mount], SurfaceFrameInput::layout)
            .unwrap();
        scene.tree.set_event_actions(
            button,
            &[
                (EventKind::PointerEnter, ActionId(1)),
                (EventKind::PointerLeave, ActionId(2)),
            ],
        );
        let point = [50.0, 10.0];
        assert_eq!(scene.tree.hit_test(root, point), Some(button));
        scene.controls.dispatch(
            &mut scene.tree,
            &mut scene.store,
            root,
            InputEvent::PointerMove {
                id: PointerId::Mouse,
                point,
                delta: [0.0; 2],
            },
            Default::default(),
        );
        assert!(
            scene
                .tree
                .pseudo_state(button)
                .contains(PseudoState::HOVERED)
        );
        assert_eq!(scene.tree.drain_actions().count(), 1);

        let mut runtime = scene.surface();
        let wide = frame(160.0);
        runtime.set_frame_metrics(wide);
        runtime
            .flush_with_bundles([], [&mut mount], |_, _, _, _| {})
            .unwrap();
        let mut saw_transient = false;
        let result = runtime.layout_for_input_with_feedback(
            wide,
            &mut mount,
            |_, input, tree, text| {
                input.layout(tree, text);
                saw_transient |= tree.hit_test(root, point) != Some(button);
            },
            |mount, runtime| {
                if reject {
                    Err(BlueprintError::new(Default::default(), "feedback rejected"))
                } else {
                    runtime.flush_with_bundles([], [mount], |_, _, _, _| {})
                }
            },
        );
        assert_eq!(result.is_err(), reject);
        assert!(saw_transient);
        if !reject {
            assert_eq!(scene.tree.hit_test(root, point), Some(button));
        }
        assert!(
            scene
                .tree
                .pseudo_state(button)
                .contains(PseudoState::HOVERED)
        );
        assert_eq!(scene.tree.drain_actions().count(), 0);
    }
}

#[test]
fn layout_feedback_applies_the_latest_custom_hit_filter() {
    use fret_core::{
        ActionId, InputEvent, PointerId, PseudoState,
        input::{DragKindId, DropTarget},
    };

    let mut scene = Scene::default();
    let mut mount = scene.mount(
        r#"@fret(1)
export component Main() {
    row &bounds(w: 100vw, h: 40px) @container(axis: .inline) {
        frame &target(w: 40px, h: 40px)
        if container.w > 100px { frame(w: 20px, h: 20px) }
    }
}
"#,
        &[],
    );
    let root = mount.root();
    let bounds = mount.named_node("bounds").unwrap();
    let target = mount.named_node("target").unwrap();
    let frame = |width| SurfaceFrameInput::new(root, ViewportMetrics::new([width, 40.0]), 1.0, 0.0);
    scene
        .surface()
        .step_with_bundles(frame(80.0), [], [&mut mount], SurfaceFrameInput::layout)
        .unwrap();
    let leave = ActionId(7);
    scene
        .tree
        .set_event_actions(target, &[(EventKind::PointerLeave, leave)]);
    scene
        .tree
        .set_drop_target(target, Some(DropTarget::new(DragKindId::EXTERNAL_FILES)));
    let pointer = PointerId::Mouse;
    let point = [3.0, 3.0];
    for event in [
        InputEvent::PointerMove {
            id: pointer,
            point,
            delta: [0.0; 2],
        },
        InputEvent::ExternalFileHover {
            point,
            paths: vec!["sample.txt".into()],
        },
    ] {
        assert_eq!(
            scene.tree.dispatch(root, event, Default::default()).target,
            Some(target)
        );
    }
    assert!(
        scene
            .tree
            .pseudo_state(target)
            .contains(PseudoState::HOVERED | PseudoState::DRAG_OVER)
    );

    let wide = frame(160.0);
    let mut runtime = scene.surface();
    runtime.set_frame_metrics(wide);
    runtime
        .flush_with_bundles([], [&mut mount], |_, _, _, _| {})
        .unwrap();
    let mut passes = 0;
    runtime
        .layout_for_input_with_feedback(
            wide,
            &mut mount,
            |_, input, tree, text| input.layout(tree, text),
            |mount, runtime| {
                passes += 1;
                let radius = if passes == 1 { 30.0_f32 } else { 12.0 };
                let round_hit =
                    |node, [x, y]: [f32; 2]| node != target || (x - 20.0).hypot(y - 20.0) <= radius;
                let tree = &mut runtime.frame.tree;
                tree.reconcile_pointer_hover_with_hit_filter(root, Some(&round_hit));
                assert!(
                    tree.pseudo_state(target)
                        .contains(PseudoState::HOVERED | PseudoState::DRAG_OVER)
                );
                runtime.flush_with_bundles([], [mount], |_, _, _, _| {})
            },
        )
        .unwrap();
    assert_eq!(passes, 2);
    assert_eq!(scene.tree.hit_test(root, point), Some(target));
    assert_eq!(scene.tree.pointer_hit_in(root, pointer), Some(bounds));
    assert!(
        !scene
            .tree
            .pseudo_state(target)
            .intersects(PseudoState::HOVERED | PseudoState::DRAG_OVER)
    );
    assert!(
        matches!(scene.tree.drain_actions().collect::<Vec<_>>().as_slice(), [UiAction::Trigger { source, action, .. }] if *source == target && *action == leave)
    );
}

#[test]
fn candidate_reduced_motion_completes_the_typewriter_only_after_admission() {
    use fret_base::WakeDemand;
    use fret_core::FrameClockSample;
    use fret_data::{SurfaceEnvironment, frame::FrameEnvironment, patch::MountedBlueprint};

    let mut scene = Scene::default();
    let rows = scene.store.path("rows");
    assert!(scene.store.set(rows, UiValue::from(vec![1.into()])));
    let app = parse_blueprint(
        r#"@fret(1)
extern readonly rows: List<Int>
action done()
export component Main() {
    col {
        typewriter &writer(text: "OK", speed: 2) {
            on complete => emit done()
            text &body("") @wire(headless::Typewriter::Text) as export part text
        }
        for group in [0] key group {
            for row in rows key row @bounded(max: 1) { frame() }
        }
    }
}
"#,
    )
    .unwrap();
    let mut mount = scene
        .controls
        .mount(
            &mut scene.tree,
            &mut scene.store,
            app,
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let writer = mount.named_node("writer").unwrap();
    let body = mount.named_node("body").unwrap();
    let id = scene.controls.control(writer).unwrap();
    let frame = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 40.0]), 1.0, 0.0);
    scene
        .surface()
        .step(
            frame.with_clock(FrameClockSample {
                frame_epoch: 1,
                monotonic_ns: 0,
                dt_seconds: 0.0,
            }),
            [&mut mount],
        )
        .unwrap();
    let wake = |scene: &Scene, now| {
        scene
            .controls
            .surface_timer_wake_demand(&scene.tree, root, now)
            .demand
    };
    assert_eq!(
        wake(&scene, 0),
        WakeDemand::OneShotDeadline {
            deadline_ns: 500_000_000
        }
    );

    let now = 2_000_000_000;
    let publish_preferences = |scene: &mut Scene, mount: &mut MountedBlueprint, epoch| {
        let mut runtime = scene.surface();
        runtime.set_frame_metrics(frame.with_clock(FrameClockSample {
            frame_epoch: epoch,
            monotonic_ns: now,
            dt_seconds: 0.0,
        }));
        runtime.set_frame_environment(FrameEnvironment {
            root,
            surface: SurfaceEnvironment::new(frame.viewport, 1.0, 1.0)
                .with(|environment| environment.reduced_motion = Some(true)),
            system_locale: None,
        });
        runtime.publish([mount], |_, _, _, _| {})
    };
    assert!(
        scene
            .store
            .set(rows, UiValue::from(vec![1.into(), 2.into()]))
    );
    let error = publish_preferences(&mut scene, &mut mount, 2).unwrap_err();
    assert!(error.message.contains("@bounded maximum"), "{error}");
    assert!(!scene.tree.reduced_motion());
    assert_eq!(scene.controls.typewriter_visible_chars(id), Some(0));
    assert_eq!(
        scene
            .tree
            .text_style(body)
            .map_or(RevealLimit::All, |style| style.reveal),
        RevealLimit::Chars(0)
    );
    assert!(!scene.tree.has_input_output());

    assert!(scene.store.set(rows, UiValue::from(vec![1.into()])));
    assert!(
        publish_preferences(&mut scene, &mut mount, 3)
            .unwrap()
            .actions
            .is_empty()
    );
    assert!(scene.tree.reduced_motion());
    assert_eq!(scene.controls.typewriter_visible_chars(id), Some(2));
    assert_eq!(
        scene
            .tree
            .text_style(body)
            .map_or(RevealLimit::All, |style| style.reveal),
        RevealLimit::All
    );
    assert_eq!(wake(&scene, now), WakeDemand::Parked);
    assert!(scene.tree.has_anim_frame_request());
    let done = mount.host_action("done").unwrap();
    let batch = scene
        .surface()
        .publish([&mut mount], |_, _, _, _| {})
        .unwrap();
    assert!(
        matches!(batch.into_actions().collect::<Vec<_>>().as_slice(), [UiAction::Trigger { source, action, .. }] if *source == writer && *action == done)
    );
    assert!(
        scene
            .surface()
            .publish([&mut mount], |_, _, _, _| {})
            .unwrap()
            .actions
            .is_empty()
    );
}

#[test]
fn mixed_mount_queries_settle_paint_geometry_and_branches_in_each_surface_step() {
    let mut scene = Scene::default();
    const APP: &str = r##"@fret(1)
action clicked() = "surface.clicked"
export component Main() {
    col &host(w: 100vw, h: 100px) @container(axis: .inline) {
        render_slot &leaf(w: 72px) {
            when container.w > 100px { w: 1rem + 4px }
        }
        frame &chip(w: 12px, h: 12px, bg: #000) {
            when container.w > 100px { bg: #fff }
            on click => emit clicked()
        }
        col &body {
            if container.w > 100px { frame &wide(w: 8px, h: 8px) }
            else { frame &narrow(w: 8px, h: 8px) }
        }
    }
}
"##;
    let mut bundle = scene.mount(APP, &["surface.clicked"]);
    let mut source = parse_blueprint(APP)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut scene.tree,
            &mut scene.store,
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = scene.tree.spawn(NodeKind::Box, Default::default());
    scene.tree.append_child(root, source.root()).unwrap();
    scene.tree.append_child(root, bundle.root()).unwrap();
    let nodes = ["host", "leaf", "chip"].map(|name| {
        [
            source.named_node(name).unwrap(),
            bundle.named_node(name).unwrap(),
        ]
    });
    let [hosts, leaves, chips] = nodes;
    let action = source.host_action("surface.clicked").unwrap();
    for (index, (width, leaf_width, leaf_height, color, visible, absent)) in [
        (80.0, 72.0, 18.0, Color::BLACK, "narrow", "wide"),
        (160.0, 20.0, 36.0, Color::WHITE, "wide", "narrow"),
        (80.0, 72.0, 18.0, Color::BLACK, "narrow", "wide"),
    ]
    .into_iter()
    .enumerate()
    {
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([width, 100.0]), 1.0, 0.0)
            .with_frame_epoch(index as u64 + 1);
        let mut layouts = 0;
        let mut scratch = None;
        for chip in chips {
            assert!(
                scene
                    .tree
                    .trigger(chip, &EventKind::Click, ChangeSource::Programmatic)
            );
        }
        let frame = scene
            .surface()
            .step_with_bundles(input, [&mut source], [&mut bundle], |input, tree, text| {
                layouts += 1;
                if layouts == 1 {
                    scratch = tree.push_scratch_str("surface layout sample");
                    tree.emit_trigger(
                        chips[0],
                        action,
                        None,
                        ChangeSource::Programmatic,
                        SeatId::PRIMARY,
                    );
                }
                input.layout_with_measure(tree, text, |id, kind, _, known, available| {
                    if !leaves.contains(&id) {
                        return Size::ZERO;
                    }
                    assert!(matches!(kind, NodeKind::RenderSlot { .. }));
                    let width = known.width.unwrap_or(match available.width {
                        AvailableSpace::Definite(width) => width,
                        _ => 72.0,
                    });
                    Size {
                        width,
                        height: if width <= 20.0 { 36.0 } else { 18.0 },
                    }
                });
            })
            .unwrap();

        assert!(frame.repainted);
        if index == 0 {
            assert!((1..=2).contains(&layouts));
        } else {
            assert_eq!(layouts, 2, "surface width {width}");
        }
        assert_eq!(
            scene.tree.resolve_str(&[], scratch.unwrap()),
            Some("surface layout sample")
        );
        for ((host, leaf), chip) in hosts.into_iter().zip(leaves).zip(chips) {
            assert_eq!(scene.tree.bounds(host).unwrap().width, width);
            let bounds = scene.tree.bounds(leaf).unwrap();
            assert_eq!([bounds.width, bounds.height], [leaf_width, leaf_height]);
            assert_eq!(scene.tree.style(chip).unwrap().background, color);
        }
        assert!(
            scene
                .draw_list
                .commands()
                .iter()
                .any(|cmd| { matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == color) })
        );
        for node in [source.named_node(visible), bundle.named_node(visible)] {
            assert!(scene.tree.bounds(node.unwrap()).is_some());
        }
        assert_eq!(
            [source.named_node(absent), bundle.named_node(absent)],
            [None; 2]
        );
        assert_eq!(
            [source.named_node("leaf"), bundle.named_node("leaf")],
            leaves.map(Some)
        );
        assert_eq!(scene.tree.pending_actions().len(), 1);
        assert_eq!(scene.tree.queued_authored_input().0.len(), 2);
        let delivered = scene
            .surface()
            .publish_with_bundles([&mut source], [&mut bundle], |_, _, _, _| {})
            .unwrap();
        let triggers = delivered
            .into_actions()
            .map(|event| match event {
                UiAction::Trigger {
                    source,
                    action: delivered,
                    ..
                } => {
                    assert_eq!(delivered, action);
                    source
                }
                other => panic!("unexpected action {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(triggers, [chips[0], chips[1], chips[0]]);
        assert!(!scene.tree.has_input_output());
    }
    let idle = scene
        .surface()
        .publish_with_bundles([&mut source], [&mut bundle], |_, _, _, _| {})
        .unwrap();
    assert!(idle.actions.is_empty());
    assert!(!scene.tree.has_input_output());
}

#[test]
fn split_surface_reprojects_paint_without_relayout_or_consuming_new_input() {
    let mut scene = Scene::default();
    let mut mount = scene.mount(
        r##"@fret(1)
action pressed() = "surface.pressed"
export component Main() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &chip(w: 20px, h: 20px, bg: #000) {
            when container.w > 100px { w: 40px; bg: #fff }
            on click => emit pressed()
        }
    }
}
"##,
        &["surface.pressed"],
    );
    let root = mount.root();
    let chip = mount.named_node("chip").unwrap();
    let action = mount.action(0).unwrap();
    let path = scene.store.path("next-frame");
    assert!(scene.store.set(path, 0_i64.into()));
    let ingress = scene.store.enable_ingress();
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([160.0, 80.0]), 1.0, 0.0);

    let mut surface = scene.surface();
    surface.set_frame_metrics(input);
    let batch = surface
        .publish_with_bundles([], [&mut mount], |_, _, _, _| {})
        .unwrap();
    assert!(batch.actions.is_empty());
    let mut layouts = 0;
    surface
        .finish_with_bundles(input, [&mut mount], |input, tree, text| {
            layouts += 1;
            if layouts == 1 {
                tree.emit_trigger(
                    chip,
                    action,
                    None,
                    ChangeSource::Programmatic,
                    SeatId::PRIMARY,
                );
                ingress.submit(path, 1_i64.into());
            }
            input.layout(tree, text);
        })
        .unwrap();
    assert_eq!(layouts, 1);
    assert_eq!(scene.tree.bounds(chip).unwrap().width, 40.0);
    assert_eq!(scene.tree.style(chip).unwrap().background, Color::WHITE);
    assert_eq!(scene.tree.pending_actions().len(), 1);
    assert!(scene.store.has_pending_ingress());
    assert_eq!(scene.store.get(path), Some(&UiValue::I64(0)));

    let batch = scene
        .surface()
        .publish_with_bundles([], [&mut mount], |_, _, _, _| {})
        .unwrap();
    assert!(matches!(
        batch.actions.as_slice(),
        [fret_data::frame::PublishedAction {
            action: UiAction::Trigger { action: delivered, .. },
            ..
        }] if *delivered == action
    ));
    assert!(scene.tree.pending_actions().is_empty());
    assert_eq!(scene.store.get(path), Some(&UiValue::I64(1)));
}

#[test]
fn paint_only_container_feedback_settles_a_single_mount_round_trip() {
    let mut scene = Scene::default();
    let mut bundle = scene.mount(
        r##"@fret(1)
export component Main() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &chip(w: 20px, h: 20px, bg: #000) {
            when container.w > 100px { bg: #fff }
        }
    }
}
"##,
        &[],
    );
    let root = bundle.root();
    let chip = bundle.named_node("chip").unwrap();
    for (index, (width, color)) in [
        (80.0, Color::BLACK),
        (160.0, Color::WHITE),
        (80.0, Color::BLACK),
    ]
    .into_iter()
    .enumerate()
    {
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([width, 80.0]), 1.0, 0.0);
        let mut layouts = 0;
        scene
            .surface()
            .step_with_bundles(input, [], [&mut bundle], |input, tree, text| {
                layouts += 1;
                input.layout(tree, text);
            })
            .unwrap();
        assert_eq!(layouts, 1);
        assert_eq!(bundle.named_node("chip"), Some(chip));
        assert_eq!(scene.tree.style(chip).unwrap().background, color);
        if index == 0 {
            bundle.flush(&mut scene.tree, &mut scene.store).unwrap();
        }
    }
}

#[test]
fn surface_caps_bundle_corrections_if_host_geometry_changes_each_solve() {
    let mut scene = Scene::default();
    let mut mount = scene.mount(
        r#"@fret(1)
export component Main() {
    col &host(w: 80px, h: 80px) @container(axis: .inline) {
        frame(w: 72px, h: 20px) {
            when container.w > 100px { w: 1rem + 4px }
        }
    }
}
"#,
        &[],
    );
    let host = mount.named_node("host").unwrap();
    let input = SurfaceFrameInput::new(mount.root(), ViewportMetrics::new([200.0, 80.0]), 1.0, 0.0);
    let mut layouts = 0;
    scene
        .surface()
        .step_with_bundles(input, [], [&mut mount], |input, tree, text| {
            layouts += 1;
            let width = if layouts % 2 == 1 { 160.0 } else { 80.0 };
            tree.node_mut(host)
                .unwrap()
                .edit_style(|style| style.w = Some(AxisSizing::Length(Length::Px(width))))
                .unwrap();
            input.layout(tree, text);
        })
        .unwrap();

    assert_eq!(layouts, 5);
    assert!(scene.tree.has_anim_frame_request());
}

#[test]
fn typewriter_completion_keeps_wake_until_drained_and_parks_after_publish() {
    use fret_base::WakeDemand;
    use fret_core::{FrameClockSample, NodeId};
    use fret_data::patch::MountedBlueprint;

    let mount_case = |scene: &mut Scene| -> (MountedBlueprint, NodeId, NodeId) {
        let rows = scene.store.path("rows");
        assert!(scene.store.set(rows, UiValue::from(vec![1.into()])));
        let app = parse_blueprint(
            r#"@fret(1)
extern readonly rows: List<Int>
action done()
export component Main() {
    col {
        typewriter &writer(text: "OK", speed: 2) {
            on complete => emit done()
            text &body("") @wire(headless::Typewriter::Text) as export part text
        }
        frame &peer(w: 8px, h: 8px)
        for group in [0] key group {
            for row in rows key row @bounded(max: 1) { frame() }
        }
    }
}
"#,
        )
        .unwrap();
        let mut mount = scene
            .controls
            .mount(
                &mut scene.tree,
                &mut scene.store,
                app,
                "Main",
                Default::default(),
            )
            .unwrap();
        let root = mount.root();
        let frame = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 40.0]), 1.0, 0.0);
        scene
            .surface()
            .step(
                frame.with_clock(FrameClockSample {
                    frame_epoch: 1,
                    monotonic_ns: 0,
                    dt_seconds: 0.0,
                }),
                [&mut mount],
            )
            .unwrap();
        let writer = mount.named_node("writer").unwrap();
        let peer = mount.named_node("peer").unwrap();
        (mount, writer, peer)
    };

    for live_reduced_motion in [false, true] {
        // 1. Non-draining `step` must keep a wake until the host drains `complete`.
        {
            let mut scene = Scene::default();
            let (mut mount, writer, _) = mount_case(&mut scene);
            let root = mount.root();
            let done = mount.host_action("done").unwrap();
            let dt = if live_reduced_motion {
                scene.tree.set_reduced_motion(true);
                0.0
            } else {
                2.0
            };
            let input = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 40.0]), 1.0, dt)
                .with_clock(FrameClockSample {
                    frame_epoch: 2,
                    monotonic_ns: (dt * 1e9) as u64,
                    dt_seconds: dt,
                });
            let result = scene.surface().step(input, [&mut mount]).unwrap();
            assert!(scene.tree.has_anim_frame_request());
            assert_ne!(result.wake, WakeDemand::Parked);
            let batch = scene
                .surface()
                .publish([&mut mount], |_, _, _, _| {})
                .unwrap();
            assert!(matches!(
                batch.into_actions().collect::<Vec<_>>().as_slice(),
                [UiAction::Trigger { source, action, .. }] if *source == writer && *action == done
            ));
            let idle_input =
                SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 40.0]), 1.0, 0.0)
                    .with_clock(FrameClockSample {
                        frame_epoch: 3,
                        monotonic_ns: (dt * 1e9) as u64,
                        dt_seconds: 0.0,
                    });
            let idle = scene.surface().step(idle_input, [&mut mount]).unwrap();
            assert_eq!(idle.wake, WakeDemand::Parked);
            assert!(!scene.tree.has_anim_frame_request());
        }

        // 2. Same-frame `advance` + draining `publish` retires only the typewriter's wake,
        // preserving unrelated requests on the same surface.
        {
            let mut scene = Scene::default();
            let (mut mount, writer, peer) = mount_case(&mut scene);
            let root = mount.root();
            let done = mount.host_action("done").unwrap();
            let dt = if live_reduced_motion {
                scene.tree.set_reduced_motion(true);
                0.0
            } else {
                2.0
            };
            let input = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 40.0]), 1.0, dt)
                .with_clock(FrameClockSample {
                    frame_epoch: 2,
                    monotonic_ns: (dt * 1e9) as u64,
                    dt_seconds: dt,
                });
            scene.tree.request_anim_frame(peer);
            let mut runtime = scene.surface();
            runtime.set_frame_metrics(input);
            runtime.advance(std::time::Duration::from_secs_f32(dt));
            let batch = runtime.publish([&mut mount], |_, _, _, _| {}).unwrap();
            assert!(matches!(
                batch.into_actions().collect::<Vec<_>>().as_slice(),
                [UiAction::Trigger { source, action, .. }] if *source == writer && *action == done
            ));
            let _ = runtime
                .finish(input, |input, tree, text| {
                    input.layout(tree, text);
                    None
                })
                .unwrap();
            assert!(!scene.tree.has_anim_frame_request_for(writer));
            assert!(scene.tree.has_anim_frame_request_for(peer));
            assert!(scene.tree.admit_anim_frame_requests(root));
            assert!(!scene.tree.has_anim_frame_request());
        }

        // 3. A rejected `publish` must preserve the wake so the host retries and delivers once.
        {
            let mut scene = Scene::default();
            let (mut mount, writer, _) = mount_case(&mut scene);
            let root = mount.root();
            let done = mount.host_action("done").unwrap();
            let rows = scene.store.path("rows");
            assert!(
                scene
                    .store
                    .set(rows, UiValue::from(vec![1.into(), 2.into()]))
            );
            let dt = if live_reduced_motion {
                scene.tree.set_reduced_motion(true);
                0.0
            } else {
                2.0
            };
            let input = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 40.0]), 1.0, dt)
                .with_clock(FrameClockSample {
                    frame_epoch: 2,
                    monotonic_ns: (dt * 1e9) as u64,
                    dt_seconds: dt,
                });
            let mut runtime = scene.surface();
            runtime.set_frame_metrics(input);
            runtime.advance(std::time::Duration::from_secs_f32(dt));
            assert!(runtime.publish([&mut mount], |_, _, _, _| {}).is_err());
            assert!(scene.tree.has_anim_frame_request_for(writer));
            assert!(scene.store.set(rows, UiValue::from(vec![1.into()])));
            let batch = scene
                .surface()
                .publish([&mut mount], |_, _, _, _| {})
                .unwrap();
            assert!(matches!(
                batch.into_actions().collect::<Vec<_>>().as_slice(),
                [UiAction::Trigger { source, action, .. }] if *source == writer && *action == done
            ));
            assert!(
                scene
                    .surface()
                    .publish([&mut mount], |_, _, _, _| {})
                    .unwrap()
                    .actions
                    .is_empty()
            );
        }

        // 4. Standalone `BaseRuntime::advance_for_frame` keeps the wake so hosts drain pending actions.
        {
            let mut scene = Scene::default();
            let (mut mount, writer, _) = mount_case(&mut scene);
            let dt = if live_reduced_motion {
                scene.tree.set_reduced_motion(true);
                0.0
            } else {
                2.0
            };
            let clock = FrameClockSample {
                frame_epoch: 2,
                monotonic_ns: (dt * 1e9) as u64,
                dt_seconds: dt,
            };
            scene.tree.sample_frame_time(clock.monotonic_ns);
            scene
                .controls
                .advance_for_frame(&mut scene.tree, &mut scene.store, clock);
            assert!(scene.tree.has_anim_frame_request_for(writer));
            let done = mount.host_action("done").unwrap();
            let batch = scene
                .surface()
                .publish([&mut mount], |_, _, _, _| {})
                .unwrap();
            assert!(matches!(
                batch.into_actions().collect::<Vec<_>>().as_slice(),
                [UiAction::Trigger { source, action, .. }] if *source == writer && *action == done
            ));
        }
    }
}

#[test]
fn tabs_honor_exact_live_deadlines_and_only_committed_preferences() {
    use fret_base::WakeDemand;
    use fret_data::{SurfaceEnvironment, frame::FrameEnvironment};
    use std::time::Duration;
    for (initial, ticks, revised) in [
        (100, 10, 100),
        (1000, 20, 100),
        (100, 5, 200),
        (100, 5, 0),
        (100, 5, 100),
    ] {
        let mut scene = Scene::default();
        let rows = scene.store.path("rows");
        let duration = scene.store.path("duration");
        let selected = scene.store.path("selected");
        let _ = scene.store.set(rows, UiValue::from(vec![1.into()]));
        let _ = scene.store.set(duration, UiValue::I64(initial));
        let _ = scene.store.set(selected, "a".into());
        let app = parse_blueprint(
            r#"@fret(1)
extern readonly rows: List<Int>
extern readonly selected: String
extern readonly duration: Int
export component Main() {
    col {
        tabs(value: selected, indicator_duration: duration) {
            row(w: 200px,h: 40px) @wire(headless::Tabs::Strip) as export part strip {
                row(item_key: "a", w: 60px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                row(item_key: "b", w: 80px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                frame &marker(w: 3px,h: 2px) @wire(headless::Tabs::Indicator) as export part indicator
            }
        }
        for group in [0] key group {
            for row in rows key row @bounded(max: 1) { frame() }
        }
    }
}
"#,
        )
        .unwrap();
        let mut mount = scene
            .controls
            .mount(
                &mut scene.tree,
                &mut scene.store,
                app,
                "Main",
                Default::default(),
            )
            .unwrap();
        let root = mount.root();
        let frame = SurfaceFrameInput::new(root, ViewportMetrics::new([240.0, 80.0]), 1.0, 0.0);
        scene.surface().step(frame, [&mut mount]).unwrap();
        let _ = scene.store.set(selected, "b".into());
        scene.surface().step(frame, [&mut mount]).unwrap();
        let wake = |scene: &Scene| {
            scene
                .controls
                .surface_timer_wake_demand(&scene.tree, root, 0)
                .demand
        };
        let tick = |scene: &mut Scene| {
            scene.controls.advance(
                &mut scene.tree,
                &mut scene.store,
                scene.controls.frame_counter() + 1,
                Duration::from_millis(10),
            )
        };
        for _ in 0..ticks {
            assert_eq!(wake(&scene), WakeDemand::ContinuousFrame);
            tick(&mut scene);
        }
        if ticks * 10 == initial {
            assert_eq!(wake(&scene), WakeDemand::Parked);
            continue;
        }
        if revised == initial {
            let marker = mount.named_node("marker").unwrap();
            let before = scene.tree.paint_bounds(marker);
            for reject in [true, false] {
                let _ = scene.store.set(
                    rows,
                    UiValue::from(if reject {
                        vec![1.into(), 2.into()]
                    } else {
                        vec![1.into()]
                    }),
                );
                let mut runtime = scene.surface();
                runtime.set_frame_metrics(frame);
                runtime.set_frame_environment(FrameEnvironment {
                    root,
                    surface: SurfaceEnvironment::new(frame.viewport, 1.0, 1.0)
                        .with(|env| env.reduced_motion = Some(true)),
                    system_locale: None,
                });
                runtime.advance(Duration::ZERO);
                let result = runtime.publish([&mut mount], |_, _, _, _| {});
                drop(runtime);
                if reject {
                    assert!(result.unwrap_err().message.contains("@bounded maximum"));
                    assert!(!scene.tree.reduced_motion());
                    assert_eq!(scene.tree.paint_bounds(marker), before);
                    assert_eq!(wake(&scene), WakeDemand::ContinuousFrame);
                } else {
                    result.unwrap();
                    assert!(scene.tree.reduced_motion());
                }
            }
        } else {
            let _ = scene.store.set(duration, UiValue::I64(revised));
            scene.surface().step(frame, [&mut mount]).unwrap();
            for _ in ticks..revised / 10 {
                assert_eq!(wake(&scene), WakeDemand::ContinuousFrame);
                tick(&mut scene);
            }
        }
        assert_eq!(wake(&scene), WakeDemand::Parked);
    }
}

#[test]
fn controller_lengths_follow_frame_root_font_and_viewport_changes() {
    for unit in ["1rem", "10vw", "10vh", "10vmin", "10vmax"] {
        let mut scene = Scene::default();
        let source = r#"@fret(1)
component Pair(limit: Length) {
    split_pane(value_unit: .pixels, min_first: limit, min_second: 0px) {
        frame @wire(headless::SplitPane::First) as part first
        frame(key: "divider") @wire(headless::SplitPane::Handle) as part handle
        frame @wire(headless::SplitPane::Second) as part second
    }
}
export component Main() { Pair(limit: 1rem) }
"#
        .replace("1rem", unit);
        let module = parse_blueprint(&source)
            .unwrap()
            .compile(fret_base::CONTROL_TAGS)
            .unwrap();
        let mut mount = module
            .mount(
                &mut scene.tree,
                &mut scene.store,
                "Main",
                fret_data::patch::MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        scene
            .controls
            .attach(&mut scene.tree, &mut scene.store, &mount)
            .unwrap();
        let root = mount.root();
        let divider = scene.tree.find_by_key(root, "divider").unwrap();
        for (font, width, height) in [
            (20.0, 400.0, 320.0),
            (24.0, 400.0, 320.0),
            (24.0, 300.0, 500.0),
        ] {
            let mut view = ViewportMetrics::new([width, height]);
            view.root_font_size = font;
            let input = SurfaceFrameInput::new(root, view, 1.0, 0.0);
            scene.surface().step(input, [&mut mount]).unwrap();
            assert_eq!(
                scene
                    .tree
                    .semantic_node(divider)
                    .unwrap()
                    .numeric
                    .unwrap()
                    .min,
                f64::from(match unit {
                    "1rem" => font,
                    "10vw" => width / 10.0,
                    "10vh" => height / 10.0,
                    "10vmin" => width.min(height) / 10.0,
                    _ => width.max(height) / 10.0,
                }),
                "{unit}"
            );
        }
    }
}
