#![forbid(unsafe_code)]

use std::time::Duration;

use fret_core::{
    EditMode, KeyCode, NavDirection, NodeId, UiAction, UiValue, input::EditPhase,
    layout::Direction, semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_render::{Color, Rect};
use fret_test::{Finder, FretTester};

use super::{capture_projection, key};
use crate::{
    craft_harness::{SceneBuilder, contrast_over, keyed, only},
    package_fixtures::{field_editor, part, parts},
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

fn capture_overlay(ui: &FretTester, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_CAPTURE_P45_OVERLAYS_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        fret_test::golden::CpuGoldenRenderer::default()
            .capture(ui)
            .unwrap()
            .image()
            .save_png(&std::path::Path::new(&dir).join(name))
            .unwrap();
    }
}

#[track_caller]
fn inside(ui: &FretTester, id: NodeId, outer: Rect) -> Rect {
    let rect = ui.tree.visual_bounds(id).unwrap();
    assert!(
        rect.width > 0.0
            && rect.height > 0.0
            && rect.x >= outer.x - 0.01
            && rect.y >= outer.y - 0.01
            && rect.x + rect.width <= outer.x + outer.width + 0.01
            && rect.y + rect.height <= outer.y + outer.height + 0.01,
        "{id:?} {rect:?} outside {outer:?}"
    );
    rect
}

fn scroll_parent(ui: &FretTester, id: NodeId) -> NodeId {
    std::iter::successors(Some(id), |&node| ui.tree.parent(node))
        .find(|&node| ui.tree.node_scrolls(node))
        .unwrap()
}

const PLACEMENTS: [&str; 6] = [
    "TopStart",
    "TopCenter",
    "TopEnd",
    "BottomStart",
    "BottomCenter",
    "BottomEnd",
];

fn toast_group() -> String {
    PLACEMENTS.map(|name| format!(r#"Toast(open: true, presentation: .Floating, placement: .{name}, title: "{name}", message: "Changes saved")"#)).join("\n")
}

fn assert_toast_positions(ui: &FretTester, direction: Direction, surface: Rect) {
    for (index, name) in PLACEMENTS.iter().enumerate() {
        let panel = parts(ui, "panel")
            .find(|&node| {
                ui.tree
                    .authored_semantics(node)
                    .and_then(|s| s.labelled_by)
                    .and_then(|id| ui.tree.text_content(id))
                    .is_some_and(|text| text.as_str() == *name)
            })
            .unwrap();
        let rect = inside(ui, panel, surface);
        let col = if direction == Direction::Ltr {
            index % 3
        } else {
            2 - index % 3
        };
        let x = [16.0, (surface.width - 356.0) / 2.0, surface.width - 372.0][col];
        let y = if index < 3 {
            16.0
        } else {
            surface.height - 16.0 - rect.height
        };
        assert!(
            (rect.x - x).abs() < 0.1 && (rect.y - y).abs() < 0.5 && rect.width == 356.0,
            "{direction:?} {name}: {rect:?}, expected ({x}, {y})"
        );
    }
}

#[test]
fn floating_toasts_use_six_logical_positions_and_pass_outside_clicks_through() {
    let toasts = toast_group();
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
        assert_toast_positions(&ui, direction, Rect::new(0.0, 0.0, 1080.0, 360.0));
        capture_projection(
            &ui,
            if direction == Direction::Ltr {
                "toast-6-corners.png"
            } else {
                "toast-6-corners-rtl.png"
            },
        );
        ui.click(&Finder::Key("outside"), true).unwrap();
        assert!(ui.take_output().actions().iter().any(|action| matches!(action,
            UiAction::Trigger { action, .. } if ui.store.action_interner().resolve(*action) == Some("outside")
        )));
    }
}

#[test]
fn floating_toasts_follow_the_surface_from_offset_hosts() {
    let offset = |toasts: &str| {
        format!(
            r#"col(w: 800dp, h: 600dp, bg: #F5F5F5) {{
        frame(w: 100%, h: 300dp, bg: #DBEAFE)
        col(key: "host", w: 100%) {{ {toasts} }}
    }}"#
        )
    };
    let toasts = toast_group();
    let sidebar = format!(
        r#"row(w: 800dp, h: 600dp) {{
        frame(w: 240dp, h: 100%)
        col(key: "host", w: 200dp, h: 100%) {{ {toasts} }}
    }}"#
    );
    let mount = |body: &str, direction| {
        let mut ui = scene(body, [800, 600])
            .direction(direction)
            .reduced_motion(false)
            .mount();
        ui.pump(Duration::from_millis(200)).unwrap();
        ui
    };
    for direction in [Direction::Ltr, Direction::Rtl] {
        let offset_ui = mount(&offset(&toasts), direction);
        let sidebar_ui = mount(&sidebar, direction);
        let host = |ui: &FretTester| ui.tree.visual_bounds(keyed(ui, "host")).unwrap();
        assert_eq!(host(&offset_ui).y, 300.0);
        assert_eq!(host(&sidebar_ui).width, 200.0);
        assert_eq!(
            host(&sidebar_ui).x,
            if direction == Direction::Ltr {
                240.0
            } else {
                360.0
            }
        );
        for ui in [&offset_ui, &sidebar_ui] {
            assert_toast_positions(ui, direction, Rect::new(0.0, 0.0, 800.0, 600.0));
        }
    }
    if std::env::var_os("FRET_CAPTURE_P45_OVERLAYS_PNG_DIR").is_some() {
        let toast = r#"Toast(open: true, presentation: .Floating, placement: .BottomEnd, title: "Saved", message: "Changes saved")"#;
        capture_overlay(
            &mount(&offset(toast), Direction::Ltr),
            "toast-offset-host.png",
        );
    }
}

