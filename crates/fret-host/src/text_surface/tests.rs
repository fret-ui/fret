use super::*;
use fret_core::{FocusMode, NodeKind, NodeStyle, Rect, text::*};

#[derive(Default)]
struct Target {
    stamp: TextInputStamp,
    protected: bool,
    projection_readonly: bool,
    meta_readonly: bool,
    defer_cancel: bool,
    windowed: bool,
    requests: Vec<TextInputRequest>,
    selection: Option<TextA11ySelection>,
}
impl TextInputTarget for Target {
    fn has_composition(&self) -> bool {
        matches!(
            self.requests.last(),
            Some(TextInputRequest::SetMarkedText { .. } | TextInputRequest::ClearMarkedText { .. })
        )
    }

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
            .with_document_coverage(!self.windowed)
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
        if self.defer_cancel && matches!(request, TextInputRequest::CancelComposition { .. }) {
            return Ok(TextInputOutcome::Unchanged);
        }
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
    let clear = InputEvent::ImePreedit {
        text: Default::default(),
        selection_utf16: None,
    };
    bridge.route(&mut ui, &clear, &mut response, &mut target);
    assert!(
        matches!(target.requests.last(),Some(TextInputRequest::ClearMarkedText{expected:s}) if *s==expected)
    );
    ui.request_custom_ime_discard(bridge.node());
    ui.request_custom_ime_discard(bridge.node());
    target.defer_cancel = true;
    bridge.sync_ime(&mut ui, &mut target, scroll);
    assert!(target.has_composition());
    assert!(ui.custom_ime().is_none());
    target.defer_cancel = false;
    bridge.sync_ime(&mut ui, &mut target, scroll);
    assert!(matches!(
        target.requests.last(),
        Some(TextInputRequest::CancelComposition { .. })
    ));
    ui.tree.sample_frame_time(42);
    let plain = InputEvent::TextCommit("a\r\n🚀".into());
    assert!(matches!(
        bridge.route(&mut ui, &plain, &mut response, &mut target),
        Some(TextGesture::InputApplied)
    ));
    assert!(matches!(
        target.requests.last(),
        Some(TextInputRequest::TypeText { expected: stamp, text, time_ns: 42 })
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

#[test]
fn nested_wheel_bubbles_clamped_axes_and_teardown_retires_publications() {
    let (mut ui, mut bridge, mut target) = setup();
    let mut response = InputResponse::default();
    let event = InputEvent::Wheel {
        id: fret_core::PointerId::Mouse,
        point: [5.; 2],
        delta: [0., 30.],
        modifiers: Default::default(),
    };
    for (position, dy) in [(0., -30.), (200., 30.)] {
        response.consumed = true;
        let result = bridge.finish_wheel(
            &mut ui,
            &event,
            &mut response,
            [0., dy],
            (0., position),
            (0., position),
        );
        assert!(response.consumed);
        assert_eq!(result.remaining(), [0., dy]);
    }
    let result = bridge.finish_wheel(
        &mut ui,
        &event,
        &mut response,
        [-5., 30.],
        (0., 190.),
        (0., 200.),
    );
    assert_eq!(result.consumed(), [0., 10.]);
    assert_eq!(result.remaining(), [-5., 20.]);
    assert!(response.consumed);
    let mut accessibility = Accessibility::default();
    accessibility.set_active(true);
    bridge.sync_ime(&mut ui, &mut target, (0., 0.));
    bridge.sync_wake(&ui.tree, ui.root, WakeDemand::ContinuousFrame);
    assert_eq!(
        ui.tree.surface_wake_demand(ui.root, 0).demand,
        WakeDemand::ContinuousFrame
    );
    let mut text = TextLayoutCache::default();
    let graft = fret_a11y::GraftTarget {
        tree_id: accesskit::TreeId::ROOT,
        scale: 1.,
    };
    let _ = accessibility.update(&ui.tree, ui.root, &mut text, graft);
    bridge
        .publish(&ui.tree, &mut accessibility, &target, (0., 0.))
        .unwrap();
    assert!(accessibility.retain_custom_text(&ui.tree, bridge.node(), &target));
    assert!(ui.custom_ime().is_some());
    let node = bridge.node();
    bridge.teardown(&mut ui, &mut accessibility, &mut target);
    assert_eq!(
        ui.tree.surface_wake_demand(ui.root, 0).demand,
        WakeDemand::Parked
    );
    assert!(ui.custom_ime().is_none());
    assert!(!accessibility.retain_custom_text(&ui.tree, node, &target));
    assert!(target.requests.is_empty());
}

#[test]
fn blur_and_detach_only_cancel_a_live_mark_once() {
    for blur in [true, false] {
        let (mut ui, mut bridge, mut target) = setup();
        let expected = target.stamp;
        let mark = InputEvent::ImePreedit {
            text: "ni".into(),
            selection_utf16: None,
        };
        bridge.sync_ime(&mut ui, &mut target, (0., 0.));
        bridge.route(&mut ui, &mark, &mut InputResponse::default(), &mut target);
        assert!(target.has_composition());
        if blur {
            ui.tree.set_focus(None);
            bridge.sync_focus(&mut ui.tree, ui.root, &mut target);
            assert!(!target.has_composition());
        }
        bridge.detach(&mut ui.tree, &mut target);
        assert!(
            matches!(target.requests.as_slice(), [TextInputRequest::SetMarkedText { .. }, TextInputRequest::CancelComposition {expected:s}] if *s == expected)
        );
    }
}

#[test]
fn retained_child_gets_first_refusal_then_bubbles_only_residual() {
    use fret_core::{
        PointerId, ScrollPhase,
        layout::{LayoutPass, Length, Overflow, ViewportMetrics},
    };
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.);
            s.height = Length::Px(100.);
            s.overflow_x = Overflow::Scroll;
            s.overflow_y = Overflow::Scroll;
        }),
    );
    let node = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(450.);
                s.height = Length::Px(600.);
                s.flex_shrink = 0.;
                s.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    let mut bridge = TextSurfaceHostBridge::new(node);
    bridge.mount(&mut tree);
    tree.layout(LayoutPass::new(ViewportMetrics::new([200., 100.])));
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut target = fret_editor::EditorView::from_text(&"row\n".repeat(200));
    let mut cache = TextLayoutCache::default();
    target.prepare_frame(Rect::new(0., 0., 200., 100.), &mut cache);
    target.set_scroll(0., f64::MAX);
    let max = target.scroll_offset().1;
    assert!(max > 100.);
    target.set_scroll(0., max - 40.);
    let id = PointerId::Mouse;
    let point = [50., 45.];
    let wheel = |dy, shift| InputEvent::Wheel {
        id,
        point,
        delta: [0., dy],
        modifiers: fret_core::Modifiers {
            shift,
            ..Default::default()
        },
    };
    let pad = |dy, phase| InputEvent::TrackpadScroll {
        id,
        point,
        delta: [0., dy],
        modifiers: Default::default(),
        phase,
    };
    for (event, expected, remainder, parent) in [
        (wheel(30., false), [0., 30.], [0., 0.], [0., 0.]),
        (wheel(30., false), [0., 30.], [0., 20.], [0., 20.]),
        (wheel(30., false), [0., 30.], [0., 30.], [0., 50.]),
        (wheel(10., true), [10., 0.], [10., 0.], [10., 50.]),
        (
            pad(12., ScrollPhase::Started),
            [0., 12.],
            [0., 12.],
            [10., 62.],
        ),
        (
            pad(-6., ScrollPhase::Moved),
            [0., -6.],
            [0., 0.],
            [10., 62.],
        ),
        (pad(0., ScrollPhase::Ended), [0.; 2], [0.; 2], [10., 62.]),
        (
            pad(16., ScrollPhase::Started),
            [0., 16.],
            [0., 10.],
            [10., 72.],
        ),
        (
            pad(0., ScrollPhase::Cancelled),
            [0.; 2],
            [0.; 2],
            [10., 72.],
        ),
    ] {
        let previous = ui.tree.scroll_offset(root);
        let mut response = crate::driver_core::dispatch_input(
            crate::driver_core::InputTarget {
                tree: &mut ui.tree,
                store: &mut ui.store,
                controls: &mut ui.controls,
                root,
                active_touches: &mut Vec::new(),
            },
            crate::driver_core::DriverInput {
                event: &event,
                origin: fret_core::InputOrigin::Real,
                scroll: None,
                pointer: (None, None),
            },
            |_| None,
        );
        assert_eq!(response.target, Some(node), "{event:?}");
        assert_eq!(ui.tree.scroll_offset(root), previous);
        let Some(TextGesture::Scroll(delta)) =
            bridge.route(&mut ui, &event, &mut response, &mut target)
        else {
            panic!("{event:?} {response:?}")
        };
        assert_eq!(delta, expected);
        let before = target.scroll_offset();
        target.scroll_by(delta[0].into(), delta[1].into());
        let result = bridge.finish_wheel(
            &mut ui,
            &event,
            &mut response,
            delta,
            before,
            target.scroll_offset(),
        );
        assert_eq!(result.remaining(), remainder);
        assert_eq!(ui.tree.scroll_offset(root), parent, "{event:?}");
        if expected != [0.; 2] {
            assert!(response.consumed);
        }
    }
    let source = fret_core::ScrollSourceId {
        device: fret_core::InputDeviceId(55),
        pointer: id,
        sequence: fret_core::PhysicalSequenceId(11),
    };
    for (phase, dy) in [
        (ScrollPhase::Started, 8.),
        (ScrollPhase::Moved, -5.),
        (ScrollPhase::Cancelled, 0.),
    ] {
        let event = pad(dy, phase);
        let mut response = ui.tree.dispatch_scroll_sample(
            root,
            fret_core::ScrollSample {
                source,
                phase,
                point,
                delta: [0., dy],
                time_ns: 10,
            },
        );
        let Some(TextGesture::Scroll(delta)) =
            bridge.route(&mut ui, &event, &mut response, &mut target)
        else {
            panic!("{response:?}")
        };
        let old = target.scroll_offset();
        target.scroll_by(0., dy.into());
        bridge.finish_wheel(
            &mut ui,
            &event,
            &mut response,
            delta,
            old,
            target.scroll_offset(),
        );
        assert_eq!(
            ui.tree.scroll_session_state(root, source).is_some(),
            phase != ScrollPhase::Cancelled
        );
        assert_eq!(ui.tree.scroll_offset(root), [10., 80.]);
    }
    let press = InputEvent::PointerDown {
        id,
        point,
        button: PointerButton::Primary,
    };
    let mut response = ui.tree.dispatch(root, press.clone(), Default::default());
    assert!(matches!(
        bridge.route(&mut ui, &press, &mut response, &mut target),
        Some(TextGesture::Press { .. })
    ));
    bridge.alt = Some((point, 0));
    bridge.cancel_deferred_alt();
    let motion = InputEvent::PointerMove {
        id,
        point: [150., 70.],
        delta: [100., 25.],
    };
    let mut response = ui.tree.dispatch(root, motion.clone(), Default::default());
    assert!(matches!(
        bridge.route(&mut ui, &motion, &mut response, &mut target),
        Some(TextGesture::Motion {
            column_start: None,
            ..
        })
    ));
    let lease = bridge.capture.unwrap();
    assert!(lease.has_capture(&ui.tree));
    bridge.teardown(&mut ui, &mut Accessibility::default(), &mut target);
    assert!(!lease.has_capture(&ui.tree));
    assert_eq!(
        UiTree::normalize_wheel_delta(&wheel(f32::NAN, true)),
        Some([0.; 2])
    );
}
#[test]
fn retirement_revokes_unsynced_composition_all_seats_and_late_proposals() {
    use fret_editor::{
        ActivePreedit, ChangeSet, EditorStore, EditorView, HostSettlementDecision, SettlementMode,
        TextEdit, TransactionError, TransactionOutcome,
    };
    let (mut ui, bridge, _) = setup();
    let node = bridge.node();
    let other = ui
        .tree
        .spawn_child(
            ui.root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    let mut sibling = TextSurfaceHostBridge::new(other);
    sibling.mount(&mut ui.tree);
    assert!(ui.tree.set_focus_for_seat(ui.root, SeatId(2), other));
    assert!(ui.tree.set_focus_for_seat(ui.root, SeatId(3), node));
    let mut s = EditorStore::new();
    let d = s.open_document("abc", SettlementMode::HostSettled);
    let v = s.open_view(d).unwrap();
    let store = std::rc::Rc::new(std::cell::RefCell::new(s));
    let mut editor = EditorView::from_store(store.clone(), v).unwrap();
    editor
        .ime_begin_or_update(ActivePreedit::new(0, "字", 0..3))
        .unwrap();
    let old = editor.input_status().stamp();
    store
        .borrow_mut()
        .sync_host_authoritative(
            d,
            ChangeSet::from_edits(3, [TextEdit::insert(3, "!")]).unwrap(),
            1,
        )
        .unwrap();
    let proposal = store
        .borrow_mut()
        .dispatch_transaction(
            d,
            Some(v),
            fret_editor::Transaction::new(
                ChangeSet::from_edits(4, [TextEdit::insert(0, "x")]).unwrap(),
                fret_editor::EditOrigin::UserInput,
                1,
            ),
        )
        .unwrap();
    let TransactionOutcome::Proposed(p) = proposal else {
        panic!()
    };
    bridge.teardown(&mut ui, &mut Accessibility::default(), &mut editor);
    assert_eq!(ui.tree.focused_for_seat(SeatId(2)), Some(other));
    assert!(!ui.tree.focused_seats().any(|(_, n)| n == node));
    assert!(editor.active_preedit().is_none());
    assert!(store.borrow().view(v).unwrap().composition().is_none());
    assert_ne!(old.target, editor.input_status().stamp().target);
    let decision = HostSettlementDecision::Applied {
        canonical: p.changes().clone(),
        revision: 2,
    };
    assert_eq!(
        store
            .borrow_mut()
            .settle_host_proposal(p.proposal_id(), decision)
            .unwrap_err(),
        TransactionError::InvalidHandle
    );
    let next = store.borrow_mut().open_view(d).unwrap();
    let mut fresh = EditorView::from_store(store.clone(), next).unwrap();
    let mut replacement = TextSurfaceHostBridge::new(node);
    replacement.mount(&mut ui.tree);
    assert!(ui.tree.set_focus_for_seat(ui.root, SeatId::PRIMARY, node));
    assert!(fresh.type_text(old, "x", 0).is_err());
    assert_eq!(fresh.rope(), "abc!");
    let TransactionOutcome::Proposed(p) = fresh.paste_with_outcome("a", 0).unwrap() else {
        panic!()
    };
    store.borrow_mut().close_view(next);
    assert!(
        store
            .borrow()
            .document(d)
            .unwrap()
            .proposal(p.proposal_id())
            .is_none()
    );
}

#[cfg(test)]
#[path = "wheel_tests.rs"]
mod wheel;
#[test]
fn stale_accessibility_replacements_never_replay_across_attachment_changes() {
    use fret_editor::{EditorView, SelectionSet};
    let (mut ui, mut bridge, _) = setup();
    let node = bridge.node();
    let mut editor = EditorView::from_text("abc");
    let mut cache = TextLayoutCache::default();
    let bounds = Rect::new(0., 0., 200., 100.);
    editor.prepare_frame(bounds, &mut cache);
    let mut old = Vec::new();
    for i in 1..=3 {
        editor.attach_input(TextTargetStamp::new(
            i,
            i,
            ui.tree.seat_stamp(SeatId(i as u32)),
        ));
        old.push(editor.a11y_meta().action_incarnation());
        editor.set_selection(SelectionSet::caret(i as usize));
        editor.prepare_frame(bounds, &mut cache);
        assert!(editor.a11y_meta().action_incarnation() > *old.last().unwrap());
        for &id in &old {
            assert_eq!(
                bridge.accessibility(
                    &mut editor,
                    TextA11yAction::ReplaceSelectedText {
                        expected_action_incarnation: id,
                        text: "bad".into()
                    }
                ),
                Err(TextInputError::StaleSession)
            );
        }
        old.push(editor.a11y_meta().action_incarnation());
    }
    bridge.teardown(&mut ui, &mut Accessibility::default(), &mut editor);
    let mut next = EditorView::from_text("fresh");
    let mut bridge = TextSurfaceHostBridge::new(node);
    bridge.mount(&mut ui.tree);
    next.prepare_frame(bounds, &mut cache);
    for id in old {
        assert_eq!(
            bridge.accessibility(
                &mut next,
                TextA11yAction::ReplaceSelectedText {
                    expected_action_incarnation: id,
                    text: "bad".into()
                }
            ),
            Err(TextInputError::StaleSession)
        );
    }
    assert_eq!(next.rope(), "fresh");
}

#[test]
fn snippet_projection_tracks_preedit_unmark_cancel_and_direct_insert() {
    use fret_editor::{CompletionItem, CompletionSession, EditorView, IdeKey};
    let (mut ui, mut bridge, _) = setup();
    let mut v = EditorView::from_text("");
    v.attach_input(TextTargetStamp::new(
        7,
        1,
        ui.tree.seat_stamp(SeatId::PRIMARY),
    ));
    v.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("demo", "${1:x}|$1$0")],
        "",
    ));
    v.commit_completion_with_outcome(0).unwrap();
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut sync = |ui: &mut HostedSurface, b: &mut TextSurfaceHostBridge, v: &mut EditorView| {
        v.prepare_frame(Rect::new(0., 0., 380., 100.), &mut cache);
        b.sync_ime(ui, v, (0., 0.));
        let s = ui.custom_ime().unwrap();
        s.input_stamp()
    };
    for cancel in [true, false] {
        sync(&mut ui, &mut bridge, &mut v);
        let event = InputEvent::ImePreedit {
            text: "拼🚀".into(),
            selection_utf16: Some(Utf16Range::new(3, 3)),
        };
        assert!(matches!(
            bridge.route(&mut ui, &event, &mut InputResponse::default(), &mut v),
            Some(TextGesture::InputApplied)
        ));
        let expected = sync(&mut ui, &mut bridge, &mut v);
        bridge
            .apply_input(
                &mut v,
                if cancel {
                    TextInputRequest::CancelComposition { expected }
                } else {
                    TextInputRequest::UnmarkText { expected }
                },
            )
            .unwrap();
        assert_eq!(v.rope(), if cancel { "x|x" } else { "拼🚀|拼🚀" });
    }
    let expected = sync(&mut ui, &mut bridge, &mut v);
    bridge
        .apply_input(
            &mut v,
            TextInputRequest::InsertText {
                expected,
                text: "!".into(),
            },
        )
        .unwrap();
    assert_eq!(v.rope(), "拼🚀!|拼🚀!");
    assert!(v.handle_ide_key(IdeKey::Tab, 1, 1).unwrap());
    sync(&mut ui, &mut bridge, &mut v);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn linked_editor_bridge_replays_primary_on_either_side_and_host_decisions() {
    use crate::{TextSurfaceHostBridge, session::HostedSurface, text_surface::TextGesture};
    use fret_core::{
        FocusMode, InputEvent, InputResponse, KeyCode, KeyStroke, NodeKind, NodeStyle, Rect,
        SeatId, UiTree,
        text::{TextLayoutCache, TextTargetStamp, Utf16Range},
    };
    use fret_editor::{
        CompletionItem, CompletionSession, EditorStore, EditorView, HostSettlementDecision, IdeKey,
        SelectionRange, SelectionSet, SettlementMode, TransactionOutcome,
    };
    for primary in [0, 1] {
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
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut store = EditorStore::new();
        let doc = store.open_document("|", SettlementMode::HostSettled);
        let k = store.open_view(doc).unwrap();
        let mut v =
            EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), k).unwrap();
        v.attach_input(TextTargetStamp::new(
            9,
            1,
            ui.tree.seat_stamp(SeatId::PRIMARY),
        ));
        v.set_selection(SelectionSet::from_ranges(
            [SelectionRange::caret(0), SelectionRange::caret(1)],
            primary,
            v.rope(),
        ));
        v.start_completion(CompletionSession::new(
            vec![CompletionItem::snippet("demo", "${1:x}${2:y}$0")],
            "",
        ));
        v.commit_completion_with_outcome(1).unwrap();
        let settle = |v: &mut EditorView, ok| {
            let p = v.document().unwrap().proposals().next().unwrap().clone();
            let d = if ok {
                HostSettlementDecision::Applied {
                    canonical: p.changes().clone(),
                    revision: p.base_revision() + 1,
                }
            } else {
                HostSettlementDecision::Rejected
            };
            v.settle_host_proposal(p.proposal_id(), d).unwrap();
        };
        settle(&mut v, true);
        bridge.sync_focus(&mut ui.tree, root, &mut v);
        let mut cache = TextLayoutCache::default();
        let mut sync =
            |ui: &mut HostedSurface, b: &mut TextSurfaceHostBridge, v: &mut EditorView| {
                v.prepare_frame(Rect::new(0., 0., 380., 100.), &mut cache);
                b.sync_ime(ui, v, (0., 0.));
                assert!(v.snippet_active());
                assert!(ui.custom_ime().is_some());
            };
        sync(&mut ui, &mut bridge, &mut v);
        for mode in 0..3 {
            for event in [
                InputEvent::ImePreedit {
                    text: "拼🚀".into(),
                    selection_utf16: Some(Utf16Range::new(3, 3)),
                },
                if mode == 0 {
                    InputEvent::ImePreedit {
                        text: "".into(),
                        selection_utf16: None,
                    }
                } else {
                    InputEvent::TextCommit("值🚀".into())
                },
            ] {
                assert!(matches!(
                    bridge.route(&mut ui, &event, &mut InputResponse::default(), &mut v),
                    Some(TextGesture::InputApplied)
                ));
                sync(&mut ui, &mut bridge, &mut v);
            }
            if mode != 0 {
                assert_eq!(v.rope(), "xy|xy");
                assert!(matches!(
                    v.last_commit_result(),
                    Some(Ok(TransactionOutcome::Proposed(_)))
                ));
                settle(&mut v, mode == 2);
                sync(&mut ui, &mut bridge, &mut v);
            }
        }
        assert_eq!(v.rope(), "值🚀y|值🚀y");
        let caret = [3, 8][primary];
        assert_eq!(
            ui.custom_ime().unwrap().surrounding_selection_utf16(),
            [caret; 2]
        );
        for shift in [false, true] {
            let mut stroke = KeyStroke::logical(KeyCode::Tab, Default::default());
            stroke.modifiers.shift = shift;
            let event = InputEvent::KeyDown {
                stroke,
                repeat: false,
            };
            bridge.observe_pre_dispatch(&ui.tree, &event);
            let mut response = ui.tree.dispatch(ui.root, event.clone(), Default::default());
            let gesture = bridge.route(&mut ui, &event, &mut response, &mut v);
            let key = match gesture {
                Some(TextGesture::Tab) if !shift => IdeKey::Tab,
                Some(TextGesture::BackTab) if shift => IdeKey::BackTab,
                _ => panic!("{gesture:?}"),
            };
            assert!(v.handle_ide_key(key, 1, 2).unwrap());
        }
        for r in v.selection().iter() {
            assert_eq!(v.rope().slice(r.range()).unwrap().to_cow(), "值🚀");
        }
    }
}

