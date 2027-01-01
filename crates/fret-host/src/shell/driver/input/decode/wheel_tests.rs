use super::*;
use crate::session::{SurfaceCoordinates, input::surface_input};
use fret_core::{
    EventKind, NodeId, NodeKind, NodeStyle, UiTree,
    behaviors::ScrollBounceConfig,
    layout::{Length, Overflow, ViewportMetrics},
    text::TextLayoutCache,
};
use fret_data::frame::SurfaceFrameInput;

const POINT: [f32; 2] = [10.0, 10.0];

fn layout(ui: &mut HostedSurface) {
    SurfaceFrameInput::new(ui.root, ViewportMetrics::new([120.0, 80.0]), 1.0, 0.0)
        .layout(&mut ui.tree, &mut TextLayoutCache::new());
}

// Drive normalized native pixel samples through the same admission checks
// without requiring a window or a platform event loop.
fn replay(ui: &mut HostedSurface, steps: &[[f32; 2]], modifiers: Modifiers, batch: bool) -> usize {
    let mapping = SurfaceCoordinates::new([120, 80], 1.0, 1.0).mapping();
    let now = Instant::now();
    let mut pending: Option<WheelBatch> = None;
    let mut delivered = 0;
    let mut dispatch = |ui: &mut HostedSurface, phase: Mouse| {
        delivered += 1;
        surface_input(ui, &phase.at(PointerId::Mouse, POINT), |_| None);
    };
    for &[x, y] in steps {
        let phase = wheel_phase(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(-f64::from(x), -f64::from(y))),
            TouchPhase::Moved,
            ScrollSource::Wheel,
            mapping,
            modifiers,
        )
        .unwrap();
        let step = WheelBatch::batchable_step(phase, true).filter(|_| batch);
        if pending
            .as_ref()
            .is_some_and(|b| !step.is_some_and(|delta| b.accepts_step(delta)))
        {
            dispatch(ui, pending.take().unwrap().phase());
        }
        if let Some(step) = step.filter(|_| !has_discrete_wheel_consumer(ui, POINT)) {
            pending
                .get_or_insert(WheelBatch {
                    window: HostWindowId::PRIMARY,
                    device: None,
                    source: ScrollSource::Wheel,
                    pixels: true,
                    point: POINT,
                    modifiers,
                    motion: ScrollMotion::Direct,
                    delta: [0.0; 2],
                    at: now,
                })
                .accumulate(step, now);
        } else {
            dispatch(ui, phase);
        }
    }
    if let Some(batch) = pending {
        dispatch(ui, batch.phase());
    }
    delivered
}

fn scrollers(nested: bool) -> (HostedSurface, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let viewport = |height| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(120.0);
            style.height = Length::Px(height);
            style.flex_shrink = 0.0;
            style.overflow_y = Overflow::Scroll;
        })
    };
    let outer = tree.spawn(NodeKind::Box, viewport(80.0));
    let inner = if nested {
        tree.spawn_child(outer, NodeKind::Box, viewport(180.0))
            .unwrap()
    } else {
        outer
    };
    tree.spawn_child(
        inner,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(120.0);
            style.height = Length::Px(400.0);
            style.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    for id in [inner, outer] {
        tree.set_scroll_bounce_config(id, ScrollBounceConfig::disabled());
    }
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), outer);
    layout(&mut ui);
    assert!(
        ui.tree
            .set_scroll_offset(inner, ui.tree.scroll_limit(inner))
    );
    (ui, inner, outer)
}

