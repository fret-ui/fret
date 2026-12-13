use std::time::Duration;

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers,
    layout::{Direction, ViewportMetrics},
    paint::PaintCache,
};
use fret_data::SurfaceEnvironment;
use fret_render::DrawList;
use fret_test::{FretTester, golden::GoldenTolerance};
use fret_tooling::oracle::OracleVerdict;

use super::fixtures::{
    assert_gpu_and_cpu_parity, capture_gpu, maybe_save_artifact, mount_dynamic_scene,
};

#[test]
fn gpu_dynamic_rtl_tabs_and_slider() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import "@fret_ui/app/components/tabs.fret" as tabs

import "@fret_ui/app/components/slider.fret" as sliders

export component Scene() {
    state active_tab: RowKey? = 18u64
    state volume: Number = 72
    col(w: 340px, h: 160px, direction: .rtl, bg: $AppTokens.surface.base, pad: 16px, gap: 14px) {
        tabs::Tabs(selected <=> active_tab, items: [
                { id: 18u64, label: "General", content: "RTL Tab 1" },
                { id: 19u64, label: "Display", content: "RTL Tab 2" },
                { id: 20u64, label: "Audio", content: "RTL Tab 3" },
            ])
        sliders::Slider(label: "Output Gain", value <=> volume, min: 0, max: 100, step: 1)
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [340, 160], 1.0, Direction::Rtl, |_| {});
    ui.pump(Duration::ZERO).unwrap();

    let image = assert_gpu_and_cpu_parity(
        "dynamic_rtl_tabs_and_slider",
        &mut ui,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 850,
        },
    );
    assert_eq!(image.size(), [340, 160]);
}

#[test]
fn gpu_dynamic_high_contrast_and_2x_text_scale() {
    let source = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import "@fret_ui/app/components/button.fret" as buttons

import "@fret_ui/app/components/switch.fret" as switches

import "@fret_ui/app/components/badge.fret" as badges

export component Scene() {
    state enabled: Bool = true
    col(w: 420px, h: 180px, bg: $AppTokens.surface.base, pad: 16px, gap: 12px) {
        row(gap: 10px, align_y: .center) {
            buttons::Button(label: "Confirm", variant: .Solid)
            badges::Badge(label: "Ready", tone: .Success)
        }
        switches::Switch(checked <=> enabled, label: "High Contrast Mode")
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [420, 180], 1.0, Direction::Ltr, |env| {
        *env = env.with_font_scale(2.0);
        env.high_contrast = true;
    });
    let _ = ui.dispatch(InputEvent::WindowFocus(true));
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Tab, Modifiers::default()),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();

    let image = assert_gpu_and_cpu_parity(
        "dynamic_high_contrast_2x_text",
        &mut ui,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 1200,
        },
    );
    assert_eq!(image.size(), [420, 180]);
}

