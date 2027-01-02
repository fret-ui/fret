use std::ops::ControlFlow;

use crate::{
    EventKind, InputRoutePolicy, NodeId, RoutingVerdict, SeatId, UiTree,
    behaviors::{DismissReason, Interaction},
    input::{
        CaptureIntercept, HitFilter, HoverKey, HoverTracking, InputDeviceId, InputEvent,
        InputFilters, InputPath, InputResponse, PointerId, PointerInput, PointerPhase,
        RoutingReason, ScrollDecision, ScrollPhase, capture::TouchScroll,
    },
    layout::{logical_axis::drag_sign, scroll::WheelRoute},
    semantics::Orientation,
};

use super::PointerRouteCtx;

/// Continuation of a normalized wheel sample along the routed ancestor path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelBubbleOutcome {
    /// Hand this remainder to the named controller before continuing upstream.
    Controller {
        /// Next eligible strict ancestor.
        node: NodeId,
        /// Delta left by intervening scroll containers.
        remaining: [f32; 2],
    },
    /// No further controller needs to run.
    Settled {
        /// A parent scrolled or a boundary consumed the sample.
        consumed: bool,
    },
}

pub(super) fn wheel_delta(phase: PointerPhase) -> Option<[f32; 2]> {
    use PointerPhase::{TrackpadScroll, Wheel};
    let (delta, modifiers) = match phase {
        Wheel(delta, modifiers) | TrackpadScroll(delta, modifiers, _) => (delta, modifiers),
        _ => return None,
    };
    let [horizontal, vertical] = delta.map(|step| if step.is_finite() { step } else { 0.0 });
    Some(if modifiers.shift && vertical.abs() > horizontal.abs() {
        [vertical, 0.0]
    } else {
        [horizontal, vertical]
    })
}

pub(super) fn raw_trackpad_delta(phase: PointerPhase) -> [f32; 2] {
    match phase {
        PointerPhase::TrackpadScroll(delta, ..) => {
            delta.map(|step| if step.is_finite() { step } else { 0.0 })
        }
        _ => [0.0; 2],
    }
}

pub(super) fn control_wheel(phase: PointerPhase) -> bool {
    matches!(phase, PointerPhase::Wheel(_, modifiers) | PointerPhase::TrackpadScroll(_, modifiers, _) if modifiers.ctrl)
}

impl UiTree {
    pub(crate) fn wheel_hits_engine_only(
        &self,
        root: NodeId,
        seat: SeatId,
        point: [f32; 2],
        filter: Option<&HitFilter<'_>>,
    ) -> bool {
        let (hit, shield) = self.layer_hit::<false>(root, seat, point, filter);
        (hit.is_some() || shield.is_none())
            && self.input_route_policy_for_seat(root, seat, hit.unwrap_or(root))
                == InputRoutePolicy::EngineOnly
    }

    /// Whether a retired target still owns precise wheel samples on this surface.
    pub fn has_retired_wheel_gesture(&self, root: NodeId, pointer: PointerId) -> bool {
        self.wheel_tombstone(root, pointer).is_some()
    }

    /// Retains layer ownership of a precise wheel sample handled by an embedded controller.
    pub fn track_consumed_wheel(&mut self, root: NodeId, event: &InputEvent, target: NodeId) {
        let Some(PointerInput {
            id, phase, point, ..
        }) = event.pointer()
        else {
            return;
        };
        let PointerPhase::TrackpadScroll(_, modifiers, scroll_phase) = phase else {
            return;
        };
        if modifiers.ctrl || !matches!(scroll_phase, ScrollPhase::Started | ScrollPhase::Moved) {
            return;
        }
        if scroll_phase == ScrollPhase::Started {
            self.begin_smooth_wheel(root, id);
        }
        if let Some(boundary) = self.overlay_wheel_boundary(Some(target), None) {
            self.set_wheel_origin(root, id, None, Some(boundary));
        }
        self.refresh_smooth_wheel(root, id);
        self.remember_smooth_wheel_sample(root, id, point, raw_trackpad_delta(phase));
    }

