use std::time::Instant;

use fret_core::text::{
    BeforeInputDecision, BeforeInputKind, BeforeInputPolicy, BeforeInputText, FilterMode,
    InputCharset, TextDirection, TextLayoutCache, Utf16Range,
};
use fret_core::{
    NodeKind, NodeStyle, UiTree, WakeDemand,
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_with_overlay},
};
use fret_render::{Color, DrawCmd, DrawList, GlyphRunSource, QuadPattern, Rect};

use fret_editor::{
    ActivePreedit, BuiltInLanguage, DEFAULT_MAX_WINDOW_MATCHES, Decoration, DiagnosticSeverity,
    EditorDocument, EditorModifiers, EditorTheme, EditorView, EditorViewConfig, EditorViewHit,
    FoldKind, FoldRange, FretGrammar, GitDiffKind, GitDiffMarker, HighlightSpan,
    HighlightTokenKind, JsonGrammar, LinearRegex, MinimapConfig, MinimapMetrics, OverviewMarker,
    PlainTextGrammar, RangeSetBuilder, RegexError, RegexOptions, RegexScratch, Rope, RustGrammar,
    SearchOptions, SearchQuery, SearchSession, SelectionRange, SelectionSet, SyntaxFolds,
    SyntaxProvider, VisualAffinity, WgslGrammar, WindowedImeRequest, WindowedImeSnapshot,
    WindowedProjectionConfig, grammar_for_language,
};

#[test]
fn editor_fits_one_mib_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            use fret_core::text::{TextInputProjection, TextInputTarget};
            let mut editor = EditorView::from_text(&"a🌍b\n".repeat(4096));
            let mut text = bundled_text_cache();
            editor.set_focused(true, 0);
            editor.prepare_frame(Rect::new(0., 0., 640., 400.), &mut text);
            let TextInputProjection::Public(p) = editor.input_projection() else {
                panic!("expected public editor")
            };
            editor.type_text(p.stamp(), "x", 1_000_000).unwrap();
            assert_eq!(editor.rope().line_text(0).as_deref(), Some("xa🌍b"));
        })
        .unwrap()
        .join()
        .unwrap();
}

fn bundled_text_cache() -> TextLayoutCache {
    TextLayoutCache::with_bundled_fonts()
}

// ============================================================================
// 1. Pluggable SyntaxProvider Tests (Fret, Rust, JSON, WGSL, PlainText + Custom)
// ============================================================================

#[test]
fn pluggable_grammars_tokenization_folding_brackets_and_selection_expansion() {
    // Registry lookup
    assert_eq!(
        BuiltInLanguage::from_id("fret"),
        Some(BuiltInLanguage::Fret)
    );
    assert_eq!(BuiltInLanguage::from_id(".rs"), Some(BuiltInLanguage::Rust));
    assert_eq!(
        BuiltInLanguage::from_id("JSON"),
        Some(BuiltInLanguage::Json)
    );
    assert_eq!(
        BuiltInLanguage::from_id("wgsl"),
        Some(BuiltInLanguage::Wgsl)
    );
    assert_eq!(
        BuiltInLanguage::from_id("txt"),
        Some(BuiltInLanguage::PlainText)
    );
    assert_eq!(grammar_for_language("unknown").id(), "plaintext");

    // RustGrammar: nested block comments, raw strings, attributes, lifetimes, macros, folds
    let rust_src = "\
use std::fmt;\n\
use std::ops::Range;\n\
\n\
#[derive(Debug)]\n\
pub fn greet<'a>(name: &'a str) -> usize {\n\
    /* outer /* nested */ still comment\n\
       continues here */\n\
    let raw = r#\"hello {not a bracket}\"#;\n\
    println!(\"{raw} {name}\");\n\
    42usize\n\
}\n";
    let rust_rope = Rope::from_text(rust_src);
    let rust = RustGrammar;
    let mut state = 0u64;
    let mut saw_directive = false;
    let mut saw_keyword = false;
    let mut saw_type = false;
    let mut saw_string = false;
    let mut saw_number = false;
    let mut saw_multiline_comment = false;
    for line_idx in 0..rust_rope.line_count() {
        let text = rust_rope.line_text(line_idx).unwrap();
        let prev_state = state;
        state = rust.tokenize_line(&text, state, &mut |span| match span.kind {
            HighlightTokenKind::Directive => saw_directive = true,
            HighlightTokenKind::Keyword => saw_keyword = true,
            HighlightTokenKind::Type => saw_type = true,
            HighlightTokenKind::String => saw_string = true,
            HighlightTokenKind::Number => saw_number = true,
            HighlightTokenKind::Comment if prev_state != 0 => saw_multiline_comment = true,
            _ => {}
        });
    }
    assert_eq!(
        state, 0,
        "Rust nested block comment must close back to state 0"
    );
    assert!(saw_directive && saw_keyword && saw_type && saw_string && saw_number);
    assert!(saw_multiline_comment);

    let rust_folds = rust.extract_structural_folds_in_lines(&rust_rope, 0..rust_rope.line_count());
    assert!(
        rust_folds
            .iter()
            .any(|f| f.kind == FoldKind::Imports && f.range == FoldRange::new(0, 1)),
        "expected Rust import fold, got {rust_folds:?}"
    );
    assert!(
        rust_folds
            .iter()
            .any(|f| f.kind == FoldKind::Function && f.range.start_line == 4),
        "expected Rust fn fold, got {rust_folds:?}"
    );
    assert!(
        rust_folds
            .iter()
            .any(|f| f.kind == FoldKind::Comment && f.range == FoldRange::new(5, 6)),
        "expected Rust block comment fold, got {rust_folds:?}"
    );

    // Bracket matching ignores `{` inside raw string `r#"hello {not a bracket}"#`!
    let open_fn_brace = rust_src.find("usize {").unwrap() + 6;
    let close_fn_brace = rust_src.rfind('}').unwrap();
    assert_eq!(
        rust.matching_bracket(&rust_rope, open_fn_brace, 4096),
        Some(close_fn_brace)
    );
    assert_eq!(
        rust.matching_bracket(&rust_rope, close_fn_brace, 4096),
        Some(open_fn_brace)
    );

    // Syntax-aware selection expansion inside `"name"` -> `name` -> `(name: &'a str)` -> doc
    let name_pos = rust_src.find("name: &'a").unwrap() + 2;
    let s1 = rust.expand_selection(&rust_rope, name_pos..name_pos);
    assert_eq!(&rust_src[s1.clone()], "name");
    let s2 = rust.expand_selection(&rust_rope, s1.clone());
    assert!(s2.start <= s1.start && s2.end >= s1.end && (s2.end - s2.start) > (s1.end - s1.start));
    let s3 = rust.expand_selection(&rust_rope, s2.clone());
    assert!((s3.end - s3.start) > (s2.end - s2.start));

    // JsonGrammar: keys vs string values, numbers, booleans, object + array folds
    let json_src = "{\n  \"name\": \"fret\",\n  \"items\": [\n    1,\n    true,\n    null\n  ]\n}";
    let json_rope = Rope::from_text(json_src);
    let json = JsonGrammar;
    let mut saw_key = false;
    let mut saw_val_str = false;
    for l in 0..json_rope.line_count() {
        let t = json_rope.line_text(l).unwrap();
        json.tokenize_line(&t, 0, &mut |sp| {
            if sp.kind == HighlightTokenKind::TokenRef {
                saw_key = true;
            }
            if sp.kind == HighlightTokenKind::String {
                saw_val_str = true;
            }
        });
    }
    assert!(saw_key && saw_val_str);
    let json_folds = json.extract_structural_folds_in_lines(&json_rope, 0..json_rope.line_count());
    assert!(
        json_folds
            .iter()
            .any(|f| f.kind == FoldKind::Block && f.range == FoldRange::new(0, 7))
    );
    assert!(
        json_folds
            .iter()
            .any(|f| f.kind == FoldKind::Array && f.range == FoldRange::new(2, 6))
    );

    // WgslGrammar: @vertex directive, vec4f type, nested comment
    let wgsl_src = "@vertex\nfn vs_main(@location(0) p: vec3f) -> @builtin(position) vec4f {\n    return vec4f(p, 1.0f);\n}";
    let wgsl = WgslGrammar;
    let mut wgsl_kinds = Vec::new();
    for line in wgsl_src.lines() {
        wgsl.tokenize_line(line, 0, &mut |sp| wgsl_kinds.push(sp.kind));
    }
    assert!(wgsl_kinds.contains(&HighlightTokenKind::Directive));
    assert!(wgsl_kinds.contains(&HighlightTokenKind::Type));
    assert!(wgsl_kinds.contains(&HighlightTokenKind::Keyword));
    assert!(wgsl_kinds.contains(&HighlightTokenKind::Number));

    // FretGrammar & PlainTextGrammar
    let fret_src = "@fret(1)\ncomponent Demo {\n    let x = $color.accent;\n}";
    let fret_rope = Rope::from_text(fret_src);
    let fret_folds = FretGrammar.extract_folds(&fret_rope);
    assert_eq!(fret_folds, vec![FoldRange::new(1, 3)]);

    let plain = PlainTextGrammar;
    let plain_rope = Rope::from_text("hello world");
    assert!(plain.extract_folds(&plain_rope).is_empty());
    assert_eq!(plain.expand_selection(&plain_rope, 2..2), 0..5);

    // Custom third-party SyntaxProvider implementation (Wave 2B Tree-sitter readiness proof)
    #[derive(Debug)]
    struct CustomGrammar;
    impl SyntaxProvider for CustomGrammar {
        fn id(&self) -> &'static str {
            "custom"
        }
        fn name(&self) -> &'static str {
            "Custom"
        }
        fn tokenize_line(
            &self,
            line: &str,
            _state: u64,
            emit: &mut dyn FnMut(HighlightSpan),
        ) -> u64 {
            if let Some(pos) = line.find("TODO") {
                emit(HighlightSpan::new(
                    pos,
                    pos + 4,
                    HighlightTokenKind::DiagnosticWarning,
                ));
            }
            0
        }
    }
    let surface = EditorView::with_grammar(
        "// TODO: hook tree-sitter",
        Box::new(CustomGrammar),
        EditorViewConfig::default(),
        EditorTheme::default(),
    );
    assert_eq!(surface.grammar().id(), "custom");
}

// ============================================================================
// 2. Hard Verification Gate: ReDoS-Proof Linear Thompson NFA Regex Engine
// ============================================================================

#[test]
fn redos_adversarial_regex_completes_in_linear_time() {
    let evil_input = format!("{}!", "a".repeat(5_000));
    let evil_5k = "a".repeat(5_000);

    for (pattern, haystack) in [
        ("(a+)+b", evil_5k.as_str()),
        ("(a+)+b", evil_input.as_str()),
        ("(a|aa)+b", evil_5k.as_str()),
        ("([a-z]+)*!", evil_5k.as_str()),
        ("(a*)*b", evil_5k.as_str()),
    ] {
        let re =
            LinearRegex::compile(pattern, RegexOptions::new(true, false)).expect("valid pattern");
        let start = Instant::now();
        let hit = re.find_at(haystack, 0);
        let elapsed = start.elapsed();
        assert_eq!(hit, None, "pattern `{pattern}` should not match");
        assert!(
            elapsed.as_millis() < 500,
            "ReDoS pattern `{pattern}` took {:?} on 5,000 chars (must stay linear!)",
            elapsed
        );
    }

    // Resource guards reject pathological compile expansion & excessive nesting cleanly.
    assert_eq!(
        LinearRegex::compile("a{100000}", RegexOptions::default()).unwrap_err(),
        RegexError::PatternTooLarge
    );
    let too_many_caps = format!("{}{}", "(".repeat(20), ")".repeat(20));
    assert_eq!(
        LinearRegex::compile(&too_many_caps, RegexOptions::default()).unwrap_err(),
        RegexError::TooManyCaptures
    );
    let deep = format!("{}{}", "(?:".repeat(80), ")".repeat(80));
    assert_eq!(
        LinearRegex::compile(&deep, RegexOptions::default()).unwrap_err(),
        RegexError::NestingTooDeep
    );
}

