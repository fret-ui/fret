use super::*;

fn pacing(epoch: Instant, compositor_callback: bool) -> WindowPacing {
    WindowPacing {
        epoch,
        pace: PollPace::new(Duration::from_millis(10)),
        request: Cell::new(RedrawRequest::Idle),
        compositor_callback,
    }
}

#[test]
fn display_refresh_is_window_local_and_sampled_on_move_or_throttle_expiry() {
    let now = Instant::now();
    let mut left = DisplayRefresh::default();
    let mut right = DisplayRefresh::default();
    let period_120hz = Duration::from_nanos(8_333_333);
    let period_144hz = Duration::from_nanos(6_944_444);
    assert_eq!(left.update(now, || Some(120_000)), period_120hz);
    assert_eq!(right.update(now, || Some(144_000)), period_144hz);
    assert_eq!(
        left.update(now, || panic!("unexpected monitor query")),
        period_120hz
    );
    left.invalidate();
    assert_eq!(left.update(now, || Some(144_000)), period_144hz);
    assert_eq!(
        right.update(now + Duration::from_millis(250), || Some(120_000)),
        period_120hz
    );
}

#[test]
fn native_callback_coalesces_redraws_and_admits_one_frame_per_edge() {
    let start = Instant::now();
    let mut pacing = pacing(start, false);
    let mut requests = 0;
    pacing.request(start, || requests += 1);
    pacing.request(start, || requests += 1);
    assert_eq!(requests, 1);
    assert!(pacing.admit_at(Duration::ZERO));
    assert_eq!(pacing.request_deadline(), None);

    pacing.request(start, || requests += 1);
    assert!(!pacing.admit_at(Duration::from_millis(1)));
    let next = Duration::from_micros(9_500);
    assert_eq!(pacing.request_deadline(), Some(start + next));
    pacing.timer_redraw();
    assert!(pacing.admit_at(next));
    assert_eq!(pacing.request_deadline(), None);
    assert!(!pacing.admit_at(next));
}

#[test]
fn moving_promotes_only_a_due_deferred_paint_once() {
    let start = Instant::now();
    let mut pacing = pacing(start, false);
    assert!(pacing.admit_at(Duration::ZERO));
    assert_eq!(pacing.ready_deadline(), None);
    pacing.request(start, || {});
    assert!(!pacing.promote_due(start + Duration::from_secs(1)));
    assert!(!pacing.admit_at(Duration::from_millis(1)));
    let due = pacing.ready_deadline().unwrap();
    assert_eq!(pacing.request_deadline(), Some(due));
    assert!(!pacing.promote_due(due - Duration::from_nanos(1)));
    assert!(pacing.promote_due(due));
    assert!(!pacing.promote_due(due));
    pacing.request(due, || panic!("duplicate native request"));
    assert_eq!(pacing.ready_deadline(), None);
    assert!(pacing.admit_at(due - start));
    assert_eq!(pacing.request_deadline(), None);
    assert!(!pacing.promote_due(due + Duration::from_secs(1)));
}

#[test]
fn stationary_hold_accepts_a_late_native_paint_without_a_wait_hook() {
    let start = Instant::now();
    let mut pacing = pacing(start, false);
    assert!(pacing.admit_at(Duration::ZERO));
    let mut elapsed = Duration::ZERO;
    for _ in 0..120 {
        pacing.request(start + elapsed, || {});
        assert!(!pacing.admit_at(elapsed));
        let due = pacing.ready_deadline().unwrap();
        elapsed = due - start + Duration::from_millis(2);
        assert!(pacing.admit_at(elapsed));
        assert_eq!(pacing.ready_deadline(), None);
    }
    assert_eq!(elapsed, Duration::from_micros(1_201_500));
}

#[test]
fn rested_redraw_and_early_followups_use_one_grid_edge_per_frame() {
    for compositor in [false, true] {
        let start = Instant::now();
        let mut pacing = pacing(start, compositor);
        assert!(pacing.admit_at(Duration::ZERO));
        let rested = Duration::from_millis(100);
        pacing.request(start + rested, || {});
        assert!(pacing.request_deadline().is_some());
        assert!(pacing.admit_at(rested));

        for frame in 1..=120 {
            let edge = rested + Duration::from_millis(frame * 10);
            let early = edge - Duration::from_millis(9);
            let due = edge - PollPace::JUDDER_GUARD;
            pacing.request(start + early, || {});
            assert_eq!(
                pacing.request_deadline(),
                Some(start + early + Duration::from_millis(20))
            );
            assert!(!pacing.admit_at(early));
            assert!(!pacing.admit_at(early));
            assert_eq!(pacing.request_deadline(), Some(start + due));
            assert!(pacing.promote_due(start + due));
            assert!(pacing.admit_at(due));
            assert_eq!(pacing.request_deadline(), None);
        }
    }
}

