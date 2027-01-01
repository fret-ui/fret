use crate::{
    code_editor::{CASES, mount},
    craft_harness::{only, required_bounds, required_text},
    package_fixtures::{part, parts},
};
use fret_core::{KeyCode, layout::Direction, semantics::SemanticsRole};
use fret_test::{Finder, FretTester};

#[test]
fn code_editor_two_columns_wrap_and_scroll() {
    for (theme, size, narrow) in CASES {
        let mut ui = mount(theme, size, narrow);
        let variant = if narrow { "rtl-2x" } else { theme };
        crate::craft_harness::capture_fixture(&mut ui, &format!("code-editor-{variant}.png"));
        required_text(&ui, "3 / 12");
        required_text(&ui, "Materials · $Palette.accent");
        crate::craft_harness::assert_drawlist_text_contrast(
            &mut ui,
            size,
            theme,
            theme == "studio_high_contrast",
            16.0,
        );
        let bounds = |name| required_bounds(&ui, part(&ui, name));
        let viewport = bounds("editor_viewport");
        let status = bounds("editor_status");
        assert!(
            status.y + status.height <= size[1] as f32 + 0.5
                && viewport.y + viewport.height <= status.y + 0.5
        );
        // Fold toggle chevron must vertically align with line 3's line number at both 1x and 2x scale.
        let fold_rect = required_bounds(&ui, only(&ui, Finder::Label("Expand block")));
        let line3_num = required_bounds(&ui, required_text(&ui, "3"));
        let fold_mid_y = fold_rect.y + fold_rect.height * 0.5;
        let line3_mid_y = line3_num.y + line3_num.height * 0.5;
        assert!(
            (fold_mid_y - line3_mid_y).abs() <= 1.5,
            "{theme} (narrow={narrow}): fold toggle mid_y {fold_mid_y:.2} misaligned vs line 3 mid_y {line3_mid_y:.2} ({fold_rect:?} vs {line3_num:?})"
        );
        // Wide status bar uses industry-standard two-anchor split: left diagnostics/context, right document telemetry.
        if !narrow {
            let mid_x = status.x + status.width * 0.5;
            let context_rect =
                required_bounds(&ui, required_text(&ui, "Materials · $Palette.accent"));
            let cursor_rect = required_bounds(&ui, required_text(&ui, "Ln 12, Col 43"));
            assert!(
                context_rect.x + context_rect.width < mid_x,
                "{theme}: status context should anchor on the left half ({context_rect:?}, mid_x={mid_x})"
            );
            assert!(
                cursor_rect.x > mid_x,
                "{theme}: cursor telemetry should anchor on the right half ({cursor_rect:?}, mid_x={mid_x})"
            );
        }
        assert!(bounds("editor_slider").height < bounds("editor_minimap").height);
        let blocks = |name| {
            let mut v: Vec<_> = parts(&ui, name)
                .map(|node| ui.tree.visual_bounds(node).unwrap())
                .collect();
            v.sort_by(|a, b| a.y.total_cmp(&b.y));
            v
        };
        let gutters = blocks("editor_gutter");
        let code = blocks("editor_code");
        assert_eq!(gutters.len(), 21);
        assert_eq!(code.len(), gutters.len());
        for (g, c) in gutters.iter().zip(&code) {
            assert!(
                (g.x + g.width - c.x).abs() < 0.6
                    && (c.x - code[0].x).abs() < 0.6
                    && (c.y - g.y).abs() < 0.6,
                "{g:?} {c:?}"
            );
        }
        for pair in code.windows(2) {
            assert!(
                (pair[0].y + pair[0].height - pair[1].y).abs() < 0.6,
                "{pair:?}"
            );
        }
        let comment = required_text(
            &ui,
            "// Keep the active scene and its material overrides visible when the inspector moves into a narrow side panel.",
        );
        assert_eq!(ui.tree.resolved_layout_direction(comment), Direction::Ltr);
        assert!(required_bounds(&ui, comment).x >= code[0].x + 8.);
        assert!(bounds("editor_message").x >= code[0].x + 8.);
        if narrow {
            assert!(
                code[3].height > code[0].height * 2.
                    && ui.tree.scroll_limit(part(&ui, "editor_viewport"))[1] > 0.
            );
            let scroll = part(&ui, "editor_viewport");
            assert!(
                ui.tree
                    .set_scroll_offset(scroll, ui.tree.scroll_limit(scroll))
            );
            ui.pump_until_settled().unwrap();
            let last = required_bounds(&ui, required_text(&ui, "23"));
            assert!(
                last.y >= viewport.y && last.y + last.height <= status.y + 0.5,
                "{last:?}"
            );
        }
    }
}

fn click(ui: &mut FretTester, label: &str) {
    let mut target = Finder::Label(label);
    if label.starts_with("Replace") {
        target = target.and(Finder::Role(SemanticsRole::Button));
    }
    ui.click(&target, true).unwrap();
    ui.pump_until_settled().unwrap();
}

