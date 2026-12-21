#[tokio::test]
async fn package_and_relative_imports_share_unsaved_sources_and_diagnostics() {
    let (_directory, root) = temp_workspace();
    let disk = "@fret(1)\nexport component Card() { row() }\n";
    let relative =
        "@fret(1)\nimport { Card } from \"./card.fret\"\nexport component Main() { Card() }\n";
    let entry =
        "@fret(1)\nimport \"@vendor/ui/card.fret\" as ui\nexport component Main() { ui::Card() }\n";
    package(
        &root.join("vendor"),
        r#"[package]
name = "@vendor/ui"
role = "library"
version = "1.0.0"
[exports]
"./card.fret" = "src/card.fret"
"./relative.fret" = "src/relative.fret"
"#,
        &[("card.fret", disk), ("relative.fret", relative)],
    );
    package(
        &root.join("app"),
        r#"[package]
name = "app"
role = "app"
version = "1.0.0"
entry = "src/main.fret"
[dependencies]
"@vendor/ui" = { path = "../vendor" }
"#,
        &[("main.fret", entry)],
    );
    let path = root.join("vendor/src/card.fret");
    let card = uri(&path);
    let draft = disk.replacen("@fret(1)\n", "@fret(1)\n\n", 1);
    let mut lsp = Session::new(&root).await;
    let entries = [
        (uri(&root.join("app/src/main.fret")), entry),
        (uri(&root.join("vendor/src/relative.fret")), relative),
    ];
    // Opening a source in a dependency can republish the existing App diagnostics.
    for (entry, text) in entries.iter().rev() {
        lsp.open(entry, 1, text).await;
        lsp.expect_clean_diagnostics(entry, 1).await;
    }
    lsp.open(&card, 2, &draft).await;
    lsp.expect_clean_diagnostics(&card, 2).await;
    for (entry, text) in &entries {
        lsp.expect_clean_diagnostics(entry, 1).await;
        let definition = lsp
            .request_at(
                "textDocument/definition",
                entry,
                text,
                text.rfind("Card").unwrap(),
            )
            .await;
        assert_eq!(definition[0]["uri"], card.as_str());
        assert_eq!(definition[0]["range"]["start"]["line"], 2);
    }
    lsp.change(
        &card,
        3,
        json!([{"text": draft.replace("row()", "row(bg: #oops)")}]),
    )
    .await;
    let diagnostics = lsp.diagnostics(&card, Some(3)).await;
    assert!(
        diagnostics
            .iter()
            .any(|issue| issue["code"] == "syntax.invalid-color"),
        "{diagnostics:?}"
    );
    for (entry, _) in &entries {
        // Dependency edits publish again without advancing the dependent document's version.
        let diagnostics = lsp
            .diagnostics_matching(entry, Some(1), |diagnostics| !diagnostics.is_empty())
            .await;
        assert!(
            diagnostics.iter().any(|issue| issue["severity"] == 1
                && issue["relatedInformation"][0]["location"]["uri"] == card.as_str()),
            "{diagnostics:?}"
        );
    }
    lsp.close(&card).await;
    assert!(lsp.diagnostics(&card, None).await.is_empty());
    for (entry, _) in &entries {
        lsp.expect_clean_diagnostics(entry, 1).await;
    }
}

