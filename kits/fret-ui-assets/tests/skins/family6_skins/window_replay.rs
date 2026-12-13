use std::{collections::HashMap, time::Duration};

use accesskit_consumer::{NodeRef, common_filter};
use fret_a11y::accesskit::{NodeId as AccessId, Role};
use fret_base::{RowKey, TreeRow};
use fret_core::{NodeId, SeatId};
use fret_grid::{GridItem, GridLayout, GridSection, GridSlot};
use fret_table::{ColumnDef, Row, TableRowKey, Tables, WindowRequest};
use fret_test::{FretTester, ddmin};

use super::{
    BANDS, Consumer, band_key,
    grid::{GRID_SKINS, mount_grid, sync_grid},
    mount,
    table::{TABLE_SKINS, bind_table_cell, column_keys, mount_table},
    tree::TREE_SKINS,
};
use crate::craft_harness::keyed;

#[derive(Clone, Copy, Debug)]
enum WindowOp {
    Scroll(usize, f64),
    Refresh,
    Reveal(usize),
}

const WINDOW_OPS: [WindowOp; 9] = [
    WindowOp::Reveal(0),
    WindowOp::Scroll(1, 3.5),
    WindowOp::Refresh,
    WindowOp::Scroll(1, 8.0),
    WindowOp::Reveal(12),
    WindowOp::Refresh,
    WindowOp::Scroll(2, 6.0),
    WindowOp::Reveal(3),
    WindowOp::Refresh,
];
const BAND_HEIGHT: f64 = 30.0;

fn offset_for(op: WindowOp, previous: f64, extent: f64) -> f64 {
    let offset = match op {
        WindowOp::Scroll(index, within) => index as f64 * BAND_HEIGHT + within,
        WindowOp::Refresh => previous,
        WindowOp::Reveal(index) => {
            let start = index as f64 * BAND_HEIGHT;
            previous.clamp((start + BAND_HEIGHT - extent).min(start), start)
        }
    };
    offset.clamp(0.0, BANDS as f64 * BAND_HEIGHT - extent)
}

fn visible_bands(offset: f64, extent: f64) -> std::ops::Range<usize> {
    (offset / BAND_HEIGHT).floor() as usize..((offset + extent) / BAND_HEIGHT).ceil() as usize
}

fn check_window(
    ui: &FretTester,
    consumer: &mut Consumer,
    previous: &mut HashMap<usize, (NodeId, AccessId)>,
    visible: std::ops::Range<usize>,
    owner: NodeId,
    role: Role,
    node: impl Fn(usize) -> Option<NodeId>,
) -> bool {
    consumer.replay(ui);
    let Some(current) = visible
        .clone()
        .map(|index| {
            let node = node(index)?;
            Some((index, (node, consumer.bridge.published_id(node)?)))
        })
        .collect::<Option<HashMap<_, _>>>()
    else {
        return false;
    };
    let expected: Vec<_> = visible.clone().map(|index| current[&index].1).collect();
    let mut observed = Vec::new();
    collect_visible_ids(
        &consumer.node(consumer.id(owner)),
        role,
        &expected,
        &mut observed,
    );
    if observed != expected
        || previous.iter().any(|(index, identity)| {
            current
                .get(index)
                .is_some_and(|current| current != identity)
                || (node(*index).is_none() && consumer.get(identity.1).is_some())
        })
    {
        return false;
    }
    *previous = current;
    true
}

fn collect_visible_ids(
    node: &NodeRef<'_>,
    role: Role,
    expected: &[AccessId],
    observed: &mut Vec<AccessId>,
) {
    for child in node.filtered_children(&common_filter) {
        let id = child.locate().0;
        if child.role() == role && expected.contains(&id) {
            observed.push(id);
        } else {
            collect_visible_ids(&child, role, expected, observed);
        }
    }
}

fn replay_tree_window(source: &'static str, ops: &[WindowOp]) -> bool {
    let mut ui = mount(source);
    let root = ui.root();
    let outline = keyed(&ui, "outline");
    let viewport = keyed(&ui, "rows");
    let control = ui.base.control(outline).unwrap();
    ui.layout();
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(
            tree,
            store,
            control,
            (0..BANDS).map(|index| {
                let key = band_key(index);
                TreeRow::new_typed(index as u64, key)
            }),
        )
        .unwrap();
        for index in 0..BANDS {
            base.set_tree_row_height(
                tree,
                store,
                control,
                RowKey::from(index as u64).focus_key().as_str(),
                Some(BAND_HEIGHT as f32),
            )
            .unwrap();
        }
    })
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.set_focus_in(root, outline));
    let mut consumer = Consumer::new(&ui);
    let mut previous = HashMap::new();
    let extent = f64::from(ui.tree.scroll_viewport_rect(viewport).unwrap().height);
    let mut offset = 0.0;
    for &op in ops {
        offset = offset_for(op, offset, extent);
        match op {
            WindowOp::Scroll(..) => {
                let _ = ui.tree.set_scroll_offset(viewport, [0.0, offset as f32]);
            }
            WindowOp::Refresh => {}
            WindowOp::Reveal(index) => {
                if !ui.base.focus_tree_item_by_key(
                    &mut ui.tree,
                    root,
                    control,
                    &RowKey::from(index as u64),
                    SeatId::PRIMARY,
                ) {
                    return false;
                }
            }
        }
        ui.base
            .refresh_tree_view(&mut ui.tree, &mut ui.store, control)
            .unwrap();
        ui.layout();
        ui.base
            .refresh_tree_view(&mut ui.tree, &mut ui.store, control)
            .unwrap();
        let node = |index| {
            ui.base
                .tree_view(control)
                .unwrap()
                .row_node_by_key(&RowKey::from(index as u64))
        };
        if (f64::from(ui.tree.scroll_offset(viewport)[1]) - offset).abs() > 0.01
            || !check_window(
                &ui,
                &mut consumer,
                &mut previous,
                visible_bands(offset, extent),
                outline,
                Role::TreeItem,
                node,
            )
            || ui.tree.focused() != Some(outline)
            || matches!(op, WindowOp::Reveal(index) if ui.tree.semantic_node(outline).unwrap().active_descendant != node(index))
        {
            return false;
        }
    }
    true
}

