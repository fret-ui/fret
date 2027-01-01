//! Two package versions and a fixed downstream application, built in memory.
use fret_compiler::{
    CompileOutput, LibraryApiSnapshot, MemoryPackageFs, Severity, compile_package,
    compile_package_with_contracts, diff_library_api,
};
use fret_core::{NodeId, UiTree};
use fret_data::{DataStore, runtime::FretBundle};

fn view(tree: &UiTree, node: NodeId) -> Vec<String> {
    let mut values = vec![];
    if let Some(v) = tree.text_content(node)
        && !v.as_str().is_empty()
    {
        values.push(v.as_str().to_owned());
    }
    for child in tree.children(node) {
        values.extend(view(tree, *child));
    }
    values
}
fn client(out: CompileOutput) -> (Vec<String>, Vec<String>) {
    let diags = out
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .collect::<Vec<_>>();
    if out
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        println!("consumer rejected {:?}", out.diagnostics);
        return (diags, vec![]);
    }
    let bundle = FretBundle::from_fretb(out.fretb.as_ref().unwrap(), &Default::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let m = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    (diags, view(&tree, m.root()))
}
fn build(
    file: &str,
    source: &str,
    exports: &str,
    consumer: &str,
) -> (LibraryApiSnapshot, CompileOutput) {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("widgets/fret.toml","[package]\nname='widgets'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='src/index.fret'\n");
    fs.insert_text(
        "widgets/src/index.fret",
        format!("@fret(1)\nexport {{ {exports} }} from \"./{file}.fret\"\n"),
    );
    fs.insert_text(
        format!("widgets/src/{file}.fret"),
        format!("@fret(1)\n{source}\n"),
    );
    fs.insert_text("app/fret.toml","[package]\nname='app'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n[dependencies]\nwidgets={path='../widgets'}\n");
    fs.insert_text("app/src/main.fret", format!("@fret(1)\n{consumer}\n"));
    let library = compile_package_with_contracts(&fs, "widgets", None, &Default::default());
    assert!(
        library
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        library.diagnostics
    );
    (
        library.library_api_snapshot.unwrap(),
        compile_package(&fs, "app", None, &Default::default()),
    )
}

const ROW: &str = r#"export struct Data { count: Int }
export struct Other { count: Int }
export component Panel(data: Data) { text(f"{data.count}") }"#;
const READ: &str = r#"import { Panel, ViewData } from "widgets"
export component Main() {
    let record: ViewData = { count: 7 }
    Panel(data: record)
}"#;
const DEFAULT: &str = r#"import { Panel } from "widgets"
export component Main() { Panel() }"#;

type Results = (
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
);
fn check(same: bool, old: (&str, &str, &str), new: (&str, &str, &str), app: &str) -> Results {
    let (a, c1) = build(old.0, old.1, old.2, app);
    let (b, c2) = build(new.0, new.1, new.2, app);
    assert_eq!(a == b, same);
    println!("identical_library_snapshots={}", a == b);
    let diff = diff_library_api(&a, &b, &Default::default(), "widgets/fret.toml");
    let codes = diff.iter().map(|d| d.code.to_string()).collect::<Vec<_>>();
    let (old_codes, before) = client(c1);
    let (new_codes, after) = client(c2);
    println!(
        "API diff={diff:?}\nconsumer={old_codes:?} -> {new_codes:?}, UI={before:?} -> {after:?}"
    );
    (codes, old_codes, new_codes, before, after)
}
#[test]
fn retarget_same_shape_export() {
    let (api, prev, next, old, new) = check(
        false,
        ("row", ROW, "Data as ViewData, Panel"),
        ("row", ROW, "Other as ViewData, Panel"),
        READ,
    );
    assert_eq!(api, ["library_breaking_signature"]);
    assert!(prev.is_empty());
    assert!(next.iter().any(|code| code == "E205"));
    assert_eq!(old, ["7"]);
    assert!(new.is_empty());
}
#[test]
fn internal_module_move() {
    let (api, prev, next, old, new) = check(
        false,
        ("row", ROW, "Data as ViewData, Panel"),
        ("renamed", ROW, "Data as ViewData, Panel"),
        READ,
    );
    assert!(api.is_empty());
    assert!(prev.is_empty() && next.is_empty());
    assert_eq!(old, ["7"]);
    assert_eq!(old, new);
}
#[test]
fn indirect_defaults() {
    let a = r#"const hint: String = "Save"
export component Panel(title: String = hint) { text(title) }"#;
    let b = a.replace("Save", "Discard");
    let literal = a.replace(" = hint)", " = \"hint\")");
    let other = a.replace(" = hint)", " = \"Save\")");
    for (left, right, old, new, same) in [
        (a, b.as_str(), "Save", "Discard", false),
        (literal.as_str(), a, "hint", "Save", false),
        (literal.as_str(), other.as_str(), "hint", "Save", false),
    ] {
        let (api, prev, next, before, after) = check(
            same,
            ("row", left, "Panel"),
            ("row", right, "Panel"),
            DEFAULT,
        );
        assert!(prev.is_empty() && next.is_empty());
        assert_eq!(before, [old]);
        assert_eq!(after, [new]);
        if same {
            assert!(api.is_empty());
        } else {
            assert_eq!(api, ["library_default_changed"]);
        }
    }
}
#[test]
fn expand_single_slot() {
    let a = r#"export component Panel() { col { slot header(title: "Active") } }"#;
    let b = a.replace("\"Active\"", "\"Active\", hint: \"Help\"");
    let positional = r#"import { Panel } from "widgets"
export component Main() { Panel() { fill header(label) { text(label) } } }"#;
    let named = positional.replace("header(label)", "header(title: label)");
    for call in [positional, named.as_str()] {
        let (api, prev, next, before, after) =
            check(false, ("row", a, "Panel"), ("row", &b, "Panel"), call);
        assert!(api.is_empty());
        assert_eq!(
            prev,
            if call == positional {
                vec!["positional_slot_fill_cross_package"]
            } else {
                vec![]
            }
        );
        assert_eq!(before, ["Active"]);
        if call == positional {
            assert_eq!(next, ["E410"]);
            assert!(after.is_empty());
        } else {
            assert!(next.is_empty());
            assert_eq!(after, ["Active"]);
        }
    }
}

