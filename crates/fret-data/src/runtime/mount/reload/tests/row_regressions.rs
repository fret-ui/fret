use super::*;
use crate::patch::{VirtualAdapterSnapshot, VirtualRowSize};
use fret_core::layout::{Display, LayoutPass, ViewportMetrics};

fn snapshot(revision: u64, total: usize, count: usize) -> VirtualAdapterSnapshot {
    window_snapshot(revision, total, 0..count)
}

fn window_snapshot(
    revision: u64,
    total: usize,
    visible: std::ops::Range<usize>,
) -> VirtualAdapterSnapshot {
    VirtualAdapterSnapshot::new(
        1,
        revision,
        (0..total)
            .map(|i| (crate::ValueKey::U64(i as u64), UiValue::I64(i as i64)))
            .collect(),
        visible,
        VirtualRowSize::Fixed(20.),
    )
    .unwrap()
    .with_order_revision(1)
}

fn stage_rows(
    mount: &mut MountedBundle,
    tree: &mut UiTree,
    store: &mut DataStore,
    next: VirtualAdapterSnapshot,
) -> Option<PreparedBundleUpdate> {
    mount.stage_virtual_adapter("rows", next).unwrap();
    mount
        .prepare_bundle_structure(
            tree,
            store,
            Some(mount.requested_adapters()),
            None,
            Default::default(),
        )
        .unwrap()
}

fn recycle_rows(
    mount: &mut MountedBundle,
    tree: &mut UiTree,
    store: &mut DataStore,
    next: VirtualAdapterSnapshot,
) {
    let plan = stage_rows(mount, tree, store, next);
    let Some(PreparedBundleUpdate::Window(window)) = &plan else {
        panic!("expected retained window update");
    };
    assert!(window.reuses_geometry());
    mount.publish_update(tree, store, plan).unwrap();
}

