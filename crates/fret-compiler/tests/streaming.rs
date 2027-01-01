use std::{fs, path::Path, sync::Arc};

use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, PackageFs, Severity, StreamingCompileContext,
    StreamingCompiler, compile_package,
};
use fret_syntax::{ParseLimits, lexer};

const DOCUMENT: &str = r#"@fret(1)
tokens Palette as ui {
    bg: Color = #eef2ff
    gap: Length = 12dp
}
export component Metric(title: String, value: Int = 0) {
    col(pad: 12dp, radius: 8dp, bg: $ui.bg) { text(title); text(f"{value}") }
}
export component Main() {
    state amount: Int = 12
    state enabled: Bool = true
    col(w: 480dp, gap: $ui.gap) {
        text("Comparison 世界 🌍", font_size: 24dp)
        grid(cols: [1fr, 1fr], gap: 12dp) {
            Metric(title: "City A", value: amount)
            Metric(title: "City B", value: amount + 8)
        }
        if enabled { text("Live prose is visible before its final quote") }
    }
}
"#;

fn assert_success(output: &CompileOutput) {
    assert!(
        output
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity != Severity::Error),
        "{:?}",
        output.diagnostics
    );
    assert!(output.fretb.is_some());
}

fn sweep(
    compiler: &mut StreamingCompiler<'_>,
    source: &str,
    boundaries: impl Iterator<Item = usize>,
) {
    let mut previous = 0;
    let mut safe_len = 0;
    let mut good = false;
    let mut updates = 0;
    for boundary in boundaries {
        let prior = compiler.last_good().cloned();
        let outcome = compiler.push_chunk(&source[previous..boundary]);
        assert!(outcome.progress.compile_attempts <= 2);
        assert_eq!(outcome.progress.buffered_len, boundary);
        assert!(source.is_char_boundary(outcome.progress.safe_len));
        assert!(
            outcome.progress.safe_len >= safe_len,
            "{boundary}: {:?}",
            outcome.progress
        );
        safe_len = outcome.progress.safe_len;
        if let Some(output) = &outcome.output {
            good = true;
            assert_success(output);
            if outcome.progress.used_fallback_snapshot {
                assert!(Arc::ptr_eq(output, prior.as_ref().unwrap()));
            }
        } else {
            assert!(!good, "a valid snapshot must never disappear");
        }
        previous = boundary;
        updates += 1;
    }
    assert_eq!(previous, source.len());
    assert!(good);
    let strict = compiler.finish();
    assert_success(&strict);
    assert_eq!(compiler.last_good().unwrap().fretb, strict.fretb);
    eprintln!("checked {updates} streaming compiler updates");
}

#[test]
fn character_by_character_generative_document_keeps_verified_monotonic_snapshots() {
    sweep(
        &mut StreamingCompiler::new(),
        DOCUMENT,
        DOCUMENT
            .char_indices()
            .map(|entry| entry.0)
            .chain([DOCUMENT.len()]),
    );
}

#[test]
fn canonical_token_chunks_compile_the_same_final_bundle() {
    let mut compiler = StreamingCompiler::new();
    let tokens = lexer::lex(DOCUMENT, ParseLimits::default());
    sweep(
        &mut compiler,
        DOCUMENT,
        tokens.tokens.iter().map(|token| token.range().end as usize),
    );
    let chunked = compiler.finish();
    let mut once = StreamingCompiler::new();
    let _ = once.push_chunk(DOCUMENT);
    assert_eq!(chunked.fretb, once.finish().fretb);
}

#[test]
fn live_prose_updates_the_actual_bundle_before_closing_the_string() {
    let mut compiler = StreamingCompiler::new();
    let _ = compiler.push_chunk("@fret(1)\nexport component Main() { text(\"");
    let mut last = None;
    for character in "Hello 你好 🌍".chars() {
        let outcome = compiler.push_chunk(character.encode_utf8(&mut [0; 4]));
        assert!(outcome.progress.trailing_text_streaming);
        assert!(
            !outcome.progress.used_fallback_snapshot,
            "{:?}",
            outcome.progress
        );
        let output = outcome.output.unwrap();
        assert_success(&output);
        let bytes = output.fretb.as_ref().unwrap();
        assert_ne!(last.as_ref(), Some(bytes));
        last = Some(bytes.clone());
    }
    let outcome = compiler.push_chunk("\") }");
    assert!(!outcome.progress.trailing_text_streaming);
    assert_success(&compiler.finish());
}

