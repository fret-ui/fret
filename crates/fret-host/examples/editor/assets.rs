use std::{ops::Range, sync::Arc};

use fret_base::{BaseRuntime, CollectionItem, ReadingAnchor, ScrollAnchor, SizeModel, VirtualAxis};
use fret_core::{
    DirtyFlags, InputEvent, InputResponse, Modifiers, NodeId, PointerButton, SeatId, UiTree,
    UiValue,
    layout::{Length, OverflowAnchor, Position, RootSizing},
    paint::{PaintOverlay, PaintOverlayContext},
    runtime::ThemeContextId,
};
use fret_data::{
    DataStore,
    patch::{MountedBlueprint, VirtualRowPool},
};
use fret_grid::{Cell, Grid, GridItem, GridLayout, GridSection, RowKey};
use fret_host::session::HostedSurface;
use fret_render::{BorderWidths, Color, DrawList, QuadPaint, Rect};

use super::{CapturedPointer, Result, compile_module, set_value};

const MIN_TILE: u32 = 64;
const MAX_TILE: u32 = 160;
const GAP: f64 = 4.0;
pub(super) const MARQUEE_INK: Color = Color::from_linear(0.04, 0.19, 0.58, 1.0);

pub(super) struct AssetBrowser {
    pub view: NodeId,
    pub grid: Grid,
    zoom: u32,
    viewport: [f64; 2],
    inventory: Option<Arc<[UiValue]>>,
    scroll_request: Option<[f64; 2]>,
    marquee: Option<Marquee>,
    listbox: NodeId,
    pool: VirtualRowPool<RowKey>,
    window_keys: Vec<RowKey>,
    window_rows: Option<Range<usize>>,
    window_fields: Vec<[UiValue; 4]>,
    selection_revision: Option<u64>,
    theme_context: Option<ThemeContextId>,
}

#[derive(Clone, Copy)]
struct Marquee {
    pointer: CapturedPointer,
    anchor: [f64; 2],
    point: [f32; 2],
    additive: bool,
}

impl AssetBrowser {
    pub fn new(view: NodeId, listbox: NodeId, surface: NodeId) -> Result<Self> {
        let zoom = 96;
        let source = include_str!("asset_tile.fret");
        let module = compile_module(
            "asset_tile.fret",
            &[("asset_tile.fret", source)],
            fret_base::CONTROL_TAGS,
        )?
        .compile(fret_base::CONTROL_TAGS)?;
        Ok(Self {
            view,
            grid: Grid::new(layout(zoom))?,
            zoom,
            viewport: [0.0; 2],
            inventory: None,
            scroll_request: None,
            marquee: None,
            listbox,
            pool: VirtualRowPool::new(
                module,
                "EditorAssetTile",
                usize::MAX,
                ["asset_key", "label", "kind", "selected"],
            )
            .with_presenting_surface(surface),
            window_keys: Vec::new(),
            window_rows: None,
            window_fields: Vec::new(),
            selection_revision: None,
            theme_context: None,
        })
    }

    pub fn seed(store: &mut DataStore) {
        set_value(store, "editor.grid_height", UiValue::F64(0.0));
        set_value(store, "editor.grid_zoom", 96.into());
        set_value(
            store,
            "editor.grid_tiles",
            UiValue::List(Default::default()),
        );
    }

    fn row_axis(&self) -> VirtualAxis {
        VirtualAxis::new(
            self.grid.row_count(),
            1,
            SizeModel::Uniform(tile_height(self.zoom)),
        )
        .expect("valid asset row geometry")
    }

    fn scroll_anchor(&self) -> Option<ReadingAnchor<RowKey>> {
        let axis = self.row_axis();
        let offset = self.grid.scroll_offset()[1];
        let band = axis.lookup(offset);
        let key = self.grid.item_at(Cell::new(band, 0))?.key.clone();
        Some(ReadingAnchor::capture(
            &axis,
            offset,
            self.viewport[1],
            self.grid.options().anchors[1],
            band,
            key,
        ))
    }

