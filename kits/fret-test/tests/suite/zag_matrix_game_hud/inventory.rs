//! Typed transfer keys, input ownership, and spatial inventory receipts.

use fret_a11y::accesskit::{Action, Role};
use fret_base::RowKey;
use fret_core::semantics::SemanticsRole;
use fret_core::{CursorIcon, TransactionSink, layout::Direction};
use fret_game::inventory::{
    GridCell, InventoryGrid, InventoryMove, InventoryPlaceError, InventoryPlacement,
};
use fret_render::BorderStyle;

use super::{
    AccessKitFrame, ActionResult, DOWN, FretTester, KeyCode, NavDirection, NodeId, P1, P2,
    PointerId, PointerPhase, UP, UiValue, cancel, center, confirm, focus, key, labelled,
    labelled_role, mount, navigate, node, present, record, set, silent, store, take_trigger,
};

const SIZE: (f32, f32) = (480.0, 260.0);
const OFFICIAL: &str = r#"@fret(1)

import { InventoryTransfer, TransferIntent, TransferSlotItem } from "@fret_ui/hud_recipes"

import { InventorySlotCard } from "@fret_ui/game"

extern slots: List<TransferSlotItem>

extern accepted: Bool

action picked(RowKey)

action moved(TransferIntent)

action cancelled(RowKey)

export component Scene() {
    col(w: 100%, h: 100%, align_x: .start, gap: 12px, pad: 12px) {
        InventoryTransfer(slots: slots, wrap: false, label: "Inventory transfer") {
            on pickup(id) => emit picked(id)
            on transfer(move) => emit moved(move)
            on cancel(id) => emit cancelled(id)
        }
        InventorySlotCard(label: "Equipped shield", quantity: 2, selected: accepted)
    }
}
"#;

fn slots(include_source: bool) -> UiValue {
    let mut items = Vec::new();
    if include_source {
        items.push(record([
            ("id", UiValue::U64(7)),
            ("label", "Source slot".into()),
        ]));
    }
    items.push(record([
        ("id", 8_u64.into()),
        ("label", "Target slot".into()),
    ]));
    UiValue::List(items.into_iter().collect())
}

fn inventory() -> FretTester {
    mount(
        OFFICIAL,
        store([("slots", slots(true)), ("accepted", false.into())]),
        SIZE,
        Default::default(),
    )
}

fn transfer(from: UiValue, to: UiValue) -> Option<UiValue> {
    Some(record([("from", from), ("to", to)]))
}

fn picked(ui: &FretTester, root: NodeId) -> Option<&RowKey> {
    ui.base
        .slot_transfer_picked_row_key(ui.base.control(root).unwrap())
}

fn begin_drag(ui: &mut FretTester, from: [f32; 2]) {
    ui.dispatch(DOWN.at(PointerId::Mouse, from));
    silent(ui);
    let dx = ui.tree.gesture_slop(PointerId::Mouse) + 1.;
    ui.dispatch(PointerPhase::Move([dx, 0.]).at(PointerId::Mouse, [from[0] + dx, from[1]]));
}

#[test]
fn wrapped_grid_rows_match_keyboard_navigation_in_both_directions() {
    let source = r#"@fret(1)
import { InventoryTransfer } from "@fret_ui/hud_recipes"
export component Scene() {
    InventoryTransfer(w: 168dp, slots: [
        {id: 1u64, label: "A"}, {id: 2u64, label: "B"},
        {id: 3u64, label: "C"}, {id: 4u64, label: "D"},
        {id: 5u64, label: "E"}
    ])
}"#;
    let mut ui = mount(source, store([]), SIZE, Default::default());
    for direction in [Direction::Ltr, Direction::Rtl] {
        ui.store.set_system_locale(
            Some(if direction == Direction::Rtl {
                "ar"
            } else {
                "en"
            }),
            direction,
        );
        present(&mut ui);
        let grid = labelled_role(&ui, "Inventory", SemanticsRole::Grid);
        let cells = ["A", "B", "C", "D", "E"]
            .map(|label| labelled_role(&ui, label, SemanticsRole::GridCell));
        let frame = AccessKitFrame::new(&ui);
        let grid = frame.node(grid);
        assert_eq!((grid.row_count(), grid.column_count()), (Some(3), Some(2)));
        assert_eq!(grid.children().len(), 3);
        for (id, cells) in grid.children().iter().zip(cells.chunks(2)) {
            let row = &frame
                .update
                .nodes
                .iter()
                .find(|(key, _)| key == id)
                .unwrap()
                .1;
            assert_eq!(row.role(), Role::Row);
            assert_eq!(
                row.children(),
                cells
                    .iter()
                    .map(|&cell| frame.address(cell))
                    .collect::<Vec<_>>()
            );
        }
        focus(&mut ui, P1, cells[1]);
        for target in [cells[3], cells[4], cells[0]] {
            key(&mut ui, KeyCode::Arrow(NavDirection::Down));
            assert_eq!(ui.tree.focused(), Some(target));
        }
    }
}

