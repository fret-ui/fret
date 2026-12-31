//! Virtual table and grid frames, from controller input to offscreen completion.
//! `--capture-dir <path>` writes representative frames after sampling.
#![forbid(unsafe_code)]

use fret_base::{BaseRuntime, PoolChange};
use fret_bench::{
    Report,
    fret_support::{
        FrameOutput,
        offscreen::{Offscreen, check_glyphs},
    },
    print_reports,
    profile::{ChromeTraceRecorder, FrameTimeline, measure_frame, profile_with},
    quantile, samples_or, scroll_offset, wanted, warmup,
};
use fret_core::{
    Modifiers, NodeId, NodeKind, NodeStyle, PseudoState, SeatId, UiTree, UiValue,
    layout::{LayoutPass, Length, Position, ViewportMetrics},
    paint::extract_draw_list,
    text::{TextStyle, TextVerticalAlign},
};
use fret_data::{
    DataStore, blueprint::parse_blueprint_with_tags, patch::MountOptions, runtime::MountedBundle,
};
use fret_grid::{
    Cell, Grid, GridCategory, GridItem, GridLayout, GridOptions, GridSection, GridSelectionExpr,
    GridSlot, RowKey,
};
use fret_render::{Color, UiSurface};
use fret_table::{
    CellKey, ColumnDef, ColumnPin, DATA_TABLE_TAG, MarqueeTarget, Row, SelectionMode, SortColumn,
    SortDirection, Table, TableMarquee, TableNodeChange, TableRowKey, TableWindow,
    TableWindowBuffers, Tables, WindowRequest,
};
use serde::Serialize;
use serde_json::json;
use smol_str::{SmolStr, format_smolstr};
use std::{
    env,
    path::{Path, PathBuf},
    time::Instant,
};

const WIDTH: f64 = 1280.;
const HEIGHT: f64 = 720.;
const SCALE: f32 = 2.;
const SIZE: [u32; 2] = [
    (WIDTH as f32 * SCALE) as u32,
    (HEIGHT as f32 * SCALE) as u32,
];
const ROWS: usize = 100_000;
const WIDE: usize = 1_000;
const COL: f64 = 128.;
const ROW: f64 = 34.;
const BODY: f64 = HEIGHT - 40.;
const ASSETS: usize = 50_000;
const PER_SECTION: usize = 80;
const SIDE: usize = 200;
const BIN: [f64; 2] = [128., 72.];

#[derive(Default, Debug, Serialize)]
struct Window {
    visible_rows: usize,
    visible_columns: usize,
    scroll: [f64; 2],
    selected: usize,
}

struct Surface {
    tree: UiTree,
    root: NodeId,
    output: FrameOutput,
}

impl Surface {
    fn new(tree: UiTree, root: NodeId) -> Self {
        // FrameOutput registers Noto Sans Regular as the generic sans-serif family.
        Self {
            tree,
            root,
            output: FrameOutput::default(),
        }
    }

    fn layout(&mut self) {
        let (width, height) = (WIDTH as f32, HEIGHT as f32);
        self.tree.layout(
            LayoutPass::new(ViewportMetrics::new([width, height]))
                .for_surface(UiSurface::Offscreen {
                    width,
                    height,
                    scale_factor: SCALE,
                })
                .with_text(&mut self.output.text, SCALE),
        );
    }

    fn paint(&mut self) {
        let FrameOutput { text, paint, list } = &mut self.output;
        extract_draw_list(&self.tree, self.root, text, paint, SCALE, list);
        self.tree.clear_dirty();
    }
}

fn rgb(hex: u32) -> Color {
    Color::from_srgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255)
}

fn label(tree: &mut UiTree, id: NodeId, text: SmolStr, size: f32, ink: u32, fill: u32) {
    let mut node = tree.node_mut(id).unwrap();
    node.set_text(text).unwrap();
    node.set_text_style(Some(TextStyle::default().with(|style| {
        style.font_size = Length::Px(size);
        style.wrap = false;
    })))
    .unwrap();
    node.edit_style(|style| {
        style.padding.left = Some(Length::Px(12.));
        style.text_color = rgb(ink);
        style.background = rgb(fill);
    })
    .unwrap();
    tree.set_text_vertical_align(id, Some(TextVerticalAlign::Center));
}

trait Workload {
    fn input(&mut self, i: usize);
    fn sync(&mut self, tree: &mut UiTree) -> Window;
}

