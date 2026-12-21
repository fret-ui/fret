#[tokio::test]
async fn action_hover_recovers_from_direct_and_mutual_recursive_aliases() {
    let root = tempfile::tempdir().unwrap();
    let file = uri(&root.path().join("actions.fret"));
    let source = "@fret(1)\ntype Loop = List<Loop>\ntype A = List<B>\ntype B = List<A>\naction send(Loop)\naction relay(A)\n";
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&file, 1, source).await;
    assert!(!lsp.diagnostics(&file, Some(1)).await.is_empty());

    for action in ["send", "relay"] {
        let byte = source.find(&format!("action {action}")).unwrap() + "action ".len();
        let hover = lsp
            .request_at("textDocument/hover", &file, source, byte)
            .await;
        let markdown = hover["contents"]["value"].as_str().unwrap();
        assert!(
            markdown.contains("Declared `ActionWireEnvelope`"),
            "{markdown}"
        );
        assert!(
            markdown.contains(&format!(r#""action":"{action}""#)),
            "{markdown}"
        );
    }
}

#[tokio::test]
async fn typed_action_hover_shows_exact_wire_envelopes() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("types.fret"),
        "@fret(1)\nexport type CastId = u64\nexport enum Drag { Drop(src: CastId, ids: List<CastId?>), Idle, Message(String) }\n",
    )
    .unwrap();
    let file = uri(&root.path().join("actions.fret"));
    let source = r##"@fret(1)
import "./types.fret" as types
action pause() = r#"hud.pause"#
action note(Int?) = "editor.note"
action cast(types::CastId) = "hud.cast"
action resize(col: RowKey, width: Size) = "table.resize_col"
action one(value: Int)
action drag(types::Drag)
action scale(Length)
export component Main() { button(a11y_label: "Run") { on click => { emit pause(); emit note(null) } } }
"##;
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&file, 1, source).await;
    lsp.expect_clean_diagnostics(&file, 1).await;

    let unsigned = json!({"$u64": "18446744073709551615"});
    for (site, offset, action, payload, note) in [
        ("action pause", 8, "hud.pause", json!("absent"), "NoPayload"),
        ("emit pause", 6, "hud.pause", json!("absent"), "NoPayload"),
        (
            "emit note",
            6,
            "editor.note",
            json!({"value": null}),
            "Payload(Null)",
        ),
        (
            "action note",
            8,
            "editor.note",
            json!({"value": null}),
            "9007199254740991",
        ),
        (
            "action cast",
            8,
            "hud.cast",
            json!({"value": unsigned}),
            "\"$u64\"",
        ),
        (
            "action resize",
            8,
            "table.resize_col",
            json!({"fields": {"col": unsigned, "width": "auto"}}),
            "Every declared field is required",
        ),
        (
            "action one",
            8,
            "one",
            json!({"fields": {"value": 0}}),
            "`Fields`",
        ),
        (
            "action drag",
            8,
            "drag",
            json!({"value": {"Drop": {"fields": {"ids": [null], "src": unsigned}}}}),
            "\"$u64\"",
        ),
        (
            "action scale",
            8,
            "scale",
            json!({"value": "180px"}),
            "Length",
        ),
    ] {
        let hover = lsp
            .request_at(
                "textDocument/hover",
                &file,
                source,
                source.find(site).unwrap() + offset,
            )
            .await;
        let markdown = hover["contents"]["value"].as_str().unwrap();
        assert!(markdown.contains(note), "{site}: {markdown}");
        let example = markdown
            .split_once("```json\n")
            .unwrap()
            .1
            .split_once("\n```")
            .unwrap()
            .0;
        let example: Value = serde_json::from_str(example).unwrap();
        assert_eq!(
            example,
            json!({"action": action, "payload": payload}),
            "{site}"
        );
    }
}

