use fret_canvas::{
    MagneticSnap1D, SnapGrid, ViewPanner, ViewportGesture, ViewportGesturePolicy,
    decode_viewport_gesture, pane_contains, pane_local_point,
};
use fret_core::{InputEvent, Modifiers, PointerButton, PointerId, ScrollPhase};
use fret_render::Rect;

const PANE: Rect = Rect::new(10.0, 20.0, 200.0, 100.0);
const CURSOR: [f32; 2] = [40.0, 80.0];

fn view() -> ViewPanner {
    ViewPanner::new(PANE, 0.5, 4.0).unwrap()
}

fn pinch(position: [f32; 2], delta: f64, phase: ScrollPhase) -> InputEvent {
    InputEvent::Pinch {
        pointer: PointerId::Mouse,
        position,
        delta,
        phase,
    }
}

fn scroll(delta: [f32; 2], modifiers: Modifiers, phase: Option<ScrollPhase>) -> InputEvent {
    let id = PointerId::Mouse;
    match phase {
        Some(phase) => InputEvent::TrackpadScroll {
            id,
            point: CURSOR,
            delta,
            modifiers,
            phase,
        },
        None => InputEvent::Wheel {
            id,
            point: CURSOR,
            delta,
            modifiers,
        },
    }
}

fn apply(view: &mut ViewPanner, event: InputEvent, ms: u64) -> bool {
    view.apply_viewport_gesture(
        &event,
        Modifiers::default(),
        ms * 1_000_000,
        ViewportGesturePolicy::default(),
    )
}

#[test]
fn surface_hits_include_far_edges_but_local_and_panner_hits_exclude_them() {
    assert_eq!(pane_local_point(PANE, [10.0, 20.0]), Some([0.0; 2]));
    assert_eq!(pane_local_point(PANE, CURSOR), Some([30.0, 60.0]));
    for point in [[210.0, 20.0], [10.0, 120.0], [210.0, 120.0]] {
        assert!(pane_contains(PANE, point));
        assert_eq!(pane_local_point(PANE, point), None);
        let event = pinch(point, 0.1, ScrollPhase::Started);
        assert!(
            decode_viewport_gesture(&event, Modifiers::default(), PANE, Default::default())
                .is_some()
        );
        assert!(!apply(&mut view(), event, 0));
    }
    for point in [[f32::NAN, 30.0], [10.0, f32::INFINITY], [9.0, 20.0]] {
        assert!(!pane_contains(PANE, point));
        assert_eq!(pane_local_point(PANE, point), None);
    }
    for width in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let pane = Rect::new(10.0, 20.0, width, 100.0);
        assert!(!pane_contains(pane, CURSOR));
        assert_eq!(pane_local_point(pane, CURSOR), None);
    }
    assert!(!pane_contains(
        Rect::new(f32::MAX, 0.0, f32::MAX, 1.0),
        [f32::MAX, 0.0]
    ));
}

#[test]
fn decode_combines_modifiers_and_only_folds_vertical_wheel_pan() {
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let mut policy = ViewportGesturePolicy::default();
    policy.wheel_pinch_ratio = 50.0;
    for phase in [None, Some(ScrollPhase::Moved)] {
        let event = scroll([0.0, -25.0], shift, phase);
        assert_eq!(
            decode_viewport_gesture(&event, ctrl, PANE, policy),
            Some(ViewportGesture::Zoom {
                anchor: CURSOR,
                factor: 0.5_f64.exp(),
                phase,
                secondary_axis: true,
            })
        );
        let expected = if phase.is_some() {
            [0.0, -25.0]
        } else {
            [-25.0, 0.0]
        };
        assert_eq!(
            decode_viewport_gesture(&event, Modifiers::default(), PANE, policy),
            Some(ViewportGesture::Pan {
                delta: expected,
                phase
            })
        );
        let both = scroll([3.0, 5.0], Modifiers::default(), phase);
        assert_eq!(
            decode_viewport_gesture(&both, shift, PANE, policy),
            Some(ViewportGesture::Pan {
                delta: [3.0, 5.0],
                phase
            })
        );
    }
    let event = scroll([0.0, 8.0], ctrl, None);
    for ratio in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        policy.wheel_pinch_ratio = ratio;
        assert!(decode_viewport_gesture(&event, shift, PANE, policy).is_none());
    }
    policy.ctrl_wheel_zooms = false;
    policy.shift_wheel_folds_horizontal = false;
    assert_eq!(
        decode_viewport_gesture(&event, shift, PANE, policy),
        Some(ViewportGesture::Pan {
            delta: [0.0, 8.0],
            phase: None
        })
    );
}

