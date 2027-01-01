use fret_compiler::{
    LibraryApiSnapshot, LibrarySymbol, MemoryPackageFs, ParameterDirection, PublicType, Severity,
    SlotCardinality, compile_package_with_contracts, diff_library_api,
};

const MANIFEST: &str = r#"[package]
name = "widgets"
version = "1.0.0"
role = "library"
[exports]
"." = "src/public.fret"
"./data" = "src/row.fret"
"#;
const FACADE: &str = r#"@fret(1)
export { Row as FieldRow, Generic } from "./row.fret"
"#;
const SOURCE: &str = r##"@fret(1)
type Caption = String
export struct Data { title: Caption; count: Int }
export enum Tone { Quiet, Loud }
export tokens Palette { ink: Color = #fff; space: Length = 8dp }
export theme dark for Palette { ink = #111 }
export skin Face(emphasis: Bool = false) { opacity: emphasis ? 1.0 : 0.8 }
export component Row(title: Caption = "Name", inout value: Bool = state(false), inout required: Bool,
                     ...root: Props<Layout, Paint>) {
    event choose(label: String, selected: Bool)
    out enabled: Bool = value
    row(...root) as export part surface: Skin<Layout, Paint> {
        slot control(anchor: true, label: title, reason: "Locked") { text("Default") }
    }
}
export component Generic<T>(item: T) { col { slot payload(value: item) } }
"##;

fn snapshot(manifest: &str, facade: &str, source: &str) -> LibraryApiSnapshot {
    reflect(
        manifest,
        &[("src/public.fret", facade), ("src/row.fret", source)],
    )
}

pub(super) fn reflect(manifest: &str, sources: &[(&str, &str)]) -> LibraryApiSnapshot {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", manifest);
    for &(path, source) in sources {
        fs.insert_text(path, source);
    }
    fs.insert_text(
        "src/new.fret",
        "@fret(1)\nexport component New() { frame }\n",
    );
    let output = compile_package_with_contracts(&fs, "", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    assert!(output.abi_snapshot.is_none());
    output.library_api_snapshot.unwrap()
}

fn compile_root(source: &str) -> fret_compiler::CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", ROOT_EXPORT);
    fs.insert_text("src/public.fret", source);
    let output = compile_package_with_contracts(&fs, "", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    output
}

pub(super) const ROOT_EXPORT: &str = "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/public.fret'\n";

pub(super) fn reflect_root(source: &str) -> LibraryApiSnapshot {
    reflect(ROOT_EXPORT, &[("src/public.fret", source)])
}

pub(super) fn compare(
    old: &LibraryApiSnapshot,
    new: &LibraryApiSnapshot,
) -> Vec<fret_compiler::CompilerDiagnostic> {
    diff_library_api(old, new, &Default::default(), "fret.toml")
}

fn breaking(old: &LibraryApiSnapshot, new: &LibraryApiSnapshot, code: &str, message: &str) {
    let diagnostics = compare(old, new);
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.severity == Severity::Error
                && diagnostic.code == code
                && diagnostic.message.contains(message)
        }),
        "{diagnostics:#?}"
    );
}

fn diamond_snapshot(
    branches: [&str; 2],
    versions: [&str; 2],
    extra_left_variant: &str,
) -> LibraryApiSnapshot {
    let mut fs = MemoryPackageFs::new();
    let [left, right] = branches;
    fs.insert_text(
        "widgets/fret.toml",
        format!("{ROOT_EXPORT}[dependencies]\n{left} = {{ path = '../{left}' }}\n{right} = {{ path = '../{right}' }}\n"),
    );
    fs.insert_text(
        "widgets/src/public.fret",
        format!("@fret(1)\nexport import \"{left}\" as left\nexport import \"{right}\" as right\n"),
    );
    for (branch, version, variants) in [
        (left, versions[0], extra_left_variant),
        (right, versions[1], ", Blue"),
    ] {
        fs.insert_text(
            format!("{branch}/fret.toml"),
            format!("[package]\nname = '{branch}'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/main.fret'\n[dependencies]\ncommon = {{ path = 'common' }}\n"),
        );
        fs.insert_text(
            format!("{branch}/src/main.fret"),
            "@fret(1)\nexport { Paint as Accent } from \"common\"\nexport import \"common\" as colors\n",
        );
        fs.insert_text(
            format!("{branch}/common/fret.toml"),
            format!("[package]\nname = 'common'\nversion = '{version}'\nrole = 'library'\n[exports]\n'.' = 'src/main.fret'\n"),
        );
        fs.insert_text(
            format!("{branch}/common/src/main.fret"),
            format!("@fret(1)\nexport enum Paint {{ Plain{variants} }}\nexport fn paint(choice: Paint = .Plain, fallback: Paint = choice) -> Paint = fallback\n"),
        );
    }
    let output = compile_package_with_contracts(&fs, "widgets", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    output.library_api_snapshot.unwrap()
}

fn diamond_paint<'a>(snapshot: &'a LibraryApiSnapshot, branch: &str) -> (&'a str, &'a str) {
    let LibrarySymbol::Namespace { module } = &snapshot.exports["."][branch] else {
        panic!("{snapshot:#?}");
    };
    let bindings = &snapshot.namespaces[module];
    let LibrarySymbol::Namespace { module } = &bindings["colors"] else {
        panic!("{bindings:#?}");
    };
    let LibrarySymbol::Nominal { id } = &bindings["Accent"] else {
        panic!("{bindings:#?}");
    };
    assert_eq!(bindings["Accent"], snapshot.namespaces[module]["Paint"]);
    (module, id)
}

#[test]
fn library_api_checks_each_same_major_diamond_instance_for_variant_removal() {
    let old = diamond_snapshot(["left", "right"], ["1.0.0", "1.3.0"], ", Red");
    let (left_module, left_id) = diamond_paint(&old, "left");
    let (right_module, right_id) = diamond_paint(&old, "right");
    assert_ne!(left_module, right_module);
    assert_ne!(left_id, right_id);
    assert_eq!(old.nominal_types.len(), 2);
    let new = diamond_snapshot(["left", "right"], ["1.0.0", "1.3.0"], "");
    let diagnostics = compare(&old, &new);
    let [diagnostic] = diagnostics.as_slice() else {
        panic!("{diagnostics:#?}");
    };
    assert_eq!(diagnostic.code, "library_breaking_type");
    assert_eq!(diagnostic.severity, Severity::Error);
    assert!(diagnostic.message.contains("removed enum variant `Red`"));
}

#[test]
fn library_api_correlates_equivalent_diamond_instances_by_public_usage() {
    let old = diamond_snapshot(["left", "right"], ["1.0.0", "1.3.0"], ", Red");
    let new = diamond_snapshot(["west", "east"], ["1.4.0", "1.4.0"], ", Red");
    assert_ne!(
        diamond_paint(&new, "left").1,
        diamond_paint(&new, "right").1
    );
    let diagnostics = compare(&old, &new);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
}

