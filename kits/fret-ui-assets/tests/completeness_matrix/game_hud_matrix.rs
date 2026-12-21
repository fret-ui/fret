//! 7-Dimension Official Component Completeness Matrix for `@fret_ui/game` and `@fret_ui/hud_recipes`.

use std::time::Duration;

use fret_core::{KeyCode, layout::Direction};
use fret_render::Color;

use super::{
    assert_bidirectional_catalog, assert_clean_at, assert_hover_press_disabled,
    assert_interactive_a11y_roles_and_names, assert_locale_catalog_key_parity,
    assert_no_plain_text, assert_tab_focus_ring, assert_text_present, find_button, press_key_up,
    switch_locale,
};
use crate::craft_harness::{
    CraftMatrix, LayoutCheck, MatrixCase, SceneBuilder, rects_overlap, required_bounds,
    required_text,
};

const GAME_EXERCISED_COMPONENTS: &[&str] = &[
    "ActionPromptChip",
    "AuraStrip",
    "CastBar",
    "DeathRecap",
    "HudButton",
    "HudLabel",
    "HudProgress",
    "HudSafeFrame",
    "InventoryGrid",
    "InventorySlotCard",
    "ObjectiveBanner",
    "PartyFrame",
    "PauseMenuShell",
    "PerfOverlay",
    "PromptLegend",
    "Scoreboard",
    "StatDiffCard",
    "SubtitleOverlay",
    "ToastQueue",
    "TransitionCurtain",
    "TurnTimeline",
    "VitalBar",
    "WorldMarkerPin",
];

// Low-level bar fill primitive covered via HudProgress / CastBar / VitalBar.
const GAME_AUXILIARY_COMPONENTS: &[&str] = &["HudFill"];

const HUD_EXERCISED_COMPONENTS: &[&str] = &[
    "ChatOverlay",
    "CombatFeed",
    "CompassBar",
    "CrossHotbar",
    "DamageNumberPool",
    "DialogBox",
    "HoldAction",
    "Hotbar",
    "InventoryTransfer",
    "KeybindCapture",
    "MinimapFrame",
    "NameplatePool",
    "QuestTracker",
    "RadialWheel",
    "ResourceBar",
    "SeatModalHost",
    "ThreatRing",
    "TouchControls",
    "TypewriterDialog",
    "WorldMarkerPool",
];

#[test]
fn game_and_hud_bidirectional_exported_catalogs_are_complete() {
    assert_bidirectional_catalog(
        "fret-ui-game",
        GAME_EXERCISED_COMPONENTS,
        GAME_AUXILIARY_COMPONENTS,
    );
    assert_bidirectional_catalog("recipes/hud", HUD_EXERCISED_COMPONENTS, &[]);
}

#[test]
fn game_and_hud_dim1_keyboard_focus_activation_and_focus_ring() {
    let source = r#"@fret(1)
import { GameTokens, HudButton, desktop } from "@fret_ui/game"
import { DialogBox, HoldAction, QuestTracker } from "@fret_ui/hud_recipes"

export component Scene() {
    state presses: Int = 0
    state toggled: Bool = false
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        HudButton(label: "Deploy") { on press => set presses = presses + 1 }
        HoldAction(label: "Extract", ready: true)
        QuestTracker(
            quests: [{
                id: 1u64,
                label: "Secure relay",
                collapsed: toggled,
                objectives: [{ id: 1u64, label: "Power core", completed: true }],
            }],
        ) {
            on toggle(_) => set toggled = !toggled
        }
        DialogBox(
            speaker: "Navigator",
            line: "Beacon signal locked.",
            show_advance: true,
            choices: [{ id: 1u64, label: "Proceed" }],
        )
        text(f"Presses: {presses}")
    }
}
"#;
    let viewport = [540, 480];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let backdrop = ui.tree.style(ui.root()).unwrap().background;

    let deploy = find_button(&ui, "Deploy");
    assert_tab_focus_ring(&mut ui, deploy, viewport, backdrop, "game HudButton");
    press_key_up(&mut ui, KeyCode::Enter);
    required_text(&ui, "Presses: 1");

    let quest_btn = find_button(&ui, "Secure relay");
    assert_tab_focus_ring(
        &mut ui,
        quest_btn,
        viewport,
        backdrop,
        "hud QuestTracker toggle",
    );

    let proceed = find_button(&ui, "Proceed");
    assert_tab_focus_ring(&mut ui, proceed, viewport, backdrop, "hud DialogBox choice");
}

