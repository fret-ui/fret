use super::{center, settle, visual};
use crate::craft_harness::{SceneBuilder, color_contrast, keyed, save_capture};
use fret_core::{
    InputEvent, Modifiers, NodeId,
    input::{PointerButton, PointerId, PointerPhase},
    layout::Direction,
};
use fret_test::{FretTester, golden::CpuGoldenRenderer};
use std::{path::PathBuf, time::Duration};

fn capture(ui: &FretTester, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_P47_PNG_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = CpuGoldenRenderer::default()
            .capture(ui)
            .unwrap()
            .into_image();
        save_capture(&image, &dir.join(name));
    }
}

const PALETTES: [(&str, &str); 4] = [
    ("studio_dark", "studio_app_dark"),
    ("slate_dark", "studio_app_slate_dark"),
    ("studio_light", "studio_app_light"),
    ("studio_high_contrast", "studio_app_high_contrast"),
];

#[test]
fn resolved_studio_and_app_palettes_meet_contrast_targets() {
    // Probe resolved colors including aliases in the same scope as the controls.
    let mut probes = String::new();
    for (schema, fields) in [
        (
            "Studio",
            "surface.frame surface.panel surface.section surface.control surface.viewport border.control focus.color focus.invalid_color scrollbar.track_hover scrollbar.thumb scrollbar.thumb_hover scrollbar.thumb_dragging accent.text",
        ),
        (
            "App",
            "surface.base surface.raised surface.elevated border.default border.strong slider.track control.scroll_track_hover text.placeholder accent.selection accent.selection_hover accent.selection_active status.info_solid status.warning_solid status.success_solid status.danger_solid status.info_on_solid status.warning_on_solid status.success_on_solid status.danger_on_solid",
        ),
    ] {
        let common = "surface.overlay surface.input surface.hover surface.pressed surface.track text.primary text.secondary text.muted text.on_accent accent.primary accent.hover accent.active border.focus status.info status.warning status.success status.danger status.info_tint status.warning_tint status.success_tint status.danger_tint";
        for field in fields.split_whitespace().chain(common.split_whitespace()) {
            probes.push_str(&format!(
                "frame(w: 1dp, h: 1dp, key: \"{schema}.{field}\", bg: ${schema}Tokens.{field})\n"
            ));
        }
    }
    for (studio, app) in PALETTES {
        let source = format!(
            r#"@fret(1)
import {{ StudioTokens, {studio}, {app} }} from "@fret_ui/studio/themes"
import {{ AppTokens }} from "@fret_ui/app/themes"
export component Scene() {{
    col(w: 100%, h: 100%) @theme(apply: [{studio}, {app}]) {{
        {probes}
    }}
}}
"#
        );
        let ui = SceneBuilder::new(&source, [128, 160]).mount();
        let color = |schema: &str, field: &str| {
            ui.tree
                .style(keyed(&ui, &format!("{schema}.{field}")))
                .unwrap()
                .background
        };
        for (s, a) in [
            ("surface.frame", "surface.base"),
            ("surface.panel", "surface.raised"),
            ("surface.section", "surface.elevated"),
            ("focus.color", "border.focus"),
        ] {
            assert_eq!(color("Studio", s), color("App", a), "{studio} {s} vs {a}");
        }
        for schema in ["App", "Studio"] {
            let check = |fg: &str, bg: &str, min: f32| {
                let ratio = color_contrast(color(schema, fg), color(schema, bg));
                assert!(ratio >= min, "{studio} {schema} {fg} on {bg}: {ratio}");
            };
            let surfaces = if schema == "App" {
                "surface.base surface.raised surface.elevated surface.overlay surface.input surface.hover surface.pressed surface.track"
            } else {
                "surface.frame surface.panel surface.section surface.control surface.viewport surface.overlay surface.input surface.pressed surface.track"
            };
            for bg in surfaces.split_whitespace() {
                for fg in [
                    "text.primary",
                    "text.secondary",
                    "text.muted",
                    "status.danger",
                    "status.success",
                    "status.info",
                    "status.warning",
                ] {
                    check(fg, bg, 4.5);
                }
                check("border.focus", bg, 3.0);
                if schema == "App" {
                    check("text.placeholder", bg, 4.5);
                    for fg in [
                        "border.default",
                        "border.strong",
                        "slider.track",
                        "accent.primary",
                        "accent.hover",
                        "accent.active",
                    ] {
                        check(fg, bg, 3.0);
                    }
                } else {
                    check("accent.text", bg, 4.5);
                    check("focus.color", bg, 3.0);
                    check("focus.invalid_color", bg, 3.0);
                }
            }
            for bg in ["accent.primary", "accent.hover", "accent.active"] {
                check("text.on_accent", bg, 4.5);
            }
            for status in [
                "status.info",
                "status.warning",
                "status.success",
                "status.danger",
            ] {
                check(status, &format!("{status}_tint"), 4.5);
                if schema == "App" {
                    check(
                        &format!("{status}_on_solid"),
                        &format!("{status}_solid"),
                        4.5,
                    );
                }
            }
            if schema == "Studio" {
                // Check actual control fills separately from structural dividers and disabled ink.
                for bg in [
                    "surface.panel",
                    "surface.section",
                    "surface.control",
                    "surface.input",
                    "surface.overlay",
                ] {
                    let ratio = crate::craft_harness::contrast_over(
                        color("Studio", "border.control"),
                        color("Studio", bg),
                    );
                    if matches!(studio, "studio_dark" | "studio_light") {
                        assert!((1.12..=2.2).contains(&ratio), "{studio} on {bg}: {ratio}");
                    } else {
                        assert!(ratio >= 3.0, "{studio} on {bg}: {ratio}");
                    }
                }
                for fg in ["text.primary", "text.secondary"] {
                    check(fg, "surface.hover", 4.5);
                }
                for fg in [
                    "scrollbar.thumb",
                    "scrollbar.thumb_hover",
                    "scrollbar.thumb_dragging",
                ] {
                    for bg in surfaces
                        .split_whitespace()
                        .chain(["scrollbar.track_hover", "surface.hover"])
                    {
                        check(fg, bg, 3.0);
                    }
                }
            } else {
                for fg in ["text.muted", "text.secondary", "text.primary"] {
                    check(fg, "control.scroll_track_hover", 3.0);
                }
                for bg in [
                    "accent.selection",
                    "accent.selection_hover",
                    "accent.selection_active",
                ] {
                    check("text.on_accent", bg, 4.5);
                }
            }
        }
    }
}

