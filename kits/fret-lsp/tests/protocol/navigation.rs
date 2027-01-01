#[tokio::test]
async fn renamed_bindgen_fields_and_actions_navigate_in_both_directions() {
    use fret_bindgen::{Options, generate, write_symbol_index};
    use fret_data::{asset::AssetUri, parse_blueprint};
    use std::path::Path;

    let (_directory, root) = temp_workspace();
    let source = include_str!("../../../fret-bindgen/tests/fixtures/symbol_index.fret")
        .replace("\r\n", "\n");
    let generated = generate(
        &parse_blueprint(&source).unwrap(),
        &Options::default().with(|options| {
            options.module = Some("hud".into());
            options.path_names = [("hud.energy".into(), "power_level".into())].into();
            options.action_names = [("hud.confirm".into(), "accept".into())].into();
        }),
    )
    .unwrap();
    let fret_path = root.join("hud.fret");
    let rust_path = Path::new("hud.rs");
    fs::write(&fret_path, &source).unwrap();
    generated.write_if_changed(root.join(rust_path)).unwrap();
    let asset = AssetUri::new("hud.fret").unwrap();
    write_symbol_index(root.join("target"), [(&generated, rust_path, Some(&asset))]).unwrap();

    let fret = uri(&fret_path);
    let rust = uri(&root.join(rust_path));
    let mut lsp = Session::new(&root).await;
    lsp.open(&fret, 1, &source).await;
    let location = |uri: &_, text: &str, start: usize, name: &str| {
        json!({"uri": uri, "range": {
            "start": position(text, start), "end": position(text, start + name.len()),
        }})
    };
    for (fret_name, fret_site, rust_name) in [
        ("power", source.find("{power}").unwrap() + 1, "power_level"),
        ("confirm", source.find("confirm()").unwrap(), "Accept"),
    ] {
        let authored = location(&fret, &source, source.find(fret_name).unwrap(), fret_name);
        let rust_start = generated.code().find(rust_name).unwrap();
        let emitted = location(&rust, generated.code(), rust_start, rust_name);
        assert_eq!(
            lsp.request_at("textDocument/definition", &fret, &source, fret_site)
                .await,
            json!([authored, emitted])
        );
        assert_eq!(
            lsp.request_at(
                "textDocument/definition",
                &rust,
                generated.code(),
                rust_start
            )
            .await,
            json!([authored])
        );
    }

    let draft = source
        .replace("power", "input")
        .replace("hud.confirm", "hud.dismiss");
    lsp.replace_text(&fret, 2, &draft).await;
    for (fret_site, rust_name) in [
        (draft.find("{input}").unwrap() + 1, "power_level"),
        (draft.find("confirm()").unwrap(), "Accept"),
    ] {
        let forward = lsp
            .request_at("textDocument/definition", &fret, &draft, fret_site)
            .await;
        assert_eq!(forward.as_array().unwrap().len(), 1, "{forward}");
        assert_eq!(forward[0]["uri"], fret.as_str());
        let rust_start = generated.code().find(rust_name).unwrap();
        assert!(
            lsp.request_at(
                "textDocument/definition",
                &rust,
                generated.code(),
                rust_start
            )
            .await
            .is_null()
        );
    }
}

