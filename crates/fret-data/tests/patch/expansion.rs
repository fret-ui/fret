use std::sync::Arc;

use fret_core::{ActionId, ChangeSource, DirtyFlags, InputEvent, NodeKind, UiTree, layout::Length};
use fret_data::{
    DataStore, UiValue,
    blueprint::{BlueprintNode, SourceSpan, parse_blueprint},
    expr::CompiledExpr,
    patch::{mount_blueprint, patch_blueprint},
    store::FlushStats,
};

use super::helpers::row;

#[test]
fn template_argument_updates_only_through_its_leaf_binding() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let count = store.key::<i32>("count");
    let _ = store.set_typed(count, 1);
    let source = r#"@fret(1)
extern readonly count: Int
component Card(caption: Int) { text(f"{caption * 3}") }
export component Main() { Card(caption: count + 2) }
"#;
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let label = tree.children(mount.root())[0];
    assert_eq!(tree.text_content(label).unwrap().as_str(), "9");
    // Reconciliation would replace the runtime action with the template's empty action list.
    tree.set_click_action(label, Some(ActionId(42)));
    let probe = store.path("before-update");
    let _ = store.set_typed(count, 5);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(label).unwrap().as_str(), "21");
    assert_eq!(store.path("after-update").0, probe.0 + 1);
    assert!(tree.trigger(
        label,
        &fret_core::EventKind::Click,
        ChangeSource::Programmatic
    ));
}

#[test]
fn templates_resolve_free_names_in_their_own_scope_and_slots_keep_the_caller() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let _ = store.set(rows, UiValue::List([row(1, "caller")].into()));
    let source = r#"@fret(1)
struct Row { id: Int; label: String }
extern readonly rows: List<Row>
state row_label: String = "free"
component Leaf(label: String) { text(row_label); text(label); slot }
component Wrapper(record: Row) { Leaf(label: record.label) { slot } }
export component Main() {
    for item in rows key item.id { Wrapper(record: item) { text(item.label) } }
}
"#;
    let mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let nodes = tree.children(mounted.root());
    assert_eq!(nodes.len(), 3);
    for (&node, expected) in nodes.iter().zip(["free", "caller", "caller"]) {
        assert_eq!(tree.text_content(node).unwrap().as_str(), expected);
    }
}

#[test]
fn row_constants_do_not_register_dead_bindings() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let probe = store.path("probe");
    let _ = store.set(rows, UiValue::List([row(3, "label")].into()));
    let _ = store.set(probe, UiValue::Str("returned".into()));
    let source = r#"@fret(1)
struct Row { id: Int; label: String }
extern readonly rows: List<Row>
component Card(index: Int, label: String) { text_input(value: f"{index * 2}: {label}") }
export component Main() {
    for item in rows key item.id { Card(index: item.id, label: item.label) }
}
"#;
    let mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let id = tree.children(mounted.root())[0];
    assert_eq!(tree.kind(id), Some(&NodeKind::Text("6: label".into())));
    tree.set_text_editing(id, true);
    tree.node_mut(id)
        .and_then(|mut node| node.set_text("draft"))
        .unwrap();
    tree.set_text_editing(id, false);
    store.flush(&mut tree);
    assert_eq!(tree.kind(id), Some(&NodeKind::Text("draft".into())));
    // Sanity-check the same edit-completion path with a real binding.
    store.replace_bindings(
        &tree,
        id,
        [("value".into(), Arc::new(CompiledExpr::Direct(probe)), None)],
    );
    store.flush(&mut tree);
    assert_eq!(tree.kind(id), Some(&NodeKind::Text("returned".into())));
}

#[test]
fn distinct_branches_have_distinct_identities_and_use_literals_follow_the_destination_type() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let show = store.key::<bool>("show");
    let _ = store.set_typed(show, true);
    let source = r#"@fret(1)
extern readonly show: Bool
component Card(width: Size, label: String) { text &label(label, w: width) }
export component Main() {
    if show { Card &wide(width: 50%, label: "50%") }
    else { Card &narrow(width: 25%, label: "25%") }
}
"#;
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let label = tree.children(mount.root())[0];
    assert_eq!(
        tree.style(label).unwrap().w,
        Some(fret_core::layout::AxisSizing::Percent(50.0))
    );
    assert_eq!(tree.text_content(label).unwrap().as_str(), "50%");
    let _ = store.set_typed(show, false);
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.kind(label).is_none());
    let narrow = mount.named_node("narrow").unwrap();
    assert_ne!(label, narrow);
    let label = narrow;
    assert_eq!(
        tree.style(label).unwrap().w,
        Some(fret_core::layout::AxisSizing::Percent(25.0))
    );
    assert_eq!(tree.text_content(label).unwrap().as_str(), "25%");
}