fn replay_table_window(
    source: &'static str,
    table_key: &str,
    viewport_key: &str,
    ops: &[WindowOp],
) -> bool {
    let mut ui = mount_table(source);
    let mut tables = Tables::default();
    ui.pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
        tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
    })
    .unwrap();
    let root = ui.root();
    let owner = keyed(&ui, table_key);
    let viewport = keyed(&ui, viewport_key);
    let table = tables.get_mut(viewport).unwrap();
    table
        .table
        .set_columns(vec![ColumnDef::new(column_keys()[0].clone(), 100.0)])
        .unwrap();
    table
        .table
        .set_rows((0..BANDS).map(|index| Row::new(band_key(index))).collect())
        .unwrap();
    let mut request = WindowRequest {
        viewport: [300.0, 90.0],
        ..Default::default()
    };
    let mut window = table.table.window(request);
    table
        .reconcile_nodes(&mut ui.tree, &window, bind_table_cell)
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let mut consumer = Consumer::new(&ui);
    let mut previous = HashMap::new();
    let mut offset = 0.0;
    for &op in ops {
        offset = offset_for(op, offset, request.viewport[1]);
        request.scroll[1] = if let WindowOp::Reveal(index) = op {
            if !table.focus_item(
                &mut ui.tree,
                root,
                SeatId::PRIMARY,
                TableRowKey::Data(band_key(index).into()),
                &window,
            ) {
                return false;
            }
            let Some(reveal) = table.take_scroll_request_in(&ui.tree) else {
                return false;
            };
            reveal
        } else {
            offset
        };
        window = table.table.window(request);
        table
            .reconcile_nodes(&mut ui.tree, &window, bind_table_cell)
            .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        table.settle_focus(&mut ui.tree);
        let node = |index| table.row_node(&TableRowKey::Data(band_key(index).into()));
        if window.scroll[1] != offset
            || !check_window(
                &ui,
                &mut consumer,
                &mut previous,
                visible_bands(offset, request.viewport[1]),
                owner,
                Role::Row,
                node,
            )
            || matches!(op, WindowOp::Reveal(index) if ui.tree.focused() != node(index))
        {
            return false;
        }
    }
    true
}

fn replay_grid_window(source: &'static str, viewport_key: &str, ops: &[WindowOp]) -> bool {
    let (mut ui, viewport, mut grids) = mount_grid(source, viewport_key);
    let root = ui.root();
    let grid = grids.get_mut(viewport).unwrap();
    let extent = 72.0;
    grid.set_viewport([42.0, extent]).unwrap();
    grid.set_options(fret_grid::GridOptions {
        overscan: 0,
        ..Default::default()
    });
    grid.set_layout(GridLayout::Responsive {
        tile_width: 42.0,
        tile_height: BAND_HEIGHT,
        header_height: 20.0,
    })
    .unwrap();
    grid.set_sections(vec![GridSection {
        items: (0..BANDS)
            .map(|index| {
                let key = band_key(index);
                GridItem {
                    key: key.as_str().into(),
                    value: key.as_str().into(),
                }
            })
            .collect(),
        ..Default::default()
    }])
    .unwrap();
    sync_grid(&mut ui, grid, viewport);
    let mut consumer = Consumer::new(&ui);
    let mut previous = HashMap::new();
    let mut offset = 0.0;
    for &op in ops {
        offset = offset_for(op, offset, extent);
        match op {
            WindowOp::Scroll(..) => grid.scroll_to([0.0, offset]),
            WindowOp::Refresh => grid.invalidate_content(),
            WindowOp::Reveal(index) => {
                if !grid.focus_item(&mut ui.tree, root, SeatId::PRIMARY, &band_key(index).into()) {
                    return false;
                }
            }
        }
        sync_grid(&mut ui, grid, viewport);
        grid.settle_focus(&mut ui.tree);
        let node = |index| grid.node(&GridSlot::Item(band_key(index).into()));
        if grid.scroll_offset()[1] != offset
            || !check_window(
                &ui,
                &mut consumer,
                &mut previous,
                visible_bands(offset, extent),
                viewport,
                Role::ListBoxOption,
                node,
            )
            || matches!(
                op,
                WindowOp::Reveal(index)
                    if ui.tree.focused() != Some(viewport)
                        || ui
                            .tree
                            .semantic_node(viewport)
                            .and_then(|node| node.active_descendant)
                            != node(index)
            )
        {
            return false;
        }
    }
    true
}

#[test]
fn family6_windows_replay_shrinkable_sequences_in_two_skins() {
    for (source, template, _) in TREE_SKINS {
        if let Some(minimal) = ddmin(&WINDOW_OPS, |ops| !replay_tree_window(source, ops)) {
            panic!("{template} failed with {minimal:?}");
        }
    }
    for (source, owner, _, viewport) in TABLE_SKINS {
        if let Some(minimal) = ddmin(&WINDOW_OPS, |ops| {
            !replay_table_window(source, owner, viewport, ops)
        }) {
            panic!("{owner} failed with {minimal:?}");
        }
    }
    for (source, viewport) in GRID_SKINS {
        if let Some(minimal) = ddmin(&WINDOW_OPS, |ops| {
            !replay_grid_window(source, viewport, ops)
        }) {
            panic!("{viewport} failed with {minimal:?}");
        }
    }
}
