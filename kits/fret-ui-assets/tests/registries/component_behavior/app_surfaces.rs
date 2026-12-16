use std::time::Duration;

use fret_core::{UiAction, layout::Direction, semantics::SemanticsRole};
use fret_render::{Color, Corners};
use fret_test::{Finder, FretTester};

use super::capture_projection;
use crate::{
    craft_harness::{SceneBuilder, contrast_over, keyed, only},
    package_fixtures::{part, parts},
    visual_qa::quad,
};

fn scene(body: &str, size: [u32; 2]) -> SceneBuilder {
    SceneBuilder::new(
        &format!(
            r#"@fret(1)
import "@fret_ui/app/core"
export component Scene() {{
    {body}
}}"#
        ),
        size,
    )
}

#[test]
fn floating_toasts_use_six_logical_positions_and_pass_outside_clicks_through() {
    let placements = [
        "TopStart",
        "TopCenter",
        "TopEnd",
        "BottomStart",
        "BottomCenter",
        "BottomEnd",
    ];
    let toasts = placements.map(|p| format!(r#"Toast(open: true, presentation: .Floating, placement: .{p}, title: "{p}", message: "Changes saved")"#)).join("\n");
    let source = format!(
        r#"@fret(1)
import {{ Toast }} from "@fret_ui/app/core"
action outside()
export component Scene() {{
    stack(w: 100vw, h: 100vh, bg: #F5F5F5) {{
        button(key: "outside", anchor: .center, w: 160dp, h: 40dp) {{
            on click => emit outside()
            text("Outside", selectable: false)
        }}
        {toasts}
    }}
}}"#
    );
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut ui = SceneBuilder::new(&source, [1080, 360])
            .direction(direction)
            .mount();
        for (index, name) in placements.iter().enumerate() {
            let panel = parts(&ui, "panel")
                .find(|&node| {
                    ui.tree
                        .authored_semantics(node)
                        .and_then(|s| s.labelled_by)
                        .and_then(|id| ui.tree.text_content(id))
                        .is_some_and(|text| text.as_str() == *name)
                })
                .unwrap();
            let rect = ui.tree.visual_bounds(panel).unwrap();
            let col = if direction == Direction::Ltr {
                index % 3
            } else {
                2 - index % 3
            };
            let x = [16.0, 380.0, 744.0][col];
            let y = if index < 3 { 16.0 } else { 344.0 - rect.height };
            assert!(
                (rect.x - x).abs() < 0.1 && (rect.y - y).abs() < 0.1 && rect.width == 320.0,
                "{direction:?} {name}: {rect:?}, expected ({x}, {y})"
            );
        }
        capture_projection(
            &ui,
            if direction == Direction::Ltr {
                "toast-6-corners.png"
            } else {
                "toast-6-corners-rtl.png"
            },
        );
        ui.click(&Finder::Key("outside"), true).unwrap();
        assert!(ui.take_output().actions.iter().any(|action| matches!(action,
            UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("outside")
        )));
    }
}

#[test]
fn short_overlays_keep_a_scrollable_body_at_double_font_scale() {
    for component in ["Popover", "ConfirmDialog"] {
        let mut ui = scene(&format!(r#"{component}(title: "Details", description: "A long description that spans several lines and requires the body to scroll.") {{
            fill body {{ row(key: "end", w: 100%, h: 480dp) }}
        }}"#), [480, 320]).font_scale(2.0).mount();
        ui.click(&Finder::Id(part(&ui, "trigger")), true).unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        let mut viewport = keyed(&ui, "end");
        while !ui.tree.node_scrolls(viewport) {
            viewport = ui.tree.parent(viewport).unwrap();
        }
        let body = ui.tree.visual_bounds(viewport).unwrap();
        let visible = (body.y + body.height).min(320.0) - body.y.max(0.0);
        assert!(
            visible > 40.0 && ui.tree.scroll_limit(viewport)[1] > 0.0,
            "{component} {body:?}"
        );
        capture_projection(&ui, &format!("{component}-2x.png"));
        let panel = ui.tree.visual_bounds(part(&ui, "content")).unwrap();
        assert!(panel.height <= 296.0, "{component} {panel:?}");
    }
}

