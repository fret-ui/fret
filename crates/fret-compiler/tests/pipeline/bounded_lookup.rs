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
fn named_border_records_use_their_declared_fields() {
    for (grant, paint) in [
        ("BoxLayout - border, Paint", true),
        ("BoxLayout, Paint - border", false),
    ] {
        for (field, allowed) in [
            ("width: Length", !paint),
            ("color: Color", paint),
            ("width: Length, color: Color", false),
        ] {
            let source = format!(
                "struct Stroke {{ {field} }}\ncomponent Panel(...root: Props<{grant}>) {{ row(...root) }}\nexport component App(stroke: Stroke) {{ Panel(border: stroke) }}"
            );
            let output = app(&source);
            if allowed {
                assert!(output.fretb.is_some(), "{source}: {:?}", output.diagnostics);
            } else {
                expect_error(output, "E412");
            }
        }
    }
}

#[test]
fn border_exclusions_only_apply_to_authored_fields() {
    for (grant, paint) in [
        ("BoxLayout - border, Paint", true),
        ("BoxLayout, Paint - border", false),
    ] {
        for (value, allowed) in [
            ("{ color: #fff }", paint),
            ("{ style: .dashed }", paint),
            ("{ width: 2px }", !paint),
            ("{ color: #fff, style: .solid }", paint),
            ("{ width: 2px, color: #fff }", false),
            ("flag ? { color: #fff } : { color: #aaa }", paint),
            ("flag ? { width: 2px } : { width: 4px }", !paint),
        ] {
            let source = format!(
                "component Panel(...root: Props<{grant}>) {{ row(...root<{grant}>) }}\nexport component App(flag: Bool) {{ Panel(border: {value}) }}"
            );
            let output = app(&source);
            if allowed {
                assert!(output.fretb.is_some(), "{source}: {:?}", output.diagnostics);
            } else {
                expect_error(output, "E412");
            }
        }
    }
}

#[test]
fn emitted_contract_matches_the_instructions_and_layout_grants() {
    use fret_loader::{
        ABI_FEAT_BOUNDED_LOOKUP_OP, ABI_FEAT_CONTROLLER_WIRE_TABLE, ABI_FEAT_HAS_SLOT_OP,
        ABI_FEAT_HDR_COLOR, ABI_FEAT_SPLIT_LAYOUT_CAPS, ABI_FEAT_STATE_SCOPE_TABLE,
        ABI_FEAT_THEME_PATCH_TABLE, AbiContract, MountProfile, blake3_128_domain,
        verify_fretb_envelope,
    };
    for (source, features) in [
        ("export component App() { row }", 0),
        (
            "export component App() { row(bg: linear_rgba(2.0, 0.2, 0.2, 1.0)) }",
            ABI_FEAT_HDR_COLOR,
        ),
        (
            "export component App() wraps headless::Toggle { row { row @wire(headless::Toggle::Trigger) } }",
            ABI_FEAT_CONTROLLER_WIRE_TABLE,
        ),
        (
            "export component App() { row @state_scope(panel) { col { when scope::panel.hover { opacity: 0.5 } } } }",
            ABI_FEAT_STATE_SCOPE_TABLE,
        ),
        (
            "tokens Ui { fg: Color = #fff } export component App() { row @theme(patch: { $Ui.fg: #aaa }) }",
            ABI_FEAT_THEME_PATCH_TABLE,
        ),
        (
            "export component App() { row as export part face: Skin<Placement> }",
            ABI_FEAT_SPLIT_LAYOUT_CAPS,
        ),
        (
            "export component App() { row as export part face: Skin<BoxLayout> }",
            ABI_FEAT_SPLIT_LAYOUT_CAPS,
        ),
        (
            "export component App() { row as export part face: Skin<Layout> }",
            0,
        ),
        (
            "export component App() { row as export part face: Skin<Paint> }",
            0,
        ),
        (
            "export component App(keys: List<Int>) { col { if contains(keys, 1) { row } } }",
            ABI_FEAT_BOUNDED_LOOKUP_OP,
        ),
        (
            "export component App() { col { if has_slot() { slot } } }",
            ABI_FEAT_HAS_SLOT_OP,
        ),
        (
            "export component App(...root: Props<Layout>) { row(...root<Layout>) }",
            0,
        ),
        (
            "export component App(...root: Props<Placement, BoxLayout>) { col(...root<Placement>) { row(...root<BoxLayout>) } }",
            ABI_FEAT_SPLIT_LAYOUT_CAPS,
        ),
        (
            "export component App(keys: List<Int>) { col { if has_slot() { slot }; if contains(keys, 1) { row } } }",
            ABI_FEAT_HAS_SLOT_OP | ABI_FEAT_BOUNDED_LOOKUP_OP,
        ),
    ] {
        let output = app(source);
        let bytes = output
            .fretb
            .as_deref()
            .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
        let (header, _) = verify_fretb_envelope(
            bytes,
            None,
            &MountProfile::default(),
            blake3_128_domain,
            |_, _| false,
        )
        .unwrap();
        assert_eq!(header.role, fret_loader::BundleRole::App);
        assert_eq!(
            header.abi_contract,
            AbiContract::with_features(features),
            "{source}"
        );
    }
    for (grant, arg) in [
        ("BoxLayout - border, Paint", "border_width: 2px"),
        ("BoxLayout, Paint - border", "border_color: #fff"),
        ("BoxLayout, Paint - border", "border_style: .dashed"),
        ("Placement", "pad: 2px"),
        ("BoxLayout", "w: 2px"),
        ("Placement, BoxLayout", "overflow: .hidden"),
    ] {
        expect_error(
            app(&format!(
                "component Panel(...root: Props<{grant}>) {{ row(...root<{grant}>) }} export component App() {{ Panel({arg}) }}"
            )),
            "E412",
        );
    }
}