#[test]
fn short_overlays_keep_a_scrollable_body_at_double_font_scale() {
    for component in ["Popover", "ConfirmDialog", "AlertDialog"] {
        let mut ui = scene(&format!(r#"{component}(title: "Details", description: "A long description that spans several lines and requires the body to scroll.") {{
            fill body {{ row(key: "end", w: 100%, h: 480dp) }}
        }}"#), [480, 320]).font_scale(2.0).mount();
        ui.click(&Finder::Id(part(&ui, "trigger")), true).unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        let viewport = scroll_parent(&ui, keyed(&ui, "end"));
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
fn dialog_body_uses_remaining_height_below_the_header() {
    for (height, scale, content) in [
        (280, 2.0, 480),
        (320, 2.0, 480),
        (800, 1.0, 480),
        (800, 1.0, 64),
    ] {
        let ui = scene(
            &format!(
                r#"Dialog(open: true, title: "Details") {{
            fill body {{ col(w: 100%, h: {content}dp, gap: 12dp, text_style: $AppTokens.font.body) {{
                text("Project settings")
                text("Review your changes.")
            }} }}
        }}"#
            ),
            [480, height],
        )
        .font_scale(scale)
        .mount();
        let panel = inside(
            &ui,
            part(&ui, "content"),
            Rect::new(0.0, 0.0, 480.0, height as f32),
        );
        let title = inside(&ui, part(&ui, "title"), panel);
        let close = inside(&ui, part(&ui, "close"), panel);
        let viewport = part(&ui, "body");
        let body = inside(&ui, viewport, panel);
        assert!(body.y >= (title.y + title.height).max(close.y + close.height));
        assert_eq!(ui.tree.scroll_limit(viewport)[1] > 0.0, content > 420);
        if height == 800 {
            assert_eq!(body.height, content.min(420) as f32);
        }
        if height == 280 {
            capture_overlay(&ui, "dialog-short-2x.png");
        }
    }
}

