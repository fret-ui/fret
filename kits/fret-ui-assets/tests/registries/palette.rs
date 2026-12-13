use std::{collections::BTreeMap, time::Duration};

use fret_core::{InputEvent, KeyCode, KeyStroke, NodeId, semantics::SemanticsRole};
use fret_data::{DataStore, UiValue};
use fret_render::Color;
use fret_syntax::ast::{self, AstNode};
#[cfg(feature = "registry-goldens")]
use fret_test::golden::{GoldenRenderer, GoldenTolerance};
use fret_test::{Finder, FretTester, check_a11y_invariants};

#[cfg(feature = "registry-goldens")]
use crate::goldens::path;
use crate::{
    catalog::schema_fields,
    craft_harness::{
        color_contrast, composite_over, contrast_over, luminance, mount_tracked,
        publish_environment, surface_environment,
    },
    fixtures::{
        RegistryFixture, assert_trigger, controller_part, keyed, mount_registry_fixture,
        mounted_path, tags,
    },
    gallery::{gallery_data, mount_gallery, register_mono},
    outliner::attach_outliner,
    package_fixtures, visual_qa,
};

const DUAL_SIZE: [u32; 2] = [888, 648];

fn dual_registry() -> (FretTester, fret_data::PathId, NodeId) {
    let source = package_fixtures::fixture(
        r#"@fret(1)
import { Dialog, Input, NumberField, dark, light } from "@fret_ui/app"
import { StudioTokens, studio_dark, studio_light } from "@fret_ui/studio"
import { Gallery } from "@fret_ui/stories/studio/workspace.fret"

extern readonly dark_scheme: Bool

action open_settings() = "preview.settings.open"
action close_settings() = "preview.settings.close"
action save_settings() = "preview.settings.save"

export component Story() {
    state settings_open: Bool = false
    state project_name: String = "Atlas"
    state sample_count: Number? = 8.0
    col(w: 888px, h: 648px, bg: $StudioTokens.surface.base, pad: $StudioTokens.space.xl,
        gap: $StudioTokens.space.md) @theme(apply: [dark_scheme ? dark : light,
                                                  dark_scheme ? studio_dark : studio_light]) {
        Dialog(open <=> settings_open, title: "Project settings", trigger_label: "Project settings",
            request_open: true, request_dismiss: true, show_cancel: true, show_confirm: true) {
            on open => emit open_settings()
            on close => emit close_settings()
            on dismiss => emit close_settings()
            on confirm => emit save_settings()
            fill body {
                Input(label: "Project name", description: "Used for the project and export folder.",
                    value <=> project_name)
                NumberField(label: "Samples", value: sample_count, min: 1, max: 64)
            }
        }
        Gallery()
    }
}
"#,
    );
    let mut store = gallery_data();
    let scheme = store.path("dark_scheme");
    assert!(store.set(scheme, true.into()));
    let mut tester = mount_tracked(
        source,
        "Story",
        (DUAL_SIZE[0] as f32, DUAL_SIZE[1] as f32),
        &tags(),
        store,
    );
    attach_outliner(&mut tester);
    register_mono(&mut tester);
    tester.pump(Duration::ZERO).unwrap();
    let trigger = keyed(&tester, "dialog_trigger");
    tester.click(&Finder::Key("dialog_trigger"), true).unwrap();
    let output = tester.take_output();
    assert_trigger(&tester, &output.actions, trigger, "preview.settings.open");
    let open = mounted_path(&tester, "settings_open");
    assert!(tester.store.set(open, UiValue::Bool(true)));
    tester.pump(Duration::ZERO).unwrap();
    let dialog = keyed(&tester, "dialog_panel");
    assert_eq!(tester.tree.layer_surface(dialog), Some(tester.root()));
    assert_eq!(
        tester.tree.semantic_node(dialog).unwrap().role,
        SemanticsRole::Dialog
    );
    (tester, scheme, dialog)
}

