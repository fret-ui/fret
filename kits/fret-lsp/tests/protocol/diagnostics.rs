#[tokio::test]
async fn naming_warnings_match_the_source_api_even_when_loading_or_parsing_fails() {
    let directory = tempfile::tempdir().unwrap();
    let file = uri(&directory.path().join("MyModule.fret"));
    let mut lsp = Session::new(directory.path()).await;
    let source = "@fret(1)\nexport enum Direction { Self, Other }\naction choose(Direction)\nexport component UIButton() { let value = 0; row() }\n";
    let missing = source.replacen("@fret(1)\n", "@fret(1)\nimport \"./missing.fret\"\n", 1);
    let invalid = source.replace("row()", "row(bg: #true)");
    let catalog = standard_descriptor_catalog();
    for (version, text, error, codes) in [
        (
            1,
            source,
            false,
            &[
                "non_snake_module_filename",
                "rust_keyword_collision",
                "non_standard_acronym",
                "unused_binding",
            ][..],
        ),
        (
            2,
            missing.as_str(),
            true,
            &[
                "non_snake_module_filename",
                "rust_keyword_collision",
                "non_standard_acronym",
                "unused_binding",
            ][..],
        ),
        (
            3,
            invalid.as_str(),
            true,
            &["non_snake_module_filename"][..],
        ),
    ] {
        if version == 1 {
            lsp.open(&file, version, text).await;
        } else {
            lsp.replace_text(&file, version, text).await;
        }
        let actual = lsp.diagnostics(&file, Some(version)).await;
        assert_eq!(
            actual.iter().any(|item| item["severity"] == 1),
            error,
            "{actual:?}"
        );
        let actual: Vec<_> = actual.iter().filter(|item| item["severity"] == 2).collect();
        assert_eq!(
            actual
                .iter()
                .map(|item| item["code"].as_str().unwrap())
                .collect::<Vec<_>>(),
            codes
        );
        let index = DocumentIndex::new(file.as_str(), text);
        let expected = source_diagnostics(&index, &catalog, &TagScope::default());
        let expected: Vec<_> = expected
            .into_iter()
            .filter(|item| item.severity() == Severity::Warning)
            .collect();
        assert_eq!(actual.len(), expected.len());
        for (published, local) in actual.into_iter().zip(expected) {
            assert_eq!(published["code"], local.code().as_str());
            let span = local.primary().bytes;
            let expected = local.into_diagnostic();
            let message = match expected.fix {
                Some(fix) => format!("{}\nFix: {fix}", expected.message),
                None => expected.message,
            };
            assert_eq!(published["message"], message);
            assert_eq!(
                published["range"],
                json!({
                    "start": position(text, span.start),
                    "end": position(text, span.end),
                })
            );
        }
    }
}

#[tokio::test]
async fn unsaved_import_revalidates_every_open_dependent() {
    let (_directory, root) = temp_workspace();
    let part = root.join("part.fret");
    let middle = root.join("middle.fret");
    let entry = root.join("entry.fret");
    let exported = "@fret(1)\nexport component Card() { row() }\n";
    let middle_text =
        "@fret(1)\nimport \"./part.fret\" as ui\nexport component Panel() { ui::Card() }\n";
    let entry_text =
        "@fret(1)\nimport \"./middle.fret\" as kit\nexport component Main() { kit::Panel() }\n";
    for (file, text) in [
        (&part, exported),
        (&middle, middle_text),
        (&entry, entry_text),
    ] {
        fs::write(file, text).unwrap();
    }
    let part = uri(&part);
    let middle = uri(&middle);
    let entry = uri(&entry);
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, entry_text).await;
    lsp.expect_clean_diagnostics(&entry, 1).await;
    lsp.open(&middle, 2, middle_text).await;
    lsp.expect_clean_diagnostics(&middle, 2).await;
    lsp.expect_clean_diagnostics(&entry, 1).await;
    lsp.open(&part, 3, exported).await;
    lsp.expect_clean_diagnostics(&part, 3).await;
    lsp.expect_clean_diagnostics(&middle, 2).await;
    lsp.expect_clean_diagnostics(&entry, 1).await;
    lsp.change(
        &part,
        4,
        json!([{"text": "@fret(1)\nexport component Card() { row(bg: #true) }\n"}]),
    )
    .await;
    let diagnostics = lsp.diagnostics(&part, Some(4)).await;
    assert!(
        diagnostics
            .iter()
            .any(|item| item["code"] == "syntax.invalid-color")
    );
    for (uri, version) in [(&middle, 2), (&entry, 1)] {
        let diagnostics = lsp.diagnostics(uri, Some(version)).await;
        assert!(
            diagnostics
                .iter()
                .any(|item| item["relatedInformation"][0]["location"]["uri"] == part.as_str())
        );
    }
    assert_eq!(
        fs::read_to_string(root.join("part.fret")).unwrap(),
        exported
    );
    lsp.replace_text(&part, 5, exported).await;
    lsp.expect_clean_diagnostics(&part, 5).await;
    lsp.expect_clean_diagnostics(&middle, 2).await;
    lsp.expect_clean_diagnostics(&entry, 1).await;
}

