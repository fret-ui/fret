#![forbid(unsafe_code)]
use fret_editor_core::*;
fn docs(mode: Option<usize>) -> (EditorStore, Vec<DocumentKey>) {
    let mut s = EditorStore::new();
    let docs = (0..100)
        .map(|i| {
            s.open_document(
                "foo42\r\nfoo42🚀",
                if mode == Some(i) {
                    SettlementMode::HostSettled
                } else {
                    SettlementMode::Standalone
                },
            )
        })
        .collect();
    (s, docs)
}
fn literal() -> SearchQuery {
    SearchQuery::literal("foo42", SearchOptions::default())
}
#[test]
fn one_program_and_one_undo_for_a_hundred_documents() {
    for (query, replacement, expected) in [
        (literal(), "ok", "ok"),
        (
            SearchQuery::regex("(foo)([0-9]+)", SearchOptions::default()),
            "${2}-$1-$0-$&-$$",
            "42-foo-foo42-foo42-$",
        ),
    ] {
        let (mut s, docs) = docs(None);
        let compiled = CompiledSearchQuery::compile(query).unwrap();
        assert_eq!(
            allocation_counter::measure(|| {
                std::hint::black_box(compiled.clone());
            })
            .bytes_total,
            0
        );
        let mut w = SearchWorkspace::with_compiled(compiled.clone(), Default::default());
        w.bind_store(s.id()).unwrap();
        for &k in &docs {
            w.add_document(k, s.document(k).unwrap().rope().clone(), 0);
        }
        assert!(std::ptr::eq(w.compiled().query(), compiled.query()));
        assert_eq!(
            w.plan_replace_all(&s, replacement).unwrap_err(),
            WorkspaceReplaceError::Incomplete
        );
        let budget = StepBudget::new(3, 23, 97);
        let mut yielded = 0;
        loop {
            let result = w.step(budget);
            let used = w.last_work();
            assert!(used.max_lines <= 3 && used.max_bytes <= 23 && used.max_steps <= 97);
            if let StepResult::Done(summary) = result {
                assert_eq!(
                    (
                        summary.completed_files,
                        summary.matched_files,
                        summary.total_matches
                    ),
                    (100, 100, 200)
                );
                break;
            }
            yielded += 1;
            assert!(yielded < 10000);
        }
        assert!(yielded > 50);
        assert!(
            w.results()
                .iter()
                .all(|f| f.matches() == [SearchMatch::new(0, 5), SearchMatch::new(7, 12)])
        );
        let outcome = w.apply_replace_all(&mut s, replacement, 0).unwrap();
        assert_eq!(
            (outcome.replaced_files, outcome.replaced_matches),
            (100, 200)
        );
        for &k in &docs {
            assert_eq!(
                s.document(k).unwrap().rope(),
                &format!("{expected}\r\n{expected}🚀")
            );
        }
        s.undo_batch(outcome.batch_id.unwrap()).unwrap();
        for &k in &docs {
            assert_eq!(s.document(k).unwrap().rope(), "foo42\r\nfoo42🚀");
        }
    }
}
struct Veto(DocumentKey);
impl TransactionValidator for Veto {
    fn validate(&self, view: &TransactionView<'_>) -> Result<(), TransactionRejection> {
        if view.document() == self.0 {
            Err(TransactionRejection::new("locked"))
        } else {
            Ok(())
        }
    }
}
#[test]
fn stale_or_vetoed_middle_document_never_publishes_a_prefix() {
    for mode in 0..4 {
        let (mut s, keys) = docs((mode == 2).then_some(49));
        let mut w =
            SearchWorkspace::from_store(&s, keys.iter().copied(), literal(), Default::default())
                .unwrap();
        w.step(StepBudget::UNLIMITED);
        let k = keys[49];
        match mode {
            0 => {
                s.dispatch_transaction(
                    k,
                    None,
                    Transaction::new(
                        ChangeSet::from_edits(
                            s.document(k).unwrap().rope().len_bytes(),
                            [TextEdit::insert(0, "!")],
                        )
                        .unwrap(),
                        EditOrigin::UserInput,
                        1,
                    ),
                )
                .unwrap();
            }
            1 => s.add_validator(Veto(k)),
            3 => {
                s.close_document(k);
            }
            _ => {}
        }
        let snapshots = || {
            keys.iter()
                .map(|&d| {
                    s.document(d)
                        .map(|d| (d.revision(), d.rope().clone(), d.history().undo_depth()))
                })
                .collect::<Vec<_>>()
        };
        let before = snapshots();
        let err = w.apply_replace_all(&mut s, "test", 1).unwrap_err();
        use WorkspaceReplaceError::*;
        match mode {
            0 => assert_eq!(
                err,
                RevisionConflict {
                    doc: k,
                    expected: 0,
                    actual: 1
                }
            ),
            1 => assert!(matches!(err, Batch(BatchCommitError::Rejected(49, _)))),
            2 => assert_eq!(err, Batch(BatchCommitError::HostSettledUnsupported(49))),
            _ => assert_eq!(err, DocumentMissing(k)),
        }
        for (&d, snap) in keys.iter().zip(before) {
            assert_eq!(
                s.document(d)
                    .map(|d| (d.revision(), d.rope().clone(), d.history().undo_depth())),
                snap
            );
        }
    }
}
#[test]
fn global_file_and_expansion_caps_and_empty_batch() {
    let (mut store, keys) = docs(None);
    for i in 0..4 {
        let mut c = WorkspaceSearchConfig::default();
        match i {
            0 => c.max_total_matches = 13,
            1 => c.max_matches_per_file = 1,
            2 => c.max_replace_matches = 199,
            _ => c.max_replace_output_bytes = 599,
        }
        let mut w =
            SearchWorkspace::from_store(&store, keys.iter().copied(), literal(), c).unwrap();
        w.step(StepBudget::UNLIMITED);
        assert_eq!(w.is_truncated(), i < 2);
        assert_eq!(w.summary().total_matches, [13, 100, 200, 200][i]);
        assert_eq!(
            w.apply_replace_all(&mut store, "abc", 0).unwrap_err(),
            if i < 2 {
                WorkspaceReplaceError::Incomplete
            } else {
                WorkspaceReplaceError::OutputBudgetExceeded
            }
        );
    }
    let mut w = SearchWorkspace::from_store(
        &store,
        [keys[0], keys[0]],
        SearchQuery::literal("absent", Default::default()),
        Default::default(),
    )
    .unwrap();
    w.step(StepBudget::UNLIMITED);
    assert_eq!(w.results().len(), 1);
    assert!(
        w.apply_replace_all(&mut store, "unused", 0)
            .unwrap()
            .batch_id
            .is_none()
    );
    w.add_document(keys[0], Rope::from_text("absent"), 0);
    assert!(!w.is_complete());
    w.step(StepBudget::UNLIMITED);
    assert_eq!(w.summary().total_matches, 1);
}
#[test]
fn canonical_headers_rebase_and_query_without_allocations() {
    use ScopeHeaderKind::*;
    let rope = Rope::from_text("a\nb\nc\nd\ne\nf\ng\n");
    let h = ScopeHeader::new;
    let index = ScopeHeaderIndex::from_headers(
        rope.id(),
        [
            h(2, 5, Block),
            h(1, 4, Type),
            h(3, 3, Block),
            h(0, 6, Module),
            h(1, 4, Block),
            h(2, 3, Function),
        ],
    );
    let expected = [h(0, 6, Module), h(1, 4, Type), h(2, 3, Function)];
    assert!(index.headers().eq(expected));
    let mut out = Vec::with_capacity(3);
    let stats = allocation_counter::measure(|| {
        for line in 0..7 {
            index.enclosing_scopes(line, 3, &mut out);
            if line == 3 {
                assert_eq!(out, expected);
            }
        }
    });
    assert_eq!(stats.bytes_total, 0);
    let change = ChangeSet::from_edits(rope.len_bytes(), [TextEdit::insert(0, "x\r\n")]).unwrap();
    let mut new = rope.clone();
    new.apply_change_set(&change).unwrap();
    let mapped = index.map(&rope, &new, change.desc());
    assert_eq!(mapped.rope_id(), new.id());
    mapped.enclosing_scopes(3, 2, &mut out);
    assert_eq!(out, [h(1, 7, Module), h(2, 5, Type)]);
}

