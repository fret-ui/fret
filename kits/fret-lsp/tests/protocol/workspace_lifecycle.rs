#[cfg(unix)]
#[tokio::test]
async fn opening_a_workspace_symlink_cannot_index_or_rename_external_sources() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("workspace");
    let outside = directory.path().join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    let target = outside.join("panel.fret");
    let text = "@fret(1)\nexport component Panel() { row() }\n";
    fs::write(&target, text).unwrap();
    fs::write(
        outside.join("consumer.fret"),
        "@fret(1)\nimport { Panel } from \"./panel.fret\"\nexport component Main() { Panel() }\n",
    )
    .unwrap();
    let linked_file = root.join("file.fret");
    let linked_dir = root.join("linked");
    std::os::unix::fs::symlink(&target, &linked_file).unwrap();
    std::os::unix::fs::symlink(&outside, &linked_dir).unwrap();
    let mut lsp = Session::new(&root).await;
    for path in [linked_file, linked_dir.join("panel.fret")] {
        let uri = uri(&path);
        lsp.open(&uri, 1, text).await;
        let mut params = at(&uri, text, text.find("Panel").unwrap());
        assert!(
            lsp.request("textDocument/definition", params.clone())
                .await
                .is_null()
        );
        assert!(
            lsp.request("textDocument/prepareRename", params.clone())
                .await
                .is_null()
        );
        params["newName"] = json!("Card");
        assert!(lsp.response("textDocument/rename", params).await["error"].is_object());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn closing_a_deleted_symlink_uses_the_original_open_session() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let path = root.join("card.fret");
    let alias = root.join("alternate.fret");
    fs::write(&path, "@fret(1)\nexport component Card() { row() }\n").unwrap();
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    let mut lsp = Session::new(root).await;
    let entries = [
        (
            uri(&root.join("direct.fret")),
            "@fret(1)\nimport \"./card.fret\" as ui\nexport component Main() { ui::Card() }\n",
        ),
        (
            uri(&root.join("linked.fret")),
            "@fret(1)\nimport \"./alternate.fret\" as ui\nexport component Main() { ui::Card() }\n",
        ),
    ];
    for (entry, text) in &entries {
        lsp.open(entry, 1, text).await;
        lsp.expect_clean_diagnostics(entry, 1).await;
    }
    let direct = uri(&path);
    let direct_draft = "@fret(1)\n\nexport component Card() { row() }\n";
    lsp.open(&direct, 10, direct_draft).await;
    lsp.expect_clean_diagnostics(&direct, 10).await;
    for (entry, _) in &entries {
        lsp.expect_clean_diagnostics(entry, 1).await;
    }
    let linked = uri(&alias);
    lsp.open(
        &linked,
        2,
        "@fret(1)\nexport component Card() { row(bg: #true) }\n",
    )
    .await;
    assert_eq!(
        lsp.diagnostics(&linked, Some(2)).await[0]["code"],
        "syntax.invalid-color"
    );
    for (entry, _) in &entries {
        let issue = &lsp.diagnostics(entry, Some(1)).await[0];
        assert_eq!(issue["code"], "syntax.invalid-color");
        assert_eq!(
            issue["relatedInformation"][0]["location"]["uri"],
            linked.as_str()
        );
    }
    fs::remove_file(alias).unwrap();
    lsp.close(&linked).await;
    assert!(lsp.diagnostics(&linked, None).await.is_empty());
    lsp.expect_clean_diagnostics(&entries[0].0, 1).await;
    let (entry, text) = &entries[0];
    let definition = lsp
        .request_at(
            "textDocument/definition",
            entry,
            text,
            text.find("Card").unwrap(),
        )
        .await;
    assert_eq!(definition[0]["uri"], direct.as_str());
    assert_eq!(definition[0]["range"]["start"]["line"], 2);
    let broken = lsp.diagnostics(&entries[1].0, Some(1)).await;
    assert!(
        broken[0]["message"]
            .as_str()
            .unwrap()
            .contains("alternate.fret")
    );
}

