use std::{sync::Arc, time::Duration};

use fret_core::{
    KeyCode, NodeId, PseudoState,
    layout::Direction,
    semantics::SemanticsRole,
    text::{Blob, GenericFamily},
};
use fret_data::{DataStore, PathPrivacy, UiBlueprint, UiValue, patch::MountOptions};
use fret_grid::GridMounts;
use fret_syntax::ast::{self, AstNode};
use fret_table::Tables;
use fret_test::{Finder, FretTester, check_a11y_invariants};

use crate::{
    catalog::{all_components_are_live, assert_registry_token_values, live_component_sources},
    craft_harness::{APP_FONTS, key_down as key, record, register_fonts, set_fixture_locale},
    fixtures::{RegistryFixture, keyed, mounted_path, set_list, tags, text},
    outliner::{attach_outliner, outliner},
    palette::registry_palette,
    visual_qa,
};

const MONO: &[u8] = include_bytes!("../../../fret-test/tests/fixtures/FiraMono-subset.ttf");

pub(super) fn app_menu_item(
    id: u64,
    label: &str,
    overrides: impl IntoIterator<Item = (&'static str, UiValue)>,
) -> UiValue {
    record(
        [
            ("id", id.into()),
            ("label", text(label)),
            ("shortcut", UiValue::Null),
            ("icon", UiValue::Null),
            ("variant", text("default")),
            ("disabled", false.into()),
            ("checked", UiValue::Null),
            ("default_checked", UiValue::Null),
            ("group", UiValue::Null),
            ("kind", text("item")),
            ("separator", false.into()),
            ("close_on_select", UiValue::Null),
            ("items", UiValue::List([].into())),
        ]
        .into_iter()
        .chain(overrides),
    )
}

pub(super) const SCENE_KEY: u64 = 1;
pub(super) const CAMERA_KEY: u64 = 2;

pub(super) fn gallery_data() -> DataStore {
    let mut store = DataStore::new();
    set_list(
        &mut store,
        "gallery.sections",
        [
            ("workspace", "Workspace & Settings"),
            ("craft", "Craft & Overlays"),
            ("data", "Data & Collections"),
        ]
        .map(|(id, label)| record([("id", text(id)), ("label", text(label))])),
    );
    set_list(
        &mut store,
        "gallery.commands",
        [("png", "Export PNG"), ("jpeg", "Export JPEG")]
            .map(|(id, label)| record([("id", text(id)), ("label", text(label))])),
    );
    set_list(
        &mut store,
        "gallery.export_columns",
        [(1u64, "File"), (2u64, "Status")]
            .map(|(id, label)| record([("id", id.into()), ("label", text(label))])),
    );
    set_list(
        &mut store,
        "gallery.quality_options",
        [(1u64, "Draft"), (2u64, "Balanced"), (3u64, "High")].map(|(id, label)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("disabled", false.into()),
            ])
        }),
    );
    set_list(
        &mut store,
        "gallery.menu_items",
        [
            (1u64, "Duplicate", "D", false),
            (2u64, "Export", "E", false),
            (3u64, "Archive", "A", true),
        ]
        .map(|(id, label, shortcut, disabled)| {
            app_menu_item(
                id,
                label,
                [("shortcut", text(shortcut)), ("disabled", disabled.into())],
            )
        }),
    );
    set_list(
        &mut store,
        "gallery.tabs",
        [
            (
                1u64,
                "Overview",
                "Inspect the current project and its recent exports.",
            ),
            (2u64, "History", "Review changes to your workspace."),
        ]
        .map(|(id, label, content)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("content", text(content)),
                ("disabled", false.into()),
                ("closable", false.into()),
            ])
        }),
    );
    set_list(
        &mut store,
        "gallery.accordion",
        [
            (
                1u64,
                "Export options",
                "PNG previews use the current display profile.",
            ),
            (
                2u64,
                "Metadata",
                "The project name is added to exported previews.",
            ),
        ]
        .map(|(id, label, content)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("content", text(content)),
                ("disabled", false.into()),
            ])
        }),
    );
    set_list(
        &mut store,
        "gallery.exports",
        [(1u64, "Review.png", "Ready"), (2u64, "Draft.jpeg", "Saved")].map(|(id, name, status)| {
            record([
                ("id", id.into()),
                (
                    "cells",
                    UiValue::List(
                        [
                            record([("id", 1u64.into()), ("label", text(name))]),
                            record([("id", 2u64.into()), ("label", text(status))]),
                        ]
                        .into(),
                    ),
                ),
            ])
        }),
    );
    let password = store.path("gallery.password");
    assert!(store.set_privacy(password, PathPrivacy::Secret));
    assert!(store.set(password, text("")));
    set_list(
        &mut store,
        "gallery.dock_tabs",
        [
            (1u64, "Scene", true, Some("Close Scene")),
            (2u64, "Timeline", false, None),
        ]
        .map(|(id, label, closable, close_label)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("dirty", false.into()),
                ("closable", UiValue::Bool(closable)),
                ("close_label", close_label.map_or(UiValue::Null, text)),
                ("disabled", false.into()),
                ("reorder_target", UiValue::Null),
            ])
        }),
    );
    set_list(
        &mut store,
        "gallery.tools",
        [(1u64, "Move"), (2u64, "Rotate"), (3u64, "Scale")].map(|(id, label)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("icon", UiValue::Null),
                ("shortcut", UiValue::Null),
                ("checked", UiValue::Null),
                ("disabled", false.into()),
            ])
        }),
    );
    set_list(
        &mut store,
        "gallery.outliner",
        [
            (SCENE_KEY, "Scene root", None),
            (CAMERA_KEY, "Camera Rig", Some(SCENE_KEY)),
            (3, "Key light", Some(SCENE_KEY)),
            (4, "Stage", Some(SCENE_KEY)),
        ]
        .map(|(id, label, parent)| {
            record([
                ("id", id.into()),
                ("label", text(label)),
                ("parent", parent.map_or(UiValue::Null, UiValue::from)),
            ])
        }),
    );
    set_list(
        &mut store,
        "gallery.outliner_selection",
        [CAMERA_KEY.into()],
    );
    set_list(&mut store, "gallery.outliner_expanded", [SCENE_KEY.into()]);
    set_list(
        &mut store,
        "gallery.log",
        [
            (1u64, "09:41:02", 0u64, "Info", "Scene loaded"),
            (2u64, "09:41:03", 1u64, "Warn", "Texture pack offline"),
            (3u64, "09:41:04", 0u64, "Info", "Using local preview"),
        ]
        .map(|(id, time, level, level_label, message)| {
            record([
                ("id", id.into()),
                ("time", text(time)),
                ("level", level.into()),
                ("level_label", text(level_label)),
                ("message", text(message)),
                ("repeats", 1_i64.into()),
                ("detail", text("")),
            ])
        }),
    );
    store
}

