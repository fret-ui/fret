use super::*;

#[test]
fn same_key_virtual_row_rebuilds_its_theme_selected_eager_loop() {
    let snapshot = |revision, enabled: bool| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            vec![(ValueKey::U64(7), enabled.into())],
            0..1,
            VirtualRowSize::Fixed(24.0),
        )
        .unwrap()
    };
    let (mut tree, mut store, mut mount) = mount_binary_rows(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Bool>
tokens Palette { expanded: Bool = false }
theme expanded for Palette { expanded = true }
export component Main() {
    scroll_view &list(w: 120px, h: 80px) {
        for item in @virtual(rows, extent: 24px, capacity: 1, overscan: 0) {
            col @theme(apply: item ? expanded : Palette) {
                for number in ($Palette.expanded ? [1, 2] : [1]) key number { text(f"{number}") }
            }
        }
    }
}
"#,
        snapshot(1, false),
    );
    let list = mount.named_node("list").unwrap();
    let [row]: [_; 1] = tree.children(list).try_into().unwrap();
    let occupant = tree.occupant_id(row).unwrap();
    let first = tree.children(row)[0];
    assert_eq!(rows(&tree, row), [(1, first)]);

    for (revision, enabled) in [(2, true), (3, false)] {
        mount
            .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(revision, enabled))
            .unwrap();
        assert_eq!(tree.children(list), [row]);
        assert_eq!(tree.occupant_id(row), Some(occupant));
        assert_eq!(tree.children(row)[0], first);
        let values = rows(&tree, row)
            .into_iter()
            .map(|(value, _)| value)
            .collect::<Vec<_>>();
        assert_eq!(values, if enabled { &[1, 2][..] } else { &[1][..] });
    }
}

