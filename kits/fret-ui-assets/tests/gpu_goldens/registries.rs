use std::{path::PathBuf, time::Duration};

use fret_data::UiValue;
use fret_test::Finder;
use fret_test::golden::GoldenTolerance;

use crate::{
    capture_gpu,
    fixtures::{RegistryFixture, mounted_path},
    gallery::{APP_SIZE, STUDIO_SIZE, mount_gallery, revision},
    palette::{DUAL_SIZE, dual_registry},
};

#[path = "app_shell.rs"]
mod app_shell_gpu;

pub(super) fn path(name: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

fn compare_goldens(kind: &'static str, size: [u32; 2], cases: &[(&str, &str, bool)]) {
    let mut pack = RegistryFixture::read(kind);
    let mut errors = Vec::new();
    for &(case, theme, rtl) in cases {
        let source = revision(&mut pack, theme, size, false);
        let tester = mount_gallery(source, size, rtl);
        let glyphs = tester.draw_list().glyphs();
        assert!(!glyphs.is_empty());
        assert!(
            glyphs.iter().all(|glyph| glyph.key.glyph_id != 0),
            "{kind}/{case} contains a .notdef glyph"
        );
        let capture = capture_gpu(&tester, size).unwrap();
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        if let Some(dir) = std::env::var_os("FRET_REGISTRY_CAPTURE_DIR") {
            capture
                .image
                .save_png(&PathBuf::from(dir).join(format!("{kind}-{case}.png")))
                .unwrap();
        }
        if let Err(error) = capture.assert_golden(
            &path(&format!("../fret-test/tests/goldens/{kind}-{case}.png")),
            GoldenTolerance {
                // Allows ±3 UNORM8 LSB variance between Apple Metal and Vulkan linear-to-sRGB
                // ROP rounding, plus up to 96 AA toe pixels (0.009% of 1.05M px) on dark-on-light
                // high-contrast glyphs (including solid-pill active Workspace/Overview controls)
                // where the 12.92x linear-to-sRGB slope amplifies ±1 LSB to 4..6 (0 pixels > 6).
                max_channel_delta: 3,
                max_differing_pixels: 96,
            },
        ) {
            errors.push(format!("{kind}/{case}: {error}"));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn gallery_target_dir() -> PathBuf {
    if let Some(target) = std::env::var_os("FRET_GALLERY_TARGET_DIR") {
        return target.into();
    }
    fret_test::test_support::cargo_target_dir()
        .map(|target| target.join("nested-gallery"))
        .unwrap_or_else(|| std::env::temp_dir().join("fret-nested-gallery"))
}

pub(super) fn app_goldens_use_srgb_without_missing_glyphs() {
    // The host example belongs to the root workspace. Exercise its actual controllers,
    // pooled rows and first paint alongside the registry-only App snapshots.
    let nested_target = gallery_target_dir();
    // Honor the test runner's Cargo executable, including toolchain overrides.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let status = std::process::Command::new(&cargo)
        .env("CARGO_TARGET_DIR", &nested_target)
        .current_dir(path("../.."))
        .args([
            "run",
            "--locked",
            "-p",
            "fret-host",
            "--example",
            "gallery",
            "--",
            "--verify-pixels",
        ])
        .status()
        .unwrap_or_else(|err| panic!("launch Gallery with {cargo:?} in {nested_target:?}: {err}"));
    assert!(
        status.success(),
        "hosted Gallery GPU probes failed: {status}"
    );
    compare_goldens(
        "app",
        APP_SIZE,
        &[
            ("light", "light", false),
            ("dark", "dark", false),
            ("pine-light", "pine_light", false),
            ("rtl", "light", true),
            ("high-contrast", "high-contrast", false),
        ],
    );
}

pub(super) fn app_checkbox_states_and_toast_dismiss_render_visible_strokes() {
    const SIZE: [u32; 2] = [320, 144];
    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "icon-states.fret",
        r#"@fret(1)

import { AppTokens, Checkbox, Toast } from "@fret_ui/app"

export component Fixture() {
    state checked: Bool? = false
    col(w: 320px, h: 144px, pad: 8px, gap: 8px, bg: $AppTokens.surface.base) {
        Checkbox(checked <=> checked)
        Toast(open: true, show_dismiss: true)
    }
}
"#
        .into(),
    );
    let mut tester = mount_gallery(pack.load("icon-states.fret"), SIZE, false);
    tester.set_scale_factor(2.0).unwrap();
    let checked = mounted_path(&tester, "checked");
    let [dismiss]: [_; 1] = Finder::Label("Dismiss notification")
        .find(&tester.snapshot())
        .try_into()
        .expect("embedded Toast dismiss button");
    let mut stack = vec![dismiss];
    let mut close_icon = None;
    while let Some(node) = stack.pop() {
        if matches!(
            tester.tree.kind(node),
            Some(fret_core::NodeKind::Icon { .. })
        ) {
            close_icon = Some(node);
            break;
        }
        stack.extend_from_slice(tester.tree.children(node));
    }
    let close_icon = close_icon.expect("Toast dismiss icon glyph");
    let checkbox_glyph = tester
        .tree
        .find_by_key(tester.root(), "checkbox_glyph")
        .expect("Checkbox decorative glyph node");
    let checkbox_indicator = tester
        .tree
        .parent(checkbox_glyph)
        .expect("Checkbox indicator frame");

    for (state, stroke_y, background_y) in
        [(UiValue::Bool(true), 8.0, 12.0), (UiValue::Null, 12.0, 8.0)]
    {
        assert!(tester.store.set(checked, state));
        tester.pump(Duration::ZERO).unwrap();
        // Stroke probes need the final 14dp glyph, after its scale and opacity settle.
        tester.pump(Duration::from_millis(120)).unwrap();
        let mark = tester
            .tree
            .children(checkbox_indicator)
            .iter()
            .copied()
            .find(|&child| {
                matches!(
                    tester.tree.kind(child),
                    Some(fret_core::NodeKind::Icon { .. })
                ) && tester.tree.style(child).is_some_and(|s| s.opacity > 0.5)
            })
            .expect("visible Checkbox glyph for current state");
        let capture = capture_gpu(&tester, SIZE.map(|side| side * 2)).unwrap();
        let pixel_at = |node, x: f32, y: f32| {
            let bounds = tester.tree.content_bounds(node).unwrap();
            let x = 2.0 * (bounds.x + x * bounds.width / 24.0);
            let y = 2.0 * (bounds.y + y * bounds.height / 24.0);
            capture.image.pixel(x as u32, y as u32).unwrap()
        };
        let red_at = |node, x, y| pixel_at(node, x, y)[0];
        let max_red_near = |node, x: f32, y: f32| {
            let bounds = tester.tree.content_bounds(node).unwrap();
            let cx = (2.0 * (bounds.x + x * bounds.width / 24.0)) as i32;
            let cy = (2.0 * (bounds.y + y * bounds.height / 24.0)) as i32;
            let mut best = 0u8;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some(pixel) = capture.image.pixel((cx + dx) as u32, (cy + dy) as u32) {
                        best = best.max(pixel[0]);
                    }
                }
            }
            best
        };
        assert!(max_red_near(mark, 17.0, stroke_y) > 170);
        let background = pixel_at(mark, 17.0, background_y);
        for (channel, expected) in background.into_iter().zip([0x17, 0x17, 0x17, 255]) {
            assert!(
                channel.abs_diff(expected) <= 3,
                "checkbox fill: {background:?}"
            );
        }
        assert!(red_at(close_icon, 8.0, 8.0) < 175);
        assert!(red_at(close_icon, 16.0, 8.0) < 175);
        assert!(red_at(close_icon, 12.0, 6.0) >= 230);
    }
}

pub(super) fn studio_goldens_use_srgb() {
    compare_goldens(
        "studio",
        STUDIO_SIZE,
        &[
            ("light", "light", false),
            ("dark", "dark", false),
            ("rtl", "light", true),
            ("hc", "high-contrast", false),
        ],
    );
}

pub(super) fn dual_registry_goldens_keep_both_palettes_in_the_same_surface() {
    let (mut tester, scheme, _) = dual_registry();
    let mut errors = Vec::new();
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
        let capture = capture_gpu(&tester, DUAL_SIZE).unwrap();
        crate::craft_harness::save_fixture_capture(
            &capture.image,
            &format!("dual-{color_scheme}.png"),
        );
        if let Err(error) = capture.assert_golden(
            &path(&format!(
                "../fret-test/tests/goldens/dual-{color_scheme}.png"
            )),
            GoldenTolerance {
                // Allows ±3 UNORM8 LSB variance between Apple Metal and Vulkan linear-to-sRGB
                // ROP rounding, plus up to 64 AA toe pixels (0.006% of 1.05M px) on dark-on-light
                // high-contrast glyphs where the 12.92x linear-to-sRGB slope amplifies ±1 LSB to 4..6.
                max_channel_delta: 3,
                max_differing_pixels: 64,
            },
        ) {
            errors.push(format!("dual/{color_scheme}: {error}"));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

mod flagship_registries {
    use super::*;
    use crate::{
        craft_harness::{APP_FONTS, register_fonts},
        package_fixtures,
    };
    use fret_data::DataStore;
    use fret_test::{FretTester, check_a11y_invariants};
    use fret_tooling::stories::{STORY_ENTRY, StoryCatalog};
    use fret_ui_assets::BuiltinAssetProvider;

    fn compare_story(id: &str, name: &str) {
        let provider = BuiltinAssetProvider::new();
        let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();
        let story = catalog.get(id).unwrap();
        let size = story.header.viewport;
        let mut tester = FretTester::mount_with_store(
            package_fixtures::load(story.uri.as_str()),
            STORY_ENTRY,
            (size[0] as f32, size[1] as f32),
            package_fixtures::standard_tags(),
            DataStore::new(),
        )
        .unwrap();
        register_fonts(&mut tester, APP_FONTS);
        tester.set_screen_overlay(true);
        tester.pump_until_settled().unwrap();
        check_a11y_invariants(&tester.snapshot()).unwrap();
        let glyphs = tester.draw_list().glyphs();
        assert!(!glyphs.is_empty() && glyphs.iter().all(|glyph| glyph.key.glyph_id != 0));
        let capture = capture_gpu(&tester, size).unwrap();
        crate::craft_harness::save_fixture_capture(&capture.image, &format!("{name}.png"));
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        for x in [0, size[0] - 1] {
            assert_eq!(capture.image.pixel(x, size[1] / 2).unwrap()[3], 255, "{id}");
        }
        capture
            .assert_golden(
                &path(&format!("../fret-test/tests/goldens/{name}.png")),
                GoldenTolerance {
                    max_channel_delta: 3,
                    max_differing_pixels: 96,
                },
            )
            .unwrap();
    }

    #[test]
    fn export_preview_gpu_golden() {
        compare_story("app.export-preview", "app-export-preview");
    }

    #[test]
    fn preferences_workbench_gpu_golden() {
        compare_story("app.preferences-workbench", "app-preferences-workbench");
    }

    #[test]
    fn list_detail_gpu_golden() {
        compare_story("app.list-detail", "app-list-detail");
    }
}

#[test]
fn project_settings_action_ink_is_centered_on_the_gpu() {
    use crate::craft_harness::{keyed, required_bounds, text_glyphs};

    let (mut ui, scheme, _) = dual_registry();
    assert!(ui.store.set(scheme, false.into()));
    ui.pump_until_settled().unwrap();
    let capture = capture_gpu(&ui, DUAL_SIZE).unwrap();
    let [cancel, save] =
        ["dialog_cancel", "dialog_confirm"].map(|key| required_bounds(&ui, keyed(&ui, key)));
    assert!(cancel.width >= 88.0, "{cancel:?}");
    assert_eq!(cancel.height, save.height);
    assert_eq!(cancel.y, save.y);
    for (caption, button) in [("Cancel", cancel), ("Save changes", save)] {
        // Probe the capital C or S only. The descender in "changes" extends below the baseline.
        let mut glyphs = text_glyphs(&ui)
            .map(|(_, glyph)| glyph)
            .filter(|glyph| button.contains(glyph.x, glyph.y));
        let left = glyphs.next().unwrap().x.floor() as u32;
        let right = glyphs.next().unwrap().x.floor() as u32;
        let top = button.y.round() as u32;
        let end = (button.y + button.height).round() as u32;
        let red = |x, y| capture.image.pixel(x, y).unwrap()[0];
        let fill = red(button.x.round() as u32 + 5, (top + end) / 2);
        let mut ink =
            (top + 2..end - 2).filter(|&y| (left..right).any(|x| red(x, y).abs_diff(fill) >= 80));
        let first = ink.next().expect("capital stroke");
        let last = ink.next_back().expect("capital baseline");
        let above = first - top;
        let below = end - last - 1;
        assert!(
            above.abs_diff(below) <= 1,
            "{caption} top {above}px bottom {below}px in {button:?}"
        );
    }
}

#[test]
fn studio_light_material_graph_preserves_both_descenders() {
    use crate::craft_harness::{required_bounds, required_text, text_glyphs};

    let mut pack = RegistryFixture::read("studio");
    let ui = mount_gallery(
        revision(&mut pack, "light", STUDIO_SIZE, false),
        STUDIO_SIZE,
        false,
    );
    let label = required_bounds(&ui, required_text(&ui, "Material graph"));
    let capture = capture_gpu(&ui, STUDIO_SIZE).unwrap();
    let glyphs: Vec<_> = text_glyphs(&ui)
        .map(|(_, glyph)| glyph)
        .filter(|g| {
            g.x >= label.x - 0.5
                && g.x < label.x + label.width
                && (g.y - label.y - label.height).abs() <= 1.0
        })
        .collect();
    // Use the last five glyphs so the check is independent of whitespace shaping.
    let [.., g, r, _, p, h] = glyphs.as_slice() else {
        panic!("missing graph glyphs in {label:?}");
    };
    for (letter, glyph, next) in [('g', g, r), ('p', p, h)] {
        let baseline = glyph.y.round() as u32;
        let rows = (baseline..baseline + 3)
            .filter(|&y| {
                (glyph.x.floor() as u32..next.x.ceil() as u32)
                    .any(|x| capture.image.pixel(x, y).unwrap()[0] < 140)
            })
            .count();
        assert!(
            rows >= 2,
            "{letter} has {rows} ink rows below baseline {baseline}"
        );
    }
}

/// Export the review set without invoking the golden comparison or update path.
#[test]
#[ignore = "set FRET_SPECIMEN_OUT_DIR to export the visual review set"]
fn specimen_review() {
    let dir =
        PathBuf::from(std::env::var_os("FRET_SPECIMEN_OUT_DIR").expect("FRET_SPECIMEN_OUT_DIR"));
    std::fs::create_dir_all(&dir).unwrap();
    app_review(&dir);
    let save = |tester: &fret_test::FretTester, size, name: &str| {
        let glyphs = tester.draw_list().glyphs();
        assert!(
            !glyphs.is_empty() && glyphs.iter().all(|g| g.key.glyph_id != 0),
            "{name}"
        );
        let capture = capture_gpu(tester, size).unwrap();
        assert_ne!(
            capture.adapter.device_type,
            fret_test::golden::wgpu::DeviceType::Cpu
        );
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        eprintln!(
            "{name} {size:?} {} {:?}",
            capture.adapter.name, capture.adapter.backend
        );
        capture
            .image
            .save_png(&dir.join(format!("after-{name}.png")))
            .unwrap();
    };
    for (kind, size) in [("app", APP_SIZE), ("studio", STUDIO_SIZE)] {
        let mut pack = RegistryFixture::read(kind);
        for (theme, name) in [
            ("dark", "dark"),
            ("light", "light"),
            ("high-contrast", "hc"),
        ] {
            let tester = mount_gallery(revision(&mut pack, theme, size, false), size, false);
            save(&tester, size, &format!("{kind}-{name}"));
        }
    }
    let size = [1280, 820];
    let mut pack = RegistryFixture::read("app");
    for theme in ["dark", "light"] {
        let source =
            include_str!("specimen.fret").replace("apply: dark", &format!("apply: {theme}"));
        pack.replace("specimen.fret", source);
        let mut tester = mount_gallery(pack.load("specimen.fret"), size, false);
        tester.pump(Duration::from_millis(300)).unwrap();
        save(&tester, size, &format!("app-specimen-{theme}"));
    }
}

#[test]
fn enterprise_dashboard_captures() {
    use crate::enterprise_dashboard as dashboard;
    use fret_core::layout::Direction;
    use fret_render::BatchBreakReason;

    let Some(dir) = std::env::var_os("FRET_ENTERPRISE_OUT_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let dark = dashboard::compile(0);
    let rows = dashboard::rows();
    for (name, size, theme, direction) in [
        ("enterprise-dark", dashboard::SIZE, 0, Direction::Ltr),
        ("enterprise-light", dashboard::SIZE, 1, Direction::Ltr),
        ("enterprise-hc", dashboard::SIZE, 2, Direction::Ltr),
        (
            "enterprise-nested-dialog",
            dashboard::SIZE,
            0,
            Direction::Ltr,
        ),
        ("enterprise-narrow-rtl", [480, 900], 0, Direction::Rtl),
    ] {
        let module = if theme == 0 {
            dark.clone()
        } else {
            dashboard::compile(theme)
        };
        let mut ui = dashboard::mount(module, size, direction, theme == 2, &rows);
        let viewport = crate::craft_harness::keyed(&ui, "data_table_viewport");
        let bounds = crate::craft_harness::required_bounds(&ui, viewport);
        assert!(
            bounds.y + bounds.height <= size[1] as f32,
            "{name}: table {bounds:?}"
        );
        if name == "enterprise-nested-dialog" {
            dashboard::open_editor(&mut ui);
        }
        let mut capture = capture_gpu(&ui, size).unwrap();
        for _ in 0..8 {
            if capture.stats.deferred_glyph_rasters == 0 {
                break;
            }
            capture = capture_gpu(&ui, size).unwrap();
        }
        assert_eq!(
            capture.stats.deferred_glyph_rasters, 0,
            "{name} glyph atlas"
        );
        let pipeline_breaks = capture
            .stats
            .batch_breaks
            .count(BatchBreakReason::PipelineKind);
        assert_ne!(
            capture.adapter.device_type,
            fret_test::golden::wgpu::DeviceType::Cpu
        );
        assert!(capture.stats.glyph_instances > 0);
        assert!(capture.stats.draw_calls > 0 && capture.stats.draw_calls < 64);
        assert!(pipeline_breaks < 32);
        eprintln!(
            "enterprise capture={name} size={}x{} gpu={} backend={:?} draw_calls={} pipeline_kind_breaks={pipeline_breaks}",
            size[0],
            size[1],
            capture.adapter.name,
            capture.adapter.backend,
            capture.stats.draw_calls
        );
        capture
            .image
            .save_png(&dir.join(format!("{name}.png")))
            .unwrap();
    }
}

// Compose real GPU frames without resampling. Every column has a separate focus and layer stack.
fn join_frames(
    frames: &[fret_test::golden::RgbaImage],
    horizontal: bool,
) -> fret_test::golden::RgbaImage {
    let mut size = frames[0].size();
    let axis = usize::from(!horizontal);
    size[axis] = 0;
    let mut bytes = Vec::new();
    for frame in frames {
        assert_eq!(size[1 - axis], frame.size()[1 - axis]);
        size[axis] += frame.size()[axis];
    }
    let rows = if horizontal { size[1] as usize } else { 1 };
    for y in 0..rows {
        for frame in frames {
            let stride = frame.bytes().len() / rows;
            bytes.extend_from_slice(&frame.bytes()[y * stride..(y + 1) * stride]);
        }
    }
    fret_test::golden::RgbaImage::from_rgba8(size, bytes).unwrap()
}

fn review_frame(ui: &fret_test::FretTester, size: [u32; 2]) -> fret_test::golden::RgbaImage {
    let capture = capture_gpu(ui, size).unwrap();
    assert_ne!(
        capture.adapter.device_type,
        fret_test::golden::wgpu::DeviceType::Cpu
    );
    assert!(capture.stats.glyph_instances > 0);
    capture.image
}

fn app_review(dir: &std::path::Path) {
    use crate::craft_harness::{SceneBuilder, keyed, required_bounds};
    use fret_core::{KeyCode, PointerButton, PointerId, input::PointerPhase, layout::Direction};
    // The same working controls drive both the contact sheets and the time samples.
    let source = |theme: &str, title: &str, body: &str| {
        format!(
            r#"{}
extern readonly active_sample: Bool = "review.active"
extern readonly sample_label: String = "review.label"
export component Scene() {{
    state opened: Bool = true
    col(w: 100vw, h: 100vh, pad: 20dp, gap: 16dp, bg: $AppTokens.surface.base,
        text_style: $AppTokens.font.body, color: $AppTokens.text.primary) @theme(apply: {theme}) {{
        text({title}, skin: Caption)
        {body}
    }}
}}"#,
            include_str!("specimen.fret")
        )
    };
    let overlays = [
        r#"Popover(open: true, title: "Share", description: "Invite a collaborator.")"#,
        r#"Menu(open: true, items: [{ id: 1u64, label: "Copy" }, { id: 2u64, label: "Paste" }])"#,
        r#"Select::<RowKey>(open: true, label: "Quality", value: 1u64, options: [{id: 1u64, label: "Draft"}, {id: 2u64, label: "Final"}])"#,
        r#"Combobox(open: true, label: "Preset", items: [{id: 1u64, label: "Print"}, {id: 2u64, label: "Screen"}])"#,
        r#"Tooltip(message: "Publish this project", attached: true) { fill trigger { Button(key: "publish", label: "Publish") } }"#,
        r#"Dialog(open <=> opened, title: "Publish changes", description: "Publish the latest version?", show_cancel: true, show_confirm: true)"#,
        r#"CommandPalette(open <=> opened, items: [{ id: 1u64, label: "Publish", shortcut: "Ctrl+P" }, { id: 2u64, label: "Duplicate" }])"#,
        r#"Sheet(open <=> opened, title: "Preferences", description: "Account and appearance")"#,
        r#"Drawer(open <=> opened, title: "Details", description: "Swipe to close")"#,
        r#"ConfirmDialog(open <=> opened, title: "Delete file?", description: "This cannot be undone.", destructive: true)"#,
    ];
    for (theme, suffix) in [
        ("light", "light"),
        ("dark", "dark"),
        ("high_contrast", "hc"),
    ] {
        for (family, component, target) in [
            ("actions-forms", "ContactActions", "button"),
            ("choices-nav-overlays", "ContactChoices", "switch"),
            ("display-datetime", "ContactDisplay", "accordion_toggle"),
            ("table", "ContactTable", "data_table_resize"),
        ] {
            let mut columns = Vec::new();
            for (index, state) in [
                "Default",
                "Hover",
                "Keyboard focus",
                "Pressed / active",
                "Invalid",
                "Disabled",
                "RTL / 2×",
            ]
            .iter()
            .enumerate()
            {
                let stress = index == 6;
                let height = if component == "ContactTable" {
                    440
                } else {
                    1580
                };
                let size = if stress { [372, height] } else { [428, height] };
                let body = format!(
                    "{component}(active: {}, invalid: {}, disabled: {})",
                    index == 3,
                    index == 4,
                    index == 5
                );
                let mut ui =
                    SceneBuilder::new(&source(theme, &format!(r#""{state}""#), &body), size)
                        .font_scale(if stress { 2.0 } else { 1.0 })
                        .direction(if stress {
                            Direction::Rtl
                        } else {
                            Direction::Ltr
                        })
                        .high_contrast(suffix == "hc")
                        .mount();
                if index == 1 || index == 3 {
                    let node = keyed(&ui, target);
                    ui.hover(&Finder::Id(node), true).unwrap();
                    if index == 3 {
                        let r = required_bounds(&ui, node);
                        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(
                            PointerId::Mouse,
                            [r.x + r.width / 2.0, r.y + r.height / 2.0],
                        ));
                    }
                } else if index == 2 {
                    crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
                }
                ui.pump(Duration::from_millis(300)).unwrap();
                columns.push(review_frame(&ui, size));
            }
            let mut sheet = join_frames(&columns, true);
            if component == "ContactChoices" {
                for row in overlays.as_chunks::<5>().0 {
                    let mut panels = Vec::new();
                    for &body in row {
                        let size = [588, 460];
                        let mut ui = SceneBuilder::new(&source(theme, r#""Overlay""#, body), size)
                            .high_contrast(suffix == "hc")
                            .mount();
                        if body.starts_with("Tooltip") {
                            ui.hover(&Finder::Key("publish"), true).unwrap();
                        }
                        ui.pump(Duration::ZERO).unwrap();
                        ui.pump(Duration::from_millis(600)).unwrap();
                        assert!(ui.tree.surface_layers(ui.root()).next().is_some(), "{body}");
                        panels.push(review_frame(&ui, size));
                    }
                    sheet = join_frames(&[sheet, join_frames(&panels, true)], false);
                }
            }
            sheet
                .save_png(&dir.join(format!("app-contact-{family}-{suffix}.png")))
                .unwrap();
        }
    }
    let size = [364, 520];
    let mut store = fret_data::DataStore::new();
    let active = store.path("review.active");
    let label = store.path("review.label");
    assert!(store.set(active, false.into()));
    assert!(store.set(label, UiValue::Str("Ready".into())));
    let mut ui = SceneBuilder::new(
        &source(
            "light",
            "sample_label",
            "MotionSamples(active: active_sample)",
        ),
        size,
    )
    .store(store)
    .reduced_motion(false)
    .mount();
    ui.pump(Duration::from_millis(600)).unwrap();
    assert!(ui.store.set(active, true.into()));
    let mut previous = 0;
    let mut frames = Vec::new();
    for ms in [0, 32, 64, 120, 200] {
        assert!(ui.store.set(label, UiValue::Str(format!("{ms} ms").into())));
        ui.pump(Duration::from_millis(ms - previous)).unwrap();
        frames.push(review_frame(&ui, size));
        previous = ms;
    }
    join_frames(&frames, true)
        .save_png(&dir.join("app-motion-filmstrip.png"))
        .unwrap();
}