#[test]
fn pointer_transfer_preserves_typed_keys_and_commits_only_on_release() {
    let mut ui = inventory();
    let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
    let dest = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
    let controller = labelled(&ui, "Inventory transfer");
    let equipped = labelled_role(&ui, "Equipped shield", SemanticsRole::Button);
    let a11y = AccessKitFrame::new(&ui);
    assert_eq!(a11y.node(source).role(), Role::GridCell);
    assert_eq!(a11y.node(dest).role(), Role::GridCell);
    let grid = a11y.node(controller);
    assert_eq!(grid.role(), Role::Grid);
    assert_eq!(grid.row_count(), Some(1));
    let [row] = grid.children() else {
        panic!("expected a single grid row")
    };
    let row = &a11y
        .update
        .nodes
        .iter()
        .find(|(id, _)| id == row)
        .unwrap()
        .1;
    assert_eq!(row.role(), Role::Row);
    assert_eq!(row.children(), &[a11y.address(source), a11y.address(dest)]);
    assert_eq!(a11y.node(source).is_selected(), Some(false));
    assert_ne!(a11y.address(source), a11y.address(dest));

    let [from, to] = [source, dest].map(|node| center(&ui, node));
    begin_drag(&mut ui, from);
    assert_eq!(picked(&ui, controller), Some(&RowKey::Uint(7)));
    assert_eq!(ui.tree.state_attr(source, "data-picked"), Some("true"));
    assert_eq!(
        AccessKitFrame::new(&ui).node(source).is_selected(),
        Some(true)
    );
    take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));
    ui.dispatch(PointerPhase::Move([to[0] - from[0], 0.0]).at(PointerId::Mouse, to));
    present(&mut ui);
    assert_eq!(ui.tree.state_attr(dest, "data-drop-target"), Some("true"));
    assert_eq!(AccessKitFrame::new(&ui).node(equipped).is_selected(), None);
    silent(&mut ui);

    ui.dispatch(UP.at(PointerId::Mouse, to));
    take_trigger(
        &mut ui,
        "moved",
        P1,
        transfer(UiValue::U64(7), 8_u64.into()),
    );
    assert_eq!(picked(&ui, controller), None);
    assert_eq!(ui.tree.state_attr(dest, "data-drop-target"), None);
    set(&mut ui, "accepted", true);
    present(&mut ui);
    assert_eq!(
        AccessKitFrame::new(&ui).node(equipped).is_selected(),
        Some(true)
    );
    ui.dispatch(UP.at(PointerId::Mouse, to));
    silent(&mut ui);
}

#[test]
fn keyboard_transfer_tracks_rtl_coordinates_and_escape_cancels_the_text_key() {
    let mut ui = inventory();
    ui.store.set_system_locale(Some("ar"), Direction::Rtl);
    present(&mut ui);
    let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
    let dest = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
    assert!(center(&ui, dest)[0] < center(&ui, source)[0]);
    focus(&mut ui, P1, source);
    key(&mut ui, KeyCode::Space);
    take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));
    key(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert_eq!(ui.tree.focused(), Some(dest));
    assert_eq!(ui.tree.state_attr(dest, "data-drop-target"), Some("true"));
    key(&mut ui, KeyCode::Enter);
    take_trigger(
        &mut ui,
        "moved",
        P1,
        transfer(UiValue::U64(7), 8_u64.into()),
    );

    key(&mut ui, KeyCode::Enter);
    let controller = labelled(&ui, "Inventory transfer");
    assert_eq!(picked(&ui, controller), Some(&RowKey::Uint(8)));
    take_trigger(&mut ui, "picked", P1, Some(8_u64.into()));
    key(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(source));
    key(&mut ui, KeyCode::Escape);
    take_trigger(&mut ui, "cancelled", P1, Some(8_u64.into()));
    assert_eq!(ui.tree.state_attr(source, "data-drop-target"), None);
    assert_eq!(ui.tree.state_attr(dest, "data-picked"), None);
}