const TABLE_SOURCE: &str = r#"@fret(1)
component Body() wraps headless::DataTable {
    scroll_view(key: "body", w: 1280px, h: 680px, axis: .y, row_height: 34px)
}
export component Main() {
    col(w: 1280px, h: 720px, bg: #101723) {
        host_slot(key: "columns", w: 1280px, h: 40px, overflow: .clip)
        Body()
    }
}
"#;
const FIELDS: [&str; 16] = [
    "Order",
    "Account",
    "Warehouse",
    "Channel",
    "Units",
    "Weight",
    "Carrier",
    "Route",
    "Packed",
    "ETA",
    "Priority",
    "Batch",
    "Tax",
    "Freight",
    "Total",
    "Status",
];
const STATES: [&str; 4] = ["In transit", "Delivered", "Packing", "On hold"];

// The sort and facet fields are materialized. Derive the remaining display fields
// from stable source keys when the kit binds a resident cell, including wide sheets.
fn model(wide: bool) -> Table {
    let columns = if wide {
        (0..WIDE)
            .map(|i| ColumnDef::new(format_smolstr!("Week {}", i + 1), COL as f32))
            .collect()
    } else {
        FIELDS
            .iter()
            .enumerate()
            .map(|(i, &name)| {
                let mut column = ColumnDef::new(name, COL as f32);
                column.pin = match i {
                    0 | 1 => ColumnPin::Left,
                    14 | 15 => ColumnPin::Right,
                    _ => ColumnPin::None,
                };
                column
            })
            .collect()
    };
    let mut table = Table::new(columns).unwrap();
    table.set_row_height(ROW as f32);
    table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
    let rows = (0..ROWS)
        .map(|i| {
            let mut row = Row::new(format_smolstr!("{i}"));
            if !wide {
                row.cells.insert("Order".into(), UiValue::U64(i as u64));
                row.cells.insert("Status".into(), STATES[i % 4].into());
            }
            row
        })
        .collect();
    table.set_rows(rows).unwrap();
    if !wide {
        table.set_sort(vec![SortColumn {
            column: "Order".into(),
            direction: SortDirection::Descending,
        }]);
        let facets = table.column_facets("Status").unwrap();
        assert_eq!(facets.unique_counts.len(), STATES.len());
    }
    table
}

fn bind_cell(tree: &mut UiTree, change: TableNodeChange<'_>) {
    let TableNodeChange::Cell(PoolChange::Bind { key, node, .. }) = change else {
        return;
    };
    let i: usize = key.row.parse().unwrap();
    let field = key.column.as_str();
    let text = match field {
        "Order" => format_smolstr!("SO-{}", 100_000 + i),
        "Account" => ["Arc Studio", "Halcyon", "Juniper", "Ridge Co.", "Northstar"][i % 5].into(),
        "Warehouse" => [
            "Oakland", "Seattle", "Denver", "Austin", "Portland", "Boston",
        ][i % 6]
            .into(),
        "Channel" => ["Wholesale", "Retail", "Web"][i % 3].into(),
        "Units" => format_smolstr!("{} pcs", i * 7 % 90 + 1),
        "Weight" => format_smolstr!("{}.{} kg", i * 13 % 80 + 1, i % 10),
        "Carrier" => ["UPS", "DHL", "FedEx"][i / 3 % 3].into(),
        "Route" => format_smolstr!("West {:02}", i % 18 + 1),
        "Packed" => format_smolstr!("May {:02}", 1 + i % 24),
        "ETA" => format_smolstr!("May {:02}", 4 + i % 24),
        "Priority" => ["Standard", "Express", "Next day"][i % 3].into(),
        "Batch" => format_smolstr!("B-{:04}", i / 12),
        "Tax" => format_smolstr!("${}.00", 1 + i % 34),
        "Freight" => format_smolstr!("${}.50", 6 + i % 23),
        "Total" => format_smolstr!("${}.{:02}", 100 + i * 73 % 9100, i * 17 % 100),
        "Status" => STATES[i % 4].into(),
        _ => {
            let week: usize = field.strip_prefix("Week ").unwrap().parse().unwrap();
            format_smolstr!("{}.{:02}", (i * 13 + week * 23) % 9000, i % 100)
        }
    };
    let ink = match field {
        "Order" => 0x99c7ff,
        "Status" => [0x8cc6ff, 0x68e0be, 0xc6acff, 0xffc880][i % 4],
        _ => 0xe1e7f1,
    };
    let pinned = matches!(field, "Order" | "Account" | "Total" | "Status");
    let stripe = if pinned {
        [0x1f3045, 0x22354a]
    } else {
        [0x141e2c, 0x192434]
    };
    label(tree, node, text, 14., ink, stripe[i % 2]);
}

