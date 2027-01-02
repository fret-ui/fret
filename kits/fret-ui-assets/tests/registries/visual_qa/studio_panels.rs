use std::path::PathBuf;

use fret_core::{InputEvent, layout::Direction, semantics::SemanticsRole};
use fret_render::Color;
use fret_test::{
    Finder, FretTester,
    golden::{CpuGoldenRenderer, RgbaImage},
};

use super::{
    ScaleContext, assert_glyph_text, contains_ink, glyph_outline, glyphs_in, part_in, set_text_ink,
    settle, text_glyphs_with_clip, visual,
};
use crate::{
    craft_harness::{
        CraftMatrix, SceneBuilder, keyed, only, rects_overlap, required_bounds, required_text,
        save_capture,
    },
    package_fixtures::{part, parts},
};

fn capture_panel(ui: &FretTester, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_P38_W2_PNG_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = CpuGoldenRenderer::default()
            .capture(ui)
            .unwrap()
            .into_image();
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
        assert!(rect.x >= -0.1 && rect.x + rect.width <= ui.viewport().size()[0] + 0.1);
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
    let title = visual(&standard, part(&standard, "title"));
    let filters = visual(&standard, part(&standard, "filters"));
    assert!(filters.y >= title.y + title.height - 0.1);
    assert!(visual(&standard, part(&standard, "search")).y >= title.y + title.height - 0.1);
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

#[test]
fn log_console_compact_narrow_dock_at_double_text_scale_avoids_horizontal_overflow() {
    let ui = log_console(true, [160, 320], 2.0);
    let header = visual(&ui, part(&ui, "header"));
    let filters = visual(&ui, part(&ui, "filters"));
    let search = visual(&ui, part(&ui, "search"));
    let viewport = visual(&ui, part(&ui, "viewport"));
    assert!(
        header.width > 0.0 && header.x >= -0.1 && header.x + header.width <= 160.1,
        "{header:?}"
    );
    assert!(
        filters.width > 0.0 && filters.x >= -0.1 && filters.x + filters.width <= 160.1,
        "{filters:?}"
    );
    assert!(
        search.width > 0.0 && search.x >= -0.1 && search.x + search.width <= 160.1,
        "{search:?}"
    );
    assert!(
        viewport.height > 0.0 && viewport.y >= header.y + header.height - 0.1,
        "{header:?} vs {viewport:?}"
    );
    assert!(
        search.y + search.height <= viewport.y + 0.1,
        "{search:?} overlaps {viewport:?}"
    );
    for label in ["Info", "Warnings", "Errors", "Success"] {
        let name = format!("Show {label}");
        let toggle = only(
            &ui,
            Finder::Label(&name).and(Finder::Role(SemanticsRole::CheckBox)),
        );
        let rect = visual(&ui, toggle);
        assert!(
            rect.width > 0.0 && rect.x >= -0.1 && rect.x + rect.width <= 160.1,
            "{label} {rect:?}"
        );
        assert!(
            rect.y + rect.height <= viewport.y + 0.1,
            "{label} {rect:?} overlaps {viewport:?}"
        );
    }
}

#[test]
fn log_console_narrow_content_stays_inside_the_viewport() {
    const SOURCE: &str = r#"@fret(1)
import { LogConsole } from "@fret_ui/studio"

export component Scene() {
    col(w: 100vw, h: 100vh) {
        LogConsole(compact: true, filters: false, h: 1fr, view_height: 1fr, rows: [{
            id: 1u64, time: "12:34:56", level: .Warning, repeats: 42,
            message: "Could not load the lighting profile for the current scene.",
            detail: "Missing file in assets/environments/observatory/lighting.json",
        }])
    }
}
"#;
    let cases = CraftMatrix::product(
        &[[180, 640], [200, 640], [240, 640]],
        &[Direction::Ltr, Direction::Rtl],
        &[1.0, 2.0],
    );
    let capture_dir = std::env::var_os("FRET_CAPTURE_P45_STUDIO_PNG_DIR").map(PathBuf::from);
    let mut captures = Vec::new();
    CraftMatrix::new(&cases).run(
        &[
            ("compact", (true, false)),
            ("standard", (false, false)),
            ("compact with filters", (true, true)),
            ("standard with filters", (false, true)),
        ],
        |_, (compact, filters)| {
            SOURCE.replace(
                "compact: true, filters: false",
                &format!("compact: {compact}, filters: {filters}"),
            )
        },
        |&(compact, filters), case, ui, context| {
            let viewport = required_bounds(&ui, part(&ui, "viewport"));
            assert!(
                viewport.x >= -0.1 && viewport.x + viewport.width <= case.viewport[0] as f32 + 0.1,
                "{context}: {viewport:?}"
            );
            let check = |node, name: &str| {
                let rect = required_bounds(&ui, node);
                assert!(
                    rect.x >= viewport.x - 0.1
                        && rect.x + rect.width <= viewport.x + viewport.width + 0.1,
                    "{context}: {name} {rect:?} outside {viewport:?}"
                );
            };
            for name in [
                "header", "title", "entry", "time", "severity", "message", "detail", "repeats",
            ] {
                check(part(&ui, name), name);
            }
            let control =
                |label: &str, role| only(&ui, Finder::Label(label).and(Finder::Role(role)));
            check(control("Clear", SemanticsRole::Button), "Clear");
            check(required_text(&ui, "Clear"), "Clear caption");
            if filters {
                for name in ["filters", "search"] {
                    check(part(&ui, name), name);
                }
                for label in ["Info", "Warnings", "Errors", "Success"] {
                    check(
                        control(&format!("Show {label}"), SemanticsRole::CheckBox),
                        label,
                    );
                    check(required_text(&ui, label), label);
                }
            }
            if capture_dir.is_some()
                && compact
                && !filters
                && case.viewport[0] == 180
                && case.text_scale == 2.0
            {
                captures.push(
                    CpuGoldenRenderer::default()
                        .capture(&ui)
                        .unwrap()
                        .into_image(),
                );
            }
        },
    );
    if let Some(dir) = capture_dir {
        std::fs::create_dir_all(&dir).unwrap();
        let [ltr, rtl] = captures.as_slice() else {
            panic!("expected both text directions")
        };
        let [width, height] = ltr.size();
        let stride = width as usize * 4;
        let mut pixels = Vec::with_capacity(ltr.bytes().len() * 2);
        for (left, right) in ltr
            .bytes()
            .chunks_exact(stride)
            .zip(rtl.bytes().chunks_exact(stride))
        {
            pixels.extend_from_slice(left);
            pixels.extend_from_slice(right);
        }
        let image = RgbaImage::from_rgba8([width * 2, height], pixels).unwrap();
        save_capture(&image, &dir.join("logconsole-narrow-180dp-2x.png"));
    }
}

#[test]
fn log_console_compact_with_tall_tools_pushes_viewport_down_without_overlap() {
    const SOURCE: &str = r#"@fret(1)
import { LogConsole, touch } from "@fret_ui/studio"

export component Scene() {
    col(w: 100vw, h: 100vh) @theme(apply: touch) {
        LogConsole(
            compact: true,
            h: 1fr,
            view_height: 1fr,
            rows: [{ id: 1u64, message: "Ready" }],
        ) {
            fill tools {
                button(
                    w: 100%,
                    h: 72dp,
                    key: "tall_tool",
                    align_y: .center,
                    a11y_label: "Export logs",
                ) {
                    text("Export logs", selectable: false)
                }
            }
        }
    }
}
"#;
    let ui = SceneBuilder::new(SOURCE, [320, 420]).mount();
    let header = visual(&ui, part(&ui, "header"));
    let tool = visual(&ui, keyed(&ui, "tall_tool"));
    let filters = visual(&ui, part(&ui, "filters"));
    let viewport = visual(&ui, part(&ui, "viewport"));
    assert!(header.height > 112.0, "{header:?}");
    assert!(tool.height >= 71.9, "{tool:?}");
    assert!(viewport.height > 0.0, "{viewport:?}");
    assert!(
        header.y + header.height <= viewport.y + 0.1,
        "{header:?} overlaps {viewport:?}"
    );
    assert!(
        tool.y + tool.height <= viewport.y + 0.1,
        "{tool:?} overlaps {viewport:?}"
    );
    assert!(
        filters.y + filters.height <= viewport.y + 0.1,
        "{filters:?} overlaps {viewport:?}"
    );
    assert!(!rects_overlap(header, viewport, 0.1));
    assert!(!rects_overlap(tool, viewport, 0.1));
    assert!(!rects_overlap(filters, viewport, 0.1));
}

#[test]
fn log_console_toggling_compact_preserves_search_focus_and_node_identity() {
    const SOURCE: &str = r#"@fret(1)
import { LogConsole } from "@fret_ui/studio"

extern compact_mode: Bool = "compact"

export component Scene() {
    col(w: 100vw, h: 100vh) {
        LogConsole(
            compact: compact_mode,
            h: 1fr,
            view_height: 1fr,
            rows: [{ id: 1u64, message: "Ready" }],
        )
    }
}
"#;
    let mut store = fret_data::DataStore::new();
    let compact = store.path("compact");
    assert!(store.set(compact, false.into()));
    let mut ui = SceneBuilder::new(SOURCE, [880, 220]).store(store).mount();
    let search = part(&ui, "search");
    let occupant = ui.tree.occupant_id(search);
    ui.click(&Finder::Id(search), true).unwrap();
    assert!(ui.dispatch(InputEvent::TextCommit("warn".into())).consumed);
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.focused(), Some(search));
    assert_eq!(ui.tree.text_edit(search).unwrap().draft(), "warn");

    for next in [true, false] {
        assert!(ui.store.set(compact, next.into()));
        ui.pump_until_settled().unwrap();
        assert_eq!(part(&ui, "search"), search);
        assert_eq!(ui.tree.occupant_id(search), occupant);
        assert_eq!(ui.tree.focused(), Some(search));
        assert_eq!(ui.tree.text_edit(search).unwrap().draft(), "warn");
    }
}

