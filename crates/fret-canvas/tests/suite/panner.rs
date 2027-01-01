use fret_canvas::{GridAxis, MAX_GRID_LINES, ViewPanner};
use fret_core::{InputDeviceId, KeyCode, PointerButton, PointerId};
use fret_render::Rect;

#[test]
fn rejects_views_that_cannot_distinguish_adjacent_pixels() {
    let mut view = ViewPanner::new(Rect::new(0.0, 0.0, 100.0, 100.0), 1.0, 1e6).unwrap();
    assert!(view.set_view([1e12, -1e12], 1.0));
    assert!(!view.set_view([1e12, -1e12], 1e6));
    assert!(!view.zoom_at([50.0; 2], 1e6));
    assert_eq!(view.center(), [1e12, -1e12]);
    assert_eq!(view.zoom(), 1.0);
    let center = view.screen_to_data([50.0, 50.0]);
    let neighbor = view.screen_to_data([51.0, 51.0]);
    assert!(center[0] < neighbor[0] && center[1] < neighbor[1]);
    assert!(view.set_view([0.0; 2], 1e6));
}

#[test]
fn an_overflowing_major_step_keeps_finite_minor_ticks() {
    let mut view = ViewPanner::new(Rect::new(0.0, 0.0, 120.0, 120.0), 1e-306, 1.0).unwrap();
    assert!(view.set_view([0.0; 2], 1e-306));
    let grid = view.grid();
    assert!(grid.minor_step().is_finite() && grid.major_step().is_infinite());
    for axis in [GridAxis::X, GridAxis::Y] {
        let ticks: Vec<_> = grid
            .ticks()
            .iter()
            .filter(|tick| tick.axis == axis)
            .collect();
        assert_eq!(ticks.len(), 3);
        assert!(
            ticks
                .iter()
                .all(|tick| !tick.major && tick.data.is_finite() && tick.screen.is_finite())
        );
        assert!((ticks[0].screen - 10.0).abs() < 1e-10);
        assert!((ticks[2].screen - 110.0).abs() < 1e-10);
    }
}

#[test]
fn captured_drag_claims_only_the_matching_pointer_and_button() {
    let mut view = ViewPanner::new(Rect::new(10.0, 20.0, 300.0, 200.0), 0.1, 10.0).unwrap();
    let mouse = PointerId::Mouse;
    let other = PointerId::Touch(1);
    let start = [50.0, 50.0];
    let outside = [400.0, 80.0];
    assert!(!view.begin_pan(mouse, PointerButton::Middle, [310.0, 25.0], false));
    assert!(!view.begin_pan(mouse, PointerButton::Primary, start, false));
    assert!(view.begin_pan(mouse, PointerButton::Middle, start, false));
    assert_eq!(view.captured_pointer(), Some(mouse));
    assert!(!view.begin_pan(other, PointerButton::Middle, start, false));
    assert!(!view.update_pan(other, outside));
    assert!(!view.end_pan(mouse, PointerButton::Primary));
    assert!(!view.zoom_wheel(start, 2.0));
    assert!(view.update_pan(mouse, outside));
    assert_eq!(view.center(), [-350.0, -30.0]);
    assert!(view.end_pan(mouse, PointerButton::Middle));
    assert!(!view.update_pan(mouse, outside));
    assert!(view.begin_pan(mouse, PointerButton::Primary, start, true));
    assert!(view.update_pan(mouse, [60.0, 55.0]));
    assert!(!view.cancel_pan(other));
    assert!(view.cancel_pan(mouse));
    assert_eq!(view.center(), [-350.0, -30.0]);
}

