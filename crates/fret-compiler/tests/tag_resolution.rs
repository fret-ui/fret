use fret_compiler::{
    CompileOptions, CompileOutput, CompilerDiagnostic, MemoryPackageFs, PackageFs, Severity,
    catalog::ControlCatalog, compile_package, compile_package_with_catalog,
    compile_package_with_host_tags,
};

const ENTRY: &str = "app/src/screens/main.fret";
const WIDGET: &str = "export(package) component Widget() { row }";
const KNOB: &str = r#"{
    "schema": 1, "package": "studio", "key": "knob",
    "properties": [{"key": "gain", "type": "Number", "required": true,
                    "nullable": false, "modes": ["fixed"]}],
    "parts": [], "events": [], "outputs": [], "variants": [], "types": []
}"#;

fn source(fs: &mut MemoryPackageFs, path: &str, content: &str) {
    fs.insert_text(path, format!("@fret(1)\n{content}\n"));
}

fn app(content: &str, tables: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        format!("[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/screens/main.fret'\n{tables}"),
    );
    source(&mut fs, ENTRY, content);
    fs
}

fn compile(fs: &dyn PackageFs) -> CompileOutput {
    compile_package(fs, "app", None, &CompileOptions::default())
}

#[track_caller]
fn emitted(output: &CompileOutput) {
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:#?}",
        output.diagnostics,
    );
}

#[track_caller]
fn unknown<'a>(output: &'a CompileOutput, tag: &str) -> &'a CompilerDiagnostic {
    assert!(output.fretb.is_none());
    output
        .diagnostics
        .iter()
        .find(|d| {
            d.code == "E202"
                && d.severity == Severity::Error
                && d.message.starts_with(&format!("unknown node tag `{tag}`"))
        })
        .unwrap_or_else(|| panic!("missing `{tag}` diagnostic: {:#?}", output.diagnostics))
}

#[test]
fn component_element_and_native_controller_resolve_in_one_tree() {
    let fs = app(
        "component Leaf() { text(\"leaf\") }\nexport component Main() { col { Leaf(); text_input } }",
        "",
    );
    emitted(&compile(&fs));
}

#[test]
fn protocol_names_and_uninstantiated_generics_require_resolved_node_tags() {
    for (body, tag) in [
        ("export component Main() { Button() }", "Button"),
        ("export component Main() { MissingCard() }", "MissingCard"),
        (
            "component Generic<T>() { Widgte() }\nexport component Main() { row }",
            "Widgte",
        ),
    ] {
        unknown(&compile(&app(body, "")), tag);
    }
}

#[test]
fn catalog_tags_use_the_registered_spelling_and_validate_properties() {
    let tables = "[controls]\ncatalog = 'controls.json'\n";
    let mut fs = app(
        "export component Main() { studio::knob(gain: 0.5) }",
        tables,
    );
    fs.insert_text("app/controls.json", KNOB);
    let manifest = compile(&fs);
    emitted(&manifest);
    let catalog = ControlCatalog::from_json(KNOB).unwrap();
    let supplied =
        compile_package_with_catalog(&fs, "app", None, &CompileOptions::default(), &catalog);
    emitted(&supplied);
    assert_eq!(manifest.fretb, supplied.fretb);

    source(
        &mut fs,
        ENTRY,
        "export component Main() { Knob(gain: 0.5) }",
    );
    unknown(&compile(&fs), "Knob");
    source(&mut fs, ENTRY, "export component Main() { knob }");
    let missing = compile(&fs);
    assert!(missing.fretb.is_none());
    assert!(missing.diagnostics.iter().any(|d| {
        d.severity == Severity::Error && d.message == "`knob` requires property `gain`"
    }));
}

#[test]
fn explicit_wrappers_defer_their_own_host_root_through_component_calls() {
    let fs = app(
        r#"
component Surface() { acme_scrubber { row as part track } }
component Wrapped() wraps acme::Scrubber { Surface() }
component Named() wraps headless::NamedInput { named_input }
export component Main() { col { Wrapped(); Named() } }
"#,
        "",
    );
    emitted(&compile(&fs));

    let foreign = app(
        "export component Main() wraps acme::Scrubber { vendor_frame }",
        "",
    );
    unknown(&compile(&foreign), "vendor_frame");
    let descendant = app(
        "export component Main() wraps acme::Scrubber { row { acme_scrubber as part track } }",
        "",
    );
    unknown(&compile(&descendant), "acme_scrubber");
}

