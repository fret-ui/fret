use fret_core::behaviors::{DragSpring, DragSpring2D, DragSpringConfig, rubber_band};

fn config() -> DragSpringConfig {
    let mut config = DragSpringConfig::default();
    config.velocity_smoothing = 1.0;
    config
}

#[test]
fn drag_tracking_has_zero_lag_and_hands_off_velocity() {
    let mut spring = DragSpring::new(0.0, config());
    spring.track(10.0, 0.1);
    assert_eq!(spring.position(), 10.0);
    assert_eq!(spring.target(), 10.0);
    assert_eq!(spring.velocity(), 100.0);
    spring.release(20.0);
    assert_eq!(spring.velocity(), 100.0);
    let _ = spring.advance(0.01);
    assert!(spring.position() > 10.0);
}

#[test]
fn regrabbing_interrupts_without_teleporting() {
    let mut spring = DragSpring::new(0.0, config());
    spring.release(100.0);
    spring.advance(0.02);
    let before = spring.position();
    spring.begin_drag_at(500.0);
    assert_eq!(spring.position(), before);
    spring.track(501.0, 0.01);
    assert_eq!(spring.position(), 501.0);
}

#[test]
fn stationary_pointer_decays_release_velocity() {
    let mut spring = DragSpring::new(0.0, config());
    spring.track(10.0, 0.1);
    let moving = spring.velocity();
    for _ in 0..8 {
        spring.track(10.0, 0.02);
    }
    assert!(spring.velocity().abs() < moving.abs());
}

#[test]
fn stationary_decay_counts_only_time_past_timeout_and_accepts_long_stalls() {
    let sample = |steps: &[f32]| {
        let mut scalar = DragSpring::new(0.0, config());
        let mut planar = DragSpring2D::new([0.0; 2], config());
        scalar.track(10.0, 0.1);
        planar.track([10.0, -20.0], 0.1);
        for &dt in steps {
            scalar.track(10.0, dt);
            planar.track([10.0, -20.0], dt);
        }
        scalar.release(0.0);
        planar.release([0.0; 2]);
        let [x, y] = planar.velocity();
        [scalar.velocity(), x, y]
    };
    assert_eq!(sample(&[0.09]), [100.0, 100.0, -200.0]);
    for (once, split) in sample(&[0.2]).into_iter().zip(sample(&[0.09, 0.11])) {
        assert!((once - split).abs() < 0.0001);
        assert!(once.abs() > 0.0 && once.abs() < 100.0);
    }
    assert_eq!(sample(&[1.0]), [0.0; 3]);
    assert_eq!(sample(&[0.2; 5]), [0.0; 3]);
}

#[test]
fn invalid_samples_and_time_do_not_poison_state() {
    let mut spring = DragSpring::new(0.0, config());
    spring.track(f32::NAN, 0.1);
    spring.track(10.0, 0.0);
    spring.track(20.0, f32::INFINITY);
    spring.track(30.0, 1.0);
    assert!(spring.position().is_finite());
    assert!(spring.velocity().is_finite());
    spring.release(f32::INFINITY);
    spring.advance(0.01);
    assert!(spring.position().is_finite());
}

#[test]
fn two_dimensional_velocity_is_radially_clamped() {
    for (point, ratio) in [
        ([1000.0, 1000.0], 1.0),
        ([1000.0, -250.0], -0.25),
        ([f32::MAX, f32::MAX / 2.0], 0.5),
    ] {
        let mut spring = DragSpring2D::new([0.0; 2], config());
        spring.track(point, 0.001);
        spring.release([0.0; 2]);
        let [x, y] = spring.velocity();
        let speed = x.hypot(y);
        assert!(speed <= config().max_velocity);
        assert!(config().max_velocity - speed < 0.001);
        assert!((y / x - ratio).abs() < 0.000001);
    }
}

#[test]
fn rubber_band_is_bounded_symmetric_and_monotonic() {
    let values: Vec<_> = [0.0, 1.0, 2.0, 10.0, 1000.0]
        .into_iter()
        .map(|offset| rubber_band(offset, 20.0, 0.5))
        .collect();
    assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(values.iter().all(|value| value.abs() < 20.0));
    assert_eq!(rubber_band(0.0, 20.0, 0.5), 0.0);
    for offset in [1.0, 2.0, 10.0] {
        assert_eq!(
            rubber_band(-offset, 20.0, 0.5),
            -rubber_band(offset, 20.0, 0.5)
        );
    }
    assert!(rubber_band(10.0, 20.0, 1.0) > rubber_band(10.0, 20.0, 0.5));
}