#[test]
fn two_mice_do_not_share_pan_motion_or_terminal_events() {
    let mut view = ViewPanner::new(Rect::new(0.0, 0.0, 100.0, 100.0), 0.1, 10.0).unwrap();
    let [owner, other] = [InputDeviceId(1), InputDeviceId(2)];
    let pointer = PointerId::Mouse;
    let middle = PointerButton::Middle;
    let start = [25.0, 25.0];
    let outside = [125.0, 40.0];
    assert!(view.begin_pan_for_device(owner, pointer, middle, start, false));
    assert!(!view.begin_pan_for_device(other, pointer, middle, start, false));
    assert!(!view.update_pan_for_device(other, pointer, outside));
    assert!(!view.finish_pan_for_device(other, pointer, middle, outside));
    assert!(!view.cancel_pan_for_device(other, pointer));
    assert!(!view.end_pan_for_device(other, pointer, middle));
    assert!(!view.update_pan(pointer, outside));
    assert_eq!(view.center(), [0.0; 2]);
    assert_eq!(view.captured_contact(), Some((owner, pointer)));
    assert!(view.update_pan_for_device(owner, pointer, [35.0, 30.0]));
    assert_eq!(view.center(), [-10.0, -5.0]);
    assert!(view.finish_pan_for_device(owner, pointer, middle, outside));
    assert_eq!(view.center(), [-100.0, -15.0]);
    assert!(view.begin_pan_for_device(other, pointer, middle, start, false));
    assert!(view.update_pan_for_device(other, pointer, outside));
    assert!(view.cancel_pan_for_device(other, pointer));
    assert_eq!(view.center(), [-100.0, -15.0]);
    assert_eq!(view.captured_contact(), None);
}

#[test]
fn wheel_and_pinch_keep_the_anchor_and_respect_zoom_and_pan_limits() {
    let mut view = ViewPanner::new(Rect::new(-10.0, -10.0, 200.0, 100.0), 0.25, 4.0).unwrap();
    let cursor = [50.0, 60.0];
    let data = view.screen_to_data(cursor);
    assert!(view.zoom_wheel(cursor, 50.0));
    assert!(view.zoom_pinch(cursor, 10.0));
    assert_eq!(view.zoom(), 4.0);
    assert_eq!(view.screen_to_data(cursor), data);
    assert_eq!(view.data_to_screen(data), cursor);
    assert!(view.zoom_wheel(cursor, -1e50));
    assert_eq!(view.zoom(), 0.25);
    assert_eq!(view.screen_to_data(cursor), data);
    assert!(!view.zoom_pinch([201.0, 0.0], 0.5));
    assert!(view.set_pan_bounds(Some(Rect::new(-5.0, -6.0, 10.0, 12.0))));
    assert!(view.set_view([1e20, -1e20], 1.0));
    assert_eq!(view.center(), [5.0, -6.0]);
}

#[test]
fn grid_is_nice_bounded_and_snaps_across_ten_orders_of_magnitude() {
    let pane = Rect::new(10.0, 20.0, 80_000.0, 40_000.0);
    let mut view = ViewPanner::new(pane, 1e-5, 1e5).unwrap();
    for exponent in -5..=5 {
        assert!(view.set_view([0.0; 2], 10.0_f64.powi(exponent)));
        let grid = view.grid();
        let nice = grid.minor_step() / 10.0_f64.powf(grid.minor_step().log10().floor());
        assert!(
            [1.0, 2.0, 5.0, 10.0]
                .iter()
                .any(|factor| (nice - factor).abs() < 1e-9)
        );
        assert_eq!(grid.major_step(), 5.0 * grid.minor_step());
        assert!(grid.ticks().len() > 50 && grid.ticks().len() <= MAX_GRID_LINES);
        for tick in grid.ticks() {
            let (min, max) = if tick.axis == GridAxis::X {
                (10.0, 80_010.0)
            } else {
                (20.0, 40_020.0)
            };
            assert!((min..=max).contains(&tick.screen));
            if tick.major {
                let parsed = tick.label.parse::<f64>().unwrap();
                assert!((parsed - tick.data).abs() < grid.minor_step() * 1e-4);
            } else {
                assert!(tick.label.is_empty());
            }
        }
        let step = grid.minor_step();
        assert_eq!(
            view.snap_to_grid([1.1 * step, -2.2 * step], false),
            [step, -2.0 * step]
        );
        assert_eq!(
            view.snap_to_grid([0.7 * grid.major_step(), -0.49 * grid.major_step()], true),
            [grid.major_step(), 0.0]
        );
    }
}

