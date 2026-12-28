use fret_editor_core::{
    EditorDocument, LinearRegex, RegexOptions, RegexScratch, ReplaceError, Rope, ScanOutcome,
    SearchMatch, SearchOptions, SearchQuery, SearchSession,
};

fn session(pattern: &str) -> SearchSession {
    let mut search = SearchSession::new();
    search
        .set_query(SearchQuery::regex(pattern, SearchOptions::new(true, false)))
        .unwrap();
    search
}

fn index(search: &mut SearchSession, rope: &Rope, lines: usize) {
    for _ in 0..rope.line_count() {
        if search.scan_document_incremental(rope, 0, lines) {
            return;
        }
    }
    panic!("incremental index did not terminate");
}

#[test]
fn giant_graphemes_do_not_stall_either_scanner() {
    for (marks, tail) in [(14_336, 4096), (18_000, 0), (18_432, 0)] {
        let text = format!("a{}{}", "\u{301}".repeat(marks), "x".repeat(tail));
        for query in [
            SearchQuery::regex(r"\n", SearchOptions::default()),
            SearchQuery::literal("\n", SearchOptions::default()),
        ] {
            let mut search = SearchSession::new();
            search.set_query(query).unwrap();
            let mut doc = EditorDocument::from_text(&text);
            assert_eq!(search.find_next(doc.rope(), 0), None);
            assert_eq!(search.find_prev(doc.rope(), text.len()), None);
            assert_eq!(search.replace_all(&mut doc, "!", 1).unwrap(), 0);
            let rope = Rope::from_text(&format!("{text}\n"));
            assert_eq!(
                search.find_next(&rope, 0).unwrap().range(),
                text.len()..text.len() + 1
            );
        }
    }
}

#[test]
fn empty_matches_stop_at_eof_and_skip_crlf_interiors() {
    for (text, pattern, expected) in [
        ("", "^", vec![(0, 0)]),
        ("", "$", vec![(0, 0)]),
        ("", "a*", vec![(0, 0)]),
        ("", r"\b", vec![]),
        ("a", "^", vec![(0, 0)]),
        ("a", "$", vec![(1, 1)]),
        ("a", "a*", vec![(0, 1), (1, 1)]),
        ("a", r"\b", vec![(0, 0), (1, 1)]),
        ("\r\n", "^", vec![(0, 0), (2, 2)]),
        ("\r\n", "$", vec![(0, 0), (2, 2)]),
        ("\r\n", "a*", vec![(0, 0), (2, 2)]),
        ("\r\n", r"\b", vec![]),
        ("\r\n", r"\B", vec![(0, 0), (2, 2)]),
        ("e\u{301}", "a*", vec![(0, 0), (1, 1), (3, 3)]),
    ] {
        let rope = Rope::from_text(text);
        let mut search = session(pattern);
        search.sync_window(&rope, 0, 0..rope.line_count());
        assert!(search.last_scan_outcome().is_complete());
        index(&mut search, &rope, 1);
        assert_eq!(search.indexed_matches(), search.window_matches());
        assert_eq!(
            search
                .indexed_matches()
                .iter()
                .map(|m| (m.start, m.end))
                .collect::<Vec<_>>(),
            expected,
            "{text:?} {pattern}"
        );
        let mut doc = EditorDocument::from_text(text);
        assert_eq!(
            search.replace_all(&mut doc, "X", 1).unwrap(),
            expected.len()
        );
        assert!(search.last_scan_outcome().is_complete());
    }
}

#[test]
fn greedy_match_remains_pending_across_line_budgets() {
    let mut doc = EditorDocument::from_text(&"\n".repeat(32_769));
    let mut search = session(r"\n+");
    assert!(!search.scan_document_incremental(doc.rope(), 0, 1));
    assert!(search.indexed_matches().is_empty());
    search.sync_window(doc.rope(), 0, 0..doc.rope().line_count());
    assert_eq!(search.window_matches(), &[SearchMatch::new(0, 32_769)]);
    index(&mut search, doc.rope(), 127);
    assert_eq!(search.indexed_matches(), search.window_matches());
    assert_eq!(search.replace_all(&mut doc, "X", 1).unwrap(), 1);
    assert_eq!(doc.rope(), "X");
    assert!(doc.undo().unwrap());
    assert_eq!(doc.rope().len_bytes(), 32_769);
}