#[test]
fn decoder_rejects_invalid_input_and_preserves_continuous_end_samples() {
    let host = Modifiers {
        alt: true,
        ..Default::default()
    };
    let decode = |event| decode_viewport_gesture(&event, host, PANE, Default::default());
    for event in [
        InputEvent::WindowFocus(false),
        pinch(CURSOR, f64::NAN, ScrollPhase::Moved),
        pinch(CURSOR, 1.0, ScrollPhase::Cancelled),
        pinch([0.0; 2], 1.0, ScrollPhase::Started),
        scroll([1.0; 2], host, Some(ScrollPhase::Cancelled)),
        scroll([1.0, f32::INFINITY], host, Some(ScrollPhase::Moved)),
        scroll([f32::NAN, 1.0], host, None),
        scroll([0.0; 2], host, None),
    ] {
        assert!(decode(event).is_none());
    }
    assert_eq!(
        decode(pinch(CURSOR, 0.0, ScrollPhase::Ended)),
        Some(ViewportGesture::Zoom {
            anchor: CURSOR,
            factor: 1.0,
            phase: Some(ScrollPhase::Ended),
            secondary_axis: true,
        })
    );
}

#[test]
fn trackpad_coasts_until_cancelled_and_wheel_pan_has_no_inertia() {
    let mut view = view();
    let trackpad = |delta, phase| scroll(delta, Default::default(), Some(phase));
    assert!(apply(
        &mut view,
        trackpad([2.0, 0.0], ScrollPhase::Started),
        0
    ));
    assert!(apply(
        &mut view,
        trackpad([4.0, 0.0], ScrollPhase::Moved),
        10
    ));
    assert!(apply(&mut view, trackpad([0.0; 2], ScrollPhase::Ended), 20));
    assert_eq!(view.center(), [6.0, 0.0]);
    assert!(view.tick(0.016));
    let x = view.center()[0];
    assert!(x > 6.0);
    assert!(apply(
        &mut view,
        trackpad([42.0; 2], ScrollPhase::Cancelled),
        21
    ));
    assert!(!view.is_animating());
    assert_eq!(view.center(), [x, 0.0]);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    assert!(apply(&mut view, scroll([0.0, 2.0], shift, None), 30));
    assert_eq!(view.center(), [x + 2.0, 0.0]);
    assert!(!view.is_animating());
}

#[test]
fn pinch_tracks_focal_drift_rolls_back_and_rebounds_on_release() {
    let mut view = view();
    let anchor = view.screen_to_data(CURSOR.map(f64::from));
    assert!(apply(
        &mut view,
        pinch(CURSOR, 0.0, ScrollPhase::Started),
        0
    ));
    let moved = [60.0, 90.0];
    assert!(apply(&mut view, pinch(moved, 0.5, ScrollPhase::Moved), 1));
    assert_eq!(view.screen_to_data(moved.map(f64::from)), anchor);
    assert!(apply(
        &mut view,
        pinch([0.0; 2], f64::NAN, ScrollPhase::Cancelled),
        2
    ));
    assert_eq!((view.center(), view.zoom()), ([0.0; 2], 1.0));
    assert!(!view.is_pinching());
    assert!(apply(&mut view, pinch(CURSOR, 3.0, ScrollPhase::Moved), 3));
    assert!(view.zoom() > 4.0);
    assert!(apply(&mut view, pinch(CURSOR, 0.0, ScrollPhase::Ended), 4));
    assert!(!view.is_pinching() && view.is_animating());
    assert!(!view.tick(2.0));
    assert_eq!(view.zoom(), 4.0);
    assert_eq!(view.screen_to_data(CURSOR.map(f64::from)), anchor);
}

