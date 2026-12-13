use std::iter::successors;
use std::time::Instant;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect};
use fret_core::behaviors::{Layer, LayerKind, Placement, PopupHopCredential, compute_placement};
use fret_core::layout::RootSizing;
use fret_core::semantics::SemanticsFlags;
use fret_core::{NodeId, OccupantId, PseudoState, TreeId};
use fret_data::frame::SurfaceFrameInput;
use fret_render::{Rect, SurfaceMapping, UiSurface};
use winit::dpi::PhysicalSize;
use winit::event_loop::ActiveEventLoop;
#[cfg(target_os = "windows")]
use winit::window::Window;
use winit::window::{WindowAttributes, WindowLevel};

use super::docking::native_dock::{
    WORK_AREA_REFRESH, client_bounds, desktop_position, desktop_size, monitors,
};
use super::driver::{Driver, remove_surface};
use super::window::{NativeWindow, PlatformWindowSeam};
use super::{HostApp, HostEnvironment, HostError, HostedSurface, SurfaceCoordinates};
use crate::{HostWindowId, SurfaceId};

/// Presents a popup in a borderless window when global positioning is available.
/// Otherwise, presents an anchored popover in the owner's active surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativePopup {
    pub owner: HostWindowId,
    pub surface: SurfaceId,
    pub anchor: NodeId,
    pub placement: Placement,
    /// Overrides the work area in the selected monitor's physical coordinates.
    /// On macOS the origin and extent use that monitor's backing scale.
    pub working_area: Option<Rect>,
    /// Detached or parked popup content in the owner's active `UiTree`.
    /// Its actions and layout use the owner surface. The app retains the subtree for reuse.
    pub fallback_root: NodeId,
}

/// Activation and dismissal behavior of native popups and their in-tree fallbacks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum NativePopupPolicy {
    /// Captures keyboard navigation and dismisses on Escape or an outside press.
    #[default]
    Menu,
    /// Opens without requesting focus and stays open while its owner is eligible.
    /// A presented modal layer can still take native focus.
    NonActivating,
}

impl NativePopup {
    fn frame_input(self, root: NodeId, target: Target, dt: f32) -> SurfaceFrameInput {
        let [width, height] = target.logical_extent();
        let screen = UiSurface::ScreenOverlay {
            width,
            height,
            scale_factor: target.scale * target.backing,
        };
        let mut input = super::frame_input(root, screen, dt);
        let max = self.placement.max_size(Rect::new(0.0, 0.0, width, height));
        input.root_sizing = RootSizing::Intrinsic {
            max: Some(max.map(|cap| cap.unwrap_or(f32::INFINITY))),
        };
        input
    }

    fn measure(
        self,
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        target: Target,
        (environment, zoom): (&HostEnvironment, f64),
        text: &mut fret_core::text::TextLayoutCache,
    ) -> Result<Frame, HostError> {
        let mut input = self.frame_input(ui.root, target, 0.0);
        let pixels = [target.area.width, target.area.height].map(|v| (v * target.backing) as u32);
        let dpi = f64::from(target.scale * target.backing) / zoom;
        environment.sync(
            self.surface,
            ui,
            app,
            &mut input,
            SurfaceCoordinates::new(pixels, dpi, zoom),
        );
        ui.flush_mounts_with_app(self.surface, Some(input), text, app)?;
        self.measure_published(ui, app, target, input, text)
    }

