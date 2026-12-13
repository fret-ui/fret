const HUD_FRET: &str = include_str!("../fixtures/bindings/hud.fret");
const HUD_RUST: &str = include_str!("../fixtures/bindings/hud.rs");
const BINDING_INDEX: &str = include_str!("../fixtures/bindings/index.json");

#[tokio::test]
async fn binding_definitions_round_trip_and_keep_native_fret_locations() {
    let hud_fret = HUD_FRET.replace("\r\n", "\n");
    let hud_rust = HUD_RUST.replace("\r\n", "\n");
    let (_directory, root) = temp_workspace();
    let fret = uri(&root.join("hud.fret"));
    let rust = uri(&root.join("hud.rs"));
    fs::write(root.join("hud.fret"), &hud_fret).unwrap();
    fs::write(root.join("hud.rs"), &hud_rust).unwrap();
    fs::create_dir(root.join("target")).unwrap();
    fs::write(root.join("target/.fret-index.json"), BINDING_INDEX).unwrap();
    let mut lsp = Session::new(&root).await;

    let reverse = lsp
        .request_at(
            "textDocument/definition",
            &rust,
            &hud_rust,
            hud_rust.find("PLAYER_HP").unwrap(),
        )
        .await;
    let hp = hud_fret.find("hp:").unwrap();
    assert_eq!(reverse.as_array().unwrap().len(), 1);
    assert_eq!(reverse[0]["uri"], fret.as_str());
    assert_eq!(reverse[0]["range"]["start"], position(&hud_fret, hp));
    assert_eq!(reverse[0]["range"]["end"], position(&hud_fret, hp + 2));
    let generated = hud_rust.find("PLAYER_HP").unwrap();
    for byte in [generated - 1, generated + "PLAYER_HP".len()] {
        assert!(
            lsp.request("textDocument/definition", at(&rust, &hud_rust, byte))
                .await
                .is_null()
        );
    }

    lsp.open(&fret, 1, &hud_fret).await;
    let use_site = hud_fret.find("{hp:").unwrap() + 1;
    let forward = lsp
        .request_at("textDocument/definition", &fret, &hud_fret, use_site)
        .await;
    assert_eq!(forward.as_array().unwrap().len(), 2);
    assert_eq!(forward[0], reverse[0]);
    assert_eq!(forward[1]["uri"], rust.as_str());
    assert_eq!(forward[1]["range"]["start"]["line"], 2);

    let action = lsp
        .request_at(
            "textDocument/definition",
            &fret,
            &hud_fret,
            hud_fret.find("cast()").unwrap(),
        )
        .await;
    assert_eq!(action.as_array().unwrap().len(), 2);
    assert_eq!(action[1]["uri"], rust.as_str());
    let cast = hud_rust.find("Cast").unwrap();
    assert_eq!(action[1]["range"]["start"], position(&hud_rust, cast));
    assert_eq!(action[1]["range"]["end"], position(&hud_rust, cast + 4));

    let entry = lsp
        .request(
            "textDocument/definition",
            at(
                &rust,
                &hud_rust,
                hud_rust.find("const HUD").unwrap() + "const ".len(),
            ),
        )
        .await;
    assert_eq!(entry.as_array().unwrap().len(), 1);
    assert_eq!(entry[0]["uri"], fret.as_str());
    assert_eq!(
        entry[0]["range"]["start"],
        position(&hud_fret, hud_fret.find("Hud()").unwrap())
    );
    assert_eq!(
        entry[0]["range"]["end"],
        position(&hud_fret, hud_fret.find("Hud()").unwrap() + 3)
    );
}

