use std::{fmt::Write, time::Duration};

use fret_core::{NodeKind, layout::ViewportMetrics};
use fret_data::runtime::FretBundle;
use fret_render::{Icon, IconStyle, Rect, StrokeLineCap, StrokeLineJoin, StrokeScaleMode};
use fret_test::{FretTester, golden::CpuGoldenRenderer};
use zeno::{Fill, bounds, validate_svg};

const APP_FONT_SIZES: &[(&str, u16)] = &[
    ("2xs", 11),
    ("xs", 12),
    ("sm", 13),
    ("md", 14),
    ("lg", 16),
    ("xl", 18),
    ("2xl", 20),
    ("3xl", 24),
];
const STUDIO_FONT_SIZES: &[(&str, u16)] = &[("sm", 11), ("md", 12), ("lg", 16)];
const KEYCAPS: [&str; 10] = [
    "key_command",
    "key_option",
    "key_shift",
    "key_control",
    "key_enter",
    "key_backspace",
    "key_escape",
    "key_tab",
    "key_caps_lock",
    "key_space",
];

fn mount(source: String, size: [f32; 2]) -> FretTester {
    let blueprint = crate::package_fixtures::fixture(&source);
    FretTester::mount(blueprint, "Fixture", size.into(), fret_base::CONTROL_TAGS).unwrap()
}

#[test]
fn registered_svg_icons_keep_the_canonical_stroke_width() {
    let provider = fret_ui_assets::BuiltinAssetProvider::new();
    let package = provider
        .manifest()
        .packages()
        .iter()
        .find(|package| package.package_id() == "@fret_ui/icons")
        .unwrap();
    let icons: Vec<_> = package
        .assets()
        .iter()
        .filter(|asset| asset.uri().ends_with(".svg"))
        .collect();
    assert_eq!(icons.len(), 76);
    for asset in icons {
        let source = crate::package_fixtures::source(asset.uri());
        let icon = Icon::from_svg_bytes(source.as_bytes())
            .unwrap_or_else(|| panic!("invalid SVG {}", asset.uri()));
        for path in icon.paths() {
            assert_eq!(
                path.style(),
                IconStyle::Stroke { width: 1.5 },
                "{}",
                asset.uri()
            );
        }
    }
}

#[test]
fn icon_component_preserves_stroke_weight_at_one_and_two_density() {
    let mut ui = mount(
        r#"@fret(1)

import { Icon, Icons } from "@fret_ui/icons"

export component Fixture() {
    row(gap: 4dp) {
        Icon(glyph: $Icons.plus, key: "default")
        Icon(glyph: $Icons.plus, size: 24dp, key: "logical")
        Icon(glyph: $Icons.plus, size: 16px, key: "pixel")
        Icon(glyph: $Icons.plus, size: 1px, key: "pixel_minimum")
        Icon(glyph: $Icons.plus, size: 16px, stroke_width: 1px, key: "override")
    }
}
"#
        .into(),
        [240.0, 64.0],
    );
    for (dpi, density) in [
        (1.0, 1.0),
        (1.25, 1.0),
        (1.5, 1.0),
        (1.75, 1.0),
        (2.0, 1.0),
        (2.0, 2.0),
        (1.0, 1.0),
    ] {
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(ui.viewport(), dpi, dpi).with_hud_scale(density),
        );
        ui.pump(Duration::ZERO).unwrap();
        for (key, size, width) in [
            ("default", 16.0 * density, 1.5 * density),
            ("logical", 24.0 * density, 1.5 * density),
            ("pixel", 16.0, 1.5 * density),
            ("pixel_minimum", 1.0, 1.5 * density),
            ("override", 16.0, 1.0),
        ] {
            let node = ui.tree.find_by_key(ui.root(), key).unwrap();
            let layout = ui.tree.content_bounds(node).unwrap();
            assert_eq!([layout.width, layout.height], [size; 2], "{key}");
            let Some(NodeKind::Icon(icon)) = ui.tree.kind(node) else {
                panic!("{key} must mount as a vector icon");
            };
            let [path] = icon.paths() else {
                panic!("{key} must have one SVG path");
            };
            assert_eq!(
                path.style(),
                IconStyle::Stroke { width },
                "{key} at {density}x"
            );
            assert_eq!(
                path.stroke_scale_mode(),
                StrokeScaleMode::NonScaling,
                "{key} at {density}x"
            );
        }
    }
}

