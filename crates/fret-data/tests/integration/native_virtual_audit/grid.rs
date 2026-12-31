use super::*;

#[derive(Debug)]
struct GridKeys(VirtualRevision);

impl VirtualKeyOracle for GridKeys {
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
        let base = if axis == VirtualAxis::Row { 100 } else { 200 };
        Ok((index < 10).then_some(ValueKey::U64(base + index as u64)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!(revision, self.0);
        let base = if axis == VirtualAxis::Row { 100 } else { 200 };
        Ok(match key {
            ValueKey::U64(key) if (base..base + 10).contains(key) => Some((key - base) as usize),
            _ => None,
        })
    }
}

const POSITIONED_GRID: &str = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    col &grid(w: 100px, h: 30px) {
        for cell in @virtual(rows, row_extent: 20px, col_extent: 40px, capacity: 2, rows: 1, cols: 2, overscan: 0) {
            text(f"{cell.value}", w: 12px, h: 8px)
        }
    }
}
"#;

fn positioned_grid_window(revision: u64, visible: Range<usize>) -> VirtualWindowSnapshot {
    grid_window(
        revision,
        vec![ValueKey::U64(0)],
        (10..13).map(ValueKey::U64).collect(),
        0..1,
        visible,
    )
}

#[test]
fn measured_offscreen_column_overflow_is_rejected_before_rebinding_the_grid() {
    use fret_core::layout::Length;

    let source = POSITIONED_GRID
        .replace(
            "export component",
            "extern readonly width: Length\nexport component",
        )
        .replace("col &grid(", "scroll_view &grid(axis: .both, ")
        .replace("col_extent: 40px", "col_extent: width");
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let width = store.path("width");
    assert!(store.set(width, Length::Px(1.0e38).into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", positioned_grid_window(1, 0..1))
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_virtual_adapters(&adapters)
                .with_extern_paths(&[width]),
        )
        .unwrap();
    let grid = mount.named_node("grid").unwrap();
    let before = rows(&tree, grid);
    let occupant = tree.occupant_id(before[0].1).unwrap();
    let revision = VirtualRevision {
        generation: 2,
        revision: 2,
    };
    let axis = |count, sizes| VirtualAxisWindow {
        count,
        visible: 0..1,
        sticky: vec![],
        pinned: vec![],
        sizes,
    };
    // Provider-only geometry fits. Replacing the unmeasured column's
    // estimate with the authored width makes the combined extent overflow.
    let next = VirtualWindowSnapshot::new(
        revision,
        Arc::new(GridKeys(revision)),
        axis(1, VirtualAxisSize::Fixed(20.0)),
        Some(axis(
            2,
            VirtualAxisSize::Estimated {
                estimate: 40.0,
                measured: [(1, 3.0e38)].into_iter().collect(),
            },
        )),
        [VirtualWindowItem {
            row: 0,
            column: Some(0),
            value: 200_i64.into(),
            fields: vec![],
        }],
    )
    .unwrap();
    assert!(matches!(
        mount.set_virtual_adapter(&mut tree, &mut store, "rows", next),
        Err(BundleError::VirtualAdapter(
            VirtualAdapterError::InvalidGeometry
        ))
    ));
    assert_eq!(rows(&tree, grid), before);
    assert!(occupant.is_live_in(&tree));
    assert_eq!(mount.virtual_viewport_snapshot(grid).unwrap().revision(), 1);
}

#[test]
fn invalid_grid_geometry_leaves_the_binary_window_and_revision_live() {
    let initial = positioned_grid_window(1, 0..2)
        .with_grid_geometry([100.0, 30.0], [(0, 0.0)], [(0, 5.0), (1, 45.0)])
        .unwrap();
    let (mut tree, mut store, mut mounted) = mount_binary_rows(POSITIONED_GRID, initial);
    let grid = mounted.named_node("grid").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([100.0, 30.0]));
    tree.layout(layout());
    let initial_rows = rows(&tree, grid);
    let [(100, first), (101, second)] = initial_rows[..] else {
        panic!("unexpected grid: {initial_rows:?}");
    };
    let old = [first, second].map(|node| tree.occupant_id(node).unwrap());
    let bounds = [first, second].map(|node| tree.local_bounds(node).unwrap());
    let next = positioned_grid_window(2, 1..3);
    let bad = next
        .clone()
        .with_grid_geometry([100.0, 30.0], [(0, 0.0)], [(1, 5.0)])
        .unwrap();
    assert!(matches!(
        mounted.set_virtual_adapter(&mut tree, &mut store, "rows", bad),
        Err(BundleError::VirtualAdapter(
            VirtualAdapterError::InvalidGeometry
        ))
    ));
    tree.layout(layout());
    assert_eq!(rows(&tree, grid), initial_rows);
    assert!(old.iter().all(|occupant| occupant.is_live_in(&tree)));
    assert_eq!(
        [first, second].map(|node| tree.local_bounds(node).unwrap()),
        bounds
    );

    let good = next
        .with_grid_geometry([100.0, 30.0], [(0, 0.0)], [(1, 5.0), (2, 45.0)])
        .unwrap();
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", good)
        .unwrap();
    tree.layout(layout());
    assert_eq!(rows(&tree, grid), [(201, second), (202, first)]);
    assert!(old[1].is_live_in(&tree));
    assert!(!old[0].is_live_in(&tree));
    assert_eq!(tree.local_bounds(second).unwrap().x, 5.0);
}

