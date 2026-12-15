use super::library_api::{ROOT_EXPORT, compare, reflect, reflect_root};
use fret_compiler::{LibrarySymbol, Severity};

const ROW: &str = "@fret(1)\nexport struct Data { count: Int }\nexport struct Other { count: Int }\nexport component Panel(data: Data) { frame }\n";

#[test]
fn aliases_and_uses_form_a_bijection_across_subpaths() {
    let make = |exports: &str, file: &str| {
        reflect(
            &format!("{ROOT_EXPORT}'./panel' = 'src/panel.fret'\n"),
            &[
                (
                    "src/public.fret",
                    &format!("@fret(1)\nexport {{ {exports} }} from \"./{file}\"\n"),
                ),
                (
                    "src/panel.fret",
                    &format!("@fret(1)\nexport {{ Panel }} from \"./{file}\"\n"),
                ),
                (&format!("src/{file}"), ROW),
            ],
        )
    };
    let old = make("Data as ViewData, Other as Alternate", "row.fret");
    for exports in [
        "Data as ViewData, Other as Alternate",
        "Data as ViewData, Other as Alternate, Data as Alias",
    ] {
        assert!(compare(&old, &make(exports, "renamed.fret")).is_empty());
    }
    let split = make("Other as ViewData, Data as Alternate", "row.fret");
    let report = compare(&old, &split);
    assert!(
        report.iter().any(|d| d.code == "library_breaking_signature"
            && d.message.contains("Panel")
            && d.message.contains("ViewData")),
        "{report:?}"
    );
    let merged = make("Data as ViewData, Data as Alternate", "row.fret");
    for (left, right, word) in [(&old, &merged, "merged"), (&merged, &old, "split")] {
        assert!(
            compare(left, right)
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains(word))
        );
    }
}

#[test]
fn recursive_private_nodes_are_visited_once_and_legacy_graphs_are_rejected() {
    // Source recursion is rejected by E216. Model a recursive snapshot edge explicitly.
    let mut api = reflect_root(
        "@fret(1)\nstruct Link { next: Int }\nexport component Panel(link: Link) { frame }\n",
    );
    let (id, LibrarySymbol::Struct { fields, .. }) = api.nominal_types.first_key_value().unwrap()
    else {
        panic!()
    };
    let mut field = fields["next"].clone();
    field.ty = format!("List<{id}>");
    let LibrarySymbol::Struct { fields, .. } = api.nominal_types.values_mut().next().unwrap()
    else {
        panic!()
    };
    fields.insert("next".into(), field);
    assert!(compare(&api, &api).is_empty());
    let mut old = api.clone();
    old.schema_version = 1;
    assert!(
        compare(&old, &api)[0]
            .message
            .contains("library_snapshot_incomplete")
    );
}

#[test]
fn folded_constants_and_expression_only_defaults() {
    let source = "@fret(1)\nconst amount: Int = 7\nexport component Panel(count: Int = amount + 1, other: Int = count) { frame }\n";
    let old = reflect_root(source);
    let new = reflect_root(&source.replace("= 7", "= 9"));
    let report = compare(&old, &new);
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0].code, "library_default_changed");
    let LibrarySymbol::Component { parameters, .. } = &old.exports["."]["Panel"] else {
        panic!()
    };
    assert!(
        parameters["other"]
            .default_fingerprint
            .as_ref()
            .unwrap()
            .ends_with("expression-only")
    );
}

#[test]
fn default_hash_canonicalizes_raw_strings_without_leaking_text() {
    let regular = reflect_root(
        r#"@fret(1)
export component Panel(title: String = "Save") { text(title) }"#,
    );
    let raw = reflect_root(
        r##"@fret(1)
export component Panel(title: String = r#"Save"#) { text(title) }"##,
    );
    assert_eq!(regular, raw);
    assert!(!format!("{regular:?}").contains("Save"));
}