#[test]
fn library_exports_come_from_the_manifest_even_with_an_internal_entry() {
    let manifest = "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\nentry = 'src/internal.fret'\n[exports]\n'./widgets' = 'src/widgets.fret'\n";
    let compile = |manifest: &str, internal: &str| {
        reflect(
            manifest,
            &[
                ("src/internal.fret", internal),
                (
                    "src/widgets.fret",
                    "@fret(1)\nexport component Widget() { frame }\n",
                ),
                (
                    "src/root.fret",
                    "@fret(1)\nexport component Root() { frame }\n",
                ),
            ],
        )
    };
    let internal = "@fret(1)\nexport component Internal() { frame }\n";
    let old = compile(manifest, internal);
    assert_eq!(old.exports.keys().collect::<Vec<_>>(), &["./widgets"]);
    assert!(old.exports["./widgets"].contains_key("Widget"));
    let changed = compile(manifest, &internal.replace("Internal", "Hidden"));
    assert_eq!(old, changed);

    let explicit = compile(&format!("{manifest}'.' = 'src/root.fret'\n"), internal);
    assert_eq!(explicit.exports.len(), 2);
    assert_eq!(explicit.exports["."].keys().collect::<Vec<_>>(), &["Root"]);
}

#[test]
fn library_api_checks_recursive_namespace_exports_and_member_contracts() {
    let facade = "@fret(1)\nexport import \"./branch.fret\" as controls\n";
    let branch = "@fret(1)\nexport import \"./row.fret\" as rows\n";
    let row = "@fret(1)\nexport component Row(label: String = \"Row\") { text(label) }\n";
    let reflect = |facade, branch, row| {
        reflect(
            ROOT_EXPORT,
            &[
                ("src/public.fret", facade),
                ("src/branch.fret", branch),
                ("src/row.fret", row),
            ],
        )
    };
    let old = reflect(facade, branch, row);
    assert_eq!(
        old.exports["."]["controls"],
        LibrarySymbol::Namespace {
            module: "widgets/src/branch.fret".into()
        }
    );
    assert_eq!(
        old.namespaces["widgets/src/branch.fret"]["rows"],
        LibrarySymbol::Namespace {
            module: "widgets/src/row.fret".into()
        }
    );
    assert!(matches!(
        old.namespaces["widgets/src/row.fret"]["Row"],
        LibrarySymbol::Component { .. }
    ));
    let renamed = branch.replace("as rows", "as entries");
    breaking(
        &old,
        &reflect(facade, &renamed, row),
        "library_breaking_export",
        "namespace member `rows`",
    );
    let changed = row.replace("label: String = \"Row\"", "label: String");
    breaking(
        &old,
        &reflect(facade, branch, &changed),
        "library_breaking_signature",
        "namespace member `Row` parameter `label` lost its default",
    );
}

#[test]
fn library_api_checks_function_constant_and_context_signatures() {
    let source = r#"@fret(1)
export fn caption(label: String = "Save") -> String = label
export const edition: String = "One"
export context label_context: String = "Save"
export component Row(label: String = "Save") { text(label) }
"#;
    let old = reflect_root(source);
    let LibrarySymbol::Function {
        parameters,
        returns,
        ..
    } = &old.exports["."]["caption"]
    else {
        panic!("{:?}", old.exports["."]);
    };
    assert_eq!(parameters[0].name, "label");
    assert_eq!(parameters[0].parameter.ty, "String");
    assert!(parameters[0].parameter.has_default);
    assert_eq!(returns, "String");
    assert_eq!(
        old.exports["."]["edition"],
        LibrarySymbol::Constant {
            ty: "String".into()
        }
    );
    assert!(
        matches!(&old.exports["."]["label_context"], LibrarySymbol::Context { value } if value.has_default && value.ty == "String")
    );
    for (source, code, message) in [
        (
            source.replace("caption(label:", "caption(count: Int, label:"),
            "library_breaking_signature",
            "function parameter",
        ),
        (
            source.replace("-> String = label", "-> Bool = true"),
            "library_breaking_signature",
            "return type",
        ),
        (
            source.replace("edition: String = \"One\"", "edition: Int = 1"),
            "library_breaking_type",
            "`edition`",
        ),
        (
            source.replace("label_context: String = \"Save\"", "label_context: String"),
            "library_breaking_signature",
            "lost its default",
        ),
    ] {
        breaking(&old, &reflect_root(&source), code, message);
    }
    let report = compare(
        &old,
        &reflect_root(&source.replace("\"Save\"", "\"Delete\"")),
    );
    assert_eq!(report.len(), 3, "{report:#?}");
    assert!(
        report
            .iter()
            .all(|diagnostic| diagnostic.severity == Severity::Warning
                && diagnostic.code == "library_default_changed")
    );
    assert!(
        compare(
            &old,
            &reflect_root(&source.replace("= \"Save\"", "= ( /* copy */ \"Save\" )"))
        )
        .is_empty()
    );
}

#[test]
fn a_pure_function_can_use_an_earlier_argument_as_a_generic_default() {
    let source = r#"@fret(1)
export fn fallback<T>(first: T, second: T = first) -> T = second
export fn name() -> String = fallback("Name")
export fn explicit_name() -> String = fallback("Name", "Other")
"#;
    let snapshot = reflect_root(source);
    let LibrarySymbol::Function {
        parameters,
        returns,
        ..
    } = &snapshot.exports["."]["fallback"]
    else {
        panic!("{:?}", snapshot.exports["."]);
    };
    assert_eq!(returns, "#0");
    assert_eq!(parameters[1].parameter.ty, "#0");
    assert!(parameters[1].parameter.has_default);
}

const PARAMETER_DEFAULTS: &str = r#"
export fn fallback(first: String, second: String = first) -> String = second
export component Fallback(first: String, second: String = first) { text(second) }
"#;

#[test]
fn function_and_component_defaults_shadow_module_bindings_of_a_different_type() {
    let source = format!("@fret(1)\nconst first: Int = 1\n{PARAMETER_DEFAULTS}");
    let output = compile_root(&source);
    let entry = output
        .public_interface
        .as_ref()
        .unwrap()
        .entry(".", "Fallback")
        .unwrap();
    let snapshot = output.library_api_snapshot.unwrap();
    let LibrarySymbol::Function { parameters, .. } = &snapshot.exports["."]["fallback"] else {
        panic!("{snapshot:#?}")
    };
    let function_default = &parameters[1].parameter.default_fingerprint;
    let LibrarySymbol::Component { parameters, .. } = &snapshot.exports["."]["Fallback"] else {
        panic!("{snapshot:#?}")
    };
    assert!(function_default.is_some());
    assert_eq!(function_default, &parameters["second"].default_fingerprint);
    assert_eq!(
        function_default,
        &entry.parameters["second"].default_fingerprint
    );
    assert!(
        function_default
            .as_ref()
            .unwrap()
            .ends_with("-expression-only")
    );
}