#[test]
fn virtual_asset_grid_forwards_truncate_caption_to_virtual_rows_slot() {
    const SOURCE: &str = r#"@fret(1)
import { AssetGrid, AssetTile, StudioTokens } from "@fret_ui/studio"

export component Scene() {
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel, text_style: $StudioTokens.font.body) {
        AssetGrid(
            virtualized: true,
            truncate_caption: true,
            view_height: 160dp,
            content_height: 110dp,
        ) {
            fill virtual_rows(truncate_caption: single_line) {
                row(w: 1fr, h: 100dp) {
                    AssetTile(
                        asset_key: 1u64,
                        label: "vault-lighting.scene.ron",
                        truncate_caption: single_line,
                    ) @wire(headless::Listbox::Option) as part option = option
                }
            }
        }
        AssetGrid(
            virtualized: true,
            multiple: true,
            truncate_caption: false,
            view_height: 160dp,
            content_height: 110dp,
        ) {
            fill virtual_rows {
                row(w: 1fr, h: 100dp) {
                    AssetTile(asset_key: 2u64, label: "legacy-caller.scene.ron")
                        @wire(headless::Listbox::Option) as part option = option
                }
            }
        }
    }
}
"#;
    let ui = SceneBuilder::new(SOURCE, [160, 420]).mount();
    let truncated_tile = only(
        &ui,
        Finder::Label("vault-lighting.scene.ron").and(Finder::Key("tile")),
    );
    let caption = part_in(&ui, truncated_tile, "caption");
    let options = ui.tree.node_text_leaf_options(caption).unwrap();
    assert!(options.truncate);
    assert_eq!(options.max_lines.unwrap().get(), 1);
    let bounds = visual(&ui, caption);
    assert!(bounds.height > 0.0 && bounds.height <= 18.0, "{bounds:?}");

    let legacy_tile = only(
        &ui,
        Finder::Label("legacy-caller.scene.ron").and(Finder::Key("tile")),
    );
    let legacy_caption = part_in(&ui, legacy_tile, "caption");
    assert!(ui.tree.node_text_leaf_options(legacy_caption).is_none());
}

