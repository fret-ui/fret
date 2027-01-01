//! The kits own projection, geometry, selection and stable identities. All pointer
//! coordinates here are relative to the leading edge of the workbench canvas.
use super::*;
use fret_core::{Modifiers, NavDirection, PointerId, SeatId, UiValue};
use fret_grid::{
    Cell, Grid, GridCategory, GridItem, GridLayout, GridOptions, GridPlan, GridSection,
    GridSelectionExpr, GridSlot,
};
use fret_table::{
    ColumnDef, ColumnPin, Filter, MarqueeTarget, Row, SelectionMode, SortDirection, Table,
    TableMarquee, TableRowKey, TableWindow, TableWindowBuffers, WindowRequest,
};
use std::{fmt::Write, ops::Range};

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
pub fn item_type(id: usize) -> usize {
    (id * 7 + id / 5) % TYPES.len()
}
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

const STATUS_WIDTH: f32 = 134.;
const BUILD_WIDTH: f32 = 118.;
const CENTER_MIN: f64 = 96.;

fn asset_schema(large: bool) -> Result<Table> {
    let mut columns = FIELDS
        .map(|(name, width)| ColumnDef::new(name, width))
        .to_vec();
    columns[0].set_pin(ColumnPin::Left);
    columns[0].set_max_size(140.);
    if large {
        // Sparse build samples. Only one of the 989 builds authored each asset.
        columns.extend((1..=989).map(|i| ColumnDef::new(format!("Build {i:03}"), BUILD_WIDTH)));
    }
    let mut status = ColumnDef::new("Status", STATUS_WIDTH);
    status.set_pin(ColumnPin::Right);
    status.set_max_size(180.);
    columns.push(status);
    for column in &mut columns {
        column.set_min_size(if column.pin() == ColumnPin::Right {
            110.
        } else {
            78.
        });
    }
    let mut table = Table::new(columns)?;
    table.set_row_height(ROW);
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    Ok(table)
}

fn populate_assets(table: &mut Table, large: bool) -> Result<()> {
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
                row.set_parent(Some(format!("A{:05}", i / 7 * 7 + 1).into()));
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
            row.set_cells(
                [
                    ("ID", row.key().as_str().into()),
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
                .collect(),
            );
            if large {
                row.set_cell(
                    table.columns()[FIELDS.len() + i % 989].key().clone(),
                    (bytes as i64).into(),
                );
            }
            row
        })
        .collect();
    table.set_rows(rows)?;
    Ok(())
}

// This demo projects only selectable data rows. Keep the replacement preview
// in rank space so cancellation leaves even a 100M-cell selection untouched.
struct Preview {
    target: MarqueeTarget,
    rows: Range<usize>,
    columns: [Range<usize>; 3],
}