#[test]
fn major_labels_remain_distinct_far_from_the_grid_origin() {
    let mut view = ViewPanner::new(Rect::new(0.0, 0.0, 960.0, 960.0), 1.0, 100.0).unwrap();
    assert!(view.set_view([1e12, 1e12], 100.0));
    let grid = view.grid();
    let major: Vec<_> = grid
        .ticks()
        .iter()
        .filter(|tick| tick.major && tick.axis == GridAxis::X)
        .collect();
    assert!(major.len() >= 3);
    for tick in major {
        assert_eq!(tick.label.parse::<f64>().unwrap(), tick.data);
    }
}

#[test]
fn focused_f_fits_with_padding_and_handles_empty_and_degenerate_bounds() {
    let mut view = ViewPanner::new(Rect::new(0.0, 0.0, 200.0, 100.0), 0.1, 100.0).unwrap();
    let bounds = Some(Rect::new(100.0, 50.0, 40.0, 20.0));
    assert!(!view.fit_on_key(&KeyCode::Escape, bounds, 10.0));
    assert!(view.fit_on_key(&KeyCode::Character("F".into()), bounds, 10.0));
    assert_eq!(view.zoom(), 4.0);
    assert_eq!(view.data_to_screen([100.0, 50.0]), [20.0, 10.0]);
    assert_eq!(view.data_to_screen([140.0, 70.0]), [180.0, 90.0]);
    assert!(view.fit_to_bounds(Some(Rect::new(10.0, 10.0, 0.0, 10.0)), 10.0));
    assert_eq!(view.zoom(), 8.0);
    assert!(view.fit_to_bounds(Some(Rect::new(5.0, 10.0, 0.0, 0.0)), 5.0));
    assert_eq!(view.center(), [5.0, 10.0]);
    assert_eq!(view.zoom(), 8.0);
    assert!(!view.fit_to_bounds(None, 0.0));
    assert!(!view.fit_to_bounds(Some(Rect::new(f32::NAN, 0.0, 1.0, 1.0)), 0.0));
    assert!(!view.fit_to_bounds(bounds, 50.0));
    assert_eq!(view.data_to_screen([5.0, 10.0]), [100.0, 50.0]);
}
#[test]
fn axis_transform_zooms_and_labels_a_reversed_axis_in_screen_order() {
    use fret_canvas::AxisTransform;

    let mut axis = AxisTransform::new(0.0, 16.0, 1.0..=32.0)
        .unwrap()
        .reversed()
        .with_screen_origin(160.0);
    let anchor = axis.screen_to_domain(128.0);
    assert_eq!(anchor, 2.0);
    assert!(axis.zoom_at(128.0, 8.0));
    assert_eq!(axis.zoom(), 32.0);
    assert_eq!(axis.domain_to_screen(anchor), 128.0);
    assert!(axis.pan_by(32.0));
    assert_eq!(axis.domain_to_screen(anchor), 160.0);
    assert!(!axis.pan_by(f64::NAN));
    let mut single = axis.nice_ticks(150.0..170.0, 24.0, 1);
    assert_eq!(single.next().unwrap().domain, anchor);
    assert_eq!(single.next(), None);

    let ticks = axis.nice_ticks(0.0..400.0, 24.0, 32);
    let step = ticks.minor_step();
    assert_eq!(step, 1.0);
    let ticks: Vec<_> = ticks.collect();
    assert!(
        ticks
            .windows(2)
            .all(|pair| pair[0].screen < pair[1].screen && pair[0].domain > pair[1].domain)
    );
    let major: Vec<_> = ticks
        .into_iter()
        .filter(|tick| tick.major)
        .map(|tick| tick.label(step))
        .collect();
    assert_eq!(major, ["5", "0", "-5"]);
}

#[test]
fn axis_ticks_clip_overflowing_viewports_in_screen_order() {
    let axis = fret_canvas::AxisTransform::new(0.0, 1e-306, 1e-307..=1e-305).unwrap();
    for (axis, direction) in [(axis, 1.0), (axis.reversed(), -1.0)] {
        for range in [-200.0..100.0, -100.0..200.0, -1e6..1e6] {
            let ticks: Vec<_> = axis.nice_ticks(range.clone(), 24.0, 32).collect();
            assert!((5..=32).contains(&ticks.len()));
            assert!(ticks.iter().any(|tick| tick.domain == 0.0));
            assert!(
                ticks.iter().all(|tick| tick.domain.is_finite()
                    && (range.start..=range.end).contains(&tick.screen))
            );
            assert!(ticks.windows(2).all(|pair| pair[0].screen < pair[1].screen
                && direction * pair[0].domain < direction * pair[1].domain));
        }
        assert_eq!(axis.nice_ticks(-300.0..-200.0, 24.0, 32).next(), None);
    }
}

