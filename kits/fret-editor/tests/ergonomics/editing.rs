#![forbid(unsafe_code)]
use fret_editor::*;
use fret_render::Color;

#[test]
fn folded_100k_scroll_skips_hidden_layers_and_allocates_nothing() {
    let mut doc = EditorDocument::from_text(&"xyz\n".repeat(100_000));
    let mut view = VirtualLineViewport::default();
    view.prewarm(64, 32, 128);
    view.folds_mut()
        .fold_all((0..100_000).step_by(10).map(|i| FoldRange::new(i, i + 5)));
    let mut layer = RangeSetBuilder::new();
    layer.add(
        8,
        27,
        Decoration::syntax(fret_editor::palette_color(Color::WHITE)),
    );
    layer.add_point(4, fret_editor::line_highlight(Color::BLACK));
    let layers = [layer.build()];
    doc.set_selection(SelectionSet::single(SelectionRange::new(27, 8)));
    view.project(
        doc.rope(),
        doc.revision(),
        0.,
        600.,
        &layers,
        doc.selection(),
    );
    assert_eq!(view.total_lines(), 50_001);
    assert_eq!(view.marks().len(), 1);
    assert_eq!(view.marks()[0].line_index, 6);
    assert!(view.line_decorations().is_empty() && view.carets().is_empty());
    assert_eq!(view.selection_spans()[0].line_index, 6);
    assert!(view.slot_for_line(1).is_none());
    assert_eq!(view.slot_for_line(6).unwrap().y_offset(), 20.);
    let info = allocation_counter::measure(|| {
        for i in 0..200 {
            view.project(
                doc.rope(),
                doc.revision(),
                ((i * 19737) % 50001) as f64 * 20.,
                600.,
                &layers,
                doc.selection(),
            );
            for (slot, row) in view.slots().zip(view.window_lines()) {
                assert_eq!(slot.line_index(), view.folds().visible_line_to_doc(row));
                assert_eq!(view.folds().doc_line_to_visible(slot.line_index()), row);
                assert!(!view.folds().is_line_hidden(slot.line_index()));
            }
        }
    });
    assert_eq!(info.bytes_total, 0);
}

#[test]
fn fold_remap_and_in_place_toggle() {
    let mut doc = EditorDocument::from_text("a\nb\nc\nd\ne\nf");
    let mut v = VirtualLineViewport::default();
    v.folds_mut().fold_all([
        FoldRange::new(2, 4),
        FoldRange::new(1, 4),
        FoldRange::new(5, 5),
    ]);
    v.project(doc.rope(), doc.revision(), 0., 200., &[], doc.selection());
    assert_eq!(v.total_lines(), 3);
    let old = doc.rope().clone();
    let inverse = doc.insert_text("xx\n", 0).unwrap();
    v.apply_change_desc(&old, doc.rope(), &inverse.desc().invert(), doc.revision());
    assert_eq!(
        v.folds().ranges().collect::<Vec<_>>(),
        [FoldRange::new(2, 5)]
    );
    assert!(v.folds_mut().unfold_containing(doc.rope(), 8));
    v.folds_mut().toggle_fold(FoldRange::new(1, 6));
    v.project(doc.rope(), doc.revision(), 0., 200., &[], doc.selection());
    assert_eq!(v.total_lines(), 2);
    v.folds_mut().toggle_fold(FoldRange::new(1, 6));
    v.project(doc.rope(), doc.revision(), 0., 200., &[], doc.selection());
    assert_eq!(v.total_lines(), 5);
    assert!(v.folds().is_line_hidden(4));
    v.folds_mut().unfold_all();
    v.project(doc.rope(), doc.revision(), 0., 200., &[], doc.selection());
    assert_eq!(v.total_lines(), 7);
}