fn workspace_image(ui: &FretTester) -> RgbaImage {
    cpu_only! { let image = CpuGoldenRenderer::default().capture(ui).unwrap().into_image(); }
    gpu_only! {
        let size = ui.viewport().size().map(|size| size as u32);
        let image = crate::capture_gpu(ui, size).unwrap().image;
    }
    image
}

fn workspace_capture(ui: &FretTester, name: &str) {
    let image = workspace_image(ui);
    if let Some(dir) = std::env::var_os("FRET_STUDIO_CAPTURE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        save_capture(&image, &dir.join(format!("{name}.png")));
    }
}

fn workspace_scene(body: &str, size: [u32; 2], theme: &str) -> FretTester {
    let src = format!(
        r#"@fret(1)
import "@fret_ui/studio"
import {{ Icons }} from "@fret_ui/icons"
export component Scene() {{
 col(w: 100vw,h: 100vh,bg: $StudioTokens.surface.panel,color: $StudioTokens.text.primary,text_style: $StudioTokens.font.body,gap: 8dp) @theme(apply: {theme}) {{ {body} }}
}}"#
    );
    SceneBuilder::new(&src, size).reduced_motion(true).mount()
}

#[test]
fn workspace_log_details_both_toolbar_densities() {
    for compact in [false, true] {
        let body=r#"LogConsole(compact: COMPACT,view_height: 222dp,selected: 2u64,details_open: true,metadata: [{},{category: "Renderer",stack_trace: "Scene::load → Material::resolve"}],rows: [
 {id: 1u64,time: "14:26:02",message: "Loading scene"},
 {id: 2u64,time: "14:26:04",level: .Warning,message: "Missing texture on material Brass"},
 {id: 3u64,time: "14:26:05",level: .Success,message: "Loaded 42 objects"}])"#.replace("COMPACT",&compact.to_string());
        let ui = workspace_scene(&body, [720, if compact { 256 } else { 296 }], "studio_dark");
        workspace_capture(
            &ui,
            if compact {
                "log-compact"
            } else {
                "log-standard"
            },
        );
        assert!(
            visual(&ui, required_text(&ui, "Scene::load → Material::resolve")).y
                > visual(&ui, required_text(&ui, "Loaded 42 objects")).y
        );
    }
}