#[test]
fn drag_config_sanitization_is_safe_and_monotonic() {
    let mut config = DragSpringConfig::default();
    config.response = -1.0;
    config.damping = f32::NAN;
    config.max_velocity = -1.0;
    config.velocity_smoothing = 2.0;
    config.stall_timeout_seconds = f32::INFINITY;
    let invalid = config.sanitized();
    assert!(invalid.response > 0.0 && invalid.damping > 0.0);
    assert!(invalid.max_velocity >= 0.0 && invalid.velocity_smoothing <= 1.0);
    let mut config = DragSpringConfig::default();
    config.max_velocity = 10.0;
    let low = config.sanitized();
    config.max_velocity = 20.0;
    let high = config.sanitized();
    assert!(high.max_velocity >= low.max_velocity);
}

#[test]
fn spring_spec_visual_duration_bounce_and_physics_parity_and_monotonicity() {
    use fret_core::behaviors::{
        Curve, SpringSpec, SpringState, bounce_to_damping_ratio, overdamped_freq_scale,
    };

    assert!((bounce_to_damping_ratio(0.0) - 1.0).abs() < 1e-12);
    assert!((bounce_to_damping_ratio(0.22) - 0.78).abs() < 1e-12);
    assert!((bounce_to_damping_ratio(-0.5) - 2.0).abs() < 1e-12);
    assert!((bounce_to_damping_ratio(1.5) - 0.05).abs() < 1e-12);
    assert!((bounce_to_damping_ratio(-2.0) - 20.0).abs() < 1e-12);

    // Monotone non-increasing damping ratio as bounce increases.
    let bounces = [-0.8, -0.4, -0.1, 0.0, 0.1, 0.4, 0.8];
    let dampings: Vec<f64> = bounces
        .iter()
        .map(|&b| bounce_to_damping_ratio(b))
        .collect();
    assert!(dampings.windows(2).all(|w| w[0] >= w[1]));

    // Overdamped scale is 1.0 at/below critical damping, > 1.0 above, and C^0 across bounce == 0.
    let tau_c = std::f64::consts::TAU / 1.2;
    assert_eq!(overdamped_freq_scale(1.0, tau_c), 1.0);
    assert_eq!(overdamped_freq_scale(0.5, tau_c), 1.0);
    let slightly_over = overdamped_freq_scale(1.0001, tau_c);
    assert!(slightly_over >= 1.0 && (slightly_over - 1.0).abs() < 1e-2);
    let strongly_over = overdamped_freq_scale(2.0, tau_c);
    assert!(strongly_over > slightly_over && strongly_over.is_finite());

    let smooth = SpringSpec::from_visual_duration_bounce(0.25, 0.0);
    assert!((smooth.response - 0.30).abs() < 1e-5);
    assert!((smooth.damping - 1.0).abs() < 1e-5);
    assert_eq!(
        SpringState::from_visual_duration(0.25, 0.0),
        (smooth.response, smooth.damping)
    );
    assert_eq!(
        Curve::spring_from_visual_duration(0.25, 0.0),
        smooth.to_curve()
    );

    let cfg = DragSpringConfig::from_visual_duration(0.25, 0.22);
    assert!((cfg.response - 0.30).abs() < 1e-5);
    assert!((cfg.damping - 0.78).abs() < 1e-5);

    let physics = SpringSpec::from_stiffness_damping_mass(100.0, 10.0, 1.0).unwrap();
    assert!((physics.response - std::f32::consts::TAU / 10.0).abs() < 1e-5);
    assert!((physics.damping - 0.5).abs() < 1e-5);
    assert!(SpringSpec::from_stiffness_damping_mass(0.0, 10.0, 1.0).is_none());
    assert!(SpringSpec::from_stiffness_damping_mass(100.0, f32::NAN, 1.0).is_none());
}

