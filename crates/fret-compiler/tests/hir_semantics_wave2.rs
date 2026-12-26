//! Plan 91 Wave 2 (`ADR-0028`) hard mechanical gates:
//! - G05 Cold == Warm == Evicted == Incremental parity on real multi-package registries
//! - 100% differential parity vs production `typecheck`/`public_interface` across all 260+ official registry files
//! - `Secret<T>` taint firewall differential parity
//! - True early-cutoff recompute-count gate (0 downstream recomputes on private/trivia/helper edits)
//! - Zero-CST-leak source scan gate & targeted semantic/projection unit gates

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use fret_compiler::{
    CompileOptions, MemoryPackageFs, PackageFs, PackageRole, Severity, Taint, compile_package,
    compile_package_with_contracts,
    hir::{BranchCondition, OwnerId, SlotHostProjection},
    query::{CompiledLibrary, FileId, Manifest, PackageId, PackageSpec, QueryDb, QueryKind as Q},
    sema::ConstValue,
};

const OFFICIAL_REGISTRIES: [&str; 6] = [
    "registries/fret-ui-icons",
    "registries/fret-ui-app",
    "registries/fret-ui-studio",
    "registries/fret-ui-game",
    "registries/recipes/hud",
    "registries/stories",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

struct DiskPackageFs {
    root: PathBuf,
}

impl DiskPackageFs {
    fn new() -> Self {
        Self { root: repo_root() }
    }

    fn resolve(&self, path: &str) -> PathBuf {
        if path.is_empty() {
            self.root.clone()
        } else {
            self.root.join(path)
        }
    }
}

impl PackageFs for DiskPackageFs {
    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        let entries = fs::read_dir(self.resolve(dir)).ok()?;
        let mut names = Vec::new();
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string() {
                names.push(name);
            }
        }
        names.sort();
        Some(names)
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        fs::read(self.resolve(path)).ok()
    }
}

fn compile_mem_both(body: &str) -> (fret_compiler::CompileOutput, Arc<CompiledLibrary>) {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        "[package]\nname = 'ui'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[lints]\nsecurity = 'allow'\n",
    );
    let source = format!("@fret(1)\n{body}");
    let parsed = fret_syntax::parse(&source);
    assert!(
        parsed.is_ok(),
        "syntax error in fixture:\n{source}\n{:#?}",
        parsed.diagnostics()
    );
    fs.insert_text("ui/src/main.fret", source);

    let prod = compile_package(&fs, "ui", None, &CompileOptions::default());
    let mut db = QueryDb::new(4096);
    let proj = db
        .load_package_graph(&fs, "ui", None)
        .expect("load_package_graph");
    let lib = db.compiled_library(proj.root).expect("compiled_library");
    (prod, lib)
}

fn error_codes(diags: &[fret_compiler::CompilerDiagnostic]) -> BTreeSet<String> {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.clone())
        .collect()
}

// ===========================================================================
// Gate 1: G05 Cold == Warm == Evicted == Incremental Parity
// ===========================================================================

#[test]
fn g05_cold_warm_evicted_incremental_parity_on_official_registries() {
    let fs = DiskPackageFs::new();

    for registry in OFFICIAL_REGISTRIES {
        // (a) Cold fresh QueryDb
        let mut cold_db = QueryDb::new(16_384);
        let cold_proj = cold_db
            .load_package_graph(&fs, registry, None)
            .unwrap_or_else(|e| panic!("cold load failed for {registry}: {e:?}"));
        let cold_lib = cold_db
            .compiled_library(cold_proj.root)
            .unwrap_or_else(|e| panic!("cold compile failed for {registry}: {e:?}"));

        // (b) Warm reused QueryDb — must be 0 recomputes and pointer-equal Arc!
        cold_db.reset_stats();
        let warm_lib = cold_db
            .compiled_library(cold_proj.root)
            .expect("warm compile");
        assert!(
            Arc::ptr_eq(&cold_lib, &warm_lib),
            "{registry}: warm query must reuse identical Arc<CompiledLibrary>"
        );
        assert_eq!(
            cold_db.stats(Q::CompiledLibrary).recomputes,
            0,
            "{registry}: warm query must record 0 CompiledLibrary recomputes"
        );
        assert_eq!(
            cold_db.stats(Q::ComponentSummary).recomputes,
            0,
            "{registry}: warm query must record 0 ComponentSummary recomputes"
        );

        // (c) Evicted + recomputed QueryDb — exact structural + digest equality!
        cold_db.evict_derived_caches();
        assert_eq!(cold_db.memo_count(), 0);
        let evicted_lib = cold_db
            .compiled_library(cold_proj.root)
            .expect("evicted recompute");
        assert_eq!(
            cold_lib.as_ref(),
            evicted_lib.as_ref(),
            "{registry}: evicted rebuild diverged from cold build"
        );
        assert_eq!(cold_lib.digest_u64, evicted_lib.digest_u64);
        assert_eq!(cold_lib.digest, evicted_lib.digest);

        // (d) Incrementally edited -> evolved -> reverted QueryDb
        // Pick a real file in the root package and mutate it, verify digest evolves, then revert.
        let root_spec = cold_db
            .package_spec(cold_proj.root)
            .expect("root spec")
            .clone();
        let (&target_file, target_path) = root_spec
            .files
            .iter()
            .next()
            .expect("package has at least one .fret file");
        let original_src = fs.read_utf8(target_path).expect("read target source");
        let evolved_src = format!(
            "{original_src}\nexport component Wave2Probe(probe_flag: Bool = false) {{ row }}\n"
        );
        cold_db.set_source(target_file, Arc::from(evolved_src));
        let evolved_lib = cold_db
            .compiled_library(cold_proj.root)
            .expect("evolved incremental compile");
        assert_ne!(
            cold_lib.digest, evolved_lib.digest,
            "{registry}: evolved edit must change CompiledLibrary digest"
        );
        assert!(evolved_lib.components.len() == cold_lib.components.len() + 1);

        // Revert to original source and verify exact equality with cold build.
        cold_db.set_source(target_file, Arc::from(original_src));
        let reverted_lib = cold_db
            .compiled_library(cold_proj.root)
            .expect("reverted incremental compile");
        assert_eq!(
            cold_lib.as_ref(),
            reverted_lib.as_ref(),
            "{registry}: incremental edit->revert diverged from cold build"
        );
        assert_eq!(cold_lib.digest_u64, reverted_lib.digest_u64);
        assert_eq!(cold_lib.digest, reverted_lib.digest);
    }

    // Also verify compiled_workspace over the full stories multi-package closure!
    let mut ws_db = QueryDb::new(32_768);
    let stories_proj = ws_db
        .load_package_graph(&fs, "registries/stories", None)
        .expect("load stories graph");
    assert_eq!(
        stories_proj.packages_by_name.len(),
        6,
        "stories graph should link all 6 official registry packages: {:?}",
        stories_proj.packages_by_name
    );
    let all_pkgs: Vec<PackageId> = stories_proj.packages_by_name.values().copied().collect();
    let cold_ws = ws_db
        .compiled_workspace(&all_pkgs)
        .expect("cold workspace compile");
    ws_db.evict_derived_caches();
    let evicted_ws = ws_db
        .compiled_workspace(&all_pkgs)
        .expect("evicted workspace compile");
    assert_eq!(cold_ws, evicted_ws);
}

