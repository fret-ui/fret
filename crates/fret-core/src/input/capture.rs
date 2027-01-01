use bitflags::bitflags;

use super::{
    ActionId, Capture, CaptureMode, ChangeSource, InputResponse, PointerButton, PointerCapture,
    PointerId, PointerInput, PointerPhase, ScrollSourceId,
    arena::{
        ArenaCandidateId, AxisDragOptions, GestureDelivery, GestureEvent, GestureId, GestureSpec,
    },
};
use crate::{NodeId, UiTree, behaviors::Interaction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TouchScroll {
    Pending,
    Active(ScrollSourceId),
}

bitflags! {
    /// Event classes recognized by a capture-phase rule.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CaptureIntercept: u8 {
        /// Pointer input other than wheel input.
        const POINTER = 1 << 0;
        /// Keyboard input.
        const KEY = 1 << 1;
        /// Wheel scrolling input.
        const WHEEL = 1 << 2;
    }
}

/// A declarative action in the root-to-target capture phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRule {
    pub(super) events: CaptureIntercept,
    pub(super) action: Option<ActionId>,
    pub(super) stop: bool,
}

impl CaptureRule {
    /// Matches the given event classes without invoking an action or stopping propagation.
    pub const fn new(events: CaptureIntercept) -> Self {
        Self {
            events,
            action: None,
            stop: false,
        }
    }

    /// Selects the action to invoke during capture.
    #[must_use]
    pub const fn with_action(mut self, action: Option<ActionId>) -> Self {
        self.action = action;
        self
    }

    /// Controls whether a match stops further routing.
    #[must_use]
    pub const fn with_stop(mut self, stop: bool) -> Self {
        self.stop = stop;
        self
    }

    /// Event classes that match this rule.
    pub const fn events(&self) -> CaptureIntercept {
        self.events
    }

    /// Action triggered at the capturing node before routing continues.
    pub const fn action(&self) -> Option<ActionId> {
        self.action
    }

    /// Stops the route at this node when the rule matches.
    pub const fn stop(&self) -> bool {
        self.stop
    }
}

impl UiTree {
    /// Sets direction and release policy before an axis-drag candidate receives its first sample.
    pub fn configure_axis_drag(
        &mut self,
        gesture: GestureId,
        candidate: ArenaCandidateId,
        options: AxisDragOptions,
    ) -> bool {
        let space = self
            .input
            .arena
            .candidate_registration(gesture, candidate)
            .and_then(|registration| self.node_to_surface(registration.owner.node));
        space.is_some_and(|space| {
            self.input
                .arena
                .configure_axis_drag(gesture, candidate, options, space)
        })
    }

    /// Hands an active descendant pan to a registered edge drag. The controller supplies
    /// the point at which it reached its dismissal edge as the new slop origin.
    pub fn handoff_scroll_pan(
        &mut self,
        gesture: GestureId,
        candidate: ArenaCandidateId,
        edge: [f32; 2],
    ) -> bool {
        let arena = &self.input.arena;
        let Some(sequence) = arena.sequence(gesture).copied() else {
            return false;
        };
        let key = sequence.key;
        let Some(owner) = arena
            .candidate_registration(gesture, candidate)
            .map(|registration| registration.owner)
        else {
            return false;
        };
        if self.occupant_epoch(owner.node) != Some(owner.occupant)
            || !self.can_interact_for_seat(
                sequence.surface,
                sequence.seat,
                owner.node,
                Interaction::Edit,
            )
            || !self
                .capture_for(key.device, key.pointer)
                .is_some_and(|capture| {
                    capture.surface == sequence.surface
                        && capture.touch_scroll == Some(TouchScroll::Active(key.scroll_source()))
                        && self.is_within(capture.spec.target, owner.node)
                })
        {
            return false;
        }
        let Some((from, to)) = self
            .layout_point(owner.node, edge)
            .zip(self.layout_point(owner.node, sequence.last))
        else {
            return false;
        };
        let delta = [to[0] - from[0], to[1] - from[1]];
        let distance = (sequence.last[0] - edge[0]).hypot(sequence.last[1] - edge[1]);
        let events = self
            .input
            .arena
            .handoff_scroll_pan(gesture, candidate, delta, distance);
        self.publish_gesture_events(&events, [0.0; 2]);
        !events.is_empty()
    }

    /// Replaces the node's capture rules in evaluation order. Pass an empty slice to clear them.
    pub fn set_capture_rules(&mut self, id: NodeId, rules: &[CaptureRule]) {
        let before = self.resolve_effective_hit_mode(id);
        self.set_node_list(id, rules, |node| &mut node.capture);
        if before != self.resolve_effective_hit_mode(id) {
            self.invalidate_pointer_geometry();
        }
    }

    pub(super) fn capture_route(
        &mut self,
        path: &[NodeId],
        event: CaptureIntercept,
        source: ChangeSource,
    ) -> Option<NodeId> {
        for &id in path.iter().rev() {
            let mut index = 0;
            while let Some(rule) = self
                .input
                .nodes
                .get(id)
                .and_then(|node| node.capture.get(index))
                .copied()
            {
                index += 1;
                if rule.events.contains(event) {
                    if let Some(action) = rule.action {
                        self.trigger_id(id, action, source);
                    }
                    if rule.stop {
                        return Some(id);
                    }
                }
            }
        }
        None
    }

    pub(super) fn route_touch_scroll(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        capture: Capture,
        gestures: &[GestureEvent],
    ) -> Option<InputResponse> {
        let PointerInput {
            id,
            point,
            phase: PointerPhase::Move(_),
            ..
        } = event
        else {
            return None;
        };
        if !matches!(id, PointerId::Touch(_)) {
            return None;
        }
        let target = if let Some(TouchScroll::Active(source)) = capture.touch_scroll {
            let target = self
                .touch_pan_target(root, source)
                .unwrap_or(capture.spec.target);
            if target != capture.spec.target {
                let mut next = capture;
                next.spec.target = target;
                next.point = Some(point);
                self.set_capture_for(capture.device, id, Some(next));
            }
            target
        } else {
            let event = gestures.iter().find(|event| {
                matches!(event.delivery, GestureDelivery::Begin { .. })
                    && matches!(event.spec, GestureSpec::ScrollPan { .. })
            })?;
            let sequence = self.input.arena.sequence(event.gesture)?;
            let source = sequence.key.scroll_source();
            let target = self
                .touch_pan_target(root, source)
                .unwrap_or(event.owner.node);
            self.hover_at(root, id, point, None);
            self.set_capture_for(
                capture.device,
                id,
                Some(Capture {
                    spec: PointerCapture {
                        target,
                        button: PointerButton::Primary,
                        ..capture.spec
                    },
                    device: capture.device,
                    sequence: capture.sequence,
                    seat: capture.seat,
                    surface: root,
                    press: None,
                    visual_press: None,
                    touch_scroll: Some(TouchScroll::Active(source)),
                    mode: CaptureMode::Pointer,
                    lock_cursor: capture.lock_cursor,
                    point: Some(point),
                    token: None,
                    edge_scroll: None,
                }),
            );
            target
        };
        Some(InputResponse::routed(Some(target), true))
    }
}
