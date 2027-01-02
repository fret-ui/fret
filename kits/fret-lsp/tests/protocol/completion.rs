#[tokio::test]
async fn actual_property_completion_uses_canonical_authoring_properties() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("actual.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (version, (prefix, expected)) in [
        ("wi", None),
        ("pad", Some("pad")),
        ("w", Some("w")),
        ("offset_", Some("offset_inline")),
        ("offset_b", Some("offset_block")),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!("@fret(1)\nexport component Main() {{ row({prefix}) }}\n");
        let cursor = source.find("row(").unwrap() + "row(".len() + prefix.len();
        lsp.replace_text(&file, version as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let labels: Vec<_> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect();
        for illegal in [
            "width",
            "min_width",
            "max_width",
            "padding",
            "padding-left",
            "padding_left",
            "offset_x",
            "offset_y",
            "flex_grow",
            "container.width",
        ] {
            assert!(!labels.contains(&illegal), "{prefix}: {labels:?}");
        }
        if let Some(expected) = expected {
            assert_eq!(
                labels.iter().filter(|&&label| label == expected).count(),
                1,
                "{prefix}: {labels:?}"
            );
        }
    }
}

#[tokio::test]
async fn offset_completions_follow_the_record_or_component_contract() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("offsets.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    let declarations = r#"@fret(1)
component Field(...root: Props<Placement>) { row(...root) }
component Point(offset_x: Length = 0dp, offset_y: Length = 0dp) { row }
"#;
    let physical = &["offset_x", "offset_y"];
    let logical = &["offset_block", "offset_inline"];
    for (version, (call, expected)) in [
        ("Field(offset_|)", logical),
        ("Point(offset_|)", physical),
        ("row(box_shadow: { offset_| })", physical),
        ("row(box_shadow: [{ color: #fff }, { offset_| }])", physical),
        (
            r#"text("a", text_shadow: { color: #fff, offset_| })"#,
            physical,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let marked = format!("{declarations}export component Main() {{ {call} }}\n");
        let cursor = marked.find('|').unwrap();
        let source = marked.replace('|', "");
        lsp.replace_text(&file, version as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result.as_array().unwrap();
        let labels: Vec<_> = items
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, expected, "{call}");
        for item in items {
            assert_eq!(
                item["textEdit"]["newText"],
                format!("{}: ", item["label"].as_str().unwrap()),
                "{call}"
            );
        }
    }
}

#[tokio::test]
async fn root_props_completions_follow_native_and_component_roots() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("root_props.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    let declarations = r#"@fret(1)
component Field(...root: Props<Layout, Paint, Typography>) { text_input(value: "", ...root) }
component First(...root: Props<Layout, Paint, Typography>) { Field(...root) }
component Second(...root: Props<Layout, Paint, Typography>) { First(...root) }
component TextArea(...root: Props<Layout, Paint, Typography>) { Second(...root) }
"#;
    let narrowed = r#"
component PaintField(...root: Props<Paint, Typography>) { text_input(value: "", ...root) }
component Narrowed(...root: Props<Layout, Paint, Typography>) { PaintField(...root) }
"#;
    for (index, (name, layout)) in [("Field", true), ("TextArea", true), ("Narrowed", false)]
        .into_iter()
        .enumerate()
    {
        let extra = if layout { "" } else { narrowed };
        let marked = format!("{declarations}{extra}export component Main() {{ {name}(|) }}\n");
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        lsp.replace_text(&file, index as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result
            .as_array()
            .unwrap_or_else(|| panic!("{marked}: {result}"));
        assert_eq!(
            items.iter().any(|item| item["label"] == "w"),
            layout,
            "{marked}: {result}"
        );
        let caret = items
            .iter()
            .find(|item| item["label"] == "caret_color")
            .unwrap_or_else(|| panic!("{marked}: {result}"));
        assert_eq!(caret["textEdit"]["newText"], "caret_color: ");
        assert!(
            items.iter().all(|item| item["label"] != "value"),
            "{marked}: {result}"
        );
        if layout {
            let edited = marked.replace('|', "caret_color: #fff");
            fret_data::parse_blueprint(&edited)
                .unwrap()
                .compile(&[])
                .unwrap();
        }
    }
}

#[tokio::test]
async fn root_completions_respect_semantics_and_mixed_border_grants() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("root_props.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (version, grant, paint) in [
        (2, "BoxLayout - border, Paint, A11y, Hit, Typography", true),
        (3, "BoxLayout, Paint - border", false),
    ] {
        let marked = format!(
            "@fret(1)\ncomponent Panel(...root: Props<{grant}>) {{ row(...root<{grant}>) }}\nexport component Main() {{ Panel(|) }}\n"
        );
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        lsp.replace_text(&file, version, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result.as_array().unwrap();
        let offered = |key: &str| items.iter().any(|item| item["label"] == key);
        for key in [
            "border_color",
            "border_style",
            "test_id",
            "focusable",
            "focus_mode",
            "autofocus",
            "stop_propagation",
            "typography_boundary",
        ] {
            assert_eq!(offered(key), paint, "{grant}: {key}");
        }
        assert_eq!(offered("border_width"), !paint);
        assert!(offered("border"));
    }
}

#[tokio::test]
async fn partial_border_completion_projects_only_forwarded_fields() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("border.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    let mut version = 1;
    for (grant, expected) in [
        ("BoxLayout", &["width"][..]),
        ("Paint", &["color", "style"][..]),
        ("BoxLayout - border, Paint", &["color", "style"][..]),
        ("BoxLayout, Paint - border", &["width"][..]),
    ] {
        for actual in ["|", "border: { | }"] {
            let marked = format!(
                "@fret(1)\ncomponent Panel(...root: Props<{grant}>) {{ row(...root) }}\nexport component Main() {{ Panel({actual}) }}\n"
            );
            let cursor = marked.find('|').unwrap();
            let source = marked.replacen('|', "", 1);
            version += 1;
            lsp.replace_text(&file, version, &source).await;
            let result = lsp
                .request_at("textDocument/completion", &file, &source, cursor)
                .await;
            let mut labels: Vec<_> = result
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["label"].as_str().unwrap())
                .collect();
            if actual == "|" {
                assert!(labels.contains(&"border"), "{marked}: {labels:?}");
            } else {
                labels.sort_unstable();
                assert_eq!(labels, expected, "{marked}");
            }
        }
    }
}

#[tokio::test]
async fn root_props_completions_follow_cross_file_aliases_in_their_own_scope() {
    let (_directory, root) = temp_workspace();
    fs::write(
        root.join("field.fret"),
        r#"@fret(1)
export component Field(...root: Props<Paint, Typography>) { text_input(value: "", ...root) }
"#,
    )
    .unwrap();
    fs::write(
        root.join("editor.fret"),
        r#"@fret(1)
import "./field.fret" as inner
component First(...root: Props<Paint, Typography>) { inner::Field(...root) }
component Second(...root: Props<Paint, Typography>) { First(...root) }
export component Editor(...root: Props<Paint, Typography>) { Second(...root) }
"#,
    )
    .unwrap();
    let marked = r#"@fret(1)
import { Editor as TextArea } from "./editor.fret"
component Field(...root: Props<Paint>) { frame(...root) }
export component Main() { TextArea(caret_c|) }
"#;
    let cursor = marked.find('|').unwrap();
    let source = marked.replacen('|', "", 1);
    let file = uri(&root.join("main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, &source).await;
    let result = lsp
        .request_at("textDocument/completion", &file, &source, cursor)
        .await;
    let [item] = result.as_array().unwrap().as_slice() else {
        panic!("{result}");
    };
    assert_eq!(item["label"], "caret_color");
    assert_eq!(
        item["textEdit"],
        json!({
            "newText": "caret_color: ",
            "range": {
                "start": position(&source, cursor - "caret_c".len()),
                "end": position(&source, cursor),
            },
        })
    );
}

#[tokio::test]
async fn loose_file_root_props_completion_recovers_an_embedded_package_import() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("main.fret"));
    let mut lsp = Session::new(&root).await;
    let source = r#"@fret(1)
import { Icon } from "@fret_ui/icons"
component Wrapper(...root: Props<Layout, Paint>) { Icon(glyph: "", ...root) }
export component Main() { Wrapper( ) }
"#;
    lsp.open(&file, 1, source).await;
    let result = lsp
        .request_at(
            "textDocument/completion",
            &file,
            source,
            source.rfind(')').unwrap(),
        )
        .await;
    let labels: Vec<_> = result
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert!(labels.contains(&"w"), "{labels:?}");
    assert!(labels.contains(&"bg"), "{labels:?}");
    assert!(!labels.contains(&"a11y_label"), "{labels:?}");
}

#[tokio::test]
async fn root_props_completion_terminates_on_a_forwarding_cycle() {
    let (_directory, root) = temp_workspace();
    let marked = r#"@fret(1)
component First(label: String = "", ...root: Props<Layout>) { Second(...root) }
component Second(...root: Props<Layout>) { Third(...root) }
component Third(...root: Props<Layout>) { First(...root) }
export component Main() { First(|) }
"#;
    let cursor = marked.find('|').unwrap();
    let source = marked.replacen('|', "", 1);
    let file = uri(&root.join("cycle.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, &source).await;
    let result = lsp
        .request_at("textDocument/completion", &file, &source, cursor)
        .await;
    let labels: Vec<_> = result
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["label"], "{result}");
}

#[tokio::test]
async fn authoring_schema_completions_compile_in_context() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("schema.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (version, (marked, old, expected)) in [
        ("row(w: 200dp, h: 100dp) @container(axis: .|)", ".", &[".block", ".inline", ".size"][..]),
        ("row(w: 200dp, h: 100dp) @container(axis: .size) { box { when container.| > 60dp { bg: #fff } } }", "container.", &["container.h", "container.w"]),
        ("row(w: 200dp) @container(axis: .inline) { box { when container.| > 60dp { bg: #fff } } }", "container.", &["container.w"]),
        ("stack @scroll_scope { frame(opacity: scroll.progress_|) }", "scroll.progress_", &["scroll.progress_x", "scroll.progress_y"]),
        ("stack @scroll_scope { frame(opacity: scroll.can_scroll_| ? 1.0 : 0.0) }", "scroll.can_scroll_", &["scroll.can_scroll_x", "scroll.can_scroll_y"]),
        ("stack(@scroll_s|, isolation: .isolate) { scroll_view() }", "@scroll_s", &["@scroll_scope"]),
        ("frame(@fl|(duration: 160ms))", "@fl", &["@flip"]),
        ("frame @flip(duration: 160ms, curve: .|)", ".", &[".linear", ".ease", ".ease_in", ".ease_out", ".ease_in_out"]),
        ("frame @fl|(duration: 160ms)", "@fl", &["@flip"]),
        ("stack @scroll_s| { scroll_view() }", "@scroll_s", &["@scroll_scope"]),
        ("frame @flip(duration: 160ms, mode: .|)", ".", &[".redraw", ".scale"]),
        ("row @input_seat(.|)", ".", &[".hud"]),
        ("col @portal_host(space: .local, clip: .panel, modal: .local) { row &reference; frame @portal(to: &host) @anchor_to(&reference, collision: .|) }", ".", &[".flip", ".flip_shift", ".none", ".shift"]),
        ("row(w: $view.w|)", "view.w", &["view.w"]),
    ].into_iter().enumerate() {
        let marked = format!("@fret(1)\nexport component Main() {{ {} }}\n", marked.replace("col @portal_host", "col &host @portal_host"));
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        let start = cursor - old.len();
        assert_eq!(&source[start..cursor], old);
        lsp.replace_text(&file, version as i32 + 2, &source).await;
        let result = lsp.request_at("textDocument/completion", &file, &source, cursor).await;
        let items = result.as_array().unwrap_or_else(|| panic!("{marked}: {result}"));
        let labels: Vec<_> = items.iter().map(|item| item["label"].as_str().unwrap()).collect();
        assert!(!labels.contains(&"container.width"));
        for &expected in expected {
            assert!(labels.contains(&expected), "{marked}: {result}");
        }
        for item in items {
            let edit = &item["textEdit"];
            assert_eq!(edit["range"], json!({"start": position(&source, start), "end": position(&source, cursor)}));
            let mut edited = source.clone();
            edited.replace_range(start..cursor, edit["newText"].as_str().unwrap());
            let blueprint = fret_data::parse_blueprint(&edited).unwrap_or_else(|error| panic!("{edited}: {error:?}"));
            blueprint.compile(&[]).unwrap_or_else(|error| panic!("{edited}: {error:?}"));
        }
    }
}

#[tokio::test]
async fn scroll_query_and_flip_payload_completions_describe_their_types() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("feedback.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (version, (marked, expected)) in [
        (
            "stack @scroll_scope { frame(opacity: scroll.|) }",
            &[
                ("scroll.can_scroll_x", "Bool"),
                ("scroll.can_scroll_y", "Bool"),
                ("scroll.progress_x", "Ratio"),
                ("scroll.progress_y", "Ratio"),
            ][..],
        ),
        (
            "frame @flip(|)",
            &[
                ("key", "String"),
                ("duration", "Duration"),
                ("curve", "Curve"),
                ("mode", "FlipMode"),
            ],
        ),
        ("scroll_view(scroll_b|)", &[("scroll_bounce", "Value")]),
    ]
    .into_iter()
    .enumerate()
    {
        let marked = format!("@fret(1)\nexport component Main() {{ {marked} }}\n");
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        lsp.replace_text(&file, version as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result
            .as_array()
            .unwrap_or_else(|| panic!("{marked}: {result}"));
        assert_eq!(items.len(), expected.len(), "{marked}: {result}");
        for (label, ty) in expected {
            let item = items.iter().find(|item| item["label"] == *label).unwrap();
            assert!(item["detail"].as_str().unwrap().contains(ty), "{item}");
            if *label == "scroll_bounce" {
                assert_eq!(item["textEdit"]["newText"], "scroll_bounce: ");
                assert!(item.to_string().contains("max_overscroll"));
            }
        }
    }
}

#[tokio::test]
async fn completion_replaces_the_header_or_property_value() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("complete.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (version, (marked, replaced, expected)) in [
        ("|", "", &["@fret(1)"][..]),
        ("@|", "@", &["@fret(1)"]),
        ("@fr|", "@fr", &["@fret(1)"]),
        ("\n@fr|", "@fr", &["@fret(1)"]),
        ("// test\n@fr|", "@fr", &["@fret(1)"]),
        (
            "/* outer /* inner */ comment */\n@fr|",
            "@fr",
            &["@fret(1)"],
        ),
        ("\u{FEFF}@fr|", "@fr", &["@fret(1)"]),
        (
            "@fret(1)\ncomponent Main() { row(w: .fi|ll) }",
            ".fill",
            &[".fill", ".fit"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(align_x: .end|) }",
            ".end",
            &[".end"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(display: .|) }",
            ".",
            &[".auto", ".contents", ".none"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(w: |.fit) }",
            ".fit",
            &[".auto", ".fill", ".fit", ".split_lead"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(w:| .fit) }",
            ".fit",
            &[".auto", ".fill", ".fit", ".split_lead"],
        ),
        ("@fret(1)\ncomponent Main() { row(w: |(1dp)) }", "", &[]),
        (
            "@fret(1)\ncomponent Main() { row(w: |$env.width) }",
            "",
            &[],
        ),
        (
            "@fret(1)\ncomponent Main() { row(w: /* comment */ .|) }",
            ".",
            &[".auto", ".fill", ".fit", ".split_lead"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(w: /* comment */ |) }",
            "",
            &[".auto", ".fill", ".fit", ".split_lead"],
        ),
        ("@fret(1)\ncomponent Main() { row(dir: .|) }", ".", &[]),
        ("@fret(1)\ncomponent Main() { row(fit: .|) }", ".", &[]),
        (
            "@fret(1)\ncomponent Main() { row(overflow: .|) }",
            ".",
            &[".clip", ".visible"],
        ),
        (
            "@fret(1)\ncomponent Main() { row(h: .|) }",
            ".",
            &[".auto", ".fill", ".fit"],
        ),
        ("@fret(1)\nskin S { display: .| }", ".", &[".auto", ".none"]),
        (
            "@fret(1)\ncomponent Main() { scroll_view(overflow: .sc|) }",
            ".sc",
            &[".scroll"],
        ),
        (
            "@fret(1)\ncomponent Main() { flow(dir: .r|) }",
            ".r",
            &[".row"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        let start = if replaced.is_empty() {
            cursor
        } else {
            source.find(replaced).unwrap()
        };
        lsp.replace_text(&file, version as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result
            .as_array()
            .unwrap_or_else(|| panic!("{marked}: {result}"));
        assert_eq!(items.len(), expected.len(), "{marked}: {result}");
        for (item, expected) in items.iter().zip(expected) {
            assert_eq!(item["label"], *expected);
            assert_eq!(
                item["textEdit"],
                json!({
                    "newText": expected,
                    "range": {"start": position(&source, start), "end": position(&source, start + replaced.len())}
                }),
                "{marked}"
            );
        }
    }
}

#[tokio::test]
async fn completion_does_not_duplicate_an_existing_header() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("complete.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (version, marked) in [(2, "|\n@fret(1)"), (3, "@fr|et(1)"), (4, "@fr|\n@fret(1)")] {
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        lsp.replace_text(&file, version, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        assert!(
            result.is_null()
                || result
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|item| item["label"] != "@fret(1)"),
            "{marked}: {result}"
        );
    }
}

#[tokio::test]
async fn import_completion_uses_declared_exports_and_preserves_string_delimiters() {
    let (_directory, root) = temp_workspace();
    let app = root.join("app");
    let library = root.join("tile");
    let main = "@fret(1)\nexport component Main() { row() }\n";
    package(
        &app,
        &format!("{}\"@fret_ui/app\" = \"0.1.0\"\n", app_with_tile("../tile")),
        &[("main.fret", main)],
    );
    package(
        &library,
        &TILE_MANIFEST.replace("\".\"", "\"./public.fret\""),
        &[
            ("tile.fret", "@fret(1)\nexport component Tile() { row() }\n"),
            ("private.fret", "@fret(1)\ncomponent Private() { row() }\n"),
        ],
    );
    let file = uri(&app.join("src/main.fret"));
    let cases = [
        (
            r#"import { Button } from "@fret_ui/ap|""#,
            &[
                "@fret_ui/app",
                "@fret_ui/app/core",
                "@fret_ui/app/gallery",
                "@fret_ui/app/themes",
            ][..],
        ),
        (r#"import "@fret_ui/app/th|emes""#, &["@fret_ui/app/themes"]),
        (r#"import "@fret_ui/app/comp|onents/button.fret""#, &[]),
        (
            r#"import "@|""#,
            &["@fret_ui/app", "@vendor/tile/public.fret"],
        ),
        (r#"import "@vendor/tile/|""#, &["@vendor/tile/public.fret"]),
        (r#"import "@fret_ui/hud_|"#, &[]),
        (r#"import "@vendor/tile|""#, &["@vendor/tile/public.fret"]),
        (
            r#"import r"@vendor/tile/p|ublic.fret""#,
            &["@vendor/tile/public.fret"],
        ),
        (
            r##"import { Tile } from r#"@vendor/tile/p|ublic.fret"#"##,
            &["@vendor/tile/public.fret"],
        ),
        (
            r#"import "\u{40}vendor/tile/p|""#,
            &["@vendor/tile/public.fret"],
        ),
        (
            r##"import r#"@vendor/tile/p|"##,
            &["@vendor/tile/public.fret"],
        ),
    ];
    // Share one overlay so each completion does not recompile the registry dependency.
    // The unterminated string goes last so it can recover at EOF.
    let mut source = "@fret(1)".to_owned();
    let mut sites = Vec::with_capacity(cases.len());
    for (marked, expected) in cases {
        source.push('\n');
        let (before, after) = marked.split_once('|').unwrap();
        let start = source.len() + before.find('"').unwrap() + 1;
        source.push_str(before);
        let cursor = source.len();
        let end = cursor + after.find('"').unwrap_or(after.len());
        source.push_str(after);
        sites.push((marked, expected, start, cursor, end));
    }
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, &source).await;
    for (marked, expected, start, cursor, end) in sites {
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result.as_array().unwrap();
        for expected in expected {
            let item = items
                .iter()
                .find(|item| item["label"] == *expected)
                .unwrap_or_else(|| panic!("{marked}: {result}"));
            assert_eq!(
                item["textEdit"],
                json!({
                    "newText": expected,
                    "range": {"start": position(&source, start), "end": position(&source, end)}
                })
            );
        }
        assert!(items.iter().all(|item| {
            let label = item["label"].as_str().unwrap();
            let prefix = fret_syntax::decode_cooked_string_body(&source[start..cursor]).unwrap();
            label.starts_with(&prefix)
        }));
        assert!(!items.iter().any(|item| matches!(
            item["label"].as_str(),
            Some("@vendor/tile/private.fret" | "@vendor/tile" | "@fret_ui/studio")
        )));
        if expected.is_empty() {
            assert!(items.is_empty(), "{marked}: {result}");
        }
    }
}

#[tokio::test]
async fn loose_files_offer_all_official_registries() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("scratch.fret"));
    let mut lsp = Session::new(&root).await;
    let source = "@fret(1)\nimport \"@fret_ui/\"";
    lsp.open(&file, 1, source).await;
    let result = lsp
        .request_at("textDocument/completion", &file, source, source.len() - 1)
        .await;
    let items = result.as_array().unwrap();
    for package in ["app", "studio", "icons", "game", "hud_recipes", "stories"] {
        let label = format!("@fret_ui/{package}");
        assert!(items.iter().any(|item| item["label"] == label), "{label}");
    }
}

#[tokio::test]
async fn completions_resolve_partial_documents_and_context() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(
        root.join("shared.fret"),
        "@fret(1)\ncomponent Private() { row() }\nexport component Card() { row() }\n",
    )
    .unwrap();
    let uri = uri(&root.join("main.fret"));
    let start = concat!(
        "@fret(1)\nimport \"./shared.fret\" as ui\n",
        "state ready: Bool = true\n",
        "computed chosen: Bool = ready\n",
        "export component Main(title: String = \"Hello\") {\n",
    );
    let mut lsp = Session::new(root).await;
    lsp.open(&uri, 1, &format!("{start}    row()\n}}\n")).await;
    for (index, (input, expected, excluded)) in [
        ("    se|", "select", "state"),
        ("    text_|", "text_input", "select"),
        ("    text_input(placeh|: \"Hint\")", "placeholder", "path"),
        (
            "    row(gap: 2dp, align_|: .center)",
            "align_x",
            "placeholder",
        ),
        ("    ui::Ca|", "ui::Card", "ui::Private"),
        ("    text(f\"{rea|}\")", "ready", "chosen"),
        ("    text(f\"{cho|}\")", "chosen", "ready"),
        ("    text(f\"{ti|}\")", "title", "ready"),
        ("    row @ani|", "@animation", "@exit"),
    ]
    .into_iter()
    .enumerate()
    {
        let marked = format!("{start}{input}\n}}\n");
        let cursor = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        lsp.replace_text(&uri, index as i32 + 2, &text).await;
        let result = lsp
            .request_at("textDocument/completion", &uri, &text, cursor)
            .await;
        let items = result.as_array().unwrap();
        let selected = items
            .iter()
            .find(|item| item["label"] == expected)
            .unwrap_or_else(|| panic!("missing {expected} for {input}: {result}"));
        assert_eq!(selected["textEdit"]["newText"], expected);
        assert!(
            !items.iter().any(|item| item["label"] == excluded),
            "{input}: {result}"
        );
    }
}

#[tokio::test]
async fn selective_import_completion_uses_the_target_exports_through_diamond_reexports() {
    let (_directory, root) = temp_workspace();
    let leaf = r#"@fret(1)
/// Enter or leave the panel.
/// Use this animation on the root.
export keyframes pulse @deprecated(note: "Use appear", since: "2.0") { to { opacity: 1 } }
keyframes private { to { opacity: 0 } }
"#;
    let branch = "@fret(1)\nexport import { pulse as reveal } from \"./motion.fret\"\n";
    let barrel = "@fret(1)\nexport import \"./left.fret\"\nexport import \"./right.fret\"\n";
    let source = r#"@fret(1)
import { reveal } from "./barrel.fret"
export component Main() { row @animation(track: "base", frames: reveal, duration: 80ms, curve: .linear) }
"#;
    for (file, text) in [
        ("motion.fret", leaf),
        ("left.fret", branch),
        ("right.fret", branch),
        ("barrel.fret", barrel),
        ("main.fret", source),
    ] {
        fs::write(root.join(file), text).unwrap();
    }
    let main_uri = uri(&root.join("main.fret"));
    let leaf_uri = uri(&root.join("motion.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&main_uri, 1, source).await;
    let diagnostics = lsp.diagnostics(&main_uri, Some(1)).await;
    assert!(
        diagnostics.iter().all(|item| item["severity"] == 2),
        "{diagnostics:?}"
    );
    let declaration = leaf.find("pulse").unwrap();
    for (offset, _) in source.match_indices("reveal") {
        let definition = lsp
            .request_at("textDocument/definition", &main_uri, source, offset)
            .await;
        assert_eq!(
            definition,
            json!([{"uri": leaf_uri, "range": {"start": position(leaf, declaration), "end": position(leaf, declaration + "pulse".len())}}])
        );
    }

    for (version, prefix, label, target) in [
        (2, "pu", "pulse", "./motion.fret"),
        (3, "re", "reveal", "./barrel.fret"),
    ] {
        let partial = source.replace(
            "{ reveal } from \"./barrel.fret\"",
            &format!("{{ {prefix} }} from \"{target}\""),
        );
        lsp.replace_text(&main_uri, version, &partial).await;
        lsp.diagnostics(&main_uri, Some(version)).await;
        let offset = partial.find("{ ").unwrap() + 2;
        let choices = lsp
            .request_at(
                "textDocument/completion",
                &main_uri,
                &partial,
                offset + prefix.len(),
            )
            .await;
        let [item] = choices.as_array().unwrap().as_slice() else {
            panic!("{choices}")
        };
        assert_eq!(item["label"], label);
        assert_eq!(item["tags"], json!([1]));
        assert_eq!(
            item["documentation"],
            json!({"kind": "markdown", "value": "**Deprecated** since 2.0\n\nUse appear\n\nEnter or leave the panel.\nUse this animation on the root."})
        );
        assert_eq!(
            item["textEdit"],
            json!({"newText": label, "range": {"start": position(&partial, offset), "end": position(&partial, offset + prefix.len())}})
        );
    }
}

#[tokio::test]
async fn completion_keeps_names_in_their_language_context() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("types.fret"),
        r#"@fret(1)
export enum Outcome { Idle, Failed(String) }
export struct Request { label: String = "Default"; count: u64 }
export tokens Metrics { space { small: Length = 8px } }
tokens Private { hidden: Length = 5px }
"#,
    )
    .unwrap();
    fs::write(
        root.path().join("barrel.fret"),
        "@fret(1)\nexport import \"./types.fret\" as types\n",
    )
    .unwrap();
    let uri = uri(&root.path().join("complete.fret"));
    let declarations = r#"@fret(1)
import "./barrel.fret" as ui
context editing: Bool = false
skin CardSkin(quiet: Bool = false) { opacity: 0.5 }
export component Card(label: String = "Label", inout optional: String = state("Optional"), inout writer: String) {
    event activated(String)
    col {
        text(label) as export part caption: Skin<Typography>
        slot footer { text(writer) }
    }
}
"#;
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&uri, 1, declarations).await;
    for (version, (input, label, replacement, absent)) in [
        (
            "state status: ui::types::Outcome = ui::types::Outcome::|",
            "ui::types::Outcome::Failed",
            "ui::types::Outcome::Failed()",
            "Card",
        ),
        (
            "state request: ui::types::Request = { co| }",
            "count",
            "count: ",
            "Card",
        ),
        (
            "component App() { row(w: $ui::types::Metrics.space.|) }",
            "ui::types::Metrics.space.small",
            "ui::types::Metrics.space.small",
            "ui::types::Private.hidden",
        ),
        (
            "component App() { provide ed|: true; row() }",
            "editing",
            "editing",
            "Card",
        ),
        (
            "component App() { Card(wr|) }",
            "writer",
            "writer <=> ",
            "w",
        ),
        (
            "component App() { Card(la|) }",
            "label",
            "label: ",
            "layout",
        ),
        (
            "component App() { Card(opt|) }",
            "optional",
            "optional <=>? ",
            "opacity",
        ),
        (
            "component App() wraps headless::| { row() as part root }",
            "headless::Button",
            "headless::Button",
            "headless::Row",
        ),
        (
            "component App(active:Bool) { row(skin: [act| ? CardSkin : CardSkin]) }",
            "active",
            "active",
            "CardSkin",
        ),
        (
            "component App(active:Bool) { row(skin: [(act| ? CardSkin : (CardSkin))]) }",
            "active",
            "active",
            "CardSkin",
        ),
        (
            "component App(active:Bool) { row(skin: [(active ? (Car|) : CardSkin)]) }",
            "CardSkin",
            "CardSkin",
            "Card",
        ),
        (
            "component App() { row(skin: CardSkin(qu|)) }",
            "quiet",
            "quiet: ",
            "Card",
        ),
        (
            "component App() { row(skin: [CardSkin, CardSkin(qu|)]) }",
            "quiet",
            "quiet: ",
            "Card",
        ),
        (
            "skin Composed { when .hover { ...CardSkin(qu|) } }",
            "quiet",
            "quiet: ",
            "Card",
        ),
        (
            "skin Composed { ...CardSkin(qu|) }",
            "quiet",
            "quiet: ",
            "Card",
        ),
        (
            "component App() { Card { on act| => emit self::activate() } }",
            "activated",
            "activated",
            "action",
        ),
        (
            "component App() { Card { fill fo| { row() } } }",
            "footer",
            "footer",
            "focus",
        ),
        (
            "@mod override Card { part ca| { font_size: 12dp } }",
            "caption",
            "caption",
            "Card",
        ),
        (
            "component App() { Card { override part ca| { font_size: 12dp } } }",
            "caption",
            "caption",
            "Card",
        ),
        ("component App() { ro| }", "row", "row", "col"),
    ]
    .into_iter()
    .enumerate()
    {
        let marked = format!("{declarations}{input}\n");
        let byte = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        let version = version as i32 + 2;
        lsp.replace_text(&uri, version, &source).await;
        lsp.diagnostics(&uri, Some(version)).await;
        let result = lsp
            .request_at("textDocument/completion", &uri, &source, byte)
            .await;
        let items = result.as_array().unwrap();
        let selected = items
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("{input}: {result}"));
        assert_eq!(selected["textEdit"]["newText"], replacement, "{input}");
        assert!(
            !items.iter().any(|item| item["label"] == absent),
            "{input}: {result}"
        );
    }
}

#[tokio::test]
async fn completion_respects_v1_query_theme_and_fill_positions() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("complete.fret"));
    let declarations = r#"@fret(1)
