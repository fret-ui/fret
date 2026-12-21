use fret_syntax::{ParseLimits, StreamingPrefix, SyntaxKind, parse, prepare_streaming_prefix};

const MODULES: &[&str] = &[
    r#"@fret(1)
export component Greeting(label: String = "Welcome", enabled: Bool = true) {
    state count: Int = 1
    col(w: 320dp, gap: 12dp) {
        row(align_y: .center) {
            text("Hello 世界 🌍 \"quoted\" \n \u{1f600}")
            text(f"Count: {count}, {{literal}}")
        }
        if enabled { text(label) } else { text("Disabled") }
        for item in [1, 2, 3] key item { text(f"{item}") }
    }
}
"#,
    r#"@fret(1)
export tokens Palette as ui {
    surface { base: Color = #123456 }
    space { sm: Length = 8dp }
}
theme light for Palette { surface { base = #ffffff } }
skin Panel(enabled: Bool = true) {
    bg: $ui.surface.base
    when .hover && enabled {
        opacity: 0.8
        @transition(prop: .opacity, duration: 80ms, curve: .linear)
    }
}
export component Main() {
    stack(skin: Panel(), pad: $ui.space.sm) @theme(apply: light) {
        when .hover { opacity: 0.9 }
        text("Progressively visible prose")
    }
}
"#,
    r##"@fret(1)
/* outer /* inner */ comment */
action activate() = "app.activate"
struct Item { id: Int, label: String }
export component Main() {
    state items: List<Item> = [{ id: 1, label: "One" }, { id: 2, label: "Two" }]
    col(bg: linear_gradient(angle: 90deg, stops: [(#fff, 0.0), (#000, 1.0)])) {
        on click => emit activate()
        for item in items key item.id {
            row { text(item.label) }
        }
        rich_text(rich([span("你好"), span(r#"raw \" text"#)]))
        text(f"Nested {f"{1 + 2}"} {true ? "yes" : "no"}")
    }
}
"##,
    "\u{feff}// leading comment\r\n@fret(1)\r\nexport component Main() {\r\n text(\"CRLF 中文 😀\") // tail\r\n}\r\n",
];

fn verify(prefix: &str) -> StreamingPrefix {
    let prepared = prepare_streaming_prefix(prefix);
    let parsed = parse(&prepared.source);
    assert!(
        parsed.is_ok(),
        "{prefix:?} -> {prepared:?}\n{:?}",
        parsed.diagnostics()
    );
    assert!(prefix.is_char_boundary(prepared.safe_len));
    assert!(prepared.source.starts_with(&prefix[..prepared.safe_len]));
    assert_eq!(prepared.truncated_tail, prepared.safe_len < prefix.len());
    assert_eq!(prepare_streaming_prefix(prefix), prepared);
    let repeated = prepare_streaming_prefix(&prepared.source);
    assert_eq!(repeated.source, prepared.source);
    assert!(!repeated.truncated_tail);
    assert_eq!(repeated.auto_closed_delimiters, 0);
    prepared
}

#[test]
fn every_character_prefix_of_diverse_modules_is_strict_parseable() {
    let mut prefixes = 0;
    for source in MODULES {
        assert!(parse(source).is_ok(), "{:?}", parse(source).diagnostics());
        for boundary in source
            .char_indices()
            .map(|entry| entry.0)
            .chain([source.len()])
        {
            verify(&source[..boundary]);
            prefixes += 1;
        }
    }
    eprintln!("checked {prefixes} UTF-8 prefixes");
}

#[test]
fn complete_modules_are_exact_identity_including_trivia() {
    for source in MODULES {
        let prepared = verify(source);
        assert_eq!(prepared.source, *source);
        assert_eq!(prepared.safe_len, source.len());
        assert_eq!(prepared.auto_closed_delimiters, 0);
        assert!(!prepared.truncated_tail);
        assert!(!prepared.trailing_text_streaming);
        assert!(prepared.open_spans.iter().all(|span| span.closed));
    }
}

#[test]
fn partial_headers_and_top_level_keywords_use_a_minimal_valid_module() {
    for prefix in [
        "",
        "@",
        "@fr",
        "@fret(",
        "@fret(1",
        "@fret(2)",
        "export comp",
    ] {
        let prepared = verify(prefix);
        assert_eq!(prepared.source, "@fret(1)\n");
        assert_eq!(prepared.safe_len, 0);
    }
    let prepared = verify("@fret(1)\nexport component Foo(");
    assert_eq!(prepared.source, "@fret(1)\n");
    assert_eq!(prepared.safe_len, prepared.source.len());
}

#[test]
fn plain_string_arguments_stream_before_the_closing_quote() {
    let head = "@fret(1)\nexport component Main() { col { text(\"";
    let prose = "Hello world 你好 🌍";
    for boundary in prose
        .char_indices()
        .map(|entry| entry.0)
        .chain([prose.len()])
    {
        let input = format!("{head}{}", &prose[..boundary]);
        let prepared = verify(&input);
        assert!(
            prepared
                .source
                .contains(&format!("text(\"{}\"", &prose[..boundary]))
        );
        assert_eq!(prepared.safe_len, input.len());
        assert!(prepared.trailing_text_streaming);
        assert_eq!(prepared.auto_closed_delimiters, 3);
    }
}

#[test]
fn dangling_escapes_are_trimmed_without_losing_live_prose() {
    for escape in [
        "\\",
        "\\u",
        "\\u{",
        "\\u{1f",
        "\\u{d800}",
        "\\q",
        "\\\u{202e}",
    ] {
        let prefix = format!("@fret(1)\nexport component Main() {{ text(\"你好{escape}");
        let prepared = verify(&prefix);
        assert!(prepared.source.contains("text(\"你好\""), "{prepared:?}");
        assert!(prepared.trailing_text_streaming);
        assert!(prepared.truncated_tail);
    }
}

#[test]
fn format_interpolations_and_raw_strings_never_confuse_the_delimiter_stack() {
    for tail in [
        r#"f"Value: {x"#,
        r#"f"Value: {foo("#,
        r#"f"Value: {f"Nested {"#,
        r#"r###"unfinished"#,
        r#""""unfinished"#,
    ] {
        let prefix =
            format!("@fret(1)\nexport component Main() {{ text(\"retained\"); text({tail}");
        let prepared = verify(&prefix);
        assert!(prepared.source.contains("retained"), "{prepared:?}");
        assert!(!prepared.source.contains("{x"));
    }
    let prepared = verify("@fret(1)\nexport component Main() { text(f\"Value: {x");
    assert!(prepared.source.contains("f\"Value: \""));
    assert!(prepared.trailing_text_streaming);
    let prepared = verify(
        r#"@fret(1)
export component Main() { text(f"Outer {f"{1}"} continued"#,
    );
    assert!(prepared.trailing_text_streaming);
    assert!(prepared.source.contains(" continued\""));
}

#[test]
fn incomplete_tail_constructs_keep_the_previous_sibling() {
    let head = "@fret(1)\nexport component Main() { col { text(\"retained\");\n";
    for tail in [
        "text(\"unfinished",
        "row(w:",
        "row(gap: 1",
        "row(bg: #1a",
        "row(bg: $App.",
        "row(radius: 8",
        "row(bg: linear_gradient(",
        "row(align_x: .",
        "row(align_x: .cen",
        "row(gap: 1 +",
        "if a &&",
        "when .hover",
        "if enabled",
        "if true { text(\"yes\") } else",
        "for item in items key",
        "for item in",
        "@theme(apply:",
        "state count: Int =",
        "row { on click =>",
        "row { on click => emit ",
        "row { on click => emit activate(",
        "row(w: 1dp,",
        "/* unfinished /* nested",
        "// unfinished line",
        "text(\"abc\\",
        "row(w: [[({",
        "row(w: [1, (2 +",
    ] {
        let prepared = verify(&format!("{head}{tail}"));
        assert!(
            prepared.source.contains("retained"),
            "{tail:?}: {prepared:?}"
        );
    }
}

#[test]
fn open_node_spans_track_original_offsets_and_real_closures() {
    let prefix = "@fret(1)\nexport component Main() { col { text(\"done\"); row { text(\"live";
    let prepared = verify(prefix);
    let kinds: Vec<_> = prepared
        .open_spans
        .iter()
        .map(|span| (span.kind, span.closed))
        .collect();
    assert_eq!(
        kinds,
        [
            (SyntaxKind::Component, false),
            (SyntaxKind::Node, false),
            (SyntaxKind::Node, true),
            (SyntaxKind::Node, false),
            (SyntaxKind::Node, false)
        ]
    );
    for span in &prepared.open_spans {
        assert!(prefix.is_char_boundary(span.start_byte));
        assert!(prefix.is_char_boundary(span.end_byte));
        assert!(span.start_byte < span.end_byte);
        assert!(
            prefix[span.start_byte..].starts_with(match span.kind {
                SyntaxKind::Component => "export component",
                _ => ["col", "row", "text"]
                    .into_iter()
                    .find(|name| prefix[span.start_byte..].starts_with(name))
                    .unwrap(),
            })
        );
    }
    let done = &prepared.open_spans[2];
    assert_eq!(
        prefix[done.start_byte..done.end_byte].trim_end_matches(';'),
        "text(\"done\")"
    );
    assert_eq!(prepared.open_spans[4].end_byte, prefix.len());
    assert!(
        verify("@fret(1)\nexport component Main() { row(w: [1, 2")
            .source
            .ends_with("])}")
    );
}

#[test]
fn adversarial_controls_depth_and_byte_budgets_are_bounded() {
    for source in [
        format!(
            "@fret(1)\nexport component Main() {{ text(\"ok\"); {}",
            "row {".repeat(2048)
        ),
        format!(
            "@fret(1)\nexport component Main() {{ row(w: {}",
            "[".repeat(8192)
        ),
        format!("@fret(1)\n{}", "/*".repeat(8192)),
        format!(
            "@fret(1)\nexport component Main() {{ text(\"{}",
            "x".repeat(65_536)
        ),
        "x".repeat(ParseLimits::default().max_bytes as usize + 1),
        "@fret(1)\nexport component Main() { text(\"a\u{202e}b".to_owned(),
        "@fret(1)\n// \u{0000}\u{200b}".to_owned(),
    ] {
        verify(&source);
    }
}

#[test]
fn deterministic_lossy_byte_and_unicode_prefix_sweep() {
    let mut state = 0x5601_cafe_u64;
    for length in 0..96 {
        let bytes: Vec<_> = (0..length)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                (state >> 32) as u8
            })
            .collect();
        for cut in 0..=bytes.len() {
            let text = String::from_utf8_lossy(&bytes[..cut]);
            verify(&text);
            verify(&format!("@fret(1)\nexport component Main() {{ {text}"));
        }
    }
}