struct TableScene {
    _controls: BaseRuntime,
    _store: DataStore,
    _mount: MountedBundle,
    tables: Tables,
    body: NodeId,
    header: NodeId,
    headings: Vec<NodeId>,
    buffers: TableWindowBuffers,
    scroll: [f64; 2],
    marquee: bool,
    selected: usize,
}

impl TableScene {
    fn new(marquee: bool) -> (Surface, Self) {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut controls = BaseRuntime::default();
        let tags = [DATA_TABLE_TAG];
        let mount = parse_blueprint_with_tags(TABLE_SOURCE, &tags)
            .unwrap()
            .compile(&tags)
            .unwrap()
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        controls.attach(&mut tree, &mut store, &mount).unwrap();
        let root = mount.root();
        let body = tree.find_by_key(root, "body").unwrap();
        let header = mount.host_slot("columns").unwrap();
        let mut tables = Tables::default();
        let delta = mount.take_delta(&mut store);
        tables.apply_delta(&mut tree, &store, Some(&mount), &delta, |_, _| {});
        tables.get_mut(body).unwrap().table = model(marquee);
        (
            Surface::new(tree, root),
            Self {
                _controls: controls,
                _store: store,
                _mount: mount,
                tables,
                body,
                header,
                headings: Vec::new(),
                buffers: TableWindowBuffers::default(),
                scroll: [0.; 2],
                marquee,
                selected: 0,
            },
        )
    }

    fn window(&mut self, tree: &mut UiTree) -> &TableWindow {
        let mounted = self.tables.get_mut(self.body).unwrap();
        let window = mounted
            .sync_window_into(
                tree,
                WindowRequest {
                    viewport: [WIDTH, BODY],
                    scroll: self.scroll,
                    overscan: [1, 1],
                    ..Default::default()
                },
                &mut self.buffers,
                bind_cell,
            )
            .unwrap();
        if self.headings.is_empty() || !self.marquee {
            sync_headings(tree, self.header, &mut self.headings, window);
        }
        if self.marquee {
            for row in window.rows.iter().filter(|r| r.visible) {
                let TableRowKey::Data(key) = &row.row.key else {
                    unreachable!()
                };
                for col in window.columns.iter().filter(|c| c.visible) {
                    let cell = CellKey {
                        row: key.clone(),
                        column: col.key.clone(),
                    };
                    let id = mounted.cell_node(&cell).unwrap();
                    let selected = tree.pseudo_state(id).contains(PseudoState::SELECTED);
                    let fill = if selected { 0x22518a } else { 0x141e2c };
                    tree.node_mut(id)
                        .unwrap()
                        .set_background(rgb(fill))
                        .unwrap();
                }
            }
        }
        window
    }
}

fn sync_headings(
    tree: &mut UiTree,
    header: NodeId,
    headings: &mut Vec<NodeId>,
    window: &TableWindow,
) {
    // Use the actual projected x positions. Opaque pinned headings cover
    // the partially visible scrolling columns exactly as the body clips do.
    let mut used = 0;
    for col in window.columns.iter().filter(|c| c.visible) {
        let title = if col.key == "Order" {
            "Order (desc)".into()
        } else {
            col.key.clone()
        };
        if used == headings.len() {
            let id = tree
                .spawn_child(header, NodeKind::Box, NodeStyle::default())
                .unwrap();
            label(tree, id, title, 13., 0xb6dcff, 0x2a405a);
            headings.push(id);
        } else {
            let id = headings[used];
            if !matches!(tree.kind(id), Some(NodeKind::Text(t)) if t == &title) {
                tree.node_mut(id).unwrap().set_text(title).unwrap();
            }
        }
        let node = headings[used];
        used += 1;
        tree.node_mut(node)
            .unwrap()
            .edit_style(|s| {
                s.position = Position::Absolute;
                s.inset.left = Some(Length::Px(col.x as f32));
                s.inset.top = Length::Px(0.);
                s.width = Length::Px(col.width as f32);
                s.height = Length::Px(40.);
                s.z_index = i32::from(col.pin != ColumnPin::None);
            })
            .unwrap();
    }
    for (i, &node) in headings.iter().enumerate() {
        tree.node_mut(node)
            .unwrap()
            .set_opacity(if i < used { 1. } else { 0. })
            .unwrap();
    }
}

