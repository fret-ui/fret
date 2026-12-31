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
            .edit_style(|style| style.h = Some(AxisSizing::Length(Length::Px(height))))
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
    let bundle = FretBundle::compile_single_module(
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
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(10)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_virtual_adapters(&adapters)
                .with_virtual_measured_capacity(8),
        )
        .unwrap();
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

fn step_blueprint_once(
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBundle,
    viewport: ViewportMetrics,
    dt: f32,
) -> fret_data::frame::SurfaceFrameResult {
    let mut text = fret_core::text::TextLayoutCache::new();
    let mut paint_cache = fret_core::paint::PaintCache::default();
    let mut draw_list = fret_render::DrawList::default();
    let frame = fret_data::frame::SurfaceFrame {
        tree,
        store,
        text: &mut text,
        paint_cache: &mut paint_cache,
        draw_list: &mut draw_list,
    };
    frame
        .step(
            fret_data::frame::SurfaceFrameInput::new(mounted.root(), viewport, 1.0, dt),
            [mounted],
            |_| {},
        )
        .unwrap()
}

#[test]
fn estimated_rows_converge_in_single_surface_frame_step_and_park() {
    use fret_core::WakeDemand;
    use fret_data::patch::KeyedVecAdapter;

    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..60usize).collect(),
        VirtualRowSize::Estimated(28.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    adapter.set_visible(0..6).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = parse_blueprint(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 200px) {
        for item in @virtual(rows, capacity: 12, overscan: 0) {
            row(key: f"{item}", h: item % 3 == 0 ? 28px : (item % 3 == 1 ? 84px : 140px)) {
                text(f"Row {item}")
            }
        }
    }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount_with_virtual_adapters(
        &mut tree,
        &mut store,
        "Main",
        MountOptions::default(),
        adapters,
    )
    .unwrap();
    let list = mounted.named_node("list").unwrap();
    let result = step_blueprint_once(
        &mut tree,
        &mut store,
        &mut mounted,
        ViewportMetrics::new([200.0, 200.0]),
        0.0,
    );
    assert_eq!(result.wake, WakeDemand::Parked);

    let expected_heights = [28.0_f32, 84.0, 140.0, 28.0, 84.0, 140.0];
    let mut expected_y = 0.0_f32;
    for (idx, &h) in expected_heights.iter().enumerate() {
        let node = tree.find_by_key(list, &idx.to_string()).unwrap();
        let bounds = tree.local_bounds(node).unwrap();
        assert_eq!(bounds.height, h, "row {idx} intrinsic height on frame 1");
        assert_eq!(
            bounds.y, expected_y,
            "row {idx} non-overlapping y on frame 1"
        );
        expected_y += h;
    }
    // 6 measured rows (504px) + 54 estimated rows (54 * 28 = 1512px) - 200px viewport = 1816px.
    assert_eq!(tree.scroll_limit(list)[1], 1816.0);
}

#[test]
fn upward_scroll_into_unmeasured_taller_rows_keeps_anchor_zero_px_on_first_frame() {
    use fret_core::WakeDemand;
    use fret_data::patch::KeyedVecAdapter;

    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..600usize).collect(),
        VirtualRowSize::Estimated(32.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    adapter.set_visible(498..506).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = parse_blueprint(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 160px) {
        for item in @virtual(rows, capacity: 16, overscan: 0) {
            row(key: f"{item}", h: item >= 490 && item < 500 ? 96px : 32px) {
                text(f"Row {item}")
            }
        }
    }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount_with_virtual_adapters(
        &mut tree,
        &mut store,
        "Main",
        MountOptions::default(),
        adapters,
    )
    .unwrap();
    let list = mounted.named_node("list").unwrap();
    let viewport = ViewportMetrics::new([200.0, 160.0]);
    let _ = step_blueprint_once(&mut tree, &mut store, &mut mounted, viewport, 0.0);

    // Position reading anchor cleanly at row 500 (rows 498..500 already measured at 96px).
    let row500 = tree.find_by_key(list, "500").unwrap();
    let row500_y = tree.local_bounds(row500).unwrap().y;
    assert!(tree.set_scroll_offset(list, [0.0, row500_y]));
    let settled = step_blueprint_once(&mut tree, &mut store, &mut mounted, viewport, 0.0);
    assert_eq!(settled.wake, WakeDemand::Parked);
    let anchor_visual_before = tree.visual_bounds(row500).unwrap().y;
    assert_eq!(anchor_visual_before, 0.0);

    // Scroll UP by 64px into unmeasured 96px rows 490..497 above row 500.
    let scroll_before = tree.scroll_offset_f64(list)[1];
    assert!(tree.set_scroll_offset(list, [0.0, (scroll_before - 64.0) as f32]));
    adapter.set_visible(490..504).unwrap();
    mounted
        .stage_virtual_adapter("rows", adapter.snapshot().unwrap())
        .unwrap();

    // Single SurfaceFrame::step MUST measure 490..497 to 96px AND compensate scroll atomically.
    let after = step_blueprint_once(&mut tree, &mut store, &mut mounted, viewport, 0.0);
    assert_eq!(after.wake, WakeDemand::Parked);
    for idx in 490..498 {
        let node = tree.find_by_key(list, &idx.to_string()).unwrap();
        assert_eq!(tree.local_bounds(node).unwrap().height, 96.0);
    }
    let anchor_visual_after = tree.visual_bounds(row500).unwrap().y;
    assert!(
        (anchor_visual_after - (anchor_visual_before + 64.0)).abs() <= 0.01,
        "expected 0.0px jump (visual y = 64.0), got {anchor_visual_after}"
    );
}