#[tokio::test]
async fn workspace_members_and_inherited_paths_share_navigation_and_live_buffers() {
    let (_directory, root) = temp_workspace();
    fs::write(
        root.join("fret.toml"),
        r#"[workspace]
members = ["apps/settings", "libraries/extra_folder"]
[workspace.dependencies]
widgets = { path = "libraries/widget_folder" }
[workspace.lints]
unused_dependency = "deny"
"#,
    )
    .unwrap();
    let app = "@fret(1)\nimport { Card } from \"widgets\"\nimport { Accent } from \"extras\"\nexport component Main() { col { Card(); Accent() } }\n";
    let card = "@fret(1)\n/// Shared workspace card.\nexport component Card() { row() }\n";
    package(
        &root.join("apps/settings"),
        r#"[package]
name = "settings"
role = "app"
version = "1.0.0"
entry = "src/main.fret"
[dependencies]
widgets = { workspace = true }
extras = "1.0"
[lints]
workspace = true
"#,
        &[("main.fret", app)],
    );
    for (folder, name, module, source) in [
        ("widget_folder", "widgets", "card.fret", card),
        (
            "extra_folder",
            "extras",
            "accent.fret",
            "@fret(1)\nexport component Accent() { row() }\n",
        ),
    ] {
        package(
            &root.join("libraries").join(folder),
            &format!(
                r#"[package]
name = "{name}"
role = "library"
version = "1.0.0"
[exports]
"." = "src/{module}"
[lints]
workspace = true
"#
            ),
            &[(module, source)],
        );
    }

    let app_uri = uri(&root.join("apps/settings/src/main.fret"));
    let card_uri = uri(&root.join("libraries/widget_folder/src/card.fret"));
    let accent_uri = uri(&root.join("libraries/extra_folder/src/accent.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&app_uri, 1, app).await;
    lsp.expect_clean_diagnostics(&app_uri, 1).await;
    let app_card = at(&app_uri, app, app.rfind("Card").unwrap());
    let accent = lsp
        .request_at(
            "textDocument/definition",
            &app_uri,
            app,
            app.rfind("Accent").unwrap(),
        )
        .await;
    assert_eq!(accent[0]["uri"], accent_uri.as_str());
    let hover = lsp.request("textDocument/hover", app_card.clone()).await;
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Shared workspace card."),
        "{hover}"
    );
    let completion = lsp
        .request_at(
            "textDocument/completion",
            &app_uri,
            app,
            app.rfind("Card").unwrap() + 2,
        )
        .await;
    assert!(
        completion
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "Card"),
        "{completion}"
    );

    let draft = card.replace("export component", "\nexport component");
    lsp.open(&card_uri, 2, &draft).await;
    lsp.expect_clean_diagnostics(&card_uri, 2).await;
    lsp.expect_clean_diagnostics(&app_uri, 1).await;
    let definition = lsp.request("textDocument/definition", app_card).await;
    assert_eq!(definition[0]["uri"], card_uri.as_str());
    assert_eq!(
        definition[0]["range"]["start"],
        position(&draft, draft.find("Card").unwrap())
    );
    let mut renamed = at(&card_uri, &draft, draft.find("Card").unwrap());
    renamed["newName"] = json!("Panel");
    let rename = lsp.request("textDocument/rename", renamed).await;
    let changes = rename["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{rename}");
    for (file, version, count) in [(&card_uri, 2, 1), (&app_uri, 1, 2)] {
        let change = changes
            .iter()
            .find(|change| change["textDocument"]["uri"] == file.as_str())
            .unwrap();
        assert_eq!(change["textDocument"]["version"], version);
        assert_eq!(change["edits"].as_array().unwrap().len(), count);
    }

    lsp.change(
        &card_uri,
        3,
        json!([{"text": draft.replace("row()", "row(bg: #oops)")}]),
    )
    .await;
    assert!(!lsp.diagnostics(&card_uri, Some(3)).await.is_empty());
    let issues = lsp
        .diagnostics_matching(&app_uri, Some(1), |issues| !issues.is_empty())
        .await;
    assert!(
        issues
            .iter()
            .any(|issue| issue["relatedInformation"][0]["location"]["uri"] == card_uri.as_str()),
        "{issues:?}"
    );
}

