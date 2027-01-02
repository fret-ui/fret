use std::time::Duration;

use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, Modifiers, PointerButton, PseudoState,
    SeatId, UiAction, UiValue, input::PointerPhase, layout::Direction, semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_render::BorderStyle;
use fret_test::{
    Finder, FretTester,
    golden::{GoldenTolerance, RgbaImage},
};

use crate::{
    craft_harness::{key_down, only as find},
    dynamic_state_goldens::fixtures::{
        STATE_TOLERANCE, assert_gpu_and_cpu_parity, assert_pixel_color, mount_dynamic_scene,
        mount_dynamic_scene_with_store, mouse,
    },
};

#[test]
fn gpu_dynamic_game_hud_combat_and_confirmation() {
    let source = r#"@fret(1)

import { GameTokens } from "@fret_ui/game/tokens"

import { AuraStrip } from "@fret_ui/game"

import { CastBar } from "@fret_ui/game"

import { VitalBar } from "@fret_ui/game"

import { HoldAction } from "@fret_ui/hud_recipes"

import { Hotbar } from "@fret_ui/hud_recipes"

import { RadialWheel } from "@fret_ui/hud_recipes"

import { hud_high_contrast } from "@fret_ui/game/themes"

extern readonly hold_progress: Number

extern readonly hold_ready: Bool

action extract()

action use_slot(RowKey)

export component Scene() {
    col(w: 100%, h: 100%, pad: $GameTokens.space_lg, gap: $GameTokens.space_lg, bg: $GameTokens.curtain) {
        row(gap: $GameTokens.space_lg, align_y: .start) {
            col(w: $GameTokens.menu_width, gap: $GameTokens.space_md) {
                HoldAction(label: "Hold to extract", hold_duration: 300ms, progress: hold_progress, ready: hold_ready) {
                    on press => emit extract()
                }
                Hotbar(slots: [
                    { id: 2u64, label: "Dash", cooldown: 0.65, binding: "X" },
                    { id: 3u64, label: "Ward", insufficient_resource: true, binding: "Y" },
                    { id: 4u64, label: "Recall", disabled: true, binding: "B" },
                    { id: 5u64, label: "Tonic", binding: "A" },
                ], current: 5u64) {
                    on activate(id) => emit use_slot(id)
                }
                VitalBar(current: 0.2, shield: 0.45, segmented: true, readout: "20 / 100")
                AuraStrip(effects: [
                    { id: 6u64, label: "Haste", stacks: 3, remaining_seconds: 1.2, expiring: true },
                    { id: 7u64, label: "Guard", remaining_seconds: 0 },
                ])
            }
            RadialWheel(value: "ping", items: [
                { id: "ping", label: "Ping" },
                { id: "regroup", label: "Regroup" },
                { id: "resupply", label: "Resupply", disabled: true },
                { id: "mark", label: "Mark" },
            ])
        }
        row(gap: $GameTokens.space_md) {
            CastBar(spell: "Recall", status: .Interrupted, progress: 0.47, w: 1fr)
            CastBar(spell: "Blink", status: .Failed, progress: 0.3, w: 1fr)
            CastBar(spell: "Beacon", status: .Completed, progress: 0.93, w: 1fr)
        }
    }
}
"#;
    const SIZE: [u32; 2] = [690, 460];
    let mut store = DataStore::new();
    let progress_path = store.path("hold_progress");
    let ready_path = store.path("hold_ready");
    assert!(store.set(progress_path, 0.0.into()));
    assert!(store.set(ready_path, false.into()));
    let mut ui = mount_dynamic_scene_with_store(source, SIZE, 1.0, Direction::Ltr, store, |env| {
        env.high_contrast = true;
    });
    for label in [
        "Dash, Cooldown",
        "Ward, Insufficient resource",
        "Recall, Disabled",
    ] {
        let id = find(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(ui.tree.pseudo_state(id).contains(PseudoState::DISABLED));
        mouse(&mut ui, PointerPhase::Down(PointerButton::Primary), id);
        mouse(&mut ui, PointerPhase::Up(PointerButton::Primary), id);
        assert!(ui.take_output().actions().is_empty());
    }
    ui.click(
        &Finder::Label("Tonic").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    assert!(ui.take_output().actions().iter().any(|action| matches!(
        action,
        UiAction::Trigger {
            payload: Some(UiValue::U64(5)),
            ..
        }
    )));
    let disabled = find(&ui, Finder::Label("Resupply, Unavailable"));
    let enabled = find(&ui, Finder::Label("Regroup"));
    let disabled = ui.tree.style(disabled).unwrap();
    let enabled = ui.tree.style(enabled).unwrap();
    assert_eq!(disabled.opacity, 1.0);
    assert_ne!(disabled.background, enabled.background);
    assert_eq!(
        disabled.decoration.unwrap().border_style,
        BorderStyle::Dashed
    );

    let vital =
        || Finder::Label("Health, Critical").and(Finder::Role(SemanticsRole::ProgressIndicator));
    let health = find(&ui, vital());
    assert_eq!(
        ui.tree
            .semantic_node(health)
            .unwrap()
            .numeric
            .unwrap()
            .value(),
        20.0
    );
    let track_row = ui.tree.children(health)[1];
    let segments = ui.tree.children(track_row).to_vec();
    assert_eq!(segments.len(), 4);
    for (segment, ratio) in segments.into_iter().zip([1.0f32, 0.8, 0.0, 0.0]) {
        let style = ui.tree.style(segment).unwrap();
        assert_eq!(style.decoration.unwrap().border_style, BorderStyle::Dashed);
        let children = ui.tree.children(segment);
        if ratio > 0.0 {
            assert_eq!(
                children.len(),
                3,
                "segment with shield must include shield overlay"
            );
            let shield = children[2];
            let width = ui
                .tree
                .visual_bounds(shield)
                .map_or(0.0, |bounds| bounds.width);
            let full_width = ui.tree.local_bounds(shield).unwrap().width;
            assert!(full_width > 0.0 && (width / full_width - ratio).abs() < 0.02);
        } else {
            assert_eq!(
                children.len(),
                2,
                "segment with zero shield should omit shield overlay"
            );
        }
    }

    let cast_tracks = ["Recall, Interrupted", "Blink, Failed", "Beacon, Completed"].map(|label| {
        let cast = find(&ui, Finder::Label(label));
        let [_, track, _] = ui.tree.children(cast).try_into().unwrap();
        let [fill] = ui.tree.children(track).try_into().unwrap();
        (track, fill)
    });
    let cast_colors = cast_tracks.map(|(_, fill)| ui.tree.style(fill).unwrap().background);
    assert_ne!(cast_colors[0], cast_colors[1]);
    assert_ne!(cast_colors[1], cast_colors[2]);
    assert_ne!(cast_colors[0], cast_colors[2]);
    let (track, fill) = cast_tracks[2];
    assert!(
        (ui.tree.visual_bounds(fill).unwrap().width - ui.tree.visual_bounds(track).unwrap().width)
            .abs()
            < 0.01
    );

    let expiring = find(
        &ui,
        Finder::Label("Buff: Haste, 3 stacks, 1.2 seconds remaining, Expiring"),
    );
    let expired = find(
        &ui,
        Finder::Label("Buff: Guard, 1 stack, 0.0 seconds remaining, Expired"),
    );
    let expiring = ui.tree.style(expiring).unwrap();
    let expired = ui.tree.style(expired).unwrap();
    assert_ne!(expiring.border_color, expired.border_color);
    assert_eq!(
        expired.decoration.unwrap().border_style,
        BorderStyle::Dashed
    );

    let hold = find(
        &ui,
        Finder::Label("Hold to extract").and(Finder::Role(SemanticsRole::Button)),
    );
    let hold_host = ui.tree.parent(hold).unwrap();
    let hold_progress_track = ui.tree.children(hold_host)[1];
    let hold_progress_fill = ui.tree.children(hold_progress_track)[0];
    let progress_path = ui.store.path("hold_progress");
    let ready_path = ui.store.path("hold_ready");
    let sample_progress = |ui: &mut FretTester| {
        let fraction = ui
            .tree
            .state_attr(hold, "data-progress")
            .unwrap()
            .parse::<f64>()
            .unwrap();
        let is_ready = ui.tree.state_attr(hold, "data-state") == Some("ready");
        let _ = ui.store.set(progress_path, fraction.into());
        let _ = ui.store.set(ready_path, is_ready.into());
        ui.pump(Duration::ZERO).unwrap();
        fraction
    };
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, hold));
    key_down(&mut ui, KeyCode::Enter);
    for _ in 0..4 {
        ui.pump(Duration::from_millis(50)).unwrap();
    }
    let held = sample_progress(&mut ui);
    assert!((0.5..0.8).contains(&held));
    assert_eq!(ui.tree.state_attr(hold, "data-state"), Some("holding"));
    let fill_width = ui.tree.visual_bounds(hold_progress_fill).unwrap().width;
    assert!(fill_width > 0.0);
    ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
    });
    ui.pump(Duration::from_millis(50)).unwrap();
    let decayed = sample_progress(&mut ui);
    assert!(decayed > 0.0 && decayed < held);
    assert!(
        ui.tree.visual_bounds(hold_progress_fill).unwrap().width < fill_width,
        "progress bar fill should shrink as hold decays"
    );
    let tolerance = GoldenTolerance::new(4, 1800);
    let holding = assert_gpu_and_cpu_parity("dynamic_game_hud_holding", &mut ui, tolerance);
    assert_eq!(holding.size(), SIZE);

    let confirm = InputEvent::Confirm {
        seat: SeatId::PRIMARY,
        device: ActiveInputDevice::Gamepad,
    };
    ui.dispatch(confirm.clone());
    for _ in 0..6 {
        ui.pump(Duration::from_millis(50)).unwrap();
    }
    assert_eq!(sample_progress(&mut ui), 1.0);
    assert_eq!(ui.tree.state_attr(hold, "data-state"), Some("ready"));
    assert!(ui.take_output().actions().is_empty());
    assert!(
        ui.tree
            .semantic_node(hold)
            .unwrap()
            .label
            .unwrap()
            .starts_with("Confirm again")
    );
    let ready = assert_gpu_and_cpu_parity("dynamic_game_hud_ready", &mut ui, tolerance);
    assert_ne!(holding.bytes(), ready.bytes());
    ui.dispatch(confirm);
    let actions = ui.take_output().into_actions();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { action, .. }]
        if ui.store.action_interner().resolve(*action) == Some("extract"))
    );
}