#[test]
fn dark_and_light_switch_in_one_window_without_density_or_focus_bleed() {
    let (mut tester, scheme, dialog) = dual_registry();
    let studio = keyed(&tester, "studio_gallery");
    let [project] = Finder::Key("input")
        .within(Finder::Key("dialog_panel"))
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    let [exposure] = Finder::Label("Exposure")
        .and(Finder::Role(SemanticsRole::SpinButton))
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    let studio_row =
        std::iter::successors(tester.tree.parent(exposure), |&id| tester.tree.parent(id))
            .find(|&id| tester.mounted().unwrap().part(id) == Some("property"))
            .unwrap();
    let studio_row_height = tester.tree.bounds(studio_row).unwrap().height;
    assert!(
        studio_row_height > 24.0,
        "the status line needs room below the editor"
    );
    let frame = tester.tree.parent(project).unwrap();
    for (dark, app_rgb, studio_rgb) in [
        (true, [34, 34, 34], [27, 27, 27]),
        (false, [255, 255, 255], [223, 223, 227]),
        (true, [34, 34, 34], [27, 27, 27]),
    ] {
        let _ = tester.store.set(scheme, dark.into());
        tester.tree.set_focus(Some(project));
        tester.pump(Duration::ZERO).unwrap();
        let color = |[red, green, blue]: [u8; 3]| Color::from_srgb8(red, green, blue, 255);
        assert_eq!(
            tester.tree.style(dialog).unwrap().background,
            color(app_rgb)
        );
        assert_eq!(
            tester.tree.style(studio).unwrap().background,
            color(studio_rgb)
        );
        assert_eq!(tester.tree.bounds(frame).unwrap().height, 32.0);
        assert_eq!(
            tester.tree.bounds(studio_row).unwrap().height,
            studio_row_height
        );
        assert_eq!(tester.tree.focused(), Some(project));
        check_a11y_invariants(&tester.snapshot()).unwrap();
    }
    tester
        .click(
            &Finder::Key("input").within(Finder::Key("dialog_panel")),
            true,
        )
        .unwrap();
    assert!(tester.tree.is_text_editing(project));
    let stroke = KeyStroke::logical(KeyCode::Escape, Default::default());
    assert!(
        tester
            .dispatch(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false
            })
            .consumed
    );
    let [attempt] = tester.tree.drain_dismiss_attempts().collect::<Vec<_>>()[..] else {
        panic!("expected one Escape dismissal request");
    };
    assert_eq!(attempt.root, dialog);
    assert!(
        tester
            .with_mount(|tree, store, base, _| base.dismiss_attempt(tree, store, attempt))
            .unwrap()
    );
    let output = tester.take_output();
    assert_trigger(&tester, &output.actions, dialog, "preview.settings.close");
    assert!(tester.tree.layers().contains(dialog));
    assert!(tester.tree.is_text_editing(project));
    assert_eq!(tester.tree.focused(), Some(project));
    assert!(tester.dispatch(InputEvent::KeyUp { stroke }).consumed);
    let open = mounted_path(&tester, "settings_open");
    assert!(tester.store.set(open, false.into()));
    tester.pump(Duration::ZERO).unwrap();
    tester.pump(Duration::from_millis(200)).unwrap();
    assert!(!tester.tree.is_text_editing(project));
    assert!(!tester.tree.layers().contains(dialog));
    assert_eq!(
        tester.tree.focused(),
        Some(keyed(&tester, "dialog_trigger"))
    );
    assert_eq!(tester.store.get(open), Some(&UiValue::Bool(false)));
}

