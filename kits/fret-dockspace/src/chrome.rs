//! Hostless tab/header decoration, unified tab metadata, and transient chrome state.

use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use dockspace::{ItemId, LogicalRect, NodeId, SplitterId, TabKey};
use dockspace_chrome::{HeaderActionId, TabStripConfig, TabStripConfigPatch, TabStripHit};
use fret_base::RowKey;
use fret_core::layout::Length;
use fret_core::text::{FontWeight, TextStyle};

use crate::measure::TabTextNodes;
use crate::tab_bar::DockTabBarTab;
use crate::theme::{DockChromeTheme, DockMetrics};

/// Unified tab presentation metadata shared by direct-canvas painters and declarative `.fret` tab bars.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabMeta {
    title: String,
    icon: Option<fret_render::Icon>,
    icon_name: Option<String>,
    dirty: bool,
    pinned: bool,
    badge: Option<String>,
    tooltip: Option<String>,
    closable: bool,
    disabled: bool,
    close_label: Option<String>,
}

impl TabMeta {
    /// Creates metadata for a closable, enabled tab with the given title.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            closable: true,
            ..Self::default()
        }
    }

    /// Sets the vector icon used by direct-canvas dock painters.
    #[must_use]
    pub fn with_icon(mut self, icon: Option<fret_render::Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// Sets the named icon key used by declarative `@fret_ui/studio::DockTabBar`.
    #[must_use]
    pub fn with_icon_name(mut self, name: Option<impl Into<String>>) -> Self {
        self.icon_name = name.map(Into::into);
        self
    }

    /// Sets the unsaved-change indicator flag.
    #[must_use]
    pub fn with_dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// Sets whether the tab is pinned (informational for declarative mirrors; layout pinning is owned by `Dockspace`).
    #[must_use]
    pub fn with_pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    /// Sets an optional compact status badge label (e.g. `"3"`, `"ERR"`).
    #[must_use]
    pub fn with_badge(mut self, badge: Option<impl Into<String>>) -> Self {
        self.badge = badge.map(Into::into).filter(|s| !s.is_empty());
        self
    }

    /// Sets an optional tooltip shown when hovering the tab.
    #[must_use]
    pub fn with_tooltip(mut self, tooltip: Option<impl Into<String>>) -> Self {
        self.tooltip = tooltip.map(Into::into).filter(|s| !s.is_empty());
        self
    }

    /// Sets whether interactive close is allowed by the host (further constrained by `DockPolicy`).
    #[must_use]
    pub fn with_closable(mut self, closable: bool) -> Self {
        self.closable = closable;
        self
    }

    /// Sets whether the tab is disabled in declarative projections.
    #[must_use]
    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Sets an explicit accessible close-button label.
    #[must_use]
    pub fn with_close_label(mut self, label: Option<impl Into<String>>) -> Self {
        self.close_label = label.map(Into::into);
        self
    }

    /// Returns the display title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns the optional direct-canvas icon.
    #[must_use]
    pub fn icon(&self) -> Option<&fret_render::Icon> {
        self.icon.as_ref()
    }

    /// Returns the optional named icon key.
    #[must_use]
    pub fn icon_name(&self) -> Option<&str> {
        self.icon_name.as_deref()
    }

    /// Returns whether the tab has unsaved changes.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns whether the tab is marked pinned in host metadata.
    #[must_use]
    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// Returns the optional badge text.
    #[must_use]
    pub fn badge(&self) -> Option<&str> {
        self.badge.as_deref()
    }

    /// Returns the optional hover tooltip.
    #[must_use]
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }

    /// Returns whether host metadata allows closing the tab.
    #[must_use]
    pub fn is_closable(&self) -> bool {
        self.closable
    }

    /// Returns whether the tab is disabled.
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Returns the optional accessible close label.
    #[must_use]
    pub fn close_label(&self) -> Option<&str> {
        self.close_label.as_deref()
    }

    /// Converts this metadata into a direct-canvas [`DockTabDecoration`].
    #[must_use]
    pub fn to_decoration(&self) -> DockTabDecoration {
        DockTabDecoration::default()
            .with_icon(self.icon.clone())
            .with_dirty(self.dirty)
            .with_badge(self.badge.clone())
            .with_tooltip(self.tooltip.clone())
    }

    /// Converts this metadata into a declarative [`DockTabBarTab`] bound to `id`.
    #[must_use]
    pub fn to_tab_bar_tab(&self, id: RowKey) -> DockTabBarTab {
        let mut tab = DockTabBarTab::new(id, self.title.as_str())
            .with_dirty(self.dirty)
            .with_closable(self.closable)
            .with_disabled(self.disabled)
            .with_close_label(self.close_label.clone());
        if let Some(icon_name) = &self.icon_name {
            tab = tab.with_icon(icon_name.as_str());
        }
        if let Some(badge) = &self.badge {
            tab = tab.with_badge(badge.as_str());
        }
        tab
    }
}

