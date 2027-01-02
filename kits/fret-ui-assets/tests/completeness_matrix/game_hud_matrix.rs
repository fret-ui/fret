//! 7-Dimension Official Component Completeness Matrix for `@fret_ui/game` and `@fret_ui/hud_recipes`.

use std::time::Duration;

use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, PointerId, PseudoState, SeatId, WakeDemand,
    layout::Direction,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::{Color, Rect};
use fret_test::{Finder, FretTester};

use super::{
    ExecutedCoverage, assert_clean_at, assert_hover_press_disabled_actions,
    assert_interactive_a11y_roles_and_names, assert_interactive_owner,
    assert_locale_catalog_key_parity, assert_no_plain_text, assert_tab_focus_ring,
    assert_text_present, assert_text_present_in_subtree, assert_within_clip_and_hit_testable,
    find_button, is_text_painted, maybe_save_proof_png, mount_with_arabic_catalogs, pointer_center,
    pointer_down_on, pointer_up_on, press_key_up, resolve_accessible_name, switch_locale,
};
use crate::craft_harness::{
    APP_FONTS, CraftMatrix, LayoutCheck, MatrixCase, SceneBuilder,
    assert_drawlist_text_contrast_with_required, keyed, luminance, pin_fonts, rects_overlap,
    required_bounds, required_text,
};

#[test]
fn game_and_hud_bidirectional_exported_catalogs_are_complete() {
    let mut game_cov = ExecutedCoverage::new("fret-ui-game");
    let mut hud_cov = ExecutedCoverage::new("recipes/hud");

    for (uri, viewport, is_game, is_hud) in [
        (
            "@fret_ui/stories/src/game/compound_combat_hud.fret",
            (1920.0, 1080.0),
            true,
            false,
        ),
        (
            "@fret_ui/stories/src/game/compound_tactical_overlays.fret",
            (1920.0, 1080.0),
            true,
            false,
        ),
        (
            "@fret_ui/stories/src/game/tactical_hud.fret",
            (800.0, 680.0),
            true,
            false,
        ),
        (
            "@fret_ui/stories/src/game/combat_and_rpg.fret",
            (960.0, 760.0),
            true,
            true,
        ),
        (
            "@fret_ui/stories/src/game/hud_kit_suite.fret",
            (1024.0, 816.0),
            true,
            true,
        ),
        (
            "@fret_ui/stories/src/game/pause_menu.fret",
            (960.0, 360.0),
            true,
            false,
        ),
        (
            "@fret_ui/stories/src/game/transition_curtain.fret",
            (640.0, 360.0),
            true,
            false,
        ),
        (
            "@fret_ui/stories/src/hud/mission.fret",
            (720.0, 920.0),
            false,
            true,
        ),
    ] {
        let roles: &[(&str, SeatId)] = if uri.ends_with("hud_kit_suite.fret")
            || uri.ends_with("compound_tactical_overlays.fret")
        {
            &[("player_two", SeatId(1))]
        } else {
            &[]
        };
        if is_game {
            game_cov.mount_and_record_story_with_roles(uri, viewport, roles);
        }
        if is_hud {
            hud_cov.mount_and_record_story_with_roles(uri, viewport, roles);
        }
    }

    game_cov.assert_complete(&[
        "HudSafeFrame",
        "PauseMenuShell",
        "TransitionCurtain",
        "AuraStripRoot",
        "AuraStripBadge",
        "AuraStripIcon",
        "AuraStripStacks",
        "AuraStripTimer",
        "AuraStripOverflow",
        "CastBarRoot",
        "CastBarIcon",
        "CastBarLabel",
        "CastBarTrack",
        "CastBarFill",
        "CastBarTick",
        "CombatVitalsRoot",
        "CombatVitalsResource",
        "CombatVitalsReadout",
        "CombatVitalsFill",
        "CombatVitalsTrail",
        "CombatVitalsTrack",
        "InventoryGridRoot",
        "InventoryGridCells",
        "InventoryGridDetails",
        "InventoryGridTransfer",
        "PartyFrameRoot",
        "PartyFrameMember",
        "PartyFrameName",
        "PartyFrameBadges",
        "PartyFrameVitals",
        "ItemSlotRoot",
        "ItemSlotFace",
        "ItemSlotArt",
        "ItemSlotRarity",
        "ItemSlotQuantity",
        "ItemSlotCooldown",
        "ItemSlotOverlay",
        "ItemSlotTransferTarget",
    ]);
    hud_cov.assert_complete(&["DialogBox", "HoldAction", "QuestTracker", "MinimapFrame"]);
}