#[test]
fn a_parameter_reference_in_a_default_field_projection_uses_its_local_binding() {
    let source = r#"@fret(1)
struct Label { text: String }
const first: Label = { text: "a" }
export fn fallback(first: Label, second: String = first.text) -> String = second
"#;
    let old = reflect_root(source);
    let LibrarySymbol::Function { parameters, .. } = &old.exports["."]["fallback"] else {
        panic!("{old:#?}")
    };
    assert!(
        parameters[1]
            .parameter
            .default_fingerprint
            .as_deref()
            .unwrap()
            .ends_with("-expression-only")
    );
    assert!(compare(&old, &reflect_root(&source.replace("\"a\"", "\"b\""))).is_empty());
}

#[test]
fn changing_a_shadowed_constant_does_not_change_parameter_defaults() {
    let source = format!("@fret(1)\nconst first: String = \"a\"\n{PARAMETER_DEFAULTS}");
    let old = reflect_root(&source);
    let changed_constant = reflect_root(&source.replace("\"a\"", "\"b\""));
    assert_eq!(old, changed_constant);
    assert!(compare(&old, &changed_constant).is_empty());

    let changed_defaults =
        reflect_root(&source.replace("second: String = first", "second: String = \"a\""));
    let report = compare(&old, &changed_defaults);
    assert_eq!(report.len(), 2, "{report:#?}");
    assert!(
        report
            .iter()
            .all(|diagnostic| diagnostic.code == "library_default_changed"
                && diagnostic.severity == Severity::Warning)
    );
}

#[test]
fn mixed_defaults_follow_referenced_constants_and_checked_operations() {
    let source = r#"@fret(1)
const first: Int = 7
const unrelated: Int = 8
const offset: Int = 1 + 2
fn adjust(value: Int) -> Int = value + offset
export fn shifted(first: Int, second: Int = adjust(first)) -> Int = second
export component Shifted(first: Int, second: Int = first + offset) { frame }
"#;
    let old = reflect_root(source);
    for (source, expected) in [
        (source.replace("1 + 2", "3"), 0),
        (source.replace("= 7", "= 9").replace("= 8", "= 9"), 0),
        (source.replace("1 + 2", "1 + 3"), 2),
        (source.replace("value + offset", "value - offset"), 1),
    ] {
        let report = compare(&old, &reflect_root(&source));
        assert_eq!(report.len(), expected, "{report:#?}");
        for diagnostic in report {
            assert_eq!(diagnostic.code, "library_default_changed");
            assert_eq!(diagnostic.severity, Severity::Warning);
            assert!(diagnostic.message.contains("parameter `second`"));
        }
    }
}

#[test]
fn asset_defaults_track_resolved_paths_across_resource_reordering_and_deduplication() {
    let reflect = |asset: &str, extra| {
        let mut fs = MemoryPackageFs::new();
        let include = if asset.contains(".atlas.json/") {
            "assets/*.atlas.json"
        } else {
            "assets/*.png"
        };
        fs.insert_text(
            "fret.toml",
            format!("{ROOT_EXPORT}[assets]\ninclude = ['{include}']\n"),
        );
        fs.insert_text(
            "src/public.fret",
            format!("@fret(1)\nconst icon: AssetRef<Image> = \"{asset}\"\nexport component Panel(src: AssetRef<Image> = icon) {{ image(src) }}\n"),
        );
        let pixels = super::assets::png_header(2, 2);
        fs.insert_bytes("assets/logo.png", pixels.clone());
        fs.insert_bytes("assets/replacement.png", pixels.clone());
        fs.insert_bytes("assets/icons.atlas.json/first", pixels.clone());
        fs.insert_bytes("assets/icons.atlas.json/second", pixels);
        if extra {
            fs.insert_bytes("assets/earlier.png", super::assets::png_header(1, 1));
        }
        let output = compile_package_with_contracts(&fs, "", None, &Default::default());
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        output.library_api_snapshot.unwrap()
    };
    let old = reflect("logo", false);
    assert_eq!(old, reflect("assets/logo.png", true));
    for (before, after) in [
        (old, "replacement"),
        (
            reflect("assets/icons.atlas.json/first", false),
            "assets/icons.atlas.json/second",
        ),
    ] {
        let report = compare(&before, &reflect(after, false));
        let [diagnostic] = report.as_slice() else {
            panic!("{report:#?}");
        };
        assert_eq!(diagnostic.code, "library_default_changed");
        assert_eq!(diagnostic.severity, Severity::Warning);
        assert!(diagnostic.message.contains("parameter `src`"));
    }
}

#[test]
fn reordered_enum_variants_keep_the_same_public_default() {
    let source = r#"@fret(1)
enum Tone { Quiet, Loud }
export component Panel(tone: Tone = .Quiet) { frame }
"#;
    let old = reflect_root(source);
    let reordered = reflect_root(
        &source
            .replace(
                "enum Tone { Quiet, Loud }",
                "// Relocate and rename the private declaration.\nenum Mood { Loud, Quiet }",
            )
            .replace("tone: Tone = .Quiet", "tone: Mood = Mood::Quiet"),
    );
    assert_ne!(old.provenance, reordered.provenance);
    let report = compare(&old, &reordered);
    assert!(report.is_empty(), "{report:#?}");
    let changed = reflect_root(
        &source
            .replace("Quiet, Loud", "Loud, Quiet")
            .replace("= .Quiet", "= .Loud"),
    );
    let report = compare(&old, &changed);
    assert_eq!(report.len(), 1, "{report:#?}");
    assert_eq!(report[0].code, "library_default_changed");
    assert_eq!(report[0].severity, Severity::Warning);
}

#[test]
fn enum_default_digests_follow_indirect_constants_and_nested_payloads() {
    let source = r#"@fret(1)
enum Tone { Quiet, Loud }
enum Choice { Picked(tone: Tone?, backup: Tone), Empty }
const initial: Tone = Tone::Quiet
const picked: Choice = .Picked(tone: initial, backup: .Quiet)
const fallback: Choice = picked
export component Panel(choice: Choice = fallback) { frame }
"#;
    let old = reflect_root(source);
    let reordered = source.replace("Quiet, Loud", "Loud, Quiet").replace(
        "Picked(tone: Tone?, backup: Tone), Empty",
        "Empty, Picked(tone: Tone?, backup: Tone)",
    );
    let report = compare(&old, &reflect_root(&reordered));
    assert!(report.is_empty(), "{report:#?}");
    let changed = reflect_root(&reordered.replace("Tone::Quiet", "Tone::Loud"));
    let report = compare(&old, &changed);
    assert_eq!(report.len(), 1, "{report:#?}");
    assert_eq!(report[0].code, "library_default_changed");
    assert_eq!(report[0].severity, Severity::Warning);
    assert!(report[0].message.contains("parameter `choice`"));
}

