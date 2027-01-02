use crate::craft_harness::{
    SceneBuilder, capture_fixture, only, publish_environment, record, required_bounds,
    required_text, surface_environment,
};

use std::time::Duration;

use fret_base::CONTROL_TAGS;
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, PointerId, SeatId,
    UiAction,
    input::{GamepadAxis, PointerButton},
    layout::{Direction, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::{DataStore, SurfaceEnvironment, UiValue, patch::MountOptions};
use fret_game::inventory::{GridCell, InventoryRotation, showcase::cell_label};
use fret_render::Rect;
use fret_test::{Finder, FretTester, check_a11y_invariants};
use fret_tooling::{
    DocumentIndex, catalog::TagScope, source_diagnostics, standard_descriptor_catalog,
    standard_tags,
};

fn load_story(uri: &str) -> fret_data::UiBlueprint {
    crate::package_fixtures::load(uri)
}

fn mount_game_story(story: &str, size: (f32, f32)) -> FretTester {
    let input_roles = if story == "hud_kit_suite" {
        vec![("player_two".into(), SeatId(1))]
    } else {
        Vec::new()
    };
    FretTester::mount_with_options(
        load_story(&format!("@fret_ui/stories/src/game/{story}.fret")),
        "Story",
        size,
        &standard_tags(),
        DataStore::new(),
        MountOptions::default().with(|options| options.input_roles = input_roles),
    )
    .unwrap_or_else(|error| panic!("{story}: {error}"))
}

#[test]
fn game_and_hud_sources_have_no_diagnostics_and_no_hardcoded_hex() {
    let catalog = standard_descriptor_catalog();
    let files: &[(&str, &str)] = &[
        (
            "fret-ui-game/index.fret",
            include_str!("../../../../registries/fret-ui-game/src/index.fret"),
        ),
        (
            "fret-ui-game/components/aura_strip.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/aura_strip.fret"),
        ),
        (
            "fret-ui-game/components/cast_bar.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/cast_bar.fret"),
        ),
        (
            "fret-ui-game/components/party_frame.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/party_frame.fret"),
        ),
        (
            "fret-ui-game/components/perf_overlay.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/perf_overlay.fret"),
        ),
        (
            "fret-ui-game/components/prompt_legend.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/prompt_legend.fret"),
        ),
        (
            "fret-ui-game/components/stat_diff_card.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/stat_diff_card.fret"),
        ),
        (
            "fret-ui-game/components/subtitle_overlay.fret",
            include_str!(
                "../../../../registries/fret-ui-game/src/components/subtitle_overlay.fret"
            ),
        ),
        (
            "fret-ui-game/components/toast_queue.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/toast_queue.fret"),
        ),
        (
            "fret-ui-game/components/turn_timeline.fret",
            include_str!("../../../../registries/fret-ui-game/src/components/turn_timeline.fret"),
        ),
        (
            "recipes/hud/index.fret",
            include_str!("../../../../registries/recipes/hud/src/index.fret"),
        ),
        (
            "recipes/hud/quest_tracker.fret",
            include_str!("../../../../registries/recipes/hud/src/quest_tracker.fret"),
        ),
        (
            "recipes/hud/resource_bar.fret",
            include_str!("../../../../registries/recipes/hud/src/resource_bar.fret"),
        ),
        (
            "recipes/hud/compass_bar.fret",
            include_str!("../../../../registries/recipes/hud/src/compass_bar.fret"),
        ),
        (
            "recipes/hud/threat_ring.fret",
            include_str!("../../../../registries/recipes/hud/src/threat_ring.fret"),
        ),
        (
            "recipes/hud/damage_numbers.fret",
            include_str!("../../../../registries/recipes/hud/src/damage_numbers.fret"),
        ),
        (
            "recipes/hud/combat_feed.fret",
            include_str!("../../../../registries/recipes/hud/src/combat_feed.fret"),
        ),
        (
            "recipes/hud/world_markers.fret",
            include_str!("../../../../registries/recipes/hud/src/world_markers.fret"),
        ),
        (
            "recipes/hud/minimap_frame.fret",
            include_str!("../../../../registries/recipes/hud/src/minimap_frame.fret"),
        ),
        (
            "recipes/hud/nameplate_pool.fret",
            include_str!("../../../../registries/recipes/hud/src/nameplate_pool.fret"),
        ),
        (
            "recipes/hud/cross_hotbar.fret",
            include_str!("../../../../registries/recipes/hud/src/cross_hotbar.fret"),
        ),
        (
            "recipes/hud/chat_overlay.fret",
            include_str!("../../../../registries/recipes/hud/src/chat_overlay.fret"),
        ),
        (
            "recipes/hud/seat_modal_host.fret",
            include_str!("../../../../registries/recipes/hud/src/seat_modal_host.fret"),
        ),
        (
            "recipes/hud/touch_controls.fret",
            include_str!("../../../../registries/recipes/hud/src/touch_controls.fret"),
        ),
        (
            "stories/game/combat_and_rpg.fret",
            include_str!("../../../../registries/stories/src/game/combat_and_rpg.fret"),
        ),
        (
            "stories/game/hud_kit_suite.fret",
            include_str!("../../../../registries/stories/src/game/hud_kit_suite.fret"),
        ),
    ];

    for (name, source) in files {
        let diagnostics = source_diagnostics(
            &DocumentIndex::new(*name, source),
            &catalog,
            &TagScope::default(),
        );
        assert!(diagnostics.is_empty(), "{name}: {diagnostics:#?}");
    }

    let quest = include_str!("../../../../registries/recipes/hud/src/quest_tracker.fret");
    assert!(
        !quest.contains("#ade8d9"),
        "quest_tracker.fret must use game HUD semantic tokens instead of hardcoded #ade8d9"
    );
}

#[test]
fn combat_and_rpg_story_mounts_without_optional_kits_and_passes_a11y() {
    let blueprint = load_story("@fret_ui/stories/src/game/combat_and_rpg.fret");
    let mut ui = FretTester::mount_with_store(
        blueprint,
        "Story",
        (912.0, 810.0),
        CONTROL_TAGS,
        DataStore::new(),
    )
    .expect("@fret_ui/game story must mount with CONTROL_TAGS alone (zero kits)");
    ui.pump(Duration::from_millis(16)).unwrap();
    check_a11y_invariants(&ui.snapshot()).unwrap();

    // Verify reduced-motion & high-contrast toggles keep clean topology and layout.
    let mut env = surface_environment([912.0, 810.0]);
    env.high_contrast = true;
    env.reduced_motion = Some(true);
    ui.store.set_surface_metrics(&ui.tree, ui.root(), env);
    ui.tree.set_reduced_motion(true);
    ui.pump(Duration::from_millis(16)).unwrap();
    check_a11y_invariants(&ui.snapshot()).unwrap();
}

