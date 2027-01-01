use super::*;
fn studio() -> TableWeb {
    let mut web = TableWeb::new(
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf"),
        include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf"),
        false,
        false,
    )
    .unwrap();
    settle(&mut web);
    web
}
fn settle(web: &mut TableWeb) {
    for _ in 0..60 {
        if web.tick((web.epoch + 1) as f64 * 20.).unwrap().is_none() {
            return;
        }
    }
    panic!("workbench did not park")
}
#[test]
fn mounts_and_parks() {
    let web = studio();
    assert_eq!(web.snapshot().preset, "table-tree");
    assert!(web.frame().painted > 0);
}
fn raster(web: &TableWeb) -> Result<Vec<u8>> {
    let mut cpu = crate::frame::CpuFrame::default();
    assert!(cpu.render(&mut web.frame())?.unwrap() > 100);
    Ok(cpu.pixels)
}
#[test]
fn rasterizes_studio_asset_tree() -> Result<()> {
    let web = studio();
    let pixels = raster(&web)?;
    assert_eq!(web.size.pixels, [1440, 800]);
    let footer = pixels
        .as_chunks::<4>()
        .0
        .as_chunks::<1440>()
        .0
        .iter()
        .skip(766);
    assert!(
        footer
            .flat_map(|row| &row[16..400])
            .any(|pixel| pixel[0] > 100),
        "visible row summary"
    );
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 100)
            .count()
            > 10000
    );
    if let Some(path) = std::env::var_os("FRET_TABLE_WEB_PNG") {
        let path = std::path::Path::new(&path);
        let path = if path.starts_with("site") {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path)
        } else {
            path.to_owned()
        };
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1440, 800);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::High);
        encoder.write_header()?.write_image_data(&pixels)?;
        std::fs::write(path, &bytes)?;
        assert!(bytes.len() <= 350_000, "{} bytes", bytes.len());
    }
    Ok(())
}

