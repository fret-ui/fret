use super::*;
use fret_core::text::{
    BeforeInputPolicy, FilterMode, InputCharset, TextInputOutcome, TextInputRequest,
    TextLayoutCache, Utf16Range,
};
fn prepare(v: &mut EditorView) {
    v.prepare_frame(
        fret_render::Rect::new(0., 0., 500., 200.),
        &mut TextLayoutCache::with_bundled_fonts(),
    );
}
fn install(s: &str) -> EditorView {
    let mut v = EditorView::default();
    offer(&mut v, s);
    key(&mut v, IdeKey::Tab);
    v
}
fn hosted(text: &str) -> EditorView {
    let mut store = EditorStore::new();
    let d = store.open_document(text, SettlementMode::HostSettled);
    let k = store.open_view(d).unwrap();
    EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), k).unwrap()
}
#[test]
fn snippet_admission_before_fanout() {
    for mut item in [
        CompletionItem::snippet("x", &"$1".repeat(32768)),
        CompletionItem::snippet("x", "${1:a}"),
        CompletionItem::snippet("x", "${1:abc}"),
    ] {
        if item.insert_text == "a" {
            item.snippet_tabstops[0].choices = vec!["a".repeat(8 * 1024 * 1024)];
        }
        if item.insert_text == "abc" {
            item.snippet_tabstops.push(SnippetTabstop::new(2, 1..3));
        }
        let mut v = EditorView::from_text("|");
        v.set_selection(SelectionSet::from_ranges(
            [SelectionRange::caret(0), SelectionRange::caret(1)],
            0,
            v.rope(),
        ));
        v.start_completion(CompletionSession::new(vec![item], ""));
        let stats = allocation_counter::measure(|| {
            assert!(matches!(
                v.commit_completion_with_outcome(0),
                Ok(TransactionOutcome::Rejected)
            ));
        });
        assert!(stats.bytes_total < 1024);
        assert_eq!(v.rope(), "|");
    }
    let invalid = format!("${{1|{}|}}", ",".repeat(750000));
    let nested = (1..=18)
        .map(|n| format!("${{{n}:${0}${0}}}", n + 1))
        .collect::<String>();
    for template in [invalid, nested] {
        let stats = allocation_counter::measure(|| {
            let item = CompletionItem::snippet("x", &template);
            assert!(item.snippet_tabstops.is_empty());
            assert_eq!(item.insert_text, template);
        });
        assert!(stats.bytes_total < 1_000_000, "{stats:?}");
    }
}
#[test]
fn coincident_empty_mirrors_retain_choices_and_exit() {
    for template in ["${1|,x|}$1$0", "${1|a,x|}$1$0"] {
        let mut v = install(template);
        if !v.rope().is_empty() {
            v.backspace(1).unwrap();
        }
        assert!(v.snippet_active());
        assert_eq!(v.selection().len(), 1);
        assert_eq!(v.active_snippet_choices().unwrap()[1], "x");
        v.insert_text("z", BeforeInputKind::InsertText, 2).unwrap();
        assert_eq!(v.rope(), "zz");
        assert_eq!(
            v.selection().ranges(),
            [SelectionRange::caret(1), SelectionRange::caret(2)]
        );
        assert!(v.select_snippet_choice(1, 3).unwrap());
        assert_eq!(v.rope(), "xx");
        v.backspace(4).unwrap();
        assert_eq!(v.rope(), "");
        assert!(v.snippet_active());
        v.ime_commit("猫", 5).unwrap();
        assert_eq!(v.rope(), "猫猫");
        key(&mut v, IdeKey::Tab);
        assert_eq!(v.selection().primary().head, 6);
    }
}
#[test]
fn local_mirror_deletes_keep_nested_parent() {
    for backwards in [true, false] {
        let mut v = install("${1:a ${2:b}}|$1$0");
        key(&mut v, IdeKey::Tab);
        if backwards {
            v.insert_text("xy", BeforeInputKind::InsertText, 1).unwrap();
            v.backspace(2).unwrap();
        } else {
            v.delete_forward(2).unwrap();
        }
        assert!(v.snippet_active());
        v.ime_commit("字", 3).unwrap();
        key(&mut v, IdeKey::BackTab);
        selected(&v, if backwards { "a x字" } else { "a 字" });
        assert_eq!(v.selection().len(), 2);
    }
}
#[test]
fn choice_authority_requires_exact_settlement() {
    let mut v = hosted("");
    offer(&mut v, "${1|a,b|}$0");
    key(&mut v, IdeKey::Tab);
    settle(&mut v, 2);
    assert!(v.select_snippet_choice(1, 1).unwrap());
    settle(&mut v, 3);
    assert_eq!(v.rope(), "#a");
    assert!(v.active_snippet_choices().is_none());
    assert!(!v.select_snippet_choice(0, 2).unwrap());
}
#[test]
fn final_seams_and_active_preedit_reject_completion() {
    for (doc, template) in [
        ("a", "${1:\u{301}}$0"),
        ("\r", "${1:\n}$0"),
        ("", "a$0\u{301}"),
    ] {
        let mut v = EditorView::from_text(doc);
        v.set_selection(SelectionSet::caret(doc.len()));
        offer(&mut v, template);
        assert!(matches!(
            v.commit_completion_with_outcome(1),
            Ok(TransactionOutcome::Rejected)
        ));
        assert_eq!(v.rope(), doc);
        assert!(!v.snippet_active());
    }
    let mut v = EditorView::default();
    offer(&mut v, "${1:ok}$0");
    prepare(&mut v);
    let r = v.snapshot().completion_bounds().unwrap();
    v.ime_set_preedit(Some(ActivePreedit::new(0, "拼", 3..3)))
        .unwrap();
    assert!(matches!(
        v.commit_completion_with_outcome(1),
        Ok(TransactionOutcome::Unchanged)
    ));
    v.pointer_down(
        [r.x + 3., r.y + 3.],
        1,
        Default::default(),
        1,
        &mut TextLayoutCache::with_bundled_fonts(),
    );
    assert_eq!(v.active_preedit().unwrap().text, "拼");
    assert_eq!(v.rope(), "");
}
#[test]
fn absolute_range_never_fans_out_or_commits_an_unrelated_mark() {
    for mark in [false, true] {
        let mut v = install("${1:x}|$1$0");
        if mark {
            v.ime_set_preedit(Some(
                ActivePreedit::new(2, "Y", 1..1).with_replace_range(2..3),
            ))
            .unwrap();
        }
        prepare(&mut v);
        let s = v.input_status().stamp();
        let r = v.selection().primary().range();
        v.apply_input(TextInputRequest::ReplaceRange {
            selection_after_utf16: None,
            expected_target: s.target,
            expected_content: s.content,
            range_utf16: Utf16Range::new(r.start, r.end),
            text: "a".into(),
        })
        .unwrap();
        assert_eq!(v.rope(), if r.start == 0 { "a|x" } else { "x|a" });
    }
}
#[test]
fn divergent_strip_is_atomic() {
    for mode in 0..3 {
        let mut v = install("${1:x}|$1$0");
        v.set_before_input_policy(BeforeInputPolicy::Charset {
            charset: InputCharset::Any,
            mode: FilterMode::Strip,
            max_scalars: Some(4),
        });
        prepare(&mut v);
        match mode {
            0 => assert!(!v.insert_text("ab", BeforeInputKind::InsertText, 0).unwrap()),
            1 => assert!(
                v.apply_input(TextInputRequest::InsertText {
                    expected: v.input_status().stamp(),
                    text: "ab".into()
                })
                .is_err()
            ),
            _ => assert!(!v.ime_commit("ab", 0).unwrap()),
        }
        assert_eq!(v.rope(), "x|x");
        assert!(v.snippet_active());
    }
}
#[test]
fn adjacent_stamped_replacements_apply_policy_before_coalescing() {
    for primary in [0, 1] {
        let mut v = EditorView::from_text("ab");
        v.set_selection(SelectionSet::from_ranges(
            [SelectionRange::new(0, 1), SelectionRange::new(2, 1)],
            primary,
            v.rope(),
        ));
        v.set_before_input_policy(BeforeInputPolicy::charset(
            InputCharset::AsciiDigits,
            FilterMode::Strip,
        ));
        prepare(&mut v);
        v.type_text(v.input_status().stamp(), "q1", 0).unwrap();
        assert_eq!(v.rope(), "11");
        assert_eq!(v.selection().primary_index(), primary);
        assert_eq!(
            v.selection().ranges(),
            [SelectionRange::caret(1), SelectionRange::caret(2)]
        );
    }
}

