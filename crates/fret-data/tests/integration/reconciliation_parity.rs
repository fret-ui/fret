use fret_core::{NodeKind, UiTree};
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleMaterialBinding, BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::MaterialId;

const TARGET: &str = r#"
stack &host(size: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
    text &editor(value <=> title using .enter, aria_label: title, opacity: 0.75)
    frame &card(size: 24px) as export part card: Skin<Composite> @material("effect")
    if shown { for item in rows key item { text(f"{item}", key: item) } }
    frame &popup(size: 16px, layer: .popover, dismiss_on_blur: shown) @portal(to: &host)
}
"#;

fn bundle(body: &str) -> FretBundle {
    FretBundle::compile_single_module(&format!(
        r#"@fret(1)
extern title: String
extern readonly shown: Bool
extern readonly rows: List<Int>
export component Main() {{ {body} }}
"#
    ))
    .unwrap()
}

fn scene(prior: Option<&str>) -> (UiTree, DataStore, MountedBundle) {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["title", "shown", "rows"].map(|name| store.path(name));
    assert!(store.set(paths[0], "Before".into()));
    assert!(store.set(paths[1], true.into()));
    assert!(store.set(paths[2], vec![UiValue::I64(1), UiValue::I64(2)].into()));
    let path = store.path("effect");
    let materials = [BundleMaterialBinding::new("effect", path, &[]).unwrap()];
    let id = MaterialId(7);
    let generation = store
        .material_registry_mut()
        .register(id, materials[0].layout().clone())
        .unwrap();
    assert!(store.set_registered_material(path, id, generation).unwrap());
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_materials(&materials);
    let mut mount = bundle(prior.unwrap_or(TARGET))
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    if prior.is_some() {
        let editor = mount.named_node("editor");
        let replaced = mount.named_node("card");
        mount
            .reload(&bundle(TARGET), "Main", &mut tree, &mut store, options)
            .unwrap();
        if let Some(replaced) = replaced {
            assert!(tree.kind(replaced).is_none());
            assert_ne!(mount.named_node("card"), Some(replaced));
        }
        if let Some(editor) = editor {
            assert_eq!(mount.named_node("editor"), Some(editor));
        }
    }
    (tree, store, mount)
}

fn assert_parity(prior: &str) {
    let mut cold = scene(None);
    let mut hot = scene(Some(prior));
    for (title, shown, rows) in [
        ("Before", true, [1, 2]),
        ("Hidden", false, [2, 3]),
        ("After", true, [3, 2]),
    ] {
        for (tree, store, mount) in [&mut cold, &mut hot] {
            if title != "Before" {
                let [name, visible, items] = ["title", "shown", "rows"].map(|key| store.path(key));
                assert!(store.set(name, title.into()));
                assert!(store.set(visible, shown.into()));
                assert!(store.set(items, rows.map(UiValue::I64).to_vec().into()));
                mount.flush(tree, store).unwrap();
            }
            let editor = mount.named_node("editor").unwrap();
            assert_eq!(tree.text_content(editor).unwrap().as_str(), title);
            assert_eq!(
                tree.semantic_node(editor).unwrap().label.as_deref(),
                Some(title)
            );
            assert_eq!(
                mount.node_write_binding(editor, "value").unwrap().path,
                store.path("title")
            );
            let card = mount.named_node("card").unwrap();
            assert_eq!(mount.part(card), Some("card"));
            assert_eq!(tree.kind(card), Some(&NodeKind::custom(MaterialId(7))));
            let mut layers = tree.surface_layers(mount.root());
            let popup = layers.next().unwrap();
            assert_eq!(popup.root, mount.named_node("popup").unwrap());
            assert_eq!(popup.dismiss_on_blur, shown);
            assert!(layers.next().is_none());
            let host = mount.named_node("host").unwrap();
            assert_eq!(tree.children(host).len(), if shown { 5 } else { 3 });
        }
        // Zip by parent and sibling position. Arena IDs belong to different trees.
        let (a, _, left) = &cold;
        let (b, _, right) = &hot;
        let mut nodes = vec![(left.root(), right.root())];
        while let Some((x, y)) = nodes.pop() {
            assert_eq!(a.kind(x), b.kind(y));
            assert_eq!(a.key(x), b.key(y));
            assert_eq!(a.style(x), b.style(y));
            assert_eq!(a.semantic_node(x), b.semantic_node(y));
            assert_eq!(a.pseudo_state(x), b.pseudo_state(y));
            assert_eq!(
                left.node_write_binding(x, "value"),
                right.node_write_binding(y, "value")
            );
            assert_eq!(a.children(x).len(), b.children(y).len());
            nodes.extend(
                a.children(x)
                    .iter()
                    .copied()
                    .zip(b.children(y).iter().copied()),
            );
        }
    }
}

#[test]
fn cold_matches_reparented_and_inserted_nodes() {
    assert_parity(
        r#"col &old { text &editor("old", aria_label: "old"); frame &card(key: "stale") }"#,
    );
}

#[test]
fn cold_matches_reload_from_empty() {
    assert_parity("");
}
