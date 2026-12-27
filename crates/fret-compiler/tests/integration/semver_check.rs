use crate::support::{Bundle, compile};
use fret_compiler::semver_check::{AbiSnapshot, HostSlotPresence, diff_app_abi};
use fret_compiler::{
    CompilerDiagnostic, LibrarySymbol, MemoryPackageFs, ParameterDirection, ResolvedLintConfig,
    Severity, blake3_64, compile_package_with_contracts, diff_library_api, parse_manifest,
};
use fret_loader::{
    BundleRole, ENTRY_PORT_FLAG_INOUT, ENTRY_PORT_FLAG_REQUIRED, EntryPortKind,
    SLOT_TYPE_TAG_DISCRETE_ENUM, SectionKind, verify_host_bus_bindings,
};
use serde::Deserialize;

#[path = "../../src/json.rs"]
mod json;

const ROOT: &str = "dashboard";
const MANIFEST_PATH: &str = "dashboard/fret.toml";
const MANIFEST: &str = r#"
[package]
name = "dashboard"
version = "1.4.0"
role = "app"
entry = "src/dashboard.fret"

[exports]
"." = "src/dashboard.fret"
"#;

const SOURCE: &str = r#"@fret(1)
export enum Tone { Calm, Urgent }

export tokens DashboardTokens {
    ink: Color = #e2ecff
    tone: Tone = .Calm
}

skin PanelSkin {
    bg: $DashboardTokens.ink
}

extern readonly counter: Int = "dashboard.counter"
action submit(sequence: Int) = "dashboard.submit"

export component Dashboard(inout! selection: Int) {
    event changed(value: Int)
    out current: Int = selection
    state caption: String = "Status"

    frame &panel(pad: 8dp, skin: PanelSkin) as export part panel: Skin<Paint, Typography> {
        text(caption)
    }
}
"#;

const PANEL: &str = "as export part panel: Skin<Paint, Typography>";
const INK: &str = "DashboardTokens.ink";
const TONE: &str = "DashboardTokens.tone";

#[derive(Debug)]
struct CompiledApp {
    snapshot: AbiSnapshot,
    host_bus: Vec<u8>,
}

#[track_caller]
fn compile_app(source: &str) -> CompiledApp {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(MANIFEST_PATH, MANIFEST);
    fs.insert_text("dashboard/src/dashboard.fret", source);
    let output = compile(&fs, ROOT, None);
    let snapshot = output.abi_snapshot.expect("App ABI snapshot");
    let bundle = Bundle::verify(
        output.fretb.as_deref().expect("App .fretb"),
        BundleRole::App,
        Some(snapshot.host_schema_hash),
    );
    assert_eq!(snapshot.presentation_hash, bundle.header.presentation_hash);
    bundle.host_bus();
    CompiledApp {
        snapshot,
        host_bus: bundle
            .require_section(SectionKind::HostBusBindings)
            .to_vec(),
    }
}

#[track_caller]
fn edit(from: &str, to: &str) -> String {
    assert_eq!(SOURCE.matches(from).count(), 1, "fixture edit of {from:?}");
    SOURCE.replacen(from, to, 1)
}

fn diff(old: &CompiledApp, new: &CompiledApp) -> Vec<CompilerDiagnostic> {
    diff_app_abi(
        &old.snapshot,
        &new.snapshot,
        &ResolvedLintConfig::default(),
        MANIFEST_PATH,
    )
}

#[track_caller]
fn assert_diagnostic(
    old: &CompiledApp,
    new: &CompiledApp,
    rule: &str,
    severity: Severity,
    impact: &str,
) {
    let diagnostics = diff(old, new);
    let [diagnostic] = diagnostics.as_slice() else {
        panic!("expected only {rule}, got {diagnostics:#?}");
    };
    assert_eq!(diagnostic.code, rule, "{diagnostic}");
    assert_eq!(diagnostic.severity, severity, "{diagnostic}");
    assert_eq!(diagnostic.path, MANIFEST_PATH);
    assert!(diagnostic.message.contains(impact), "{diagnostic}");
}

#[test]
fn forwarded_entry_event_is_part_of_the_app_abi() {
    let source = r#"@fret(1)
component Child() {
    event edit(value: Int)
    row
}
export component Main() { Child() { export on { edited = edit } } }
"#;
    let previous = compile_app(source);
    for (current, reason) in [
        (
            source.replace("edited = edit", "renamed = edit"),
            "was removed or renamed",
        ),
        (
            source.replace("value: Int", "value: String"),
            "changed its payload signature",
        ),
        (
            source.replace(" { export on { edited = edit } }", ""),
            "was removed or renamed",
        ),
    ] {
        let diagnostics = diff(&previous, &compile_app(&current));
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "app_breaking_entry_event_changed"
                    && diagnostic.severity == Severity::Error
                    && diagnostic.message.contains(reason)
            }),
            "{diagnostics:#?}"
        );
    }
}

