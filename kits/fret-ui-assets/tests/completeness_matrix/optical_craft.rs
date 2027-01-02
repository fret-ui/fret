//! Deliverable 2: Extended Optical Geometry, Square Icon-Button Parity, Sibling Button Balance,
//! Concentric Corner Radii & Zero-Radius Degradation, and Same-Mount Tabular Numerals.

use std::time::Duration;

use fret_core::semantics::SemanticsRole;
use fret_data::{DataStore, UiValue};
use fret_test::{Finder, FretTester};

use super::{
    assert_concentric_radii_clean, assert_optical_centered, assert_square_icon_button, find_button,
    is_text_painted, maybe_save_proof_png, measure_text_node_ink,
};
use crate::craft_harness::{SceneBuilder, keyed, only, required_bounds, required_text};

#[track_caller]
fn assert_sibling_buttons_balanced(
    ui: &FretTester,
    labels: &[&str],
    equal_width: bool,
    context: &str,
) {
    assert!(labels.len() >= 2);
    let rects: Vec<_> = labels
        .iter()
        .map(|label| (*label, required_bounds(ui, find_button(ui, label))))
        .collect();
    let (_, first) = rects[0];
    let first_mid = first.y + first.height / 2.0;
    for &(label, rect) in &rects[1..] {
        assert!(
            (rect.height - first.height).abs() <= 1.0,
            "{context}: sibling button {label:?} height {} != {} ({:?} vs {:?})",
            rect.height,
            first.height,
            rect,
            first
        );
        let mid = rect.y + rect.height / 2.0;
        assert!(
            (mid - first_mid).abs() <= 1.0,
            "{context}: sibling button {label:?} centerline {mid:.2} != {first_mid:.2}"
        );
        if equal_width {
            assert!(
                (rect.width - first.width).abs() <= 1.0,
                "{context}: equal-width sibling button {label:?} width {:.2} != {:.2} ({rect:?} vs {first:?})",
                rect.width,
                first.width
            );
        }
    }
}

/// P2-22: Verifies tabular numeral stability on the **SAME mount** across a live `DataStore`
/// update: first confirming the displayed text genuinely changed from `narrow_text` to
/// `wide_text`, then asserting zero layout advance jitter, valid glyph ink span, and zero
/// coordinate shift on the trailing inline neighbor!
#[track_caller]
fn assert_tabular_live_same_mount(
    source: &str,
    extern_path: &str,
    (narrow_val, wide_val): (UiValue, UiValue),
    (narrow_text, wide_text): (&str, &str),
    viewport: [u32; 2],
    context: &str,
) {
    let mut store = DataStore::new();
    let path = store.path(extern_path);
    let _ = store.set(path, narrow_val);
    let mut ui = SceneBuilder::new(source, viewport).store(store).mount();

    let node_narrow = required_text(&ui, narrow_text);
    let w_narrow = {
        let (tree, cache) = ui.tree_and_text_cache();
        cache.full_text_metrics(tree, node_narrow).unwrap().size()[0]
    };
    let ink_narrow = measure_text_node_ink(&mut ui, node_narrow, false, context);
    let neighbor_before = required_bounds(&ui, keyed(&ui, "tabular_neighbor"));

    // Live update on the SAME mount!
    let live_path = ui.store.path(extern_path);
    let _ = ui.store.set(live_path, wide_val);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();

    assert!(
        !is_text_painted(&ui, narrow_text),
        "{context}: displayed text did not update away from {narrow_text:?} on live update"
    );
    let node_wide = required_text(&ui, wide_text);
    let w_wide = {
        let (tree, cache) = ui.tree_and_text_cache();
        cache.full_text_metrics(tree, node_wide).unwrap().size()[0]
    };
    let ink_wide = measure_text_node_ink(&mut ui, node_wide, false, context);
    let neighbor_after = required_bounds(&ui, keyed(&ui, "tabular_neighbor"));

    assert!(
        (w_narrow - w_wide).abs() <= 0.1,
        "{context}: non-tabular layout advance jitter between {narrow_text:?} ({w_narrow:.3}px) and {wide_text:?} ({w_wide:.3}px)"
    );
    assert!(
        ink_narrow.ink_rect.width > 0.0 && ink_wide.ink_rect.width > 0.0,
        "{context}: empty glyph ink span ({:?} vs {:?})",
        ink_narrow.ink_rect,
        ink_wide.ink_rect
    );
    let wide_box = required_bounds(&ui, node_wide);
    assert!(
        ink_wide.ink_rect.width <= wide_box.width + 1.5,
        "{context}: wide tabular ink {:.2}px exceeded box {:.2}px",
        ink_wide.ink_rect.width,
        wide_box.width
    );
    assert!(
        (neighbor_after.x - neighbor_before.x).abs() <= 0.1
            && (neighbor_after.y - neighbor_before.y).abs() <= 0.1,
        "{context}: neighbor shifted on same-mount tabular update: {neighbor_before:?} -> {neighbor_after:?}"
    );
}