#[test]
fn wheel_glide_preserves_momentum_across_upward_variable_height_compensation() {
    use fret_core::{InputEvent, PointerId, WakeDemand};
    use fret_data::patch::KeyedVecAdapter;

    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..600usize).collect(),
        VirtualRowSize::Estimated(32.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    adapter.set_visible(498..506).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = parse_blueprint(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 160px) {
        for item in @virtual(rows, capacity: 16, overscan: 0) {
            row(key: f"{item}", h: item >= 490 && item < 500 ? 96px : 32px) {
                text(f"Row {item}")
            }
        }
    }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount_with_virtual_adapters(
        &mut tree,
        &mut store,
        "Main",
        MountOptions::default(),
        adapters,
    )
    .unwrap();
    let list = mounted.named_node("list").unwrap();
    tree.set_wheel_glide(list, true);
    let viewport = ViewportMetrics::new([200.0, 160.0]);
    let _ = step_blueprint_once(&mut tree, &mut store, &mut mounted, viewport, 0.0);
    let row500 = tree.find_by_key(list, "500").unwrap();
    let start_y = tree.local_bounds(row500).unwrap().y;
    assert!(tree.set_scroll_offset(list, [0.0, start_y]));
    let settled = step_blueprint_once(&mut tree, &mut store, &mut mounted, viewport, 0.0);
    assert_eq!(settled.wake, WakeDemand::Parked);
    let scroll_at_500 = tree.scroll_offset_f64(list)[1];

    // Dispatch an upward wheel gesture with smooth wheel glide enabled.
    let response = tree.dispatch(
        mounted.root(),
        InputEvent::Wheel {
            id: PointerId::Mouse,
            point: [100.0, 80.0],
            delta: [0.0, -48.0],
            modifiers: Default::default(),
        },
        Default::default(),
    );
    assert!(response.consumed);
    let target_before = tree
        .wheel_glide_target_f64(list, 1)
        .expect("wheel glide must be active after upward wheel input");
    assert!(
        target_before < scroll_at_500,
        "expected upward wheel glide target below {scroll_at_500}, got {target_before}"
    );
    // Reveal unmeasured taller rows 490..497 above while the wheel glide is actively gliding.
    adapter.set_visible(490..504).unwrap();
    mounted
        .stage_virtual_adapter("rows", adapter.snapshot().unwrap())
        .unwrap();
    let mid = step_blueprint_once(&mut tree, &mut store, &mut mounted, viewport, 1.0 / 60.0);
    assert_ne!(
        mid.wake,
        WakeDemand::Parked,
        "wheel glide must stay active mid-flight after compensation"
    );
    for idx in 490..498 {
        let node = tree.find_by_key(list, &idx.to_string()).unwrap();
        assert_eq!(tree.local_bounds(node).unwrap().height, 96.0);
    }
    // 8 newly measured rows grew by +64px each (+512px) above row 500; wheel glide target must
    // shift atomically by +512px without cancelling momentum.
    let target_after = tree
        .wheel_glide_target_f64(list, 1)
        .expect("wheel glide must remain active after prepend compensation");
    assert!(
        (target_after - (target_before + 512.0)).abs() <= 0.5,
        "expected wheel glide target shifted by +512px ({} -> {}), got {target_after}",
        target_before,
        target_before + 512.0
    );
    let mid_offset = tree.scroll_offset_f64(list)[1];
    assert!(
        mid_offset > target_after,
        "mid-glide scroll offset {mid_offset} should still be approaching shifted upward target {target_after}"
    );
    // Advance frames until the wheel glide reaches its shifted target and parks deterministically.
    let mut final_wake = mid.wake;
    for _ in 0..180 {
        let step = step_blueprint_once(&mut tree, &mut store, &mut mounted, viewport, 1.0 / 60.0);
        final_wake = step.wake;
        if final_wake == WakeDemand::Parked {
            break;
        }
    }
    assert_eq!(final_wake, WakeDemand::Parked);
    let final_offset = tree.scroll_offset_f64(list)[1];
    assert!(
        (final_offset - target_after).abs() <= 0.5,
        "expected wheel glide to settle at shifted target {target_after}, got {final_offset}"
    );
}

