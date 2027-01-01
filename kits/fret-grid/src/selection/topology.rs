use crate::interaction::Slots;
use crate::{Band, Cell, Data, Geometry, Grid, GridItem, ItemLocation, Place, RowKey};
use fret_core::behaviors::Interaction;
use fret_core::behaviors::selection::{GridCell, GridNavDelegate, GridTopology};
use fret_core::semantics::SemanticsFlags;
use fret_core::{
    CollectionTopology, ItemEligibility, NavDirection, NodeEligibility, NodeId, SeatId, UiTree,
};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) struct Items<'a> {
    data: &'a Data,
    locations: &'a HashMap<RowKey, ItemLocation>,
    geometry: &'a Geometry,
    live: Option<LiveItems<'a>>,
    removed: Option<&'a dyn Fn(&RowKey) -> bool>,
    selectable_endpoints: bool,
    row: Option<usize>,
}

#[derive(Clone, Copy)]
struct LiveItems<'a> {
    tree: &'a UiTree,
    slots: &'a Slots,
    seat: SeatId,
    surface: Option<NodeId>,
}

impl<'a> Items<'a> {
    pub(crate) fn new(
        data: &'a Data,
        locations: &'a HashMap<RowKey, ItemLocation>,
        geometry: &'a Geometry,
    ) -> Self {
        Self {
            data,
            locations,
            geometry,
            live: None,
            removed: None,
            selectable_endpoints: false,
            row: None,
        }
    }

    pub(super) fn live(self, tree: Option<&'a UiTree>, slots: &'a Slots, seat: SeatId) -> Self {
        Self {
            live: tree.map(|tree| LiveItems {
                tree,
                slots,
                seat,
                surface: tree.focus_surface(seat),
            }),
            ..self
        }
    }

    pub(super) fn without(mut self, removed: &'a dyn Fn(&RowKey) -> bool) -> Self {
        self.removed = Some(removed);
        self
    }

    pub(super) fn selectable_endpoints(mut self) -> Self {
        self.selectable_endpoints = true;
        self
    }

    pub(super) fn in_row(self, row: usize) -> Self {
        Self {
            row: Some(row),
            ..self
        }
    }

    pub(super) fn edge(&self, end: bool) -> Option<&RowKey> {
        let mut keys = self.presentation_order();
        let eligible = |key: &&RowKey| self.eligibility(key).is_focusable();
        if end {
            keys.rfind(eligible)
        } else {
            keys.find(eligible)
        }
    }

    fn row_neighbor(
        &self,
        row: usize,
        from: &RowKey,
        direction: NavDirection,
        desired: &mut Option<usize>,
    ) -> Option<RowKey> {
        GridNavDelegate::default()
            .navigate_with_column(&self.in_row(row), Some(from), direction, desired)
            .cloned()
    }

    fn occupied_row(&self, row: usize, down: bool) -> Option<usize> {
        match self.data {
            Data::Flow { .. } => (row < self.geometry.axes[1].len()).then_some(row),
            Data::Matrix(cells) if down => cells
                .range(Cell::new(row, 0)..)
                .next()
                .map(|(cell, _)| cell.row),
            Data::Matrix(cells) => cells
                .range(..Cell::new(row + 1, 0))
                .next_back()
                .map(|(cell, _)| cell.row),
        }
    }

    fn rows_from(&self, row: Option<usize>, down: bool) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(
            row.and_then(|row| self.occupied_row(row, down)),
            move |&row| {
                let next = if down {
                    row.checked_add(1)
                } else {
                    row.checked_sub(1)
                }?;
                self.occupied_row(next, down)
            },
        )
    }

    pub(super) fn neighbor(
        &self,
        from: &RowKey,
        direction: NavDirection,
        desired: &mut Option<usize>,
    ) -> Option<RowKey> {
        let row = self.cell(from)?.row;
        match direction {
            NavDirection::Left | NavDirection::Right => {
                self.row_neighbor(row, from, direction, desired)
            }
            NavDirection::Down | NavDirection::DownLeft | NavDirection::DownRight => self
                .rows_from(row.checked_add(1), true)
                .find_map(|row| self.row_neighbor(row, from, direction, desired)),
            _ => self
                .rows_from(row.checked_sub(1), false)
                .find_map(|row| self.row_neighbor(row, from, direction, desired)),
        }
    }

    pub(super) fn page(
        &self,
        from: &RowKey,
        down: bool,
        height: f64,
        desired: &mut Option<usize>,
    ) -> Option<RowKey> {
        let cell = self.cell(from)?;
        let rows = &self.geometry.axes[1];
        let start = rows.prefix(cell.row);
        let (target, fallback, direction) = if down {
            let target = rows.lookup(start + height).max(cell.row + 1);
            (target, target.checked_sub(1), NavDirection::Down)
        } else {
            let target = rows
                .lookup((start - height).max(0.0))
                .min(cell.row.checked_sub(1)?);
            (target, target.checked_add(1), NavDirection::Up)
        };
        self.rows_from(Some(target), down)
            .chain(
                self.rows_from(fallback, !down)
                    .take_while(|&row| if down { row > cell.row } else { row < cell.row }),
            )
            .find_map(|row| self.row_neighbor(row, from, direction, desired))
    }

    fn row_items(&self, row: usize) -> impl DoubleEndedIterator<Item = &GridItem> {
        let (items, matrix) = match self.data {
            Data::Flow { sections, .. } => {
                let items = match self.geometry.band(sections, row) {
                    Some(Band::Items(items)) => items,
                    _ => &[],
                };
                (items, None)
            }
            Data::Matrix(cells) => (
                &[][..],
                Some(cells.range(Cell::new(row, 0)..Cell::new(row + 1, 0))),
            ),
        };
        items
            .iter()
            .chain(matrix.into_iter().flat_map(|row| row.map(|(_, item)| item)))
    }

    pub(super) fn marquee(
        &self,
        [columns, rows]: [Range<usize>; 2],
    ) -> impl Iterator<Item = &RowKey> {
        let (flow, matrix) = match self.data {
            Data::Flow { sections, .. } => (Some(sections), None),
            Data::Matrix(cells) => (
                None,
                Some(cells.range(Cell::new(rows.start, 0)..Cell::new(rows.end, 0))),
            ),
        };
        let flow = flow.into_iter().flat_map(move |sections| {
            rows.clone()
                .filter_map(move |row| match self.geometry.band(sections, row) {
                    Some(Band::Items(items)) => Some(items),
                    _ => None,
                })
        });
        let flow_columns = columns.clone();
        flow.flat_map(move |items| {
            &items[flow_columns.start.min(items.len())..flow_columns.end.min(items.len())]
        })
        .chain(
            matrix
                .into_iter()
                .flatten()
                .filter_map(move |(cell, item)| columns.contains(&cell.column).then_some(item)),
        )
        .map(|item| &item.key)
    }
}

