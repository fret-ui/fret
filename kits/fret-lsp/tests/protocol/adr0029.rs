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
    row &card(...root<Layout - pad, Paint>) @state_scope(panel) @item_group @wire(headless::Tabs::Panel)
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
            &["@wire", "@item_group", "@theme", "@state_scope"],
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
    row &card @state_scope(panel) @item_group @wire(headless::Tabs::Panel)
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
        ("@state_scope(panel)", 13, "scope::panel"),
        ("@state_scope(panel)", 4, "scope::panel"),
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

fn byte_of_lsp_position(source: &str, pos: &Value) -> usize {
    let target_line = pos["line"].as_u64().unwrap() as usize;
    let target_col = pos["character"].as_u64().unwrap() as usize;
    let mut offset = 0usize;
    for (line, seg) in source.split_inclusive('\n').enumerate() {
        if line == target_line {
            let mut utf16 = 0usize;
            for (rel, ch) in seg.char_indices() {
                if utf16 >= target_col {
                    return offset + rel;
                }
                utf16 += ch.len_utf16();
            }
            return offset + seg.len();
        }
        offset += seg.len();
    }
    source.len()
}

fn apply_completion_item(source: &str, item: &Value) -> String {
    let edit = &item["textEdit"];
    let start = byte_of_lsp_position(source, &edit["range"]["start"]);
    let end = byte_of_lsp_position(source, &edit["range"]["end"]);
    let new_text = edit["newText"].as_str().unwrap();
    let mut out = String::with_capacity(source.len() + new_text.len());
    out.push_str(&source[..start]);
    out.push_str(new_text);
    out.push_str(&source[end..]);
    out
}

#[tokio::test]
async fn adr0029_p2_regressions_token_patch_when_else_scopes_caps_colors_and_comments() {
    let (_directory, root) = temp_workspace();
    let file = uri(&root.join("adr0029_p2.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, "").await;

    // P2-3: Token completion at `$Ui|.bg` replaces the full TokenPath (no `$Ui.ink.bg` duplication).
    let p2_3_lhs = "@fret(1)\ntokens Ui {\n    bg: Color = #112233\n    ink: Color = #ffffff\n}\ncomponent A() {\n    row @theme(patch: { $Ui|.bg: #000000 })\n}\n";
    let cursor = p2_3_lhs.find('|').unwrap();
    let src = p2_3_lhs.replacen('|', "", 1);
    lsp.replace_text(&file, 2, &src).await;
    let items = lsp
        .request_at("textDocument/completion", &file, &src, cursor)
        .await;
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["label"] == "Ui.ink")
        .unwrap_or_else(|| panic!("missing Ui.ink in {items}"));
    let applied = apply_completion_item(&src, item);
    assert!(
        applied.contains("$Ui.ink: #000000"),
        "expected full TokenPath replacement without `.bg` suffix: {applied}"
    );
    assert!(!applied.contains("$Ui.ink.bg"), "{applied}");

    // P2-3 (RHS): Token completion at `$Ui.bg: $Ui|.ink` also replaces the full TokenPath.
    let p2_3_rhs = "@fret(1)\ntokens Ui {\n    bg: Color = #112233\n    ink: Color = #ffffff\n}\ncomponent A() {\n    row @theme(patch: { $Ui.bg: $Ui|.ink })\n}\n";
    let cursor = p2_3_rhs.find('|').unwrap();
    let src = p2_3_rhs.replacen('|', "", 1);
    lsp.replace_text(&file, 3, &src).await;
    let items = lsp
        .request_at("textDocument/completion", &file, &src, cursor)
        .await;
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["label"] == "Ui.bg")
        .unwrap_or_else(|| panic!("missing Ui.bg in {items}"));
    let applied = apply_completion_item(&src, item);
    assert!(
        applied.contains("$Ui.bg: $Ui.bg }"),
        "expected full RHS TokenPath replacement: {applied}"
    );
    assert!(!applied.contains("$Ui.bg.ink"), "{applied}");

    // P2-4: `@theme(patch: ...)` must never suggest dynamic `$view.*`, `$env.*`, `$scroll.*`, or `$container.*`.
    for (ver, marked) in [
        (
            4,
            "@fret(1)\ntokens Ui { bg: Color = #112233 }\ncomponent A() { row @theme(patch: { $Ui.bg: $view.| }) }\n",
        ),
        (
            5,
            "@fret(1)\ntokens Ui { bg: Color = #112233 }\ncomponent A() { row @theme(patch: { $Ui.bg: $env.| }) }\n",
        ),
        (
            6,
            "@fret(1)\ntokens Ui { bg: Color = #112233 }\ncomponent A() { row @theme(patch: { $Ui.bg: $scroll.| }) }\n",
        ),
    ] {
        let cursor = marked.find('|').unwrap();
        let src = marked.replacen('|', "", 1);
        lsp.replace_text(&file, ver, &src).await;
        let items = lsp
            .request_at("textDocument/completion", &file, &src, cursor)
            .await;
        let labels: Vec<_> = items
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["label"].as_str())
            .collect();
        assert!(
            labels.iter().all(|l| {
                !l.starts_with("view.")
                    && !l.starts_with("env.")
                    && !l.starts_with("scroll.")
                    && !l.starts_with("$scroll.")
                    && !l.starts_with("container.")
                    && !l.starts_with("$container.")
            }),
            "dynamic query leaked in @theme(patch:) for `{marked}`: {labels:?}"
        );
    }

    // P2-5: `else when .la|`, `&card.|`, `scope::panel.|`, and `else when &card.ho|`
    for (ver, marked, pick, expected_snippet) in [
        (
            7,
            "@fret(1)\ncomponent A() {\n    row {\n        when .hover { opacity: 1 } else when .la| { opacity: 0.5 }\n    }\n}\n",
            ".last_item",
            "else when .last_item {",
        ),
        (
            8,
            "@fret(1)\ncomponent A() {\n    row &card {\n        when &card.| { opacity: 1 }\n    }\n}\n",
            "hover",
            "when &card.hover {",
        ),
        (
            9,
            "@fret(1)\ncomponent A() {\n    row @state_scope(panel) {\n        col {\n            when scope::panel.| { opacity: 1 }\n        }\n    }\n}\n",
            "focused",
            "when scope::panel.focused {",
        ),
        (
            10,
            "@fret(1)\ncomponent A() {\n    row &card {\n        when .hover { opacity: 1 } else when &card.ho| { opacity: 0.5 }\n    }\n}\n",
            "hover",
            "else when &card.hover {",
        ),
    ] {
        let cursor = marked.find('|').unwrap();
        let src = marked.replacen('|', "", 1);
        lsp.replace_text(&file, ver, &src).await;
        let items = lsp
            .request_at("textDocument/completion", &file, &src, cursor)
            .await;
        let item = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["label"] == pick)
            .unwrap_or_else(|| panic!("missing `{pick}` in `{marked}`: {items}"));
        let applied = apply_completion_item(&src, item);
        assert!(
            applied.contains(expected_snippet),
            "expected `{expected_snippet}` after applying `{pick}` to `{marked}`, got:\n{applied}"
        );
        assert!(
            !applied.contains(".."),
            "double dot inserted for `{marked}`:\n{applied}"
        );
    }

    // P2-6: `scope::|` only walks enclosing non-portal ancestors and shadows by nearest ancestor.
    let scope_template = r#"@fret(1)
