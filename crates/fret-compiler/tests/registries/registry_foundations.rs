use std::{collections::BTreeSet, fs, path::Path};

use fret_compiler::{
    CompileOptions, MANIFEST_FILENAME, MemoryPackageFs, PackageFs, blake3_128, format_source,
};
use fret_loader::{
    BundleRole, SafeBytes, SectionEntry, SectionKind, blake3_128_domain, verify_fretb_envelope,
};

use crate::registry_support::{compile_clean, repo_root, take_record};

const APP_PACKAGE: &str = "registries/fret-ui-app";
const ICONS_PACKAGE: &str = "registries/fret-ui-icons";
const ICON_DIR: &str = "assets/icons";
const ICON_COUNT: usize = 76;
const STUDIO_PACKAGE: &str = "registries/fret-ui-studio";
const INTER: &str = "fonts/InterVariable.ttf";
const APP_FONTS: [(&str, &str); 2] = [
    ("Inter Variable", INTER),
    ("JetBrains Mono", "fonts/JetBrainsMonoVariable.ttf"),
];
// The two packages register their own family. The asset pool deduplicates Inter by digest.
const FONT_COUNT: usize = APP_FONTS.len() + 1;
const APP_CUES: [&str; 1] = ["cues/click.wav"];

const REGISTRIES: &[(&str, &[&str])] = &[
    (
        APP_PACKAGE,
        &[
            "src/themes/accent.fret",
            "src/themes/comfortable.fret",
            "src/themes/dark.fret",
            "src/themes/high_contrast.fret",
            "src/themes/light.fret",
            "src/themes/pine_light.fret",
            "src/themes/radius.fret",
        ],
    ),
    (
        "registries/fret-ui-game",
        &[
            "src/themes/desktop.fret",
            "src/themes/handheld.fret",
            "src/themes/high_contrast.fret",
            "src/themes/tv.fret",
            "src/tokens.fret",
        ],
    ),
    (ICONS_PACKAGE, &["src/index.fret"]),
    (
        STUDIO_PACKAGE,
        &[
            "src/themes/app_bridge.fret",
            "src/themes/dark.fret",
            "src/themes/density.fret",
            "src/themes/high_contrast.fret",
            "src/themes/light.fret",
            "src/themes/slate_dark.fret",
        ],
    ),
];

const APP_MANIFEST: &str = r#"
[package]
name = "registry_foundations"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"@fret_ui/game" = { path = "../registries/fret-ui-game" }
"@fret_ui/icons" = { path = "../registries/fret-ui-icons" }
"@fret_ui/studio" = { path = "../registries/fret-ui-studio" }
"#;

const APP_SOURCE: &str = r#"@fret(1)
import {
    AppDensityTokens,
    AppTokens,
    app_regular,
    compact as app_compact,
    comfortable,
    dark,
    high_contrast,
    light,
    pine_light,
} from "@fret_ui/app/themes"

import { GameTokens } from "@fret_ui/game/tokens"

import { GameViewportTokens, desktop, handheld, hud_high_contrast, tv } from "@fret_ui/game/themes"

import { Icons, Icon } from "@fret_ui/icons"

import {
    StudioTokens,
    studio_app_dark,
    studio_app_slate_dark,
    studio_app_light,
    studio_app_high_contrast,
    studio_dark,
    StudioDensityTokens,
    compact,
    studio_comfortable,
    touch,
    studio_high_contrast,
    studio_light,
    slate_dark,
} from "@fret_ui/studio/themes"

export component RegistryFoundations(contrast: Bool = false) {
    col(bg: $AppTokens.surface.base, gap: $AppTokens.space.sm, text_style: $AppTokens.font.body)
        @theme(apply: [contrast ? high_contrast : dark, contrast ? app_compact : comfortable]) {
        icon($Icons.check, size: 16px)
        Icon(glyph: $Icons.warning, size: 20px, color: null, a11y_label: "Warning")
        row(h: clamp($AppDensityTokens.control.height, .fit, .unbounded), align_y: .center) {
            text("App", text_style: $AppTokens.font.code)
        }
        row(h: clamp($StudioDensityTokens.control.height, .fit, .unbounded), align_y: .center, bg: $StudioTokens.surface.panel)
            @theme(apply: [contrast ? studio_high_contrast : slate_dark, compact]) {
            text("Studio", text_style: $StudioTokens.font.body)
        }
        frame(bg: $GameTokens.panel) @theme(apply: [contrast ? hud_high_contrast : GameTokens, tv]) {
            text("Game", w: pct(100.0 - 200.0 * $GameViewportTokens.title_inset), text_style: $GameTokens.label)
        }
    }
}
"#;

