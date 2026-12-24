use super::*;

#[derive(Debug)]
struct AdvancingKeys {
    current: Mutex<Keys>,
    reads: AtomicUsize,
}

impl VirtualKeyOracle for AdvancingKeys {
    fn revision(&self) -> VirtualRevision {
        self.current.lock().unwrap().revision()
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.current.lock().unwrap().key_at(revision, axis, index)
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.current.lock().unwrap().index_of(revision, axis, key)
    }
}

fn sparse_rows(
    oracle: Arc<AdvancingKeys>,
    visible: Range<usize>,
    sticky: Vec<usize>,
    sizes: VirtualAxisSize,
) -> VirtualWindowSnapshot {
    let state = oracle.current.lock().unwrap();
    let items = visible
        .clone()
        .chain(
            sticky
                .iter()
                .copied()
                .filter(|index| !visible.contains(index)),
        )
        .map(|row| VirtualWindowItem {
            row,
            column: None,
            value: (state.1[row] as i64).into(),
            fields: vec![],
        })
        .collect::<Vec<_>>();
    let (revision, count) = (state.0, state.1.len());
    drop(state);
    VirtualWindowSnapshot::new(
        revision,
        oracle,
        VirtualAxisWindow {
            count,
            visible,
            sticky,
            pinned: vec![],
            sizes,
        },
        None,
        items,
    )
    .unwrap()
}

#[test]
fn scrolled_sparse_window_uses_saved_keys_when_a_shared_oracle_advances() {
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..12).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let snapshot = |visible| {
        sparse_rows(
            oracle.clone(),
            visible,
            vec![],
            VirtualAxisSize::Fixed(20.0),
        )
    };
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 30px) {
        for item in @virtual(rows, extent: 20px, capacity: 4, overscan: 0) { text(f"{item}") }
    }
}
"#,
        snapshot(2..6),
    );
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 30.0]));
    tree.layout(layout());
    assert!(tree.set_scroll_offset(list, [0.0, 66.0]));
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    let anchor = rows(&tree, list)[1].1;
    let y = tree.visual_bounds(anchor).unwrap().y;
    *oracle.current.lock().unwrap() = Keys(
        VirtualRevision {
            generation: 1,
            revision: 2,
        },
        [99].into_iter().chain(0..12).collect(),
    );
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(3..7))
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(rows(&tree, list)[1], (3, anchor));
    assert_eq!(tree.scroll_offset(list)[1], 86.0);
    assert_eq!(tree.visual_bounds(anchor).unwrap().y, y);
}

#[test]
fn structural_window_growth_publishes_pending_motion_preferences() {
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    col {
        text &motion($env.prefers_reduced_motion ? "reduced" : "full")
        scroll_view &list(w: 120px, h: 40px) {
            for item in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) { text(f"{item}") }
        }
    }
}
"#,
        window(1, 1, 0..2, 0..1, vec![], vec![]),
    );
    let list = mounted.named_node("list").unwrap();
    let motion = mounted.named_node("motion").unwrap();
    assert_eq!(tree.text_content(motion).unwrap().as_str(), "full");
    tree.set_reduced_motion(true);
    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            window(1, 2, 0..2, 0..2, vec![], vec![]),
        )
        .unwrap();
    assert_eq!(rows(&tree, list).len(), 2);
    assert_eq!(mounted.named_node("motion"), Some(motion));
    assert_eq!(tree.text_content(motion).unwrap().as_str(), "reduced");
}

#[test]
fn sticky_band_restores_the_first_readable_row_with_its_new_height() {
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..10).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 65px) {
        for item in @virtual(rows, capacity: 5, overscan: 0) { text(f"{item}") }
    }
}
"#,
        sparse_rows(oracle.clone(), 1..4, vec![0], VirtualAxisSize::Fixed(20.0)),
    );
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 65.0]));
    tree.layout(layout());
    assert!(tree.set_scroll_offset(list, [0.0, 25.0]));
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    let placed = rows(&tree, list);
    let (header, anchor) = (placed[0].1, placed[2].1);
    let relative = |tree: &UiTree| {
        let header = tree.visual_bounds(header).unwrap();
        tree.visual_bounds(anchor).unwrap().y - header.y - header.height
    };
    assert_eq!(relative(&tree), -5.0);

    *oracle.current.lock().unwrap() = Keys(
        VirtualRevision {
            generation: 1,
            revision: 2,
        },
        [0, 1, 99].into_iter().chain(2..10).collect(),
    );
    let sizes = VirtualAxisSize::Estimated {
        estimate: 20.0,
        measured: (0..11)
            .map(|row| (row, if row == 0 { 30.0 } else { 20.0 }))
            .collect(),
    };
    let next = sparse_rows(oracle, 1..5, vec![0], sizes);
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", next)
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(tree.scroll_offset(list)[1], 45.0);
    assert_eq!(tree.visual_bounds(header).unwrap().height, 30.0);
    assert_eq!(relative(&tree), -5.0);
}