#[test]
fn code_editor_disclosure_navigation_and_escape() {
    let mut ui = mount("studio_dark", [1120, 760], false);
    let hit = required_bounds(&ui, only(&ui, Finder::Label("Expand block")));
    assert!(hit.width >= 24. && hit.height >= 24.);
    click(&mut ui, "Expand block");
    required_text(&ui, "4");
    click(&mut ui, "Fold block");
    click(&mut ui, "Next match");
    required_text(&ui, "4 / 12");
    click(&mut ui, "Previous match");
    required_text(&ui, "3 / 12");
    let input = part(&ui, "editor_query");
    ui.click(&Finder::Id(input), true).unwrap();
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.focused(), Some(input));
    let response =
        crate::craft_harness::modified_key_down(&mut ui, KeyCode::Escape, Default::default());
    ui.pump_until_settled().unwrap();
    assert!(response.consumed);
    assert!(!parts(&ui, "editor_query").any(|id| ui.tree.is_painted(id)));
    assert!(crate::craft_harness::find_plain_text(&ui.tree, "3 / 12").is_none());
    click(&mut ui, "Toggle find");
    required_text(&ui, "3 / 12");
    click(&mut ui, "Replace");
    required_text(&ui, "3 / 11");
    click(&mut ui, "Replace all");
    required_text(&ui, "0 / 0");
}

fn enter_text(ui: &mut FretTester, field: &str, value: &str) {
    let id = part(ui, field);
    ui.click(&Finder::Id(id), true).unwrap();
    let length = ui
        .tree
        .text_edit(id)
        .unwrap()
        .draft()
        .encode_utf16()
        .count();
    if length > 0 {
        assert!(ui.tree.set_text_selection_utf16(id, [0, length]));
    }
    assert!(
        ui.dispatch(fret_core::InputEvent::TextCommit(value.into()))
            .consumed
    );
    ui.pump_until_settled().unwrap();
}

#[test]
fn code_editor_uncontrolled_ports_and_disabled_enter() {
    let mut ui=crate::craft_harness::SceneBuilder::new(r#"@fret(1)
import { CodeEditorFindBar } from "@fret_ui/studio"
export component Scene() {
    state submitted: Int = 0
    col(w: 100vw) {
        CodeEditorFindBar &bar() {
            on next => set submitted = submitted + 1
            on replace => set submitted = submitted + 1
        }
        text(f"{&bar.query_value}/{&bar.replacement_value}/{&bar.case_sensitive_value}/{&bar.whole_word_value}/{submitted}")
    }
}
"#,[1120,400]).mount();
    for (field, value) in [("editor_query", "needle"), ("editor_replacement", "thread")] {
        enter_text(&mut ui, field, value);
        crate::craft_harness::key_down(&mut ui, KeyCode::Enter);
        ui.pump_until_settled().unwrap();
    }
    click(&mut ui, "Match case");
    click(&mut ui, "Whole word");
    required_text(&ui, "needle/thread/true/true/0");
}

#[test]
fn code_editor_touch_targets_and_passive_surface() {
    let ui = crate::code_editor::mount_with_pointer("studio_dark", [1120, 760], false, true);
    assert_eq!(
        ui.tree.focus_mode(part(&ui, "editor_surface")),
        fret_core::FocusMode::None
    );
    for label in [
        "Toggle find",
        "Previous match",
        "Next match",
        "Match case",
        "Whole word",
        "Replace",
        "Replace all",
        "Dismiss find (Esc)",
        "Expand block",
    ] {
        let mut finder = Finder::Label(label);
        if label.starts_with("Replace") {
            finder = finder.and(Finder::Role(SemanticsRole::Button));
        }
        let rect = required_bounds(&ui, only(&ui, finder));
        assert!(rect.width >= 44. && rect.height >= 44., "{label} {rect:?}");
    }
    let fold = required_bounds(&ui, only(&ui, Finder::Label("Expand block")));
    for id in parts(&ui, "editor_code") {
        let code = ui.tree.visual_bounds(id).unwrap();
        assert!(
            (fold.x + fold.width + 2. - code.x).abs() < 0.6,
            "{fold:?} {code:?}"
        );
    }
}

#[test]
fn code_editor_search_replacement_and_narrow_navigation_track_live_matches() {
    let mut ui = mount("studio_dark", [740, 1420], true);
    let status = |ui: &FretTester, caption: &str, line: usize, offset: usize| {
        let prefix = format!("        text(\"{caption}\", color: $Palette.");
        let id = required_text(ui, &format!("Ln {line}, Col {}", prefix.len() + offset + 1));
        let rect = required_bounds(ui, id);
        assert!(rect.y >= 0. && rect.y + rect.height <= 1421.);
    };
    status(&ui, "Materials", 12, 0);
    click(&mut ui, "Previous match");
    click(&mut ui, "Previous match");
    click(&mut ui, "Previous match");
    status(&ui, "Settings", 21, 0);
    required_text(&ui, "Settings · $Palette.accent");
    enter_text(&mut ui, "editor_query", "aCcEnT");
    required_text(&ui, "12 / 12");
    click(&mut ui, "Match case");
    required_text(&ui, "0 / 0");
    assert!(crate::craft_harness::find_plain_text(&ui.tree, "Ln 9, Col 18").is_none());
    click(&mut ui, "Match case");
    enter_text(&mut ui, "editor_query", "cEn");
    required_text(&ui, "0 / 0");
    click(&mut ui, "Whole word");
    required_text(&ui, "12 / 12");
    status(&ui, "Settings", 21, 2);
    enter_text(&mut ui, "editor_replacement", "XYZ");
    click(&mut ui, "Replace");
    required_text(&ui, "1 / 11");
    enter_text(&mut ui, "editor_query", "xYz");
    required_text(&ui, "1 / 1");
    status(&ui, "Settings", 21, 2);
    required_text(&ui, "Settings · $Palette.acXYZt");
    enter_text(&mut ui, "editor_query", "cEn");
    click(&mut ui, "Replace all");
    required_text(&ui, "0 / 0");
    enter_text(&mut ui, "editor_query", "acxyzt");
    click(&mut ui, "Whole word");
    required_text(&ui, "1 / 12");
    assert_eq!(ui.store.evaluation_faults(), Default::default());
}

#[test]
fn code_editor_live_mount_is_a_focusable_ltr_text_surface() {
    use fret_core::{FocusMode, semantics::SemanticsFlags};
    for locked in [false, true] {
        let source = format!(
            r#"@fret(1)
import {{ CodeEditorSurface }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 100vw, h: 100vh) {{ CodeEditorSurface(label: "Shader", readonly: {locked}) }}
}}"#
        );
        let ui = crate::craft_harness::SceneBuilder::new(&source, [320, 200])
            .direction(Direction::Rtl)
            .font_scale(2.)
            .mount();
        let node = part(&ui, "editor_canvas");
        assert_eq!(
            only(
                &ui,
                Finder::Label("Shader").and(Finder::Role(SemanticsRole::MultilineTextInput))
            ),
            node
        );
        assert_eq!(ui.tree.resolved_layout_direction(node), Direction::Ltr);
        assert_ne!(ui.tree.focus_mode(node), FocusMode::None);
        assert_eq!(
            ui.tree
                .semantic_flags(node)
                .contains(SemanticsFlags::READ_ONLY),
            locked
        );
        assert_eq!(ui.tree.hit_test(ui.root(), [319., 199.]), Some(node));
        let rect = required_bounds(&ui, node);
        assert_eq!([rect.width, rect.height], [320., 200.]);
    }
}