#[test]
fn game_story_transition_curtain_interactive_uncover_and_recover() {
    let blueprint =
        crate::package_fixtures::load("@fret_ui/stories/src/game/transition_curtain.fret");
    let viewport = [640, 360];
    let mut ui = FretTester::mount_with_store(
        blueprint,
        "Story",
        (viewport[0] as f32, viewport[1] as f32),
        crate::package_fixtures::standard_tags(),
        DataStore::new(),
    )
    .unwrap();
    pin_fonts(&mut ui, APP_FONTS);
    ui.set_screen_overlay(true);
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();

    // Frame 0: starts covered with `"Loading checkpoint"` (contrast >= 4.5) and interactive
    // `"Finish loading"` button so the Gallery user is never deadlocked!
    let curtain = keyed(&ui, "game-curtain");
    let loading = keyed(&ui, "game-curtain-loading");
    assert_eq!(
        required_bounds(&ui, curtain),
        Rect::new(0.0, 0.0, 640.0, 360.0)
    );
    assert!(ui.tree.eligibility(loading).is_painted());
    let fg = ui.tree.style(loading).unwrap().text_color;
    let bg = ui.tree.style(curtain).unwrap().background;
    assert!((luminance(fg) + 0.05) / (luminance(bg) + 0.05) >= 4.5);

    // Let the curtain's enter fade settle to full opacity before capturing the covered proof PNG.
    ui.pump_until_settled().unwrap();
    let uncover = keyed(&ui, "curtain-uncover");
    assert_within_clip_and_hit_testable(&ui, uncover, viewport, "transition_curtain uncover btn");
    maybe_save_proof_png(&mut ui, "transition-curtain-covered.png");

    // Click `"Finish loading"` -> curtain exits cleanly, loaded scene is visible & interactive!
    ui.click(&Finder::Key("curtain-uncover"), true).unwrap();
    ui.pump_until_settled().unwrap();
    assert!(
        !is_text_painted(&ui, "Loading checkpoint"),
        "TransitionCurtain remained painted after clicking Finish loading"
    );
    assert!(
        ui.tree.find_by_key(ui.root(), "game-curtain").is_none()
            || !ui.tree.is_painted(keyed(&ui, "game-curtain")),
        "game-curtain did not exit cleanly after uncovering"
    );
    assert_text_present(
        &ui,
        "Checkpoint ready",
        "transition_curtain uncovered scene",
    );
    let cover = keyed(&ui, "curtain-cover");
    assert_within_clip_and_hit_testable(&ui, cover, viewport, "transition_curtain cover btn");
    maybe_save_proof_png(&mut ui, "transition-curtain-uncovered.png");

    // Click `"Load next scene"` -> curtain re-covers cleanly!
    ui.click(&Finder::Key("curtain-cover"), true).unwrap();
    ui.pump_until_settled().unwrap();
    assert_text_present(
        &ui,
        "Loading checkpoint",
        "transition_curtain re-covered scene",
    );
    assert!(ui.tree.is_painted(keyed(&ui, "game-curtain")));
    assert_within_clip_and_hit_testable(
        &ui,
        keyed(&ui, "curtain-uncover"),
        viewport,
        "transition_curtain re-covered uncover btn",
    );
}

#[test]
fn game_p2_2_hud_safe_frame_preserves_custom_high_contrast_theme() {
    let custom_source = r##"@fret(1)
import { GameTokens, HudSafeFrame } from "@fret_ui/game"

theme custom_hc for GameTokens {
    panel = #101820
    ink = #E0FFFF
    accent = #FF44AA
    outline = #44FF88
    high_contrast = true
}

export component Scene() {
    col(w: 100vw, h: 100vh) @theme(apply: custom_hc) {
        HudSafeFrame(w: 100%, h: 100%) {
            fill content {
                frame(
                    key: "custom_probe",
                    w: 120dp,
                    h: 40dp,
                    bg: $GameTokens.accent,
                    border: { width: 2px, color: $GameTokens.outline },
                ) {
                    text("Custom HC", key: "custom_ink", color: $GameTokens.ink)
                }
            }
        }
    }
}
"##;
    // 1. Omitted `high_contrast` prop + `$env.prefers_high_contrast == false`:
    //    custom high-contrast GameTokens theme MUST NOT be clobbered by built-in hud_high_contrast!
    //    `game-safe-inner` lives directly inside HudSafeFrame's own @theme scope (`color: $GameTokens.ink`).
    let custom_ink = Color::from_srgb8(0xE0, 0xFF, 0xFF, 0xFF);
    let builtin_hc_ink = Color::from_srgb8(0xFF, 0xFF, 0xFF, 0xFF);
    let ui = SceneBuilder::new(custom_source, [640, 360])
        .high_contrast(false)
        .mount();
    let safe_inner_style = ui.tree.style(keyed(&ui, "game-safe-inner")).unwrap();
    let probe_style = ui.tree.style(keyed(&ui, "custom_probe")).unwrap();
    let ink_style = ui.tree.style(keyed(&ui, "custom_ink")).unwrap();
    assert_eq!(
        safe_inner_style.text_color, custom_ink,
        "P2-2: HudSafeFrame clobbered caller custom high-contrast ink inside safe_inner!"
    );
    assert_eq!(
        probe_style.background,
        Color::from_srgb8(0xFF, 0x44, 0xAA, 0xFF),
        "P2-2: HudSafeFrame clobbered caller custom high-contrast accent!"
    );
    assert_eq!(
        probe_style.border_color,
        Color::from_srgb8(0x44, 0xFF, 0x88, 0xFF),
        "P2-2: HudSafeFrame clobbered caller custom high-contrast outline!"
    );
    assert_eq!(
        ink_style.text_color, custom_ink,
        "P2-2: HudSafeFrame clobbered caller custom high-contrast ink!"
    );

    // 2. Ambient `$env.prefers_high_contrast == true` still applies built-in `hud_high_contrast`
    //    inside HudSafeFrame's own theme scope (`game-safe-inner` ink becomes #FFFFFF).
    let ambient_hc = SceneBuilder::new(custom_source, [640, 360])
        .high_contrast(true)
        .mount();
    assert_eq!(
        ambient_hc
            .tree
            .style(keyed(&ambient_hc, "game-safe-inner"))
            .unwrap()
            .text_color,
        builtin_hc_ink,
        "ambient prefers_high_contrast should apply built-in hud_high_contrast ink (#FFFFFF)"
    );

    // 3. Explicit `high_contrast: false` overrides ambient `$env.prefers_high_contrast == true`.
    let explicit_false_source = custom_source.replace(
        "HudSafeFrame(w: 100%, h: 100%)",
        "HudSafeFrame(w: 100%, h: 100%, high_contrast: false)",
    );
    let explicit_false = SceneBuilder::new(&explicit_false_source, [640, 360])
        .high_contrast(true)
        .mount();
    assert_eq!(
        explicit_false
            .tree
            .style(keyed(&explicit_false, "game-safe-inner"))
            .unwrap()
            .text_color,
        custom_ink,
        "explicit high_contrast: false must keep caller theme even when prefers_high_contrast is true"
    );

    // 4. Explicit `high_contrast: true` applies built-in `hud_high_contrast` even when ambient is false.
    let explicit_true_source = custom_source.replace(
        "HudSafeFrame(w: 100%, h: 100%)",
        "HudSafeFrame(w: 100%, h: 100%, high_contrast: true)",
    );
    let explicit_true = SceneBuilder::new(&explicit_true_source, [640, 360])
        .high_contrast(false)
        .mount();
    assert_eq!(
        explicit_true
            .tree
            .style(keyed(&explicit_true, "game-safe-inner"))
            .unwrap()
            .text_color,
        builtin_hc_ink,
        "explicit high_contrast: true must apply built-in hud_high_contrast"
    );
}

