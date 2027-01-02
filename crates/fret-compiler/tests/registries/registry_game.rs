use std::{collections::BTreeMap, fs, path::Path};

use fret_compiler::{
    CompileOptions, DOMAIN_PKGID, MANIFEST_FILENAME, MemoryPackageFs, PackageFs, blake3_64,
    blake3_128, blake3_128_domain, format_source,
};
use fret_loader::{
    BundleRole, FRETPAK_ENTRY_LEN, FRETPAK_HEADER_LEN, MountProfile, SafeBytes, SectionEntry,
    SectionKind, align16, verify_flat_expr_dag_directory, verify_fretb_envelope,
    verify_fretpak_envelope, verify_host_bus_bindings,
};

use crate::registry_support::{compile_clean, repo_root, take_record};

const GAME: &str = "registries/fret-ui-game";
const HUD: &str = "registries/recipes/hud";

const PAINT: u16 = fret_loader::CAP_PAINT;
const TYPOGRAPHY: u16 = fret_loader::CAP_TYPOGRAPHY;
const MOTION: u16 = fret_loader::CAP_MOTION;

const GAME_MODULES: [&str; 63] = [
    "src/components/aura_strip.fret",
    "src/components/boss_health_bar.fret",
    "src/components/cast_bar.fret",
    "src/components/combat_vitals.fret",
    "src/components/compass_bar.fret",
    "src/components/compound/aura_strip.fret",
    "src/components/compound/boss_health_bar.fret",
    "src/components/compound/cast_bar.fret",
    "src/components/compound/combat_and_inventory.fret",
    "src/components/compound/combat_vitals.fret",
    "src/components/compound/compass_bar.fret",
    "src/components/compound/death_recap.fret",
    "src/components/compound/dialogue_box.fret",
    "src/components/compound/inventory_grid.fret",
    "src/components/compound/item_compare_overlay.fret",
    "src/components/compound/item_slot.fret",
    "src/components/compound/kill_feed.fret",
    "src/components/compound/loot_banner.fret",
    "src/components/compound/match_overlays.fret",
    "src/components/compound/objective_banner.fret",
    "src/components/compound/party_frame.fret",
    "src/components/compound/pause_menu_shell.fret",
    "src/components/compound/prompt_legend.fret",
    "src/components/compound/quest_tracker.fret",
    "src/components/compound/radial_wheel.fret",
    "src/components/compound/scoreboard.fret",
    "src/components/compound/skill_bar.fret",
    "src/components/compound/stat_diff_card.fret",
    "src/components/compound/turn_timeline.fret",
    "src/components/compound/world_marker_pin.fret",
    "src/components/death_recap.fret",
    "src/components/dialogue_box.fret",
    "src/components/glossary_card.fret",
    "src/components/hud_safe_frame.fret",
    "src/components/inventory_grid.fret",
    "src/components/item_compare_overlay.fret",
    "src/components/kill_feed.fret",
    "src/components/loot_banner.fret",
    "src/components/objective_banner.fret",
    "src/components/party_frame.fret",
    "src/components/pause_menu_shell.fret",
    "src/components/perf_overlay.fret",
    "src/components/primitives.fret",
    "src/components/prompt_legend.fret",
    "src/components/quest_tracker.fret",
    "src/components/radial_wheel.fret",
    "src/components/scoreboard.fret",
    "src/components/skill_bar.fret",
    "src/components/slot_activation.fret",
    "src/components/stat_diff_card.fret",
    "src/components/subtitle_overlay.fret",
    "src/components/toast_queue.fret",
    "src/components/transition_curtain.fret",
    "src/components/turn_timeline.fret",
    "src/components/vertical_nameplate.fret",
    "src/components/world_marker_pin.fret",
    "src/index.fret",
    "src/themes.fret",
    "src/themes/desktop.fret",
    "src/themes/handheld.fret",
    "src/themes/high_contrast.fret",
    "src/themes/tv.fret",
    "src/tokens.fret",
];