#[test]
fn empty_files_yield_and_regex_safety_exhaustion_never_publishes() {
    let mut store = EditorStore::new();
    let docs: Vec<_> = (0..20)
        .map(|_| store.open_document("", SettlementMode::Standalone))
        .collect();
    let mut w =
        SearchWorkspace::from_store(&store, docs.iter().copied(), literal(), Default::default())
            .unwrap();
    assert!(matches!(
        w.step(StepBudget::new(1, 1, 0)),
        StepResult::Yielded { .. }
    ));
    assert!(w.results().is_empty());
    assert!(matches!(
        w.step(StepBudget::new(3, 3, 3)),
        StepResult::Yielded {
            processed_lines: 3,
            total_lines: 20,
            scanned_bytes: 0
        }
    ));
    assert_eq!(w.last_work().max_steps, 3);
    w.step(StepBudget::UNLIMITED);
    assert!(w.is_complete() && !w.is_truncated());
    let doc = store.open_document("foo42", SettlementMode::Standalone);
    let mut c = WorkspaceSearchConfig::default();
    c.regex_step_budget = 1;
    let mut w = SearchWorkspace::from_store(
        &store,
        [doc],
        SearchQuery::regex("foo.*", Default::default()),
        c,
    )
    .unwrap();
    w.step(StepBudget::UNLIMITED);
    let file = &w.results()[0];
    assert_eq!(
        (file.doc(), file.base_revision(), file.outcome()),
        (doc, 0, ScanOutcome::BudgetExceeded)
    );
    assert!(file.truncated() && w.is_truncated());
    assert_eq!(
        w.apply_replace_all(&mut store, "bar", 1).unwrap_err(),
        WorkspaceReplaceError::Incomplete
    );
    store.close_document(docs[0]);
    let mut w =
        SearchWorkspace::from_store(&store, [doc, docs[0]], literal(), Default::default()).unwrap();
    w.step(StepBudget::UNLIMITED);
    assert_eq!(
        w.apply_replace_all(&mut store, "bar", 1).unwrap_err(),
        WorkspaceReplaceError::DocumentMissing(docs[0])
    );
    assert_eq!(store.document(doc).unwrap().rope(), "foo42");
}