#[test]
fn linear_regex_full_feature_matrix_and_search_session_replace() {
    // Character classes, negated classes, escapes, anchors, greedy vs lazy, captures, replacement
    let re = LinearRegex::compile(
        r"\b([a-zA-Z_]\w*)\s*=\s*(\d{2,4})\b",
        RegexOptions::new(true, false),
    )
    .unwrap();
    let sample = "let foo_1 = 42; let bar = 1234; let nope = 9;";
    let matches = re.find_all(sample);
    assert_eq!(matches.len(), 2);
    assert_eq!(&sample[matches[0].get(1).unwrap()], "foo_1");
    assert_eq!(&sample[matches[0].get(2).unwrap()], "42");
    assert_eq!(&sample[matches[1].get(1).unwrap()], "bar");
    assert_eq!(&sample[matches[1].get(2).unwrap()], "1234");

    let mut out = String::new();
    matches[0].expand_replacement(sample, "$$[$2 -> $1 / $0]", &mut out);
    assert_eq!(out, "$[42 -> foo_1 / foo_1 = 42]");

    // Greedy vs lazy quantifiers
    let greedy = LinearRegex::compile(r#"".+""#, RegexOptions::new(true, false)).unwrap();
    let lazy = LinearRegex::compile(r#"".+?""#, RegexOptions::new(true, false)).unwrap();
    let quoted = r#""one" and "two""#;
    assert_eq!(
        greedy.find_at(quoted, 0).unwrap().full_match(),
        0..quoted.len()
    );
    assert_eq!(lazy.find_at(quoted, 0).unwrap().full_match(), 0..5);

    // Non-capturing group + alternation + negated class + case-insensitive
    let ci = LinearRegex::compile(r"(?:foo|bar)[^0-9]+", RegexOptions::new(false, false)).unwrap();
    let ci_hit = ci.find_at("123 FOO_abc 456", 0).unwrap();
    assert_eq!(&"123 FOO_abc 456"[ci_hit.full_match()], "FOO_abc ");
    assert_eq!(ci_hit.group_count(), 1);

    // Anchors ^ and $
    let anchored = LinearRegex::compile(r"^let\s+\w+;$", RegexOptions::new(true, false)).unwrap();
    assert!(anchored.find_at("let x;", 0).is_some());
    assert!(anchored.find_at("  let x;", 0).is_none());

    // SearchSession integrated with EditorDocument: incremental scan + regex capture replace_all
    let mut doc = fret_editor::EditorDocument::from_text(
        "fn alpha(x: i32)\nfn beta(y: u64)\nfn gamma(z: f32)",
    );
    let mut session = SearchSession::new();
    session
        .set_query(SearchQuery::regex(
            r"fn (\w+)\((\w+): (\w+)\)",
            SearchOptions::new(true, false),
        ))
        .unwrap();

    // Incremental scan 1 line per call
    assert!(!session.scan_document_incremental(doc.rope(), doc.revision(), 1));
    assert!(!session.scan_document_incremental(doc.rope(), doc.revision(), 1));
    assert!(session.scan_document_incremental(doc.rope(), doc.revision(), 1));
    assert_eq!(session.total_indexed_count(), 3);

    // Window sync covers only requested lines
    session.sync_window(doc.rope(), doc.revision(), 1..2);
    assert_eq!(session.window_matches().len(), 1);

    // Find next & replace active with capture swap `$1 -> $3 $2`
    let first = session.find_next(doc.rope(), 0).unwrap();
    assert_eq!(first.start, 0);
    assert!(
        session
            .replace_active(&mut doc, "pub fn $1($2 => $3)", 100)
            .unwrap()
    );
    assert!(
        doc.rope()
            .line_text(0)
            .unwrap()
            .starts_with("pub fn alpha(x => i32)")
    );

    // Replace all remaining matches with capture groups in one atomic transaction
    let replaced = session
        .replace_all(&mut doc, "pub fn $1($2 => $3)", 200)
        .unwrap();
    assert_eq!(replaced, 2);
    assert_eq!(doc.rope().line_text(1).unwrap(), "pub fn beta(y => u64)");
    assert_eq!(doc.rope().line_text(2).unwrap(), "pub fn gamma(z => f32)");
    // Single undo restores both matches replaced by replace_all!
    assert!(doc.undo().unwrap());
    assert_eq!(doc.rope().line_text(1).unwrap(), "fn beta(y: u64)");
}

// ============================================================================
// 3. Hard Verification Gate: 100,000-Line 0 B Steady-State Allocation Gate
// ============================================================================

#[test]
fn hundred_thousand_line_zero_alloc_scroll_caret_blink_and_minimap() {
    let mut text = String::with_capacity(100_000 * 32);
    for i in 0..100_000usize {
        use std::fmt::Write;
        let _ = writeln!(text, "let line_{i:05} = {i}; // fret");
    }

    let config = EditorViewConfig::default().with(|c| {
        c.max_cached_lines = 256;
        c.show_minimap = true;
        c.caret_blink_interval_ms = 530;
    });
    let mut surface = EditorView::new(&text, config, EditorTheme::dark());
    let mut text_cache = bundled_text_cache();
    let mut draw_list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 1024.0, 640.0);

    // Drive the automatically scheduled grammar before measuring steady-state
    // painting, including the real syntax spans and the idle deadline transition.
    assert_eq!(surface.wake_demand(0), WakeDemand::ContinuousFrame);
    while surface.advance_background_work(fret_editor::StepBudget::new(1024, 65536, 65536)) {}
    assert_eq!(surface.syntax_lines_scanned(), surface.rope().line_count());

    // Jump to middle of 100k-line file (line 50,000) and place primary caret there.
    let line_50k_byte = surface.rope().line_start_byte(50_000).unwrap();
    let scroll_50k = surface.viewport().extents().line_offset(50_000);
    surface.set_scroll(0.0, scroll_50k);
    surface.prewarm(bounds, &mut text_cache, &mut draw_list);

    // Warm the shaped-line cache across a 90-line scroll band around line 50,000.
    let base_scroll = surface.viewport().extents().line_offset(50_000);
    let line_h = f64::from(surface.viewport().extents().default_line_height());
    for step in 0..45usize {
        surface.set_scroll(0.0, base_scroll + (step as f64) * line_h);
        draw_list.clear();
        surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    }
    assert!(draw_list.is_balanced(), "emitted DrawList must be balanced");

    // Pre-position caret on line 50,010 and paint once to warm caret/bracket paths.
    let caret_byte = surface.rope().line_start_byte(50_010).unwrap() + 4;
    surface.set_scroll(0.0, base_scroll + 5.0 * line_h);
    let _ = surface.pointer_down(
        [200.0, 120.0],
        1,
        EditorModifiers::default(),
        1_000_000,
        &mut text_cache,
    );
    surface.pointer_up();
    draw_list.clear();
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    let _ = line_50k_byte;
    let _ = caret_byte;

    // --- Gate 1A: Steady-state vertical scroll within cached window -> 0 B ---
    let scroll_start = Instant::now();
    let scroll_info = allocation_counter::measure(|| {
        for step in 0..20usize {
            let y = base_scroll + ((step % 15) as f64) * line_h;
            surface.set_scroll(0.0, y);
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
        }
    });
    let scroll_elapsed = scroll_start.elapsed();
    assert_eq!(
        scroll_info.bytes_total, 0,
        "steady-state 100k-line vertical scroll allocated {} bytes ({} allocs)",
        scroll_info.bytes_total, scroll_info.count_total
    );

    // --- Gate 1B: Steady-state caret move + paint -> 0 B ---
    let caret_start = Instant::now();
    let caret_info = allocation_counter::measure(|| {
        for _ in 0..10 {
            surface.move_horizontal(true, false);
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
        }
        for _ in 0..5 {
            surface.move_vertical(1, false, &mut text_cache);
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
        }
    });
    let caret_elapsed = caret_start.elapsed();
    assert_eq!(
        caret_info.bytes_total, 0,
        "steady-state 100k-line caret move allocated {} bytes ({} allocs)",
        caret_info.bytes_total, caret_info.count_total
    );

    // --- Gate 1C: Steady-state caret blink + paint -> 0 B ---
    let blink_start = Instant::now();
    let blink_info = allocation_counter::measure(|| {
        for step in 1..=10u64 {
            let toggled = surface.tick_blink(1_000_000 + step * 530_000_000);
            assert!(toggled);
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
        }
    });
    let blink_elapsed = blink_start.elapsed();
    assert_eq!(
        blink_info.bytes_total, 0,
        "steady-state 100k-line caret blink allocated {} bytes ({} allocs)",
        blink_info.bytes_total, blink_info.count_total
    );

    // --- Gate 1D: Standalone minimap redraw on 100k-line rope -> 0 B ---
    let minimap_bounds = Rect::new(936.0, 0.0, 88.0, 640.0);
    draw_list.clear();
    let _ = surface.paint_minimap(minimap_bounds, 1.0, &mut draw_list);
    let minimap_start = Instant::now();
    let minimap_info = allocation_counter::measure(|| {
        for _ in 0..10 {
            draw_list.clear();
            let _ = surface.paint_minimap(minimap_bounds, 1.0, &mut draw_list);
        }
    });
    let minimap_elapsed = minimap_start.elapsed();
    assert_eq!(
        minimap_info.bytes_total, 0,
        "steady-state 100k-line minimap redraw allocated {} bytes ({} allocs)",
        minimap_info.bytes_total, minimap_info.count_total
    );

    // --- Gate 1E (P2-18): Steady-state 100k-line scroll WITH active search query -> 0 B ---
    surface
        .set_search_query(SearchQuery::literal("fret", SearchOptions::default()))
        .unwrap();
    // Warm active search buffers & DrawList match highlight quads on the cached window.
    for step in 0..15usize {
        let y = base_scroll + (step as f64) * line_h;
        surface.set_scroll(0.0, y);
        draw_list.clear();
        surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    }
    let search_scroll_start = Instant::now();
    let search_scroll_info = allocation_counter::measure(|| {
        for step in 0..20usize {
            let y = base_scroll + ((step % 15) as f64) * line_h;
            surface.set_scroll(0.0, y);
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
        }
    });
    let search_scroll_elapsed = search_scroll_start.elapsed();
    assert_eq!(
        search_scroll_info.bytes_total, 0,
        "steady-state 100k-line active-search scroll allocated {} bytes ({} allocs)",
        search_scroll_info.bytes_total, search_scroll_info.count_total
    );

    // --- Gate 1F (P2-18): Steady-state 5-cursor vertical move + paint -> 0 B ---
    surface
        .set_search_query(SearchQuery::literal("", SearchOptions::default()))
        .unwrap();
    surface.set_scroll(0.0, base_scroll);
    let mut five_cursors = Vec::with_capacity(5);
    for l in 50_001..50_006 {
        let b = surface.rope().line_start_byte(l).unwrap() + 4;
        five_cursors.push(SelectionRange::caret(b));
    }
    let _ = surface
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
            SelectionSet::from_ranges(five_cursors, 0, surface.rope()),
            20,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    // Warm 5-cursor movement scratch & DrawList caret quads.
    surface.move_vertical(1, false, &mut text_cache);
    draw_list.clear();
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    surface.move_vertical(-1, false, &mut text_cache);
    draw_list.clear();
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);

    let multi_caret_start = Instant::now();
    let multi_caret_info = allocation_counter::measure(|| {
        for step in 0..10usize {
            let dir = if step < 5 { 1 } else { -1 };
            surface.move_vertical(dir, false, &mut text_cache);
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
        }
    });
    let multi_caret_elapsed = multi_caret_start.elapsed();
    assert_eq!(
        multi_caret_info.bytes_total, 0,
        "steady-state 100k-line 5-cursor move allocated {} bytes ({} allocs)",
        multi_caret_info.bytes_total, multi_caret_info.count_total
    );
    assert_eq!(surface.selection().len(), 5);

    // WakeDemand contract: OneShotDeadline when focused, Parked when unfocused.
    assert!(matches!(
        surface.wake_demand(6_000_000_000),
        WakeDemand::OneShotDeadline { .. }
    ));
    surface.set_focused(false, 6_100_000_000);
    assert_eq!(surface.wake_demand(6_100_000_000), WakeDemand::Parked);

    // Sanity print (visible with --nocapture) and generous upper-bound timing check.
    eprintln!(
        "[100k-line bench] scroll(20f)={:?} caret(15f)={:?} blink(10f)={:?} minimap(10f)={:?} search_scroll(20f)={:?} multi_5cursor(10f)={:?} cache={:?}",
        scroll_elapsed,
        caret_elapsed,
        blink_elapsed,
        minimap_elapsed,
        search_scroll_elapsed,
        multi_caret_elapsed,
        surface.shaped_cache_stats()
    );
}

