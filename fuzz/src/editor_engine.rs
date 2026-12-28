use std::ops::Range;

use fret_editor::fret_editor_core::{
    ChangeSet, EditorDocument, HistoryGroupKind, LinearRegex, RegexCaptures, RegexOptions,
    RegexScratch, Rope, ScanOutcome, SearchOptions, SearchQuery, SearchSession, SelectionRange,
    SelectionSet, TextEdit,
};
use fret_editor::{
    ActivePreedit, EditorView, WindowedImeRequest, WindowedImeSnapshot, WindowedProjectionConfig,
};
use fret_render::Rect;

use crate::MAX_INPUT_BYTES;

/// Summary returned by [`editor_engine`] for deterministic corpus tests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct EditorEngineReport {
    /// Number of document edits applied and checked against the flat `String` oracle.
    pub edits_applied: usize,
    /// Number of `undo()` steps verified against the reference stack.
    pub undos: usize,
    /// Number of `redo()` steps verified against the reference stack.
    pub redos: usize,
    /// Number of streaming regex parity checks executed.
    pub regex_scans: usize,
    /// Number of literal search parity checks executed (including `whole_word`).
    pub literal_scans: usize,
    /// Number of `whole_word` literal-vs-regex consistency checks executed.
    pub whole_word_checks: usize,
    /// Number of windowed IME preedit projection checks executed.
    pub preedit_projections: usize,
    /// Number of projections that exercised tight-budget window/preedit clipping.
    pub clipped_projections: usize,
    /// Number of `replace_all` full-output oracle checks executed.
    pub replace_alls: usize,
    /// Number of `replace_all` runs that mutated at least one match.
    pub non_empty_replaces: usize,
    /// Number of budget-exceeded `replace_all` rejections verified to leave state intact.
    pub budget_rejections: usize,
    /// Maximum number of `Rope` leaf chunks observed during the run.
    pub max_leaf_count: usize,
}

const FRAGMENTS: &[&str] = &[
    "a",
    "foo42",
    "\n",
    "\r\n",
    "\r",
    "e\u{0301}",
    "猫",
    "👨‍👩‍👧‍👦",
    "مرحبا",
    "   \t",
    "alpha\nbeta\r\ngamma",
    "a\u{0301}\u{0301}\u{0301}",
    "🐈",
    "e\u{0301}foo",
];

const PATTERNS: &[&str] = &[
    r"\n+",
    r"\r\n|\n+",
    r"(foo)(\d*)\r?\n?",
    r"(a.+?a|aba)",
    r"^|$|\b",
    r"\B\w+",
    r"a*",
    r"(a.*b|a)",
    r"猫+",
    r"[a-z]+\r?\n[a-z]+",
    r"(?:|a)*",
    r"(a??)*",
];

const PROJECTION_BUDGETS: &[usize] = &[0, 1, 2, 3, 64, 256, 16_384];

fn is_unicode_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn clamp_cursor_boundary(rope: &Rope, raw: usize) -> usize {
    let len = rope.len_bytes();
    let mut pos = rope.snap_boundary_floor(raw.min(len));
    if pos > 0 && !rope.is_valid_cursor_boundary(pos) {
        pos = rope.snap_boundary_floor(pos - 1);
    }
    pos
}

fn build_multi_leaf_seed_text() -> String {
    let mut out = String::with_capacity(2_600);
    for i in 0..40 {
        out.push_str("alpha\r\nbeta ");
        out.push_str("foo42 e\u{0301}foo 猫 👨‍👩‍👧‍👦 مرحبا ");
        if i % 3 == 0 {
            out.push_str("ababa\n\n");
        } else {
            out.push_str("gamma\r\n");
        }
    }
    out
}

