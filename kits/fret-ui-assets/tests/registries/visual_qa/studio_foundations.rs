use super::{center, settle, visual};
use crate::craft_harness::{SceneBuilder, color_contrast, keyed, save_capture};
use fret_core::{
    InputEvent, Modifiers, NodeId,
    input::{PointerId, PointerPhase},
    layout::Direction,
};
use fret_test::{FretTester, golden::CpuGoldenRenderer};
use std::{path::PathBuf, time::Duration};

fn capture(ui: &FretTester, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_P47_PNG_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = CpuGoldenRenderer::default().capture(ui).unwrap().image;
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
            "surface.frame surface.panel surface.section surface.control surface.viewport border.hairline border.separator border.control focus.color focus.invalid_color scrollbar.track_hover scrollbar.thumb scrollbar.thumb_hover scrollbar.thumb_dragging accent.text",
        ),
        (
            "App",
            "surface.base surface.raised surface.elevated text.placeholder accent.selection accent.selection_hover accent.selection_active status.info_solid status.warning_solid status.success_solid status.danger_solid status.info_on_solid status.warning_on_solid status.success_on_solid status.danger_on_solid",
        ),
    ] {
        let common = "surface.overlay surface.input surface.hover surface.pressed surface.track text.primary text.secondary text.muted text.disabled text.on_accent accent.primary accent.hover accent.active border.subtle border.default border.strong border.focus status.info status.warning status.success status.danger status.info_tint status.warning_tint status.success_tint status.danger_tint";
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
            ("border.control", "border.default"),
            ("focus.color", "border.focus"),
            ("focus.invalid_color", "status.danger"),
            ("accent.primary", "accent.selection"),
        ] {
            assert_eq!(color("Studio", s), color("App", a), "{studio} {s} vs {a}");
        }
        for schema in ["App", "Studio"] {
            let check = |fg: &str, bg: &str, min: f32| {
                let ratio = color_contrast(color(schema, fg), color(schema, bg));
                assert!(ratio >= min, "{studio} {schema} {fg} on {bg}: {ratio}");
            };
            let extra = if schema == "App" {
                "surface.base surface.raised surface.elevated"
            } else {
                "surface.frame surface.panel surface.section surface.control surface.viewport"
            };
            for bg in extra.split_whitespace().chain(
                "surface.overlay surface.input surface.hover surface.pressed surface.track"
                    .split_whitespace(),
            ) {
                for fg in [
                    "text.primary",
                    "text.secondary",
                    "text.muted",
                    "text.disabled",
                    "status.danger",
                    "status.success",
                    "status.info",
                    "status.warning",
                ] {
                    check(fg, bg, 4.5);
                }
                for fg in [
                    "border.subtle",
                    "border.default",
                    "border.strong",
                    "border.focus",
                    "accent.primary",
                    "accent.hover",
                    "accent.active",
                ] {
                    check(fg, bg, 3.0);
                }
                if schema == "Studio" {
                    check("accent.text", bg, 4.5);
                    for fg in [
                        "border.control",
                        "border.hairline",
                        "border.separator",
                        "focus.color",
                        "focus.invalid_color",
                        "scrollbar.thumb",
                        "scrollbar.thumb_hover",
                        "scrollbar.thumb_dragging",
                    ] {
                        check(fg, bg, 3.0);
                    }
                } else {
                    check("text.placeholder", bg, 4.5);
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
                for fg in [
                    "scrollbar.thumb",
                    "scrollbar.thumb_hover",
                    "scrollbar.thumb_dragging",
                ] {
                    check(fg, "scrollbar.track_hover", 3.0);
                }
            } else {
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
    col(w: 100vw, h: 100vh, pad: 20dp, gap: 14dp, bg: $StudioTokens.surface.frame, color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body) @theme(apply: [{studio}, {app}]) {{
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
        for policy in ["Overlay", "Always", "Hover", "Scrolling"] {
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
            let view = keyed(&ui, "studio_scroll_area_viewport");
            let track = keyed(&ui, "studio_scroll_area_track");
            let opacity = |ui: &FretTester| ui.tree.style(track).unwrap().opacity;
            assert_eq!(visual(&ui, view).width, 180.0);
            assert_eq!(
                opacity(&ui),
                if policy == "Always" { 1.0 } else { 0.0 },
                "{policy}"
            );
            let point = center(visual(&ui, view));
            let _ = ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
            ui.pump(Duration::from_millis(16)).unwrap();
            assert_eq!(
                opacity(&ui),
                if policy == "Scrolling" { 0.0 } else { 1.0 },
                "{policy}"
            );
            wheel(&mut ui, view);
            assert_eq!(opacity(&ui), 1.0);
            assert_eq!(
                visual(&ui, track).x,
                if lang == "rtl" { 0.0 } else { 172.0 }
            );
            assert_eq!(
                visual(&ui, keyed(&ui, "studio_scroll_area_horizontal_track")).y,
                92.0
            );
            assert!(visual(&ui, keyed(&ui, "studio_scroll_area_thumb")).height >= 24.0);
            let _ = ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [-10.0, -10.0]));
            settle(&mut ui);
            assert_eq!(
                opacity(&ui),
                if policy == "Always" { 1.0 } else { 0.0 },
                "{policy}"
            );
        }
    }
}

#[test]
fn horizontal_scroll_reverses_content_without_a_vertical_track() {
    let source = r#"@fret(1)
import { StudioScrollArea } from "@fret_ui/studio"
export component Scene() {
    StudioScrollArea(orientation: .Horizontal, visibility: .Always, reverse: true, w: 160dp, h: 72dp) {
        fill {
            frame(key: "first", w: 128dp, h: 48dp)
            frame(key: "last", w: 128dp, h: 48dp)
        }
    }
}
"#;
    let ui = SceneBuilder::new(source, [160, 72]).mount();
    let view = keyed(&ui, "studio_scroll_area_viewport");
    assert!(
        ui.tree
            .find_by_key(ui.root(), "studio_scroll_area_track")
            .is_none()
    );
    assert!(visual(&ui, keyed(&ui, "last")).x < visual(&ui, keyed(&ui, "first")).x);
    assert_eq!(ui.tree.scroll_limit(view), [96.0, 0.0]);
    assert_eq!(
        visual(&ui, keyed(&ui, "studio_scroll_area_horizontal_thumb")).height,
        6.0
    );
}

#[test]
fn studio_scroll_panes_share_the_full_viewport() {
    const SCENE: &str = r#"@fret(1)
import { StudioScrollArea, StudioScrollVisibility, StudioTokens, slate_dark } from "@fret_ui/studio"
component Pane(title: String, visibility: StudioScrollVisibility) {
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
        Pane(title: "Overlay", visibility: .Overlay)
        Pane(title: "Always", visibility: .Always)
    }
}
"#;
    for (direction, lang) in [(Direction::Ltr, "ltr"), (Direction::Rtl, "rtl")] {
        let mut ui = SceneBuilder::new(SCENE, [520, 272])
            .direction(direction)
            .mount();
        let view = keyed(&ui, "studio_scroll_area_viewport");
        assert_eq!(visual(&ui, view).width, 238.0);
        wheel(&mut ui, view);
        capture(&ui, &format!("studio-scrollarea-panes-{lang}.png"));
    }
}