#[tokio::test]
async fn nominal_motion_and_theme_references_navigate_nested_exports() {
    let (_directory, root) = temp_workspace();
    let leaf = "@fret(1)\nexport keyframes pulse { to { opacity: 1 } }\nexport theme dark for Palette { tint = #111 }\ntheme private for Palette { tint = #222 }\nexport tokens Palette { tint: Color = #fff }\n";
    let barrel = "@fret(1)\nexport import \"./motion.fret\" as skin\n";
    let entry = r#"@fret(1)
import "./barrel.fret" as ui
enum Stage { Ready, Done }
export component Main() {
    state step: Stage = .Ready
    choreography flow(step) {
        from .Ready -> .Done { &panel { play ui::skin::pulse duration: 80ms curve: .linear } }
    }
    col {
        row &panel @theme(apply: ui::skin::dark) @animation(track: "base", frames: ui::skin::pulse, duration: 80ms, curve: .linear)
        row @theme(apply: ui::skin::private)
    }
}
"#;
    for (name, text) in [
        ("motion.fret", leaf),
        ("barrel.fret", barrel),
        ("main.fret", entry),
    ] {
        fs::write(root.join(name), text).unwrap();
    }
    let main_uri = uri(&root.join("main.fret"));
    let motion_uri = uri(&root.join("motion.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&main_uri, 1, entry).await;
    let diagnostics = lsp.diagnostics(&main_uri, Some(1)).await;
    assert!(
        diagnostics.iter().any(|item| item["severity"] == 1
            && item["message"]
                .as_str()
                .is_some_and(|message| message.contains("ui::skin::private"))),
        "{diagnostics:?}"
    );
    for (name, line) in [("pulse", 1), ("dark", 2)] {
        let offset = entry.find(&format!("::{name}")).unwrap() + 2;
        let site = at(&main_uri, entry, offset);
        let definitions = lsp.request("textDocument/definition", site.clone()).await;
        assert_eq!(definitions[0]["uri"], motion_uri.as_str());
        assert_eq!(definitions[0]["range"]["start"]["line"], line);
        if name == "pulse" {
            let mut references = site;
            references["context"] = json!({"includeDeclaration": false});
            let locations = lsp.request("textDocument/references", references).await;
            assert_eq!(locations.as_array().unwrap().len(), 2, "{locations}");
        }
    }
    let offset = entry.find("::private").unwrap() + 2;
    let private = lsp
        .request_at("textDocument/definition", &main_uri, entry, offset)
        .await;
    assert!(private.as_array().is_none_or(Vec::is_empty), "{private}");
}

#[tokio::test]
async fn nominal_symbols_keep_their_declarations_and_selective_aliases() {
    let (_directory, root) = temp_workspace();
    let library = r#"@fret(1)
export(package) context tone: String = "fallback"
/// Use a **named** greeting.
export(package) const greeting: String = "hello" @deprecated(note: "Use a context value", since: "2.0")
export(package) fn label<T>(input: T) -> T = input
export(package) type Caption = String
export(package) enum Mode { Idle, Active }
export(package) struct Entry<T> { value: T }
"#;
    let barrel = r#"@fret(1)
export(package) import { tone as palette, greeting as message, label, Caption, Mode, Entry } from "./nominal.fret"
"#;
    let source = r#"@fret(1)
import "./barrel.fret" as ui
import { message as headline } from "./barrel.fret"
state choice: ui::Mode = ui::Mode::Idle
state example: ui::Entry<ui::Caption> = { value: "hi" }
component Child() {
    consume ui::palette as caption
    text(caption)
}
export component Main() {
    provide ui::palette: ui::label::<ui::Caption>(headline)
    Child()
}
"#;
    for (file, text) in [
        ("nominal.fret", library),
        ("barrel.fret", barrel),
        ("main.fret", source),
    ] {
        fs::write(root.join(file), text).unwrap();
    }
    let main_uri = uri(&root.join("main.fret"));
    let library_uri = uri(&root.join("nominal.fret"));
    let barrel_uri = uri(&root.join("barrel.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&main_uri, 1, source).await;
    let diagnostics = lsp.diagnostics(&main_uri, Some(1)).await;
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic["severity"] == 2),
        "{diagnostics:?}"
    );
    let usage = source.find("(headline)").unwrap() + 1;
    let deprecated = diagnostics
        .iter()
        .filter(|item| item["code"] == "W002_DEPRECATED")
        .collect::<Vec<_>>();
    assert_eq!(deprecated.len(), 1, "{diagnostics:?}");
    assert_eq!(deprecated[0]["tags"], json!([2]));
    assert_eq!(
        deprecated[0]["range"],
        json!({"start": position(source, usage), "end": position(source, usage + "headline".len())})
    );

    for (text, start, length) in [
        ("consume ui::palette", "tone:", 4),
        ("provide ui::palette", "tone:", 4),
        ("ui::label", "label<T>", 5),
        ("ui::Caption", "Caption =", 7),
        ("ui::Entry", "Entry<T>", 5),
        ("ui::Mode", "Mode {", 4),
        ("ui::Mode::Idle", "Idle,", 4),
        ("headline", "greeting:", 8),
        ("(headline", "greeting:", 8),
    ] {
        let offset = source.find(text).unwrap()
            + text.rsplit_once("::").map_or_else(
                || usize::from(text.starts_with('(')),
                |(prefix, _)| prefix.len() + 2,
            );
        let target = library.find(start).unwrap();
        let definition = lsp
            .request_at("textDocument/definition", &main_uri, source, offset)
            .await;
        assert_eq!(
            definition,
            json!([{"uri":library_uri,"range":{"start":position(library,target),"end":position(library,target+length)}}]),
            "{text}"
        );
    }
    let mut params = at(
        &main_uri,
        source,
        source.find("provide ui::palette").unwrap() + "provide ui::".len(),
    );
    params["context"] = json!({"includeDeclaration": false});
    let references = lsp.request("textDocument/references", params).await;
    assert_eq!(references.as_array().unwrap().len(), 4, "{references}");

    lsp.open(&library_uri, 2, library).await;
    let generic = at(
        &library_uri,
        library,
        library.find("input: T").unwrap() + "input: ".len(),
    );
    let definition = lsp
        .request("textDocument/definition", generic.clone())
        .await;
    let start = library.find("label<T>").unwrap() + "label<".len();
    assert_eq!(definition[0]["range"]["start"], position(library, start));
    for (mut params, new_name, expected) in [
        (
            at(&main_uri, source, usage),
            "heading",
            vec![(&main_uri, 2)],
        ),
        (
            at(&library_uri, library, library.find("greeting:").unwrap()),
            "salutation",
            vec![(&barrel_uri, 1), (&library_uri, 1)],
        ),
        (generic, "ValueType", vec![(&library_uri, 3)]),
    ] {
        params["newName"] = json!(new_name);
        let result = lsp.request("textDocument/rename", params).await;
        let changes = result["documentChanges"].as_array().unwrap();
        assert_eq!(changes.len(), expected.len(), "{result}");
        for (uri, count) in expected {
            let edits = changes
                .iter()
                .find(|item| item["textDocument"]["uri"] == uri.as_str())
                .unwrap()["edits"]
                .as_array()
                .unwrap();
            assert_eq!(edits.len(), count, "{result}");
            assert!(
                edits.iter().all(|edit| edit["newText"] == new_name),
                "{edits:?}"
            );
        }
    }
    let params = at(&main_uri, source, usage + 3);
    let hover = lsp.request("textDocument/hover", params.clone()).await;
    assert_eq!(hover["contents"]["kind"], "markdown");
    let text = hover["contents"]["value"].as_str().unwrap();
    for expected in [
        "**named** greeting",
        "**Deprecated** since 2.0",
        "Use a context value",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    let completion = lsp.request("textDocument/completion", params).await;
    let item = completion
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "headline")
        .unwrap();
    assert_eq!(item["tags"], json!([1]));
    assert_eq!(item["documentation"]["kind"], "markdown");
    assert!(
        item["documentation"]["value"]
            .as_str()
            .unwrap()
            .contains("**named** greeting")
    );

    for (version, damage, note) in [
        (3, false, "Use the new greeting"),
        (4, true, "Use the new greeting"),
    ] {
        let mut changed = library.replace(
            r#"@deprecated(note: "Use a context value", since: "2.0")"#,
            r#"@deprecated(note: "Use the new greeting")"#,
        );
        if damage {
            changed.push_str("export component Broken() { row(bg: #true) }\n");
        }
        lsp.replace_text(&library_uri, version, changed).await;
        lsp.diagnostics(&library_uri, Some(version)).await;
        lsp.replace_text(&main_uri, version, source).await;
        let issues = lsp.diagnostics(&main_uri, Some(version)).await;
        let warning = issues
            .iter()
            .find(|item| item["code"] == "W002_DEPRECATED")
            .unwrap_or_else(|| panic!("{issues:?}"));
        assert_eq!(warning["tags"], json!([2]));
        assert_eq!(
            warning["range"],
            json!({"start": position(source, usage), "end": position(source, usage + "headline".len())})
        );
        let params = at(&main_uri, source, usage + 3);
        let hover = lsp.request("textDocument/hover", params.clone()).await;
        assert!(
            hover["contents"]["value"]
                .as_str()
                .is_some_and(|text| text.contains(note)),
            "{hover}"
        );
        let items = lsp.request("textDocument/completion", params).await;
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == "headline" && item["tags"] == json!([1])),
            "{items}"
        );
    }
}