#[test]
fn hud_touch_stick_preserves_inner_motion_and_clamps_radially() {
    let source = r#"@fret(1)
import { TouchControls } from "@fret_ui/hud_recipes"
export component Scene() {
    row(pad: 12dp, gap: 12dp) {
        TouchControls(w: 120dp, stick_label: "Origin")
        TouchControls(w: 120dp, stick_label: "Half", stick_x: 0.5)
        TouchControls(w: 120dp, stick_label: "Edge", stick_x: 1.0)
        TouchControls(w: 120dp, stick_label: "Diagonal", stick_x: -3.0, stick_y: 4.0)
    }
}"#;
    let mut ui = SceneBuilder::new(source, [540, 144]).mount();
    capture_fixture(&mut ui, "hud-touch-stick.png");
    let offset = |label| {
        let stick = only(&ui, Finder::Label(label));
        let &[thumb] = ui.tree.children(stick) else {
            panic!("expected one thumb")
        };
        let outer = required_bounds(&ui, stick);
        let inner = required_bounds(&ui, thumb);
        [
            inner.x - outer.x + (inner.width - outer.width) / 2.0,
            inner.y - outer.y + (inner.height - outer.height) / 2.0,
        ]
    };
    let [travel, _] = offset("Edge");
    assert!(travel > 0.0);
    for (label, x, y) in [
        ("Origin", 0.0, 0.0),
        ("Half", 0.5, 0.0),
        ("Diagonal", -0.6, 0.8),
    ] {
        let [dx, dy] = offset(label);
        assert!(
            (dx - x * travel).abs() < 0.01 && (dy - y * travel).abs() < 0.01,
            "{label} moved by ({dx}, {dy}) with travel {travel}"
        );
    }
}

#[test]
fn hud_kit_suite_mounts_interacts_and_sends_chat_message() {
    let mut ui = mount_game_story("hud_kit_suite", (1024.0, 816.0));
    ui.pump(Duration::from_millis(16)).unwrap();
    check_a11y_invariants(&ui.snapshot()).unwrap();

    // Send a chat message through ChatOverlay's text_input -> Enter submission.
    let composer = super::common::unique(
        &ui,
        Finder::Label("Chat message").and(Finder::Role(SemanticsRole::TextInput)),
    );
    assert!(ui.tree.set_focus_in(ui.root(), composer));
    assert!(
        ui.dispatch(InputEvent::TextCommit("Ready for boss phase".into()))
            .consumed
    );
    ui.pump(Duration::from_millis(16)).unwrap();
    let enter = KeyStroke::logical(KeyCode::Enter, Default::default());
    let _ = ui.dispatch(InputEvent::KeyDown {
        stroke: enter.clone(),
        repeat: false,
    });
    let _ = ui.dispatch(InputEvent::KeyUp { stroke: enter });
    ui.pump(Duration::from_millis(16)).unwrap();
    check_a11y_invariants(&ui.snapshot()).unwrap();

    // Verify the new message rendered inside the chat log.
    let labels = Finder::Label("Ready for boss phase").find(&ui.snapshot());
    assert!(
        !labels.is_empty(),
        "submitted chat message must appear in ChatOverlay log"
    );
}

#[test]
fn game_stories_keep_party_members_and_touch_controls_reachable_at_double_text_scale() {
    for (story, scroll_key, labels) in [
        ("hud_kit_suite", "hud-kit-suite-scroll", ["Dash", "Ping"]),
        ("combat_and_rpg", "combat-and-rpg-scroll", ["Iris", "Moss"]),
    ] {
        let viewport = ViewportMetrics::new([720.0, 480.0]);
        let mut ui = mount_game_story(story, viewport.size().into());
        let environment = SurfaceEnvironment::new(viewport, 1.0, 1.0).with_font_scale(2.0);
        ui.set_viewport(environment.viewport);
        publish_environment(&mut ui, environment);
        ui.pump(Duration::ZERO).unwrap();
        let scroll = ui.tree.find_by_key(ui.root(), scroll_key).unwrap();
        let limits = ui.tree.scroll_limit(scroll);
        assert!(limits[1] > 0.0, "{story} should scroll at 2x");
        let view = ui.tree.visual_bounds(scroll).unwrap();
        for label in labels {
            let role = if story == "hud_kit_suite" {
                SemanticsRole::Button
            } else {
                SemanticsRole::ListItem
            };
            let finder = Finder::Label(label).and(Finder::Role(role));
            let hits = finder.find(&ui.snapshot());
            let [node] = hits.as_slice() else {
                panic!("{story}: expected one {role:?} named {label}, got {hits:?}");
            };
            let node = *node;
            let target = ui.tree.visual_bounds(node).unwrap();
            ui.dispatch(InputEvent::Wheel {
                id: PointerId::Mouse,
                point: [view.x + 5.0, view.y + 5.0],
                delta: [
                    0.0,
                    target.y + target.height - (view.y + view.height) + 16.0,
                ],
                modifiers: Default::default(),
            });
            ui.pump(Duration::ZERO).unwrap();
            let target = ui.tree.visual_bounds(node).unwrap();
            assert!(
                target.height > 0.0
                    && target.y >= view.y
                    && target.y + target.height <= view.y + view.height,
                "{story}: {label} {target:?} in {view:?}"
            );
            if story == "hud_kit_suite" {
                ui.click(&finder, true).unwrap();
            }
        }
        if story == "hud_kit_suite" {
            let bars = Finder::Role(SemanticsRole::ProgressIndicator)
                .and(Finder::Label("Cooldown"))
                .find(&ui.snapshot());
            assert_eq!(bars.len(), 2);
            for bar in bars {
                let track = ui.tree.bounds(bar).unwrap();
                let cell = ui.tree.bounds(ui.tree.parent(bar).unwrap()).unwrap();
                assert!(track.width > 0.0 && track.height > 0.0, "{track:?}");
                assert!(
                    cell.height > 54.0 && track.y + track.height <= cell.y + cell.height + 1e-3,
                    "{cell:?} contains {track:?}"
                );
            }
        }
    }
}

#[test]
fn hud_kit_suite_projected_telemetry_remains_painted_and_field_does_not_collapse() {
    let mut ui = mount_game_story("hud_kit_suite", (960.0, 640.0));
    ui.pump(Duration::from_millis(16)).unwrap();

    // Compact viewports must not flex-shrink the 316px HUD field down to 2px.
    let field = ui
        .tree
        .find_by_key(ui.root(), "hud-story-field")
        .expect("hud-story-field");
    let field_bounds = ui.tree.bounds(field).expect("hud-story-field bounds");
    assert!(
        field_bounds.height >= 315.0,
        "hud-story-field must keep its 316px height on compact viewports, got {field_bounds:?}"
    );

    // Projected HUD telemetry roots and slots must remain paint-eligible (`is_painted() == true`),
    // never silenced by static `aria-hidden: true` (`SemanticsFlags::HIDDEN`).
    for key in [
        "hud-threat-ring",
        "hud-threat-0",
        "hud-world-markers",
        "hud-marker-0",
        "hud-damage-numbers",
        "hud-damage-0",
        "hud-compass-0",
    ] {
        let node = ui
            .tree
            .find_by_key(ui.root(), key)
            .unwrap_or_else(|| panic!("missing HUD key {key}"));
        assert!(
            ui.tree.is_painted(node),
            "projected HUD node `{key}` must stay paint-eligible so GameHudMount projections draw"
        );
    }
}

#[test]
fn cross_hotbar_preserves_physical_gamepad_ltr_geometry_in_rtl() {
    let mut ui = mount_game_story("hud_kit_suite", (1024.0, 816.0));
    ui.tree.set_root_language(Direction::Rtl, None);
    ui.pump(Duration::from_millis(16)).unwrap();

    let bounds_by_label = |label: &str| {
        let node = ui
            .mounted()
            .unwrap()
            .live_nodes()
            .find(|&id| {
                ui.tree
                    .semantic_node(id)
                    .is_some_and(|sem| sem.label.as_deref() == Some(label))
            })
            .unwrap_or_else(|| panic!("missing CrossHotbar node labelled `{label}`"));
        ui.tree.bounds(node).expect("node bounds")
    };

    // Physical left trigger (LT) must stay left of right trigger (RT) even under RTL.
    let lt = bounds_by_label("LT");
    let rt = bounds_by_label("RT");
    assert!(
        lt.x < rt.x,
        "LT trigger cluster must remain physically left of RT in RTL (lt={lt:?}, rt={rt:?})"
    );

    // Physical West face button (X / Ward) must stay left of East face button (B / Roll) under RTL.
    let west = bounds_by_label("X, LT, Ward");
    let east = bounds_by_label("B, LT, Roll");
    assert!(
        west.x < east.x,
        "West face button must remain physically left of East face button in RTL (west={west:?}, east={east:?})"
    );
}