#[test]
fn multi_cursor_mode_does_not_grant_linked_commit_authority() {
    use fret_editor::{EditorView, SelectionRange, SelectionSet};
    let (mut ui, mut bridge, _) = setup();
    let mut v = EditorView::from_text("x");
    v.attach_input(TextTargetStamp::new(
        7,
        1,
        ui.tree.seat_stamp(SeatId::PRIMARY),
    ));
    bridge.set_multi_cursor(true);
    let mut cache = TextLayoutCache::new();
    v.prepare_frame(Rect::new(0., 0., 380., 100.), &mut cache);
    bridge.sync_ime(&mut ui, &mut v, (0., 0.));
    let s = ui.custom_ime().unwrap();
    let expected = s.input_stamp();
    v.apply_input(TextInputRequest::InsertText {
        expected,
        text: "ab".into(),
    })
    .unwrap();
    v.prepare_frame(Rect::new(0., 0., 380., 100.), &mut cache);
    bridge.sync_ime(&mut ui, &mut v, (0., 0.));
    let s = ui.custom_ime().unwrap();
    assert_eq!(s.surrounding_text(), "abx");
    let current = s.input_stamp();
    assert!(v.type_text(expected, "stale", 0).is_err());
    bridge.sync_ime(&mut ui, &mut v, (0., 0.));
    assert_eq!(ui.custom_ime().unwrap().input_stamp(), current);
    v.apply_input(TextInputRequest::SetSelection {
        expected_target: current.target,
        expected_content: current.content,
        selection_utf16: [0, 2],
    })
    .unwrap();
    assert_eq!(v.selection().primary(), SelectionRange::new(0, 2));
    v.set_selection(SelectionSet::from_ranges(
        [SelectionRange::caret(0), SelectionRange::caret(3)],
        1,
        v.rope(),
    ));
    v.prepare_frame(Rect::new(0., 0., 380., 100.), &mut cache);
    v.type_text(v.input_status().stamp(), "🚀", 1).unwrap();
    assert_eq!(v.rope(), "🚀abx🚀");
    assert_eq!(v.selection().primary().head, v.rope().len_bytes());
}

