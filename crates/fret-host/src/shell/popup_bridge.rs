//! Declarative host-side bridge between chrome/dock menu bars and cross-window or
//! window-overlay popup presentations.

use std::collections::BTreeMap;

use fret_base::{ControlEvent, ControlInput, ControlKind, PartId};
use fret_core::behaviors::{
    Layer, LayerKind, OpenPresentation, OpeningId, OutsidePressPolicy, Placement, PlacementAlign,
    PlacementSide, PlacementTarget, PresentationUpdate,
};
use fret_core::value::UiValue;
use fret_core::{ChangeSource, NodeId, OccupantId, SeatId, UiTree};
use fret_render::Rect;
use winit::event_loop::ActiveEventLoop;

use super::docking::native_dock::client_bounds;
use super::driver::Driver;
use super::popup::{NativePopup, NativePopupPolicy, PopupOpening, popup_opener};
use super::window::PlatformWindowSeam;
use super::{HostApp, HostCommand, HostError, HostSession, HostedSurface};
use crate::{HostWindowId, SurfaceId};

/// Selects how an anchored host menu is presented when global desktop positioning
/// is available or unavailable.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MenuPopupFallback {
    /// Promote to a cross-window [`NativePopup`] when global desktop positioning is
    /// available; otherwise fall back to the window's overlay portal or an optional
    /// in-tree fallback root.
    #[default]
    Auto,
    /// Always present unclipped inside the window-level overlay portal without
    /// creating a separate OS popup window.
    WindowOverlay,
    /// Require cross-window [`NativePopup`] positioning and fail with
    /// [`HostError::PopupUnavailable`] if unavailable.
    NativeOnly,
}

/// Declarative request to present a menu anchored to a node on any hosted surface,
/// including fixed-height window chrome bars and docked panes.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchoredMenuPopup {
    owner: HostWindowId,
    anchor_surface: SurfaceId,
    anchor: NodeId,
    popup_surface: SurfaceId,
    placement: Placement,
    policy: NativePopupPolicy,
    fallback: MenuPopupFallback,
    working_area: Option<Rect>,
    overlay_surface: Option<SurfaceId>,
    overlay_content_root: Option<NodeId>,
    fallback_root: Option<NodeId>,
}

impl AnchoredMenuPopup {
    /// Creates an anchored menu request owned by [`HostWindowId::PRIMARY`] using
    /// bottom-start placement, [`NativePopupPolicy::Menu`], and [`MenuPopupFallback::Auto`].
    pub fn new(anchor_surface: SurfaceId, anchor: NodeId, popup_surface: SurfaceId) -> Self {
        Self {
            owner: HostWindowId::PRIMARY,
            anchor_surface,
            anchor,
            popup_surface,
            placement: Placement::default(),
            policy: NativePopupPolicy::Menu,
            fallback: MenuPopupFallback::Auto,
            working_area: None,
            overlay_surface: None,
            overlay_content_root: None,
            fallback_root: None,
        }
    }

    /// Sets the owning host window.
    #[must_use]
    pub fn with_owner(mut self, owner: HostWindowId) -> Self {
        self.owner = owner;
        self
    }

    /// Sets the preferred placement relative to the anchor rectangle.
    #[must_use]
    pub fn with_placement(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Sets the activation and light-dismissal policy.
    #[must_use]
    pub fn with_policy(mut self, policy: NativePopupPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Sets how fallback presentation behaves when native positioning is unavailable.
    #[must_use]
    pub fn with_fallback(mut self, fallback: MenuPopupFallback) -> Self {
        self.fallback = fallback;
        self
    }

    /// Overrides the monitor work area in physical coordinates for native popups.
    #[must_use]
    pub fn with_working_area(mut self, working_area: Option<Rect>) -> Self {
        self.working_area = working_area;
        self
    }

    /// Overrides the window-level overlay portal surface used for overlay fallback.
    /// When omitted, [`HostSession::overlay_surface`] is consulted.
    #[must_use]
    pub fn with_overlay_surface(mut self, overlay_surface: SurfaceId) -> Self {
        self.overlay_surface = Some(overlay_surface);
        self
    }

    /// Sets the explicit content root node inside the window overlay surface.
    ///
    /// The content root must be a distinct node from the overlay surface's own root
    /// and must be detached (`parent == None`) or already parked as a layer root.
    /// When omitted, the default root registered via [`HostSession::park_overlay_menu_root`]
    /// is used.
    #[must_use]
    pub fn with_overlay_content_root(mut self, content_root: NodeId) -> Self {
        self.overlay_content_root = Some(content_root);
        self
    }

    /// Sets an optional in-tree fallback root inside the active owner surface for
    /// [`MenuPopupFallback::Auto`] when neither native popups nor a window overlay
    /// portal are configured.
    #[must_use]
    pub fn with_fallback_root(mut self, fallback_root: NodeId) -> Self {
        self.fallback_root = Some(fallback_root);
        self
    }

    /// Returns the owning host window.
    pub fn owner(&self) -> HostWindowId {
        self.owner
    }

    /// Returns the surface containing the invoking anchor node.
    pub fn anchor_surface(&self) -> SurfaceId {
        self.anchor_surface
    }

    /// Returns the invoking anchor node inside [`Self::anchor_surface`].
    pub fn anchor(&self) -> NodeId {
        self.anchor
    }

    /// Returns the logical surface identifying this menu popup.
    pub fn popup_surface(&self) -> SurfaceId {
        self.popup_surface
    }

    /// Returns the preferred placement relative to the anchor.
    pub fn placement(&self) -> Placement {
        self.placement
    }

    /// Returns the activation and dismissal policy.
    pub fn policy(&self) -> NativePopupPolicy {
        self.policy
    }

    /// Returns the configured presentation fallback strategy.
    pub fn fallback(&self) -> MenuPopupFallback {
        self.fallback
    }

    /// Returns the optional monitor work-area override for native positioning.
    pub fn working_area(&self) -> Option<Rect> {
        self.working_area
    }

    /// Returns the explicit window overlay surface override, if set.
    pub fn overlay_surface(&self) -> Option<SurfaceId> {
        self.overlay_surface
    }

    /// Returns the explicit content root inside the window overlay surface, if set.
    pub fn overlay_content_root(&self) -> Option<NodeId> {
        self.overlay_content_root
    }

    /// Returns the optional in-tree fallback root, if set.
    pub fn fallback_root(&self) -> Option<NodeId> {
        self.fallback_root
    }

    pub(super) fn to_native_popup(&self) -> NativePopup {
        NativePopup {
            owner: self.owner,
            surface: self.popup_surface,
            anchor: self.anchor,
            placement: self.placement,
            working_area: self.working_area,
            fallback_root: self.fallback_root.unwrap_or_default(),
        }
    }
}

/// Identifies how an anchored menu was presented by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuPopupPresentation {
    /// Presented in an independent borderless OS popup window.
    Native(PopupOpening),
    /// Presented unclipped as a positioned layer in the window-level overlay portal.
    WindowOverlay {
        /// Overlay portal surface presenting the layer.
        overlay_surface: SurfaceId,
        /// Live layer opening credential on `overlay_surface`.
        opening: OpeningId,
    },
    /// Presented as an in-tree fallback layer on the owner's active surface.
    InTree(PopupOpening),
}

/// Snapshot of the currently active menu coordinated by [`MenuPopupBridge`].
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveMenuBarPopup {
    menu_key: Option<String>,
    anchor_surface: SurfaceId,
    anchor: NodeId,
    popup_surface: SurfaceId,
    anchor_rect_in_window: Rect,
    placement: Placement,
}

impl ActiveMenuBarPopup {
    /// Returns the logical menu key if the popup was resolved through a keyed registration.
    pub fn menu_key(&self) -> Option<&str> {
        self.menu_key.as_deref()
    }

    /// Returns the surface containing the trigger anchor.
    pub fn anchor_surface(&self) -> SurfaceId {
        self.anchor_surface
    }

    /// Returns the trigger node that opened this menu.
    pub fn anchor(&self) -> NodeId {
        self.anchor
    }

    /// Returns the popup surface presented for this menu.
    pub fn popup_surface(&self) -> SurfaceId {
        self.popup_surface
    }

    /// Returns the trigger's resolved window-space rectangle in logical pixels.
    pub fn anchor_rect_in_window(&self) -> Rect {
        self.anchor_rect_in_window
    }