#[test]
fn studio_typography_and_embedded_app_controls() {
    for (studio, app) in PALETTES {
        let source = format!(
            r#"@fret(1)
import {{ StudioTokens, {studio}, {app}, IconButton, ToggleButton }} from "@fret_ui/studio"
import {{ Icons }} from "@fret_ui/icons"
import {{ Button, Checkbox, Input, Select, Switch, Badge, RadioGroup, Dialog, Popover, Tooltip, Toast }} from "@fret_ui/app/core"
export component Scene() {{
    state format: String? = "PNG"
    col(w: 100vw, h: 100vh, pad: 20dp, gap: 14dp, bg: $StudioTokens.surface.frame, color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body, font_family: $StudioTokens.font.ui) @theme(apply: [{studio}, {app}]) {{
        row(w: 100%, align_y: .center, gap: 8dp) {{
            text("Export settings", key: "heading", font_size: 1rem, font_weight: 600, w: 1fr)
            Badge(label: "Ready", tone: .Success, dot: true)
        }}
        row(w: 100%, gap: 14dp, h: 1fr) {{
            col(w: 1fr, h: 100%, pad: 16dp, gap: 14dp, bg: $StudioTokens.surface.panel, radius: $StudioTokens.radius.lg) {{
                text("Scene", font_weight: 600)
                row(gap: 6dp) {{
                    IconButton(key: "reset", label: "Reset", icon: $Icons.reset)
                    ToggleButton(label: "Include", icon: $Icons.check, checked: true)
                }}
                Checkbox(label: "Include hidden layers", checked: true)
                Switch(label: "Auto-save", checked: true)
                RadioGroup(label: "Range", items: [{{ id: 1u64, label: "All frames" }}, {{ id: 2u64, label: "Selection" }}], selected: 1u64)
            }}
            col(w: 1fr, h: 100%, pad: 16dp, gap: 14dp, bg: $StudioTokens.surface.panel, radius: $StudioTokens.radius.lg) {{
                text("Output", font_weight: 600)
                Input(label: "File name", value: "scene-01")
                Select(label: "Format", items: ["PNG", "JPEG"], value <=> format)
                row(gap: 8dp) {{
                    Button(label: "Export")
                    Button(label: "Cancel", variant: .Outline)
                }}
            }}
        }}
        row(gap: 8dp) {{
            Dialog()
            Popover()
            Tooltip(message: "Export the current scene")
            Toast()
        }}
    }}
}}
"#
        );
        let ui = SceneBuilder::new(&source, [620, 396]).mount();
        for key in ["heading", "reset"] {
            assert_eq!(
                ui.tree.effective_font_family(keyed(&ui, key)),
                Some("Inter Variable")
            );
        }
        if matches!(studio, "studio_dark" | "studio_light") {
            capture(
                &ui,
                &format!(
                    "studio-app-bridge-{}.png",
                    studio.trim_start_matches("studio_")
                ),
            );
        }
    }
}