// ===========================================================================
// Gate 2: Differential Parity vs Production across ALL 260+ Official Registry Files
// ===========================================================================

#[test]
fn differential_parity_vs_production_across_all_official_registries() {
    let fs = DiskPackageFs::new();
    let mut unique_files = BTreeSet::new();
    let mut total_exported_components = 0usize;
    let mut total_params_checked = 0usize;
    let mut total_slots_checked = 0usize;
    let mut total_parts_checked = 0usize;
    let mut total_events_checked = 0usize;
    let mut total_wraps_checked = 0usize;

    for registry in OFFICIAL_REGISTRIES {
        let prod = compile_package_with_contracts(&fs, registry, None, &CompileOptions::default());
        let prod_errors: Vec<_> = prod
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(
            prod_errors.is_empty(),
            "production compile failed on {registry}: {prod_errors:#?}"
        );
        let prod_pub = prod
            .public_interface
            .as_ref()
            .unwrap_or_else(|| panic!("production public_interface missing for {registry}"));

        let mut db = QueryDb::new(32_768);
        let proj = db
            .load_package_graph(&fs, registry, None)
            .unwrap_or_else(|e| panic!("Wave 2 load_package_graph failed on {registry}: {e:?}"));
        for path in proj.files_by_path.keys() {
            unique_files.insert(path.clone());
        }
        let lib = db
            .compiled_library(proj.root)
            .unwrap_or_else(|e| panic!("Wave 2 compiled_library failed on {registry}: {e:?}"));

        let wave2_errors: Vec<_> = lib
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(
            wave2_errors.is_empty(),
            "Wave 2 emitted unexpected semantic errors on {registry} ({} errors):\n{:#?}",
            wave2_errors.len(),
            &wave2_errors[..wave2_errors.len().min(20)]
        );

        // Compare exported component sets across ALL export paths!
        let prod_facades: BTreeMap<(String, String), _> = prod_pub
            .facade_entries()
            .map(|(path, name, entry)| ((path.to_owned(), name.to_owned()), entry))
            .collect();
        let wave2_facades: BTreeMap<(String, String), _> = lib
            .facade_components()
            .into_iter()
            .map(|(path, name, summary)| ((path, name), summary))
            .collect();

        let prod_keys: BTreeSet<_> = prod_facades.keys().cloned().collect();
        let wave2_keys: BTreeSet<_> = wave2_facades.keys().cloned().collect();
        assert_eq!(
            prod_keys,
            wave2_keys,
            "{registry}: exported component facade set mismatch!\nonly in prod: {:?}\nonly in wave2: {:?}",
            prod_keys.difference(&wave2_keys).collect::<Vec<_>>(),
            wave2_keys.difference(&prod_keys).collect::<Vec<_>>(),
        );

        // Compare every exported component's contract 1-to-1!
        for ((export_path, comp_name), prod_entry) in &prod_facades {
            let summary = wave2_facades
                .get(&(export_path.clone(), comp_name.clone()))
                .unwrap();
            let c = &summary.contract;
            total_exported_components += 1;

            // 1. Parameters: exact names, ParameterDirection, has_default, required()
            let prod_param_names: BTreeSet<&str> =
                prod_entry.parameters.keys().map(String::as_str).collect();
            let wave2_param_names: BTreeSet<&str> =
                c.parameters.keys().map(String::as_str).collect();
            assert_eq!(
                prod_param_names, wave2_param_names,
                "{registry} {export_path}::{comp_name}: parameter names mismatch"
            );
            for (pname, pp) in &prod_entry.parameters {
                let wp = &c.parameters[pname];
                assert_eq!(
                    pp.direction, wp.direction,
                    "{registry} {export_path}::{comp_name} param `{pname}` direction mismatch"
                );
                assert_eq!(
                    pp.has_default, wp.has_default,
                    "{registry} {export_path}::{comp_name} param `{pname}` has_default mismatch"
                );
                assert_eq!(
                    pp.required(),
                    wp.required(),
                    "{registry} {export_path}::{comp_name} param `{pname}` required() mismatch"
                );
                total_params_checked += 1;
            }

            // 2. Outputs: exact names
            let prod_out_names: BTreeSet<&str> =
                prod_entry.outputs.keys().map(String::as_str).collect();
            let wave2_out_names: BTreeSet<&str> = c.outputs.keys().map(String::as_str).collect();
            assert_eq!(
                prod_out_names, wave2_out_names,
                "{registry} {export_path}::{comp_name}: output names mismatch"
            );

            // 3. Events: exact names & payload field counts
            let prod_event_names: BTreeSet<&str> =
                prod_entry.events.keys().map(String::as_str).collect();
            let wave2_event_names: BTreeSet<&str> = c.events.keys().map(String::as_str).collect();
            assert_eq!(
                prod_event_names, wave2_event_names,
                "{registry} {export_path}::{comp_name}: event names mismatch"
            );
            for (ename, pfields) in &prod_entry.events {
                let wfields = &c.events[ename];
                assert_eq!(
                    pfields.len(),
                    wfields.len(),
                    "{registry} {export_path}::{comp_name} event `{ename}` field count mismatch"
                );
                total_events_checked += 1;
            }

            // 4. Slots: exact names, required, has_fallback, cardinality, anchored, repeatable, parts, capability_mask
            let prod_slot_names: BTreeSet<&str> =
                prod_entry.slots.keys().map(String::as_str).collect();
            let wave2_slot_names: BTreeSet<&str> = c.slots.keys().map(String::as_str).collect();
            assert_eq!(
                prod_slot_names, wave2_slot_names,
                "{registry} {export_path}::{comp_name}: slot names mismatch"
            );
            for (sname, ps) in &prod_entry.slots {
                let ws = &c.slots[sname];
                assert_eq!(
                    ps.required, ws.required,
                    "{registry} {export_path}::{comp_name} slot `{sname}` required mismatch"
                );
                assert_eq!(
                    ps.has_fallback, ws.has_fallback,
                    "{registry} {export_path}::{comp_name} slot `{sname}` has_fallback mismatch"
                );
                assert_eq!(
                    ps.cardinality, ws.cardinality,
                    "{registry} {export_path}::{comp_name} slot `{sname}` cardinality mismatch"
                );
                assert_eq!(
                    ps.anchored, ws.anchored,
                    "{registry} {export_path}::{comp_name} slot `{sname}` anchored mismatch"
                );
                assert_eq!(
                    ps.repeatable, ws.repeatable,
                    "{registry} {export_path}::{comp_name} slot `{sname}` repeatable mismatch"
                );
                assert_eq!(
                    ps.parts, ws.parts,
                    "{registry} {export_path}::{comp_name} slot `{sname}` parts mismatch"
                );
                assert_eq!(
                    ps.capability_mask, ws.capability_mask,
                    "{registry} {export_path}::{comp_name} slot `{sname}` capability_mask mismatch"
                );
                total_slots_checked += 1;
            }

            // 5. Parts & root capability mask
            assert_eq!(
                prod_entry.parts, c.parts,
                "{registry} {export_path}::{comp_name}: parts mismatch"
            );
            total_parts_checked += c.parts.len();
            assert_eq!(
                prod_entry.root_capability_mask, c.root_capability_mask,
                "{registry} {export_path}::{comp_name}: root_capability_mask mismatch"
            );

            // 6. Flow-root shape (`single_flow_root`) and forwarded root tag
            assert_eq!(
                prod_entry.single_flow_root, c.single_flow_root,
                "{registry} {export_path}::{comp_name}: single_flow_root mismatch"
            );
            assert_eq!(
                prod_entry.forwarded_root.as_ref().map(|f| f.tag.as_str()),
                c.forwarded_root.as_ref().map(|f| f.tag.as_str()),
                "{registry} {export_path}::{comp_name}: forwarded_root.tag mismatch"
            );

            // 7. Also cross-check against `ComponentContracts` by exact declaration byte offset!
            let file_path = db.file_path(c.owner.file);
            if let Ok(snap) = db.module_snapshot(c.owner.file)
                && let Some(range) = snap.item_range(c.owner.local)
                && let Some(prod_cc) = prod
                    .component_contracts
                    .get(&file_path)
                    .and_then(|by_off| by_off.get(&range.start))
            {
                assert_eq!(
                    prod_cc.parts, c.parts,
                    "{registry} {export_path}::{comp_name}: ComponentContracts parts mismatch"
                );
                assert_eq!(
                    prod_cc.root_capability_mask, c.root_capability_mask,
                    "{registry} {export_path}::{comp_name}: ComponentContracts root_capability_mask mismatch"
                );
            }

            // 8. Validate `wraps headless::*` controller tag resolution
            if let Some(w) = &c.wraps {
                assert!(!w.path.is_empty());
                let head = w
                    .path
                    .strip_prefix("headless::")
                    .unwrap_or(&w.path)
                    .split("::")
                    .next()
                    .unwrap_or("");
                let is_builtin = fret_compiler::hir::wire_table::CONTROLLERS
                    .iter()
                    .any(|spec| spec.name == head || spec.tag == head)
                    || matches!(
                        head,
                        "TextInput"
                            | "text_input"
                            | "TextArea"
                            | "text_area"
                            | "MenuItem"
                            | "MenuItemCheckbox"
                            | "MenuItemRadio"
                    );
                assert_eq!(
                    w.controller_tag.is_some(),
                    is_builtin,
                    "{registry} {export_path}::{comp_name}: wraps `{}` builtin controller resolution mismatch",
                    w.path
                );
                total_wraps_checked += 1;
            }
        }
    }

    assert!(
        unique_files.len() >= 260,
        "expected >= 260 official registry .fret files, got {}",
        unique_files.len()
    );
    assert!(total_exported_components >= 100);
    eprintln!(
        "[Wave 2 Differential Parity] files={} exported_components={} params={} slots={} parts={} events={} wraps={}",
        unique_files.len(),
        total_exported_components,
        total_params_checked,
        total_slots_checked,
        total_parts_checked,
        total_events_checked,
        total_wraps_checked
    );
}

