#![cfg(feature = "registry-goldens")]

// The visual QA scenarios are shared by both runners. Select the pixel probes by
// test target so enabling registry-goldens never changes the CPU suite.
macro_rules! gpu_only {
    ($($tokens:tt)*) => { $($tokens)* };
}

macro_rules! cpu_only {
    ($($tokens:tt)*) => {};
}

#[path = "fixtures/app_shell.rs"]
mod app_shell;
#[path = "fixtures/code_editor.rs"]
mod code_editor;
#[path = "gpu_goldens/code_editor.rs"]
mod code_editor_pixels;
#[path = "gpu_goldens/compound_carousel.rs"]
mod compound_carousel;
#[path = "gpu_goldens/compound_choices.rs"]
mod compound_choices;
#[path = "gpu_goldens/compound_game_g1.rs"]
mod compound_game_g1;
#[path = "gpu_goldens/compound_game_g2.rs"]
mod compound_game_g2;
#[path = "gpu_goldens/compound_menus.rs"]
mod compound_menus;
#[path = "gpu_goldens/compound_overlays.rs"]
mod compound_overlays;
#[path = "gpu_goldens/compound_popovers.rs"]
mod compound_popovers;
#[path = "gpu_goldens/compound_sortable.rs"]
mod compound_sortable;
#[path = "gpu_goldens/compound_studio_s1.rs"]
mod compound_studio_s1;
#[path = "gpu_goldens/compound_studio_s2.rs"]
mod compound_studio_s2;
#[path = "gpu_goldens/compound_wave_d.rs"]
mod compound_wave_d;
#[path = "gpu_goldens/compound_wave_e1.rs"]
mod compound_wave_e1;
#[path = "gpu_goldens/compound_wave_e2.rs"]
mod compound_wave_e2;
#[path = "fixtures/craft_harness.rs"]
pub mod craft_harness;
#[path = "fixtures/date_range.rs"]
mod date_range;
#[path = "gpu_goldens/drawer_vaul.rs"]
mod drawer_vaul;
#[path = "fixtures/dynamic_scene.rs"]
mod dynamic_scene;
mod dynamic_state_goldens;
#[path = "registries/fixtures.rs"]
mod fixtures;
#[path = "registries/gallery.rs"]
mod gallery;
#[path = "gpu_goldens/game_hud.rs"]
mod game_hud;
#[path = "fixtures/grouped_choices.rs"]
mod grouped_choices;
#[path = "fixtures/inspector_color.rs"]
mod inspector_color;
#[path = "registries/outliner.rs"]
mod outliner;
#[path = "gpu_goldens/p87_app_collapse.rs"]
mod p87_app_collapse;
#[path = "fixtures/packages.rs"]
pub mod package_fixtures;
#[path = "registries/palette.rs"]
mod palette;
#[path = "pixel_goldens/fixture.rs"]
mod pixel_fixture;
#[path = "pixel_goldens/gpu.rs"]
mod pixel_goldens;
#[path = "gpu_goldens/plan79_virtual_dynamic.rs"]
mod plan79_virtual_dynamic;
#[path = "gpu_goldens/plan80_motion_tactile.rs"]
mod plan80_motion_tactile;
#[path = "gpu_goldens/plan83_chords_kbd.rs"]
mod plan83_chords_kbd;
#[path = "gpu_goldens/registries.rs"]
mod registry_goldens;
#[path = "gpu_goldens/rendering_primitives.rs"]
mod rendering_primitives;
#[path = "gpu_goldens/scroll_feedback.rs"]
mod scroll_feedback;
#[path = "gpu_goldens/ux_ratchets.rs"]
mod ux_ratchets;
#[path = "registries/visual_qa/mod.rs"]
mod visual_qa;
#[path = "w2b_kit_goldens/mod.rs"]
mod w2b_kit_goldens;

use std::sync::{Mutex, MutexGuard, OnceLock};

use fret_test::{
    FretTester,
    golden::{Capture, GoldenError, GoldenRenderer},
};