#[test]
fn wayland_deletion_waits_for_atomic_host_settlement() {
    for rev in [false, true] {
        let mut v = hosted("abcde");
        v.set_selection(SelectionSet::single(if rev {
            SelectionRange::new(4, 1)
        } else {
            SelectionRange::new(1, 4)
        }));
        prepare(&mut v);
        let s = v.input_status().stamp();
        let old = v.selection().clone();
        assert_eq!(
            v.apply_input(TextInputRequest::DeleteSurrounding {
                expected_target: s.target,
                expected_content: s.content,
                expected_composition: s.composition,
                before_bytes: 1,
                after_bytes: 1
            }),
            Ok(TextInputOutcome::Pending)
        );
        assert_eq!(v.selection(), &old);
        assert_eq!(v.rope(), "abcde");
        settle(&mut v, 2);
        assert_eq!(v.rope(), "bcd");
        assert_eq!(
            v.selection().primary(),
            if rev {
                SelectionRange::new(3, 0)
            } else {
                SelectionRange::new(0, 3)
            }
        );
    }
}

#[test]
fn linked_writes_preserve_primary_selection_across_window_recentering() {
    for primary in [0, 1] {
        for (typed, actual) in [
            ("".to_owned(), "".to_owned()),
            ("delete".into(), "".into()),
            ("猫🚀".repeat(3500), "猫🚀".repeat(3500)),
            ("y".into(), "!y".into()),
        ] {
            let mut v = EditorView::from_text("|");
            v.set_selection(SelectionSet::from_ranges(
                [SelectionRange::caret(0), SelectionRange::caret(1)],
                primary,
                v.rope(),
            ));
            offer(&mut v, "${1:x}$0");
            key(&mut v, IdeKey::Tab);
            if typed != actual {
                let replacement = actual.clone();
                v.set_before_input_hook(move |_| {
                    fret_core::text::BeforeInputDecision::Replace(replacement.as_str().into())
                });
            }
            prepare(&mut v);
            let s = v.input_status().stamp();
            v.apply_input(TextInputRequest::SetMarkedText {
                expected_target: s.target,
                expected_content: s.content,
                expected_composition: s.composition,
                replace_range_utf16: None,
                text: "拼".into(),
                relative_selection_utf16: [1, 1],
                clauses: vec![],
            })
            .unwrap();
            let expected = v.input_status().stamp();
            assert_eq!(
                v.apply_input(TextInputRequest::CommitComposition {
                    expected,
                    text: typed.as_str().into()
                }),
                Ok(TextInputOutcome::Applied)
            );
            if typed.is_empty() {
                assert!(v.active_preedit().is_none());
                assert_eq!(v.rope(), "x|x");
                assert!(v.snippet_active());
                continue;
            }
            let n = actual.len();
            assert_eq!(v.selection().primary().head, primary * (n + 1) + n);
            assert_eq!(v.rope().to_string(), format!("{actual}|{actual}"));
            if actual.len() > 16384 {
                assert!(v.input_status().stamp().content.window_origin_byte > 0);
            }
            assert!(v.type_text(expected, "stale", 0).is_err());
        }
    }
}