#[test]
fn command_results_have_a_row_floor_and_keep_shortcuts_when_narrow() {
    for presentation in ["Modal", "Embedded"] {
        for height in [0, -10, 1200] {
            let mut ui = scene(&format!(r#"state opened: Bool = false
            col(w: 320dp, h: 320dp) {{
            CommandPalette(open <=> opened, presentation: .{presentation}, title: "Run", trigger_label: "Run", results_height: {height}, items: [
                {{ id: 1u64, label: "Open", shortcut: "Ctrl+O" }},
                {{ id: 2u64, label: "Save" }}, {{ id: 3u64, label: "Close" }},
                {{ id: 4u64, label: "Quit" }},
            ]) }}"#), [320, 320]).font_scale(2.0).mount();
            ui.click(&Finder::Key("command_palette_trigger"), true)
                .unwrap();
            ui.pump(Duration::from_millis(200)).unwrap();
            let panel = ui
                .tree
                .visual_bounds(keyed(&ui, "command_palette_panel"))
                .unwrap();
            let results = ui.tree.visual_bounds(part(&ui, "results")).unwrap();
            assert!(
                panel.height <= 296.0
                    && panel.y + panel.height <= 320.01
                    && results.height > 40.0
                    && results.y + results.height <= panel.y + panel.height,
                "{presentation} {height} {panel:?} {results:?}"
            );
            if height == 0 {
                capture_projection(&ui, &format!("command-{presentation}-2x.png"));
            }
            let option = parts(&ui, "option")
                .find(|&node| {
                    ui.tree
                        .semantic_node(node)
                        .is_some_and(|n| n.label.as_deref() == Some("Open"))
                })
                .unwrap();
            assert_eq!(
                ui.tree
                    .semantic_node(option)
                    .unwrap()
                    .properties
                    .as_ref()
                    .unwrap()
                    .keyshortcuts
                    .as_deref(),
                Some("Ctrl+O")
            );
            assert!(!ui.tree.eligibility(part(&ui, "shortcut")).is_painted());
        }
    }
}

#[test]
fn progress_tracks_separate_every_fill_and_panel_in_each_theme() {
    for theme in ["light", "dark", "high_contrast"] {
        let ui = scene(&format!(r#"col(key: "panel", w: 320dp, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.raised) @theme(apply: {theme}) {{
            ProgressBar(value: 50)
            SparkBar(value: 50, tone: .Neutral)
            SparkBar(value: 50, tone: .Accent)
            SparkBar(value: 50, tone: .Success)
            SparkBar(value: 50, tone: .Warning)
            SparkBar(value: 50, tone: .Danger)
            Meter(value: 15, low: 30, high: 70, optimum: 10)
            Meter(value: 50, low: 30, high: 70, optimum: 10)
            Meter(value: 85, low: 30, high: 70, optimum: 10)
            CapacityMeter(value: 50)
            CapacityMeter(value: 75)
            CapacityMeter(value: 95)
        }}"#), [320, 520]).mount();
        let panel = ui.tree.style(keyed(&ui, "panel")).unwrap().background;
        let tracks = parts(&ui, "track").collect::<Vec<_>>();
        assert_eq!(tracks.len(), 12);
        for (index, track) in tracks.into_iter().enumerate() {
            let style = ui.tree.style(track).unwrap();
            let interior = style.background;
            assert_eq!(style.border_width, 1.0);
            let edge = contrast_over(style.border_color, panel);
            assert!(edge >= 3.0, "{theme} track {index} boundary {edge}:1");
            let fill = ui.tree.children(track)[0];
            let ink = ui.tree.style(fill).unwrap().background;
            let contrast = contrast_over(ink, interior);
            assert!(contrast >= 3.0, "{theme} track {index} fill {contrast}:1");
            if let [_, .., last] = ui.tree.children(track) {
                assert_eq!(ui.tree.style(*last).unwrap().background, interior);
            }
        }
        capture_projection(&ui, &format!("progress-{theme}.png"));
    }
}

#[test]
fn meter_override_paints_half_the_track_from_logical_start() {
    for direction in [Direction::Ltr, Direction::Rtl] {
        let ui = scene(
            "Meter(w: 202dp, value: 50) { override part fill { bg: #FF0000 } }",
            [202, 64],
        )
        .direction(direction)
        .mount();
        let track = ui.tree.content_bounds(part(&ui, "track")).unwrap();
        let rect = ui.tree.visual_bounds(part(&ui, "fill")).unwrap();
        assert_eq!(rect.width, track.width / 2.0);
        assert_eq!(
            rect.x,
            track.x
                + if direction == Direction::Rtl {
                    rect.width
                } else {
                    0.0
                }
        );
        assert_eq!(quad(&ui, rect).0, Color::from_srgb8(255, 0, 0, 255));
    }
}

#[test]
fn optional_parts_paint_when_filled_and_leave_no_empty_gap() {
    for (component, slot) in [
        ("Card", "footer"),
        ("CardFrame", "footer"),
        ("Alert", "actions"),
        ("EmptyState", "actions"),
    ] {
        let mount = |show, body: &str| {
            scene(
                &format!(
                    r#"col(w: 320dp) {{
            {component}(key: "fixture", title: "Status", show_{slot}: {show}) {{ {body} }}
        }}"#
                ),
                [320, 240],
            )
            .mount()
        };
        let size = |ui: &FretTester| {
            let rect = ui.tree.visual_bounds(keyed(ui, "fixture")).unwrap();
            let title = ui.tree.visual_bounds(part(ui, "title")).unwrap();
            (rect, title)
        };
        let empty = mount(true, "");
        assert_eq!(size(&empty), size(&mount(false, "")), "{component}");
        let ui = mount(
            true,
            &format!(
                r#"
            override part {slot} {{ bg: #FF0000; border: {{ width: 1px, color: #000000 }} }}
            fill {slot} {{ Button(label: "Retry") }}"#
            ),
        );
        let region = part(&ui, slot);
        let bounds = ui.tree.visual_bounds(region).unwrap();
        assert!(
            bounds.width > 20.0 && bounds.height > 20.0,
            "{component}: {bounds:?}"
        );
        let (fill, stroke, _) = quad(&ui, bounds);
        assert_eq!(fill, Color::from_srgb8(255, 0, 0, 255));
        assert_eq!(stroke, fret_render::BorderWidths::all(1.0));
        if component == "EmptyState" {
            let status = only(&ui, Finder::Role(SemanticsRole::Status));
            assert_eq!(
                ui.tree.semantic_node(status).unwrap().labelled_by,
                Some(part(&ui, "title"))
            );
            assert_eq!(
                crate::craft_harness::find_plain_text(&ui.tree, "Status"),
                Some(part(&ui, "title"))
            );
            let button = only(&ui, Finder::Role(SemanticsRole::Button));
            assert!(
                !std::iter::successors(Some(button), |&id| ui.tree.parent(id))
                    .any(|id| id == status)
            );
        }
    }
}

#[test]
fn attached_buttons_join_the_press_and_hold_borders() {
    for direction in [Direction::Ltr, Direction::Rtl] {
        for orientation in ["Horizontal", "Vertical"] {
            let ui = scene(&format!(r#"ButtonGroup(attached: true, orientation: .{orientation}) {{
                Button(label: "Save", variant: .Outline, skin: JoinedButtonSkin(orientation: .{orientation}))
                Button(label: "Reset", variant: .Outline, hold_ms: 400, skin: JoinedButtonSkin(orientation: .{orientation}))
            }}"#), [320, 120]).direction(direction).mount();
            let triggers = ["button", "hold_button"].map(|key| keyed(&ui, key));
            for node in triggers {
                let style = ui.tree.style(node).unwrap();
                assert_eq!(style.corners, Corners::all(0.0));
                assert_eq!(style.border_width, 1.0);
            }
            let [first, second] = triggers.map(|node| ui.tree.visual_bounds(node).unwrap());
            let overlap = if orientation == "Vertical" {
                first.y + first.height - second.y
            } else if direction == Direction::Rtl {
                second.x + second.width - first.x
            } else {
                first.x + first.width - second.x
            };
            assert_eq!(
                overlap, 1.0,
                "{orientation} {direction:?}: {first:?}, {second:?}"
            );
        }
    }
}

#[test]
fn unwrapped_breadcrumbs_shrink_all_three_segments_inside_the_list() {
    let ui = scene(
        r#"Breadcrumb(w: 320dp, wrap: false, interactive: true, items: [
        { id: 1u64, label: "Very long workspace name" },
        { id: 2u64, label: "Very long workspace folder" },
        { id: 3u64, label: "Very long workspace page" },
    ])"#,
        [320, 60],
    )
    .mount();
    let items = Finder::Role(SemanticsRole::ListItem).find(&ui.snapshot());
    assert_eq!(items.len(), 3);
    for item in items {
        let rect = ui.tree.visual_bounds(item).unwrap();
        assert!(
            rect.width > 40.0
                && rect.width < 150.0
                && rect.x >= 0.0
                && rect.x + rect.width <= 320.01,
            "{rect:?}"
        );
    }
}