fn sheet(web: &TableWeb) -> &scene::Sheet {
    let View::Table(sheet) = &web.scene.view else {
        panic!("expected table")
    };
    sheet
}
fn catalog(web: &TableWeb) -> &scene::Catalog {
    let View::Grid(grid) = &web.scene.view else {
        panic!("expected grid")
    };
    grid
}
fn switch(web: &mut TableWeb, preset: &str) {
    web.set_preset(preset).unwrap();
    settle(web);
    assert_eq!(web.snapshot().preset, preset);
}
fn pointer(web: &mut TableWeb, phase: &str, [x, y]: [f32; 2], bits: u8) {
    let r = web.scene.bounds;
    let [dx, dy] = web
        .scene
        .hover
        .map_or([0.; 2], |old| [x - old[0], y - old[1]]);
    web.pointer(phase, "mouse", 1, 0, &[x + r.x, y + r.y, dx, dy], bits)
        .unwrap();
}
fn click(web: &mut TableWeb, point: [f32; 2], bits: u8) {
    pointer(web, "pointerdown", point, bits);
    pointer(web, "pointerup", point, bits);
    settle(web);
}
fn drag(web: &mut TableWeb, from: [f32; 2], to: [f32; 2]) {
    pointer(web, "pointerdown", from, 0);
    pointer(web, "pointermove", to, 0);
    settle(web);
    pointer(web, "pointerup", to, 0);
    settle(web);
}
#[test]
fn all_presets_repaint_and_park() {
    let mut web = studio();
    for preset in scene::PRESETS.into_iter().rev() {
        let old = web.painted;
        switch(&mut web, preset);
        assert!(web.painted > old);
        assert!(web.snapshot().draw_commands > 100);
        assert!(!web.ui.list.glyphs().is_empty());
        let painted = web.painted;
        web.sync_clock(9999.);
        assert_eq!(web.tick(9999.).unwrap(), None);
        assert_eq!(web.painted, painted);
    }
}
#[test]
fn tree_groups_multi_sort_resize_rows_and_status_facets() {
    let mut web = studio();
    assert_eq!(web.snapshot().selected, 9);
    let full = sheet(&web).window().row_count();
    click(&mut web, [148., 58.], 0);
    assert_eq!(sheet(&web).window().row_count(), full - 6);
    web.key_down("Enter", "Enter", 0, false).unwrap();
    settle(&mut web);
    assert_eq!(sheet(&web).window().row_count(), full);
    click(&mut web, [166., 18.], 0);
    assert_eq!(
        sheet(&web).table.sort_spec()[0].direction(),
        fret_table::SortDirection::Descending
    );
    click(&mut web, [440., 18.], 1);
    assert_eq!(sheet(&web).table.sort_spec().len(), 2);
    drag(&mut web, [374., 20.], [414., 20.]);
    assert_eq!(sheet(&web).window().columns[1].width(), 308.);
    drag(&mut web, [44., 53.], [42., 147.]);
    assert_eq!(web.scene.selected(), (3, "rows"));
    let top = web.scene.bounds.y;
    click(&mut web, [1197., 38. - top], 0);
    assert_eq!(web.scene.filter(), "Ready");
    assert!((1..full).contains(&sheet(&web).window().row_count()));
    web.set_filter("All").unwrap();
    settle(&mut web);
    assert_eq!(sheet(&web).window().row_count(), full);
}
#[test]
fn large_table_virtualizes_both_axes_and_counts_one_hundred_million_cells() {
    let mut web = studio();
    switch(&mut web, "table-100k");
    let window = sheet(&web).window();
    assert_eq!((window.row_count(), window.column_count()), (100_000, 1000));
    assert!(window.rows.len() < 30 && window.columns.len() < 15);
    click(&mut web, [820., 21.], 0);
    assert_eq!(sheet(&web).table.sort_spec()[0].column(), "Size");
    assert!(web.wheel(500., 360., 0., 2_000_000., 0));
    settle(&mut web);
    assert!(sheet(&web).window().rows[0].index() > 50_000);
    pointer(&mut web, "pointerdown", [198., 72.], 0);
    pointer(&mut web, "pointermove", [580., 184.], 0);
    settle(&mut web);
    let selected = web.snapshot().selected;
    assert!(selected > 6);
    pointer(&mut web, "pointerup", [580., 184.], 0);
    settle(&mut web);
    assert_eq!(web.snapshot().selected, selected);
    assert!(web.trackpad_scroll(120., 200., 50000., 0., 0, "move"));
    settle(&mut web);
    let window = sheet(&web).window();
    assert_eq!(window.columns[0].key(), "ID");
    assert_eq!(window.columns.last().unwrap().key(), "Status");
    assert!(window.columns[1].index() > 300);
    assert!(web.key_down("a", "KeyA", 8, false).unwrap());
    settle(&mut web);
    assert_eq!(web.scene.selected(), (100_000_000, "cells"));
    web.key_down("Escape", "Escape", 0, false).unwrap();
    settle(&mut web);
    assert_eq!(web.snapshot().selected, 0);
    drag(&mut web, [1434., 450.], [1434., 770.]);
    assert!(sheet(&web).window().rows.last().unwrap().index() >= 99_999);
}
#[test]
fn catalog_reflows_sticks_and_toggles_one_exception() {
    let mut web = studio();
    switch(&mut web, "grid-50k");
    let lanes = catalog(&web).grid.lanes();
    web.resize(820., 640., 1.);
    settle(&mut web);
    assert!(catalog(&web).grid.lanes() < lanes);
    web.select_all();
    settle(&mut web);
    assert_eq!(web.snapshot().selected, 50_000);
    assert!(catalog(&web).grid.selected().is_all_except());
    click(&mut web, [80., 82.], 0);
    assert_eq!(web.snapshot().selected, 49_999);
    assert_eq!(catalog(&web).grid.selected().exceptions().unwrap().len(), 1);
    web.clear_selection();
    drag(&mut web, [40., 80.], [300., 210.]);
    assert_eq!(web.snapshot().selected, 4);
    assert!(web.wheel(90., 200., 0., 320., 0));
    settle(&mut web);
    assert!(catalog(&web).plan.sticky().is_some());
    assert!(catalog(&web).plan.visible_rows().start > 0);
}
#[test]
fn matrix_drag_moves_a_stable_item_to_an_empty_slot() {
    use fret_grid::Cell;
    let mut web = studio();
    switch(&mut web, "grid-matrix");
    let src = Cell::new(0, 0);
    let dst = Cell::new(0, 1);
    let key = catalog(&web).grid.item_at(src).unwrap().key().clone();
    assert!(catalog(&web).grid.item_at(dst).is_none());
    pointer(&mut web, "pointerdown", [44., 36.], 0);
    pointer(&mut web, "pointermove", [58., 36.], 0);
    assert!(web.ui.tree.drag_session().is_some());
    pointer(&mut web, "pointermove", [174., 36.], 0);
    settle(&mut web);
    pointer(&mut web, "pointerup", [174., 36.], 0);
    settle(&mut web);
    assert_eq!(catalog(&web).grid.cell_of(&key), Some(dst));
    assert!(catalog(&web).grid.item_at(src).is_none());
    assert!(web.snapshot().summary.contains("Moved to R1 C2"));
    click(&mut web, [174., 38.], 0);
    web.key_down("ArrowRight", "ArrowRight", 0, false).unwrap();
    settle(&mut web);
    assert_ne!(catalog(&web).grid.selection_cursor(), Some(&key));
    assert!(catalog(&web).grid.selection_cursor().is_some());
}
#[test]
fn themes_recolor_chrome_and_contents_and_rtl_mirrors_pins() -> Result<()> {
    let mut web = studio();
    for preset in ["table-tree", "grid-50k"] {
        switch(&mut web, preset);
        let mut seen = Vec::new();
        for theme in ["dark", "light", "high-contrast"] {
            web.set_theme(theme)?;
            settle(&mut web);
            let pixels = raster(&web)?;
            let sample = |x: usize, y: usize| pixels.as_chunks::<4>().0[y * 1440 + x];
            let pair = (sample(10, 5), sample(10, 90));
            for &(chrome, body) in &seen {
                assert_ne!(chrome, pair.0);
                assert_ne!(body, pair.1);
            }
            seen.push(pair);
        }
    }
    switch(&mut web, "table-tree");
    web.set_rtl(true);
    settle(&mut web);
    assert_eq!(web.ui.tree.root_direction(), Direction::Rtl);
    click(&mut web, [1400., 100.], 0);
    assert_eq!(web.scene.selected(), (1, "rows"));
    Ok(())
}
#[test]
fn blur_cancels_marquee_and_native_drag_capture() {
    let mut web = studio();
    for preset in ["table-tree", "grid-50k", "grid-matrix"] {
        switch(&mut web, preset);
        web.window_focus(true).unwrap();
        web.clear_selection();
        pointer(&mut web, "pointerdown", [40., 62.], 0);
        pointer(&mut web, "pointermove", [250., 202.], 0);
        assert!(web.scene.drag.is_some());
        web.window_focus(false).unwrap();
        settle(&mut web);
        assert!(web.scene.drag.is_none());
        assert!(web.ui.tree.drag_session().is_none());
        assert_eq!(web.ui.tree.pointer_captures().count(), 0);
        assert_eq!(web.snapshot().selected, 0);
    }
}

