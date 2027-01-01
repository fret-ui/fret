use crate::support::{Bundle, compile};
use fret_compiler::{
    CompileOutput, HostSlotPresence, MemoryPackageFs, ResolvedLintConfig, Severity,
    SlotCardinality, SlotContract, compile_package_with_contracts, diff_app_abi,
};
use fret_loader::{BundleRole, RomRecordTag, SafeBytes, SectionKind};

fn app(source: &str, library: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("app/fret.toml", "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[dependencies]\nwidgets = { path = '../widgets' }\n");
    fs.insert_text("app/main.fret", source);
    fs.insert_text("widgets/fret.toml", "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'widgets.fret'\n");
    fs.insert_text("widgets/widgets.fret", library);
    compile(&fs, "app", None)
}

fn app_records(output: &CompileOutput) -> Vec<SafeBytes<'_>> {
    let snapshot = output.abi_snapshot.as_ref().unwrap();
    let bundle = Bundle::verify(
        output.fretb.as_deref().unwrap(),
        BundleRole::App,
        Some(snapshot.host_schema_hash),
    );
    bundle.host_bus();
    let app = output
        .node_sources
        .iter()
        .find(|node| node.path == "app/main.fret" && node.record == 0)
        .unwrap();
    let rom = SafeBytes::new(bundle.require_section(SectionKind::TemplateRom));
    let mut offset = 16;
    for _ in 0..rom.u32_le(0).unwrap() {
        let owner = rom.u16_le(offset).unwrap();
        let values = rom.u32_le(offset + 8).unwrap() as usize;
        let records = rom.u32_le(offset + 12).unwrap();
        offset += 16;
        let records: Vec<_> = (0..records)
            .map(|_| {
                let refs = usize::from(rom.u16_le(offset + 2).unwrap());
                let words = usize::from(rom.u16_le(offset + 18).unwrap());
                let len = 20 + (refs + words) * 4;
                let record = SafeBytes::new(rom.slice(offset, len).unwrap());
                offset += len;
                record
            })
            .collect();
        if owner == app.owner {
            return records;
        }
        offset += values * 20;
    }
    panic!("App template missing from ROM");
}

#[test]
fn reordering_library_payload_fields_preserves_named_binding_and_swaps_positional_binding() {
    for (payload, named_index) in [
        ("label: \"Label\", hint: \"Hint\"", 0),
        ("hint: \"Hint\", label: \"Label\"", 1),
    ] {
        let library =
            format!("@fret(1)\nexport component Field() {{ col {{ slot editor({payload}) }} }}\n");
        let output = app(
            r#"@fret(1)
import { Field } from "widgets"
export component App() {
    col {
        Field() { fill editor(label: named) { text(named) } }
        Field() { fill editor(positional, _) { text(positional) } }
    }
}
"#,
            &library,
        );
        let bindings: Vec<_> = app_records(&output)
            .into_iter()
            .filter(|record| {
                record.u16_le(0) == Some(RomRecordTag::FillArg as u16)
                    && record.u16_le(18) == Some(2)
            })
            .map(|record| {
                record
                    .u32_le(20 + 4 * usize::from(record.u16_le(2).unwrap()))
                    .unwrap()
            })
            .collect();
        // The first fill names its field. The second fill consumes both positions, including `_`.
        assert_eq!(bindings, [named_index, 0, 1], "{payload}");
    }
}

#[test]
fn host_slot_key_rename_in_a_library_breaks_the_app_attachment() {
    let source =
        "@fret(1)\nimport { Panel } from \"widgets\"\nexport component App() { Panel() }\n";
    let library = "@fret(1)\nexport component Panel() { host_slot(key: \"footer\") }\n";
    let old = app(source, library).abi_snapshot.unwrap();
    let new = app(source, &library.replace("footer", "status"))
        .abi_snapshot
        .unwrap();
    assert_eq!(
        old.host_slots,
        [(attachment("App", "footer"), HostSlotPresence::Unconditional)].into()
    );
    assert_eq!(
        new.host_slots,
        [(attachment("App", "status"), HostSlotPresence::Unconditional)].into()
    );
    let diagnostics = diff_app_abi(&old, &new, &ResolvedLintConfig::default(), "app/fret.toml");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].severity, Severity::Error);
    assert_eq!(diagnostics[0].code, "app_breaking_host_slot_removed");
    assert!(diagnostics[0].message.contains("`footer`"));
}

