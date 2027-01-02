use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(feature = "backend-wgpu")]
use std::{fs, path::Path};

use fret_base::{BaseRuntime, CONTROL_TAGS, PoolChange, UiSurfaceRuntime};
use fret_core::{
    InputEvent, InputResponse, KeyCode, NodeId, NodeKind, NodeStyle, PointerButton, PointerId,
    PseudoState, UiTree, UiValue,
    input::PointerPhase,
    layout::{AxisSizing, Direction, Length, Overflow, Position},
    semantics::SemanticActionRequest,
    text::{Blob, GenericFamily, TextLayoutCache, TextVerticalAlign},
};
use fret_data::{
    BlueprintError, ColorScheme, DataStore, IntoCanonical, SurfaceEnvironment, UiBlueprint,
    frame::SurfaceFrameInput,
    patch::{CustomTagSpec, MountDelta, MountOptions},
    runtime::MountedBundle,
};
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_host::session::{FrameRequests, RedrawPolicy};
use fret_host::{
    AppHost, HostBackend, HostWindowId, LiveMount, SurfaceId,
    session::{ClipboardService, HostApp, HostCommand, HostConfig, HostEnvironment, HostedSurface},
};
use fret_render::{Color, UiSurface};
use fret_table::{
    Aggregation, CellKey, ColumnKey, ColumnPin, DATA_TABLE_TAG, Filter, HeaderKind, ScrollAnchor,
    SelectionMode, SortDirection, Table, TableNodeChange, TableRowKey, TableWindow, Tables,
    WindowRequest,
    gridloom_core::{BoundedStringSink, CellRange, PinDemotionPolicy, TsvDialect},
};
use winit::window::Theme;

mod bindings {
    include!("bindings.rs");
}
use bindings::{Bindings, Paths, TableColItem, table::Action};
mod data;
#[path = "../support/package.rs"]
mod package;

use data::{COLUMNS, STATUS_VALUES, build_large_flat_rows, build_tree_rows, format_int};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const WINDOW_SIZE: [u32; 2] = [1180, 780];
const SHOWCASE_SOURCE: &str = include_str!("showcase.fret");
#[cfg(feature = "backend-wgpu")]
const HEADLESS_TARGET: fret_wgpu::PassTargetKey =
    fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
const DEFAULT_ROW_HEIGHT: f32 = 32.0;
const TALL_PARENT_HEIGHT: f32 = 48.0;
const LARGE_ROW_COUNT: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShowcaseTheme {
    Dark,
    Light,
    HighContrast,
}