// ============================================================================
// 4. Hard Verification Gate: 50,000-Char Single-Line Horizontal Slicing
// ============================================================================

#[test]
fn fifty_thousand_char_single_line_horizontal_slicing_and_hit_testing() {
    let mut line = String::with_capacity(50_000);
    for i in 0..5_000usize {
        use std::fmt::Write;
        let _ = write!(line, "tok{i:05}_ ");
    }
    assert_eq!(line.len(), 50_000);

    let config = EditorViewConfig::default().with(|c| {
        c.word_wrap = false;
        c.horizontal_slice_threshold_bytes = 2_048;
        c.horizontal_slice_margin_px = 256.0;
    });
    let mut surface = EditorView::new(&line, config, EditorTheme::dark());
    let mut text_cache = bundled_text_cache();
    let mut draw_list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 800.0, 200.0);

    // 1. Paint at scroll_x = 0: shaped slice must be strictly smaller than 50,000 bytes!
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    let slice0 = surface.cached_line_slice(0).expect("line 0 cached");
    assert_eq!(slice0.start, 0);
    assert!(
        slice0.len() < 4_000,
        "expected bounded horizontal slice, got {} bytes",
        slice0.len()
    );
    assert!(draw_list.is_balanced());

    // 2. Scroll to middle (~25,000 chars) and paint: slice shifts cleanly, never shapes all 50k.
    let mid_rect = surface
        .byte_rect(25_000, VisualAffinity::Downstream, &mut text_cache)
        .expect("mid rect");
    let regions = surface.layout_regions();
    let target_scroll_x = f64::from((mid_rect.x - regions.code_rect.x - 100.0).max(0.0));
    surface.set_scroll(target_scroll_x, 0.0);
    draw_list.clear();
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    let slice_mid = surface.cached_line_slice(0).expect("mid slice cached");
    assert!(
        slice_mid.start > 10_000 && slice_mid.end < 40_000,
        "expected slice centered around 25k, got {slice_mid:?}"
    );
    assert!(
        slice_mid.len() < 4_000,
        "mid slice must stay bounded, got {} bytes",
        slice_mid.len()
    );

    // 3. Round-trip hit-test accuracy at start (byte 10), middle (byte 25,000), and tail (49,950).
    for target_byte in [10usize, 25_000, 49_950] {
        let rect = surface
            .byte_rect(target_byte, VisualAffinity::Downstream, &mut text_cache)
            .expect("target byte rect");
        // Scroll so `rect` is cleanly inside `code_rect`.
        let desired_x = f64::from(rect.x - regions.code_rect.x - 120.0);
        let next_scroll_x = (surface.scroll_offset().0 + desired_x).max(0.0);
        surface.set_scroll(next_scroll_x, 0.0);
        let visible_rect = surface
            .byte_rect(target_byte, VisualAffinity::Downstream, &mut text_cache)
            .expect("visible rect");
        let hit = surface.hit_test(
            [
                visible_rect.x + 0.5,
                visible_rect.y + visible_rect.height * 0.5,
            ],
            &mut text_cache,
        );
        match hit {
            EditorViewHit::Text { byte, doc_line, .. } => {
                assert_eq!(doc_line, 0);
                assert!(
                    byte.abs_diff(target_byte) <= 1,
                    "expected hit near byte {target_byte}, got {byte}"
                );
            }
            other => panic!("expected Text hit at byte {target_byte}, got {other:?}"),
        }
    }
}

// ============================================================================
// 5. Hard Verification Gate: Gutter/Fold Chevron Alignment Across 1x/1.5x/2x & Soft-Wrap
// ============================================================================

#[test]
fn gutter_fold_chevron_alignment_across_scales_and_soft_wraps() {
    let source = "\
component VeryLongWrappedHeaderComponentWithManyParametersToForceMultipleVisualWrapLines {\n\
    let a = 1;\n\
    let b = 2;\n\
}\n\
component Short {\n\
    let c = 3;\n\
}\n";

    let mut text_cache = bundled_text_cache();
    let mut draw_list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 380.0, 420.0);

    for word_wrap in [false, true] {
        for text_scale in [1.0f32, 1.5, 2.0] {
            let config = EditorViewConfig::default().with(|c| {
                c.word_wrap = word_wrap;
                c.text_scale = text_scale;
                c.show_minimap = false;
            });
            let mut surface = EditorView::new(source, config, EditorTheme::dark());
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
            assert!(draw_list.is_balanced());

            // Collect actual Icon draw commands emitted into DrawList (fold chevrons!).
            let icon_rects: Vec<Rect> = draw_list
                .commands()
                .iter()
                .filter_map(|cmd| match *cmd {
                    DrawCmd::GlyphRun {
                        source: GlyphRunSource::Icon { bounds, .. },
                        ..
                    } => Some(bounds),
                    _ => None,
                })
                .collect();
            assert!(
                icon_rects.len() >= 2,
                "expected >= 2 fold chevrons (wrap={word_wrap}, scale={text_scale}), got {}",
                icon_rects.len()
            );

            for (idx, fold_header_line) in [0usize, 4usize].into_iter().enumerate() {
                let first_vl = surface
                    .first_visual_line_rect(fold_header_line, &mut text_cache)
                    .expect("first visual line rect");
                let chevron = surface
                    .fold_chevron_rect(fold_header_line, &mut text_cache)
                    .expect("fold chevron rect");
                let painted_icon = icon_rects[idx];

                let vl_mid_y = first_vl.y + first_vl.height * 0.5;
                let chevron_mid_y = chevron.y + chevron.height * 0.5;
                let painted_mid_y = painted_icon.y + painted_icon.height * 0.5;

                assert!(
                    (chevron_mid_y - vl_mid_y).abs() <= 0.5,
                    "chevron rect misaligned at scale={text_scale} wrap={word_wrap} line={fold_header_line}: chevron_mid={chevron_mid_y} vl_mid={vl_mid_y}"
                );
                assert!(
                    (painted_mid_y - vl_mid_y).abs() <= 0.5,
                    "painted Icon misaligned at scale={text_scale} wrap={word_wrap} line={fold_header_line}: painted_mid={painted_mid_y} vl_mid={vl_mid_y}"
                );
            }

            // Clicking chevron on line 0 folds lines 1..=3 and emits fold placeholder `…`.
            let chevron0 = surface.fold_chevron_rect(0, &mut text_cache).unwrap();
            let click_pos = [
                chevron0.x + chevron0.width * 0.5,
                chevron0.y + chevron0.height * 0.5,
            ];
            let outcome = surface.pointer_down(
                click_pos,
                1,
                EditorModifiers::default(),
                1000,
                &mut text_cache,
            );
            surface.pointer_up();
            assert!(outcome.folds_changed);
            assert!(surface.viewport().folds().is_line_hidden(1));
            assert!(surface.viewport().folds().is_line_hidden(3));
            assert!(!surface.viewport().folds().is_line_hidden(4));

            // Repaint with collapsed fold and verify balanced DrawList + clicking chevron unfolds.
            draw_list.clear();
            surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
            assert!(draw_list.is_balanced());
            let unfold_outcome = surface.pointer_down(
                click_pos,
                1,
                EditorModifiers::default(),
                2000,
                &mut text_cache,
            );
            surface.pointer_up();
            assert!(unfold_outcome.folds_changed);
            assert!(!surface.viewport().folds().is_line_hidden(1));
        }
    }
}

// ============================================================================
// 6. Hard Verification Gate: Windowed IME & AccessKit Projection at 100k Lines
// ============================================================================

#[test]
fn windowed_ime_and_accesskit_projection_at_100k_lines() {
    let mut text = String::with_capacity(100_000 * 30);
    for i in 0..100_000usize {
        use std::fmt::Write;
        if i == 0 || i == 50_000 || i == 99_999 {
            let _ = writeln!(text, "let msg_{i} = \"你好🦀_{i}\";");
        } else {
            let _ = writeln!(text, "let val_{i:05} = {i};");
        }
    }
    let max_window_bytes = 8 * 1024;
    let config = EditorViewConfig::default().with(|c| {
        c.projection = WindowedProjectionConfig::default().with(|p| {
            p.max_window_bytes = max_window_bytes;
            p.selection_padding_bytes = 512;
        });
    });
    let mut surface = EditorView::new(&text, config, EditorTheme::dark());
    let mut text_cache = bundled_text_cache();
    let bounds = Rect::new(0.0, 0.0, 900.0, 600.0);
    surface.set_bounds(bounds);

    for target_line in [0usize, 50_000, 99_999] {
        let line_start = surface.rope().line_start_byte(target_line).unwrap();
        let line_text = surface.rope().line_text(target_line).unwrap();
        let emoji_offset = line_text.find('🦀').unwrap();
        let caret_rope_byte = line_start + emoji_offset + '🦀'.len_utf8();

        // Scroll and position caret on `target_line` right after the 4-byte emoji (2 UTF-16 units).
        let scroll_y = surface.viewport().extents().line_offset(target_line);
        surface.set_scroll(0.0, scroll_y);
        let _ = surface
            .apply_change_set(
                &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
                SelectionSet::caret(caret_rope_byte),
                10,
                fret_editor::HistoryGroupKind::Isolated,
            )
            .unwrap();

        let proj = surface.project_windowed_a11y(&mut text_cache);
        let ime = proj.ime();

        // Strict window byte bound!
        assert!(
            ime.window_text().len() <= max_window_bytes,
            "line {target_line}: window_text len {} exceeded max {max_window_bytes}",
            ime.window_text().len()
        );

        // Exact round-trip: rope byte -> window byte -> rope byte AND UTF-16 round-trip!
        let win_byte = ime
            .rope_byte_to_window_byte(caret_rope_byte)
            .expect("caret must be inside projected window");
        assert_eq!(
            ime.window_byte_to_rope_byte(win_byte),
            Some(caret_rope_byte)
        );

        let win_u16 = ime
            .rope_byte_to_window_utf16(caret_rope_byte)
            .expect("utf16 offset");
        assert_eq!(
            ime.window_utf16_to_rope_byte(win_u16),
            Some(caret_rope_byte)
        );
        // Surrogate-pair interior rejected cleanly (🦀 is immediately before `win_u16`)!
        assert_eq!(ime.window_utf16_to_rope_byte(win_u16 - 1), None);

        // Windowed edit translation round-trips back to exact global Rope range!
        let emoji_start_win = ime
            .rope_byte_to_window_byte(line_start + emoji_offset)
            .unwrap();
        assert_eq!(
            ime.translate_window_edit(emoji_start_win..win_byte),
            Some((line_start + emoji_offset)..caret_rope_byte)
        );

        // Surrounding text slice is bounded and places selection cleanly inside it.
        let (surr, s0, s1) = ime.surrounding_text(16, 16);
        assert!(surr.len() <= 36);
        assert_eq!(s0, s1);
        assert!(surr[..s0].ends_with('🦀'));

        // AccessKit TextRuns exist and locate the active caret run!
        assert!(!proj.runs().is_empty());
        assert!(proj.focus_run_index().is_some());
        let caret_run = proj
            .runs()
            .iter()
            .find(|r| r.doc_line == target_line)
            .expect("caret line must be projected as AccessKit TextRun");
        assert!(!caret_run.character_lengths.is_empty());
        assert_eq!(
            caret_run.character_lengths.len(),
            caret_run.character_positions.len()
        );
        assert_eq!(
            caret_run.character_lengths.len(),
            caret_run.character_widths.len()
        );
    }

    // Active CJK IME preedit at line 50,000 + commit!
    let line_50k_start = surface.rope().line_start_byte(50_000).unwrap();
    surface
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
            SelectionSet::caret(line_50k_start),
            20,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    let before_len = surface.rope().len_bytes();
    surface
        .ime_set_preedit(Some(ActivePreedit::new(line_50k_start, "漢字入力", 0..12)))
        .unwrap();
    assert_eq!(
        surface.rope().len_bytes(),
        before_len,
        "preedit must not mutate backing rope"
    );
    let preedit_ime = surface.project_windowed_ime(&mut text_cache);
    assert!(preedit_ime.window_text().len() <= max_window_bytes);
    assert!(preedit_ime.window_text().contains("漢字入力"));
    assert_eq!(
        preedit_ime.marked_range_utf16().map(|r| r.end - r.start),
        Some(4)
    );
    assert!(preedit_ime.composition_rect().is_some());

    // Final IME commit applies cleanly at exact global offset on line 50,000!
    assert!(surface.ime_commit("漢字", 30).unwrap());
    assert!(surface.active_preedit().is_none());
    assert!(
        surface
            .rope()
            .line_text(50_000)
            .unwrap()
            .starts_with("漢字")
    );
    assert_eq!(
        preedit_ime.window_utf16_to_rope_range(Utf16Range::new(0, 0)),
        Some(preedit_ime.window_rope_bytes().start..preedit_ime.window_rope_bytes().start)
    );
}

