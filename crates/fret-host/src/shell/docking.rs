use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    time::Instant,
};

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use dockspace::LayoutDirection;
use dockspace::{
    CloseOutcome, ClosePolicy, CloseRequestId, CloseResolution, CloseScope, DockDocument,
    DockLayout, DockNode, DockPolicy, DockRoot, Dockspace, DragSource, DropZone, ExternalKey,
    ItemId, ItemKeyMap, LogicalPoint, LogicalRect, LogicalSize, RootId, SurfaceId as DockSurfaceId,
    TabDecl, TabKey, UnknownKeyPolicy,
};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_core::text::ResolvedTextStyle;
use fret_core::{PointerButton, PointerId, input::InputDeviceId, text::TextLayoutCache};
use fret_dockspace::{
    DockChromeState, DockInputController, PaneCapture, PanePlacement, SolvedSurface, StaticMetrics,
};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_dockspace::{TabLabelMeasurer, TabTextNodes};
use fret_render::{DrawList, SurfaceMapping};

use super::{
    CloseDecision, HostApp, HostError, HostSession, HostWindowId, SurfaceId, Surfaces,
    input::PhysicalPress, window::sample_accessibility_scroll,
};

#[path = "native_dock.rs"]
pub(super) mod native_dock;

pub(super) const DOCK_SURFACE: DockSurfaceId = DockSurfaceId::const_new::<1>();
pub(super) type DockContact = (InputDeviceId, PointerId);

pub(super) struct DockPaneCapture {
    pub(super) pane: PaneCapture,
    primary: bool,
    middle: bool,
}

impl DockPaneCapture {
    fn new(pane: PaneCapture, button: PointerButton) -> Self {
        Self {
            pane,
            primary: button == PointerButton::Primary,
            middle: button == PointerButton::Middle,
        }
    }

    pub(super) fn owns(&self, button: PointerButton) -> bool {
        match button {
            PointerButton::Primary => self.primary,
            PointerButton::Middle => self.middle,
            _ => false,
        }
    }

    fn set_pressed(&mut self, button: PointerButton, pressed: bool) {
        match button {
            PointerButton::Primary => self.primary = pressed,
            PointerButton::Middle => self.middle = pressed,
            _ => {}
        }
    }
}

pub(super) fn dock_metrics() -> StaticMetrics {
    LogicalSize::new(96.0, 68.0).map_or_else(
        |_| StaticMetrics::default(),
        StaticMetrics::with_min_pane_size,
    )
}

fn policy() -> DockPolicy {
    DockPolicy {
        allow_contained_floating: true,
        allow_multiview: true,
        auto_hide_single_floating_tab_bar: false,
        close: ClosePolicy::Confirm,
        ..DockPolicy::default()
    }
}

fn first_item_in_node(node: &DockNode, exclude: Option<ItemId>) -> Option<ItemId> {
    match node {
        DockNode::Pane(item) => (Some(*item) != exclude).then_some(*item),
        DockNode::Tabs { tabs, .. } => tabs.iter().find_map(|tab| match tab {
            TabDecl::Item(item) => (Some(*item) != exclude).then_some(*item),
            TabDecl::Layout { node, .. } => first_item_in_node(node, exclude),
        }),
        DockNode::Split { children, .. } => children
            .iter()
            .find_map(|(child, _)| first_item_in_node(child, exclude)),
        DockNode::Grid { children, .. } => children
            .iter()
            .find_map(|child| first_item_in_node(child, exclude)),
    }
}

pub(super) struct DockContainer {
    pub(super) dock: Dockspace,
    pub(super) chrome: DockChromeState,
    pub(super) input: DockInputController,
    // Cancelling a dock manipulation must preserve another device's middle press.
    pub(super) middle_input: DockInputController,
    pub(super) keys: Option<ItemKeyMap>,
    pub(super) bindings: HashMap<ItemId, SurfaceId>,
    items: HashMap<SurfaceId, ItemId>,
    pub(super) presented: Option<DockPresentation>,
    pane_presentations: HashMap<ItemId, PanePresentation>,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    presentation_epoch: u64,
    pub(super) list: DrawList,
    #[cfg(feature = "backend-cpu")]
    pub(super) cpu_damage: super::driver::dock_damage::DockDamage,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) titles: TabTextNodes,
    pub(super) swallowed_release: HashSet<DockContact>,
    pub(super) hovered: HashMap<DockContact, ItemId>,
    pub(super) captures: HashMap<DockContact, DockPaneCapture>,
    pub(super) dock_presses: HashSet<DockContact>,
    pub(super) middle_press: Option<DockContact>,
    pub(super) physical_presses: HashMap<DockContact, PhysicalPress>,
    pub(super) file_target: Option<(SurfaceId, [f32; 2])>,
    pub(super) scroll: super::driver::DockScroll,
    pub(super) pending_focus: Option<ItemId>,
    pub(super) pending_reveal: Option<ItemId>,
    pub(super) popup_highlight: Option<TabKey>,
    pub(super) pending_closes: Vec<dockspace::ClosePlan>,
    pub(super) input_clock: std::time::Instant,
    pub(super) a11y: DockAccessibility,
    pub(super) closing: HashSet<SurfaceId>,
    pub(super) native: native_dock::NativeDock,
    #[cfg(feature = "backend-wgpu")]
    pub(super) slot_placements: Vec<(SurfaceId, u32)>,
}

