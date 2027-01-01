use fret_base::BaseRuntime;
use fret_core::input::InputDeviceId;
use fret_core::{
    ClipboardIntent, InputEvent, InputOrigin, InputResponse, InputSample, NodeId, PointerId,
    SeatStamp, UiTree,
};
use fret_data::DataStore;

use super::{NativeScroll, PhysicalPress};

/// Exclusive runtime state borrowed for one surface input dispatch.
#[derive(Debug)]
pub struct InputTarget<'a> {
    tree: &'a mut UiTree,
    store: &'a mut DataStore,
    controls: &'a mut BaseRuntime,
    root: NodeId,
    active_touches: &'a mut Vec<PointerId>,
}

impl<'a> InputTarget<'a> {
    /// Borrows a surface and its active touch list for one input dispatch.
    pub fn new(
        tree: &'a mut UiTree,
        store: &'a mut DataStore,
        controls: &'a mut BaseRuntime,
        root: NodeId,
        active_touches: &'a mut Vec<PointerId>,
    ) -> Self {
        Self {
            tree,
            store,
            controls,
            root,
            active_touches,
        }
    }
}

/// An input sample with the physical ownership captured by the platform adapter.
#[derive(Debug)]
pub struct DriverInput<'a> {
    event: &'a InputEvent,
    origin: InputOrigin,
    scroll: Option<NativeScroll>,
    wheel_glide: bool,
    pointer: (Option<InputDeviceId>, Option<PhysicalPress>),
}

impl<'a> DriverInput<'a> {
    /// Starts a normalized event without native scroll or pointer metadata.
    pub fn new(event: &'a InputEvent, origin: InputOrigin) -> Self {
        Self {
            event,
            origin,
            scroll: None,
            wheel_glide: false,
            pointer: (None, None),
        }
    }

    /// Attaches the native scroll sequence for this event, when available.
    pub fn with_scroll(mut self, scroll: Option<NativeScroll>) -> Self {
        self.scroll = scroll;
        self
    }

    /// Enables animation for discrete, unhandled native wheel ticks only.
    pub fn with_wheel_glide(mut self, enabled: bool) -> Self {
        self.wheel_glide = enabled;
        self
    }

    /// Records the source device and press captured by the adapter.
    pub fn with_pointer(
        mut self,
        device: Option<InputDeviceId>,
        press: Option<PhysicalPress>,
    ) -> Self {
        self.pointer = (device, press);
        self
    }

    /// Normalized event to deliver to the surface.
    pub fn event(&self) -> &'a InputEvent {
        self.event
    }

    /// Input provenance used when routing and tracking contacts.
    pub fn origin(&self) -> InputOrigin {
        self.origin
    }

    /// Native scroll sequence metadata accompanying a wheel or trackpad event.
    pub fn scroll(&self) -> Option<NativeScroll> {
        self.scroll
    }

    /// Device and active physical press when known to the adapter.
    pub fn pointer(&self) -> (Option<InputDeviceId>, Option<PhysicalPress>) {
        self.pointer
    }
}

/// Ends retained input after publication failed, using the original routing identity.
pub fn dispatch_cleanup(
    target: InputTarget<'_>,
    input: DriverInput<'_>,
    seat: SeatStamp,
) -> InputResponse {
    let InputTarget {
        tree,
        store,
        controls,
        root,
        active_touches,
    } = target;
    let DriverInput {
        event,
        origin,
        scroll,
        wheel_glide: _,
        pointer: (device, press),
    } = input;
    // Cleanup has no controller callback to complete a deferred handoff.
    let cancelled;
    let event = if let InputEvent::TrackpadScroll {
        id,
        point,
        modifiers,
        phase: fret_core::ScrollPhase::Ended | fret_core::ScrollPhase::Cancelled,
        ..
    } = *event
    {
        cancelled = InputEvent::TrackpadScroll {
            id,
            point,
            modifiers,
            phase: fret_core::ScrollPhase::Cancelled,
            delta: [0.; 2],
        };
        &cancelled
    } else {
        event
    };
    let device = press
        .map(|press| press.device)
        .or(device)
        .unwrap_or_default();
    let context = tree.input_context(root, event, device, None);
    if seat.seat != context.seat || !tree.is_seat_stamp_live(seat) {
        return InputResponse::default().with(|response| response.suppressed = true);
    }
    if let InputEvent::KeyUp { stroke } = event {
        controls.cancel_intercepted_key_release_for_device(tree, root, seat, device, stroke);
        return InputResponse::default().with(|response| response.consumed = true);
    }
    if matches!(event, InputEvent::WindowFocus(false)) {
        controls.retire_surface_input_captures(tree, root, false);
    }
    // Native touch IDs belong to one contact. The stamped release can end a
    // contact that a controller consumed before Core saw its PointerDown.
    let released_press = press.filter(|press| {
        press.device == device
            && match event {
                InputEvent::PointerUp { id, button, .. } => {
                    press.pointer == *id && press.button == *button
                }
                InputEvent::PointerCancel { id } => press.pointer == *id,
                _ => false,
            }
    });
    let ends_native_touch =
        released_press.is_some_and(|press| matches!(press.pointer, PointerId::Touch(_)));
    let captured = released_press
        .is_some_and(|press| controls.cancel_captured_pointer_for_cleanup(tree, root, press));
    let before = controls.capture_input_with_sequence(tree, event, origin, (Some(device), press));
    let mut response = if let Some(scroll) = scroll {
        tree.dispatch_scroll_sample_with_options(
            root,
            scroll.routed(event).sample,
            scroll.modifiers,
            Default::default(),
        )
    } else {
        tree.dispatch_input_with_context(
            context,
            InputSample {
                event: event.clone(),
                origin,
            },
            None,
            None,
            press,
        )
    };
    if ends_native_touch || !response.suppressed {
        note_touch(active_touches, event, origin);
    }
    if !response.suppressed {
        controls.route_host_input(tree, store, root, event, before, &mut response);
    }
    response.consumed |= captured;
    response
}