#[test]
fn gpu_z3_hotbar_keeps_the_selected_border_while_hovered() {
    let source = r#"@fret(1)

import { GameTokens } from "@fret_ui/game/tokens"

import { Hotbar } from "@fret_ui/hud_recipes"
import { hud_high_contrast } from "@fret_ui/game/themes"

export component Scene() {
    col(w: 100%, h: 100%, bg: $GameTokens.curtain, pad: 20px, align_x: .start) THEME {
        Hotbar(current: 2u64, slots: [
            { id: 2u64, label: "Dash", binding: "X" },
            { id: 5u64, label: "Tonic", binding: "A" },
        ])
    }
}
"#;
    for (theme, suffix, high_contrast) in [
        ("", "default", false),
        ("@theme(apply: hud_high_contrast)", "hc", true),
    ] {
        let mut ui = mount_dynamic_scene(
            &source.replace("THEME", theme),
            [280, 124],
            1.0,
            Direction::Ltr,
            |_| {},
        );
        let dash = find(
            &ui,
            Finder::Label("Dash").and(Finder::Role(SemanticsRole::Button)),
        );
        let tonic = find(
            &ui,
            Finder::Label("Tonic").and(Finder::Role(SemanticsRole::Button)),
        );
        let border = |ui: &FretTester, node| ui.tree.style(node).unwrap().border_color;
        let gradient = |ui: &FretTester| {
            ui.tree
                .style(dash)
                .unwrap()
                .decoration
                .and_then(|decoration| decoration.border_gradient)
        };
        let selected_gradient = gradient(&ui);
        assert_eq!(selected_gradient.is_none(), high_contrast);
        let accent = border(&ui, dash);
        mouse(&mut ui, PointerPhase::Move([1.0, 0.0]), tonic);
        ui.pump(Duration::ZERO).unwrap();
        assert_ne!(border(&ui, tonic), accent);
        let resting = assert_gpu_and_cpu_parity(
            &format!("z3_hotbar_selected_{suffix}"),
            &mut ui,
            STATE_TOLERANCE,
        );
        mouse(&mut ui, PointerPhase::Move([-1.0, 0.0]), dash);
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            ui.tree
                .pseudo_state(dash)
                .contains(PseudoState::SELECTED | PseudoState::HOVERED)
        );
        assert_eq!(border(&ui, dash), accent);
        assert_eq!(gradient(&ui), selected_gradient);
        let hovered = assert_gpu_and_cpu_parity(
            &format!("z3_hotbar_selected_hovered_{suffix}"),
            &mut ui,
            STATE_TOLERANCE,
        );
        let bounds = ui.tree.visual_bounds(dash).unwrap();
        let points =
            [[0.25, 0.0], [0.75, 0.0], [0.25, 1.0], [0.75, 1.0]].map(|[horizontal, vertical]| {
                [
                    bounds.x + bounds.width * horizontal,
                    bounds.y + 0.5 + (bounds.height - 1.0) * vertical,
                ]
            });
        let sample = |image: &RgbaImage, [pixel_x, pixel_y]: [f32; 2]| {
            image.pixel(pixel_x as u32, pixel_y as u32).unwrap()
        };
        for point in points {
            assert_eq!(
                sample(&resting, point),
                sample(&hovered, point),
                "{suffix} selected border changed on hover"
            );
            if high_contrast {
                assert_pixel_color(&hovered, point, accent);
            }
        }
        if !high_contrast {
            let colors = points.map(|point| sample(&hovered, point));
            assert!(
                colors.iter().any(|start| colors.iter().any(|end| {
                    start
                        .iter()
                        .zip(end)
                        .any(|(start, end)| start.abs_diff(*end) >= 12)
                })),
                "gradient border painted flat: {colors:?}"
            );
        }
    }
}

