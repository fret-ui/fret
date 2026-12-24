use fret_base::{RowKey, UiSurfaceRuntime};
use fret_core::{
    InputDeviceId, InputEvent, InputResponse, NodeId, PathId, PointerButton, PseudoState, SeatId,
    UiTree, UiValue,
    input::PointerCapture,
    layout::{EdgeInsets, Length},
    semantics::{SemanticActionRequest, SemanticsRole},
    text::TextVerticalAlign,
};
use fret_data::{
    BlueprintError, DataStore,
    frame::SurfaceFrameInput,
    patch::{MountDelta, MountedBlueprint},
};
use fret_grid::{DATA_GRID_TAG, GridItem, GridMounts, GridSection, GridSlot, PoolChange};
use fret_render::{BoxShadow, Color};
use fret_table::{
    ColumnDef, ColumnKey, DATA_TABLE_TAG, Row, Table, TableNodeChange, TableWindow, Tables,
    WindowRequest,
};

use super::{Result, text};

pub(super) const EXPORTS: [(&str, &str, &str); 2] = [
    ("review", "Review.png", "Ready"),
    ("draft", "Draft.jpeg", "Saved"),
];
const OLDER_EXPORTS: [(&str, &str, &str); 2] = [
    ("cover", "Cover.png", "Archived"),
    ("contact-sheet", "Contact sheet.jpeg", "Saved"),
];
pub(super) const PREVIEWS: [(&str, &str); 6] = [
    ("hero-preview", "Hero"),
    ("detail-preview", "Detail"),
    ("wireframe-preview", "Wireframe"),
    ("lighting-preview", "Lighting"),
    ("albedo-preview", "Albedo"),
    ("depth-preview", "Depth"),
];
pub(super) const EXPORT_COLUMNS: [(u64, &str); 2] = [(1, "Export"), (2, "State")];
const EXPORT_COLUMN_MIN: f32 = 96.0;

#[derive(Default)]
pub(super) struct GalleryCollections {
    tables: Tables,
    grids: GridMounts,
    table_node: Option<NodeId>,
    grid_node: Option<NodeId>,
    table_window: Option<TableWindow>,
    export_split: Option<(ColumnKey, f32)>,
    export_resize: Option<ExportResize>,
    hovered_row: Option<NodeId>,
    page_path: Option<PathId>,
    page: usize,
    bound_page: Option<usize>,
    export_query: String,
    grid_seeded: bool,
    input: Option<SurfaceFrameInput>,
    geometry: Option<[[f32; 2]; 2]>,
    palette: Option<Palette>,
    rtl: bool,
    layout_pending: bool,
    dirty: bool,
}

#[derive(Clone, Copy)]
struct ExportResize {
    device: InputDeviceId,
    seat: SeatId,
    capture: PointerCapture,
    start_widths: [f32; 2],
}