#[test]
fn changing_one_adapter_does_not_probe_the_unrelated_focused_window() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly other: VirtualAdapter<Int>
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    col {
        scroll_view &list(w: 120px, h: 50px) {
            for item in @virtual(rows, extent: 20px, capacity: 4, overscan: 0) { text(f"{item}") }
        }
        scroll_view &editors(w: 120px, h: 50px) {
            for item in @virtual(other, extent: 20px, capacity: 4, overscan: 0) {
                row {
                    frame { text(f"{item}") }
                    text_input(key: f"{item}", value: "Editing")
                }
            }
        }
    }
}
"#,
    )
    .unwrap();
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (10..16).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert(
            "other",
            sparse_rows(oracle.clone(), 0..2, vec![], VirtualAxisSize::Fixed(20.0)),
        )
        .unwrap();
    adapters
        .insert("rows", window(1, 1, 0..6, 0..2, vec![], vec![]))
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let editors = mounted.named_node("editors").unwrap();
    let editor = tree.find_by_key(editors, "10").unwrap();
    let old = tree.occupant_id(editor).unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 100.0])));
    assert!(tree.set_focus_in(mounted.root(), editor));
    assert!(
        tree.dispatch(
            mounted.root(),
            fret_core::InputEvent::ImePreedit {
                text: "Draft".into(),
                selection_utf16: None
            },
            Default::default()
        )
        .consumed
    );
    mounted.flush(&mut tree, &mut store).unwrap();
    oracle.reads.store(0, Ordering::Relaxed);

    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            window(1, 2, 0..6, 2..4, vec![], vec![]),
        )
        .unwrap();
    assert_eq!(oracle.reads.load(Ordering::Relaxed), 0);
    let list = mounted.named_node("list").unwrap();
    assert_eq!(
        rows(&tree, list)
            .iter()
            .map(|row| row.0)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert!(old.is_live_in(&tree));
    assert_eq!(tree.focused(), Some(editor));
    assert!(tree.text_commit_is_ime(editor));
}

#[test]
fn estimated_window_does_no_work_during_layout_on_another_surface() {
    use fret_core::layout::{AxisSizing, Length, RootSizing};

    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..10).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 50px) {
        for item in @virtual(rows, capacity: 4, overscan: 0) {
            row(key: f"{item}", h: 25px)
        }
    }
}
"#,
        sparse_rows(
            oracle.clone(),
            2..6,
            vec![],
            VirtualAxisSize::Estimated {
                estimate: 20.0,
                measured: Default::default(),
            },
        ),
    );
    let list = mounted.named_node("list").unwrap();
    let root = mounted.root();
    let animated_root = tree.spawn(NodeKind::Box, Default::default());
    let child = tree
        .spawn_child(animated_root, NodeKind::Box, Default::default())
        .unwrap();
    let layout = |root| {
        LayoutPass::new(ViewportMetrics::new([120.0, 50.0])).for_root(root, RootSizing::Surface)
    };
    for _ in 0..3 {
        tree.layout(layout(root));
        mounted.flush(&mut tree, &mut store).unwrap();
    }
    assert_eq!(tree.scroll_limit(list)[1], 170.0);
    assert!(tree.set_scroll_offset(list, [0.0, 45.0]));
    tree.layout(layout(root));
    mounted.flush(&mut tree, &mut store).unwrap();
    let row = tree.find_by_key(list, "2").unwrap();
    let bounds = tree.local_bounds(row).unwrap();
    assert_eq!(bounds.height, 25.0);
    assert!(oracle.reads.swap(0, Ordering::Relaxed) > 0);
    let settled = tree.surface_geometry_revision(list);
    for height in [20.0, 25.0, 30.0] {
        tree.node_mut(child)
            .unwrap()
            .edit_style(|style| style.h = Some(AxisSizing::Fixed(Length::Px(height))))
            .unwrap();
        let global = tree.settled_layout_revision();
        tree.layout(layout(animated_root));
        assert_ne!(tree.settled_layout_revision(), global);
        assert_eq!(tree.surface_geometry_revision(list), settled);
        let allocation =
            allocation_counter::measure(|| mounted.flush(&mut tree, &mut store).unwrap());
        assert_eq!(allocation.bytes_total, 0, "{allocation:?}");
        assert_eq!(mounted.last_flush_node_count(), 0);
        assert_eq!(oracle.reads.load(Ordering::Relaxed), 0);
        assert_eq!(tree.local_bounds(row), Some(bounds));
    }
}