#[test]
fn game_and_hud_dim2_pointer_hover_pressed_and_disabled_transitions() {
    let source = r#"@fret(1)
import { GameTokens, HudButton, desktop } from "@fret_ui/game"
import { HoldAction } from "@fret_ui/hud_recipes"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        row(gap: 10dp) {
            HudButton(label: "Ready action")
            HudButton(label: "Locked action", disabled: true)
        }
        row(gap: 10dp) {
            HoldAction(label: "Hold enabled")
            HoldAction(label: "Hold disabled", disabled: true)
        }
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [460, 220]).mount();
    let on = find_button(&ui, "Ready action");
    let off = find_button(&ui, "Locked action");
    assert_hover_press_disabled(&mut ui, on, off, "game HudButton");

    let hold_on = find_button(&ui, "Hold enabled");
    let hold_off = find_button(&ui, "Hold disabled");
    assert_hover_press_disabled(&mut ui, hold_on, hold_off, "hud HoldAction");
}

#[test]
fn game_and_hud_dim3_all_official_themes_have_clean_layout_and_contrast() {
    let mut backgrounds = Vec::<Color>::new();
    CraftMatrix::new(&[MatrixCase::new([960, 1920])])
        .layout(LayoutCheck::Clean)
        .text_contrast()
        .run_with_setup(
            &[
                ("desktop", false),
                ("tv", false),
                ("hud_high_contrast", true),
                ("handheld", false),
            ],
            |theme, _| {
                format!(
                    r#"@fret(1)
import {{
    ActionPromptChip, CastBar, GameTokens, HudButton, InventoryGrid, PartyFrame,
    PerfOverlay, Scoreboard, StatDiffCard, VitalBar, {theme},
}} from "@fret_ui/game"
import {{ CombatFeed, HoldAction, QuestTracker, ResourceBar }} from "@fret_ui/hud_recipes"

export component Scene() {{
    col(key: "themed_root", w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: {theme}) {{
        row(gap: 10dp, align_y: .center) {{
            HudButton(label: "Resume")
            ActionPromptChip(glyph: "E", action_label: "Interact")
            HoldAction(label: "Revive")
        }}
        row(gap: 12dp) {{
            VitalBar(label: "Health", current: 0.72, ghost: 0.85, readout: "72 / 100", w: 260dp)
            ResourceBar(label: "Shield", kind: .Shield, current: 0.50, readout: "50 / 100", w: 260dp)
        }}
        CastBar(spell: "Nova", progress: 0.65, remaining_seconds: 1.4)
        PerfOverlay(fps: 120.0, frame_ms: 8.3, draw_calls: 420, memory_mib: 512.0)
        PartyFrame(members: [{{ id: 1u64, name: "Vanguard", role_label: "Tank", health: 0.82 }}])
        InventoryGrid(slots: [{{ id: 1u64, label: "Medkit", quantity: 3 }}])
        StatDiffCard(stats: [{{ id: 1u64, label: "Armor", equipped: 40, candidate: 52 }}])
        Scoreboard(teams: [{{
            id: 1u64,
            label: "Alpha",
            faction: .Friendly,
            affiliation: "Ally",
            players: [{{ id: 1u64, rank: 1, callsign: "Nova", kills: 8, deaths: 2, assists: 5, ping_ms: 19 }}],
        }}])
        QuestTracker(quests: [{{
            id: 1u64,
            label: "Hold sector",
            objectives: [{{ id: 1u64, label: "Defend core", completed: true }}],
        }}])
        CombatFeed(events: [{{ id: 1u64, text: "Parry successful", kind: .Block }}])
    }}
}}
"#
                )
            },
            |&hc, _, scene| scene.high_contrast(hc),
            |_, _, ui, ctx| {
                assert_interactive_a11y_roles_and_names(&ui, ctx);
                backgrounds.push(
                    ui.tree
                        .style(crate::craft_harness::keyed(&ui, "themed_root"))
                        .unwrap()
                        .background,
                );
            },
        );
    // High contrast uses pure black #000000 while desktop uses deep slate #060B12.
    assert_ne!(backgrounds[0], backgrounds[2]);
}

