use fret_core::{
    NodeId, NodeKind, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    paint::PaintCache,
    text::TextLayoutCache,
};
use fret_data::schema::{UniformDescriptor, UniformType};
use fret_data::{
    DataStore, UiValue,
    runtime::{BundleMaterialBinding, BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{Color, DrawCmd, DrawList, MaterialId};

const TARGET: &str = r#"
stack &host(size: 100px) @theme(apply: shown ? night : Palette) @portal_host(space: .local, clip: .panel, modal: .local) {
    text &editor(value <=> title using .enter, aria_label: title, opacity: 0.75)
    frame &card(size: 24px) as export part card: Skin<Composite> @material("effect", params: { strength: shown ? 2.0 : 3.0 })
    if shown { for item in rows key item { text(f"{item}", key: item) } }
    frame &popup(size: 16px, bg: $Palette.accent, layer: .popover, dismiss_on_blur: shown) @portal(to: &host) @anchor_to(&editor)
}
"#;

fn bundle(body: &str) -> FretBundle {
    FretBundle::compile_single_module(&format!(
        r#"@fret(1)
extern title: String
extern readonly shown: Bool
extern readonly rows: List<Int>
tokens Palette {{ accent: Color = #ff0000 }}
theme night for Palette {{ accent = #0000ff }}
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
    let uniforms = [UniformDescriptor {
        name: "strength".into(),
        kind: UniformType::Float,
        offset: 0,
        required: true,
        semantic: None,
        default: None,
    }];
    let materials = [BundleMaterialBinding::new("effect", path, &uniforms).unwrap()];
    let id = MaterialId(7);
    let generation = store
        .material_registry_mut()
        .register(id, materials[0].layout().clone())
        .unwrap();
    assert!(store.set_registered_material(path, id, generation).unwrap());
    let target = bundle(TARGET);
    let params = (fret_loader::FIRST_NOMINAL_TYPE_ID..fret_loader::NULLABLE_TYPE_BIT)
        .find(|&ty| target.nominal_kind(ty) == Some(fret_loader::NominalTypeKind::Struct))
        .unwrap();
    let records = [(params, ["strength"].as_slice())];
    let options = BundleMountOptions::default()
        .with_record_fields(&records)
        .with_extern_paths(&paths)
        .with_materials(&materials);
    let original = prior.map(bundle);
    let mut mount = original
        .as_ref()
        .unwrap_or(&target)
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    if prior.is_some() {
        let _ = mount.take_delta(&mut store);
        let editor = mount.named_node("editor");
        let replaced = mount.named_node("card");
        mount
            .reload(&target, "Main", &mut tree, &mut store, options)
            .unwrap();
        let delta = mount.take_delta(&mut store);
        assert!(delta.spawned.contains(&mount.named_node("popup").unwrap()));
        if let Some(replaced) = replaced {
            assert!(delta.removed.contains(&replaced));
            assert!(tree.kind(replaced).is_none());
            assert_ne!(mount.named_node("card"), Some(replaced));
        }
        if let Some(editor) = editor {
            assert_eq!(mount.named_node("editor"), Some(editor));
            assert!(!delta.removed.contains(&editor));
            assert!(!delta.spawned.contains(&editor));
        }
    }
    (tree, store, mount)
}

fn material_strengths(tree: &mut UiTree, root: NodeId) -> Vec<f32> {
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 200.0])));
    let mut list = DrawList::new();
    fret_core::paint::extract_draw_list(
        tree,
        root,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.0,
        &mut list,
    );
    list.commands()
        .iter()
        .filter_map(|command| {
            let DrawCmd::CustomMaterial {
                material, payload, ..
            } = command
            else {
                return None;
            };
            assert_eq!(*material, MaterialId(7));
            let bytes = list.material_payload(*payload).unwrap();
            Some(f32::from_le_bytes(bytes[..4].try_into().unwrap()))
        })
        .collect()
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
                mount.node_write_binding(editor, "value").unwrap().path(),
                store.path("title")
            );
            let card = mount.named_node("card").unwrap();
            assert_eq!(mount.part(card), Some("card"));
            assert_eq!(tree.kind(card), Some(&NodeKind::custom(MaterialId(7))));
            assert_eq!(
                material_strengths(tree, mount.root()),
                [if shown { 2.0 } else { 3.0 }]
            );
            let mut layers = tree.surface_layers(mount.root());
            let popup = layers.next().unwrap();
            assert_eq!(popup.root, mount.named_node("popup").unwrap());
            assert_eq!(popup.dismiss_on_blur, shown);
            assert!(layers.next().is_none());
            let host = mount.named_node("host").unwrap();
            assert_eq!(tree.portal_host(popup.root).unwrap().panel(), host);
            assert_eq!(
                tree.declarative_portal_spec(popup.root).unwrap().anchor(),
                tree.occupant_id(editor)
            );
            let [red, blue] = if shown { [0.0, 1.0] } else { [1.0, 0.0] };
            assert_eq!(
                tree.style(popup.root).unwrap().background,
                Color::from_linear(red, 0.0, blue, 1.0)
            );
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
    for (tree, store, mount) in [&mut cold, &mut hot] {
        let card = mount.named_node("card").unwrap();
        let paths = ["title", "shown", "rows"].map(|name| store.path(name));
        let plain = bundle(&TARGET.replace(
            r#"@material("effect", params: { strength: shown ? 2.0 : 3.0 })"#,
            "",
        ));
        mount
            .reload(
                &plain,
                "Main",
                tree,
                store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        assert_eq!(mount.named_node("card"), Some(card));
        assert_eq!(tree.kind(card), Some(&NodeKind::Box));
        assert!(material_strengths(tree, mount.root()).is_empty());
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

#[test]
fn rtl_argument_overlay_rejection_preserves_the_live_mount() {
    use fret_core::{ChangeSource, EventKind};
    use fret_data::{MountId, SandboxPolicy, patch::MountDelta};
    let compile = |body: &str| {
        FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern title: String
component Popup(visible_now: Bool) {{
    stack &host @portal_host(space: .local, clip: .panel, modal: .local) {{
        frame &popup(open: visible_now, layer: .popover) @portal(to: &host)
    }}
}}
export component Main() {{
    state count: Int = 0
    out clicks: Int = count
    col &parent(direction: .rtl) {{ {body} }}
}}
"#
        ))
        .unwrap()
    };
    let prior = compile(
        r#"text &editor(value <=> title using .enter)
        button &trigger { on click => set count = count + 1 }"#,
    );
    let target = compile("Popup(visible_now: $view.is_rtl)");
    let namespace = MountId("mod.rtl_reload".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.allow_read("title");
    policy.allow_write("title");
    policy.limits.max_overlays = 0;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("title")];
    assert!(store.set(paths[0], "Before".into()));
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with(|options| {
            options.sandbox = Some(&policy);
            options.namespace = Some(&namespace);
            options.capture_properties = true;
        });
    let Err(error) = target.mount("Main", &mut tree, &mut store, options) else {
        panic!("cold mount exceeded its quota")
    };
    assert!(
        error.to_string().to_lowercase().contains("overlay"),
        "{error}"
    );
    let empty = FretBundle::compile_single_module(
        "@fret(1)\nextern title: String\nexport component Main() {}",
    )
    .unwrap();
    let mut blank = empty.mount("Main", &mut tree, &mut store, options).unwrap();
    let error = blank
        .reload(&target, "Main", &mut tree, &mut store, options)
        .unwrap_err();
    assert!(
        error.to_string().to_lowercase().contains("overlay"),
        "{error}"
    );
    assert_eq!(blank.live_nodes().count(), 0);
    assert_eq!(tree.surface_layers(blank.root()).count(), 0);
    let mut mount = prior.mount("Main", &mut tree, &mut store, options).unwrap();
    let root = mount.root();
    let editor = mount.named_node("editor").unwrap();
    let trigger = mount.named_node("trigger").unwrap();
    let binding = mount.node_write_binding(editor, "value").unwrap();
    let generation = mount.structure_generation();
    let revision = store.value_revision();
    let len = tree.len();
    let snapshot = |tree: &UiTree, mount: &MountedBundle| {
        std::iter::once(mount.root())
            .chain(mount.live_nodes())
            .map(|node| {
                (
                    tree.occupant_id(node).unwrap(),
                    tree.children(node).to_vec(),
                    tree.style(node),
                    tree.opening_id(node),
                )
            })
            .collect::<Vec<_>>()
    };
    let before = snapshot(&tree, &mount);
    let _ = mount.take_delta(&mut store);
    for _ in 0..2 {
        let error = mount
            .reload(&target, "Main", &mut tree, &mut store, options)
            .unwrap_err();
        assert!(
            error.to_string().to_lowercase().contains("overlay"),
            "{error}"
        );
        assert_eq!(
            mount.bundle().header().content_blake3_128,
            prior.header().content_blake3_128
        );
        assert_eq!(tree.len(), len);
        assert_eq!(snapshot(&tree, &mount), before);
        assert_eq!(mount.structure_generation(), generation);
        assert_eq!(store.value_revision(), revision);
        assert_eq!(mount.take_delta(&mut store), MountDelta::default());
        assert_eq!(tree.surface_layers(root).count(), 0);
        assert_eq!(mount.named_node("trigger"), Some(trigger));
        assert_eq!(mount.named_node("editor"), Some(editor));
        assert_eq!(mount.node_write_binding(editor, "value"), Some(binding));
    }
    assert!(tree.trigger(trigger, &EventKind::Click, ChangeSource::Programmatic));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(mount.output(0), Some(&UiValue::I64(1)));
    assert!(store.set(paths[0], "After".into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(editor).unwrap().as_str(), "After");
}

#[test]
fn changed_tag_defaults_match_a_cold_mount() {
    use fret_core::semantics::{SemanticsNode, SemanticsRole};
    use fret_data::patch::TagSpec;
    let tag = TagSpec::new("badge", &[]);
    let old = [tag.with_default_semantics(|| {
        let mut node = SemanticsNode::default();
        node.role = SemanticsRole::Button;
        node.label = Some("Old".into());
        node
    })];
    let new = [tag.with_default_semantics(|| {
        let mut node = SemanticsNode::default();
        node.role = SemanticsRole::Image;
        node.label = Some("New".into());
        node
    })];
    let image = FretBundle::compile_single_module_with_tags(
        "@fret(1)
export component Main() { badge &icon }",
        &old,
    )
    .unwrap();
    let sample = |reload| {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let opts = BundleMountOptions::default().with_tags(&new);
        let mut mount = image
            .mount(
                "Main",
                &mut tree,
                &mut store,
                if reload { opts.with_tags(&old) } else { opts },
            )
            .unwrap();
        if reload {
            let prior = mount.named_node("icon").unwrap();
            assert_eq!(
                tree.semantic_node(prior).unwrap().role,
                SemanticsRole::Button
            );
            mount
                .reload(&image, "Main", &mut tree, &mut store, opts)
                .unwrap();
        }
        tree.semantic_node(mount.named_node("icon").unwrap())
            .unwrap()
    };
    let cold = sample(false);
    assert_eq!(cold.label.as_deref(), Some("New"));
    assert_eq!(cold.role, SemanticsRole::Image);
    assert_eq!(sample(true), cold);
}

#[test]
fn slot_order_and_subscriptions_follow_the_surviving_editor() {
    let source = |first: &str, last: &str, path: &str| {
        FretBundle::compile_single_module(&format!(
            r#"@fret(1)
        extern original: String
        extern current: String
        export component Main() {{
        host_slot &tools(key: "tools") {{
            text &{first}("{first}")
            text &editor(value <=> {path} using .enter)
            text &{last}("{last}")
        }}
        }}"#
        ))
        .unwrap()
    };
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [old, new] = ["original", "current"].map(|key| store.path(key));
    assert!(store.set(old, "Old".into()));
    assert!(store.set(new, "New".into()));
    let paths = [old, new];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = source("first", "last", "original")
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let slot = mount.host_slot("tools").unwrap();
    let [first, editor, last] = tree.children(slot).try_into().unwrap();
    assert_eq!(tree.text_content(editor).unwrap().as_str(), "Old");
    let [a, b] = [(); 2].map(|_| tree.spawn(NodeKind::Box, Default::default()));
    tree.append_child(slot, a).unwrap();
    tree.append_child(slot, b).unwrap();
    tree.reorder_children(slot, &[first, a, editor, b, last])
        .unwrap();
    let _ = mount.take_delta(&mut store);
    mount
        .reload(
            &source("last", "first", "current"),
            "Main",
            &mut tree,
            &mut store,
            options,
        )
        .unwrap();
    assert_eq!(mount.host_slot("tools"), Some(slot));
    assert_eq!(tree.children(slot), [last, a, editor, b, first]);
    assert_eq!(
        mount.node_write_binding(editor, "value").unwrap().path(),
        new
    );
    let delta = mount.take_delta(&mut store);
    assert!(delta.reordered.contains(&slot));
    assert!(delta.sessions_reset.contains(&editor));
    assert!(delta.removed.is_empty() && delta.spawned.is_empty());
    for (path, value, expected) in [(old, "Stale", "New"), (new, "Current", "Current")] {
        assert!(store.set(path, value.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.text_content(editor).unwrap().as_str(), expected);
        assert_eq!(mount.last_flush_node_count(), usize::from(path == new));
        assert_eq!(tree.children(slot), [last, a, editor, b, first]);
    }
}
