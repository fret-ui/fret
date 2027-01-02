//! Hostless synchronous pointer arbitration, drag/resize gestures, and tab spring-loading.

use std::time::Duration;

use dockspace::{
    Axis, CloseOutcome, DesktopDragInput, DockEffect, DockError, Dockspace, DragModifiers,
    DragSource, DragStatus, DragUpdate, FloatingId, ItemId, LayoutMetrics, LogicalPoint, NodeId,
    SplitterAdjustment, SplitterId, SurfaceHitOwner, SurfaceId, TabKey, TitleSource,
};
use dockspace_chrome::{AutoScrollConfig, AutoScrollStep, HeaderActionId, TabStripHit};
use dockspace_host::drag::{DragPillDescriptor, DragPillOptions, resolve_drag_pill};
use dockspace_host::focus::{FocusCommand, FocusIntent, FocusNavigator};
use dockspace_host::menus::MenuTarget;
use fret_core::{
    InputDeviceId, KeyCode, KeyStroke, Modifiers, NavDirection, PointerButton, PointerId, SeatId,
    input::GestureSlop,
};

use crate::menus::execute_dock_action;
use crate::paint::DragPillOverlay;
use crate::{DockChromeState, PanePlacement, PointerClearance, SolvedSurface, SurfaceHit};

const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(500);
const TAB_SCROLL_STEP_PX: f64 = 120.0;

/// The last known placement and local position for an exact pointer's captured pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneCapture {
    pub(crate) placement: PanePlacement,
    pub(crate) local: [f32; 2],
}

impl PaneCapture {
    /// Records a captured pane and the last pane-local pointer position.
    pub const fn new(placement: PanePlacement, local: [f32; 2]) -> Self {
        Self { placement, local }
    }

    /// Last committed pane placement.
    pub const fn placement(&self) -> PanePlacement {
        self.placement
    }

    /// Pointer position relative to the pane origin.
    pub const fn local(&self) -> [f32; 2] {
        self.local
    }
}

/// Arbitration decision for one pointer or scroll edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerRoute {
    /// Consumed by dockspace chrome, drag/resize gesture, or overflow popup.
    Dock,
    /// Delivered to an application pane at pane-local coordinates.
    Pane {
        /// Destination pane.
        item: ItemId,
        /// Pointer position in pane coordinates.
        local: [f32; 2],
        /// Background frame to raise before delivering the event.
        raise_floating: Option<FloatingId>,
    },
    /// Blocked by an overlay, popup backdrop, or occluded clearance.
    Blocked,
}

/// Result of handling one pointer edge inside [`DockInputController`].
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct DockInputOutcome {
    /// Group and action activated by a matching primary press and release.
    pub header_action: Option<(NodeId, HeaderActionId)>,
    /// Engine feedback for this drag sample, including chrome-blocked targets.
    pub drag_hover: Option<dockspace::DragHoverState>,
    /// Whether the host should schedule a frame.
    pub repaint: bool,
    /// Result of an attempted close, including pending approvals.
    pub close_outcome: Option<CloseOutcome>,
    /// Pane requesting keyboard focus.
    pub focus_item: Option<ItemId>,
    /// Whether the controller owns the primary gesture.
    pub manipulating: bool,
    /// Native window effects from an operation that also reports requested focus.
    pub window_effects: Vec<DockEffect>,
    /// Context menu target requested by a secondary click on a tab, panel menu, or floating title.
    pub context_menu: Option<(MenuTarget, LogicalPoint)>,
    /// Target surface region selected by cross-region focus navigation.
    pub focus_region: Option<(SurfaceHitOwner, NodeId, Option<FloatingId>)>,
}

impl DockInputOutcome {
    fn take_effects(&mut self, dock: &mut Dockspace) {
        dock.drain_effects_into(&mut self.window_effects);
        self.window_effects.retain(|effect| match *effect {
            DockEffect::FocusItem { surface, item } if surface == dock.primary_surface() => {
                self.focus_item = Some(item);
                false
            }
            _ => true,
        });
    }
}

#[derive(Debug, Clone, Copy)]
enum PendingDrag {
    Tab {
        tabs_node: NodeId,
        key: TabKey,
        origin: LogicalPoint,
        grab_offset: LogicalPoint,
    },
    Tabs {
        tabs_node: NodeId,
        origin: LogicalPoint,
        grab_offset: LogicalPoint,
    },
    Floating {
        floating: FloatingId,
        origin: LogicalPoint,
        grab_offset: LogicalPoint,
        size: (f64, f64),
    },
}

impl PendingDrag {
    fn origin(self) -> LogicalPoint {
        match self {
            Self::Tab { origin, .. }
            | Self::Tabs { origin, .. }
            | Self::Floating { origin, .. } => origin,
        }
    }
}

#[derive(Debug)]
struct HeaderPress {
    target: (SurfaceId, NodeId, HeaderActionId),
    geometry_version: u64,
}

/// Hostless pointer/gesture state machine driving [`Dockspace`] and [`DockChromeState`].
#[derive(Debug, Default)]
pub struct DockInputController {
    session: Option<dockspace_host::session::SessionState>,
    resize_buffers: ResizeBuffers,
    pending_drag: Option<PendingDrag>,
    primary_press: Option<(SeatId, DockPointerButton)>,
    pressed_mode: Option<(SurfaceId, dockspace::DockSide, u64)>,
    pressed_action: Option<HeaderPress>,
    pressed_close: Option<(SurfaceId, TabPress, Option<u64>)>,
    splitter_click: Option<SplitterClick>,
    keyboard: Option<KeyboardResize>,
    geometry: Option<SolvedSurface>,
    pointer_anchor: Option<LogicalPoint>,
    slop: f64,
    middle_press: Option<MiddlePress>,
    last_drag_update: Option<(SurfaceId, LogicalPoint, DragUpdate)>,
    last_drag_status: Option<DragStatus>,
    auto_scroll: AutoScrollConfig,
}

#[derive(Default)]
struct ResizeBuffers(dockspace::SolveBuffers);

impl std::fmt::Debug for ResizeBuffers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ResizeBuffers")
    }
}

#[derive(Debug, Clone, Copy)]
struct KeyboardResize {
    seat: SeatId,
    surface: SurfaceId,
    id: SplitterId,
    axis: Axis,
    origin: f64,
    delta: f64,
}

/// A button edge qualified by its physical pointer. A plain [`PointerButton`]
/// represents the default mouse and keeps single-pointer host routing unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockPointerButton {
    pub(crate) device: InputDeviceId,
    pub(crate) pointer: PointerId,
    pub(crate) button: PointerButton,
}

impl DockPointerButton {
    /// Identifies a button on a specific device and pointer.
    pub const fn new(device: InputDeviceId, pointer: PointerId, button: PointerButton) -> Self {
        Self {
            device,
            pointer,
            button,
        }
    }

    /// Originating input device.
    pub const fn device(&self) -> InputDeviceId {
        self.device
    }

    /// Pointer within that device.
    pub const fn pointer(&self) -> PointerId {
        self.pointer
    }

    /// Button owning the gesture.
    pub const fn button(&self) -> PointerButton {
        self.button
    }
}

impl From<PointerButton> for DockPointerButton {
    fn from(button: PointerButton) -> Self {
        Self {
            device: InputDeviceId::DEFAULT,
            pointer: PointerId::Mouse,
            button,
        }
    }
}

/// A host-timed down edge. Untimed button inputs support single gestures only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockPress {
    edge: DockPointerButton,
    seat: SeatId,
    time: Option<Duration>,
    slop: f64,
}

