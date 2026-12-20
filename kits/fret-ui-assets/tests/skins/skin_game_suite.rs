use crate::craft_harness::{
    SceneBuilder, capture_fixture, only, publish_environment, record, required_bounds,
    required_text, surface_environment,
};

use std::time::Duration;

use fret_base::CONTROL_TAGS;
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, PointerId, SeatId,
    TransactionSink, UiAction,
    input::{GamepadAxis, PointerButton},
    layout::{Direction, ViewportMetrics},
    semantics::SemanticsRole,
};
use fret_data::{DataStore, SurfaceEnvironment, UiValue, patch::MountOptions};
use fret_game::inventory::{
    GridCell, InventoryGrid, InventoryMove, InventoryPlacement, InventoryRotation,
};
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
        MountOptions {
            input_roles,
            ..MountOptions::default()
        },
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
        let mut ui = mount_game_story(story, viewport.size.into());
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
                    cell.height > 54.0 && track.y + track.height <= cell.y + cell.height,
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
        ui.take_output().actions.as_slice(),
        [fret_core::UiAction::Trigger { action, payload: Some(fret_core::UiValue::U64(1)), .. }]
            if ui.store.action_interner().resolve(*action) == Some("activate")
    ));
    required_text(&ui, "Blade:");
    required_text(&ui, "Ward:Disabled");
}

const BLADE: u64 = 7;
const MEDKIT: u64 = 8;
const COLUMNS: usize = 5;
const ROWS: usize = 4;
const SEAT: SeatId = SeatId::PRIMARY;

fn cell(row: usize, column: usize) -> GridCell {
    GridCell { row, column }
}

fn cell_label(position: GridCell, item: Option<u64>) -> String {
    let name = match item {
        Some(BLADE) => "Relay blade",
        Some(MEDKIT) => "Medkit",
        _ => "Empty",
    };
    format!(
        "{name}, row {} column {}",
        position.row + 1,
        position.column + 1
    )
}

fn inventory_cell(ui: &FretTester, position: GridCell, item: Option<u64>) -> NodeId {
    only(
        ui,
        Finder::Role(SemanticsRole::GridCell).and(Finder::Label(&cell_label(position, item))),
    )
}

fn action_cell(value: &UiValue) -> GridCell {
    let UiValue::U64(key) = *value else {
        panic!("expected a cell key, got {value:?}")
    };
    let index = usize::try_from(key - 1).unwrap();
    cell(index / COLUMNS, index % COLUMNS)
}

fn contains_cell(placement: InventoryPlacement, position: GridCell) -> bool {
    let [width, height] = placement.footprint();
    let origin = placement.anchor;
    (origin.row..origin.row + height).contains(&position.row)
        && (origin.column..origin.column + width).contains(&position.column)
}

#[derive(Debug)]
struct InventoryServer {
    placement: InventoryPlacement,
    commits: Vec<InventoryMove>,
    attempts: usize,
    reject: bool,
}

impl TransactionSink<InventoryMove> for InventoryServer {
    type Receipt = InventoryMove;
    type Rejection = &'static str;

    fn apply(&mut self, proposal: InventoryMove) -> Result<Self::Receipt, Self::Rejection> {
        assert_eq!(proposal.item, BLADE);
        assert_eq!(proposal.from, self.placement);
        self.attempts += 1;
        if self.reject {
            return Err("Server rejected the move");
        }
        self.placement = proposal.to;
        self.commits.push(proposal);
        Ok(proposal)
    }
}

struct InventoryShowcase {
    ui: FretTester,
    inventory: InventoryGrid,
    server: InventoryServer,
    source: Option<(NodeId, GridCell)>,
    target: Option<GridCell>,
    status: &'static str,
}

impl InventoryShowcase {
    fn new() -> Self {
        let placement = InventoryPlacement::new(cell(0, 3), [2, 3]);
        let mut inventory = InventoryGrid::new(COLUMNS, ROWS).unwrap();
        inventory.set_item(BLADE, placement).unwrap();
        inventory
            .set_item(MEDKIT, InventoryPlacement::new(cell(2, 1), [1, 1]))
            .unwrap();
        assert!(inventory.set_cursor(cell(0, 4)));
        let mut showcase = Self {
            ui: mount_game_story("combat_and_rpg", (912.0, 860.0)),
            inventory,
            server: InventoryServer {
                placement,
                commits: Vec::new(),
                attempts: 0,
                reject: false,
            },
            source: None,
            target: None,
            status: "",
        };
        showcase.publish();
        showcase
    }