    fn measure_published(
        self,
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        target: Target,
        input: SurfaceFrameInput,
        text: &mut fret_core::text::TextLayoutCache,
    ) -> Result<Frame, HostError> {
        ui.layout_with_app(self.surface, input, text, app)?;
        let size = ui.tree.bounds(ui.root).ok_or(HostError::PopupUnavailable)?;
        target
            .frame([size.width, size.height], self.placement)
            .ok_or(HostError::PopupUnavailable)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame {
    bounds: PhysicalRect,
    size: PhysicalSize<u32>,
}

impl Frame {
    fn needs_resize(self, previous: Self, size_after_dpi: Option<PhysicalSize<u32>>) -> bool {
        self.bounds.width() != previous.bounds.width()
            || self.bounds.height() != previous.bounds.height()
            || size_after_dpi.is_some_and(|size| size != self.size)
    }
}

#[derive(Debug, Clone, Copy)]
struct Target {
    anchor: Rect,
    area: Rect,
    // Desktop units per Fret logical unit and backing pixels per desktop unit.
    scale: f32,
    backing: f32,
}

impl Target {
    fn logical_extent(self) -> [f32; 2] {
        [self.area.width / self.scale, self.area.height / self.scale]
    }

    fn same_constraints(self, previous: Self) -> bool {
        self.area == previous.area
            && self.scale == previous.scale
            && self.backing == previous.backing
    }

    fn frame(self, size: [f32; 2], mut placement: Placement) -> Option<Frame> {
        if size.into_iter().any(|v| !v.is_finite() || v <= 0.0) {
            return None;
        }
        placement.gap *= self.scale;
        placement.margin *= self.scale;
        let (rect, _) = compute_placement(
            self.anchor,
            size.map(|v| v * self.scale),
            self.area,
            placement,
        );
        let [width, height] = [rect.width, rect.height].map(|v| (v * self.backing).floor() as u32);
        if width == 0 || height == 0 {
            return None;
        }
        Some(Frame {
            bounds: PhysicalRect::new(
                f64::from(rect.x),
                f64::from(rect.y),
                f64::from(width) / f64::from(self.backing),
                f64::from(height) / f64::from(self.backing),
            )
            .ok()?,
            size: PhysicalSize::new(width, height),
        })
    }
}

#[derive(Debug)]
pub(super) struct PopupWindow {
    request: NativePopup,
    policy: NativePopupPolicy,
    owner_surface: SurfaceId,
    hop: NativePopupHop,
    target: Target,
    frame: Frame,
    focus_when_visible: bool,
    pub(super) dpi_resize_pending: bool,
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl PopupWindow {
    pub(super) fn mark_presented(&mut self, id: HostWindowId, ui: &HostedSurface) {
        self.hop.presentation.presented = matches_popup_surface(self.hop.presentation, id, ui);
    }
}

impl NativeWindow {
    pub(super) fn activate_popup_owner(&mut self) {
        if let Some(popup) = &mut self.popup {
            // X11 acknowledges mapping after the first frame reveals the window.
            popup.focus_when_visible = self.window.is_visible() == Some(false);
            if popup.focus_when_visible {
                return;
            }
        }
        self.focus_popup_family();
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct NativePopupHop {
    pub(super) presentation: PopupHopCredential,
    owner_opening: Option<u64>,
}

impl NativePopupHop {
    pub(super) fn new(
        id: HostWindowId,
        child: &HostedSurface,
        (logical_opener, owner_opening): (OccupantId, Option<u64>),
    ) -> Self {
        Self {
            presentation: PopupHopCredential {
                presented: false,
                tree: child.tree.id(),
                surface_root: child.root,
                logical_opener,
                opening_generation: id.0,
            },
            owner_opening,
        }
    }

    fn opener_is_current(self, parent: &HostedSurface) -> bool {
        let occupant = self.presentation.logical_opener;
        popup_opener(parent, occupant.node) == Some((occupant, self.owner_opening))
    }
}

fn matches_popup_surface(edge: PopupHopCredential, id: HostWindowId, ui: &HostedSurface) -> bool {
    edge.opening_generation == id.0
        && edge.tree == ui.tree.id()
        && edge.surface_root == ui.root
        && ui.tree.is_available(ui.root)
}

fn live_opener_bounds(ui: &HostedSurface, opener: OccupantId) -> Option<Rect> {
    opener.is_live_in(&ui.tree).then_some(())?;
    anchor_bounds(ui, opener.node)
}

pub(super) fn authorizes_popup_hop(
    hop: NativePopupHop,
    id: HostWindowId,
    child: &HostedSurface,
    parent: &HostedSurface,
) -> bool {
    hop.presentation.presented
        && matches_popup_surface(hop.presentation, id, child)
        && hop.opener_is_current(parent)
}

pub(super) fn popup_opener(
    parent: &HostedSurface,
    opener: NodeId,
) -> Option<(OccupantId, Option<u64>)> {
    let tree = &parent.tree;
    let occupant = tree.occupant_id(opener)?;
    tree.popup_opener_is_authorized(parent.root, occupant)
        .then_some(())?;
    anchor_bounds(parent, opener)?;
    let opening = successors(Some(opener), |&node| tree.parent(node))
        .find(|&node| node == parent.root || tree.layers().is_layer_root(node))
        .and_then(|layer| tree.layer_open_generation(layer));
    Some((occupant, opening))
}

impl super::HostSession {
    fn popup_ancestors(&self, window: HostWindowId) -> impl Iterator<Item = HostWindowId> + '_ {
        successors(Some(window), |&window| {
            self.authorized_popup_owner(window)
                .and_then(|(owner, _)| (owner < window).then_some(owner))
        })
    }

    pub(super) fn popup_keyboard_target(&mut self, from: HostWindowId) -> HostWindowId {
        let modal = self.modal_input_lock();
        self.windows
            .iter()
            .filter(|&(id, window)| {
                window
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.policy == NativePopupPolicy::Menu)
                    && self.popup_route_is_live(*id)
                    && !modal.is_some_and(|lock| lock.blocks_target(self, *id, window.active))
                    && self.popup_ancestors(*id).any(|owner| owner == from)
            })
            .map(|(&id, _)| id)
            .max_by_key(|&id| (self.popup_ancestors(id).count(), id))
            .unwrap_or(from)
    }

    pub(super) fn authorized_popup_owner(
        &self,
        id: HostWindowId,
    ) -> Option<(HostWindowId, SurfaceId)> {
        let window = self.windows.get(&id).filter(|window| !window.retiring)?;
        let popup = window.popup.as_ref()?;
        let parent = self.popup_parent(popup)?;
        let child = &self.surfaces.get(&popup.request.surface)?.0;
        (window.active == Some(popup.request.surface)
            && window.window.is_minimized() != Some(true)
            && authorizes_popup_hop(popup.hop, id, child, parent))
        .then_some((popup.request.owner, popup.owner_surface))
    }

    pub(super) fn popup_route_is_live(&self, mut id: HostWindowId) -> bool {
        while let Some(window) = self.windows.get(&id).filter(|window| !window.retiring) {
            if window.popup.is_none() {
                return true;
            }
            let Some((owner, _)) = self.authorized_popup_owner(id) else {
                return false;
            };
            if owner >= id {
                return false;
            }
            id = owner;
        }
        false
    }

    fn popup_parent(&self, popup: &PopupWindow) -> Option<&HostedSurface> {
        let owner = self.windows.get(&popup.request.owner)?;
        if owner.retiring
            || owner.active != Some(popup.owner_surface)
            || owner.window.is_minimized() == Some(true)
        {
            return None;
        }
        Some(&self.surfaces.get(&popup.owner_surface)?.0)
    }
}

#[derive(Debug)]
struct InTreePopup {
    surface: SurfaceId,
    tree: TreeId,
    root: NodeId,
    policy: NativePopupPolicy,
}

impl InTreePopup {
    fn is_presented(&self, ui: &HostedSurface) -> bool {
        self.tree == ui.tree.id() && ui.tree.layer_surface(self.root) == Some(ui.root)
    }

    fn is_exiting(&self, ui: &HostedSurface) -> bool {
        ui.tree
            .pseudo_state(self.root)
            .contains(PseudoState::EXITING)
    }

    fn retire(&self, ui: &mut HostedSurface) -> bool {
        !self.is_exiting(ui) && ui.tree.retire_layer(self.root)
    }
}

#[derive(Debug, Default)]
pub(super) struct InTreePopups(Vec<InTreePopup>);

impl InTreePopups {
    fn open(
        &mut self,
        ui: &mut HostedSurface,
        request: NativePopup,
        policy: NativePopupPolicy,
    ) -> Result<(), HostError> {
        self.prune(ui);
        let root = request.fallback_root;
        let reopening = self.can_reopen(ui, request);
        if anchor_bounds(ui, request.anchor).is_none()
            || !reopening && (self.contains(ui, request.surface) || ui.tree.layers().contains(root))
            || ui.tree.parent(root).is_some() && !ui.tree.layers().is_layer_root(root)
        {
            return Err(HostError::PopupUnavailable);
        }
        let menu = policy == NativePopupPolicy::Menu;
        let kind = if menu {
            LayerKind::Menu
        } else {
            LayerKind::Popover
        };
        let layer = Layer::new(root, kind).with(|layer| {
            layer.anchor = Some(request.anchor);
            layer.placement = Some(request.placement);
            layer.hide_when_detached = true;
            layer.auto_focus = menu;
            layer.dismiss_on_escape = menu;
            layer.dismiss_on_backdrop = menu;
            layer.dismiss_on_blur = menu;
            layer.prefer_anchor_focus_on_close = menu;
        });
        ui.tree
            .open_layer(ui.root, layer)
            .map_err(|_| HostError::PopupUnavailable)?;
        if let Some(popup) = self
            .0
            .iter_mut()
            .find(|popup| popup.surface == request.surface)
        {
            popup.policy = policy;
        } else {
            self.0.push(InTreePopup {
                surface: request.surface,
                tree: ui.tree.id(),
                root,
                policy,
            });
        }
        Ok(())
    }

    fn contains(&self, ui: &HostedSurface, surface: SurfaceId) -> bool {
        self.0
            .iter()
            .any(|popup| popup.surface == surface && popup.is_presented(ui))
    }

    fn can_reopen(&self, ui: &HostedSurface, request: NativePopup) -> bool {
        self.0.iter().any(|popup| {
            popup.surface == request.surface
                && popup.root == request.fallback_root
                && popup.is_presented(ui)
                && popup.is_exiting(ui)
        })
    }

    fn close(&mut self, ui: &mut HostedSurface, surface: SurfaceId) -> bool {
        self.prune(ui);
        let closed = self
            .0
            .iter()
            .find(|popup| popup.surface == surface)
            .is_some_and(|popup| popup.retire(ui));
        self.prune(ui);
        closed
    }

    pub(super) fn close_all(&mut self, ui: Option<&mut HostedSurface>) -> bool {
        let Some(ui) = ui else {
            self.0.clear();
            return false;
        };
        let mut closed = false;
        for popup in self.0.drain(..).rev() {
            closed |= popup.is_presented(ui) && ui.tree.close_layer(popup.root);
        }
        closed
    }

    fn prune(&mut self, ui: &HostedSurface) {
        self.0.retain(|popup| popup.is_presented(ui));
    }

    fn sync_owner(
        &mut self,
        ui: Option<&mut HostedSurface>,
        available: bool,
        native_focus: Option<bool>,
    ) -> bool {
        match ui {
            Some(ui) if available => {
                self.prune(ui);
                let mut closed = false;
                if native_focus == Some(false) {
                    for popup in self.0.iter().rev() {
                        closed |= popup.policy == NativePopupPolicy::Menu
                            && popup.is_presented(ui)
                            && popup.retire(ui);
                    }
                    self.prune(ui);
                }
                closed
            }
            ui => self.close_all(ui),
        }
    }
}

impl<A: HostApp> Driver<A> {
    pub(super) fn open_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: NativePopup,
        policy: NativePopupPolicy,
    ) -> Result<(), HostError> {
        if self.session.modal_blocks_target(request.owner, None) {
            return Err(HostError::PopupUnavailable);
        }
        let host = &self.session;
        if host.surface_is_closing(request.surface)
            || host.window_for_surface(request.surface).is_some()
            || host.windows.iter().any(|(&id, window)| {
                window
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.request.surface == request.surface)
                    || window
                        .active
                        .and_then(|id| host.surfaces.get(&id))
                        .is_some_and(|(ui, _)| {
                            window.in_tree_popups.contains(ui, request.surface)
                                && (id != request.owner
                                    || !window.in_tree_popups.can_reopen(ui, request))
                        })
            })
        {
            return Err(HostError::PopupAlreadyOpen(request.surface));
        }
        let owner = host
            .windows
            .get(&request.owner)
            .filter(|owner| !owner.retiring && owner.window.is_minimized() != Some(true))
            .ok_or(HostError::PopupUnavailable)?;
        let owner_surface = owner.active.ok_or(HostError::PopupUnavailable)?;
        let owner_ui = &host
            .surfaces
            .get(&owner_surface)
            .ok_or(HostError::PopupUnavailable)?
            .0;
        if popup_opener(owner_ui, request.anchor).is_none() {
            return Err(HostError::PopupUnavailable);
        }
        if host
            .surfaces
            .get(&owner_surface)
            .is_some_and(|(ui, _)| owner.in_tree_popups.can_reopen(ui, request))
        {
            return self.open_in_tree_popup(request, policy);
        }
        // Wayland reports an unavailable client origin for top-level windows.
        let client = client_bounds(owner.window.as_ref());
        present_popup(
            self,
            client,
            |driver, client| {
                driver.open_positioned_popup(event_loop, request, policy, owner_surface, client)
            },
            |driver| driver.open_in_tree_popup(request, policy),
        )
    }

    fn open_in_tree_popup(
        &mut self,
        request: NativePopup,
        policy: NativePopupPolicy,
    ) -> Result<(), HostError> {
        let (window, _, ui, _) = self
            .session
            .active_mut(request.owner)
            .ok_or(HostError::PopupUnavailable)?;
        window.in_tree_popups.open(ui, request, policy)?;
        window.request_redraw();
        self.check_popup_lifetimes = true;
        Ok(())
    }

    fn open_positioned_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: NativePopup,
        policy: NativePopupPolicy,
        owner_surface: SurfaceId,
        client: PhysicalRect,
    ) -> Result<(), HostError> {
        let host = &mut self.session;
        let owner = &host.windows[&request.owner];
        let owner_ui = &host
            .surfaces
            .get(&owner_surface)
            .ok_or(HostError::PopupUnavailable)?
            .0;
        let opener = popup_opener(owner_ui, request.anchor).ok_or(HostError::PopupUnavailable)?;
        let target = popup_target(
            host,
            owner,
            client,
            request,
            live_opener_bounds(owner_ui, opener.0),
        )
        .ok_or(HostError::PopupUnavailable)?;
        let zoom = owner.coordinates.zoom();
        let environment = owner.environment.clone();
        let mut options = owner.options;
        #[cfg(feature = "devtools")]
        {
            options.visual_inspector = false;
        }
        options.scale_policy = fret_core::UiScalePolicy::NativeDpi;
        options.scale_snap = fret_core::UiScaleSnap::Continuous;
        #[cfg(target_os = "windows")]
        let owner_window = owner.window.clone();
        let registered = host.surfaces.contains_key(&request.surface);
        host.restore_surface(&mut self.app, request.surface)?;
        let (ui, _) = host
            .surfaces
            .get_mut(&request.surface)
            .ok_or(HostError::PopupUnavailable)?;
        let frame = request.measure(
            ui,
            &mut self.app,
            target,
            (&environment, zoom),
            &mut host.text,
        );
        let id = HostWindowId(host.next_window);
        host.next_window += 1;
        let result = frame.and_then(|frame| {
            self.open_independent(
                event_loop,
                request.surface,
                id,
                popup_attributes(
                    frame,
                    #[cfg(target_os = "windows")]
                    owner_window.as_ref(),
                ),
                options,
            )?;
            Ok(frame)
        });
        let frame = match result {
            Ok(frame) => frame,
            Err(error) => {
                if !registered {
                    remove_surface(&mut self.app, &mut self.session.surfaces, request.surface);
                }
                return Err(error);
            }
        };
        let window = self
            .session
            .windows
            .get_mut(&id)
            .ok_or(HostError::PopupUnavailable)?;
        let (ui, _) = self
            .session
            .surfaces
            .get(&request.surface)
            .ok_or(HostError::PopupUnavailable)?;
        window.coordinates.set_zoom(zoom);
        window.popup = Some(PopupWindow {
            request,
            policy,
            owner_surface,
            hop: NativePopupHop::new(id, ui, opener),
            target,
            frame,
            focus_when_visible: false,
            dpi_resize_pending: false,
        });
        self.popup_work_area_check
            .get_or_insert_with(|| Instant::now() + WORK_AREA_REFRESH);
        self.check_popup_lifetimes = true;
        Ok(())
    }

