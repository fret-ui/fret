//! Manage wheel locks, touch pans and retirement of scroll owners.

use super::physics::fling_velocity;
use super::{
    AxisMotion, AxisOwner, MAX_FLING_SPEED, ScrollMode, ScrollOwner, ScrollTrack, TouchPan,
    WHEEL_IDLE_SECONDS, WheelLock, WheelRoute, WheelSequence, wheel_direction,
};
use crate::input::ScrollPhase;
use crate::{
    InputDeviceId, NodeId, OccupantId, PointerId, ScrollSample, ScrollSessionState, ScrollSourceId,
    SeatId, SeatStamp, UiTree,
};

impl UiTree {
    pub(crate) fn smooth_wheel_route(
        &mut self,
        root: NodeId,
        seat: SeatId,
        pointer: PointerId,
        delta: [f32; 2],
    ) -> Option<WheelRoute> {
        let owner = self.wheel_owner(root, pointer);
        let gesture = self.scroll_motion.sessions.get(&owner)?;
        if gesture.seat.seat != seat || !self.scroll_seat_live(owner, gesture.seat) {
            self.cancel_scroll_owner(owner);
            return None;
        }
        if gesture.expired(self.scroll_input_time()) {
            self.finish_smooth_wheel(root, pointer, false);
            return None;
        }
        // Re-enter at the deepest hit even if an ancestor latched a residual.
        if !gesture.controllers.is_empty()
            || gesture
                .origin
                .is_some_and(|id| id.is_live_in(self) && self.claims_wheel(id.node))
        {
            return None;
        }
        let (target, axis) = match gesture.lock {
            WheelLock::Number(target) => {
                if self.valid_number_wheel_target(root, seat, target) {
                    return Some(WheelRoute::Number(target.node));
                }
                self.retire_wheel_gesture(owner, target.node);
                return None;
            }
            WheelLock::Target(target, axis) => (target, axis),
            _ => return None,
        };
        let id = target.node;
        if !target.is_live_in(self)
            || !self.valid_smooth_wheel_target(root, seat, id)
            || !self.styles.flags[id].scroll_axes()[axis]
        {
            self.retire_wheel_gesture(owner, id);
            return None;
        }
        if self.scroll_motion.sample.is_some() {
            return Some(WheelRoute::Locked(id));
        }
        let axes = self.styles.flags[id].scroll_axes();
        if !axes
            .into_iter()
            .zip(delta)
            .any(|(enabled, step)| enabled && step != 0.0)
        {
            let session = self.scroll_motion.sessions.get_mut(&owner)?;
            session.lock = WheelLock::Unlocked;
            session.axis_accum = [0.0; 2];
            session.axis_lock = None;
            self.stop_scroll_owner(owner);
            return None;
        }
        let limit = self.scroll_limit(id);
        if !(0..2).any(|axis| axes[axis] && delta[axis] != 0.0 && limit[axis] != 0.0) {
            let session = self.scroll_motion.sessions.get_mut(&owner)?;
            session.lock = WheelLock::Unlocked;
            session.axis_accum = [0.0; 2];
            session.axis_lock = None;
            self.stop_scroll_owner(owner);
            return Some(WheelRoute::Exhausted(id));
        }
        Some(WheelRoute::Locked(id))
    }

    pub(super) fn valid_smooth_wheel_target(&self, root: NodeId, seat: SeatId, id: NodeId) -> bool {
        self.styles
            .flags
            .get(id)
            .is_some_and(|flags| flags.scrolls())
            && self.scroll_target_eligible(root, seat, id)
    }

    pub(crate) fn refresh_smooth_wheel(&mut self, root: NodeId, pointer: PointerId) {
        let now = self.scroll_input_time();
        let owner = self.wheel_owner(root, pointer);
        if let Some(gesture) = self.scroll_motion.sessions.get_mut(&owner) {
            let sequence = match gesture.sequence {
                WheelSequence::Handoff => WheelSequence::Phased,
                sequence => sequence,
            };
            if gesture.state == ScrollSessionState::AwaitMomentum {
                gesture.state = ScrollSessionState::NativeMomentum;
            }
            gesture.refresh(sequence, now);
        }
    }

