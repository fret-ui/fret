//! Stable title nodes shared by tab measurement and glyph extraction, plus default pane metrics.

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use dockspace::{ItemId, LayoutMetrics, LogicalSize, PaneSizing, TabKey, TabMemberInfo};
use fret_core::{
    NodeId, NodeKind, TreeId, UiTree,
    layout::AvailableSpace,
    text::{ResolvedTextStyle, TextLayoutCache},
};
use fret_render::PositionedGlyph;

/// Static [`LayoutMetrics`] applying a uniform [`PaneSizing`] across all panes.
#[derive(Debug, Clone, Copy, Default)]
pub struct StaticMetrics {
    /// Sizing shared by all panes.
    pub pane_sizing: PaneSizing,
}

impl StaticMetrics {
    /// Uses a common minimum content size.
    pub const fn with_min_pane_size(size: LogicalSize) -> Self {
        Self {
            pane_sizing: PaneSizing::from_minimum(size),
        }
    }
}

impl LayoutMetrics for StaticMetrics {
    fn pane_sizing(&self, _item: ItemId) -> PaneSizing {
        self.pane_sizing
    }
}

/// Item constraints for one solved frame. Unlisted items use the fallback.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaneMetrics {
    fallback: PaneSizing,
    overrides: Arc<Overrides>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Overrides {
    panes: HashMap<ItemId, PaneSizing>,
    chrome: HashMap<dockspace::ContainerChromeQuery, dockspace::ChromeInsets>,
    titles: HashMap<dockspace::FloatingId, f64>,
}

impl PaneMetrics {
    /// Creates an empty set of overrides with the supplied default.
    pub fn new(fallback: PaneSizing) -> Self {
        Self {
            fallback,
            ..Self::default()
        }
    }

    /// Only mutations detach a shared, already presented snapshot.
    pub fn set(&mut self, item: ItemId, sizing: PaneSizing) {
        if self.pane_sizing(item) == sizing {
            return;
        }
        let panes = &mut Arc::make_mut(&mut self.overrides).panes;
        if sizing == self.fallback {
            panes.remove(&item);
        } else {
            panes.insert(item, sizing);
        }
    }
}
impl LayoutMetrics for PaneMetrics {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.overrides
            .panes
            .get(&item)
            .copied()
            .unwrap_or(self.fallback)
    }
    fn chrome_insets(
        &self,
        q: dockspace::ContainerChromeQuery,
        c: &dockspace::LayoutConfig,
    ) -> dockspace::ChromeInsets {
        self.overrides
            .chrome
            .get(&q)
            .copied()
            .unwrap_or_else(|| StaticMetrics::default().chrome_insets(q, c))
    }
    fn floating_title_height(
        &self,
        q: dockspace::FloatingChromeQuery<'_>,
        c: &dockspace::LayoutConfig,
    ) -> f64 {
        self.overrides
            .titles
            .get(&q.floating)
            .copied()
            .unwrap_or(c.floating_title_height)
    }
}

// Observe the actual chrome queries made by the solver, including floating roots.
pub(crate) struct FrameMetrics<'a> {
    pub panes: RefCell<&'a mut PaneMetrics>,
    pub chrome: &'a dyn LayoutMetrics,
}
impl LayoutMetrics for FrameMetrics<'_> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.panes.borrow().pane_sizing(item)
    }
    fn chrome_insets(
        &self,
        q: dockspace::ContainerChromeQuery,
        c: &dockspace::LayoutConfig,
    ) -> dockspace::ChromeInsets {
        let value = self.chrome.chrome_insets(q, c);
        let mut panes = self.panes.borrow_mut();
        if panes.chrome_insets(q, c) != value {
            let map = &mut Arc::make_mut(&mut panes.overrides).chrome;
            if value == StaticMetrics::default().chrome_insets(q, c) {
                map.remove(&q);
            } else {
                map.insert(q, value);
            }
        }
        value
    }
    fn floating_title_height(
        &self,
        q: dockspace::FloatingChromeQuery<'_>,
        c: &dockspace::LayoutConfig,
    ) -> f64 {
        let value = self.chrome.floating_title_height(q, c);
        let mut panes = self.panes.borrow_mut();
        if panes.floating_title_height(q, c) != value {
            let map = &mut Arc::make_mut(&mut panes.overrides).titles;
            if value == c.floating_title_height {
                map.remove(&q.floating);
            } else {
                map.insert(q.floating, value);
            }
        }
        value
    }
}

/// Retain one registry for a dockspace layout across frames, including hidden tabs.
/// A private tree keeps title cache keys separate from application nodes.
#[derive(Debug, Default)]
pub struct TabTextNodes {
    tree: UiTree,
    tooltip: Option<NodeId>,
    nodes: HashMap<TabKey, NodeId>,
    titles: HashMap<ItemId, String>,
    adornments: HashMap<ItemId, f64>,
    slots: HashMap<ItemId, (f64, f64)>,
}

impl TabTextNodes {
    /// Creates a title registry for one workspace.
    pub fn new() -> Self {
        Self::default()
    }

    /// Compare without allocating a new title on a warm frame.
    pub fn has_title(&self, item: ItemId, title: &str) -> bool {
        self.titles.get(&item).is_some_and(|old| old == title)
    }

    /// Registers or updates the text of an application tab. Missing item titles are empty.
    pub fn set_title(&mut self, item: ItemId, title: impl AsRef<str>) {
        let entry = self.titles.entry(item).or_default();
        let title = title.as_ref();
        if title != entry {
            title.clone_into(entry);
        }
    }

    /// Updates the extra logical width of this member's icon and status cue.
    /// Returns whether tab geometry needs to be solved again.
    pub fn set_decoration_width(&mut self, item: ItemId, width: f64) -> bool {
        if width.is_finite() && width > 0. {
            self.adornments.insert(item, width) != Some(width)
        } else {
            self.adornments.remove(&item).is_some()
        }
    }