tokens Palette { ink: Color = #fff }
theme light for Palette { ink = #000 }
state use_light: Bool = true
state width: Length = 10dp
state offset: Length = 3dp
state padding: Length = 2dp
component Card() { row { slot footer(label: "label", count: 3) } }
"#;
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&file, 1, declarations).await;
    for (version, (marked, label, inserted, prefix)) in [
        ("row(w: -off|)", "offset", "offset", "off"),
        ("row(w: width-pad|)", "padding", "padding", "pad"),
        ("row(w: $|)", "view.w", "view.w", ""),
        (
            "row(w: $view.safe_|)",
            "view.safe_start",
            "view.safe_start",
            "view.safe_",
        ),
        (
            "row(w: $env.keyboard_|)",
            "env.keyboard_inset_bottom",
            "env.keyboard_inset_bottom",
            "env.keyboard_",
        ),
        ("row() @theme(apply: Pal|)", "Palette", "Palette", "Pal"),
        (
            "row() @theme(apply: use_l| ? light : Palette)",
            "use_light",
            "use_light",
            "use_l",
        ),
        (
            "row() @theme(apply: use_light ? Pal| : light)",
            "Palette",
            "Palette",
            "Pal",
        ),
        (
            "row() @theme(apply: match use_l| { true => light; false => Palette })",
            "use_light",
            "use_light",
            "use_l",
        ),
        (
            "row() @theme(apply: match use_light { true => Pal|; false => light })",
            "Palette",
            "Palette",
            "Pal",
        ),
        ("Card { fill footer(|) { row() } }", "label", "label: ", ""),
        ("Card { fill footer(|", "label", "label: ", ""),
        (
            "Card { fill footer(label: x, |) { row() } }",
            "count",
            "count: ",
            "",
        ),
        (
            "Card { fill footer(la|) { row() } }",
            "label",
            "label: ",
            "la",
        ),
        (
            "Card { fill footer(label: _, co|: _) { row() } }",
            "count",
            "count",
            "co",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!("{declarations}component App() {{ {marked} }}\n");
        let cursor = source.find('|').unwrap();
        let source = source.replacen('|', "", 1);
        lsp.replace_text(&file, version as i32 + 2, &source).await;
        let items = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let item = items
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("{marked}: {items}"));
        assert_eq!(item["textEdit"]["newText"], inserted, "{marked}");
        assert_eq!(
            item["textEdit"]["range"]["start"],
            position(&source, cursor - prefix.len()),
            "{marked}"
        );
        assert_eq!(
            item["textEdit"]["range"]["end"],
            position(&source, cursor),
            "{marked}"
        );
    }
}