    pub(super) fn close_popup(&mut self, event_loop: &dyn ActiveEventLoop, surface: SurfaceId) {
        let id = self.session.windows.iter().find_map(|(&id, window)| {
            (!window.retiring
                && window
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.request.surface == surface))
            .then_some(id)
        });
        if let Some(id) = id {
            self.close_popup_at(event_loop, id);
            return;
        }
        let host = &mut self.session;
        for window in host.windows.values_mut().filter(|window| !window.retiring) {
            if let Some((_, ui)) = window.active_surface(&mut host.surfaces)
                && window.in_tree_popups.close(ui, surface)
            {
                window.request_redraw();
                break;
            }
        }
    }

    pub(super) fn close_popup_at(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) -> bool {
        self.retire_popup(event_loop, id, true)
    }

    fn retire_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        restore_focus: bool,
    ) -> bool {
        let authorized = self.session.popup_route_is_live(id);
        let focused = self
            .session
            .windows
            .get(&id)
            .is_some_and(|window| window.window.focused());
        let Some(popup) = self
            .session
            .windows
            .get_mut(&id)
            .and_then(|window| window.popup.take())
        else {
            return false;
        };
        self.drop_frame(event_loop, id);
        self.session.retire(event_loop, id);
        self.suspend(event_loop, popup.request.surface);
        self.sync_popups(event_loop, id);
        self.session.modal_input_lock();
        if restore_focus && authorized && (focused || popup.policy == NativePopupPolicy::Menu) {
            self.restore_popup_opener(popup, focused);
        }
        self.check_popup_lifetimes = true;
        true
    }

    fn restore_popup_opener(&mut self, popup: PopupWindow, activate: bool) {
        let owner = popup.request.owner;
        if self
            .session
            .modal_blocks_target(owner, Some(popup.owner_surface))
            || self
                .session
                .popup_parent(&popup)
                .is_none_or(|parent| !popup.hop.opener_is_current(parent))
            || self.session.popup_keyboard_target(owner) != owner
        {
            return;
        }
        if let Some((window, surface, ui, _)) = self.session.active_mut(owner)
            && surface == popup.owner_surface
        {
            let _ = ui
                .tree
                .set_focus_in(ui.root, popup.hop.presentation.logical_opener.node);
            if activate && !window.window.focused() {
                window.focus_popup_family();
            }
            window.request_redraw();
        }
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn activate_presented_popup(&mut self, id: HostWindowId) {
        let modal = self.session.modal_input_lock();
        if self.session.popup_route_is_live(id)
            && !modal.is_some_and(|lock| {
                lock.window == id || lock.blocks_target(&self.session, id, None)
            })
            && let Some(window) = self.session.windows.get_mut(&id)
            && window
                .popup
                .as_ref()
                .is_some_and(|popup| popup.policy == NativePopupPolicy::Menu)
        {
            window.activate_popup_owner();
        }
    }

    pub(super) fn focus_visible_popup(&mut self) {
        let pending = self
            .session
            .windows
            .iter()
            .filter_map(|(&id, window)| {
                let popup = window.popup.as_ref()?;
                (popup.focus_when_visible && window.window.is_visible() != Some(false))
                    .then_some((id, popup.request.owner))
            })
            .max();
        let Some((id, owner)) = pending else { return };
        let modal = self.session.modal_input_lock();
        let focus = self.session.popup_route_is_live(id)
            && !modal.is_some_and(|lock| lock.blocks_target(&self.session, id, None))
            && (modal.is_some_and(|lock| lock.window == id)
                || self.session.popup_keyboard_target(owner) == id);
        if let Some(window) = self.session.windows.get_mut(&id)
            && let Some(popup) = &mut window.popup
        {
            popup.focus_when_visible = false;
            if focus && !window.window.focused() {
                window.focus_popup_family();
            }
        }
    }

    pub(super) fn dismiss_popup_on_escape(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
    ) -> bool {
        self.session.windows.get(&id).is_some_and(|window| {
            window
                .popup
                .as_ref()
                .is_some_and(|popup| popup.policy == NativePopupPolicy::Menu)
        }) && self.close_popup_at(event_loop, id)
    }

    pub(super) fn dismiss_popups_outside_press(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        hit: HostWindowId,
    ) {
        let mut dismiss: Vec<_> = self
            .session
            .windows
            .iter()
            .filter_map(|(&id, window)| {
                let popup = window.popup.as_ref()?;
                (popup.policy == NativePopupPolicy::Menu
                    && !window.retiring
                    && !self
                        .session
                        .popup_ancestors(hit)
                        .any(|ancestor| ancestor == id))
                .then_some((id, popup.request.owner == hit))
            })
            .collect();
        // Children have greater ids than their parents and retire first.
        dismiss.sort_unstable_by_key(|&(id, _)| std::cmp::Reverse(id));
        for (id, restore_focus) in dismiss {
            self.retire_popup(event_loop, id, restore_focus);
        }
    }

    pub(super) fn dismiss_inactive_popups(&mut self, event_loop: &dyn ActiveEventLoop) {
        #[cfg(target_os = "windows")]
        self.sync_native_popup_focus(event_loop);
        let modal_owner = self.session.modal_input_lock().map(|lock| lock.window);
        for window in self.session.windows.values_mut() {
            sync_in_tree_popups(window, &mut self.session.surfaces, true);
        }
        let windows = &self.session.windows;
        let popups: Vec<_> = windows
            .iter()
            .filter_map(|(&id, window)| {
                let popup = window.popup.as_ref().filter(|_| !window.retiring)?;
                Some((id, popup.request.owner))
            })
            .collect();
        if popups.is_empty() {
            return;
        }
        let focused = windows
            .iter()
            .find_map(|(&id, window)| (!window.retiring && window.window.focused()).then_some(id));
        let dismiss = popup_dismissals(
            &popups,
            focused,
            |owner| {
                windows.get(&owner).is_some_and(|owner| {
                    !owner.retiring && owner.window.is_minimized() != Some(true)
                })
            },
            |id| {
                windows
                    .get(&id)
                    .and_then(|window| window.popup.as_ref())
                    .is_some_and(|popup| {
                        popup.policy == NativePopupPolicy::Menu
                            && !modal_owner.is_some_and(|modal| {
                                self.session.popup_ancestors(modal).any(|owner| owner == id)
                            })
                    })
            },
        );
        for id in dismiss {
            self.retire_popup(event_loop, id, false);
        }
    }

    #[cfg(target_os = "windows")]
    fn sync_native_popup_focus(&mut self, event_loop: &dyn ActiveEventLoop) {
        let changed: Vec<_> = self
            .session
            .windows
            .iter()
            .filter(|(_, window)| window.popup.is_some() && !window.retiring)
            .filter_map(|(&id, window)| {
                let focused = window.window.focused();
                (focused != window.has_focus()).then_some((id, focused))
            })
            .collect();
        for (id, focused) in changed {
            if let Some(window) = self.session.windows.get_mut(&id).filter(|w| !w.retiring) {
                window.set_focused(focused);
                self.focus_changed(event_loop, id, focused);
            }
        }
    }

    pub(super) fn sync_popups(&mut self, event_loop: &dyn ActiveEventLoop, owner: HostWindowId) {
        if let Some(window) = self.session.windows.get_mut(&owner) {
            sync_in_tree_popups(window, &mut self.session.surfaces, false);
        }
        let mut popups = std::mem::take(&mut self.window_ids);
        popups.extend(self.session.windows.iter().filter_map(|(&id, window)| {
            window
                .popup
                .as_ref()
                .filter(|popup| popup.request.owner == owner && !window.retiring)?;
            Some(id)
        }));
        for id in popups.drain(..) {
            if self.sync_popup(event_loop, id, true)
                && let Some(window) = self.session.windows.get(&id)
                && (window.extracted.is_none()
                    || window
                        .active
                        .and_then(|surface| {
                            self.session
                                .surfaces
                                .get(&surface)
                                .map(|(ui, _)| (surface, ui))
                        })
                        .is_some_and(|(surface, ui)| {
                            window.extracted != Some(ui.paint_identity(surface))
                                || ui.tree.has_dirty_visuals()
                        }))
            {
                window.request_redraw();
            }
        }
        self.window_ids = popups;
    }

    pub(super) fn sync_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        placement_only: bool,
    ) -> bool {
        match self.position_popup(id, placement_only) {
            Ok(()) => true,
            Err(HostError::PopupUnavailable) => {
                self.close_popup_at(event_loop, id);
                false
            }
            Err(error) => {
                self.app.on_error(id, &error.to_string());
                false
            }
        }
    }

    pub(super) fn refresh_popup_work_areas(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) {
        if self
            .popup_work_area_check
            .is_none_or(|deadline| deadline > now)
        {
            return;
        }
        // Work areas can change without a winit monitor or window event.
        let popups: Vec<_> = self
            .session
            .windows
            .iter()
            .filter_map(|(&id, window)| (!window.retiring && window.popup.is_some()).then_some(id))
            .collect();
        self.popup_work_area_check = None;
        self.session.monitor_work_areas.invalidate();
        for id in popups {
            if self.sync_popup(event_loop, id, true) {
                self.popup_work_area_check = Some(now + WORK_AREA_REFRESH);
            }
        }
    }

    fn position_popup(&mut self, id: HostWindowId, placement_only: bool) -> Result<(), HostError> {
        let host = &mut self.session;
        let limit = host.max_surface_extent();
        let window = host.windows.get(&id).ok_or(HostError::PopupUnavailable)?;
        let Some(popup) = window.popup.as_ref() else {
            return Ok(());
        };
        let owner_ui = host
            .popup_parent(popup)
            .ok_or(HostError::PopupUnavailable)?;
        let owner = &host.windows[&popup.request.owner];
        let ui = &host
            .surfaces
            .get(&popup.request.surface)
            .ok_or(HostError::PopupUnavailable)?
            .0;
        if window.pending.or(window.active) != Some(popup.request.surface)
            || !matches_popup_surface(popup.hop.presentation, id, ui)
            || !host.popup_route_is_live(popup.request.owner)
            || !popup.hop.opener_is_current(owner_ui)
        {
            return Err(HostError::PopupUnavailable);
        }
        let client = client_bounds(owner.window.as_ref()).ok_or(HostError::PopupUnavailable)?;
        let target = popup_target(
            host,
            owner,
            client,
            popup.request,
            live_opener_bounds(owner_ui, popup.hop.presentation.logical_opener),
        )
        .ok_or(HostError::PopupUnavailable)?;
        let zoom = owner.coordinates.zoom();
        let window = host
            .windows
            .get_mut(&id)
            .ok_or(HostError::PopupUnavailable)?;
        let popup = window.popup.as_ref().ok_or(HostError::PopupUnavailable)?;
        let ui = &mut host
            .surfaces
            .get_mut(&popup.request.surface)
            .ok_or(HostError::PopupUnavailable)?
            .0;
        let target_unchanged = target.same_constraints(popup.target);
        let frame = if target_unchanged && (placement_only || !ui.tree.has_dirty_visuals()) {
            if target.anchor == popup.target.anchor {
                popup.frame
            } else {
                let bounds = ui.tree.bounds(ui.root).ok_or(HostError::PopupUnavailable)?;
                target
                    .frame([bounds.width, bounds.height], popup.request.placement)
                    .ok_or(HostError::PopupUnavailable)?
            }
        } else if placement_only {
            window.extracted = None;
            window.request_redraw();
            return Ok(());
        } else {
            let mut input = popup.request.frame_input(ui.root, target, 0.0);
            input.viewport.root_font_size = window.frame_input(ui, 0.0).viewport.root_font_size;
            popup
                .request
                .measure_published(ui, &mut self.app, target, input, &mut host.text)?
        };
        if window.coordinates.zoom() != zoom {
            window.coordinates.set_zoom(zoom);
            window.extracted = None;
        }
        if !target_unchanged {
            window.extracted = None;
        }
        if frame.bounds.min() != popup.frame.bounds.min() {
            window
                .window
                .set_outer_position(desktop_position(frame.bounds));
        }
        let size_after_dpi = popup
            .dpi_resize_pending
            .then(|| window.window.surface_size());
        if frame.needs_resize(popup.frame, size_after_dpi)
            && let Some(size) = window
                .window
                .request_surface_size(desktop_size(frame.bounds))
        {
            window.resize(size, limit);
        }
        let popup = window.popup.as_mut().ok_or(HostError::PopupUnavailable)?;
        popup.target = target;
        popup.frame = frame;
        popup.dpi_resize_pending = false;
        Ok(())
    }
}