    pub(crate) fn refresh_overlay_wheel_boundary(&mut self, root: NodeId, pointer: PointerId) {
        let now = self.scroll_input_time();
        if let Some(gesture) = self
            .scroll_motion
            .sessions
            .get(&self.wheel_owner(root, pointer))
            && gesture.boundary.is_some()
            && !gesture.expired(now)
        {
            self.refresh_smooth_wheel(root, pointer);
        }
    }

    pub(crate) fn begin_smooth_wheel(&mut self, root: NodeId, pointer: PointerId) -> bool {
        let released = self.finish_smooth_wheel(root, pointer, false);
        let owner = self.wheel_owner(root, pointer);
        self.wheel_session(owner, WheelSequence::Phased);
        released
    }

    /// Whether a reveal is queued for the layer's next layout pass.
    pub fn has_pending_layer_reveal(&self, layer: NodeId) -> bool {
        self.layout.pending_layer_reveals.contains_key(&layer)
    }

    pub(crate) fn wheel_tombstone(&self, root: NodeId, pointer: PointerId) -> Option<NodeId> {
        let gesture = self
            .scroll_motion
            .sessions
            .get(&self.wheel_owner(root, pointer))?;
        match gesture.lock {
            WheelLock::SwallowingUntilEnded(id)
                if self.scroll_motion.sample.is_some()
                    || gesture.sequence == WheelSequence::Phased
                    || !gesture.expired(self.scroll_input_time()) =>
            {
                Some(id)
            }
            _ => None,
        }
    }

    pub(crate) fn remember_smooth_wheel_sample(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        point: [f32; 2],
        delta: [f32; 2],
    ) {
        let owner = self.wheel_owner(root, pointer);
        if let Some(gesture) = self.scroll_motion.sessions.get_mut(&owner) {
            gesture.remember_sample(point, wheel_direction(delta));
        }
    }

    pub(crate) fn consume_retired_wheel(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        point: [f32; 2],
        delta: [f32; 2],
        phase: ScrollPhase,
    ) -> Option<NodeId> {
        let now = self.scroll_input_time();
        let owner = self.wheel_owner(root, pointer);
        let gesture = self.scroll_motion.sessions.get_mut(&owner)?;
        let WheelLock::SwallowingUntilEnded(id) = gesture.lock else {
            return None;
        };
        let direction = wheel_direction(delta);
        if phase == ScrollPhase::Cancelled {
            self.scroll_motion.sessions.remove(&owner);
            return Some(id);
        }
        if self.scroll_motion.sample.is_none()
            && gesture.sequence != WheelSequence::Phased
            && (gesture.expired(now)
                || phase == ScrollPhase::Moved && !gesture.continues_from(point, direction))
        {
            self.scroll_motion.sessions.remove(&owner);
            return None;
        }
        // The finger phase ends before momentum starts. Keep swallowing compatible samples
        // while they arrive within the idle window, without reviving the retired target.
        let sequence = if phase == ScrollPhase::Ended {
            WheelSequence::Handoff
        } else {
            gesture.sequence
        };
        gesture.remember_sample(point, direction);
        gesture.refresh(sequence, now);
        Some(id)
    }

    pub(crate) fn set_wheel_origin(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        origin: Option<NodeId>,
        boundary: Option<NodeId>,
    ) {
        let owner = self.wheel_owner(root, pointer);
        let origin = origin.and_then(|id| self.occupant_id(id));
        let boundary = boundary.and_then(|id| self.occupant_id(id));
        let gesture = if boundary.is_some() {
            Some(self.wheel_session(owner, WheelSequence::Implied))
        } else {
            self.scroll_motion.sessions.get_mut(&owner)
        };
        if let Some(gesture) = gesture {
            gesture.origin = origin;
            gesture.boundary = boundary;
        }
    }