#[tokio::test]
async fn unclosed_fill_completes_remaining_named_arguments_after_trivia() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("fill.fret"));
    let unfinished = "@fret(1)\ncomponent Card() { row { slot footer(label: \"label\", count: 3) } }\ncomponent App() { Card { fill footer(label: x,";
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&file, 1, unfinished).await;
    for (index, suffix) in ["", " ", "\n    ", " /* fields */\n    "]
        .into_iter()
        .enumerate()
    {
        let source = format!("{unfinished}{suffix}");
        lsp.replace_text(&file, index as i32 + 2, &source).await;
        let cursor = source.len();
        let items = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = items.as_array().unwrap();
        assert_eq!(items.len(), 1, "{suffix:?}");
        assert!(items.iter().all(|item| item["label"] != "relay"));
        for (item, (label, text)) in items.iter().zip([("count", "count: ")]) {
            assert_eq!(item["label"], label, "{suffix:?}");
            assert_eq!(item["textEdit"]["newText"], text, "{suffix:?}");
            assert_eq!(
                item["textEdit"]["range"],
                json!({
                    "start": position(&source, cursor),
                    "end": position(&source, cursor),
                }),
                "{suffix:?}"
            );
        }
    }
}

#[tokio::test]
async fn local_and_imported_root_grants_merge_with_declared_inputs() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("main.fret"));
    let widget = "export component Switch(checked: Bool = false, ...root: Props<Layout, Paint>) { row(...root) }";
    fs::write(root.join("widget.fret"), format!("@fret(1)\n{widget}\n")).unwrap();
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (i, decl) in [widget, "import { Switch } from \"./widget.fret\""]
        .iter()
        .enumerate()
    {
        let source = format!("@fret(1)\n{decl}\nexport component Main() {{ Switch(h: 20dp, ) }}\n");
        lsp.replace_text(&file, i as i32 + 2, &source).await;
        let result = lsp
            .request_at(
                "textDocument/completion",
                &file,
                &source,
                source.rfind(')').unwrap(),
            )
            .await;
        let labels: Vec<_> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect();
        for key in ["checked", "w", "bg"] {
            assert_eq!(
                labels.iter().filter(|&&s| s == key).count(),
                1,
                "{labels:?}"
            );
        }
        for key in ["h", "font_size", "a11y_label", "root"] {
            assert!(!labels.contains(&key), "{labels:?}");
        }
    }
}