fn disk_entries(path: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()))
        .map(|entry| entry.expect("directory entry"))
}

fn insert_file(package_fs: &mut MemoryPackageFs, root: &Path, path: String) {
    let bytes =
        fs::read(root.join(&path)).unwrap_or_else(|error| panic!("failed to read {path}: {error}"));
    package_fs.insert_bytes(path, bytes);
}

fn insert_src_fret_files(package_fs: &mut MemoryPackageFs, root: &Path, dir: &Path) {
    for entry in disk_entries(dir) {
        let path = entry.path();
        if entry.file_type().expect("file type").is_dir() {
            insert_src_fret_files(package_fs, root, &path);
        } else if path.extension().is_some_and(|ext| ext == "fret") {
            let rel = path
                .strip_prefix(root)
                .expect("relative registry path")
                .to_string_lossy()
                .replace('\\', "/");
            insert_file(package_fs, root, rel);
        }
    }
}

fn registry_fs() -> MemoryPackageFs {
    let root = repo_root();
    let mut package_fs = MemoryPackageFs::new();
    for &(package, files) in REGISTRIES {
        assert!(
            disk_entries(&root.join(package)).any(|entry| entry.file_name() == MANIFEST_FILENAME),
            "{package} must contain an exact lowercase {MANIFEST_FILENAME} directory entry"
        );
        insert_file(
            &mut package_fs,
            root,
            format!("{package}/{MANIFEST_FILENAME}"),
        );
        insert_src_fret_files(&mut package_fs, root, &root.join(package).join("src"));
        let locales_dir = root.join(package).join("locales");
        if locales_dir.is_dir() {
            for entry in disk_entries(&locales_dir) {
                if entry.path().extension().is_some_and(|ext| ext == "ftl") {
                    let name = entry
                        .file_name()
                        .into_string()
                        .expect("UTF-8 locale filename");
                    insert_file(&mut package_fs, root, format!("{package}/locales/{name}"));
                }
            }
        }
        for file in files {
            let full = format!("{package}/{file}");
            assert!(
                package_fs.read_utf8(&full).is_some(),
                "missing expected foundation module {full}"
            );
        }
    }
    insert_file(&mut package_fs, root, format!("{STUDIO_PACKAGE}/{INTER}"));
    for (_, path) in APP_FONTS {
        insert_file(&mut package_fs, root, format!("{APP_PACKAGE}/{path}"));
    }
    for path in APP_CUES {
        insert_file(&mut package_fs, root, format!("{APP_PACKAGE}/{path}"));
    }
    let icon_dir = format!("{ICONS_PACKAGE}/{ICON_DIR}");
    for entry in disk_entries(&root.join(&icon_dir)) {
        if entry.path().extension().is_some_and(|ext| ext == "svg") {
            let name = entry
                .file_name()
                .into_string()
                .expect("UTF-8 icon filename");
            insert_file(&mut package_fs, root, format!("{icon_dir}/{name}"));
        }
    }
    package_fs
}

#[test]
fn registry_libraries_compile_cleanly() {
    let package_fs = registry_fs();
    for &(package, _) in REGISTRIES {
        let output = compile_clean(&package_fs, package);
        assert!(output.fretb.is_none(), "{package} must be a library");
    }
}

#[test]
fn registry_components_can_import_themes_from_a_sibling_directory() {
    let mut package_fs = registry_fs();
    let manifest_path = format!("{APP_PACKAGE}/{MANIFEST_FILENAME}");
    let source = package_fs.read_utf8(&manifest_path).expect("App manifest");
    let mut manifest: toml::Table = source.parse().expect("App manifest TOML");
    manifest
        .get_mut("exports")
        .and_then(toml::Value::as_table_mut)
        .expect("App exports")
        .insert("./probe.fret".into(), "src/components/_probe.fret".into());
    package_fs.insert_text(manifest_path, toml::to_string(&manifest).unwrap());
    package_fs.insert_text(
        format!("{APP_PACKAGE}/src/components/_probe.fret"),
        r#"@fret(1)
import { AppTokens } from "../themes/light.fret"
import { dark } from "../themes/dark.fret"

export component ThemeProbe(label: String) {
    frame(bg: $AppTokens.surface.base) @theme(apply: dark) {
        text(label, text_style: $AppTokens.font.body)
    }
}
"#,
    );
    compile_clean(&package_fs, APP_PACKAGE);
}