#[test]
fn presentation_changes_preserve_the_host_schema() {
    let old = compile_app(SOURCE);
    for (from, to) in [
        ("pad: 8dp", "pad: 12dp"),
        ("bg: $DashboardTokens.ink", "bg: #1a253d"),
        ("#e2ecff", "#afbea6"),
        ("= .Calm", "= .Urgent"),
        (
            "state caption: String = \"Status\"",
            "state caption: String = \"Ready\"",
        ),
    ] {
        let new = compile_app(&edit(from, to));
        assert_ne!(
            old.snapshot.presentation_hash, new.snapshot.presentation_hash,
            "{from}"
        );
        assert_eq!(
            old.snapshot.host_schema_hash, new.snapshot.host_schema_hash,
            "{from}"
        );
        assert_eq!(old.host_bus, new.host_bus, "{from}");
        assert!(
            diff(&old, &new).is_empty(),
            "{from}: {:#?}",
            diff(&old, &new)
        );
    }
}

#[test]
fn removing_or_renaming_a_host_slot_breaks_host_attachments() {
    let attachment = "host_slot(key: \"sidebar\")";
    let old = compile_app(&edit("text(caption)", attachment));
    assert_eq!(
        old.snapshot.host_slots[&("Dashboard".into(), "sidebar".into())],
        HostSlotPresence::Unconditional
    );
    for replacement in ["text(caption)", "host_slot(key: \"drawer\")"] {
        let new = compile_app(&edit("text(caption)", replacement));
        assert_eq!(old.snapshot.host_schema_hash, new.snapshot.host_schema_hash);
        assert_diagnostic(
            &old,
            &new,
            "app_breaking_host_slot_removed",
            Severity::Error,
            "`sidebar`",
        );
    }
}

#[test]
fn additive_host_slots_and_color_changes_are_compatible() {
    let old_source = edit("text(caption)", "host_slot(key: \"sidebar\")");
    let old = compile_app(&old_source);
    let added = compile_app(&old_source.replace(
        "host_slot(key: \"sidebar\")",
        "col { host_slot(key: \"toast\"); host_slot(key: \"sidebar\") }",
    ));
    assert!(
        added
            .snapshot
            .host_slots
            .iter()
            .map(|((entry, key), &presence)| (entry.as_str(), key.as_str(), presence))
            .eq([
                ("Dashboard", "sidebar", HostSlotPresence::Unconditional),
                ("Dashboard", "toast", HostSlotPresence::Unconditional),
            ])
    );
    assert_eq!(
        old.snapshot.host_schema_hash,
        added.snapshot.host_schema_hash
    );
    assert!(diff(&old, &added).is_empty());

    let styled = compile_app(&old_source.replace("#e2ecff", "#afbea6"));
    assert_ne!(
        old.snapshot.presentation_hash,
        styled.snapshot.presentation_hash
    );
    assert_eq!(old.snapshot.host_slots, styled.snapshot.host_slots);
    assert_eq!(
        old.snapshot.host_schema_hash,
        styled.snapshot.host_schema_hash
    );
    assert!(diff(&old, &styled).is_empty());
}

#[test]
fn adding_or_reordering_tokens_is_compatible() {
    let old = compile_app(SOURCE);
    let fields = "ink: Color = #e2ecff\n    tone: Tone = .Calm";
    let new = compile_app(&edit(
        fields,
        "tone: Tone = .Calm\n    accent: Color = #cf9652\n    ink: Color = #e2ecff",
    ));
    assert_eq!(old.snapshot.exported_tokens.len(), 2);
    assert_eq!(new.snapshot.exported_tokens.len(), 3);
    assert!(
        new.snapshot
            .exported_tokens
            .contains_key("DashboardTokens.accent")
    );
    for (path, token) in &old.snapshot.exported_tokens {
        let retained = &new.snapshot.exported_tokens[path];
        assert_eq!(retained.slot_type_tag, token.slot_type_tag);
        assert_eq!(retained.type_abi_hash, token.type_abi_hash);
    }
    let diagnostics = diff(&old, &new);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
}

#[test]
fn changing_or_removing_an_exported_token_alias_preserves_abi() {
    let with_alias = |alias: &str| {
        SOURCE
            .replace(
                "tokens DashboardTokens {",
                &format!("tokens DashboardTokens as {alias} {{"),
            )
            .replace("$DashboardTokens.ink", &format!("${alias}.ink"))
    };
    let old = compile_app(&with_alias("dashboard"));
    for new in [compile_app(&with_alias("palette")), compile_app(SOURCE)] {
        let diagnostics = diff(&old, &new);
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        assert_eq!(new.snapshot.exported_tokens, old.snapshot.exported_tokens);
    }
    assert!(
        old.snapshot
            .exported_tokens
            .keys()
            .map(String::as_str)
            .eq([INK, TONE])
    );
}