#[test]
fn allows_discrete_keys_and_preserves_record_fields() {
    let output = app(r#"
enum Choice { First, Last }
struct Item { id: u64, label: String, pin: String }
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

    expect_error(
        compile_patch(
            "opacity: contains([1], 1) ? 1.0 : 0.0",
            &CompileOptions::default(),
        ),
        "E610",
    );
}

fn compile_patch(property: &str, options: &CompileOptions) -> CompileOutput {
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
        format!("@fret(1)\n@mod override App {{ part card {{ {property} }} }}\n"),
    );
    compile_package(&fs, "patch", None, options)
}

#[test]
fn mod_contract_only_requires_features_used_by_the_patch() {
    use fret_loader::{
        ABI_FEAT_HDR_COLOR, AbiContract, BundleRole, blake3_128_domain, verify_fretb_envelope,
    };
    let mut options = CompileOptions::default();
    options.mount_profile.allow_mod_hdr_headroom = true;
    for (property, features) in [
        ("bg: #fff", 0),
        ("bg: linear_rgba(2.0, 0.2, 0.2, 1.0)", ABI_FEAT_HDR_COLOR),
    ] {
        let output = compile_patch(property, &options);
        let bytes = output
            .fretb
            .unwrap_or_else(|| panic!("{:?}", output.diagnostics));
        let (header, _) = verify_fretb_envelope(
            &bytes,
            None,
            &options.mount_profile,
            blake3_128_domain,
            |_, _| false,
        )
        .unwrap();
        assert_eq!(header.role, BundleRole::Mod);
        assert_eq!(
            header.abi_contract,
            AbiContract::with_features(features),
            "{property}"
        );
    }
}

#[test]
fn table_projection_checks_key_and_value_types() {
    let output = app(r#"
enum Id { A, B }
extern readonly table: KeyedTable<Id, String>?
export component App() { text(lookup(table, .A) ?? "missing") }
"#);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    for (key, code) in [("Int?", "E205"), ("Bool", "E205"), ("Number", "E205")] {
        expect_error(
            app(&format!(
                "extern readonly t: KeyedTable<{key}, String>\nexport component App() {{ row }}"
            )),
            code,
        );
    }
    for (key, code) in [("Int?", "E205"), ("String", "E205")] {
        expect_error(
            app(&format!(
                r#"export component App(t: KeyedTable<Int, String>, k: {key}) {{ text(lookup(t,k) ?? "") }}"#
            )),
            code,
        );
    }
}

