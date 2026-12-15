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
    keyed_window(generation, revision, visible, false, false)
}

fn keyed_window(
    generation: u64,
    revision: u64,
    visible: Range<usize>,
    text: bool,
    delayed: bool,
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
            sizes: VirtualAxisSize::Fixed(20.0),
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
        .insert("rows", keyed_window(1, 1, 0..2, true, delayed))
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
        mount.tables.scroll_reveals[&list].stage,
        RevealStage::Search(Some(_))
    ));
    assert!(tree.set_scroll_offset(list, [0.0, 20.0]));
    assert!(tree.set_scroll_offset(list, [0.0, 0.0]));
    mount
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            keyed_window(1, 2, 0..2, true, false),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([100.0, 40.0])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 0.0]);
    assert!(matches!(
        mount.tables.scroll_reveals[&list].stage,
        RevealStage::Done
    ));
}

#[test]
fn steady_text_key_wait_allocates_nothing_and_releases_scroll_without_provider_progress() {
    let (mut tree, store, mut mount, list) = text_reveal(false);
    assert_eq!(tree.scroll_offset_f64(list), [0.0, 1580.0]);
    assert!(mount.tables.scroll_reveals[&list].owns_scroll(&tree));
    let allocations = allocation_counter::measure(|| {
        for _ in 1..REVEAL_WAIT_REFRESHES {
            mount.refresh_scroll_reveals(&mut tree, &store);
            assert!(mount.tables.scroll_reveals[&list].owns_scroll(&tree));
        }
        mount.refresh_scroll_reveals(&mut tree, &store);
    });
    assert_eq!(allocations.count_total, 0);
    assert!(matches!(
        mount.tables.scroll_reveals[&list].stage,
        RevealStage::Done
    ));
    assert!(!mount.tables.scroll_reveals[&list].owns_scroll(&tree));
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
                mount.tables.scroll_reveals[&list].stage,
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
                mount.tables.scroll_reveals[&list].stage,
                RevealStage::Waiting { remaining: 0, .. }
            ));
            mount
                .set_virtual_adapter(&mut tree, &mut store, "rows", window(1, 3, 89..91))
                .unwrap();
            layout(&mut tree);
            mount.flush(&mut tree, &mut store).unwrap();
        }
        assert!(matches!(
            mount.tables.scroll_reveals[&list].stage,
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