#[test]
fn expanding_part_capabilities_is_compatible_and_narrowing_is_an_error() {
    let old = compile_app(SOURCE);
    let key = ("Dashboard".to_owned(), "panel".to_owned());
    let original = old.snapshot.export_parts[&key];
    assert_eq!(original.count_ones(), 2);

    let expanded = compile_app(&edit(
        PANEL,
        "as export part panel: Skin<Paint, Typography, Motion>",
    ));
    let expanded_mask = expanded.snapshot.export_parts[&key];
    assert_eq!(expanded_mask & original, original);
    assert_eq!((expanded_mask ^ original).count_ones(), 1);
    let diagnostics = diff(&old, &expanded);
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");

    let narrowed = compile_app(&edit(PANEL, "as export part panel: Skin<Paint>"));
    let narrowed_mask = narrowed.snapshot.export_parts[&key];
    assert_eq!(narrowed_mask & original, narrowed_mask);
    assert_eq!((narrowed_mask ^ original).count_ones(), 1);
    assert_diagnostic(
        &old,
        &narrowed,
        "mod_breaking_cap_narrowed",
        Severity::Error,
        "W602",
    );
}

#[test]
fn removing_or_renaming_an_export_part_warns_about_stale_mods() {
    let old = compile_app(SOURCE);
    let key = ("Dashboard".to_owned(), "panel".to_owned());
    assert!(old.snapshot.export_parts.contains_key(&key));

    let removed = compile_app(&edit(PANEL, "as part panel: Skin<Paint, Typography>"));
    assert!(!removed.snapshot.export_parts.contains_key(&key));
    assert_diagnostic(
        &old,
        &removed,
        "mod_breaking_part_removed",
        Severity::Warning,
        "W601",
    );

    let renamed = compile_app(&edit(
        PANEL,
        "as export part chrome: Skin<Paint, Typography>",
    ));
    assert_eq!(
        renamed.snapshot.export_parts[&("Dashboard".to_owned(), "chrome".to_owned())],
        old.snapshot.export_parts[&key]
    );
    assert_diagnostic(
        &old,
        &renamed,
        "mod_breaking_part_removed",
        Severity::Warning,
        "W601",
    );
}

#[test]
fn removing_or_retyping_an_exported_token_breaks_mod_abi() {
    let old = compile_app(SOURCE);
    assert!(old.snapshot.exported_tokens.contains_key(INK));
    let source = SOURCE.replace("bg: $DashboardTokens.ink", "bg: #e2ecff");
    let removed = compile_app(&source.replace("    ink: Color = #e2ecff\n", ""));
    assert!(!removed.snapshot.exported_tokens.contains_key(INK));
    assert_diagnostic(
        &old,
        &removed,
        "mod_breaking_token_abi",
        Severity::Error,
        "E612",
    );

    let retyped = compile_app(&source.replace("ink: Color = #e2ecff", "ink: Length = 8dp"));
    assert_ne!(
        old.snapshot.exported_tokens[INK].slot_type_tag,
        retyped.snapshot.exported_tokens[INK].slot_type_tag
    );
    assert_diagnostic(
        &old,
        &retyped,
        "mod_breaking_token_abi",
        Severity::Error,
        "E612",
    );
}

#[test]
fn discrete_enum_variant_additions_and_reordering_break_token_abi() {
    let old = compile_app(SOURCE);
    let original = &old.snapshot.exported_tokens[TONE];
    assert_eq!(original.slot_type_tag, SLOT_TYPE_TAG_DISCRETE_ENUM);
    assert_ne!(original.type_abi_hash, 0);

    for variants in ["Calm, Urgent, Critical", "Urgent, Calm"] {
        let new = compile_app(&edit("Calm, Urgent", variants));
        let changed = &new.snapshot.exported_tokens[TONE];
        assert_eq!(changed.slot_type_tag, original.slot_type_tag);
        assert_ne!(changed.type_abi_hash, original.type_abi_hash, "{variants}");
        assert_eq!(old.snapshot.host_schema_hash, new.snapshot.host_schema_hash);
        assert_diagnostic(
            &old,
            &new,
            "mod_breaking_token_abi",
            Severity::Error,
            "E612",
        );
    }
}

#[test]
fn extern_and_action_contract_changes_require_host_rebuilds() {
    let old = compile_app(SOURCE);
    for (from, to) in [
        (
            "extern readonly counter: Int = \"dashboard.counter\"",
            "extern readonly counter: Int = \"dashboard.counter\"\nextern readonly paused: Bool = \"dashboard.paused\"",
        ),
        ("counter: Int", "counter: Number"),
        (
            "action submit(sequence: Int) = \"dashboard.submit\"",
            "action submit(sequence: Int) = \"dashboard.submit\"\naction dismiss() = \"dashboard.dismiss\"",
        ),
        ("submit(sequence: Int)", "submit(sequence: Number)"),
    ] {
        let new = compile_app(&edit(from, to));
        assert_ne!(old.host_bus, new.host_bus, "{from}");
        assert_ne!(
            old.snapshot.host_schema_hash, new.snapshot.host_schema_hash,
            "{from}"
        );
        assert_diagnostic(
            &old,
            &new,
            "host_schema_hash_changed",
            Severity::Warning,
            "FFI",
        );
    }
}

