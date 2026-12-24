use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};

fn app(source: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    fs.insert_text("app/main.fret", format!("@fret(1)\n{source}"));
    compile_package(&fs, "app", None, &CompileOptions::default())
}

fn expect_error(output: CompileOutput, code: &str) {
    assert!(output.fretb.is_none());
    assert!(
        output.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == code
                && diagnostic.severity == Severity::Error
                && diagnostic.span.is_some()
        }),
        "expected {code}: {:#?}",
        output.diagnostics,
    );
}

#[test]
fn allows_public_discrete_keys_and_preserves_a_records_secret_fields() {
    let output = app(r#"
enum Choice { First, Last }
struct Item { id: u64, label: String, pin: Secret<String> }
export component App(items: List<Item>, choices: List<Choice>, keys: List<RowKey>) {
    let missing: Item? = find_key([], .id, 7)
    col {
        text(find_key(items, .id, 7)?.label ?? "missing")
        text(missing?.label ?? "missing")
        if contains(choices, .Last) { row }
        if contains(keys, 1) { row }
        if contains([], "absent") { row }
    }
}
"#);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
}

#[test]
fn rejects_secret_list_target_and_projected_key() {
    for (params, condition) in [
        ("items: Secret<List<Int>>", "contains(items, 1)"),
        (
            "items: List<Item>, key: Secret<String>",
            "find_key(items, .id, key) != null",
        ),
        (
            "items: List<Item>",
            "find_key(items, .pin, \"secret\") != null",
        ),
        ("items: List<Int>, key: Secret<Int>", "contains(items, key)"),
        ("items: List<Secret<Int>>", "contains(items, 1)"),
    ] {
        expect_error(
            app(&format!(
                "struct Item {{ id: String, pin: Secret<String> }}\nexport component App({params}) {{ if {condition} {{ row }} }}"
            )),
            "E501",
        );
    }
}

#[test]
fn rejects_non_discrete_nullable_and_mismatched_keys() {
    for (params, condition) in [
        ("values: List<Number>", "contains(values, 1.0)"),
        ("values: List<Bool>", "contains(values, true)"),
        ("values: List<Choice>", "contains(values, .First)"),
        ("values: List<Int?>", "contains(values, 1)"),
        ("values: List<Int>, key: Int?", "contains(values, key)"),
        ("values: List<String>", "contains(values, 1)"),
        (
            "values: List<Item>",
            "find_key(values, .missing, 1) != null",
        ),
        ("values: List<Item?>", "find_key(values, .id, 1) != null"),
        ("values: List<Item>", "find_key(values, .id(), 1) != null"),
    ] {
        expect_error(
            app(&format!(
                "struct Item {{ id: Int }}\nenum Choice {{ First, WithValue(Int) }}\nexport component App({params}) {{ if {condition} {{ row }} }}"
            )),
            "E205",
        );
    }
}

#[test]
fn rejects_app_skin_and_mod_override_lookup() {
    expect_error(
        app(
            "skin Card { opacity: contains([1], 1) ? 1.0 : 0.0 }\nexport component App() { row(skin: Card) }",
        ),
        "E610",
    );

    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'patch']\n");
    fs.insert_text("app/fret.toml", "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[exports]\n'.' = 'main.fret'\n");
    fs.insert_text(
        "app/main.fret",
        "@fret(1)\nexport component App() { row as export part card: Skin<Paint> }\n",
    );
    fs.insert_text("patch/fret.toml", "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n");
    fs.insert_text(
        "patch/main.fret",
        "@fret(1)\n@mod override App { part card { opacity: contains([1], 1) ? 1.0 : 0.0 } }\n",
    );
    expect_error(
        compile_package(&fs, "patch", None, &CompileOptions::default()),
        "E610",
    );
}