    fn restore_anchor(&mut self, anchor: Option<ReadingAnchor<RowKey>>, previous: &[UiValue]) {
        let Some(anchor) = anchor else { return };
        let band = self.grid.cell_of(&anchor.key).or_else(|| {
            let index = previous
                .iter()
                .position(|item| asset_key(item).map(RowKey::Uint).as_ref() == Some(&anchor.key))?;
            let mut before = previous[..index].iter().rev();
            let mut after = previous[index + 1..].iter();
            loop {
                let (next, previous) = (after.next(), before.next());
                if next.is_none() && previous.is_none() {
                    return None;
                }
                if let Some(cell) = next
                    .into_iter()
                    .chain(previous)
                    .filter_map(asset_key)
                    .find_map(|key| self.grid.cell_of(&RowKey::Uint(key)))
                {
                    return Some(cell);
                }
            }
        });
        let offset = anchor.restore(
            &self.row_axis(),
            self.viewport[1],
            band.map(|cell| cell.row),
        );
        self.grid.scroll_to([0.0, offset]);
        self.scroll_request = Some(self.grid.scroll_offset());
    }

    pub fn zoom_by(&mut self, steps: i32) -> Result<()> {
        let zoom = self
            .zoom
            .saturating_add_signed(steps.saturating_mul(8))
            .clamp(MIN_TILE, MAX_TILE);
        if zoom != self.zoom {
            let anchor = self.scroll_anchor();
            self.grid.set_layout(layout(zoom))?;
            self.zoom = zoom;
            self.restore_anchor(anchor, &[]);
            self.window_rows = None;
        }
        Ok(())
    }

    pub fn select(&mut self, seat: SeatId, key: &RowKey, modifiers: Modifiers) {
        self.grid.select_item_for_seat(seat, key, modifiers);
    }

    pub fn merge_visible_selection(&mut self, seat: SeatId, keys: &[UiValue]) {
        let toggle = Modifiers {
            ctrl: true,
            ..Default::default()
        };
        // The listbox proposes selection only for its mounted window.
        for key in &self.window_keys {
            let requested = keys.contains(&key.to_value());
            if self.grid.selected().contains(key) != requested {
                self.grid.select_item_for_seat(seat, key, toggle);
            }
        }
    }

    pub fn publish_selection(&self, seat: SeatId, store: &mut DataStore) -> UiValue {
        let selection = self.selection_value();
        set_value(store, "editor.grid_selection", selection.clone());
        let active = self
            .grid
            .selection_cursor_for_seat(seat)
            .map_or(UiValue::Null, RowKey::to_value);
        set_value(store, "editor.active_asset", active);
        selection
    }

    pub fn selection_value(&self) -> UiValue {
        let mut keys: Vec<_> = self.grid.selected().iter().map(RowKey::to_value).collect();
        keys.sort_unstable_by_key(UiValue::as_u64);
        UiValue::List(keys.into())
    }