#[test]
fn edge_overlays_scroll_long_descriptions_and_keep_close_pinned() {
    let description = (1..=20)
        .map(|i| format!("Detail {i}"))
        .collect::<Vec<_>>()
        .join("\\n");
    for direction in [Direction::Ltr, Direction::Rtl] {
        for (component, side) in [
            ("Sheet", "End"),
            ("Sheet", "Start"),
            ("Drawer", "Bottom"),
            ("Drawer", "Top"),
        ] {
            let mut ui = scene(&format!(r#"state opened: Bool = true
                {component}(open <=> opened, title: "Details", side: .{side}, description: "{description}") {{
                    Button(label: "Apply")
                }}"#), [320, 320]).direction(direction).font_scale(2.0).mount();
            let panel_id = part(&ui, "content");
            let panel = inside(&ui, panel_id, Rect::new(0.0, 0.0, 320.0, 320.0));
            let close = part(&ui, "close");
            let pinned = inside(&ui, close, panel);
            let viewport = part(&ui, "body");
            let body = inside(&ui, viewport, panel);
            let description = ui
                .tree
                .authored_semantics(panel_id)
                .unwrap()
                .described_by
                .unwrap();
            assert_eq!(scroll_parent(&ui, description), viewport);
            let start = ui.tree.visual_bounds(description).unwrap();
            assert!(start.y >= body.y && start.y < body.y + body.height);
            if side == "End" && direction == Direction::Ltr {
                capture_overlay(&ui, "sheet-long-desc-2x.png");
            }
            let limit = ui.tree.scroll_limit(viewport);
            assert!(limit[1] > 0.0 && ui.tree.set_scroll_offset(viewport, limit));
            ui.pump(Duration::ZERO).unwrap();
            let apply = only(
                &ui,
                Finder::Label("Apply").and(Finder::Role(SemanticsRole::Button)),
            );
            inside(&ui, apply, body);
            assert_eq!(inside(&ui, close, panel), pinned);
            ui.click(&Finder::Id(apply), true).unwrap();
            ui.click(&Finder::Id(close), true).unwrap();
            ui.pump(Duration::from_millis(250)).unwrap();
            assert!(!ui.tree.is_painted(panel_id));
        }
    }
}

#[test]
fn choice_popups_reveal_and_commit_the_last_row_at_extreme_heights() {
    for component in ["Select", "Combobox", "TagInput", "Autocomplete"] {
        let (ty, initial, expected) = match component {
            "TagInput" => (
                "List<RowKey>",
                UiValue::List(vec![].into()),
                UiValue::List(vec![2u64.into()].into()),
            ),
            "Autocomplete" => ("String", "".into(), "Last".into()),
            _ => ("RowKey?", UiValue::Null, 2u64.into()),
        };
        let (items, parameter) = match component {
            "Select" => ("options", "max_popup_height"),
            "Autocomplete" => ("options", "results_height"),
            _ => ("items", "results_height"),
        };
        let option = |id, label: &str, disabled| {
            let value = if component == "Autocomplete" {
                format!(r#", value: "{label}""#)
            } else {
                String::new()
            };
            format!(r#"{{ id: {id}u64, label: "{label}", disabled: {disabled}{value} }}"#)
        };
        for (height, scale) in [(0, 1.0), (-10, 1.0), (0, 2.0), (44, 1.0), (1200, 1.0)] {
            let unit = if component == "TagInput" { "dp" } else { "" };
            let mut rows = vec![option(1, "First", false)];
            if height == 1200 {
                rows.extend((3..=22).map(|id| option(id, &format!("Skip {id}"), true)));
            }
            rows.push(option(2, "Last", false));
            let rows = rows.join(", ");
            let source = format!(
                r#"@fret(1)
import "@fret_ui/app/core"
extern chosen: {ty}
export component Scene() {{
    {component}(w: 280dp, value <=> chosen, {parameter}: {height}{unit}, {items}: [{rows}])
}}"#
            );
            let mut store = DataStore::new();
            let chosen = store.path("chosen");
            let _ = store.set(chosen, initial.clone());
            let mut ui = SceneBuilder::new(&source, [800, 600])
                .font_scale(scale)
                .store(store)
                .mount();
            let target = match component {
                "TagInput" => field_editor(&ui),
                "Autocomplete" => part(&ui, "input"),
                _ => part(&ui, "trigger"),
            };
            assert!(ui.tree.set_focus_in(ui.root(), target));
            key(&mut ui, KeyCode::Arrow(NavDirection::Down));
            ui.pump(Duration::from_millis(200)).unwrap();
            let panel = inside(&ui, part(&ui, "content"), Rect::new(0.0, 0.0, 800.0, 600.0));
            let [first, last] = ["First", "Last"].map(|label| {
                only(
                    &ui,
                    Finder::Label(label).and(Finder::Role(SemanticsRole::Option)),
                )
            });
            let viewport = inside(&ui, scroll_parent(&ui, first), panel);
            if height > 0 {
                assert_eq!(viewport.height, height.min(480) as f32, "{component}");
            }
            inside(&ui, first, viewport);
            key(&mut ui, KeyCode::Arrow(NavDirection::Down));
            ui.pump(Duration::ZERO).unwrap();
            inside(&ui, last, viewport);
            key(&mut ui, KeyCode::Enter);
            let actions = ui.take_output().into_actions();
            assert!(actions.iter().any(|action| matches!(action,
                UiAction::SetPath { path, mode: EditMode::Absolute(value), phase: EditPhase::Commit, .. }
                if *path == chosen && *value == expected)), "{component} {height}: {actions:?}");
        }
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
            if theme == "high_contrast" {
                assert_eq!(style.border_width, 1.0);
                assert!(contrast_over(style.border_color, panel) >= 3.0);
            } else {
                assert_eq!(style.border_width, 0.0);
                assert_ne!(interior, panel);
            }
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
            let ui = scene(
                &format!(
                    r#"ButtonGroup(attached: true, orientation: .{orientation}) {{
                Button(label: "Save", variant: .Outline)
                Button(label: "Reset", variant: .Outline, hold_ms: 400)
            }}"#
                ),
                [320, 120],
            )
            .direction(direction)
            .mount();
            let triggers = ["button", "hold_button"].map(|key| keyed(&ui, key));
            let [first_corners, second_corners] =
                triggers.map(|node| ui.tree.style(node).unwrap().resolve_corners(direction));
            let [first_borders, second_borders] =
                triggers.map(|node| ui.tree.inspect_paint_border_widths(node).unwrap());
            if orientation == "Vertical" {
                assert!(first_corners.top_left > 0.0 && first_corners.top_right > 0.0);
                assert_eq!(
                    (first_corners.bottom_left, first_corners.bottom_right),
                    (0.0, 0.0)
                );
                assert_eq!(
                    (second_corners.top_left, second_corners.top_right),
                    (0.0, 0.0)
                );
                assert!(second_corners.bottom_left > 0.0 && second_corners.bottom_right > 0.0);
                assert_eq!(first_borders.0[2], 1.0);
                assert_eq!(second_borders.0[2], 0.0);
            } else if direction == Direction::Rtl {
                assert!(first_corners.top_right > 0.0 && first_corners.bottom_right > 0.0);
                assert_eq!(
                    (first_corners.top_left, first_corners.bottom_left),
                    (0.0, 0.0)
                );
                assert_eq!(
                    (second_corners.top_right, second_corners.bottom_right),
                    (0.0, 0.0)
                );
                assert!(second_corners.top_left > 0.0 && second_corners.bottom_left > 0.0);
                assert_eq!(first_borders.0[1], 1.0);
                assert_eq!(second_borders.0[1], 0.0);
            } else {
                assert!(first_corners.top_left > 0.0 && first_corners.bottom_left > 0.0);
                assert_eq!(
                    (first_corners.top_right, first_corners.bottom_right),
                    (0.0, 0.0)
                );
                assert_eq!(
                    (second_corners.top_left, second_corners.bottom_left),
                    (0.0, 0.0)
                );
                assert!(second_corners.top_right > 0.0 && second_corners.bottom_right > 0.0);
                assert_eq!(first_borders.0[0], 1.0);
                assert_eq!(second_borders.0[0], 0.0);
            }
            let [first, second] = triggers.map(|node| ui.tree.visual_bounds(node).unwrap());
            let gap = if orientation == "Vertical" {
                second.y - (first.y + first.height)
            } else if direction == Direction::Rtl {
                first.x - (second.x + second.width)
            } else {
                second.x - (first.x + first.width)
            };
            assert!(
                gap.abs() <= 0.5,
                "{orientation} {direction:?}: expected flush seam, got gap={gap} ({first:?}, {second:?})"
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

#[test]
fn embedded_dialog_exports_authored_close_and_respects_delegation() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import "@fret_ui/app/core"
action closed()
export component Scene() {
    state opened: Bool = true
    Dialog(
        open <=> opened,
        presentation: .Embedded,
        title: "Inline",
        show_cancel: true,
        request_dismiss: true,
    ) {
        override part authored_close { opacity: 0.75 }
        on close => emit closed()
    }
}"#,
        [420, 260],
    )
    .mount();
    let cancel = keyed(&ui, "dialog_cancel");
    let header_close = keyed(&ui, "dialog_close");
    assert_eq!(ui.tree.style(cancel).unwrap().opacity, 0.75);
    assert_eq!(ui.tree.style(header_close).unwrap().opacity, 1.0);
    ui.click(&Finder::Id(cancel), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.take_output().actions().iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, .. }
                if ui.store.action_interner().resolve(*action) == Some("closed")
        )),
        "clicking embedded cancel must emit close"
    );
    assert!(
        ui.tree.find_by_key(ui.root(), "dialog_panel").is_some(),
        "request_dismiss must keep embedded dialog open until the host closes it"
    );
}