#[test]
fn nullable_struct_defaults_distinguish_null_from_zero_bits() {
    for (ty, value) in [("Int", "0"), ("Bool", "false"), ("Number", "0.0")] {
        let source = format!(
            "@fret(1)\nstruct Opt {{ n: {ty}? }}\nexport component Panel(options: Opt = {{ n: null }}) {{ frame }}\n"
        );
        let previous = reflect_root(&source);
        let next = reflect_root(&source.replace("n: null", &format!("n: {value}")));
        let report = compare(&previous, &next);
        assert_eq!(report.len(), 1, "{ty}: {report:#?}");
        assert_eq!(report[0].code, "library_default_changed");
        assert!(report[0].message.contains("parameter `options`"));
    }
}

#[test]
fn named_struct_defaults_follow_fields_across_declaration_reorder() {
    let source = r#"@fret(1)
struct Pair { a: Int; b: Int }
struct Options { pair: Pair }
export component Panel(options: Options = { pair: { a: 1, b: 2 } }) { frame }
"#;
    let previous = reflect_root(source);
    let reordered = source.replace("a: Int; b: Int", "b: Int; a: Int");
    let report = compare(&previous, &reflect_root(&reordered));
    assert!(report.is_empty(), "{report:#?}");

    let swapped = reordered.replace("a: 1, b: 2", "b: 1, a: 2");
    let report = compare(&previous, &reflect_root(&swapped));
    assert_eq!(report.len(), 1, "{report:#?}");
    assert_eq!(report[0].code, "library_default_changed");
    assert!(report[0].message.contains("parameter `options`"));
}

#[test]
fn deeply_shared_generic_types_are_compared_without_expanding_their_labels() {
    use std::fmt::Write as _;

    let mut source =
        "@fret(1)\nstruct Cell<T> { value: T }\ntype Tuple0 = (Cell<String>, Int)\n".to_owned();
    for depth in 1..=15 {
        let inner = depth - 1;
        writeln!(source, "type Tuple{depth} = (Tuple{inner}, Tuple{inner})").unwrap();
    }
    source.push_str("export component Panel(data: List<Tuple15>?) { frame }\n");
    let compiled = compile_root(&source);
    let api = compiled.library_api_snapshot.unwrap();
    let model = compiled.public_interface.unwrap();
    assert!(!api.truncated_types);
    assert!(compare(&api, &api).is_empty());
    assert_eq!(model.types(), &api.type_graph);

    let model_entry = model.entry(".", "Panel").unwrap();
    let mut ty = model_entry.parameters["data"].ty.as_str();
    let Some(PublicType::Option(list)) = model.types().get(ty) else {
        panic!("{model_entry:?}")
    };
    let Some(PublicType::List(item)) = model.types().get(list) else {
        panic!("{model_entry:?}")
    };
    ty = item;
    for _ in 0..15 {
        let Some(PublicType::Tuple(fields)) = model.types().get(ty) else {
            panic!("{ty}")
        };
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0], fields[1]);
        ty = &fields[0];
    }
    let Some(PublicType::Tuple(leaf)) = model.types().get(ty) else {
        panic!("{ty}")
    };
    let Some(PublicType::Nominal {
        declaration,
        arguments,
    }) = model.types().get(&leaf[0])
    else {
        panic!("{leaf:?}")
    };
    assert_eq!(arguments, &["String"]);
    assert!(matches!(
        model.nominal_types()[declaration],
        LibrarySymbol::Struct { .. }
    ));
    assert_eq!(leaf[1], "Int");

    let relocated =
        reflect_root(&source.replace("struct Cell", "// Declaration moved.\nstruct Cell"));
    assert_eq!(api, relocated);
    let changed = reflect_root(&source.replace("Cell<String>", "Cell<Bool>"));
    breaking(
        &api,
        &changed,
        "library_breaking_signature",
        "parameter `data` changed type",
    );
    assert_eq!(compare(&api, &changed).len(), 1);
}

#[test]
fn recursive_nominal_definitions_keep_their_back_edges() {
    let source = r#"@fret(1)
struct Branch<T> { value: T; children: List<Branch<T>> }
export component Tree(branch: Branch<String>) { frame }
"#;
    let output = compile_root(source);
    let model = output.public_interface.unwrap();
    let signature = model.entry(".", "Tree").unwrap();
    let Some(PublicType::Nominal { declaration, .. }) =
        model.types().get(&signature.parameters["branch"].ty)
    else {
        panic!("{signature:?}");
    };
    let LibrarySymbol::Struct { fields, .. } = &model.nominal_types()[declaration] else {
        panic!("{declaration}");
    };
    let Some(PublicType::List(child)) = model.types().get(&fields["children"].ty) else {
        panic!("{fields:?}");
    };
    let Some(PublicType::Nominal {
        declaration: child_declaration,
        arguments,
    }) = model.types().get(child)
    else {
        panic!("{child}");
    };
    assert_eq!(child_declaration, declaration);
    assert_eq!(arguments, &["#0"]);
    let api = output.library_api_snapshot.unwrap();
    assert!(compare(&api, &api).is_empty());
    let changed = reflect_root(&source.replace("value: T;", "value: Int;"));
    breaking(
        &api,
        &changed,
        "library_breaking_type",
        "struct field `value` changed type",
    );
    assert_eq!(compare(&api, &changed).len(), 1);
}

#[test]
fn inline_type_labels_cannot_replace_checked_graph_nodes() {
    let output = compile_root(
        r#"@fret(1)
struct Cell<T> { value: T }
enum Choice { Quiet, Loud }
export skin Face(dim: Bool = false, opacity: Bool = dim) { opacity: opacity ? 0.5 : 1.0 }
export component Panel(data: List<(Cell<String>, Int)>?, tone: Choice = .Quiet) { frame }
"#,
    );
    let model = output.public_interface.unwrap();
    let api = output.library_api_snapshot.unwrap();
    assert_eq!(model.types(), &api.type_graph);
    assert!(compare(&api, &api).is_empty());
    let mut incomplete = api.clone();
    let exports = incomplete.exports.get_mut(".").unwrap();
    let LibrarySymbol::Component { parameters, .. } = exports.get_mut("Panel").unwrap() else {
        panic!("{exports:?}");
    };
    parameters.get_mut("data").unwrap().ty = "List<(0: @0_12<String>, 1: Int)>?".into();
    for (old, new) in [(&incomplete, &api), (&api, &incomplete)] {
        breaking(
            old,
            new,
            "library_breaking_signature",
            "library_snapshot_incomplete: missing or unsupported declaration graph",
        );
    }
    assert_eq!(
        model.declaration(".", "Face"),
        Some(&api.exports["."]["Face"])
    );
}

#[test]
fn explicit_type_expansion_budget_flag_marks_a_snapshot_incomplete() {
    let mut api = reflect_root(SOURCE);
    api.truncated_types = true;
    breaking(
        &api,
        &api,
        "library_breaking_signature",
        "library_snapshot_incomplete: public type expansion",
    );
}

