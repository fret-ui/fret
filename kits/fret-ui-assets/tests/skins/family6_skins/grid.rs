use std::time::Duration;

use accesskit_consumer::common_filter;
use fret_a11y::accesskit::{NodeId as AccessId, Role};
use fret_base::RowKey;
use fret_core::{
    FocusMode, KeyCode, NavDirection, NodeId, PointerButton, PointerId, SeatId, UiAction, UiValue,
    input::PointerPhase,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsFlags},
};
use fret_data::DataStore;
use fret_grid::{Cell, Grid, GridItem, GridLayout, GridMounts, GridSection, GridSlot};
use fret_test::{FretTester, ddmin};

#[cfg(feature = "registry-goldens")]
use super::capture_skin;
use super::{BANDS, Consumer, band_key, key, mount, mount_with_store, shift_page_down};
use crate::craft_harness::keyed;

pub(super) const GRID_SKINS: [(&str, &str); 2] = [
    (
        r#"@fret(1)

import { light } from "@fret_ui/app/themes/light.fret"

import { DataGrid } from "@fret_ui/app/components/data_grid.fret"

export component Main() {
    DataGrid(viewport_height: 72, tile_width: 42, tile_height: 24, w: 300px) {
        fill header {
            text("Assets")
        }
    }
}
"#,
        "data_grid_viewport",
    ),
    (
        r#"@fret(1)

import "@fret_ui/studio/themes/light.fret"

import { AssetGrid } from "@fret_ui/studio/components/asset_grid.fret"

export component Main() {
    AssetGrid(view_height: 72px, tile_width: 42px, tile_height: 24px, w: 300px)
}
"#,
        "grid",
    ),
];

pub(super) fn mount_grid(source: &'static str, key: &str) -> (FretTester, NodeId, GridMounts) {
    let mut ui = mount(source);
    let mut grids = GridMounts::default();
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        assert!(
            grids
                .apply_delta(tree, store, Some(mount), delta, |_, _| {})
                .is_empty()
        );
    })
    .unwrap();
    let viewport = keyed(&ui, key);
    let bounds = ui.tree.bounds(viewport).unwrap();
    let grid = grids.get_mut(viewport).unwrap();
    grid.set_viewport([f64::from(bounds.width), f64::from(bounds.height)])
        .unwrap();
    let mut options = grid.options();
    options.overscan = 0;
    grid.set_options(options);
    (ui, viewport, grids)
}

fn item(key: u64, label: &str) -> GridItem {
    GridItem {
        key: key.into(),
        value: label.into(),
    }
}

pub(super) fn sync_grid(ui: &mut FretTester, grid: &mut Grid, viewport: NodeId) {
    let mut bindings = Vec::new();
    grid.sync_nodes(&mut ui.tree, viewport, &[], |_, change| {
        if let fret_grid::PoolChange::Bind {
            key: GridSlot::Item(key),
            node,
            ..
        } = change
        {
            bindings.push((key.clone(), node));
        }
    })
    .unwrap();
    for (key, node) in bindings {
        let label = grid.item(&key).unwrap().value.as_str().unwrap();
        ui.tree.node_mut(node).unwrap().set_text(label).unwrap();
    }
    ui.pump(Duration::ZERO).unwrap();
}

fn sync_grid_selection(ui: &mut FretTester, grids: &mut GridMounts, viewport: NodeId) {
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        let errors = grids.apply_delta(tree, store, Some(mount), delta, |_, _| {});
        assert!(errors.is_empty(), "{errors:?}");
    })
    .unwrap();
    sync_grid(ui, grids.get_mut(viewport).unwrap(), viewport);
}

fn activate_grid_item(ui: &mut FretTester, grids: &mut GridMounts, viewport: NodeId, key: u64) {
    let surface = ui.root();
    let node = grids
        .get(viewport)
        .unwrap()
        .node(&GridSlot::Item(key.into()))
        .unwrap();
    let request = SemanticActionRequest::new(&ui.tree, node, SemanticsActions::ACTIVATE, None);
    assert!(grids.handle_selection_action(&mut ui.tree, &mut ui.store, surface, viewport, request));
    sync_grid_selection(ui, grids, viewport);
}

fn grid_item(consumer: &Consumer, grid: &Grid, key: &RowKey) -> AccessId {
    consumer.id(grid
        .node(&GridSlot::Item(key.clone()))
        .unwrap_or_else(|| panic!("{key:?} is not mounted at {:?}", grid.scroll_offset())))
}