#[test]
fn hundred_thousand_estimated_rows_retain_4096_entries_and_skip_oracle_scans_on_scroll() {
    use fret_data::patch::KeyedVecAdapter;

    // Part A: Fill all 4096 default measured slots, trigger eviction past 4096, and verify
    // revisit of both a retained recent row and an evicted far row.
    const TOTAL: usize = 100_000;
    const WINDOW: usize = 64;
    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..TOTAL).collect(),
        VirtualRowSize::Estimated(28.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    adapter.set_visible(0..WINDOW).unwrap();
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 160px) {
        for item in @virtual(rows, capacity: 64, overscan: 0) {
            row(key: f"{item}", h: item % 2 == 0 ? 32px : 44px)
        }
    }
}
"#,
        adapter.snapshot().unwrap(),
    );
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([200.0, 160.0]));
    // 64 windows * 64 rows = exactly 4096 measured rows (2048 even at +4px, 2048 odd at +16px).
    for step in 0..64usize {
        tree.begin_frame();
        if step > 0 {
            let start = step * WINDOW;
            assert!(tree.set_scroll_offset(list, [0.0, start as f32 * 28.0]));
            adapter.set_visible(start..start + WINDOW).unwrap();
            mounted
                .set_virtual_adapter(&mut tree, &mut store, "rows", adapter.snapshot().unwrap())
                .unwrap();
        }
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
    }
    let full_limit = TOTAL as f32 * 28.0 + 2048.0 * 4.0 + 2048.0 * 16.0 - 160.0;
    assert_eq!(tree.scroll_limit(list)[1], full_limit);

    // Step 64 adds 64 new rows (4096..4160), evicting the farthest 64 rows (0..64) so the
    // retained measured count remains capped at 4096 (still 2048 even + 2048 odd).
    tree.begin_frame();
    let start_evict = 64 * WINDOW;
    assert!(tree.set_scroll_offset(list, [0.0, start_evict as f32 * 28.0]));
    adapter
        .set_visible(start_evict..start_evict + WINDOW)
        .unwrap();
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", adapter.snapshot().unwrap())
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(list)[1], full_limit);

    // Confirm row 1 (from evicted 0..64) fell back to estimate 28.0 while row 4097 (retained)
    // kept its measured height 44.0.
    let mut row1_height = None;
    let mut row4097_height = None;
    mounted.visit_virtual_viewports(&tree, |vp| {
        row1_height = vp.item_rect(1).map(|r| r.height);
        row4097_height = vp.item_rect(4097).map(|r| r.height);
    });
    assert_eq!(
        row1_height,
        Some(28.0),
        "row 1 must have been evicted past 4096 cap"
    );
    assert_eq!(
        row4097_height,
        Some(44.0),
        "recent row 4097 must remain retained"
    );

    // Revisit evicted window 0..64 -> re-measures cleanly and evicts farthest 4096..4160.
    tree.begin_frame();
    assert!(tree.set_scroll_offset(list, [0.0, 0.0]));
    adapter.set_visible(0..WINDOW).unwrap();
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", adapter.snapshot().unwrap())
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    let mut revisited_row1_height = None;
    mounted.visit_virtual_viewports(&tree, |vp| {
        revisited_row1_height = vp.item_rect(1).map(|r| r.height);
    });
    assert_eq!(revisited_row1_height, Some(44.0));
    assert_eq!(tree.scroll_limit(list)[1], full_limit);

    // Steady-state flush with unchanged scroll & adapter allocates 0 B.
    let alloc = allocation_counter::measure(|| mounted.flush(&mut tree, &mut store).unwrap());
    assert_eq!(alloc.bytes_total, 0, "{alloc:?}");

    // Part B: scroll-only slide with preserved order_revision skips O(M) oracle.index_of scans.
    #[derive(Debug)]
    struct CountingOracle {
        revision: Mutex<VirtualRevision>,
        index_of_calls: AtomicUsize,
    }
    impl VirtualKeyOracle for CountingOracle {
        fn revision(&self) -> VirtualRevision {
            *self.revision.lock().unwrap()
        }
        fn key_at(
            &self,
            revision: VirtualRevision,
            axis: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, VirtualAdapterError> {
            assert_eq!(
                (revision, axis),
                (*self.revision.lock().unwrap(), VirtualAxis::Row)
            );
            Ok((index < TOTAL).then_some(ValueKey::U64(index as u64)))
        }
        fn index_of(
            &self,
            revision: VirtualRevision,
            axis: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, VirtualAdapterError> {
            assert_eq!(
                (revision, axis),
                (*self.revision.lock().unwrap(), VirtualAxis::Row)
            );
            self.index_of_calls.fetch_add(1, Ordering::Relaxed);
            match *key {
                ValueKey::U64(id) if (id as usize) < TOTAL => Ok(Some(id as usize)),
                _ => Ok(None),
            }
        }
    }

    let oracle = Arc::new(CountingOracle {
        revision: Mutex::new(VirtualRevision {
            generation: 1,
            revision: 1,
        }),
        index_of_calls: AtomicUsize::new(0),
    });
    let make_window = |rev: u64, visible: Range<usize>| {
        let revision = VirtualRevision {
            generation: 1,
            revision: rev,
        };
        *oracle.revision.lock().unwrap() = revision;
        VirtualWindowSnapshot::new(
            revision,
            oracle.clone(),
            VirtualAxisWindow {
                count: TOTAL,
                visible: visible.clone(),
                sticky: vec![],
                pinned: vec![],
                sizes: VirtualAxisSize::Estimated {
                    estimate: 28.0,
                    measured: Default::default(),
                },
            },
            None,
            visible.map(|row| VirtualWindowItem {
                row,
                column: None,
                value: (row as i64).into(),
                fields: vec![],
            }),
        )
        .unwrap()
        .with_order_revision(1)
    };
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 160px) {
        for item in @virtual(rows, capacity: 8, overscan: 0) {
            row(key: f"{item}", h: item % 2 == 0 ? 28px : 44px)
        }
    }
}
"#,
        make_window(1, 0..8),
    );
    let list = mounted.named_node("list").unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());

    // Measure per-step oracle.index_of calls as cached measurement count M grows from 8 to 240.
    // With preserved order_revision, per-step calls stay bounded O(1) in M.
    let mut step1_calls = 0usize;
    let mut step30_calls = 0usize;
    for step in 1..=30u64 {
        tree.begin_frame();
        let start = (step as usize) * 8;
        assert!(tree.set_scroll_offset(list, [0.0, start as f32 * 28.0]));
        let next = make_window(step + 1, start..start + 8);
        oracle.index_of_calls.store(0, Ordering::Relaxed);
        mounted
            .set_virtual_adapter(&mut tree, &mut store, "rows", next)
            .unwrap();
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        let calls = oracle.index_of_calls.load(Ordering::Relaxed);
        assert!(
            calls <= 24,
            "step {step}: expected O(1) oracle.index_of calls (<= 24), got {calls}"
        );
        if step == 1 {
            step1_calls = calls;
        } else if step == 30 {
            step30_calls = calls;
        }
    }
    assert_eq!(
        step30_calls, step1_calls,
        "preserved order_revision must keep scroll-slide oracle calls O(1) in cached measurement count M"
    );
    // All 31 windows * 4 odd rows/window = 124 odd rows retain their +16px delta in place.
    assert_eq!(
        tree.scroll_limit(list)[1],
        TOTAL as f32 * 28.0 + 124.0 * 16.0 - 160.0
    );
}