#[test]
fn drag_spring_from_motion_and_retarget_preserve_live_velocity_c1() {
    let cfg = config();
    let mut s1 = DragSpring::from_motion(10.0, 420.0, 100.0, cfg);
    assert!(s1.travel());
    assert_eq!(s1.position(), 10.0);
    assert_eq!(s1.velocity(), 420.0);
    assert_eq!(s1.target(), 100.0);
    assert!(!s1.advance(0.032));
    let mid_pos = s1.position();
    let mid_vel = s1.velocity();
    assert!(mid_vel > 50.0);

    // Mid-flight retarget and release both preserve live velocity (never reset to stale sample).
    s1.retarget(20.0);
    assert_eq!(s1.position(), mid_pos);
    assert_eq!(s1.velocity(), mid_vel);
    assert_eq!(s1.target(), 20.0);

    let mut s1_release = DragSpring::from_motion(10.0, 420.0, 100.0, cfg);
    assert!(!s1_release.advance(0.032));
    let vel_before_release = s1_release.velocity();
    s1_release.release(20.0);
    assert_eq!(s1_release.velocity(), vel_before_release);

    let mut s2 = DragSpring2D::from_motion([10.0, -5.0], [300.0, -400.0], [100.0, 50.0], cfg);
    assert!(s2.travel());
    assert!(!s2.advance(0.032));
    let mid_pos2 = s2.position();
    let mid_vel2 = s2.velocity();
    s2.retarget([0.0, 0.0]);
    assert_eq!(s2.position(), mid_pos2);
    assert_eq!(s2.velocity(), mid_vel2);
    for _ in 0..120 {
        if s2.advance(0.016) {
            break;
        }
    }
    assert!(s2.settled());
    assert_eq!(s2.position(), [0.0, 0.0]);
}

#[test]
fn rubber_band_inverse_and_bounds_helpers_round_trip_and_are_monotonic() {
    use fret_core::behaviors::{
        IOS_RUBBER_BAND_CONSTANT, USE_GESTURE_RUBBER_BAND_CONSTANT, rubber_band_2d,
        rubber_band_if_out_of_bounds, rubber_band_inverse,
    };

    let limit = 64.0;
    let stiffness = IOS_RUBBER_BAND_CONSTANT / limit;
    for raw in [-120.0_f32, -25.0, -3.5, 0.0, 3.5, 25.0, 120.0] {
        let displayed = rubber_band(raw, limit, stiffness);
        let recovered = rubber_band_inverse(displayed, limit, stiffness);
        assert!(
            (recovered - raw).abs() < 1e-2,
            "raw={raw}, displayed={displayed}, recovered={recovered}"
        );
    }

    // Identity inside [min, max], hard clamp at constant <= 0, smooth monotonic resistance outside.
    assert_eq!(rubber_band_if_out_of_bounds(50.0, 0.0, 100.0, 0.55), 50.0);
    assert_eq!(rubber_band_if_out_of_bounds(150.0, 0.0, 100.0, 0.0), 100.0);
    assert_eq!(rubber_band_if_out_of_bounds(-50.0, 0.0, 100.0, 0.0), 0.0);
    let over_a = rubber_band_if_out_of_bounds(120.0, 0.0, 100.0, USE_GESTURE_RUBBER_BAND_CONSTANT);
    let over_b = rubber_band_if_out_of_bounds(160.0, 0.0, 100.0, USE_GESTURE_RUBBER_BAND_CONSTANT);
    let over_strong = rubber_band_if_out_of_bounds(120.0, 0.0, 100.0, IOS_RUBBER_BAND_CONSTANT);
    assert!(over_a > 100.0 && over_a < 120.0);
    assert!(over_b > over_a && over_b < 200.0);
    assert!(over_strong > over_a);

    let p2 = rubber_band_2d([[0.0, 100.0], [0.0, 100.0]], [-20.0, 130.0], [0.55, 0.15]);
    assert!(p2[0] < 0.0 && p2[0] > -20.0);
    assert!(p2[1] > 100.0 && p2[1] < 130.0);
}

#[test]
fn drag_spring_preserves_high_speed_analytical_velocity_without_pointer_clamp() {
    // Default config: response=0.25, damping=1.0, max_velocity=2400.
    // Advancing 40ms from 0 -> 1000 reaches analytical velocity > 9000 px/s.
    let cfg = DragSpringConfig::default();
    let mut spring = DragSpring::new(0.0, cfg);
    spring.release(1000.0);
    assert!(!spring.advance(0.04));
    let v_fast = spring.velocity();
    assert!(
        v_fast > 9000.0,
        "expected analytical velocity > 9000 px/s, got {v_fast}"
    );

    // Retarget and release must preserve analytical velocity verbatim (NOT clamp to 2400).
    let mut retargeted = spring;
    retargeted.retarget(0.0);
    assert_eq!(retargeted.velocity(), v_fast);

    let mut released = spring;
    released.release(0.0);
    assert_eq!(released.velocity(), v_fast);

    // from_motion preserves high-speed analytical state verbatim.
    let from_m = DragSpring::from_motion(spring.position(), v_fast, 0.0, cfg);
    assert_eq!(from_m.velocity(), v_fast);

    // 2D high-speed (> 2400 radial) preserves both axes without rescaling.
    let mut s2 = DragSpring2D::new([0.0, 0.0], cfg);
    s2.release([1000.0, -1000.0]);
    assert!(!s2.advance(0.04));
    let v2 = s2.velocity();
    assert!(v2[0] > 9000.0 && v2[1] < -9000.0);
    let mut s2_ret = s2;
    s2_ret.retarget([0.0, 0.0]);
    assert_eq!(s2_ret.velocity(), v2);
    let mut s2_rel = s2;
    s2_rel.release([0.0, 0.0]);
    assert_eq!(s2_rel.velocity(), v2);
    let s2_from = DragSpring2D::from_motion(s2.position(), v2, [0.0, 0.0], cfg);
    assert_eq!(s2_from.velocity(), v2);

    // max_velocity = 0 clamps pointer tracking samples to 0, yet never zeroes analytical spring velocity.
    let mut zero_cap = DragSpringConfig::default();
    zero_cap.max_velocity = 0.0;
    let mut tracked = DragSpring::new(0.0, zero_cap);
    tracked.track(50.0, 0.01);
    assert_eq!(tracked.velocity(), 0.0);
    tracked.release(1050.0);
    assert!(!tracked.advance(0.04));
    let v_zero_cap = tracked.velocity();
    assert!(v_zero_cap > 9000.0);
    tracked.retarget(0.0);
    assert_eq!(tracked.velocity(), v_zero_cap);
}

