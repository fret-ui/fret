use fret_core::{InputEvent, KeyCode, KeyStroke};
use fret_test::check_a11y_invariants;

use crate::{
    craft_harness::{
        color_contrast, composite_over, contrast_over, luminance, publish_environment,
        surface_environment,
    },
    fixtures::{RegistryFixture, controller_part},
    gallery::mount_gallery,
    visual_qa,
};

#[test]
fn app_neutral_surfaces_and_text_are_achromatic() {
    for theme in ["light", "dark"] {
        let paint = registry_palette("app", theme);
        for token in [
            "surface.base",
            "surface.raised",
            "surface.overlay",
            "surface.elevated",
            "surface.track",
            "surface.input",
            "surface.outline",
            "surface.hover",
            "surface.pressed",
            "text.primary",
            "text.secondary",
            "text.muted",
            "text.disabled",
            "text.on_accent",
            "text.selection",
            "accent.primary",
            "accent.hover",
            "accent.active",
            "accent.subtle",
            "border.subtle",
            "border.default",
            "border.input",
            "border.strong",
            "border.focus",
            "border.choice",
            "focus.ring_color",
            "slider.track",
        ] {
            let c = paint(token);
            assert_eq!([c.r, c.g, c.b, c.a], [c.r, c.r, c.r, 1.], "{theme}/{token}");
        }
        for surface in ["surface.raised", "surface.elevated"] {
            for ink in ["text.secondary", "text.muted"] {
                assert!(
                    contrast_over(paint(ink), paint(surface)) >= 4.5,
                    "{theme}/{ink} on {surface}"
                );
            }
        }
    }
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
    assert_eq!(studio_row_height, 24.0, "keyed exposure stays on one line");
    assert!(
        tester
            .tree
            .find_by_key(studio_row, "keyframe-diamond")
            .is_some()
    );
    let frame = tester.tree.parent(project).unwrap();
    for (dark, app_rgb, studio_rgb) in [
        (true, [23, 23, 23], [20, 20, 22]),
        (false, [255, 255, 255], [244, 244, 245]),
        (true, [23, 23, 23], [20, 20, 22]),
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
    assert_trigger(&tester, output.actions(), dialog, "preview.settings.close");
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

#[test]
fn registry_palettes_separate_resting_borders_from_contrast_affordances() {
    for (registry, themes) in [
        ("app", APP_THEMES.as_slice()),
        ("studio", &["light", "dark", "high-contrast"][..]),
    ] {
        for &theme in themes {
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
                "light" if registry == "app" => assert_eq!(paint("$surface.base"), raised),
                "light" | "pine_light" => assert!(
                    luminance(paint("$surface.base")) < luminance(raised),
                    "{registry}: light panel must stand above the canvas"
                ),
                "dark" if registry == "studio" => assert_eq!(
                    input, raised,
                    "{registry}: dark raised surface aliases the graphite input tier"
                ),
                "dark" => assert!(
                    luminance(input) > luminance(raised),
                    "{registry}: dark inputs must stand above cards"
                ),
                _ => {}
            }
            check(
                "$border.default",
                input,
                "$surface.input",
                if high_contrast { 3.0 } else { 1.12 },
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
                            ratio
                                >= if border == "$border.subtle" {
                                    1.06
                                } else {
                                    1.12
                                }
                                && ratio <= 2.2,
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
                    check(
                        affordance,
                        ground,
                        surface,
                        if high_contrast || affordance == "$border.focus" {
                            3.0
                        } else {
                            1.20
                        },
                    );
                }
                if registry == "app" {
                    check(
                        "$border.input",
                        ground,
                        surface,
                        if high_contrast { 3.0 } else { 1.12 },
                    );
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
                let accent_minimum = match theme {
                    "light" => 5.7,
                    "dark" => 8.0,
                    _ => 7.0,
                };
                check(
                    "$text.on-accent",
                    paint("$accent.primary"),
                    "$accent.primary",
                    accent_minimum,
                );
                check(
                    "$text.primary",
                    paint("$text.selection"),
                    "$text.selection",
                    4.5,
                );
                for surface in [
                    "$surface.base",
                    "$surface.raised",
                    "$surface.elevated",
                    "$surface.overlay",
                    "$surface.input",
                ] {
                    let ground = paint(surface);
                    check("$text.selection", ground, surface, 3.0);
                    check(
                        "$slider.track",
                        ground,
                        surface,
                        if high_contrast { 7.0 } else { 1.12 },
                    );
                    for border in ["$border.strong", "$border.focus", "$border.input"] {
                        check(
                            border,
                            ground,
                            surface,
                            if high_contrast || border == "$border.focus" {
                                3.0
                            } else {
                                1.12
                            },
                        );
                    }
                }
                for fill in [
                    "$accent.primary",
                    "$status.info-solid",
                    "$status.success-solid",
                    "$status.warning-solid",
                    "$status.danger",
                ] {
                    check(fill, paint("$surface.track"), "$surface.track", 3.0);
                }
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

import { studio_high_contrast } from "@fret_ui/studio/themes"

import { ScrubNumber } from "@fret_ui/studio"

import { PropertyRow } from "@fret_ui/studio"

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
    let paint = registry_palette("studio", "high-contrast");
    for (key, label) in [("scrub", "ScrubNumber"), ("inspector_scrub", "Inspector")] {
        let scrub = keyed(&tester, key);
        let input = controller_part(&tester, scrub, "input");
        let fill = controller_part(&tester, scrub, "fill");
        let (&edge, body) = tester.tree.children(fill).split_last().unwrap();
        assert_eq!(body.len(), 1, "expected invariant range tint frame + edge");
        let tint = tester.tree.style(body[0]).unwrap();
        assert_eq!(tint.opacity, 0.0);
        assert_eq!(tint.background.a, 0.0);
        crate::craft_harness::assert_scrub_paint_order(&tester, fill, input);
        let fill_bounds = tester.tree.visual_bounds(edge).unwrap();
        let input_bounds = tester.tree.visual_bounds(input).unwrap();
        assert!(
            fill_bounds.width >= input_bounds.width,
            "{label} is not fully filled"
        );
        assert_eq!(fill_bounds.height, 2.0);
        let inset = input_bounds.y + input_bounds.height - fill_bounds.y - fill_bounds.height;
        assert_eq!(inset, 1.0, "resting edge must meet the inside of the border");
        for (dragging, surface) in [(false, "$surface.input"), (true, "$scrub.fill")] {
            tester
                .tree
                .set_pseudo_state(scrub, fret_core::PseudoState::DRAGGING, dragging);
            tester.pump(Duration::ZERO).unwrap();
            let background = visual_qa::quad(&tester, input_bounds).0;
            let range = visual_qa::quad(&tester, fill_bounds).0;
            assert_eq!(background, paint(surface));
            assert_eq!(range, paint("$scrub.range"));
            assert!(contrast_over(range, background) >= 3.0);
            let (ink, glyph) = visual_qa::text_glyphs(&tester)
                .find(|(_, glyph)| input_bounds.contains(glyph.x, glyph.y))
                .expect("visible number");
            assert!(glyph.y < fill_bounds.y);
            assert_eq!(ink, Color::WHITE);
            let contrast = contrast_over(ink, background);
            assert!(contrast >= 7.0, "{label}: {contrast:.2}:1 at full fill");
        }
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

import { high_contrast } from "@fret_ui/app/themes"

import { Card } from "@fret_ui/app/core"

import { Slider } from "@fret_ui/app/core"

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
    assert!(edge.inset() && edge.spread() == 1.0 && edge.blur() == 0.0);
    for background in [painted_fill, composite_over(painted_track, card)] {
        let edge_contrast = contrast_over(edge.color(), background);
        assert!(
            edge_contrast >= 3.0,
            "track separator: {edge_contrast:.2}:1"
        );
    }
}

#[test]
fn app_slider_ranges_and_invalid_thumbs_have_adjacent_contrast() {
    use crate::craft_harness::{SceneBuilder, only, required_bounds};

    for palette in APP_THEMES {
        let theme = palette.replace('-', "_");
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, Slider, RangeSlider, {theme} }} from "@fret_ui/app"
export component Scene() {{
    state level: Number = 55.0
    state range: List<Number> = [25.0, 75.0]
    col(key: "surface", w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $AppTokens.surface.raised, color: $AppTokens.status.danger)
        @theme(apply: {theme}) {{
        Slider(value <=> level, aria_invalid: true, test_id: "single")
        RangeSlider(value <=> range, aria_invalid: true, test_id: "range")
    }}
}}
"#
        );
        let ui = SceneBuilder::new(&source, [300, 190]).mount();
        let surface = keyed(&ui, "surface");
        let danger = ui.tree.node_foreground(surface);
        let background = ui.tree.style(surface).unwrap().background;
        for (name, thumb_keys) in [
            ("single", &["slider_thumb"][..]),
            ("range", &["slider_thumb", "slider_upper_thumb"][..]),
        ] {
            let root = only(&ui, Finder::TestId(name));
            let child = |key| ui.tree.find_by_key(root, key).unwrap();
            let fill = required_bounds(&ui, child("slider_fill"));
            let track = required_bounds(&ui, child("slider_track"));
            assert!(fill.width > 0.0 && fill.width < track.width);
            let track_ink = visual_qa::quad(&ui, track).0;
            let (fill_ink, _, paint) = visual_qa::quad(&ui, fill);
            if palette == "high-contrast" {
                let decoration = ui
                    .draw_list()
                    .decoration(paint.unwrap().decoration.unwrap())
                    .unwrap();
                let [edge] = decoration.shadows else {
                    panic!("expected one range separator");
                };
                assert!(edge.inset() && edge.blur() == 0.0 && edge.spread() >= 1.0);
                for adjacent in [fill_ink, track_ink] {
                    assert!(
                        contrast_over(edge.color(), adjacent) >= 3.0,
                        "{palette}/{name}"
                    );
                }
            } else {
                assert!(
                    contrast_over(fill_ink, track_ink) >= 3.0,
                    "{palette}/{name}"
                );
            }

            let thumb_centers = thumb_keys
                .iter()
                .map(|key| {
                    let node = child(key);
                    let style = ui.tree.style(node).unwrap();
                    assert_eq!(style.border_color, danger, "{palette}/{name}/{key}");
                    for adjacent in [style.background, background] {
                        assert!(
                            contrast_over(style.border_color, adjacent) >= 3.0,
                            "{palette}/{name}/{key}"
                        );
                    }
                    let bounds = required_bounds(&ui, node);
                    bounds.x + bounds.width / 2.0
                })
                .collect::<Vec<_>>();
            let last = thumb_centers.last().unwrap();
            assert!(
                (fill.x + fill.width - last).abs() <= 1.0,
                "{palette}/{name}: {fill:?}, {thumb_centers:?}"
            );
            if let [lower, _] = thumb_centers.as_slice() {
                assert!(
                    (fill.x - lower).abs() <= 1.0,
                    "{palette}/{name}: {fill:?}, {thumb_centers:?}"
                );
            }
        }
    }
}

#[test]
fn app_progress_contrast_holds_through_pulse_and_reduced_motion() {
    use crate::craft_harness::{SceneBuilder, contrast_ratio, pixel_luminance, required_bounds};
    use fret_test::golden::CpuGoldenRenderer;

    for palette in APP_THEMES {
        let theme = palette.replace('-', "_");
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, ProgressBar, {theme} }} from "@fret_ui/app"
export component Scene() {{
    col(w: 100%, h: 100%, pad: 12dp, bg: $AppTokens.surface.base) @theme(apply: {theme}) {{
        ProgressBar(label: "Analyzing")
    }}
}}
"#
        );
        for reduced in [false, true] {
            let mut ui = SceneBuilder::new(&source, [260, 80])
                .reduced_motion(reduced)
                .mount();
            let fill_id = package_fixtures::part(&ui, "indicator");
            let track = required_bounds(&ui, package_fixtures::part(&ui, "track"));
            let mut renderer = CpuGoldenRenderer::default();
            let positions = [0, 300, 300, 300, 300].map(|ms| {
                ui.pump(Duration::from_millis(ms)).unwrap();
                let fill = ui.tree.visual_bounds(fill_id).unwrap();
                let image = renderer.capture(&ui).unwrap().into_image();
                let sample =
                    |x: f32, y: f32| pixel_luminance(image.pixel(x as u32, y as u32).unwrap());
                let fill_center =
                    (fill.x + fill.width * 0.5).clamp(track.x + 2.0, track.x + track.width - 2.0);
                let track_mid = track.y + track.height * 0.5;
                let unfilled_x = if fill_center > track.x + track.width * 0.5 {
                    track.x + track.width * 0.12
                } else {
                    track.x + track.width * 0.88
                };
                let filled = sample(fill_center, track_mid);
                let unfilled = sample(unfilled_x, track_mid);
                let ratio = contrast_ratio(filled, unfilled);
                assert!(ratio >= 3.0, "{palette}/reduced={reduced}: {ratio:.2}:1");
                fill.x
            });
            assert_eq!(
                positions.iter().all(|&x| (x - positions[0]).abs() < 0.5),
                reduced || palette == "high-contrast",
                "{palette}: {positions:?}"
            );
        }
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

#[test]
fn app_high_contrast_token_and_border_input_drive_semantic_branches() {
    use fret_core::text::TextContent;
    use fret_render::BorderStyle;

    // Equal ink and border colors must never opt a custom palette into high contrast.
    for (theme_decl, theme_expr, expected_hc, palette_name) in [
        ("", "light", false, "light"),
        ("", "dark", false, "dark"),
        ("", "pine_light", false, "pine_light"),
        ("", "high_contrast", true, "high-contrast"),
        (
            "theme matching_border for AppTokens { border { strong = $AppTokens.text.primary } }",
            "matching_border",
            false,
            "light",
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, light, dark, pine_light, high_contrast }} from "@fret_ui/app/themes"
import {{ FileDropzone, Input, PinInput, SearchInput, SegmentedControl, Switch, Tabs, Tag }} from "@fret_ui/app/core"

{theme_decl}

export component Fixture() {{
    state pin_active: String = ""
    state pin_disabled: String = ""
    state query: String = "alpha"
    state tab: RowKey? = 1u64
    state seg: RowKey? = 1u64
    col(w: 420dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: {theme_expr}) {{
        text($AppTokens.contrast.high ? "true" : "false", key: "hc_flag")
        Tag(key: "disabled_tag", label: "Archived", disabled: true)
        PinInput(key: "enabled_pin", value <=> pin_active, length: 4)
        PinInput(key: "disabled_pin", value <=> pin_disabled, length: 4, disabled: true)
        FileDropzone(label: "Drop archive", disabled: true)
        SearchInput(query <=> query)
        Input(value <=> query)
        Switch(checked: false)
        Tabs(selected <=> tab, items: [{{ id: 1u64, label: "Overview" }}, {{ id: 2u64, label: "Audit" }}])
        SegmentedControl(selected <=> seg, items: [{{ id: 1u64, label: "Day" }}, {{ id: 2u64, label: "Week" }}])
    }}
}}
"#
        );
        let mut ui =
            mount_registry_fixture("app", "Fixture", source, (440.0, 640.0), DataStore::new());
        ui.pump(Duration::ZERO).unwrap();
        let palette = registry_palette("app", palette_name);

        let hc_flag = keyed(&ui, "hc_flag");
        assert_eq!(
            ui.tree.text_content(hc_flag).map(TextContent::as_str),
            Some(if expected_hc { "true" } else { "false" }),
            "{theme_expr}: $AppTokens.contrast.high mismatch"
        );

        let tag_style = ui.tree.style(keyed(&ui, "disabled_tag")).unwrap();
        let tag_border_style = tag_style
            .decoration
            .map_or(BorderStyle::Solid, |d| d.border_style);
        assert_eq!(
            tag_border_style,
            if expected_hc {
                BorderStyle::Dashed
            } else {
                BorderStyle::Solid
            },
            "{theme_expr}: Tag disabled border style"
        );

        let enabled_pin_root = keyed(&ui, "enabled_pin");
        let enabled_slot = package_fixtures::parts(&ui, "slot")
            .find(|&node| {
                std::iter::successors(ui.tree.parent(node), |&n| ui.tree.parent(n))
                    .any(|p| p == enabled_pin_root)
            })
            .expect("enabled PinInput slot");
        assert_eq!(
            ui.tree.style(enabled_slot).unwrap().border_color,
            palette("$border.input"),
            "{theme_expr}: PinInput slot must use $AppTokens.border.input"
        );

        for key in ["input_frame", "switch_track"] {
            // Decorative track nodes are absent from the semantics snapshot.
            let node = ui.tree.find_by_key(ui.root(), key).unwrap();
            if key == "switch_track" && !expected_hc {
                assert_eq!(ui.tree.style(node).unwrap().border_width, 0.0);
                continue;
            }
            let border = "$border.input";
            assert_eq!(
                ui.tree.style(node).unwrap().border_color,
                palette(border),
                "{theme_expr}/{key}: resting border"
            );
        }

        let disabled_pin_root = keyed(&ui, "disabled_pin");
        let disabled_slot = package_fixtures::parts(&ui, "slot")
            .find(|&node| {
                std::iter::successors(ui.tree.parent(node), |&n| ui.tree.parent(n))
                    .any(|p| p == disabled_pin_root)
            })
            .expect("disabled PinInput slot");
        let disabled_slot_style = ui.tree.style(disabled_slot).unwrap();
        assert_eq!(
            disabled_slot_style
                .decoration
                .map_or(BorderStyle::Solid, |d| d.border_style),
            if expected_hc {
                BorderStyle::Dashed
            } else {
                BorderStyle::Solid
            },
            "{theme_expr}: disabled PinInput slot border style"
        );
        assert_eq!(
            disabled_slot_style.opacity, 1.0,
            "{theme_expr}: disabled PinInput slot uses calibrated ink without opacity fade"
        );
        assert_eq!(
            disabled_slot_style.text_color,
            palette("$text.disabled"),
            "{theme_expr}: disabled PinInput slot ink"
        );

        let dropzone_style = ui.tree.style(keyed(&ui, "file_dropzone")).unwrap();
        assert_eq!(
            dropzone_style.opacity, 1.0,
            "{theme_expr}: disabled FileDropzone uses calibrated ink without opacity fade"
        );
        assert_eq!(
            dropzone_style.text_color,
            palette("$text.disabled"),
            "{theme_expr}: disabled FileDropzone ink"
        );

        let clear = keyed(&ui, "search_clear");
        ui.hover(&Finder::Id(clear), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let clear_border = ui.tree.style(clear).unwrap().border_color;
        if expected_hc {
            assert_eq!(
                clear_border,
                palette("$text.primary"),
                "{theme_expr}: SearchInput clear hover border in HC"
            );
        } else {
            assert_eq!(
                clear_border.a, 0.0,
                "{theme_expr}: SearchInput clear hover border must stay clean outside HC"
            );
        }

        let [selected_tab] = Finder::Label("Overview")
            .and(Finder::Role(SemanticsRole::Tab))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        let [checked_seg] = Finder::Label("Day")
            .and(Finder::Role(SemanticsRole::RadioButton))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        for (name, node, selection) in [
            ("tab", selected_tab, "tab_selection"),
            ("segment", checked_seg, "segment_selection"),
        ] {
            let style = ui.tree.style(node).unwrap();
            if expected_hc {
                assert_eq!(
                    style.background,
                    palette("$accent.primary"),
                    "{theme_expr}/{name}"
                );
                assert_eq!(
                    style.text_color,
                    palette("$text.on-accent"),
                    "{theme_expr}/{name}"
                );
            } else {
                let pill = ui.tree.find_by_key(node, selection).unwrap();
                assert!(ui.tree.is_painted(pill));
                let pill_style = ui.tree.style(pill).unwrap();
                assert_eq!(
                    pill_style.background,
                    palette("$surface.tab-active"),
                    "{theme_expr}/{name}"
                );
                assert_eq!(
                    pill_style.border_color,
                    palette("$border.tab-active"),
                    "{theme_expr}/{name}"
                );
                let luma = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
                assert!(
                    luma(pill_style.background) > luma(palette("$surface.tab-tray")),
                    "{theme_expr}/{name}: selected pill must be brighter than tray"
                );
                assert_eq!(
                    style.text_color,
                    palette("$text.primary"),
                    "{theme_expr}/{name}"
                );
            }
        }
    }
}