pub(super) fn register_mono(tester: &mut FretTester) {
    let fonts = tester.text_cache().font_collection_mut();
    let registered = fonts.register_fonts(Blob::new(Arc::new(MONO)), None);
    assert_eq!(registered.len(), 1);
    for generic in [GenericFamily::UiMonospace, GenericFamily::Monospace] {
        let fallback: Vec<_> = fonts.generic_families(generic).collect();
        fonts.set_generic_families(
            generic,
            registered.iter().map(|(id, _)| *id).chain(fallback),
        );
    }
}

#[test]
fn studio_gallery_monospace_label_paints_fira_mono_for_both_generics() {
    let mut pack = RegistryFixture::read("studio");
    let palette = "themes/dark.fret";
    let source = std::str::from_utf8(&pack.assets[palette].0)
        .unwrap()
        .to_owned();
    for family in ["ui-monospace", "monospace"] {
        let fallback = "JetBrains Mono, ui-monospace, monospace";
        assert!(source.contains(fallback));
        pack.replace(palette, source.replace(fallback, family));
        let tester = mount_gallery(studio_workspace(&mut pack, "dark"), STUDIO_SIZE, false);
        let kicker = keyed(&tester, "gallery_kicker");
        let bounds = tester.tree.visual_bounds(kicker).unwrap();
        let glyphs = visual_qa::text_glyphs(&tester)
            .filter(|(_, glyph)| bounds.contains(glyph.x, glyph.y))
            .collect::<Vec<_>>();
        assert_eq!(glyphs.len(), "FRET / STUDIO".len(), "{family}");
        for (_, glyph) in glyphs {
            let font = tester.glyph_font(glyph.key.font_id).unwrap();
            assert!(
                font.face.data.as_ref() == MONO,
                "{family} did not paint Fira Mono"
            );
        }
    }
}