impl CollectionTopology<RowKey> for Items<'_> {
    fn eligibility(&self, key: &RowKey) -> ItemEligibility {
        let Some(location) = self.locations.get(key) else {
            return ItemEligibility::empty();
        };
        if self.removed.is_some_and(|removed| removed(key)) {
            return ItemEligibility::empty();
        }
        let mut flags = ItemEligibility::all();
        if let Some(LiveItems {
            tree,
            slots,
            seat,
            surface,
        }) = self.live
        {
            if let Some(occupant) = slots.item_occupant(tree, key, location.place) {
                let node = occupant.node();
                let semantics = tree.semantic_flags(node);
                flags.set(
                    ItemEligibility::VISIBLE,
                    NodeEligibility::projects_semantics(semantics),
                );
                let surface = surface.unwrap_or_else(|| tree.interaction_root(node));
                let enabled = !semantics.contains(SemanticsFlags::DISABLED)
                    && tree.can_interact_for_seat(surface, seat, node, Interaction::Activate);
                flags.set(
                    ItemEligibility::FOCUSABLE | ItemEligibility::SELECTABLE,
                    enabled,
                );
            } else if let Some((cached, _)) = slots.cached_eligibility.get(key, location.generation)
            {
                flags = cached;
            }
        }
        if self.selectable_endpoints && !flags.is_selectable() {
            flags.remove(ItemEligibility::EXISTS);
        }
        flags
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        let row = self.row.map(|row| self.row_items(row));
        let all = self.row.is_none().then(|| self.data.ordered_items(None));
        row.into_iter()
            .flatten()
            .chain(all.into_iter().flatten())
            .map(|item| &item.key)
    }

    fn range<'a>(&'a self, anchor: &RowKey, head: &RowKey) -> impl Iterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        self.locations
            .get(anchor)
            .zip(self.locations.get(head))
            .into_iter()
            .flat_map(|(anchor, head)| {
                let (anchor, head) = (anchor.place, head.place);
                self.data
                    .ordered_items(Some((anchor.min(head), anchor.max(head))))
            })
            .map(|item| &item.key)
    }
}

impl GridTopology<RowKey> for Items<'_> {
    fn cell(&self, key: &RowKey) -> Option<GridCell> {
        let cell = self
            .geometry
            .cell_of(self.data, self.locations.get(key)?.place)?;
        Some(GridCell {
            row: cell.row,
            column: cell.column,
        })
    }
}

impl Data {
    pub(super) fn ordered_items(
        &self,
        bounds: Option<(Place, Place)>,
    ) -> impl DoubleEndedIterator<Item = &GridItem> {
        let (sections, first, last, matrix) = match self {
            Self::Flow { sections, .. } => match bounds {
                Some((
                    Place::Flow {
                        section: start,
                        index: first,
                    },
                    Place::Flow {
                        section: end,
                        index: last,
                    },
                )) => (&sections[start..=end], first, last + 1, None),
                _ => (sections.as_slice(), 0, usize::MAX, None),
            },
            Self::Matrix(cells) => {
                let range = match bounds {
                    Some((Place::Matrix(first), Place::Matrix(last))) => cells.range(first..=last),
                    _ => cells.range(..),
                };
                (&[][..], 0, 0, Some(range))
            }
        };
        sections
            .iter()
            .enumerate()
            .flat_map(move |(index, section)| {
                let start = if index == 0 { first } else { 0 };
                let end = if index + 1 == sections.len() {
                    last.min(section.items.len())
                } else {
                    section.items.len()
                };
                &section.items[start..end]
            })
            .chain(
                matrix
                    .into_iter()
                    .flat_map(|range| range.map(|(_, item)| item)),
            )
    }
}

pub(super) struct SelectionKeys<'a>(pub(super) &'a [RowKey]);

impl CollectionTopology<RowKey> for SelectionKeys<'_> {
    fn eligibility(&self, _: &RowKey) -> ItemEligibility {
        ItemEligibility::all()
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        self.0.iter()
    }
}

impl Grid {
    pub(super) fn items<'a>(&'a self, tree: Option<&'a UiTree>, seat: SeatId) -> Items<'a> {
        Items::new(&self.data, &self.locations, &self.geometry).live(tree, &self.slots, seat)
    }

    pub(crate) fn item_eligible(
        &self,
        tree: &UiTree,
        seat: SeatId,
        surface: Option<NodeId>,
        key: &RowKey,
    ) -> bool {
        let mut items = self.items(Some(tree), seat);
        if let Some(live) = &mut items.live {
            live.surface = surface.or(live.surface);
        }
        items.eligibility(key).is_focusable()
    }
}