    /// Returns the placement used to position this menu.
    pub fn placement(&self) -> Placement {
        self.placement
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RegisteredMenu {
    popup_surface: SurfaceId,
    overlay_content_root: Option<NodeId>,
}

/// Stateful host-side bridge linking a menu bar surface (such as `studio::MenuBar`)
/// to cross-window native popups and window-level overlay portal fallbacks.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuPopupBridge {
    bar_surface: SurfaceId,
    owner: HostWindowId,
    overlay_surface: Option<SurfaceId>,
    fallback: MenuPopupFallback,
    policy: NativePopupPolicy,
    placement: Placement,
    menus: BTreeMap<String, RegisteredMenu>,
    anchor_menus: BTreeMap<NodeId, RegisteredMenu>,
    active: Option<ActiveMenuBarPopup>,
    active_epoch: u64,
    handed_off_menu: Option<NodeId>,
    pending_handed_off_closes: Vec<NodeId>,
}

impl MenuPopupBridge {
    /// Creates a bridge for a menu bar surface hosted on [`HostWindowId::PRIMARY`].
    pub fn new(bar_surface: SurfaceId) -> Self {
        Self {
            bar_surface,
            owner: HostWindowId::PRIMARY,
            overlay_surface: None,
            fallback: MenuPopupFallback::Auto,
            policy: NativePopupPolicy::Menu,
            placement: Placement::default(),
            menus: BTreeMap::new(),
            anchor_menus: BTreeMap::new(),
            active: None,
            active_epoch: 0,
            handed_off_menu: None,
            pending_handed_off_closes: Vec::new(),
        }
    }

    /// Sets the owning host window for promoted popups.
    #[must_use]
    pub fn with_owner(mut self, owner: HostWindowId) -> Self {
        self.owner = owner;
        self
    }

    /// Sets an explicit overlay portal surface for overlay-based fallback.
    #[must_use]
    pub fn with_overlay_surface(mut self, overlay_surface: SurfaceId) -> Self {
        self.overlay_surface = Some(overlay_surface);
        self
    }

    /// Sets the presentation fallback strategy.
    #[must_use]
    pub fn with_fallback(mut self, fallback: MenuPopupFallback) -> Self {
        self.fallback = fallback;
        self
    }

    /// Sets the activation and light-dismissal policy.
    #[must_use]
    pub fn with_policy(mut self, policy: NativePopupPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Sets the preferred menu placement relative to each trigger.
    #[must_use]
    pub fn with_placement(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Registers a menu popup surface for triggers matching `menu_key`.
    pub fn register_menu(
        &mut self,
        menu_key: impl Into<String>,
        popup_surface: SurfaceId,
    ) -> &mut Self {
        self.menus.insert(
            menu_key.into(),
            RegisteredMenu {
                popup_surface,
                overlay_content_root: None,
            },
        );
        self
    }

    /// Registers a menu popup surface and explicit overlay content root for triggers
    /// matching `menu_key`.
    pub fn register_menu_with_overlay_root(
        &mut self,
        menu_key: impl Into<String>,
        popup_surface: SurfaceId,
        overlay_content_root: NodeId,
    ) -> &mut Self {
        self.menus.insert(
            menu_key.into(),
            RegisteredMenu {
                popup_surface,
                overlay_content_root: Some(overlay_content_root),
            },
        );
        self
    }

    /// Removes a keyed menu registration and reports whether one existed.
    pub fn unregister_menu(&mut self, menu_key: &str) -> bool {
        self.menus.remove(menu_key).is_some()
    }

    /// Registers a menu popup surface directly for an explicit trigger node ID.
    pub fn register_anchor_menu(&mut self, anchor: NodeId, popup_surface: SurfaceId) -> &mut Self {
        self.anchor_menus.insert(
            anchor,
            RegisteredMenu {
                popup_surface,
                overlay_content_root: None,
            },
        );
        self
    }

    /// Registers a menu popup surface and explicit overlay content root for a trigger node ID.
    pub fn register_anchor_menu_with_overlay_root(
        &mut self,
        anchor: NodeId,
        popup_surface: SurfaceId,
        overlay_content_root: NodeId,
    ) -> &mut Self {
        self.anchor_menus.insert(
            anchor,
            RegisteredMenu {
                popup_surface,
                overlay_content_root: Some(overlay_content_root),
            },
        );
        self
    }

    /// Removes a node-anchored menu registration and reports whether one existed.
    pub fn unregister_anchor_menu(&mut self, anchor: NodeId) -> bool {
        self.anchor_menus.remove(&anchor).is_some()
    }

    /// Returns the bridged menu bar surface.
    pub fn bar_surface(&self) -> SurfaceId {
        self.bar_surface
    }

    /// Returns the owning host window.
    pub fn owner(&self) -> HostWindowId {
        self.owner
    }

    /// Returns the currently active menu popup, if any.
    pub fn active(&self) -> Option<&ActiveMenuBarPopup> {
        self.active.as_ref()
    }

    /// Reports whether the bridge currently tracks an open menu popup.
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Clears tracked active state if `popup_surface` failed to open on the host.
    pub fn acknowledge_open_failed(&mut self, popup_surface: SurfaceId) -> bool {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.popup_surface == popup_surface)
        {
            self.active = None;
            if let Some(menu_root) = self.handed_off_menu.take() {
                self.pending_handed_off_closes.push(menu_root);
            }
            true
        } else {
            false
        }
    }

    /// Resolves `menu_key` inside the bar surface, validates modal fences and anchor
    /// geometry, replaces any previously open menu, and returns the host commands to execute.
    pub fn open_menu_by_key(
        &mut self,
        session: &HostSession,
        menu_key: &str,
    ) -> Result<Vec<HostCommand>, HostError> {
        let entry = self
            .menus
            .get(menu_key)
            .copied()
            .ok_or(HostError::PopupUnavailable)?;
        let bar_ui = session
            .surface(self.bar_surface)
            .ok_or(HostError::MissingSurface(self.bar_surface))?;
        let anchor = find_trigger_for_key(bar_ui, menu_key).ok_or(HostError::PopupUnavailable)?;
        self.open_menu_for_anchor(
            session,
            Some(menu_key.to_owned()),
            anchor,
            entry.popup_surface,
            entry.overlay_content_root,
        )
    }

    /// Opens a menu for a specific trigger node on the bar surface, atomically emitting
    /// a close command for any previously active menu.
    pub fn open_menu_for_anchor(
        &mut self,
        session: &HostSession,
        menu_key: Option<String>,
        anchor: NodeId,
        popup_surface: SurfaceId,
        overlay_content_root: Option<NodeId>,
    ) -> Result<Vec<HostCommand>, HostError> {
        if session.menu_modal_blocks(self.owner, self.bar_surface, Some(anchor)) {
            return Err(HostError::PopupUnavailable);
        }
        let anchor_rect = session
            .surface_node_window_rect(self.owner, self.bar_surface, anchor)
            .ok_or(HostError::PopupUnavailable)?;
        let mut request = AnchoredMenuPopup::new(self.bar_surface, anchor, popup_surface)
            .with_owner(self.owner)
            .with_placement(self.placement)
            .with_policy(self.policy)
            .with_fallback(self.fallback);
        if let Some(overlay) = self.overlay_surface {
            request = request.with_overlay_surface(overlay);
        }
        if let Some(content_root) = overlay_content_root {
            request = request.with_overlay_content_root(content_root);
        }
        let mut commands = Vec::with_capacity(2);
        if let Some(previous) = self.active.take() {
            if let Some(menu_root) = self.handed_off_menu.take() {
                self.pending_handed_off_closes.push(menu_root);
            }
            commands.push(HostCommand::CloseAnchoredMenu(previous.popup_surface));
        }
        self.active = Some(ActiveMenuBarPopup {
            menu_key,
            anchor_surface: self.bar_surface,
            anchor,
            popup_surface,
            anchor_rect_in_window: anchor_rect,
            placement: self.placement,
        });
        self.active_epoch = session.menu_popup_epoch();
        commands.push(HostCommand::OpenAnchoredMenu(request));
        Ok(commands)
    }

    /// Clears the active menu, restores focus to its trigger when permitted by modal
    /// fences, and returns the close command.
    pub fn dismiss(&mut self, session: &mut HostSession) -> Vec<HostCommand> {
        self.flush_pending_handed_off_closes(session);
        let Some(active) = self.active.take() else {
            return Vec::new();
        };
        if let Some(menu_root) = self.handed_off_menu.take()
            && let Some(bar_ui) = session.surface_mut(self.bar_surface)
        {
            commit_handed_off_menu_close(bar_ui, menu_root);
        }
        if session.surface_has_committed_placement(self.owner, active.anchor_surface)
            && !session.menu_modal_blocks(self.owner, active.anchor_surface, Some(active.anchor))
            && let Some(ui) = session.surface_mut(active.anchor_surface)
        {
            let _ = ui.tree.set_focus_in(ui.root, active.anchor);
        }
        vec![HostCommand::CloseAnchoredMenu(active.popup_surface)]
    }

    /// Inspects the bar surface for an open `LayerKind::Menu` layer opened by
    /// `studio::MenuBar` or headless `Menu` controllers and promotes it to a host
    /// popup or window overlay portal.
    ///
    /// When a modal fence blocks the bar surface, promotion is refused and any
    /// previously active non-modal menu is closed. When a previously promoted menu
    /// has been dismissed by the host, active state is cleared and a close command
    /// is returned.
    pub fn sync_from_menu_bar(
        &mut self,
        session: &mut HostSession,
    ) -> Result<Vec<HostCommand>, HostError> {
        self.flush_pending_handed_off_closes(session);
        let bar_layer = {
            let bar_ui = session
                .surface(self.bar_surface)
                .ok_or(HostError::MissingSurface(self.bar_surface))?;
            bar_ui
                .tree
                .layers()
                .paint_order_in(bar_ui.root)
                .rfind(|layer| layer.kind == LayerKind::Menu)
        };
        if session.menu_modal_blocks(
            self.owner,
            self.bar_surface,
            bar_layer.and_then(|layer| layer.anchor),
        ) {
            if let Some(layer) = bar_layer
                && let Some(bar_ui) = session.surface_mut(self.bar_surface)
            {
                close_bar_menu_layer_commit(bar_ui, layer.root);
            }
            if let Some(previous) = self.active.take() {
                if let Some(menu_root) = self.handed_off_menu.take()
                    && let Some(bar_ui) = session.surface_mut(self.bar_surface)
                {
                    commit_handed_off_menu_close(bar_ui, menu_root);
                }
                return Ok(vec![HostCommand::CloseAnchoredMenu(previous.popup_surface)]);
            }
            return Ok(Vec::new());
        }
        if let Some(layer) = bar_layer
            && let Some(anchor) = layer.anchor
        {
            let matched = {
                let bar_ui = session
                    .surface(self.bar_surface)
                    .ok_or(HostError::MissingSurface(self.bar_surface))?;
                self.resolve_registered_for_anchor(bar_ui, anchor)
            };
            if let Some((menu_key, entry)) = matched {
                // Validate window-space bounds before handing off the clipped bar layer.
                let _ = session
                    .surface_node_window_rect(self.owner, self.bar_surface, anchor)
                    .ok_or(HostError::PopupUnavailable)?;
                let handed_off = session
                    .surface_mut(self.bar_surface)
                    .and_then(|bar_ui| handoff_bar_menu_layer(bar_ui, layer.root));
                let commands = self.open_menu_for_anchor(
                    session,
                    menu_key,
                    anchor,
                    entry.popup_surface,
                    entry.overlay_content_root,
                )?;
                self.handed_off_menu = handed_off;
                self.flush_pending_handed_off_closes(session);
                return Ok(commands);
            }
        }
        if let Some(active) = self.active.as_ref() {
            let popup_surface = active.popup_surface;
            let presented = session.is_menu_popup_presented(popup_surface);
            let handed_off_closed = self.handed_off_menu.is_some_and(|menu_root| {
                session.surface(self.bar_surface).is_some_and(|bar_ui| {
                    bar_ui
                        .controls
                        .control(menu_root)
                        .and_then(|id| bar_ui.controls.state(id))
                        .is_some_and(|state| state.accepted_value() == &UiValue::Bool(false))
                })
            });
            if (!presented && session.menu_popup_epoch() != self.active_epoch) || handed_off_closed
            {
                let closed = self.active.take();
                if let Some(menu_root) = self.handed_off_menu.take()
                    && !handed_off_closed
                    && let Some(bar_ui) = session.surface_mut(self.bar_surface)
                {
                    commit_handed_off_menu_close(bar_ui, menu_root);
                }
                return Ok(closed
                    .into_iter()
                    .map(|popup| HostCommand::CloseAnchoredMenu(popup.popup_surface))
                    .collect());
            }
        }
        Ok(Vec::new())
    }

    fn flush_pending_handed_off_closes(&mut self, session: &mut HostSession) {
        if self.pending_handed_off_closes.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_handed_off_closes);
        if let Some(bar_ui) = session.surface_mut(self.bar_surface) {
            for menu_root in pending {
                commit_handed_off_menu_close(bar_ui, menu_root);
            }
        }
    }