#[test]
fn component_rows_rebind_in_place_across_scroll_and_full_jumps() {
    use fret_render::Color;
    for nested in [false, true] {
        let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
fn tone(status: Int) -> Color = status % 3 == 0 ? #ff0000 : #0000ff
component StatusBadge(status: Int) {
    let label = status + 1
    text(f"{label}", bg: tone(status))
}
component OrderItem(order: Int) {
    let status = order + 1
    row(h: 20px) { StatusBadge(status: status) }
}
export component Main() {
    scroll_view &list(w: 100px, h: 80px) {
        for order in @virtual(rows, extent: 20px, capacity: 4, overscan: 0) {
            OrderItem(order: order)
        }
    }
}"#;
        let source = if nested {
            source.to_owned()
        } else {
            source.replace(
                "StatusBadge(status: status)",
                r#"text(f"{status}", bg: tone(status))"#,
            )
        };
        let image = FretBundle::compile_single_module(&source).unwrap();
        let mut adapters = VirtualAdapters::default();
        adapters.insert("rows", snapshot(1, 500, 4)).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = image
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_virtual_adapters(&adapters),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        let len = tree.len();
        let nodes: FxHashSet<_> = mount.live_nodes().collect();
        let identities = |mount: &MountedBundle| {
            mount.bundle.virtual_windows["rows"][0]
                .rows
                .iter()
                .map(|row| {
                    assert_eq!(row.frames.len(), if nested { 3 } else { 2 });
                    (
                        row.frames
                            .clone()
                            .map(|i| mount.bundle.instances[i].identity)
                            .collect::<Vec<_>>(),
                        row.nodes
                            .clone()
                            .map(|i| {
                                let node = &mount.bundle.nodes[i];
                                assert!(!node.is_display_site());
                                node.identity(&mount.bundle)
                            })
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let initial = identities(&mount);
        mount.take_control_delta();
        for (step, start) in (1..=496).chain([0, 496]).enumerate() {
            recycle_rows(
                &mut mount,
                &mut tree,
                &mut store,
                window_snapshot(step as u64 + 2, 500, start..start + 4),
            );
            assert_eq!(tree.len(), len);
            assert_eq!(mount.live_nodes().collect::<FxHashSet<_>>(), nodes);
            assert!(mount.take_control_delta().spawned.is_empty());
            if start == 496 {
                let mut fresh = VirtualAdapters::default();
                fresh
                    .insert(
                        "rows",
                        window_snapshot(step as u64 + 2, 500, start..start + 4),
                    )
                    .unwrap();
                let cold = image
                    .mount(
                        "Main",
                        &mut UiTree::new(),
                        &mut DataStore::new(),
                        BundleMountOptions::default().with_virtual_adapters(&fresh),
                    )
                    .unwrap();
                assert_eq!(identities(&mount), identities(&cold));
                for ((frames, nodes), (old_frames, old_nodes)) in
                    identities(&mount).iter().zip(&initial)
                {
                    assert!(frames.iter().zip(old_frames).all(|(a, b)| a != b));
                    assert!(nodes.iter().zip(old_nodes).all(|(a, b)| a != b));
                }
            }
            if start == 0 {
                assert_eq!(identities(&mount), initial);
            }
            for (order, &root) in (start..start + 4).zip(tree.children(list)) {
                let text = tree.children(root)[0];
                let status = order + 1;
                assert_eq!(
                    tree.text_content(text).unwrap().as_str(),
                    (status + usize::from(nested)).to_string()
                );
                let color = if status.is_multiple_of(3) {
                    Color::from_srgb8(255, 0, 0, 255)
                } else {
                    Color::from_srgb8(0, 0, 255, 255)
                };
                assert_eq!(tree.style(text).unwrap().background, color);
            }
        }
    }
}

#[test]
fn parked_component_frames_replay_external_inputs_and_recover_from_failed_activation() {
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly offset: Int
component StatusBadge(status: Int, extra: Int) {
    computed bonus: Int = offset + 1
    let number = status + extra + bonus
    row(h: 20px) { text(f"{number}"); frame(w: 8px) }
}
component OrderItem(order: Int) {
    let value = order * 2
    StatusBadge(status: value, extra: offset)
}
export component Main() {
    scroll_view &list(w: 100px, h: 40px) {
        for order in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            OrderItem(order: order)
        }
    }
}"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 500, 2)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let offset = store.path("offset");
    assert!(store.set(offset, UiValue::I64(1)));
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_virtual_adapters(&adapters)
                .with_extern_paths(&[offset]),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let spare = tree.children(list)[1];
    let text = tree.children(spare)[0];
    let last = mount.node_index(tree.children(spare)[1]).unwrap();
    let frames = mount.bundle.virtual_windows["rows"][0].rows[1]
        .frames
        .clone();
    assert_eq!(frames.len(), 3);
    recycle_rows(&mut mount, &mut tree, &mut store, snapshot(2, 500, 1));
    assert_eq!(mount.bundle.parked_frames, frames.clone().collect());
    assert!(store.set(offset, UiValue::I64(10)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(text).unwrap().as_str(), "");
    let plan = stage_rows(
        &mut mount,
        &mut tree,
        &mut store,
        window_snapshot(3, 500, 50..52),
    );
    assert!(matches!(plan, Some(PreparedBundleUpdate::Window(_))));
    mount.bundle.nodes[last].detach_properties();
    let name = std::mem::replace(
        &mut mount.bundle.nodes[last].props[0].binding.name,
        u32::MAX,
    );
    assert!(mount.publish_update(&mut tree, &mut store, plan).is_err());
    mount.bundle.nodes[last].props[0].binding.name = name;
    assert_eq!(mount.bundle.parked_frames, frames.clone().collect());
    assert!(
        frames
            .clone()
            .all(|i| mount.bundle.instances[i].parameters.is_empty())
    );
    assert_eq!(tree.text_content(text).unwrap().as_str(), "");
    assert_eq!(
        tree.text_content(tree.children(tree.children(list)[0])[0])
            .unwrap()
            .as_str(),
        "21"
    );
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(mount.bundle.parked_frames.is_empty());
    assert_eq!(
        mount.bundle.virtual_windows["rows"][0].rows[1].frames,
        frames
    );
    assert_eq!(tree.children(list)[1], spare);
    assert_eq!(tree.text_content(text).unwrap().as_str(), "123");
    recycle_rows(
        &mut mount,
        &mut tree,
        &mut store,
        window_snapshot(4, 500, 60..62),
    );
    assert_eq!(tree.text_content(text).unwrap().as_str(), "143");
    recycle_rows(
        &mut mount,
        &mut tree,
        &mut store,
        window_snapshot(5, 500, 60..61),
    );
    assert!(store.set(offset, UiValue::I64(20)));
    mount.flush(&mut tree, &mut store).unwrap();
    recycle_rows(
        &mut mount,
        &mut tree,
        &mut store,
        window_snapshot(6, 500, 70..72),
    );
    assert_eq!(tree.children(list)[1], spare);
    assert_eq!(tree.text_content(text).unwrap().as_str(), "183");
}

#[test]
fn outer_adapter_guard_preserves_row_slots_across_rebind_and_parking() {
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>?
export component Main() {
    scroll_view &list(w: 100px, h: 40px) {
        if let window = rows {
            for item in @virtual(window, extent: 20px, capacity: 2, overscan: 0) {
                text(f"{item}")
            }
        }
    }
}"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 10, 2)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let slots = tree.children(list).to_vec();
    recycle_rows(
        &mut mount,
        &mut tree,
        &mut store,
        window_snapshot(2, 10, 3..4),
    );
    assert_eq!(tree.text_content(slots[0]).unwrap().as_str(), "3");
    assert_eq!(mount.bundle.parked_frames.len(), 1);
    recycle_rows(
        &mut mount,
        &mut tree,
        &mut store,
        window_snapshot(3, 10, 5..7),
    );
    assert_eq!(tree.children(list), slots);
    assert!(mount.bundle.parked_frames.is_empty());
    assert_eq!(tree.text_content(slots[0]).unwrap().as_str(), "5");
    assert_eq!(tree.text_content(slots[1]).unwrap().as_str(), "6");
}

#[test]
fn component_rows_with_structure_or_local_state_require_staging() {
    for body in [
        r#"if order == 0 { text("first") } else { text("next") }"#,
        r#"state saved: Int = order
        text(f"{saved}")"#,
    ] {
        let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
component OrderItem(order: Int) {
    BODY
}
export component Main() {
    scroll_view &list(w: 100px, h: 20px) {
        for order in @virtual(rows, extent: 20px, capacity: 1, overscan: 0) {
            OrderItem(order: order)
        }
    }
}"#
        .replace("BODY", body);
        let image = FretBundle::compile_single_module(&source).unwrap();
        let mut adapters = VirtualAdapters::default();
        adapters.insert("rows", snapshot(1, 2, 1)).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = image
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_virtual_adapters(&adapters),
            )
            .unwrap();
        let plan = stage_rows(
            &mut mount,
            &mut tree,
            &mut store,
            window_snapshot(2, 2, 1..2),
        );
        assert!(
            matches!(plan, Some(PreparedBundleUpdate::Structure(_))),
            "{body}"
        );
        mount.publish_update(&mut tree, &mut store, plan).unwrap();
        let list = mount.named_node("list").unwrap();
        let label = tree.children(list)[0];
        assert_eq!(
            tree.text_content(label).unwrap().as_str(),
            if body.starts_with("if") { "next" } else { "1" }
        );
    }
}

#[test]
fn component_row_rechecks_focus_before_publishing_a_rebind() {
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
component OrderItem(order: Int) {
    button(focusable: true, h: 20px) { text(f"{order}") }
}
export component Main() {
    scroll_view &list(w: 100px, h: 20px) {
        for order in @virtual(rows, extent: 20px, capacity: 1, overscan: 0) {
            OrderItem(order: order)
        }
    }
}"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 2, 1)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let button = tree.children(mount.named_node("list").unwrap())[0];
    let occupant = tree.occupant_id(button).unwrap();
    let plan = stage_rows(
        &mut mount,
        &mut tree,
        &mut store,
        window_snapshot(2, 2, 1..2),
    );
    assert!(matches!(plan, Some(PreparedBundleUpdate::Window(_))));
    assert!(tree.set_focus_in(mount.root(), button));
    assert!(mount.publish_update(&mut tree, &mut store, plan).is_err());
    assert_eq!(tree.focused(), Some(button));
    assert!(occupant.is_live_in(&tree));
    assert_eq!(
        tree.text_content(tree.children(button)[0])
            .unwrap()
            .as_str(),
        "0"
    );
    assert!(mount.bundle.parked_frames.is_empty());
    let fallback = mount
        .prepare_bundle_structure(
            &mut tree,
            &mut store,
            Some(mount.requested_adapters()),
            None,
            Default::default(),
        )
        .unwrap();
    assert!(matches!(fallback, Some(PreparedBundleUpdate::Structure(_))));
}

#[test]
fn deep_window_keeps_scene_origin_with_parked_roots() {
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 100px, h: 800px) {
        for item in @virtual(rows, extent: 20px, capacity: 39, overscan: 0) { row(h: 20px) }
    }
}"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 8000, 39)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([100., 800.]));
    tree.layout(layout());
    let origin = [0., 131_072.];
    assert!(tree.set_scroll_offset(list, [0., 131_072.]));
    mount.flush(&mut tree, &mut store).unwrap();
    // The setter reports a change only if the published origin differed.
    assert!(!tree.set_scroll_scene_origin(list, origin));
    for (revision, count) in [(2, 38), (3, 39), (4, 38)] {
        mount
            .set_virtual_adapter(
                &mut tree,
                &mut store,
                "rows",
                snapshot(revision, 8000, count),
            )
            .unwrap();
        tree.layout(layout());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(list).len(), 39);
        assert!(!tree.set_scroll_scene_origin(list, origin));
    }
    let spare = tree.children(list)[38];
    mount.take_control_delta();
    let plan = mount
        .prepare_bundle_structure(
            &mut tree,
            &mut store,
            None,
            None,
            BundleReconcile {
                force: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        matches!(&plan, Some(PreparedBundleUpdate::Structure(reload)) if reload.plan.scoped.is_none())
    );
    mount.publish_update(&mut tree, &mut store, plan).unwrap();
    assert!(!mount.take_control_delta().removed.contains(&spare));
    assert!(tree.kind(spare).is_none());
    assert!(mount.bundle.parked_frames.is_empty());
    assert!(mount.bundle.virtual_spares.is_empty());
}

#[test]
fn failed_activation_discards_partial_projection_and_can_retry() {
    let mut fs = fret_compiler::MemoryPackageFs::new();
    fs.insert_text("fret.toml", "[package]\nname='rows'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[assets]\ninclude=['assets/*']\n");
    fs.insert_bytes(
        "assets/sample.png",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x10\0\0\0\x10".to_vec(),
    );
    fs.insert_text(
        "main.fret",
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 100px, h: 40px) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            row(h: 20px, opacity: 0.4, draggable: true, drag_kind: 17, drag_handle: 1,
                bg_image: { src: asset("assets/sample.png") }) {
                text(f"{item}")
                frame(w: 8px)
            }
        }
    }
}"#,
    );
    let image = FretBundle::compile_package(&fs, "", None, &Default::default()).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 2, 2)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_virtual_adapters(&adapters)
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let spare = tree.children(list)[1];
    let text = tree.children(spare)[0];
    let last = tree.children(spare)[1];
    let index = mount.node_index(last).unwrap();
    let frame = mount.bundle.nodes[index].instance;
    assert!(mount.bundle.lifecycle.tables.drag.contains_key(&spare));
    assert!(
        mount
            .bundle
            .lifecycle
            .tables
            .published_textures
            .contains_key(&spare)
    );
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(2, 2, 1))
        .unwrap();
    assert!(mount.bundle.parked_frames.contains(&frame));
    mount.take_control_delta();
    mount
        .stage_virtual_adapter("rows", snapshot(3, 2, 2))
        .unwrap();
    let plan = mount
        .prepare_bundle_structure(
            &mut tree,
            &mut store,
            Some(mount.requested_adapters()),
            None,
            Default::default(),
        )
        .unwrap();
    assert!(matches!(plan, Some(PreparedBundleUpdate::Window(_))));
    // Fail the final binding after its siblings have published text and resources.
    mount.bundle.nodes[index].detach_properties();
    let name = std::mem::replace(
        &mut mount.bundle.nodes[index].props[0].binding.name,
        u32::MAX,
    );
    assert!(mount.publish_update(&mut tree, &mut store, plan).is_err());
    mount.bundle.nodes[index].props[0].binding.name = name;
    assert_eq!(tree.effective_layout_display(spare), Some(Display::None));
    assert_eq!(tree.style(spare).unwrap().opacity, 1.0);
    assert_eq!(tree.text_content(text).unwrap().as_str(), "");
    assert!(mount.bundle.instances[frame].parameters.is_empty());
    let delta = mount.take_control_delta();
    for id in [spare, text, last] {
        assert!(!mount.is_live_node(id));
        assert!(!delta.spawned.contains(&id));
        assert!(!delta.removed.contains(&id));
        assert_eq!(mount.bundle.lifecycle.tables.entries_for(id).count(), 0);
    }
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(mount.is_live_node(spare));
    assert_eq!(tree.text_content(text).unwrap().as_str(), "1");
    assert!(mount.bundle.lifecycle.tables.drag.contains_key(&spare));
    assert!(
        mount
            .bundle
            .lifecycle
            .tables
            .published_textures
            .contains_key(&spare)
    );
}