#[tokio::test]
async fn skin_module_resolves_its_own_imports_and_revalidates_callers() {
    let dir = tempfile::tempdir().unwrap();
    let fragment_path = dir.path().join("panel_skin.fret");
    let entry_path = dir.path().join("main.fret");
    fs::create_dir(dir.path().join("themes")).unwrap();
    let fragment = "@fret(1)\nimport \"./themes/nord_dark.fret\" as nord\nexport skin PanelSkin { opacity: $nord::Palette.surface.opacity }\n";
    let entry = "@fret(1)\nimport { PanelSkin } from \"./panel_skin.fret\"\nexport component Main() { row(skin: PanelSkin) }\n";
    fs::write(&fragment_path, fragment).unwrap();
    fs::write(&entry_path, entry).unwrap();
    fs::write(
        dir.path().join("themes/nord_dark.fret"),
        "@fret(1)\nexport tokens Palette { surface { opacity: Ratio = 0.75 } }\n",
    )
    .unwrap();
    let fragment_uri = uri(&fragment_path);
    let entry_uri = uri(&entry_path);
    let mut lsp = Session::new(dir.path()).await;
    lsp.open(&fragment_uri, 1, fragment).await;
    let clean = lsp.diagnostics(&fragment_uri, Some(1)).await;
    assert!(
        !clean.iter().any(|issue| issue["severity"] == 1),
        "{clean:?}"
    );
    lsp.open(&entry_uri, 10, entry).await;
    lsp.diagnostics(&entry_uri, Some(10)).await;
    let missing_palette = fragment.replace("import \"./themes/nord_dark.fret\" as nord\n", "");
    lsp.replace_text(&fragment_uri, 11, missing_palette).await;
    let errors = lsp.diagnostics(&fragment_uri, Some(11)).await;
    assert!(
        errors.iter().any(|issue| issue["severity"] == 1
            && issue["message"].as_str().unwrap().contains("Palette")),
        "{errors:?}"
    );
    let errors = lsp.diagnostics(&entry_uri, Some(10)).await;
    assert!(
        errors.iter().any(|issue| issue["severity"] == 1),
        "{errors:?}"
    );
    lsp.replace_text(&fragment_uri, 12, fragment).await;
    lsp.expect_clean_diagnostics(&fragment_uri, 12).await;
    lsp.expect_clean_diagnostics(&entry_uri, 10).await;
}