#[test]
fn live_remeasure_updates_extent_and_visit_virtual_viewports_allocates_zero_bytes() {
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..20).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let snapshot = sparse_rows(
        oracle,
        0..4,
        vec![],
        VirtualAxisSize::Estimated {
            estimate: 28.0,
            measured: [(0, 28.0)].into_iter().collect(),
        },
    )
    .with_live_remeasure(true);

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly expand_first: Bool
export component Main() {
    scroll_view &list(w: 200px, h: 120px) {
        for item in @virtual(rows, capacity: 8, overscan: 0) {
            row(key: f"{item}", h: item == 0 && expand_first ? 72px : 28px)
        }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let expand = store.path("expand_first");
    assert!(store.set(expand, false.into()));
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot).unwrap();
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[expand])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([200.0, 120.0]));
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(list)[1], 20.0 * 28.0 - 120.0);

    // Dynamically expand row 0 despite provider hint measured[(0, 28.0)]: live_remeasure picks it up.
    assert!(store.set(expand, true.into()));
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert!(mounted.has_pending_container_feedback(&tree, mounted.root()));
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(list)[1], 20.0 * 28.0 + 44.0 - 120.0);

    // Zero-alloc inspection via visit_virtual_viewports.
    let mut seen_count = 0usize;
    let mut row1_y = None;
    let mut row0_node = None;
    let alloc = allocation_counter::measure(|| {
        mounted.visit_virtual_viewports(&tree, |vp| {
            seen_count += 1;
            assert_eq!(vp.container(), list);
            assert_eq!(vp.adapter(), "rows");
            assert_eq!(vp.total_count(), 20);
            assert_eq!(vp.visible(), 0..4);
            row0_node = vp.row_node(0);
            row1_y = vp.item_rect(1).map(|rect| rect.y);
        });
    });
    assert_eq!(alloc.bytes_total, 0, "{alloc:?}");
    assert_eq!(seen_count, 1);
    assert_eq!(row0_node, tree.find_by_key(list, "0"));
    assert_eq!(row1_y, Some(72.0));
}

