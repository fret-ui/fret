#![cfg(feature = "lang-fret")]
use fret_core::{
    WakeDemand,
    text::{BeforeInputKind, TextLayoutCache},
};
use fret_editor::{
    ChangeSet, EditorView, FoldRange, FretGrammar, HighlightTokenKind as Kind,
    IncrementalSyntaxSession, Rope, SelectionRange, SelectionSet, StepBudget, StepResult,
    StyleClass, SyntaxFolds, SyntaxPassResult, SyntaxProvider, SyntaxStepper, TextEdit,
};
use fret_editor_treesitter::{
    TreeSitterCaptureStyle, TreeSitterError, TreeSitterGrammar, TreeSitterLanguageConfig,
    TreeSitterSession,
};
use fret_render::{DrawList, Rect};

const STUDIO: &str =
    include_str!("../../../registries/fret-ui-studio/src/components/compound/code_editor.fret");
const APP: &str = include_str!("../../../registries/fret-ui-app/src/components/button.fret");
fn session() -> TreeSitterSession {
    TreeSitterSession::new(TreeSitterGrammar::fret().config().clone())
}
fn finish(s: &mut TreeSitterSession, r: &Rope) -> SyntaxPassResult {
    let StepResult::Done(pass) = s.step(r, StepBudget::UNLIMITED) else {
        panic!("unlimited pass yielded")
    };
    pass
}
fn assert_fresh(s: &mut TreeSitterSession, r: &Rope) {
    let actual = finish(s, r);
    let mut fresh = session();
    let expected = finish(&mut fresh, r);
    assert_eq!(actual, expected);
    assert_eq!(
        s.tree(r).unwrap().root_node().to_sexp(),
        fresh.tree(r).unwrap().root_node().to_sexp()
    );
}
#[test]
fn registry_syntax_is_clean() {
    for source in [STUDIO, APP] {
        let rope = Rope::from_text(source);
        let mut s = session();
        let pass = finish(&mut s, &rope);
        let root = s.tree(&rope).unwrap().root_node();
        assert!(
            !root.has_error(),
            "unexpected syntax error in {} bytes",
            source.len()
        );
        assert!(pass.spans().len() > 100 && pass.folds().len() > 2);
        let mut sliced = session();
        let budget = StepBudget::new(7, 311, 17);
        let result = (0..5000)
            .find_map(|_| match sliced.step(&rope, budget) {
                StepResult::Done(result) => Some(result),
                StepResult::Yielded { .. } => None,
            })
            .expect("bounded registry pass must complete");
        assert_eq!(result, pass);
        assert!(pass.spans().windows(2).all(|w| w[0].end <= w[1].start));
        assert!(
            pass.spans()
                .iter()
                .all(|span| source.get(span.range()).is_some())
        );
    }
}
#[test]
fn incremental_edits_undo_redo_and_random_replacements() {
    let mut s = session();
    let mut r = Rope::from_text("@fret(1)\r\ncomponent Demo() {\r\n  text(\"😀\")\r\n}\r\n");
    assert_fresh(&mut s, &r);
    let a = r.find_from("😀", 0).unwrap().start;
    let mut changes = ChangeSet::from_edits(
        r.len_bytes(),
        [
            TextEdit::insert(0, "// 注释\r\n"),
            TextEdit::replace(a, a + 4, "✨\\n"),
            TextEdit::insert(r.len_bytes(), "/*\nend\n*/"),
        ],
    )
    .unwrap();
    for _ in 0..3 {
        let old = r.clone();
        let inverse = r.apply_change_set(&changes).unwrap();
        s.notify_edit(&old, &r, changes.desc());
        assert!(s.tree(&r).is_none());
        assert_fresh(&mut s, &r);
        changes = inverse;
    }
    let mut seed = 12345u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as usize
    };
    let insertions = [
        "/*", "*/", "//", "\r", "\n", "\r\n", "😸", "{", "}", "\"", "", "abc", "r#\"",
    ];
    for _ in 0..80 {
        let old = r.clone();
        let from = r.snap_boundary_floor(random() % (r.len_bytes() + 1));
        let to = r.snap_boundary_ceil(from + random() % 4);
        let edit = TextEdit::replace(from, to, insertions[random() % insertions.len()]);
        let changes = ChangeSet::from_edits(r.len_bytes(), [edit]).unwrap();
        r.apply_change_set(&changes).unwrap();
        s.notify_edit(&old, &r, changes.desc());
        assert_fresh(&mut s, &r);
    }
}
#[test]
fn cooperative_queries_and_interrupted_parse() {
    let source =
        "@fret(1)\r\n".to_owned() + &"component Demo() {\n text(\"é中🙂\\n\")\n}\n".repeat(12);
    let mut r = Rope::from_text(&source);
    let expected = finish(&mut session(), &r);
    let provider = TreeSitterGrammar::fret();
    assert_eq!(
        provider.extract_structural_folds_in_lines(&r, 0..r.line_count()),
        expected.folds()
    );
    let mut stepper = SyntaxStepper::new(&r, &provider);
    assert!(matches!(
        stepper.step(StepBudget::new(1, 4, 2)),
        StepResult::Yielded { .. }
    ));
    assert_eq!(
        stepper.step(StepBudget::UNLIMITED),
        StepResult::Done(expected.clone())
    );
    for budget in [
        StepBudget::new(1, usize::MAX, usize::MAX),
        StepBudget::new(usize::MAX, 3, usize::MAX),
        StepBudget::new(1, 1, 1),
        StepBudget::new(usize::MAX, usize::MAX, 1),
    ] {
        let mut s = session();
        assert!(matches!(
            s.step(&r, StepBudget::new(0, 2, 3)),
            StepResult::Yielded {
                scanned_bytes: 0,
                ..
            }
        ));
        let mut ticks = 0;
        loop {
            ticks += 1;
            assert!(ticks < 5000);
            if let StepResult::Done(actual) = s.step(&r, budget) {
                assert_eq!(actual, expected);
                assert!(!s.tree(&r).unwrap().root_node().has_error());
                break;
            }
        }
        assert!(ticks > 10);
    }
    let mut s = session();
    let old = r.clone();
    s.step(&r, StepBudget::new(1, 1, 1));
    let changes =
        ChangeSet::from_edits(r.len_bytes(), [TextEdit::insert(10, "// interrupted\n")]).unwrap();
    r.apply_change_set(&changes).unwrap();
    s.notify_edit(&old, &r, changes.desc());
    assert_fresh(&mut s, &r);
}
#[test]
fn cst_delimiters_and_strict_parent_expansion() {
    let src = "@fret(1)\ncomponent Demo() {\n// ()\n text(\"[]\")\n text(r#\"{}\"#)\n}\n";
    let r = Rope::from_text(src);
    let mut s = session();
    finish(&mut s, &r);
    assert!(!s.tree(&r).unwrap().root_node().has_error());
    let a = src.find('{').unwrap();
    let b = src.rfind('}').unwrap();
    assert_eq!(s.matching_bracket(&r, a, b - a), Some(b));
    assert_eq!(s.matching_bracket(&r, b, b - a), Some(a));
    assert_eq!(s.matching_bracket(&r, a, b - a - 1), None);
    for at in [
        src.find("// (").unwrap() + 3,
        src.find('[').unwrap(),
        src.find("{}").unwrap(),
    ] {
        assert_eq!(s.matching_bracket(&r, at, 99), None);
    }
    let p = src.find("Demo").unwrap() + 1;
    let mut selection = p..p;
    assert_eq!(
        session().selection_expansion(&r, selection.clone()),
        fret_editor::SelectionExpansion::Pending
    );
    assert_eq!(
        TreeSitterGrammar::fret().expand_selection(&r, selection.clone()),
        selection
    );
    let mut depth = 0;
    while let fret_editor::SelectionExpansion::Expanded(next) =
        s.selection_expansion(&r, selection.clone())
    {
        assert!(
            next.start <= selection.start
                && next.end >= selection.end
                && next.len() > selection.len()
        );
        depth += 1;
        selection = next;
    }
    assert!(depth >= 3);
    assert_eq!(
        s.selection_expansion(&r, selection),
        fret_editor::SelectionExpansion::Exhausted
    );
    let mut view = EditorView::from_text(src);
    view.set_grammar(Box::new(TreeSitterGrammar::fret()));
    view.set_selection(SelectionSet::caret(p));
    view.expand_selection();
    assert_eq!(&src[view.selection().primary().range()], "Demo");
}
#[test]
fn query_validation_and_nested_capture_overrides() {
    let config =
        |src| TreeSitterLanguageConfig::new("fret", "Fret", tree_sitter_fret::LANGUAGE.into(), src);
    assert!(matches!(
        config("(no_such_node)"),
        Err(TreeSitterError::Query("highlights", _))
    ));
    assert!(config("").unwrap().with_folds_query("(").is_err());
    assert!(config("").unwrap().with_brackets_query("(").is_err());
    assert!(config("").unwrap().with_locals_query("(").is_err());
    let grammar = TreeSitterGrammar::new(
        config("(string) @string\n(escape_sequence) @string.escape")
            .unwrap()
            .with_capture_style(
                "@string.escape",
                TreeSitterCaptureStyle::new(Kind::Directive, StyleClass::MetricAffecting),
            ),
    );
    let src = "@fret(1)\nlet x = \"a\\nb\"";
    let mut spans = Vec::new();
    grammar.tokenize_line(src, 0, &mut |span| spans.push(span));
    assert_eq!(spans.len(), 3);
    assert_eq!(&src[spans[1].range()], "\\n");
    assert_eq!(spans[1].kind, Kind::Directive);
    assert_eq!(spans[1].style, StyleClass::MetricAffecting);
}
#[test]
fn large_view_resumes_and_parks() {
    let mut view = EditorView::from_text(&format!(
        "@fret(1)\n{}",
        "component A() {\n text(\"x\")\n}\n".repeat(1500)
    ));
    view.set_grammar(Box::new(TreeSitterGrammar::fret()));
    assert!(view.background_pending());
    let budget = StepBudget::new(64, 4096, 1024);
    let mut ticks = 0;
    while view.advance_background_work(budget) {
        assert!(view.syntax_pass().is_none());
        ticks += 1;
        assert!(ticks < 3000);
    }
    assert!(ticks > 20);
    assert_eq!(view.structural_folds().len(), 1500);
    assert_eq!(view.wake_demand(0), WakeDemand::Parked);
    // Invalidate a running query on an already parsed incremental tree.
    view.insert_text("// before\n", BeforeInputKind::InsertPaste, 1)
        .unwrap();
    assert!(view.advance_background_work(budget));
    assert!(view.syntax_pass().is_none());
    assert!(view.undo().unwrap());
    assert!(!view.advance_background_work(StepBudget::UNLIMITED));
    assert_eq!(
        view.syntax_pass().unwrap(),
        &finish(&mut session(), view.rope())
    );
    assert_eq!(view.wake_demand(0), WakeDemand::Parked);
}
#[test]
fn live_swap_preserves_history_view_state_and_warmed_scroll() {
    let mut view = EditorView::from_text(STUDIO);
    for text in ["// 😀\n", "// next\n"] {
        view.insert_text(text, BeforeInputKind::InsertPaste, 1)
            .unwrap();
    }
    assert!(view.undo().unwrap());
    view.set_selection(SelectionSet::single(SelectionRange::new(2, 7)));
    view.toggle_fold_range(FoldRange::new(15, 18));
    let bounds = Rect::new(0., 0., 300., 180.);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut list = DrawList::new();
    view.prewarm(bounds, &mut cache, &mut list);
    view.set_scroll(30., 48.);
    let state = |view: &EditorView| {
        let doc = view.document().unwrap();
        (
            view.document_key(),
            view.revision(),
            view.rope().id(),
            view.selection().clone(),
            view.viewport().folds().ranges().collect::<Vec<_>>(),
            view.scroll_offset(),
            doc.history().undo_depth(),
            doc.history().redo_depth(),
        )
    };
    let before = state(&view);
    assert!(
        !before.4.is_empty() && before.5.0 > 0. && before.5.1 > 0. && before.6 > 0 && before.7 > 0,
        "{before:?}"
    );
    let original = view.syntax_pass().unwrap().clone();
    view.set_grammar(Box::new(TreeSitterGrammar::fret()));
    assert_eq!(state(&view), before);
    let expected = finish(&mut session(), view.rope());
    assert_ne!(expected.spans(), original.spans());
    assert_ne!(expected.folds(), original.folds());
    assert_eq!(view.syntax_pass(), Some(&expected));
    assert_eq!(view.structural_folds(), expected.folds());
    assert!(view.redo().unwrap());
    assert_eq!(
        view.syntax_pass().unwrap(),
        &finish(&mut session(), view.rope())
    );
    assert!(view.undo().unwrap());
    // Measure the installed CST, including alternating both sides of a real
    // bracket. The original lexer measurement below remains independent.
    let bracket = view.rope().find_from("{", 0).unwrap().start;
    let mut probe = session();
    finish(&mut probe, view.rope());
    let other = probe.matching_bracket(view.rope(), bracket, 16384).unwrap();
    assert_eq!(view.rope().char_at(other), Some('}'));
    view.set_selection(SelectionSet::caret(bracket));
    let mut active = || {
        for i in 0..10 {
            view.move_horizontal(i % 2 == 0, false);
            assert_eq!(
                view.selection().primary().head,
                bracket + usize::from(i % 2 == 0)
            );
            view.set_scroll(5., 48. + i as f64 * 3.);
            list.clear();
            view.paint(bounds, 1., &mut cache, &mut list);
        }
        assert_eq!(view.wake_demand(0), WakeDemand::Parked);
    };
    active();
    active();
    assert_eq!(allocation_counter::measure(active).bytes_total, 0);
    let before = state(&view);
    view.set_grammar(Box::new(FretGrammar));
    assert_eq!(state(&view), before);
    assert_eq!(view.syntax_pass().unwrap().spans(), original.spans());
    let mut scroll = || {
        for i in 0..10 {
            view.set_scroll(5., 48. + i as f64 * 3.);
            list.clear();
            view.paint(bounds, 1., &mut cache, &mut list);
        }
    };
    scroll();
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
    assert_eq!(view.wake_demand(0), WakeDemand::Parked);
}

