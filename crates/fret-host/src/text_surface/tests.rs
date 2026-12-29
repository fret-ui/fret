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
    assert!(matches!(
        target.requests.last(),
        Some(TextInputRequest::CancelComposition { .. })
    ));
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