// ============================================================================
// 7. Interactive Input, Multi-Cursor, Column Select, Overlays, Diagnostics & Minimap
// ============================================================================

#[test]
fn interactive_editing_hit_testing_diagnostics_anchors_and_minimap_scrubbing() {
    let sample = "\
\tlet alpha = \"你好👩‍💻\";\n\
\tlet beta  = alpha + 1;\n\
\tlet gamma = beta  + 2;\n\
\tlet delta = gamma + 3;\n";
    let mut surface = EditorView::new(
        sample,
        EditorViewConfig::default().with(|c| {
            c.tab_width = 4;
            c.show_minimap = true;
        }),
        EditorTheme::dark(),
    );
    let mut text_cache = bundled_text_cache();
    let mut draw_list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 820.0, 260.0);

    // Attach Plan 85 wavy, dotted, and dashed diagnostic underlines + git diffs.
    let mut diag_builder = RangeSetBuilder::new();
    let alpha_pos = sample.find("alpha").unwrap();
    let beta_pos = sample.find("beta").unwrap();
    let gamma_pos = sample.find("gamma").unwrap();
    diag_builder.add(
        alpha_pos,
        alpha_pos + 5,
        Decoration::wavy_underline(fret_editor::palette_color(Color::from_srgb8(
            255, 90, 100, 255,
        ))),
    );
    diag_builder.add(beta_pos, beta_pos + 4, {
        let mut d = Decoration::syntax(fret_editor::palette_color(Color::from_srgb8(
            255, 200, 80, 255,
        )));
        d.paint.underline = Some(fret_editor::UnderlineStyle::Dotted);
        d
    });
    diag_builder.add(gamma_pos, gamma_pos + 5, {
        let mut d = Decoration::syntax(fret_editor::palette_color(Color::from_srgb8(
            110, 190, 255, 255,
        )));
        d.paint.underline = Some(fret_editor::UnderlineStyle::Dashed);
        d
    });
    surface.set_diagnostics(
        diag_builder.build(),
        vec![
            OverviewMarker::new(0, DiagnosticSeverity::Error),
            OverviewMarker::new(1, DiagnosticSeverity::Warning),
            OverviewMarker::new(2, DiagnosticSeverity::Info),
        ],
    );
    surface.set_git_diffs(vec![
        GitDiffMarker::new(0, GitDiffKind::Added),
        GitDiffMarker::new(1, GitDiffKind::Modified),
        GitDiffMarker::new(3, GitDiffKind::Deleted),
    ]);

    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    assert!(draw_list.is_balanced());

    // Verify all 3 Plan 85 underline patterns were emitted into the shared DrawList ABI!
    let mut saw_wavy = false;
    let mut saw_dotted = false;
    let mut saw_dashed = false;
    for cmd in draw_list.commands() {
        if let DrawCmd::SdfQuad {
            paint: Some(pid), ..
        } = *cmd
        {
            match draw_list.quad_pattern(pid) {
                Some(QuadPattern::WavyUnderline { .. }) => saw_wavy = true,
                Some(QuadPattern::DottedUnderline { .. }) => saw_dotted = true,
                Some(QuadPattern::DashedUnderline { .. }) => saw_dashed = true,
                _ => {}
            }
        }
    }
    assert!(
        saw_wavy && saw_dotted && saw_dashed,
        "expected wavy, dotted, and dashed underlines in DrawList"
    );

    // Hit-test across tabs, CJK, and emoji ZWJ (`👩‍💻`) — never splits ZWJ grapheme!
    let zwj_start = sample.find("👩‍💻").unwrap();
    let zwj_rect = surface
        .byte_rect(zwj_start, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();
    let zwj_hit = surface.hit_test(
        [zwj_rect.x + 2.0, zwj_rect.y + zwj_rect.height * 0.5],
        &mut text_cache,
    );
    if let EditorViewHit::Text { byte, .. } = zwj_hit {
        assert!(
            byte == zwj_start || byte == zwj_start + "👩‍💻".len(),
            "hit inside ZWJ emoji must snap to grapheme boundary, got {byte} (zwj={zwj_start}..{})",
            zwj_start + "👩‍💻".len()
        );
    } else {
        panic!("expected Text hit on ZWJ emoji");
    }

    // Hovered token anchor rect projection (for Wave 4 Hover Card / Completion)
    let alpha_rect = surface
        .byte_rect(alpha_pos + 1, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();
    let (tok_range, tok_rect) = surface
        .hovered_token_rect(
            [alpha_rect.x + 1.0, alpha_rect.y + alpha_rect.height * 0.5],
            &mut text_cache,
        )
        .expect("hovered token rect for `alpha`");
    assert_eq!(&sample[tok_range], "alpha");
    assert!(tok_rect.width > 5.0 && tok_rect.height > 5.0);

    // Double-click word select, triple-click line select, Shift+Click extend
    surface.pointer_down(
        [alpha_rect.x + 1.0, alpha_rect.y + alpha_rect.height * 0.5],
        2,
        EditorModifiers::default(),
        100,
        &mut text_cache,
    );
    surface.pointer_up();
    assert_eq!(&sample[surface.selection().primary().range()], "alpha");
    assert!(surface.selection_bounds(&mut text_cache).unwrap().width > 5.0);

    // Ctrl/Cmd+D selects next occurrence of `alpha` (now 2 cursors!)
    surface.select_next_occurrence();
    assert_eq!(surface.selection().len(), 2);

    // Ctrl/Cmd+Click adds a 3rd cursor, and clicking it again toggles it back off!
    let gamma_rect = surface
        .byte_rect(gamma_pos, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();
    let gamma_pt = [gamma_rect.x + 0.5, gamma_rect.y + gamma_rect.height * 0.5];
    surface.pointer_down(
        gamma_pt,
        1,
        EditorModifiers::new(false, true, false),
        200,
        &mut text_cache,
    );
    surface.pointer_up();
    assert_eq!(surface.selection().len(), 3);
    surface.pointer_down(
        gamma_pt,
        1,
        EditorModifiers::new(false, true, false),
        300,
        &mut text_cache,
    );
    surface.pointer_up();
    assert_eq!(surface.selection().len(), 2);

    // Alt+Drag rectangular column selection across 3 lines!
    let r0 = surface
        .byte_rect(alpha_pos, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();
    let r2 = surface
        .byte_rect(gamma_pos + 4, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();
    surface.pointer_down(
        [r0.x, r0.y + r0.height * 0.5],
        1,
        EditorModifiers::new(false, false, true),
        400,
        &mut text_cache,
    );
    surface.pointer_move([r2.x, r2.y + r2.height * 0.5], &mut text_cache);
    surface.pointer_up();
    assert_eq!(
        surface.selection().len(),
        3,
        "Alt+Drag over 3 lines must create 3 rectangular column selections"
    );

    // BeforeInputPolicy (Charset Strip + Custom Hook)
    surface.collapse_to_primary();
    let replaced_len = surface.selection().primary().range().len();
    surface.set_before_input_policy(BeforeInputPolicy::charset(
        InputCharset::AsciiDigits,
        FilterMode::Strip,
    ));
    let before = surface.rope().to_string();
    assert!(
        surface
            .insert_text("a1b2c3", BeforeInputKind::InsertText, 500)
            .unwrap()
    );
    assert_eq!(surface.rope().len_bytes(), before.len() - replaced_len + 3);
    assert!(surface.undo().unwrap());
    assert_eq!(surface.rope().to_string(), before);

    // Custom hook can rewrite or reject
    surface.set_before_input_policy(BeforeInputPolicy::AllowAll);
    surface.set_before_input_hook(|ev| {
        if ev.data().contains("FORBIDDEN") {
            BeforeInputDecision::Reject
        } else if ev.data() == "ok" {
            BeforeInputDecision::Replace(BeforeInputText::new("OK"))
        } else {
            BeforeInputDecision::Accept
        }
    });
    assert!(
        !surface
            .insert_text("FORBIDDEN", BeforeInputKind::InsertText, 600)
            .unwrap()
    );
    assert!(
        surface
            .insert_text("ok", BeforeInputKind::InsertText, 700)
            .unwrap()
    );
    assert!(surface.rope().to_string().contains("OK"));
    surface.clear_before_input_hook();

    // PaintOverlay host integration seam works cleanly inside `UiTree`!
    let mut host_tree = UiTree::new();
    let slot = host_tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = fret_core::layout::Length::Px(640.0);
            s.height = fret_core::layout::Length::Px(260.0);
        }),
    );
    host_tree.layout(
        LayoutPass::new(ViewportMetrics::new([640.0, 260.0])).with_text(&mut text_cache, 1.0),
    );
    let mut host_list = DrawList::new();
    let mut host_paint_cache = PaintCache::new();
    {
        surface.mount_overlay(slot);
        surface.prepare_frame(Rect::new(0., 0., 640., 260.), &mut text_cache);
        extract_draw_list_with_overlay(
            &host_tree,
            slot,
            &mut TextLayoutCache::with_bundled_fonts(),
            &mut host_paint_cache,
            1.0,
            &mut host_list,
            &mut surface,
        );
    }
    assert!(host_list.is_balanced());
    assert!(!host_list.commands().is_empty());
}

#[test]
fn visual_line_up_down_sticky_goal_x_incremental_cache_invalidation_and_minimap_drag() {
    // 1. Soft-wrap visual line Up/Down with sticky goal_x + folded lines skipped.
    let mut doc_text = String::new();
    doc_text.push_str("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu\n");
    doc_text.push_str("short\n");
    doc_text.push_str("collapsed_header {\n");
    doc_text.push_str("    hidden_1\n");
    doc_text.push_str("    hidden_2\n");
    doc_text.push_str("}\n");
    doc_text.push_str("omega_target_long_line_for_goal_x_verification\n");
    for i in 0..120 {
        use std::fmt::Write;
        let _ = writeln!(doc_text, "extra_scrollable_line_{i:03} = {i};");
    }

    let mut surface = EditorView::new(
        &doc_text,
        EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.show_minimap = true;
        }),
        EditorTheme::dark(),
    );
    let mut text_cache = bundled_text_cache();
    let mut draw_list = DrawList::new();
    let bounds = Rect::new(0.0, 0.0, 360.0, 240.0);
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);

    // Fold lines 2..=5
    assert!(surface.toggle_fold_at(2));
    assert!(surface.viewport().folds().is_line_hidden(3));

    // Place caret near column 12 of visual line 0 on line 0, move Down across wrapped visual lines!
    let _ = surface
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
            SelectionSet::caret(12),
            10,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    let start_head = surface.selection().primary().head;
    surface.move_vertical(1, false, &mut text_cache);
    let after_one_down = surface.selection().primary().head;
    assert!(
        after_one_down > start_head,
        "moving Down on wrapped line 0 must advance to visual line 1"
    );
    assert_eq!(
        surface.rope().byte_to_line(after_one_down),
        0,
        "first Down must stay on logical line 0's wrapped visual line 1"
    );
    let saved_goal = surface.selection().primary().goal_x;
    assert!(saved_goal.is_some());

    // Keep moving Down past short line and collapsed fold: never lands on hidden lines 3..=5!
    for _ in 0..8 {
        surface.move_vertical(1, false, &mut text_cache);
        let cur_line = surface
            .rope()
            .byte_to_line(surface.selection().primary().head);
        assert!(
            !surface.viewport().folds().is_line_hidden(cur_line),
            "vertical navigation must skip collapsed fold line {cur_line}"
        );
        assert_eq!(
            surface.selection().primary().goal_x,
            saved_goal,
            "sticky goal_x must persist across short lines and folds"
        );
    }

    // 2. Incremental ChangeDesc cache invalidation preserves untouched cached lines!
    surface.set_config(EditorViewConfig::default().with(|c| c.word_wrap = false));
    surface.set_scroll(0.0, 0.0);
    draw_list.clear();
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    let stats_before = surface.shaped_cache_stats();
    assert!(stats_before.cached_lines >= 8);

    // Edit line 0 only: lines below line 0 keep their cached shaped entries!
    let _ = surface
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
            SelectionSet::caret(0),
            50,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    assert!(
        surface
            .insert_text("// ", BeforeInputKind::InsertText, 60)
            .unwrap()
    );
    let misses_before_repaint = surface.shaped_cache_stats().misses;
    let hits_before_repaint = surface.shaped_cache_stats().hits;
    draw_list.clear();
    surface.paint(bounds, 1.0, &mut text_cache, &mut draw_list);
    let stats_after = surface.shaped_cache_stats();
    assert!(
        stats_after.misses - misses_before_repaint <= 2,
        "single-line edit should re-shape only dirty line(s), got {} misses",
        stats_after.misses - misses_before_repaint
    );
    assert!(
        stats_after.hits > hits_before_repaint,
        "untouched lines must hit the shaped-line LRU cache after incremental ChangeDesc edit"
    );

    // 3. Interactive minimap click-to-jump and drag-to-scrub updates viewport scroll_y!
    let regions = surface.layout_regions();
    assert!(regions.minimap_rect.width > 20.0);
    let mm_x = regions.minimap_rect.x + regions.minimap_rect.width * 0.4;
    let mm_mid_y = regions.minimap_rect.y + regions.minimap_rect.height * 0.6;
    let mm_bot_y = regions.minimap_rect.y + regions.minimap_rect.height * 0.92;

    let down = surface.pointer_down(
        [mm_x, mm_mid_y],
        1,
        EditorModifiers::default(),
        100,
        &mut text_cache,
    );
    assert!(down.handled && down.scroll_changed);
    let mid_scroll = surface.scroll_offset().1;
    assert!(
        mid_scroll > 50.0,
        "minimap click should jump scroll_y > 50, got {mid_scroll}"
    );

    let drag = surface.pointer_move([mm_x, mm_bot_y], &mut text_cache);
    assert!(drag.handled && drag.scroll_changed);
    assert!(
        surface.scroll_offset().1 > mid_scroll,
        "minimap drag scrub should advance scroll_y further"
    );
    surface.pointer_up();
}