fn wheel(ui: &mut FretTester, view: NodeId) {
    let point = center(visual(ui, view));
    let _ = ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
    ui.pump(Duration::from_millis(16)).unwrap();
    let before = ui.tree.scroll_offset(view)[1];
    let limit = ui.tree.scroll_limit(view)[1];
    let delta = if before >= limit { -48.0 } else { 48.0 };
    let response = ui.dispatch(InputEvent::Wheel {
        id: PointerId::Mouse,
        point,
        delta: [0.0, delta],
        modifiers: Modifiers::default(),
    });
    ui.pump(Duration::from_millis(16)).unwrap();
    let after = ui.tree.scroll_offset(view)[1];
    assert!(
        response.consumed && (after - before) * delta > 0.0,
        "viewport {view:?} at {point:?}, target {:?}, offset {before} -> {after}, limit {limit}",
        response.target
    );
}

#[test]
fn overlay_tracks_follow_hover_scroll_and_direction() {
    for (direction, lang) in [(Direction::Ltr, "ltr"), (Direction::Rtl, "rtl")] {
        for policy in ["always", "hover", "scrolling", "never"] {
            let mut ui = SceneBuilder::new(
                &format!(
                    r#"@fret(1)
import {{ StudioScrollArea }} from "@fret_ui/studio"
export component Scene() {{
    StudioScrollArea(visibility: .{policy}, orientation: .Both, w: 180dp, h: 100dp) {{
        fill {{ frame(w: 320dp, h: 800dp) }}
    }}
}}
"#
                ),
                [180, 100],
            )
            .direction(direction)
            .mount();
            let view = keyed(&ui, "scroll_area_viewport");
            let track = keyed(&ui, "scroll_area_track");
            let opacity = |ui: &FretTester| ui.tree.style(track).unwrap().opacity;
            assert_eq!(visual(&ui, view).width, 180.0);
            assert_eq!(
                opacity(&ui),
                if policy == "always" { 1.0 } else { 0.0 },
                "{policy}"
            );
            let point = center(visual(&ui, view));
            let _ = ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
            ui.pump(Duration::from_millis(16)).unwrap();
            assert_eq!(
                opacity(&ui),
                if matches!(policy, "always" | "hover") {
                    1.0
                } else {
                    0.0
                },
                "{policy}"
            );
            wheel(&mut ui, view);
            assert_eq!(
                opacity(&ui),
                if policy == "never" { 0.0 } else { 1.0 },
                "{policy}"
            );
            if policy != "never" {
                assert_eq!(
                    visual(&ui, track).x,
                    if lang == "rtl" { 0.0 } else { 172.0 }
                );
                assert_eq!(
                    visual(&ui, keyed(&ui, "scroll_area_horizontal_track")).y,
                    92.0
                );
                assert!(visual(&ui, keyed(&ui, "scroll_area_thumb")).height >= 24.0);
            }
            let _ = ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [-10.0, -10.0]));
            settle(&mut ui);
            assert_eq!(
                opacity(&ui),
                if policy == "always" { 1.0 } else { 0.0 },
                "{policy}"
            );
        }
    }
}