#[test]
fn fret_fold_kinds_use_logical_lines_and_drop_single_line_regions() {
    use fret_editor::FoldKind;
    let source = "@fret(1)\r\nimport {\r\n Foo,\r\n Bar\r\n} from \"x\"\r\n/* a\r\nb */\r\nlet values = [\r\n 1, 2\r\n]\r\ncomponent Demo() {\r\n col() {\r\n text(\"x\")\r\n }\r\n}\r\n";
    let r = Rope::from_text(source);
    let mut s = session();
    let result = finish(&mut s, &r);
    assert!(!s.tree(&r).unwrap().root_node().has_error());
    let folds: Vec<_> = result
        .folds()
        .iter()
        .map(|f| (f.range.start_line, f.range.end_line, f.kind))
        .collect();
    assert_eq!(
        folds,
        [
            (1, 4, FoldKind::Imports),
            (5, 6, FoldKind::Comment),
            (7, 9, FoldKind::Array),
            (10, 14, FoldKind::Function),
            (11, 13, FoldKind::Block)
        ]
    );
}

#[test]
fn official_sources_have_no_errors_or_missing_nodes() {
    use std::{fs, path::Path};
    fn check(directory: &Path, parser: &mut tree_sitter::Parser) -> usize {
        let mut count = 0;
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                count += check(&path, parser);
            } else if path.extension().is_some_and(|e| e == "fret") {
                let tree = parser.parse(fs::read(&path).unwrap(), None).unwrap();
                let mut cursor = tree.walk();
                loop {
                    let node = cursor.node();
                    assert!(
                        !node.is_missing() && !node.is_error(),
                        "{}: {node:?}",
                        path.display()
                    );
                    if cursor.goto_first_child() {
                        continue;
                    }
                    while !cursor.goto_next_sibling() {
                        if !cursor.goto_parent() {
                            break;
                        }
                    }
                    if cursor.node() == tree.root_node() {
                        break;
                    }
                }
                assert!(!tree.root_node().has_error(), "{}", path.display());
                count += 1;
            }
        }
        count
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_fret::LANGUAGE.into())
        .unwrap();
    assert!(check(&root.join("registries"), &mut parser) >= 262);
    assert!(check(&root.join("examples"), &mut parser) >= 7);
}