/// Presentation metadata independent of a pane's title and close affordance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockTabDecoration {
    icon: Option<fret_render::Icon>,
    dirty: bool,
    badge: Option<String>,
    tooltip: Option<String>,
}

impl DockTabDecoration {
    /// Sets or removes the leading monochrome icon.
    #[must_use]
    pub fn with_icon(mut self, icon: Option<fret_render::Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// Shows or hides the unsaved-change dot.
    #[must_use]
    pub fn with_dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// Sets or clears a compact status badge drawn next to the tab title.
    #[must_use]
    pub fn with_badge(mut self, badge: Option<String>) -> Self {
        self.badge = badge.filter(|s| !s.is_empty());
        self
    }

    /// Sets or clears a hover tooltip for the tab.
    #[must_use]
    pub fn with_tooltip(mut self, tooltip: Option<String>) -> Self {
        self.tooltip = tooltip.filter(|s| !s.is_empty());
        self
    }

    /// Returns the leading icon, if configured.
    #[must_use]
    pub fn icon(&self) -> Option<&fret_render::Icon> {
        self.icon.as_ref()
    }

    /// Whether the pane has unsaved changes.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the optional compact badge text.
    #[must_use]
    pub fn badge(&self) -> Option<&str> {
        self.badge.as_deref()
    }

    /// Returns the optional tab tooltip.
    #[must_use]
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }
}

/// Icon and accessible name shared by header slots with the same action ID.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockHeaderActionVisual {
    icon: Option<fret_render::Icon>,
    label: String,
    tooltip: Option<String>,
}

impl DockHeaderActionVisual {
    /// Sets a monochrome icon or restores the built-in glyph.
    #[must_use]
    pub fn with_icon(mut self, icon: Option<fret_render::Icon>) -> Self {
        self.icon = icon;
        self
    }

    /// Sets the accessible button name. Empty labels use the built-in name.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Provides a description for the header button.
    #[must_use]
    pub fn with_tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Returns the optional header button description.
    #[must_use]
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }

    /// Returns the custom icon, if configured.
    #[must_use]
    pub fn icon(&self) -> Option<&fret_render::Icon> {
        self.icon.as_ref()
    }

    /// Returns the custom accessible name.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// Builds a scaled [`TabStripConfig`] matching Fret's default slot geometry.
#[must_use]
pub fn strip_config(factor: f64) -> TabStripConfig {
    let base = TabStripConfig::default();
    base.with_patch(&TabStripConfigPatch {
        min_tab_width: Some(base.min_tab_width * factor),
        max_tab_width: Some(base.max_tab_width * factor),
        close_button_extent: Some(base.close_button_extent * factor),
        overflow_button_extent: Some(base.overflow_button_extent * factor),
        leading_slot_spacing: Some(5.0 * factor),
        status_slot_spacing: Some(6.0 * factor),
        ..Default::default()
    })
}

/// Global and per-group visual overrides for header action buttons.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderVisuals {
    /// Default visual overrides keyed by action ID.
    pub global: HashMap<HeaderActionId, DockHeaderActionVisual>,
    /// Group-scoped visual overrides keyed by `(tabs_node, action_id)`.
    pub groups: HashMap<(NodeId, HeaderActionId), DockHeaderActionVisual>,
}

impl HeaderVisuals {
    /// Resolves the visual override for `(node, action)`, falling back to the global override.
    #[must_use]
    pub fn get(&self, node: NodeId, action: HeaderActionId) -> Option<&DockHeaderActionVisual> {
        self.groups
            .get(&(node, action))
            .or_else(|| self.global.get(&action))
    }
}

