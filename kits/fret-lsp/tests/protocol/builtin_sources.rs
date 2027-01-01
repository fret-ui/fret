#[tokio::test]
async fn incompatible_builtin_version_reports_a_dependency_error() {
    let (_directory, root) = temp_workspace();
    let entry = uri(&root.join("src/main.fret"));
    let source = "@fret(1)\nimport \"@fret_ui/stories/app/pin_input.fret\" as demo\nexport component Main() { demo::Story() }\n";
    package(
        &root,
        &format!("{APP_MANIFEST}[dependencies]\n\"@fret_ui/stories\" = \"1.0.0\"\n"),
        &[("main.fret", source)],
    );
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, source).await;
    let diagnostics = lsp.diagnostics(&entry, Some(1)).await;
    assert!(
        diagnostics.iter().any(|issue| issue["code"] == "E603"
            && issue["severity"] == 1
            && issue["message"]
                .as_str()
                .unwrap()
                .contains("cannot resolve a compatible package `@fret_ui/stories`")),
        "{diagnostics:?}"
    );
}

#[tokio::test]
async fn canonical_story_resolves_to_its_exact_builtin_source() {
    let root = tempfile::tempdir().unwrap();
    let entry = uri(&root.path().join("src/main.fret"));
    let facade = "@fret_ui/stories/app/pin_input.fret";
    let source = format!(
        "@fret(1)\nimport {facade:?} as demo\nexport component Main() {{ demo::Story() }}\n"
    );
    package(
        root.path(),
        &format!("{APP_MANIFEST}[dependencies]\n\"@fret_ui/stories\" = \"0.1.0\"\n"),
        &[("main.fret", &source)],
    );
    let mut provider = fret_ui_assets::BuiltinAssetProvider::new();
    let paths = provider
        .manifest()
        .packages()
        .iter()
        .flat_map(|package| package.assets())
        .map(|asset| asset.uri().to_owned())
        .collect::<Vec<_>>();
    let catalog = fret_tooling::stories::StoryCatalog::discover(
        fret_tooling::stories::embedded_story_sources(
            &mut provider,
            paths.iter().map(String::as_str),
        ),
    )
    .unwrap();
    let story = catalog.get("app.pin-input").unwrap();
    assert_eq!(
        story.uri.as_str(),
        "@fret_ui/stories/src/app/pin_input.fret"
    );
    let mut lsp = Session::new(root.path())
        .await
        .with_message_timeout(std::time::Duration::from_secs(45));
    lsp.open(&entry, 1, &source).await;
    let diagnostics = lsp.diagnostics(&entry, Some(1)).await;
    assert!(
        diagnostics.iter().all(|issue| issue["severity"] != 1),
        "{diagnostics:?}"
    );
    let definitions = lsp
        .request_at(
            "textDocument/definition",
            &entry,
            &source,
            source.find("::Story").unwrap() + 2,
        )
        .await;
    let target = definitions[0]["uri"]
        .as_str()
        .unwrap()
        .parse::<tower_lsp_server::ls_types::Uri>()
        .unwrap();
    let path = target.to_file_path().unwrap();
    assert!(path.ends_with("stories/src/app/pin_input.fret"), "{path:?}");
    let opened = fs::read_to_string(&path).unwrap();
    assert_eq!(opened, story.source);
    let declaration = opened.find(story.snippet()).unwrap() + "export component ".len();
    assert_eq!(
        definitions[0]["range"]["start"],
        position(&opened, declaration)
    );

    lsp.open(&target, 1, &opened).await;
    assert!(
        lsp.diagnostics(&target, Some(1))
            .await
            .iter()
            .all(|issue| issue["severity"] != 1)
    );
    assert!(
        lsp.diagnostics(&entry, Some(1))
            .await
            .iter()
            .all(|issue| issue["severity"] != 1)
    );
    let symbol = at(&entry, &source, source.find("::Story").unwrap() + 2);
    assert_eq!(
        lsp.request("textDocument/definition", symbol.clone()).await,
        definitions
    );
    let draft = format!("\n{opened}\nexport component StoryDraft() {{ row() }}\n");
    lsp.replace_text(&target, 2, &draft).await;
    assert!(
        lsp.diagnostics(&entry, Some(1))
            .await
            .iter()
            .all(|issue| issue["severity"] != 1)
    );
    let current = lsp.request("textDocument/definition", symbol.clone()).await;
    assert_eq!(current[0]["uri"], target.as_str());
    assert_eq!(
        current[0]["range"]["start"],
        position(&draft, declaration + 1)
    );
    let completion = at(
        &entry,
        &source,
        source.find("::Story").unwrap() + "::Sto".len(),
    );
    let items = lsp
        .request("textDocument/completion", completion.clone())
        .await;
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "demo::StoryDraft"),
        "{items}"
    );
    assert!(
        lsp.request("textDocument/prepareRename", symbol.clone())
            .await
            .is_null()
    );

    let invalid = draft.replace("StoryDraft() { row() }", "StoryDraft() { row(bg: #true) }");
    let assert_invalid_color = |diagnostics: Vec<Value>| {
        assert!(
            diagnostics
                .iter()
                .any(|item| { item["severity"] == 1 && item["code"] == "syntax.invalid-color" }),
            "{diagnostics:?}"
        );
    };
    lsp.replace_text(&target, 3, invalid).await;
    assert_invalid_color(lsp.diagnostics(&entry, Some(1)).await);
    lsp.close(&target).await;
    assert!(lsp.diagnostics(&target, None).await.is_empty());
    assert!(
        lsp.diagnostics(&entry, Some(1))
            .await
            .iter()
            .all(|issue| issue["severity"] != 1)
    );
    assert_eq!(
        lsp.request("textDocument/definition", symbol.clone()).await,
        definitions
    );
    let items = lsp.request("textDocument/completion", completion).await;
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["label"] != "demo::StoryDraft")
    );
    assert_eq!(fs::read_to_string(path).unwrap(), opened);
}