const HUD_MODULES: [&str; 22] = [
    "src/chat_overlay.fret",
    "src/combat_feed.fret",
    "src/compass_bar.fret",
    "src/cross_hotbar.fret",
    "src/cue_profiles.fret",
    "src/damage_numbers.fret",
    "src/dialog_box.fret",
    "src/hold_action.fret",
    "src/hotbar.fret",
    "src/index.fret",
    "src/inventory_transfer.fret",
    "src/keybind_capture.fret",
    "src/minimap_frame.fret",
    "src/nameplate_pool.fret",
    "src/quest_tracker.fret",
    "src/radial_wheel.fret",
    "src/resource_bar.fret",
    "src/seat_modal_host.fret",
    "src/threat_ring.fret",
    "src/touch_controls.fret",
    "src/typewriter_dialog.fret",
    "src/world_markers.fret",
];

const REGISTRIES: [(&str, &[&str]); 2] = [(GAME, &GAME_MODULES), (HUD, &HUD_MODULES)];

const APP_MANIFEST: &str = r#"
[package]
name = "registry_game_app"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/game" = { path = "../registries/fret-ui-game" }
"@fret_ui/hud_recipes" = { path = "../registries/recipes/hud" }

[exports]
"." = "src/main.fret"
"#;

const APP_SOURCE: &str = r#"@fret(1)
import "@fret_ui/game" as game
import "@fret_ui/hud_recipes" as hud
export { InventoryTransfer } from "@fret_ui/hud_recipes"