#[test]
fn symmetric_partial_selections_preserve_links_until_divergence() {
    let mut v = install("${1:a ${2:b}}|$1$0");
    key(&mut v, IdeKey::Tab);
    v.insert_text("xyz", BeforeInputKind::InsertText, 1)
        .unwrap();
    v.set_selection(SelectionSet::from_ranges(
        [SelectionRange::caret(3), SelectionRange::caret(9)],
        1,
        v.rope(),
    ));
    assert!(v.snippet_active());
    v.delete_forward(2).unwrap();
    assert_eq!(v.rope(), "a xz|a xz");
    v.set_selection(SelectionSet::from_ranges(
        [SelectionRange::new(4, 3), SelectionRange::new(9, 8)],
        1,
        v.rope(),
    ));
    assert!(v.snippet_active());
    v.ime_commit("字", 3).unwrap();
    key(&mut v, IdeKey::BackTab);
    selected(&v, "a x字");
    v.set_selection(SelectionSet::from_ranges(
        [SelectionRange::caret(1), SelectionRange::caret(9)],
        1,
        v.rope(),
    ));
    v.ime_commit("!", 4).unwrap();
    assert_eq!(v.rope().to_string().matches('!').count(), 1);
}

#[test]
fn absolute_replacement_survives_unpublished_selection_movement() {
    let mut v = EditorView::from_text("abcd");
    prepare(&mut v);
    let expected = v.input_status().stamp();
    v.set_selection(SelectionSet::caret(4));
    assert!(
        v.apply_input(TextInputRequest::InsertText {
            expected,
            text: "!".into()
        })
        .is_err()
    );
    assert_eq!(
        v.apply_input(TextInputRequest::ReplaceRange {
            selection_after_utf16: None,
            expected_target: expected.target,
            expected_content: expected.content,
            range_utf16: Utf16Range::new(0, 1),
            text: "x".into()
        }),
        Ok(TextInputOutcome::Applied)
    );
    assert_eq!(v.rope(), "xbcd");
}