#[test]
fn studio_optical_centering_square_icons_and_toolbar_balance() {
    let source = r#"@fret(1)
import {
    Breadcrumb, DockTabBar, IconButton, ProfilerFlameGraph, StatusBar, StudioTokens,
    TimelineEditor, ToggleButton, ToolStrip, WorkbenchTitlebar, studio_dark,
} from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state active_tab: RowKey? = 1u64
    col(w: 100vw, h: 100vh, pad: 12dp, gap: 10dp, bg: $StudioTokens.surface.panel, color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body)
        @theme(apply: studio_dark) {
        WorkbenchTitlebar(title: "Fret Studio", controls: true)
        DockTabBar(
            active <=> active_tab,
            tabs: [{ id: 1u64, label: "Viewport" }, { id: 2u64, label: "Materials" }],
        )
        row(gap: 8dp, align_y: .center) {
            IconButton(label: "Inspector", icon: $Icons.settings)
            IconButton(label: "Add node", icon: $Icons.plus)
            ToggleButton(label: "Snap toggle", icon: $Icons.check, checked: true)
            Breadcrumb(items: [{ id: 1u64, label: "Assets" }, { id: 2u64, label: "Shaders" }])
        }
        ToolStrip(
            tools: [
                { id: 1u64, label: "Select", shortcut: null, checked: null },
                { id: 2u64, label: "Translate", shortcut: null, checked: null },
                { id: 3u64, label: "Rotate", shortcut: null, checked: null },
            ],
        )
        ProfilerFlameGraph(
            plot_height: 76dp,
            view: {
                start_ms: 0.0,
                end_ms: 16.67,
                bars: [{ id: "paint", label: "Paint", ms: 4.12, start: 0.0, width: 0.65, row: 0, selected: false }],
            },
        )
        TimelineEditor(
            h: 196dp,
            show_transport: true,
            playhead: 1.0,
            fps: 60.0,
            zoom: 1.5,
            rows: [{ id: "cam", label: "Camera", top: 0dp, height: 24dp }],
        )
        StatusBar(label: "Ready", frame: 120, fps: 60.0, metric: "8.2 ms")
    }
}
"#;
    let viewport = [780, 680];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    maybe_save_proof_png(&mut ui, "studio-optical-dark-1x.png");

    // 1. Optical vertical & horizontal glyph-ink centering on Studio buttons, tabs, breadcrumbs, tools.
    for (caption, role, horizontal) in [
        ("Assets", SemanticsRole::Link, true),
        ("Select", SemanticsRole::Button, true),
        ("Translate", SemanticsRole::Button, true),
        ("Viewport", SemanticsRole::Tab, false),
        ("Materials", SemanticsRole::Tab, false),
    ] {
        let owner = only(&ui, Finder::Label(caption).and(Finder::Role(role)));
        assert_optical_centered(&mut ui, owner, caption, horizontal, 1.5, "studio optical");
    }

    // 2. Square icon-button parity across Studio toolbars, profiler, and timeline transport.
    for label in [
        "Inspector",
        "Add node",
        "Snap toggle",
        "Zoom out",
        "Zoom in",
        "Fit recording",
        "Step back",
        "Play",
        "Stop",
        "Step forward",
    ] {
        let btn = find_button(&ui, label);
        assert_square_icon_button(&ui, btn, &format!("studio square {label}"));
    }

    // 3. Sibling toolbar button balance (including equal-width checks on equal-width icon groups).
    assert_sibling_buttons_balanced(
        &ui,
        &["Inspector", "Add node", "Snap toggle"],
        true,
        "studio header icon group",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Select", "Translate", "Rotate"],
        false,
        "studio ToolStrip siblings",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Zoom out", "Zoom in", "Fit recording"],
        true,
        "studio ProfilerFlameGraph zoom group",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Step back", "Play", "Stop", "Step forward"],
        true,
        "studio TimelineEditor transport group",
    );
}

