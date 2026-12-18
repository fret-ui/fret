//! Declarative host-side bridge between chrome/dock menu bars and cross-window or
//! window-overlay popup presentations.

use std::collections::BTreeMap;

use fret_base::{ControlEvent, ControlInput, ControlKind, PartId};
use fret_core::behaviors::{
    Layer, LayerKind, OpenPresentation, OpeningId, OutsidePressPolicy, Placement, PlacementTarget,
};
use fret_core::value::UiValue;
use fret_core::{ChangeSource, NodeId, SeatId, UiTree};
use fret_render::Rect;
use winit::event_loop::ActiveEventLoop;

use super::docking::native_dock::client_bounds;
use super::driver::Driver;
use super::popup::{NativePopup, NativePopupPolicy, PopupOpening, popup_opener};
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
    /// (for example a parked/detached menu subtree or a dedicated child of the overlay root).
    /// When omitted, the first child of the overlay surface root is used.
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
        let Some(active) = self.active.take() else {
            return Vec::new();
        };
        if !session.menu_modal_blocks(self.owner, active.anchor_surface, Some(active.anchor))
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
                close_bar_menu_layer(bar_ui, layer.root);
            }
            if let Some(previous) = self.active.take() {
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
                // Validate window-space bounds before retiring the clipped bar layer.
                let _ = session
                    .surface_node_window_rect(self.owner, self.bar_surface, anchor)
                    .ok_or(HostError::PopupUnavailable)?;
                if let Some(bar_ui) = session.surface_mut(self.bar_surface) {
                    close_bar_menu_layer(bar_ui, layer.root);
                }
                return self.open_menu_for_anchor(
                    session,
                    menu_key,
                    anchor,
                    entry.popup_surface,
                    entry.overlay_content_root,
                );
            }
        }
        if let Some(active) = self.active.as_ref() {
            let popup_surface = active.popup_surface;
            let presented = session.is_menu_popup_presented(popup_surface);
            if !presented && session.menu_popup_epoch() != self.active_epoch {
                let closed = self.active.take();
                return Ok(closed
                    .into_iter()
                    .map(|popup| HostCommand::CloseAnchoredMenu(popup.popup_surface))
                    .collect());
            }
        }
        Ok(Vec::new())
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OverlayMenuState {
    pub(super) owner: HostWindowId,
    pub(super) popup_surface: SurfaceId,
    pub(super) overlay_surface: SurfaceId,
    pub(super) content_root: NodeId,
    pub(super) opening: OpeningId,
    pub(super) anchor_surface: SurfaceId,
    pub(super) anchor: NodeId,
    pub(super) policy: NativePopupPolicy,
}

impl OverlayMenuState {
    fn is_presented(&self, ui: &HostedSurface) -> bool {
        ui.tree.retained_opening_id(self.content_root) == Some(self.opening)
            && ui.tree.layer_surface(self.content_root) == Some(ui.root)
    }
}

impl HostSession {
    pub(super) fn menu_popup_epoch(&self) -> u64 {
        self.menu_popup_epoch
    }

    pub(super) fn bump_menu_popup_epoch(&mut self) {
        self.menu_popup_epoch = self.menu_popup_epoch.wrapping_add(1);
    }