#[test]
fn gutter_placement_reserves_track_inset_without_overlap_in_app_and_studio() {
    for (name, package, vp_key, track_key, expected_track) in [
        (
            "ScrollArea",
            "app",
            "scroll_area_viewport",
            "scroll_area_track",
            10.0,
        ),
        (
            "StudioScrollArea",
            "studio",
            "scroll_area_viewport",
            "scroll_area_track",
            8.0,
        ),
    ] {
        for direction in [Direction::Ltr, Direction::Rtl] {
            let source = format!(
                r#"@fret(1)
import {{ {name} }} from "@fret_ui/{package}"
export component Scene() {{
    {name}(w: 180dp, h: 100dp, visibility: .always, placement: .Gutter) {{
        frame(key: "content_item", w: 100%, h: 400dp)
    }}
}}
"#
            );
            let ui = SceneBuilder::new(&source, [180, 100])
                .direction(direction)
                .mount();
            let view = visual(&ui, keyed(&ui, vp_key));
            let content = visual(&ui, keyed(&ui, "content_item"));
            let track = visual(&ui, keyed(&ui, track_key));
            assert_eq!(view.width, 180.0, "{name} {direction:?}");
            assert_eq!(
                content.width,
                180.0 - expected_track,
                "{name} {direction:?}"
            );
            assert_eq!(track.width, expected_track, "{name} {direction:?}");
            if direction == Direction::Rtl {
                assert_eq!(track.x, 0.0, "{name} rtl");
                assert_eq!(content.x, expected_track, "{name} rtl");
            } else {
                assert_eq!(content.x, 0.0, "{name} ltr");
                assert_eq!(track.x, content.width, "{name} ltr");
            }
        }
    }
}

#[test]
fn horizontal_scroll_reverses_content_without_a_vertical_track() {
    let source = r#"@fret(1)
import { StudioScrollArea } from "@fret_ui/studio"
export component Scene() {
    StudioScrollArea(orientation: .Horizontal, visibility: .always, reverse: true, w: 160dp, h: 72dp) {
        fill {
            frame(key: "first", w: 128dp, h: 48dp)
            frame(key: "last", w: 128dp, h: 48dp)
        }
    }
}
"#;
    let ui = SceneBuilder::new(source, [160, 72]).mount();
    let view = keyed(&ui, "scroll_area_viewport");
    assert!(
        ui.tree
            .find_by_key(ui.root(), "scroll_area_track")
            .is_none()
    );
    assert!(visual(&ui, keyed(&ui, "last")).x < visual(&ui, keyed(&ui, "first")).x);
    assert_eq!(ui.tree.scroll_limit(view), [96.0, 0.0]);
    assert_eq!(
        visual(&ui, keyed(&ui, "scroll_area_horizontal_thumb")).height,
        6.0
    );
}