fn press(web: &mut TableWeb, key: &str) {
    let code = if key == " " { "Space" } else { key };
    web.key_down(key, code, 0, false).unwrap();
    web.key_up(key, code, 0).unwrap();
    settle(web);
}

#[test]
fn select_all_uses_the_live_projection_before_the_next_frame() {
    let mut web = studio();
    click(&mut web, [148., 58.], 0);
    assert_eq!(sheet(&web).window().row_count(), 50);
    web.key_down("Enter", "Enter", 0, false).unwrap();
    web.key_down("a", "KeyA", 2, false).unwrap();
    assert_eq!(web.scene.selected(), (616, "cells"));
    switch(&mut web, "table-100k");
    web.set_filter("Blocked").unwrap();
    settle(&mut web);
    assert!(sheet(&web).window().row_count() < 100_000);
    web.set_filter("All").unwrap();
    web.select_all();
    assert_eq!(web.scene.selected(), (100_000_000, "cells"));
    pointer(&mut web, "pointerdown", [198., 72.], 0);
    pointer(&mut web, "pointermove", [580., 184.], 0);
    assert!(web.scene.selected().0 < 100);
    web.window_focus(false).unwrap();
    assert_eq!(web.scene.selected(), (100_000_000, "cells"));
}

fn matrix_drag(web: &mut TableWeb) {
    let x = |logical| {
        if web.rtl() {
            web.scene.bounds.width - logical
        } else {
            logical
        }
    };
    let [a, b, c] = [44., 58., 174.].map(x);
    pointer(web, "pointerdown", [a, 36.], 0);
    pointer(web, "pointermove", [b, 36.], 0);
    pointer(web, "pointermove", [c, 36.], 0);
    settle(web);
    assert!(web.ui.tree.drag_session().is_some());
    assert!(web.has_selection_or_drag());
}