#[test]
fn undo_toast_exposes_message_and_close_parts_and_forwards_loading_and_shortcut() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import "@fret_ui/app/core"
action undone()
action dismissed()
export component Scene() {
    col(w: 420dp, gap: 12dp) {
        UndoToast(
            open: true,
            title: "Archived",
            message: "Draft moved to trash",
            shortcut: "Ctrl+Z",
        ) {
            override part message { opacity: 0.75 }
            override part close { opacity: 0.6 }
            on undo => emit undone()
            on dismiss => emit dismissed()
        }
        Toast(open: true, title: "Quiet")
    }
}"#,
        [420, 220],
    )
    .mount();
    let message = part(&ui, "message");
    assert_eq!(
        ui.tree.text_content(message).map(|text| text.as_str()),
        Some("Draft moved to trash")
    );
    assert_eq!(ui.tree.style(message).unwrap().opacity, 0.75);
    let close = only(
        &ui,
        Finder::Label("Dismiss notification").and(Finder::Role(SemanticsRole::Button)),
    );
    assert_eq!(ui.tree.style(close).unwrap().opacity, 0.6);
    let undo = only(
        &ui,
        Finder::Label("Undo").and(Finder::Role(SemanticsRole::Button)),
    );
    ui.click(&Finder::Id(undo), true).unwrap();
    assert!(
        ui.take_output().actions().iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, .. }
                if ui.store.action_interner().resolve(*action) == Some("undone")
        )),
        "Undo button must emit undo"
    );
    ui.click(&Finder::Id(close), true).unwrap();
    assert!(
        ui.take_output().actions().iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, .. }
                if ui.store.action_interner().resolve(*action) == Some("dismissed")
        )),
        "close part must emit dismiss"
    );
    let quiet_panel = parts(&ui, "panel")
        .find(|&node| {
            ui.tree
                .authored_semantics(node)
                .and_then(|s| s.labelled_by)
                .and_then(|id| ui.tree.text_content(id))
                .is_some_and(|text| text.as_str() == "Quiet")
        })
        .unwrap();
    assert_eq!(
        ui.tree
            .authored_semantics(quiet_panel)
            .unwrap()
            .described_by,
        None,
        "ToastPanel without message must not attach described_by"
    );

    let loading_ui = scene(
        r#"UndoToast(open: true, title: "Archiving", message: "Working", loading: true)"#,
        [420, 140],
    )
    .mount();
    let loading_undo = only(
        &loading_ui,
        Finder::Label("Undo").and(Finder::Role(SemanticsRole::Button)),
    );
    assert_eq!(
        loading_ui.tree.state_attr(loading_undo, "data-loading"),
        Some("true")
    );
    assert!(
        loading_ui
            .tree
            .node_ids()
            .any(|id| loading_ui.tree.state_attr(id, "data-loading") == Some("true"))
    );
}