#[test]
fn graphemes_wrapping_and_atomic_replacements() {
    let input = format!("{} Åbc åBC abc_ e\u{301} 👩‍💻\r\n", "x".repeat(1022));
    let mut doc = EditorDocument::from_text(&input);
    let r = doc.rope();
    let opt = SearchOptions::new(false, true);
    let matches = opt.find_all_in_range(r, "åbc", 0..r.len_bytes());
    assert_eq!(matches.len(), 2);
    assert_eq!(opt.find_prev(r, "åbc", 0), Some(matches[1]));
    assert_eq!(opt.find_next(r, "åbc", r.len_bytes()), Some(matches[0]));
    assert_eq!(
        opt.find_all_in_range(r, "åbc", 1024..r.len_bytes()),
        [matches[1]]
    );
    for q in ["abc", "e", "👩", "\r", ""] {
        assert_eq!(opt.find_next(r, q, 0), None);
    }
    let edit = opt.build_replace_all(r, "åbc", "λ").unwrap().unwrap();
    doc.apply_edit(edit, 0).unwrap();
    assert_eq!(doc.selection().len(), 2);
    assert!(doc.rope().to_string().contains("λ λ abc_"));
    assert!(doc.undo().unwrap());
    assert_eq!(doc.rope().to_string(), input);
    assert_eq!(doc.selection(), &SelectionSet::caret(0));
    assert!(doc.redo().unwrap());
    let mut adjacent = EditorDocument::from_text("aaaa");
    adjacent
        .apply_edit(
            SearchOptions::default()
                .build_replace_all(adjacent.rope(), "aa", "x")
                .unwrap()
                .unwrap(),
            1,
        )
        .unwrap();
    assert_eq!(adjacent.rope().to_string(), "xx");
}

#[test]
fn pairs_comments_and_newlines() {
    let source = "  a\r\n  b";
    let mut doc = EditorDocument::from_text(source);
    doc.set_selection(SelectionSet::caret(3));
    doc.set_selection(doc.selection().add_cursor_at(doc.rope(), 8, None));
    let before = doc.selection().clone();
    doc.toggle_line_comment("//", 1).unwrap();
    assert_eq!(doc.rope().to_string(), "  // a\r\n  // b");
    doc.toggle_line_comment("//", 2).unwrap();
    assert_eq!(doc.rope().to_string(), source);
    doc.insert_pair_or_skip('{', 3).unwrap();
    assert_eq!(doc.rope().to_string(), "  a{}\r\n  b{}");
    doc.smart_newline("  ", 4).unwrap();
    assert_eq!(
        doc.rope().to_string(),
        "  a{\r\n    \r\n  }\r\n  b{\r\n    \r\n  }"
    );
    doc.undo().unwrap();
    doc.smart_backspace(5).unwrap();
    assert_eq!(doc.selection(), &before);
    doc.undo().unwrap();
    doc.insert_pair_or_skip('}', 6).unwrap();
    assert_eq!(doc.selection().ranges()[0].head, 5);
    let r = Rope::from("{[\"}\"] /* } /* */ */ // }\n(<x>)}");
    let end = r.len_bytes() - 1;
    assert_eq!(find_matching_bracket(&r, 0, end), Some(end));
    assert_eq!(find_matching_bracket(&r, end, end), Some(0));
    assert_eq!(find_matching_bracket(&r, 0, 5), None);
    assert_eq!(find_matching_bracket(&r, 3, end), None);
}

#[test]
fn fret_tokens_and_state_convergence() {
    let mut seen = Vec::new();
    let line = r#"@fret(1) export component Box(w: 12dp, h: 100%, gap: 0.5fr, bg: #ffd, color: $Ui.text) f"{n}" // end"#;
    FretGrammar.tokenize_line(line, 0, &mut |t| seen.push((&line[t.range()], t.kind)));
    use HighlightTokenKind::*;
    for pair in [
        ("@fret", Directive),
        ("export", Keyword),
        ("Box", Type),
        ("12dp", Number),
        ("100%", Number),
        ("0.5fr", Number),
        ("#ffd", Number),
        ("$Ui.text", TokenRef),
        ("f\"{n}\"", String),
        ("// end", Comment),
    ] {
        assert!(seen.contains(&pair), "{pair:?}");
    }
    let mut rope = Rope::from("let a\nlet b\n*/\nlet c\nlet d");
    for s in ["/*", "x", "x\n"] {
        let edit = ChangeSet::from_edits(rope.len_bytes(), [TextEdit::insert(0, s)]).unwrap();
        let old = rope.clone();
        rope.apply_change_set(&edit).unwrap();
        check_incremental(&old, &rope, edit.desc());
    }
}