fn attachment(entry: &str, key: &str) -> (String, String) {
    (entry.to_owned(), key.to_owned())
}

#[test]
fn host_slot_contracts_follow_reexported_entries_not_unused_templates() {
    let source = r#"@fret(1)
export { Panel as Sidebar } from "widgets"
export component Dashboard() { host_slot(key: "footer") }
component Internal() { host_slot(key: "internal") }
"#;
    let library = r#"@fret(1)
export component Panel() { host_slot(key: "footer") }
export component Unused() { host_slot(key: "unused") }
"#;
    let old = app(source, library).abi_snapshot.unwrap();
    assert_eq!(
        old.host_slots,
        [
            (
                attachment("Dashboard", "footer"),
                HostSlotPresence::Unconditional
            ),
            (
                attachment("Sidebar", "footer"),
                HostSlotPresence::Unconditional
            ),
        ]
        .into()
    );
    let new = app(
        source,
        &library.replace(
            "Panel() { host_slot(key: \"footer\") }",
            "Panel() { frame }",
        ),
    )
    .abi_snapshot
    .unwrap();
    assert_eq!(
        new.host_slots,
        [(
            attachment("Dashboard", "footer"),
            HostSlotPresence::Unconditional
        )]
        .into()
    );
    assert_eq!(new.host_schema_hash, old.host_schema_hash);
    let diagnostics = diff_app_abi(&old, &new, &ResolvedLintConfig::default(), "app/fret.toml");
    let [diagnostic] = diagnostics.as_slice() else {
        panic!("{diagnostics:#?}");
    };
    assert_eq!(diagnostic.code, "app_breaking_host_slot_removed");
    assert!(diagnostic.message.contains("`Sidebar`"));
    assert!(diagnostic.message.contains("`footer`"));
}

#[test]
fn attachment_presence_follows_branches_and_caller_fills() {
    let library = r#"@fret(1)
export component Panel(show: Bool) {
    col {
        if show { slot editor { host_slot(key: "fallback") } }
        else { slot editor { host_slot(key: "fallback") } }
    }
}
"#;
    let source = r#"@fret(1)
import { Panel } from "widgets"
export component App(show: Bool = true) {
    Panel(show: show) { fill editor { host_slot(key: "mounted") } }
}
"#;
    let old = app(source, library).abi_snapshot.unwrap();
    let key = attachment("App", "mounted");
    assert_eq!(
        old.host_slots,
        [(key.clone(), HostSlotPresence::Unconditional)].into()
    );
    let conditional_library = library.replace(
        "else { slot editor { host_slot(key: \"fallback\") } }",
        "else { frame }",
    );
    let conditional = app(source, &conditional_library).abi_snapshot.unwrap();
    assert_eq!(
        conditional.host_slots,
        [(key, HostSlotPresence::Conditional)].into()
    );
    let removed = app(
        &source.replace(" { fill editor { host_slot(key: \"mounted\") } }", ""),
        &conditional_library,
    )
    .abi_snapshot
    .unwrap();
    assert_eq!(
        removed.host_slots,
        [(attachment("App", "fallback"), HostSlotPresence::Conditional)].into()
    );
    for (before, after, change) in [
        (&old, &conditional, "no longer unconditional"),
        (&conditional, &removed, "was removed"),
    ] {
        assert_eq!(before.host_schema_hash, after.host_schema_hash);
        let diagnostics = diff_app_abi(
            before,
            after,
            &ResolvedLintConfig::default(),
            "app/fret.toml",
        );
        let [diagnostic] = diagnostics.as_slice() else {
            panic!("{diagnostics:#?}");
        };
        assert_eq!(diagnostic.code, "app_breaking_host_slot_removed");
        assert!(diagnostic.message.contains(change));
    }
    assert!(
        diff_app_abi(
            &conditional,
            &old,
            &ResolvedLintConfig::default(),
            "app/fret.toml"
        )
        .is_empty()
    );
}