pub(super) struct DockPresentation {
    pub(super) surface: SolvedSurface,
    pub(super) mapping: SurfaceMapping,
}

struct PanePresentation {
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    placement: PanePlacement,
    generation: u64,
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    last_seen: u64,
}

impl DockContainer {
    fn new(
        dock: Dockspace,
        keys: Option<ItemKeyMap>,
        bindings: HashMap<ItemId, SurfaceId>,
    ) -> Result<Self, HostError> {
        if dock.primary_surface() != DOCK_SURFACE {
            return Err(HostError::Dock);
        }
        let items: HashMap<_, _> = bindings
            .iter()
            .map(|(&item, &surface)| (surface, item))
            .collect();
        if items.len() != bindings.len()
            || (keys.is_some()
                && dock
                    .all_items()
                    .into_iter()
                    .any(|item| !bindings.contains_key(&item)))
        {
            return Err(HostError::Dock);
        }
        Ok(Self {
            dock,
            chrome: DockChromeState::new(),
            input: DockInputController::new(),
            middle_input: DockInputController::new(),
            keys,
            bindings,
            items,
            presented: None,
            pane_presentations: HashMap::new(),
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            presentation_epoch: 0,
            list: DrawList::new(),
            #[cfg(feature = "backend-cpu")]
            cpu_damage: Default::default(),
            #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
            titles: TabTextNodes::new(),
            swallowed_release: HashSet::new(),
            hovered: HashMap::new(),
            captures: HashMap::new(),
            dock_presses: HashSet::new(),
            middle_press: None,
            physical_presses: HashMap::new(),
            file_target: None,
            scroll: Default::default(),
            pending_focus: None,
            pending_reveal: None,
            popup_highlight: None,
            pending_closes: Vec::new(),
            input_clock: std::time::Instant::now(),
            a11y: DockAccessibility::default(),
            closing: HashSet::new(),
            native: native_dock::NativeDock::default(),
            #[cfg(feature = "backend-wgpu")]
            slot_placements: Vec::new(),
        })
    }

    pub(super) fn has_active_manipulation(&self) -> bool {
        self.input.has_active_gesture(&self.dock)
    }

    pub(super) fn forget_middle_press(&mut self, contact: DockContact) -> bool {
        self.middle_input
            .pointer_leave_for(DOCK_SURFACE, contact.0, contact.1);
        self.middle_press
            .take_if(|owner| *owner == contact)
            .is_some()
    }

    pub(super) fn has_pointer_capture(&self, contact: DockContact) -> bool {
        self.captures.contains_key(&contact)
            || self.dock_presses.contains(&contact)
            || self.middle_press == Some(contact)
    }

    pub(super) fn is_item_open(&self, item: ItemId) -> bool {
        self.dock.item_location(item).is_some()
    }

    pub(super) fn is_primary_item(&self, item: ItemId) -> bool {
        self.dock
            .item_location(item)
            .is_some_and(|location| location.surface == DOCK_SURFACE)
    }

    pub(super) fn surface(&self, item: ItemId) -> SurfaceId {
        self.bindings
            .get(&item)
            .copied()
            .unwrap_or(SurfaceId(item.get()))
    }

    pub(super) fn bound_item(&self, surface: SurfaceId) -> Option<ItemId> {
        if self.keys.is_some() {
            self.items.get(&surface).copied()
        } else {
            ItemId::try_new(surface.0)
        }
    }

    pub(super) fn placement(&self, surface: SurfaceId) -> Option<PanePlacement> {
        let item = self.bound_item(surface)?;
        if !self.is_primary_item(item) {
            return None;
        }
        self.presented.as_ref()?.surface.placement(item)
    }

