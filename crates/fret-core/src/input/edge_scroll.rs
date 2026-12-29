//! Edge scrolling for captured input and application drag sessions.

use super::{
    Capture, CaptureMode, DispatchOptions, GestureId, InputDeviceId, PointerId, SequencePhase,
    drag::ActiveTransfer,
};
use crate::{
    NodeId, OccupantId, UiTree,
    behaviors::Interaction,
    layout::scroll::{EdgeScrollOwner, EdgeScrollSequence},
};

/// Default activation distance in logical pixels from either viewport edge.
pub const DEFAULT_EDGE_ZONE: f64 = 24.0;
/// Default maximum scroll speed in logical pixels per second.
pub const DEFAULT_MAX_SPEED: f64 = 720.0;

/// Opt-in edge auto-scroll target and kinematics override for an active pointer capture.
///
/// Cross-container drags (such as Kanban boards) use this override to route edge
/// auto-scrolling to the currently hovered container instead of the capture's source node.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct CaptureEdgeScrollOverride {
    /// Node whose routed ancestors are searched for scrollable viewports.
    /// When `None`, capture edge auto-scroll is disabled for this capture.
    pub target: Option<NodeId>,
    /// Optional activation distance from either viewport edge in logical pixels.
    /// Defaults to [`DEFAULT_EDGE_ZONE`] when `None`, non-finite, or non-positive.
    pub edge_zone: Option<f64>,
    /// Optional peak scroll speed in logical pixels per second.
    /// Defaults to [`DEFAULT_MAX_SPEED`] when `None`, non-finite, or non-positive.
    pub max_speed: Option<f64>,
}

impl CaptureEdgeScrollOverride {
    /// Routes capture edge auto-scroll through `target` and its routed scroll ancestors.
    pub const fn target(target: NodeId) -> Self {
        Self {
            target: Some(target),
            edge_zone: None,
            max_speed: None,
        }
    }

    /// Suppresses capture edge auto-scroll for this capture.
    pub const fn disabled() -> Self {
        Self {
            target: None,
            edge_zone: None,
            max_speed: None,
        }
    }

    /// Overrides the edge activation distance in logical pixels.
    #[must_use]
    pub const fn with_edge_zone(mut self, edge_zone: f64) -> Self {
        self.edge_zone = Some(edge_zone);
        self
    }

    /// Overrides the peak scroll velocity in logical pixels per second.
    #[must_use]
    pub const fn with_max_speed(mut self, max_speed: f64) -> Self {
        self.max_speed = Some(max_speed);
        self
    }
}

