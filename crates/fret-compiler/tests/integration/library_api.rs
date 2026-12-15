use fret_compiler::{
    LibraryApiSnapshot, LibrarySymbol, MemoryPackageFs, ParameterDirection, Severity,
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
export component Row(title: Caption = "Name", inout value: Bool = false, inout! required: Bool,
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
export component Row(gap: Space, title: String, inout value: String = "") { row(gap: gap) { text(title) } }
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
        assert_eq!(slots["control"].capability_mask, 0);
        assert_eq!(slots["control"].cardinality, SlotCardinality::ExactOne);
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
    assert!(control.anchored && control.has_fallback && !control.required && !control.repeatable);
    assert_eq!(control.cardinality, SlotCardinality::ExactOne);
    assert_eq!(
        control
            .fields
            .iter()
            .map(|field| (field.name.as_str(), field.ty.as_str()))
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
    assert_eq!(slots["payload"].fields[0].ty, "#0");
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
        &SOURCE.replace("inout value: Bool = false", "value: Bool = false"),
        "library_breaking_signature",
        "narrowed its accepted bindings",
    );
    check(
        MANIFEST,
        FACADE,
        &SOURCE.replace("inout value: Bool = false", "inout! value: Bool"),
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
