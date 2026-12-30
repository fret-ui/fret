use fret_core::{SeatStamp, TextInputStamp, text::*};
use fret_render::Rect;

#[derive(Default)]
struct ExternalEditor {
    stamp: TextInputStamp,
    committed: Vec<BeforeInputText>,
    mark: Option<BeforeInputText>,
}
impl TextInputTarget for ExternalEditor {
    fn input_projection(&self) -> TextInputProjection {
        TextInputProjection::Protected(ProtectedTextInputProjection::new(
            self.stamp,
            Rect::new(10.0, 20.0, 1.0, 14.0),
            ProtectedTextPurpose::Password,
        ))
    }

    fn text_for_range(&self, _: Utf16Range) -> Result<TextInputWindowSlice, TextInputError> {
        Err(TextInputError::Protected)
    }

    fn bounds_for_range(&self, _: Utf16Range) -> Result<TextRangeBounds, TextInputError> {
        Err(TextInputError::Protected)
    }

    fn position_at_point(&self, _: [f32; 2]) -> Result<TextHitPosition, TextInputError> {
        Err(TextInputError::Protected)
    }

    fn apply_input(
        &mut self,
        request: TextInputRequest,
    ) -> Result<TextInputOutcome, TextInputError> {
        let TextInputProjection::Protected(view) = self.input_projection() else {
            unreachable!()
        };
        request.validate_stamp(view.edit_stamp())?;
        match request {
            TextInputRequest::InsertText { text, .. } => self.committed.push(text),
            TextInputRequest::SetMarkedText {
                replace_range_utf16: None,
                text,
                ..
            } => {
                self.mark = Some(text);
            }
            TextInputRequest::CommitComposition { text, .. } => {
                self.mark.take().ok_or(TextInputError::StaleComposition)?;
                self.committed.push(text);
            }
            TextInputRequest::UnmarkText { .. } => {
                self.committed
                    .push(self.mark.take().ok_or(TextInputError::StaleComposition)?);
            }
            TextInputRequest::CancelComposition { .. } => self.mark = None,
            _ => return Err(TextInputError::Protected),
        }
        self.stamp.composition.composition_gen += 1;
        Ok(TextInputOutcome::Applied)
    }
}

impl TextA11ySource for ExternalEditor {
    fn a11y_meta(&self) -> TextA11yProjectionMeta {
        TextA11yProjectionMeta::new(self.stamp, 1, Rect::default()).with_protected(true)
    }

