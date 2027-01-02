use std::ops::ControlFlow;

use crate::{
    EventKind, InputRoutePolicy, NodeId, RoutingVerdict, UiTree,
    behaviors::Interaction,
    input::{
        Capture, CaptureIntercept, CaptureMode, ChangeReason, CueTrigger, HoverKey, HoverTracking,
        InputFilters, InputPath, InputResponse, PointerButton, PointerCapture, PointerId,
        PointerInput, PointerLockCursor, PointerPhase, PointerPosition, PointerSequenceKey, Press,
        ReleasedPointerCapture, RoutingReason, ScrollPhase,
        arena::{GestureDelivery, GestureEvents, GestureId, GestureSpec, SequencePhase},
        capture::TouchScroll,
        pen::PEN_TAP_SLOP,
        take_by,
    },
};

use super::{
    PointerPress, PointerPressKind, PointerRouteCtx,
    overlay::{OverlayDismissalInput, ResolvedOverlayTarget},
    wheel::{control_wheel, wheel_delta},
    within_pointer_slop,
};

#[derive(Clone, Copy)]
pub(super) struct RoutePrelude {
    pub(super) previous: Option<PointerPosition>,
    pub(super) from: Option<[f32; 2]>,
    pub(super) track_position: bool,
    pub(super) stored: Option<Capture>,
    pub(super) capture: Option<PointerCapture>,
}

#[derive(Clone, Copy)]
struct TargetRouteState {
    target: NodeId,
    hit: Option<NodeId>,
    stored: Option<Capture>,
    capture: Option<PointerCapture>,
    safe_hover: Option<NodeId>,
    shield: bool,
    policy: InputRoutePolicy,
    menu_opener_toggle: Option<NodeId>,
    press_key: Option<PointerSequenceKey>,
    press: Option<Press>,
    wheel_boundary: Option<NodeId>,
    wheel_requested_dismissal: bool,
}

impl UiTree {
    fn advance_capture_gesture(
        &mut self,
        event: PointerInput<'_>,
        capture: Capture,
        hit: Option<NodeId>,
    ) -> GestureEvents {
        let PointerPhase::Move(delta) = event.phase else {
            return GestureEvents::new();
        };
        let Some(id) = self.input.arena.active_id(capture.sequence_key()) else {
            return GestureEvents::new();
        };
        if capture.spec.pointer_lock {
            self.advance_gesture_relative(id, delta, self.input_time_ns())
        } else {
            self.withdraw_holds_outside_hit(id, hit);
            self.observe_pen_excursion(event, id);
            self.advance_gesture(id, event.point, self.input_time_ns())
        }
    }

    fn observe_pen_excursion(&mut self, event: PointerInput<'_>, gesture: GestureId) {
        if let Some(pen) = event.pen {
            self.input.arena.note_excursion(gesture, &pen.coalesced);
        }
    }