#[test]
fn ctrl_wheel_glides_while_precision_zoom_is_immediate() {
    let mut view = view();
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let anchor = view.screen_to_data(CURSOR.map(f64::from));
    assert!(apply(&mut view, scroll([0.0, -50.0], ctrl, None), 0));
    assert_eq!(view.zoom(), 1.0);
    assert!(view.is_animating());
    assert!(!view.tick(2.0));
    assert!((view.zoom() - 0.5_f64.exp()).abs() < 1e-12);
    assert_eq!(view.screen_to_data(CURSOR.map(f64::from)), anchor);
    assert!(apply(
        &mut view,
        scroll([0.0, 50.0], ctrl, Some(ScrollPhase::Started)),
        1
    ));
    assert!(view.is_pinching());
    assert!((view.zoom() - 1.0).abs() < 1e-12);
    // Ctrl may be released before the platform sends its final zero displacement.
    assert!(apply(
        &mut view,
        scroll([0.0; 2], Default::default(), Some(ScrollPhase::Ended)),
        2
    ));
    assert!(!view.is_pinching());
}

#[test]
fn framing_fits_uniformly_and_handles_points_lines_and_limits() {
    let mut view = view();
    assert!(view.fit_rect(Rect::new(-10.0, 30.0, 60.0, 20.0), 10.0));
    assert_eq!((view.center(), view.zoom()), ([20.0, 40.0], 3.0));
    assert_eq!(view.data_to_screen([-10.0, 30.0]), [20.0, 40.0]);
    assert!(view.fit_rect(Rect::new(1.0, 2.0, 0.0, 40.0), 10.0));
    assert_eq!(view.zoom(), 2.0);
    assert!(view.fit_rect(Rect::new(3.0, 4.0, 0.0, 0.0), 0.0));
    assert_eq!((view.center(), view.zoom()), ([3.0, 4.0], 2.0));
    assert!(view.fit_rect(Rect::new(0.0, 0.0, 2.0, 0.0), 0.0));
    assert_eq!(view.zoom(), 4.0);
    assert!(view.set_pan_bounds(Some(Rect::new(0.0, 0.0, 10.0, 15.0))));
    assert!(view.fit_rect(Rect::new(0.0, -600.0, 500.0, 500.0), 0.0));
    assert_eq!((view.center(), view.zoom()), ([10.0, 0.0], 0.5));
}

#[test]
fn rejected_fits_preserve_motion_and_capture_while_success_stops_every_session() {
    let mut view = view();
    assert!(view.zoom_wheel_glided([20.0, 40.0], 30.0));
    for padding in [-1.0, 50.0, f64::NAN, f64::INFINITY] {
        assert!(!view.fit_rect(PANE, padding));
    }
    for width in [-1.0, f32::NAN, f32::INFINITY] {
        assert!(!view.fit_rect(Rect::new(0.0, 0.0, width, 2.0), 0.0));
    }
    assert!(!view.fit_rect(Rect::new(f32::MAX, 0.0, 1.0, 1.0), 0.0));
    assert!(view.is_animating());
    assert_eq!((view.center(), view.zoom()), ([0.0; 2], 1.0));
    assert!(view.fit_rect(PANE, 0.0));
    assert!(!view.is_animating());
    assert!(view.begin_pan(PointerId::Mouse, PointerButton::Middle, [40.0, 80.0], false));
    assert!(!view.fit_rect(Rect::default(), 0.0));
    assert!(!apply(
        &mut view,
        pinch(CURSOR, 0.5, ScrollPhase::Started),
        0
    ));
    assert_eq!(view.center(), [110.0, 70.0]);
    assert!(view.cancel_pan(PointerId::Mouse));
    assert!(apply(
        &mut view,
        pinch(CURSOR, 3.0, ScrollPhase::Started),
        1
    ));
    assert!(view.fit_rect(Rect::default(), 0.0));
    assert!(!view.is_pinching() && !view.is_animating());
    assert_eq!(view.zoom(), 4.0);
    for (phase, ms) in [
        (ScrollPhase::Started, 2),
        (ScrollPhase::Moved, 12),
        (ScrollPhase::Ended, 22),
    ] {
        assert!(apply(
            &mut view,
            scroll([2.0; 2], Default::default(), Some(phase)),
            ms
        ));
    }
    assert!(view.is_animating());
    assert!(view.fit_rect(PANE, 0.0));
    assert!(!view.tick(0.1));
    assert_eq!(view.center(), [110.0, 70.0]);
}