#[tokio::test]
async fn directive_positions_preserve_module_declarations_and_exclude_layout_queries() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("positions.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (i, marked) in [
        "@|",
        "@m|",
        "@mo|",
        "@mod|",
        "@mo|d override",
        "@mod override|",
        "export component Main() { frame { @fl|(duration: 160ms) } }",
        "export component Main() { frame(w: scroll.can_scroll_| ? 10dp : 20dp) }",
    ]
    .into_iter()
    .enumerate()
    {
        let module = marked.starts_with('@');
        let marked = format!("@fret(1)\n{marked}\n");
        let cursor = marked.find('|').unwrap();
        let source = marked.replace('|', "");
        lsp.replace_text(&file, i as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result.as_array().unwrap();
        if module {
            let item = items
                .iter()
                .find(|item| item["label"] == "@mod override")
                .unwrap_or_else(|| panic!("{marked}: {result}"));
            assert_eq!(item["textEdit"]["newText"], "@mod override");
            assert_eq!(
                item["textEdit"]["range"],
                json!({
                    "start": position(&source, "@fret(1)\n".len()),
                    "end": position(&source, source.trim_end().len()),
                })
            );
        } else {
            assert!(
                items.iter().all(|item| item["label"] != "@flip"
                    && !item["label"].as_str().unwrap().starts_with("scroll.")),
                "{marked}: {result}"
            );
        }
    }
}

