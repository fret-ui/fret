#![forbid(unsafe_code)]
//! Standalone headless showcase for `fret-grid` (Responsive asset flow + sparse 2D Matrix).
//!
//! Run from the repository root:
//! ```sh
//! cargo run --manifest-path kits/Cargo.toml -p fret-grid --example grid_showcase
//! ```

use fret_core::{Modifiers, UiValue};
use fret_grid::{
    Cell, Grid, GridCategory, GridItem, GridLayout, GridOptions, GridSection, GridSlot,
    ScrollAnchor,
};

fn item(key: &str, label: &str) -> GridItem {
    GridItem {
        key: key.into(),
        value: UiValue::Str(label.into()),
    }
}

fn run_responsive_showcase() {
    println!("=== 1. Responsive Categorized Asset Browser ===");
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: 100.0,
        tile_height: 80.0,
        header_height: 28.0,
    })
    .expect("valid responsive layout");
    grid.set_options(
        GridOptions::default()
            .with_overscan(0)
            .with_sticky_headers(true)
            .with_anchors([ScrollAnchor::Start; 2]),
    );

    let sections = vec![
        GridSection {
            category: Some(GridCategory {
                key: "meshes".into(),
                label: "Meshes".into(),
            }),
            items: (0..6)
                .map(|i| item(&format!("mesh_{i}"), &format!("Mesh #{i}")))
                .collect(),
        },
        GridSection {
            category: Some(GridCategory {
                key: "materials".into(),
                label: "Materials".into(),
            }),
            items: (0..5)
                .map(|i| item(&format!("mat_{i}"), &format!("Material #{i}")))
                .collect(),
        },
    ];
    grid.set_sections(sections).expect("unique keys");

    // 320px viewport fits 3 lanes of 100px tiles.
    grid.set_viewport([320.0, 140.0]).expect("valid viewport");
    assert_eq!((grid.lanes(), grid.row_count()), (3, 6));
    assert_eq!(grid.cell_of(&"mesh_5".into()), Some(Cell::new(2, 2)));

    // Scroll into the first category to trigger a sticky category header.
    grid.scroll_to([0.0, 100.0]);
    let plan = grid.plan(&[]);
    println!(
        "  320x140 @ scroll={:?}: lanes={}, rows={}, visible_rows={:?}, sticky={:?}",
        plan.scroll_offset,
        grid.lanes(),
        grid.row_count(),
        plan.visible_rows,
        plan.sticky
    );
    for tile in &plan.tiles {
        println!(
            "    slot={:?} cell=({}, {}) rect=({:.1}, {:.1}, {:.1}x{:.1})",
            tile.slot,
            tile.cell.row,
            tile.cell.column,
            tile.rect.x,
            tile.rect.y,
            tile.rect.width,
            tile.rect.height
        );
    }
    assert_eq!(plan.sticky, Some("meshes".into()));
    assert_eq!(
        plan.tiles.last().map(|tile| &tile.slot),
        Some(&GridSlot::Header("meshes".into()))
    );

    // Select items with direct selection + content-space marquee, then reflow to 5 lanes.
    assert!(grid.select_item(&"mesh_0".into(), Modifiers::default()));
    assert!(grid.select_marquee([10.0, 110.0], [290.0, 180.0], true));
    assert!(grid.selected().contains(&"mesh_0".into()));
    assert!(grid.selected().contains(&"mesh_3".into()));
    assert!(grid.selected().contains(&"mesh_5".into()));

    grid.set_viewport([520.0, 140.0]).expect("valid viewport");
    println!(
        "  Reflowed to 520x140: lanes={}, rows={}, mesh_5 cell={:?}, selected_count={}",
        grid.lanes(),
        grid.row_count(),
        grid.cell_of(&"mesh_5".into()),
        grid.selected().len()
    );
    assert_eq!((grid.lanes(), grid.row_count()), (5, 5));
    assert_eq!(grid.cell_of(&"mesh_5".into()), Some(Cell::new(2, 0)));
    assert!(grid.selected().contains(&"mesh_5".into()));

    // Replacing sections retains selection for surviving keys and drops removed ones.
    grid.set_sections(vec![GridSection {
        category: Some(GridCategory {
            key: "meshes".into(),
            label: "Meshes".into(),
        }),
        items: (1..6)
            .map(|i| item(&format!("mesh_{i}"), &format!("Mesh #{i}")))
            .collect(),
    }])
    .expect("valid section replacement");
    assert!(!grid.selected().contains(&"mesh_0".into()));
    assert!(grid.selected().contains(&"mesh_5".into()));
    println!(
        "  After dropping mesh_0: selected_count={} (mesh_0 pruned, mesh_5 retained)",
        grid.selected().len()
    );
}

