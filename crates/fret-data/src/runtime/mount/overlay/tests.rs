use std::{ops::Range, sync::Arc};

use fret_core::layout::{LayoutPass, ViewportMetrics};

use super::*;
use crate::{
    UiValue,
    patch::{
        VirtualAdapterError, VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow,
        VirtualKeyOracle, VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
    },
    runtime::{BundleMountOptions, FretBundle},
};

#[derive(Debug)]
struct RowKeys {
    revision: VirtualRevision,
    text: bool,
    delayed: bool,
}

impl VirtualKeyOracle for RowKeys {
    fn revision(&self) -> VirtualRevision {
        self.revision
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.revision, VirtualAxis::Row));
        Ok((index < 100 && (!self.delayed || index != 80)).then(|| {
            if self.text {
                ValueKey::Str(format!("row-{index}").into())
            } else {
                ValueKey::I64(index as i64)
            }
        }))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.revision, VirtualAxis::Row));
        Ok(match key {
            ValueKey::I64(key) if (0..100).contains(key) => Some(*key as usize),
            ValueKey::Str(key) => key
                .strip_prefix("row-")
                .and_then(|index| index.parse::<usize>().ok())
                .filter(|&index| self.text && index < 100 && (!self.delayed || index != 80)),
            _ => None,
        })
    }
}

fn window(generation: u64, revision: u64, visible: Range<usize>) -> VirtualWindowSnapshot {
    keyed_window(generation, revision, visible, false, false, 20.0)
}

fn keyed_window(
    generation: u64,
    revision: u64,
    visible: Range<usize>,
    text: bool,
    delayed: bool,
    height: f32,
) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation,
        revision,
    };
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(RowKeys {
            revision,
            text,
            delayed,
        }),
        VirtualAxisWindow {
            count: 100,
            visible: visible.clone(),
            sticky: Vec::new(),
            pinned: Vec::new(),
            sizes: VirtualAxisSize::Fixed(height),
        },
        None,
        visible.map(|row| VirtualWindowItem {
            row,
            column: None,
            value: UiValue::I64(row as i64),
            fields: Vec::new(),
        }),
    )
    .unwrap()
}

#[test]
fn virtual_row_reveal_keeps_the_viewport_inside_an_oversized_row() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 100px, h: 100px) {
        for item in @virtual(rows, extent: 300px, capacity: 2, overscan: 0) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", keyed_window(1, 1, 0..2, false, false, 300.0))
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                virtual_adapters: Some(&adapters),
                ..Default::default()
            },
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 100.0])));
    for (current, expected) in [(400.0, 400.0), (200.0, 300.0), (550.0, 500.0)] {
        assert!(tree.set_scroll_offset(list, [0.0, current]));
        mount
            .virtual_row_reveal(&tree, list, &ValueKey::I64(1))
            .unwrap()
            .scroll(&mut tree, list);
        assert_eq!(tree.scroll_offset_f64(list), [0.0, expected]);
    }
}

fn text_reveal(delayed: bool) -> (UiTree, DataStore, MountedBundle, NodeId) {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 100px, h: 40px, ensure_visible_key: "row-80") {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", keyed_window(1, 1, 0..2, true, delayed, 20.0))
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions {
                virtual_adapters: Some(&adapters),
                ..Default::default()
            },
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 40.0])));
    mount.flush(&mut tree, &mut store).unwrap();
    (tree, store, mount, list)
}

#[test]
fn user_scroll_cancels_search_before_a_delayed_key_arrives() {
    let (mut tree, mut store, mut mount, list) = text_reveal(true);
    assert!(matches!(
        mount.bundle.lifecycle.tables.scroll_reveals[&list].stage,
        RevealStage::Search(Some(_))
    ));
    assert!(tree.set_scroll_offset(list, [0.0, 20.0]));
    assert!(tree.set_scroll_offset(list, [0.0, 0.0]));
    mount
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            keyed_window(1, 2, 0..2, true, false, 20.0),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 40.0])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 0.0]);
    assert!(matches!(
        mount.bundle.lifecycle.tables.scroll_reveals[&list].stage,
        RevealStage::Done
    ));
}

