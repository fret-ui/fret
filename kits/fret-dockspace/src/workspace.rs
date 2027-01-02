//! Native pane zoom and named workspace layout presets for `dockspace`.

use std::{collections::BTreeMap, fmt};

use dockspace::{
    DockError, DockLayout, DockSide, Dockspace, EdgeDockMode, ItemId, LayoutConfig, LayoutHistory,
    NodeId, SurfaceId, TabCapabilities, TabKey, ZoomTarget,
};

/// Errors produced when saving/applying workspace presets or toggling pane zoom.
#[derive(Debug)]
pub struct WorkspaceError(DockError);

impl WorkspaceError {
    /// Wraps the underlying dock operation failure.
    pub fn new(error: DockError) -> Self {
        Self(error)
    }

    /// Borrows the underlying dock operation failure.
    pub fn inner(&self) -> &DockError {
        &self.0
    }

    /// Recovers the original dock operation failure.
    pub fn into_inner(self) -> DockError {
        self.0
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for WorkspaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl From<DockError> for WorkspaceError {
    fn from(value: DockError) -> Self {
        Self(value)
    }
}

/// Hostless manager for native `dockspace` zoom/maximize toggling, named workspace presets,
/// and bounded durable [`LayoutHistory`] undo/redo.
#[derive(Debug, Default, Clone)]
pub struct WorkspaceManager {
    presets: BTreeMap<String, DockLayout>,
    history: LayoutHistory,
}

impl WorkspaceManager {
    /// Creates a workspace manager with no presets and default layout history capacity.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a workspace manager retaining at most `capacity` durable layout snapshots.
    #[must_use]
    pub fn with_history_capacity(capacity: usize) -> Self {
        Self {
            presets: BTreeMap::new(),
            history: LayoutHistory::new(capacity),
        }
    }

    /// Records `dock`'s current durable layout into the undo stack (`O(1)` when unchanged).
    pub fn record_history(&mut self, dock: &Dockspace) -> bool {
        self.history.record(dock)
    }

    /// Steps backward to the previous durable layout snapshot, returning `Ok(true)` if applied.
    pub fn undo(&mut self, dock: &mut Dockspace) -> Result<bool, WorkspaceError> {
        Ok(self.history.apply_undo(dock)?)
    }

    /// Steps forward to the next durable layout snapshot, returning `Ok(true)` if applied.
    pub fn redo(&mut self, dock: &mut Dockspace) -> Result<bool, WorkspaceError> {
        Ok(self.history.apply_redo(dock)?)
    }

    /// Whether at least one undo step is available.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Whether at least one redo step is available.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Clears all recorded layout history snapshots.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// Borrows the underlying [`LayoutHistory`].
    #[must_use]
    pub const fn history(&self) -> &LayoutHistory {
        &self.history
    }

    /// Replaces geometry between gestures without resetting the tree or pane identities.
    pub fn set_layout_config(
        dock: &mut Dockspace,
        config: LayoutConfig,
    ) -> Result<bool, DockError> {
        if [
            config.surface_padding.left,
            config.surface_padding.right,
            config.surface_padding.top,
            config.surface_padding.bottom,
            config.island_inset.left,
            config.island_inset.right,
            config.island_inset.top,
            config.island_inset.bottom,
            config.tabs_chrome.header_height,
            config.tabs_chrome.left,
            config.tabs_chrome.right,
            config.tabs_chrome.top,
            config.tabs_chrome.bottom,
            config.pane_gap,
            config.edge_dock_gap,
            config.tear_off_threshold,
            config.splitter_thickness,
            config.splitter_hit_extent,
            config.junction_hit_extent,
            config.minimum_pane_size.width(),
            config.minimum_pane_size.height(),
            config.minimum_floating_size.width(),
            config.minimum_floating_size.height(),
            config.floating_title_height,
            config.floating_border_width,
            config.floating_resize_extent,
            config.guide_button_extent,
            config.guide_gap,
            config.guide_outer_inset,
            config.guide_hysteresis,
            config.edge_drop_fraction,
            config.default_collapsed_strip_extent,
            config.edge_dock_resize_hit_extent,
            config.edge_dock_collapse_threshold,
        ]
        .iter()
        .any(|&value| !value.is_finite() || value < 0.)
        {
            return Err(DockError::PolicyRejected(
                "layout geometry must be finite and nonnegative",
            ));
        }
        if dock.config() == &config {
            return Ok(false);
        }
        if dock.has_active_gesture() {
            return Err(DockError::PolicyRejected(
                "layout change during dock gesture",
            ));
        }
        *dock.config_mut() = config;
        Ok(true)
    }

    /// Pins a direct item or nested layout in the leading tab partition.
    pub fn pin_tab(dock: &mut Dockspace, tabs: NodeId, key: TabKey) -> Result<(), DockError> {
        dock.pin_tab(tabs, key)
    }

    /// Moves a pinned member to the start of the unpinned partition.
    pub fn unpin_tab(dock: &mut Dockspace, tabs: NodeId, key: TabKey) -> Result<(), DockError> {
        dock.unpin_tab(tabs, key)
    }

    /// Sets the pin state idempotently without changing the active member.
    pub fn set_tab_pinned(
        dock: &mut Dockspace,
        tabs: NodeId,
        key: TabKey,
        pinned: bool,
    ) -> Result<(), DockError> {
        dock.set_tab_pinned(tabs, key, pinned)
    }

    /// Reports the current pin state of a direct member.
    pub fn is_tab_pinned(dock: &Dockspace, tabs: NodeId, key: TabKey) -> bool {
        dock.is_tab_pinned(tabs, key)
    }

    /// Returns live action permissions, or None for a stale member identity.
    pub fn tab_capabilities(
        dock: &Dockspace,
        tabs: NodeId,
        key: TabKey,
    ) -> Option<TabCapabilities> {
        dock.tab_capabilities(tabs, key)
    }

    /// Switches an existing drawer through the engine's policy and event path.
    pub fn set_edge_dock_mode(
        dock: &mut Dockspace,
        surface: SurfaceId,
        side: DockSide,
        mode: EdgeDockMode,
    ) -> Result<bool, DockError> {
        dock.set_edge_dock_mode(surface, side, mode)
    }

    /// Returns whether `item`'s container or root is currently zoomed on `surface`.
    pub fn is_maximized(dock: &Dockspace, surface: SurfaceId, item: ItemId) -> bool {
        let Some(zoomed) = dock.zoomed(surface) else {
            return false;
        };
        let Some(loc) = dock.item_location(item) else {
            return false;
        };
        loc.surface == surface
            && matches!(
                zoomed,
                ZoomTarget::Node(node) if node == loc.node
            )
            || (loc.surface == surface
                && matches!(zoomed, ZoomTarget::Root(root) if root == loc.root))
    }

    /// Toggles native non-destructive zoom for `item`'s container on `surface`.
    ///
    /// Returns `Ok(Some(ZoomTarget))` when zoomed, or `Ok(None)` when unzoomed or when
    /// `item` does not belong to `surface`.
    pub fn toggle_maximize(
        &mut self,
        dock: &mut Dockspace,
        surface: SurfaceId,
        item: ItemId,
    ) -> Result<Option<ZoomTarget>, WorkspaceError> {
        let Some(loc) = dock.item_location(item) else {
            return Ok(None);
        };
        if loc.surface != surface {
            return Ok(None);
        }
        let target = ZoomTarget::Node(loc.node);
        if Self::is_maximized(dock, surface, item) {
            dock.unzoom(surface)?;
            return Ok(None);
        }
        let maximize = |dock: &mut Dockspace| -> Result<(), DockError> {
            if !loc.visible {
                dock.set_item_visibility(item, true)?;
            }
            if loc.tab_index.is_some() {
                dock.zoom_tab(surface, loc.node, TabKey::Item(item))
            } else {
                dock.can_zoom_with(surface, target, |_| true)?;
                dock.activate_item(item)?;
                dock.zoom(surface, target)
            }
        };
        if loc.visible && loc.tab_index.is_some() {
            maximize(dock)?;
        } else {
            // A rejected zoom must not leave a hidden pane revealed or activated.
            dock.try_transaction(maximize)?;
        }
        Ok(Some(target))
    }

    /// Exits temporary zoom on `surface` if active.
    pub fn restore_maximized(
        &mut self,
        dock: &mut Dockspace,
        surface: SurfaceId,
    ) -> Result<bool, WorkspaceError> {
        Ok(dock.unzoom(surface)?)
    }

    /// Captures and stores the live workspace layout under `name` using [`Dockspace::to_layout`].
    pub fn save_preset(&mut self, name: impl Into<String>, dock: &Dockspace) {
        self.presets.insert(name.into(), dock.to_layout());
    }

    /// Registers a pre-built [`DockLayout`] under `name`.
    pub fn insert_preset(&mut self, name: impl Into<String>, layout: DockLayout) {
        self.presets.insert(name.into(), layout);
    }

    /// Removes a stored preset by name.
    pub fn remove_preset(&mut self, name: &str) -> Option<DockLayout> {
        self.presets.remove(name)
    }

    /// Returns a stored preset layout by name.
    pub fn preset(&self, name: &str) -> Option<&DockLayout> {
        self.presets.get(name)
    }

    /// Lists all stored preset names in deterministic sorted order.
    pub fn preset_names(&self) -> impl Iterator<Item = &str> {
        self.presets.keys().map(String::as_str)
    }

    /// Applies the named preset atomically to `dock` via [`Dockspace::reset_layout`].
    ///
    /// Returns `Ok(false)` if no preset with `name` exists.
    pub fn apply_preset(
        &mut self,
        name: &str,
        dock: &mut Dockspace,
    ) -> Result<bool, WorkspaceError> {
        let Some(layout) = self.presets.get(name).cloned() else {
            return Ok(false);
        };
        dock.reset_layout(layout)?;
        Ok(true)
    }
}
