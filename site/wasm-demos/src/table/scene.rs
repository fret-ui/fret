//! The kits own projection, geometry, selection and stable identities. All pointer
//! coordinates here are relative to the leading edge of the workbench canvas.
use super::*;
use fret_core::{Modifiers, NavDirection, SeatId, UiValue};
use fret_grid::{
    Cell, Grid, GridCategory, GridItem, GridLayout, GridOptions, GridPlan, GridSection,
    GridSelectionExpr, GridSlot,
};
use fret_table::{
    ColumnDef, ColumnPin, Filter, MarqueeTarget, Row, SelectionMode, SortDirection, Table,
    TableMarquee, TableRowKey, TableWindow, WindowRequest,
};

pub(super) const HEADER: f32 = 40.;
pub(super) const BAR: f32 = 12.;
const ROW: f32 = 37.;
pub(super) const STATUSES: [&str; 4] = ["Ready", "Review", "Draft", "Blocked"];
pub(super) const PRESETS: [&str; 4] = ["table-tree", "table-100k", "grid-50k", "grid-matrix"];
const PACKS: [(&str, [&str; 6]); 8] = [
    (
        "Alpine station",
        [
            "Summit lodge",
            "Cable car",
            "Frosted glass",
            "Snow drift",
            "Pine canopy",
            "Trail marker",
        ],
    ),
    (
        "Canal district",
        [
            "Lock gate",
            "Houseboat",
            "Brick facade",
            "Quay crane",
            "Mooring post",
            "Lantern",
        ],
    ),
    (
        "Coastal refinery",
        [
            "Intake pipe",
            "Water tower",
            "Control room",
            "Catwalk",
            "Safety rail",
            "Turbine",
        ],
    ),
    (
        "Desert outpost",
        [
            "Rover",
            "Solar array",
            "Dust plume",
            "Habitat",
            "Dune ridge",
            "Relay mast",
        ],
    ),
    (
        "East terminal",
        [
            "Luggage cart",
            "Platform",
            "Display board",
            "Train shell",
            "Clock",
            "Ticket booth",
        ],
    ),
    (
        "Forest shrine",
        [
            "Moss stone",
            "Cedar gate",
            "Bamboo",
            "Incense",
            "Stone steps",
            "Chime",
        ],
    ),
    (
        "Glass harbor",
        [
            "Pier",
            "Sailboat",
            "Buoy",
            "Lighthouse",
            "Foam",
            "Dock rope",
        ],
    ),
    (
        "High orbit",
        [
            "Station hub",
            "Cargo bay",
            "Orbit ring",
            "Lander",
            "Antenna",
            "Thruster",
        ],
    ),
];
pub(super) const TYPES: [&str; 4] = ["Mesh", "Material", "Texture", "Prefab"];
const OWNERS: [&str; 7] = [
    "Elena Voss",
    "Jon Bell",
    "Sora Lee",
    "Arun Das",
    "Mira Chen",
    "Theo Park",
    "Nora Cruz",
];
const FIELDS: [(&str, f32); 10] = [
    ("ID", 106.),
    ("Asset", 268.),
    ("Type", 132.),
    ("Owner", 162.),
    ("Version", 106.),
    ("Size", 118.),
    ("Triangles", 132.),
    ("Budget", 170.),
    ("Updated", 132.),
    ("Collection", 186.),
];