#[tokio::test]
async fn generated_binding_index_matches_the_member_with_a_same_named_workspace_file() {
    use fret_bindgen::{Options, generate, write_symbol_index};
    use fret_data::{asset::AssetUri, parse_blueprint};
    use std::path::Path;

    let (_directory, workspace) = temp_workspace();
    let member = workspace.join("apps/hud");
    let hud_fret = HUD_FRET.replace("\r\n", "\n");
    package(
        &workspace,
        "[package]\nname = 'root_hud'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/hud.fret'\n",
        &[("hud.fret", &hud_fret)],
    );
    package(
        &member,
        "[package]\nname = 'hud'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/hud.fret'\n",
        &[("hud.fret", &hud_fret)],
    );
    fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nmembers = ['apps/hud']\n",
    )
    .unwrap();
    fs::write(member.join("Cargo.toml"), "[package]\nname = 'hud'\n").unwrap();
    let generated = generate(&parse_blueprint(&hud_fret).unwrap(), &Options::default()).unwrap();
    let rust_path = Path::new("apps/hud/src/generated.rs");
    generated
        .write_if_changed(workspace.join(rust_path))
        .unwrap();
    let target = workspace.join("target");
    let asset_uri = AssetUri::new("src/hud.fret").unwrap();
    write_symbol_index(&target, [(&generated, rust_path, Some(&asset_uri))]).unwrap();
    let hud_rust = &generated.code;
    let fret = uri(&member.join("src/hud.fret"));
    let rust = uri(&workspace.join(rust_path));
    let mut lsp = Session::new(&workspace).await;
    let reverse = lsp
        .request(
            "textDocument/definition",
            at(
                &rust,
                hud_rust,
                hud_rust.find("pub player_hp:").unwrap() + "pub ".len(),
            ),
        )
        .await;
    lsp.open(&fret, 1, &hud_fret).await;
    let forward = lsp
        .request_at(
            "textDocument/definition",
            &fret,
            &hud_fret,
            hud_fret.find("{hp:").unwrap() + 1,
        )
        .await;
    assert_eq!(reverse[0]["uri"], fret.as_str(), "{reverse}");
    assert_eq!(forward[0], reverse[0]);
    assert_eq!(forward[1]["uri"], rust.as_str(), "{forward}");

    let root_fret = uri(&workspace.join("src/hud.fret"));
    lsp.open(&root_fret, 1, &hud_fret).await;
    let root_definition = lsp
        .request_at(
            "textDocument/definition",
            &root_fret,
            &hud_fret,
            hud_fret.find("hp:").unwrap(),
        )
        .await;
    assert_eq!(
        root_definition.as_array().unwrap().len(),
        1,
        "{root_definition}"
    );
    assert_eq!(root_definition[0]["uri"], root_fret.as_str());
}

#[tokio::test]
async fn binding_lookup_skips_unrelated_indexes_and_pairs_physical_files() {
    let (_directory, workspace) = temp_workspace();
    fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nmembers = ['apps/indexed', 'apps/other']\n",
    )
    .unwrap();
    let fret_text = HUD_FRET.replace("\r\n", "\n");
    let rust_text = HUD_RUST.replace("\r\n", "\n");
    let manifest = APP_MANIFEST.replace("src/main.fret", "src/hud.fret");
    for root in [
        workspace.clone(),
        workspace.join("apps/indexed"),
        workspace.join("apps/other"),
    ] {
        package(&root, &manifest, &[("hud.fret", &fret_text)]);
        fs::write(root.join("src/generated.rs"), &rust_text).unwrap();
        if root != workspace {
            fs::write(
                root.join("Cargo.toml"),
                format!(
                    "[package]\nname = {:?}\nversion = '1.0.0'\n",
                    root.file_name().unwrap()
                ),
            )
            .unwrap();
        }
    }
    let indexed = workspace.join("apps/indexed");
    fs::write(indexed.join("src/unrelated.fret"), &fret_text).unwrap();
    fs::write(indexed.join("src/unrelated.rs"), &rust_text).unwrap();
    fs::create_dir(indexed.join("target")).unwrap();
    fs::write(
        indexed.join("target/.fret-index.json"),
        BINDING_INDEX
            .replace("hud.fret", "src/unrelated.fret")
            .replace("hud.rs", "src/unrelated.rs"),
    )
    .unwrap();

    let mut index: Value = serde_json::from_str(BINDING_INDEX).unwrap();
    let mut entry = index["entries"][0].clone();
    entry["fret_uri"] = json!("./src/hud.fret");
    entry["rust_path"] = json!("apps/indexed/src/generated.rs");
    index["entries"] = json!([entry, {
        "fret_uri": "src/hud.fret", "fret_offset": 27, "symbol": "hp", "kind": "extern",
        "rust_path": "src/generated.rs", "rust_line": 3
    }]);
    fs::create_dir(workspace.join("target")).unwrap();
    let index_file = workspace.join("target/.fret-index.json");
    fs::write(&index_file, index.to_string()).unwrap();

    let mut lsp = Session::new(&workspace).await;
    for (root, has_binding) in [
        (&indexed, true),
        (&workspace.join("apps/other"), false),
        (&workspace, true),
    ] {
        let fret = uri(&root.join("src/hud.fret"));
        let rust = uri(&root.join("src/generated.rs"));
        lsp.open(&fret, 1, &fret_text).await;
        let forward = lsp
            .request_at(
                "textDocument/definition",
                &fret,
                &fret_text,
                fret_text.find("hp:").unwrap(),
            )
            .await;
        let reverse = lsp
            .request_at(
                "textDocument/definition",
                &rust,
                &rust_text,
                rust_text.find("PLAYER_HP").unwrap(),
            )
            .await;
        if has_binding {
            assert_eq!(reverse[0]["uri"], fret.as_str(), "{reverse}");
            assert_eq!(forward[0], reverse[0]);
            assert_eq!(forward[1]["uri"], rust.as_str(), "{forward}");
        } else {
            assert_eq!(forward.as_array().unwrap().len(), 1, "{forward}");
            assert!(reverse.is_null(), "{reverse}");
        }
    }

    let mut ambiguous = index["entries"][0].clone();
    ambiguous["fret_uri"] = json!("apps/other/src/hud.fret");
    index["entries"].as_array_mut().unwrap().push(ambiguous);
    fs::write(index_file, index.to_string()).unwrap();
    let rust = uri(&indexed.join("src/generated.rs"));
    let reverse = lsp
        .request_at(
            "textDocument/definition",
            &rust,
            &rust_text,
            rust_text.find("PLAYER_HP").unwrap(),
        )
        .await;
    assert!(reverse.is_null(), "{reverse}");
    for root in [indexed, workspace.join("apps/other")] {
        let fret = uri(&root.join("src/hud.fret"));
        let forward = lsp
            .request_at(
                "textDocument/definition",
                &fret,
                &fret_text,
                fret_text.find("hp:").unwrap(),
            )
            .await;
        assert_eq!(forward.as_array().unwrap().len(), 1, "{forward}");
    }
}