#[test]
fn second_seat_owns_its_pick_and_drop_while_primary_keeps_its_own_focus() {
    let mut ui = inventory();
    let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
    let dest = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
    let controller = labelled(&ui, "Inventory transfer");
    focus(&mut ui, P2, source);
    focus(&mut ui, P1, source);
    confirm(&mut ui, P2);
    take_trigger(&mut ui, "picked", P2, Some(UiValue::U64(7)));
    navigate(&mut ui, P1, NavDirection::Right);
    assert_eq!(ui.tree.focused_for_seat(P1), Some(dest));
    assert_eq!(ui.tree.focused_for_seat(P2), Some(source));
    assert_eq!(ui.tree.state_attr(dest, "data-drop-target"), None);
    confirm(&mut ui, P1);
    cancel(&mut ui, P1);
    silent(&mut ui);
    assert_eq!(picked(&ui, controller), Some(&RowKey::Uint(7)));
    focus(&mut ui, P1, source);

    navigate(&mut ui, P2, NavDirection::Right);
    assert_eq!(ui.tree.focused_for_seat(P2), Some(dest));
    assert_eq!(ui.tree.state_attr(dest, "data-drop-target"), Some("true"));
    confirm(&mut ui, P2);
    take_trigger(
        &mut ui,
        "moved",
        P2,
        transfer(UiValue::U64(7), 8_u64.into()),
    );
    assert_eq!(ui.tree.focused_for_seat(P1), Some(source));
    assert_eq!(picked(&ui, controller), None);
}

#[test]
fn deleted_source_cancels_once_even_when_the_pointer_releases_over_a_live_slot() {
    let mut ui = inventory();
    let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
    let dest = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
    let controller = labelled(&ui, "Inventory transfer");
    let from = center(&ui, source);
    let occupant = ui.tree.occupant_id(source).unwrap();
    begin_drag(&mut ui, from);
    take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));
    set(&mut ui, "slots", slots(false));
    present(&mut ui);
    assert!(!occupant.is_live_in(&ui.tree));
    assert_eq!(
        labelled_role(&ui, "Target slot", SemanticsRole::GridCell),
        dest
    );
    assert_eq!(picked(&ui, controller), None);
    take_trigger(&mut ui, "cancelled", P1, Some(UiValue::U64(7)));
    let to = center(&ui, dest);
    ui.dispatch(UP.at(PointerId::Mouse, to));
    silent(&mut ui);
    fret_test::assert_retained_topology(&ui.tree);
}

#[test]
fn recycled_source_retires_its_accesskit_identity_and_cannot_be_dropped() {
    let mut ui = inventory();
    let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
    let dest = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
    let controller = labelled(&ui, "Inventory transfer");
    let initial = AccessKitFrame::new(&ui);
    initial.click(&mut ui, source);
    take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));

    let occupant = ui.tree.occupant_id(source).unwrap();
    assert!(ui.tree.retire_occupant(source).is_some());
    assert!(!occupant.is_live_in(&ui.tree));
    assert_eq!(
        labelled_role(&ui, "Source slot", SemanticsRole::GridCell),
        source
    );
    assert_eq!(
        initial.request(&mut ui, source, Action::Click),
        ActionResult::Ignored
    );
    initial.click(&mut ui, dest);
    take_trigger(&mut ui, "cancelled", P1, Some(UiValue::U64(7)));
    assert_eq!(picked(&ui, controller), None);
    silent(&mut ui);
}

const OFFICIAL_PREVIEW: &str = r#"@fret(1)

import { InventoryTransfer, TransferIntent, TransferSlotItem } from "@fret_ui/hud_recipes"

extern slots: List<TransferSlotItem>

extern enabled: Bool

extern preview_blocked: Bool

extern drop_blocked: Bool

action picked(RowKey)

action previewed(TransferIntent)

action moved(TransferIntent)

action cancelled(RowKey)

export component Scene() {
    col(w: 100%, h: 100%, pad: 12px, gap: 12px, align_x: .start) {
        InventoryTransfer(
            slots: slots,
            label: "Inventory transfer",
            wrap: false,
            enabled: enabled,
            preview_rejected: preview_blocked,
            drop_rejected: drop_blocked,
        ) {
            on pickup(id) => emit picked(id)
            on preview(proposal) => emit previewed(proposal)
            on transfer(move) => emit moved(move)
            on cancel(id) => emit cancelled(id)
        }
        button(a11y_label: "Done", key: "done", h: 28px)
    }
}
"#;