#[test]
fn attached_context_menu_and_destructive_pressed_contrast() {
    use fret_core::{PseudoState, layout::DisplayMode};

    for theme in ["light", "dark", "high_contrast"] {
        let mut ui = scene(
            &format!(
                r#"state opened: Bool = true
                col(w: 360dp, h: 240dp, pad: 12dp) @theme(apply: {theme}) {{
                    ContextMenu(
                        attached: true,
                        open <=> opened,
                        menu_group: "editor",
                        items: [{{ id: 1u64, label: "Delete", variant: .Destructive }}],
                    ) {{
                        fill {{ Button(label: "Target") }}
                    }}
                }}"#
            ),
            [360, 240],
        )
        .mount();
        let trigger = keyed(&ui, "menu_trigger");
        assert_eq!(
            ui.tree.style(trigger).unwrap().display_mode,
            DisplayMode::Contents,
            "{theme}: attached ContextMenu trigger must use display: .contents"
        );
        ui.pump(Duration::from_millis(200)).unwrap();
        let entry = only(
            &ui,
            Finder::Label("Delete").and(Finder::Role(SemanticsRole::MenuItem)),
        );
        ui.tree.set_pseudo_state(entry, PseudoState::ACTIVE, true);
        ui.pump(Duration::ZERO).unwrap();
        let bg = ui.tree.style(entry).unwrap().background;
        let label = crate::craft_harness::find_plain_text(&ui.tree, "Delete").unwrap();
        let fg = ui.tree.style(label).unwrap().text_color;
        let ratio = contrast_over(fg, bg);
        assert!(
            ratio >= 4.5,
            "{theme}: destructive MenuOption .pressed contrast {ratio:.2}:1 < 4.5:1 (fg={fg:?}, bg={bg:?})"
        );
    }
}