#[test]
fn inventory_slot_card_stacks_label_quantity_and_cooldown_vertically() {
    let blueprint = load_story("@fret_ui/stories/src/game/tactical_hud.fret");
    let mut ui = FretTester::mount_with_store(
        blueprint,
        "Story",
        (960.0, 720.0),
        &standard_tags(),
        DataStore::new(),
    )
    .expect("tactical HUD story must mount");
    ui.pump(Duration::from_millis(16)).unwrap();

    let text_bounds = |needle: &str| {
        let node = ui
            .mounted()
            .unwrap()
            .live_nodes()
            .find(|&id| {
                matches!(
                    ui.tree.text_content(id),
                    Some(fret_core::text::TextContent::Plain(text)) if text == needle
                )
            })
            .unwrap_or_else(|| panic!("missing text node `{needle}`"));
        ui.tree.bounds(node).expect("text bounds")
    };

    let label = text_bounds("Medkit");
    let qty = text_bounds("×3");
    assert!(
        qty.y >= label.y + label.height,
        "InventorySlotCard must stack quantity below label vertically instead of squishing horizontally (label={label:?}, qty={qty:?})"
    );
}

#[test]
fn game_slot_skin_ladder_preserves_hotbar_hitboxes_focus_and_actions() {
    let source = r#"@fret(1)
import { Hotbar } from "@fret_ui/hud_recipes"
action activate(RowKey)
export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp) {
        Hotbar(slots: [{id: 1u64, label: "Blade"}, {id: 2u64, label: "Ward", disabled: true}]) {
            override part slot { border_color: #7DD3FC }
            fill content(item: content_item) {
                text(content_item.label, key: "custom-content", selectable: false)
            }
            fill face(item: face_item, activation: face_activation, selected: face_selected) {
                frame(key: "custom-face", w: 100%, h: 100%, hit: .none) {
                    text(f"{face_item.label}:{face_activation.label}", key: "custom-face-label", selectable: false)
                }
            }
            on activate(id) => emit activate(id)
        }
    }
}"#;
    let mut ui = SceneBuilder::new(source, [420, 180]).mount();

    let blade = only(
        &ui,
        Finder::Label("Blade").and(Finder::Role(SemanticsRole::Button)),
    );
    let ward = only(
        &ui,
        Finder::Label("Ward, Disabled").and(Finder::Role(SemanticsRole::Button)),
    );
    let blade_bounds = required_bounds(&ui, blade);
    let ward_bounds = required_bounds(&ui, ward);
    assert_eq!(blade_bounds.height, ward_bounds.height);
    assert_eq!(
        ui.tree.hit_test(
            ui.root(),
            [
                blade_bounds.x + blade_bounds.width / 2.0,
                blade_bounds.y + blade_bounds.height / 2.0,
            ],
        ),
        Some(blade),
    );
    assert!(ui.tree.set_focus_in(ui.root(), blade));
    assert_eq!(ui.tree.focused(), Some(blade));
    ui.click(&Finder::Id(blade), true).unwrap();
    assert!(matches!(
        ui.take_output().actions(),
        [fret_core::UiAction::Trigger { action, payload: Some(fret_core::UiValue::U64(1)), .. }]
            if ui.store.action_interner().resolve(*action) == Some("activate")
    ));
    required_text(&ui, "Blade:");
    required_text(&ui, "Ward:Disabled");
}

const BLADE: u64 = 7;
const MEDKIT: u64 = 8;
const SEAT: SeatId = SeatId::PRIMARY;

fn cell(row: usize, column: usize) -> GridCell {
    GridCell { row, column }
}

fn inventory_cell(ui: &FretTester, position: GridCell, item: Option<u64>) -> NodeId {
    only(
        ui,
        Finder::Role(SemanticsRole::GridCell).and(Finder::Label(&cell_label(position, item))),
    )
}