fn inventory_with_preview() -> FretTester {
    mount(
        OFFICIAL_PREVIEW,
        store([
            ("slots", slots(true)),
            ("enabled", true.into()),
            ("preview_blocked", false.into()),
            ("drop_blocked", false.into()),
        ]),
        SIZE,
        Default::default(),
    )
}

#[test]
fn official_inventory_hot_disable_cancels_the_pick_and_blocks_slot_input() {
    let mut ui = inventory_with_preview();
    let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
    let target = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
    let root = labelled(&ui, "Inventory transfer");
    let [from, to] = [source, target].map(|node| center(&ui, node));
    assert!(
        AccessKitFrame::new(&ui)
            .node(source)
            .supports_action(Action::Click)
    );
    begin_drag(&mut ui, from);
    take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));
    assert_eq!(picked(&ui, root), Some(&RowKey::Uint(7)));

    set(&mut ui, "enabled", false);
    present(&mut ui);
    take_trigger(&mut ui, "cancelled", P1, Some(UiValue::U64(7)));
    assert_eq!(picked(&ui, root), None);
    assert_eq!(ui.tree.pointer_capture(PointerId::Mouse), None);
    let access = AccessKitFrame::new(&ui);
    for slot in [source, target] {
        let semantic = access.node(slot);
        assert_eq!(semantic.role(), Role::GridCell);
        assert!(semantic.is_disabled());
        assert!(!semantic.supports_action(Action::Click));
        assert_eq!(
            access.request(&mut ui, slot, Action::Click),
            ActionResult::Ignored
        );
        assert_eq!(ui.tree.state_attr(slot, "data-picked"), None);
        let style = ui.tree.style(slot).unwrap();
        assert!(style.border_width > 0.0);
        assert_eq!(
            style.decoration.unwrap_or_default().border_style,
            BorderStyle::Solid
        );
    }
    ui.dispatch(UP.at(PointerId::Mouse, to));
    ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, to));
    assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), CursorIcon::Default);
    ui.dispatch(DOWN.at(PointerId::Mouse, to));
    ui.dispatch(UP.at(PointerId::Mouse, to));
    key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(node(&ui, "done")));
    key(&mut ui, KeyCode::Enter);
    assert_eq!(picked(&ui, root), None);
    silent(&mut ui);
}

#[test]
fn official_rtl_inventory_rejection_marks_the_target_and_retries_by_pointer_and_keyboard() {
    for (pointer, veto, attr) in [
        (true, "preview_blocked", "data-preview-rejected"),
        (false, "preview_blocked", "data-preview-rejected"),
        (true, "drop_blocked", "data-drop-rejected"),
        (false, "drop_blocked", "data-drop-rejected"),
    ] {
        let mut ui = inventory_with_preview();
        ui.store.set_system_locale(Some("ar"), Direction::Rtl);
        present(&mut ui);
        let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
        let target = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
        let root = labelled(&ui, "Inventory transfer");
        let [from, to] = [source, target].map(|node| center(&ui, node));
        assert!(to[0] < from[0]);
        let begin = |ui: &mut FretTester| {
            if pointer {
                begin_drag(ui, from);
            } else {
                assert_eq!(ui.tree.focused(), Some(source));
                key(ui, KeyCode::Space);
            }
            take_trigger(ui, "picked", P1, Some(UiValue::U64(7)));
            if pointer {
                ui.dispatch(PointerPhase::Move([to[0] - from[0], 0.0]).at(PointerId::Mouse, to));
            } else {
                key(ui, KeyCode::Arrow(NavDirection::Left));
            }
            take_trigger(ui, "previewed", P1, transfer(UiValue::U64(7), 8_u64.into()));
            present(ui);
            assert_eq!(ui.tree.state_attr(target, "data-drop-target"), Some("true"));
        };
        let finish = |ui: &mut FretTester| {
            if pointer {
                ui.dispatch(UP.at(PointerId::Mouse, to));
            } else {
                key(ui, KeyCode::Enter);
            }
            present(ui);
        };
        focus(&mut ui, P1, source);
        begin(&mut ui);
        let source_style = ui.tree.style(source).unwrap();
        let target_color = ui.tree.style(target).unwrap().border_color;
        set(&mut ui, veto, true);
        present(&mut ui);
        assert_eq!(ui.tree.state_attr(source, attr), None);
        let after = ui.tree.style(source).unwrap();
        assert_eq!(after.border_color, source_style.border_color);
        assert_eq!(after.decoration, source_style.decoration);
        assert_eq!(ui.tree.state_attr(target, attr), Some("true"));
        assert_eq!(ui.tree.state_attr(target, "data-drop-target"), None);
        let rejected = ui.tree.style(target).unwrap();
        assert!(rejected.border_width > 0.0);
        assert_ne!(rejected.border_color, target_color);
        assert_eq!(
            rejected.decoration.unwrap().border_style,
            BorderStyle::Dashed
        );
        silent(&mut ui);
        finish(&mut ui);
        take_trigger(&mut ui, "cancelled", P1, Some(UiValue::U64(7)));
        assert_eq!(picked(&ui, root), None);
        assert_eq!(ui.tree.state_attr(target, attr), None);
        assert_eq!(
            ui.tree.focused(),
            Some(if pointer { source } else { target })
        );
        if pointer {
            key(&mut ui, KeyCode::Arrow(NavDirection::Left));
        }
        assert_eq!(ui.tree.focused(), Some(target));
        key(&mut ui, KeyCode::Arrow(NavDirection::Right));
        assert_eq!(ui.tree.focused(), Some(source));
        silent(&mut ui);

        set(&mut ui, veto, false);
        present(&mut ui);
        begin(&mut ui);
        assert_eq!(ui.tree.state_attr(target, attr), None);
        finish(&mut ui);
        take_trigger(
            &mut ui,
            "moved",
            P1,
            transfer(UiValue::U64(7), 8_u64.into()),
        );
        assert_eq!(picked(&ui, root), None);
        assert_eq!(ui.tree.state_attr(target, "data-drop-target"), None);
        silent(&mut ui);
    }
}

