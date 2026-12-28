use super::*;
fn syntax(rope: &Rope, language: &dyn SyntaxProvider, budget: StepBudget) -> SyntaxPassResult {
    let mut work = SyntaxStepper::new(rope, language);
    for _ in 0..rope.len_bytes() + rope.line_count() + 1 {
        if let StepResult::Done(result) = work.step(budget) {
            return result;
        }
    }
    panic!("syntax did not converge")
}
#[test]
fn syntax_continuations_preserve_state_structural_folds_and_span_classes() {
    let source = format!(
        "use x;\r\nuse y;\nfn f() {{\r/*\nignored }}\n*/\nlet x = [{}];\n}}\n",
        "1,".repeat(2048)
    );
    let rope = Rope::from_text(&source);
    for provider in [
        &FretGrammar as &dyn SyntaxProvider,
        &RustGrammar,
        &PlainTextGrammar,
        &JsonGrammar,
        &WgslGrammar,
    ] {
        let full = syntax(&rope, provider, StepBudget::UNLIMITED);
        assert_eq!(full, syntax(&rope, provider, StepBudget::new(2, 5, 1)));
        assert_eq!(
            full.folds(),
            provider.extract_structural_folds_in_lines(&rope, 0..rope.line_count())
        );
        assert!(
            full.spans()
                .iter()
                .all(|span| span.style == StyleClass::PaintOnly
                    && source.get(span.range()).is_some())
        );
        if provider.id() == "rust" {
            assert!(full.folds().iter().any(|f| f.range == FoldRange::new(2, 7)));
            assert!(full.folds().iter().any(|f| f.kind == FoldKind::Imports));
        }
    }
}
#[test]
fn background_results_rebase_then_reschedule_on_eviction_without_blanking() {
    let (mut s, d, _) = setup("fn f() {\n}\n");
    let snap = s.snapshot(d).unwrap();
    let pass = syntax(snap.rope(), &RustGrammar, StepBudget::UNLIMITED);
    assert_eq!(
        s.apply_syntax_result(d, 0, pass.clone()),
        AsyncApplyOutcome::Applied
    );
    edit(&mut s, d, None, TextEdit::insert(0, "\r\n"));
    assert_eq!(
        s.apply_syntax_result(d, 0, pass.clone()),
        AsyncApplyOutcome::Rebased
    );
    let mapped = s.document(d).unwrap().syntax_state().result().unwrap();
    assert_eq!(mapped.spans()[0].range(), 2..4);
    assert_eq!(mapped.folds()[0].range, FoldRange::new(1, 2));
    s.set_revision_limits(d, 32, 1);
    assert_eq!(
        s.apply_syntax_result(d, 0, pass),
        AsyncApplyOutcome::EvictedNeedsReschedule { latest_rev: 1 }
    );
    let state = s.document(d).unwrap().syntax_state();
    assert!(state.needs_reschedule());
    assert!(!state.result().unwrap().spans().is_empty());
    let fresh = syntax(
        s.snapshot(d).unwrap().rope(),
        &RustGrammar,
        StepBudget::UNLIMITED,
    );
    assert_eq!(
        s.apply_syntax_result(d, 1, fresh),
        AsyncApplyOutcome::Applied
    );
    assert!(!s.document(d).unwrap().syntax_state().needs_reschedule());
}
#[test]
fn late_lexing_cannot_replace_a_newer_pass_even_after_remapping() {
    let (mut store, doc, _) = setup("");
    let run = |store: &EditorStore| {
        syntax(
            store.document(doc).unwrap().rope(),
            &RustGrammar,
            StepBudget::UNLIMITED,
        )
    };
    let late = run(&store);
    edit(&mut store, doc, None, TextEdit::insert(0, "fn f() {}"));
    let newer = run(&store);
    assert_eq!(
        store.apply_syntax_result(doc, 1, newer),
        AsyncApplyOutcome::Applied
    );
    for revision in [1, 2] {
        if revision == 2 {
            edit(&mut store, doc, None, TextEdit::insert(0, " "));
        }
        assert_eq!(
            store.apply_syntax_result(doc, 0, late.clone()),
            AsyncApplyOutcome::Superseded
        );
        let state = store.document(doc).unwrap().syntax_state();
        assert_eq!(state.needs_reschedule(), revision == 2);
        assert!(!state.result().unwrap().spans().is_empty());
    }
}
#[test]
fn search_byte_and_work_slices_keep_exact_match_priority_and_offsets() {
    let text = format!(
        "{}A\r\nB\n{}👩‍💻\rİéaba\naaa",
        "x".repeat(767),
        "e\u{301}".repeat(300)
    );
    let rope = Rope::from_text(&text);
    for query in [
        SearchQuery::literal("A\r\nB", SearchOptions::default()),
        SearchQuery::literal("👩‍💻", SearchOptions::default()),
        SearchQuery::literal("i\u{307}", SearchOptions::default()),
        SearchQuery::regex(r"a.*z|a|$|^", SearchOptions::default()),
        SearchQuery::regex(r"(?:|a)*", SearchOptions::default()),
        SearchQuery::regex(r"[a-z]+\r?\n[a-z]+", SearchOptions::default()),
    ] {
        let mut session = SearchSession::new();
        session.set_query(query.clone()).unwrap();
        assert!(session.scan_document_incremental(&rope, 0, usize::MAX));
        for budget in [
            StepBudget::UNLIMITED,
            StepBudget::new(1, 1, 1),
            StepBudget::new(5, 3, 64),
        ] {
            let mut scan = SearchStepper::new(&rope, query.clone()).unwrap();
            assert!(matches!(
                scan.step(StepBudget::new(0, 0, 0)),
                StepResult::Yielded {
                    scanned_bytes: 0,
                    ..
                }
            ));
            let mut iterations = 0;
            loop {
                match scan.step(budget) {
                    StepResult::Yielded { .. } => {
                        iterations += 1;
                        assert!(iterations < 100_000);
                    }
                    StepResult::Done(status) => {
                        assert_eq!(status, session.last_scan_outcome());
                        break;
                    }
                }
            }
            assert_eq!(scan.matches(), session.indexed_matches(), "{query:?}");
        }
    }
}
#[test]
fn bulk_diagnostics_match_incremental_and_flat_oracle() {
    let entries: Vec<_> = (0..10000)
        .map(|i| {
            RangeEntry::new(
                i,
                if i % 257 == 0 { 30000 } else { i + 1 + i % 521 },
                Decoration::default(),
            )
        })
        .collect();
    let set = RangeSet::from_sorted(entries.clone());
    let mut inc = RangeSet::empty();
    for add in entries.chunks(350) {
        inc = inc.update(0, 0, |_, _, _| true, add);
    }
    for a in [0, 1, 64, 77, 2010, 4000, 9972, 12000, 29999, 30000] {
        for b in [a, a + 17] {
            let flat: Vec<_> = entries
                .iter()
                .filter(|e| {
                    if a == b {
                        e.from <= a && e.to >= a
                    } else {
                        e.from < b && e.to > a
                    }
                })
                .map(|e| (e.from, e.to))
                .collect();
            for ranges in [&set, &inc] {
                let mut found = Vec::new();
                ranges.between(a, b, |x, y, _| found.push((x, y)));
                assert_eq!(found, flat);
                assert_eq!(ranges.iter_between(a, b).count(), flat.len());
            }
        }
    }
    let stats = allocation_counter::measure(|| {
        assert_eq!(set.iter_between(29000, 29999).count(), 39);
    });
    assert_eq!(stats.bytes_total, 0);
}
#[test]
fn channel_generation_and_removing_a_metric_span_invalidate_geometry() {
    let mut c = DecorationChannel::default();
    let paint = Decoration::syntax(Rgba8::new([1, 2, 3, 4]));
    let mut bold = paint.clone();
    bold.metrics = Some(MetricStyle::default());
    let marks = RangeSet::from_sorted([RangeEntry::new(3, 7, paint)]);
    assert!(!c.publish(1, marks.clone()).unwrap().affects_metrics);
    let b = c
        .publish(2, RangeSet::from_sorted([RangeEntry::new(1, 4, bold)]))
        .unwrap();
    assert_eq!(b.touched_bytes, Some(DocByte(1)..DocByte(7)));
    assert!(b.affects_metrics);
    assert!(c.publish(1, RangeSet::empty()).is_none());
    assert!(c.publish(3, marks).unwrap().affects_metrics);
}
#[test]
fn stale_wrong_snapshot_cannot_rebase_even_when_lengths_match() {
    let (mut s, d, _) = setup("abc");
    let foreign = syntax(&Rope::from_text("xyz"), &RustGrammar, StepBudget::UNLIMITED);
    edit(&mut s, d, None, TextEdit::insert(0, "x"));
    assert_eq!(
        s.apply_syntax_result(d, 0, foreign),
        AsyncApplyOutcome::InvalidRevision
    );
}
#[test]
fn regex_replaces_exact_scalar_but_cursor_occurrences_respect_clusters() {
    let mut doc = EditorDocument::from_text("e\u{301} e");
    let hit = SearchMatch::new(1, 3);
    let set = SelectionSet::single(SelectionRange::new(4, 5));
    assert_eq!(set.select_all_occurrences(doc.rope()), set);
    let edit = hit.build_replace(doc.rope(), "!").unwrap();
    doc.apply_edit(edit, 0).unwrap();
    assert_eq!(doc.rope(), "e! e");
}
#[test]
fn paint_change_with_unchanged_bold_span_does_not_require_shaping() {
    let mut channel = DecorationChannel::default();
    let make = |color| {
        let mut span = Decoration::syntax(Rgba8::new([color; 4]));
        span.metrics = Some(MetricStyle::default());
        RangeSet::from_sorted([RangeEntry::new(0, 12, span)])
    };
    assert!(channel.publish(1, make(0)).unwrap().affects_metrics);
    let changed = channel.publish(2, make(1)).unwrap();
    assert!(!changed.affects_metrics);
    assert_eq!(changed.touched_bytes, Some(DocByte(0)..DocByte(12)));
    assert_eq!(
        channel.publish(3, make(1)),
        Some(DecorationChangeSummary::default())
    );
}