#[tokio::test]
async fn bundled_themes_and_components_resolve_to_openable_sources() {
    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("src/main.fret"));
    let text = concat!(
        "@fret(1)\nimport \"@fret_ui/icons\" as icons\n",
        "import \"@fret_ui/app/themes\" as palette\n",
        "export component Main() {\n",
        "    row @theme(apply: palette::dark) { icons::Icon(glyph: $icons::Icons.check) }\n",
        "}\n",
    );
    package(
        directory.path(),
        &format!(
            "{APP_MANIFEST}[dependencies]\n\"@fret_ui/icons\" = \"0.1.0\"\n\"@fret_ui/app\" = \"0.1.0\"\n"
        ),
        &[("main.fret", text)],
    );
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&uri, 1, text).await;
    assert!(
        lsp.diagnostics(&uri, Some(1))
            .await
            .iter()
            .all(|issue| issue["severity"] != 1)
    );
    let component = at(&uri, text, text.find("::Icon").unwrap() + 3);
    let definitions = lsp
        .request("textDocument/definition", component.clone())
        .await;
    let target = definitions[0]["uri"]
        .as_str()
        .unwrap()
        .parse::<tower_lsp_server::ls_types::Uri>()
        .unwrap();
    let source = fs::read_to_string(target.to_file_path().unwrap()).unwrap();
    let declaration = source.find("export component Icon").unwrap() + "export component ".len();
    assert_eq!(
        definitions[0]["range"]["start"],
        position(&source, declaration)
    );
    assert!(
        lsp.request("textDocument/prepareRename", component)
            .await
            .is_null()
    );
    let alias_uri = support::uri(&directory.path().join("src/selective.fret"));
    let alias_source = r#"@fret(1)
import { Icon as Artwork, Icons } from "@fret_ui/icons"
export component View() { Artwork(glyph: $Icons.check) }
"#;
    lsp.open(&alias_uri, 1, alias_source).await;
    let alias = alias_source.rfind("Artwork").unwrap();
    let mut params = at(&alias_uri, alias_source, alias + 1);
    let prepared = lsp
        .request("textDocument/prepareRename", params.clone())
        .await;
    assert_eq!(
        prepared,
        json!({"start":position(alias_source, alias),"end":position(alias_source, alias + "Artwork".len())})
    );
    params["newName"] = json!("LocalIcon");
    let result = lsp.request("textDocument/rename", params).await;
    let changes = result["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{result}");
    assert_eq!(changes[0]["textDocument"]["uri"], alias_uri.as_str());
    assert_eq!(changes[0]["edits"].as_array().unwrap().len(), 2);

    lsp.open(&target, 1, &source).await;
    let hover = lsp
        .request_at("textDocument/hover", &target, &source, declaration)
        .await;
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Component Icon")
    );

    let theme = at(
        &uri,
        text,
        text.find("palette::dark").unwrap() + "palette::".len(),
    );
    let definitions = lsp.request("textDocument/definition", theme).await;
    let paths: Vec<_> = definitions
        .as_array()
        .unwrap()
        .iter()
        .map(|location| {
            let uri: tower_lsp_server::ls_types::Uri =
                location["uri"].as_str().unwrap().parse().unwrap();
            let path = uri.to_file_path().unwrap();
            assert!(
                fs::read_to_string(&path)
                    .unwrap()
                    .contains("export theme dark")
            );
            path.file_name().unwrap().to_string_lossy().into_owned()
        })
        .collect();
    assert_eq!(paths, ["dark.fret"]);
}