struct InventoryShowcase {
    ui: FretTester,
    host: fret_game::inventory::showcase::InventoryShowcase,
}
impl InventoryShowcase {
    fn new() -> Self {
        let mut store = DataStore::new();
        let host = fret_game::inventory::showcase::InventoryShowcase::mount(&mut store, SEAT);
        let mut ui = FretTester::mount_with_options(
            load_story("@fret_ui/stories/src/game/combat_and_rpg.fret"),
            "Story",
            (912.0, 860.0),
            &standard_tags(),
            store,
            MountOptions::default(),
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        Self { ui, host }
    }
    fn input(&mut self, event: InputEvent) {
        let response = self.ui.dispatch(event.clone());
        let actions = self.ui.take_output().into_actions();
        let restore = self.host.route(&self.ui.tree, &mut self.ui.store, &actions);
        if !response.consumed {
            self.host
                .shortcut(&self.ui.tree, &mut self.ui.store, &event);
        }
        self.ui.pump(Duration::ZERO).unwrap();
        if let Some(node) = restore {
            assert!(self.ui.tree.set_focus_for_seat(self.ui.root(), SEAT, node));
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum InventoryInput {
    Mouse,
    Keyboard,
    Gamepad,
}

fn key_event(key: KeyCode) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Default::default()),
        repeat: false,
    }
}

fn center(rect: Rect) -> [f32; 2] {
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn button(point: [f32; 2], down: bool) -> InputEvent {
    if down {
        InputEvent::PointerDown {
            id: PointerId::Mouse,
            point,
            button: PointerButton::Primary,
        }
    } else {
        InputEvent::PointerUp {
            id: PointerId::Mouse,
            point,
            button: PointerButton::Primary,
        }
    }
}

fn point_at(point: [f32; 2], previous: [f32; 2]) -> InputEvent {
    InputEvent::PointerMove {
        id: PointerId::Mouse,
        point,
        delta: [point[0] - previous[0], point[1] - previous[1]],
    }
}

#[test]
fn combat_inventory_replays_wall_kick_conflict_cancel_rejection_and_commit() {
    for device in [
        InventoryInput::Mouse,
        InventoryInput::Keyboard,
        InventoryInput::Gamepad,
    ] {
        let mut demo = InventoryShowcase::new();
        let initial = demo.host.grid().placement(BLADE).unwrap();
        let source_cell = cell(0, 4);
        let source = inventory_cell(&demo.ui, source_cell, Some(BLADE));
        let target_cell = cell(1, 1);
        let target = inventory_cell(&demo.ui, target_cell, None);
        let medkit = inventory_cell(&demo.ui, cell(2, 1), Some(MEDKIT));
        let origin = center(required_bounds(&demo.ui, source));
        let destination = center(required_bounds(&demo.ui, target));
        let confirm = || match device {
            InventoryInput::Mouse => button(destination, false),
            InventoryInput::Keyboard => key_event(KeyCode::Enter),
            InventoryInput::Gamepad => InputEvent::Confirm {
                seat: SEAT,
                device: ActiveInputDevice::Gamepad,
            },
        };
        let navigate = |direction| match device {
            InventoryInput::Keyboard => key_event(KeyCode::Arrow(direction)),
            _ => InputEvent::Navigate {
                direction,
                seat: SEAT,
                device: ActiveInputDevice::Gamepad,
            },
        };
        let rotate = || match device {
            InventoryInput::Gamepad => InputEvent::GamepadButton {
                seat: SEAT,
                button: KeyCode::GamepadWest,
                pressed: true,
                repeat: false,
            },
            _ => key_event(KeyCode::Character("r".into())),
        };
        required_text(&demo.ui, "▼ Worse");
        let weight = only(&demo.ui, Finder::Label("Better, -3.0 kg"));
        let outcome = demo.ui.tree.parent(weight).unwrap();
        assert!(demo.ui.tree.children(outcome).iter().any(|&node| {
            demo.ui
                .tree
                .text_content(node)
                .is_some_and(|copy| copy.as_str() == "▲ Better")
        }));
        assert_eq!(
            demo.ui.tree.text_content(weight).unwrap().as_str(),
            "▼ -3.0 kg"
        );

        for attempt in [None, Some(0), Some(1), Some(2)] {
            assert!(demo.ui.tree.set_focus_in(demo.ui.root(), source));
            if matches!(device, InventoryInput::Mouse) {
                demo.input(button(origin, true));
                demo.input(button(origin, false));
            } else {
                demo.input(confirm());
            }
            let pickup = demo.host.grid().preview().unwrap_or_else(|| {
                panic!(
                    "{device:?} attempt {attempt:?}: missing pickup at {origin:?}, hit {:?}, focused {:?}, captured {:?}",
                    demo.ui.tree.hit_test(demo.ui.root(), origin),
                    demo.ui.tree.focused(),
                    demo.ui.tree.pointer_capture(PointerId::Mouse),
                )
            });
            assert_eq!(pickup.placement(), initial);
            demo.input(rotate());
            let wall_kick = demo.host.grid().preview().unwrap().placement();
            assert_eq!(wall_kick.anchor(), cell(0, 2), "{device:?}");
            assert_eq!(wall_kick.footprint(), [3, 2]);
            assert_eq!(wall_kick.rotation(), InventoryRotation::Deg90);

            if matches!(device, InventoryInput::Mouse) {
                demo.input(button(destination, true));
            } else {
                for direction in [
                    NavDirection::Left,
                    NavDirection::Left,
                    NavDirection::Left,
                    NavDirection::Down,
                ] {
                    demo.input(navigate(direction));
                }
            }
            assert_eq!(
                demo.host.grid().preview().unwrap().placement().anchor(),
                target_cell
            );
            assert!(demo.host.grid().preview().unwrap().fit().is_err());
            assert!(
                demo.ui
                    .tree
                    .find_by_key(medkit, "inventory-conflict")
                    .is_some()
            );
            assert_eq!(
                demo.ui.tree.state_attr(target, "data-preview-rejected"),
                Some("true")
            );
            if attempt.is_none() {
                // Both footprints intersect the medkit, including after the second rotation.
                let next = inventory_cell(&demo.ui, cell(1, 0), None);
                let point = center(required_bounds(&demo.ui, next));
                let mouse = matches!(device, InventoryInput::Mouse);
                demo.input(if mouse {
                    point_at(point, destination)
                } else {
                    navigate(NavDirection::Left)
                });
                assert_eq!(
                    demo.ui.tree.state_attr(next, "data-preview-rejected"),
                    Some("true")
                );
                demo.input(rotate());
                assert!(demo.host.grid().preview().unwrap().fit().is_err());
                assert_eq!(
                    demo.ui.tree.state_attr(next, "data-preview-rejected"),
                    Some("true")
                );
                demo.input(if mouse {
                    button(point, false)
                } else {
                    confirm()
                });
                assert_eq!(demo.host.attempts(), 0);
                assert!(demo.host.commits().is_empty());
                assert_eq!(demo.ui.tree.focused(), Some(source));
                assert_eq!(demo.host.grid().preview(), None);
                continue;
            }
            let attempt = attempt.unwrap();
            if attempt == 0 {
                if matches!(device, InventoryInput::Mouse) {
                    capture_fixture(&mut demo.ui, "p52-inventory-conflict.png");
                }
                demo.input(match device {
                    InventoryInput::Gamepad => InputEvent::Cancel {
                        seat: SEAT,
                        device: ActiveInputDevice::Gamepad,
                    },
                    _ => key_event(KeyCode::Escape),
                });
                if matches!(device, InventoryInput::Mouse) {
                    demo.input(button(destination, false));
                }
                assert_eq!(demo.host.attempts(), 0);
            } else {
                let clear = cell(0, 1);
                let clear_node = inventory_cell(&demo.ui, clear, None);
                let point = center(required_bounds(&demo.ui, clear_node));
                if matches!(device, InventoryInput::Mouse) {
                    demo.input(point_at(point, destination));
                } else {
                    demo.input(navigate(NavDirection::Up));
                }
                assert!(demo.host.grid().preview().unwrap().fit().is_ok());
                demo.host.set_reject_moves(attempt == 1);
                demo.input(if matches!(device, InventoryInput::Mouse) {
                    button(point, false)
                } else {
                    confirm()
                });
                assert_eq!(demo.host.attempts(), attempt);
            }
            assert_eq!(demo.host.grid().preview(), None);
            assert!(demo.ui.tree.pointer_capture(PointerId::Mouse).is_none());
            if attempt < 2 {
                assert_eq!(demo.ui.tree.focused(), Some(source), "{device:?}");
                assert_eq!(demo.host.grid().cursor(), source_cell);
                assert_eq!(demo.host.grid().placement(BLADE), Some(initial));
                assert!(demo.host.commits().is_empty());
                assert!(
                    demo.ui
                        .tree
                        .semantic_flags(only(&demo.ui, Finder::Label("Relay blade")))
                        .contains(fret_core::semantics::SemanticsFlags::SELECTED)
                );
            }
        }
        let [proposal] = demo.host.commits() else {
            panic!("expected one commit")
        };
        assert_eq!(proposal.from(), initial);
        assert_eq!(proposal.to().anchor(), cell(0, 1));
        assert_eq!(proposal.to().footprint(), [3, 2]);
        assert_eq!(demo.host.grid().placement(BLADE), Some(proposal.to()));
        assert_eq!(demo.host.grid().occupant(source_cell), None);
        assert_eq!(demo.host.grid().occupant(cell(1, 3)), Some(BLADE));
        assert_eq!(inventory_cell(&demo.ui, source_cell, None), source);
        assert_eq!(demo.host.grid().occupant(cell(2, 1)), Some(MEDKIT));
        if matches!(device, InventoryInput::Mouse) {
            capture_fixture(&mut demo.ui, "p52-inventory-committed.png");
        }
    }
}

fn wheel_fixture(count: usize) -> String {
    let items = (0..count)
        .map(|index| {
            let disabled = index == 0;
            format!(r#"{{ id: "{index}", label: "Action {index}", disabled: {disabled} }}"#)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let short_labels = (0..count)
        .map(|index| format!(r#""A{index}""#))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"@fret(1)
import {{ GameTokens }} from "@fret_ui/game"
import {{ RadialWheel }} from "@fret_ui/hud_recipes"
action chosen(String)
export component Scene() {{
    stack(w: $view.w, h: $view.h, bg: $GameTokens.curtain) {{
        RadialWheel(items: [{items}], short_labels: [{short_labels}], disabled_reasons: ["Requires a relay"], anchor: .center, drag_through: true, confirm_radius: 64dp) {{
            on select(id) => emit chosen(id)
        }}
    }}
}}"#
    )
}

fn encloses(outer: Rect, inner: Rect) -> bool {
    outer.contains(inner.x, inner.y)
        && outer.contains(inner.x + inner.width, inner.y + inner.height)
}

#[test]
fn radial_wheel_projects_the_second_players_stick_onto_the_shared_hub() {
    let seat = SeatId(1);
    let source = wheel_fixture(8).replace("curtain) {", "curtain) @input_seat(.player_two) {");
    let mut ui = FretTester::mount_compiled(
        crate::craft_harness::compile_scene(&source, "player wheel"),
        "Scene",
        (480., 440.),
        DataStore::new(),
        MountOptions::default()
            .with(|options| options.input_roles = vec![("player_two".into(), seat)]),
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let wheel = only(&ui, Finder::Role(SemanticsRole::Menu));
    let needle = ui.tree.find_by_key(wheel, "radial-needle").unwrap();
    let label = ui.tree.find_by_key(wheel, "radial-hub-label").unwrap();
    assert!(!ui.tree.is_painted(needle));
    assert!(ui.tree.set_focus_for_seat(ui.root(), seat, wheel));
    ui.dispatch(InputEvent::GamepadAxis {
        seat,
        axis: GamepadAxis::RightStickX,
        value: -1.,
    });
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.is_painted(needle));
    assert!(ui.tree.is_painted(label));
    assert_eq!(ui.tree.text_content(label).unwrap().as_str(), "Action 4");
}

#[test]
fn radial_wheel_shares_one_hub_across_available_and_unavailable_sectors() {
    let source = wheel_fixture(12)
        .replace(
            r#""Action 1", disabled: false"#,
            r#""Action 1", disabled: true"#,
        )
        .replace(
            r#"["Requires a relay"]"#,
            r#"["Requires a relay", "Out of range"]"#,
        );
    let mut ui = SceneBuilder::new(&source, [480, 440]).mount();
    let wheel = only(&ui, Finder::Role(SemanticsRole::Menu));
    let mount = ui.mounted().unwrap();
    assert!(mount.has_controller_output(wheel, "selected_index"));
    assert!(!mount.has_controller_output(wheel, "selected_item"));
    let mut nodes = vec![wheel];
    let mut cursor = 0;
    while let Some(&node) = nodes.get(cursor) {
        nodes.extend_from_slice(ui.tree.children(node));
        cursor += 1;
    }
    // Twelve wedge/chip pairs, three shell nodes and a single six-node hub overlay.
    assert!(nodes.len() <= 2 * 12 + 9, "{} retained nodes", nodes.len());
    let unique = |key: &str| {
        let mut matches = nodes
            .iter()
            .copied()
            .filter(|&node| ui.tree.key(node) == Some(key));
        let node = matches.next().unwrap_or_else(|| panic!("missing {key}"));
        assert!(matches.next().is_none(), "duplicate {key}");
        node
    };
    let hub = unique("radial-hub");
    let needle = unique("radial-needle");
    let label = unique("radial-hub-label");
    let hint = unique("radial-cancel-hint");
    let arrow = unique("radial-pointer-glyph");
    let check = |ui: &mut FretTester, caption: Option<&str>| {
        ui.pump(Duration::ZERO).unwrap();
        for node in [hub, needle, label, hint, arrow] {
            assert_eq!(
                ui.tree.is_painted(node),
                caption.is_some(),
                "{node:?}: {caption:?}"
            );
        }
        // Hidden subtrees suspend text bindings. Check the first painted frame on every re-entry.
        if let Some(caption) = caption {
            assert_eq!(ui.tree.text_content(label).unwrap().as_str(), caption);
        }
    };
    assert!(ui.tree.set_focus_in(ui.root(), wheel));
    for caption in ["Requires a relay", "Out of range", "Action 2"] {
        ui.dispatch(key_event(KeyCode::Arrow(NavDirection::Right)));
        check(&mut ui, Some(caption));
    }
    ui.dispatch(key_event(KeyCode::Escape));
    check(&mut ui, None);
    let axis = |value| InputEvent::GamepadAxis {
        seat: SEAT,
        axis: GamepadAxis::RightStickX,
        value,
    };
    ui.dispatch(axis(-1.));
    check(&mut ui, Some("Action 6"));
    capture_fixture(&mut ui, "radial-wheel-aimed.png");
    ui.dispatch(axis(0.));
    check(&mut ui, Some("Action 6"));
    ui.dispatch(key_event(KeyCode::Escape));
    check(&mut ui, None);
    ui.dispatch(axis(-1.));
    check(&mut ui, Some("Action 6"));
    ui.dispatch(InputEvent::Confirm {
        seat: SEAT,
        device: ActiveInputDevice::Gamepad,
    });
    check(&mut ui, None);
    assert!(!ui.take_output().actions().is_empty());
}

#[test]
fn radial_wheel_aim_feedback_fits_eight_and_sixteen_sectors() {
    for count in [8, 16] {
        let source = wheel_fixture(count);
        for text_scale in [1.0, 2.0] {
            let mut ui = SceneBuilder::new(&source, [640, 600])
                .font_scale(text_scale)
                .mount();
            let root = ui.root();
            let wheel = only(&ui, Finder::Role(SemanticsRole::Menu));
            let sectors = Finder::Role(SemanticsRole::MenuItem).find(&ui.snapshot());
            assert_eq!(sectors.len(), count);
            let shell = required_bounds(&ui, wheel);
            let origin = center(shell);
            let ring = ui.tree.find_by_key(wheel, "radial-confirm-ring").unwrap();
            let ring_bounds = required_bounds(&ui, ring);
            assert_eq!(center(ring_bounds), origin);
            assert_eq!([ring_bounds.width, ring_bounds.height], [128.0; 2]);
            let rects: Vec<_> = sectors
                .iter()
                .map(|&sector| required_bounds(&ui, sector))
                .collect();
            for (index, (&sector, &bounds)) in sectors.iter().zip(&rects).enumerate() {
                assert!(
                    rects[..index]
                        .iter()
                        .all(|rect| bounds.intersection(*rect).is_none())
                );
                let chip = ui.tree.find_by_key(sector, "radial-chip").unwrap();
                assert!(
                    encloses(bounds, required_bounds(&ui, chip)),
                    "{count} sectors at {text_scale}x, chip {index}"
                );
                for x in [bounds.x, bounds.x + bounds.width] {
                    for y in [bounds.y, bounds.y + bounds.height] {
                        assert!((x - origin[0]).hypot(y - origin[1]) < shell.width / 2.0);
                    }
                }
            }
            let east = only(&ui, Finder::Label("Action 0, Requires a relay"));
            let ready = only(
                &ui,
                Finder::Label("Action 1").and(Finder::Role(SemanticsRole::MenuItem)),
            );
            let ready_bg = ui.tree.style(ready).unwrap().background;
            let needle = ui.tree.find_by_key(wheel, "radial-needle").unwrap();
            let hub = ui.tree.find_by_key(wheel, "radial-hub").unwrap();
            let explanation = ui.tree.find_by_key(hub, "radial-hub-label").unwrap();
            let hint = ui.tree.find_by_key(wheel, "radial-cancel-hint").unwrap();
            assert!(!ui.tree.is_painted(needle));
            assert!(!ui.tree.is_painted(hint));

            assert!(ui.tree.set_focus_in(root, wheel));
            ui.dispatch(key_event(KeyCode::Arrow(NavDirection::Right)));
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.state_attr(east, "data-state"), Some("highlighted"));
            assert!(ui.tree.is_painted(needle));
            assert_eq!(
                ui.tree.text_content(explanation).unwrap().as_str(),
                "Requires a relay"
            );
            let hub_bounds = required_bounds(&ui, hub);
            let caption = required_bounds(&ui, explanation);
            assert!(
                encloses(hub_bounds, caption),
                "{caption:?} in {hub_bounds:?}"
            );
            let needle_bounds = ui.tree.visual_bounds(needle).unwrap();
            assert!((needle_bounds.x - origin[0]).abs() <= 1.0);
            assert!((center(needle_bounds)[1] - origin[1]).abs() <= 1.0);
            assert!(needle_bounds.width > 30.0);
            assert!(
                rects
                    .iter()
                    .all(|rect| hub_bounds.intersection(*rect).is_none())
            );
            let hint_bounds = required_bounds(&ui, hint);
            assert_eq!(
                ui.tree.text_content(hint).unwrap().as_str(),
                "Center to cancel"
            );
            assert!(
                encloses(hub_bounds, hint_bounds) && caption.intersection(hint_bounds).is_none()
            );
            capture_fixture(
                &mut ui,
                &format!("p52-radial-{count}-text-{text_scale}.png"),
            );
            ui.dispatch(key_event(KeyCode::Enter));
            assert!(ui.take_output().actions().is_empty());

            assert!(ui.tree.set_focus_in(root, wheel));
            ui.dispatch(InputEvent::GamepadAxis {
                axis: GamepadAxis::RightStickX,
                value: 0.95,
                seat: SEAT,
            });
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.state_attr(east, "data-state"), Some("highlighted"));
            ui.dispatch(InputEvent::Confirm {
                device: ActiveInputDevice::Gamepad,
                seat: SEAT,
            });
            assert!(ui.take_output().actions().is_empty());
            ui.dispatch(InputEvent::GamepadAxis {
                axis: GamepadAxis::RightStickX,
                value: 0.0,
                seat: SEAT,
            });
            ui.pump(Duration::ZERO).unwrap();
            assert!(!ui.tree.is_painted(needle));

            let blocked = [origin[0] + 78.0, origin[1]];
            ui.dispatch(button(origin, true));
            ui.dispatch(point_at(blocked, origin));
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.tree.is_painted(explanation));
            assert!(ui.take_output().actions().is_empty());
            ui.dispatch(button(blocked, false));
            assert!(ui.take_output().actions().is_empty());

            let radians = std::f32::consts::TAU / count as f32;
            let at_radius = |radius: f32| {
                [
                    origin[0] + radius * radians.cos(),
                    origin[1] + radius * radians.sin(),
                ]
            };
            let before = at_radius(60.0);
            let after = at_radius(70.0);
            ui.dispatch(button(origin, true));
            ui.dispatch(point_at(before, origin));
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.take_output().actions().is_empty());
            assert_eq!(ui.tree.state_attr(ready, "data-state"), Some("highlighted"));
            assert_ne!(ui.tree.style(ready).unwrap().background, ready_bg);
            ui.dispatch(point_at(after, before));
            assert!(matches!(ui.take_output().actions(),
                [UiAction::Trigger { action, payload: Some(UiValue::Str(key)), .. }]
                    if ui.store.action_interner().resolve(*action) == Some("chosen") && key.as_ref() == "1"));
            ui.dispatch(button(after, false));
            assert!(ui.take_output().actions().is_empty());
        }
    }
}

#[test]
fn arabic_mirrors_vital_text_flow_and_preserves_spatial_order() {
    let source = r#"@fret(1)
import { GameTokens, VitalBar } from "@fret_ui/game"
import { CompassBar, CrossHotbar, WorldMarkerPool } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp, align_x: .center, bg: $GameTokens.curtain, color: $GameTokens.ink) {
        VitalBar(label: "الطاقة", readout: "30/50", w: 280dp)
        CrossHotbar(
            left: {west: {id: 1, label: "درع"}, east: {id: 2, label: "دحرجة"}},
            right: {south: {id: 3, label: "قفز"}},
        )
        CompassBar(bearing: 0deg, marks: [{id: 1, glyph: "NW", angle: -45deg}, {id: 2, glyph: "NE", angle: 45deg}])
        stack(w: 320dp, h: 160dp) {
            WorldMarkerPool(markers: [{id: 1, x: 80, y: 36, label: "يسار"}, {id: 2, x: 240, y: 110, label: "يمين"}])
        }
    }
}"#;
    let mut ui = SceneBuilder::new(source, [760, 520]).mount();
    let root = ui.root();
    let health = required_text(&ui, "الطاقة");
    let value = required_text(&ui, "30/50");
    let east = only(&ui, Finder::Label("B, LT, دحرجة"));
    let west = only(&ui, Finder::Label("X, LT, درع"));
    let lt = only(
        &ui,
        Finder::Label("LT").and(Finder::Role(SemanticsRole::Group)),
    );
    let rt = only(
        &ui,
        Finder::Label("RT").and(Finder::Role(SemanticsRole::Group)),
    );
    let facing_west = ui.tree.find_by_key(root, "hud-compass-0").unwrap();
    let facing_east = ui.tree.find_by_key(root, "hud-compass-1").unwrap();
    let markers = ui.tree.find_by_key(root, "hud-world-markers").unwrap();
    let left = ui.tree.find_by_key(markers, "hud-marker-0").unwrap();
    let right = ui.tree.find_by_key(markers, "hud-marker-1").unwrap();
    let pair = |ui: &FretTester, first, second| {
        let positions = [first, second].map(|node| center(ui.tree.visual_bounds(node).unwrap()));
        [
            positions[1][0] - positions[0][0],
            positions[1][1] - positions[0][1],
        ]
    };
    let physical = |ui: &FretTester| {
        [
            pair(ui, lt, rt),
            pair(ui, west, east),
            pair(ui, facing_west, facing_east),
            pair(ui, left, right),
        ]
    };
    let before = physical(&ui);
    assert!(before.iter().all(|pair| pair[0] > 0.0), "{before:?}");
    assert!(near_point(before[3], [160.0, 74.0]), "{before:?}");
    let label = required_bounds(&ui, health);
    assert!(label.x < required_bounds(&ui, value).x);

