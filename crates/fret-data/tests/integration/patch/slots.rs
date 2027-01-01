use fret_core::{InputEvent, NodeKind, UiTree};
use fret_data::{
    DataStore, UiValue,
    blueprint::{parse_blueprint, parse_blueprint_with_tags},
    patch::{CustomTagSpec, MountOwnership, mount_blueprint, patch_blueprint},
};

use super::helpers::{row, track_changes};

#[test]
fn material_parameter_layouts_and_render_slots_share_one_compiled_bundle() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let bundle = fret_data::runtime::FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() {
    frame @material("mesh_one", params: { vertices: 48 })
    frame @material("mesh_two", params: { vertices: 24 })
    render_slot &primitive(id: 1)
    render_slot &mesh(id: 2)
}
"#,
    )
    .unwrap();
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    assert_eq!(mount.material_layouts().len(), 2);
    for name in ["mesh_one", "mesh_two"] {
        assert!(mount.material_layouts().iter().any(|layout| {
            layout.material_name_hash == fret_loader::blake3_64(name.as_bytes())
                && layout.byte_size == 16
        }));
    }
    for (handle, id) in [("primitive", 1), ("mesh", 2)] {
        assert_eq!(
            tree.kind(mount.named_node(handle).unwrap()),
            Some(&NodeKind::RenderSlot { id })
        );
    }
}

#[test]
fn a_late_render_slot_uses_the_latest_binding() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let material = store.key::<i64>("mesh");
    let count = store.key::<i64>("count");
    let _ = store.set_typed(count, 12);
    let source = parse_blueprint(
        r#"@fret(1)
extern readonly mesh: Int?
extern readonly count: Int
export component Main() {
    if let material = mesh {
        render_slot &literal(id: material)
        render_slot &reactive(id: count)
    }
}
"#,
    )
    .unwrap();
    let mut mount = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    assert!(tree.children(mount.root()).is_empty());

    assert!(store.set_typed(count, 30));
    store.flush(&mut tree);
    assert!(store.set_typed(material, 3));
    mount.flush(&mut tree, &mut store).unwrap();
    let [literal, reactive]: [_; 2] = tree.children(mount.root()).try_into().unwrap();
    assert_eq!(tree.kind(literal), Some(&NodeKind::RenderSlot { id: 3 }));
    assert_eq!(tree.kind(reactive), Some(&NodeKind::RenderSlot { id: 30 }));
}

#[test]
fn keyed_flow_and_slot_projection_preserve_identity_after_reorder() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let flag = store.key::<bool>("visible");
    let _ = store.set(rows, UiValue::List([row(1, "a"), row(2, "b")].into()));
    let _ = store.set_typed(flag, true);
    let source = r#"@fret(1)
struct Row { id: Int; label: String }
extern readonly rows: List<Row>
extern readonly visible: Bool
component Card(label: String) { col { slot title } }
export component Main() {
    if visible {
        for item in rows key item.id {
            Card(label: "shadow") { fill title { text_input &title(value: item.label) } }
        }
    }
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
    let [a, b] = tree.children(mount.root()).try_into().unwrap();
    let [a_label, b_label] = [a, b].map(|parent| tree.children(parent)[0]);
    tree.set_focus(Some(b_label));
    let _ = store.set(rows, UiValue::List([row(2, "changed"), row(1, "a")].into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(mount.root()), &[b, a]);
    assert_eq!(tree.children(a), &[a_label]);
    assert_eq!(tree.children(b), &[b_label]);
    assert_eq!(tree.focused(), Some(b_label));
    assert_eq!(tree.text_content(b_label).unwrap().as_str(), "changed");
    let _ = store.set_typed(flag, false);
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.children(mount.root()).is_empty());
    assert!([a, b].into_iter().all(|id| tree.kind(id).is_none()));
    assert_eq!(tree.focused(), None);
}