#[tokio::test]
async fn host_action_size_diagnostics_and_hover_use_the_portable_domain() {
    let root = tempfile::tempdir().unwrap();
    let file = uri(&root.path().join("sizes.fret"));
    let source = r#"@fret(1)
struct Bounds { width: Size, offset: Length }
enum Measurement { Named(bounds: Bounds) }
action resize(Size)
action measure(List<Measurement>)
keymap {
    @shortcut("F2", resize(VALUE))
    @shortcut("F3", measure([.Named(bounds: { width: VALUE, offset: 2rem })]))
}
component Local() {
    event resize(Size)
    row(w: 120px) {
        frame(w: .fill) as part fill_item { on click => emit self::resize(.fit) }
        frame(w: flex_fit(1)) as part flex_item { on click => emit self::resize(fr(1)) }
        frame(w: clamp(12px, .fit, 60px))
    }
}
export component Main() {
    col {
        Local
        button(a11y_label: "Resize") { on click => emit resize(VALUE) }
        button(a11y_label: "Measure") { on click => emit measure([.Named(bounds: { width: VALUE, offset: 2rem })]) }
    }
}
"#;
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&file, 1, &source.replace("VALUE", "24px")).await;
    lsp.expect_clean_diagnostics(&file, 1).await;
    for (version, (sizing, portable)) in (2..).zip([
        (".auto", true),
        ("50%", true),
        ("100%", true),
        (".fit", false),
        (".fill", false),
        ("fr(1)", false),
        ("flex_fit(1)", false),
        ("clamp(12px, 24px, 60px)", false),
    ]) {
        let source = source.replace("VALUE", sizing);
        lsp.replace_text(&file, version, &source).await;
        let diagnostics = lsp.diagnostics(&file, Some(version)).await;
        assert_eq!(
            diagnostics.len(),
            if portable { 0 } else { 4 },
            "{sizing}: {diagnostics:?}"
        );
        for diagnostic in diagnostics {
            assert_eq!(diagnostic["code"], "E205");
            let message = diagnostic["message"].as_str().unwrap();
            assert!(
                message.contains("Size in a host action payload"),
                "{message}"
            );
        }
        let hover = lsp
            .request_at(
                "textDocument/hover",
                &file,
                &source,
                source.find("action measure").unwrap() + 8,
            )
            .await;
        let markdown = hover["contents"]["value"].as_str().unwrap();
        assert!(
            markdown.contains("Host action `Size` values are portable lengths or `\"auto\"`"),
            "{markdown}"
        );
        assert!(markdown.contains("`dp` to logical `px`"), "{markdown}");
    }
}

#[tokio::test]
async fn typed_action_completions_recover_named_fields_and_null() {
    let root = tempfile::tempdir().unwrap();
    let file = uri(&root.path().join("complete.fret"));
    let declarations = r#"@fret(1)
type OptionalId = u64?
extern readonly title_text: String = "panel.title"
action pause() = "hud.pause"
action note(OptionalId)
action update(id: u64, label: String) = "panel.update"
"#;
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&file, 1, declarations).await;
    for (index, (input, label, edit, excluded, docs)) in [
        (
            "emit pa|",
            "pause",
            "pause",
            "update",
            "\"payload\":\"absent\"",
        ),
        ("emit up|", "update", "update", "pause", "\"fields\""),
        (
            "emit update(id: 7u64, la|",
            "label",
            "label: ",
            "id",
            "payload.fields",
        ),
        (
            "emit update(/* keep */ |)",
            "id",
            "id: ",
            "update",
            "\"$u64\"",
        ),
        (
            "emit update(la|bel: \"🦊\", id: 7u64)",
            "label",
            "label",
            "id",
            "payload.fields",
        ),
        (
            "emit update(id: 7u64, label: ti|)",
            "title_text",
            "title_text",
            "label",
            "",
        ),
        ("emit note(nu|", "null", "null", "update", "Payload(Null)"),
    ]
    .into_iter()
    .enumerate()
    {
        let draft = format!(
            "{declarations}export component Main() {{ button {{ on click => {input} }} }}\n"
        );
        let cursor = draft.find('|').unwrap();
        let text = draft.replacen('|', "", 1);
        lsp.replace_text(&file, index as i32 + 2, &text).await;
        let completion = lsp
            .request_at("textDocument/completion", &file, &text, cursor)
            .await;
        let items = completion.as_array().unwrap();
        let item = items
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("{input}: {items:?}"));
        assert_eq!(item["textEdit"]["newText"], edit, "{input}");
        assert!(
            !items.iter().any(|item| item["label"] == excluded),
            "{input}: {items:?}"
        );
        if !docs.is_empty() {
            assert!(
                item["documentation"]["value"]
                    .as_str()
                    .unwrap()
                    .contains(docs),
                "{input}: {item}"
            );
        }
        if input.contains("la|bel") {
            assert_eq!(
                item["textEdit"]["range"],
                json!({
                    "start": position(&text, cursor - 2), "end": position(&text, cursor + 3)
                })
            );
        }
    }
}