    ui.store.set_system_locale(Some("ar"), Direction::Rtl);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.root_locale(), Some("ar"));
    let label = required_bounds(&ui, health);
    let numeric = required_bounds(&ui, value);
    assert!(label.x >= numeric.x + numeric.width);
    assert!(
        physical(&ui)
            .into_iter()
            .zip(before)
            .all(|(actual, expected)| near_point(actual, expected))
    );
    check_a11y_invariants(&ui.snapshot()).unwrap();
    capture_fixture(&mut ui, "p52-game-arabic-rtl.png");
}

fn near_point([x, y]: [f32; 2], [other_x, other_y]: [f32; 2]) -> bool {
    (x - other_x).abs().max((y - other_y).abs()) < 0.01
}

#[test]
fn radial_center_cancels_a_held_trigger_and_disabled_fallback_cannot_commit() {
    let source = wheel_fixture(8).replace(", disabled_reasons: [\"Requires a relay\"]", "");
    let mut ui = SceneBuilder::new(&source, [640, 600]).mount();
    let wheel = only(&ui, Finder::Role(SemanticsRole::Menu));
    let axis = |axis, value| InputEvent::GamepadAxis {
        seat: SEAT,
        axis,
        value,
    };
    for (direction, name) in [(1., "Action 0, Unavailable"), (-1., "Action 4")] {
        assert!(ui.tree.set_focus_in(ui.root(), wheel));
        ui.dispatch(axis(GamepadAxis::R2, 0.95));
        ui.dispatch(axis(GamepadAxis::RightStickX, direction));
        ui.pump(Duration::ZERO).unwrap();
        let sector = only(
            &ui,
            Finder::Label(name).and(Finder::Role(SemanticsRole::MenuItem)),
        );
        assert_eq!(
            ui.tree.state_attr(sector, "data-state"),
            Some("highlighted")
        );
        let needle = ui.tree.find_by_key(wheel, "radial-needle").unwrap();
        assert!(ui.tree.is_painted(needle));
        if direction > 0. {
            let label = ui.tree.find_by_key(wheel, "radial-hub-label").unwrap();
            assert_eq!(ui.tree.text_content(label).unwrap().as_str(), "Unavailable");
            ui.dispatch(InputEvent::Confirm {
                seat: SEAT,
                device: ActiveInputDevice::Gamepad,
            });
        } else {
            ui.dispatch(axis(GamepadAxis::RightStickX, 0.));
            ui.pump(Duration::ZERO).unwrap();
            assert!(!ui.tree.is_painted(needle));
        }
        ui.dispatch(axis(GamepadAxis::R2, 0.));
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.take_output().actions().is_empty());
        ui.dispatch(axis(GamepadAxis::RightStickX, 0.));
        ui.pump(Duration::from_millis(100)).unwrap();
    }
}

