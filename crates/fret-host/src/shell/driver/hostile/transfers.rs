use fret_core::input::{DragKindId, DragPayload, DropTarget, PointerSequenceKey};
use fret_core::{InputOrigin, behaviors::KeepLifecycle};

use super::super::drag::{MouseDrag, MouseRoute};
use super::super::input::{InputStamp, dispatch_stamped_input, native_touch_input, wheel_phase};
use super::*;
use crate::session::input::{NativeInput, ScrollMotion, TouchPositions, TrackpadHandoff};
use crate::session::window::{ContactPhase, TouchSample, mouse_button};
use crate::session::{SurfaceCoordinates, Surfaces};
use std::time::{Duration, Instant};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, ScrollSource, TouchPhase};

const KIND: DragKindId = DragKindId(1);
const HANDLES: [[u64; 3]; 2] = [[11, 22, 33], [44, 55, 66]];

#[test]
fn native_scroll_momentum_is_scoped_to_the_device_and_sequence() {
    use fret_core::layout::{LayoutPass, Length, Overflow, ViewportMetrics};

    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(100.0);
            style.overflow_y = Overflow::Scroll;
        }),
    );
    tree.spawn_child(
        root,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(100.0);
            style.height = Length::Px(400.0);
            style.flex_shrink = 0.0;
        }),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
    assert_eq!(tree.scroll_limit(root), [0.0, 300.0]);
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut adapter = TrackpadHandoff::default();
    let mut native = NativeInput::default();
    let mapping = SurfaceCoordinates::new([100; 2], 1.0, 1.0).mapping();
    let now = Instant::now();
    let send = |adapter: &mut TrackpadHandoff,
                native: &mut NativeInput,
                ui: &mut HostedSurface,
                device,
                delta,
                phase,
                millis| {
        let scroll = adapter
            .sample(
                native,
                (device, PointerId::Mouse),
                wheel_phase(
                    delta,
                    phase,
                    ScrollSource::Unknown,
                    mapping,
                    Default::default(),
                )
                .unwrap(),
                [20.0; 2],
                Some(SurfaceId::ROOT),
                now + Duration::from_millis(millis),
                ScrollMotion::InferMomentum,
                |_| false,
            )
            .unwrap();
        assert_eq!(scroll.sample.time_ns(), millis * 1_000_000);
        dispatch_stamped_input(
            ui,
            &scroll.event(),
            InputOrigin::Real,
            InputStamp::Scroll(scroll),
            |_| None,
        );
        scroll.sample.source()
    };
    let [first, second] = [InputDeviceId(7), InputDeviceId(8)];
    let pixels =
        |vertical: f64| MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, -vertical));
    let first_scroll = send(
        &mut adapter,
        &mut native,
        &mut ui,
        first,
        pixels(3.0),
        TouchPhase::Started,
        0,
    );
    let second_scroll = send(
        &mut adapter,
        &mut native,
        &mut ui,
        second,
        pixels(4.0),
        TouchPhase::Started,
        1,
    );
    for (index, source) in [first_scroll, second_scroll].into_iter().enumerate() {
        assert_eq!(
            source,
            send(
                &mut adapter,
                &mut native,
                &mut ui,
                source.device(),
                pixels(0.0),
                TouchPhase::Ended,
                2 + index as u64
            )
        );
        assert_eq!(
            ui.tree.scroll_session_state(root, source),
            Some(ScrollSessionState::AwaitMomentum)
        );
    }
    send(
        &mut adapter,
        &mut native,
        &mut ui,
        InputDeviceId(9),
        MouseScrollDelta::LineDelta(0.0, -1.0),
        TouchPhase::Moved,
        4,
    );
    assert_eq!(ui.tree.scroll_offset(root)[1], 31.0);
    assert_eq!(
        first_scroll,
        send(
            &mut adapter,
            &mut native,
            &mut ui,
            first,
            pixels(5.0),
            TouchPhase::Moved,
            5
        )
    );
    assert_eq!(
        second_scroll,
        send(
            &mut adapter,
            &mut native,
            &mut ui,
            second,
            pixels(6.0),
            TouchPhase::Moved,
            6
        )
    );
    assert_eq!(
        first_scroll,
        send(
            &mut adapter,
            &mut native,
            &mut ui,
            first,
            pixels(90.0),
            TouchPhase::Cancelled,
            7
        )
    );
    assert_eq!(ui.tree.scroll_session_state(root, first_scroll), None);
    assert_eq!(
        ui.tree.scroll_session_state(root, second_scroll),
        Some(ScrollSessionState::NativeMomentum)
    );
    assert_eq!(
        second_scroll,
        send(
            &mut adapter,
            &mut native,
            &mut ui,
            second,
            pixels(7.0),
            TouchPhase::Moved,
            8
        )
    );
    assert_eq!(ui.tree.scroll_offset(root)[1], 49.0);
}