fn present_popup<T, C>(
    owner: &mut T,
    origin: Option<C>,
    native: impl FnOnce(&mut T, C) -> Result<(), HostError>,
    in_tree: impl FnOnce(&mut T) -> Result<(), HostError>,
) -> Result<(), HostError> {
    match origin {
        Some(origin) => native(owner, origin),
        None => in_tree(owner),
    }
}

fn sync_in_tree_popups(
    window: &mut NativeWindow,
    surfaces: &mut super::Surfaces,
    dismiss_on_blur: bool,
) {
    if window.in_tree_popups.0.is_empty() {
        return;
    }
    let owner_available = !window.retiring && window.window.is_minimized() != Some(true);
    let native_focus = dismiss_on_blur.then(|| window.has_focus());
    let ui = window.active_surface(surfaces).map(|(_, ui)| ui);
    if window
        .in_tree_popups
        .sync_owner(ui, owner_available, native_focus)
    {
        window.request_redraw();
    }
}

fn popup_dismissals(
    popups: &[(HostWindowId, HostWindowId)],
    focused: Option<HostWindowId>,
    owner_available: impl Fn(HostWindowId) -> bool,
    dismiss_on_blur: impl Fn(HostWindowId) -> bool,
) -> Vec<HostWindowId> {
    let ancestors = |window| {
        successors(Some(window), |&window| {
            popups
                .iter()
                .find_map(|&(popup, owner)| (window == popup).then_some(owner))
        })
    };
    let focused_owner = focused.and_then(|window| ancestors(window).last());
    popups
        .iter()
        .filter_map(|&(popup, owner)| {
            let mut owners = ancestors(owner);
            (dismiss_on_blur(popup) && owners.clone().last() != focused_owner
                || !owners.all(&owner_available))
            .then_some(popup)
        })
        .collect()
}