fn verify_rope_invariants(rope: &Rope, reference: &str) {
    assert_eq!(rope.len_bytes(), reference.len());
    assert_eq!(rope.to_string(), reference);
    assert_eq!(rope.len_utf16(), reference.encode_utf16().count());

    // Physical CRLF seam invariant: no adjacent chunks split `\r` | `\n`.
    let mut prev_ended_with_cr = false;
    for chunk in rope.chunks() {
        assert!(!(prev_ended_with_cr && chunk.starts_with('\n')));
        prev_ended_with_cr = chunk.ends_with('\r');
    }

    // Spot-check UTF-8 <-> UTF-16 round-trip across boundaries (sampled on huge docs, full on small).
    let step = (reference.len() / 64).max(1);
    let mut utf16 = 0usize;
    let mut next_check = 0usize;
    for (idx, ch) in reference.char_indices() {
        if idx >= next_check && rope.is_valid_cursor_boundary(idx) {
            assert_eq!(rope.byte_to_utf16(idx).unwrap(), utf16);
            assert_eq!(rope.utf16_to_byte(utf16).unwrap(), idx);
            next_check = idx.saturating_add(step);
        }
        utf16 += ch.len_utf16();
    }
    assert_eq!(rope.byte_to_utf16(reference.len()).unwrap(), utf16);
    assert_eq!(rope.utf16_to_byte(utf16).unwrap(), reference.len());
}