    pub(crate) fn take_wheel_origin(
        &mut self,
        root: NodeId,
        pointer: PointerId,
    ) -> (Option<NodeId>, Option<NodeId>) {
        let owner = self.wheel_owner(root, pointer);
        if self
            .scroll_motion
            .sessions
            .get(&owner)
            .is_some_and(|gesture| {
                !matches!(gesture.lock, WheelLock::SwallowingUntilEnded(_))
                    && gesture.expired(self.scroll_input_time())
            })
        {
            self.finish_smooth_wheel(root, pointer, false);
        }
        if let Some(retired) = self
            .scroll_motion
            .sessions
            .get(&owner)
            .and_then(|session| session.targets().find(|&target| !target.is_live_in(self)))
        {
            self.retire_wheel_gesture(owner, retired.node);
        }
        self.scroll_motion
            .sessions
            .get_mut(&owner)
            .map_or((None, None), |gesture| {
                (
                    gesture.origin.take().map(|target| target.node),
                    gesture.boundary.map(|target| target.node),
                )
            })
    }

    pub(crate) fn finish_smooth_wheel(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        retain_for_handoff: bool,
    ) -> bool {
        let owner = self.wheel_owner(root, pointer);
        let Some(mut session) = self.scroll_motion.sessions.remove(&owner) else {
            return false;
        };
        if retain_for_handoff
            && (self.scroll_motion.sample.is_some()
                || session.lock.target().is_some()
                || session.boundary.is_some()
                || session.state == ScrollSessionState::RetiredTail)
        {
            if self.scroll_motion.sample.is_some()
                && session.state == ScrollSessionState::NativeMomentum
            {
                let retired = session.targets().next().map_or(root, |target| target.node);
                session.state = ScrollSessionState::RetiredTail;
                session.lock = WheelLock::SwallowingUntilEnded(retired);
            } else if session.state != ScrollSessionState::RetiredTail {
                session.state = ScrollSessionState::AwaitMomentum;
            }
            session.refresh(WheelSequence::Handoff, self.scroll_input_time());
            self.scroll_motion.sessions.insert(owner, session);
        }
        self.release_scroll_owner(owner)
    }

    fn release_scroll_owner(&mut self, owner: ScrollOwner) -> bool {
        let mut released = false;
        let configs = &self.scroll_motion.bounce_configs;
        self.scroll_motion.tracks.retain(|&id, track| {
            for axis in &mut track.axes {
                if axis.owner == Some(AxisOwner::Session(owner)) && axis.mode.held() {
                    axis.release(0.0, configs.get(id).copied().unwrap_or_default());
                    if !axis.active() {
                        *axis = AxisMotion::default();
                    }
                    released = true;
                }
            }
            track.axes.iter().any(|axis| axis.active())
        });
        released
    }

    fn stop_scroll_owner(&mut self, owner: ScrollOwner) -> bool {
        let stops: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .iter()
            .filter_map(|(&id, track)| {
                let axes = track
                    .axes
                    .map(|axis| axis.owner == Some(AxisOwner::Session(owner)));
                (axes != [false; 2]).then_some((id, axes))
            })
            .collect();
        let mut changed = false;
        for (id, axes) in stops {
            changed |= self.stop_scroll_axes(id, axes);
        }
        changed
    }

    pub(crate) fn cancel_smooth_wheel(&mut self, root: NodeId, pointer: PointerId) -> bool {
        self.cancel_scroll_owner(ScrollOwner::implicit(
            root,
            self.scroll_motion.wheel_device,
            pointer,
        ))
    }

    pub(crate) fn cancel_scroll_phase(&mut self, root: NodeId, pointer: PointerId) -> bool {
        self.cancel_scroll_owner(self.wheel_owner(root, pointer))
    }

    pub(super) fn cancel_scroll_owner(&mut self, owner: ScrollOwner) -> bool {
        self.scroll_motion.sessions.remove(&owner).is_some() | self.stop_scroll_owner(owner)
    }