// libtest shares the device and atlas across ordinary captures. Tests with custom
// bindings or cold-atlas assertions keep an isolated renderer.
fn gpu_renderer() -> MutexGuard<'static, GoldenRenderer> {
    static RENDERER: OnceLock<Mutex<GoldenRenderer>> = OnceLock::new();
    RENDERER
        .get_or_init(|| Mutex::new(GoldenRenderer::new().expect("goldens require a GPU adapter")))
        .lock()
        .expect("lock the golden renderer")
}

fn capture_gpu(ui: &FretTester, size: [u32; 2]) -> Result<Capture, GoldenError> {
    gpu_renderer().capture(ui, size)
}

#[test]
fn app_shell_gpu() {
    use craft_harness::{required_text, save_fixture_capture};
    use fret_core::{ShortcutPlatform, layout::Direction};

    for (case, theme, direction) in [
        ("light", "light", Direction::Ltr),
        ("dark", "dark", Direction::Ltr),
        ("high-contrast", "high_contrast", Direction::Ltr),
        ("rtl", "light", Direction::Rtl),
    ] {
        for (mode, collapsed, platform, label) in [
            (
                "expanded-control",
                false,
                ShortcutPlatform::Control,
                "Ctrl+K",
            ),
            ("rail-macos", true, ShortcutPlatform::MacOs, "⌘K"),
        ] {
            let ui = app_shell::mount(theme, direction, 1.0, collapsed, platform);
            required_text(&ui, label);
            let capture = capture_gpu(&ui, app_shell::SIZE).unwrap();
            let adapter = &capture.adapter;
            eprintln!(
                "App shell {case} {mode}: {} ({:?}, {:?})",
                adapter.name, adapter.backend, adapter.device_type
            );
            assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
            save_fixture_capture(&capture.image, &format!("app-shell-{case}-{mode}.png"));
        }
    }
}

#[test]
fn grouped_choices_gpu() {
    use craft_harness::save_fixture_capture;
    use fret_core::layout::Direction;

    for theme in ["light", "dark", "high_contrast"] {
        let ui = grouped_choices::mount(theme, Direction::Ltr, 1.0);
        let capture = capture_gpu(&ui, grouped_choices::SIZE).unwrap();
        let adapter = &capture.adapter;
        eprintln!(
            "Grouped choices: {} ({:?}, {:?})",
            adapter.name, adapter.backend, adapter.device_type
        );
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        save_fixture_capture(&capture.image, &format!("grouped-choices-{theme}.png"));
    }
}

// Keep the registry golden tests addressable by their existing exact names.

#[test]
fn app_goldens_use_srgb_without_missing_glyphs() {
    registry_goldens::app_goldens_use_srgb_without_missing_glyphs();
}

#[test]
fn app_checkbox_states_and_toast_dismiss_render_visible_strokes() {
    registry_goldens::app_checkbox_states_and_toast_dismiss_render_visible_strokes();
}

#[test]
fn dual_registry_goldens_keep_both_palettes_in_the_same_surface() {
    registry_goldens::dual_registry_goldens_keep_both_palettes_in_the_same_surface();
}

#[test]
fn studio_goldens_use_srgb() {
    registry_goldens::studio_goldens_use_srgb();
}