#[test]
fn semantic_backoff_keeps_earlier_nodes_before_required_arguments_arrive() {
    let mut compiler = StreamingCompiler::new();
    let head = "@fret(1)\ncomponent Card(title: String) { text(title) }\nexport component Main() { text(\"kept\"); ";
    let initial = compiler.push_chunk(head);
    assert_success(initial.output.as_ref().unwrap());
    let outcome = compiler.push_chunk("Card(");
    assert!(outcome.output.is_some());
    assert!(!outcome.progress.diagnostics.is_empty());
    assert!(outcome.progress.compile_attempts <= 2);
    assert!(outcome.progress.safe_len >= initial.progress.safe_len);
    let outcome = compiler.push_chunk("title: \"streamed");
    assert!(outcome.progress.trailing_text_streaming);
    assert!(!outcome.progress.used_fallback_snapshot);
    let _ = compiler.push_chunk("\") }");
    assert_success(&compiler.finish());
}

#[test]
fn semantic_backoff_cuts_an_incomplete_length_at_the_property_boundary() {
    let mut compiler = StreamingCompiler::new();
    let head = "@fret(1)\nexport component Main() { col { text(\"kept\"); row(";
    let partial = compiler.push_chunk(&format!("{head}gap: 1"));
    assert_success(partial.output.as_ref().unwrap());
    assert_eq!(partial.progress.safe_len, head.len());
    assert_eq!(partial.progress.compile_attempts, 2);
    assert!(partial.progress.truncated_tail);
    let completed = compiler.push_chunk("dp) } }");
    assert_success(completed.output.as_ref().unwrap());
    assert_eq!(completed.progress.safe_len, compiler.source().len());
    assert_success(&compiler.finish());
}

#[test]
fn failed_updates_retain_arc_and_progress_of_last_good() {
    let mut compiler = StreamingCompiler::new();
    let initial =
        compiler.push_chunk("@fret(1)\nexport component Main() { text(\"kept\"); row(w: 16dp");
    let good = initial.output.unwrap();
    let outcome = compiler.push_chunk(" + \"wrong type\") }");
    assert!(!outcome.progress.diagnostics.is_empty());
    assert!(outcome.progress.used_fallback_snapshot);
    assert!(Arc::ptr_eq(&good, outcome.output.as_ref().unwrap()));
    assert_eq!(outcome.progress.safe_len, initial.progress.safe_len);
    assert_eq!(outcome.progress.open_spans, initial.progress.open_spans);
    assert!(compiler.finish().fretb.is_none());
}

#[test]
fn finish_rejects_raw_incomplete_or_semantically_broken_sources() {
    for source in [
        "@fre",
        "@fret(1)\nexport component Main() { text(\"partial",
        "@fret(1)\nexport component Main() { row(w: 1dp +",
        "@fret(1)\nexport component Main() { text(unknown) }",
        "@fret(1)\nexport component Main() { text(\"kept\") } state x: Int = true",
    ] {
        let mut compiler = StreamingCompiler::new();
        let _ = compiler.push_chunk(source);
        let final_output = compiler.finish();
        assert!(final_output.fretb.is_none(), "{source:?}");
        assert!(
            final_output
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error)
        );
        assert_eq!(compiler.source(), source);
    }
}

#[test]
fn byte_budget_is_sticky_and_never_silently_commits_dropped_chunks() {
    let mut compiler = StreamingCompiler::new();
    let initial = compiler.push_chunk("@fret(1)\nexport component Main() { text(\"kept\") }");
    let oversized = "a".repeat(ParseLimits::default().max_bytes as usize);
    let held = compiler.push_chunk(&oversized);
    assert!(held.progress.used_fallback_snapshot);
    assert_eq!(held.progress.compile_attempts, 0);
    assert!(Arc::ptr_eq(
        initial.output.as_ref().unwrap(),
        held.output.as_ref().unwrap()
    ));
    let _ = compiler.push_chunk("\n");
    assert_eq!(compiler.source().len(), initial.progress.buffered_len);
    assert!(compiler.finish().fretb.is_none());
}