impl DockPress {
    /// Records the button, seat and monotonic event time.
    pub fn new(edge: impl Into<DockPointerButton>, seat: SeatId, time: Duration) -> Self {
        Self {
            seat,
            time: Some(time),
            ..Self::from(edge.into())
        }
    }

    /// Supply the result of `UiTree::gesture_slop` for the pressed pointer.
    pub fn with_slop(mut self, slop: f32) -> Self {
        if slop.is_finite() && slop >= 0.0 {
            self.slop = slop.into();
        }
        self
    }
}

impl From<DockPointerButton> for DockPress {
    fn from(edge: DockPointerButton) -> Self {
        let defaults = GestureSlop::default();
        let slop = if matches!(edge.pointer, PointerId::Touch(_)) {
            defaults.touch
        } else {
            defaults.mouse
        };
        Self {
            edge,
            seat: SeatId::PRIMARY,
            time: None,
            slop: slop.into(),
        }
    }
}

/// A bare motion timestamp belongs only to the primary seat's default mouse.
impl From<Duration> for DockPress {
    fn from(time: Duration) -> Self {
        Self::new(PointerButton::Primary, SeatId::PRIMARY, time)
    }
}

impl From<PointerButton> for DockPress {
    fn from(button: PointerButton) -> Self {
        Self::from(DockPointerButton::from(button))
    }
}

#[derive(Debug, Clone, Copy)]
struct SplitterClick {
    surface: SurfaceId,
    splitter: SplitterId,
    press: DockPress,
    point: LogicalPoint,
}

impl SplitterClick {
    fn near(self, point: LogicalPoint) -> bool {
        (self.point.x() - point.x()).hypot(self.point.y() - point.y()) <= self.press.slop
    }

    fn follows(self, first: Self) -> bool {
        self.surface == first.surface
            && self.splitter == first.splitter
            && self.press.edge == first.press.edge
            && self.press.seat == first.press.seat
            && first.near(self.point)
            && self
                .press
                .time
                .zip(first.press.time)
                .and_then(|(now, then)| now.checked_sub(then))
                .is_some_and(|elapsed| elapsed <= DOUBLE_CLICK_INTERVAL)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TabPress {
    tabs_node: NodeId,
    key: TabKey,
}

#[derive(Debug, Clone, Copy)]
struct MiddlePress {
    owner: (SeatId, DockPointerButton),
    surface: SurfaceId,
    tab: Option<TabPress>,
}

impl DockInputController {
    fn accepts_frame(&mut self, dock: &Dockspace, surface: &SolvedSurface) -> bool {
        if self
            .session
            .as_ref()
            .is_some_and(|session| !session.is_current(dock))
        {
            // Never let the release from a previous installation cancel a new drag.
            *self = Self::default();
        }
        self.session
            .get_or_insert_with(|| dockspace_host::session::SessionState::new(dock));
        surface.belongs_to(dock)
    }

    /// Creates an idle input controller.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures edge auto-scroll speed and ramp width during tab drags.
    #[must_use]
    pub fn with_auto_scroll(mut self, config: AutoScrollConfig) -> Self {
        self.auto_scroll = config;
        self
    }

    /// Returns the active drag pill descriptor for the current drag gesture, if any.
    #[must_use]
    pub fn resolve_drag_pill<'a>(
        &self,
        dock: &'a Dockspace,
        surface: &SolvedSurface,
        modifiers: DragModifiers,
        options: DragPillOptions,
    ) -> Option<DragPillDescriptor<'a>> {
        let source = dock.active_drag_source()?;
        let status = self.last_drag_status.as_ref()?;
        let _ = surface;
        Some(resolve_drag_pill(dock, status, source, modifiers, options))
    }

    /// Builds a ready-to-paint [`DragPillOverlay`] for the active drag using `resolve_item_title`.
    #[must_use]
    pub fn drag_pill_overlay(
        &self,
        dock: &Dockspace,
        surface: &SolvedSurface,
        pointer: LogicalPoint,
        modifiers: DragModifiers,
        options: DragPillOptions,
        mut resolve_item_title: impl FnMut(ItemId) -> String,
    ) -> Option<DragPillOverlay> {
        let desc = self.resolve_drag_pill(dock, surface, modifiers, options)?;
        let label = match desc.title {
            Some(TitleSource::Explicit(text)) if !text.is_empty() => text.to_owned(),
            Some(TitleSource::Item(item)) => {
                let title = resolve_item_title(item);
                if desc.item_count > 1 {
                    format!("{title} (+{})", desc.item_count - 1)
                } else {
                    title
                }
            }
            _ if desc.item_count > 1 => format!("{} tabs", desc.item_count),
            _ => "Panel".to_owned(),
        };
        Some(
            DragPillOverlay::new(pointer, label)
                .with_hint(desc.hint)
                .with_rejected(desc.rejected),
        )
    }

    /// Advances horizontal edge auto-scroll on any hovered tab strip during an active drag.
    pub fn poll_auto_scroll(
        &mut self,
        dock: &Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        pointer: LogicalPoint,
        dt: Duration,
    ) -> Option<AutoScrollStep> {
        if !dock.is_dragging() {
            return None;
        }
        let (&tabs_node, strip) = surface
            .strips()
            .iter()
            .find(|(_, strip)| strip.viewport.contains(pointer))?;
        if strip.max_scroll_offset <= 0.0 {
            return None;
        }
        let step = self.auto_scroll.step(
            strip.viewport,
            pointer,
            strip.direction,
            strip.scroll_offset,
            strip.max_scroll_offset,
            dt,
        );
        if step.needs_slot_resample {
            chrome.set_strip_scroll_offset(tabs_node, step.next_offset);
        }
        Some(step)
    }

    /// Whether a primary press or engine gesture is active.
    pub fn has_active_gesture(&self, dock: &Dockspace) -> bool {
        self.primary_press.is_some() || dock.has_active_gesture()
    }

    /// Only pending tear-outs and active drags need desktop coordinates.
    pub fn needs_desktop_drag(&self, dock: &Dockspace) -> bool {
        self.pending_drag.is_some() || dock.is_dragging()
    }

    /// A consumed click need not own a continuation (for example, strip scrolling).
    pub fn owns_press(&self, press: impl Into<DockPress>) -> bool {
        let press = press.into();
        let owner = (press.seat, press.edge);
        self.primary_press == Some(owner)
            || self
                .middle_press
                .is_some_and(|middle| middle.owner == owner)
    }