#[test]
fn game_and_hud_optical_centering_and_action_group_balance() {
    let source = r#"@fret(1)
import {
    ActionPromptChip, CastBar, GameTokens, HudButton, InventoryGrid, PerfOverlay,
    Scoreboard, VitalBar, desktop,
} from "@fret_ui/game"
import {
    DialogBox, HoldAction, InventoryTransfer, MinimapFrame, ResourceBar,
} from "@fret_ui/hud_recipes"

export component Scene() {
    col(w: 100vw, h: 100vh, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        row(gap: 10dp, align_y: .center) {
            HudButton(label: "Equip", w: 120dp)
            HudButton(label: "Inspect", w: 120dp)
            HudButton(label: "Drop", w: 120dp)
            ActionPromptChip(glyph: "F", action_label: "Loot")
        }
        row(gap: 12dp, align_y: .center) {
            HoldAction(label: "Deploy beacon")
            InventoryTransfer(slots: [{ id: 1u64, label: "Relic" }])
        }
        row(gap: 12dp) {
            VitalBar(label: "Health", current: 0.78, ghost: 0.90, readout: "78 / 100", w: 280dp)
            ResourceBar(label: "Mana", kind: .Mana, current: 0.64, readout: "64 / 100", w: 280dp)
        }
        row(gap: 12dp, align_y: .start) {
            col(w: 1fr, gap: 10dp) {
                CastBar(spell: "Solar Flare", progress: 0.55, remaining_seconds: 1.6)
                PerfOverlay(fps: 144.0, frame_time: 6.9ms, draw_calls: 312, memory_mib: 448.0)
                InventoryGrid(slots: [{ id: 1u64, label: "Medkit", quantity: 3 }])
            }
            MinimapFrame(
                coordinates: "N 42 E 11",
                zoom_in_label: "Map zoom in",
                zoom_out_label: "Map zoom out",
            )
        }
        Scoreboard(teams: [{
            id: 1u64,
            label: "Vanguard",
            faction: .Friendly,
            affiliation: "Ally",
            players: [{ id: 1u64, rank: 1, callsign: "Kestrel", kills: 12, deaths: 3, assists: 7, ping_ms: 18 }],
        }])
        DialogBox(
            speaker: "Commander",
            line: "Drop zone cleared. Confirm extraction.",
            show_advance: true,
            show_cancel: true,
        )
    }
}
"#;
    let viewport = [720, 960];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    maybe_save_proof_png(&mut ui, "game-hud-optical-1x.png");

    // 1. Optical vertical & horizontal glyph-ink centering on Game & HUD interactive controls.
    for (caption, horizontal) in [
        ("Equip", true),
        ("Inspect", true),
        ("Drop", true),
        ("Deploy beacon", true),
        ("Continue", true),
        ("Cancel", true),
    ] {
        let owner = find_button(&ui, caption);
        assert_optical_centered(&mut ui, owner, caption, horizontal, 2.0, "game/hud optical");
    }
    let relic_owner = ui.tree.parent(required_text(&ui, "Relic")).unwrap();
    assert_optical_centered(
        &mut ui,
        relic_owner,
        "Relic",
        true,
        1.5,
        "hud InventoryTransfer",
    );

    // 2. P2-21: Square icon-button aspect checks on Game/HUD MinimapFrame zoom icon targets!
    for label in ["Map zoom out", "Map zoom in"] {
        let btn = find_button(&ui, label);
        assert_square_icon_button(&ui, btn, &format!("hud square {label}"));
    }

    // 3. P2-21: Equal-width sibling balance on Game HUD action bar, DialogBox footer, and Minimap zoom!
    assert_sibling_buttons_balanced(
        &ui,
        &["Equip", "Inspect", "Drop"],
        true,
        "game HudButton row",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Continue", "Cancel"],
        true,
        "hud DialogBox equal-width footer",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Map zoom out", "Map zoom in"],
        true,
        "hud MinimapFrame zoom group",
    );
}

