#[tokio::test]
async fn enum_variant_quickfix_uses_the_authored_value_span() {
    let dir = tempfile::tempdir().unwrap();
    let path = uri(&dir.path().join("main.fret"));
    let source = "@fret(1)\nenum Variant { Solid, Ghost }\nstate variant: Variant = Variant::solid\nexport component Main() { row() }\n";
    let mut lsp = Session::new(dir.path()).await;
    lsp.open(&path, 2, source).await;
    let diagnostics = lsp.diagnostics(&path, Some(2)).await;
    let issue = diagnostics
        .iter()
        .find(|issue| issue["code"] == "authoring.unknown-enum-case")
        .unwrap_or_else(|| panic!("{diagnostics:?}"));
    let start = source.find("::solid").unwrap() + 2;
    let range =
        json!({"start": position(source, start), "end": position(source, start + "solid".len())});
    assert_eq!(issue["range"], range);
    let actions = lsp
        .request(
            "textDocument/codeAction",
            json!({
                "textDocument": {"uri": path}, "range": range, "context": {"diagnostics": [issue]}
            }),
        )
        .await;
    assert_eq!(
        actions[0]["edit"]["documentChanges"][0],
        json!({
            "textDocument": {"uri": path, "version": 2}, "edits": [{"range": range, "newText": "Solid"}]
        })
    );
}

#[tokio::test]
async fn check_lints_supply_versioned_lsp_quick_fixes() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("fixes.fret"));
    let source = r#"@fret(1)
component Edit(inout title: String) { text(title) }
export component Main() {
    let unused = 2
    state label: String = "Hello"
    Edit(title: label)
}
"#;
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&file, 17, source).await;
    let diagnostics = lsp.diagnostics(&file, Some(17)).await;
    for (code, replacement) in [
        ("unused_binding", "_unused"),
        ("authoring.missing-inout-forwarding", " <=>"),
    ] {
        let issue = diagnostics
            .iter()
            .find(|item| item["code"] == code)
            .unwrap_or_else(|| panic!("{code}: {diagnostics:?}"));
        let result = lsp
            .request(
                "textDocument/codeAction",
                json!({
                    "textDocument":{"uri":file}, "range":issue["range"],
                    "context":{"diagnostics":[issue], "only":["quickfix"]}
                }),
            )
            .await;
        assert_eq!(result.as_array().unwrap().len(), 1, "{code}: {result}");
        let change = &result[0]["edit"]["documentChanges"][0];
        assert_eq!(change["textDocument"]["version"], 17);
        assert_eq!(
            change["edits"][0]["newText"], replacement,
            "{code}: {result}"
        );
    }
}

#[tokio::test]
async fn size_bound_code_action_applies_to_the_current_source_revision() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("panel.fret"));
    let source = "@fret(1)\r\nexport component Main() { row(/* 🦊 */ min_w: 24dp) }\r\n";
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&file, 1, source).await;
    let issues = lsp.diagnostics(&file, Some(1)).await;
    let [issue] = issues.as_slice() else {
        panic!("{issues:#?}");
    };
    assert_eq!(issue["code"], "E205");
    let actions = |issue: &Value| {
        json!({
            "textDocument": {"uri": file}, "range": issue["range"],
            "context": {"diagnostics": [issue], "only": ["quickfix"]}
        })
    };
    let edits = lsp.request("textDocument/codeAction", actions(issue)).await;
    assert_eq!(edits.as_array().unwrap().len(), 1, "{edits}");
    let change = &edits[0]["edit"]["documentChanges"][0];
    let from = "min_w: 24dp";
    let start = source.find(from).unwrap();
    let replacement = "w: clamp(24dp, .fit, .unbounded)";
    let range =
        json!({"start": position(source, start), "end": position(source, start + from.len())});
    assert_eq!(change["textDocument"], json!({"uri": file, "version": 1}));
    assert_eq!(
        change["edits"],
        json!([{"range": range, "newText": replacement}])
    );
    lsp.change(&file, 2, json!([{"range": range, "text": replacement}]))
        .await;
    lsp.expect_clean_diagnostics(&file, 2).await;

    let conflicting = source.replace(from, "min_w: 24dp, size: 32dp");
    lsp.replace_text(&file, 3, &conflicting).await;
    let issues = lsp.diagnostics(&file, Some(3)).await;
    let [issue] = issues.as_slice() else {
        panic!("{issues:#?}");
    };
    assert_eq!(issue["code"], "E205");
    assert!(
        issue["message"]
            .as_str()
            .unwrap()
            .contains("use `w: clamp(min, preferred, max)` instead")
    );
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(issue)).await,
        json!([])
    );
}