#[tokio::test]
async fn incomplete_expression_keeps_sibling_intrinsic_hover_and_completion() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("partial.fret"));
    let mut lsp = Session::new(&root).await;
    let source = "@fret(1)\nexport component Main() { col { row(gap: 1dp + )\n row(pad: 2dp, gap: 4dp) } }\n";
    lsp.open(&file, 1, source).await;
    let issues = lsp.diagnostics(&file, Some(1)).await;
    assert!(issues.iter().any(|d| d["severity"] == 1), "{issues:?}");
    assert!(!issues.iter().any(|d| d["code"] == "E205"), "{issues:?}");
    let gap = source.rfind("gap:").unwrap();
    let hover = lsp
        .request_at("textDocument/hover", &file, source, gap + 1)
        .await;
    let text = hover["contents"]["value"].as_str().unwrap();
    let prop = fret_tooling::catalog::AuthoringSchema::intrinsic("gap").unwrap();
    assert!(
        text.contains(prop.summary()) && text.contains("Length"),
        "{text}"
    );
    let choices = lsp
        .request_at("textDocument/completion", &file, source, gap + 2)
        .await;
    assert!(
        choices
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "gap" && item["detail"] == "Length"),
        "{choices}"
    );
}

#[tokio::test]
async fn sema_poison_has_one_precise_range_and_recovers_on_edit() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("poison.fret"));
    let mut lsp = Session::new(&root).await;
    let source = "@fret(1)\nexport component Main() { let broken: Length = true; let dependent = broken.bad + 2dp; row(pad: 2dp, gap: dependent) }\n";
    lsp.open(&file, 1, source).await;
    let issues = lsp.diagnostics(&file, Some(1)).await;
    let errors = issues
        .iter()
        .filter(|d| d["severity"] == 1)
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1, "{issues:?}");
    let at = source.find("true").unwrap();
    assert_eq!(errors[0]["code"], "E205");
    assert_eq!(
        errors[0]["range"],
        json!({"start":position(source,at),"end":position(source,at+4)})
    );
    let pad = source.find("pad:").unwrap();
    let hover = lsp
        .request_at("textDocument/hover", &file, source, pad + 1)
        .await;
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Insets"),
        "{hover}"
    );
    let choices = lsp
        .request_at("textDocument/completion", &file, source, pad + 2)
        .await;
    assert!(
        choices
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "pad"
                && item["detail"].as_str().unwrap().starts_with("Insets")),
        "{choices}"
    );
    let fixed = source
        .replace("true", "2dp")
        .replace("broken.bad", "broken");
    lsp.replace_text(&file, 2, &fixed).await;
    let issues = lsp.diagnostics(&file, Some(2)).await;
    assert!(!issues.iter().any(|d| d["severity"] == 1), "{issues:?}");
}

