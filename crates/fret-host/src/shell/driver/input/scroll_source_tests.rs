use super::super::super::input::{NativeInput, TrackpadHandoff};
use super::*;
use std::time::Duration;

#[test]
fn discrete_wheel_on_another_device_preserves_momentum_and_retired_tail() {
    let a = (InputDeviceId(1), PointerId::Mouse);
    let b = (InputDeviceId(2), PointerId::Mouse);
    let now = Instant::now();
    let point = [12.0, 20.0];
    let mut native = NativeInput::default();
    let mut trackpad = TrackpadHandoff::default();
    let mut dock = DockScroll::default();
    let time = |ms| now + Duration::from_millis(ms);
    let track = |phase| Mouse::TrackpadScroll([0.0, 4.0], Modifiers::default(), phase);
    let wheel = Mouse::Wheel([0.0, 24.0], Modifiers::default());
    let sample = |trackpad: &mut TrackpadHandoff, native: &mut NativeInput, key, phase, ms| {
        trackpad.sample(
            native,
            key,
            phase,
            point,
            Some(SurfaceId::ROOT),
            time(ms),
            ScrollMotion::InferMomentum,
            |_| false,
        )
    };

    let start = sample(
        &mut trackpad,
        &mut native,
        a,
        track(ScrollPhase::Started),
        0,
    )
    .unwrap();
    let source = start.sample.source();
    assert_eq!((source.device(), source.pointer()), a);
    assert_eq!(start.sample.point(), point);
    assert_eq!(start.sample.time_ns(), 0);
    dock.remember(start, ScrollReceiver::Dock);
    let end = sample(&mut trackpad, &mut native, a, track(ScrollPhase::Ended), 10).unwrap();
    assert_eq!(end.sample.source(), source);
    assert_eq!(end.state, Some(ScrollSessionState::AwaitMomentum));
    dock.remember(end, ScrollReceiver::Dock);

    let tick = sample(&mut trackpad, &mut native, b, wheel, 11).unwrap();
    assert_eq!(
        (
            tick.sample.source().device(),
            tick.sample.source().pointer()
        ),
        b
    );
    assert!(tick.sample.source().sequence().0 > source.sequence().0);
    assert_eq!(tick.sample.time_ns(), 11_000_000);
    let receiver = dock.sample(tick).unwrap();
    assert!(receiver.is_none());
    dock.remember(tick, ScrollReceiver::Dock);

    let momentum = sample(&mut trackpad, &mut native, a, track(ScrollPhase::Moved), 12).unwrap();
    assert_eq!(momentum.state, Some(ScrollSessionState::NativeMomentum));
    assert_eq!(momentum.sample.source(), source);
    assert!(matches!(
        dock.sample(momentum),
        Some(Some(ScrollReceiver::Dock))
    ));
    dock.remember(momentum, ScrollReceiver::Dock);

    let retired = dock.retire(|_| true);
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].source, source);
    trackpad.retire_source(source, time(13));
    let tick = sample(&mut trackpad, &mut native, b, wheel, 14).unwrap();
    dock.remember(tick, ScrollReceiver::Dock);
    assert!(sample(&mut trackpad, &mut native, a, track(ScrollPhase::Moved), 15).is_none());
    assert!(matches!(
        dock.sample(momentum),
        Some(Some(ScrollReceiver::Blocked))
    ));

    let other_start = sample(
        &mut trackpad,
        &mut native,
        b,
        track(ScrollPhase::Started),
        16,
    )
    .unwrap();
    dock.remember(other_start, ScrollReceiver::Dock);
    assert!(sample(&mut trackpad, &mut native, a, track(ScrollPhase::Moved), 17).is_none());
    let restart = sample(
        &mut trackpad,
        &mut native,
        a,
        track(ScrollPhase::Started),
        18,
    )
    .unwrap();
    assert_eq!(restart.sample.phase(), ScrollPhase::Started);
    assert!(restart.sample.source().sequence().0 > other_start.sample.source().sequence().0);
    dock.remember(restart, ScrollReceiver::Dock);

    // A deferred retirement for A's old sequence cannot block its replacement.
    trackpad.retire_source(source, time(19));
    for (key, started) in [(a, restart), (b, other_start)] {
        let moved = sample(
            &mut trackpad,
            &mut native,
            key,
            track(ScrollPhase::Moved),
            20,
        )
        .unwrap();
        assert_eq!(moved.sample.source(), started.sample.source());
        assert!(matches!(
            dock.sample(moved),
            Some(Some(ScrollReceiver::Dock))
        ));
    }
}