export component GameHud(viewport: game::HudViewport = .Desktop, contrast: Bool = false, paused: Bool = false) {
    state draft: String = "Ready"
    let viewport_theme = viewport == game::HudViewport::Tv ? game::tv : viewport == game::HudViewport::Handheld ? game::handheld : game::desktop
    stack(w: .fill, h: .fill, bg: $game::GameTokens.band)
        @theme(apply: [viewport_theme, contrast ? game::hud_high_contrast : game::GameTokens, contrast ? hud::accessible : hud::HudCueTokens]) {
        game::HudSafeFrame(band: .Title, viewport: viewport, high_contrast: contrast) {
            fill content {
                scroll_view(axis: .y, w: .fill, h: .fill, pad: $game::GameTokens.space_md) {
                    col(h: .fit, gap: $game::GameTokens.space_sm) {
                        game::VitalBar(kind: .Health, current: 0.76, ghost: 0.9, shield: 0.12, readout: "76 / 100") as export part vitals = root: Skin<Paint, Typography, Motion>
                        game::VitalBar(kind: .Mana, current: 0.49, readout: "49 / 100", segmented: true)
                        game::BossHealthBar(title: "Aurelia", epithet: "Ash Sovereign", current: 0.62, ghost: 0.79, stack_count: 3, phase_notches: [{ id: 1u64, position: 0.33 }, { id: 2u64, position: 0.66 }], stagger: 0.74, combo_damage: 1480)
                        game::SkillBar(slots: [{ id: 1u64, label: "Solar Lance", binding: "1", gamepad_binding: "X", charges: 2, max_charges: 3, recharge: 0.55 }, { id: 2u64, label: "Ward", binding: "2", gamepad_binding: "Y", cooldown: 0.25, cooldown_text: "1.5s" }], current: 1u64)
                        game::QuestTracker(quests: [{ id: 1u64, label: "Secure relay", tracked: true, objectives: [{ id: 2u64, label: "scan the relay", prompt_fallback: "E", hold_prompt: true, count_text: "3 / 5", progress: 0.6 }] }], show_track: true)
                        game::CompassBar(heading: "032° NE", bearing: 32deg, marks: [{ id: 1u64, glyph: "Relay", angle: 18deg, distance: "145m", elevation: .Above }])
                        game::RadialWheel(items: [{ id: "ward", label: "Aegis Ward", subtitle: "Shield ally" }, { id: "ping", label: "Ping" }], default_value: "ward", show_cancel: true)
                        game::DialogueBox(speaker: "Vega", speaker_title: "Vanguard", portrait_glyph: "VG", line: "Breach the relay before the storm closes.", choices: [{ id: 1u64, label: "Move out" }, { id: 2u64, label: "Hold position" }], prompt_fallback: "E")
                        game::KillFeed(entries: [{ id: 1u64, actor: "Vega", target: "Sentry", weapon: "Lance", modifier: .Headshot, local_involved: true }])
                        game::LootBanner(title: "Sunbreaker Lance", rarity: .Legendary, subtitle: "Solar Pulse Rifle", power: 1840, level: 50)
                        game::ItemCompareOverlay(equipped: { title: "Iron Carbine", category: "Pulse Rifle", rarity: .Rare, power: 1795 }, candidate: { title: "Sunbreaker Lance", category: "Pulse Rifle", rarity: .Legendary, power: 1840 }, stats: [{ id: 1u64, label: "Impact", equipped: 42.0, candidate: 56.0 }])
                        game::ObjectiveBanner(title: "Defend the relay", progress: 0.4, urgency: .Urgent, shown: !paused) as export part objective = root: Skin<Paint, Typography, Motion>
                        game::ActionPromptChip(glyph: "A", action_label: "Deploy", tone: .Primary)
                        game::CastBar(spell: "Channel", progress: 0.35, remaining_seconds: 1.2, channel_ticks: [{ id: 1u64, fraction: 0.5 }])
                        game::AuraStrip(effects: [{ id: 1u64, label: "Barrier", stacks: 2, remaining_seconds: 4.8 }])
                        game::DeathRecap(killer: "Sentry", lethal_source: "Pulse", damage: [{ id: 1u64, label: "Pulse", share: 0.7 }], respawn_countdown: "04")
                        game::InventorySlotCard(label: "Medkit", quantity: 3, rarity: .Rare, show_rarity: true, selected: true, details: "Restores health", cooldown: 0.3)
                        game::InventoryGrid(slots: [{ id: 1u64, label: "Medkit", quantity: 3, rarity: .Rare }])
                        game::PartyFrame(members: [{ id: 1u64, name: "Vega", role_label: "Support", health: 0.64, leader: true }])
                        game::PerfOverlay(fps: 120.0, frame_time: 8.3ms, draw_calls: 42, memory_mib: 64.0)
                        game::PromptLegend(prompts: [{ id: 1u64, action_label: "Map", keyboard: "M", gamepad: "View" }], device: .Gamepad)
                        game::Scoreboard(teams: [{ id: 1u64, label: "Relay team", faction: .Friendly, affiliation: "Allies", players: [{ id: 10u64, rank: 1, callsign: "Vega", kills: 3, deaths: 1, assists: 7, ping_ms: 18 }] }], local_player: 10u64)
                        game::StatDiffCard(stats: [{ id: 1u64, label: "Shield", equipped: 40.0, candidate: 52.0 }])
                        game::SubtitleOverlay(speaker: "Vega", caption: "The relay is on the ridge.")
                        game::ToastQueue(notifications: [{ id: 1u64, kind: .Achievement, title: "Relay online", detail: "Sector secured" }])
                        game::TurnTimeline(units: [{ id: 1u64, label: "Vega", faction: .Friendly }], active: 1u64)
                        game::WorldMarkerPin(label: "Relay", distance: "42 m", faction: .Friendly, offscreen: true)
                        game::HudLabel(label: "Signal", heading: true)
                        game::HudProgress(label: "Charge", progress: 0.56, ink: $game::GameTokens.accent)
                        frame(w: 140dp, h: 6dp) { game::HudFill(fraction: 0.5, ink: $game::GameTokens.accent) }
                        hud::ResourceBar(label: "Mana", kind: .Mana, readout: "49 / 100", current: 0.49, ghost: 0.6, preview: 0.75)
                        hud::CombatFeed(events: [{ id: 1u64, text: "+42 shield", kind: .Heal }])
                        hud::CompassBar(heading: "045° NE", bearing: 45deg, marks: [{ id: 1u64, glyph: "◆", angle: 72deg }])
                        hud::MinimapFrame(coordinates: "42, 18", north_bearing: 45deg, render_id: 7)
                        hud::MinimapFrame(label: "Tactical map") { fill map { frame(size: .fill, bg: $game::GameTokens.track) } }
                        stack(w: .fill, h: 160dp) {
                            hud::ThreatRing(show_guide: true, threats: [{ id: 1u64, angle: 35deg, severity: 0.8 }])
                            hud::WorldMarkerPool(markers: [{ id: 1u64, label: "Relay", x: 140.0, y: 34.0, distance: "42 m", faction: .Friendly }])
                            hud::DamageNumberPool(values: [{ id: 1u64, value: "128!", x: 90.0, y: 18.0, kind: .Critical }])
                            hud::NameplatePool(plates: [{ id: 1u64, name: "Sentry", x: 130.0, y: 60.0, health: 0.6, hostile: true, elite: true }])
                        }
                        hud::Hotbar(slots: [{ id: 1u64, label: "Pulse", binding: "1", cooldown: 0.2, cooldown_text: "0.8 s" }], current: 1u64, cue: .Click) {
                            fill content(item: item) { text(item.label, truncate: true, selectable: false) }
                        }
                        hud::CrossHotbar(left: { north: { id: 1u64, label: "Pulse" } }, active: .Left)
                        hud::ChatOverlay(messages: [{ id: 1u64, author: "Vega", body: "Relay clear" }], draft <=> draft, open: true)
                        hud::QuestTracker(quests: [{ id: 1u64, label: "Secure relay", tracked: true, objectives: [{ id: 2u64, label: "Restore uplink", progress: 0.6 }] }], show_track: true)
                        hud::DialogBox(speaker: "Vega", line: "Continue to the ridge?", choices: [{ id: 1u64, label: "Scout ahead" }], show_cancel: true)
                        hud::TypewriterDialog(speaker: "Vega", line: "I will keep the relay online.")
                        hud::RadialWheel(items: [{ id: "ping", label: "Ping" }, { id: "hold", label: "Hold" }], value: "ping", show_cancel: true, cue: .Radial)
                        hud::HoldAction(label: "Deploy beacon", hold_duration: 750ms, progress: 0.4)
                        hud::KeybindCapture(action_label: "Map", binding: "Key(M)", capturing: true)
                        hud::InventoryTransfer(slots: [{ id: 1u64, label: "Medkit" }, { id: 2u64, label: "Empty" }])
                        hud::TouchControls(actions: [{ id: 1u64, label: "Jump" }], stick_x: 0.4, stick_held: true)
                        stack(w: .fill, h: 240dp) {
                            hud::SeatModalHost(open: paused) @input_seat(.player_two) {
                                fill content { text("Player 2", selectable: false) }
                                fill modal { game::HudButton(label: "Resume player 2") }
                            }
                        }
                    }
                }
            }
        }
        game::PauseMenuShell(open: paused, status: "Relay secured", controller_hint: "A Select", keyboard_hint: "Enter Select") {
            fill actions { game::HudButton(label: "Resume") }
        }
        game::TransitionCurtain(covered: paused, tip: "Keep close to the relay", loading_text: "Loading sector")
    }
}
"#;