// ===========================================================================
// Gate 3: Secret<T> Taint Firewall Differential Parity
// ===========================================================================

#[test]
fn secret_taint_firewall_differential_parity() {
    // 1. Negative cases that MUST fail with the exact same error code in BOTH prod and Wave 2.
    let mut negative_cases: Vec<(&str, &str, String)> = Vec::new();

    for text in [
        "text(value, truncate: true)",
        "text(value, w: 120dp, overflow: .clip)",
    ] {
        negative_cases.push((
            "secret_text_layout_bounds",
            "E501",
            format!("export component App(value: Secret<String>) {{ {text} }}"),
        ));
    }

    for (label, params, body) in [
        ("if_secret_bool", "s: Secret<Bool>", "if s { row }"),
        (
            "ternary_secret",
            "s: Secret<Bool>",
            "let output = s ? 1 : 0",
        ),
        (
            "when_secret",
            "s: Secret<Bool>",
            "row { when s { opacity: 0.5 } }",
        ),
        (
            "if_let_secret_opt",
            "s: Secret<String?>",
            "if let v = s { row }",
        ),
        (
            "null_cmp_secret",
            "s: Secret<String?>",
            "if s != null { row }",
        ),
        (
            "coalesce_secret",
            "s: Secret<String?>",
            "let output = s ?? \"public\"",
        ),
        (
            "match_secret",
            "s: Secret<Bool>",
            "let output = match s { true => 1, _ => 0 }",
        ),
        (
            "for_secret_list",
            "s: Secret<List<Int>>",
            "for item in s key item { row }",
        ),
        (
            "spread_secret_list",
            "s: Secret<List<Int>>",
            "let output = [...s]",
        ),
        (
            "index_secret_list",
            "s: Secret<List<Int>>",
            "let output = s[0]",
        ),
        (
            "for_secret_key",
            "s: Secret<Int>",
            "for item in [1, 2] key s { row }",
        ),
        ("width_secret", "s: Secret<Length>", "row(w: s)"),
        ("bg_secret", "s: Secret<Color>", "row(bg: s)"),
        (
            "transform_secret",
            "s: Secret<Number>",
            "row(transform: { scale: s })",
        ),
        (
            "font_family_secret",
            "s: Secret<String>",
            "row(font_family: s)",
        ),
        (
            "skin_arg_secret",
            "s: Secret<Bool>",
            "row(skin: Chip(enabled: s))",
        ),
        ("unbounded_secret_text", "s: Secret<String>", "text(s)"),
        (
            "multiline_unbounded_height",
            "s: Secret<String>",
            "text(s, w: 100dp, truncate: true, max_lines: 2)",
        ),
    ] {
        negative_cases.push((
            label,
            "E501",
            format!(
                "skin Chip(enabled: Bool = false) {{ when enabled {{ opacity: 0.5 }} }}\nexport component App({params}) {{\n    {body}\n}}"
            ),
        ));
    }

    // Secret equality & generic specialization laundering
    for (label, src) in [
        (
            "secret_eq",
            r#"export component App(code: Secret<String>) { if code == "guess" { row } }"#,
        ),
        (
            "contains_secret_struct_eq",
            "struct Pair { id: Int, code: Secret<String> }\nexport component App(left: Pair, right: Pair) { if left == right { row } }",
        ),
        (
            "generic_comp_launder",
            "component Read<T>(value: T) { if value { row } }\nexport component App(code: Secret<Bool>) { Read(value: code) }",
        ),
        (
            "generic_fn_launder",
            "fn test<T>(value: T) -> Bool = value ? true : false\nexport component App(code: Secret<Bool>) { row(wrap: test(code)) }",
        ),
        (
            "generic_alias_launder",
            "struct Packet<T> { flag: T }\ntype Inbox<T> = List<Packet<T>>\nfn test<T>(values: Inbox<T>) -> Bool = values[0].flag ? true : false\nexport component App(codes: Inbox<Secret<Bool>>) { row(wrap: test(codes)) }",
        ),
        (
            "generic_list_comp_launder",
            "component Read<T>(values: List<T>) { for value, index in values key index { if value { row } } }\nexport component App(codes: List<Secret<Bool>>) { Read(values: codes) }",
        ),
    ] {
        negative_cases.push((label, "E501", src.to_owned()));
    }

    // Nullability E205 on text / rich_text
    for (label, ty, content) in [
        (
            "opt_secret_text",
            "Secret<String>?",
            "text(value, w: 100dp, truncate: true)",
        ),
        (
            "secret_opt_text",
            "Secret<String?>",
            "text(value, w: 100dp, truncate: true)",
        ),
        (
            "opt_secret_span",
            "Secret<String>?",
            "rich_text(rich([span(value)]), w: 100dp, h: 30dp)",
        ),
        (
            "opt_secret_richspan",
            "Secret<RichSpan>?",
            "rich_text(rich([value]), w: 100dp, h: 30dp)",
        ),
    ] {
        negative_cases.push((
            label,
            "E205",
            format!("export component App(value: {ty}) {{ {content} }}"),
        ));
    }

    // Relative secret text sizes requiring extrinsic parent axes
    for width in ["1fr", "50%", ".fill", "clamp(20dp, 50%, 120dp)", "pct(0.5)"] {
        negative_cases.push((
            "relative_secret_text_fit_parent",
            "E501",
            format!(
                "export component App(value: Secret<String>) {{\n    row(w: .fit, h: 48dp) {{\n        text(value, w: {width}, truncate: true)\n    }}\n}}"
            ),
        ));
    }

    // Slot parent axis containment across branches
    let slot_axis_base = r#"
component Panel(flag: Bool) {
    if flag {
        row(w: 50%) { slot title }
    } else {
        row(w: 120dp) { slot title }
    }
}
export component App(value: Secret<String>, flag: Bool) {
    row(w: 240dp) {
        Panel(flag: flag) { fill title { text(value, w: 1fr, truncate: true) } }
    }
}
"#;
    negative_cases.push((
        "slot_parent_fit_caller",
        "E501",
        slot_axis_base.replace("w: 240dp", "w: .fit"),
    ));
    negative_cases.push((
        "slot_parent_fit_branch",
        "E501",
        slot_axis_base.replace("w: 120dp", "w: .fit"),
    ));

    // Wrapped TextInput with relative width under fit parent
    let wrapped_input = r#"
export component Input(value: Secret<String>, ...root: Props<Layout>) wraps headless::TextInput {
    let caption = "public"
    row &host(...root, w: 50%) {
        text(caption)
    }
}
export component App(value: Secret<String>) {
    row(w: .fit) { Input(value: value) }
}
"#;
    negative_cases.push(("wrapped_input_fit_parent", "E501", wrapped_input.to_owned()));

    // Writable contexts & channels taint firewall
    let chan_prefix = r#"
context public_text: String
context private_text: Secret<String>
component Reader(inout value: Secret<String> = "idle") {
    text(value, w: 100dp, truncate: true)
}
struct Private { value: Secret<String> }
export component App(inout upstream: Private, inout hidden: Secret<String>) {
    state public_value: String = "public"
    state private_value: Secret<String> = "private"
"#;
    for (label, stmt) in [
        (
            "provide_public_from_secret",
            "provide public_text <=> private_value",
        ),
        (
            "provide_public_fallback",
            "provide public_text <=>? hidden ?? public_value",
        ),
        (
            "provide_secret_public_fallback",
            "provide private_text <=>? hidden ?? public_value",
        ),
        (
            "consume_secret_as_public",
            "consume private_text as value: String = \"fallback\"",
        ),
        (
            "write_intent_mixed_taint",
            "row { on press => emit write_intent(hidden ?? public_value, \"payload\") }",
        ),
    ] {
        negative_cases.push((label, "E501", format!("{chan_prefix}{stmt}\nrow\n}}")));
    }

    // Nested Secret<Secret<T>> E506 & public exported event/prop leakage E501
    negative_cases.push((
        "nested_secret",
        "E506",
        "export component App(value: Secret<Secret<String>>) { row }".to_owned(),
    ));
    negative_cases.push((
        "secret_into_public_prop",
        "E501",
        "component PublicBadge(label: String) { text(label) }\nexport component App(secret: Secret<String>) { PublicBadge(label: secret) }".to_owned(),
    ));
    negative_cases.push((
        "secret_into_public_event",
        "E501",
        "export component App(secret: Secret<String>) { event leaked(val: String)\n row { on press => emit leaked(val: secret) } }".to_owned(),
    ));
    negative_cases.push((
        "secret_format_precision",
        "E210",
        "export component App(value: Secret<String>) { text(f\"{value:.2}\", w: 100dp, truncate: true) }".to_owned(),
    ));

    for (label, expected_code, src) in &negative_cases {
        let (prod, lib) = compile_mem_both(src);
        let prod_codes = error_codes(&prod.diagnostics);
        let wave2_codes = error_codes(&lib.diagnostics);
        assert!(
            prod_codes.contains(*expected_code),
            "prod did not emit {expected_code} for `{label}`: {:#?}",
            prod.diagnostics
        );
        assert!(
            wave2_codes.contains(*expected_code),
            "Wave 2 did not emit {expected_code} for `{label}`!\nprod={prod_codes:?}\nwave2={wave2_codes:?}\ndiags={:#?}",
            lib.diagnostics
        );
    }

    // 2. Positive cases that MUST compile with 0 errors in BOTH prod and Wave 2.
    let positive_cases: Vec<(&str, String)> = vec![
        (
            "secret_text_bounded",
            "export component App(value: Secret<String>) { text(value, w: 120dp, truncate: true) }"
                .to_owned(),
        ),
        (
            "leaf_secrets_and_public_profile_fields",
            r#"
struct AccountProfile { id: u64, username: String, api_key: Secret<String> }
export component App(
    profile: AccountProfile,
    backup: Secret<String>? = null,
    code: Secret<Int> = 7,
    serial: Secret<u64> = 99u64,
) {
    let empty: Secret<String> = ""
    col {
        text(f"{profile.id} {profile.username}")
        text(profile.api_key, w: 120dp, truncate: true)
        text(f"{code} {serial}", w: 120dp, truncate: true)
        if let key = backup {
            text(key, w: 120dp, truncate: true)
        } else {
            text(empty, w: 120dp, truncate: true)
        }
    }
}
"#
            .to_owned(),
        ),
        (
            "contains_secret_struct_public_fields_and_optional_presence",
            r#"
struct Account { enabled: Bool, id: Int, code: Secret<String> }
action submit(account: Account) = "ui.submit"
component Code(value: Secret<String>) {
    text(value, w: 120dp, truncate: true)
}
export component App(accounts: List<Account>, active: Account?, guest: Secret<String>?) {
    col {
        if let account = active {
            if account.enabled {
                Code(value: account.code)
                row { on press => emit submit(account: account) }
            }
        }
        for account in accounts key account.id {
            text(f"{account.id}")
        }
        if guest != null {
            Code(value: guest ?? "guest")
        }
    }
}
"#
            .to_owned(),
        ),
        ("slot_parent_extrinsic_valid", slot_axis_base.to_owned()),
        (
            "wrapped_input_extrinsic_valid",
            wrapped_input.replace("w: .fit", "w: 240dp"),
        ),
        (
            "writable_channel_secret_valid",
            format!(
                "{chan_prefix}    provide private_text <=>? upstream.value ?? private_value\n    Reader(value <=>? upstream.value ?? \"idle\")\n    row {{ on press => emit write_intent(hidden ?? private_value, \"payload\") }}\n}}"
            ),
        ),
    ];

    for (label, src) in &positive_cases {
        let (prod, lib) = compile_mem_both(src);
        let prod_errs = error_codes(&prod.diagnostics);
        let wave2_errs = error_codes(&lib.diagnostics);
        assert!(
            prod_errs.is_empty(),
            "prod failed positive taint case `{label}`: {:#?}",
            prod.diagnostics
        );
        assert!(
            wave2_errs.is_empty(),
            "Wave 2 failed positive taint case `{label}`: {:#?}",
            lib.diagnostics
        );
    }

    // Verify taint map captures secret param & secret layout requirements on CompiledLibrary.
    let (_, bounded_lib) = compile_mem_both(
        "export component Masked(value: Secret<String>) { text(value, w: 50%, truncate: true) }",
    );
    let masked = bounded_lib.entry(".", "Masked").expect("Masked summary");
    assert_eq!(
        masked.contract.taint_surface.params.get("value"),
        Some(&Taint::OuterSecret)
    );
    assert!(masked.contract.taint_surface.accepts_secret);
    assert_eq!(
        masked.contract.taint_surface.secret_layout_requirements,
        (true, false)
    );
}

// ===========================================================================
// Gate 4: True Early-Cutoff Recompute-Count Gate (7 Cases)
// ===========================================================================

#[test]
fn true_early_cutoff_recompute_count_gate() {
    let lib_file = FileId::new(1);
    let app_file = FileId::new(2);
    let lib_pkg = PackageId::new(1);
    let app_pkg = PackageId::new(2);

    let lib_src_base = r#"@fret(1)
fn unused_helper(n: Int) -> Int = n + 1

component UnusedWidget() {
    row(gap: 4dp) { text("unused") }
}

export enum Tone { Neutral, Accent }

export component Button(label: String, tone: Tone = .Neutral) {
    event clicked(count: Int)
    row(gap: 8dp, padding: 4dp) {
        text(label)
        slot trailing { text("") }
    }
}
"#;

    let app_src_base = r#"@fret(1)
import { Button, Tone } from "@acme/ui"

export component Screen() {
    col {
        Button(label: "Save", tone: .Accent) {
            fill trailing { text("ok") }
        }
    }
}
"#;

    let mut db = QueryDb::new(2048);
    db.set_source(lib_file, Arc::from(lib_src_base));
    db.set_source(app_file, Arc::from(app_src_base));
    db.set_manifest(lib_file, Manifest::new(lib_pkg, BTreeMap::new()));
    db.set_manifest(
        app_file,
        Manifest::new(app_pkg, BTreeMap::from([("@acme/ui".into(), lib_file)])),
    );

    let mut lib_spec = PackageSpec::default();
    lib_spec.name = "@acme/ui".into();
    lib_spec.role = PackageRole::Library;
    lib_spec.exports.insert(".".into(), lib_file);
    lib_spec.files.insert(lib_file, "lib/src/index.fret".into());
    db.set_package(lib_pkg, lib_spec);

    let mut app_spec = PackageSpec::default();
    app_spec.name = "app".into();
    app_spec.role = PackageRole::App;
    app_spec.entry = Some(app_file);
    app_spec.exports.insert(".".into(), app_file);
    app_spec.files.insert(app_file, "app/src/main.fret".into());
    app_spec.dependencies.insert("@acme/ui".into(), lib_pkg);
    db.set_package(app_pkg, app_spec);

    // Cold baseline
    let app_lib_0 = db.compiled_library(app_pkg).expect("cold app lib");
    assert!(!app_lib_0.has_errors(), "{:#?}", app_lib_0.diagnostics);
    let screen_owner = app_lib_0.entry(".", "Screen").expect("Screen").owner();
    let screen_sum_0 = db.component_summary(screen_owner).expect("Screen summary");

    // --- Case 1: Trivia / comment edit in `lib` -> 0 recomputes downstream ---
    db.reset_stats();
    db.set_source(
        lib_file,
        Arc::from(format!(
            "// updated doc comment\n{lib_src_base}\n// trailing trivia\n"
        )),
    );
    let screen_sum_1 = db
        .component_summary(screen_owner)
        .expect("Screen after trivia");
    let app_lib_1 = db.compiled_library(app_pkg).expect("app lib after trivia");
    assert!(Arc::ptr_eq(&screen_sum_0, &screen_sum_1));
    assert!(Arc::ptr_eq(&app_lib_0, &app_lib_1));
    assert_eq!(
        db.stats(Q::ComponentSummary).recomputes,
        0,
        "Case 1 (trivia): ComponentSummary recomputes must be 0"
    );
    assert_eq!(
        db.stats(Q::CompiledLibrary).recomputes,
        0,
        "Case 1 (trivia): CompiledLibrary recomputes must be 0"
    );

    // --- Case 2: Private layout/style edit inside `Button` (`gap: 8dp` -> `gap: 16dp`) -> 0 recomputes downstream ---
    db.reset_stats();
    let lib_src_style = lib_src_base.replace("gap: 8dp", "gap: 16dp");
    db.set_source(lib_file, Arc::from(lib_src_style.clone()));
    let screen_sum_2 = db
        .component_summary(screen_owner)
        .expect("Screen after private style edit");
    let app_lib_2 = db
        .compiled_library(app_pkg)
        .expect("app lib after private style edit");
    assert!(Arc::ptr_eq(&screen_sum_0, &screen_sum_2));
    assert!(Arc::ptr_eq(&app_lib_0, &app_lib_2));
    assert_eq!(
        db.stats(Q::ComponentSummary).recomputes,
        0,
        "Case 2 (private style edit): downstream ComponentSummary recomputes must be 0"
    );
    assert_eq!(
        db.stats(Q::CompiledLibrary).recomputes,
        0,
        "Case 2 (private style edit): downstream CompiledLibrary recomputes must be 0"
    );

    // --- Case 3: Unreachable private helper edit (`unused_helper` & `UnusedWidget`) -> 0 recomputes downstream ---
    db.reset_stats();
    let lib_src_helper = lib_src_style
        .replace("n + 1", "n + 42")
        .replace("text(\"unused\")", "text(\"still unused\")");
    db.set_source(lib_file, Arc::from(lib_src_helper.clone()));
    let screen_sum_3 = db
        .component_summary(screen_owner)
        .expect("Screen after private helper edit");
    let app_lib_3 = db
        .compiled_library(app_pkg)
        .expect("app lib after private helper edit");
    assert!(Arc::ptr_eq(&screen_sum_0, &screen_sum_3));
    assert!(Arc::ptr_eq(&app_lib_0, &app_lib_3));
    assert_eq!(
        db.stats(Q::ComponentSummary).recomputes,
        0,
        "Case 3 (private helper edit): downstream ComponentSummary recomputes must be 0"
    );
    assert_eq!(
        db.stats(Q::CompiledLibrary).recomputes,
        0,
        "Case 3 (private helper edit): downstream CompiledLibrary recomputes must be 0"
    );

    // --- Case 4: Public prop / slot / event change -> immediate invalidation ---
    db.reset_stats();
    let lib_src_prop = lib_src_base.replace(
        "export component Button(label: String, tone: Tone = .Neutral)",
        "export component Button(label: String, tone: Tone = .Neutral, disabled: Bool = false)",
    );
    db.set_source(lib_file, Arc::from(lib_src_prop));
    let _ = db
        .component_summary(screen_owner)
        .expect("Screen after prop add");
    assert!(
        db.stats(Q::ComponentSummary).recomputes >= 1,
        "Case 4 (public prop change): Screen ComponentSummary MUST recompute"
    );

    // --- Case 5: `single_flow_root` flip via `display: .contents` -> immediate invalidation ---
    db.set_source(lib_file, Arc::from(lib_src_base));
    let _ = db.compiled_library(app_pkg).expect("reset baseline");
    let lib_before_flow = db.compiled_library(lib_pkg).expect("lib baseline");
    assert!(
        lib_before_flow
            .entry(".", "Button")
            .unwrap()
            .single_flow_root()
    );

    db.reset_stats();
    let lib_src_contents = lib_src_base.replace(
        "row(gap: 8dp, padding: 4dp)",
        "row(display: .contents, gap: 8dp)",
    );
    db.set_source(lib_file, Arc::from(lib_src_contents));
    let lib_after_flow = db.compiled_library(lib_pkg).expect("lib after contents");
    assert!(
        !lib_after_flow
            .entry(".", "Button")
            .unwrap()
            .single_flow_root(),
        "Case 5: display: .contents with 2 flow children must flip single_flow_root to false"
    );
    let _ = db.compiled_library(app_pkg).expect("app after flow flip");
    assert!(
        db.stats(Q::ComponentSummary).recomputes >= 1,
        "Case 5 (single_flow_root flip): downstream ComponentSummary MUST recompute"
    );

    // Verify `single_flow_root` flip via child fill (`1` root -> `2` roots in fill) invalidates immediately!
    let fill_lib = FileId::new(9);
    let fill_app = FileId::new(10);
    let fill_pkg = PackageId::new(9);
    let fill_lib_src = "@fret(1)\nexport component SlotPass() { slot }\nexport component Wrap() { SlotPass() { fill { row } } }\n";
    let fill_app_src =
        "@fret(1)\nimport { Wrap } from \"@acme/fill\"\nexport component Host() { Wrap() }\n";
    db.set_source(fill_lib, Arc::from(fill_lib_src));
    db.set_source(fill_app, Arc::from(fill_app_src));
    db.set_manifest(fill_lib, Manifest::new(fill_pkg, BTreeMap::new()));
    db.set_manifest(
        fill_app,
        Manifest::new(fill_pkg, BTreeMap::from([("@acme/fill".into(), fill_lib)])),
    );
    let mut fill_spec = PackageSpec::default();
    fill_spec.name = "@acme/fill".into();
    fill_spec.role = PackageRole::Library;
    fill_spec.exports.insert(".".into(), fill_app);
    fill_spec.files.insert(fill_lib, "fill/lib.fret".into());
    fill_spec.files.insert(fill_app, "fill/app.fret".into());
    db.set_package(fill_pkg, fill_spec);
    let f0 = db.compiled_library(fill_pkg).expect("fill baseline");
    assert!(f0.entry(".", "Host").unwrap().single_flow_root());
    db.reset_stats();
    db.set_source(
        fill_lib,
        Arc::from(fill_lib_src.replace("fill { row }", "fill { row; row }")),
    );
    let f1 = db.compiled_library(fill_pkg).expect("fill flipped");
    assert!(!f1.entry(".", "Host").unwrap().single_flow_root());
    assert!(db.stats(Q::ComponentSummary).recomputes >= 1);

    // --- Case 6: `Secret<T>` taint flip -> immediate invalidation ---
    db.set_source(lib_file, Arc::from(lib_src_base));
    let _ = db
        .compiled_library(app_pkg)
        .expect("reset before taint flip");
    db.reset_stats();
    let lib_src_secret = lib_src_base
        .replace("label: String", "label: Secret<String>")
        .replace("text(label)", "text(label, w: 120dp, truncate: true)");
    db.set_source(lib_file, Arc::from(lib_src_secret));
    let lib_after_secret = db.compiled_library(lib_pkg).expect("lib after taint flip");
    assert_eq!(
        lib_after_secret
            .entry(".", "Button")
            .unwrap()
            .contract
            .taint_surface
            .params
            .get("label"),
        Some(&Taint::OuterSecret)
    );
    let _ = db.compiled_library(app_pkg).expect("app after taint flip");
    assert!(
        db.stats(Q::ComponentSummary).recomputes >= 1,
        "Case 6 (Secret<T> taint flip): downstream ComponentSummary MUST recompute"
    );

    // --- Case 7: Cross-package visibility (`export` -> `export(package)`) & nominal origin (`PackageId`) change ---
    db.set_source(lib_file, Arc::from(lib_src_base));
    let clean_app = db.compiled_library(app_pkg).expect("reset before vis flip");
    assert!(!clean_app.has_errors());

    // 7a. Visibility downgrade: `export component Button` -> `export(package) component Button`
    db.reset_stats();
    let lib_src_pkg_only = lib_src_base.replace(
        "export component Button",
        "export(package) component Button",
    );
    db.set_source(lib_file, Arc::from(lib_src_pkg_only));
    let broken_app = db
        .compiled_library(app_pkg)
        .expect("app after vis downgrade");
    assert!(
        broken_app.has_errors() && error_codes(&broken_app.diagnostics).contains("E603"),
        "Case 7a: cross-package visibility downgrade must immediately emit E603: {:#?}",
        broken_app.diagnostics
    );
    assert!(db.stats(Q::CompiledLibrary).recomputes >= 1);

    // 7b. Nominal origin (`PackageId`) change: moving `lib_file` into same package as `app_file`
    // restores visibility of `export(package) component Button`!
    db.reset_stats();
    db.set_manifest(lib_file, Manifest::new(app_pkg, BTreeMap::new()));
    let recovered_app = db
        .compiled_library(app_pkg)
        .expect("app after PackageId change");
    assert!(
        !recovered_app.has_errors(),
        "Case 7b: changing PackageId to same package must immediately clear E603: {:#?}",
        recovered_app.diagnostics
    );
    assert!(db.stats(Q::CompiledLibrary).recomputes >= 1);
}

// ===========================================================================
// Gate 5: Zero-CST-Leak Gate + Targeted Semantic & Projection Unit Gates
// ===========================================================================

#[test]
fn zero_cst_leak_gate_across_sema_and_query() {
    let compiler_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = [
        "SyntaxNode",
        "SyntaxKind",
        "GreenNode",
        "GreenCursor",
        "GreenToken",
        "SyntaxToken",
        "SyntaxElement",
        "GreenElement",
        "fret_syntax::Parse",
    ];
    let mut files = Vec::new();
    collect_rs_files(&compiler_src.join("sema"), &mut files);
    collect_rs_files(&compiler_src.join("query"), &mut files);
    assert!(
        files.len() >= 8,
        "expected >= 8 source files under sema/ and query/, found {}",
        files.len()
    );

    let mut violations = Vec::new();
    for path in files {
        // `query/frontend.rs` is the sole Wave 1 CST-to-HIR lowering boundary.
        if path.ends_with(Path::new("query").join("frontend.rs")) {
            continue;
        }
        let content = fs::read_to_string(&path).expect("read source");
        for (line_idx, line) in content.lines().enumerate() {
            for needle in forbidden {
                if line.contains(needle) {
                    violations.push(format!(
                        "{}:{}: forbidden CST identifier `{needle}`",
                        path.display(),
                        line_idx + 1
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "ZERO-CST-LEAK violation(s) found:\n{}",
        violations.join("\n")
    );
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
}

#[test]
fn tokens_themes_cycle_detection_and_override_validation() {
    // 1. Valid token alias + theme inheritance override folding
    let (_, ok_lib) = compile_mem_both(
        r#"
export tokens Palette {
    surface {
        base: Color = #112233
        elevated: Color = $Palette.surface.base
    }
    spacing {
        md: Length = 12dp
    }
}
export theme dark for Palette {
    surface {
        base = #0a0b0c
    }
}
export theme high_contrast_dark for Palette extends dark @high_contrast {
    spacing {
        md = 16dp
    }
}
export component App() { row(bg: $Palette.surface.elevated) }
"#,
    );
    assert!(!ok_lib.has_errors(), "{:#?}", ok_lib.diagnostics);
    let hc = ok_lib
        .themes
        .values()
        .find(|t| t.name == "high_contrast_dark")
        .expect("high_contrast_dark theme");
    assert!(hc.is_high_contrast);
    let expected_color = [
        (0x0a as f32 / 255.0).to_bits(),
        (0x0b as f32 / 255.0).to_bits(),
        (0x0c as f32 / 255.0).to_bits(),
        1.0_f32.to_bits(),
    ];
    assert_eq!(
        hc.values.get(".surface.elevated"),
        Some(&ConstValue::Color(expected_color))
    );

    // 2. Token alias cycle -> E409
    let (_, cycle_lib) = compile_mem_both(
        r#"
export tokens BadTokens {
    a: Color = $BadTokens.b
    b: Color = $BadTokens.a
}
export component App() { row }
"#,
    );
    assert!(
        error_codes(&cycle_lib.diagnostics).contains("E409"),
        "expected E409 for token alias cycle: {:#?}",
        cycle_lib.diagnostics
    );

    // 3. Unknown theme override key -> E413
    let (_, unknown_override_lib) = compile_mem_both(
        r#"
export tokens Palette { bg: Color = #000000 }
export theme bad_theme for Palette { does_not_exist = #ffffff }
export component App() { row }
"#,
    );
    assert!(
        error_codes(&unknown_override_lib.diagnostics).contains("E413"),
        "expected E413 for unknown theme override: {:#?}",
        unknown_override_lib.diagnostics
    );

    // 4. Theme inheritance cycle -> E409
    let (_, theme_cycle_lib) = compile_mem_both(
        r#"
export tokens Palette { bg: Color = #000000 }
export theme theme_a for Palette extends theme_b {}
export theme theme_b for Palette extends theme_a {}
export component App() { row }
"#,
    );
    assert!(
        error_codes(&theme_cycle_lib.diagnostics).contains("E409"),
        "expected E409 for theme inheritance cycle: {:#?}",
        theme_cycle_lib.diagnostics
    );
}

#[test]
fn cross_package_enum_exhaustiveness_and_non_shadowing_fn_calls() {
    let lib_file = FileId::new(10);
    let app_file = FileId::new(11);
    let lib_pkg = PackageId::new(10);
    let app_pkg = PackageId::new(11);

    let mut db = QueryDb::new(1024);
    db.set_source(
        lib_file,
        Arc::from("@fret(1)\nexport enum Status { Open, Closed }\n"),
    );
    let app_missing_wild = r#"@fret(1)
import { Status } from "@ext/model"
fn label(x: Int) -> Int = x + 1
export component App(status: Status, label: Int = 0) {
    let doubled = label(label)
    let txt = match status {
        .Open => "open",
        .Closed => "closed",
    }
    text(f"{txt}:{doubled}")
}
"#;
    db.set_source(app_file, Arc::from(app_missing_wild));
    db.set_manifest(lib_file, Manifest::new(lib_pkg, BTreeMap::new()));
    db.set_manifest(
        app_file,
        Manifest::new(app_pkg, BTreeMap::from([("@ext/model".into(), lib_file)])),
    );
    let mut app_spec = PackageSpec::default();
    app_spec.name = "app".into();
    app_spec.role = PackageRole::App;
    app_spec.entry = Some(app_file);
    app_spec.exports.insert(".".into(), app_file);
    app_spec.files.insert(app_file, "app/src/main.fret".into());
    db.set_package(app_pkg, app_spec);

    // Cross-package enum without `_ =>` must emit E206, while `label(label)` resolves fn without shadowing!
    let err_lib = db.compiled_library(app_pkg).expect("cross-pkg match");
    assert!(
        error_codes(&err_lib.diagnostics).contains("E206"),
        "expected E206 for non-exhaustive cross-package enum match: {:#?}",
        err_lib.diagnostics
    );

    // Adding `_ =>` makes it pass cleanly (including non-shadowing `label(label)` call).
    db.set_source(
        app_file,
        Arc::from(app_missing_wild.replace(
            ".Closed => \"closed\",",
            ".Closed => \"closed\",\n        _ => \"other\",",
        )),
    );
    let ok_lib = db
        .compiled_library(app_pkg)
        .expect("cross-pkg match with wildcard");
    assert!(!ok_lib.has_errors(), "{:#?}", ok_lib.diagnostics);
}

#[test]
fn slot_host_projection_branch_polarity_and_live_owner_qualified_resolution() {
    let file = FileId::new(20);
    let pkg = PackageId::new(20);
    let base_src = r#"@fret(1)
export component Card(compact: Bool = false) {
    if compact {
        row(font_size: 12dp) {
            slot content
        }
    } else {
        col(bg: #111111) {
            slot content
        }
    }
}
"#;
    let mut db = QueryDb::new(512);
    db.set_source(file, Arc::from(base_src));
    db.set_manifest(file, Manifest::new(pkg, BTreeMap::new()));
    let mut spec = PackageSpec::default();
    spec.name = "cards".into();
    spec.role = PackageRole::Library;
    spec.exports.insert(".".into(), file);
    spec.files.insert(file, "cards/src/index.fret".into());
    db.set_package(pkg, spec);

    let lib = db.compiled_library(pkg).expect("cards lib");
    let card = lib.entry(".", "Card").expect("Card");
    let proj = card
        .slot_host_projections
        .get("content")
        .expect("content slot host projection");
    assert!(
        matches!(proj, SlotHostProjection::MultiBranch(branches) if branches.len() == 2),
        "expected 2 branching hosts, got: {proj:#?}"
    );
    if let Some(branches) = proj.branches() {
        let mut saw_true = false;
        let mut saw_false = false;
        for b in branches {
            match b.conditions.first() {
                Some(BranchCondition::WhenTrue(_)) => {
                    saw_true = true;
                    assert!(
                        b.host.typography_reset,
                        "row(font_size: 12dp) must set typography_reset"
                    );
                    assert!(db.resolve_qualified(b.host.node).unwrap().is_some());
                    let range = db.resolve_range(b.host.node).unwrap().expect("live range");
                    assert!(base_src[range.start as usize..range.end as usize].starts_with("row"));
                }
                Some(BranchCondition::WhenFalse(_)) => {
                    saw_false = true;
                    assert!(
                        b.host.backdrop_reset,
                        "col(bg: #111111) must set backdrop_reset"
                    );
                    assert!(db.resolve_qualified(b.host.node).unwrap().is_some());
                    let range = db.resolve_range(b.host.node).unwrap().expect("live range");
                    assert!(base_src[range.start as usize..range.end as usize].starts_with("col"));
                }
                other => panic!("unexpected condition {other:?}"),
            }
        }
        assert!(saw_true && saw_false);

        // Insert a declaration before `Card` (shifting `ItemId` 0 -> 1); `OwnerQualified` host handles
        // MUST still resolve to the exact shifted ranges!
        let shifted_src = base_src.replace("@fret(1)\n", "@fret(1)\nconst header_shift: Int = 1\n");
        db.set_source(file, Arc::from(shifted_src.clone()));
        for b in branches {
            let range = db
                .resolve_range(b.host.node)
                .unwrap()
                .expect("shifted range");
            let slice = &shifted_src[range.start as usize..range.end as usize];
            assert!(
                slice.starts_with("row") || slice.starts_with("col"),
                "got `{slice}`"
            );
        }
    }
}

#[test]
fn component_recursion_cycle_detection_and_max_depth_acceptance() {
    // 1. Unbounded mutual recursion -> E216
    let (_, cycle_lib) = compile_mem_both(
        r#"
component A() { B() }
component B() { A() }
export component App() { A() }
"#,
    );
    assert!(
        error_codes(&cycle_lib.diagnostics).contains("E216"),
        "expected E216 for unbounded mutual recursion: {:#?}",
        cycle_lib.diagnostics
    );

    // 2. Bounded recursion with `@max_depth(3, remaining as rem)` guarded by `rem > 0` -> valid!
    let (_, bounded_lib) = compile_mem_both(
        r#"
export component TreeNode(label: String) @max_depth(3, remaining as rem) {
    col {
        text(label)
        if rem > 0 {
            TreeNode(label: "child")
        }
    }
}
export component App() { TreeNode(label: "root") }
"#,
    );
    assert!(
        !bounded_lib.has_errors(),
        "bounded @max_depth recursion must pass: {:#?}",
        bounded_lib.diagnostics
    );
}

#[test]
fn diagnostic_spans_stay_accurate_across_declaration_insertions() {
    let file = FileId::new(30);
    let pkg = PackageId::new(30);
    let bad_src = "@fret(1)\nexport component Bad(s: Secret<Bool>) {\n    if s { row }\n}\n";
    let shifted_src = "@fret(1)\nconst inserted: Int = 123\nexport component Bad(s: Secret<Bool>) {\n    if s { row }\n}\n";

    let mut db = QueryDb::new(256);
    db.set_manifest(file, Manifest::new(pkg, BTreeMap::new()));
    let mut spec = PackageSpec::default();
    spec.name = "spans".into();
    spec.role = PackageRole::App;
    spec.entry = Some(file);
    spec.exports.insert(".".into(), file);
    spec.files.insert(file, "spans/main.fret".into());
    db.set_package(pkg, spec);

    for src in [bad_src, shifted_src] {
        db.set_source(file, Arc::from(src));
        let lib = db.compiled_library(pkg).expect("compiled");
        let diag = lib
            .diagnostics
            .iter()
            .find(|d| d.code == "E501")
            .unwrap_or_else(|| panic!("expected E501 in {:#?}", lib.diagnostics));
        let (start, end) = diag.span.expect("E501 diagnostic must have checked span");
        let slice = &src[start as usize..end as usize];
        assert_eq!(
            slice, "s",
            "span should point precisely to secret condition `s`, got `{slice}`"
        );
    }
    let _ = OwnerId::new;
}

#[test]
fn root_slot_portal_host_and_match_arm_slot_projection() {
    let (_, lib) = compile_mem_both(
        r#"
enum Mode { Compact, Full }
export component DirectSlot() {
    slot content
}
export component ExactDirectSlot() {
    slot content(part: main)
}
export component DelegatedRootSlot() {
    DirectSlot() {
        fill content => slot body
    }
}
export component TransparentOne() {
    row(display: .contents) {
        row
    }
}
export component TransparentTwo() {
    row(display: .contents) {
        row
        row
    }
}
export component PortalHosted() {
    frame @portal_host(space: .local, clip: .panel, modal: .local) {
        slot body
    }
}
export component PortalWrapper() {
    PortalHosted() { fill body { row } }
}
export component PlainWrapper() {
    row { text("plain") }
}
export component MatchHost(mode: Mode = .Compact) {
    match mode {
        .Compact => { row(font_size: 12dp) { slot item } }
        .Full => { col(bg: #222222) { slot item } }
    }
}
"#,
    );
    assert!(!lib.has_errors(), "{:#?}", lib.diagnostics);

    let direct = lib.entry(".", "DirectSlot").expect("DirectSlot");
    assert_eq!(direct.root_slot(), Some("content"));
    assert!(!direct.single_flow_root());

    let exact_direct = lib.entry(".", "ExactDirectSlot").expect("ExactDirectSlot");
    assert_eq!(exact_direct.root_slot(), Some("content"));
    assert!(exact_direct.single_flow_root());

    let delegated = lib
        .entry(".", "DelegatedRootSlot")
        .expect("DelegatedRootSlot");
    assert_eq!(delegated.root_slot(), Some("body"));

    let t1 = lib.entry(".", "TransparentOne").expect("TransparentOne");
    assert!(t1.single_flow_root());
    assert_eq!(t1.root_slot(), None);

    let t2 = lib.entry(".", "TransparentTwo").expect("TransparentTwo");
    assert!(!t2.single_flow_root());

    let portal = lib.entry(".", "PortalHosted").expect("PortalHosted");
    assert!(!portal.root_lacks_portal_host());
    assert!(matches!(
        portal.slot_host_projections.get("body"),
        Some(SlotHostProjection::Uniform(_))
    ));

    let portal_wrap = lib.entry(".", "PortalWrapper").expect("PortalWrapper");
    assert!(!portal_wrap.root_lacks_portal_host());

    let plain = lib.entry(".", "PlainWrapper").expect("PlainWrapper");
    assert!(plain.root_lacks_portal_host());

    let match_host = lib.entry(".", "MatchHost").expect("MatchHost");
    let proj = match_host
        .slot_host_projections
        .get("item")
        .expect("item projection");
    let branches = proj.branches().expect("multi-branch MatchArm projection");
    assert_eq!(branches.len(), 2);
    assert!(
        branches
            .iter()
            .all(|b| matches!(b.conditions.first(), Some(BranchCondition::MatchArm { .. }))),
        "expected MatchArm conditions, got {branches:#?}"
    );
}
