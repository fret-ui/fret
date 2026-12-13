#[test]
fn clipboard_uses_the_surface_primary_modifier_for_read_only_text() {
    use fret_core::layout::ViewportMetrics;
    use fret_data::frame::SurfaceFrameInput;
    use fret_host::{HostApp, SurfaceId, session::HostedSurface};

    use super::common::dispatch_surface_input;

    use fret_core::{
        FocusMode, InputEvent, KeyCode, KeyStroke, NodeKind, NodeStyle, PseudoState,
        ShortcutPlatform, UiTree,
    };

    struct App;
    impl HostApp for App {}

    for platform in [ShortcutPlatform::MacOs, ShortcutPlatform::Control] {
        let mut tree = UiTree::new();
        tree.set_shortcut_platform(platform);
        let root = tree.spawn(
            NodeKind::Text("copy me".into()),
            NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
        );
        tree.set_text_input(root, Some(Default::default()));
        tree.set_pseudo_state(root, PseudoState::READ_ONLY, true);
        assert!(tree.set_focus_in(root, root));
        assert!(tree.set_text_selection_utf16(root, [0, 4]));
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let key = |letter: &str, platform: ShortcutPlatform, repeat| InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Character(letter.into()),
                platform.primary_modifiers(),
            ),
            repeat,
        };
        let other = match platform {
            ShortcutPlatform::MacOs => ShortcutPlatform::Control,
            ShortcutPlatform::Control => ShortcutPlatform::MacOs,
        };
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([100.0, 30.0]), 1.0, 0.0);
        ui.prepare_input_layout(
            SurfaceId::ROOT,
            &key("c", platform, false),
            input,
            &mut fret_core::text::TextLayoutCache::new(),
            &mut App,
        )
        .unwrap();
        assert_eq!(ui.tree.shortcut_platform(), platform);
        let mut active_touches = Vec::new();
        let reject = |_: Option<&str>| panic!("unexpected clipboard access");
        assert!(
            !dispatch_surface_input(
                &mut ui,
                &mut active_touches,
                &key("c", other, false),
                reject
            )
            .consumed
        );
        assert!(
            dispatch_surface_input(
                &mut ui,
                &mut active_touches,
                &key("c", platform, false),
                |write| {
                    assert_eq!(write, Some("copy"));
                    Some(String::new())
                }
            )
            .consumed
        );
        assert!(
            dispatch_surface_input(
                &mut ui,
                &mut active_touches,
                &key("c", platform, true),
                reject
            )
            .consumed
        );
        for letter in ["x", "v"] {
            assert!(
                !dispatch_surface_input(
                    &mut ui,
                    &mut active_touches,
                    &key(letter, platform, false),
                    reject
                )
                .consumed
            );
        }
        assert_eq!(ui.tree.text_edit(root).unwrap().draft(), "copy me");
        assert!(ui.tree.pending_actions().is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an X11 session and access to its clipboard"]
fn x11_custom_mime_and_primary_selection_round_trip() {
    use fret_host::{ClipboardError, ClipboardService};
    use x11rb::connection::RequestConnection;

    assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
    let mut writer = ClipboardService::default();
    let mut reader = ClipboardService::default();
    let (connection, _) = x11rb::connect(None).unwrap();
    let large = connection.maximum_request_bytes() + 7;
    let mime = "application/vnd.fret-data";
    writer.set_primary_text("primary selection").unwrap();
    for payload in [Vec::new(), vec![3, 0, 7, 0], vec![0x8f; large]] {
        writer.set_mime(mime, &payload).unwrap();
        assert_eq!(reader.get_mime(mime).unwrap(), payload);
        assert_eq!(reader.get_primary_text().unwrap(), "primary selection");
    }
    writer.set_text("ordinary clipboard").unwrap();
    assert_eq!(reader.get_text().unwrap(), "ordinary clipboard");
    assert!(matches!(
        reader.get_mime(mime),
        Err(ClipboardError::ContentUnavailable)
    ));
}