#[test]
fn remapped_mirror_seams_must_still_be_cursor_boundaries() {
    for (template, text) in [
        ("${1|x,y|}$1$0", "🇦"),
        ("${1|x,y|}$1$0", "\u{301}"),
        ("\r${1|x,y|}$1$0", "\n"),
    ] {
        for host in [false, true] {
            let mut v = if host {
                hosted("")
            } else {
                EditorView::default()
            };
            offer(&mut v, template);
            key(&mut v, IdeKey::Tab);
            if host {
                settle(&mut v, 2);
            }
            assert!(v.snippet_active());
            v.insert_text(text, BeforeInputKind::InsertText, 1).unwrap();
            if host {
                settle(&mut v, 2);
            }
            assert!(v.active_snippet_choices().is_none());
            assert!(!v.select_snippet_choice(1, 2).unwrap());
            for r in v.selection().iter() {
                assert_eq!(v.rope().snap_grapheme_floor(r.head), r.head);
            }
        }
    }
}
#[test]
fn overwrite_retires_both_empty_children_only() {
    for template in ["${1:${2:}abc${3:}}$0", "${4:}${1:${2:}abc${3:}}$4$0"] {
        let mut v = install(template);
        v.insert_text("X", BeforeInputKind::InsertText, 1).unwrap();
        key(&mut v, IdeKey::Tab);
        if template.starts_with("${4") {
            assert!(v.snippet_active());
            v.insert_text("!", BeforeInputKind::InsertText, 2).unwrap();
            assert_eq!(v.rope(), "!X!");
            key(&mut v, IdeKey::Tab);
        }
        assert!(!v.snippet_active());
    }
}
struct DenyOrigin(EditOrigin);
impl TransactionValidator for DenyOrigin {
    fn validate(&self, v: &TransactionView<'_>) -> Result<(), TransactionRejection> {
        if v.transaction().origin() == self.0 {
            Err(TransactionRejection::new("origin"))
        } else {
            Ok(())
        }
    }
}
fn shared_view() -> (EditorView, SharedEditorStore) {
    let mut store = EditorStore::new();
    let d = store.open_document("", SettlementMode::Standalone);
    let k = store.open_view(d).unwrap();
    let store = std::rc::Rc::new(std::cell::RefCell::new(store));
    (EditorView::from_store(store.clone(), k).unwrap(), store)
}
#[test]
fn coincident_composition_validates_origin_before_retiring_generation() {
    for deny in [EditOrigin::UserInput, EditOrigin::ImeCommit] {
        let (mut v, store) = shared_view();
        offer(&mut v, "${1:}$1$0");
        key(&mut v, IdeKey::Tab);
        store.borrow_mut().add_validator(DenyOrigin(deny));
        let g = v
            .ime_begin_or_update(ActivePreedit::new(0, "猫", 3..3))
            .unwrap();
        let result = v.ime_commit("猫", 1);
        if deny == EditOrigin::ImeCommit {
            assert!(result.is_err());
            assert_eq!(v.rope(), "");
            assert!(v.active_preedit().is_some());
            assert_eq!(v.composition_generation(), g);
            assert_eq!(
                store
                    .borrow()
                    .view(v.view_key())
                    .unwrap()
                    .composition()
                    .unwrap()
                    .generation()
                    .get(),
                g
            );
        } else {
            assert!(result.unwrap());
            assert_eq!(v.rope(), "猫猫");
            assert!(v.active_preedit().is_none());
        }
    }
}
struct MoveCaret;
impl TransactionRewriter for MoveCaret {
    fn rewrite(
        &self,
        v: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        Ok(Some(
            TransactionRewrite::new(v.transaction().changes().clone())
                .with_selection(SelectionSet::caret(0)),
        ))
    }
}
#[test]
fn stamped_input_respects_a_rewritten_selection() {
    for ime in [false, true] {
        let (mut v, store) = shared_view();
        store.borrow_mut().add_rewriter(MoveCaret);
        if ime {
            v.ime_begin_or_update(ActivePreedit::new(0, "a", 1..1))
                .unwrap();
        }
        prepare(&mut v);
        let expected = v.input_status().stamp();
        v.apply_input(TextInputRequest::InsertText {
            expected,
            text: "a".into(),
        })
        .unwrap();
        assert_eq!(v.rope(), "a");
        assert_eq!(v.selection(), &SelectionSet::caret(0));
    }
}
#[test]
fn linked_input_publishes_the_host_decision() {
    for mode in 0..4 {
        let mut v = hosted("");
        offer(&mut v, "${1:x}|$1$0");
        key(&mut v, IdeKey::Tab);
        settle(&mut v, 2);
        v.ime_begin_or_update(ActivePreedit::new(0, "q", 1..1))
            .unwrap();
        prepare(&mut v);
        let expected = v.input_status().stamp();
        v.apply_input(TextInputRequest::CommitComposition {
            expected,
            text: "q".into(),
        })
        .unwrap();
        settle(&mut v, mode);
        assert!(!v.has_pending_input());
        assert_eq!(v.rope(), ["x|x", "x|x", "q|q", "#x|x"][mode]);
    }
}