#[tokio::test]
async fn function_calls_resolve_past_same_named_parameters() {
    let (_directory, root) = temp_workspace();
    let source = "@fret(1)\nfn label() -> Int = 1\nfn other(label: Int) -> Int = label()\nexport component Main() { text(f\"{other(2)}\") }\n";
    let path = root.join("main.fret");
    fs::write(&path, source).unwrap();
    let file = uri(&path);
    let mut lsp = Session::new(&root).await;
    lsp.open(&file, 1, source).await;
    let diagnostics = lsp.diagnostics(&file, Some(1)).await;
    assert!(
        diagnostics.iter().all(|item| item["severity"] == 2),
        "{diagnostics:?}"
    );

    let declaration = source.find("label()").unwrap();
    let call = source.rfind("label()").unwrap();
    let parameter = source.find("label: Int").unwrap();
    let range = |offset| json!({"start": position(source, offset), "end": position(source, offset + "label".len())});
    let use_site = at(&file, source, call);
    let definition = lsp
        .request("textDocument/definition", use_site.clone())
        .await;
    assert_eq!(
        definition,
        json!([{"uri": file, "range": range(declaration)}])
    );
    for (mut params, name, sites) in [
        (use_site, "caption", vec![declaration, call]),
        (at(&file, source, parameter), "input", vec![parameter]),
    ] {
        params["newName"] = json!(name);
        let result = lsp.request("textDocument/rename", params).await;
        let edits: Vec<_> = sites
            .into_iter()
            .map(|offset| json!({"range": range(offset), "newText": name}))
            .collect();
        assert_eq!(
            result["documentChanges"][0]["edits"],
            json!(edits),
            "{result}"
        );
    }
}