component Foreign() {
    row @state_scope(foreign) { text("x") }
}
component Host() {
    row &host @state_scope(outer) {
        row @state_scope(sibling) { text("s") }
        row @state_scope(shared) {
            col @state_scope(shared) {
                row {
                    when scope::/*NON_PORTAL*/ { opacity: 1 }
                }
                row @portal(to: &host) @state_scope(portal_root) {
                    col @state_scope(portal_inner) {
                        when scope::/*IN_PORTAL*/ { opacity: 1 }
                    }
                }
            }
        }
    }
}
"#;
    let non_portal_src = scope_template
        .replace("/*NON_PORTAL*/", "")
        .replace("/*IN_PORTAL*/", "portal_inner.hover");
    let non_portal_cursor = non_portal_src.find("scope:: {").unwrap() + "scope::".len();
    lsp.replace_text(&file, 11, &non_portal_src).await;
    let np_items = lsp
        .request_at(
            "textDocument/completion",
            &file,
            &non_portal_src,
            non_portal_cursor,
        )
        .await;
    let np_arr = np_items.as_array().unwrap();
    let np_labels: Vec<_> = np_arr.iter().filter_map(|i| i["label"].as_str()).collect();
    assert!(np_labels.contains(&"scope::outer"), "{np_labels:?}");
    assert!(np_labels.contains(&"scope::shared"), "{np_labels:?}");
    assert!(!np_labels.contains(&"scope::sibling"), "{np_labels:?}");
    assert!(!np_labels.contains(&"scope::foreign"), "{np_labels:?}");
    assert!(!np_labels.contains(&"scope::portal_root"), "{np_labels:?}");
    assert!(!np_labels.contains(&"scope::portal_inner"), "{np_labels:?}");
    let shared_detail = np_arr
        .iter()
        .find(|i| i["label"] == "scope::shared")
        .and_then(|i| i["detail"].as_str())
        .unwrap_or_default();
    assert!(
        shared_detail.contains("`col`"),
        "expected nearest `col` ancestor to shadow outer `row`: {shared_detail}"
    );

    let in_portal_src = scope_template
        .replace("/*NON_PORTAL*/", "outer.hover")
        .replace("/*IN_PORTAL*/", "");
    let in_portal_cursor = in_portal_src.find("scope:: {").unwrap() + "scope::".len();
    lsp.replace_text(&file, 12, &in_portal_src).await;
    let ip_items = lsp
        .request_at(
            "textDocument/completion",
            &file,
            &in_portal_src,
            in_portal_cursor,
        )
        .await;
    let ip_labels: Vec<_> = ip_items
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(ip_labels.contains(&"scope::portal_inner"), "{ip_labels:?}");
    assert!(ip_labels.contains(&"scope::portal_root"), "{ip_labels:?}");
    assert!(!ip_labels.contains(&"scope::outer"), "{ip_labels:?}");
    assert!(!ip_labels.contains(&"scope::shared"), "{ip_labels:?}");
    assert!(!ip_labels.contains(&"scope::sibling"), "{ip_labels:?}");
    assert!(!ip_labels.contains(&"scope::foreign"), "{ip_labels:?}");

    // P2-7: Exact capability masks, exclusions, and partitioned root slices in call-site prop completions.
    let cap_cases: &[(&str, &[&str], &[&str])] = &[
        (
            "@fret(1)\ncomponent HitBox(...root: Props<Hit>) { row(...root) }\ncomponent Caller() { HitBox(|) }\n",
            &["hit", "hit_slop", "touch_action"],
            &["w", "bg", "opacity"],
        ),
        (
            "@fret(1)\ncomponent XformBox(...root: Props<Transform>) { row(...root) }\ncomponent Caller() { XformBox(|) }\n",
            &["rotate", "scale"],
            &["bg", "opacity", "w"],
        ),
        (
            "@fret(1)\ncomponent SplitBox(...root: Props<Layout, Typography>) {\n    row(...root<Layout - pad>) {\n        text(\"hi\", ...root<Typography>)\n    }\n}\ncomponent Caller() { SplitBox(|) }\n",
            &["w", "color", "font_size"],
            &["pad", "bg", "opacity"],
        ),
    ];
    for (idx, (marked, must_have, must_not_have)) in cap_cases.iter().enumerate() {
        let cursor = marked.find('|').unwrap();
        let src = marked.replacen('|', "", 1);
        lsp.replace_text(&file, 20 + idx as i32, &src).await;
        let items = lsp
            .request_at("textDocument/completion", &file, &src, cursor)
            .await;
        let labels: Vec<_> = items
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["label"].as_str())
            .collect();
        for needle in *must_have {
            assert!(
                labels.contains(needle),
                "cap case {idx} missing `{needle}` in {labels:?}"
            );
        }
        for forbidden in *must_not_have {
            assert!(
                !labels.contains(forbidden),
                "cap case {idx} leaked forbidden `{forbidden}` in {labels:?}"
            );
        }
    }

    // P2-8 & P2-9: `.transparent` evaluation, `.inherit` non-fallback, and schema alias parity in color + inlay.
    let patch_alias_src = r#"@fret(1)
