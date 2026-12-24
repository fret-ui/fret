#[tokio::test]
async fn hardware_inlays_use_authored_evidence_and_the_visible_utf16_range() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("hardware.fret"));
    let flat = "        row(bg: $T.bg)";
    let rounded = "        row(bg: $T.bg, radius: $T.r)";
    let expensive = "        row(isolation: .isolate, backdrop_blur: 8dp)";
    let numeric = "        /* 🦊 */ text(\"123.45 ms\", font_numeric: .tabular)";
    let nonnumeric = "        text(\"🦊\", font_numeric: .tabular)";
    let disabled = "        row(isolation: .auto, backdrop_blur: 0dp)";
    let source = format!(
        "@fret(1)\r\ntokens T {{ bg: Color = #fff; r: Length = 4dp }}\r\nexport component Main() {{\r\n    col {{\r\n{flat}\r\n{rounded}\r\n{expensive}\r\n{numeric}\r\n{nonnumeric}\r\n{disabled}\r\n        // backdrop_blur: 16dp\r\n    }}\r\n}}\r\n"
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
    let hints = lsp.request("textDocument/inlayHint", request(0, 13)).await;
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
    assert!(labels(4).contains("fs_simple"), "{hints}");
    assert!(labels(5).contains("fs_main"), "{hints}");
    assert!(!labels(5).contains("fs_simple"), "{hints}");
    assert!(labels(6).contains("isolation"), "{hints}");
    assert!(labels(6).contains("backdrop-blur"), "{hints}");
    assert!(labels(7).contains("tabular-ascii"), "{hints}");
    let numeric_end =
        source.find(numeric).unwrap() + numeric.find(".tabular").unwrap() + ".tabular".len();
    assert!(hints.as_array().unwrap().iter().any(|hint| {
        hint["position"] == position(&source, numeric_end)
            && hint["label"].as_str().unwrap().contains("tabular-ascii")
    }));
    for line in [8, 9, 10] {
        assert!(labels(line).is_empty(), "{hints}");
    }
    let visible = lsp.request("textDocument/inlayHint", request(6, 7)).await;
    assert_eq!(visible.as_array().unwrap().len(), 2);
    assert!(
        visible
            .as_array()
            .unwrap()
            .iter()
            .all(|hint| { hint["position"]["line"] == 6 && hint.get("textEdits").is_none() })
    );

    let draft = source.replace("radius: $T.r", "radius: 0dp");
    lsp.replace_text(&file, 2, draft).await;
    let updated = lsp.request("textDocument/inlayHint", request(5, 6)).await;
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
async fn hover_explains_scroll_feedback_and_flip() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("feedback.fret"));
    let source = r#"@fret(1)
export component Main() {
    stack @scroll_scope {
        scroll_view(scroll_bounce: null)
        frame(opacity: scroll.can_scroll_x && scroll.can_scroll_y ? scroll.progress_y : 0.0)
            @flip(key: "selection", duration: 160ms, curve: .ease_out, mode: .redraw)
    }
}
"#;
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, source).await;
    for (word, description) in [
        ("@scroll_scope", "skipping nested scopes and portals"),
        ("scroll_bounce", "restore the engine default"),
        ("can_scroll_x", "horizontal axis has a nonzero scroll range"),
        ("can_scroll_y", "vertical axis has a nonzero scroll range"),
        ("@flip", "component instance"),
        ("@flip", "default curve .ease_out"),
        ("@flip", "default mode .redraw"),
        ("scroll_bounce", "0.0001..=1000"),
        ("scroll_bounce", "0.0001..=16"),
        ("scroll_bounce", "0..=4096"),
        ("duration", "Duration"),
        (".ease_out", "default curve .ease_out"),
        (".redraw", "default mode .redraw"),
        (".redraw", "FlipMode"),
    ] {
        let offset = source.find(word).unwrap() + 1;
        let result = lsp
            .request_at("textDocument/hover", &file, source, offset)
            .await;
        assert!(
            result["contents"]["value"]
                .as_str()
                .unwrap()
                .contains(description),
            "{word}: {result}"
        );
    }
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

