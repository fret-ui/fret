use super::*;
use fret_core::{FocusMode, NodeKind, NodeStyle, Rect, text::*};

#[derive(Default)]
struct Target {
    stamp: TextInputStamp,
    protected: bool,
    projection_readonly: bool,
    meta_readonly: bool,
    windowed: bool,
    requests: Vec<TextInputRequest>,
    selection: Option<TextA11ySelection>,
}
impl TextInputTarget for Target {
    fn input_projection(&self) -> TextInputProjection {
        let caret = Rect::new(10., 8., 1., 16.);
        if self.protected {
            return TextInputProjection::Protected(ProtectedTextInputProjection::new(
                self.stamp,
                caret,
                ProtectedTextPurpose::Secret,
            ));
        }
        let offset = self.stamp.content.window_origin_byte;
        TextInputProjection::Public(
            PublicTextInputProjection::new(
                self.stamp,
                "a🚀".into(),
                offset,
                [offset + 5, offset + 1],
                8,
            )
            .unwrap()
            .with_capabilities(true, self.projection_readonly)
            .with_geometry(caret, None, false),
        )
    }
    fn text_for_range(&self, _: Utf16Range) -> Result<TextInputWindowSlice, TextInputError> {
        panic!("no live text queries")
    }
    fn bounds_for_range(&self, _: Utf16Range) -> Result<TextRangeBounds, TextInputError> {
        unreachable!()
    }
    fn position_at_point(&self, _: [f32; 2]) -> Result<TextHitPosition, TextInputError> {
        unreachable!()
    }
    fn apply_input(
        &mut self,
        request: TextInputRequest,
    ) -> Result<TextInputOutcome, TextInputError> {
        request.validate_stamp(self.stamp)?;
        self.requests.push(request);
        Ok(TextInputOutcome::Applied)
    }
}
impl TextA11ySource for Target {
    fn a11y_meta(&self) -> TextA11yProjectionMeta {
        TextA11yProjectionMeta::new(self.stamp, 17, Rect::new(0., 0., 90., 50.))
            .with_readonly(self.meta_readonly)
            .with_protected(self.protected)
            .with_windowed(self.windowed)
    }
    fn visit_a11y_runs(&self, _: &mut dyn FnMut(TextA11yRunRef<'_>)) {
        assert!(!self.protected);
    }
    fn a11y_selection(&self) -> Option<TextA11ySelection> {
        None
    }
    fn apply_a11y_action(
        &mut self,
        action: TextA11yAction,
    ) -> Result<TextInputOutcome, TextInputError> {
        let TextA11yAction::SetSelection { selection, .. } = action else {
            panic!("expected a run selection")
        };
        self.selection = Some(selection);
        Ok(TextInputOutcome::Applied)
    }
}
fn setup() -> (HostedSurface, TextSurfaceHostBridge, Target) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let node = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    tree.set_focus(Some(node));
    let mut bridge = TextSurfaceHostBridge::new(node);
    bridge.mount(&mut tree);
    let mut target = Target::default();
    target.stamp.target.seat = tree.seat_stamp(SeatId::PRIMARY);
    bridge.sync_focus(&mut tree, root, &mut target);
    (
        HostedSurface::new(tree, Default::default(), Default::default(), root),
        bridge,
        target,
    )
}
#[test]
fn directed_window_ime_discard_and_seat_retirement() {
    let (mut ui, mut bridge, mut target) = setup();
    let scroll = (0., 0.);
    target.stamp.content.window_origin_byte = 120;
    bridge.sync_ime(&mut ui, &mut target, scroll);
    let p = ui.custom_ime().unwrap();
    assert_eq!(p.surrounding_selection_utf16(), [3, 1]);
    assert_eq!(p.surrounding_text(), "a🚀");
    let expected = target.stamp;
    let event = InputEvent::ImePreedit {
        text: "你好🌏".into(),
        selection_utf16: Some(Utf16Range::new(2, 4)),
    };
    let mut response = InputResponse::default();
    assert!(matches!(
        bridge.route(&mut ui, &event, &mut response, &mut target),
        Some(TextGesture::InputApplied)
    ));
    assert!(matches!(
        target.requests.last(),
        Some(TextInputRequest::SetMarkedText {
            relative_selection_utf16: [2, 4],
            ..
        })
    ));
    ui.request_custom_ime_discard(bridge.node());
    ui.request_custom_ime_discard(bridge.node());
    bridge.sync_ime(&mut ui, &mut target, scroll);
    assert!(matches!(
        target.requests.last(),
        Some(TextInputRequest::CancelComposition { .. })
    ));
    let plain = InputEvent::TextCommit("a\r\n🚀".into());
    assert!(matches!(
        bridge.route(&mut ui, &plain, &mut response, &mut target),
        Some(TextGesture::InputApplied)
    ));
    assert!(matches!(
        target.requests.last(),
        Some(TextInputRequest::InsertText { expected: stamp, text })
            if *stamp == expected && text.as_str() == "a\n🚀"
    ));
    let delete = TextInputRequest::DeleteSurrounding {
        expected_target: expected.target,
        expected_content: expected.content,
        expected_composition: expected.composition,
        before_bytes: 1,
        after_bytes: 0,
    };
    bridge.apply_input(&mut target, delete.clone()).unwrap();
    target.stamp.composition.selection_gen += 1;
    assert_eq!(
        bridge.apply_input(&mut target, delete.clone()),
        Err(TextInputError::StaleComposition)
    );
    target.protected = true;
    bridge.sync_ime(&mut ui, &mut target, scroll);
    assert!(ui.custom_ime().is_none());
    ui.tree.set_focus(None);
    bridge.sync_focus(&mut ui.tree, ui.root, &mut target);
    assert_eq!(
        bridge.apply_input(&mut target, delete),
        Err(TextInputError::StaleSession)
    );
    assert!(bridge.active_seat().is_none());
}
#[test]
fn full_value_uses_utf16_and_rechecks_rights_before_mutation() {
    let (_, mut bridge, mut target) = setup();
    let replace = TextA11yAction::SetValue {
        expected_action_incarnation: 17,
        text: "b".into(),
    };
    bridge.accessibility(&mut target, replace.clone()).unwrap();
    assert!(matches!(target.requests.last(),
            Some(TextInputRequest::ReplaceRange { range_utf16, .. })
                if *range_utf16 == Utf16Range::new(0, 3)));
    let selection = TextA11ySelection::new((1, 0), (1, 1));
    bridge
        .accessibility(
            &mut target,
            TextA11yAction::SetSelection {
                expected_action_incarnation: 17,
                selection,
            },
        )
        .unwrap();
    assert_eq!(target.selection, Some(selection));
    target.windowed = true;
    assert_eq!(
        bridge.accessibility(&mut target, replace.clone()),
        Err(TextInputError::Rejected)
    );
    assert_eq!(
        bridge.accessibility(
            &mut target,
            TextA11yAction::ReplaceSelectedText {
                expected_action_incarnation: 16,
                text: "stale".into()
            }
        ),
        Err(TextInputError::StaleSession)
    );
    target.protected = true;
    assert_eq!(
        bridge.accessibility(&mut target, replace),
        Err(TextInputError::Protected)
    );
    assert_eq!(target.requests.len(), 1);
}
#[test]
fn clipboard_checks_both_directions_even_if_provider_ignores_limit() {
    struct Clip(String);
    impl ClipboardPort for Clip {
        fn read_text(&mut self, _: usize) -> ClipboardRead {
            ClipboardRead::Ok(self.0.clone())
        }
        fn set_text(&mut self, s: &str) -> bool {
            self.0 = s.to_owned();
            true
        }
    }
    let (_, bridge, _) = setup();
    let bridge = bridge.with_max_paste_bytes(4);
    let mut clip = Clip("large".into());
    assert!(matches!(
        bridge.paste(&mut clip),
        ClipboardRead::OverLimit { .. }
    ));
    let mut outbound = Clip(String::new());
    assert!(bridge.copy(&mut outbound, ["a", "🌏"]).unwrap());
    assert_eq!(outbound.0, "a🌏");
    let bridge = bridge.with_max_copy_bytes(4);
    assert_eq!(
        bridge.copy(&mut clip, ["a", "🌏"]),
        Err(TextInputError::Rejected)
    );
    assert_eq!(clip.0, "large");
    assert!(bridge.copy(&mut clip, ["🌏"]).unwrap());
    assert_eq!(bridge.paste(&mut clip), ClipboardRead::Ok("🌏".into()));
}

#[test]
fn tightening_either_source_revokes_the_cached_publication_and_local_writes() {
    for projection in [false, true] {
        let (mut ui, mut bridge, mut target) = setup();
        bridge.sync_ime(&mut ui, &mut target, (0., 0.));
        assert!(ui.custom_ime().is_some());
        target.meta_readonly = !projection;
        target.projection_readonly = projection;
        bridge.sync_ime(&mut ui, &mut target, (0., 0.));
        assert!(ui.custom_ime().is_none());
        assert!(
            bridge
                .route(
                    &mut ui,
                    &InputEvent::TextCommit("x".into()),
                    &mut InputResponse::default(),
                    &mut target
                )
                .is_none()
        );
        assert!(
            target
                .requests
                .iter()
                .all(|r| matches!(r, TextInputRequest::CancelComposition { .. }))
        );
    }
}
