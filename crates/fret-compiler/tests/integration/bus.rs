use fret_compiler::{
    CompileOptions, CompileOutput, MemoryPackageFs, compile_package, format_source,
};
use fret_loader::{
    BundleRole, EXTERN_FLAG_IS_OUTER_SECRET, EXTERN_FLAG_READONLY, SectionKind, blake3_64,
};

use crate::support::{Bundle, compile};

fn app(source: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    module(&mut fs, "main.fret", source);
    fs
}

fn module(fs: &mut MemoryPackageFs, path: &str, body: &str) {
    fs.insert_text(format!("app/src/{path}"), format!("@fret(1)\n{body}\n"));
}

fn check(fs: &MemoryPackageFs) -> CompileOutput {
    compile_package(fs, "app", None, &CompileOptions::default())
}

#[test]
fn package_bus_links_qualified_values_places_actions_and_shortcuts() {
    let mut fs = app(r#"
import "./bus.fret" as b
import { Table as LocalTable, StudioInspector } from "./bus.fret"
state layer_index: Int = 0
component TextInput(inout value: String = state("")) { text_input(value <=>? value) }
export component Main() {
    TextInput(value <=> b::Table::filter_text)
    TextInput(value <=>? LocalTable::filter_text)
    slider(value <=> b::inspector.roughness) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
    slider(value <=> LocalTable::inspector.transform.pos.x) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
    slider(value <=> StudioInspector::layers[layer_index].weight) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
    slider(value: StudioInspector::roughness) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
    text(LocalTable::sort_col)
    button {
        on click => {
            set LocalTable::inspector.transform.pos.x = 0.5
            emit write_intent(StudioInspector::layers[layer_index].weight, 0.5)
            emit LocalTable::sort(col: "name")
            emit b::Table::sort(col: "title")
        }
    }
}
keymap { @shortcut("Ctrl+F", LocalTable::focus_filter) }
"#);
    module(
        &mut fs,
        "bus.fret",
        r#"
struct Pos { x: Number }
struct Transform { pos: Pos }
struct Inspector { transform: Transform; roughness: Number }
struct Layer { weight: Number }
export(package) extern inspector: Inspector = "legacy.inspector"
export(package) bus Table {
    extern filter_text: String
    extern sort_col: String
    extern inspector: Inspector
    action sort(col: String)
    action focus_filter() = "legacy.focus"
}
export(package) bus StudioInspector {
    extern readonly secret credential: String = "legacy.credential"
    extern layers: List<Layer>
    extern readonly roughness: Number
}
"#,
    );
    let output = compile(&fs, "app", None);
    let model = output.public_interface.as_ref().unwrap();
    let namespaces = model.host_bus_namespaces();
    for (bindings, key, bus, member) in [
        (
            namespaces.externs(),
            "table.filter_text",
            "Table",
            "filter_text",
        ),
        (
            namespaces.externs(),
            "studio_inspector.roughness",
            "StudioInspector",
            "roughness",
        ),
        (
            namespaces.externs(),
            "legacy.credential",
            "StudioInspector",
            "credential",
        ),
        (namespaces.actions(), "table.sort", "Table", "sort"),
        (
            namespaces.actions(),
            "legacy.focus",
            "Table",
            "focus_filter",
        ),
    ] {
        let binding = &bindings[key];
        assert_eq!(
            (binding.bus(), binding.member(), binding.module()),
            (bus, member, "app/src/bus.fret")
        );
        assert!(binding.is_package_visible());
    }
    assert!(!namespaces.externs().contains_key("legacy.inspector"));
    let bundle = Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    let bus = bundle.host_bus();
    assert_eq!(bus.header.extern_count, 7);
    assert_eq!(bus.header.action_count, 2);
    let credential = bus.extern_slot(0).unwrap();
    assert_eq!(credential.key_hash, blake3_64(b"legacy.credential"));
    assert_eq!(
        credential.flags,
        EXTERN_FLAG_READONLY | EXTERN_FLAG_IS_OUTER_SECRET
    );
    assert_eq!(bus.action(1).unwrap().key_hash, blake3_64(b"table.sort"));
}

#[test]
fn bus_uses_the_same_host_abi_as_flat_declarations() {
    let nested = compile(
        &app(
            "bus Table { extern filter_text: String; action sort(col: String) }\nexport component Main() { text(Table::filter_text) }",
        ),
        "app",
        None,
    );
    let flat = compile(
        &app(
            "extern filter_text: String = \"table.filter_text\"\naction sort(col: String) = \"table.sort\"\nexport component Main() { text(filter_text) }",
        ),
        "app",
        None,
    );
    let host_bus_bytes = |output: &CompileOutput| {
        Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None)
            .require_section(SectionKind::HostBusBindings)
            .to_vec()
    };
    assert_eq!(host_bus_bytes(&nested), host_bus_bytes(&flat));
    let interface = nested.public_interface.unwrap();
    let member = &interface.host_bus_namespaces().externs()["table.filter_text"];
    assert!(!member.is_package_visible());
}