#[test]
fn axis_transform_recovers_finite_coordinates_after_intermediate_overflow() {
    use fret_canvas::AxisTransform;

    let mut axis = AxisTransform::new(-1e308, 1e-306, 1e-307..=1e-305).unwrap();
    assert!((axis.domain_to_screen(1e308) - 200.0).abs() < 1e-12);
    assert!((axis.screen_to_domain(200.0) / 1e308 - 1.0).abs() < 1e-14);
    assert!(axis.zoom_at(200.0, 1.25));
    assert!((axis.domain_to_screen(1e308) - 200.0).abs() < 1e-12);

    let axis = AxisTransform::new(0.0, 4.0, 4.0..=4.0)
        .unwrap()
        .reversed()
        .with_screen_origin(1e308);
    assert_eq!(axis.domain_to_screen(5e307), -1e308);
    assert_eq!(axis.screen_to_domain(-1e308), 5e307);

    let axis = AxisTransform::new(-1e308, 1e-306, 1e-306..=1e-306)
        .unwrap()
        .with_screen_origin(f64::MAX);
    assert_eq!(axis.domain_to_screen(1e308), f64::MAX);
}

#[test]
fn axis_transform_keeps_its_screen_origin_when_given_a_non_finite_origin() {
    use fret_canvas::AxisTransform;

    let axis = AxisTransform::new(4.0, 2.0, 1.0..=4.0)
        .unwrap()
        .with_screen_origin(10.0);
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(axis.with_screen_origin(invalid), axis);
    }
}

#[test]
fn axis_ticks_stay_strictly_ordered_near_domain_and_screen_precision_limits() {
    use fret_canvas::AxisTransform;

    let origin: f64 = 281_474_976_710_656.0;
    let axis = AxisTransform::new(origin, 1.0, 1.0..=1.0).unwrap();
    for (axis, direction) in [(axis, 1.0), (axis.reversed(), -1.0)] {
        for screen_origin in [0.0, origin] {
            let range = screen_origin - 1.0..screen_origin + 1.0;
            let ticks = axis
                .with_screen_origin(screen_origin)
                .nice_ticks(range.clone(), 0.05, 128);
            assert!(ticks.minor_step() >= origin.next_up() - origin);
            let ticks: Vec<_> = ticks.collect();
            assert!(ticks.len() >= 10);
            assert!(
                ticks
                    .iter()
                    .all(|tick| (range.start..=range.end).contains(&tick.screen))
            );
            assert!(ticks.windows(2).all(|pair| {
                pair[0].screen < pair[1].screen
                    && direction * pair[0].domain < direction * pair[1].domain
            }));
        }
    }
}

#[test]
fn b05_snap_grid_display_stride_never_moves_the_origin() {
    let grid = fret_canvas::SnapGrid::new(16.0).unwrap();
    let mut view = ViewPanner::new(Rect::new(7.0, 11.0, 1600.0, 900.0), 0.1, 16.0).unwrap();
    for zoom in [0.1, 1.0, 4.0, 16.0] {
        assert!(view.set_view([-15.25, 23.5], zoom));
        let lines: Vec<_> = view.grid_lines_for(Some(grid)).collect();
        assert!(lines.iter().any(|line| line.major));
        assert!(lines.iter().any(|line| !line.major));
        for line in lines {
            assert_eq!(line.data % 16.0, 0.0);
            assert_eq!(grid.snap(line.data), line.data);
            let axis = usize::from(line.axis == GridAxis::Y);
            assert_eq!(view.data_to_screen([line.data; 2])[axis], line.screen);
        }
    }
}