    /// Handles a press. Retain the continuation only when `owns_press` returns true.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_down(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        point: LogicalPoint,
        button: impl Into<DockPress>,
        clearance: PointerClearance,
        _metrics: &dyn LayoutMetrics,
    ) -> Result<(PointerRoute, DockInputOutcome), DockError> {
        let metrics = surface.pane_metrics();
        if !self.accepts_frame(dock, surface) {
            return Ok((PointerRoute::Blocked, DockInputOutcome::default()));
        }
        let press = button.into();
        let edge = press.edge;
        let button = edge.button;
        if button == PointerButton::Middle && self.middle_press.is_some() {
            return Ok((PointerRoute::Blocked, DockInputOutcome::default()));
        }
        if clearance != PointerClearance::Unobstructed {
            return Ok((PointerRoute::Blocked, DockInputOutcome::default()));
        }
        let Some(hit) = surface.hit_test(point) else {
            return Ok((PointerRoute::Blocked, DockInputOutcome::default()));
        };

        let mut outcome = DockInputOutcome::default();
        if let Some(resize) = self.keyboard {
            if resize.seat != press.seat || resize.surface != surface.surface() {
                return Ok((PointerRoute::Blocked, outcome));
            }
            let _ = dock.commit_resize()?;
            outcome.repaint = true;
            self.keyboard = None;
            self.geometry = None;
        }
        if button != PointerButton::Primary {
            return match hit {
                SurfaceHit::Pane {
                    placement,
                    local,
                    background_floating,
                } => Ok((
                    PointerRoute::Pane {
                        item: placement.item,
                        local,
                        raise_floating: background_floating,
                    },
                    outcome,
                )),
                SurfaceHit::PopupBackdrop => {
                    outcome.repaint |= chrome.close_popup();
                    Ok((PointerRoute::Blocked, outcome))
                }
                hit if button == PointerButton::Middle => {
                    self.middle_press = Some(MiddlePress {
                        owner: (press.seat, edge),
                        surface: surface.surface(),
                        tab: tab_press(hit),
                    });
                    Ok((PointerRoute::Dock, outcome))
                }
                SurfaceHit::TabStrip {
                    tabs_node,
                    hit: TabStripHit::TabBody(key),
                    ..
                } if button == PointerButton::Secondary => {
                    outcome.context_menu = Some((
                        MenuTarget::TabContext {
                            tabs: tabs_node,
                            key,
                        },
                        point,
                    ));
                    Ok((PointerRoute::Dock, outcome))
                }
                SurfaceHit::TabStrip {
                    tabs_node,
                    hit: TabStripHit::Action(HeaderActionId::PaneMenu),
                    ..
                } if button == PointerButton::Secondary => {
                    if let Some(key) = dock.selected_tab(tabs_node) {
                        outcome.context_menu = Some((
                            MenuTarget::PanelActions {
                                node: tabs_node,
                                key,
                            },
                            point,
                        ));
                    }
                    Ok((PointerRoute::Dock, outcome))
                }
                SurfaceHit::FloatingTitle { floating } if button == PointerButton::Secondary => {
                    outcome.context_menu = Some((MenuTarget::Floating { id: floating }, point));
                    Ok((PointerRoute::Dock, outcome))
                }
                _ => Ok((PointerRoute::Dock, outcome)),
            };
        }
        if self.primary_press.is_some()
            && !matches!(hit, SurfaceHit::Pane { .. } | SurfaceHit::PopupBackdrop)
        {
            return Ok((PointerRoute::Blocked, outcome));
        }
        // Validate before raising so a stale press cannot expose its own target.
        if matches!(
            hit,
            SurfaceHit::TabStrip {
                hit: TabStripHit::Action(_),
                ..
            }
        ) && !surface.header_hit_is_current(dock, point)
        {
            return Ok((PointerRoute::Blocked, outcome));
        }
        let previous = self.splitter_click.take();
        let sid = surface.surface();
        let layout = surface.layout();
        if let Some(fid) = hit.background_floating() {
            outcome.repaint |= dock.bring_floating_to_front(sid, fid)?;
        }
        let routed: Result<_, DockError> = match hit {
            SurfaceHit::PopupClose { tabs_node, key } => {
                let Some(id) = chrome.popup_id().filter(|&id| {
                    surface.popup_id() == Some(id)
                        && chrome.open_popup_node() == Some(tabs_node)
                        && surface.geometry_version() == dock.geometry_version()
                }) else {
                    return Ok((PointerRoute::Blocked, outcome));
                };
                chrome.press_popup_close(surface.geometry_version(), key);
                self.pressed_close = Some((sid, TabPress { tabs_node, key }, Some(id)));
                outcome.manipulating = true;
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::PopupRow { tabs_node, key } => {
                select_popup_tab(dock, chrome, surface, tabs_node, key, &mut outcome)?;
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::PopupBody { .. } => Ok((PointerRoute::Dock, outcome)),
            SurfaceHit::PopupBackdrop => {
                outcome.repaint = chrome.close_popup();
                Ok((PointerRoute::Blocked, outcome))
            }
            SurfaceHit::FloatingResize { floating, edge } => {
                chrome.close_popup();
                outcome.repaint |= dock.bring_floating_to_front(sid, floating)?;
                if dock
                    .begin_floating_resize(sid, floating, edge, point)
                    .is_ok()
                {
                    outcome.repaint = true;
                    outcome.manipulating = true;
                }
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::FloatingTitle { floating } => {
                chrome.close_popup();
                let raised = dock.bring_floating_to_front(sid, floating)?;
                if let Some(fl) = layout.contained.iter().find(|f| f.id == floating) {
                    let grab_offset = LogicalPoint::new(
                        (point.x() - fl.outer_bounds.x()).max(0.0),
                        (point.y() - fl.outer_bounds.y()).max(0.0),
                    )
                    .unwrap_or(LogicalPoint::ZERO);
                    self.pending_drag = Some(PendingDrag::Floating {
                        floating,
                        origin: point,
                        grab_offset,
                        size: (fl.outer_bounds.width(), fl.outer_bounds.height()),
                    });
                    outcome.manipulating = true;
                    outcome.focus_item = outcome.focus_item.or_else(|| {
                        surface
                            .floating_header(floating)
                            .and_then(|title| title.member().item)
                            .or_else(|| {
                                fl.tree
                                    .panes
                                    .iter()
                                    .find(|pane| {
                                        pane.layout_bounds.width() > 0.0
                                            && pane.layout_bounds.height() > 0.0
                                    })
                                    .or_else(|| fl.tree.panes.first())
                                    .map(|pane| pane.item)
                            })
                    });
                }
                outcome.repaint |= raised || outcome.focus_item.is_some();
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::FloatingBody { .. } => {
                outcome.repaint |= chrome.close_popup();
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::EdgeDockResize { side } => {
                chrome.close_popup();
                if dock
                    .begin_edge_dock_resize(
                        sid,
                        side,
                        point,
                        layout.bounds,
                        layout.direction,
                        metrics,
                    )
                    .is_ok()
                {
                    outcome.repaint = true;
                    outcome.manipulating = true;
                }
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::EdgeDockMode { side } => {
                self.pressed_mode = Some((sid, side, surface.geometry_version()));
                outcome.manipulating = true;
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::EdgeDockStrip { side, .. } => {
                chrome.close_popup();
                // Never invert the persisted intent of an auto-collapsed drawer.
                if layout
                    .edge_docks
                    .iter()
                    .any(|edge| edge.side == side && edge.can_expand())
                {
                    outcome.repaint = dock.set_edge_dock_open(sid, side, true)?;
                }
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::Junction { id, .. } => {
                chrome.close_popup();
                if dock
                    .begin_junction_resize(sid, id, point, layout.bounds, layout.direction, metrics)
                    .is_ok()
                {
                    outcome.repaint = true;
                    outcome.manipulating = true;
                }
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::Splitter { id, .. } => {
                chrome.close_popup();
                let click = SplitterClick {
                    surface: sid,
                    splitter: id,
                    press,
                    point,
                };
                if previous.is_some_and(|first| click.follows(first)) {
                    outcome.repaint |= dock.adjust_splitter(
                        sid,
                        id,
                        SplitterAdjustment::Equalize { all: false },
                        layout.bounds,
                        layout.direction,
                        metrics,
                    )?;
                } else if dock
                    .begin_splitter_resize(sid, id, point, layout.bounds, layout.direction, metrics)
                    .is_ok()
                {
                    self.geometry = Some(surface.clone());
                    self.pointer_anchor = Some(point);
                    self.splitter_click = Some(click);
                    outcome.repaint = true;
                    outcome.manipulating = true;
                }
                Ok((PointerRoute::Dock, outcome))
            }
            SurfaceHit::TabStrip { tabs_node, hit, .. } => match hit {
                TabStripHit::TabBody(key) => {
                    chrome.close_popup();
                    let changed = dock.select_tab(tabs_node, key)?;
                    let scrolled = !changed
                        && surface
                            .strip(tabs_node)
                            .is_some_and(|strip| chrome.ensure_tab_visible(tabs_node, key, strip));
                    let grab_offset = surface
                        .strip(tabs_node)
                        .and_then(|s| s.tabs.iter().find(|t| t.key == key))
                        .and_then(|t| {
                            LogicalPoint::new(
                                (point.x() - t.full_bounds.x()).max(0.0),
                                (point.y() - t.full_bounds.y()).max(0.0),
                            )
                            .ok()
                        })
                        .unwrap_or(LogicalPoint::ZERO);
                    self.pending_drag = Some(PendingDrag::Tab {
                        tabs_node,
                        key,
                        origin: point,
                        grab_offset,
                    });
                    outcome.repaint |= changed || scrolled;
                    outcome.take_effects(dock);
                    outcome.focus_item = outcome.focus_item.or_else(|| key.item());
                    outcome.manipulating = true;
                    Ok((PointerRoute::Dock, outcome))
                }
                TabStripHit::Action(id) => {
                    self.pressed_action = Some(HeaderPress {
                        target: (sid, tabs_node, id),
                        geometry_version: surface.geometry_version(),
                    });
                    outcome.manipulating = true;
                    Ok((PointerRoute::Dock, outcome))
                }
                TabStripHit::TabClose(key) => {
                    self.pressed_close = Some((sid, TabPress { tabs_node, key }, None));
                    outcome.manipulating = true;
                    Ok((PointerRoute::Dock, outcome))
                }
                TabStripHit::ScrollBackward => {
                    chrome.close_popup();
                    if let Some(strip) = surface.strip(tabs_node) {
                        outcome.repaint |=
                            chrome.scroll_tab_strip(tabs_node, -TAB_SCROLL_STEP_PX, strip);
                    }
                    Ok((PointerRoute::Dock, outcome))
                }
                TabStripHit::ScrollForward => {
                    chrome.close_popup();
                    if let Some(strip) = surface.strip(tabs_node) {
                        outcome.repaint |=
                            chrome.scroll_tab_strip(tabs_node, TAB_SCROLL_STEP_PX, strip);
                    }
                    Ok((PointerRoute::Dock, outcome))
                }
                TabStripHit::OverflowMenu => {
                    if chrome.open_popup_node() == Some(tabs_node) {
                        chrome.close_popup();
                    } else if let Some(anchor) = surface
                        .strip(tabs_node)
                        .and_then(|s| s.overflow_menu.or(Some(s.header_bounds)))
                    {
                        chrome.open_popup(tabs_node, anchor);
                    }
                    outcome.repaint = true;
                    Ok((PointerRoute::Dock, outcome))
                }
                TabStripHit::EmptySpace => {
                    chrome.close_popup();
                    let grab_offset = surface
                        .strip(tabs_node)
                        .and_then(|s| {
                            LogicalPoint::new(
                                (point.x() - s.header_bounds.x()).max(0.0),
                                (point.y() - s.header_bounds.y()).max(0.0),
                            )
                            .ok()
                        })
                        .unwrap_or(LogicalPoint::ZERO);
                    self.pending_drag = Some(PendingDrag::Tabs {
                        tabs_node,
                        origin: point,
                        grab_offset,
                    });
                    outcome.manipulating = true;
                    Ok((PointerRoute::Dock, outcome))
                }
            },
            SurfaceHit::Pane {
                placement,
                local,
                background_floating,
            } => Ok((
                PointerRoute::Pane {
                    item: placement.item,
                    local,
                    raise_floating: background_floating,
                },
                outcome,
            )),
        };
        let (route, outcome) = routed?;
        if outcome.manipulating {
            self.primary_press = Some((press.seat, edge));
            self.slop = press.slop;
        }
        Ok((route, outcome))
    }

    /// Advances an active or pending drag/resize gesture on pointer motion.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_move(
        &mut self,
        dock: &mut Dockspace,
        _chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        point: LogicalPoint,
        modifiers: DragModifiers,
        sample: impl Into<DockPress>,
        _metrics: &dyn LayoutMetrics,
    ) -> Result<DockInputOutcome, DockError> {
        self.pointer_move_on_desktop(dock, surface, point, modifiers, sample, _metrics, None)
    }

    /// Advances the same gesture using a desktop observation supplied by a native host.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_move_on_desktop(
        &mut self,
        dock: &mut Dockspace,
        surface: &SolvedSurface,
        point: LogicalPoint,
        modifiers: DragModifiers,
        sample: impl Into<DockPress>,
        _metrics: &dyn LayoutMetrics,
        desktop: Option<DesktopDragInput>,
    ) -> Result<DockInputOutcome, DockError> {
        let metrics = surface.pane_metrics();
        let mut outcome = DockInputOutcome::default();
        if !self.accepts_frame(dock, surface) {
            return Ok(outcome);
        }
        let sample = sample.into();
        if self.primary_press != Some((sample.seat, sample.edge)) {
            return Ok(outcome);
        }
        let now = sample.time.unwrap_or_default();
        if let Some(pending) = self.pending_drag {
            let origin = pending.origin();
            if !dockspace_host::press::SlopMetric::Euclidean(self.slop).crossed(origin, point) {
                outcome.manipulating = true;
                return Ok(outcome);
            }
            self.pending_drag = None;
            let sid = surface.surface();
            match pending {
                PendingDrag::Tab {
                    tabs_node,
                    key,
                    grab_offset,
                    ..
                } => {
                    if dock
                        .begin_drag(
                            DragSource::Tab {
                                tabs: tabs_node,
                                key,
                            },
                            grab_offset,
                            None,
                        )
                        .is_err()
                    {
                        self.primary_press = None;
                        return Ok(outcome);
                    }
                }
                PendingDrag::Tabs {
                    tabs_node,
                    grab_offset,
                    ..
                } => {
                    if dock
                        .begin_drag(DragSource::Tabs(tabs_node), grab_offset, None)
                        .is_err()
                    {
                        self.primary_press = None;
                        return Ok(outcome);
                    }
                }
                PendingDrag::Floating {
                    floating,
                    origin,
                    grab_offset,
                    size,
                } => {
                    let started = if dock.policy().allow_docking && !dock.policy().locked {
                        dock.begin_drag(DragSource::Floating(floating), grab_offset, Some(size))
                            .is_ok()
                            || dock.begin_floating_move(sid, floating, origin).is_ok()
                    } else {
                        dock.begin_floating_move(sid, floating, origin).is_ok()
                    };
                    if !started {
                        self.primary_press = None;
                        return Ok(outcome);
                    }
                }
            }
        }

        if dock.is_resizing() {
            self.reanchor_pointer(dock, surface, point)?;
            let changed = dock.update_resize(point, metrics)?;
            self.splitter_click
                .take_if(|click| changed || !click.near(point));
            outcome.repaint = changed;
            outcome.manipulating = true;
            return Ok(outcome);
        }

        if dock.is_dragging() {
            let update = drag_update(surface, point, modifiers, now, desktop);
            let status = dock.update_drag(&update, metrics)?;
            outcome.drag_hover = Some(status.hover_state);
            self.last_drag_status = Some(status);
            self.last_drag_update = Some((surface.surface(), point, update));
            outcome.repaint = true;
            outcome.manipulating = true;
            return Ok(outcome);
        }

        Ok(outcome)
    }

    /// Commits an active drag/resize or a matching middle-button tab press on release.
    pub fn pointer_up(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        point: LogicalPoint,
        button: impl Into<DockPress>,
        _metrics: &dyn LayoutMetrics,
    ) -> Result<DockInputOutcome, DockError> {
        self.pointer_up_on_desktop(dock, chrome, surface, point, button, _metrics, None)
    }

    /// Commits the same release using a desktop observation supplied by a native host.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer_up_on_desktop(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        point: LogicalPoint,
        button: impl Into<DockPress>,
        _metrics: &dyn LayoutMetrics,
        desktop: Option<DesktopDragInput>,
    ) -> Result<DockInputOutcome, DockError> {
        let metrics = surface.pane_metrics();
        let mut outcome = DockInputOutcome::default();
        if !self.accepts_frame(dock, surface) {
            return Ok(outcome);
        }
        let sample = button.into();
        let edge = sample.edge;
        let owner = (sample.seat, edge);
        let button = edge.button;
        if button == PointerButton::Middle {
            if let Some(press) = self.middle_press.take_if(|press| press.owner == owner)
                && press.surface == surface.surface()
                && let Some(tab) = press.tab
                && surface.hit_test(point).and_then(tab_press) == Some(tab)
            {
                close_tab_key(dock, chrome, press.surface, tab, &mut outcome)?;
            }
            return Ok(outcome);
        }
        if self.primary_press != Some(owner) {
            return Ok(outcome);
        }
        self.primary_press = None;
        if let Some((sid, side, geometry)) = self.pressed_mode.take() {
            if geometry != surface.geometry_version() {
                return Ok(outcome);
            }
            if sid == surface.surface()
                && surface.matches_geometry(dock)
                && surface.hit_test(point) == Some(SurfaceHit::EdgeDockMode { side })
                && dock.can_change_edge_dock_mode(sid, side)
            {
                dock.toggle_edge_dock_mode(sid, side)?;
                outcome.repaint = true;
            }
            return Ok(outcome);
        }
        if let Some(pressed) = self.pressed_action.take() {
            if let Some(SurfaceHit::TabStrip {
                tabs_node,
                hit: TabStripHit::Action(id),
                ..
            }) = surface.hit_test(point)
                && pressed.target == (surface.surface(), tabs_node, id)
                && surface.geometry_version() == pressed.geometry_version
                && surface.header_hit_is_current(dock, point)
                && chrome.has_header_action(tabs_node, id)
            {
                outcome.header_action = Some((tabs_node, id));
            }
            return Ok(outcome);
        }
        if let Some((sid, pressed, popup_id)) = self.pressed_close.take() {
            let target = popup_id.and_then(|id| chrome.take_popup_close(id));
            let released = match surface.hit_test(point) {
                Some(SurfaceHit::PopupClose { tabs_node, key })
                    if chrome.open_popup_node() == Some(tabs_node)
                        && popup_id == surface.popup_id()
                        && target == Some((surface.geometry_version(), key))
                        && surface.geometry_version() == dock.geometry_version() =>
                {
                    Some(TabPress { tabs_node, key })
                }
                Some(SurfaceHit::TabStrip {
                    tabs_node,
                    hit: TabStripHit::TabClose(key),
                    ..
                }) if popup_id.is_none() => Some(TabPress { tabs_node, key }),
                _ => None,
            };
            if sid == surface.surface() && released == Some(pressed) {
                close_tab_key(dock, chrome, sid, pressed, &mut outcome)?;
            }
            return Ok(outcome);
        }
        self.splitter_click
            .take_if(|click| !click.near(point) || click.surface != surface.surface());
        if self.pending_drag.take().is_some() {
            return Ok(outcome);
        }
        if dock.is_resizing() {
            let update = self
                .reanchor_pointer(dock, surface, point)
                .and_then(|()| dock.update_resize(point, metrics));
            self.geometry = None;
            self.pointer_anchor = None;
            match update {
                Ok(true) => self.splitter_click = None,
                Ok(false) => {}
                Err(error) => {
                    self.splitter_click = None;
                    dock.cancel_resize();
                    return Err(error);
                }
            }
            outcome.repaint = dock.commit_resize()?;
            return Ok(outcome);
        }
        if dock.is_dragging() {
            let (modifiers, now, fallback_desktop) = self.last_drag_update.take().map_or_else(
                || (DragModifiers::default(), Duration::ZERO, None),
                |(origin, position, last)| {
                    let current = origin == surface.surface() && position == point;
                    (last.modifiers, last.now, last.desktop.filter(|_| current))
                },
            );
            let update = drag_update(
                surface,
                point,
                modifiers,
                sample.time.unwrap_or(now),
                desktop.or(fallback_desktop),
            );
            match dock.update_drag(&update, metrics) {
                Ok(status) => {
                    outcome.drag_hover = Some(status.hover_state);
                    self.last_drag_status = None;
                }
                Err(error) => {
                    self.last_drag_status = None;
                    dock.cancel_drag();
                    return Err(error);
                }
            }
            let _ = dock.commit_drag()?;
            outcome.repaint = true;
            outcome.take_effects(dock);
            return Ok(outcome);
        }
        Ok(outcome)
    }

    /// Routes scroll events to tab-strip / popup scrolling or down to the underlying pane.
    pub fn pointer_scroll(
        &mut self,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        point: LogicalPoint,
        delta: [f32; 2],
        clearance: PointerClearance,
    ) -> (PointerRoute, bool) {
        if clearance != PointerClearance::Unobstructed {
            return (PointerRoute::Blocked, false);
        }
        let Some(hit) = surface.hit_test(point) else {
            return (PointerRoute::Blocked, false);
        };
        match hit {
            SurfaceHit::PopupRow { .. }
            | SurfaceHit::PopupClose { .. }
            | SurfaceHit::PopupBody { .. } => {
                let repaint = surface
                    .popup()
                    .is_some_and(|p| chrome.scroll_popup(f64::from(delta[1]), &p.menu));
                (PointerRoute::Dock, repaint)
            }
            SurfaceHit::PopupBackdrop => (PointerRoute::Blocked, false),
            SurfaceHit::TabStrip { tabs_node, .. } => {
                let primary = if delta[0].abs() >= delta[1].abs() {
                    delta[0]
                } else {
                    delta[1]
                };
                let repaint = surface.strip(tabs_node).is_some_and(|strip| {
                    chrome.scroll_tab_strip(tabs_node, f64::from(primary), strip)
                });
                (PointerRoute::Dock, repaint)
            }
            SurfaceHit::Pane {
                placement,
                local,
                background_floating,
            } => (
                PointerRoute::Pane {
                    item: placement.item,
                    local,
                    raise_floating: background_floating,
                },
                false,
            ),
            _ => (PointerRoute::Dock, false),
        }
    }

    /// Drops a pending middle-button close when its pointer leaves the surface.
    pub fn pointer_leave(&mut self, surface: SurfaceId) {
        self.pointer_leave_for(surface, InputDeviceId::DEFAULT, PointerId::Mouse);
    }

    /// Drops the pending middle press only for the device and pointer leaving the surface.
    pub fn pointer_leave_for(
        &mut self,
        surface: SurfaceId,
        device: InputDeviceId,
        pointer: PointerId,
    ) {
        if self.middle_press.is_some_and(|press| {
            press.surface == surface
                && press.owner.1.device == device
                && press.owner.1.pointer == pointer
        }) {
            self.middle_press = None;
        }
    }

    /// Cancel only the specified continuation. Other pointers and popup state are independent.
    pub fn cancel_pointer(&mut self, dock: &mut Dockspace, press: impl Into<DockPress>) -> bool {
        let press = press.into();
        let owner = (press.seat, press.edge);
        if self
            .middle_press
            .take_if(|middle| middle.owner == owner)
            .is_some()
        {
            return true;
        }
        if self.primary_press != Some(owner) {
            return false;
        }
        self.cancel_primary(dock);
        true
    }

    fn cancel_primary(&mut self, dock: &mut Dockspace) {
        self.geometry = None;
        self.pointer_anchor = None;
        self.primary_press = None;
        self.pending_drag = None;
        self.last_drag_update = None;
        self.last_drag_status = None;
        self.splitter_click = None;
        self.pressed_mode = None;
        self.pressed_action = None;
        self.pressed_close = None;
        self.keyboard = None;
        dock.cancel_all_gestures();
    }

    /// Cancels all pending and active dock gestures and closes any overflow popup.
    /// Call on window blur or global teardown.
    pub fn cancel(&mut self, dock: &mut Dockspace, chrome: &mut DockChromeState) -> bool {
        let had = self.has_active_gesture(dock) || self.middle_press.is_some();
        self.middle_press = None;
        self.cancel_primary(dock);
        chrome.close_popup() || had
    }

    /// The divider currently owned by keyboard input, for chrome focus indicators.
    pub fn focused_splitter(&self) -> Option<SplitterId> {
        self.keyboard.map(|resize| resize.id)
    }

    /// F6 cycles through operable dividers. Arrows move by 8 logical points,
    /// Shift+Arrow by 32. Enter commits, Space equalizes and Escape rolls back.
    pub fn handle_stroke(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        seat: SeatId,
        stroke: &KeyStroke,
    ) -> Result<Option<DockInputOutcome>, DockError> {
        if !self.accepts_frame(dock, surface) {
            return Ok(None);
        }
        let mods = stroke.modifiers;
        if mods.alt || mods.ctrl || mods.meta {
            return Ok(None);
        }
        if chrome.has_open_popup() && stroke.key == KeyCode::Escape {
            return self.popup_key(dock, chrome, surface, seat, &stroke.key);
        }
        if !chrome.has_open_popup()
            && self.primary_press.is_none()
            && self.middle_press.is_none()
            && self.resize_key(dock, surface, seat, &stroke.key, mods.shift)?
        {
            return Ok(Some(DockInputOutcome {
                repaint: true,
                manipulating: self.keyboard.is_some(),
                ..Default::default()
            }));
        }
        self.popup_key(dock, chrome, surface, seat, &stroke.key)
    }

    fn reanchor_pointer(
        &mut self,
        dock: &mut Dockspace,
        surface: &SolvedSurface,
        point: LogicalPoint,
    ) -> Result<(), DockError> {
        if let Some(last) = self.pointer_anchor.replace(point)
            && let Some(dockspace::ActiveResizeTarget::Splitter(id)) = dock.active_resize_target()
            && self
                .geometry
                .as_ref()
                .is_some_and(|old| !old.geometry_matches(surface))
        {
            rebase(dock, surface, id, last, &mut self.resize_buffers.0)?;
            self.geometry = Some(surface.clone());
        }
        Ok(())
    }

    /// Enters keyboard resize directly without committing any intervening divider.
    pub fn focus_splitter(
        &mut self,
        dock: &mut Dockspace,
        surface: &SolvedSurface,
        seat: SeatId,
        id: SplitterId,
    ) -> Result<bool, DockError> {
        let layout = surface.layout();
        // A policy change since presentation is reported by begin_splitter_resize.
        // The host must still own the release of a failed F6 press.
        if self.primary_press.is_some() || self.middle_press.is_some() {
            return Ok(false);
        }
        let Some(split) = layout
            .all_splitters()
            .find(|split| split.id == id && split.operable)
        else {
            return Ok(false);
        };
        if let Some(resize) = self.keyboard {
            if resize.seat != seat || resize.surface != layout.surface {
                return Ok(false);
            }
            if resize.id == id && !self.validate_splitter(dock, surface) {
                return Ok(true);
            }
        } else if dock.has_active_gesture() {
            return Ok(false);
        }
        self.splitter_click = None;
        dock.begin_splitter_resize(
            layout.surface,
            split.id,
            LogicalPoint::new(0., 0.)?,
            layout.bounds,
            layout.direction,
            surface.pane_metrics(),
        )?;
        self.geometry = Some(surface.clone());
        self.keyboard = Some(KeyboardResize {
            seat,
            surface: layout.surface,
            id: split.id,
            axis: split.axis,
            origin: match split.axis {
                Axis::Horizontal => split.draw_bounds.x(),
                Axis::Vertical => split.draw_bounds.y(),
            },
            delta: 0.,
        });
        Ok(true)
    }

    /// Releases only the keyboard session, discarding any uncommitted movement.
    pub fn blur_splitter(&mut self, dock: &mut Dockspace) -> bool {
        let Some(resize) = self.keyboard.take() else {
            return false;
        };
        self.geometry = None;
        if dock.active_resize_target() == Some(dockspace::ActiveResizeTarget::Splitter(resize.id)) {
            dock.cancel_resize();
        }
        true
    }

    /// Retire a vanished or disabled divider before dispatching the next input.
    pub fn validate_splitter(&mut self, dock: &mut Dockspace, surface: &SolvedSurface) -> bool {
        let Some(resize) = self.keyboard else {
            return false;
        };
        let owned =
            dock.active_resize_target() == Some(dockspace::ActiveResizeTarget::Splitter(resize.id));
        if owned
            && dock.policy().allow_resizing
            && surface
                .layout()
                .all_splitters()
                .any(|s| s.id == resize.id && s.operable)
        {
            return false;
        }
        self.blur_splitter(dock)
    }

    fn resize_key(
        &mut self,
        dock: &mut Dockspace,
        surface: &SolvedSurface,
        seat: SeatId,
        key: &KeyCode,
        shift: bool,
    ) -> Result<bool, DockError> {
        let layout = surface.layout();
        let metrics = surface.pane_metrics();
        if let Some(resize) = self.keyboard {
            if resize.seat != seat || resize.surface != layout.surface {
                return Ok(false);
            }
            if self.validate_splitter(dock, surface) {
                return Ok(false);
            }
        } else if dock.has_active_gesture() {
            return Ok(false);
        }
        if *key == KeyCode::Function(6) {
            let current = self.keyboard.map(|r| r.id);
            let dividers = || layout.all_splitters().filter(|s| s.operable);
            let count = dividers().count();
            if count == 0 {
                return Ok(false);
            }
            let pos = dividers().position(|s| Some(s.id) == current);
            let next = if shift {
                (pos.unwrap_or(0) + count - 1) % count
            } else {
                pos.map_or(0, |i| (i + 1) % count)
            };
            let Some(split) = dividers().nth(next) else {
                return Ok(false);
            };
            if self.keyboard.is_some_and(|resize| resize.delta != 0.) {
                dock.commit_resize()?;
                self.keyboard = None;
                self.geometry = None;
            }
            return self.focus_splitter(dock, surface, seat, split.id);
        }
        let Some(resize) = &mut self.keyboard else {
            return Ok(false);
        };
        match key {
            KeyCode::Arrow(direction) => {
                use NavDirection::{Down, Left, Right, Up};
                let sign = match (resize.axis, direction) {
                    (Axis::Horizontal, Left) | (Axis::Vertical, Up) => -1.,
                    (Axis::Horizontal, Right) | (Axis::Vertical, Down) => 1.,
                    _ => return Ok(false),
                };
                if self
                    .geometry
                    .as_ref()
                    .is_some_and(|old| !old.geometry_matches(surface))
                {
                    resize.origin = rebase(
                        dock,
                        surface,
                        resize.id,
                        LogicalPoint::new(0., 0.)?,
                        &mut self.resize_buffers.0,
                    )?;
                    resize.delta = 0.;
                    self.geometry = Some(surface.clone());
                }
                let delta = resize.delta + sign * if shift { 32. } else { 8. };
                let point = match resize.axis {
                    Axis::Horizontal => LogicalPoint::new(delta, 0.)?,
                    Axis::Vertical => LogicalPoint::new(0., delta)?,
                };
                dock.update_resize(point, metrics)?;
                // Do not accumulate invisible overshoot at a constraint. The
                // next opposite arrow must move immediately, even on key repeat.
                let solved = dock.solve_into(
                    layout.surface,
                    layout.bounds,
                    layout.direction,
                    metrics,
                    &mut self.resize_buffers.0,
                )?;
                if let Some(split) = solved.all_splitters().find(|s| s.id == resize.id) {
                    let position = match resize.axis {
                        Axis::Horizontal => split.draw_bounds.x(),
                        Axis::Vertical => split.draw_bounds.y(),
                    };
                    resize.delta = position - resize.origin;
                }
            }
            KeyCode::Escape => {
                self.geometry = None;
                self.keyboard = None;
                dock.cancel_resize();
            }
            KeyCode::Space => {
                let id = resize.id;
                self.geometry = None;
                self.keyboard = None;
                dock.commit_resize()?;
                dock.adjust_splitter(
                    layout.surface,
                    id,
                    SplitterAdjustment::Equalize { all: false },
                    layout.bounds,
                    layout.direction,
                    metrics,
                )?;
            }
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Tab => {
                self.geometry = None;
                self.keyboard = None;
                dock.commit_resize()?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Routes a key down. `None` lets the focused pane handle the key.
    pub fn handle_key(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        seat: SeatId,
        key: &KeyCode,
    ) -> Result<Option<DockInputOutcome>, DockError> {
        self.handle_stroke(
            dock,
            chrome,
            surface,
            seat,
            &KeyStroke::logical(key.clone(), Modifiers::default()),
        )
    }

    fn popup_key(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        seat: SeatId,
        key: &KeyCode,
    ) -> Result<Option<DockInputOutcome>, DockError> {
        let mut outcome = DockInputOutcome::default();
        if *key == KeyCode::Escape {
            if self.primary_press.is_some_and(|owner| owner.0 == seat) {
                self.cancel_primary(dock);
                outcome.repaint = true;
            }
            outcome.repaint |= self
                .middle_press
                .take_if(|press| press.owner.0 == seat)
                .is_some();
            outcome.repaint |= chrome.close_popup();
            return Ok(outcome.repaint.then_some(outcome));
        }
        let Some(popup) = surface
            .popup()
            .filter(|p| chrome.open_popup_node() == Some(p.tabs_node))
        else {
            return Ok(None);
        };
        let rows = &popup.menu.rows;
        if rows.is_empty() {
            return Ok(None);
        }
        let current = chrome
            .popup_cursor()
            .and_then(|key| rows.iter().position(|row| row.key == key))
            .or_else(|| rows.iter().position(|row| row.selected))
            .unwrap_or(0);
        let index = match key {
            KeyCode::Home => 0,
            KeyCode::End => rows.len() - 1,
            KeyCode::Arrow(NavDirection::Down | NavDirection::Right) => (current + 1) % rows.len(),
            KeyCode::Arrow(NavDirection::Up | NavDirection::Left) => {
                current.checked_sub(1).unwrap_or(rows.len() - 1)
            }
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                select_popup_tab(
                    dock,
                    chrome,
                    surface,
                    popup.tabs_node,
                    rows[current].key,
                    &mut outcome,
                )?;
                return Ok(Some(outcome));
            }
            _ => return Ok(None),
        };
        chrome.focus_popup_row(&popup.menu, index);
        outcome.repaint = true;
        Ok(Some(outcome))
    }

    /// Resolves and executes a semantic [`FocusCommand`] through `dockspace_host::focus::FocusNavigator`.
    pub fn handle_focus_command(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        focused_node: Option<NodeId>,
        command: FocusCommand,
    ) -> Result<Option<DockInputOutcome>, DockError> {
        if !self.accepts_frame(dock, surface) {
            return Ok(None);
        }
        let navigator = FocusNavigator {
            core: dock,
            layout: surface.layout(),
        };
        let Some(intent) = navigator.resolve(focused_node, command) else {
            return Ok(None);
        };
        let mut outcome = DockInputOutcome::default();
        match intent {
            FocusIntent::Cycle(tabs_node, step) => {
                let Some(group) = surface.layout().tabs(tabs_node) else {
                    return Ok(None);
                };
                if group.members.len() < 2 {
                    return Ok(None);
                }
                let current = group.members.iter().position(|m| m.selected).unwrap_or(0);
                let len = group.members.len() as isize;
                let next = (current as isize + step).rem_euclid(len) as usize;
                let next_key = group.members[next].key;
                outcome.repaint |= dock.select_tab(tabs_node, next_key)?;
                if let Some(strip) = surface.strip(tabs_node) {
                    chrome.ensure_tab_visible(tabs_node, next_key, strip);
                }
                outcome.focus_item = next_key.item();
                outcome.take_effects(dock);
            }
            FocusIntent::Action(action) => {
                let dispatch = execute_dock_action(dock, chrome, surface, action)?;
                outcome.repaint |= dispatch.repaint;
                outcome.close_outcome = dispatch.close_outcomes.into_iter().next();
                if let dockspace_host::actions::DockAction::SelectTab(_, key) = action {
                    outcome.focus_item = key.item();
                }
                outcome.take_effects(dock);
            }
            FocusIntent::FocusRegion {
                owner,
                node,
                raise_floating,
            } => {
                if let Some(fid) = raise_floating {
                    outcome.repaint |= dock.bring_floating_to_front(surface.surface(), fid)?;
                }
                outcome.focus_region = Some((owner, node, raise_floating));
                outcome.focus_item =
                    dock.selected_tab(node)
                        .and_then(|key| key.item())
                        .or_else(|| {
                            surface
                                .layout()
                                .all_panes()
                                .find(|pane| pane.node == node)
                                .map(|pane| pane.item)
                        });
                outcome.repaint = true;
            }
            FocusIntent::Cancel => {
                outcome.repaint |= self.cancel(dock, chrome);
            }
            FocusIntent::Adjust(splitter, adjustment) => {
                let layout = surface.layout();
                dock.adjust_splitter(
                    layout.surface,
                    splitter,
                    adjustment,
                    layout.bounds,
                    layout.direction,
                    surface.pane_metrics(),
                )?;
                outcome.repaint = true;
            }
        }
        Ok(Some(outcome))
    }

    /// Handles `Ctrl+Tab`, `Ctrl+Shift+Tab`, `Ctrl+PageDown`, and `Ctrl+PageUp` tab cycling via
    /// [`Self::handle_focus_command`].
    pub fn handle_tab_cycle_stroke(
        &mut self,
        dock: &mut Dockspace,
        chrome: &mut DockChromeState,
        surface: &SolvedSurface,
        focused_node: Option<NodeId>,
        stroke: &KeyStroke,
    ) -> Result<Option<DockInputOutcome>, DockError> {
        let mods = stroke.modifiers;
        if !mods.ctrl || mods.alt || mods.meta {
            return Ok(None);
        }
        let command = match stroke.key {
            KeyCode::Tab => {
                if mods.shift {
                    FocusCommand::FocusPrevTab
                } else {
                    FocusCommand::FocusNextTab
                }
            }
            KeyCode::PageDown if !mods.shift => FocusCommand::FocusNextTab,
            KeyCode::PageUp if !mods.shift => FocusCommand::FocusPrevTab,
            _ => return Ok(None),
        };
        self.handle_focus_command(dock, chrome, surface, focused_node, command)
    }

    /// Polls native dwell-to-activate-tab timers during active drags.
    pub fn poll_timers(&mut self, dock: &mut Dockspace, now: Duration) -> bool {
        dock.poll_timers(now)
    }
}

// Reopen from the original committed weights so Escape still has the exact
// rollback point. Offset the new anchor by the *visible* preview displacement
// in the new geometry, never by the window or constraint change itself.
fn rebase(
    dock: &mut Dockspace,
    surface: &SolvedSurface,
    id: SplitterId,
    last: LogicalPoint,
    buffers: &mut dockspace::SolveBuffers,
) -> Result<f64, DockError> {
    let layout = surface.layout();
    let metrics = surface.pane_metrics();
    let position = |frame: &dockspace::SurfaceLayout| {
        let split = frame
            .all_splitters()
            .find(|s| s.id == id && s.operable)
            .ok_or(DockError::UnknownSplitter(id))?;
        Ok::<_, DockError>((
            split.axis,
            match split.axis {
                Axis::Horizontal => split.draw_bounds.x(),
                Axis::Vertical => split.draw_bounds.y(),
            },
        ))
    };
    let (axis, current) = position(layout)?;
    dock.cancel_resize();
    let committed = dock.solve_into(
        layout.surface,
        layout.bounds,
        layout.direction,
        metrics,
        buffers,
    )?;
    let delta = current - position(committed)?.1;
    let anchor = match axis {
        Axis::Horizontal => LogicalPoint::new(last.x() - delta, last.y())?,
        Axis::Vertical => LogicalPoint::new(last.x(), last.y() - delta)?,
    };
    dock.begin_splitter_resize(
        layout.surface,
        id,
        anchor,
        layout.bounds,
        layout.direction,
        metrics,
    )?;
    Ok(current)
}

fn drag_update(
    surface: &SolvedSurface,
    point: LogicalPoint,
    modifiers: DragModifiers,
    now: Duration,
    desktop: Option<DesktopDragInput>,
) -> DragUpdate {
    let layout = surface.layout();
    let tab_point = desktop.as_ref().map_or(Some(point), |desktop| {
        desktop.hovered_local_pos.filter(|_| {
            desktop.hovered_surface == Some(surface.surface()) && !desktop.over_foreign_window
        })
    });
    let mut update = match desktop {
        Some(desktop) => DragUpdate::desktop(desktop, layout.direction, now),
        None => DragUpdate::local(
            surface.surface(),
            point,
            layout.bounds,
            layout.direction,
            now,
        ),
    };
    update.modifiers = modifiers;
    if let Some(point) = tab_point {
        (update.tab_slot, update.over_own_chrome) = surface.tab_drop_target(point);
    }
    update
}

fn select_popup_tab(
    dock: &mut Dockspace,
    chrome: &mut DockChromeState,
    surface: &SolvedSurface,
    tabs_node: NodeId,
    key: TabKey,
    outcome: &mut DockInputOutcome,
) -> Result<(), DockError> {
    if !dock.select_tab(tabs_node, key)?
        && let Some(strip) = surface.strip(tabs_node)
    {
        chrome.ensure_tab_visible(tabs_node, key, strip);
    }
    chrome.close_popup();
    outcome.repaint = true;
    outcome.take_effects(dock);
    outcome.focus_item = outcome.focus_item.or_else(|| key.item());
    Ok(())
}

fn tab_press(hit: SurfaceHit) -> Option<TabPress> {
    let SurfaceHit::TabStrip {
        tabs_node,
        hit: TabStripHit::TabBody(key) | TabStripHit::TabClose(key),
        ..
    } = hit
    else {
        return None;
    };
    Some(TabPress { tabs_node, key })
}

/// Hostless hover-dwell tracker that spring-loads inactive dock tabs during an external drag.
///
/// The caller supplies frame delta `dt` and active drag state so this stays hostless
/// (`wasm32`-clean, zero ambient clocks).
#[derive(Debug, Clone)]
pub struct TabSpringLoad {
    timer: dockspace_host::timing::HoverRevealTimer<ItemId>,
    elapsed: Duration,
}

impl Default for TabSpringLoad {
    fn default() -> Self {
        Self::new(Duration::from_millis(400))
    }
}

impl TabSpringLoad {
    /// Uses the specified hover delay before activating a tab.
    pub fn new(delay: Duration) -> Self {
        Self {
            timer: dockspace_host::timing::HoverRevealTimer::new(delay),
            elapsed: Duration::ZERO,
        }
    }

    /// Resets dwell tracking (for example when a drag ends or is cancelled).
    pub fn reset(&mut self) {
        self.timer.reset();
        self.elapsed = Duration::ZERO;
    }

    /// Advances dwell timing against the solved tab headers.
    ///
    /// Returns `Some(item)` once when an active drag hovers an unselected item tab for `delay`.
    pub fn update(
        &mut self,
        surface: &SolvedSurface,
        dragging: bool,
        point: Option<[f32; 2]>,
        dt: Duration,
    ) -> Option<ItemId> {
        if !dragging {
            self.reset();
            return None;
        }
        let target = point
            .and_then(|pos| surface.tab_at(pos))
            .filter(|tab| !tab.selected)
            .and_then(|tab| tab.item);
        let Some(item) = target else {
            self.reset();
            return None;
        };
        // The delta belongs to this sample, including the first sample on a new tab.
        let before = self.timer.revealed().copied();
        self.timer.update(Some(item), self.elapsed);
        self.elapsed = self.elapsed.saturating_add(dt);
        let after = self.timer.update(Some(item), self.elapsed).revealed;
        after.filter(|_| after != before)
    }
}

/// Activates `item` inside `dock`, selecting every enclosing tab and opening collapsed edge docks.
pub fn activate_tab(dock: &mut Dockspace, item: ItemId) -> Result<bool, DockError> {
    dock.activate_item(item)
}

fn close_tab_key(
    dock: &mut Dockspace,
    chrome: &mut DockChromeState,
    surface: SurfaceId,
    tab: TabPress,
    outcome: &mut DockInputOutcome,
) -> Result<(), DockError> {
    // The presented hit map can outlive a document mutation between down and up.
    if !dock
        .tabs_members(tab.tabs_node)
        .is_some_and(|members| members.iter().any(|m| m.key == tab.key && m.visible))
        || !dock.focusable_tabs_nodes(surface).contains(&tab.tabs_node)
    {
        return Ok(());
    }
    if !dock.can_close_tab(tab.tabs_node, tab.key) {
        outcome.close_outcome = Some(CloseOutcome::Vetoed);
        return Ok(());
    }
    outcome.repaint |= chrome.close_popup();
    let request = dock.request_interactive_close(tab.key.close_scope())?;
    if request.pending_origin == Some(dockspace::PendingOrigin::Reused) {
        return Ok(());
    }
    let close_outcome = request.outcome;
    outcome.repaint |= !matches!(close_outcome, CloseOutcome::Vetoed);
    outcome.close_outcome = Some(close_outcome);
    outcome.take_effects(dock);
    Ok(())
}