#[test]
fn steady_text_key_wait_allocates_nothing_and_releases_scroll_without_provider_progress() {
    let (mut tree, store, mut mount, list) = text_reveal(false);
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 1580.0]);
    assert!(mount.bundle.lifecycle.tables.scroll_reveals[&list].owns_scroll(&tree));
    let allocations = allocation_counter::measure(|| {
        for _ in 1..REVEAL_WAIT_REFRESHES {
            mount.refresh_scroll_reveals(&mut tree, &store);
            assert!(mount.bundle.lifecycle.tables.scroll_reveals[&list].owns_scroll(&tree));
        }
        mount.refresh_scroll_reveals(&mut tree, &store);
    });
    assert_eq!(allocations.count_total, 0);
    assert!(matches!(
        mount.bundle.lifecycle.tables.scroll_reveals[&list].stage,
        RevealStage::Done
    ));
    assert!(!mount.bundle.lifecycle.tables.scroll_reveals[&list].owns_scroll(&tree));
    assert!(tree.compensate_prepend(list, [0.0, -20.0]));
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 1560.0]);
}

#[test]
fn virtual_reveal_waits_for_layout_and_adapter_and_honors_interruption() {
    for interruption in [None, Some("scroll"), Some("generation"), Some("request")] {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly target: Int
export component Main() {
    scroll_view &list(w: 100px, h: 40px, ensure_visible_key: target) {
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) { text(f"{item}") }
    }
}
"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let target = store.path("target");
        assert!(store.set(target, 80_i64.into()));
        let mut adapters = VirtualAdapters::default();
        adapters.insert("rows", window(1, 1, 0..2)).unwrap();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions {
                    extern_paths: &[target],
                    virtual_adapters: Some(&adapters),
                    ..Default::default()
                },
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        let layout =
            |tree: &mut UiTree| tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 40.0])));
        assert_eq!(tree.scroll_offset_f64(list), [0.0; 2]);
        for _ in 0..4 {
            layout(&mut tree);
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.scroll_offset_f64(list), [0.0, 1580.0]);
            assert!(matches!(
                mount.bundle.lifecycle.tables.scroll_reveals[&list].stage,
                RevealStage::Waiting { remaining: 1, .. }
            ));
        }
        if interruption == Some("scroll") {
            assert!(tree.set_scroll_offset(list, [0.0, 20.0]));
        }
        if interruption == Some("request") {
            assert!(store.set(target, 90_i64.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.scroll_offset_f64(list), [0.0, 1780.0]);
        }
        let generation = if interruption == Some("generation") {
            2
        } else {
            1
        };
        mount
            .set_virtual_adapter(&mut tree, &mut store, "rows", window(generation, 2, 79..81))
            .unwrap();
        for _ in 0..2 {
            layout(&mut tree);
            mount.flush(&mut tree, &mut store).unwrap();
        }
        let expected = match interruption {
            Some("scroll") => 20.0,
            Some("request") => 1780.0,
            _ => 1580.0,
        };
        assert_eq!(
            tree.scroll_offset_f64(list),
            [0.0, expected],
            "{interruption:?}"
        );
        if interruption == Some("request") {
            assert!(matches!(
                mount.bundle.lifecycle.tables.scroll_reveals[&list].stage,
                RevealStage::Waiting { remaining: 0, .. }
            ));
            mount
                .set_virtual_adapter(&mut tree, &mut store, "rows", window(1, 3, 89..91))
                .unwrap();
            layout(&mut tree);
            mount.flush(&mut tree, &mut store).unwrap();
        }
        assert!(matches!(
            mount.bundle.lifecycle.tables.scroll_reveals[&list].stage,
            RevealStage::Done
        ));
        if interruption.is_none() {
            let row = tree
                .children(list)
                .iter()
                .copied()
                .find(|&id| {
                    tree.text_content(id)
                        .is_some_and(|text| text.as_str() == "80")
                })
                .unwrap();
            let row = tree.visual_bounds(row).unwrap();
            let viewport = tree.scroll_viewport_rect(list).unwrap();
            assert_eq!(row.y + row.height, viewport.y + viewport.height);
        }
    }
}