#[test]
fn native_wheel_after_idle_uses_only_the_seven_ms_since_start_or_reversal() {
    use crate::driver_core::NativeScroll;
    use fret_core::{FrameClockSample, PhysicalSequenceId, ScrollSample, ScrollSourceId};
    let (mut ui, viewport, _) = scrollers(false);
    assert!(ui.tree.set_scroll_offset(viewport, [0., 100.]));
    let now = Instant::now();
    let frame = |ui: &mut HostedSurface, epoch, time| {
        let clock = FrameClockSample {
            frame_epoch: epoch,
            dt_seconds: 0.007,
            monotonic_ns: ui.control_clock_ns(time),
        };
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([120., 80.]), 1., 0.)
            .with_wall_clock(clock)
            .catch_up_motion(&mut ui.tree);
        let _ = ui.tree.tick_animations_domains_for_frame(epoch, 0., 0.);
    };
    frame(&mut ui, 1, now);
    for (serial, delta) in [(1, 48.), (2, -24.)] {
        let at = now + std::time::Duration::from_secs(serial);
        let source = ScrollSourceId {
            device: InputDeviceId(4),
            pointer: PointerId::Mouse,
            sequence: PhysicalSequenceId(serial),
        };
        let scroll = NativeScroll::new(
            ScrollSample {
                source,
                phase: ScrollPhase::Moved,
                delta: [0., delta],
                point: POINT,
                time_ns: ui.control_clock_ns(at),
            },
            Default::default(),
            None,
        );
        let before = ui.tree.scroll_offset(viewport)[1];
        assert!(
            crate::session::input::dispatch_surface_input_at(
                &mut ui,
                &scroll.event(),
                InputOrigin::Real,
                Some(scroll),
                (Some(source.device), None),
                at,
                |_| None
            )
            .consumed
        );
        frame(
            &mut ui,
            serial + 1,
            at + std::time::Duration::from_millis(7),
        );
        let moved = (ui.tree.scroll_offset(viewport)[1] - before) / delta;
        assert!(moved > 0. && moved < 1., "{moved}");
    }
    let _ = ui.tree.tick_animations(1.);
    assert_eq!(ui.tree.wheel_glide_target_f64(viewport, 1), None);
}

#[test]
fn native_line_wheel_reserves_nested_distance_and_respects_containment() {
    use crate::driver_core::NativeScroll;
    use fret_core::{PhysicalSequenceId, ScrollSample, ScrollSourceId, layout::OverscrollBehavior};
    let mapping = SurfaceCoordinates::new([240, 160], 2.0, 1.0).mapping();
    let Some(Mouse::Wheel(delta, modifiers)) = wheel_phase(
        MouseScrollDelta::LineDelta(0., -1.),
        TouchPhase::Moved,
        ScrollSource::Wheel,
        mapping,
        Modifiers::default(),
    ) else {
        panic!("integral detent must stay discrete")
    };
    assert_eq!(delta, [0., 24.]);
    for contain in [false, true] {
        let (mut ui, inner, outer) = scrollers(true);
        if contain {
            ui.tree
                .node_mut(inner)
                .unwrap()
                .edit_style(|style| style.overscroll_behavior = OverscrollBehavior::Contain)
                .unwrap();
            layout(&mut ui);
        }
        let end = ui.tree.scroll_limit(inner)[1];
        assert!(ui.tree.set_scroll_offset(inner, [0., end - 30.]));
        for serial in 1..=2 {
            let source = ScrollSourceId {
                device: InputDeviceId(4),
                pointer: PointerId::Mouse,
                sequence: PhysicalSequenceId(serial),
            };
            let sample = ScrollSample {
                source,
                phase: ScrollPhase::Moved,
                delta,
                point: POINT,
                time_ns: serial,
            };
            let scroll = NativeScroll::new(sample, modifiers, None);
            assert!(
                crate::session::input::dispatch_surface_input_at(
                    &mut ui,
                    &scroll.event(),
                    InputOrigin::Real,
                    Some(scroll),
                    (Some(source.device), None),
                    Instant::now(),
                    |_| None
                )
                .consumed
            );
        }
        assert_eq!(ui.tree.scroll_offset(inner)[1], end - 30.);
        assert_eq!(
            ui.tree.wheel_glide_target_f64(inner, 1),
            Some(f64::from(end))
        );
        assert_eq!(
            ui.tree.wheel_glide_target_f64(outer, 1),
            (!contain).then_some(18.)
        );
        let _ = ui.tree.tick_animations(1.);
        assert_eq!(ui.tree.scroll_offset(inner)[1], end);
        assert_eq!(
            ui.tree.scroll_offset(outer)[1],
            if contain { 0. } else { 18. }
        );
    }
}

#[test]
fn reversal_at_the_bottom_keeps_the_return_step() {
    for batch in [false, true] {
        let (mut ui, viewport, _) = scrollers(false);
        let bottom = ui.tree.scroll_offset(viewport)[1];
        assert_eq!(
            replay(
                &mut ui,
                &[[0.0, 20.0], [0.0, -20.0]],
                Modifiers::default(),
                batch
            ),
            2
        );
        assert_eq!(ui.tree.scroll_offset(viewport)[1], bottom - 20.0);
    }
}