impl ShowcaseTheme {
    fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::HighContrast => "high-contrast",
        }
    }

    fn system_theme(self) -> Theme {
        match self {
            Self::Light => Theme::Light,
            Self::Dark | Self::HighContrast => Theme::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollDragAxis {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy)]
struct ScrollDrag {
    axis: ScrollDragAxis,
    pointer: PointerId,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Palette {
    row_bg: Color,
    row_alt_bg: Color,
    group_bg: Color,
    pinned_bg: Color,
    selected_bg: Color,
    selected_border: Color,
    border_subtle: Color,
    border_default: Color,
    border_strong: Color,
    ink_primary: Color,
    ink_secondary: Color,
    ink_muted: Color,
    ready: (Color, Color),
    review: (Color, Color),
    draft: (Color, Color),
    blocked: (Color, Color),
}

impl Palette {
    fn read(tree: &UiTree, mount: &LiveMount, scope: NodeId) -> Result<Self> {
        let color = |handle| {
            mount
                .resolve_token(tree, scope, handle)
                .ok_or_else(|| format!("missing table color {handle:?}"))
        };
        let elevated = color(bindings::APPTOKENS_SURFACE_ELEVATED)?;
        Ok(Self {
            row_bg: color(bindings::APPTOKENS_SURFACE_RAISED)?,
            row_alt_bg: color(bindings::APPTOKENS_SURFACE_BASE)?,
            group_bg: elevated,
            pinned_bg: elevated,
            selected_bg: color(bindings::APPTOKENS_ACCENT_SELECTION_SUBTLE)?,
            selected_border: color(bindings::APPTOKENS_ACCENT_SELECTION)?,
            border_subtle: color(bindings::APPTOKENS_BORDER_SUBTLE)?,
            border_default: color(bindings::APPTOKENS_BORDER_DEFAULT)?,
            border_strong: color(bindings::APPTOKENS_BORDER_STRONG)?,
            ink_primary: color(bindings::APPTOKENS_TEXT_PRIMARY)?,
            ink_secondary: color(bindings::APPTOKENS_TEXT_SECONDARY)?,
            ink_muted: color(bindings::APPTOKENS_TEXT_MUTED)?,
            ready: (
                color(bindings::APPTOKENS_STATUS_SUCCESS_TINT)?,
                color(bindings::APPTOKENS_STATUS_SUCCESS_INK)?,
            ),
            review: (
                color(bindings::APPTOKENS_STATUS_INFO_TINT)?,
                color(bindings::APPTOKENS_STATUS_INFO_INK)?,
            ),
            draft: (
                color(bindings::APPTOKENS_STATUS_WARNING_TINT)?,
                color(bindings::APPTOKENS_STATUS_WARNING_INK)?,
            ),
            blocked: (
                color(bindings::APPTOKENS_STATUS_DANGER_TINT)?,
                color(bindings::APPTOKENS_STATUS_DANGER_INK)?,
            ),
        })
    }

    fn status_colors(self, status: &str) -> (Color, Color) {
        match status {
            "Ready" => self.ready,
            "Review" => self.review,
            "Draft" => self.draft,
            "Blocked" => self.blocked,
            _ => (self.row_bg, self.ink_secondary),
        }
    }
}

struct TableShowcaseApp {
    bindings: Bindings,
    tables: Tables,
    table_node: Option<NodeId>,
    group_header_node: Option<NodeId>,
    vscroll_track: Option<NodeId>,
    vscroll_thumb: Option<NodeId>,
    hscroll_track: Option<NodeId>,
    hscroll_thumb: Option<NodeId>,
    group_band_clips: [Option<NodeId>; 3],
    group_band_cells: Vec<NodeId>,
    table_window: Option<TableWindow>,
    scroll: [f64; 2],
    scroll_drag: Option<ScrollDrag>,
    theme: ShowcaseTheme,
    rtl: bool,
    group_by: Option<ColumnKey>,
    status_filter: Option<String>,
    pin_left: bool,
    pin_right: bool,
    variable_height: bool,
    large_scale: bool,
    parent_keys: Vec<String>,
    initialized_table: bool,
    header_labels_dirty: bool,
    table_dirty: bool,
    palette: Option<Palette>,
    last_viewport: Option<[f32; 2]>,
    last_rtl: bool,
    status_banner: String,
    frame_input: Option<SurfaceFrameInput>,
    last_export_preview: String,
    last_click: Option<(TableRowKey, Instant)>,
    store_dirty: bool,
}

impl TableShowcaseApp {
    fn new(bindings: Bindings) -> Self {
        Self {
            bindings,
            tables: Tables::default(),
            table_node: None,
            group_header_node: None,
            vscroll_track: None,
            vscroll_thumb: None,
            hscroll_track: None,
            hscroll_thumb: None,
            group_band_clips: [None; 3],
            group_band_cells: Vec::new(),
            table_window: None,
            scroll: [0.0, 0.0],
            scroll_drag: None,
            theme: ShowcaseTheme::Dark,
            rtl: false,
            group_by: None,
            status_filter: None,
            pin_left: true,
            pin_right: true,
            variable_height: false,
            large_scale: false,
            parent_keys: Vec::new(),
            initialized_table: false,
            header_labels_dirty: true,
            table_dirty: true,
            palette: None,
            last_viewport: None,
            last_rtl: false,
            status_banner: "Click header to sort · Shift+Click multi-sort · Drag divider to resize · Wheel / Shift+Wheel to scroll · Drag cells for marquee".into(),
            frame_input: None,
            last_export_preview: String::new(),
            last_click: None,
            store_dirty: true,
        }
    }

    fn apply_mount_delta(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &MountedBundle,
        delta: &MountDelta,
    ) {
        self.tables
            .apply_delta(tree, store, Some(mount), delta, |_, _| {});
        if self
            .table_node
            .is_some_and(|id| self.tables.get(id).is_none())
        {
            self.table_node = None;
            self.table_window = None;
            self.initialized_table = false;
        }
        for &node in delta.spawned.iter().chain(&delta.props_changed) {
            match (mount.tag(node), tree.key(node)) {
                (Some(tag), Some("data_table_viewport")) if tag == DATA_TABLE_TAG.tag => {
                    self.table_node = Some(node);
                    self.table_dirty = true;
                }
                (_, Some("table_group_header")) => {
                    self.group_header_node = Some(node);
                    self.table_dirty = true;
                }
                (_, Some("table_vscroll_track")) => self.vscroll_track = Some(node),
                (_, Some("table_vscroll_thumb")) => self.vscroll_thumb = Some(node),
                (_, Some("table_hscroll_track")) => self.hscroll_track = Some(node),
                (_, Some("table_hscroll_thumb")) => self.hscroll_thumb = Some(node),
                _ => {}
            }
        }
    }

    fn configure_initial_table(&mut self) -> Result<()> {
        let Some(table_id) = self.table_node else {
            return Ok(());
        };
        let Some(mounted) = self.tables.get_mut(table_id) else {
            return Ok(());
        };
        let table = &mut mounted.table;
        table.set_columns(data::column_defs(self.pin_left, self.pin_right))?;
        table.set_column_groups(data::column_groups())?;
        table.set_row_height(DEFAULT_ROW_HEIGHT);
        table.set_selection_mode(SelectionMode::Multiple, SelectionMode::Multiple);
        if self.large_scale {
            self.parent_keys.clear();
            table.set_rows(build_large_flat_rows(LARGE_ROW_COUNT))?;
        } else {
            let (rows, parents) = build_tree_rows();
            self.parent_keys = parents;
            table.set_rows(rows)?;
            // Open the first three packs so TreeGrid hierarchy is immediately visible.
            for key in self.parent_keys.iter().take(3) {
                let _ = table.set_expanded(TableRowKey::Data(key.as_str().into()), true);
            }
        }
        apply_variable_heights(
            table,
            self.large_scale,
            self.variable_height,
            &self.parent_keys,
        );
        self.scroll = [0.0, 0.0];
        self.initialized_table = true;
        self.header_labels_dirty = true;
        self.table_dirty = true;
        self.store_dirty = true;
        Ok(())
    }

    fn sync_store_controls(&mut self, store: &mut DataStore) {
        if !self.store_dirty && !self.header_labels_dirty {
            return;
        }
        let paths = &self.bindings.paths;
        publish_text(store, paths.table_current_theme, self.theme.as_str());
        publish_text(
            store,
            paths.table_group_mode,
            self.group_by.as_deref().unwrap_or("none"),
        );
        publish_text(
            store,
            paths.table_status_filter,
            self.status_filter.as_deref().unwrap_or("all"),
        );
        publish(store, paths.table_pin_left_on, self.pin_left);
        publish(store, paths.table_pin_right_on, self.pin_right);
        publish(store, paths.table_variable_height_on, self.variable_height);
        publish(store, paths.table_large_scale_on, self.large_scale);
        publish_text(store, paths.table_status_banner, &self.status_banner);

        if let Some(table_id) = self.table_node
            && let Some(mounted) = self.tables.get_mut(table_id)
        {
            // Live column facets for status filter chips.
            let mut total = 0usize;
            let mut counts: HashMap<&str, usize> = HashMap::new();
            if let Some(facets) = mounted.table.column_facets("status") {
                for (val, count) in facets.unique_counts() {
                    total += count;
                    if let Some(s) = val.as_str() {
                        for &known in &STATUS_VALUES {
                            if s == known {
                                counts.insert(known, *count);
                            }
                        }
                    }
                }
            }
            publish_text(
                store,
                paths.table_facet_all_label,
                &format!("All ({total})"),
            );
            publish_text(
                store,
                paths.table_facet_ready_label,
                &format!("Ready ({})", counts.get("Ready").copied().unwrap_or(0)),
            );
            publish_text(
                store,
                paths.table_facet_review_label,
                &format!("Review ({})", counts.get("Review").copied().unwrap_or(0)),
            );
            publish_text(
                store,
                paths.table_facet_draft_label,
                &format!("Draft ({})", counts.get("Draft").copied().unwrap_or(0)),
            );
            publish_text(
                store,
                paths.table_facet_blocked_label,
                &format!("Blocked ({})", counts.get("Blocked").copied().unwrap_or(0)),
            );

            // Live footer aggregates.
            let specs = BTreeMap::from([
                ("asset".into(), Aggregation::Count),
                ("size_kb".into(), Aggregation::Sum),
                ("triangles".into(), Aggregation::Sum),
                ("draw_calls".into(), Aggregation::Max),
            ]);
            let avg_spec = BTreeMap::from([("size_kb".into(), Aggregation::Avg)]);
            let footer = mounted.table.footer_aggregates(&specs);
            let avg = mounted.table.footer_aggregates(&avg_spec);
            let count = footer.get("asset").and_then(UiValue::as_u64).unwrap_or(0);
            let total_kb = footer
                .get("size_kb")
                .and_then(UiValue::as_f64)
                .unwrap_or(0.0)
                .round() as i64;
            let avg_kb = avg
                .get("size_kb")
                .and_then(UiValue::as_f64)
                .unwrap_or(0.0)
                .round() as i64;
            let total_tris = footer
                .get("triangles")
                .and_then(UiValue::as_f64)
                .unwrap_or(0.0)
                .round() as i64;
            let max_draws = footer
                .get("draw_calls")
                .and_then(UiValue::as_i64)
                .unwrap_or(0);
            publish_text(
                store,
                paths.table_footer_summary,
                &format!(
                    "Aggregates: {} rows · {} KB (avg {}) · {} tris · max {} draws",
                    format_int(count as i64),
                    format_int(total_kb),
                    format_int(avg_kb),
                    format_int(total_tris),
                    max_draws,
                ),
            );

            // Live gridloom-core engine telemetry.
            let engine = mounted.table.engine();
            let epoch = engine.prepared().map_or(0, |view| view.view_epoch());
            let projected = engine.prepared().map_or(0, |view| view.row_count());
            let selected_rows = mounted.table.selected_row_count();
            let selected_cells = mounted.table.selected_cell_count();
            let win_summary = self.table_window.as_ref().map_or_else(
                || "win 0x0".to_owned(),
                |w| format!("win {}x{}", w.rows.len(), w.columns.len()),
            );
            publish_text(
                store,
                paths.table_engine_telemetry,
                &format!(
                    "engine: epoch={epoch} · rows={projected} · {win_summary} · sel={selected_rows}r/{selected_cells}c · scroll=({:.0},{:.0})",
                    self.scroll[0], self.scroll[1]
                ),
            );

            if self.header_labels_dirty {
                let sort = mounted.table.sort_spec().to_vec();
                let col_items: Vec<TableColItem> = COLUMNS
                    .iter()
                    .map(|spec| {
                        let pin_tag = match mounted.table.column(spec.key).map(|c| c.pin()) {
                            Some(ColumnPin::Left) => "[L] ",
                            Some(ColumnPin::Right) => "[R] ",
                            _ => "",
                        };
                        let sort_tag = sort
                            .iter()
                            .position(|s| s.column().as_str() == spec.key)
                            .map(|idx| {
                                let arrow = match sort[idx].direction() {
                                    SortDirection::Ascending => "↑",
                                    SortDirection::Descending => "↓",
                                };
                                if sort.len() > 1 {
                                    format!(" {arrow}{}", idx + 1)
                                } else {
                                    format!(" {arrow}")
                                }
                            })
                            .unwrap_or_default();
                        let label = format!("{pin_tag}{}{sort_tag}", spec.label);
                        TableColItem {
                            id: spec.key.into(),
                            label: label.into(),
                            align: column_align(spec.key, spec.numeric).into(),
                        }
                    })
                    .collect();
                publish(store, paths.table_columns, col_items);
                self.header_labels_dirty = false;
            }
        }
        self.store_dirty = false;
    }

    fn sync_table(&mut self, runtime: &mut UiSurfaceRuntime<'_>, mount: &LiveMount) -> Result<()> {
        let Some(table_id) = self.table_node else {
            return Ok(());
        };
        let Some(input) = self.frame_input else {
            return Ok(());
        };
        if !self.initialized_table {
            self.configure_initial_table()?;
        }
        let (tree, text) = runtime.frame.tree_text_mut();
        let palette = Palette::read(tree, mount, table_id)?;
        let rtl = tree.root_direction() == Direction::Rtl;
        let viewport = tree
            .content_bounds(table_id)
            .map_or([0.0; 2], |b| [b.width, b.height]);
        if viewport[0] <= 0.0 || viewport[1] <= 0.0 {
            return Ok(());
        }

        let geometry_changed = self.last_viewport != Some(viewport);
        let appearance_changed = self.palette != Some(palette) || self.last_rtl != rtl;
        if !self.table_dirty && !geometry_changed && !appearance_changed {
            if let Some(table) = self.tables.get_mut(table_id) {
                if let Some(window) = &self.table_window {
                    table.sync_header_layout(tree, window)?;
                }
                table.settle_focus(tree);
            }
            return Ok(());
        }

        let table = self
            .tables
            .get_mut(table_id)
            .ok_or("missing mounted showcase table")?;

        if let Some(request) = table.take_auto_fit_request() {
            let _ = request.apply(
                &mut table.table,
                text,
                input.scale_factor(),
                input.viewport.root_font_size(),
            );
            self.status_banner = "Auto-fit column width applied (double-click divider)".into();
            self.store_dirty = true;
        }
        if let Some(offsets) = table.take_scroll_offsets_in(tree) {
            self.scroll = offsets;
        } else if let Some(y) = table.take_scroll_request_in(tree) {
            self.scroll[1] = y;
        }

        let window = table.window(
            tree,
            WindowRequest::new(viewport.map(f64::from))
                .with_scroll(self.scroll)
                .with_overscan([1, 2])
                .with_row_anchor(ScrollAnchor::Start)
                .with_sticky_groups(true)
                .with_pinned_rows(&[]),
        );
        self.scroll = window.scroll;

        // Precompute live group summaries (including collapsed descendants) for visible group headers.
        let group_specs = BTreeMap::from([
            ("asset".into(), Aggregation::Count),
            ("size_kb".into(), Aggregation::Sum),
            ("triangles".into(), Aggregation::Max),
        ]);
        let mut group_labels: HashMap<TableRowKey, String> = HashMap::new();
        for row in &window.rows {
            if let TableRowKey::Group { column, value } = row.row().key() {
                let chevron = if row.row().expanded() { "[-]" } else { "[+]" };
                let display_val = format_group_value(value);
                let summary = table
                    .table
                    .group_aggregates(row.row().key(), &group_specs)
                    .map(|aggs| {
                        let count = aggs.get("asset").and_then(UiValue::as_u64).unwrap_or(0);
                        let kb = aggs
                            .get("size_kb")
                            .and_then(UiValue::as_f64)
                            .unwrap_or(0.0)
                            .round() as i64;
                        let max_tris = aggs
                            .get("triangles")
                            .and_then(UiValue::as_i64)
                            .unwrap_or(0);
                        format!(
                            "{chevron}  {column}: {display_val}   ·   {count} assets   ·   {} KB   ·   max {} tris",
                            format_int(kb),
                            format_int(max_tris)
                        )
                    })
                    .unwrap_or_else(|| format!("{chevron}  {column}: {display_val}"));
                group_labels.insert(row.row().key().clone(), summary);
            }
        }

        // Snapshot cell text & row metadata before reconciling nodes.
        let mut cell_texts: HashMap<CellKey, String> = HashMap::new();
        let mut cell_statuses: HashMap<CellKey, String> = HashMap::new();
        let mut row_is_parent: HashMap<String, bool> = HashMap::new();
        for row in &window.rows {
            let TableRowKey::Data(row_key) = row.row().key() else {
                continue;
            };
            row_is_parent.insert(row_key.to_string(), row.row().has_children());
            let Some(record) = table.table.row(row_key) else {
                continue;
            };
            for col in &window.columns {
                let key = CellKey {
                    row: row_key.clone(),
                    column: col.key().clone(),
                };
                let raw = record.cell(col.key().as_str());
                let formatted = if col.key().as_str() == "asset" {
                    let base = raw.and_then(UiValue::as_str).unwrap_or("");
                    let indent = "    ".repeat(row.row().depth());
                    let marker = if row.row().has_children() {
                        if row.row().expanded() { "[-] " } else { "[+] " }
                    } else if row.row().depth() > 0 {
                        "· "
                    } else {
                        ""
                    };
                    format!("{indent}{marker}{base}")
                } else {
                    match raw {
                        Some(UiValue::I64(n)) => format_int(*n),
                        Some(UiValue::U64(n)) => format_int(*n as i64),
                        Some(UiValue::F64(n)) => format!("{n:.1}"),
                        Some(UiValue::Str(s)) => {
                            if col.key().as_str() == "status" {
                                cell_statuses.insert(key.clone(), s.to_string());
                            }
                            s.to_string()
                        }
                        _ => String::new(),
                    }
                };
                cell_texts.insert(key, formatted);
            }
        }

        table.reconcile_nodes(tree, &window, |tree, change| match change {
            TableNodeChange::Row(PoolChange::Bind { key, node, .. }) => {
                if let Some(label) = group_labels.get(key) {
                    let _ = tree
                        .node_mut(node)
                        .and_then(|mut n| n.set_text(label.as_str()));
                } else if matches!(key, TableRowKey::Data(_)) {
                    // Clear any stale group header text if a pooled row transitions from Group -> Data.
                    let _ = tree.node_mut(node).and_then(|mut n| n.set_text(""));
                }
            }
            TableNodeChange::Cell(PoolChange::Bind { key, node, .. }) => {
                if let Some(caption) = cell_texts.get(key) {
                    let _ = tree
                        .node_mut(node)
                        .and_then(|mut n| n.set_text(caption.as_str()));
                }
            }
            _ => {}
        })?;

        // Style all resident rows (group banners, sticky banners, data rows) and cells.
        for row in &window.rows {
            let Some(row_node_id) = table.row_node(row.row().key()) else {
                continue;
            };
            tree.set_control_activation(row_node_id, true);
            match row.row().key() {
                TableRowKey::Group { .. } => {
                    if let Some(label) = group_labels.get(row.row().key()) {
                        let _ = tree
                            .node_mut(row_node_id)
                            .and_then(|mut n| n.set_text(label.as_str()));
                    }
                    let mut n = tree.node_mut(row_node_id)?;
                    n.set_background(palette.group_bg)?;
                    n.set_text_color(palette.ink_primary)?;
                    let _ = n.apply_property("font-size", &UiValue::Length(Length::Px(12.5)));
                    let _ = n.apply_property("font-weight", &UiValue::I64(600));
                    let _ = n.apply_property(
                        "font-family",
                        &"Inter Variable, Noto Sans, sans-serif".into(),
                    );
                    let _ = n.apply_property("wrap", &false.into());
                    let _ = n.apply_property("text-overflow", &"ellipsis".into());
                    let _ = n.apply_property(
                        "border-color",
                        &UiValue::Color(if row.sticky() {
                            palette.selected_border
                        } else {
                            palette.border_default
                        }),
                    );
                    let _ = n.apply_property(
                        "border-bottom-width",
                        &UiValue::I64(if row.sticky() { 2 } else { 1 }),
                    );
                    n.edit_style(|style| {
                        style.padding.left = Some(Length::Px(12.0));
                        style.padding.right = Some(Length::Px(12.0));
                    })?;
                    let _ =
                        tree.set_text_vertical_align(row_node_id, Some(TextVerticalAlign::Center));
                }
                TableRowKey::Data(data_key) => {
                    let row_selected = tree
                        .pseudo_state(row_node_id)
                        .contains(PseudoState::SELECTED);
                    let is_parent = row_is_parent
                        .get(data_key.as_str())
                        .copied()
                        .unwrap_or(false);
                    let base_bg = if row_selected {
                        palette.selected_bg
                    } else if row.index() % 2 == 1 {
                        palette.row_alt_bg
                    } else {
                        palette.row_bg
                    };
                    {
                        let mut n = tree.node_mut(row_node_id)?;
                        n.set_background(base_bg)?;
                        let _ = n
                            .apply_property("border-color", &UiValue::Color(palette.border_subtle));
                        let _ = n.apply_property("border-bottom-width", &UiValue::I64(1));
                    }
                    for col in &window.columns {
                        let key = CellKey {
                            row: data_key.clone(),
                            column: col.key().clone(),
                        };
                        let Some(cell_node_id) = table.cell_node(&key) else {
                            continue;
                        };
                        if let Some(caption) = cell_texts.get(&key) {
                            let _ = tree
                                .node_mut(cell_node_id)
                                .and_then(|mut n| n.set_text(caption.as_str()));
                        }
                        let cell_selected = table.table.cell_selected(data_key, col.key().as_str());
                        let spec = COLUMNS.iter().find(|s| s.key == col.key().as_str());
                        let numeric = spec.is_some_and(|s| s.numeric);
                        let (cell_bg, ink) = if cell_selected {
                            (palette.selected_bg, palette.ink_primary)
                        } else if let Some(status) = cell_statuses.get(&key) {
                            let (tint, status_ink) = palette.status_colors(status);
                            if row_selected {
                                (palette.selected_bg, status_ink)
                            } else {
                                (tint, status_ink)
                            }
                        } else if !row_selected && col.pin() != ColumnPin::None {
                            (palette.pinned_bg, palette.ink_primary)
                        } else {
                            (
                                base_bg,
                                if is_parent || col.key().as_str() == "asset" {
                                    palette.ink_primary
                                } else {
                                    palette.ink_secondary
                                },
                            )
                        };
                        let mut cell_node = tree.node_mut(cell_node_id)?;
                        cell_node.set_background(cell_bg)?;
                        cell_node.set_text_color(ink)?;
                        let _ = cell_node
                            .apply_property("font-size", &UiValue::Length(Length::Px(12.5)));
                        let _ = cell_node.apply_property(
                            "font-weight",
                            &UiValue::I64(
                                if (is_parent && col.key().as_str() == "asset")
                                    || col.key().as_str() == "status"
                                {
                                    600
                                } else {
                                    400
                                },
                            ),
                        );
                        let _ = cell_node.apply_property(
                            "font-family",
                            &"Inter Variable, Noto Sans, sans-serif".into(),
                        );
                        let _ = cell_node.apply_property("font-variant-numeric", &"tabular".into());
                        let _ = cell_node.apply_property("wrap", &false.into());
                        let _ = cell_node.apply_property("text-overflow", &"ellipsis".into());
                        let align = if numeric {
                            "end"
                        } else if col.key().as_str() == "status" || col.key().as_str() == "lod" {
                            "center"
                        } else {
                            "start"
                        };
                        let _ = cell_node.apply_property("text-align", &align.into());
                        let border_color = if cell_selected {
                            palette.selected_border
                        } else if col.pin() != ColumnPin::None {
                            palette.border_default
                        } else {
                            palette.border_subtle
                        };
                        let _ =
                            cell_node.apply_property("border-color", &UiValue::Color(border_color));
                        let _ = cell_node.apply_property(
                            "border-right-width",
                            &UiValue::I64(if cell_selected || col.pin() == ColumnPin::Left {
                                1
                            } else {
                                0
                            }),
                        );
                        let _ = cell_node.apply_property(
                            "border-left-width",
                            &UiValue::I64(if cell_selected || col.pin() == ColumnPin::Right {
                                1
                            } else {
                                0
                            }),
                        );
                        let _ = cell_node.apply_property(
                            "border-top-width",
                            &UiValue::I64(i64::from(cell_selected)),
                        );
                        let _ = cell_node.apply_property(
                            "border-bottom-width",
                            &UiValue::I64(i64::from(cell_selected)),
                        );
                        cell_node.edit_style(|style| {
                            style.padding.left = Some(Length::Px(10.0));
                            style.padding.right = Some(Length::Px(10.0));
                        })?;
                        let _ = tree
                            .set_text_vertical_align(cell_node_id, Some(TextVerticalAlign::Center));
                    }
                }
            }
        }

        table.sync_header_layout(tree, &window)?;
        self.sync_group_header_band(tree, &window, palette)?;
        self.sync_scrollbars(tree, &window)?;
        self.table_window = Some(window);

        input.layout(tree, text);
        if let Some(table) = self.tables.get_mut(table_id) {
            table.settle_focus(tree);
        }
        self.palette = Some(palette);
        self.last_viewport = Some(viewport);
        self.last_rtl = rtl;
        self.table_dirty = false;
        self.store_dirty = true;
        Ok(())
    }

    fn sync_group_header_band(
        &mut self,
        tree: &mut UiTree,
        window: &TableWindow,
        palette: Palette,
    ) -> Result<()> {
        let Some(band) = self.group_header_node else {
            return Ok(());
        };
        // Remove previous dynamically positioned group header cells.
        for cell in self.group_band_cells.drain(..) {
            if tree.kind(cell).is_some() {
                let _ = tree.remove_subtree(cell);
            }
        }
        // `window.column_clip(pin)` and `window.header_groups` are already in physical
        // viewport-local x coordinates for both LTR and RTL directions.
        let regions =
            [ColumnPin::Left, ColumnPin::None, ColumnPin::Right].map(|pin| window.column_clip(pin));
        let band_h = 26.0_f32;
        for (idx, range) in regions.iter().enumerate() {
            let clip_id = match self.group_band_clips[idx] {
                Some(id) if tree.kind(id).is_some() => id,
                _ => {
                    let id = tree.spawn_child(band, NodeKind::Box, NodeStyle::default())?;
                    self.group_band_clips[idx] = Some(id);
                    id
                }
            };
            let w = (range.end - range.start).max(0.0) as f32;
            let x = range.start as f32;
            tree.node_mut(clip_id)?.edit_style(|style| {
                style.position = Position::Absolute;
                style.overflow_x = Overflow::Clip;
                style.overflow_y = Overflow::Clip;
                style.inset.left = Some(Length::Px(x));
                style.inset.top = Length::Px(0.0);
                style.w = Some(AxisSizing::Length(Length::Px(w)));
                style.h = Some(AxisSizing::Length(Length::Px(band_h)));
            })?;
        }

        let Some(top_row) = window.header_groups.first() else {
            return Ok(());
        };
        for cell in top_row.cells() {
            if !cell.visible() || matches!(cell.kind(), HeaderKind::Placeholder(_)) {
                continue;
            }
            let (label, is_group) = match cell.kind() {
                HeaderKind::Group { label, .. } => (label.as_str(), true),
                HeaderKind::Leaf(_) => match cell.pin() {
                    ColumnPin::Left => ("Pinned Left", false),
                    ColumnPin::Right => ("Pinned Right", false),
                    ColumnPin::None => ("", false),
                },
                HeaderKind::Placeholder(_) => continue,
            };
            let zone = match cell.pin() {
                ColumnPin::Left => 0,
                ColumnPin::None => 1,
                ColumnPin::Right => 2,
            };
            let Some(clip_id) = self.group_band_clips[zone] else {
                continue;
            };
            let region = &regions[zone];
            let local_x = (cell.x() - region.start) as f32;
            let node =
                tree.spawn_child(clip_id, NodeKind::Text(label.into()), NodeStyle::default())?;
            self.group_band_cells.push(node);
            {
                let mut n = tree.node_mut(node)?;
                n.set_background(if is_group {
                    palette.selected_bg
                } else {
                    palette.group_bg
                })?;
                n.set_text_color(if is_group {
                    palette.ink_primary
                } else {
                    palette.ink_muted
                })?;
                let _ = n.apply_property("font-size", &UiValue::Length(Length::Px(11.0)));
                let _ = n.apply_property("font-weight", &UiValue::I64(600));
                let _ = n.apply_property(
                    "font-family",
                    &"Inter Variable, Noto Sans, sans-serif".into(),
                );
                let _ = n.apply_property(
                    "text-align",
                    &if is_group { "center" } else { "start" }.into(),
                );
                let _ = n.apply_property("wrap", &false.into());
                let _ = n.apply_property("text-overflow", &"ellipsis".into());
                let _ = n.apply_property(
                    "border-color",
                    &UiValue::Color(if is_group {
                        palette.selected_border
                    } else {
                        palette.border_subtle
                    }),
                );
                let _ = n.apply_property("border-right-width", &UiValue::I64(1));
                n.edit_style(|style| {
                    style.position = Position::Absolute;
                    style.inset.left = Some(Length::Px(local_x));
                    style.inset.top = Length::Px(0.0);
                    style.w = Some(AxisSizing::Length(Length::Px(cell.width() as f32)));
                    style.h = Some(AxisSizing::Length(Length::Px(band_h)));
                    style.padding.left = Some(Length::Px(10.0));
                    style.padding.right = Some(Length::Px(10.0));
                })?;
            }
            let _ = tree.set_text_vertical_align(node, Some(TextVerticalAlign::Center));
        }
        Ok(())
    }

    fn sync_scrollbars(&self, tree: &mut UiTree, window: &TableWindow) -> Result<()> {
        if let (Some(track), Some(thumb)) = (self.vscroll_track, self.vscroll_thumb)
            && let Some(bounds) = tree.content_bounds(track)
        {
            let track_h = f64::from(bounds.height).max(1.0);
            let content_h = window.content_size[1].max(window.viewport[1]).max(1.0);
            let max_y = (content_h - window.viewport[1]).max(0.0);
            let thumb_h = ((window.viewport[1] / content_h) * track_h).clamp(24.0, track_h);
            let ratio = if max_y > 0.0 {
                (window.scroll[1] / max_y).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb_y = ratio * (track_h - thumb_h);
            tree.node_mut(thumb)?.edit_style(|style| {
                style.position = Position::Absolute;
                style.inset.left = Some(Length::Px(2.0));
                style.inset.top = Length::Px(thumb_y as f32);
                style.w = Some(AxisSizing::Length(Length::Px(8.0)));
                style.h = Some(AxisSizing::Length(Length::Px(thumb_h as f32)));
            })?;
        }
        if let (Some(track), Some(thumb)) = (self.hscroll_track, self.hscroll_thumb)
            && let Some(bounds) = tree.content_bounds(track)
        {
            let track_w = f64::from(bounds.width).max(1.0);
            let content_w = window.content_size[0].max(window.viewport[0]).max(1.0);
            let max_x = (content_w - window.viewport[0]).max(0.0);
            let thumb_w = ((window.viewport[0] / content_w) * track_w).clamp(32.0, track_w);
            let ratio = if max_x > 0.0 {
                (window.scroll[0] / max_x).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb_x = ratio * (track_w - thumb_w);
            tree.node_mut(thumb)?.edit_style(|style| {
                style.position = Position::Absolute;
                style.inset.left = Some(Length::Px(thumb_x as f32));
                style.inset.top = Length::Px(2.0);
                style.w = Some(AxisSizing::Length(Length::Px(thumb_w as f32)));
                style.h = Some(AxisSizing::Length(Length::Px(8.0)));
            })?;
        }
        Ok(())
    }

    fn scroll_from_track_point(&mut self, tree: &UiTree, axis: ScrollDragAxis, point: [f32; 2]) {
        let Some(window) = &self.table_window else {
            return;
        };
        match axis {
            ScrollDragAxis::Vertical => {
                let Some(track) = self.vscroll_track.and_then(|id| tree.visual_bounds(id)) else {
                    return;
                };
                let max_y = (window.content_size[1] - window.viewport[1]).max(0.0);
                let ratio = f64::from((point[1] - track.y) / track.height.max(1.0)).clamp(0.0, 1.0);
                self.scroll[1] = ratio * max_y;
            }
            ScrollDragAxis::Horizontal => {
                let Some(track) = self.hscroll_track.and_then(|id| tree.visual_bounds(id)) else {
                    return;
                };
                let max_x = (window.content_size[0] - window.viewport[0]).max(0.0);
                let ratio = f64::from((point[0] - track.x) / track.width.max(1.0)).clamp(0.0, 1.0);
                self.scroll[0] = ratio * max_x;
            }
        }
        self.table_dirty = true;
        self.store_dirty = true;
    }

    fn export_visible_or_selected(&mut self, csv: bool, clipboard: Option<&mut ClipboardService>) {
        let Some(table_id) = self.table_node else {
            return;
        };
        let Some(mounted) = self.tables.get_mut(table_id) else {
            return;
        };
        let total_rows = mounted.table.row_order().len();
        let total_cols = mounted
            .table
            .columns()
            .iter()
            .filter(|c| c.visible())
            .count();
        if total_rows == 0 || total_cols == 0 {
            self.status_banner = "Nothing to export (0 matching rows)".into();
            self.store_dirty = true;
            return;
        }
        let end_row = total_rows.min(12) - 1;
        let range = CellRange::from_corners(0, 0, end_row as u64, (total_cols - 1) as u32);
        let mut sink = BoundedStringSink::new(64 * 1024);
        let result = if csv {
            mounted.table.export_csv(range, false, &mut sink)
        } else {
            mounted
                .table
                .export_tsv(range, TsvDialect::Plain, &mut sink)
        };
        match result {
            Ok(()) => {
                let text = sink.as_str().to_owned();
                let lines = text.lines().count();
                let bytes = text.len();
                let kind = if csv { "CSV" } else { "TSV" };
                let clip_note = match clipboard {
                    Some(cb) => match cb.set_text(&text) {
                        Ok(()) => "copied to clipboard",
                        Err(_) => "generated (clipboard unavailable)",
                    },
                    None => "generated",
                };
                self.last_export_preview = text;
                self.status_banner = format!(
                    "Exported {lines} rows ({bytes} bytes) as {kind} via gridloom-core — {clip_note}"
                );
            }
            Err(error) => {
                self.status_banner = format!("Export failed: {error}");
            }
        }
        self.store_dirty = true;
    }

    fn handle_showcase_action(&mut self, action: Action, clipboard: Option<&mut ClipboardService>) {
        match action {
            Action::SetTheme(arg) => {
                self.theme = match arg.as_ref() {
                    "light" => ShowcaseTheme::Light,
                    "high-contrast" => ShowcaseTheme::HighContrast,
                    _ => ShowcaseTheme::Dark,
                };
                self.status_banner = format!("Switched theme to {}", self.theme.as_str());
                self.table_dirty = true;
                self.store_dirty = true;
            }
            Action::ToggleDir => {
                self.rtl = !self.rtl;
                self.status_banner = format!(
                    "Layout direction: {} (pinned columns & headers mirror automatically)",
                    if self.rtl { "RTL" } else { "LTR" }
                );
                self.table_dirty = true;
                self.store_dirty = true;
            }
            Action::SetGroup(arg) => {
                self.group_by = match arg.as_ref() {
                    "category" | "owner" | "status" => Some(arg.as_ref().into()),
                    _ => None,
                };
                if let Some(table_id) = self.table_node
                    && let Some(mounted) = self.tables.get_mut(table_id)
                {
                    mounted.table.set_group_by(self.group_by.clone());
                }
                self.scroll[1] = 0.0;
                self.status_banner = match &self.group_by {
                    Some(col) => format!(
                        "Grouped by {col} with sticky group headers & live collapsed-group aggregates"
                    ),
                    None => "Cleared grouping (TreeGrid / flat order restored)".into(),
                };
                self.table_dirty = true;
                self.store_dirty = true;
            }
            Action::SetStatusFilter(arg) => {
                self.status_filter = if arg.as_ref() == "all" {
                    None
                } else {
                    Some(arg.to_string())
                };
                if let Some(table_id) = self.table_node
                    && let Some(mounted) = self.tables.get_mut(table_id)
                {
                    let filters = self
                        .status_filter
                        .as_ref()
                        .map(|s| {
                            vec![Filter::Equals {
                                column: "status".into(),
                                value: text(s),
                            }]
                        })
                        .unwrap_or_default();
                    mounted.table.set_filters(filters);
                }
                self.scroll[1] = 0.0;
                self.status_banner = match &self.status_filter {
                    Some(s) => format!(
                        "Filtered status = {s} (PreserveExpansion keeps collapsed ancestors closed)"
                    ),
                    None => "Cleared status filter (showing all matching records)".into(),
                };
                self.table_dirty = true;
                self.store_dirty = true;
            }
            Action::TogglePinLeft => {
                self.pin_left = !self.pin_left;
                if let Some(table_id) = self.table_node
                    && let Some(mounted) = self.tables.get_mut(table_id)
                {
                    let pin = if self.pin_left {
                        ColumnPin::Left
                    } else {
                        ColumnPin::None
                    };
                    mounted.table.set_column_pin("asset", pin);
                }
                self.header_labels_dirty = true;
                self.table_dirty = true;
                self.store_dirty = true;
                self.status_banner = format!(
                    "Left pin (`asset`): {}",
                    if self.pin_left { "ON" } else { "OFF" }
                );
            }
            Action::TogglePinRight => {
                self.pin_right = !self.pin_right;
                if let Some(table_id) = self.table_node
                    && let Some(mounted) = self.tables.get_mut(table_id)
                {
                    let pin = if self.pin_right {
                        ColumnPin::Right
                    } else {
                        ColumnPin::None
                    };
                    mounted.table.set_column_pin("status", pin);
                }
                self.header_labels_dirty = true;
                self.table_dirty = true;
                self.store_dirty = true;
                self.status_banner = format!(
                    "Right pin (`status`): {}",
                    if self.pin_right { "ON" } else { "OFF" }
                );
            }
            Action::ExpandAll | Action::CollapseAll => {
                let expand = matches!(action, Action::ExpandAll);
                if let Some(table_id) = self.table_node
                    && let Some(mounted) = self.tables.get_mut(table_id)
                {
                    let keys: Vec<TableRowKey> = mounted
                        .table
                        .row_order()
                        .iter()
                        .filter(|r| {
                            r.has_children() || matches!(*r.key(), TableRowKey::Group { .. })
                        })
                        .map(|r| r.key().clone())
                        .collect();
                    for key in keys {
                        let _ = mounted.table.set_expanded(key, expand);
                    }
                    for parent in &self.parent_keys {
                        let _ = mounted
                            .table
                            .set_expanded(TableRowKey::Data(parent.as_str().into()), expand);
                    }
                }
                self.status_banner = if expand {
                    "Expanded all TreeGrid branches and group rows".into()
                } else {
                    "Collapsed all branches (group aggregates still include collapsed children)"
                        .into()
                };
                self.table_dirty = true;
                self.store_dirty = true;
            }
            Action::ToggleVarHeight => {
                self.variable_height = !self.variable_height;
                if let Some(table_id) = self.table_node
                    && let Some(mounted) = self.tables.get_mut(table_id)
                {
                    let variable_height = self.variable_height;
                    let large_scale = self.large_scale;
                    if large_scale {
                        for i in (0..LARGE_ROW_COUNT).step_by(5) {
                            let key = format!("asset_{i:05}");
                            let _ = mounted
                                .table
                                .resize_row(&key, variable_height.then_some(TALL_PARENT_HEIGHT));
                        }
                    } else {
                        for key in &self.parent_keys {
                            let _ = mounted
                                .table
                                .resize_row(key, variable_height.then_some(TALL_PARENT_HEIGHT));
                        }
                    }
                }
                self.status_banner = format!(
                    "Variable row heights (48px on packs): {}",
                    if self.variable_height { "ON" } else { "OFF" }
                );
                self.table_dirty = true;
                self.store_dirty = true;
            }
            Action::ToggleScale => {
                self.large_scale = !self.large_scale;
                if let Some(table_id) = self.table_node
                    && let Some(mounted) = self.tables.get_mut(table_id)
                {
                    if self.large_scale {
                        self.parent_keys.clear();
                        let _ = mounted
                            .table
                            .set_rows(build_large_flat_rows(LARGE_ROW_COUNT));
                        for i in (0..LARGE_ROW_COUNT).step_by(5) {
                            let key = format!("asset_{i:05}");
                            let _ = mounted.table.resize_row(
                                &key,
                                self.variable_height.then_some(TALL_PARENT_HEIGHT),
                            );
                        }
                    } else {
                        let (rows, parents) = build_tree_rows();
                        self.parent_keys = parents;
                        let _ = mounted.table.set_rows(rows);
                        for key in self.parent_keys.iter().take(3) {
                            let _ = mounted
                                .table
                                .set_expanded(TableRowKey::Data(key.as_str().into()), true);
                        }
                        for key in &self.parent_keys {
                            let _ = mounted.table.resize_row(
                                key,
                                self.variable_height.then_some(TALL_PARENT_HEIGHT),
                            );
                        }
                    }
                }
                self.scroll = [0.0, 0.0];
                self.status_banner = if self.large_scale {
                    format!(
                        "Loaded {LARGE_ROW_COUNT} rows — scroll, sort, group, and filter at O(log N)!"
                    )
                } else {
                    "Loaded hierarchical TreeGrid dataset (8 asset packs, 43 records)".into()
                };
                self.table_dirty = true;
                self.store_dirty = true;
            }
            Action::CopyTsv => self.export_visible_or_selected(false, clipboard),
            Action::CopyCsv => self.export_visible_or_selected(true, clipboard),
        }
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
    fn prepare_host_frame(
        &mut self,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
    ) -> FrameRequests {
        self.frame_input = Some(input);
        self.sync_store_controls(&mut ui.store);
        let mut requests = FrameRequests::default();
        requests.redraw = if self.table_dirty {
            RedrawPolicy::Continuous
        } else {
            RedrawPolicy::OnDemand
        };
        requests
    }
}

impl HostApp for TableShowcaseApp {
    fn flush_live_mounts(
        &mut self,
        _id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
        mount: &mut LiveMount,
    ) -> std::result::Result<(), BlueprintError> {
        mount.flush_with_mount_deltas(runtime, [], |tree, store, source, delta| {
            self.apply_mount_delta(tree, store, source, delta);
        })?;
        if runtime.is_layout_feedback() {
            self.sync_table(runtime, mount)
                .map_err(|error| BlueprintError::new(Default::default(), error.to_string()))?;
            self.sync_store_controls(runtime.frame.store_mut());
        }
        Ok(())
    }

    fn environment(&mut self, _id: SurfaceId, preferences: &mut HostEnvironment) {
        preferences.theme = Some(self.theme.system_theme());
        preferences.high_contrast = self.theme == ShowcaseTheme::HighContrast;
        preferences.locale = Some(if self.rtl { "ar" } else { "en-US" }.to_owned());
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        _gpu: &mut fret_host::session::SharedGpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_host_frame(ui, input)
    }

    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        _cpu: &mut fret_host::session::SharedCpuContext,
        input: SurfaceFrameInput,
        _text: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_host_frame(ui, input)
    }

    fn intercept_input(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        event: &InputEvent,
    ) -> bool {
        // Intercept scrollbar track dragging before normal widget dispatch.
        if let Some(drag) = self.scroll_drag {
            match *event {
                InputEvent::PointerMove { id, point, .. } if id == drag.pointer => {
                    self.scroll_from_track_point(&ui.tree, drag.axis, point);
                    ui.tree.request_anim_frame(ui.root);
                    return true;
                }
                InputEvent::PointerUp { id, .. } | InputEvent::PointerCancel { id }
                    if id == drag.pointer =>
                {
                    self.scroll_drag = None;
                    return true;
                }
                _ => {}
            }
        }
        if let InputEvent::PointerDown {
            id,
            point,
            button: PointerButton::Primary,
            ..
        } = *event
        {
            if let Some(bounds) = self.vscroll_track.and_then(|n| ui.tree.visual_bounds(n))
                && bounds.contains(point[0], point[1])
            {
                self.scroll_drag = Some(ScrollDrag {
                    axis: ScrollDragAxis::Vertical,
                    pointer: id,
                });
                self.scroll_from_track_point(&ui.tree, ScrollDragAxis::Vertical, point);
                ui.tree.request_anim_frame(ui.root);
                return true;
            }
            if let Some(bounds) = self.hscroll_track.and_then(|n| ui.tree.visual_bounds(n))
                && bounds.contains(point[0], point[1])
            {
                self.scroll_drag = Some(ScrollDrag {
                    axis: ScrollDragAxis::Horizontal,
                    pointer: id,
                });
                self.scroll_from_track_point(&ui.tree, ScrollDragAxis::Horizontal, point);
                ui.tree.request_anim_frame(ui.root);
                return true;
            }
        }
        // Dual-axis wheel & trackpad scrolling directly inside the table viewport.
        if let InputEvent::Wheel {
            point,
            delta,
            modifiers,
            ..
        }
        | InputEvent::TrackpadScroll {
            point,
            delta,
            modifiers,
            ..
        } = *event
            && let Some(bounds) = self.table_node.and_then(|n| ui.tree.visual_bounds(n))
            && bounds.contains(point[0], point[1])
            && let Some(window) = &self.table_window
        {
            let max_x = (window.content_size[0] - window.viewport[0]).max(0.0);
            let max_y = (window.content_size[1] - window.viewport[1]).max(0.0);
            let (dx, dy) = if modifiers.shift && delta[0].abs() < 0.01 {
                (delta[1], 0.0)
            } else {
                (delta[0], delta[1])
            };
            let next_x = (self.scroll[0] + f64::from(dx)).clamp(0.0, max_x);
            let next_y = (self.scroll[1] + f64::from(dy)).clamp(0.0, max_y);
            if (next_x - self.scroll[0]).abs() > 0.01 || (next_y - self.scroll[1]).abs() > 0.01 {
                self.scroll = [next_x, next_y];
                self.table_dirty = true;
                self.store_dirty = true;
                ui.tree.request_anim_frame(ui.root);
                return true;
            }
        }
        // Keyboard navigation & TreeGrid Left/Right expand-collapse via MountedTable.
        let handled = self
            .table_node
            .and_then(|id| self.tables.get_mut(id))
            .zip(self.table_window.as_ref())
            .is_some_and(|(table, window)| table.handle_row_key(&mut ui.tree, window, event));
        if handled {
            self.table_dirty = true;
            self.store_dirty = true;
            ui.tree.request_anim_frame(ui.root);
            return true;
        }
        // Ctrl/Cmd+C copies selected / visible rows as TSV.
        if let InputEvent::KeyDown { stroke, .. } = event
            && matches!(&stroke.key, KeyCode::Character(ch) if ch.eq_ignore_ascii_case("c"))
            && ui.tree.shortcut_platform().is_primary(stroke.modifiers)
        {
            self.export_visible_or_selected(false, None);
            ui.tree.request_anim_frame(ui.root);
        }
        false
    }

    fn handle_semantic_action(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        request: SemanticActionRequest,
    ) -> bool {
        let handled = self
            .table_node
            .and_then(|id| self.tables.get_mut(id))
            .is_some_and(|table| table.handle_row_action(&ui.tree, ui.root, request));
        if handled {
            self.table_dirty = true;
            self.store_dirty = true;
            ui.tree.request_anim_frame(ui.root);
        }
        handled
    }

    fn on_actions(
        &mut self,
        _id: SurfaceId,
        ui: &mut HostedSurface,
        event: Option<&InputEvent>,
        response: &mut InputResponse,
        clipboard: &mut ClipboardService,
        _text: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let actions = ui.take_published_actions();
        for published in actions {
            if !published.is_deliverable_in(&ui.tree) {
                continue;
            }
            if let Some(bindings::Action::Table(action)) =
                self.bindings.decode_action(&published.action)
            {
                self.handle_showcase_action(action, Some(clipboard));
            }
        }

        if let Some(event) = event
            && let Some(table_id) = self.table_node
            && let Some(table) = self.tables.get_mut(table_id)
        {
            let sort_before = table.table.sort_spec().to_vec();
            let cols_before: Vec<_> = table
                .table
                .columns()
                .iter()
                .map(|c| (c.key().clone(), c.size()))
                .collect();
            let handled = table.handle_input(&mut ui.tree, event, response);
            if handled {
                if table.table.sort_spec() != sort_before.as_slice() {
                    self.header_labels_dirty = true;
                    self.status_banner = format!(
                        "Sorted by {}",
                        table
                            .table
                            .sort_spec()
                            .iter()
                            .map(|s| format!(
                                "{} {}",
                                s.column(),
                                if s.direction() == SortDirection::Ascending {
                                    "↑"
                                } else {
                                    "↓"
                                }
                            ))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                } else if let Some(change) = table.take_column_order_change() {
                    self.status_banner = format!(
                        "Reordered column `{}` ({} -> {})",
                        change.column(),
                        change.from(),
                        change.to()
                    );
                } else if table
                    .table
                    .columns()
                    .iter()
                    .map(|c| (c.key().clone(), c.size()))
                    .collect::<Vec<_>>()
                    != cols_before
                {
                    self.status_banner = "Resized column width via live divider drag".into();
                }
                self.table_dirty = true;
                self.store_dirty = true;
            }

            // Row click: toggle group header, toggle TreeGrid parent on chevron/double-click, or select row.
            if let InputEvent::PointerUp {
                button: PointerButton::Primary,
                point,
                ..
            } = *event
                && !handled
                && let Some(target) = ui.tree.input_activation()
                && let Some(window) = &self.table_window
                && let Some(vis_row) = window.rows.iter().find(|row| {
                    let row_node = table.row_node(row.row().key());
                    row_node == Some(target)
                        || matches!(row.row().key(), TableRowKey::Data(data_key) if window.columns.iter().any(|c| {
                            table.cell_node(&CellKey {
                                row: data_key.clone(),
                                column: c.key().clone(),
                            }) == Some(target)
                        }))
                })
            {
                let key = vis_row.row().key().clone();
                let now = Instant::now();
                let is_double_click = self
                    .last_click
                    .as_ref()
                    .is_some_and(|(prev, ts)| *prev == key && now.duration_since(*ts) < Duration::from_millis(380));
                self.last_click = Some((key.clone(), now));
                match &key {
                    TableRowKey::Group { .. } => {
                        let next = !vis_row.row().expanded();
                        let _ = table.table.set_expanded(key, next);
                        self.table_dirty = true;
                        self.store_dirty = true;
                        response.consumed = true;
                    }
                    TableRowKey::Data(data_key) => {
                        let clicked_chevron = vis_row.row().has_children()
                            && table
                                .cell_node(&CellKey {
                                    row: data_key.clone(),
                                    column: "asset".into(),
                                })
                                .and_then(|cell_id| ui.tree.visual_bounds(cell_id))
                                .is_some_and(|bounds| {
                                    let dx = if self.rtl {
                                        bounds.x + bounds.width - point[0]
                                    } else {
                                        point[0] - bounds.x
                                    };
                                    dx <= 36.0 + (vis_row.row().depth() as f32) * 16.0
                                });
                        if vis_row.row().has_children() && (clicked_chevron || is_double_click) {
                            let next = !vis_row.row().expanded();
                            let _ = table.table.set_expanded(key.clone(), next);
                            self.status_banner = format!(
                                "{} `{}`",
                                if next { "Expanded" } else { "Collapsed" },
                                data_key
                            );
                        } else {
                            let modifiers = ui.tree.input_modifiers();
                            let primary = ui.tree.shortcut_platform().is_primary(modifiers);
                            let _ = table.table.select_row(data_key, modifiers.shift, primary);
                            self.status_banner = format!(
                                "Selected `{}` ({} rows selected)",
                                data_key,
                                table.table.selected_row_count()
                            );
                        }
                        self.table_dirty = true;
                        self.store_dirty = true;
                        response.consumed = true;
                    }
                }
            }
        }

        self.sync_store_controls(&mut ui.store);
        if self.table_dirty {
            ui.tree.request_anim_frame(ui.root);
        }
        Vec::new()
    }

    fn on_error(&mut self, _window: HostWindowId, error: &str) {
        eprintln!("Fret table_showcase error: {error}");
    }
}

fn apply_variable_heights(
    table: &mut Table,
    large_scale: bool,
    variable_height: bool,
    parent_keys: &[String],
) {
    if large_scale {
        for i in (0..LARGE_ROW_COUNT).step_by(5) {
            let key = format!("asset_{i:05}");
            let height = variable_height.then_some(TALL_PARENT_HEIGHT);
            let _ = table.resize_row(&key, height);
        }
    } else {
        for key in parent_keys {
            let height = variable_height.then_some(TALL_PARENT_HEIGHT);
            let _ = table.resize_row(key, height);
        }
    }
}

fn column_align(key: &str, numeric: bool) -> &'static str {
    if numeric {
        "end"
    } else if key == "status" || key == "lod" {
        "center"
    } else {
        "start"
    }
}

fn text(value: &str) -> UiValue {
    UiValue::Str(Arc::from(value))
}

fn publish_text(
    store: &mut DataStore,
    path: bindings::ReadSchemaPath<Option<Arc<str>>>,
    value: &str,
) {
    let _ = store.set(path.id(), text(value));
}

fn publish<T: IntoCanonical<T>>(
    store: &mut DataStore,
    path: bindings::ReadSchemaPath<Option<T>>,
    value: T,
) {
    let _ = store.set(path.id(), value.into_canonical());
}

fn format_group_value(value: &fret_table::GroupValue) -> String {
    match value {
        fret_table::GroupValue::Key(key) => match key {
            fret_data::ValueKey::Str(s) => s.to_string(),
            other => format!("{other:?}"),
        },
        fret_table::GroupValue::Float(bits) => format!("{:.1}", f64::from_bits(*bits)),
    }
}

fn custom_tags() -> Vec<CustomTagSpec> {
    [CONTROL_TAGS, &[DATA_TABLE_TAG]].concat()
}

fn showcase_fonts(headless: bool) -> TextLayoutCache {
    let mut text = TextLayoutCache::new();
    #[cfg(all(feature = "system-fonts", not(target_arch = "wasm32")))]
    if !headless {
        text = TextLayoutCache::with_system_fonts();
    }
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    for bytes in [
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    ] {
        text.register_font_blob(Blob::new(Arc::new(bytes)));
    }
    if headless {
        let fonts = text.font_collection_mut();
        let sans = fonts.family_id("Noto Sans").expect("bundled sans font");
        let mono: &[u8] =
            include_bytes!("../../../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf");
        let registered = fonts.register_fonts(Blob::new(Arc::new(mono)), None);
        for generic in [GenericFamily::SystemUi, GenericFamily::SansSerif] {
            fonts.set_generic_families(generic, std::iter::once(sans));
        }
        for generic in [GenericFamily::UiMonospace, GenericFamily::Monospace] {
            fonts.set_generic_families(
                generic,
                registered
                    .first()
                    .map(|(id, _)| *id)
                    .into_iter()
                    .chain(std::iter::once(sans)),
            );
        }
    }
    text
}

fn build_showcase() -> Result<(TableShowcaseApp, Box<HostedSurface>)> {
    let tags = custom_tags();
    let blueprint: UiBlueprint = package::compile(
        "showcase.fret",
        &[("showcase.fret", SHOWCASE_SOURCE)],
        &[("app", "fret-ui-app")],
        &tags,
    )?;

    let mut store = DataStore::new();
    let paths = Paths::intern(&mut store);
    publish_text(&mut store, paths.table_current_theme, "dark");
    publish_text(&mut store, paths.table_group_mode, "none");
    publish_text(&mut store, paths.table_status_filter, "all");
    publish(&mut store, paths.table_pin_left_on, true);
    publish(&mut store, paths.table_pin_right_on, true);
    publish(&mut store, paths.table_variable_height_on, false);
    publish(&mut store, paths.table_large_scale_on, false);
    publish(
        &mut store,
        paths.table_columns,
        COLUMNS
            .iter()
            .map(|spec| {
                let pin_tag = match spec.default_pin {
                    ColumnPin::Left => "[L] ",
                    ColumnPin::Right => "[R] ",
                    ColumnPin::None => "",
                };
                TableColItem {
                    id: spec.key.into(),
                    label: format!("{pin_tag}{}", spec.label).into(),
                    align: column_align(spec.key, spec.numeric).into(),
                }
            })
            .collect(),
    );

    let mut tree = UiTree::new();
    let mut controls = BaseRuntime::default();
    let mount = LiveMount::mount_compiled(
        (&mut tree, &mut store, &mut controls),
        &blueprint.compile(&tags)?,
        bindings::Entries::TABLESHOWCASEROOT,
        MountOptions::default(),
    )?;
    let bindings = Bindings::bind_mount(&mount, &tree, &mut store)?;
    let mut ui = Box::new(HostedSurface::from_live_mount(tree, store, controls, mount));
    let mut app = TableShowcaseApp::new(bindings);
    let (tree, store, _, source) = ui.mount_parts_mut().ok_or("missing table source")?;
    let delta = source.take_delta(store);
    app.apply_mount_delta(tree, store, source, &delta);
    app.configure_initial_table()?;
    app.sync_store_controls(&mut ui.store);
    Ok((app, ui))
}

fn step_headless(
    app: &mut TableShowcaseApp,
    ui: &mut HostedSurface,
    text_cache: &mut TextLayoutCache,
    screen: UiSurface,
) -> Result<()> {
    let mut input = SurfaceFrameInput::new(
        ui.root,
        fret_core::layout::ViewportMetrics::new(screen.logical_size().into()),
        screen.scale_factor(),
        0.0,
    )
    .for_surface(screen);
    let scheme = match app.theme.system_theme() {
        Theme::Dark => ColorScheme::Dark,
        Theme::Light => ColorScheme::Light,
    };
    let mut environment = SurfaceEnvironment::new(input.viewport, 1.0, 1.0);
    environment.color_scheme = Some(scheme);
    environment.high_contrast = app.theme == ShowcaseTheme::HighContrast;
    ui.store
        .set_surface_environment(&ui.tree, ui.root, environment);
    ui.store.set_system_locale(
        Some(if app.rtl { "ar" } else { "en-US" }),
        if app.rtl {
            Direction::Rtl
        } else {
            Direction::Ltr
        },
    );
    app.frame_input = Some(input);
    app.sync_store_controls(&mut ui.store);
    // Step with a 200ms delta so theme background transitions and layout feedback settle completely.
    let mut now = Instant::now();
    for elapsed in [
        Duration::ZERO,
        Duration::from_millis(200),
        Duration::from_millis(200),
    ] {
        now += elapsed;
        input.delta_seconds = elapsed.as_secs_f32();
        app.frame_input = Some(input);
        ui.step_with_app_at(SurfaceId::ROOT, input, now, text_cache, app)?;
        app.sync_store_controls(&mut ui.store);
    }
    Ok(())
}

#[cfg(feature = "backend-wgpu")]
fn render_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    ui: &HostedSurface,
    text_cache: &TextLayoutCache,
    screen: UiSurface,
    out_path: &Path,
) -> Result<()> {
    let (logical_w, logical_h) = screen.logical_size();
    let scale = screen.scale_factor();
    let width = (logical_w * scale).round() as u32;
    let height = (logical_h * scale).round() as u32;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Table showcase headless output"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HEADLESS_TARGET.color_format(),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let mut pass = renderer.create_pass_state();
    pass.set_glyph_display_transfer(fret_render::ColorTransfer::Srgb);
    let mut stats = renderer.prepare_with_resolver(
        &mut pass,
        queue,
        ui.draw_list(),
        HEADLESS_TARGET,
        screen,
        text_cache,
    )?;
    // Drain per-frame glyph rasterization budget so cold first frames capture every glyph cleanly.
    for _ in 0..8 {
        if stats.deferred_glyph_rasters == 0 {
            break;
        }
        stats = renderer.prepare_with_resolver(
            &mut pass,
            queue,
            ui.draw_list(),
            HEADLESS_TARGET,
            screen,
            text_cache,
        )?;
    }
    if stats.draw_calls == 0 {
        return Err(format!("rendered zero draw calls for {}", out_path.display()).into());
    }
    if stats.deferred_glyph_rasters != 0 {
        return Err(format!(
            "{}: {} glyphs still deferred after warm-up passes",
            out_path.display(),
            stats.deferred_glyph_rasters
        )
        .into());
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.prepare_layers(
        &mut pass,
        &mut encoder,
        [width, height],
        fret_wgpu::BackdropSource::Clear(wgpu::Color::BLACK),
    )?;
    {
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer.render_screen(
            &pass,
            &mut fret_wgpu::UiRenderPass::new(&mut rpass, [width, height]),
        )?;
    }
    let stride = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Table showcase readback"),
        size: u64::from(stride) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    let submission = queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::PollType::Wait {
        submission_index: submission,
        timeout: None,
    })?;
    rx.recv()??;
    let mapped = buffer.get_mapped_range(..)?;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in mapped.chunks_exact(stride as usize) {
        pixels.extend_from_slice(&row[..(width * 4) as usize]);
    }
    drop(mapped);
    buffer.unmap();
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut png = png::Encoder::new(fs::File::create(out_path)?, width, height);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

fn assert_clean_frame(ui: &HostedSurface, label: &str) -> Result<()> {
    let missing_glyphs = ui
        .draw_list()
        .glyphs()
        .iter()
        .filter(|g| g.key.glyph_id == 0)
        .count();
    if missing_glyphs != 0 {
        return Err(format!("{label}: rendered {missing_glyphs} missing glyphs").into());
    }
    Ok(())
}

fn run_headless(dump_dir: Option<PathBuf>) -> Result<()> {
    #[cfg(not(feature = "backend-wgpu"))]
    if dump_dir.is_some() {
        return Err("--dump-dir requires the backend-wgpu feature".into());
    }
    let (mut app, mut ui) = build_showcase()?;
    let mut text_cache = showcase_fonts(true);
    let screen = UiSurface::Offscreen {
        width: WINDOW_SIZE[0] as f32,
        height: WINDOW_SIZE[1] as f32,
        scale_factor: 1.0,
    };
    #[cfg(feature = "backend-wgpu")]
    let mut gpu = if dump_dir.is_some() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
        Some((device, queue, renderer))
    } else {
        None
    };

    // Scenario 1: Default Dark TreeGrid + Multi-level headers + Pinned Left/Right columns
    step_headless(&mut app, &mut ui, &mut text_cache, screen)?;
    assert_clean_frame(&ui, "dark-treegrid")?;
    {
        let window = app.table_window.as_ref().ok_or("missing initial window")?;
        assert_eq!(window.header_groups.len(), 2);
        assert!(window.row_count() > 8, "first 3 packs should be expanded");
        let table = app.tables.get(app.table_node.unwrap()).unwrap();
        assert_eq!(
            table.table.engine().pin_demotion_policy(),
            PinDemotionPolicy::Never
        );
    }
    #[cfg(feature = "backend-wgpu")]
    if let (Some(dir), Some((device, queue, renderer))) = (&dump_dir, &mut gpu) {
        render_png(
            device,
            queue,
            renderer,
            &ui,
            &text_cache,
            screen,
            &dir.join("01_dark_treegrid.png"),
        )?;
    }

    // Scenario 2: Grouped by Category + Vertical & Horizontal Scroll + Sticky Group Header
    app.handle_showcase_action(Action::SetGroup("category".into()), None);
    app.scroll = [90.0, 110.0];
    app.table_dirty = true;
    step_headless(&mut app, &mut ui, &mut text_cache, screen)?;
    assert_clean_frame(&ui, "dark-grouped-sticky")?;
    {
        let window = app.table_window.as_ref().ok_or("missing grouped window")?;
        assert!(
            window.rows.iter().any(|r| r.sticky()),
            "scrolled grouped table should display a sticky group header"
        );
        assert!(
            window.scroll[0] > 0.0,
            "horizontal scroll should advance center pane"
        );
    }
    #[cfg(feature = "backend-wgpu")]
    if let (Some(dir), Some((device, queue, renderer))) = (&dump_dir, &mut gpu) {
        render_png(
            device,
            queue,
            renderer,
            &ui,
            &text_cache,
            screen,
            &dir.join("02_dark_grouped_sticky.png"),
        )?;
    }

    // Scenario 3: Light theme + Status Facet Filter + Variable Row Height
    app.handle_showcase_action(Action::SetTheme("light".into()), None);
    app.handle_showcase_action(Action::SetGroup("none".into()), None);
    app.handle_showcase_action(Action::SetStatusFilter("Ready".into()), None);
    app.handle_showcase_action(Action::ToggleVarHeight, None);
    step_headless(&mut app, &mut ui, &mut text_cache, screen)?;
    assert_clean_frame(&ui, "light-filtered-varheight")?;
    {
        let window = app.table_window.as_ref().ok_or("missing light window")?;
        assert!(
            window
                .rows
                .iter()
                .any(|r| (r.height() - f64::from(TALL_PARENT_HEIGHT)).abs() < 0.5),
            "variable row height override should be reflected in window"
        );
    }
    #[cfg(feature = "backend-wgpu")]
    if let (Some(dir), Some((device, queue, renderer))) = (&dump_dir, &mut gpu) {
        render_png(
            device,
            queue,
            renderer,
            &ui,
            &text_cache,
            screen,
            &dir.join("03_light_filtered_varheight.png"),
        )?;
    }

    // Scenario 4: RTL + High-Contrast + 10,000 Flat Rows + CSV Export
    app.handle_showcase_action(Action::SetTheme("high-contrast".into()), None);
    app.handle_showcase_action(Action::ToggleDir, None);
    app.handle_showcase_action(Action::SetStatusFilter("all".into()), None);
    app.handle_showcase_action(Action::ToggleScale, None);
    app.scroll = [60.0, 2400.0];
    app.table_dirty = true;
    step_headless(&mut app, &mut ui, &mut text_cache, screen)?;
    assert_clean_frame(&ui, "hc-rtl-10k")?;
    {
        let window = app.table_window.as_ref().ok_or("missing 10k window")?;
        assert_eq!(window.row_count(), LARGE_ROW_COUNT);
        assert!(
            window.rows.len() < 40,
            "10K rows must remain virtually windowed"
        );
    }
    app.handle_showcase_action(Action::CopyCsv, None);
    assert!(
        app.last_export_preview.lines().count() == 12,
        "CSV export should produce 12 lines"
    );
    #[cfg(feature = "backend-wgpu")]
    if let (Some(dir), Some((device, queue, renderer))) = (&dump_dir, &mut gpu) {
        render_png(
            device,
            queue,
            renderer,
            &ui,
            &text_cache,
            screen,
            &dir.join("04_hc_rtl_10k.png"),
        )?;
    }

    // Verify wheel scroll input path on the table viewport.
    let viewport_bounds = ui
        .tree
        .visual_bounds(app.table_node.unwrap())
        .ok_or("missing table viewport bounds")?;
    let wheel = PointerPhase::Wheel([0.0, 120.0], Default::default()).at(
        PointerId::Mouse,
        [
            viewport_bounds.x + viewport_bounds.width * 0.5,
            viewport_bounds.y + viewport_bounds.height * 0.5,
        ],
    );
    let before_y = app.scroll[1];
    assert!(app.intercept_input(SurfaceId::ROOT, &mut ui, &wheel));
    assert!(app.scroll[1] > before_y);

    println!(
        "table_showcase headless verification passed (TreeGrid, Grouping+Sticky, Facets, VarHeight, RTL+HC, 10K virtualized rows, CSV/TSV export)."
    );
    Ok(())
}

fn build_app_host(headless: bool, backend: HostBackend) -> Result<(AppHost, TableShowcaseApp)> {
    let (app, ui) = build_showcase()?;
    let mut config = HostConfig::new(
        "Fret DataTable Workbench (gridloom-core 0.3)",
        WINDOW_SIZE[0],
        WINDOW_SIZE[1],
    );
    config.backend = backend;
    let host = AppHost::new(config, ui).with_text_cache(Box::new(showcase_fonts(headless)));
    Ok((host, app))
}

fn run_native(backend: HostBackend) -> Result<()> {
    let (host, app) = build_app_host(false, backend)?;
    host.run(app)?;
    Ok(())
}

pub(super) fn run(backend: HostBackend, args: &[OsString]) -> Result<()> {
    let mut headless = false;
    let mut dump_dir = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--headless" {
            headless = true;
        } else if arg == "--dump-dir" {
            dump_dir = Some(PathBuf::from(
                iter.next().ok_or("--dump-dir requires a path")?,
            ));
            headless = true;
        } else {
            return Err(format!(
                "unknown argument `{}`\nusage: table_showcase [--backend auto|gpu|cpu] [--headless] [--dump-dir <dir>]",
                arg.to_string_lossy()
            )
            .into());
        }
    }
    if headless {
        run_headless(dump_dir)
    } else {
        run_native(backend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn showcase_blueprint_compiles_and_initializes() -> Result<()> {
        let (app, _ui) = build_showcase()?;
        let table_id = app
            .table_node
            .ok_or("missing mounted data_table viewport")?;
        let mounted = app.tables.get(table_id).ok_or("missing table controller")?;
        assert_eq!(mounted.table.columns().len(), COLUMNS.len());
        let facets = mounted
            .table
            .column_facets("status")
            .ok_or("missing status column facets")?;
        assert!(!facets.unique_counts().is_empty());
        Ok(())
    }

    #[test]
    fn telemetry_reports_lazy_selection_after_a_toggle() -> Result<()> {
        let (mut app, mut ui) = build_showcase()?;
        let id = app.table_node.ok_or("missing table viewport")?;
        let mounted = app.tables.get_mut(id).ok_or("missing table controller")?;
        assert!(mounted.table.select_all_rows());
        let first = mounted
            .table
            .selected_rows()
            .next()
            .ok_or("no data rows")?
            .to_owned();
        assert!(mounted.table.select_row(&first, false, true));
        let expected = mounted.table.selected_rows().count();
        assert!(expected > 0 && mounted.table.is_all_rows_selected_except());
        app.store_dirty = true;
        app.sync_store_controls(&mut ui.store);
        let telemetry = app
            .bindings
            .paths
            .table_engine_telemetry
            .get(&ui.store)
            .flatten()
            .ok_or("missing selection summary")?;
        assert!(
            telemetry.contains(&format!("sel={expected}r/0c")),
            "{telemetry}"
        );
        Ok(())
    }

    #[test]
    fn themed_table_colors_follow_the_viewport_without_probes() -> Result<()> {
        let (mut app, mut ui) = build_showcase()?;
        assert!(!SHOWCASE_SOURCE.contains("&probe_"));
        for name in [
            "row", "row_alt", "group", "selected", "pinned", "ready", "review", "draft", "blocked",
        ] {
            assert!(
                ui.live_mount()
                    .unwrap()
                    .named_node(&format!("probe_{name}"))
                    .is_none()
            );
        }
        let mut text = showcase_fonts(true);
        let screen = UiSurface::Offscreen {
            width: WINDOW_SIZE[0] as f32,
            height: WINDOW_SIZE[1] as f32,
            scale_factor: 1.0,
        };
        for (theme, raised, success) in [
            ("dark", [23, 23, 23], [16, 43, 32]),
            ("light", [255, 255, 255], [234, 246, 238]),
            ("high-contrast", [10, 10, 10], [16, 42, 32]),
            ("dark", [23, 23, 23], [16, 43, 32]),
        ] {
            app.handle_showcase_action(Action::SetTheme(theme.into()), None);
            step_headless(&mut app, &mut ui, &mut text, screen)?;
            let palette = app.palette.ok_or("missing table palette")?;
            let rgb = |[r, g, b]: [u8; 3]| Color::from_srgb8(r, g, b, 255);
            assert_eq!(palette.row_bg, rgb(raised), "{theme}");
            assert_eq!(palette.ready.0, rgb(success), "{theme}");
        }
        Ok(())
    }

    #[test]
    fn published_theme_button_changes_the_resolved_table_palette() -> Result<()> {
        use fret_core::KeyStroke;
        let (mut app, mut ui) = build_showcase()?;
        let mut text = showcase_fonts(true);
        let screen = UiSurface::Offscreen {
            width: WINDOW_SIZE[0] as f32,
            height: WINDOW_SIZE[1] as f32,
            scale_factor: 1.0,
        };
        step_headless(&mut app, &mut ui, &mut text, screen)?;
        assert_eq!(
            app.palette.unwrap().row_bg,
            Color::from_srgb8(23, 23, 23, 255)
        );
        let light = ui
            .tree
            .node_ids()
            .find(|&id| {
                ui.tree
                    .authored_semantics(id)
                    .and_then(|node| node.test_id.as_deref())
                    == Some("theme-light")
            })
            .ok_or("missing theme button")?;
        assert!(ui.tree.set_focus_in(ui.root, light));
        let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
        let mut clipboard = ClipboardService::default();
        for event in [
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
            InputEvent::KeyUp { stroke },
        ] {
            let root = ui.root;
            let (tree, store, controls) = ui.parts_mut();
            let mut response =
                controls.dispatch(tree, store, root, event.clone(), Default::default());
            ui.settle_input_with_app(
                &mut app,
                &mut clipboard,
                (HostWindowId::PRIMARY, SurfaceId::ROOT),
                Some(&event),
                &mut response,
                &mut text,
            );
        }
        assert_eq!(app.theme, ShowcaseTheme::Light);
        step_headless(&mut app, &mut ui, &mut text, screen)?;
        assert_eq!(app.palette.unwrap().row_bg, Color::WHITE);
        Ok(())
    }

    #[test]
    fn app_host_bootstrap_registers_primary_surface() -> Result<()> {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                let (host, _app) =
                    build_app_host(true, HostBackend::Cpu).map_err(|error| error.to_string())?;
                let mut session = host.into_session().map_err(|error| error.to_string())?;
                assert!(session.surface_mut(SurfaceId::ROOT).is_some());
                assert!(session.surface_mut(SurfaceId(2)).is_none());
                Ok::<(), String>(())
            })?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        Ok(())
    }
}