impl Workload for TableScene {
    fn input(&mut self, i: usize) {
        let max_y = ROWS as f64 * ROW - BODY;
        if !self.marquee {
            let fraction = (1. - (i as f64 * std::f64::consts::PI / 64.).cos()) / 2.;
            self.scroll = [
                (FIELDS.len() as f64 * COL - WIDTH) * fraction,
                max_y * fraction,
            ];
            return;
        }
        let max_x = WIDE as f64 * COL;
        const TOP_ROW: usize = 87_500;
        self.scroll = [(max_x - WIDTH) / 2., TOP_ROW as f64 * ROW];
        let table = &mut self.tables.get_mut(self.body).unwrap().table;
        // Two independent corners. Their contributions grow, overlap and retract
        // without committing or enumerating the covered cells.
        let span = 32 - (i % 64).abs_diff(32);
        // Only the peak covers the entire viewport. Consecutive full frames
        // would completely mask the second seat's moving corner.
        let extent = if span == 32 {
            WIDE
        } else {
            40 + span * (TOP_ROW / 100 - 40) / 31
        };
        for (seat, start, x, y) in [
            (SeatId::PRIMARY, [0., 0.], extent, extent * 100),
            (
                SeatId(2),
                [max_x, ROWS as f64 * ROW],
                496 + span % 9,
                TOP_ROW + 1 + span % 19,
            ),
        ] {
            table.preview_marquee(
                seat,
                TableMarquee {
                    target: MarqueeTarget::Cells,
                    start,
                    end: [x as f64 * COL, y as f64 * ROW],
                },
            );
        }
        self.selected = table.selected_cell_count();
    }

    fn sync(&mut self, tree: &mut UiTree) -> Window {
        let selected = self.selected;
        let window = self.window(tree);
        Window {
            visible_rows: window.rows.iter().filter(|r| r.visible).count(),
            visible_columns: window.columns.iter().filter(|c| c.visible).count(),
            scroll: window.scroll,
            selected,
        }
    }
}

fn catalog() -> Grid {
    let mut grid = Grid::new(GridLayout::Responsive {
        tile_width: 160.,
        tile_height: 78.,
        header_height: 48.,
    })
    .unwrap();
    grid.set_options(GridOptions::default().with_sticky_headers(true));
    grid.set_viewport([WIDTH, HEIGHT]).unwrap();
    let categories = [
        "Architecture",
        "Materials",
        "Vegetation",
        "Vehicles",
        "Lighting",
    ];
    let assets = ["Pavilion", "Limestone", "Cypress", "Roadster", "Lantern"];
    let sections = (0..ASSETS / PER_SECTION)
        .map(|section| {
            let group = section % categories.len();
            let category = GridCategory {
                key: RowKey::Uint(section as u64),
                label: format!(
                    "{}   /   Collection {:03}     ·     {PER_SECTION} assets",
                    categories[group],
                    section + 1
                ),
            };
            let items = (0..PER_SECTION)
                .map(|n| {
                    let id = section * PER_SECTION + n;
                    let kind = ["GLB", "USD", "FBX"][id % 3];
                    GridItem {
                        key: RowKey::Uint(id as u64),
                        value: format!(
                            "{} {:03}\n{kind}   ·   {} MB",
                            assets[group],
                            n + 1,
                            (id * 17) % 90 + 1
                        )
                        .into(),
                    }
                })
                .collect();
            GridSection {
                category: Some(category),
                items,
            }
        })
        .collect();
    grid.set_sections(sections).unwrap();
    let selection = GridSelectionExpr::all_except(1, [3, 21, 57, 49_999].map(RowKey::Uint));
    assert!(grid.set_selection_expr(&selection));
    grid
}

fn inventory() -> Grid {
    let mut grid = Grid::new(GridLayout::Matrix {
        row_heights: vec![BIN[1]; SIDE],
        column_widths: vec![BIN[0]; SIDE],
    })
    .unwrap();
    grid.set_viewport([WIDTH, HEIGHT]).unwrap();
    let parts = ["Valve", "Gasket", "Coupler", "Rotor", "Bearing", "Spring"];
    for row in 0..SIDE {
        for column in 0..SIDE {
            let id = row * SIDE + column;
            let mix = row * 37 + column * 11 + row * column % 17;
            if mix % 7 < 2 {
                let part = parts[mix % parts.len()];
                grid.insert_cell(
                    Cell::new(row, column),
                    GridItem {
                        key: RowKey::Uint(id as u64),
                        value: format!("{part}\n{:05}  ·  {} pcs", id, mix % 96 + 1).into(),
                    },
                )
                .unwrap();
            }
        }
    }
    grid
}

