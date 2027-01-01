use fret_core::WakeDemand;
use fret_game::{
    compass::{CompassEdge, CompassTape, Elevation},
    resource_bar::{ResourceBar, TrailDecay},
    telemetry::{DynamicReticle, HitmarkerKind, MuzzleParallax, ThreatRing},
};

#[test]
fn exponential_ghost_trail_settles_at_120_hz() {
    let mut bar = ResourceBar::new(
        1.0,
        0.0,
        TrailDecay::Exponential {
            half_life_secs: 0.25,
        },
    );
    bar.set_current(0.75);
    for _ in 0..720 {
        bar.tick(1.0 / 120.0);
    }
    assert_eq!(bar.project().ghost_trail, 0.75);
}

fn near(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
}

#[test]
fn resource_damage_holds_then_decays_and_healing_catches_up() {
    let mut bar = ResourceBar::new(
        0.8,
        0.25,
        TrailDecay::Linear {
            units_per_second: 0.5,
        },
    );
    bar.set_current(0.3);
    bar.set_preview_delta(-0.1);
    bar.set_shield(0.25);
    bar.tick(0.2);
    let projection = bar.project();
    near(projection.current, 0.3);
    near(projection.ghost_trail, 0.8);
    near(projection.preview_span()[0], 0.2);
    near(projection.preview_span()[1], 0.3);
    near(projection.shield, 0.25);
    bar.tick(0.15);
    near(bar.project().ghost_trail, 0.75);
    bar.set_current(0.5);
    bar.set_preview_delta(0.8);
    let healed = bar.project();
    near(healed.ghost_trail, 0.5);
    assert_eq!(healed.preview_span(), [0.5, 1.0]);
    bar.set_shield(1.4);
    assert_eq!(bar.project().shield, 1.0);
}

#[test]
fn resource_exponential_trail_advances_with_elapsed_time() {
    let mut whole = ResourceBar::new(
        1.0,
        0.25,
        TrailDecay::Exponential {
            half_life_secs: 0.5,
        },
    );
    let mut steps = whole.clone();
    for bar in [&mut whole, &mut steps] {
        bar.set_current(0.0);
    }
    whole.tick(0.75);
    for dt in [0.25, 0.125, 0.125, 0.125, 0.125] {
        steps.tick(dt);
    }
    near(whole.project().ghost_trail, 0.5);
    near(steps.project().ghost_trail, 0.5);
    steps.tick(30.0);
    assert_eq!(steps.project().ghost_trail, 0.0);
}

#[test]
fn resource_flash_decays_with_elapsed_time_and_parks_after_the_tail() {
    let mut bar = ResourceBar::new(
        1.0,
        0.0,
        TrailDecay::Linear {
            units_per_second: 8.0,
        },
    );
    bar.set_hit_flash_duration(0.25);
    assert_eq!(bar.wake_demand(), WakeDemand::Parked);
    bar.set_current(0.5);
    assert_eq!(bar.project().hit_flash(), 1.0);
    assert_eq!(bar.project().last_damage_span(), Some((0.5, 1.0)));
    assert_eq!(bar.wake_demand(), WakeDemand::ContinuousFrame);

    let mut partitioned = bar.clone();
    for dt in [0.0, f32::NAN, -1.0, 0.0625, 0.0625] {
        partitioned.tick(dt);
    }
    bar.tick(0.125);
    assert_eq!(bar.project(), partitioned.project());
    assert_eq!(bar.project().ghost_trail, 0.5);
    assert_eq!(bar.project().hit_flash(), 0.5);
    assert_eq!(bar.project().last_damage_span(), Some((0.5, 1.0)));
    assert_eq!(bar.wake_demand(), WakeDemand::ContinuousFrame);
    bar.tick(0.125);
    assert_eq!(bar.project().hit_flash(), 0.0);
    assert_eq!(bar.project().last_damage_span(), None);
    assert_eq!(bar.wake_demand(), WakeDemand::Parked);
}

