#![forbid(unsafe_code)]
use fret_core::{NodeKind, UiTree};
use fret_grid::{Grid, GridLayout};

#[test]
fn unchanged_and_subcell_scrolled_viewports_reuse_storage() {
    let mut grid = Grid::new(GridLayout::Matrix {
        row_heights: vec![20.; 100],
        column_widths: vec![20.; 100],
    })
    .unwrap();
    grid.set_viewport([80., 80.]).unwrap();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let mut sync = |offset| {
        grid.scroll_to([offset, offset]);
        let plan = grid
            .sync_nodes_borrowed(&mut tree, root, &[], |_, _| {})
            .unwrap();
        assert!(plan.tiles.len() >= 16);
    };
    for offset in [1., 2., 1.] {
        sync(offset);
    }
    let stats = allocation_counter::measure(|| {
        for offset in [1., 1., 2., 1.] {
            sync(offset);
        }
    });
    assert_eq!(stats.count_total, 0, "{stats:?}");
}
