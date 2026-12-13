#[tokio::test]
async fn hardware_inlays_use_authored_evidence_and_the_visible_utf16_range() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("hardware.fret"));
    let flat = "        row(bg: #fff)";
    let rounded = "        row(bg: #fff, radius: 4dp)";
    let expensive = "        row(isolation: .isolate, backdrop_blur: 8dp)";
    let numeric = "        /* 🦊 */ text(\"123.45 ms\", font_numeric: .tabular)";
    let nonnumeric = "        text(\"🦊\", font_numeric: .tabular)";
    let disabled = "        row(isolation: .auto, backdrop_blur: 0dp)";
    let source = format!(
        "@fret(1)\r\nexport component Main() {{\r\n    col {{\r\n{flat}\r\n{rounded}\r\n{expensive}\r\n{numeric}\r\n{nonnumeric}\r\n{disabled}\r\n        // backdrop_blur: 16dp\r\n    }}\r\n}}\r\n"
    );
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&file, 1, &source).await;
    lsp.expect_clean_diagnostics(&file, 1).await;
    let request = |start, end| {
        json!({"textDocument": {"uri": file}, "range": {
            "start": {"line": start, "character": 0},
            "end": {"line": end, "character": 0}
        }})
    };
    let hints = lsp.request("textDocument/inlayHint", request(0, 12)).await;
    let labels = |line| {
        hints
            .as_array()
            .unwrap()
            .iter()
            .filter(|hint| hint["position"]["line"] == line)
            .filter_map(|hint| hint["label"].as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert!(labels(3).contains("fs_simple"), "{hints}");
    assert!(labels(4).contains("fs_main"), "{hints}");
    assert!(!labels(4).contains("fs_simple"), "{hints}");
    assert!(labels(5).contains("isolation"), "{hints}");
    assert!(labels(5).contains("backdrop-blur"), "{hints}");
    assert!(labels(6).contains("tabular-ascii"), "{hints}");
    let numeric_end =
        source.find(numeric).unwrap() + numeric.find(".tabular").unwrap() + ".tabular".len();
    assert!(hints.as_array().unwrap().iter().any(|hint| {
        hint["position"] == position(&source, numeric_end)
            && hint["label"].as_str().unwrap().contains("tabular-ascii")
    }));
    for line in [7, 8, 9] {
        assert!(labels(line).is_empty(), "{hints}");
    }
    let visible = lsp.request("textDocument/inlayHint", request(5, 6)).await;
    assert_eq!(visible.as_array().unwrap().len(), 2);
    assert!(
        visible
            .as_array()
            .unwrap()
            .iter()
            .all(|hint| { hint["position"]["line"] == 5 && hint.get("textEdits").is_none() })
    );

    let draft = source.replace("radius: 4dp", "radius: 0dp");
    lsp.replace_text(&file, 2, draft).await;
    let updated = lsp.request("textDocument/inlayHint", request(4, 5)).await;
    assert_eq!(updated.as_array().unwrap().len(), 1);
    assert!(updated[0]["label"].as_str().unwrap().contains("fs_simple"));
}

#[tokio::test]
async fn formatting_returns_minimal_utf16_edits_and_preserves_comments() {
    use fret_tooling::{Source, TextEdit, format::format_source};

    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("format.fret"));
    let input = "@fret(1)\r\n// keep the 🦊\r\nexport  component  Main() { /* outer /* nested */ */ text(\"🦊é\",w:8px) }\r\ncomponent  Other() {row()}\r\n";
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&uri, 1, input).await;
    let request =
        json!({"textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true}});
    let formatted = lsp
        .request("textDocument/formatting", request.clone())
        .await;
    let source = Source::new(uri.as_str(), input);
    let byte = |pos: &Value| {
        source
            .byte_offset(fret_tooling::Position {
                line: pos["line"].as_u64().unwrap() as usize,
                character: pos["character"].as_u64().unwrap() as usize,
            })
            .unwrap()
    };
    let edits: Vec<_> = formatted
        .as_array()
        .unwrap()
        .iter()
        .map(|edit| TextEdit {
            start: byte(&edit["range"]["start"]),
            end: byte(&edit["range"]["end"]),
            replacement: edit["newText"].as_str().unwrap().to_owned(),
        })
        .collect();
    assert!(edits.len() > 1);
    assert!(edits.windows(2).all(|pair| pair[0].end <= pair[1].start));
    assert!(
        edits
            .iter()
            .all(|edit| edit.start > 0 && edit.end - edit.start < input.len())
    );
    let expected = format_source(input).unwrap();
    assert_eq!(
        source.apply(source.version(), &edits).unwrap().text(),
        expected
    );
    assert!(expected.contains("/* outer /* nested */ */"));
    lsp.replace_text(&uri, 2, expected).await;
    assert_eq!(
        lsp.request("textDocument/formatting", request).await,
        json!([])
    );
}

#[tokio::test]
async fn hover_reuses_schema_docs_and_reads_live_authored_declarations() {
    let directory = tempfile::tempdir().unwrap();
    let shared = uri(&directory.path().join("shared.fret"));
    let uri = uri(&directory.path().join("main.fret"));
    let library = "@fret(1)\nexport component Card() { row() }\n";
    let text = r#"@fret(1)
import "./shared.fret" as ui
extern host_enabled: Bool = "host.enabled"
state active: Bool = true
computed enabled: Bool = active && host_enabled
component Picker() wraps headless::Button {
    row() as part root
}
export component Main() {
    col {
        Picker()
        text("Title", font_size: 12dp) as export part title: Skin<Typography>
        ui::Card()
        text(f"{enabled}")
    }
}
"#;
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&shared, 1, library).await;
    lsp.open(&uri, 1, text).await;
    let hover = |word: &str, offset: usize| at(&uri, text, text.find(word).unwrap() + offset);
    for (word, offset, expected) in [
        ("headless::Button", 10, "Controller `headless::Button`"),
        ("export part title", 13, "Skin<Typography>"),
        ("font_size", 3, "font_size"),
        ("ui::Card", 5, "Component Card"),
        ("host_enabled", 1, "Extern host_enabled"),
        ("state active", 7, "State active"),
        ("{enabled", 2, "Computed enabled"),
    ] {
        let result = lsp.request("textDocument/hover", hover(word, offset)).await;
        assert!(
            result["contents"]["value"]
                .as_str()
                .is_some_and(|text| text.contains(expected)),
            "{word}: {result}"
        );
    }
    lsp.change(
        &shared,
        2,
        json!([{"text": library.replace("export ", "")}]),
    )
    .await;
    let result = lsp
        .request("textDocument/hover", hover("ui::Card", 5))
        .await;
    assert!(result.is_null(), "{result}");
}

#[tokio::test]
async fn hover_reports_the_declared_type_source_docs_default_and_property_effects() {
    let root = tempfile::tempdir().unwrap();
    let uri = uri(&root.path().join("hover.fret"));
    let source = r#"@fret(1)
/// The maximum exact unsigned counter.
state counter: u64 = 18446744073709551615u64
export component Main() { row(opacity: 1.0) }
"#;
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&uri, 1, source).await;
    lsp.expect_clean_diagnostics(&uri, 1).await;
    for (word, expected) in [
        (
            "counter:",
            &[
                "Declared type: u64",
                "maximum exact unsigned counter",
                "18446744073709551615u64",
            ][..],
        ),
        ("opacity:", &["Effects: ", "Paint"][..]),
    ] {
        let result = lsp
            .request_at(
                "textDocument/hover",
                &uri,
                source,
                source.find(word).unwrap() + 1,
            )
            .await;
        let contents = result["contents"]["value"].as_str().unwrap();
        for needle in expected {
            assert!(contents.contains(needle), "{contents}");
        }
    }
}