#[test]
fn long_multiline_capture_has_one_absolute_range_on_every_path() {
    let prefix = "x".repeat(27_000);
    let body = "a".repeat(6_000);
    let text = format!("{prefix}A{body}\nB");
    for (pattern, replacement, result) in [
        (r"Aa*\nB", "X", "X".to_owned()),
        (r"A(a*)\nB", "<$1>", format!("<{body}>")),
    ] {
        let mut doc = EditorDocument::from_text(&text);
        let mut search = session(pattern);
        let hit = SearchMatch::new(prefix.len(), text.len());
        search.sync_window(doc.rope(), 0, 0..2);
        assert_eq!(search.window_matches(), &[hit]);
        assert!(!search.scan_document_incremental(doc.rope(), 0, 1));
        assert_eq!(search.find_next(doc.rope(), 28_000), Some(hit));
        assert_eq!(search.find_prev(doc.rope(), text.len()), Some(hit));
        assert!(search.scan_document_incremental(doc.rope(), 0, 1));
        assert_eq!(search.indexed_matches(), &[hit]);
        assert!(search.replace_active(&mut doc, replacement, 1).unwrap());
        assert_eq!(doc.rope().to_string(), format!("{prefix}{result}"));
        assert!(doc.undo().unwrap());
        assert_eq!(search.replace_all(&mut doc, replacement, 2).unwrap(), 1);
        assert_eq!(doc.rope().to_string(), format!("{prefix}{result}"));
    }
}

#[test]
fn streaming_captures_and_navigation_match_contiguous_reference() {
    let text = format!(
        "{}{}{}",
        "z".repeat(1021),
        " foo42\r\n猫 foo\nabababa\naaa\n".repeat(160),
        "a".repeat(2027)
    );
    let rope = Rope::from_text(&text);
    assert!(rope.chunks().count() > 4);
    for pattern in [
        r"(foo)(\d*)\r?\n",
        r"(a.+?a|aba)",
        r"^|$|\b",
        r"\Baa",
        r"(a.*z|a)",
        r"(aaa|aa)+",
        r"\s*?猫\s+",
        r"\r\n|\n+",
    ] {
        let mut search = session(pattern);
        let re = search.compiled_regex().unwrap();
        let reference = re.find_all(&text);
        let mut actual = Vec::new();
        assert_eq!(
            re.scan_rope(
                &rope,
                0..text.len(),
                &mut RegexScratch::new(),
                2_000_000,
                |c| {
                    actual.push(c);
                    true
                }
            ),
            ScanOutcome::Complete
        );
        assert_eq!(actual, reference, "{pattern}");
        index(&mut search, &rope, 3);
        let expected = reference
            .iter()
            .map(|c| SearchMatch::from(c.full_match()))
            .collect::<Vec<_>>();
        assert_eq!(search.indexed_matches(), expected, "{pattern}");
        for from in [0, 1024, 2049, text.len() - 9, text.len()] {
            search.set_active_match(None);
            assert_eq!(
                search.find_next(&rope, from).as_ref(),
                expected
                    .iter()
                    .find(|m| m.start >= from)
                    .or(expected.first())
            );
            search.set_active_match(None);
            assert_eq!(
                search.find_prev(&rope, from).as_ref(),
                expected
                    .iter()
                    .rev()
                    .find(|m| m.end <= from)
                    .or(expected.last())
            );
        }
    }
}