#[test]
fn interval_snap_preserves_invalid_inputs_and_canonicalizes_zero() {
    let grid = SnapGrid::new(0.5).unwrap();
    for (raw, expected) in [
        (0.25, 0.5),
        (-0.25, -0.5),
        (-0.1, 0.0),
        (f64::MAX, f64::MAX),
    ] {
        assert_eq!(SnapGrid::snap_interval(raw, grid.step()), expected);
        assert_eq!(grid.snap(raw), expected);
    }
    assert!(grid.snap(-0.1).is_sign_positive());
    assert!(grid.snap(f64::NAN).is_nan());
    assert_eq!(grid.snap(f64::INFINITY), f64::INFINITY);
    for step in [f64::NAN, f64::INFINITY, 0.0, -0.5, f64::from_bits(1)] {
        assert_eq!(SnapGrid::snap_interval(1.25, step), 1.25);
    }
}

#[test]
fn screen_snap_rounds_outward_and_breaks_ulp_ties_by_priority_then_target() {
    let snap = MagneticSnap1D::new(1.0, 10.0, 1.0);
    let [start, end] = snap.search_range().unwrap();
    assert!(start < 0.9 && end > 1.1);
    // The right distance rounds above one pixel, the left slightly below.
    for pair in [[(0.9, 1), (1.1, 0)], [(1.1, 0), (0.9, 1)]] {
        let mut ranked = snap;
        let mut tied = snap;
        for (target, rank) in pair {
            ranked.consider(target, rank);
            tied.consider(target, 1);
        }
        assert_eq!(ranked.finish(), 1.1);
        assert_eq!(tied.finish(), 0.9);
        ranked.consider(1.01, 3);
        ranked.consider_if(1.08, 0, || {
            panic!("a losing candidate must skip domain checks")
        });
        ranked.consider_if(1.0, 0, || false);
        assert_eq!(ranked.finish(), 1.01);
    }
}

#[test]
fn magnets_reject_invalid_ranges_and_measure_extreme_scales_in_pixels() {
    for bad in [0.0, -1.0, f64::INFINITY, f64::NAN] {
        for mut snap in [
            MagneticSnap1D::new(1.0, bad, 1.0),
            MagneticSnap1D::new(1.0, 1.0, bad),
        ] {
            assert!(snap.search_range().is_none());
            snap.consider(1.01, 0);
            assert_eq!(snap.finish(), 1.0);
        }
    }
    for raw in [f64::INFINITY, f64::NAN, f64::MAX] {
        let snap = MagneticSnap1D::new(raw, 1.0, 1.0);
        assert!(snap.search_range().is_none());
        assert_eq!(snap.finish().to_bits(), raw.to_bits());
    }
    assert!(
        MagneticSnap1D::new(0.0, f64::MIN_POSITIVE, 10.0)
            .search_range()
            .is_none()
    );
    for zoom in [1e-300, 1.0, 1e300] {
        let mut snap = MagneticSnap1D::new(0.0, zoom, 1.0);
        for invalid in [f64::INFINITY, f64::NAN, 1.000001 / zoom] {
            snap.consider(invalid, 0);
        }
        assert_eq!(snap.finish(), 0.0);
        snap.consider(1.0 / zoom, 1);
        assert_eq!(snap.finish(), 1.0 / zoom);
    }
}