#[tokio::test]
async fn nominal_motion_references_and_completions_follow_selective_reexports() {
    let (_directory, root) = temp_workspace();
    let leaf = "@fret(1)\n/// Enter or leave the panel.\nexport keyframes pulse { to { opacity: 1 } }\nexport theme dark for Palette { tint = #111 }\nexport keyframes hidden { to { opacity: 0 } }\nexport tokens Palette { tint: Color = #fff }\n";
    let barrel = r#"@fret(1)
export import { pulse as reveal, dark as dusk } from "./motion.fret"
"#;
    let entry = r#"@fret(1)
import "./barrel.fret" as ui
enum Stage { Ready, Done }
export component Main() {
    state step: Stage = .Ready
    choreography flow(step) {
        from .Ready -> .Done { &panel { play ui::reveal duration: 80ms curve: .linear } }
    }
    row &panel @theme(apply: [ui::dusk]) @animation(track: "base", frames: ui::reveal, duration: 80ms, curve: .linear, phase: .exit)
}
"#;
    for (file, text) in [
        ("motion.fret", leaf),
        ("barrel.fret", barrel),
        ("main.fret", entry),
    ] {
        fs::write(root.join(file), text).unwrap();
    }
    let main_uri = uri(&root.join("main.fret"));
    let motion_uri = uri(&root.join("motion.fret"));
    let barrel_uri = uri(&root.join("barrel.fret"));
    let mut lsp = Session::new(&root).await;
    lsp.open(&main_uri, 1, entry).await;
    let diagnostics = lsp.diagnostics(&main_uri, Some(1)).await;
    assert!(
        diagnostics.iter().all(|item| item["severity"] == 2),
        "{diagnostics:?}"
    );
    for (name, line) in [("ui::reveal", 2), ("ui::dusk", 3)] {
        for (offset, _) in entry.match_indices(name) {
            let site = at(&main_uri, entry, offset + 4);
            let definitions = lsp.request("textDocument/definition", site.clone()).await;
            assert_eq!(
                definitions[0]["uri"],
                motion_uri.as_str(),
                "{name}: {definitions}"
            );
            assert_eq!(definitions[0]["range"]["start"]["line"], line);
            let completion = lsp.request("textDocument/completion", site).await;
            let items = completion.as_array().unwrap();
            assert!(
                items.iter().any(|item| item["label"] == name),
                "{name}: {completion}"
            );
            assert!(
                items.iter().all(|item| item["label"] != "ui::hidden"),
                "{completion}"
            );
        }
    }
    let offset = entry.find("ui::reveal").unwrap() + "ui::".len();
    let mut site = at(&main_uri, entry, offset);
    site["context"] = json!({"includeDeclaration": true});
    let references = lsp.request("textDocument/references", site.clone()).await;
    assert_eq!(references.as_array().unwrap().len(), 5, "{references}");
    site["newName"] = json!("unfold");
    let result = lsp.request("textDocument/rename", site).await;
    let changes = result["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{result}");
    for (uri, count) in [(&main_uri, 2), (&barrel_uri, 1)] {
        let edits = changes
            .iter()
            .find(|item| item["textDocument"]["uri"] == uri.as_str())
            .unwrap()["edits"]
            .as_array()
            .unwrap();
        assert_eq!(edits.len(), count, "{result}");
        assert!(
            edits.iter().all(|edit| edit["newText"] == "unfold"),
            "{result}"
        );
    }

    let partial = entry.replace("apply: [ui::dusk]", "apply: ");
    lsp.replace_text(&main_uri, 2, &partial).await;
    lsp.diagnostics(&main_uri, Some(2)).await;
    let offset = partial.find("apply: ").unwrap() + "apply: ".len();
    let items = lsp
        .request_at("textDocument/completion", &main_uri, &partial, offset)
        .await;
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["label"], "ui::dusk");
}