#[test]
fn fixed_grid_spans_subnormal_to_maximum_steps() {
    let mut view = ViewPanner::new(Rect::new(0.0, 0.0, 400.0, 300.0), 0.1, 10.0).unwrap();
    assert!(view.set_view([0.0; 2], 1.0));
    for step in [
        f64::from_bits(1),
        1e-310,
        f64::MIN_POSITIVE,
        1e307,
        f64::MAX,
    ] {
        let lines: Vec<_> = view
            .grid_lines_for(fret_canvas::SnapGrid::new(step))
            .collect();
        assert!(
            lines
                .iter()
                .all(|l| l.data.is_finite() && l.screen.is_finite())
        );
        for axis in [GridAxis::X, GridAxis::Y] {
            assert!(lines.iter().any(|l| l.axis == axis && l.data == 0.0));
            if step < 1.0 {
                assert!(
                    lines
                        .iter()
                        .any(|l| l.axis == axis && (12.0..24.0).contains(&l.data))
                );
            }
        }
    }
}

#[test]
fn zoom_pinch_is_exponential_symmetric_and_safe_on_negative_spikes() {
    let mut panner = ViewPanner::new(Rect::new(0.0, 0.0, 400.0, 300.0), 0.1, 10.0).unwrap();
    let cursor = [160.0, 110.0];
    let anchor_before = panner.screen_to_data(cursor);

    assert!(panner.zoom_pinch(cursor, 0.45));
    assert!((panner.zoom() - 0.45_f64.exp()).abs() < 1e-12);
    assert!(panner.zoom_pinch(cursor, -0.45));
    assert!((panner.zoom() - 1.0).abs() < 1e-12);
    let anchor_after = panner.screen_to_data(cursor);
    assert!((anchor_after[0] - anchor_before[0]).abs() < 1e-9);
    assert!((anchor_after[1] - anchor_before[1]).abs() < 1e-9);

    // Extreme negative spike (-5.0) stays strictly positive and clamps cleanly to min_zoom.
    assert!(panner.zoom_pinch(cursor, -5.0));
    assert!(panner.zoom() >= 0.1 && panner.zoom().is_finite());
}

#[test]
fn pinch_session_preserves_focal_anchor_and_rebounds_rubber_band_zoom() {
    let mut panner = ViewPanner::new(Rect::new(0.0, 0.0, 400.0, 300.0), 0.5, 4.0).unwrap();
    let start_cursor = [140.0, 90.0];
    let anchor_world = panner.screen_to_data(start_cursor);

    assert!(panner.begin_pinch(start_cursor));
    assert!(panner.is_pinching());

    // Simultaneous zoom + focal cursor drift must preserve the anchored world point to < 1e-6.
    let drifted_cursor = [185.0, 125.0];
    assert!(panner.update_pinch(drifted_cursor, 0.6));
    let projected = panner.data_to_screen(anchor_world);
    assert!(
        (projected[0] - drifted_cursor[0]).abs() < 1e-6
            && (projected[1] - drifted_cursor[1]).abs() < 1e-6,
        "focal anchor drifted: {projected:?} vs {drifted_cursor:?}"
    );

    // Overshoot past max_zoom (4.0) via rubber band, then rebound smoothly on end_pinch.
    assert!(panner.update_pinch(drifted_cursor, 2.0));
    assert!(
        panner.zoom() > 4.0,
        "expected rubber-band overshoot past max_zoom=4.0, got {}",
        panner.zoom()
    );
    assert!(panner.end_pinch());
    assert!(!panner.is_pinching());
    assert!(panner.is_animating());

    // Step 1/60s ticks until settled -> tick() returns false (WakeDemand::Parked).
    let mut steps = 0;
    while panner.tick(1.0 / 60.0) {
        steps += 1;
        assert!(steps < 300, "zoom rebound did not settle within 5s");
    }
    assert!(steps > 1, "rebound should animate across multiple frames");
    assert!((panner.zoom() - 4.0).abs() < 1e-4, "zoom={}", panner.zoom());

    // cancel_pinch restores pre-pinch center and zoom.
    let before_cancel_center = panner.center();
    let before_cancel_zoom = panner.zoom();
    assert!(panner.begin_pinch(start_cursor));
    assert!(panner.update_pinch(drifted_cursor, -0.5));
    assert!(panner.cancel_pinch());
    assert_eq!(panner.center(), before_cancel_center);
    assert_eq!(panner.zoom(), before_cancel_zoom);
}