/// Snapshot-shareable tab and header action visual overrides.
#[derive(Clone, Debug, Default)]
pub struct DockVisuals {
    /// Per-item tab decorations.
    pub tabs: HashMap<ItemId, DockTabDecoration>,
    /// Shared header action visual table.
    pub actions: Arc<HeaderVisuals>,
    /// Items whose tab decoration changed since the last chrome slot sync.
    pub changed_tabs: HashSet<ItemId>,
}

impl DockVisuals {
    /// Resolves the visual override for a header action.
    #[must_use]
    pub fn action(&self, node: NodeId, action: HeaderActionId) -> Option<&DockHeaderActionVisual> {
        self.actions.get(node, action)
    }

    /// Updates or removes a tab's decoration and records it in `changed_tabs`.
    pub fn set_tab(&mut self, item: ItemId, decoration: DockTabDecoration) {
        self.changed_tabs.insert(item);
        if decoration == DockTabDecoration::default() {
            self.tabs.remove(&item);
        } else {
            self.tabs.insert(item, decoration);
        }
    }

    /// Applies unified [`TabMeta`] to both `self` and a [`TabTextNodes`] title cache.
    pub fn apply_tab_meta(
        &mut self,
        nodes: &mut TabTextNodes,
        item: ItemId,
        meta: &TabMeta,
        icon_size: f64,
        dirty_size: f64,
    ) {
        nodes.set_title(item, meta.title());
        let leading = if meta.icon().is_some() || meta.is_pinned() {
            icon_size
        } else {
            0.0
        };
        let status = if meta.is_dirty() { dirty_size } else { 0.0 };
        nodes.set_tab_slots(item, leading, status);
        self.set_tab(item, meta.to_decoration());
    }
}

/// Pointer/focus target inside a tab strip header.
pub type ChromeHit = (NodeId, TabStripHit);

/// Title node cache, visual overrides, and transient hover/press/focus state for direct dock chrome.
#[derive(Debug)]
pub struct DockTitles {
    /// Stable text-shaping nodes for tab labels and tooltips.
    pub nodes: TabTextNodes,
    /// Shared tab and header action visual overrides.
    pub visuals: Arc<DockVisuals>,
    /// Last painted card bounds per active item (used by pane clipping).
    pub card_bounds: HashMap<ItemId, LogicalRect>,
    /// Header typography and direction metrics.
    pub metrics: DockMetrics,
    /// Active overflow popup generation ID.
    pub popup_id: Option<u64>,
    /// Hovered close button in an open overflow popup.
    pub popup_hover: Option<(u64, TabKey)>,
    /// Pressed close button in an open overflow popup.
    pub popup_pressed: Option<(u64, TabKey)>,
    /// Hovered tab strip control.
    pub hover: Option<ChromeHit>,
    /// Pressed tab strip control.
    pub pressed: Option<ChromeHit>,
    /// Keyboard-focused tab strip control.
    pub focus: Option<ChromeHit>,
    /// Keyboard-focused splitter.
    pub splitter_focus: Option<SplitterId>,
    /// Pointer-hovered splitter.
    pub splitter_hover: Option<SplitterId>,
    /// Actively dragged splitter.
    pub splitter_dragging: Option<SplitterId>,
    /// Currently active pane item (highlights active group border).
    pub active_item: Option<ItemId>,
    /// Monotonic deadline when the hovered tooltip should appear.
    pub tooltip_deadline: Option<Duration>,
    /// Whether the hovered tooltip is currently visible.
    pub tooltip_visible: bool,
    /// Resolved tab label text style.
    pub tab_style: TextStyle,
    /// Tabs node whose overflow popup is currently open.
    pub popup: Option<NodeId>,
    /// Highlighted row in the open overflow popup.
    pub highlight: Option<TabKey>,
}

impl Default for DockTitles {
    fn default() -> Self {
        // Composition may temporarily take the title cache every frame.
        static EMPTY: LazyLock<Arc<DockVisuals>> = LazyLock::new(Arc::default);
        Self {
            nodes: TabTextNodes::default(),
            visuals: Arc::clone(&EMPTY),
            card_bounds: HashMap::new(),
            metrics: DockMetrics::default(),
            popup_id: None,
            popup_hover: None,
            popup_pressed: None,
            hover: None,
            pressed: None,
            focus: None,
            splitter_focus: None,
            splitter_hover: None,
            splitter_dragging: None,
            active_item: None,
            tooltip_deadline: None,
            tooltip_visible: false,
            tab_style: TextStyle::default().with(|s| s.font_size = Length::Px(13.0)),
            popup: None,
            highlight: None,
        }
    }
}