#[test]
fn rest_props_do_not_grant_control_bindings() {
    for (arg, code) in [
        ("selected <=> choice", "E205"),
        ("selected: true", "E412"),
        ("checked: true", "E412"),
        ("open: true", "E412"),
        ("label <=> choice", "E205"),
    ] {
        expect_error(
            app(&format!(
                r#"
component Select(label: Bool = false, ...root: Props<Layout, Paint, A11y>) {{ row(...root) }}
export component App() {{
    state choice: Bool = false
    Select({arg})
}}
"#
            )),
            code,
        );
    }
}

#[test]
fn virtual_linear_lookup_warning_is_scoped_to_row_body() {
    let output = app(r#"
extern readonly rows: VirtualAdapter<Int>
export component App(keys: List<Int>) {
    let outside = contains(keys, 1)
    scroll_view(w: 240dp, h: 240dp) {
        for item in @virtual(rows, extent: 24dp, capacity: 16) {
            let found = contains(keys, item)
            row(visible: found || outside)
        }
    }
}
"#);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|d| d.code == "virtual_linear_lookup" && d.severity == Severity::Warning)
            .count(),
        1,
        "{:#?}",
        output.diagnostics
    );
}

#[test]
fn keyed_table_exports_require_a_resolved_readonly_table() {
    for source in [
        "export extern readonly: KeyedTable<Int, String>",
        "struct KeyedTable { id: Int }\nexport extern readonly t: KeyedTable",
        "export extern readonly t: String",
    ] {
        expect_error(
            app(&format!("{source}\nexport component App() {{ row }}")),
            "E109",
        );
    }
    let output = app(
        "type MyTable = KeyedTable<Int, String>\nexport extern readonly t: MyTable\nexport component App() { row }",
    );
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
}

#[test]
fn root_properties_respect_input_and_typography_grants_on_every_spread() {
    for (caps, arg) in [
        ("A11y", "autofocus: true"),
        ("A11y", "focus_mode: .all"),
        ("A11y", "test_id: \"probe\""),
        ("A11y", "focusable: .all"),
        ("Hit", "stop_propagation: true"),
        ("Typography", "typography_boundary: .reset"),
    ] {
        let source = |caps| {
            app(&format!(
                "component Surface(...root: Props<{caps}>) {{ row(...root) }}\nexport component App() {{ Surface({arg}) }}"
            ))
        };
        let valid = source(caps);
        assert!(valid.fretb.is_some(), "{arg}: {:?}", valid.diagnostics);
        expect_error(source("Layout"), "E412");
    }
    for body in [
        "col { frame(...root) }",
        "col(...root<Layout>) { frame(...root<Paint>) }",
    ] {
        for arg in [
            "selected: true",
            "test_id: \"probe\"",
            "unknown_state: true",
        ] {
            expect_error(
                app(&format!(
                    "component Surface(...root: Props<Layout, Paint>) {{ {body} }}\nexport component App() {{ Surface({arg}) }}"
                )),
                "E412",
            );
        }
    }
}

#[test]
fn virtual_linear_lookup_names_and_handler_scope() {
    for name in [
        "virtual_linear_lookup",
        "virtual-linear-lookup",
        "perf/virtual-linear-lookup",
    ] {
        let rule = fret_compiler::find_lint_rule(name).unwrap();
        assert_eq!(rule.name(), "virtual_linear_lookup");
        assert_eq!(rule.group(), fret_compiler::LintGroup::Perf);
    }
    let output = app(r#"
extern readonly rows: VirtualAdapter<Int>
export component App(keys: List<Int>) {
    event picked(Bool)
    scroll_view(w: 240dp, h: 240dp) {
        for item in @virtual(rows, extent: 24dp, capacity: 16) {
            button(visible: contains(keys,item)) { on press => emit self::picked(contains(keys,item)) }
        }
    }
}"#);
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|d| d.code == "virtual_linear_lookup")
            .count(),
        1
    );
}