#[cfg(feature = "registry-goldens")]
pub(super) fn dual_registry_goldens_keep_both_palettes_in_the_same_surface() {
    let (mut tester, scheme, _) = dual_registry();
    let mut renderer = GoldenRenderer::new().unwrap();
    for (color_scheme, dark) in [("dark", true), ("light", false)] {
        let _ = tester.store.set(scheme, dark.into());
        tester.pump_until_settled().unwrap();
        assert!(
            tester
                .draw_list()
                .glyphs()
                .iter()
                .all(|glyph| glyph.key.glyph_id != 0)
        );
        let capture = renderer.capture(&tester, DUAL_SIZE).unwrap();
        capture
            .assert_golden(
                &path(&format!(
                    "../fret-test/tests/goldens/dual-{color_scheme}.png"
                )),
                GoldenTolerance {
                    // Allows ±3 UNORM8 LSB variance between Apple Metal and Vulkan linear-to-sRGB ROP rounding.
                    max_channel_delta: 3,
                    max_differing_pixels: 32,
                },
            )
            .unwrap();
    }
}

pub(super) fn registry_palette(registry: &'static str, theme: &str) -> impl Fn(&str) -> Color {
    use std::fmt::Write;

    let (schema, base, theme_name) = match (registry, theme) {
        ("app", "light") => ("AppTokens", "light", "light"),
        ("app", "dark") => ("AppTokens", "light", "dark"),
        ("app", "high-contrast") => ("AppTokens", "light", "high_contrast"),
        ("studio", "light") => ("StudioTokens", "dark", "studio_light"),
        ("studio", "dark") => ("StudioTokens", "dark", "studio_dark"),
        ("studio", "high-contrast") => ("StudioTokens", "dark", "studio_high_contrast"),
        _ => panic!("unknown palette {registry}/{theme}"),
    };
    let source = package_fixtures::source(&format!("@fret_ui/{registry}/src/themes/{base}.fret"));
    let module = ast::Module::cast(fret_syntax::parse(source).root()).unwrap();
    let colors: Vec<_> = schema_fields(&module.tokens().next().unwrap())
        .into_iter()
        .filter_map(|(name, field)| {
            (field.type_expr().unwrap().syntax().text() == "Color").then_some(name)
        })
        .collect();
    let mut probes = String::new();
    for name in &colors {
        writeln!(
            probes,
            "frame(key: \"{name}\", w: 1px, h: 1px, bg: ${schema}.{name}) {{}}"
        )
        .unwrap();
    }
    let theme_file = theme.replace('-', "_");
    let imports = if base == theme_file {
        format!(
            "import {{ {schema}, {theme_name} }} from \"@fret_ui/{registry}/themes/{base}.fret\""
        )
    } else {
        format!(
            "import {{ {schema} }} from \"@fret_ui/{registry}/themes/{base}.fret\"\n\
             import {{ {theme_name} }} from \"@fret_ui/{registry}/themes/{theme_file}.fret\""
        )
    };
    let tester = mount_registry_fixture(
        registry,
        "Fixture",
        format!(
            r#"@fret(1)
{imports}
export component Fixture() {{
    stack @theme(apply: {theme_name}) {{
        {probes}
    }}
}}
"#,
        ),
        (16.0, 16.0),
        DataStore::new(),
    );
    let colors: BTreeMap<_, _> = colors
        .into_iter()
        .map(|name| {
            let paint = tester.tree.style(keyed(&tester, &name)).unwrap().background;
            (name, paint)
        })
        .collect();
    move |name: &str| colors[name.trim_start_matches('$').replace('-', "_").as_str()]
}