#[test]
fn structural_scope_inference_excludes_imports_and_comments() {
    use ScopeHeaderKind::*;
    let rope = Rope::from_text(
        "// a\n// b\n// c\nuse a;\nuse b;\nmod a {\n pub struct Widget {\n  x: i32,\n }\n impl Widget {\n  pub fn draw() {\n   if enabled {\n    draw();\n   }\n  }\n }\n}\n",
    );
    let StepResult::Done(pass) =
        SyntaxStepper::new(&rope, &RustGrammar).step(StepBudget::UNLIMITED)
    else {
        panic!()
    };
    assert!(
        pass.scope_headers()
            .headers()
            .map(|s| (s.header_line, s.kind))
            .eq([
                (5, Module),
                (6, Type),
                (9, Type),
                (10, Function),
                (11, Block)
            ])
    );
}
#[test]
fn replacement_requires_store_and_snapshot_identity() {
    let mut a = EditorStore::new();
    let mut b = EditorStore::default();
    let k = a.open_document("foo42", SettlementMode::Standalone);
    let r = a.document(k).unwrap().rope().clone();
    assert_eq!(b.open_rope(r.clone(), SettlementMode::Standalone), k);
    let mut w = SearchWorkspace::from_store(&a, [k], literal(), Default::default()).unwrap();
    w.step(StepBudget::UNLIMITED);
    let mismatch = WorkspaceReplaceError::StoreMismatch {
        expected: a.id(),
        actual: b.id(),
    };
    assert_eq!(w.bind_store(b.id()).unwrap_err(), mismatch);
    assert_eq!(w.plan_replace_all(&b, "x").unwrap_err(), mismatch);
    assert_eq!(w.apply_replace_all(&mut b, "x", 0).unwrap_err(), mismatch);
    let mut manual = SearchWorkspace::new(literal(), Default::default()).unwrap();
    manual.add_document(k, Rope::from_text("foo42"), 0);
    manual.step(StepBudget::UNLIMITED);
    assert_eq!(
        manual.plan_replace_all(&a, "x").unwrap_err(),
        WorkspaceReplaceError::UnboundStore
    );
    manual.bind_store(a.id()).unwrap();
    assert!(matches!(
        manual.plan_replace_all(&a, "x"),
        Err(WorkspaceReplaceError::RevisionConflict { .. })
    ));
    assert_eq!(b.document(k).unwrap().rope(), "foo42");
}
#[test]
fn independent_axes_and_truncated_high_water() {
    let mut store = EditorStore::new();
    for source in ["", "foo42", "a\n", "a\r\n", "a\r\nb"] {
        let keys: Vec<_> = (0..100)
            .map(|_| store.open_document(source, SettlementMode::Standalone))
            .collect();
        for q in [literal(), SearchQuery::regex("z", Default::default())] {
            for budget in [
                StepBudget::new(1, 1000, 1000),
                StepBudget::new(1000, 1, 1000),
                StepBudget::new(1000, 1000, 1),
                StepBudget::new(1, 1, 1),
            ] {
                let mut w = SearchWorkspace::from_store(
                    &store,
                    keys.clone(),
                    q.clone(),
                    Default::default(),
                )
                .unwrap();
                let mut calls = 0;
                let mut lines = 0;
                while !w.is_complete() {
                    w.step(budget);
                    calls += 1;
                    assert!(calls < 20000);
                    let work = w.last_work();
                    lines += work.max_lines;
                    assert!(
                        work.max_lines <= budget.max_lines
                            && work.max_steps <= budget.max_steps
                            && work.max_bytes <= budget.max_bytes
                    );
                }
                assert_eq!(w.scanned_bytes(), w.total_bytes());
                assert_eq!(lines as u64, w.total_lines());
                if budget.max_steps == 1000 && budget.max_lines == 1 {
                    assert_eq!(calls, w.total_lines());
                }
            }
        }
    }
    let k = store.open_document(&"foo42".repeat(500), SettlementMode::Standalone);
    let mut c = WorkspaceSearchConfig::default();
    c.max_matches_per_file = 1;
    let mut w = SearchWorkspace::from_store(&store, [k], literal(), c).unwrap();
    w.step(StepBudget::UNLIMITED);
    assert_eq!(w.scanned_bytes(), 10);
    let k = store.open_document("a\nb\nc", SettlementMode::Standalone);
    let other = store.open_document("", SettlementMode::Standalone);
    let mut w = SearchWorkspace::from_store(
        &store,
        [k, other],
        SearchQuery::literal("\n", Default::default()),
        c,
    )
    .unwrap();
    assert_eq!(
        w.step(StepBudget::new(2, 100, 100)),
        StepResult::Yielded {
            processed_lines: 2,
            total_lines: 4,
            scanned_bytes: 4
        }
    );
    assert!(w.is_truncated());
}
#[test]
fn literal_fallback_dispatches_and_workspace_scratch_reuse() {
    assert!(matches!(
        CompiledSearchQuery::compile(SearchQuery::literal(
            "a".repeat(DEFAULT_MAX_LITERAL_PATTERN_BYTES + 1),
            Default::default()
        )),
        Err(RegexError::PatternTooLarge)
    ));
    let mut s = EditorStore::new();
    let keys: Vec<_> = (0..100)
        .map(|_| s.open_document("aaaaax", SettlementMode::Standalone))
        .collect();
    let mut w = SearchWorkspace::from_store(
        &s,
        keys,
        SearchQuery::literal("aaaaab", Default::default()),
        Default::default(),
    )
    .unwrap();
    w.step(StepBudget::new(1, 100, 6));
    assert!(w.results().is_empty());
    assert_eq!(w.last_work().max_steps, 6);
    w.step(StepBudget::new(1, 100, 5));
    assert_eq!(w.results().len(), 1);
    let stats = allocation_counter::measure(|| {
        w.step(StepBudget::UNLIMITED);
    });
    assert!(stats.count_total < 10, "{stats:?}");
    let mut folded = SearchStepper::new(
        &Rope::from_text("aaaaaxİ"),
        SearchQuery::literal("aaaaab", Default::default()),
    )
    .unwrap();
    for step in 1..=13 {
        let outcome = folded.step(StepBudget::new(1, 1, 1));
        assert_eq!(folded.last_work().max_steps, 1);
        assert_eq!(
            folded.last_work().max_bytes,
            usize::from(!(7..=11).contains(&step))
        );
        assert_eq!(
            matches!(outcome, StepResult::Done(ScanOutcome::Complete)),
            step == 13
        );
    }
    assert!(folded.matches().is_empty());
}
#[test]
fn shared_snapshot_totals_exceed_u32() {
    let mut s = EditorStore::new();
    let r = Rope::from_text(&"\n".repeat(1 << 20));
    let mut w = SearchWorkspace::new(literal(), Default::default()).unwrap();
    for _ in 0..4097 {
        let k = s.open_rope(r.clone(), SettlementMode::Standalone);
        w.add_document(k, r.clone(), 0);
        w.add_document(k, r.clone(), 0);
    }
    assert_eq!(w.total_bytes(), 4097 * (1 << 20));
    assert_eq!(w.total_lines(), w.total_bytes() + 4097);
}
#[test]
fn scope_closing_content_and_endings() {
    let mut old = Rope::from_text("fn f(){\n}");
    let mut index = ScopeHeaderIndex::from_headers(
        old.id(),
        [ScopeHeader::new(0, 1, ScopeHeaderKind::Function)],
    );
    for (from, to, text, last) in [
        (7, 8, "\r\n", 1),
        (7, 9, "\n", 1),
        (8, 8, "x\n", 2),
        (0, 8, "", 0),
    ] {
        let change =
            ChangeSet::from_edits(old.len_bytes(), [TextEdit::replace(from, to, text)]).unwrap();
        let mut next = old.clone();
        next.apply_change_set(&change).unwrap();
        index = index.map(&old, &next, change.desc());
        old = next;
        assert_eq!(
            index.headers().next().map(|s| s.end_line),
            (last != 0).then_some(last)
        );
    }
}
#[test]
fn same_line_ancestors_use_one_slot() {
    let h = |a, b| ScopeHeader::new(a, b, ScopeHeaderKind::Block);
    let idx = ScopeHeaderIndex::from_headers(Rope::new().id(), [h(0, 10), h(0, 9), h(1, 7)]);
    let mut out = Vec::new();
    idx.enclosing_scopes(3, 3, &mut out);
    assert_eq!(out.len(), 3);
    idx.enclosing_header_lines(3, 2, &mut out);
    assert_eq!(out, [h(0, 10), h(1, 7)]);
}
#[test]
fn scoped_folds_use_only_metered_previews() {
    let rope = Rope::from_text(&format!("{}pub struct T {{\n x:i32,\n}}", " ".repeat(600)));
    let mut stepper = SyntaxStepper::new(&rope, &RustGrammar);
    let mut bytes = 0;
    let pass = loop {
        let result = stepper.step(StepBudget::new(1, 1, 1));
        let work = stepper.last_work();
        assert!(work.max_bytes <= 1 && work.max_steps <= 1 && work.max_lines <= 1);
        bytes += work.max_bytes;
        if let StepResult::Done(p) = result {
            break p;
        }
    };
    assert_eq!(bytes, rope.len_bytes());
    assert_eq!(
        pass.scope_headers().headers().next().unwrap().kind,
        ScopeHeaderKind::Type
    );
}
#[test]
fn replacing_declaration_and_neighboring_endings_keeps_header_out_of_body() {
    let old = Rope::from_text("fn a(){\nbody();\n}\n");
    let index = ScopeHeaderIndex::from_headers(
        old.id(),
        [ScopeHeader::new(0, 2, ScopeHeaderKind::Function)],
    );
    for edits in [
        vec![TextEdit::replace(0, 8, "fn b(){\n")],
        vec![
            TextEdit::replace(0, 7, "fn b(){"),
            TextEdit::replace(7, 8, "\r\n"),
            TextEdit::replace(17, 18, "\r\n"),
        ],
    ] {
        let changes = ChangeSet::from_edits(old.len_bytes(), edits).unwrap();
        let mut new = old.clone();
        new.apply_change_set(&changes).unwrap();
        assert!(
            index
                .map(&old, &new, changes.desc())
                .headers()
                .eq(index.headers())
        );
    }
}
#[test]
fn metadata_limit_counts_missing_handles_and_survives_rescan() {
    let (mut store, keys) = docs(None);
    store.close_document(keys[2]);
    let mut config = WorkspaceSearchConfig::default();
    config.max_files = 2;
    for handles in [[0, 0, 1, 2], [0, 2, 1, 3]] {
        let mut search =
            SearchWorkspace::from_store(&store, handles.map(|i| keys[i]), literal(), config)
                .unwrap();
        search.step(StepBudget::UNLIMITED);
        search.add_document(keys[0], store.document(keys[0]).unwrap().rope().clone(), 0);
        search.add_document(keys[3], store.document(keys[3]).unwrap().rope().clone(), 0);
        search.step(StepBudget::UNLIMITED);
        assert!(search.summary().total_files <= 2 && search.is_truncated());
        assert_eq!(
            search.apply_replace_all(&mut store, "", 0).unwrap_err(),
            WorkspaceReplaceError::Incomplete
        );
    }
}
#[test]
fn empty_capture_output_does_not_exempt_template_inspection() {
    let mut store = EditorStore::new();
    let key = store.open_document(&"x".repeat(100_000), SettlementMode::Standalone);
    let mut search = SearchWorkspace::from_store(
        &store,
        [key],
        SearchQuery::regex("x", Default::default()),
        Default::default(),
    )
    .unwrap();
    search.step(StepBudget::UNLIMITED);
    assert_eq!(search.summary().total_matches, 100_000);
    assert_eq!(
        search
            .plan_replace_all(&store, &"$9".repeat(32768))
            .unwrap_err(),
        WorkspaceReplaceError::OutputBudgetExceeded
    );
}
#[test]
fn standalone_regex_limits_template_work_even_for_missing_captures() {
    let mut session = SearchSession::new();
    session
        .set_query(SearchQuery::regex("x", Default::default()))
        .unwrap();
    let mut doc = EditorDocument::from_text(&"x".repeat(257));
    let template = "$9".repeat(32768);
    assert!(matches!(
        session.plan_replace_all(doc.rope(), &template),
        Err(ReplaceError::OutputBudgetExceeded)
    ));
    session.find_next(doc.rope(), 0).unwrap();
    let oversized = "$9".repeat(DEFAULT_MAX_REPLACE_OUTPUT_BYTES / 2 + 1);
    assert_eq!(
        session.replace_active(&mut doc, &oversized, 0),
        Err(ChangeError::ExpansionLimit)
    );
    assert_eq!(doc.revision(), 0);
    assert!(session.replace_active(&mut doc, "$9", 1).unwrap());
    assert_eq!(doc.rope().len_bytes(), 256);
}
#[test]
fn batch_charges_rewritten_inverses_before_publication() {
    struct Delete;
    impl TransactionRewriter for Delete {
        fn rewrite(
            &self,
            v: &TransactionView<'_>,
        ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
            let n = v.before().len_bytes();
            Ok(Some(TransactionRewrite::new(
                ChangeSet::from_edits(n, [TextEdit::delete(0, n)]).unwrap(),
            )))
        }
    }
    let mut store = EditorStore::new();
    let rope = Rope::from_text(&"a".repeat(1 << 20));
    let keys: Vec<_> = (0..33)
        .map(|_| store.open_rope(rope.clone(), SettlementMode::Standalone))
        .collect();
    store.add_rewriter(Delete);
    let request = ChangeSet::from_edits(rope.len_bytes(), [TextEdit::delete(0, 1)]).unwrap();
    let edits = keys
        .iter()
        .map(|&d| {
            BatchEdit::new(
                d,
                0,
                Transaction::new(request.clone(), EditOrigin::UserInput, 0),
            )
        })
        .collect();
    assert_eq!(
        store.commit_batch(edits).unwrap_err(),
        BatchCommitError::Rejected(32, TransactionError::BatchBudgetExceeded)
    );
    assert!(
        keys.iter()
            .all(|&k| store.document(k).unwrap().revision() == 0)
    );
}
#[test]
fn literal_grapheme_decisions_survive_byte_slices() {
    let marks = "\u{301}".repeat(40000);
    for (text, needle) in [
        (format!("a{marks}"), "\u{301}"),
        ("🇦🇧🇨🇩🇦🇧".into(), "🇦🇧"),
        (format!("👩{marks}\u{200d}🚀🚀"), "🚀"),
        ("क्‍कक".into(), "क"),
        ("🚀\u{094D}\u{0301}क".into(), "क"),
        ("🚀\u{094D}\u{0301}\u{200d}🚀".into(), "🚀"),
        (format!("क्{marks}कक"), "क"),
        (format!("a{marks}\u{200d}🚀"), "🚀"),
        (format!("🇦{}", "🇧".repeat(2000)), "🇧🇧"),
        ("a\r\n\n".into(), "\n"),
    ] {
        use unicode_segmentation::UnicodeSegmentation;
        let expected: Vec<_> = text
            .grapheme_indices(true)
            .filter(|(_, g)| *g == needle)
            .map(|(i, g)| SearchMatch::new(i, i + g.len()))
            .collect();
        for n in [1, 7] {
            let mut s = SearchStepper::new(
                &Rope::from_text(&text),
                SearchQuery::literal(needle, Default::default()),
            )
            .unwrap();
            let mut steps = 0;
            loop {
                let status = s.step(StepBudget::new(1, n, n));
                let work = s.last_work();
                assert!(work.max_steps <= n && work.max_bytes <= n && work.max_lines <= 1);
                steps += work.max_steps;
                assert!(steps <= 3 * text.len() + 1);
                if let StepResult::Done(outcome) = status {
                    assert!(outcome.is_complete());
                    break;
                }
                assert_ne!(work.max_steps, 0);
            }
            assert_eq!(s.matches(), expected);
        }
    }
}
#[test]
fn workspace_checks_amendments_against_remaining_inverse_budget() {
    struct Tail;
    impl TransactionAmender for Tail {
        fn amend(
            &self,
            _: &Rope,
            candidate: &Rope,
            _: &ChangeSet,
            _: &SelectionSet,
            _: EditOrigin,
        ) -> Result<Option<AmendSpec>, TransactionRejection> {
            Ok(Some(AmendSpec::new(
                ChangeSet::from_edits(candidate.len_bytes(), [TextEdit::delete(0, 1)]).unwrap(),
            )))
        }
    }
    for limit in [1, 2, 3, 4] {
        let mut store = EditorStore::new();
        store.add_amender(Tail);
        let keys = [0, 1].map(|_| store.open_document("xy", SettlementMode::Standalone));
        let mut config = WorkspaceSearchConfig::default();
        config.max_replace_deleted_bytes = limit;
        let mut w = SearchWorkspace::from_store(
            &store,
            keys,
            SearchQuery::literal("x", Default::default()),
            config,
        )
        .unwrap();
        w.step(StepBudget::UNLIMITED);
        let result = w.apply_replace_all(&mut store, "", 0);
        if limit < 4 {
            assert_eq!(
                result.unwrap_err(),
                WorkspaceReplaceError::OutputBudgetExceeded
            );
        } else {
            assert_eq!(result.unwrap().replaced_files, 2);
        }
        for doc in keys {
            assert_eq!(
                store.document(doc).unwrap().revision(),
                u64::from(limit == 4)
            );
        }
    }
}
#[test]
fn preceding_terminator_and_declaration_may_share_a_change_section() {
    let old = Rope::from_text("//\nfn a(){\nbody();\n}\n");
    let idx = ScopeHeaderIndex::from_headers(
        old.id(),
        [ScopeHeader::new(1, 3, ScopeHeaderKind::Function)],
    );
    let edits = ChangeSet::from_edits(
        old.len_bytes(),
        [
            TextEdit::replace(2, 3, "\r\n"),
            TextEdit::replace(3, 11, "fn b(){\r\n"),
        ],
    )
    .unwrap();
    let mut new = old.clone();
    new.apply_change_set(&edits).unwrap();
    assert!(
        idx.map(&old, &new, edits.desc())
            .headers()
            .eq(idx.headers())
    );
}

