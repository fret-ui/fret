//! Spatial inventory editing and comparison tooltip placement.

use fret_core::{
    Direction, EditSession, InputEvent, KeyCode, NavDirection, SeatId, SeatStamp, TransactionId,
    TransactionSink, TreeId, UiTree,
    behaviors::{Placement, PlacementAdjustments, PlacementSide, compute_placement},
};
use fret_render::Rect;
use rustc_hash::FxHashMap;
use thiserror::Error;

use crate::valid_rect;

pub mod showcase;

pub use fret_core::behaviors::selection::GridCell;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InventoryRotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl InventoryRotation {
    fn clockwise(self) -> Self {
        match self {
            Self::Deg0 => Self::Deg90,
            Self::Deg90 => Self::Deg180,
            Self::Deg180 => Self::Deg270,
            Self::Deg270 => Self::Deg0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryPlacement {
    pub anchor: GridCell,
    /// Unrotated width and height in cells, in that order.
    pub size: [usize; 2],
    pub rotation: InventoryRotation,
}

impl InventoryPlacement {
    pub const fn new(anchor: GridCell, size: [usize; 2]) -> Self {
        Self {
            anchor,
            size,
            rotation: InventoryRotation::Deg0,
        }
    }

    pub fn footprint(self) -> [usize; 2] {
        match self.rotation {
            InventoryRotation::Deg0 | InventoryRotation::Deg180 => self.size,
            InventoryRotation::Deg90 | InventoryRotation::Deg270 => [self.size[1], self.size[0]],
        }
    }
}

/// A single atomic move proposal. The sink checks `from` against its authoritative
/// item and applies exactly `to` on success. The sink owns any Undo entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryMove {
    pub tx: TransactionId,
    pub seat: SeatId,
    pub item: u64,
    pub from: InventoryPlacement,
    pub to: InventoryPlacement,
}

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum InventoryFitError {
    #[error("inventory footprints must have positive dimensions")]
    EmptyFootprint,
    #[error("inventory footprint extends outside the grid")]
    OutOfBounds,
    #[error("inventory cell {cell:?} is occupied by item {item}")]
    Occupied { cell: GridCell, item: u64 },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InventoryPlaceError<E> {
    #[error("no inventory item is grabbed")]
    NoGrab,
    /// The draft remains active for repositioning.
    #[error(transparent)]
    Blocked(#[from] InventoryFitError),
    /// The grab ends and the Begin cursor is restored.
    #[error("host rejected the inventory move")]
    HostRejected(E),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryPreview {
    pub item: u64,
    pub placement: InventoryPlacement,
    pub fit: Result<(), InventoryFitError>,
}

#[derive(Debug, Clone, Copy)]
struct GrabBegin {
    item: u64,
    from: InventoryPlacement,
    owner: GrabOwner,
}

#[derive(Debug, Clone, Copy)]
enum GrabOwner {
    Standalone(SeatId),
    Routed { tree: TreeId, stamp: SeatStamp },
}

impl GrabOwner {
    fn seat(self) -> SeatId {
        match self {
            Self::Standalone(seat) => seat,
            Self::Routed { stamp, .. } => stamp.seat,
        }
    }

    fn is_live(self, tree: Option<&UiTree>) -> bool {
        match (self, tree) {
            (Self::Standalone(_), None) => true,
            (
                Self::Routed {
                    tree: origin,
                    stamp,
                },
                Some(tree),
            ) => tree.id() == origin && tree.is_seat_stamp_live(stamp),
            _ => false,
        }
    }
}

/// A fixed grid of committed item footprints and one local grab preview.
/// The host owns stacking, equipping and splitting and publishes their results
/// through [`Self::set_item`] and [`Self::remove_item`].
/// For input routed through a [`UiTree`], use [`Self::pick_in`], [`Self::handle_input_in`]
/// and [`Self::place_in`] to bind the grab to its owning tree and seat generation.
#[derive(Debug)]
pub struct InventoryGrid {
    columns: usize,
    rows: usize,
    items: FxHashMap<u64, InventoryPlacement>,
    occupants: Vec<Option<u64>>,
    // The Begin cursor remains here until a move is accepted.
    cursors: FxHashMap<SeatId, GridCell>,
    current_seat: SeatId,
    direction: Direction,
    // Preserve the requested anchor across consecutive wall kicks.
    rotation_origin: Option<GridCell>,
    edit: EditSession<GrabBegin, InventoryPlacement>,
}

impl InventoryGrid {
    pub fn new(columns: usize, rows: usize) -> Option<Self> {
        let len = columns.checked_mul(rows).filter(|&len| len != 0)?;
        let mut occupants = Vec::new();
        occupants.try_reserve_exact(len).ok()?;
        occupants.resize(len, None);
        Some(Self {
            columns,
            rows,
            items: FxHashMap::default(),
            occupants,
            cursors: FxHashMap::default(),
            current_seat: SeatId::PRIMARY,
            direction: Direction::Ltr,
            rotation_origin: None,
            edit: EditSession::default(),
        })
    }

    pub fn placement(&self, item: u64) -> Option<InventoryPlacement> {
        self.items.get(&item).copied()
    }

    pub fn occupant(&self, cell: GridCell) -> Option<u64> {
        self.contains(cell)
            .then(|| self.occupants[self.index(cell)])
            .flatten()
    }

    /// Publishes an already authorized host placement. Replacing the grabbed
    /// item ends its session before applying the new placement.
    pub fn set_item(
        &mut self,
        item: u64,
        placement: InventoryPlacement,
    ) -> Result<(), InventoryFitError> {
        if self.placement(item) != Some(placement) {
            self.check_fit(item, placement)?;
            self.cancel_if_grabbed(item);
            self.publish(item, Some(placement));
        }
        Ok(())
    }

    /// Publishes a host removal and ends any session for the removed item.
    pub fn remove_item(&mut self, item: u64) -> Option<InventoryPlacement> {
        let from = self.placement(item)?;
        self.cancel_if_grabbed(item);
        self.publish(item, None);
        Some(from)
    }

    pub fn cursor(&self) -> GridCell {
        self.cursor_for_seat(self.current_seat)
    }

    pub fn set_direction(&mut self, direction: Direction) {
        self.direction = direction;
    }

    pub fn cursor_for_seat(&self, seat: SeatId) -> GridCell {
        if let EditSession::Active {
            baseline, draft, ..
        } = self.edit
            && baseline.owner.seat() == seat
        {
            return draft.anchor;
        }
        self.cursors
            .get(&seat)
            .copied()
            .unwrap_or(GridCell { row: 0, column: 0 })
    }

    /// Moves the cursor to a cell and uses it as the top-left anchor during a grab.
    pub fn set_cursor(&mut self, cell: GridCell) -> bool {
        self.set_cursor_for_seat(self.current_seat, cell)
    }

    pub fn set_cursor_for_seat(&mut self, seat: SeatId, cell: GridCell) -> bool {
        if !self.contains(cell) || cell == self.cursor_for_seat(seat) {
            return false;
        }
        if let EditSession::Active {
            tx,
            draft,
            baseline,
            ..
        } = self.edit
            && baseline.owner.seat() == seat
        {
            self.rotation_origin = None;
            self.edit.update_live(
                tx,
                InventoryPlacement {
                    anchor: cell,
                    ..draft
                },
            )
        } else {
            self.cursors.insert(seat, cell);
            true
        }
    }

    /// Steps one cell in the given direction. Grid edges stop the step.
    pub fn navigate(&mut self, direction: NavDirection) -> bool {
        self.navigate_for_seat(self.current_seat, direction)
    }

    pub fn navigate_for_seat(&mut self, seat: SeatId, direction: NavDirection) -> bool {
        let (row_delta, column_delta) = match direction {
            NavDirection::Up => (-1, 0),
            NavDirection::Down => (1, 0),
            NavDirection::Left => (0, -1),
            NavDirection::Right => (0, 1),
            NavDirection::UpLeft => (-1, -1),
            NavDirection::UpRight => (-1, 1),
            NavDirection::DownLeft => (1, -1),
            NavDirection::DownRight => (1, 1),
        };
        let column_delta = if self.direction == Direction::Rtl {
            -column_delta
        } else {
            column_delta
        };
        let GridCell { row, column } = self.cursor_for_seat(seat);
        let Some((row, column)) = row
            .checked_add_signed(row_delta)
            .zip(column.checked_add_signed(column_delta))
        else {
            return false;
        };
        self.set_cursor_for_seat(seat, GridCell { row, column })
    }

    /// Picks the item under the cursor, snapping the preview to its top-left cell.
    pub fn pick(&mut self, seat: SeatId) -> bool {
        self.pick_with_tree(None, seat)
    }

    /// Starts a grab for the given seat's current lifetime in the routing tree.
    pub fn pick_in(&mut self, tree: &UiTree, seat: SeatId) -> bool {
        self.refresh(tree);
        self.pick_with_tree(Some(tree), seat)
    }

    fn pick_with_tree(&mut self, tree: Option<&UiTree>, seat: SeatId) -> bool {
        if self.edit.is_active() {
            return false;
        }
        let Some(item) = self.occupant(self.cursor_for_seat(seat)) else {
            return false;
        };
        let from = self.items[&item];
        let owner = match tree {
            Some(tree) => GrabOwner::Routed {
                tree: tree.id(),
                stamp: tree.seat_stamp(seat),
            },
            None => GrabOwner::Standalone(seat),
        };
        self.current_seat = seat;
        self.rotation_origin = None;
        self.edit.begin(
            TransactionId::allocate(),
            GrabBegin { item, from, owner },
            from,
        )
    }

    /// Discards a grab whose routing tree or seat has changed. Call before projecting a routed
    /// grid after seat retirement, even if there is no new input.
    pub fn refresh(&mut self, tree: &UiTree) -> bool {
        self.cancel_unverified_grab(Some(tree))
    }

    pub fn preview(&self) -> Option<InventoryPreview> {
        let item = self.edit.baseline()?.item;
        let placement = *self.edit.draft()?;
        Some(InventoryPreview {
            item,
            placement,
            fit: self.check_fit(item, placement),
        })
    }

    /// Rotates 90 degrees clockwise around the preview's top-left cell.
    pub fn rotate(&mut self) -> bool {
        let EditSession::Active { tx, mut draft, .. } = self.edit else {
            return false;
        };
        draft.rotation = draft.rotation.clockwise();
        let origin = *self.rotation_origin.get_or_insert(draft.anchor);
        let [width, height] = draft.footprint();
        draft.anchor = GridCell {
            column: origin.column.min(self.columns.saturating_sub(width)),
            row: origin.row.min(self.rows.saturating_sub(height)),
        };
        self.edit.update_live(tx, draft)
    }

    /// Drops the draft and restores the cursor from before the pick.
    pub fn cancel(&mut self) -> bool {
        self.edit
            .active_tx()
            .is_some_and(|tx| self.edit.cancel(tx).is_some())
    }

    /// Submits a fitting standalone draft once. `Ok(None)` closes an unchanged grab.
    pub fn place<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        sink: &mut S,
    ) -> Result<Option<S::Receipt>, InventoryPlaceError<S::Rejection>> {
        self.cancel_unverified_grab(None);
        self.commit_grab(sink)
    }

    /// Submits a fitting draft from a live routed grab. A retired grab returns `NoGrab`.
    pub fn place_in<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        tree: &UiTree,
        sink: &mut S,
    ) -> Result<Option<S::Receipt>, InventoryPlaceError<S::Rejection>> {
        self.refresh(tree);
        self.commit_grab(sink)
    }

    fn commit_grab<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        sink: &mut S,
    ) -> Result<Option<S::Receipt>, InventoryPlaceError<S::Rejection>> {
        let EditSession::Active {
            tx,
            baseline,
            draft,
            ..
        } = self.edit
        else {
            return Err(InventoryPlaceError::NoGrab);
        };
        self.check_fit(baseline.item, draft)?;
        let (GrabBegin { item, from, owner }, to) =
            self.edit.commit(tx).ok_or(InventoryPlaceError::NoGrab)?;
        let receipt = if from == to {
            None
        } else {
            let receipt = sink
                .apply(InventoryMove {
                    tx,
                    seat: owner.seat(),
                    item,
                    from,
                    to,
                })
                .map_err(InventoryPlaceError::HostRejected)?;
            self.publish(item, Some(to));
            Some(receipt)
        };
        self.cursors.insert(owner.seat(), to.anchor);
        Ok(receipt)
    }

    /// Handles focused keyboard input and raw or normalized gamepad events. Returns
    /// whether the event acted on this grid. The grab belongs to its opening seat.
    pub fn handle_input<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        event: &InputEvent,
        sink: &mut S,
    ) -> Result<bool, InventoryPlaceError<S::Rejection>> {
        self.handle_input_with_tree(
            None,
            event.explicit_seat().unwrap_or(SeatId::PRIMARY),
            event,
            sink,
        )
    }

    /// Handles an event routed to this grid. When input discovers a retired grab, it cancels
    /// the draft and returns `Ok(false)`.
    pub fn handle_input_in<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        tree: &UiTree,
        event: &InputEvent,
        sink: &mut S,
    ) -> Result<bool, InventoryPlaceError<S::Rejection>> {
        self.handle_device_input(tree, fret_core::input::InputDeviceId::DEFAULT, event, sink)
    }

    /// Routes a physical device using the same seat mapping as `UiTree::dispatch`.
    pub fn handle_device_input<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        tree: &UiTree,
        device: fret_core::input::InputDeviceId,
        event: &InputEvent,
        sink: &mut S,
    ) -> Result<bool, InventoryPlaceError<S::Rejection>> {
        self.handle_input_with_tree(Some(tree), tree.seat_for_input(event, device), event, sink)
    }

    fn handle_input_with_tree<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        event: &InputEvent,
        sink: &mut S,
    ) -> Result<bool, InventoryPlaceError<S::Rejection>> {
        if matches!(event, InputEvent::WindowFocus(false)) {
            return Ok(self.cancel());
        }
        if self.cancel_unverified_grab(tree) {
            return Ok(false);
        }
        let owns_grab = self
            .edit
            .baseline()
            .is_none_or(|grab| grab.owner.seat() == seat);
        match event {
            InputEvent::Navigate { direction, .. }
            | InputEvent::GamepadButton {
                button: KeyCode::Arrow(direction),
                pressed: true,
                ..
            } => {
                if owns_grab {
                    self.current_seat = seat;
                }
                return Ok(self.navigate_for_seat(seat, *direction));
            }
            _ => {}
        }
        if !owns_grab {
            return Ok(false);
        }
        match event {
            InputEvent::GamepadButton {
                button,
                pressed: true,
                repeat: false,
                ..
            } => match button {
                KeyCode::GamepadSouth => self.confirm(tree, seat, sink),
                KeyCode::GamepadEast => Ok(self.cancel()),
                KeyCode::GamepadNorth
                | KeyCode::GamepadWest
                | KeyCode::GamepadL1
                | KeyCode::GamepadR1 => Ok(self.rotate()),
                _ => Ok(false),
            },
            InputEvent::Cancel { .. } => Ok(self.cancel()),
            InputEvent::Confirm { .. } => self.confirm(tree, seat, sink),
            InputEvent::KeyDown { stroke, repeat } => match &stroke.key {
                KeyCode::Arrow(direction) => {
                    self.current_seat = seat;
                    Ok(self.navigate_for_seat(seat, *direction))
                }
                KeyCode::Escape | KeyCode::GamepadEast => Ok(self.cancel()),
                key if !repeat
                    && !stroke.modifiers.ctrl
                    && !stroke.modifiers.alt
                    && !stroke.modifiers.meta =>
                {
                    match key {
                        KeyCode::Enter
                        | KeyCode::NumpadEnter
                        | KeyCode::Space
                        | KeyCode::GamepadSouth => self.confirm(tree, seat, sink),
                        KeyCode::Character(key) if key.eq_ignore_ascii_case("r") => {
                            Ok(self.rotate())
                        }
                        _ => Ok(false),
                    }
                }
                _ => Ok(false),
            },
            _ => Ok(false),
        }
    }

    fn confirm<S: TransactionSink<InventoryMove> + ?Sized>(
        &mut self,
        tree: Option<&UiTree>,
        seat: SeatId,
        sink: &mut S,
    ) -> Result<bool, InventoryPlaceError<S::Rejection>> {
        if self.edit.is_active() {
            self.commit_grab(sink).map(|_| true)
        } else {
            Ok(self.pick_with_tree(tree, seat))
        }
    }

    fn cancel_unverified_grab(&mut self, tree: Option<&UiTree>) -> bool {
        self.edit
            .baseline()
            .is_some_and(|grab| !grab.owner.is_live(tree))
            && self.cancel()
    }

    fn cancel_if_grabbed(&mut self, item: u64) {
        if self.edit.baseline().is_some_and(|grab| grab.item == item) {
            self.cancel();
        }
    }

    fn check_fit(&self, item: u64, placement: InventoryPlacement) -> Result<(), InventoryFitError> {
        let [width, height] = placement.footprint();
        if width == 0 || height == 0 {
            return Err(InventoryFitError::EmptyFootprint);
        }
        let anchor = placement.anchor;
        if width > self.columns
            || height > self.rows
            || anchor.column > self.columns - width
            || anchor.row > self.rows - height
        {
            return Err(InventoryFitError::OutOfBounds);
        }
        for cell in CellRect::from_admitted(placement).cells() {
            if let Some(occupant) = self.occupants[self.index(cell)]
                && occupant != item
            {
                return Err(InventoryFitError::Occupied {
                    cell,
                    item: occupant,
                });
            }
        }
        Ok(())
    }

    fn publish(&mut self, item: u64, to: Option<InventoryPlacement>) {
        let from = match to {
            Some(placement) => self.items.insert(item, placement),
            None => self.items.remove(&item),
        };
        let old = from.map(CellRect::from_admitted);
        let new = to.map(CellRect::from_admitted);
        if old == new {
            return;
        }
        for cell in old.into_iter().flat_map(CellRect::cells) {
            if new.is_none_or(|rect| !rect.contains(cell)) {
                let index = self.index(cell);
                self.occupants[index] = None;
            }
        }
        for cell in new.into_iter().flat_map(CellRect::cells) {
            if old.is_none_or(|rect| !rect.contains(cell)) {
                let index = self.index(cell);
                self.occupants[index] = Some(item);
            }
        }
    }

    fn index(&self, cell: GridCell) -> usize {
        cell.row * self.columns + cell.column
    }

    fn contains(&self, cell: GridCell) -> bool {
        cell.row < self.rows && cell.column < self.columns
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellRect {
    start: GridCell,
    end: GridCell,
}

impl CellRect {
    fn from_admitted(placement: InventoryPlacement) -> Self {
        let [width, height] = placement.footprint();
        let start = placement.anchor;
        Self {
            start,
            end: GridCell {
                row: start.row + height,
                column: start.column + width,
            },
        }
    }

    fn cells(self) -> impl Iterator<Item = GridCell> {
        (self.start.row..self.end.row).flat_map(move |row| {
            (self.start.column..self.end.column).map(move |column| GridCell { row, column })
        })
    }

    fn contains(self, cell: GridCell) -> bool {
        (self.start.row..self.end.row).contains(&cell.row)
            && (self.start.column..self.end.column).contains(&cell.column)
    }
}

/// Surface-local logical bounds for a pair of side-by-side cards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompareTooltip {
    pub primary: Rect,
    pub comparison: Rect,
    pub side: PlacementSide,
}

