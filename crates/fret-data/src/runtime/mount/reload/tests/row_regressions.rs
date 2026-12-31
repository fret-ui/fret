use super::*;
use crate::patch::{VirtualAdapterSnapshot, VirtualRowSize};
use fret_core::layout::{Display, LayoutPass, ViewportMetrics};

fn snapshot(revision: u64, total: usize, count: usize) -> VirtualAdapterSnapshot {
    VirtualAdapterSnapshot::new(
        1,
        revision,
        (0..total)
            .map(|i| (crate::ValueKey::U64(i as u64), UiValue::I64(i as i64)))
            .collect(),
        0..count,
        VirtualRowSize::Fixed(20.),
    )
    .unwrap()
    .with_order_revision(1)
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