#[test]
fn workspace_table_column_popup() {
    let mut ui = workspace_scene(
        r#"DataTable(filters: [{id: 1u64,label: "Type = Mesh"},{id: 2u64,label: "Visible"}],columns_open: true,
 column_options: [{id: 1u64,label: "Asset",width: 240.0},{id: 2u64,label: "Triangles",width: 120.0},{id: 3u64,label: "Material",width: 160.0,visible: false}],
 columns: [{id: 1u64,label: "Asset"},{id: 2u64,label: "Triangles",numeric: true}],
 rows: [{id: 1u64,cells: [{id: 1u64,label: "Telescope"},{id: 2u64,label: "21,740",numeric: true}]},{id: 2u64,cells: [{id: 1u64,label: "Mount"},{id: 2u64,label: "8,312",numeric: true}]}])"#,
        [520, 208],
        "studio_light",
    );
    settle(&mut ui);
    workspace_capture(&ui, "table-columns");
    let panel = visual(&ui, keyed(&ui, "column-picker"));
    assert!(
        panel.height > 50. && panel.y >= visual(&ui, required_text(&ui, "Type = Mesh")).y,
        "{panel:?}"
    );
}

#[test]
fn workspace_context_shortcuts() {
    for mac in [true, false] {
        let body = r#"ContextMenu(open: true,label: "Object",presentations: [{},{},{disabled_reason: "Layer is locked"}],items: [
 {id: 1u64,label: "Duplicate",shortcut: format_shortcut("D",MAC,true,false,false)},
 {id: 2u64,label: "Group",shortcut: format_shortcut("G",MAC,true,true,true)},
 {id: 3u64,label: "Delete",disabled: true}])"#
            .replace("MAC", &mac.to_string());
        let mut ui = workspace_scene(&body, [380, 200], "studio_dark");
        settle(&mut ui);
        workspace_capture(
            &ui,
            if mac {
                "context-macos"
            } else {
                "context-windows"
            },
        );
        let keys = parts(&ui, "shortcut").collect::<Vec<_>>();
        assert_eq!(keys.len(), 2);
        let [a, b] = [0, 1].map(|i| visual(&ui, keys[i]));
        assert!((a.x + a.width - b.x - b.width).abs() < 0.1);
        required_text(
            &ui,
            if mac {
                "⌥⇧⌘G"
            } else {
                "Ctrl+Alt+Shift+G"
            },
        );
        required_text(&ui, "Layer is locked");
        for (name, expected) in [
            ("Duplicate", if mac { "Meta+D" } else { "Control+D" }),
            (
                "Group",
                if mac {
                    "Alt+Shift+Meta+G"
                } else {
                    "Control+Alt+Shift+G"
                },
            ),
        ] {
            let node = only(
                &ui,
                Finder::Label(name).and(Finder::Role(SemanticsRole::MenuItem)),
            );
            let entry = ui.tree.semantic_node(node).unwrap();
            assert_eq!(
                entry.properties.as_ref().unwrap().keyshortcuts.as_deref(),
                Some(expected)
            );
        }
        let bar = keyed(&ui, "studio_collection_scroll_bar");
        assert!(!ui.tree.eligibility(bar).is_painted());
    }
}