#[test]
fn disjoint_edits_and_raw_fences_inside_comments() {
    let mut rope = Rope::from("/*\nr\"abc\"\n*/\nlet a\nlet b\nlet c\nlet d");
    let old = rope.clone();
    assert_ne!(FretGrammar.tokenize_line("/*", 0, &mut |_| {}), 0);
    let a = rope.line_start_byte(3).unwrap();
    let edit = ChangeSet::from_edits(
        rope.len_bytes(),
        [
            TextEdit::insert(a, "\n"),
            TextEdit::insert(rope.len_bytes(), " = 3dp"),
        ],
    )
    .unwrap();
    rope.apply_change_set(&edit).unwrap();
    check_incremental(&old, &rope, edit.desc());
}

#[test]
fn stream_keeps_long_clusters_atomic_and_suffix_bytes_exact() {
    let cluster = format!("a{}", "\u{301}".repeat(2500));
    let source = format!("{cluster}İ ß {cluster}");
    let rope = Rope::from(source.as_str());
    let search = SearchOptions::default();
    assert!(search.find_next(&rope, "a", 0).is_none());
    assert_eq!(
        search
            .find_all_in_range(&rope, &cluster, 0..rope.len_bytes())
            .len(),
        2
    );
    let found = search.find_next(&rope, "i\u{307}", 0).unwrap();
    assert_eq!(found.end - found.start, 2);
    let edit = found.build_replace(&rope, "x").unwrap();
    assert_eq!(
        edit.changes().apply(&source).unwrap(),
        source.replace('İ', "x")
    );
}

#[test]
fn hidden_edits_preserve_measured_rows_and_anchor() {
    let mut doc = EditorDocument::from_text("first\nheader\nbody\nend\ntail\nlast");
    let mut view = VirtualLineViewport::default();
    view.folds_mut().toggle_fold(FoldRange::new(1, 3));
    view.set_line_height_anchored(2, 45.);
    view.project(doc.rope(), doc.revision(), 85., 20., &[], doc.selection());
    let old = doc.rope().clone();
    doc.set_selection(SelectionSet::caret(old.line_start_byte(2).unwrap()));
    let inverse = doc.insert_text("hidden\n", 1).unwrap();
    assert_eq!(
        view.apply_change_desc(&old, doc.rope(), &inverse.desc().invert(), doc.revision()),
        0.
    );
    view.project(doc.rope(), doc.revision(), 85., 20., &[], doc.selection());
    assert_eq!(view.slot_for_line(5).unwrap().height(), 45.);
    assert_eq!(view.visible_lines(), 3..4);
}

#[test]
fn fret_bindings_and_comparisons_do_not_break_bracket_pairs() {
    let text = "{ value <=> name, on submit => { set open = a < b && b > c } }";
    let rope = Rope::from(text);
    let last = text.len() - 1;
    assert_eq!(find_matching_bracket(&rope, 0, last), Some(last));
    assert_eq!(find_matching_bracket(&rope, last, last), Some(0));
    for (at, _) in text.match_indices(['<', '>']) {
        if text[at..].starts_with("<=") || text[..at].ends_with('=') {
            assert_eq!(find_matching_bracket(&rope, at, last), None);
        }
    }
    let types = Rope::from("List<List<String>>");
    assert_eq!(find_matching_bracket(&types, 4, 20), Some(17));
    assert_eq!(find_matching_bracket(&types, 16, 20), Some(9));
}

fn edit_rope(old: &Rope, edits: impl IntoIterator<Item = TextEdit<'static>>) -> (Rope, ChangeSet) {
    let mut new = old.clone();
    let edit = ChangeSet::from_edits(old.len_bytes(), edits).unwrap();
    new.apply_change_set(&edit).unwrap();
    (new, edit)
}

#[test]
fn fold_last_line_identity_maps_through_deletions() {
    for (source, last, from, to, expect) in [
        ("H\nB\nT\nU", 1, 2, 4, Some(1)),
        ("H\nB\nC\nT", 2, 2, 6, Some(1)),
        ("H\nB\nC\nT", 2, 4, 6, Some(2)),
        ("H\r\nB\r\nT", 1, 3, 6, Some(1)),
        ("H\r\nB\r\nC\r\nT", 2, 6, 9, Some(2)),
        ("H\nB", 1, 2, 3, Some(1)),
        ("H\nB\nC", 2, 4, 5, Some(2)),
        ("H\nB\n", 2, 2, 4, Some(1)),
    ] {
        let old = Rope::from(source);
        let (new, edit) = edit_rope(&old, [TextEdit::delete(from, to)]);
        let mut f = FoldTree::default();
        f.toggle_fold(FoldRange::new(0, last));
        f.apply_change_desc(&old, &new, edit.desc());
        assert_eq!(f.ranges().next().map(|r| r.end_line), expect, "{source:?}");
        if let Some(at) = new.to_string().find('T') {
            assert_eq!(
                f.is_line_hidden(new.byte_to_line(at)),
                new.byte_to_line(at) <= expect.unwrap()
            );
        }
    }
}

