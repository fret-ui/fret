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
        ui.take_output().actions.iter().any(|action| matches!(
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
        ui.take_output().actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, .. }
                if ui.store.action_interner().resolve(*action) == Some("undone")
        )),
        "Undo button must emit undo"
    );
    ui.click(&Finder::Id(close), true).unwrap();
    assert!(
        ui.take_output().actions.iter().any(|action| matches!(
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
    assert_eq!(parts(&plain, "arrow").count(), 0);
}