#[test]
fn gpu_dynamic_150_fractional_dpi_controls() {
    let source = r#"@fret(1)

import { AppTokens, light } from "@fret_ui/app/themes/light.fret"

import "@fret_ui/app/components/button.fret" as buttons

import "@fret_ui/app/components/checkbox.fret" as checks

import "@fret_ui/app/components/badge.fret" as badges

import "@fret_ui/app/components/field.fret" as fields

export component Scene() {
    state checked: Bool? = true
    state query: String = "fret-wgpu"
    col(w: 320px, h: 192px, bg: $AppTokens.surface.base, pad: 14px, gap: 10px) {
        row(w: 100%, gap: 8px, align_y: .center) {
            buttons::Button(label: "Build", variant: .Solid)
            buttons::Button(label: "Cancel", variant: .Outline)
            badges::Badge(label: "150% DPI", tone: .Info)
        }
        checks::Checkbox(checked <=> checked, label: "Enable pixel snapping")
        fields::Input(label: "Target Crate", value <=> query)
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [320, 192], 1.5, Direction::Ltr, |_| {});
    ui.pump(Duration::ZERO).unwrap();

    let image = assert_gpu_and_cpu_parity(
        "dynamic_150_fractional_dpi",
        &mut ui,
        GoldenTolerance {
            max_channel_delta: 4,
            max_differing_pixels: 1800,
        },
    );
    assert_eq!(image.size(), [480, 288]);
}

fn painted_glyphs(ui: &mut FretTester, labels: &[&str], scale: f32) -> Vec<Vec<(u16, u16)>> {
    use fret_core::{
        paint::{extract_draw_list_unobserved, inspect_text_runs},
        text::TextLayoutCache,
    };

    let mut text = TextLayoutCache::new();
    *text.font_collection_mut() = ui.text_cache().font_collection().clone();
    let mut draw = DrawList::new();
    extract_draw_list_unobserved(
        &ui.tree,
        ui.root(),
        &mut text,
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    let mut runs = vec![Vec::new(); labels.len()];
    let mut nodes = vec![None; labels.len()];
    inspect_text_runs(
        &ui.tree,
        ui.root(),
        &mut text,
        &draw,
        1.0,
        |node, run, _| {
            let Some(fret_core::text::TextContent::Plain(value)) = ui.tree.text_content(node)
            else {
                return;
            };
            let index = if let Some(existing) = nodes.iter().position(|&n| n == Some(node)) {
                existing
            } else if let Some(slot) = labels
                .iter()
                .zip(&nodes)
                .position(|(label, slot)| *label == value && slot.is_none())
            {
                nodes[slot] = Some(node);
                slot
            } else {
                return;
            };
            runs[index].extend(
                run.glyphs
                    .iter()
                    .map(|glyph| (glyph.key.glyph_id, glyph.key.size_px_q4)),
            );
        },
    );
    for (label, run) in labels.iter().zip(&runs) {
        assert_eq!(
            run.len(),
            label.chars().count(),
            "{label}: expected every glyph"
        );
    }
    if scale == 2.0 {
        use fret_tooling::oracle::{TextScaleSample, inspect_text_scale_overlay_tail_glyphs};
        let sample =
            TextScaleSample::capture(&ui.tree, ui.root(), &mut text, &draw, 16.0 * scale, 1.0);
        for (label, node) in labels.iter().zip(nodes) {
            let finding = inspect_text_scale_overlay_tail_glyphs(&ui.tree, &sample, node.unwrap());
            assert_eq!(finding.verdict, OracleVerdict::Pass, "{label}: {finding:?}");
        }
    }
    runs
}

#[test]
fn gpu_numeric_readouts_keep_their_glyph_order_and_scale_live() {
    let game = r#"@fret(1)

import { GameTokens } from "@fret_ui/game/tokens.fret"

import { VitalBar } from "@fret_ui/game/components/combat_vitals.fret"

import { Scoreboard } from "@fret_ui/game/components/scoreboard.fret"

import { CompassBar } from "@fret_ui/hud_recipes/compass_bar.fret"

import { MinimapFrame } from "@fret_ui/hud_recipes/minimap_frame.fret"

import { ResourceBar } from "@fret_ui/hud_recipes/resource_bar.fret"

import { DialogBox } from "@fret_ui/hud_recipes/dialog_box.fret"

import { QuestTracker } from "@fret_ui/hud_recipes/quest_tracker.fret"

import { RadialWheel } from "@fret_ui/hud_recipes/radial_wheel.fret"

export component Scene() {
    row(w: 100%, h: 100%, pad: 20px, gap: 20px, bg: $GameTokens.curtain) {
        col(gap: 12px, w: 480px, align_x: .start) {
            VitalBar(current: 0.36, readout: "36 / 100", w: 390px)
            ResourceBar(label: "Stamina", readout: "27 / 50", w: 390px)
            CompassBar(heading: "NE 042°")
            MinimapFrame(coordinates: "E 128 · N 064 · 1x", w: 420px)
            Scoreboard(w: 480px)
        }
        col(gap: 12px, align_x: .start, w: 1fr) {
            DialogBox(speaker: "Navigator", line: "Return to the dock.")
            QuestTracker(quests: [{ id: 21u64, label: "Reach the dock", objectives: [{ id: 22u64, label: "Recover the key" }] }])
            RadialWheel(items: [{ id: "signal", label: "Signal" }, { id: "guard", label: "Guard" }])
        }
    }
}
"#;
    let app = r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { dark } from "@fret_ui/app/themes/dark.fret"

import { Pagination } from "@fret_ui/app/components/pagination.fret"

import { Carousel } from "@fret_ui/app/components/carousel.fret"

export component Scene() {
    state page: Int = 1
    col(w: 100%, h: 100%, pad: 20px, gap: 20px, bg: $AppTokens.surface.base, align_x: .start) {
        Pagination(page <=> page, page_count: 2)
        Carousel(page <=> page, slides: [{ id: 1, label: "First" }, { id: 2, label: "Second" }])
    }
}
"#;
    let studio = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes/dark.fret"

import { ColorField } from "@fret_ui/studio/components/property_row.fret"

import { LogConsole } from "@fret_ui/studio/components/log_console.fret"

import { TimelineEditor } from "@fret_ui/studio/components/timeline_editor.fret"

export component Scene() {
    col(w: 100%, h: 100%, pad: 20px, gap: 20px, bg: $StudioTokens.surface.base) {
        ColorField(hdr: true, exposure: "+1.50 EV", w: 480px)
        LogConsole(rows: [{ id: 1, time: "12:34:56.789", level: .Success, message: "Renderer initialized", repeats: 1234 }], filters: false)
        TimelineEditor(ruler: [{ id: "23", x: 48px, major: true, label: "01:23:45:12" }], h: 130px)
    }
}
"#;
    let app_readouts = ["1 / 2", "1 / 2"];
    for (name, source, viewport, labels) in [
        (
            "hud",
            game,
            [1040, 780],
            &[
                "36 / 100",
                "27 / 50",
                "NE 042°",
                "E 128 · N 064 · 1x",
                "K / D / A",
                "Callsign",
                "Navigator",
                "Return to the dock.",
                "Reach the dock",
                "Recover the key",
                "Signal",
            ][..],
        ),
        ("app", app, [580, 230], &app_readouts[..]),
        (
            "studio",
            studio,
            [960, 400],
            &["+1.50 EV", "01:23:45:12", "Success", "×1234"][..],
        ),
    ] {
        let mut ui = mount_dynamic_scene(source, viewport, 1.0, Direction::Ltr, |_| {});
        let size = [viewport[0] as f32, viewport[1] as f32];
        let baseline = painted_glyphs(&mut ui, labels, 1.0);
        ui.pump(Duration::ZERO).unwrap();
        let baseline_image = capture_gpu(&ui, viewport).unwrap().image;
        let environment = SurfaceEnvironment::new(ViewportMetrics::new(size), 1.0, 1.0);
        for (direction, factor) in [
            (Direction::Rtl, 1.0),
            (Direction::Rtl, 2.0),
            (Direction::Ltr, 2.0),
            (Direction::Ltr, 1.0),
        ] {
            let env = environment.with_font_scale(factor);
            ui.store.set_system_locale(
                Some(if direction.is_rtl() { "ar" } else { "en-US" }),
                direction,
            );
            ui.store.set_surface_environment(&ui.tree, ui.root(), env);
            ui.set_viewport(env.viewport);
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.root_direction(), direction);
            let scaled = painted_glyphs(&mut ui, labels, factor);
            for ((label, base), actual) in labels.iter().zip(&baseline).zip(&scaled) {
                for (&(glyph, ppem), &(actual_glyph, actual_ppem)) in base.iter().zip(actual) {
                    if name != "hud" || labels[..5].contains(label) {
                        assert_eq!(glyph, actual_glyph, "{label} {direction:?} {factor}x");
                    }
                    assert!(
                        (f32::from(actual_ppem) - factor * f32::from(ppem)).abs() <= 1.0,
                        "{label}: {actual_ppem} vs {ppem} at {factor}x"
                    );
                }
            }
            if factor == 2.0 && name == "studio" {
                painted_glyphs(&mut ui, &["12:34:56.789"], factor);
            }
            if name == "studio" {
                let severity = ui.tree.node_ids().find(|&node| {
                    matches!(ui.tree.text_content(node), Some(fret_core::text::TextContent::Plain(text)) if text == "Success")
                }).expect("success severity cell");
                let repeat = ui
                    .mounted()
                    .unwrap()
                    .live_nodes()
                    .find(|&node| ui.mounted().unwrap().part(node) == Some("repeats"))
                    .expect("LogConsole repeats part");
                let severity = ui.tree.bounds(severity).unwrap();
                let repeat = ui.tree.bounds(repeat).unwrap();
                assert!((severity.width - 58.0 * factor).abs() <= 1.0);
                assert!((repeat.width - 58.0 * factor).abs() <= 1.0);
                assert_eq!(repeat.x < severity.x, direction.is_rtl());
            }
            ui.pump(Duration::ZERO).unwrap();
            let image = capture_gpu(&ui, viewport).unwrap().image;
            if factor == 1.0 && !direction.is_rtl() {
                assert_eq!(image.bytes(), baseline_image.bytes(), "{name} 1x LTR reset");
            } else {
                assert_ne!(
                    image.bytes(),
                    baseline_image.bytes(),
                    "{name} {direction:?} {factor}x"
                );
            }
            if factor == 2.0 && direction.is_rtl() {
                maybe_save_artifact(&format!("z4c_{name}_rtl_2x"), &image);
            }
        }
    }
}