#[test]
fn sibling_flow_ids_are_unique_even_in_inactive_branches_and_distinct_templates() {
    for body in [
        "if false { text &duplicate(\"a\") }; if true { text &duplicate(\"b\") }",
        "A &duplicate; B &duplicate;",
        r#"if false { text &duplicate("a") }; B &duplicate()"#,
    ] {
        let source = format!(
            r#"
@fret(1)

component A() {{ text("a") }}
component B() {{ text("b") }}
export component Main() {{
    {body}
}}
"#
        );
        let error = parse_blueprint(&source).unwrap_err();
        assert!(
            error.message.starts_with("E202: duplicate sibling handle"),
            "{error}"
        );
    }
}

#[test]
fn selection_binding_refreshes_two_of_ten_thousand_rows() {
    let source = r#"@fret(1)
extern readonly rows: List<Int>
extern readonly selected: Int
tokens Palette { dim: Ratio = 0.25 }
state bright: Ratio = 1.0
export component Main() {
    for item in rows key item { frame(opacity: selected == item ? bright : $Palette.dim) }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let selected = store.path("selected");
    let _ = store.set(rows, UiValue::List((0..10_000).map(UiValue::I64).collect()));
    let _ = store.set(selected, UiValue::I64(11));
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let children = tree.children(mount.root());
    let (previous, next) = (children[11], children[9_999]);
    assert_eq!(tree.style(previous).unwrap().opacity, 1.0);
    tree.clear_dirty();
    let _ = store.set(selected, UiValue::I64(91));
    let _ = store.set(selected, UiValue::I64(9_999));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.dirty_nodes(), &[previous, next]);
    assert_eq!(tree.dirty_flags(next), DirtyFlags::PAINT);
    assert_eq!(tree.style(previous).unwrap().opacity, 0.25);
    assert_eq!(tree.style(next).unwrap().opacity, 1.0);
    tree.clear_dirty();
    let _ = store.set(selected, UiValue::I64(11));
    let _ = store.set(selected, UiValue::I64(9_999));
    assert_eq!(
        mount.flush(&mut tree, &mut store).unwrap(),
        FlushStats::default()
    );
    assert!(tree.dirty_nodes().is_empty());
}

#[test]
fn rotating_row_keys_do_not_intern_paths_and_loop_variables_cannot_write() {
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let rows = store.path("rows");
    let source = r#"@fret(1)
struct Detail { label: String }
struct Row { id: Int; label: String; details: Detail }
extern readonly rows: List<Row>
component Card(record: Row) { text(record.details.label) }
export component Main() {
    for item in rows key item.id { text(item.label); Card(record: item) }
}
"#;
    let mut mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let probe = store.path("before-rows");
    for id in 0..64 {
        let UiValue::Object(mut fields) = row(id, "current") else {
            unreachable!()
        };
        let details = UiValue::Object(Arc::new([("label".into(), "nested".into())].into()));
        Arc::make_mut(&mut fields).insert("details".into(), details);
        let _ = store.set(rows, UiValue::List([UiValue::Object(fields)].into()));
        mounted.flush(&mut tree, &mut store).unwrap();
        let nodes = tree.children(mounted.root());
        assert_eq!(tree.text_content(nodes[0]).unwrap().as_str(), "current");
        assert_eq!(tree.text_content(nodes[1]).unwrap().as_str(), "nested");
    }
    assert!(store.path("after-rows").0 - probe.0 <= 5);

    let invalid = r#"@fret(1)
struct Row { id: Int; label: String }
extern rows: List<Row>
export component Main() {
    for item in rows key item.id { text_input(value <=> item.label) }
}
"#;
    let error = parse_blueprint(invalid).unwrap_err();
    assert!(error.message.starts_with("E407:"), "{error}");
}

