//! Workspace configuration, persistence and surface lookup on HostSession.

use super::*;
use dockspace::{DockDocument, UnknownKeyPolicy};
use fret_dockspace::WorkspaceManager;

/// How to handle unregistered panes in a saved workspace.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum UnknownPanePolicy {
    /// Reject the document if any pane is unknown.
    Reject,
    /// Remove unknown panes and report them to the caller.
    #[default]
    PruneAndReport,
}

pub(super) fn policy() -> DockPolicy {
    DockPolicy {
        allow_contained_floating: true,
        allow_multiview: true,
        auto_hide_single_floating_tab_bar: false,
        close: ClosePolicy::Confirm,
        ..DockPolicy::default()
    }
}

impl HostSession {
    /// Override chrome after installing a layout. `None` follows native theme changes.
    pub fn set_dock_chrome(
        &mut self,
        theme: Option<DockChromeTheme>,
        metrics: DockMetrics,
    ) -> Result<(), HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        if dock.theme != theme || dock.metrics != metrics {
            dock.theme = theme;
            dock.metrics = metrics;
            self.redraw_dock_workspace();
        }
        Ok(())
    }

    /// Current geometry of the installed workspace, including host metric overrides.
    pub fn dock_layout_config(&self) -> Option<&dockspace::LayoutConfig> {
        Some(self.dock.as_ref()?.dock.config())
    }

    /// Replaces layout geometry between gestures. Changes to DockMetrics still set header height.
    pub fn set_dock_layout_config(
        &mut self,
        config: dockspace::LayoutConfig,
    ) -> Result<bool, HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let changed = WorkspaceManager::set_layout_config(&mut dock.dock, config)
            .map_err(|_| HostError::Dock)?;
        if changed {
            self.redraw_dock_workspace();
        }
        Ok(changed)
    }

    /// Returns the presentation mode of a primary workspace drawer, if present.
    pub fn edge_dock_mode(&self, side: dockspace::DockSide) -> Option<dockspace::EdgeDockMode> {
        self.dock.as_ref()?.dock.edge_dock_mode(DOCK_SURFACE, side)
    }

    /// Changes a primary drawer's presentation without rebuilding the workspace.
    pub fn set_edge_dock_mode(
        &mut self,
        side: dockspace::DockSide,
        mode: dockspace::EdgeDockMode,
    ) -> Result<bool, HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let changed =
            WorkspaceManager::set_edge_dock_mode(&mut dock.dock, DOCK_SURFACE, side, mode)?;
        if changed {
            self.redraw_dock_workspace();
        }
        Ok(changed)
    }

    /// Finds the current tab group for a registered pane, including before first presentation.
    pub fn dock_tabs_node(&self, pane: SurfaceId) -> Option<dockspace::NodeId> {
        let dock = self.dock.as_ref()?;
        let location = dock.dock.item_location(dock.bound_item(pane)?)?;
        location.tab_index.map(|_| location.node)
    }

    /// Replaces an open pane's decoration. Passing the default clears it.
    pub fn set_dock_tab_decoration(
        &mut self,
        pane: SurfaceId,
        decoration: DockTabDecoration,
    ) -> Result<(), HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        let item = dock.dock_item(pane)?;
        if !dock.is_item_open(item) || !self.surfaces.contains_key(&pane) {
            return Err(HostError::Dock);
        }
        let old = dock.titles.visuals.tabs.get(&item);
        if old == Some(&decoration) || (old.is_none() && decoration == DockTabDecoration::default())
        {
            return Ok(());
        }
        Arc::make_mut(&mut dock.titles.visuals).set_tab(item, decoration);
        self.redraw_dock_workspace();
        Ok(())
    }

    /// Returns the decoration registered for an open pane, including inactive tabs.
    pub fn dock_tab_decoration(&self, pane: SurfaceId) -> Option<&DockTabDecoration> {
        let dock = self.dock.as_ref()?;
        let item = dock.dock_item(pane).ok()?;
        dock.titles
            .visuals
            .tabs
            .get(&item)
            .filter(|_| dock.is_item_open(item))
    }

    /// Overrides the icon and accessible name for an action in the installed workspace.
    pub fn set_dock_header_action_visual(
        &mut self,
        action: HeaderActionId,
        visual: DockHeaderActionVisual,
    ) {
        self.update_header_visual(None, action, Some(visual));
    }

    /// Restores the built-in glyph and accessible name for an action.
    pub fn clear_dock_header_action_visual(&mut self, action: HeaderActionId) {
        self.update_header_visual(None, action, None);
    }

    /// Overrides a header button in one tab group only.
    pub fn set_dock_group_header_action_visual(
        &mut self,
        node: dockspace::NodeId,
        action: HeaderActionId,
        visual: DockHeaderActionVisual,
    ) {
        self.update_header_visual(Some(node), action, Some(visual));
    }

    /// Restores the workspace default for one group's action.
    pub fn clear_dock_group_header_action_visual(
        &mut self,
        node: dockspace::NodeId,
        action: HeaderActionId,
    ) {
        self.update_header_visual(Some(node), action, None);
    }

    fn update_header_visual(
        &mut self,
        node: Option<dockspace::NodeId>,
        action: HeaderActionId,
        visual: Option<DockHeaderActionVisual>,
    ) {
        let Some(dock) = &mut self.dock else { return };
        let actions = &mut Arc::make_mut(&mut dock.titles.visuals).actions;
        let old = match node {
            Some(group) => actions.groups.get(&(group, action)),
            None => actions.global.get(&action),
        };
        if old == visual.as_ref() {
            return;
        }
        let actions = Arc::make_mut(actions);
        match (node, visual) {
            (Some(group), Some(visual)) => actions.groups.insert((group, action), visual),
            (Some(group), None) => actions.groups.remove(&(group, action)),
            (None, Some(visual)) => actions.global.insert(action, visual),
            (None, None) => actions.global.remove(&action),
        };
        self.redraw_dock_workspace();
    }

    /// Sets logical leading and trailing slots. Two empty slices remove the registration.
    pub fn set_dock_header_actions(
        &mut self,
        node: dockspace::NodeId,
        leading: &[HeaderActionSlot],
        trailing: &[HeaderActionSlot],
    ) -> Result<(), HostError> {
        let dock = self.dock.as_mut().ok_or(HostError::Dock)?;
        if !(leading.is_empty() && trailing.is_empty())
            && dock.dock.tabs_members(node).is_none()
            && !dock.dock.items_in_node(node).into_iter().any(|item| {
                dock.dock
                    .item_location(item)
                    .is_some_and(|loc| loc.node == node && loc.tab_index.is_none())
            })
        {
            return Err(HostError::Dock);
        }
        dock.chrome.set_header_actions(node, leading, trailing);
        self.redraw_dock_workspace();
        Ok(())
    }

    fn redraw_dock_workspace(&mut self) {
        if let Some(window) = self.windows.get_mut(&HostWindowId::PRIMARY) {
            window.request_redraw();
        }
    }

    /// Installs a contained docking workspace before the native event loop starts.
    /// Numeric item IDs correspond to the IDs passed to `add_tab`.
    pub fn set_dockspace(&mut self, layout: DockLayout) -> Result<(), HostError> {
        let dock = Dockspace::from_layout(layout, policy())?;
        self.install_dock(DockContainer::new(dock, None, HashMap::new())?)
    }

    /// Installs a workspace with an upstream external key map for JSON snapshots.
    pub fn set_dockspace_document(
        &mut self,
        layout: DockLayout,
        keys: ItemKeyMap,
        panes: impl IntoIterator<Item = (ItemId, SurfaceId)>,
    ) -> Result<(), HostError> {
        let dock = Dockspace::from_layout(layout, policy())?;
        let mut bindings = HashMap::new();
        for (item, surface) in panes {
            if keys.key_of(item).is_none() || bindings.insert(item, surface).is_some() {
                return Err(HostError::Dock);
            }
        }
        self.install_dock(DockContainer::new(dock, Some(keys), bindings)?)
    }

    /// Cold-start restore of a dockspace document. On rejection the installed fallback is unchanged.
    pub fn restore_dockspace_document(
        &mut self,
        json: &[u8],
        panel_id: impl Fn(&str) -> Option<SurfaceId>,
    ) -> Result<(), HostError> {
        self.restore_dockspace_document_with_policy(json, panel_id, UnknownPanePolicy::Reject)
            .map(|_| ())
    }

    /// Restore the saved workspace using the specified policy for unknown panes.
    pub fn restore_dockspace_document_with_policy(
        &mut self,
        json: &[u8],
        panel_id: impl Fn(&str) -> Option<SurfaceId>,
        unknown: UnknownPanePolicy,
    ) -> Result<Vec<ExternalKey>, HostError> {
        let text = std::str::from_utf8(json).map_err(|_| HostError::Dock)?;
        let document = DockDocument::from_json(text)?;
        let mut keys = ItemKeyMap::new();
        let mut recognized: HashMap<ExternalKey, SurfaceId> = HashMap::new();
        let surfaces = &self.surfaces;
        let (layout, report) =
            document.into_layout_with_policy(&mut keys, UnknownKeyPolicy::Prune, |key| {
                let Some(surface) =
                    panel_id(key.as_str()).filter(|surface| surfaces.contains_key(surface))
                else {
                    return false;
                };
                recognized.insert(key.clone(), surface);
                true
            })?;
        if unknown == UnknownPanePolicy::Reject && !report.pruned_keys.is_empty() {
            return Err(HostError::Dock);
        }
        let bindings: HashMap<_, _> = keys
            .iter()
            .filter_map(|(item, key)| Some((item, *recognized.get(key)?)))
            .collect();
        let dock = Dockspace::from_layout(layout, policy())?;
        self.install_dock(DockContainer::new(dock, Some(keys), bindings)?)?;
        Ok(report.pruned_keys)
    }

    fn install_dock(&mut self, mut dock: DockContainer) -> Result<(), HostError> {
        if !self.windows.is_empty()
            || dock
                .dock
                .all_items_iter()
                .any(|item| !self.surfaces.contains_key(&dock.surface(item)))
        {
            return Err(HostError::Dock);
        }
        if let Some(previous) = &self.dock {
            dock.pending_slots =
                ChromeBindings::resolve(previous.pending_slots.config, &dock, &self.surfaces)?;
        }
        self.dock = Some(Box::new(dock));
        Ok(())
    }

    /// Persistent edit counter for this workspace, including native placement and stacking.
    pub fn dock_durable_version(&self) -> Option<u64> {
        self.dock.as_ref().map(|dock| dock.dock.durable_version())
    }

    /// Saves the upstream layout document, including its stable external pane keys.
    pub fn snapshot_workspace(&mut self) -> Result<Vec<u8>, HostError> {
        let dock = self.dock.as_ref().ok_or(HostError::Dock)?;
        let keys = dock.keys.as_ref().ok_or(HostError::Dock)?;
        let document = dock.dock.save_document(keys, None)?;
        Ok(document.to_json_pretty()?.into_bytes())
    }

    pub(in crate::session) fn window_for_surface(
        &self,
        surface: SurfaceId,
    ) -> Option<HostWindowId> {
        if self.dock.as_ref().is_some_and(|dock| {
            dock.placement(surface).is_some()
                || dock
                    .bound_item(surface)
                    .is_some_and(|item| dock.is_primary_item(item))
        }) {
            return Some(HostWindowId::PRIMARY);
        }
        self.windows.iter().find_map(|(&id, window)| {
            (!window.retiring
                && (window.active == Some(surface) || window.pending == Some(surface)))
            .then_some(id)
        })
    }

    pub(in crate::session) fn window_surfaces(&self, id: HostWindowId) -> Vec<SurfaceId> {
        if id == HostWindowId::PRIMARY
            && let Some(dock) = &self.dock
        {
            return dock.open_surfaces();
        }
        let Some(window) = self.windows.get(&id).filter(|window| !window.retiring) else {
            return Vec::new();
        };
        self.window_tabs(id, window.active, window.pending)
    }

    pub(in crate::session) fn window_tabs(
        &self,
        id: HostWindowId,
        active: Option<SurfaceId>,
        pending: Option<SurfaceId>,
    ) -> Vec<SurfaceId> {
        let retained = self.tab_owners.iter().filter_map(|(&surface, &owner)| {
            (owner == id
                && self.surfaces.contains_key(&surface)
                && self.window_for_surface(surface).is_none_or(|presenting| {
                    presenting == id
                        || self
                            .windows
                            .get(&presenting)
                            .is_some_and(|w| w.popup.is_some())
                }))
            .then_some(surface)
        });
        let mut surfaces: Vec<_> = active.into_iter().chain(pending).chain(retained).collect();
        surfaces.sort_unstable();
        surfaces.dedup();
        surfaces
    }
}
