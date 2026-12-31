//! Host adapter for the official combat-and-RPG story. Mount before the first flush,
//! then route each input and its emitted actions before the next flush.
use super::{GridCell, InventoryGrid, InventoryMove, InventoryPlaceError, InventoryPlacement};
use fret_core::{InputEvent, KeyCode, NodeId, SeatId, TransactionSink, UiAction, UiTree, UiValue};
use fret_data::DataStore;
use smol_str::SmolStr;
use std::sync::Arc;

fn record<const N: usize>(fields: [(&str, UiValue); N]) -> UiValue {
    UiValue::Object(Arc::new(
        fields
            .into_iter()
            .map(|(key, value)| (SmolStr::new(key), value))
            .collect(),
    ))
}

const BLADE: u64 = 7;
const MEDKIT: u64 = 8;
const COLUMNS: usize = 5;
const ROWS: usize = 4;

fn cell(row: usize, column: usize) -> GridCell {
    GridCell { row, column }
}

/// Builds the showcase cell's spoken item name and grid coordinates.
pub fn cell_label(position: GridCell, item: Option<u64>) -> String {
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

fn action_cell(value: &UiValue) -> Option<GridCell> {
    let UiValue::U64(key) = *value else {
        return None;
    };
    let index = usize::try_from(key.checked_sub(1)?).ok()?;
    (index < ROWS * COLUMNS).then(|| cell(index / COLUMNS, index % COLUMNS))
}

fn contains_cell(placement: InventoryPlacement, position: GridCell) -> bool {
    let [width, height] = placement.footprint();
    let origin = placement.anchor;
    (origin.row..origin.row + height).contains(&position.row)
        && (origin.column..origin.column + width).contains(&position.column)
}

#[derive(Debug)]
struct InventoryServer {
    placements: [(u64, InventoryPlacement); 2],
    commits: Vec<InventoryMove>,
    attempts: usize,
    reject: bool,
}

impl TransactionSink<InventoryMove> for InventoryServer {
    type Receipt = InventoryMove;
    type Rejection = &'static str;

    fn apply(&mut self, proposal: InventoryMove) -> Result<Self::Receipt, Self::Rejection> {
        let Some((_, placement)) = self
            .placements
            .iter_mut()
            .find(|(id, _)| *id == proposal.item)
        else {
            return Err("Unknown item");
        };
        if proposal.from != *placement {
            return Err("Stale inventory move");
        }
        self.attempts += 1;
        if self.reject {
            return Err("Server rejected the move");
        }
        *placement = proposal.to;
        self.commits.push(proposal);
        Ok(proposal)
    }
}

/// Interactive inventory example with a simulated host for accepting or rejecting moves.
#[derive(Debug)]
pub struct InventoryShowcase {
    seat: SeatId,
    inventory: InventoryGrid,
    server: InventoryServer,
    source: Option<(NodeId, GridCell)>,
    target: Option<GridCell>,
    status: &'static str,
}

impl InventoryShowcase {
    /// Seeds the example grid for one seat and publishes its initial state.
    pub fn mount(store: &mut DataStore, seat: SeatId) -> Self {
        let placements = [
            (BLADE, InventoryPlacement::new(cell(0, 3), [2, 3])),
            (MEDKIT, InventoryPlacement::new(cell(2, 1), [1, 1])),
        ];
        let mut inventory = InventoryGrid::new(COLUMNS, ROWS).expect("fixed showcase dimensions");
        for (item, placement) in placements {
            inventory
                .set_item(item, placement)
                .expect("disjoint showcase placements");
        }
        inventory.set_cursor_for_seat(seat, cell(0, 4));
        let showcase = Self {
            seat,
            inventory,
            server: InventoryServer {
                placements,
                commits: Vec::new(),
                attempts: 0,
                reject: false,
            },
            source: None,
            target: None,
            status: "",
        };
        showcase.publish(store);
        showcase
    }

    /// Borrows the live example grid for inspecting placement and cursor state.
    pub fn grid(&self) -> &InventoryGrid {
        &self.inventory
    }
    /// Returns moves accepted by the simulated host in submission order.
    pub fn commits(&self) -> &[InventoryMove] {
        &self.server.commits
    }
    /// Counts submissions to the simulated host, including rejected moves.
    pub fn attempts(&self) -> usize {
        self.server.attempts
    }
    /// Controls whether the simulated host refuses subsequent moves.
    pub fn set_reject_moves(&mut self, reject: bool) {
        self.server.reject = reject;
    }

    /// Refreshes cell, preview and status data for the authored showcase.
    pub fn publish(&self, store: &mut DataStore) {
        let preview = self.inventory.preview();
        let selected = preview.map(|draft| draft.item).or_else(|| {
            self.inventory
                .occupant(self.inventory.cursor_for_seat(self.seat))
        });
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
        let view = store.path("combat.inventory.view");
        let _ = store.set(
            view,
            record([
                ("cells", UiValue::List(cells.into())),
                ("selected", selected.map_or(UiValue::Null, UiValue::U64)),
                ("picked", preview.is_some().into()),
                (
                    "conflict",
                    preview.is_some_and(|draft| draft.fit.is_err()).into(),
                ),
                (
                    "target",
                    self.target.map_or(UiValue::Null, |cell| {
                        UiValue::U64((cell.row * COLUMNS + cell.column + 1) as u64)
                    }),
                ),
                ("status", self.status.into()),
            ]),
        );
    }

    /// Return the focus target to restore after the host has flushed the view.
    pub fn route(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        actions: &[UiAction],
    ) -> Option<NodeId> {
        let mut restore = None;
        let mut changed = self.inventory.refresh(tree);
        if changed {
            self.source = None;
            self.target = None;
            self.status = "Transfer cancelled";
        }
        for action in actions {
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
            if *seat != self.seat {
                continue;
            }
            match store.action_interner().resolve(*action) {
                Some("combat.inventory.pickup") if self.source.is_none() => {
                    let Some(from) = payload.as_ref().and_then(action_cell) else {
                        continue;
                    };
                    self.inventory.set_cursor_for_seat(*seat, from);
                    if !self.inventory.pick_in(tree, *seat) {
                        continue;
                    }
                    self.source = Some((*source, from));
                    self.status = "Item picked up";
                }
                Some(name @ ("combat.inventory.preview" | "combat.inventory.transfer")) => {
                    let Some(UiValue::Object(intent)) = payload else {
                        continue;
                    };
                    let Some((node, from)) = self.source else {
                        continue;
                    };
                    if intent.get("from").and_then(action_cell) != Some(from) {
                        continue;
                    }
                    let to = intent.get("to").and_then(action_cell);
                    if let Some(cell) = to
                        && self.target != to
                    {
                        self.inventory.set_cursor_for_seat(*seat, cell);
                    }
                    self.target = to;
                    let valid = to.is_some()
                        && self
                            .inventory
                            .preview()
                            .is_some_and(|draft| draft.fit.is_ok());
                    self.status = if valid {
                        "Ready to place"
                    } else {
                        "Placement blocked"
                    };
                    if name == "combat.inventory.transfer" {
                        let outcome =
                            valid.then(|| self.inventory.place_in(tree, &mut self.server));
                        self.status = match outcome {
                            Some(Ok(Some(_))) => "Item moved",
                            other => {
                                self.inventory.cancel();
                                restore = Some(node);
                                match other {
                                    Some(Err(InventoryPlaceError::HostRejected(reason))) => reason,
                                    Some(Ok(None)) => "Item unchanged",
                                    _ => "Placement blocked",
                                }
                            }
                        };
                        self.source = None;
                        self.target = None;
                    }
                }
                Some("combat.inventory.cancel") => {
                    let Some((node, from)) = self.source else {
                        continue;
                    };
                    if payload.as_ref().and_then(action_cell) != Some(from) {
                        continue;
                    }
                    self.source = None;
                    self.inventory.cancel();
                    self.target = None;
                    self.status = "Transfer cancelled";
                    restore = Some(node);
                }
                Some("combat.inventory.rotate") if self.inventory.rotate() => {
                    self.status = "Item rotated"
                }
                _ => continue,
            }
            changed = true;
        }
        if changed {
            self.publish(store);
        }
        restore
    }

    /// Handle unconsumed rotation shortcuts while a local grab is active.
    pub fn shortcut(&mut self, tree: &UiTree, store: &mut DataStore, event: &InputEvent) -> bool {
        let rotation_shortcut = match event {
            InputEvent::KeyDown { stroke, .. } => {
                matches!(&stroke.key, KeyCode::Character(key) if key.eq_ignore_ascii_case("r"))
            }
            InputEvent::GamepadButton {
                seat,
                button,
                pressed,
                repeat,
            } => *seat == self.seat && *button == KeyCode::GamepadWest && *pressed && !repeat,
            _ => false,
        };
        if rotation_shortcut
            && self.source.is_some()
            && self
                .inventory
                .handle_input_in(tree, event, &mut self.server)
                .unwrap_or(false)
        {
            self.status = "Item rotated";
            self.publish(store);
            return true;
        }
        false
    }
}