fn native_surface() -> (HostedSurface, [NodeId; 2]) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0.0, 0.0, 120.0, 60.0))
        .unwrap();
    let nodes = [0.0, 60.0].map(|x| {
        let node = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.node_mut(node)
            .unwrap()
            .set_bounds(Rect::new(x, 0.0, 60.0, 60.0))
            .unwrap();
        node
    });
    (
        HostedSurface::new(tree, Default::default(), Default::default(), root),
        nodes,
    )
}

#[test]
fn native_touch_contacts_with_the_same_id_keep_independent_sequences() {
    let (mut ui, nodes) = native_surface();
    let mut native = NativeInput::default();
    let mut touches = TouchPositions::default();
    let _ = native.sequence();
    let time = Instant::now();
    let mapping = SurfaceCoordinates::new([120, 60], 1.0, 1.0).mapping();
    for node in nodes {
        ui.tree.set_click_action(node, Some(ActionId(81)));
    }
    let mut send = |ui: &mut HostedSurface, index: usize, phase, x| {
        let device = InputDeviceId(7 + index as u64);
        let touch = TouchSample {
            device_id: Some(index as i64),
            id: 23,
            phase,
            location: PhysicalPosition::new(x, 15.0),
        };
        let (event, press) =
            native_touch_input(&mut touches, &mut native, device, mapping, touch, time).unwrap();
        assert_eq!(press.device, device);
        let response = dispatch_stamped_input(
            ui,
            &event,
            InputOrigin::Real,
            InputStamp::Pointer(device, Some(press)),
            |_| None,
        );
        (press, response)
    };
    let [first, second] = [0, 1].map(|index| {
        let x = [15.0, 75.0][index];
        let (press, response) = send(&mut ui, index, ContactPhase::Started, x);
        assert_eq!(response.target, Some(nodes[index]));
        press
    });
    assert_ne!(first, second);
    for (index, press) in [first, second].into_iter().enumerate() {
        let gesture = ui
            .tree
            .gesture_arena()
            .active_id(press)
            .expect("native sequence reaches Core");
        assert_eq!(
            ui.tree.gesture_arena().sequence(gesture).unwrap().key,
            press
        );
        assert_eq!(
            ui.tree
                .pointer_capture_for_device(press.device, press.pointer)
                .unwrap()
                .target(),
            nodes[index]
        );
        assert_eq!(
            send(&mut ui, index, ContactPhase::Moved, [17.0, 77.0][index]).0,
            press
        );
    }
    assert_eq!(send(&mut ui, 0, ContactPhase::Ended, 17.0).0, first);
    assert!(ui.tree.gesture_arena().active_id(first).is_none());
    assert!(ui.tree.gesture_arena().active_id(second).is_some());
    assert_eq!(send(&mut ui, 1, ContactPhase::Cancelled, 77.0).0, second);
    assert!(ui.tree.gesture_arena().active_id(second).is_none());
    assert!(ui.active_touches.is_empty());
    assert_eq!(ui.tree.pending_actions().len(), 1);
}