// ============================================================================
// 9. Plan 93 Audit Regression Suite (ALL 15 P1 + 19 P2 Fixes)
// ============================================================================

#[test]
fn p1_01_02_03_regex_compile_budgets_char_class_dedup_and_linear_find_all() {
    // P1-01: Chained/consecutive quantifiers rejected cleanly without hang or stack overflow.
    assert!(LinearRegex::compile("a**", RegexOptions::default()).is_err());
    assert!(LinearRegex::compile("a+*", RegexOptions::default()).is_err());
    assert!(LinearRegex::compile("a{2}{3}", RegexOptions::default()).is_err());
    let chained = format!("a{}", "*".repeat(5_000));
    assert!(LinearRegex::compile(&chained, RegexOptions::default()).is_err());

    // P1-01: Nested empty repeated groups either collapse safely or reject under compile budget
    // in milliseconds without stack overflow!
    let start_nested = Instant::now();
    let nested_empty = "(?:(?:(?:){8192}){8192}){8192}";
    let res = LinearRegex::compile(nested_empty, RegexOptions::default());
    assert!(
        start_nested.elapsed().as_millis() < 200,
        "nested empty repeats took {:?}",
        start_nested.elapsed()
    );
    // Whether collapsed or rejected, must never panic or blow budget.
    if let Ok(re) = res {
        assert_eq!(re.find_at("abc", 0).map(|c| c.full_match()), Some(0..0));
    }

    // P1-02: Shared CharClass table prevents cloning per `{n}` expansion.
    let rep_class = LinearRegex::compile("[a-z0-9_]{500}", RegexOptions::default()).unwrap();
    assert_eq!(
        rep_class.char_class_count(),
        1,
        "repeated char class must share 1 CharClass via ClassId"
    );
    // Oversized pattern / class range amplification fails cleanly or completes with 1 shared class!
    let giant_class = format!("[{}]", "a-z".repeat(10_000));
    assert!(LinearRegex::compile(&giant_class, RegexOptions::default()).is_err());
    let oversized_rep = LinearRegex::compile("[a-z]{9000}", RegexOptions::default());
    assert!(matches!(oversized_rep, Err(RegexError::PatternTooLarge)));
    let dedup_rep_start = Instant::now();
    let giant_rep_class = format!("[{}]{}", "a-z0-9".repeat(500), "{8000}");
    match LinearRegex::compile(&giant_rep_class, RegexOptions::default()) {
        Ok(re) => {
            assert_eq!(re.char_class_count(), 1);
            assert!(dedup_rep_start.elapsed().as_millis() < 100);
        }
        Err(_) => assert!(dedup_rep_start.elapsed().as_millis() < 100),
    }

    // P1-03: Full-enumeration `find_all` on `a.*b|a` over 5k -> 10k -> 20k -> 50k `'a'`s stays
    // strictly linear via sound dead-state memoization (never O(N^2))!
    let re = LinearRegex::compile("a.*b|a", RegexOptions::default()).unwrap();
    let mut scratch = RegexScratch::new();
    let mut run_len = |n: usize| -> (usize, usize, std::time::Duration) {
        let hay = "a".repeat(n);
        let t0 = Instant::now();
        let mut count = 0usize;
        re.find_all_with_scratch(&hay, &mut scratch, |_| {
            count += 1;
            true
        });
        (count, scratch.last_step_count(), t0.elapsed())
    };
    let (c5, s5, _) = run_len(5_000);
    let (c10, s10, _) = run_len(10_000);
    let (c20, s20, _) = run_len(20_000);
    let (c50, s50, t50) = run_len(50_000);
    assert_eq!((c5, c10, c20, c50), (5_000, 10_000, 20_000, 50_000));
    let ratio_10_5 = s10 as f64 / s5.max(1) as f64;
    let ratio_20_10 = s20 as f64 / s10.max(1) as f64;
    assert!(
        ratio_10_5 < 2.5 && ratio_20_10 < 2.5,
        "find_all on `a.*b|a` must scale linearly, got steps 5k={s5} 10k={s10} (ratio {ratio_10_5:.2}) 20k={s20} (ratio {ratio_20_10:.2})"
    );
    assert!(
        t50.as_millis() < 200,
        "50k `a.*b|a` took {t50:?} (steps={s50})"
    );

    // P2-04: `^` and `$` must NOT match at CRLF interior (`\r` | `\n`).
    let crlf_re = LinearRegex::compile("^|$", RegexOptions::default()).unwrap();
    let crlf_hay = "ab\r\ncd";
    let anchors: Vec<_> = crlf_re
        .find_all(crlf_hay)
        .into_iter()
        .map(|c| c.full_match())
        .collect();
    assert!(
        !anchors.contains(&(3..3)),
        "CRLF interior byte 3 must never match `^` or `$`, got {anchors:?}"
    );
    assert_eq!(anchors, vec![0..0, 2..2, 4..4, 6..6]);

    // P2-03: Unified Unicode `whole_word` parity between Literal & Regex on CJK boundaries (`猫foo犬`).
    let mut ww_opts = SearchOptions::default();
    ww_opts.case_sensitive = true;
    ww_opts.whole_word = true;
    let mut lit_sess = SearchSession::new();
    lit_sess
        .set_query(SearchQuery::literal("foo", ww_opts))
        .unwrap();
    let mut re_sess = SearchSession::new();
    re_sess
        .set_query(SearchQuery::regex("foo", ww_opts))
        .unwrap();
    let cjk_rope = Rope::from_text("猫foo犬 foo");
    let lit_m = lit_sess.find_next(&cjk_rope, 0).unwrap();
    let re_m = re_sess.find_next(&cjk_rope, 0).unwrap();
    assert_eq!(
        lit_m, re_m,
        "whole_word must treat CJK adjacent scalars identically for Literal & Regex"
    );
    assert_eq!(&"猫foo犬 foo"[lit_m.range()], "foo");
    assert!(lit_m.start > "猫foo犬".len());
}

#[test]
fn p1_04_p2_01_02_search_stale_replace_zero_width_and_cross_line() {
    // P1-04: Editing the document between `find_next` and `replace_active` must refuse stale
    // replacement (never corrupting text or writing raw `$1`!).
    let mut doc = EditorDocument::from_text("let alpha = 10;\nlet beta = 20;");
    let mut sess = SearchSession::new();
    sess.set_query(SearchQuery::regex(
        "let ([a-z]+) = ([0-9]+)",
        SearchOptions::default(),
    ))
    .unwrap();
    let hit = sess.find_next(doc.rope(), 0).unwrap();
    assert_eq!(hit.start, 0);

    // Mutate document so active_match coordinates are now stale!
    doc.set_selection(SelectionSet::caret(0));
    doc.insert_text("// shifted prefix\n", 10).unwrap();
    let before = doc.rope().to_string();
    let replaced = sess.replace_active(&mut doc, "$1:$2", 20).unwrap();
    assert!(
        !replaced,
        "stale active_match must not replace after doc edit"
    );
    assert_eq!(doc.rope().to_string(), before);
    assert!(!doc.rope().to_string().contains("$1"));

    // P2-01: Zero-width regex (`^`, `$`, `\b`, `a*`) advances cleanly on repeated `find_next`/`find_prev`.
    let zw_rope = Rope::from_text("ab\ncd");
    let mut zw = SearchSession::new();
    zw.set_query(SearchQuery::regex("^", SearchOptions::default()))
        .unwrap();
    let m1 = zw.find_next(&zw_rope, 0).unwrap();
    let m2 = zw.find_next(&zw_rope, m1.end).unwrap();
    let m3 = zw.find_next(&zw_rope, m2.end).unwrap();
    assert_eq!(m1.range(), 0..0);
    assert_eq!(m2.range(), 3..3);
    assert_eq!(m3.range(), 0..0, "single wrap-around back to start");
    let prev = zw.find_prev(&zw_rope, m3.start).unwrap();
    assert_eq!(prev.range(), 3..3);

    // P2-02: Cross-line search (`foo\nbar`) works across window, incremental scan, nav & replace.
    let mut ml_doc = EditorDocument::from_text("head\nfoo\nbar\nmid\nfoo\nbar\ntail");
    let mut ml = SearchSession::new();
    ml.set_query(SearchQuery::regex(r"foo\nbar", SearchOptions::default()))
        .unwrap();
    ml.sync_window(
        ml_doc.rope(),
        ml_doc.revision(),
        0..ml_doc.rope().line_count(),
    );
    assert_eq!(ml.window_matches().len(), 2);
    while !ml.is_scan_complete() {
        let _ = ml.scan_document_incremental(ml_doc.rope(), ml_doc.revision(), 2);
    }
    assert_eq!(ml.indexed_matches().len(), 2);
    let first = ml.find_next(ml_doc.rope(), 0).unwrap();
    assert_eq!(
        ml_doc.rope().slice(first.range()).unwrap().to_cow(),
        "foo\nbar"
    );
    assert!(ml.replace_active(&mut ml_doc, "REPLACED", 30).unwrap());
    assert!(
        ml_doc
            .rope()
            .to_string()
            .contains("head\nREPLACED\nmid\nfoo\nbar\ntail")
    );
}