fn popup_target(
    host: &super::HostSession,
    owner: &NativeWindow,
    client: PhysicalRect,
    request: NativePopup,
    anchor: Option<Rect>,
) -> Option<Target> {
    let mut anchor = anchor?;
    if let Some(pane) = owner.pane_placement {
        anchor = anchor.translated([pane.layout_bounds.x, pane.layout_bounds.y]);
        anchor = anchor.intersection(pane.clip)?;
    }
    let anchor = desktop_anchor(
        anchor,
        owner.input_mapping(),
        client,
        owner.window.desktop_scale(),
    );
    let monitors = monitors(host, owner.window.as_ref());
    select_target(
        anchor,
        client,
        &monitors,
        request.working_area,
        owner.coordinates.zoom(),
        || {
            #[cfg(target_os = "linux")]
            {
                let monitor = owner.window.current_monitor()?;
                let position = monitor.position()?;
                PhysicalPoint::new(position.x.into(), position.y.into()).ok()
            }
            #[cfg(not(target_os = "linux"))]
            None
        },
    )
}

fn desktop_anchor(
    anchor: Rect,
    mapping: SurfaceMapping,
    client: PhysicalRect,
    backing: f64,
) -> Rect {
    let rect = mapping.physical_rect(anchor);
    let backing = backing as f32;
    Rect::new(
        client.x() as f32 + rect.x / backing,
        client.y() as f32 + rect.y / backing,
        rect.width / backing,
        rect.height / backing,
    )
}