const REJECTION: &str = r#"@fret(1)

struct TransferIntent { from: RowKey; to: RowKey }
extern source_key: RowKey

extern preview_blocked: Bool

extern drop_blocked: Bool

action picked(RowKey)

action previewed(TransferIntent)

action moved(TransferIntent)

action cancelled(RowKey)

export component Scene() {
    slot_transfer(key: "transfer", preview_rejected: preview_blocked, drop_rejected: drop_blocked) {
        on pickup(id) => emit picked(id)
        on preview(from: source, to: target) => emit previewed({ from: source, to: target })
        on transfer(from: source, to: target) => emit moved({ from: source, to: target })
        on cancel(id) => emit cancelled(id)
        row() {
            frame(key: "source", item_key: source_key, w: 72px, h: 48px, a11y_label: "Source") @wire(headless::SlotTransfer::Slot) as part slot
            frame(key: "target", item_key: 8u64, w: 72px, h: 48px, a11y_label: "Target") @wire(headless::SlotTransfer::Slot) as part slot
        }
    }
}
"#;

#[test]
fn base_transfer_refusal_suppresses_drop_and_in_place_rekey_retires_the_pick() {
    let mut ui = mount(
        REJECTION,
        store([
            ("source_key", UiValue::U64(7)),
            ("preview_blocked", false.into()),
            ("drop_blocked", false.into()),
        ]),
        SIZE,
        Default::default(),
    );
    let root = node(&ui, "transfer");
    let source = node(&ui, "source");
    let dest = node(&ui, "target");
    for (path, attr) in [
        ("preview_blocked", "data-preview-rejected"),
        ("drop_blocked", "data-drop-rejected"),
    ] {
        focus(&mut ui, P1, source);
        confirm(&mut ui, P1);
        take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));
        navigate(&mut ui, P1, NavDirection::Right);
        take_trigger(
            &mut ui,
            "previewed",
            P1,
            transfer(UiValue::U64(7), 8_u64.into()),
        );
        assert_eq!(ui.tree.state_attr(dest, "data-drop-target"), Some("true"));
        set(&mut ui, path, true);
        present(&mut ui);
        assert_eq!(ui.tree.state_attr(dest, attr), Some("true"));
        assert_eq!(ui.tree.state_attr(dest, "data-drop-target"), None);
        confirm(&mut ui, P1);
        take_trigger(&mut ui, "cancelled", P1, Some(UiValue::U64(7)));
        assert_eq!(picked(&ui, root), None);
        set(&mut ui, path, false);
        present(&mut ui);
        assert_eq!(ui.tree.state_attr(root, attr), None);
    }

    focus(&mut ui, P1, source);
    confirm(&mut ui, P1);
    take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));
    set(&mut ui, "source_key", UiValue::U64(9));
    present(&mut ui);
    assert_eq!(node(&ui, "source"), source);
    assert_eq!(picked(&ui, root), None);
    take_trigger(&mut ui, "cancelled", P1, Some(UiValue::U64(7)));

    focus(&mut ui, P1, source);
    confirm(&mut ui, P1);
    take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(9)));
    navigate(&mut ui, P1, NavDirection::Right);
    take_trigger(
        &mut ui,
        "previewed",
        P1,
        transfer(UiValue::U64(9), 8_u64.into()),
    );
    confirm(&mut ui, P1);
    take_trigger(
        &mut ui,
        "moved",
        P1,
        transfer(UiValue::U64(9), 8_u64.into()),
    );
    silent(&mut ui);
}