#[test]
fn concentric_radii_and_sharp_zero_radius_degradation_across_all_three_registries() {
    // Part A: Concentric corner radii across App, Studio, and Game/HUD inset surfaces.
    let app_scene = r#"@fret(1)
import { AppTokens, Button, Card, CommandPalette, Dialog, Tabs, light } from "@fret_ui/app"
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Card(title: "Summary", description: "Inset panel") {
            row(gap: 8dp) {
                Button(label: "Apply")
                Button(label: "Discard", variant: .Outline)
            }
        }
        Tabs(label: "Views", selected: 1u64, items: [{ id: 1u64, label: "Code" }, { id: 2u64, label: "Preview" }])
        CommandPalette(
            open: true,
            presentation: .Embedded,
            items: [{ id: 1u64, label: "Open file" }, { id: 2u64, label: "Run build" }],
        )
        Dialog(open: true, presentation: .Embedded, show_cancel: true, show_confirm: true) {
            fill body { text("Confirm export?") }
        }
    }
}
"#;
    let mut app_ui = SceneBuilder::new(app_scene, [640, 760]).mount();
    assert_concentric_radii_clean(&mut app_ui, [640, 760], 1.0, "app concentric radii");

    let studio_scene = r##"@fret(1)
import {
    AssetPickerPopover, ColorPickerPopover, InspectorSection, PropertyRow, ScrubNumber,
    StudioTokens, studio_dark,
} from "@fret_ui/studio"
export component Scene() {
    state hex: String = "#3B82F6"
    state asset_open: Bool = true
    state val: Number? = 1.0
    col(w: 100%, h: 100%, pad: 12dp, gap: 12dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        InspectorSection(label: "Transform", expanded: true) {
            PropertyRow(label: "Scale") {
                fill control { ScrubNumber(value <=> val, accessible_name: "Scale") }
            }
        }
        AssetPickerPopover(
            open <=> asset_open,
            items: [{ id: 1u64, label: "Hero.glb" }],
        )
        ColorPickerPopover(open: true, hex <=> hex, w: 260dp)
    }
}
"##;
    let mut studio_ui = SceneBuilder::new(studio_scene, [640, 720]).mount();
    assert_concentric_radii_clean(&mut studio_ui, [640, 720], 1.0, "studio concentric radii");

    let game_scene = r#"@fret(1)
import { GameTokens, InventoryGrid, PartyFrame, Scoreboard, desktop } from "@fret_ui/game"
import { RadialWheel } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 12dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        PartyFrame(members: [{ id: 1u64, name: "Medic", role_label: "Support", health: 0.7 }])
        InventoryGrid(slots: [{ id: 1u64, label: "Cell", quantity: 2 }])
        Scoreboard(teams: [{
            id: 1u64, label: "Red", faction: .Enemy, affiliation: "Hostile",
            players: [{ id: 1u64, rank: 1, callsign: "Apex", kills: 3, deaths: 1, assists: 1, ping_ms: 21 }],
        }])
        RadialWheel(items: [{ id: "ping", label: "Ping" }, { id: "heal", label: "Heal" }])
    }
}
"#;
    let mut game_ui = SceneBuilder::new(game_scene, [640, 820]).mount();
    assert_concentric_radii_clean(&mut game_ui, [640, 820], 1.0, "game+hud concentric radii");

    // Part B: Sharp zero-radius theme degradation across AppTokens, StudioTokens, and GameTokens!
    let sharp_scene = r#"@fret(1)
import { AppTokens, Badge, Button, Switch } from "@fret_ui/app"
import { StudioTokens, IconButton } from "@fret_ui/studio"
import { GameTokens } from "@fret_ui/game"
import { RadialWheel, ThreatRing } from "@fret_ui/hud_recipes"
import { Icons } from "@fret_ui/icons"

theme sharp_app for AppTokens {
    radius { xs = 0dp; sm = 0dp; md = 0dp; lg = 0dp; xl = 0dp; "2xl" = 0dp; badge_marker = 0dp; slider_thumb = 0dp }
}
theme sharp_studio for StudioTokens {
    radius { xs = 0dp; sm = 0dp; md = 0dp; lg = 0dp }
}
theme sharp_game for GameTokens {
    radius = 0dp
    marker_radius = 0dp
}

