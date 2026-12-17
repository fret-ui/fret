use std::{fs, path::Path};

use fret_core::{
    ChangeSource, EventKind, UiAction, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    text::TextLayoutCache,
};
use fret_data::{DataStore, UiBlueprint, patch::MountOptions};
use fret_devtools::{DevTools, DevToolsParts, DevToolsSkin, actions};

const APP: &str = r#"@fret(1)
import { DevTools } from "@fret_ui/studio"
import { studio_dark } from "@fret_ui/studio/themes"

action pick() = "fret.devtools.pick"

export component Panel() {
    state open_details: Bool = true
    state view: RowKey? = 1u64

    col(w: 520dp, h: 360dp) @theme(apply: studio_dark) {
        DevTools(
            view <=> view,
            accessibility: open_details ? [{ id: 1u64, cells: [{ id: 1u64, label: "Role" }, { id: 2u64, label: "Box" }] }] : [],
        ) {
            on pick => {
                set open_details = !open_details
                emit pick()
            }
        }
    }
}
"#;

fn package_files(workspace: &Path, directory: &Path, files: &mut Vec<(String, Vec<u8>)>) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            package_files(workspace, &path, files);
        } else if path.file_name().is_some_and(|name| name == "fret.toml")
            || path
                .extension()
                .is_some_and(|ext| matches!(ext.to_str(), Some("fret" | "svg" | "ftl" | "wav")))
        {
            let relative = path.strip_prefix(workspace).unwrap().to_str().unwrap();
            files.push((relative.replace('\\', "/"), fs::read(path).unwrap()));
        }
    }
}