#[test]
fn spring_spec_and_oscillator_unify_period_bounds_and_stable_overdamped_root() {
    use fret_core::behaviors::{SpringSpec, SpringState, overdamped_freq_scale};

    // Extreme stiffness whose implied period (~6.28us) is below the oscillator's 100us floor is rejected.
    assert!(SpringSpec::from_stiffness_damping_mass(1e12, 2e6, 1.0).is_none());

    // Valid stiffness/damping/mass specs match the oscillator analytically at short dt.
    let spec = SpringSpec::from_stiffness_damping_mass(1e6, 2e3, 1.0).unwrap();
    let omega0 = 1e3_f64;
    let dt = 0.001_f64;
    let expected = 1.0 - (-omega0 * dt).exp() * (1.0 + omega0 * dt);
    let mut state = SpringState::new(0.0, 1.0);
    state.advance(dt as f32, spec.response, spec.damping);
    assert!(
        (f64::from(state.pos()) - expected).abs() < 1e-4,
        "oscillator progress {} drifted from analytical {}",
        state.pos(),
        expected
    );

    // Extreme overdamped damping ratios converge accurately with zero catastrophic cancellation.
    let tau_c = std::f64::consts::TAU / 1.2;
    let target = (-tau_c).exp() * (1.0 + tau_c);
    for z in [1.0001_f64, 2.0, 20.0, 1e4, 1e8, 1e12] {
        let scale = overdamped_freq_scale(z, tau_c);
        assert!(scale.is_finite() && scale >= 1.0, "z={z}, scale={scale}");
        let u = scale * tau_c;
        let root = (z - 1.0).sqrt() * (z + 1.0).sqrt();
        let fast = z + root;
        let slow = 1.0 / fast;
        let residual =
            ((fast * (-slow * u).exp() - slow * (-fast * u).exp()) / (2.0 * root)) - target;
        assert!(
            residual.abs() < 1e-9,
            "z={z}: scale={scale} left residual={residual:e}"
        );
    }
}

#[test]
fn rubber_band_inverse_avoids_premature_saturation_across_domain_and_symmetry() {
    use fret_core::behaviors::rubber_band_inverse;

    let limit = 100.0_f32;
    let stiffness = 1.0_f32;
    for raw in [5_000.0_f32, 20_000.0, 50_000.0] {
        let y = rubber_band(raw, limit, stiffness);
        assert!(
            y < limit,
            "forward rubber_band must stay strictly below limit"
        );
        let recovered = rubber_band_inverse(y, limit, stiffness);
        assert!(
            (recovered - raw).abs() / raw < 0.02,
            "near-limit raw={raw}: y={y}, recovered={recovered}"
        );
        assert_eq!(
            rubber_band_inverse(-y, limit, stiffness),
            -recovered,
            "odd symmetry failed at raw={raw}"
        );
    }

    // At-limit and beyond-limit clamp cleanly to the largest representable output of rubber_band.
    let at_pos = rubber_band_inverse(limit, limit, stiffness);
    let over_pos = rubber_band_inverse(limit * 1.5, limit, stiffness);
    assert!(at_pos.is_finite() && at_pos > 1e6);
    assert_eq!(at_pos, over_pos);
    assert_eq!(rubber_band_inverse(-limit, limit, stiffness), -at_pos);
    assert_eq!(
        rubber_band_inverse(-limit * 1.5, limit, stiffness),
        -over_pos
    );
}