#[tokio::test]
async fn dependency_deprecations_tag_the_usage_and_keep_its_location_on_the_relay() {
    let (_directory, root) = temp_workspace();
    let library = r#"@fret(1)
const old: Int = 1 @deprecated(note: "Use the new value")
export component Panel() { text(f"Value: {old}") }
"#;
    let source =
        "@fret(1)\nimport \"./library.fret\" as ui\nexport component Main() { ui::Panel() }\n";
    fs::write(root.join("library.fret"), library).unwrap();
    fs::write(root.join("main.fret"), source).unwrap();
    let library_uri = uri(&root.join("library.fret"));
    let main_uri = uri(&root.join("main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&main_uri, 1, source).await;
    let relayed = lsp.diagnostics(&main_uri, Some(1)).await;
    let warning = relayed
        .iter()
        .find(|issue| issue["code"] == "W002_DEPRECATED")
        .unwrap_or_else(|| panic!("{relayed:?}"));
    let import = source.find("\"./library.fret\"").unwrap();
    assert_eq!(
        warning["range"],
        json!({"start": position(source, import), "end": position(source, import + "\"./library.fret\"".len())})
    );
    assert!(warning["tags"].is_null(), "{warning}");
    let related = &warning["relatedInformation"][0]["location"];
    assert_eq!(related["uri"], library_uri.as_str());
    assert_eq!(
        related["range"]["start"],
        position(library, library.find("{old}").unwrap() + 1)
    );

    lsp.open(&library_uri, 1, library).await;
    let direct = lsp.diagnostics(&library_uri, Some(1)).await;
    let warning = direct
        .iter()
        .find(|issue| issue["code"] == "W002_DEPRECATED")
        .unwrap_or_else(|| panic!("{direct:?}"));
    assert_eq!(warning["tags"], json!([2]));
    assert_eq!(warning["range"], related["range"]);
}

#[tokio::test]
async fn imported_parse_error_points_to_its_import_and_utf16_source_range() {
    let (_directory, root) = temp_workspace();
    let library_path = root.join("library.fret");
    let library_text = "@fret(1)\r\n/* 🦊 */ export component Library() { row(bg: #true) }\r\n";
    fs::write(&library_path, library_text).unwrap();
    let library = uri(&library_path);
    let entry = uri(&root.join("entry.fret"));
    let source = "@fret(1)\r\nimport { Library } from \"./library.fret\"\r\nexport component Main() { Library() }\r\n";
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, source).await;
    let issues = lsp.diagnostics(&entry, Some(1)).await;
    let error = issues
        .iter()
        .find(|item| item["code"] == "syntax.invalid-color")
        .unwrap_or_else(|| panic!("missing imported parse error in {issues:?}"));
    let related = error["relatedInformation"].as_array().unwrap();
    assert_eq!(related.len(), 1);
    assert_eq!(related[0]["location"]["uri"], library.as_str());
    assert!(!related[0]["message"].as_str().unwrap().is_empty());
    for (range, text, lexeme) in [
        (&error["range"], source, "\"./library.fret\""),
        (&related[0]["location"]["range"], library_text, "#true"),
    ] {
        let start = text.find(lexeme).unwrap();
        let end = start + lexeme.len();
        assert_eq!(
            *range,
            json!({"start": position(text, start), "end": position(text, end)})
        );
    }
}

#[tokio::test]
async fn diagnostics_omit_stale_foreign_primary_span_until_unopened_import_is_reindexed() {
    let (_directory, root) = temp_workspace();
    let library_path = root.join("library.fret");
    let library = uri(&library_path);
    let entry = uri(&root.join("entry.fret"));
    let original =
        "@fret(1)\r\n/* 🦊 */ export component Library(value: Int = \"bad\") { row() }\r\n";
    let changed = original.replace('🦊', "abcd");
    fs::write(&library_path, original).unwrap();
    let source = "@fret(1)\r\nimport { Library } from \"./library.fret\"\r\nexport component Main() { Library() }\r\n";
    let type_error = |issues: Vec<Value>| {
        issues
            .into_iter()
            .find(|item| item["code"] == "E205")
            .expect("missing imported type error")
    };
    let location = |issue: &Value| issue["relatedInformation"][0]["location"].clone();
    let mut lsp = Session::new(&root).await;
    lsp.open(&entry, 1, source).await;
    let current = type_error(lsp.diagnostics(&entry, Some(1)).await);
    let before = location(&current);
    assert_eq!(before["uri"], library.as_str());
    let start = original.find("\"bad\"").unwrap();
    assert_eq!(before["range"]["start"], position(original, start));

    fs::write(&library_path, &changed).unwrap();
    lsp.replace_text(&entry, 2, format!("{source}\r\n")).await;
    let stale = type_error(lsp.diagnostics(&entry, Some(2)).await);
    assert_eq!(stale["range"], current["range"]);
    assert!(location(&stale).is_null(), "{stale:?}");

    lsp.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": library, "type": 2}]}),
    )
    .await;
    let after = location(&type_error(lsp.diagnostics(&entry, Some(2)).await));
    assert_eq!(after["uri"], library.as_str());
    assert_eq!(after["range"]["start"], position(&changed, start));
    assert_ne!(after["range"], before["range"]);
}

#[tokio::test]
async fn diagnostics_enforce_the_exported_part_skin_capability() {
    let directory = tempfile::tempdir().unwrap();
    let uri = uri(&directory.path().join("skin.fret"));
    let text = r#"@fret(1)
component Card() {
    text("Title") as export part title: Skin<Paint>
}
export component Entry() {
    Card {
        override part title { w: 10dp }
    }
}
"#;
    let mut lsp = Session::new(directory.path()).await;
    lsp.open(&uri, 1, text).await;
    let issues = lsp.diagnostics(&uri, Some(1)).await;
    assert!(
        issues
            .iter()
            .any(|issue| issue["severity"] == 1 && issue["code"] == "E412"),
        "{issues:?}"
    );
    lsp.change(
        &uri,
        2,
        json!([{"text": text.replace("w: 10dp", "opacity: 0.5")}]),
    )
    .await;
    lsp.expect_clean_diagnostics(&uri, 2).await;
}