#[test]
fn linked_studio_skin_routes_pick_and_projects_accessibility_and_view_ports() {
    let workspace = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut files = vec![
        ("panel/src/main.fret".into(), APP.as_bytes().to_vec()),
        (
            "panel/fret.toml".into(),
            br#"
[package]
name = "devtools_studio_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/studio" = { path = "../registries/fret-ui-studio" }
"#
            .to_vec(),
        ),
    ];
    for package in ["registries/fret-ui-studio", "registries/fret-ui-icons"] {
        package_files(workspace, &workspace.join(package), &mut files);
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = UiBlueprint::from_package_files("panel", files)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Panel",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut text = TextLayoutCache::default();
    let font = fs::read(workspace.join("registries/fret-ui-app/fonts/InterVariable.ttf")).unwrap();
    text.register_font_bytes(&font);
    let mut layout = |tree: &mut UiTree| {
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([520.0, 360.0])).with_text(&mut text, 1.0),
        );
    };
    let semantic_node = |mount: &fret_data::patch::MountedBlueprint, tree: &UiTree, label: &str| {
        mount.live_nodes().find(|&node| {
            tree.eligibility(node).is_painted()
                && tree
                    .semantic_node(node)
                    .is_some_and(|semantic| semantic.label.as_deref() == Some(label))
        })
    };
    layout(&mut tree);
    let pick = semantic_node(&mount, &tree, "Pick an element").unwrap();
    let details = mount
        .live_nodes()
        .find(|&node| {
            mount.part(node) == Some("accessibility_details")
                && tree
                    .semantic_node(node)
                    .is_some_and(|semantic| semantic.label.as_deref() == Some("Accessibility"))
        })
        .unwrap();
    assert!(
        tree.bounds(details)
            .is_some_and(|bounds| bounds.height > 0.0)
    );
    assert!(mount.live_nodes().any(|node| {
        tree.text_content(node)
            .is_some_and(|content| content.as_str() == "Box")
            && tree.eligibility(node).is_painted()
    }));

    assert!(tree.trigger(pick, &EventKind::named("press"), ChangeSource::Mouse));
    let emitted: Vec<_> = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .into_actions()
        .collect();
    let [UiAction::Trigger { action, .. }] = emitted.as_slice() else {
        panic!("expected Studio's pick action, got {emitted:?}");
    };
    assert_eq!(Some(*action), mount.host_action(actions::PICK));
    assert!(!tree.eligibility(details).is_painted());

    let view = mount.state_path(None, "view").unwrap();
    assert!(store.set(view, 5u64.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    layout(&mut tree);
    assert!(semantic_node(&mount, &tree, "Performance metrics").is_some());
    assert!(semantic_node(&mount, &tree, "Performance history").is_some());
}

const SKIN_APP: &str = r#"@fret(1)
import { DevTools } from "@fret_ui/studio"
import { studio_dark } from "@fret_ui/studio/themes"

struct EmptyModel {
    placeholder: Bool = false
}

export component SkinPanel() {
    state elements: EmptyModel? = null
    state element_query: String = ""
    state style: EmptyModel? = null
    state store_model: EmptyModel? = null
    state store_query: String = ""
    state store_draft: String = ""
    state events: EmptyModel? = null
    state perf: EmptyModel? = null
    state view: String = "elements"

    col(w: 520dp, h: 360dp) @theme(apply: studio_dark) {
        DevTools(
            element_query <=> element_query,
            store_query <=> store_query,
            store_draft <=> store_draft,
        )
    }
}

export component SkinRow() wraps headless::DevToolsElement {
    state label: String = ""
    state depth: Int = 0
    state branch: Bool = false
    state expanded: Bool = false
    state selected: Bool = false

    devtools_element(w: 1fr, h: 24dp) {
        row(w: 1fr, h: 24dp) as part item {
            text(label)
        }
    }
}
"#;

#[test]
fn studio_devtools_mounts_with_devtools_tags_and_opens_skin() {
    let workspace = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut files = vec![
        ("panel/src/main.fret".into(), SKIN_APP.as_bytes().to_vec()),
        (
            "panel/fret.toml".into(),
            br#"
[package]
name = "devtools_studio_skin_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/studio" = { path = "../registries/fret-ui-studio" }
"#
            .to_vec(),
        ),
    ];
    for package in ["registries/fret-ui-studio", "registries/fret-ui-icons"] {
        package_files(workspace, &workspace.join(package), &mut files);
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));

    let tags = [DevToolsParts::TAGS, fret_base::CONTROL_TAGS].concat();
    let module = UiBlueprint::from_package_files("panel", files)
        .unwrap()
        .compile(&tags)
        .unwrap();

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
    let surface = tree
        .spawn_child(root, fret_core::NodeKind::Box, Default::default())
        .unwrap();
    let panel_parent = tree
        .spawn_child(root, fret_core::NodeKind::Box, Default::default())
        .unwrap();

    let skin = DevToolsSkin::new(module, "SkinPanel", "SkinRow", 24.0, 16);
    let mut devtools = DevTools::default();
    devtools
        .open(&mut tree, &mut store, surface, panel_parent, &skin)
        .expect("Studio DevTools satisfies DevToolsParts::read");
    let parts = devtools.parts().expect("DevTools parts");
    let panes = [
        parts.elements,
        parts.style,
        parts.store,
        parts.events,
        parts.perf,
    ];
    for i in 0..panes.len() {
        for j in (i + 1)..panes.len() {
            assert_ne!(panes[i], panes[j]);
        }
    }
    assert_ne!(parts.element_rows, parts.elements);
    assert_ne!(parts.perf_plot, parts.perf);
    devtools.close(&mut tree, &mut store, &mut []).unwrap();
}

const STUDIO_POOL_ROW_APP: &str = r#"@fret(1)
import { DevTools } from "@fret_ui/studio"
import { studio_dark } from "@fret_ui/studio/themes"

struct EmptyModel {
    placeholder: Bool = false
}

export component StudioSkinPanel() {
    state elements: EmptyModel? = null
    state element_query: String = ""
    state style: EmptyModel? = null
    state store_model: EmptyModel? = null
    state store_query: String = ""
    state store_draft: String = ""
    state events: EmptyModel? = null
    state perf: EmptyModel? = null
    state view: String = "elements"

    col(w: 520dp, h: 480dp) @theme(apply: studio_dark) {
        DevTools(
            element_query <=> element_query,
            store_query <=> store_query,
            store_draft <=> store_draft,
        )
    }
}
"#;