#[tokio::test]
async fn navigation_and_rename_follow_namespaces_and_lexical_scopes() {
    let (_directory, root) = temp_workspace();
    let leaf_path = root.join("shared file.fret");
    let main_path = root.join("main.fret");
    let other_path = root.join("other.fret");
    let leaf = r#"@fret(1)
state count: Int = 1
computed doubled: Int = count + count
export component Card(title: String = "Label") {
    row { text(f"{doubled} {title}") }
}
export component Taken() { row() }
component Local() { state count: Int = 7; text(f"{count}") }
"#;
    let main = r#"@fret(1)
import "./shared file.fret" as ui
export component Main() { row { text("🐈"); ui::Card(title: "Call") } }
"#;
    let other = r#"@fret(1)
import "./shared file.fret" as lib
export component Another() { lib::Card() }
"#;
    for (path, text) in [(&leaf_path, leaf), (&main_path, main), (&other_path, other)] {
        fs::write(path, text).unwrap();
    }
    let (leaf_uri, main_uri, other_uri) = (uri(&leaf_path), uri(&main_path), uri(&other_path));
    let mut lsp = Session::new(&root).await;
    lsp.open(&main_uri, 11, main).await;
    lsp.open(&leaf_uri, 21, leaf).await;
    let from_main =
        |word: &str, offset: usize| at(&main_uri, main, main.find(word).unwrap() + offset);
    let refs = |mut params: Value, include| {
        params["context"] = json!({"includeDeclaration": include});
        params
    };
    let rename = |mut params: Value, name: &str| {
        params["newName"] = json!(name);
        params
    };
    for (word, offset, target) in [
        ("shared file.fret", 2, ""),
        ("ui::Card", 1, ""),
        ("ui::Card", 5, "Card"),
        ("title: \"Call\"", 1, "title"),
    ] {
        let definitions = lsp
            .request("textDocument/definition", from_main(word, offset))
            .await;
        let start = if target.is_empty() {
            0
        } else {
            leaf.find(target).unwrap()
        };
        assert_eq!(
            definitions,
            json!([{
                "uri": leaf_uri, "range": {"start": position(leaf, start), "end": position(leaf, start + target.len())}
            }]),
            "{word} -> {target}"
        );
    }
    let component = from_main("ui::Card", 5);
    let locations = lsp
        .request("textDocument/references", refs(component.clone(), false))
        .await;
    assert_eq!(locations.as_array().unwrap().len(), 2);
    assert!(
        locations
            .as_array()
            .unwrap()
            .iter()
            .any(|location| location["uri"] == other_uri.as_str())
    );
    let prepare = lsp
        .request("textDocument/prepareRename", component.clone())
        .await;
    let leaf_start = main.find("ui::Card").unwrap() + "ui::".len();
    assert_eq!(
        prepare,
        json!({"start": position(main, leaf_start), "end": position(main, leaf_start + 4)})
    );
    for (params, replacement, count) in [
        (component.clone(), "Panel", 3),
        (
            at(&leaf_uri, leaf, leaf.find("state count").unwrap() + 7),
            "total",
            3,
        ),
        (from_main("ui::Card", 1), "controls", 2),
        (from_main("title: \"Call\"", 1), "caption", 3),
    ] {
        let result = lsp
            .request("textDocument/rename", rename(params, replacement))
            .await;
        let changes = result["documentChanges"].as_array().unwrap();
        let mut count_edits = 0;
        for change in changes {
            let doc = &change["textDocument"];
            let expected = match doc["uri"].as_str().unwrap() {
                value if value == main_uri.as_str() => json!(11),
                value if value == leaf_uri.as_str() => json!(21),
                value if value == other_uri.as_str() => Value::Null,
                other => panic!("unexpected rename target {other}"),
            };
            assert_eq!(doc["version"], expected);
            let edits = change["edits"].as_array().unwrap();
            count_edits += edits.len();
            assert!(
                edits.iter().all(|edit| edit["newText"] == replacement),
                "{result}"
            );
        }
        assert_eq!(count_edits, count, "{replacement}: {result}");
    }
    for invalid in ["Taken", "bad name", "other::Card"] {
        let result = lsp
            .response("textDocument/rename", rename(component.clone(), invalid))
            .await;
        assert_eq!(result["error"]["code"], -32602, "{result}");
    }
    let import = from_main("shared file.fret", 2);
    let result = lsp
        .request("textDocument/rename", rename(import, "widgets.fret"))
        .await;
    let changes = result["documentChanges"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[0]["textDocument"]["version"], 11);
    assert!(changes[1]["textDocument"]["version"].is_null());
    assert_eq!(changes[2]["kind"], "rename");
    assert_eq!(changes[2]["oldUri"], leaf_uri.as_str());
    assert_eq!(
        changes[2]["newUri"],
        uri(&root.join("widgets.fret")).as_str()
    );
    assert_eq!(fs::read_to_string(leaf_path).unwrap(), leaf);

    fs::write(
        other_path,
        format!("// changed outside the editor\n{other}"),
    )
    .unwrap();
    let result = lsp
        .response("textDocument/rename", rename(component, "Panel"))
        .await;
    assert_eq!(result["error"]["code"], -32801, "{result}");
}