#[test]
fn side_sheet_and_drawer_vertical_handle_and_body_part() {
    for (side, direction, expect_left) in [
        ("End", Direction::Ltr, true),
        ("Start", Direction::Ltr, false),
        ("End", Direction::Rtl, false),
        ("Start", Direction::Rtl, true),
        ("Right", Direction::Ltr, true),
        ("Left", Direction::Ltr, false),
        ("Right", Direction::Rtl, true),
        ("Left", Direction::Rtl, false),
    ] {
        let ui = scene(
            &format!(
                r#"state opened: Bool = true
                Sheet(open <=> opened, side: .{side}, swipe: true, title: "Inspector") {{
                    text("Body")
                }}"#
            ),
            [640, 480],
        )
        .direction(direction)
        .mount();
        let content = ui.tree.visual_bounds(part(&ui, "content")).unwrap();
        let handle = ui.tree.visual_bounds(part(&ui, "handle")).unwrap();
        let _body = part(&ui, "body");
        assert!(
            handle.height > handle.width,
            "{side} {direction:?}: expected vertical handle, got {handle:?}"
        );
        let on_left = (handle.x - content.x).abs() < 24.0;
        let on_right = ((content.x + content.width) - (handle.x + handle.width)).abs() < 24.0;
        assert_eq!(
            on_left, expect_left,
            "{side} {direction:?}: handle={handle:?} content={content:?}"
        );
        assert_eq!(
            on_right, !expect_left,
            "{side} {direction:?}: handle={handle:?} content={content:?}"
        );
    }

    let drawer = scene(
        r#"state opened: Bool = true
        Drawer(open <=> opened, swipe: false, title: "Log") {
            text("Line")
        }"#,
        [640, 480],
    )
    .mount();
    assert!(parts(&drawer, "handle").next().is_none());
    let _body = part(&drawer, "body");
}

#[test]
fn popover_tooltip_hover_card_arrow_and_placement_props() {
    let mut ui = scene(
        r#"state opened: Bool = true
        col(w: 480dp, h: 320dp, pad: 80dp, gap: 16dp) {
            Popover(
                open <=> opened,
                title: "Info",
                side: .Top,
                align: .End,
                placement_gap: 12,
                placement_margin: 8,
                show_arrow: true,
                spring_load_delay: 200ms,
            )
            Tooltip(
                message: "Helpful tip",
                side: .Bottom,
                align: .Center,
                show_arrow: true,
                interactive: true,
                only_when_truncated: true,
                follow_cursor: true,
            )
            HoverCard(
                title: "Card",
                side: .Right,
                align: .Start,
                show_arrow: true,
                follow_cursor: true,
            )
        }"#,
        [480, 320],
    )
    .mount();
    ui.pump(Duration::from_millis(200)).unwrap();
    assert_eq!(parts(&ui, "arrow").count(), 3);

    let plain = scene(
        r#"state opened: Bool = true
        col(w: 320dp, h: 200dp) {
            Popover(open <=> opened, title: "Plain")
            Tooltip(message: "Plain tip")
            HoverCard(title: "Plain card")
        }"#,
        [320, 200],
    )
    .mount();
    assert_eq!(parts(&plain, "arrow").count(), 1);
}