#[test]
fn nested_residuals_and_axis_folding_match_individual_wheel_samples() {
    for (steps, count) in [
        ([[0.0, 20.0], [0.0, -20.0]], 2),
        ([[20.0, 0.0], [0.0, 20.0]], 2),
        ([[0.0, 20.0], [5.0, 20.0]], 2),
        ([[5.0, 20.0], [-5.0, 20.0]], 2),
        ([[0.0, 20.0], [0.0, 20.0]], 1),
    ] {
        let run = |batch| {
            let (mut ui, inner, outer) = scrollers(true);
            assert!(ui.tree.scroll_limit(outer)[1] >= 40.0);
            let delivered = replay(&mut ui, &steps, Modifiers::default(), batch);
            assert_eq!(delivered, if batch { count } else { 2 }, "{steps:?}");
            [inner, outer].map(|node| ui.tree.scroll_offset(node))
        };
        let expected = run(false);
        assert!(expected[1][1] > 0.0);
        assert_eq!(run(true), expected, "{steps:?}");
    }
}

#[test]
fn pixel_wheel_steps_a_drag_number_once_per_sample() {
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mut controls = fret_base::BaseRuntime::default();
    let blueprint = fret_data::parse_blueprint(r#"@fret(1)
        export component Main() {
            drag_number &number(default_value: 20, step: 2, wheel_adjust: true, wheel_focus_required: false, w: 120px, h: 24px) {
                row {
                    row(w: 60px, h: 24px) @wire(headless::DragNumber::Handle) as export part handle
                    text_input(w: 60px, h: 24px) @wire(headless::DragNumber::Input) as export part input
                }
            }
        }"#).unwrap();
    let mount = controls
        .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
        .unwrap();
    let id = controls
        .control(mount.named_node("number").unwrap())
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, mount.root());
    layout(&mut ui);
    let hit = ui.tree.hit_test(ui.root, POINT).unwrap();
    assert_eq!(ui.controls.part_owner(hit).unwrap().control(), id);
    assert_eq!(
        replay(&mut ui, &[[0.0, 20.0]; 2], Modifiers::default(), true),
        2
    );
    assert_eq!(
        ui.controls.state(id).unwrap().accepted_value().as_f64(),
        Some(16.0)
    );
}

#[test]
fn modified_wheels_and_authored_bubble_handlers_receive_both_samples() {
    use std::sync::Arc;
    let (mut ui, root, _) = scrollers(false);
    let steps = [[0.0, 20.0]; 2];
    for modifiers in [
        Modifiers {
            ctrl: true,
            ..Default::default()
        },
        Modifiers {
            alt: true,
            ..Default::default()
        },
        Modifiers {
            meta: true,
            ..Default::default()
        },
    ] {
        assert_eq!(replay(&mut ui, &steps, modifiers, true), 2);
    }
    let owner = Arc::new(());
    assert_ne!(ui.tree.hit_test(root, POINT), Some(root));
    ui.tree
        .set_authored_event_handlers(root, &[(EventKind::Wheel, 42)], Arc::downgrade(&owner));
    for ctrl in [false, true] {
        assert_eq!(
            replay(
                &mut ui,
                &steps,
                Modifiers {
                    ctrl,
                    ..Default::default()
                },
                true
            ),
            2
        );
        let handlers: Vec<_> = ui
            .tree
            .take_authored_events()
            .into_iter()
            .map(|(_, event)| event.handler)
            .collect();
        assert_eq!(handlers, [42, 42]);
    }
}

#[test]
fn shift_splits_diagonal_samples_when_the_dominant_axis_changes() {
    let (mut ui, _, _) = scrollers(false);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    assert_eq!(replay(&mut ui, &[[1.0, 5.0], [5.0, 1.0]], shift, true), 2);
    assert_eq!(replay(&mut ui, &[[1.0, 5.0], [2.0, 3.0]], shift, true), 1);
}

#[test]
fn a_scroll_boundary_excludes_only_listeners_above_it() {
    let (mut ui, inner, outer) = scrollers(true);
    let handler = [(EventKind::Wheel, fret_core::ActionId(7))];
    ui.tree.set_event_actions(outer, &handler);
    assert!(has_discrete_wheel_consumer(&ui, POINT));
    ui.tree
        .node_mut(inner)
        .unwrap()
        .edit_style(|style| style.stop_scroll = true)
        .unwrap();
    assert!(!has_discrete_wheel_consumer(&ui, POINT));
    ui.tree.set_event_actions(inner, &handler);
    assert!(has_discrete_wheel_consumer(&ui, POINT));
}