#[tokio::test]
async fn document_colors_resolve_token_chains_and_present_exact_utf16_ranges() {
    let (_dir, root) = temp_workspace();
    let path = uri(&root.join("colors.fret"));
    let text = r#"@fret(1)
tokens Palette as theme {
    base: Color = #f08
    color: Color = $theme.base
}
export component Main() {
    col {
        text("🐈 #fff", color: $theme.color)
        row(bg: #123456)
        row(bg: #abcdef80)
        row(bg: #abc8)
        row(bg: srgba(1.0, 0.0, 0.0, 0.5))
        row(bg: linear_rgba(0.0, 1.0, 0.0, 1.0))
        row(bg: oklch(0.5, 0.0, 90deg))
        row(bg: mix_color(#000, #fff, 0.5))
        row(bg: with_alpha($theme.color, 0.25))
        row(bg: with_alpha(#ff000000, 1.0))
        row(bg: mix_color(linear_rgba(2.0, 0.0, 0.0, 1.0), #000, 0.25))
        row(bg: oklch(0.5_0, 0.0, 1_20deg))
    }
}
"#;
    let mut lsp = Session::new(&root).await;
    lsp.open(&path, 1, text).await;
    let colors = lsp
        .request(
            "textDocument/documentColor",
            json!({"textDocument":{"uri":path}}),
        )
        .await;
    assert_eq!(colors.as_array().unwrap().len(), 14, "{colors}");
    assert_eq!(colors[0]["color"], colors[1]["color"]);
    assert_eq!(colors[0]["color"], colors[2]["color"]);
    assert_eq!(colors[6]["color"]["alpha"], 0.5);
    assert_eq!(colors[7]["color"]["green"], 1.0);
    assert!((colors[9]["color"]["red"].as_f64().unwrap() - 0.73536).abs() < 0.0001);
    assert_eq!(colors[11]["color"]["red"], 0.0);
    assert_eq!(colors[11]["color"]["alpha"], 1.0);
    assert_eq!(colors[12]["color"]["red"], 1.0);
    assert_eq!(colors[13]["color"], colors[8]["color"]);
    let name = text.find("Main").unwrap();
    let invalid = json!({"start":position(text,name),"end":position(text,name+4)});
    assert_eq!(
        lsp.request(
            "textDocument/colorPresentation",
            json!({"textDocument":{"uri":path},"range":invalid,"color":colors[4]["color"]})
        )
        .await,
        json!([])
    );
    assert_eq!(colors[10]["color"]["alpha"], 0.25);
    let start = text.find("$theme.color").unwrap();
    let range = json!({"start":position(text,start),"end":position(text,start+12)});
    assert_eq!(colors[2]["range"], range);
    let hover = lsp
        .request("textDocument/hover", at(&path, text, start + 8))
        .await;
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("#ff0088")
    );
    let result = lsp
        .request(
            "textDocument/colorPresentation",
            json!({"textDocument":{"uri":path},"range":range,"color":colors[4]["color"]}),
        )
        .await;
    assert_eq!(
        result[0]["textEdit"],
        json!({"range":range,"newText":"#abcdef80"})
    );
    assert!(fret_syntax::parse_expr(result[0]["label"].as_str().unwrap()).is_ok());
}

#[tokio::test]
async fn incomplete_hex_fix_only_replaces_the_color_candidate() {
    let (_dir, root) = temp_workspace();
    let path = uri(&root.join("main.fret"));
    let text = "@fret(1)\nexport component Main() { text(\"🐈\", color: #12345) }";
    let mut lsp = Session::new(&root).await;
    lsp.open(&path, 4, text).await;
    let diagnostics = lsp.diagnostics(&path, Some(4)).await;
    let issue = diagnostics
        .iter()
        .find(|d| d["code"] == "syntax.invalid-color")
        .unwrap();
    let start = text.find('#').unwrap();
    let range = json!({"start":position(text,start),"end":position(text,start+6)});
    let actions = lsp
        .request(
            "textDocument/codeAction",
            json!({"textDocument":{"uri":path},"range":range,"context":{"diagnostics":[issue]}}),
        )
        .await;
    assert_eq!(
        actions[0]["edit"]["documentChanges"][0]["edits"][0],
        json!({"range":range,"newText":"#123455"})
    );
}

#[tokio::test]
async fn hardware_inlays_resolve_imported_tokens_and_theme_overrides() {
    let (_dir, root) = temp_workspace();
    let palette = uri(&root.join("palette.fret"));
    let main = uri(&root.join("main.fret"));
    let palette_src = r#"@fret(1)
export tokens Palette {
    clear: Color = #0000
    clear_alias: Color = $Palette.clear
    opaque: Color = #112233
    spacing: Length = 8dp
}
export theme solid for Palette {
    clear = #445566
}
"#;
    let main_src = r#"@fret(1)
import { Palette, solid } from "./palette.fret"
export component Main() {
    col {
        row(bg: $Unknown.surface)
        row(bg: $Palette.spacing)
        row(bg: $Palette.clear)
        row(bg: $Palette.clear_alias)
        row(bg: $Palette.opaque)
        col() @theme(apply: solid) {
            row(bg: $Palette.clear)
            row(bg: $Palette.clear_alias)
        }
        col() @theme(apply: MissingTheme) {
            row(bg: $Palette.opaque)
        }
    }
}
"#;
    let mut lsp = Session::new(&root).await;
    lsp.open(&palette, 1, palette_src).await;
    lsp.open(&main, 1, main_src).await;
    let hints = lsp
        .request(
            "textDocument/inlayHint",
            json!({
                "textDocument": { "uri": main },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": position(main_src, main_src.len())
                }
            }),
        )
        .await;
    let fs_simple_lines: Vec<u64> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter(|hint| {
            hint["label"]
                .as_str()
                .is_some_and(|label| label.contains("fs_simple"))
        })
        .map(|hint| hint["position"]["line"].as_u64().unwrap())
        .collect();
    assert_eq!(fs_simple_lines, vec![8, 10, 11], "{hints}");
}
#[tokio::test]
async fn composition_members_complete_navigate_and_show_the_origin_contract() {
    let (_directory, root) = temp_workspace();
    let leaf = r#"@fret(1)
export component Leaf() {
    event edit(value: Int)
    row as export part trigger: Skin<Paint> {
        slot header(title: "title") { text("default") }
    }
}
"#;
    let source = r#"@fret(1)
import "./leaf.fret" as ui
component Wrapper() {
    ui::Leaf() {
        export part { exposed = trigger }
        export on { change = edit }
        fill header => slot titlebar
    }
}
export component Main() {
    Wrapper() {
        on change => { }
        override part exposed { opacity: 0.5 }
        fill titlebar(title: caption) { text(caption) }
    }
}
"#;
    let leaf_path = root.join("leaf.fret");
    fs::write(&leaf_path, leaf).unwrap();
    let leaf_uri = uri(&leaf_path);
    let file = uri(&root.join("main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, source).await;

    for (site, prefix, label) in [
        ("trigger", 2, "trigger"),
        ("edit", 2, "edit"),
        ("change =>", 2, "change"),
        ("titlebar(title", 12, "title"),
        ("titlebar(title", 4, "titlebar"),
    ] {
        let offset = source.find(site).unwrap() + prefix;
        let items = lsp
            .request_at("textDocument/completion", &file, source, offset)
            .await;
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == label),
            "{site}: {items}"
        );
    }

    for (site, prefix, target, expected) in [
        (
            "trigger",
            0,
            &leaf_uri,
            position(leaf, leaf.find("trigger").unwrap()),
        ),
        (
            "edit",
            0,
            &leaf_uri,
            position(leaf, leaf.find("edit").unwrap()),
        ),
        (
            "fill header",
            5,
            &leaf_uri,
            position(leaf, leaf.find("header").unwrap()),
        ),
        (
            "titlebar(title",
            0,
            &file,
            position(source, source.find("titlebar").unwrap()),
        ),
        (
            "titlebar(title",
            9,
            &leaf_uri,
            position(leaf, leaf.find("title:").unwrap()),
        ),
    ] {
        let offset = source.find(site).unwrap() + prefix;
        let definition = lsp
            .request_at("textDocument/definition", &file, source, offset)
            .await;
        assert_eq!(
            definition[0]["uri"],
            target.as_str(),
            "{site}: {definition}"
        );
        assert_eq!(
            definition[0]["range"]["start"], expected,
            "{site}: {definition}"
        );
    }
    let hover = lsp
        .request_at(
            "textDocument/hover",
            &file,
            source,
            source.find("change =>").unwrap(),
        )
        .await;
    assert!(hover.to_string().contains("value: Int"), "{hover}");
    let outline = lsp
        .request(
            "textDocument/documentSymbol",
            json!({"textDocument": {"uri": file}}),
        )
        .await;
    let wrapper = outline
        .as_array()
        .unwrap()
        .iter()
        .find(|symbol| symbol["name"] == "Wrapper")
        .unwrap();
    for member in ["exposed", "change", "titlebar"] {
        assert!(
            wrapper["children"]
                .as_array()
                .unwrap()
                .iter()
                .any(|symbol| symbol["name"] == member),
            "{wrapper}"
        );
    }
}