#[tokio::test]
async fn layout_bounds_never_recover_controller_docs() {
    let (_directory, root) = temp_workspace();
    let mut lsp = Session::new(&root).await;
    for (name, extra) in [("valid", ""), ("partial", ",gap: 1dp + ")] {
        let file = uri(&root.join(format!("{name}.fret")));
        let source = format!("@fret(1)\nexport component Main() {{ row(min: 1{extra}) }}\n");
        lsp.open(&file, 1, &source).await;
        let at = source.find("min:").unwrap() + 2;
        let hover = lsp
            .request_at("textDocument/hover", &file, &source, at)
            .await;
        assert!(!hover.to_string().contains("Numeric controller"), "{hover}");
        let items = lsp
            .request_at("textDocument/completion", &file, &source, at)
            .await;
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["label"] != "min"),
            "{items}"
        );
    }
}

#[tokio::test]
async fn scalar_math_completion_and_hover_respect_call_scope() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("math.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (i, (body, label, signature, offered)) in [
        (
            "export component App() { row(opacity: sqrt(4)) }",
            "sqrt",
            "sqrt(x: Number) -> Number",
            true,
        ),
        (
            "export component App() { let n = hypot(3, 4)\n row() }",
            "hypot",
            "hypot(x: Number, y: Number) -> Number",
            true,
        ),
        (
            "fn sqrt(x: Bool) -> Number = 1.0\nexport component App() { row(opacity: sqrt(true)) }",
            "sqrt",
            "sqrt(x: Number) -> Number",
            false,
        ),
        (
            "export component App() { row(opacity: lib::sqrt(4)) }",
            "sqrt",
            "sqrt(x: Number) -> Number",
            false,
        ),
        (
            "export component App() { row(sqrt: 1) }",
            "sqrt",
            "sqrt(x: Number) -> Number",
            false,
        ),
        (
            "export component App(n: sqrt) { row() }",
            "sqrt",
            "sqrt(x: Number) -> Number",
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!("@fret(1)\n{body}\n");
        let cursor = source.rfind(label).unwrap() + 2;
        lsp.replace_text(&file, i as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result.as_array().unwrap();
        assert_eq!(
            items
                .iter()
                .any(|item| item["label"] == label && item["detail"] == signature),
            offered,
            "{source}: {result}"
        );
        if offered {
            assert!(
                items
                    .iter()
                    .all(|item| item["label"].as_str().unwrap().starts_with(&label[..2]))
            );
        }
        let hover = lsp
            .request_at("textDocument/hover", &file, &source, cursor)
            .await;
        assert_eq!(
            hover.to_string().contains(signature),
            offered,
            "{source}: {hover}"
        );
    }
}

#[tokio::test]
async fn prelude_completion_in_empty_arguments_respects_dag_owner() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("math.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    let mut version = 1;
    for (body, component) in [
        ("export component App() { row(opacity: candidate) }", true),
        ("skin Tone { opacity: candidate }", false),
        (
            "@mod override App { part panel { opacity: candidate } }",
            false,
        ),
    ] {
        for expression in ["hypot(3, |)", "sqrt(|)", "hypot(3, sq|)", "inp|"] {
            let marked = format!("@fret(1)\n{body}\n").replace("candidate", expression);
            let cursor = marked.find('|').unwrap();
            let source = marked.replace('|', "");
            version += 1;
            lsp.replace_text(&file, version, &source).await;
            let result = lsp
                .request_at("textDocument/completion", &file, &source, cursor)
                .await;
            let items = result.as_array().unwrap();
            let offered = |name: &str| items.iter().any(|item| item["label"] == name);
            let prefix = marked[..cursor]
                .rsplit(|ch: char| !ch.is_ascii_alphanumeric())
                .next()
                .unwrap();
            for name in ["sqrt", "hypot", "sin", "cos", "atan2"] {
                assert_eq!(
                    offered(name),
                    name.starts_with(prefix),
                    "{name} in {marked}: {result}"
                );
            }
            for name in ["t", "is_provided", "input_prompt", "rich", "span"] {
                assert_eq!(
                    offered(name),
                    component && name.starts_with(prefix),
                    "{name} in {marked}: {result}"
                );
            }
        }
    }
}

#[tokio::test]
async fn keyed_lookup_completion_respects_dag_owner() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("lookups.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    let mut version = 1;
    for (body, scans) in [
        ("export component App() { row(opacity: candidate) }", true),
        ("skin Tone { opacity: candidate }", false),
        (
            "@mod override App { part panel { opacity: candidate } }",
            false,
        ),
    ] {
        for label in ["lookup", "find_key", "contains"] {
            let source = format!("@fret(1)\n{body}\n").replace("candidate", label);
            let cursor = source.find(label).unwrap() + 3;
            version += 1;
            lsp.replace_text(&file, version, &source).await;
            let result = lsp
                .request_at("textDocument/completion", &file, &source, cursor)
                .await;
            let offered = result
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == label);
            assert_eq!(offered, scans || label == "lookup", "{source}: {result}");
        }
    }
}