    pub(super) fn presented_focus_request(&self) -> Option<SurfaceId> {
        let surface = self.surface(self.pending_focus?);
        self.placement(surface).map(|_| surface)
    }

    pub(super) fn published_chrome_action(
        &self,
        node: accesskit::NodeId,
    ) -> Option<DockChromeAction> {
        if !self.presented.as_ref()?.surface.matches(&self.dock) {
            return None;
        }
        self.a11y.chrome_action(node)
    }

    pub(super) fn published_pane(
        &self,
        tree: accesskit::TreeId,
        surfaces: &Surfaces,
    ) -> Option<SurfaceId> {
        self.a11y.panes.keys().copied().find(|surface| {
            self.placement(*surface).is_some()
                && surfaces
                    .get(surface)
                    .is_some_and(|(ui, _)| ui.tree_id == tree)
        })
    }

    pub(super) fn update_pane_capture(
        &mut self,
        contact: DockContact,
        item: ItemId,
        local: [f32; 2],
        pressed: Option<PointerButton>,
    ) {
        let placement = || self.presented.as_ref()?.surface.placement(item);
        match self.captures.entry(contact) {
            Entry::Occupied(mut entry) => {
                let capture = entry.get_mut();
                if let Some(placement) = placement() {
                    capture.pane.placement = placement;
                }
                capture.pane.local = local;
                if let Some(button) = pressed {
                    capture.set_pressed(button, true);
                }
            }
            Entry::Vacant(entry) => {
                if let Some(button @ (PointerButton::Primary | PointerButton::Middle)) = pressed
                    && let Some(placement) = placement()
                {
                    entry.insert(DockPaneCapture::new(
                        PaneCapture { placement, local },
                        button,
                    ));
                }
            }
        }
    }

    pub(super) fn release_pane_capture(
        &mut self,
        contact: DockContact,
        button: Option<PointerButton>,
    ) -> Option<PaneCapture> {
        if let Some(button) = button {
            let capture = self.captures.get_mut(&contact)?;
            if !capture.owns(button) {
                return None;
            }
            let pane = capture.pane;
            capture.set_pressed(button, false);
            if !capture.primary && !capture.middle {
                self.captures.remove(&contact);
            }
            Some(pane)
        } else {
            self.captures.remove(&contact).map(|capture| capture.pane)
        }
    }

    pub(super) fn mouse_pane_hit(&self, point: [f32; 2]) -> Option<(SurfaceId, [f32; 2])> {
        let frame = self.presented.as_ref()?;
        if !frame.mapping.contains_logical_point(point) {
            return None;
        }
        let position = LogicalPoint::new(f64::from(point[0]), f64::from(point[1])).ok()?;
        let (pane, local) = frame.surface.pane_hit(position)?;
        self.is_primary_item(pane.item)
            .then(|| (self.surface(pane.item), local))
    }

    pub(super) fn open_surfaces(&self) -> Vec<SurfaceId> {
        self.dock
            .all_items()
            .into_iter()
            .filter(|&item| self.is_primary_item(item))
            .map(|item| self.surface(item))
            .collect()
    }

    fn main_anchor_node(&self, exclude: Option<ItemId>) -> Option<dockspace::NodeId> {
        let layout = self.dock.to_layout();
        let surf = layout.surfaces.iter().find(|s| s.id == DOCK_SURFACE)?;
        let main = surf.main.as_ref()?;
        let item = first_item_in_node(&main.node, exclude)?;
        self.dock.item_location(item).map(|loc| loc.node)
    }

    fn default_float_bounds(&self) -> Result<LogicalRect, HostError> {
        let (w, h) = self
            .presented
            .as_ref()
            .map(|frame| {
                let bounds = frame.surface.layout().bounds;
                (bounds.width(), bounds.height())
            })
            .unwrap_or((800.0, 600.0));
        let fw = (w * 0.55).clamp(200.0, w.max(200.0));
        let fh = (h * 0.55).clamp(160.0, h.max(160.0));
        let fx = ((w - fw) * 0.5).max(16.0);
        let fy = ((h - fh) * 0.5).max(16.0);
        LogicalRect::new(fx, fy, fw, fh).map_err(|_| HostError::Dock)
    }