fn pane_viewport(ui: &FretTester) -> NodeId {
    let area = keyed(ui, "studio_scroll_area");
    let state = ui.base.state(ui.base.control(area).unwrap()).unwrap();
    let view = state.part(fret_base::PartId("viewport")).unwrap();
    assert_eq!(ui.tree.parent(view), Some(area));
    assert!(state.part(fret_base::PartId("vertical_thumb")).is_some());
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
            "view_height: 96dp, items",
            r#"{id: $u64, label: "Node $"}"#,
        ),
        (
            "CommandPalette",
            "open <=> opened, commands",
            r#"{id: $u64, label: "Command $"}"#,
        ),
        (
            "ContextMenu",
            "plugin_menus",
            r#"{id: $u64, label: "Action $"}"#,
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
        if !matches!(component, "CommandPalette" | "ContextMenu") {
            assert_eq!(
                ui.tree
                    .style(keyed(&ui, "studio_scroll_area_track"))
                    .unwrap()
                    .opacity,
                1.0,
                "{component}"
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
    assert!(ui.tree.set_focus_in(ui.root(), root));
    crate::craft_harness::key_down(&mut ui, fret_core::KeyCode::End);
    settle(&mut ui);
    assert!(!resident(&ui, 1) && resident(&ui, 200));
    assert!(ui.tree.scroll_offset(view)[1] > 0.0);
    assert_eq!(keyed(&ui, "rows"), view);
}