#[test]
fn extent_changes_keep_callback_timeout_and_scheduled_recovery() {
    let start = Instant::now();
    let mut pacing = pacing(start, true);
    let mut schedule = presenter::SurfaceSchedule::default();
    schedule.advance(crate::surface::SurfaceAcquireOutcome::Suboptimal, start);
    pacing.request(start, || {});
    let deadline = pacing.request_deadline().unwrap();
    for width in 800..820 {
        schedule.resize(&mut pacing, [width, 600], [width + 1, 600]);
        pacing.request(start + Duration::from_millis(5), || {
            panic!("duplicate redraw")
        });
        assert_eq!(pacing.request_deadline(), Some(deadline));
        assert_eq!(schedule.reconfigure_at, Some(start));
    }
    pacing.timer_redraw();
    assert!(pacing.admit_at(deadline - start));
    pacing.request(deadline, || {});
    schedule.resize(&mut pacing, [820, 600], [0, 0]);
    assert_eq!(pacing.request_deadline(), None);
}

#[test]
fn coalesced_resize_preserves_future_suboptimal_recovery_until_due() {
    use crate::surface::SurfaceAcquireOutcome::Suboptimal;

    let start = Instant::now();
    let mut pacing = pacing(start, true);
    let mut schedule = presenter::SurfaceSchedule::default();
    schedule.advance(Suboptimal, start);
    assert_eq!(schedule.reconfigure_at.take(), Some(start));
    schedule.advance(Suboptimal, start);
    let deadline = schedule.reconfigure_at.unwrap();
    let a = [800, 600];
    let b = [900, 600];
    schedule.resize(&mut pacing, a, b);
    schedule.resize(&mut pacing, b, a);
    let mut configures = 0;
    for (now, expected) in [(deadline - Duration::from_nanos(1), 0), (deadline, 1)] {
        let result = schedule.update_surface(now, a, |force| {
            configures += usize::from(force);
            Ok(Some(a))
        });
        assert_eq!(
            schedule
                .finish_configuration(result, &mut Some(()), now)
                .unwrap(),
            Some(a)
        );
        assert_eq!(configures, expected);
        assert_eq!(
            schedule.reconfigure_at,
            (now < deadline).then_some(deadline)
        );
    }
    schedule.advance(Suboptimal, deadline);
    assert!(schedule.reconfigure_at.is_some());
    schedule
        .update_surface(deadline, a, |force| {
            assert!(!force);
            Ok(Some(b))
        })
        .unwrap();
    assert_eq!(schedule.reconfigure_at, None);
}

#[test]
fn missing_callbacks_escape_and_visibility_can_restart_pacing() {
    let start = Instant::now();
    let mut pacing = pacing(start, true);
    let timeout = Duration::from_millis(20);
    pacing.request(start, || {});
    assert_eq!(pacing.request_deadline(), Some(start + timeout));
    pacing.request(start + Duration::from_millis(10), || {
        panic!("redraw already armed")
    });
    assert_eq!(pacing.request_deadline(), Some(start + timeout));
    pacing.timer_redraw();
    assert!(pacing.admit_at(timeout));
    pacing.request(start + timeout, || {});
    let next = Duration::from_micros(29_500);
    assert_eq!(pacing.request_deadline(), Some(start + next));
    assert!(!pacing.admit_at(timeout));
    assert!(pacing.promote_due(start + next));
    assert!(pacing.admit_at(next));
    pacing.request(start + next, || {});
    assert_eq!(pacing.request_deadline(), Some(start + next + timeout));

    pacing.reset();
    assert_eq!(pacing.request_deadline(), None);
    pacing.request(start + timeout, || {});
    assert!(pacing.admit_at(timeout));
    assert_eq!(pacing.request_deadline(), None);
}
