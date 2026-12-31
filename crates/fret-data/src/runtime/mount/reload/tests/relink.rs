use super::*;
use fret_core::{ChangeSource, EventKind, UiAction};

#[test]
fn keyed_handlers_follow_all_forwarded_frames() {
    for component in [
        "component Item(value: Int) { row { on click => emit choose(value) } }",
        "component Inner(v: Int) { row { on click => emit choose(v) } }\ncomponent Item(value: Int) { Inner(v: value) }",
    ] {
        let source = r#"@fret(1)
extern readonly items: List<Int>
action choose(Int) = "choose"
COMPONENT
export component Main() {
    col &table { for item in items key item { Item(value: item) } }
}"#
        .replace("COMPONENT", component);
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let items = store.path("items");
        assert!(store.set(items, int_items(&[1])));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[items])
                    .with_actions(&["choose"]),
            )
            .unwrap();
        let parent = mount.named_node("table").unwrap();
        for values in [&[2][..], &[2, 3], &[], &[4, 5, 6]] {
            assert!(store.set(items, int_items(values)));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.children(parent).len(), values.len());
            for (i, &expected) in values.iter().enumerate() {
                let node = tree.children(parent)[i];
                assert!(tree.trigger(node, &EventKind::Click, ChangeSource::Mouse));
                let actions = store
                    .publish_frame(&mut tree, [&mut mount])
                    .unwrap()
                    .into_actions()
                    .collect::<Vec<_>>();
                assert!(
                    matches!(actions.as_slice(), [UiAction::Trigger { payload:Some(UiValue::I64(actual)), .. }] if *actual == expected),
                    "{component} {values:?}: {actions:?}"
                );
            }
        }
    }
}

#[test]
fn simultaneous_port_and_branch_changes_match_cold_expansion() {
    for (link, otherwise) in [
        ("Flag &flag()", ""),
        (
            "Flag &flag()",
            r#"else { if !&flag.enabled { text("Idle") } }"#,
        ),
        (
            "Flag &source(); Relay &flag(value: &source.enabled)",
            r#"else { if !&flag.enabled { text("Idle") } }"#,
        ),
    ] {
        let source = r#"@fret(1)
extern readonly show: Bool
extern readonly checked: Bool
component Flag() { out enabled: Bool = checked
    row
}
component Relay(value: Bool) { out enabled: Bool = value
    row
}
export component Main() {
    col &root {
        LINK
        if show { if &flag.enabled { text("Ready") } }
        OTHERWISE
    }
}"#
        .replace("LINK", link)
        .replace("OTHERWISE", otherwise);
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = ["show", "checked"].map(|name| store.path(name));
        let options = BundleMountOptions::default().with_extern_paths(&paths);
        for path in paths {
            assert!(store.set(path, false.into()));
        }
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        for enabled in [true, false, true] {
            for path in paths {
                assert!(store.set(path, enabled.into()));
            }
            mount.flush(&mut tree, &mut store).unwrap();
            let mut cold_tree = UiTree::new();
            let cold = bundle
                .mount("Main", &mut cold_tree, &mut store, options)
                .unwrap();
            let label = |mount: &MountedBundle, tree: &UiTree| {
                tree.children(mount.named_node("root").unwrap())
                    .iter()
                    .filter_map(|&id| tree.text_content(id).map(|v| v.as_str().to_owned()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(label(&mount, &tree), label(&cold, &cold_tree));
            let expected: &[&str] = if enabled {
                &["Ready"]
            } else if otherwise.is_empty() {
                &[]
            } else {
                &["Idle"]
            };
            assert_eq!(label(&mount, &tree), expected);
        }
    }
}

#[test]
fn keyed_growth_preserves_unrelated_table_updates() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly levels: KeyedTable<Int, Number>
component Item(value: Int) { text(f"{value}") }
export component Main() {
    col {
        row &sample(opacity: lookup(levels, 42) ?? 1.0)
        col &table { for item in items key item { Item(value: item) } }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["items", "levels"].map(|name| store.path(name));
    let table = store.create_keyed_table();
    store.set_keyed_table(paths[1], table).unwrap();
    assert!(store.set(paths[0], int_items(&[1])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&paths),
        )
        .unwrap();
    let sample = mount.named_node("sample").unwrap();
    for (values, level) in [(&[1, 2][..], 0.25), (&[], 0.5), (&[3, 4, 5], 0.75)] {
        store
            .upsert_keyed_entry(table, 42i64.into(), UiValue::F64(level))
            .unwrap();
        assert!(store.set(paths[0], int_items(values)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(sample).unwrap().opacity, level as f32);
        assert_eq!(
            tree.children(mount.named_node("table").unwrap()).len(),
            values.len()
        );
    }
}

#[test]
fn scoped_splice_rebases_captured_parameter_and_context_reads() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
extern readonly name: String
context strength: Number
component Extra() { row }
component Label(value: String) {
    consume strength as alpha: Number = 1.0
    text(value, opacity: alpha)
}
export component Main() {
    col &root {
        provide strength: 0.5
        if shown { Extra() }
        Label &label(value: name)
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["shown", "name"].map(|name| store.path(name));
    assert!(store.set(paths[0], true.into()));
    assert!(store.set(paths[1], "Ada".into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    let label = mount.named_node("label").unwrap();
    let provider = tree.occupant_id(mount.named_node("root").unwrap()).unwrap();
    for shown in [false, true, false] {
        assert!(store.set(paths[0], shown.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.named_node("label"), Some(label));
        assert_eq!(
            mount.active_property(&store, label, "opacity"),
            Some(&UiValue::F64(0.5))
        );
        assert_eq!(
            mount.property_context_provider(&tree, label, "opacity"),
            Some(provider)
        );
        let (key, value, _, _) = mount
            .style_trace(&tree, &store, label)
            .unwrap()
            .find(|(_, _, _, deps)| deps == &[paths[1]])
            .unwrap();
        assert_eq!(value, Some(&UiValue::from("Ada")));
        assert_eq!(mount.active_property(&store, label, key), value);
    }
}
