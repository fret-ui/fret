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
    assert!(!pacing.admit_at(timeout));

    pacing.reset();
    assert_eq!(pacing.request_deadline(), None);
    pacing.request(start + timeout, || {});
    assert!(pacing.admit_at(timeout));
    assert_eq!(pacing.request_deadline(), None);
}