fn note_touch(touches: &mut Vec<PointerId>, event: &InputEvent, origin: InputOrigin) {
    match *event {
        InputEvent::PointerDown {
            id: id @ PointerId::Touch(_),
            ..
        } if origin == InputOrigin::Real && !touches.contains(&id) => touches.push(id),
        InputEvent::PointerUp {
            id: id @ PointerId::Touch(_),
            ..
        }
        | InputEvent::PointerCancel {
            id: id @ PointerId::Touch(_),
        } => {
            touches.retain(|&touch| touch != id);
        }
        InputEvent::WindowFocus(false) => touches.clear(),
        _ => {}
    }
}

/// Routes input through the tree and controls without external file observations.
pub fn dispatch_input(
    target: InputTarget<'_>,
    input: DriverInput<'_>,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    dispatch_input_with_files(target, input, &[], clipboard)
}

/// Dispatches native input with the host's current observations of any external paths.
pub fn dispatch_input_with_files(
    InputTarget {
        tree,
        store,
        controls,
        root,
        active_touches,
    }: InputTarget<'_>,
    DriverInput {
        event,
        origin,
        scroll,
        wheel_glide,
        pointer,
    }: DriverInput<'_>,
    files: &[fret_core::input::FileMetadata],
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    note_touch(active_touches, event, origin);
    let before = if let Some(scroll) = scroll {
        controls.capture_input_for_device(tree, event, origin, scroll.sample.source.device)
    } else {
        controls.capture_input_with_sequence(tree, event, origin, pointer)
    };
    let mut response = if let Some(scroll) = scroll {
        let mut handled = false;
        let handle = |tree: &mut fret_core::UiTree, event: &InputEvent| {
            if origin == InputOrigin::TouchEmulated {
                return None;
            }
            let response =
                controls.pre_dispatch(tree, store, root, event, Default::default(), before);
            handled = response.is_some();
            response
        };
        let response = if scroll.state.is_some() {
            tree.dispatch_scroll_sample_with(
                root,
                scroll.sample,
                scroll.modifiers,
                Default::default(),
                handle,
            )
        } else {
            tree.dispatch_discrete_scroll_with_glide(
                root,
                scroll.sample,
                scroll.modifiers,
                Default::default(),
                wheel_glide && origin == InputOrigin::Real,
                handle,
            )
        };
        if handled {
            return response;
        }
        response
    } else {
        if origin != InputOrigin::TouchEmulated
            && let Some(response) =
                controls.pre_dispatch(tree, store, root, event, Default::default(), before)
        {
            return response;
        }
        controls.dispatch_captured_input(
            tree,
            store,
            root,
            event.clone().with_origin(origin),
            fret_core::DispatchOptions::default().with_file_metadata(files),
            before,
        )
    };
    if let Some(request) = response.clipboard.take() {
        match request.intent() {
            ClipboardIntent::Paste => {
                if let Some(text) = clipboard(None) {
                    let _ = controls.apply_clipboard_paste(tree, request, &text);
                }
            }
            intent => {
                if tree
                    .clipboard_text(request)
                    .is_some_and(|text| clipboard(Some(text)).is_some())
                    && intent == ClipboardIntent::Cut
                {
                    let _ = tree.confirm_clipboard_cut(request);
                }
            }
        }
    }
    controls.route_host_input(tree, store, root, event, before, &mut response);
    response
}