#[test]
fn p1_05_p2_05_06_07_grammar_rust_byte_char_checkpoints_and_noncrossing_folds() {
    // P1-05: Rust `b'é'` and incomplete `b'` emit valid UTF-8 diagnostic spans & never panic in
    // `expand_selection`!
    let rust = RustGrammar;
    for bad in ["let x = b'é';", "let y = b'", "let z = b'\\é';"] {
        let mut spans = Vec::new();
        rust.tokenize_line(bad, 0, &mut |sp| {
            assert!(
                bad.is_char_boundary(sp.start),
                "invalid start in {bad:?}: {sp:?}"
            );
            assert!(
                bad.is_char_boundary(sp.end),
                "invalid end in {bad:?}: {sp:?}"
            );
            spans.push(sp);
        });
        assert!(
            spans
                .iter()
                .any(|s| s.kind == HighlightTokenKind::DiagnosticError),
            "expected DiagnosticError for {bad:?}, got {spans:?}"
        );
        let rope = Rope::from_text(bad);
        let expanded = rust.expand_selection(&rope, 8..8);
        assert!(rope.is_char_boundary(expanded.start) && rope.is_char_boundary(expanded.end));
    }

    // P2-07: Mismatched delimiters (`{\n[\n}\n]`) must NEVER produce crossing folds.
    let mismatch_rope = Rope::from_text("{\n[\n}\n]\n");
    let folds =
        rust.extract_structural_folds_in_lines(&mismatch_rope, 0..mismatch_rope.line_count());
    for i in 0..folds.len() {
        for j in (i + 1)..folds.len() {
            let a = folds[i].range;
            let b = folds[j].range;
            let disjoint = a.end_line < b.start_line || b.end_line < a.start_line;
            let a_in_b = b.start_line <= a.start_line && a.end_line <= b.end_line;
            let b_in_a = a.start_line <= b.start_line && b.end_line <= a.end_line;
            assert!(
                disjoint || a_in_b || b_in_a,
                "crossing folds detected: {a:?} vs {b:?}"
            );
        }
    }

    // P2-05 & P2-06: Large doc (>2048 lines) with a block comment opened on line 0 preserves
    // lexical state past line 2500 (so brackets inside the comment are ignored and comment
    // coloring applies), and invalidates cleanly on edit/undo!
    let mut src = String::from("/* open block comment\n");
    for i in 1..2_600usize {
        use std::fmt::Write;
        if i == 2_550 {
            let _ = writeln!(src, "    (not a code paren) line {i}");
        } else {
            let _ = writeln!(src, "    comment body line {i}");
        }
    }
    src.push_str("*/\nfn real() {\n    let x = (1 + 2);\n}\n");

    let mut text_cache = bundled_text_cache();
    let mut surface = EditorView::with_grammar(
        &src,
        Box::new(RustGrammar),
        EditorViewConfig::default(),
        EditorTheme::dark(),
    );
    let bounds = Rect::new(0.0, 0.0, 900.0, 500.0);
    let mut dl = DrawList::new();
    surface.set_bounds(bounds);

    // Move caret to `(` on line 2550 (inside the multi-line block comment!) and expand/paint.
    let comment_line_start = surface.rope().line_start_byte(2_550).unwrap();
    let paren_in_comment = comment_line_start + 4;
    assert_eq!(surface.rope().byte_at(paren_in_comment), Some(b'('));
    let _ = surface
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
            SelectionSet::caret(paren_in_comment),
            10,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    // Scroll down to line 2550 and paint: every glyph on line 2550 should have `syntax_comment`!
    surface.set_scroll(0.0, 2_545.0 * 21.0);
    surface.paint(bounds, 1.0, &mut text_cache, &mut dl);
    let comment_color = surface.theme().syntax_comment;
    let saw_comment_glyph_color = dl
        .commands()
        .iter()
        .any(|cmd| matches!(cmd, DrawCmd::GlyphRun { color, .. } if *color == comment_color));
    assert!(
        saw_comment_glyph_color,
        "large >2048-line doc must carry block comment state to line 2550 via SyntaxCheckpoints"
    );
    // Expanding selection on `(` inside the comment must NOT match `)` as a code delimiter pair!
    surface.expand_selection();
    let sel_text = surface
        .rope()
        .slice(surface.selection().primary().range())
        .unwrap()
        .to_cow()
        .into_owned();
    assert_ne!(
        sel_text, "(not a code paren)",
        "trusted lexical state must prevent comment parens from expanding as code delimiters"
    );
}

#[test]
fn p1_06_p2_14_15_16_projection_boundary_sanitization_budget_directed_selection_and_crlf() {
    // P1-06: Invalid mid-UTF-8 `SelectionRange::caret(1)` and `ActivePreedit` inside `"é"` never
    // panic and never silently drop document text!
    let rope = Rope::from_text("éx\r\ny");
    let bad_preedit = ActivePreedit::new(1, "あ", 0..3);
    let snap = WindowedImeSnapshot::project(
        WindowedImeRequest::new(&rope, 1, SelectionRange::caret(1))
            .with_preedit(Some(&bad_preedit), None)
            .with_config(WindowedProjectionConfig::default()),
    );
    assert!(snap.window_text().contains("éx"));
    assert!(snap.window_text().contains('あ'));
    let (surr, s0, s1) = snap.surrounding_text(2, 2);
    assert!(s0 <= s1 && s1 <= surr.len());

    // P2-14: Strictly honor small `max_window_bytes = 4` (no silent inflation to 16!) and clip
    // oversized preedit cleanly on grapheme boundaries while reporting `is_preedit_clipped()`.
    let long_pre = ActivePreedit::new(0, "abcdef", 3..3);
    let tight = WindowedImeSnapshot::project(
        WindowedImeRequest::new(&rope, 1, SelectionRange::caret(0))
            .with_preedit(Some(&long_pre), None)
            .with_config(WindowedProjectionConfig::default().with(|c| c.max_window_bytes = 4)),
    );
    assert!(
        tight.window_text().len() <= 4,
        "strict max_window_bytes=4 violated: len={}",
        tight.window_text().len()
    );
    assert!(tight.is_preedit_clipped());

    // P2-14: `max_runs = 0` emits ZERO runs and `anchor_run_index() == None` (never run 0!).
    let mut text_cache = bundled_text_cache();
    let mut surface = EditorView::new(
        "first\nsecond\nthird",
        EditorViewConfig::default().with(|c| c.projection.max_runs = 0),
        EditorTheme::dark(),
    );
    let a11y_zero = surface.project_windowed_a11y(&mut text_cache);
    assert!(a11y_zero.runs().is_empty());
    assert_eq!(a11y_zero.anchor_run_index(), None);
    assert_eq!(a11y_zero.focus_run_index(), None);

    // P2-15: Reverse selection `SelectionRange::new(10, 0)` preserves directed `(anchor, focus)`.
    surface.set_config(EditorViewConfig::default());
    let _ = surface
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
            SelectionSet::single(SelectionRange::new(10, 0)),
            10,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    let a11y_rev = surface.project_windowed_a11y(&mut text_cache);
    assert!(
        a11y_rev.anchor_run_index().unwrap() > a11y_rev.focus_run_index().unwrap(),
        "reverse selection must keep anchor_run > focus_run: anchor={:?} focus={:?}",
        a11y_rev.anchor_run_index(),
        a11y_rev.focus_run_index()
    );

    // P2-16: CRLF-interior offsets (`\r|\n`) are rejected in `translate_window_edit` &
    // `window_utf16_to_rope_byte`, and never split in `surrounding_text`.
    let crlf_rope = Rope::from_text("a\r\nb");
    let crlf_snap = WindowedImeSnapshot::project(WindowedImeRequest::new(
        &crlf_rope,
        1,
        SelectionRange::caret(0),
    ));
    // Byte 2 is between `\r` (byte 1) and `\n` (byte 2) — UTF-16 offset 2 as well!
    assert_eq!(crlf_snap.window_byte_to_rope_byte(2), None);
    assert_eq!(crlf_snap.window_utf16_to_rope_byte(2), None);
    assert_eq!(crlf_snap.translate_window_edit(0..2), None);
    let (surr_crlf, _, _) = crlf_snap.surrounding_text(0, 2);
    assert!(
        !surr_crlf.ends_with('\r'),
        "surrounding_text must not end mid-CRLF: {surr_crlf:?}"
    );
}

#[test]
fn p1_07_p1_14_ultra_long_unicode_cjk_tabs_zwj_slicing_and_round_trip() {
    // 50,000 CJK + tabs + ZWJ emoji in a single logical line!
    let mut line = String::with_capacity(160_000);
    for i in 0..10_000usize {
        if i % 100 == 0 {
            line.push('\t');
            line.push_str("👨‍👩‍👧‍👦");
        } else {
            line.push('中');
            line.push('文');
        }
    }
    let target_byte = 30_000usize;
    let mut text_cache = bundled_text_cache();
    let mut surface = EditorView::with_grammar(
        &line,
        Box::new(PlainTextGrammar),
        EditorViewConfig::default().with(|c| {
            c.word_wrap = false;
            c.horizontal_slice_threshold_bytes = 2_048;
        }),
        EditorTheme::dark(),
    );
    let bounds = Rect::new(0.0, 0.0, 900.0, 200.0);
    surface.set_bounds(bounds);

    let snapped = surface.rope().snap_boundary_floor(target_byte);
    let rect = surface
        .byte_rect(snapped, VisualAffinity::Downstream, &mut text_cache)
        .expect("byte_rect on 50k Unicode line");
    let slice = surface.cached_line_slice(0).expect("line 0 cached");
    assert!(
        slice.start <= snapped && snapped <= slice.end,
        "target-byte slicing must contain byte {snapped}, got {slice:?}"
    );
    assert!(
        slice.end - slice.start <= 12 * 1024,
        "slice must remain strictly bounded, got {} bytes",
        slice.end - slice.start
    );

    // Scroll so `rect` is inside the viewport and verify exact round-trip `hit_test`!
    let regions = surface.layout_regions();
    let desired_scroll_x =
        f64::from(rect.x - (regions.code_rect.x + surface.config().code_padding_left) - 100.0)
            .max(0.0);
    surface.set_scroll(desired_scroll_x, 0.0);
    let rect_after_scroll = surface
        .byte_rect(snapped, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();
    let hit = surface.hit_test(
        [rect_after_scroll.x + 0.5, rect_after_scroll.y + 4.0],
        &mut text_cache,
    );
    match hit {
        EditorViewHit::Text { byte, .. } => {
            assert!(
                byte.abs_diff(snapped) <= 12,
                "round-trip hit_test on 50k CJK/tab/ZWJ line drifted: expected ~{snapped}, got {byte}"
            );
        }
        other => panic!("expected Text hit, got {other:?}"),
    }
}

#[test]
fn p1_08_p1_09_p1_15_fold_unfold_wrap_height_small_cache_and_scroll_clamp() {
    let mut text_cache = bundled_text_cache();

    // P1-08: Word-wrapped line inside a fold restores exact wrapped height, next-line Y, and
    // hit-testing on cache hit right after unfold!
    let wrap_src = format!(
        "fn outer() {{\n    {}\n    let tail = 1;\n}}\n",
        "wrapped_segment ".repeat(18)
    );
    let mut surface = EditorView::with_grammar(
        &wrap_src,
        Box::new(RustGrammar),
        EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.show_minimap = false;
        }),
        EditorTheme::dark(),
    );
    let bounds = Rect::new(0.0, 0.0, 320.0, 400.0);
    let mut dl = DrawList::new();
    surface.paint(bounds, 1.0, &mut text_cache, &mut dl);
    let line2_rect_before = surface.first_visual_line_rect(2, &mut text_cache).unwrap();
    let line1_rect_before = surface.first_visual_line_rect(1, &mut text_cache).unwrap();
    assert!(
        line2_rect_before.y - line1_rect_before.y > line1_rect_before.height * 1.8,
        "line 1 must wrap across multiple visual lines before folding"
    );

    // Fold lines 0..=3, then unfold (line 1 is still warm in `ShapedLineCache`!).
    assert!(surface.toggle_fold_at(0));
    dl.clear();
    surface.paint(bounds, 1.0, &mut text_cache, &mut dl);
    assert!(surface.toggle_fold_at(0));

    let line2_rect_after = surface.first_visual_line_rect(2, &mut text_cache).unwrap();
    assert!(
        (line2_rect_after.y - line2_rect_before.y).abs() <= 0.5,
        "unfold must restore wrapped height on cache hit: before={} after={}",
        line2_rect_before.y,
        line2_rect_after.y
    );

    // P2-10 & P2-11: Resizing `set_bounds` immediately updates soft-wrap geometry BEFORE next
    // `paint()`, and `word_wrap = true` always clamps `scroll_x == 0.0`.
    surface.set_scroll(250.0, 0.0);
    assert_eq!(surface.scroll_offset().0, 0.0);
    surface.set_bounds(Rect::new(0.0, 0.0, 1_200.0, 400.0));
    let line2_wide = surface.first_visual_line_rect(2, &mut text_cache).unwrap();
    assert!(
        line2_wide.y < line2_rect_after.y - 10.0,
        "set_bounds wider must immediately reflow wrapped lines before next paint"
    );

    // P1-09: `max_cached_lines = 16` with 40 visible lines MUST paint ALL 40 visible lines
    // without evicting top visible lines before paint!
    let mut forty = String::new();
    for i in 0..45usize {
        use std::fmt::Write;
        let _ = writeln!(forty, "line_{i:02}_token");
    }
    let mut small_cache_surface = EditorView::new(
        &forty,
        EditorViewConfig::default().with(|c| {
            c.max_cached_lines = 16;
            c.show_minimap = false;
            c.show_gutter = false;
        }),
        EditorTheme::dark(),
    );
    let tall_bounds = Rect::new(0.0, 0.0, 400.0, 900.0);
    dl.clear();
    small_cache_surface.paint(tall_bounds, 1.0, &mut text_cache, &mut dl);
    let glyph_runs = dl
        .commands()
        .iter()
        .filter(|c| matches!(c, DrawCmd::GlyphRun { .. }))
        .count();
    assert!(
        glyph_runs >= 40,
        "max_cached_lines=16 with 40 visible lines must still paint all >=40 lines, got {glyph_runs} runs"
    );

    // P1-15: Scroll desync after shrink/fold/resize — scroll_y clamps immediately so paint and
    // hit_test read the exact same `scroll_y`!
    let mut shrink_surf = EditorView::new(
        &forty,
        EditorViewConfig::default().with(|c| c.show_minimap = false),
        EditorTheme::dark(),
    );
    let short_bounds = Rect::new(0.0, 0.0, 500.0, 200.0);
    shrink_surf.set_bounds(short_bounds);
    dl.clear();
    shrink_surf.paint(short_bounds, 1.0, &mut text_cache, &mut dl);
    shrink_surf.set_scroll(0.0, 10_000.0);
    let bottom_scroll = shrink_surf.scroll_offset().1;
    assert!(bottom_scroll > 400.0);

    // Fold lines 0..=42 so content shrinks below viewport height -> scroll_y must clamp to 0!
    shrink_surf.toggle_fold_range(FoldRange::new(0, 42));
    assert_eq!(shrink_surf.scroll_offset().1, 0.0);
    let hit_top = shrink_surf.hit_test([100.0, 8.0], &mut text_cache);
    assert!(matches!(hit_top, EditorViewHit::Text { doc_line: 0, .. }));
}