#[test]
fn entry_port_signatures_are_bound_to_the_host_schema() {
    let old = compile_app(SOURCE);
    let bindings = verify_host_bus_bindings(&old.host_bus).unwrap();
    assert_eq!(bindings.header.entry_port_count, 3);
    for (index, (name, kind)) in [
        ("changed", EntryPortKind::Event),
        ("current", EntryPortKind::Out),
        ("selection", EntryPortKind::CompParam),
    ]
    .into_iter()
    .enumerate()
    {
        let port = bindings.entry_port(index).expect("entry port");
        assert_eq!(port.comp_name_hash, blake3_64(b"Dashboard"));
        assert_eq!(port.port_name_hash, blake3_64(name.as_bytes()));
        assert_eq!(port.port_kind, kind);
        if kind == EntryPortKind::CompParam {
            assert_eq!(port.flags, ENTRY_PORT_FLAG_INOUT | ENTRY_PORT_FLAG_REQUIRED);
        }
    }

    for (from, to) in [
        ("selection: Int)", "selection: Int, compact: Bool = false)"),
        ("event changed(value: Int)", "event changed(value: Number)"),
        (
            "out current: Int = selection",
            "out current: Bool = selection > 0",
        ),
    ] {
        let new = compile_app(&edit(from, to));
        assert_ne!(old.host_bus, new.host_bus, "{from}");
        assert_ne!(
            old.snapshot.host_schema_hash, new.snapshot.host_schema_hash,
            "{from}"
        );
        let diagnostics = diff(&old, &new);
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "host_schema_hash_changed"
                    && diagnostic.severity == Severity::Warning
                    && diagnostic.message.contains("FFI")
            }),
            "{diagnostics:#?}"
        );
        assert_eq!(
            diagnostics.len(),
            if from.starts_with("event ") { 2 } else { 1 }
        );
        if from.starts_with("event ") {
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code == "app_breaking_entry_event_changed")
            );
        }
    }
}

#[test]
fn semver_check_respects_manifest_lint_levels() {
    let old = compile_app(SOURCE);
    let new = compile_app(&edit(PANEL, ""));
    let fs = MemoryPackageFs::new();
    for (level, severity) in [
        ("allow", None),
        ("deny", Some(Severity::Error)),
        ("forbid", Some(Severity::Error)),
    ] {
        let (manifest, _, diagnostics) = parse_manifest(
            &fs,
            ROOT,
            &format!("{MANIFEST}\n[lints]\nmod_breaking_part_removed = \"{level}\"\n"),
            None,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
        let diagnostics = diff_app_abi(
            &old.snapshot,
            &new.snapshot,
            &manifest.unwrap().lints,
            MANIFEST_PATH,
        );
        match severity {
            None => assert!(diagnostics.is_empty(), "{diagnostics:#?}"),
            Some(expected) => {
                assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
                assert_eq!(diagnostics[0].code, "mod_breaking_part_removed");
                assert_eq!(diagnostics[0].severity, expected);
            }
        }
    }
}

#[test]
fn a_frozen_host_can_omit_only_defaulted_parameters() {
    let before = compile_app(
        "@fret(1)\nexport component Main(title: String = \"Inspector\") { text(title) }\n",
    );
    let after = compile_app("@fret(1)\nexport component Main(title: String) { text(title) }\n");
    assert!(
        diff(&before, &after)
            .iter()
            .any(|d| d.severity == Severity::Error
                && d.code == "app_breaking_entry_param_required"
                && d.message.contains("title"))
    );
    assert!(
        diff(&after, &before)
            .iter()
            .all(|d| d.severity != Severity::Error)
    );
}

#[test]
fn an_existing_zero_parameter_entry_cannot_add_a_required_input() {
    let before = compile_app("@fret(1)\nexport component Main() { frame }\n");
    assert_eq!(before.snapshot.entry_parameters, Some(Default::default()));
    let after = compile_app("@fret(1)\nexport component Main(title: String) { text(title) }\n");
    let diagnostics = diff(&before, &after);
    let errors: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    let [error] = errors.as_slice() else {
        panic!("{diagnostics:#?}");
    };
    assert_eq!(error.code, "app_breaking_entry_param_required");
    assert!(
        error
            .message
            .contains("`Main` now requires parameter `title`")
    );
}

#[test]
fn missing_app_entry_aliases_are_reported_even_with_complete_explicit_exports() {
    let complete = compile_app(SOURCE);
    let mut missing = compile_app(SOURCE);
    assert!(missing.snapshot.app_entry_facade.take().is_some());
    assert!(missing.snapshot.entry_facades.as_ref().unwrap()["."].contains_key("Dashboard"));
    for (old, new) in [
        (&complete, &missing),
        (&missing, &complete),
        (&missing, &missing),
    ] {
        assert_diagnostic(
            old,
            new,
            "app_entry_snapshot_incomplete",
            Severity::Warning,
            "app entry alias metadata",
        );
    }
}

#[test]
fn explicit_root_removal_is_checked_even_without_app_entry_aliases() {
    let mut before = compile_app(SOURCE);
    before.snapshot.app_entry_facade = None;
    let mut after = compile_app(SOURCE);
    after.snapshot.entry_facades.as_mut().unwrap().remove(".");
    let diagnostics = diff(&before, &after);
    let [removed, incomplete] = diagnostics.as_slice() else {
        panic!("{diagnostics:#?}");
    };
    assert_eq!(removed.code, "app_breaking_entry_removed");
    assert_eq!(removed.severity, Severity::Error);
    assert!(
        removed
            .message
            .contains("public export `.` entry `Dashboard` was removed")
    );
    assert_eq!(incomplete.code, "app_entry_snapshot_incomplete");
    assert_eq!(incomplete.severity, Severity::Warning);
}

#[test]
fn an_app_entry_remains_mountable_without_a_manifest_export() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(MANIFEST_PATH, MANIFEST.split_once("[exports]").unwrap().0);
    fs.insert_text(
        "dashboard/src/dashboard.fret",
        "@fret(1)\nexport component Main(title: String) { text(title) }\n",
    );
    let output = compile_package_with_contracts(&fs, ROOT, None, &Default::default());
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
    assert!(output.fretb.is_some());
    let interface = output.public_interface.unwrap();
    let entry = interface.entry(".", "Main").unwrap();
    assert!(entry.parameters["title"].required());
    assert_eq!(interface.mounts().collect::<Vec<_>>(), [("Main", entry)]);
    let abi = output.abi_snapshot.unwrap();
    assert_eq!(abi.public_entries, Some(["Main".into()].into()));
    assert_eq!(abi.entry_facades, Some(Default::default()));
    assert!(abi.entry_parameters.unwrap()[&("Main".into(), "title".into())]);
    assert!(abi.app_entry_facade.unwrap()["Main"]["title"]);
}