#[test]
fn deleted_or_replaced_fold_header_keeps_measured_suffix() {
    for (source, last, replacement) in [
        ("H\nB\nT\nU", 1, ""),
        ("H\nB\nT\nU", 1, "new\n"),
        ("H\nB\nC\nT\nU", 2, "new\nnew\n"),
    ] {
        let old = Rope::from(source);
        let (new, edit) = edit_rope(&old, [TextEdit::replace(0, 2, replacement)]);
        let mut v = VirtualLineViewport::default();
        v.folds_mut().toggle_fold(FoldRange::new(0, last));
        v.set_line_height_anchored(1, 45.);
        let sel = SelectionSet::caret(0);
        v.project(&old, 1, 23., 15., &[], &sel);
        let delta = v.apply_change_desc(&old, &new, edit.desc(), 2);
        v.project(&new, 2, 23. + delta, 15., &[], &sel);
        let tail = new.byte_to_line(new.to_string().find('T').unwrap());
        assert_eq!(v.slot_for_line(tail).unwrap().height(), 45.);
        assert_eq!(v.visible_lines().start, v.folds().doc_line_to_visible(tail));
        assert_eq!(delta, 20. * (v.total_lines() as f64 - 3.));
        if replacement.is_empty() {
            assert_eq!(delta, 0.);
            assert_eq!(v.slot_for_line(0).unwrap().height(), 20.);
        }
    }
}

#[test]
fn empty_changes_cannot_acknowledge_unprojected_work() {
    let old = Rope::from("H\nB\nT\nU");
    let sel = SelectionSet::caret(0);
    let mut v = VirtualLineViewport::default();
    v.project(&old, 1, 0., 40., &[], &sel);
    let project = |v: &mut VirtualLineViewport, r: &Rope, rev| {
        v.apply_change_desc(r, r, ChangeSet::empty(r.len_bytes()).desc(), rev);
        v.project(r, rev, 0., 40., &[], &sel);
    };
    v.folds_mut().toggle_fold(FoldRange::new(0, 1));
    project(&mut v, &old, 1);
    assert!(v.slots().all(|s| s.line_index() != 1));
    assert_eq!(v.slots().nth(1).unwrap().text(), "T");
    let (new, edit) = edit_rope(&old, [TextEdit::insert(4, "x")]);
    v.apply_change_desc(&old, &new, edit.desc(), 2);
    project(&mut v, &new, 2);
    assert_eq!(v.slots().nth(1).unwrap().text(), "xT");
    v.set_line_height_anchored(0, 31.);
    project(&mut v, &new, 2);
    assert_eq!(v.slots().nth(1).unwrap().y_offset(), 31.);
}

#[test]
fn anchored_folds_preserve_intra_line_offset_and_noop_measurements() {
    let r = Rope::from("A\nB\nC\nD\nE\nF");
    let mut v = VirtualLineViewport::default();
    let sel = SelectionSet::caret(0);
    v.set_line_height_anchored(1, 31.);
    v.set_line_height_anchored(3, 45.);
    v.project(&r, 1, 78., 20., &[], &sel);
    let delta = v.update_folds_anchored(|f| f.toggle_fold(FoldRange::new(0, 2)));
    assert_eq!(delta, -51.);
    v.project(&r, 1, 78. + delta, 20., &[], &sel);
    assert_eq!(v.slot_for_line(3).unwrap().y_offset(), 20.);
    assert!(!v.folds_mut().unfold_containing(&r, 6));
    assert_eq!(v.extents().line_height(1), 45.);
    assert_eq!(v.update_folds_anchored(FoldTree::unfold_all), 40.);
    assert_eq!(v.extents().line_height(3), 45.);
}