#[test]
fn story_chat_incoming_during_preedit_preserves_editor_draft_and_anchor() {
    let mut ui = mount_game_story("hud_kit_suite", (1024., 816.));
    let path = ui.store.path("hud.chat.messages");
    let messages = |count: u64| {
        UiValue::List(
            (1..=count)
                .map(|id| {
                    record([
                        ("id", id.into()),
                        ("author", "Iris".into()),
                        ("body", format!("Line {id}").into()),
                    ])
                })
                .collect(),
        )
    };
    assert!(ui.store.set(path, messages(17)));
    ui.pump_until_settled().unwrap();
    let editor = ui.tree.find_by_key(ui.root(), "hud-chat-input").unwrap();
    let log = ui.tree.find_by_key(ui.root(), "hud-chat-log").unwrap();
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    ui.dispatch(InputEvent::TextCommit("draft".into()));
    ui.pump(Duration::ZERO).unwrap();
    let mut scroll = fret_game::chat::ChatScrollState::new();
    scroll.reconcile_scroll(&mut ui.tree, log, true);
    assert!(ui.tree.set_scroll_offset(log, [0., 42.]));
    scroll.observe_scroll(&ui.tree, log, true);
    let anchor = scroll.anchor_message_id().cloned().unwrap();
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "你好".into(),
            selection_utf16: None
        })
        .consumed
    );
    ui.pump(Duration::ZERO).unwrap();
    let marked = ui.ime_query().unwrap().marked_range_utf16().unwrap();
    let before = ui.tree.text_content(editor).unwrap().as_str().to_owned();
    assert!(before.contains("draft"));
    scroll.observe_and_notify_incoming(&ui.tree, log, fret_base::RowKey::Uint(18), true);
    let [pinned, anchor_path, unread] =
        ["hud.chat.pinned", "hud.chat.anchor", "hud.chat.unread"].map(|name| ui.store.path(name));
    scroll
        .project(true)
        .publish_to_store(&mut ui.store, pinned, Some(anchor_path), unread);
    assert!(ui.store.set(path, messages(18)));
    ui.pump(Duration::ZERO).unwrap();
    scroll.reconcile_scroll(&mut ui.tree, log, true);
    assert_eq!(
        ui.tree.find_by_key(ui.root(), "hud-chat-input"),
        Some(editor)
    );
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(ui.ime_query().unwrap().marked_range_utf16(), Some(marked));
    assert_eq!(ui.tree.text_for_range_utf16(editor, marked), Some("你好"));
    assert_eq!(ui.tree.text_content(editor).unwrap().as_str(), before);
    assert_eq!(scroll.anchor_message_id(), Some(&anchor));
    assert_eq!(ui.tree.scroll_offset(log)[1], 42.);
    required_text(&ui, "1 new message");
}