    /// Reports whether pointer dispatch should handle an outside wheel dismissal
    /// before a controller handles the wheel itself.
    pub fn wheel_dismissal_pending(
        &self,
        root: NodeId,
        pointer: PointerId,
        point: [f32; 2],
        filter: Option<&HitFilter<'_>>,
    ) -> bool {
        if !self
            .dismissal_layers(root)
            .any(|layer| self.layer_dismisses(layer, DismissReason::Wheel))
            || self
                .capture_for(self.scroll_sample_device(), pointer)
                .is_some_and(|capture| {
                    capture.press.is_none()
                        && !matches!(capture.touch_scroll, Some(TouchScroll::Pending))
                })
        {
            return false;
        }
        let seat = self.pointer_device_seat(self.scroll_sample_device());
        let (hit, shield) = self.layer_hit::<false>(root, seat, point, filter);
        if self.wheel_hits_modal_scrim(hit, shield)
            || hit.is_none()
                && shield.is_some_and(|menu| {
                    let key = HoverKey {
                        root,
                        device: self.scroll_sample_device(),
                        id: pointer,
                    };
                    self.menu_corridor_gap_at(key, point, menu).is_some()
                })
        {
            return false;
        }
        let hit = hit.or_else(|| {
            shield.and_then(|menu| self.hit_below_menu(root, seat, menu, point, filter))
        });
        if hit.is_some_and(|target| {
            self.input_route_policy_for_seat(root, seat, target) == InputRoutePolicy::EngineOnly
        }) {
            return false;
        }
        self.outside_dismissal_layer(root, hit, shield, point, true)
            .is_some()
    }

