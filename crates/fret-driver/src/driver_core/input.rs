use fret_base::BaseRuntime;
use fret_core::input::InputDeviceId;
use fret_core::{
    ClipboardIntent, InputEvent, InputOrigin, InputResponse, NodeId, PointerId, UiTree,
};
use fret_data::DataStore;

use super::{NativeScroll, PhysicalPress};

#[derive(Debug)]
pub struct InputTarget<'a> {
    pub tree: &'a mut UiTree,
    pub store: &'a mut DataStore,
    pub controls: &'a mut BaseRuntime,
    pub root: NodeId,
    pub active_touches: &'a mut Vec<PointerId>,
}

/// An input sample with the physical ownership captured by the platform adapter.
#[derive(Debug)]
pub struct DriverInput<'a> {
    pub event: &'a InputEvent,
    pub origin: InputOrigin,
    pub scroll: Option<NativeScroll>,
    pub pointer: (Option<InputDeviceId>, Option<PhysicalPress>),
}

pub fn dispatch_input(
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
        pointer,
    }: DriverInput<'_>,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    match *event {
        InputEvent::PointerDown {
            id: id @ PointerId::Touch(_),
            ..
        } if origin == InputOrigin::Real && !active_touches.contains(&id) => {
            active_touches.push(id)
        }
        InputEvent::PointerUp {
            id: id @ PointerId::Touch(_),
            ..
        }
        | InputEvent::PointerCancel {
            id: id @ PointerId::Touch(_),
        } => {
            active_touches.retain(|&touch| touch != id);
        }
        InputEvent::WindowFocus(false) => active_touches.clear(),
        _ => {}
    }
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
            tree.dispatch_discrete_scroll_with(
                root,
                scroll.sample,
                scroll.modifiers,
                Default::default(),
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
            Default::default(),
            before,
        )
    };
    if let Some(request) = response.clipboard.take() {
        match request.intent() {
            ClipboardIntent::Paste => {
                if let Some(text) = clipboard(None) {
                    let _ = tree.apply_clipboard_paste(request, &text);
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

    use super::{DriverInput, InputTarget, dispatch_input};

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
            button(key: "trigger", w: 100px, h: 32px) as export part trigger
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
                BundleMountOptions {
                    extern_paths: &[binding],
                    actions: &["cancelled"],
                    tags: CONTROL_TAGS,
                    capture_properties: true,
                    ..Default::default()
                },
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
    }
}