    fn visit_a11y_runs(&self, _: &mut dyn FnMut(TextA11yRunRef<'_>)) {}
    fn a11y_selection(&self) -> Option<TextA11ySelection> {
        None
    }

    fn apply_a11y_action(&mut self, _: TextA11yAction) -> Result<TextInputOutcome, TextInputError> {
        Err(TextInputError::Protected)
    }
}

#[test]
fn external_target_fences_session_content_and_mark_but_accepts_relayout() {
    let stamp = TextInputStamp::new(
        TextTargetStamp::new(1, 2, SeatStamp::default()),
        TextContentStamp::new(3, 4, 5),
        TextCompositionStamp::new(6, 7),
        TextGeometryStamp::new(8, 9),
    );
    let mut editor = ExternalEditor {
        stamp,
        ..Default::default()
    };
    let source: &dyn TextA11ySource = &editor;
    assert!(source.a11y_meta().is_protected());
    let target: &mut dyn TextInputTarget = &mut editor;
    let TextInputProjection::Protected(p) = target.input_projection() else {
        panic!()
    };
    assert_eq!(p.target_stamp(), stamp.target);
    assert_eq!(p.geometry_stamp(), stamp.geometry);
    assert_eq!(p.redaction(), TextRedactionPolicy::Omit);
    assert!(!std::mem::needs_drop::<ProtectedTextInputProjection>());
    assert_eq!(
        target.text_for_range(Utf16Range::new(0, 1)),
        Err(TextInputError::Protected)
    );
    let mut expected = p.edit_stamp();
    expected.geometry.presentation_gen += 1;
    let cancel = |expected| TextInputRequest::CancelComposition { expected };
    assert_eq!(
        target.apply_input(cancel(expected)),
        Ok(TextInputOutcome::Applied)
    );
    expected.composition.composition_gen += 1;
    expected.composition.selection_gen += 1;
    assert_eq!(
        target.apply_input(cancel(expected)),
        Err(TextInputError::StaleComposition)
    );
    expected.content.window_origin_byte += 1;
    assert_eq!(
        target.apply_input(cancel(expected)),
        Err(TextInputError::StaleContent)
    );
    expected.target.seat.generation += 1;
    assert_eq!(
        target.apply_input(cancel(expected)),
        Err(TextInputError::StaleSession)
    );
}

#[test]
fn public_window_validates_directed_selection_and_relative_clauses() {
    let mut stamp = TextInputStamp::default();
    stamp.content.window_origin_byte = 100;
    let project = |s, max| PublicTextInputProjection::new(stamp, "a😀b".into(), 42, s, max);
    assert_eq!(
        project([105, 101], 5).unwrap_err(),
        TextInputError::OutOfWindow
    );
    assert_eq!(
        project([105, 102], 6).unwrap_err(),
        TextInputError::InvalidBoundary
    );
    let clause = |n| {
        MarkedRange::new(
            Utf16Range::new(43, 45),
            vec![PreeditClause::new(
                Utf16Range::new(0, n),
                PreeditClauseStyle::TargetSelected,
                TextDecorationStyle::Dotted,
            )],
        )
    };
    let window = project([105, 101], 6).unwrap();
    assert_eq!(window.selection_utf16(), [45, 43]);
    assert_eq!(
        window.clone().with_marked(clause(1)).unwrap_err(),
        TextInputError::InvalidBoundary
    );
    assert_eq!(
        window.with_marked(clause(2)).unwrap().marked(),
        Some(&clause(2))
    );
}

// Each scalar occupies its own borrowed leaf. No contiguous-draft fallback.
struct Leaves<'a>(&'a str);
impl InputTextContext for Leaves<'_> {
    fn len_bytes(&self) -> usize {
        self.0.len()
    }

    fn is_char_boundary(&self, byte: usize) -> bool {
        self.0.is_char_boundary(byte)
    }

    fn chunk_before(&self, end: usize) -> &str {
        &self.0[self.0.floor_char_boundary(end.saturating_sub(1))..end]
    }
}

#[test]
fn validators_and_rewriters_share_chunked_context_and_map_every_caret() {
    let draft = Leaves("12");
    let edits = [
        InputEdit::new(0..0, "-x"),
        InputEdit::new(1..1, ".3"),
        InputEdit::new(2..2, ".4"),
    ];
    let batch =
        InputTransformation::new(&draft, &edits, BeforeInputKind::InsertPaste, false).unwrap();
    let reject = BeforeInputPolicy::charset(InputCharset::Decimal, FilterMode::Reject);
    let validator: &dyn InputValidator = &reject;
    assert_eq!(validator.validate(&batch), Err(InputRejection::Policy));
    let strip = BeforeInputPolicy::charset(InputCharset::Decimal, FilterMode::Strip);
    let rewriter: &dyn InputRewriter = &strip;
    let result = rewriter.rewrite(&batch).unwrap();
    assert_eq!(
        result
            .edits
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["-", ".3", "4"]
    );
    assert_eq!(result.selections, [[1, 1], [4, 4], [6, 6]]);
    let preedit =
        InputTransformation::new(&draft, &edits, BeforeInputKind::InsertFromComposition, true)
            .unwrap();
    assert_eq!(validator.validate(&preedit), Ok(()));
    assert_eq!(rewriter.rewrite(&preedit).unwrap().edits, edits);
    let invalid = [InputEdit::new(0..2, ""), InputEdit::new(1..1, "x")];
    assert_eq!(
        InputTransformation::new(&draft, &invalid, BeforeInputKind::InsertText, false).unwrap_err(),
        InputRejection::InvalidRange
    );
}