    pub(in crate::input) fn pointer<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        let PointerInput {
            id, point, phase, ..
        } = event;
        let device = filters.pointer.device.unwrap_or_default();
        if let PointerPhase::TrackpadScroll(_, _, scroll_phase) = phase {
            return self.route_trackpad_scroll::<TRACE>(root, event, scroll_phase, path, filters);
        }
        if matches!(phase, PointerPhase::Wheel(..)) && self.wheel_tombstone(root, id).is_none() {
            self.finish_smooth_wheel(root, id, false);
        }
        let capture = matches!(phase, PointerPhase::Up(_))
            .then(|| self.capture_for(device, id))
            .flatten();
        let gesture = match phase {
            PointerPhase::Up(button) => self.pointer_gesture_for_device(root, device, id, button),
            _ => None,
        };
        let response = self.route_pointer::<TRACE>(root, event, path, filters);
        if let Some(gesture) = gesture {
            let controller_tap = capture.is_some_and(|capture| {
                matches!(capture.mode, CaptureMode::GestureEdit(id, _) if id == gesture)
                    && response.target == Some(capture.spec.target)
            });
            self.observe_pen_excursion(event, gesture);
            let _ = self.release_gesture(gesture, point, self.input_time_ns(), controller_tap);
        }
        response
    }

    pub(super) fn route_pointer<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        let wheel = matches!(
            event.phase,
            PointerPhase::Wheel(..) | PointerPhase::TrackpadScroll(..)
        );
        let revision = self.scroll_revision();
        let response = self.route_pointer_inner::<TRACE>(root, event, path, filters);
        if wheel {
            self.refresh_held_text_selection_after_scroll(root, revision);
        }
        response
    }

    fn route_pointer_inner<const TRACE: bool>(
        &mut self,
        root: NodeId,
        event: PointerInput<'_>,
        path: &mut InputPath,
        mut filters: InputFilters<'_, '_>,
    ) -> InputResponse {
        use PointerPhase::*;
        let PointerInput {
            id, point, phase, ..
        } = event;
        let device = filters.pointer.device.unwrap_or_default();
        let seat = self.event_seat();
        let key = HoverKey { root, device, id };
        let wheel_event = matches!(phase, Wheel(..) | TrackpadScroll(..));
        let keyed_scroll = wheel_event && self.routing_scroll_sample();
        let ctx = PointerRouteCtx {
            root,
            device,
            seat,
            id,
            point,
            phase,
            key,
            keyed_scroll,
            passthrough: match phase {
                Wheel(..) | TrackpadScroll(..) | Pinch(..) | Rotate(..) | DoubleTap => true,
                Down(button) | Up(button) => button != PointerButton::Primary,
                Move(_) => false,
            },
            wheel_event,
            hover_wheel: wheel_event && !control_wheel(phase),
            smooth: matches!(phase, TrackpadScroll(..)) && !control_wheel(phase),
            wheel: wheel_delta(phase),
            touch: matches!(id, PointerId::Touch(_)),
            source: id.source(),
        };
        if !ctx.keyed_scroll && self.pointer_owned_elsewhere_for(root, device, id) {
            return InputResponse::default();
        }
        let press_key = match phase {
            Down(button) => {
                let held = self.dispatched_press_key(root, device, id, button);
                if filters.press.is_some() && held.is_some() {
                    return InputResponse::routed(None, true)
                        .with_verdict(RoutingVerdict::CleanupOnly);
                }
                let Some(key) = filters
                    .press
                    .or(held)
                    .or_else(|| self.synthetic_press_key(device, id, button))
                else {
                    return InputResponse::routed(None, true)
                        .with_verdict(RoutingVerdict::CleanupOnly);
                };
                Some(key)
            }
            _ => None,
        };
        let previous = self
            .input
            .pointer_positions
            .iter()
            .find(|p| p.key() == key)
            .copied();
        let from = previous.map(|p| p.point);
        let track_position = !ctx.keyed_scroll
            && match filters.hover {
                HoverTracking::Surface => true,
                HoverTracking::Candidate => {
                    self.capture_for(device, id).is_some()
                        || self.pointer_transfer_for(device, id).is_some()
                }
                HoverTracking::Preserve => false,
            };
        if track_position {
            self.remember_pointer(key, point, filters.hit.is_some());
        }
        if !ctx.keyed_scroll
            && let Some((gesture, transfer)) = self.pointer_transfer_for(device, id)
            && !transfer.session.is_live()
        {
            self.cancel_transfer(gesture);
        }
        if matches!(phase, Down(button) if button != PointerButton::Primary) {
            self.break_pointer_clicks(root, device, id, None);
        }
        if matches!(phase, Move(_)) {
            let slop = self.tap_slop(id);
            self.input.outside_presses.retain(|press| {
                press.device != device
                    || press.pointer != id
                    || press.surface != root
                    || !matches!(press.kind, PointerPressKind::Middle { start, released, .. }
                        if released || !within_pointer_slop(start, point, slop))
            });
        } else if matches!(phase, Down(PointerButton::Middle)) {
            self.take_middle_press(root, device, id);
        }
        let outside_press = match phase {
            Down(button) | Up(button) => take_by(&mut self.input.outside_presses, |press| {
                press.pointer == id
                    && press.device == device
                    && press.surface == root
                    && press.button == button
                    && matches!(press.kind, PointerPressKind::Dismiss(_))
            }),
            _ => None,
        };
        let suppressed = self.track_button_for(
            root,
            device,
            id,
            phase,
            press_key.map(|press| press.sequence),
        );
        if suppressed && outside_press.is_none() {
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        if matches!(phase, Down(PointerButton::Secondary))
            && self.cancel_secondary_gesture(root, device, id)
        {
            return InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly);
        }
        let stored = (!ctx.keyed_scroll)
            .then(|| self.capture_for(device, id))
            .flatten();
        let capture = stored
            .filter(|c| {
                !ctx.hover_wheel
                    && (!ctx.passthrough
                        || c.press.is_none()
                            && !matches!(c.touch_scroll, Some(TouchScroll::Pending)))
            })
            .map(|c| c.spec);
        let drag = (!ctx.keyed_scroll)
            .then(|| self.pointer_transfer_for(device, id))
            .flatten();
        let held = drag
            .map(|(_, transfer)| transfer.session.pointer_sequence().button)
            .or(stored.map(|c| c.spec.button));
        let releases = matches!(phase, Up(button) if held.is_none_or(|held| held == button));

        let prelude = RoutePrelude {
            previous,
            from,
            track_position,
            stored,
            capture,
        };

        // Stage 1: active capture eligibility, drag transfers, and touch-scroll captures.
        if let Some(response) = self.route_active_capture_or_drag::<TRACE>(
            ctx,
            event,
            &filters,
            stored,
            drag.is_some(),
            releases,
        ) {
            return response;
        }

        // Stage 2: corridor gap, locked smooth wheel / pinch sessions, and surface hit-test.
        let (hit, shield) =
            match self.resolve_locked_or_hit_target::<TRACE>(ctx, event, path, &filters, prelude) {
                ControlFlow::Continue(pair) => pair,
                ControlFlow::Break(response) => return response,
            };

        // Stage 3: route-policy gate, safe hover corridor, overlay dismissal, and shield barrier.
        let resolved = match self.resolve_overlay_dismissal::<TRACE>(
            ctx,
            event,
            path,
            &filters,
            prelude,
            OverlayDismissalInput {
                outside_press,
                suppressed,
                hit,
                shield,
            },
        ) {
            ControlFlow::Continue(resolved) => resolved,
            ControlFlow::Break(response) => return response,
        };
        let ResolvedOverlayTarget {
            hit,
            shield,
            capture,
            safe_hover,
            menu_opener_toggle,
            through_press,
            wheel_boundary,
            wheel_requested_dismissal,
        } = resolved;

        let target = capture.map(|c| c.target).or(hit);
        if TRACE && let Some(capture) = capture {
            self.trace_gesture_owner(capture.target);
        }
        let policy = self.pointer_route_policy_at(root, seat, target, point);
        if !policy.allows_ui() {
            if track_position {
                self.hover_at_for(key, point, None);
            }
            return self.pass_engine_pointer(root, device, event);
        }
        if matches!(phase, Down(PointerButton::Primary)) {
            self.clear_document_selection(seat);
        }
        if matches!(phase, Down(PointerButton::Primary))
            && (hit.is_none() || shield && capture.is_some())
        {
            self.break_pointer_clicks(root, device, id, Some(PointerButton::Primary));
        }
        let mut response = InputResponse::routed(target, shield);
        if ctx.passthrough {
            response.consumed = shield || capture.is_some();
        }
        if wheel_boundary.is_some() {
            response.consumed = true;
            if TRACE {
                self.trace_decision(RoutingReason::OverlayBoundary, wheel_boundary, None);
            }
        }
        response = response.with_route_policy(policy);
        let released = releases
            .then(|| self.set_capture_for(device, id, None))
            .flatten();
        response.released_capture = released.map(|capture| ReleasedPointerCapture {
            spec: capture.spec,
            token: capture.token,
            gesture: self.input.arena.active_id(capture.sequence_key()),
        });
        let press = released.and_then(|capture| capture.press).or(through_press);
        let accepted_candidate = filters.hover == HoverTracking::Candidate && response.consumed;
        if accepted_candidate && !track_position {
            self.remember_pointer(key, point, filters.hit.is_some());
        }
        if (track_position || accepted_candidate)
            && (!ctx.touch || matches!(phase, Move(_)) || releases)
        {
            let hover = if releases {
                hit.filter(|_| !ctx.touch)
            } else {
                target
            };
            self.hover_at_for(key, point, hover);
        }
        let Some(target) = target else {
            if !shield && matches!(phase, Down(PointerButton::Primary)) {
                self.blur_pointer_focus(root, None);
            }
            return response;
        };
        self.route(root, target, path);
        let disabled = self.disabled_in(path);
        if !ctx.wheel_event
            && let Some(stop) = path
                .iter()
                .position(|&id| self.styles.flags[id].stops_passive_pointer())
        {
            if TRACE {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[stop]), None);
            }
            path.truncate(stop + 1);
            response.consumed = true;
        }
        let state = TargetRouteState {
            target,
            hit,
            stored,
            capture,
            safe_hover,
            shield,
            policy,
            menu_opener_toggle,
            press_key,
            press,
            wheel_boundary,
            wheel_requested_dismissal,
        };

        // Stage 4: disabled target cue / scroll-passthrough handling.
        if let Some(disabled) = disabled {
            return self
                .route_disabled_target::<TRACE>(ctx, event, path, state, disabled, response);
        }

        // Stage 5: interaction gate, capture rules, wheel controllers, and active gesture progression.
        if let Some(intercepted) = self.route_wheel_and_gesture_interceptors::<TRACE>(
            ctx, event, path, &filters, state, response,
        ) {
            return intercepted;
        }

        // Stage 6: bubble filters, viewport hit, middle/primary press setup, dispatch, and click activation.
        self.dispatch_target_event_and_click::<TRACE>(
            ctx,
            event,
            path,
            &mut filters,
            state,
            response,
        )
    }

    fn route_active_capture_or_drag<const TRACE: bool>(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        filters: &InputFilters<'_, '_>,
        stored: Option<Capture>,
        has_drag: bool,
        releases: bool,
    ) -> Option<InputResponse> {
        if !ctx.hover_wheel
            && let Some(capture) = stored.filter(|&capture| !self.capture_available(capture))
        {
            if TRACE {
                self.trace_gesture_owner(capture.spec.target);
                self.trace_decision(RoutingReason::Ineligible, Some(capture.spec.target), None);
            }
            self.cancel_pointer_for(ctx.device, ctx.id, ChangeReason::CaptureLost);
            if let PointerPhase::Up(button) = ctx.phase
                && releases
            {
                take_by(&mut self.input.buttons, |p| {
                    p.device == ctx.device && p.key == (ctx.id, button)
                });
            }
            return Some(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        }
        if has_drag && let Some(response) = self.route_drag(ctx.root, event, filters) {
            return Some(response);
        }
        if let Some(capture) = stored.filter(|capture| capture.touch_scroll.is_some()) {
            if TRACE {
                self.trace_gesture_owner(capture.spec.target);
            }
            if releases {
                self.set_capture_for(ctx.device, ctx.id, None);
                return Some(
                    InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
                );
            }
            if matches!(ctx.phase, PointerPhase::Move(_)) {
                let events = self.advance_capture_gesture(event, capture, None);
                return Some(
                    self.route_touch_scroll(ctx.root, event, capture, &events)
                        .unwrap_or_else(|| InputResponse::routed(None, true)),
                );
            }
        }
        None
    }

    fn resolve_locked_or_hit_target<const TRACE: bool>(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: &InputFilters<'_, '_>,
        prelude: RoutePrelude,
    ) -> ControlFlow<InputResponse, (Option<NodeId>, Option<NodeId>)> {
        let corridor_hit = ctx
            .wheel
            .filter(|_| {
                prelude.capture.is_none() && prelude.previous.is_some_and(|p| p.corridor.is_some())
            })
            .map(|_| self.dispatch_hit::<TRACE>(ctx.root, ctx.point, filters.hit));
        if let Some((None, Some(menu))) = corridor_hit
            && let Some((anchor, layer)) = self.menu_corridor_gap_at(ctx.key, ctx.point, menu)
        {
            if ctx.smooth {
                let _ = self.take_wheel_origin(ctx.root, ctx.id);
                self.set_wheel_origin(ctx.root, ctx.id, None, Some(layer));
            }
            if filters.hover != HoverTracking::Preserve {
                if !prelude.track_position {
                    self.remember_pointer(ctx.key, ctx.point, filters.hit.is_some());
                }
                self.hover_at_for(ctx.key, ctx.point, Some(anchor));
            }
            if TRACE {
                self.trace_decision(RoutingReason::OverlayBoundary, Some(layer), None);
            }
            return ControlFlow::Break(InputResponse::routed(None, true));
        }
        if ctx.smooth
            && let Some(delta) = ctx.wheel
            && let Some(response) = self.route_locked_smooth_wheel::<TRACE>(
                ctx,
                event,
                path,
                filters,
                prelude.from,
                prelude.track_position,
                corridor_hit.is_some(),
                delta,
            )
        {
            return ControlFlow::Break(response);
        }
        if let PointerPhase::Pinch(_, pinch_phase) = ctx.phase
            && let Some(response) = self.route_locked_pinch::<TRACE>(
                ctx.root,
                ctx.seat,
                ctx.device,
                ctx.id,
                pinch_phase,
                event,
                path,
                filters.hit,
            )
        {
            return ControlFlow::Break(response);
        }
        let (mut hit, mut shield) = corridor_hit
            .unwrap_or_else(|| self.dispatch_hit::<TRACE>(ctx.root, ctx.point, filters.hit));
        if matches!(ctx.phase, PointerPhase::Move(_))
            && let Some(stored) = prelude.stored
        {
            let inside = stored.press.is_none_or(|press| {
                let click = self.owns_activation(press.owner)
                    || self.has_node_event(press.owner, &EventKind::Click)
                    || self.has_node_event(press.owner, &EventKind::DoubleClick);
                if !click || self.selection_edit(press.owner).is_some() {
                    return true;
                }
                hit.is_some_and(|hit| {
                    if !self.can_interact_for_seat(ctx.root, ctx.seat, hit, Interaction::Pointer) {
                        return false;
                    }
                    self.route(ctx.root, hit, path);
                    self.stop_pointer_bubble(path);
                    let same = self.activation_owner(path) == Some(press.owner);
                    path.clear();
                    same
                })
            });
            if let Some(capture) = self
                .input
                .captures
                .iter_mut()
                .map(|entry| &mut entry.route)
                .find(|c| c.device == ctx.device && c.spec.id == ctx.id)
            {
                capture.point =
                    (inside && ctx.point.into_iter().all(f32::is_finite)).then_some(ctx.point);
            }
            self.refresh_press_path(stored);
        }
        if let PointerPhase::TrackpadScroll(_, _, scroll_phase) = ctx.phase
            && ctx.smooth
        {
            match self.resolve_smooth_wheel_origin::<TRACE>(ctx, event, scroll_phase, hit, shield) {
                ControlFlow::Continue(pair) => (hit, shield) = pair,
                ControlFlow::Break(response) => return ControlFlow::Break(response),
            }
        }
        ControlFlow::Continue((hit, shield))
    }

    fn route_disabled_target<const TRACE: bool>(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        path: &[NodeId],
        state: TargetRouteState,
        disabled: NodeId,
        mut response: InputResponse,
    ) -> InputResponse {
        let scroll_passthrough = self.eligibility(state.target).is_scroll_passthrough();
        let wheel_passthrough = ctx.wheel.filter(|_| scroll_passthrough);
        if TRACE && wheel_passthrough.is_none() {
            self.trace_decision(RoutingReason::Ineligible, Some(disabled), None);
        }
        if let Some(delta) = wheel_passthrough {
            let enabled = path
                .iter()
                .rposition(|id| self.locally_disabled(*id))
                .map_or(0, |i| i + 1);
            if let Some(intercepted) =
                self.capture_route(&path[enabled..], CaptureIntercept::WHEEL, ctx.source)
            {
                if TRACE {
                    self.trace_decision(
                        RoutingReason::Capture,
                        Some(intercepted),
                        Some(intercepted),
                    );
                }
                return InputResponse::routed(Some(intercepted), true)
                    .with_verdict(RoutingVerdict::Capture);
            }
            response.consumed |=
                self.route_wheel::<TRACE>(ctx.root, event, &path[enabled..], delta);
        } else if matches!(ctx.phase, PointerPhase::Down(PointerButton::Primary)) {
            self.break_pointer_clicks(ctx.root, ctx.device, ctx.id, Some(PointerButton::Primary));
            let _ = self.emit_cue(
                disabled,
                CueTrigger::Disabled,
                ctx.source,
                ctx.seat,
                ctx.point,
            );
            if ctx.touch
                && scroll_passthrough
                && state.capture.is_none()
                && let Some(press_key) = state.press_key
                && let Some(scroll) = path.iter().copied().find(|&node| {
                    self.styles.flags[node].scrolls()
                        && self.can_interact_for_seat(
                            ctx.root,
                            ctx.seat,
                            node,
                            Interaction::Pointer,
                        )
                })
            {
                self.stop_inertial_scroll_at(scroll);
                self.hover_at_for(ctx.key, ctx.point, None);
                let capture = Capture {
                    spec: PointerCapture {
                        id: ctx.id,
                        button: PointerButton::Primary,
                        target: scroll,
                        pointer_lock: false,
                        cancel_on_escape: false,
                    },
                    device: ctx.device,
                    sequence: press_key.sequence,
                    seat: self.seat_stamp(ctx.seat),
                    surface: ctx.root,
                    press: None,
                    visual_press: None,
                    touch_scroll: Some(TouchScroll::Pending),
                    mode: CaptureMode::Pointer,
                    lock_cursor: PointerLockCursor::Hidden,
                    point: Some(ctx.point),
                    token: None,
                    edge_scroll: None,
                };
                self.install_pointer_gestures(capture, ctx.point, None);
            }
        }
        response
    }

    fn route_wheel_and_gesture_interceptors<const TRACE: bool>(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        path: &[NodeId],
        filters: &InputFilters<'_, '_>,
        state: TargetRouteState,
        mut response: InputResponse,
    ) -> Option<InputResponse> {
        use PointerPhase::{Down, Move, TrackpadScroll, Wheel};
        if !self.can_interact_for_seat(ctx.root, ctx.seat, state.target, Interaction::Pointer) {
            if TRACE {
                self.trace_decision(RoutingReason::Ineligible, Some(state.target), None);
            }
            return Some(
                InputResponse::routed(state.safe_hover, state.shield)
                    .with_route_policy(state.policy),
            );
        }
        if ctx.hover_wheel
            || !state.stored.is_some_and(|capture| {
                capture.press.is_none()
                    && !matches!(capture.touch_scroll, Some(TouchScroll::Pending))
            })
        {
            let intercept = if ctx.wheel_event {
                CaptureIntercept::WHEEL
            } else {
                CaptureIntercept::POINTER
            };
            if let Some(intercepted) = self.capture_route(path, intercept, ctx.source) {
                if TRACE {
                    self.trace_decision(
                        RoutingReason::Capture,
                        Some(intercepted),
                        Some(intercepted),
                    );
                }
                if let Down(button) = ctx.phase {
                    self.break_pointer_clicks(ctx.root, ctx.device, ctx.id, Some(button));
                    self.suppress_for(ctx.device, ctx.id, button);
                }
                return Some(
                    InputResponse::routed(Some(intercepted), true)
                        .with_verdict(RoutingVerdict::Capture),
                );
            }
        }
        if ctx.wheel_event
            && !control_wheel(ctx.phase)
            && let Some(index) = self.wheel_claim(path, true)
        {
            let child = path[index];
            let delta = ctx.wheel.unwrap_or_default();
            if ctx.smooth {
                self.set_wheel_origin(ctx.root, ctx.id, Some(path[0]), state.wheel_boundary);
            }
            let remaining =
                self.scroll_before_controller::<TRACE>(ctx.root, &path[..index], event, delta);
            response.consumed |= remaining != delta;
            if index > 0 && remaining == [0.; 2] {
                response.target = Some(path[0]);
                return Some(response);
            }
            response.controller_delta = Some(remaining);
            self.defer_controller_sample(ctx.root, child);
            response.target = Some(child);
            return Some(response.with_verdict(RoutingVerdict::ControlDefault));
        }
        if state.capture.is_none()
            && !state.wheel_requested_dismissal
            && matches!(
                ctx.phase,
                Wheel(..) | TrackpadScroll(_, _, ScrollPhase::Started | ScrollPhase::Moved)
            )
            && let Some(number) =
                self.claim_number_wheel(ctx.root, ctx.seat, ctx.id, ctx.smooth, path)
        {
            if TRACE {
                self.trace_decision(RoutingReason::WheelHandler, None, Some(number));
            }
            return Some(InputResponse::routed(Some(number), true));
        }
        if let Some(capture) = state.stored {
            let events = self.advance_capture_gesture(event, capture, state.hit);
            if let Some(response) = self.route_touch_scroll(ctx.root, event, capture, &events) {
                return Some(response);
            }
            if matches!(ctx.phase, Move(_))
                && let Some(response) = self.route_drag(ctx.root, event, filters)
            {
                return Some(response);
            }
            if events.iter().any(|event| {
                matches!(event.delivery, GestureDelivery::Begin { .. })
                    && event.spec != GestureSpec::Tap
            }) {
                return Some(
                    InputResponse::routed(Some(capture.spec.target), true)
                        .with_verdict(RoutingVerdict::Capture),
                );
            }
        }
        None
    }

    fn dispatch_target_event_and_click<const TRACE: bool>(
        &mut self,
        ctx: PointerRouteCtx,
        event: PointerInput<'_>,
        path: &mut InputPath,
        filters: &mut InputFilters<'_, '_>,
        state: TargetRouteState,
        mut response: InputResponse,
    ) -> InputResponse {
        use PointerPhase::{Down, Move, Pinch, TrackpadScroll, Up, Wheel};
        let target = state.target;
        let viewport = self.interactive_viewport(target);
        if !ctx.wheel_event {
            if TRACE
                && let Some(&blocked) = path
                    .iter()
                    .find(|&&id| self.styles.flags[id].stop_propagation())
            {
                self.trace_decision(RoutingReason::PointerFilter, Some(blocked), None);
            }
            self.stop_pointer_bubble(path);
        }
        let viewport_owner = viewport.then_some(target).or_else(|| {
            let index = path.iter().position(|&id| self.interactive_viewport(id))?;
            self.activation_owner(&path[..index])
                .is_none()
                .then_some(path[index])
        });
        if let Some(viewport) = viewport_owner
            && let Some([x, y]) = self.layout_point(viewport, ctx.point)
            && let Some(bounds) = self.bounds(viewport)
            && let Some(rect) = self.viewport_fit_rect(viewport, bounds)
        {
            response.viewport_hit = (bounds.contains(x, y) && rect.contains(x, y))
                .then_some((viewport, [x - rect.x, y - rect.y]));
        }
        if ctx.id == PointerId::Mouse
            && matches!(ctx.phase, Down(PointerButton::Middle))
            && state.stored.is_none()
            && viewport_owner.is_none()
            && self.prepare_primary_paste(ctx.root, target, ctx.point)
        {
            self.suppress_for(ctx.device, ctx.id, PointerButton::Middle);
            response.primary_paste = Some(target);
            response.consumed = true;
            return response;
        }
        if matches!(ctx.phase, Down(PointerButton::Middle))
            && let Some(target) = self.occupant_id(target)
        {
            self.input.outside_presses.push(PointerPress {
                device: ctx.device,
                pointer: ctx.id,
                button: PointerButton::Middle,
                surface: ctx.root,
                kind: PointerPressKind::Middle {
                    target,
                    start: ctx.point,
                    released: false,
                },
            });
        } else if matches!(ctx.phase, Up(PointerButton::Middle))
            && let Some(mut press) = self.take_middle_press(ctx.root, ctx.device, ctx.id)
            && let PointerPressKind::Middle {
                target,
                start,
                released,
            } = &mut press.kind
            && self.middle_target_live(ctx.root, ctx.device, *target)
            && within_pointer_slop(*start, ctx.point, self.tap_slop(ctx.id))
        {
            *released = true;
            self.input.outside_presses.push(press);
        }
        if let Some(press_key) = state
            .press_key
            .filter(|key| key.button == PointerButton::Primary)
        {
            let old_focus = self.focused_for_seat(ctx.seat);
            let text_focus = if state.menu_opener_toggle.is_some() {
                None
            } else {
                self.apply_pointer_focus(ctx.root, path, viewport_owner)
            };
            if state.capture.is_none()
                && (viewport_owner.is_none() || self.drag_source(target).is_some())
            {
                if ctx.touch {
                    for &id in path.iter() {
                        self.stop_inertial_scroll_at(id);
                    }
                }
                let spec = PointerCapture {
                    id: ctx.id,
                    button: PointerButton::Primary,
                    target,
                    pointer_lock: false,
                    cancel_on_escape: false,
                };
                let owner = self.activation_owner(path).unwrap_or(target);
                let press = self.new_press(
                    ctx.root,
                    ctx.device,
                    ctx.id,
                    PointerButton::Primary,
                    owner,
                    ctx.point,
                );
                let next_capture = Capture {
                    spec,
                    device: ctx.device,
                    sequence: press_key.sequence,
                    seat: self.seat_stamp(ctx.seat),
                    surface: ctx.root,
                    press: Some(press),
                    visual_press: None,
                    touch_scroll: None,
                    mode: CaptureMode::Pointer,
                    lock_cursor: PointerLockCursor::Hidden,
                    point: Some(ctx.point),
                    token: None,
                    edge_scroll: None,
                };
                if !self.install_pointer_gestures(
                    next_capture,
                    ctx.point,
                    filters.pointer.collect_gestures.take(),
                ) {
                    self.suppress_for(ctx.device, ctx.id, PointerButton::Primary);
                    return InputResponse::routed(Some(target), true);
                }
                if let Some(focus) = text_focus
                    && self
                        .capture_for(ctx.device, ctx.id)
                        .is_some_and(|capture| capture.press.is_some())
                {
                    self.start_text_selection(
                        ctx.root,
                        (ctx.device, ctx.id),
                        focus,
                        ctx.point,
                        (
                            press.count,
                            press.modifiers.shift,
                            old_focus != self.focused_for_seat(ctx.seat),
                        ),
                    );
                }
            }
        }
        if matches!(ctx.phase, Move(_)) && state.stored.is_some_and(|c| c.press.is_some()) {
            self.extend_text_selection(
                ctx.root,
                (ctx.device, ctx.id),
                self.focused_for_seat(ctx.seat)
                    .filter(|&id| path.contains(&id))
                    .unwrap_or(target),
                ctx.point,
                state.hit,
            );
        }
        response.consumed |= match ctx.phase {
            Wheel(..) | TrackpadScroll(..) => {
                self.route_wheel::<TRACE>(ctx.root, event, path, ctx.wheel.unwrap_or_default())
            }
            Pinch(_, ScrollPhase::Started) => {
                self.record_pinch_session(ctx.root, ctx.device, ctx.id, ctx.seat, target);
                self.bubble::<TRACE>(path, &ctx.phase.event(), ctx.source, event.pen)
            }
            Down(PointerButton::Secondary) => {
                let menu = path.iter().copied().find(|&node| {
                    self.trigger_routed_context_menu(
                        node,
                        target,
                        ctx.source,
                        Some(ctx.point),
                        event.pen,
                    )
                });
                if TRACE && let Some(menu) = menu {
                    self.trace_handler(menu);
                }
                menu.is_some()
                    || self.bubble::<TRACE>(path, &ctx.phase.event(), ctx.source, event.pen)
            }
            _ => self.bubble::<TRACE>(path, &ctx.phase.event(), ctx.source, event.pen),
        };
        if !response.consumed {
            response.verdict = RoutingVerdict::ControlDefault;
        }
        if let Some((press, hit)) = state.press.zip(state.hit)
            && (!matches!(ctx.id, PointerId::Pen(_))
                || within_pointer_slop(press.point, ctx.point, PEN_TAP_SLOP))
            && self.can_interact_for_seat(ctx.root, ctx.seat, hit, Interaction::Pointer)
            && self.input_route_policy_for_seat(ctx.root, ctx.seat, hit)
                != InputRoutePolicy::EngineOnly
        {
            path.clear();
            self.route(ctx.root, hit, path);
            self.stop_pointer_bubble(path);
            if self.activation_owner(path).unwrap_or(hit) == press.owner {
                if let Some(gesture) = state
                    .stored
                    .and_then(|capture| self.input.arena.active_id(capture.sequence_key()))
                {
                    self.observe_pen_excursion(event, gesture);
                    let _ = self.release_gesture(gesture, ctx.point, self.input_time_ns(), true);
                    if self.input.arena.sequence(gesture).is_some_and(|sequence| {
                        sequence.phase == SequencePhase::Cancelled
                            || sequence.click_suppressed
                            || sequence.winner.is_none()
                    }) {
                        return response;
                    }
                }
                let activated = self.activate(
                    ctx.root,
                    path,
                    ctx.source,
                    self.event_seat(),
                    ctx.point,
                    event.pen,
                );
                if TRACE && activated {
                    self.trace_handler(press.owner);
                }
                if self.finish_click(
                    ctx.root,
                    ctx.device,
                    ctx.id,
                    PointerButton::Primary,
                    press,
                    ctx.point,
                ) {
                    response.consumed |=
                        self.bubble::<TRACE>(path, &EventKind::DoubleClick, ctx.source, event.pen);
                }
            }
        }
        response
    }
}
