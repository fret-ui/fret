use fret_core::{
    NodeId, UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore,
    runtime::{BundleMountOptions, FretBundle},
};

fn text_under(tree: &UiTree, root: NodeId) -> Vec<String> {
    let mut text = Vec::new();
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        if let Some(content) = tree.text_content(node) {
            text.push(content.as_str().to_owned());
        }
        nodes.extend(tree.children(node).iter().rev().copied());
    }
    text
}

#[test]
fn slot_delegation_mounts_inner_fallback_outer_fill_and_custom_override() {
    let source = r#"@fret(1)
component Leaf() {
    frame { slot loading(anchor: true) { text("inner fallback") } }
}
component Wrapper() { Leaf() { export slot loading } }
component Outer() { Wrapper() { fill loading => slot outer_loading } }
component Override() { Wrapper() { fill loading => slot outer_loading { text("custom fallback") } } }
export component Main() {
    col {
        row &omitted { Outer() }
        row &supplied { Outer() { fill outer_loading { text("outer fill") } } }
        row &custom { Override() }
        row &custom_supplied { Override() { fill outer_loading { text("outer override") } } }
    }
}
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    for (name, expected) in [
        ("omitted", "inner fallback"),
        ("supplied", "outer fill"),
        ("custom", "custom fallback"),
        ("custom_supplied", "outer override"),
    ] {
        assert_eq!(
            text_under(&tree, mount.named_node(name).unwrap()),
            [expected]
        );
    }
}

#[test]
fn slot_delegation_distinguishes_anonymous_omission_from_empty_fill() {
    let source = r#"@fret(1)
component Leaf() { col { slot { text("inner fallback") } } }
component Wrapper() { Leaf() { fill => slot } }
component EmptyOverride() { Leaf() { fill => slot {} } }
export component Main() {
    col {
        row &omitted { Wrapper() }
        row &head_only { Wrapper() { let unused = 1 } }
        row &empty_exports {
            Wrapper() {
                export part {}
                export on {}
            }
        }
        row &supplied { Wrapper() { text("outer fill") } }
        row &empty { Wrapper() {} }
        row &custom_empty { EmptyOverride() }
    }
}
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    for (name, expected) in [
        ("omitted", &["inner fallback"][..]),
        ("head_only", &["inner fallback"]),
        ("empty_exports", &["inner fallback"]),
        ("supplied", &["outer fill"]),
        ("empty", &[]),
        ("custom_empty", &[]),
    ] {
        assert_eq!(
            text_under(&tree, mount.named_node(name).unwrap()),
            expected,
            "{name}"
        );
    }
}

#[test]
fn slot_delegation_projects_typed_payload_per_iteration_through_two_wrappers() {
    let source = r#"@fret(1)
component Leaf(items: List<Int>) {
    col {
        for item in items key item {
            frame { slot row(anchor: true, label: "Row", count: item) { text(f"fallback {item}") } }
        }
    }
}

component Wrapper() { Leaf(items: [3, 7]) { fill row => slot rows } }
component Outer() { Wrapper() { export slot rows } }
export component Main() {
    col {
        row &omitted { Outer() }
        row &supplied {
            Outer() { fill rows(count: number, label: title) { text(f"{title} {number}") } }
        }
    }
}
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(
        text_under(&tree, mount.named_node("omitted").unwrap()),
        ["fallback 3", "fallback 7"],
    );
    assert_eq!(
        text_under(&tree, mount.named_node("supplied").unwrap()),
        ["Row 3", "Row 7"],
    );
}

#[test]
fn named_fill_to_bare_slot_preserves_inner_fallback_and_mounts_outer_default_children() {
    let source = r#"@fret(1)
component Leaf() {
    row { slot accessories { text("inner fallback") } }
}
component Entry() { Leaf() { fill accessories => slot } }
export component Main() {
    col {
        row &omitted { Entry() }
        row &supplied { Entry() { text("outer default child") } }
        row &empty { Entry() {} }
    }
}
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(
        text_under(&tree, mount.named_node("omitted").unwrap()),
        ["inner fallback"]
    );
    assert_eq!(
        text_under(&tree, mount.named_node("supplied").unwrap()),
        ["outer default child"]
    );
    assert_eq!(
        text_under(&tree, mount.named_node("empty").unwrap()),
        Vec::<String>::new()
    );
}