#[cfg(test)]
mod tests {
    use fret_base::{BaseRuntime, CONTROL_TAGS};
    use fret_core::{
        ActiveInputDevice, InputDeviceId, InputEvent, InputOrigin, InputRoutingVerdict,
        PointerButton, PointerId, SeatId, UiTree,
        input::{PhysicalSequenceId, PointerSequenceKey},
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::{
        DataStore,
        runtime::{BundleMountOptions, FretBundle},
    };

    use super::{DriverInput, InputTarget, dispatch_cleanup, dispatch_input};

    #[test]
    fn driver_pin_paste_and_undo_are_one_edit() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
export component Main() {
    pin_input(length: 6, pattern: .numeric, default_value: "123456") {
        text_input(key: "editor", w: 160px, h: 32px) @wire(headless::PinInput::Input) as export part input
    }
}"#,
        )
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut controls = BaseRuntime::default();
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(CONTROL_TAGS)
                    .with(|options| options.capture_properties = true),
            )
            .unwrap();
        controls
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
        controls.sync_layout(&mut tree);
        let editor = mount
            .live_nodes()
            .find(|&id| tree.key(id) == Some("editor"))
            .unwrap();
        assert!(tree.set_focus_in(mount.root(), editor));
        assert!(tree.set_text_selection_utf16(editor, [2, 4]));
        let mut active_touches = Vec::new();
        for (letter, expected) in [("v", "987654"), ("z", "123456")] {
            let stroke = fret_core::KeyStroke::logical(
                fret_core::KeyCode::Character(letter.into()),
                tree.shortcut_platform().primary_modifiers(),
            );
            let event = InputEvent::KeyDown {
                stroke,
                repeat: false,
            };
            let response = dispatch_input(
                InputTarget {
                    tree: &mut tree,
                    store: &mut store,
                    controls: &mut controls,
                    root: mount.root(),
                    active_touches: &mut active_touches,
                },
                DriverInput {
                    event: &event,
                    origin: InputOrigin::Real,
                    scroll: None,
                    wheel_glide: false,
                    pointer: (None, None),
                },
                |_| Some("９８-７６５４".into()),
            );
            assert!(response.consumed);
            assert_eq!(tree.text_edit(editor).unwrap().draft(), expected);
        }
    }

    #[test]
    fn dispatch_input_forwards_pointer_sequence_credentials_to_staged_capture() {
        const PLAYER: SeatId = SeatId(2);
        const FIRST_MOUSE: InputDeviceId = InputDeviceId(41);
        const SOURCE: &str = r#"@fret(1)
extern binding: String
action cancelled()
export component Main() {
    col {
        input_capture(key: "capture", value <=> binding) {
            on cancel => emit cancelled()
            button(key: "trigger", w: 100px, h: 32px) @wire(headless::InputCapture::Trigger) as export part trigger
        }
        button(key: "other", w: 100px, h: 32px)
    }
}
"#;
        let bundle = FretBundle::compile_single_module(SOURCE).expect("compile @fret(1) bundle");
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let binding = store.path("binding");
        assert!(store.set(binding, "Unset".into()));
        let mut controls = BaseRuntime::default();
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[binding])
                    .with_actions(&["cancelled"])
                    .with_tags(CONTROL_TAGS)
                    .with(|options| options.capture_properties = true),
            )
            .expect("mount verified bundle");
        controls
            .attach_bundle(&mut tree, &mut store, &mount)
            .expect("attach bundle controls");
        tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
        controls.sync_layout(&mut tree);
        tree.set_pointer_device_seat(FIRST_MOUSE, PLAYER);

        let trigger = mount
            .live_nodes()
            .find(|&id| tree.key(id) == Some("trigger"))
            .expect("trigger node");
        let other = mount
            .live_nodes()
            .find(|&id| tree.key(id) == Some("other"))
            .expect("other node");
        assert!(tree.set_focus_for_seat(mount.root(), PLAYER, trigger));

        let mut active_touches = Vec::new();
        let send = |tree: &mut UiTree,
                    store: &mut DataStore,
                    controls: &mut BaseRuntime,
                    active_touches: &mut Vec<PointerId>,
                    event: &InputEvent,
                    pointer| {
            dispatch_input(
                InputTarget {
                    tree,
                    store,
                    controls,
                    root: mount.root(),
                    active_touches,
                },
                DriverInput {
                    event,
                    origin: InputOrigin::Real,
                    scroll: None,
                    wheel_glide: false,
                    pointer,
                },
                |_| None,
            )
        };

        let confirm = InputEvent::Confirm {
            device: ActiveInputDevice::Gamepad,
            seat: PLAYER,
        };
        assert!(
            send(
                &mut tree,
                &mut store,
                &mut controls,
                &mut active_touches,
                &confirm,
                (None, None),
            )
            .consumed
        );

        let bounds = tree.visual_bounds(other).expect("other bounds");
        let point = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let pointer = |sequence| {
            (
                Some(InputDeviceId::DEFAULT),
                Some(PointerSequenceKey {
                    device: FIRST_MOUSE,
                    pointer: id,
                    button,
                    sequence: PhysicalSequenceId(sequence),
                }),
            )
        };

        let down = InputEvent::PointerDown { id, button, point };
        assert!(
            send(
                &mut tree,
                &mut store,
                &mut controls,
                &mut active_touches,
                &down,
                pointer(10),
            )
            .consumed
        );

        let up = InputEvent::PointerUp { id, button, point };
        for (sequence, swallow) in [(9, false), (10, true), (10, false)] {
            let response = send(
                &mut tree,
                &mut store,
                &mut controls,
                &mut active_touches,
                &up,
                pointer(sequence),
            );
            assert_eq!(response.seat, PLAYER);
            assert_eq!(response.pointer_device, FIRST_MOUSE);
            if swallow {
                assert!(response.consumed);
                assert!(!response.suppressed);
                assert_eq!(response.verdict, InputRoutingVerdict::ControlDefault);
                assert_eq!(response.target, None);
            } else {
                assert!(
                    response.suppressed,
                    "Core must reject stale or duplicate sequence {sequence}"
                );
                assert_eq!(response.verdict, InputRoutingVerdict::CleanupOnly);
            }
        }

        // An input_capture can consume the press before Core creates a held sequence.
        assert!(tree.set_focus_for_seat(mount.root(), PLAYER, trigger));
        assert!(
            send(
                &mut tree,
                &mut store,
                &mut controls,
                &mut active_touches,
                &confirm,
                (None, None)
            )
            .consumed
        );
        let id = PointerId::Touch(5);
        let press = PointerSequenceKey {
            device: FIRST_MOUSE,
            pointer: id,
            button,
            sequence: PhysicalSequenceId(11),
        };
        let pointer = (Some(InputDeviceId::DEFAULT), Some(press));
        assert!(
            send(
                &mut tree,
                &mut store,
                &mut controls,
                &mut active_touches,
                &InputEvent::PointerDown { id, button, point },
                pointer
            )
            .consumed
        );
        assert_eq!(active_touches, [id]);
        assert!(tree.pointer_capture_for_device(FIRST_MOUSE, id).is_none());
        let seat = tree.seat_stamp(PLAYER);
        let response = dispatch_cleanup(
            InputTarget {
                tree: &mut tree,
                store: &mut store,
                controls: &mut controls,
                root: mount.root(),
                active_touches: &mut active_touches,
            },
            DriverInput {
                event: &InputEvent::PointerCancel { id },
                origin: InputOrigin::Real,
                scroll: None,
                wheel_glide: false,
                pointer,
            },
            seat,
        );
        assert!(response.suppressed, "Core must not own the consumed press");
        assert!(active_touches.is_empty());
        assert!(
            response.consumed,
            "cleanup must retire the control-owned press"
        );
        let response = send(
            &mut tree,
            &mut store,
            &mut controls,
            &mut active_touches,
            &InputEvent::PointerUp { id, button, point },
            pointer,
        );
        assert!(
            response.suppressed,
            "the consumed release must not be retained after cleanup"
        );

        assert!(tree.set_focus_for_seat(mount.root(), PLAYER, trigger));
        assert!(
            send(
                &mut tree,
                &mut store,
                &mut controls,
                &mut active_touches,
                &confirm,
                (None, None)
            )
            .consumed
        );
        let press = PointerSequenceKey {
            sequence: PhysicalSequenceId(12),
            ..press
        };
        let pointer = (Some(InputDeviceId::DEFAULT), Some(press));
        assert!(
            send(
                &mut tree,
                &mut store,
                &mut controls,
                &mut active_touches,
                &InputEvent::PointerDown { id, button, point },
                pointer
            )
            .consumed
        );
        let blur = InputEvent::WindowFocus(false);
        let seat = tree.seat_stamp(tree.seat_for_input(&blur, InputDeviceId::DEFAULT));
        dispatch_cleanup(
            InputTarget {
                tree: &mut tree,
                store: &mut store,
                controls: &mut controls,
                root: mount.root(),
                active_touches: &mut active_touches,
            },
            DriverInput {
                event: &blur,
                origin: InputOrigin::Real,
                scroll: None,
                wheel_glide: false,
                pointer: (None, None),
            },
            seat,
        );
        assert!(!tree.window_has_focus(mount.root()));
        assert!(active_touches.is_empty());
        send(
            &mut tree,
            &mut store,
            &mut controls,
            &mut active_touches,
            &InputEvent::WindowFocus(true),
            (None, None),
        );
        let stale = send(
            &mut tree,
            &mut store,
            &mut controls,
            &mut active_touches,
            &InputEvent::PointerUp { id, button, point },
            pointer,
        );
        assert!(
            stale.suppressed,
            "blur must retire captured presses before refocus"
        );
    }
}
