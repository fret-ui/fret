use std::path::PathBuf;

use fret_core::{InputEvent, semantics::SemanticsRole};
use fret_render::Color;
use fret_test::{Finder, FretTester, golden::CpuGoldenRenderer};

use super::{
    ScaleContext, assert_glyph_text, contains_ink, glyph_outline, glyphs_in, part_in, set_text_ink,
    settle, text_glyphs_with_clip, visual,
};
use crate::{
    craft_harness::{SceneBuilder, keyed, only, rects_overlap, required_text, save_capture},
    package_fixtures::{part, parts},
};

fn capture_panel(ui: &FretTester, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_P38_W2_PNG_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = CpuGoldenRenderer::default().capture(ui).unwrap().image;
        save_capture(&image, &dir.join(name));
    }
}

#[test]
fn asset_tile_truncate_caption_renders_single_line_ellipsis_without_mid_word_wrap() {
    const LABEL: &str = "vault-lighting.scene.ron";
    const SOURCE: &str = r#"@fret(1)
import { AssetTile, AssetGrid, StudioTokens } from "@fret_ui/studio"

export component Scene() {
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel, text_style: $StudioTokens.font.body) {
        AssetTile(label: "vault-lighting.scene.ron", truncate_caption: true)
        AssetGrid(truncate_caption: true, view_height: 200dp,
            assets: [{ id: 1u64, label: "vault-lighting.scene.ron" }])
    }
}
"#;
    for scale in [1.0, 2.0] {
        let mount = |source: &str| {
            SceneBuilder::new(source, [128, 480])
                .font_scale(scale)
                .mount()
        };
        let wrapped = mount(&SOURCE.replace("truncate_caption: true", "truncate_caption: false"));
        let mut ui = mount(SOURCE);
        capture_panel(&ui, &format!("asset-tile-{scale}x.png"));
        let button = Finder::Label(LABEL).and(Finder::Role(SemanticsRole::Button));
        assert_eq!(only(&ui, button), keyed(&ui, "tile"));
        for (key, red) in [("tile", 77), ("grid", 78)] {
            let caption = part_in(&ui, keyed(&ui, key), "caption");
            let row = ui.tree.parent(caption).unwrap();
            let tile = visual(&ui, ui.tree.parent(row).unwrap());
            let bounds = visual(&ui, caption);
            let multiline = part_in(&wrapped, keyed(&wrapped, key), "caption");
            assert!((tile.width - 112.0).abs() < 0.1, "{key} {tile:?}");
            assert!(
                bounds.height > 0.0 && bounds.height <= 18.0 * scale,
                "{bounds:?}"
            );
            assert!(visual(&wrapped, multiline).height >= 1.9 * bounds.height);
            let options = ui.tree.node_text_leaf_options(caption).unwrap();
            assert!(options.truncate);
            assert_eq!(options.max_lines.unwrap().get(), 1);

            let marker = Color::from_srgb8(red, 57, 145, 255);
            set_text_ink(&mut ui, caption, marker);
            settle(&mut ui);
            let mut outlines = ScaleContext::new();
            let mut glyphs = Vec::new();
            for (color, glyph, clip) in text_glyphs_with_clip(&ui) {
                if color == marker {
                    let ink = glyph_outline(&ui, &mut outlines, glyph);
                    for area in [tile, bounds, clip.expect("tile clip")] {
                        assert!(contains_ink(area, ink), "{key} {ink:?} outside {area:?}");
                    }
                    glyphs.push(glyph);
                }
            }
            assert!((2..LABEL.len()).contains(&glyphs.len()));
            assert!(glyphs.iter().all(|glyph| glyph.y == glyphs[0].y));
            assert_glyph_text(&ui, &glyphs[glyphs.len() - 1..], "…");
        }
    }
}

fn log_console(compact: bool, size: [u32; 2], scale: f32) -> FretTester {
    const SOURCE: &str = r#"@fret(1)
import { LogConsole, LogEntry } from "@fret_ui/studio"

export component Scene() {
    state query: String = ""
    state cleared: Bool = false
    let warning: LogEntry = { id: 2u64, level: .Warning, message: "Disk warning" }
    let entries: List<LogEntry> = cleared ? [] : query == "warn" ? [warning] : [
        { id: 1u64, message: "Ready" }, warning,
    ]
    col(w: 100vw, h: 100vh) {
        LogConsole(compact: true, h: 1fr, view_height: 1fr, rows: entries) {
            on search(value) => set query = value
            on clear => set cleared = true
        }
    }
}
"#;
    let source = SOURCE.replace("compact: true", &format!("compact: {compact}"));
    SceneBuilder::new(&source, size).font_scale(scale).mount()
}