#[test]
fn sparse_spanning_ends_and_points_match_sorted_flat_queries() {
    let mut seed = 42u64;
    let entries: Vec<_> = (0..20000)
        .map(|i| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if i % 19 == 0 {
                RangeEntry::point(i, Decoration::inlay("", Rgba8::default(), Rgba8::default()))
            } else {
                RangeEntry::new(
                    i,
                    i + 1 + ((seed >> 32) as usize % 20000),
                    Decoration::default(),
                )
            }
        })
        .collect();
    let set = RangeSet::from_sorted(entries.clone());
    for from in (0..40000).step_by(233) {
        let to = from + from % 31;
        let flat = entries
            .iter()
            .filter(|e| {
                if e.from == e.to {
                    from <= e.from && e.from <= to
                } else if from == to {
                    e.from <= from && from <= e.to
                } else {
                    e.from < to && from < e.to
                }
            })
            .map(|e| (e.from, e.to));
        assert!(
            set.iter_between(from, to).map(|(a, b, _)| (a, b)).eq(flat),
            "{from}..{to}"
        );
    }
}

#[test]
fn point_validity_and_mapping_are_chunk_independent() {
    let point = Decoration::inlay("x", Rgba8::default(), Rgba8::default());
    let invalid = RangeEntry::new(1, 3, point.clone());
    let mut builder = RangeSetBuilder::new();
    builder.add(1, 3, point.clone());
    assert!(builder.build().is_empty());
    let entries = [invalid, RangeEntry::point(3, point)];
    let desc = ChangeDesc::from_edits(8, [ChangeSpec::insert(0, 2)]).unwrap();
    for n in [0, 1, 63, 127, 128, 255] {
        let prefix = vec![RangeEntry::new(0, 1, Decoration::default()); n];
        let bulk = RangeSet::from_sorted(prefix.iter().chain(&entries).cloned());
        let inc = RangeSet::from_sorted(prefix).update(0, 0, |_, _, _| true, &entries);
        for set in [bulk, inc] {
            assert_eq!(set.len(), n + 1);
            let mapped = set.map(&desc);
            assert_eq!(
                mapped
                    .iter()
                    .filter(|(_, _, v)| v.is_point())
                    .map(|(a, b, _)| (a, b))
                    .collect::<Vec<_>>(),
                [(5, 5)]
            );
        }
    }
}
#[test]
fn syntax_expansion_respects_line_start_and_whole_graphemes() {
    for p in [
        &PlainTextGrammar as &dyn SyntaxProvider,
        &RustGrammar,
        &FretGrammar,
    ] {
        assert_eq!(
            p.expand_selection(&Rope::from_text("x\nfoo other"), 2..2),
            2..5
        );
        assert_eq!(
            p.expand_selection(&Rope::from_text("e\u{301} x"), 0..0),
            0..3
        );
    }
}
#[test]
fn bounded_syntax_slices_cover_mismatches_large_tokens_and_fold_drain() {
    for source in [
        format!("{}{}", "[".repeat(32768), "}".repeat(32768)),
        "{\n}\n".repeat(2048),
        format!("/*{}*/\nfn f() {{\n}}", "x".repeat(200 * 1024)),
    ] {
        let rope = Rope::from_text(&source);
        let mut stepper = SyntaxStepper::new(&rope, &RustGrammar);
        let mut calls = 0;
        let mut bytes = 0;
        let result = loop {
            let r = stepper.step(StepBudget::new(1, 64, 64));
            let work = stepper.last_work();
            calls += 1;
            assert!(work.max_lines <= 1 && work.max_bytes <= 64 && work.max_steps <= 64);
            bytes += work.max_bytes;
            assert!(calls <= source.len());
            if let StepResult::Done(output) = r {
                break output;
            }
        };
        assert_eq!(bytes, source.len());
        assert!(calls >= source.len() / 64);
        assert_eq!(result, syntax(&rope, &RustGrammar, StepBudget::UNLIMITED));
        if source.starts_with('[') {
            assert!(result.folds().is_empty());
            assert_eq!(result.spans().len(), 65536);
        }
        if source.starts_with('{') {
            assert_eq!(result.folds().len(), 2048);
            assert!(calls > rope.line_count());
        }
    }
}
#[derive(Debug)]
struct Sections;
#[derive(Default)]
struct SectionFolds {
    start: Option<usize>,
    output: FoldOutput,
}
impl FoldScanner for SectionFolds {
    fn begin(&mut self, line: usize, _: u64, header: &str, _: Option<&str>, _: bool) {
        if header.starts_with("section") {
            self.start = Some(line);
        }
        if header == "end"
            && let Some(start) = self.start.take()
        {
            self.output
                .push(StructuralFold::new(start, line, FoldKind::Function));
        }
    }
    fn token(&mut self, _: usize, _: HighlightSpan, _: char) {}
    fn end(&mut self, _: usize, _: u64) {}
    fn finish(self: Box<Self>) -> FoldOutput {
        self.output
    }
}
impl SyntaxProvider for Sections {
    fn id(&self) -> &'static str {
        "sections"
    }
    fn name(&self) -> &'static str {
        "Sections"
    }
    fn tokenize_line(&self, _: &str, state: u64, _: &mut dyn FnMut(HighlightSpan)) -> u64 {
        state
    }
    fn fold_scanner(&self) -> Box<dyn FoldScanner> {
        Box::<SectionFolds>::default()
    }
}
#[test]
fn custom_provider_owns_direct_and_resumed_folds() {
    let rope = Rope::from_text("section example\n  {\n  }\nend");
    let folds = Sections.extract_structural_folds_with_state(&rope, 0..4, 0);
    assert_eq!(folds, [StructuralFold::new(0, 3, FoldKind::Function)]);
    for budget in [
        StepBudget::UNLIMITED,
        StepBudget::new(1, 1, 1),
        StepBudget::new(2, 7, 3),
    ] {
        assert_eq!(syntax(&rope, &Sections, budget).folds(), folds);
    }
}