#[test]
fn incomplete_scans_never_publish_a_tentative_match_or_commit_a_prefix() {
    let text = format!("x{}", "a".repeat(3000));
    let mut doc = EditorDocument::from_text(&text);
    let mut search = session("x|a+");
    search.set_step_budget(128);
    search.sync_window(doc.rope(), 0, 0..1);
    assert_eq!(search.window_matches(), &[SearchMatch::new(0, 1)]);
    assert_eq!(search.last_scan_outcome(), ScanOutcome::BudgetExceeded);
    let revision = doc.revision();
    assert!(matches!(
        search.replace_all(&mut doc, "!", 10),
        Err(ReplaceError::Incomplete(ScanOutcome::BudgetExceeded))
    ));
    assert_eq!(doc.revision(), revision);
    assert_eq!(doc.rope(), text.as_str());
    assert!(!doc.undo().unwrap());
    let re = LinearRegex::compile("a+", RegexOptions::default()).unwrap();
    let mut scratch = RegexScratch::new();
    assert_eq!(
        re.find_all_bounded_with_scratch(&text, &mut scratch, 128, |_| panic!("tentative match")),
        ScanOutcome::BudgetExceeded
    );
    assert_eq!(
        re.find_all_with_scratch("aa", &mut scratch, |_| false),
        ScanOutcome::Stopped
    );
    assert_eq!(
        re.scan_rope(doc.rope(), 0..usize::MAX, &mut scratch, 1, |_| true),
        ScanOutcome::Cancelled
    );
}