fn assert_toolbar(ui: &FretTester, single_row: bool) -> f32 {
    let header = visual(ui, part(ui, "header"));
    let viewport = visual(ui, part(ui, "viewport"));
    let filters = visual(ui, part(ui, "filters"));
    let search = visual(ui, part(ui, "search"));
    assert!(filters.width > 0.0 && filters.height > 0.0);
    assert!(viewport.height > 0.0 && viewport.y >= header.y + header.height - 0.1);
    let mut controls = vec![
        (visual(ui, part(ui, "title")), "Output"),
        (search, "Search logs…"),
    ];
    for label in ["Info", "Warnings", "Errors", "Success"] {
        let name = format!("Show {label}");
        let toggle = only(
            ui,
            Finder::Label(&name).and(Finder::Role(SemanticsRole::CheckBox)),
        );
        controls.push((visual(ui, toggle), label));
    }
    let clear = only(
        ui,
        Finder::Label("Clear").and(Finder::Role(SemanticsRole::Button)),
    );
    controls.push((visual(ui, clear), "Clear"));
    let band = search.y + search.height * 0.5;
    let mut outlines = ScaleContext::new();
    for (index, &(rect, label)) in controls.iter().enumerate() {
        assert!(rect.width > 0.0 && rect.height > 0.0, "{rect:?}");
        assert!(rect.x >= -0.1 && rect.x + rect.width <= ui.viewport().size[0] + 0.1);
        assert!(
            rect.y >= header.y - 0.1 && rect.y + rect.height <= viewport.y + 0.1,
            "{rect:?} outside toolbar above {viewport:?}"
        );
        if single_row {
            assert!(
                rect.y <= band && band <= rect.y + rect.height,
                "{rect:?} misses {band}"
            );
        }
        for &(other, _) in &controls[..index] {
            assert!(
                !rects_overlap(rect, other, 0.1),
                "{rect:?} overlaps {other:?}"
            );
        }
        let glyphs: Vec<_> = glyphs_in(ui, rect).collect();
        assert_glyph_text(ui, &glyphs, label);
        for (glyph, ch) in glyphs.into_iter().zip(label.chars()) {
            if !ch.is_whitespace() {
                let ink = glyph_outline(ui, &mut outlines, glyph);
                assert!(
                    contains_ink(rect, ink),
                    "{label}/{ch} {ink:?} outside {rect:?}"
                );
            }
        }
    }
    viewport.y - header.y
}

fn exercise_console(ui: &mut FretTester) {
    assert_eq!(parts(ui, "message").count(), 2);
    let search = part(ui, "search");
    ui.click(&Finder::Id(search), true).unwrap();
    assert!(ui.dispatch(InputEvent::TextCommit("warn".into())).consumed);
    ui.pump_until_settled().unwrap();
    assert_eq!(part(ui, "message"), required_text(ui, "Disk warning"));
    let warning = Finder::Label("Show Warnings").and(Finder::Role(SemanticsRole::CheckBox));
    for count in [0, 1] {
        ui.click(&warning, true).unwrap();
        ui.pump_until_settled().unwrap();
        assert_eq!(parts(ui, "message").count(), count);
    }
    ui.click(
        &Finder::Label("Clear").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(parts(ui, "message").count(), 0);
    required_text(ui, "No entries");
}

#[test]
fn log_console_compact_merges_toolbar_into_single_row_and_preserves_filtering() {
    let mut standard = log_console(false, [880, 220], 1.0);
    let standard_height = assert_toolbar(&standard, false);
    let header = visual(&standard, part(&standard, "header"));
    assert!(visual(&standard, part(&standard, "search")).y >= header.y + header.height);
    exercise_console(&mut standard);
    for size in [[880, 220], [360, 200]] {
        for scale in [1.0, 2.0] {
            let mut ui = log_console(true, size, scale);
            capture_panel(&ui, &format!("log-console-{}-{scale}x.png", size[0]));
            let wide = size[0] == 880 && scale == 1.0;
            let height = assert_toolbar(&ui, wide);
            assert!(height <= 112.1, "{size:?} at {scale}x: {height}");
            if wide {
                assert!(height < standard_height);
                exercise_console(&mut ui);
            }
        }
    }
}