    fn resolve_registered_for_anchor(
        &self,
        bar_ui: &HostedSurface,
        anchor: NodeId,
    ) -> Option<(Option<String>, RegisteredMenu)> {
        if let Some(&entry) = self.anchor_menus.get(&anchor) {
            let key = self.match_registered_key(bar_ui, anchor);
            return Some((key, entry));
        }
        let key = self.match_registered_key(bar_ui, anchor)?;
        let entry = *self.menus.get(&key)?;
        Some((Some(key), entry))
    }

    fn match_registered_key(&self, bar_ui: &HostedSurface, anchor: NodeId) -> Option<String> {
        let mut exact = Vec::with_capacity(8);
        collect_node_keys(bar_ui, anchor, &mut exact);
        if let Some(owner) = bar_ui.controls.part_owner(anchor)
            && let Some(state) = bar_ui.controls.state(owner.control)
            && state.node() != anchor
        {
            collect_node_keys(bar_ui, state.node(), &mut exact);
        }
        if let Some(parent) = bar_ui.tree.parent(anchor) {
            collect_node_keys(bar_ui, parent, &mut exact);
        }
        for candidate in exact {
            if self.menus.contains_key(&candidate) {
                return Some(candidate);
            }
        }
        let mut labels = Vec::with_capacity(3);
        collect_node_labels(bar_ui, anchor, &mut labels);
        if let Some(owner) = bar_ui.controls.part_owner(anchor)
            && let Some(state) = bar_ui.controls.state(owner.control)
            && state.node() != anchor
        {
            collect_node_labels(bar_ui, state.node(), &mut labels);
        }
        if let Some(parent) = bar_ui.tree.parent(anchor) {
            collect_node_labels(bar_ui, parent, &mut labels);
        }
        labels
            .into_iter()
            .find(|candidate| self.menus.contains_key(candidate))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::session) struct OverlayMenuState {
    pub(super) owner: HostWindowId,
    pub(super) popup_surface: SurfaceId,
    pub(super) overlay_surface: SurfaceId,
    pub(super) content_root: NodeId,
    pub(super) opening: OpeningId,
    pub(super) anchor_surface: SurfaceId,
    pub(super) anchor: NodeId,
    pub(super) anchor_occupant: OccupantId,
    pub(super) anchor_opening: Option<u64>,
    pub(super) anchor_rect: Rect,
    pub(super) placement: Placement,
    pub(super) anchor_rtl: bool,
    pub(super) previous_active: Option<SurfaceId>,
    pub(super) policy: NativePopupPolicy,
}

impl OverlayMenuState {
    pub(super) fn is_live(&self, ui: &HostedSurface) -> bool {
        ui.tree.opening_id(self.content_root) == Some(self.opening)
            && ui.tree.layer_surface(self.content_root) == Some(ui.root)
    }
}

impl HostSession {
    /// Parks `content_root` inside `overlay_surface` and registers it as the default
    /// menu root when [`AnchoredMenuPopup::with_overlay_content_root`] is omitted.
    pub fn park_overlay_menu_root(
        &mut self,
        overlay_surface: SurfaceId,
        content_root: NodeId,
    ) -> Result<(), HostError> {
        let (overlay_ui, _) = self
            .surfaces
            .get_mut(&overlay_surface)
            .ok_or(HostError::MissingSurface(overlay_surface))?;
        if content_root == overlay_ui.root
            || overlay_ui.tree.kind(content_root).is_none()
            || overlay_ui.tree.layers().contains(content_root)
        {
            return Err(HostError::PopupUnavailable);
        }
        if !overlay_ui.tree.layers().is_layer_root(content_root) {
            overlay_ui
                .tree
                .park_layer(content_root)
                .map_err(|_| HostError::PopupUnavailable)?;
        }
        self.parked_overlay_menu_roots
            .insert(overlay_surface, content_root);
        Ok(())
    }

    pub(super) fn menu_popup_epoch(&self) -> u64 {
        self.menu_popup_epoch
    }

    pub(super) fn bump_menu_popup_epoch(&mut self) {
        self.menu_popup_epoch = self.menu_popup_epoch.wrapping_add(1);
    }

    pub(super) fn has_active_overlay_menu(&self, window: HostWindowId) -> bool {
        self.overlay_menus.iter().any(|entry| {
            entry.owner == window
                && entry.policy == NativePopupPolicy::Menu
                && self
                    .surfaces
                    .get(&entry.overlay_surface)
                    .is_some_and(|(ui, _)| entry.is_live(ui))
        })
    }

    pub(super) fn resolve_overlay_surface_for_owner(
        &self,
        owner: HostWindowId,
        explicit: Option<SurfaceId>,
    ) -> Option<SurfaceId> {
        if owner != HostWindowId::PRIMARY {
            return None;
        }
        let committed = self.overlay_surface()?;
        if explicit.is_some_and(|surface| surface != committed) {
            return None;
        }
        if let Some(dock) = &self.dock
            && dock.presented.is_some()
            && dock.placement(committed).is_none()
        {
            return None;
        }
        Some(committed)
    }