    pub fn sync(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        controls: &mut BaseRuntime,
        mount: &MountedBlueprint,
    ) -> Result<()> {
        // This also runs between Core dispatch and delivery of a captured Up.
        // A retired capture alone cannot distinguish that release from a cancel.
        if self.marquee.is_some_and(|drag| !drag.pointer.is_live(tree)) {
            self.cancel_marquee(tree);
        }
        let bounds = tree.scroll_viewport_rect(self.view);
        let inventory = store
            .find_path("editor.asset_inventory")
            .and_then(|path| store.get(path));
        let replacement = match inventory {
            Some(UiValue::List(rows))
                if self
                    .inventory
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, rows)) =>
            {
                Some(Arc::clone(rows))
            }
            _ => None,
        };
        if bounds.is_some() && self.scroll_request.is_none() {
            self.grid
                .scroll_to(tree.scroll_offset(self.view).map(f64::from));
        }
        // Inventory and selection remain live while the pane has no layout.
        let viewport = bounds.map_or(self.viewport, |b| [b.width, b.height].map(f64::from));
        if replacement.is_some() || viewport != self.viewport {
            let anchor = self.scroll_anchor();
            if viewport != self.viewport {
                self.grid.set_viewport(viewport)?;
                self.viewport = viewport;
                self.window_rows = None;
            }
            if let Some(rows) = replacement {
                self.cancel_marquee(tree);
                self.replace_inventory(rows, anchor, store)?;
            } else {
                self.restore_anchor(anchor, &[]);
            }
        }
        if bounds.is_none() {
            return Ok(());
        }
        if let Some(target) = self.scroll_request {
            let _ = tree.set_scroll_offset(self.view, target.map(|value| value as f32));
            if (f64::from(tree.scroll_offset(self.view)[1]) - target[1]).abs() <= 0.01 {
                self.scroll_request = None;
            } else {
                tree.request_anim_frame(self.view);
            }
        }
        let theme_context = tree.node_theme_context(self.view);
        if self.window_rows.is_none() || self.theme_context != theme_context {
            self.pool.inherit_themes(tree, store, mount, self.view)?;
            self.theme_context = theme_context;
        }
        let axis = self.row_axis();
        let frame = axis.begin_frame(
            self.grid.scroll_offset()[1],
            viewport[1],
            ScrollAnchor::Start,
        );
        let rows = axis
            .plan(&frame, self.grid.options().overscan, &[], &[])
            .window;
        if self.window_rows.as_ref() == Some(&rows) {
            return self.sync_tile_selection(tree, store);
        }
        set_value(store, "editor.grid_height", UiValue::F64(axis.total_size()));
        set_value(store, "editor.grid_zoom", i64::from(self.zoom).into());
        let id = controls
            .control(self.listbox)
            .ok_or("Missing asset Listbox")?;
        // The browser packs one uncategorized section into uniform rows. Every
        // lane fits across this vertical scroller, including the clipped single
        // lane in a narrow pane. Absolute tile positions only change on reflow.
        let lanes = self.grid.lanes();
        let mut items = Vec::with_capacity(rows.len() * lanes);
        self.window_fields.clear();
        for row in rows.clone() {
            for column in 0..lanes {
                let Some(item) = self.grid.item_at(Cell::new(row, column)) else {
                    break;
                };
                let asset = item.value.as_object().expect("asset inventory object");
                let label = asset
                    .get("label")
                    .and_then(UiValue::as_str)
                    .unwrap_or("Untitled");
                let kind = asset
                    .get("kind")
                    .and_then(UiValue::as_str)
                    .unwrap_or("Asset");
                items.push(CollectionItem::new_typed(item.key.clone(), label));
                self.window_fields.push([
                    item.key.to_value(),
                    label.into(),
                    kind.into(),
                    self.grid.selected().contains(&item.key).into(),
                ]);
            }
        }
        if !controls.set_collection_items_by_key(tree, id, items)
            || !controls.reconcile_collection_window_by_key(
                tree,
                store,
                id,
                &mut self.pool,
                self.window_fields
                    .iter()
                    .map(<[_; 4]>::as_slice)
                    .enumerate(),
            )?
        {
            return Err("Asset Listbox rejected its collection window".into());
        }
        let px = |value: f64| Length::Px(value as f32);
        let tile_width = f64::from(self.zoom) + GAP;
        let height = tile_height(self.zoom);
        self.window_keys.clear();
        for (index, fields) in self.window_fields.iter().enumerate() {
            let key = RowKey::from_value(&fields[0]).expect("asset row key");
            let node = self
                .pool
                .row_mount(&key)
                .ok_or("Missing asset tile")?
                .root();
            let column = index % lanes;
            let row = rows.start + index / lanes;
            tree.set_root_sizing(node, RootSizing::Intrinsic { max: None })?;
            tree.node_mut(node)?.edit_style(|style| {
                style.position = Position::Absolute;
                style.inset.start = px(column as f64 * tile_width + GAP * 0.5);
                style.inset.top = px(axis.prefix(row) + GAP * 0.5);
                style.w = None;
                style.h = None;
                style.width = px((tile_width.min(viewport[0]) - GAP).max(0.0));
                style.height = px(height - GAP);
                style.overflow_anchor = OverflowAnchor::None;
            })?;
            self.window_keys.push(key);
        }
        self.window_rows = Some(rows);
        self.sync_tile_selection(tree, store)
    }

    fn sync_tile_selection(&mut self, tree: &mut UiTree, store: &mut DataStore) -> Result<()> {
        let revision = store
            .find_path("editor.grid_selection")
            .and_then(|path| store.revision(path));
        if revision == self.selection_revision {
            return Ok(());
        }
        // The Listbox owns selection semantics on the pooled row. Its child paints
        // the same selection through the AssetTile's authored selected input.
        for (key, _) in self.pool.slots() {
            let Some(key) = key else { continue };
            let path = self
                .pool
                .row_path(key, "selected")
                .ok_or("asset selection field")?;
            let value = self.grid.selected().contains(key).into();
            if store.get(path) != Some(&value) {
                let token = self.pool.slot_token(key).ok_or("asset selection slot")?;
                if !self.pool.set_guarded(tree, store, token, path, value) {
                    return Err("Asset tile rejected its selection projection".into());
                }
            }
        }
        self.pool.flush(tree, store)?;
        self.selection_revision = revision;
        Ok(())
    }

    fn replace_inventory(
        &mut self,
        rows: Arc<[UiValue]>,
        anchor: Option<ReadingAnchor<RowKey>>,
        store: &mut DataStore,
    ) -> Result<()> {
        self.grid.set_sections(vec![GridSection {
            category: None,
            items: rows
                .iter()
                .filter_map(|row| {
                    Some(GridItem {
                        key: RowKey::Uint(asset_key(row)?),
                        value: row.clone(),
                    })
                })
                .collect(),
        }])?;
        self.publish_selection(SeatId::PRIMARY, store);
        let previous = self.inventory.replace(rows);
        self.window_rows = None;
        self.restore_anchor(anchor, previous.as_deref().unwrap_or_default());
        Ok(())
    }

    pub fn input(
        &mut self,
        ui: &mut HostedSurface,
        event: &InputEvent,
        response: &mut InputResponse,
    ) -> Result<()> {
        let device = response.pointer_device;
        if let Some(drag) = self.marquee {
            if drag.pointer.cancelled(event, response) {
                self.cancel_marquee(&mut ui.tree);
                response.consumed = true;
            } else if let InputEvent::PointerUp {
                id,
                point,
                button: PointerButton::Primary,
            } = *event
                && drag.pointer.owns(device, id)
            {
                if drag.pointer.released_to_owner(&ui.tree, response)
                    && let Some(end) = self.content_point(&ui.tree, point)
                {
                    let seat = drag.pointer.seat.seat;
                    self.grid
                        .select_marquee_for_seat(seat, drag.anchor, end, drag.additive);
                    self.publish_selection(seat, &mut ui.store);
                    response.consumed = true;
                }
                self.cancel_marquee(&mut ui.tree);
            } else {
                self.cancel_lost_marquee(&mut ui.tree);
                if let InputEvent::PointerMove { id, point, .. } = *event
                    && let Some(drag) = &mut self.marquee
                    && drag.pointer.owns(device, id)
                    && !response.suppressed
                {
                    drag.point = point;
                    ui.tree.mark_dirty(self.view, DirtyFlags::PAINT);
                    response.consumed = true;
                }
            }
            return Ok(());
        }
        if let InputEvent::PointerDown {
            id,
            point,
            button: PointerButton::Primary,
        } = *event
            && !response.suppressed
            && response.target.is_some_and(|node| {
                node == self.view || ui.tree.key(node) == Some("assets-content")
            })
            && let Some(anchor) = self.content_point(&ui.tree, point)
            && let Some(pointer) = CapturedPointer::begin(&mut ui.tree, device, id, self.view)
        {
            let keys = ui.tree.input_modifiers_for_seat(ui.root, pointer.seat.seat);
            self.marquee = Some(Marquee {
                pointer,
                anchor,
                point,
                additive: keys.shortcut() || keys.shift,
            });
            response.consumed = true;
        }
        Ok(())
    }

    pub fn cancel_lost_marquee(&mut self, tree: &mut UiTree) {
        if self.marquee.is_some_and(|drag| {
            !drag.pointer.is_captured(tree)
                || tree.kind(self.listbox).is_none()
                || tree.scroll_viewport_rect(self.view).is_none()
        }) {
            self.cancel_marquee(tree);
        }
    }

    fn cancel_marquee(&mut self, tree: &mut UiTree) {
        if let Some(drag) = self.marquee.take() {
            drag.pointer.release(tree);
            tree.mark_dirty(self.view, DirtyFlags::PAINT);
        }
    }

    fn content_point(&self, tree: &UiTree, point: [f32; 2]) -> Option<[f64; 2]> {
        let bounds = tree.scroll_viewport_rect(self.view)?;
        let [x, y] = tree.world_homography(self.view)?.unproject(point)?;
        let x = (x - bounds.x).clamp(0.0, bounds.width);
        let x = if tree.resolved_layout_direction(self.view).is_rtl() {
            bounds.width - x
        } else {
            x
        };
        let y = (y - bounds.y).clamp(0.0, bounds.height);
        let offset = tree.scroll_offset(self.view);
        Some([
            f64::from(x) + f64::from(offset[0]),
            f64::from(y) + f64::from(offset[1]),
        ])
    }

    fn marquee_rect(&self, tree: &UiTree, bounds: Rect) -> Option<Rect> {
        let drag = self.marquee.filter(|drag| drag.pointer.is_captured(tree))?;
        let viewport = tree.scroll_viewport_rect(self.view)?;
        let scroll = tree.scroll_offset(self.view).map(f64::from);
        let rtl = tree.resolved_layout_direction(self.view).is_rtl();
        let project = |[x, y]: [f64; 2]| {
            let x = ((x - scroll[0]) as f32).clamp(0.0, viewport.width);
            let y = ((y - scroll[1]) as f32).clamp(0.0, viewport.height);
            let x = if rtl { viewport.width - x } else { x };
            [bounds.x + viewport.x + x, bounds.y + viewport.y + y]
        };
        let [x1, y1] = project(drag.anchor);
        let [x2, y2] = project(self.content_point(tree, drag.point)?);
        Some(Rect::new(
            x1.min(x2),
            y1.min(y2),
            (x2 - x1).abs(),
            (y2 - y1).abs(),
        ))
    }
}