#[test]
fn studio_scroll_panes_share_the_full_viewport() {
    const SCENE: &str = r#"@fret(1)
import { StudioScrollArea, StudioTokens, slate_dark } from "@fret_ui/studio"
component Pane(title: String, visibility: Visibility) {
    col(w: 1fr, h: 100%, bg: $StudioTokens.surface.panel, radius: $StudioTokens.radius.md) {
        row(w: 100%, pad: 10dp, bg: $StudioTokens.surface.section) {
            text(title, font_weight: 600)
        }
        StudioScrollArea(w: 100%, h: 1fr, visibility: visibility, label: title) {
            fill {
                for name in ["Camera", "Key light", "Fill light", "Backdrop", "Ground", "Rig", "Character", "Props", "Materials", "Textures", "Reflections", "Atmosphere", "Compositor", "Output"] key name {
                    row(w: 100%, h: 28dp, pad_x: 12dp, gap: 8dp, align_y: .center) {
                        frame(w: 6dp, h: 6dp, radius: 3dp, bg: $StudioTokens.accent.text)
                        text(name, selectable: false)
                    }
                }
            }
        }
    }
}
export component Scene() {
    row(w: 100vw, h: 100vh, pad: 16dp, gap: 12dp, bg: $StudioTokens.surface.frame, color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body) @theme(apply: slate_dark) {
        Pane(title: "Overlay", visibility: .hover)
        Pane(title: "Always", visibility: .always)
    }
}
"#;
    for (direction, lang) in [(Direction::Ltr, "ltr"), (Direction::Rtl, "rtl")] {
        let mut ui = SceneBuilder::new(SCENE, [520, 272])
            .direction(direction)
            .mount();
        let view = keyed(&ui, "scroll_area_viewport");
        assert_eq!(visual(&ui, view).width, 238.0);
        wheel(&mut ui, view);
        capture(&ui, &format!("studio-scrollarea-panes-{lang}.png"));
    }
}

#[test]
fn minimum_thumb_length_tracks_hud_scale_on_both_axes() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { StudioScrollArea } from "@fret_ui/studio"
export component Scene() {
    StudioScrollArea(w: 180dp, h: 120dp, orientation: .Both, visibility: .always) {
        fill { frame(w: 4000dp, h: 4000dp) }
    }
}
"#,
        [400, 300],
    )
    .mount();
    for scale in [0.75, 1.0, 2.0] {
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(ui.viewport(), 1.0, 1.0).with_hud_scale(scale),
        );
        settle(&mut ui);
        let vertical = visual(&ui, keyed(&ui, "scroll_area_thumb"));
        let horizontal = visual(&ui, keyed(&ui, "scroll_area_horizontal_thumb"));
        assert_eq!([vertical.height, horizontal.width], [24.0 * scale; 2]);
        assert_eq!([vertical.width, horizontal.height], [6.0 * scale; 2]);
    }
}

fn drag_to_end(ui: &mut FretTester, view: NodeId, component: &str) {
    let (track_key, thumb_key) = if matches!(component, "ContextMenu" | "CommandPalette") {
        ("studio_scroll_area_track", "studio_scroll_area_thumb")
    } else {
        ("scroll_area_track", "scroll_area_thumb")
    };
    let track = keyed(ui, track_key);
    let thumb = keyed(ui, thumb_key);
    let owner = ui.base.part_owner(track).unwrap();
    let grip = ui.base.part_owner(thumb).unwrap();
    assert_eq!(owner.control(), grip.control());
    assert!(matches!(
        (owner.part().0, grip.part().0),
        ("vertical_track", "vertical_thumb") | ("track", "thumb")
    ));
    let rail = visual(ui, track);
    let start = center(visual(ui, thumb));
    let end = [start[0], rail.y + rail.height - 1.0];
    let mouse = |phase: PointerPhase, point| phase.at(PointerId::Mouse, point);
    ui.dispatch(mouse(PointerPhase::Move([0.0; 2]), start));
    ui.pump(Duration::from_millis(16)).unwrap();
    assert_eq!(ui.tree.style(track).unwrap().opacity, 1.0, "{component}");
    let down = ui.dispatch(mouse(PointerPhase::Down(PointerButton::Primary), start));
    assert_eq!(down.target, Some(thumb), "{component} {rail:?} {start:?}");
    ui.dispatch(mouse(PointerPhase::Move([0.0, end[1] - start[1]]), end));
    ui.pump(Duration::from_millis(16)).unwrap();
    ui.dispatch(mouse(PointerPhase::Up(PointerButton::Primary), end));
    settle(ui);
    ui.pump(Duration::from_millis(16)).unwrap();
    let limit = ui.tree.scroll_limit(view)[1];
    let after = ui.tree.scroll_offset(view)[1];
    // ContextMenu includes the popup's trailing padding in its scroll extent.
    let padding = if component == "ContextMenu" { 4.0 } else { 0.0 };
    assert!(
        limit > 0.0 && (after - limit).abs() < padding + 0.5,
        "{component} {after} / {limit}, rail {rail:?}, thumb {:?}",
        visual(ui, thumb)
    );
}