#[test]
fn tool_strip_desktop() {
    use craft_harness::{SceneBuilder, required_bounds, save_fixture_capture};
    use fret_core::semantics::SemanticsRole;
    use fret_test::{Finder, golden::RgbaImage};
    use std::time::Duration;
    const SIZE: [u32; 2] = [704, 202];
    const SOURCE: &str = r#"@fret(1)
import { ToolStrip, ToolItem, primary_shortcut } from "@fret_ui/studio"
import { StudioTokens, studio_dark, studio_high_contrast } from "@fret_ui/studio/themes"
import { Icons } from "@fret_ui/icons"
export component Scene() {
    let actions: List<ToolItem> = [
        {id: 1u64, label: "Open", icon: $Icons.folder_open, shortcut: primary_shortcut("O", false), checked: null},
        {id: 2u64, label: "Copy", icon: $Icons.copy, shortcut: primary_shortcut("C", false), checked: null},
        {id: 3u64, label: "Select", icon: $Icons.check, shortcut: "Q", checked: true},
        {id: 4u64, label: "Move", icon: $Icons.arrow_right, shortcut: "W", checked: false},
        {id: 5u64, label: "Rotate", icon: $Icons.refresh, shortcut: "E", checked: false},
        {id: 6u64, label: "Play", icon: $Icons.play, shortcut: "F5", checked: null},
    ]
    col(w: 704px, h: 202px, pad: 20dp, gap: 14dp, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary, font_size: 0.875rem) @theme(apply: THEME) {
        text("HEADING", font_weight: 600, selectable: false)
        ToolStrip(tools: actions, separator_before: [3u64, 6u64], label: "Main tools")
        ToolStrip(tools: actions, separator_before: [3u64, 6u64], label: "Compact tools", compact: true)
    }
}
"#;
    let mut pixels = Vec::new();
    for (theme, heading) in [
        ("studio_dark", "Dark"),
        ("studio_high_contrast", "High contrast"),
    ] {
        let source = SOURCE.replace("THEME", theme).replace("HEADING", heading);
        let mut ui = SceneBuilder::new(&source, SIZE).mount();
        let mut copy = ui.find_all(&Finder::Label("Copy").and(Finder::Role(SemanticsRole::Button)));
        assert_eq!(copy.len(), 2);
        copy.sort_by(|&a, &b| {
            required_bounds(&ui, a)
                .y
                .total_cmp(&required_bounds(&ui, b).y)
        });
        let compact = required_bounds(&ui, copy[1]);
        assert!(
            compact.width >= 32.
                && compact.height >= 32.
                && compact.width < required_bounds(&ui, copy[0]).width,
            "{compact:?}"
        );
        ui.hover(&Finder::Id(copy[1]), true).unwrap();
        for ms in [16, 500, 120] {
            ui.pump(Duration::from_millis(ms)).unwrap();
        }
        assert_eq!(ui.tree.surface_layers(ui.root()).count(), 1);
        let capture = capture_gpu(&ui, SIZE).unwrap();
        use craft_harness::{contrast_ratio, pixel_luminance};
        let luminance = |x, y| pixel_luminance(capture.image.pixel(x, y).unwrap());
        let panel = luminance(10, 100);
        for label in ["Select", "Play", "Open"] {
            let controls =
                ui.find_all(&Finder::Label(label).and(Finder::Role(SemanticsRole::Button)));
            assert_eq!(controls.len(), 2);
            for node in controls {
                let rect = required_bounds(&ui, node);
                let x = rect.x.round() as u32;
                let y = (rect.y + rect.height * 0.5).round() as u32;
                if label != "Open" {
                    // Exclude both button borders. High contrast keeps a 3:1 stroke while
                    // standard Studio dark uses a quiet neutral hairline separator.
                    let min_sep = if theme == "studio_high_contrast" {
                        3.0
                    } else {
                        1.12
                    };
                    for row in y - 9..y + 9 {
                        assert!(
                            (x - 11..x - 6)
                                .any(|col| contrast_ratio(luminance(col, row), panel) >= min_sep),
                            "{theme} {label} separator at {x}, {row}"
                        );
                    }
                } else if theme == "studio_high_contrast" {
                    let border = luminance(x, y);
                    assert!(contrast_ratio(border, panel) >= 3.);
                    assert!(contrast_ratio(border, luminance(x + 3, y)) >= 3.);
                }
            }
        }
        assert!(
            capture
                .image
                .pixel(700, 198)
                .is_some_and(|p| p[3] == 255 && p[0] > 0)
        );
        assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
        pixels.extend_from_slice(capture.image.bytes());
    }
    let image = RgbaImage::from_rgba8([SIZE[0], SIZE[1] * 2], pixels).unwrap();
    save_fixture_capture(&image, "tool-strip.png");
}

