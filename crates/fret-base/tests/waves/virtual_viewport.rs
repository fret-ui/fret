use std::{ops::Range, sync::Arc};

use fret_base::{
    BaseRuntime, CONTROL_TAGS, VirtualAdapterError, VirtualAdapters, VirtualAxisSize,
    VirtualAxisWindow, VirtualKeyOracle, VirtualRevision, VirtualWindowAxis as VirtualAxis,
    VirtualWindowItem, VirtualWindowSnapshot,
};
use fret_core::{
    UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, UiValue, ValueKey, parse_blueprint, patch::MountOptions, runtime::MountedBundle,
};

#[derive(Debug)]
struct Keys(VirtualRevision);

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
        Ok([7, 8, 9].get(index).copied().map(ValueKey::U64))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok([7, 8, 9]
            .iter()
            .position(|&value| ValueKey::U64(value) == *key))
    }
}

pub(super) fn window(
    revision: u64,
    visible: Range<usize>,
    payloads: Range<usize>,
) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation: 1,
        revision,
    };
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(Keys(revision)),
        VirtualAxisWindow {
            count: 3,
            visible,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(40.0),
        },
        None,
        payloads.map(|row| VirtualWindowItem {
            row,
            column: None,
            value: UiValue::U64(row as u64 + 7),
            fields: vec![],
        }),
    )
    .unwrap()
}

pub(super) fn mount_virtual(source: &str) -> (BaseRuntime, UiTree, DataStore, MountedBundle) {
    let program = parse_blueprint(source)
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", window(1, 0..1, 0..1)).unwrap();
    let mut mount = program
        .mount_with_virtual_adapters(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
            adapters,
        )
        .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime.attach(&mut tree, &mut store, &mount).unwrap();
    runtime.flush(&mut tree, &mut store, &mut mount).unwrap();
    (runtime, tree, store, mount)
}

pub(super) fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));
}

#[test]
fn far_jump_survives_recycling_the_focused_pool_slot() {
    use fret_base::{NodePool, PoolChange, ScrollAlign, ScrollAnchor, SizeModel};
    use fret_core::{FocusMode, NodeKind, NodeStyle, SeatId};
    let axis = fret_base::VirtualAxis::new(10_000, 1, SizeModel::Uniform(24.0)).unwrap();
    for focus_mode in [FocusMode::All, FocusMode::None] {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let owner = tree
            .spawn_child(
                surface,
                NodeKind::Box,
                NodeStyle::default().with(|s| s.focus_mode = focus_mode),
            )
            .unwrap();
        let seat = SeatId::PRIMARY;
        let mut pool = NodePool::<usize>::default();
        let project = |tree: &mut UiTree, pool: &mut NodePool<usize>, index| {
            let offset = axis
                .scroll_to_index(index, ScrollAlign::Start, 0., 240.)
                .unwrap();
            let frame = axis.begin_frame(offset, 240., ScrollAnchor::Start);
            let plan = axis.plan(&frame, 0, &[], &[]);
            pool.reconcile(tree, plan.indices(), |tree, change| {
                if let PoolChange::Bind {
                    key,
                    node,
                    previous,
                } = change
                {
                    if previous.is_none() {
                        tree.append_child(owner, node).unwrap();
                        tree.node_mut(node)
                            .unwrap()
                            .edit_style(|s| s.focus_mode = FocusMode::All)
                            .unwrap();
                    }
                    tree.set_logical_focus_item(node, owner, key.to_string().into(), *key);
                }
            });
            layout(tree);
        };
        project(&mut tree, &mut pool, 0);
        let first = pool.slot_token(&0).unwrap().occupant();
        assert!(tree.set_focus_in(surface, first.node));
        let other = SeatId(7);
        assert!(tree.set_focus_for_seat(surface, other, first.node));
        let other_request = tree
            .request_logical_focus(surface, other, owner, "7421".into())
            .unwrap();
        let request = tree
            .request_logical_focus(surface, seat, owner, "7420".into())
            .unwrap();
        project(&mut tree, &mut pool, 7420);
        assert!(!first.is_live_in(&tree));
        assert!(pool.nodes().any(|id| id == first.node));
        assert_eq!(
            tree.pending_logical_focus(surface, seat, owner),
            Some((request, "7420"))
        );
        assert!(
            tree.take_logical_focus_restores(|id| id == owner)
                .is_empty()
        );
        assert!(!tree.complete_logical_focus(surface, seat, request, first));
        let target = pool.slot_token(&7420).unwrap().occupant();
        assert!(tree.complete_logical_focus(surface, seat, request, target));
        assert_eq!(tree.focused(), Some(target.node));
        assert!(tree.pending_logical_focus(surface, seat, owner).is_none());
        assert_eq!(
            tree.focused_for_seat(other),
            (focus_mode == FocusMode::All).then_some(owner)
        );
        assert_eq!(
            tree.pending_logical_focus(surface, other, owner),
            Some((other_request, "7421"))
        );
        assert!(!tree.complete_logical_focus(surface, other, other_request, target));
        let second = pool.slot_token(&7421).unwrap().occupant();
        assert!(tree.complete_logical_focus(surface, other, other_request, second));
        assert_eq!(tree.focused_for_seat(other), Some(second.node));
        assert_eq!(tree.focused(), Some(target.node));
    }
}

#[test]
fn direct_bundle_keeps_the_focused_option_pinned_across_window_admission() {
    use fret_base::CollectionItem;
    use fret_core::SeatId;
    use fret_data::runtime::{BundleMountOptions, FretBundle};

    let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<u64>
export component Main() {
    listbox &list(w: 140px, h: 120px) {
        scroll_view(w: 140px, h: 120px) @wire(headless::Listbox::Content) as export part content {
            for item in @virtual(rows, extent: 40px, capacity: 2, overscan: 0) {
                row(item_key: item, w: 120px, h: 32px) @wire(headless::Listbox::Option) as export part option
            }
        }
    }
}"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", window(1, 0..1, 0..1)).unwrap();
    let mut mount = FretBundle::compile_single_module(source)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    runtime
        .flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let id = runtime.control(list).unwrap();
    assert!(
        runtime.set_collection_items_by_key(
            &mut tree,
            id,
            [7_u64, 8, 9]
                .into_iter()
                .map(|key| CollectionItem::new_typed(key, key.to_string()))
                .collect()
        )
    );
    layout(&mut tree);
    assert!(tree.set_focus_in(mount.root(), list));
    assert!(runtime.focus_collection_item_by_key(
        &mut tree,
        mount.root(),
        id,
        &7_u64.into(),
        SeatId::PRIMARY
    ));
    let active = |tree: &UiTree| tree.semantic_node(list).unwrap().active_descendant.unwrap();
    let option = active(&tree);
    let lease = mount.virtual_row_lease_for_node(&tree, option).unwrap();
    for (revision, payloads, accepted) in [(2, 1..2, false), (3, 0..2, true)] {
        assert!(
            runtime
                .stage_collection_window(
                    &tree,
                    &mut mount,
                    id,
                    "rows",
                    window(revision, 1..2, payloads)
                )
                .unwrap()
        );
        let result = runtime.flush_bundle(&mut tree, &mut store, &mut mount);
        assert_eq!(result.is_ok(), accepted, "{result:?}");
        assert_eq!(active(&tree), option);
        assert!(mount.accepts_virtual_row_lease(&tree, lease));
    }
}