#[tokio::test]
async fn completion_respects_layout_domains_and_atomic_exclusions() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;
    for (i, (caps, allowed, excluded)) in [
        (
            "Placement - margin_top",
            "margin_x",
            ["margin", "margin_y", "pad", "overflow"],
        ),
        (
            "BoxLayout - pad_start",
            "pad_y",
            ["pad", "pad_x", "margin", "overflow"],
        ),
        (
            "LayoutShared - overflow_x",
            "overflow_y",
            ["overflow", "overflow_x", "pad", "w"],
        ),
        ("LayoutShared", "overflow", ["margin", "pad", "w", "gap"]),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!(
            r#"@fret(1)
component Nested(...root: Props<{caps}>) {{ row(...root) }}
export component Main() {{ Nested() }}
"#
        );
        lsp.replace_text(&file, i as i32 + 2, &source).await;
        let result = lsp
            .request_at(
                "textDocument/completion",
                &file,
                &source,
                source.rfind(')').unwrap(),
            )
            .await;
        let labels: Vec<_> = result
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["label"].as_str())
            .collect();
        assert!(labels.contains(&allowed), "{labels:?}");
        for name in excluded {
            assert!(!labels.contains(&name), "{labels:?}");
        }
    }
}

#[tokio::test]
async fn completion_in_delegated_slot_uses_renamed_payload() {
    let (_dir, root) = temp_workspace();
    let file = uri(&root.join("main.fret"));
    let mut lsp = Session::new(&root).await;
    let marked = r#"@fret(1)
component Table() { row { slot value(count: 3) } }
component DataTable() { Table { fill value(count: n) => slot cell(row: n) { row } } }
component Main() { DataTable { fill cell(|) { row } } }
"#;
    let source = marked.replace('|', "");
    lsp.open(&file, 1, &source).await;
    let items = lsp
        .request_at(
            "textDocument/completion",
            &file,
            &source,
            marked.find('|').unwrap(),
        )
        .await;
    let labels: Vec<_> = items
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(
        labels.contains(&"row") && !labels.contains(&"count"),
        "{labels:?}"
    );
}