/// Signed scroll speed at a position measured from the viewport's leading edge.
/// Each edge zone is capped at half the extent. Speed ramps linearly from zero
/// at the inner edge of the zone to `max_speed` at and beyond the viewport edge.
pub fn edge_scroll_velocity(position: f64, extent: f64, zone: f64, max_speed: f64) -> f64 {
    if !position.is_finite()
        || !extent.is_finite()
        || !zone.is_finite()
        || !max_speed.is_finite()
        || extent <= 0.0
        || zone <= 0.0
        || max_speed <= 0.0
    {
        return 0.0;
    }
    let zone = zone.min(extent / 2.0);
    if zone == 0.0 {
        return 0.0;
    }
    let leading = (1.0 - position / zone).clamp(0.0, 1.0);
    let trailing = (1.0 - (extent - position) / zone).clamp(0.0, 1.0);
    (trailing - leading) * max_speed
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ResolvedCaptureEdgeScroll {
    pub(super) spec: CaptureEdgeScrollOverride,
    pub(super) target: Option<OccupantId>,
}

type EdgeSteps = [Option<(NodeId, f32)>; 2];

#[derive(Clone, Copy)]
struct CaptureEdgeRoute {
    target: NodeId,
    point: [f32; 2],
    selecting: bool,
    edge_zone: Option<f64>,
    max_speed: Option<f64>,
}

impl UiTree {
    /// Overrides the target node and optional kinematics used for capture edge auto-scroll.
    ///
    /// Pass `None` to restore the default behavior rooted at the capture's target node.
    /// Returns `false` if no active capture matches `(device, pointer)`.
    pub fn set_capture_edge_scroll_target(
        &mut self,
        device: InputDeviceId,
        pointer: PointerId,
        override_spec: Option<CaptureEdgeScrollOverride>,
    ) -> bool {
        let Some(index) = self
            .input
            .captures
            .iter()
            .position(|c| c.route.device == device && c.route.spec.id == pointer)
        else {
            return false;
        };
        let old = self.input.captures[index].route;
        let resolved = override_spec.map(|spec| ResolvedCaptureEdgeScroll {
            spec,
            target: spec.target.and_then(|node| self.occupant_id(node)),
        });
        let old_target = old.edge_scroll.and_then(|entry| entry.target);
        let new_target = resolved.and_then(|entry| entry.target);
        if old.edge_scroll != resolved {
            self.input.captures[index].route.edge_scroll = resolved;
            if old_target != new_target
                || old.edge_scroll.is_some() != resolved.is_some()
                || resolved.is_some_and(|entry| entry.target.is_none())
            {
                self.retire_edge_scroll_capture(old);
            }
        }
        true
    }

    pub(crate) fn has_edge_scroll_work(&self) -> bool {
        self.input.arena.transfers().any(|(id, transfer)| {
            self.drag_edge_route(id, transfer)
                .is_some_and(|(owner, hit, point)| {
                    self.edge_scroll_steps(owner, hit, point, false, None, None)
                        .iter()
                        .any(Option::is_some)
                })
        }) || self.captures().any(|capture| {
            self.capture_edge_route(capture).is_some_and(|route| {
                self.edge_scroll_steps(
                    self.capture_edge_owner(capture),
                    route.target,
                    route.point,
                    route.selecting,
                    route.edge_zone,
                    route.max_speed,
                )
                .iter()
                .any(Option::is_some)
            })
        })
    }

    pub(crate) fn has_edge_scroll_work_on(&self, surface: NodeId) -> bool {
        self.input
            .arena
            .transfers()
            .filter(|(_, transfer)| transfer.root == surface)
            .any(|(id, transfer)| {
                self.drag_edge_route(id, transfer)
                    .is_some_and(|(owner, hit, point)| {
                        self.edge_scroll_steps(owner, hit, point, false, None, None)
                            .iter()
                            .any(Option::is_some)
                    })
            })
            || self
                .captures()
                .filter(|capture| capture.surface == surface)
                .any(|capture| {
                    self.capture_edge_route(capture).is_some_and(|route| {
                        self.edge_scroll_steps(
                            self.capture_edge_owner(capture),
                            route.target,
                            route.point,
                            route.selecting,
                            route.edge_zone,
                            route.max_speed,
                        )
                        .iter()
                        .any(Option::is_some)
                    })
                })
    }

    pub(crate) fn tick_edge_scroll(&mut self, dt: f32) -> bool {
        if dt <= 0.0 {
            return false;
        }
        let mut changed = false;
        for id in self.transfer_ids() {
            let Some((owner, hit, point)) = self
                .input
                .arena
                .transfer(id)
                .and_then(|transfer| self.drag_edge_route(id, transfer))
            else {
                continue;
            };
            if self.apply_edge_scroll(owner, hit, point, dt, false, None, None) {
                changed = true;
                if let Some(position) = self
                    .input
                    .arena
                    .transfer_mut(id)
                    .and_then(|transfer| transfer.position.as_mut())
                {
                    if position.has_custom_policy() {
                        position.needs_rehit = true;
                    } else {
                        self.reconcile_transfer_over(id, point, DispatchOptions::default());
                    }
                }
            }
        }
        for index in 0..self.input.captures.len() {
            let capture = self.input.captures[index].route;
            if let Some(route) = self.capture_edge_route(capture) {
                if self.apply_edge_scroll(
                    self.capture_edge_owner(capture),
                    route.target,
                    route.point,
                    dt,
                    route.selecting,
                    route.edge_zone,
                    route.max_speed,
                ) {
                    changed = true;
                    if route.selecting {
                        self.refresh_text_selection_point(
                            route.target,
                            (capture.device, capture.spec.id),
                            route.point,
                        );
                    }
                }
            } else if let Some(entry) = capture.edge_scroll {
                if entry.target.is_some_and(|occ| !occ.is_live_in(self))
                    && let Some(slot) = self.input.captures[index].route.edge_scroll.as_mut()
                {
                    slot.target = None;
                }
                self.retire_edge_scroll_capture(capture);
            }
        }
        changed
    }

    pub(super) fn retire_edge_scroll_gesture(&mut self, id: GestureId) {
        self.retire_edge_scroll_owners(|owner| owner.sequence == EdgeScrollSequence::Gesture(id));
    }

    pub(super) fn retire_edge_scroll_capture(&mut self, capture: Capture) {
        let owner = self.capture_edge_owner(capture);
        self.retire_edge_scroll_owners(|candidate| candidate == owner);
    }

    pub(super) fn retire_edge_scroll_overrides_in(&mut self, root: NodeId, subtree: bool) {
        let mut index = 0;
        while index < self.input.captures.len() {
            let capture = self.input.captures[index].route;
            if let Some(entry) = capture.edge_scroll
                && let Some(target) = entry.target
                && (!target.is_live_in(self)
                    || target.node == root
                    || subtree && self.is_within(target.node, root))
            {
                if !target.is_live_in(self)
                    && let Some(slot) = self.input.captures[index].route.edge_scroll.as_mut()
                {
                    slot.target = None;
                }
                self.retire_edge_scroll_capture(capture);
            }
            index += 1;
        }
    }

    pub(super) fn retire_invalid_edge_scroll_overrides(&mut self) {
        let mut index = 0;
        while index < self.input.captures.len() {
            let capture = self.input.captures[index].route;
            if let Some(entry) = capture.edge_scroll
                && let Some(target) = entry.target
                && !self.capture_edge_override_valid(capture, target)
            {
                if !target.is_live_in(self)
                    && let Some(slot) = self.input.captures[index].route.edge_scroll.as_mut()
                {
                    slot.target = None;
                }
                self.retire_edge_scroll_capture(capture);
            }
            index += 1;
        }
    }

    fn capture_edge_override_valid(&self, capture: Capture, target: OccupantId) -> bool {
        target.is_live_in(self)
            && self.interaction_root(target.node) == capture.surface
            && self.can_interact_for_seat(
                capture.surface,
                capture.seat.seat,
                target.node,
                Interaction::Pointer,
            )
            && self
                .input_route_policy_for_seat(capture.surface, capture.seat.seat, target.node)
                .allows_ui()
    }

    fn drag_edge_route(
        &self,
        id: GestureId,
        transfer: &ActiveTransfer,
    ) -> Option<(EdgeScrollOwner, NodeId, [f32; 2])> {
        let position = transfer.position?;
        transfer.session.is_live().then_some((
            EdgeScrollOwner {
                root: transfer.root,
                sequence: EdgeScrollSequence::Gesture(id),
                seat: self.seat_stamp(transfer.session.seat()),
            },
            position.hit?,
            position.point,
        ))
    }

    fn capture_edge_owner(&self, capture: Capture) -> EdgeScrollOwner {
        let key = capture.sequence_key();
        let gesture = match capture.mode {
            CaptureMode::GestureEdit(id, _) => Some(id),
            _ => self.input.arena.active_id(key),
        };
        EdgeScrollOwner {
            root: capture.surface,
            seat: capture.seat,
            sequence: gesture.map_or(
                EdgeScrollSequence::Capture(key),
                EdgeScrollSequence::Gesture,
            ),
        }
    }

    pub(super) fn capture_allows_drag_scroll(&self, capture: Capture) -> bool {
        !capture.spec.pointer_lock
            && capture.touch_scroll.is_none()
            && self.window_has_focus(capture.surface)
            && self.capture_available(capture)
            && match capture.mode {
                CaptureMode::GestureEdit(id, _) => {
                    self.input.arena.sequence(id).is_some_and(|sequence| {
                        !matches!(
                            sequence.phase,
                            SequencePhase::Ended | SequencePhase::Cancelled
                        )
                    })
                }
                _ => true,
            }
    }

    fn capture_edge_route(&self, capture: Capture) -> Option<CaptureEdgeRoute> {
        if !self.capture_allows_drag_scroll(capture) {
            return None;
        }
        if let Some(override_entry) = capture.edge_scroll {
            let target = override_entry.target?;
            if !self.capture_edge_override_valid(capture, target) {
                return None;
            }
            return Some(CaptureEdgeRoute {
                target: target.node,
                point: capture.point?,
                selecting: false,
                edge_zone: override_entry.spec.edge_zone,
                max_speed: override_entry.spec.max_speed,
            });
        }
        let (target, selecting) = if capture.press.is_some() {
            (
                self.selection_drag_target(
                    capture.surface,
                    (capture.device, capture.spec.id),
                    capture.spec.target,
                )?,
                true,
            )
        } else {
            (capture.spec.target, false)
        };
        Some(CaptureEdgeRoute {
            target,
            point: capture.point?,
            selecting,
            edge_zone: None,
            max_speed: None,
        })
    }

    fn edge_scroll_steps(
        &self,
        owner: EdgeScrollOwner,
        target: NodeId,
        point: [f32; 2],
        selecting: bool,
        edge_zone_override: Option<f64>,
        max_speed_override: Option<f64>,
    ) -> EdgeSteps {
        let mut steps = [None; 2];
        if !self.is_seat_stamp_live(owner.seat)
            || !self.can_interact_for_seat(
                owner.root,
                owner.seat.seat,
                target,
                Interaction::Pointer,
            )
            || !self
                .input_route_policy_for_seat(owner.root, owner.seat.seat, target)
                .allows_ui()
        {
            return steps;
        }
        let mut resolved = [false; 2];
        let zone = edge_zone_override
            .filter(|zone| zone.is_finite() && *zone > 0.0)
            .unwrap_or(DEFAULT_EDGE_ZONE);
        let max_speed = max_speed_override
            .filter(|speed| speed.is_finite() && *speed > 0.0)
            .unwrap_or(DEFAULT_MAX_SPEED);
        let edge_zone = zone as f32;
        for id in self.routed_ancestors(owner.root, target) {
            if let Some(view) = self.scroll_viewport_rect(id)
                && self.is_seat_stamp_live(owner.seat)
                && self.can_interact_for_seat(owner.root, owner.seat.seat, id, Interaction::Pointer)
                && self
                    .input_route_policy_for_seat(owner.root, owner.seat.seat, id)
                    .allows_ui()
                && let Some(local) = self
                    .world_space(id)
                    .and_then(|space| space.unproject(point))
            {
                let bounds = [[view.x, view.width], [view.y, view.height]];
                for axis in 0..2 {
                    if resolved[axis] || !self.styles.flags[id].scroll_axes()[axis] {
                        continue;
                    }
                    let [cross_start, cross_size] = bounds[1 - axis];
                    if !selecting
                        && !(cross_start - edge_zone..=cross_start + cross_size + edge_zone)
                            .contains(&local[1 - axis])
                    {
                        continue;
                    }
                    let [start, extent] = bounds[axis];
                    let position = local[axis] - start;
                    if !selecting && !(-edge_zone..=extent + edge_zone).contains(&position) {
                        continue;
                    }
                    let speed = edge_scroll_velocity(
                        f64::from(position),
                        f64::from(extent),
                        zone,
                        max_speed,
                    ) as f32;
                    if speed == 0.0 || self.scroll_limit(id)[axis] == 0.0 {
                        continue;
                    }
                    if self.can_chain_edge_scroll(owner, id, axis, speed) {
                        steps[axis] = Some((id, speed));
                        resolved[axis] = true;
                    } else if self.scroll_contains(
                        id,
                        std::array::from_fn(|other| if other == axis { speed } else { 0.0 }),
                    ) {
                        resolved[axis] = true;
                    }
                }
            }
            if resolved == [true; 2] || self.scroll_chain_boundary(owner.root, id) {
                break;
            }
        }
        steps
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_edge_scroll(
        &mut self,
        owner: EdgeScrollOwner,
        target: NodeId,
        point: [f32; 2],
        dt: f32,
        selecting: bool,
        edge_zone_override: Option<f64>,
        max_speed_override: Option<f64>,
    ) -> bool {
        let steps = self.edge_scroll_steps(
            owner,
            target,
            point,
            selecting,
            edge_zone_override,
            max_speed_override,
        );
        let mut changed = false;
        for (axis, step) in steps.into_iter().enumerate() {
            if let Some((id, speed)) = step {
                changed |= self.chain_edge_scroll(owner, id, axis, speed * dt);
            }
        }
        changed
    }
}