#[test]
fn game_and_hud_dim1_keyboard_focus_activation_and_focus_ring() {
    let source = r#"@fret(1)
import { GameTokens, HudButton, HudSafeFrame, PauseMenuShell, desktop } from "@fret_ui/game"
import { DialogBox, HoldAction, QuestTracker } from "@fret_ui/hud_recipes"

export component Scene() {
    state presses: Int = 0
    state toggled: Bool = false
    state paused: Bool = false
    HudSafeFrame(w: 100%, h: 100%, bg: $GameTokens.curtain) @theme(apply: desktop) {
        fill content {
            PauseMenuShell(
                open: paused,
                title: "Paused",
                status: "Standing by",
                reduced_transparency: true,
            ) {
                on dismiss => set paused = false
                fill content {
                    col(w: 100%, h: 100%, pad: 12dp, gap: 10dp) {
                        row(gap: 8dp) {
                            HudButton(label: "Deploy") { on press => set presses = presses + 1 }
                            HudButton(label: "Pause game") { on press => set paused = true }
                        }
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
                fill actions {
                    HudButton(label: "Resume mission") { on press => set paused = false }
                }
            }
        }
    }
}
"#;
    let viewport = [640, 560];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let backdrop = ui.tree.style(ui.root()).unwrap().background;

    let deploy = find_button(&ui, "Deploy");
    assert_interactive_owner(
        &ui,
        deploy,
        SemanticsRole::Button,
        Some("Deploy"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "game HudButton owner",
    );
    assert_tab_focus_ring(&mut ui, deploy, viewport, backdrop, "game HudButton");
    press_key_up(&mut ui, KeyCode::Enter);
    required_text(&ui, "Presses: 1");

    let quest_btn = find_button(&ui, "Secure relay");
    assert_interactive_owner(
        &ui,
        quest_btn,
        SemanticsRole::Button,
        Some("Secure relay"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "hud QuestTracker toggle",
    );
    assert_tab_focus_ring(
        &mut ui,
        quest_btn,
        viewport,
        backdrop,
        "hud QuestTracker toggle",
    );

    let proceed = find_button(&ui, "Proceed");
    assert_tab_focus_ring(&mut ui, proceed, viewport, backdrop, "hud DialogBox choice");

    // P1-1: Exercise PauseMenuShell modal open, keyboard focus inside modal, and Escape dismiss!
    ui.click(
        &Finder::Label("Pause game").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    ui.pump_until_settled().unwrap();
    let resume = find_button(&ui, "Resume mission");
    assert_interactive_owner(
        &ui,
        resume,
        SemanticsRole::Button,
        Some("Resume mission"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "game PauseMenuShell Resume action",
    );
    assert_tab_focus_ring(
        &mut ui,
        resume,
        viewport,
        backdrop,
        "game PauseMenuShell Resume",
    );
    let resp = ui.dispatch(fret_core::InputEvent::KeyDown {
        stroke: fret_core::KeyStroke::logical(KeyCode::Escape, fret_core::Modifiers::default()),
        repeat: false,
    });
    assert!(resp.consumed, "PauseMenuShell did not consume Escape");
    let attempts: Vec<_> = ui.tree.drain_dismiss_attempts().collect();
    assert_eq!(
        attempts.len(),
        1,
        "PauseMenuShell did not enqueue dismiss attempt on Escape"
    );
    assert!(ui.tree.resolve_dismiss_attempt(attempts[0], true));
    ui.pump_until_settled().unwrap();
    assert!(
        !is_text_painted(&ui, "Resume mission"),
        "PauseMenuShell did not dismiss on Escape"
    );
    assert_eq!(ui.tree.surface_layers(ui.root()).count(), 0);
}

#[test]
fn game_and_hud_dim2_pointer_hover_pressed_and_disabled_transitions() {
    let source = r#"@fret(1)
import { GameTokens, HudButton, desktop } from "@fret_ui/game"
import { HoldAction } from "@fret_ui/hud_recipes"

action fired(String)

export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        row(gap: 10dp) {
            HudButton(label: "Ready action") { on press => emit fired("Ready action") }
            HudButton(label: "Locked action", disabled: true) { on press => emit fired("Locked action") }
        }
        row(gap: 10dp) {
            HoldAction(label: "Hold enabled", hold_duration: 500ms) { on press => emit fired("Hold enabled") }
            HoldAction(label: "Hold disabled", hold_duration: 500ms, disabled: true) { on press => emit fired("Hold disabled") }
        }
    }
}
"#;
    // P2-15: Normal motion (`reduced_motion(false)`), target-scoped paint diffs, observable
    // actions on enabled & disabled controls, and advancing HoldAction to real 500ms confirm!
    let mut ui = SceneBuilder::new(source, [460, 220])
        .reduced_motion(false)
        .mount();
    let on = find_button(&ui, "Ready action");
    let off = find_button(&ui, "Locked action");
    assert_hover_press_disabled_actions(
        &mut ui,
        on,
        off,
        ("fired", Some("Ready action")),
        None,
        "game HudButton",
    );

    let hold_on = find_button(&ui, "Hold enabled");
    let hold_off = find_button(&ui, "Hold disabled");
    assert_hover_press_disabled_actions(
        &mut ui,
        hold_on,
        hold_off,
        ("fired", Some("Hold enabled")),
        Some(500),
        "hud HoldAction",
    );
}

#[test]
fn game_and_hud_dim3_all_official_themes_have_clean_layout_and_contrast() {
    let mut backgrounds = Vec::<Color>::new();
    CraftMatrix::new(&[MatrixCase::new([980, 2400])])
        .layout(LayoutCheck::Clean)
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
    ActionPromptChip, CastBar, GameTokens, HudButton, HudLabel, HudSafeFrame, HudTypography,
    InventoryGrid, PartyFrame, PauseMenuShell, PerfOverlay, Scoreboard, StatDiffCard, VitalBar,
    {theme},
}} from "@fret_ui/game"
import {{ CombatFeed, HoldAction, QuestTracker, ResourceBar }} from "@fret_ui/hud_recipes"

export component Scene() {{
    col(key: "themed_root", w: 100vw, h: 100vh, bg: $GameTokens.curtain, skin: HudTypography) @theme(apply: {theme}) {{
        HudSafeFrame(w: 100%, h: 100%, band: .Action) {{
            fill content {{
                col(w: 100%, h: 100%, pad: 12dp, gap: 10dp) {{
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
                    PerfOverlay(fps: 120.0, frame_time: 8.3ms, draw_calls: 420, memory_mib: 512.0)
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
                    PauseMenuShell(open: false, host_height: 44dp) {{
                        fill content {{ HudLabel(label: "Live match active") }}
                    }}
                }}
            }}
        }}
    }}
}}
"#
                )
            },
            |&hc, _, scene| scene.high_contrast(hc),
            |&hc, case, mut ui, ctx| {
                // P2-24: Assert explicit contrast verdicts (resolving any NeedsReview via CPU
                // pixel sampling) on key Game/HUD labels across all 4 official themes!
                assert_drawlist_text_contrast_with_required(
                    &mut ui,
                    case.viewport,
                    ctx,
                    hc,
                    16.0,
                    &[
                        "Resume",
                        "Interact",
                        "Revive",
                        "Health",
                        "Shield",
                        "Vanguard",
                        "Medkit",
                        "Armor",
                        "Ally · Alpha",
                        "Hold sector",
                        "Parry successful",
                        "Live match active",
                    ],
                );
                assert_interactive_a11y_roles_and_names(&ui, ctx);
                backgrounds.push(ui.tree.style(keyed(&ui, "themed_root")).unwrap().background);
            },
        );
    assert_ne!(backgrounds[0], backgrounds[2]);
}