    /// Registers independent leading icon and status extents, excluding solver spacing.
    /// Returns whether the cached geometry needs to be refreshed.
    pub fn set_tab_slots(&mut self, item: ItemId, leading: f64, status: f64) -> bool {
        let extent = |v: f64| if v.is_finite() { v.max(0.) } else { 0. };
        let sizes = (extent(leading), extent(status));
        if sizes == (0., 0.) {
            self.slots.remove(&item).is_some()
        } else {
            self.slots.insert(item, sizes) != Some(sizes)
        }
    }

    /// Resolves the display title for a `dockspace` [`TabMemberInfo`].
    pub fn title<'a>(&'a self, member: &'a TabMemberInfo) -> &'a str {
        match member.key {
            TabKey::Item(item) => self.titles.get(&item).map_or("", String::as_str),
            TabKey::Layout(_) => member.layout_title.as_deref().unwrap_or("Layout"),
        }
    }

    /// Retires a permanently removed tab and releases its retained shaping entry.
    pub fn remove(&mut self, text: &mut TextLayoutCache, key: TabKey) {
        if let TabKey::Item(item) = key {
            self.titles.remove(&item);
            self.slots.remove(&item);
            self.adornments.remove(&item);
        }
        if let Some(node) = self.nodes.remove(&key) {
            text.remove((self.tree.id(), node));
            let _ = self.tree.remove_subtree(node);
        }
    }

    /// Retained shaping key for the single header tooltip, independent of tab labels.
    pub fn tooltip_node(&mut self) -> (TreeId, NodeId) {
        let id = self.tooltip.get_or_insert_with(|| {
            let node = self.tree.spawn(NodeKind::Box, Default::default());
            self.tree.clear_dirty();
            node
        });
        (self.tree.id(), *id)
    }

    /// Releases all tab nodes when replacing the entire layout or text registry.
    pub fn clear(&mut self, text: &mut TextLayoutCache) {
        let tree = self.tree.id();
        if let Some(node) = self.tooltip {
            text.remove((tree, node));
        }
        for node in self.nodes.values() {
            text.remove((tree, *node));
        }
        *self = Self::default();
    }

    fn resolve_key<'a>(
        &'a mut self,
        key: TabKey,
        fallback_title: &'a str,
    ) -> ((TreeId, NodeId), &'a str) {
        let node = *self.nodes.entry(key).or_insert_with(|| {
            let node = self.tree.spawn(NodeKind::Box, Default::default());
            self.tree.clear_dirty();
            node
        });
        let title = match key {
            TabKey::Item(item) => self
                .titles
                .get(&item)
                .map_or(fallback_title, String::as_str),
            TabKey::Layout(_) => fallback_title,
        };
        ((self.tree.id(), node), title)
    }
}

/// Measures tab labels in logical pixels and reuses the exact same retained shaping entries
/// when extracting positioned glyphs during paint.
#[derive(Debug)]
pub struct TabLabelMeasurer<'a> {
    text: &'a mut TextLayoutCache,
    nodes: &'a mut TabTextNodes,
    style: ResolvedTextStyle<'a>,
    scale: f32,
}

impl<'a> TabLabelMeasurer<'a> {
    /// Borrows a title registry and its shaping cache for this solve.
    pub fn new(
        text: &'a mut TextLayoutCache,
        nodes: &'a mut TabTextNodes,
        style: ResolvedTextStyle<'a>,
        scale: f32,
    ) -> Self {
        Self {
            text,
            nodes,
            style,
            scale,
        }
    }

    pub(crate) fn slots(&self, key: TabKey) -> (f64, f64) {
        key.item()
            .and_then(|item| self.nodes.slots.get(&item))
            .copied()
            .unwrap_or_default()
    }

    /// Returns the max-content title width for `member`, without tab padding or controls.
    pub fn tab_width(&mut self, member: &TabMemberInfo) -> f64 {
        let fallback = member.layout_title.as_deref().unwrap_or("");
        self.key_width(member.key, fallback)
            + member
                .item
                .and_then(|item| self.nodes.adornments.get(&item))
                .copied()
                .unwrap_or_default()
    }

    /// Returns the max-content title width for an arbitrary `TabKey` and fallback title.
    pub fn key_width(&mut self, key: TabKey, fallback_title: &str) -> f64 {
        let (node, title) = self.nodes.resolve_key(key, fallback_title);
        let (width, _) = self.text.measure_intrinsic(
            node,
            title,
            self.style,
            AvailableSpace::MaxContent,
            self.scale,
        );
        f64::from(width)
    }

    /// Reuses the title's shaping entry for paint.
    pub fn glyphs(&mut self, member: &TabMemberInfo) -> &[PositionedGlyph] {
        self.glyphs_with_width(member, None)
    }

    /// Shapes the same title for a constrained allocation, for example to render an ellipsis.
    pub fn glyphs_with_width(
        &mut self,
        member: &TabMemberInfo,
        max_width: Option<f32>,
    ) -> &[PositionedGlyph] {
        let fallback = member.layout_title.as_deref().unwrap_or("");
        self.key_glyphs_with_width(member.key, fallback, max_width)
    }

    /// Shapes glyphs by `TabKey` and fallback title.
    pub fn key_glyphs_with_width(
        &mut self,
        key: TabKey,
        fallback_title: &str,
        max_width: Option<f32>,
    ) -> &[PositionedGlyph] {
        let (node, title) = self.nodes.resolve_key(key, fallback_title);
        self.text
            .shape_glyph_runs(node, title, self.style, max_width, self.scale)
    }
}
