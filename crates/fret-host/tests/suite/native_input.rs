use std::time::Instant;

use fret_core::input::{PointerPhase as Mouse, ScrollPhase};
use fret_core::{InputDeviceId, LockOwner, Modifiers, PointerId, UiTree};
use fret_host::{
    HostWindowId,
    driver_core::{MouseMotionBatch, TrackpadStream},
    session::SurfaceCoordinates,
};
use winit::dpi::PhysicalPosition;

#[test]
fn momentum_handoff_keeps_the_gesture_and_chains_at_the_inner_boundary() {
    use std::time::Duration;

    use fret_core::layout::{LayoutPass, Length, Overflow, ViewportMetrics};
    use fret_core::{NodeKind, NodeStyle};

    let mut tree = UiTree::new();
    let box_style = |width, height| {
        NodeStyle::default().with(|style| {
            style.width = Length::Px(width);
            style.height = Length::Px(height);
            style.flex_shrink = 0.0;
        })
    };
    let scroller =
        |width, height| box_style(width, height).with(|style| style.overflow_y = Overflow::Scroll);
    let root = tree.spawn(NodeKind::Box, scroller(120.0, 100.0));
    let content = tree
        .spawn_child(root, NodeKind::Box, box_style(120.0, 200.0))
        .unwrap();
    let inner = tree
        .spawn_child(content, NodeKind::Box, scroller(90.0, 60.0))
        .unwrap();
    tree.spawn_child(inner, NodeKind::Box, box_style(90.0, 90.0))
        .unwrap();
    tree.set_reduced_motion(true);
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 100.0])));

    let coordinates = SurfaceCoordinates::new([120, 100], 1.0, 1.0);
    let start = Instant::now();
    let point = [20.0, 20.0];
    for (position, gap, reset, expected_phase) in [
        (point, 4, false, ScrollPhase::Moved),
        ([100.0, 20.0], 4, false, ScrollPhase::Started),
        (point, 200, false, ScrollPhase::Started),
        (point, 4, true, ScrollPhase::Started),
    ] {
        let _ = tree.set_scroll_offset(root, [0.0; 2]);
        let _ = tree.set_scroll_offset(inner, [0.0; 2]);
        let mut handoff = TrackpadStream::default();
        let mut send = |handoff: &mut TrackpadStream, phase, delta, point, millis| {
            let phase = handoff
                .phase(
                    phase,
                    [0.0, delta],
                    point,
                    None,
                    start + Duration::from_millis(millis),
                    |_| false,
                )
                .phase;
            let _ = tree.dispatch(
                root,
                Mouse::TrackpadScroll([0.0, delta], Modifiers::default(), phase)
                    .at(PointerId::Mouse, point),
                Default::default(),
            );
            phase
        };
        send(&mut handoff, ScrollPhase::Started, 5.0, point, 0);
        send(&mut handoff, ScrollPhase::Moved, 25.0, point, 5);
        send(&mut handoff, ScrollPhase::Ended, 0.0, point, 10);
        if reset {
            handoff.cursor_moved(PhysicalPosition::new(25.0, 20.0), coordinates.mapping());
            handoff.cursor_moved(PhysicalPosition::new(20.0, 20.0), coordinates.mapping());
        }
        assert_eq!(
            send(&mut handoff, ScrollPhase::Started, 0.0, position, 10 + gap),
            expected_phase
        );
        send(&mut handoff, ScrollPhase::Moved, 17.0, position, 11 + gap);
        send(&mut handoff, ScrollPhase::Ended, 0.0, position, 12 + gap);
        assert_eq!(tree.scroll_offset(inner), [0.0, 30.0]);
        assert_eq!(tree.scroll_offset(root), [0.0, 17.0]);
    }
}

#[test]
fn zero_delta_momentum_start_waits_for_direction_and_respects_input_reset() {
    let now = Instant::now();
    let point = [20.0, 20.0];
    for (next, reset, interrupted, expected) in [
        ([0.0, 8.0], false, false, ScrollPhase::Moved),
        ([0.0, -8.0], false, false, ScrollPhase::Started),
        ([8.0, 0.0], false, false, ScrollPhase::Started),
        ([0.0, 8.0], true, false, ScrollPhase::Started),
        ([0.0, 8.0], false, true, ScrollPhase::Started),
    ] {
        let mut handoff = TrackpadStream::default();
        handoff.phase(ScrollPhase::Started, [0.0, 6.0], point, None, now, |_| {
            false
        });
        handoff.phase(ScrollPhase::Ended, [0.0; 2], point, None, now, |_| false);
        let start = handoff
            .phase(ScrollPhase::Started, [0.0; 2], point, None, now, |_| false)
            .phase;
        assert_eq!(start, ScrollPhase::Moved);
        if reset {
            handoff.reset();
        }
        if interrupted {
            handoff.interrupt();
        }
        assert_eq!(
            handoff
                .phase(ScrollPhase::Moved, next, point, None, now, |_| { false })
                .phase,
            expected
        );
    }
}