fn pane_viewport(ui: &FretTester) -> NodeId {
    let area = keyed(ui, "scroll_area");
    let state = ui.base.state(ui.base.control(area).unwrap()).unwrap();
    let view = state.part(fret_base::PartId("viewport")).unwrap();
    assert_eq!(ui.tree.parent(view), Some(area));
    assert!(
        state
            .part(fret_base::PartId("vertical_thumb"))
            .or_else(|| state.part(fret_base::PartId("thumb")))
            .is_some()
    );
    view
}

#[test]
fn pane_scroll_owners_receive_wheel_input() {
    for (component, args, row) in [
        (
            "DataTable",
            "viewport_height: 96dp, rows",
            r#"{id: $u64, cells: [{id: 1u64, label: "Row $"}]}"#,
        ),
        (
            "LogConsole",
            "view_height: 96dp, filters: false, rows",
            r#"{id: $u64, message: "Message $"}"#,
        ),
        (
            "TreeOutliner",
            "mode: .Inline, view_height: 96dp, items",
            r#"{id: $u64, label: "Node $"}"#,
        ),
        (
            "ContextMenu",
            "plugin_menus",
            r#"{id: $u64, label: "Action $"}"#,
        ),
        (
            "CommandPalette",
            "open <=> opened, commands",
            r#"{id: $u64, label: "Command $"}"#,
        ),
    ] {
        let count = if matches!(component, "ContextMenu" | "CommandPalette") {
            20
        } else {
            8
        };
        let rows = (1..=count)
            .map(|n| row.replace('$', &n.to_string()))
            .collect::<Vec<_>>()
            .join(",");
        let state = if component == "CommandPalette" {
            "state opened: Bool = false"
        } else {
            ""
        };
        let source = format!(
            r#"@fret(1)
import {{ {component} }} from "@fret_ui/studio"
export component Scene() {{
    {state}
    col(w: 100vw, h: 100vh) {{
        {component}({args}: [{rows}])
    }}
}}
"#
        );
        let mut ui = SceneBuilder::new(&source, [480, 420]).mount();
        if component == "CommandPalette" {
            ui.click(
                &fret_test::Finder::Label("Command palette").and(fret_test::Finder::Role(
                    fret_core::semantics::SemanticsRole::Button,
                )),
                true,
            )
            .unwrap();
            ui.pump(Duration::from_millis(200)).unwrap();
        } else if component == "ContextMenu" {
            crate::craft_harness::key_down(&mut ui, fret_core::KeyCode::Tab);
            crate::craft_harness::key_down(&mut ui, fret_core::KeyCode::ContextMenu);
            ui.pump(Duration::from_millis(200)).unwrap();
        }
        settle(&mut ui);
        let viewport = |ui: &FretTester| match component {
            "ContextMenu" => keyed(ui, "context_panel"),
            "CommandPalette" => super::part_in(ui, ui.root(), "results"),
            _ => pane_viewport(ui),
        };
        let view = viewport(&ui);
        assert!(
            ui.tree.scroll_limit(view)[1] > 48.0,
            "{component} {:?}",
            visual(&ui, view)
        );
        wheel(&mut ui, view);
        assert_eq!(viewport(&ui), view, "{component}");
        drag_to_end(&mut ui, view, component);
        let caption = match component {
            "DataTable" => "Row 8",
            "LogConsole" => "Message 8",
            "TreeOutliner" => "Node 8",
            "ContextMenu" => "Action 20",
            "CommandPalette" => "Command 20",
            _ => unreachable!(),
        };
        let last = visual(&ui, crate::craft_harness::required_text(&ui, caption));
        let bounds = visual(&ui, view);
        assert!(
            last.y >= bounds.y && last.y + last.height <= bounds.y + bounds.height + 0.5,
            "{component} {last:?} outside {bounds:?}"
        );
        let collection = match component {
            "CommandPalette" => Some((view, "results", "option")),
            "ContextMenu" => Some((keyed(&ui, "context_panel"), "content", "entry")),
            _ => None,
        };
        if let Some((panel, part, item)) = collection {
            let owner = ui.base.part_owner(panel).unwrap();
            assert_eq!(owner.part().0, part);
            let state = ui.base.state(owner.control()).unwrap();
            let rows: Vec<_> = state
                .parts()
                .iter()
                .filter(|p| p.owner().part().0 == item)
                .collect();
            assert_eq!(rows.len(), count);
            let last = visual(&ui, rows.last().unwrap().node());
            assert!(
                visual(&ui, view).intersection(last).is_some(),
                "{component} {last:?}"
            );
        }
    }
}