impl ExportResize {
    fn committed(self, event: &InputEvent, response: &InputResponse) -> bool {
        !response.suppressed
            && response.pointer_device == self.device
            && response.seat == self.seat
            && response.target == Some(self.capture.target)
            && matches!(
                *event,
                InputEvent::PointerUp { id, button: PointerButton::Primary, .. } if id == self.capture.id
            )
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Palette {
    row: Color,
    hover: Color,
    padding: EdgeInsets,
    font_size: Length,
    cell_probe: NodeId,
    tile: Color,
    selected: Color,
    selection_stroke: Option<BoxShadow>,
    line: Color,
    focus: Color,
    ink: Color,
}

impl Palette {
    fn read(tree: &UiTree, mount: &MountedBlueprint) -> Result<Self> {
        let style = |name| {
            mount
                .named_node(name)
                .and_then(|node| tree.style(node))
                .ok_or_else(|| format!("missing collection style {name}"))
        };
        let row = style("collection_row_style")?;
        let cell = style("collection_cell_style")?;
        let probe = mount
            .named_node("collection_cell_style")
            .ok_or("missing table cell probe")?;
        let tile = style("collection_tile_style")?;
        let selected = style("collection_selected_style")?;
        Ok(Self {
            row: row.background,
            hover: style("collection_hover_style")?.background,
            padding: cell.padding,
            cell_probe: probe,
            font_size: tree
                .effective_font_size(probe)
                .ok_or("missing table cell font")?,
            tile: tile.background,
            selected: selected.background,
            selection_stroke: selected
                .decoration
                .and_then(|d| d.shadows.iter().find(|s| s.inset).copied()),
            line: row.border_color,
            focus: selected.border_color,
            ink: cell.text_color,
        })
    }
}

impl GalleryCollections {
    pub(super) fn frame(&mut self, input: SurfaceFrameInput) {
        self.layout_pending |= self.input.is_none_or(|old| old.viewport != input.viewport);
        self.input = Some(input);
    }

    pub(super) fn apply_delta(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &MountedBlueprint,
        delta: &MountDelta,
    ) -> std::result::Result<(), BlueprintError> {
        self.tables
            .apply_delta(tree, store, Some(mount), delta, |_, _| {});
        let problems = self
            .grids
            .apply_delta(tree, store, Some(mount), delta, |_, _| {});
        if self
            .table_node
            .is_some_and(|id| self.tables.get(id).is_none())
        {
            self.table_node = None;
            self.table_window = None;
            self.bound_page = None;
            self.export_resize = None;
        }
        if self
            .grid_node
            .is_some_and(|id| self.grids.get(id).is_none())
        {
            self.grid_node = None;
            self.grid_seeded = false;
        }
        for &node in delta.spawned.iter().chain(&delta.props_changed) {
            match (mount.tag(node), tree.key(node)) {
                (_, Some("collections_page")) => {
                    self.page_path = mount.module_local_path(store, node, "export_page");
                }
                (Some(tag), Some("data_table_viewport")) if tag == DATA_TABLE_TAG.tag => {
                    self.table_node = Some(node);
                    self.layout_pending = true;
                    self.dirty = true;
                }
                (Some(tag), Some("data_grid_viewport")) if tag == DATA_GRID_TAG.tag => {
                    self.grid_node = Some(node);
                    self.layout_pending = true;
                    self.dirty = true;
                }
                _ => {}
            }
        }
        problems
            .into_iter()
            .next()
            .map_or(Ok(()), |(node, problem)| {
                Err(BlueprintError::new(
                    mount.source_span(node).unwrap_or_default(),
                    problem.to_string(),
                ))
            })
    }

    pub(super) fn sync(
        &mut self,
        runtime: &mut UiSurfaceRuntime<'_>,
        mount: &MountedBlueprint,
    ) -> Result<()> {
        let (Some(table_id), Some(grid_id), Some(input)) =
            (self.table_node, self.grid_node, self.input)
        else {
            return Ok(());
        };
        let page = usize::from(
            self.page_path
                .and_then(|path| runtime.frame.store.get(path))
                .and_then(UiValue::as_i64)
                == Some(2),
        );
        self.dirty |= self.page != page;
        self.page = page;
        let query = runtime
            .frame
            .store
            .find_path("showcase.export_query")
            .and_then(|path| runtime.frame.store.get(path))
            .and_then(UiValue::as_str)
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if query != self.export_query {
            self.export_query = query;
            self.bound_page = None;
            self.dirty = true;
        }
        let tree = &mut *runtime.frame.tree;
        let rtl = tree.root_direction() == fret_core::layout::Direction::Rtl;
        let palette = Palette::read(tree, mount)?;
        let viewport = |tree: &UiTree| {
            [table_id, grid_id].map(|id| {
                tree.content_bounds(id)
                    .map_or([0.0; 2], |bounds| [bounds.width, bounds.height])
            })
        };
        if self.layout_pending {
            input.layout(tree, runtime.frame.text);
            self.layout_pending = false;
            if let Some(table) = self.tables.get_mut(table_id) {
                table.settle_focus(tree);
            }
            if let Some(grid) = self.grids.get_mut(grid_id) {
                grid.settle_focus(tree);
            }
        }
        let geometry = viewport(tree);
        // Hover is routed by the tree even when the table model has no changes.
        let hovered = tree
            .pointer_hit_in(input.root, fret_core::PointerId::Mouse)
            .filter(|&node| {
                tree.pseudo_state(node).contains(PseudoState::HOVERED)
                    && tree
                        .semantic_node(node)
                        .is_some_and(|s| s.role == SemanticsRole::Row)
            });
        self.dirty |= self.hovered_row != hovered;
        self.hovered_row = hovered;
        if !self.dirty
            && self.geometry == Some(geometry)
            && self.palette == Some(palette)
            && self.rtl == rtl
        {
            if let Some(table) = self.tables.get_mut(table_id) {
                if let Some(window) = &self.table_window {
                    table.sync_header_layout(tree, window)?;
                }
                table.settle_focus(tree);
            }
            if let Some(grid) = self.grids.get_mut(grid_id) {
                grid.settle_focus(tree);
            }
            return Ok(());
        }
        if geometry
            .iter()
            .any(|[width, height]| *width <= 0.0 || *height <= 0.0)
        {
            return Ok(());
        }
        let [table_extent, grid_extent] = geometry;
        let table = self
            .tables
            .get_mut(table_id)
            .ok_or("missing gallery table")?;
        let exports = if self.page == 0 {
            &EXPORTS
        } else {
            &OLDER_EXPORTS
        };
        let [name_key, state_key] = EXPORT_COLUMNS.map(|(id, _)| RowKey::Uint(id).focus_key());
        let matches_query = |name: &str| name.to_lowercase().contains(&self.export_query);
        let row_count = exports
            .iter()
            .filter(|(_, name, _)| matches_query(name))
            .count();
        if self.bound_page != Some(self.page) {
            table.table.set_rows(
                exports
                    .iter()
                    .copied()
                    .filter(|(_, name, _)| matches_query(name))
                    .map(|(id, name, status)| {
                        let mut row = Row::new(id);
                        row.cells.extend([
                            (name_key.as_str().into(), text(name)),
                            (state_key.as_str().into(), text(status)),
                        ]);
                        row
                    })
                    .collect(),
            )?;
            if let Some((id, _, _)) = exports.iter().find(|(_, name, _)| matches_query(name)) {
                let _ = table.table.select_row(id, false, false);
            }
            self.table_window = None;
            self.bound_page = Some(self.page);
        }
        if table.table.set_row_height(
            table
                .table
                .row_height()
                .max(1.4 * input.viewport.root_font_size + 8.0),
        ) {
            self.table_window = None;
        }
        let width = table_extent[0];
        if self.geometry.is_none_or(|old| old[0][0] != width)
            || table.table.columns().is_empty()
            || self.rtl != rtl && self.export_resize.is_some()
        {
            if let Some(resize) = self.export_resize.take() {
                let _ = tree.release_pointer_capture_for_device(
                    resize.device,
                    resize.capture.id,
                    resize.capture.target,
                );
            }
            fit_export_columns(
                &mut table.table,
                [name_key.as_str(), state_key.as_str()],
                width,
                self.export_split.as_ref(),
            )?;
        }
        if let Some(request) = table.take_auto_fit_request() {
            let before = export_widths(&table.table);
            if request.apply(
                &mut table.table,
                runtime.frame.text,
                input.scale_factor(),
                input.viewport.root_font_size,
            ) && let Some(split) = couple_export_widths(&mut table.table, width, before)
            {
                self.export_split = Some(split);
            }
        }
        let mut scroll = self
            .table_window
            .as_ref()
            .map_or([0.0; 2], |window| window.scroll);
        if let Some(y) = table.take_scroll_request() {
            scroll[1] = y;
        }
        let window = table.table.window(WindowRequest {
            viewport: table_extent.map(f64::from),
            scroll,
            ..Default::default()
        });
        table.reconcile_nodes(tree, &window, |tree, change| {
            if let TableNodeChange::Cell(PoolChange::Bind { key, node, .. }) = change
                && let Some((_, name, status)) =
                    exports.iter().find(|(id, _, _)| *id == key.row.as_str())
            {
                let caption = if key.column.as_str() == name_key {
                    name
                } else {
                    status
                };
                let _ = tree
                    .node_mut(node)
                    .and_then(|mut node| node.set_text(*caption));
            }
        })?;
        for row in &window.rows {
            let Some(node) = table.row_node(&row.row.key) else {
                continue;
            };
            let state = tree.pseudo_state(node);
            tree.set_control_activation(node, true);
            let mut row_node = tree.node_mut(node)?;
            let selected = state.contains(PseudoState::SELECTED);
            // A pooled row can change keys, selection or theme without being remounted.
            let stroke = palette.selection_stroke.filter(|_| selected);
            row_node.edit_style(|style| {
                style.decoration = stroke.map(|shadow| {
                    let mut decoration = fret_render::QuadDecoration::default();
                    decoration.shadows.push(shadow);
                    decoration
                });
            })?;
            row_node.set_background(if selected {
                palette.selected
            } else if state.contains(PseudoState::HOVERED) {
                palette.hover
            } else {
                palette.row
            })?;
            let _ = row_node.apply_property("border-color", &UiValue::Color(palette.line));
            let _ = row_node.apply_property(
                "border-bottom-width",
                &UiValue::I64(i64::from(row.index + 1 != row_count)),
            );
        }
        // Text styling follows the active palette, including already resident pooled cells.
        for row in &window.rows {
            let fret_table::TableRowKey::Data(key) = &row.row.key else {
                continue;
            };
            for column in &window.columns {
                if let Some(node) = table.cell_node(&fret_table::CellKey {
                    row: key.clone(),
                    column: column.key.clone(),
                }) {
                    style_caption(tree, node, palette, false)?;
                }
            }
        }
        self.table_window = Some(window);

        let grid = self.grids.get_mut(grid_id).ok_or("missing gallery grid")?;
        if !self.grid_seeded {
            grid.set_sections(vec![GridSection {
                items: PREVIEWS
                    .into_iter()
                    .map(|(id, label)| GridItem {
                        key: id.into(),
                        value: text(label),
                    })
                    .collect(),
                ..Default::default()
            }])?;
            self.grid_seeded = true;
        }
        grid.set_viewport(grid_extent.map(f64::from))?;
        let plan = grid.sync_nodes(tree, grid_id, &[], |tree, change| {
            if let PoolChange::Bind {
                key: GridSlot::Item(key),
                node,
                ..
            } = change
                && let Some((id, caption)) =
                    PREVIEWS.iter().find(|(id, _)| Some(*id) == key.as_str())
            {
                let _ = tree.node_mut(node).and_then(|mut node| {
                    node.set_key(*id)?;
                    node.set_text(*caption)
                });
            }
        })?;
        for tile in &plan.tiles {
            if let Some(id) = grid.node(&tile.slot) {
                let selected = tree.pseudo_state(id).contains(PseudoState::SELECTED);
                style_caption(tree, id, palette, true)?;
                let mut node = tree.node_mut(id)?;
                node.set_background(if selected {
                    palette.selected
                } else {
                    palette.tile
                })?;
                node.set_border(
                    1.0,
                    if selected {
                        palette.focus
                    } else {
                        palette.line
                    },
                )?;
                node.edit_style(|style| {
                    const GUTTER: f32 = 4.0;
                    if let Some(Length::Px(left)) = style.inset.left {
                        style.inset.left = Some(Length::Px(left + GUTTER));
                    }
                    if let Length::Px(top) = style.inset.top {
                        style.inset.top = Length::Px(top + GUTTER);
                    }
                    if let Length::Px(width) = style.width {
                        style.width = Length::Px((width - GUTTER * 2.0).max(1.0));
                    }
                    if let Length::Px(height) = style.height {
                        style.height = Length::Px((height - GUTTER * 2.0).max(1.0));
                    }
                })?;
                let _ = node.apply_property("radius", &8.into());
            }
        }
        input.layout(tree, runtime.frame.text);
        if let Some(table) = self.tables.get_mut(table_id) {
            table.settle_focus(tree);
        }
        if let Some(grid) = self.grids.get_mut(grid_id) {
            grid.settle_focus(tree);
        }
        self.geometry = Some(geometry);
        self.palette = Some(palette);
        self.rtl = rtl;
        self.dirty = false;
        Ok(())
    }

    pub(super) fn input_before(&mut self, tree: &mut UiTree, event: &InputEvent) -> bool {
        let handled = self
            .table_node
            .and_then(|id| self.tables.get_mut(id))
            .zip(self.table_window.as_ref())
            .is_some_and(|(table, window)| table.handle_row_key(tree, window, event));
        self.dirty |= handled;
        handled
    }

    pub(super) fn input_after(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        event: &InputEvent,
        response: &mut InputResponse,
    ) {
        if let Some(grid) = self.grid_node.and_then(|id| self.grids.get_mut(id)) {
            self.dirty |= grid.handle_selection_input(tree, event, response);
        }
        if let Some(table) = self.table_node.and_then(|id| self.tables.get_mut(id)) {
            let before = export_widths(&table.table);
            // The table computes insertion slots along x. Reject releases outside
            // the header strip while leaving captured dividers free to cross its edges.
            let cancel_drop = match (event, response.target) {
                (
                    InputEvent::PointerUp {
                        id,
                        point,
                        button: PointerButton::Primary,
                    },
                    Some(target),
                ) if outside_column_header(tree, target, *point) => {
                    Some(InputEvent::PointerCancel { id: *id })
                }
                _ => None,
            };
            let handled = table.handle_input(tree, cancel_drop.as_ref().unwrap_or(event), response);
            let width = self.geometry.map(|geometry| geometry[0][0]);
            if handled {
                if let Some(width) = width {
                    let _ = couple_export_widths(&mut table.table, width, before);
                }
                self.dirty = true;
            }
            if let Some(resize) = self.export_resize {
                let capture = tree.pointer_capture_for_device(resize.device, resize.capture.id);
                if capture != Some(resize.capture) {
                    self.export_resize = None;
                    // Keep the committed split during preview and rollback. The
                    // starting widths can be clamped more tightly than that split.
                    if handled
                        && capture.is_none()
                        && resize.committed(event, response)
                        && export_widths(&table.table) != Some(resize.start_widths)
                        && let (Some(width), [first, _]) = (width, table.table.columns())
                    {
                        self.export_split = Some((first.key.clone(), first.size / width));
                    }
                }
            }
            if self.export_resize.is_none()
                && handled
                && let InputEvent::PointerDown {
                    id,
                    button: PointerButton::Primary,
                    ..
                } = *event
                && let Some(capture) = tree.pointer_capture_for_device(response.pointer_device, id)
                && capture.cancel_on_escape
                && tree.key(capture.target) == Some("data_table_resize")
                && let Some(start_widths) = before
            {
                self.export_resize = Some(ExportResize {
                    device: response.pointer_device,
                    seat: response.seat,
                    capture,
                    start_widths,
                });
            }
        }
        if matches!(
            event,
            InputEvent::PointerUp {
                button: fret_core::PointerButton::Primary,
                ..
            }
        ) && let Some(target) = tree.input_activation()
            && let Some(table) = self.table_node.and_then(|id| self.tables.get_mut(id))
            && let Some(row) = self
                .table_window
                .iter()
                .flat_map(|window| &window.rows)
                .find(|row| table.row_node(&row.row.key) == Some(target))
            && let fret_table::TableRowKey::Data(key) = &row.row.key
        {
            let modifiers = tree.input_modifiers();
            let primary = tree.shortcut_platform().is_primary(modifiers);
            self.dirty |= table.table.select_row(key, modifiers.shift, primary);
            response.consumed = true;
        }
        if self.dirty {
            tree.request_anim_frame(root);
        }
    }

    pub(super) fn semantic_action(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        request: SemanticActionRequest,
    ) -> bool {
        if let Some(node) = self.grid_node
            && let Some(grid) = self.grids.get_mut(node)
            && grid.handle_selection_action(tree, root, request)
        {
            let _ = tree.set_accessibility_focus(root, node);
            if let Some(key) = grid.selection_cursor().cloned() {
                let _ = grid.focus_item(tree, root, SeatId::PRIMARY, &key);
            }
            self.dirty = true;
            return true;
        }
        let handled = self
            .table_node
            .and_then(|id| self.tables.get_mut(id))
            .is_some_and(|table| table.handle_row_action(tree, root, request));
        self.dirty |= handled;
        handled
    }
}

fn outside_column_header(tree: &UiTree, target: NodeId, point: [f32; 2]) -> bool {
    if !tree
        .authored_semantics(target)
        .is_some_and(|semantics| semantics.role == SemanticsRole::ColumnHeader)
    {
        return false;
    }
    tree.parent(target)
        .and_then(|clip| tree.parent(clip))
        .filter(|&header| tree.key(header) == Some("data_table_columns"))
        .is_some_and(|header| {
            tree.layout_point(header, point)
                .zip(tree.bounds(header))
                .is_none_or(|([x, y], bounds)| !bounds.contains(x, y))
        })
}

fn export_widths(table: &Table) -> Option<[f32; 2]> {
    let [first, second] = table.columns() else {
        return None;
    };
    Some([first.size, second.size])
}

fn fit_export_columns(
    table: &mut Table,
    keys: [&str; 2],
    width: f32,
    preferred: Option<&(ColumnKey, f32)>,
) -> Result<()> {
    // The mounted resize gesture owns the divider column's width. Set its
    // bounds here so a drag can cross an edge and come back with capture intact.
    // Update definitions in the current author order. RTL mirrors that order.
    let mut columns = if let [first, second] = table.columns() {
        [first.clone(), second.clone()]
    } else {
        keys.map(|key| ColumnDef::new(key, width * 0.5))
    };
    let min = EXPORT_COLUMN_MIN.min(width * 0.5);
    let fraction = match preferred {
        Some((key, share)) if *key == columns[0].key => *share,
        Some((_, share)) => 1.0 - share,
        None => 0.5,
    };
    let first = (width * fraction).clamp(min, width - min);
    for (column, size) in columns.iter_mut().zip([first, width - first]) {
        column.size = size;
        column.min_size = min;
        column.max_size = width - min;
    }
    table.set_columns(columns.into())?;
    Ok(())
}

fn couple_export_widths(
    table: &mut Table,
    width: f32,
    before: Option<[f32; 2]>,
) -> Option<(ColumnKey, f32)> {
    let before = before?;
    let after = export_widths(table)?;
    let changed = match [after[0] != before[0], after[1] != before[1]] {
        [true, false] => 0,
        [false, true] => 1,
        // A reorder can exchange both widths without changing either column's size.
        _ => return None,
    };
    let size = after[changed];
    let neighbor = &table.columns()[1 - changed];
    let remaining = width - size;
    if neighbor.size != remaining {
        let key = neighbor.key.clone();
        table.set_column_size(&key, f64::from(remaining));
    }
    Some((table.columns()[changed].key.clone(), size / width))
}

fn style_caption(tree: &mut UiTree, id: NodeId, palette: Palette, centered: bool) -> Result<()> {
    let family = if centered {
        "Inter Variable, Noto Sans, sans-serif"
    } else {
        tree.effective_font_family(palette.cell_probe)
            .ok_or("missing table font family")?
    };
    let family = UiValue::from(family);
    let mut node = tree.node_mut(id)?;
    node.set_text_color(palette.ink)?;
    let _ = node.apply_property(
        "font-size",
        &UiValue::Length(if centered {
            Length::Rem(0.8125)
        } else {
            palette.font_size
        }),
    );
    let _ = node.apply_property("font-family", &family);
    let _ = node.apply_property("font-variant-numeric", &"tabular".into());
    let _ = node.apply_property("wrap", &false.into());
    let _ = node.apply_property("text-overflow", &"ellipsis".into());
    if centered {
        let _ = node.apply_property("text-align", &"center".into());
    } else {
        let _ = node.apply_property("pointer-filter", &"ignore-tree".into());
        node.edit_style(|style| {
            style.padding = palette.padding;
        })?;
    }
    let _ = tree.set_text_vertical_align(id, Some(TextVerticalAlign::Center));
    Ok(())
}