#[test]
fn keyed_table_virtual_rows_at_120_hz() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly levels: KeyedTable<Int, Number>? = "levels"
export component Main() {
    scroll_view(w: 100px, h: 1280px) {
        for item in @virtual(rows, extent: 20px, capacity: 64, overscan: 0) {
            let level = lookup(levels, item) ?? 1.0
            row(opacity: level, h: 20px)
        }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("levels");
    let table = store.create_keyed_table_with_capacity(128);
    store.set_keyed_table(path, table).unwrap();
    let mut adapters = VirtualAdapters::default();
    let mut adapter = crate::patch::KeyedVecAdapter::new(
        1,
        (0..256i64).collect(),
        crate::patch::VirtualRowSize::Fixed(20.0),
        |&i| ValueKey::I64(i),
        |&i| Some(UiValue::I64(i)),
    );
    adapter.set_visible(0..64).unwrap();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[path])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 1280.0])));
    mount.flush(&mut tree, &mut store).unwrap();
    let key = ValueKey::I64(5);
    let update = |store: &mut DataStore, v: f64| {
        assert!(
            store
                .upsert_keyed_entry(table, key.clone(), UiValue::F64(v))
                .unwrap()
        )
    };
    update(&mut store, 0.25);
    mount.flush(&mut tree, &mut store).unwrap();
    let target = mount
        .bundle
        .nodes
        .iter()
        .find(|n| tree.style(n.node).unwrap().opacity == 0.25)
        .unwrap()
        .node;
    assert!(
        (1..=2).contains(&mount.last_flush_node_count()),
        "{}",
        mount.last_flush_node_count()
    );
    let allocations = allocation_counter::measure(|| {
        for frame in 0..120 {
            update(&mut store, if frame % 2 == 0 { 0.5 } else { 0.25 });
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(
                tree.style(target).unwrap().opacity,
                if frame % 2 == 0 { 0.5 } else { 0.25 }
            );
            assert!((1..=2).contains(&mount.last_flush_node_count()));
        }
    });
    assert_eq!(allocations.bytes_total, 0);
    assert!(store.remove_keyed_entry(table, &key).unwrap());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(target).unwrap().opacity, 1.0);
    assert!((1..=2).contains(&mount.last_flush_node_count()));
    for frame in 0..65 {
        update(&mut store, frame as f64 / 100.0);
    }
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 64);
    assert!(store.clear_keyed_table(table).unwrap());
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.last_flush_node_count(), 64);
    // Warm each physical slot once. The tree creates its occupant identity
    // lazily on the first retirement. Measure two more complete rotations.
    for start in 1..=192 {
        tree.begin_frame();
        adapter.set_visible(start..start + 64).unwrap();
        let snapshot = adapter.snapshot().unwrap();
        let allocations = allocation_counter::measure(|| {
            mount
                .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot)
                .unwrap()
        });
        if start > 64 {
            assert_eq!(allocations.bytes_total, 0, "recycling at {start}");
        }
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 1280.0])));
        mount.flush(&mut tree, &mut store).unwrap();
    }
    // An evicted key can only wake occupants that share its bucket.
    use std::hash::BuildHasher;
    let bucket = |i| rustc_hash::FxBuildHasher.hash_one(ValueKey::I64(i)) & 63;
    update(&mut store, 0.25);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        mount.last_flush_node_count(),
        (192..256).filter(|&i| bucket(i) == bucket(5)).count()
    );
    store
        .upsert_keyed_entry(table, ValueKey::I64(200), UiValue::F64(0.375))
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        mount
            .bundle
            .nodes
            .iter()
            .filter(|n| tree.style(n.node).unwrap().opacity == 0.375)
            .count(),
        1
    );
}

