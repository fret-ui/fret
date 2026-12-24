use super::*;

#[derive(Debug)]
struct IndexKeys(VirtualRevision, usize);

impl VirtualKeyOracle for IndexKeys {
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
        Ok((index < self.1).then_some(ValueKey::U64(index as u64)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok(match key {
            ValueKey::U64(index) => usize::try_from(*index).ok().filter(|&index| index < self.1),
            _ => None,
        })
    }
}

#[test]
fn large_virtual_scroll_projects_fractional_rows_and_scroll_steps() {
    let start = 420_001;
    let count = start + 100;
    let height = 40.125_f32;
    let snapshot = |revision, height| {
        let revision = VirtualRevision {
            generation: 1,
            revision,
        };
        VirtualWindowSnapshot::new(
            revision,
            Arc::new(IndexKeys(revision, count)),
            VirtualAxisWindow {
                count,
                visible: start..start + 3,
                sticky: vec![],
                pinned: vec![],
                sizes: VirtualAxisSize::Fixed(height),
            },
            None,
            (start..start + 3).map(|row| VirtualWindowItem {
                row,
                column: None,
                value: (row as i64).into(),
                fields: vec![],
            }),
        )
        .unwrap()
    };
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 82px) {
        for item in @virtual(rows, capacity: 3, overscan: 0) { text(f"{item}") }
    }
}
"#,
        snapshot(1, height),
    );
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 82.0]));
    tree.layout(layout());
    let logical = f64::from(height) * start as f64;
    assert!(logical > f64::from(1 << 24));
    let placed = rows(&tree, list);
    for shift in [0.25, 0.5, 0.75] {
        assert!(tree.set_scroll_offset_for_reveal_f64(list, [0.0, logical + shift]));
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        assert_eq!(tree.scroll_offset_f64(list)[1], logical + shift);
        for (index, &(_, node)) in placed.iter().enumerate() {
            assert!(tree.local_bounds(node).unwrap().y.abs() < 4190.0);
            assert_eq!(
                tree.visual_bounds(node).unwrap().y,
                index as f32 * height - shift as f32
            );
        }
    }
    // Publish the new axis before flushing this subpixel scroll step. The
    // reading anchor must use the latest offset even when both round equally.
    assert!(tree.set_scroll_offset_for_reveal_f64(list, [0.0, logical + 0.875]));
    let resized = 40.25;
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(2, resized))
        .unwrap();
    for _ in 0..3 {
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
    }
    assert_eq!(
        tree.scroll_offset_f64(list)[1],
        f64::from(resized) * start as f64 + 0.875
    );
    assert_eq!(tree.visual_bounds(placed[0].1).unwrap().y, -0.875);
}

#[test]
fn a_nonvirtual_scroll_sibling_keeps_its_world_position_across_the_rebase_threshold() {
    let start = 6_554;
    let count = start + 8;
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 40px) {
        frame &sibling(w: 20px, h: 14px)
        for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) { text(f"{item}") }
    }
}
"#,
        window(1, 1, 0..count as u64, start..start + 2, vec![], vec![]),
    );
    let list = mounted.named_node("list").unwrap();
    let sibling = mounted.named_node("sibling").unwrap();
    assert_eq!(tree.parent(sibling), Some(list));
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 40.0]));
    tree.layout(layout());
    let sibling_bounds = tree.local_bounds(sibling).unwrap();
    assert_eq!(sibling_bounds.height, 14.0);
    let offset = start as f64 * 20.0;
    let row = rows(&tree, list)[0].1;
    for scroll in [offset - 16.0, offset, offset + 0.25, offset - 16.0] {
        assert!(tree.set_scroll_offset_for_reveal_f64(list, [0.0, scroll]));
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        assert_eq!(
            tree.visual_bounds(sibling).unwrap().y,
            sibling_bounds.y - scroll as f32
        );
        assert_eq!(tree.visual_bounds(row).unwrap().y, (offset - scroll) as f32);
    }
}

#[test]
fn sticky_header_tracks_scroll_and_clips_the_scrolling_row_band() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 50px) {
        for item in @virtual(rows, extent: 20px, capacity: 8) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window(1, 1, 0..10, 2..5, vec![0], vec![7]))
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let placed = rows(&tree, list);
    let [(0, header), (2, body), (3, _), (4, _), (7, pinned)] = placed[..] else {
        panic!("unexpected occupants: {placed:?}");
    };
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 50.0]));
    tree.layout(layout());
    assert!(tree.set_scroll_offset(list, [0.0, 45.0]));
    mount.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(tree.local_bounds(header).unwrap().y, 45.0);
    assert_eq!(
        tree.visual_bounds(header).unwrap().y,
        tree.visual_bounds(list).unwrap().y
    );
    assert_eq!(tree.local_bounds(pinned).unwrap().y, 140.0);
    assert!(tree.style(body).unwrap().clip_path.is_some());
    assert!(tree.style(header).unwrap().z_index > tree.style(body).unwrap().z_index);
    let quiet = allocation_counter::measure(|| mount.flush(&mut tree, &mut store).unwrap());
    assert_eq!(quiet.bytes_total, 0, "{quiet:?}");
}