#[test]
fn sliced_tokens_match_flat_lexers_at_unicode_and_long_token_seams() {
    let long = "abc".repeat(1200);
    let source = format!(
        "  fn on_猫() {{\r\n/*{long}\n*/\tlet q = r###\"{long}\"###;\nlet {long} = 42px;\n@when $foo[\"{long}\"] .x\n\"key\" : \"é\",\n}}\n"
    );
    let rope = Rope::from_text(&source);
    for provider in [
        &RustGrammar as &dyn SyntaxProvider,
        &JsonGrammar,
        &FretGrammar,
        &WgslGrammar,
        &PlainTextGrammar,
    ] {
        let mut expected = Vec::new();
        let mut state = 0;
        for line in 0..rope.line_count() {
            let base = rope.line_start_byte(line).unwrap();
            state = provider.tokenize_line(&rope.line_text(line).unwrap(), state, &mut |mut s| {
                s.start += base;
                s.end += base;
                expected.push(s);
            });
        }
        let pass = syntax(&rope, provider, StepBudget::new(1, 3, 7));
        assert_eq!(pass.spans(), expected, "{}", provider.id());
    }
}

#[test]
fn document_spans_snap_and_restore_outer_styles_and_validate_folds() {
    use HighlightTokenKind::*;
    let mut rope = Rope::from_text("a😸b\nc\nd");
    let outer = HighlightSpan::new(0, usize::MAX, String);
    let inner = HighlightSpan::new(2, 4, Directive);
    let fold = StructuralFold::new(0, 2, FoldKind::Function);
    let mut pass = SyntaxPassResult::from_document_spans(
        rope.clone(),
        "custom",
        [
            inner,
            outer,
            HighlightSpan::new(1, 5, Number),
            HighlightSpan::new(6, 6, Number),
            HighlightSpan::new(42, 100, Number),
            HighlightSpan::new(5, 4, Number),
        ],
        vec![
            fold,
            fold,
            StructuralFold::new(1, 1, FoldKind::Array),
            StructuralFold::new(0, 3, FoldKind::Block),
        ],
    );
    assert_eq!(
        pass.spans(),
        &[
            HighlightSpan::new(0, 1, String),
            HighlightSpan::new(1, 5, Directive),
            HighlightSpan::new(5, 10, String),
        ]
    );
    assert_eq!(pass.folds(), &[fold]);
    let changes = ChangeSet::from_edits(rope.len_bytes(), [TextEdit::insert(0, "\n")]).unwrap();
    rope.apply_change_set(&changes).unwrap();
    pass.map(&rope, changes.desc());
    assert_eq!(pass.spans()[1].range(), 2..6);
    assert_eq!(pass.folds()[0].range, FoldRange::new(1, 3));
}

#[test]
fn document_folds_keep_the_widest_header_and_break_semantic_ties() {
    let winner = StructuralFold::new(0, 3, FoldKind::Function);
    let mut folds = [
        winner,
        StructuralFold::new(0, 3, FoldKind::Block),
        StructuralFold::new(0, 2, FoldKind::Array),
    ];
    for _ in 0..2 {
        let pass = SyntaxPassResult::from_document_spans(
            Rope::from_text("{{\na\n}\n}"),
            "custom",
            [],
            folds.to_vec(),
        );
        assert_eq!(pass.folds(), &[winner]);
        folds.reverse();
    }
}