#[test]
fn pending_linked_edit_continuations_remain_bounded() {
    let mut v = hosted("");
    offer(&mut v, "${1:x}|$1$0");
    key(&mut v, IdeKey::Tab);
    settle(&mut v, 2);
    assert!(v.snippet_active());
    for _ in 0..65 {
        assert!(matches!(
            v.insert_text_with_outcome("q", BeforeInputKind::InsertText, 0),
            Ok(TransactionOutcome::Proposed(_))
        ));
    }
    assert_eq!(v.document().unwrap().proposals().len(), 64);
}

#[test]
fn pending_input_is_bounded_and_settles_across_reattachment() {
    for reattach in [false, true] {
        let mut store = EditorStore::new();
        let d = store.open_document("", SettlementMode::HostSettled);
        let k = store.open_view(d).unwrap();
        let store = std::rc::Rc::new(std::cell::RefCell::new(store));
        let mut v = EditorView::from_store(store.clone(), k).unwrap();
        prepare(&mut v);
        let expected = v.input_status().stamp();
        let input = || TextInputRequest::InsertText {
            expected,
            text: "q".into(),
        };
        assert_eq!(v.apply_input(input()), Ok(TextInputOutcome::Pending));
        for _ in 0..64 {
            assert_eq!(
                v.apply_input(input()),
                Err(fret_core::text::TextInputError::Rejected)
            );
        }
        assert_eq!(v.document().unwrap().proposals().len(), 1);
        let p = v.document().unwrap().proposals().next().unwrap().clone();
        if reattach {
            let mut target = v.input_status().stamp().target;
            target.session_gen += 1;
            v.attach_input(target);
        }
        store
            .borrow_mut()
            .settle_host_proposal(
                p.proposal_id(),
                HostSettlementDecision::Applied {
                    canonical: p.changes().clone(),
                    revision: 9,
                },
            )
            .unwrap();
        prepare(&mut v);
        assert_eq!(v.rope(), "q");
        assert_eq!(v.input_status().stamp().content.doc_rev, 9);
        assert!(!v.has_pending_input());
    }
}