#[test]
fn resource_damage_span_lasts_through_the_ghost_and_merges_rapid_hits() {
    let mut bar = ResourceBar::new(
        0.75,
        0.25,
        TrailDecay::Linear {
            units_per_second: 1.0,
        },
    );
    bar.set_hit_flash_duration(0.125);
    bar.set_current(0.5);
    bar.tick(0.125);
    assert_eq!(bar.project().hit_flash(), 0.0);
    assert_eq!(bar.project().last_damage_span(), Some((0.5, 0.75)));
    assert_eq!(bar.wake_demand(), WakeDemand::ContinuousFrame);
    bar.set_current(0.25);
    assert_eq!(bar.project().hit_flash(), 1.0);
    assert_eq!(bar.project().last_damage_span(), Some((0.25, 0.75)));
    bar.tick(0.0625);
    bar.set_current(0.875);
    assert_eq!(bar.project().ghost_trail, 0.875);
    assert_eq!(bar.project().hit_flash(), 0.5);
    bar.set_current(0.625);
    assert_eq!(bar.project().hit_flash(), 1.0);
    assert_eq!(bar.project().last_damage_span(), Some((0.25, 0.875)));
    bar.tick(2.0);
    assert_eq!(bar.project().last_damage_span(), None);
    assert_eq!(bar.wake_demand(), WakeDemand::Parked);
    bar.set_current(0.5);
    assert_eq!(bar.project().last_damage_span(), Some((0.5, 0.625)));
}

#[test]
fn resource_healing_and_reduced_motion_leave_no_new_damage_effects() {
    let mut bar = ResourceBar::new(
        0.5,
        0.25,
        TrailDecay::Linear {
            units_per_second: 1.0,
        },
    );
    for full in [0.75, f32::INFINITY, 1.0] {
        bar.set_current(full);
        assert_eq!(bar.project().hit_flash(), 0.0);
        assert_eq!(bar.project().last_damage_span(), None);
        assert_eq!(bar.wake_demand(), WakeDemand::Parked);
    }
    bar.set_current(0.75);
    assert_eq!(bar.project().hit_flash(), 1.0);
    bar.set_reduced_motion(true);
    for current in [0.75, 0.25, 0.5] {
        bar.set_current(current);
        assert_eq!(bar.project().ghost_trail, current);
        assert_eq!(bar.project().hit_flash(), 0.0);
        assert_eq!(bar.project().last_damage_span(), None);
        assert_eq!(bar.wake_demand(), WakeDemand::Parked);
    }
    bar.set_reduced_motion(false);
    bar.set_current(0.25);
    assert_eq!(bar.project().hit_flash(), 1.0);
    bar.set_hit_flash_duration(f32::NAN);
    assert_eq!(bar.project().hit_flash(), 0.0);
    assert_eq!(bar.project().last_damage_span(), Some((0.25, 0.5)));
    bar.tick(1.0);
    assert_eq!(bar.wake_demand(), WakeDemand::Parked);
}

#[test]
fn compass_wraps_both_ways_and_pins_outside_the_horizontal_fov() {
    let tape = CompassTape::new(90.0, 2.0).unwrap();
    let right = tape.project(359.0, 1.0, 3.0).unwrap();
    near(right.delta_deg(), 2.0);
    near(right.x(), 0.5 + 2.0 / 90.0);
    assert_eq!((right.edge(), right.elevation()), (None, Elevation::Above));
    let left = tape.project(1.0, 359.0, -2.0).unwrap();
    near(left.delta_deg(), -2.0);
    near(left.x(), 0.5 - 2.0 / 90.0);
    assert_eq!((left.edge(), left.elevation()), (None, Elevation::Level));
    let left = tape.project(0.0, 180.0, -3.0).unwrap();
    assert_eq!((left.x(), left.edge()), (0.0, Some(CompassEdge::Left)));
    assert_eq!(left.elevation(), Elevation::Below);
    let right = tape.project(0.0, 136.0, 0.0).unwrap();
    assert_eq!((right.x(), right.edge()), (1.0, Some(CompassEdge::Right)));
    assert!(tape.project(f32::NAN, 0.0, 0.0).is_none());
}