#[test]
fn game_and_hud_dim4_viewport_scale_and_density_modes_scale_monotonically() {
    let source = r#"@fret(1)
import { CastBar, GameTokens, HudButton, PartyFrame, THEME } from "@fret_ui/game"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: THEME) {
        HudButton(label: "Engage")
        CastBar(key: "cast_probe", spell: "Charge", progress: 0.5, remaining_seconds: 1.2, compact: COMPACT)
        PartyFrame(compact: COMPACT, members: [{ id: 1u64, name: "Scout", role_label: "DPS", health: 0.9 }])
    }
}
"#;
    let mut metrics = Vec::new();
    for (label, theme, compact) in [
        ("desktop-compact", "desktop", "true"),
        ("desktop-regular", "desktop", "false"),
        ("tv-large", "tv", "false"),
    ] {
        let code = source.replace("THEME", theme).replace("COMPACT", compact);
        let mut ui = SceneBuilder::new(&code, [640, 560]).mount();
        assert_clean_at(&mut ui, [640, 560], 1.0, label);
        let btn_h = required_bounds(&ui, find_button(&ui, "Engage")).height;
        let cast_h = required_bounds(&ui, crate::craft_harness::keyed(&ui, "cast_probe")).height;
        assert!(btn_h > 0.0 && cast_h > 0.0);
        metrics.push((label, btn_h, cast_h));
    }
    assert!(
        metrics[0].2 < metrics[1].2 && metrics[1].2 < metrics[2].2,
        "CastBar height must grow across compact -> regular -> TV: {metrics:?}"
    );
    assert!(
        metrics[0].1 <= metrics[1].1 && metrics[1].1 < metrics[2].1,
        "HudButton target height must grow on TV theme: {metrics:?}"
    );
}

#[test]
fn game_and_hud_dim5_text_scaling_1x_and_2x_zero_clip_and_zero_overlap() {
    let source = r#"@fret(1)
import { CastBar, GameTokens, HudButton, PerfOverlay, Scoreboard, VitalBar, desktop } from "@fret_ui/game"
import { CombatFeed, HoldAction, QuestTracker, ResourceBar } from "@fret_ui/hud_recipes"

export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        row(gap: 10dp) {
            HudButton(label: "Strike")
            HoldAction(label: "Capture")
        }
        VitalBar(label: "Health", current: 0.6, readout: "60 / 100", w: 320dp)
        ResourceBar(label: "Energy", kind: .Mana, current: 0.4, readout: "40 / 100", w: 320dp)
        CastBar(spell: "Barrier", progress: 0.5, remaining_seconds: 1.8)
        PerfOverlay(fps: 90.0, frame_ms: 11.1, draw_calls: 310, memory_mib: 410.0)
        Scoreboard(teams: [{
            id: 1u64,
            label: "Blue",
            faction: .Friendly,
            affiliation: "Ally",
            players: [{ id: 1u64, rank: 1, callsign: "Pilot", kills: 4, deaths: 1, assists: 2, ping_ms: 25 }],
        }])
        QuestTracker(quests: [{
            id: 1u64,
            label: "Escort convoy",
            objectives: [{ id: 1u64, label: "Reach gate", completed: true }],
        }])
        CombatFeed(events: [{ id: 1u64, text: "Shield restored", kind: .Heal }])
    }
}
"#;
    let viewport = [600, 1280];
    let normal = SceneBuilder::new(source, viewport).font_scale(1.0).mount();
    let mut scaled = SceneBuilder::new(source, viewport).font_scale(2.0).mount();
    assert_clean_at(&mut scaled, viewport, 2.0, "game+hud 2.0x text scale");
    assert_interactive_a11y_roles_and_names(&scaled, "game+hud 2.0x text scale");

    let n_strike = required_bounds(&normal, required_text(&normal, "Strike"));
    let s_strike = required_bounds(&scaled, required_text(&scaled, "Strike"));
    assert!(s_strike.height > n_strike.height * 1.4);

    let b1 = required_bounds(&scaled, find_button(&scaled, "Strike"));
    let b2 = required_bounds(&scaled, find_button(&scaled, "Capture"));
    assert!(!rects_overlap(b1, b2, 0.5), "2.0x HUD buttons overlapped");
}