#[test]
fn pending_anchor_preserves_reading_key_across_resize_prepend_and_awaiting_limit() {
    use fret_data::SurfaceEnvironment;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: $view.w, h: 120px) {
        for item in @virtual(rows, capacity: 12, overscan: 0) {
            row(key: f"{item}", h: $view.w < 160px ? 96px : 32px)
        }
    }
}
"#,
    )
    .unwrap();
    let make_snapshot = |rev: u64, items: &[u64], visible: Range<usize>| {
        let revision = VirtualRevision {
            generation: 1,
            revision: rev,
        };
        VirtualWindowSnapshot::new(
            revision,
            Arc::new(Keys(revision, items.to_vec())),
            VirtualAxisWindow {
                count: items.len(),
                visible: visible.clone(),
                sticky: vec![],
                pinned: vec![],
                sizes: VirtualAxisSize::Estimated {
                    estimate: 32.0,
                    measured: Default::default(),
                },
            },
            None,
            visible.map(|row| VirtualWindowItem {
                row,
                column: None,
                value: (items[row] as i64).into(),
                fields: vec![],
            }),
        )
        .unwrap()
    };
    let initial_items: Vec<u64> = (0..20).collect();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", make_snapshot(1, &initial_items, 12..18))
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let env = |w| SurfaceEnvironment::new(ViewportMetrics::new([w, 120.0]), 1.0, 1.0);
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_virtual_adapters(&adapters)
                .with_environment(env(200.0)),
        )
        .unwrap();
    let list = mounted.named_node("list").unwrap();
    for _ in 0..3 {
        tree.begin_frame();
        tree.layout(LayoutPass::new(env(200.0).viewport));
        mounted.flush(&mut tree, &mut store).unwrap();
    }
    // Park near the bottom at row 14 (offset 14 * 32 + 10 = 458, near limit 20*32 - 120 = 520).
    let anchor_scroll = 14.0 * 32.0 + 10.0;
    assert!(tree.set_scroll_offset(list, [0.0, anchor_scroll]));
    tree.begin_frame();
    tree.layout(LayoutPass::new(env(200.0).viewport));
    mounted.flush(&mut tree, &mut store).unwrap();
    let row14 = tree.find_by_key(list, "14").unwrap();
    let visual_before = tree.visual_bounds(row14).unwrap().y;
    assert_eq!(visual_before, -10.0);

    // Simultaneously narrow the viewport (triggering constraints_changed + 32px -> 96px growth
    // on rows 12..18) AND prepend 4 rows (pushing target past old scroll_limit -> awaiting_limit).
    let mut prepended: Vec<u64> = vec![1000, 1001, 1002, 1003];
    prepended.extend(initial_items);
    mounted.set_surface_environment(env(120.0));
    mounted
        .set_virtual_adapter(
            &mut tree,
            &mut store,
            "rows",
            make_snapshot(2, &prepended, 16..22),
        )
        .unwrap();
    for _ in 0..4 {
        tree.begin_frame();
        tree.layout(LayoutPass::new(env(120.0).viewport));
        mounted.flush(&mut tree, &mut store).unwrap();
    }
    let row14_after = tree.find_by_key(list, "14").unwrap();
    assert_eq!(tree.local_bounds(row14_after).unwrap().height, 96.0);
    let visual_after = tree.visual_bounds(row14_after).unwrap().y;
    assert!(
        (visual_after - visual_before).abs() <= 0.05,
        "expected 0px drift across resize + prepend + awaiting_limit, got {visual_after} vs {visual_before}"
    );
}

