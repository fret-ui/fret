//! Synchronous solved surface geometry, tab-strip chrome, overflow popups, and hit-testing.

use std::collections::{BTreeMap, HashSet};

use dockspace::{
    Axis, ClosePolicy, DockError, DockSide, Dockspace, DragSource, FloatingId, ItemId, JunctionId,
    LayoutDirection, LayoutMetrics, LogicalPoint, LogicalRect, NodeId, ResizeEdge, SolvedTree,
    SplitterId, SurfaceHitOwner, SurfaceId, SurfaceLayout, TabDropSlot, TabKey, TabMemberInfo,
    WorkspaceRevision,
};
use dockspace_chrome::{
    ContentSlotSpec, EdgeStripHit, HeaderActionSlot, PopupMenuConfig, PopupMenuHit,
    PopupMenuRequest, PopupRowMeasurement, SolvedContentSlots, SolvedEdgeStrip, SolvedHeader,
    SolvedPopupMenu, SolvedTabStrip, TabMeasurement, TabStripConfig, TabStripDropHit, TabStripHit,
    TabStripRequest, reveal_scroll_offset, solve_content_slots,
};
use fret_core::CursorIcon;
use fret_render::Rect;

use crate::{PaneMetrics, PanePlacement, measure::TabLabelMeasurer, pane::rect};

/// Visible tab header geometry for one solved tab entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresentedTab {
    /// Tab group containing this entry.
    pub tabs_node: NodeId,
    /// Identity of the item or nested layout.
    pub key: TabKey,
    /// Direct pane identity for an item tab.
    pub item: Option<ItemId>,
    /// Visible portion of the tab in surface coordinates.
    pub bounds: Rect,
    /// Whether this entry is active.
    pub selected: bool,
}

/// Active overflow tab-list popup state persisted across frames by [`DockChromeState`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct OpenPopup {
    pressed_close: Option<(u64, TabKey)>,
    tabs_node: NodeId,
    anchor: LogicalRect,
    scroll_offset: f64,
    cursor: Option<TabKey>,
}

/// Solved overflow tab-list popup ready to paint and hit-test.
#[derive(Debug, Clone, PartialEq)]
pub struct SolvedOpenPopup {
    /// Group whose overflow control opened the menu.
    pub tabs_node: NodeId,
    /// Header rectangle used for menu positioning.
    pub anchor: LogicalRect,
    /// Clipped rows and scroll geometry.
    pub menu: SolvedPopupMenu,
    /// Tab metadata in menu order.
    pub members: Vec<TabMemberInfo>,
}