struct GridScene {
    grid: Grid,
    host: NodeId,
    width: f64,
    matrix: bool,
    selected: usize,
    hover: Option<GridSlot>,
    previous: Option<NodeId>,
    binds: Vec<(NodeId, GridSlot)>,
}

impl GridScene {
    fn new(matrix: bool) -> (Surface, Self) {
        let grid = if matrix { inventory() } else { catalog() };
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(WIDTH as f32);
                s.height = Length::Px(HEIGHT as f32);
                s.background = rgb(0x0e1521);
            }),
        );
        let host = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.position = Position::Absolute;
                    s.height = Length::Px(HEIGHT as f32);
                    s.overflow_x = fret_core::layout::Overflow::Clip;
                    s.overflow_y = fret_core::layout::Overflow::Clip;
                }),
            )
            .unwrap();
        (
            Surface::new(tree, root),
            Self {
                grid,
                host,
                width: WIDTH,
                matrix,
                selected: 0,
                hover: None,
                previous: None,
                binds: Vec::new(),
            },
        )
    }
}

impl Workload for GridScene {
    fn input(&mut self, i: usize) {
        let grid = &mut self.grid;
        if self.matrix {
            let [w, h] = grid.content_size();
            let x = scroll_offset(i, 40., w - WIDTH);
            let y = scroll_offset(i, 24., h - HEIGHT);
            grid.scroll_to([x, y]);
            let row = (y / BIN[1]) as usize + 1;
            let col = (x / BIN[0]) as usize + 1;
            // Hit a populated bin in the visible interior, skipping empty slots.
            let (cell, key) = (0..64)
                .find_map(|n| {
                    let n = (i * 7 + n) % 64;
                    let cell = Cell::new(row + n / 8, col + n % 8);
                    grid.item_at(cell).map(|item| (cell, item.key.clone()))
                })
                .expect("occupied inventory bin");
            assert_eq!(grid.cell_of(&key), Some(cell));
            grid.select_item(&key, Modifiers::default());
            self.hover = Some(GridSlot::Item(key));
        } else {
            self.width = [WIDTH, 1120., 960., 1120.][i / 12 % 4];
            grid.set_viewport([self.width, HEIGHT]).unwrap();
            grid.scroll_to([0., scroll_offset(i, 58.5, grid.content_size()[1] - HEIGHT)]);
        }
        self.selected = grid.selected_view().len();
    }

    fn sync(&mut self, tree: &mut UiTree) -> Window {
        if let Some(node) = self.previous.take() {
            tree.set_pseudo_state(node, PseudoState::HOVERED, false);
            tree.node_mut(node)
                .unwrap()
                .set_background(rgb(0x20465a))
                .unwrap();
        }
        tree.node_mut(self.host)
            .unwrap()
            .edit_style(|s| {
                s.width = Length::Px(self.width as f32);
                s.inset.left = Some(Length::Px(((WIDTH - self.width) / 2.) as f32));
            })
            .unwrap();
        let plan = self
            .grid
            .sync_nodes_borrowed(tree, self.host, &[], |_, change| {
                if let PoolChange::Bind { node, key, .. } = change {
                    self.binds.push((node, key.clone()));
                }
            })
            .unwrap();
        let window = Window {
            visible_rows: plan.visible_rows.len(),
            visible_columns: plan.visible_columns.len(),
            scroll: plan.scroll_offset,
            selected: self.selected,
        };
        // Read the bound payloads once the borrow of the grid's plan has ended.
        for (node, slot) in self.binds.drain(..) {
            let (text, size, ink, fill): (SmolStr, _, _, _) = match slot {
                GridSlot::Header(key) => (
                    self.grid.category(&key).unwrap().label.as_str().into(),
                    17.,
                    0xc9e4ff,
                    0x283d59,
                ),
                GridSlot::Item(key) => {
                    let item = self.grid.item(&key).unwrap();
                    let fill = if self.matrix {
                        0x20465a
                    } else if self.grid.selected_view().contains(&key) {
                        0x1b354f
                    } else {
                        0x19222f
                    };
                    (item.value.as_str().unwrap().into(), 14., 0xe1f3ff, fill)
                }
                GridSlot::Empty(cell) => {
                    let code = format_smolstr!("{:03} / {:03}", cell.row + 1, cell.column + 1);
                    (code, 13., 0x8b9cb4, 0x151f2e)
                }
            };
            label(tree, node, text, size, ink, fill);
            tree.node_mut(node)
                .unwrap()
                .set_border(1., rgb(0x0e1521))
                .unwrap();
        }
        if let Some(slot) = &self.hover {
            let node = self.grid.node(slot).expect("visible selection");
            tree.set_pseudo_state(node, PseudoState::HOVERED, true);
            tree.node_mut(node)
                .unwrap()
                .set_background(rgb(0x196ba1))
                .unwrap();
            self.previous = Some(node);
        }
        window
    }
}