#[test]
fn game_and_hud_dim6_ltr_and_rtl_mirroring_preserves_ltr_telemetry_islands() {
    let source = r#"@fret(1)
import { CastBar, GameTokens, HudButton, PerfOverlay, desktop } from "@fret_ui/game"
import { ResourceBar } from "@fret_ui/hud_recipes"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        row(gap: 12dp) {
            HudButton(label: "First action")
            HudButton(label: "Second action")
        }
        CastBar(spell: "Pulse", progress: 0.4, remaining_seconds: 2.5)
        ResourceBar(label: "Health", readout: "80 / 100", current: 0.8, w: 300dp)
        PerfOverlay(fps: 60.0, frame_ms: 16.6, draw_calls: 256, memory_mib: 384.0)
    }
}
"#;
    let ltr = SceneBuilder::new(source, [560, 420])
        .direction(Direction::Ltr)
        .mount();
    let rtl = SceneBuilder::new(source, [560, 420])
        .direction(Direction::Rtl)
        .mount();

    assert!(
        required_bounds(&ltr, find_button(&ltr, "First action")).x
            < required_bounds(&ltr, find_button(&ltr, "Second action")).x
    );
    assert!(
        required_bounds(&rtl, find_button(&rtl, "First action")).x
            > required_bounds(&rtl, find_button(&rtl, "Second action")).x
    );
    // Physical .ltr numeric islands stay LTR inside RTL HUD surfaces.
    assert_eq!(
        rtl.tree
            .resolved_layout_direction(required_text(&rtl, "2.5 s")),
        Direction::Ltr
    );
    assert_eq!(
        rtl.tree
            .resolved_layout_direction(required_text(&rtl, "80 / 100")),
        Direction::Ltr
    );
}

#[test]
fn game_and_hud_dim7_a11y_and_live_locale_switching_including_quest_complete() {
    let source = r#"@fret(1)
import { CastBar, GameTokens, Scoreboard, VitalBar, desktop } from "@fret_ui/game"
import { DialogBox, HoldAction, QuestTracker } from "@fret_ui/hud_recipes"

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        VitalBar(current: 0.65, readout: "65 / 100")
        CastBar(status: .Completed, progress: 1.0)
        Scoreboard(teams: [])
        HoldAction(ready: true)
        QuestTracker(
            show_track: true,
            quests: [{
                id: 1u64,
                label: "Beacon",
                objectives: [{ id: 1u64, label: "Signal", completed: true }],
            }],
        )
        DialogBox(speaker: "HQ", line: "Standing by.", show_advance: true, show_cancel: true)
    }
}
"#;
    assert_locale_catalog_key_parity("@fret_ui/game");
    assert_locale_catalog_key_parity("@fret_ui/hud_recipes");
    let mut ui = SceneBuilder::new(source, [640, 760]).mount();
    for (locale, expected) in [
        (
            "en",
            ["Health", "Complete", "Continue", "Cancel", "Scoreboard"],
        ),
        (
            "fr",
            [
                "Santé",
                "Terminé",
                "Continuer",
                "Annuler",
                "Tableau des scores",
            ],
        ),
        (
            "de",
            [
                "Gesundheit",
                "Abgeschlossen",
                "Weiter",
                "Abbrechen",
                "Punktetafel",
            ],
        ),
    ] {
        switch_locale(&mut ui, locale, Direction::Ltr);
        assert_interactive_a11y_roles_and_names(&ui, &format!("game+hud locale {locale}"));
        for label in expected {
            assert_text_present(&ui, label, &format!("game+hud locale {locale}"));
        }
        if locale != "en" {
            assert_no_plain_text(
                &ui,
                &["Health", "Complete", "Continue", "Cancel", "Scoreboard"],
                &format!("game+hud locale {locale}"),
            );
        }
    }

    let pseudo = fret_data::i18n::PseudoLocalizer::transform("Mission complete", Direction::Rtl);
    let rtl_scene = r#"@fret(1)
import { GameTokens, HudButton, desktop } from "@fret_ui/game"
import { DialogBox } from "@fret_ui/hud_recipes"
extern pseudo_label: String
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        HudButton(label: pseudo_label)
        DialogBox(speaker: pseudo_label, line: pseudo_label, show_advance: true, advance_label: pseudo_label)
    }
}
"#;
    let mut store = fret_data::DataStore::new();
    let key = store.path("pseudo_label");
    let _ = store.set(key, pseudo.clone().into());
    let mut rtl_ui = SceneBuilder::new(rtl_scene, [560, 320])
        .direction(Direction::Rtl)
        .store(store)
        .mount();
    rtl_ui.pump(Duration::ZERO).unwrap();
    assert_clean_at(&mut rtl_ui, [560, 320], 1.0, "game+hud expanded rtl pseudo");
    assert_interactive_a11y_roles_and_names(&rtl_ui, "game+hud expanded rtl pseudo");
    assert_text_present(&rtl_ui, &pseudo, "game+hud expanded rtl pseudo");
}