#[tokio::test]
async fn package_and_disk_lifecycle_feed_the_same_overlay() {
    let (_directory, root) = temp_workspace();
    let library = root.join("vendor/tile");
    let library_path = library.join("src/tile.fret");
    let installed = "@fret(1)\nexport component Tile() { row() }\n";
    let invalid = installed.replace("row()", "row(bg: #false)");
    package(&library, TILE_MANIFEST, &[("tile.fret", installed)]);
    let app = root.join("app");
    let manifest = app.join("fret.toml");
    let installed_manifest = app_with_tile("../vendor/tile");
    let main =
        "@fret(1)\nimport \"@vendor/tile\" as local\nexport component Main() { local::Tile() }\n";
    package(&app, &installed_manifest, &[("main.fret", main)]);
    let (main_uri, library_uri) = (uri(&app.join("src/main.fret")), uri(&library_path));
    let mut lsp = Session::new(&root).await;
    lsp.open(&main_uri, 1, main).await;
    assert!(
        lsp.diagnostics(&main_uri, Some(1))
            .await
            .iter()
            .all(|item| item["severity"] != 1)
    );
    let definition = lsp
        .request_at(
            "textDocument/definition",
            &main_uri,
            main,
            main.find("::Tile").unwrap() + 3,
        )
        .await;
    assert_eq!(definition[0]["uri"], library_uri.as_str());
    lsp.open(&library_uri, 5, &invalid).await;
    assert_eq!(
        lsp.diagnostics(&library_uri, Some(5)).await[0]["code"],
        "syntax.invalid-color"
    );
    let has_relayed_error = |issues: Vec<Value>| {
        assert!(
            issues.iter().any(|issue| issue["severity"] == 1
                && issue["relatedInformation"][0]["location"]["uri"] == library_uri.as_str()),
            "{issues:?}"
        );
    };
    has_relayed_error(lsp.diagnostics(&main_uri, Some(1)).await);
    lsp.notify(
        "textDocument/didSave",
        json!({"textDocument": {"uri": library_uri}}),
    )
    .await;
    has_relayed_error(lsp.diagnostics(&main_uri, Some(1)).await);
    lsp.close(&library_uri).await;
    assert!(lsp.diagnostics(&library_uri, None).await.is_empty());
    assert!(
        lsp.diagnostics(&main_uri, Some(1))
            .await
            .iter()
            .all(|item| item["severity"] != 1)
    );
    let watch =
        |path: &std::path::Path, kind| json!({"changes": [{"uri": uri(path), "type": kind}]});
    fs::write(&manifest, APP_MANIFEST).unwrap();
    lsp.notify("workspace/didChangeWatchedFiles", watch(&manifest, 2))
        .await;
    assert!(
        lsp.diagnostics(&main_uri, Some(1))
            .await
            .iter()
            .any(|item| item["severity"] == 1)
    );
    fs::write(&manifest, &installed_manifest).unwrap();
    lsp.notify("workspace/didChangeWatchedFiles", watch(&manifest, 2))
        .await;
    assert!(
        lsp.diagnostics(&main_uri, Some(1))
            .await
            .iter()
            .all(|item| item["severity"] != 1)
    );
    fs::write(&library_path, &invalid).unwrap();
    lsp.notify("workspace/didChangeWatchedFiles", watch(&library_path, 2))
        .await;
    has_relayed_error(lsp.diagnostics(&main_uri, Some(1)).await);
}