#[tokio::test]
async fn workspace_imports_select_versions_and_follow_the_selected_live_source() {
    let (_directory, root) = temp_workspace();
    fs::write(
        root.join("fret.toml"),
        "[workspace]\nmembers = ['app1', 'app2', 'color1', 'color2']\n",
    )
    .unwrap();
    let main = "@fret(1)\nimport { Chip } from \"color\"\nexport component Main() { Chip() }\n";
    let mut apps = Vec::new();
    let mut colors = Vec::new();
    for (major, version) in [(1, "1.4.0"), (2, "2.0.0")] {
        let app = root.join(format!("app{major}"));
        let library = root.join(format!("color{major}"));
        let swatch = format!(
            "@fret(1)\n/// Color version {version}.\nexport component Chip() {{ row() }}\n\
             export(package) component ChipPreview() {{ row() }}\n"
        );
        package(
            &app,
            &format!("{APP_MANIFEST}[dependencies]\ncolor = '^{}'\n", major),
            &[("main.fret", main)],
        );
        package(
            &library,
            &format!(
                "[package]\nname = 'color'\nrole = 'library'\nversion = '{version}'\n[exports]\n'.' = 'src/chip.fret'\n"
            ),
            &[("chip.fret", &swatch)],
        );
        apps.push(uri(&app.join("src/main.fret")));
        colors.push((uri(&library.join("src/chip.fret")), swatch, version));
    }

    let mut lsp = Session::new(&root).await;
    for (app, (color, _, version)) in apps.iter().zip(&colors) {
        lsp.open(app, 1, main).await;
        lsp.expect_clean_diagnostics(app, 1).await;
        let hover = at(app, main, main.rfind("Chip").unwrap());
        let definition = lsp.request("textDocument/definition", hover.clone()).await;
        assert_eq!(definition[0]["uri"], color.as_str(), "{definition}");
        let hover = lsp.request("textDocument/hover", hover).await;
        assert!(
            hover["contents"]["value"]
                .as_str()
                .unwrap()
                .contains(version),
            "{hover}"
        );
        let selection = at(app, main, main.find("Chip").unwrap());
        let completion = lsp.request("textDocument/completion", selection).await;
        let completion = completion.as_array().unwrap();
        assert!(completion.iter().any(|item| item["label"] == "Chip"));
        assert!(completion.iter().all(|item| item["label"] != "ChipPreview"));
    }

    let (color1, original, _) = &colors[0];
    let draft = original.replace("row()", "row(w: \"invalid\")");
    lsp.open(color1, 2, &draft).await;
    let issues = lsp
        .diagnostics_matching(&apps[0], Some(1), |issues| !issues.is_empty())
        .await;
    assert!(
        issues.iter().any(|issue| issue["code"] == "E205"
            && issue["relatedInformation"][0]["location"]["uri"] == color1.as_str()),
        "{issues:?}"
    );
    lsp.replace_text(&apps[1], 2, format!("{main}\n")).await;
    lsp.expect_clean_diagnostics(&apps[1], 2).await;
    let definition = lsp
        .request_at(
            "textDocument/definition",
            &apps[1],
            main,
            main.rfind("Chip").unwrap(),
        )
        .await;
    assert_eq!(definition[0]["uri"], colors[1].0.as_str());

    let fixed = original.replace("Color version 1.4.0.", "Edited color 1.");
    lsp.replace_text(color1, 3, fixed).await;
    assert!(
        lsp.diagnostics_matching(&apps[0], Some(1), |issues| issues.is_empty())
            .await
            .is_empty()
    );
    let hover = lsp
        .request_at(
            "textDocument/hover",
            &apps[0],
            main,
            main.rfind("Chip").unwrap(),
        )
        .await;
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Edited color 1."),
        "{hover}"
    );
}