fn assets(large: bool) -> Result<Table> {
    let mut columns = FIELDS
        .map(|(name, width)| ColumnDef::new(name, width))
        .to_vec();
    columns[0].pin = ColumnPin::Left;
    columns[0].max_size = 140.;
    if large {
        // Sparse build samples. Only one of the 989 builds authored each asset.
        columns.extend((1..=989).map(|i| ColumnDef::new(format!("Build {i:03}"), 118.)));
    }
    let mut status = ColumnDef::new("Status", 134.);
    status.pin = ColumnPin::Right;
    status.max_size = 180.;
    columns.push(status);
    for column in &mut columns {
        column.min_size = if column.pin == ColumnPin::Right {
            110.
        } else {
            78.
        };
    }
    let mut table = Table::new(columns)?;
    table.set_row_height(ROW);
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let count = if large { 100_000 } else { PACKS.len() * 7 };
    let rows = (0..count)
        .map(|i| {
            let group = !large && i % 7 == 0;
            let (pack, names) = PACKS[(if large { i / 6 } else { i / 7 }) % PACKS.len()];
            let mut row = Row::new(format!("A{:05}", i + 1));
            let label = if large {
                format!("{} {:04}", names[i % 6], i / 48 + 1)
            } else if group {
                pack.into()
            } else {
                row.parent = Some(format!("A{:05}", i / 7 * 7 + 1).into());
                names[i % 7 - 1].into()
            };
            let seed = (i * 7919 + 131) % 9973;
            let kind = if group {
                "Collection"
            } else {
                TYPES[(seed / 41) % 4]
            };
            let state = STATUSES[[0, 1, 0, 2, 1, 0, 3, 0, 2][i % 9]];
            let bytes = 24 + seed % 1467;
            row.cells = [
                ("ID", row.key.as_str().into()),
                ("Asset", UiValue::from(label)),
                ("Type", kind.into()),
                ("Owner", OWNERS[(i * 5 + i / 7) % 7].into()),
                ("Version", ((seed % 26 + 1) as i64).into()),
                ("Size", (bytes as i64).into()),
                ("Triangles", ((seed * 17 + 402) as i64).into()),
                ("Budget", ((seed % 87 + 12) as i64).into()),
                ("Updated", ((seed % 28 + 1) as i64).into()),
                ("Collection", pack.into()),
                ("Status", state.into()),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect();
            if large {
                row.cells.insert(
                    table.columns()[FIELDS.len() + i % 989].key.clone(),
                    (bytes as i64).into(),
                );
            }
            row
        })
        .collect();
    table.set_rows(rows)?;
    if !large {
        for i in 0..PACKS.len() {
            table.set_expanded(TableRowKey::Data(format!("A{:05}", i * 7 + 1).into()), true);
        }
        table.toggle_sort_column(&"Asset".into(), false);
    }
    Ok(table)
}

pub(super) struct Sheet {
    pub table: Table,
    pub window: TableWindow,
    pub filter: &'static str,
    pub focus: Option<Cell>,
}
impl Sheet {
    fn new(large: bool) -> Result<Self> {
        let mut table = assets(large)?;
        let window = table.window_at(WindowRequest {
            viewport: [1428., 640.],
            ..Default::default()
        });
        if !large {
            table.select_cell("A00004", "Owner", false, false);
            table.select_cell("A00005", "Size", true, false);
        }
        Ok(Self {
            table,
            window,
            filter: "All",
            focus: None,
        })
    }
    pub fn column_at(&self, x: f32) -> Option<&fret_table::VisibleColumn> {
        self.window.columns.iter().find(|c| {
            c.visible
                && self.window.column_clip(c.pin).contains(&f64::from(x))
                && (c.x..c.x + c.width).contains(&f64::from(x))
        })
    }
    pub fn divider(&self, x: f32) -> Option<&fret_table::VisibleColumn> {
        self.window.columns.iter().find(|c| {
            let edge = if c.pin == ColumnPin::Right {
                c.x
            } else {
                c.x + c.width
            };
            let clip = self.window.column_clip(c.pin);
            c.visible && edge >= clip.start && edge <= clip.end && (edge - f64::from(x)).abs() <= 5.
        })
    }
    pub fn hit(&self, [x, y]: [f32; 2]) -> Option<Cell> {
        let column = self.column_at(x)?;
        let row = self
            .window
            .rows
            .iter()
            .find(|r| (r.y..r.y + r.height).contains(&f64::from(y - HEADER)))?;
        Some(Cell::new(row.index, column.index))
    }
    fn activate(&mut self, cell: Cell, mods: Modifiers, keyboard: bool) {
        let Some(row) = self.table.row_order().get(cell.row).cloned() else {
            return;
        };
        let TableRowKey::Data(key) = &row.key else {
            return;
        };
        self.focus = Some(cell);
        if (keyboard || cell.column == 1) && row.has_children {
            self.table.set_expanded(row.key, !row.expanded);
            return;
        }
        let toggle = keyboard || mods.ctrl || mods.meta;
        if cell.column == 0 {
            if self.table.selected_cell_count() != 0 {
                self.table.clear_selection();
            }
            self.table.select_row(key, mods.shift, toggle);
        } else {
            if self.table.selected_row_count() != 0 {
                self.table.clear_selection();
            }
            let field = self.table.columns()[cell.column].key.clone();
            self.table.select_cell(key, &field, mods.shift, toggle);
        }
    }
    fn navigate(&mut self, dir: NavDirection, scroll: &mut [f64; 2]) {
        let mut cell = self
            .focus
            .unwrap_or_else(|| Cell::new(self.window.rows.first().map_or(0, |r| r.index), 1));
        match dir {
            NavDirection::Left => cell.column = cell.column.saturating_sub(1),
            NavDirection::Right => {
                cell.column = (cell.column + 1).min(self.window.column_count() - 1)
            }
            NavDirection::Up => cell.row = cell.row.saturating_sub(1),
            NavDirection::Down => {
                cell.row = (cell.row + 1).min(self.window.row_count().saturating_sub(1))
            }
            _ => return,
        }
        let top = cell.row as f64 * f64::from(ROW);
        scroll[1] = scroll[1]
            .min(top)
            .max(top + f64::from(ROW) - self.window.viewport[1]);
        let cols = self.table.columns();
        if cols[cell.column].pin == ColumnPin::None {
            let left = cols[1..cell.column]
                .iter()
                .map(|c| f64::from(c.size))
                .sum::<f64>();
            let clip = self.window.column_clip(ColumnPin::None);
            scroll[0] = scroll[0]
                .min(left)
                .max(left + f64::from(cols[cell.column].size) - (clip.end - clip.start));
        }
        self.focus = Some(cell);
    }
}

pub(super) struct Catalog {
    pub grid: Grid,
    pub plan: GridPlan,
    pub matrix: bool,
    pub count: usize,
    pub moved: Option<Cell>,
}
impl Catalog {
    fn new(matrix: bool) -> Result<Self> {
        let mut grid = Grid::new(if matrix {
            GridLayout::Matrix {
                row_heights: vec![84.; 8],
                column_widths: vec![118.; 12],
            }
        } else {
            GridLayout::Responsive {
                tile_width: 156.,
                tile_height: 112.,
                header_height: 36.,
            }
        })?;
        grid.set_options(
            GridOptions::default()
                .with_sticky_headers(true)
                .with_overscan(0),
        );
        grid.set_toggle_on_unmodified_click(true);
        let item = |i: usize| GridItem {
            key: fret_grid::RowKey::Uint(i as u64),
            value: UiValue::from(i as u64),
        };
        let mut count = 0;
        if matrix {
            for i in 0..96 {
                if (i * 13 % 23) < 9 {
                    grid.insert_cell(Cell::new(i / 12, i % 12), item(i))?;
                    count += 1;
                }
            }
        } else {
            let sections = (0..100)
                .map(|i| GridSection {
                    category: Some(GridCategory {
                        key: fret_grid::RowKey::Uint(i),
                        label: format!(
                            "{}   /   Volume {:02}     ·     500 assets",
                            PACKS[i as usize % 8].0,
                            i / 8 + 1
                        ),
                    }),
                    items: (0..500)
                        .map(|_| {
                            count += 1;
                            item(count - 1)
                        })
                        .collect(),
                })
                .collect();
            grid.set_sections(sections)?;
        }
        Ok(Self {
            grid,
            plan: GridPlan::default(),
            matrix,
            count,
            moved: None,
        })
    }
    pub fn hit(&self, [x, y]: [f32; 2]) -> Option<&fret_grid::GridTile> {
        self.plan.tiles.iter().rev().find(|t| {
            let r = t.rect;
            (r.x..r.x + r.width).contains(&f64::from(x))
                && (r.y..r.y + r.height).contains(&f64::from(y))
        })
    }
}

pub(super) enum View {
    Table(Box<Sheet>),
    Grid(Box<Catalog>),
}
#[derive(Clone, Copy)]
pub(super) enum Gesture {
    Scroll { axis: usize, grab: f32 },
    Resize { column: usize, width: f64 },
    Sort(usize),
    Select { cell: Cell, content: [f64; 2] },
    Transfer(Cell),
}
pub(super) struct Drag {
    pub id: u32,
    pub start: [f32; 2],
    pub gesture: Gesture,
    pub moved: bool,
}
pub(super) struct Scene {
    pub preset: &'static str,
    pub view: View,
    pub bounds: Rect,
    pub scroll: [f64; 2],
    pub hover: Option<[f32; 2]>,
    pub drag: Option<Drag>,
    pub dirty: bool,
}
impl Scene {
    pub fn new(name: &str) -> Result<Self> {
        let preset = *PRESETS
            .iter()
            .find(|&&s| s == name)
            .ok_or("Unknown asset view")?;
        let view = if name.starts_with("table-") {
            View::Table(Box::new(Sheet::new(name == "table-100k")?))
        } else {
            View::Grid(Box::new(Catalog::new(name == "grid-matrix")?))
        };
        Ok(Self {
            preset,
            view,
            bounds: Rect::default(),
            scroll: [0.; 2],
            hover: None,
            drag: None,
            dirty: true,
        })
    }
    pub fn heading(&self) -> (&'static str, &'static str) {
        match self.preset {
            "table-tree" => (
                "Studio asset tree",
                "Click a collection to collapse it. Drag IDs for rows or drag across cells for a range.",
            ),
            "table-100k" => (
                "Build archive  /  100,000 rows",
                "1,000 columns including sparse build samples. Select all to cover 100 million cells.",
            ),
            "grid-50k" => (
                "Asset catalog",
                "Click to toggle a tile. Drag a rectangle to select a group. Resize to reflow the catalog.",
            ),
            _ => (
                "Inventory matrix",
                "Drag an item to an empty slot. Use the arrow keys to jump between items.",
            ),
        }
    }
    pub fn viewport(&self) -> [f64; 2] {
        let header = if matches!(self.view, View::Table(_)) {
            HEADER
        } else {
            0.
        };
        [
            (self.bounds.width - BAR).max(1.).into(),
            (self.bounds.height - header - BAR).max(1.).into(),
        ]
    }
    pub fn layout(&mut self, tree: &mut UiTree, canvas: NodeId) -> Result<()> {
        let bounds = tree.bounds(canvas).unwrap_or_default();
        if bounds != self.bounds {
            self.bounds = bounds;
            self.dirty = true;
        }
        if !self.dirty {
            return Ok(());
        }
        let viewport = self.viewport();
        match &mut self.view {
            View::Table(s) => {
                if s.window.viewport != viewport
                    || s.window.scroll != self.scroll
                    || s.table.row_order().len() != s.window.row_count()
                    || self.drag.is_none()
                    || matches!(
                        self.drag.as_ref().map(|d| d.gesture),
                        Some(Gesture::Resize { .. })
                    )
                {
                    s.window = s.table.window_at(WindowRequest {
                        viewport,
                        scroll: self.scroll,
                        ..Default::default()
                    });
                }
                self.scroll = s.window.scroll;
            }
            View::Grid(g) => {
                g.grid.set_viewport(viewport)?;
                g.grid.scroll_to(self.scroll);
                g.plan = if g.matrix {
                    g.grid.sync_nodes(tree, canvas, &[], |_, _| {})?
                } else {
                    g.grid.plan(&[])
                };
                self.scroll = g.plan.scroll_offset;
            }
        }
        tree.mark_dirty(canvas, DirtyFlags::PAINT);
        self.dirty = false;
        Ok(())
    }
    pub fn filter(&self) -> &'static str {
        match &self.view {
            View::Table(s) => s.filter,
            _ => "",
        }
    }
    pub fn set_filter(&mut self, value: &str) -> Result<()> {
        let View::Table(s) = &mut self.view else {
            return Ok(());
        };
        let value = *STATUSES
            .iter()
            .chain(["All"].iter())
            .find(|&&v| v == value)
            .ok_or("Invalid status")?;
        s.filter = value;
        s.table.set_filters(if value == "All" {
            vec![]
        } else {
            vec![Filter::Equals {
                column: "Status".into(),
                value: value.into(),
            }]
        });
        s.focus = None;
        self.scroll[1] = 0.;
        self.clear();
        Ok(())
    }
    pub fn summary(&self) -> String {
        match &self.view {
            View::Table(s) => {
                let w = &s.window;
                let sort = s
                    .table
                    .sort_spec()
                    .iter()
                    .map(|k| {
                        format!(
                            "{} {}",
                            k.column,
                            if k.direction == SortDirection::Ascending {
                                "↑"
                            } else {
                                "↓"
                            }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Rows {}–{} of {}   ·   {} columns   ·   {}   ·   {}",
                    w.rows.first().map_or(0, |r| r.index + 1),
                    w.rows.last().map_or(0, |r| r.index + 1),
                    w.row_count(),
                    w.column_count(),
                    if sort.is_empty() {
                        "Source order"
                    } else {
                        &sort
                    },
                    if s.filter == "All" {
                        "All statuses"
                    } else {
                        s.filter
                    }
                )
            }
            View::Grid(g) => {
                let r = &g.plan.visible_rows;
                let mut msg = format!(
                    "{} items   ·   {} columns   ·   Rows {}–{} of {}",
                    g.count,
                    g.grid.lanes(),
                    r.start + 1,
                    r.end,
                    g.grid.row_count()
                );
                if let Some(cell) = g.moved {
                    msg += &format!("   ·   Moved to R{} C{}", cell.row + 1, cell.column + 1);
                }
                if let Some(keys) = g.grid.selected().exceptions() {
                    msg += &format!("   ·   All except {}", keys.len());
                }
                msg
            }
        }
    }
    pub fn selected(&self) -> (usize, &'static str) {
        match &self.view {
            View::Table(s) if s.table.selected_row_count() != 0 => {
                (s.table.selected_row_count(), "rows")
            }
            View::Table(s) => (s.table.selected_cell_count(), "cells"),
            View::Grid(g) => (g.grid.selected_view().len(), "items"),
        }
    }
    pub fn select_all(&mut self) {
        self.clear();
        match &mut self.view {
            View::Table(s) => {
                s.table.select_marquee(
                    TableMarquee {
                        target: MarqueeTarget::Cells,
                        start: [0.; 2],
                        end: s.window.content_size,
                    },
                    false,
                );
            }
            View::Grid(g) => {
                g.grid
                    .set_selection_expr(&GridSelectionExpr::all_except(0, []));
            }
        }
    }
    pub fn clear(&mut self) {
        self.cancel();
        match &mut self.view {
            View::Table(s) => s.table.clear_selection(),
            View::Grid(g) => g.grid.clear_selection(),
        }
    }
    pub fn cancel(&mut self) {
        self.hover = None;
        if let Some(Drag {
            gesture: Gesture::Select { cell, .. },
            moved: true,
            ..
        }) = self.drag.take()
        {
            match &mut self.view {
                View::Table(s) => s.table.cancel_marquee(SeatId::PRIMARY, target(cell)),
                View::Grid(g) => g.grid.cancel_marquee(SeatId::PRIMARY),
            }
        }
        self.dirty = true;
    }
    pub fn content(&self) -> [f64; 2] {
        match &self.view {
            View::Table(s) => s.window.content_size,
            View::Grid(g) => g.plan.content_size,
        }
    }
    pub fn thumb(&self, axis: usize) -> Option<(f32, f32)> {
        let viewport = self.viewport()[axis];
        let total = self.content()[axis];
        if total <= viewport {
            return None;
        }
        let track = if axis == 0 {
            self.bounds.width
        } else {
            self.bounds.height
        } - BAR;
        let length = (track * (viewport / total) as f32).max(32.).min(track);
        Some((
            (track - length) * (self.scroll[axis] / (total - viewport)) as f32,
            length,
        ))
    }
    pub fn cursor(&self) -> &'static str {
        if let Some(d) = &self.drag {
            return match d.gesture {
                Gesture::Resize { .. } => "resize",
                Gesture::Transfer(_) => "move",
                _ => "default",
            };
        }
        let Some([x, y]) = self.hover else {
            return "default";
        };
        match &self.view {
            View::Table(s) if y < HEADER && s.divider(x).is_some() => "resize",
            View::Table(s)
                if y < HEADER
                    || s.hit([x, y]).is_some_and(|c| {
                        c.column == 1
                            && s.window
                                .rows
                                .iter()
                                .any(|r| r.index == c.row && r.row.has_children)
                    }) =>
            {
                "pointer"
            }
            View::Grid(g)
                if g.hit([x, y])
                    .is_some_and(|t| matches!(t.slot, GridSlot::Item(_))) =>
            {
                "pointer"
            }
            _ => "default",
        }
    }
    fn begin(&self, p: [f32; 2]) -> Option<Gesture> {
        for axis in 0..2 {
            if p[1 - axis] >= [self.bounds.height, self.bounds.width][axis] - BAR {
                let (offset, len) = self.thumb(axis)?;
                return Some(Gesture::Scroll {
                    axis,
                    grab: if (offset..offset + len).contains(&p[axis]) {
                        p[axis] - offset
                    } else {
                        len / 2.
                    },
                });
            }
        }
        match &self.view {
            View::Table(s) if p[1] < HEADER => {
                if let Some(c) = s.divider(p[0]) {
                    Some(Gesture::Resize {
                        column: c.index,
                        width: c.width,
                    })
                } else {
                    Some(Gesture::Sort(s.column_at(p[0])?.index))
                }
            }
            View::Table(s) => Some(Gesture::Select {
                cell: s.hit(p)?,
                content: s
                    .window
                    .content_point([p[0].into(), (p[1] - HEADER).into()]),
            }),
            View::Grid(g) => {
                let tile = g.hit(p)?;
                if matches!(tile.slot, GridSlot::Header(_)) {
                    return None;
                }
                if g.matrix {
                    Some(Gesture::Transfer(tile.cell))
                } else {
                    Some(Gesture::Select {
                        cell: tile.cell,
                        content: [
                            f64::from(p[0]) + self.scroll[0],
                            f64::from(p[1]) + self.scroll[1],
                        ],
                    })
                }
            }
        }
    }
    pub fn pointer(
        &mut self,
        tree: &UiTree,
        kind: &str,
        id: u32,
        p: [f32; 2],
        mods: Modifiers,
    ) -> bool {
        if self.drag.as_ref().is_some_and(|d| d.id != id) {
            return false;
        }
        if matches!(kind, "pointercancel" | "pointerleave") {
            self.cancel();
            return false;
        }
        let inside = Rect::new(0., 0., self.bounds.width, self.bounds.height).contains(p[0], p[1]);
        self.hover = inside.then_some(p);
        if kind == "pointerdown" && inside {
            self.drag = self.begin(p).map(|gesture| Drag {
                id,
                start: p,
                gesture,
                moved: false,
            });
        }
        let Some(mut d) = self.drag.take() else {
            return false;
        };
        let delta = [p[0] - d.start[0], p[1] - d.start[1]];
        let first = !d.moved && delta[0].hypot(delta[1]) >= 3.;
        d.moved |= first;
        let up = kind == "pointerup";
        let transfer = matches!(d.gesture, Gesture::Transfer(_));
        match d.gesture {
            Gesture::Scroll { axis, grab } => {
                if let Some((_, len)) = self.thumb(axis) {
                    let travel =
                        ([self.bounds.width, self.bounds.height][axis] - BAR - len).max(1.);
                    self.scroll[axis] = f64::from(((p[axis] - grab) / travel).clamp(0., 1.))
                        * (self.content()[axis] - self.viewport()[axis]);
                }
            }
            Gesture::Resize { column, width } => {
                if let View::Table(s) = &mut self.view {
                    let c = &s.table.columns()[column];
                    let key = c.key.clone();
                    let sign = if c.pin == ColumnPin::Right { -1. } else { 1. };
                    s.table
                        .set_column_size(&key, width + sign * f64::from(delta[0]));
                }
            }
            Gesture::Sort(index) => {
                if up
                    && !d.moved
                    && let View::Table(s) = &mut self.view
                {
                    let key = s.table.columns()[index].key.clone();
                    s.table.toggle_sort_column(&key, mods.shift);
                    s.focus = None;
                    self.scroll[1] = 0.;
                }
            }
            Gesture::Select { cell, content } if d.moved => match &mut self.view {
                View::Table(s) => {
                    if first {
                        s.table.clear_selection();
                        s.focus = None;
                    }
                    let mut end = s
                        .window
                        .content_point([p[0].into(), (p[1] - HEADER).into()]);
                    for i in 0..2 {
                        if end[i] == content[i] {
                            end[i] += 0.01;
                        }
                    }
                    s.table.preview_marquee(
                        SeatId::PRIMARY,
                        TableMarquee {
                            target: target(cell),
                            start: content,
                            end,
                        },
                    );
                    if up {
                        s.table.finish_marquee(SeatId::PRIMARY, target(cell));
                    }
                }
                View::Grid(g) => {
                    if first {
                        g.grid.clear_selection();
                    }
                    let end = std::array::from_fn(|i| self.scroll[i] + f64::from(p[i]) + 0.01);
                    g.grid.preview_marquee(tree, SeatId::PRIMARY, content, end);
                    if up {
                        g.grid.finish_marquee(SeatId::PRIMARY);
                    }
                }
            },
            Gesture::Select { cell, .. } | Gesture::Transfer(cell) => {
                if up && !d.moved && inside {
                    match &mut self.view {
                        View::Table(s) => s.activate(cell, mods, false),
                        View::Grid(g) => {
                            if let Some(item) = g.grid.item_at(cell) {
                                let key = item.key.clone();
                                g.grid.select_item(&key, mods);
                            }
                        }
                    }
                }
            }
        }
        if !up {
            self.drag = Some(d);
        }
        self.dirty = true;
        !transfer
    }
    pub fn key(&mut self, key: &str, mods: Modifiers, rtl: bool) -> bool {
        let direction = match key {
            "ArrowUp" => NavDirection::Up,
            "ArrowDown" => NavDirection::Down,
            "ArrowRight" | "ArrowLeft" => {
                if (key == "ArrowRight") ^ rtl {
                    NavDirection::Right
                } else {
                    NavDirection::Left
                }
            }
            "Enter" | " " => {
                match &mut self.view {
                    View::Table(s) => s.activate(
                        s.focus.unwrap_or_else(|| {
                            Cell::new(s.window.rows.first().map_or(0, |r| r.index), 1)
                        }),
                        mods,
                        true,
                    ),
                    View::Grid(g) => {
                        if let Some(key) = g.grid.selection_cursor().cloned().or_else(|| {
                            g.plan.tiles.iter().find_map(|t| {
                                if let GridSlot::Item(k) = &t.slot {
                                    Some(k.clone())
                                } else {
                                    None
                                }
                            })
                        }) {
                            g.grid.select_item(&key, mods);
                        }
                    }
                }
                self.dirty = true;
                return true;
            }
            _ => return false,
        };
        match &mut self.view {
            View::Table(s) => s.navigate(direction, &mut self.scroll),
            View::Grid(g) => {
                g.grid.move_selection(direction, mods);
                self.scroll = g.grid.scroll_offset();
            }
        }
        self.dirty = true;
        true
    }
}
fn target(cell: Cell) -> MarqueeTarget {
    if cell.column == 0 {
        MarqueeTarget::Rows
    } else {
        MarqueeTarget::Cells
    }
}