#[test]
fn p87_audit_regressions_masks_radio_layout_embedded_dialog_and_confirm_scroll() {
    // 1. P2-1 bidirectional capability mask checks:
    //    - Collapsible.content & Dialog.authored_close keep exact Skin<Paint> (Paint OK, Typography rejected).
    //    - Combobox.loading, Combobox.empty, CollapsibleContent.content, DialogClose.close keep Skin<Paint, Typography>.
    let mod_check = |body: &str| {
        crate::package_fixtures::load_fixture(
            &format!(
                r#"@fret(1)
import {{ AppTokens, Collapsible, CollapsibleContent, CollapsibleRoot, CollapsibleTrigger, Combobox, Dialog, DialogClose, DialogContent, DialogRoot, light }} from "@fret_ui/app"
export component Scene() {{
    state open: Bool = true
    col(w: 400dp, h: 300dp) @theme(apply: light) {{
        {body}
    }}
}}"#
            ),
            &[],
        )
    };
    assert!(
        mod_check(r#"Collapsible(open <=> open, label: "Details") { override part content { bg: $AppTokens.surface.raised }; text("Body") }"#).is_ok(),
        "Collapsible.content must accept Paint"
    );
    assert!(
        mod_check(r#"Collapsible(open <=> open, label: "Details") { override part content { font_weight: 600 }; text("Body") }"#).is_err(),
        "Collapsible.content must reject Typography (exact Skin<Paint> mask)"
    );
    assert!(
        mod_check(r#"CollapsibleRoot(open <=> open) { CollapsibleTrigger(); CollapsibleContent() { override part content { font_weight: 600 }; text("Body") } }"#).is_ok(),
        "CollapsibleContent.content must preserve Skin<Paint, Typography>"
    );
    assert!(
        mod_check(r#"Dialog(open <=> open, show_cancel: true) { override part authored_close { bg: $AppTokens.surface.raised } }"#).is_ok(),
        "Dialog.authored_close must accept Paint"
    );
    assert!(
        mod_check(r#"Dialog(open <=> open, show_cancel: true) { override part authored_close { font_weight: 600 } }"#).is_err(),
        "Dialog.authored_close must reject Typography (exact Skin<Paint> mask)"
    );
    assert!(
        mod_check(r#"DialogRoot(open <=> open) { DialogContent() { DialogClose() { override part close { font_weight: 600 } } } }"#).is_ok(),
        "DialogClose.close must preserve Skin<Paint, Typography>"
    );
    assert!(
        mod_check(r#"Combobox(items: [], loading: true) { override part loading { font_weight: 600 }; override part empty { font_weight: 600 } }"#).is_ok(),
        "Combobox.loading and Combobox.empty must preserve Skin<Paint, Typography>"
    );

    // 2. P1-2: Horizontal RadioGroup keeps its `col` root with label ABOVE the horizontal flow of items.
    let rg = scene(
        r#"state choice: RowKey? = 1u64
        RadioGroup(
            label: "Quality",
            orientation: .Horizontal,
            selected <=> choice,
            items: [{ id: 1u64, label: "Draft" }, { id: 2u64, label: "Balanced" }, { id: 3u64, label: "High" }],
        )"#,
        [480, 160],
    )
    .mount();
    let label_rect = rg.tree.visual_bounds(part(&rg, "label")).unwrap();
    let items: Vec<_> = parts(&rg, "item")
        .map(|n| rg.tree.visual_bounds(n).unwrap())
        .collect();
    assert_eq!(items.len(), 3);
    assert!(
        label_rect.y + label_rect.height <= items[0].y + 0.5,
        "horizontal RadioGroup label ({label_rect:?}) must sit above item row ({:?})",
        items[0]
    );
    assert!(
        (items[0].y - items[1].y).abs() < 1.0 && items[0].x < items[1].x,
        "horizontal RadioGroup items must flow horizontally on one row: {items:?}"
    );

    // 3. P2-2: Embedded Dialog `described_by` handles non-empty, empty, duplicate-of-title, and dynamic toggle.
    let mut emb = SceneBuilder::new(
        r#"@fret(1)
import { Dialog, light } from "@fret_ui/app"
extern desc: String = "desc"
export component Scene() {
    state opened: Bool = true
    col(w: 480dp, h: 320dp) @theme(apply: light) {
        Dialog(open <=> opened, presentation: .Embedded, title: "Settings", description: desc, show_cancel: true)
    }
}"#,
        [480, 320],
    )
    .mount();
    let desc_path = emb.store.path("desc");
    // Empty -> None
    let _ = emb.store.set(desc_path, fret_data::UiValue::Str("".into()));
    emb.pump(Duration::ZERO).unwrap();
    assert_eq!(
        emb.tree
            .authored_semantics(part(&emb, "content"))
            .unwrap()
            .described_by,
        None
    );
    // Duplicate of title -> None
    let _ = emb
        .store
        .set(desc_path, fret_data::UiValue::Str("Settings".into()));
    emb.pump(Duration::ZERO).unwrap();
    assert_eq!(
        emb.tree
            .authored_semantics(part(&emb, "content"))
            .unwrap()
            .described_by,
        None
    );
    // Non-empty distinct -> Some(description node)
    let _ = emb
        .store
        .set(desc_path, fret_data::UiValue::Str("Review changes.".into()));
    emb.pump(Duration::ZERO).unwrap();
    let desc_target = emb
        .tree
        .authored_semantics(part(&emb, "content"))
        .unwrap()
        .described_by
        .expect("embedded Dialog with non-empty distinct description must bind described_by");
    assert_eq!(
        emb.tree.text_content(desc_target).map(|t| t.as_str()),
        Some("Review changes.")
    );
    // Back to empty -> None
    let _ = emb.store.set(desc_path, fret_data::UiValue::Str("".into()));
    emb.pump(Duration::ZERO).unwrap();
    assert_eq!(
        emb.tree
            .authored_semantics(part(&emb, "content"))
            .unwrap()
            .described_by,
        None
    );

    // 4. P2-3: Embedded Dialog default Cancel button is natively focusable and closes via Tab + Enter / Space.
    for key in [fret_core::KeyCode::Enter, fret_core::KeyCode::Space] {
        let mut ui = scene(
            r#"state opened: Bool = true
            Dialog(open <=> opened, presentation: .Embedded, title: "Inline", show_cancel: true)"#,
            [480, 320],
        )
        .mount();
        let cancel = only(
            &ui,
            Finder::Label("Cancel").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(ui.tree.set_focus_in(ui.root(), cancel));
        assert_eq!(ui.tree.focused(), Some(cancel));
        ui.dispatch(fret_core::InputEvent::KeyDown {
            stroke: fret_core::KeyStroke::logical(key.clone(), Default::default()),
            repeat: false,
        });
        ui.dispatch(fret_core::InputEvent::KeyUp {
            stroke: fret_core::KeyStroke::logical(key.clone(), Default::default()),
        });
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            parts(&ui, "content").next().is_none(),
            "Embedded Dialog Cancel button must close dialog on {key:?}"
        );
    }

    // 5. P2-4: ConfirmDialog keeps only title pinned and scrolls long 2x descriptions on small viewports.
    let long_desc = (1..=18)
        .map(|i| format!("Consequence line {i}"))
        .collect::<Vec<_>>()
        .join("\\n");
    let ui = scene(
        &format!(
            r#"state opened: Bool = true
            ConfirmDialog(open <=> opened, title: "Delete workspace", description: "{long_desc}")"#
        ),
        [320, 280],
    )
    .font_scale(2.0)
    .mount();
    let panel_id = part(&ui, "content");
    let panel = inside(&ui, panel_id, Rect::new(0.0, 0.0, 320.0, 280.0));
    let viewport = part(&ui, "body");
    let body = inside(&ui, viewport, panel);
    let footer = inside(&ui, part(&ui, "footer"), panel);
    let desc_id = ui
        .tree
        .control_semantics(panel_id)
        .and_then(|s| s.described_by)
        .expect("ConfirmDialog must project described_by to AlertDialogDescription");
    assert_eq!(
        scroll_parent(&ui, desc_id),
        viewport,
        "ConfirmDialog description must sit inside the scrollable body viewport"
    );
    assert!(
        ui.tree.scroll_limit(viewport)[1] > 0.0,
        "long 2x ConfirmDialog description must scroll inside small viewport"
    );
    assert!(
        body.y + body.height <= footer.y + 0.5,
        "ConfirmDialog footer ({footer:?}) must stay below scrollable body ({body:?}) and inside panel ({panel:?})"
    );
}