#[test]
fn trackpad_pan_coasts_to_parked_and_reduced_motion_snaps_instantly() {
    use fret_canvas::ViewportPhysicsConfig;
    use fret_core::ScrollPhase;

    let mut panner = ViewPanner::new(Rect::new(0.0, 0.0, 400.0, 300.0), 0.25, 8.0).unwrap();
    let t0 = 1_000_000_000_u64;
    assert!(panner.pan_trackpad([10.0, 4.0], ScrollPhase::Started, t0));
    assert!(panner.pan_trackpad([12.0, 5.0], ScrollPhase::Moved, t0 + 16_000_000));
    assert!(panner.pan_trackpad([12.0, 5.0], ScrollPhase::Moved, t0 + 32_000_000));
    let at_release = panner.center();
    assert!(panner.pan_trackpad([0.0, 0.0], ScrollPhase::Ended, t0 + 40_000_000));
    assert!(panner.is_animating());

    let mut steps = 0;
    while panner.tick(1.0 / 60.0) {
        steps += 1;
        assert!(steps < 300, "inertial coasting did not settle");
    }
    assert!(steps > 2);
    assert!(panner.center()[0] > at_release[0]);
    assert!(!panner.is_animating());

    // Smooth wheel glide animates normally, then snaps immediately when reduced_motion is true.
    let cursor = [200.0, 150.0];
    assert!(panner.zoom_wheel_glided(cursor, 60.0));
    assert!(panner.is_animating());
    let mut glide_steps = 0;
    while panner.tick(1.0 / 60.0) {
        glide_steps += 1;
        assert!(glide_steps < 300);
    }
    assert!(glide_steps > 1);
    let zoomed_after_glide = panner.zoom();
    assert!(zoomed_after_glide > 1.5);

    // Enable reduced_motion: zoom_wheel_glided snaps immediately with zero active ticks.
    let mut reduced = ViewportPhysicsConfig::default();
    reduced.reduced_motion = true;
    panner.set_physics(reduced);
    assert!(panner.zoom_wheel_glided(cursor, -60.0));
    assert!(!panner.is_animating());
    assert!(!panner.tick(1.0 / 60.0));
    assert!((panner.zoom() - 1.0).abs() < 1e-6);
}

#[test]
fn zoom_glide_converges_to_parked_at_extreme_coordinates_where_valid_center_rejects_zoom() {
    let mut panner = ViewPanner::new(Rect::new(0.0, 0.0, 100.0, 100.0), 0.25, 8.0).unwrap();
    let huge_x = (1_u64 << 51) as f64;
    assert!(panner.set_view([huge_x, 0.0], 1.0));
    // Target zoom = 4.0 (rejected by valid_center once zoom >= 2.0 at x = 2^51).
    assert!(panner.zoom_wheel_glided([50.0, 50.0], 138.629436));
    assert!(panner.is_animating());

    let mut steps = 0;
    while panner.tick(1.0 / 60.0) {
        steps += 1;
        assert!(
            steps < 120,
            "zoom glide spun past 2s at extreme coordinate: zoom={}",
            panner.zoom()
        );
    }
    assert!(!panner.is_animating());
    assert!(panner.zoom().is_finite() && panner.zoom() >= 1.0 && panner.zoom() < 2.0);
    assert_eq!(panner.center()[0], huge_x);
}