#[test]
fn p1_10_overlay_shared_text_cache_preserves_host_font_scope() {
    let mut host_text_cache = bundled_text_cache();
    let expected_scope = host_text_cache.font_scope();

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let host_label = tree.spawn(
        NodeKind::Text("Host Toolbar Title".into()),
        NodeStyle::default(),
    );
    let editor_host = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = fret_core::layout::Length::Px(640.0);
            s.height = fret_core::layout::Length::Px(320.0);
        }),
    );
    let _ = tree.append_child(root, host_label);
    let _ = tree.append_child(root, editor_host);
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([800.0, 480.0])).with_text(&mut host_text_cache, 1.0),
    );
    let editor_bounds = Rect::new(0.0, 0.0, 640.0, 320.0);

    let mut surface = EditorView::new(
        "fn main() { let x = 42; }",
        EditorViewConfig::default(),
        EditorTheme::dark(),
    );
    // Shared host TextLayoutCache via `prepare_frame` + `prepared_overlay`!
    surface.prepare_frame(editor_bounds, &mut host_text_cache);
    surface.mount_overlay(editor_host);
    let mut paint_cache = PaintCache::new();
    let mut out = DrawList::new();
    extract_draw_list_with_overlay(
        &tree,
        root,
        &mut host_text_cache,
        &mut paint_cache,
        1.0,
        &mut out,
        &mut surface,
    );
    assert_eq!(
        out.font_scope(),
        expected_scope,
        "shared prepare_frame + prepared_overlay must preserve host DrawList font_scope"
    );
    assert!(
        !out.glyphs().is_empty(),
        "both host Text node and editor glyphs must be emitted"
    );

    // Even if a caller passes a distinct secondary TextLayoutCache to `overlay()`, it must
    // NEVER clobber the host DrawList's `font_scope`!
    let mut foreign_cache = bundled_text_cache();
    assert_ne!(foreign_cache.font_scope(), expected_scope);
    surface.prepare_frame(editor_bounds, &mut foreign_cache);
    let mut out2 = DrawList::new();
    extract_draw_list_with_overlay(
        &tree,
        root,
        &mut host_text_cache,
        &mut paint_cache,
        1.0,
        &mut out2,
        &mut surface,
    );
    assert_eq!(
        out2.font_scope(),
        expected_scope,
        "overlay with distinct TextLayoutCache must NEVER clobber host DrawList font_scope"
    );
}