impl CompareTooltip {
    /// Places measured cards to the right of the slot, with a horizontal flip
    /// and vertical alignment flip or slide. The second preference is below
    /// the slot with the corresponding axis adjustments. `None` means the
    /// host can hide the comparison or remeasure the cards.
    pub fn place(
        anchor: Rect,
        viewport: Rect,
        primary: [f32; 2],
        comparison: [f32; 2],
        gap: f32,
    ) -> Option<Self> {
        Self::place_with_direction(anchor, viewport, primary, comparison, gap, Direction::Ltr)
    }

    /// Prefers the inline end of the slot, with the primary card nearest the reading start.
    pub fn place_with_direction(
        anchor: Rect,
        viewport: Rect,
        primary: [f32; 2],
        comparison: [f32; 2],
        gap: f32,
        direction: Direction,
    ) -> Option<Self> {
        let rtl = direction == Direction::Rtl;
        if !valid_rect(anchor)
            || !valid_rect(viewport)
            || ![primary, comparison]
                .into_iter()
                .flatten()
                .all(|size| size.is_finite() && size > 0.0)
            || !gap.is_finite()
            || gap < 0.0
        {
            return None;
        }
        anchor.intersection(viewport)?;
        let size = [
            primary[0] + gap + comparison[0],
            primary[1].max(comparison[1]),
        ];
        if size[0] > viewport.width || size[1] > viewport.height {
            return None;
        }
        use PlacementAdjustments as Adjust;
        let flips = Adjust::FLIP_X | Adjust::FLIP_Y;
        [
            (
                if rtl {
                    PlacementSide::Left
                } else {
                    PlacementSide::Right
                },
                flips | Adjust::SLIDE_Y,
            ),
            (PlacementSide::Below, flips | Adjust::SLIDE_X),
        ]
        .into_iter()
        .find_map(|(side, adjustments)| {
            let (bounds, side) = compute_placement(
                anchor,
                size,
                viewport,
                Placement {
                    side,
                    gap,
                    adjustments,
                    ..Placement::default()
                },
            );
            let primary = Rect::new(
                if rtl {
                    bounds.x + comparison[0] + gap
                } else {
                    bounds.x
                },
                bounds.y,
                primary[0],
                primary[1],
            );
            let comparison = Rect::new(
                if rtl {
                    bounds.x
                } else {
                    primary.x + primary.width + gap
                },
                bounds.y,
                comparison[0],
                comparison[1],
            );
            let fits = |rect: Rect| {
                valid_rect(rect)
                    && viewport.contains(rect.x, rect.y)
                    && viewport.contains(rect.x + rect.width, rect.y + rect.height)
                    && rect.intersection(anchor).is_none()
            };
            (fits(primary) && fits(comparison) && primary.intersection(comparison).is_none())
                .then_some(Self {
                    primary,
                    comparison,
                    side,
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sink;
    impl TransactionSink<InventoryMove> for Sink {
        type Receipt = ();
        type Rejection = ();
        fn apply(&mut self, _: InventoryMove) -> Result<(), ()> {
            Ok(())
        }
    }

    #[test]
    fn mapped_keyboard_cannot_change_another_seats_grab() {
        use fret_core::{KeyStroke, Modifiers, input::InputDeviceId};
        let mut tree = UiTree::new();
        let keyboard = InputDeviceId(42);
        tree.set_pointer_device_seat(keyboard, SeatId(2));
        let mut grid = InventoryGrid::new(3, 3).unwrap();
        grid.set_item(
            1,
            InventoryPlacement::new(GridCell { column: 0, row: 0 }, [2, 1]),
        )
        .unwrap();
        let key = |key| InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, Modifiers::default()),
            repeat: false,
        };
        assert!(
            grid.handle_input_in(&tree, &key(KeyCode::Enter), &mut Sink)
                .unwrap()
        );
        let original = grid.preview().unwrap();
        for code in [
            KeyCode::Escape,
            KeyCode::Enter,
            KeyCode::Character("r".into()),
            KeyCode::Arrow(NavDirection::Right),
        ] {
            assert!(
                !grid
                    .handle_device_input(&tree, keyboard, &key(code), &mut Sink)
                    .unwrap()
            );
            assert_eq!(grid.preview(), Some(original));
        }
        assert!(
            grid.handle_input_in(&tree, &key(KeyCode::Escape), &mut Sink)
                .unwrap()
        );
    }

    #[test]
    fn raw_buttons_move_independent_cursors_and_kick_rotations_inside_both_edges() {
        let mut grid = InventoryGrid::new(3, 3).unwrap();
        let a = SeatId(1);
        let b = SeatId(2);
        let button = |grid: &mut InventoryGrid, seat, button| {
            grid.handle_input(
                &InputEvent::GamepadButton {
                    seat,
                    button,
                    pressed: true,
                    repeat: false,
                },
                &mut Sink,
            )
            .unwrap()
        };
        let cell = |column, row| GridCell { column, row };
        grid.set_direction(Direction::Rtl);
        assert!(button(&mut grid, a, KeyCode::Arrow(NavDirection::Left)));
        assert!(button(&mut grid, b, KeyCode::Arrow(NavDirection::Down)));
        assert_eq!(grid.cursor_for_seat(a), cell(1, 0));
        assert_eq!(grid.cursor_for_seat(b), cell(0, 1));
        grid.set_item(1, InventoryPlacement::new(cell(1, 2), [2, 1]))
            .unwrap();
        assert!(grid.set_cursor_for_seat(a, cell(1, 2)));
        assert!(button(&mut grid, a, KeyCode::GamepadSouth));
        assert!(button(&mut grid, a, KeyCode::GamepadNorth));
        assert_eq!(grid.cursor_for_seat(a), cell(1, 1));
        assert!(button(&mut grid, b, KeyCode::Arrow(NavDirection::Left)));
        assert!(!button(&mut grid, b, KeyCode::GamepadEast));
        assert!(button(&mut grid, a, KeyCode::Arrow(NavDirection::Left)));
        assert!(button(&mut grid, a, KeyCode::GamepadR1));
        assert_eq!(grid.preview().unwrap().placement.anchor, cell(1, 1));
        assert!(button(&mut grid, a, KeyCode::GamepadEast));
        assert_eq!(grid.cursor_for_seat(a), cell(1, 2));
        assert_eq!(grid.cursor_for_seat(b), cell(1, 1));
        let tooltip = CompareTooltip::place_with_direction(
            Rect::new(200., 100., 10., 10.),
            Rect::new(0., 0., 500., 300.),
            [30., 30.],
            [40., 30.],
            4.,
            Direction::Rtl,
        )
        .unwrap();
        assert_eq!(tooltip.side, PlacementSide::Left);
        assert!(tooltip.primary.x > tooltip.comparison.x);
    }
}