export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp) {
        row(key: "sharp_app_box", gap: 8dp) @theme(apply: sharp_app) {
            Button(label: "Sharp btn")
            Badge(label: "Sharp pill")
            Switch(label: "Sharp switch", checked: true)
            frame(key: "app_pill_probe", w: 40dp, h: 16dp, bg: $AppTokens.accent.primary, radius: $AppTokens.radius.pill)
        }
        row(key: "sharp_studio_box", gap: 8dp) @theme(apply: sharp_studio) {
            IconButton(label: "Sharp studio", icon: $Icons.settings)
            frame(key: "studio_pill_probe", w: 40dp, h: 16dp, bg: $StudioTokens.accent.primary, radius: $StudioTokens.radius.pill)
        }
        row(key: "sharp_game_box", gap: 8dp) @theme(apply: sharp_game) {
            frame(key: "game_round_probe", w: 40dp, h: 16dp, bg: $GameTokens.accent, radius: $GameTokens.round_radius)
            RadialWheel(items: [{ id: "scan", label: "Scan" }, { id: "mark", label: "Mark" }])
            ThreatRing(w: 120dp, h: 120dp, show_guide: true, threats: [{ id: 1u64, angle: 0deg, severity: 0.8 }])
        }
    }
}
"#;
    let sharp = SceneBuilder::new(sharp_scene, [560, 420]).mount();
    for probe in [
        "app_pill_probe",
        "studio_pill_probe",
        "game_round_probe",
        "radial-confirm-ring",
    ] {
        let node = keyed(&sharp, probe);
        let c = sharp.tree.style(node).unwrap().corners;
        assert_eq!(
            [c.top_left, c.top_right, c.bottom_right, c.bottom_left],
            [0.0; 4],
            "sharp zero-radius theme leaked rounded corners on {probe}: {c:?}"
        );
    }
}