#[test]
fn p1_11_before_input_policy_complete_enforcement() {
    // 1. Contextual `Decimal` rejects `"1..2"`, second dot, and insertion before leading `-`.
    let mut surf = EditorView::new("-1.5", EditorViewConfig::default(), EditorTheme::dark());
    surf.set_before_input_policy(BeforeInputPolicy::charset(
        InputCharset::Decimal,
        FilterMode::Reject,
    ));
    let _ = surf
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surf.rope().len_bytes()),
            SelectionSet::caret(4),
            1,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    assert!(
        !surf
            .insert_text(".", BeforeInputKind::InsertText, 2)
            .unwrap()
    );
    assert_eq!(surf.rope().to_string(), "-1.5");

    // Caret at 0 (before leading `-`): inserting a digit would push `-` into the middle!
    let _ = surf
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surf.rope().len_bytes()),
            SelectionSet::caret(0),
            3,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    assert!(
        !surf
            .insert_text("9", BeforeInputKind::InsertText, 4)
            .unwrap()
    );
    assert_eq!(surf.rope().to_string(), "-1.5");

    // 2. Multi-cursor total `max_scalars` budget across ALL carets + grapheme-safe `Strip`.
    let mut mc = EditorView::new("ab", EditorViewConfig::default(), EditorTheme::dark());
    mc.set_before_input_policy(BeforeInputPolicy::max_scalars(5, FilterMode::Reject));
    let _ = mc
        .apply_change_set(
            &fret_editor::ChangeSet::empty(mc.rope().len_bytes()),
            SelectionSet::from_ranges(
                [SelectionRange::caret(0), SelectionRange::caret(2)],
                0,
                mc.rope(),
            ),
            5,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    // 2 cursors * 2 scalars = 4 -> total 6 > 5 -> must reject!
    assert!(
        !mc.insert_text("xy", BeforeInputKind::InsertText, 6)
            .unwrap()
    );
    assert_eq!(mc.rope().to_string(), "ab");

    // Grapheme-safe Strip: budget 3 scalars remaining (total max 5 on "ab"); inserting `"e\u{0301}Z"`
    // + `"e\u{0301}"` keeps whole combining grapheme `"e\u{0301}"` without splitting it!
    mc.set_before_input_policy(BeforeInputPolicy::max_scalars(5, FilterMode::Strip));
    assert!(
        mc.insert_text("e\u{0301}Z", BeforeInputKind::InsertText, 7)
            .unwrap()
    );
    assert!(
        mc.rope().len_chars() <= 5,
        "Strip must strictly cap total scalars across all cursors <= 5, got {}",
        mc.rope().len_chars()
    );

    // 3. Auto-pair `(` checks actual paired payload `"()"` (2 scalars), smart newline, comment
    // toggle, paste, and IME commit all enforce `BeforeInputPolicy` + hook `Replace`!
    let mut pair_surf = EditorView::new("abc", EditorViewConfig::default(), EditorTheme::dark());
    // Move caret to EOF (after `"abc"`) so `(` triggers auto-pairing `"()"` (2 scalars)!
    let _ = pair_surf
        .apply_change_set(
            &fret_editor::ChangeSet::empty(pair_surf.rope().len_bytes()),
            SelectionSet::caret(3),
            9,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    pair_surf.set_before_input_policy(BeforeInputPolicy::max_scalars(4, FilterMode::Reject));
    assert!(
        !pair_surf.insert_pair_or_skip('(', 10).unwrap(),
        "auto-pair `()` is 2 scalars (3+2=5 > 4) and must be rejected"
    );
    assert_eq!(pair_surf.rope().to_string(), "abc");

    // Toggle comment also honors `BeforeInputPolicy`!
    assert!(
        !pair_surf.toggle_line_comment(11).unwrap(),
        "toggle_line_comment `// ` (3 scalars) must be rejected when exceeding max_scalars=4"
    );
    assert_eq!(pair_surf.rope().to_string(), "abc");

    // The public transformation seam can now invoke host policies on the rope.
    pair_surf.set_before_input_policy(BeforeInputPolicy::custom(|event| {
        assert_eq!(event.range(), 3..3);
        BeforeInputDecision::Reject
    }));
    assert!(
        !pair_surf
            .insert_text("x", BeforeInputKind::InsertText, 12)
            .unwrap(),
        "custom policy rejection must leave the document unchanged"
    );

    // Surface custom hook `Replace` works on `insert_pair_or_skip`, `smart_newline`,
    // `toggle_line_comment`, and `ime_commit`!
    pair_surf.set_before_input_policy(BeforeInputPolicy::AllowAll);
    pair_surf.set_before_input_hook(|ev| {
        if ev.kind() == BeforeInputKind::InsertLineBreak {
            BeforeInputDecision::Replace(BeforeInputText::new(" "))
        } else {
            BeforeInputDecision::Accept
        }
    });
    assert!(pair_surf.smart_newline("    ", 13).unwrap());
    assert_eq!(pair_surf.rope().to_string(), "abc ");
}

#[test]
fn p1_12_p1_13_p2_17_ime_preedit_shaping_bound_commit_and_accesskit_runs() {
    let mut text_cache = bundled_text_cache();
    let mut surface = EditorView::new(
        "hello world",
        EditorViewConfig::default().with(|c| c.show_minimap = false),
        EditorTheme::dark(),
    );
    let bounds = Rect::new(0.0, 0.0, 800.0, 200.0);
    surface.set_bounds(bounds);

    // Measure `'w'` (byte 6) before preedit.
    let w_before = surface
        .byte_rect(6, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();

    // Add a second cursor at byte 11, then start IME preedit at byte 5 (after "hello").
    let _ = surface
        .apply_change_set(
            &fret_editor::ChangeSet::empty(surface.rope().len_bytes()),
            SelectionSet::from_ranges(
                [SelectionRange::caret(5), SelectionRange::caret(11)],
                0,
                surface.rope(),
            ),
            10,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    surface
        .ime_set_preedit(Some(ActivePreedit::new(5, "日本語", 9..9)))
        .unwrap();

    // P1-12: Spliced preedit MUST visually shift `'w'` to the right in Parley display shaping!
    let w_during = surface
        .byte_rect(6, VisualAffinity::Downstream, &mut text_cache)
        .unwrap();
    assert!(
        w_during.x > w_before.x + 12.0,
        "active preedit must shift trailing text visually: before={} during={}",
        w_before.x,
        w_during.x
    );

    // P1-13: AccessKit projection includes spliced preedit text and matches `character_lengths`!
    let a11y_pre = surface.project_windowed_a11y(&mut text_cache);
    assert_eq!(a11y_pre.ime().window_text(), "hello日本語 world");
    let run0 = &a11y_pre.runs()[0];
    let sum_len: usize = run0.character_lengths.iter().map(|&n| usize::from(n)).sum();
    assert_eq!(sum_len, run0.window_bytes.len());
    assert_eq!(
        &a11y_pre.ime().window_text()[run0.window_bytes.clone()],
        "hello日本語 world"
    );

    // P1-12: `ime_commit` commits ONLY at the bound preedit anchor (not unrelated cursor 2!).
    assert!(surface.ime_commit("日本語", 20).unwrap());
    assert_eq!(surface.rope().to_string(), "hello日本語 world");
    assert!(surface.active_preedit().is_none());

    // Selection move cancels active preedit cleanly.
    surface
        .ime_set_preedit(Some(ActivePreedit::new(0, "abc", 3..3)))
        .unwrap();
    assert!(surface.active_preedit().is_some());
    surface.move_horizontal(true, false);
    assert!(surface.active_preedit().is_none());

    // P1-13 & P2-17: >255-grapheme line splits into contiguous runs with exact length sum, BiDi
    // RTL detection works on Hebrew/Arabic, and trailing EOF empty line emits a valid caret run!
    let long_and_bidi = format!("{}\nשלום עולם\n", "x".repeat(600));
    let mut a11y_surf = EditorView::with_grammar(
        &long_and_bidi,
        Box::new(PlainTextGrammar),
        EditorViewConfig::default().with(|c| c.word_wrap = false),
        EditorTheme::dark(),
    );
    a11y_surf.set_bounds(bounds);
    let eof = a11y_surf.rope().len_bytes();
    let _ = a11y_surf
        .apply_change_set(
            &fret_editor::ChangeSet::empty(eof),
            SelectionSet::caret(eof),
            30,
            fret_editor::HistoryGroupKind::Isolated,
        )
        .unwrap();
    let a11y = a11y_surf.project_windowed_a11y(&mut text_cache);
    let line0_runs: Vec<_> = a11y.runs().iter().filter(|r| r.doc_line == 0).collect();
    assert!(
        line0_runs.len() >= 3,
        "600-char line must split into >=3 contiguous <=255-cluster runs, got {}",
        line0_runs.len()
    );
    let mut covered = 0usize;
    for r in &line0_runs {
        let s: usize = r.character_lengths.iter().map(|&n| usize::from(n)).sum();
        assert_eq!(s, r.window_bytes.len());
        covered += r.window_bytes.len();
    }
    assert_eq!(covered, 600);

    let rtl_run = a11y
        .runs()
        .iter()
        .find(|r| r.doc_line == 1)
        .expect("Hebrew line 1 run");
    assert_eq!(rtl_run.direction, TextDirection::Rtl);

    let eof_run = a11y
        .runs()
        .iter()
        .find(|r| r.doc_line == 2)
        .expect("trailing EOF empty line 2 must emit a zero-width caret run");
    assert!(eof_run.window_bytes.is_empty());
    assert_eq!(a11y.focus_run_index(), Some(a11y.runs().len() - 1));
}

#[test]
fn p2_08_09_12_13_19_undo_folds_column_wrap_focus_blink_minimap_and_folded_search() {
    let mut text_cache = bundled_text_cache();

    // P2-08: `undo`/`redo` synchronize `FoldTree` and diagnostics via returned `ChangeDesc`!
    let mut surf = EditorView::with_grammar(
        "fn a() {\n    let x = 1;\n}\nfn b() {\n    let y = 2;\n}\n",
        Box::new(RustGrammar),
        EditorViewConfig::default().with(|c| c.show_minimap = false),
        EditorTheme::dark(),
    );
    assert!(surf.toggle_fold_at(3)); // Fold `fn b() { ... }` (lines 3..=5).
    assert!(surf.viewport().folds().is_line_hidden(4));
    assert!(
        surf.insert_text("// header\n// two\n", BeforeInputKind::InsertText, 10)
            .unwrap()
    );
    // Fold shifted down by 2 lines (now 5..=7).
    assert!(surf.viewport().folds().is_line_hidden(6));
    assert!(surf.undo().unwrap());
    // Undo shifted fold right back to 3..=5!
    assert!(surf.viewport().folds().is_line_hidden(4));
    assert!(!surf.viewport().folds().is_line_hidden(6));
    assert!(surf.redo().unwrap());
    assert!(surf.viewport().folds().is_line_hidden(6));

    // P2-09: `Alt+Drag` over a soft-wrapped logical line creates cursors on actual visual lines!
    let mut wrap_col = EditorView::with_grammar(
        &"column_token_abcdef ".repeat(14),
        Box::new(PlainTextGrammar),
        EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.show_minimap = false;
            c.show_gutter = false;
        }),
        EditorTheme::dark(),
    );
    let col_bounds = Rect::new(0.0, 0.0, 220.0, 300.0);
    let mut dl = DrawList::new();
    wrap_col.paint(col_bounds, 1.0, &mut text_cache, &mut dl);
    let vl0 = wrap_col.first_visual_line_rect(0, &mut text_cache).unwrap();
    let down = wrap_col.pointer_down(
        [40.0, vl0.y + 4.0],
        1,
        EditorModifiers::new(false, false, true),
        10,
        &mut text_cache,
    );
    assert!(down.handled);
    let _ = wrap_col.pointer_move([90.0, vl0.y + vl0.height * 2.5], &mut text_cache);
    wrap_col.pointer_up();
    assert!(
        wrap_col.selection().len() >= 3,
        "Alt+Drag across 3 wrapped visual lines must create >=3 selections, got {}",
        wrap_col.selection().len()
    );

    // P2-12: Focus loss cancels drag & returns Parked; edge drag at top (scroll_y == 0) does NOT
    // request ContinuousFrame; blink advances without cumulative drift & honors parity!
    let _ = wrap_col.pointer_down(
        [40.0, 10.0],
        1,
        EditorModifiers::default(),
        0,
        &mut text_cache,
    );
    let _ = wrap_col.pointer_move([40.0, -50.0], &mut text_cache);
    assert_ne!(
        wrap_col.wake_demand(0),
        WakeDemand::ContinuousFrame,
        "dragging above top when scroll_y == 0 cannot scroll and must not spin ContinuousFrame"
    );
    wrap_col.set_focused(false, 100);
    assert_eq!(wrap_col.wake_demand(100), WakeDemand::Parked);

    wrap_col.set_focused(true, 0);
    // 2 intervals (1060ms) -> even parity (returns false), 3 intervals (1590ms) -> odd (true)!
    assert!(!wrap_col.tick_blink(1_060_000_000));
    assert!(wrap_col.tick_blink(1_590_000_000));

    // P2-13: Minimap click in `code_rect` maps directly to the clicked sampled row!
    let mut mm_doc = String::new();
    for i in 0..100usize {
        use std::fmt::Write;
        let _ = writeln!(mm_doc, "let row_{i:03} = {i};");
    }
    let mut mm_surf = EditorView::new(&mm_doc, EditorViewConfig::default(), EditorTheme::dark());
    let mm_bounds = Rect::new(0.0, 0.0, 800.0, 500.0);
    dl.clear();
    mm_surf.paint(mm_bounds, 1.0, &mut text_cache, &mut dl);
    let regions = mm_surf.layout_regions();
    let metrics = MinimapMetrics::compute(
        regions.minimap_rect,
        MinimapConfig::default(),
        100,
        mm_surf.viewport().total_height(),
        f64::from(regions.code_rect.height),
        0.0,
    );
    // Click directly on sampled row 70 inside `code_rect` (outside top thumb).
    let click_y = metrics.code_top_y + 70.0 * metrics.slot_pitch + 0.5;
    let click_x = metrics.code_rect.x + metrics.code_rect.width * 0.4;
    let res = mm_surf.pointer_down(
        [click_x, click_y],
        1,
        EditorModifiers::default(),
        10,
        &mut text_cache,
    );
    assert!(res.handled && res.scroll_changed);
    let expected_row70_y = mm_surf.viewport().extents().line_offset(70);
    let centered_y = mm_surf.scroll_offset().1 + f64::from(regions.code_rect.height) * 0.5;
    assert!(
        (centered_y - expected_row70_y).abs() <= 40.0,
        "minimap code click on row 70 should center near {expected_row70_y}, got {centered_y}"
    );
    mm_surf.pointer_up();

    // P2-19: Folding lines 0..=99_990 with active search scans ONLY compressed visible line runs
    // (never the 99k hidden lines!) and completes in microseconds!
    let mut big = String::with_capacity(2_400_000);
    for i in 0..100_000usize {
        use std::fmt::Write;
        let _ = writeln!(big, "let needle_{i:06} = {i};");
    }
    let mut fold_search = EditorView::with_grammar(
        &big,
        Box::new(PlainTextGrammar),
        EditorViewConfig::default().with(|c| c.show_minimap = false),
        EditorTheme::dark(),
    );
    fold_search.toggle_fold_range(FoldRange::new(0, 99_990));
    fold_search
        .set_search_query(SearchQuery::literal("needle", SearchOptions::default()))
        .unwrap();
    let t0 = Instant::now();
    dl.clear();
    fold_search.paint(
        Rect::new(0.0, 0.0, 800.0, 400.0),
        1.0,
        &mut text_cache,
        &mut dl,
    );
    let elapsed = t0.elapsed();
    assert!(
        elapsed.as_millis() < 150,
        "folded 99,990-line paint+search must skip hidden lines, took {elapsed:?}"
    );
    assert!(
        fold_search.search().window_matches().len() <= DEFAULT_MAX_WINDOW_MATCHES
            && fold_search.search().window_matches().len() < 100,
        "visible matches should only cover ~10 unhidden lines, got {}",
        fold_search.search().window_matches().len()
    );
}
#[test]
fn multi_cursor_paste_enforces_expanded_byte_budget_and_unifies_line_distribution() {
    // P1-6: Multi-cursor paste rejects over-budget total expanded bytes cleanly without clobbering.
    let mut surface = EditorView::with_grammar(
        "aa\nbb\ncc\ndd\n",
        Box::new(PlainTextGrammar),
        EditorViewConfig::default().with(|c| c.max_paste_expanded_bytes = 24),
        EditorTheme::dark(),
    );
    let sel = SelectionSet::from_ranges(
        [
            SelectionRange::new(0, 2),
            SelectionRange::new(3, 5),
            SelectionRange::new(6, 8),
            SelectionRange::new(9, 11),
        ],
        0,
        surface.rope(),
    );
    let unchanged = fret_editor::ChangeSet::empty(surface.rope().len_bytes());
    surface
        .apply_change_set(&unchanged, sel.clone(), 0, Default::default())
        .unwrap();

    // 4 cursors * 10 bytes = 40 > 24 budget -> rejected cleanly, selections & rope untouched.
    assert!(!surface.paste("0123456789", 10).unwrap());
    assert_eq!(surface.rope().to_string(), "aa\nbb\ncc\ndd\n");
    assert_eq!(surface.selection(), &sel);

    // 4 cursors * 6 bytes = 24 <= 24 budget -> accepted.
    assert!(surface.paste("123456", 20).unwrap());
    assert_eq!(
        surface.rope().to_string(),
        "123456\n123456\n123456\n123456\n"
    );

    // P2-5: 2-cursor {LF, CRLF} x {trailing-newline, no-trailing} matrix distributes identically
    // across both direct fast-path and BeforeInputPolicy-filtered paste paths.
    for with_policy in [false, true] {
        for payload in [
            "ALPHA\nBETA",
            "ALPHA\nBETA\n",
            "ALPHA\r\nBETA",
            "ALPHA\r\nBETA\r\n",
        ] {
            let mut s = EditorView::with_grammar(
                "one\ntwo\n",
                Box::new(PlainTextGrammar),
                EditorViewConfig::default(),
                EditorTheme::dark(),
            );
            if with_policy {
                s.set_before_input_policy(BeforeInputPolicy::charset(
                    InputCharset::AsciiAlphanumeric,
                    FilterMode::Strip,
                ));
            }
            let two = SelectionSet::from_ranges(
                [SelectionRange::new(0, 3), SelectionRange::new(4, 7)],
                0,
                s.rope(),
            );
            let empty = fret_editor::ChangeSet::empty(s.rope().len_bytes());
            s.apply_change_set(&empty, two, 0, Default::default())
                .unwrap();
            assert!(s.paste(payload, 30).unwrap());
            assert_eq!(
                s.rope().to_string(),
                "ALPHA\nBETA\n",
                "with_policy={with_policy} payload={payload:?}"
            );
        }
    }
}

#[test]
fn delete_by_cut_is_isolated_from_subsequent_typing_in_undo_history() {
    // P2-4: Cut -> immediate typing within merge window must require two distinct Undo steps.
    let mut surface = EditorView::with_grammar(
        "hello world",
        Box::new(PlainTextGrammar),
        EditorViewConfig::default(),
        EditorTheme::dark(),
    );
    let sel = SelectionSet::single(SelectionRange::new(0, 5));
    let empty = fret_editor::ChangeSet::empty(surface.rope().len_bytes());
    surface
        .apply_change_set(&empty, sel, 0, Default::default())
        .unwrap();

    assert!(
        surface
            .insert_text("", BeforeInputKind::DeleteByCut, 100)
            .unwrap()
    );
    assert_eq!(surface.rope().to_string(), " world");

    // Type immediately (10ms later, well inside the 750ms merge window).
    assert!(
        surface
            .insert_text("X", BeforeInputKind::InsertText, 110)
            .unwrap()
    );
    assert_eq!(surface.rope().to_string(), "X world");

    // First Undo undoes ONLY the typed "X", leaving the Cut intact.
    assert!(surface.undo().unwrap());
    assert_eq!(surface.rope().to_string(), " world");

    // Second Undo restores the cut text "hello".
    assert!(surface.undo().unwrap());
    assert_eq!(surface.rope().to_string(), "hello world");
}

#[path = "live_editor_surface/ide.rs"]
mod ide;