#[test]
fn code_editor_canvas_keeps_keyboard_focus_above_host_paint() {
    use fret_test::golden::CpuGoldenRenderer;
    for (theme, locked) in [
        ("studio_dark", false),
        ("studio_light", true),
        ("studio_high_contrast", true),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ CodeEditorSurface, {theme} }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 100vw, h: 100vh) @theme(apply: {theme}) {{
        CodeEditorSurface(w: 280dp, h: 160dp, readonly: {locked}, direction: .rtl,
            a11y_role: .button, a11y_label: "Conflicting label")
    }}
}}"#
        );
        let mut ui = crate::craft_harness::SceneBuilder::new(&source, [280, 160])
            .direction(Direction::Rtl)
            .font_scale(2.)
            .high_contrast(theme == "studio_high_contrast")
            .mount();
        let canvas = part(&ui, "editor_canvas");
        assert_eq!(
            only(
                &ui,
                Finder::Label("Source code").and(Finder::Role(SemanticsRole::MultilineTextInput))
            ),
            canvas
        );
        assert_eq!(ui.tree.resolved_layout_direction(canvas), Direction::Ltr);
        assert_eq!(
            ui.tree
                .semantic_flags(canvas)
                .contains(fret_core::semantics::SemanticsFlags::READ_ONLY),
            locked
        );
        let mut renderer = CpuGoldenRenderer::default();
        let resting = renderer.capture(&ui).unwrap().into_image();
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.tree.focused(), Some(canvas));
        assert_eq!(ui.tree.hit_test(ui.root(), [0.5, 0.5]), Some(canvas));
        let focused = renderer.capture(&ui).unwrap().into_image();
        for (x, y) in [(0, 80), (279, 80), (140, 0), (140, 159)] {
            assert_ne!(
                resting.pixel(x, y),
                focused.pixel(x, y),
                "{theme} edge ({x},{y})"
            );
        }
        assert_eq!(resting.pixel(140, 80), focused.pixel(140, 80));
        crate::craft_harness::save_fixture_capture(&focused, &format!("focused-{theme}.png"));
    }
}