#[tokio::test]
async fn file_rename_refuses_to_leave_a_manifest_export_pointing_at_the_old_name() {
    let (_directory, root) = temp_workspace();
    let main =
        "@fret(1)\nimport \"./tile.fret\" as tile\nexport component Main() { tile::Tile() }\n";
    let tile = "@fret(1)\nexport component Tile() { row() }\n";
    let manifest = format!("{APP_MANIFEST}[exports]\n\"./tile.fret\" = \"src/tile.fret\"\n");
    package(
        &root,
        &manifest,
        &[("main.fret", main), ("tile.fret", tile)],
    );
    let file = uri(&root.join("src/main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, main).await;
    let diagnostics = lsp.diagnostics(&file, Some(1)).await;
    assert!(
        diagnostics.iter().all(|issue| issue["severity"] != 1),
        "{diagnostics:?}"
    );
    let params = at(&file, main, main.find("./tile.fret").unwrap() + 2);
    assert!(
        lsp.request("textDocument/prepareRename", params.clone())
            .await
            .is_null()
    );
    let mut rename = params;
    rename["newName"] = json!("other.fret");
    let response = lsp.response("textDocument/rename", rename).await;
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("entry or exports"),
        "{response}"
    );
    assert_eq!(
        fs::read_to_string(root.join("fret.toml")).unwrap(),
        manifest
    );
    assert_eq!(
        fs::read_to_string(root.join("src/tile.fret")).unwrap(),
        tile
    );
}

#[tokio::test]
async fn mis_cased_manifest_offers_a_two_step_case_rename() {
    let (_directory, root) = temp_workspace();
    let main = "@fret(1)\nexport component Main() { row() }\n";
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/main.fret"), main).unwrap();
    let mis_cased = root.join("Fret.toml");
    fs::write(&mis_cased, APP_MANIFEST).unwrap();
    let file = uri(&root.join("src/main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, main).await;
    let diagnostics = lsp.diagnostics(&file, Some(1)).await;
    let diagnostic = diagnostics
        .iter()
        .find(|item| item["code"] == "E601")
        .unwrap();
    let actions = lsp
        .request(
            "textDocument/codeAction",
            json!({
                "textDocument": {"uri": file}, "range": diagnostic["range"],
                "context": {"diagnostics": [diagnostic], "only": ["quickfix"]}
            }),
        )
        .await;
    let edits = actions[0]["edit"]["documentChanges"].as_array().unwrap();
    assert_eq!(edits.len(), 2, "{actions}");
    assert_eq!(edits[0]["oldUri"], uri(&mis_cased).as_str());
    assert_eq!(edits[0]["newUri"], edits[1]["oldUri"]);
    assert_eq!(edits[1]["newUri"], uri(&root.join("fret.toml")).as_str());
}

#[tokio::test]
async fn manifest_updates_open_imports_through_the_registered_watcher() {
    let (_directory, root) = temp_workspace();
    let app = root.join("app");
    let manifest = app.join("fret.toml");
    let install = |dest: &str| {
        package(
            &root.join(dest).join("tile"),
            TILE_MANIFEST,
            &[("tile.fret", "@fret(1)\nexport component Tile() { row() }\n")],
        );
        fs::write(&manifest, app_with_tile(&format!("../{dest}/tile"))).unwrap();
    };

    let main =
        "@fret(1)\nimport \"@vendor/tile\" as local\nexport component Main() { local::Tile() }\n";
    package(&app, APP_MANIFEST, &[("main.fret", main)]);
    let main_uri = uri(&app.join("src/main.fret"));
    let definition = at(&main_uri, main, main.find("Tile").unwrap());
    let watch = |kind| json!({"changes": [{"uri": uri(&manifest), "type": kind}]});
    let catalog = root.join("custom-catalog.json");
    let mut lsp = Session::with_catalog(
        &root,
        json!({"workspace": {
            "didChangeWatchedFiles": {"dynamicRegistration": true}
        }}),
        Value::Null,
        Some(catalog.clone()),
    )
    .await;
    let registration = lsp.accept_registration().await;
    assert_eq!(registration[0]["method"], "workspace/didChangeWatchedFiles");
    let watchers = registration[0]["registerOptions"]["watchers"]
        .as_array()
        .unwrap();
    for pattern in [
        "**/*.fret",
        "**/fret.toml",
        "**/fret.lock",
        "**/fret-lock.json",
    ] {
        assert!(
            watchers.contains(&json!({"globPattern": pattern})),
            "{watchers:?}"
        );
    }
    assert!(
        watchers.contains(
            &json!({"globPattern": {"baseUri": uri(&root), "pattern": "custom-catalog.json"}})
        ),
        "{watchers:?}"
    );
    fs::write(catalog, "[]").unwrap();

    lsp.open(&main_uri, 1, main).await;
    assert!(
        lsp.diagnostics(&main_uri, Some(1))
            .await
            .iter()
            .any(|item| item["severity"] == 1)
    );
    for dest in ["vendor", "relocated"] {
        install(dest);
        lsp.notify("workspace/didChangeWatchedFiles", watch(2))
            .await;
        lsp.expect_clean_diagnostics(&main_uri, 1).await;
        let locations = lsp
            .request("textDocument/definition", definition.clone())
            .await;
        let path = root.join(dest).join("tile/src/tile.fret");
        assert_eq!(locations[0]["uri"], uri(&path).as_str());
    }

    fs::remove_file(&manifest).unwrap();
    lsp.notify("workspace/didChangeWatchedFiles", watch(3))
        .await;
    assert!(
        lsp.diagnostics(&main_uri, Some(1))
            .await
            .iter()
            .any(|item| item["severity"] == 1)
    );
    install("relocated");
    lsp.notify("workspace/didChangeWatchedFiles", watch(1))
        .await;
    lsp.expect_clean_diagnostics(&main_uri, 1).await;
}

#[tokio::test]
async fn workspace_folder_changes_rebase_imports_and_republish_diagnostics() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let nested = root.join("pages");
    fs::create_dir(&nested).unwrap();
    fs::write(
        root.join("card.fret"),
        "@fret(1)\nexport component Card() { row() }\n",
    )
    .unwrap();
    let main = uri(&nested.join("main.fret"));
    let text =
        "@fret(1)\nimport { Card } from \"../card.fret\"\nexport component Main() { Card() }\n";
    let mut lsp = Session::new(root).await;
    lsp.open(&main, 1, text).await;
    lsp.expect_clean_diagnostics(&main, 1).await;
    let folder = json!({"uri": uri(&nested), "name": "pages"});
    let folders = |added, removed| json!({"event": {"added": added, "removed": removed}});
    lsp.notify(
        "workspace/didChangeWorkspaceFolders",
        folders(vec![folder.clone()], vec![]),
    )
    .await;
    assert!(
        lsp.diagnostics(&main, Some(1))
            .await
            .iter()
            .any(|item| item["severity"] == 1)
    );
    lsp.notify(
        "workspace/didChangeWorkspaceFolders",
        folders(vec![], vec![folder]),
    )
    .await;
    lsp.expect_clean_diagnostics(&main, 1).await;
}