fn select_target(
    anchor: Rect,
    client: PhysicalRect,
    monitors: &[MonitorWorkArea],
    working_area: Option<Rect>,
    zoom: f64,
    current_monitor_origin: impl FnOnce() -> Option<PhysicalPoint>,
) -> Option<Target> {
    let center = |rect: Rect| {
        PhysicalPoint::new(
            f64::from(rect.x) + f64::from(rect.width) * 0.5,
            f64::from(rect.y) + f64::from(rect.height) * 0.5,
        )
        .ok()
    };
    let find = |point| {
        monitors
            .iter()
            .find(|monitor| monitor.bounds.contains(point))
    };
    let monitor = find(center(anchor)?)
        .or_else(|| find(center(desktop_rect(client))?))
        .or_else(|| {
            let origin = current_monitor_origin()?;
            monitors
                .iter()
                .find(|monitor| monitor.bounds.min() == origin)
        })
        .or_else(|| monitors.iter().find(|monitor| monitor.is_primary))
        .or_else(|| monitors.first())?;
    let unit_scale = monitor.desktop_unit_scale.get();
    let backing = (monitor.scale_factor.get() / unit_scale) as f32;
    let area = if let Some(rect) = working_area {
        Rect::new(
            rect.x / backing,
            rect.y / backing,
            rect.width / backing,
            rect.height / backing,
        )
        .intersection(desktop_rect(monitor.bounds))?
    } else {
        desktop_rect(monitor.work_area)
    };
    Some(Target {
        anchor,
        area,
        scale: (unit_scale * zoom) as f32,
        backing,
    })
}