#[test]
fn selection_waits_for_mount_local_and_sibling_revisions() {
    use fret_editor::{EditorStore, SettlementMode};
    use std::{cell::RefCell, rc::Rc};
    let source = format!(
        "@fret(1)\ncomponent Demo() {{ text(\"x\") }}\n{}",
        "// padding\n".repeat(4100)
    );
    let p = source.find("Demo").unwrap() + 1;
    let mut store = EditorStore::new();
    let doc = store.open_document(&source, SettlementMode::Standalone);
    let first = store.open_view(doc).unwrap();
    let second = store.open_view(doc).unwrap();
    let store = Rc::new(RefCell::new(store));
    let mut view = EditorView::from_store(store.clone(), first).unwrap();
    view.set_grammar(Box::new(TreeSitterGrammar::fret()));
    view.set_selection(SelectionSet::caret(p));
    for i in 0..3 {
        if i == 1 {
            view.insert_text("a", BeforeInputKind::InsertText, 1)
                .unwrap();
        }
        if i == 2 {
            let mut sibling = EditorView::from_store(store.clone(), second).unwrap();
            sibling.set_selection(SelectionSet::caret(source.len()));
            sibling
                .insert_text("z", BeforeInputKind::InsertText, 2)
                .unwrap();
        }
        let before = view.selection().clone();
        view.expand_selection();
        assert!(view.background_pending());
        assert_eq!(view.selection(), &before);
        assert!(view.advance_background_work(StepBudget::new(1, 32, 1)));
        view.expand_selection();
        assert_eq!(view.selection(), &before);
        assert!(!view.advance_background_work(StepBudget::UNLIMITED));
    }
    let mut expansions = 0;
    loop {
        let old = view.selection().primary().range();
        view.expand_selection();
        let new = view.selection().primary().range();
        if old == new {
            break;
        }
        assert!(new.start <= old.start && new.end >= old.end && new.len() > old.len());
        expansions += 1;
    }
    assert!(expansions >= 3);
}

