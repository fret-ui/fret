#[tokio::test]
async fn adr0029_semantic_tokens_full_and_range_cover_new_constructs() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("adr0029_tokens.fret"));
    let source = r#"@fret(1)
tokens Ui {
    bg: Color = #112233
    ink: Color = #ffffff
}
export component Card(
    inout? selected: RowKey?,
    inout open: Bool = state(false),
    ...root: Props<Control, Surface>,
) wraps headless::Tabs::Trigger {
    row &card(...root<Layout - pad, Paint>) state_scope panel @item_group @wire(headless::Tabs::Panel)
        @theme(patch: { $Ui.bg: #ff0088, ink: .inherit }) {
        export slot { title, caption = label }
        export on { press }
        match open {
            true => { radius: .concentric },
            _ => { radius: .parent_radius },
        }
        when .first_item || &card.hover || scope::panel.focused {
            bg: .transparent
        } else when .last_item {
            color: .inherit
        }
    }
}
"#;
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, source).await;

    let full = lsp
        .request(
            "textDocument/semanticTokens/full",
            json!({ "textDocument": { "uri": file } }),
        )
        .await;
    let data = full["data"]
        .as_array()
        .unwrap_or_else(|| panic!("expected semanticTokens data: {full}"));
    assert!(!data.is_empty());
    assert_eq!(data.len() % 5, 0);

    // Decode (line, col, len, type, mods) and verify key ADR-0029 spans exist and are non-overlapping.
    let mut decoded = Vec::new();
    let mut line = 0u32;
    let mut col = 0u32;
    for chunk in data.as_chunks::<5>().0 {
        let dl = chunk[0].as_u64().unwrap() as u32;
        let ds = chunk[1].as_u64().unwrap() as u32;
        let len = chunk[2].as_u64().unwrap() as u32;
        let ty = chunk[3].as_u64().unwrap() as u32;
        let mods = chunk[4].as_u64().unwrap() as u32;
        line += dl;
        col = if dl == 0 { col + ds } else { ds };
        assert!(len > 0, "zero-length semantic token at {line}:{col}");
        decoded.push((line, col, len, ty, mods));
    }
    for pair in decoded.windows(2) {
        let (l0, c0, len0, _, _) = pair[0];
        let (l1, c1, _, _, _) = pair[1];
        assert!(
            l0 < l1 || (l0 == l1 && c0 + len0 <= c1),
            "overlapping semantic tokens: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }

    let token_at = |needle: &str| {
        let offset = source.find(needle).unwrap_or_else(|| panic!("missing {needle}"));
        let pos = position(source, offset);
        let l = pos["line"].as_u64().unwrap() as u32;
        let c = pos["character"].as_u64().unwrap() as u32;
        decoded
            .iter()
            .copied()
            .find(|&(tl, tc, _, _, _)| tl == l && tc == c)
            .unwrap_or_else(|| panic!("no semantic token at `{needle}` ({l}:{c}): {decoded:?}"))
    };

    // Legend indices: 0=namespace, 1=type, 7=variable, 9=enumMember, 12=decorator, 13=keyword, 17=operator
    assert_eq!(token_at("inout?").3, 13);
    assert_eq!(token_at("state(false)").3, 13);
    assert_eq!(token_at("Control").3, 1);
    assert_eq!(token_at("Surface").3, 1);
    assert_eq!(token_at("headless::Tabs::Trigger").3, 0);
    assert_eq!(token_at("Trigger").3, 9);
    assert_eq!(token_at("state_scope").3, 13);
    assert_eq!(token_at("@item_group").3, 12);
    assert_eq!(token_at("@wire").3, 12);
    assert_eq!(token_at("@theme").3, 12);
    assert_eq!(token_at(".concentric").3, 9);
    assert_eq!(token_at(".parent_radius").3, 9);
    assert_eq!(token_at(".first_item").3, 9);
    assert_eq!(token_at(".last_item").3, 9);
    assert_eq!(token_at(".transparent").3, 9);
    assert_eq!(token_at(".inherit").3, 9);

    // Range request returns a strictly smaller subset within the requested lines.
    let range_tokens = lsp
        .request(
            "textDocument/semanticTokens/range",
            json!({
                "textDocument": { "uri": file },
                "range": {
                    "start": { "line": 9, "character": 0 },
                    "end": { "line": 12, "character": 0 }
                }
            }),
        )
        .await;
    let range_data = range_tokens["data"].as_array().unwrap();
    assert!(!range_data.is_empty());
    assert!(range_data.len() < data.len());
}

#[tokio::test]
async fn adr0029_completions_and_hover_cover_wire_wraps_theme_patch_sentinels_and_capabilities() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("adr0029_assist.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;

    let cases: &[(&str, &[&str])] = &[
        // 2-segment wraps still works
        (
            "@fret(1)\ncomponent A() wraps headless::| { row() }\n",
            &["headless::Button", "headless::Tabs"],
        ),
        // 3-segment wraps completes canonical controller roles
        (
            "@fret(1)\ncomponent A() wraps headless::Tabs::| { row() }\n",
            &["headless::Tabs::Tab", "headless::Tabs::Panel", "headless::Tabs::Strip"],
        ),
        // @wire inside wraps component prioritizes enclosing controller's roles
        (
            "@fret(1)\ncomponent A() wraps headless::Tabs { row @wire(|) }\n",
            &["headless::Tabs::Tab", "headless::Tabs::Panel"],
        ),
        // @wire with explicit controller prefix completes its 50-controller roles
        (
            "@fret(1)\ncomponent A() { row @wire(headless::Dialog::|) }\n",
            &["headless::Dialog::Content", "headless::Dialog::OverlayTitle", "headless::Dialog::Close"],
        ),
        // Node directive completions include @wire and @item_group
        (
            "@fret(1)\ncomponent A() { row @| }\n",
            &["@wire", "@item_group", "@theme"],
        ),
        // @theme directive accepts patch alongside apply
        (
            "@fret(1)\ncomponent A() { row @theme(|) }\n",
            &["apply", "patch"],
        ),
        // @theme(patch: { $... }) completes visible token paths
        (
            "@fret(1)\ntokens Ui { bg: Color = #112233 }\ncomponent A() { row @theme(patch: { $Ui.| }) }\n",
            &["Ui.bg"],
        ),
        // @theme(patch: { $Ui.bg: .| }) completes color sentinels
        (
            "@fret(1)\ntokens Ui { bg: Color = #112233 }\ncomponent A() { row @theme(patch: { $Ui.bg: .| }) }\n",
            &[".inherit", ".transparent"],
        ),
        // when / else when completes .first_item and .last_item
        (
            "@fret(1)\ncomponent A() { row { when .| { opacity: 1 } } }\n",
            &[".first_item", ".last_item", ".hover"],
        ),
        // radius completes .concentric and .parent_radius
        (
            "@fret(1)\ncomponent A() { row(radius: .|) }\n",
            &[".concentric", ".parent_radius"],
        ),
        // bg/color completes .inherit and .transparent
        (
            "@fret(1)\ncomponent A() { row(bg: .|) }\n",
            &[".inherit", ".transparent"],
        ),
        // Props<...> completes Control and Surface capability aliases
        (
            "@fret(1)\ncomponent A(...root: Props<|>) { row(...root) }\n",
            &["Control", "Surface", "Layout", "Paint"],
        ),
        // ...root<Layout - |> completes excluded property keys
        (
            "@fret(1)\ncomponent A(...root: Props<Control>) { row(...root<Layout - |>) }\n",
            &["pad", "gap", "w"],
        ),
    ];

    for (idx, (marked, expected)) in cases.iter().enumerate() {
        let cursor = marked.find('|').unwrap();
        let source = marked.replacen('|', "", 1);
        lsp.replace_text(&file, idx as i32 + 2, &source).await;
        let result = lsp
            .request_at("textDocument/completion", &file, &source, cursor)
            .await;
        let items = result
            .as_array()
            .unwrap_or_else(|| panic!("case {idx} `{marked}`: {result}"));
        let labels: Vec<_> = items
            .iter()
            .filter_map(|item| item["label"].as_str())
            .collect();
        for needle in *expected {
            assert!(
                labels.contains(needle),
                "case {idx} `{marked}` missing `{needle}` in {labels:?}"
            );
        }
    }

    // Hover checks across 3-segment wraps, @wire, @item_group, @theme(patch:), sentinels, state_scope, and capability aliases.
    let hover_src = r#"@fret(1)
tokens Ui { bg: Color = #112233 }
export component HoverTest(...root: Props<Control, Surface>) wraps headless::Tabs::Tab {
    row &card state_scope panel @item_group @wire(headless::Tabs::Panel)
        @theme(patch: { $Ui.bg: .transparent }) {
        when .first_item {
            radius: .concentric
            color: .inherit
        }
    }
}
"#;
    lsp.replace_text(&file, 100, hover_src).await;
    for (needle, offset, expected) in [
        ("headless::Tabs::Tab", 16, "Wire role `Tab`"),
        ("headless::Tabs::Panel", 16, "Wire endpoint `headless::Tabs::Panel`"),
        ("@wire", 2, "@wire(headless::Controller::Role)"),
        ("@item_group", 3, ".first_item"),
        ("patch:", 2, "@theme(patch:"),
        (".concentric", 3, "concentric"),
        (".inherit", 3, "rendered slot host"),
        (".transparent", 3, "#00000000"),
        (".first_item", 3, "@item_group"),
        ("state_scope panel", 13, "scope::panel"),
        ("Control", 2, "Full interactive control"),
    ] {
        let pos = hover_src.find(needle).unwrap() + offset;
        let hover = lsp
            .request_at("textDocument/hover", &file, hover_src, pos)
            .await;
        let text = hover["contents"]["value"]
            .as_str()
            .unwrap_or_else(|| panic!("missing hover for `{needle}`: {hover}"));
        assert!(
            text.contains(expected),
            "hover for `{needle}` did not contain `{expected}`: {text}"
        );
    }
}

#[tokio::test]
async fn adr0029_colors_and_inlays_work_inside_theme_patch_skin_match_and_when_else() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("adr0029_colors.fret"));
    let source = r#"@fret(1)
tokens Palette {
    clear: Color = #0000
    base: Color = #112233
}
skin Interactive(active: Bool = false) {
    match active {
        true => { backdrop_blur: 8dp },
        false => { opacity: 0.5 },
    }
    when .hover {
        opacity: 0.9
    } else when .last_item {
        isolation: .isolate
    }
}
export component Main() {
    col @theme(patch: {
        $Palette.clear: #ff0088,
        $Palette.base: with_alpha(#00ff00, 0.5),
        nested {
            accent: oklch(0.6, 0.1, 40deg, 0.8),
        },
    }) {
        row(bg: $Palette.clear)
    }
}
"#;
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, source).await;

    // 1. Document colors detect literals & expressions inside `@theme(patch: { ... })` AND resolve patched `$Palette.clear`.
    let colors = lsp
        .request(
            "textDocument/documentColor",
            json!({ "textDocument": { "uri": file } }),
        )
        .await;
    let list = colors.as_array().unwrap();
    // #0000, #112233, #ff0088, with_alpha(#00ff00, 0.5), oklch(0.6, 0.1, 40deg, 0.8), patched $Palette.clear
    assert_eq!(list.len(), 6, "{colors}");
    // Patched `$Palette.clear` inside the `@theme(patch:)` subtree resolves to `#ff0088` (same as list[2]).
    assert_eq!(list[5]["color"], list[2]["color"], "{colors}");
    assert_eq!(list[3]["color"]["alpha"], 0.5, "{colors}");
    assert!((list[4]["color"]["alpha"].as_f64().unwrap() - 0.8).abs() < 0.01, "{colors}");

    // 2. Inlay hints cover `SkinMatch` arms, `WhenElse` branches, and `@theme(patch:)` visibility!
    let hints = lsp
        .request(
            "textDocument/inlayHint",
            json!({
                "textDocument": { "uri": file },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": position(source, source.len())
                }
            }),
        )
        .await;
    let labels: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["label"].as_str())
        .collect();
    assert!(
        labels.iter().any(|l| l.contains("backdrop-blur")),
        "missing SkinMatch arm inlay: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l.contains("isolation")),
        "missing WhenElse branch inlay: {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l.contains("fs_simple")),
        "missing @theme(patch:) fs_simple inlay: {labels:?}"
    );

    // 3. Document outline and zero-panic smoke across all endpoints on an ADR-0029 module.
    let outline = lsp
        .request(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": file } }),
        )
        .await;
    assert!(!outline.as_array().unwrap().is_empty(), "{outline}");
}