#[tokio::test]
async fn beginner_diagnostics_distinguish_help_from_versioned_edits() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("panel.fret"));
    let mut lsp = Session::new(directory.path()).await;
    let source = "@fret(1)\r\nexport component Main() { row(/* 🦊 */ opacit: 0.8) }\r\n";
    lsp.open(&file, 1, source).await;
    let items = lsp.diagnostics(&file, Some(1)).await;
    let issue = items
        .iter()
        .find(|issue| issue["code"] == "descriptor.unknown-property")
        .unwrap_or_else(|| panic!("{items:?}"));
    let actions = |issue: &Value| {
        json!({
            "textDocument": {"uri": file},
            "range": issue["range"],
            "context": {"diagnostics": [issue], "only": ["quickfix"]}
        })
    };
    let edits = lsp.request("textDocument/codeAction", actions(issue)).await;
    assert_eq!(edits.as_array().unwrap().len(), 1, "{edits}");
    let change = &edits[0]["edit"]["documentChanges"][0];
    let start = source.find("opacit").unwrap();
    assert_eq!(change["textDocument"]["version"], 1);
    assert_eq!(
        change["edits"],
        json!([{
            "newText": "opacity",
            "range": {"start": position(source, start), "end": position(source, start + "opacit".len())}
        }])
    );

    let draft = "@fret(1)\nexport component Main() { row(opacit: 0.8, opacity: 1.0) }\n";
    lsp.replace_text(&file, 2, draft).await;
    let items = lsp.diagnostics(&file, Some(2)).await;
    let issue = items
        .iter()
        .find(|issue| issue["code"] == "descriptor.unknown-property")
        .unwrap_or_else(|| panic!("{items:?}"));
    assert!(issue["message"].as_str().unwrap().contains("fret docs row"));
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(issue)).await,
        json!([])
    );
}

#[tokio::test]
async fn fixes_use_published_versions_and_exact_utf16_ranges() {
    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("unicode.fret"));
    let original =
        "@fret(1)\r\nexport component Main() {\r\n    text(\"🦊é\", opacit: 0.8)\r\n}\r\n";
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&uri, 7, original).await;
    let old = lsp.diagnostics(&uri, Some(7)).await;
    assert_eq!(old[0]["code"], "descriptor.unknown-property");
    let start = original.find("opacit").unwrap();
    let bool_range = json!({"start": position(original, start), "end": position(original, start + "opacit".len())});
    assert_eq!(old[0]["range"], bool_range);
    let actions = |range: Value, diagnostics: &[Value]| {
        json!({
            "textDocument": {"uri": uri}, "range": range, "context": {"diagnostics": diagnostics}
        })
    };
    let action = lsp
        .request("textDocument/codeAction", actions(bool_range.clone(), &old))
        .await;
    assert_eq!(
        action[0]["edit"]["documentChanges"],
        json!([{
            "textDocument": {"uri": uri, "version": 7}, "edits": [{"range": bool_range, "newText": "opacity"}]
        }])
    );
    assert!(action[0]["edit"].get("changes").is_none());
    let split = json!({"start": {"line": 2, "character": 11}, "end": {"line": 2, "character": 12}});
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(split, &old))
            .await,
        json!([])
    );
    lsp.change(&uri, 9, json!([
        {"range": {"start": {"line": 2, "character": 10}, "end": {"line": 2, "character": 12}}, "rangeLength": 2, "text": "界"},
        {"range": {"start": {"line": 2, "character": 11}, "end": {"line": 2, "character": 12}}, "text": "éé"}
    ])).await;
    let current = lsp.diagnostics(&uri, Some(9)).await;
    assert_eq!(current[0]["range"], bool_range);
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(bool_range.clone(), &old))
            .await,
        json!([])
    );
    let action = lsp
        .request(
            "textDocument/codeAction",
            actions(bool_range.clone(), &current),
        )
        .await;
    assert_eq!(
        action[0]["edit"]["documentChanges"][0]["textDocument"]["version"],
        9
    );
    lsp.change(
        &uri,
        8,
        json!([{"text": "@fret(1)\nexport component Main() { row() }"}]),
    )
    .await;
    assert_eq!(
        lsp.request(
            "textDocument/codeAction",
            actions(bool_range.clone(), &current)
        )
        .await,
        action
    );
    let mut forged = current.clone();
    forged[0]["code"] = json!("E205");
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(bool_range, &forged))
            .await,
        json!([])
    );
}