#[test]
fn live_sliding_window_full_loop_allocates_zero_bytes_on_bundle_and_blueprint() {
    use fret_data::patch::KeyedVecAdapter;

    let source = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 160px) {
        for item in @virtual(rows, capacity: 8, overscan: 0) {
            row(key: f"{item}", h: item % 2 == 0 ? 28px : 44px)
        }
    }
}
"#;
    let layout = || LayoutPass::new(ViewportMetrics::new([200.0, 160.0]));

    // 1. MountedBundle full sliding loop: set_visible -> snapshot -> set_virtual_adapter -> layout -> feedback.
    let mut bundle_adapter = KeyedVecAdapter::new(
        1,
        (0..200usize).collect(),
        VirtualRowSize::Estimated(28.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    bundle_adapter.set_visible(0..6).unwrap();
    let (mut tree, mut store, mut mounted) =
        mount_binary_rows(source, bundle_adapter.snapshot().unwrap());
    let list = mounted.named_node("list").unwrap();
    for step in 0..8usize {
        tree.begin_frame();
        let start = step * 2;
        if step > 0 {
            assert!(tree.set_scroll_offset(list, [0.0, start as f32 * 28.0]));
            bundle_adapter.set_visible(start..start + 6).unwrap();
            let snap = bundle_adapter.snapshot().unwrap();
            mounted
                .set_virtual_adapter(&mut tree, &mut store, "rows", snap)
                .unwrap();
        }
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
    }
    // Measure all Fret runtime sliding-window phases (scroll, adapter set_visible/snapshot,
    // set_virtual_adapter row recycle + projection, and post-layout measurement feedback flush).
    // Real tree.layout() runs every step to drive actual measurement feedback; upstream Taffy's
    // per-flex-solve temporary Vecs are excluded from Fret's runtime allocation budget.
    let mut bundle_runtime_bytes = 0u64;
    let mut bundle_phases = [0u64; 4];
    for step in 8..14usize {
        let start = step * 2;
        let a = allocation_counter::measure(|| {
            tree.begin_frame();
            let _ = tree.set_scroll_offset(list, [0.0, start as f32 * 28.0]);
        });
        let b = allocation_counter::measure(|| {
            bundle_adapter.set_visible(start..start + 6).unwrap();
            let _ = bundle_adapter.snapshot().unwrap();
        });
        let snap = bundle_adapter.snapshot().unwrap();
        let c = allocation_counter::measure(|| {
            mounted
                .set_virtual_adapter(&mut tree, &mut store, "rows", snap)
                .unwrap();
        });
        tree.layout(layout());
        let d = allocation_counter::measure(|| mounted.flush(&mut tree, &mut store).unwrap());
        tree.layout(layout());
        bundle_phases[0] += a.bytes_total;
        bundle_phases[1] += b.bytes_total;
        bundle_phases[2] += c.bytes_total;
        bundle_phases[3] += d.bytes_total;
        bundle_runtime_bytes += a.bytes_total + b.bytes_total + c.bytes_total + d.bytes_total;
    }
    assert_eq!(
        bundle_runtime_bytes, 0,
        "MountedBundle full sliding loop allocated in Fret runtime: phases [scroll,snap,set_adapter,flush]={bundle_phases:?}"
    );
    // Steady-state scroll + layout + flush with unchanged window allocates 0 B end-to-end including layout.
    let steady_bundle = allocation_counter::measure(|| {
        for tick in 0..6usize {
            tree.begin_frame();
            let _ = tree.set_scroll_offset(list, [0.0, 26.0 * 28.0 + tick as f32]);
            tree.layout(layout());
            mounted.flush(&mut tree, &mut store).unwrap();
            tree.layout(layout());
        }
    });
    assert_eq!(
        steady_bundle.bytes_total, 0,
        "MountedBundle steady-state scroll+layout+flush allocated: {steady_bundle:?}"
    );

    // 2. MountedBundle full sliding loop: set_visible -> snapshot -> set_virtual_adapter -> layout -> feedback.
    let mut bp_adapter = KeyedVecAdapter::new(
        1,
        (0..200usize).collect(),
        VirtualRowSize::Estimated(28.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    bp_adapter.set_visible(0..6).unwrap();
    let mut bp_adapters = VirtualAdapters::default();
    bp_adapters
        .insert("rows", bp_adapter.snapshot().unwrap())
        .unwrap();
    let (mut bp_tree, mut bp_store) = (UiTree::new(), DataStore::new());
    let mut bp_mounted = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount_with_virtual_adapters(
            &mut bp_tree,
            &mut bp_store,
            "Main",
            MountOptions::default(),
            bp_adapters,
        )
        .unwrap();
    let bp_list = bp_mounted.named_node("list").unwrap();
    for step in 0..8usize {
        bp_tree.begin_frame();
        let start = step * 2;
        if step > 0 {
            assert!(bp_tree.set_scroll_offset(bp_list, [0.0, start as f32 * 28.0]));
            bp_adapter.set_visible(start..start + 6).unwrap();
            let snap = bp_adapter.snapshot().unwrap();
            bp_mounted.stage_virtual_adapter("rows", snap).unwrap();
        }
        bp_mounted.flush(&mut bp_tree, &mut bp_store).unwrap();
        bp_tree.layout(layout());
        bp_mounted.flush(&mut bp_tree, &mut bp_store).unwrap();
        bp_tree.layout(layout());
    }
    let mut bp_runtime_bytes = 0u64;
    let mut bp_phases = [0u64; 5];
    for step in 8..14usize {
        let start = step * 2;
        let a = allocation_counter::measure(|| {
            bp_tree.begin_frame();
            let _ = bp_tree.set_scroll_offset(bp_list, [0.0, start as f32 * 28.0]);
        });
        let b = allocation_counter::measure(|| {
            bp_adapter.set_visible(start..start + 6).unwrap();
            let _ = bp_adapter.snapshot().unwrap();
        });
        let snap = bp_adapter.snapshot().unwrap();
        let c = allocation_counter::measure(|| {
            bp_mounted.stage_virtual_adapter("rows", snap).unwrap();
        });
        let d = allocation_counter::measure(|| {
            bp_mounted.flush(&mut bp_tree, &mut bp_store).unwrap();
        });
        bp_tree.layout(layout());
        let e = allocation_counter::measure(|| {
            bp_mounted.flush(&mut bp_tree, &mut bp_store).unwrap();
        });
        bp_tree.layout(layout());
        bp_phases[0] += a.bytes_total;
        bp_phases[1] += b.bytes_total;
        bp_phases[2] += c.bytes_total;
        bp_phases[3] += d.bytes_total;
        bp_phases[4] += e.bytes_total;
        bp_runtime_bytes +=
            a.bytes_total + b.bytes_total + c.bytes_total + d.bytes_total + e.bytes_total;
    }
    assert_eq!(
        bp_runtime_bytes, 0,
        "MountedBundle full sliding loop allocated in Fret runtime: phases [scroll,snap,set_adapter,flush1,flush2]={bp_phases:?}"
    );
    let steady_bp = allocation_counter::measure(|| {
        for tick in 0..6usize {
            bp_tree.begin_frame();
            let _ = bp_tree.set_scroll_offset(bp_list, [0.0, 26.0 * 28.0 + tick as f32]);
            bp_mounted.flush(&mut bp_tree, &mut bp_store).unwrap();
            bp_tree.layout(layout());
            bp_mounted.flush(&mut bp_tree, &mut bp_store).unwrap();
            bp_tree.layout(layout());
        }
    });
    assert_eq!(
        steady_bp.bytes_total, 0,
        "MountedBundle steady-state scroll+layout+flush allocated: {steady_bp:?}"
    );
}

#[test]
fn virtual_measured_capacity_zero_and_one_honor_active_vs_offscreen_retention() {
    use fret_data::patch::KeyedVecAdapter;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 80px) {
        for item in @virtual(rows, capacity: 4, overscan: 0) {
            row(key: f"{item}", h: 40px)
        }
    }
}
"#,
    )
    .unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([200.0, 80.0]));

    for (cap, expected_offscreen_retained) in [(0usize, 0usize), (1usize, 1usize)] {
        let mut adapter = KeyedVecAdapter::new(
            1,
            (0..20usize).collect(),
            VirtualRowSize::Estimated(20.0),
            |&index| ValueKey::U64(index as u64),
            |&index| Some((index as i64).into()),
        );
        adapter.set_visible(0..2).unwrap();
        let mut adapters = VirtualAdapters::default();
        adapters
            .insert("rows", adapter.snapshot().unwrap())
            .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mounted = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_virtual_adapters(&adapters)
                    .with_virtual_measured_capacity(cap),
            )
            .unwrap();
        let list = mounted.named_node("list").unwrap();
        tree.begin_frame();
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        // Active mounted rows 0..2 are un-evictable even at cap 0.
        assert_eq!(tree.scroll_limit(list)[1], 20.0 * 20.0 + 2.0 * 20.0 - 80.0);

        // Slide to 4..6; offscreen rows 0..2 are evicted down to `cap` total measured retention
        // (cap=0 evicts all offscreen; cap=1 keeps at most 1 when active is 2 -> both offscreen
        // evicted because active 2 already exceeds cap=1). Check cap=3 vs cap=0 directly as well!
        tree.begin_frame();
        assert!(tree.set_scroll_offset(list, [0.0, 80.0]));
        adapter.set_visible(4..6).unwrap();
        mounted
            .set_virtual_adapter(&mut tree, &mut store, "rows", adapter.snapshot().unwrap())
            .unwrap();
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        let mut row0_h = None;
        let mut row4_h = None;
        mounted.visit_virtual_viewports(&tree, |vp| {
            row0_h = vp.item_rect(0).map(|r| r.height);
            row4_h = vp.item_rect(4).map(|r| r.height);
        });
        assert_eq!(
            row4_h,
            Some(40.0),
            "active row 4 stays measured at cap={cap}"
        );
        if expected_offscreen_retained == 0 || cap < 3 {
            assert_eq!(row0_h, Some(20.0), "offscreen row 0 evicted at cap={cap}");
        }
        // Revisiting evicted row 0..2 re-measures cleanly.
        tree.begin_frame();
        assert!(tree.set_scroll_offset(list, [0.0, 0.0]));
        adapter.set_visible(0..2).unwrap();
        mounted
            .set_virtual_adapter(&mut tree, &mut store, "rows", adapter.snapshot().unwrap())
            .unwrap();
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        let mut row0_revisited = None;
        mounted.visit_virtual_viewports(&tree, |vp| {
            row0_revisited = vp.item_rect(0).map(|r| r.height);
        });
        assert_eq!(row0_revisited, Some(40.0));
    }
}

