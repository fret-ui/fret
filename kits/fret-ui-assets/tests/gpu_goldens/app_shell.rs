use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use fret_core::{KeyCode, SeatId, ShortcutPlatform, layout::Direction, semantics::SemanticsRole};
use fret_test::{Finder, FretTester};

use crate::{
    app_shell::{SIZE, mount},
    capture_gpu,
    craft_harness::{
        assert_drawlist_text_contrast_with_required, assert_layout_with_truncation_allowlist,
        key_down, keyed, only, required_bounds, required_text, save_capture,
    },
};

fn button(label: &str) -> Finder<'_> {
    Finder::Role(SemanticsRole::Button).and(Finder::Label(label))
}

fn capture(ui: &mut FretTester, name: &str, output: Option<&Path>) {
    ui.pump(Duration::from_millis(200)).unwrap();
    let glyphs = ui.draw_list().glyphs();
    assert!(
        !glyphs.is_empty() && glyphs.iter().all(|glyph| glyph.key.glyph_id != 0),
        "{name} missing glyphs"
    );
    let capture = capture_gpu(ui, SIZE).unwrap();
    assert!(capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0);
    eprintln!(
        "{name} on {} ({:?})",
        capture.adapter.name, capture.adapter.backend
    );
    if let Some(dir) = output {
        save_capture(&capture.image, &dir.join(format!("app-shell-{name}.png")));
    }
    assert_layout_with_truncation_allowlist(ui, SIZE, 1.0, name, &[]);
}

fn focus_rail_hint(ui: &mut FretTester) {
    key_down(ui, KeyCode::Tab);
    let item = only(ui, button("Settings"));
    assert!(
        ui.tree
            .navigate_focus_for_seat(ui.root(), SeatId::PRIMARY, item)
    );
    let rail = ui.store.path("rail");
    assert!(ui.store.set(rail, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(600)).unwrap();
    let hint = only(
        ui,
        Finder::Role(SemanticsRole::Tooltip).and(Finder::Label("Settings")),
    );
    let bounds = required_bounds(ui, hint);
    assert!(bounds.width > bounds.height, "wrapped tooltip {bounds:?}");
}

#[test]
fn inset() {
    let output = output_dir();
    for (case, theme, direction) in [
        ("light", "light", Direction::Ltr),
        ("dark", "dark", Direction::Ltr),
        ("high-contrast", "high_contrast", Direction::Ltr),
        ("rtl", "light", Direction::Rtl),
    ] {
        let mut ui = mount(theme, direction, 1.0, false, ShortcutPlatform::Control);
        let high_contrast = theme == "high_contrast";
        for (mode, toggle) in [
            ("inset", "Default"),
            ("default", "Inset"),
            ("rail", "Default"),
        ] {
            if mode == "rail" {
                focus_rail_hint(&mut ui);
            }
            let name = format!("{mode}-{case}");
            capture(&mut ui, &name, output.as_deref());
            required_text(&ui, toggle);
            if mode != "default" {
                let canvas = keyed(&ui, "app_sidebar_canvas");
                let style = ui.tree.style(canvas).unwrap();
                let layers = style.decoration.map_or(0, |paint| paint.shadows.len());
                assert_eq!(
                    layers, 0,
                    "{name}: Nova inset canvas uses ring-1 without resting shadows"
                );
                assert!(
                    style.border_width >= 1.0 && style.border_color.a > 0.0,
                    "{name}"
                );
                assert_eq!(required_bounds(&ui, canvas).y, 8.0, "{name}");
            }
            assert_drawlist_text_contrast_with_required(
                &mut ui,
                SIZE,
                &name,
                high_contrast,
                16.0,
                &["Project files", "Documents", "Release notes", "Details"],
            );
            if mode != "rail" {
                ui.click(&button(toggle), true).unwrap();
                ui.pump(Duration::ZERO).unwrap();
            }
        }
    }
}

#[test]
fn workbench() {
    let output = output_dir();
    let mut ui = mount(
        "dark",
        Direction::Ltr,
        1.0,
        false,
        ShortcutPlatform::Control,
    );
    ui.click(&button("Brief"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    required_text(&ui, "Project brief");
    required_text(&ui, "Luca Rossi");
    ui.click(&Finder::Key("command_palette_trigger"), true)
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    capture(&mut ui, "commands-dark", output.as_deref());
    required_bounds(&ui, keyed(&ui, "command_palette_panel"));
    key_down(&mut ui, KeyCode::Escape);
    ui.pump(Duration::from_millis(200)).unwrap();
    ui.click(&button("Settings"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui.click(&button("Save changes"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    capture(&mut ui, "settings-dark", output.as_deref());
    required_text(&ui, "Release date");
    required_text(&ui, "Reviewer saved");
    assert_drawlist_text_contrast_with_required(
        &mut ui,
        SIZE,
        "settings-dark",
        false,
        16.0,
        &["Release date", "Reviewer saved"],
    );
}

fn output_dir() -> Option<PathBuf> {
    let output = std::env::var_os("FRET_P69_OUT_DIR").map(PathBuf::from);
    if let Some(dir) = &output {
        std::fs::create_dir_all(dir).unwrap();
    }
    output
}