    pub(super) fn prune_overlay_menus(&mut self) {
        let surfaces = &self.surfaces;
        self.overlay_menus.retain(|entry| {
            surfaces
                .get(&entry.overlay_surface)
                .is_some_and(|(ui, _)| entry.is_presented(ui))
        });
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

    /// Opens an anchored menu as a positioned `LayerKind::Menu` (or `LayerKind::Popover`)
    /// inside the window-level overlay portal surface (`WindowChromeSlots::overlay()`).
    pub fn open_menu_in_overlay(
        &mut self,
        request: &AnchoredMenuPopup,
    ) -> Result<MenuPopupPresentation, HostError> {
        self.prune_overlay_menus();
        if !self.windows.is_empty()
            && self.modal_blocks_target(request.owner, Some(request.anchor_surface))
        {
            return Err(HostError::PopupUnavailable);
        }
        if self.menu_modal_blocks(request.owner, request.anchor_surface, Some(request.anchor)) {
            return Err(HostError::PopupUnavailable);
        }
        if self
            .overlay_menus
            .iter()
            .any(|entry| entry.popup_surface == request.popup_surface)
            || self.popup_opening(request.popup_surface).is_some()
        {
            return Err(HostError::PopupAlreadyOpen(request.popup_surface));
        }
        let overlay_surface = request
            .overlay_surface()
            .or_else(|| self.overlay_surface())
            .ok_or(HostError::PopupUnavailable)?;
        let anchor_rect = self
            .surface_node_window_rect(request.owner, request.anchor_surface, request.anchor)
            .ok_or(HostError::PopupUnavailable)?;
        let (overlay_ui, _) = self
            .surfaces
            .get_mut(&overlay_surface)
            .ok_or(HostError::PopupUnavailable)?;
        let content_root = resolve_overlay_content_root(overlay_ui, request.overlay_content_root)
            .ok_or(HostError::PopupUnavailable)?;
        let menu = request.policy == NativePopupPolicy::Menu;
        let kind = if menu {
            LayerKind::Menu
        } else {
            LayerKind::Popover
        };
        let layer = Layer::new(content_root, kind).with(|layer| {
            layer.placement = Some(request.placement);
            layer.placement_target = Some(PlacementTarget::Rect(anchor_rect));
            layer.auto_focus = menu;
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
        self.close_menu_in_overlay_with_owner(popup_surface, restore_focus)
            .is_some()
    }

    pub(super) fn close_menu_in_overlay_with_owner(
        &mut self,
        popup_surface: SurfaceId,
        restore_focus: bool,
    ) -> Option<(HostWindowId, SurfaceId)> {
        self.prune_overlay_menus();
        let index = self
            .overlay_menus
            .iter()
            .position(|entry| entry.popup_surface == popup_surface)?;
        let entry = self.overlay_menus.remove(index);
        self.bump_menu_popup_epoch();
        let closed = self
            .surfaces
            .get_mut(&entry.overlay_surface)
            .is_some_and(|(ui, _)| {
                ui.tree.close_presentation(entry.opening) || ui.tree.close_layer(entry.content_root)
            });
        if restore_focus
            && !self.menu_modal_blocks(entry.owner, entry.anchor_surface, Some(entry.anchor))
            && let Some((anchor_ui, _)) = self.surfaces.get_mut(&entry.anchor_surface)
        {
            let _ = anchor_ui.tree.set_focus_in(anchor_ui.root, entry.anchor);
        }
        if let Some(window) = self.windows.get(&entry.owner) {
            window.request_redraw();
        }
        closed.then_some((entry.owner, entry.anchor_surface))
    }

    /// Dismisses a `NativePopupPolicy::Menu` overlay menu on Escape and restores focus
    /// to its invoking anchor.
    pub fn dismiss_overlay_menu_on_escape(&mut self, popup_surface: SurfaceId) -> bool {
        self.dismiss_overlay_menu_on_escape_with_owner(popup_surface)
            .is_some()
    }

    pub(super) fn dismiss_overlay_menu_on_escape_with_owner(
        &mut self,
        popup_surface: SurfaceId,
    ) -> Option<(HostWindowId, SurfaceId)> {
        self.prune_overlay_menus();
        let entry = self
            .overlay_menus
            .iter()
            .copied()
            .find(|entry| entry.popup_surface == popup_surface)?;
        if entry.policy != NativePopupPolicy::Menu
            || self.menu_modal_blocks(entry.owner, entry.anchor_surface, Some(entry.anchor))
        {
            return None;
        }
        self.close_menu_in_overlay_with_owner(popup_surface, true)
    }

    /// Dismisses the topmost `NativePopupPolicy::Menu` overlay menu if `window_point`
    /// (in logical window coordinates) falls outside its presented bounds, restoring
    /// focus to its invoking anchor.
    pub fn dismiss_overlay_menu_on_outside_press(&mut self, window_point: [f32; 2]) -> bool {
        if !window_point[0].is_finite() || !window_point[1].is_finite() {
            return false;
        }
        self.prune_overlay_menus();
        let Some(entry) = self
            .overlay_menus
            .iter()
            .rev()
            .copied()
            .find(|entry| entry.policy == NativePopupPolicy::Menu)
        else {
            return false;
        };
        if self.menu_modal_blocks(entry.owner, entry.anchor_surface, Some(entry.anchor)) {
            return false;
        }
        let inside = self
            .surfaces
            .get(&entry.overlay_surface)
            .is_some_and(|(ui, _)| {
                let bounds_hit = ui
                    .tree
                    .layer_placement(entry.content_root)
                    .map(|placed| placed.bounds)
                    .or_else(|| ui.tree.visual_bounds(entry.content_root))
                    .or_else(|| ui.tree.bounds(entry.content_root))
                    .is_some_and(|rect| rect.contains(window_point[0], window_point[1]));
                let hit_tree = ui
                    .tree
                    .hit_test(ui.root, window_point)
                    .is_some_and(|hit| node_within(&ui.tree, hit, entry.content_root));
                bounds_hit || hit_tree
            });
        if inside {
            return false;
        }
        self.close_menu_in_overlay(entry.popup_surface, true)
    }

    pub(super) fn top_overlay_menu_for_window(
        &mut self,
        window: HostWindowId,
    ) -> Option<SurfaceId> {
        self.prune_overlay_menus();
        self.overlay_menus
            .iter()
            .rev()
            .find(|entry| entry.owner == window && entry.policy == NativePopupPolicy::Menu)
            .map(|entry| entry.popup_surface)
    }
}

impl<A: HostApp> Driver<A> {
    pub(super) fn open_anchored_menu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: AnchoredMenuPopup,
    ) -> Result<(), HostError> {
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
        self.session.prune_overlay_menus();
        if self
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
                let _ = self.session.open_menu_in_overlay(&request)?;
                self.request_window_redraw(request.owner());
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
                )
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
                match self.session.open_menu_in_overlay(&request) {
                    Ok(_) => {
                        self.request_window_redraw(request.owner());
                        Ok(())
                    }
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

    pub(super) fn close_anchored_menu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: SurfaceId,
    ) {
        self.close_popup(event_loop, surface);
        if let Some((owner, anchor_surface)) =
            self.session.close_menu_in_overlay_with_owner(surface, true)
        {
            if owner == HostWindowId::PRIMARY && self.session.dock.is_some() {
                self.focus_dock_surface(event_loop, anchor_surface);
            }
            self.request_window_redraw(owner);
        }
    }

    pub(super) fn dismiss_window_overlay_menu_on_escape(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window: HostWindowId,
    ) -> bool {
        let Some(popup_surface) = self.session.top_overlay_menu_for_window(window) else {
            return false;
        };
        let Some((owner, anchor_surface)) = self
            .session
            .dismiss_overlay_menu_on_escape_with_owner(popup_surface)
        else {
            return false;
        };
        if owner == HostWindowId::PRIMARY && self.session.dock.is_some() {
            self.focus_dock_surface(event_loop, anchor_surface);
        }
        self.request_window_redraw(owner);
        true
    }

    fn request_window_redraw(&self, window: HostWindowId) {
        if let Some(native) = self.session.windows.get(&window) {
            native.request_redraw();
        }
    }
}

fn close_bar_menu_layer(bar_ui: &mut HostedSurface, layer_root: NodeId) {
    let _ = bar_ui.controls.handle(
        &mut bar_ui.tree,
        &mut bar_ui.store,
        bar_ui.root,
        ControlInput {
            target: layer_root,
            seat: SeatId::PRIMARY,
            source: ChangeSource::Programmatic,
            event: ControlEvent::Commit(UiValue::Bool(false)),
        },
    );
    if bar_ui.tree.layers().contains(layer_root) {
        let _ = bar_ui.tree.close_layer(layer_root);
    }
}

fn resolve_overlay_content_root(ui: &HostedSurface, explicit: Option<NodeId>) -> Option<NodeId> {
    if let Some(root) = explicit {
        return (root != ui.root && ui.tree.kind(root).is_some()).then_some(root);
    }
    ui.tree
        .children(ui.root)
        .first()
        .copied()
        .filter(|&node| node != ui.root && ui.tree.kind(node).is_some())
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