#[tokio::test]
async fn typed_action_quick_fixes_repair_the_current_revision() {
    let root = tempfile::tempdir().unwrap();
    let file = uri(&root.path().join("actions.fret"));
    let declarations = concat!(
        "@fret(1)\r\n",
        "type OptionalNote = Int?\r\n",
        "action update(id: u64, label: String)\r\n",
        "action cast(u64)\r\n",
        "action note(OptionalNote)\r\n",
        "action pause()\r\n",
        "action report(label: String, detail: String?)\r\n",
    );
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&file, 1, declarations).await;
    for (index, (call, code, title, preferred)) in [
        (
            r#"update(label: "🦊", idd: 7u64)"#,
            "action.payload-field",
            "Rename payload field to `id`",
            false,
        ),
        (
            "pause(null)",
            "action.payload-arity",
            "Remove the payload arguments",
            false,
        ),
        (
            "note()",
            "action.payload-arity",
            "Pass explicit null as the payload",
            false,
        ),
        (
            "cast(7u64, 9u64)",
            "action.payload-arity",
            "Keep only the first payload argument",
            false,
        ),
        (
            "cast(id /* keep */ : 7u64)",
            "action.payload-shape",
            "Use a positional payload",
            true,
        ),
        (
            r#"report(label: "Panel",)"#,
            "action.payload-arity",
            "Pass explicit null for the missing fields",
            false,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let version = index as i32 * 2 + 2;
        let source = format!(
            "{declarations}export component Main() {{ button(a11y_label: \"Run\") {{ on click => emit {call} }} }}\r\n"
        );
        lsp.replace_text(&file, version, &source).await;
        let diagnostics = lsp.diagnostics(&file, Some(version)).await;
        let issue = diagnostics
            .iter()
            .find(|item| item["code"] == code)
            .unwrap_or_else(|| panic!("{call}: {diagnostics:?}"));
        let request = json!({"textDocument": {"uri": file}, "range": issue["range"],
            "context": {"diagnostics": [issue], "only": ["quickfix"]}});
        let actions = lsp
            .request("textDocument/codeAction", request.clone())
            .await;
        assert_eq!(actions.as_array().unwrap().len(), 1, "{call}: {actions}");
        assert_eq!(actions[0]["title"], title);
        assert_eq!(actions[0]["isPreferred"], preferred);
        assert_eq!(actions[0]["kind"], "quickfix");
        let change = &actions[0]["edit"]["documentChanges"][0];
        assert_eq!(
            change["textDocument"],
            json!({"uri": file, "version": version})
        );
        if index == 0 {
            let start = source.find("idd").unwrap();
            let expected =
                json!({ "start": position(&source, start), "end": position(&source, start + 3) });
            assert_eq!(issue["range"], expected);
            assert_eq!(
                change["edits"],
                json!([{"range": expected, "newText": "id"}])
            );
            let related = &issue["relatedInformation"][0]["location"];
            assert_eq!(related["uri"], file.as_str());
            assert_eq!(
                related["range"]["start"],
                position(&source, source.find("update(id:").unwrap())
            );
        }
        let changes = change["edits"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .map(|edit| json!({"range": edit["range"], "text": edit["newText"]}))
            .collect::<Vec<_>>();
        lsp.change(&file, version + 1, json!(changes)).await;
        let after = lsp.diagnostics(&file, Some(version + 1)).await;
        assert!(after.is_empty(), "{call}: {after:?}");
        assert_eq!(
            lsp.request("textDocument/codeAction", request).await,
            json!([])
        );
    }
}

#[tokio::test]
async fn typed_action_diagnostics_preserve_values_and_ambiguous_arguments() {
    let root = tempfile::tempdir().unwrap();
    let file = uri(&root.path().join("actions.fret"));
    let declarations =
        "@fret(1)\naction update(id: u64, label: String)\naction cast(u64)\naction pause()\n";
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&file, 1, declarations).await;
    for (index, (call, code, message)) in [
        (
            "cast(null)",
            "action.payload-type",
            "The positional payload requires `u64`",
        ),
        (
            r#"update(id: -1, label: "ok")"#,
            "action.payload-type",
            "Field `id` requires `u64`",
        ),
        (
            "cast()",
            "action.payload-arity",
            "one positional payload of type `u64`",
        ),
        (
            r#"update(key: 7u64, title: "ok")"#,
            "action.payload-field",
            "Missing fields `id: u64`, `label: String`",
        ),
        (
            r#"update(id: 7u64, id: 8u64, label: "ok")"#,
            "action.payload-field",
            "Duplicate action payload field `id`",
        ),
        (
            "pause(/* keep this */ null)",
            "action.payload-arity",
            "send `NoPayload`",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let version = index as i32 + 2;
        let source = format!(
            "{declarations}export component Main() {{ button {{ on click => emit {call} }} }}\n"
        );
        lsp.replace_text(&file, version, &source).await;
        let diagnostics = lsp.diagnostics(&file, Some(version)).await;
        let issue = diagnostics
            .iter()
            .find(|item| item["code"] == code)
            .unwrap_or_else(|| panic!("{call}: {diagnostics:?}"));
        assert!(
            issue["message"].as_str().unwrap().contains(message),
            "{call}: {issue}"
        );
        assert_eq!(lsp.request("textDocument/codeAction", json!({
            "textDocument": {"uri": file}, "range": issue["range"], "context": {"diagnostics": [issue]}
        })).await, json!([]), "{call}");
    }
}

#[tokio::test]
async fn static_action_and_self_event_have_distinct_declarations() {
    let root = tempfile::tempdir().unwrap();
    let file = uri(&root.path().join("actions.fret"));
    let source = r#"@fret(1)
action submit(id: u64) = "host.submit"
export component Main() {
    event submit(label: String)
    button { on click => { emit self::submit("Hello"); emit submit(7u64) } }
}
"#;
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&file, 1, source).await;
    let diagnostics = lsp.diagnostics(&file, Some(1)).await;
    assert!(
        diagnostics.iter().all(|item| item["severity"] != 1),
        "{diagnostics:?}"
    );
    for (site, label, wire) in [
        ("emit self::submit", "Event submit", false),
        ("emit submit", "Action submit", true),
    ] {
        let byte = source.find(site).unwrap() + site.len() - "submit".len();
        let hover = lsp
            .request_at("textDocument/hover", &file, source, byte)
            .await;
        let detail = hover["contents"]["value"].as_str().unwrap();
        assert!(detail.contains(label), "{detail}");
        assert_eq!(detail.contains("ActionWireEnvelope"), wire, "{detail}");
    }
}