#[tokio::test]
async fn quick_fixes_use_current_diagnostics_when_clients_omit_data() {
    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("main.fret"));
    let text = "@fret(1)\nexport component Main() { text(\"Hello\", opacit: 0.8) }\n";
    for capability in [None, Some("publishDiagnostics"), Some("diagnostic")] {
        let mut caps = json!({"workspace": {"workspaceEdit": {"documentChanges": true}}});
        if let Some(capability) = capability {
            caps["textDocument"] = json!({(capability): {"dataSupport": true}});
        }
        let mut lsp = Session::with_capabilities(directory.path(), caps).await;
        lsp.open(&uri, 1, text).await;
        let mut diagnostics = lsp.diagnostics(&uri, Some(1)).await;
        assert_eq!(diagnostics[0].get("data").is_some(), capability.is_some());
        diagnostics[0].as_object_mut().unwrap().remove("data");
        let params = json!({"textDocument": {"uri": uri}, "range": diagnostics[0]["range"],
            "context": {"diagnostics": diagnostics}});
        let action = lsp.request("textDocument/codeAction", params.clone()).await;
        assert_eq!(
            action[0]["edit"]["documentChanges"][0]["textDocument"]["version"],
            1
        );
        assert_eq!(
            action[0]["edit"]["documentChanges"][0]["edits"][0]["newText"],
            "opacity"
        );
        let mut wrong_range = params.clone();
        wrong_range["range"] = json!({"start": position(text, 0), "end": position(text, 0)});
        assert_eq!(
            lsp.request("textDocument/codeAction", wrong_range).await,
            json!([])
        );
        lsp.change(
            &uri,
            2,
            json!([{"text": text.replace("opacit", "opacity")}]),
        )
        .await;
        lsp.expect_clean_diagnostics(&uri, 2).await;
        assert_eq!(
            lsp.request("textDocument/codeAction", params).await,
            json!([])
        );
    }
}