pub(super) struct Sheet {
    pub table: Table,
    buffers: TableWindowBuffers,
    pub filter: &'static str,
    pub focus: Option<Cell>,
    preview: Option<Preview>,
}
impl Sheet {
    fn empty(large: bool) -> Result<Self> {
        let mut sheet = Self {
            table: asset_schema(large)?,
            buffers: TableWindowBuffers::default(),
            filter: "All",
            focus: None,
            preview: None,
        };
        sheet.project([1428., 640.], [0.; 2]);
        Ok(sheet)
    }
    fn reset(&mut self, large: bool) {
        self.filter = "All";
        self.focus = None;
        self.preview = None;
        let table = &mut self.table;
        table.clear_selection();
        table.set_filters(Vec::new());
        table.set_sort(Vec::new());
        for i in 0..table.columns().len() {
            let c = &table.columns()[i];
            let size = FIELDS.get(i).map_or(
                if c.pin() == ColumnPin::Right {
                    STATUS_WIDTH
                } else {
                    BUILD_WIDTH
                },
                |f| f.1,
            );
            if c.size() != size {
                table.set_column_size(&c.key().clone(), size.into());
            }
        }
        if !large {
            for i in 0..PACKS.len() {
                table.set_expanded(TableRowKey::Data(format!("A{:05}", i * 7 + 1).into()), true);
            }
            table.toggle_sort_column(&"Asset".into(), false);
            table.select_cell("A00004", "Owner", false, false);
            table.select_cell("A00005", "Size", true, false);
        }
    }
    pub fn window(&self) -> &TableWindow {
        self.buffers
            .current()
            .expect("sheet is projected on creation")
    }
    fn project(&mut self, viewport: [f64; 2], scroll: [f64; 2]) -> [f64; 2] {
        // Reserve a usable center pane even after resizing both pinned columns
        // on a wider display. Split spare space between the two resize handles.
        let columns = self.table.columns();
        let pins = [0, columns.len() - 1];
        let minimum = pins.map(|i| f64::from(columns[i].min_size()));
        let spare = (viewport[0] - CENTER_MIN - minimum.iter().sum::<f64>()).max(0.);
        let extra = (spare / 2.).floor();
        for (i, cap) in pins
            .into_iter()
            .zip([minimum[0] + extra, minimum[1] + spare - extra])
        {
            let column = &self.table.columns()[i];
            if f64::from(column.size()) > cap {
                self.table
                    .set_column_size(&column.key().clone(), cap.floor());
            }
        }
        self.table
            .window_at_into(
                WindowRequest::new(viewport).with_scroll(scroll),
                &mut self.buffers,
            )
            .scroll
    }
    pub fn selected_at(&self, cell: Cell, row: &str, column: &str) -> bool {
        if let Some(preview) = &self.preview {
            return preview.rows.contains(&cell.row())
                && (preview.target == MarqueeTarget::Rows
                    || preview.columns.iter().any(|c| c.contains(&cell.column())));
        }
        self.table.is_row_selected(row) || self.table.cell_selected(row, column)
    }
    pub fn handle(c: &fret_table::VisibleColumn) -> f32 {
        if c.pin() == ColumnPin::Right {
            c.x() as f32
        } else {
            (c.x() + c.width()) as f32 - 2.
        }
    }
    pub fn column_at(&self, x: f32) -> Option<&fret_table::VisibleColumn> {
        self.window().columns.iter().find(|c| {
            c.visible()
                && self.window().column_clip(c.pin()).contains(&f64::from(x))
                && (c.x()..c.x() + c.width()).contains(&f64::from(x))
        })
    }
    pub fn divider(&self, x: f32) -> Option<&fret_table::VisibleColumn> {
        // Prefer the painted grip on its own side of a shared seam, then
        // the pinned grip when the two expanded hit targets overlap.
        self.window()
            .columns
            .iter()
            .filter(|c| {
                let start = Self::handle(c);
                let clip = self.window().column_clip(c.pin());
                c.visible()
                    && start < clip.end as f32
                    && start + 2. > clip.start as f32
                    && (x - start - 1.).abs() <= 5.
            })
            .min_by_key(|c| {
                let start = Self::handle(c);
                (
                    !(start..start + 2.).contains(&x),
                    c.pin() == ColumnPin::None,
                )
            })
    }
    pub fn hit(&self, [x, y]: [f32; 2]) -> Option<Cell> {
        let column = self.column_at(x)?;
        let row = self
            .window()
            .rows
            .iter()
            .find(|r| (r.y()..r.y() + r.height()).contains(&f64::from(y - HEADER)))?;
        Some(Cell::new(row.index(), column.index()))
    }
    fn activate(&mut self, cell: Cell, mods: Modifiers, keyboard: bool) {
        let Some(row) = self.table.row_order().get(cell.row()).cloned() else {
            return;
        };
        let TableRowKey::Data(key) = row.key() else {
            return;
        };
        self.focus = Some(cell);
        if (keyboard || cell.column() == 1) && row.has_children() {
            self.table.set_expanded(row.key().clone(), !row.expanded());
            return;
        }
        let toggle = keyboard || mods.ctrl || mods.meta;
        if cell.column() == 0 {
            if self.table.selected_cell_count() != 0 {
                self.table.clear_selection();
            }
            self.table.select_row(key, mods.shift, toggle);
        } else {
            if self.table.selected_row_count() != 0 {
                self.table.clear_selection();
            }
            let field = self.table.columns()[cell.column()].key().clone();
            self.table.select_cell(key, &field, mods.shift, toggle);
        }
    }
    fn cursor(&self) -> Option<Cell> {
        self.focus.or_else(|| {
            let w = self.window();
            let row = w.rows.iter().find(|r| r.visible())?;
            let column = w
                .columns
                .iter()
                .find(|c| c.visible() && c.pin() == ColumnPin::None)?;
            Some(Cell::new(row.index(), column.index()))
        })
    }
    fn navigate(&mut self, dir: NavDirection, scroll: &mut [f64; 2]) {
        let Some(cell) = self.cursor() else {
            return;
        };
        let (row, column) = (cell.row(), cell.column());
        let cell = match dir {
            NavDirection::Left => Cell::new(row, column.saturating_sub(1)),
            NavDirection::Right => {
                Cell::new(row, (column + 1).min(self.window().column_count() - 1))
            }
            NavDirection::Up => Cell::new(row.saturating_sub(1), column),
            NavDirection::Down => Cell::new(
                (row + 1).min(self.window().row_count().saturating_sub(1)),
                column,
            ),
            _ => return,
        };
        self.focus = Some(cell);
        self.reveal(cell, scroll);
    }
    fn reveal(&self, cell: Cell, scroll: &mut [f64; 2]) {
        let top = cell.row() as f64 * f64::from(ROW);
        scroll[1] = scroll[1]
            .min(top)
            .max(top + f64::from(ROW) - self.window().viewport[1]);
        let cols = self.table.columns();
        if cols[cell.column()].pin() == ColumnPin::None {
            let left = cols[1..cell.column()]
                .iter()
                .map(|c| f64::from(c.size()))
                .sum::<f64>();
            let clip = self.window().column_clip(ColumnPin::None);
            scroll[0] = scroll[0]
                .max(left + f64::from(cols[cell.column()].size()) - (clip.end - clip.start))
                .min(left);
        }
    }
}