#[test]
fn nested_studio_scroll_chains_only_when_requested() {
    for (policy, propagates) in [("Contain", false), ("Propagate", true)] {
        let source = format!(
            r#"@fret(1)
import {{ StudioScrollArea }} from "@fret_ui/studio"
export component Scene() {{
    scroll_view(key: "outer", w: 200dp, h: 180dp, axis: .y) {{
        col(w: 100%, h: .fit) {{
            StudioScrollArea(h: 100dp, overscroll: .{policy}, content_padding: 4dp) {{
                fill {{ frame(h: 300dp, w: 100%) }}
            }}
            frame(h: 400dp)
        }}
    }}
}}
"#
        );
        let mut ui = SceneBuilder::new(&source, [200, 180]).mount();
        let inner = pane_viewport(&ui);
        let outer = keyed(&ui, "outer");
        wheel(&mut ui, inner);
        assert_eq!(ui.tree.scroll_offset(outer)[1], 0.0);
        let limit = ui.tree.scroll_limit(inner)[1];
        assert!(ui.tree.set_scroll_offset(inner, [0.0, limit]));
        settle(&mut ui);
        let point = center(visual(&ui, inner));
        let _ = ui.dispatch(InputEvent::Wheel {
            id: PointerId::Mouse,
            point,
            delta: [0.0, 24.0],
            modifiers: Modifiers::default(),
        });
        settle(&mut ui);
        assert_eq!(ui.tree.scroll_offset(inner)[1], limit);
        assert_eq!(
            ui.tree.scroll_offset(outer)[1],
            if propagates { 24.0 } else { 0.0 }
        );
    }
}