#[test]
fn continuous_scroll_limits_publications_to_a_bounded_window() {
    let (mut ui, mut bridge, _) = setup();
    let mut view = fret_editor::EditorView::default();
    view.attach_input(TextTargetStamp::new(
        7,
        1,
        ui.tree.seat_stamp(SeatId::PRIMARY),
    ));
    let bounds = Rect::new(0., 0., 380., 100.);
    let mut cache = TextLayoutCache::new();
    view.prepare_frame(bounds, &mut cache);
    let value = "a".repeat(1 << 20);
    view.type_text(view.input_status().stamp(), &value, 0)
        .unwrap();
    assert_eq!(view.rope().len_bytes(), value.len());
    for step in 1..=12 {
        let scroll = (step as f64 * 8., 0.);
        view.set_scroll(scroll.0, scroll.1);
        view.prepare_frame(bounds, &mut cache);
        let work = allocation_counter::measure(|| bridge.sync_ime(&mut ui, &mut view, scroll));
        // Projection and geometry may allocate bounded windows, independently of the commit.
        assert!(work.bytes_total < 256 * 1024, "{work:?}");
        let published = ui.custom_ime().unwrap();
        assert!(published.surrounding_text().len() < value.len());
        assert_eq!(published.projection.selection_bytes(), [value.len(); 2]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn unavailable_discard_retries_only_for_the_same_attachment() {
    use fret_editor::{EditorView, SettlementMode, SharedEditorStore};
    for migrate in [false, true] {
        let (mut ui, mut bridge, target) = setup();
        let store = SharedEditorStore::default();
        let doc = store
            .borrow_mut()
            .open_document("abc", SettlementMode::Standalone);
        let key = store.borrow_mut().open_view(doc).unwrap();
        let mut v = EditorView::from_store(store.clone(), key).unwrap();
        let mut attachment = target.stamp.target;
        v.attach_input(attachment);
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let bounds = Rect::new(0., 0., 240., 80.);
        v.ime_begin_or_update(fret_editor::ActivePreedit::new(0, "A", 1..1))
            .unwrap();
        v.prepare_frame(bounds, &mut cache);
        v.apply_input(TextInputRequest::ClearMarkedText {
            expected: v.input_status().stamp(),
        })
        .unwrap();
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        let epoch = bridge.epoch;
        let stamp = ui.custom_ime().unwrap().input_stamp();
        let write = store.borrow_mut();
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        assert!(ui.custom_ime().is_none());
        drop(write);
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        assert_eq!(ui.custom_ime().unwrap().input_stamp(), stamp);
        assert_eq!(bridge.epoch, epoch);
        ui.request_custom_ime_discard(bridge.node());
        let write = store.borrow_mut();
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        assert_eq!(bridge.epoch, epoch);
        assert!(ui.custom_ime().is_none());
        assert!(v.has_composition());
        drop(write);
        let read = store.borrow();
        for _ in 0..3 {
            bridge.sync_ime(&mut ui, &mut v, (0., 0.));
            assert!(v.has_composition());
            assert!(ui.custom_ime().is_none());
        }
        drop(read);
        if migrate {
            attachment.session_gen += 1;
            v.attach_input(attachment);
            v.ime_begin_or_update(fret_editor::ActivePreedit::new(0, "B", 1..1))
                .unwrap();
            v.prepare_frame(bounds, &mut cache);
        }
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        assert_eq!(v.has_composition(), migrate);
        assert_eq!(ui.custom_ime().unwrap().is_composing(), migrate);
        assert_eq!(v.rope(), "abc");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn deferred_discard_never_retargets_a_new_mark_on_the_same_attachment() {
    let (mut ui, mut bridge, target) = setup();
    let mut v = fret_editor::EditorView::from_text("x");
    v.attach_input(target.stamp.target);
    for text in ["A", "B"] {
        let s = v.input_status().stamp();
        v.apply_input(TextInputRequest::SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: None,
            text: text.into(),
            relative_selection_utf16: [1, 1],
            clauses: vec![],
        })
        .unwrap();
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        if text == "A" {
            ui.request_custom_ime_discard(bridge.node());
            v.apply_input(TextInputRequest::CancelComposition {
                expected: v.input_status().stamp(),
            })
            .unwrap();
        }
    }
    assert_eq!(v.active_preedit().unwrap().text, "B");
    assert!(ui.custom_ime().unwrap().is_composing());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn proposal_survives_competing_writes_and_blur_until_store_veto() {
    use fret_editor::{
        EditorStore, EditorView, HostSettlementDecision, SettlementMode, TransactionOutcome,
    };
    use std::{cell::RefCell, rc::Rc};
    for multi in [false, true] {
        let (mut ui, mut bridge, target) = setup();
        bridge.set_multi_cursor(multi);
        let mut store = EditorStore::new();
        let doc = store.open_document("base", SettlementMode::HostSettled);
        let key = store.open_view(doc).unwrap();
        let store = Rc::new(RefCell::new(store));
        let mut v = EditorView::from_store(store.clone(), key).unwrap();
        v.attach_input(target.stamp.target);
        let s = v.input_status().stamp();
        bridge
            .apply_input(
                &mut v,
                TextInputRequest::SetMarkedText {
                    expected_target: s.target,
                    expected_content: s.content,
                    expected_composition: s.composition,
                    replace_range_utf16: None,
                    text: "ni".into(),
                    relative_selection_utf16: [2, 2],
                    clauses: vec![],
                },
            )
            .unwrap();
        let expected = v.input_status().stamp();
        assert_eq!(
            bridge.apply_input(
                &mut v,
                TextInputRequest::CommitComposition {
                    expected,
                    text: "你".into()
                }
            ),
            Ok(TextInputOutcome::Pending)
        );
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        assert!(ui.custom_ime().unwrap().pending);
        let stamp = v.input_status().stamp();
        for event in [
            InputEvent::TextCommit("q".into()),
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Character("q".into()), Default::default()),
                repeat: false,
            },
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Character("v".into()),
                    fret_core::Modifiers {
                        ctrl: true,
                        ..Default::default()
                    },
                ),
                repeat: false,
            },
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Backspace, Default::default()),
                repeat: false,
            },
        ] {
            bridge.observe_pre_dispatch(&ui.tree, &event);
            let mut response = InputResponse::default();
            assert!(
                bridge
                    .route(&mut ui, &event, &mut response, &mut v)
                    .is_none()
            );
            assert!(!response.accepts_text);
        }
        let expected_action_incarnation = v.a11y_meta().action_incarnation();
        for action in [
            TextA11yAction::ReplaceSelectedText {
                expected_action_incarnation,
                text: "x".into(),
            },
            TextA11yAction::SetValue {
                expected_action_incarnation,
                text: "x".into(),
            },
            TextA11yAction::SetSelection {
                expected_action_incarnation,
                selection: TextA11ySelection::new((1, 0), (1, 1)),
            },
        ] {
            assert_eq!(
                bridge.accessibility(&mut v, action.clone()),
                Err(TextInputError::Rejected)
            );
            assert_eq!(v.apply_a11y_action(action), Err(TextInputError::Rejected));
        }
        assert!(v.type_text(stamp, "x", 1).is_err());
        assert!(v.type_text(expected, "stale", 1).is_err());
        assert_eq!(
            v.apply_input(TextInputRequest::CancelComposition { expected: stamp }),
            Ok(TextInputOutcome::Unchanged)
        );
        assert_eq!(v.input_status().stamp(), stamp);
        assert_eq!(v.document().unwrap().proposals().count(), 1);
        ui.tree.set_focus(None);
        bridge.sync_focus(&mut ui.tree, ui.root, &mut v);
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        let Some(Ok(TransactionOutcome::Proposed(p))) = v.take_last_commit_result() else {
            panic!("lost proposal on blur")
        };
        ui.tree.set_focus(Some(bridge.node()));
        bridge.sync_focus(&mut ui.tree, ui.root, &mut v);
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        assert!(ui.custom_ime().unwrap().pending);
        store
            .borrow_mut()
            .settle_host_proposal(p.proposal_id(), HostSettlementDecision::Rejected)
            .unwrap();
        assert!(!v.has_pending_input());
        bridge.sync_ime(&mut ui, &mut v, (0., 0.));
        assert!(!ui.custom_ime().unwrap().pending);
        assert_eq!(v.revision(), stamp.content.doc_rev);
        assert_eq!(v.type_text(stamp, "q", 2), Ok(TextInputOutcome::Pending));
    }
}