tokens Palette as ui {
    clear: Color = #0000
    base: Color = #112233
    ink: Color = #223344
}
export component AliasPatch() {
    col @theme(patch: {
        $ui.clear: #ff0088,
        $Palette.base: .transparent,
        $ui.ink: .inherit,
    }) {
        row(bg: $Palette.clear)
        row(bg: $ui.base)
        row(bg: $Palette.ink)
    }
}
"#;
    lsp.replace_text(&file, 30, patch_alias_src).await;
    let colors = lsp
        .request(
            "textDocument/documentColor",
            json!({ "textDocument": { "uri": file } }),
        )
        .await;
    let color_list = colors.as_array().unwrap();
    let color_at = |needle: &str| {
        let offset = patch_alias_src.find(needle).unwrap();
        let pos = position(patch_alias_src, offset);
        color_list
            .iter()
            .find(|c| c["range"]["start"] == pos)
            .cloned()
    };
    let lit_pink = color_at("#ff0088").expect("missing #ff0088");
    let patched_clear = color_at("$Palette.clear").expect("missing $Palette.clear color");
    assert_eq!(
        patched_clear["color"], lit_pink["color"],
        "alias patch `$ui.clear` must apply to `$Palette.clear`: {colors}"
    );
    let patched_base = color_at("$ui.base").expect("missing $ui.base color");
    assert_eq!(
        patched_base["color"]["alpha"], 0.0,
        "`.transparent` patch must resolve to alpha 0.0, not stale opaque #112233: {colors}"
    );
    assert!(
        color_at("$Palette.ink").is_none(),
        "unevaluable `.inherit` patch must not fall back to stale #223344: {colors}"
    );

    let base_hover = lsp
        .request_at(
            "textDocument/hover",
            &file,
            patch_alias_src,
            patch_alias_src.find("$ui.base").unwrap() + 4,
        )
        .await;
    assert!(
        base_hover["contents"]["value"]
            .as_str()
            .is_some_and(|v| v.contains("#00000000")),
        "expected #00000000 hover for `.transparent`-patched `$ui.base`: {base_hover}"
    );

    let hints = lsp
        .request(
            "textDocument/inlayHint",
            json!({
                "textDocument": { "uri": file },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": position(patch_alias_src, patch_alias_src.len())
                }
            }),
        )
        .await;
    let hint_labels: Vec<_> = hints
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["label"].as_str())
        .collect();
    assert!(
        hint_labels.iter().any(|l| l.contains("fs_simple")),
        "alias-patched `$ui.clear` should trigger fs_simple inlay on `$Palette.clear`: {hint_labels:?}"
    );

    // P2-10: Semantic tokens never swallow interior comments across `.concentric`, `$Ui.bg`, `@wire(...)`, `&card.hover`, `scope::panel.focused`.
    let comments_src = r#"@fret(1)
