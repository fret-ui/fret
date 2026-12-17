//! Synchronous solved surface geometry, tab-strip chrome, overflow popups, and hit-testing.

use std::collections::{BTreeMap, HashSet};

use dockspace::{
    Axis, ClosePolicy, DockError, DockSide, Dockspace, DragSource, FloatingId, ItemId, JunctionId,
    LayoutDirection, LayoutMetrics, LogicalPoint, LogicalRect, NodeId, ResizeEdge, SolvedTree,
    SplitterId, SurfaceId, SurfaceLayout, TabDropSlot, TabKey, TabMemberInfo,
};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripConfig, TabStripHit};
use fret_core::CursorIcon;
use fret_render::Rect;

use crate::{PaneMetrics, PanePlacement, measure::TabLabelMeasurer, pane::rect};

/// Visible tab header geometry for one solved tab entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresentedTab {
    pub tabs_node: NodeId,
    pub key: TabKey,
    pub item: Option<ItemId>,
    pub bounds: Rect,
    pub selected: bool,
}

/// Active overflow tab-list popup state persisted across frames by [`DockChromeState`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct OpenPopup {
    tabs_node: NodeId,
    anchor: LogicalRect,
    scroll_offset: f64,
    cursor: Option<TabKey>,
}

/// Solved overflow tab-list popup ready to paint and hit-test.
#[derive(Debug, Clone, PartialEq)]
pub struct SolvedOpenPopup {
    pub tabs_node: NodeId,
    pub anchor: LogicalRect,
    pub menu: SolvedPopupMenu,
    pub members: Vec<TabMemberInfo>,
}

/// Front-to-back hit-test result on a [`SolvedSurface`].
#[derive(Debug, Clone, PartialEq)]
pub enum SurfaceHit {
    PopupRow {
        tabs_node: NodeId,
        key: TabKey,
    },
    PopupBody {
        tabs_node: NodeId,
    },
    PopupBackdrop,
    FloatingResize {
        floating: FloatingId,
        edge: ResizeEdge,
    },
    FloatingTitle {
        floating: FloatingId,
    },
    FloatingBody {
        floating: FloatingId,
        background_floating: Option<FloatingId>,
    },
    EdgeDockResize {
        side: DockSide,
    },
    EdgeDockStrip {
        side: DockSide,
        auto_collapsed: bool,
    },
    Junction {
        id: JunctionId,
        has_horizontal: bool,
        has_vertical: bool,
        background_floating: Option<FloatingId>,
    },
    Splitter {
        id: SplitterId,
        axis: Axis,
        background_floating: Option<FloatingId>,
    },
    TabStrip {
        tabs_node: NodeId,
        hit: TabStripHit,
        background_floating: Option<FloatingId>,
    },
    Pane {
        placement: PanePlacement,
        local: [f32; 2],
        background_floating: Option<FloatingId>,
    },
}

