use super::*;

#[test]
fn native_cursor_mapping_covers_directional_and_feedback_icons() {
    assert_eq!(cursor_icon(CursorIcon::None), None);
    macro_rules! check {
        ($($variant:ident),+ $(,)?) => {
            $(assert_eq!(cursor_icon(CursorIcon::$variant), Some(WinitCursor::$variant));)+
        };
    }
    check!(
        Default,
        Pointer,
        Text,
        Crosshair,
        Grab,
        Grabbing,
        EwResize,
        NsResize,
        NeswResize,
        NwseResize,
        ColResize,
        RowResize,
        Move,
        NotAllowed,
        Wait,
        Progress,
        Help,
        Copy,
        ZoomIn,
        ZoomOut,
        Cell,
        Alias,
        NoDrop,
        ContextMenu,
        AllScroll,
        NwResize,
        NeResize,
        SwResize,
        SeResize,
        NResize,
        SResize,
        EResize,
        WResize
    );
}

#[test]
fn touch_mouse_echo_cannot_start_or_end_a_host_mouse_press() {
    let at = Instant::now();
    let touch = PhysicalPosition::new(30.0, 50.0);
    let real = PhysicalPosition::new(10.0, 10.0);
    let mut echo = TouchMouseEcho::default();
    let contact = |id, phase| TouchSample {
        device_id: None,
        id,
        phase,
        location: touch,
    };
    let button = |position, pressed| MouseSample::Button {
        position,
        pressed,
        button: PointerButton::Primary,
    };
    let movement = |position| MouseSample::Moved { position };
    echo.note_touch(contact(1, ContactPhase::Started), at);
    assert_eq!(echo.origin(movement(touch), at), InputOrigin::TouchEmulated);
    assert_eq!(
        echo.origin(button(touch, true), at),
        InputOrigin::TouchEmulated
    );
    let later = at + Duration::from_secs(1);
    assert_eq!(
        echo.origin(movement(touch), later),
        InputOrigin::TouchEmulated
    );
    assert_eq!(
        echo.origin(button(touch, false), later),
        InputOrigin::TouchEmulated
    );

    echo.note_touch(contact(1, ContactPhase::Ended), later);
    assert_eq!(echo.origin(button(touch, true), later), InputOrigin::Real);
    echo.note_touch(contact(2, ContactPhase::Started), later);
    assert_eq!(echo.origin(button(touch, false), later), InputOrigin::Real);
    assert_eq!(echo.origin(movement(real), later), InputOrigin::Real);
    assert_eq!(echo.origin(button(real, true), later), InputOrigin::Real);
    assert_eq!(echo.origin(button(real, false), later), InputOrigin::Real);
}

#[test]
fn native_ime_commit_uses_the_platform_confirm_forwarding_policy_across_redraw() {
    use fret_core::{FocusMode, NodeKind, NodeStyle, UiTree};
    use winit::keyboard::{Key, NamedKey};

    for named in [NamedKey::Enter, NamedKey::Escape] {
        for (os, forwards_confirm) in [("macos", false), ("windows", true)] {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Text("".into()),
                NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
            );
            tree.set_text_input(root, Some(Default::default()));
            assert!(tree.set_focus_in(root, root));
            let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
            for ime in [
                Ime::Preedit("に".into(), Some((3, 3))),
                Ime::Preedit(String::new(), None),
                Ime::Commit("日本".into()),
            ] {
                let consumes_key = native_ime_consumes_terminating_key(os, &ime);
                assert!(surface_input(&mut ui, &ime_input(ime).unwrap(), |_| None).consumed);
                if consumes_key {
                    ui.tree.finish_ime_key_sequence(root);
                }
            }
            assert_eq!(ui.tree.text_edit(root).unwrap().draft(), "日本");
            if named == NamedKey::Enter {
                let _ = ui.tree.tick_animations(0.016);
            }
            let dispatch_key = |ui: &mut HostedSurface, state| {
                let mut owned = None;
                super::super::NativeKey {
                    key: &Key::Named(named),
                    key_without_modifiers: None,
                    physical_key: None,
                    state,
                    repeat: false,
                    text: None,
                    modifiers: Default::default(),
                    right_alt: false,
                    is_synthetic: false,
                }
                .dispatch(|event| {
                    let response = surface_input(ui, &event, |_| None);
                    owned = Some(response.ime_owned);
                    response
                });
                owned.unwrap()
            };
            let pressed_owned = dispatch_key(&mut ui, ElementState::Pressed);
            let released_owned = dispatch_key(&mut ui, ElementState::Released);
            assert_eq!(pressed_owned, forwards_confirm);
            assert_eq!(released_owned, forwards_confirm);
            assert!(!dispatch_key(&mut ui, ElementState::Pressed));
        }
    }
}