#[test]
fn workspace_never_replaces_part_of_an_emoji_linker_cluster() {
    use unicode_segmentation::UnicodeSegmentation;
    let cluster = "🚀\u{094D}\u{0301}क";
    assert_eq!(cluster.graphemes(true).count(), 1);
    let mut store = EditorStore::new();
    let protected = store.open_document(cluster, SettlementMode::Standalone);
    let other = store.open_document("क", SettlementMode::Standalone);
    let mut w = SearchWorkspace::from_store(
        &store,
        [protected, other],
        SearchQuery::literal("क", Default::default()),
        Default::default(),
    )
    .unwrap();
    while !w.is_complete() {
        w.step(StepBudget::new(1, 1, 1));
    }
    assert_eq!(w.summary().total_matches, 1);
    let result = w.apply_replace_all(&mut store, "X", 1).unwrap();
    assert_eq!((result.replaced_files, result.replaced_matches), (1, 1));
    assert_eq!(store.document(protected).unwrap().revision(), 0);
    assert_eq!(store.document(protected).unwrap().rope(), cluster);
    assert_eq!(store.document(other).unwrap().rope(), "X");
}

#[test]
fn regex_template_budget_is_independent_of_expanded_bytes() {
    let mut store = EditorStore::new();
    let key = store.open_document("xy", SettlementMode::Standalone);
    let query = SearchQuery::regex("(x)y", Default::default());
    let mut session = SearchSession::new();
    session.set_query(query.clone()).unwrap();
    session.set_replace_budget(1, 1);
    let mut doc = EditorDocument::from_text("xy");
    assert_eq!(session.replace_all(&mut doc, "$1", 1).unwrap(), 1);
    let mut config = WorkspaceSearchConfig::default();
    config.max_replace_output_bytes = 1;
    let mut w = SearchWorkspace::from_store(&store, [key], query, config).unwrap();
    w.step(StepBudget::UNLIMITED);
    assert_eq!(
        w.plan_replace_all(&store, "$0").unwrap_err(),
        WorkspaceReplaceError::OutputBudgetExceeded
    );
    assert_eq!(
        w.apply_replace_all(&mut store, "$1", 1)
            .unwrap()
            .replaced_matches,
        1
    );
    assert_eq!(store.document(key).unwrap().rope(), "x");
    assert_eq!(store.document(key).unwrap().rope(), doc.rope());
}