#[test]
fn linked_registry_app_emits_resources_and_tokens() {
    let mut package_fs = registry_fs();
    package_fs.insert_text("registry_app/fret.toml", APP_MANIFEST);
    package_fs.insert_text("registry_app/src/main.fret", APP_SOURCE);
    let output = compile_clean(&package_fs, "registry_app");
    let snapshot = output.abi_snapshot.expect("App ABI snapshot");
    let bytes = output.fretb.expect("linked App .fretb");
    assert_eq!(
        snapshot
            .export_parts
            .get(&("Icon".to_owned(), "root".to_owned())),
        Some(&fret_loader::schema::CAP_PAINT)
    );
    let (header, sections) = verify_fretb_envelope(
        &bytes,
        Some(snapshot.host_schema_hash),
        &CompileOptions::default().mount_profile,
        blake3_128_domain,
        |_, _| false,
    )
    .expect("verified linked App envelope");
    assert_eq!(header.role, BundleRole::App);
    assert_eq!(header.presentation_hash, snapshot.presentation_hash);
    assert!(
        snapshot.exported_tokens.len() >= 500,
        "expected foundation token schemas in ABI snapshot, found {}",
        snapshot.exported_tokens.len()
    );
    for (token_path, expected_tag) in [
        ("GameTokens.hover_outline", 0),
        ("GameTokens.pressed_fill", 0),
        ("StudioTokens.high_contrast", 8),
        ("StudioTokens.border.field_edge", 0),
        ("StudioTokens.border.quiet_edge", 0),
        ("StudioTokens.action.idle", 0),
        ("Icons.check", 10),
        ("Icons.warning", 10),
        ("AppTokens.control.countdown_track", 0),
        ("AppTokens.surface.base", 0),
        ("AppTokens.surface.outline", 0),
        ("AppTokens.surface.track", 0),
        ("AppTokens.surface.placeholder", 0),
        ("AppTokens.slider.fill", 0),
        ("AppTokens.accent.selection_mark", 0),
        ("AppTokens.accent.solid_selected", 0),
        ("AppTokens.text.on_track", 0),
        ("AppTokens.border.input", 0),
        ("AppTokens.border.outline", 0),
        ("AppTokens.border.choice", 0),
        ("AppTokens.contrast.high", 8),
        ("AppTokens.motion.instant", 7),
        ("AppTokens.motion.fast", 7),
        ("AppTokens.motion.normal", 7),
        ("AppTokens.motion.slow", 7),
        ("AppTokens.shadow.md", 1),
        ("AppTokens.shadow.lg", 1),
        ("AppTokens.shadow.control_key", 0),
        ("AppTokens.shadow.control_ambient", 0),
        ("AppTokens.shadow.popup_key", 0),
        ("AppTokens.shadow.popup_ambient", 0),
        ("AppTokens.shadow.modal_key", 0),
        ("AppTokens.shadow.modal_ambient", 0),
        ("AppTokens.shadow.rim_top", 0),
        ("AppTokens.shadow.rim_solid", 0),
        ("AppTokens.font.body", 12),
        ("AppTokens.radius.full", 1),
        ("AppTokens.radius.pill", 1),
        ("AppDensityTokens.control.height", 1),
        ("StudioTokens.surface.panel", 0),
        ("StudioTokens.font.xs", 1),
        ("StudioTokens.font.body", 12),
        ("StudioTokens.focus.width", 1),
        ("StudioTokens.focus.invalid_color", 0),
        ("StudioTokens.border.divider_width", 1),
        ("StudioTokens.control.minimum_hit_extent", 1),
        ("StudioTokens.scrollbar.min_thumb_length", 1),
        ("StudioTokens.scrollbar.thumb_dragging", 0),
        ("StudioTokens.elevation.popover", 9),
        ("StudioTokens.motion.tooltip_delay", 7),
        ("StudioTokens.scrub.range", 0),
        ("StudioTokens.border.choice_focus_width", 1),
        ("StudioTokens.control.disabled_opacity", 4),
        ("StudioDensityTokens.control.height", 1),
        ("GameTokens.panel", 0),
        ("GameTokens.motion.instant", 7),
        ("GameTokens.motion.fast", 7),
        ("GameTokens.motion.normal", 7),
        ("GameTokens.font_size.radial_compact", 1),
        ("GameTokens.font_size.radial_hint", 1),
        ("GameTokens.font_size.radial_value", 1),
        ("GameTokens.font_size.radial_label", 1),
        ("GameTokens.font_size.caption", 1),
        ("GameTokens.font_size.body", 1),
        ("GameTokens.font_size.subtitle", 1),
        ("GameTokens.font_size.marker", 1),
        ("GameTokens.font_size.compass", 1),
        ("GameTokens.font_size.threat", 1),
        ("GameViewportTokens.title_inset", 4),
    ] {
        let abi = snapshot
            .exported_tokens
            .get(token_path)
            .unwrap_or_else(|| panic!("missing exported token {token_path} in ABI snapshot"));
        assert_eq!(
            abi.slot_type_tag, expected_tag,
            "unexpected ABI slot tag for {token_path}"
        );
    }

    let section = |kind| {
        let entry: &SectionEntry = sections
            .iter()
            .flatten()
            .find(|entry| entry.kind == kind)
            .unwrap_or_else(|| panic!("missing {kind:?} section"));
        (
            SafeBytes::new(entry.slice(&bytes).expect("section bytes")),
            entry.elem_count,
        )
    };
    let strings = decode_strings(section(SectionKind::StringAndSymPool).0);
    let (resources, asset_count) = section(SectionKind::AssetAndFontTable);
    let icon_ids = verify_resources(&package_fs, &strings, resources, asset_count);
    let (tokens, slot_count) = section(SectionKind::RawTokenTables);
    verify_tokens(
        &strings,
        tokens,
        slot_count,
        &icon_ids,
        snapshot.exported_tokens.len(),
    );
}