#[test]
fn dangling_namespace_in_a_snapshot_is_incomplete_on_either_side() {
    let source = r#"{
        "schema_version": 3, "package": "widgets", "provenance": {}, "nominal_types": {},
        "exports": {".": {"controls": {"kind": "namespace", "module": "widgets/src/controls.fret"}}},
        "namespaces": {}
    }"#;
    let incomplete = LibraryApiSnapshot::from_json(source).unwrap();
    let complete = LibraryApiSnapshot::from_json(&source.replace(
        r#""namespaces": {}"#,
        r#""namespaces": {"widgets/src/controls.fret": {}}"#,
    ))
    .unwrap();
    assert!(compare(&complete, &complete).is_empty());
    for (old, new, side) in [
        (&incomplete, &complete, "baseline"),
        (&complete, &incomplete, "candidate"),
    ] {
        let report = compare(old, new);
        let [diagnostic] = report.as_slice() else {
            panic!("{report:#?}");
        };
        assert_eq!(diagnostic.code, "library_breaking_signature");
        assert_eq!(diagnostic.severity, Severity::Error);
        assert!(diagnostic.message.contains("library_snapshot_incomplete"));
        assert!(diagnostic.message.contains(&format!(
            "{side} is missing namespace `widgets/src/controls.fret`"
        )));
    }
}

#[test]
fn library_api_tracks_transitively_reachable_private_types_per_module() {
    let facade =
        "@fret(1)\nexport import \"./one.fret\" as first\nexport import \"./two.fret\" as second\n";
    let module = r#"@fret(1)
enum Tone { Quiet, Loud }
struct Options { tone: Tone; title: String }
export component Row(options: Options) { frame }
"#;
    let reflect = |one: &str, two: &str| {
        reflect(
            ROOT_EXPORT,
            &[
                ("src/public.fret", facade),
                ("src/one.fret", one),
                ("src/two.fret", two),
            ],
        )
    };
    let old = reflect(module, module);
    for path in ["one", "two"] {
        let origin = format!("widgets/src/{path}.fret");
        let LibrarySymbol::Component { parameters, .. } = &old.namespaces[&origin]["Row"] else {
            panic!("{old:#?}")
        };
        assert_eq!(
            old.provenance[&parameters["options"].ty],
            format!("{origin}::Options")
        );
        assert!(
            old.nominal_types
                .keys()
                .any(|id| old.provenance[id] == format!("{origin}::Tone"))
        );
    }
    breaking(
        &old,
        &reflect(&module.replace(", Loud", ""), module),
        "library_breaking_type",
        "reachable type `widgets/src/one.fret::Tone` removed enum variant `Loud`",
    );
    breaking(
        &old,
        &reflect(module, &module.replace("; title: String", "")),
        "library_breaking_type",
        "reachable type `widgets/src/two.fret::Options` struct field `title` was removed",
    );
}

#[test]
fn library_api_preserves_non_percent_constraints_and_permits_nullable_reads() {
    let source = r#"@fret(1)
type Identity<T> = T
type Space = Identity<Length>
export component Row(gap: Space, title: String, inout value: String = state("")) { row(gap: gap) { text(title) } }
"#;
    let old = reflect_root(source);
    let tightened = reflect_root(&source.replace("Identity<Length>", "Identity<NonPercentLength>"));
    let LibrarySymbol::Component { parameters, .. } = &tightened.exports["."]["Row"] else {
        panic!("{tightened:#?}")
    };
    assert_eq!(parameters["gap"].ty, "NonPercentLength");
    breaking(
        &old,
        &tightened,
        "library_breaking_signature",
        "parameter `gap` changed type",
    );
    let wider = reflect_root(
        &source
            .replace("title: String", "title: String?")
            .replace("text(title)", "text(title ?? \"\")"),
    );
    assert!(compare(&old, &wider).is_empty());
    let wider_write = reflect_root(&source.replace("inout value: String", "inout value: String?"));
    breaking(
        &old,
        &wider_write,
        "library_breaking_signature",
        "parameter `value` changed type",
    );
}

#[test]
fn library_api_generic_positions_survive_alpha_renaming_and_detect_reordering() {
    let old = reflect_root("@fret(1)\nexport component Pair<A, B>(left: A, right: B) { frame }\n");
    let renamed =
        reflect_root("@fret(1)\nexport component Pair<T, U>(left: T, right: U) { frame }\n");
    assert_eq!(old, renamed);
    let swapped =
        reflect_root("@fret(1)\nexport component Pair<B, A>(left: A, right: B) { frame }\n");
    breaking(
        &old,
        &swapped,
        "library_breaking_signature",
        "parameter `left` changed type",
    );
}

#[test]
fn library_api_checks_skin_parameter_order_and_component_root_shape() {
    let source = r#"@fret(1)
export skin Face(accent: Bool, dim: Bool) { opacity: dim ? 0.5 : 1.0 }
export component Panel(...root: Props<Layout>) { grid(...root) }
export component Cell() { frame }
"#;
    let old = reflect_root(source);
    for (edit, message) in [
        (
            source.replace("accent: Bool, dim: Bool", "dim: Bool, accent: Bool"),
            "skin parameter names or order",
        ),
        (
            source.replace("grid(...root)", "row(...root)"),
            "changed the node receiving forwarded root properties",
        ),
        (
            source.replace("Cell() { frame }", "Cell() { frame; frame }"),
            "no longer supplies exactly one flow root",
        ),
    ] {
        breaking(
            &old,
            &reflect_root(&edit),
            "library_breaking_signature",
            message,
        );
    }
}

#[test]
fn library_and_editor_interfaces_share_a_transitive_root_and_its_cycle_guard() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", ROOT_EXPORT);
    fs.insert_text(
        "src/leaf.fret",
        r#"@fret(1)
export component Field(...root: Props<Paint, Typography>) { text_input(value: "", ...root) }
"#,
    );
    let source = r#"@fret(1)
import "./leaf.fret" as inner
component First(...root: Props<Paint, Typography>) { inner::Field(...root) }
component Second(...root: Props<Paint, Typography>) { First(...root) }
export component Editor(...root: Props<Paint>) { Second(...root) }
"#;
    fs.insert_text("src/public.fret", source);
    let output = compile_package_with_contracts(&fs, "", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    let model = output.public_interface.unwrap();
    let entry = model.entry(".", "Editor").unwrap();
    let terminal = entry.forwarded_root.as_ref().unwrap();
    assert_eq!(terminal.tag, "text_input");
    assert_eq!(terminal.path, "src/leaf.fret");
    assert_eq!(terminal.capabilities().collect::<Vec<_>>(), ["Paint"]);
    let editor = fs.root_prop_interfaces("").unwrap();
    let (_, start, root) = editor
        .forwarded_roots()
        .find(|(file, start, _)| {
            *file == "src/public.fret"
                && source[*start as usize..].starts_with("export component Editor")
        })
        .unwrap();
    assert_eq!(root, terminal);
    assert_eq!(
        editor
            .component("src/public.fret", start)
            .unwrap()
            .forwarded_root
            .as_ref(),
        Some(terminal)
    );
    let snapshot = output.library_api_snapshot.unwrap();
    let LibrarySymbol::Component {
        forwarded_root_tag,
        root_capability_mask,
        ..
    } = &snapshot.exports["."]["Editor"]
    else {
        panic!("{snapshot:?}")
    };
    assert_eq!(forwarded_root_tag.as_deref(), Some(terminal.tag.as_str()));
    assert_eq!(*root_capability_mask, Some(terminal.capability_mask));

    fs.insert_text(
        "src/public.fret",
        source.replace("inner::Field(...root)", "Editor(...root)"),
    );
    let output = compile_package_with_contracts(&fs, "", None, &Default::default());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "E216")
    );
    assert!(output.library_api_snapshot.is_none());
    let editor = fs.root_prop_interfaces("").unwrap();
    assert_eq!(
        editor
            .forwarded_roots()
            .map(|(file, _, _)| file)
            .collect::<Vec<_>>(),
        ["src/leaf.fret"]
    );
}