#[test]
fn native_clipboard_and_ime_commit_cancel_the_shortcut_prefix() {
    use std::time::Duration;

    use fret_core::{
        ActionId, FocusMode, KeyBinding, KeyChord, KeyCode, KeyStroke, NodeKind, NodeStyle, UiTree,
    };

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Text("copy me".into()),
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    );
    tree.set_text_input(root, Some(Default::default()));
    assert!(tree.set_focus_in(root, root));
    assert!(tree.set_text_selection_utf16(root, [0, 4]));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let primary = ui.tree.shortcut_platform().primary_modifiers();
    let letter = |letter: &str| KeyStroke::logical(KeyCode::Character(letter.into()), primary);
    let prefix = letter("k");
    for mut binding in [
        KeyBinding::new(KeyChord::single(prefix.clone()), ActionId(1)),
        KeyBinding::new(
            KeyChord::new([prefix.clone().into(), letter("r").into()]).unwrap(),
            ActionId(2),
        ),
    ] {
        binding = binding.with_allow_in_text_input(true);
        ui.tree.keymap_mut().bind(binding);
    }
    let key = |stroke| InputEvent::KeyDown {
        stroke,
        repeat: false,
    };
    let reject = |_: Option<&str>| panic!("unexpected clipboard access");
    let start = ui.clock.instant_at(Duration::from_secs(5)).unwrap();
    assert!(!ui.advance_shortcut_clock(start));
    assert!(surface_input(&mut ui, &key(prefix.clone()), reject).consumed);
    assert!(ui.shortcut_deadline().is_some());
    assert!(
        surface_input(&mut ui, &key(letter("c")), |write| {
            assert_eq!(write, Some("copy"));
            Some(String::new())
        })
        .consumed
    );
    assert!(ui.shortcut_deadline().is_none());
    assert!(!ui.advance_shortcut_clock(start + Duration::from_secs(2)));
    assert!(ui.tree.pending_actions().is_empty());

    assert!(surface_input(&mut ui, &key(prefix), reject).consumed);
    assert!(ui.shortcut_deadline().is_some());
    assert!(ui.tree.marked_range_utf16(root).is_none());
    let commit = ime_input(Ime::Commit("あ".into())).unwrap();
    assert!(surface_input(&mut ui, &commit, reject).consumed);
    assert!(ui.shortcut_deadline().is_none());
    assert!(!ui.advance_shortcut_clock(start + Duration::from_secs(4)));
    assert_eq!(ui.tree.text_edit(root).unwrap().draft(), "あ me");
    assert!(ui.tree.pending_actions().is_empty());
}

#[test]
fn shortcut_timeout_uses_monotonic_clock_without_animation_frames() {
    use std::time::Duration;

    use fret_core::{
        ActionId, KeyBinding, KeyChord, KeyCode, KeyStroke, NodeKind, NodeStyle, UiAction, UiTree,
    };

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let stroke = |key| KeyStroke::logical(KeyCode::Function(key), Default::default());
    let prefix = stroke(2);
    let binding = KeyBinding::new(KeyChord::single(prefix.clone()), ActionId(1))
        .with_args(Some("short".into()));
    tree.keymap_mut().bind(binding);
    tree.keymap_mut().bind(KeyBinding::new(
        KeyChord::new([prefix.clone().into(), stroke(3).into()]).unwrap(),
        ActionId(2),
    ));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let start = ui.clock.instant_at(Duration::from_secs(10)).unwrap();
    assert!(!ui.advance_shortcut_clock(start));
    assert!(
        surface_input(
            &mut ui,
            &InputEvent::KeyDown {
                stroke: prefix,
                repeat: false
            },
            |_| None
        )
        .consumed
    );
    let deadline = start + Duration::from_secs(1);
    assert_eq!(ui.shortcut_deadline(), Some(deadline));
    assert!(!ui.tree.tick_animations(5.0));
    assert!(ui.tree.pending_actions().is_empty());
    assert!(!ui.advance_shortcut_clock(deadline - Duration::from_millis(1)));
    assert!(!ui.advance_shortcut_clock(start));
    assert_eq!(
        ui.tree.pending_key_chord().unwrap().remaining_seconds(),
        0.001
    );
    assert!(ui.advance_shortcut_clock(deadline + Duration::from_secs(2)));
    assert!(ui.shortcut_deadline().is_none());
    assert!(matches!(ui.tree.pending_actions(), [UiAction::Trigger {
        action: ActionId(1), payload: Some(payload), ..
    }] if payload.as_str() == Some("short")));
}