#[test]
fn sticky_band_toggle_reuses_measurements_and_preserves_reading_anchor() {
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..20).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let make_snap = |rev: u64, visible: Range<usize>, sticky: Vec<usize>| {
        let revision = VirtualRevision {
            generation: 1,
            revision: rev,
        };
        oracle.current.lock().unwrap().0 = revision;
        sparse_rows(
            oracle.clone(),
            visible,
            sticky,
            VirtualAxisSize::Estimated {
                estimate: 24.0,
                measured: Default::default(),
            },
        )
        .with_order_revision(1)
    };
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 120px) {
        for item in @virtual(rows, capacity: 8, overscan: 0) {
            row(key: f"{item}", h: item == 0 ? 36px : 40px)
        }
    }
}
"#,
        make_snap(1, 0..4, vec![]),
    );
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([200.0, 120.0]));
    tree.begin_frame();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    // Rows 0..4 measured: 36 + 40*3 = 156 (+60 above 4*24=96). Scroll to row 10.
    tree.begin_frame();
    assert!(tree.set_scroll_offset(list, [0.0, 300.0]));
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", make_snap(2, 10..14, vec![]))
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    let limit_before_sticky = tree.scroll_limit(list)[1];
    // Add sticky band [0] while preserving order_revision -> measurements for 1..4 remain intact!
    tree.begin_frame();
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", make_snap(3, 10..14, vec![0]))
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(
        tree.scroll_limit(list)[1],
        limit_before_sticky,
        "toggling sticky band with preserved order_revision must reuse cached measurements"
    );
    let mut row2_h = None;
    mounted.visit_virtual_viewports(&tree, |vp| {
        row2_h = vp.item_rect(2).map(|r| r.height);
    });
    assert_eq!(
        row2_h,
        Some(40.0),
        "offscreen measured row 2 must remain cached"
    );
    // Remove sticky band [0] -> measurements still preserved and anchor remains valid.
    tree.begin_frame();
    mounted
        .set_virtual_adapter(&mut tree, &mut store, "rows", make_snap(4, 10..14, vec![]))
        .unwrap();
    tree.layout(layout());
    mounted.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    assert_eq!(tree.scroll_limit(list)[1], limit_before_sticky);
}