#[test]
fn responsive_grid_skins_keep_listbox_options_after_selection() {
    for (source, key) in GRID_SKINS {
        let (mut ui, viewport, mut grids) = mount_grid(source, key);
        let grid = grids.get_mut(viewport).unwrap();
        grid.set_sections(vec![GridSection {
            category: None,
            items: vec![item(1, "atlas"), item(2, "river")],
        }])
        .unwrap();
        sync_grid(&mut ui, grid, viewport);
        let mut consumer = Consumer::new(&ui);
        let root_id = consumer.id(viewport);
        let [atlas, river] = [1_u64, 2].map(|key| grid_item(&consumer, grid, &key.into()));
        assert_eq!(consumer.node(root_id).role(), Role::ListBox);
        assert_eq!(consumer.node(atlas).data().is_selected(), Some(false));
        activate_grid_item(&mut ui, &mut grids, viewport, 1);
        #[cfg(feature = "registry-goldens")]
        capture_skin(&ui, key);
        consumer.replay(&ui);
        let options: Vec<_> = consumer
            .node(root_id)
            .filtered_children(&common_filter)
            .map(|node| (node.locate().0, node.role(), node.data().is_selected()))
            .collect();
        assert_eq!(
            options,
            [
                (atlas, Role::ListBoxOption, Some(true)),
                (river, Role::ListBoxOption, Some(false))
            ]
        );
    }
}

#[test]
fn studio_asset_grid_branches_forward_the_same_typed_selection_request() {
    const SECOND_KEY: u64 = (1 << 63) | 7;
    let mut store = DataStore::new();
    let picked = store.path("picked");
    assert!(store.set(picked, UiValue::U64(7)));
    let mut ui = mount_with_store(
        r#"@fret(1)

import "@fret_ui/studio/themes/light.fret"

import { AssetGrid, AssetTile } from "@fret_ui/studio/components/asset_grid.fret"

extern picked: RowKey?

action choice(RowKey?) = "choice"

export component Main() {
    col(w: 300px) {
        AssetGrid(selection: picked, tile_width: 48px, tile_height: 32px, view_height: 48px) {
            on select(key) => emit choice(key)
        }
        AssetGrid(virtualized: true, selection: picked, view_height: 48px, content_height: 48px) {
            on select(key) => emit choice(key)
            fill virtual_rows {
                row() {
                    AssetTile(asset_key: 7u64, label: "First asset", w: 60px, h: 48px)
                        as part option = option
                    AssetTile(asset_key: 9223372036854775815u64, label: "Second asset", w: 60px, h: 48px)
                        as part option = option
                }
            }
        }
    }
}
"#,
        store,
    );
    let mut grids = GridMounts::default();
    let pump = |ui: &mut FretTester, grids: &mut GridMounts| {
        ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
            let errors = grids.apply_delta(tree, store, Some(mount), delta, |_, _| {});
            assert!(errors.is_empty(), "{errors:?}");
        })
        .unwrap();
    };
    pump(&mut ui, &mut grids);
    let normal = keyed(&ui, "grid");
    let virtual_grid = keyed(&ui, "assets-listbox");
    let bounds = ui.tree.bounds(normal).unwrap();
    let grid = grids.get_mut(normal).unwrap();
    grid.set_viewport([f64::from(bounds.width), f64::from(bounds.height)])
        .unwrap();
    grid.set_sections(vec![GridSection {
        category: None,
        items: [RowKey::Uint(7), RowKey::Uint(SECOND_KEY)]
            .map(|key| GridItem {
                value: key.to_value(),
                key,
            })
            .into(),
    }])
    .unwrap();
    grid.sync_nodes(&mut ui.tree, normal, &[], |_, _| {})
        .unwrap();
    let [normal_first, normal_second] = [RowKey::Uint(7), RowKey::Uint(SECOND_KEY)]
        .map(|key| grid.node(&GridSlot::Item(key)).unwrap());
    pump(&mut ui, &mut grids);

    let mount = ui.mounted().unwrap();
    let virtual_option = |label| {
        mount
            .live_nodes()
            .find(|&node| {
                mount.part(node) == Some("option")
                    && ui
                        .tree
                        .semantic_node(node)
                        .is_some_and(|sem| sem.label.as_deref() == Some(label))
            })
            .unwrap()
    };
    let virtual_first = virtual_option("First asset");
    let virtual_second = virtual_option("Second asset");
    let selected = |ui: &FretTester, node| {
        ui.tree
            .semantic_flags(node)
            .contains(SemanticsFlags::SELECTED)
    };
    for node in [normal, virtual_grid] {
        assert!(!ui.tree.semantic_node(node).unwrap().multiselectable);
    }
    for (branch, first, second) in [
        ("default", normal_first, normal_second),
        ("virtual", virtual_first, virtual_second),
    ] {
        assert!(selected(&ui, first));
        assert!(!selected(&ui, second));
        let rect = ui.tree.visual_bounds(second).unwrap();
        let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
        let hit = ui.tree.hit_test(ui.root(), point);
        assert!(
            hit.is_some_and(|mut target| loop {
                if target == second {
                    break true;
                }
                let Some(parent) = ui.tree.parent(target) else {
                    break false;
                };
                target = parent;
            }),
            "{branch} branch: {second:?} is not hittable at {point:?}, hit {hit:?}"
        );
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            let event = phase.at(PointerId::Mouse, point);
            let mut response = ui.dispatch_raw(event.clone());
            grids.handle_selection_input(
                &mut ui.tree,
                &mut ui.store,
                normal,
                &event,
                &mut response,
            );
        }
        let output = ui.take_output();
        assert!(
            matches!(
                output.actions.as_slice(),
                [UiAction::Trigger { action, payload: Some(UiValue::U64(SECOND_KEY)), .. }]
                    if ui.store.action_interner().resolve(*action) == Some("choice")
            ),
            "{branch} branch: {:?}",
            output.actions
        );
        assert!(selected(&ui, first));
        assert!(!selected(&ui, second));
    }
    assert!(ui.store.set(picked, UiValue::U64(SECOND_KEY)));
    pump(&mut ui, &mut grids);
    assert!(!selected(&ui, normal_first));
    assert!(!selected(&ui, virtual_first));
    assert!(selected(&ui, normal_second));
    assert!(selected(&ui, virtual_second));
    assert!(ui.take_output().actions.is_empty());
}