#[test]
fn terminal_events_only_close_their_own_continuous_source() {
    let mut view = view();
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    let trackpad = |phase| scroll([0.0, -20.0], ctrl, Some(phase));
    assert!(!apply(&mut view, trackpad(ScrollPhase::Cancelled), 0));
    assert!(apply(
        &mut view,
        pinch(CURSOR, 0.25, ScrollPhase::Started),
        1
    ));
    for phase in [ScrollPhase::Ended, ScrollPhase::Cancelled] {
        assert!(!apply(&mut view, trackpad(phase), 2));
        assert!(view.is_pinching());
    }
    assert!(apply(
        &mut view,
        pinch([0.0; 2], 0.0, ScrollPhase::Ended),
        3
    ));
    assert!(!view.is_pinching());
    let before = (view.zoom(), view.center());
    assert!(apply(&mut view, trackpad(ScrollPhase::Started), 4));
    for phase in [ScrollPhase::Ended, ScrollPhase::Cancelled] {
        assert!(!apply(&mut view, pinch(CURSOR, 0.25, phase), 5));
        assert!(view.is_pinching());
    }
    assert!(apply(&mut view, trackpad(ScrollPhase::Cancelled), 6));
    assert_eq!(before, (view.zoom(), view.center()));
}

#[test]
fn out_of_pane_scroll_termination_does_not_steal_or_stop_coasting_inertia() {
    let mut view = view();
    let policy = ViewportGesturePolicy::default();
    let inside = |delta, phase| InputEvent::TrackpadScroll {
        id: PointerId::Mouse,
        point: CURSOR,
        delta,
        modifiers: Modifiers::default(),
        phase,
    };
    assert!(view.apply_viewport_gesture(
        &inside([12.0, 0.0], ScrollPhase::Started),
        Modifiers::default(),
        0,
        policy
    ));
    assert!(view.apply_viewport_gesture(
        &inside([24.0, 0.0], ScrollPhase::Moved),
        Modifiers::default(),
        10_000_000,
        policy
    ));
    assert!(view.apply_viewport_gesture(
        &inside([24.0, 0.0], ScrollPhase::Ended),
        Modifiers::default(),
        20_000_000,
        policy
    ));
    assert!(view.is_animating(), "expected coasting inertia after Ended");
    for phase in [ScrollPhase::Ended, ScrollPhase::Cancelled] {
        let outside = InputEvent::TrackpadScroll {
            id: PointerId::Mouse,
            point: [0.0, 0.0],
            delta: [0.0, 0.0],
            modifiers: Modifiers::default(),
            phase,
        };
        assert!(!view.apply_viewport_gesture(&outside, Modifiers::default(), 25_000_000, policy));
        assert!(
            view.is_animating(),
            "out-of-pane {phase:?} must preserve coasting"
        );
    }
    // In-pane Cancelled still stops coasting inertia cleanly.
    assert!(view.apply_viewport_gesture(
        &inside([0.0, 0.0], ScrollPhase::Cancelled),
        Modifiers::default(),
        30_000_000,
        policy
    ));
    assert!(!view.is_animating());
}

#[test]
fn ctrl_pressed_before_trackpad_pan_end_finishes_pan_with_inertia() {
    let mut view = view();
    let policy = ViewportGesturePolicy::default();
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    assert!(view.apply_viewport_gesture(
        &scroll(
            [12.0, 0.0],
            Modifiers::default(),
            Some(ScrollPhase::Started)
        ),
        Modifiers::default(),
        0,
        policy,
    ));
    assert!(view.apply_viewport_gesture(
        &scroll([24.0, 0.0], Modifiers::default(), Some(ScrollPhase::Moved)),
        Modifiers::default(),
        10_000_000,
        policy,
    ));
    let before = view.center();
    assert!(view.apply_viewport_gesture(
        &scroll([24.0, 0.0], ctrl, Some(ScrollPhase::Ended)),
        ctrl,
        20_000_000,
        policy,
    ));
    assert!(view.center()[0] > before[0], "final pan delta must apply");
    assert!(
        view.is_animating(),
        "pan inertia must launch even when Ctrl is held on Ended"
    );
}