#[test]
fn adjacent_100k_deletions_share_surviving_crlf_neighbors() {
    for (prefix, suffix, caret) in [("x", "", 1), ("x\r", "\ny", 3)] {
        let source = format!("{prefix}{}{suffix}", "a".repeat(100_000));
        let rope = Rope::from(source.as_str());
        let edit = SearchOptions::default()
            .build_replace_all(&rope, "a", "")
            .unwrap()
            .unwrap();
        assert_eq!(edit.selection(), &SelectionSet::caret(caret));
        assert_eq!(
            edit.changes().apply(&source).unwrap(),
            format!("{prefix}{suffix}")
        );
    }
}

#[test]
fn search_boundaries_are_independent_of_scan_origin() {
    let r = Rope::from("a\r\nb");
    for m in [SearchMatch::new(2, 3), SearchMatch::new(0, 2)] {
        assert!(matches!(
            m.build_replace(&r, ""),
            Err(ChangeError::SplitCrLf { offset: 2 })
        ));
    }
    let r = Rope::from("e\u{301}x");
    let word = SearchOptions::new(false, true);
    for at in [0, 3] {
        // The adjacent scalar is the combining accent, not the base letter.
        let expected = SearchMatch::new(3, 4);
        assert_eq!(word.find_all_in_range(&r, "x", at..4), [expected]);
        assert_eq!(word.find_next(&r, "x", at), Some(expected));
    }
    for (cluster, end) in [
        (format!("👩{}\u{200d}💻", "\u{301}".repeat(40)), "💻"),
        (format!("क{}्ष", "\u{301}".repeat(40)), "ष"),
    ] {
        let r = Rope::from(cluster.as_str());
        let search = SearchOptions::default();
        let at = cluster.len() - end.len();
        assert!(
            search
                .find_all_in_range(&r, end, at..cluster.len())
                .is_empty()
        );
        assert!(
            search
                .find_all_in_range(&r, &cluster[..at], 0..at)
                .is_empty()
        );
        let edit = SelectionSet::caret(cluster.len())
            .build_backspace(&r)
            .unwrap();
        assert_eq!(edit.changes().apply(&cluster).unwrap(), "");
    }
}