#[test]
fn position_indexes_expressions_and_state_initializers_read_settled_computed_values() {
    fn erase_locations(nodes: &mut [BlueprintNode]) {
        for node in nodes {
            node.span = SourceSpan::default();
            for entry in Arc::make_mut(&mut node.entries) {
                entry.span = SourceSpan::default();
            }
            erase_locations(&mut node.children);
        }
    }

    let source = parse_blueprint(
        r#"@fret(1)
state base: Int = 9
computed computed_width: Length = base * 5px
state first: Length = computed_width
export component Main() { frame(w: first, h: computed_width + 10px) }
"#,
    )
    .unwrap();
    let mut modified = source.clone();
    erase_locations(&mut modified.declarations);
    assert!(modified.compile(&[]).is_err());
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let style = tree.style(tree.children(mounted.root())[0]).unwrap();
    assert_eq!(
        (style.w, style.h),
        (
            Some(fret_core::layout::AxisSizing::Fixed(Length::Px(45.0))),
            Some(fret_core::layout::AxisSizing::Fixed(Length::Px(55.0)))
        )
    );
}

#[test]
fn keyed_for_rows_keep_their_editor_when_reordered() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let _ = store.set(rows, UiValue::List([row(1, "a"), row(2, "b")].into()));
    let source = r#"@fret(1)
struct Row { id: Int; label: String }
extern readonly rows: List<Row>
extern readonly other: List<Row>
export component Main() {
    for item in rows key item.id { text_input &editor(value: item.label) }
}
"#;
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(source).unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let original = tree.children(mount.root())[0];
    tree.set_focus(Some(original));
    let _ = tree.dispatch(
        mount.root(),
        InputEvent::ImePreedit {
            text: "中文".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    let _ = store.set(rows, UiValue::List([row(2, "b"), row(1, "a")].into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(mount.root())[1], original);
    assert_eq!(tree.focused(), Some(original));
    assert_eq!(
        tree.marked_range_utf16(original),
        Some(fret_core::Utf16Range::new(1, 3))
    );

    let other = store.path("other");
    let _ = store.set(other, UiValue::List([row(1, "different list")].into()));
    let inserted = source.replace(
        "export component Main() {",
        r#"export component Main() {
        for item in other key item.id { text_input &other_editor(value: item.label) }
    "#,
    );
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&inserted).unwrap(),
    )
    .unwrap();
    let children = tree.children(mount.root());
    assert_eq!(children[2], original);
    assert_ne!(children[0], original);
    assert_eq!(tree.focused(), Some(original));
    assert_eq!(
        tree.marked_range_utf16(original),
        Some(fret_core::Utf16Range::new(1, 3))
    );
}

#[test]
fn local_if_toggles_and_computed_lifetimes_allocate_independently_of_other_paths() {
    let measure = |unrelated: usize| {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let visible = store.key::<bool>("visible");
        let _ = store.set_typed(visible, true);
        for i in 0..unrelated {
            let path = store.path(&format!("unrelated.longer-than-inline.path.{i}"));
            let _ = store.set(path, UiValue::I64(i as i64));
        }
        let document = || {
            parse_blueprint(
                r#"@fret(1)
extern readonly visible: Bool
computed enabled: Bool = visible
export component Main() { if enabled { frame &target } }
"#,
            )
            .unwrap()
        };
        let mount_bytes = allocation_counter::measure(|| {
            let mut mount =
                mount_blueprint(&mut tree, &mut store, document(), "Main", None).unwrap();
            assert_eq!(tree.children(mount.root()).len(), 1);
            mount.unmount(&mut tree, &mut store);
        })
        .bytes_total;
        let mut mount = mount_blueprint(&mut tree, &mut store, document(), "Main", None).unwrap();
        assert_eq!(tree.children(mount.root()).len(), 1);
        let toggle_bytes = allocation_counter::measure(|| {
            assert!(store.set_typed(visible, false));
            mount.flush(&mut tree, &mut store).unwrap();
        })
        .bytes_total;
        assert!(mount.named_node("target").is_none());
        assert!(tree.children(mount.root()).is_empty());
        (toggle_bytes, mount_bytes)
    };
    let (toggle, mount) = measure(0);
    let (large_toggle, large_mount) = measure(20_000);
    eprintln!(
        "if toggle: {toggle} -> {large_toggle} bytes; computed mount/unmount: {mount} -> {large_mount} bytes"
    );
    assert!(
        large_toggle <= 2 * toggle,
        "if toggle: {toggle} -> {large_toggle}"
    );
    assert!(
        large_mount <= 2 * mount,
        "computed mount/unmount: {mount} -> {large_mount}"
    );
}