#[test]
fn removing_grid_geometry_restores_authored_cell_flow_size_and_clip() {
    use fret_core::layout::Position;

    let initial = positioned_grid_window(1, 0..2)
        .with_grid_geometry([100.0, 30.0], [(0, 0.0)], [(0, -5.0), (1, 45.0)])
        .unwrap();
    let (mut tree, mut store, mut mounted) = mount_binary_rows(POSITIONED_GRID, initial);
    let grid = mounted.named_node("grid").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([100.0, 30.0]));
    tree.layout(layout());
    let [first, second]: [NodeId; 2] = tree.children(grid).try_into().unwrap();
    let old = [first, second].map(|node| tree.occupant_id(node).unwrap());
    assert_eq!(tree.style(first).unwrap().position, Position::Absolute);
    assert_eq!(tree.local_bounds(first).unwrap().width, 40.0);
    assert!(tree.style(first).unwrap().clip_path.is_some());

    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            positioned_grid_window(2, 0..2),
        )
        .unwrap();
    tree.layout(layout());
    assert_eq!(tree.children(grid), [first, second]);
    for (index, node) in [first, second].into_iter().enumerate() {
        assert!(old[index].is_live_in(&tree));
        assert_eq!(tree.style(node).unwrap().position, Position::Relative);
        assert!(tree.style(node).unwrap().clip_path.is_none());
        let bounds = tree.local_bounds(node).unwrap();
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (0.0, index as f32 * 8.0, 12.0, 8.0)
        );
    }
}

#[test]
fn rtl_column_prepend_preserves_reading_position_and_inline_start_frozen_band() {
    let snapshot = |revision, columns: Vec<_>, visible| {
        grid_window(
            revision,
            vec![ValueKey::U64(0)],
            columns.into_iter().map(ValueKey::U64).collect(),
            0..1,
            visible,
        )
    };
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &grid(axis: .both, w: 110px, h: 30px, direction: .rtl) {
        for cell in @virtual(rows, row_extent: 20px, col_extent: 40px, capacity: 4, rows: 1, cols: 4, frozen_cols: 1, overscan: 0) {
            text(f"{cell.col_key}")
        }
    }
}
"#,
        snapshot(1, (0..10).collect(), 1..4),
    );
    let grid = mounted.named_node("grid").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([110.0, 30.0]));
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(grid)[0], -290.0);
    assert!(tree.set_scroll_offset(grid, [-60.0, 0.0]));
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    let placed = rows(&tree, grid);
    let (frozen, body) = (placed[0].1, placed[2].1);
    let frozen_x = tree.visual_bounds(grid).unwrap().x + 70.0;
    let body_x = tree.visual_bounds(body).unwrap().x;
    assert_eq!(tree.visual_bounds(frozen).unwrap().x, frozen_x);
    assert!(tree.style(body).unwrap().clip_path.is_some());

    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            snapshot(2, [0, 99].into_iter().chain(1..10).collect(), 2..5),
        )
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(tree.scroll_offset(grid), [-100.0, 0.0]);
    assert_eq!(rows(&tree, grid), placed);
    assert_eq!(tree.visual_bounds(frozen).unwrap().x, frozen_x);
    assert_eq!(tree.visual_bounds(body).unwrap().x, body_x);
}