#[derive(Clone, Copy, Debug)]
enum UiOp {
    ResetCursor,
    Move(NavDirection),
}

fn mount_matrix_grid(source: &'static str, viewport_key: &str) -> (FretTester, NodeId, GridMounts) {
    let (mut ui, viewport, mut grids) = mount_grid(source, viewport_key);
    let grid = grids.get_mut(viewport).unwrap();
    grid.set_viewport([126.0, 72.0]).unwrap();
    grid.set_layout(GridLayout::Matrix {
        row_heights: vec![24.0; 6],
        column_widths: vec![42.0; 3],
    })
    .unwrap();
    for (row, column, id, name) in [
        (0, 2, 1, "start"),
        (1, 0, 2, "short"),
        (2, 0, 3, "left"),
        (2, 2, 4, "right"),
        (5, 2, 5, "tail"),
    ] {
        grid.insert_cell(Cell::new(row, column), item(id, name))
            .unwrap();
    }
    let root = ui.root();
    let style = ui.tree.style(viewport).unwrap();
    ui.tree
        .node_mut(viewport)
        .unwrap()
        .set_style(style.with(|style| style.focus_mode = FocusMode::All))
        .unwrap();
    sync_grid(&mut ui, grid, viewport);
    assert!(ui.tree.set_focus_in(root, viewport));
    (ui, viewport, grids)
}

#[test]
fn matrix_grid_skins_replay_row_and_cell_coordinates_after_scrolling() {
    for (source, key) in GRID_SKINS {
        let (mut ui, viewport, mut grids) = mount_matrix_grid(source, key);
        let grid = grids.get_mut(viewport).unwrap();
        let mut consumer = Consumer::new(&ui);
        let root_id = consumer.id(viewport);
        let start = grid_item(&consumer, grid, &1_u64.into());
        let root = consumer.node(root_id);
        assert_eq!(root.role(), Role::Grid);
        assert_eq!(root.data().row_count(), Some(6));
        let rows: Vec<_> = root
            .filtered_children(&common_filter)
            .map(|node| (node.role(), node.data().row_index()))
            .collect();
        assert_eq!(
            rows,
            [
                (Role::Row, Some(0)),
                (Role::Row, Some(1)),
                (Role::Row, Some(2))
            ]
        );
        let start_cell = consumer.node(start);
        let first_row = start_cell.filtered_parent(&common_filter).unwrap();
        assert_eq!(first_row.data().row_index(), Some(0));
        let columns: Vec<_> = first_row
            .filtered_children(&common_filter)
            .map(|node| (node.role(), node.data().column_index()))
            .collect();
        assert_eq!(
            columns,
            [
                (Role::GridCell, Some(0)),
                (Role::GridCell, Some(1)),
                (Role::GridCell, Some(2))
            ]
        );

        grid.scroll_to([0.0, f64::MAX]);
        sync_grid(&mut ui, grid, viewport);
        activate_grid_item(&mut ui, &mut grids, viewport, 5);
        consumer.replay(&ui);
        assert!(consumer.get(start).is_none());
        let tail = consumer.node(grid_item(
            &consumer,
            grids.get(viewport).unwrap(),
            &5_u64.into(),
        ));
        assert_eq!(tail.role(), Role::GridCell);
        assert_eq!(tail.data().column_index(), Some(2));
        assert_eq!(tail.data().is_selected(), Some(true));
        let last_row = tail.filtered_parent(&common_filter).unwrap();
        assert_eq!(last_row.role(), Role::Row);
        assert_eq!(last_row.data().row_index(), Some(5));
        assert_eq!(
            last_row.filtered_parent(&common_filter).unwrap().locate().0,
            root_id
        );
    }
}