fn subtree_texts(tree: &UiTree, root: fret_core::NodeId) -> Vec<String> {
    let mut texts = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if let Some(content) = tree.text_content(node) {
            texts.push(content.as_str().to_owned());
        }
        pending.extend(tree.children(node).iter().copied().rev());
    }
    texts
}

#[test]
fn studio_devtools_mounts_package_pool_row_and_projects_live_elements() {
    use fret_core::{NodeKind, NodeStyle, layout::Length};
    use fret_devtools::DevToolsAction;

    let workspace = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut files = vec![
        (
            "panel/src/main.fret".into(),
            STUDIO_POOL_ROW_APP.as_bytes().to_vec(),
        ),
        (
            "panel/fret.toml".into(),
            br#"
[package]
name = "devtools_studio_pool_row_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/studio" = { path = "../registries/fret-ui-studio" }
"#
            .to_vec(),
        ),
    ];
    for package in ["registries/fret-ui-studio", "registries/fret-ui-icons"] {
        package_files(workspace, &workspace.join(package), &mut files);
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));

    let tags = [DevToolsParts::TAGS, fret_base::CONTROL_TAGS].concat();
    let module = UiBlueprint::from_package_files("panel", files)
        .unwrap()
        .compile(&tags)
        .unwrap();

    const POOL_ROW: &str = "@fret_ui/studio::DevToolsElementPoolRow";
    assert!(!module.is_entry_template(POOL_ROW));

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.width = Length::Px(800.0);
            style.height = Length::Px(600.0);
        }),
    );
    let surface = tree
        .spawn_child(root, NodeKind::Box, Default::default())
        .unwrap();
    tree.node_mut(surface).unwrap().set_key("scene").unwrap();
    let group = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    tree.node_mut(group).unwrap().set_key("hero").unwrap();
    let leaf = tree
        .spawn_child(group, NodeKind::Text("Hello".into()), Default::default())
        .unwrap();
    tree.node_mut(leaf).unwrap().set_key("title").unwrap();
    let sibling = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    tree.node_mut(sibling).unwrap().set_key("footer").unwrap();
    let panel_parent = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(520.0);
                style.height = Length::Px(480.0);
            }),
        )
        .unwrap();

    // Entry-only mount must still reject the internal export(package) row template.
    assert!(
        module
            .mount(&mut tree, &mut store, POOL_ROW, MountOptions::default())
            .is_err()
    );

    let qualified = DevToolsSkin::new(module.clone(), "StudioSkinPanel", POOL_ROW, 24.0, 16);
    let mut devtools = DevTools::default();
    devtools
        .open(&mut tree, &mut store, surface, panel_parent, &qualified)
        .unwrap();
    assert!(devtools.matches_skin(&qualified));
    devtools.close(&mut tree, &mut store, &mut []).unwrap();

    let skin = DevToolsSkin::new(
        module,
        "StudioSkinPanel",
        "DevToolsElementPoolRow",
        24.0,
        16,
    );
    devtools
        .open(&mut tree, &mut store, surface, panel_parent, &skin)
        .expect("Studio DevTools opens with export(package) DevToolsElementPoolRow");
    assert!(devtools.matches_skin(&skin));
    assert!(!devtools.matches_skin(&qualified));

    let mut text = TextLayoutCache::default();
    let font = fs::read(workspace.join("registries/fret-ui-app/fonts/InterVariable.ttf")).unwrap();
    text.register_font_bytes(&font);
    let sync_and_layout = |devtools: &mut DevTools,
                           tree: &mut UiTree,
                           store: &mut DataStore,
                           text: &mut TextLayoutCache| {
        devtools.sync(tree, store, &mut []).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([800.0, 600.0])).with_text(text, 1.0));
        devtools.sync(tree, store, &mut []).unwrap();
    };

    sync_and_layout(&mut devtools, &mut tree, &mut store, &mut text);
    assert_eq!(devtools.elements().len(), 4);
    assert_eq!(devtools.resident_element_slots(), 4);

    for (node, expected_label, expected_depth) in [
        (surface, "box #scene", 0usize),
        (group, "box #hero", 1),
        (leaf, "text #title", 2),
        (sibling, "box #footer", 1),
    ] {
        let row_root = devtools
            .element_row_root(node)
            .unwrap_or_else(|| panic!("missing row root for {expected_label}"));
        let texts = subtree_texts(&tree, row_root);
        assert!(
            texts.iter().any(|value| value == expected_label),
            "expected `{expected_label}` in row texts {texts:?}"
        );
        let item = devtools.element_row_node(node, "item").unwrap();
        assert_eq!(
            tree.style(item).unwrap().padding.start,
            Length::Px((expected_depth * 8) as f32),
            "depth indent for {expected_label}"
        );
    }

    for (label, expanded) in [("Collapse box #hero", false), ("Expand box #hero", true)] {
        let toggle = devtools.element_row_node(group, "branch_toggle").unwrap();
        let semantics = tree.semantic_node(toggle).unwrap();
        assert_eq!(semantics.label.as_deref(), Some(label));
        assert!(tree.trigger(toggle, &EventKind::Click, ChangeSource::Mouse));
        let emitted = store.drain_actions(&mut tree);
        let [UiAction::Trigger { action, source, .. }] = emitted.as_slice() else {
            panic!("expected a single branch toggle, got {emitted:?}");
        };
        assert_eq!(*source, toggle);
        assert_eq!(
            store.action_interner().resolve(*action),
            Some(actions::TOGGLE_BRANCH)
        );
        assert_eq!(
            devtools
                .handle_action(&mut tree, &mut store, &mut [], &emitted[0])
                .unwrap(),
            DevToolsAction::Handled
        );
        sync_and_layout(&mut devtools, &mut tree, &mut store, &mut text);
        assert_eq!(devtools.elements().len(), if expanded { 4 } else { 3 });
        assert_eq!(devtools.element_row_root(leaf).is_some(), expanded);
        assert!(devtools.element_row_root(sibling).is_some());
    }

    // Select a leaf row and verify selection styling updates on sync.
    let leaf_item = devtools.element_row_node(leaf, "item").unwrap();
    let unselected_bg = tree.style(leaf_item).unwrap().background;
    let leaf_row = devtools.element_row_root(leaf).unwrap();
    let click_target = {
        let mut found = None;
        let mut pending = vec![leaf_row];
        while let Some(node) = pending.pop() {
            if tree
                .text_content(node)
                .is_some_and(|value| value.as_str() == "text #title")
            {
                found = tree.parent(node);
                break;
            }
            pending.extend(tree.children(node).iter().copied().rev());
        }
        found.unwrap()
    };
    assert!(tree.trigger(click_target, &EventKind::Click, ChangeSource::Mouse));
    let actions = store.drain_actions(&mut tree);
    assert!(actions.iter().any(|action| {
        devtools
            .handle_action(&mut tree, &mut store, &mut [], action)
            .unwrap()
            == DevToolsAction::Handled
    }));
    assert_eq!(devtools.selected(), Some(leaf));
    sync_and_layout(&mut devtools, &mut tree, &mut store, &mut text);
    let selected_bg = tree
        .style(devtools.element_row_node(leaf, "item").unwrap())
        .unwrap()
        .background;
    assert_ne!(selected_bg, unselected_bg);

    // Mutate and remove a node, then verify a second sync updates and retires cleanly.
    tree.node_mut(sibling).unwrap().set_key("status").unwrap();
    assert!(tree.remove_subtree(leaf));
    sync_and_layout(&mut devtools, &mut tree, &mut store, &mut text);
    assert_eq!(devtools.elements().len(), 3);
    assert_eq!(devtools.selected(), None);
    assert!(devtools.element_row_root(leaf).is_none());
    let updated_texts = subtree_texts(&tree, devtools.element_row_root(sibling).unwrap());
    assert!(
        updated_texts.iter().any(|value| value == "box #status"),
        "expected updated label in {updated_texts:?}"
    );
    devtools.close(&mut tree, &mut store, &mut []).unwrap();
}