#[test]
fn updating_a_virtual_extent_repositions_rows_and_changes_the_live_scroll_range() {
    use fret_core::layout::Length;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly row_height: Length
export component Main() {
    scroll_view &list(w: 100px, h: 30px, axis: .y) {
        for item in @virtual(rows, extent: row_height, capacity: 3, overscan: 0) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let height = store.path("row_height");
    assert!(store.set(height, Length::Px(20.0).into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window(1, 1, 0..3, 0..3, vec![], vec![]))
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[height])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let initial = rows(&tree, list);
    let last = initial[2].1;
    let layout = || LayoutPass::new(ViewportMetrics::new([100.0, 30.0]));
    for extent in [20.0, 28.0, 20.0] {
        let _ = store.set(height, Length::Px(extent).into());
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        assert_eq!(rows(&tree, list), initial);
        let bounds = tree.local_bounds(last).unwrap();
        assert_eq!((bounds.y, bounds.height), (2.0 * extent, extent));
        assert_eq!(tree.scroll_limit(list), [0.0, 3.0 * extent - 30.0]);
        assert!(tree.set_scroll_offset(list, [0.0, f32::MAX]));
        tree.layout(layout());
        let view = tree.scroll_viewport_rect(list).unwrap();
        let bounds = tree.visual_bounds(last).unwrap();
        assert_eq!(bounds.y + bounds.height, view.y + view.height);
        assert!(tree.set_scroll_offset(list, [0.0; 2]));
    }
}

#[test]
fn updating_virtual_grid_extents_repositions_cells_and_keeps_the_last_cell_reachable() {
    use fret_core::layout::Length;

    let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly row_height: Length
extern readonly col_width: Length
export component Main() {
    scroll_view &grid(w: 70px, h: 35px, axis: .both) {
        for cell in @virtual(rows, row_extent: row_height, col_extent: col_width, capacity: 6, rows: 2, cols: 3, overscan: 0) {
            text(f"{cell.value}")
        }
    }
}
"#).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [height, width] = ["row_height", "col_width"].map(|name| store.path(name));
    assert!(store.set(height, Length::Px(20.0).into()));
    assert!(store.set(width, Length::Px(40.0).into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert(
            "rows",
            grid_window(
                1,
                (0..2).map(ValueKey::U64).collect(),
                (10..13).map(ValueKey::U64).collect(),
                0..2,
                0..3,
            ),
        )
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[height, width])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let grid = mount.named_node("grid").unwrap();
    let initial = rows(&tree, grid);
    let last = initial[5].1;
    let layout = || LayoutPass::new(ViewportMetrics::new([70.0, 35.0]));
    for (row_extent, col_extent) in [(20.0, 40.0), (30.0, 40.0), (30.0, 50.0), (20.0, 40.0)] {
        let _ = store.set(height, Length::Px(row_extent).into());
        let _ = store.set(width, Length::Px(col_extent).into());
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(layout());
        assert_eq!(rows(&tree, grid), initial);
        let bounds = tree.local_bounds(last).unwrap();
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (2.0 * col_extent, row_extent, col_extent, row_extent)
        );
        assert_eq!(
            tree.scroll_limit(grid),
            [3.0 * col_extent - 70.0, 2.0 * row_extent - 35.0]
        );
        assert!(tree.set_scroll_offset(grid, [f32::MAX; 2]));
        tree.layout(layout());
        let view = tree.scroll_viewport_rect(grid).unwrap();
        let bounds = tree.visual_bounds(last).unwrap();
        assert_eq!(
            [bounds.x + bounds.width, bounds.y + bounds.height],
            [view.x + view.width, view.y + view.height]
        );
        assert!(tree.set_scroll_offset(grid, [0.0; 2]));
    }
}

#[test]
fn mixed_unit_virtual_extent_updates_with_the_binding_and_density() {
    use fret_core::layout::Length;
    use fret_data::SurfaceEnvironment;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly row_height: Length
export component Main() {
    scroll_view &list(w: 100px, h: 30px, axis: .y) {
        for item in @virtual(rows, extent: row_height + 4dp, capacity: 3) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let height = store.path("row_height");
    assert!(store.set(height, Length::Px(20.0).into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window(1, 1, 0..3, 0..3, vec![], vec![]))
        .unwrap();
    let viewport = ViewportMetrics::new([100.0, 30.0]);
    let environment = |density| SurfaceEnvironment::new(viewport, 1.0, 1.0).with_hud_scale(density);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[height])
                .with_virtual_adapters(&adapters)
                .with_environment(environment(1.0)),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let initial = rows(&tree, list);
    let last = initial[2].1;
    for (base, density, extent) in [
        (20.0, 1.0, 24.0),
        (28.0, 1.0, 32.0),
        (28.0, 1.5, 34.0),
        (28.0, 2.0, 36.0),
    ] {
        let _ = store.set(height, Length::Px(base).into());
        mount.set_surface_environment(environment(density));
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(viewport));
        assert_eq!(rows(&tree, list), initial);
        let bounds = tree.local_bounds(last).unwrap();
        assert_eq!((bounds.y, bounds.height), (2.0 * extent, extent));
        assert_eq!(tree.scroll_limit(list), [0.0, 3.0 * extent - 30.0]);
    }

    let before = tree.local_bounds(last);
    for invalid in [
        Length::Percent(10.0),
        Length::Px(-8.0),
        Length::Px(-9.0),
        Length::Rem(f32::MAX),
    ] {
        assert!(store.set(height, invalid.into()));
        assert!(mount.flush(&mut tree, &mut store).is_err(), "{invalid:?}");
        assert_eq!(rows(&tree, list), initial);
        assert_eq!(tree.local_bounds(last), before);
        assert_eq!(tree.scroll_limit(list), [0.0, 78.0]);
    }
}

#[test]
fn a_hidden_virtual_window_defers_mixed_unit_extent_until_it_is_visible() {
    use fret_core::layout::Length;
    use fret_data::SurfaceEnvironment;

    let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly result_extent: Length
export component Main() {
    scroll_view &list(w: 100px, h: 30px, axis: .y) {
        for item in @virtual(rows, extent: max(24dp, 1.4rem + 6dp), capacity: 8, overscan: 1, when: result_extent > 0dp) {
            text(f"{item}")
        }
    }
}
"#).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let result = store.path("result_extent");
    assert!(store.set(result, Length::Px(0.0).into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window(1, 1, 0..3, 0..3, vec![], vec![]))
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[result])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    assert!(rows(&tree, list).is_empty());

    assert!(store.set(result, Length::Px(100.0).into()));
    let mut viewport = ViewportMetrics::new([100.0, 30.0]);
    for font_size in [None, Some(32.0)] {
        if let Some(font_size) = font_size {
            viewport.root_font_size = font_size;
            mount.set_surface_environment(SurfaceEnvironment::new(viewport, 1.0, 1.0));
        }
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(viewport));
        let visible = rows(&tree, list);
        assert_eq!(visible.len(), 3);
        let extent = (1.4 * viewport.root_font_size + 6.0).max(24.0);
        assert!((tree.local_bounds(visible[2].1).unwrap().y - 2.0 * extent).abs() < 0.01);
    }

    assert!(store.set(result, Length::Px(0.0).into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(rows(&tree, list).is_empty());
}

#[test]
fn viewport_relative_virtual_extent_defers_until_layout_and_tracks_resize() {
    use fret_core::layout::Length;

    for (expr, expected_500, expected_800, expected_30) in [
        ("max(10px, 20vw)", 100.0_f32, 160.0_f32, 10.0_f32),
        ("max(10vw, 20vw)", 100.0_f32, 160.0_f32, 6.0_f32),
    ] {
        let source = format!(
            r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {{
    scroll_view &list(w: 100vw, h: 200px, axis: .y) {{
        for item in @virtual(rows, extent: {expr}, capacity: 4, overscan: 0) {{ text(f"{{item}}") }}
    }}
}}
"#
        );
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut adapters = VirtualAdapters::default();
        adapters
            .insert("rows", window(1, 1, 0..3, 0..3, vec![], vec![]))
            .unwrap();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_virtual_adapters(&adapters),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        for (width, expected) in [
            (500.0, expected_500),
            (800.0, expected_800),
            (30.0, expected_30),
        ] {
            let pass = || LayoutPass::new(ViewportMetrics::new([width, 200.0]));
            tree.layout(pass());
            mount.flush(&mut tree, &mut store).unwrap();
            tree.layout(pass());
            let visible = rows(&tree, list);
            assert_eq!(visible.len(), 3, "{expr} at {width}");
            let actual = tree.local_bounds(visible[2].1).unwrap().y;
            assert!(
                (actual - 2.0 * expected).abs() < 0.05,
                "{expr} at {width}: expected row 2 y={}, got {actual}",
                2.0 * expected
            );
        }
    }

    // Shared `let`, component `computed`, and inline mixed-unit extents behave identically without env.
    for (decl, use_expr) in [
        ("", "max(24dp, 1.4rem + 6dp)"),
        ("let step = max(24dp, 1.4rem + 6dp)\n", "step"),
        ("computed step: Length = max(24dp, 1.4rem + 6dp)\n", "step"),
    ] {
        let source = format!(
            r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {{
    {decl}scroll_view &list(w: 120px, h: 120px, axis: .y) {{
        for item in @virtual(rows, extent: {use_expr}, capacity: 4, overscan: 0) {{ text(f"{{item}}") }}
    }}
}}
"#
        );
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut adapters = VirtualAdapters::default();
        adapters
            .insert("rows", window(1, 1, 0..3, 0..3, vec![], vec![]))
            .unwrap();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_virtual_adapters(&adapters),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        let pass = || LayoutPass::new(ViewportMetrics::new([120.0, 120.0]));
        tree.layout(pass());
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(pass());
        let visible = rows(&tree, list);
        assert_eq!(visible.len(), 3);
        let expected = (1.4 * 16.0 + 6.0_f32).max(24.0);
        let actual = tree.local_bounds(visible[2].1).unwrap().y;
        assert!((actual - 2.0 * expected).abs() < 0.05, "{decl}: {actual}");
    }

    // `@virtual(when: $view.is_rtl)` reads the real tree direction.
    let rtl_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 100px, h: 60px, axis: .y) {
        for item in @virtual(rows, extent: 1.5rem, when: $view.is_rtl) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window(1, 1, 0..2, 0..2, vec![], vec![]))
        .unwrap();
    let mut mount = rtl_bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    assert!(rows(&tree, list).is_empty());
    tree.set_root_language(fret_core::Direction::Rtl, None);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(rows(&tree, list).len(), 2);

    // Dynamic hidden -> visible -> invalid -> hidden matrix + E205 on negative mixed-unit length + E410.
    let dynamic_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly extent: Length
extern readonly show: Bool
export component Main() {
    scroll_view &list(w: 100px, h: 60px, axis: .y) {
        for item in @virtual(rows, extent: extent + 0rem, capacity: 4, when: show) { text(f"{item}") }
    }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [extent_path, show_path] = ["extent", "show"].map(|name| store.path(name));
    assert!(store.set(extent_path, Length::Px(0.0).into()));
    assert!(store.set(show_path, false.into()));
    let mut mount = dynamic_bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[extent_path, show_path])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    assert!(rows(&tree, list).is_empty());

    assert!(store.set(extent_path, Length::Px(-1.0).into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(rows(&tree, list).is_empty());

    assert!(store.set(extent_path, Length::Px(24.0).into()));
    assert!(store.set(show_path, true.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let shown = rows(&tree, list);
    assert_eq!(shown.len(), 2);

    // Negative mixed-unit extent (`-40px + 1rem` style via `0rem` / `-40px`) returns E205 and keeps prior frame.
    let ingress = store.enable_ingress();
    for bad in [Length::Px(0.0), Length::Px(-40.0)] {
        ingress.submit(extent_path, bad.into());
        let error = store
            .publish_frame_with_bundles(&mut tree, [], [&mut mount])
            .unwrap_err();
        assert!(error.message.contains("E205"), "{error}");
        assert_eq!(rows(&tree, list), shown);
    }
    assert!(store.set(show_path, false.into()));
    assert!(store.set(extent_path, Length::Px(0.0).into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(rows(&tree, list).is_empty());

    // Hidden -> visible with missing adapter fails with E410.
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [extent_path, show_path] = ["extent", "show"].map(|name| store.path(name));
    assert!(store.set(extent_path, Length::Px(24.0).into()));
    assert!(store.set(show_path, false.into()));
    let mut mount = dynamic_bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[extent_path, show_path]),
        )
        .unwrap();
    assert!(store.set(show_path, true.into()));
    let error = mount.flush(&mut tree, &mut store).unwrap_err();
    assert_eq!(error.diagnostic_code(), "E410", "{error}");
}

#[test]
fn invalid_viewport_relative_virtual_extent_rejects_the_frame_before_publication() {
    use fret_core::layout::Length;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly row_height: Length
extern readonly show_detail: Bool
export component Main() {
    scroll_view &list(w: 100px, h: 30px, axis: .y) {
        for item in @virtual(rows, extent: row_height + 10vw, capacity: 3) { text(f"{item}") }
    }
    if show_detail { frame &detail }
}
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [height, show_detail] = ["row_height", "show_detail"].map(|name| store.path(name));
    assert!(store.set(height, Length::Px(20.0).into()));
    assert!(store.set(show_detail, false.into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", window(1, 1, 0..3, 0..3, vec![], vec![]))
        .unwrap();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[height, show_detail])
                .with_virtual_adapters(&adapters),
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let layout = || LayoutPass::new(ViewportMetrics::new([100.0, 30.0]));
    tree.layout(layout());
    mount.flush(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    let initial = rows(&tree, list);
    let occupants: Vec<_> = initial
        .iter()
        .map(|&(_, node)| tree.occupant_id(node).unwrap())
        .collect();
    let last = initial[2].1;
    let bounds = tree.local_bounds(last);
    assert_eq!(bounds.unwrap().height, 30.0);
    assert_eq!(tree.scroll_limit(list), [0.0, 60.0]);
    assert!(tree.set_scroll_offset(list, [0.0, 15.0]));

    let ingress = store.enable_ingress();
    ingress.submit(show_detail, true.into());
    let revision = store.value_revision();
    let _ = mount.take_delta();
    for invalid in [Length::Px(-20.0), Length::Px(-10.0), Length::Rem(f32::MAX)] {
        ingress.submit(height, invalid.into());
        let error = store
            .publish_frame_with_bundles(&mut tree, [], [&mut mount])
            .unwrap_err();
        assert!(
            error.message.contains("E205")
                && error
                    .message
                    .contains("virtual extent requires a positive non-percent length"),
            "{error}"
        );
        assert!(mount.named_node("detail").is_none());
        assert_eq!(mount.take_delta(), Default::default());
        assert_eq!(store.value_revision(), revision);
        assert_eq!(store.get(height), Some(&Length::Px(20.0).into()));
        assert!(!ingress.is_empty());
        tree.layout(layout());
        assert_eq!(rows(&tree, list), initial);
        assert!(occupants.iter().all(|id| id.is_live_in(&tree)));
        assert_eq!(tree.local_bounds(last), bounds);
        assert_eq!(tree.scroll_limit(list), [0.0, 60.0]);
        assert_eq!(tree.scroll_offset(list), [0.0, 15.0]);
    }

    ingress.submit(height, Length::Px(24.0).into());
    store
        .publish_frame_with_bundles(&mut tree, [], [&mut mount])
        .unwrap();
    tree.layout(layout());
    assert!(mount.named_node("detail").is_some());
    assert_eq!(rows(&tree, list), initial);
    assert_eq!(tree.local_bounds(last).unwrap().height, 34.0);
    assert_eq!(tree.scroll_limit(list), [0.0, 72.0]);
    assert!(ingress.is_empty());
}

#[test]
fn mixed_unit_virtual_grid_extents_update_with_bindings_and_viewport_metrics() {
    use fret_core::layout::Length;
    use fret_data::SurfaceEnvironment;

    let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly row_height: Length
extern readonly col_width: Length
export component Main() {
    scroll_view &grid(w: 70px, h: 35px, axis: .both) {
        for cell in @virtual(rows, row_extent: row_height + 4dp, col_extent: col_width + 10vw, capacity: 6, rows: 2, cols: 3) {
            text(f"{cell.value}")
        }
    }
}
"#).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [height, width] = ["row_height", "col_width"].map(|name| store.path(name));
    assert!(store.set(height, Length::Px(20.0).into()));
    assert!(store.set(width, Length::Px(30.0).into()));
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert(
            "rows",
            grid_window(
                1,
                (0..2).map(ValueKey::U64).collect(),
                (10..13).map(ValueKey::U64).collect(),
                0..2,
                0..3,
            ),
        )
        .unwrap();
    let environment = |view_width, density| {
        SurfaceEnvironment::new(ViewportMetrics::new([view_width, 100.0]), 1.0, 1.0)
            .with_hud_scale(density)
    };
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[height, width])
                .with_virtual_adapters(&adapters)
                .with_environment(environment(100.0, 1.0)),
        )
        .unwrap();
    let grid = mount.named_node("grid").unwrap();
    let initial = rows(&tree, grid);
    let last = initial[5].1;
    for (base_height, base_width, view_width, density, row_extent, col_extent) in [
        (20.0, 30.0, 100.0, 1.0, 24.0, 40.0),
        (24.0, 40.0, 100.0, 1.0, 28.0, 50.0),
        (24.0, 40.0, 200.0, 1.0, 28.0, 60.0),
        (24.0, 40.0, 200.0, 2.0, 32.0, 60.0),
    ] {
        let _ = store.set(height, Length::Px(base_height).into());
        let _ = store.set(width, Length::Px(base_width).into());
        let environment = environment(view_width, density);
        mount.set_surface_environment(environment);
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(environment.viewport));
        assert_eq!(rows(&tree, grid), initial);
        let bounds = tree.local_bounds(last).unwrap();
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (2.0 * col_extent, row_extent, col_extent, row_extent)
        );
        assert_eq!(
            tree.scroll_limit(grid),
            [3.0 * col_extent - 70.0, 2.0 * row_extent - 35.0]
        );
    }
}

#[test]
fn reload_rejects_virtual_geometry_from_the_retained_viewport_before_publication() {
    #[derive(Debug)]
    struct VisibleKeys;

    impl VirtualKeyOracle for VisibleKeys {
        fn revision(&self) -> VirtualRevision {
            VirtualRevision {
                generation: 1,
                revision: 1,
            }
        }

        fn key_at(
            &self,
            _: VirtualRevision,
            _: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, VirtualAdapterError> {
            if index < 2 {
                Ok(Some(ValueKey::U64(index as u64)))
            } else {
                Err(VirtualAdapterError::InvalidGeometry)
            }
        }

        fn index_of(
            &self,
            _: VirtualRevision,
            _: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, VirtualAdapterError> {
            Ok(match key {
                ValueKey::U64(index @ 0..=1) => Some(*index as usize),
                _ => None,
            })
        }
    }

    let before = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 60px, axis: .y) { frame &content(w: 120px, h: 300px) }
}
"#;
    let after = r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 120px, h: 60px) {
        for item in @virtual(rows, capacity: 2, overscan: 0) { text(f"{item}") }
    }
}
"#;
    let mut adapters = VirtualAdapters::default();
    let oracle = Arc::new(VisibleKeys);
    adapters
        .insert(
            "rows",
            VirtualWindowSnapshot::new(
                oracle.revision(),
                oracle,
                VirtualAxisWindow {
                    count: 16,
                    visible: 0..2,
                    sticky: vec![],
                    pinned: vec![],
                    sizes: VirtualAxisSize::Fixed(20.0),
                },
                None,
                (0..2).map(|row| VirtualWindowItem {
                    row,
                    column: None,
                    value: (row as i64).into(),
                    fields: vec![],
                }),
            )
            .unwrap(),
        )
        .unwrap();
    let options = BundleMountOptions::default().with_virtual_adapters(&adapters);
    let base = FretBundle::compile_single_module(before).unwrap();
    let replacement = FretBundle::compile_single_module(after).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = base.mount("Main", &mut tree, &mut store, options).unwrap();
    let list = mount.named_node("list").unwrap();
    let content = mount.named_node("content").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([120.0, 60.0])));
    assert!(tree.set_scroll_offset(list, [0.0, 100.0]));

    let error = store
        .reload_bundle_with(
            &mut tree,
            &mut mount,
            &replacement,
            "Main",
            options,
            &mut (),
        )
        .unwrap_err();

    assert!(matches!(
        error,
        BundleError::VirtualAdapter(VirtualAdapterError::InvalidGeometry)
    ));
    assert_eq!(mount.named_node("content"), Some(content));
    assert_eq!(tree.children(list), [content]);
    assert_eq!(tree.scroll_offset(list), [0.0, 100.0]);
}
