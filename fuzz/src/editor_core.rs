//! Differential replay for persistent text, view isolation and resumable jobs.
use crate::MAX_INPUT_BYTES;
use fret_editor_core::*;

/// Coverage counters for deterministic replay.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct EditorCoreReport {
    /// Number of leaf chunks before edits.
    pub leaves: usize,
    /// Compared post-edit snapshots.
    pub edits: usize,
    /// Number of cooperative search pauses.
    pub yields: usize,
}
fn oracle_lines(text: &str) -> Vec<(usize, usize, usize, LineEnding)> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push((start, i, i + 1, LineEnding::Lf));
                i += 1;
                start = i;
            }
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    lines.push((start, i, i + 2, LineEnding::CrLf));
                    i += 2;
                    start = i;
                } else {
                    lines.push((start, i, i + 1, LineEnding::Cr));
                    i += 1;
                    start = i;
                }
            }
            _ => i += 1,
        }
    }
    lines.push((start, bytes.len(), bytes.len(), LineEnding::None));
    lines
}

fn verify_text(rope: &Rope, text: &str) {
    assert_eq!(rope, text);
    let mut cr = false;
    for piece in rope.chunks() {
        assert!(!cr || !piece.starts_with('\n'));
        cr = piece.ends_with('\r');
    }
    let lines = oracle_lines(text);
    let s = rope.summary();
    assert_eq!(rope.line_count(), lines.len());
    assert_eq!(s.prefix_line_bytes, lines[0].1);
    assert_eq!(s.suffix_line_bytes, text.len() - lines.last().unwrap().0);
    assert_eq!(
        rope.max_line_bytes(),
        lines.iter().map(|(a, b, _, _)| b - a).max().unwrap()
    );
    for (i, &(start, end, _, ending)) in lines.iter().enumerate() {
        assert_eq!(rope.line_ending(i), Some(ending));
        assert_eq!(
            rope.line_slice(i).unwrap().chunks().collect::<String>(),
            text[start..end]
        );
    }
    let mut units = 0;
    for (i, (at, c)) in text.char_indices().chain([(text.len(), '\0')]).enumerate() {
        if i % 57 == 0 || at == text.len() {
            let line = lines.partition_point(|l| l.0 <= at) - 1;
            let prefix = &text[lines[line].0..at.min(lines[line].1)];
            let pos = DocByte(at);
            assert_eq!(rope.doc_byte_to_char(pos), Ok(DocChar(i)));
            assert_eq!(rope.doc_byte_to_utf16(pos), Ok(DocUtf16(units)));
            assert_eq!(rope.doc_utf16_to_byte(DocUtf16(units)), Ok(pos));
            assert_eq!(
                rope.byte_to_line_col(at),
                Ok(LineCol::new(line, prefix.chars().count()))
            );
            assert_eq!(
                rope.doc_byte_to_line_utf16(pos),
                Ok((DocLine(line), LineUtf16(prefix.encode_utf16().count())))
            );
        }
        units += c.len_utf16();
    }
}
struct Filters;
impl TransactionValidator for Filters {
    fn validate(&self, v: &TransactionView<'_>) -> Result<(), TransactionRejection> {
        assert_eq!(v.before().len_bytes(), v.transaction().changes().length());
        if v.transaction().changes().inserted_text() == "!" {
            return Err(TransactionRejection::new("reserved"));
        }
        Ok(())
    }
}
impl TransactionRewriter for Filters {
    fn rewrite(
        &self,
        v: &TransactionView<'_>,
    ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
        let cs = v.transaction().changes();
        if cs.inserted_text() != "?" {
            return Ok(None);
        }
        let edit = TextEdit::insert(cs.edits().next().unwrap().from, "(");
        Ok(Some(TransactionRewrite::new(
            ChangeSet::from_edits(cs.length(), [edit]).unwrap(),
        )))
    }
}
impl TransactionAmender for Filters {
    fn amend(
        &self,
        _: &Rope,
        post: &Rope,
        changes: &ChangeSet,
        _: &SelectionSet,
        origin: EditOrigin,
    ) -> Result<Option<AmendSpec>, TransactionRejection> {
        if origin != EditOrigin::UserInput || changes.inserted_text() != "(" {
            return Ok(None);
        }
        let end = changes.desc().iter_changed_ranges().next().unwrap().new_to;
        assert_eq!(post.byte_at(end - 1), Some(b'('));
        Ok(Some(AmendSpec::new(
            ChangeSet::from_edits(post.len_bytes(), [TextEdit::insert(end, ")")]).unwrap(),
        )))
    }
}
fn apply(
    store: &mut EditorStore,
    doc: DocumentKey,
    view: Option<ViewKey>,
    edit: TextEdit<'_>,
) -> Result<TransactionOutcome, TransactionError> {
    let len = store.document(doc).unwrap().rope().len_bytes();
    let origin = if view.is_some() {
        EditOrigin::UserInput
    } else {
        EditOrigin::RemoteSync
    };
    store.dispatch_transaction(
        doc,
        view,
        Transaction::new(ChangeSet::from_edits(len, [edit])?, origin, 1),
    )
}
fn views(rope: &Rope, seed: usize) {
    let mut store = EditorStore::new();
    let doc = store.open_rope(rope.clone(), SettlementMode::Standalone);
    let a = store.open_view(doc).unwrap();
    let b = store.open_view(doc).unwrap();
    store.add_validator(Filters);
    store.add_rewriter(Filters);
    store.add_amender(Filters);
    store.set_revision_limits(doc, 1, 1024);
    let outer = FoldRange::new(1, 20);
    let child = FoldRange::new(4, 10);
    for view in [a, b] {
        let tree = store.folds_mut(view).unwrap();
        tree.fold_all([child, outer]);
        assert!(tree.unfold(outer));
        assert!(tree.is_line_hidden(7));
        assert!(tree.collapse(outer));
        for line in 0..tree.visible_line_count(rope.line_count()) {
            assert_eq!(
                tree.doc_line_to_visible(tree.visible_line_to_doc(line)),
                line
            );
        }
    }
    let at = rope.line_start_byte(5 + seed % 5).unwrap();
    assert!(matches!(
        apply(&mut store, doc, Some(a), TextEdit::insert(at, "!")),
        Err(TransactionError::Rejected(_))
    ));
    assert_eq!(store.document(doc).unwrap().revision(), 0);
    apply(&mut store, doc, Some(a), TextEdit::insert(at, "?")).unwrap();
    let mut expected = rope.to_string();
    expected.insert_str(at, "()");
    assert_eq!(store.document(doc).unwrap().rope(), &expected);
    assert!(store.view(a).unwrap().folds().is_empty());
    assert_eq!(
        store
            .view(b)
            .unwrap()
            .folds()
            .all_collapsed_ranges_including_nested()
            .count(),
        2
    );
    let prefix = if seed.is_multiple_of(2) { "遠\n" } else { "x" };
    apply(&mut store, doc, None, TextEdit::insert(0, prefix)).unwrap();
    assert!(store.view(b).unwrap().folds().is_line_hidden(7));
    let StepResult::Done(result) =
        SyntaxStepper::new(rope, &RustGrammar).step(StepBudget::UNLIMITED)
    else {
        unreachable!()
    };
    assert_eq!(
        store.apply_syntax_result(doc, 0, result),
        AsyncApplyOutcome::EvictedNeedsReschedule { latest_rev: 2 }
    );
    assert!(
        store
            .document(doc)
            .unwrap()
            .syntax_state()
            .needs_reschedule()
    );
    store.execute_command(a, CommandId::Undo, 3).unwrap();
    assert_eq!(
        store.document(doc).unwrap().rope().to_string(),
        format!("{prefix}{rope}")
    );
    store.execute_command(a, CommandId::Redo, 4).unwrap();
    expected.insert_str(0, prefix);
    assert_eq!(store.document(doc).unwrap().rope(), &expected);
    let offset = at + prefix.len();
    apply(&mut store, doc, None, TextEdit::delete(offset, offset + 1)).unwrap();
    assert!(!store.document(doc).unwrap().history().can_undo());
}
fn ranges(data: &[u8]) {
    let entries: Vec<_> = (0..300)
        .map(|i| {
            RangeEntry::new(
                i,
                i + 1 + usize::from(data[i % data.len()]),
                Decoration::default(),
            )
        })
        .collect();
    let bulk = RangeSet::from_sorted(entries.clone());
    let mut inc = RangeSet::empty();
    for add in entries.chunks(37) {
        inc = inc.update(0, 0, |_, _, _| true, add);
    }
    for &v in data.iter().take(12) {
        let a = usize::from(v);
        let b = a + a % 17;
        let expected: Vec<_> = entries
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
        for set in [&bulk, &inc] {
            assert_eq!(
                set.iter_between(a, b)
                    .map(|(x, y, _)| (x, y))
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
}
fn search(rope: &Rope, seed: usize) -> usize {
    let options = SearchOptions::new(seed.is_multiple_of(2), seed.is_multiple_of(3));
    let patterns = [
        "a*",
        r"^|$",
        r"(a.*b|a)",
        r"\r\n|\n+",
        r"(foo)(\d*)",
        r"(?:|a)*",
        r"猫+",
        r"a[ab]+?",
        r"\b",
    ];
    let mut yields = 0;
    for query in [
        SearchQuery::literal(["a", "猫", "x\r\n", "e\u{301}"][seed % 4], options),
        SearchQuery::regex(patterns[seed % patterns.len()], options),
    ] {
        let mut full = SearchStepper::new(rope, query.clone()).unwrap();
        let mut sliced = SearchStepper::new(rope, query.clone()).unwrap();
        let expected = full.step(StepBudget::UNLIMITED);
        let mut session = SearchSession::new();
        session.set_query(query).unwrap();
        assert!(session.scan_document_incremental(rope, 0, usize::MAX));
        assert_eq!(full.matches(), session.indexed_matches());
        assert_eq!(expected, StepResult::Done(session.last_scan_outcome()));
        loop {
            match sliced.step(StepBudget::new(1 + seed % 3, 1 + seed % 31, 1 + seed % 83)) {
                StepResult::Yielded { .. } => {
                    yields += 1;
                    assert!(yields < 100 * rope.len_bytes());
                }
                done => {
                    assert_eq!(expected, done);
                    break;
                }
            }
        }
        assert_eq!(full.matches(), sliced.matches());
    }
    yields
}
/// Runs a bounded sequence against independent flat text and interval oracles.
pub fn editor_core(data: &[u8]) -> Option<EditorCoreReport> {
    if data.is_empty() || data.len() > MAX_INPUT_BYTES {
        return None;
    }
    let seed = usize::from(data[0]);
    let mut text = "alpha\r\nfoo42 猫 e\u{301} x\r\n👩‍💻abba\r".repeat(64);
    text.push_str(&"q".repeat(1300));
    let mut rope = Rope::from_text(&text);
    let leaves = rope.chunks().count();
    verify_text(&rope, &text);
    views(&rope, seed);
    ranges(data);
    let mut edits = 0;
    let parts = ["", "\r", "\n", "\r\n", "👩‍💻", "e\u{301}", "猫", "a", "foo42"];
    for item in data.as_chunks::<4>().0.iter().take(24) {
        let at = text.floor_char_boundary(
            usize::from(u16::from_le_bytes([item[0], item[1]])) % (text.len() + 1),
        );
        let end = text.ceil_char_boundary((at + usize::from(item[2]) % 47).min(text.len()));
        let part = parts[usize::from(item[3]) % parts.len()];
        let before = rope.clone();
        let inverse = rope.replace_range(at..end, part).unwrap();
        text.replace_range(at..end, part);
        verify_text(&rope, &text);
        let mut undo = rope.clone();
        undo.apply_change_set(&inverse).unwrap();
        assert_eq!(undo, before);
        edits += 1;
    }
    Some(EditorCoreReport {
        leaves,
        edits,
        yields: search(&rope, seed),
    })
}