#[test]
fn registry_palettes_separate_resting_borders_from_contrast_affordances() {
    for registry in ["app", "studio"] {
        for theme in ["light", "dark", "high-contrast"] {
            let paint = registry_palette(registry, theme);
            let check = |name: &str, ground, surface: &str, minimum| {
                let ratio = contrast_over(paint(name), ground);
                assert!(
                    ratio >= minimum,
                    "{registry}/{theme}: {name} over {surface} is {ratio:.2}:1, expected {minimum}:1"
                );
            };
            let input = paint("$surface.input");
            let raised = paint("$surface.raised");
            let high_contrast = theme == "high-contrast";
            match theme {
                "light" => assert!(
                    luminance(paint("$surface.base")) < luminance(raised),
                    "{registry}: light panel must stand above the canvas"
                ),
                "dark" => assert!(
                    luminance(input) < luminance(raised),
                    "{registry}: dark inputs must be recessed"
                ),
                _ => {}
            }
            check(
                "$border.default",
                input,
                "$surface.input",
                if high_contrast {
                    3.0
                } else if registry == "app" {
                    1.15
                } else {
                    1.35
                },
            );
            if registry == "app" && !high_contrast {
                for surface in [
                    "$surface.base",
                    "$surface.raised",
                    "$surface.input",
                    "$surface.overlay",
                ] {
                    for border in ["$border.default", "$border.subtle"] {
                        let ratio = contrast_over(paint(border), paint(surface));
                        assert!(
                            ratio > 1.15 && ratio < 1.75,
                            "{theme}: {border} over {surface}: {ratio:.2}"
                        );
                    }
                }
                if theme == "dark" {
                    let limit = luminance(Color::from_srgb8(47, 47, 47, 255));
                    let lip = composite_over(paint("$rim.highlight"), paint("$surface.overlay"));
                    assert!(luminance(lip) <= limit);
                }
            }
            for surface in ["$surface.input", "$surface.raised", "$surface.overlay"] {
                let ground = paint(surface);
                for affordance in ["$border.strong", "$border.focus"] {
                    check(affordance, ground, surface, 3.0);
                }
                if high_contrast {
                    check("$border.default", ground, surface, 3.0);
                }
                for ink in ["$text.primary", "$text.secondary", "$text.muted"] {
                    check(ink, ground, surface, if high_contrast { 7.0 } else { 4.5 });
                }
                if registry == "app" && high_contrast {
                    check("$text.disabled", ground, surface, 7.0);
                }
            }
            for surface in [
                "$surface.base",
                "$surface.raised",
                "$surface.elevated",
                "$surface.overlay",
                "$accent.subtle",
            ] {
                let ground = paint(surface);
                for ink in ["$text.primary", "$text.secondary"] {
                    check(ink, ground, surface, if high_contrast { 7.0 } else { 4.5 });
                }
            }
            for surface in [
                "$surface.base",
                "$surface.raised",
                "$surface.elevated",
                "$surface.overlay",
                "$surface.input",
            ] {
                let ground = paint(surface);
                for (ink, tint) in [
                    ("$status.info", "$status.info-tint"),
                    ("$status.success", "$status.success-tint"),
                    ("$status.warning", "$status.warning-tint"),
                    ("$status.danger", "$status.danger-tint"),
                ] {
                    let tinted = composite_over(paint(tint), ground);
                    let background = format!("{tint} on {surface}");
                    check(ink, tinted, &background, 4.5);
                    if registry == "app" {
                        for content in ["$text.primary", "$text.secondary"] {
                            check(content, tinted, &background, 4.5);
                        }
                    }
                }
            }
            check(
                "$text.disabled",
                paint("$surface.elevated"),
                "$surface.elevated",
                if registry == "studio" {
                    if high_contrast { 5.0 } else { 2.3 }
                } else {
                    3.0
                },
            );
            if registry == "app" {
                for status in ["info", "success", "warning", "danger"] {
                    let solid = format!("$status.{status}-solid");
                    let on_solid = format!("$status.{status}-on-solid");
                    check(
                        &on_solid,
                        paint(&solid),
                        &solid,
                        if high_contrast { 7.0 } else { 4.5 },
                    );
                }
                for selection in [
                    "$accent.selection",
                    "$accent.selection-hover",
                    "$accent.selection-active",
                ] {
                    check(
                        "$text.on-selection",
                        paint(selection),
                        selection,
                        if high_contrast { 7.0 } else { 4.5 },
                    );
                }
                check(
                    "$accent.selection",
                    paint("$surface.raised"),
                    "$surface.raised",
                    3.0,
                );
                check(
                    "$text.primary",
                    paint("$accent.selection-subtle"),
                    "$accent.selection-subtle",
                    if high_contrast { 7.0 } else { 4.5 },
                );
            }
            if registry == "studio" {
                check(
                    "$text.primary",
                    paint("$surface.selected-secondary"),
                    "$surface.selected-secondary",
                    if high_contrast { 7.0 } else { 4.5 },
                );
                let input = paint("$surface.input");
                for axis in ["x", "y", "z", "w"] {
                    let token = format!("$axis.{axis}.fill");
                    let blended = composite_over(paint(&token), input);
                    check(
                        "$text.primary",
                        blended,
                        &format!("{token} on $surface.input"),
                        if high_contrast { 7.0 } else { 4.5 },
                    );
                }
            }
            for accent in ["$accent.primary", "$accent.hover", "$accent.active"] {
                check(
                    "$text.on-accent",
                    paint(accent),
                    accent,
                    if high_contrast { 7.0 } else { 4.5 },
                );
            }
        }
    }
}