#[tokio::test]
async fn clients_without_document_changes_receive_single_file_quick_fixes() {
    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("main.fret"));
    let text = "@fret(1)\r\nexport component Main() { text(\"🦊é\", opacit: 0.8) }\r\n";
    let start = text.find("opacit").unwrap();
    let range =
        json!({"start": position(text, start), "end": position(text, start + "opacit".len())});
    for document_changes in [None, Some(false)] {
        let mut capabilities = json!({
            "textDocument": {"publishDiagnostics": {"dataSupport": true}},
            "workspace": {"workspaceEdit": {"resourceOperations": ["rename"]}}
        });
        if let Some(supported) = document_changes {
            capabilities["workspace"]["workspaceEdit"]["documentChanges"] = json!(supported);
        }
        let mut lsp = Session::with_capabilities(directory.path(), capabilities).await;
        lsp.open(&uri, 1, text).await;
        let diagnostics = lsp.diagnostics(&uri, Some(1)).await;
        let params = json!({
            "textDocument": {"uri": uri}, "range": range,
            "context": {"diagnostics": diagnostics, "only": ["quickfix"]}
        });
        let actions = lsp.request("textDocument/codeAction", params.clone()).await;
        assert_eq!(actions.as_array().unwrap().len(), 1, "{actions}");
        assert_eq!(actions[0]["kind"], "quickfix");
        assert_eq!(
            actions[0]["edit"],
            json!({
                "changes": {(uri.as_str()): [{"range": range, "newText": "opacity"}]}
            })
        );

        lsp.change(&uri, 2, json!([{"range": range, "text": "opacity"}]))
            .await;
        lsp.expect_clean_diagnostics(&uri, 2).await;
        assert_eq!(
            lsp.request("textDocument/codeAction", params).await,
            json!([])
        );

        let clean = text.replace("opacit", "opacity");
        let mut params = at(&uri, &clean, clean.find("Main").unwrap());
        params["newName"] = json!("Renamed");
        let edit = lsp.request("textDocument/rename", params).await;
        assert!(edit.get("documentChanges").is_none());
        assert_eq!(edit["changes"][uri.as_str()][0]["newText"], "Renamed");
    }
}

#[tokio::test]
async fn manifest_case_quick_fix_requires_versioned_resource_operations() {
    let (_directory, root) = temp_workspace();
    let main = "@fret(1)\nexport component Main() { row() }\n";
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/main.fret"), main).unwrap();
    fs::write(root.join("Fret.toml"), APP_MANIFEST).unwrap();
    let file = uri(&root.join("src/main.fret"));
    for edits in [
        json!({"documentChanges": false, "resourceOperations": ["rename"]}),
        json!({"documentChanges": true}),
    ] {
        let mut lsp =
            Session::with_capabilities(&root, json!({"workspace": {"workspaceEdit": edits}})).await;
        lsp.open(&file, 1, main).await;
        let diagnostics = lsp.diagnostics(&file, Some(1)).await;
        let issue = diagnostics
            .iter()
            .find(|item| item["code"] == "E601")
            .unwrap();
        let actions = lsp
            .request(
                "textDocument/codeAction",
                json!({
                    "textDocument": {"uri": file}, "range": issue["range"],
                    "context": {"diagnostics": [issue], "only": ["quickfix"]}
                }),
            )
            .await;
        assert_eq!(actions, json!([]));
    }
}

#[tokio::test]
async fn reindexing_an_action_declaration_invalidates_its_published_payload_fix() {
    let (_directory, root) = temp_workspace();
    let library_path = root.join("library.fret");
    let library = uri(&library_path);
    let entry = uri(&root.join("entry.fret"));
    let original = "@fret(1)\r\n/* 🦊 */ export(package) action update(value: u64)\r\n";
    let changed = original.replace("value: u64", "token: u64");
    fs::write(&library_path, original).unwrap();

    let source = "@fret(1)\r\nimport \"./library.fret\" as lib\r\nexport component Main() { button { on click => emit lib::update(valeu: 7u64) } }\r\n";
    let issue = |issues: Vec<Value>, expected: &str| {
        issues.into_iter().find(|item| item["code"] == expected)
    };
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, source).await;
    let before = issue(
        lsp.diagnostics(&entry, Some(1)).await,
        "action.payload-field",
    )
    .unwrap();
    assert_eq!(
        before["relatedInformation"][0]["location"]["uri"],
        library.as_str()
    );
    let actions = |diagnostic: &Value| {
        json!({"textDocument": {"uri": entry},
        "range": diagnostic["range"], "context": {"diagnostics": [diagnostic]}})
    };
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(&before))
            .await[0]["edit"]["documentChanges"][0]["edits"][0]["newText"],
        "value"
    );

    fs::write(&library_path, &changed).unwrap();
    lsp.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": library, "type": 2}]}),
    )
    .await;
    let after = issue(
        lsp.diagnostics(&entry, Some(1)).await,
        "action.payload-field",
    )
    .unwrap();
    assert!(after["message"].as_str().unwrap().contains("token"));
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(&before))
            .await,
        json!([])
    );
    assert_eq!(
        lsp.request("textDocument/codeAction", actions(&after))
            .await[0]["edit"]["documentChanges"][0]["edits"][0]["newText"],
        "token"
    );
}