fn assert_unmoved(web: &TableWeb) {
    let grid = &catalog(web).grid;
    assert_eq!(
        grid.cell_of(&fret_grid::RowKey::Uint(0)),
        Some(fret_grid::Cell::new(0, 0))
    );
    assert!(grid.item_at(fret_grid::Cell::new(0, 1)).is_none());
    assert!(catalog(web).moved.is_none());
    assert!(web.ui.tree.drag_session().is_none());
    assert_eq!(web.ui.tree.pointer_captures().count(), 0);
    assert!(web.scene.drag.is_none());
}

#[test]
fn matrix_rejects_tracks_and_corner_in_both_directions() {
    let mut web = studio();
    web.resize(820., 800., 1.);
    switch(&mut web, "grid-matrix");
    for rtl in [false, true] {
        web.set_rtl(rtl);
        settle(&mut web);
        let r = web.scene.content_rect();
        let x = if rtl { 6. } else { r.width + 6. };
        for point in [[x, 36.], [174., r.height + 6.], [x, r.height + 6.]] {
            matrix_drag(&mut web);
            pointer(&mut web, "pointermove", point, 0);
            assert!(web.scene.hover.is_none());
            pointer(&mut web, "pointerup", point, 0);
            settle(&mut web);
            assert_unmoved(&web);
        }
        // A captured release may arrive without a final move event.
        matrix_drag(&mut web);
        pointer(&mut web, "pointerup", [x, 36.], 0);
        settle(&mut web);
        assert_unmoved(&web);
    }
}

#[test]
fn cancelled_transfers_never_commit_on_late_release() {
    let mut web = studio();
    for action in [
        "all",
        "resize",
        "rtl",
        "clear",
        "reset",
        "blur",
        "pointercancel",
        "pointerleave",
    ] {
        web.set_rtl(false);
        web.window_focus(true).unwrap();
        switch(&mut web, "grid-matrix");
        matrix_drag(&mut web);
        match action {
            "all" => {
                web.key_down("a", "KeyA", 2, false).unwrap();
            }
            "resize" => web.resize(820., 800., 1.),
            "rtl" => web.set_rtl(true),
            "clear" => web.clear_selection(),
            "reset" => web.set_preset("grid-matrix").unwrap(),
            "blur" => web.window_focus(false).unwrap(),
            _ => {
                web.pointer(action, "mouse", 1, 0, &[], 0).unwrap();
            }
        }
        assert_eq!(web.has_selection_or_drag(), action == "all", "{action}");
        assert_unmoved(&web);
        pointer(&mut web, "pointerup", [174., 36.], 0);
        settle(&mut web);
        assert_unmoved(&web);
    }
}

#[test]
fn tabbed_chrome_owns_activation_until_focus_returns_to_canvas() {
    let mut web = studio();
    press(&mut web, "Tab");
    press(&mut web, "Tab");
    assert!(!web.canvas_focused());
    press(&mut web, "Enter");
    assert_eq!(web.scene.filter(), "Ready");
    for _ in 0..3 {
        press(&mut web, "Tab");
    }
    press(&mut web, " ");
    assert_eq!(web.scene.filter(), "Blocked");
    assert!(sheet(&web).focus.is_none());
    press(&mut web, "ArrowRight");
    assert!(sheet(&web).focus.is_none());
    press(&mut web, "Tab");
    assert_eq!(web.ui.tree.focused(), Some(web.renderer.canvas));
    web.set_filter("All").unwrap();
    settle(&mut web);
    assert_eq!(sheet(&web).window().row_count(), 56);
    press(&mut web, "ArrowDown");
    assert_eq!(sheet(&web).focus, Some(fret_grid::Cell::new(1, 1)));
}