#[test]
fn inventory_queue_matrix_blocks_duplicate_actions() {
    let source = r#"@fret(1)
import { InventoryGrid } from "@fret_ui/game"
action equip(RowKey)
export component Scene() {
    InventoryGrid(slot_views: [
        {item: {id: 1u64, label: "Ward"}, cooldown: 0.5, allow_cooldown_queue: true},
        {item: {id: 2u64, label: "Roll"}, cooldown: 0.5, allow_cooldown_queue: true},
        {item: {id: 3u64, label: "Run"}, cooldown: 0.5},
        {item: {id: 4u64, label: "Cast"}, cooldown: 0.0},
    ], slot_states: [{id: 1u64, queued: true}, {id: 2u64}, {id: 3u64}, {id: 4u64, queued: true}]) {
        on activate(id) => emit equip(id)
    }
}"#;
    let mut ui = SceneBuilder::new(source, [600, 260]).mount();
    for (label, badge, enabled) in [
        ("Ward, Queued", "Queued", false),
        ("Roll, Queue ready", "Queue ready", true),
        ("Run, Cooldown", "Cooldown", false),
        ("Cast", "", true),
    ] {
        let node = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        );
        assert_eq!(
            ui.tree
                .semantic_flags(node)
                .contains(fret_core::semantics::SemanticsFlags::DISABLED),
            !enabled
        );
        if !badge.is_empty() {
            required_text(&ui, badge);
        }
        let point = center(required_bounds(&ui, node));
        ui.dispatch(button(point, true));
        ui.dispatch(button(point, false));
        assert_eq!(ui.take_output().actions().len(), usize::from(enabled));
    }
}

#[test]
fn baseline_host_records_mount_and_reload_without_extension_fields() {
    let source = r#"@fret(1)
import "@fret_ui/game" as game
import "@fret_ui/hud_recipes" as hud
extern readonly hot: List<hud::HotbarSlot>
extern readonly cross: hud::CrossHotbarAction
extern readonly items: List<game::InventorySlot>
extern readonly views: List<game::InventorySlotView>
export component Scene() {
    col(w: 100%) {
        hud::Hotbar(slots: hot)
        hud::CrossHotbar(left: {north: cross})
        game::InventoryGrid(slots: items)
        game::InventoryGrid(slot_views: views)
    }
}"#;
    let mut store = DataStore::new();
    let item = |label: &str| {
        record([
            ("id", 1u64.into()),
            ("label", label.into()),
            ("quantity", 1i64.into()),
            ("rarity", 0u64.into()),
            ("disabled", false.into()),
        ])
    };
    let view = record([
        ("item", item("Ring")),
        ("show_rarity", false.into()),
        ("details", "".into()),
        ("cooldown", UiValue::F64(0.)),
        ("insufficient_resource", false.into()),
        ("allow_cooldown_queue", false.into()),
    ]);
    let hot = record([
        ("id", 1u64.into()),
        ("label", "Flare".into()),
        ("disabled", false.into()),
        ("cooldown", UiValue::F64(0.)),
        ("binding", "Q".into()),
        ("cooldown_text", UiValue::Null),
        ("count", UiValue::Null),
        ("insufficient_resource", false.into()),
    ]);
    let cross = record([
        ("id", 2u64.into()),
        ("label", "Swap".into()),
        ("cooldown", UiValue::F64(0.)),
        ("disabled", false.into()),
        ("insufficient_resource", false.into()),
    ]);
    for (name, value) in [
        ("hot", vec![hot].into()),
        ("cross", cross),
        ("items", vec![item("Helm")].into()),
        ("views", vec![view].into()),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value));
    }
    let mut ui = crate::package_fixtures::mount(source, "Scene", (800., 850.), CONTROL_TAGS, store);
    for reload in [false, true] {
        if reload {
            ui.reload(crate::package_fixtures::fixture(
                &source.replace("col(w: 100%)", "col(w: 100%, gap: 2dp)"),
            ))
            .unwrap();
        }
        ui.pump_until_settled().unwrap();
        for label in ["Helm", "Ring", "Flare", "Swap"] {
            required_text(&ui, label);
        }
    }
}