#[test]
fn interpolation_priority_and_same_header_folds_survive_slicing() {
    use fret_editor::FoldKind;
    let config = TreeSitterLanguageConfig::new(
        "fret",
        "Fret",
        tree_sitter_fret::LANGUAGE.into(),
        tree_sitter_fret::HIGHLIGHTS_QUERY,
    )
    .unwrap()
    .with_capture_style(
        "punctuation.special",
        TreeSitterCaptureStyle::new(Kind::Directive, StyleClass::MetricAffecting),
    )
    .with_folds_query("(node_body) @fold\n(component_body) @fold.function")
    .unwrap();
    let source = "@fret(1)\ncomponent Demo() { col {\n text(f\"{name}\")\n }\n}";
    let rope = Rope::from_text(source);
    let config = std::sync::Arc::new(config);
    let full = finish(&mut TreeSitterSession::new(config.clone()), &rope);
    let mut sliced = TreeSitterSession::new(config);
    let pass = loop {
        if let StepResult::Done(pass) = sliced.step(&rope, StepBudget::new(1, 3, 2)) {
            break pass;
        }
    };
    assert_eq!(pass, full);
    assert_eq!(
        pass.folds(),
        &[fret_editor::StructuralFold::new(1, 4, FoldKind::Function)]
    );
    let start = source.find("{name}").unwrap();
    for at in [start, start + 5] {
        let token = pass.spans_in(at..at + 1).next().unwrap();
        assert_eq!(token.range(), at..at + 1);
        assert_eq!(token.kind, Kind::Directive);
        assert_eq!(token.style, StyleClass::MetricAffecting);
    }
}