#[test]
fn app_facade_snapshot_bounds_shared_namespace_expansion() {
    let compile_diamond = |layers: usize, leaf: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            MANIFEST_PATH,
            format!("{MANIFEST}\n'./aliases' = 'src/layer0.fret'\n"),
        );
        fs.insert_text(
            "dashboard/src/dashboard.fret",
            "@fret(1)\nexport component Main() { frame }\n",
        );
        for layer in 0..layers {
            let next = layer + 1;
            fs.insert_text(
                format!("dashboard/src/layer{layer}.fret"),
                format!("@fret(1)\nexport import \"./layer{next}.fret\" as a\nexport import \"./layer{next}.fret\" as b\n"),
            );
        }
        fs.insert_text(
            format!("dashboard/src/layer{layers}.fret"),
            format!("@fret(1)\n{leaf}\n"),
        );
        let output = compile(&fs, ROOT, None);
        assert!(output.fretb.is_some());
        let snapshot = output.abi_snapshot.unwrap();
        assert_eq!(snapshot.public_entries, Some(["Main".into()].into()));
        snapshot
    };
    let component = "export component Leaf() { frame }";
    let small = compile_diamond(3, component);
    assert_eq!(small.entry_facades.as_ref().unwrap()["./aliases"].len(), 8);

    for leaf in [component, "export const value: Int = 1"] {
        let large = compile_diamond(24, leaf);
        assert!(large.entry_facades.is_none());
        let report = diff_app_abi(
            &large,
            &small,
            &ResolvedLintConfig::default(),
            MANIFEST_PATH,
        );
        assert_eq!(report.len(), 1, "{report:#?}");
        assert_eq!(report[0].code, "app_entry_snapshot_incomplete");
    }
}

#[test]
fn subpath_entries_and_reexport_aliases_record_parameter_requiredness() {
    let compile_panels = |default: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            MANIFEST_PATH,
            format!("{MANIFEST}\n'./panels' = 'src/panels.fret'\n"),
        );
        fs.insert_text(
            "dashboard/src/dashboard.fret",
            "@fret(1)\nexport component Main() { frame }\n",
        );
        fs.insert_text(
            "dashboard/src/panels.fret",
            format!("@fret(1)\nexport {{ Panel as Sidebar }} from \"./panel.fret\"\nexport component Preview(title: String{default}) {{ text(title) }}\n"),
        );
        fs.insert_text(
            "dashboard/src/panel.fret",
            format!("@fret(1)\nexport component Panel(title: String{default}) {{ text(title) }}\n"),
        );
        compile(&fs, ROOT, None).abi_snapshot.unwrap()
    };
    let old = compile_panels(" = \"Inspector\"");
    let new = compile_panels("");
    assert_eq!(old.host_schema_hash, new.host_schema_hash);
    assert_eq!(
        old.public_entries,
        Some(["Main", "Preview", "Sidebar"].map(str::to_owned).into())
    );
    for (snapshot, required) in [(&old, false), (&new, true)] {
        assert_eq!(
            snapshot.entry_parameters,
            Some(
                ["Preview", "Sidebar"]
                    .map(|name| ((name.to_owned(), "title".to_owned()), required))
                    .into()
            )
        );
    }
    let diagnostics = diff_app_abi(&old, &new, &ResolvedLintConfig::default(), MANIFEST_PATH);
    assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
    for (diagnostic, name) in diagnostics.iter().zip(["Preview", "Sidebar"]) {
        assert_eq!(diagnostic.code, "app_breaking_entry_param_required");
        assert_eq!(diagnostic.severity, Severity::Error);
        assert!(
            diagnostic
                .message
                .contains(&format!("`{name}` now requires parameter `title`"))
        );
    }
}