#[test]
fn cursor_burst_coalesces_into_one_move_before_window_barriers() {
    let id = HostWindowId::PRIMARY;
    let other = HostWindowId(2);
    let mut batch = MouseMotionBatch::default();
    let mut cursor = Some(PhysicalPosition::new(5.0, 40.0));
    let device = InputDeviceId(1);
    for index in 1..=10 {
        let step = f64::from(index);
        let position = PhysicalPosition::new(5.0 + 2.0 * step, 40.0 - step);
        assert!(!batch.precedes_window_event(id, Some(device)));
        batch.cursor_moved(id, device, LockOwner::None, &mut cursor, position);
        assert!(batch.precedes_window_event(other, Some(device)));
        assert!(batch.precedes_window_event(id, Some(InputDeviceId(2))));
    }
    assert!(batch.precedes_window_event(id, None));
    let motion = batch.take().unwrap();
    assert_eq!(motion.window, id);
    assert_eq!(motion.owner, LockOwner::None);
    assert_eq!(motion.delta, [20.0, -10.0]);
    assert_eq!(cursor, Some(PhysicalPosition::new(25.0, 30.0)));
    assert!(batch.take().is_none());
}

#[test]
fn pressed_cursor_reversal_flushes_the_excursion_before_it_can_be_coalesced_away() {
    let id = HostWindowId::PRIMARY;
    let press = Some(PhysicalPosition::new(5.0, 40.0));
    let mut cursor = press;
    let mut batch = MouseMotionBatch::default();
    let peak = PhysicalPosition::new(11.0, 40.0);
    let returned = PhysicalPosition::new(7.0, 40.0);
    batch.cursor_moved(id, InputDeviceId(1), LockOwner::None, &mut cursor, peak);
    assert!(!batch.cursor_retracts(None, cursor, returned));
    assert!(batch.cursor_retracts(press, cursor, returned));
    assert_eq!(batch.take().unwrap().delta, [6.0, 0.0]);
    assert_eq!(cursor, Some(peak));
    batch.cursor_moved(id, InputDeviceId(1), LockOwner::None, &mut cursor, returned);
    assert_eq!(batch.take().unwrap().delta, [-4.0, 0.0]);
}