struct PlacementHost {
    placement: InventoryPlacement,
    reject: bool,
    calls: Vec<InventoryMove>,
}

impl TransactionSink<InventoryMove> for PlacementHost {
    type Receipt = InventoryMove;
    type Rejection = &'static str;

    fn apply(&mut self, proposal: InventoryMove) -> Result<Self::Receipt, Self::Rejection> {
        assert_eq!(proposal.item(), 7);
        assert_eq!(proposal.from(), self.placement);
        self.calls.push(proposal);
        if self.reject {
            return Err("reserved destination");
        }
        self.placement = proposal.to();
        Ok(proposal)
    }
}

#[test]
fn inventory_grid_veto_restores_all_cells_and_retry_commits_one_atomic_move() {
    let mut ui = inventory();
    let mut grid = InventoryGrid::new(4, 2).unwrap();
    let from = InventoryPlacement::new(GridCell { row: 0, column: 0 }, [2, 1]);
    let to = InventoryPlacement::new(GridCell { row: 1, column: 1 }, [2, 1]);
    grid.set_item(7, from).unwrap();
    let mut host = PlacementHost {
        placement: from,
        reject: true,
        calls: Vec::new(),
    };

    assert!(grid.pick_in(&ui.tree, P2));
    assert!(grid.set_cursor(to.anchor()));
    assert_eq!(grid.preview().unwrap().placement(), to);
    assert_eq!(grid.occupant(from.anchor()), Some(7));
    assert_eq!(grid.occupant(to.anchor()), None);
    assert_eq!(
        grid.place_in(&ui.tree, &mut host),
        Err(InventoryPlaceError::HostRejected("reserved destination"))
    );
    assert_eq!(host.calls.len(), 1);
    assert_eq!(host.calls[0].seat(), P2);
    assert_eq!(grid.placement(7), Some(from));
    assert_eq!(grid.cursor(), from.anchor());
    assert_eq!(grid.preview(), None);
    assert_eq!(grid.occupant(to.anchor()), None);

    host.reject = false;
    assert!(grid.pick_in(&ui.tree, P2));
    assert!(grid.set_cursor(to.anchor()));
    let receipt = grid.place_in(&ui.tree, &mut host).unwrap().unwrap();
    assert_eq!(host.calls.as_slice(), &[host.calls[0], receipt]);
    assert_ne!(host.calls[0].tx(), receipt.tx());
    assert_eq!(
        (receipt.from(), receipt.to(), receipt.seat()),
        (from, to, P2)
    );
    assert_eq!(grid.placement(7), Some(host.placement));
    assert_eq!(grid.occupant(from.anchor()), None);
    assert_eq!(grid.occupant(GridCell { row: 1, column: 2 }), Some(7));

    assert!(grid.pick_in(&ui.tree, P2));
    ui.tree.retire_input_seat(P2);
    assert_eq!(
        grid.place_in(&ui.tree, &mut host),
        Err(InventoryPlaceError::NoGrab)
    );
    assert_eq!(grid.preview(), None);
    assert_eq!(host.calls.len(), 2);
}