#[test]
fn presentation_names_are_cleared_when_the_guard_turns_off() {
    let source = r#"@fret(1)
extern readonly enabled: Bool
extern readonly family: String
extern readonly alternate: String
export component Main() {
    text &label("hello") { when enabled { font_family: family; lang: "en" } }
}"#;
    let first = FretBundle::compile_single_module(source).unwrap();
    let next = FretBundle::compile_single_module(
        &source.replace("font_family: family", "font_family: alternate"),
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [
        store.path("enabled"),
        store.path("family"),
        store.path("alternate"),
    ];
    assert!(store.set(paths[1], "Before".into()));
    assert!(store.set(paths[2], "After".into()));
    assert!(store.set(paths[0], false.into()));
    let options = || BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = first
        .mount("Main", &mut tree, &mut store, options())
        .unwrap();
    let label = mount.named_node("label").unwrap();
    let initial = tree.node_typography_slots(label);
    assert!(store.set(paths[0], true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let before = tree.node_typography_slots(label);
    let plan = mount
        .prepare_replacement(
            &next,
            "Main",
            &mut tree,
            &mut store,
            options(),
            Default::default(),
        )
        .unwrap();
    assert!(matches!(plan, PreparedBundleUpdate::Presentation(_)));
    mount
        .publish_update(&mut tree, &mut store, Some(plan))
        .unwrap();
    assert_eq!(tree.effective_font_family(label), Some("After"));
    assert_ne!(tree.node_typography_slots(label), before);
    assert_ne!(tree.node_typography_slots(label), initial);
    assert!(store.set(paths[0], false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.node_typography_slots(label), initial);
    assert!(tree.effective_font_family(label).is_none());
}

#[test]
fn inline_direction_and_guarded_states_feed_skin_responses() {
    use fret_core::PseudoState;
    use fret_render::Color;
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
skin RtlBadge(c: Color) { border_color: c; when .hover { bg: c } }
skin SetLtr { direction: .ltr }
skin Choice { when .hover { opacity: 0.25 } }
skin Mark(c: Color) { when .disabled { bg: c } }
export component Main() {
    col {
        row &badge(skin: RtlBadge(c: .rtl ? #ff0000 : #0000ff), direction: .rtl)
        col(direction: .rtl) {
            row &skin_ltr(skin: [RtlBadge(c: .rtl ? #ff0000 : #0000ff), SetLtr])
        }
        row &choice(direction: .rtl) { when .rtl { skin: Choice } }
        row &mark(skin: Mark(c: .selected ? #00ff00 : #ff0000)) { when .hover { selected: true; disabled: true } }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [badge, skin_ltr, choice, mark] =
        ["badge", "skin_ltr", "choice", "mark"].map(|name| mount.named_node(name).unwrap());
    assert_eq!(
        tree.style(badge).unwrap().border_color,
        Color::from_srgb8(255, 0, 0, 255)
    );
    for node in [badge, skin_ltr, choice, mark] {
        tree.set_pseudo_state(node, PseudoState::HOVERED, true);
    }
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.style(badge).unwrap().background,
        Color::from_srgb8(255, 0, 0, 255)
    );
    assert_eq!(
        tree.style(skin_ltr).unwrap().background,
        Color::from_srgb8(0, 0, 255, 255)
    );
    assert_eq!(tree.style(choice).unwrap().opacity, 0.25);
    assert_eq!(
        tree.style(mark).unwrap().background,
        Color::from_srgb8(0, 255, 0, 255)
    );
}

#[test]
fn parked_and_swapped_rows_stop_watching_retired_keys() {
    for eager in [false, true] {
        let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly levels: KeyedTable<Int, Number>
export component Main() {
    scroll_view &list(w: 100px, h: 40px) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            row(h: 20px, opacity: lookup(levels, item) ?? 1.0)
        }
    }
}"#;
        let source = if eager {
            source.replace("VirtualAdapter<Int>", "List<Int>").replace(
                "@virtual(rows, extent: 20px, capacity: 2, overscan: 0)",
                "rows key item",
            )
        } else {
            source.to_owned()
        };
        let image = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let rows = store.path("rows");
        let levels = store.path("levels");
        let table = store.create_keyed_table();
        store.set_keyed_table(levels, table).unwrap();
        let mut adapters = VirtualAdapters::default();
        let paths = if eager {
            assert!(store.set(rows, int_items(&[0])));
            vec![rows, levels]
        } else {
            adapters.insert("rows", snapshot(1, 2, 2)).unwrap();
            vec![levels]
        };
        let mut mount = image
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&paths)
                    .with_virtual_adapters(&adapters),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        if eager {
            assert!(store.set(rows, int_items(&[0, 1])));
            mount.flush(&mut tree, &mut store).unwrap();
        }
        let slot = tree.children(list)[1];
        if eager {
            assert!(store.set(rows, int_items(&[0, 2])));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.children(list)[1], slot);
        } else {
            mount
                .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(2, 2, 1))
                .unwrap();
            assert!(!mount.is_live_node(slot));
            assert_eq!(mount.last_flush_node_count(), 0);
        }
        store
            .upsert_keyed_entry(table, 1i64.into(), UiValue::F64(0.5))
            .unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), 0, "eager={eager}");
        if !eager {
            mount
                .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(3, 2, 2))
                .unwrap();
            assert_eq!(tree.style(slot).unwrap().opacity, 0.5);
        }
        let active = if eager { 2i64 } else { 1 };
        store
            .upsert_keyed_entry(table, active.into(), UiValue::F64(0.25))
            .unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(slot).unwrap().opacity, 0.25);
    }
}

#[test]
fn full_window_growth_links_nested_editors_and_display_contents_spacers() {
    use fret_core::layout::AxisSizing;
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly locked: Bool
extern readonly flat: Bool
export component Main() {
    scroll_view &list(w: 100px, h: 40px) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            row(h: 20px) {
                frame(opacity: 1.0) @visual_from(&wrapper, .disabled, .readonly, .invalid) {
                    when .readonly { opacity: 0.4 }
                }
                col &wrapper { text_input(value: "hello", readonly: locked) }
                col(display: flat ? .contents : .auto) { spacer }
            }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("locked"), store.path("flat")];
    assert!(store.set(paths[0], true.into()));
    assert!(store.set(paths[1], true.into()));
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 2, 1)).unwrap();
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    mount
        .stage_virtual_adapter("rows", snapshot(2, 2, 2))
        .unwrap();
    let plan = mount
        .prepare_bundle_structure(
            &mut tree,
            &mut store,
            Some(mount.requested_adapters()),
            None,
            Default::default(),
        )
        .unwrap();
    assert!(
        matches!(&plan, Some(PreparedBundleUpdate::Structure(reload)) if reload.plan.window_nodes.is_some())
    );
    mount.publish_update(&mut tree, &mut store, plan).unwrap();
    let row = tree.children(mount.named_node("list").unwrap())[1];
    let [mirror, wrapper, parent] = tree.children(row) else {
        panic!()
    };
    let (mirror, editor, spacer) = (
        *mirror,
        tree.children(*wrapper)[0],
        tree.children(*parent)[0],
    );
    assert_eq!(
        mount.bundle.nodes[mount.node_index(mirror).unwrap()].visual_sources[0].editor,
        Some(editor)
    );
    assert_eq!(tree.style(spacer).unwrap().w, Some(AxisSizing::Fr(1.)));
    assert_eq!(tree.style(mirror).unwrap().opacity, 0.4);
    for locked in [false, true] {
        tree.clear_dirty();
        assert!(store.set(paths[0], locked.into()));
        assert!(store.set(paths[1], locked.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(mirror).unwrap().opacity,
            if locked { 0.4 } else { 1. }
        );
        let style = tree.style(spacer).unwrap();
        assert_eq!(
            if locked { style.w } else { style.h },
            Some(AxisSizing::Fr(1.))
        );
    }
}

fn mount_int_window(body: &str, count: usize) -> (MountedBundle, UiTree, DataStore, NodeId) {
    let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>?
component Item(value: Int) {
    BODY
}
export component Main() {
    scroll_view &list(w: 160px, h: 40px) {
        if let window = rows {
            for item in @virtual(window, extent: 20px, capacity: 32, overscan: 0) {
                Item(value: item)
            }
        }
    }
}"#
    .replace("BODY", body);
    let image = FretBundle::compile_single_module(&source).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 32, count)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    (mount, tree, store, list)
}

fn check_structural_window(body: &str, split: bool) {
    let (mut mount, mut tree, mut store, list) = mount_int_window(body, 2);
    if split {
        let program = &mount.bundle.program;
        assert!(
            (0..)
                .map_while(|id| program.dag(id).map(|_| id))
                .any(|id| !mount.bundle.rom.split_lets(program, id).is_empty())
        );
    }
    for (revision, range) in [(1, 0..2), (2, 3..5), (3, 3..4), (4, 4..6)] {
        if revision > 1 {
            let plan = stage_rows(
                &mut mount,
                &mut tree,
                &mut store,
                window_snapshot(revision, 32, range.clone()),
            );
            assert!(
                matches!(plan, Some(PreparedBundleUpdate::Structure(_))),
                "{revision}"
            );
            mount.publish_update(&mut tree, &mut store, plan).unwrap();
        }
        tree.layout(LayoutPass::new(ViewportMetrics::new([160., 40.])));
        mount.flush(&mut tree, &mut store).unwrap();
        let window = &mount.bundle.virtual_windows["rows"][0];
        assert_eq!(window.rows.len(), range.len());
        for (row, index) in window.rows.iter().zip(range) {
            assert!(
                mount
                    .bundle
                    .structural_virtual_rows
                    .range(row.frames.clone())
                    .next()
                    .is_some()
            );
            let label = mount
                .bundle
                .nodes
                .range(row.nodes.clone())
                .find_map(|n| tree.text_content(n.node))
                .unwrap();
            assert_eq!(
                label.as_str(),
                if index % 2 == 0 { "even" } else { "odd" },
                "{revision}/{index}"
            );
        }
        assert_eq!(tree.children(list).len(), window.rows.len());
    }
}

#[test]
fn split_let_match_rechecks_the_branch_on_rebind_and_reactivation() {
    use std::fmt::Write as _;
    let mut body = String::from("computed even: Bool {\nlet step_0 = value\n");
    for i in 1..=256 {
        writeln!(body, "let step_{i} = step_{} + 1", i - 1).unwrap();
    }
    body.push_str(
        r#"step_256 % 2 == 0
    }
    match even {
        true => { text("even") }
        false => { text("odd") }
    }"#,
    );
    check_structural_window(&body, true);
}