#[test]
fn device_and_pointer_aware_gestures_reject_stale_contact_terminations() {
    use fret_core::InputDeviceId;
    let mut view = view();
    let policy = ViewportGesturePolicy::default();
    let dev_a = InputDeviceId(1);
    let dev_b = InputDeviceId(2);
    let touch_1 = PointerId::Touch(1);
    let touch_2 = PointerId::Touch(2);
    assert!(view.apply_viewport_gesture_for_device(
        dev_a,
        &InputEvent::Pinch {
            pointer: touch_1,
            position: CURSOR,
            delta: 0.2,
            phase: ScrollPhase::Started,
        },
        Modifiers::default(),
        0,
        policy,
    ));
    assert!(view.apply_viewport_gesture_for_device(
        dev_b,
        &InputEvent::Pinch {
            pointer: touch_2,
            position: CURSOR,
            delta: 0.15,
            phase: ScrollPhase::Started,
        },
        Modifiers::default(),
        1,
        policy,
    ));
    // Stale Touch(1) on dev_a must not cancel or end dev_b/Touch(2)'s active pinch.
    for phase in [ScrollPhase::Cancelled, ScrollPhase::Ended] {
        assert!(!view.apply_viewport_gesture_for_device(
            dev_a,
            &InputEvent::Pinch {
                pointer: touch_1,
                position: CURSOR,
                delta: 0.0,
                phase,
            },
            Modifiers::default(),
            2,
            policy,
        ));
        assert!(view.is_pinching());
    }
    assert!(view.apply_viewport_gesture_for_device(
        dev_b,
        &InputEvent::Pinch {
            pointer: touch_2,
            position: [0.0, 0.0],
            delta: 0.0,
            phase: ScrollPhase::Ended,
        },
        Modifiers::default(),
        3,
        policy,
    ));
    assert!(!view.is_pinching());
}

#[test]
fn magnetic_snap_is_permutation_invariant_and_handles_high_zoom_tolerance_edges() {
    let candidates = [0.9499999999999973_f64, 0.9499999999999986_f64, 1.05_f64];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for order in perms {
        let mut snap = MagneticSnap1D::new(1.0, 100.0, 6.0);
        for idx in order {
            snap.consider(candidates[idx], 2);
        }
        assert_eq!(snap.finish(), 1.05, "order={order:?}");
    }
    // Cross-priority tie within epsilon prefers lower priority regardless of order.
    for pair in [[(0, 1.05), (2, 0.95)], [(2, 0.95), (0, 1.05)]] {
        let mut snap = MagneticSnap1D::new(1.0, 100.0, 6.0);
        for (prio, target) in pair {
            snap.consider(target, prio);
        }
        assert_eq!(snap.finish(), 1.05, "pair={pair:?}");
    }
    // High-zoom tolerance-edge marker at large origin (3600s @ 1e6 px/s, 6 px tolerance).
    let raw = 3600.0_f64 + 6.0 / 1.0e6;
    let mut snap = MagneticSnap1D::new(raw, 1.0e6, 6.0);
    snap.consider(3600.0, 0);
    assert_eq!(snap.finish(), 3600.0);
}

#[test]
fn pane_local_point_keeps_adjacent_fractional_f32_tiles_disjoint() {
    let left = Rect::new(1000.0, 0.0, 100.1, 10.0);
    let right = Rect::new(left.x + left.width, 0.0, 100.0, 10.0);
    let shared_x = left.x + left.width;
    assert_eq!(pane_local_point(left, [shared_x, 5.0]), None);
    assert_eq!(pane_local_point(right, [shared_x, 5.0]), Some([0.0, 5.0]));
    let inside_left = shared_x.next_down();
    let local = pane_local_point(left, [inside_left, 5.0]).unwrap();
    assert!(local[0] >= 0.0 && local[0] < left.width);
    assert_eq!(pane_local_point(right, [inside_left, 5.0]), None);
}