    fn publish(&mut self) {
        let preview = self.inventory.preview();
        let selected = preview
            .map(|draft| draft.item)
            .or_else(|| self.inventory.occupant(self.inventory.cursor()));
        let cells = (0..ROWS * COLUMNS)
            .map(|index| {
                let position = cell(index / COLUMNS, index % COLUMNS);
                let occupant = self.inventory.occupant(position);
                let anchor = occupant
                    .and_then(|id| self.inventory.placement(id))
                    .map(|item| item.anchor);
                let in_preview =
                    preview.is_some_and(|draft| contains_cell(draft.placement, position));
                let blocked = in_preview
                    && occupant.is_some_and(|id| Some(id) != preview.map(|draft| draft.item));
                record([
                    ("id", u64::try_from(index + 1).unwrap().into()),
                    ("label", cell_label(position, occupant).into()),
                    ("occupant", occupant.map_or(UiValue::Null, UiValue::U64)),
                    ("item_anchor", (anchor == Some(position)).into()),
                    ("preview", in_preview.into()),
                    ("conflict", blocked.into()),
                ])
            })
            .collect::<Vec<_>>();
        let view = self.ui.store.path("combat.inventory.view");
        let _ = self.ui.store.set(
            view,
            record([
                ("cells", UiValue::List(cells.into())),
                ("selected", selected.map_or(UiValue::Null, UiValue::U64)),
                ("picked", preview.is_some().into()),
                (
                    "conflict",
                    preview.is_some_and(|draft| draft.fit.is_err()).into(),
                ),
                ("status", self.status.into()),
            ]),
        );
        self.ui.pump(Duration::ZERO).unwrap();
    }