fn registry_fs(studio: bool) -> MemoryPackageFs {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut package = MemoryPackageFs::new();
    let mut pending = vec![
        root.join("registries/fret-ui-app"),
        root.join("registries/fret-ui-icons"),
    ];
    if studio {
        pending.push(root.join("registries/fret-ui-studio"));
    }
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                pending.push(path);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                package.insert_bytes(relative, fs::read(path).unwrap());
            }
        }
    }
    let mut manifest = r#"[package]
name = "streaming_registry"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"#
    .to_owned();
    if studio {
        manifest.push_str("\"@fret_ui/studio\" = { path = \"../registries/fret-ui-studio\" }\n");
    }
    package.insert_text("app/fret.toml", manifest);
    package
}

fn select_registry_export(package: &mut MemoryPackageFs, registry: &str, key: &str, module: &str) {
    let path = format!("registries/{registry}/fret.toml");
    let mut manifest: toml::Table = package.read_utf8(&path).unwrap().parse().unwrap();
    let exports =
        toml::Table::from_iter([(key.to_owned(), toml::Value::String(module.to_owned()))]);
    manifest.insert("exports".to_owned(), toml::Value::Table(exports));
    package.insert_text(path, toml::to_string(&manifest).unwrap());
}

fn assert_registry_prefixes(studio: bool, source: &str, char_sweep: bool, token_sweep: bool) {
    const ENTRY: &str = "app/src/main.fret";
    let mut package = registry_fs(studio);
    let original = package.read_bytes(ENTRY);
    let options = CompileOptions::default();
    let mut full_stream =
        StreamingCompiler::with_context(StreamingCompileContext::new(&package, "app", ENTRY));
    let preview = full_stream.push_chunk(source);
    let preview = preview
        .output
        .unwrap_or_else(|| panic!("{:?}", preview.progress.diagnostics));
    let mut strict_package = package.clone();
    strict_package.insert_text(ENTRY, source);
    let strict = compile_package(&strict_package, "app", None, &options);
    assert_success(&strict);
    assert_eq!(preview.fretb, strict.fretb);

    // The linker visits every facade in a dependency. For the exhaustive sweeps,
    // limit the in-memory exports to the official modules used by this document.
    if studio {
        select_registry_export(
            &mut package,
            "fret-ui-studio",
            ".",
            "src/components/status_bar.fret",
        );
        select_registry_export(&mut package, "fret-ui-app", "./core", "src/core.fret");
        package.insert_text(
            "registries/fret-ui-app/src/core.fret",
            r#"@fret(1)
export { AppTokens } from "./themes/light.fret"
export { Kbd } from "./components/kbd.fret"
"#,
        );
    } else {
        select_registry_export(&mut package, "fret-ui-app", "./core", "src/core.fret");
        package.insert_text(
            "registries/fret-ui-app/src/core.fret",
            r#"@fret(1)
export { Card } from "./components/card.fret"
export { Slider } from "./components/slider.fret"
export { Toggle } from "./components/toggle.fret"
"#,
        );
    }
    let context = || StreamingCompileContext::new(&package, "app", ENTRY);
    if char_sweep {
        sweep(
            &mut StreamingCompiler::with_context(context()),
            source,
            source
                .char_indices()
                .map(|entry| entry.0)
                .chain([source.len()]),
        );
    }
    if token_sweep {
        let mut token_stream = StreamingCompiler::with_context(context());
        let tokens = lexer::lex(source, ParseLimits::default());
        sweep(
            &mut token_stream,
            source,
            tokens.tokens.iter().map(|token| token.range().end as usize),
        );
        assert_eq!(package.read_bytes(ENTRY), original);
        let mut strict_package = package.clone();
        strict_package.insert_text(ENTRY, source);
        assert_eq!(
            token_stream.finish().fretb,
            compile_package(&strict_package, "app", None, &options).fretb
        );
    }
}

