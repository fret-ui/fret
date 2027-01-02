use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};

fn module(fs: &mut MemoryPackageFs, path: &str, source: &str) {
    let text = format!("@fret(1)\n{source}");
    let parsed = fret_syntax::parse(&text);
    fs.insert_text(path, &text);
    assert!(
        parsed.is_ok()
            || parsed
                .diagnostics()
                .iter()
                .all(|diagnostic| { matches!(diagnostic.spec_code(), Some("E414" | "E505")) }),
        "{path}\n{:#?}",
        parsed.diagnostics()
    );
}

fn app_fs(source: &str, manifest: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        format!("[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n{manifest}"),
    );
    module(&mut fs, "app/src/main.fret", source);
    fs
}

fn app(source: &str) -> CompileOutput {
    compile_package(&app_fs(source, ""), "app", None, &CompileOptions::default())
}

fn contains(output: &CompileOutput, code: &str) {
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == code
                && diagnostic.severity == Severity::Error
                && diagnostic.span.is_some()),
        "missing {code}: {:#?}",
        output.diagnostics
    );
}

fn clean(output: &CompileOutput) {
    assert!(
        output
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity != Severity::Error),
        "{:#?}",
        output.diagnostics
    );
}

fn expects_help(output: &CompileOutput, code: &str, hint: &str) {
    assert!(output.fretb.is_none());
    assert!(
        !output.diagnostics.iter().any(|d| d.code == "E608"),
        "{:#?}",
        output.diagnostics
    );
    assert!(
        output.diagnostics.iter().any(|d| d.code == code
            && d.span.is_some()
            && d.suggestion.as_deref().is_some_and(|s| s.contains(hint))),
        "{:#?}",
        output.diagnostics
    );
}

#[test]
fn qualified_calls_are_resolved_before_encoding() {
    for source in [
        "skin PaintIt { when .hover { bg: brand::solid_selection() } }\nexport component Main() { row(skin: PaintIt) }",
        "export component Main() { row(bg: brand::solid_selection()) }",
        "skin PaintIt { ...brand::Accent }\nexport component Main() { row(skin: PaintIt) }",
    ] {
        expects_help(&app(source), "E202", "as brand");
    }
    let mut fs = app_fs(
        r#"import "./accent.fret" as brand
skin PaintIt { when .hover { bg: brand::solid_selection() } }
export component Main() { row(skin: PaintIt) }"#,
        "",
    );
    module(
        &mut fs,
        "app/src/accent.fret",
        "export fn solid_selection() -> Color = #112233",
    );
    let output = compile_package(&fs, "app", None, &CompileOptions::default());
    clean(&output);
    assert!(output.fretb.is_some());
}

#[test]
fn list_index_is_a_second_pattern() {
    let source = r#"export component Main(items: List<String>) {
        col { for (item, index) in items key item { text(item) } }
    }"#;
    expects_help(
        &app(source),
        "E205",
        "remove the parentheses: for item, index in",
    );
    let output = app(&source.replace("(item, index)", "item, index"));
    clean(&output);
    assert!(output.fretb.is_some());
}

#[test]
fn misplaced_fill_explains_the_allowed_structure() {
    let mut fs = app_fs("", "");
    fs.insert_text(
        "app/src/main.fret",
        r#"@fret(1)
export component Main() { Card { text("body"); fill prefix { row() } } }"#,
    );
    let output = compile_package(&fs, "app", None, &CompileOptions::default());
    expects_help(&output, "E101", "fill { ... }");
}