#[test]
fn official_font_tokens_scale_the_painted_component_text() {
    const VIEWPORT: [f32; 2] = [240.0, 768.0];

    for palette in ["light", "dark", "high_contrast"] {
        let mut source = format!(
            r#"@fret(1)

import {{ Button, AppTokens, {palette} }} from "@fret_ui/app/core"
import {{ InspectorSection, StatusBar, StudioTokens, studio_{palette} }} from "@fret_ui/studio"

export component Fixture() {{
    col(w: 100%) @theme(apply: [{palette}, studio_{palette}]) {{
        Button(label: "H")
        InspectorSection(label: "H", expanded: false)
"#
        );
        for (suffix, _) in APP_FONT_SIZES {
            writeln!(
                source,
                r#"        Button(label: "H", h: 54px) {{ override part caption {{ font_size: $AppTokens.font.size_{suffix} }} }}"#
            )
            .unwrap();
        }
        for (suffix, _) in STUDIO_FONT_SIZES {
            writeln!(
                source,
                r#"        StatusBar(label: "H", h: 40px) {{ override part label {{ font_size: $StudioTokens.font.size_{suffix} }} }}"#
            )
            .unwrap();
        }
        source.push_str("    }\n}\n");

        let mut ui = mount(source, VIEWPORT);
        // The first two labels exercise the components' own font.size-md styles.
        let baseline = [14, 12].into_iter().chain(
            APP_FONT_SIZES
                .iter()
                .chain(STUDIO_FONT_SIZES)
                .map(|&(_, px)| px),
        );
        for (root_font_size, scale) in [(16.0, 1), (32.0, 2)] {
            ui.set_viewport(ViewportMetrics::new(VIEWPORT).with_root_font_size(root_font_size));
            ui.pump(Duration::ZERO).unwrap();

            // Each caption contributes one shaped glyph at 1x raster scale.
            let glyphs = ui.draw_list().glyphs();
            assert!(glyphs.iter().all(|glyph| glyph.key.glyph_id != 0));
            let actual: Vec<_> = glyphs
                .iter()
                .map(|glyph| f32::from(glyph.key.size_px_q4) / 16.0)
                .collect();
            let expected: Vec<_> = baseline.clone().map(|px| f32::from(px * scale)).collect();
            assert_eq!(actual, expected, "{palette} at root size {root_font_size}");
        }
    }
}

#[test]
fn keycap_paths_fit_the_icon_viewbox_and_paint_at_16px() {
    let mut source = String::from(
        r#"@fret(1)

import { Icon, Icons } from "@fret_ui/icons"

export component Fixture() {
    row(bg: #000, gap: 4px, pad: 2px) {
"#,
    );
    for name in KEYCAPS {
        writeln!(
            source,
            r#"        Icon(glyph: $Icons.{name}, size: 16px, color: #fff, key: "{name}")"#
        )
        .unwrap();
    }
    source.push_str("    }\n}\n");

    let mut ui = mount(source, [200.0, 20.0]);
    ui.set_screen_overlay(true);
    ui.pump(Duration::ZERO).unwrap();
    let mounted = ui.mounted().unwrap();
    let bundle = FretBundle::from_fretb(
        mounted.module().unwrap().fretb_bytes().unwrap(),
        &Default::default(),
    )
    .unwrap();
    let icons = ui.draw_list().icons();
    assert_eq!(icons.len(), KEYCAPS.len());
    let capture = CpuGoldenRenderer::default().capture(&ui).unwrap();
    for (index, (name, icon)) in KEYCAPS.into_iter().zip(icons).enumerate() {
        let node = ui.tree.find_by_key(ui.root(), name).unwrap();
        let asset = mounted
            .active_prop(&ui.store, node, "icon")
            .and_then(|value| value.as_u64())
            .and_then(|id| bundle.asset(u32::try_from(id).unwrap()))
            .expect("registered keycap asset");
        let asset_path = format!("assets/icons/{name}.svg");
        assert_eq!(bundle.string(asset.path_id()), Some(asset_path.as_str()));
        let Some(NodeKind::Icon(mounted_icon)) = ui.tree.kind(node) else {
            panic!("{name} must mount as a vector icon");
        };
        assert_eq!(mounted_icon.paths(), icon.paths(), "{name}");
        assert_eq!(icon.view_box(), Icon::DEFAULT_VIEW_BOX, "{name}");
        let [path] = icon.paths() else {
            panic!("{name} must have one SVG path");
        };
        assert_eq!(path.style(), IconStyle::Stroke { width: 1.5 }, "{name}");
        assert_eq!(
            path.stroke_scale_mode(),
            StrokeScaleMode::NonScaling,
            "{name}"
        );
        assert_eq!(path.line_cap(), StrokeLineCap::Round, "{name}");
        assert_eq!(path.line_join(), StrokeLineJoin::Round, "{name}");
        validate_svg(path.data())
            .unwrap_or_else(|offset| panic!("{name} has invalid SVG at byte {offset}"));
        let geometry = bounds(path.data(), Fill::NonZero, None);
        assert!(
            geometry.width() > 0.0 && geometry.height() > 0.0,
            "{name} has empty geometry"
        );
        for coordinate in [
            geometry.min.x,
            geometry.min.y,
            geometry.max.x,
            geometry.max.y,
        ] {
            assert!((0.0..=24.0).contains(&coordinate), "{name} at {coordinate}");
        }

        let cell = Rect::new(index as f32 * 20.0, 0.0, 20.0, 20.0);
        let icon_box = Rect::new(cell.x + 2.0, 2.0, 16.0, 16.0);
        let ink = capture
            .image()
            .ink_bounds(cell, [0, 0, 0, 255], 0)
            .unwrap_or_else(|| panic!("{name} rasterized without ink"));
        assert_eq!(ink.intersection(icon_box), Some(ink), "{name} overflowed");
    }
}

#[test]
fn dcc_icons_and_named_brand_render_tinted_at_double_scale() {
    let glyphs = [
        ("select", [209, 222, 246]),
        ("move_tool", [105, 188, 255]),
        ("rotate_tool", [109, 224, 184]),
        ("scale_tool", [203, 161, 255]),
        ("point_light", [255, 211, 107]),
        ("prefab", [148, 170, 255]),
        ("brand", [255, 128, 112]),
    ];
    let mut source = String::from(
        r#"@fret(1)
import { Icon, Icons, NamedIcon } from "@fret_ui/icons"
export component Fixture() {
    row(w: 100%, h: 100%, pad: 8px, gap: 16px, bg: #171d29) {
"#,
    );
    for (name, [r, g, b]) in glyphs {
        let call = if name == "brand" {
            String::from(r#"NamedIcon(name: "brand/logo""#)
        } else {
            format!("Icon(glyph: $Icons.{name}")
        };
        writeln!(
            source,
            r#"        {call}, size: 16dp, color: #{r:02x}{g:02x}{b:02x}, key: "{name}")"#
        )
        .unwrap();
    }
    source.push_str("    }\n}\n");
    let mut ui = mount(source, [336., 48.]);
    ui.set_screen_overlay(true);
    ui.set_environment(
        fret_data::SurfaceEnvironment::new(ui.viewport(), 2., 2.).with_hud_scale(2.),
    );
    ui.store.publish_icon_svg("brand/logo", br#"<svg viewBox="0 0 24 24"><path d="M3 3H22L18 8H3Z"/><path d="M3 11H16L12 16H8V21H3Z"/></svg>"#).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let capture = CpuGoldenRenderer::default().capture(&ui).unwrap();
    assert_eq!(capture.image().size(), [672, 96]);
    if let Some(path) = std::env::var_os("FRET_CAPTURE_P42_ICONS_PNG") {
        capture
            .image()
            .save_png(std::path::Path::new(&path))
            .unwrap();
    }
    assert_eq!(ui.draw_list().icons().len(), glyphs.len());
    for (index, (name, tint)) in glyphs.into_iter().enumerate() {
        let node = ui.tree.find_by_key(ui.root(), name).unwrap();
        let bounds = ui.tree.content_bounds(node).unwrap();
        assert_eq!([bounds.width, bounds.height], [32.; 2], "{name}");
        let icon = &ui.draw_list().icons()[index];
        assert_eq!(icon.paths().len(), if name == "brand" { 2 } else { 1 });
        for path in icon.paths() {
            validate_svg(path.data())
                .unwrap_or_else(|offset| panic!("{name} invalid at byte {offset}"));
            assert_eq!(
                path.style(),
                if name == "brand" {
                    IconStyle::Fill
                } else {
                    IconStyle::Stroke { width: 3.0 }
                }
            );
            if name != "brand" {
                assert_eq!(path.stroke_scale_mode(), StrokeScaleMode::NonScaling);
            }
        }
        let x = index as u32 * 96;
        let mut tinted = 0;
        for y in 0..96 {
            for x in x..x + 96 {
                let [r, g, b, a] = capture.image().pixel(x, y).unwrap();
                if a == 255
                    && [r, g, b]
                        .into_iter()
                        .zip(tint)
                        .all(|(actual, expected)| actual.abs_diff(expected) <= 1)
                {
                    tinted += 1;
                }
            }
        }
        assert!(
            tinted > 64,
            "{name} painted only {tinted} fully tinted pixels"
        );
    }
}