fn replay_grid_keys(source: &'static str, viewport_key: &str, ops: &[UiOp]) -> bool {
    let (mut ui, viewport, mut grids) = mount_matrix_grid(source, viewport_key);
    let path = [1_u64, 2, 4, 5].map(RowKey::from);
    let mut cursor: Option<usize> = None;
    for &op in ops {
        match op {
            UiOp::ResetCursor => {
                cursor = Some(0);
                activate_grid_item(&mut ui, &mut grids, viewport, 1);
            }
            UiOp::Move(direction) => {
                let next = cursor.map_or(0, |index| match direction {
                    NavDirection::Up => index.saturating_sub(1),
                    NavDirection::Down => (index + 1).min(path.len() - 1),
                    _ => unreachable!(),
                });
                let event = key(KeyCode::Arrow(direction));
                let mut response = ui.dispatch_raw(event.clone());
                grids.handle_selection_input(
                    &mut ui.tree,
                    &mut ui.store,
                    viewport,
                    &event,
                    &mut response,
                );
                if cursor != Some(next) && !response.consumed {
                    return false;
                }
                cursor = Some(next);
                sync_grid_selection(&mut ui, &mut grids, viewport);
            }
        }
        if grids.get(viewport).unwrap().selection_cursor() != cursor.map(|index| &path[index]) {
            return false;
        }
    }
    true
}

#[test]
fn matrix_grid_skins_keep_the_desired_column_across_a_sparse_row() {
    let ops = [
        UiOp::ResetCursor,
        UiOp::Move(NavDirection::Down),
        UiOp::Move(NavDirection::Down),
        UiOp::Move(NavDirection::Down),
        UiOp::Move(NavDirection::Up),
        UiOp::Move(NavDirection::Up),
        UiOp::Move(NavDirection::Up),
    ];
    for (source, viewport) in GRID_SKINS {
        if let Some(minimal) = ddmin(&ops, |ops| !replay_grid_keys(source, viewport, ops)) {
            panic!("{viewport}: matrix navigation failed for {ops:?}; reduced to {minimal:?}");
        }
    }
}

#[test]
fn mounted_grid_pages_to_a_fresh_occupant_with_a_stable_accessibility_owner() {
    let (source, key) = GRID_SKINS[0];
    let (mut ui, viewport, mut grids) = mount_grid(source, key);
    let grid = grids.get_mut(viewport).unwrap();
    grid.set_viewport([42.0, 72.0]).unwrap();
    grid.set_sections(vec![GridSection {
        items: (0..BANDS)
            .map(|index| item(index as u64 + 1, &band_key(index)))
            .collect(),
        ..Default::default()
    }])
    .unwrap();
    sync_grid(&mut ui, grid, viewport);
    let surface = ui.root();
    let anchor = RowKey::from(3_u64);
    activate_grid_item(&mut ui, &mut grids, viewport, 3);
    let grid = grids.get_mut(viewport).unwrap();
    assert!(grid.focus_item(&mut ui.tree, surface, SeatId::PRIMARY, &anchor));
    grid.settle_focus(&mut ui.tree);
    let mut accessibility = Consumer::new(&ui);
    let owner = accessibility.id(viewport);
    let old_item = grid_item(&accessibility, grid, &anchor);
    let event = shift_page_down();
    let mut response = ui.dispatch_raw(event.clone());
    assert!(grids.handle_selection_input(
        &mut ui.tree,
        &mut ui.store,
        viewport,
        &event,
        &mut response
    ));
    assert!(response.consumed);
    sync_grid_selection(&mut ui, &mut grids, viewport);
    let grid = grids.get_mut(viewport).unwrap();
    grid.settle_focus(&mut ui.tree);
    let endpoint = grid.selection_cursor().unwrap();
    assert_ne!(endpoint, &anchor);
    assert!(grid.scroll_offset()[1] > 0.0);
    accessibility.replay(&ui);
    let next_item = grid_item(&accessibility, grid, endpoint);
    assert_ne!(old_item, next_item);
    assert_eq!(accessibility.id(viewport), owner);
    assert_eq!(
        accessibility.node(owner).data().active_descendant(),
        Some(next_item)
    );
}