impl DockTitles {
    /// Syncs `tab_style` with `palette`'s font overrides and `self.metrics`. Returns `true` if changed.
    pub fn update_typography(&mut self, palette: DockChromeTheme) -> bool {
        let family = palette
            .tab_font_family
            .filter(|f| !f.is_empty())
            .unwrap_or("sans-serif");
        let size = palette
            .tab_font_size
            .filter(|size| size.is_finite())
            .unwrap_or(13.0)
            .clamp(6.0, 96.0);
        let weight = FontWeight::new(f32::from(
            palette.tab_font_weight.unwrap_or(400).clamp(1, 1000),
        ));
        let style = &mut self.tab_style;
        let size = Length::Px(size * self.metrics.factor());
        if style.font_size == size && style.font_weight == weight && style.font_family == family {
            return false;
        }
        style.font_size = size;
        style.font_weight = weight;
        style.font_family = family.into();
        true
    }

    /// Cancels any pending or visible tooltip. Returns `true` if a visible tooltip was hidden.
    pub fn dismiss_tooltip(&mut self) -> bool {
        self.tooltip_deadline = None;
        std::mem::take(&mut self.tooltip_visible)
    }

    /// Updates hover/press state for an overflow popup row's close button.
    pub fn update_popup_close(
        &mut self,
        hover: Option<(u64, TabKey)>,
        pressed: Option<bool>,
    ) -> bool {
        let changed = self.popup_hover != hover;
        self.popup_hover = hover;
        if let Some(down) = pressed {
            self.popup_pressed = if down { hover } else { None };
        }
        changed || pressed.is_some()
    }

    /// Clears pressed button states without altering hover.
    pub fn cancel_buttons(&mut self) {
        self.popup_pressed = None;
        self.pressed = None;
    }

    /// Clears all hover and tooltip state (e.g. on pointer leave). Returns `true` if repaint needed.
    pub fn clear_hover(&mut self) -> bool {
        let popup = self.popup_hover.take().is_some();
        let changed = self.hover.take().is_some() || popup;
        let splitter = self.splitter_hover.take().is_some();
        self.dismiss_tooltip() || changed || splitter
    }

    /// Updates hovered tab-strip control and splitter, scheduling a tooltip when applicable.
    pub fn update_hover(
        &mut self,
        hover: Option<ChromeHit>,
        splitter: Option<SplitterId>,
        now: Duration,
        can_show: bool,
    ) -> bool {
        let changed = self.hover != hover;
        let repaint = changed || self.splitter_hover != splitter;
        self.splitter_hover = splitter;
        self.hover = hover;
        if changed || !can_show {
            let hidden = self.dismiss_tooltip();
            if can_show && self.hover_has_tooltip(hover) {
                self.tooltip_deadline = Some(now + Duration::from_millis(500));
            }
            return repaint || hidden;
        }
        repaint
    }

    fn hover_has_tooltip(&self, hover: Option<ChromeHit>) -> bool {
        match hover {
            Some((node, TabStripHit::Action(id))) => self
                .visuals
                .action(node, id)
                .and_then(DockHeaderActionVisual::tooltip)
                .is_some_and(|s| !s.is_empty()),
            Some((_, TabStripHit::TabBody(TabKey::Item(item)))) => self
                .visuals
                .tabs
                .get(&item)
                .and_then(DockTabDecoration::tooltip)
                .is_some_and(|s| !s.is_empty()),
            _ => false,
        }
    }

    /// Advances the tooltip timer against `now`. Returns `true` when the tooltip becomes visible.
    pub fn poll_tooltip(&mut self, now: Duration) -> bool {
        if self.tooltip_deadline.take_if(|due| *due <= now).is_some() {
            self.tooltip_visible = true;
            return true;
        }
        false
    }
}

impl Deref for DockTitles {
    type Target = TabTextNodes;
    fn deref(&self) -> &Self::Target {
        &self.nodes
    }
}

impl DerefMut for DockTitles {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.nodes
    }
}