#[test]
fn velocity_tracker_window_truncation_coalescing_wraparound_and_out_of_order() {
    use fret_canvas::VelocityTracker;

    // 1. Audit counterexample: 0 ms (0 px), 110 ms (10 px), 120 ms (10 px) -> ONLY [110..120 ms]
    // is inside the 100 ms window, so velocity MUST be 10 px / 10 ms = 1000 px/s (NOT 2000 px/s).
    let mut tracker = VelocityTracker::default();
    tracker.record([0.0, 0.0], 0);
    tracker.record([10.0, 0.0], 110_000_000);
    tracker.record([10.0, 0.0], 120_000_000);
    let v = tracker.velocity(120_000_000);
    assert!(
        (v[0] - 1000.0).abs() < 1e-6 && v[1] == 0.0,
        "expected 1000 px/s, got {v:?}"
    );

    // 2. Duplicate timestamps coalesce cleanly.
    tracker.reset();
    tracker.record([0.0, 0.0], 10_000_000);
    tracker.record([4.0, 2.0], 20_000_000);
    tracker.record([6.0, 3.0], 20_000_000);
    let v_dup = tracker.velocity(20_000_000);
    assert!(
        (v_dup[0] - 1000.0).abs() < 1e-6 && (v_dup[1] - 500.0).abs() < 1e-6,
        "expected [1000, 500], got {v_dup:?}"
    );

    // 3. Ring buffer wraparound (> 8 samples) preserves exact velocity.
    tracker.reset();
    for i in 0..12_u64 {
        tracker.record([8.0, -4.0], i * 10_000_000);
    }
    let v_wrap = tracker.velocity(110_000_000);
    assert!(
        (v_wrap[0] - 800.0).abs() < 1e-6 && (v_wrap[1] + 400.0).abs() < 1e-6,
        "expected [800, -400] across wraparound, got {v_wrap:?}"
    );

    // 4. Out-of-order timestamp resets cleanly instead of corrupting span/total.
    tracker.record([100.0, 0.0], 50_000_000);
    assert_eq!(tracker.velocity(50_000_000), [0.0, 0.0]);
    tracker.record([5.0, 0.0], 60_000_000);
    let v_reset = tracker.velocity(60_000_000);
    assert!(
        (v_reset[0] - 500.0).abs() < 1e-6,
        "expected 500 px/s after out-of-order reset, got {v_reset:?}"
    );
}

#[test]
fn viewport_motion_interruption_clamps_rebound_cancels_stale_glide_and_handles_tiny_min_zoom() {
    use fret_canvas::ViewportPhysicsConfig;
    use fret_core::{PointerButton, PointerId, ScrollPhase};

    // 1. begin_pan during zoom rebound MUST clamp out-of-bounds zoom instead of leaving it > max_zoom!
    let mut panner = ViewPanner::new(Rect::new(0.0, 0.0, 400.0, 300.0), 0.5, 4.0).unwrap();
    assert!(panner.begin_pinch([200.0, 150.0]));
    assert!(panner.update_pinch([200.0, 150.0], 3.0));
    assert!(panner.zoom() > 4.0);
    assert!(panner.end_pinch());
    assert!(panner.is_animating());
    assert!(panner.begin_pan(
        PointerId::Mouse,
        PointerButton::Middle,
        [200.0, 150.0],
        false
    ));
    assert!(panner.end_pan(PointerId::Mouse, PointerButton::Middle));
    assert!(
        panner.zoom() <= 4.0,
        "begin_pan must clamp out-of-bounds rebound zoom, got {}",
        panner.zoom()
    );
    assert!(!panner.is_animating());

    // 2. pan_trackpad during zoom_wheel_glided MUST cancel stale glide anchor so tick() never overwrites pan!
    let mut panner = ViewPanner::new(Rect::new(0.0, 0.0, 400.0, 300.0), 0.25, 8.0).unwrap();
    assert!(panner.zoom_wheel_glided([100.0, 100.0], 100.0));
    assert!(panner.tick(1.0 / 60.0));
    let before_pan = panner.center();
    assert!(panner.pan_trackpad([40.0, 20.0], ScrollPhase::Started, 1_000_000_000));
    let after_pan = panner.center();
    assert!(after_pan[0] > before_pan[0] && after_pan[1] > before_pan[1]);
    assert!(panner.pan_trackpad([0.0, 0.0], ScrollPhase::Ended, 1_016_000_000));
    assert!(!panner.tick(1.0 / 60.0));
    assert_eq!(
        panner.center(),
        after_pan,
        "stale wheel glide anchor must not overwrite trackpad pan on tick()"
    );

    // 3. Tiny min_zoom (1e-20): real relative undershoot still rebounds instead of hitting absolute EPSILON!
    let mut tiny = ViewPanner::new(Rect::new(0.0, 0.0, 400.0, 300.0), 1e-20, 1e-18).unwrap();
    assert!(tiny.set_view([0.0, 0.0], 1e-20));
    assert!(tiny.begin_pinch([200.0, 150.0]));
    assert!(tiny.update_pinch([200.0, 150.0], -1.0));
    assert!(tiny.zoom() < 1e-20);
    assert!(tiny.end_pinch());
    assert!(
        tiny.is_animating(),
        "undershoot below tiny min_zoom=1e-20 must trigger rebound"
    );
    // Mid-flight reduced_motion toggle settles immediately to min_zoom!
    let mut reduced = ViewportPhysicsConfig::default();
    reduced.reduced_motion = true;
    tiny.set_physics(reduced);
    assert!(!tiny.is_animating());
    assert!((tiny.zoom() - 1e-20).abs() <= 1e-32);
}