#[test]
fn syntax_metrics_reshape_only_the_captured_paragraph() {
    let grammar = |style| {
        TreeSitterGrammar::new(
            TreeSitterLanguageConfig::new(
                "fret",
                "Fret",
                tree_sitter_fret::LANGUAGE.into(),
                "(string) @string",
            )
            .unwrap()
            .with_capture_style(
                "string",
                TreeSitterCaptureStyle::new(Kind::Directive, style),
            ),
        )
    };
    let mut view =
        EditorView::from_text("@fret(1)\ncomponent Demo() {\n text(\"changed\")\n spacer()\n}");
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 680., 300.);
    view.prepare_frame(bounds, &mut cache);
    let before = view.shaped_cache_stats().misses;
    view.set_grammar(Box::new(grammar(StyleClass::PaintOnly)));
    view.prepare_frame(bounds, &mut cache);
    assert_eq!(view.shaped_cache_stats().misses, before);
    view.set_grammar(Box::new(grammar(StyleClass::MetricAffecting)));
    view.prepare_frame(bounds, &mut cache);
    assert_eq!(view.shaped_cache_stats().misses, before + 1);
    view.schedule_background_work();
    assert!(!view.advance_background_work(StepBudget::UNLIMITED));
    view.prepare_frame(bounds, &mut cache);
    assert_eq!(view.shaped_cache_stats().misses, before + 1);
}