pub(super) struct Catalog {
    pub grid: Grid,
    pub plan: GridPlan,
    pub matrix: bool,
    pub count: usize,
    pub moved: Option<Cell>,
    before_drag: Option<(GridSelectionExpr, Option<fret_grid::RowKey>)>,
}
impl Catalog {
    fn empty(matrix: bool) -> Result<Self> {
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
        Ok(Self {
            grid,
            plan: GridPlan::default(),
            matrix,
            count: 0,
            moved: None,
            before_drag: None,
        })
    }
    fn populate(&mut self) -> Result<()> {
        let item =
            |i: usize| GridItem::new(fret_grid::RowKey::Uint(i as u64), UiValue::from(i as u64));
        let mut count = 0;
        if self.matrix {
            for i in 0..96 {
                if (i * 13 % 23) < 9 {
                    self.grid.insert_cell(Cell::new(i / 12, i % 12), item(i))?;
                    count += 1;
                }
            }
        } else {
            let sections = (0..100)
                .map(|i| {
                    GridSection::new(
                        (0..500)
                            .map(|_| {
                                count += 1;
                                item(count - 1)
                            })
                            .collect(),
                    )
                    .with_category(Some(GridCategory::new(
                        fret_grid::RowKey::Uint(i),
                        format!(
                            "{}   /   Volume {:02}     ·     500 assets",
                            PACKS[i as usize % 8].0,
                            i / 8 + 1
                        ),
                    )))
                })
                .collect();
            self.grid.set_sections(sections)?;
        }
        self.count = count;
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        self.grid.clear_selection();
        self.grid.scroll_to([0.; 2]);
        if self.matrix && self.moved.take().is_some() {
            let items: Vec<_> = (0..96)
                .filter_map(|i| self.grid.remove_cell(Cell::new(i / 12, i % 12)))
                .collect();
            for item in items {
                let i = item.value().as_u64().expect("matrix source index") as usize;
                self.grid.insert_cell(Cell::new(i / 12, i % 12), item)?;
            }
        }
        Ok(())
    }
    pub fn inset(&self) -> f64 {
        self.plan
            .sticky()
            .as_ref()
            .and_then(|_| self.plan.tiles().last())
            .map_or(0., |t| (t.rect().y + t.rect().height).max(0.))
    }
    fn first_visible(&self) -> Option<fret_grid::RowKey> {
        let top = self.inset();
        self.plan.tiles().iter().find_map(|t| match t.slot() {
            GridSlot::Item(key)
                if self.plan.visible_rows().contains(&t.cell().row())
                    && self.plan.visible_columns().contains(&t.cell().column())
                    && t.rect().y + t.rect().height > top =>
            {
                Some(key.clone())
            }
            _ => None,
        })
    }
    pub fn hit(&self, [x, y]: [f32; 2]) -> Option<&fret_grid::GridTile> {
        if f64::from(y) < self.inset() {
            return None;
        }
        self.plan.tiles().iter().rev().find(|t| {
            let r = t.rect();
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
    pub id: PointerId,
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
    pub summary: String,
    pub focus_label: String,
}
impl Scene {
    pub fn new(name: &str) -> Result<Self> {
        let mut scene = Self::empty(name)?;
        scene.populate()?;
        // Supply the initial footer before the bundle measures its text.
        scene.update_summary();
        Ok(scene)
    }
    pub fn empty(name: &str) -> Result<Self> {
        let preset = *PRESETS
            .iter()
            .find(|&&s| s == name)
            .ok_or("Unknown asset view")?;
        Ok(Self {
            preset,
            view: if name.starts_with("table-") {
                View::Table(Box::new(Sheet::empty(name == "table-100k")?))
            } else {
                View::Grid(Box::new(Catalog::empty(name == "grid-matrix")?))
            },
            bounds: Rect::default(),
            scroll: [0.; 2],
            hover: None,
            drag: None,
            dirty: true,
            summary: String::new(),
            focus_label: String::new(),
        })
    }
    pub fn populate(&mut self) -> Result<()> {
        match &mut self.view {
            View::Table(s) => {
                let large = self.preset == "table-100k";
                populate_assets(&mut s.table, large)?;
                s.reset(large);
                s.project(s.window().viewport, [0.; 2]);
            }
            View::Grid(g) => g.populate()?,
        }
        Ok(())
    }
    pub fn reset(&mut self) -> Result<()> {
        self.scroll = [0.; 2];
        self.dirty = true;
        match &mut self.view {
            View::Table(s) => s.reset(self.preset == "table-100k"),
            View::Grid(g) => g.reset()?,
        }
        Ok(())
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
    // All hit testing and painting use logical leading-edge coordinates.
    pub fn content_rect(&self) -> Rect {
        Rect::new(
            0.,
            0.,
            (self.bounds.width - BAR).max(0.),
            (self.bounds.height - BAR).max(0.),
        )
    }
    pub fn in_content(&self, [x, y]: [f32; 2]) -> bool {
        let r = self.content_rect();
        (0.0..r.width).contains(&x) && (0.0..r.height).contains(&y)
    }
    pub fn viewport(&self) -> [f64; 2] {
        let header = if matches!(self.view, View::Table(_)) {
            HEADER
        } else {
            0.
        };
        let r = self.content_rect();
        [r.width.max(1.).into(), (r.height - header).max(1.).into()]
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
                self.scroll = s.project(viewport, self.scroll);
            }
            View::Grid(g) => {
                // The previous plan records the last resolved position. Only a
                // subsequent input may override the anchor restored by reflow.
                let pending = self.scroll != g.plan.scroll_offset();
                g.grid.set_viewport(viewport)?;
                if pending {
                    g.grid.scroll_to(self.scroll);
                }
                g.plan = if g.matrix {
                    g.grid.sync_nodes(tree, canvas, &[], |_, _| {})?
                } else {
                    g.grid.plan(&[])
                };
                self.scroll = g.plan.scroll_offset();
            }
        }
        self.update_summary();
        self.focus_label = self.describe_focus().unwrap_or_default();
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
    fn describe_focus(&mut self) -> Option<String> {
        let state = |selected| if selected { "selected" } else { "not selected" };
        match &mut self.view {
            View::Table(s) => {
                let cell = s.focus?;
                let row = s.table.row_order().get(cell.row())?.clone();
                let TableRowKey::Data(key) = row.key() else {
                    return None;
                };
                let name = s.table.row(key)?.cell("Asset")?.as_str()?;
                let column = s.table.columns()[cell.column()].key();
                let expanded = if !row.has_children() {
                    ""
                } else if row.expanded() {
                    ", expanded"
                } else {
                    ", collapsed"
                };
                Some(format!(
                    "{name}, {column}, Row {}, Col {}, {}{expanded}",
                    cell.row() + 1,
                    cell.column() + 1,
                    state(s.selected_at(cell, key, column))
                ))
            }
            View::Grid(g) => {
                let key = g.grid.selection_cursor()?;
                let cell = g.grid.cell_of(key)?;
                let id = g.grid.item(key)?.value().as_u64()? as usize;
                Some(format!(
                    "{} {}, R{} C{}, {}",
                    TYPES[item_type(id)],
                    id + 1,
                    cell.row() + 1,
                    cell.column() + 1,
                    state(g.grid.selected_view().contains(key))
                ))
            }
        }
    }
    fn update_summary(&mut self) {
        let msg = &mut self.summary;
        msg.clear();
        match &self.view {
            View::Table(s) => {
                let w = s.window();
                write!(
                    msg,
                    "Rows {}–{} of {}   ·   {} columns   ·   ",
                    w.rows.first().map_or(0, |r| r.index() + 1),
                    w.rows.last().map_or(0, |r| r.index() + 1),
                    w.row_count(),
                    w.column_count()
                )
                .unwrap();
                if s.table.sort_spec().is_empty() {
                    msg.push_str("Source order");
                }
                for (i, k) in s.table.sort_spec().iter().enumerate() {
                    if i != 0 {
                        msg.push_str(", ");
                    }
                    let arrow = if k.direction() == SortDirection::Ascending {
                        "↑"
                    } else {
                        "↓"
                    };
                    write!(msg, "{} {arrow}", k.column()).unwrap();
                }
                msg.push_str("   ·   ");
                msg.push_str(if s.filter == "All" {
                    "All statuses"
                } else {
                    s.filter
                });
            }
            View::Grid(g) => {
                let r = &g.plan.visible_rows();
                write!(
                    msg,
                    "{} items   ·   {} columns   ·   Rows {}–{} of {}",
                    g.count,
                    g.grid.lanes(),
                    r.start + 1,
                    r.end,
                    g.grid.row_count()
                )
                .unwrap();
                if let Some(cell) = g.moved {
                    write!(
                        msg,
                        "   ·   Moved to R{} C{}",
                        cell.row() + 1,
                        cell.column() + 1
                    )
                    .unwrap();
                }
                if let Some(keys) = g.grid.selected().exceptions() {
                    write!(msg, "   ·   All except {}", keys.len()).unwrap();
                }
            }
        }
    }
    pub fn selected(&self) -> (usize, &'static str) {
        match &self.view {
            View::Table(s) if s.preview.is_some() => {
                let preview = s.preview.as_ref().unwrap();
                match preview.target {
                    MarqueeTarget::Rows => (preview.rows.len(), "rows"),
                    MarqueeTarget::Cells => (
                        preview.rows.len() * preview.columns.iter().map(Range::len).sum::<usize>(),
                        "cells",
                    ),
                }
            }
            View::Table(s) if s.table.selected_row_count() != 0 => {
                (s.table.selected_row_count(), "rows")
            }
            View::Table(s) => (s.table.selected_cell_count(), "cells"),
            View::Grid(g) => (g.grid.selected_view().len(), "items"),
        }
    }
    pub fn select_all(&mut self) {
        self.clear();
        let viewport = self.viewport();
        match &mut self.view {
            View::Table(s) => {
                self.scroll = s.project(viewport, self.scroll);
                s.table.select_marquee(
                    TableMarquee::new(MarqueeTarget::Cells, [0.; 2], s.window().content_size),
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
        self.dirty = true;
        match &mut self.view {
            View::Table(s) => s.table.clear_selection(),
            View::Grid(g) => g.grid.clear_selection(),
        }
    }
    pub fn cancel(&mut self) {
        self.hover = None;
        self.drag = None;
        match &mut self.view {
            View::Table(s) => s.preview = None,
            View::Grid(g) => {
                if let Some((prior, cursor)) = g.before_drag.take() {
                    g.grid.cancel_marquee(SeatId::PRIMARY);
                    g.grid.set_selection_expr(&prior);
                    if let Some(key) = cursor {
                        g.grid.set_selection_cursor(&key);
                        g.grid.scroll_to(self.scroll);
                    }
                }
            }
        }
        self.dirty = true;
    }
    pub fn content(&self) -> [f64; 2] {
        match &self.view {
            View::Table(s) => s.window().content_size,
            View::Grid(g) => g.plan.content_size(),
        }
    }
    pub fn thumb(&self, axis: usize) -> Option<(f32, f32)> {
        let viewport = self.viewport()[axis];
        let total = self.content()[axis];
        if total <= viewport {
            return None;
        }
        let content = self.content_rect();
        let track = [content.width, content.height][axis];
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
                        c.column() == 1
                            && s.window()
                                .rows
                                .iter()
                                .any(|r| r.index() == c.row() && r.row().has_children())
                    }) =>
            {
                "pointer"
            }
            View::Grid(g)
                if g.hit([x, y])
                    .is_some_and(|t| matches!(*t.slot(), GridSlot::Item(_))) =>
            {
                "pointer"
            }
            _ => "default",
        }
    }
    fn begin(&self, p: [f32; 2]) -> Option<Gesture> {
        let content = self.content_rect();
        for axis in 0..2 {
            if p[1 - axis] >= [content.height, content.width][axis] {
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
                        column: c.index(),
                        width: c.width(),
                    })
                } else {
                    Some(Gesture::Sort(s.column_at(p[0])?.index()))
                }
            }
            View::Table(s) => Some(Gesture::Select {
                cell: s.hit(p)?,
                content: s
                    .window()
                    .content_point([p[0].into(), (p[1] - HEADER).into()]),
            }),
            View::Grid(g) => {
                let tile = g.hit(p)?;
                if matches!(*tile.slot(), GridSlot::Header(_)) {
                    return None;
                }
                if g.matrix {
                    Some(Gesture::Transfer(tile.cell()))
                } else {
                    Some(Gesture::Select {
                        cell: tile.cell(),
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
        id: PointerId,
        p: [f32; 2],
        mods: Modifiers,
    ) -> bool {
        let inside = Rect::new(0., 0., self.bounds.width, self.bounds.height).contains(p[0], p[1]);
        let content_rect = self.content_rect();
        self.hover = self.in_content(p).then_some(p);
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
                    let travel = ([content_rect.width, content_rect.height][axis] - len).max(1.);
                    self.scroll[axis] = f64::from(((p[axis] - grab) / travel).clamp(0., 1.))
                        * (self.content()[axis] - self.viewport()[axis]);
                }
            }
            Gesture::Resize { column, width } => {
                if let View::Table(s) = &mut self.view {
                    let c = &s.table.columns()[column];
                    let key = c.key().clone();
                    let sign = if c.pin() == ColumnPin::Right { -1. } else { 1. };
                    s.table
                        .set_column_size(&key, width + sign * f64::from(delta[0]));
                }
            }
            Gesture::Sort(index) => {
                if up
                    && !d.moved
                    && let View::Table(s) = &mut self.view
                {
                    let key = s.table.columns()[index].key().clone();
                    s.table.toggle_sort_column(&key, mods.shift);
                    s.focus = None;
                    self.scroll[1] = 0.;
                }
            }
            Gesture::Select { cell, content } if d.moved => match &mut self.view {
                View::Table(s) => {
                    let mut end = s
                        .window()
                        .content_point([p[0].into(), (p[1] - HEADER).into()]);
                    for i in 0..2 {
                        if end[i] == content[i] {
                            end[i] += 0.01;
                        }
                    }
                    let marquee = TableMarquee::new(target(cell), content, end);
                    if up {
                        s.preview = None;
                        s.focus = None;
                        s.table.clear_selection();
                        s.table.select_marquee(marquee, false);
                    } else {
                        s.preview =
                            s.table
                                .marquee_ranges(marquee)
                                .map(|(rows, columns)| Preview {
                                    target: marquee.target(),
                                    rows,
                                    columns,
                                });
                    }
                }
                View::Grid(g) => {
                    if first {
                        g.before_drag =
                            Some((g.grid.selection_expr(0), g.grid.selection_cursor().cloned()));
                        g.grid.clear_selection();
                    }
                    let end = [
                        self.scroll[0]
                            + f64::from(p[0] + 0.01).clamp(0., content_rect.width.into()),
                        self.scroll[1]
                            + f64::from(p[1] + 0.01)
                                .min(content_rect.height.into())
                                .max(g.inset()),
                    ];
                    g.grid.preview_marquee(tree, SeatId::PRIMARY, content, end);
                    if up {
                        g.grid.finish_marquee(SeatId::PRIMARY);
                        g.before_drag = None;
                    }
                }
            },
            Gesture::Select { cell, .. } | Gesture::Transfer(cell) => {
                if up && !d.moved && self.hover.is_some() {
                    match &mut self.view {
                        View::Table(s) => s.activate(cell, mods, false),
                        View::Grid(g) => {
                            if let Some(item) = g.grid.item_at(cell) {
                                let key = item.key().clone();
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
                    View::Table(s) => {
                        if let Some(cell) = s.cursor() {
                            s.reveal(cell, &mut self.scroll);
                            s.activate(cell, mods, true);
                        }
                    }
                    View::Grid(g) => {
                        if let Some(key) = g
                            .grid
                            .selection_cursor()
                            .cloned()
                            .or_else(|| g.first_visible())
                        {
                            g.grid.set_selection_cursor(&key);
                            g.grid.select_item(&key, mods);
                            self.scroll = g.grid.scroll_offset();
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
                if g.grid.selection_cursor().is_none() {
                    let Some(key) = g.first_visible() else {
                        return true;
                    };
                    g.grid.set_selection_cursor(&key);
                }
                g.grid.move_selection(direction, mods);
                self.scroll = g.grid.scroll_offset();
            }
        }
        self.dirty = true;
        true
    }
}
fn target(cell: Cell) -> MarqueeTarget {
    if cell.column() == 0 {
        MarqueeTarget::Rows
    } else {
        MarqueeTarget::Cells
    }
}