#[test]
fn host_tag_requirements_are_exact_and_qualified() {
    let mut fs = app(
        "export component Main() { row { vendor_frame; timeline::Scrubber } }",
        "",
    );
    unknown(&compile(&fs), "vendor_frame");
    let compile_with = |fs: &MemoryPackageFs, tags: &[&str]| {
        compile_package_with_host_tags(fs, "app", None, &CompileOptions::default(), tags)
    };
    emitted(&compile_with(&fs, &["vendor_frame", "timeline::Scrubber"]));
    unknown(
        &compile_with(&fs, &["vendor_frame", "Scrubber"]),
        "timeline::Scrubber",
    );

    source(&mut fs, ENTRY, "export component Main() { vendor_fram }");
    let output = compile_with(&fs, &["vendor_frame"]);
    let error = unknown(&output, "vendor_fram");
    assert!(error.suggestion.is_none());
}

#[test]
fn unique_import_suggestion_identifies_the_tag_and_can_be_applied() {
    let body = "export component Main() { Widget() }";
    let mut fs = app(body, "");
    source(&mut fs, "app/src/widgets.fret", WIDGET);
    source(
        &mut fs,
        "app/src/private.fret",
        "component Widget() { row }",
    );
    source(
        &mut fs,
        "app/outside.fret",
        "export component Widget() { row }",
    );
    let output = compile(&fs);
    let error = unknown(&output, "Widget");
    assert_eq!(error.path, ENTRY);
    let (start, end) = error.span.unwrap();
    assert_eq!(
        &format!("@fret(1)\n{body}")[start as usize..end as usize],
        "Widget"
    );
    let import = error.suggestion.as_deref().unwrap();
    assert_eq!(import, r#"import { Widget } from "../widgets.fret""#);
    source(&mut fs, ENTRY, &format!("{import}\n{body}"));
    emitted(&compile(&fs));
}

#[test]
fn typo_diagnostics_distinguish_local_spellings_from_missing_imports() {
    let mut fs = app("export component Main() { Widgte() }", "");
    source(&mut fs, "app/src/widgets.fret", WIDGET);
    let output = compile(&fs);
    let error = unknown(&output, "Widgte");
    assert!(error.message.ends_with("did you mean `Widget`?"));
    assert_eq!(
        error.suggestion.as_deref(),
        Some(
            r#"replace `Widgte` with `Widget` and add `import { Widget } from "../widgets.fret"`"#
        )
    );

    source(
        &mut fs,
        ENTRY,
        r#"import { Widget } from "../widgets.fret"
export component Main() { Widgte() }"#,
    );
    let output = compile(&fs);
    assert_eq!(
        unknown(&output, "Widgte").suggestion.as_deref(),
        Some("replace with `Widget`")
    );

    source(&mut fs, ENTRY, "export component Main() { Unexpected() }");
    let output = compile(&fs);
    assert_eq!(unknown(&output, "Unexpected").suggestion, None);
}

#[test]
fn ambiguous_imports_have_stable_alternatives_without_an_edit() {
    let mut fs = app("export component Main() { Widget() }", "");
    source(&mut fs, "app/src/z.fret", WIDGET);
    source(&mut fs, "app/src/a.fret", WIDGET);
    let output = compile(&fs);
    let error = unknown(&output, "Widget");
    assert_eq!(error.suggestion, None);
    assert!(error.message.ends_with(r#"matching imports: `import { Widget } from "../a.fret"`, `import { Widget } from "../z.fret"`"#));
}

#[test]
fn import_suggestions_respect_dependency_facades_and_skip_cycles() {
    let mut fs = app(
        "export component Main() { Widget() }",
        "[dependencies]\ncontrols = { path = '../controls' }\n",
    );
    fs.insert_text("controls/fret.toml", "[package]\nname = 'controls'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'./widgets' = 'src/widgets.fret'\n");
    source(
        &mut fs,
        "controls/src/widgets.fret",
        "export component Widget() { row }",
    );
    source(
        &mut fs,
        "controls/src/hidden.fret",
        "export component Widget() { col }",
    );
    source(
        &mut fs,
        "app/src/cycle.fret",
        "import \"./screens/main.fret\" as app\nexport component Widget() { row }",
    );
    let output = compile(&fs);
    let import = unknown(&output, "Widget").suggestion.as_deref().unwrap();
    assert_eq!(import, r#"import { Widget } from "controls/widgets""#);
    source(
        &mut fs,
        ENTRY,
        &format!("{import}\nexport component Main() {{ Widget() }}"),
    );
    emitted(&compile(&fs));
}

#[test]
fn incomplete_discovery_suppresses_import_edits() {
    struct BudgetedFs<'a> {
        base: &'a MemoryPackageFs,
        entries: Option<usize>,
    }

    impl PackageFs for BudgetedFs<'_> {
        fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
            assert_ne!(
                path, "app/src/widgets.fret",
                "speculative read after discovery was curtailed"
            );
            self.base.read_bytes(path)
        }

        fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
            self.base.list_dir(dir)
        }

        fn list_import_dir(&self, dir: &str) -> Option<Vec<String>> {
            assert_eq!(dir, "app/src");
            let mut entries = self.base.list_dir(dir)?;
            entries.extend((0..self.entries?).map(|entry| format!("{entry}.bin")));
            Some(entries)
        }
    }

    let mut fs = app("export component Main() { Widget() }", "");
    source(&mut fs, "app/src/widgets.fret", WIDGET);
    for entries in [None, Some(4096)] {
        let fs = BudgetedFs { base: &fs, entries };
        let output = compile(&fs);
        assert_eq!(unknown(&output, "Widget").suggestion, None);
    }
}