impl SurfaceHit {
    /// Returns the background contained floating window that should be raised to front, if any.
    pub fn background_floating(&self) -> Option<FloatingId> {
        match *self {
            Self::FloatingBody {
                background_floating,
                ..
            }
            | Self::Junction {
                background_floating,
                ..
            }
            | Self::Splitter {
                background_floating,
                ..
            }
            | Self::TabStrip {
                background_floating,
                ..
            }
            | Self::Pane {
                background_floating,
                ..
            } => background_floating,
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct TabStripState {
    scroll_offset: f64,
    selected: Option<TabKey>,
}

/// Per-surface retained chrome state (tab-strip scroll offsets and overflow popup).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DockChromeState {
    captured: PaneMetrics,
    items: Option<(u64, Vec<ItemId>)>,
    tab_strips: BTreeMap<NodeId, TabStripState>,
    open_popup: Option<OpenPopup>,
    pub strip_config: TabStripConfig,
}

impl DockChromeState {
    fn capture<'a>(
        &'a mut self,
        dock: &Dockspace,
        metrics: &'a dyn LayoutMetrics,
    ) -> crate::measure::FrameMetrics<'a> {
        if self
            .items
            .as_ref()
            .is_none_or(|(version, _)| *version != dock.version())
        {
            self.items = Some((dock.version(), dock.all_items()));
            self.captured = PaneMetrics::default();
        }
        if let Some((_, items)) = &self.items {
            for &item in items {
                self.captured.set(item, metrics.pane_sizing(item));
            }
        }
        crate::measure::FrameMetrics {
            panes: std::cell::RefCell::new(&mut self.captured),
            chrome: metrics,
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_strip_config(mut self, strip_config: TabStripConfig) -> Self {
        self.strip_config = strip_config;
        self
    }

    pub fn has_open_popup(&self) -> bool {
        self.open_popup.is_some()
    }

    pub fn open_popup_node(&self) -> Option<NodeId> {
        self.open_popup.map(|popup| popup.tabs_node)
    }

    pub fn open_popup(&mut self, tabs_node: NodeId, anchor: LogicalRect) {
        self.open_popup = Some(OpenPopup {
            tabs_node,
            anchor,
            scroll_offset: 0.0,
            cursor: None,
        });
    }

    /// Highlighted keyboard target, independent of the committed active tab.
    pub fn popup_cursor(&self) -> Option<TabKey> {
        self.open_popup?.cursor
    }

    pub(crate) fn focus_popup_row(&mut self, menu: &SolvedPopupMenu, index: usize) {
        let Some(open) = &mut self.open_popup else {
            return;
        };
        let row = &menu.rows[index];
        open.cursor = Some(row.key);
        let top = row.bounds.y() - menu.viewport.y() + menu.scroll_offset;
        let bottom = top + row.bounds.height();
        open.scroll_offset = open
            .scroll_offset
            .clamp((bottom - menu.viewport.height()).min(top), top)
            .clamp(0.0, menu.max_scroll_offset);
    }

    pub fn close_popup(&mut self) -> bool {
        self.open_popup.take().is_some()
    }

    pub fn scroll_tab_strip(
        &mut self,
        tabs_node: NodeId,
        delta: f64,
        strip: &SolvedTabStrip,
    ) -> bool {
        if strip.max_scroll_offset <= 0.0 || !delta.is_finite() {
            return false;
        }
        let state = self.tab_strips.entry(tabs_node).or_insert(TabStripState {
            scroll_offset: strip.scroll_offset,
            selected: None,
        });
        let previous = state.scroll_offset;
        state.scroll_offset = (previous + delta).clamp(0.0, strip.max_scroll_offset);
        state.scroll_offset != previous
    }

    pub fn ensure_tab_visible(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        strip: &SolvedTabStrip,
    ) -> bool {
        let next = strip.ensure_tab_visible(key);
        let state = self.tab_strips.entry(tabs_node).or_insert(TabStripState {
            scroll_offset: strip.scroll_offset,
            selected: None,
        });
        let prev = std::mem::replace(&mut state.scroll_offset, next);
        (next - prev).abs() > 1e-3
    }

    pub fn scroll_popup(&mut self, delta: f64, menu: &SolvedPopupMenu) -> bool {
        let Some(popup) = &mut self.open_popup else {
            return false;
        };
        if menu.max_scroll_offset <= 0.0 || !delta.is_finite() {
            return false;
        }
        let next = (popup.scroll_offset + delta).clamp(0.0, menu.max_scroll_offset);
        std::mem::replace(&mut popup.scroll_offset, next) != next
    }

    /// Solves a read-only snapshot of the surface and its chrome.
    pub fn solve(
        &mut self,
        dock: &Dockspace,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        measurer: &mut TabLabelMeasurer<'_>,
    ) -> Result<SolvedSurface, DockError> {
        let layout = dock.solve(surface, bounds, direction, &self.capture(dock, metrics))?;
        Ok(self.solve_chrome(dock, layout, measurer, self.captured.clone()))
    }

    /// Solves and retains the exact pane constraints for presentation and input.
    pub fn solve_panes(
        &mut self,
        dock: &Dockspace,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: PaneMetrics,
        measurer: &mut TabLabelMeasurer<'_>,
    ) -> Result<SolvedSurface, DockError> {
        let layout = dock.solve(surface, bounds, direction, &metrics)?;
        Ok(self.solve_chrome(dock, layout, measurer, metrics))
    }

    /// Solves and records the frame that drives subsequent dock gestures.
    pub fn solve_frame(
        &mut self,
        dock: &mut Dockspace,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        measurer: &mut TabLabelMeasurer<'_>,
    ) -> Result<SolvedSurface, DockError> {
        let layout = dock.solve_frame(surface, bounds, direction, &self.capture(dock, metrics))?;
        Ok(self.solve_chrome(dock, layout, measurer, self.captured.clone()))
    }

    fn solve_chrome(
        &mut self,
        dock: &Dockspace,
        mut layout: SurfaceLayout,
        measurer: &mut TabLabelMeasurer<'_>,
        pane_metrics: PaneMetrics,
    ) -> SolvedSurface {
        let SurfaceLayout {
            surface,
            bounds,
            direction,
            ..
        } = layout;
        let mut live_tabs = HashSet::new();
        let mut strips = BTreeMap::new();
        let mut tabs = Vec::new();

        for solved_tabs in layout.all_tabs() {
            live_tabs.insert(solved_tabs.node);
            let Some(header) = solved_tabs.header_bounds else {
                continue;
            };
            let strip_config = self.strip_config;
            let state = self.tab_strips.entry(solved_tabs.node).or_default();
            let mut solve_strip = |scroll| {
                SolvedTabStrip::solve(
                    header,
                    &solved_tabs.members,
                    scroll,
                    direction,
                    strip_config,
                    |member| tab_is_closable(dock, member),
                    |member| measurer.tab_width(member),
                )
            };
            let mut strip = solve_strip(state.scroll_offset);
            if let Some(key) = solved_tabs.selected
                && solved_tabs.selected != state.selected
            {
                let revealed = strip.ensure_tab_visible(key);
                if revealed != strip.scroll_offset {
                    strip = solve_strip(revealed);
                }
            }
            state.selected = solved_tabs.selected;
            state.scroll_offset = strip.scroll_offset;
            for item in &strip.tabs {
                let bounds = rect(item.visible_bounds);
                if bounds.width > 0.0 && bounds.height > 0.0 {
                    tabs.push(PresentedTab {
                        tabs_node: solved_tabs.node,
                        key: item.key,
                        item: item.key.item(),
                        bounds,
                        selected: item.selected,
                    });
                }
            }
            strips.insert(solved_tabs.node, strip);
        }
        self.tab_strips.retain(|node, _| live_tabs.contains(node));

        let mut popup = None;
        if let Some(open) = &mut self.open_popup {
            if let Some(solved_tabs) = layout
                .all_tabs()
                .find(|tabs| tabs.node == open.tabs_node && tabs.header_bounds.is_some())
            {
                let anchor = strips
                    .get(&open.tabs_node)
                    .and_then(|s| s.overflow_menu)
                    .or(solved_tabs.header_bounds)
                    .unwrap_or(open.anchor);
                open.anchor = anchor;
                let max_h = (bounds.height() * 0.65).max(120.0);
                let mut menu = SolvedPopupMenu::solve_in_direction(
                    anchor,
                    bounds,
                    &solved_tabs.members,
                    26.0,
                    220.0,
                    max_h,
                    4.0,
                    open.scroll_offset,
                    direction,
                );
                open.scroll_offset = menu.scroll_offset;
                if let Some(cursor) = open.cursor {
                    if menu.rows.iter().any(|row| row.key == cursor) {
                        for row in &mut menu.rows {
                            row.selected = row.key == cursor;
                        }
                    } else {
                        open.cursor = None;
                    }
                }
                popup = Some(SolvedOpenPopup {
                    tabs_node: open.tabs_node,
                    anchor,
                    menu,
                    members: solved_tabs.members.clone(),
                });
            } else {
                self.open_popup = None;
            }
        }

        let mut panes = Vec::new();
        let mut background_contained = BTreeMap::new();
        for dock_edge in &layout.edge_docks {
            if let Some(tree) = &dock_edge.tree {
                collect_tree_panes(surface, tree, &mut panes);
            }
        }
        if let Some(main) = &layout.main {
            collect_tree_panes(surface, main, &mut panes);
        }
        for fl in &layout.contained {
            let start = panes.len();
            collect_tree_panes(surface, &fl.tree, &mut panes);
            if !fl.is_frontmost {
                for pane in &panes[start..] {
                    background_contained.insert(pane.item, fl.id);
                }
            }
        }

        // Resolve the range against the very same weights and constraints as the
        // rectangles. All consumers, including paint and hit testing, use this flag.
        let mut splitters = BTreeMap::new();
        for tree in layout
            .edge_docks
            .iter_mut()
            .filter_map(|edge| edge.tree.as_mut())
            .chain(layout.main.iter_mut())
            .chain(layout.contained.iter_mut().map(|float| &mut float.tree))
        {
            for split in &mut tree.splitters {
                let range = dock
                    .splitter_range(surface, split.id, bounds, direction, &pane_metrics)
                    .ok();
                split.operable &=
                    dock.policy().allow_resizing && range.is_some_and(|r| r.min < r.max);
                // Track logical neighbors, never coordinates, across resize and reordering.
                let neighbors = [split.before_bounds, split.after_bounds].map(|track| {
                    tree.node_bounds
                        .iter()
                        .filter_map(|(&id, bounds)| {
                            let adjacent = match split.id {
                                SplitterId::Split { .. } => *bounds == track,
                                SplitterId::GridTrack {
                                    axis: Axis::Horizontal,
                                    ..
                                } => bounds.x() == track.x() && bounds.width() == track.width(),
                                SplitterId::GridTrack {
                                    axis: Axis::Vertical,
                                    ..
                                } => bounds.y() == track.y() && bounds.height() == track.height(),
                            };
                            adjacent.then_some(id)
                        })
                        .collect()
                });
                splitters.insert(split.id, SplitterSnapshot { range, neighbors });
            }
        }
        SolvedSurface(std::sync::Arc::new(SurfaceSnapshot {
            splitters,
            pane_metrics,
            config: dock.config().clone(),
            surface,
            version: dock.version(),
            active_drag_source: dock.active_drag_source(),
            layout,
            strips,
            popup,
            panes,
            tabs,
            background_contained,
        }))
    }
}

pub(crate) fn tab_is_closable(dock: &Dockspace, member: &TabMemberInfo) -> bool {
    match member.key {
        TabKey::Item(item) => dock.policy().effective_close(item) != ClosePolicy::Disabled,
        TabKey::Layout(node) => {
            let items = dock.items_in_node(node);
            !items.is_empty()
                && items
                    .iter()
                    .all(|&item| dock.policy().effective_close(item) != ClosePolicy::Disabled)
        }
    }
}

fn collect_tree_panes(surface: SurfaceId, tree: &SolvedTree, out: &mut Vec<PanePlacement>) {
    for pane in &tree.panes {
        let placement = PanePlacement::from_solved(surface, pane);
        if placement.visible_bounds().is_some() {
            out.push(placement);
        }
    }
}

/// Complete solved surface snapshot (layout, tab strips, popup, and back-to-front panes).
#[derive(Debug, Clone, PartialEq)]
pub struct SolvedSurface(std::sync::Arc<SurfaceSnapshot>);

#[derive(Debug, PartialEq)]
struct SplitterSnapshot {
    range: Option<dockspace::SplitterRange>,
    neighbors: [Vec<NodeId>; 2],
}

#[derive(Debug, PartialEq)]
struct SurfaceSnapshot {
    splitters: BTreeMap<SplitterId, SplitterSnapshot>,
    config: dockspace::LayoutConfig,
    pane_metrics: PaneMetrics,
    surface: SurfaceId,
    version: u64,
    active_drag_source: Option<DragSource>,
    layout: SurfaceLayout,
    strips: BTreeMap<NodeId, SolvedTabStrip>,
    popup: Option<SolvedOpenPopup>,
    panes: Vec<PanePlacement>,
    tabs: Vec<PresentedTab>,
    background_contained: BTreeMap<ItemId, FloatingId>,
}

impl SolvedSurface {
    pub(crate) fn geometry_matches(&self, other: &Self) -> bool {
        self.layout().direction == other.layout().direction
            && self.layout().bounds == other.layout().bounds
            && self.0.config == other.0.config
            && self.pane_metrics() == other.pane_metrics()
    }
    /// Pane sizing captured when solving this surface, including hidden tabs.
    pub fn pane_metrics(&self) -> &PaneMetrics {
        &self.0.pane_metrics
    }

    pub fn surface(&self) -> SurfaceId {
        self.0.surface
    }

    pub fn version(&self) -> u64 {
        self.0.version
    }

    pub fn active_drag_source(&self) -> Option<DragSource> {
        self.0.active_drag_source
    }

    pub fn matches(&self, dock: &Dockspace) -> bool {
        dock.version() == self.0.version
    }

    pub fn layout(&self) -> &SurfaceLayout {
        &self.0.layout
    }

    /// Numeric position and limits captured with the solved geometry.
    pub fn splitter_range(&self, id: SplitterId) -> Option<dockspace::SplitterRange> {
        self.0.splitters.get(&id)?.range
    }

    /// Logical identities of the nodes on each adjacent track, in physical order.
    pub fn splitter_neighbors(&self, id: SplitterId) -> Option<&[Vec<NodeId>; 2]> {
        Some(&self.0.splitters.get(&id)?.neighbors)
    }

    pub fn strips(&self) -> &BTreeMap<NodeId, SolvedTabStrip> {
        &self.0.strips
    }

    pub fn strip(&self, tabs_node: NodeId) -> Option<&SolvedTabStrip> {
        self.0.strips.get(&tabs_node)
    }

    pub fn popup(&self) -> Option<&SolvedOpenPopup> {
        self.0.popup.as_ref()
    }

    pub fn panes(&self) -> &[PanePlacement] {
        &self.0.panes
    }

    pub fn tabs(&self) -> &[PresentedTab] {
        &self.0.tabs
    }

    pub fn placement(&self, item: ItemId) -> Option<PanePlacement> {
        self.0.panes.iter().rfind(|pane| pane.item == item).copied()
    }

    pub fn tab_at(&self, point: [f32; 2]) -> Option<PresentedTab> {
        let logical = LogicalPoint::new(f64::from(point[0]), f64::from(point[1])).ok()?;
        let SurfaceHit::TabStrip {
            tabs_node,
            hit: TabStripHit::TabBody(key) | TabStripHit::TabClose(key),
            ..
        } = self.hit_test(logical)?
        else {
            return None;
        };
        self.0
            .tabs
            .iter()
            .find(|tab| tab.tabs_node == tabs_node && tab.key == key)
            .copied()
    }

    pub fn background_floating_for(&self, item: ItemId) -> Option<FloatingId> {
        self.0.background_contained.get(&item).copied()
    }

    /// Hit-tests `point` in exact front-to-back Z-order matching [`crate::paint_surface`].
    pub fn hit_test(&self, point: LogicalPoint) -> Option<SurfaceHit> {
        if let Some(popup) = &self.0.popup {
            if popup.menu.bounds.contains(point) {
                for row in &popup.menu.rows {
                    if row.visible_bounds.is_some_and(|vis| vis.contains(point)) {
                        return Some(SurfaceHit::PopupRow {
                            tabs_node: popup.tabs_node,
                            key: row.key,
                        });
                    }
                }
                return Some(SurfaceHit::PopupBody {
                    tabs_node: popup.tabs_node,
                });
            }
            if self.0.layout.bounds.contains(point) {
                return Some(SurfaceHit::PopupBackdrop);
            }
            return None;
        }

        // 1. Contained floating frames in front-to-back Z-order.
        for fl in self.0.layout.contained.iter().rev() {
            for slot in &fl.resize_edges {
                if slot.operable && slot.hit_bounds.contains(point) {
                    return Some(SurfaceHit::FloatingResize {
                        floating: fl.id,
                        edge: slot.edge,
                    });
                }
            }
            if fl.clip_bounds.contains(point) {
                if fl.title_bounds.contains(point) {
                    return Some(SurfaceHit::FloatingTitle { floating: fl.id });
                }
                let bg = (!fl.is_frontmost).then_some(fl.id);
                if let Some(hit) = self.hit_test_tree(&fl.tree, point, bg) {
                    return Some(hit);
                }
                // Floating frame body occludes surfaces behind it even on empty chrome margin.
                return Some(SurfaceHit::FloatingBody {
                    floating: fl.id,
                    background_floating: bg,
                });
            }
        }

        // 2. Edge docks (resize handles, collapsed strips, open trees).
        for dock in &self.0.layout.edge_docks {
            if dock.resize_handle.is_some_and(|r| r.contains(point)) {
                return Some(SurfaceHit::EdgeDockResize { side: dock.side });
            }
            if !dock.open
                && dock
                    .collapsed_strip_bounds
                    .is_some_and(|r| r.contains(point))
            {
                return Some(SurfaceHit::EdgeDockStrip {
                    side: dock.side,
                    auto_collapsed: dock.auto_collapsed,
                });
            }
            if let Some(tree) = &dock.tree
                && let Some(hit) = self.hit_test_tree(tree, point, None)
            {
                return Some(hit);
            }
        }

        // 3. Main tree.
        if let Some(main) = &self.0.layout.main
            && let Some(hit) = self.hit_test_tree(main, point, None)
        {
            return Some(hit);
        }

        None
    }

    fn hit_test_tree(
        &self,
        tree: &SolvedTree,
        point: LogicalPoint,
        background_floating: Option<FloatingId>,
    ) -> Option<SurfaceHit> {
        for junction in tree.junctions.iter().rev() {
            if junction.operable && junction.hit_bounds.contains(point) {
                return Some(SurfaceHit::Junction {
                    id: junction.id.clone(),
                    has_horizontal: junction.has_horizontal,
                    has_vertical: junction.has_vertical,
                    background_floating,
                });
            }
        }
        for splitter in tree.splitters.iter().rev() {
            if splitter.operable && splitter.hit_bounds.contains(point) {
                return Some(SurfaceHit::Splitter {
                    id: splitter.id,
                    axis: splitter.axis,
                    background_floating,
                });
            }
        }
        for tabs in tree.tabs.iter().rev() {
            if let Some(strip) = self.0.strips.get(&tabs.node)
                && let Some(hit) = strip.hit_test(point)
            {
                return Some(SurfaceHit::TabStrip {
                    tabs_node: tabs.node,
                    hit,
                    background_floating,
                });
            }
        }
        let raw = [point.x() as f32, point.y() as f32];
        for pane in tree.panes.iter().rev() {
            let placement = PanePlacement::from_solved(self.0.surface, pane);
            if let Some(local) = placement.hit_point(raw) {
                return Some(SurfaceHit::Pane {
                    placement,
                    local,
                    background_floating,
                });
            }
        }
        None
    }

    /// Resolves a fresh pane hit strictly when no chrome, popup, or front floating frame occludes it.
    pub fn pane_hit(&self, point: LogicalPoint) -> Option<(PanePlacement, [f32; 2])> {
        match self.hit_test(point)? {
            SurfaceHit::Pane {
                placement, local, ..
            } => Some((placement, local)),
            _ => None,
        }
    }

    /// Resolves the appropriate dock resize cursor at `point`, if hovering a resize handle.
    pub fn cursor_at(&self, point: LogicalPoint) -> Option<CursorIcon> {
        match self.hit_test(point)? {
            SurfaceHit::Splitter { axis, .. } => Some(match axis {
                Axis::Horizontal => CursorIcon::ColResize,
                Axis::Vertical => CursorIcon::RowResize,
            }),
            SurfaceHit::Junction {
                has_horizontal,
                has_vertical,
                ..
            } => match (has_horizontal, has_vertical) {
                (true, true) => Some(CursorIcon::Move),
                (true, false) => Some(CursorIcon::ColResize),
                (false, true) => Some(CursorIcon::RowResize),
                (false, false) => None,
            },
            SurfaceHit::EdgeDockResize { side } => Some(match side {
                DockSide::Left | DockSide::Right => CursorIcon::ColResize,
                DockSide::Top | DockSide::Bottom => CursorIcon::RowResize,
            }),
            SurfaceHit::FloatingResize { edge, .. } => Some(match edge {
                ResizeEdge::Top | ResizeEdge::Bottom => CursorIcon::NsResize,
                ResizeEdge::Left | ResizeEdge::Right => CursorIcon::EwResize,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorIcon::NwseResize,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorIcon::NeswResize,
            }),
            SurfaceHit::FloatingTitle { .. } => Some(CursorIcon::Grab),
            _ => None,
        }
    }

    /// Resolves a [`TabDropSlot`] when `point` hovers any visible tab bar header, respecting Z-order.
    pub fn tab_drop_slot_at(&self, point: LogicalPoint) -> Option<TabDropSlot> {
        for fl in self.0.layout.contained.iter().rev() {
            if fl.clip_bounds.contains(point) {
                return self.tree_tab_drop_slot(&fl.tree, point);
            }
        }
        for dock in &self.0.layout.edge_docks {
            if let Some(tree) = &dock.tree
                && let Some(slot) = self.tree_tab_drop_slot(tree, point)
            {
                return Some(slot);
            }
        }
        if let Some(main) = &self.0.layout.main {
            return self.tree_tab_drop_slot(main, point);
        }
        None
    }

    fn tree_tab_drop_slot(&self, tree: &SolvedTree, point: LogicalPoint) -> Option<TabDropSlot> {
        for tabs in tree.tabs.iter().rev() {
            let Some(strip) = self.0.strips.get(&tabs.node) else {
                continue;
            };
            if !strip.header_bounds.contains(point) {
                continue;
            }
            let hovered_tab = match strip.hit_test(point) {
                Some(TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) => Some(key),
                _ => None,
            };
            return Some(TabDropSlot {
                surface: self.0.surface,
                tabs_node: tabs.node,
                index: strip.drop_index_at(point),
                hovered_tab,
            });
        }
        None
    }
}
