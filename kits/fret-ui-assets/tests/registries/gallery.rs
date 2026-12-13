use std::{sync::Arc, time::Duration};

use fret_core::{
    layout::Direction,
    text::{Blob, GenericFamily},
};
use fret_data::{DataStore, PathPrivacy, UiBlueprint, UiValue, patch::MountOptions};
use fret_test::{FretTester, check_a11y_invariants};

use crate::{
    craft_harness::{APP_FONTS, record, register_fonts, set_fixture_locale},
    fixtures::{RegistryFixture, set_list, tags, text},
    outliner::attach_outliner,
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

pub(super) fn revision(
    pack: &mut RegistryFixture,
    theme: &str,
    size: [u32; 2],
    prefix: &str,
    aliased: bool,
) -> UiBlueprint {
    revision_with_content(pack, theme, size, prefix, aliased, "")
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

cpu_only! { include!("gallery_cases.rs"); }