#[test]
fn window_and_index_keys_include_snapshot_generation_and_cap() {
    let a = Rope::from_text("a.a.a");
    let mut b = Rope::from_text(".a.a.");
    assert!(!a.ptr_eq(&b));
    assert!(a.ptr_eq(&a.clone()));
    assert!(!a.ptr_eq(&Rope::from_text("a.a.a")));
    let mut search = session("a");
    for (rope, cap, expected) in [
        (&a, 8, vec![0, 2, 4]),
        (&b, 8, vec![1, 3]),
        (&b, 1, vec![1]),
        (&b, 0, vec![]),
    ] {
        search.sync_line_ranges(rope, 0, std::slice::from_ref(&(0..1)), cap);
        search.set_max_indexed_matches(cap);
        index(&mut search, rope, 1);
        assert_eq!(search.window_matches(), search.indexed_matches());
        assert_eq!(
            search
                .window_matches()
                .iter()
                .map(|m| m.start)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(search.is_scan_truncated(), cap < 2);
        assert_eq!(search.is_window_truncated(), cap < 2);
        search.find_next(rope, 0);
        search.sync_line_ranges(rope, 0, std::slice::from_ref(&(0..1)), cap);
        assert_eq!(search.last_scan_outcome().is_complete(), cap >= 2);
    }
    let old = b.clone();
    b.replace_range(0..1, "a").unwrap();
    assert!(!old.ptr_eq(&b));
    search
        .set_query(SearchQuery::literal(".", SearchOptions::default()))
        .unwrap();
    search.sync_window(&b, 0, 0..1);
    assert_eq!(search.window_matches()[0].start, 2);
}

#[test]
fn warmed_streaming_window_reuses_all_scratch() {
    let rope = Rope::from_text(&"aa aa\n".repeat(128));
    let mut search = session(r"(a+)\s+");
    search.prewarm(512, 512);
    search.sync_window(&rope, 1, 0..64);
    let alloc = allocation_counter::measure(|| {
        for start in 1..64 {
            search.sync_window(&rope, 1, start..start + 64);
        }
    });
    assert_eq!(alloc.bytes_total, 0);
}

#[test]
fn assertions_see_document_neighbors_outside_the_scan_range() {
    let text = format!("{}猫foo犬\r\nfoo", "x".repeat(1021));
    let rope = Rope::from_text(&text);
    let mut scratch = RegexScratch::new();
    for (pattern, whole, count) in [
        ("^foo", false, 0),
        ("foo$", false, 0),
        (r"\bfoo\b", false, 1),
        (r"\Bfoo", false, 0),
        ("foo", true, 0),
    ] {
        let re = LinearRegex::compile(pattern, RegexOptions::new(true, whole)).unwrap();
        let mut found = 0;
        let outcome = re.scan_rope(&rope, 1024..1027, &mut scratch, 1000, |c| {
            assert_eq!(c.full_match(), 1024..1027);
            found += 1;
            true
        });
        assert!(outcome.is_complete());
        assert_eq!(found, count, "{pattern}");
    }
}

#[test]
fn step_budget_is_shared_across_disjoint_windows_and_index_resumptions() {
    let rope = Rope::from_text("aaa\naaa\naaa");
    let mut search = session("a");
    search.set_step_budget(40);
    search.sync_window(&rope, 0, 0..1);
    assert_eq!(search.last_scan_outcome(), ScanOutcome::Complete);
    search.sync_line_ranges(&rope, 0, &[0..1, 2..3], 100);
    assert_eq!(search.last_scan_outcome(), ScanOutcome::BudgetExceeded);
    index(&mut search, &rope, 1);
    assert!(search.is_scan_truncated());
    assert_eq!(search.last_scan_outcome(), ScanOutcome::BudgetExceeded);
    search.set_step_budget(1000);
    index(&mut search, &rope, 1);
    assert_eq!(search.indexed_matches().len(), 9);
    assert!(search.last_scan_outcome().is_complete());
}

#[test]
fn multiline_literal_preserves_kmp_state_while_other_scans_run() {
    let text = "一\n二\n三\n一\n二\n三";
    let rope = Rope::from_text(text);
    let mut search = SearchSession::new();
    search
        .set_query(SearchQuery::literal("一\n二\n三", SearchOptions::default()))
        .unwrap();
    for i in 0..rope.line_count() {
        assert_eq!(
            search.scan_document_incremental(&rope, 0, 1),
            i + 1 == rope.line_count()
        );
        search.sync_window(&rope, 0, i..i + 1);
        assert!(search.window_matches().is_empty());
        assert_eq!(search.find_next(&rope, 2).unwrap().range(), 12..23);
    }
    assert_eq!(
        search.indexed_matches(),
        &[SearchMatch::new(0, 11), SearchMatch::new(12, 23)]
    );
}

#[test]
fn nullable_repeat_priorities_and_captures_have_exact_results() {
    for pattern in [
        "(?:|a)*",
        "(a??)*",
        "(?:a|)*",
        "(a?)*?",
        "((a??)*)*",
        "(?:|a){0,3}",
        "(?:|a){0,}",
    ] {
        for (text, empty_result, greedy_result) in
            [("a", "!a!", "!!"), ("aa", "!a!a!", "!!"), ("", "!", "!")]
        {
            let mut search = session(pattern);
            let hits = search.compiled_regex().unwrap().find_all(text);
            let consumes = pattern == "(?:a|)*" && !text.is_empty();
            let expected = if consumes {
                vec![0..text.len(), text.len()..text.len()]
            } else {
                (0..=text.len()).map(|i| i..i).collect()
            };
            assert_eq!(
                hits.iter().map(|c| c.full_match()).collect::<Vec<_>>(),
                expected,
                "{pattern} {text}"
            );
            for c in hits {
                if pattern == "((a??)*)*" {
                    assert_eq!(c.get(1), Some(c.full_match()));
                    assert_eq!(c.get(2), Some(c.full_match()));
                }
                if pattern == "(a?)*?" {
                    assert_eq!(c.get(1), None);
                }
            }
            let mut doc = EditorDocument::from_text(text);
            assert_eq!(
                search.replace_all(&mut doc, "!", 1).unwrap(),
                expected.len()
            );
            assert_eq!(
                doc.rope(),
                if consumes {
                    greedy_result
                } else {
                    empty_result
                }
            );
        }
    }
}

#[test]
fn replacement_plan_limits_are_atomic_and_count_expanded_bytes() {
    for (query, template) in [
        (SearchQuery::literal("a", SearchOptions::default()), "abcd"),
        (
            SearchQuery::regex("a", SearchOptions::default()),
            "$0$0$0$0",
        ),
        (
            SearchQuery::regex("(a)", SearchOptions::default()),
            "$0$1$&${1}",
        ),
    ] {
        for (matches, bytes) in [(2, 12), (3, 11), (0, 0), (3, 12)] {
            let mut search = SearchSession::new();
            search.set_query(query.clone()).unwrap();
            search.set_replace_budget(matches, bytes);
            let mut doc = EditorDocument::from_text("aa");
            doc.insert_text("a", 0).unwrap();
            let history_bytes = doc.history().total_bytes();
            let snapshot = doc.rope().clone();
            let selection = doc.selection().clone();
            let revision = doc.revision();
            let result = search.replace_all(&mut doc, template, 1);
            if matches == 3 && bytes == 12 {
                assert_eq!(result.unwrap(), 3);
                assert_eq!(doc.rope().len_bytes(), 12);
                continue;
            }
            assert!(matches!(result, Err(ReplaceError::OutputBudgetExceeded)));
            assert!(doc.rope().ptr_eq(&snapshot));
            assert_eq!(doc.revision(), revision);
            assert_eq!(doc.selection(), &selection);
            assert_eq!(
                (
                    doc.history().undo_depth(),
                    doc.history().redo_depth(),
                    doc.history().total_bytes()
                ),
                (1, 0, history_bytes)
            );
            assert!(doc.undo().unwrap());
            assert_eq!(doc.rope(), "aa");
        }
    }
}

#[test]
fn multiline_windows_resolve_both_edges_before_and_after_indexing() {
    let rope = Rope::from_text("\n\n\n");
    let mut search = session(r"\n+");
    for indexed in [false, true] {
        if indexed {
            index(&mut search, &rope, 1);
        }
        for line in 0..3 {
            search.sync_window(&rope, 0, line..line + 1);
            assert_eq!(search.window_matches(), &[SearchMatch::new(0, 3)]);
        }
    }
}

#[test]
fn indexed_navigation_and_zero_width_replacement_advance() {
    let mut doc = EditorDocument::from_text("a\nb");
    let mut search = session("$");
    index(&mut search, doc.rope(), 1);
    for _ in 0..100 {
        assert_eq!(search.find_next(doc.rope(), 0).unwrap().start, 1);
        assert_eq!(search.last_scan_outcome(), ScanOutcome::Complete);
        assert_eq!(search.find_next(doc.rope(), 1).unwrap().start, 3);
        assert_eq!(search.find_prev(doc.rope(), 3).unwrap().start, 1);
    }
    assert!(search.replace_active(&mut doc, "!", 1).unwrap());
    assert_eq!(search.active_match().unwrap().range(), 4..4);
    assert!(search.replace_active(&mut doc, "!", 2).unwrap());
    assert_eq!(doc.rope(), "a!\nb!");
    let mut single = EditorDocument::from_text("one");
    search.find_next(single.rope(), 0).unwrap();
    assert!(search.replace_active(&mut single, "!", 3).unwrap());
    assert!(!search.replace_active(&mut single, "!", 4).unwrap());
    assert_eq!(single.rope(), "one!");
}

#[test]
fn switching_snapshots_invalidates_index_and_active_match_immediately() {
    let a = Rope::from_text("aa");
    let b = Rope::from_text("b");
    for (rope, revision) in [(&b, 0), (&a, 1)] {
        let mut search = session("a");
        index(&mut search, &a, 1);
        search.find_next(&a, 0).unwrap();
        search.sync_window(rope, revision, 0..1);
        assert!(!search.is_scan_complete());
        assert!(search.indexed_matches().is_empty());
        assert!(search.active_match().is_none());
    }
}

#[test]
fn whole_word_checks_the_adjacent_scalar_across_leaves() {
    let options = SearchOptions::new(true, true);
    for (prefix, found) in [("e\u{301}", true), ("a\u{200d}", true), ("猫", false)] {
        let rope = Rope::from_text(&format!("{}{prefix}foo", " ".repeat(1024 - prefix.len())));
        for query in [
            SearchQuery::literal("foo", options),
            SearchQuery::regex("foo", options),
        ] {
            let mut search = SearchSession::new();
            search.set_query(query).unwrap();
            assert_eq!(
                search.find_next(&rope, 0),
                found.then_some(SearchMatch::new(1024, 1027))
            );
        }
    }
}

#[test]
fn sparse_unicode_classes_charge_logarithmic_comparisons() {
    let chars = (0..2048)
        .map(|i| char::from_u32(0x4000 + i * 2).unwrap())
        .collect::<String>();
    for sensitive in [true, false] {
        let regex =
            LinearRegex::compile(&format!("[{chars}]"), RegexOptions::new(sensitive, false))
                .unwrap();
        let mut scratch = RegexScratch::new();
        let text = "a".repeat(64);
        let mut scan = |limit| {
            let outcome =
                regex.find_all_bounded_with_scratch(&text, &mut scratch, limit, |_| panic!());
            (outcome, scratch.last_step_count())
        };
        let (outcome, steps) = scan(4096);
        assert_eq!(outcome, ScanOutcome::Complete);
        assert!(steps > 64 * 11);
        assert_eq!(scan(steps), (outcome, steps));
        assert_eq!(scan(steps - 1).0, ScanOutcome::BudgetExceeded);
    }
}

#[test]
fn unicode_leaf_scroll_and_variable_read_ahead_reuse_prewarmed_buffers() {
    let text = (1..32)
        .map(|n| format!("猫{}{}\n", "猫".repeat(340), "a".repeat(n * 32)))
        .collect::<String>();
    let rope = Rope::from_text(&text);
    for query in [
        SearchQuery::literal("猫", SearchOptions::default()),
        SearchQuery::regex("a.*b|a", SearchOptions::default()),
    ] {
        let mut search = SearchSession::new();
        search.set_query(query).unwrap();
        search.prewarm(2048, 1024);
        search.sync_window(&rope, 0, 0..1);
        let allocation = allocation_counter::measure(|| {
            for line in 1..31 {
                search.sync_window(&rope, 0, line..line + 1);
                assert!(!search.window_matches().is_empty());
            }
        });
        assert_eq!(allocation.bytes_total, 0, "{:?}", search.query());
    }
}

#[test]
fn mandatory_nullable_loops_preserve_first_empty_capture_and_replacement() {
    for q in ["+", "+?", "{1,}", "{2,}", "{1,}?", "{2,}?"] {
        for atom in ["(?:|a)", "(|a)"] {
            let pattern = format!("{atom}{q}");
            let mut search = session(&pattern);
            let hits = search.compiled_regex().unwrap().find_all("aa");
            assert_eq!(
                hits.iter().map(|c| c.full_match()).collect::<Vec<_>>(),
                [0..0, 1..1, 2..2],
                "{pattern}"
            );
            let replacement = if atom == "(|a)" {
                for hit in hits {
                    assert_eq!(hit.get(1), Some(hit.full_match()));
                }
                "$1!"
            } else {
                "!"
            };
            let mut doc = EditorDocument::from_text("aa");
            assert_eq!(search.replace_all(&mut doc, replacement, 0).unwrap(), 3);
            assert_eq!(doc.rope(), "!a!a!");
        }
    }
}
#[test]
fn unicode_scalar_classes_and_literals_agree_without_truncation() {
    for (pattern, expected) in [
        ('S', "sS"),
        ('i', "iI"),
        ('İ', "İ"),
        ('σ', "σςΣ"),
        ('ς', "σςΣ"),
        ('Σ', "σςΣ"),
        ('ß', "ßẞ"),
    ] {
        for c in "ßẞsSiIİσςΣ".chars() {
            for (expr, negated) in [
                (format!("(?i){pattern}"), false),
                (format!("(?i)[{pattern}]"), false),
                (format!("(?i)[^{pattern}]"), true),
            ] {
                let re = LinearRegex::compile(&expr, RegexOptions::new(true, false)).unwrap();
                assert_eq!(
                    re.find_at(&c.to_string(), 0).is_some(),
                    expected.contains(c) != negated,
                    "{expr} on {c}"
                );
            }
        }
    }
}
#[test]
fn stepper_charges_rewinds_and_pauses_during_failure_commit() {
    use fret_editor_core::{SearchStepper, StepBudget, StepResult};
    let rope = Rope::from_text(&"a".repeat(4096));
    for budget in [
        StepBudget::new(1, 1, usize::MAX),
        StepBudget::new(1, usize::MAX, 7),
    ] {
        let mut scan = SearchStepper::new(
            &rope,
            SearchQuery::regex("a.*z|a", SearchOptions::default()),
        )
        .unwrap();
        let mut bytes = 0;
        let mut commits = 0;
        let mut calls = 0;
        loop {
            let result = scan.step(budget);
            let work = scan.last_work();
            assert!(
                work.max_steps <= budget.max_steps
                    && work.max_bytes <= budget.max_bytes
                    && work.max_lines <= 1
            );
            bytes += work.max_bytes;
            calls += 1;
            assert!(calls < 200_000);
            if work.max_bytes == 0 && scan.matches().is_empty() && bytes >= rope.len_bytes() {
                commits += 1;
            }
            if let StepResult::Done(outcome) = result {
                assert_eq!(outcome, ScanOutcome::Complete);
                break;
            }
        }
        assert!(bytes > rope.len_bytes() * 2);
        if budget.max_steps == 7 {
            assert!(commits > 500);
        }
        assert_eq!(scan.matches().len(), rope.len_bytes());
        for (i, m) in scan.matches().iter().enumerate() {
            assert_eq!(m.range(), i..i + 1);
        }
    }
}
#[test]
fn trailing_empty_line_is_separate_step_and_snapshot_switches_are_atomic() {
    use fret_editor_core::{SearchStepper, StepBudget, StepResult};
    for source in ["", "\n", "\r", "\r\n", "a\r\n\r\n"] {
        let rope = Rope::from_text(source);
        let mut oracle = session("^");
        let mut scan =
            SearchStepper::new(&rope, SearchQuery::regex("^", SearchOptions::default())).unwrap();
        for _ in 0..rope.line_count() {
            let done = oracle.scan_document_incremental(&rope, 0, 1);
            assert_eq!(
                matches!(
                    scan.step(StepBudget::new(1, usize::MAX, usize::MAX)),
                    StepResult::Done(ScanOutcome::Complete)
                ),
                done
            );
            assert_eq!(scan.matches(), oracle.indexed_matches());
        }
    }
    let a = Rope::from_text("aaa");
    let b = Rope::from_text("b");
    for index_first in [true, false] {
        let mut s = session("a");
        s.sync_window(&a, 0, 0..1);
        s.find_next(&a, 0).unwrap();
        assert!(!s.window_matches().is_empty());
        if index_first {
            index(&mut s, &b, 1);
        } else {
            assert_eq!(s.find_prev(&b, 1), None);
        }
        assert!(s.window_matches().is_empty());
        assert!(s.indexed_matches().is_empty());
        assert_eq!(s.active_match(), None);
    }
}

#[test]
fn literal_one_byte_steps_cross_giant_clusters_and_crlf() {
    use fret_editor_core::{SearchStepper, StepBudget, StepResult};
    let rope = Rope::from_text(&format!("a{}\r\n猫İ", "\u{301}".repeat(4096)));
    for needle in ["a", "\r\n猫", "i\u{307}"] {
        let query = SearchQuery::literal(needle, SearchOptions::default());
        let mut scan = SearchStepper::new(&rope, query.clone()).unwrap();
        let mut reference = SearchSession::new();
        reference.set_query(query).unwrap();
        index(&mut reference, &rope, 1);
        for i in 1..=rope.len_bytes() {
            let step = scan.step(StepBudget::new(1, 1, 1));
            let work = scan.last_work();
            assert_eq!((work.max_steps, work.max_bytes), (1, 1));
            assert_eq!(
                matches!(step, StepResult::Done(ScanOutcome::Complete)),
                i == rope.len_bytes()
            );
        }
        assert_eq!(scan.matches(), reference.indexed_matches());
    }
}
