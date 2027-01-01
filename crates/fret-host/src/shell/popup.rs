use std::iter::successors;
use std::time::Instant;

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect};
use fret_core::behaviors::{
    FloatingEngine, GeometryInput, Layer, LayerKind, OpenPresentation, OpeningId,
    OutsidePressPolicy, Placement, PlacementPipeline, PlacementSize, PlacementTarget,
    PopupHopCredential,
};
use fret_core::input::PointerPhase;
use fret_core::layout::RootSizing;
use fret_core::semantics::SemanticsFlags;
use fret_core::{InputDeviceId, NodeId, OccupantId, PointerButton, PointerId, PseudoState, TreeId};
use fret_data::frame::SurfaceFrameInput;
use fret_render::{Rect, SurfaceMapping, UiSurface};
use winit::dpi::{PhysicalPosition, PhysicalSize};
#[cfg(target_os = "windows")]
use winit::window::Window;
use winit::window::{WindowAttributes, WindowLevel};
use winit::{error::CreateWindowError, event_loop::ActiveEventLoop};

use super::docking::native_dock::{
    WORK_AREA_REFRESH, client_bounds, desktop_position, desktop_size, monitors,
};
use super::driver::{Driver, remove_surface};
use super::window::{NativeWindow, PlatformWindowSeam, set_popup_transition_visibility};
use super::{HostApp, HostEnvironment, HostError, HostedSurface, SurfaceCoordinates};
use crate::{HostWindowId, SurfaceId};

/// Presents a popup in a borderless window when global positioning is available.
/// Otherwise, presents an anchored popover in the owner's active surface.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct NativePopup {
    /// Window that owns the popup.
    pub owner: HostWindowId,
    /// Surface to present in a separate window.
    pub surface: SurfaceId,
    /// Node used to position the popup.
    pub anchor: NodeId,
    /// Alignment and collision handling for the popup.
    pub placement: Placement,
    /// Overrides the work area in the selected monitor's physical coordinates.
    /// On macOS the origin and extent use that monitor's backing scale.
    pub working_area: Option<Rect>,
    /// Detached or parked popup content in the owner's active `UiTree`.
    /// Its actions and layout use the owner surface. The app retains the subtree for reuse.
    pub fallback_root: NodeId,
}