    fn input(&mut self, event: InputEvent) {
        let response = self.ui.dispatch(event.clone());
        let mut restore = None;
        let mut changed = false;
        for action in self.ui.take_output().actions {
            let UiAction::Trigger {
                action,
                source,
                payload,
                seat,
                ..
            } = action
            else {
                continue;
            };
            assert_eq!(seat, SEAT);
            match self.ui.store.action_interner().resolve(action).unwrap() {
                "combat.inventory.pickup" => {
                    let from = action_cell(payload.as_ref().unwrap());
                    self.inventory.set_cursor_for_seat(seat, from);
                    assert!(self.inventory.pick_in(&self.ui.tree, seat));
                    self.source = Some((source, from));
                    self.status = "Relay blade picked up";
                }
                "combat.inventory.preview" | "combat.inventory.transfer" => {
                    let UiValue::Object(intent) = payload.unwrap() else {
                        panic!("missing transfer intent")
                    };
                    assert_eq!(action_cell(&intent["from"]), self.source.unwrap().1);
                    let to = action_cell(&intent["to"]);
                    if self.target != Some(to) {
                        self.inventory.set_cursor_for_seat(seat, to);
                        self.target = Some(to);
                    }
                    self.status = if self.inventory.preview().unwrap().fit.is_ok() {
                        "Ready to place"
                    } else {
                        "Placement blocked"
                    };
                    if self.ui.store.action_interner().resolve(action)
                        == Some("combat.inventory.transfer")
                    {
                        self.status = match self.inventory.place_in(&self.ui.tree, &mut self.server)
                        {
                            Ok(Some(_)) => "Relay blade moved",
                            Err(fret_game::inventory::InventoryPlaceError::HostRejected(
                                reason,
                            )) => {
                                restore = self.source.map(|(node, _)| node);
                                reason
                            }
                            other => panic!("unexpected move outcome {other:?}"),
                        };
                        self.source = None;
                        self.target = None;
                    }
                }
                "combat.inventory.cancel" => {
                    let (node, from) = self.source.take().unwrap();
                    assert_eq!(action_cell(payload.as_ref().unwrap()), from);
                    assert!(self.inventory.cancel());
                    self.target = None;
                    self.status = "Transfer cancelled";
                    restore = Some(node);
                }
                "combat.inventory.rotate" if self.inventory.rotate() => {
                    self.status = "Relay blade rotated";
                }
                _ => continue,
            }
            changed = true;
        }
        // The host routes the held item's rotation shortcuts through InventoryGrid.
        let rotation_shortcut = match &event {
            InputEvent::KeyDown { stroke, .. } => {
                matches!(&stroke.key, KeyCode::Character(key) if key.eq_ignore_ascii_case("r"))
            }
            InputEvent::GamepadButton { button, .. } => *button == KeyCode::GamepadWest,
            _ => false,
        };
        if !response.consumed
            && rotation_shortcut
            && self.source.is_some()
            && self
                .inventory
                .handle_input_in(&self.ui.tree, &event, &mut self.server)
                .unwrap()
        {
            self.status = "Relay blade rotated";
            changed = true;
        }
        if changed {
            self.publish();
        }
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
        let initial = demo.server.placement;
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

        for attempt in 0..3 {
            assert!(demo.ui.tree.set_focus_in(demo.ui.root(), source));
            if matches!(device, InventoryInput::Mouse) {
                demo.input(button(origin, true));
                demo.input(button(origin, false));
            } else {
                demo.input(confirm());
            }
            let pickup = demo.inventory.preview().unwrap_or_else(|| {
                panic!(
                    "{device:?} attempt {attempt}: missing pickup at {origin:?}, hit {:?}, focused {:?}, captured {:?}",
                    demo.ui.tree.hit_test(demo.ui.root(), origin),
                    demo.ui.tree.focused(),
                    demo.ui.tree.pointer_capture(PointerId::Mouse),
                )
            });
            assert_eq!(pickup.placement, initial);
            demo.input(rotate());
            let wall_kick = demo.inventory.preview().unwrap().placement;
            assert_eq!(wall_kick.anchor, cell(0, 2), "{device:?}");
            assert_eq!(wall_kick.footprint(), [3, 2]);
            assert_eq!(wall_kick.rotation, InventoryRotation::Deg90);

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
                demo.inventory.preview().unwrap().placement.anchor,
                target_cell
            );
            assert!(demo.inventory.preview().unwrap().fit.is_err());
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
                assert_eq!(demo.server.attempts, 0);
            } else {
                let clear = cell(0, 1);
                let clear_node = inventory_cell(&demo.ui, clear, None);
                let point = center(required_bounds(&demo.ui, clear_node));
                if matches!(device, InventoryInput::Mouse) {
                    demo.input(point_at(point, destination));
                } else {
                    demo.input(navigate(NavDirection::Up));
                }
                assert!(demo.inventory.preview().unwrap().fit.is_ok());
                demo.server.reject = attempt == 1;
                demo.input(if matches!(device, InventoryInput::Mouse) {
                    button(point, false)
                } else {
                    confirm()
                });
                assert_eq!(demo.server.attempts, attempt);
            }
            assert_eq!(demo.inventory.preview(), None);
            assert!(demo.ui.tree.pointer_capture(PointerId::Mouse).is_none());
            if attempt < 2 {
                assert_eq!(demo.ui.tree.focused(), Some(source), "{device:?}");
                assert_eq!(demo.inventory.cursor(), source_cell);
                assert_eq!(demo.inventory.placement(BLADE), Some(initial));
                assert!(demo.server.commits.is_empty());
                assert!(
                    demo.ui
                        .tree
                        .semantic_flags(only(&demo.ui, Finder::Label("Relay blade")))
                        .contains(fret_core::semantics::SemanticsFlags::SELECTED)
                );
            }
        }
        let [proposal] = demo.server.commits.as_slice() else {
            panic!("expected one commit")
        };
        assert_eq!(proposal.from, initial);
        assert_eq!(proposal.to.anchor, cell(0, 1));
        assert_eq!(proposal.to.footprint(), [3, 2]);
        assert_eq!(demo.inventory.placement(BLADE), Some(proposal.to));
        assert_eq!(demo.inventory.occupant(source_cell), None);
        assert_eq!(demo.inventory.occupant(cell(1, 3)), Some(BLADE));
        assert_eq!(inventory_cell(&demo.ui, source_cell, None), source);
        assert_eq!(demo.inventory.occupant(cell(2, 1)), Some(MEDKIT));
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
        RadialWheel(items: [{items}], short_labels: [{short_labels}], disabled_reasons: ["Requires a relay"], anchor: .center, drag_through: true, confirm_radius: 64) {{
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
            let needle = ui.tree.find_by_key(east, "radial-needle").unwrap();
            let hub = ui.tree.find_by_key(east, "radial-hub").unwrap();
            let explanation = ui.tree.find_by_key(hub, "radial-hub-label").unwrap();
            let hint = ui.tree.find_by_key(east, "radial-cancel-hint").unwrap();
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
            assert!(ui.take_output().actions.is_empty());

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
            assert!(ui.take_output().actions.is_empty());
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
            assert!(ui.take_output().actions.is_empty());
            ui.dispatch(button(blocked, false));
            assert!(ui.take_output().actions.is_empty());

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
            assert!(ui.take_output().actions.is_empty());
            assert_eq!(ui.tree.state_attr(ready, "data-state"), Some("highlighted"));
            assert_ne!(ui.tree.style(ready).unwrap().background, ready_bg);
            ui.dispatch(point_at(after, before));
            assert!(matches!(ui.take_output().actions.as_slice(),
                [UiAction::Trigger { action, payload: Some(UiValue::Str(key)), .. }]
                    if ui.store.action_interner().resolve(*action) == Some("chosen") && key.as_ref() == "1"));
            ui.dispatch(button(after, false));
            assert!(ui.take_output().actions.is_empty());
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