#[test]
fn frozen_controls_keep_their_local_catalog_across_root_views() {
    use fret_compiler::{SharedCompiledLibraries, compile_package_with_libraries};
    for transitive in [false, true] {
        let (path, library) = if transitive {
            ("base", "ui")
        } else {
            ("lib_controls", "lib_controls")
        };
        let mut fs = app(
            &format!(
                "import {{ Widget }} from \"{library}\"\nexport component Main() {{ Widget() }}"
            ),
            &format!("[dependencies]\n{library}={{path='../{library}'}}"),
        );
        fs.insert_text(format!("{path}/fret.toml"), format!("[package]\nname='{path}'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/knob.fret'\n[controls]\ncatalog='controls.json'"));
        fs.insert_text(format!("{path}/controls.json"), KNOB);
        let component = if transitive { "Dial" } else { "Widget" };
        source(
            &mut fs,
            &format!("{path}/src/knob.fret"),
            &format!("export component {component}() {{ studio::knob(gain: 0.5) }}"),
        );
        if transitive {
            fs.insert_text("ui/fret.toml", "[package]\nname='ui'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/ui.fret'\n[dependencies]\nbase={path='../base'}");
            source(
                &mut fs,
                "ui/src/ui.fret",
                "import { Dial } from \"base\"\nexport component Widget() { Dial() }",
            );
        }
        let shared = SharedCompiledLibraries::compile(&fs, &[library], None).unwrap();
        assert!(std::sync::Arc::ptr_eq(
            shared.get(&format!("./{library}")).unwrap(),
            shared.get(library).unwrap()
        ));
        assert!(!shared.get(path).unwrap().has_errors());
        let options = CompileOptions::default();
        let cold = compile(&fs);
        emitted(&cold);
        let linked = compile_package_with_libraries(&fs, "app", None, &options, &shared);
        assert_eq!(linked.diagnostics, cold.diagnostics);
        assert_eq!(linked.fretb, cold.fretb);
        let host = ControlCatalog::from_json(&KNOB.replace("knob", "slider")).unwrap();
        let cold = compile_package_with_catalog(&fs, "app", None, &options, &host);
        emitted(&cold);
        let mut worker = shared.worker();
        worker.set_control_catalog(Some(host.clone()));
        worker
            .compiled_library(shared.get(path).unwrap().package_id)
            .unwrap();
        let linked =
            worker.compile_package_output(&fs, "app", None, &options, Some(&host), &[], false);
        assert_eq!(linked.diagnostics, cold.diagnostics);
        assert_eq!(linked.fretb, cold.fretb);
    }
}