const SCROLL: &str = "TableVirtualScroll100k";
const MARQUEE: &str = "TableCellMarquee100M";
const CATALOG: &str = "GridAssetCatalog50k";
const MATRIX: &str = "GridSparseInventoryMatrix";

fn step(surface: &mut Surface, scene: &mut impl Workload, i: usize) -> Window {
    scene.input(i);
    let window = scene.sync(&mut surface.tree);
    surface.layout();
    surface.paint();
    check_glyphs(&surface.output.list);
    window
}

fn run(
    gpu: &mut Offscreen,
    trace: &mut ChromeTraceRecorder,
    id: &'static str,
    (mut surface, mut scene): (Surface, impl Workload),
    dir: Option<&Path>,
) -> Report {
    // Exercise both occupancy extremes before sampling. The first fully selected
    // viewport grows the retained per-node state even though preview itself is lazy.
    if id == MARQUEE {
        step(&mut surface, &mut scene, 0);
        step(&mut surface, &mut scene, 32);
    }
    let mut window = step(&mut surface, &mut scene, 0);
    let warm = warmup();
    let count = samples_or(128);
    let mut input_max_bytes = 0;
    let mut submit = Vec::with_capacity(count);
    let mut wait = Vec::with_capacity(count);
    let report = profile_with(id, warm, count, None, trace, |i| {
        let mut sample = (0, 0., 0.);
        let measured = measure_frame(|| {
            let start = Instant::now();
            let mut updated = start;
            let mut laid_out = start;
            let alloc = allocation_counter::measure(|| {
                // Nested counters contribute to the enclosing full CPU measurement.
                sample.0 = allocation_counter::measure(|| scene.input(i)).bytes_total;
                updated = Instant::now();
                window = scene.sync(&mut surface.tree);
                surface.layout();
                laid_out = Instant::now();
                surface.paint();
            });
            let painted = Instant::now();
            let (metrics, prepared, submitted, completed) =
                gpu.render_with_submission(&surface.output);
            sample.1 = (submitted - prepared).as_secs_f64() * 1000.;
            sample.2 = (completed - submitted).as_secs_f64() * 1000.;
            (
                metrics,
                FrameTimeline {
                    setup: None,
                    input: start..updated,
                    controls: updated..updated,
                    vm_flush: updated..updated,
                    layout_text: updated..laid_out,
                    paint_extract: laid_out..painted,
                    wgpu_prepare: painted..prepared,
                    wgpu_render: prepared..completed,
                },
                alloc.bytes_total,
            )
        });
        if i >= warm {
            input_max_bytes = input_max_bytes.max(sample.0);
            submit.push(sample.1);
            wait.push(sample.2);
        }
        measured
    });
    let profile = report.profile().unwrap();
    let stages = &profile.stage_breakdown;
    let draws = profile.gpu_metrics.draw_calls;
    check_glyphs(&surface.output.list);
    assert!(draws > 0 && window.visible_rows > 0 && window.visible_columns > 0);
    eprintln!(
        "{id:<27} {:>8.4} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {draws:>6} {:>5} {:>5} {:>10}",
        stages.input.p50_ms,
        stages.layout_text.p50_ms,
        stages.paint_extract.p50_ms,
        stages.wgpu_prepare.p50_ms,
        stages.wgpu_render.p50_ms,
        stages.total.p50_ms,
        window.visible_rows,
        window.visible_columns,
        profile.cpu_max_allocated_bytes
    );
    if id == MARQUEE {
        assert_eq!(input_max_bytes, 0, "warmed multi-seat previews and count");
        eprintln!(
            "  Two previews and union count, p95 {:.4} ms, max {input_max_bytes} B",
            stages.input.p95_ms
        );
        assert!(
            stages.input.p95_ms < 1.,
            "multi-seat preview p95 exceeded 1 ms"
        );
    }
    let details = json!({
        "gpu": gpu.receipt(), "logical_size": [WIDTH, HEIGHT], "physical_size": SIZE, "dpr": SCALE,
        "last_frame": window, "commands": surface.output.list.commands().len(),
        "glyphs": surface.output.list.glyphs().len(), "input_max_allocated_bytes": input_max_bytes,
        "layout_stage": "resident node synchronization and text layout",
        "encode_submit_ms": {"p50": quantile(&mut submit, 500), "p95": quantile(&mut submit, 950)},
        "wait_and_recall_ms": {"p50": quantile(&mut wait, 500), "p95": quantile(&mut wait, 950)},
    });
    if let Some(dir) = dir
        && id != MARQUEE
    {
        let (name, frame) = match id {
            SCROLL => ("table_100k", 32),
            CATALOG => ("grid_50k", 7),
            MATRIX => ("grid_matrix", 47),
            _ => unreachable!(),
        };
        step(&mut surface, &mut scene, frame);
        gpu.render(&surface.output);
        gpu.capture(dir, name);
    }
    report.with_details(details)
}