#[test]
fn a_subpath_alias_keeps_its_own_contract_when_a_root_mount_has_the_same_name() {
    let compile = |role: &str, default: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            MANIFEST_PATH,
            format!(
                "{}\n'./panels' = 'src/panels.fret'\n",
                MANIFEST.replace("\"app\"", role)
            ),
        );
        fs.insert_text(
            "dashboard/src/dashboard.fret",
            "@fret(1)\nexport component Sidebar() { frame }\n",
        );
        fs.insert_text(
            "dashboard/src/panels.fret",
            "@fret(1)\nexport { Panel as Sidebar } from \"./panel.fret\"\n",
        );
        fs.insert_text("dashboard/src/panel.fret", format!(
            "@fret(1)\nexport component Panel(label: String{default}, inout value: Bool = state(false), inout! writer: Bool) {{\n    out active: Bool = value\n    event activated(value: Bool)\n    text(label)\n}}\n"
        ));
        let output = compile_package_with_contracts(&fs, ROOT, None, &Default::default());
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        output
    };
    let old_app = compile("'app'", " = \"Inspector\"");
    let old_library = compile("'library'", " = \"Inspector\"");
    let app_interface = old_app.public_interface.as_ref().unwrap();
    let library_interface = old_library.public_interface.as_ref().unwrap();
    let entry = app_interface.entry("./panels", "Sidebar").unwrap();
    assert_eq!(
        entry,
        library_interface.entry("./panels", "Sidebar").unwrap()
    );
    assert!(
        app_interface
            .entry(".", "Sidebar")
            .unwrap()
            .parameters
            .is_empty()
    );
    assert_eq!(
        entry.parameters["value"].direction,
        ParameterDirection::Inout
    );
    assert!(!entry.parameters["value"].required());
    assert_eq!(
        entry.parameters["writer"].direction,
        ParameterDirection::RequiredInout
    );
    assert!(entry.parameters["writer"].required());
    assert_eq!(entry.outputs["active"], "Bool");
    assert_eq!(entry.events["activated"][0].ty, "Bool");
    let old_api = old_library.library_api_snapshot.unwrap();
    let LibrarySymbol::Component { parameters, .. } = &old_api.exports["./panels"]["Sidebar"]
    else {
        panic!("{old_api:?}")
    };
    assert_eq!(parameters, &entry.parameters);

    let diagnostics = diff_app_abi(
        &old_app.abi_snapshot.unwrap(),
        &compile("'app'", "").abi_snapshot.unwrap(),
        &ResolvedLintConfig::default(),
        MANIFEST_PATH,
    );
    let [diagnostic] = diagnostics.as_slice() else {
        panic!("{diagnostics:#?}")
    };
    assert_eq!(diagnostic.code, "app_breaking_entry_param_required");
    assert!(
        diagnostic
            .message
            .contains("`./panels` entry `Sidebar` now requires parameter `label`")
    );
    let diagnostics = diff_library_api(
        &old_api,
        &compile("'library'", "").library_api_snapshot.unwrap(),
        &ResolvedLintConfig::default(),
        MANIFEST_PATH,
    );
    let [diagnostic] = diagnostics.as_slice() else {
        panic!("{diagnostics:#?}")
    };
    assert_eq!(diagnostic.code, "library_breaking_signature");
    assert!(
        diagnostic
            .message
            .contains("`./panels` export `Sidebar` parameter `label` lost its default")
    );
}

#[test]
fn reflecting_generic_facades_keeps_signature_only_dags_out_of_the_app() {
    let compile = |source: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(MANIFEST_PATH, MANIFEST);
        fs.insert_text("dashboard/src/dashboard.fret", source);
        let output = compile_package_with_contracts(&fs, ROOT, None, &Default::default());
        assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
        output
    };
    let source = r#"@fret(1)
fn fallback<T>(value: T) -> T = value
export component Main() { frame }
export component Generic<T>(first: T, second: T = fallback(first)) { frame }
"#;
    let public = compile(source);
    let private = compile(&source.replace("export component Generic", "component Generic"));
    let model = public.public_interface.as_ref().unwrap();
    let entry = model.entry(".", "Generic").unwrap();
    assert_eq!(entry.type_parameters, 1);
    assert_eq!(entry.parameters["second"].ty, "#0");
    assert!(
        entry.parameters["second"]
            .default_fingerprint
            .as_ref()
            .unwrap()
            .ends_with("-expression-only")
    );
    let read = |output: &fret_compiler::CompileOutput| {
        let snapshot = output.abi_snapshot.as_ref().unwrap();
        let bundle = Bundle::verify(
            output.fretb.as_deref().unwrap(),
            BundleRole::App,
            Some(snapshot.host_schema_hash),
        );
        bundle
            .require_section(SectionKind::HostBusBindings)
            .to_vec()
    };
    assert_eq!(read(&public), read(&private));
    assert_eq!(public.asset_paths, private.asset_paths);
    assert_eq!(public.fretb, private.fretb);
}