#[track_caller]
pub(super) fn gallery_section(tester: &FretTester) -> fret_data::PathId {
    let [group] = Finder::Label("Gallery section")
        .and(Finder::Role(SemanticsRole::RadioGroup))
        .find(&tester.snapshot())
        .try_into()
        .expect("one Gallery section selector");
    tester
        .mounted()
        .unwrap()
        .write_binding(group, "value")
        .expect("Gallery section binding")
        .path
}

pub(super) fn revision(
    pack: &mut RegistryFixture,
    theme: &str,
    size: [u32; 2],
    prefix: &str,
    aliased: bool,
) -> UiBlueprint {
    revision_with_content(pack, theme, size, prefix, aliased, "")
}

pub(super) fn studio_workspace(pack: &mut RegistryFixture, theme: &str) -> UiBlueprint {
    let [width, height] = STUDIO_SIZE;
    let initial = match theme {
        "light" => "Light",
        "dark" => "Dark",
        "high-contrast" => "HighContrast",
        _ => panic!("unknown Studio palette {theme}"),
    };
    pack.replace(
        "workspace.fret",
        format!(
            r#"@fret(1)
import {{ Gallery }} from "@fret_ui/stories/studio/workspace.fret"
import {{ StudioTokens, studio_dark, studio_light, studio_high_contrast }} from "@fret_ui/studio"

enum Palette {{ Dark, Light, HighContrast }}

export component Fixture() {{
    state palette: Palette = .{initial}
    stack(key: "viewport", w: {width}px, h: {height}px, bg: $StudioTokens.surface.base)
        @theme(apply: palette == .Light ? studio_light :
                     palette == .HighContrast ? studio_high_contrast : studio_dark) {{
        Gallery()
    }}
}}
"#,
        ),
    );
    pack.load("workspace.fret")
}

fn revision_with_content(
    pack: &mut RegistryFixture,
    theme: &str,
    [width, height]: [u32; 2],
    prefix: &str,
    aliased: bool,
    extra: &str,
) -> UiBlueprint {
    let prefix = if prefix.is_empty() {
        format!("@fret_ui/{}/", pack.kind)
    } else {
        prefix.to_owned()
    };
    let (import, namespace) = if aliased {
        (format!("import \"{prefix}gallery.fret\" as ui"), "ui::")
    } else {
        (
            format!("import {{ Gallery }} from \"{prefix}gallery.fret\""),
            "",
        )
    };
    let theme = theme.replace('-', "_");
    let (theme_import, main_theme, surface, gallery_args) = match pack.kind {
        "app" => (
            format!(
                "import {{ {theme} }} from \"@fret_ui/app/themes/{theme}.fret\"\nimport {{ AppTokens }} from \"@fret_ui/app/themes/light.fret\""
            ),
            theme.clone(),
            "$AppTokens.surface.base",
            "hosted_collections: true".to_owned(),
        ),
        "studio" => {
            let (theme, choice) = match theme.as_str() {
                "light" => ("studio_light", "Light"),
                "high_contrast" => ("studio_high_contrast", "HighContrast"),
                "slate_dark" => ("slate_dark", "Slate"),
                _ => ("studio_dark", "Dark"),
            };
            (
                format!(
                    "import {{ {theme} }} from \"{prefix}index.fret\"\nimport {{ StudioTokens }} from \"{prefix}themes/dark.fret\"\nimport {{ GalleryPalette }} from \"{prefix}gallery.fret\""
                ),
                theme.into(),
                "$StudioTokens.surface.base",
                "palette <=> palette".to_owned() + &format!("\n// {choice}"),
            )
        }
        _ => unreachable!(),
    };
    let (args, state) = if let Some((args, choice)) = gallery_args.split_once("\n// ") {
        (args, format!("state palette: GalleryPalette = .{choice}"))
    } else {
        (gallery_args.as_str(), String::new())
    };
    let extra_import = if extra.is_empty() {
        ""
    } else {
        "import { ScrollArea } from \"@fret_ui/app/components/scroll_area.fret\""
    };
    let source = format!(
        r#"@fret(1)
{import}
{theme_import}
{extra_import}
export component Fixture() {{
    {state}
    stack(key: "viewport", w: {width}px, h: {height}px, bg: {surface}) @theme(apply: {main_theme}) {{
        {namespace}Gallery &gallery({args})
        {extra}
    }}
}}
"#
    );
    pack.replace("fixture.fret", source);
    pack.load("fixture.fret")
}