fn decode_strings(bytes: SafeBytes<'_>) -> Vec<&str> {
    let count = bytes.u32_le(0).unwrap() as usize;
    let pool_offset = 32 + count * 8;
    (0..count)
        .map(|index| {
            let entry = 32 + index * 8;
            let offset = bytes.u32_le(entry).unwrap() as usize;
            let length = bytes.u32_le(entry + 4).unwrap() as usize;
            let text = bytes.slice(pool_offset + offset, length).unwrap();
            std::str::from_utf8(text).expect("UTF-8 string pool entry")
        })
        .collect()
}

fn verify_resources(
    package_fs: &MemoryPackageFs,
    strings: &[&str],
    raw: SafeBytes<'_>,
    asset_count: u32,
) -> BTreeSet<u32> {
    assert_eq!(raw.u32_le(0), Some(asset_count));
    assert_eq!(
        asset_count as usize,
        ICON_COUNT + APP_FONTS.len() + APP_CUES.len()
    );
    assert_eq!(raw.u32_le(4), Some(FONT_COUNT as u32));
    let mut icon_ids = BTreeSet::new();
    let mut paths = Vec::new();
    let mut offset = 16;
    for id in 0..asset_count {
        let path = strings[raw.u32_le(offset + 16).unwrap() as usize];
        assert!(!paths.contains(&path), "duplicate asset path {path}");
        paths.push(path);
        let package = if path.starts_with("assets/icons/") && path.ends_with(".svg") {
            assert_eq!(raw.u8_at(offset + 28), Some(1), "icon {path}");
            icon_ids.insert(id);
            ICONS_PACKAGE
        } else if APP_CUES.contains(&path) {
            assert_eq!(raw.u8_at(offset + 28), Some(3), "cue {path}");
            APP_PACKAGE
        } else {
            assert!(
                APP_FONTS.iter().any(|(_, file)| *file == path),
                "unexpected asset {path}"
            );
            assert_eq!(raw.u8_at(offset + 28), Some(4), "font {path}");
            APP_PACKAGE
        };
        let file = format!("{package}/{path}");
        let source = package_fs
            .read_bytes(&file)
            .unwrap_or_else(|| panic!("missing {file}"));
        assert_eq!(raw.bytes16(offset), Some(blake3_128(&source)), "{file}");
        assert_eq!(raw.u32_le(offset + 20), Some(source.len() as u32), "{file}");
        offset += 32;
    }
    assert_eq!(icon_ids.len(), ICON_COUNT);

    offset += FONT_COUNT * 16;
    for (family, file) in APP_FONTS.into_iter().chain([("Inter Variable", INTER)]) {
        assert_eq!(strings[raw.u32_le(offset).unwrap() as usize], family);
        assert_eq!(raw.u32_le(offset + 4), Some(1), "{family} font asset count");
        assert_eq!(paths[raw.u32_le(offset + 12).unwrap() as usize], file);
        let fallback_count = raw.u32_le(offset + 8).unwrap() as usize;
        assert!(fallback_count > 0, "missing {family} fallbacks");
        offset += 16 + fallback_count * 4;
    }
    assert_eq!(offset, raw.as_bytes().len());
    icon_ids
}