#[test]
fn workspace_titlebar_safe_areas_and_light_overflow() {
    let ui = workspace_scene(
        r#"WorkbenchTitlebar(title: "Observatory",menus: [{id: 1u64,label: "File"}],breadcrumbs: [{id: 1u64,label: "Scenes"},{id: 2u64,label: "Main"}])
 WorkbenchTitlebar(title: "Observatory",macos: true,menus: [{id: 1u64,label: "File"}],breadcrumbs: [{id: 1u64,label: "Scenes"},{id: 2u64,label: "Main"}])
 ToolStrip(w: 280dp,priority_count: 2,compact: true,icon_names: [null,null,"settings"],tools: [
 {id: 1u64,label: "Select",icon: $Icons.check,shortcut: null,checked: true},
 {id: 2u64,label: "Move",icon: $Icons.move_tool,shortcut: null,checked: null},
 {id: 3u64,label: "Settings",shortcut: null,checked: null}])"#,
        [720, 126],
        "studio_light",
    );
    workspace_capture(&ui, "titlebar-toolstrip-light");
    let bars = parts(&ui, "drag").collect::<Vec<_>>();
    assert_eq!(bars.len(), 2);
    assert_eq!(visual(&ui, keyed(&ui, "titlebar-maximize")).width, 40.);
    assert!(visual(&ui, bars[1]).x >= 78.);
}

#[test]
fn workspace_canvas_models_render_handles_and_stops() {
    use fret_canvas::{BezierCurve, GradientRamp, TangentMode};
    let mut curve = BezierCurve::new(0.0..=1.0, 0.0..=1.0).unwrap();
    curve.add_key([0., 0.1]).unwrap();
    let key = curve.add_key([0.48, 0.56]).unwrap();
    curve.add_key([1., 0.86]).unwrap();
    curve.set_tangent_mode(key, TangentMode::Linked);
    assert!(curve.move_handle(key.raw(), "out", 0.94));
    let mut ramp = GradientRamp::new(
        Color::from_srgb8(26, 53, 158, 255),
        Color::from_srgb8(255, 192, 90, 255),
    )
    .unwrap();
    let stop = ramp.add_stop(0.42).unwrap();
    ramp.set_color(stop, Color::from_srgb8(202, 74, 146, 255));
    let mut store = fret_data::DataStore::new();
    let plot = store.path("plot");
    let colors = store.path("colors");
    assert!(store.set(plot, curve.studio_view(Some(key))));
    assert!(store.set(colors, ramp.studio_view(Some(stop))));
    let source = r#"@fret(1)
import "@fret_ui/studio"
extern plot: BezierCurveView
extern colors: GradientRampView
export component Scene() {
 col(w: 100vw,h: 100vh,bg: $StudioTokens.surface.frame,gap: 8dp) {
 BezierCurve(view: plot)
 GradientRamp(view: colors)
 }
}"#;
    let mut ui = SceneBuilder::new(source, [456, 332]).store(store).mount();
    settle(&mut ui);
    workspace_capture(&ui, "canvas-editors");
    assert_eq!(ui.find_all(&Finder::Role(SemanticsRole::Slider)).len(), 6);
    let plot = visual(&ui, part(&ui, "curve"));
    assert!(plot.height > 100.);
    let ramp = visual(&ui, part(&ui, "ramp"));
    for node in ui.find_all(&Finder::Role(SemanticsRole::Slider)) {
        let thumb = visual(&ui, node);
        let value = ui
            .tree
            .semantic_node(node)
            .unwrap()
            .numeric
            .unwrap()
            .value() as f32;
        let delta = if thumb.width > 12. {
            thumb.x + thumb.width / 2. - (ramp.x + value * ramp.width)
        } else {
            thumb.y + thumb.height / 2. - (plot.y + (1. - value) * plot.height)
        };
        assert!(delta.abs() < 0.6, "{thumb:?} {plot:?} {ramp:?} {value}");
    }
}