#[test]
fn changing_a_keyed_slots_name_replaces_its_projected_identity() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = |name| {
        parse_blueprint(&format!(
            r#"
@fret(1)

component Card() {{ slot {name} }}
export component Main() {{ Card &card() {{ fill {name} {{ text_input &label(value: "{name}") }} }} }}
    "#
        ))
        .unwrap()
    };
    let mut mounted =
        mount_blueprint(&mut tree, &mut store, source("title"), "Main", None).unwrap();
    let label = tree.children(mounted.root())[0];
    tree.set_focus(Some(label));
    let _ = tree.dispatch(
        mounted.root(),
        InputEvent::TextCommit(" draft".into()),
        Default::default(),
    );
    assert_eq!(
        tree.kind(label),
        Some(&NodeKind::Text("title draft".into()))
    );
    patch_blueprint(&mut tree, &mut store, &mut mounted, source("body")).unwrap();
    assert!(tree.kind(label).is_none());
    let replacement = tree.children(mounted.root())[0];
    assert_eq!(tree.kind(replacement), Some(&NodeKind::Text("body".into())));
}

#[test]
fn positional_slots_preserve_explicit_editor_ids_on_reload() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = || {
        parse_blueprint(
            r#"
        @fret(1)

        component Card() { slot }
export component Main() { Card &card() { text_input &field(value: "original") } }
    "#,
        )
        .unwrap()
    };
    let mut mounted = source()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", track_changes())
        .unwrap();
    let field = tree.children(mounted.root())[0];
    mounted.take_delta(&mut store);
    tree.set_focus(Some(field));
    let _ = tree.dispatch(
        mounted.root(),
        InputEvent::TextCommit(" draft".into()),
        Default::default(),
    );
    assert_eq!(
        tree.kind(field),
        Some(&NodeKind::Text("original draft".into()))
    );
    patch_blueprint(&mut tree, &mut store, &mut mounted, source()).unwrap();
    assert_eq!(tree.children(mounted.root()), &[field]);
    assert!(mounted.take_delta(&mut store).sessions_reset.is_empty());
    assert_eq!(tree.focused(), Some(field));
    assert!(tree.is_text_editing(field));
    assert_eq!(
        tree.kind(field),
        Some(&NodeKind::Text("original draft".into()))
    );
}

#[test]
fn projected_slots_resolve_accessibility_links_in_the_caller() {
    let source = parse_blueprint(
        r##"@fret(1)
component Frame() {
    col { text &label("Local"); slot }
}
export component Main() {
    text &label("Caller")
    Frame() { button(labelled_by: &label) { text("Action") } }
}
"##,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = mount_blueprint(&mut tree, &mut store, source, "Main", None).unwrap();
    let [label, frame] = tree.children(mounted.root()).try_into().unwrap();
    let [local, action] = tree.children(frame).try_into().unwrap();
    let semantics = tree.semantic_node(action).unwrap();
    assert_eq!(semantics.labelled_by, Some(label));
    assert_ne!(semantics.labelled_by, Some(local));
}

#[test]
fn host_containers_keep_rust_children_in_place_through_patch_and_flow() {
    use fret_core::NodeStyle;

    let tags = [CustomTagSpec::new("curve_editor", &[])];
    let template = |children| {
        parse_blueprint_with_tags(
            &format!(
                r#"@fret(1)
struct Row {{ id: Int; label: String }}
extern readonly show: Bool
extern readonly rows: List<Row>
export component Main() {{
    col &panel {{
        {children}
        if show {{ frame &conditional }}
        for item in rows key item.id {{ frame &row_node }}
        frame &ordinary
    }}
}}"#
            ),
            &tags,
        )
        .unwrap()
    };
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let show = store.key::<bool>("show");
    let rows = store.path("rows");
    let _ = store.set_typed(show, false);
    let _ = store.set(rows, UiValue::List([row(1, "one"), row(2, "two")].into()));
    let mut mounted = template(
        r#"
host_slot &tools(key: "viewport_tools") { text &before("before"); text &after("after") }
curve_editor &curve
"#,
    )
    .compile(&tags)
    .unwrap()
    .mount(&mut tree, &mut store, "Main", track_changes())
    .unwrap();
    let slot = mounted.host_slot("viewport_tools").unwrap();
    let panel = tree.children(mounted.root())[0];
    let curve = tree.children(panel)[1];
    let ordinary = *tree.children(panel).last().unwrap();
    for id in [slot, curve] {
        assert!(mounted.is_host_container(id));
    }
    assert!(!mounted.is_host_container(ordinary));
    let [before, after]: [_; 2] = tree.children(slot).try_into().unwrap();
    let [a, b, point, stray] = [(); 4].map(|_| tree.spawn(NodeKind::Box, NodeStyle::default()));
    tree.append_child(slot, a).unwrap();
    tree.append_child(slot, b).unwrap();
    tree.reorder_children(slot, &[before, a, after, b]).unwrap();
    tree.append_child(curve, point).unwrap();
    assert!(mounted.check_ownership(&tree).next().is_none());
    tree.append_child(ordinary, stray).unwrap();
    mounted.take_delta(&mut store);
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        template(
            r#"
curve_editor &curve
host_slot &tools(key: "viewport_tools") { text &after("after"); text &before("before") }
"#,
        ),
    )
    .unwrap();
    assert_eq!(tree.children(panel)[..2], [curve, slot]);
    for (visible, items) in [
        (true, vec![row(2, "two"), row(3, "three")]),
        (false, vec![]),
    ] {
        let _ = store.set_typed(show, visible);
        let _ = store.set(rows, UiValue::List(items.into()));
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(slot), [after, a, before, b]);
        assert_eq!(tree.children(curve), [point]);
        assert_eq!(tree.children(ordinary), [stray]);
        assert!(
            mounted
                .check_ownership(&tree)
                .eq([MountOwnership::new(ordinary, stray)])
        );
    }
    mounted.take_delta(&mut store);
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mounted,
        template(r#"curve_editor &curve;"#),
    )
    .unwrap();
    let delta = mounted.take_delta(&mut store);
    assert!(delta.removed.contains(&slot));
    assert!(mounted.host_slot("viewport_tools").is_none());
    assert!(tree.kind(slot).is_none());
    assert!(tree.kind(a).is_none() && tree.kind(b).is_none());
    assert_eq!(tree.children(curve), [point]);
    assert!(parse_blueprint("@fret(1)\nexport component Main() { host_slot }").is_err());
}

