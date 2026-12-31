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
    let full = sheet(&web).window.row_count();
    click(&mut web, [148., 58.], 0);
    assert_eq!(sheet(&web).window.row_count(), full - 6);
    web.key_down("Enter", "Enter", 0, false).unwrap();
    settle(&mut web);
    assert_eq!(sheet(&web).window.row_count(), full);
    click(&mut web, [166., 18.], 0);
    assert_eq!(
        sheet(&web).table.sort_spec()[0].direction,
        fret_table::SortDirection::Descending
    );
    click(&mut web, [440., 18.], 1);
    assert_eq!(sheet(&web).table.sort_spec().len(), 2);
    drag(&mut web, [374., 20.], [414., 20.]);
    assert_eq!(sheet(&web).window.columns[1].width, 308.);
    drag(&mut web, [44., 53.], [42., 147.]);
    assert_eq!(web.scene.selected(), (3, "rows"));
    let top = web.scene.bounds.y;
    click(&mut web, [1197., 38. - top], 0);
    assert_eq!(web.scene.filter(), "Ready");
    assert!((1..full).contains(&sheet(&web).window.row_count()));
    web.set_filter("All").unwrap();
    settle(&mut web);
    assert_eq!(sheet(&web).window.row_count(), full);
}
#[test]
fn large_table_virtualizes_both_axes_and_counts_one_hundred_million_cells() {
    let mut web = studio();
    switch(&mut web, "table-100k");
    let window = &sheet(&web).window;
    assert_eq!((window.row_count(), window.column_count()), (100_000, 1000));
    assert!(window.rows.len() < 30 && window.columns.len() < 15);
    click(&mut web, [820., 21.], 0);
    assert_eq!(sheet(&web).table.sort_spec()[0].column, "Size");
    assert!(web.wheel(500., 360., 0., 2_000_000., 0));
    settle(&mut web);
    assert!(sheet(&web).window.rows[0].index > 50_000);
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
    let window = &sheet(&web).window;
    assert_eq!(window.columns[0].key, "ID");
    assert_eq!(window.columns.last().unwrap().key, "Status");
    assert!(window.columns[1].index > 300);
    assert!(web.key_down("a", "KeyA", 8, false).unwrap());
    settle(&mut web);
    assert_eq!(web.scene.selected(), (100_000_000, "cells"));
    web.key_down("Escape", "Escape", 0, false).unwrap();
    settle(&mut web);
    assert_eq!(web.snapshot().selected, 0);
    drag(&mut web, [1434., 450.], [1434., 770.]);
    assert!(sheet(&web).window.rows.last().unwrap().index >= 99_999);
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
    assert!(catalog(&web).plan.sticky.is_some());
    assert!(catalog(&web).plan.visible_rows.start > 0);
}
#[test]
fn matrix_drag_moves_a_stable_item_to_an_empty_slot() {
    use fret_grid::Cell;
    let mut web = studio();
    switch(&mut web, "grid-matrix");
    let src = Cell::new(0, 0);
    let dst = Cell::new(0, 1);
    let key = catalog(&web).grid.item_at(src).unwrap().key.clone();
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