#[test]
fn custom_policy_can_inspect_bounded_text_after_an_earlier_rewrite() {
    let draft = Leaves("a😀b");
    let edits = [InputEdit::new(0..1, "A"), InputEdit::new(5..6, "B")];
    let batch = InputTransformation::new(&draft, &edits, BeforeInputKind::InsertReplacement, false)
        .unwrap();
    let custom = BeforeInputPolicy::custom(|event| {
        assert!(event.draft().is_none());
        if event.data() == "A" {
            return BeforeInputDecision::Replace("xy".into());
        }
        let mut out = String::new();
        assert_eq!(event.slice_around(1..6, 5, &mut out), Some(1..6));
        assert_eq!(out, "y😀");
        assert_eq!(event.range(), 6..7);
        BeforeInputDecision::Accept
    });
    let result = custom.rewrite(&batch).unwrap();
    assert_eq!(result.selections, [[2, 2], [7, 7]]);
    let deny = BeforeInputPolicy::custom(|_| BeforeInputDecision::Reject);
    assert_eq!(deny.validate(&batch), Err(InputRejection::Policy));
    assert_eq!(deny.rewrite(&batch), Err(InputRejection::Policy));
}

#[test]
fn scalar_limit_uses_real_left_context_across_rope_leaves() {
    let flat = "🇺🇸🇦";
    let fragmented = Leaves(flat);
    let edits = [InputEdit::new(flat.len()..flat.len(), "🇧🇨🇩")];
    let strip = BeforeInputPolicy::max_scalars(4, FilterMode::Strip);
    for source in [&flat as &dyn InputTextContext, &fragmented] {
        let input =
            InputTransformation::new(source, &edits, BeforeInputKind::InsertText, false).unwrap();
        let result = strip.rewrite(&input).unwrap();
        assert_eq!(result.edits[0].text.as_str(), "🇧");
    }
}

#[test]
fn protected_policy_adapters_never_offer_existing_chunks_to_hooks() {
    let draft = "hidden";
    let edits = [InputEdit::new(0..1, "a")];
    let proposal = InputTransformation::new(&draft, &edits, BeforeInputKind::InsertText, false)
        .unwrap()
        .with_secret(true);
    assert!(proposal.context().is_none());
    let hook = BeforeInputPolicy::custom(|event| {
        assert!(event.is_secret() && event.draft().is_none());
        assert_eq!(event.slice_around(0..1, 1, &mut String::new()), None);
        BeforeInputDecision::Accept
    });
    assert_eq!(
        allocation_counter::measure(|| hook.validate(&proposal).unwrap()).bytes_total,
        0
    );
    assert_eq!(hook.rewrite(&proposal).unwrap().edits, edits);
}

fn protected_stamp(target: &dyn TextInputTarget) -> TextInputStamp {
    let TextInputProjection::Protected(view) = target.input_projection() else {
        panic!()
    };
    assert_eq!(view.edit_stamp().content.window_origin_byte, 0);
    view.edit_stamp()
}

fn mark(expected: TextInputStamp, explicit: bool) -> TextInputRequest {
    TextInputRequest::SetMarkedText {
        expected_target: expected.target,
        expected_content: expected.content,
        expected_composition: expected.composition,
        replace_range_utf16: explicit.then_some(Utf16Range::new(0, 0)),
        text: "文".into(),
        relative_selection_utf16: [1, 1],
        clauses: vec![],
    }
}