impl PaintOverlay for AssetBrowser {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.view && self.marquee.is_some()).then_some(bounds)
    }

    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        let Some(rect) = self.marquee_rect(tree, context.bounds) else {
            return;
        };
        out.push_quad(
            rect,
            MARQUEE_INK.modulate_alpha(0.18),
            BorderWidths::all(1.0),
            context.opacity,
            QuadPaint {
                border_color: MARQUEE_INK,
                ..Default::default()
            },
        );
    }
}

fn layout(zoom: u32) -> GridLayout {
    GridLayout::Responsive {
        tile_width: f64::from(zoom) + GAP,
        tile_height: tile_height(zoom),
        header_height: 24.0,
    }
}

fn tile_height(zoom: u32) -> f64 {
    (f64::from(zoom) * 0.72).round() + GAP
}

fn asset_key(row: &UiValue) -> Option<u64> {
    row.as_object()?.get("id")?.as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory(keys: impl IntoIterator<Item = usize>) -> Arc<[UiValue]> {
        keys.into_iter()
            .map(|key| UiValue::Object(Arc::new([("id".into(), (key as u64).into())].into())))
            .collect()
    }

    #[test]
    fn asset_inventory_keeps_the_reading_key_or_its_nearest_old_neighbor() -> Result<()> {
        let mut browser =
            AssetBrowser::new(NodeId::default(), NodeId::default(), NodeId::default())?;
        let mut store = DataStore::new();
        browser.viewport = [99.0, 100.0];
        browser.grid.set_viewport(browser.viewport)?;
        browser.replace_inventory(inventory(0..20), None, &mut store)?;
        browser.select(SeatId::PRIMARY, &RowKey::Uint(6), Modifiers::default());
        let row = tile_height(browser.zoom);
        browser.grid.scroll_to([0.0, row * 6.0 + 10.0]);
        let anchor = browser.scroll_anchor();
        browser.replace_inventory(
            inventory([20, 21].into_iter().chain(0..20)),
            anchor,
            &mut store,
        )?;
        let selection = store.find_path("editor.grid_selection").unwrap();
        assert_eq!(
            store.get(selection).and_then(UiValue::as_list),
            Some([6u64.into()].as_slice())
        );
        assert_eq!(browser.grid.scroll_offset()[1], row * 8.0 + 10.0);

        let anchor = browser.scroll_anchor();
        browser.replace_inventory(
            inventory([21, 20, 7].into_iter().chain(8..20)),
            anchor,
            &mut store,
        )?;
        assert_eq!(
            store.get(selection).and_then(UiValue::as_list),
            Some([].as_slice())
        );
        assert_eq!(browser.grid.scroll_offset()[1], row * 2.0 + 10.0);
        Ok(())
    }
}