#[test]
fn library_api_denies_the_first_part_requirement_on_an_anchored_slot() {
    let source = r#"@fret(1)
export component Row() { row { slot control(anchor: true) } }
"#;
    let old = reflect_root(source);
    let new = reflect_root(&source.replace("anchor: true", "anchor: true, part: surface"));
    breaking(
        &old,
        &new,
        "library_breaking_slot",
        "requires a new part attachment",
    );
    for api in [&old, &new] {
        let LibrarySymbol::Component { slots, .. } = &api.exports["."]["Row"] else {
            panic!("{api:#?}")
        };
        assert_eq!(slots["control"].capability_mask(), 0);
        assert_eq!(slots["control"].cardinality(), SlotCardinality::ExactOne);
    }
}

#[test]
fn library_snapshot_records_resolved_types_and_reexported_signatures() {
    let snapshot = snapshot(MANIFEST, FACADE, SOURCE);
    assert_eq!(snapshot.package, "widgets");
    let row = &snapshot.exports["."]["FieldRow"];
    assert_eq!(row, &snapshot.exports["./data"]["Row"]);
    let LibrarySymbol::Component {
        parameters,
        outputs,
        events,
        slots,
        parts,
        root_capability_mask,
        ..
    } = row
    else {
        panic!("{row:?}");
    };
    assert_eq!(parameters["title"].ty, "String");
    assert!(parameters["title"].has_default);
    assert_eq!(parameters["value"].direction, ParameterDirection::Inout);
    assert_eq!(
        parameters["required"].direction,
        ParameterDirection::RequiredInout
    );
    assert_eq!(outputs["enabled"], "Bool");
    assert_eq!(events["choose"][1].name.as_deref(), Some("selected"));
    assert_eq!(events["choose"][1].ty, "Bool");
    assert_eq!(parts["surface"], root_capability_mask.unwrap());
    let control = &slots["control"];
    assert!(
        control.anchored()
            && control.has_fallback()
            && !control.required()
            && !control.repeatable()
    );
    assert_eq!(control.cardinality(), SlotCardinality::ExactOne);
    assert_eq!(
        control
            .fields()
            .iter()
            .map(|field| (field.name(), field.ty()))
            .collect::<Vec<_>>(),
        [("label", "String"), ("reason", "String")]
    );
    let LibrarySymbol::Component {
        slots,
        type_parameters,
        ..
    } = &snapshot.exports["."]["Generic"]
    else {
        panic!("{snapshot:?}");
    };
    assert_eq!(*type_parameters, 1);
    assert_eq!(slots["payload"].fields()[0].ty(), "#0");
    for name in ["Data", "Tone", "Palette", "dark", "Face"] {
        assert!(snapshot.exports["./data"].contains_key(name));
    }
}

#[test]
fn library_api_breaks_on_removed_paths_aliases_fields_bindings_and_capabilities() {
    let old = snapshot(MANIFEST, FACADE, SOURCE);
    let check = |manifest: &str, facade: &str, source: &str, code: &str, message: &str| {
        let new = snapshot(manifest, facade, source);
        let diagnostics = diff_library_api(&old, &new, &Default::default(), "fret.toml");
        assert!(
            diagnostics
                .iter()
                .any(|item| item.severity == Severity::Error
                    && item.code == code
                    && item.message.contains(message)),
            "{diagnostics:#?}"
        );
    };
    check(
        &MANIFEST.replace("\"./data\" = \"src/row.fret\"", ""),
        FACADE,
        SOURCE,
        "library_breaking_export",
        "`./data`",
    );
    check(
        MANIFEST,
        &FACADE.replace("FieldRow", "Alias"),
        SOURCE,
        "library_breaking_export",
        "`FieldRow`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("title: Caption = \"Name\"", "title: Caption"),
        "library_breaking_signature",
        "lost its default",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("inout value: Bool = state(false)", "value: Bool = false"),
        "library_breaking_signature",
        "narrowed its accepted bindings",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("inout value: Bool = state(false)", "inout value: Bool"),
        "library_breaking_signature",
        "narrowed its accepted bindings",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace(
            "choose(label: String, selected: Bool)",
            "choose(label: String)",
        ),
        "library_breaking_signature",
        "event `choose`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("out enabled: Bool = value", "out active: Bool = value"),
        "library_breaking_signature",
        "output `enabled`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("Skin<Layout, Paint>", "Skin<Paint>"),
        "library_breaking_part",
        "`surface`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("; count: Int", ""),
        "library_breaking_type",
        "struct field `count`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace(", Loud", ""),
        "library_breaking_type",
        "enum variant `Loud`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("; space: Length = 8dp", ""),
        "library_breaking_type",
        "token `",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("emphasis: Bool = false", "emphasis: Bool"),
        "library_breaking_signature",
        "skin parameter `emphasis`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace(", reason: \"Locked\"", ""),
        "library_breaking_slot",
        "field `reason`",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("reason: \"Locked\"", "reason: false"),
        "library_breaking_slot",
        "changed type",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace(" { text(\"Default\") }", ""),
        "library_breaking_slot",
        "lost its fallback",
    );
}

#[test]
fn library_api_accepts_additions_and_warns_on_same_type_slot_reordering() {
    let old = snapshot(MANIFEST, FACADE, SOURCE);
    let manifest = format!("{MANIFEST}\n\"./new\" = \"src/new.fret\"\n");
    let extra = SOURCE
        .replace("inout value:", "dense: Bool = false, inout value:")
        .replace("reason: \"Locked\"", "reason: \"Locked\", mixed: false");
    let new = snapshot(&manifest, FACADE, &extra);
    assert!(diff_library_api(&old, &new, &Default::default(), "fret.toml").is_empty());

    let reordered = extra.replace(
        "label: title, reason: \"Locked\"",
        "reason: \"Locked\", label: title",
    );
    let new = snapshot(&manifest, FACADE, &reordered);
    let diagnostics = diff_library_api(&old, &new, &Default::default(), "fret.toml");
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}"); // Both public bindings expose this slot.
    assert!(
        diagnostics
            .iter()
            .all(|item| item.code == "library_slot_field_reordered"
                && item.severity == Severity::Warning)
    );
}