fn world_dir(degrees: f32) -> [f32; 3] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    [sin, 0.0, -cos]
}

#[test]
fn threats_merge_in_world_space_and_bearings_follow_the_camera() {
    let mut ring = ThreatRing::new(2);
    let first = ring.record(world_dir(0.0), 0.2, 1.0).unwrap();
    let second = ring.record(world_dir(16.0), 0.4, 0.25).unwrap();
    assert_ne!(first, second);
    assert_eq!(ring.record(world_dir(-15.0), 0.6, 0.8), Some(first));
    let initial = ring.project(first, world_dir(0.0)).unwrap();
    assert_eq!(initial.hits(), 2);
    near(initial.bearing_rad(), 0.0);
    near(initial.strength(), 0.6);
    let rotated = ring.project(first, world_dir(90.0)).unwrap();
    near(rotated.bearing_rad(), -std::f32::consts::FRAC_PI_2);
    ring.tick(0.5);
    near(ring.project(first, world_dir(90.0)).unwrap().alpha(), 0.5);
    assert!(ring.project(second, world_dir(90.0)).is_none());
    assert_eq!(ring.record(world_dir(90.0), 0.8, 0.1), Some(second));
    assert!(ring.project(first, [0.0, 1.0, 0.0]).is_none());
}

#[test]
fn dynamic_reticle_projects_angular_spread_parallax_and_hitmarker_decay() {
    let mut reticle = DynamicReticle::default();
    for kind in [
        HitmarkerKind::Normal,
        HitmarkerKind::Crit,
        HitmarkerKind::Armor,
        HitmarkerKind::Kill,
    ] {
        assert!(reticle.show_hit(kind, 0.5));
        reticle.tick(0.125);
        let projected = reticle
            .project(
                90.0,
                [1600.0, 800.0],
                10.0,
                Some(MuzzleParallax::new([0.25, 0.125], 1.0)),
            )
            .unwrap();
        near(
            projected.spread_radius(),
            400.0 * 10.0_f32.to_radians().tan(),
        );
        near(projected.center_offset()[0], 100.0);
        near(projected.center_offset()[1], -50.0);
        let hit = projected.hitmarker().unwrap();
        assert_eq!(hit.kind(), kind);
        near(hit.alpha(), 0.75);
    }
    reticle.tick(0.375);
    let clamped = reticle.project(0.0, [1600.0, 800.0], 10.0, None).unwrap();
    assert!(clamped.spread_radius().is_finite());
    assert!(clamped.spread_radius() > 400.0);
    assert!(clamped.hitmarker().is_none());
}

#[test]
fn blocking_fraction_survives_progress_rounding() {
    use fret_game::hotbar::{CooldownFill, CooldownSlot, Hotbar};
    for (charges, gcd) in [(1u16, 0.), (2, 1.)] {
        let mut bar = Hotbar::new(
            vec![CooldownSlot::new(
                CooldownFill::Linear,
                charges.try_into().unwrap(),
                1.,
                0.,
            )],
            gcd,
        );
        assert!(bar.try_use(0));
        bar.tick(0.75);
        bar.tick(0.25_f32.next_down());
        let slot = bar.project(0).unwrap();
        assert!(!slot.ready && slot.blocking_fraction() > 0.0);
        assert!(!bar.try_use(0));
        bar.tick(f32::EPSILON);
        let slot = bar.project(0).unwrap();
        assert!(slot.ready && slot.blocking_fraction() == 0.0);
        assert!(bar.try_use(0));
    }
}

#[test]
fn vital_bar_120_hz_projection_is_allocation_free() {
    let mut bar = ResourceBar::new(
        1.,
        0.,
        TrailDecay::Exponential {
            half_life_secs: 0.25,
        },
    );
    bar.tick(1. / 120.);
    std::hint::black_box(bar.project());
    let (_, allocations) = fret_test::measure_allocations(|| {
        for frame in 1..=120 {
            bar.set_current(1. - frame as f32 / 120.);
            bar.tick(1. / 120.);
            std::hint::black_box(bar.project());
        }
    });
    assert_eq!(allocations, 0);
}
