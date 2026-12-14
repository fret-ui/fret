use fret_core::{
    NodeKind,
    layout::Direction,
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::{BorderWidths, DrawCmd, GlyphRunSource, Rect};
use fret_test::{Finder, FretTester, check_a11y_invariants};

gpu_only! { use super::pixels; }
use super::{
    SCALE, ScaleContext, assert_glyph_text, bounds, center, corners, glyph_outline, glyphs_in,
    mount, mount_with_declarations, paint_commands, part_in, quad, settle, strictly_contains,
    visual,
};
use crate::{craft_harness::only, fixtures::keyed, palette::registry_palette};

#[test]
fn visual_qa_switch_radii_follow_theme_and_inset() {
    let mut ui = mount_with_declarations(
        "app",
        "light",
        &["Switch"],
        "theme square for AppTokens { radius { md = 0dp } }",
        r#"
        Switch(key: "rounded", label: "Rounded switch")
        Switch(key: "square", label: "Square switch") @theme(apply: square)
        "#,
        DataStore::new(),
    );
    settle(&mut ui);
    let radii = |key| {
        let root = keyed(&ui, key);
        ["switch_track", "switch_thumb"].map(|part| {
            let node = ui.tree.find_by_key(root, part).unwrap();
            let rect = visual(&ui, node);
            let radius = quad(&ui, rect)
                .2
                .map_or(0.0, |paint| paint.corners.top_left);
            (rect, radius)
        })
    };
    let [(track, outer), (thumb, inner)] = radii("rounded");
    let inset = thumb.x - track.x;
    assert!(outer > 0.0 && inner > 0.0 && inset > 0.0);
    assert!(inner <= (outer - inset).max(0.0) + 0.01);
    let [(_, outer), (_, inner)] = radii("square");
    assert_eq!([outer, inner], [0.0; 2]);
}

#[test]
fn imported_pill_theme_keeps_explicit_overrides_and_respects_square_corners() {
    let mut ui = mount_with_declarations(
        "app",
        "light",
        &["Avatar"],
        r#"
        theme square for AppTokens { radius { md = 0dp } }
        theme custom_pill for AppTokens { radius { pill = 3dp } }
        "#,
        r#"
        Avatar(key: "rounded", label: "Rounded", initials: "R")
        Avatar(key: "square", label: "Square", initials: "S") @theme(apply: square)
        Avatar(key: "custom", label: "Custom", initials: "C") @theme(apply: custom_pill)
        "#,
        DataStore::new(),
    );
    settle(&mut ui);
    let radius = |key| {
        let rect = visual(&ui, keyed(&ui, key));
        quad(&ui, rect).2.map_or(0.0, |ink| ink.corners.top_left)
    };
    assert!(radius("rounded") > 3.0 * SCALE);
    assert_eq!(radius("square"), 0.0);
    assert_eq!(radius("custom"), 3.0 * SCALE);
}

#[test]
fn visual_qa_rounded_corner_clearance_data_table_and_grid() {
    const BODY: &str = r#"
DataTable(
    viewport_height: 30,
    columns: [{ id: 1u64, label: "File" }],
    rows: [{ id: 1u64, cells: [{ id: 1u64, label: "AtlasPreview" }] }],
    w: 264px,
) {
    fill header {
        text &table_title("Exports", key: "table_title", color: $AppTokens.text.primary, font_size: $AppTokens.font.size_md)
    }
}
DataGrid(key: "data_grid", viewport_height: 56, tile_width: 106, w: 264px) {
    fill tile {
        row(gap: $AppTokens.space.xs) {
            col &tile_a(key: "tile_a", skin: GridTileSkin, w: 106px, h: 54px, align_y: .center) {
                text &atlas("Atlas", key: "atlas", color: $AppTokens.text.primary, font_size: $AppTokens.font.size_md)
            }
            col &tile_b(key: "tile_b", skin: GridTileSkin, w: 106px, h: 54px, align_y: .center) {
                text &meshes("Meshes", key: "meshes", color: $AppTokens.text.primary, font_size: $AppTokens.font.size_md)
            }
        }
    }
}
"#;
    for theme in ["light", "dark"] {
        let mut ui = mount(
            "app",
            theme,
            &["DataTable", "DataGrid", "GridTileSkin"],
            BODY,
            DataStore::new(),
        );
        settle(&mut ui);
        let table = bounds(&ui, "data_table");
        let grid = bounds(&ui, "data_grid");
        let panels = [table, grid].map(|panel| {
            let radius = quad(&ui, panel).2.unwrap().corners.top_left;
            assert_eq!(radius, 10.0 * SCALE, "{theme}");
            (panel, corners(panel, radius))
        });
        let labels = [
            (keyed(&ui, "table_title"), "Exports"),
            (
                only(
                    &ui,
                    Finder::Role(SemanticsRole::ColumnHeader).within(Finder::Key("data_table")),
                ),
                "File",
            ),
            (
                only(
                    &ui,
                    Finder::Role(SemanticsRole::Cell).within(Finder::Key("data_table")),
                ),
                "AtlasPreview",
            ),
            (keyed(&ui, "atlas"), "Atlas"),
            (keyed(&ui, "meshes"), "Meshes"),
        ];
        let mut outlines = ScaleContext::new();
        let glyph_ink = labels.map(|(node, expected)| {
            let glyphs = glyphs_in(&ui, visual(&ui, node)).collect::<Vec<_>>();
            assert_glyph_text(&ui, &glyphs, expected);
            (
                expected,
                glyphs
                    .into_iter()
                    .map(|glyph| glyph_outline(&ui, &mut outlines, glyph))
                    .collect::<Vec<_>>(),
            )
        });
        for (index, (key, glyph_ink)) in glyph_ink.iter().enumerate() {
            let (panel, excluded) = &panels[usize::from(index >= 3)];
            for &ink in glyph_ink {
                assert!(strictly_contains(*panel, ink), "{theme}/{key} at {ink:?}");
                assert!(
                    excluded
                        .iter()
                        .all(|corner| corner.intersection(ink).is_none()),
                    "{theme}/{key} at {ink:?}"
                );
            }
        }
        for tile in ["tile_a", "tile_b"] {
            let tile = bounds(&ui, tile);
            let grid_inset = 8.0 * SCALE + 1.0;
            assert!(tile.x >= grid.x + grid_inset && tile.y >= grid.y + grid_inset);
            assert_eq!(grid.intersection(tile), Some(tile));
        }
        assert_eq!(
            ui.tree
                .semantic_node(keyed(&ui, "data_table"))
                .unwrap()
                .role,
            SemanticsRole::Table
        );
        check_a11y_invariants(&ui.snapshot()).unwrap();

        gpu_only! {
            let drawn = pixels::capture(&ui);
            let set_labels_opacity = |ui: &mut FretTester, opacity| {
                for (node, _) in labels {
                    ui.tree
                        .node_mut(node)
                        .unwrap()
                        .set_opacity(opacity)
                        .unwrap();
                }
                settle(ui);
            };
            set_labels_opacity(&mut ui, 0.0);
            let clipped_blank = pixels::capture(&ui);
            for key in [
                "data_table",
                "data_table_viewport",
                "data_grid",
                "data_grid_viewport",
                "tile_a",
                "tile_b",
            ] {
                let node = keyed(&ui, key);
                ui.tree
                    .node_mut(node)
                    .unwrap()
                    .edit_style(|style| {
                        style.clip_children = false;
                        style.overflow_x = fret_core::layout::Overflow::Visible;
                        style.overflow_y = fret_core::layout::Overflow::Visible;
                    })
                    .unwrap();
            }
            settle(&mut ui);
            let unclipped_blank = pixels::capture(&ui);
            set_labels_opacity(&mut ui, 1.0);
            let reference = pixels::capture(&ui);
            for (key, outlines) in &glyph_ink {
                for &ink in outlines {
                    assert!(
                        pixels::region_changed(&reference, &unclipped_blank, ink),
                        "{theme}/{key} missing ink at {ink:?}"
                    );
                }
            }
            for (_, excluded) in panels {
                for corner in excluded {
                    pixels::assert_same_region(&reference, &unclipped_blank, corner);
                }
            }
            assert!(
                pixels::changed_pixels(&drawn, &clipped_blank)
                    .eq(pixels::changed_pixels(&reference, &unclipped_blank)),
                "{theme}: clipping changed table or grid text ink"
            );
        }
    }
}

#[test]
fn visual_qa_rtl_presentation_and_mirroring() {
    let mut store = DataStore::new();
    let checked = store.path("checked");
    let chosen = store.path("chosen");
    assert!(store.set(checked, true.into()));
    assert!(store.set(chosen, 1u64.into()));
    let mut app = mount_with_declarations(
        "app",
        "light",
        &["Switch", "Select"],
        "extern checked: Bool\nextern chosen: RowKey?",
        r#"
Switch(checked <=> checked, w: 148px)
frame(w: 220px) {
    Select(options: [{ id: 1u64, label: "Mesh" }], value <=> chosen)
}
"#,
        store,
    );
    app.tree
        .set_root_language(Direction::Rtl, Some("ar".into()));
    settle(&mut app);
    let switch = keyed(&app, "switch");
    let track = visual(&app, part_in(&app, switch, "track"));
    let thumb = visual(&app, part_in(&app, switch, "thumb"));
    assert!(
        thumb.x > track.x && thumb.x + thumb.width < center(track)[0] + 1.0,
        "checked RTL thumb {thumb:?} inside track {track:?}"
    );
    assert_eq!(thumb.x - track.x, 2.0 * SCALE + 1.0);
    assert_eq!(track.intersection(thumb), Some(thumb));
    assert_eq!(center(thumb)[1], center(track)[1]);
    let trigger = keyed(&app, "select_trigger");
    let icon = app
        .tree
        .children(trigger)
        .iter()
        .copied()
        .find(|&node| matches!(app.tree.kind(node), Some(NodeKind::Icon(_))))
        .unwrap();
    let arrow = visual(&app, icon);
    let label = bounds(&app, "select_value");
    let trigger_bounds = visual(&app, trigger);
    assert!(arrow.x + arrow.width <= label.x);
    let arrow_center = center(arrow)[1];
    let trigger_center = center(trigger_bounds)[1];
    assert!(
        (arrow_center - trigger_center).abs() <= f32::EPSILON * trigger_center.abs(),
        "arrow center {arrow_center} does not align with trigger center {trigger_center}"
    );
    assert!(glyphs_in(&app, label).count() > 0);

    let mut studio = mount_with_declarations(
        "studio",
        "light",
        &["TreeOutliner", "Breadcrumb"],
        r#"extern outliner_selection: List<RowKey> = "gallery.outliner_selection""#,
        r#"
TreeOutliner(selection <=> outliner_selection, w: 240px, view_height: 124dp)
Breadcrumb(key: "breadcrumb", items: [{ id: 1u64, label: "Assets" }, { id: 2u64, label: "Meshes" }])
"#,
        crate::gallery::gallery_data(),
    );
    studio
        .tree
        .set_root_language(Direction::Rtl, Some("ar".into()));
    crate::outliner::attach_outliner(&mut studio);
    settle(&mut studio);
    let outliner = crate::outliner::outliner(&studio);
    let [scene, row] = [crate::gallery::SCENE_KEY, crate::gallery::CAMERA_KEY]
        .map(|key| outliner.row_node_by_key(&key.into()).unwrap());
    assert!(
        studio
            .tree
            .semantic_flags(row)
            .contains(SemanticsFlags::SELECTED)
    );
    let scene_bounds = visual(&studio, scene);
    let row_bounds = visual(&studio, row);
    assert!(
        (scene_bounds.height - 24.0 * SCALE).abs() <= 0.5
            && (scene_bounds.y + scene_bounds.height - row_bounds.y).abs() <= 0.5,
        "pooled rows must use the scaled extent: {scene_bounds:?}, {row_bounds:?}"
    );
    let (_, border, paint) = quad(&studio, row_bounds);
    assert_eq!(border, BorderWidths([0.0, 2.0, 0.0, 0.0]));
    let palette = registry_palette("studio", "light");
    assert_eq!(paint.unwrap().border_color, palette("$override.bar"));
    assert!(studio.tree.set_accessibility_focus(studio.root(), row));
    settle(&mut studio);
    let (_, border, paint) = quad(&studio, row_bounds);
    assert_eq!(border, BorderWidths([0.0, 2.0, 0.0, 0.0]));
    let accent = palette("$accent.text");
    assert_eq!(paint.unwrap().border_color, accent);
    let breadcrumb_root = keyed(&studio, "breadcrumb");
    let separator = part_in(&studio, breadcrumb_root, "separator");
    let breadcrumb = visual(&studio, separator);
    assert!(studio.tree.style(separator).unwrap().mirror_rtl);
    assert!(paint_commands(&studio).any(|(command, world)| {
        let DrawCmd::GlyphRun {
            source: GlyphRunSource::Icon { bounds, .. },
            ..
        } = command
        else {
            return false;
        };
        let [x, y] = center(world.bounds(*bounds));
        breadcrumb.contains(x, y) && world.to_cols_array()[0] < -0.99
    }));
    let first = part_in(&studio, breadcrumb_root, "segment");
    let last = part_in(&studio, breadcrumb_root, "current");
    assert!(center(visual(&studio, last))[0] < center(breadcrumb)[0]);
    assert!(center(breadcrumb)[0] < center(visual(&studio, first))[0]);

    gpu_only! {
        let image = pixels::capture(&app);
        let fill = pixels::at(&image, [track.x + track.width - 5.0, center(track)[1]]);
        let inset = Rect::new(
            track.x + 2.0,
            center(track)[1] - 2.0,
            track.width - 4.0,
            4.0,
        );
        let thumb_ink = pixels::ink(&image, inset, fill).expect("RTL Switch thumb ink");
        assert!(thumb_ink.width >= 10.0 && thumb_ink.x + thumb_ink.width <= center(track)[0] + 0.5);
        pixels::assert_color(
            pixels::at(&image, center(thumb)),
            pixels::srgb(registry_palette("app", "light")("$text.on_selection")),
        );
        let ground = pixels::at(&image, [trigger_bounds.x + 4.0, center(trigger_bounds)[1]]);
        let arrow_ink = pixels::ink(&image, arrow, ground).expect("Select chevron ink");
        let label_ink = pixels::ink(&image, label, ground).expect("Select label ink");
        assert!(arrow_ink.x + arrow_ink.width < label_ink.x);
        assert!((center(arrow_ink)[1] - center(label_ink)[1]).abs() < 3.0);

        let image = pixels::capture(&studio);
        crate::craft_harness::save_fixture_capture(&image.image, "studio-breadcrumb-rtl-2x-density.png");
        let y = center(row_bounds)[1];
        let right = pixels::at(&image, [row_bounds.x + row_bounds.width - 1.5, y]);
        pixels::assert_color(right, pixels::srgb(accent));
        assert_ne!(pixels::at(&image, [row_bounds.x + 1.5, y]), right);
        let ground = pixels::at(&image, [breadcrumb.x, breadcrumb.y]);
        let ink = pixels::ink(&image, breadcrumb, ground).expect("mirrored Breadcrumb chevron ink");
        assert!((center(ink)[1] - center(breadcrumb)[1]).abs() <= 0.5, "chevron ink {ink:?} must center in {breadcrumb:?}");
        let middle = Rect::new(ink.x, center(ink)[1] - 0.5, ink.width, 1.0);
        let tip = pixels::ink(&image, middle, ground).expect("chevron tip");
        assert!(
            center(tip)[0] < center(ink)[0],
            "RTL chevron must point left: separator {breadcrumb:?}, ink {ink:?}, tip {tip:?}, background {ground:?}"
        );
    }
}

cpu_only! {
    use fret_core::{InputEvent, Modifiers, input::PointerId, layout::OverscrollBehavior};
    use fret_test::golden::CpuGoldenRenderer;
    use super::{SIZE, contains_ink, content, mount_fixture, text_glyphs_with_clip};
    use crate::cpu_preview;
    include!("layout_cpu.rs");
}