#[test]
fn virtual_tree_recycles_rows_and_reveals_the_last_key() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { TreeOutliner } from "@fret_ui/studio"
export component Scene() {
    TreeOutliner(view_height: 96dp, row_capacity: 16, w: 300dp)
}
"#,
        [300, 160],
    )
    .mount();
    let root = keyed(&ui, "outline");
    let control = ui.base.control(root).unwrap();
    ui.with_mount(|tree, store, base, _| {
        let rows = (1..=200u64).map(|id| fret_base::TreeRow::new_typed(id, "Layer"));
        base.set_tree_view_rows_by_key(tree, store, control, rows)
            .unwrap();
    })
    .unwrap();
    settle(&mut ui);
    let view = keyed(&ui, "rows");
    let resident = |ui: &FretTester, id: u64| {
        ui.base
            .tree_view(control)
            .unwrap()
            .row_node_by_key(&id.into())
            .is_some()
    };
    assert!(resident(&ui, 1) && !resident(&ui, 200));
    let content = ui
        .base
        .state(control)
        .unwrap()
        .part(fret_base::PartId("content"))
        .unwrap();
    assert_eq!(ui.base.part_owner(content).unwrap().control(), control);
    wheel(&mut ui, view);
    drag_to_end(&mut ui, view, "virtual tree");
    assert!(!resident(&ui, 1) && resident(&ui, 200));
    assert!(ui.tree.set_scroll_offset(view, [0.0; 2]));
    settle(&mut ui);
    assert!(ui.tree.set_focus_in(ui.root(), root));
    crate::craft_harness::key_down(&mut ui, fret_core::KeyCode::End);
    settle(&mut ui);
    assert!(!resident(&ui, 1) && resident(&ui, 200));
    assert!(ui.tree.scroll_offset(view)[1] > 0.0);
    assert_eq!(keyed(&ui, "rows"), view);
}

#[test]
fn reference_fields_can_suppress_clear_without_disabling_pick() {
    use fret_test::Finder;
    let ui = SceneBuilder::new(
        r#"@fret(1)
import { AssetReferenceField, EntityReferenceField } from "@fret_ui/studio"
export component Scene() {
    col(w: 300dp) {
        AssetReferenceField(reference: "Stage", can_clear: false)
        EntityReferenceField(reference: "Camera", can_clear: false)
    }
}
"#,
        [300, 160],
    )
    .mount();
    let snapshot = ui.snapshot();
    assert!(Finder::Label("Clear").find(&snapshot).is_empty());
    assert_eq!(Finder::Label("Pick").find(&snapshot).len(), 2);
}

#[test]
fn workspace_clear_empties_the_preview_mesh() {
    use crate::{
        fixtures::{RegistryFixture, mounted_path},
        gallery::{STUDIO_SIZE, mount_gallery, studio_workspace},
    };
    use fret_test::Finder;
    let mut pack = RegistryFixture::read("studio");
    let mut ui = mount_gallery(studio_workspace(&mut pack, "dark"), STUDIO_SIZE, false);
    let mesh = mounted_path(&ui, "preview_mesh");
    assert!(ui.store.set(mesh, "Stage".into()));
    settle(&mut ui);
    let picker = crate::craft_harness::only(&ui, Finder::Label("Preview mesh: Stage"));
    let field = ui.tree.parent(picker).unwrap();
    let clear = Finder::Label("Clear").within(Finder::Id(field));
    ui.click(&clear, true).unwrap();
    settle(&mut ui);
    assert_eq!(
        ui.store.get(mesh).and_then(fret_data::UiValue::as_str),
        Some("")
    );
    assert!(clear.find(&ui.snapshot()).is_empty());
    assert_eq!(
        Finder::Label("Preview mesh: Choose mesh...")
            .find(&ui.snapshot())
            .len(),
        1
    );
}

#[test]
fn hosted_table_scrollbar_keeps_the_table_viewport() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { DataTable } from "@fret_ui/studio"
export component Scene() {
    DataTable(viewport_height: 96dp, row_height: 24dp) {
        fill row {
            for item in [1,2,3,4,5,6,7,8,9,10,11,12] key item {
                text(f"Row {item}", h: 24dp)
            }
        }
    }
}
"#,
        [320, 160],
    )
    .mount();
    let view = pane_viewport(&ui);
    assert_eq!(view, keyed(&ui, "studio_data_table_viewport"));
    assert_eq!(ui.mounted().unwrap().tag(view), Some("data_table"));
    wheel(&mut ui, view);
    drag_to_end(&mut ui, view, "hosted table");
    let last = crate::craft_harness::required_text(&ui, "Row 12");
    assert!(visual(&ui, view).intersection(visual(&ui, last)).is_some());
}
