//! Deliverable 2: Extended Optical Geometry, Square Icon-Button Parity, Sibling Button Balance,
//! Concentric Corner Radii & Zero-Radius Degradation, and Tabular Numerals (`font_numeric: .tabular`).

use fret_core::semantics::SemanticsRole;
use fret_test::{Finder, FretTester};

use super::{
    assert_concentric_radii_clean, assert_optical_centered, assert_square_icon_button, find_button,
    maybe_save_proof_png,
};
use crate::craft_harness::{SceneBuilder, keyed, only, required_bounds, required_text};

#[track_caller]
fn assert_sibling_buttons_balanced(ui: &FretTester, labels: &[&str], context: &str) {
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
    }
}

#[track_caller]
fn assert_tabular_zero_width_jitter(
    source_template: &str,
    placeholder: &str,
    (narrow_arg, wide_arg): (&str, &str),
    (narrow_text, wide_text): (&str, &str),
    viewport: [u32; 2],
    context: &str,
) {
    let mut ui_narrow =
        SceneBuilder::new(&source_template.replace(placeholder, narrow_arg), viewport).mount();
    let mut ui_wide =
        SceneBuilder::new(&source_template.replace(placeholder, wide_arg), viewport).mount();

    let node_narrow = required_text(&ui_narrow, narrow_text);
    let node_wide = required_text(&ui_wide, wide_text);

    let w_narrow = {
        let (tree, cache) = ui_narrow.tree_and_text_cache();
        cache.full_text_metrics(tree, node_narrow).unwrap().size[0]
    };
    let w_wide = {
        let (tree, cache) = ui_wide.tree_and_text_cache();
        cache.full_text_metrics(tree, node_wide).unwrap().size[0]
    };
    assert!(
        (w_narrow - w_wide).abs() <= 0.1,
        "{context}: non-tabular width jitter between {narrow_text:?} ({w_narrow:.3}px) and {wide_text:?} ({w_wide:.3}px)"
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

    // 1. Optical vertical centering on Studio buttons, tabs, breadcrumbs, and tools.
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

    // 3. Sibling toolbar button balance across Studio action groups.
    assert_sibling_buttons_balanced(
        &ui,
        &["Inspector", "Add node", "Snap toggle"],
        "studio header icon group",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Select", "Translate", "Rotate"],
        "studio ToolStrip siblings",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Zoom out", "Zoom in", "Fit recording"],
        "studio ProfilerFlameGraph zoom group",
    );
    assert_sibling_buttons_balanced(
        &ui,
        &["Step back", "Play", "Stop", "Step forward"],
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
import { DialogBox, HoldAction, InventoryTransfer, ResourceBar } from "@fret_ui/hud_recipes"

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
        CastBar(spell: "Solar Flare", progress: 0.55, remaining_seconds: 1.6)
        PerfOverlay(fps: 144.0, frame_ms: 6.9, draw_calls: 312, memory_mib: 448.0)
        InventoryGrid(slots: [{ id: 1u64, label: "Medkit", quantity: 3 }])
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
    let viewport = [660, 820];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    maybe_save_proof_png(&mut ui, "game-hud-optical-1x.png");

    // 1. Optical centering on Game & HUD interactive pills/buttons/chips.
    for (caption, horizontal) in [
        ("Equip", true),
        ("Inspect", true),
        ("Drop", true),
        ("Deploy beacon", true),
        ("Continue", true),
        ("Cancel", true),
    ] {
        let owner = find_button(&ui, caption);
        assert_optical_centered(&mut ui, owner, caption, horizontal, 1.5, "game/hud optical");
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

    // 2. Sibling button balance across Game HUD action bar and DialogBox footer.
    assert_sibling_buttons_balanced(&ui, &["Equip", "Inspect", "Drop"], "game HudButton row");
    assert_sibling_buttons_balanced(&ui, &["Continue", "Cancel"], "hud DialogBox footer");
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
    // App: ProgressBar, Meter, Pagination, Stepper, Carousel
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { AppTokens, ProgressBar, light } from "@fret_ui/app"
export component Scene() {
    col(w: 320dp, text_style: $AppTokens.font.body) @theme(apply: light) {
        ProgressBar(label: "Sync", value: NUM)
    }
}
"#,
        "NUM",
        ("11", "88"),
        ("11%", "88%"),
        [320, 80],
        "App ProgressBar",
    );
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { AppTokens, Meter, light } from "@fret_ui/app"
export component Scene() {
    col(w: 320dp, text_style: $AppTokens.font.body) @theme(apply: light) {
        Meter(label: "Disk", value: 11, max: 100, value_text: "VAL")
    }
}
"#,
        "VAL",
        ("11 GB", "88 GB"),
        ("11 GB", "88 GB"),
        [320, 80],
        "App Meter",
    );
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { AppTokens, Pagination, light } from "@fret_ui/app"
export component Scene() {
    state page: Int = NUM
    col(w: 420dp, text_style: $AppTokens.font.body) @theme(apply: light) {
        Pagination(page <=> page, page_count: 99, show_pages: false)
    }
}
"#,
        "NUM",
        ("11", "88"),
        ("11 / 99", "88 / 99"),
        [420, 80],
        "App Pagination",
    );

    // Studio: StatusBar, ProfilerFlameGraph, TimelineEditor
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { StatusBar, StudioTokens, studio_dark } from "@fret_ui/studio"
export component Scene() {
    col(w: 420dp, text_style: $StudioTokens.font.body) @theme(apply: studio_dark) {
        StatusBar(label: "Live", metric: "VAL")
    }
}
"#,
        "VAL",
        ("11.1 ms", "88.8 ms"),
        ("11.1 ms", "88.8 ms"),
        [420, 60],
        "Studio StatusBar metric",
    );
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { ProfilerFlameGraph, StudioTokens, studio_dark } from "@fret_ui/studio"
export component Scene() {
    col(w: 480dp, text_style: $StudioTokens.font.body) @theme(apply: studio_dark) {
        ProfilerFlameGraph(view: {
            start_ms: 0.0,
            end_ms: 16.0,
            bars: [{ id: "b1", label: "Pass", ms: VAL, start: 0.0, width: 0.9, row: 0, selected: false }],
        })
    }
}
"#,
        "VAL",
        ("11.11", "88.88"),
        ("Pass  11.11 ms", "Pass  88.88 ms"),
        [480, 180],
        "Studio ProfilerFlameGraph bar ms",
    );
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { TimelineEditor, StudioTokens, studio_dark } from "@fret_ui/studio"
export component Scene() {
    col(w: 620dp, h: 240dp, text_style: $StudioTokens.font.body) @theme(apply: studio_dark) {
        TimelineEditor(timecode: "VAL", fps: 60.0, rows: [{ id: "r1", label: "Root", top: 0dp, height: 24dp }])
    }
}
"#,
        "VAL",
        ("01:11:11", "08:88:88"),
        ("01:11:11", "08:88:88"),
        [620, 240],
        "Studio TimelineEditor timecode",
    );

    // Game & HUD: Scoreboard, CastBar, PerfOverlay, ResourceBar
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { CastBar, GameTokens, desktop } from "@fret_ui/game"
export component Scene() {
    col(w: 360dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        CastBar(spell: "Bolt", progress: 0.5, remaining_seconds: VAL)
    }
}
"#,
        "VAL",
        ("1.1", "8.8"),
        ("1.1 s", "8.8 s"),
        [360, 120],
        "Game CastBar remaining seconds",
    );
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { GameTokens, PerfOverlay, desktop } from "@fret_ui/game"
export component Scene() {
    col(w: 360dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        PerfOverlay(fps: 60.0, frame_ms: 16.6, draw_calls: VAL, memory_mib: 256.0)
    }
}
"#,
        "VAL",
        ("111", "888"),
        ("111", "888"),
        [360, 120],
        "Game PerfOverlay draw_calls",
    );
    assert_tabular_zero_width_jitter(
        r#"@fret(1)
import { GameTokens, desktop } from "@fret_ui/game"
import { ResourceBar } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 320dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        ResourceBar(label: "HP", current: 0.5, readout: "VAL")
    }
}
"#,
        "VAL",
        ("11 / 111", "88 / 888"),
        ("11 / 111", "88 / 888"),
        [320, 100],
        "HUD ResourceBar readout",
    );
}
