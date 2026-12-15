//! Edge scrolling for captured input and application drag sessions.

use super::{
    Capture, CaptureMode, DispatchOptions, GestureId, SequencePhase, drag::ActiveTransfer,
};
use crate::{
    NodeId, UiTree,
    behaviors::Interaction,
    layout::scroll::{EdgeScrollOwner, EdgeScrollSequence},
};

/// Default activation distance in logical pixels from either viewport edge.
pub const DEFAULT_EDGE_ZONE: f64 = 24.0;
/// Default maximum scroll speed in logical pixels per second.
pub const DEFAULT_MAX_SPEED: f64 = 720.0;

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

type EdgeSteps = [Option<(NodeId, f32)>; 2];

impl UiTree {
    pub(crate) fn has_edge_scroll_work(&self) -> bool {
        self.input.arena.transfers().any(|(id, transfer)| {
            self.drag_edge_route(id, transfer)
                .is_some_and(|(owner, hit, point)| {
                    self.edge_scroll_steps(owner, hit, point, false)
                        .iter()
                        .any(Option::is_some)
                })
        }) || self.captures().any(|capture| {
            self.capture_edge_route(capture)
                .is_some_and(|(target, point)| {
                    self.edge_scroll_steps(
                        self.capture_edge_owner(capture),
                        target,
                        point,
                        capture.press.is_some(),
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
            if self.apply_edge_scroll(owner, hit, point, dt, false) {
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
            if let Some((target, point)) = self.capture_edge_route(capture)
                && self.apply_edge_scroll(
                    self.capture_edge_owner(capture),
                    target,
                    point,
                    dt,
                    capture.press.is_some(),
                )
            {
                changed = true;
                if capture.press.is_some() {
                    self.refresh_text_selection_point(
                        target,
                        (capture.device, capture.spec.id),
                        point,
                    );
                }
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

    fn capture_edge_route(&self, capture: Capture) -> Option<(NodeId, [f32; 2])> {
        if capture.spec.pointer_lock
            || capture.touch_scroll.is_some()
            || !self.window_has_focus(capture.surface)
            || !self.capture_available(capture)
            || matches!(capture.mode, CaptureMode::GestureEdit(id, _)
            if self.input.arena.sequence(id).is_none_or(|sequence| {
                matches!(sequence.phase, SequencePhase::Ended | SequencePhase::Cancelled)
            }))
        {
            return None;
        }
        let target = if capture.press.is_some() {
            self.selection_drag_target(
                capture.surface,
                (capture.device, capture.spec.id),
                capture.spec.target,
            )?
        } else {
            capture.spec.target
        };
        Some((target, capture.point?))
    }

    fn edge_scroll_steps(
        &self,
        owner: EdgeScrollOwner,
        target: NodeId,
        point: [f32; 2],
        selecting: bool,
    ) -> EdgeSteps {
        let mut steps = [None; 2];
        let mut resolved = [false; 2];
        let edge_zone = DEFAULT_EDGE_ZONE as f32;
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
                        DEFAULT_EDGE_ZONE,
                        DEFAULT_MAX_SPEED,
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

    fn apply_edge_scroll(
        &mut self,
        owner: EdgeScrollOwner,
        target: NodeId,
        point: [f32; 2],
        dt: f32,
        selecting: bool,
    ) -> bool {
        let steps = self.edge_scroll_steps(owner, target, point, selecting);
        let mut changed = false;
        for (axis, step) in steps.into_iter().enumerate() {
            if let Some((id, speed)) = step {
                changed |= self.chain_edge_scroll(owner, id, axis, speed * dt);
            }
        }
        changed
    }
}

#[cfg(test)]
mod velocity_tests {
    use super::*;

    #[test]
    fn velocity_ramps_at_each_edge_and_caps_overlapping_zones() {
        for (position, expected) in [
            (-1.0, -720.0),
            (12.0, -360.0),
            (24.0, 0.0),
            (88.0, 360.0),
            (101.0, 720.0),
        ] {
            assert_eq!(
                edge_scroll_velocity(position, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
                expected
            );
        }
        assert_eq!(
            edge_scroll_velocity(2.0, 8.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
            -360.0
        );
        assert_eq!(
            edge_scroll_velocity(4.0, 8.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED),
            0.0
        );
    }

    #[test]
    fn velocity_is_zero_for_invalid_input() {
        for index in 0..4 {
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let mut inputs = [0.0, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED];
                inputs[index] = value;
                let [position, extent, zone, max_speed] = inputs;
                assert_eq!(edge_scroll_velocity(position, extent, zone, max_speed), 0.0);
            }
        }
        for index in 1..4 {
            for value in [0.0, -1.0] {
                let mut inputs = [0.0, 100.0, DEFAULT_EDGE_ZONE, DEFAULT_MAX_SPEED];
                inputs[index] = value;
                let [position, extent, zone, max_speed] = inputs;
                assert_eq!(edge_scroll_velocity(position, extent, zone, max_speed), 0.0);
            }
        }
    }
}