#[test]
fn scheduling_a_static_provider_retires_the_previous_session_across_edits() {
    use fret_editor::{HighlightSpan, PlainTextGrammar};
    #[derive(Debug)]
    struct Override;
    impl SyntaxProvider for Override {
        fn id(&self) -> &'static str {
            "override"
        }
        fn name(&self) -> &'static str {
            "Override"
        }
        fn tokenize_line(
            &self,
            line: &str,
            state: u64,
            emit: &mut dyn FnMut(HighlightSpan),
        ) -> u64 {
            PlainTextGrammar.tokenize_line(line, state, emit)
        }
        fn expand_selection(
            &self,
            _: &Rope,
            range: std::ops::Range<usize>,
        ) -> std::ops::Range<usize> {
            range.start..range.end + 1
        }
    }
    let source = format!(
        "@fret(1)\ncomponent Demo() {{\n text(\"x\")\n}}\n{}",
        "// pending\n".repeat(4100)
    );
    let mut view = EditorView::from_text(&source);
    view.set_grammar(Box::new(TreeSitterGrammar::fret()));
    assert!(view.background_pending());
    assert!(view.advance_background_work(StepBudget::new(1, 1, 1)));
    view.schedule_syntax(&Override);
    assert!(view.syntax_pass().is_none() && view.structural_folds().is_empty());
    assert_eq!(view.grammar().id(), "override");
    assert!(!view.advance_background_work(StepBudget::UNLIMITED));
    for i in 0..2 {
        view.set_selection(SelectionSet::caret(20));
        if i == 1 {
            view.insert_text("z", BeforeInputKind::InsertText, 1)
                .unwrap();
            assert!(view.background_pending());
            assert!(!view.advance_background_work(StepBudget::UNLIMITED));
        }
        assert_eq!(view.grammar().id(), "override");
        assert_eq!(
            view.syntax_pass(),
            Some(
                &match SyntaxStepper::new(view.rope(), &Override).step(StepBudget::UNLIMITED) {
                    StepResult::Done(result) => result,
                    _ => panic!(),
                }
            )
        );
        view.expand_selection();
        assert_eq!(view.selection().primary().range().len(), 1);
    }
}

