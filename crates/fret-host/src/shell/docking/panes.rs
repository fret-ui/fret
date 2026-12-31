//! Pane bindings, activation, floating placement and coordinated close.

use super::*;
use dockspace::{CloseOutcome, CloseRequestId, CloseResolution, CloseScope, DragSource, DropZone};
use fret_dockspace::dockspace_host::prelude::CloseAuthority;

impl DockContainer {
    pub(in crate::session) fn is_item_open(&self, item: ItemId) -> bool {
        self.dock.item_location(item).is_some()
    }

    pub(in crate::session) fn is_window_chrome(&self, surface: SurfaceId) -> bool {
        self.slots.item(surface).is_some()
    }

    pub(in crate::session) fn is_primary_item(&self, item: ItemId) -> bool {
        self.slots.surface(item).is_some()
            || self
                .dock
                .item_location(item)
                .is_some_and(|location| location.surface == DOCK_SURFACE)
    }

    pub(in crate::session) fn surface(&self, item: ItemId) -> SurfaceId {
        if let Some(surface) = self.slots.surface(item) {
            return surface;
        }
        self.bindings
            .get(&item)
            .copied()
            .unwrap_or(SurfaceId(item.get()))
    }

    pub(in crate::session) fn bound_item(&self, surface: SurfaceId) -> Option<ItemId> {
        if let Some(item) = self.slots.item(surface) {
            return Some(item);
        }
        if self.keys.is_some() {
            self.items.get(&surface).copied()
        } else {
            ItemId::try_new(surface.0)
        }
    }

    pub(in crate::session) fn placement(&self, surface: SurfaceId) -> Option<PanePlacement> {
        let item = self.bound_item(surface)?;
        if !self.is_primary_item(item) {
            return None;
        }
        self.presented.as_ref()?.surface.placement(item)
    }

    pub(in crate::session) fn presented_focus_request(&self) -> Option<SurfaceId> {
        let surface = self.surface(self.pending_focus?);
        self.placement(surface).map(|_| surface)
    }

    pub(in crate::session) fn open_surfaces(&self) -> Vec<SurfaceId> {
        self.dock
            .all_items()
            .into_iter()
            .filter(|&item| self.is_primary_item(item))
            .map(|item| self.surface(item))
            .chain(self.slots.surfaces())
            .collect()
    }

    fn main_anchor_node(&self) -> Result<Option<dockspace::NodeId>, HostError> {
        let Some(root) = self.dock.main_root(DOCK_SURFACE) else {
            return Ok(None);
        };
        if let Some(node) = self
            .dock
            .items_in_root(root)
            .first()
            .copied()
            .and_then(|item| self.dock.item_location(item).map(|loc| loc.node))
        {
            return Ok(Some(node));
        }
        // The declarative layout has no node IDs. Resolve the persistent central
        // tabs even before the host has presented a frame.
        let mut unzoomed;
        let dock = if self.dock.zoomed(DOCK_SURFACE).is_some() {
            unzoomed = self.dock.clone();
            unzoomed.unzoom(DOCK_SURFACE)?;
            &unzoomed
        } else {
            &self.dock
        };
        let bounds = self
            .presented
            .as_ref()
            .map(|frame| frame.surface.layout().bounds)
            .unwrap_or(LogicalRect::new(0.0, 0.0, 800.0, 600.0).map_err(|_| HostError::Dock)?);
        let solved = dock.solve(
            DOCK_SURFACE,
            bounds,
            self.metrics.direction,
            self.presented
                .as_ref()
                .map_or(&dock_metrics() as &dyn dockspace::LayoutMetrics, |frame| {
                    frame.surface.pane_metrics()
                }),
        )?;
        solved
            .main
            .as_ref()
            .and_then(|tree| {
                tree.tabs
                    .iter()
                    .find(|tabs| tabs.is_central && tabs.root == root)
            })
            .map(|tabs| Some(tabs.node))
            .ok_or(HostError::Dock)
    }

    fn default_float_bounds(&self) -> Result<LogicalRect, HostError> {
        let (x, y, w, h) = self
            .presented
            .as_ref()
            .map(|frame| {
                let bounds = frame.surface.layout().bounds;
                (bounds.x(), bounds.y(), bounds.width(), bounds.height())
            })
            .unwrap_or((0.0, 0.0, 800.0, 600.0));
        let fw = (w * 0.55).clamp(200.0, w.max(200.0));
        let fh = (h * 0.55).clamp(160.0, h.max(160.0));
        let fx = ((w - fw) * 0.5).max(16.0);
        let fy = ((h - fh) * 0.5).max(16.0);
        LogicalRect::new(x + fx, y + fy, fw, fh).map_err(|_| HostError::Dock)
    }

    pub(in crate::session) fn show(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        let mut staged = self.dock.clone();
        if self.is_item_open(item) {
            staged.set_item_visibility(item, true)?;
        } else {
            Self::insert_main(&mut staged, item, self.main_anchor_node()?)?;
        }
        self.commit_activation(staged, item)
    }