#[tokio::test]
async fn exported_slot_and_payload_rename_across_files_with_unrelated_damage() {
    let (_dir, root) = temp_workspace();
    let leaf = r#"@fret(1)
export component Field() { col { slot editor(label: "Label") } }
"#;
    let main = r#"@fret(1)
import "./leaf.fret" as ui
export component Main() {
    state editor: String = "hello"
    col {
        ui::Field() { fill editor(label: outer) {
            col {
                text(outer)
                ui::Field() { fill editor(label: inner) { text(inner) } }
            }
        } }
        text(editor)
    }
}
"#;
    let leaf_path = root.join("leaf.fret");
    let main_path = root.join("main.fret");
    let broken_path = root.join("other.fret");
    let broken = "@fret(1)\ncomponent Other() { row(";
    for (path, text) in [
        (&main_path, main),
        (&leaf_path, leaf),
        (&broken_path, broken),
    ] {
        fs::write(path, text).unwrap();
    }
    let mut lsp = Session::new(&root).await;
    lsp.open(&uri(&main_path), 2, main).await;
    lsp.open(&uri(&broken_path), 3, broken).await;
    for (word, new_name, expected) in [
        ("editor(label:", "body", 3),
        ("label: outer", "caption", 3),
        ("outer)", "local", 2),
    ] {
        let mut params = at(&uri(&main_path), main, main.find(word).unwrap() + 1);
        params["newName"] = json!(new_name);
        let result = lsp.request("textDocument/rename", params).await;
        let mut count = 0;
        for change in result["documentChanges"].as_array().unwrap() {
            let edits = change["edits"].as_array().unwrap();
            count += edits.len();
            for edit in edits {
                assert_eq!(edit["newText"], new_name);
                if change["textDocument"]["uri"] == uri(&main_path).as_str() {
                    assert!((5..=8).contains(&edit["range"]["start"]["line"].as_u64().unwrap()));
                } else {
                    assert_eq!(change["textDocument"]["uri"], uri(&leaf_path).as_str());
                }
            }
        }
        assert_eq!(count, expected, "{word}: {result}");
    }
}