#[test]
fn immediate_zoom_supersedes_a_pending_glide_even_at_a_limit() {
    let mut view = ViewPanner::new(Rect::new(0., 0., 100., 100.), 0.1, 4.0).unwrap();
    for factor in [2.0, 4.0, 1.0] {
        assert!(view.zoom_wheel_glided([25., 25.], -30.0));
        assert!(view.is_animating());
        assert!(!view.zoom_at([-1., 0.], factor));
        assert!(view.is_animating());
        assert!(view.zoom_at([75., 75.], factor));
        let state = (view.center(), view.zoom());
        assert!(!view.tick(0.5));
        assert_eq!((view.center(), view.zoom()), state);
    }
}

#[test]
fn setting_or_fitting_a_view_discards_the_pinch_anchor_only_on_success() {
    let mut view = ViewPanner::new(Rect::new(0., 0., 100., 100.), 0.1, 4.0).unwrap();
    for fit in [false, true] {
        assert!(view.begin_pinch([20., 20.]));
        assert!(!view.set_view([f64::NAN; 2], 1.0));
        assert!(view.is_pinching());
        if fit {
            assert!(view.fit_to_bounds(Some(Rect::new(0., 0., 2000., 2000.)), 10.));
            assert_eq!(view.zoom(), 0.1);
        } else {
            assert!(view.set_view([45., 50.], 2.0));
        }
        let state = (view.center(), view.zoom());
        assert!(!view.is_pinching());
        assert!(!view.update_pinch([30., 30.], 0.1));
        assert_eq!((view.center(), view.zoom()), state);
    }
}

#[test]
fn pan_constraints_preserve_active_gestures_and_reanchor_a_clamped_pinch() {
    let mut view = ViewPanner::new(Rect::new(0., 0., 100., 100.), 0.1, 4.0).unwrap();
    let cursor = [25., 25.];
    let bounds = Some(Rect::new(10., 10., 100., 100.));
    assert!(view.begin_pinch(cursor));
    assert!(view.set_pan_bounds(None));
    assert!(view.update_pinch(cursor, 3.0));
    let zoom = view.zoom();
    assert!(zoom > 4.0);
    assert!(view.set_pan_bounds(bounds));
    assert_eq!((view.center(), view.zoom()), ([10., 10.], zoom));
    assert!(view.set_pan_bounds(bounds));
    assert!(view.set_pan_bounds(None));
    assert!(view.update_pinch(cursor, 0.0));
    assert_eq!((view.center(), view.zoom()), ([10., 10.], zoom));
    assert!(view.end_pinch());
    assert!(view.set_pan_bounds(None));
    assert!(view.is_animating());
    assert!(view.begin_pan(PointerId::Mouse, PointerButton::Middle, cursor, false));
    assert!(view.set_pan_bounds(None));
    assert!(view.end_pan(PointerId::Mouse, PointerButton::Middle));
}

#[test]
fn immediate_zoom_invalidates_the_active_pinch_only_on_success() {
    let mut view = ViewPanner::new(Rect::new(0., 0., 100., 100.), 0.1, 4.0).unwrap();
    for factor in [2.0, 1.0] {
        assert!(view.begin_pinch([20., 20.]));
        assert!(!view.zoom_at([75., 75.], f64::NAN));
        assert!(view.is_pinching());
        assert!(view.zoom_at([75., 75.], factor));
        let state = (view.center(), view.zoom());
        assert!(!view.update_pinch([30., 30.], 0.1));
        assert_eq!((view.center(), view.zoom()), state);
    }
}