#[test]
fn measured_virtual_rows_restore_the_key_and_offset_after_prepend_and_growth() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 50px) {
        for item in @virtual(rows, capacity: 8) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let snapshot = |revision, keys: &[u64], visible, sizes: &[f32]| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            keys.iter()
                .map(|&key| (ValueKey::U64(key), (key as i64).into()))
                .collect(),
            visible,
            VirtualRowSize::Measured(Arc::from(sizes)),
        )
        .unwrap()
    };
    let sizes = [20.0, 30.0, 25.0, 60.0, 60.0, 40.0];
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", snapshot(1, &[1, 2, 3, 4, 5, 6], 1..5, &sizes))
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
    let original = rows(&tree, list);
    let third = original[1].1;
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 50.0]));
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(list), [0.0, 185.0]);
    assert!(tree.set_scroll_offset(list, [0.0, 57.0]));
    tree.layout(layout());
    let top = tree.visual_bounds(third).unwrap().y;
    let mut sizes = [15.0, 20.0, 30.0, 25.0, 60.0, 60.0, 40.0];
    for (revision, growth) in [(2, 0.0), (3, 26.0)] {
        sizes[1] += growth;
        mount
            .set_virtual_adapter(
                &mut tree,
                &mut store,
                "rows",
                snapshot(revision, &[0, 1, 2, 3, 4, 5, 6], 2..6, &sizes),
            )
            .unwrap();
        tree.layout(layout());
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        assert_eq!(rows(&tree, list), original);
        assert_eq!(tree.scroll_offset(list)[1], 72.0 + growth);
        assert_eq!(tree.visual_bounds(third).unwrap().y, top);
    }
}

#[test]
fn estimated_virtual_heights_remeasure_after_width_and_font_scale_change() {
    use fret_data::SurfaceEnvironment;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: $view.w, h: 100px) {
        for item in @virtual(rows, capacity: 8) {
            row(key: f"{item}", h: $view.w < 150px ? 3rem : 2rem)
        }
    }
}
"#,
    )
    .unwrap();
    let revision = VirtualRevision {
        generation: 1,
        revision: 1,
    };
    let window = VirtualWindowSnapshot::new(
        revision,
        Arc::new(Keys(revision, (0..12).collect())),
        VirtualAxisWindow {
            count: 12,
            visible: 0..4,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Estimated {
                estimate: 32.0,
                measured: [(0, 32.0)].into_iter().collect(),
            },
        },
        None,
        (0..4).map(|row| VirtualWindowItem {
            row,
            column: None,
            value: (row as i64).into(),
            fields: vec![],
        }),
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", window).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let environment = |width, scale| {
        SurfaceEnvironment::new(ViewportMetrics::new([width, 100.0]), 1.0, 1.0)
            .with_font_scale(scale)
    };
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_virtual_adapters(&adapters)
                .with_environment(environment(180.0, 1.0)),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let second = tree.find_by_key(list, "1").unwrap();
    for (width, scale, height) in [(180.0, 1.0, 32.0), (120.0, 1.0, 48.0), (120.0, 1.5, 72.0)] {
        let environment = environment(width, scale);
        mount.set_surface_environment(environment);
        for _ in 0..3 {
            mount.flush(&mut tree, &mut store).unwrap();
            tree.layout(LayoutPass::new(environment.viewport));
        }
        let bounds = tree.local_bounds(second).unwrap();
        assert_eq!((bounds.y, bounds.height), (height, height));
        assert_eq!(
            tree.scroll_limit(list)[1],
            4.0 * height + 8.0 * 32.0 - 100.0
        );
    }
}