fn desktop_rect(bounds: PhysicalRect) -> Rect {
    Rect::new(
        bounds.x() as f32,
        bounds.y() as f32,
        bounds.width() as f32,
        bounds.height() as f32,
    )
}

fn anchor_bounds(ui: &HostedSurface, anchor: NodeId) -> Option<Rect> {
    let flags = SemanticsFlags::HIDDEN | SemanticsFlags::DISABLED;
    let tree = &ui.tree;
    let routed_root = successors(Some(anchor), |&node| tree.parent(node))
        .find(|&node| node == ui.root || tree.layers().is_layer_root(node))?;
    (routed_root == ui.root
        || tree.layer_surface(routed_root) == Some(ui.root)
            && tree.layer_open_generation(routed_root).is_some())
    .then_some(())?;
    if !tree.is_available(anchor)
        || tree.semantic_flags(ui.root).intersects(flags)
        || tree.semantic_flags(anchor).intersects(flags)
    {
        return None;
    }
    tree.visual_bounds(anchor)
}

fn popup_attributes(
    frame: Frame,
    #[cfg(target_os = "windows")] owner: &dyn Window,
) -> WindowAttributes {
    let attributes = WindowAttributes::default()
        .with_visible(false)
        .with_active(false)
        .with_decorations(false)
        .with_resizable(false)
        .with_window_level(WindowLevel::AlwaysOnTop)
        .with_surface_size(desktop_size(frame.bounds))
        .with_position(desktop_position(frame.bounds));
    #[cfg(target_os = "windows")]
    {
        use winit::platform::windows::WindowAttributesWindows;
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let mut platform = WindowAttributesWindows::default().with_skip_taskbar(true);
        if let Ok(RawWindowHandle::Win32(handle)) =
            owner.window_handle().map(|handle| handle.as_raw())
        {
            platform = platform.with_owner_window(handle.hwnd.get() as *mut _);
        }
        attributes.with_platform_attributes(Box::new(platform))
    }
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::{WindowAttributesX11, WindowType};
        attributes.with_platform_attributes(Box::new(
            WindowAttributesX11::default().with_x11_window_type(vec![WindowType::PopupMenu]),
        ))
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    attributes
}