#[tokio::test]
async fn binding_definitions_use_live_overlays_and_discard_stale_anchors() {
    let hud_fret = HUD_FRET.replace("\r\n", "\n");
    let hud_rust = HUD_RUST.replace("\r\n", "\n");
    let (_directory, root) = temp_workspace();
    let fret = uri(&root.join("hud.fret"));
    let rust = uri(&root.join("hud.rs"));
    fs::write(root.join("hud.fret"), &hud_fret).unwrap();
    fs::write(root.join("hud.rs"), &hud_rust).unwrap();
    fs::create_dir(root.join("target")).unwrap();
    let index = root.join("target/.fret-index.json");
    let mut lsp = Session::new(&root).await;
    lsp.open(&fret, 1, &hud_fret).await;
    let fret_site = at(&fret, &hud_fret, hud_fret.find("hp:").unwrap());
    let rust_site = at(&rust, &hud_rust, hud_rust.find("PLAYER_HP").unwrap());
    assert!(!index.exists());
    assert!(
        lsp.request("textDocument/definition", rust_site.clone())
            .await
            .is_null()
    );
    assert_eq!(
        lsp.request("textDocument/definition", fret_site.clone())
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    for malformed in ["{", r#"{"version":2,"entries":[]}"#] {
        fs::write(&index, malformed).unwrap();
        assert!(
            lsp.request("textDocument/definition", rust_site.clone())
                .await
                .is_null()
        );
    }
    let mut malformed: Value = serde_json::from_str(BINDING_INDEX).unwrap();
    malformed["entries"][0]["rust_line"] = json!(0);
    malformed["entries"][1]["fret_offset"] = json!(-1);
    fs::write(&index, malformed.to_string()).unwrap();
    for name in ["PLAYER_HP", "Cast"] {
        let site = at(&rust, &hud_rust, hud_rust.find(name).unwrap());
        assert!(lsp.request("textDocument/definition", site).await.is_null());
    }
    let entry_site = at(&rust, &hud_rust, hud_rust.find("HUD").unwrap());
    let entry = lsp.request("textDocument/definition", entry_site).await;
    assert_eq!(entry[0]["uri"], fret.as_str());

    fs::write(&index, BINDING_INDEX).unwrap();
    let renamed = hud_fret
        .replace("extern hp:", "extern mp:")
        .replace("{hp:", "{mp:");
    lsp.replace_text(&fret, 2, renamed).await;
    assert!(
        lsp.request("textDocument/definition", rust_site.clone())
            .await
            .is_null()
    );
    lsp.replace_text(&fret, 3, hud_fret).await;

    let draft = format!("// unsaved\n{hud_rust}");
    lsp.notify(
        "textDocument/didOpen",
        json!({"textDocument": {"uri": rust, "languageId": "rust", "version": 1, "text": draft}}),
    )
    .await;
    assert_eq!(
        lsp.request("textDocument/definition", fret_site.clone())
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let mut refreshed: Value = serde_json::from_str(BINDING_INDEX).unwrap();
    refreshed["entries"][0]["rust_line"] = json!(4);
    refreshed["entries"][0]["fret_uri"] = json!(fret);
    fs::write(&index, refreshed.to_string()).unwrap();
    let forward = lsp
        .request("textDocument/definition", fret_site.clone())
        .await;
    assert_eq!(forward[1]["range"]["start"]["line"], 3);
    let reverse = lsp
        .request_at(
            "textDocument/definition",
            &rust,
            &draft,
            draft.find("PLAYER_HP").unwrap(),
        )
        .await;
    assert_eq!(reverse[0]["uri"], fret.as_str());
    assert_eq!(reverse[0]["range"]["start"], fret_site["position"]);
}