/// Front-to-back hit-test result on a [`SolvedSurface`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SurfaceHit {
    /// The trailing close action of an overflow row.
    PopupClose {
        /// Group owning the menu.
        tabs_node: NodeId,
        /// Member to close without activating it.
        key: TabKey,
    },
    /// A selectable overflow entry.
    PopupRow {
        /// Group owning the menu.
        tabs_node: NodeId,
        /// Member represented by the row.
        key: TabKey,
    },
    /// Space inside the popup outside its selectable rows.
    PopupBody {
        /// Group owning the menu.
        tabs_node: NodeId,
    },
    /// Area outside an open menu that dismisses it on press.
    PopupBackdrop,
    /// An enabled resize handle on a floating window.
    FloatingResize {
        /// Frame being resized.
        floating: FloatingId,
        /// Side or corner under the pointer.
        edge: ResizeEdge,
    },
    /// Draggable title region of a floating frame.
    FloatingTitle {
        /// Frame owning the title.
        floating: FloatingId,
    },
    /// Opaque floating area outside its inner controls and panes.
    FloatingBody {
        /// Frame under the pointer.
        floating: FloatingId,
        /// Frame to raise on primary press, if behind another frame.
        background_floating: Option<FloatingId>,
    },
    /// Inner resize handle of an open drawer.
    EdgeDockResize {
        /// Logical drawer side.
        side: DockSide,
    },
    /// Mode button on a collapsed drawer, independent of the expand target.
    EdgeDockMode {
        /// Logical drawer side.
        side: DockSide,
    },
    /// Collapsed drawer strip.
    EdgeDockStrip {
        /// Logical drawer side.
        side: DockSide,
        /// Whether the solver temporarily collapsed an open drawer.
        auto_collapsed: bool,
    },
    /// Intersection of multiple dividers.
    Junction {
        /// Junction owning the resize gesture.
        id: JunctionId,
        /// Whether horizontal movement is available.
        has_horizontal: bool,
        /// Whether vertical movement is available.
        has_vertical: bool,
        /// Background frame to raise on press.
        background_floating: Option<FloatingId>,
    },
    /// Resizable divider between adjacent tracks.
    Splitter {
        /// Divider owning the resize gesture.
        id: SplitterId,
        /// Axis of pointer movement.
        axis: Axis,
        /// Background frame to raise on press.
        background_floating: Option<FloatingId>,
    },
    /// A group header, including its registered actions.
    TabStrip {
        /// Group owning the header.
        tabs_node: NodeId,
        /// Specific tab, control or empty header region.
        hit: TabStripHit,
        /// Background frame to raise on press.
        background_floating: Option<FloatingId>,
    },
    /// Visible pane content.
    Pane {
        /// Presented pane geometry.
        placement: PanePlacement,
        /// Position relative to the pane origin.
        local: [f32; 2],
        /// Background frame to raise on press.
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

#[derive(Debug, Clone, Default, PartialEq)]
struct HeaderActions {
    leading: Vec<HeaderActionSlot>,
    trailing: Vec<HeaderActionSlot>,
}

/// Per-surface retained chrome state (tab-strip scroll offsets and overflow popup).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DockChromeState {
    captured: PaneMetrics,
    items: Option<(u64, Vec<ItemId>)>,
    tab_strips: BTreeMap<NodeId, TabStripState>,
    header_actions: BTreeMap<NodeId, HeaderActions>,
    open_popup: Option<OpenPopup>,
    popup_id: u64,
    /// Tab widths, action spacing and overflow sizing for this surface.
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

    /// Creates empty chrome state with default strip sizing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Uses custom sizing for all groups on this surface.
    pub fn with_strip_config(mut self, strip_config: TabStripConfig) -> Self {
        self.strip_config = strip_config;
        self
    }

    /// Whether a slot is still registered, independently of the last presented frame.
    pub fn has_header_action(&self, node: NodeId, id: dockspace_chrome::HeaderActionId) -> bool {
        self.header_actions.get(&node).is_some_and(|slots| {
            slots
                .leading
                .iter()
                .chain(&slots.trailing)
                .any(|slot| slot.id == id)
        })
    }

    /// Replaces a group's slots in logical order. Pass two empty slices to clear them.
    /// Registrations survive hidden or collapsed groups and changes of reading direction.
    pub fn set_header_actions(
        &mut self,
        node: NodeId,
        leading: &[HeaderActionSlot],
        trailing: &[HeaderActionSlot],
    ) {
        if leading.is_empty() && trailing.is_empty() {
            self.header_actions.remove(&node);
        } else {
            let slots = self.header_actions.entry(node).or_default();
            // Invalid widths are ignored by the solver. Keep NaNs out of retained
            // state so an idle frame still compares equal to its cached copy.
            for (input, output) in [
                (leading, &mut slots.leading),
                (trailing, &mut slots.trailing),
            ] {
                output.clear();
                output.extend(
                    input
                        .iter()
                        .copied()
                        .filter(|slot| slot.width.is_finite() && slot.width > 0.),
                );
            }
        }
    }

    /// Clears transient scroll and popup state while preserving group registrations.
    pub fn reset_interaction(&mut self) {
        self.tab_strips.clear();
        self.close_popup();
    }

    /// Whether an overflow menu is open.
    pub fn has_open_popup(&self) -> bool {
        self.open_popup.is_some()
    }

    /// Group owning the current menu.
    pub fn open_popup_node(&self) -> Option<NodeId> {
        self.open_popup.map(|popup| popup.tabs_node)
    }

    /// Opens a fresh overflow menu at the supplied anchor.
    pub fn open_popup(&mut self, tabs_node: NodeId, anchor: LogicalRect) {
        self.popup_id = self
            .popup_id
            .checked_add(1)
            .expect("popup identity exhausted");
        self.open_popup = Some(OpenPopup {
            pressed_close: None,
            tabs_node,
            anchor,
            scroll_offset: 0.0,
            cursor: None,
        });
    }

    /// Current opening, independent of dock layout revisions.
    pub fn popup_id(&self) -> Option<u64> {
        self.open_popup.map(|_| self.popup_id)
    }

    // The logical press lives on the opening. Dismissing it drops the target
    // immediately, even if the host must still swallow a physical release.
    pub(crate) fn press_popup_close(&mut self, version: u64, key: TabKey) {
        if let Some(open) = &mut self.open_popup {
            open.pressed_close = Some((version, key));
        }
    }

    pub(crate) fn take_popup_close(&mut self, id: u64) -> Option<(u64, TabKey)> {
        if self.popup_id != id {
            return None;
        }
        self.open_popup.as_mut()?.pressed_close.take()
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
        open.scroll_offset = reveal_scroll_offset(
            row.row_index as f64 * row.bounds.height(),
            row.bounds.height(),
            menu.viewport.height(),
            open.scroll_offset,
            menu.max_scroll_offset,
        );
    }

    /// Dismisses the current menu and reports whether one was open.
    pub fn close_popup(&mut self) -> bool {
        self.open_popup.take().is_some()
    }

    /// Scrolls a group within its solved range and reports movement.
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

    /// Adjusts the next solve to reveal the requested member.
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

    /// Scrolls the open menu within its solved range.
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

    fn floating_headers(
        &self,
        layout: &SurfaceLayout,
        measurer: &TabLabelMeasurer<'_>,
    ) -> BTreeMap<FloatingId, FloatingHeader> {
        let direction = layout.direction;
        let mut headers = BTreeMap::new();
        for frame in &layout.contained {
            let Some(clip) = frame.visible_title_bounds() else {
                continue;
            };
            let (node, key) = match frame.title_target() {
                Some(dockspace::FloatingTitleTarget::Tab { tabs, key }) => (tabs, key),
                Some(dockspace::FloatingTitleTarget::Pane(item)) => {
                    let Some(pane) = frame.tree.panes.iter().find(|pane| pane.item == item) else {
                        continue;
                    };
                    (pane.node, TabKey::Item(item))
                }
                None => continue,
            };
            let (leading, trailing) = self
                .header_actions
                .get(&node)
                .map(|actions| (actions.leading.as_slice(), actions.trailing.as_slice()))
                .unwrap_or_default();
            let cfg = self.strip_config;
            let header = SolvedHeader::solve(
                frame.title_bounds,
                direction,
                cfg.action_spacing,
                32.,
                leading,
                trailing,
            );
            let (icon, dot) = measurer.slots(key);
            let spec = ContentSlotSpec::default()
                .with_padding(8., 8.)
                .with_leading(icon, cfg.leading_slot_spacing)
                .with_status(dot, cfg.status_slot_spacing);
            let slots = header.content_slots(clip, spec);
            let member = TabMemberInfo {
                key,
                item: key.item(),
                selected: true,
                visible: true,
                layout_title: frame.title.clone().or_else(|| {
                    layout
                        .tabs(node)?
                        .members
                        .iter()
                        .find(|m| m.key == key)?
                        .layout_title
                        .clone()
                }),
            };
            headers.insert(
                frame.id,
                FloatingHeader {
                    node,
                    member,
                    header,
                    slots,
                },
            );
        }
        headers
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
            let strip_config = self.strip_config.normalized();
            let state = self.tab_strips.entry(solved_tabs.node).or_default();
            let (leading, trailing) = self
                .header_actions
                .get(&solved_tabs.node)
                .map(|slots| (slots.leading.as_slice(), slots.trailing.as_slice()))
                .unwrap_or_default();
            let mut solve_strip = |scroll| {
                TabStripRequest::new(header, &solved_tabs.members)
                    .direction(direction)
                    .scroll_offset(scroll)
                    .config(strip_config)
                    .leading_actions(leading)
                    .trailing_actions(trailing)
                    .solve(|member| {
                        let (leading, status) = measurer.slots(member.key);
                        TabMeasurement::new(measurer.tab_width(member))
                            .with_leading(leading)
                            .with_status(status)
                            .with_closable(tab_is_closable(dock, member))
                    })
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
            for item in &mut strip.tabs {
                let (icon, dot) = measurer.slots(item.key);
                fit_decorations(item, strip_config, direction, icon, dot);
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

        let headers = self.floating_headers(&layout, measurer);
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
                // PopupMenuRequest delegates placement and viewport clipping to solve_popup_placement.
                let config = PopupMenuConfig {
                    max_height: (bounds.height() * 0.65).max(120.0),
                    ..Default::default()
                };
                let strip = self.strip_config.normalized();
                let mut menu = PopupMenuRequest::new(anchor, bounds, &solved_tabs.members)
                    .config(config)
                    .direction(direction)
                    .scroll_offset(open.scroll_offset)
                    .solve_with(|member| {
                        let (leading_extent, status_extent) = measurer.slots(member.key);
                        let closable = tab_is_closable(dock, member);
                        PopupRowMeasurement {
                            leading_extent,
                            status_extent,
                            trailing_extent: if closable || strip.reserve_close_slot {
                                strip.close_button_extent
                            } else {
                                0.
                            },
                            closable,
                        }
                    });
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

        let panes = layout
            .all_panes()
            .map(|pane| PanePlacement::from_solved(surface, pane))
            .filter(|pane| pane.visible_bounds().is_some())
            .collect();
        let background_contained = layout
            .contained
            .iter()
            .filter(|frame| !frame.is_frontmost)
            .flat_map(|frame| frame.tree.panes.iter().map(|pane| (pane.item, frame.id)))
            .collect();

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
            revision: dock.revision(),
            active_drag_source: dock.active_drag_source(),
            layout,
            strips,
            headers,
            popup_id: self.popup_id(),
            popup,
            panes,
            tabs,
            background_contained,
        }))
    }
}