#[test]
fn a_new_entry_can_require_parameters() {
    let source = "@fret(1)\nexport component Main() { frame }\n";
    let before = compile_app(source);
    let after = compile_app(&format!(
        "{source}export component Panel(title: String) {{ text(title) }}\n"
    ));
    assert_eq!(
        after
            .snapshot
            .entry_parameters
            .as_ref()
            .unwrap()
            .get(&("Panel".into(), "title".into())),
        Some(&true)
    );
    for diagnostic in diff(&before, &after) {
        assert_eq!(diagnostic.code, "host_schema_hash_changed");
        assert_eq!(diagnostic.severity, Severity::Warning);
    }
}

#[test]
fn legacy_entry_parameters_are_distinct_from_an_empty_json_list() {
    let hash = format!("{:?}", [0u8; 16]);
    let snapshot = format!(
        r#"{{
        "host_schema_hash": {hash}, "presentation_hash": {hash},
        "export_parts": [], "exported_tokens": {{}}, "public_entries": ["Main"],
        "entry_facades": {{}}, "app_entry_facade": {{}}
    }}"#
    );
    let read = |fields: &str| {
        let source = format!("{}{fields}}}", snapshot.strip_suffix('}').unwrap());
        AbiSnapshot::deserialize(json::parse(&source).unwrap())
    };
    let legacy = read("").unwrap();
    let empty = read(r#", "entry_parameters": []"#).unwrap();
    let required = read(r#", "entry_parameters": [[["Main", "title"], true]]"#).unwrap();
    assert_eq!(legacy.entry_parameters, None);
    assert_eq!(empty.entry_parameters, Some(Default::default()));
    assert!(
        read(r#", "entry_parameters": [[["Main", "title"], true], [["Main", "title"], false]]"#)
            .is_err()
    );
    let compare = |old, new| diff_app_abi(old, new, &ResolvedLintConfig::default(), MANIFEST_PATH);
    for diagnostics in [compare(&legacy, &required), compare(&required, &legacy)] {
        let [diagnostic] = diagnostics.as_slice() else {
            panic!("{diagnostics:#?}");
        };
        assert_eq!(diagnostic.code, "app_entry_snapshot_incomplete");
        assert_eq!(diagnostic.severity, Severity::Warning);
        assert!(diagnostic.message.contains("parameter metadata"));
    }
    let diagnostics = compare(&empty, &required);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].code, "app_breaking_entry_param_required");
}

#[test]
fn parameter_metadata_identifies_existing_entries_when_the_entry_list_is_missing() {
    let mut old =
        compile_app("@fret(1)\nexport component Main(title: String = \"\") { text(title) }\n")
            .snapshot;
    old.public_entries = None;
    let new = compile_app("@fret(1)\nexport component Main(title: String, details: String) { text(title) }\nexport component Panel(title: String) { text(title) }\n").snapshot;
    let diagnostics = diff_app_abi(&old, &new, &ResolvedLintConfig::default(), MANIFEST_PATH);
    let errors: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 2, "{diagnostics:#?}");
    for (error, name) in errors.iter().zip(["details", "title"]) {
        assert_eq!(error.code, "app_breaking_entry_param_required");
        assert!(
            error
                .message
                .contains(&format!("`Main` now requires parameter `{name}`"))
        );
    }
}

#[track_caller]
fn assert_entry_errors(old: &CompiledApp, new: &CompiledApp, expected: &[&str]) {
    let diagnostics = diff(old, new);
    let errors: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(errors, expected, "{diagnostics:#?}");
}

#[test]
fn optional_entry_inputs_preserve_supplied_values_and_names() {
    let main = |params: &str| {
        compile_app(&format!(
            "@fret(1)\nexport component Main({params}) {{ frame }}\n"
        ))
    };
    let old = main("title: String = \"Info\"");
    let empty = main("");
    let nullable = main("title: String? = null");
    let removed = &["app_breaking_entry_param_removed"];
    let changed = &["app_breaking_entry_param_type_changed"];
    assert_entry_errors(&old, &empty, removed);
    assert_entry_errors(&old, &main("caption: String = \"Info\""), removed);
    assert_entry_errors(&old, &main("title: Int = 1"), changed);
    assert_entry_errors(&nullable, &old, changed);
    assert_entry_errors(&old, &nullable, &[]);
    assert_entry_errors(&empty, &old, &[]);
    assert_entry_errors(&old, &main("title: String = \"Details\""), &[]);
    let gone = compile_app("@fret(1)\nexport component Other() { frame }\n");
    assert_entry_errors(&old, &gone, &["app_breaking_entry_removed"]);
    let mut legacy = main("title: String = \"Info\"");
    legacy.snapshot.entry_parameter_types = None;
    assert_diagnostic(
        &legacy,
        &old,
        "app_entry_snapshot_incomplete",
        Severity::Warning,
        "parameter type metadata",
    );
}