#[test]
fn workspace_profiler_projects_sparse_history_and_nested_spans() {
    use fret_devtools::{
        FrameHistoryBarChart, PerfHistory, ProfilerFlameGraph, TimingDevice, TimingSeries,
        TimingStage,
    };
    use std::{num::NonZeroUsize, time::Duration};
    let ms = Duration::from_millis;
    let capacity = NonZeroUsize::new(48).unwrap();
    let mut history = PerfHistory::new(capacity);
    let cpu = |stage| TimingSeries::new(stage, TimingDevice::Cpu);
    for i in 0..48 {
        let time = if i % 11 == 0 {
            23
        } else {
            6 + (i * i + 3 * i) % 10
        };
        history.record_stage(
            100 + i,
            TimingStage::Render,
            if i == 9 {
                TimingDevice::Gpu
            } else {
                TimingDevice::Cpu
            },
            ms(time),
        );
    }
    let budgets = [Duration::from_micros(16667), ms(8)];
    let chart = FrameHistoryBarChart::new(&history, cpu(TimingStage::Render), &budgets);
    let mut graph = ProfilerFlameGraph::new(capacity);
    let root = graph
        .push(cpu(TimingStage::Render), ms(0)..ms(24), None)
        .unwrap();
    graph
        .push(cpu(TimingStage::Input), ms(0)..ms(6), Some(root))
        .unwrap();
    let paint = graph
        .push(cpu(TimingStage::Paint), ms(6)..ms(24), Some(root))
        .unwrap();
    graph
        .push(cpu(TimingStage::Layout), ms(7)..ms(14), Some(paint))
        .unwrap();
    graph
        .push(cpu(TimingStage::Upload), ms(14)..ms(23), Some(paint))
        .unwrap();
    graph.select_at(0.4, 2).unwrap();
    let mut store = fret_data::DataStore::new();
    let frames = store.path("frames");
    let spans = store.path("spans");
    assert!(store.set(frames, chart.studio_view()));
    assert!(store.set(spans, graph.studio_view()));
    let source = r#"@fret(1)
import "@fret_ui/studio"
extern frames: FrameHistoryView
extern spans: FlameGraphView
export component Scene() {
 col(w: 100vw,h: 100vh,bg: $StudioTokens.surface.frame,gap: 8dp) {
 FrameHistoryBarChart(view: frames)
 ProfilerFlameGraph(view: spans,plot_height: 80dp)
 }
}"#;
    let mut ui = SceneBuilder::new(source, [528, 304]).store(store).mount();
    let samples = ui
        .find_all(&Finder::Role(SemanticsRole::Button))
        .into_iter()
        .filter(|&node| {
            ui.tree
                .authored_semantics(node)
                .and_then(|s| s.label.as_deref())
                .is_some_and(|label| label.starts_with('#'))
        })
        .collect::<Vec<_>>();
    assert_eq!(samples.len(), 47);
    assert_eq!(parts(&ui, "threshold").count(), 2);
    assert_eq!(parts(&ui, "span").count(), 5);
    // Hidden tooltips are absent from the visible finder snapshot.
    let tooltips = ui
        .tree
        .node_ids()
        .filter(|&node| ui.tree.key(node) == Some("frame_sample_tooltip"))
        .collect::<Vec<_>>();
    assert_eq!(tooltips.len(), samples.len());
    for &tooltip in &tooltips {
        assert_eq!(ui.tree.style(tooltip).unwrap().opacity, 0.0);
    }
    for sample in [samples[16], samples[17]] {
        ui.hover(&Finder::Id(sample), true).unwrap();
        settle(&mut ui);
        let caption = ui
            .tree
            .authored_semantics(sample)
            .unwrap()
            .label
            .as_deref()
            .unwrap();
        let mut visible = 0;
        for &tooltip in &tooltips {
            let matches_sample = matches!(ui.tree.text_content(tooltip), Some(fret_core::text::TextContent::Plain(text)) if text == caption);
            assert_eq!(
                ui.tree.style(tooltip).unwrap().opacity,
                if matches_sample { 1.0 } else { 0.0 }
            );
            visible += usize::from(matches_sample);
        }
        assert_eq!(visible, 1, "{caption}");
    }
    workspace_capture(&ui, "profiler");
    assert!(graph.zoom_by(2.));
    assert_eq!(graph.window().end - graph.window().start, ms(12));
    assert!(ui.store.set(spans, graph.studio_view()));
    settle(&mut ui);
    assert!(graph.selected_span().is_some());
    assert!(graph.zoom_by(0.));
    assert!(graph.select_bar("0:0"));
    graph.clear();
    assert!(!graph.select_bar("0:0"));
}