// The upstream solver shrinks the leading slot first, then spends the remaining
// space on status. Keep the dirty cue at full size before admitting an icon.
fn fit_decorations(
    tab: &mut dockspace_chrome::SolvedTabItem,
    cfg: TabStripConfig,
    direction: LayoutDirection,
    icon: f64,
    dot: f64,
) {
    let fits = |slot: Option<dockspace_chrome::SolvedSlot>, size: f64| {
        size == 0. || slot.is_some_and(|s| s.layout_bounds.width() + 1e-6 >= size)
    };
    if icon > 0. && (!fits(tab.slots.leading, icon) || !fits(tab.slots.status, dot)) {
        let pad = (cfg.tab_horizontal_padding * 0.5).max(2.);
        let mut spec = ContentSlotSpec::default()
            .with_padding(pad, pad)
            .with_status(dot, cfg.status_slot_spacing);
        if tab.closable || cfg.reserve_close_slot {
            spec = spec.with_trailing(
                cfg.close_button_extent,
                dockspace_chrome::effective_close_inset(cfg.tab_horizontal_padding),
            );
        }
        tab.slots = solve_content_slots(tab.full_bounds, tab.visible_bounds, direction, spec);
    }
    if !fits(tab.slots.status, dot) {
        tab.slots.status = None;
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
    revision: WorkspaceRevision,
    active_drag_source: Option<DragSource>,
    layout: SurfaceLayout,
    strips: BTreeMap<NodeId, SolvedTabStrip>,
    headers: BTreeMap<FloatingId, FloatingHeader>,
    popup_id: Option<u64>,
    popup: Option<SolvedOpenPopup>,
    panes: Vec<PanePlacement>,
    tabs: Vec<PresentedTab>,
    background_contained: BTreeMap<ItemId, FloatingId>,
}

/// Standalone title content and priority-budgeted controls retained with the solved frame.
#[derive(Debug, PartialEq)]
pub struct FloatingHeader {
    node: NodeId,
    member: TabMemberInfo,
    header: SolvedHeader,
    slots: SolvedContentSlots,
}

impl FloatingHeader {
    /// Group or bare pane owning these controls.
    pub fn node(&self) -> NodeId {
        self.node
    }
    /// Member represented by the title.
    pub fn member(&self) -> &TabMemberInfo {
        &self.member
    }
    /// Retained controls and drag area.
    pub fn header(&self) -> &SolvedHeader {
        &self.header
    }
    /// Clipped title slots.
    pub fn slots(&self) -> &SolvedContentSlots {
        &self.slots
    }
}

impl SolvedSurface {
    /// Standalone pane or single-tab title replacing a separate strip.
    pub fn floating_header(&self, id: FloatingId) -> Option<&FloatingHeader> {
        self.0.headers.get(&id)
    }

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

    /// Identity of the solved surface.
    pub fn surface(&self) -> SurfaceId {
        self.0.surface
    }

    /// Engine version captured when solving this frame.
    pub fn version(&self) -> u64 {
        self.0.revision.version
    }

    /// Workspace counters captured together at solve time.
    pub fn revision(&self) -> WorkspaceRevision {
        self.0.revision
    }

    /// Geometry remains valid across a pure floating raise.
    pub fn geometry_version(&self) -> u64 {
        self.0.revision.geometry
    }

    /// Checks rectangle freshness. Paint and stacking order still require [Self::matches].
    pub fn matches_geometry(&self, dock: &Dockspace) -> bool {
        dock.geometry_version() == self.geometry_version() && self.config_matches(dock)
    }

    /// Whether a solved header hit still has the same visible owner at this point.
    pub fn header_hit_is_current(&self, dock: &Dockspace, point: LogicalPoint) -> bool {
        if !self.matches_geometry(dock) {
            return false;
        }
        if self.revision().z_order == dock.z_order_version() {
            return true;
        }
        // A pure raise preserves clips and resize handles. Only their order can
        // change, and a non-floating header was already below every float.
        let layout = self.layout();
        let Some(SurfaceHitOwner::Floating(owner)) = layout.topmost_hit_owner(point) else {
            return true;
        };
        let occluders: HashSet<_> = layout
            .contained
            .iter()
            .filter(|frame| {
                frame.id != owner
                    && (frame.clip_bounds.contains(point) || frame.resize_edge_at(point).is_some())
            })
            .map(|frame| frame.id)
            .collect();
        occluders.is_empty()
            || dock
                .contained_floatings(self.surface())
                .into_iter()
                .rev()
                .find(|id| *id == owner || occluders.contains(id))
                == Some(owner)
    }

    /// Source of the drag in this frame, if any.
    pub fn active_drag_source(&self) -> Option<DragSource> {
        self.0.active_drag_source
    }

    /// Checks the engine version and geometry configuration against this frame.
    pub fn matches(&self, dock: &Dockspace) -> bool {
        dock.version() == self.0.revision.version && self.config_matches(dock)
    }

    pub(crate) fn config_matches(&self, dock: &Dockspace) -> bool {
        dock.config() == &self.0.config
    }

    /// Visible anchor shared by pointer tooltips and semantic header actions.
    pub fn header_action_bounds(
        &self,
        group: NodeId,
        action: dockspace_chrome::HeaderActionId,
    ) -> Option<LogicalRect> {
        self.strip(group)
            .and_then(|strip| strip.action_bounds(action))
            .or_else(|| {
                self.layout().contained.iter().find_map(|frame| {
                    let title = self.floating_header(frame.id)?;
                    if title.node() != group {
                        return None;
                    }
                    title
                        .header()
                        .visible_action_bounds(action, frame.clip_bounds)
                })
            })
    }

    /// Engine geometry used for both drawing and hit testing.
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

    /// Solved headers keyed by group identity.
    pub fn strips(&self) -> &BTreeMap<NodeId, SolvedTabStrip> {
        &self.0.strips
    }

    /// Header geometry for a visible group.
    pub fn strip(&self, tabs_node: NodeId) -> Option<&SolvedTabStrip> {
        self.0.strips.get(&tabs_node)
    }

    /// Shared paint, hit and accessibility geometry for a collapsed edge.
    pub fn edge_strip(&self, side: DockSide) -> Option<SolvedEdgeStrip> {
        let edge = self
            .layout()
            .edge_docks
            .iter()
            .find(|edge| edge.side == side && !edge.open)?;
        let bounds = edge.collapsed_strip_bounds?;
        if bounds.width() <= 0. || bounds.height() <= 0. {
            return None;
        }
        Some(SolvedEdgeStrip::solve(
            bounds,
            edge.physical_side,
            self.layout().direction,
            edge.allow_mode_change,
            24.,
            2.,
        ))
    }

    /// Identity of the opening that supplied these hit rectangles.
    pub fn popup_id(&self) -> Option<u64> {
        self.0.popup_id
    }

    /// Solved overflow menu, if open.
    pub fn popup(&self) -> Option<&SolvedOpenPopup> {
        self.0.popup.as_ref()
    }

    /// Visible pane placements in back-to-front order.
    pub fn panes(&self) -> &[PanePlacement] {
        &self.0.panes
    }

    /// Visible tab entries in paint order.
    pub fn tabs(&self) -> &[PresentedTab] {
        &self.0.tabs
    }

    /// Finds the frontmost visible placement of a pane.
    pub fn placement(&self, item: ItemId) -> Option<PanePlacement> {
        self.0.panes.iter().rfind(|pane| pane.item == item).copied()
    }

    /// Returns the visible tab under the pointer, including its close button.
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

    /// Returns the background frame to raise when activating this pane.
    pub fn background_floating_for(&self, item: ItemId) -> Option<FloatingId> {
        self.0.background_contained.get(&item).copied()
    }

    /// Hit-tests `point` in exact front-to-back Z-order matching [`crate::paint_surface`].
    pub fn hit_test(&self, point: LogicalPoint) -> Option<SurfaceHit> {
        if let Some(popup) = &self.0.popup {
            if popup.menu.bounds.contains(point) {
                let tabs_node = popup.tabs_node;
                return Some(match popup.menu.hit_test(point) {
                    Some(PopupMenuHit::RowBody(key)) => SurfaceHit::PopupRow { tabs_node, key },
                    Some(PopupMenuHit::RowClose(key)) => SurfaceHit::PopupClose { tabs_node, key },
                    None => SurfaceHit::PopupBody { tabs_node },
                });
            }
            if self.0.layout.bounds.contains(point) {
                return Some(SurfaceHit::PopupBackdrop);
            }
            return None;
        }

        let layout = self.layout();
        // Handles straddle their layer bounds. Stop at the first opaque owner so
        // an underlying handle cannot steal a hit from a higher window or island.
        let owner = layout.topmost_hit_owner(point);
        for frame in layout.contained.iter().rev() {
            let id = frame.id;
            if let Some(slot) = frame.resize_edge_at(point) {
                return Some(SurfaceHit::FloatingResize {
                    floating: id,
                    edge: slot,
                });
            }
            if owner == Some(SurfaceHitOwner::Floating(id)) {
                if frame
                    .visible_title_bounds()
                    .is_some_and(|bounds| bounds.contains(point))
                {
                    if let Some(title) = self.floating_header(id)
                        && let Some(action) = title.header.hit_test(point)
                    {
                        return Some(SurfaceHit::TabStrip {
                            tabs_node: title.node,
                            hit: TabStripHit::Action(action),
                            background_floating: (!frame.is_frontmost).then_some(id),
                        });
                    }
                    return Some(SurfaceHit::FloatingTitle { floating: id });
                }
                let background_floating = (!frame.is_frontmost).then_some(id);
                return self
                    .hit_test_tree(&frame.tree, point, background_floating)
                    .or(Some(SurfaceHit::FloatingBody {
                        floating: id,
                        background_floating,
                    }));
            }
        }
        for island in [true, false] {
            for dock in layout
                .edge_docks
                .iter()
                .rev()
                .filter(|dock| dock.is_island() == island)
            {
                if dock.resize_handle.is_some_and(|r| r.contains(point)) {
                    return Some(SurfaceHit::EdgeDockResize { side: dock.side });
                }
                if owner == Some(dock.owner()) {
                    if !dock.open {
                        let hit = self.edge_strip(dock.side)?.hit_test(point)?;
                        return Some(match hit {
                            EdgeStripHit::ModeToggle => {
                                SurfaceHit::EdgeDockMode { side: dock.side }
                            }
                            EdgeStripHit::Expand => SurfaceHit::EdgeDockStrip {
                                side: dock.side,
                                auto_collapsed: dock.auto_collapsed,
                            },
                        });
                    }
                    return self.hit_test_tree(dock.tree.as_ref()?, point, None);
                }
            }
        }
        if owner == Some(SurfaceHitOwner::Main) {
            return self.hit_test_tree(layout.main.as_ref()?, point, None);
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
            SurfaceHit::EdgeDockMode { .. } => Some(CursorIcon::Pointer),
            SurfaceHit::FloatingTitle { .. } => Some(CursorIcon::Grab),
            _ => None,
        }
    }

    /// Resolves a [`TabDropSlot`] when `point` hovers any visible tab bar header, respecting Z-order.
    pub fn tab_drop_slot_at(&self, point: LogicalPoint) -> Option<TabDropSlot> {
        self.tab_drop_target(point).0
    }

    // A blocked strip must also suppress the engine's fallback node and tear-off targets.
    pub(crate) fn tab_drop_target(&self, point: LogicalPoint) -> (Option<TabDropSlot>, bool) {
        if self.popup().is_some() {
            return (None, true);
        }
        let tabs_node = match self.hit_test(point) {
            Some(SurfaceHit::TabStrip { tabs_node, .. }) => tabs_node,
            Some(SurfaceHit::EdgeDockMode { .. } | SurfaceHit::EdgeDockStrip { .. }) => {
                return (None, true);
            }
            _ => return (None, false),
        };
        let Some(strip) = self.strip(tabs_node) else {
            return (None, true);
        };
        match strip.drop_hit_at(point) {
            TabStripDropHit::Gap { index, hovered } => (
                Some(TabDropSlot {
                    surface: self.surface(),
                    tabs_node,
                    index,
                    hovered_tab: hovered,
                }),
                false,
            ),
            TabStripDropHit::Blocked => (None, true),
            TabStripDropHit::Outside => (None, false),
        }
    }
}