#[test]
fn entry_input_shapes_preserve_enum_ordinals_and_nested_host_values() {
    let app = |variants: &str, field: &str| {
        compile_app(&format!(
            r#"@fret(1)
enum Choice {{ {variants} }}
struct Row {{ value: {field} }}
export component Main(rows: List<Row>) {{ frame }}
"#
        ))
    };
    let old = app("Idle, Data(Int)", "Choice");
    for next in [
        app("Idle", "Choice"),
        app("Idle, Data(String)", "Choice"),
        app("Data(Int), Idle", "Choice"),
        app("Idle, Data(Int)", "String"),
    ] {
        assert_entry_errors(&old, &next, &["app_breaking_entry_param_type_changed"]);
    }
    assert_entry_errors(&old, &app("Idle, Data(Int), More", "Choice?"), &[]);
}

#[test]
fn entry_input_widening_must_preserve_every_host_representation() {
    let app = |ty: &str| {
        compile_app(&format!(
            "@fret(1)\nexport component Main(value: {ty}) {{ frame }}\n"
        ))
    };
    assert_entry_errors(&app("Ratio"), &app("Number"), &[]);
    let changed = &["app_breaking_entry_param_type_changed"];
    assert_entry_errors(&app("Number"), &app("Ratio"), changed);
    assert_entry_errors(&app("Length"), &app("Size"), &[]);
    assert_entry_errors(&app("Size"), &app("Length"), changed);
    for ty in ["Angle", "Duration", "RatioScale"] {
        assert_entry_errors(&app(ty), &app("Number"), &[]);
        assert_entry_errors(&app("Ratio"), &app(ty), &[]);
        assert_entry_errors(&app(ty), &app("Ratio"), changed);
    }
    let secrecy = diff(&app("String"), &app("Secret<String>"));
    let [error, warning] = secrecy.as_slice() else {
        panic!("{secrecy:#?}")
    };
    assert_eq!(error.code, "app_breaking_entry_param_type_changed");
    assert_eq!(error.severity, Severity::Error);
    assert!(error.message.contains("secrecy contract"));
    assert_eq!(warning.code, "host_schema_hash_changed");
    assert_eq!(warning.severity, Severity::Warning);
    let enumeration = |variants: &str| {
        compile_app(&format!(
            "@fret(1)\nenum Choice {{ {variants} }}\nexport component Main(value: Choice) {{ frame }}\n"
        ))
    };
    assert_entry_errors(&enumeration("One, Two"), &app("u64"), &[]);
    assert_entry_errors(&enumeration("One, Two(Int)"), &app("u64"), changed);
    assert_entry_errors(&app("AssetRef<Icon>"), &app("u64"), &[]);
    assert_entry_errors(&app("Int"), &app("Number"), changed);
    let point = |x: &str| {
        compile_app(&format!(
            "@fret(1)\nstruct Point {{ x: {x}, y: Number }}\nexport component Main(point: Point) {{ frame }}\n"
        ))
    };
    assert_entry_errors(&point("Number"), &point("Number?"), changed);
}

#[test]
fn conflicting_mount_does_not_hide_facade_parameter_breaks() {
    let snapshot = |namespace: bool, params: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            MANIFEST_PATH,
            format!("{MANIFEST}\n'./panels' = 'src/panels.fret'\n"),
        );
        fs.insert_text(
            "dashboard/src/dashboard.fret",
            "@fret(1)\nexport component Sidebar() { frame }\n",
        );
        fs.insert_text(
            "dashboard/src/panels.fret",
            if namespace {
                "@fret(1)\nexport import \"./aliases.fret\" as controls\n"
            } else {
                "@fret(1)\nexport { Panel as Sidebar } from \"./panel.fret\"\n"
            },
        );
        fs.insert_text(
            "dashboard/src/aliases.fret",
            "@fret(1)\nexport { Panel as Sidebar } from \"./panel.fret\"\n",
        );
        fs.insert_text(
            "dashboard/src/panel.fret",
            format!("@fret(1)\nexport component Panel({params}) {{ frame }}\n"),
        );
        compile(&fs, ROOT, None).abi_snapshot.unwrap()
    };
    for namespace in [false, true] {
        let old = snapshot(namespace, "label: String = \"Inspector\"");
        for (params, code) in [
            ("", "app_breaking_entry_param_removed"),
            (
                "caption: String = \"Inspector\"",
                "app_breaking_entry_param_removed",
            ),
            ("label: Int = 3", "app_breaking_entry_param_type_changed"),
        ] {
            let report = diff_app_abi(
                &old,
                &snapshot(namespace, params),
                &Default::default(),
                MANIFEST_PATH,
            );
            let [error] = report.as_slice() else {
                panic!("{report:#?}")
            };
            assert_eq!(error.code, code);
            assert_eq!(error.severity, Severity::Error);
            assert!(error.message.contains("./panels"));
            assert!(error.message.contains(if namespace {
                "controls::Sidebar"
            } else {
                "`Sidebar`"
            }));
            assert!(error.message.contains("`label`"));
        }
    }
}