    fn insert_main(
        staged: &mut Dockspace,
        item: ItemId,
        anchor: Option<dockspace::NodeId>,
    ) -> Result<(), HostError> {
        if let Some(anchor) = anchor {
            staged.add_item(item, anchor, DropZone::Center, None)?;
        } else {
            // The engine allocates an unused root across main, edge and floating trees.
            staged.add_item_to_empty_surface(item, DOCK_SURFACE)?;
        }
        Ok(())
    }

    fn commit_activation(&mut self, mut staged: Dockspace, item: ItemId) -> Result<(), HostError> {
        staged.activate_item(item)?;
        staged.item_location(item).ok_or(HostError::Dock)?;
        // Validate the complete root namespace before publishing any staged events.
        Dockspace::from_layout(staged.to_layout(), staged.policy().clone())?;
        self.dock = staged;
        self.pending_focus = Some(item);
        self.pending_reveal = Some(item);
        Ok(())
    }

    pub(in crate::session) fn float(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        let loc = self.dock.item_location(item).ok_or(HostError::Dock)?;
        let layout = self.dock.to_layout();
        if let Some(fl) = layout
            .surfaces
            .iter()
            .find(|s| s.id == DOCK_SURFACE)
            .and_then(|s| s.floating.iter().find(|f| f.root.id == loc.root))
            && self.dock.items_in_root(loc.root).len() <= 1
        {
            let _ = self.dock.bring_floating_to_front(DOCK_SURFACE, fl.id)?;
            self.pending_focus = Some(item);
            return Ok(());
        }
        let source = if loc.tab_index.is_some() {
            DragSource::Tab {
                tabs: loc.node,
                key: TabKey::Item(item),
            }
        } else {
            DragSource::Pane(loc.node)
        };
        let bounds = self.default_float_bounds()?;
        self.dock.float_source(source, DOCK_SURFACE, bounds, None)?;
        self.pending_focus = Some(item);
        Ok(())
    }

    pub(in crate::session) fn dock_back(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        let loc = self.dock.item_location(item).ok_or(HostError::Dock)?;
        let mut staged = self.dock.clone();
        if loc.surface != DOCK_SURFACE {
            if let Some(anchor) = self.main_anchor_node()? {
                staged.dock_back(loc.surface, anchor, DropZone::Center)?;
            } else {
                staged.recover_surface_to_primary(loc.surface)?;
            }
        } else {
            if !staged
                .to_layout()
                .surfaces
                .iter()
                .any(|s| s.id == DOCK_SURFACE && s.floating.iter().any(|f| f.root.id == loc.root))
            {
                return Err(HostError::Dock);
            }
            // Removal is only a staging step. Never publish a synthetic close.
            if !staged.remove_item(item)? {
                return Err(HostError::Dock);
            }
            staged.drain_events_into(&mut self.native.event_buffer);
            self.native.event_buffer.clear();
            Self::insert_main(&mut staged, item, self.main_anchor_node()?)?;
        }
        self.commit_activation(staged, item)
    }

    fn mark_closed(&mut self, item: ItemId) {
        if self.titles.visuals.tabs.contains_key(&item) {
            Arc::make_mut(&mut self.titles.visuals).set_tab(item, Default::default());
        }
        self.closing.insert(self.surface(item));
    }

    pub(in crate::session) fn record_close_outcome(&mut self, outcome: CloseOutcome) {
        match outcome {
            CloseOutcome::Pending(plan) => self.pending_closes.push(plan),
            CloseOutcome::Closed { items } => {
                for item in items {
                    self.mark_closed(item);
                }
            }
            CloseOutcome::Vetoed => {}
        }
    }

    pub(in crate::session) fn request_close(
        &mut self,
        surface: SurfaceId,
    ) -> Result<(), HostError> {
        let item = self.dock_item(surface)?;
        self.request_interactive_close(CloseScope::Item(item))
    }

    pub(in crate::session) fn request_close_scope(
        &mut self,
        scope: CloseScope,
    ) -> Result<(), HostError> {
        // Whole-window and root requests retain shutdown authority over pins.
        self.coordinate_close(scope, CloseAuthority::Explicit)
    }

    pub(in crate::session) fn request_interactive_close(
        &mut self,
        scope: CloseScope,
    ) -> Result<(), HostError> {
        if self.dock.can_close_scope(scope).is_err() {
            return Ok(());
        }
        self.coordinate_close(scope, CloseAuthority::Interactive)
    }

    fn coordinate_close(
        &mut self,
        scope: CloseScope,
        authority: CloseAuthority,
    ) -> Result<(), HostError> {
        let result = self.close.request(&mut self.dock, scope, authority, true)?;
        if result.pending_origin != Some(dockspace::PendingOrigin::Reused) {
            self.record_close_outcome(result.outcome);
        }
        Ok(())
    }

    pub(in crate::session) fn resolve_close_plan(
        &mut self,
        request: CloseRequestId,
        decision: CloseDecision,
    ) {
        let decision = match decision {
            CloseDecision::Allow => dockspace::CloseDecision::Approve,
            CloseDecision::Cancel => dockspace::CloseDecision::Veto,
            CloseDecision::Defer => return,
        };
        if let CloseResolution::Completed { closed_items, .. } =
            self.dock.resolve_close_plan(request, decision)
        {
            for item in closed_items {
                self.mark_closed(item);
            }
        }
    }
}