    pub(super) fn surface_has_committed_placement(
        &self,
        owner: HostWindowId,
        surface: SurfaceId,
    ) -> bool {
        if owner == HostWindowId::PRIMARY
            && let Some(dock) = &self.dock
            && dock.presented.is_some()
        {
            return dock.placement(surface).is_some();
        }
        if let Some(window) = self.windows.get(&owner) {
            return !window.retiring && window.active == Some(surface);
        }
        self.surfaces.contains_key(&surface)
    }

    pub(super) fn overlay_modal_blocks(
        &mut self,
        owner: HostWindowId,
        overlay_surface: SurfaceId,
    ) -> bool {
        if !self.windows.is_empty() {
            return self.modal_blocks_target(owner, Some(overlay_surface));
        }
        self.surfaces.iter().any(|(&surface, (ui, _))| {
            surface != overlay_surface && ui.tree.has_interactive_modal(ui.root)
        })
    }

    pub(super) fn overlay_menu_outside_press_target(
        &mut self,
        window: HostWindowId,
        window_point: [f32; 2],
    ) -> Option<(SurfaceId, OutsidePressPolicy)> {
        if !window_point[0].is_finite() || !window_point[1].is_finite() {
            return None;
        }
        let entry = self.overlay_menus.iter().rev().copied().find(|entry| {
            entry.owner == window
                && entry.policy == NativePopupPolicy::Menu
                && self
                    .surfaces
                    .get(&entry.overlay_surface)
                    .is_some_and(|(ui, _)| entry.is_live(ui))
        })?;
        if self.overlay_modal_blocks(window, entry.overlay_surface) {
            return None;
        }
        let inside = self
            .surfaces
            .get(&entry.overlay_surface)
            .is_some_and(|(ui, _)| {
                overlay_menu_contains_point(ui, entry.content_root, window_point)
            });
        (!inside).then_some((entry.popup_surface, OutsidePressPolicy::Intentional))
    }

    pub(in crate::session) fn close_overlay_menus_not_on(
        &mut self,
        next_overlay: Option<SurfaceId>,
    ) -> Vec<OverlayMenuState> {
        let mut closed = Vec::new();
        let mut kept = Vec::with_capacity(self.overlay_menus.len());
        for entry in std::mem::take(&mut self.overlay_menus) {
            if Some(entry.overlay_surface) == next_overlay {
                kept.push(entry);
            } else {
                if let Some((ui, _)) = self.surfaces.get_mut(&entry.overlay_surface) {
                    let _ = ui.tree.close_presentation(entry.opening)
                        || ui.tree.close_layer(entry.content_root);
                }
                closed.push(entry);
            }
        }
        self.overlay_menus = kept;
        if !closed.is_empty() {
            self.bump_menu_popup_epoch();
        }
        closed
    }

    pub(super) fn reconcile_overlay_menus(&mut self) -> Vec<OverlayMenuState> {
        self.reconcile_overlay_menus_inner(false).0
    }

    /// Reconciles active window-overlay menus against committed overlay slots, live
    /// anchor geometry, and RTL direction, closing detached menus and repositioning
    /// moved anchors in place. Returns `true` if any overlay menu changed state.
    pub fn sync_overlay_menus(&mut self) -> bool {
        self.reconcile_overlay_menus_inner(true).1
    }

    fn reconcile_overlay_menus_inner(
        &mut self,
        restore_tree_focus_headless: bool,
    ) -> (Vec<OverlayMenuState>, bool) {
        let mut closed = Vec::new();
        let mut kept = Vec::with_capacity(self.overlay_menus.len());
        let mut changed = false;
        let entries = std::mem::take(&mut self.overlay_menus);
        for mut entry in entries {
            let overlay_committed = if self
                .dock
                .as_ref()
                .is_some_and(|dock| dock.presented.is_some())
            {
                self.overlay_surface() == Some(entry.overlay_surface)
                    && self
                        .dock
                        .as_ref()
                        .is_some_and(|dock| dock.placement(entry.overlay_surface).is_some())
            } else {
                true
            };
            let live = overlay_committed
                && self
                    .surfaces
                    .get(&entry.overlay_surface)
                    .is_some_and(|(ui, _)| entry.is_live(ui));
            if !live {
                if let Some((ui, _)) = self.surfaces.get_mut(&entry.overlay_surface) {
                    let _ = ui.tree.close_presentation(entry.opening)
                        || ui.tree.close_layer(entry.content_root);
                }
                closed.push(entry);
                changed = true;
                continue;
            }
            let anchor_valid = self
                .surfaces
                .get(&entry.anchor_surface)
                .is_some_and(|(ui, _)| {
                    popup_opener(ui, entry.anchor)
                        == Some((entry.anchor_occupant, entry.anchor_opening))
                });
            let next_rect = anchor_valid
                .then(|| {
                    self.surface_node_window_rect(entry.owner, entry.anchor_surface, entry.anchor)
                })
                .flatten();
            let Some(new_rect) = next_rect else {
                if let Some((ui, _)) = self.surfaces.get_mut(&entry.overlay_surface) {
                    let _ = ui.tree.close_presentation(entry.opening)
                        || ui.tree.close_layer(entry.content_root);
                }
                closed.push(entry);
                changed = true;
                continue;
            };
            let anchor_rtl = self
                .surfaces
                .get(&entry.anchor_surface)
                .is_some_and(|(ui, _)| ui.tree.resolved_layout_direction(entry.anchor).is_rtl());
            let overlay_rtl = self
                .surfaces
                .get(&entry.overlay_surface)
                .is_some_and(|(ui, _)| {
                    ui.tree
                        .resolved_layout_direction(entry.content_root)
                        .is_rtl()
                });
            let desired_placement =
                resolve_overlay_placement(entry.placement, anchor_rtl, overlay_rtl);
            let current_placement = self
                .surfaces
                .get(&entry.overlay_surface)
                .and_then(|(ui, _)| ui.tree.presentation_layer(entry.opening))
                .and_then(|layer| layer.placement);
            if new_rect != entry.anchor_rect
                || anchor_rtl != entry.anchor_rtl
                || current_placement != Some(desired_placement)
            {
                entry.anchor_rect = new_rect;
                entry.anchor_rtl = anchor_rtl;
                if let Some((overlay_ui, _)) = self.surfaces.get_mut(&entry.overlay_surface) {
                    let _ = overlay_ui.tree.update_presentation(
                        entry.opening,
                        PresentationUpdate {
                            placement: Some(Some(desired_placement)),
                            placement_target: Some(Some(PlacementTarget::Rect(new_rect))),
                            ..PresentationUpdate::default()
                        },
                    );
                }
                if let Some(window) = self.windows.get(&entry.owner) {
                    window.request_redraw();
                }
                changed = true;
            }
            kept.push(entry);
        }
        self.overlay_menus = kept;
        if !closed.is_empty() {
            self.bump_menu_popup_epoch();
            for &entry in &closed {
                if restore_tree_focus_headless
                    && self.windows.is_empty()
                    && entry.policy == NativePopupPolicy::Menu
                {
                    self.restore_overlay_anchor_tree_focus(entry);
                }
                if let Some(window) = self.windows.get(&entry.owner) {
                    window.request_redraw();
                }
            }
        }
        (closed, changed)
    }

    pub(super) fn prune_overlay_menus(&mut self) {
        let _ = self.reconcile_overlay_menus_inner(true);
    }

    pub(super) fn is_menu_popup_presented(&mut self, popup_surface: SurfaceId) -> bool {
        self.prune_overlay_menus();
        self.overlay_menus
            .iter()
            .any(|entry| entry.popup_surface == popup_surface)
            || self.popup_opening(popup_surface).is_some()
    }

    pub(super) fn menu_modal_blocks(
        &self,
        owner: HostWindowId,
        anchor_surface: SurfaceId,
        anchor: Option<NodeId>,
    ) -> bool {
        if !self.windows.is_empty() {
            if self.modal_blocks_target_readonly(owner, Some(anchor_surface)) {
                return true;
            }
        } else if self.surfaces.iter().any(|(&surface, (ui, _))| {
            surface != anchor_surface && ui.tree.has_interactive_modal(ui.root)
        }) {
            return true;
        }
        if let Some((ui, _)) = self.surfaces.get(&anchor_surface) {
            if let Some(anchor) = anchor {
                if popup_opener(ui, anchor).is_none() {
                    return true;
                }
            } else if ui.tree.has_interactive_modal(ui.root) {
                return true;
            }
        }
        false
    }