#[test]
fn catalog_reflow_preserves_the_reading_anchor_and_exceptions() {
    let mut web = studio();
    switch(&mut web, "grid-50k");
    web.select_all();
    click(&mut web, [80., 82.], 0);
    let expr = catalog(&web).grid.selection_expr(0);
    assert!(web.wheel(90., 200., 0., 36. + 112. * 25., 0));
    settle(&mut web);
    let anchor = |web: &TableWeb| {
        let g = catalog(web);
        let tile = g
            .plan
            .tiles()
            .iter()
            .find(|t| matches!(t.slot(), fret_grid::GridSlot::Item(_)))
            .unwrap();
        (tile.slot().clone(), tile.rect().y)
    };
    let before = anchor(&web);
    let old = web.scene.scroll;
    web.resize(820., 800., 1.);
    settle(&mut web);
    assert_ne!(old, web.scene.scroll);
    assert_eq!(anchor(&web), before);
    assert_eq!(catalog(&web).grid.selection_expr(0), expr);
}

#[test]
fn sticky_occlusion_clips_hits_marquee_and_keyboard_defaults() {
    let mut web = studio();
    switch(&mut web, "grid-50k");
    assert!(web.wheel(90., 200., 0., 128., 0));
    settle(&mut web);
    let g = catalog(&web);
    assert_eq!(g.inset(), 36.);
    assert!(g.hit([40., 10.]).is_none());
    let hidden = fret_grid::RowKey::Uint(0);
    assert_eq!(
        g.plan.tiles()[0].rect().y + g.plan.tiles()[0].rect().height,
        20.
    );
    drag(&mut web, [40., 70.], [40., 5.]);
    assert_eq!(web.scene.selected().0, 1);
    assert!(!catalog(&web).grid.selected_view().contains(&hidden));
    web.clear_selection();
    press(&mut web, "Enter");
    assert_eq!(
        catalog(&web).grid.selection_cursor(),
        Some(&fret_grid::RowKey::Uint(9))
    );
    let next_section = 36. + 56. * 112.;
    let delta = next_section - web.scene.scroll[1] as f32 - 18.;
    assert!(web.wheel(90., 200., 0., delta, 0));
    settle(&mut web);
    assert_eq!(catalog(&web).inset(), 18.);
}

#[test]
fn cancelling_replace_marquee_restores_prior_selection() {
    let mut web = studio();
    let prior = sheet(&web)
        .table
        .selected_cells()
        .map(|(r, c)| (r.to_owned(), c.to_owned()))
        .collect::<Vec<_>>();
    pointer(&mut web, "pointerdown", [42., 72.], 0);
    pointer(&mut web, "pointermove", [42., 180.], 0);
    assert_eq!(web.scene.selected().1, "rows");
    web.window_focus(false).unwrap();
    settle(&mut web);
    assert_eq!(web.scene.selected(), (9, "cells"));
    assert!(
        prior
            .iter()
            .all(|(r, c)| sheet(&web).table.cell_selected(r, c))
    );
    web.window_focus(true).unwrap();
    switch(&mut web, "grid-50k");
    web.select_all();
    click(&mut web, [80., 82.], 0);
    let prior = catalog(&web).grid.selection_expr(0);
    pointer(&mut web, "pointerdown", [40., 80.], 0);
    pointer(&mut web, "pointermove", [300., 210.], 0);
    assert_eq!(web.scene.selected().0, 4);
    web.pointer("pointercancel", "mouse", 1, 0, &[], 0).unwrap();
    settle(&mut web);
    assert_eq!(web.scene.selected().0, 49_999);
    assert_eq!(catalog(&web).grid.selection_expr(0), prior);
}