    pub(super) fn show(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.bound_item(surface).ok_or(HostError::Dock)?;
        if self.is_item_open(item) {
            let _ = self.dock.set_item_visibility(item, true)?;
            let _ = self.dock.activate_item(item)?;
            self.pending_focus = Some(item);
            self.pending_reveal = Some(item);
            return Ok(());
        }
        if let Some(anchor) = self.main_anchor_node(None) {
            self.dock.add_item(item, anchor, DropZone::Center, None)?;
        } else {
            let mut layout = self.dock.to_layout();
            let surf = layout
                .surfaces
                .iter_mut()
                .find(|s| s.id == DOCK_SURFACE)
                .ok_or(HostError::Dock)?;
            surf.main = Some(DockRoot::new(
                RootId::const_new::<1>(),
                DockNode::tabs([item]),
            ));
            self.dock.reset_layout(layout)?;
        }
        let _ = self.dock.activate_item(item);
        self.pending_focus = Some(item);
        self.pending_reveal = Some(item);
        Ok(())
    }

    pub(super) fn float(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.bound_item(surface).ok_or(HostError::Dock)?;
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

    pub(super) fn dock_back(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.bound_item(surface).ok_or(HostError::Dock)?;
        let loc = self.dock.item_location(item).ok_or(HostError::Dock)?;
        if loc.surface != DOCK_SURFACE {
            if let Some(anchor) = self.main_anchor_node(None) {
                self.dock.dock_back(loc.surface, anchor, DropZone::Center)?;
            } else {
                self.dock.recover_surface_to_primary(loc.surface)?;
            }
            self.dock.activate_item(item)?;
            self.pending_focus = Some(item);
            return Ok(());
        }
        let layout = self.dock.to_layout();
        let dock_surf = layout
            .surfaces
            .iter()
            .find(|s| s.id == DOCK_SURFACE)
            .ok_or(HostError::Dock)?;
        let Some(_floating) = dock_surf.floating.iter().find(|f| f.root.id == loc.root) else {
            return Err(HostError::Dock);
        };
        let anchor = self.main_anchor_node(Some(item));
        self.dock.remove_item(item)?;
        let _ = self.dock.drain_events();
        if let Some(node) = anchor {
            self.dock.add_item(item, node, DropZone::Center, None)?;
        } else {
            let mut next = self.dock.to_layout();
            let surf = next
                .surfaces
                .iter_mut()
                .find(|s| s.id == DOCK_SURFACE)
                .ok_or(HostError::Dock)?;
            surf.main = Some(DockRoot::new(
                RootId::const_new::<1>(),
                DockNode::tabs([item]),
            ));
            self.dock.reset_layout(next)?;
        }
        let _ = self.dock.activate_item(item);
        self.pending_focus = Some(item);
        Ok(())
    }

    pub(super) fn record_close_outcome(&mut self, outcome: CloseOutcome) {
        match outcome {
            CloseOutcome::Pending(plan) => self.pending_closes.push(plan),
            CloseOutcome::Closed { items } => {
                for item in items {
                    self.closing.insert(self.surface(item));
                }
            }
            CloseOutcome::Vetoed => {}
        }
    }

    pub(super) fn request_close(&mut self, surface: SurfaceId) -> Result<(), HostError> {
        let item = self.bound_item(surface).ok_or(HostError::Dock)?;
        self.request_close_scope(CloseScope::Item(item))
    }

    pub(super) fn request_close_scope(&mut self, scope: CloseScope) -> Result<(), HostError> {
        let outcome = self.dock.request_close(scope)?;
        self.record_close_outcome(outcome);
        Ok(())
    }

    pub(super) fn resolve_close_plan(&mut self, request: CloseRequestId, decision: CloseDecision) {
        let decision = match decision {
            CloseDecision::Allow => dockspace::CloseDecision::Approve,
            CloseDecision::Cancel => dockspace::CloseDecision::Veto,
            CloseDecision::Defer => return,
        };
        if let CloseResolution::Completed { closed_items, .. } =
            self.dock.resolve_close_plan(request, decision)
        {
            for item in closed_items {
                self.closing.insert(self.surface(item));
            }
        }
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn prepare(
        &mut self,
        app: &impl HostApp,
        text: &mut TextLayoutCache,
        size: [f32; 2],
        scale: f32,
    ) -> Result<SolvedSurface, HostError> {
        let bounds = LogicalRect::new(0.0, 0.0, f64::from(size[0]), f64::from(size[1]))
            .map_err(|_| HostError::Dock)?;
        let metrics = dock_metrics();
        for item in self.dock.all_items() {
            if self.is_primary_item(item) {
                self.titles
                    .set_title(item, app.pane_title(self.surface(item)).unwrap_or("Pane"));
            }
        }
        let mut measurer =
            TabLabelMeasurer::new(text, &mut self.titles, chrome_text_style(), scale);
        let mut solved = self.chrome.solve(
            &self.dock,
            DOCK_SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &metrics,
            &mut measurer,
        )?;
        if let Some(item) = self.pending_reveal.take() {
            let key = TabKey::Item(item);
            let revealed = solved
                .layout()
                .all_tabs()
                .find(|tabs| tabs.members.iter().any(|member| member.key == key))
                .and_then(|tabs| {
                    let strip = solved.strip(tabs.node)?;
                    Some(self.chrome.ensure_tab_visible(tabs.node, key, strip))
                })
                .unwrap_or(false);
            if revealed {
                solved = self.chrome.solve(
                    &self.dock,
                    DOCK_SURFACE,
                    bounds,
                    LayoutDirection::Ltr,
                    &metrics,
                    &mut measurer,
                )?;
            }
        }
        Ok(solved)
    }

    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn commit_presentation(
        &mut self,
        surface: SolvedSurface,
        mapping: SurfaceMapping,
    ) -> Result<(), HostError> {
        // Dock gestures use the bounds of the frame the user can interact with.
        let layout = surface.layout();
        self.dock.solve_frame(
            layout.surface,
            layout.bounds,
            layout.direction,
            &dock_metrics(),
        )?;
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        let epoch = self.presentation_epoch;
        let scale_changed = self
            .presented
            .as_ref()
            .is_some_and(|frame| frame.mapping.scale() != mapping.scale());
        for &placement in surface.panes() {
            let pane = self
                .pane_presentations
                .entry(placement.item)
                .or_insert(PanePresentation {
                    placement,
                    generation: epoch,
                    last_seen: epoch,
                });
            if scale_changed || pane.placement != placement {
                pane.placement = placement;
                pane.generation = epoch;
            }
            pane.last_seen = epoch;
        }
        self.pane_presentations
            .retain(|_, pane| pane.last_seen == epoch);
        self.presented = Some(DockPresentation { surface, mapping });
        Ok(())
    }

    pub(super) fn pane_presentation(&self, pane: PanePlacement) -> Option<u64> {
        Some(self.pane_presentations.get(&pane.item)?.generation)
    }
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
pub(super) fn chrome_text_style() -> ResolvedTextStyle<'static> {
    static STYLE: std::sync::LazyLock<fret_core::text::TextStyle> =
        std::sync::LazyLock::new(Default::default);
    ResolvedTextStyle {
        font_size: 13.0,
        ..STYLE.resolve(fret_core::layout::Direction::Ltr, None, 16.0)
    }
}

impl HostSession {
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
        let text = std::str::from_utf8(json).map_err(|_| HostError::Dock)?;
        let document = DockDocument::from_json(text)?;
        let mut keys = ItemKeyMap::new();
        let mut recognized: HashMap<ExternalKey, SurfaceId> = HashMap::new();
        let surfaces = &self.surfaces;
        let (layout, report) =
            document.into_layout_with_policy(&mut keys, UnknownKeyPolicy::KeepVisible, |key| {
                let Some(surface) =
                    panel_id(key.as_str()).filter(|surface| surfaces.contains_key(surface))
                else {
                    return false;
                };
                recognized.insert(key.clone(), surface);
                true
            })?;
        if !report.unknown_keys.is_empty() {
            return Err(HostError::Dock);
        }
        let bindings: HashMap<_, _> = keys
            .iter()
            .filter_map(|(item, key)| Some((item, *recognized.get(key)?)))
            .collect();
        let dock = Dockspace::from_layout(layout, policy())?;
        self.install_dock(DockContainer::new(dock, Some(keys), bindings)?)
    }

    fn install_dock(&mut self, dock: DockContainer) -> Result<(), HostError> {
        if !self.windows.is_empty()
            || dock
                .dock
                .all_items()
                .into_iter()
                .any(|item| !self.surfaces.contains_key(&dock.surface(item)))
        {
            return Err(HostError::Dock);
        }
        self.dock = Some(Box::new(dock));
        Ok(())
    }

    /// Saves the upstream layout document, including its stable external pane keys.
    pub fn snapshot_workspace(&mut self) -> Result<Vec<u8>, HostError> {
        let dock = self.dock.as_ref().ok_or(HostError::Dock)?;
        let keys = dock.keys.as_ref().ok_or(HostError::Dock)?;
        let document = dock.dock.save_document(keys, None)?;
        Ok(document.to_json_pretty()?.into_bytes())
    }

    pub(super) fn window_for_surface(&self, surface: SurfaceId) -> Option<HostWindowId> {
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

    pub(super) fn window_surfaces(&self, id: HostWindowId) -> Vec<SurfaceId> {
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

    pub(super) fn window_tabs(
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DockChromeAction {
    ActivateTab {
        tabs_node: dockspace::NodeId,
        key: TabKey,
    },
    CloseTab {
        key: TabKey,
    },
    ToggleOverflow {
        tabs_node: dockspace::NodeId,
    },
}

#[derive(Default)]
pub(super) struct DockAccessibility {
    pub(super) active: bool,
    pub(super) next_scroll_update: Option<Instant>,
    projection_dirty: bool,
    modal_scope: DockModalScope,
    window_nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
    focus: Option<(accesskit::NodeId, accesskit::TreeId)>,
    chrome_actions: HashMap<accesskit::NodeId, DockChromeAction>,
    pub(super) panes: HashMap<SurfaceId, PaneAccessibility>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DockModalScope {
    #[default]
    Open,
    Pane(SurfaceId),
    Blocked,
}

impl DockModalScope {
    pub(super) fn blocks(self, target: Option<SurfaceId>) -> bool {
        match self {
            Self::Open => false,
            Self::Pane(allowed) => target != Some(allowed),
            Self::Blocked => true,
        }
    }
}

fn dock_chrome_node_id(
    kind: u64,
    tabs_node: dockspace::NodeId,
    key: Option<TabKey>,
) -> accesskit::NodeId {
    const CHROME_TAG: u64 = 1u64 << 62;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, value: u64| {
        for byte in value.to_le_bytes() {
            *h ^= u64::from(byte);
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&mut hash, tabs_node.get());
    if let Some(key) = key {
        match key {
            TabKey::Item(item) => {
                mix(&mut hash, 1);
                mix(&mut hash, item.get());
            }
            TabKey::Layout(node) => {
                mix(&mut hash, 2);
                mix(&mut hash, node.get());
            }
        }
    }
    let payload = hash & ((1u64 << 54) - 1);
    accesskit::NodeId(CHROME_TAG | ((kind & 0x7) << 56) | payload)
}

fn dock_rect(rect: LogicalRect, mapping: SurfaceMapping) -> accesskit::Rect {
    let [x0, y0] = mapping
        .physical_point([rect.x() as f32, rect.y() as f32])
        .map(f64::from);
    let [x1, y1] = mapping
        .physical_point([
            (rect.x() + rect.width()) as f32,
            (rect.y() + rect.height()) as f32,
        ])
        .map(f64::from);
    accesskit::Rect::new(x0, y0, x1, y1)
}

pub(super) struct PaneAccessibility {
    pub(super) bridge: crate::a11y::Accessibility,
    sampled_at: Option<Instant>,
    published_tree: Option<accesskit::TreeId>,
}

pub(super) struct DockA11yChrome<'a> {
    pub(super) surface: &'a SolvedSurface,
    pub(super) dock: &'a Dockspace,
    pub(super) bindings: &'a HashMap<ItemId, SurfaceId>,
}

impl DockAccessibility {
    pub(super) fn set_active(&mut self, active: bool) {
        *self = Self {
            active,
            projection_dirty: active,
            modal_scope: self.modal_scope,
            ..Default::default()
        };
    }

    pub(super) fn set_modal_scope(&mut self, scope: DockModalScope) -> bool {
        let changed = self.active && self.modal_scope != scope;
        self.modal_scope = scope;
        self.projection_dirty |= changed;
        changed
    }

    pub(super) fn needs_publish(&self) -> bool {
        self.active && (self.projection_dirty || self.next_scroll_update.is_some())
    }

    pub(super) fn chrome_action(&self, node: accesskit::NodeId) -> Option<DockChromeAction> {
        self.chrome_actions.get(&node).copied()
    }

    #[cfg(test)]
    pub(super) fn published_chrome_node(
        &self,
        action: DockChromeAction,
    ) -> Option<accesskit::NodeId> {
        self.chrome_actions
            .iter()
            .find_map(|(&node, &published)| (published == action).then_some(node))
    }

    #[cfg(test)]
    pub(super) fn publish(
        &mut self,
        panes: &[(SurfaceId, PanePlacement)],
        focused: Option<SurfaceId>,
        mapping: SurfaceMapping,
        context: (
            &mut super::Surfaces,
            &mut TextLayoutCache,
            &mut impl HostApp,
        ),
        now: Instant,
        deliver: impl FnMut(accesskit::TreeUpdate),
    ) {
        self.publish_with_chrome(
            (panes, None, |_| true),
            focused,
            mapping,
            context,
            now,
            deliver,
        );
    }

    pub(super) fn publish_with_chrome(
        &mut self,
        (panes, chrome, ready): (
            &[(SurfaceId, PanePlacement)],
            Option<DockA11yChrome<'_>>,
            impl Fn(SurfaceId) -> bool,
        ),
        focused: Option<SurfaceId>,
        mapping: SurfaceMapping,
        (surfaces, text, app): (
            &mut super::Surfaces,
            &mut TextLayoutCache,
            &mut impl HostApp,
        ),
        now: Instant,
        mut deliver: impl FnMut(accesskit::TreeUpdate),
    ) {
        use accesskit::{Action, Affine, Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate};
        self.next_scroll_update = None;
        if !self.active {
            return;
        }
        let root_id = NodeId(u64::MAX);
        let scope = self.modal_scope;
        let visible: HashSet<_> = panes.iter().map(|(surface, _)| *surface).collect();
        self.panes
            .retain(|surface, _| visible.contains(surface) && !scope.blocks(Some(*surface)));
        self.chrome_actions.clear();
        let mut nodes = Vec::new();
        let mut children = Vec::new();
        let mut subtree_updates = Vec::new();
        let mut focus = None;
        let scale = f64::from(mapping.scale());

        // Publish native Dock tab strips (including overflowed tabs, close actions, and overflow trigger).
        if let Some(DockA11yChrome {
            surface: dock_surface,
            dock,
            bindings,
        }) = chrome.filter(|_| !scope.blocks(None))
        {
            for solved_tabs in dock_surface.layout().all_tabs() {
                let Some(strip) = dock_surface.strip(solved_tabs.node) else {
                    continue;
                };
                let Some(header) = solved_tabs.header_bounds else {
                    continue;
                };
                let list_id = dock_chrome_node_id(1, solved_tabs.node, None);
                let mut list_children = Vec::new();
                for member in &solved_tabs.members {
                    let title = match member.key {
                        TabKey::Item(item) => {
                            let surface = bindings
                                .get(&item)
                                .copied()
                                .unwrap_or(SurfaceId(item.get()));
                            app.pane_title(surface).unwrap_or("Pane")
                        }
                        TabKey::Layout(_) => member.layout_title.as_deref().unwrap_or("Group"),
                    };
                    let tab_id = dock_chrome_node_id(2, solved_tabs.node, Some(member.key));
                    let visible_tab = strip.tabs.iter().find(|entry| entry.key == member.key);
                    let bounds = visible_tab
                        .map(|entry| entry.visible_bounds)
                        .filter(|rect| rect.width() > 0.0 && rect.height() > 0.0)
                        .or(strip.overflow_menu)
                        .unwrap_or(header);
                    let mut tab = Node::new(Role::Tab);
                    tab.set_label(title);
                    tab.set_selected(member.selected);
                    tab.set_bounds(dock_rect(bounds, mapping));
                    tab.add_action(Action::Click);
                    tab.add_action(Action::Focus);
                    let closable = match member.key {
                        TabKey::Item(item) => {
                            dock.policy().effective_close(item) != ClosePolicy::Disabled
                        }
                        TabKey::Layout(node) => {
                            let items = dock.items_in_node(node);
                            !items.is_empty()
                                && items.iter().all(|&item| {
                                    dock.policy().effective_close(item) != ClosePolicy::Disabled
                                })
                        }
                    };
                    if closable {
                        let close_id = dock_chrome_node_id(3, solved_tabs.node, Some(member.key));
                        let close_bounds = visible_tab
                            .and_then(|entry| entry.close_bounds)
                            .unwrap_or(bounds);
                        let mut close = Node::new(Role::Button);
                        close.set_label(format!("Close {title}"));
                        close.set_bounds(dock_rect(close_bounds, mapping));
                        close.add_action(Action::Click);
                        tab.set_children(vec![close_id]);
                        self.chrome_actions
                            .insert(close_id, DockChromeAction::CloseTab { key: member.key });
                        nodes.push((close_id, close));
                    }
                    self.chrome_actions.insert(
                        tab_id,
                        DockChromeAction::ActivateTab {
                            tabs_node: solved_tabs.node,
                            key: member.key,
                        },
                    );
                    list_children.push(tab_id);
                    nodes.push((tab_id, tab));
                }
                if let Some(overflow_rect) = strip.overflow_menu {
                    let overflow_id = dock_chrome_node_id(4, solved_tabs.node, None);
                    let mut overflow = Node::new(Role::Button);
                    overflow.set_label("More tabs");
                    overflow.set_expanded(
                        dock_surface
                            .popup()
                            .is_some_and(|popup| popup.tabs_node == solved_tabs.node),
                    );
                    overflow.set_bounds(dock_rect(overflow_rect, mapping));
                    overflow.add_action(Action::Click);
                    self.chrome_actions.insert(
                        overflow_id,
                        DockChromeAction::ToggleOverflow {
                            tabs_node: solved_tabs.node,
                        },
                    );
                    list_children.push(overflow_id);
                    nodes.push((overflow_id, overflow));
                }
                let mut list = Node::new(Role::TabList);
                list.set_bounds(dock_rect(header, mapping));
                list.set_children(list_children);
                children.push(list_id);
                nodes.push((list_id, list));
            }
        }
        for &(surface, pane) in panes {
            if scope.blocks(Some(surface)) {
                continue;
            }
            let Some((ui, _)) = surfaces.get_mut(&surface) else {
                continue;
            };
            let ready = ready(surface);
            let published_tree = if ready {
                ui.tree_id
            } else if let Some(tree) = self
                .panes
                .get(&surface)
                .and_then(|pane| pane.published_tree)
            {
                tree
            } else {
                continue;
            };
            let graft_id = NodeId(surface.0);
            let mut graft = Node::new(Role::GenericContainer);
            graft.set_tree_id(published_tree);
            let origin = [pane.layout_bounds.x, pane.layout_bounds.y];
            let Some(clip) = pane.clip.intersection(pane.layout_bounds) else {
                continue;
            };
            let clip = clip.translated([-origin[0], -origin[1]]);
            graft.set_bounds(accesskit::Rect::new(
                f64::from(clip.x),
                f64::from(clip.y),
                f64::from(clip.x + clip.width),
                f64::from(clip.y + clip.height),
            ));
            graft.set_clips_children();
            let [x, y] = mapping.physical_point(origin).map(f64::from);
            graft.set_transform(Affine::new([scale, 0.0, 0.0, scale, x, y]));
            children.push(graft_id);
            nodes.push((graft_id, graft));
            if focused == Some(surface) {
                focus = Some((graft_id, published_tree));
            }
            if !ready {
                continue;
            }
            let a11y = self.panes.entry(surface).or_insert_with(|| {
                let mut bridge = crate::a11y::Accessibility::default();
                bridge.set_active(true);
                PaneAccessibility {
                    bridge,
                    sampled_at: None,
                    published_tree: None,
                }
            });
            app.publish_virtual_viewports(surface, ui, &mut a11y.bridge);
            let frame = sample_accessibility_scroll(ui, &mut a11y.sampled_at, now);
            subtree_updates.extend(
                a11y.bridge
                    .update_with_scroll(
                        &ui.tree,
                        ui.root,
                        text,
                        crate::a11y::GraftTarget {
                            tree_id: ui.tree_id,
                            scale,
                        },
                        frame,
                    )
                    .into_iter()
                    .filter(|update| update.tree_id == ui.tree_id),
            );
            self.next_scroll_update = self
                .next_scroll_update
                .into_iter()
                .chain(a11y.bridge.next_scroll_update_after().map(|dt| now + dt))
                .min();
            a11y.published_tree = Some(ui.tree_id);
        }
        let mut root = Node::new(Role::Window);
        root.set_children(children);
        nodes.push((root_id, root));
        if self.window_nodes != nodes {
            let initial = self.window_nodes.is_empty();
            self.focus = self.focus.filter(|(id, tree)| {
                nodes
                    .iter()
                    .any(|(node_id, node)| id == node_id && node.tree_id() == Some(*tree))
            });
            deliver(TreeUpdate {
                nodes: nodes.clone(),
                tree: initial.then(|| TreeInfo::new(root_id)),
                tree_id: TreeId::ROOT,
                focus: self.focus.map_or(root_id, |(id, _)| id),
            });
            self.window_nodes = nodes;
        }
        for update in subtree_updates {
            deliver(update);
        }
        if focus != self.focus {
            self.focus = focus;
            deliver(TreeUpdate {
                nodes: Vec::new(),
                tree: None,
                tree_id: TreeId::ROOT,
                focus: focus.map_or(root_id, |(id, _)| id),
            });
        }
        self.projection_dirty = false;
    }
}