#[test]
fn native_mice_keep_independent_transfers_within_and_across_windows() {
    let (mut source, nodes) = native_surface();
    let (mut receiver, targets) = native_surface();
    for ((node, target), handles) in nodes.into_iter().zip(targets).zip(HANDLES) {
        source
            .tree
            .set_drag_source(node, Some(DragPayload::with_handles(KIND, handles)));
        receiver
            .tree
            .set_drop_target(target, Some(DropTarget::new(KIND)));
    }
    let start = SurfaceId::ROOT;
    let destination = SurfaceId(2);
    let window = HostWindowId::PRIMARY;
    let other = HostWindowId(2);
    let mapping = SurfaceCoordinates::new([120, 60], 1.0, 1.0).mapping();
    let mut mouse = MouseDrag::default();
    let _ = mouse.native.sequence();
    let mut presses = Vec::new();
    let native_button = |state: ElementState, button| {
        if state.is_pressed() {
            PointerPhase::Down(mouse_button(button))
        } else {
            PointerPhase::Up(mouse_button(button))
        }
    };
    for (device, x) in [(InputDeviceId(4), 15.0), (InputDeviceId(5), 75.0)] {
        mouse.native.cursor_mut(window, device).position = Some(PhysicalPosition::new(x, 15.0));
        let down = native_button(ElementState::Pressed, MouseButton::Left);
        let Some(MouseRoute::Pointer(Some(press))) = mouse.route(window, device, down) else {
            panic!("native mouse press expected");
        };
        let event = mouse
            .input_event(window, device, down, mapping, Some(press))
            .unwrap();
        dispatch_stamped_input(
            &mut source,
            &event,
            InputOrigin::Real,
            InputStamp::Pointer(device, Some(press)),
            |_| None,
        );
        presses.push(press);
    }
    for (press, x) in presses.iter().copied().zip([25.0, 85.0]) {
        mouse.native.cursor_mut(window, press.device).position =
            Some(PhysicalPosition::new(x, 15.0));
        let movement = PointerPhase::Move([10.0, 0.0]);
        assert!(
            matches!(mouse.route(window, press.device, movement), Some(MouseRoute::Pointer(Some(key))) if key == press)
        );
        let event = mouse
            .input_event(window, press.device, movement, mapping, Some(press))
            .unwrap();
        dispatch_stamped_input(
            &mut source,
            &event,
            InputOrigin::Real,
            InputStamp::Pointer(press.device, Some(press)),
            |_| None,
        );
        assert_eq!(
            mouse
                .track_transfer(window, start, press, &source)
                .unwrap()
                .press(),
            Some(press)
        );
    }
    assert_eq!(source.tree.active_transfer_drags().count(), 2);
    let mut surfaces = Surfaces::from([
        (start, (Box::new(source), KeepLifecycle::Keep)),
        (destination, (Box::new(receiver), KeepLifecycle::Keep)),
    ]);
    for ((press, x), target) in presses.iter().copied().zip([25.0, 85.0]).zip(targets) {
        let point = [x, 15.0];
        assert_eq!(
            mouse.detach_from(&mut surfaces, press),
            Some((window, start))
        );
        assert!(mouse.attach_at(&mut surfaces, press, other, destination, point));
        let ui = &mut surfaces.get_mut(&destination).unwrap().0;
        let event = PointerPhase::Move([0.0; 2]).at(press.pointer, point);
        assert_eq!(
            dispatch_stamped_input(
                ui,
                &event,
                InputOrigin::Real,
                InputStamp::Transfer(press),
                |_| None
            )
            .target,
            Some(target)
        );
    }
    let first = presses[0];
    let second = presses[1];
    let right_up = native_button(ElementState::Released, MouseButton::Right);
    assert!(mouse.route(other, first.device, right_up).is_none());
    let release = native_button(ElementState::Released, MouseButton::Left);
    let ui = &mut surfaces.get_mut(&destination).unwrap().0;
    let stale = PointerSequenceKey {
        sequence: PhysicalSequenceId(first.sequence.0 - 1),
        ..first
    };
    let event = release.at(first.pointer, [25.0, 15.0]);
    assert!(
        !dispatch_stamped_input(
            ui,
            &event,
            InputOrigin::Real,
            InputStamp::Transfer(stale),
            |_| None
        )
        .consumed
    );
    assert_eq!(ui.tree.active_transfer_drags().count(), 2);
    for ((press, x), target) in presses.into_iter().zip([25.0, 85.0]).zip(targets) {
        assert!(
            matches!(mouse.route(other, press.device, release), Some(MouseRoute::Transfer(key)) if key == press)
        );
        let event = release.at(press.pointer, [x, 15.0]);
        assert_eq!(
            dispatch_stamped_input(
                ui,
                &event,
                InputOrigin::Real,
                InputStamp::Transfer(press),
                |_| None
            )
            .target,
            Some(target)
        );
        assert!(ui.tree.transfer_drag(first).is_none());
        assert_eq!(ui.tree.transfer_drag(second).is_some(), press == first);
    }
}