#[test]
fn bus_visibility_and_wire_key_collisions_are_enforced() {
    for (source, code) in [
        ("export bus Table { extern name: String }", "E109"),
        (
            "extern other: String = \"table.name\"\nbus Table { extern name: String }",
            "E207",
        ),
        (
            "action other() = \"table.sort\"\nbus Table { action sort() }",
            "E207",
        ),
        (
            "extern other: String = \"table.sort\"\nbus Table { action sort() }",
            "E207",
        ),
        (
            "action other() = \"table.name\"\nbus Table { extern name: String }",
            "E207",
        ),
        (
            "bus Table { extern name: String; action name() = \"other\" }",
            "E207",
        ),
    ] {
        let output = check(&app(&format!(
            "{source}\nexport component Main() {{ row }}"
        )));
        assert!(output.fretb.is_none());
        assert!(
            output.diagnostics.iter().any(|diag| diag.code == code),
            "{source}: {:?}",
            output.diagnostics
        );
    }

    let mut fs =
        app("import { Table } from \"./bus.fret\"\nexport component Main() { text(Table::name) }");
    module(&mut fs, "bus.fret", "bus Table { extern name: String }");
    let output = check(&fs);
    assert!(
        output.diagnostics.iter().any(|diag| diag.code == "E603"),
        "{:?}",
        output.diagnostics
    );
    module(
        &mut fs,
        "bus.fret",
        "export(package) bus Table { extern name: String }",
    );
    module(
        &mut fs,
        "main.fret",
        "export { Table } from \"./bus.fret\"\nexport component Main() { row }",
    );
    assert!(
        check(&fs)
            .diagnostics
            .iter()
            .any(|diag| diag.code == "E109")
    );
}

#[test]
fn bus_dot_access_suggests_qualified_member_syntax() {
    for (site, member) in [
        ("text(Table.sort_col)", "sort_col"),
        ("text_input(value <=> Table.filter_text)", "filter_text"),
        ("text_input(value <=>? Table.filter_text)", "filter_text"),
        (
            "button { on click => set Table.filter_text = \"\" }",
            "filter_text",
        ),
        (
            "button { on click => emit write_intent(Table.filter_text, \"\") }",
            "filter_text",
        ),
    ] {
        let fs = app(&format!(
            "bus Table {{ extern filter_text: String; extern sort_col: String }}\nexport component Main() {{ {site} }}"
        ));
        let output = check(&fs);
        let suggestion = format!("Use `Table::{member}` (with `::`) to access a `bus` member.");
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diag| diag.suggestion.as_deref() == Some(&suggestion)),
            "{site}: {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn imported_bus_dot_access_suggests_preserving_the_module_prefix() {
    let mut fs = app(r#"
import "./bus.fret" as b
export component Main() {
    text(b::Table.filter_text)
    text_input(value <=> b::Table.filter_text)
}
"#);
    module(
        &mut fs,
        "bus.fret",
        "export(package) bus Table { extern filter_text: String }",
    );
    let output = check(&fs);
    let suggestion = "Use `b::Table::filter_text` (with `::`) to access a `bus` member.";
    assert_eq!(
        output
            .diagnostics
            .iter()
            .filter(|diag| diag.suggestion.as_deref() == Some(suggestion))
            .count(),
        2,
        "{:?}",
        output.diagnostics
    );
}

#[test]
fn bus_formatting_is_idempotent() {
    let formatted = format_source(
        r#"@fret(1)
export(package) bus Table{extern filter_text : String
action sort( col : String ) = "legacy.sort"
}
export component Main(){text_input(value<=>b :: Table :: filter_text)
button{on click=>emit b :: Table :: sort( col:"name" )}}
"#,
    )
    .unwrap();
    assert!(formatted.contains("export(package) bus Table {\n    extern filter_text: String\n    action sort(col: String) = \"legacy.sort\"\n}"), "{formatted}");
    assert!(formatted.contains("text_input(value <=> b::Table::filter_text)"));
    assert!(formatted.contains("emit b::Table::sort(col: \"name\")"));
    assert_eq!(format_source(&formatted).unwrap(), formatted);

    let single_line =
        format_source("@fret(1)\nbus Table{extern value:String;action reset()}\n").unwrap();
    assert!(single_line.contains("bus Table {"), "{single_line}");
    assert!(
        single_line.contains("extern value: String"),
        "{single_line}"
    );
    assert!(single_line.contains("action reset()"), "{single_line}");
    assert_eq!(format_source(&single_line).unwrap(), single_line);
}