fn split_packages(
    file: &str,
    input: &str,
    asset_id: &str,
    reexport: bool,
) -> (LibraryApiSnapshot, fret_compiler::CompileOutput) {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("model/fret.toml", ROOT_EXPORT.replace("widgets", "model"));
    fs.insert_text(
        "model/src/public.fret",
        format!("@fret(1)\nexport {{ Actor, Actor as Person, Asset }} from \"./{file}.fret\"\n"),
    );
    fs.insert_text(format!("model/src/{file}.fret"), format!("@fret(1)\nexport struct Actor {{ id: Int }}\nexport struct Asset {{ id: {asset_id} }}\n"));
    let model = "[dependencies]\nmodel = { path = '../model' }\n";
    fs.insert_text("widgets/fret.toml", format!("{ROOT_EXPORT}{model}"));
    let export = if reexport {
        "export { Actor } from \"model\""
    } else {
        ""
    };
    fs.insert_text(
        "widgets/src/public.fret",
        format!(
            r#"@fret(1)
import {{ {input} as Item }} from "model"
{export}
export component Panel(value: Item) {{ text(f"{{value.id}}") }}
"#
        ),
    );
    fs.insert_text("app/fret.toml", format!("[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n{model}widgets = {{ path = '../widgets' }}\n"));
    fs.insert_text(
        "app/main.fret",
        r#"@fret(1)
import { Actor } from "model"
import { Panel } from "widgets"
const actor: Actor = { id: 7 }
export component Main() { Panel(value: actor) }
"#,
    );
    let widgets = compile_package_with_contracts(&fs, "widgets", None, &Default::default());
    assert!(widgets.diagnostics.is_empty(), "{:#?}", widgets.diagnostics);
    (
        widgets.library_api_snapshot.unwrap(),
        fret_compiler::compile_package(&fs, "app", None, &Default::default()),
    )
}

fn assert_split_package_break(asset_id: &str, reexport: bool) {
    let (old, app) = split_packages("a", "Actor", asset_id, reexport);
    assert!(app.fretb.is_some(), "{:?}", app.diagnostics);
    let (new, app) = split_packages("a", "Asset", asset_id, reexport);
    breaking(&old, &new, "library_breaking_signature", "Panel");
    assert!(app.fretb.is_none());
    assert!(
        app.diagnostics
            .iter()
            .any(|d| d.code == "E205" && d.severity == Severity::Error),
        "{:?}",
        app.diagnostics
    );
}

#[test]
fn split_package_nominal() {
    assert_split_package_break("Int", false);
}

#[test]
fn split_package_reexport_control() {
    assert_split_package_break("Int", true);
}

#[test]
fn split_package_different_shape_control() {
    assert_split_package_break("String", false);
}

