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

#[test]
fn scoped_candidate_aborts_before_large_loop_on_first_wired_node() {
    use crate::patch::TagSpec;
    use crate::schema::PartSpec;
    const SWITCH: [TagSpec; 1] = [TagSpec::new("switch", &[])
        .with_wire_id(7)
        .with_parts(&[PartSpec::required("trigger")])];
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly page: Int
extern readonly show_btn: Bool
extern readonly items: List<Int>
component WiredBtn() wraps headless::Switch {
    row @wire(headless::Switch::Trigger) { text("btn") }
}
export component Main() {
    col &host {
        if page == 0 {
            col {
                if show_btn { WiredBtn() }
                col &rows { for item in items key item { text(f"{item}") } }
            }
        } else {
            text("other")
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["page", "show_btn", "items"].map(|name| store.path(name));
    let many: Vec<i64> = (0..500).collect();
    assert!(store.set(paths[0], 1i64.into()));
    assert!(store.set(paths[1], true.into()));
    assert!(store.set(paths[2], int_items(&many)));
    let options = BundleMountOptions::default()
        .with_tags(&SWITCH)
        .with_extern_paths(&paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();

    let host = mount.named_node("host").unwrap();
    let original = tree.children(host).to_vec();
    let generation = mount.structure_generation();
    let owner = mount.publication_owner();
    // Switching to page 0 with show_btn=true must fail fast on WiredBtn before expanding 500 rows.
    assert!(store.set(paths[0], 0i64.into()));
    assert!(!mount.structure_is_current(&mut tree, &store, &VirtualAdapters::default(), None));
    let indices = vec![0usize];
    let frames = mount.scope_context_frames(&indices);
    let selection = super::super::ScopeSelection {
        indices: &indices,
        frames: &frames,
        entering: None,
    };
    let mut staging =
        super::super::scoped::Staging::borrow(mount.scratch.scoped_tree.as_ref().unwrap());
    let staged = staging.tree_mut().unwrap();
    super::super::MountCommitPipeline::stage_for_root(&tree, &store, mount.bundle.root, staged);
    let outcome = mount
        .bundle
        .program
        .mount_scoped_candidate(
            &mount.host.inputs.entry.name,
            staged,
            &mut store,
            options,
            (
                &mount,
                BundleReconcile {
                    prior_tree: Some(&tree),
                    scopes: Some(selection),
                    ..Default::default()
                },
            ),
        )
        .unwrap();
    let super::super::super::ScopedCandidate::NonIsolated { staged_nodes } = outcome else {
        panic!("expected non-isolated scoped candidate to abort early");
    };
    assert!(
        staged_nodes < 10,
        "scoped staging should abort at WiredBtn instead of expanding 500 rows (staged {staged_nodes} nodes)",
    );
    assert_eq!(
        staging.tree_mut().unwrap().len(),
        0,
        "aborted scoped staging must leave no dangling nodes in staging tree",
    );
    drop(staging);

    assert_eq!(tree.children(host), original);
    assert_eq!(tree.text_content(original[0]).unwrap().as_str(), "other");
    assert_eq!(mount.structure_generation(), generation);
    assert_eq!(mount.publication_owner(), owner);
    // Full reconciliation fallback must still mount all 500 rows cleanly.
    mount.flush(&mut tree, &mut store).unwrap();
    let rows = mount.named_node("rows").unwrap();
    assert_eq!(tree.children(rows).len(), 500);

    // When show_btn=false, the exact same branch has no wired nodes and stays isolated (zero false positives).
    assert!(store.set(paths[0], 1i64.into()));
    assert!(store.set(paths[1], false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(store.set(paths[0], 0i64.into()));
    assert!(!mount.structure_is_current(&mut tree, &store, &VirtualAdapters::default(), None));
    let frames = mount.scope_context_frames(&indices);
    let selection = super::super::ScopeSelection {
        indices: &indices,
        frames: &frames,
        entering: None,
    };
    let mut staging =
        super::super::scoped::Staging::borrow(mount.scratch.scoped_tree.as_ref().unwrap());
    let staged = staging.tree_mut().unwrap();
    super::super::MountCommitPipeline::stage_for_root(&tree, &store, mount.bundle.root, staged);
    let super::super::super::ScopedCandidate::Ready(candidate) = mount
        .bundle
        .program
        .mount_scoped_candidate(
            &mount.host.inputs.entry.name,
            staged,
            &mut store,
            options,
            (
                &mount,
                BundleReconcile {
                    prior_tree: Some(&tree),
                    scopes: Some(selection),
                    ..Default::default()
                },
            ),
        )
        .unwrap()
    else {
        panic!("clean branch with show_btn=false must stay isolated");
    };
    assert!(candidate.isolated_candidate());
    assert_eq!(candidate.bundle.nodes.len(), 3);
    assert_eq!(candidate.expanded_counts().0, 502);
}

#[test]
fn conditional_controller_with_required_parts_falls_back_without_partial_anatomy_error() {
    use crate::patch::TagSpec;
    use crate::schema::PartSpec;
    const CONTROLS: [TagSpec; 2] = [
        TagSpec::new("split_pane", &[])
            .with_wire_id(16)
            .with_parts(&[
                PartSpec::required("first"),
                PartSpec::required("second"),
                PartSpec::required("handle"),
            ]),
        TagSpec::new("field", &[])
            .with_wire_id(10)
            .with_parts(&[PartSpec::required("input")]),
    ];
    let cases = [
        (
            "split_pane",
            r#"@fret(1)
extern readonly show: Bool
export component Main() {
    col &host {
        if show {
            split_pane &divider {
                frame @wire(headless::SplitPane::First) { text("a") }
                frame @wire(headless::SplitPane::Handle) {}
                frame @wire(headless::SplitPane::Second) { text("b") }
            }
        }
    }
}"#,
            "divider",
        ),
        (
            "field",
            r#"@fret(1)
extern readonly show: Bool
component MyField() wraps headless::Field {
    col &wrap {
        col @wire(headless::Field::Input) { text("value") }
    }
}
export component Main() {
    col &host {
        if show { MyField() }
    }
}"#,
            "wrap",
        ),
    ];
    for (label, source, named) in cases {
        let bundle = FretBundle::compile_single_module(source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let show = store.path("show");
        assert!(store.set(show, false.into()));
        let extern_paths = [show];
        let options = BundleMountOptions::default()
            .with_tags(&CONTROLS)
            .with_extern_paths(&extern_paths);
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let has_live_handle = |mount: &super::super::super::MountedBundle| {
            mount.bundle.instances.iter().any(|instance| {
                instance
                    .named_handle(named)
                    .is_some_and(|id| mount.is_live_node(id))
            })
        };
        let host = mount.named_node("host").unwrap();
        assert_eq!(tree.children(host).len(), 0, "{label}");
        assert!(!has_live_handle(&mount), "{label}");
        for visible in [true, false, true] {
            assert!(store.set(show, visible.into()), "{label}");
            mount
                .flush(&mut tree, &mut store)
                .unwrap_or_else(|err| panic!("{label} visible={visible} failed: {err:?}"));
            let host = mount.named_node("host").unwrap();
            assert_eq!(
                tree.children(host).len(),
                usize::from(visible),
                "{label} visible={visible}",
            );
            assert_eq!(
                has_live_handle(&mount),
                visible,
                "{label} visible={visible}"
            );
        }
    }
}

#[test]
fn keyed_permutations_between_adjacent_anchors_keep_routes_and_local_state() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly show: Bool
extern readonly extra: Bool
component Counter() {
    state hits: Int = 0
    text(f"[{hits}]") { on click => set hits = hits + 1 }
}
export component Main() {
    col &root {
        text("<")
        if extra { text("a") }
        if show { Counter &counter() }
        for item in items key item { text(f"{item}") }
        if show { text("!") }
        if extra { text("b") }
        text(">")
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["items", "show", "extra"].map(|name| store.path(name));
    assert!(store.set(paths[0], int_items(&[1, 2, 3])));
    assert!(store.set(paths[1], false.into()));
    assert!(store.set(paths[2], false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with_max_mount_nodes(10),
        )
        .unwrap();
    let token = mount.publication_owner().unwrap();
    let parent = mount.named_node("root").unwrap();
    let initial = tree.children(parent).to_vec();
    let label = |tree: &UiTree| {
        tree.children(parent)
            .iter()
            .map(|&n| tree.text_content(n).unwrap().as_str())
            .collect::<String>()
    };
    assert!(store.set(paths[1], true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let counter = mount.named_node("counter").unwrap();
    assert_eq!(label(&tree), "<[0]123!>");
    assert!(tree.trigger(counter, &EventKind::Click, ChangeSource::Mouse));
    let _ = store.drain_actions(&mut tree);
    mount.flush(&mut tree, &mut store).unwrap();
    let route = store.bundle_route_generations(tree.id(), counter);
    let path = mount
        .scoped_state_path(Some(counter), "hits", None)
        .unwrap();
    assert_eq!(label(&tree), "<[1]123!>");
    assert!(store.set(paths[0], int_items(&[3, 1, 2])));
    let plan = mount
        .prepare_structure(&mut tree, &mut store, None, None, Default::default())
        .unwrap()
        .unwrap();
    assert!(matches!(plan.payload, ReloadPayload::KeyedLoops(_)));
    mount
        .publish_reconciliation(*plan, &mut tree, &mut store)
        .unwrap();
    assert!(store.set(paths[2], true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(label(&tree), "<a[1]312!b>");
    assert_eq!(
        &tree.children(parent)[3..6],
        &[initial[3], initial[1], initial[2]]
    );
    let before = tree.children(parent).to_vec();
    assert!(store.set(paths[0], int_items(&[3, 1, 2, 4])));
    assert!(mount.flush(&mut tree, &mut store).is_err());
    assert_eq!(tree.children(parent), before);
    assert_eq!(store.bundle_route_generations(tree.id(), counter), route);
    assert_eq!(
        mount.scoped_state_path(Some(counter), "hits", None),
        Some(path)
    );
    assert!(store.set(paths[0], int_items(&[3, 1, 2])));
    assert!(store.set(paths[1], false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(label(&tree), "<a312b>");
    assert!(store.get(path).is_none());
    assert!(store.set(paths[1], true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(label(&tree), "<a[0]312!b>");
    assert_eq!(mount.publication_owner(), Some(token));
}

#[test]
fn external_visual_reader_follows_the_unique_editor_across_splices() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly count: Int
extern readonly locked: Bool
extern readonly error: Bool
export component Main() {
    col {
        frame &mirror(opacity: 1.0) @visual_from(&group, .disabled, .readonly, .invalid) {
            when .readonly { opacity: 0.5 }
            when .invalid { opacity: 0.25 }
        }
        col &group {
            row {
                if count > 0 { text_input(value: "one", readonly: locked, aria_invalid: error) }
                if count > 1 { text_input(value: "two") }
            }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["count", "locked", "error"].map(|name| store.path(name));
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    assert!(store.set(paths[0], 0.into()));
    for &path in &paths[1..] {
        assert!(store.set(path, false.into()));
    }
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let mirror = mount.named_node("mirror").unwrap();
    for count in [1i64, 2, 1, 0] {
        assert!(store.set(paths[0], count.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        let source = &mount.bundle.nodes[mount.node_index(mirror).unwrap()].visual_sources[0];
        assert_eq!(source.editor.is_some(), count == 1);
        for (locked, error, opacity) in
            [(true, false, 0.5), (false, true, 0.25), (false, false, 1.)]
        {
            tree.clear_dirty();
            let _ = store.set(paths[1], locked.into());
            let _ = store.set(paths[2], error.into());
            mount.flush(&mut tree, &mut store).unwrap();
            let mut cold_tree = UiTree::new();
            let cold = bundle
                .mount("Main", &mut cold_tree, &mut store, options)
                .unwrap();
            assert_eq!(
                tree.style(mirror),
                cold_tree.style(cold.named_node("mirror").unwrap()),
                "{count} {locked} {error}"
            );
            assert_eq!(
                tree.style(mirror).unwrap().opacity,
                if count == 1 { opacity } else { 1. }
            );
        }
    }
}

#[test]
fn event_only_container_width_is_live_for_appended_and_conditional_nodes() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly shown: Bool
action measure(Number) = "measure"
component Item(value: Int) {
    row { on click => emit measure(container.w / 1px); text(f"{value}") }
}
export component Main() {
    col &host(w: 100vw, h: 80px) @container(axis: .inline) {
        col &list { for item in items key item { Item(value: item) } }
        if shown { frame { on click => emit measure(container.w / 1px) } }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["items", "shown"].map(|name| store.path(name));
    assert!(store.set(paths[0], int_items(&[1])));
    assert!(store.set(paths[1], false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with_actions(&["measure"]),
        )
        .unwrap();
    for (i, (path, value)) in [(paths[0], int_items(&[1, 2])), (paths[1], true.into())]
        .into_iter()
        .enumerate()
    {
        assert!(store.set(path, value));
        mount.flush(&mut tree, &mut store).unwrap();
        let host = mount.named_node("host").unwrap();
        let parent = if i == 0 {
            mount.named_node("list").unwrap()
        } else {
            host
        };
        assert_eq!(tree.children(parent).len(), 2);
        let target = tree.children(parent)[1];
        for width in [137., 291.] {
            tree.layout(LayoutPass::new(ViewportMetrics::new([width, 80.])));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.local_bounds(host).unwrap().width, width);
            assert!(tree.trigger(target, &EventKind::Click, ChangeSource::Mouse));
            let actions = store
                .publish_frame(&mut tree, [&mut mount])
                .unwrap()
                .into_actions()
                .collect::<Vec<_>>();
            assert!(
                matches!(actions.as_slice(), [UiAction::Trigger { payload: Some(UiValue::F64(w)), .. }] if *w == f64::from(width)),
                "{actions:?}"
            );
        }
    }
}

#[test]
fn scoped_reload_admits_self_contained_plain_controls_and_falls_back_for_cross_boundary_visual_from()
 {
    let plain_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly page: Int
extern readonly items: List<Int>
export component Main() {
    state clicks: Int = 0
    col &host {
        text &counter(f"{clicks}")
        if page == 0 {
            col {
                button &action(focusable: true) {
                    on click => set clicks = clicks + 1
                    text("inc")
                }
                col &rows {
                    for item in items key item {
                        row { text(f"{item}") }
                    }
                }
            }
        } else {
            text("other")
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["page", "items"].map(|name| store.path(name));
    let many: Vec<i64> = (0..120).collect();
    assert!(store.set(paths[0], 1i64.into()));
    assert!(store.set(paths[1], int_items(&many)));
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|o| o.capture_properties = true);
    let mut mount = plain_bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let counter = mount.named_node("counter").unwrap();
    let _ = mount.take_delta(&mut store);

    // Switching 1 -> 0 with self-contained plain controls + keyed display rows takes Scoped Reload.
    assert!(store.set(paths[0], 0i64.into()));
    let plan = mount
        .prepare_structure(&mut tree, &mut store, None, None, Default::default())
        .unwrap()
        .unwrap();
    assert!(plan.plan.scoped.is_some());
    mount
        .publish_reconciliation(*plan, &mut tree, &mut store)
        .unwrap();
    assert_eq!(mount.named_node("counter"), Some(counter));
    let action = mount.named_node("action").unwrap();
    let rows = mount.named_node("rows").unwrap();
    assert_eq!(tree.children(rows).len(), 120);
    // Newly spawned nodes must not bloat props_changed in the mount delta.
    let delta = mount.take_delta(&mut store);
    assert!(delta.spawned.len() > 240);
    assert!(delta.props_changed.is_empty(), "{:?}", delta.props_changed);
    // Event routing on the scoped control must work immediately.
    assert!(tree.trigger(action, &EventKind::Click, ChangeSource::Mouse));
    let _ = store.drain_actions(&mut tree);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(counter).unwrap().as_str(), "1");

    // Switching back 0 -> 1 also uses Scoped Reload and retires all 120 rows cleanly.
    assert!(store.set(paths[0], 1i64.into()));
    let plan = mount
        .prepare_structure(&mut tree, &mut store, None, None, Default::default())
        .unwrap()
        .unwrap();
    assert!(plan.plan.scoped.is_some());
    mount
        .publish_reconciliation(*plan, &mut tree, &mut store)
        .unwrap();
    assert_eq!(mount.named_node("counter"), Some(counter));
    let retire_delta = mount.take_delta(&mut store);
    assert!(retire_delta.removed.len() > 240);

    // Negative test: a branch with cross-boundary @visual_from(&outer, .hover) must fall back to Full Reload.
    let cross_visual = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly show: Bool
export component Main() {
    col {
        button &outer(focusable: true) { text("outer") }
        if show {
            frame &mirror(opacity: 1.0) @visual_from(&outer, .hover) {
                when .hover { opacity: 0.4 }
            }
        }
    }
}"#,
    )
    .unwrap();
    let (mut vtree, mut vstore) = (UiTree::new(), DataStore::new());
    let show = vstore.path("show");
    assert!(vstore.set(show, false.into()));
    let mut vmount = cross_visual
        .mount(
            "Main",
            &mut vtree,
            &mut vstore,
            BundleMountOptions::default().with_extern_paths(&[show]),
        )
        .unwrap();
    assert!(vstore.set(show, true.into()));
    let plan = vmount
        .prepare_structure(&mut vtree, &mut vstore, None, None, Default::default())
        .unwrap()
        .unwrap();
    assert!(
        plan.plan.scoped.is_none(),
        "cross-boundary @visual_from must fall back to Full Reload",
    );
    vmount
        .publish_reconciliation(*plan, &mut vtree, &mut vstore)
        .unwrap();
    let outer = vmount.named_node("outer").unwrap();
    let mirror = vmount.named_node("mirror").unwrap();
    vtree.set_pseudo_state(outer, fret_core::PseudoState::HOVERED, true);
    vmount.flush(&mut vtree, &mut vstore).unwrap();
    assert_eq!(vtree.style(mirror).unwrap().opacity, 0.4);
}

#[test]
fn full_reload_retires_nested_mounts_in_host_slots_while_retiring_owned_subtrees() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly page: Int
export component Main() {
    col {
        button &outer(focusable: true) { text("outer") }
        if page == 0 {
            col {
                frame(opacity: 1.0) @visual_from(&outer, .hover) {
                    when .hover { opacity: 0.5 }
                }
                host_slot(key: "nested")
            }
        } else {
            text("empty")
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let page = store.path("page");
    assert!(store.set(page, 0i64.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[page]),
        )
        .unwrap();
    let slot = mount.host_slots("nested")[0];
    let nested_root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    tree.append_child(slot, nested_root).unwrap();
    let nested_token = crate::store::MountToken(crate::store::next_id());
    store
        .register_mount(
            tree.id(),
            nested_token,
            &crate::MountId("nested-full-reload".into()),
        )
        .unwrap();
    store.set_mount_root(nested_token, nested_root);
    assert_eq!(
        store.mount_at_root(tree.id(), nested_root),
        Some(nested_token)
    );

    // Switch 0 -> 1 via Full Reload: owned proof must detect the foreign child and retire nested_token.
    assert!(store.set(page, 1i64.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.kind(nested_root).is_none());
    assert!(store.mount_at_root(tree.id(), nested_root).is_none());
    assert!(store.mount_changes(nested_token).is_none());

    // Switch 1 -> 0 -> 1 with NO foreign child: owned fast path retires cleanly.
    assert!(store.set(page, 0i64.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let second_slot = mount.host_slots("nested")[0];
    assert!(tree.kind(second_slot).is_some());
    assert!(store.set(page, 1i64.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.kind(second_slot).is_none());
}