#[test]
fn fullscreen_hud_switches_resolved_legend_and_hotbar_together() {
    use fret_game::prompts::{GamepadGlyphStyle, SeatBindingMap, UnifiedBinding};
    let source = r#"@fret(1)
import { FullscreenHud } from "@fret_ui/stories/game/tactical_hud.fret"
import { PromptBinding, PromptDevice } from "@fret_ui/game"
import { HotbarSlot } from "@fret_ui/hud_recipes"
extern readonly device: PromptDevice
extern readonly slots: List<HotbarSlot>
extern readonly prompts: List<PromptBinding>
export component Scene() {
    FullscreenHud(prompt_device: device, slot_bindings: slots, prompt_bindings: prompts)
}"#;
    let mut map = SeatBindingMap::new();
    map.add_binding(
        UnifiedBinding::hotbar_slot(1u64, "Ward", "Q", "B")
            .with_touch("Swipe")
            .with_gamepad_override(GamepadGlyphStyle::Nintendo, "A"),
    );
    let mut store = DataStore::new();
    let [device, slots, prompts] = ["device", "slots", "prompts"].map(|name| store.path(name));
    map.project_seat(&fret_core::UiTree::new(), SEAT)
        .publish_to_store(&mut store, device, Some(slots), Some(prompts));
    let mut ui = SceneBuilder::new(source, [1280, 720]).store(store).mount();
    map.set_seat_gamepad_style(&mut ui.tree, SEAT, GamepadGlyphStyle::Nintendo);
    for (input, glyph) in [
        (ActiveInputDevice::Keyboard, "Q"),
        (ActiveInputDevice::Gamepad, "A"),
        (ActiveInputDevice::Touch, "Swipe"),
    ] {
        map.set_seat_device(&mut ui.tree, SEAT, input);
        map.project_seat(&ui.tree, SEAT).publish_to_store(
            &mut ui.store,
            device,
            Some(slots),
            Some(prompts),
        );
        ui.pump_until_settled().unwrap();
        assert_eq!(
            ui.tree
                .node_ids()
                .filter(|&node| ui
                    .tree
                    .text_content(node)
                    .is_some_and(|text| text.as_str() == glyph))
                .count(),
            2,
            "{input:?}"
        );
    }
}

#[test]
fn slot_parts_cue_and_dual_active_rails_are_observable() {
    let source = r#"@fret(1)
import { Hotbar, CrossHotbar, HudCueProfile, accessible } from "@fret_ui/hud_recipes"
export component Scene() {
    col(w: 100%) {
        Hotbar(current: 1u64, cue: HudCueProfile::Click, slots: [
            {id: 1u64, label: "Pulse", binding: "Q"},
            {id: 2u64, label: "Ward", binding: "W", cooldown: 0.4, cooldown_text: "4 s"}],
            slot_states: [{id: 1u64}, {id: 2u64, charges: 1, max_charges: 3, recharge: 0.5, queued: true}]) {
            override part label { color: #FFFFFF }
            override part charges { color: #FFFFFF }
            override part status { color: #FFFFFF }
            override part cooldown { bg: #334455 }
            override part recharge { bg: #445566 }
            override part art { opacity: 0.9 }
        }
        CrossHotbar(left: {north: {id: 3u64, label: "Jump"}}) {
            override part label { color: #FFFFFF }
            override part binding { color: #FFFFFF }
            override part charges { color: #FFFFFF }
            override part recharge { bg: #445566 }
            override part status { color: #FFFFFF }
            override part cooldown { bg: #334455 }
            override part art { opacity: 0.9 }
        }
    }
}"#;
    for (theme, ink) in [
        ("", fret_render::Color::from_srgb8(185, 233, 220, 255)),
        (" @theme(apply: accessible)", fret_render::Color::WHITE),
    ] {
        let source = source.replace("col(w: 100%) {", &format!("col(w: 100%){theme} {{"));
        let ui = SceneBuilder::new(&source, [800, 580]).mount();
        assert_eq!(
            ui.tree.style(required_text(&ui, "Q")).unwrap().text_color,
            ink
        );
        let ward = only(
            &ui,
            Finder::Label("Ward, Queued").and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(
            ui.tree
                .semantic_node(ward)
                .unwrap()
                .description
                .as_deref()
                .unwrap()
                .contains("4 s")
        );
        let [block, recharge] = ["slot-cooldown", "slot-recharge"].map(|key| {
            let rail = ui.tree.find_by_key(ward, key).unwrap();
            assert!(
                ui.tree
                    .children(rail)
                    .iter()
                    .any(|&id| ui.tree.is_painted(id) && required_bounds(&ui, id).width > 0.)
            );
            required_bounds(&ui, rail)
        });
        assert_eq!([block.height, recharge.height], [3., 2.]);
        assert!(block.intersection(recharge).is_none());
    }
}

#[test]
fn slot_layers_keep_interaction_on_the_same_button() {
    for (component, label, disabled, relay) in [
        (
            r#"hud::Hotbar(slots: [{id: 1u64, label: "One"}, {id: 2u64, label: "Two", disabled: true}])"#,
            "One",
            "Two, Disabled",
            "on activate(id) => emit used()",
        ),
        (
            r#"hud::CrossHotbar(left: {north: {id: 1u64, label: "One"}, west: {id: 2u64, label: "Two", disabled: true}})"#,
            "Y, LT, One",
            "X, LT, Two, Disabled",
            "on activate(trigger, id) => emit used()",
        ),
        (
            r#"game::InventorySlotCard(id: 1u64, label: "One")"#,
            "One",
            "Two, Disabled",
            "on activate => emit used()",
        ),
    ] {
        let mut reference = None;
        for layer in ["", "content", "face"] {
            let fill = if layer.is_empty() {
                String::new()
            } else {
                format!(r#"fill {layer} {{ text("•", selectable: false) }}"#)
            };
            let other = if component.starts_with("game") {
                format!(
                    r#"game::InventorySlotCard(id: 2u64, label: "Two", disabled: true) {{ {fill} {relay} }}"#
                )
            } else {
                String::new()
            };
            let source = format!(
                r#"@fret(1)
import "@fret_ui/game" as game
import "@fret_ui/hud_recipes" as hud
action used()
export component Scene() {{
    col(w: 100%) {{
        {component} {{ {fill} {relay} }}
        {other}
    }}
}}"#
            );
            let mut ui = SceneBuilder::new(&source, [700, 500]).mount();
            let find = |name| {
                only(
                    &ui,
                    Finder::Label(name).and(Finder::Role(SemanticsRole::Button)),
                )
            };
            let enabled = find(label);
            let blocked = find(disabled);
            let bounds = required_bounds(&ui, enabled);
            let id = ui.tree.occupant_id(enabled).unwrap();
            assert_eq!(
                *reference.get_or_insert(bounds),
                bounds,
                "{component} {layer}"
            );
            assert_eq!(ui.tree.hit_test(ui.root(), center(bounds)), Some(enabled));
            assert!(
                ui.tree
                    .semantic_flags(blocked)
                    .contains(fret_core::semantics::SemanticsFlags::DISABLED)
            );
            assert!(!ui.tree.set_focus_in(ui.root(), blocked));
            ui.dispatch(key_event(KeyCode::Tab));
            assert_eq!(ui.tree.focused(), Some(enabled));
            ui.dispatch(InputEvent::Confirm {
                seat: SEAT,
                device: ActiveInputDevice::Gamepad,
            });
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.occupant_id(enabled), Some(id));
            assert!(matches!(
                ui.take_output().actions(),
                [UiAction::Trigger { seat: SEAT, .. }]
            ));
        }
    }
}