#[tokio::test]
async fn package_and_public_subpath_imports_cannot_rename_sibling_exports() {
    let (_directory, root) = temp_workspace();
    fs::write(
        root.join("fret.toml"),
        "[workspace]\nmembers = ['settings', 'widgets']\n[workspace.lints]\nunused_dependency = 'deny'\n",
    )
    .unwrap();
    let manifest = "[package]\nname = 'widgets'\nrole = 'library'\nversion = '1.0.0'\n[exports]\n'.' = 'src/card.fret'\n'./panel.fret' = 'src/panel.fret'\n[lints]\nworkspace = true\n";
    let card = "@fret(1)\nexport component Card() { row() }\n";
    let panel = "@fret(1)\nexport component Panel() { col() }\n";
    package(
        &root.join("widgets"),
        manifest,
        &[("card.fret", card), ("panel.fret", panel)],
    );
    let main = "@fret(1)\nimport { Card } from \"widgets\"\nimport { Panel } from \"widgets/panel.fret\"\nexport component Main() { col { Card(); Panel() } }\n";
    package(
        &root.join("settings"),
        &format!("{APP_MANIFEST}[dependencies]\nwidgets = '^1'\n[lints]\nworkspace = true\n"),
        &[("main.fret", main)],
    );
    let entry = uri(&root.join("settings/src/main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, main).await;
    lsp.expect_clean_diagnostics(&entry, 1).await;
    for (import, file) in [
        ("widgets", "card.fret"),
        ("widgets/panel.fret", "panel.fret"),
    ] {
        let offset = main.find(&format!("\"{import}\"")).unwrap() + 1;
        let mut params = at(&entry, main, offset);
        let definition = lsp.request("textDocument/definition", params.clone()).await;
        assert_eq!(
            definition[0]["uri"],
            uri(&root.join("widgets/src").join(file)).as_str()
        );
        assert!(
            lsp.request("textDocument/prepareRename", params.clone())
                .await
                .is_null()
        );
        params["newName"] = json!("other.fret");
        let response = lsp.response("textDocument/rename", params).await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
    }
}

#[tokio::test]
async fn workspace_and_reachable_dependency_manifest_errors_keep_their_locations() {
    let (_directory, root) = temp_workspace();
    let workspace = root.join("fret.toml");
    let members = "[workspace]\nmembers = ['app', 'widgets']\n";
    fs::write(
        &workspace,
        format!("{members}[workspace.lints]\nnot_a_real_lint = 'deny'\n"),
    )
    .unwrap();
    let dependency = root.join("widgets/fret.toml");
    let lib_manifest = "[package]\nname = 'widgets'\nrole = 'library'\nversion = '1.0.0'\n[exports]\n'.' = 'src/card.fret'\n";
    package(
        &root.join("widgets"),
        &format!("{lib_manifest}'invalid' = 'src/card.fret'\n"),
        &[("card.fret", "@fret(1)\nexport component Card() { row() }\n")],
    );
    let main = "@fret(1)\nimport { Card } from \"widgets\"\nexport component Main() { Card() }\n";
    let scratch = "@fret(1)\nexport component Scratch() { col() }\n";
    package(
        &root.join("app"),
        &format!("{APP_MANIFEST}[dependencies]\nwidgets = {{ path = '../widgets' }}\n"),
        &[("main.fret", main), ("scratch.fret", scratch)],
    );
    let entry = uri(&root.join("app/src/main.fret"));
    let other = uri(&root.join("app/src/scratch.fret"));
    let workspace_uri = uri(&workspace);
    let dependency_uri = uri(&dependency);
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, main).await;
    let issues = lsp.diagnostics(&workspace_uri, None).await;
    assert!(
        issues.iter().any(|issue| issue["code"] == "unknown_lint"
            && issue["severity"] == 2
            && issue["data"]["rule"] == "unknown_lint"
            && issue["message"].as_str().unwrap().contains("not_a_real_lint")),
        "{issues:?}"
    );
    let watch = |uri| json!({"changes": [{"uri": uri, "type": 2}]});
    fs::write(&workspace, members).unwrap();
    lsp.notify("workspace/didChangeWatchedFiles", watch(&workspace_uri))
        .await;
    assert!(lsp.diagnostics(&workspace_uri, None).await.is_empty());
    let issues = lsp
        .diagnostics_matching(&entry, Some(1), |issues| {
            issues.iter().any(|issue| issue["code"] == "E603")
        })
        .await;
    let issue = issues.iter().find(|issue| issue["code"] == "E603").unwrap();
    let offset = main.find("\"widgets\"").unwrap();
    assert_eq!(
        issue["range"],
        json!({"start": position(main, offset), "end": position(main, offset + "\"widgets\"".len())})
    );
    assert_eq!(
        issue["relatedInformation"][0]["location"]["uri"],
        dependency_uri.as_str()
    );
    lsp.open(&other, 2, scratch).await;
    lsp.expect_clean_diagnostics(&other, 2).await;

    fs::write(&dependency, lib_manifest).unwrap();
    lsp.notify("workspace/didChangeWatchedFiles", watch(&dependency_uri))
        .await;
    assert!(
        lsp.diagnostics_matching(&entry, Some(1), |issues| issues.is_empty())
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn transitive_dependency_manifest_error_points_to_the_reaching_import() {
    let (_directory, root) = temp_workspace();
    let leaf = "[package]\nname = 'leaf'\nrole = 'library'\nversion = '1.0.0'\n[exports]\n'invalid' = 'src/leaf.fret'\n";
    package(
        &root.join("leaf"),
        leaf,
        &[("leaf.fret", "@fret(1)\nexport component Leaf() { row() }\n")],
    );
    let middle = "[package]\nname = 'middle'\nrole = 'library'\nversion = '1.0.0'\n[exports]\n'.' = 'src/card.fret'\n[dependencies]\nleaf = { path = '../leaf' }\n";
    package(
        &root.join("middle"),
        middle,
        &[("card.fret", "@fret(1)\nexport component Card() { row() }\n")],
    );
    let main = "@fret(1)\nimport { Card } from \"middle\"\nexport component Main() { Card() }\n";
    let scratch = "@fret(1)\nexport component Scratch() { col() }\n";
    package(
        &root.join("app"),
        &format!("{APP_MANIFEST}[dependencies]\nmiddle = {{ path = '../middle' }}\n"),
        &[("main.fret", main), ("scratch.fret", scratch)],
    );
    let entry = uri(&root.join("app/src/main.fret"));
    let unrelated = uri(&root.join("app/src/scratch.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, main).await;
    let issues = lsp.diagnostics(&entry, Some(1)).await;
    let issue = issues
        .iter()
        .find(|issue| {
            issue["code"] == "E603" && issue["message"].as_str().unwrap().contains("invalid")
        })
        .unwrap_or_else(|| panic!("missing leaf manifest diagnostic: {issues:?}"));
    let import = "\"middle\"";
    let start = main.find(import).unwrap();
    assert_eq!(
        issue["range"],
        json!({"start": position(main, start), "end": position(main, start + import.len())})
    );
    assert_eq!(
        issue["relatedInformation"][0]["location"]["uri"],
        uri(&root.join("leaf/fret.toml")).as_str()
    );
    lsp.open(&unrelated, 1, scratch).await;
    lsp.expect_clean_diagnostics(&unrelated, 1).await;
}

#[tokio::test]
async fn package_compiler_diagnostics_follow_the_open_files_imports() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let entry =
        "@fret(1)\nimport { Card } from \"./card.fret\"\nexport component Main() { Card() }\n";
    let card = "@fret(1)\nexport component Card() { row(w: \"bad length\") }\n";
    let sibling = "@fret(1)\nexport component Scratch() { row() }\n";
    package(
        root,
        r#"[package]
name = "app"
role = "app"
version = "1.0.0"
entry = "src/main.fret"
"#,
        &[
            ("main.fret", entry),
            ("card.fret", card),
            ("scratch.fret", sibling),
        ],
    );
    let entry_uri = uri(&root.join("src/main.fret"));
    let sibling_uri = uri(&root.join("src/scratch.fret"));
    let mut lsp = Session::new(root).await;
    lsp.open(&entry_uri, 1, entry).await;
    let issues = lsp.diagnostics(&entry_uri, Some(1)).await;
    assert!(
        issues.iter().any(|issue| issue["code"] == "E205"),
        "{issues:?}"
    );
    lsp.open(&sibling_uri, 2, sibling).await;
    lsp.expect_clean_diagnostics(&sibling_uri, 2).await;

    let manifest = root.join("fret.toml");
    let updated = fs::read_to_string(&manifest).unwrap() + "\n[dependencies]\nmissing = '1.0'\n";
    fs::write(&manifest, updated).unwrap();
    lsp.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": uri(&manifest), "type": 2}]}),
    )
    .await;
    let issues = lsp.diagnostics(&sibling_uri, Some(2)).await;
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0]["code"], "E603");
    assert!(issues[0]["message"].as_str().unwrap().contains("fret.toml"));
}