#[test]
fn pinned_handles_win_at_the_seam_and_leave_a_center_pane() {
    use fret_table::ColumnPin;
    let mut web = studio();
    for rtl in [false, true] {
        for width in [1440., 320.] {
            web.resize(width, 800., 1.);
            web.set_rtl(rtl);
            switch(&mut web, "table-tree");
            let physical = |x| if rtl { width - x } else { x };
            assert!(web.wheel(200., 200., if rtl { -5000. } else { 5000. }, 0., 0));
            settle(&mut web);
            let w = sheet(&web).window();
            let clip = w.column_clip(ColumnPin::None);
            let seam = clip.end as f32;
            assert_eq!(sheet(&web).divider(seam).unwrap().key(), "Status");
            assert_eq!(sheet(&web).divider(seam - 1.).unwrap().key(), "Collection");
            let old = w.columns.last().unwrap().width();
            drag(&mut web, [physical(seam), 20.], [physical(seam + 16.), 20.]);
            assert!(sheet(&web).table.column("Status").unwrap().size() < old as f32);
            assert_eq!(sheet(&web).table.column("Collection").unwrap().size(), 186.);
            for pin in [ColumnPin::Left, ColumnPin::Right] {
                let w = sheet(&web).window();
                let col = w.columns.iter().find(|c| c.pin() == pin).unwrap();
                let start = scene::Sheet::handle(col) + 1.;
                let end = if pin == ColumnPin::Left {
                    start + 250.
                } else {
                    start - 250.
                };
                drag(&mut web, [physical(start), 20.], [physical(end), 20.]);
            }
            let clip = sheet(&web).window().column_clip(ColumnPin::None);
            assert!(clip.end - clip.start >= 96.);
            press(&mut web, "ArrowDown");
            let s = sheet(&web);
            let cell = s.focus.unwrap();
            assert_eq!(s.table.columns()[cell.column()].pin(), ColumnPin::None);
            assert!(
                s.window()
                    .columns
                    .iter()
                    .any(|c| c.visible() && c.index() == cell.column())
            );
        }
    }
}

#[test]
fn deep_keyboard_navigation_starts_in_view_and_activation_reveals_the_cursor() {
    let mut web = studio();
    switch(&mut web, "grid-50k");
    assert!(web.wheel(120., 200., 0., 400_000., 0));
    settle(&mut web);
    let visible = catalog(&web).plan.visible_rows().clone();
    press(&mut web, "ArrowDown");
    let grid = &catalog(&web).grid;
    let key = grid.selection_cursor().unwrap().clone();
    assert!(visible.contains(&grid.cell_of(&key).unwrap().row()));
    assert!(web.wheel(120., 200., 0., -400_000., 0));
    settle(&mut web);
    press(&mut web, " ");
    assert!(
        catalog(&web)
            .plan
            .tiles()
            .iter()
            .any(|t| *t.slot() == fret_grid::GridSlot::Item(key.clone()))
    );
    switch(&mut web, "table-100k");
    press(&mut web, "ArrowDown");
    let focus = sheet(&web).focus.unwrap();
    assert!(web.wheel(120., 200., 30_000., 2_000_000., 0));
    settle(&mut web);
    assert!(sheet(&web).window().rows[0].index() > 50_000);
    press(&mut web, " ");
    let w = sheet(&web).window();
    assert!(
        w.rows
            .iter()
            .any(|r| r.visible() && r.index() == focus.row())
    );
    assert!(
        w.columns
            .iter()
            .any(|c| c.visible() && c.index() == focus.column())
    );
}

#[test]
fn resets_reuse_backing_data_and_restore_defaults() {
    let mut web = studio();
    switch(&mut web, "table-100k");
    let row = |web: &TableWeb| std::ptr::from_ref(sheet(web).table.row("A00001").unwrap());
    let backing = row(&web);
    drag(&mut web, [374., 20.], [414., 20.]);
    click(&mut web, [166., 18.], 0);
    web.set_filter("Blocked").unwrap();
    settle(&mut web);
    web.select_all();
    assert!(web.wheel(120., 200., 0., 200_000., 0));
    settle(&mut web);
    switch(&mut web, "table-100k");
    assert_eq!(row(&web), backing);
    assert_eq!(sheet(&web).filter, "All");
    assert!(sheet(&web).table.sort_spec().is_empty());
    assert_eq!(sheet(&web).table.column("Asset").unwrap().size(), 268.);
    assert_eq!(web.scene.scroll, [0.; 2]);
    assert_eq!(web.scene.selected().0, 0);
    switch(&mut web, "grid-50k");
    let items = |web: &TableWeb| catalog(web).grid.sections().unwrap()[0].items.as_ptr();
    let backing = items(&web);
    web.select_all();
    assert!(web.wheel(120., 200., 0., 300_000., 0));
    settle(&mut web);
    switch(&mut web, "grid-50k");
    assert_eq!(items(&web), backing);
    assert_eq!(web.scene.selected().0, 0);
    assert_eq!(web.scene.scroll, [0.; 2]);
    switch(&mut web, "grid-matrix");
    matrix_drag(&mut web);
    pointer(&mut web, "pointerup", [174., 36.], 0);
    settle(&mut web);
    assert!(catalog(&web).moved.is_some());
    switch(&mut web, "grid-matrix");
    assert_unmoved(&web);
    switch(&mut web, "table-tree");
    click(&mut web, [148., 58.], 0);
    web.clear_selection();
    switch(&mut web, "table-tree");
    assert_eq!(web.scene.selected(), (9, "cells"));
    assert_eq!(sheet(&web).window().row_count(), 56);
}