#[test]
fn workspace_reorder_pool_rebinds_in_both_directions() {
    use fret_base::{RowKey, TreeRow};
    for (direction, scale, name) in [
        (Direction::Ltr, 1., "reorder"),
        (Direction::Rtl, 2., "reorder-rtl-2x"),
    ] {
        let source = r#"@fret(1)
import "@fret_ui/studio"
action dropped(target: RowKey, zone: String)
export component Scene() {
 col(w: 100vw,h: 100vh,bg: $StudioTokens.surface.panel) @theme(apply: studio_light) {
 ReorderableList(label: "Layers",view_height: 1fr,h: 1fr) {
    on reorder(rows, dest, placement) => emit dropped(target: dest, zone: placement)
 }
 }
}"#;
        let mut ui = SceneBuilder::new(source, [295, if scale > 1. { 216 } else { 140 }])
            .direction(direction)
            .font_scale(scale)
            .mount();
        let control = ui.base.control(keyed(&ui, "reorder-list")).unwrap();
        let rows = ["Highlights", "Midtones", "Shadows", "Base color"];
        for base_id in [0, 100] {
            ui.with_mount(|tree, store, base, _| {
                base.set_tree_view_rows_by_key(
                    tree,
                    store,
                    control,
                    rows.iter().enumerate().map(|(i, &label)| {
                        TreeRow::new_typed(RowKey::Uint(base_id + i as u64), label)
                    }),
                )
            })
            .unwrap()
            .unwrap();
            settle(&mut ui);
            let row = ui
                .base
                .tree_view(control)
                .unwrap()
                .row_node_by_key(&RowKey::Uint(base_id + 1))
                .unwrap();
            assert!(visual(&ui, row).height >= 24.);
        }
        workspace_capture(&ui, name);
        let row_bounds = |key| {
            let node = ui
                .base
                .tree_view(control)
                .unwrap()
                .row_node_by_key(&RowKey::Uint(key))
                .unwrap();
            visual(&ui, node)
        };
        let first = row_bounds(100);
        let third = row_bounds(102);
        let x = if direction == Direction::Ltr {
            first.x + 16.0
        } else {
            first.x + first.width - 16.0
        };
        let start = [x, first.y + first.height / 2.0];
        let end = [x, third.y + third.height * 0.875];
        use fret_core::{PointerButton, PointerId, input::PointerPhase};
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
        ui.dispatch(PointerPhase::Move([0., end[1] - start[1]]).at(PointerId::Mouse, end));
        ui.pump(std::time::Duration::from_millis(16)).unwrap();
        let (target, zone) = ui.tree.drag_over().expect("dragging from the grip");
        assert_eq!(zone, fret_core::input::DropZone::After);
        assert_eq!(ui.tree.state_attr(target, "data-drop-zone"), Some("after"));
        workspace_capture(&ui, &format!("{name}-insert"));
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end));
        assert!(ui.tree.drag_over().is_none());
        let expected = crate::craft_harness::record([
            ("target", fret_core::UiValue::U64(102)),
            ("zone", fret_core::UiValue::from("after")),
        ]);
        assert!(ui.take_output().actions().iter().any(|action| {
            matches!(action, fret_core::UiAction::Trigger {payload: Some(payload), ..} if payload == &expected)
        }));
    }
}

#[test]
fn workspace_overflow_dots_retain_three_solid_centers_in_all_palettes() {
    use crate::craft_harness::{contrast_ratio, pixel_luminance};
    for theme in [
        "studio_light",
        "studio_dark",
        "slate_dark",
        "studio_high_contrast",
    ] {
        let ui = workspace_scene(
            r#"ToolStrip(w: 220dp,priority_count: 0,tools: [{id: 1u64,label: "Settings",icon: $Icons.settings,checked: null,shortcut: null}])"#,
            [240, 48],
            theme,
        );
        let image = workspace_image(&ui);
        let trigger = visual(
            &ui,
            only(
                &ui,
                Finder::Label("More tools").and(Finder::Role(SemanticsRole::Button)),
            ),
        );
        let background = pixel_luminance(image.pixel(230, 44).unwrap());
        let x = (trigger.x + trigger.width / 2.) as u32;
        let y = (trigger.y + trigger.height / 2.) as u32;
        for center in [x - 6, x, x + 6] {
            let best = (center - 2..=center + 2)
                .flat_map(|x| (y - 2..=y + 2).map(move |y| (x, y)))
                .map(|(x, y)| {
                    contrast_ratio(background, pixel_luminance(image.pixel(x, y).unwrap()))
                })
                .fold(0.0, f32::max);
            assert!(best >= 4.5, "{theme} {center} {best} {trigger:?}");
        }
    }
}