#[test]
fn tool_strip_layout_matrix() {
    use craft_harness::{SceneBuilder, required_bounds, save_fixture_capture};
    use fret_core::{Direction, semantics::SemanticsRole};
    use fret_test::Finder;
    use std::time::Duration;
    const SOURCE: &str = r#"@fret(1)
import { ToolStrip } from "@fret_ui/studio"
import { StudioTokens, studio_dark } from "@fret_ui/studio/themes"
import { Icons } from "@fret_ui/icons"
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 12dp, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary, font_size: 0.875rem) @theme(apply: studio_dark) {
        ToolStrip(vertical: VERTICAL, separator_before: BOUNDARIES, tools: [
            {id: 1u64, label: "Save", icon: $Icons.file, shortcut: "Ctrl+S", checked: null},
            {id: 2u64, label: "Undo", icon: $Icons.arrow_left, shortcut: "Ctrl+Z", checked: null},
            {id: 3u64, label: "Redo", icon: $Icons.arrow_right, shortcut: "", checked: null},
        ])
    }
}
"#;
    for (file, size, rtl, scale, vertical) in [
        ("tool-strip-2x.png", [460, 180], false, 2., false),
        ("tool-strip-rtl.png", [460, 120], true, 1., false),
        ("tool-strip-vertical.png", [128, 230], false, 1., true),
    ] {
        let mut source = SOURCE.replace("VERTICAL", if vertical { "true" } else { "false" });
        if vertical {
            source = source.replace(r#"shortcut: """#, r#"shortcut: "Ctrl+Shift+Z""#);
        }
        let build = |list| {
            SceneBuilder::new(&source.replace("BOUNDARIES", list), size)
                .direction(if rtl { Direction::Rtl } else { Direction::Ltr })
                .font_scale(scale)
                .mount()
        };
        let buttons = |ui: &FretTester| {
            ["Save", "Undo", "Redo"].map(|label| {
                let nodes =
                    ui.find_all(&Finder::Label(label).and(Finder::Role(SemanticsRole::Button)));
                assert_eq!(nodes.len(), 1);
                nodes[0]
            })
        };
        let mut ui = build("[1u64, 2u64, 2u64, 1u64, 2u64]");
        let clean = build("[2u64]");
        let ids = buttons(&ui);
        let rects = ids.map(|id| required_bounds(&ui, id));
        assert_eq!(rects, buttons(&clean).map(|id| required_bounds(&clean, id)));
        let [save, undo, redo] = rects;
        if vertical {
            assert!(save.y < undo.y && undo.y < redo.y);
        }
        if rtl {
            assert!(save.x > undo.x && undo.x > redo.x);
        }
        for rect in rects {
            assert!(
                rect.x >= 0.
                    && rect.x + rect.width <= size[0] as f32
                    && rect.y + rect.height <= size[1] as f32,
                "{file} {rect:?}"
            );
        }
        let mut shortcuts = 0;
        for node in ui.mounted().unwrap().live_nodes() {
            if let Some(text) = ui.tree.text_content(node) {
                if text.as_str().starts_with("Ctrl+") {
                    assert_eq!(ui.tree.resolved_layout_direction(node), Direction::Ltr);
                    if ui.tree.is_painted(node) {
                        shortcuts += 1;
                    }
                }
                if text.as_str() == "Save" && ui.tree.is_available(node) {
                    let label = required_bounds(&ui, node);
                    assert!(
                        label.height <= save.height && label.width >= 25. * scale,
                        "{file} {label:?}"
                    );
                }
            }
        }
        assert_eq!(shortcuts, if rtl { 2 } else { 0 }, "{file}");
        ui.hover(&Finder::Id(ids[if vertical { 2 } else { 0 }]), true)
            .unwrap();
        for ms in [16, 500, 120] {
            ui.pump(Duration::from_millis(ms)).unwrap();
        }
        let hint = ui.tree.surface_layers(ui.root()).next().unwrap();
        let bounds = required_bounds(&ui, hint.root);
        assert!(
            bounds.x >= 0. && bounds.x + bounds.width <= size[0] as f32,
            "{file} {bounds:?}"
        );
        if vertical {
            assert!(
                bounds.y >= redo.y + redo.height && bounds.height > 40.,
                "{bounds:?}"
            );
        }
        for &node in ui.tree.children(hint.root) {
            let text = required_bounds(&ui, node);
            assert!(
                text.width <= bounds.width && text.height <= bounds.height,
                "{file} {text:?} {bounds:?}"
            );
            if ui
                .tree
                .text_content(node)
                .is_some_and(|v| v.as_str() == "Ctrl+S")
            {
                assert_eq!(ui.tree.resolved_layout_direction(node), Direction::Ltr);
            }
        }
        let capture = capture_gpu(&ui, size).unwrap();
        save_fixture_capture(&capture.image, file);
    }
}

#[path = "fixtures/enterprise_dashboard.rs"]
mod enterprise_dashboard;