    fn restore_overlay_anchor_tree_focus(&mut self, entry: OverlayMenuState) {
        if !self.surface_has_committed_placement(entry.owner, entry.anchor_surface)
            || self.menu_modal_blocks(entry.owner, entry.anchor_surface, Some(entry.anchor))
        {
            return;
        }
        if let Some((anchor_ui, _)) = self.surfaces.get_mut(&entry.anchor_surface)
            && anchor_ui.tree.occupant_id(entry.anchor) == Some(entry.anchor_occupant)
            && anchor_ui.tree.is_available(entry.anchor)
        {
            let _ = anchor_ui.tree.set_focus_in(anchor_ui.root, entry.anchor);
        }
    }

    /// Opens an anchored menu as a positioned `LayerKind::Menu` (or `LayerKind::Popover`)
    /// inside the window-level overlay portal surface (`WindowChromeSlots::overlay()`).
    pub fn open_menu_in_overlay(
        &mut self,
        request: &AnchoredMenuPopup,
    ) -> Result<MenuPopupPresentation, HostError> {
        let result = self.open_menu_in_overlay_inner(request);
        if result.is_err() {
            self.bump_menu_popup_epoch();
        }
        result
    }

    fn open_menu_in_overlay_inner(
        &mut self,
        request: &AnchoredMenuPopup,
    ) -> Result<MenuPopupPresentation, HostError> {
        self.prune_overlay_menus();
        if self.surface_is_reserved_for_presentation(request.popup_surface)
            || self
                .overlay_menus
                .iter()
                .any(|entry| entry.popup_surface == request.popup_surface)
            || self.popup_opening(request.popup_surface).is_some()
        {
            return Err(HostError::PopupAlreadyOpen(request.popup_surface));
        }
        let overlay_surface = self
            .resolve_overlay_surface_for_owner(request.owner, request.overlay_surface())
            .ok_or(HostError::PopupUnavailable)?;
        if !self.windows.is_empty()
            && self.modal_blocks_target(request.owner, Some(request.anchor_surface))
        {
            return Err(HostError::PopupUnavailable);
        }
        if self.menu_modal_blocks(request.owner, request.anchor_surface, Some(request.anchor))
            || self.overlay_modal_blocks(request.owner, overlay_surface)
        {
            return Err(HostError::PopupUnavailable);
        }
        let (anchor_occupant, anchor_opening, anchor_rtl) = {
            let (anchor_ui, _) = self
                .surfaces
                .get(&request.anchor_surface)
                .ok_or(HostError::PopupUnavailable)?;
            let (occupant, opening) =
                popup_opener(anchor_ui, request.anchor).ok_or(HostError::PopupUnavailable)?;
            let rtl = anchor_ui
                .tree
                .resolved_layout_direction(request.anchor)
                .is_rtl();
            (occupant, opening, rtl)
        };
        let anchor_rect = self
            .surface_node_window_rect(request.owner, request.anchor_surface, request.anchor)
            .ok_or(HostError::PopupUnavailable)?;
        let parked_default = self
            .parked_overlay_menu_roots
            .get(&overlay_surface)
            .copied();
        let content_root = {
            let (overlay_ui, _) = self
                .surfaces
                .get(&overlay_surface)
                .ok_or(HostError::PopupUnavailable)?;
            resolve_overlay_content_root(overlay_ui, parked_default, request.overlay_content_root)
                .ok_or(HostError::PopupUnavailable)?
        };
        if let Some(existing) = self.overlay_menus.iter().find(|entry| {
            entry.overlay_surface == overlay_surface && entry.content_root == content_root
        }) {
            return Err(HostError::PopupAlreadyOpen(existing.popup_surface));
        }
        let (overlay_ui, _) = self
            .surfaces
            .get_mut(&overlay_surface)
            .ok_or(HostError::PopupUnavailable)?;
        if overlay_ui.tree.layers().contains(content_root) {
            return Err(HostError::PopupUnavailable);
        }
        let overlay_rtl = overlay_ui
            .tree
            .resolved_layout_direction(content_root)
            .is_rtl();
        let effective_placement =
            resolve_overlay_placement(request.placement, anchor_rtl, overlay_rtl);
        let menu = request.policy == NativePopupPolicy::Menu;
        let kind = if menu {
            LayerKind::Menu
        } else {
            LayerKind::Popover
        };
        let layer = Layer::new(content_root, kind).with(|layer| {
            layer.placement = Some(effective_placement);
            layer.placement_target = Some(PlacementTarget::Rect(anchor_rect));
            layer.auto_focus = menu;
            layer.initial_focus_or_root = menu;
            layer.dismiss_on_escape = menu;
            layer.dismiss_on_backdrop = menu;
            layer.outside_press = if menu {
                OutsidePressPolicy::Intentional
            } else {
                OutsidePressPolicy::default()
            };
            layer.prefer_anchor_focus_on_close = false;
        });
        let opening = overlay_ui
            .tree
            .open_presentation(OpenPresentation::surface(overlay_ui.root, layer))
            .map_err(|_| HostError::PopupUnavailable)?;
        self.overlay_menus.push(OverlayMenuState {
            owner: request.owner,
            popup_surface: request.popup_surface,
            overlay_surface,
            content_root,
            opening,
            anchor_surface: request.anchor_surface,
            anchor: request.anchor,
            anchor_occupant,
            anchor_opening,
            anchor_rect,
            placement: request.placement,
            anchor_rtl,
            previous_active: None,
            policy: request.policy,
        });
        self.bump_menu_popup_epoch();
        if let Some(window) = self.windows.get(&request.owner) {
            window.request_redraw();
        }
        Ok(MenuPopupPresentation::WindowOverlay {
            overlay_surface,
            opening,
        })
    }

    /// Closes an active overlay-portal menu for `popup_surface`, optionally restoring
    /// focus to its invoking anchor node.
    pub fn close_menu_in_overlay(&mut self, popup_surface: SurfaceId, restore_focus: bool) -> bool {
        self.close_menu_in_overlay_entry(popup_surface, restore_focus)
            .is_some()
    }

    /// Closes the overlay-portal menu matching `(overlay_surface, opening)` if that
    /// exact opening credential is still live, optionally restoring focus to its anchor.
    pub fn close_overlay_menu_opening(
        &mut self,
        overlay_surface: SurfaceId,
        opening: OpeningId,
        restore_focus: bool,
    ) -> bool {
        self.close_overlay_menu_opening_entry(overlay_surface, opening, restore_focus)
            .is_some()
    }

    pub(super) fn close_menu_in_overlay_entry(
        &mut self,
        popup_surface: SurfaceId,
        restore_focus: bool,
    ) -> Option<OverlayMenuState> {
        let index = self
            .overlay_menus
            .iter()
            .position(|entry| entry.popup_surface == popup_surface)?;
        self.remove_and_close_overlay_menu(index, restore_focus)
    }

    pub(super) fn close_overlay_menu_opening_entry(
        &mut self,
        overlay_surface: SurfaceId,
        opening: OpeningId,
        restore_focus: bool,
    ) -> Option<OverlayMenuState> {
        let index = self.overlay_menus.iter().position(|entry| {
            entry.overlay_surface == overlay_surface && entry.opening == opening
        })?;
        self.remove_and_close_overlay_menu(index, restore_focus)
    }

    fn remove_and_close_overlay_menu(
        &mut self,
        index: usize,
        restore_focus: bool,
    ) -> Option<OverlayMenuState> {
        let entry = self.overlay_menus.remove(index);
        self.bump_menu_popup_epoch();
        let closed = self
            .surfaces
            .get_mut(&entry.overlay_surface)
            .is_some_and(|(ui, _)| {
                ui.tree.close_presentation(entry.opening) || ui.tree.close_layer(entry.content_root)
            });
        if restore_focus {
            self.restore_overlay_anchor_tree_focus(entry);
        }
        if let Some(window) = self.windows.get(&entry.owner) {
            window.request_redraw();
        }
        closed.then_some(entry)
    }

    /// Dismisses a `NativePopupPolicy::Menu` overlay menu on Escape and restores focus
    /// to its invoking anchor.
    pub fn dismiss_overlay_menu_on_escape(&mut self, popup_surface: SurfaceId) -> bool {
        self.dismiss_overlay_menu_on_escape_entry(popup_surface)
            .is_some()
    }

    pub(super) fn dismiss_overlay_menu_on_escape_entry(
        &mut self,
        popup_surface: SurfaceId,
    ) -> Option<OverlayMenuState> {
        self.prune_overlay_menus();
        let entry = self
            .overlay_menus
            .iter()
            .copied()
            .find(|entry| entry.popup_surface == popup_surface)?;
        if entry.policy != NativePopupPolicy::Menu
            || self.overlay_modal_blocks(entry.owner, entry.overlay_surface)
            || self.menu_modal_blocks(entry.owner, entry.anchor_surface, Some(entry.anchor))
        {
            return None;
        }
        self.close_menu_in_overlay_entry(popup_surface, true)
    }