/// Identifies one presentation of a popup, including an in-tree fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupOpening {
    surface: SurfaceId,
    kind: PopupOpeningKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PopupOpeningKind {
    Native {
        window: HostWindowId,
        tree: fret_core::TreeId,
    },
    InTree {
        owner: HostWindowId,
        opening: OpeningId,
    },
    WindowOverlay {
        overlay_surface: SurfaceId,
        opening: OpeningId,
    },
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

impl NativePopupPolicy {
    fn outside_press(self) -> Option<OutsidePressPolicy> {
        (self == Self::Menu).then_some(OutsidePressPolicy::Intentional)
    }
}

#[derive(Clone, Copy)]
struct PopupOutsidePress {
    device: InputDeviceId,
    button: PointerButton,
    pressed_in: HostWindowId,
    popup: Option<HostWindowId>,
}

#[derive(Clone, Copy)]
struct OverlayOutsidePress {
    device: InputDeviceId,
    button: PointerButton,
    pressed_in: HostWindowId,
    menu: Option<SurfaceId>,
}

#[derive(Default)]
pub(super) struct PopupOutsidePresses {
    native: Vec<PopupOutsidePress>,
    overlay: Vec<OverlayOutsidePress>,
}

#[derive(Debug, PartialEq, Eq)]
enum OutsidePressRoute {
    Pass,
    Consume,
    Dismiss(HostWindowId),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum OverlayOutsidePressRoute {
    Pass,
    Consume,
    Dismiss(SurfaceId),
}

impl PopupOutsidePresses {
    pub(super) fn cancel_window(&mut self, window: HostWindowId) {
        for press in &mut self.native {
            if press.pressed_in == window || press.popup == Some(window) {
                // Keep ownership of the release after losing dismissal authority.
                press.popup = None;
            }
        }
        for press in &mut self.overlay {
            if press.pressed_in == window {
                press.menu = None;
            }
        }
    }

    pub(super) fn cancel_overlay_menu(&mut self, popup_surface: SurfaceId) {
        for press in &mut self.overlay {
            if press.menu == Some(popup_surface) {
                // Keep ownership of the release after losing dismissal authority.
                press.menu = None;
            }
        }
    }

    fn tracks_release(&self, device: InputDeviceId, button: PointerButton) -> bool {
        self.native
            .iter()
            .any(|press| press.device == device && press.button == button && press.popup.is_some())
    }

    fn tracks_overlay_release(&self, device: InputDeviceId, button: PointerButton) -> bool {
        self.overlay
            .iter()
            .any(|press| press.device == device && press.button == button)
    }

    fn route(
        &mut self,
        hit: HostWindowId,
        (device, pointer): (InputDeviceId, PointerId),
        phase: PointerPhase,
        outside: Option<(HostWindowId, OutsidePressPolicy)>,
    ) -> OutsidePressRoute {
        let button = match phase {
            PointerPhase::Down(button) | PointerPhase::Up(button) => button,
            _ => return OutsidePressRoute::Pass,
        };
        let previous = (!matches!(pointer, PointerId::Touch(_)))
            .then(|| {
                self.native
                    .iter()
                    .position(|press| press.device == device && press.button == button)
            })
            .flatten()
            .map(|index| self.native.swap_remove(index));
        match phase {
            PointerPhase::Down(_) => {
                let Some((popup, policy)) = outside else {
                    return OutsidePressRoute::Pass;
                };
                if policy.dismisses_on_down(pointer) {
                    return OutsidePressRoute::Dismiss(popup);
                }
                self.native.push(PopupOutsidePress {
                    device,
                    button,
                    pressed_in: hit,
                    popup: Some(popup),
                });
                OutsidePressRoute::Consume
            }
            _ => match previous {
                Some(press) => match outside {
                    Some((popup, _)) if hit == press.pressed_in && press.popup == Some(popup) => {
                        OutsidePressRoute::Dismiss(popup)
                    }
                    _ => OutsidePressRoute::Consume,
                },
                None => OutsidePressRoute::Pass,
            },
        }
    }

    pub(super) fn route_overlay(
        &mut self,
        hit: HostWindowId,
        (device, pointer): (InputDeviceId, PointerId),
        phase: PointerPhase,
        outside: Option<(SurfaceId, OutsidePressPolicy)>,
    ) -> OverlayOutsidePressRoute {
        let button = match phase {
            PointerPhase::Down(button) | PointerPhase::Up(button) => button,
            _ => return OverlayOutsidePressRoute::Pass,
        };
        let previous = (!matches!(pointer, PointerId::Touch(_)))
            .then(|| {
                self.overlay
                    .iter()
                    .position(|press| press.device == device && press.button == button)
            })
            .flatten()
            .map(|index| self.overlay.swap_remove(index));
        match phase {
            PointerPhase::Down(_) => {
                let Some((menu, policy)) = outside else {
                    return OverlayOutsidePressRoute::Pass;
                };
                if policy.dismisses_on_down(pointer) {
                    return OverlayOutsidePressRoute::Dismiss(menu);
                }
                self.overlay.push(OverlayOutsidePress {
                    device,
                    button,
                    pressed_in: hit,
                    menu: Some(menu),
                });
                OverlayOutsidePressRoute::Consume
            }
            _ => match previous {
                Some(press) => match outside {
                    Some((menu, _)) if hit == press.pressed_in && press.menu == Some(menu) => {
                        OverlayOutsidePressRoute::Dismiss(menu)
                    }
                    _ => OverlayOutsidePressRoute::Consume,
                },
                None => OverlayOutsidePressRoute::Pass,
            },
        }
    }
}

impl NativePopup {
    /// Anchors a popup with an in-tree fallback and the monitor's default work area.
    pub fn new(
        owner: HostWindowId,
        surface: SurfaceId,
        anchor: NodeId,
        placement: Placement,
        fallback_root: NodeId,
    ) -> Self {
        Self {
            owner,
            surface,
            anchor,
            placement,
            working_area: None,
            fallback_root,
        }
    }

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
        profiler: Option<&mut dyn fret_render::ProfilerSink>,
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
        self.measure_published(ui, app, target, input, text, profiler)
    }

    fn measure_published(
        self,
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        target: Target,
        input: SurfaceFrameInput,
        text: &mut fret_core::text::TextLayoutCache,
        profiler: Option<&mut dyn fret_render::ProfilerSink>,
    ) -> Result<Frame, HostError> {
        let _layout = fret_render::ProfileGuard::new(profiler, fret_render::ProfileSpan::Layout);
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
    measured: [f32; 2],
}

impl Frame {
    fn needs_resize(self, previous: Self, size_after_dpi: Option<PhysicalSize<u32>>) -> bool {
        self.bounds.width() != previous.bounds.width()
            || self.bounds.height() != previous.bounds.height()
            || size_after_dpi.is_some_and(|size| size != self.size)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Target {
    anchor: Rect,
    area: Rect,
    // Desktop units per Fret logical unit and backing pixels per desktop unit.
    scale: f32,
    backing: f32,
    dpi: f64,
    rtl: bool,
}

impl Target {
    fn logical_extent(self) -> [f32; 2] {
        [self.area.width / self.scale, self.area.height / self.scale]
    }

    fn same_constraints(self, previous: Self) -> bool {
        self.area == previous.area
            && self.scale == previous.scale
            && self.backing == previous.backing
            && self.dpi == previous.dpi
    }

    fn frame(self, size: [f32; 2], placement: Placement) -> Option<Frame> {
        if size.into_iter().any(|v| !v.is_finite() || v <= 0.0) {
            return None;
        }
        let [width, height] = self.logical_extent();
        let anchor = Rect::new(
            (self.anchor.x - self.area.x) / self.scale,
            (self.anchor.y - self.area.y) / self.scale,
            self.anchor.width / self.scale,
            self.anchor.height / self.scale,
        );
        let input = GeometryInput::new(
            NodeId::default(),
            PlacementTarget::Rect(anchor),
            Rect::new(0.0, 0.0, width, height),
            size,
        )
        .with_rtl(self.rtl);
        let pipeline = PlacementPipeline::from_placement(placement, PlacementSize::empty(), true);
        let plan = FloatingEngine::resolve(input, &pipeline);
        let caps = plan.constraints().max();
        let fitted = std::array::from_fn(|axis| size[axis].min(caps[axis].unwrap_or(f32::MAX)));
        let rect = FloatingEngine::finish(&plan, fitted).placed()?.bounds;
        let [width, height] =
            [rect.width, rect.height].map(|v| (v * self.scale * self.backing).floor() as u32);
        if width == 0 || height == 0 {
            return None;
        }
        Some(Frame {
            bounds: PhysicalRect::new(
                f64::from(self.area.x) + f64::from(rect.x * self.scale),
                f64::from(self.area.y) + f64::from(rect.y * self.scale),
                f64::from(width) / f64::from(self.backing),
                f64::from(height) / f64::from(self.backing),
            )
            .ok()?,
            size: PhysicalSize::new(width, height),
            measured: size,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PopupContentRevision {
    tree: TreeId,
    root: NodeId,
    layout: u64,
    geometry: u64,
}

impl PopupContentRevision {
    fn read(ui: &HostedSurface) -> Self {
        Self {
            tree: ui.tree.id(),
            root: ui.root,
            layout: ui.tree.settled_layout_revision(),
            geometry: ui.tree.surface_geometry_revision(ui.root),
        }
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn matches_root(self, ui: &HostedSurface) -> bool {
        self.tree == ui.tree.id() && self.root == ui.root
    }
}

/// Geometry resolved from one destination and one measured content revision.
#[derive(Debug, Clone, Copy)]
struct PopupGeometryCommit {
    target: Target,
    content: PopupContentRevision,
    frame: Frame,
}

impl PopupGeometryCommit {
    fn matches_content(self, ui: &HostedSurface) -> bool {
        self.content == PopupContentRevision::read(ui)
            && ui.tree.has_settled_surface_layout(ui.root)
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    fn matches_backing(self, scale: f64, size: PhysicalSize<u32>) -> bool {
        scale == self.target.dpi && size == self.frame.size
    }

    fn update(
        self,
        target: Target,
        content: PopupContentRevision,
        invalidated: bool,
        placement: Placement,
        measure: impl FnOnce() -> Result<(Frame, PopupContentRevision), HostError>,
    ) -> Result<Self, HostError> {
        let (frame, content) =
            if invalidated || content != self.content || !target.same_constraints(self.target) {
                measure()?
            } else if target != self.target {
                (
                    target
                        .frame(self.frame.measured, placement)
                        .ok_or(HostError::PopupUnavailable)?,
                    content,
                )
            } else {
                return Ok(self);
            };
        Ok(Self {
            target,
            content,
            frame,
        })
    }
}

#[derive(Debug, Default)]
struct PopupBacking {
    requested_move: Option<(f64, PhysicalPoint)>,
    requested_size: Option<PhysicalSize<u32>>,
    dpi_changed: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum PopupBackingStep {
    Move,
    Resize,
    Wait,
    Ready,
}

impl PopupBacking {
    fn is_transitioning(&self) -> bool {
        self.requested_move.is_some()
    }

    fn prepare(
        &mut self,
        geometry: PopupGeometryCommit,
        scale: f64,
        size: PhysicalSize<u32>,
        at_destination: bool,
    ) -> PopupBackingStep {
        let frame = geometry.frame;
        // Win11 can apply a suggested rectangle after ScaleFactorChanged. Check the
        // destination position again once the DPI and backing extent have settled.
        if scale != geometry.target.dpi
            || self.is_transitioning() && size == frame.size && !at_destination
        {
            self.requested_size = None;
            let requested = (scale, frame.bounds.min());
            if self.requested_move == Some(requested) {
                return PopupBackingStep::Wait;
            }
            self.requested_move = Some(requested);
            return PopupBackingStep::Move;
        }
        if size == frame.size {
            self.requested_size = None;
            PopupBackingStep::Ready
        } else if self.requested_size == Some(frame.size) {
            PopupBackingStep::Wait
        } else {
            self.requested_size = Some(frame.size);
            PopupBackingStep::Resize
        }
    }

    fn on_scale_changed(
        &mut self,
        geometry: PopupGeometryCommit,
        scale: f64,
    ) -> Option<PhysicalSize<u32>> {
        self.dpi_changed = true;
        self.requested_size = None;
        (scale == geometry.target.dpi).then_some(geometry.frame.size)
    }
}

#[derive(Debug)]
pub(super) struct PopupWindow {
    request: NativePopup,
    policy: NativePopupPolicy,
    owner_surface: SurfaceId,
    hop: NativePopupHop,
    geometry: PopupGeometryCommit,
    pending_geometry: Option<PopupGeometryCommit>,
    backing: PopupBacking,
    content_invalidated: bool,
    focus_when_visible: bool,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    allow_in_tree_fallback: bool,
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    anchored_fallback: Option<super::AnchoredMenuPopup>,
}

impl PopupWindow {
    fn opening(&self, window: HostWindowId) -> PopupOpening {
        PopupOpening {
            surface: self.request.surface,
            kind: PopupOpeningKind::Native {
                window,
                tree: self.hop.presentation.tree(),
            },
        }
    }

    pub(super) fn coordinates(
        &self,
        native: SurfaceCoordinates,
        preparing_frame: bool,
    ) -> SurfaceCoordinates {
        let geometry = if preparing_frame {
            self.pending_geometry.unwrap_or(self.geometry)
        } else {
            self.geometry
        };
        SurfaceCoordinates::new(native.pixels, geometry.target.dpi, native.zoom())
    }

    pub(super) fn size_after_scale_change(&mut self, scale: f64) -> Option<PhysicalSize<u32>> {
        self.backing
            .on_scale_changed(self.pending_geometry.unwrap_or(self.geometry), scale)
    }

    pub(super) fn is_transitioning(&self) -> bool {
        self.backing.is_transitioning()
    }
}

#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
impl PopupWindow {
    pub(super) fn mark_presented(&mut self, id: HostWindowId, ui: &HostedSurface) {
        let hop = self.hop.presentation;
        self.hop.presentation = hop.with_presented(matches_popup_surface(hop, id, ui));
    }
}

impl NativeWindow {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn publish_popup_geometry(&mut self, ui: &HostedSurface) {
        let Some(popup) = &mut self.popup else { return };
        let Some(mut geometry) = popup.pending_geometry.take() else {
            return;
        };
        let transitioning = popup.backing.requested_move.take().is_some();
        if !transitioning && geometry.frame.bounds.min() != popup.geometry.frame.bounds.min() {
            self.window
                .set_outer_position(desktop_position(geometry.frame.bounds));
        }
        geometry.content = PopupContentRevision::read(ui);
        popup.geometry = geometry;
        if transitioning {
            set_popup_transition_visibility(self.window.as_ref(), true);
        }
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn popup_frame_is_current(&mut self, ui: &HostedSurface) -> bool {
        let Some(popup) = &mut self.popup else {
            return true;
        };
        let Some(geometry) = popup.pending_geometry else {
            return false;
        };
        // Store writes from before-frame hooks enter the next mount publication. The
        // current frame may still present while this surface's published layout is live.
        popup.content_invalidated = !geometry.matches_content(ui);
        let current = !popup.content_invalidated
            && geometry.matches_backing(self.window.scale_factor(), self.window.surface_size());
        if !current {
            self.request_redraw();
        }
        current
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn popup_layout_is_current(&mut self, ui: &HostedSurface) -> bool {
        let Some(popup) = &mut self.popup else {
            return true;
        };
        let Some(geometry) = popup.pending_geometry else {
            return false;
        };
        // The pane solve can advance the layout revision while installing the prepared extent.
        popup.content_invalidated =
            !geometry.content.matches_root(ui) || !ui.tree.has_settled_surface_layout(ui.root);
        let current = !popup.content_invalidated
            && geometry.matches_backing(self.window.scale_factor(), self.window.surface_size());
        if !current {
            self.request_redraw();
        }
        current
    }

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
            presentation: PopupHopCredential::new(
                false,
                child.tree.id(),
                child.root,
                logical_opener,
                id.0,
            ),
            owner_opening,
        }
    }

    fn opener_is_current(self, parent: &HostedSurface) -> bool {
        let occupant = self.presentation.logical_opener();
        popup_opener(parent, occupant.node()) == Some((occupant, self.owner_opening))
    }
}

fn matches_popup_surface(edge: PopupHopCredential, id: HostWindowId, ui: &HostedSurface) -> bool {
    edge.opening_generation() == id.0
        && edge.tree() == ui.tree.id()
        && edge.surface_root() == ui.root
        && ui.tree.is_available(ui.root)
}

pub(super) fn authorizes_popup_hop(
    hop: NativePopupHop,
    id: HostWindowId,
    child: &HostedSurface,
    parent: &HostedSurface,
) -> bool {
    hop.presentation.presented()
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
    let opening = tree
        .containing_opening(parent.root, opener)
        .map(|opening| opening.generation());
    Some((occupant, opening))
}

impl super::HostSession {
    fn popup_release_target(&self, source: HostWindowId, device: InputDeviceId) -> HostWindowId {
        let Some((window, point)) = self
            .windows
            .get(&source)
            .zip(self.drag.native.cursor(source, device).position)
        else {
            return source;
        };
        let Some(client) = client_bounds(window.window.as_ref()) else {
            return source;
        };
        popup_release_hit(
            source,
            point,
            client,
            window.window.desktop_scale(),
            self.windows.iter().filter_map(|(&id, window)| {
                let popup = window.popup.as_ref()?;
                (!popup.is_transitioning() && self.popup_route_is_live(id))
                    .then(|| Some((id, client_bounds(window.window.as_ref())?)))?
            }),
        )
    }

    pub(super) fn popup_ancestors(
        &self,
        window: HostWindowId,
    ) -> impl Iterator<Item = HostWindowId> + '_ {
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
        let presented = owner.active == Some(popup.owner_surface)
            || (popup.request.owner == HostWindowId::PRIMARY
                && self
                    .dock
                    .as_ref()
                    .is_some_and(|dock| dock.placement(popup.owner_surface).is_some()));
        if owner.retiring || !presented || owner.window.is_minimized() == Some(true) {
            return None;
        }
        Some(&self.surfaces.get(&popup.owner_surface)?.0)
    }
}

#[derive(Debug)]
struct InTreePopup {
    surface: SurfaceId,
    opening: OpeningId,
    policy: NativePopupPolicy,
}

impl InTreePopup {
    fn root(&self) -> NodeId {
        self.opening.root().node()
    }

    fn is_presented(&self, ui: &HostedSurface) -> bool {
        ui.tree.retained_opening_id(self.root()) == Some(self.opening)
            && ui.tree.layer_surface(self.root()) == Some(ui.root)
    }

    fn is_exiting(&self, ui: &HostedSurface) -> bool {
        ui.tree
            .pseudo_state(self.root())
            .contains(PseudoState::EXITING)
    }

    fn retire(&self, ui: &mut HostedSurface) -> bool {
        self.is_presented(ui) && ui.tree.retire_presentation(self.opening)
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
            layer.dismiss_on_backdrop = policy.outside_press().is_some();
            layer.outside_press = policy.outside_press().unwrap_or_default();
            // The window host dismisses the opening captured at the focus event.
            layer.prefer_anchor_focus_on_close = menu;
        });
        let opening = ui
            .tree
            .open_presentation(OpenPresentation::surface(ui.root, layer))
            .map_err(|_| HostError::PopupUnavailable)?;
        if let Some(popup) = self
            .0
            .iter_mut()
            .find(|popup| popup.surface == request.surface)
        {
            popup.opening = opening;
            popup.policy = policy;
        } else {
            self.0.push(InTreePopup {
                surface: request.surface,
                opening,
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
                && popup.root() == request.fallback_root
                && popup.is_presented(ui)
                && popup.is_exiting(ui)
        })
    }

    fn close(&mut self, ui: &mut HostedSurface, surface: SurfaceId) -> bool {
        self.close_matching(ui, surface, None)
    }

    fn close_matching(
        &mut self,
        ui: &mut HostedSurface,
        surface: SurfaceId,
        opening: Option<OpeningId>,
    ) -> bool {
        self.prune(ui);
        let closed = self
            .0
            .iter()
            .find(|popup| popup.surface == surface && opening.is_none_or(|id| id == popup.opening))
            .is_some_and(|popup| popup.retire(ui));
        self.prune(ui);
        closed
    }

    fn dismiss_blur(
        &mut self,
        ui: &mut HostedSurface,
        surface: SurfaceId,
        opening: OpeningId,
        focused: bool,
    ) -> bool {
        !focused
            && self.0.iter().any(|popup| {
                popup.surface == surface
                    && popup.opening == opening
                    && popup.policy == NativePopupPolicy::Menu
            })
            && self.close_matching(ui, surface, Some(opening))
    }

    pub(super) fn close_all(&mut self, ui: Option<&mut HostedSurface>) -> bool {
        let Some(ui) = ui else {
            self.0.clear();
            return false;
        };
        let mut closed = false;
        for popup in self.0.drain(..).rev() {
            if popup.is_presented(ui) {
                // Core's typed close accepts live openings. Finish a retained exit
                // using the root only after validating its retained credential.
                closed |=
                    ui.tree.close_presentation(popup.opening) || ui.tree.close_layer(popup.root());
            }
        }
        closed
    }

    fn prune(&mut self, ui: &HostedSurface) {
        self.0.retain(|popup| popup.is_presented(ui));
    }

    fn sync_owner(&mut self, ui: Option<&mut HostedSurface>, available: bool) -> bool {
        match ui {
            Some(ui) if available => {
                self.prune(ui);
                false
            }
            ui => self.close_all(ui),
        }
    }
}

impl super::HostSession {
    /// Captures the popup to use with `HostCommand::ClosePopupOpening` in deferred work.
    pub fn popup_opening(&self, surface: SurfaceId) -> Option<PopupOpening> {
        self.windows
            .iter()
            .filter(|(_, window)| !window.retiring)
            .find_map(|(&id, window)| {
                if let Some(popup) = window
                    .popup
                    .as_ref()
                    .filter(|popup| popup.request.surface == surface)
                {
                    return Some(popup.opening(id));
                }
                let (ui, _) = self.surfaces.get(&window.active?)?;
                let popup = window
                    .in_tree_popups
                    .0
                    .iter()
                    .find(|popup| popup.surface == surface && popup.is_presented(ui))?;
                Some(PopupOpening {
                    surface,
                    kind: PopupOpeningKind::InTree {
                        owner: id,
                        opening: popup.opening,
                    },
                })
            })
            .or_else(|| {
                self.overlay_menus.iter().find_map(|entry| {
                    (entry.popup_surface == surface
                        && self
                            .surfaces
                            .get(&entry.overlay_surface)
                            .is_some_and(|(ui, _)| entry.is_live(ui)))
                    .then_some(PopupOpening {
                        surface,
                        kind: PopupOpeningKind::WindowOverlay {
                            overlay_surface: entry.overlay_surface,
                            opening: entry.opening,
                        },
                    })
                })
            })
    }
}

impl<A: HostApp> Driver<A> {
    pub(super) fn open_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: NativePopup,
        policy: NativePopupPolicy,
    ) -> Result<(), HostError> {
        self.open_popup_inner(event_loop, None, request, policy, true)
    }

    pub(super) fn open_popup_from_surface(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        owner_surface: SurfaceId,
        request: NativePopup,
        policy: NativePopupPolicy,
        allow_in_tree_fallback: bool,
    ) -> Result<(), HostError> {
        self.open_popup_inner(
            event_loop,
            Some(owner_surface),
            request,
            policy,
            allow_in_tree_fallback,
        )
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn attach_anchored_popup_fallback(
        &mut self,
        surface: SurfaceId,
        fallback: super::AnchoredMenuPopup,
    ) {
        if let Some(popup) = self
            .session
            .windows
            .values_mut()
            .filter(|window| !window.retiring)
            .find_map(|window| {
                window
                    .popup
                    .as_mut()
                    .filter(|popup| popup.request.surface == surface)
            })
        {
            popup.anchored_fallback = Some(fallback);
        }
    }

    fn open_popup_inner(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        owner_surface_override: Option<SurfaceId>,
        request: NativePopup,
        policy: NativePopupPolicy,
        allow_in_tree_fallback: bool,
    ) -> Result<(), HostError> {
        if self
            .session
            .modal_blocks_target(request.owner, owner_surface_override)
        {
            return Err(HostError::PopupUnavailable);
        }
        let host = &self.session;
        if host.surface_is_reserved_for_presentation(request.surface)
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
                                && (!allow_in_tree_fallback
                                    || id != request.owner
                                    || !window.in_tree_popups.can_reopen(ui, request))
                        })
            })
        {
            return Err(HostError::PopupAlreadyOpen(request.surface));
        }
        self.open_unpresented_popup(
            event_loop,
            owner_surface_override,
            request,
            policy,
            allow_in_tree_fallback,
        )
    }

    fn open_unpresented_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        owner_surface_override: Option<SurfaceId>,
        request: NativePopup,
        policy: NativePopupPolicy,
        allow_in_tree_fallback: bool,
    ) -> Result<(), HostError> {
        let registered = self.session.surfaces.contains_key(&request.surface);
        self.session
            .restore_surface(&mut self.app, request.surface)?;
        let result = self.present_admitted_popup(
            event_loop,
            owner_surface_override,
            request,
            policy,
            allow_in_tree_fallback,
        );
        if !registered && self.session.window_for_surface(request.surface).is_none() {
            remove_surface(&mut self.app, &mut self.session.surfaces, request.surface);
        }
        result
    }

    fn present_admitted_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        owner_surface_override: Option<SurfaceId>,
        request: NativePopup,
        policy: NativePopupPolicy,
        allow_in_tree_fallback: bool,
    ) -> Result<(), HostError> {
        let host = &self.session;
        let owner = host
            .windows
            .get(&request.owner)
            .filter(|owner| !owner.retiring && owner.window.is_minimized() != Some(true))
            .ok_or(HostError::PopupUnavailable)?;
        let owner_surface = match owner_surface_override {
            Some(surface) => {
                let presented = owner.active == Some(surface)
                    || (request.owner == HostWindowId::PRIMARY
                        && host
                            .dock
                            .as_ref()
                            .is_some_and(|dock| dock.placement(surface).is_some()));
                if !presented {
                    return Err(HostError::PopupUnavailable);
                }
                surface
            }
            None => owner.active.ok_or(HostError::PopupUnavailable)?,
        };
        let owner_ui = &host
            .surfaces
            .get(&owner_surface)
            .ok_or(HostError::PopupUnavailable)?
            .0;
        if popup_opener(owner_ui, request.anchor).is_none() {
            return Err(HostError::PopupUnavailable);
        }
        if allow_in_tree_fallback
            && owner.active == Some(owner_surface)
            && owner.in_tree_popups.can_reopen(owner_ui, request)
        {
            return self.open_in_tree_popup(request, policy);
        }
        // Wayland reports an unavailable client origin for top-level windows.
        let client = client_bounds(owner.window.as_ref());
        present_popup(
            self,
            client,
            |driver, client| {
                driver.open_positioned_popup(
                    event_loop,
                    request,
                    policy,
                    owner_surface,
                    client,
                    allow_in_tree_fallback,
                )
            },
            |driver| {
                if allow_in_tree_fallback
                    && driver
                        .session
                        .windows
                        .get(&request.owner)
                        .is_some_and(|window| window.active == Some(owner_surface))
                {
                    driver.open_in_tree_popup(request, policy)
                } else {
                    Err(HostError::PopupUnavailable)
                }
            },
        )
    }

    pub(super) fn open_in_tree_popup(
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
        self.session.bump_menu_popup_epoch();
        self.check_popup_lifetimes = true;
        self.deliver_popup_opening(request.surface);
        Ok(())
    }

    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn recover_popup_presentation(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        error: HostError,
    ) -> Result<(), HostError> {
        let Some(popup) = self
            .session
            .windows
            .get(&id)
            .and_then(|window| window.popup.as_ref())
            .filter(|popup| !popup.hop.presentation.presented())
        else {
            return Err(error);
        };
        match PopupCreationError::from_window(error) {
            PopupCreationError::Fatal(error) => Err(error),
            PopupCreationError::Recoverable => {
                let PopupWindow {
                    request,
                    policy,
                    owner_surface,
                    hop,
                    allow_in_tree_fallback,
                    ..
                } = *popup;
                let anchored_fallback = popup.anchored_fallback.clone();
                let current = self
                    .session
                    .popup_parent(popup)
                    .is_some_and(|owner| hop.opener_is_current(owner))
                    && !self
                        .session
                        .modal_blocks_target(request.owner, Some(owner_surface));
                self.retire_popup(event_loop, id, false);
                if current {
                    if allow_in_tree_fallback {
                        self.open_in_tree_popup(request, policy)?;
                    } else if let Some(anchored) = anchored_fallback {
                        match anchored.fallback() {
                            super::MenuPopupFallback::NativeOnly => {
                                self.session.bump_menu_popup_epoch();
                                return Err(HostError::PopupUnavailable);
                            }
                            super::MenuPopupFallback::WindowOverlay => {
                                if let Err(err) =
                                    self.open_overlay_menu_in_driver(event_loop, &anchored)
                                {
                                    self.session.bump_menu_popup_epoch();
                                    return Err(err);
                                }
                            }
                            super::MenuPopupFallback::Auto => {
                                match self.open_overlay_menu_in_driver(event_loop, &anchored) {
                                    Ok(_) => {}
                                    Err(HostError::PopupUnavailable) => {
                                        if let Some(fallback_root) = anchored.fallback_root()
                                            && self
                                                .session
                                                .windows
                                                .get(&anchored.owner())
                                                .is_some_and(|window| {
                                                    window.active == Some(anchored.anchor_surface())
                                                })
                                        {
                                            let mut native = anchored.to_native_popup();
                                            native.fallback_root = fallback_root;
                                            if let Err(err) =
                                                self.open_in_tree_popup(native, anchored.policy())
                                            {
                                                self.session.bump_menu_popup_epoch();
                                                return Err(err);
                                            }
                                        } else {
                                            self.session.bump_menu_popup_epoch();
                                            return Err(HostError::PopupUnavailable);
                                        }
                                    }
                                    Err(err) => {
                                        self.session.bump_menu_popup_epoch();
                                        return Err(err);
                                    }
                                }
                            }
                        }
                    } else {
                        self.session.bump_menu_popup_epoch();
                        return Err(HostError::PopupUnavailable);
                    }
                }
                Ok(())
            }
        }
    }

    fn open_positioned_popup(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: NativePopup,
        policy: NativePopupPolicy,
        owner_surface: SurfaceId,
        client: PhysicalRect,
        #[cfg_attr(
            not(any(feature = "backend-cpu", feature = "backend-wgpu")),
            allow(unused_variables)
        )]
        allow_in_tree_fallback: bool,
    ) -> Result<(), PopupCreationError> {
        let host = &mut self.session;
        let owner = &host.windows[&request.owner];
        let owner_ui = &host
            .surfaces
            .get(&owner_surface)
            .ok_or(HostError::PopupUnavailable)?
            .0;
        let opener = popup_opener(owner_ui, request.anchor).ok_or(HostError::PopupUnavailable)?;
        let target = popup_target(host, owner, client, request, owner_surface, owner_ui)
            .ok_or(PopupCreationError::Recoverable)?;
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
        let (ui, _) = host
            .surfaces
            .get_mut(&request.surface)
            .ok_or(HostError::MissingSurface(request.surface))?;
        let geometry = request
            .measure(
                ui,
                &mut self.app,
                target,
                (&environment, zoom),
                &mut host.text,
                super::profile_sink(&mut host.profiler),
            )
            .map(|frame| PopupGeometryCommit {
                target,
                content: PopupContentRevision::read(ui),
                frame,
            })
            .map_err(|error| match error {
                HostError::PopupUnavailable => PopupCreationError::Recoverable,
                error => PopupCreationError::Fatal(error),
            })?;
        let id = HostWindowId(host.next_window);
        host.next_window += 1;
        self.open_independent(
            event_loop,
            request.surface,
            id,
            popup_attributes(
                geometry.frame,
                #[cfg(target_os = "windows")]
                owner_window.as_ref(),
            ),
            options,
        )
        .map_err(PopupCreationError::from_window)?;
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
            geometry,
            pending_geometry: None,
            backing: PopupBacking::default(),
            content_invalidated: false,
            focus_when_visible: false,
            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
            allow_in_tree_fallback,
            #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
            anchored_fallback: None,
        });
        self.session.bump_menu_popup_epoch();
        self.popup_work_area_check
            .get_or_insert_with(|| Instant::now() + WORK_AREA_REFRESH);
        self.check_popup_lifetimes = true;
        self.deliver_popup_opening(request.surface);
        Ok(())
    }

    pub(super) fn deliver_popup_opening(&mut self, surface: SurfaceId) {
        if let Some(opening) = self.session.popup_opening(surface) {
            self.app.on_popup_opened(surface, opening);
        }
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
        let mut closed = false;
        for window in host.windows.values_mut().filter(|window| !window.retiring) {
            if let Some((_, ui)) = window.active_surface(&mut host.surfaces)
                && window.in_tree_popups.close(ui, surface)
            {
                window.request_redraw();
                closed = true;
                break;
            }
        }
        if closed {
            host.bump_menu_popup_epoch();
        }
    }

    pub(super) fn close_popup_opening(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        popup: PopupOpening,
    ) {
        match popup.kind {
            PopupOpeningKind::Native { window, .. } => {
                if self
                    .session
                    .windows
                    .get(&window)
                    .and_then(|window| window.popup.as_ref())
                    .is_some_and(|current| current.opening(window) == popup)
                {
                    self.close_popup_at(event_loop, window);
                }
            }
            PopupOpeningKind::InTree { .. } => self.close_in_tree_opening(popup, false),
            PopupOpeningKind::WindowOverlay {
                overlay_surface,
                opening,
            } => {
                let _ = self.close_overlay_menu_opening_in_driver(
                    event_loop,
                    overlay_surface,
                    opening,
                    true,
                );
            }
        }
    }

    fn close_in_tree_opening(&mut self, popup: PopupOpening, blurred: bool) {
        let PopupOpeningKind::InTree { owner, opening } = popup.kind else {
            return;
        };
        let host = &mut self.session;
        if let Some(window) = super::window::live_window(&mut host.windows, owner)
            && let Some((_, ui)) = window.active_surface(&mut host.surfaces)
        {
            let focused = window.has_focus();
            let closed = if blurred {
                window
                    .in_tree_popups
                    .dismiss_blur(ui, popup.surface, opening, focused)
            } else {
                window
                    .in_tree_popups
                    .close_matching(ui, popup.surface, Some(opening))
            };
            if closed {
                window.request_redraw();
                host.bump_menu_popup_epoch();
            }
        }
    }

    pub(super) fn capture_popup_blurs(&mut self, id: HostWindowId, focused: bool) {
        if !focused {
            if let Some(window) = self.session.windows.get(&id) {
                for popup in window
                    .in_tree_popups
                    .0
                    .iter()
                    .rev()
                    .filter(|popup| popup.policy == NativePopupPolicy::Menu)
                {
                    let opening = PopupOpening {
                        surface: popup.surface,
                        kind: PopupOpeningKind::InTree {
                            owner: id,
                            opening: popup.opening,
                        },
                    };
                    if !self.popup_blurs.contains(&opening) {
                        self.popup_blurs.push(opening);
                    }
                }
            }
            for entry in self
                .session
                .overlay_menus
                .iter()
                .rev()
                .filter(|entry| entry.owner == id && entry.policy == NativePopupPolicy::Menu)
            {
                let blur = (entry.popup_surface, entry.opening);
                if !self.overlay_menu_blurs.contains(&blur) {
                    self.overlay_menu_blurs.push(blur);
                }
            }
        }
        // Native windows have a dedicated identity for each opening.
        for (&id, window) in &self.session.windows {
            if let Some(popup) = window.popup.as_ref().filter(|_| !window.retiring)
                && popup.policy == NativePopupPolicy::Menu
            {
                let opening = popup.opening(id);
                if !self.popup_blurs.contains(&opening) {
                    self.popup_blurs.push(opening);
                }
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
        self.popup_outside_presses.cancel_window(id);
        self.drop_frame(event_loop, id);
        self.session.retire(event_loop, id);
        self.suspend(event_loop, popup.request.surface);
        self.sync_popups(event_loop, id);
        self.session.bump_menu_popup_epoch();
        self.session.modal_input_lock();
        if restore_focus && authorized && (focused || popup.policy == NativePopupPolicy::Menu) {
            self.restore_popup_opener(event_loop, popup, focused);
        }
        self.check_popup_lifetimes = true;
        true
    }

    fn restore_popup_opener(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        popup: PopupWindow,
        activate: bool,
    ) {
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
                .set_focus_in(ui.root, popup.hop.presentation.logical_opener().node());
            if activate && !window.window.focused() {
                window.focus_popup_family();
            }
            window.request_redraw();
            return;
        }
        if owner == HostWindowId::PRIMARY
            && self
                .session
                .dock
                .as_ref()
                .is_some_and(|dock| dock.placement(popup.owner_surface).is_some())
        {
            self.focus_dock_surface(event_loop, popup.owner_surface);
            if let Some((ui, _)) = self.session.surfaces.get_mut(&popup.owner_surface) {
                let _ = ui
                    .tree
                    .set_focus_in(ui.root, popup.hop.presentation.logical_opener().node());
            }
            if let Some(window) = super::window::live_window(&mut self.session.windows, owner) {
                if activate && !window.window.focused() {
                    window.focus_popup_family();
                }
                window.request_redraw();
            }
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
        if self.session.windows.get(&id).is_some_and(|window| {
            window
                .popup
                .as_ref()
                .is_some_and(|popup| popup.policy == NativePopupPolicy::Menu)
        }) && self.close_popup_at(event_loop, id)
        {
            return true;
        }
        self.dismiss_window_overlay_menu_on_escape(event_loop, id)
    }

    pub(super) fn route_popup_outside_press(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        hit: HostWindowId,
        contact: (InputDeviceId, PointerId),
        phase: PointerPhase,
    ) -> bool {
        // A captured mouse release is delivered to the press window even after the
        // cursor crosses a native popup. Use the position from the release event.
        let hit = if let PointerPhase::Up(button) = phase
            && contact.1 == PointerId::Mouse
            && self.popup_outside_presses.tracks_release(contact.0, button)
        {
            self.session.popup_release_target(hit, contact.0)
        } else {
            hit
        };
        let outside = self
            .session
            .windows
            .iter()
            .filter_map(|(&id, window)| {
                let popup = window.popup.as_ref()?;
                let policy = popup.policy.outside_press()?;
                (!window.retiring
                    && self.session.popup_route_is_live(id)
                    && self
                        .session
                        .popup_ancestors(hit)
                        .any(|owner| owner == popup.request.owner)
                    && !self
                        .session
                        .popup_ancestors(hit)
                        .any(|ancestor| ancestor == id))
                .then_some((id, policy))
            })
            .max_by_key(|&(id, _)| id);
        match self
            .popup_outside_presses
            .route(hit, contact, phase, outside)
        {
            OutsidePressRoute::Pass => {}
            OutsidePressRoute::Consume => return true,
            OutsidePressRoute::Dismiss(popup) => {
                self.retire_popup(event_loop, popup, true);
                return true;
            }
        }
        let button = match phase {
            PointerPhase::Down(button) | PointerPhase::Up(button) => Some(button),
            _ => None,
        };
        if hit == HostWindowId::PRIMARY
            && contact.1 == PointerId::Mouse
            && (self.session.has_active_overlay_menu(hit)
                || button.is_some_and(|button| {
                    self.popup_outside_presses
                        .tracks_overlay_release(contact.0, button)
                }))
        {
            let window_point = self.session.windows.get(&hit).and_then(|window| {
                let pos = self
                    .session
                    .drag
                    .native
                    .cursor(hit, contact.0)
                    .position
                    .or(window.cursor)?;
                let mapping = window.input_mapping();
                let logical = mapping.logical_point([pos.x as f32, pos.y as f32]);
                mapping.contains_logical_point(logical).then_some(logical)
            });
            return self.route_overlay_menu_outside_press_with_point(
                event_loop,
                hit,
                contact,
                phase,
                window_point,
            );
        }
        false
    }

    pub(super) fn route_overlay_menu_outside_press_with_point(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        hit: HostWindowId,
        contact: (InputDeviceId, PointerId),
        phase: PointerPhase,
        window_point: Option<[f32; 2]>,
    ) -> bool {
        let button = match phase {
            PointerPhase::Down(button) | PointerPhase::Up(button) => button,
            _ => return false,
        };
        if hit != HostWindowId::PRIMARY
            || (!self.session.has_active_overlay_menu(hit)
                && !self
                    .popup_outside_presses
                    .tracks_overlay_release(contact.0, button))
        {
            return false;
        }
        let outside = window_point
            .and_then(|point| self.session.overlay_menu_outside_press_target(hit, point));
        match self
            .popup_outside_presses
            .route_overlay(hit, contact, phase, outside)
        {
            OverlayOutsidePressRoute::Pass => false,
            OverlayOutsidePressRoute::Consume => true,
            OverlayOutsidePressRoute::Dismiss(popup_surface) => {
                self.dismiss_overlay_menu_from_driver(event_loop, popup_surface, true);
                if contact.1 == PointerId::Mouse
                    && let Some(point) = window_point
                {
                    self.overlay_hover_dirty = false;
                    self.rehit_released_mouse(event_loop, hit, contact.0, point);
                }
                true
            }
        }
    }

    pub(super) fn dismiss_inactive_popups(&mut self, event_loop: &dyn ActiveEventLoop) {
        #[cfg(target_os = "windows")]
        self.sync_native_popup_focus(event_loop);
        let overlay_blurs = std::mem::take(&mut self.overlay_menu_blurs);
        let _ = self.reconcile_overlay_menus(event_loop);
        let mut blurs = std::mem::take(&mut self.popup_blurs);
        for &popup in &blurs {
            self.close_in_tree_opening(popup, true);
        }
        let modal_owner = self.session.modal_input_lock().map(|lock| lock.window);
        for window in self.session.windows.values_mut() {
            sync_in_tree_popups(window, &mut self.session.surfaces);
        }
        let windows = &self.session.windows;
        let popups: Vec<_> = windows
            .iter()
            .filter_map(|(&id, window)| {
                let popup = window.popup.as_ref().filter(|_| !window.retiring)?;
                Some((id, popup.request.owner))
            })
            .collect();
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
                        blurs.contains(&popup.opening(id))
                            && !modal_owner.is_some_and(|modal| {
                                self.session.popup_ancestors(modal).any(|owner| owner == id)
                            })
                    })
            },
        );
        blurs.clear();
        self.popup_blurs = blurs;
        for id in dismiss {
            self.retire_popup(event_loop, id, false);
        }
        self.dismiss_inactive_overlay_menus(event_loop, &overlay_blurs);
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
        if owner == HostWindowId::PRIMARY {
            let _ = self.reconcile_overlay_menus(event_loop);
        }
        if let Some(window) = self.session.windows.get_mut(&owner) {
            sync_in_tree_popups(window, &mut self.session.surfaces);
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
            Ok(ready) => ready,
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

    fn position_popup(
        &mut self,
        id: HostWindowId,
        placement_only: bool,
    ) -> Result<bool, HostError> {
        let host = &mut self.session;
        let limit = host.max_surface_extent();
        let window = host.windows.get(&id).ok_or(HostError::PopupUnavailable)?;
        let Some(popup) = window.popup.as_ref() else {
            return Ok(true);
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
        if owner
            .popup
            .as_ref()
            .is_some_and(PopupWindow::is_transitioning)
        {
            return Ok(placement_only);
        }
        let client = client_bounds(owner.window.as_ref()).ok_or(HostError::PopupUnavailable)?;
        let target = popup_target(
            host,
            owner,
            client,
            popup.request,
            popup.owner_surface,
            owner_ui,
        )
        .ok_or(HostError::PopupUnavailable)?;
        if placement_only {
            // Only a redraw has published content and can prepare the new backing frame.
            if target != popup.geometry.target
                || popup.backing.dpi_changed
                || popup.pending_geometry.is_some()
                || popup.content_invalidated
                || !popup.geometry.matches_content(ui)
                || ui.store.has_pending_publication(&ui.tree)
                || ui.tree.has_dirty_visuals()
            {
                window.request_redraw();
            }
            return Ok(true);
        }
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
        let previous = popup.pending_geometry.unwrap_or(popup.geometry);
        let invalidated = popup.backing.dpi_changed
            || popup.content_invalidated
            || !ui.tree.has_settled_surface_layout(ui.root)
            || popup.pending_geometry.is_none() && ui.tree.has_dirty_visuals();
        let geometry = previous.update(
            target,
            PopupContentRevision::read(ui),
            invalidated,
            popup.request.placement,
            || {
                let mut input = popup.request.frame_input(ui.root, target, 0.0);
                input.viewport = input
                    .viewport
                    .with_root_font_size(window.frame_input(ui, 0.0).viewport.root_font_size());
                let frame = popup.request.measure_published(
                    ui,
                    &mut self.app,
                    target,
                    input,
                    &mut host.text,
                    super::profile_sink(&mut host.profiler),
                )?;
                Ok((frame, PopupContentRevision::read(ui)))
            },
        )?;
        if window.coordinates.zoom() != zoom {
            window.coordinates.set_zoom(zoom);
            window.extracted = None;
        }
        let frame = geometry.frame;
        let size = window.window.surface_size();
        if !target.same_constraints(popup.geometry.target)
            || frame.needs_resize(
                popup.geometry.frame,
                popup.backing.dpi_changed.then_some(size),
            )
            || popup.is_transitioning()
        {
            window.extracted = None;
        }
        let popup = window.popup.as_mut().ok_or(HostError::PopupUnavailable)?;
        popup.pending_geometry = Some(geometry);
        popup.content_invalidated = false;
        popup.backing.dpi_changed = false;
        let scale = window.window.scale_factor();
        let position = desktop_position(frame.bounds);
        let transitioning = popup.is_transitioning();
        let at_destination = transitioning
            && scale == target.dpi
            && size == frame.size
            && window
                .window
                .outer_position()
                .is_ok_and(|actual| actual == position.to_physical::<i32>(scale));
        match popup.backing.prepare(geometry, scale, size, at_destination) {
            PopupBackingStep::Move => {
                if !transitioning {
                    set_popup_transition_visibility(window.window.as_ref(), false);
                }
                window.window.set_outer_position(position);
                window.request_redraw();
            }
            PopupBackingStep::Resize => {
                if window
                    .window
                    .request_surface_size(frame.size.into())
                    .is_some_and(|size| size != frame.size)
                {
                    return Err(HostError::PopupUnavailable);
                }
                window.request_redraw();
            }
            PopupBackingStep::Wait => {}
            PopupBackingStep::Ready => {
                window.confirm_popup_size(size, limit);
                return Ok(true);
            }
        }
        Ok(false)
    }
}

enum PopupCreationError {
    Recoverable,
    Fatal(HostError),
}

impl From<HostError> for PopupCreationError {
    fn from(error: HostError) -> Self {
        Self::Fatal(error)
    }
}

impl PopupCreationError {
    fn from_window(error: HostError) -> Self {
        match error {
            HostError::Window(CreateWindowError::PopupNotSupported | CreateWindowError::Os(_))
            | HostError::WindowHandle(_)
            | HostError::Gpu(_) => Self::Recoverable,
            #[cfg(feature = "backend-cpu")]
            HostError::Cpu(crate::CpuPresentError::Platform(_)) => Self::Recoverable,
            error => Self::Fatal(error),
        }
    }
}

fn present_popup<T, C>(
    owner: &mut T,
    origin: Option<C>,
    native: impl FnOnce(&mut T, C) -> Result<(), PopupCreationError>,
    in_tree: impl FnOnce(&mut T) -> Result<(), HostError>,
) -> Result<(), HostError> {
    match origin.map(|origin| native(owner, origin)) {
        Some(Ok(())) => Ok(()),
        Some(Err(PopupCreationError::Fatal(error))) => Err(error),
        None | Some(Err(PopupCreationError::Recoverable)) => in_tree(owner),
    }
}

fn popup_release_hit(
    source: HostWindowId,
    position: PhysicalPosition<f64>,
    client: PhysicalRect,
    backing: f64,
    popups: impl Iterator<Item = (HostWindowId, PhysicalRect)>,
) -> HostWindowId {
    let Ok(point) = PhysicalPoint::new(
        client.x() + position.x / backing,
        client.y() + position.y / backing,
    ) else {
        return source;
    };
    popups
        .filter_map(|(id, bounds)| bounds.contains(point).then_some(id))
        .max()
        .unwrap_or(source)
}

fn sync_in_tree_popups(window: &mut NativeWindow, surfaces: &mut super::Surfaces) {
    if window.in_tree_popups.0.is_empty() {
        return;
    }
    let owner_available = !window.retiring && window.window.is_minimized() != Some(true);
    let ui = window.active_surface(surfaces).map(|(_, ui)| ui);
    if window.in_tree_popups.sync_owner(ui, owner_available) {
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
    owner_surface: SurfaceId,
    ui: &HostedSurface,
) -> Option<Target> {
    let mut anchor = anchor_bounds(ui, request.anchor)?;
    let placement = host
        .dock
        .as_ref()
        .filter(|_| request.owner == HostWindowId::PRIMARY)
        .and_then(|dock| dock.placement(owner_surface))
        .or_else(|| {
            (owner.active == Some(owner_surface))
                .then_some(owner.pane_placement)
                .flatten()
        });
    if let Some(pane) = placement {
        anchor = anchor.translated([pane.layout_bounds().x, pane.layout_bounds().y]);
        anchor = anchor.intersection(pane.clip())?;
    }
    let anchor = desktop_anchor(
        anchor,
        owner.input_mapping(),
        client,
        owner.window.desktop_scale(),
    );
    let monitors = monitors(host, owner.window.as_ref());
    let mut target = select_target(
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
    )?;
    target.rtl = ui.tree.resolved_layout_direction(request.anchor).is_rtl();
    Some(target)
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
        dpi: monitor.scale_factor.get(),
        rtl: false,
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

pub(super) fn anchor_bounds(ui: &HostedSurface, anchor: NodeId) -> Option<Rect> {
    let flags = SemanticsFlags::HIDDEN | SemanticsFlags::DISABLED;
    let tree = &ui.tree;
    if tree.semantic_flags(ui.root).intersects(flags)
        || tree.semantic_flags(anchor).intersects(flags)
    {
        return None;
    }
    tree.overlay_anchor_bounds(ui.root, anchor)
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
#[path = "test_support/native_popup.rs"]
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
            hop.presentation = hop.presentation.with_presented(true);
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
        parent
            .tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                parent.root,
                popover,
            ))
            .unwrap();
        let opening = parent.tree.layer_open_generation(layer).unwrap();
        let edge = issue(q, &child, &parent, anchor);
        let authorized = |parent: &HostedSurface| {
            authorizes_popup_hop(edge, q, &child, parent)
                && authorizes_popup_hop(parent_edge, p, parent, &main)
        };
        assert!(authorized(&parent));
        assert!(parent.tree.close_layer(layer));
        assert!(!authorized(&parent));
        parent
            .tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                parent.root,
                popover,
            ))
            .unwrap();
        assert_ne!(parent.tree.layer_open_generation(layer), Some(opening));
        assert_eq!(
            parent.tree.occupant_id(anchor),
            Some(edge.presentation.logical_opener())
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
        let first = popups.0[0].opening;
        ui.tree.set_exit_transition(fallback_root, true);
        assert!(popups.close(&mut ui, request.surface));
        assert!(popups.can_reopen(&ui, request));
        assert!(popups.contains(&ui, request.surface));
        let exit_epoch = ui.tree.transition_epoch(fallback_root).unwrap();
        assert!(!popups.close(&mut ui, request.surface));
        assert_eq!(ui.tree.transition_epoch(fallback_root), Some(exit_epoch));

        popups
            .open(&mut ui, request, NativePopupPolicy::Menu)
            .unwrap();
        let _ = ui.tree.tick_animations(0.0);
        assert_eq!(ui.tree.layer_surface(fallback_root), Some(root));
        assert!(!popups.can_reopen(&ui, request));
        assert_ne!(ui.tree.transition_epoch(fallback_root), Some(exit_epoch));
        assert_eq!(popups.0.len(), 1);
        let second = popups.0[0].opening;
        assert_ne!(first, second);
        assert!(!popups.close_matching(&mut ui, request.surface, Some(first)));
        assert!(!popups.dismiss_blur(&mut ui, request.surface, first, false));
        let _ = ui.tree.dispatch(
            root,
            fret_core::InputEvent::WindowFocus(false),
            Default::default(),
        );
        assert_eq!(ui.tree.opening_id(fallback_root), Some(second));

        assert!(popups.close(&mut ui, request.surface));
        popups
            .open(&mut ui, request, NativePopupPolicy::NonActivating)
            .unwrap();
        let utility = popups.0[0].opening;
        assert!(!popups.dismiss_blur(&mut ui, request.surface, utility, false));
        assert_eq!(ui.tree.opening_id(fallback_root), Some(utility));

        assert!(popups.close(&mut ui, request.surface));
        ui.tree.finish_exit_transition(fallback_root);
        let _ = ui.tree.tick_animations(0.0);
        assert!(!popups.contains(&ui, request.surface));
        popups
            .open(&mut ui, request, NativePopupPolicy::Menu)
            .unwrap();
        assert!(popups.close(&mut ui, request.surface));
        assert!(popups.sync_owner(Some(&mut ui), false));
        assert_eq!(ui.tree.layer_surface(fallback_root), None);
        assert!(popups.0.is_empty());
    }

    #[test]
    fn overlay_outside_press_consumes_mouse_down_dismisses_on_up_and_touch_down_immediately() {
        use fret_core::behaviors::OutsidePressPolicy;
        use fret_core::input::{InputDeviceId, PointerPhase};
        use fret_core::{PointerButton, PointerId};

        const FILE_MENU: SurfaceId = SurfaceId(10);
        let primary = HostWindowId::PRIMARY;
        let mouse = (InputDeviceId::DEFAULT, PointerId::Mouse);
        let touch = (InputDeviceId::DEFAULT, PointerId::Touch(7));
        let mut presses = PopupOutsidePresses::default();

        // Mouse down outside overlay menu consumes the press (does not pass through to document).
        assert_eq!(
            presses.route_overlay(
                primary,
                mouse,
                PointerPhase::Down(PointerButton::Primary),
                Some((FILE_MENU, OutsidePressPolicy::Intentional)),
            ),
            OverlayOutsidePressRoute::Consume
        );
        assert!(presses.tracks_overlay_release(mouse.0, PointerButton::Primary));

        // Mouse up outside overlay menu dismisses the overlay menu cleanly.
        assert_eq!(
            presses.route_overlay(
                primary,
                mouse,
                PointerPhase::Up(PointerButton::Primary),
                Some((FILE_MENU, OutsidePressPolicy::Intentional)),
            ),
            OverlayOutsidePressRoute::Dismiss(FILE_MENU)
        );
        assert!(!presses.tracks_overlay_release(mouse.0, PointerButton::Primary));

        // Mouse down outside followed by drag inside + up consumes without dismissing.
        assert_eq!(
            presses.route_overlay(
                primary,
                mouse,
                PointerPhase::Down(PointerButton::Primary),
                Some((FILE_MENU, OutsidePressPolicy::Intentional)),
            ),
            OverlayOutsidePressRoute::Consume
        );
        assert_eq!(
            presses.route_overlay(
                primary,
                mouse,
                PointerPhase::Up(PointerButton::Primary),
                None,
            ),
            OverlayOutsidePressRoute::Consume
        );

        // Touch down outside overlay menu dismisses immediately on down.
        assert_eq!(
            presses.route_overlay(
                primary,
                touch,
                PointerPhase::Down(PointerButton::Primary),
                Some((FILE_MENU, OutsidePressPolicy::Intentional)),
            ),
            OverlayOutsidePressRoute::Dismiss(FILE_MENU)
        );

        // Press inside (no outside target) passes straight through.
        assert_eq!(
            presses.route_overlay(
                primary,
                mouse,
                PointerPhase::Down(PointerButton::Primary),
                None,
            ),
            OverlayOutsidePressRoute::Pass
        );
    }
}