#[test]
fn gpu_z3_vital_bars_fill_from_logical_start_in_rtl() {
    let source = r#"@fret(1)

import { GameTokens } from "@fret_ui/game/tokens"

import { VitalBar } from "@fret_ui/game"

export component Scene() {
    col(w: 100%, h: 100%, direction: .rtl, bg: $GameTokens.curtain, pad: 20px, gap: 14px) {
        VitalBar(label: "Health", current: 0.36, ghost: 0.64, shield: 0.28, readout: "36 / 100", w: 100%)
        VitalBar(label: "Ward", current: 0.36, ghost: 0.64, shield: 0.28, segmented: true, w: 100%)
    }
}
"#;
    let mut ui = mount_dynamic_scene(source, [440, 138], 1.0, Direction::Rtl, |_| {});
    let image = assert_gpu_and_cpu_parity("z3_vital_bar_rtl", &mut ui, STATE_TOLERANCE);
    let health = find(
        &ui,
        Finder::Label("Health").and(Finder::Role(SemanticsRole::ProgressIndicator)),
    );
    let ward = find(
        &ui,
        Finder::Label("Ward").and(Finder::Role(SemanticsRole::ProgressIndicator)),
    );
    let continuous_row = ui.tree.children(health)[1];
    let continuous = ui.tree.children(continuous_row)[0];
    let segmented = ui.tree.children(ward)[1];
    let segments = ui.tree.children(segmented);
    let visual = |node| ui.tree.visual_bounds(node).unwrap();
    assert!(visual(segments[0]).x > visual(segments[1]).x);
    for track in [continuous, segments[1]] {
        let bounds = ui.tree.content_bounds(track).unwrap();
        let fill = ui.tree.children(track)[1];
        let painted = visual(fill);
        assert!(
            (painted.x + painted.width - bounds.x - bounds.width).abs() <= 1.5,
            "painted={painted:?} bounds={bounds:?}"
        );
        let y = bounds.y + bounds.height * 0.7;
        assert_pixel_color(
            &image,
            [bounds.x + bounds.width * 0.8, y],
            ui.tree.style(fill).unwrap().background,
        );
        assert_ne!(
            image.pixel((bounds.x + bounds.width * 0.15) as u32, y as u32),
            image.pixel((bounds.x + bounds.width * 0.8) as u32, y as u32)
        );
    }
    let bounds = visual(continuous);
    let [ghost, _, shield] = ui.tree.children(continuous).try_into().unwrap();
    assert_pixel_color(
        &image,
        [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.7,
        ],
        ui.tree.style(ghost).unwrap().background,
    );
    let shield_bounds = visual(shield);
    assert!((shield_bounds.y - (bounds.y + 1.0)).abs() <= 1.0);
    assert_pixel_color(
        &image,
        [
            bounds.x + bounds.width * 0.85,
            shield_bounds.y + shield_bounds.height * 0.5,
        ],
        ui.tree.style(shield).unwrap().background,
    );
}

