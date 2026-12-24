mod editing;
mod extents;
mod grid;
mod row_pool;
mod scroll;
mod sparse_rows;

use std::{
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use fret_core::{
    NodeId, NodeKind, UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, UiValue, ValueKey,
    blueprint::parse_blueprint_with_tags,
    parse_blueprint,
    patch::{
        CustomTagSpec, MountOptions, MountedBlueprint, VirtualAdapterError, VirtualAdapterSnapshot,
        VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualItemKey,
        VirtualKeyOracle, VirtualRevision, VirtualRowSize, VirtualWindowItem,
        VirtualWindowSnapshot,
    },
    runtime::{BundleError, BundleMountOptions, FretBundle, MountedBundle},
};

#[derive(Debug)]
struct Keys(VirtualRevision, Vec<u64>);

impl VirtualKeyOracle for Keys {
    fn revision(&self) -> VirtualRevision {
        self.0
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok(self.1.get(index).copied().map(ValueKey::U64))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok(self
            .1
            .iter()
            .position(|value| ValueKey::U64(*value) == *key))
    }
}

fn window(
    generation: u64,
    revision: u64,
    keys: Range<u64>,
    visible: Range<usize>,
    sticky: Vec<usize>,
    pinned: Vec<usize>,
) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation,
        revision,
    };
    let keys: Vec<_> = keys.collect();
    let rows = VirtualAxisWindow {
        count: keys.len(),
        visible,
        sticky,
        pinned,
        sizes: VirtualAxisSize::Fixed(20.0),
    };
    let items = keys
        .iter()
        .enumerate()
        .map(|(row, &key)| VirtualWindowItem {
            row,
            column: None,
            value: UiValue::I64(i64::try_from(key).unwrap()),
            fields: vec![],
        });
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(Keys(revision, keys.clone())),
        rows,
        None,
        items,
    )
    .unwrap()
}

fn mount(snapshot: VirtualWindowSnapshot) -> (UiTree, DataStore, MountedBlueprint) {
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = parse_blueprint_with_tags(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    native_viewport &viewport {
        for item, _index in @virtual(rows, extent: 20dp, capacity: 32, overscan: 0) {
            text(f"{item}")
        }
    }
}
"#,
        &[CustomTagSpec::new("native_viewport", &[])],
    )
    .unwrap()
    .compile(&[CustomTagSpec::new("native_viewport", &[])])
    .unwrap()
    .mount_with_virtual_adapters(
        &mut tree,
        &mut store,
        "Main",
        MountOptions::default(),
        adapters,
    )
    .unwrap();
    (tree, store, mounted)
}

fn rows(tree: &UiTree, viewport: NodeId) -> Vec<(u64, NodeId)> {
    tree.children(viewport)
        .iter()
        .filter_map(|&id| Some((tree.text_content(id)?.as_str().parse().unwrap(), id)))
        .collect()
}

fn mount_binary_rows(
    source: &str,
    snapshot: impl Into<VirtualAdapterSnapshot>,
) -> (UiTree, DataStore, MountedBundle) {
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    (tree, store, mounted)
}

#[derive(Debug)]
struct GridKeyTable(VirtualRevision, [Vec<ValueKey>; 2]);

impl VirtualKeyOracle for GridKeyTable {
    fn revision(&self) -> VirtualRevision {
        self.0
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        assert_eq!(revision, self.0);
        Ok(self.1[usize::from(axis == VirtualAxis::Column)]
            .get(index)
            .cloned())
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!(revision, self.0);
        Ok(self.1[usize::from(axis == VirtualAxis::Column)]
            .iter()
            .position(|candidate| candidate == key))
    }
}

fn grid_window(
    revision: u64,
    rows: Vec<ValueKey>,
    columns: Vec<ValueKey>,
    visible_rows: Range<usize>,
    visible_columns: Range<usize>,
) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation: 1,
        revision,
    };
    let axis = |count, visible, size| VirtualAxisWindow {
        count,
        visible,
        sticky: vec![],
        pinned: vec![],
        sizes: VirtualAxisSize::Fixed(size),
    };
    let row_axis = axis(rows.len(), visible_rows, 20.0);
    let column_axis = axis(columns.len(), visible_columns, 40.0);
    let items = (0..rows.len())
        .flat_map(|row| {
            (0..columns.len()).map(move |column| VirtualWindowItem {
                row,
                column: Some(column),
                value: (100 * revision.revision as i64 + (row * 10 + column) as i64).into(),
                fields: vec![],
            })
        })
        .collect::<Vec<_>>();
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(GridKeyTable(revision, [rows, columns])),
        row_axis,
        Some(column_axis),
        items,
    )
    .unwrap()
}