#[test]
fn full_closing_line_replacement_excludes_the_following_line() {
    let mut old = Rope::from_text("fn f(){\n}\noutside");
    let mut index = ScopeHeaderIndex::from_headers(
        old.id(),
        [ScopeHeader::new(0, 1, ScopeHeaderKind::Function)],
    );
    for (end, replacement) in [(10, "}\r\n"), (11, "}\n")] {
        let change =
            ChangeSet::from_edits(old.len_bytes(), [TextEdit::replace(8, end, replacement)])
                .unwrap();
        let mut next = old.clone();
        next.apply_change_set(&change).unwrap();
        index = index.map(&old, &next, change.desc());
        assert_eq!(index.headers().next().unwrap().end_line, 1);
        old = next;
    }
}

#[test]
fn workspace_regex_combining_run_needs_no_per_match_caret_snapping() {
    let mut store = EditorStore::new();
    let key = store.open_document(&"x".repeat(50_000), SettlementMode::Standalone);
    let mut w = SearchWorkspace::from_store(
        &store,
        [key],
        SearchQuery::regex("x", Default::default()),
        Default::default(),
    )
    .unwrap();
    w.step(StepBudget::UNLIMITED);
    let result = w.apply_replace_all(&mut store, "\u{0301}", 1).unwrap();
    assert_eq!(result.replaced_matches, 50_000);
    assert_eq!(
        store.document(key).unwrap().rope(),
        &"\u{0301}".repeat(50_000)
    );
}