tokens Ui { bg: Color = #112233 }
export component CommentTokens() {
    row &card @state_scope(panel) @wire(headless::/* control */Tabs::Panel)
        @theme(patch: { $Ui./* 💡 */bg: #ffffff }) {
        when &/* h */card./* st */hover || scope::/* s */panel./* sf */focused {
            radius: ./* radius */concentric
            bg: $Ui./* 💡 */bg
        }
    }
}
"#;
    lsp.replace_text(&file, 31, comments_src).await;
    let sem = lsp
        .request(
            "textDocument/semanticTokens/full",
            json!({ "textDocument": { "uri": file } }),
        )
        .await;
    let data = sem["data"].as_array().unwrap();
    let mut decoded = Vec::new();
    let mut line = 0u32;
    let mut col = 0u32;
    for chunk in data.as_chunks::<5>().0 {
        let dl = chunk[0].as_u64().unwrap() as u32;
        let ds = chunk[1].as_u64().unwrap() as u32;
        let len = chunk[2].as_u64().unwrap() as u32;
        let ty = chunk[3].as_u64().unwrap() as u32;
        line += dl;
        col = if dl == 0 { col + ds } else { ds };
        decoded.push((line, col, len, ty));
    }
    for pair in decoded.windows(2) {
        let (l0, c0, len0, _) = pair[0];
        let (l1, c1, _, _) = pair[1];
        assert!(
            l0 < l1 || (l0 == l1 && c0 + len0 <= c1),
            "overlapping semantic tokens: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }
    for comment in [
        "/* control */",
        "/* 💡 */",
        "/* h */",
        "/* st */",
        "/* s */",
        "/* sf */",
        "/* radius */",
    ] {
        let offset = comments_src.find(comment).unwrap();
        let pos = position(comments_src, offset);
        let l = pos["line"].as_u64().unwrap() as u32;
        let c = pos["character"].as_u64().unwrap() as u32;
        let expected_len = comment.encode_utf16().count() as u32;
        assert!(
            decoded
                .iter()
                .any(|&(tl, tc, tlen, ty)| tl == l && tc == c && tlen == expected_len && ty == 16),
            "interior comment `{comment}` missing COMMENT(16) token at {l}:{c} (len {expected_len}) in {decoded:?}"
        );
    }
}

#[tokio::test]
async fn adr0029_scope_errors_keep_e310() {
    for rule in ["scope.card.hover", "&peer.hover"] {
        let (_directory, root) = temp_workspace();
        package(&root,APP_MANIFEST,&[("main.fret","@fret(1)\nexport component App(){frame}")]);
        let file = uri(&root.join("src/main.fret"));
        let source = format!("@fret(1)\nexport component App(show:Bool){{col @state_scope(card) {{if show {{frame &peer}} frame {{when {rule} {{opacity:0.5}}}}}}}}");
        let mut lsp = Session::new(&root).await;
        lsp.open(&file, 1, &source).await;
        let diagnostics = lsp.diagnostics(&file,Some(1)).await;
        assert!(diagnostics.iter().any(|d| d["code"] == "E310"),"{rule} {diagnostics:?}");
        assert!(diagnostics.iter().all(|d| d["code"] != "E000_COMPILER"),"{diagnostics:?}");
    }
}