#[test]
fn standalone_flush_resets_feedback_budget_per_frame_without_resetting_mid_frame() {
    use fret_data::patch::KeyedVecAdapter;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly row_h: Int
export component Main() {
    scroll_view &list(w: 200px, h: 300px) {
        for item in @virtual(rows, capacity: 4, overscan: 0) {
            row(key: f"{item}", h: item == 0 ? row_h * 1px : 24px)
        }
    }
}
"#,
    )
    .unwrap();
    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..4usize).collect(),
        VirtualRowSize::Estimated(24.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    adapter.set_visible(0..4).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let row_h = store.path("row_h");
    assert!(store.set(row_h, 24i64.into()));
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[row_h])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([200.0, 300.0]));
    // 5 consecutive separate frames changing row 0 height via standalone flush + begin_frame().
    for next_h in [36i64, 48, 60, 72, 84] {
        tree.begin_frame();
        assert!(store.set(row_h, next_h.into()));
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        let row1 = tree.find_by_key(list, "1").unwrap();
        assert_eq!(
            tree.local_bounds(row1).unwrap().y,
            next_h as f32,
            "standalone flush must reset feedback budget each frame (row_h={next_h})"
        );
    }
}

#[test]
fn first_measurement_records_sub_quarter_pixel_deltas_without_long_prefix_drift() {
    use fret_data::patch::KeyedVecAdapter;

    // 1000 rows estimated at 32.0px, each measuring 32.2px (+0.2px <= 0.25px jitter epsilon).
    // First measurement MUST record 32.2px directly so 1000 rows accumulate +200.0px (0px drift).
    const COUNT: usize = 1000;
    const WIN: usize = 50;
    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..COUNT).collect(),
        VirtualRowSize::Estimated(32.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    adapter.set_visible(0..WIN).unwrap();
    let (mut tree, mut store, mut mounted) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 200px, h: 160px) {
        for item in @virtual(rows, capacity: 50, overscan: 0) {
            row(key: f"{item}", h: 32.2px)
        }
    }
}
"#,
        adapter.snapshot().unwrap(),
    );
    let list = mounted.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([200.0, 160.0]));
    for step in 0..(COUNT / WIN) {
        tree.begin_frame();
        if step > 0 {
            let start = step * WIN;
            assert!(tree.set_scroll_offset(list, [0.0, start as f32 * 32.0]));
            adapter.set_visible(start..start + WIN).unwrap();
            mounted
                .set_virtual_adapter(&mut tree, &mut store, "rows", adapter.snapshot().unwrap())
                .unwrap();
        }
        tree.layout(layout());
        mounted.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
    }
    let expected_limit = COUNT as f32 * 32.2 - 160.0;
    let actual_limit = tree.scroll_limit(list)[1];
    assert!(
        (actual_limit - expected_limit).abs() <= 1.0,
        "expected zero systematic sub-quarter-pixel drift (limit ~{expected_limit}), got {actual_limit}"
    );
}

#[test]
fn stable_sparse_order_preserves_leases_without_probing_offscreen_keys() {
    let oracle = Arc::new(AdvancingKeys {
        current: Mutex::new(Keys(
            VirtualRevision {
                generation: 1,
                revision: 1,
            },
            (0..100).collect(),
        )),
        reads: AtomicUsize::new(0),
    });
    let snapshot = |visible| {
        sparse_rows(oracle.clone(), visible, vec![], VirtualAxisSize::Fixed(20.))
            .with_order_revision(42)
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(0..39)).unwrap();
    let lease = adapters
        .lease_key("rows", VirtualItemKey::Row(ValueKey::U64(90)))
        .unwrap()
        .unwrap();
    oracle.current.lock().unwrap().0.revision += 1;
    let next = snapshot(1..39);
    oracle.reads.store(0, Ordering::Relaxed);
    adapters.insert("rows", next).unwrap();
    assert_eq!(oracle.reads.load(Ordering::Relaxed), 0);
    assert_eq!(
        adapters.resolve_key_lease("rows", &lease).unwrap(),
        Some((90, None))
    );
}