#[test]
fn retagging_a_host_slot_before_the_first_delta_reports_its_removal() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = parse_blueprint(
        r#"@fret(1)
export component Main() { host_slot &tools(key: "tools") }"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount(&mut tree, &mut store, "Main", track_changes())
    .unwrap();
    let slot = mount.host_slot("tools").unwrap();
    let child = tree.spawn(NodeKind::Box, Default::default());
    tree.append_child(slot, child).unwrap();
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(
            r#"@fret(1)
export component Main() { frame &tools }"#,
        )
        .unwrap(),
    )
    .unwrap();
    let delta = mount.take_delta(&mut store);
    assert_eq!(delta.removed, [slot]);
    assert_eq!(delta.dirty_parents, [mount.root()]);
    assert!(tree.kind(child).is_none());
    assert!(tree.kind(slot).is_none());
    assert!(mount.check_ownership(&tree).next().is_none());
}

#[test]
fn retagging_a_host_slot_as_a_custom_container_removes_its_rust_subtree() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let tags = [CustomTagSpec::new("data_grid", &[])];
    let mut mount = parse_blueprint_with_tags(
        r#"@fret(1)
export component Main() { host_slot &tools(key: "tools") }"#,
        &tags,
    )
    .unwrap()
    .compile(&tags)
    .unwrap()
    .mount(&mut tree, &mut store, "Main", track_changes())
    .unwrap();
    let slot = mount.host_slot("tools").unwrap();
    let child = tree.spawn(NodeKind::Box, Default::default());
    tree.append_child(slot, child).unwrap();
    mount.take_delta(&mut store);
    patch_blueprint(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint_with_tags(
            r#"@fret(1)
export component Main() { data_grid &tools }"#,
            &tags,
        )
        .unwrap(),
    )
    .unwrap();
    let replacement = tree.children(mount.root())[0];
    assert_eq!(mount.tag(replacement), Some("data_grid"));
    assert!(mount.is_host_container(replacement));
    let delta = mount.take_delta(&mut store);
    assert_eq!(delta.removed, [slot]);
    assert_eq!(delta.spawned, [replacement]);
    assert!(tree.kind(slot).is_none() && tree.kind(child).is_none());
    assert!(tree.children(replacement).is_empty());
}
