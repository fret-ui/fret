use crate::{
    EventKind, NodeId, OccupantId, RoutingVerdict, SeatId, SeatStamp, UiTree,
    input::{
        CaptureIntercept, HitFilter, InputDeviceId, InputPath, InputResponse, PointerId,
        PointerInput, ReconcileScope, RoutingReason, ScrollPhase,
    },
};

#[derive(Debug, Clone, Copy)]
pub(in crate::input) struct PinchSession {
    pub(super) surface: NodeId,
    pub(super) device: InputDeviceId,
    pub(super) pointer: PointerId,
    pub(super) seat: SeatStamp,
    /// `Some(occupant)` while actively locked; `None` is a retired/blocked tombstone that
    /// swallows remaining `Moved`/`Ended`/`Cancelled` samples until termination or a new `Started`.
    pub(super) target: Option<OccupantId>,
}

impl UiTree {
    /// Returns the retained node currently locked to an active pinch gesture on `(surface, device, pointer)`.
    pub fn active_pinch_target(
        &self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<NodeId> {
        let session = self.input.pinch_sessions.iter().find(|session| {
            session.surface == surface && session.device == device && session.pointer == pointer
        })?;
        let target = session.target?;
        self.pinch_target_live(session, target)
            .then_some(target.node)
    }

    fn pinch_target_live(&self, session: &PinchSession, target: OccupantId) -> bool {
        target.is_live_in(self)
            && self.pointer_target_eligible(
                session.surface,
                session.device,
                session.seat,
                target.node,
                true,
                false,
            )
    }

    /// Tombstones every active pinch session matching `predicate`, returning whether any
    /// live session was retired.
    pub(super) fn tombstone_pinch_sessions_where(
        &mut self,
        mut predicate: impl FnMut(&Self, &PinchSession) -> bool,
    ) -> bool {
        let mut cancelled = false;
        let mut sessions = std::mem::take(&mut self.input.pinch_sessions);
        for session in &mut sessions {
            if session.target.is_some() && predicate(self, session) {
                session.target = None;
                cancelled = true;
            }
        }
        self.input.pinch_sessions = sessions;
        cancelled
    }

    /// Cancels all active pinch target locks owned by `surface`, keeping retired tombstones
    /// until each stream terminates or restarts so tail samples never re-hit another widget.
    pub fn cancel_pinch_sessions(&mut self, surface: NodeId) -> bool {
        self.tombstone_pinch_sessions_where(|_, session| session.surface == surface)
    }

    pub(in crate::input) fn cancel_blocked_pinch_sessions(&mut self, surface: NodeId) -> usize {
        self.reconcile_pinch_sessions(ReconcileScope::Unavailable, Some(surface))
    }

    pub(super) fn reconcile_pinch_sessions(
        &mut self,
        scope: ReconcileScope,
        surface: Option<NodeId>,
    ) -> usize {
        let mut cancelled = 0;
        let mut sessions = std::mem::take(&mut self.input.pinch_sessions);
        sessions.retain_mut(|session| {
            if surface.is_some_and(|root| root != session.surface) {
                return true;
            }
            // A removed surface cannot receive a tail. On a surviving surface
            // leave a tombstone so a replacement occupant never gets the tail.
            if matches!(scope, ReconcileScope::Target { root, subtree: true } if root == session.surface)
            {
                return false;
            }
            if let Some(target) = session.target {
                let revoked = match scope {
                    ReconcileScope::Unavailable => !self.pinch_target_live(session, target),
                    ReconcileScope::RoutePolicy | ReconcileScope::Target { .. } => {
                        scope.targets(self, session.surface)
                            || scope.rejects_pointer(
                                self,
                                session.surface,
                                session.seat.seat,
                                target.node,
                            )
                    }
                };
                if revoked {
                    session.target = None;
                    cancelled += 1;
                }
            }
            true
        });
        self.input.pinch_sessions = sessions;
        cancelled
    }

    pub(super) fn record_pinch_session(
        &mut self,
        surface: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
        seat: SeatId,
        target: NodeId,
    ) {
        let Some(occupant) = self.occupant_id(target) else {
            return;
        };
        let seat_stamp = self.seat_stamp(seat);
        if let Some(existing) = self.input.pinch_sessions.iter_mut().find(|session| {
            session.surface == surface && session.device == device && session.pointer == pointer
        }) {
            existing.seat = seat_stamp;
            existing.target = Some(occupant);
        } else {
            self.input.pinch_sessions.push(PinchSession {
                surface,
                device,
                pointer,
                seat: seat_stamp,
                target: Some(occupant),
            });
        }
    }

    fn retire_pinch_slot(&mut self, index: usize, terminal: bool) {
        if terminal {
            self.input.pinch_sessions.swap_remove(index);
        } else {
            self.input.pinch_sessions[index].target = None;
        }
    }

    pub(super) fn route_locked_pinch(
        &mut self,
        ctx: super::PointerRouteCtx,
        pinch_phase: ScrollPhase,
        event: PointerInput<'_>,
        path: &mut InputPath,
        hit_filter: Option<&HitFilter<'_>>,
    ) -> Option<InputResponse> {
        let root = ctx.root;
        let seat = ctx.seat;
        let device = ctx.device;
        let id = ctx.id;
        if pinch_phase == ScrollPhase::Started {
            self.input.pinch_sessions.retain(|session| {
                !(session.surface == root && session.device == device && session.pointer == id)
            });
            return None;
        }
        let index = self.input.pinch_sessions.iter().position(|session| {
            session.surface == root && session.device == device && session.pointer == id
        })?;
        let terminal = matches!(pinch_phase, ScrollPhase::Ended | ScrollPhase::Cancelled);
        let session = self.input.pinch_sessions[index];
        let Some(occupant) = session.target else {
            self.retire_pinch_slot(index, terminal);
            if self.is_tracing() {
                self.trace_decision(RoutingReason::Ineligible, None, None);
            }
            return Some(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        };
        let target = occupant.node;
        if !occupant.is_live_in(self)
            || session.seat.seat != seat
            || !self.pointer_target_eligible(root, device, session.seat, target, false, false)
        {
            self.retire_pinch_slot(index, terminal);
            if self.is_tracing() {
                self.trace_decision(RoutingReason::Ineligible, Some(target), None);
            }
            return Some(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        }
        let policy = self.input_route_policy_for_seat(root, seat, target);
        if !policy.allows_ui() {
            self.retire_pinch_slot(index, terminal);
            return Some(self.pass_engine_pointer(root, device, event));
        }
        if self.is_tracing() {
            let _ = self.dispatch_hit(root, event.point, hit_filter);
            self.trace_gesture_owner(target);
        }
        self.route(root, target, path);
        let mut response = InputResponse::routed(Some(target), false).with_route_policy(policy);
        if let Some(stop) = path
            .iter()
            .position(|&node| self.styles.flags[node].stops_passive_pointer())
        {
            if self.is_tracing() {
                self.trace_decision(RoutingReason::PointerFilter, Some(path[stop]), None);
            }
            path.truncate(stop + 1);
            response.consumed = true;
        }
        if self.disabled_in(path).is_some() {
            self.retire_pinch_slot(index, terminal);
            return Some(
                InputResponse::routed(None, true).with_verdict(RoutingVerdict::CleanupOnly),
            );
        }
        if terminal {
            self.input.pinch_sessions.swap_remove(index);
        }
        let source = id.source();
        if let Some(intercepted) = self.capture_route(path, CaptureIntercept::POINTER, source) {
            if self.is_tracing() {
                self.trace_decision(RoutingReason::Capture, Some(intercepted), Some(intercepted));
            }
            return Some(
                InputResponse::routed(Some(intercepted), true)
                    .with_verdict(RoutingVerdict::Capture),
            );
        }
        self.stop_pointer_bubble(path);
        response.consumed |= self.bubble(path, &EventKind::Pinch, source, event.pen);
        if !response.consumed {
            response.verdict = RoutingVerdict::ControlDefault;
        }
        Some(response)
    }
}