#[test]
fn protected_adapter_uses_only_the_published_credentials() {
    fn exercise(target: &mut dyn TextInputTarget) {
        let expected = protected_stamp(target);
        target
            .apply_input(TextInputRequest::InsertText {
                expected,
                text: "a".into(),
            })
            .unwrap();
        for finish in 0..3 {
            for _ in 0..2 {
                target
                    .apply_input(mark(protected_stamp(target), false))
                    .unwrap();
            }
            let expected = protected_stamp(target);
            let request = match finish {
                0 => TextInputRequest::CommitComposition {
                    expected,
                    text: "字".into(),
                },
                1 => TextInputRequest::UnmarkText { expected },
                _ => TextInputRequest::CancelComposition { expected },
            };
            assert_eq!(target.apply_input(request), Ok(TextInputOutcome::Applied));
            assert_eq!(
                target.text_for_range(Utf16Range::new(0, 1)),
                Err(TextInputError::Protected)
            );
            assert_eq!(
                target.bounds_for_range(Utf16Range::new(0, 1)),
                Err(TextInputError::Protected)
            );
            assert_eq!(
                target.position_at_point([0., 0.]),
                Err(TextInputError::Protected)
            );
        }
    }
    let mut stamp = TextInputStamp::default();
    stamp.content.window_origin_byte = 35;
    let mut editor = ExternalEditor {
        stamp,
        ..Default::default()
    };
    exercise(&mut editor);
    assert!(editor.mark.is_none());
    assert!(
        editor
            .committed
            .iter()
            .map(BeforeInputText::as_str)
            .eq(["a", "字", "文"])
    );
}

#[test]
fn relative_input_checks_both_composition_generations() {
    let s = TextInputStamp::default();
    let delete = TextInputRequest::DeleteSurrounding {
        expected_target: s.target,
        expected_content: s.content,
        expected_composition: s.composition,
        before_bytes: 1,
        after_bytes: 0,
    };
    for delta in [
        TextCompositionStamp::new(1, 0),
        TextCompositionStamp::new(0, 1),
    ] {
        let mut current = s;
        current.composition = delta;
        assert_eq!(mark(s, true).validate_stamp(current), Ok(()));
        for request in [&delete, &mark(s, false)] {
            assert_eq!(
                request.validate_stamp(current),
                Err(TextInputError::StaleComposition)
            );
            let mut layout = s;
            layout.geometry.layout_gen += 1;
            assert_eq!(request.validate_stamp(layout), Ok(()));
        }
    }
}

#[test]
fn batch_insertions_use_the_retained_skeleton() {
    for mode in [FilterMode::Strip, FilterMode::Reject] {
        for (before, edits, policy) in [
            (
                "12",
                [InputEdit::new(0..0, "3"), InputEdit::new(1..2, "")],
                BeforeInputPolicy::max_scalars(2, mode),
            ),
            (
                "1.2",
                [InputEdit::new(0..0, "."), InputEdit::new(1..2, "")],
                BeforeInputPolicy::charset(InputCharset::Decimal, mode),
            ),
            (
                "1.2",
                [InputEdit::new(1..2, ""), InputEdit::new(3..3, ".")],
                BeforeInputPolicy::charset(InputCharset::Decimal, mode),
            ),
        ] {
            let draft = Leaves(before);
            let input =
                InputTransformation::new(&draft, &edits, BeforeInputKind::InsertReplacement, false)
                    .unwrap();
            assert_eq!(policy.validate(&input), Ok(()));
            assert_eq!(policy.rewrite(&input).unwrap().edits, edits);
        }
    }
}

#[test]
fn projection_coordinates_preserve_direction_and_reject_split_scalars() {
    let mut stamp = TextInputStamp::default();
    stamp.content.window_origin_byte = 800;
    let p = PublicTextInputProjection::new(stamp, "a🚀".into(), 400, [805, 801], 5)
        .unwrap()
        .with_marked(MarkedRange::new(Utf16Range::new(401, 403), vec![]))
        .unwrap();
    assert_eq!(p.local_selection_bytes(), [5, 1]);
    assert_eq!(p.local_selection_utf16(), [3, 1]);
    assert_eq!(p.local_marked_utf16(), Some(Utf16Range::new(1, 3)));
    assert_eq!(
        p.absolute_range_utf16(p.local_marked_utf16().unwrap()),
        Ok(Utf16Range::new(401, 403))
    );
    assert_eq!(
        p.absolute_range_utf16(Utf16Range::new(1, 2)),
        Err(TextInputError::InvalidBoundary)
    );
    assert_eq!(
        p.absolute_range_utf16(Utf16Range::new(0, usize::MAX)),
        Err(TextInputError::OutOfWindow)
    );
}