#[test]
fn hold_and_transfer_matrix_separates_touch_disconnect_from_gamepad_retry() {
    let source = r#"@fret(1)
import { HoldAction, InventoryTransfer, TransferIntent, TransferSlotItem } from "@fret_ui/hud_recipes"
import { InventorySlotCard, StatDiffCard } from "@fret_ui/game"
extern slots: List<TransferSlotItem>
extern accepted: Bool
action picked(RowKey)
action moved(TransferIntent)
action cancelled(RowKey)
action extracted()
export component Scene() {
    col(w: 100vw, h: 100vh, align_x: .start, gap: 12dp, pad: 20dp, bg: #101824) {
        StatDiffCard(w: 100%, label: "Shield comparison", equipped_label: "Gear", stats: [
            {id: 1u64, label: "Guard", equipped: 48, candidate: 62},
            {id: 2u64, label: "Weight", equipped: 12, candidate: 9, lower_is_better: true}])
        HoldAction(label: "Hold to extract", hold_duration: 200ms, decay_rate: 1, progress: 0, ready: false) {
            on press => emit extracted()
        }
        InventoryTransfer(slots: slots, wrap: false, label: "Inventory transfer") {
            on pickup(id) => emit picked(id)
            on transfer(move) => emit moved(move)
            on cancel(id) => emit cancelled(id)
        }
        InventorySlotCard(label: "Equipped shield", quantity: 2, selected: accepted)
    }
}"#;
    for gamepad_retry in [false, true] {
        let mut ui = mount(
            source,
            store([("slots", slots(true)), ("accepted", false.into())]),
            (480., 840.),
            Default::default(),
        );
        ui.set_environment(
            fret_data::SurfaceEnvironment::new(ui.viewport(), 96., 1.).with_hud_scale(2.),
        );
        present(&mut ui);
        let trigger = labelled_role(&ui, "Hold to extract", SemanticsRole::Button);
        let source = labelled_role(&ui, "Source slot", SemanticsRole::GridCell);
        let target = labelled_role(&ui, "Target slot", SemanticsRole::GridCell);
        let stats = labelled_role(&ui, "Shield comparison", SemanticsRole::Table);
        let alpha = |node| ui.tree.style(node).unwrap().border_color.a;
        assert!(alpha(stats) > 0. && alpha(source) > 0. && alpha(target) > 0.);
        let text = |label: &str| {
            ui.tree
                .node_ids()
                .find(|&n| ui.tree.text_content(n).is_some_and(|t| t.as_str() == label))
                .unwrap()
        };
        let weight = text("▼ -3.0");
        assert_eq!(
            ui.tree.style(weight).unwrap().text_color,
            ui.tree.style(text("▲ +14.0")).unwrap().text_color
        );
        assert_eq!(
            AccessKitFrame::new(&ui).node(weight).label(),
            Some("Better, -3.0")
        );
        let slot = ui
            .tree
            .bounds(labelled_role(&ui, "Equipped shield", SemanticsRole::Button))
            .unwrap();
        let centered_row = |label| {
            let node = text(label);
            let bounds = ui.tree.bounds(node).unwrap();
            let row = ui.tree.bounds(ui.tree.parent(node).unwrap()).unwrap();
            let top = bounds.y - row.y;
            let bottom = row.y + row.height - bounds.y - bounds.height;
            assert!(
                top >= 0. && bottom >= 0. && (top - bottom).abs() <= 1.,
                "{label}: {bounds:?} in {row:?}"
            );
            row
        };
        let title = centered_row("Equipped shield");
        let count = centered_row("×2");
        let top = title.y - slot.y;
        let bottom = slot.y + slot.height - count.y - count.height;
        assert!(slot.height >= 44. && title.y + title.height <= count.y);
        assert!(slot.y >= 0. && slot.y + slot.height <= ui.viewport().size()[1]);
        assert!(
            top >= 0. && bottom >= top && (bottom - top) <= 13.,
            "slot {slot:?}, title {title:?}, count {count:?}"
        );
        let device = fret_core::InputDeviceId(17);
        let finger = PointerId::Touch(9);
        ui.tree.set_pointer_device_seat(device, P2);
        focus(&mut ui, P1, source);
        let point = center(&ui, trigger);
        let root = ui.root();
        let touch = |ui: &mut FretTester, phase: PointerPhase| {
            ui.base.dispatch_for_pointer(
                &mut ui.tree,
                &mut ui.store,
                root,
                phase.at(finger, point),
                Default::default(),
                (Some(device), None),
            )
        };
        let response = touch(&mut ui, DOWN);
        assert_eq!(
            response.target,
            Some(trigger),
            "{point:?} {:?}",
            ui.tree.pointer_capture_for_device(device, finger)
        );
        super::advance_ms(&mut ui, 50);
        assert_eq!(ui.tree.state_attr(trigger, "data-state"), Some("holding"));
        assert!(ui.tree.pointer_capture_for_device(device, finger).is_some());
        ui.tree.retire_input_seat(P2);
        assert!(ui.tree.pointer_capture_for_device(device, finger).is_none());
        super::advance_ms(&mut ui, 250);
        assert_eq!(ui.tree.focused_for_seat(P1), Some(source));
        assert_eq!(ui.tree.state_attr(trigger, "data-state"), Some("idle"));
        silent(&mut ui);
        focus(&mut ui, P2, trigger);
        confirm(&mut ui, P2);
        for _ in 0..4 {
            super::advance_ms(&mut ui, 50);
        }
        confirm(&mut ui, P2);
        take_trigger(&mut ui, "extracted", P2, None);
        touch(&mut ui, UP);
        silent(&mut ui);
        if !gamepad_retry {
            ui.tree.set_pointer_device_seat(device, P2);
            assert_eq!(touch(&mut ui, DOWN).target, Some(trigger));
            for _ in 0..4 {
                super::advance_ms(&mut ui, 50);
            }
            touch(&mut ui, UP);
            present(&mut ui);
            take_trigger(&mut ui, "extracted", P2, None);
            assert!(ui.tree.pointer_capture_for_device(device, finger).is_none());
            silent(&mut ui);
        }
        let mut grid = InventoryGrid::new(2, 1).unwrap();
        let initial = InventoryPlacement::new(GridCell { row: 0, column: 0 }, [1, 1]);
        let destination = InventoryPlacement::new(GridCell { row: 0, column: 1 }, [1, 1]);
        grid.set_item(7, initial).unwrap();
        let mut host = PlacementHost {
            placement: initial,
            reject: true,
            calls: Vec::new(),
        };
        let confirm = fret_core::InputEvent::Confirm {
            device: fret_core::ActiveInputDevice::Gamepad,
            seat: P1,
        };
        let right = fret_core::InputEvent::Navigate {
            direction: NavDirection::Right,
            device: fret_core::ActiveInputDevice::Gamepad,
            seat: P1,
        };
        for accepted in [false, true] {
            let [from, to] = [source, target].map(|node| center(&ui, node));
            if accepted && gamepad_retry {
                focus(&mut ui, P1, source);
                ui.dispatch(confirm.clone());
            } else {
                begin_drag(&mut ui, from);
            }
            take_trigger(&mut ui, "picked", P1, Some(UiValue::U64(7)));
            assert_eq!(
                grid.handle_input_in(&ui.tree, &confirm, &mut host),
                Ok(true)
            );
            if accepted && gamepad_retry {
                ui.dispatch(right.clone());
            } else {
                ui.dispatch(PointerPhase::Move([to[0] - from[0], 0.]).at(PointerId::Mouse, to));
            }
            present(&mut ui);
            assert_eq!(ui.tree.state_attr(target, "data-drop-target"), Some("true"));
            ui.dispatch(if accepted && gamepad_retry {
                confirm.clone()
            } else {
                UP.at(PointerId::Mouse, to)
            });
            take_trigger(&mut ui, "moved", P1, transfer(7_u64.into(), 8_u64.into()));
            host.reject = !accepted;
            assert_eq!(grid.handle_input_in(&ui.tree, &right, &mut host), Ok(true));
            assert_eq!(grid.preview().unwrap().placement(), destination);
            match grid.handle_input_in(&ui.tree, &confirm, &mut host) {
                Ok(true) => {
                    let receipt = *host.calls.last().unwrap();
                    assert!(accepted);
                    assert_eq!(
                        (receipt.seat(), receipt.from(), receipt.to()),
                        (P1, initial, destination)
                    );
                    assert_eq!(grid.occupant(initial.anchor()), None);
                    assert_eq!(grid.occupant(destination.anchor()), Some(7));
                    set(&mut ui, "accepted", true);
                }
                Err(InventoryPlaceError::HostRejected("reserved destination")) => {
                    assert!(!accepted);
                    assert_eq!(grid.occupant(destination.anchor()), None);
                    assert_eq!(grid.placement(7), Some(initial));
                }
                other => panic!("unexpected drop {other:?}"),
            }
            assert_eq!(grid.placement(7), Some(host.placement));
            ui.dispatch(UP.at(PointerId::Mouse, to));
            present(&mut ui);
            assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
            assert_eq!(ui.tree.focused_for_seat(P2), Some(trigger));
            silent(&mut ui);
        }
        assert_eq!(
            AccessKitFrame::new(&ui)
                .node(labelled_role(&ui, "Equipped shield", SemanticsRole::Button))
                .is_selected(),
            Some(true)
        );
        assert_eq!(host.calls.len(), 2);
        assert_ne!(host.calls[0].tx(), host.calls[1].tx());
        assert_eq!(grid.placement(7), Some(destination));
        #[cfg(feature = "golden")]
        if gamepad_retry {
            let mut sheet = crate::matrix_capture::Sheet::default();
            sheet.push(&mut ui);
            sheet.save("game-hud-t21.png", 1);
        }
    }
}