fn main() {
    let mut args = env::args_os().skip(1);
    let mut dir = None;
    while let Some(arg) = args.next() {
        assert_eq!(
            arg, "--capture-dir",
            "usage: table-bench [--capture-dir <path>]"
        );
        let path = PathBuf::from(args.next().expect("missing capture directory"));
        std::fs::create_dir_all(&path).expect("create capture directory");
        dir = Some(path);
    }
    let mut gpu = Offscreen::new(SIZE, false)
        .expect("offscreen wgpu adapter")
        .with_scale_factor(SCALE);
    let mut trace = ChromeTraceRecorder::from_env();
    let mut reports = Vec::new();
    eprintln!("Host p50 ms, max draws and CPU bytes, last visible rows and columns");
    eprintln!(
        "{:<27}    input   layout    paint  prepare   render    total  draws  rows  cols      bytes",
        "Case"
    );
    for id in [SCROLL, MARQUEE, CATALOG, MATRIX] {
        if wanted(id) {
            let report = match id {
                SCROLL | MARQUEE => run(
                    &mut gpu,
                    &mut trace,
                    id,
                    TableScene::new(id == MARQUEE),
                    dir.as_deref(),
                ),
                _ => run(
                    &mut gpu,
                    &mut trace,
                    id,
                    GridScene::new(id == MATRIX),
                    dir.as_deref(),
                ),
            };
            reports.push(report);
        }
    }
    assert!(!reports.is_empty(), "unknown FRET_BENCH_WORKLOAD");
    trace.write().expect("write Chrome trace");
    print_reports("table-bench", &reports);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::DrawCmd;

    fn check_frame(surface: &Surface) {
        let list = &surface.output.list;
        assert!(
            list.commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. }))
        );
        assert!(
            list.commands()
                .iter()
                .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { .. }))
        );
        assert!(list.glyphs().len() > 100);
        assert!(
            list.glyphs()
                .iter()
                .all(|g| g.x.is_finite() && g.y.is_finite())
        );
    }

    #[test]
    fn sorted_orders_scroll_both_axes_between_fixed_panes() {
        let (mut surface, mut scene) = TableScene::new(false);
        let mut first = Vec::new();
        for i in [0, 15, 32, 64] {
            let visible = step(&mut surface, &mut scene, i);
            check_frame(&surface);
            assert!(visible.visible_rows >= 20 && visible.visible_columns >= 10);
            let window = scene.window(&mut surface.tree);
            assert_eq!((window.row_count(), window.column_count()), (100_000, 16));
            let pins: Vec<_> = window
                .columns
                .iter()
                .filter(|c| c.pin != ColumnPin::None)
                .map(|c| (c.key.as_str(), c.pin, c.x))
                .collect();
            assert_eq!(
                pins,
                [
                    ("Order", ColumnPin::Left, 0.),
                    ("Account", ColumnPin::Left, 128.),
                    ("Total", ColumnPin::Right, 1024.),
                    ("Status", ColumnPin::Right, 1152.)
                ]
            );
            let row = window.rows.iter().find(|r| r.visible).unwrap();
            let column = window
                .columns
                .iter()
                .find(|c| c.visible && c.pin == ColumnPin::None)
                .unwrap();
            first.push((row.row.key.clone(), column.index));
        }
        assert_eq!(first[0], (TableRowKey::Data("99999".into()), 2));
        assert_eq!(first[3], (TableRowKey::Data("19".into()), 8));
    }

    #[test]
    fn hundred_million_cells_preview_two_seats_without_allocating() {
        let (mut surface, mut scene) = TableScene::new(true);
        let initial = step(&mut surface, &mut scene, 0);
        assert_eq!(initial.selected, 40 * 4000 + 504 * 12_499);
        let window = scene.window(&mut surface.tree);
        assert_eq!(
            (window.row_count(), window.column_count()),
            (100_000, 1_000)
        );
        assert!(window.rows.len() < 30 && window.columns.len() < 20);
        let alloc = allocation_counter::measure(|| {
            for i in 1..=64 {
                scene.input(i);
                let t = 32 - i.abs_diff(32);
                let a = if t == 32 { 1000 } else { 40 + t * 835 / 31 };
                let (width, height) = (504 - t % 9, 12_499 - t % 19);
                let overlap =
                    (a + width).saturating_sub(1000) * (a * 100 + height).saturating_sub(100_000);
                assert_eq!(scene.selected, 100 * a * a + width * height - overlap);
            }
        });
        assert_eq!((alloc.bytes_total, alloc.count_total), (0, 0));
        assert_eq!(step(&mut surface, &mut scene, 32).selected, 100_000_000);
        check_frame(&surface);
        assert_eq!(
            step(&mut surface, &mut scene, 64).selected,
            initial.selected
        );
        check_frame(&surface);
        // Inspect the actual selected fills after extraction, including the
        // transitions into and out of the all-selected frame.
        fn painted(surface: &Surface) -> usize {
            let commands = surface.output.list.commands();
            commands
                .iter()
                .filter(
                    |cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == rgb(0x22518a)),
                )
                .count()
        }
        let mut previous = painted(&surface);
        assert!(previous > 0);
        let frames = allocation_counter::measure(|| {
            for i in 1..=64 {
                step(&mut surface, &mut scene, i);
                let current = painted(&surface);
                assert_ne!(current, previous, "visible selection at frame {i}");
                previous = current;
            }
        });
        assert_eq!(frames.bytes_total, 0, "warmed CPU through paint");
    }

    #[test]
    fn catalog_reflows_with_sticky_headers_and_a_lazy_count() {
        let (mut surface, mut scene) = GridScene::new(false);
        let sections = scene.grid.sections().unwrap();
        assert_eq!(
            sections.iter().map(|s| s.items.len()).sum::<usize>(),
            50_000
        );
        assert!(scene.grid.selection_expr(1).is_all_except());
        for (i, lanes) in [(8, 8), (12, 7), (24, 6), (48, 8)] {
            let window = step(&mut surface, &mut scene, i);
            check_frame(&surface);
            assert_eq!(window.visible_columns, lanes);
            assert!(scene.grid.plan(&[]).sticky.is_some());
            assert_eq!(window.selected, 49_996);
            let alloc = allocation_counter::measure(|| {
                assert_eq!(
                    std::hint::black_box(scene.grid.selected_view()).len(),
                    49_996
                );
            });
            assert_eq!((alloc.bytes_total, alloc.count_total), (0, 0));
        }
    }

    #[test]
    fn sparse_bins_scroll_select_and_paint() {
        let (mut surface, mut scene) = GridScene::new(true);
        assert_eq!((scene.grid.row_count(), scene.grid.lanes()), (200, 200));
        let filled = (0..40_000)
            .filter(|i| scene.grid.item_at(Cell::new(i / 200, i % 200)).is_some())
            .count();
        assert!((8_000..16_000).contains(&filled));
        let mut last = [0.; 2];
        for i in [0, 22, 80, 615] {
            let window = step(&mut surface, &mut scene, i);
            assert!(window.scroll[0] > last[0] && window.scroll[1] > last[1]);
            last = window.scroll;
            assert_eq!(window.selected, 1);
            let node = scene.previous.unwrap();
            assert!(
                surface
                    .tree
                    .pseudo_state(node)
                    .contains(PseudoState::HOVERED | PseudoState::SELECTED)
            );
            check_frame(&surface);
        }
    }
}