    pub(super) fn route_trackpad_scroll<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        scroll_phase: ScrollPhase,
        path: &mut InputPath,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        let PointerInput {
            id, point, phase, ..
        } = event;
        let device = filters.pointer.device.unwrap_or_default();
        let key = HoverKey { root, device, id };
        let mut settled = scroll_phase == ScrollPhase::Started && self.begin_smooth_wheel(root, id);
        let raw_delta = raw_trackpad_delta(phase);
        if let Some(retired) = self.consume_retired_wheel(root, id, point, raw_delta, scroll_phase)
        {
            if TRACE {
                self.trace_decision(RoutingReason::SwallowingUntilEnded, Some(retired), None);
            }
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        let route = scroll_phase != ScrollPhase::Cancelled && raw_delta != [0.0; 2];
        let mut response = if route {
            self.route_pointer::<TRACE>(root, event, path, filters)
        } else {
            let (hit, shield) = self.dispatch_hit::<TRACE>(root, point, filters.hit);
            let seat = self.event_seat();
            let policy = self.pointer_route_policy_at(root, seat, hit.or(shield), point);
            if (hit.is_some() || shield.is_none()) && !policy.allows_ui() {
                self.pass_engine_pointer(root, device, event)
            } else {
                let gap = shield
                    .filter(|_| hit.is_none())
                    .and_then(|menu| self.menu_corridor_gap_at(key, point, menu));
                let boundary = gap
                    .map(|(_, layer)| layer)
                    .or_else(|| self.overlay_wheel_boundary(hit, shield));
                if TRACE {
                    let reason = if boundary.is_some() {
                        RoutingReason::OverlayBoundary
                    } else {
                        RoutingReason::NoScrollDelta
                    };
                    self.trace_decision(reason, boundary, None);
                }
                if !control_wheel(phase)
                    && (scroll_phase == ScrollPhase::Started
                        || scroll_phase == ScrollPhase::Moved && gap.is_some())
                {
                    if scroll_phase == ScrollPhase::Moved {
                        let _ = self.take_wheel_origin(root, id);
                    }
                    self.set_wheel_origin(root, id, hit, boundary);
                }
                let child = hit.filter(|&node| {
                    !control_wheel(phase)
                        && self.claims_wheel(node)
                        && self.can_interact_for_seat(root, seat, node, Interaction::Pointer)
                });
                if let Some(child) = child {
                    self.defer_controller_sample(root, child);
                }
                InputResponse::routed(child, shield.is_some() || boundary.is_some())
                    .with_route_policy(policy)
            }
        };
        if response.consumed
            && matches!(scroll_phase, ScrollPhase::Started | ScrollPhase::Moved)
            && !control_wheel(phase)
        {
            self.refresh_overlay_wheel_boundary(root, id);
        }
        let deferred =
            response.target.is_some_and(|n| self.claims_wheel(n)) && !control_wheel(phase);
        match scroll_phase {
            // Cleanup dispatch never invokes a host bridge. Terminate while the
            // physical sample is still installed, even over a controller.
            ScrollPhase::Cancelled => settled |= self.cancel_scroll_phase(root, id),
            ScrollPhase::Ended if !deferred => settled |= self.finish_smooth_wheel(root, id, true),
            ScrollPhase::Started | ScrollPhase::Moved
                if deferred
                    || (self.routing_scroll_sample()
                        && response.consumed
                        && !control_wheel(phase)) =>
            {
                self.refresh_smooth_wheel(root, id)
            }
            _ => {}
        }
        if !control_wheel(phase) {
            self.remember_smooth_wheel_sample(root, id, point, raw_delta);
        }
        if settled && !response.consumed && !deferred {
            response = response.with_verdict(RoutingVerdict::CleanupOnly);
            response.consumed = true;
        }
        if scroll_phase == ScrollPhase::Cancelled && response.consumed && !deferred {
            response.verdict = RoutingVerdict::CleanupOnly;
        }
        response
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn route_locked_smooth_wheel<const TRACE: bool>(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: &InputFilters<'_, '_>,
        from: Option<[f32; 2]>,
        track_position: bool,
        has_corridor_hit: bool,
        delta: [f32; 2],
    ) -> Option<InputResponse> {
        let route = self.smooth_wheel_route(ctx.root, ctx.seat, ctx.id, delta)?;
        if filters.hover == HoverTracking::Candidate && !track_position {
            self.remember_pointer(ctx.key, ctx.point, filters.hit.is_some());
        }
        if filters.hover != HoverTracking::Preserve && from != Some(ctx.point) {
            self.invalidate_pointer_geometry();
        }
        let (WheelRoute::Locked(target)
        | WheelRoute::Exhausted(target)
        | WheelRoute::Number(target)) = route;
        let policy = self.input_route_policy_for_seat(ctx.root, ctx.seat, target);
        if !policy.allows_ui() {
            return Some(self.pass_engine_pointer(ctx.root, ctx.device, event));
        }
        if TRACE {
            if !has_corridor_hit {
                self.dispatch_hit::<TRACE>(ctx.root, ctx.point, filters.hit);
            }
            self.trace_gesture_owner(target);
        }
        self.route(ctx.root, target, path);
        if let Some(intercepted) = self.capture_route(path, CaptureIntercept::WHEEL, ctx.source) {
            if TRACE {
                self.trace_decision(RoutingReason::Capture, Some(intercepted), Some(intercepted));
            }
            self.refresh_smooth_wheel(ctx.root, ctx.id);
            return Some(
                InputResponse::routed(Some(intercepted), true)
                    .with_verdict(RoutingVerdict::Capture),
            );
        }
        let consumed = match route {
            WheelRoute::Number(_) => {
                if matches!(
                    ctx.phase,
                    PointerPhase::TrackpadScroll(_, _, ScrollPhase::Started | ScrollPhase::Moved)
                ) {
                    self.deliver_number_wheel(ctx.root, ctx.seat, ctx.id, target);
                }
                if TRACE {
                    self.trace_decision(RoutingReason::WheelHandler, None, Some(target));
                }
                true
            }
            WheelRoute::Locked(_) => {
                self.chain_smooth_wheel::<TRACE>(ctx.root, ctx.id, target, delta, true);
                true
            }
            WheelRoute::Exhausted(_) => {
                if TRACE {
                    let axes = self.styles.flags[target].scroll_axes();
                    self.trace_scroll_candidate(
                        target,
                        target,
                        std::array::from_fn(|axis| {
                            (axes[axis] && delta[axis] != 0.0).then_some(ScrollDecision::Chained)
                        }),
                    );
                }
                self.route_wheel::<TRACE>(ctx.root, event, &path[1..], delta)
                    || self.overlay_wheel_boundary(Some(target), None).is_some()
            }
        };
        Some(InputResponse::routed(Some(target), consumed).with_route_policy(policy))
    }

    pub(super) fn resolve_smooth_wheel_origin<const TRACE: bool>(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        scroll_phase: ScrollPhase,
        mut hit: Option<NodeId>,
        mut shield: Option<NodeId>,
    ) -> ControlFlow<InputResponse, (Option<NodeId>, Option<NodeId>)> {
        let (origin, boundary) = self.take_wheel_origin(ctx.root, ctx.id);
        if let Some(retired) = self.consume_retired_wheel(
            ctx.root,
            ctx.id,
            ctx.point,
            raw_trackpad_delta(event.phase),
            scroll_phase,
        ) {
            if TRACE {
                self.trace_decision(RoutingReason::SwallowingUntilEnded, Some(retired), None);
            }
            return ControlFlow::Break(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        }
        if let Some(origin) = origin.filter(|&node| {
            !self.claims_wheel(node)
                || self.can_interact_for_seat(ctx.root, ctx.seat, node, Interaction::Pointer)
                    && shield.is_none_or(|layer| self.is_within(node, layer))
                    && self
                        .overlay_wheel_boundary(hit, shield)
                        .is_none_or(|layer| self.is_within(node, layer))
        }) {
            hit = Some(origin);
            shield = boundary;
        } else if let Some(boundary) = boundary
            && !hit.is_some_and(|hit| self.is_within(hit, boundary))
        {
            self.refresh_smooth_wheel(ctx.root, ctx.id);
            if TRACE {
                self.trace_decision(RoutingReason::OverlayBoundary, Some(boundary), None);
            }
            return ControlFlow::Break(InputResponse::routed(None, true));
        }
        ControlFlow::Continue((hit, shield))
    }

    pub(super) fn refresh_held_text_selection_after_scroll(&mut self, root: NodeId, revision: u64) {
        self.refresh_scrolled_selections(Some(root), revision);
    }

    // Motion ticks can commit scroll offsets on multiple surfaces at once.
    pub(crate) fn refresh_scrolled_selections(&mut self, surface: Option<NodeId>, revision: u64) {
        if self.scroll_revision() == revision {
            return;
        }
        // Scroll samples can come from a different device than the held press.
        for index in 0..self.input.captures.len() {
            let capture = self.input.captures[index].route;
            let pointer = (capture.device, capture.spec.id);
            let root = capture.surface;
            if surface.is_some_and(|id| id != root)
                || capture.press.is_none()
                || !self.capture_allows_drag_scroll(capture)
            {
                continue;
            }
            let Some(point) = capture.point else { continue };
            let Some(target) = self.selection_drag_target(root, pointer, capture.spec.target)
            else {
                continue;
            };
            // A held caret can cross into another scrollport before it has
            // a nonempty document selection. Resolve from the live anchor.
            let scope = self.drag_document_scope(target);
            if self.scroll_changes_since(revision).is_none_or(|mut moved| {
                moved.any(|node| {
                    node != target
                        && (self.is_within(target, node)
                            || scope.is_some_and(|scope| {
                                self.is_within(node, scope) || self.is_within(scope, node)
                            }))
                })
            }) {
                self.refresh_text_selection_point(target, pointer, point);
            }
        }
    }

    fn drag_document_scope(&self, target: NodeId) -> Option<NodeId> {
        use crate::semantics::SemanticsFlags;
        if self.text_selection_scopes.is_empty()
            || !self.is_text_selectable(target)
            || self.is_text_selection_scope(target)
            || self.is_text_input(target)
            || self.is_text_editing(target)
            || self
                .semantic_flags(target)
                .intersects(SemanticsFlags::SECRET | SemanticsFlags::HIDDEN)
        {
            return None;
        }
        // selection_drag_target already validated the focused text occupant.
        let mut scope = None;
        for parent in std::iter::successors(self.parent(target), |&id| self.parent(id)) {
            if self.is_text_input(parent)
                || self.is_text_editing(parent)
                || !self.eligibility(parent).is_painted()
            {
                return None;
            }
            if scope.is_none() && self.is_text_selection_scope(parent) {
                scope = Some(parent);
            }
        }
        scope
    }

    pub(super) fn overlay_wheel_boundary(
        &self,
        hit: Option<NodeId>,
        shield: Option<NodeId>,
    ) -> Option<NodeId> {
        let contains_wheel = |root| {
            self.layer_scope_policy(root)
                .is_some_and(|policy| policy.wheel)
        };
        hit.map(|id| self.routed_root(id))
            .filter(|&root| contains_wheel(root))
            .or_else(|| shield.filter(|&root| contains_wheel(root)))
    }

    pub(super) fn wheel_hits_modal_scrim(
        &self,
        hit: Option<NodeId>,
        shield: Option<NodeId>,
    ) -> bool {
        hit.is_none() && shield.is_some_and(|root| self.is_modal_container(root))
    }

    /// Sanitize and normalize logical wheel axes once, including Shift scrolling.
    pub fn normalize_wheel_delta(event: &InputEvent) -> Option<[f32; 2]> {
        wheel_delta(event.pointer()?.phase)
    }

    pub(super) fn wheel_claim(&self, path: &[NodeId], includes_hit: bool) -> Option<usize> {
        for (index, &node) in path.iter().enumerate() {
            if (includes_hit && index == 0 && self.claims_wheel(node))
                || self.claims_descendant_wheel(node)
            {
                return Some(index);
            }
            if self.styles.flags[node].stops_scroll_bubble() {
                break;
            }
        }
        None
    }

    // A controller is a suspension point. Before it, normal nodes may consume
    // part of either axis, but must never start a chain beyond that controller.
    pub(super) fn scroll_before_controller<const TRACE: bool>(
        &mut self,
        root: NodeId,
        path: &[NodeId],
        event: PointerInput<'_>,
        mut delta: [f32; 2],
    ) -> [f32; 2] {
        for &hit in path {
            let id = self.wheel_scroll_target(hit);
            let axes = self.styles.flags[id].scroll_axes();
            let attempted = std::array::from_fn(|axis| axes[axis] && delta[axis] != 0.);
            let mut moved = false;
            if attempted.contains(&true) {
                let (changed, rest, contained) =
                    if matches!(event.phase, PointerPhase::TrackpadScroll(..)) {
                        self.step_smooth_before_controller::<TRACE>(root, event.id, id, delta)
                    } else {
                        self.step_wheel::<TRACE>(hit, id, delta, attempted)
                    };
                moved = changed || contained;
                delta = rest;
            }
            if delta == [0.; 2]
                || (!moved && self.trigger(hit, &EventKind::Wheel, event.id.source()))
            {
                return [0.; 2];
            }
        }
        delta
    }

    /// Resume retained scrolling above a custom child using its already normalized remainder.
    pub fn bubble_wheel_after(
        &mut self,
        root: NodeId,
        device: InputDeviceId,
        event: &InputEvent,
        child: NodeId,
        residual: [f32; 2],
    ) -> WheelBubbleOutcome {
        let Some(pointer) = event.pointer() else {
            return WheelBubbleOutcome::Settled { consumed: false };
        };
        if !matches!(
            pointer.phase,
            PointerPhase::Wheel(..) | PointerPhase::TrackpadScroll(..)
        ) || control_wheel(pointer.phase)
            || !self.claims_wheel(child)
            || !self.can_interact_for_seat(
                root,
                self.seat_for_input(event, device),
                child,
                Interaction::Pointer,
            )
        {
            return WheelBubbleOutcome::Settled { consumed: false };
        }
        let seat = self.seat_for_input(event, device);
        let revision = self.scroll_revision();
        let sample = self.resume_controller_sample(root, child, device, pointer.id);
        let previous = self.set_wheel_device(device);
        let result = self.with_pointer_input_origin(root, seat, device, pointer.id, |tree| {
            let flags = tree.styles.flags[child];
            let mut residual = residual.map(|d| if d.is_finite() { d } else { 0. });
            let contained = tree.contained_scroll_axes(child, residual);
            for (d, trap) in residual.iter_mut().zip(contained) {
                if trap {
                    *d = 0.;
                }
            }
            let mut consumed = flags.blocks_scroll() || contained.contains(&true);
            let cancelled = matches!(
                pointer.phase,
                PointerPhase::TrackpadScroll(_, _, ScrollPhase::Cancelled)
            );
            if !cancelled && !flags.stops_scroll_bubble() && residual != [0.; 2] {
                let mut path = std::mem::take(&mut tree.input.ancestor_path);
                path.clear();
                path.extend(tree.routed_ancestors(root, child).skip(1));
                if let Some(index) = tree.wheel_claim(&path, false) {
                    let remaining = tree.scroll_before_controller::<false>(
                        root,
                        &path[..index],
                        pointer,
                        residual,
                    );
                    if remaining != [0.; 2] {
                        let node = path[index];
                        tree.input.ancestor_path = path;
                        tree.defer_controller_sample(root, node);
                        return WheelBubbleOutcome::Controller { node, remaining };
                    }
                    consumed = true;
                } else {
                    consumed |= tree.route_wheel::<false>(root, pointer, &path, residual);
                }
                tree.input.ancestor_path = path;
            }
            if let PointerPhase::TrackpadScroll(_, _, phase) = pointer.phase {
                match phase {
                    ScrollPhase::Ended => {
                        consumed |= tree.finish_smooth_wheel(root, pointer.id, true)
                    }
                    ScrollPhase::Cancelled => {
                        consumed |= tree.cancel_scroll_phase(root, pointer.id)
                    }
                    // The deepest controller owns the next sample even when
                    // an outer controller finished this one.
                    _ => {}
                }
            }
            WheelBubbleOutcome::Settled { consumed }
        });
        self.restore_scroll_sample(sample);
        self.set_wheel_device(previous);
        self.refresh_held_text_selection_after_scroll(root, revision);
        result
    }

    pub(super) fn route_wheel<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &[NodeId],
        mut delta: [f32; 2],
    ) -> bool {
        let PointerInput {
            id: pointer, phase, ..
        } = event;
        let blocked = path
            .iter()
            .position(|&id| self.styles.flags[id].stops_scroll_bubble());
        let claims_scroll =
            blocked.is_some_and(|index| self.styles.flags[path[index]].blocks_scroll());
        let path = &path[..blocked.map_or(path.len(), |index| index + 1)];
        if control_wheel(phase) {
            for &hit in path {
                if self.trigger(hit, &EventKind::Wheel, pointer.source()) {
                    if TRACE {
                        self.trace_decision(RoutingReason::CtrlWheel, None, Some(hit));
                    }
                    return true;
                }
            }
            if TRACE {
                self.trace_decision(
                    RoutingReason::CtrlWheel,
                    blocked.map(|index| path[index]),
                    None,
                );
            }
            return claims_scroll;
        }
        if matches!(phase, PointerPhase::TrackpadScroll(..)) {
            if TRACE && let Some(index) = blocked {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[index]), None);
            }
            return self.route_smooth_wheel::<TRACE>(root, pointer, path, delta) || claims_scroll;
        }
        let fold_axis = match (phase, delta) {
            (PointerPhase::Wheel(_, modifiers), [0.0, y]) if !modifiers.shift && y != 0.0 => {
                Some(0)
            }
            (PointerPhase::Wheel(_, modifiers), [x, 0.0]) if !modifiers.shift && x != 0.0 => {
                Some(1)
            }
            _ => None,
        };
        let mut fold_from = None;
        let mut containment = None;
        let mut consumed = false;
        for (index, &hit) in path.iter().enumerate() {
            let id = self.wheel_scroll_target(hit);
            let axes = self.styles.flags[id].scroll_axes();
            if fold_axis.is_some_and(|axis| axes[axis] && !axes[1 - axis]) {
                fold_from.get_or_insert(index);
            }
            let attempted = std::array::from_fn(|axis| axes[axis] && delta[axis] != 0.0);
            let scrolled = if attempted.contains(&true) {
                let (scrolled, residual, contained) =
                    self.step_wheel::<TRACE>(hit, id, delta, attempted);
                delta = residual;
                if contained {
                    if TRACE {
                        containment.get_or_insert(id);
                    }
                    consumed = true;
                }
                scrolled
            } else {
                false
            };
            if !scrolled && self.trigger(hit, &EventKind::Wheel, pointer.source()) {
                if TRACE {
                    self.trace_decision(RoutingReason::WheelHandler, None, Some(hit));
                }
                return true;
            }
            consumed |= scrolled;
            if consumed && delta.into_iter().all(|step| step.abs() < 0.01) {
                break;
            }
        }
        if !consumed && let (Some(axis), Some(start)) = (fold_axis, fold_from) {
            delta.swap(0, 1);
            let (folded, residual) = self.fold_wheel::<TRACE>(&path[start..], axis, delta);
            consumed = folded;
            delta = residual;
        }
        if TRACE {
            if let Some(blocker) = containment {
                self.trace_decision(RoutingReason::Contained, Some(blocker), None);
            } else if let Some(index) = blocked
                && (!consumed || delta.iter().any(|step| step.abs() >= 0.01))
            {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[index]), None);
            }
        }
        consumed || claims_scroll
    }

    fn fold_wheel<const TRACE: bool>(
        &mut self,
        path: &[NodeId],
        axis: usize,
        mut delta: [f32; 2],
    ) -> (bool, [f32; 2]) {
        let attempted = std::array::from_fn(|index| index == axis);
        let mut consumed = false;
        // The original axis and wheel handlers had first refusal. Only one-axis views
        // participate in the fallback, with the same residual and containment rules.
        for &hit in path {
            let id = self.wheel_scroll_target(hit);
            if self.styles.flags[id].scroll_axes() != attempted {
                continue;
            }
            let orientation = if axis == 0 {
                Orientation::Horizontal
            } else {
                Orientation::Vertical
            };
            let sign = drag_sign(orientation, self.layout.direction(id).is_rtl());
            let mut physical = delta;
            physical[axis] *= sign;
            if self.scroll_can_move(id, axis, physical[axis]) || self.scroll_contains(id, physical)
            {
                let (changed, residual, contained) =
                    self.step_wheel::<TRACE>(hit, id, physical, attempted);
                delta[axis] = residual[axis] * sign;
                consumed |= changed || contained;
                if delta[axis].abs() < 0.01 {
                    break;
                }
            } else if TRACE {
                self.trace_scroll_candidate(
                    hit,
                    id,
                    attempted.map(|axis| axis.then_some(ScrollDecision::Chained)),
                );
            }
        }
        (consumed, delta)
    }

    fn step_wheel<const TRACE: bool>(
        &mut self,
        hit: NodeId,
        id: NodeId,
        delta: [f32; 2],
        attempted: [bool; 2],
    ) -> (bool, [f32; 2], bool) {
        let before = if TRACE {
            self.scroll_offset(id)
        } else {
            [0.0; 2]
        };
        let (scrolled, residual, contained) = self.step_scroll(id, delta);
        let blocked = contained.contains(&true);
        if TRACE {
            let after = self.scroll_offset(id);
            let decisions = std::array::from_fn(|axis| {
                attempted[axis].then_some(if before[axis] != after[axis] {
                    ScrollDecision::Scrolled
                } else if contained[axis] {
                    ScrollDecision::Contained
                } else {
                    ScrollDecision::Chained
                })
            });
            self.trace_scroll_candidate(hit, id, decisions);
            if blocked {
                self.trace_decision(RoutingReason::Contained, Some(id), Some(id));
            } else if scrolled {
                self.trace_decision(RoutingReason::Scrolled, None, Some(id));
            }
        }
        (scrolled, residual, blocked)
    }
}