#[test]
fn omitted_and_explicitly_empty_caption_bodies_stay_distinct_in_the_bundle() {
    let library = "@fret(1)\nexport component Caption() { col { slot { text(\"Fallback\") } } }\n";
    for (call, expected_children) in [("Caption()", 0), ("Caption() {}", 1)] {
        let output = app(
            &format!(
                "@fret(1)\nimport {{ Caption }} from \"widgets\"\nexport component App() {{ {call} }}\n"
            ),
            library,
        );
        let records = app_records(&output);
        let bodies: Vec<_> = records
            .iter()
            .filter(|record| record.u16_le(0) == Some(RomRecordTag::NodeBody as u16))
            .collect();
        assert_eq!(bodies.len(), expected_children, "{call}");
        for body in bodies {
            assert_eq!(
                body.u32_le(4),
                Some(1),
                "explicit body has no child records"
            );
        }
    }
}

#[test]
fn public_entry_rename_is_breaking_even_without_ports_or_attachments() {
    let library = r#"@fret(1)
component InternalRow() { frame }
component Preview(row_template: String) { frame }
export component Panel() { Preview(row_template: "InternalRow") }
"#;
    let source = r#"@fret(1)
export { Panel as Sidebar } from "widgets"
export component Main() { frame }
export(package) component LocalPreview() { frame }
export component Generic<T>(value: T) { frame }
component Local() { frame }
"#;
    let compiled = app(source, library);
    assert_eq!(compiled.internal_row_entries, ["widgets::InternalRow"]);
    let old = compiled.abi_snapshot.unwrap();
    assert_eq!(
        old.public_entries,
        Some(["Main".to_owned(), "Sidebar".to_owned()].into())
    );
    for name in ["Main", "Sidebar"] {
        let new = app(&source.replace(name, "Details"), library)
            .abi_snapshot
            .unwrap();
        assert_eq!(old.host_schema_hash, new.host_schema_hash);
        let diagnostics = diff_app_abi(&old, &new, &ResolvedLintConfig::default(), "app/fret.toml");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "app_breaking_entry_removed");
        assert_eq!(diagnostics[0].severity, Severity::Error);
        assert!(diagnostics[0].message.contains(name));
    }
    let new = app(&source.replace("Local", "Helper"), library)
        .abi_snapshot
        .unwrap();
    assert!(diff_app_abi(&old, &new, &ResolvedLintConfig::default(), "app/fret.toml").is_empty());
    let alias_kept = app(
        &source.replace("Panel as Sidebar", "Details as Sidebar"),
        &library.replace("Panel", "Details"),
    )
    .abi_snapshot
    .unwrap();
    assert_eq!(old.public_entries, alias_kept.public_entries);
    assert!(
        diff_app_abi(
            &old,
            &alias_kept,
            &ResolvedLintConfig::default(),
            "app/fret.toml"
        )
        .is_empty()
    );
    let added = app(
        &format!("{source}export component More() {{ frame }}\n"),
        library,
    )
    .abi_snapshot
    .unwrap();
    assert!(
        diff_app_abi(
            &old,
            &added,
            &ResolvedLintConfig::default(),
            "app/fret.toml"
        )
        .is_empty()
    );
}

#[test]
fn removing_a_zero_port_subpath_entry_breaks_the_app_contract() {
    let compile_subpath = |subpath: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'./panels' = 'src/panels.fret'\n");
        fs.insert_text(
            "src/main.fret",
            "@fret(1)\nexport component Main() { frame }\n",
        );
        fs.insert_text(
            "src/panel.fret",
            "@fret(1)\nexport component Panel() { frame }\n",
        );
        fs.insert_text("src/panels.fret", subpath);
        compile(&fs, "", None).abi_snapshot.unwrap()
    };
    let source = r#"@fret(1)