#[test]
fn gpu_dynamic_party_damage_and_timeline_track_states() {
    let source = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes"

import { TimelineEditor } from "@fret_ui/studio"

import { PartyFrame } from "@fret_ui/game"

extern readonly changed: Bool

export component Scene() {
    row(
        w: 744px,
        h: 270px,
        align_y: .start,
        pad: $StudioTokens.space.lg,
        gap: $StudioTokens.space.lg,
        bg: $StudioTokens.surface.base,
    ) {
        PartyFrame(members: [
            { id: 9u64, name: "Avery", role_label: "Scout", health: 0.42,
              ghost: changed == true ? 0.76 : null, leader: true, status: "Poisoned" },
            { id: 10u64, name: "Mina", role_label: "Medic", health: 0.68,
              ghost: 0.9, downed: changed == true },
        ])
        TimelineEditor(
            track_width: 140px,
            rows: [
            { id: "position", label: "Position", top: 0px, height: 28px, group: false,
              child: false, collapsed: false, muted: changed == true, locked: false, selected: false },
            { id: "rotation", label: "Rotation", top: 28px, height: 28px, group: false,
              child: false, collapsed: false, muted: false, locked: changed == true, selected: false },
            { id: "lighting", label: "Lighting", top: 56px, height: 28px, group: true,
              child: false, collapsed: changed == true, muted: false, locked: false, selected: false },
        ],
            w: 420px,
            h: 222px,
        )
    }
}
"#;
    let mut store = DataStore::new();
    let changed_path = store.path("changed");
    assert!(store.set(changed_path, false.into()));
    let mut ui =
        mount_dynamic_scene_with_store(source, [744, 270], 1.0, Direction::Ltr, store, |_| {});
    let scout = find(
        &ui,
        Finder::Role(SemanticsRole::ProgressIndicator).within(Finder::Label("Avery")),
    );
    let track = ui.tree.bounds(ui.tree.children(scout)[1]).unwrap();
    let trail = |image: &RgbaImage| {
        image.pixel(
            (track.x + track.width * 0.6) as u32,
            (track.y + track.height * 0.5) as u32,
        )
    };
    let before = assert_gpu_and_cpu_parity("dynamic_party_timeline_rest", &mut ui, STATE_TOLERANCE);
    let changed = ui.store.path("changed");
    assert!(ui.store.set(changed, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    for label in [
        "Downed",
        "Position, muted",
        "Rotation, locked",
        "Lighting, collapsed",
    ] {
        find(&ui, Finder::Label(label));
    }
    let medic = find(
        &ui,
        Finder::Role(SemanticsRole::ProgressIndicator).within(Finder::Label("Mina")),
    );
    assert_eq!(
        ui.tree
            .semantic_node(medic)
            .unwrap()
            .numeric
            .unwrap()
            .value(),
        0.0
    );
    find(&ui, Finder::Label("Muted"));
    find(&ui, Finder::Label("Locked"));
    let after =
        assert_gpu_and_cpu_parity("dynamic_party_timeline_changed", &mut ui, STATE_TOLERANCE);
    assert_ne!(trail(&before), trail(&after));
    let [red, green, blue, alpha] = trail(&after).unwrap();
    assert!(red > green && red > blue && alpha == 255);
}

#[test]
fn hud_hover_replaces_inventory_gradient_and_separates_high_contrast_borders() {
    use crate::craft_harness::{contrast_ratio, pixel_luminance};
    let source = r#"@fret(1)
import { InventorySlotCard, HudButton, hud_high_contrast } from "@fret_ui/game"
export component Scene() {
    row(size: .fill, pad: 14dp, gap: 12dp, bg: #101010) {
        InventorySlotCard(w: 120dp, label: "Gem")
        HudButton(w: 120dp, label: "Use") @theme(apply: hud_high_contrast)
    }
}"#;
    let mut ui = mount_dynamic_scene(source, [300, 168], 1., Direction::Ltr, |_| {});
    let button = |label| {
        find(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        )
    };
    let gem = button("Gem");
    let use_item = button("Use");
    let gradient = |ui: &FretTester| {
        ui.tree
            .style(gem)
            .unwrap()
            .decoration
            .and_then(|decoration| decoration.border_gradient)
    };
    assert!(
        gradient(&ui).is_none(),
        "InventorySlotCard keeps rarity inside rarity-strip so outer border stays hover-responsive"
    );
    let resting = assert_gpu_and_cpu_parity("inventory-rest", &mut ui, STATE_TOLERANCE);
    for (id, name) in [(gem, "inventory-hover"), (use_item, "button-hc-hover")] {
        mouse(&mut ui, PointerPhase::Move([1., 0.]), id);
        ui.pump(Duration::from_millis(100)).unwrap();
        let hovered = assert_gpu_and_cpu_parity(name, &mut ui, STATE_TOLERANCE);
        let rect = ui.tree.paint_bounds(id).unwrap();
        let pixel = |image: &RgbaImage| {
            pixel_luminance(
                image
                    .pixel((rect.x + rect.width * 0.5) as u32, rect.y as u32)
                    .unwrap(),
            )
        };
        if id == gem {
            assert!(gradient(&ui).is_none());
            assert!(pixel(&hovered) > pixel(&resting));
        } else {
            assert!(gradient(&ui).is_none());
            assert!(contrast_ratio(pixel(&hovered), pixel(&resting)) >= 3.);
            assert!(
                contrast_ratio(
                    pixel(&hovered),
                    pixel_luminance(hovered.pixel(0, 0).unwrap())
                ) >= 3.
            );
        }
    }
}

#[test]
fn hud_track_shield_trail_and_occluded_caption_contrast_on_white() {
    use crate::craft_harness::{contrast_ratio, pixel_luminance, required_text};
    let source = r#"@fret(1)
import { HudProgress, VitalBar, WorldMarkerPin, GameTokens, hud_high_contrast } from "@fret_ui/game"
import { ResourceBar } from "@fret_ui/hud_recipes"
export component Scene() {
    col(size: .fill, pad: 16dp, bg: #FFFFFF, gap: 12dp) THEME {
        col(w: 280dp, pad: 8dp, bg: $GameTokens.panel) {
            HudProgress(label: "Zero", progress: 0.0, ink: $GameTokens.accent)
        }
        col(w: 280dp, pad: 8dp, bg: #101114) {
            HudProgress(label: "Interior", progress: 0.0, ink: $GameTokens.accent)
        }
        HudProgress(label: "Snow", progress: 0.0, ink: $GameTokens.accent, w: 280dp)
        VitalBar(label: "Vital", current: 0.36, ghost: 0.7, shield: 0.22, w: 280dp)
        ResourceBar(label: "Bar", current: 0.36, ghost: 0.7, shield: 0.22, w: 280dp)
        WorldMarkerPin(label: "Tower", occluded: true, distance: "42 m", w: 160dp)
    }
}"#;
    for theme in ["", "@theme(apply: hud_high_contrast)"] {
        for dir in [Direction::Ltr, Direction::Rtl] {
            let mut ui =
                mount_dynamic_scene(&source.replace("THEME", theme), [340, 260], 1., dir, |_| {});
            let image = assert_gpu_and_cpu_parity(
                &format!(
                    "hud-boundaries-{}-{dir:?}",
                    if theme.is_empty() { "standard" } else { "hc" }
                ),
                &mut ui,
                STATE_TOLERANCE,
            );
            let lum = |x: f32, y: f32| pixel_luminance(image.pixel(x as u32, y as u32).unwrap());
            let bar = |name| {
                find(
                    &ui,
                    Finder::Label(name).and(Finder::Role(SemanticsRole::ProgressIndicator)),
                )
            };
            let snow = ui.tree.paint_bounds(bar("Snow")).unwrap();
            let outer = lum(snow.x + 20., snow.y - 2.);
            assert!(contrast_ratio(outer, lum(snow.x + 20., snow.y - 4.)) >= 3.0);
            assert!(contrast_ratio(outer, lum(snow.x + 20., snow.y - 1.)) >= 3.0);
            for name in ["Zero", "Interior"] {
                let rect = ui.tree.paint_bounds(bar(name)).unwrap();
                let edge = lum(rect.x + 20., rect.y - 1.);
                for y in [rect.y - 4., rect.y + 1.] {
                    let background = lum(rect.x + 20., y);
                    assert!(
                        contrast_ratio(edge, background) >= 3.0,
                        "{name} {theme} {dir:?}: {edge} vs {background}"
                    );
                }
            }
            for track in [
                ui.tree.children(ui.tree.children(bar("Vital"))[1])[0],
                bar("Bar"),
            ] {
                let fill = ui.tree.children(track)[1];
                let r = ui.tree.paint_bounds(fill).unwrap();
                let sample = |x: f32, y: f32| {
                    lum(
                        if dir == Direction::Ltr {
                            r.x + x
                        } else {
                            r.x + r.width - x
                        },
                        r.y.round() + y,
                    )
                };
                let current = sample(12., 6.);
                let shield = sample(12., 1.);
                let line = sample(12., 3.);
                let edge = sample(r.width - 1.5, 6.);
                let ghost = sample(r.width + 10., 6.);
                for (a, b) in [
                    (current, line),
                    (shield, line),
                    (ghost, edge),
                    (current, edge),
                ] {
                    assert!(contrast_ratio(a, b) >= 3., "{dir:?} {r:?} {a} {b}");
                }
            }
            for text in ["Tower", "42 m"] {
                let id = required_text(&ui, text);
                let pin = ui.tree.parent(id).unwrap();
                let style = ui.tree.style(pin).unwrap();
                assert_eq!(style.opacity, 1.);
                assert_eq!(style.decoration.unwrap().border_style, BorderStyle::Dashed);
                let panel = ui.tree.paint_bounds(pin).unwrap();
                let rect = ui.tree.paint_bounds(id).unwrap();
                let bg = lum(panel.x + 8., rect.y + 5.);
                let mut brightest = 0f32;
                for x in rect.x.ceil() as u32..(rect.x + rect.width) as u32 {
                    for y in rect.y.ceil() as u32..(rect.y + rect.height) as u32 {
                        brightest = brightest.max(lum(x as f32, y as f32));
                    }
                }
                assert!(
                    contrast_ratio(brightest, bg) >= 4.5,
                    "{text} {bg} {brightest}"
                );
            }
        }
    }
}