    /// Dismisses the topmost `NativePopupPolicy::Menu` overlay menu if `window_point`
    /// (in logical window coordinates) falls outside its presented bounds, restoring
    /// focus to its invoking anchor.
    pub fn dismiss_overlay_menu_on_outside_press(&mut self, window_point: [f32; 2]) -> bool {
        if !window_point[0].is_finite() || !window_point[1].is_finite() {
            return false;
        }
        self.prune_overlay_menus();
        let Some((popup_surface, _)) =
            self.overlay_menu_outside_press_target(HostWindowId::PRIMARY, window_point)
        else {
            return false;
        };
        let Some(entry) = self
            .overlay_menus
            .iter()
            .copied()
            .find(|entry| entry.popup_surface == popup_surface)
        else {
            return false;
        };
        if self.menu_modal_blocks(entry.owner, entry.anchor_surface, Some(entry.anchor)) {
            return false;
        }
        self.close_menu_in_overlay(popup_surface, true)
    }

    pub(super) fn top_overlay_menu_for_window(
        &mut self,
        window: HostWindowId,
    ) -> Option<SurfaceId> {
        self.overlay_menus
            .iter()
            .rev()
            .find(|entry| {
                entry.owner == window
                    && entry.policy == NativePopupPolicy::Menu
                    && self
                        .surfaces
                        .get(&entry.overlay_surface)
                        .is_some_and(|(ui, _)| entry.is_live(ui))
            })
            .map(|entry| entry.popup_surface)
    }
}

impl<A: HostApp> Driver<A> {
    pub(super) fn set_window_chrome_slots(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        config: super::WindowChromeSlots,
    ) -> Result<(), HostError> {
        let closed = self
            .session
            .set_window_chrome_slots_returning_closed(config)?;
        self.finish_closed_overlay_menus(event_loop, closed, true);
        Ok(())
    }

    pub(super) fn open_anchored_menu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: AnchoredMenuPopup,
    ) -> Result<(), HostError> {
        let result = self.open_anchored_menu_inner(event_loop, request);
        if result.is_err() {
            self.session.bump_menu_popup_epoch();
        }
        result
    }