fn reference_literal_matches(haystack: &str, needle: &str, whole_word: bool) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos <= haystack.len() {
        let Some(rel) = haystack[pos..].find(needle) else {
            break;
        };
        let start = pos + rel;
        let end = start + needle.len();
        let prev_ok = !whole_word
            || haystack[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !is_unicode_word_char(c));
        let next_ok = !whole_word
            || haystack[end..]
                .chars()
                .next()
                .is_none_or(|c| !is_unicode_word_char(c));
        // Skip matches starting or ending inside CRLF.
        let crlf_start = start > 0
            && haystack.as_bytes()[start - 1] == b'\r'
            && haystack.as_bytes().get(start) == Some(&b'\n');
        let crlf_end = end > 0
            && haystack.as_bytes()[end - 1] == b'\r'
            && haystack.as_bytes().get(end) == Some(&b'\n');
        if prev_ok && next_ok && !crlf_start && !crlf_end {
            out.push(start..end);
            pos = end;
        } else {
            pos = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

fn verify_independent_regex_expectations() {
    // Independent hand-written leftmost-first expectations (immune to shared-VM bugs).
    for pattern in [r"(?:|a)*", r"(a??)*"] {
        let re = LinearRegex::compile(pattern, RegexOptions::new(true, false)).unwrap();
        let rope = Rope::from_text("a");
        let mut ranges = Vec::new();
        assert_eq!(
            re.scan_rope(&rope, 0..1, &mut RegexScratch::new(), 10_000, |caps| {
                ranges.push(caps.full_match());
                true
            }),
            ScanOutcome::Complete
        );
        assert_eq!(ranges, vec![0..0, 1..1], "leftmost-first for {pattern}");
    }

    // Cross-leaf whole_word parity between literal and regex on combining marks.
    let combining = format!("{}e\u{0301}foo foo", "x".repeat(1_020));
    let rope = Rope::from_text(&combining);
    assert!(rope.chunks().count() >= 2);
    let mut lit = SearchSession::new();
    lit.set_query(SearchQuery::literal("foo", SearchOptions::new(true, true)))
        .unwrap();
    lit.sync_window(&rope, 1, 0..rope.line_count());
    let mut reg = SearchSession::new();
    reg.set_query(SearchQuery::regex("foo", SearchOptions::new(true, true)))
        .unwrap();
    reg.sync_window(&rope, 1, 0..rope.line_count());
    let expected = reference_literal_matches(&combining, "foo", true);
    let lit_ranges: Vec<_> = lit.window_matches().iter().map(|m| m.range()).collect();
    let reg_ranges: Vec<_> = reg.window_matches().iter().map(|m| m.range()).collect();
    assert_eq!(lit_ranges, expected);
    assert_eq!(reg_ranges, expected);
    assert_eq!(expected.len(), 2);
}

fn verify_streaming_regex_parity(
    rope: &Rope,
    reference: &str,
    pattern: &str,
    case_sensitive: bool,
    whole_word: bool,
) {
    let opts = RegexOptions::new(case_sensitive, whole_word);
    let re = LinearRegex::compile(pattern, opts).expect("fixed pattern compiles");
    let ref_matches = re.find_all(reference);

    let mut scratch = RegexScratch::new();
    let mut streamed = Vec::new();
    let outcome = re.scan_rope(rope, 0..rope.len_bytes(), &mut scratch, 1_000_000, |caps| {
        streamed.push(caps.clone());
        true
    });
    assert_eq!(outcome, ScanOutcome::Complete);
    assert_eq!(
        streamed,
        ref_matches,
        "streaming regex captures mismatch for pattern {pattern:?} on len {}",
        reference.len()
    );
    let ref_ranges: Vec<_> = ref_matches.iter().map(RegexCaptures::full_match).collect();

    let mut search = SearchSession::new();
    search
        .set_query(SearchQuery::regex(
            pattern,
            SearchOptions::new(case_sensitive, whole_word),
        ))
        .unwrap();
    search.sync_window(rope, 1, 0..rope.line_count());
    assert!(search.last_scan_outcome().is_complete());
    for _ in 0..=rope.line_count() {
        if search.scan_document_incremental(rope, 1, 2) {
            break;
        }
        // Interleave find_next mid-index to verify independent scratch isolation.
        let _ = search.find_next(rope, 0);
    }
    assert!(search.last_scan_outcome().is_complete());
    let indexed: Vec<_> = search.indexed_matches().iter().map(|m| m.range()).collect();
    assert_eq!(indexed, ref_ranges);
    let windowed: Vec<_> = search.window_matches().iter().map(|m| m.range()).collect();
    assert_eq!(windowed, ref_ranges);
    search.set_active_match(None);
    if let Some(first) = ref_ranges.first() {
        assert_eq!(
            search.find_next(rope, 0).map(|m| m.range()),
            Some(first.clone())
        );
        if first.is_empty() && first.start == 0 && ref_ranges.len() >= 2 {
            assert_eq!(
                search.find_next(rope, 0).map(|m| m.range()),
                Some(ref_ranges[1].clone())
            );
        }
    } else {
        assert_eq!(search.find_next(rope, 0), None);
    }
    search.set_active_match(None);
    if let Some(last) = ref_ranges.last() {
        assert_eq!(
            search.find_prev(rope, rope.len_bytes()).map(|m| m.range()),
            Some(last.clone())
        );
    } else {
        assert_eq!(search.find_prev(rope, rope.len_bytes()), None);
    }
}

fn verify_preedit_projection(
    rope: &Rope,
    reference: &str,
    a: usize,
    b: usize,
    preedit_text: &str,
    explicit_empty: bool,
    budget: usize,
) -> bool {
    let start = clamp_cursor_boundary(rope, a.min(b));
    let end = clamp_cursor_boundary(rope, a.max(b)).max(start);
    let replace = if explicit_empty {
        start..start
    } else {
        start..end
    };
    let preedit = ActivePreedit::new(start, preedit_text.to_owned(), 0..preedit_text.len())
        .with_replace_range(replace.clone());
    let config = WindowedProjectionConfig::default().with(|c| c.max_window_bytes = budget);
    let snap = WindowedImeSnapshot::project(
        WindowedImeRequest::new(rope, 7, SelectionRange::new(start, end))
            .with_visible_bytes(0..rope.len_bytes())
            .with_caret_rect(Rect::new(0.0, 0.0, 2.0, 16.0))
            .with_preedit(Some(&preedit), None)
            .with_config(config),
    );
    assert!(snap.window_text().len() <= budget);

    let clipped = snap.window_text().len()
        < reference
            .len()
            .saturating_sub(replace.len())
            .saturating_add(preedit_text.len());
    if reference.len() + preedit_text.len() <= budget {
        let g_start = fret_core::text::grapheme_floor(reference, replace.start);
        let g_end = if replace.is_empty() {
            g_start
        } else {
            fret_core::text::grapheme_ceil(reference, replace.end).max(g_start)
        };
        let mut expected = String::with_capacity(reference.len() + preedit_text.len());
        expected.push_str(&reference[..g_start]);
        expected.push_str(preedit_text);
        expected.push_str(&reference[g_end..]);
        assert_eq!(
            snap.window_text(),
            expected,
            "preedit splice mismatch for range {:?} (grapheme {g_start}..{g_end}), preedit {preedit_text:?}",
            replace
        );
        if !preedit_text.is_empty() {
            let marked = snap
                .marked_range_utf16()
                .expect("nonempty preedit emits marked UTF-16 range");
            let u16_start = reference[..g_start].encode_utf16().count();
            let u16_end = u16_start + preedit_text.encode_utf16().count();
            assert_eq!(marked.start, u16_start);
            assert_eq!(marked.end, u16_end);
        }
    }
    clipped
}

/// Runs a bounded stateful differential oracle across multi-leaf `Rope`, `ChangeSet`,
/// `UndoHistory`, streaming `LinearRegex` / `SearchSession`, and `WindowedImeSnapshot`
/// preedit replacement and clipping.
#[must_use]
pub fn editor_engine(input: &[u8]) -> Option<EditorEngineReport> {
    if input.is_empty() || input.len() > MAX_INPUT_BYTES {
        return None;
    }

    verify_independent_regex_expectations();

    let mut report = EditorEngineReport::default();
    let initial = build_multi_leaf_seed_text();
    let mut doc = EditorView::from_text(&initial);
    let mut reference = initial;
    let mut undo_stack: Vec<String> = Vec::new();
    let mut redo_stack: Vec<String> = Vec::new();
    report.max_leaf_count = doc.rope().chunks().count();
    assert!(
        report.max_leaf_count >= 3,
        "initial fuzz document must span multiple Rope leaves"
    );

    let mut idx = 0usize;
    let mut steps = 0usize;
    while idx < input.len() && steps < 48 {
        let op = input[idx];
        idx += 1;
        steps += 1;

        let b1 = input.get(idx).copied().unwrap_or(0) as usize;
        let b2 = input.get(idx + 1).copied().unwrap_or(0) as usize;
        let b3 = input.get(idx + 2).copied().unwrap_or(0) as usize;
        idx = (idx + 3).min(input.len());

        match op % 8 {
            0 | 1 => {
                // Single-range replacement (insert / delete / overwrite) verified vs String.
                let len = reference.len();
                let p1 = if len == 0 {
                    0
                } else {
                    clamp_cursor_boundary(doc.rope(), (b1 * 37) % (len + 1))
                };
                let p2 = if len == 0 {
                    0
                } else {
                    clamp_cursor_boundary(doc.rope(), (b2 * 41) % (len + 1))
                };
                let (from, to) = (p1.min(p2), p1.max(p2));
                let insert = if op.is_multiple_of(8) {
                    FRAGMENTS[b3 % FRAGMENTS.len()]
                } else {
                    ""
                };
                if reference
                    .len()
                    .saturating_sub(to - from)
                    .saturating_add(insert.len())
                    > 8_192
                {
                    continue;
                }
                let changes = ChangeSet::from_edits(len, [TextEdit::replace(from, to, insert)])
                    .expect("valid cursor boundaries form a valid ChangeSet");
                let next_sel = SelectionSet::caret(from + insert.len());
                if !changes.is_empty() {
                    undo_stack.push(reference.clone());
                    redo_stack.clear();
                    reference.replace_range(from..to, insert);
                }
                doc.apply_change_set(
                    &changes,
                    next_sel,
                    (steps as u64) * 5_000,
                    HistoryGroupKind::Isolated,
                )
                .expect("validated ChangeSet applies");
                report.edits_applied += 1;
                report.max_leaf_count = report.max_leaf_count.max(doc.rope().chunks().count());
                verify_rope_invariants(doc.rope(), &reference);
            }
            2 => {
                if let Some(prev) = undo_stack.pop() {
                    assert!(doc.undo().unwrap());
                    redo_stack.push(reference);
                    reference = prev;
                    report.undos += 1;
                    verify_rope_invariants(doc.rope(), &reference);
                } else {
                    assert!(!doc.undo().unwrap());
                }
            }
            3 => {
                if let Some(next) = redo_stack.pop() {
                    assert!(doc.redo().unwrap());
                    undo_stack.push(reference);
                    reference = next;
                    report.redos += 1;
                    verify_rope_invariants(doc.rope(), &reference);
                } else {
                    assert!(!doc.redo().unwrap());
                }
            }
            4 => {
                let pattern = PATTERNS[b1 % PATTERNS.len()];
                let case_sensitive = (b2 & 1) == 0;
                let whole_word = (b2 & 2) != 0;
                verify_streaming_regex_parity(
                    doc.rope(),
                    &reference,
                    pattern,
                    case_sensitive,
                    whole_word,
                );
                report.regex_scans += 1;
                if whole_word {
                    report.whole_word_checks += 1;
                }
            }
            5 => {
                // Independent exact literal oracle + whole_word + distinct-Rope cache invalidation.
                let needle = FRAGMENTS[b1 % FRAGMENTS.len()];
                let whole_word = (b2 & 1) != 0;
                let expected = reference_literal_matches(&reference, needle, whole_word);
                let mut search = SearchSession::new();
                search
                    .set_query(SearchQuery::literal(
                        needle,
                        SearchOptions::new(true, whole_word),
                    ))
                    .unwrap();
                search.sync_window(doc.rope(), 1, 0..doc.rope().line_count());
                assert!(search.last_scan_outcome().is_complete());
                let actual: Vec<_> = search.window_matches().iter().map(|m| m.range()).collect();
                assert_eq!(actual, expected, "literal mismatch for {needle:?}");

                // Distinct Rope with same revision (1) must NOT reuse stale cache or index.
                let other_text = "other_unrelated_foo42_content";
                let other = Rope::from_text(other_text);
                assert!(!doc.rope().ptr_eq(&other));
                search.sync_window(&other, 1, 0..other.line_count());
                let other_actual: Vec<_> =
                    search.window_matches().iter().map(|m| m.range()).collect();
                let other_expected = reference_literal_matches(other_text, needle, whole_word);
                assert_eq!(other_actual, other_expected);
                report.literal_scans += 1;
                if whole_word {
                    report.whole_word_checks += 1;
                }
            }
            6 => {
                let len = reference.len();
                let a = if len == 0 { 0 } else { (b1 * 29) % (len + 1) };
                let b = if len == 0 { 0 } else { (b2 * 31) % (len + 1) };
                let preedit = FRAGMENTS[b3 % FRAGMENTS.len()];
                let explicit_empty = (b3 & 16) != 0;
                let budget = PROJECTION_BUDGETS[(b1 + b2) % PROJECTION_BUDGETS.len()];
                if verify_preedit_projection(
                    doc.rope(),
                    &reference,
                    a,
                    b,
                    preedit,
                    explicit_empty,
                    budget,
                ) {
                    report.clipped_projections += 1;
                }
                report.preedit_projections += 1;
            }
            _ => {
                // Full-output oracle for regex replace_all + budget rejection immutability check.
                let pattern = PATTERNS[b1 % PATTERNS.len()];
                let repl = if (b2 & 1) == 0 { "X" } else { "[$0]" };
                let re = LinearRegex::compile(pattern, RegexOptions::new(true, false)).unwrap();
                let ref_caps = re.find_all(&reference);
                let mut expected_after = String::with_capacity(reference.len());
                let mut cursor = 0usize;
                for caps in &ref_caps {
                    let full = caps.full_match();
                    expected_after.push_str(&reference[cursor..full.start]);
                    caps.expand_replacement(&reference, repl, &mut expected_after);
                    cursor = full.end;
                }
                expected_after.push_str(&reference[cursor..]);

                let mut scratch_doc = EditorDocument::from_text(&reference);
                let rev_before = scratch_doc.revision();
                let mut search = SearchSession::new();
                search
                    .set_query(SearchQuery::regex(pattern, SearchOptions::new(true, false)))
                    .unwrap();
                let count = search
                    .replace_all(&mut scratch_doc, repl, 1)
                    .expect("bounded fuzz text completes replace_all");
                assert!(search.last_scan_outcome().is_complete());
                assert_eq!(count, ref_caps.len());
                assert_eq!(scratch_doc.rope().to_string(), expected_after);
                if count > 0 {
                    report.non_empty_replaces += 1;
                    if expected_after != reference {
                        assert!(scratch_doc.revision() > rev_before);
                        assert!(scratch_doc.undo().unwrap());
                        assert_eq!(scratch_doc.rope().to_string(), reference);
                        assert!(scratch_doc.redo().unwrap());
                        assert_eq!(scratch_doc.rope().to_string(), expected_after);
                    }
                }

                // Budget exhaustion check: tiny output budget must fail atomically with zero mutation.
                if ref_caps.len() >= 2 {
                    let mut guarded_doc = EditorDocument::from_text(&reference);
                    let rev0 = guarded_doc.revision();
                    let mut guarded = SearchSession::new();
                    guarded
                        .set_query(SearchQuery::regex(pattern, SearchOptions::new(true, false)))
                        .unwrap();
                    guarded.set_replace_budget(1, 1);
                    assert!(
                        guarded
                            .replace_all(&mut guarded_doc, "LONG_REPL", 1)
                            .is_err()
                    );
                    assert_eq!(guarded_doc.revision(), rev0);
                    assert_eq!(guarded_doc.rope().to_string(), reference);
                    assert!(!guarded_doc.history().can_undo());
                    report.budget_rejections += 1;
                }
                report.replace_alls += 1;
            }
        }
    }

    verify_rope_invariants(doc.rope(), &reference);
    Some(report)
}
