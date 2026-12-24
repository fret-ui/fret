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