    pub(super) fn retire_wheel_gesture(&mut self, owner: ScrollOwner, retired: NodeId) {
        let Some(gesture) = self.scroll_motion.sessions.get_mut(&owner) else {
            return;
        };
        gesture.retire_wheel(retired);
        self.stop_scroll_owner(owner);
    }

    pub(crate) fn retire_wheel_targets_in(&mut self, root: NodeId, subtree: bool) {
        self.retire_sessions(|tree, _, _, target| {
            target.node == root || subtree && tree.is_within(target.node, root)
        });
    }

    pub(crate) fn retire_unavailable_wheel_targets(&mut self) {
        self.retire_sessions(|tree, owner, seat, target| {
            !target.is_live_in(tree)
                || !tree.scroll_seat_live(owner, seat)
                || !tree.scroll_target_eligible(owner.root, seat.seat, target.node)
        });
    }

    pub(crate) fn retire_unavailable_scroll_tracks(&mut self) {
        self.retire_scroll_axes_where(|tree, id, owner, seat| {
            !tree.is_seat_stamp_live(seat)
                || !tree.scroll_target_eligible(owner.root(), seat.seat, id)
        });
    }

    pub(crate) fn retire_engine_only_scroll_tracks(&mut self) {
        self.retire_scroll_axes_where(|tree, node, owner, seat| {
            !tree
                .input_route_policy_for_seat(owner.root(), seat.seat, node)
                .allows_ui()
        });
    }

    pub(crate) fn retire_device_scroll(&mut self, device: InputDeviceId) {
        self.retire_scroll_where(|owner, _| owner.device() == Some(device));
    }

    pub(crate) fn retire_seat_scroll(&mut self, seat: SeatId) {
        self.retire_scroll_where(|_, stamp| stamp.seat == seat);
    }

    fn retire_scroll_where(&mut self, matches: impl Fn(AxisOwner, SeatStamp) -> bool) {
        self.scroll_motion.sessions.retain(|&owner, session| {
            if !matches(AxisOwner::Session(owner), session.seat) {
                return true;
            }
            if owner.sequence.is_some() {
                return false;
            }
            // An unkeyed trackpad tail carries no credential from the old seat. Keep its
            // suppression record so a Moved sample cannot acquire the new seat's scroll route.
            if session.state != ScrollSessionState::RetiredTail {
                let target = session
                    .targets()
                    .next()
                    .map_or(owner.root, |target| target.node);
                session.retire_wheel(target);
            }
            true
        });
        self.retire_scroll_axes_where(|_, _, owner, seat| matches(owner, seat));
    }

    fn retire_sessions(
        &mut self,
        retire: impl Fn(&Self, ScrollOwner, SeatStamp, OccupantId) -> bool,
    ) {
        let retired: smallvec::SmallVec<[_; 4]> = self
            .scroll_motion
            .sessions
            .iter()
            .filter_map(|(&owner, gesture)| {
                gesture
                    .targets()
                    .find(|&target| retire(self, owner, gesture.seat, target))
                    .map(|target| (owner, target.node))
            })
            .collect();
        for (owner, id) in retired {
            self.retire_wheel_gesture(owner, id);
        }
    }

    pub(crate) fn start_touch_pan(
        &mut self,
        root: NodeId,
        origin: NodeId,
        seat: SeatStamp,
        sample: ScrollSample,
    ) {
        let Some(target) = self.occupant_id(origin) else {
            return;
        };
        let owner = ScrollOwner::physical(root, sample.source);
        if !self.scroll_seat_live(owner, seat)
            || !self.scroll_target_eligible(root, seat.seat, origin)
        {
            return;
        }
        self.stop_scroll_owner(owner);
        self.scroll_motion.sessions.remove(&owner);
        let now = sample.time_ns as f64 / 1e9;
        let session = self
            .scroll_motion
            .insert_session(owner, WheelSequence::Phased, now, seat);
        session.pan = Some(TouchPan {
            origin: target,
            receiver: origin,
            last_input: now,
            velocity: [0.0; 2],
            point: sample.point,
            sampled: false,
        });
        if let Some(receiver) = self.without_tracing(|tree| {
            tree.chain_scroll(owner, origin, sample.delta, Some(sample.point), false)
        }) && let Some(pan) = self
            .scroll_motion
            .sessions
            .get_mut(&owner)
            .and_then(|session| session.pan.as_mut())
        {
            pan.receiver = receiver;
        }
    }