#[tokio::test]
async fn wrapper_rewrite_forwards_inputs_and_parts_in_one_versioned_edit() {
    let dir = tempfile::tempdir().unwrap();
    let file = uri(&dir.path().join("main.fret"));
    let source = "@fret(1)\ncomponent Child(label: String = \"Hi\") { text(label) as export part caption: Skin<Paint> }\nexport component Wrapper() { Child() }\n";
    let mut lsp = Session::new(dir.path()).await;
    lsp.open(&file, 5, source).await;
    let issues = lsp.diagnostics(&file, Some(5)).await;
    assert!(issues.is_empty(), "{issues:?}");
    let pos = position(source, source.find("Child()").unwrap());
    let result = lsp
        .request(
            "textDocument/codeAction",
            json!({
                "textDocument":{"uri":file},"range":{"start":pos,"end":pos},
                "context":{"diagnostics":[],"only":["refactor.rewrite"]}
            }),
        )
        .await;
    assert_eq!(result[0]["kind"], "refactor.rewrite", "{result}");
    let change = &result[0]["edit"]["documentChanges"][0];
    assert_eq!(change["textDocument"]["version"], 5);
    let text = change["edits"][0]["newText"].as_str().unwrap();
    assert!(
        text.contains("label: String")
            && text.contains("label: label")
            && text.contains("export part caption = caption"),
        "{text}"
    );
}

#[tokio::test]
async fn wrapper_rewrite_handles_semicolon_calls_private_part_mappings_and_collisions() {
    let dir = tempfile::tempdir().unwrap();
    let file = uri(&dir.path().join("main.fret"));
    let source = concat!(
        "@fret(1)\n",
        "component Child() { text(\"Hi\") as export part caption: Skin<Paint> }\n",
        "export component Wrapper() {\n",
        "    col as part caption {\n",
        "        Child() as part local = caption;\n",
        "    }\n",
        "}\n",
    );
    let mut lsp = Session::new(dir.path()).await;
    lsp.open(&file, 2, source).await;
    let issues = lsp.diagnostics(&file, Some(2)).await;
    assert!(issues.is_empty(), "{issues:?}");
    let pos = position(source, source.rfind("Child()").unwrap());
    let result = lsp
        .request(
            "textDocument/codeAction",
            json!({
                "textDocument": {"uri": file},
                "range": {"start": pos, "end": pos},
                "context": {"diagnostics": [], "only": ["refactor.rewrite"]}
            }),
        )
        .await;
    assert_eq!(result[0]["kind"], "refactor.rewrite", "{result}");
    let change = &result[0]["edit"]["documentChanges"][0];
    assert_eq!(change["textDocument"]["version"], 2);
    let text = change["edits"][0]["newText"].as_str().unwrap();
    assert!(text.contains("export part child_caption = caption"), "{text}");
    assert!(!text.contains("; {"), "{text}");
}

#[tokio::test]
async fn clamp_order_fix_swaps_only_operand_spans() {
    let (_directory,root)=temp_workspace();
    let file=uri(&root.join("bounds.fret"));
    let mut lsp=Session::new(&root).await;
    let source="@fret(1)\nexport component Main(v:Length){row(gap:clamp(v, 2dp, 8dp))}\n";
    lsp.open(&file,1,source).await;
    let diagnostics=lsp.diagnostics(&file,Some(1)).await;
    let issue=diagnostics.iter().find(|d|d["code"]=="E215").unwrap_or_else(||panic!("{diagnostics:?}"));
    let result=lsp.request("textDocument/codeAction",json!({"textDocument":{"uri":file},"range":issue["range"],"context":{"diagnostics":[issue]}})).await;
    let edits=&result[0]["edit"]["documentChanges"][0]["edits"];
    assert_eq!(edits[0]["newText"],"2dp","{result}");assert_eq!(edits[1]["newText"],"v");
}