#[tokio::test]
async fn engine_manifest_mismatch_is_reported_for_the_open_revision() {
    use fret_data::schema::{DescriptorCatalog, EngineRegistryPins, EngineSchemaManifest};

    let root = tempfile::tempdir().unwrap();
    let uri = uri(&root.path().join("manifest.fret"));
    let pin = "0".repeat(64);
    let manifest = EngineSchemaManifest::from_catalog(
        1,
        &DescriptorCatalog::default(),
        EngineRegistryPins {
            intrinsics: pin.clone(),
            codecs: pin.clone(),
            directives: pin.clone(),
            capabilities: pin.clone(),
            reflection: pin,
        },
    )
    .unwrap();
    let mut lsp = Session::with_options(
        root.path(),
        json!({}),
        json!({"engineSchemaManifest": manifest}),
    )
    .await;
    let source = "@fret(1)\nstate count: u64 = 1u64\nexport component Main() { row() }\n";
    lsp.open(&uri, 3, source).await;
    let issues = lsp.diagnostics(&uri, Some(3)).await;
    assert!(
        issues
            .iter()
            .any(|issue| issue["code"] == "schema.manifest-mismatch"),
        "{issues:?}"
    );
    let hover = lsp
        .request_at(
            "textDocument/hover",
            &uri,
            source,
            source.find("count").unwrap(),
        )
        .await;
    let contents = hover["contents"]["value"].as_str().unwrap();
    assert!(contents.contains("1u64"));
    assert!(!contents.contains("Resolved type:"));
}

#[tokio::test]
async fn future_revision_gets_token_tree_outline_and_versioned_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let uri = uri(&root.path().join("future.fret"));
    let source = "\u{feff}@fret(18446744073709551616)\r\n// 🦊\r\nfuture Card(settings) { f\"{value}\" }\r\n";
    let mut lsp = Session::new(root.path()).await;
    lsp.open(&uri, 8, source).await;
    let diagnostics = lsp.diagnostics(&uri, Some(8)).await;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]["code"],
        "syntax.unsupported-grammar-revision"
    );
    assert_eq!(
        diagnostics[0]["range"]["start"],
        position(source, source.find("1844").unwrap())
    );
    let doc = json!({"textDocument": {"uri": uri}});
    let outline = lsp
        .request("textDocument/documentSymbol", doc.clone())
        .await;
    assert_eq!(outline[0]["name"], "future Card");
    assert_eq!(
        outline[0]["selectionRange"]["start"],
        position(source, source.find("future").unwrap())
    );
    assert_eq!(
        lsp.request(
            "textDocument/formatting",
            json!({"textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true}})
        )
        .await,
        json!([])
    );
    assert!(
        lsp.request(
            "textDocument/completion",
            at(&uri, source, source.find("Card").unwrap())
        )
        .await
        .is_null()
    );
    assert!(
        lsp.request(
            "textDocument/prepareRename",
            at(&uri, source, source.find("Card").unwrap())
        )
        .await
        .is_null()
    );
    let known = "@fret(1)\nexport enum Status { Idle, Failed(String) }\n";
    lsp.replace_text(&uri, 9, known).await;
    lsp.expect_clean_diagnostics(&uri, 9).await;
    let outline = lsp.request("textDocument/documentSymbol", doc).await;
    assert_eq!(outline[0]["name"], "Status");
    assert_eq!(outline[0]["children"][1]["name"], "Failed");
}

#[tokio::test]
async fn override_capability_error_links_to_the_exported_part() {
    let (_dir, root) = temp_workspace();
    let main = "@fret(1)\nimport { Child } from \"./child.fret\"\nexport component Main() { Child() { override part face { w: 10dp } } }\n";
    let child = "@fret(1)\nexport component Child() { frame as export part face: Skin<Paint> }\n";
    package(
        &root,
        APP_MANIFEST,
        &[("main.fret", main), ("child.fret", child)],
    );
    let file = uri(&root.join("src/main.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, main).await;
    let issues = lsp.diagnostics(&file, Some(1)).await;
    let issue = issues
        .iter()
        .find(|issue| issue["code"] == "E412")
        .unwrap_or_else(|| panic!("{issues:?}"));
    let location = &issue["relatedInformation"][0]["location"];
    assert_eq!(
        location["uri"],
        uri(&root.join("src/child.fret")).as_str(),
        "{issue}"
    );
    assert_eq!(
        location["range"]["start"],
        position(child, child.find("as export part").unwrap())
    );
}