export { Panel as Sidebar } from "./panel.fret"
export component QuickView() { frame }
component PrivatePanel() { frame }
export component Generic<T>(value: T) { frame }
"#;
    let old = compile_subpath(source);
    let new = compile_subpath(&source.replace("export component QuickView() { frame }\n", ""));
    assert_eq!(
        old.public_entries,
        Some(["Main", "QuickView", "Sidebar"].map(str::to_owned).into())
    );
    assert_eq!(
        new.public_entries,
        Some(["Main", "Sidebar"].map(str::to_owned).into())
    );
    assert_eq!(old.host_schema_hash, new.host_schema_hash);
    let diagnostics = diff_app_abi(&old, &new, &ResolvedLintConfig::default(), "fret.toml");
    let [diagnostic] = diagnostics.as_slice() else {
        panic!("{diagnostics:#?}");
    };
    assert_eq!(diagnostic.code, "app_breaking_entry_removed");
    assert_eq!(diagnostic.severity, Severity::Error);
    assert!(diagnostic.message.contains("`QuickView`"));
}

#[test]
fn snapshots_without_public_entry_coverage_still_report_other_breaks() {
    let library = "@fret(1)\nexport component Panel() { frame }\n";
    let source = "@fret(1)\nexport component Main() { host_slot(key: \"fields\") }\n";
    let old = app(source, library).abi_snapshot.unwrap();
    let new = app(&source.replace("fields", "tools"), library)
        .abi_snapshot
        .unwrap();
    let mut old = old;
    old.public_entries = None;
    let diagnostics = diff_app_abi(&old, &new, &ResolvedLintConfig::default(), "app/fret.toml");
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(diagnostics[0].code, "app_entry_snapshot_incomplete");
    assert_eq!(diagnostics[0].severity, Severity::Warning);
    assert_eq!(diagnostics[1].code, "app_breaking_host_slot_removed");
}

fn library(source: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'widgets.fret'\n");
    fs.insert_text("widgets.fret", source);
    let output = compile_package_with_contracts(&fs, "", None, &Default::default());
    assert!(
        output
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        output.diagnostics
    );
    output
}

fn editor_slot(output: &CompileOutput) -> &SlotContract {
    output.component_contracts["widgets.fret"]
        .values()
        .flat_map(|component| &component.slots)
        .find(|slot| slot.name() == "editor")
        .unwrap()
}

#[test]
fn slot_contract_detects_removing_a_fallback_from_an_anchored_slot() {
    let source = r#"@fret(1)
export component Panel() {
    row { slot editor(anchor: true, label: "Title") { text("Default") } }
}
"#;
    let old = library(source);
    let new = library(&source.replace(" { text(\"Default\") }", ""));
    let (before, after) = (editor_slot(&old), editor_slot(&new));
    assert_eq!(before.fields(), after.fields());
    assert_eq!(before.fields()[0].ty(), "String");
    for slot in [before, after] {
        assert_eq!(slot.cardinality(), SlotCardinality::ExactOne);
        assert!(slot.anchored());
        assert!(!slot.repeatable());
    }
    assert!(!before.required() && before.has_fallback());
    assert!(after.required() && !after.has_fallback());
}