#[test]
fn live_mutable_numeric_readouts_use_tabular_numerals_across_app_studio_and_game() {
    // P2-22: All tabular checks execute live updates on the SAME mount and verify text changed,
    // ink/advance width stayed invariant, AND trailing inline neighbor coordinates stayed fixed!

    // App: ProgressBar, Meter, Pagination
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { AppTokens, ProgressBar, light } from "@fret_ui/app"
extern live_num: Int
export component Scene() {
    row(w: 440dp, gap: 8dp, align_y: .center, text_style: $AppTokens.font.body) @theme(apply: light) {
        ProgressBar(w: 280dp, label: "Sync", value: live_num)
        text("NEXT", key: "tabular_neighbor")
    }
}
"#,
        "live_num",
        (11i64.into(), 88i64.into()),
        ("11%", "88%"),
        [440, 80],
        "App ProgressBar",
    );
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { AppTokens, Meter, light } from "@fret_ui/app"
extern live_val: String
export component Scene() {
    row(w: 440dp, gap: 8dp, align_y: .center, text_style: $AppTokens.font.body) @theme(apply: light) {
        Meter(w: 280dp, label: "Disk", value: 11, max: 100, value_text: live_val)
        text("NEXT", key: "tabular_neighbor")
    }
}
"#,
        "live_val",
        ("11 GB".into(), "88 GB".into()),
        ("11 GB", "88 GB"),
        [440, 80],
        "App Meter",
    );
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { AppTokens, Pagination, light } from "@fret_ui/app"
extern live_page: Int
export component Scene() {
    row(w: 520dp, gap: 8dp, align_y: .center, text_style: $AppTokens.font.body) @theme(apply: light) {
        Pagination(page <=> live_page, page_count: 99, show_pages: false, show_status: true)
        text("NEXT", key: "tabular_neighbor")
    }
}
"#,
        "live_page",
        (11i64.into(), 88i64.into()),
        ("11 / 99", "88 / 99"),
        [520, 80],
        "App Pagination",
    );

    // Studio: StatusBar, ProfilerFlameGraph, TimelineEditor
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { StatusBar, StudioTokens, studio_dark } from "@fret_ui/studio"
extern live_metric: String
export component Scene() {
    row(w: 520dp, gap: 8dp, align_y: .center, text_style: $StudioTokens.font.body) @theme(apply: studio_dark) {
        StatusBar(w: .fit, label: "Live", metric: live_metric)
        text("NEXT", key: "tabular_neighbor")
    }
}
"#,
        "live_metric",
        ("11.1 ms".into(), "88.8 ms".into()),
        ("11.1 ms", "88.8 ms"),
        [520, 60],
        "Studio StatusBar metric",
    );
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { ProfilerFlameGraph, StudioTokens, studio_dark } from "@fret_ui/studio"
extern live_ms: Number
export component Scene() {
    row(w: 560dp, gap: 8dp, align_y: .start, text_style: $StudioTokens.font.body) @theme(apply: studio_dark) {
        ProfilerFlameGraph(w: 440dp, view: {
            start_ms: 0.0,
            end_ms: 16.0,
            bars: [{ id: "b1", label: "Pass", ms: live_ms, start: 0.0, width: 0.9, row: 0, selected: false }],
        })
        text("NEXT", key: "tabular_neighbor")
    }
}
"#,
        "live_ms",
        (11.11f64.into(), 88.88f64.into()),
        ("Pass  11.11 ms", "Pass  88.88 ms"),
        [560, 180],
        "Studio ProfilerFlameGraph bar ms",
    );
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { TimelineEditor, StudioTokens, studio_dark } from "@fret_ui/studio"
extern live_tc: String
export component Scene() {
    row(w: 720dp, h: 240dp, gap: 8dp, align_y: .start, text_style: $StudioTokens.font.body) @theme(apply: studio_dark) {
        TimelineEditor(w: 620dp, h: 240dp, timecode: live_tc, fps: 60.0, rows: [{ id: "r1", label: "Root", top: 0dp, height: 24dp }])
        text("NEXT", key: "tabular_neighbor")
    }
}
"#,
        "live_tc",
        ("01:11:11".into(), "08:88:88".into()),
        ("01:11:11", "08:88:88"),
        [720, 240],
        "Studio TimelineEditor timecode",
    );

    // Game & HUD: CastBar, PerfOverlay, ResourceBar
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { CastBar, GameTokens, desktop } from "@fret_ui/game"
extern live_rem: Number
export component Scene() {
    row(w: 460dp, gap: 8dp, align_y: .center, bg: $GameTokens.curtain) @theme(apply: desktop) {
        CastBar(w: 340dp, spell: "Bolt", progress: 0.5, remaining_seconds: live_rem)
        text("NEXT", key: "tabular_neighbor", color: $GameTokens.ink)
    }
}
"#,
        "live_rem",
        (1.1f64.into(), 8.8f64.into()),
        ("1.1 s", "8.8 s"),
        [460, 120],
        "Game CastBar remaining seconds",
    );
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { GameTokens, PerfOverlay, desktop } from "@fret_ui/game"
extern live_draws: Int
export component Scene() {
    row(w: 460dp, gap: 8dp, align_y: .center, bg: $GameTokens.curtain) @theme(apply: desktop) {
        PerfOverlay(w: 340dp, fps: 60.0, frame_time: 16.6ms, draw_calls: live_draws, memory_mib: 256.0)
        text("NEXT", key: "tabular_neighbor", color: $GameTokens.ink)
    }
}
"#,
        "live_draws",
        (111i64.into(), 888i64.into()),
        ("111", "888"),
        [460, 120],
        "Game PerfOverlay draw_calls",
    );
    assert_tabular_live_same_mount(
        r#"@fret(1)
import { GameTokens, desktop } from "@fret_ui/game"
import { ResourceBar } from "@fret_ui/hud_recipes"
extern live_hp: String
export component Scene() {
    row(w: 440dp, gap: 8dp, align_y: .center, bg: $GameTokens.curtain) @theme(apply: desktop) {
        ResourceBar(w: 320dp, label: "HP", current: 0.5, readout: live_hp)
        text("NEXT", key: "tabular_neighbor", color: $GameTokens.ink)
    }
}
"#,
        "live_hp",
        ("11 / 111".into(), "88 / 888".into()),
        ("11 / 111", "88 / 888"),
        [440, 100],
        "HUD ResourceBar readout",
    );
}