#[test]
fn keyed_table_handles_follow_nullable_context_and_rebinding() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
context palette: KeyedTable<String, Number>? = null
extern readonly levels: KeyedTable<String, Number>? = "levels"
component Tile() {
    consume palette as table
    row(opacity: lookup(table, "volume") ?? 0.75)
}
component Group(levels: KeyedTable<String, Number>?) {
    col { provide palette: levels
        Tile()
    }
}
export component Main() { Group(levels: levels) }
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("levels");
    let table = store.create_keyed_table();
    let _ = store.set(path, UiValue::Null);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    let node = mount.bundle.nodes.iter().next_back().unwrap().node;
    assert_eq!(tree.style(node).unwrap().opacity, 0.75);
    let key = ValueKey::Str("volume".into());
    store
        .upsert_keyed_entry(table, key.clone(), UiValue::F64(0.5))
        .unwrap();
    store.set_keyed_table(path, table).unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.5);
    store
        .upsert_keyed_entry(table, key, UiValue::F64(0.25))
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.25);
    assert!(store.drop_keyed_table(table));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.75);
}

fn mount_keyed(source: &str) -> (UiTree, DataStore, MountedBundle, crate::KeyedTableId) {
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("levels");
    let table = store.create_keyed_table();
    store.set_keyed_table(path, table).unwrap();
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    (tree, store, mount, table)
}

#[test]
fn keyed_split_prefix_uses_all_prior_slots_on_first_insert() {
    use std::fmt::Write;
    let mut source = String::from(
        "@fret(1)\nextern readonly levels: KeyedTable<Int, Int>\nexport component Main(seed: Int = 0) {\ncomputed result: Int {\nlet step_0 = seed\n",
    );
    for i in 1..=600 {
        if i == 300 {
            writeln!(source, "let step_300 = lookup(levels, step_299) ?? 0").unwrap();
        } else {
            writeln!(source, "let step_{i} = step_{} + 1", i - 1).unwrap();
        }
    }
    source.push_str("step_600\n}\ntext &display(f\"{result}\")\n}\n");
    let (mut tree, mut store, mut mount, table) = mount_keyed(&source);
    let display = mount.named_node("display").unwrap();
    assert_eq!(tree.text_content(display).unwrap().as_str(), "300");
    assert!(
        (0..)
            .map_while(|i| mount.bundle.program.dag(i))
            .map(|d| d.reg_types.len())
            .sum::<usize>()
            > 512
    );
    store
        .upsert_keyed_entry(table, 299i64.into(), UiValue::I64(12))
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.text_content(display).unwrap().as_str(), "312");
}

#[test]
fn keyed_skin_parameters_capture_the_first_edit_and_replacements() {
    let (mut tree, mut store, mut mount, table) = mount_keyed(
        r#"@fret(1)
extern readonly levels: KeyedTable<Int, Number>
skin MeterSkin(levels: KeyedTable<Int, Number>, id: Int) { opacity: lookup(levels, id) ?? 0.75 }
export component Main() { row &meter(skin: MeterSkin(levels: levels, id: 2)) }
"#,
    );
    let node = mount.named_node("meter").unwrap();
    assert_eq!(tree.style(node).unwrap().opacity, 0.75);
    for value in [0.5, 0.25] {
        store
            .upsert_keyed_entry(table, 2i64.into(), UiValue::F64(value))
            .unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.style(node).unwrap().opacity, value as f32);
    }
}