#[test]
fn captured_pointer_only_releases_on_primary_up() {
    use fret_core::{
        PointerId,
        layout::{LayoutPass, Length, ViewportMetrics},
    };
    let id = PointerId::Mouse;
    let point = [12., 14.];
    let button = PointerButton::Primary;
    for event in [
        InputEvent::PointerUp { id, point, button },
        InputEvent::PointerCancel { id },
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
            repeat: false,
        },
    ] {
        let (mut ui, mut bridge, mut target) = setup();
        ui.tree
            .node_mut(bridge.node())
            .unwrap()
            .edit_style(|s| {
                s.width = Length::Px(100.);
                s.height = Length::Px(100.);
            })
            .unwrap();
        ui.tree
            .layout(LayoutPass::new(ViewportMetrics::new([100., 100.])));
        for input in [InputEvent::PointerDown { id, point, button }, event] {
            bridge.observe_pre_dispatch(&ui.tree, &input);
            let mut response = ui.controls.dispatch(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                input.clone(),
                Default::default(),
            );
            let gesture = bridge.route(&mut ui, &input, &mut response, &mut target);
            match input {
                InputEvent::PointerDown { .. } => {
                    assert!(matches!(gesture, Some(TextGesture::Press { .. })))
                }
                InputEvent::PointerUp { .. } => {
                    assert!(matches!(gesture, Some(TextGesture::Release)))
                }
                _ => assert!(matches!(gesture, Some(TextGesture::Cancel))),
            }
        }
        assert!(bridge.capture.is_none());
    }
}