#[test]
fn slot_contract_inherits_call_constraints_through_branches_loops_and_relays() {
    let source = r#"@fret(1)
skin Decorated { part target { bg: #fff } }
component Inner(flag: Bool) {
    row {
        for item in [1, 2] key item {
            if flag { row { slot body { frame } } }
            else { row { slot body { frame } } }
        }
    }
}
export component Outer(flag: Bool = false) {
    Inner(flag: flag) { fill body => slot editor { frame } }
}
"#;
    let tight = source
        .replace("slot body", "slot body(anchor: true, part: target)")
        .replace("if flag { row {", "if flag { row(skin: Decorated) {");
    let old = library(source);
    let new = library(&tight);
    let (before, after) = (editor_slot(&old), editor_slot(&new));
    assert_eq!(before.cardinality(), SlotCardinality::Any);
    assert_eq!(before.capability_mask(), 0);
    assert!(!before.anchored());
    assert_eq!(after.cardinality(), SlotCardinality::ExactOne);
    assert_eq!(after.capability_mask(), fret_loader::schema::CAP_PAINT);
    assert_eq!(after.part(), Some("target"));
    assert!(after.anchored());
    for slot in [before, after] {
        assert!(slot.repeatable() && slot.has_fallback() && !slot.required());
    }
}

#[test]
fn relayed_slot_parts_are_independent_of_branch_order() {
    let source = r#"@fret(1)
skin ChromeSkin { part chrome { bg: #fff } }
skin ContentSkin { part content { color: #fff } }
component Chrome() { row(skin: ChromeSkin) { slot body(part: chrome) } }
component Content() { row(skin: ContentSkin) { slot body(part: content) } }
export component Panel(flag: Bool = false) {
    if flag { FIRST() { fill body => slot editor { frame } } }
    else { SECOND() { fill body => slot editor { frame } } }
}
"#;
    let forward = library(
        &source
            .replace("FIRST", "Chrome")
            .replace("SECOND", "Content"),
    );
    let reverse = library(
        &source
            .replace("FIRST", "Content")
            .replace("SECOND", "Chrome"),
    );
    let slot = editor_slot(&forward);
    assert_eq!(slot.part(), None);
    assert_eq!(
        slot.parts(),
        &["chrome", "content"].map(str::to_owned).into()
    );
    assert_eq!(slot.cardinality(), SlotCardinality::ExactOne);
    assert_eq!(
        slot.capability_mask(),
        fret_loader::schema::CAP_PAINT | fret_loader::schema::CAP_TYPOGRAPHY
    );
    assert_eq!(slot, editor_slot(&reverse));
}

#[test]
fn source_names_and_offsets_are_outside_the_binary_image() {
    let source = r#"@fret(1)
export component Main() {
    frame &tank(w: 32px) {}
}"#;
    let library = "@fret(1)\nexport component Card() { frame {} }";
    let mut first = app(source, library);
    let tank = first
        .node_sources
        .iter()
        .find(|n| n.handle.as_deref() == Some("tank"))
        .unwrap();
    assert_eq!(tank.position, (3, 5));
    assert_eq!(tank.component, "Main");
    assert_eq!(tank.path, "app/main.fret");
    assert_eq!(tank.span.0 as usize, source.find("frame").unwrap());
    let shifted = app(&source.replace("    frame", "        frame"), library);
    assert_ne!(first.node_sources, shifted.node_sources);
    first.node_sources.clear();
    assert_eq!(first.fretb.unwrap(), shifted.fretb.unwrap());
}

#[test]
fn skin_composition_preserves_public_parameters_and_part_contracts() {
    let source = r#"@fret(1)
skin Base { opacity: 0.75 }
export skin Accent(flag: Bool = false) { when flag { opacity: 0.5 } }
export component Panel() { row(skin: Base) as export part panel: Skin<Paint> }
"#;
    let layered = source
        .replace("when flag { opacity: 0.5 }", "when flag { ...Base }")
        .replace("skin: Base", "skin: [Base, Accent(flag: true)]");
    let old = library(source);
    let new = library(&layered);
    assert!(old.public_interface.is_some() && new.public_interface.is_some());
    let before = old.library_api_snapshot.unwrap();
    let after = new.library_api_snapshot.unwrap();
    assert!(
        fret_compiler::diff_library_api(&before, &after, &Default::default(), "fret.toml")
            .is_empty()
    );
    let changed = library(&layered.replace("flag", "enabled"))
        .library_api_snapshot
        .unwrap();
    assert!(
        !fret_compiler::diff_library_api(&before, &changed, &Default::default(), "fret.toml")
            .is_empty()
    );
}