#[test]
fn internal_module_move() {
    let local = |file: &str| {
        reflect(
            ROOT_EXPORT,
            &[
                (
                    "src/public.fret",
                    &format!("@fret(1)\nexport {{ Actor, Panel }} from \"./{file}.fret\"\n"),
                ),
                (
                    &format!("src/{file}.fret"),
                    "@fret(1)\nexport struct Actor { id: Int }\nexport component Panel(value: Actor) { text(f\"{value.id}\") }\n",
                ),
            ],
        )
    };
    assert!(compare(&local("a"), &local("b")).is_empty());
    let (old, _) = split_packages("a", "Actor", "Int", false);
    for name in ["Actor", "Person"] {
        let (new, app) = split_packages("b", name, "Int", false);
        assert!(app.fretb.is_some(), "{:?}", app.diagnostics);
        let diagnostics = compare(&old, &new);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
    let mut legacy = old.clone();
    legacy.dependency_exports.clear();
    breaking(
        &legacy,
        &old,
        "library_breaking_signature",
        "library_snapshot_incomplete",
    );
}

fn dependency_snapshot(
    model: &str,
    version: &str,
    extra_paths: &str,
    bridge: &str,
    input: &str,
) -> LibraryApiSnapshot {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "model/fret.toml",
        format!(
            "{}{extra_paths}",
            ROOT_EXPORT
                .replace("widgets", "model")
                .replace("1.0.0", version)
        ),
    );
    fs.insert_text("model/src/public.fret", format!("@fret(1)\n{model}\n"));
    fs.insert_text(
        "model/src/types.fret",
        "@fret(1)\nexport { Actor } from \"./public.fret\"\n",
    );
    fs.insert_text(
        "bridge/fret.toml",
        format!(
            "{}[dependencies]\nmodel = {{ path = '../model' }}\n",
            ROOT_EXPORT.replace("widgets", "bridge")
        ),
    );
    fs.insert_text("bridge/src/public.fret", format!("@fret(1)\n{bridge}\n"));
    fs.insert_text("widgets/fret.toml", format!("{ROOT_EXPORT}[dependencies]\nmodel = {{ path = '../model' }}\nbridge = {{ path = '../bridge' }}\n"));
    fs.insert_text("widgets/src/public.fret", format!("@fret(1)\nimport \"model\" as model\nimport \"bridge\" as bridge\nexport component Panel(value: {input}) {{ frame }}\n"));
    let output = compile_package_with_contracts(&fs, "widgets", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    output.library_api_snapshot.unwrap()
}

const ACTOR: &str = "export struct Actor { id: Int }";
const PERSON: &str = "export { Actor as Person } from \"model\"";

#[test]
fn dependency_private_types_are_complete_and_compared_by_public_use() {
    let snap = |nested: &str, ty: &str| {
        dependency_snapshot(
            &format!("{nested}\nexport struct Actor {{ kind: {ty} }}"),
            "1.0.0",
            "",
            PERSON,
            "model::Actor",
        )
    };
    for (decl, ty) in [
        ("struct Kind { code: Int }", "Kind"),
        ("enum Kind { Human, Robot }", "Kind"),
        ("struct Kind { children: List<Kind> }", "Kind"),
        (
            "struct Kind<T> { item: T; children: List<Kind<T>> }",
            "Kind<Int>",
        ),
    ] {
        let snapshot = snap(decl, ty);
        assert_eq!(snapshot.dependency_exports.len(), 2);
        let diagnostics = compare(&snapshot, &snapshot);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
    breaking(
        &snap("enum Kind { Human, Robot }", "Kind"),
        &snap("enum Kind { Human }", "Kind"),
        "library_breaking_type",
        "Robot",
    );
}

#[test]
fn dependency_major_and_each_manifest_path_are_part_of_identity() {
    let snap = |version, paths| dependency_snapshot(ACTOR, version, paths, PERSON, "model::Actor");
    let old = snap("1.0.0", "");
    assert!(compare(&old, &snap("1.3.0", "")).is_empty());
    breaking(
        &old,
        &snap("2.0.0", ""),
        "library_breaking_signature",
        "model@2",
    );
    breaking(
        &snap("1.0.0", "'./types' = 'src/types.fret'\n"),
        &old,
        "library_breaking_signature",
        "./types",
    );
}

#[test]
fn single_public_use_cannot_swap_same_major_instances() {
    let snap = |side: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("widgets/fret.toml",format!("{ROOT_EXPORT}[dependencies]\nleft = {{ path = '../left' }}\nright = {{ path = '../right' }}\n"));
        fs.insert_text("widgets/src/public.fret",format!("@fret(1)\nimport \"left\" as left\nimport \"right\" as right\nexport component Panel(value: {side}::Actor) {{ frame }}\n"));
        for branch in ["left", "right"] {
            fs.insert_text(
                format!("{branch}/fret.toml"),
                format!(
                    "{}[dependencies]\ncommon = {{ path = 'common' }}\n",
                    ROOT_EXPORT.replace("widgets", branch)
                ),
            );
            fs.insert_text(
                format!("{branch}/src/public.fret"),
                "@fret(1)\nexport { Actor } from \"common\"\n",
            );
            fs.insert_text(
                format!("{branch}/common/fret.toml"),
                ROOT_EXPORT.replace("widgets", "common"),
            );
            fs.insert_text(
                format!("{branch}/common/src/public.fret"),
                format!("@fret(1)\n{ACTOR}\n"),
            );
        }
        let output = compile_package_with_contracts(&fs, "widgets", None, &Default::default());
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
        output.library_api_snapshot.unwrap()
    };
    let left = snap("left");
    assert!(compare(&left, &left).is_empty());
    breaking(
        &left,
        &snap("right"),
        "library_breaking_signature",
        "dependency identity",
    );
}

#[test]
fn transitive_bindings_must_keep_resolving_to_the_original_type() {
    let snap = |bridge, input| {
        dependency_snapshot(
            "export struct Actor { id: Int }\nexport struct Other { id: Int }",
            "1.0.0",
            "",
            bridge,
            input,
        )
    };
    let old = snap(PERSON, "bridge::Person");
    assert!(compare(&old, &snap(PERSON, "model::Actor")).is_empty());
    for bridge in [
        "export { Actor } from \"model\"",
        "export { Other as Person } from \"model\"",
    ] {
        breaking(
            &old,
            &snap(bridge, "model::Actor"),
            "library_breaking_signature",
            "Person",
        );
    }
    let namespace = "export import \"model\" as types";
    let old = snap(namespace, "bridge::types::Actor");
    assert!(compare(&old, &snap(namespace, "model::Actor")).is_empty());
    breaking(
        &old,
        &snap(PERSON, "model::Actor"),
        "library_breaking_signature",
        "types::Actor",
    );
}

#[test]
fn dependency_aliases_preserve_parameters_specializations_and_wrappers() {
    let snap = |alias: &str| {
        dependency_snapshot(
            &format!("{ACTOR}\nexport struct Box<T> {{ value: T }}\n{alias}"),
            "1.0.0",
            "",
            PERSON,
            "model::Box<model::Actor>",
        )
    };
    for (before, after, name) in [
        ("export type Wrapped<T> = Box<T>", "", "Wrapped"),
        (
            "export type Wrapped<T> = Box<T>",
            "export type Wrapped<T> = Box<List<T>>",
            "Wrapped",
        ),
        (
            "export type Item = Box<Int>",
            "export type Item = Box<String>",
            "Item",
        ),
        (
            "export type Item = Actor",
            "export type Item = Actor?",
            "Item",
        ),
    ] {
        let old = snap(before);
        assert!(compare(&old, &old).is_empty());
        breaking(&old, &snap(after), "library_breaking_signature", name);
    }
}

#[test]
fn dependency_budget_exhaustion_is_distinct_from_legacy_metadata() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "widgets/fret.toml",
        format!("{ROOT_EXPORT}[dependencies]\nmodel = {{ path = '../model' }}\n"),
    );
    fs.insert_text("widgets/src/public.fret","@fret(1)\nimport { Actor } from \"model\"\nexport component Panel(value: Actor) { frame }\n");
    fs.insert_text("model/fret.toml", ROOT_EXPORT.replace("widgets", "model"));
    fs.insert_text(
        "model/src/public.fret",
        format!("@fret(1)\n{ACTOR}\nexport import \"./layer0.fret\" as nested\n"),
    );
    for layer in 0..18 {
        let child = layer + 1;
        fs.insert_text(format!("model/src/layer{layer}.fret"),format!("@fret(1)\nexport import \"./layer{child}.fret\" as a\nexport import \"./layer{child}.fret\" as b\n"));
    }
    fs.insert_text(
        "model/src/layer18.fret",
        "@fret(1)\nexport const x: Int = 1\n",
    );
    let output = compile_package_with_contracts(&fs, "widgets", None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    let snapshot = output.library_api_snapshot.unwrap();
    assert!(snapshot.truncated_dependency_exports);
    breaking(
        &snapshot,
        &snapshot,
        "library_breaking_signature",
        "dependency facade expansion exceeded",
    );
}

#[test]
fn changing_a_slot_wire_is_a_breaking_contract_change() {
    let source = r#"@fret(1)
export component Area() wraps headless::ScrollArea {
    col { slot viewport(wire: headless::ScrollArea::Viewport) { col } }
}
"#;
    let wired = reflect_root(source);
    let plain = reflect_root(
        &source
            .replace("wire: headless::ScrollArea::Viewport", "anchor: true")
            .replace("{ col }", "{ col @wire(headless::ScrollArea::Viewport) }"),
    );
    breaking(
        &plain,
        &wired,
        "library_breaking_slot",
        "changed its controller role",
    );
    breaking(
        &wired,
        &plain,
        "library_breaking_slot",
        "changed its controller role",
    );
}

#[test]
fn narrower_atomic_root_grants_are_breaking() {
    for (cap, atom) in [
        ("Placement", "margin_top"),
        ("BoxLayout", "pad_x"),
        ("LayoutShared", "overflow_x"),
        ("Paint", "border_color"),
    ] {
        let source =
            format!("@fret(1)\nexport component Panel(...root: Props<{cap}>) {{ row(...root) }}");
        let old = reflect_root(&source);
        let new = reflect_root(&source.replace(cap, &format!("{cap} - {atom}")));
        breaking(&old, &new, "library_breaking_part", atom);
        assert!(compare(&new, &old).is_empty());
    }
}

#[test]
fn size_and_both_axis_exclusions_are_equivalent() {
    let surface = |caps: &str| {
        reflect_root(&format!(
            "@fret(1)\nexport component Panel(...root: Props<Placement - {caps}>) {{ row(...root) }}"
        ))
    };
    let axes = surface("w - h");
    let size = surface("size");
    assert!(compare(&axes, &size).is_empty());
    assert!(compare(&size, &axes).is_empty());
    breaking(&surface("w"), &size, "library_breaking_part", "h");
}