    pub(crate) fn move_touch_pan(&mut self, root: NodeId, sample: ScrollSample) {
        let owner = ScrollOwner::physical(root, sample.source);
        let Some(pan) = self
            .scroll_motion
            .sessions
            .get_mut(&owner)
            .filter(|session| session.state == ScrollSessionState::Direct)
            .and_then(|session| session.pan.as_mut())
        else {
            return;
        };
        let now = sample.time_ns as f64 / 1e9;
        let seconds = (now - pan.last_input) as f32;
        let dt = if seconds > 0.0 {
            seconds.clamp(0.004, 0.08)
        } else {
            1.0 / 60.0
        };
        let delta = sample
            .delta
            .map(|step| if step.is_finite() { step } else { 0.0 });
        pan.velocity = std::array::from_fn(|axis| {
            if seconds > 0.1 {
                0.0
            } else {
                (pan.velocity[axis] * 0.28 + delta[axis] / dt * 0.72)
                    .clamp(-MAX_FLING_SPEED, MAX_FLING_SPEED)
            }
        });
        pan.last_input = now;
        pan.point = sample.point;
        pan.sampled = true;
        let origin = pan.origin.node;
        if let Some(receiver) = self.without_tracing(|tree| {
            tree.chain_scroll(owner, origin, delta, Some(sample.point), true)
        }) && let Some(pan) = self
            .scroll_motion
            .sessions
            .get_mut(&owner)
            .and_then(|session| session.pan.as_mut())
        {
            pan.receiver = receiver;
        }
    }

    pub(crate) fn touch_pan_target(&self, root: NodeId, source: ScrollSourceId) -> Option<NodeId> {
        self.scroll_motion
            .sessions
            .get(&ScrollOwner::physical(root, source))?
            .pan
            .map(|pan| pan.receiver)
    }

    pub(crate) fn finish_touch_pan(&mut self, root: NodeId, source: ScrollSourceId, time_ns: u64) {
        let owner = ScrollOwner::physical(root, source);
        let Some(pan) = self
            .scroll_motion
            .sessions
            .get(&owner)
            .filter(|session| session.state == ScrollSessionState::Direct)
            .and_then(|session| session.pan)
        else {
            return;
        };
        let mut velocity = if !self.reduced_motion()
            && pan.sampled
            && time_ns as f64 / 1e9 - pan.last_input < 0.10
        {
            pan.velocity
        } else {
            [0.0; 2]
        };
        let mut node = pan.origin.is_live_in(self).then_some(pan.origin.node);
        while let Some(id) = node {
            let boundary = self.scroll_chain_boundary(root, id);
            if velocity == [0.0; 2] {
                break;
            }
            let mut local = self.scroll_local_delta(id, Some(pan.point), velocity);
            let epoch = self.occupant_epoch(id);
            let bounce_config = self.scroll_bounce_config(id);
            if let Some(track) = self.scroll_motion.tracks.get_mut(&id) {
                for (motion, delta) in track.axes.iter_mut().zip(&mut local) {
                    if motion.owner == Some(AxisOwner::Session(owner))
                        && motion.mode.held()
                        && motion
                            .lease
                            .is_some_and(|lease| epoch == Some(lease.owner().occupant))
                    {
                        motion.release(fling_velocity(std::mem::take(delta)), bounce_config);
                        let released = motion.mode;
                        if matches!(released, ScrollMode::Idle) {
                            *motion = AxisMotion::default();
                        } else {
                            motion.mode = released;
                        }
                    }
                }
            }
            if boundary {
                break;
            }
            velocity = self.scroll_surface_delta(id, Some(pan.point), local);
            node = self.route_parent(id);
        }
        self.release_scroll_owner(owner);
        if let Some(session) = self.scroll_motion.sessions.get_mut(&owner) {
            session.state = ScrollSessionState::Fling;
            session.idle_left = WHEEL_IDLE_SECONDS;
        }
    }