fn verify_tokens(
    strings: &[&str],
    raw: SafeBytes<'_>,
    slot_count: u32,
    icon_ids: &BTreeSet<u32>,
    exported_token_count: usize,
) {
    let schemas = raw.u32_le(0).expect("token schema count");
    assert_eq!(schemas, 10);
    let expected_themes = BTreeSet::from([
        "accent_amber",
        "accent_blue",
        "accent_pine",
        "accent_rose",
        "accent_zinc",
        "app_compact",
        "app_regular",
        "compact",
        "comfortable",
        "dark",
        "desktop",
        "handheld",
        "high_contrast",
        "hud_high_contrast",
        "light",
        "pine_light",
        "radius_default",
        "radius_sharp",
        "radius_soft",
        "slate_dark",
        "studio_app_dark",
        "studio_app_slate_dark",
        "studio_app_light",
        "studio_app_high_contrast",
        "studio_comfortable",
        "studio_standard",
        "studio_dark",
        "studio_high_contrast",
        "studio_light",
        "touch",
        "tv",
    ]);
    let themes = raw.u32_le(4).expect("theme count");
    assert_eq!(themes as usize, expected_themes.len());
    let mut remaining = &raw.as_bytes()[16..];
    let mut emitted_themes = BTreeSet::new();
    let mut schema_ids = BTreeSet::new();
    let mut icon_slots = BTreeSet::new();
    let mut physical_slots = 0;
    let mut base_slots = 0;
    let mut bound_text_styles = 0;
    let mut inherited_text_styles = 0;
    for index in 0..schemas + themes {
        let base_table = index < schemas;
        let fields = if base_table {
            let header = take_record(&mut remaining, 8);
            let schema = header.u16_le(0).unwrap();
            assert!(schema >= 2 && schema_ids.insert(schema));
            header.u32_le(4).unwrap()
        } else {
            let header = take_record(&mut remaining, 12);
            let name = strings[header.u32_le(0).unwrap() as usize];
            assert!(emitted_themes.insert(name), "duplicate theme {name}");
            assert!(
                schema_ids.contains(&header.u16_le(4).unwrap()),
                "{name} schema"
            );
            // Flag bit 0 = exported, bit 1 = @high_contrast.
            let expected_flags = if name.ends_with("high_contrast") {
                0b11
            } else {
                0b01
            };
            assert_eq!(header.u8_at(7), Some(expected_flags), "{name} theme flags");
            let fields = header.u32_le(8).unwrap();
            assert_eq!(
                fields == 0,
                matches!(
                    name,
                    "desktop" | "light" | "studio_dark" | "studio_standard"
                ),
                "{name} overrides"
            );
            if matches!(name, "app_compact" | "app_regular" | "comfortable") {
                assert_eq!(
                    fields, 14,
                    "{name} must emit 11 density overrides and 3 derived row heights"
                );
            }
            fields
        };
        for _ in 0..fields {
            let field = take_record(&mut remaining, 4);
            let tag = field.u8_at(2).unwrap();
            let width = if tag == 12 { 4 } else { 1 };
            let value = take_record(&mut remaining, width * 16);
            physical_slots += width;
            if base_table {
                base_slots += width;
                if tag == 10 {
                    assert!(icon_slots.insert(value.u32_le(0).unwrap()));
                } else if tag == 12 {
                    if value.u32_le(0).unwrap() & 1 == 0 {
                        inherited_text_styles += 1;
                    } else {
                        assert!((value.u32_le(4).unwrap() as usize) < FONT_COUNT);
                        bound_text_styles += 1;
                    }
                }
            }
        }
    }
    assert_eq!(emitted_themes, expected_themes);
    assert_eq!(&icon_slots, icon_ids);
    assert_eq!((bound_text_styles, inherited_text_styles), (2, 3));
    assert_eq!(
        base_slots,
        exported_token_count + 3 * (bound_text_styles + inherited_text_styles),
        "each TextStyle occupies 4 physical slots (+3 over scalar tokens)"
    );
    assert_eq!(physical_slots, slot_count as usize);
    assert!(remaining.is_empty());
}

#[test]
fn registry_sources_use_canonical_formatting() {
    let package_fs = registry_fs();
    for &(package, files) in REGISTRIES {
        for file in files {
            let path = format!("{package}/{file}");
            let source = package_fs
                .read_utf8(&path)
                .expect("UTF-8 registry module")
                .replace("\r\n", "\n");
            let formatted = format_source(&source)
                .unwrap_or_else(|error| panic!("failed to format {path}: {error}"));
            assert_eq!(formatted, source, "{path}");
        }
    }
}
