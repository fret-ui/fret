use std::sync::Arc;

use fret_core::{ChangeSource, CommitPolicy, EditMode, EditPhase, UiTree, ValueEdit};
use fret_data::{
    DataStore, UiValue, ValueKey,
    expr::PathAccess,
    parse_blueprint,
    patch::{
        MountOptions, VirtualAdapterError, VirtualAdapters, VirtualAxis, VirtualAxisSize,
        VirtualAxisWindow, VirtualFieldSource, VirtualItemKey, VirtualKeyOracle, VirtualRegion,
        VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
    },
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
        assert_eq!(revision, self.0);
        let key = if axis == VirtualAxis::Row { 10 } else { 20 };
        Ok((index == 0).then_some(ValueKey::U64(key)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        Ok((self.key_at(revision, axis, 0)?.as_ref() == Some(key)).then_some(0))
    }
}

#[test]
fn virtual_row_and_cell_credentials_follow_the_published_window_and_revoke_on_rebind() {
    for grid in [false, true] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let label = store.path("label");
        assert!(store.set(label, "Initial".into()));
        let mut adapters = VirtualAdapters::default();
        let snapshot = |store: &DataStore, generation| {
            let revision = VirtualRevision {
                generation,
                revision: 1,
            };
            let axis = VirtualAxisWindow {
                count: 1,
                visible: 0..1,
                sticky: vec![],
                pinned: vec![],
                sizes: VirtualAxisSize::Fixed(20.0),
            };
            VirtualWindowSnapshot::new(
                revision,
                Arc::new(Keys(revision)),
                axis.clone(),
                grid.then_some(axis),
                [VirtualWindowItem {
                    row: 0,
                    column: grid.then_some(0),
                    value: UiValue::I64(1),
                    fields: vec![
                        VirtualFieldSource::new(
                            store,
                            "label",
                            PathAccess::whole(label),
                            generation,
                        )
                        .unwrap(),
                    ],
                }],
            )
            .unwrap()
        };
        adapters.insert("rows", snapshot(&store, 1)).unwrap();
        let extent = if grid {
            "row_extent: 20px, col_extent: 20px, rows: 1, cols: 1"
        } else {
            "extent: 20px"
        };
        let source = format!(
            r#"@fret(1)
extern label: String
extern readonly rows: VirtualAdapter<Int>
export component Main() {{
    col &viewport {{
        for _item in @virtual(rows, {extent}, capacity: 1, overscan: 0) {{
            row {{ text_input(value <=> label using .enter) }}
        }}
    }}
}}
"#
        );
        let program = parse_blueprint(&source).unwrap().compile(&[]).unwrap();
        assert!(program.fretb_bytes().is_some());
        let mut mount = program
            .mount_with_virtual_adapters(
                &mut tree,
                &mut store,
                "Main",
                MountOptions::default(),
                adapters,
            )
            .unwrap();
        let viewport = mount.named_node("viewport").unwrap();
        let row = tree.children(viewport)[0];
        let editor = tree.children(row)[0];
        let key = if grid {
            VirtualItemKey::Cell {
                row: ValueKey::U64(10),
                column: ValueKey::U64(20),
            }
        } else {
            VirtualItemKey::Row(ValueKey::U64(10))
        };
        assert_eq!(
            mount.virtual_row_budget(viewport, "rows"),
            (!grid).then_some((1, 0))
        );
        assert_eq!(
            mount.virtual_cell_region(&tree, row),
            grid.then_some(VirtualRegion::Body)
        );
        assert_eq!(mount.virtual_item_key(&tree, row), Some(&key));
        assert_eq!(
            mount
                .virtual_viewport_snapshot(viewport)
                .unwrap()
                .generation(),
            1
        );
        assert_eq!(
            mount.virtual_adapter_revision("rows"),
            Some(VirtualRevision {
                generation: 1,
                revision: 1
            })
        );
        let lease = mount.virtual_row_lease(&tree, row).unwrap();
        assert_eq!(mount.virtual_row_lease_for_node(&tree, editor), Some(lease));
        assert!(mount.accepts_virtual_row_lease(&tree, lease));
        let key_lease = mount
            .lease_virtual_key("rows", key.clone())
            .unwrap()
            .unwrap();
        let row_key_lease = mount
            .lease_virtual_row_key(&tree, row, "rows", 1)
            .unwrap()
            .unwrap();
        assert_eq!(row_key_lease.key(), key_lease.key());
        assert_eq!(row_key_lease.provider_generation(), 1);
        assert_eq!(
            mount.resolve_virtual_key_lease("rows", &key_lease).unwrap(),
            Some((0, grid.then_some(0)))
        );
        let write = mount
            .virtual_write_scope(&tree, &store, editor, label)
            .unwrap();
        assert_eq!(write.key(), &key);
        assert_eq!(write.lease(), lease);
        assert_eq!(write.source().generation(), 1);
        assert!(mount.accepts_virtual_write_scope(&tree, &store, editor, &write));
        assert!(tree.edit_bound_value(
            editor,
            "value",
            ValueEdit {
                mode: EditMode::Absolute("Edited".into()),
                phase: EditPhase::Commit,
                trigger: CommitPolicy::Enter,
                source_kind: ChangeSource::Programmatic,
            }
        ));
        let raw = tree.pending_actions().last().unwrap().clone();
        assert_eq!(
            mount.virtual_write_scope_for_action(&tree, &store, &raw),
            Some(write.clone())
        );
        let published = store.publish_frame(&mut tree, [&mut mount]).unwrap();
        let action = published.into_actions().next().unwrap();
        assert!(mount.accepts_virtual_write_action(&tree, &store, &action, &write));

        mount
            .stage_virtual_adapter("rows", snapshot(&store, 2))
            .unwrap();
        assert_eq!(
            mount.resolve_virtual_key_lease("rows", &key_lease).unwrap(),
            None
        );
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(!mount.accepts_virtual_row_lease(&tree, lease));
        assert!(!mount.accepts_virtual_write_scope(&tree, &store, editor, &write));
        assert!(!mount.accepts_virtual_write_action(&tree, &store, &action, &write));
        let current = tree.children(tree.children(viewport)[0])[0];
        assert_eq!(
            mount
                .virtual_write_scope(&tree, &store, current, label)
                .unwrap()
                .source()
                .generation(),
            2
        );
        assert!(mount.remove_virtual_adapter("rows"));
        assert!(mount.flush(&mut tree, &mut store).is_err());
        assert_eq!(
            mount
                .virtual_viewport_snapshot(viewport)
                .unwrap()
                .generation(),
            2
        );
    }
}