#[test]
fn scope_queries_are_budgeted_rebased_and_pinned_in_a_live_view() {
    use fret_editor::{ScopeHeaderKind as K, StickyScrollLayer};
    let source = format!(
        "@fret(1)\ncomponent Demo() {{\n col() {{\n{} }}\n}}\n",
        "  text(\"scope\")\n".repeat(40)
    );
    let rope = Rope::from_text(&source);
    let mut parser = session();
    let mut pass = finish(&mut parser, &rope);
    let first = pass.scope_headers().headers().next().unwrap();
    assert_eq!(
        (first.header_line, first.end_line, first.kind),
        (1, 44, K::Component)
    );
    let mut next = rope.clone();
    let cs = ChangeSet::from_edits(rope.len_bytes(), [TextEdit::insert(0, "\n")]).unwrap();
    next.apply_change_set(&cs).unwrap();
    pass.map(&next, cs.desc());
    parser.notify_edit(&rope, &next, cs.desc());
    assert_eq!(
        pass.scope_headers(),
        finish(&mut parser, &next).scope_headers()
    );
    let config = || {
        TreeSitterLanguageConfig::new("fret", "Fret", tree_sitter_fret::LANGUAGE.into(), "")
            .unwrap()
    };
    assert!(matches!(
        config().with_scopes_query("("),
        Err(TreeSitterError::Query("scopes", _))
    ));
    for explicit in [false, true] {
        let cfg = config()
            .with_folds_query("(component_declaration) @fold")
            .unwrap();
        let cfg = if explicit {
            cfg.with_scopes_query("(enum_declaration) @scope.type")
                .unwrap()
        } else {
            cfg
        };
        let mut parser = TreeSitterSession::new(cfg.into());
        let inferred = finish(&mut parser, &rope);
        assert_eq!(
            inferred.scope_headers().headers().next(),
            (!explicit).then_some(first)
        );
    }
    let custom = config()
        .with_scopes_query("(component_declaration) @scope.type\n(node_body) @scope")
        .unwrap();
    let mut parser = TreeSitterSession::new(custom.into());
    let mut slices = 0;
    let pass = loop {
        match parser.step(&rope, StepBudget::new(4, 80, 32)) {
            StepResult::Done(pass) => break pass,
            StepResult::Yielded { .. } => {
                slices += 1;
                assert!(slices < 20000);
            }
        }
    };
    assert!(slices > 1);
    assert!(
        pass.scope_headers()
            .headers()
            .map(|s| s.kind)
            .eq([K::Type, K::Block])
    );
    let mut view = EditorView::with_grammar(
        &source,
        Box::new(TreeSitterGrammar::fret()),
        Default::default(),
        Default::default(),
    );
    let layer = StickyScrollLayer::default();
    let observer = layer.handle();
    view.add_layer(layer);
    let layer = observer;
    let bounds = Rect::new(0., 0., 460., 200.);
    let mut cache = TextLayoutCache::with_bundled_fonts();
    view.prepare_frame(bounds, &mut cache);
    view.scroll_line_to_viewport_y(12, 0.);
    let frame = view.prepare_frame(bounds, &mut cache);
    assert!(
        frame
            .overlay_hits()
            .iter()
            .map(|r| layer.decode_hit_action(r.action()).unwrap().header_line)
            .eq([1, 2])
    );
}