#[tokio::test]
async fn local_navigation_survives_incomplete_delimiters_literals_and_paths() {
    let (_dir, root) = temp_workspace();
    let mut lsp = Session::new(&root).await;
    for (i, tail) in ["row {", "text(", "text(\"open", "row(bg: $ui.surface."]
        .into_iter()
        .enumerate()
    {
        let path = uri(&root.join(format!("broken{i}.fret")));
        let text = format!(
            "@fret(1)\ncomponent Main() {{\n state amount: Number = 0.5\n row(opacity: amount)\n {tail}"
        );
        lsp.open(&path, 1, &text).await;
        let cursor = text.rfind("amount").unwrap() + 2;
        let params = at(&path, &text, cursor);
        let definition = lsp.request("textDocument/definition", params.clone()).await;
        assert_eq!(
            definition[0]["range"]["start"],
            position(&text, text.find("amount").unwrap()),
            "{tail}"
        );
        assert!(
            !lsp.request("textDocument/hover", params.clone())
                .await
                .is_null()
        );
        let items = lsp.request("textDocument/completion", params.clone()).await;
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == "amount"),
            "{tail}: {items}"
        );
        assert!(
            lsp.request("textDocument/prepareRename", params)
                .await
                .is_null()
        );
    }
}

#[tokio::test]
async fn rename_keeps_damaged_and_desynced_reverse_edges_until_resync() {
    for (middle, main) in [
        ("", "import \"./leaf.fret\" as ui"),
        (
            "export { Card } from \"./leaf.fret\"",
            "import \"./middle.fret\" as ui",
        ),
        (
            "export { Card } from \"./leaf.fret\"",
            "import \"./middle.fret\" as ui\nimport \"./leaf.fret\" as other",
        ),
    ] {
        let (_dir, root) = temp_workspace();
        let leaf = "@fret(1)\nexport component Card() { row() }";
        let caller = format!("@fret(1)\n{main}\nexport component Main() {{ ui::Card() }}");
        let bridge = format!("@fret(1)\n{middle}\n");
        for (file, source) in [
            ("leaf.fret", leaf),
            ("middle.fret", &bridge),
            ("main.fret", &caller),
        ] {
            fs::write(root.join(file), source).unwrap();
        }
        let target = uri(&root.join("leaf.fret"));
        let (file, text) = if middle.is_empty() {
            ("main.fret", caller)
        } else {
            ("middle.fret", bridge)
        };
        let dependent = uri(&root.join(file));
        let mut lsp = Session::new(&root).await;
        lsp.open(&target, 1, leaf).await;
        lsp.open(&dependent, 1, &text).await;
        let mut params = at(&target, leaf, leaf.find("Card").unwrap());
        params["newName"] = json!("Tile");
        let broken = if middle.is_empty() {
            text.replacen("import ", "impor ", 1)
        } else {
            text.replacen("export ", "expor ", 1)
        };
        lsp.replace_text(&dependent, 2, &broken).await;
        assert!(lsp.response("textDocument/rename", params.clone()).await["error"].is_object());
        lsp.replace_text(&dependent, 3, &text).await;
        let bad = json!({"line":500,"character":3});
        lsp.change(
            &dependent,
            4,
            json!([{"range":{"start":bad,"end":bad},"text":"x"}]),
        )
        .await;
        assert_eq!(
            lsp.response("textDocument/rename", params.clone()).await["error"]["code"],
            -32801
        );
        lsp.replace_text(&dependent, 5, &text).await;
        assert!(
            lsp.request("textDocument/rename", params).await["documentChanges"]
                .as_array()
                .unwrap()
                .len()
                >= 2
        );
    }
}
