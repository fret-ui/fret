//! Apply scroll steps and propagate unconsumed motion through transformed ancestors.

use super::{
    AxisMotion, AxisOwner, EdgeScrollOwner, ScrollMode, ScrollOwner, WheelLock, WheelSequence,
    axis_vector,
};
use crate::layout::OverscrollBehavior;
use crate::tree::NodeCapabilities as Caps;
use crate::{
    EventKind, FrameDiagnosticRecord, NodeId, PointerId, RoutingReason, ScrollDecision, SeatId,
    UiTree,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct AxisStep {
    pub(super) offset: f64,
    overshoot: f32,
    prior_overshoot: f32,
    pub(super) residual: f32,
    pub(super) contains: bool,
}

pub(super) fn axis_step(
    limit: f32,
    offset: f64,
    overshoot: f32,
    delta: f32,
    contain: bool,
) -> AxisStep {
    let delta = if delta.is_finite() { delta } else { 0.0 };
    if limit == 0.0 {
        return AxisStep {
            offset: 0.0,
            overshoot: 0.0,
            prior_overshoot: 0.0,
            residual: delta,
            contains: false,
        };
    }
    let unwind = if delta * overshoot < 0.0 {
        delta.abs().min(overshoot.abs()).copysign(delta)
    } else {
        0.0
    };
    let step = f64::from(delta - unwind);
    let limit = f64::from(limit);
    let low = limit.min(0.0);
    let high = limit.max(0.0);
    let applied = step.clamp((low - offset).min(0.0), (high - offset).max(0.0));
    AxisStep {
        offset: (offset + applied).clamp(low, high),
        overshoot: overshoot + unwind,
        prior_overshoot: overshoot,
        residual: (step - applied) as f32,
        contains: contain && delta != 0.0,
    }
}

impl UiTree {
    /// Applies a discrete wheel write, reserving its destination immediately.
    /// Returns motion, per-axis residual, and which axes contained their residual.
    pub(crate) fn step_scroll(
        &mut self,
        id: NodeId,
        delta: [f32; 2],
    ) -> (bool, [f32; 2], [bool; 2]) {
        let clock = &self.motion.wheel_clock;
        let result = if !self.reduced_motion()
            && clock
                .wheel_glides
                .get(id)
                .copied()
                .unwrap_or(clock.dispatch_glide)
        {
            self.wheel_glide(id, delta)
        } else {
            self.step_scroll_immediate(id, delta)
        };
        // Residual axes will visit the next viewport in normal routing. Only
        // consumed axes need to continue past the early exit to retire reversals.
        if !self.scroll_motion.tracks.is_empty() && result.0 {
            let absorbed = std::array::from_fn(|axis| {
                if result.1[axis].abs() < 0.01 && delta[axis].is_finite() {
                    delta[axis]
                } else {
                    0.
                }
            });
            self.cancel_ancestor_reversals(id, absorbed);
        }
        result
    }

    fn cancel_ancestor_reversals(&mut self, mut node: NodeId, mut delta: [f32; 2]) {
        let root = self.interaction_root(node);
        let owner = AxisOwner::Wheel(root, self.scroll_sample_device());
        let seat = self.seat_stamp(self.event_seat());
        while delta != [0.; 2] {
            let style = self.styles.flags[node];
            if node == root || self.layers.is_layer_root(node) || style.stops_scroll_bubble() {
                break;
            }
            if style.overscroll_behavior == OverscrollBehavior::Contain {
                for (step, limit) in delta.iter_mut().zip(self.scroll_limit(node)) {
                    if limit != 0. {
                        *step = 0.;
                    }
                }
            }
            let Some(parent) = self.parent(node) else {
                break;
            };
            node = parent;
            if self.claims_wheel(node) || self.has_node_event(node, &EventKind::Wheel) {
                break;
            }
            let id = self.wheel_scroll_target(node);
            if let Some(track) = self.scroll_motion.tracks.get(&id)
                && self.scroll_target_eligible(root, seat.seat, id)
            {
                let offset = self.scroll_offset_f64(id);
                let cancel = std::array::from_fn(|axis| {
                    let prior = track.axes[axis];
                    prior.owner == Some(owner)
                        && prior.seat == seat
                        && prior.mode.reverses_wheel(offset[axis], delta[axis])
                });
                if cancel.contains(&true) {
                    self.stop_scroll_axes(id, cancel);
                }
            }
        }
    }

    fn take_direct_axes(&mut self, id: NodeId, delta: [f32; 2]) {
        if let Some(track) = self.scroll_motion.tracks.get(&id) {
            let axes = std::array::from_fn(|i| {
                delta[i] != 0.
                    && delta[i].is_finite()
                    && track.axes[i].mode.wheel_target().is_some()
            });
            if axes.contains(&true) {
                self.stop_scroll_axes(id, axes);
            }
        }
    }

    fn step_scroll_immediate(
        &mut self,
        id: NodeId,
        delta: [f32; 2],
    ) -> (bool, [f32; 2], [bool; 2]) {
        let limit = self.scroll_limit(id);
        let axes = std::array::from_fn(|axis| {
            limit[axis] != 0.0 && delta[axis] != 0.0 && delta[axis].is_finite()
        });
        let steps = self.scroll_steps(id, delta, None);
        let changed = self.stop_scroll_axes(id, axes)
            | self.write_scroll(id, steps.map(|step| step.offset), limit);
        let contained = steps.map(|step| step.contains && step.residual != 0.0);
        (
            changed,
            std::array::from_fn(|axis| {
                if contained[axis] {
                    0.0
                } else {
                    steps[axis].residual
                }
            }),
            contained,
        )
    }

    /// Reports whether a non-wheel scroll write lease (such as active drag/thumb/touch)
    /// currently owns `axis` on `id`.
    #[doc(hidden)]
    pub fn has_non_wheel_scroll_lease(&self, id: NodeId, axis: usize) -> bool {
        axis < 2
            && self.wheel_glide_target(id, axis).is_none()
            && self.scroll_write_lease(id, axis as u8).is_some()
    }

    /// Returns the active wheel-glide target offset on `axis`, if any.
    #[doc(hidden)]
    pub fn wheel_glide_target_f64(&self, id: NodeId, axis: usize) -> Option<f64> {
        (axis < 2)
            .then(|| self.wheel_glide_target(id, axis))
            .flatten()
    }

    pub(super) fn wheel_glide_target(&self, id: NodeId, axis: usize) -> Option<f64> {
        let motion = self.scroll_motion.tracks.get(&id)?.axes[axis];
        let target = motion.mode.wheel_target()?;
        (self.occupant_epoch(id)? == motion.lease?.owner().occupant).then_some(target)
    }

    fn wheel_glide(&mut self, id: NodeId, delta: [f32; 2]) -> (bool, [f32; 2], [bool; 2]) {
        let limit = self.scroll_limit(id);
        let offset = self.scroll_offset_f64(id);
        let contain = self.styles.flags[id].overscroll_behavior == OverscrollBehavior::Contain;
        let root = self.interaction_root(id);
        let seat = self.seat_stamp(self.event_seat());
        let owner = AxisOwner::Wheel(root, self.scroll_sample_device());
        let mut residual = [0.0; 2];
        let mut contained = [false; 2];
        let mut changed = false;
        let mut visual_changed = false;
        for axis in 0..2 {
            if delta[axis] == 0.0 || !delta[axis].is_finite() {
                continue;
            }
            let pending = self.wheel_glide_target(id, axis);
            let existing = pending.filter(|_| {
                let prior = self.scroll_motion.tracks[&id].axes[axis];
                prior.owner == Some(owner)
                    && prior.seat == seat
                    && !prior.mode.reverses_wheel(offset[axis], delta[axis])
            });
            // Cancel even at a hard edge where the entire delta passes to an ancestor.
            if pending.is_some() && existing.is_none() {
                self.stop_scroll_axes(id, [axis == 0, axis == 1]);
            }
            let extent = f64::from(limit[axis]);
            let target = existing
                .unwrap_or(offset[axis])
                .clamp(extent.min(0.0), extent.max(0.0));
            let step = axis_step(limit[axis], target, 0.0, delta[axis], contain);
            contained[axis] = step.contains && step.residual != 0.0;
            residual[axis] = if contained[axis] { 0.0 } else { step.residual };
            if step.offset == target {
                continue;
            }
            let motion = if existing.is_some() {
                self.scroll_motion.tracks[&id].axes[axis]
            } else {
                self.scroll_motion.generation = self.scroll_motion.generation.wrapping_add(1);
                let Some(lease) = self.new_scroll_lease(id, axis, self.scroll_motion.generation)
                else {
                    continue;
                };
                let now = self.frame_monotonic_ns();
                self.motion.wheel_clock.started_ns.entry(id).or_default()[axis] = Some(now);
                AxisMotion {
                    lease: Some(lease),
                    owner: Some(owner),
                    seat,
                    ..Default::default()
                }
            };
            self.note(id, Caps::SCROLL_MOTION);
            let next = &mut self.scroll_motion.tracks.entry(id).or_default().axes[axis];
            visual_changed |= next.overshoot() != 0.0;
            *next = AxisMotion {
                mode: motion.mode.wheel_to(step.offset),
                ..motion
            };
            changed = true;
        }
        if changed {
            self.mark_user_scroll(id);
        }
        self.scroll_geometry_changed(id, visual_changed);
        (changed || visual_changed, residual, contained)
    }

    pub(crate) fn can_chain_edge_scroll(
        &self,
        owner: EdgeScrollOwner,
        from: NodeId,
        axis: usize,
        delta: f32,
    ) -> bool {
        self.next_edge_scroll_step(owner, from, axis, delta)
            .is_some()
    }

    fn next_edge_scroll_step(
        &self,
        owner: EdgeScrollOwner,
        mut id: NodeId,
        axis: usize,
        delta: f32,
    ) -> Option<(NodeId, AxisStep)> {
        loop {
            if !self.is_seat_stamp_live(owner.seat)
                || !self.scroll_target_eligible(owner.root, owner.seat.seat, id)
            {
                return None;
            }
            let limit = self.scroll_limit(id)[axis];
            if limit != 0.0 {
                let offset = self.scroll_offset_f64(id)[axis];
                let contain =
                    self.styles.flags[id].overscroll_behavior == OverscrollBehavior::Contain;
                let step = axis_step(limit, offset, 0.0, delta, contain);
                let leased_by_other = self.scroll_write_lease(id, axis as u8).is_some()
                    && self.scroll_motion.tracks[&id].axes[axis].owner
                        != Some(AxisOwner::Edge(owner));
                if step.offset != offset && !leased_by_other {
                    return Some((id, step));
                }
                if step.contains {
                    return None;
                }
            }
            if self.scroll_chain_boundary(owner.root, id) {
                return None;
            }
            id = self.route_parent(id)?;
        }
    }

    pub(crate) fn chain_edge_scroll(
        &mut self,
        owner: EdgeScrollOwner,
        mut from: NodeId,
        axis: usize,
        mut delta: f32,
    ) -> bool {
        let mut changed = false;
        while let Some((id, step)) = self.next_edge_scroll_step(owner, from, axis, delta) {
            if self.scroll_write_lease(id, axis as u8).is_none() {
                self.scroll_motion.generation = self.scroll_motion.generation.wrapping_add(1);
                let Some(lease) = self.new_scroll_lease(id, axis, self.scroll_motion.generation)
                else {
                    break;
                };
                let max_overscroll = self.scroll_bounce_config(id).max_overscroll_ratio;
                self.note(id, Caps::SCROLL_MOTION);
                self.scroll_motion.tracks.entry(id).or_default().axes[axis] = AxisMotion {
                    lease: Some(lease),
                    owner: Some(AxisOwner::Edge(owner)),
                    seat: owner.seat,
                    max_overscroll,
                    mode: ScrollMode::Held { overshoot: 0.0 },
                };
            }
            let mut offset = self.scroll_offset_f64(id);
            offset[axis] = step.offset;
            changed |= self.write_scroll(id, offset, self.scroll_limit(id));
            if step.residual == 0.0 || step.contains || self.scroll_chain_boundary(owner.root, id) {
                break;
            }
            let Some(parent) = self.route_parent(id) else {
                break;
            };
            from = parent;
            delta = step.residual;
        }
        changed
    }

    pub(crate) fn retire_edge_scroll_owners(&mut self, matches: impl Fn(EdgeScrollOwner) -> bool) {
        if self.scroll_motion.tracks.is_empty() {
            return;
        }
        self.scroll_motion.tracks.retain(|_, track| {
            for axis in &mut track.axes {
                if let Some(AxisOwner::Edge(owner)) = axis.owner
                    && matches(owner)
                {
                    *axis = AxisMotion::default();
                }
            }
            track.axes.iter().any(|axis| axis.active())
        });
    }

    pub(crate) fn scroll_contains(&self, id: NodeId, delta: [f32; 2]) -> bool {
        self.contained_scroll_axes(id, delta)
            .into_iter()
            .any(|axis| axis)
    }

    pub(crate) fn contained_scroll_axes(&self, id: NodeId, delta: [f32; 2]) -> [bool; 2] {
        self.scroll_steps(id, delta, None).map(|step| step.contains)
    }

    pub(crate) fn scroll_can_move(&self, id: NodeId, axis: usize, delta: f32) -> bool {
        let limit = self.scroll_limit(id)[axis];
        let extent = f64::from(limit);
        let offset = self
            .wheel_glide_target(id, axis)
            .unwrap_or_else(|| self.scroll_offset_f64(id)[axis])
            .clamp(extent.min(0.0), extent.max(0.0));
        axis_step(limit, offset, 0.0, delta, false).offset != offset
    }

    pub(super) fn scroll_steps(
        &self,
        id: NodeId,
        delta: [f32; 2],
        owner: Option<ScrollOwner>,
    ) -> [AxisStep; 2] {
        let limit = self.scroll_limit(id);
        let offset = self.scroll_offset_f64(id);
        let contain = self
            .styles
            .flags
            .get(id)
            .is_some_and(|style| style.overscroll_behavior == OverscrollBehavior::Contain);
        let motion = self.scroll_motion.tracks.get(&id);
        std::array::from_fn(|axis| {
            let overshoot = motion.map_or(0.0, |track| {
                let motion = track.axes[axis];
                if owner.is_some()
                    && motion.owner.and_then(AxisOwner::session) == owner
                    && motion.mode.held()
                    && !self.reduced_motion()
                {
                    motion.overshoot()
                } else {
                    0.0
                }
            });
            axis_step(limit[axis], offset[axis], overshoot, delta[axis], contain)
        })
    }

    // Step just this viewport. The caller walks the bounded path and offers
    // any residual to the next controller before normal chaining resumes.
    pub(crate) fn step_smooth_before_controller<const TRACE: bool>(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        id: NodeId,
        delta: [f32; 2],
    ) -> (bool, [f32; 2], bool) {
        if !self.valid_smooth_wheel_target(root, self.event_seat(), id) {
            return (false, delta, false);
        }
        let owner = self.wheel_owner(root, pointer);
        let axes = self.styles.flags[id].scroll_axes();
        let session = self.wheel_session(owner, WheelSequence::Implied);
        if axes[0] != axes[1] && session.axis_lock.is_none() {
            session.axis_lock = crate::input::select_locked_axis(
                delta,
                crate::input::AxisLockConfig::trackpad_scroll(),
            );
        }
        let delta = crate::input::restrict_to_locked_axis(delta, session.axis_lock);
        let steps = self.scroll_steps(id, delta, Some(owner));
        let contained = steps.map(|s| s.contains && s.residual != 0.);
        let moved = self.apply_session_steps::<TRACE>(owner, id, delta, steps, contained, false);
        let remaining = steps.map(|s| if s.contains { 0. } else { s.residual });
        (moved, remaining, contained.contains(&true))
    }

    pub(crate) fn route_smooth_wheel<const TRACE: bool>(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        path: &[NodeId],
        delta: [f32; 2],
    ) -> bool {
        let owner = self.wheel_owner(root, pointer);
        let trackpad_config = crate::input::AxisLockConfig::trackpad_scroll();
        let mut accum = delta;
        let mut locked_axis = None;
        if let Some(session) = self.scroll_motion.sessions.get_mut(&owner) {
            if matches!(session.lock, WheelLock::Unlocked) {
                session.axis_accum[0] += if delta[0].is_finite() { delta[0] } else { 0.0 };
                session.axis_accum[1] += if delta[1].is_finite() { delta[1] } else { 0.0 };
                accum = session.axis_accum;
                if session.axis_lock.is_none() {
                    session.axis_lock =
                        crate::input::select_locked_axis(session.axis_accum, trackpad_config);
                }
                locked_axis = session.axis_lock;
            }
        } else {
            locked_axis = crate::input::select_locked_axis(delta, trackpad_config);
        }
        let dominant = match locked_axis {
            Some(crate::input::LockedAxis::Horizontal) => 0,
            Some(crate::input::LockedAxis::Vertical) => 1,
            None => usize::from(accum[1].abs() > accum[0].abs()),
        };
        let order = [dominant, 1 - dominant];
        let mut fallback = [None; 2];
        let mut targets = [None; 2];
        let mut scrollable_axes = [None; 2];
        for (index, &hit) in path.iter().enumerate() {
            let id = self.wheel_scroll_target(hit);
            let mut decisions = [None; 2];
            if self.valid_smooth_wheel_target(root, self.event_seat(), id) {
                let style = self.styles.flags[id];
                let axes = style.scroll_axes();
                let steps = self.scroll_steps(id, delta, None);
                let limit = self.scroll_limit(id);
                let offset = self.scroll_offset_f64(id);
                for axis in order {
                    if axes[axis] && scrollable_axes[axis].is_none() {
                        scrollable_axes[axis] = Some(id);
                    }
                    if !axes[axis] || targets[axis].is_some() || delta[axis] == 0.0 {
                        continue;
                    }
                    if steps[axis].contains || steps[axis].offset != offset[axis] {
                        targets[axis] = Some((index, id));
                        if TRACE {
                            decisions[axis] = Some(ScrollDecision::Eligible);
                        }
                    } else if !self.reduced_motion() && limit[axis] != 0.0 {
                        fallback[axis].get_or_insert(id);
                        if TRACE {
                            decisions[axis] = Some(ScrollDecision::EdgeFallback);
                        }
                    } else if TRACE {
                        decisions[axis] = Some(ScrollDecision::Chained);
                    }
                }
            }
            if TRACE && self.styles.flags[id].scrolls() {
                self.trace_scroll_candidate(hit, id, decisions);
            }
            if targets[dominant].is_some()
                && (targets[1 - dominant].is_some()
                    || delta[1 - dominant] == 0.0 && scrollable_axes[1 - dominant].is_some())
                || self.has_node_event(hit, &EventKind::Wheel)
            {
                break;
            }
        }
        let competing_nested_axes = matches!(
            targets,
            [Some((_, horizontal_id)), Some((_, vertical_id))] if horizontal_id != vertical_id
        );
        if competing_nested_axes
            && locked_axis.is_none()
            && accum[0].abs().max(accum[1].abs()) <= trackpad_config.deadzone_px
        {
            // Hold off locking while diagonal micro-motion is still inside the 2 dp deadzone.
            self.refresh_smooth_wheel(root, pointer);
            return true;
        }
        let axis = if let Some(locked) = locked_axis {
            let preferred = usize::from(locked == crate::input::LockedAxis::Vertical);
            if targets[preferred].is_some() || fallback[preferred].is_some() {
                preferred
            } else {
                1 - preferred
            }
        } else if self.scroll_motion.sample.is_some()
            && let [Some((horizontal, _)), Some((vertical, _))] = targets
            && horizontal != vertical
        {
            usize::from(vertical < horizontal)
        } else if targets[dominant].is_some() || fallback[dominant].is_some() {
            dominant
        } else {
            1 - dominant
        };
        let target = targets[axis];
        for &hit in &path[..target.map_or(path.len(), |(index, _)| index)] {
            if self.trigger(hit, &EventKind::Wheel, pointer.source()) {
                if TRACE {
                    self.trace_decision(RoutingReason::WheelHandler, None, Some(hit));
                }
                return true;
            }
        }
        // A hard-edge viewport may have been skipped when picking the receiver.
        for &hit in &path[..target.map_or(path.len(), |(index, _)| index)] {
            let id = self.wheel_scroll_target(hit);
            if self.valid_smooth_wheel_target(root, self.event_seat(), id) {
                self.take_direct_axes(id, axis_vector(axis, delta[axis]));
            }
        }
        let Some(id) = target.map(|(_, id)| id).or(fallback[axis]) else {
            return false;
        };
        let Some(target) = self.occupant_id(id) else {
            return false;
        };
        let target_axes = self.styles.flags[id].scroll_axes();
        let has_competing_orthogonal = target_axes[0] != target_axes[1]
            && scrollable_axes[1 - axis].is_some_and(|other| other != id);
        let effective_lock = locked_axis.filter(|&locked| {
            (competing_nested_axes || has_competing_orthogonal)
                && usize::from(locked == crate::input::LockedAxis::Vertical) == axis
        });
        let session = self.wheel_session(owner, WheelSequence::Implied);
        session.lock = WheelLock::Target(target, axis);
        session.axis_lock = effective_lock;
        let applied_delta = crate::input::restrict_to_locked_axis(delta, effective_lock);
        self.chain_smooth_wheel::<TRACE>(root, pointer, id, applied_delta, false);
        true
    }

    pub(crate) fn chain_smooth_wheel<const TRACE: bool>(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        id: NodeId,
        delta: [f32; 2],
        latched: bool,
    ) {
        self.refresh_smooth_wheel(root, pointer);
        let owner = self.wheel_owner(root, pointer);
        let locked_axis = self.scroll_motion.sessions.get(&owner).and_then(|session| {
            let axes = self.styles.flags[id].scroll_axes();
            (axes[0] != axes[1]).then_some(session.axis_lock).flatten()
        });
        let delta = crate::input::restrict_to_locked_axis(delta, locked_axis);
        let delta = if self.scroll_motion.sample.is_none() {
            let axes = self.styles.flags[id].scroll_axes();
            std::array::from_fn(|axis| if axes[axis] { delta[axis] } else { 0.0 })
        } else {
            delta
        };
        self.chain_scroll::<TRACE>(owner, id, delta, None, latched);
    }

    pub(super) fn chain_scroll<const TRACE: bool>(
        &mut self,
        owner: ScrollOwner,
        mut id: NodeId,
        mut delta: [f32; 2],
        point: Option<[f32; 2]>,
        mut latched: bool,
    ) -> Option<NodeId> {
        let seat = self.scroll_motion.sessions.get(&owner)?.seat;
        if !self.scroll_seat_live(owner, seat) {
            self.cancel_scroll_owner(owner);
            return None;
        }
        let mut receiver = None;
        while delta != [0.0; 2] {
            let boundary = self.scroll_chain_boundary(owner.root, id);
            if self.valid_smooth_wheel_target(owner.root, seat.seat, id) {
                let local = self.scroll_local_delta(id, point, delta);
                let steps = self.scroll_steps(id, local, Some(owner));
                let mut residual = [0.0; 2];
                let mut bounce = [false; 2];
                for (axis, step) in steps.into_iter().enumerate() {
                    if step.residual == 0.0 {
                        continue;
                    }
                    let lane =
                        self.scroll_surface_delta(id, point, axis_vector(axis, step.residual));
                    if !boundary
                        && !step.contains
                        && (self.scroll_limit(id)[axis] == 0.0
                            || self.ancestor_accepts_scroll(owner.root, seat.seat, id, lane, point))
                    {
                        for (total, value) in residual.iter_mut().zip(lane) {
                            *total += value;
                        }
                    } else {
                        bounce[axis] = true;
                    }
                }
                if self.apply_session_steps::<TRACE>(owner, id, local, steps, bounce, latched)
                    || steps.iter().any(|step| step.contains)
                {
                    receiver = Some(id);
                }
                delta = residual;
                latched = true;
            }
            if boundary {
                break;
            }
            let Some(parent) = self.route_parent(id) else {
                break;
            };
            id = parent;
        }
        receiver
    }

    fn ancestor_accepts_scroll(
        &self,
        root: NodeId,
        seat: SeatId,
        id: NodeId,
        delta: [f32; 2],
        point: Option<[f32; 2]>,
    ) -> bool {
        let mut ancestor = self.route_parent(id);
        while let Some(node) = ancestor {
            if self.valid_smooth_wheel_target(root, seat, node) {
                let local = self.scroll_local_delta(node, point, delta);
                let steps = self.scroll_steps(node, local, None);
                if steps
                    .iter()
                    .zip(self.scroll_offset_f64(node))
                    .any(|(step, offset)| step.offset != offset || step.contains)
                {
                    return true;
                }
            }
            if self.scroll_chain_boundary(root, node) {
                break;
            }
            ancestor = self.route_parent(node);
        }
        false
    }

    pub(super) fn scroll_local_delta(
        &self,
        id: NodeId,
        point: Option<[f32; 2]>,
        delta: [f32; 2],
    ) -> [f32; 2] {
        let Some([x, y]) = point else { return delta };
        let Some(space) = self.node_to_surface(id) else {
            return [0.0; 2];
        };
        if let Some(affine) = space.affine() {
            return affine
                .inverse(1e-6)
                .map_or([0.0; 2], |inverse| affine_delta(inverse, delta));
        }
        let Some([a, b]) = space.unproject([x, y]) else {
            return [0.0; 2];
        };
        let Some([c, d]) = space.unproject([x + delta[0], y + delta[1]]) else {
            return [0.0; 2];
        };
        clean_delta([c - a, d - b])
    }

    pub(super) fn scroll_surface_delta(
        &self,
        id: NodeId,
        point: Option<[f32; 2]>,
        delta: [f32; 2],
    ) -> [f32; 2] {
        let Some([x, y]) = point else { return delta };
        let Some(space) = self.node_to_surface(id) else {
            return [0.0; 2];
        };
        if let Some(affine) = space.affine() {
            return affine_delta(affine, delta);
        }
        let Some([a, b]) = space.unproject([x, y]) else {
            return [0.0; 2];
        };
        let Some([c, d]) = space.point([a + delta[0], b + delta[1]]) else {
            return [0.0; 2];
        };
        clean_delta([c - x, d - y])
    }

    fn apply_session_steps<const TRACE: bool>(
        &mut self,
        owner: ScrollOwner,
        id: NodeId,
        delta: [f32; 2],
        steps: [AxisStep; 2],
        bounce: [bool; 2],
        latched: bool,
    ) -> bool {
        let limit = self.scroll_limit(id);
        let before = self.scroll_offset_f64(id);
        let visual_before = self.visual_scroll_offset(id);
        self.take_direct_axes(id, delta);
        let Some(seat) = self
            .scroll_motion
            .sessions
            .get(&owner)
            .map(|session| session.seat)
        else {
            return false;
        };
        let axes: [bool; 2] = std::array::from_fn(|axis| delta[axis] != 0.0 && limit[axis] != 0.0);
        let reduced = self.reduced_motion();
        let mut changed = false;
        for axis in 0..2 {
            if !axes[axis] {
                continue;
            }
            let step = steps[axis];
            let config = self.scroll_bounce_config(id);
            let overshoot = if reduced || !config.enabled {
                0.0
            } else if bounce[axis] {
                (step.overshoot + step.residual * config.resistance)
                    .clamp(-config.max_overscroll_ratio, config.max_overscroll_ratio)
            } else {
                step.overshoot
            };
            if step.offset == before[axis] && !step.contains && overshoot == step.prior_overshoot {
                continue;
            }
            if let Some(lease) = self.session_scroll_lease(owner, id, axis) {
                self.note(id, Caps::SCROLL_MOTION);
                let track = &mut self.scroll_motion.tracks.entry(id).or_default().axes[axis];
                changed |= track.overshoot() != overshoot;
                *track = AxisMotion {
                    lease: Some(lease),
                    owner: Some(AxisOwner::Session(owner)),
                    seat,
                    max_overscroll: config.max_overscroll_ratio,
                    mode: ScrollMode::Held { overshoot },
                };
            }
        }
        changed = self.write_scroll(id, steps.map(|step| step.offset), limit)
            | self.scroll_geometry_changed(id, changed);
        let offset = self.scroll_offset_f64(id);
        let visual = self.visual_scroll_offset(id);
        let decisions = std::array::from_fn(|axis| {
            (axes[axis] || delta[axis] != 0.0).then_some(if offset[axis] != before[axis] {
                ScrollDecision::Scrolled
            } else if visual[axis] != visual_before[axis] {
                ScrollDecision::Overscrolled
            } else if steps[axis].contains {
                ScrollDecision::Contained
            } else if bounce[axis] {
                ScrollDecision::LockedBoundary
            } else {
                ScrollDecision::Chained
            })
        });
        let contained = steps
            .into_iter()
            .any(|step| step.contains && step.residual != 0.0);
        if TRACE && axes.into_iter().any(|axis| axis) {
            if latched {
                self.trace_scroll_candidate(id, id, decisions);
            } else {
                self.trace_selected_scroll(id, decisions);
            }
            if contained {
                self.trace_decision(RoutingReason::Contained, Some(id), Some(id));
            } else if changed {
                self.trace_decision(RoutingReason::Scrolled, None, Some(id));
            } else {
                self.trace_decision(RoutingReason::LockedScrollBoundary, Some(id), Some(id));
            }
        }
        for (axis, decision) in decisions.into_iter().enumerate() {
            if let Some(decision) = decision {
                self.record_diagnostic(FrameDiagnosticRecord::ScrollDecision {
                    node: id,
                    source: owner.source(),
                    axis: axis as u8,
                    decision,
                });
            }
        }
        changed
    }
}

fn clean_delta(delta: [f32; 2]) -> [f32; 2] {
    let roundoff = f32::EPSILON * delta[0].abs().max(delta[1].abs());
    delta.map(|step| if step.abs() <= roundoff { 0.0 } else { step })
}

fn affine_delta(transform: fret_render::Affine2d, [x, y]: [f32; 2]) -> [f32; 2] {
    let [a, b, c, d, _, _] = transform.to_cols_array();
    clean_delta([a * x + c * y, b * x + d * y])
}