#[tokio::test]
async fn local_spread_and_skin_list_calls_resolve_the_skin_declaration() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("layers.fret"));
    let source = r#"@fret(1)
skin Accent(flag: Bool = false) { when flag { opacity: 0.5 } }
skin Base { when .checked { ...Accent(flag: true) } }
export component Main() { row(skin: [Base, Accent(flag: true)]) }
"#;
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, source).await;
    let start = source.find("Accent").unwrap();
    for (offset, _) in source.match_indices("Accent").skip(1) {
        let at = at(&file, source, offset + 2);
        let def = lsp.request("textDocument/definition", at.clone()).await;
        assert_eq!(
            def,
            json!([{"uri":file, "range": {"start":position(source,start), "end":position(source,start+6)}}])
        );
        let hover = lsp.request("textDocument/hover", at).await;
        assert!(hover.to_string().contains("Accent"), "{hover:?}");
    }
}

#[tokio::test]
async fn skin_list_ternary_condition_completes_value_symbols() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("conditional.fret"));
    let mut lsp = Session::new(&root).await;
    let source = r#"@fret(1)
skin Base {opacity:0.25}
export component Main(active:Bool){row(skin:[act ? Base : Base])}"#;
    lsp.open(&file, 1, source).await;
    for (token, expected, absent) in [("act ?", "active", "Base"), ("Base :", "Base", "active")] {
        let cursor = source.find(token).unwrap() + 3;
        let result = lsp
            .request_at("textDocument/completion", &file, source, cursor)
            .await;
        let contains = |name: &str| {
            result
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["label"] == name)
        };
        assert!(contains(expected) && !contains(absent), "{token} {result}");
    }
}