#[test]
fn match_arms_accept_local_skin_spreads() {
    clean(&app("skin Accent { bg: #000 }
skin Panel(flag: Bool) { match flag { true => { ...Accent }, false => { bg: #fff }, } }
export component Main() { row(skin: Panel(flag: true)) }"));
}

#[test]
fn common_authoring_errors_explain_the_repair() {
    expects_help(
        &app(
            "enum Tone { Plain, Shade(Bool) }\nskin Surface(tone: Tone = .Plain) { bg: #fff }\nexport component Main() { row(skin: Surface) }",
        ),
        "E416",
        "without payloads",
    );
    expects_help(
        &app("export component Main() { let edge: Length = true; row(w: edge) }"),
        "E205",
        "8dp",
    );
    expects_help(
        &app("export component App() { row { col(...root) } }"),
        "E411",
        "sole flow root",
    );
    expects_help(
        &app("component Child() { row }\nexport component App() { Child(w: 120dp) }"),
        "E412",
        "Props",
    );
    expects_help(
        &app(
            "export component Main() { row { if true { row &peer }; row { when &peer.hover { bg: #fff } } } }",
        ),
        "E310",
        "same portal",
    );
    expects_help(
        &app(r#"export component Main(x: String) { text(t("msg", label: x)) }"#),
        "E607",
        "args: { label: x }",
    );
}

#[test]
fn wrapped_components_require_one_root_and_one_declared_spread_at_that_root() {
    for (params, body, code) in [
        ("", "row\n    col", "E411"),
        ("", "if true { row }", "E411"),
        ("", "row(display: .contents) { row; col }", "E411"),
        ("", "Pair()", "E411"),
        ("...root: Props<Layout>", "row", "E_UNUSED_ROOT_SPREAD"),
        ("...root: Props<Layout>", "row(...root, ...root)", "E411"),
        ("...root: Props<Layout>", "row { col(...root) }", "E411"),
        ("", "row(...root)", "E411"),
    ] {
        let output = app(&format!(
            "component Pair() {{ row; col }}\nexport component App({params}) wraps headless::TextInput {{\n    {body}\n}}"
        ));
        contains(&output, code);
        assert!(output.fretb.is_none());
    }
    contains(
        &app("export component App(...root: Props<Layout>) { row }"),
        "E_UNUSED_ROOT_SPREAD",
    );
}

#[test]
fn obsolete_syntax_fails_compilation_with_migration_guidance() {
    for (src, replacement) in [
        ("export component App(inout! x: Bool) { row }", "`inout`"),
        (
            "component Child(inout value: Bool) {row} export component App(inout open: Bool = state(false)) {Child(value := open)}",
            "`<=>`",
        ),
        (
            "context choice: Bool; export component App(inout open: Bool) {provide choice := open; row}",
            "`<=>`",
        ),
    ] {
        let mut fs = app_fs("export component App() { row }", "");
        fs.insert_text("app/src/main.fret", format!("@fret(1)\n{src}"));
        let output = compile_package(&fs, "app", None, &CompileOptions::default());
        assert!(output.fretb.is_none());
        assert!(
            output
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains(replacement)),
            "{src}: {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn required_inout_accepts_only_a_writable_link_and_forbids_a_default() {
    let target = "component Editor(inout value: Int) { row }\n";
    for caller in [
        "Editor(value: 0)",
        "Editor(value <=>? text_value)",
        "Editor()",
        "Editor(value <=> text_value)",
    ] {
        let output = app(&format!(
            "{target}export component App(inout? text_value: Int) {{ {caller} }}\n"
        ));
        contains(&output, "E407");
    }
    contains(
        &app("export component App(inout value: Int = 0) { row }\n"),
        "E414",
    );
    clean(&app(&format!(
        "{target}export component App() {{\nstate store: Int = 0\nEditor(value <=> store using .enter | .blur)\n}}\n"
    )));
}

#[test]
fn required_ports_cannot_be_forwarded_through_maybe_writable_parents() {
    for actual in ["open: false", "", "open <=> flag"] {
        for op in ["<=>?", "<=>"] {
            let source = format!(
                "component Child(inout value: Bool) {{ row }}
component Parent(inout open: Bool = state(false)) {{ Child(value {op} open) }}
export component App() {{ state flag: Bool = true; Parent({actual}) }}"
            );
            let output = app(&source);
            contains(&output, "E407");
            assert!(output.fretb.is_none());
            if actual == "open <=> flag" {
                let controlled = app(&source.replace(" = state(false)", ""));
                if op == "<=>" {
                    clean(&controlled);
                    assert!(controlled.fretb.is_some());
                } else {
                    contains(&controlled, "E407");
                }
            }
        }
    }
}

#[test]
fn forwarding_and_write_intent_stop_at_an_unconditional_place() {
    let prefix = r#"
struct Edit { value: Int }
context editor_value: Int
component Editor(inout value: Int = state(0)) { row }
export component App(inout? upstream: Int) {
    state record: Edit = { value: 0 }
"#;
    for subtree in [
        "Editor(value <=>? upstream ?? record.value ?? 0)",
        "provide editor_value <=>? record.value ?? 0\n    row",
        "row { on press => emit write_intent(upstream ?? record.value ?? upstream, 1) }",
        "let record = 0\n    Editor(value <=> record)",
    ] {
        contains(&app(&format!("{prefix}{subtree}\n}}\n")), "E407");
    }
    clean(&app(&format!(
        "{prefix}Editor(value <=>? upstream ?? record.value)\n}}\n"
    )));
}

#[test]
fn slot_sites_require_exclusive_branches_and_matching_signatures() {
    clean(&app(r#"
component Panel(flag: Bool) {
    if flag { slot label(item: 1) { text("a") } }
    else { slot label(item: 2) { text("b") } }
    row
}
export component App() { Panel(flag: true) { fill label(item: _) { text("filled") } } }
"#));
    for source in [
        "export component App() {\nslot item\nrow { slot item }\n}\n",
        "export component App(flag: Bool) { if flag { slot name(item: 1) } else { slot name(item: false) } }\n",
        "export component App(flag: Bool) { if flag { slot name(anchor: true) } else { slot name } }\n",
    ] {
        contains(&app(source), "E410");
    }
}

#[test]
fn fills_reject_unknown_duplicate_or_mismatched_arguments() {
    let prefix = "component Panel() { row { slot labels(item: 1) } }\n";
    for fill in [
        "fill title { text(\"ignored\") }",
        "fill labels(typo: _) { text(\"ignored\") }",
        "fill labels(_, _) { text(\"ignored\") }",
        "fill labels(item: _) {}; fill labels(item: _) {}",
    ] {
        contains(
            &app(&format!(
                "{prefix}export component App() {{ Panel() {{ {fill} }} }}\n"
            )),
            "E410",
        );
    }
}

#[test]
fn anchored_slots_count_effective_roots_and_distinguish_omission_from_empty() {
    let prefix = "component Pair() { row; row }\ncomponent Panel() { row { slot(anchor: true) { text(\"fallback\") } } }\n";
    for fill in [
        "Panel() {}",
        "Panel() { text(\"one\"); text(\"two\") }",
        "Panel() { Pair() }",
        "Panel() { row(display: .contents) { row; row } }",
        "Panel() { if flag { row } }",
        "Panel() { for id in [1] key id { row } }",
        "Panel() { row @portal(to: &root) }",
    ] {
        contains(
            &app(&format!(
                "{prefix}export component App(flag: Bool) {{ row &root @portal_host(space: .local, clip: .panel, modal: .local) {{ {fill} }} }}\n"
            )),
            "E410",
        );
    }
    contains(
        &app(
            "component Panel() { row { slot(anchor: true) } }\nexport component App() { Panel() }\n",
        ),
        "E410",
    );
    clean(&app(&format!(
        "{prefix}export component App(flag: Bool) {{ row {{\nPanel()\nPanel() {{ if flag {{ row }} else {{ col }} }}\n}} }}\n"
    )));
}

#[test]
fn relay_propagates_exact_cardinality_and_repeated_fill_handle_scope() {
    let relay = r#"
component Repeater() {
    row {
        for item in [1, 2] key item { slot item(anchor: true) }
    }
}
component Relay() { Repeater() { fill item => slot } }
"#;
    contains(
        &app(&format!(
            "{relay}export component App() {{ Relay() {{ row; row }} }}\n"
        )),
        "E410",
    );
    contains(
        &app(&format!(
            "{relay}export component App() {{ row @focus(down: &projected) {{ Relay() {{ row &projected }} }} }}\n"
        )),
        "E_LOOP_SCOPED_HANDLE",
    );
    clean(&app(&format!(
        "{relay}export component App() {{ Relay() {{ row &with_focus @focus(down: &local) {{ row &local }} }} }}\n"
    )));
}

#[test]
fn part_forwarding_inherits_a_capability_set_and_cannot_expand_it() {
    let child = "component Child() { row as export part surface: Skin<Paint, Typography> }\n";
    let inherited = app(&format!(
        "{child}export component App() {{ Child() {{ export part front = surface }} }}\n"
    ));
    clean(&inherited);
    assert_eq!(
        inherited.abi_snapshot.as_ref().and_then(|abi| abi
            .export_parts
            .get(&("App".to_owned(), "front".to_owned()))),
        Some(&0x0A)
    );
    for body in [
        "Child() as export part front = surface: Skin<Paint, Layout>",
        "row as export part front = surface",
        "Child() as export part front = hidden",
        "Child() { override part surface { border: { width: 1dp } } }",
        "Child() { override part surface { when container.w > 1dp { bg: #fff } } }",
    ] {
        contains(
            &app(&format!("{child}export component App() {{ {body} }}\n")),
            "E412",
        );
    }
    clean(&app(&format!(
        "{child}export component App() {{ Child() {{ override part surface {{ border: {{ color: #fff }} }} }} }}\n"
    )));
}

#[test]
fn grouped_parts_inherit_and_narrow_the_callee_capabilities() {
    let child = "component Child() { row { frame as export part trigger: Skin<Paint>; text(\"caption\") as export part caption: Skin<Paint, Typography> } }\n";
    let source = format!(
        "{child}export component App() {{ Child() {{ export part {{ trigger, label = caption: Skin<Paint>, }} }} }}\n"
    );
    let compiled = app(&source);
    clean(&compiled);
    let parts = &compiled.abi_snapshot.unwrap().export_parts;
    for name in ["trigger", "label"] {
        assert_eq!(parts.get(&("App".to_owned(), name.to_owned())), Some(&0x02));
    }
    contains(
        &app(&source.replace("trigger, label", "trigger: Skin<Paint, Motion>, label")),
        "E412",
    );
}

#[test]
fn forwarded_events_require_exact_signatures_across_branches_and_declarations() {
    let source = r#"component Child() {
    event edit(value: String)
    row
}
component Other() {
    event change(value: String)
    row
}
export component App(flag: Bool) {
    event changed(value: String)
    if flag { Child() { export on { changed = edit } } }
    else { Other() { export on { changed = change } } }
}
"#;
    clean(&app(source));
    clean(&app(
        &source.replace("    event changed(value: String)\n", "")
    ));
    for invalid in [
        source.replace("event changed(value: String)", "event changed(value: Int)"),
        source.replace("event changed(value:", "event changed(other:"),
        source.replace("event change(value: String)", "event change(value: Int)"),
        source.replace("changed = edit", "changed = unknown"),
    ] {
        contains(&app(&invalid), "E408");
    }
}

#[test]
fn caller_root_styles_and_slot_parts_require_an_explicit_grant() {
    let ungranted = "component Child() { row }\n";
    for node in [
        "Child(w: 120dp)",
        "Child() as export part surface: Skin<Paint>",
        "Child() { when .hover { bg: #fff } }",
        "Child() @material(.surface)",
    ] {
        contains(
            &app(&format!("{ungranted}export component App() {{ {node} }}\n")),
            "E412",
        );
    }
    contains(
        &app(&format!(
            "{ungranted}component Holder() {{ row {{ slot(part: content) }} }}\nexport component App() {{ Holder() {{ Child() }} }}\n"
        )),
        "E412",
    );
    clean(&app(
        "component Child(...root: Props<Paint>) { row(...root) }\nexport component App() { Child(bg: #fff) }\n",
    ));
    contains(
        &app(
            "component Child(...root: Props<Paint>) { row(...root) }\nexport component App() { Child(w: 120dp) }\n",
        ),
        "E412",
    );
}

#[test]
fn ancestor_skin_overlap_and_export_part_consistency_are_independent() {
    let prefix = "skin Base { part label { color: #fff } }\nskin Derived { ...Base }\n";
    contains(
        &app(&format!(
            "{prefix}export component App() {{ row(skin: Base) {{ row(skin: Derived) {{ text(\"x\") as part label }} }} }}\n"
        )),
        "E416",
    );
    clean(&app(&format!(
        "{prefix}export component App() {{ row(skin: [Base, Derived]) {{ row {{ text(\"x\") as part label }} }} }}\n"
    )));
    contains(
        &app(
            "export component App(flag: Bool) { if flag { row as export part label: Skin<Paint> } else { col as export part label: Skin<Typography> } }\n",
        ),
        "E417",
    );
    clean(&app(
        "export component App(flag: Bool) { if flag { row as export part label: Skin<Paint, Motion> } else { col as export part label: Skin<Motion, Paint> } }\n",
    ));
}

#[test]
fn skin_variant_and_pseudo_state_lut_budgets_are_enforced() {
    let parameters = (0..6)
        .map(|index| format!("flag{index}: Bool = false"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = |parameters: &str, condition: &str| {
        format!("skin Bounded({parameters}) {{ when {condition} {{ opacity: 0.9 }} }}\n")
    };
    let at_limit = app(&source(&parameters, ".hover && .pressed && .invalid"));
    clean(&at_limit);
    assert!(at_limit.fretb.is_some());

    let too_many_variants = app(&source(
        &format!("{parameters}, extra: Bool = false"),
        ".hover",
    ));
    let too_many_states = app(&source(
        &parameters,
        ".hover && .pressed && .invalid && .rtl",
    ));
    assert!(
        too_many_states.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "E416"
                && [
                    "1024",
                    "512 entries",
                    "flag0",
                    "flag5",
                    ".hover",
                    ".pressed",
                    ".invalid",
                    ".rtl",
                ]
                .iter()
                .all(|axis| diagnostic.message.contains(axis))
        }),
        "{:#?}",
        too_many_states.diagnostics
    );
    let too_many_combinations = app(&format!(
        "{}skin Extra(flag: Bool = false) {{}}\nexport component App() {{ row(skin: [Bounded, Extra]) }}\n",
        source(&parameters, ".hover"),
    ));
    for (output, message) in [
        (too_many_variants, "64 variants"),
        (too_many_states, "512 entries"),
        (too_many_combinations, "64 variants"),
    ] {
        contains(&output, "E416");
        assert!(output.fretb.is_none());
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains(message))
        );
    }

    // Shared discrete argument expressions across attached skins deduplicate into one axis,
    // and compile-time literal arguments pin that axis to cardinality 1.
    let shared_args = app(r#"
enum Variant { V0, V1, V2, V3, V4, V5, V6 }
enum Size { S0, S1, S2, S3, S4, S5 }
skin Base(variant: Variant = .V0) { when variant == .V0 { opacity: 0.9 } }
skin Sizing(size: Size = .S0) { when size == .S0 { opacity: 0.8 } }
skin Joined(variant: Variant = .V0) { when variant == .V1 { opacity: 0.7 } }
export component Shared(variant: Variant = .V0, size: Size = .S0) {
    row(skin: [Base(variant), Sizing(size), Joined(variant)])
}
export component Pinned() {
    row(skin: [Base(variant: .V0), Sizing(size: .S0), Joined(variant: .V1)])
}
"#);
    clean(&shared_args);
    assert!(shared_args.fretb.is_some());

    // Distinct unshared discrete arguments still multiply and enforce the 64-variant limit.
    let unshared_args = app(r#"
enum Variant { V0, V1, V2, V3, V4, V5, V6 }
enum Size { S0, S1, S2, S3, S4, S5 }
skin Base(variant: Variant = .V0) { when variant == .V0 { opacity: 0.9 } }
skin Sizing(size: Size = .S0) { when size == .S0 { opacity: 0.8 } }
skin Joined(variant: Variant = .V0) { when variant == .V1 { opacity: 0.7 } }
export component Exceeded(a: Variant = .V0, b: Variant = .V1, size: Size = .S0) {
    row(skin: [Base(a), Sizing(size), Joined(b)])
}
"#);
    contains(&unshared_args, "E416");

    // Distinct `$env.*` fields must NOT collapse into one shared axis.
    let env_distinct = app(r#"
skin FiveFlags(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false) {
    when a { opacity: 0.9 }
}
skin FlagA(v: Bool = false) { when v { opacity: 0.8 } }
skin FlagB(v: Bool = false) { when v { opacity: 0.7 } }
export component EnvDistinct(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false) {
    row(skin: [FiveFlags(a, b, c, d, e), FlagA($env.high_contrast), FlagB($env.reduced_motion)])
}
"#);
    contains(&env_distinct, "E416");

    // Parameterless pseudo-state DotMembers (`.hover`, `.pressed`) on Bool skin params
    // are dynamic axes (not cardinality-1 literals), while repeated `.hover` deduplicates.
    let pseudo_distinct = app(r#"
skin FiveFlags(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false) {
    when a { opacity: 0.9 }
}
skin FlagA(v: Bool = false) { when v { opacity: 0.8 } }
skin FlagB(v: Bool = false) { when v { opacity: 0.7 } }
export component PseudoDistinct(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false) {
    row(skin: [FiveFlags(a, b, c, d, e), FlagA(.hover), FlagB(.pressed)])
}
"#);
    contains(&pseudo_distinct, "E416");

    let pseudo_shared = app(r#"
skin FiveFlags(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false) {
    when a { opacity: 0.9 }
}
skin FlagA(v: Bool = false) { when v { opacity: 0.8 } }
skin FlagB(v: Bool = false) { when v { opacity: 0.7 } }
export component PseudoShared(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false) {
    row(skin: [FiveFlags(a, b, c, d, e), FlagA(.hover), FlagB(.hover)])
}
"#);
    clean(&pseudo_shared);

    // Module `const`, qualified enum variants, and shared field projections work soundly,
    // and empty structs cannot zero-collapse E416.
    let const_and_field = app(r#"
enum Variant { V0, V1, V2, V3, V4, V5, V6 }
struct Cfg { variant: Variant }
const fixed_flag: Bool = true
skin SixFlags(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false, f: Bool = false) {
    when a { opacity: 0.9 }
}
skin OneBool(v: Bool = false) { when v { opacity: 0.8 } }
skin OneVar(v: Variant = .V0) { when v == .V0 { opacity: 0.7 } }
skin OneVar2(v: Variant = .V0) { when v == .V1 { opacity: 0.6 } }
export component Valid(
    a: Bool = false, b: Bool = false, c: Bool = false,
    d: Bool = false, e: Bool = false, f: Bool = false,
    cfg: Cfg,
) {
    row(skin: [SixFlags(a, b, c, d, e, f), OneBool(fixed_flag), OneVar(Variant::V0)])
    col(skin: [OneVar(cfg.variant), OneVar2(cfg.variant)])
}
"#);
    clean(&const_and_field);

    let uppercase_const =
        fret_syntax::parse("@fret(1)\nconst FIXED: Bool = true\nexport component App() { row }\n");
    assert!(
        uppercase_const
            .diagnostics()
            .iter()
            .any(|d| d.message().contains("snake_case")),
        "{:#?}",
        uppercase_const.diagnostics()
    );

    let empty_struct_cannot_bypass = app(r#"
struct Empty {}
skin FiveFlags(a: Bool = false, b: Bool = false, c: Bool = false, d: Bool = false, e: Bool = false) {
    when a { opacity: 0.9 }
}
skin TwoFlags(x: Bool = false, y: Bool = false) { when x { opacity: 0.8 } }
skin WithEmpty(empty: Empty) { opacity: 0.7 }
export component App(
    a: Bool = false, b: Bool = false, c: Bool = false,
    d: Bool = false, e: Bool = false, x: Bool = false, y: Bool = false,
    empty: Empty,
) {
    row(skin: [FiveFlags(a, b, c, d, e), TwoFlags(x, y), WithEmpty(empty)])
}
"#);
    contains(&empty_struct_cannot_bypass, "E416");
}

#[test]
fn skin_arguments_validate_presence_type_and_discrete_source() {
    let declarations = r#"
enum Tone { Calm, Loud }
skin Base(tone: Tone, selected: Bool = false) { when selected { opacity: 0.8 } }
"#;
    let derived = app(&format!(
        "{declarations}skin Derived(tone: Tone = .Calm) {{ ...Base(selected: true, tone: tone) }}\nexport component App() {{ row(skin: Derived()) }}"
    ));
    clean(&derived);
    assert!(derived.fretb.is_some());
    contains(
        &app("skin Base {} export component App(flag: Bool) { row(skin: [Base, flag]) }"),
        "E416",
    );
    for argument in [
        "Base",
        "Base(typo: .Calm)",
        "Base(tone: .Calm, tone: .Loud)",
        "42u64",
    ] {
        let output = app(&format!(
            "{declarations}export component App() {{ row(skin: {argument}) }}"
        ));
        contains(&output, "E416");
    }
    contains(
        &app(&format!(
            "{declarations}tokens Palette as palette {{ tone: Tone = .Calm }}\nskin Derived {{ ...Base(tone: $palette.tone) }}"
        )),
        "E416",
    );
}

fn patch(host: &str, source: &str) -> CompileOutput {
    let mut fs = app_fs(host, "[exports]\n'.' = 'src/main.fret'\n");
    fs.insert_text("fret.toml", "[workspace]\nmembers = ['app', 'patch']\n");
    fs.insert_text("patch/fret.toml", "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'app'\ntarget_version = '>=1.0, <2.0'\n");
    module(&mut fs, "patch/src/main.fret", source);
    compile_package(&fs, "patch", None, &CompileOptions::default())
}

const HOST: &str = "export component Host() { row as export part card: Skin<Paint, Motion> { row as part private } }\n";

#[test]
fn mod_override_buckets_preserve_boolean_guard_semantics() {
    use fret_compiler::blake3_128_domain;
    use fret_loader::{
        MountProfile, SafeBytes, SectionKind, verify_flat_expr_dag_directory, verify_fretb_envelope,
    };

    let output = patch(
        HOST,
        r##"
@mod override Host {
    part card {
        when .hover && !(.disabled) { opacity: 0.9 }
        when .hover || .invalid { bg: #fff }
    }
}
"##,
    );
    clean(&output);
    let bytes = output.fretb.as_deref().unwrap();
    let (header, directory) = verify_fretb_envelope(
        bytes,
        None,
        &MountProfile::default(),
        blake3_128_domain,
        |_, _| false,
    )
    .unwrap();
    let section = |kind| {
        directory
            .iter()
            .flatten()
            .find(|s| s.kind == kind)
            .unwrap()
            .slice(bytes)
            .unwrap()
    };
    let (dag_count, _) =
        verify_flat_expr_dag_directory(section(SectionKind::FlatExprDag), header.role).unwrap();
    let overrides = SafeBytes::new(section(SectionKind::ModOverrides));
    assert_eq!(overrides.u32_le(0), Some(1));
    assert_eq!(overrides.u32_le(36), Some(2));
    assert_eq!(
        (overrides.u16_le(48), overrides.u16_le(50)),
        (Some(1), Some(1 << 4))
    );
    assert_eq!(
        (overrides.u16_le(56), overrides.u16_le(58)),
        (Some(0), Some(0))
    );
    let guards = [overrides.u32_le(52).unwrap(), overrides.u32_le(60).unwrap()];
    assert_ne!(guards[0], guards[1]);
    assert!(guards.iter().all(|&dag| (dag as usize) < dag_count));

    for source in [
        "tokens Flags as flags { active: Bool = true }\n@mod override Host { part card { when $flags.active { opacity: 0.9 } } }",
        "@mod override Host { part card { opacity: 0.9 } }\n@mod override Host { part card { opacity: 0.8 } }",
    ] {
        contains(&patch(HOST, source), "E412");
    }
}

#[test]
fn mod_checks_resolved_app_parts_and_required_capability_bits() {
    clean(&patch(
        HOST,
        "@mod override Host { part card { border: { color: #fff } } }\n",
    ));
    contains(
        &patch(HOST, "@mod override Host { part private { bg: #fff } }\n"),
        "E412",
    );
    contains(
        &patch(HOST, "@mod override Host { part card { color: #fff } }\n"),
        "E412",
    );
    contains(
        &patch(
            HOST,
            "@mod override Host { part card { border: { width: 2dp } } }\n",
        ),
        "E412",
    );
}

#[test]
fn skins_and_mods_reject_forbidden_directives_and_keyframe_emit() {
    contains(
        &app("skin Invalid { @focus(request: 1) }\nexport component App() { row }\n"),
        "E505",
    );
    contains(
        &app(r#"
action tick()
keyframes flash { from { emit tick() } }
skin Invalid { @animation(frames: flash, duration: 10ms, track: "flash") }
export component App() { row }
"#),
        "E504",
    );
    contains(
        &patch(
            HOST,
            "keyframes flash { from { emit write_intent(unbound, 1) } }\n",
        ),
        "E504",
    );
    contains(
        &patch(
            HOST,
            "@mod override Host { part card { @focus(request: 1) } }\n",
        ),
        "E505",
    );
}

#[test]
fn mod_motion_uses_loader_limits_and_counts_distinct_concurrent_tracks() {
    let prefix =
        "const half_second: Duration = 0.25s * 2\nkeyframes flash { to { opacity: 1.0 } }\n";
    let animation = |args: &str| {
        format!(
            "{prefix}@mod override Host {{ part card {{ @animation(frames: flash, track: \"entry\", {args}) }} }}\n"
        )
    };
    clean(&patch(
        HOST,
        &animation("duration: half_second, phase: .exit"),
    ));
    clean(&patch(HOST, &animation("duration: 0ms, iterations: 1")));
    for args in [
        "duration: half_second, delay: 1ms, phase: .exit",
        "duration: 1001ms, iterations: 2",
        "duration: 0ms, iterations: 2",
        "duration: 1ms, iterations: 17",
        "duration: 1ms, iterations: .infinite",
        "duration: 1ms, reduced_motion: .keep",
        "duration: 1ms, delay: -1ms",
    ] {
        contains(&patch(HOST, &animation(args)), "E613");
    }
    let tracks = (0..5)
        .map(|track| format!("@animation(frames: flash, duration: 50ms, track: \"{track}\")\n"))
        .collect::<Vec<_>>();
    let all = tracks.concat();
    contains(
        &patch(
            HOST,
            &format!("{prefix}@mod override Host {{ part card {{\n{all}}} }}\n"),
        ),
        "E613",
    );
    let exclusive = format!(
        "when .hover {{\n{}}}\nwhen !.hover {{\n{}}}\n",
        tracks[..3].concat(),
        tracks[3..].concat()
    );
    clean(&patch(
        HOST,
        &format!("{prefix}@mod override Host {{ part card {{\n{exclusive}}} }}\n"),
    ));
    let a = tracks[..3].concat();
    let b = tracks[3..].concat();
    let guarded = |body: &str| {
        patch(
            HOST,
            &format!("{prefix}@mod override Host {{ part card {{ {body} }} }}"),
        )
    };
    clean(&guarded(&format!(
        "when .hover {{{a}}} when .disabled {{{b}}}"
    )));
    clean(&patch(
        HOST,
        &format!(
            "{prefix}skin Motion {{let off:Bool=false; let enabled:Bool=!off; when .hover == enabled {{{a}}} when .disabled {{{b}}}}} @mod override Host {{part card {{...Motion}}}}"
        ),
    ));
    clean(&guarded(&format!(
        "match true {{true=>{{{a}}},false=>{{{b}}}}}"
    )));
    contains(
        &guarded(&format!(
            "when .checked || .hover {{{a}}} when .disabled {{{b}}}"
        )),
        "E613",
    );
    contains(
        &guarded(&format!("match true {{true=>{{{all}}},false=>{{{b}}}}}")),
        "E613",
    );
}

#[test]
fn grid_track_list_hints_stay_scoped_to_grid_and_style_rules() {
    clean(&app(r#"enum Density { Compact, Regular, Wide }

struct TableMeta {
    id: Int
}

component GridFrame(...root: Props<Layout>) {
    grid(...root) {
        slot
    }
}

component OuterGrid(...root: Props<Layout>) {
    GridFrame(...root) {
        slot
    }
}

component CountsDisplay(cols: List<Int>) {
    text(f"{len(cols)}")
}

export component ScopedGridHints(
    wide: Bool = true,
    compact: Bool = false,
    density: Density = .Regular,
    meta: TableMeta,
    adapter: VirtualAdapter<Int>,
) {
    let edited = ({ ...meta, cols: [1, 2], rows: [3, 4] })
    col(w: 320dp, h: 240dp) {
        CountsDisplay(cols: [1, 2, 3])
        OuterGrid(cols: [120dp, 1fr], rows: ([40dp, .fit])) {
            text(f"{len(edited.cols)}")
        }
        grid(cols: compact ? [80dp, 1fr] : wide ? [140dp, 1fr] : [1fr]) {
            when wide {
                cols: [100dp, 1fr]
            }
            text("nested ternary")
        }
        grid(cols: match density {
            .Compact => [80dp, 1fr],
            .Regular => [120dp, 1fr],
            .Wide => [160dp, 1fr],
        }) {
            text("match arms")
        }
        scroll_view(w: 200dp, h: 120dp, axis: .both) {
            for cell, (r, c) in @virtual(adapter, row_extent: 24dp, col_extent: 48dp, rows: 8, cols: 4) {
                text(f"{cell.value}:{r}:{c}:{cell.row_key}:{cell.col_key}:{cell.region}:{cell.row_index}:{cell.col_index}")
            }
        }
    }
}
"#));

    let bad_virtual_cell_field = app(r#"struct Choice { label: String }
extern readonly cells: VirtualAdapter<Choice>
export component BadVirtualCellField() {
    scroll_view(w: 200dp, h: 120dp, axis: .both) {
        for cell, (r, c) in @virtual(cells, row_extent: 24dp, col_extent: 48dp, rows: 4, cols: 4) {
            text(cell.label)
        }
    }
}
"#);
    assert!(
        !bad_virtual_cell_field.diagnostics.is_empty()
            && !bad_virtual_cell_field
                .diagnostics
                .iter()
                .any(|d| d.code == "E608"),
        "invalid 2D virtual cell field must fail in Sema rather than emitting E608: {:?}",
        bad_virtual_cell_field.diagnostics
    );
    clean(&app(r#"struct Choice { label: String }
extern readonly cells: VirtualAdapter<Choice>
export component GoodVirtualCellPayload() {
    scroll_view(w: 200dp, h: 120dp, axis: .both) {
        for cell, (r, c) in @virtual(cells, row_extent: 24dp, col_extent: 48dp, rows: 4, cols: 4) {
            text(f"{cell.value.label}:{cell.row_index}:{cell.col_index}:{r}:{c}")
        }
    }
}
"#));

    contains(
        &app(r#"export component BadGrid(counts: List<Int>) {
    grid(cols: counts) {
        text("bad")
    }
}
"#),
        "E205",
    );

    contains(
        &app(r#"export component BadGridRecord() {
    grid(cols: { a: 1 }) {
        text("bad")
    }
}
"#),
        "E205",
    );

    contains(
        &app(
            r#"export component BadVirtual(adapter: VirtualAdapter<Int>) {
    scroll_view(w: 200dp, h: 120dp, axis: .both) {
        for cell, _idx in @virtual(adapter, row_extent: 24dp, col_extent: 48dp, rows: []) {
            text(f"{cell}")
        }
    }
}
"#,
        ),
        "E205",
    );

    contains(
        &app(
            r#"export component BadVirtualRecord(adapter: VirtualAdapter<Int>) {
    scroll_view(w: 200dp, h: 120dp, axis: .both) {
        for cell, _idx in @virtual(adapter, row_extent: 24dp, col_extent: 48dp, rows: { a: 1 }) {
            text(f"{cell}")
        }
    }
}
"#,
        ),
        "E205",
    );
}

#[test]
fn virtual_extents_accept_dynamic_lengths_and_reject_invalid_constants() {
    for options in [
        "extent: step",
        "row_extent: step, col_extent: 40dp",
        "row_extent: 20dp, col_extent: step",
    ] {
        let axis = if options.starts_with("extent") {
            "y"
        } else {
            "both"
        };
        let source = format!(
            r#"export component App(adapter: VirtualAdapter<Int>, step: Length = 20dp) {{
    scroll_view(w: 120dp, h: 80dp, axis: .{axis}) {{
        for item in @virtual(adapter, {options}) {{
            frame(w: 16dp, h: 16dp)
        }}
    }}
}}"#
        );
        clean(&app(&source));
        clean(&app(&source.replace("extent: step", "extent: 8dp + 12dp")));
        for invalid in ["0dp", "-1dp", "50%"] {
            let invalid = source.replace("extent: step", &format!("extent: {invalid}"));
            contains(&app(&invalid), "E205");
        }
    }

    let source = r#"export component App(adapter: VirtualAdapter<Int>, rows: Int = 30) {
    scroll_view(w: 120dp, h: 80dp, axis: .y) {
        for item in @virtual(adapter, extent: max(1, rows) * 1px) {
            frame(w: 16dp, h: 16dp)
        }
    }
}"#;
    clean(&app(source));
    clean(&app(&source.replace("max(1, rows) * 1px", "rows * 1px")));
    contains(
        &app(&source.replace("max(1, rows) * 1px", "max(1, rows) * pct(1.0)")),
        "E205",
    );
}

#[test]
fn conditional_virtual_window_accepts_a_mixed_unit_max_extent() {
    let output = app(r#"
struct Inventory { result_extent: Length = 80dp }
extern readonly asset_picker_rows: VirtualAdapter<Int>

export component PreviewInspector() {
    state inventory: Inventory = {}
    scroll_view(w: 120dp, h: 80dp, axis: .y) {
        stack(w: .fill, h: inventory.result_extent) {
            for mesh in @virtual(asset_picker_rows, extent: max(24dp, 1.4rem + 6dp), capacity: 8, overscan: 1, when: inventory.result_extent > 0dp) {
                text(f"{mesh}")
            }
        }
    }
}
"#);
    clean(&output);
    assert!(output.fretb.is_some());
}

#[test]
fn module_computed_cannot_read_a_scoped_theme_token() {
    let output = app(r#"
tokens StudioDensityTokens { density { row: Length = 1.5rem } }
computed row_extent: Length = max(24dp, $StudioDensityTokens.density.row + 6dp)

export component App() { frame(h: row_extent) }
"#);
    contains(&output, "E413");
    assert!(output.diagnostics.iter().all(|d| d.code != "E608"));
}

#[test]
fn struct_literal_fields_do_not_trigger_style_property_validators() {
    clean(&app(r#"struct SwatchSpec {
    color: Color,
    display: Color,
    role: String,
    cursor: String,
}

export component App() {
    let swatch: SwatchSpec = {
        color: #80ACDE,
        display: #80ACDE,
        role: "accent",
        cursor: "pointer",
    }
    text(f"{swatch.role}:{swatch.cursor}", color: swatch.display)
}
"#));
}

fn portal_source(declarations: &str, content: &str) -> String {
    format!(
        r#"{declarations}
export component Main() {{
    stack &host(w: 800dp, h: 600dp) @container(axis: .size)
        @portal_host(space: .local, clip: .panel, modal: .local) {{
        col @portal(to: &host) {{ {content} }}
    }}
}}"#
    )
}

fn assert_container_crossing(output: &CompileOutput, source: &str, site: &str) {
    assert!(output.fretb.is_none());
    let errors: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let error = errors[0];
    assert_eq!(error.code, "E306", "{error:#?}");
    assert!(error.message.contains("@portal") && error.message.contains("container."));
    let (start, end) = error.span.unwrap();
    assert_eq!(
        format!("@fret(1)\n{source}")[start as usize..end as usize].trim(),
        site
    );
}

const RESPONSIVE: &str =
    "component Responsive() { row { when container.w < 600dp { display: .none } } }";

#[test]
fn portal_container_query_is_spanned_in_library_and_app() {
    let source = portal_source("", "row { when container.w < 600dp { display: .none } }");
    assert_container_crossing(&app(&source), &source, "container.w");
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", super::library_api::ROOT_EXPORT);
    module(&mut fs, "src/public.fret", &source);
    let library = compile_package(&fs, "", None, &CompileOptions::default());
    assert_container_crossing(&library, &source, "container.w");
}

#[test]
fn portal_checks_ambient_queries_at_the_call_site() {
    let source = portal_source(RESPONSIVE, "Responsive()");
    assert_container_crossing(&app(&source), &source, "Responsive()");
    let source = portal_source(
        &format!("{RESPONSIVE}\ncomponent Wrapper() {{ Responsive() }}"),
        "Wrapper()",
    );
    assert_container_crossing(&app(&source), &source, "Wrapper()");
}

#[test]
fn portal_slots_preserve_geometry_through_renamed_relays() {
    let wrappers = "component Relay() { Sheet() { fill body => slot content } }
                    component Wrapper() { Relay() { fill content => slot panel } }";
    for (callee, slot) in [("Sheet", "body"), ("Wrapper", "panel")] {
        let build = |host: &str, fill: &str| {
            let sheet = portal_source("", host).replace("export component Main", "component Sheet");
            format!(
                "{RESPONSIVE}\n{sheet}\n{wrappers}\nexport component Main() {{ {callee}() {{ fill {slot} {{ {fill} }} }} }}"
            )
        };
        for (fill, site) in [
            (
                "row { when container.w < 600dp { display: .none } }",
                "container.w",
            ),
            ("Responsive()", "Responsive()"),
        ] {
            let source = build("slot body", fill);
            assert_container_crossing(&app(&source), &source, site);
            for local in [
                build(
                    "col(w: 400dp) @container(axis: .inline) { slot body }",
                    fill,
                ),
                build(
                    "slot body",
                    &format!("col(w: 400dp) @container(axis: .inline) {{ {fill} }}"),
                ),
            ] {
                let output = app(&local);
                clean(&output);
                assert!(output.fretb.is_some());
            }
        }
    }
}

#[test]
fn portal_local_containers_bind_only_their_own_axes() {
    let content = "col(w: 400dp) @container(axis: .inline) {
        when container.w < 600dp { gap: 4dp }
        Responsive()
    }";
    for valid in [
        portal_source(RESPONSIVE, content),
        portal_source(RESPONSIVE, "Responsive()").replace(
            "col @portal",
            "col(w: 400dp) @container(axis: .inline) @portal",
        ),
        portal_source(
            &format!("{RESPONSIVE}\ncomponent Local() {{ {content} }}"),
            "Local()",
        ),
    ] {
        let output = app(&valid);
        clean(&output);
        assert!(output.fretb.is_some());
    }
    let wrong_axis = portal_source(RESPONSIVE, &content.replace("container.w", "container.h"));
    assert_container_crossing(&app(&wrong_axis), &wrong_axis, "container.h");
}

#[test]
fn portal_container_summary_digest_tracks_ambient_axes_and_slot_hosts() {
    use fret_compiler::query::{FileId, Manifest, PackageId, PackageSpec, QueryDb};

    let file = FileId::new(1);
    let package = PackageId::new(1);
    let mut db = QueryDb::new(128);
    db.set_manifest(file, Manifest::new(package, Default::default()));
    let mut spec = PackageSpec::default();
    spec.exports.insert(".".into(), file);
    spec.files.insert(file, "main.fret".into());
    db.set_package(package, spec);
    let mut digest = |body: &str| {
        db.set_source(
            file,
            format!("@fret(1)\nexport component Panel() {{ {body} }}").into(),
        );
        let library = db.compiled_library(package).unwrap();
        assert!(!library.has_errors(), "{:?}", library.diagnostics);
        let owner = library.entry(".", "Panel").unwrap().owner();
        db.component_summary(owner).unwrap().digest
    };
    assert_ne!(
        digest("row { when container.w < 400dp { gap: 2dp } }"),
        digest("row { when container.h < 400dp { gap: 2dp } }"),
    );
    assert_ne!(
        digest("row(w: 400dp, h: 400dp) @container(axis: .inline) { slot body }"),
        digest("row(w: 400dp, h: 400dp) @container(axis: .block) { slot body }"),
    );
}

#[test]
fn portal_targets_are_checked_even_when_their_branches_are_absent() {
    for body in [
        "frame &target; frame @anchor_to(&target)",
        "frame @portal(to: &missing)",
        "if active { frame &target } frame @portal(to: &target)",
        "if active { stack &target @portal_host(space: .local, clip: .panel, modal: .local) @portal(to: &target) }",
    ] {
        let output = app(&format!(
            "export component Main(active: Bool = false) {{ {body} }}"
        ));
        contains(&output, "E310");
    }
    clean(&app(r#"
export component Main(active: Bool = false) {
    if active { stack &target @portal_host(space: .local, clip: .panel, modal: .local) }
    frame @portal(to: &target)
}
"#));
}

#[test]
fn portal_targets_reject_plain_component_roots() {
    for target in ["Plain", "Wrapper"] {
        let output = app(&format!(
            r#"
component Plain() {{ stack }}
component Wrapper() {{ Plain() }}
export component Main() {{
    {target} &panel()
    frame @portal(to: &panel)
}}
"#
        ));
        contains(&output, "E310");
        assert!(output.fretb.is_none(), "{target}");
    }
}

#[test]
fn portal_targets_accept_wrapped_hosts_across_modules_and_branches() {
    let mut fs = app_fs(
        r#"
import { Wrapper as WrappedHost } from "./hosts.fret"
component Host() { stack }
export component Main(active: Bool = false) {
    WrappedHost &mounted()
    if active { WrappedHost &parked() }
    frame @portal(to: &mounted)
    frame @portal(to: &parked)
}
"#,
        "",
    );
    module(
        &mut fs,
        "app/src/hosts.fret",
        r#"
component Host() {
    stack &surface {
        @portal_host(space: .local, clip: .panel, modal: .local)
    }
}
export component Wrapper() { Host() }
"#,
    );
    let output = compile_package(&fs, "app", None, &CompileOptions::default());
    clean(&output);
    assert!(output.fretb.is_some());
}

#[test]
fn portal_targets_accept_host_directives_on_forwarding_calls() {
    clean(&app(r#"
component Plain() { stack }
component Wrapper() {
    Plain &surface() @portal_host(space: .local, clip: .panel, modal: .local)
}
export component Main(active: Bool = false) {
    if active {
        Plain &direct() @portal_host(space: .local, clip: .panel, modal: .local)
        Wrapper &forwarded()
    }
    frame @portal(to: &direct)
    frame @portal(to: &forwarded)
}
"#));
}

#[test]
fn portal_targets_defer_ambiguous_roots_and_slot_handles() {
    clean(&app(r#"
component Plain() { stack }
component Conditional(active: Bool) {
    if active { stack &surface @portal_host(space: .local, clip: .panel, modal: .local) }
    else { Plain() }
}
export component Main(active: Bool = false) {
    Conditional &branch(active: !active)
    if active { Plain &projected() }
    else {
        col {
            slot panel(handle: &projected) {
                stack &surface @portal_host(space: .local, clip: .panel, modal: .local)
            }
        }
    }
    frame @portal(to: &branch)
    frame @portal(to: &projected)
}
"#));
}

#[test]
fn forward_referenced_global_state_resolves_across_component_declarations() {
    let output = app(r#"
export component App() {
    col {
        text(f"count: {global_count}")
        frame {
            on click => { set global_count = global_count + 1 }
        }
    }
}

state global_count: Int = 3
"#);
    clean(&output);
    assert!(output.fretb.is_some());
}

#[test]
fn capability_failure_points_to_the_grant_in_the_imported_component() {
    let mut fs = app_fs(
        r#"import { Child } from "./child.fret"
export component App() { Child() { override part face { w: 10dp } } }"#,
        "",
    );
    let child = "export component Child() { frame as export part face: Skin<Paint, Typography> }";
    module(&mut fs, "app/src/child.fret", child);
    let out = compile_package(&fs, "app", None, &CompileOptions::default());
    let error = out.diagnostics.iter().find(|d| d.code == "E412").unwrap();
    for text in ["face", "`w`", "Placement", "Paint", "Typography"] {
        assert!(error.message.contains(text), "{error:?}");
    }
    assert!(!error.message.contains("0x"));
    let [grant] = error.related_spans.as_slice() else {
        panic!("{error:?}")
    };
    assert_eq!(grant.path, "app/src/child.fret");
    assert!(grant.message.contains("export part"));
    assert_eq!(
        &format!("@fret(1)\n{child}")[grant.span.0 as usize..grant.span.1 as usize],
        "as export part face: Skin<Paint, Typography>"
    );
}

#[test]
fn partial_positional_fill_shows_the_signature_and_a_named_fix() {
    // Ambiguous single positional binder on a 2-field slot must not guess a concrete field mapping.
    let output = app(
        r#"component Panel() { row { slot header(title: "Hello", count: 1) } }
export component App() { Panel() { fill header(x) { text(x) } } }"#,
    );
    assert!(
        output.diagnostics.iter().any(|d| d.code == "E410"
            && d.message.contains("slot header(title: String, count: Int)")
            && d.message.contains("Available fields: title, count")
            && !d.message.contains("(title: x)")),
        "{:?}",
        output.diagnostics
    );

    // Unambiguous mappings (matching field name or sole remaining field) emit concrete rewrites,
    // and E410 signatures resolve nominal / derived expression field types.
    let resolved = app(r#"struct Meta { label: String }
component Card(meta: Meta) {
    let derived = meta.label
    row { slot header(meta: meta, label: derived) }
}
component Single() { row { slot badge(title: "Hi") } }
export component App(m: Meta) {
    col {
        Card(meta: m) { fill header(label) { text(label) } }
        Card(meta: m) { fill header(meta: item, lbl: text_val) { text(text_val) } }
        Single() { fill badge(wrong: v) { text(v) } }
    }
}"#);
    let e410s: Vec<_> = resolved
        .diagnostics
        .iter()
        .filter(|d| d.code == "E410")
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        e410s.iter().any(
            |m| m.contains("slot header(meta: app::Meta, label: String)")
                && m.contains("Try named binders: (label: label)")
        ),
        "{e410s:?}"
    );
    assert!(
        e410s.iter().any(
            |m| m.contains("slot header(meta: app::Meta, label: String)")
                && m.contains("Try named binders: (meta: item, label: text_val)")
        ),
        "{e410s:?}"
    );
    assert!(
        e410s.iter().any(|m| m.contains("slot badge(title: String)")
            && m.contains("Try named binders: (title: v)")),
        "{e410s:?}"
    );
}

fn usage(source: &str, level: &str) -> CompileOutput {
    let mut manifest = String::from("[lints]\n");
    for name in [
        "unused_extern",
        "dead_action",
        "unused_import",
        "dead_skin",
        "dead_component",
        "shadowed_slot_fill",
    ] {
        manifest.push_str(&format!("{name} = '{level}'\n"));
    }
    let mut fs = app_fs(source, &manifest);
    module(
        &mut fs,
        "app/src/lib.fret",
        r#"export type Label = String
export tokens Palette { ink: Color = #fff }
export enum Tone { Light, Dark }
export skin Base { pad: 2dp }
export component Child() { frame }"#,
    );
    compile_package(&fs, "app", None, &CompileOptions::default())
}

#[test]
fn usage_lints_have_exact_locations_and_respect_individual_levels() {
    let source = r#"import { Label as Unused } from "./lib.fret"
import "./lib.fret" as unused_ns
extern readonly missing: String = "host.missing"
action forgotten() = "host.forgotten"
skin UnusedSkin { pad: 8dp }
component Dormant() { frame }
component Panel() { row { slot face { slot content {} } } }
export component Main() { Panel() { fill face { row }; fill content { frame } } }"#;
    let full = format!("@fret(1)\n{source}");
    for (level, severity) in [("warn", Severity::Warning), ("deny", Severity::Error)] {
        let out = usage(source, level);
        for (code, expected) in [
            ("unused_extern", "missing"),
            ("dead_action", "forgotten"),
            ("unused_import", "Unused"),
            ("unused_import", "unused_ns"),
            ("dead_skin", "UnusedSkin"),
            ("dead_component", "Dormant"),
            ("shadowed_slot_fill", "fill content { frame }"),
        ] {
            assert!(
                out.diagnostics.iter().any(|d| d.code == code
                    && d.severity == severity
                    && d.message
                        .contains(expected.split_whitespace().nth(1).unwrap_or(expected))
                    && d.span
                        .is_some_and(|(a, b)| &full[a as usize..b as usize] == expected)),
                "{code}: {:?}",
                out.diagnostics
            );
        }
    }
    let allowed = usage(source, "allow");
    assert!(allowed.diagnostics.is_empty(), "{:?}", allowed.diagnostics);
}

#[test]
fn linked_usage_includes_types_tokens_spreads_exports_writes_and_shortcuts() {
    let output = usage(
        r#"import { Label, Palette as Colors, Base, Tone } from "./lib.fret"
import "./lib.fret" as lib
export { Child as PublicChild } from "./lib.fret"
export(package) extern readonly shared: String
export(package) action public_action()
extern value: String
action save()
keymap { @shortcut("F2", save) }
skin Local { ...Base }
component Content() { lib::Child() }
export component Main(label: Label, tone: Tone = Tone::Light) {
    col(skin: Local, color: $Colors.ink) {
        on press => set value = label
        Content()
    }
}"#,
        "deny",
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn slots_distinguish_shadowed_defaults_from_siblings_and_alternatives() {
    let nested = "component Panel() { row { slot face { slot } } }\nexport component Main() { Panel() { fill face { row }; text(\"hidden\") } }";
    let out = usage(nested, "warn");
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "shadowed_slot_fill" && d.message.contains("(default)")),
        "{:?}",
        out.diagnostics
    );
    for declaration in [
        "slot face {}; slot content {}",
        "if true { slot face { slot content {} } } else { slot content {} }",
    ] {
        let source = format!(
            "component Panel() {{ row {{ {declaration} }} }}\nexport component Main() {{ Panel() {{ fill content {{ frame }}; fill face {{ row }} }} }}"
        );
        let out = usage(&source, "deny");
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    }
    let duplicate = "component Panel() { row { slot face {} } }\nexport component Main() { Panel() { fill face { frame }; fill face { row } } }";
    for level in ["warn", "allow"] {
        let out = usage(duplicate, level);
        contains(&out, "E410");
        assert_eq!(
            out.diagnostics
                .iter()
                .any(|d| d.code == "shadowed_slot_fill"),
            level == "warn"
        );
    }
}

#[test]
fn mod_and_forwarded_capability_errors_name_the_original_grant() {
    for out in [
        patch(HOST, "@mod override Host { part card { color: #fff } }"),
        app(&format!(
            "{HOST}export component Wrapper() {{ Host() {{ export part front = card: Skin<Typography> }} }}"
        )),
    ] {
        let error = out
            .diagnostics
            .iter()
            .find(|d| d.code == "E412")
            .unwrap_or_else(|| panic!("{:?}", out.diagnostics));
        for label in ["card", "Paint", "Motion", "Typography"] {
            assert!(error.message.contains(label), "{error:?}");
        }
        assert!(!error.message.contains("0x"));
        assert_eq!(error.related_spans[0].path, "app/src/main.fret");
    }
}

#[test]
fn shadowed_slot_fill_detects_full_coverage_across_distinct_branch_ancestors() {
    // Every branch of `content` is covered by an outer fill (`face` or `back`).
    let covered = usage(
        r#"component Panel(flag: Bool) {
    if flag { slot face { slot content {} } } else { slot back { slot content {} } }
}
export component Main() {
    Panel(flag: true) {
        fill face { row }
        fill back { row }
        fill content { frame }
    }
}"#,
        "warn",
    );
    assert!(
        covered
            .diagnostics
            .iter()
            .any(|d| d.code == "shadowed_slot_fill"
                && d.message.contains("content")
                && d.message.contains("face")
                && d.message.contains("back")),
        "{:?}",
        covered.diagnostics
    );

    // Filling only `face` leaves the `else` branch (`back`) uncovered, so `content` is reachable.
    let partial = usage(
        r#"component Panel(flag: Bool) {
    if flag { slot face { slot content {} } } else { slot back { slot content {} } }
}
export component Main() {
    Panel(flag: true) {
        fill face { row }
        fill content { frame }
    }
}"#,
        "deny",
    );
    assert!(partial.diagnostics.is_empty(), "{:?}", partial.diagnostics);
}

#[test]
fn usage_lints_count_input_prompt_and_respect_local_shadowing() {
    // A-P2-6: input_prompt(action, ...) counts as a use of `action`.
    let prompt_use = usage(
        r#"action interact() = "game.interact"
export component Main() {
    rich_text(input_prompt(interact))
}"#,
        "deny",
    );
    assert!(
        prompt_use.diagnostics.is_empty(),
        "{:?}",
        prompt_use.diagnostics
    );

    // A-P2-7 & A-P2-8: local params / lets / patterns / generic type params must not hide
    // unused imports or unused externs.
    let shadowed = usage(
        r#"import { Label as T } from "./lib.fret"
import "./lib.fret" as title
import "./lib.fret" as local_base
extern readonly secret_ext: String = "host.secret_ext"
export component GenericBox<T>(value: T, secret_ext: String) {
    let title = secret_ext
    text(title)
}
export component Main(items: List<String>) {
    col {
        for local_base, idx in items key idx {
            text(local_base)
        }
    }
}"#,
        "warn",
    );
    for (code, needle) in [
        ("unused_import", "`T`"),
        ("unused_import", "`title`"),
        ("unused_import", "`local_base`"),
        ("unused_extern", "`secret_ext`"),
    ] {
        assert!(
            shadowed
                .diagnostics
                .iter()
                .any(|d| d.code == code && d.message.contains(needle)),
            "expected {code} mentioning {needle}, got: {:?}",
            shadowed.diagnostics
        );
    }
}

#[test]
fn capability_error_attributes_exact_property_directive_and_local_narrowing_span() {
    // A-P2-20: business parameter named `opacity` on callee must not be blamed; directive `@transition` must be attributed.
    let biz_param = app(r#"component Card(opacity: Number, ...root: Props<Paint>) {
    col(...root) { text(f"{opacity}") }
}
export component App() {
    Card(opacity: 0.5, w: 100dp) @transition(prop: .opacity, duration: 120ms) {}
}"#);
    let err = biz_param
        .diagnostics
        .iter()
        .find(|d| d.code == "E412")
        .unwrap_or_else(|| panic!("{:?}", biz_param.diagnostics));
    assert!(!err.message.contains("`opacity`"), "{err:?}");
    assert!(err.message.contains("property `w`"), "{err:?}");
    assert!(err.message.contains("directive `@transition`"), "{err:?}");
    assert!(
        err.message.contains("Placement") && err.message.contains("Motion"),
        "{err:?}"
    );

    // A-P2-21: locally narrowed `export part front = face: Skin<Paint>` points related_spans to the local alias, not the wider imported callee.
    let mut fs = app_fs(
        r#"import { Child } from "./child.fret"
skin WideFront { part front { w: 10dp } }
export component App() {
    col(skin: WideFront) {
        Child() {
            export part front = face: Skin<Paint>
        }
    }
}"#,
        "",
    );
    let child = "export component Child() { frame as export part face: Skin<Paint, Layout> }";
    module(&mut fs, "app/src/child.fret", child);
    let out = compile_package(&fs, "app", None, &CompileOptions::default());
    let err = out
        .diagnostics
        .iter()
        .find(|d| d.code == "E412")
        .unwrap_or_else(|| panic!("{:?}", out.diagnostics));
    assert!(err.message.contains("`front`"), "{err:?}");
    assert!(err.message.contains("property `w`"), "{err:?}");
    let [grant] = err.related_spans.as_slice() else {
        panic!("{err:?}");
    };
    assert_eq!(grant.path, "app/src/main.fret");
    assert!(grant.message.contains("export part `front`"), "{grant:?}");
}

#[test]
fn keyframe_markers_require_zero_payload() {
    contains(
        &app(
            "action reached(Int)\nkeyframes flash { from { emit reached(7) } }\nexport component App() { row }\n",
        ),
        "E504",
    );
    clean(&app(
        "action reached()\nkeyframes flash { from { emit reached() } }\nexport component App() { row }\n",
    ));
}

#[test]
fn readonly_inout_binding_distinguishes_controlled_defaults() {
    for (arg, count) in [
        ("open: true", 1),
        ("open: flag", 1),
        ("open: input", 1),
        ("open <=> flag", 0),
        ("", 0),
    ] {
        let result = app(&format!(
            r#"
component Panel(inout open: Bool = state(false)) {{ row }}

export component App(inout input: Bool) {{
    state flag: Bool = false
    col {{ Panel({arg}) }}
}}
"#
        ));
        clean(&result);
        assert_eq!(
            result
                .diagnostics
                .iter()
                .filter(|d| d.code == "W_READONLY_INOUT_BINDING")
                .count(),
            count,
            "{arg} {:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn root_shorthands_respect_atomic_exclusions() {
    for (cap, denied, allowed) in [
        (
            "Placement - margin_top",
            ["margin", "margin_y", "margin_top"],
            ["margin_x", "margin_bottom"],
        ),
        (
            "BoxLayout - pad_start",
            ["pad", "pad_x", "pad_start"],
            ["pad_end", "pad_y"],
        ),
    ] {
        let check = |key: &str| {
            app(&format!(
                "component Boxed(...root: Props<{cap}>) {{ row(...root) }}\nexport component Main() {{ Boxed({key}: 1dp) }}\n"
            ))
        };
        for key in denied {
            contains(&check(key), "E412");
        }
        for key in allowed {
            clean(&check(key));
        }
    }
    clean(&app(
        "component Split(...root: Props<Layout, Paint>) { row(...root<Placement, LayoutShared>) { col(...root<BoxLayout, Paint>) } }\nexport component Main() { Split(margin: 1dp, pad: 2dp, overflow: .clip, border: { width: 1dp, color: #fff }) }\n",
    ));
}

#[test]
fn slot_wire_requires_one_compatible_root() {
    let source = r#"
component Area() wraps headless::ScrollArea {
    col { slot viewport(wire: headless::ScrollArea::Viewport) { col } }
}
export component Main() { Area() { fill viewport when true { row } } }
"#;
    clean(&app(source));
    clean(&app(&source.replace(
        "{ row }",
        "{ row @wire(headless::ScrollArea::Viewport) }",
    )));
    contains(
        &app(&source.replace("{ row }", "{ row @wire(headless::Button::Trigger) }")),
        "E205",
    );
    contains(&app(&source.replace("{ row }", "{ row; row }")), "E410");
    contains(&app(&source.replace("{ col }", "{}")), "E410");
}

#[test]
fn dynamic_multiple_named_field_agrees_with_specialization() {
    for (ty, initial, multiple, field) in [
        ("RowKey?", "7u64", "false", "key"),
        ("List<RowKey>", "[7u64]", "true", "keys"),
    ] {
        let source = format!(
            r#"
component Choice<T>(value:T, multiple:Bool) {{
    event changed(T)
    toggle_group(value:value,multiple:multiple) {{
        on change({field}: next) => emit self::changed(next)
        row @wire(headless::ToggleGroup::Item)
    }}
}}
export component Main() {{ state v:{ty} = {initial}
 Choice(value:v,multiple:{multiple}) }}"#
        );
        clean(&app(&source));
        let wrong = if field == "key" { "keys" } else { "key" };
        contains(
            &app(&source.replace(&format!("{field}: next"), &format!("{wrong}: next"))),
            "E205",
        );
        contains(
            &app(&source.replace(
                &format!("multiple:{multiple}"),
                &format!("multiple:{}", multiple != "true"),
            )),
            "E205",
        );
    }
    contains(
        &app(
            "export component Main(m:Bool) { toggle_group(multiple:m) { on change(key: next) => {} ; row @wire(headless::ToggleGroup::Item) } }",
        ),
        "E205",
    );
}
#[test]
fn shadowed_slot_fill_respects_the_guarded_fallback_path() {
    let source = "component Panel() { row { slot face { slot content {} } } }\nexport component Main(show:Bool) { Panel() { fill content { frame }; fill face when show { row } } }";
    let out = usage(source, "deny");
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
}
#[test]
fn readonly_inout_tracks_fields_externs_and_handler_targets() {
    let source = r#"
struct Model { open: Bool; other: Bool }
extern flag: Bool
component Panel(inout open: Bool = state(false)) { event change(Bool); event reset(Bool); row }
export component Main() {
 state model: Model = { open: false, other: false }
 col { Panel(open: model.open); Panel(open: flag) }
}"#;
    for (handler, count) in [
        ("", 2),
        ("on change(v) => { if v { set model.open = v } }", 1),
        ("on reset(v) => set model.open = v", 2),
        ("on change(v) => set model.other = v", 2),
    ] {
        let out = app(&source.replace(
            "open: model.open)",
            &format!("open: model.open) {{ {handler} }}"),
        ));
        clean(&out);
        assert_eq!(
            out.diagnostics
                .iter()
                .filter(|d| d.code == "W_READONLY_INOUT_BINDING")
                .count(),
            count,
            "{handler} {:?}",
            out.diagnostics
        );
    }
}
#[test]
fn root_shorthands_overflow_respects_each_axis() {
    let source = "component Panel(...root: Props<LayoutShared - overflow_x>) { row(...root) }\nexport component Main() { Panel(overflow_y: .clip) }";
    clean(&app(source));
    for name in ["overflow", "overflow_x"] {
        contains(&app(&source.replace("overflow_y", name)), "E412");
    }
}

#[test]
fn readonly_inout_compares_indexed_writes() {
    for (index, write, expected) in [
        ("0", "", 1),
        ("0", "1", 1),
        ("0", "0", 0),
        ("cursor", "cursor", 0),
        ("cursor", "0", 1),
    ] {
        let handler = if write.is_empty() {
            String::new()
        } else {
            format!("on change(next) => set flags[{write}] = next")
        };
        let output = app(&format!(
            r#"
component Panel(inout open: Bool = state(false)) {{ event change(Bool); row }}
export component Main(cursor: Int) {{
    state flags: List<Bool> = [true, false]
    Panel(open: flags[{index}]) {{ {handler} }}
}}"#
        ));
        clean(&output);
        assert_eq!(
            output
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.code == "W_READONLY_INOUT_BINDING")
                .count(),
            expected,
            "{index} {handler} {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn guarded_root_slots_include_the_nearest_omitted_branch() {
    for fallback in ["", " { row; row }"] {
        let source = format!(
            r#"
component Leaf() {{ slot body{fallback} }}
component Relay() {{ Leaf() {{ fill body => slot outer }} }}
component Host() {{ col {{ slot target(anchor: true) }} }}
export component Main(flag: Bool) {{ Host() {{ fill target {{ Relay() {{ fill outer when flag {{ row }} }} }} }} }}"#
        );
        contains(&app(&source), "E410");
        clean(&app(
            &source.replace("=> slot outer", "=> slot outer { row }")
        ));
    }
}

#[test]
fn imported_conditional_skin_spreads_enforce_slot_part_grants() {
    for skin in ["Direct", "Layer", "Outer"] {
        let mut fs = app_fs(
            &format!(
                r#"import {{ Direct, Layer }} from "./skins.fret"
skin Outer {{when .hover {{...Layer}}}}
component Child(...root:Props<Layout>){{row(...root)}}
component Host(){{row(skin:{skin}){{slot label(part:label)}}}}
export component App(){{Host(){{fill label {{Child()}}}}}}"#
            ),
            "",
        );
        module(
            &mut fs,
            "app/src/skins.fret",
            r#"export skin Direct {part label {opacity:0.5}}
export skin Layer {match true {true=>{...Direct},false=>{}}}"#,
        );
        contains(
            &compile_package(&fs, "app", None, &CompileOptions::default()),
            "E412",
        );
    }
}

#[test]
fn sibling_ring_emits_all_watch_providers() {
    for count in [32, 256, 1024] {
        let nodes = (0..count)
            .map(|i| {
                format!(
                    "frame &n{i} {{when &n{}.hover {{opacity:0.5}}}}",
                    (i + 1) % count
                )
            })
            .collect::<Vec<_>>()
            .join(";");
        let fs = app_fs(&format!("export component App(){{col {{{nodes}}}}}"), "");
        // Each sibling read emits both an anchor and a lexical provider.
        let profile = fret_loader::MountProfile::default()
            .with(|p| p.admission_limits.max_state_scopes = 2048);
        let output = compile_package(
            &fs,
            "app",
            None,
            &CompileOptions::default().with_mount_profile(profile),
        );
        clean(&output);
        assert!(output.fretb.is_some());
    }
}