#[test]
fn raster_scale_change_invalidates_offscreen_estimated_row_heights() {
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..12).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let snapshot = |start| {
        sparse_rows(
            oracle.clone(),
            start..start + 2,
            vec![],
            VirtualAxisSize::Estimated {
                estimate: 20.0,
                measured: Default::default(),
            },
        )
    };
    let (mut tree, mut store, mut mount) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 40px) {
        for item in @virtual(rows, capacity: 2, overscan: 0) {
            row(key: f"{item}", h: 30px)
        }
    }
}
"#,
        snapshot(0),
    );
    let list = mount.named_node("list").unwrap();
    let viewport = ViewportMetrics::new([120.0, 40.0]);
    for (start, scale, cached) in [(0, 1.0, 2), (2, 1.0, 4), (2, 1.5, 2)] {
        if start == 2 && scale == 1.0 {
            assert!(tree.set_scroll_offset_for_reveal_f64(list, [0.0, 60.0]));
            oracle.current.lock().unwrap().0.revision += 1;
            mount
                .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(start))
                .unwrap();
        }
        mount.set_surface_environment(fret_data::SurfaceEnvironment::new(viewport, 1.0, scale));
        for _ in 0..3 {
            tree.layout(LayoutPass::new(viewport));
            mount.flush(&mut tree, &mut store).unwrap();
        }
        // Only the visible rows keep their 10px correction after the DPI switch.
        assert_eq!(tree.scroll_limit(list)[1], 200.0 + 10.0 * cached as f32);
    }
}

#[test]
fn estimated_heights_follow_keys_and_evict_away_from_the_reading_window() {
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..24).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let snapshot = |start| {
        sparse_rows(
            oracle.clone(),
            start..start + 2,
            vec![],
            VirtualAxisSize::Estimated {
                estimate: 20.0,
                measured: Default::default(),
            },
        )
    };
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 40px) {
        for item in @virtual(rows, capacity: 2, overscan: 0) {
            row(key: f"{item}", h: item % 2 == 0 ? 28px : 32px)
        }
    }
}
"#,
        snapshot(10),
    );
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([120.0, 40.0]));
    for _ in 0..3 {
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
    }
    assert_eq!(tree.scroll_limit(list)[1], 460.0);
    for (revision, start, offset, cached) in [
        (2, 12, 260.5, 4),
        (3, 14, 320.5, 6),
        (4, 16, 380.5, 8),
        (5, 8, 160.5, 8),
    ] {
        assert!(tree.set_scroll_offset_for_reveal_f64(list, [0.0, offset]));
        oracle.current.lock().unwrap().0.revision = revision;
        mounted
            .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(start))
            .unwrap();
        for _ in 0..3 {
            tree.layout(layout());
            mounted.flush(&mut tree, &mut store).unwrap();
        }
        assert_eq!(tree.scroll_offset_f64(list)[1], offset);
        assert_eq!(tree.scroll_limit(list)[1], 440.0 + 10.0 * cached as f32);
        let first = tree.find_by_key(list, &start.to_string()).unwrap();
        let second = tree.find_by_key(list, &(start + 1).to_string()).unwrap();
        assert_eq!(tree.visual_bounds(first).unwrap().y, -0.5);
        assert_eq!(tree.visual_bounds(second).unwrap().y, 27.5);
    }

    // Revisiting 14 before any fresh measurement sees its retained prefix. The
    // two farthest rows, 16 and 17, supplied the only discarded measurements.
    assert!(tree.set_scroll_offset_for_reveal_f64(list, [0.0, 340.5]));
    oracle.current.lock().unwrap().0.revision = 6;
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(14))
        .unwrap();
    tree.layout(layout());
    let next = tree.find_by_key(list, "15").unwrap();
    assert_eq!(tree.visual_bounds(next).unwrap().y, 27.5);
}