    fn open_anchored_menu_inner(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: AnchoredMenuPopup,
    ) -> Result<(), HostError> {
        let _ = self.reconcile_overlay_menus(event_loop);
        if self
            .session
            .modal_blocks_target(request.owner(), Some(request.anchor_surface()))
            || self.session.menu_modal_blocks(
                request.owner(),
                request.anchor_surface(),
                Some(request.anchor()),
            )
        {
            return Err(HostError::PopupUnavailable);
        }
        if self
            .session
            .surface_is_reserved_for_presentation(request.popup_surface())
            || self
                .session
                .overlay_menus
                .iter()
                .any(|entry| entry.popup_surface == request.popup_surface())
        {
            return Err(HostError::PopupAlreadyOpen(request.popup_surface()));
        }
        let owner_has_client_bounds = self
            .session
            .windows
            .get(&request.owner())
            .filter(|owner| !owner.retiring && owner.window.is_minimized() != Some(true))
            .and_then(|owner| client_bounds(owner.window.as_ref()))
            .is_some();
        match request.fallback() {
            MenuPopupFallback::WindowOverlay => {
                let _ = self.open_overlay_menu_in_driver(event_loop, &request)?;
                Ok(())
            }
            MenuPopupFallback::NativeOnly => {
                if !owner_has_client_bounds {
                    return Err(HostError::PopupUnavailable);
                }
                self.open_popup_from_surface(
                    event_loop,
                    request.anchor_surface(),
                    request.to_native_popup(),
                    request.policy(),
                    false,
                )?;
                #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
                {
                    let popup_surface = request.popup_surface();
                    self.attach_anchored_popup_fallback(popup_surface, request);
                }
                Ok(())
            }
            MenuPopupFallback::Auto => {
                if owner_has_client_bounds {
                    let native = request.to_native_popup();
                    match self.open_popup_from_surface(
                        event_loop,
                        request.anchor_surface(),
                        native,
                        request.policy(),
                        false,
                    ) {
                        Ok(()) => {
                            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
                            {
                                let popup_surface = request.popup_surface();
                                self.attach_anchored_popup_fallback(popup_surface, request);
                            }
                            return Ok(());
                        }
                        Err(HostError::PopupUnavailable) => {}
                        Err(error) => return Err(error),
                    }
                }
                match self.open_overlay_menu_in_driver(event_loop, &request) {
                    Ok(_) => Ok(()),
                    Err(HostError::PopupUnavailable) => {
                        if let Some(fallback_root) = request.fallback_root()
                            && self
                                .session
                                .windows
                                .get(&request.owner())
                                .is_some_and(|window| {
                                    window.active == Some(request.anchor_surface())
                                })
                        {
                            let mut native = request.to_native_popup();
                            native.fallback_root = fallback_root;
                            self.open_in_tree_popup(native, request.policy())
                        } else {
                            Err(HostError::PopupUnavailable)
                        }
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    pub(super) fn open_overlay_menu_in_driver(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: &AnchoredMenuPopup,
    ) -> Result<MenuPopupPresentation, HostError> {
        let previous_active = self
            .session
            .windows
            .get(&request.owner())
            .and_then(|window| window.active);
        let presentation = self.session.open_menu_in_overlay(request)?;
        let MenuPopupPresentation::WindowOverlay {
            overlay_surface,
            opening,
        } = presentation
        else {
            return Ok(presentation);
        };
        let preserved_previous = if previous_active == Some(overlay_surface) {
            self.session
                .overlay_menus
                .iter()
                .rev()
                .skip(1)
                .find_map(|entry| entry.previous_active.filter(|&s| s != overlay_surface))
        } else {
            previous_active
        };
        let content_root =
            if let Some(entry) =
                self.session.overlay_menus.iter_mut().rev().find(|entry| {
                    entry.overlay_surface == overlay_surface && entry.opening == opening
                })
            {
                entry.previous_active = preserved_previous;
                Some(entry.content_root)
            } else {
                None
            };
        if request.policy() == NativePopupPolicy::Menu {
            if request.owner() == HostWindowId::PRIMARY && self.session.dock.is_some() {
                self.focus_dock_surface(event_loop, overlay_surface);
                // Ignore any synthetic blur captured while syncing focus onto the overlay.
                self.overlay_menu_blurs
                    .retain(|&(_, blurred_opening)| blurred_opening != opening);
            }
            if let Some(content_root) = content_root
                && let Some((overlay_ui, _)) = self.session.surfaces.get_mut(&overlay_surface)
            {
                focus_overlay_menu_layer(overlay_ui, content_root);
            }
        }
        self.check_popup_lifetimes = true;
        self.overlay_hover_dirty = true;
        self.deliver_popup_opening(request.popup_surface());
        self.request_window_redraw(request.owner());
        Ok(presentation)
    }

    pub(super) fn close_anchored_menu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) {
        self.close_popup(event_loop, surface);
        let _ = self.reconcile_overlay_menus(event_loop);
        if let Some(entry) = self.session.close_menu_in_overlay_entry(surface, false) {
            self.finish_closed_overlay_menus(event_loop, vec![entry], true);
        }
    }

    pub(super) fn close_overlay_menu_opening_in_driver(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        overlay_surface: SurfaceId,
        opening: OpeningId,
        restore_focus: bool,
    ) -> bool {
        let Some(entry) =
            self.session
                .close_overlay_menu_opening_entry(overlay_surface, opening, false)
        else {
            return false;
        };
        self.finish_closed_overlay_menus(event_loop, vec![entry], restore_focus);
        true
    }

    pub(super) fn dismiss_overlay_menu_from_driver(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        popup_surface: SurfaceId,
        restore_focus: bool,
    ) -> bool {
        let Some(entry) = self
            .session
            .close_menu_in_overlay_entry(popup_surface, false)
        else {
            return false;
        };
        self.finish_closed_overlay_menus(event_loop, vec![entry], restore_focus);
        true
    }

    pub(super) fn dismiss_window_overlay_menu_on_escape(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window: HostWindowId,
    ) -> bool {
        let _ = self.reconcile_overlay_menus(event_loop);
        let Some(popup_surface) = self.session.top_overlay_menu_for_window(window) else {
            return false;
        };
        let Some(entry) = self
            .session
            .dismiss_overlay_menu_on_escape_entry(popup_surface)
        else {
            return false;
        };
        self.finish_closed_overlay_menus(event_loop, vec![entry], true);
        true
    }

    pub(super) fn reconcile_overlay_menus(&mut self, event_loop: &dyn ActiveEventLoop) -> bool {
        if self.session.overlay_menus.is_empty() {
            return false;
        }
        let closed = self.session.reconcile_overlay_menus();
        if closed.is_empty() {
            return false;
        }
        let dismissed_menu = closed
            .iter()
            .any(|entry| entry.policy == NativePopupPolicy::Menu);
        self.finish_closed_overlay_menus(event_loop, closed, true);
        dismissed_menu
    }

    pub(super) fn dismiss_inactive_overlay_menus(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        blurs: &[(SurfaceId, OpeningId)],
    ) {
        if self.session.overlay_menus.is_empty() {
            return;
        }
        let primary = HostWindowId::PRIMARY;
        let Some(window) = self.session.windows.get(&primary) else {
            return;
        };
        let owner_available = !window.retiring && window.window.is_minimized() != Some(true);
        if !owner_available {
            let targets: Vec<_> = self
                .session
                .overlay_menus
                .iter()
                .filter(|entry| entry.owner == primary)
                .map(|entry| (entry.overlay_surface, entry.opening))
                .collect();
            for (overlay_surface, opening) in targets {
                let _ = self.close_overlay_menu_opening_in_driver(
                    event_loop,
                    overlay_surface,
                    opening,
                    false,
                );
            }
            return;
        }
        let focused =
            self.session.windows.iter().find_map(|(&id, window)| {
                (!window.retiring && window.window.focused()).then_some(id)
            });
        let family_focused = window.has_focus()
            || focused.is_some_and(|w| {
                w != primary
                    && self
                        .session
                        .popup_ancestors(w)
                        .any(|owner| owner == primary)
            });
        if family_focused || blurs.is_empty() {
            return;
        }
        let modal = self.session.modal_input_lock();
        let targets: Vec<_> = self
            .session
            .overlay_menus
            .iter()
            .rev()
            .filter(|entry| {
                entry.owner == primary
                    && entry.policy == NativePopupPolicy::Menu
                    && blurs.contains(&(entry.popup_surface, entry.opening))
                    && !modal.is_some_and(|lock| {
                        lock.window == primary && lock.pane == Some(entry.overlay_surface)
                    })
            })
            .map(|entry| (entry.overlay_surface, entry.opening))
            .collect();
        for (overlay_surface, opening) in targets {
            let _ = self.close_overlay_menu_opening_in_driver(
                event_loop,
                overlay_surface,
                opening,
                true,
            );
        }
    }

    fn finish_closed_overlay_menus(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        closed: Vec<OverlayMenuState>,
        restore_focus: bool,
    ) {
        if closed.is_empty() {
            return;
        }
        self.overlay_hover_dirty = true;
        for &entry in &closed {
            self.popup_outside_presses
                .cancel_overlay_menu(entry.popup_surface);
            self.overlay_menu_blurs
                .retain(|&(_, opening)| opening != entry.opening);
            self.request_window_redraw(entry.owner);
        }
        if restore_focus
            && let Some(entry) = closed
                .into_iter()
                .rev()
                .find(|entry| entry.policy == NativePopupPolicy::Menu)
        {
            self.restore_overlay_menu_focus(event_loop, entry);
        }
    }

    fn restore_overlay_menu_focus(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        entry: OverlayMenuState,
    ) {
        if self.session.has_active_overlay_menu(entry.owner)
            || self.session.popup_keyboard_target(entry.owner) != entry.owner
        {
            return;
        }
        let anchor_available = self
            .session
            .surface_has_committed_placement(entry.owner, entry.anchor_surface)
            && !self
                .session
                .modal_blocks_target(entry.owner, Some(entry.anchor_surface))
            && self
                .session
                .surfaces
                .get(&entry.anchor_surface)
                .is_some_and(|(ui, _)| {
                    ui.tree.occupant_id(entry.anchor) == Some(entry.anchor_occupant)
                        && ui.tree.is_available(entry.anchor)
                });
        if anchor_available {
            if entry.owner == HostWindowId::PRIMARY && self.session.dock.is_some() {
                self.focus_dock_surface(event_loop, entry.anchor_surface);
            }
            if let Some((anchor_ui, _)) = self.session.surfaces.get_mut(&entry.anchor_surface) {
                let _ = anchor_ui.tree.set_focus_in(anchor_ui.root, entry.anchor);
            }
            self.request_window_redraw(entry.owner);
            return;
        }
        if let Some(previous) = entry
            .previous_active
            .filter(|&surface| surface != entry.overlay_surface)
            && self
                .session
                .surface_has_committed_placement(entry.owner, previous)
            && !self
                .session
                .modal_blocks_target(entry.owner, Some(previous))
        {
            if entry.owner == HostWindowId::PRIMARY && self.session.dock.is_some() {
                self.focus_dock_surface(event_loop, previous);
            }
            self.request_window_redraw(entry.owner);
        }
    }

    fn request_window_redraw(&self, window: HostWindowId) {
        if let Some(native) = self.session.windows.get(&window) {
            native.request_redraw();
        }
    }
}

fn handoff_bar_menu_layer(bar_ui: &mut HostedSurface, layer_root: NodeId) -> Option<NodeId> {
    let menu_root = bar_ui
        .controls
        .control(layer_root)
        .or_else(|| bar_ui.controls.part_owner(layer_root).map(|o| o.control))
        .and_then(|id| bar_ui.controls.state(id))
        .filter(|state| {
            matches!(
                state.spec().kind,
                ControlKind::Menu | ControlKind::ContextMenu
            )
        })
        .map(|state| state.node());
    let handed_off = bar_ui
        .controls
        .handoff_menu_presentation(&mut bar_ui.tree, layer_root);
    if bar_ui.tree.layers().contains(layer_root) {
        let _ = bar_ui.tree.close_layer(layer_root);
    }
    handed_off.then_some(menu_root).flatten()
}

fn close_bar_menu_layer_commit(bar_ui: &mut HostedSurface, layer_root: NodeId) {
    let target = bar_ui
        .controls
        .control(layer_root)
        .or_else(|| bar_ui.controls.part_owner(layer_root).map(|o| o.control))
        .and_then(|id| bar_ui.controls.state(id))
        .map_or(layer_root, |state| state.node());
    let _ = bar_ui.controls.handle(
        &mut bar_ui.tree,
        &mut bar_ui.store,
        bar_ui.root,
        ControlInput {
            target,
            seat: SeatId::PRIMARY,
            source: ChangeSource::Programmatic,
            event: ControlEvent::Commit(UiValue::Bool(false)),
        },
    );
    if bar_ui.tree.layers().contains(layer_root) {
        let _ = bar_ui.tree.close_layer(layer_root);
    }
}

fn commit_handed_off_menu_close(bar_ui: &mut HostedSurface, menu_root: NodeId) {
    let Some(control) = bar_ui.controls.control(menu_root) else {
        return;
    };
    if bar_ui
        .controls
        .state(control)
        .is_some_and(|state| state.accepted_value() == &UiValue::Bool(true))
    {
        let _ = bar_ui.controls.handle(
            &mut bar_ui.tree,
            &mut bar_ui.store,
            bar_ui.root,
            ControlInput {
                target: menu_root,
                seat: SeatId::PRIMARY,
                source: ChangeSource::Programmatic,
                event: ControlEvent::Commit(UiValue::Bool(false)),
            },
        );
    }
}

fn resolve_overlay_content_root(
    ui: &HostedSurface,
    parked_default: Option<NodeId>,
    explicit: Option<NodeId>,
) -> Option<NodeId> {
    let root = explicit.or(parked_default)?;
    (root != ui.root
        && ui.tree.kind(root).is_some()
        && (ui.tree.parent(root).is_none() || ui.tree.layers().is_layer_root(root)))
    .then_some(root)
}

fn resolve_overlay_placement(
    mut placement: Placement,
    anchor_rtl: bool,
    overlay_rtl: bool,
) -> Placement {
    if anchor_rtl != overlay_rtl
        && matches!(placement.side, PlacementSide::Above | PlacementSide::Below)
    {
        placement.align = match placement.align {
            PlacementAlign::Start => PlacementAlign::End,
            PlacementAlign::Center => PlacementAlign::Center,
            PlacementAlign::End => PlacementAlign::Start,
        };
    }
    placement
}

fn focus_overlay_menu_layer(overlay_ui: &mut HostedSurface, content_root: NodeId) {
    if overlay_ui
        .tree
        .focused()
        .is_some_and(|focused| node_within(&overlay_ui.tree, focused, content_root))
    {
        return;
    }
    let target = overlay_ui
        .tree
        .autofocus_in(overlay_ui.root, content_root, SeatId::PRIMARY)
        .or_else(|| {
            overlay_ui
                .tree
                .sequential_focus_order(overlay_ui.root, SeatId::PRIMARY)
                .into_iter()
                .find(|&node| node_within(&overlay_ui.tree, node, content_root))
        })
        .unwrap_or(content_root);
    let _ = overlay_ui.tree.set_focus_in(overlay_ui.root, target);
}

fn overlay_menu_contains_point(
    ui: &HostedSurface,
    content_root: NodeId,
    window_point: [f32; 2],
) -> bool {
    let bounds_hit = |layer_root: NodeId| {
        ui.tree
            .layer_placement(layer_root)
            .map(|placed| placed.bounds)
            .or_else(|| ui.tree.visual_bounds(layer_root))
            .or_else(|| ui.tree.bounds(layer_root))
            .is_some_and(|rect| rect.contains(window_point[0], window_point[1]))
    };
    if bounds_hit(content_root) {
        return true;
    }
    let layer_in_family = |mut layer_root: NodeId| -> bool {
        let mut depth = 0usize;
        while depth < 16 {
            if layer_root == content_root {
                return true;
            }
            let Some(parent) = ui
                .tree
                .layers()
                .paint_order_in(ui.root)
                .find(|layer| layer.root == layer_root)
                .and_then(|layer| layer.parent_layer)
            else {
                return false;
            };
            layer_root = parent;
            depth += 1;
        }
        false
    };
    if ui
        .tree
        .layers()
        .paint_order_in(ui.root)
        .any(|layer| layer_in_family(layer.root) && bounds_hit(layer.root))
    {
        return true;
    }
    ui.tree.hit_test(ui.root, window_point).is_some_and(|hit| {
        node_within(&ui.tree, hit, content_root)
            || ui
                .tree
                .layers()
                .paint_order_in(ui.root)
                .any(|layer| layer_in_family(layer.root) && node_within(&ui.tree, hit, layer.root))
    })
}

fn node_within(tree: &UiTree, node: NodeId, root: NodeId) -> bool {
    std::iter::successors(Some(node), |&id| tree.parent(id)).any(|id| id == root)
}

fn collect_node_keys(ui: &HostedSurface, node: NodeId, out: &mut Vec<String>) {
    if let Some(owner) = ui.controls.part_owner(node)
        && let Some(state) = ui.controls.state(owner.control)
        && let Some(key) = state.part_key(node)
    {
        out.push(key.to_owned());
    }
    if let Some(control) = ui.controls.control(node)
        && let Some(state) = ui.controls.state(control)
        && let Some(key) = state.part_key(node)
    {
        out.push(key.to_owned());
    }
    if let Some(key) = ui.tree.key(node) {
        out.push(key.to_owned());
    }
    if let Some(test_id) = ui
        .tree
        .authored_semantics(node)
        .and_then(|semantics| semantics.test_id.as_deref())
    {
        out.push(test_id.to_owned());
    }
}

fn collect_node_labels(ui: &HostedSurface, node: NodeId, out: &mut Vec<String>) {
    if let Some(label) = ui
        .tree
        .authored_semantics(node)
        .and_then(|semantics| semantics.label.as_deref())
    {
        out.push(label.to_owned());
    } else if let Some(label) = ui
        .tree
        .semantic_node(node)
        .and_then(|semantics| semantics.label)
    {
        out.push(label.into());
    }
}

fn resolve_menu_trigger_node(ui: &HostedSurface, node: NodeId) -> NodeId {
    if let Some(control) = ui.controls.control(node)
        && let Some(state) = ui.controls.state(control)
        && state.spec().kind == ControlKind::Menu
        && let Some(trigger) = state.part(PartId("trigger"))
    {
        return trigger;
    }
    node
}

fn find_trigger_for_key(ui: &HostedSurface, menu_key: &str) -> Option<NodeId> {
    if let Some(found) = ui.tree.find_by_key(ui.root, menu_key) {
        return Some(resolve_menu_trigger_node(ui, found));
    }
    let mut stack = vec![ui.root];
    let mut label_match = None;
    while let Some(node) = stack.pop() {
        let mut keys = Vec::new();
        collect_node_keys(ui, node, &mut keys);
        if keys.iter().any(|candidate| candidate == menu_key) {
            return Some(resolve_menu_trigger_node(ui, node));
        }
        if label_match.is_none() {
            let mut labels = Vec::new();
            collect_node_labels(ui, node, &mut labels);
            if labels.iter().any(|candidate| candidate == menu_key) {
                label_match = Some(resolve_menu_trigger_node(ui, node));
            }
        }
        for &child in ui.tree.children(node).iter().rev() {
            stack.push(child);
        }
    }
    label_match
}

#[cfg(test)]
mod overlay_lifecycle_tests {
    use super::*;
    use crate::session::{HostConfig, SurfaceCoordinates, WindowChromeSlots};
    use dockspace::{DockLayout, DockNode, ItemId};
    use fret_core::behaviors::KeepLifecycle;
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
    use fret_core::{
        FocusMode, InputEvent, KeyCode, KeyStroke, NodeKind, NodeStyle, PointerFilter,
    };

    #[test]
    fn overlay_menu_reconcile_restores_focus_when_core_consumes_escape() {
        const DOC: SurfaceId = SurfaceId::ROOT;
        const TOP: SurfaceId = SurfaceId(2);
        const OVERLAY: SurfaceId = SurfaceId(3);
        const FILE_POPUP: SurfaceId = SurfaceId(10);

        let mut doc_tree = UiTree::new();
        let doc_root = doc_tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
            }),
        );
        let doc_ui = HostedSurface::new(doc_tree, Default::default(), Default::default(), doc_root);

        let mut top_tree = UiTree::new();
        let top_root = top_tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
            }),
        );
        let trigger = top_tree
            .spawn_child(
                top_root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(64.);
                    s.height = Length::Px(38.);
                    s.focus_mode = FocusMode::All;
                }),
            )
            .unwrap();
        let top_ui = HostedSurface::new(top_tree, Default::default(), Default::default(), top_root);

        let mut overlay_tree = UiTree::new();
        let overlay_root = overlay_tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.pointer_filter = PointerFilter::IgnoreSelf;
            }),
        );
        let menu_panel = overlay_tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(120.);
                s.height = Length::Px(80.);
            }),
        );
        let menu_item = overlay_tree
            .spawn_child(
                menu_panel,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(120.);
                    s.height = Length::Px(28.);
                    s.focus_mode = FocusMode::All;
                }),
            )
            .unwrap();
        let overlay_ui = HostedSurface::new(
            overlay_tree,
            Default::default(),
            Default::default(),
            overlay_root,
        );

        let mut host = HostSession::new_with_fonts(
            HostConfig::default(),
            doc_ui,
            crate::FontPolicy::BundledOnly,
        );
        assert!(host.add_tab(TOP, top_ui, KeepLifecycle::Keep));
        assert!(host.add_tab(OVERLAY, overlay_ui, KeepLifecycle::Keep));
        host.set_dockspace(DockLayout::single(DockNode::pane(
            ItemId::try_new(DOC.0).unwrap(),
        )))
        .unwrap();
        host.set_window_chrome_slots(
            WindowChromeSlots::default()
                .with_top(TOP, 38.)
                .with_overlay(OVERLAY),
        )
        .unwrap();

        let mapping = SurfaceCoordinates::new([320, 200], 1., 1.).mapping();
        let dock = host.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        for (id, size) in [
            (TOP, [320., 38.]),
            (DOC, [320., 162.]),
            (OVERLAY, [320., 200.]),
        ] {
            let ui = host.surface_mut(id).unwrap();
            ui.tree.layout(LayoutPass::new(ViewportMetrics::new(size)));
        }

        let request = AnchoredMenuPopup::new(TOP, trigger, FILE_POPUP)
            .with_overlay_content_root(menu_panel)
            .with_fallback(MenuPopupFallback::WindowOverlay);
        host.open_menu_in_overlay(&request).unwrap();
        let overlay_ui = host.surface_mut(OVERLAY).unwrap();
        overlay_ui
            .tree
            .layout(LayoutPass::new(ViewportMetrics::new([320., 200.])));
        focus_overlay_menu_layer(overlay_ui, menu_panel);
        assert_eq!(overlay_ui.tree.focused(), Some(menu_item));

        host.surface_mut(TOP)
            .unwrap()
            .tree
            .clear_focus_for_seat(SeatId::PRIMARY);
        let epoch_before = host.menu_popup_epoch();

        // Core directly consumes Escape and closes the overlay menu layer.
        let escape = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
            repeat: false,
        };
        let overlay_ui = host.surface_mut(OVERLAY).unwrap();
        let response = overlay_ui
            .tree
            .dispatch(overlay_ui.root, escape, Default::default());
        assert!(response.consumed);
        assert!(!overlay_ui.tree.layers().contains(menu_panel));

        // Post-dispatch reconciliation detects the closed opening, advances epoch,
        // removes tracking, and restores focus to the invoking bar trigger.
        assert!(host.sync_overlay_menus());
        assert_ne!(host.menu_popup_epoch(), epoch_before);
        assert!(!host.has_active_overlay_menu(HostWindowId::PRIMARY));
        assert_eq!(host.surface(TOP).unwrap().tree.focused(), Some(trigger));
    }
}