#[test]
fn public_grid_keys_keep_equal_string_and_integer_bytes_distinct() {
    let keys = vec![
        ValueKey::Str("aaaaaaaa".into()),
        ValueKey::I64(i64::from_le_bytes(*b"aaaaaaaa")),
    ];
    let (tree, _, mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &grid(axis: .both, w: 100px, h: 50px) {
        for cell in @virtual(rows, row_extent: 20px, col_extent: 40px, capacity: 4, rows: 2, cols: 2, overscan: 0) {
            text(f"{cell.row_key}/{cell.col_key}")
        }
    }
}
"#,
        grid_window(1, keys.clone(), keys, 0..2, 0..2),
    );
    let grid = mounted.named_node("grid").unwrap();
    let [aa, ab, ba, bb]: [&str; 4] = tree
        .children(grid)
        .iter()
        .map(|&cell| tree.text_content(cell).unwrap().as_str())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let (a, same) = aa.split_once('/').unwrap();
    let (b, other) = bb.split_once('/').unwrap();
    assert_eq!(a, same);
    assert_eq!(b, other);
    assert_ne!(a, b);
    assert_eq!(ab, format!("{a}/{b}"));
    assert_eq!(ba, format!("{b}/{a}"));
}

#[test]
fn binary_grid_projects_cell_addresses_sizes_and_frozen_bands() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &grid(axis: .both, w: 110px, h: 60px) {
        for cell, (r, c) in @virtual(rows, row_extent: 20px, col_extent: 40px,
                capacity: 12, rows: 4, cols: 3, frozen_rows: 1, frozen_cols: 1) {
            text(f"{cell.row_key}/{cell.col_key} = {cell.value}", key: f"{r}:{c}")
        }
    }
}
"#,
    )
    .unwrap();
    let snapshot = |rev, visible| {
        let revision = VirtualRevision {
            generation: 1,
            revision: rev,
        };
        let axis = |size, visible| VirtualAxisWindow {
            count: 10,
            visible,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(size),
        };
        VirtualWindowSnapshot::new(
            revision,
            Arc::new(GridKeys(revision)),
            axis(20.0, visible),
            Some(axis(40.0, 1..3)),
            (0..4).flat_map(|row| {
                (0..3).map(move |column| VirtualWindowItem {
                    row,
                    column: Some(column),
                    value: ((row * 10 + column) as i64).into(),
                    fields: vec![],
                })
            }),
        )
        .unwrap()
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 1..3)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let grid = mount.named_node("grid").unwrap();
    let [corner, header, frozen, body] =
        ["0:0", "0:1", "1:0", "1:1"].map(|key| tree.find_by_key(grid, key).unwrap());
    assert_eq!(tree.text_content(body).unwrap().as_str(), "101/201 = 11");
    let layout = || LayoutPass::new(ViewportMetrics::new([110.0, 60.0]));
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(grid), [290.0, 140.0]);
    assert!(tree.set_scroll_offset(grid, [50.0, 28.0]));
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(2, 1..4))
        .unwrap();
    tree.layout(layout());
    for (node, x, y) in [
        (corner, 50.0, 28.0),
        (header, 40.0, 28.0),
        (frozen, 50.0, 20.0),
        (body, 40.0, 20.0),
    ] {
        let rect = tree.local_bounds(node).unwrap();
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (x, y, 40.0, 20.0)
        );
    }
    assert_eq!(tree.find_by_key(grid, "1:1"), Some(body));
    assert!(tree.find_by_key(grid, "3:2").is_some());
}