#[test]
fn slot_delegation_preserves_the_physical_split_scope() {
    let source = r#"@fret(1)
component Leaf() {
    row(w: .fill, h: 50px) {
        slot leading(anchor: true) { frame(w: .split_lead, h: 20px) }
        frame(w: 1fr, h: 20px)
    }
}
component Wrapper() { Leaf() { fill leading => slot lead } }
export component Main() {
    col &scope(w: 200px, h: 100px, split_scope: { ratio: ratio(0.5), min_split: 30px, max_split: 80px }) {
        Wrapper()
        Wrapper() { fill lead { frame &supplied(w: .split_lead, h: 20px) } }
    }
}
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
    let scope = mount.named_node("scope").unwrap();
    let omitted = tree.children(tree.children(scope)[0])[0];
    let supplied = mount.named_node("supplied").unwrap();
    assert_eq!(tree.bounds(omitted).unwrap().width, 80.0, "inner fallback");
    assert_eq!(tree.bounds(supplied).unwrap().width, 80.0, "outer fill");
}

#[test]
fn guarded_fill_switches_only_the_slot_and_rechecks_after_reload() {
    let source = r#"@fret(1)
extern enabled: Bool = "enabled"
component Leaf() {
    col {
        text(has_slot(header) ? "yes" : "no")
        slot header { text("default") }
    }
}
component Wrapper(show: Bool) { Leaf() { fill header when show => slot title } }
export component Main() {
    col { row &stable; row &host { Wrapper(show: enabled) { fill title when enabled { text("replacement") } } } }
}
"#;
    let mut store = DataStore::new();
    let flag = store.path("enabled");
    let _ = store.set(flag, false.into());
    let mut tree = UiTree::new();
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let paths = [flag];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let stable = mount.named_node("stable").unwrap();
    for value in [false, true, false, true] {
        let _ = store.set(flag, value.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.named_node("stable"), Some(stable));
        assert_eq!(
            text_under(&tree, mount.named_node("host").unwrap()),
            if value {
                ["yes", "replacement"]
            } else {
                ["no", "default"]
            }
        );
    }
    mount
        .reload(
            &FretBundle::compile_single_module(&source.replace("replacement", "changed")).unwrap(),
            "Main",
            &mut tree,
            &mut store,
            options,
        )
        .unwrap();
    assert_eq!(
        text_under(&tree, mount.named_node("host").unwrap()),
        ["yes", "changed"]
    );
}

#[test]
fn guarded_wired_relay_preserves_the_active_role_and_fallback_order() {
    let source = r#"@fret(1)
extern enabled: Bool = "enabled"
extern supplied: Bool = "supplied"
component Area() wraps headless::ScrollArea {
    col {
        text(has_slot(viewport) ? "yes" : "no")
        slot viewport(handle: &view, part: viewport, wire: headless::ScrollArea::Viewport) { col { text("default") } }
    }
}
component Wrapper(show: Bool) { Area() { fill viewport when show => slot contents { row { text("inline") } } } }
export component Main() {
    col { row &stable; row &host { Wrapper(show: enabled) { fill contents when supplied { row @wire(headless::ScrollArea::Viewport) { text("user") } } } } }
}
"#;
    let mut store = DataStore::new();
    let paths = [store.path("enabled"), store.path("supplied")];
    for key in paths {
        let _ = store.set(key, false.into());
    }
    let mut tree = UiTree::new();
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let stable = mount.named_node("stable");
    let mut role = None;
    for (enabled, supplied, label) in [
        (false, false, "default"),
        (true, false, "inline"),
        (true, true, "user"),
        (false, true, "default"),
        (true, true, "user"),
    ] {
        let _ = store.set(paths[0], enabled.into());
        let _ = store.set(paths[1], supplied.into());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.named_node("stable"), stable);
        assert_eq!(
            text_under(&tree, mount.named_node("host").unwrap()),
            [if enabled { "yes" } else { "no" }, label]
        );
        let roles = mount
            .live_nodes()
            .filter_map(|node| mount.wire_endpoint(node))
            .collect::<Vec<_>>();
        assert_eq!(roles.len(), 1);
        assert_eq!(role.get_or_insert(roles[0]), &roles[0]);
    }
    let updated = FretBundle::compile_single_module(&source.replace("user", "updated")).unwrap();
    mount
        .reload(&updated, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(
        text_under(&tree, mount.named_node("host").unwrap()),
        ["yes", "updated"]
    );
    assert_eq!(
        mount
            .live_nodes()
            .find_map(|node| mount.wire_endpoint(node)),
        role
    );
}

#[test]
fn guarded_empty_fill_suppresses_the_default_without_claiming_content() {
    let source = r#"@fret(1)
component Leaf() { row { text(has_slot(label) ? "yes" : "no"); slot label { text("fallback") } } }
export component Main() {
    col { row &off { Leaf() { fill label when false {} } }; row &active { Leaf() { fill label when true {} } } }
}
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(
        text_under(&tree, mount.named_node("off").unwrap()),
        ["no", "fallback"]
    );
    assert_eq!(
        text_under(&tree, mount.named_node("active").unwrap()),
        ["no"]
    );
}