#[test]
fn absolute_replacement_rejects_unpublished_preedit_changes() {
    use fret_core::text::TextInputError;
    for (initial, next) in [(None, Some("a")), (Some("a"), Some("b")), (Some("a"), None)] {
        let mut v = EditorView::from_text("abcd");
        if let Some(mark) = initial {
            v.ime_begin_or_update(ActivePreedit::new(0, mark, 1..1))
                .unwrap();
        }
        prepare(&mut v);
        let s = v.input_status().stamp();
        if let Some(mark) = next {
            v.ime_begin_or_update(ActivePreedit::new(0, mark, 1..1))
                .unwrap();
        } else {
            v.ime_set_preedit(None).unwrap();
        }
        let generation = v.composition_generation();
        assert!(matches!(
            v.apply_input(TextInputRequest::ReplaceRange {
                selection_after_utf16: None,
                expected_target: s.target,
                expected_content: s.content,
                range_utf16: Utf16Range::new(2, 3),
                text: "x".into(),
            }),
            Err(TextInputError::StaleContent | TextInputError::StaleComposition)
        ));
        assert_eq!(v.rope(), "abcd");
        assert_eq!(v.active_preedit().map(|p| p.text.as_str()), next);
        assert_eq!(v.composition_generation(), generation);
    }
}

#[test]
fn absolute_replacement_checks_the_store_before_importing_a_mark() {
    let (mut v, store) = shared_view();
    prepare(&mut v);
    let s = v.input_status().stamp();
    let key = v.view_key();
    let g = store
        .borrow_mut()
        .start_composition(key, None, vec![])
        .unwrap();
    store
        .borrow_mut()
        .update_composition(key, g, "a", None)
        .unwrap();
    assert_eq!(
        v.apply_input(TextInputRequest::ReplaceRange {
            selection_after_utf16: None,
            expected_target: s.target,
            expected_content: s.content,
            range_utf16: Utf16Range::new(0, 0),
            text: "x".into(),
        }),
        Err(fret_core::text::TextInputError::StaleComposition)
    );
    assert_eq!(v.rope(), "");
    assert_eq!(
        store
            .borrow()
            .view(key)
            .unwrap()
            .composition()
            .unwrap()
            .text(),
        "a"
    );
}

#[test]
fn empty_snippet_waits_for_exact_host_approval() {
    let mut v = hosted("");
    offer(&mut v, "${1|,x|}$1$0");
    for mode in 0..3 {
        assert!(
            matches!(v.commit_completion_with_outcome(1), Ok(TransactionOutcome::Proposed(p)) if p.changes().is_empty())
        );
        assert!(!v.snippet_active() && v.completion().is_some());
        assert!(v.active_snippet_choices().is_none());
        settle(&mut v, mode);
        assert_eq!(v.rope(), "");
        assert_eq!(v.snippet_active(), mode == 2);
        assert_eq!(v.completion().is_some(), mode != 2);
    }
    assert_eq!(v.active_snippet_choices().unwrap(), ["", "x"]);
    assert!(v.select_snippet_choice(1, 2).unwrap());
    settle(&mut v, 2);
    assert_eq!(v.rope(), "xx");
}

#[test]
fn adjacent_mirrors_keep_distinct_generated_replacements() {
    for pair in [false, true] {
        let mut v = install("${1:a}$1${2:body}$0\n");
        if pair {
            assert!(v.insert_pair_or_skip('(', 1).unwrap());
        } else {
            assert!(v.smart_newline("    ", 1).unwrap());
        }
        key(&mut v, IdeKey::Tab);
        selected(&v, "body");
        key(&mut v, IdeKey::BackTab);
        assert_eq!(v.selection().len(), 2);
        selected(&v, if pair { "(a)" } else { "\n" });
        assert!(v.insert_text("z", BeforeInputKind::InsertText, 2).unwrap());
        assert_eq!(v.rope(), "zzbody\n");
    }
}

#[test]
fn late_generation_preserves_unsettled_proposal() {
    let mut v = hosted("abc");
    let g = v
        .ime_begin_or_update(ActivePreedit::new(0, "a", 0..1))
        .unwrap();
    assert!(v.ime_commit_for_generation(g, "x", 1).unwrap());
    for generation in [g, g + 1] {
        assert!(!v.ime_commit_for_generation(generation, "late", 2).unwrap());
        assert!(matches!(
            v.last_commit_result(),
            Some(Ok(TransactionOutcome::Proposed(_)))
        ));
        assert!(v.has_pending_host_proposals());
    }
    settle(&mut v, 2);
    assert_eq!(v.rope(), "xabc");
}