pub(super) fn mount_gallery(blueprint: UiBlueprint, size: [u32; 2], rtl: bool) -> FretTester {
    mount_gallery_with_options(blueprint, size, rtl, MountOptions::default())
}

fn mount_gallery_with_options(
    blueprint: UiBlueprint,
    size: [u32; 2],
    rtl: bool,
    options: MountOptions,
) -> FretTester {
    let mut tester = prepare_gallery(blueprint, size, rtl, options);
    tester.pump(Duration::ZERO).unwrap();
    check_registry_semantics(&tester);
    tester
}

fn prepare_gallery(
    blueprint: UiBlueprint,
    size: [u32; 2],
    rtl: bool,
    options: MountOptions,
) -> FretTester {
    let mut tester = FretTester::mount_with_options(
        blueprint,
        "Fixture",
        (size[0] as f32, size[1] as f32),
        &tags(),
        gallery_data(),
        MountOptions {
            track_changes: true,
            ..options
        },
    )
    .unwrap();
    if tester.tree.find_by_key(tester.root(), "outline").is_some() {
        attach_outliner(&mut tester);
    }
    let mount = tester.mounted().unwrap();
    let documents = mount.module().documents();
    let app = mount.live_nodes().any(|node| {
        mount
            .source_span(node)
            .and_then(|span| documents.source_snapshot(span.file_id))
            .and_then(|source| source.uri())
            .is_some_and(|uri| uri.as_str().contains("@fret_ui/app/"))
    });
    register_mono(&mut tester);
    if app {
        register_fonts(&mut tester, APP_FONTS);
    }
    if rtl {
        set_fixture_locale(&mut tester.store, Direction::Rtl);
    }
    tester
}

fn check_registry_semantics(tester: &FretTester) {
    let snapshot = tester.snapshot();
    if let Err(errors) = check_a11y_invariants(&snapshot) {
        let nodes: Vec<_> = snapshot
            .nodes
            .iter()
            .filter(|node| {
                errors
                    .iter()
                    .any(|error| error.starts_with(&format!("{:?}", node.id)))
            })
            .map(|node| (node.id, &node.key, &node.semantics))
            .collect();
        panic!("{errors:?}\nAffected nodes: {nodes:#?}");
    }
}

pub(super) const APP_SIZE: [u32; 2] = [1220, 860];
pub(super) const STUDIO_SIZE: [u32; 2] = [672, 560];