#[test]
fn workspace_high_contrast_touch_and_rtl_titlebar_insets() {
    let scene = r#"@fret(1)
import "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"
export component Scene() {
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel) @theme(apply: studio_high_contrast) {
        col(w: 1fr, gap: 8dp) @theme(apply: touch) {
            WorkbenchTitlebar(
                macos: true,
                title: "Materials",
                menus: [{ id: 1u64, label: "File" }],
                breadcrumbs: [{id: 2u64, label: "Assets"}, {id: 3u64, label: "Brass"}],
            )
            ToolStrip(compact: true, priority_count: 2, tools: [
                {id: 1u64, label: "Select", icon: $Icons.select, shortcut: null, checked: true},
                {id: 2u64, label: "Move", icon: $Icons.move_tool, shortcut: null, checked: null},
                {id: 3u64, label: "Settings", icon: $Icons.settings, shortcut: null, checked: null},
            ])
            DataTable(
                filters: [{id: 4u64, label: "Mesh"}],
                column_options: [{id: 1u64, label: "Asset", width: 220.0}],
                columns: [{id: 1u64, label: "Asset"}],
                rows: [{id: 1u64, cells: [{id: 1u64, label: "Telescope"}]}],
            )
        }
    }
}"#;
    for (direction, scale, size, name) in [
        (Direction::Ltr, 1., [1280, 272], "workspace-wide-touch"),
        (Direction::Rtl, 2., [295, 404], "workspace-rtl-touch"),
    ] {
        let ui = SceneBuilder::new(scene, size)
            .direction(direction)
            .high_contrast(true)
            .font_scale(scale)
            .mount();
        workspace_capture(&ui, name);
        let drag = visual(&ui, keyed(&ui, "titlebar-drag"));
        assert!(
            drag.x >= 78. && drag.width > 0. && drag.height >= 44.,
            "{drag:?}"
        );
        assert!(visual(&ui, required_text(&ui, "Telescope")).y < size[1] as f32);
    }
}

#[test]
fn workspace_profiler_pressed_contrast_and_maximum_frame() {
    use fret_core::{PointerButton, PointerId, input::PointerPhase};
    for theme in [
        "studio_dark",
        "studio_light",
        "slate_dark",
        "studio_high_contrast",
    ] {
        let mut ui = workspace_scene(
            r#"
            FrameHistoryBarChart(view: {bars: [{frame: 18446744073709551615u64,ms: 12345.67,start: 0.9,width: 0.1,height: 0.8,over: true}]})
            ProfilerFlameGraph(stages: {layout: "Disposition"},stage_ids: ["layout"],view: {bars: [{id: "1",label: "Layout", ms: 12.0,start: 0.0,width: 1.0,row: 0,selected: true}]})
        "#,
            [295, 400],
            theme,
        );
        let caption = "#18446744073709551615   12345.67 ms";
        let readout = keyed(&ui, "frame_sample_readout");
        assert!(
            matches!(ui.tree.text_content(readout), Some(fret_core::text::TextContent::Plain(text)) if text == caption)
        );
        let sample = only(
            &ui,
            Finder::Label(caption).and(Finder::Role(SemanticsRole::Button)),
        );
        let tooltip = keyed(&ui, "frame_sample_tooltip");
        assert_eq!(ui.tree.style(tooltip).unwrap().opacity, 0.0, "{theme}");
        ui.hover(&Finder::Id(sample), true).unwrap();
        settle(&mut ui);
        assert_eq!(ui.tree.style(tooltip).unwrap().opacity, 1.0, "{theme}");
        assert!(
            matches!(ui.tree.text_content(tooltip), Some(fret_core::text::TextContent::Plain(text)) if text == caption)
        );
        let plot = visual(&ui, ui.tree.parent(sample).unwrap());
        let bounds = visual(&ui, tooltip);
        assert!(
            bounds.x >= plot.x
                && bounds.x + bounds.width <= plot.x + plot.width + 0.5
                && bounds.y + bounds.height <= plot.y + plot.height
        );
        ui.dispatch(InputEvent::PointerLeave {
            id: PointerId::Mouse,
        });
        settle(&mut ui);
        assert_eq!(ui.tree.style(tooltip).unwrap().opacity, 0.0, "{theme}");
        let span = part(&ui, "span");
        let ink = required_text(&ui, "Disposition  12.00 ms");
        let rect = visual(&ui, span);
        ui.dispatch(
            PointerPhase::Down(PointerButton::Primary)
                .at(PointerId::Mouse, [rect.x + 12., rect.y + 8.]),
        );
        settle(&mut ui);
        let contrast = crate::craft_harness::color_contrast(
            ui.tree.style(ink).unwrap().text_color,
            ui.tree.style(span).unwrap().background,
        );
        assert!(contrast >= 4.5, "{theme} {contrast}");
    }
}