#[test]
fn game_and_hud_dim4_viewport_scale_and_density_modes_scale_monotonically() {
    let source = r#"@fret(1)
import { CastBar, GameTokens, HudButton, HudSafeFrame, PartyFrame, THEME } from "@fret_ui/game"

export component Scene() {
    HudSafeFrame(w: 100vw, h: 100vh, bg: $GameTokens.curtain) @theme(apply: THEME) {
        fill content {
            col(w: 100%, h: 100%, pad: 12dp, gap: 10dp) {
                HudButton(label: "Engage")
                CastBar(key: "cast_probe", spell: "Charge", progress: 0.5, remaining_seconds: 1.2, compact: COMPACT)
                PartyFrame(compact: COMPACT, members: [{ id: 1u64, name: "Scout", role_label: "DPS", health: 0.9 }])
            }
        }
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
        let mut ui = SceneBuilder::new(&code, [860, 760]).mount();
        assert_clean_at(&mut ui, [860, 760], 1.0, label);
        let btn_h = required_bounds(&ui, find_button(&ui, "Engage")).height;
        let cast_h = required_bounds(&ui, keyed(&ui, "cast_probe")).height;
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
import {
    CastBar, GameTokens, HudButton, HudSafeFrame, PerfOverlay, Scoreboard, VitalBar, desktop,
} from "@fret_ui/game"
import { CombatFeed, HoldAction, QuestTracker, ResourceBar } from "@fret_ui/hud_recipes"

export component Scene() {
    HudSafeFrame(w: 100%, h: 100%, bg: $GameTokens.curtain) @theme(apply: desktop) {
        fill content {
            col(w: 100%, h: 100%, pad: 12dp, gap: 10dp) {
                row(gap: 10dp) {
                    HudButton(label: "Strike")
                    HoldAction(label: "Capture")
                }
                VitalBar(label: "Health", current: 0.6, readout: "60 / 100", w: 360dp)
                ResourceBar(label: "Energy", kind: .Mana, current: 0.4, readout: "40 / 100", w: 360dp)
                CastBar(spell: "Barrier", progress: 0.5, remaining_seconds: 1.8)
                PerfOverlay(fps: 90.0, frame_time: 11.1ms, draw_calls: 310, memory_mib: 410.0)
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
    }
}
"#;
    let viewport = [760, 1560];
    let mut normal = SceneBuilder::new(source, viewport).font_scale(1.0).mount();
    let mut scaled = SceneBuilder::new(source, viewport).font_scale(2.0).mount();
    // P1-2: Enforce ZERO `TextTruncation` at BOTH 1.0x and 2.0x text scale!
    assert_clean_at(&mut normal, viewport, 1.0, "game+hud 1.0x text scale");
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
import { CastBar, GameTokens, HudButton, HudSafeFrame, PerfOverlay, desktop } from "@fret_ui/game"
import { ResourceBar } from "@fret_ui/hud_recipes"

export component Scene() {
    HudSafeFrame(w: 100%, h: 100%, bg: $GameTokens.curtain) @theme(apply: desktop) {
        fill content {
            col(w: 100%, h: 100%, pad: 12dp, gap: 12dp) {
                row(gap: 12dp) {
                    HudButton(label: "First action")
                    HudButton(label: "Second action")
                }
                CastBar(spell: "Pulse", progress: 0.4, remaining_seconds: 2.5)
                ResourceBar(label: "Health", readout: "80 / 100", current: 0.8, w: 300dp)
                PerfOverlay(fps: 60.0, frame_time: 16.6ms, draw_calls: 256, memory_mib: 384.0)
            }
        }
    }
}
"#;
    let ltr = SceneBuilder::new(source, [640, 480])
        .direction(Direction::Ltr)
        .mount();
    let rtl = SceneBuilder::new(source, [640, 480])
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
import { CastBar, GameTokens, PauseMenuShell, Scoreboard, VitalBar, desktop } from "@fret_ui/game"
import { DialogBox, HoldAction, QuestTracker } from "@fret_ui/hud_recipes"

export component Scene() {
    col(key: "game_l10n_root", w: 100%, h: 100%, pad: 16dp, gap: 10dp, bg: $GameTokens.curtain) @theme(apply: desktop) {
        VitalBar(current: 0.65, readout: "65 / 100")
        CastBar(key: "cast_bar_l10n", status: .Completed, progress: 1.0)
        Scoreboard(teams: [])
        HoldAction(ready: true)
        QuestTracker(
            key: "quest_tracker_l10n",
            show_track: true,
            quests: [{
                id: 1u64,
                label: "Beacon",
                objectives: [{ id: 1u64, label: "Signal", completed: true }],
            }],
        )
        DialogBox(
            key: "dialog_box_l10n",
            speaker: "HQ",
            line: "Standing by.",
            show_advance: true,
            show_cancel: true,
        )
        PauseMenuShell(open: false, host_height: 24dp) {
            fill content { text("HUD active") }
        }
    }
}
"#;
    assert_locale_catalog_key_parity("@fret_ui/game");
    assert_locale_catalog_key_parity("@fret_ui/hud_recipes");
    let mut ui = mount_with_arabic_catalogs(
        source,
        &[
            (
                "@fret_ui/game",
                &[
                    ("fret-ui-game-vital-health", "الصحة"),
                    ("fret-ui-game-cast-completed", "تم الإلقاء"),
                    ("fret-ui-game-scoreboard", "لوحة النتائج"),
                ],
            ),
            (
                "@fret_ui/hud_recipes",
                &[
                    ("fret-ui-hud-quest-complete", "مكتمل"),
                    ("fret-ui-hud-quests", "المهام"),
                    ("fret-ui-hud-quest-track", "تتبع"),
                    ("fret-ui-hud-dialogue", "حوار"),
                    ("fret-ui-hud-dialogue-continue", "متابعة"),
                    ("fret-ui-hud-radial-cancel", "إلغاء"),
                    ("fret-ui-hud-hold-label", "اضغط مطولاً"),
                    ("fret-ui-hud-hold-confirm-again", "تأكيد"),
                ],
            ),
        ],
        [640, 820],
    );
    for (locale, health, quest_complete, cast_completed, cont, cancel, scoreboard) in [
        (
            "en",
            "Health",
            "Complete",
            "Completed",
            "Continue",
            "Cancel",
            "Scoreboard",
        ),
        (
            "fr",
            "Santé",
            "Terminé",
            "Terminé",
            "Continuer",
            "Annuler",
            "Tableau des scores",
        ),
        (
            "de",
            "Gesundheit",
            "Abgeschlossen",
            "Abgeschlossen",
            "Weiter",
            "Abbrechen",
            "Punktetafel",
        ),
    ] {
        switch_locale(&mut ui, locale, Direction::Ltr);
        assert_interactive_a11y_roles_and_names(&ui, &format!("game+hud locale {locale}"));
        for label in [health, cont, cancel, scoreboard] {
            assert_text_present(&ui, label, &format!("game+hud locale {locale}"));
        }

        // P2-18: Scope QuestTracker completion badge strictly inside the targeted QuestTracker
        // objective row ("Signal"), separate from CastBar!
        let quest_tracker = keyed(&ui, "quest_tracker_l10n");
        let signal_node = assert_text_present_in_subtree(
            &ui,
            quest_tracker,
            "Signal",
            &format!("QuestTracker objective row {locale}"),
        );
        let objective_row = std::iter::successors(Some(signal_node), |&n| ui.tree.parent(n))
            .find(|&n| {
                ui.tree
                    .semantic_node(n)
                    .is_some_and(|s| s.role == SemanticsRole::ListItem)
            })
            .expect("missing ListItem ancestor for QuestTracker objective");
        assert_text_present_in_subtree(
            &ui,
            objective_row,
            quest_complete,
            &format!("P2-18 QuestTracker objective completion badge ({locale})"),
        );

        let cast_bar = keyed(&ui, "cast_bar_l10n");
        assert_text_present_in_subtree(
            &ui,
            cast_bar,
            cast_completed,
            &format!("P2-18 CastBar completed status ({locale})"),
        );

        if locale != "en" {
            assert_no_plain_text(
                &ui,
                &[
                    "Health",
                    "Complete",
                    "Completed",
                    "Continue",
                    "Cancel",
                    "Scoreboard",
                ],
                &format!("game+hud locale {locale}"),
            );
        }
    }

    // Record LTR DialogBox footer button order before switching live to Arabic RTL on SAME mount.
    let de_continue_x = required_bounds(&ui, find_button(&ui, "Weiter")).x;
    let de_cancel_x = required_bounds(&ui, find_button(&ui, "Abbrechen")).x;
    assert!(de_continue_x < de_cancel_x);

    // P2-17: Live same-mount `en -> fr -> de -> ar` Arabic switching via compiled in-memory ar.ftl!
    switch_locale(&mut ui, "ar", Direction::Rtl);
    assert_interactive_a11y_roles_and_names(&ui, "game+hud live arabic rtl");
    for ar_label in ["الصحة", "لوحة النتائج", "متابعة", "إلغاء"] {
        assert_text_present(&ui, ar_label, "game+hud live arabic rtl");
    }

    // P2-18 in Arabic too: distinct QuestTracker badge `"مكتمل"` vs CastBar `"تم الإلقاء"`.
    let quest_tracker = keyed(&ui, "quest_tracker_l10n");
    let signal_node = assert_text_present_in_subtree(&ui, quest_tracker, "Signal", "ar quest row");
    let objective_row = std::iter::successors(Some(signal_node), |&n| ui.tree.parent(n))
        .find(|&n| {
            ui.tree
                .semantic_node(n)
                .is_some_and(|s| s.role == SemanticsRole::ListItem)
        })
        .expect("missing ListItem ancestor in Arabic");
    assert_text_present_in_subtree(&ui, objective_row, "مكتمل", "ar QuestTracker badge");
    assert_text_present_in_subtree(
        &ui,
        keyed(&ui, "cast_bar_l10n"),
        "تم الإلقاء",
        "ar CastBar status",
    );

    assert_no_plain_text(
        &ui,
        &[
            "Health",
            "Complete",
            "Completed",
            "Continue",
            "Cancel",
            "Scoreboard",
            "Gesundheit",
            "Abgeschlossen",
            "Weiter",
            "Abbrechen",
            "Punktetafel",
        ],
        "game+hud live arabic rtl",
    );
    assert_eq!(
        ui.tree
            .resolved_layout_direction(keyed(&ui, "game_l10n_root")),
        Direction::Rtl
    );
    let ar_continue = find_button(&ui, "متابعة");
    let ar_cancel = find_button(&ui, "إلغاء");
    assert_eq!(
        resolve_accessible_name(&ui, ar_continue).as_deref(),
        Some("متابعة")
    );
    assert_eq!(
        resolve_accessible_name(&ui, ar_cancel).as_deref(),
        Some("إلغاء")
    );
    assert!(
        required_bounds(&ui, ar_continue).x > required_bounds(&ui, ar_cancel).x,
        "DialogBox footer buttons must mirror in live Arabic RTL switch"
    );
}

#[test]
fn g1_story_mounts_each_family_and_rejects_both_sealed_directions() {
    let source = r#"@fret(1)
import { RaidHud } from "@fret_ui/stories/game/compound_combat_hud.fret"
export component Scene() { RaidHud() }
"#;
    let mut ui = SceneBuilder::new(source, [1920, 1080])
        .reduced_motion(true)
        .mount();
    for (key, role) in [
        ("squad", SemanticsRole::List),
        ("Ren", SemanticsRole::ProgressIndicator),
        ("effects", SemanticsRole::List),
        ("satchel", SemanticsRole::Group),
        ("pack", SemanticsRole::Grid),
        ("tonic", SemanticsRole::Button),
        ("blade", SemanticsRole::GridCell),
        ("sealed", SemanticsRole::GridCell),
    ] {
        let node = keyed(&ui, key);
        assert_eq!(ui.tree.semantic_node(node).unwrap().role, role, "{key}");
        assert!(
            ui.tree.is_painted(node) && resolve_accessible_name(&ui, node).is_some(),
            "{key}"
        );
    }
    for (name, role) in [
        ("Kael", SemanticsRole::ProgressIndicator),
        ("Solar lance", SemanticsRole::ProgressIndicator),
        ("Venom", SemanticsRole::ListItem),
        ("Ren, Seer", SemanticsRole::ListItem),
    ] {
        assert!(
            ui.tree.node_ids().any(|id| ui
                .tree
                .semantic_node(id)
                .is_some_and(|s| s.role == role
                    && s.label.as_deref().is_some_and(|label| label.contains(name)))),
            "{name}"
        );
    }
    let tonic = keyed(&ui, "tonic");
    assert_eq!(
        resolve_accessible_name(&ui, tonic).unwrap(),
        "Tonic, Legendary, 3 items"
    );
    assert_text_present_in_subtree(&ui, tonic, "★", "Tonic rarity");
    ui.click(&Finder::Key("tonic"), true).unwrap();
    assert_eq!(
        resolve_accessible_name(&ui, tonic).unwrap(),
        "Tonic, Legendary, 2 items"
    );
    let blade = keyed(&ui, "blade");
    let rune = keyed(&ui, "rune");
    let sealed = keyed(&ui, "sealed");
    for (from, to, reject, cancel) in [
        (blade, sealed, true, false),
        (sealed, blade, true, false),
        (blade, rune, false, true),
        (blade, rune, false, false),
    ] {
        pointer_down_on(&mut ui, from);
        let [x, y] = pointer_center(&ui, from);
        let point = pointer_center(&ui, to);
        ui.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point,
            delta: [point[0] - x, point[1] - y],
        });
        ui.pump(Duration::from_millis(16)).unwrap();
        let state = ui.tree.pseudo_state(to);
        assert!(state.contains(PseudoState::DRAG_OVER));
        assert_eq!(state.contains(PseudoState::INVALID), reject);
        if reject {
            required_text(&ui, "Sealed · cannot drop");
        }
        if cancel {
            press_key_up(&mut ui, KeyCode::Escape);
        }
        pointer_up_on(&mut ui, to);
        assert!(
            !ui.tree
                .pseudo_state(to)
                .intersects(PseudoState::INVALID | PseudoState::DRAG_OVER)
        );
        assert!(!ui.tree.pseudo_state(from).contains(PseudoState::DRAGGING));
        required_text(&ui, "Pack   /   Drag to move");
        let swapped = !reject && !cancel;
        assert_eq!(
            resolve_accessible_name(&ui, blade).unwrap(),
            if swapped { "Rune" } else { "Blade" }
        );
        assert_eq!(
            resolve_accessible_name(&ui, rune).unwrap(),
            if swapped { "Blade" } else { "Rune" }
        );
        assert_eq!(resolve_accessible_name(&ui, sealed).unwrap(), "Sealed");
    }
    assert_eq!(ui.pump(Duration::ZERO).unwrap().wake(), WakeDemand::Parked);
}

#[test]
fn g1_slot_owns_activation_over_custom_trigger_art() {
    let source = r#"@fret(1)
import "@fret_ui/game" as g
component Emblem() {
    frame(key: "emblem", w: 14dp, h: 14dp, hit: .opaque) as export part trigger: Skin<Paint>
}
export component Scene() {
    state uses: Int = 0
    col(w: 360dp) {
        g::ItemSlotRoot(key: "slot", label: "Tonic", rarity: .Legendary, quantity: 8 - uses) {
            on activate => set uses = uses + 1
            Emblem()
        }
        g::InventoryGridTransfer() {
            g::ItemSlotTransferTarget(id: 1u64, key: "cell", label: "Tonic", rarity: .Rare, quantity: 8 - uses)
        }
        text(f"Uses {uses}")
    }
}"#;
    let mut ui = SceneBuilder::new(source, [400, 300]).mount();
    let slot = keyed(&ui, "slot");
    let cell = keyed(&ui, "cell");
    let emblem = keyed(&ui, "emblem");
    assert_interactive_owner(
        &ui,
        slot,
        SemanticsRole::Button,
        Some("Tonic, Legendary, 8 items"),
        SemanticsActions::ACTIVATE | SemanticsActions::FOCUS,
        "slot",
    );
    assert_eq!(
        resolve_accessible_name(&ui, cell).unwrap(),
        "Tonic, Rare, 8 items"
    );
    for step in 1..=6 {
        match step {
            1 | 2 => {
                let id = if step == 1 { slot } else { emblem };
                pointer_down_on(&mut ui, id);
                pointer_up_on(&mut ui, id);
            }
            3 => press_key_up(&mut ui, KeyCode::Enter),
            4 => press_key_up(&mut ui, KeyCode::Space),
            5 => {
                ui.dispatch(InputEvent::Confirm {
                    device: ActiveInputDevice::Gamepad,
                    seat: SeatId::PRIMARY,
                });
            }
            _ => assert!(ui.run_semantic_action(SemanticActionRequest::new(
                &ui.tree,
                slot,
                SemanticsActions::ACTIVATE,
                None
            ))),
        }
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused_for_seat(SeatId::PRIMARY), Some(slot));
        required_text(&ui, &format!("Uses {step}"));
        assert_eq!(
            resolve_accessible_name(&ui, slot).unwrap(),
            format!("Tonic, Legendary, {} items", 8 - step)
        );
        assert_eq!(
            resolve_accessible_name(&ui, cell).unwrap(),
            format!("Tonic, Rare, {} items", 8 - step)
        );
    }
}

#[test]
fn g1_badge_names_and_cast_local_direction() {
    let source = r#"@fret(1)
import "@fret_ui/game" as g
extern readonly displayed: Number
export component Scene() {
    col(w: 800dp) {
        g::AuraStripBadge(effect: { id: 7u64, label: "Retained", remaining_seconds: 20.0 }, accessible_seconds: displayed) {
            g::AuraStripTimer(retained: true)
        }
        g::AuraStripRoot(effects: [
            {id: 1u64, label: "Ward"},
            {id: 2u64, label: "Fire", remaining_seconds: 12.0},
            {id: 3u64, label: "Ice", remaining_seconds: 1.7, expiring: true},
            {id: 4u64, label: "Ash", remaining_seconds: 0.0, expiring: true},
        ])
        col(direction: .rtl) { col(direction: .ltr) {
            g::CastBarRoot(spell: "Storm", status: .Interrupted)
        } }
        col(direction: .ltr) { col(direction: .rtl) {
            g::CastBarRoot(spell: "Nova", status: .Completed)
            g::CastBarRoot(spell: "Arc") { row(w: .fill) { g::CastBarLabel(remaining: "1.7 s") } }
        } }
    }
}"#;
    let mut store = DataStore::new();
    let path = store.path("displayed");
    assert!(store.set(path, 12.0.into()));
    let mut ui = SceneBuilder::new(source, [840, 520]).store(store).mount();
    let retained = ui
        .tree
        .node_ids()
        .find(|&id| {
            ui.tree.semantic_node(id).is_some_and(|s| {
                s.label.as_deref() == Some("Buff: Retained, 1 stack, 12.0 seconds remaining")
            })
        })
        .unwrap();
    assert!(ui.store.set(path, 11.9.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(
        resolve_accessible_name(&ui, retained).unwrap(),
        "Buff: Retained, 1 stack, 11.9 seconds remaining"
    );
    for name in [
        "Buff: Ward, 1 stack",
        "Buff: Fire, 1 stack, 12.0 seconds remaining",
        "Buff: Ice, 1 stack, 1.7 seconds remaining, Expiring",
        "Buff: Ash, 1 stack, 0.0 seconds remaining, Expired",
    ] {
        assert!(
            ui.tree
                .node_ids()
                .any(|id| ui.tree.semantic_node(id).is_some_and(|s| s.role
                    == SemanticsRole::ListItem
                    && s.label.as_deref() == Some(name))),
            "{name}"
        );
    }
    for (caption, dir) in [
        ("Interrupted", Direction::Ltr),
        ("Completed", Direction::Rtl),
        ("1.7 s", Direction::Ltr),
    ] {
        assert_eq!(
            ui.tree
                .resolved_layout_direction(required_text(&ui, caption)),
            dir,
            "{caption}"
        );
    }
}