#[test]
fn native_coordinates_normalize_invalid_scales_before_hit_testing() {
    for dpi in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e-40] {
        let coordinates = fret_host::session::SurfaceCoordinates::new([200, 100], dpi, 2.0);
        assert_eq!(coordinates.scale(), 2.0);
        assert_eq!(coordinates.logical([12.0, 24.0]), [6.0, 12.0]);
        assert_eq!(coordinates.surface().logical_size(), (100.0, 50.0));
    }
    let saturated = fret_host::session::SurfaceCoordinates::new([200, 100], 1e30, 1e30);
    assert_eq!(saturated.scale(), 1.0);
    assert_eq!(saturated.surface().logical_size(), (200.0, 100.0));
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[test]
fn ime_chaos_replay_rebases_native_marks_on_full_editor_windows() {
    use fret_core::text::{
        TextInputProjection, TextInputRequest, TextInputTarget, TextLayoutCache, TextTargetStamp,
    };
    use fret_editor::{EditorView, SelectionRange, SelectionSet};
    let mut text = TextLayoutCache::new();
    let bounds = fret_core::Rect::new(0., 0., 400., 200.);
    let projection = |view: &EditorView| {
        let TextInputProjection::Public(p) = view.input_projection() else {
            panic!()
        };
        p
    };
    for at in [0, 10000, 20000] {
        let mut view = EditorView::from_text(&"a".repeat(20000));
        view.set_focused(true, 0);
        view.attach_input(TextTargetStamp::new(
            1,
            1,
            UiTree::new().seat_stamp(fret_core::SeatId::PRIMARY),
        ));
        view.set_selection(SelectionSet::from_ranges(
            [SelectionRange::caret(at)],
            0,
            view.rope(),
        ));
        view.prepare_frame(bounds, &mut text);
        let initial = projection(&view);
        let stamp = initial.stamp();
        let pos = at - initial.window_origin_utf16();
        view.apply_input(TextInputRequest::SetMarkedText {
            expected_target: stamp.target,
            expected_content: stamp.content,
            expected_composition: stamp.composition,
            replace_range_utf16: None,
            text: "ni".into(),
            relative_selection_utf16: [2; 2],
            clauses: vec![],
        })
        .unwrap();
        view.prepare_frame(bounds, &mut text);
        let next = projection(&view);
        let origin = next.window_origin_utf16();
        let selection = next.selection_utf16().map(|i| i - origin);
        let start = at - origin;
        let mark = start..start + 2;
        assert_eq!(
            next.marked().unwrap().range(),
            fret_core::Utf16Range::new(at, at + 2)
        );
        assert_eq!(selection, [mark.end; 2]);
        #[cfg(target_os = "macos")]
        {
            let mut native = fret_platform_macos::MacOsShadowState::default();
            assert!(native.publish([1; 4], initial.text(), [pos; 2]));
            assert!(native.set_marked_text("ni".into(), 2..2, None, vec![]));
            native.pop_event().unwrap();
            assert_eq!(
                native.reconcile(
                    [1; 4],
                    next.text(),
                    selection,
                    Some(mark.clone()),
                    [initial.window_origin_utf16(), origin]
                ),
                Some([1; 4])
            );
            assert_eq!(native.marked_range(), Some(mark.clone()));
            assert_eq!(native.substring(mark).as_deref(), Some("ni"));
            assert!(native.insert_text("你".into(), None));
            assert_eq!(native.substring(start..start + 1).as_deref(), Some("你"));
        }
        #[cfg(target_os = "windows")]
        {
            use fret_platform_windows::{
                Win32ImeEvent,
                store::{LockAccess, LockRequest, TextStore},
            };
            let mut native = TextStore::default();
            native.publish(initial.text(), [pos; 2]).unwrap();
            native.enable();
            assert_eq!(native.pop_event(), Some(Win32ImeEvent::Enabled));
            assert_eq!(
                native.request_lock(LockAccess::ReadWrite, true, false),
                LockRequest::Granted
            );
            assert!(native.start_composition(pos..pos));
            native.replace(pos..pos, &[110, 105]).unwrap();
            native.finish_lock();
            assert!(matches!(
                native.pop_event(),
                Some(Win32ImeEvent::Preedit { .. })
            ));
            native
                .reconcile(next.text(), selection, Some(mark.clone()))
                .unwrap();
            assert_eq!(
                native.request_lock(LockAccess::ReadWrite, true, false),
                LockRequest::Granted
            );
            assert_eq!(native.selection().unwrap(), selection);
            native.replace(mark, &[0x4f60]).unwrap();
            native.end_composition();
            native.finish_lock();
            assert_eq!(native.pop_event(), Some(Win32ImeEvent::Commit("你".into())));
        }
        view.apply_input(TextInputRequest::CommitComposition {
            expected: next.stamp(),
            text: "你".into(),
        })
        .unwrap();
        assert_eq!(
            view.rope().to_string(),
            format!("{}你{}", "a".repeat(at), "a".repeat(20000 - at))
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn ime_chaos_replay_wayland_handoff_and_delete_batch() {
    use fret_driver::native::{ImeHandoffSession, ImeWindowEvent as Phase};
    use fret_platform_linux::{
        LinuxImeAdapter, LinuxImeCapabilities, LinuxImeCommand as C, LinuxImeEvent as E,
    };
    let mut host = ImeHandoffSession::default();
    let mut native = LinuxImeAdapter::default();
    native.enable(1, LinuxImeCapabilities::negotiate(true, false));
    host.enabled_for(1);
    assert!(host.admit(Some(1), Phase::Enabled));
    assert_eq!(native.handle(1, E::Enabled), Some(C::Enabled));
    assert!(host.admit(Some(1), Phase::Disabled));
    assert_eq!(native.handle(1, E::Disabled), Some(C::Disabled));
    assert!(host.admit(Some(1), Phase::Commit));
    assert_eq!(
        native.handle(1, E::Commit("x".into())),
        Some(C::Commit("x".into()))
    );
    assert!(!host.admit(Some(1), Phase::Commit));
    assert!(host.admit(Some(1), Phase::Preedit));
    assert!(native.publish(1, "a😀".into(), [5; 2]));
    assert!(matches!(
        native.handle(1, E::Preedit("abc".into(), Some((3, 1)))),
        Some(C::SetMarkedText {
            selection_utf16: Some([3, 1]),
            ..
        })
    ));
    assert!(matches!(
        native.handle(
            1,
            E::DeleteSurrounding {
                before_bytes: 4,
                after_bytes: 0
            }
        ),
        Some(C::DeleteSurrounding { .. })
    ));
    assert!(host.admit(Some(1), Phase::Commit));
    assert_eq!(
        native.handle(1, E::Commit("文".into())),
        Some(C::Commit("文".into()))
    );
}