#[test]
fn unchanged_prepared_prefix_reuses_snapshot_with_zero_compile_attempts() {
    let mut compiler = StreamingCompiler::new();
    let first = compiler.push_chunk("@fret(1)\nexport component Main() {\n    row(w: 100dp, ");
    assert_eq!(first.progress.compile_attempts, 1);
    assert_eq!(first.progress.auto_closed_delimiters, 2);
    assert!(!first.progress.truncated_tail);
    let first_bundle = first.output.expect("initial snapshot");

    // Appending an incomplete property name sanitizes to the exact same source: 0 compile attempts.
    let mid = compiler.push_chunk("ga");
    assert_eq!(mid.progress.compile_attempts, 0);
    assert!(mid.progress.used_fallback_snapshot);
    assert!(mid.progress.truncated_tail);
    assert!(Arc::ptr_eq(
        mid.output.as_ref().expect("reused snapshot"),
        &first_bundle
    ));

    // Closing the open block directly without adding a new node reuses the compiled bundle
    // while advancing safe_len and clearing auto_closed_delimiters / truncated_tail.
    let mut closing = StreamingCompiler::new();
    let open = closing.push_chunk("@fret(1)\nexport component Main() { text(\"Hi\")");
    assert_eq!(open.progress.compile_attempts, 1);
    assert_eq!(open.progress.auto_closed_delimiters, 1);
    let open_bundle = open.output.expect("open snapshot");
    let closed = closing.push_chunk("\n}");
    assert_eq!(closed.progress.compile_attempts, 0);
    assert_eq!(closed.progress.auto_closed_delimiters, 0);
    assert!(!closed.progress.truncated_tail);
    assert_eq!(closed.progress.safe_len, closing.source().len());
    assert!(Arc::ptr_eq(
        closed.output.as_ref().expect("reused closed snapshot"),
        &open_bundle
    ));
}

#[test]
fn official_app_imports_cards_sliders_and_toggles_stream_through_provider() {
    let source = r#"@fret(1)
import { Card, Slider, Toggle } from "@fret_ui/app/core"
export component Main() {
    state level: Number = 50.0
    state enabled: Bool = true
    Card(title: "Comparison") {
        Slider(value <=> level, label: "Budget")
        Toggle(checked <=> enabled, label: "Details")
        text("Hello 世界")
    }
}
"#;
    assert_registry_prefixes(false, source, false, true);
}

#[test]
fn official_app_imports_stream_char_by_char_through_provider() {
    let source = r#"@fret(1)
import { Card, Slider, Toggle } from "@fret_ui/app/core"
export component Main() {
    state level: Number = 50.0
    state enabled: Bool = true
    Card(title: "Go") {
        Slider(value <=> level, label: "A")
        Toggle(checked <=> enabled, label: "B")
        text("Hi 世")
    }
}
"#;
    assert_registry_prefixes(false, source, true, false);
}

#[test]
fn official_studio_status_bar_streams_through_provider() {
    let source = r#"@fret(1)
import { StatusBar } from "@fret_ui/studio"
export component Main() { StatusBar(label: "就绪 🌍") }
"#;
    assert_registry_prefixes(true, source, true, true);
}

#[test]
fn provider_security_policy_and_compile_lints_are_not_bypassed() {
    let source = "@fret(1)\nexport component Main() { row(bg: #fff) }";
    let mut package = MemoryPackageFs::new();
    package.insert_text("app/fret.toml", "[package]\nname = \"streaming_test\"\nversion = \"1.0.0\"\nrole = \"app\"\nentry = \"main.fret\"\n[lints]\nno_raw_color = \"deny\"");
    let context = StreamingCompileContext::new(&package, "app", "app/main.fret");
    let mut compiler = StreamingCompiler::with_context(context);
    let outcome = compiler.push_chunk(source);
    assert!(outcome.progress.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "no_raw_color" && diagnostic.severity == Severity::Error
    }));
    assert!(compiler.finish().fretb.is_none());

    package.mark_symlink_escape("app/main.fret");
    let context = StreamingCompileContext::new(&package, "app", "app/main.fret");
    let mut compiler = StreamingCompiler::with_context(context);
    let outcome = compiler.push_chunk(source);
    assert!(outcome.output.is_none());
    let strict = compiler.finish();
    assert!(
        strict
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "E604")
    );
}