#[test]
fn container_if_rechecks_the_branch_on_rebind_and_reactivation() {
    check_structural_window(
        r#"row(h: 20px) {
        col(w: value % 2 == 0 ? 120px : 60px, h: 20px) @container(axis: .inline) {
            if container.w > 100px { text("even") } else { text("odd") }
        }
    }"#,
        false,
    );
}

#[test]
fn overflowing_offscreen_extents_leave_the_committed_window_intact() {
    let (mut mount, mut tree, mut store, list) = mount_int_window(r#"text(f"{value}")"#, 1);
    let root = tree.children(list)[0];
    let occupant = tree.occupant_id(root).unwrap();
    let key = mount.virtual_row(&tree, root).unwrap().2.clone();
    let revision = mount.bundle.virtual_revisions["rows"];
    let next = VirtualAdapterSnapshot::new(
        2,
        2,
        (5..8)
            .map(|i| (crate::ValueKey::U64(i), UiValue::I64(i as i64)))
            .collect(),
        0..1,
        VirtualRowSize::Measured([20., f32::MAX, f32::MAX].into()),
    )
    .unwrap();
    let error = mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", next)
        .unwrap_err();
    assert!(
        matches!(
            error,
            BundleError::VirtualAdapter(crate::patch::VirtualAdapterError::InvalidGeometry)
        ),
        "{error:?}"
    );
    assert_eq!(tree.children(list), &[root]);
    assert_eq!(tree.occupant_id(root), Some(occupant));
    assert_eq!(mount.virtual_row(&tree, root), Some(("rows", 1, &key)));
    assert_eq!(mount.bundle.virtual_revisions["rows"], revision);
    let adapter = mount.virtual_viewport_snapshot(list).unwrap();
    assert_eq!((adapter.generation(), adapter.revision()), (1, 1));
    assert_eq!(tree.text_content(root).unwrap().as_str(), "0");
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", window_snapshot(2, 32, 1..2))
        .unwrap();
    assert_eq!(tree.text_content(root).unwrap().as_str(), "1");
}

#[test]
fn warmed_window_shrinks_to_one_and_grows_to_32_without_allocations() {
    let (mut mount, mut tree, mut store, list) = mount_int_window("row(h: 20px)", 32);
    let roots = tree.children(list).to_vec();
    for revision in 2..=17 {
        let count = if revision % 2 == 0 { 1 } else { 32 };
        let next = snapshot(revision, 32, count);
        let allocations = allocation_counter::measure(|| {
            mount
                .set_virtual_adapter(&mut tree, &mut store, "rows", next)
                .unwrap();
        });
        if revision > 5 {
            assert_eq!(allocations.count_total, 0, "{revision}: {allocations:?}");
        }
        assert_eq!(tree.children(list), roots);
        assert_eq!(
            roots
                .iter()
                .filter(|&&root| mount.virtual_row(&tree, root).is_some())
                .count(),
            count
        );
    }
}

#[test]
fn virtual_window_inside_outer_if_let_recycles_with_zero_allocations() {
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>?
export component Main() {
    scroll_view &list(w: 160px, h: 80px) {
        if let window = rows {
            for item in @virtual(window, extent: 20px, capacity: 8, overscan: 0) {
                row(h: 20px) { text(f"Item {item}") }
            }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window_snapshot(1, 64, 0..4))
        .unwrap();
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([160., 80.])));
    // Warm the steady-state recycling path at the same 2-row stride before measuring.
    for step in 1..=6usize {
        let next = window_snapshot(step as u64 + 1, 64, (step * 2)..(step * 2 + 4));
        recycle_rows(&mut mount, &mut tree, &mut store, next);
        tree.layout(LayoutPass::new(ViewportMetrics::new([160., 80.])));
    }
    let next = window_snapshot(99, 64, 14..18);
    let measured = allocation_counter::measure(|| {
        mount.stage_virtual_adapter("rows", next).unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
    });
    assert_eq!(measured.count_total, 0, "{measured:?}");
}

#[test]
fn virtual_rows_with_theme_fonts_and_overridden_clamped_skin_height_recycle_with_zero_allocations()
{
    let image = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly family: String
skin BaseRowSkin {
    h: clamp(max(20dp, 0.8125rem * 1.4), .fit, 64dp)
    pad_y: 0.125rem
    corner_smoothing: 0.6
}
skin OptionSkin {
    ...BaseRowSkin
    when .hover { bg: #222222 }
}
export component Main() {
    scroll_view &list(w: 240px, h: 80px) {
        for item in @virtual(rows, extent: 20px, capacity: 8, overscan: 0) {
            row(skin: OptionSkin, w: 1fr, h: 20px) as export part option: Skin<Paint> {
                text(f"Row {item}", font_family: family, lang: "en-US-x-custom-long-locale")
            }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let family = store.path("family");
    assert!(store.set(family, "CustomLongFontFamilyNameForTest".into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window_snapshot(1, 64, 0..4))
        .unwrap();
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[family])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([240., 80.])));
    for step in 1..=6usize {
        let next = window_snapshot(step as u64 + 1, 64, (step * 2)..(step * 2 + 4));
        recycle_rows(&mut mount, &mut tree, &mut store, next);
        tree.layout(LayoutPass::new(ViewportMetrics::new([240., 80.])));
    }
    let next = window_snapshot(99, 64, 14..18);
    let measured = allocation_counter::measure(|| {
        mount.stage_virtual_adapter("rows", next).unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
    });
    assert_eq!(measured.count_total, 0, "{measured:?}");
    let feedback = allocation_counter::measure(|| {
        mount.flush(&mut tree, &mut store).unwrap();
    });
    assert_eq!(feedback.count_total, 0, "{feedback:?}");
}
