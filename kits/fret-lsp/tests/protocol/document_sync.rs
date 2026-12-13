#[tokio::test]
async fn incremental_changes_clamp_utf16_columns_to_the_end_of_crlf_lines() {
    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("unicode.fret"));
    let mut lsp = Session::new(directory.path()).await;
    let original = "@fret(1)\r\nexport component Main() {\r\n    text(\"🦊é\",\r\n    )\r\n}\r\n";
    let inserted = " opacit: 0.8";
    lsp.open(&uri, 1, original).await;
    lsp.expect_clean_diagnostics(&uri, 1).await;
    lsp.change(
        &uri,
        2,
        json!([{
            "range": {"start": {"line": 2, "character": 50}, "end": {"line": 2, "character": 70}},
            "rangeLength": 0, "text": inserted
        }]),
    )
    .await;
    let diagnostic = &lsp.diagnostics(&uri, Some(2)).await[0];
    assert_eq!(diagnostic["code"], "descriptor.unknown-property");
    let edited = original.replace("🦊é\",", &format!("🦊é\",{inserted}"));
    let start = edited.find("opacit").unwrap();
    assert_eq!(
        diagnostic["range"],
        json!({"start": position(&edited, start), "end": position(&edited, start + "opacit".len())})
    );
}

#[tokio::test]
async fn split_surrogate_batch_suppresses_edits_until_full_sync() {
    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("unicode.fret"));
    let text = "@fret(1)\r\nexport component Main() {\r\n    text(\"🦊é\", opacit: 0.8)\r\n}\r\n";
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&uri, 7, text).await;
    let old = lsp.diagnostics(&uri, Some(7)).await;
    let quickfix = |diagnostics: &[Value]| {
        json!({
            "textDocument": {"uri": uri}, "range": old[0]["range"], "context": {"diagnostics": diagnostics}
        })
    };
    let site = at(&uri, text, text.find("Main").unwrap());
    let mut rename = site.clone();
    rename["newName"] = json!("Renamed");
    assert!(
        !lsp.request("textDocument/prepareRename", site.clone())
            .await
            .is_null()
    );
    lsp.change(&uri, 8, json!([
        {"range": old[0]["range"], "rangeLength": 6, "text": "opacity"},
        {"range": {"start": {"line": 2, "character": 11}, "end": {"line": 2, "character": 12}}, "text": "X"}
    ])).await;
    assert_eq!(
        lsp.request("textDocument/codeAction", quickfix(&old)).await,
        json!([])
    );
    assert!(
        lsp.request("textDocument/prepareRename", site.clone())
            .await
            .is_null()
    );
    assert_eq!(
        lsp.response("textDocument/rename", rename.clone()).await["error"]["code"],
        -32801
    );

    lsp.change(
        &uri,
        9,
        json!([{ "range": old[0]["range"], "text": "opacity" }]),
    )
    .await;
    lsp.replace_text(&uri, 8, text).await;
    assert!(
        lsp.request("textDocument/prepareRename", site)
            .await
            .is_null()
    );

    lsp.change(
        &uri,
        10,
        json!([
            {"text": text.replace("🦊é", "界éé")},
            {"range": old[0]["range"], "text": "opacit"}
        ]),
    )
    .await;
    let current = lsp.diagnostics(&uri, Some(10)).await;
    assert_eq!(
        lsp.request("textDocument/codeAction", quickfix(&old)).await,
        json!([])
    );
    let action = lsp
        .request("textDocument/codeAction", quickfix(&current))
        .await;
    let edit = &action[0]["edit"]["documentChanges"][0];
    assert_eq!(edit["textDocument"]["version"], 10);
    assert_eq!(edit["edits"][0]["newText"], "opacity");
    lsp.change(
        &uri,
        11,
        json!([{"text": text.replace("opacit", "opacity")}]),
    )
    .await;
    lsp.expect_clean_diagnostics(&uri, 11).await;
    let result = lsp.request("textDocument/rename", rename).await;
    assert_eq!(result["documentChanges"][0]["textDocument"]["version"], 11);
}

#[tokio::test]
async fn utf16_desync_invalidates_importers_until_a_full_resync() {
    let (_directory, root) = temp_workspace();
    let main =
        "@fret(1)\nimport \"./tile.fret\" as tile\nexport component Main() { tile::Tile() }\n";
    let tile = "@fret(1)\n// 🦊\nexport component Tile() { row() }\n";
    package(
        &root,
        APP_MANIFEST,
        &[("main.fret", main), ("tile.fret", tile)],
    );
    let entry = uri(&root.join("src/main.fret"));
    let imported = uri(&root.join("src/tile.fret"));
    let lookup = at(&entry, main, main.find("::Tile").unwrap() + 2);
    let mut lsp = Session::new(&root).await;
    lsp.open(&imported, 1, tile).await;
    lsp.diagnostics(&imported, Some(1)).await;
    lsp.open(&entry, 1, main).await;
    lsp.expect_clean_diagnostics(&entry, 1).await;
    assert_eq!(
        lsp.request("textDocument/definition", lookup.clone()).await[0]["uri"],
        imported.as_str()
    );
    let split = json!({"line": 1,"character": 4});
    lsp.change(
        &imported,
        2,
        json!([{"range":{"start":split,"end":split},"text":"x"}]),
    )
    .await;
    lsp.expect_clean_diagnostics(&imported, 2).await;
    assert!(
        lsp.diagnostics(&entry, Some(1))
            .await
            .iter()
            .any(|issue| issue["severity"] == 1)
    );
    lsp.change(&imported, 3, json!([{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":0}},"text":" "}])).await;
    assert!(
        lsp.request("textDocument/definition", lookup.clone())
            .await
            .is_null()
    );
    lsp.replace_text(&imported, 4, tile).await;
    lsp.expect_clean_diagnostics(&entry, 1).await;
    assert_eq!(
        lsp.request("textDocument/definition", lookup).await[0]["uri"],
        imported.as_str()
    );
}