fn single(src: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "panel/fret.toml",
        r#"
[package]
name = "panel"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
"#,
    );
    fs.insert_text("panel/src/main.fret", src);
    compile_package(&fs, "panel", None, &Default::default())
}

fn image(out: &CompileOutput) -> FretBundle {
    assert!(
        out.diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        out.diagnostics
    );
    FretBundle::from_fretb(out.fretb.as_ref().unwrap(), &Default::default()).unwrap()
}

#[test]
fn frozen_entry_host_loses_default_admission_only_for_required_or_renamed_entries() {
    let src = r#"@fret(1)
export component Main(title: String = "Inspector") { text(title) }
"#;
    for (source, admitted) in [
        (src.to_owned(), true),
        (src.replace("title", "caption"), true),
        (src.replace("Main", "Details"), false),
        (src.replace(" = \"Inspector\"", ""), false),
    ] {
        let bundle = image(&single(&source));
        let mut tree = UiTree::new();
        let result = bundle.mount("Main", &mut tree, &mut DataStore::new(), Default::default());
        assert_eq!(result.is_ok(), admitted, "{source}");
        if let Ok(mount) = result {
            assert_eq!(view(&tree, mount.root()), ["Inspector"]);
        }
    }
}
#[test]
fn entry_argument_admission() {
    use fret_data::{UiValue, runtime::BundleMountOptions};

    let source = "@fret(1)\nexport component Main(title: String) { col { text(\"header\"); text(title) } }\n";
    let bundle = image(&single(source));
    let ports = bundle.entry_ports("Main").unwrap();
    let port = ports.iter().find(|p| p.name() == Some("title")).unwrap();
    assert_eq!(port.name(), Some("title"));
    println!("Main.title port={port:?}");
    let pinned = bundle.host_schema_hash();
    assert!(pinned.is_some());
    for (name, parameters) in [
        ("valid", vec![("title", UiValue::Str("Inspector".into()))]),
        ("omitted", vec![]),
        ("typo", vec![("titel", UiValue::Str("Inspector".into()))]),
        ("wrong-kind", vec![("title", UiValue::I64(17))]),
        (
            "duplicate",
            vec![
                ("title", UiValue::Str("A".into())),
                ("title", UiValue::Str("B".into())),
            ],
        ),
    ] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let result = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_parameters(&parameters)
                    .with(|options| options.host_schema_hash = pinned),
            )
            .map(|m| view(&tree, m.root()));
        println!("pinned Main({name}) => {result:?}");
        match name {
            "valid" => assert_eq!(result.unwrap(), ["header", "Inspector"]),
            _ => assert!(result.is_err()),
        }
    }
}

#[test]
fn same_public_port_in_two_presentations() {
    use fret_data::{UiValue, runtime::BundleMountOptions};
    let used = r#"@fret(1)
struct Details { count: Int }
export component Main(detail: Details?) { col { text("header"); text(f"{detail?.count ?? 0}") } }
"#;
    let unused = used.replace(r#"; text(f"{detail?.count ?? 0}")"#, "");
    let a = single(used);
    let b = single(&unused);
    assert_eq!(image(&a).host_schema_hash(), image(&b).host_schema_hash());
    for (case, out) in [("read", &a), ("unread", &b)] {
        let bundle = image(out);
        let ports = bundle.entry_ports("Main").unwrap();
        let port = ports.iter().find(|p| p.name() == Some("detail")).unwrap();
        println!(
            "case={case} reflected_type={:?} hash={:?} port_hash={:?}",
            port.type_id(),
            bundle.host_schema_hash(),
            port.descriptor().type_layout_hash()
        );
        for (label, v) in [
            ("null", UiValue::Null),
            ("integer", UiValue::I64(17)),
            ("wrong-arity", UiValue::List(Vec::new().into())),
            ("list", UiValue::List(vec![UiValue::I64(5)].into())),
        ] {
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let result = bundle
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default()
                        .with_parameters(&[("detail", v)])
                        .with(|options| options.host_schema_hash = bundle.host_schema_hash()),
                )
                .map(|m| view(&tree, m.root()));
            // Records use the ABI's ordered list of field values. A mismatched arity
            // and a scalar must both be rejected, even if the body never reads it.
            assert!(port.type_id().is_some());
            match (label, case) {
                ("null", "read") => assert_eq!(result.unwrap(), ["header", "0"]),
                ("list", "read") => assert_eq!(result.unwrap(), ["header", "5"]),
                ("list" | "null", "unread") => assert_eq!(result.unwrap(), ["header"]),
                _ => assert!(
                    result.is_err(),
                    "case={case} value={label} mount={result:?}"
                ),
            }
        }
    }
}
