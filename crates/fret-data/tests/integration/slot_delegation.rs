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