#[test]
fn focus_telemetry_tracks_cells_and_tree_state_but_ignores_scroll() {
    let mut web = studio();
    press(&mut web, "Enter");
    let label = web.snapshot().focus_label;
    assert!(label.contains("Alpine station") && label.contains("collapsed"));
    press(&mut web, "Enter");
    assert!(web.snapshot().focus_label.contains("expanded"));
    switch(&mut web, "grid-matrix");
    click(&mut web, [44., 36.], 0);
    let mut prior = web.snapshot().focus_label.to_owned();
    assert!(prior.contains("Mesh 1, R1 C1, selected"));
    for _ in 0..3 {
        press(&mut web, "ArrowRight");
        let label = web.snapshot().focus_label;
        assert_ne!(label, prior);
        assert!(label.contains("R1 C") && label.contains("selected"));
        prior = label.to_owned();
    }
    web.resize(820., 800., 1.);
    settle(&mut web);
    web.wheel(200., 300., 400., 0., 0);
    settle(&mut web);
    assert_eq!(web.snapshot().focus_label, prior);
}

#[test]
fn short_and_nonfinite_samples_do_not_poison_input() {
    let mut web = studio();
    assert!(web.wheel(120., 200., 40., 400., 0));
    settle(&mut web);
    let before = web.scene.scroll;
    for n in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for [x, y, dx, dy] in [
            [n, 200., 1., 1.],
            [120., n, 1., 1.],
            [120., 200., n, 1.],
            [120., 200., 1., n],
        ] {
            assert!(!web.wheel(x, y, dx, dy, 0));
            assert!(!web.trackpad_scroll(x, y, dx, dy, 0, "move"));
            assert!(
                !web.pointer("pointerdown", "mouse", 1, 0, &[x, y, dx, dy], 0)
                    .unwrap()
            );
        }
    }
    assert!(
        !web.pointer("pointerdown", "mouse", 1, 0, &[12.], 0)
            .unwrap()
    );
    assert!(web.scene.drag.is_none());
    assert_eq!(web.scene.scroll, before);
    switch(&mut web, "grid-matrix");
    let y = web.scene.bounds.y + 36.;
    web.pointer("pointerdown", "pen", 7, 0, &[44., y], 0)
        .unwrap();
    web.pointer("pointermove", "pen", 7, 0, &[174., y, 130., 0.], 0)
        .unwrap();
    assert!(web.ui.tree.drag_session().is_some());
    web.pointer("pointercancel", "touch", 7, 0, &[], 0).unwrap();
    assert!(web.ui.tree.drag_session().is_some());
    web.clear_selection();
    assert_unmoved(&web);
}

#[test]
fn hover_reuses_window_storage_and_scroll_updates_the_mounted_footer() {
    fn has_text(tree: &UiTree, node: NodeId, expected: &str) -> bool {
        tree.text_content(node)
            .is_some_and(|text| text.as_str() == expected)
            || tree
                .children(node)
                .iter()
                .any(|child| has_text(tree, *child, expected))
    }
    let mut web = studio();
    let before = web.snapshot().summary.to_owned();
    let rows = sheet(&web).window().rows.as_ptr();
    let columns = sheet(&web).window().columns.as_ptr();
    for x in [130., 211., 503.] {
        pointer(&mut web, "pointermove", [x, 95.], 0);
        assert!(!web.scene.dirty);
        settle(&mut web);
        assert_eq!(web.snapshot().summary, before);
    }
    assert!(web.wheel(120., 200., 0., 370., 0));
    settle(&mut web);
    assert_eq!(sheet(&web).window().rows.as_ptr(), rows);
    assert_eq!(sheet(&web).window().columns.as_ptr(), columns);
    assert_ne!(web.snapshot().summary, before);
    assert!(has_text(&web.ui.tree, web.ui.root, web.snapshot().summary));
}
