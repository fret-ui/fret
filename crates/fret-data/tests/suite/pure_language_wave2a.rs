use super::support;
use std::fmt::Write as _;

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_core::{NodeKind, UiTree};
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_loader::MountProfile;
use support::{evaluate, output_blueprint};

#[test]
fn app_pure_block_splits_a_long_let_chain_and_keeps_faults_lazy() {
    let mut source = String::new();
    source.push_str(
        "@fret(1)\nextern readonly divisor: Int\nextern readonly enabled: Bool\n\
         export component Main() {\n    computed result: Int {\n        let step_0 = 240 % divisor\n",
    );
    for step in 1..=300 {
        writeln!(source, "        let step_{step} = step_{} + 1", step - 1).unwrap();
    }
    source
        .push_str("        enabled ? step_300 : 19\n    }\n    text &display(f\"{result}\")\n}\n");

    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let dags: Vec<_> = (0..).map_while(|id| bundle.dag(id)).collect();
    assert!(dags.iter().all(|dag| dag.reg_types.len() <= 256));
    assert!(dags.iter().map(|dag| dag.reg_types.len()).sum::<usize>() > 280);

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let divisor = store.path("divisor");
    let enabled = store.path("enabled");
    assert!(store.set(divisor, 0.into()));
    assert!(store.set(enabled, false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[divisor, enabled]),
        )
        .unwrap();
    let display = mount.named_node("display").unwrap();
    let content = |tree: &UiTree| tree.text_content(display).unwrap().as_str().to_owned();
    assert_eq!(content(&tree), "19");

    assert!(store.set(enabled, true.into()));
    assert!(store.set(divisor, 7.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(content(&tree), "302");

    assert!(store.set(divisor, 9.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(content(&tree), "306");

    assert!(store.set(divisor, 0.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(content(&tree), "");

    assert!(store.set(enabled, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(content(&tree), "19");
}

#[test]
fn pure_declarations_and_blocks_keep_lexical_bindings() {
    let declarations = r#"
type Count = Int
const offset: Count = add(1_000, 2)
fn add(x: Count, y: Int) -> Int = x + y
fn label(x: Count, _: Int, _: Int) -> String {
    let _ignored = x
    let _ = 1
    let _ = 2
    let total: Count = x + offset
    f"out {total}"
}
"#;
    assert_eq!(
        evaluate(declarations, "String", "label(3, 1, 2)"),
        "out 1005".into()
    );
}

#[test]
fn pure_declarations_preserve_nominal_types_and_check_arguments() {
    for source in [
        "struct A { x: Int }\nstruct B { x: Int }\nfn as_b(a: A) -> B = a",
        "enum E { Hit(Int), Miss }\nfn bogus() -> E = {oops: 3}",
        "struct R { x: Int }\nfn missing(r: R) -> Bool = r.typo",
        "const dt: Duration = 90deg",
        "const a: Angle = 5ms",
        "fn take(x: Bool) -> Bool = x\nfn wrong() -> Bool = take(abs(true))",
        "component Panel(angle: Angle = 5ms) { row }",
    ] {
        let result = FretBundle::compile_single_module(&format!(
            "@fret(1)\n{source}\nexport component Main() {{ row }}"
        ));
        assert!(result.is_err(), "{source}");
    }
}

#[test]
fn pure_and_alias_cycles_and_ambient_reads_are_link_errors() {
    for (declarations, error_code) in [
        (
            "type A = List<B>\ntype B = A\nextern readonly root: A",
            "E216",
        ),
        ("const a: Int = f()\nfn f() -> Int = a", "E216"),
        ("fn f() -> Int = g()\nfn g() -> Int = f()", "E216"),
        ("extern readonly a: Int\nfn f() -> Int = a", "E"),
        ("fn f() -> Bool = $env.reduced_motion", "E"),
    ] {
        let source = format!("@fret(1)\n{declarations}\nexport component Main() {{ row }}");
        let error = FretBundle::compile_single_module(&source).unwrap_err();
        assert!(
            error.diagnostic_code().starts_with(error_code),
            "{source}: {error}"
        );
    }
}

#[test]
fn nested_patterns_shadow_module_constants_and_expose_payloads() {
    let declarations = r#"
enum ValueBox { Item(Int) }
enum ResultBox { Ok(ValueBox), Missing }
const picked: Int = 100
const sample: ResultBox = .Ok(.Item(12))
fn absent() -> Int? = null
"#;
    assert_eq!(
        evaluate(
            declarations,
            "String",
            r#"f"{match (sample, true) { (.Ok(.Item(picked)), true) => picked, _ => -1 }}:{absent() ?? 9}""#
        ),
        "12:9".into()
    );
}

#[test]
fn record_and_list_spreads_preserve_field_types_and_element_order() {
    let declarations = r#"
struct Row { count: Int, label: String }
const first: Row = {count: 9, label: "first"}
const last: Row = {count: 17, label: "last"}
const row: Row = {...first, ...last}
const base: List<Int> = [8, 9]
const numbers: List<Int> = [0, ...base, row.count]
"#;
    assert_eq!(
        evaluate(
            declarations,
            "String",
            r#"f"{row.label}:{row.count}:{numbers[2]}""#
        ),
        "last:17:9".into()
    );
    for expression in [
        "{count: 1}",
        "{count: 1, count: 2, label: \"bad\"}",
        "{...base}",
    ] {
        assert!(
            output_blueprint(declarations, "Row", expression).is_err(),
            "{expression}"
        );
    }
}

#[test]
fn deprecation_diagnostics_have_source_spans_and_the_notes_stay_out_of_the_bundle() {
    let source = r#"@fret(1)
const bias: Int = 7 @deprecated(note: "Pass the offset")
extern readonly n: Int
export component Main() { text &scaled(f"{n * 2 + bias}") }
"#;
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname='purity'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
    );
    fs.insert_text("main.fret", source);
    let output = compile_package(&fs, "", None, &CompileOptions::default());
    let warning = output
        .diagnostics
        .iter()
        .find(|item| item.message.contains("Pass the offset"))
        .expect("deprecation warning");
    let (start, end) = warning.span.expect("source range of the deprecated use");
    assert_eq!(&source[start as usize..end as usize], "bias");
    let bytes = output.fretb.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("Pass the offset"));
    let bundle = FretBundle::from_fretb(&bytes, &MountProfile::default()).unwrap();
    let mut store = DataStore::new();
    let n = store.path("n");
    assert!(store.set(n, 9.into()));
    let mut tree = UiTree::new();
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[n]),
        )
        .unwrap();
    assert_eq!(
        tree.text_content(mount.named_node("scaled").unwrap())
            .unwrap()
            .as_str(),
        "25"
    );
}

#[test]
fn rich_spans_keep_captures_and_alias_types() {
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
enum Payload { Text(String) }
enum Message { Data(Payload), Missing }
type Incoming = Message
const message: Incoming = .Data(.Text("hello"))
export component Main() {
    rich_text &caption(rich([
        span(match message { .Data(.Text(caption)) => caption, .Missing => "empty" }, font_weight: 700),
        span(" above"),
    ]))
}
"#).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let Some(NodeKind::RichText(rich)) = tree.kind(mount.named_node("caption").unwrap()) else {
        panic!("expected rich text");
    };
    assert_eq!(rich.text(), "hello above");
    assert_eq!(rich.spans()[0].range(), 0..5);
    assert_eq!(
        rich.spans()[0].weight(),
        Some(fret_core::text::FontWeight::BOLD)
    );
}

#[test]
fn coalesce_contextualizes_non_empty_nominal_record_and_list_fallbacks() {
    let declarations = r#"
struct Tab { id: String, label: String }
const tabs: List<Tab>? = null
const active_tab: Tab? = null
fn describe(items: List<Tab>, current: Tab) -> String = f"{current.label}:{len(items)}"
"#;
    assert_eq!(
        evaluate(
            declarations,
            "String",
            r#"describe(tabs ?? [{id: "scene", label: "Scene"}], active_tab ?? {id: "scene", label: "Scene"})"#
        ),
        UiValue::from("Scene:1")
    );
}