#[test]
fn unresolved_expression_identifiers_collect_all_e202_diagnostics_in_sema() {
    let fs = app(
        r#"
export component Main() {
    col {
        text(missing_first)
        text(missing_second)
        text(alpha::missing_path)
        text(f"{missing_a}-{missing_b}")
        MissingWidget()
    }
}
"#,
        "",
    );
    let output = compile(&fs);
    assert!(output.fretb.is_none());
    let e202: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|d| d.code == "E202" && d.severity == Severity::Error)
        .collect();
    for expected in [
        "unresolved value `missing_first`",
        "unresolved value `missing_second`",
        "unresolved value `alpha::missing_path`",
        "unresolved value `missing_a`",
        "unresolved value `missing_b`",
        "unknown node tag `MissingWidget`",
    ] {
        assert!(
            e202.iter().any(|d| d.message.contains(expected)),
            "missing `{expected}` in {e202:#?}"
        );
    }
    assert_eq!(e202.len(), 6, "{e202:#?}");

    // Unknown writable place keeps a single E407 without a redundant E202.
    let bad_set = compile(&app(
        r#"
export component Main() {
    row {
        on click => { set missing_state = 1 }
    }
}
"#,
        "",
    ));
    assert!(bad_set.fretb.is_none());
    assert!(
        bad_set.diagnostics.iter().any(|d| d.code == "E407"),
        "{:#?}",
        bad_set.diagnostics
    );
    assert!(
        bad_set.diagnostics.iter().all(|d| d.code != "E202"),
        "redundant E202 alongside E407: {:#?}",
        bad_set.diagnostics
    );

    // Indexed unknown writable place still reports unresolved index expressions.
    let bad_indexed = compile(&app(
        r#"
export component Main() {
    row {
        on click => { set missing_list[missing_idx] = 1 }
    }
}
"#,
        "",
    ));
    assert!(bad_indexed.fretb.is_none());
    assert!(bad_indexed.diagnostics.iter().any(|d| d.code == "E407"));
    assert!(
        bad_indexed
            .diagnostics
            .iter()
            .any(|d| d.code == "E202" && d.message.contains("unresolved value `missing_idx`")),
        "{:#?}",
        bad_indexed.diagnostics
    );
}

#[test]
fn controller_event_payload_infers_loop_scoped_item_key_type() {
    let fs = app(
        r#"
struct RowItem { id: RowKey; label: String }
extern readonly items: List<RowItem>
action wrong_type(Bool)

export component Main() {
    listbox {
        on change(key: next) => {
            if let k = next { emit wrong_type(k) }
        }
        for item in items key item.id {
            row(item_key: item.id) @wire(headless::Listbox::Option) {
                text(item.label)
            }
        }
    }
}
"#,
        "",
    );
    let output = compile(&fs);
    assert!(output.fretb.is_none());
    assert!(
        output.diagnostics.iter().all(|d| d.code != "E202"),
        "loop binder must stay in scope: {:#?}",
        output.diagnostics
    );
    assert!(
        output
            .diagnostics
            .iter()
            .any(|d| d.code == "E205" && d.severity == Severity::Error),
        "expected RowKey -> Bool type mismatch E205, got {:#?}",
        output.diagnostics
    );

    // Exported event groups deferred inside `listbox` also infer loop-scoped `item_key` types.
    let forwarded = compile(&app(
        r#"
struct RowItem { id: RowKey; label: String }
action wrong_type(Bool)

component Picker(items: List<RowItem>) {
    listbox {
        export on { change }
        for item in items key item.id {
            row(item_key: item.id) @wire(headless::Listbox::Option) {
                text(item.label)
            }
        }
    }
}

export component Main(items: List<RowItem>) {
    Picker(items: items) {
        on change(key: next) => {
            if let k = next { emit wrong_type(k) }
        }
    }
}
"#,
        "",
    ));
    assert!(forwarded.fretb.is_none());
    assert!(
        forwarded.diagnostics.iter().all(|d| d.code != "E202"),
        "forwarded loop binder must stay in scope: {:#?}",
        forwarded.diagnostics
    );
    assert!(
        forwarded
            .diagnostics
            .iter()
            .any(|d| d.code == "E205" && d.severity == Severity::Error),
        "expected forwarded RowKey -> Bool type mismatch E205, got {:#?}",
        forwarded.diagnostics
    );

    // Duplicate @max_depth binder shadowing a component parameter reports E207.
    let dup = compile(&app(
        r#"
export component Main(rem: String = "") @max_depth(3, remaining as rem) {
    col { text(rem) }
}
"#,
        "",
    ));
    assert!(dup.fretb.is_none());
    assert!(
        dup.diagnostics
            .iter()
            .any(|d| d.code == "E207" && d.severity == Severity::Error),
        "{:#?}",
        dup.diagnostics
    );
}