#[test]
fn studio_high_contrast_keeps_number_text_legible_over_full_fills() {
    let mut store = DataStore::new();
    let value = store.path("value");
    assert!(store.set(value, 100.0.into()));
    let mut tester = mount_registry_fixture(
        "studio",
        "Fixture",
        r#"@fret(1)

import { studio_high_contrast } from "@fret_ui/studio/themes/high_contrast.fret"

import { ScrubNumber } from "@fret_ui/studio/components/scrub_number.fret"

import { PropertyRow } from "@fret_ui/studio/components/property_row.fret"

extern value: Number?

export component Fixture() {
    col(w: 100%, gap: 8px) @theme(apply: studio_high_contrast) {
        ScrubNumber(key: "scrub", label: "", value <=> value, min: 0, max: 100)
        PropertyRow(label: "Exposure") {
            fill control(field_label, field_reason, field_disabled, field_readonly) {
                ScrubNumber(key: "inspector_scrub", accessible_name: field_label, value <=> value, min: 0, max: 100)
            }
        }
    }
}
"#
        .to_owned(),
        (220.0, 100.0),
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let bounds = |node| tester.tree.visual_bounds(node).unwrap();
    let paint = registry_palette("studio", "high-contrast");
    for (key, label) in [("scrub", "ScrubNumber"), ("inspector_scrub", "Inspector")] {
        let scrub = keyed(&tester, key);
        let input = controller_part(&tester, scrub, "input");
        let fill = controller_part(&tester, scrub, "fill");
        let frame = tester.tree.parent(input).unwrap();
        let fill_bounds = bounds(fill);
        let input_bounds = bounds(input);
        assert!(
            fill_bounds.width >= input_bounds.width,
            "{label} is not fully filled"
        );
        let background = visual_qa::quad(&tester, bounds(frame)).0;
        let painted_fill = visual_qa::quad(&tester, fill_bounds).0;
        let (ink, _) = visual_qa::text_glyphs(&tester)
            .find(|(_, glyph)| input_bounds.contains(glyph.x, glyph.y))
            .expect("visible number");
        assert_eq!(ink, Color::WHITE);
        assert_eq!(painted_fill, paint("$scrub.fill"));
        let painted_background = composite_over(painted_fill, background);
        let contrast = contrast_over(ink, painted_background);
        assert!(contrast >= 7.0, "{label}: {contrast:.2}:1 at full fill");
    }
}

#[test]
fn app_high_contrast_separates_slider_fill_track_and_card() {
    let mut store = DataStore::new();
    let value = store.path("value");
    assert!(store.set(value, 50.0.into()));
    let mut tester = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)

import { high_contrast } from "@fret_ui/app/themes/high_contrast.fret"

import { Card } from "@fret_ui/app/components/card.fret"

import { Slider } from "@fret_ui/app/components/slider.fret"

extern value: Number

export component Fixture() {
    Card(w: 240px) @theme(apply: high_contrast) {
        fill { Slider(value <=> value) }
    }
}
"#
        .to_owned(),
        (240.0, 100.0),
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let bounds = |node| tester.tree.visual_bounds(node).unwrap();
    let slider_track = package_fixtures::part(&tester, "track");
    let track = bounds(
        tester
            .tree
            .find_by_key(slider_track, "slider_track")
            .unwrap(),
    );
    let fill = bounds(package_fixtures::part(&tester, "fill"));
    assert!(fill.width > 0.0 && fill.width < track.width);
    let card = visual_qa::quad(&tester, bounds(package_fixtures::part(&tester, "root"))).0;
    let painted_track = visual_qa::quad(&tester, track).0;
    let (painted_fill, _, fill_paint) = visual_qa::quad(&tester, fill);
    assert_eq!(painted_fill, Color::WHITE);
    let track_contrast = contrast_over(painted_track, card);
    assert!(
        track_contrast >= 7.0,
        "track over card: {track_contrast:.2}:1"
    );
    let decoration = tester
        .draw_list()
        .decoration(fill_paint.unwrap().decoration.unwrap())
        .unwrap();
    let [edge] = decoration.shadows else {
        panic!("expected one stroke separating the filled and unfilled track");
    };
    assert!(edge.inset && edge.spread == 1.0 && edge.blur == 0.0);
    for background in [painted_fill, composite_over(painted_track, card)] {
        let edge_contrast = contrast_over(edge.color, background);
        assert!(
            edge_contrast >= 3.0,
            "track separator: {edge_contrast:.2}:1"
        );
    }
}

