use fret_core::{
    InputEvent, Modifiers, NodeKind,
    input::PointerId,
    layout::{Direction, OverscrollBehavior},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::{BorderWidths, Rect};
use fret_test::{Finder, FretTester, check_a11y_invariants, golden::CpuGoldenRenderer};

#[cfg(feature = "registry-goldens")]
use super::pixels;
use super::{
    SCALE, SIZE, ScaleContext, assert_glyph_text, bounds, center, contains_ink, content, corners,
    glyph_outline, glyphs_in, mount, mount_fixture, mount_with_declarations, part_in, quad, settle,
    strictly_contains, text_glyphs_with_clip, visual,
};
use crate::{cpu_preview, craft_harness::only, fixtures::keyed, palette::registry_palette};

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
    #[cfg(feature = "registry-goldens")]
    let mut gpu = pixels::renderer();
    for theme in ["light", "dark"] {
        let mut ui = mount("app", theme, BODY, DataStore::new());
        settle(&mut ui);
        let table = bounds(&ui, "data_table");
        let grid = bounds(&ui, "data_grid");
        let panels = [table, grid].map(|panel| {
            let radius = quad(&ui, panel).2.unwrap().corners.top_left;
            assert_eq!(radius, 10.0, "{theme}");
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
            assert!(tile.x >= grid.x + 9.0 && tile.y >= grid.y + 9.0);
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

        #[cfg(feature = "registry-goldens")]
        {
            let drawn = pixels::capture(&mut gpu, &ui);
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
            let clipped_blank = pixels::capture(&mut gpu, &ui);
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
            let unclipped_blank = pixels::capture(&mut gpu, &ui);
            set_labels_opacity(&mut ui, 1.0);
            let reference = pixels::capture(&mut gpu, &ui);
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
    assert!(thumb.x > track.x && thumb.x + thumb.width < center(track)[0] + 1.0);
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
        r#"extern outliner_selection: List<RowKey> = "gallery.outliner_selection""#,
        r#"
TreeOutliner(selection <=> outliner_selection, w: 240px)
Breadcrumb(key: "breadcrumb", items: [{ id: 1u64, label: "Assets" }, { id: 2u64, label: "Meshes" }])
"#,
        crate::gallery::gallery_data(),
    );
    studio
        .tree
        .set_root_language(Direction::Rtl, Some("ar".into()));
    crate::outliner::attach_outliner(&mut studio);
    settle(&mut studio);
    let row = crate::outliner::outliner(&studio)
        .row_node_by_key(&crate::gallery::CAMERA_KEY.into())
        .unwrap();
    assert!(
        studio
            .tree
            .semantic_flags(row)
            .contains(SemanticsFlags::SELECTED)
    );
    let row_bounds = visual(&studio, row);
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
    assert!(studio.tree.world_affine(separator).unwrap().to_cols_array()[0] < -0.99);
    let breadcrumb = visual(&studio, separator);
    let first = part_in(&studio, breadcrumb_root, "segment");
    let last = part_in(&studio, breadcrumb_root, "current");
    assert!(center(visual(&studio, last))[0] < center(breadcrumb)[0]);
    assert!(center(breadcrumb)[0] < center(visual(&studio, first))[0]);

    #[cfg(feature = "registry-goldens")]
    {
        let mut gpu = pixels::renderer();
        let image = pixels::capture(&mut gpu, &app);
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

        let image = pixels::capture(&mut gpu, &studio);
        let y = center(row_bounds)[1];
        let right = pixels::at(&image, [row_bounds.x + row_bounds.width - 1.5, y]);
        pixels::assert_color(right, pixels::srgb(accent));
        assert_ne!(pixels::at(&image, [row_bounds.x + 1.5, y]), right);
        let ground = pixels::at(&image, [breadcrumb.x, breadcrumb.y]);
        let ink = pixels::ink(&image, breadcrumb, ground).expect("mirrored Breadcrumb chevron ink");
        let middle = Rect::new(ink.x, center(ink)[1] - 0.5, ink.width, 1.0);
        let tip = pixels::ink(&image, middle, ground).expect("chevron tip");
        assert!(
            center(tip)[0] < center(ink)[0],
            "RTL chevron must point left"
        );
    }
}

#[test]
fn breadcrumb_chevron_ink_points_toward_the_next_segment() {
    for (registry, role) in [
        ("app", SemanticsRole::Navigation),
        ("studio", SemanticsRole::Group),
    ] {
        let mut ui = mount(
            registry,
            "light",
            r#"Breadcrumb(items: [{ id: 1u64, label: "Assets" }, { id: 2u64, label: "Meshes" }])"#,
            DataStore::new(),
        );
        let mut cpu = CpuGoldenRenderer::default();
        for (direction, suffix, rtl) in [
            (Direction::Ltr, "ltr", false),
            (Direction::Rtl, "rtl", true),
        ] {
            ui.tree
                .set_root_language(direction, Some(if rtl { "ar" } else { "en" }.into()));
            settle(&mut ui);
            let nav = only(&ui, Finder::Role(role));
            let icon = ui
                .tree
                .children(nav)
                .iter()
                .copied()
                .find(|&node| matches!(ui.tree.kind(node), Some(NodeKind::Icon(_))))
                .unwrap();
            let bounds = visual(&ui, icon);
            let clip = Rect::new(
                bounds.x * SCALE,
                bounds.y * SCALE,
                bounds.width * SCALE,
                bounds.height * SCALE,
            );
            let image = cpu.capture(&ui).unwrap().image;
            let ground = image.pixel(2, 2).unwrap();
            let ink = image
                .ink_bounds(clip, ground, 2)
                .expect("visible breadcrumb chevron");
            let middle = Rect::new(ink.x, center(ink)[1] - 1.0, ink.width, 2.0);
            let tip = image.ink_bounds(middle, ground, 2).expect("chevron tip");
            let dx = center(tip)[0] - center(ink)[0];
            assert!(
                if rtl { dx < -1.0 } else { dx > 1.0 },
                "{registry} {suffix}: {ink:?}, {tip:?}"
            );
            cpu_preview::write(&ui, &format!("{registry}-breadcrumb-{suffix}"));
        }
    }
}

#[test]
fn app_input_group_grows_to_fit_text_affixes_at_double_text_scale() {
    let mut ui = mount(
        "app",
        "light",
        r#"
InputGroup(prefix_text: "Ågj", suffix_text: "Hg", w: 340px) {
    text_input &editor(key: "editor", value: "Name", w: 1fr, self_align_y: .stretch)
}
"#,
        DataStore::new(),
    );
    settle(&mut ui);
    let group = keyed(&ui, "input_group");
    let original_height = visual(&ui, group).height;
    let mut viewport =
        fret_core::layout::ViewportMetrics::new(SIZE.map(|dimension| dimension as f32));
    viewport.root_font_size *= 2.0;
    ui.set_viewport(viewport);
    settle(&mut ui);
    let frame = visual(&ui, group);
    assert!(
        frame.height > original_height,
        "{frame:?} vs {original_height}"
    );
    let editor = visual(&ui, keyed(&ui, "editor"));
    assert_eq!(editor.height, content(&ui, group).height);
    let affix_color = registry_palette("app", "light")("$text.secondary");
    let glyphs: Vec<_> = text_glyphs_with_clip(&ui)
        .filter(|(color, _, _)| *color == affix_color)
        .collect();
    assert_glyph_text(
        &ui,
        &glyphs
            .iter()
            .map(|(_, glyph, _)| *glyph)
            .collect::<Vec<_>>(),
        "ÅgjHg",
    );
    let mut outlines = ScaleContext::new();
    for (_, glyph, clip) in glyphs {
        let ink = glyph_outline(&ui, &mut outlines, glyph);
        let clip = clip.expect("affix lies inside the input frame clip");
        assert!(contains_ink(clip, ink), "ink {ink:?}, clip {clip:?}");
    }
    cpu_preview::write(&ui, "app-input-group-text-scale-2");
}

#[test]
fn avatar_scrub_handle_and_log_detail_scale_without_clipping_at_double_text_scale() {
    // 1. @fret_ui/app Avatar scales with root rem so two-letter initials do not truncate at 2x text scale.
    let mut app_ui = mount(
        "app",
        "dark",
        r#"Avatar(label: "Ada Lovelace", initials: "AL")"#,
        DataStore::new(),
    );
    settle(&mut app_ui);
    let avatar = only(
        &app_ui,
        Finder::Label("Ada Lovelace").and(Finder::Role(SemanticsRole::Image)),
    );
    assert_eq!(visual(&app_ui, avatar).width, 32.0);
    assert_eq!(visual(&app_ui, avatar).height, 32.0);

    let mut viewport =
        fret_core::layout::ViewportMetrics::new(SIZE.map(|dimension| dimension as f32));
    viewport.root_font_size *= 2.0;
    app_ui.set_viewport(viewport);
    settle(&mut app_ui);

    let scaled_avatar = visual(&app_ui, avatar);
    assert_eq!(scaled_avatar.width, 64.0);
    assert_eq!(scaled_avatar.height, 64.0);
    let avatar_glyphs: Vec<_> = text_glyphs_with_clip(&app_ui).collect();
    assert_glyph_text(
        &app_ui,
        &avatar_glyphs
            .iter()
            .map(|(_, glyph, _)| *glyph)
            .collect::<Vec<_>>(),
        "AL",
    );
    let mut outlines = ScaleContext::new();
    for (_, glyph, clip) in avatar_glyphs {
        let ink = glyph_outline(&app_ui, &mut outlines, glyph);
        let clip = clip.expect("avatar initials sit inside clipped avatar");
        assert!(contains_ink(clip, ink), "ink {ink:?}, clip {clip:?}");
    }

    // 2. @fret_ui/studio ScrubNumber handle and LogRow detail line-height scale proportionally at 2x text scale.
    let mut store = DataStore::new();
    let exposure = store.path("exposure");
    assert!(store.set(exposure, 0.8_f64.into()));
    let mut studio_ui = mount_fixture(
        "studio",
        format!(
            r#"@fret(1)

import {{ LogRow, ScrubNumber, StudioTokens }} from "@fret_ui/studio/index.fret"

extern exposure: Number?

export component Fixture() {{
    col &canvas(
        key: "canvas",
        w: {}px,
        h: {}px,
        pad: 20px,
        gap: 12px,
        align_x: .start,
        bg: $StudioTokens.surface.base,
    ) {{
        ScrubNumber(value <=> exposure, label: "EV", accessible_name: "Exposure", w: 220px)
        LogRow(entry: {{
            id: 1u64,
            time: "09:41:02",
            level: .Info,
            message: "Scene loaded",
            detail: "First line\nSecond line",
        }}, w: 420px)
    }}
}}
"#,
            SIZE[0], SIZE[1]
        ),
        store,
    );
    settle(&mut studio_ui);
    let handle = part_in(&studio_ui, studio_ui.root(), "handle");
    let detail = part_in(&studio_ui, studio_ui.root(), "detail");
    let handle_1x = visual(&studio_ui, handle);
    let detail_1x = visual(&studio_ui, detail);
    assert_eq!(handle_1x.width, 24.0);
    assert_eq!(detail_1x.height, 32.0);

    studio_ui.set_viewport(viewport);
    settle(&mut studio_ui);
    let handle_2x = visual(&studio_ui, handle);
    let detail_2x = visual(&studio_ui, detail);
    assert!(
        handle_2x.width >= 48.0,
        "scrub handle should scale with rem at 2x text scale: {handle_2x:?}"
    );
    assert!(
        detail_2x.height >= 63.0,
        "two-line detail line-height should scale from 32px to ~64px at 2x text scale: {detail_2x:?}"
    );
    let ev_glyphs: Vec<_> = text_glyphs_with_clip(&studio_ui)
        .filter(|(_, glyph, _)| {
            glyph.x >= handle_2x.x
                && glyph.x <= handle_2x.x + handle_2x.width
                && glyph.y >= handle_2x.y
                && glyph.y <= handle_2x.y + handle_2x.height
        })
        .collect();
    assert_glyph_text(
        &studio_ui,
        &ev_glyphs
            .iter()
            .map(|(_, glyph, _)| *glyph)
            .collect::<Vec<_>>(),
        "EV",
    );
    for (_, glyph, _) in ev_glyphs {
        let ink = glyph_outline(&studio_ui, &mut outlines, glyph);
        assert!(
            contains_ink(handle_2x, ink),
            "EV glyph ink {ink:?} must fit inside scrub handle {handle_2x:?}"
        );
    }
}

#[test]
fn visual_qa_nested_scroll_area_isolated() {
    let mut ui = mount(
        "app",
        "light",
        r#"
scroll_view &outer(key: "outer", w: 240px, h: 192px, axis: .y, overscroll: .propagate) {
    col() {
        frame(h: 112px)
        frame(w: 200px, h: 80px) {
            ScrollArea(w: 200px, h: 80px, overscroll: "contain") {
                fill { frame(w: 200px, h: 240px, bg: $AppTokens.surface.elevated) }
            }
        }
        frame(h: 208px)
    }
}
"#,
        DataStore::new(),
    );
    settle(&mut ui);
    let outer = keyed(&ui, "outer");
    let inner = keyed(&ui, "scroll_area_viewport");
    assert_eq!(
        ui.tree.style(inner).unwrap().overscroll_behavior,
        OverscrollBehavior::Contain
    );
    let outer_end = ui.tree.scroll_limit(outer)[1];
    let inner_end = ui.tree.scroll_limit(inner)[1];
    let midpoint = outer_end * 0.5;
    let baseline = [0.0, midpoint];
    let step = 24.0;
    assert!(
        midpoint > step && inner_end > step,
        "scroll limits: {outer_end}, {inner_end}"
    );
    assert!(ui.tree.set_scroll_offset(outer, baseline));
    let wheel = |ui: &mut FretTester, point, delta| {
        assert!(
            ui.dispatch(InputEvent::Wheel {
                id: PointerId::Mouse,
                point,
                delta: [0.0, delta],
                modifiers: Modifiers::default(),
            })
            .consumed
        );
        settle(ui);
    };
    for (edge, delta) in [(0.0, -step), (inner_end, step)] {
        assert!(ui.tree.set_scroll_offset(inner, [0.0, edge - delta * 0.5]));
        settle(&mut ui);
        let point = center(visual(&ui, inner));
        let outside = visual(&ui, outer);
        assert!(outside.contains(point[0], point[1]));
        for _ in 0..2 {
            wheel(&mut ui, point, delta);
            assert_eq!(
                ui.tree.scroll_offset(inner),
                [0.0, edge],
                "hit {:?}; inner {:?}; outer {:?}; wheel at {point:?}; inner limit {inner_end}",
                ui.tree.hit_test(ui.root(), point),
                visual(&ui, inner),
                visual(&ui, outer)
            );
            assert_eq!(ui.tree.scroll_offset(outer), baseline);
        }
        wheel(&mut ui, [outside.x + outside.width - 8.0, point[1]], delta);
        assert_eq!(ui.tree.scroll_offset(outer), [0.0, midpoint + delta]);
        assert!(ui.tree.set_scroll_offset(outer, baseline));
    }
}