#[cfg(test)]
#[path = "../../tests/support/native_popup.rs"]
mod tests;

#[cfg(test)]
mod presence_tests {
    use super::*;
    use fret_core::{NodeKind, NodeStyle, UiTree, layout::Length, text::TextLayoutCache};

    #[test]
    fn reopening_a_parent_layer_invalidates_a_native_child_even_without_a_modal() {
        fn surface() -> HostedSurface {
            let mut tree = UiTree::new();
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            tree.node_mut(root)
                .unwrap()
                .set_bounds(Rect::new(0.0, 0.0, 120.0, 90.0))
                .unwrap();
            HostedSurface::new(tree, Default::default(), Default::default(), root)
        }

        let [main, mut parent, child] = std::array::from_fn(|_| surface());
        let (p, q) = (HostWindowId(2), HostWindowId(3));
        let issue = |id, child: &HostedSurface, parent: &HostedSurface, anchor| {
            let mut hop = NativePopupHop::new(id, child, popup_opener(parent, anchor).unwrap());
            hop.presentation.presented = true;
            hop
        };
        let parent_edge = issue(p, &parent, &main, main.root);
        let layer = parent.tree.spawn(NodeKind::Box, NodeStyle::default());
        let anchor = parent
            .tree
            .spawn_child(layer, NodeKind::Box, NodeStyle::default())
            .unwrap();
        parent
            .tree
            .node_mut(anchor)
            .unwrap()
            .set_bounds(Rect::new(8.0, 8.0, 64.0, 28.0))
            .unwrap();
        let popover = Layer::new(layer, LayerKind::Popover).with(|layer| {
            layer.anchor = Some(parent.root);
        });
        parent.tree.open_layer(parent.root, popover).unwrap();
        let opening = parent.tree.layer_open_generation(layer).unwrap();
        let edge = issue(q, &child, &parent, anchor);
        let authorized = |parent: &HostedSurface| {
            authorizes_popup_hop(edge, q, &child, parent)
                && authorizes_popup_hop(parent_edge, p, parent, &main)
        };
        assert!(authorized(&parent));
        assert!(parent.tree.close_layer(layer));
        assert!(!authorized(&parent));
        parent.tree.open_layer(parent.root, popover).unwrap();
        assert_ne!(parent.tree.layer_open_generation(layer), Some(opening));
        assert_eq!(
            parent.tree.occupant_id(anchor),
            Some(edge.presentation.logical_opener)
        );
        assert!(!authorized(&parent));
        assert!(authorizes_popup_hop(
            issue(q, &child, &parent, anchor),
            q,
            &child,
            &parent
        ));
    }

    #[test]
    fn close_popup_retires_fallback_and_preserves_its_reopen_reservation() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let anchor = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(64.0);
                    style.height = Length::Px(28.0);
                }),
            )
            .unwrap();
        let fallback_root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let request = NativePopup {
            owner: HostWindowId::PRIMARY,
            surface: SurfaceId(4),
            anchor,
            placement: Placement::default(),
            working_area: None,
            fallback_root,
        };
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let mut popups = InTreePopups::default();
        let mut text = TextLayoutCache::new();
        let screen = UiSurface::ScreenOverlay {
            width: 320.0,
            height: 240.0,
            scale_factor: 1.0,
        };
        ui.step(
            super::super::frame_input(root, screen, 0.0),
            &mut text,
            None,
        )
        .unwrap();

        popups
            .open(&mut ui, request, NativePopupPolicy::Menu)
            .unwrap();
        ui.tree.set_exit_transition(fallback_root, true);
        assert!(popups.close(&mut ui, request.surface));
        assert!(popups.can_reopen(&ui, request));
        assert!(popups.contains(&ui, request.surface));
        let exit_epoch = ui.tree.transition_epoch(fallback_root).unwrap();
        assert!(!popups.close(&mut ui, request.surface));
        assert_eq!(ui.tree.transition_epoch(fallback_root), Some(exit_epoch));

        ui.tree.finish_exit_transition(fallback_root);
        popups
            .open(&mut ui, request, NativePopupPolicy::NonActivating)
            .unwrap();
        let _ = ui.tree.tick_animations(0.0);
        assert_eq!(ui.tree.layer_surface(fallback_root), Some(root));
        assert!(!popups.can_reopen(&ui, request));
        assert_ne!(ui.tree.transition_epoch(fallback_root), Some(exit_epoch));
        assert_eq!(popups.0.len(), 1);
        assert!(!popups.sync_owner(Some(&mut ui), true, Some(false)));

        assert!(popups.close(&mut ui, request.surface));
        ui.tree.finish_exit_transition(fallback_root);
        let _ = ui.tree.tick_animations(0.0);
        assert!(!popups.contains(&ui, request.surface));
        popups
            .open(&mut ui, request, NativePopupPolicy::Menu)
            .unwrap();
        assert!(popups.close(&mut ui, request.surface));
        assert!(popups.sync_owner(Some(&mut ui), false, None));
        assert_eq!(ui.tree.layer_surface(fallback_root), None);
        assert!(popups.0.is_empty());
    }
}
