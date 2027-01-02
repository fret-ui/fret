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
fn mod_square_theme_relocates_only_the_affected_app_radius_slots() {
    use std::path::Path;

    use fret_compiler::{CompileOptions, blake3_64, compile_package_with_host_tags};
    use fret_core::{UiTree, layout::ViewportMetrics};
    use fret_data::{
        SurfaceEnvironment,
        blueprint::host_tag_names,
        runtime::{BundleMountOptions, FretBundle, ModArchive},
    };
    use fret_tooling::project::ProjectFiles;

    let files = [
        (
            "host/fret.toml",
            r#"
[package]
name = "host"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[exports]
"." = "src/main.fret"
[dependencies]
"@fret_ui/app" = { path = "../registry/@fret_ui/app" }
"#,
        ),
        (
            "host/src/main.fret",
            r#"@fret(1)
import { AppTokens, Avatar, Badge, Switch } from "@fret_ui/app"
export { AppTokens } from "@fret_ui/app/themes"
theme square for AppTokens {}

export component Main() {
    col @theme(apply: square) {
        Avatar(key: "avatar", label: "Avatar", initials: "A")
        Badge(key: "badge", label: "Badge", pill: true)
        Switch(key: "switch", label: "Switch")
        frame(key: "full", radius: $AppTokens.radius.full)
        frame(key: "pill", radius: $AppTokens.radius.pill)
        frame(key: "unrelated", radius: $AppTokens.radius.xs)
    }
}
"#,
        ),
        (
            "square/fret.toml",
            r#"
[package]
name = "square"
version = "1.0.0"
role = "mod"
entry = "src/main.fret"
[mod]
target = "host"
target_version = ">=1.0, <2.0"
[dependencies]
host = { path = "../host" }
"#,
        ),
        (
            "square/src/main.fret",
            r#"@fret(1)
import { AppTokens } from "host"
export theme square for AppTokens { radius { md = 0dp } }
"#,
        ),
    ];
    let packages = crate::package_fixtures::packages();
    let fs = ProjectFiles::new(
        |path: &Path| {
            files
                .iter()
                .find(|(file, _)| path == Path::new(file))
                .map(|(_, text)| text.as_bytes().to_vec())
                .or_else(|| packages.read(path))
        },
        |path: &Path| {
            Some(
                packages
                    .list(path)
                    .cloned()
                    .chain(files.iter().filter_map(|(file, _)| {
                        let entry = Path::new(file)
                            .strip_prefix(path)
                            .ok()?
                            .components()
                            .next()?;
                        entry.as_os_str().to_str().map(str::to_owned)
                    }))
                    .collect(),
            )
        },
        |_| false,
    );
    let tags = host_tag_names(crate::package_fixtures::standard_tags());
    let tags = tags.iter().map(String::as_str).collect::<Vec<_>>();
    let options = CompileOptions::default().with_pack_mod(true);
    let app = compile_package_with_host_tags(&fs, "host", None, &options, &tags);
    let bundle = FretBundle::from_fretb(
        &app.fretb
            .unwrap_or_else(|| panic!("{:#?}", app.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    let square = compile_package_with_host_tags(&fs, "square", None, &options, &tags);
    let archive = ModArchive::from_fretpak(
        &square
            .fretpak
            .unwrap_or_else(|| panic!("{:#?}", square.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    let imports = archive.bundle().schema_metadata().unwrap();
    let expected = ["md", "full", "pill", "smoothing", "reveal"]
        .map(|key| blake3_64(format!("AppTokens.radius.{key}").as_bytes()));
    assert_eq!(imports.len(), 24 * expected.len());
    for hash in expected {
        assert!(
            imports
                .as_chunks::<24>()
                .0
                .iter()
                .any(|slot| slot.starts_with(&hash.to_le_bytes()))
        );
    }

    // Overriding `AppTokens.font.size_md` must NOT fail with E612 on implicitly derived `TextStyle`
    // slots (`font.body`/`font.code`), while an explicit `TextStyle` override still fails with E612.
    let font_mod_files = [
        (
            "enlarged/fret.toml",
            r#"
[package]
name = "enlarged"
version = "1.0.0"
role = "mod"
entry = "src/main.fret"
[mod]
target = "host"
target_version = ">=1.0, <2.0"
[dependencies]
host = { path = "../host" }
"#,
        ),
        (
            "enlarged/src/main.fret",
            r#"@fret(1)
import { AppTokens } from "host"
export theme enlarged for AppTokens { font { size_md = 1rem } }
"#,
        ),
        (
            "bad_style/fret.toml",
            r#"
[package]
name = "bad_style"
version = "1.0.0"
role = "mod"
entry = "src/main.fret"
[mod]
target = "host"
target_version = ">=1.0, <2.0"
[dependencies]
host = { path = "../host" }
"#,
        ),
        (
            "bad_style/src/main.fret",
            r#"@fret(1)
import { AppTokens } from "host"
export theme bad_style for AppTokens {
    font {
        body = {
            font_family: "Inter Variable",
            font_size: 1rem,
            line_height: 1.4x,
        }
    }
}
"#,
        ),
        (
            "indirect_host/fret.toml",
            r#"
[package]
name = "indirect_host"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[exports]
"." = "src/main.fret"
"#,
        ),
        (
            "indirect_host/src/main.fret",
            r#"@fret(1)
fn via_fn() -> Length = $ui.base
export tokens Other {
    bridge: Length = $ui.base
}
export tokens Ui as ui {
    base: Length = 8dp
    first: Length = $ui.base
    second: Length = $ui.first
    helper: Length = via_fn()
    indirect: Length = $Other.bridge
    unrelated: Length = 99dp
}
theme special for Ui {}
export component Main() {
    col @theme(apply: special) {
        frame(key: "base", w: $ui.base)
        frame(key: "first", w: $ui.first)
        frame(key: "second", w: $ui.second)
        frame(key: "helper", w: $ui.helper)
        frame(key: "indirect", w: $ui.indirect)
        frame(key: "unrelated", w: $ui.unrelated)
    }
}
"#,
        ),
        (
            "indirect_mod/fret.toml",
            r#"
[package]
name = "indirect_mod"
version = "1.0.0"
role = "mod"
entry = "src/main.fret"
[mod]
target = "indirect_host"
target_version = ">=1.0, <2.0"
[dependencies]
indirect_host = { path = "../indirect_host" }
"#,
        ),
        (
            "indirect_mod/src/main.fret",
            r#"@fret(1)
import { Ui as Palette } from "indirect_host"
export theme special for Palette { base = 12dp }
"#,
        ),
    ];
    let ext_fs = ProjectFiles::new(
        |path: &Path| {
            font_mod_files
                .iter()
                .chain(files.iter())
                .find(|(file, _)| path == Path::new(file))
                .map(|(_, text)| text.as_bytes().to_vec())
                .or_else(|| packages.read(path))
        },
        |path: &Path| {
            Some(
                packages
                    .list(path)
                    .cloned()
                    .chain(
                        font_mod_files
                            .iter()
                            .chain(files.iter())
                            .filter_map(|(file, _)| {
                                let entry = Path::new(file)
                                    .strip_prefix(path)
                                    .ok()?
                                    .components()
                                    .next()?;
                                entry.as_os_str().to_str().map(str::to_owned)
                            }),
                    )
                    .collect(),
            )
        },
        |_| false,
    );
    let enlarged = compile_package_with_host_tags(&ext_fs, "enlarged", None, &options, &tags);
    let enlarged_archive = ModArchive::from_fretpak(
        &enlarged
            .fretpak
            .unwrap_or_else(|| panic!("{:#?}", enlarged.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    let enlarged_imports = enlarged_archive.bundle().schema_metadata().unwrap();
    assert_eq!(enlarged_imports.len(), 24);
    assert!(enlarged_imports.starts_with(&blake3_64(b"AppTokens.font.size_md").to_le_bytes()));

    let bad_style = compile_package_with_host_tags(&ext_fs, "bad_style", None, &options, &tags);
    assert!(bad_style.fretpak.is_none());
    assert!(
        bad_style.diagnostics.iter().any(|d| d.code == "E612"),
        "{:#?}",
        bad_style.diagnostics
    );

    let indirect_app =
        compile_package_with_host_tags(&ext_fs, "indirect_host", None, &options, &tags);
    let indirect_bundle = FretBundle::from_fretb(
        &indirect_app
            .fretb
            .unwrap_or_else(|| panic!("{:#?}", indirect_app.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    let indirect_mod =
        compile_package_with_host_tags(&ext_fs, "indirect_mod", None, &options, &tags);
    let indirect_archive = ModArchive::from_fretpak(
        &indirect_mod
            .fretpak
            .unwrap_or_else(|| panic!("{:#?}", indirect_mod.diagnostics)),
        &options.mount_profile,
    )
    .unwrap();
    let indirect_imports = indirect_archive.bundle().schema_metadata().unwrap();
    let indirect_expected = ["base", "first", "second", "helper", "indirect"]
        .map(|slot| blake3_64(format!("Ui.{slot}").as_bytes()));
    assert_eq!(indirect_imports.len(), 24 * indirect_expected.len());
    for hash in indirect_expected {
        assert!(
            indirect_imports
                .as_chunks::<24>()
                .0
                .iter()
                .any(|slot| slot.starts_with(&hash.to_le_bytes()))
        );
    }
    let (mut itree, mut istore) = (UiTree::new(), DataStore::new());
    let mut imount = indirect_bundle
        .mount(
            "Main",
            &mut itree,
            &mut istore,
            BundleMountOptions::default()
                .with(|options| options.package = Some("indirect_host"))
                .with_schema_names(&["Ui"]),
        )
        .unwrap();
    assert!(
        imount
            .mount_mod(&indirect_archive, &mut itree, &mut istore)
            .unwrap()
            .id()
            .is_some()
    );
    imount.flush(&mut itree, &mut istore).unwrap();
    let iroot = imount.root();
    for (key, expected_w) in [
        ("base", 12.0),
        ("first", 12.0),
        ("second", 12.0),
        ("helper", 12.0),
        ("indirect", 12.0),
        ("unrelated", 99.0),
    ] {
        let node = itree.find_by_key(iroot, key).unwrap();
        assert_eq!(
            itree.style(node).unwrap().w,
            Some(fret_core::layout::AxisSizing::Length(
                fret_core::layout::Length::Px(expected_w)
            )),
            "indirect Mod token slot `{key}`"
        );
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with(|options| options.package = Some("host"))
                .with_schema_names(&["AppTokens"])
                .with_environment(SurfaceEnvironment::new(
                    ViewportMetrics::new([512.0, 384.0]),
                    96.0,
                    1.0,
                )),
        )
        .unwrap();
    let root = mount.root();
    let keys = [
        "avatar",
        "badge",
        "switch_track",
        "switch_thumb",
        "full",
        "pill",
        "unrelated",
    ];
    let radii = |tree: &UiTree| {
        keys.map(|key| {
            tree.style(tree.find_by_key(root, key).unwrap())
                .unwrap()
                .corners
                .top_left
        })
    };
    let baseline = radii(&tree);
    assert!(baseline.iter().all(|radius| *radius > 0.0), "{baseline:?}");
    assert!(
        mount
            .mount_mod(&archive, &mut tree, &mut store)
            .unwrap()
            .id()
            .is_some()
    );
    mount.flush(&mut tree, &mut store).unwrap();
    let square = radii(&tree);
    assert_eq!(square[..6], [0.0; 6]);
    assert_eq!(square[6], baseline[6]);
}

#[test]
fn visual_qa_rounded_corner_clearance_data_table_and_grid() {
    const BODY: &str = r#"
DataTable(
    viewport_height: 30dp,
    columns: [{ id: 1u64, label: "File" }],
    rows: [{ id: 1u64, cells: [{ id: 1u64, label: "AtlasPreview" }] }],
    w: 264px,
) {
    fill header {
        text &table_title("Exports", key: "table_title", color: $AppTokens.text.primary, font_size: $AppTokens.font.size_md)
    }
}
DataGrid(key: "data_grid", viewport_height: 56dp, tile_width: 106dp, w: 264px) {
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
        let panels = [(table, 8.0), (grid, 10.0)].map(|(panel, expected)| {
            let radius = quad(&ui, panel).2.unwrap().corners.top_left;
            assert_eq!(radius, expected * SCALE, "{theme}");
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
        thumb.x > track.x && thumb.x + thumb.width <= center(track)[0] + SCALE + 0.01,
        "checked RTL thumb {thumb:?} inside track {track:?}"
    );
    assert_eq!(thumb.x - track.x, SCALE);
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
    let (unfocused_fill, border, paint) = quad(&studio, row_bounds);
    assert_eq!(border, BorderWidths([0.0, 2.0, 0.0, 0.0]));
    let palette = registry_palette("studio", "light");
    assert_eq!(unfocused_fill, palette("$surface.selected_secondary"));
    assert_eq!(paint.unwrap().border_color, fret_render::Color::TRANSPARENT);
    assert!(studio.tree.set_accessibility_focus(studio.root(), row));
    settle(&mut studio);
    let (focused_fill, border, paint) = quad(&studio, row_bounds);
    assert_eq!(border, BorderWidths([0.0, 2.0, 0.0, 0.0]));
    assert_eq!(focused_fill, palette("$accent.subtle"));
    assert_eq!(paint.unwrap().border_color, fret_render::Color::TRANSPARENT);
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
        assert!(
            thumb.x <= track.x + 4.0
                && center(thumb)[0] < center(track)[0]
                && thumb_ink.width >= 10.0
                && thumb_ink.x + thumb_ink.width <= thumb.x + thumb.width + 6.0
                && center(thumb_ink)[0] < center(track)[0],
            "thumb_ink={thumb_ink:?} track={track:?} thumb={thumb:?} fill={fill:?}"
        );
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
        let selected_fill = pixels::at(&image, [row_bounds.x + row_bounds.width - 1.5, y]);
        pixels::assert_color(selected_fill, pixels::srgb(palette("$accent.subtle")));
        let unselected_fill = pixels::at(
            &image,
            [
                scene_bounds.x + scene_bounds.width - 1.5,
                center(scene_bounds)[1],
            ],
        );
        assert_ne!(unselected_fill, selected_fill);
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