#[test]
fn guarded_payload_rebinding_uses_the_nearest_supplied_body() {
    let source = r#"@fret(1)
component Leaf() { row { slot value(count: 4) { text("default") } } }
component Wrapper(show: Bool) { Leaf() { fill value(count: n) when show => slot title(amount: n) { text(f"inline {n}") } } }
export component Main() {
    col {
        Wrapper(show: false) { fill title(amount: v) when true { text(f"ignored {v}") } }
        Wrapper(show: true) { fill title(amount: v) when false { text(f"ignored {v}") } }
        Wrapper(show: true) { fill title(amount: v) when true { text(f"user {v}") } }
    }
}
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(
        text_under(&tree, mount.root()),
        ["default", "inline 4", "user 4"]
    );
}

#[test]
fn inherited_payload_survives_explicit_local_binders() {
    let source = r#"@fret(1)
component Leaf() { row { slot value(count: 4) } }
component Wrapper() { Leaf() { fill value(count: n) => slot title { text(f"inline {n}") } } }
export component Main() { col { Wrapper(); Wrapper() { fill title(count: v) { text(f"user {v}") } } } }
"#;
    let mut tree = UiTree::new();
    let mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    assert_eq!(text_under(&tree, mount.root()), ["inline 4", "user 4"]);
}

#[test]
fn forwarding_wire_applies_to_inline_and_caller_roots() {
    let source = r#"@fret(1)
component Area() wraps headless::ScrollArea { col { slot viewport } }
component Wrapper() { Area() { fill viewport => slot contents(wire: headless::ScrollArea::Viewport) { row(key: "inline") } } }
export component Main() { col { Wrapper(); Wrapper() { fill contents { row(key:"caller") @wire(headless::ScrollArea::Viewport) } } } }
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut tree = UiTree::new();
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut DataStore::new(),
            BundleMountOptions::default(),
        )
        .unwrap();
    for key in ["inline", "caller"] {
        let node = tree.find_by_key(mount.root(), key).unwrap();
        assert!(mount.wire_attachment(node).is_some());
    }
    for bad in [
        source.replace(
            "wire: headless::ScrollArea::Viewport",
            "wire: studio_ctl::Unknown::Viewport",
        ),
        source.replace(
            "wire: headless::ScrollArea::Viewport",
            "wire: headless::ToggleGroup::Item",
        ),
        source.replace("row(key: \"inline\")", "row; row"),
    ] {
        assert!(FretBundle::compile_single_module(&bad).is_err(), "{bad}");
    }
}

#[test]
fn visual_part_named_wire_is_not_a_controller_attachment() {
    let image = FretBundle::compile_single_module(
        "@fret(1)\nexport component Main() { col { slot body(part: wire) { row } } }",
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mount = image
        .mount("Main", &mut tree, &mut DataStore::new(), Default::default())
        .unwrap();
    assert!(
        mount
            .live_nodes()
            .any(|node| mount.part(node) == Some("wire"))
    );
}

#[test]
fn scoped_rebuild_preserves_inactive_fill_context() {
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern enabled: Bool = "enabled"
extern alternate: Bool = "alternate"
component Leaf() {
    col {
        if alternate { text(has_slot(body) ? "yes" : "no") } else { text("other") }
        slot body { text("fallback") }
    }
}
export component Main() { Leaf() { fill body when enabled { text("filled") } } }"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let paths = [store.path("enabled"), store.path("alternate")];
    for path in paths {
        let _ = store.set(path, false.into());
    }
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = image.mount("Main", &mut tree, &mut store, options).unwrap();
    for (enabled, alternate) in [
        (false, true),
        (true, true),
        (true, false),
        (false, false),
        (false, true),
    ] {
        let _ = store.set(paths[0], enabled.into());
        let _ = store.set(paths[1], alternate.into());
        mount.flush(&mut tree, &mut store).unwrap();
        let mut fresh = UiTree::new();
        let mut inputs = DataStore::new();
        let fresh_paths = [inputs.path("enabled"), inputs.path("alternate")];
        let _ = inputs.set(fresh_paths[0], enabled.into());
        let _ = inputs.set(fresh_paths[1], alternate.into());
        let reference = image
            .mount(
                "Main",
                &mut fresh,
                &mut inputs,
                BundleMountOptions::default().with_extern_paths(&fresh_paths),
            )
            .unwrap();
        assert_eq!(
            text_under(&tree, mount.root()),
            text_under(&fresh, reference.root())
        );
        if alternate && !enabled {
            assert_eq!(text_under(&tree, mount.root()), ["no", "fallback"]);
        }
    }
}
