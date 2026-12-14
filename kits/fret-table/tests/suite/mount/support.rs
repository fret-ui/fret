use std::time::Duration;

use fret_core::{
    InputDeviceId, InputEvent, InputResponse, NodeId, PointerDispatchOptions, UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore,
    blueprint::parse_blueprint_with_tags,
    patch::{MountOptions, MountedBlueprint},
};
use fret_table::{
    CellKey, ColumnDef, DATA_TABLE_TAG, MountedTable, TableRowKey, TableWindow, Tables,
    WindowRequest,
};
use fret_test::FretTester;

pub(super) const SOURCE: &str = r#"@fret(1)

extern readonly row_height: Length

component Orders() wraps headless::DataTable {
    scroll_view &orders(w: 120px, h: 120px, row_height: row_height, axis: .y) {
        frame &divider(w: 8px, h: 20px)
    }
}
export component Main() {
    Orders()
}
"#;

pub(super) struct Fixture {
    pub(super) tree: UiTree,
    pub(super) store: DataStore,
    pub(super) mounted: MountedBlueprint,
    pub(super) tables: Tables,
    pub(super) id: NodeId,
    pub(super) divider: NodeId,
}

impl Fixture {
    pub(super) fn new() -> Self {
        Self::from_source(SOURCE)
    }

    pub(super) fn from_source(source: &str) -> Self {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let height = store.path("row_height");
        let _ = store.set(height, fret_core::layout::Length::Px(10.5).into());
        let mounted = parse_blueprint_with_tags(source, &[DATA_TABLE_TAG])
            .unwrap()
            .compile(&[DATA_TABLE_TAG])
            .unwrap()
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let id = tree.children(mounted.root())[0];
        let divider = tree.children(id)[0];
        let mut tables = Tables::default();
        let delta = mounted.take_delta(&mut store);
        tables.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
        Self {
            tree,
            store,
            mounted,
            tables,
            id,
            divider,
        }
    }

    pub(super) fn deliver_delta(&mut self) {
        let delta = self.mounted.take_delta(&mut self.store);
        self.tables.apply_delta(
            &mut self.tree,
            &self.store,
            Some(&self.mounted),
            &delta,
            |_, _| {},
        );
    }

    pub(super) fn reload(&mut self, source: &str) {
        self.store
            .reload_mount_with(
                &mut self.tree,
                &mut self.mounted,
                parse_blueprint_with_tags(source, &[DATA_TABLE_TAG]).unwrap(),
                &mut (),
            )
            .unwrap();
        self.deliver_delta();
    }

    pub(super) fn reset_state(&mut self) {
        self.mounted
            .hard_reset_state(&mut self.tree, &mut self.store)
            .unwrap();
        self.deliver_delta();
    }

    pub(super) fn resize_input(&mut self, event: InputEvent, start: bool) -> InputResponse {
        self.resize_input_on(InputDeviceId::DEFAULT, event, start)
    }

    pub(super) fn resize_input_on(
        &mut self,
        device: InputDeviceId,
        event: InputEvent,
        start: bool,
    ) -> InputResponse {
        let mut response = self.tree.dispatch_with_pointer_options(
            self.mounted.root(),
            event.clone(),
            Default::default(),
            PointerDispatchOptions {
                device: Some(device),
                ..Default::default()
            },
        );
        let table = self.tables.get_mut(self.id).unwrap();
        let divider = start.then_some((self.divider, "name"));
        table.handle_resize_input(&mut self.tree, divider, &event, &mut response);
        response
    }

    pub(super) fn column_width(&self, key: &str) -> f32 {
        self.tables
            .get(self.id)
            .unwrap()
            .table
            .column(key)
            .unwrap()
            .size
    }

    pub(super) fn into_tester(self, size: (f32, f32)) -> (FretTester, Tables, NodeId) {
        (
            FretTester::new(self.tree, self.store, self.mounted.root(), size),
            self.tables,
            self.id,
        )
    }
}

pub(super) fn row(key: &str) -> TableRowKey {
    TableRowKey::Data(key.into())
}

pub(super) fn cell(row: &str, column: &str) -> CellKey {
    CellKey {
        row: row.into(),
        column: column.into(),
    }
}

pub(super) fn layout_and_settle(tree: &mut UiTree, table: &mut MountedTable) {
    layout(tree, [120.0, 120.0]);
    table.settle_focus(tree);
}

pub(super) fn settle_and_audit(ui: &mut FretTester, table: &mut MountedTable) {
    ui.pump(Duration::ZERO).unwrap();
    table.settle_focus(&mut ui.tree);
    ui.assert_surface_invariants();
}

pub(super) fn through_clip(tree: &UiTree, node: NodeId) -> Option<NodeId> {
    let clip = tree.parent(node)?;
    assert!(tree.style(clip).unwrap().clip_children);
    tree.parent(clip)
}

pub(super) fn layout(tree: &mut UiTree, size: [f32; 2]) {
    tree.layout(LayoutPass::new(ViewportMetrics::new(size)));
}

pub(super) fn window_request(viewport: [f64; 2]) -> WindowRequest<'static> {
    WindowRequest {
        viewport,
        ..Default::default()
    }
}

#[track_caller]
pub(super) fn set_columns<const N: usize>(table: &mut MountedTable, columns: [(&str, f32); N]) {
    table
        .table
        .set_columns(
            columns
                .map(|(key, width)| ColumnDef::new(key, width))
                .into(),
        )
        .unwrap();
}

#[track_caller]
pub(super) fn reconcile(tree: &mut UiTree, table: &mut MountedTable, window: &TableWindow) {
    table.reconcile_nodes(tree, window, |_, _| {}).unwrap();
}

pub(super) fn mount_window(
    tree: &mut UiTree,
    table: &mut MountedTable,
    request: WindowRequest<'_>,
) -> TableWindow {
    let window = table.table.window(request);
    reconcile(tree, table, &window);
    layout_and_settle(tree, table);
    window
}