fn run_matrix_showcase() {
    println!("\n=== 2. Sparse 2D Inventory Matrix ===");
    let mut grid = Grid::new(GridLayout::Matrix {
        row_heights: vec![48.0, 64.0, 48.0, 56.0, 48.0],
        column_widths: vec![64.0, 96.0, 64.0, 80.0, 64.0],
    })
    .expect("valid matrix layout");
    grid.set_options(
        GridOptions::default()
            .with_overscan(0)
            .with_anchors([ScrollAnchor::Start; 2]),
    );

    grid.insert_cell(Cell::new(0, 0), item("sword", "Iron Sword"))
        .expect("empty cell");
    grid.insert_cell(Cell::new(1, 2), item("potion", "Health Potion"))
        .expect("empty cell");
    grid.insert_cell(Cell::new(3, 3), item("shield", "Oak Shield"))
        .expect("empty cell");
    grid.insert_cell(Cell::new(4, 4), item("relic", "Sun Relic"))
        .expect("empty cell");

    grid.set_viewport([180.0, 120.0]).expect("valid viewport");
    grid.scroll_to([110.0, 80.0]);

    // Resize bands before the viewport and verify scroll compensation prevents visual jumping.
    let dx = grid.resize_column(0, 96.0).expect("valid column resize");
    let dy = grid.resize_row(0, 72.0).expect("valid row resize");
    println!(
        "  After resizing col 0 (+32px) and row 0 (+24px): scroll_delta=({dx:.1}, {dy:.1}), scroll={:?}",
        grid.scroll_offset()
    );
    assert_eq!((dx, dy), (32.0, 24.0));
    assert_eq!(grid.scroll_offset(), [142.0, 104.0]);

    // Pin offscreen cell (0, 0) ("sword") so it remains resident alongside the active 2D window.
    let sword_cell = grid.cell_of(&"sword".into()).expect("sword placed");
    let plan = grid.plan(&[sword_cell]);
    println!(
        "  Matrix window: visible_rows={:?}, visible_cols={:?}, content_size={:?}, tiles={}",
        plan.visible_rows,
        plan.visible_columns,
        plan.content_size,
        plan.tiles.len()
    );
    for tile in &plan.tiles {
        if !matches!(tile.slot, GridSlot::Empty(_)) {
            println!(
                "    occupied/pinned slot={:?} cell=({}, {}) rect=({:.1}, {:.1}, {:.1}x{:.1})",
                tile.slot,
                tile.cell.row,
                tile.cell.column,
                tile.rect.x,
                tile.rect.y,
                tile.rect.width,
                tile.rect.height
            );
        }
    }
    assert!(
        plan.tiles
            .iter()
            .any(|tile| tile.slot == GridSlot::Item("sword".into())),
        "pinned offscreen cell must stay in the plan"
    );
    assert!(
        plan.tiles
            .iter()
            .any(|tile| tile.slot == GridSlot::Item("potion".into()))
    );
    assert!(
        plan.tiles
            .iter()
            .any(|tile| matches!(tile.slot, GridSlot::Empty(_)))
    );

    // Removing a selected cell clears both occupancy and selection.
    assert!(grid.select_item(&"potion".into(), Modifiers::default()));
    assert!(grid.selected().contains(&"potion".into()));
    let removed = grid
        .remove_cell(Cell::new(1, 2))
        .expect("potion cell was occupied");
    assert_eq!(removed.key, "potion".into());
    assert!(grid.item_at(Cell::new(1, 2)).is_none());
    assert!(!grid.selected().contains(&"potion".into()));
    println!(
        "  Removed {:?} at (1, 2); occupancy and selection cleared.",
        removed.key
    );
}

fn main() {
    run_responsive_showcase();
    run_matrix_showcase();
}