#[test]
fn studio_high_contrast_theme_matches_the_surface_preference_and_contrast_targets() {
    let size = [160, 32];
    let mut pack = RegistryFixture::read("studio");
    pack.replace(
        "contrast.fret",
        r#"@fret(1)

import { StudioTokens, studio_dark, studio_high_contrast } from "@fret_ui/studio"

export component Fixture() {
    frame(key: "panel", w: 160px, h: 32px, bg: $StudioTokens.surface.raised)
        @theme(apply: $env.prefers_high_contrast ? studio_high_contrast : studio_dark) {}
}
"#
        .to_owned(),
    );
    let mut tester = mount_gallery(pack.load("contrast.fret"), size, false);
    let panel = keyed(&tester, "panel");
    let dark = tester.tree.style(panel).unwrap().background;
    let mut environment = surface_environment(size.map(|p| p as f32));
    environment.high_contrast = true;
    publish_environment(&mut tester, environment);
    tester.pump(Duration::ZERO).unwrap();
    let paint = registry_palette("studio", "high-contrast");
    assert_ne!(tester.tree.style(panel).unwrap().background, dark);
    assert_eq!(
        tester.tree.style(panel).unwrap().background,
        paint("$surface.raised")
    );
    let contrast =
        |foreground: &str, background: &str| color_contrast(paint(foreground), paint(background));
    for surface in [
        "$surface.base",
        "$surface.raised",
        "$surface.elevated",
        "$surface.overlay",
        "$surface.input",
        "$surface.hover",
        "$surface.pressed",
        "$accent.subtle",
    ] {
        for text in [
            "$text.primary",
            "$text.secondary",
            "$text.muted",
            "$text.disabled",
            "$axis.x.ink",
            "$axis.y.ink",
            "$axis.z.ink",
            "$axis.w.ink",
        ] {
            let minimum = if text == "$text.disabled" { 5.0 } else { 7.0 };
            assert!(contrast(text, surface) >= minimum, "{text} over {surface}");
        }
        for border in [
            "$border.subtle",
            "$border.default",
            "$border.strong",
            "$border.focus",
        ] {
            assert!(contrast(border, surface) >= 3.0, "{border} over {surface}");
        }
    }
    for status in ["info", "success", "warning", "danger"] {
        assert!(
            contrast(
                &format!("$status.{status}"),
                &format!("$status.{status}-tint")
            ) >= 7.0
        );
    }
    for accent in ["$accent.primary", "$accent.hover", "$accent.active"] {
        assert!(
            contrast("$text.on-accent", accent) >= 7.0,
            "text over {accent}"
        );
    }
}