#[test]
fn registries_preserve_live_nodes_and_focus_on_reload() {
    for (kind, size) in [("app", APP_SIZE), ("studio", STUDIO_SIZE)] {
        let mut pack = RegistryFixture::read(kind);
        let prefix = format!("@fret_ui/{kind}/");
        let extra = if kind == "app" {
            r#"
frame &reload_scroll(key: "reload_scroll", inset_end: 16px, offset_y: 16px, anchor: .bottom_start) {
    ScrollArea(visibility: "always", w: 160px, h: 72px) {
        frame &reload_scroll_content(w: 160px, h: 220px)
    }
}
"#
        } else {
            ""
        };
        let blueprint = revision_with_content(&mut pack, "light", size, &prefix, false, extra);
        let mut tester = prepare_gallery(
            blueprint.clone(),
            size,
            false,
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        );
        let mut tables = Tables::default();
        let mut grids = GridMounts::default();
        if kind == "app" {
            let section = gallery_section(&tester);
            assert!(
                tester
                    .store
                    .commit_local_value(section, 3u64.into())
                    .is_some()
            );
        }
        tester
            .pump_with_mount_deltas(Duration::ZERO, |tree, store, mount, delta| {
                tables.apply_delta(tree, store, Some(mount), delta, |_, _| {});
                assert!(
                    grids
                        .apply_delta(tree, store, Some(mount), delta, |_, _| {})
                        .is_empty()
                );
            })
            .unwrap();
        check_registry_semantics(&tester);
        if kind == "studio" {
            let mut sources = live_component_sources(&pack, &tester, &blueprint);
            let graph = Finder::Role(SemanticsRole::Tab)
                .and(Finder::Label("Material graph, unsaved changes"));
            tester.click(&graph, true).unwrap();
            tester.pump(Duration::ZERO).unwrap();
            sources.extend(live_component_sources(&pack, &tester, &blueprint));
            let viewport = Finder::Role(SemanticsRole::Tab).and(Finder::Label("Viewport"));
            tester.click(&viewport, true).unwrap();
            tester.pump(Duration::ZERO).unwrap();

            let gallery = std::str::from_utf8(&pack.assets["gallery.fret"].0).unwrap();
            let gallery = ast::Module::cast(fret_syntax::parse(gallery).root()).unwrap();
            let imports: Vec<_> = gallery
                .imports()
                .filter_map(|import| import.source())
                .map(|path| {
                    path.text()
                        .trim_matches('"')
                        .trim_start_matches("./")
                        .to_owned()
                })
                .collect();
            all_components_are_live(imports.iter().map(String::as_str), &sources);
            assert_registry_token_values("studio");
        }
        let root = keyed(&tester, "viewport");
        let scroll_port = (kind == "app").then(|| {
            let viewport = reload_scroll_viewport(&tester);
            assert_eq!(tester.tree.bounds(viewport).unwrap().height, 72.0);
            assert!(tester.tree.set_scroll_offset(viewport, [0.0, 48.0]));
            viewport
        });
        if kind == "app" {
            assert!(tables.get(keyed(&tester, "data_table_viewport")).is_some());
        }
        let grid = if kind == "app" {
            "data_grid_viewport"
        } else {
            "grid"
        };
        assert!(grids.get(keyed(&tester, grid)).is_some());

        key(&mut tester, KeyCode::Tab);
        let focus = tester.tree.focused().unwrap();
        assert!(
            tester
                .tree
                .pseudo_state(focus)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        let active_spans: Vec<_> = tester
            .snapshot()
            .nodes
            .into_iter()
            .filter_map(|node| {
                let span = tester.mounted()?.source_span(node.id)?;
                let source = blueprint.source_snapshot(span.file_id)?;
                pack.relative(source.uri()?.as_str())?
                    .starts_with("components/")
                    .then_some((node.id, span))
            })
            .collect();
        let edited_files: Vec<_> = pack
            .assets
            .iter()
            .filter(|(file, _)| file.starts_with("components/"))
            .map(|(file, (bytes, _))| {
                (
                    file.clone(),
                    format!("// Reloaded\n{}", std::str::from_utf8(bytes).unwrap()),
                )
            })
            .collect();
        for (file, updated) in edited_files {
            pack.replace(&file, updated);
        }
        let old_background = tester.tree.style(root).unwrap().background;
        let theme_file = "themes/light.fret";
        let theme_source = std::str::from_utf8(&pack.assets[theme_file].0).unwrap();
        let (before, after) = if kind == "app" {
            ("base: Color = #FAFAFA", "base: Color = #010203")
        } else {
            ("frame = #DFDFE3", "frame = #010203")
        };
        assert!(theme_source.contains(before), "{kind} light palette");
        pack.replace(theme_file, theme_source.replace(before, after));
        let updated = revision_with_content(&mut pack, "light", size, &prefix, false, extra);
        tester
            .reload(updated)
            .unwrap_or_else(|error| panic!("{kind} reload: {error}"));
        tester.pump(Duration::ZERO).unwrap();
        assert_eq!(keyed(&tester, "viewport"), root);
        assert_eq!(tester.tree.focused(), Some(focus));
        if let Some(viewport) = scroll_port {
            assert_eq!(reload_scroll_viewport(&tester), viewport);
            assert_eq!(tester.tree.scroll_offset(viewport), [0.0, 48.0]);
        }
        assert_ne!(
            tester.tree.style(root).unwrap().background,
            old_background,
            "{kind}"
        );
        for (id, before) in active_spans {
            let after = tester
                .mounted()
                .unwrap()
                .source_span(id)
                .expect("component node survived reload");
            assert_eq!(after.file_id, before.file_id);
            assert_eq!(after.start, before.start + "// Reloaded\n".len());
        }
        assert!(tester.take_output().actions.is_empty());
        check_a11y_invariants(&tester.snapshot()).unwrap();
        tester.check_retained_paint().unwrap();
    }
}

fn reload_scroll_viewport(tester: &FretTester) -> NodeId {
    let [scope] = Finder::Key("reload_scroll")
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    tester
        .snapshot()
        .nodes
        .into_iter()
        .find(|node| {
            node.key.as_deref() == Some("scroll_area_viewport")
                && std::iter::successors(node.parent, |&parent| tester.tree.parent(parent))
                    .any(|node| node == scope)
        })
        .expect("reload scroll viewport")
        .id
}

#[test]
fn named_and_namespaced_registry_imports_render_identically() {
    for (kind, size, theme) in [("app", APP_SIZE, "light"), ("studio", STUDIO_SIZE, "dark")] {
        let mut pack = RegistryFixture::read(kind);
        let prefix = format!("@fret_ui/{kind}/");
        let named = mount_gallery(
            revision(&mut pack, theme, size, &prefix, false),
            size,
            false,
        );
        let namespaced =
            mount_gallery(revision(&mut pack, theme, size, &prefix, true), size, false);
        assert_eq!(
            named.draw_list().fingerprint(),
            namespaced.draw_list().fingerprint(),
            "{kind}"
        );
    }
}

fn set_workspace_palette(tester: &mut FretTester, palette: &str) {
    let variant = match palette {
        "dark" => 0u64,
        "light" => 1u64,
        "high-contrast" => 2u64,
        _ => panic!("unknown Studio palette {palette}"),
    };
    let path = mounted_path(tester, "palette");
    assert!(
        tester
            .store
            .commit_local_value(path, variant.into())
            .is_some()
    );
    tester.pump_until_settled().unwrap();
}

#[test]
fn app_gallery_keeps_checked_styles_in_rtl() {
    let mut pack = RegistryFixture::read("app");
    let source = revision(&mut pack, "light", APP_SIZE, "@fret_ui/app/", false);
    let ltr = mount_gallery(source.clone(), APP_SIZE, false);
    let rtl = mount_gallery(source, APP_SIZE, true);

    let parts = |tester: &FretTester| {
        let radio = |group, label| {
            let [node] = Finder::Label(label)
                .and(Finder::Role(SemanticsRole::RadioButton))
                .within(Finder::Label(group).and(Finder::Role(SemanticsRole::RadioGroup)))
                .find(&tester.snapshot())
                .try_into()
                .unwrap();
            node
        };
        let [autosave] = Finder::Label("Auto-save")
            .and(Finder::Role(SemanticsRole::Switch))
            .find(&tester.snapshot())
            .try_into()
            .unwrap();
        let track = tester.tree.find_by_key(autosave, "switch_track").unwrap();
        let thumb = tester.tree.find_by_key(track, "switch_thumb").unwrap();
        let balanced = radio("Render quality", "Balanced");
        let draft = radio("Render quality", "Draft");
        let high = radio("Render quality", "High");
        let dot = tester
            .tree
            .find_by_key(balanced, "radio_dot")
            .expect("Balanced radio indicator");
        assert!(
            tester
                .tree
                .pseudo_state(balanced)
                .contains(PseudoState::CHECKED),
            "Balanced render quality must start checked"
        );
        assert_eq!(
            tester.tree.style(dot).unwrap().opacity,
            1.0,
            "Balanced radio dot must be visible"
        );
        for (other_label, other) in [("Draft", draft), ("High", high)] {
            assert!(
                !tester
                    .tree
                    .pseudo_state(other)
                    .contains(PseudoState::CHECKED),
                "{other_label} render quality must start unchecked"
            );
            let other_dot = tester.tree.find_by_key(other, "radio_dot").unwrap();
            assert_eq!(
                tester.tree.style(other_dot).unwrap().opacity,
                0.0,
                "{other_label} radio dot must be hidden"
            );
        }
        [
            ("Auto-save track", track),
            ("Auto-save thumb", thumb),
            ("Balanced marker", tester.tree.parent(dot).unwrap()),
            ("Balanced dot", dot),
            ("Workspace segment", radio("Gallery section", "Workspace")),
            ("Overview segment", radio("Preview view", "Overview")),
        ]
    };
    for ((name, ltr_id), (_, rtl_id)) in parts(&ltr).into_iter().zip(parts(&rtl)) {
        let left = ltr.tree.style(ltr_id).unwrap();
        let right = rtl.tree.style(rtl_id).unwrap();
        assert_eq!(right.background, left.background, "{name} background");
        assert_eq!(right.corners, left.corners, "{name} corners");
        assert_eq!(right.border_color, left.border_color, "{name} border");
        assert_eq!(right.decoration, left.decoration, "{name} decoration");
        let [x, y] = ltr.tree.transform(ltr_id).unwrap_or_default().translate;
        let expected = if name == "Auto-save thumb" {
            assert!(x > 0.0, "checked thumb must translate in LTR");
            [-x, y]
        } else {
            [x, y]
        };
        assert_eq!(
            rtl.tree.transform(rtl_id).unwrap_or_default().translate,
            expected,
            "{name} translation"
        );
    }
}

#[test]
fn studio_gallery_uses_the_requested_palette_inside_the_viewport() {
    let mut pack = RegistryFixture::read("studio");
    for theme in ["light", "dark", "high-contrast"] {
        let blueprint = studio_workspace(&mut pack, theme);
        let tester = mount_gallery(blueprint, STUDIO_SIZE, false);
        let background = |key| tester.tree.style(keyed(&tester, key)).unwrap().background;
        assert_eq!(
            background("studio_gallery"),
            background("viewport"),
            "{theme}"
        );
    }

    let blueprint = studio_workspace(&mut pack, "dark");
    let mut tester = mount_gallery(blueprint, STUDIO_SIZE, false);
    let row = outliner(&tester)
        .row_node_by_key(&CAMERA_KEY.into())
        .unwrap();
    let label = tester.tree.find_by_key(row, "label").unwrap();
    for theme in ["light", "dark", "high-contrast", "light"] {
        set_workspace_palette(&mut tester, theme);
        let paint = registry_palette("studio", theme);
        assert_eq!(
            outliner(&tester).row_node_by_key(&CAMERA_KEY.into()),
            Some(row)
        );
        assert_eq!(tester.tree.find_by_key(row, "label"), Some(label));
        assert_eq!(
            tester.tree.style(row).unwrap().background,
            paint("$surface.selected-secondary")
        );
        assert!(tester.tree.set_accessibility_focus(tester.root(), row));
        tester.pump(Duration::ZERO).unwrap();
        assert_eq!(
            tester.tree.style(row).unwrap().background,
            paint("$accent.subtle")
        );
        tester.tree.clear_focus_for_seat(fret_core::SeatId::PRIMARY);
        tester.pump(Duration::ZERO).unwrap();
        assert_eq!(tester.tree.node_foreground(label), paint("$text.primary"));
    }
}