const MOD_MANIFEST: &str = r#"
[package]
name = "relay_workshop_skin"
version = "1.0.0"
role = "mod"
entry = "src/skin.fret"

[mod]
target = "registry_game_app"
target_version = ">=1.0, <2.0"
"#;

const MOD_SOURCE: &str = r##"@fret(1)
@mod override GameHud {
    part vitals {
        bg: #172332
        color: #c6ebff
    }
    part objective {
        opacity: 0.95
        @transition(prop: .opacity, duration: 80ms, curve: .ease_out)
    }
}
@mod override InventoryTransfer {
    part slot {
        bg: #203040
        when .focus_visible { outline: { width: 2dp, color: #8edbff, offset: 2dp } }
    }
}
"##;

fn fret_modules(root: &Path, dir: &Path, paths: &mut Vec<String>) {
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", dir.display()));
    for entry in entries {
        let entry = entry.expect("registry directory entry");
        let path = entry.path();
        if entry.file_type().expect("registry file type").is_dir() {
            fret_modules(root, &path, paths);
        } else if path.extension().is_some_and(|ext| ext == "fret") {
            paths.push(
                path.strip_prefix(root)
                    .expect("relative registry path")
                    .to_str()
                    .expect("UTF-8 registry path")
                    .replace('\\', "/"),
            );
        }
    }
}

fn insert_file(package_fs: &mut MemoryPackageFs, path: String) {
    let bytes = fs::read(repo_root().join(&path))
        .unwrap_or_else(|error| panic!("failed to read {path}: {error}"));
    package_fs.insert_bytes(path, bytes);
}

fn registry_fs() -> MemoryPackageFs {
    let mut package_fs = MemoryPackageFs::new();
    for (package, modules) in REGISTRIES {
        insert_file(&mut package_fs, format!("{package}/{MANIFEST_FILENAME}"));
        for locale in ["en", "fr", "de"] {
            insert_file(&mut package_fs, format!("{package}/locales/{locale}.ftl"));
        }
        for path in modules {
            insert_file(&mut package_fs, format!("{package}/{path}"));
        }
    }
    package_fs
}

fn linked_app_fs() -> MemoryPackageFs {
    let mut package_fs = registry_fs();
    package_fs.insert_text("hud_app/fret.toml", APP_MANIFEST);
    package_fs.insert_text("hud_app/src/main.fret", APP_SOURCE);
    package_fs
}

#[test]
fn game_and_hud_module_inventories_are_canonical() {
    let package_fs = registry_fs();
    for (package, modules) in REGISTRIES {
        let root = repo_root().join(package);
        let mut paths = Vec::new();
        fret_modules(&root, &root, &mut paths);
        assert!(
            paths.iter().all(|path| path.starts_with("src/")),
            "legacy modules outside {package}/src: {paths:?}"
        );
        paths.sort_unstable();
        assert_eq!(paths, modules, "{package} module inventory");

        let manifest = package_fs
            .read_utf8(&format!("{package}/{MANIFEST_FILENAME}"))
            .expect("registry manifest");
        let manifest: toml::Table = manifest.parse().expect("registry manifest TOML");
        let mut expected_exports = BTreeMap::from([(".", "src/index.fret")]);
        if package == GAME {
            expected_exports.extend([
                ("./themes", "src/themes.fret"),
                ("./tokens", "src/tokens.fret"),
            ]);
        }

        for &path in modules {
            let full = format!("{package}/{path}");
            let source = package_fs.read_utf8(&full).expect("registry module");
            assert_eq!(
                source.lines().next(),
                Some("@fret(1)"),
                "{full} version header"
            );
            let source = source.replace("\r\n", "\n");
            let formatted = format_source(&source)
                .unwrap_or_else(|error| panic!("failed to format {full}: {error:?}"));
            assert_eq!(formatted, source, "{full} canonical formatting");
        }
        let exports: BTreeMap<_, _> = manifest["exports"]
            .as_table()
            .expect("registry exports table")
            .iter()
            .map(|(name, path)| (name.as_str(), path.as_str().expect("module path")))
            .collect();
        assert_eq!(exports, expected_exports, "{package} manifest exports");
    }
}

#[test]
fn game_and_hud_libraries_compile_cleanly() {
    let package_fs = registry_fs();
    for (package, _) in REGISTRIES {
        let output = compile_clean(&package_fs, package);
        assert!(output.fretb.is_none(), "{package} must be a library");
    }
}

#[test]
fn game_compound_parts_and_facade_payloads_keep_their_public_contracts() {
    use fret_compiler::LibrarySymbol;

    let snapshot = compile_clean(&registry_fs(), GAME)
        .library_api_snapshot
        .unwrap();
    let component = |name: &str| {
        let LibrarySymbol::Component {
            parts,
            slots,
            forwarded_root_tag,
            ..
        } = &snapshot.exports["."][name]
        else {
            panic!("{name} is not a component");
        };
        (parts, slots, forwarded_root_tag.as_deref())
    };
    for (name, tag) in [
        ("AuraStripRoot", "row"),
        ("AuraStrip", "flow"),
        ("CastBarRoot", "col"),
        ("CastBar", "flow"),
        ("PartyFrameBadges", "row"),
        ("ItemSlotRoot", "col"),
        ("InventorySlotCard", "col"),
    ] {
        assert_eq!(component(name).2, Some(tag), "{name}");
    }
    assert!(!component("ItemSlotRoot").1.contains_key("card_face"));
    let LibrarySymbol::Nominal { id: rarity } = &snapshot.exports["."]["InventoryRarity"] else {
        panic!("InventoryRarity must be a named type");
    };
    let LibrarySymbol::Nominal { id: activation } = &snapshot.exports["."]["SlotActivation"] else {
        panic!("SlotActivation must be a named type");
    };
    for slot in ["face", "overlay"] {
        let [item, state, selected] = component("InventorySlotCard").1[slot].fields() else {
            panic!("unexpected fields in {slot}");
        };
        assert_eq!(item.name(), "item");
        assert_eq!(state.name(), "activation");
        assert_eq!(state.ty(), activation);
        assert_eq!(selected.name(), "selected");
        assert_eq!(selected.ty(), "Bool");
        let Some(fret_compiler::PublicType::Record(fields)) = snapshot.type_graph.get(item.ty())
        else {
            panic!("expected a structural item in {slot}");
        };
        assert_eq!(
            fields
                .iter()
                .map(|(name, ty)| (name.as_str(), ty.as_str()))
                .collect::<Vec<_>>(),
            [
                ("disabled", "Bool"),
                ("id", "u64"),
                ("label", "String"),
                ("quantity", "Int"),
                ("rarity", rarity.as_str()),
            ],
            "{slot}"
        );
    }
    for (name, part, expected) in [
        ("AuraStripBadge", "game_aura_strip_badge", PAINT | MOTION),
        ("AuraStripRoot", "game_aura_strip_root", PAINT),
        ("CastBarRoot", "game_cast_bar_root", PAINT),
        ("CombatVitalsResource", "game_combat_vitals_resource", PAINT),
        (
            "DeathRecapRespawn",
            "game_death_recap_respawn",
            PAINT | TYPOGRAPHY,
        ),
        ("DeathRecapRoot", "game_death_recap_root", PAINT),
        ("ItemSlotRoot", "game_item_slot_root", PAINT),
        (
            "ObjectiveBannerRoot",
            "game_objective_banner_root",
            PAINT | MOTION,
        ),
        ("PartyFrameMember", "game_party_frame_member", PAINT),
        ("PartyFrameRoot", "game_party_frame_root", PAINT),
        ("PauseMenuShellPanel", "game_pause_menu_shell_panel", PAINT),
        ("ScoreboardRoot", "game_scoreboard_root", PAINT),
        ("StatDiffCardRoot", "game_stat_diff_card_root", PAINT),
        ("TurnTimelineRoot", "game_turn_timeline_root", PAINT),
        (
            "TurnTimelineUnit",
            "game_turn_timeline_unit",
            PAINT | MOTION,
        ),
        (
            "WorldMarkerPinRoot",
            "game_world_marker_pin_root",
            PAINT | MOTION,
        ),
    ] {
        assert_eq!(component(name).0[part], expected, "{name}.{part}");
    }
}

#[test]
fn linked_game_hud_app_emits_a_host_bound_bundle() {
    let output = compile_clean(&linked_app_fs(), "hud_app");
    let snapshot = output.abi_snapshot.expect("Game HUD App ABI snapshot");
    let bytes = output.fretb.expect("linked Game HUD App bundle");
    assert_ne!(snapshot.host_schema_hash, [0; 16]);
    let (header, sections) = verify_fretb_envelope(
        &bytes,
        Some(snapshot.host_schema_hash),
        &CompileOptions::default().mount_profile,
        blake3_128_domain,
        |_, _| false,
    )
    .expect("verified Game HUD App envelope");
    assert_eq!(header.role, BundleRole::App);
    assert_eq!(header.binding_hash, snapshot.host_schema_hash);
    assert_eq!(header.presentation_hash, snapshot.presentation_hash);
    for (component, part, caps) in [
        ("GameHud", "vitals", PAINT | TYPOGRAPHY | MOTION),
        ("GameHud", "objective", PAINT | TYPOGRAPHY | MOTION),
        ("InventoryTransfer", "root", PAINT),
        ("InventoryTransfer", "slot", PAINT | TYPOGRAPHY | MOTION),
    ] {
        assert_eq!(
            snapshot.export_parts.get(&(component.into(), part.into())),
            Some(&caps),
            "App ABI capabilities for {component}.{part}"
        );
    }

    let bus_bytes = bundle_section(&bytes, &sections, SectionKind::HostBusBindings).1;
    let bus = verify_host_bus_bindings(bus_bytes).expect("Game HUD host bus");
    let wraps: Vec<_> = (0..bus.header.control_wrap_count as usize)
        .map(|index| bus.control_wrap(index).expect("controller wrap record"))
        .collect();
    for controller in [
        "headless::InputCapture",
        "headless::RadialMenu",
        "headless::SlotTransfer",
        "headless::GameResourceBar",
        "headless::GameCompassTape",
        "headless::GameThreatRing",
        "headless::GameDamageNumbers",
        "headless::GameCombatFeed",
        "headless::GameWorldMarkers",
    ] {
        let hash = blake3_64(controller.as_bytes());
        assert!(
            wraps.iter().any(|wrap| wrap.controller_tag_hash() == hash),
            "missing control wrap for {controller}"
        );
    }
}

#[track_caller]
fn bundle_section<'a>(
    bytes: &'a [u8],
    sections: &[Option<SectionEntry>],
    kind: SectionKind,
) -> (SectionEntry, &'a [u8]) {
    let section = *sections
        .iter()
        .flatten()
        .find(|section| section.kind == kind)
        .unwrap_or_else(|| panic!("missing {kind:?} section"));
    (section, section.slice(bytes).expect("section bytes"))
}

#[track_caller]
#[test]
fn workshop_skin_overrides_linked_game_hud_parts() {
    let mut package_fs = linked_app_fs();
    compile_clean(&package_fs, "hud_app");
    package_fs.insert_text(
        "fret.toml",
        "[workspace]\nmembers = ['hud_app', 'workshop']\n",
    );
    package_fs.insert_text("workshop/fret.toml", MOD_MANIFEST);
    package_fs.insert_text("workshop/src/skin.fret", MOD_SOURCE);
    let output = compile_clean(&package_fs, "workshop");
    let bytes = output.fretb.expect("Workshop Mod bundle");
    let profile = MountProfile::default();
    let target_hash = blake3_128_domain(DOMAIN_PKGID, b"registry_game_app", &[]);
    let (header, sections) = verify_fretb_envelope(
        &bytes,
        Some(target_hash),
        &profile,
        blake3_128_domain,
        |_, _| false,
    )
    .expect("verified Workshop Mod envelope");
    assert_eq!(header.role, BundleRole::Mod);
    assert_eq!(header.binding_hash, target_hash);

    let archive = output.fretpak.expect("Workshop Mod .fretpak archive");
    let (offset, len) = verify_fretpak_envelope(
        &archive,
        profile.max_mod_pak_bytes,
        blake3_128_domain,
        blake3_128,
    )
    .expect("verified Workshop Mod .fretpak envelope");
    let archive = SafeBytes::new(&archive);
    assert_eq!(archive.u32_le(12), Some(1), "bundle-only Mod archive");
    assert_eq!(
        Some(offset),
        align16(FRETPAK_HEADER_LEN + FRETPAK_ENTRY_LEN)
    );
    assert_eq!(archive.slice(offset, len), Some(bytes.as_slice()));

    let (section, overrides) = bundle_section(&bytes, &sections, SectionKind::ModOverrides);
    let dags = bundle_section(&bytes, &sections, SectionKind::FlatExprDag).1;
    let (dag_count, _) = verify_flat_expr_dag_directory(dags, BundleRole::Mod).expect("Mod DAGs");
    let strings =
        SafeBytes::new(bundle_section(&bytes, &sections, SectionKind::StringAndSymPool).1);
    let text_start = 32 + 8 * strings.u32_le(0).expect("string count") as usize;
    let binding_name = |id: u32| {
        let entry = 32 + 8 * id as usize;
        let offset = strings.u32_le(entry).expect("string offset") as usize;
        let len = strings.u32_le(entry + 4).expect("string length") as usize;
        std::str::from_utf8(
            strings
                .slice(text_start + offset, len)
                .expect("string bytes"),
        )
        .expect("binding name UTF-8")
    };
    let targets = [
        (
            "GameHud",
            "objective",
            PAINT | MOTION,
            Some(80.0),
            None,
            &[
                "@transition:curve",
                "@transition:duration",
                "@transition:prop",
                "opacity",
            ][..],
        ),
        (
            "GameHud",
            "vitals",
            PAINT | TYPOGRAPHY,
            None,
            None,
            &["bg", "color"],
        ),
        (
            "InventoryTransfer",
            "slot",
            PAINT,
            None,
            Some(1 << 3),
            &["bg", "outline", "when"],
        ),
    ];
    let mut remaining = overrides;
    let directory = take_record(&mut remaining, 16);
    assert_eq!(section.elem_count as usize, targets.len());
    assert_eq!(directory.u32_le(0), Some(section.elem_count));
    for (component, part, caps, transition, pseudo, properties) in targets {
        let target = take_record(&mut remaining, 32);
        assert_eq!(target.u64_le(0), Some(blake3_64(component.as_bytes())));
        assert_eq!(target.u64_le(8), Some(blake3_64(part.as_bytes())));
        assert_eq!(
            target.u8_at(16).map(u16::from),
            Some(caps),
            "{component}.{part} Mod capabilities"
        );
        assert_eq!(target.u32_le(20), Some(u32::from(pseudo.is_some())));
        assert_eq!(target.u32_le(24), Some(properties.len() as u32));
        assert_eq!(target.u32_le(28), Some(u32::from(transition.is_some())));

        let guard = pseudo.map(|mask| {
            let bucket = take_record(&mut remaining, 8);
            assert_eq!(bucket.u16_le(0), Some(mask));
            assert_eq!(bucket.u16_le(2), Some(1 << 4), "focus requires enabled");
            bucket.u32_le(4).expect("pseudo-state guard DAG")
        });
        if let Some(duration) = transition {
            let track = take_record(&mut remaining, 52);
            assert_eq!(track.f32_le(0), Some(duration));
            assert_eq!(track.u16_le(14), target.u16_le(18), "transition owner");
        }

        let node_count = take_record(&mut remaining, 4)
            .u32_le(0)
            .expect("ROM node count");
        for _ in 0..node_count {
            let node = take_record(&mut remaining, 20);
            let refs = usize::from(node.u16_le(2).expect("node binding count"));
            let payload = usize::from(node.u16_le(18).expect("node payload word count"));
            remaining = &remaining[4 * (refs + payload)..];
        }

        let mut decoded = BTreeMap::new();
        for _ in properties {
            let binding = take_record(&mut remaining, 20);
            let name = binding_name(binding.u32_le(0).expect("binding name ID"));
            let dag = binding.u32_le(4).expect("binding DAG ID");
            assert!(
                (dag as usize) < dag_count,
                "invalid {component}.{part}.{name} DAG"
            );
            assert!(
                decoded.insert(name, dag).is_none(),
                "duplicate binding {name}"
            );
        }
        assert_eq!(
            decoded.keys().copied().collect::<Vec<_>>(),
            properties,
            "bindings for {component}.{part}"
        );
        assert_eq!(decoded.get("when").copied(), guard);
    }
    assert!(remaining.is_empty(), "trailing Mod override bytes");
}