#[test]
fn keyed_presentation_reload_relinks_constant_keys_and_preserves_pending_edits() {
    let source = r#"@fret(1)
extern readonly levels: KeyedTable<Int, Number>
export component Main() { row &meter(opacity: lookup(levels, 1) ?? 0.75) }
"#;
    let (mut tree, mut store, mut mount, table) = mount_keyed(source);
    let paths = [store.path("levels")];
    let opts = BundleMountOptions::default().with_extern_paths(&paths);
    let next =
        FretBundle::compile_single_module(&source.replace("levels, 1", "levels, 2")).unwrap();
    let prepared = mount
        .prepare_presentation_reload(&next, "Main", &tree, &store, opts)
        .unwrap();
    mount
        .publish_presentation_reload(prepared, &mut tree, &mut store)
        .unwrap();
    store
        .upsert_keyed_entry(table, 2i64.into(), UiValue::F64(0.5))
        .unwrap();
    let old = FretBundle::compile_single_module(source).unwrap();
    assert!(
        mount
            .prepare_presentation_reload(&old, "Main", &tree, &store, opts)
            .is_none()
    );
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.style(mount.named_node("meter").unwrap())
            .unwrap()
            .opacity,
        0.5
    );
}

#[test]
fn keyed_branch_cannot_lose_pending_selection_on_reload() {
    let source = r#"@fret(1)
extern readonly levels: KeyedTable<Int, Number>
export component Main() { col(opacity: 0.5) { if lookup(levels, 1) != null { row &active } } }
"#;
    let (mut tree, mut store, mut mount, table) = mount_keyed(source);
    let paths = [store.path("levels")];
    let opts = BundleMountOptions::default().with_extern_paths(&paths);
    let next = FretBundle::compile_single_module(&source.replace("opacity: 0.5", "opacity: 0.25"))
        .unwrap();
    assert!(mount.named_node("active").is_none());
    store
        .upsert_keyed_entry(table, 1i64.into(), UiValue::F64(0.5))
        .unwrap();
    assert!(
        mount
            .prepare_presentation_reload(&next, "Main", &tree, &store, opts)
            .is_none()
    );
    mount
        .reload(&next, "Main", &mut tree, &mut store, opts)
        .unwrap();
    assert!(mount.named_node("active").is_some());
}

#[test]
fn keyed_container_layout_recaptures_nested_keys() {
    let (mut tree, mut store, mut mount, table) = mount_keyed(
        r#"@fret(1)
extern readonly levels: KeyedTable<Int, Int>
export component Main() {
    col(w: 200px, h: 100px) @container(axis: .inline) {
        frame &meter(w: 10px, h: 20px) {
            when container.w > 100px { w: 1px * (lookup(levels, lookup(levels, 1) ?? 2) ?? 30) }
        }
    }
}
"#,
    );
    let node = mount.named_node("meter").unwrap();
    for (key, value, width) in [(2, 40, 40.), (1, 3, 30.), (3, 60, 60.)] {
        store
            .upsert_keyed_entry(table, ValueKey::I64(key), UiValue::I64(value))
            .unwrap();
        for _ in 0..3 {
            tree.layout(LayoutPass::new(ViewportMetrics::new([200., 100.])));
            mount.flush(&mut tree, &mut store).unwrap();
        }
        assert_eq!(tree.local_bounds(node).unwrap().width, width);
    }
}

#[test]
fn keyed_scroll_projection_replaces_watches_after_scroll_only_publication() {
    let (mut tree, mut store, mut mount, table) = mount_keyed(
        r#"@fret(1)
extern readonly levels: KeyedTable<Int, Number>
export component Main() {
    stack(w: 100px, h: 100px) @scroll_scope {
        scroll_view &scroll(axis: .y, w: 100px, h: 100px) { frame(w: 100px, h: 300px) }
        frame &meter(w: 20px, h: 20px, opacity: scroll.progress_y > 0.0 ? (lookup(levels, 2) ?? 0.5) : (lookup(levels, 1) ?? 0.25))
    }
}
"#,
    );
    let meter = mount.named_node("meter").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100., 100.])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.set_scroll_offset(mount.named_node("scroll").unwrap(), [0., 100.]));
    mount.flush_scroll_progress(&mut tree, &store).unwrap();
    assert_eq!(tree.style(meter).unwrap().opacity, 0.5);
    store
        .upsert_keyed_entry(table, 2i64.into(), UiValue::F64(0.75))
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.style(meter).unwrap().opacity, 0.75);
}