#[test]
fn pair_commands_respect_combining_closers_escapes_and_prefix_spaces() {
    let mut d = EditorDocument::from_text("()\u{301}");
    d.set_selection(SelectionSet::caret(1));
    d.insert_pair_or_skip(')', 1).unwrap();
    assert_eq!(d.rope().to_string(), "())\u{301}");
    d.undo().unwrap();
    d.smart_backspace(2).unwrap();
    assert_eq!(d.rope().to_string(), ")\u{301}");
    let mut d = EditorDocument::from_text(r#""\"""#);
    d.set_selection(SelectionSet::caret(3));
    d.smart_backspace(1).unwrap();
    assert_eq!(d.rope().to_string(), r#""\""#);
    for prefix in [" //", "// ", "  //  "] {
        let mut d = EditorDocument::from_text("  hi");
        d.toggle_line_comment(prefix, 1).unwrap();
        assert!(d.rope().to_string().starts_with("  // "));
        d.toggle_line_comment(prefix, 2).unwrap();
        assert_eq!(d.rope().to_string(), "  hi");
    }
}

fn check_incremental(old: &Rope, new: &Rope, desc: &ChangeDesc) -> usize {
    let StepResult::Done(mut previous) =
        SyntaxStepper::new(old, &FretGrammar).step(StepBudget::UNLIMITED)
    else {
        panic!()
    };
    previous.map(new, desc);
    let mut stepper = SyntaxStepper::refresh(new, std::sync::Arc::new(FretGrammar), Some(previous));
    let mut scanned = 0;
    let sliced = loop {
        let step = stepper.step(StepBudget::new(128, 4096, 4096));
        scanned += stepper.last_work().max_lines;
        if let StepResult::Done(pass) = step {
            break pass;
        }
    };
    let StepResult::Done(full) = SyntaxStepper::new(new, &FretGrammar).step(StepBudget::UNLIMITED)
    else {
        panic!()
    };
    assert_eq!(sliced.spans(), full.spans());
    assert_eq!(sliced.folds(), full.folds());
    scanned
}
#[test]
fn cancelling_crlf_seams_and_exclusive_point_ends_match_full_rebuild() {
    let old = Rope::from("a\rb\n/*\r\nz");
    let (new, edit) = edit_rope(&old, [TextEdit::insert(2, "\n"), TextEdit::delete(7, 8)]);
    check_incremental(&old, &new, edit.desc());
    let mut state = 0;
    assert_eq!(
        [0, 1, 2, 3].map(|i| {
            state = FretGrammar.tokenize_line(&new.line_text(i).unwrap(), state, &mut |_| {});
            state != 0
        }),
        [false, false, true, true]
    );
    let old = Rope::from("a\nb\nc");
    let (new, edit) = edit_rope(&old, [TextEdit::insert(0, "x")]);
    assert_eq!(check_incremental(&old, &new, edit.desc()), 1);
    let mut points = RangeSetBuilder::new();
    points.add_point(
        2,
        Decoration::inlay("test", Default::default(), Default::default()),
    );
    assert_eq!(points.build().map(edit.desc()).iter().next().unwrap().0, 3);
}

#[test]
fn hundred_thousand_line_sparse_and_dense_multi_hunk_work_bounds() {
    let old = Rope::from("x\n".repeat(100_000).as_str());
    for stride in [100, 2] {
        let (new, edit) = edit_rope(
            &old,
            (0..100_000)
                .step_by(stride)
                .map(|i| TextEdit::insert(2 * i, "let ")),
        );
        let visited = check_incremental(&old, &new, edit.desc());
        assert_eq!(visited, 100_000 / stride);
    }
}

#[test]
fn sparse_refresh_skips_structurally_independent_prefix_and_suffix() {
    let old = Rope::from_text(&"let item = 123;\n".repeat(100_000));
    let at = old.line_start_byte(75_000).unwrap() + 4;
    let (new, edit) = edit_rope(&old, [TextEdit::insert(at, "renamed_")]);
    let StepResult::Done(mut previous) =
        SyntaxStepper::new(&old, &FretGrammar).step(StepBudget::UNLIMITED)
    else {
        panic!()
    };
    previous.map(&new, edit.desc());
    let mut worker = SyntaxStepper::refresh(&new, std::sync::Arc::new(FretGrammar), Some(previous));
    let StepResult::Done(result) = worker.step(StepBudget::new(1, 64, 16_384)) else {
        panic!("unchanged rows exhausted the step budget")
    };
    assert_eq!(worker.last_work().max_lines, 1);
    assert!(worker.last_work().max_bytes <= 32);
    let StepResult::Done(full) = SyntaxStepper::new(&new, &FretGrammar).step(StepBudget::UNLIMITED)
    else {
        panic!()
    };
    assert!(result.iter_spans().eq(full.iter_spans()));
    assert_eq!(result.folds(), full.folds());
}

#[test]
fn lexical_boundaries_nested_format_and_generic_brackets() {
    use HighlightTokenKind::*;
    let line = r##"#ff00gg #12345 100sec 1e5 1.2u64 1_200u64 cond ? $ui.accent:other $ui["accent"] $pkg::Ui.a"##;
    let mut tokens = Vec::new();
    FretGrammar.tokenize_line(line, 0, &mut |t| tokens.push((&line[t.range()], t.kind)));
    for bad in ["#ff00gg", "#12345", "100sec", "1e5", "1.2u64"] {
        assert!(tokens.contains(&(bad, DiagnosticError)));
    }
    for valid in ["$ui.accent", r#"$ui["accent"]"#, "$pkg::Ui.a"] {
        assert!(tokens.contains(&(valid, TokenRef)));
    }
    assert!(tokens.contains(&("1_200u64", Number)));
    for expr in [
        r#"f"{name ?? "/*"}""#,
        r##"f"{{}} {f"{name ?? r#"}"#}"}""##,
        "f\"{call([\n  r#\"/*\"#, f\"{{}}\"\n])}\"",
    ] {
        let source = format!("({expr})");
        let r = Rope::from(source.as_str());
        let end = source.len() - 1;
        assert_eq!(find_matching_bracket(&r, 0, end), Some(end));
        assert_eq!(find_matching_bracket(&r, end, end), Some(0));
        let mut state = 0;
        for part in expr.lines() {
            state = FretGrammar.tokenize_line(part, state, &mut |t| assert_eq!(t.kind, String));
        }
        assert_eq!(state, 0);
    }
    let state = |s| FretGrammar.tokenize_line(s, 0, &mut |_| {});
    assert_ne!(state("f\"{"), state("f\"{("));
    let r = Rope::from("a < b && b > c");
    for at in [2, 11] {
        assert_eq!(find_matching_bracket(&r, at, 20), None);
    }
}