    pub(crate) fn cancel_touch_pan(&mut self, root: NodeId, source: ScrollSourceId) -> bool {
        self.cancel_scroll_owner(ScrollOwner::physical(root, source))
    }

    pub(crate) fn retire_scroll_occupant(&mut self, occupant: crate::OccupantId) {
        if occupant.tree == self.id() {
            self.scroll_motion.user_revisions.remove(occupant.node);
            self.retire_sessions(|_, _, _, target| target == occupant);
            let owners = self
                .scroll_motion
                .tracks
                .get(&occupant.node)
                .map_or([None; 2], |track| {
                    track.axes.map(|axis| {
                        axis.lease
                            .filter(|lease| lease.owner().occupant == occupant.epoch)
                            .and(axis.owner)
                    })
                });
            for owner in owners.into_iter().flatten().filter_map(AxisOwner::session) {
                self.retire_wheel_gesture(owner, occupant.node);
            }
            self.stop_scroll_axes(occupant.node, owners.map(|owner| owner.is_some()));
        }
    }

    pub(crate) fn cancel_surface_scroll(&mut self, root: NodeId) -> bool {
        self.scroll_motion
            .sessions
            .retain(|owner, _| owner.root != root);
        self.stop_surface_scroll_tracks(root)
    }

    /// Stops scroll motion on window blur without changing focus or committing edits.
    pub fn blur_surface_scroll(&mut self, root: NodeId) -> bool {
        let retired: smallvec::SmallVec<[_; 4]> = self
            .scroll_motion
            .sessions
            .iter()
            .filter_map(|(&owner, gesture)| {
                (owner.root == root).then_some((owner, gesture.boundary?.node))
            })
            .collect();
        let stopped = self.stop_surface_scroll_tracks(root);
        for (owner, boundary) in retired {
            self.retire_wheel_gesture(owner, boundary);
        }
        self.scroll_motion.sessions.retain(|owner, gesture| {
            owner.root != root || matches!(gesture.lock, WheelLock::SwallowingUntilEnded(_))
        });
        stopped
    }

    fn stop_surface_scroll_tracks(&mut self, root: NodeId) -> bool {
        self.retire_scroll_tracks(|tree, id, track| {
            track
                .axes
                .iter()
                .any(|axis| axis.owner.is_some_and(|owner| owner.root() == root))
                || tree.is_within(id, root)
                || tree.layers.surface(tree.routed_root(id)) == Some(root)
        })
    }

    pub(crate) fn stop_unheld_scroll_in(&mut self, root: NodeId) {
        let nodes: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .keys()
            .copied()
            .filter(|&id| self.is_within(id, root))
            .collect();
        for id in nodes {
            self.stop_inertial_scroll_at(id);
        }
    }

    fn retire_scroll_axes_where(
        &mut self,
        matches: impl Fn(&Self, NodeId, AxisOwner, SeatStamp) -> bool,
    ) {
        let retired: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .iter()
            .filter_map(|(&node, track)| {
                let axes = track.axes.map(|axis| {
                    axis.owner
                        .is_some_and(|owner| matches(self, node, owner, axis.seat))
                });
                (axes != [false; 2]).then_some((node, axes))
            })
            .collect();
        for (node, axes) in retired {
            self.stop_scroll_axes(node, axes);
        }
    }

    fn retire_scroll_tracks(
        &mut self,
        matches: impl Fn(&Self, NodeId, &ScrollTrack) -> bool,
    ) -> bool {
        let retired: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .iter()
            .filter_map(|(&id, track)| matches(self, id, track).then_some(id))
            .collect();
        let mut changed = false;
        for id in retired {
            changed |= self.stop_scroll_motion(id);
        }
        changed
    }
}
