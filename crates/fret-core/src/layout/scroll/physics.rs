//! Advance wheel glides, flings and rebounds, including momentum transfer at edges.

use super::chain::axis_step;
use super::{
    AxisImpact, AxisMotion, AxisOwner, DECAY, FLING_STOP_SPEED, MAX_FLING_SPEED, Rebound, SPRING,
    ScrollBounceConfig, ScrollMode, ScrollOwner, WHEEL_GLIDE_SPRING, WHEEL_IDLE_SECONDS,
    WheelSequence, axis_vector,
};
use crate::tree::NodeCapabilities as Caps;
use crate::tree::update_sparse;
use crate::{NodeId, ScrollSessionState, ScrollWriteLease, SeatId, UiTree};
use std::mem;

impl Rebound {
    pub(super) fn sample(self) -> (f64, f64) {
        crate::behaviors::SpringState::critical_offset_with_damping(
            f64::from(self.response),
            f64::from(self.damping),
            f64::from(self.start),
            f64::from(self.velocity),
            self.elapsed,
        )
    }

    pub(super) fn step(mut self, dt: f32) -> ScrollMode {
        if ![self.start, self.velocity, dt]
            .into_iter()
            .all(f32::is_finite)
        {
            return ScrollMode::Idle;
        }
        // Bound even near-static overdamped springs to the finite motion budget.
        let next = self.elapsed + f64::from(dt);
        if !next.is_finite() || next >= 60.0 || dt > 0.0 && next <= self.elapsed {
            return ScrollMode::Idle;
        }
        self.elapsed = next;
        let (displacement, velocity) = self.sample();
        if !displacement.is_finite()
            || !velocity.is_finite()
            || displacement.abs() < 0.05 && velocity.abs() < 0.1
        {
            ScrollMode::Idle
        } else {
            ScrollMode::Rebound(self)
        }
    }
}

impl ScrollMode {
    pub(super) fn held(self) -> bool {
        matches!(self, Self::Held { .. })
    }

    pub(super) fn overshoot(self, max_overscroll: f32) -> f32 {
        match self {
            Self::Held { overshoot } => overshoot,
            Self::Rebound(rebound) => {
                let displacement = rebound.sample().0 as f32;
                if displacement.is_finite() {
                    displacement.clamp(-max_overscroll, max_overscroll)
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    }

    pub(super) fn release(self, velocity: f32) -> Self {
        match self {
            Self::Held { overshoot } if overshoot != 0.0 => Self::Rebound(Rebound {
                start: overshoot,
                velocity: 0.0,
                elapsed: 0.0,
                response: SPRING,
                damping: 1.0,
            }),
            Self::Held { .. } if velocity != 0.0 => Self::Coast { velocity },
            Self::Held { .. } => Self::Idle,
            mode => mode,
        }
    }

    pub(super) fn wheel_target(self) -> Option<f64> {
        match self {
            Self::Wheel { target, .. } => Some(target),
            _ => None,
        }
    }

    pub(super) fn reverses_wheel(self, offset: f64, delta: f32) -> bool {
        matches!(self, Self::Wheel { target, velocity }
            if (target - offset) * f64::from(delta) < 0.0 || velocity * delta < 0.0)
    }

    pub(super) fn wheel_to(self, target: f64) -> Self {
        let velocity = match self {
            Self::Wheel { velocity, .. } => velocity,
            _ => 0.0,
        };
        Self::Wheel { target, velocity }
    }

    pub(super) fn tick(
        self,
        offset: f64,
        limit: f32,
        dt: f32,
        reduced: bool,
    ) -> (Self, f64, Option<AxisImpact>) {
        match self {
            Self::Idle => (Self::Idle, offset, None),
            Self::Held { .. } if reduced => (Self::Held { overshoot: 0.0 }, offset, None),
            Self::Held { .. } => (self, offset, None),
            Self::Wheel { target, .. } if reduced => (Self::Idle, target, None),
            Self::Coast { .. } | Self::Rebound(_) if reduced => (Self::Idle, offset, None),
            Self::Coast { velocity } => tick_fling_axis(velocity, limit, offset, dt),
            Self::Wheel { target, velocity } => {
                let (mode, next) = tick_wheel_glide(target, velocity, offset, limit, dt);
                (mode, next, None)
            }
            Self::Rebound(rebound) => (rebound.step(dt), offset, None),
        }
    }
}

fn tick_wheel_glide(
    target: f64,
    velocity: f32,
    offset: f64,
    limit: f32,
    dt: f32,
) -> (ScrollMode, f64) {
    let limit = f64::from(limit);
    let target = target.clamp(limit.min(0.0), limit.max(0.0));
    let (displacement, velocity) = crate::behaviors::SpringState::critical_offset(
        WHEEL_GLIDE_SPRING,
        offset - target,
        f64::from(velocity),
        f64::from(dt),
    );
    let velocity = velocity as f32;
    let next = target + displacement;
    let clamped = next.clamp(limit.min(0.0), limit.max(0.0));
    let ulp = offset.abs().max(target.abs()) * f64::EPSILON * 4.0;
    if (displacement.abs() < 0.01_f64.max(ulp) && velocity.abs() < 0.1)
        || (clamped == offset && dt > 0.0 && displacement.abs() <= ulp * 4.0)
        || clamped == target && next != clamped
    {
        (ScrollMode::Idle, target)
    } else {
        let velocity = if next == clamped { velocity } else { 0.0 };
        (ScrollMode::Wheel { target, velocity }, clamped)
    }
}

impl AxisMotion {
    pub(super) fn active(self) -> bool {
        !matches!(self.mode, ScrollMode::Idle)
    }

    pub(super) fn overshoot(self) -> f32 {
        self.mode.overshoot(self.max_overscroll)
    }

    pub(super) fn release(&mut self, velocity: f32, config: ScrollBounceConfig) {
        let mut mode = self.mode.release(velocity);
        if let ScrollMode::Rebound(rebound) = &mut mode {
            rebound.response = config.rebound_response;
            rebound.damping = config.rebound_damping;
        }
        self.mode = mode;
    }
}

impl UiTree {
    /// Enables caller-clocked discrete wheel animation for this viewport. Native
    /// trackpad samples, touch pans, and programmatic scroll writes stay direct.
    /// Disabling glide settles an active wheel target immediately.
    pub fn set_wheel_glide(&mut self, id: NodeId, enabled: bool) {
        if self.kind(id).is_none() {
            return;
        }
        self.note(id, Caps::INPUT);
        self.motion.wheel_clock.wheel_glides.insert(id, enabled);
        if !enabled && let Some(track) = self.scroll_motion.tracks.get(&id) {
            let mut offset = self.scroll_offset_f64(id);
            let axes = track.axes.map(|axis| axis.mode.wheel_target().is_some());
            for (offset, axis) in offset.iter_mut().zip(track.axes) {
                if let Some(target) = axis.mode.wheel_target() {
                    *offset = target;
                }
            }
            self.stop_scroll_axes(id, axes);
            self.write_scroll(id, offset, self.scroll_limit(id));
        }
    }

    /// Sets the overscroll configuration for a scroll container.
    ///
    /// Clamps live overscroll immediately and returns whether the configuration changed.
    pub fn set_scroll_bounce_config(&mut self, id: NodeId, config: ScrollBounceConfig) -> bool {
        if self.kind(id).is_none() {
            return false;
        }
        let config = config.sanitized();
        self.note(id, Caps::INPUT);
        let changed = update_sparse(
            &mut self.scroll_motion.bounce_configs,
            id,
            (config != ScrollBounceConfig::default()).then_some(config),
        );
        if !changed {
            return false;
        }
        let Some(track) = self.scroll_motion.tracks.get_mut(&id) else {
            return true;
        };
        let before = track.overshoot();
        let limit = if config.enabled {
            config.max_overscroll_ratio
        } else {
            0.0
        };
        for axis in &mut track.axes {
            match &mut axis.mode {
                ScrollMode::Held { overshoot } => {
                    *overshoot = (*overshoot).clamp(-limit, limit);
                    axis.max_overscroll = limit;
                }
                ScrollMode::Rebound(_) if limit == 0.0 => *axis = AxisMotion::default(),
                ScrollMode::Rebound(rebound) => {
                    let (position, velocity) = rebound.sample();
                    let start = (position as f32)
                        .clamp(-axis.max_overscroll, axis.max_overscroll)
                        .clamp(-limit, limit);
                    if rebound.response != config.rebound_response
                        || rebound.damping != config.rebound_damping
                        || start != position as f32
                    {
                        rebound.start = start;
                        rebound.velocity = if start.abs() == limit && position * velocity > 0.0 {
                            0.0
                        } else {
                            velocity as f32
                        };
                        rebound.elapsed = 0.0;
                    }
                    axis.max_overscroll = limit;
                    rebound.response = config.rebound_response;
                    rebound.damping = config.rebound_damping;
                }
                _ => {}
            }
        }
        let visual_changed = before != track.overshoot();
        if !track.axes.iter().any(|axis| axis.active()) {
            self.scroll_motion.tracks.remove(&id);
        }
        self.scroll_geometry_changed(id, visual_changed);
        true
    }

    /// Returns the configured overscroll behavior, or the legacy default.
    pub fn scroll_bounce_config(&self, id: NodeId) -> ScrollBounceConfig {
        self.scroll_motion
            .bounce_configs
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn stop_inertial_scroll_at(&mut self, id: NodeId) -> bool {
        let Some(track) = self.scroll_motion.tracks.get(&id) else {
            return false;
        };
        self.stop_scroll_axes(id, track.axes.map(|axis| !axis.mode.held()))
    }

    pub(crate) fn tick_scroll_motion(&mut self, dt: f32) -> bool {
        if (self.scroll_motion.tracks.is_empty() && self.scroll_motion.sessions.is_empty())
            || dt <= 0.0 && !self.reduced_motion()
        {
            return false;
        }
        let revision = self.scroll_revision();
        for session in self.scroll_motion.sessions.values_mut() {
            session.idle_left -= dt;
        }
        let mut tracks = mem::take(&mut self.scroll_motion.tracks);
        let mut retained = mem::take(&mut self.scroll_motion.resting);
        let reduced = self.reduced_motion();
        let previous_sticky_deferral =
            mem::replace(&mut self.layout.deferring_sticky_offsets, true);
        let mut changed = false;
        let mut impacts = smallvec::SmallVec::<[_; 8]>::new();
        let interval = self.motion.wheel_clock.interval.take();
        for (id, mut track) in tracks.drain() {
            let starts = self
                .motion
                .wheel_clock
                .started_ns
                .remove(&id)
                .unwrap_or_default();
            let limit = self.scroll_limit(id);
            let mut offset = self.scroll_offset_f64(id);
            let old = track.overshoot();
            for (index, axis) in track.axes.iter_mut().enumerate() {
                if !axis.active() {
                    continue;
                }
                if limit[index] == 0.0
                    || !self.is_available(id)
                    || !self.is_seat_stamp_live(axis.seat)
                    || axis.owner.is_some_and(|owner| {
                        !self.scroll_target_eligible(owner.root(), axis.seat.seat, id)
                    })
                    || axis
                        .lease
                        .is_none_or(|lease| self.occupant_epoch(id) != Some(lease.owner().occupant))
                {
                    *axis = AxisMotion::default();
                    continue;
                }
                let mut axis_dt = dt;
                if matches!(axis.mode, ScrollMode::Wheel { .. })
                    && let (Some((prev, now)), Some(start)) = (interval, starts[index])
                    && prev < start
                    && start <= now
                {
                    axis_dt = dt.min(std::time::Duration::from_nanos(now - start).as_secs_f32());
                }
                if axis.mode.held()
                    && let Some(session) = axis
                        .owner
                        .and_then(AxisOwner::session)
                        .and_then(|owner| self.scroll_motion.sessions.get(&owner))
                    && session.pan.is_none()
                    && session.idle_left <= 0.0
                {
                    axis_dt = (-session.idle_left).min(dt);
                    axis.release(0.0, self.scroll_bounce_config(id));
                }
                let (mode, next, impact) =
                    axis.mode
                        .tick(offset[index], limit[index], axis_dt, reduced);
                offset[index] = next;
                if let Some(impact) = impact
                    && let (Some(AxisOwner::Session(owner)), Some(lease)) = (axis.owner, axis.lease)
                {
                    impacts.push((owner, lease, impact));
                }
                if matches!(mode, ScrollMode::Idle) {
                    *axis = AxisMotion::default();
                } else {
                    axis.mode = mode;
                }
            }
            changed |= self.write_scroll(id, offset, limit);
            changed |= self.spatial_changed(id, old != track.overshoot());
            if track.axes.iter().any(|axis| axis.active()) {
                retained.insert(id, track);
            }
        }
        self.scroll_motion.tracks = retained;
        self.scroll_motion.resting = tracks;
        impacts.sort_unstable_by_key(|(_, lease, _)| {
            (lease.owner().registration_gen, lease.node(), lease.axis())
        });
        let mut sticky_dirty = changed;
        for (owner, lease, impact) in impacts {
            changed |= self.route_fling_impact(owner, lease, impact, &mut sticky_dirty);
        }
        self.layout.deferring_sticky_offsets = previous_sticky_deferral;
        if sticky_dirty {
            self.refresh_sticky_offsets();
        }
        let tracks = &self.scroll_motion.tracks;
        self.scroll_motion.sessions.retain(|owner, session| {
            match session.state {
                ScrollSessionState::Direct if session.pan.is_some() => return true,
                ScrollSessionState::Fling => {
                    if tracks.values().any(|track| {
                        track.axes.iter().any(|axis| {
                            axis.owner == Some(AxisOwner::Session(*owner)) && axis.active()
                        })
                    }) {
                        return true;
                    }
                    session.state = ScrollSessionState::RetiredTail;
                    session.idle_left = WHEEL_IDLE_SECONDS;
                }
                ScrollSessionState::RetiredTail
                    if owner.sequence.is_none() && session.sequence == WheelSequence::Phased =>
                {
                    return true;
                }
                _ => {}
            }
            session.idle_left > 0.0
        });
        self.refresh_scrolled_selections(None, revision);
        changed || self.scroll_motion.running()
    }

    fn route_fling_impact(
        &mut self,
        owner: ScrollOwner,
        lease: ScrollWriteLease,
        impact: AxisImpact,
        sticky_dirty: &mut bool,
    ) -> bool {
        let Some((point, seat)) = self
            .scroll_motion
            .sessions
            .get(&owner)
            .filter(|session| self.scroll_seat_live(owner, session.seat))
            .and_then(|session| session.pan.map(|pan| (pan.point, session.seat)))
        else {
            return false;
        };
        let mut changed = false;
        let mut impacts = smallvec::SmallVec::<[_; 8]>::new();
        impacts.push((lease, impact));
        while let Some((lease, impact)) = impacts.pop() {
            let node = lease.node();
            let axis = usize::from(lease.axis());
            if self.occupant_epoch(node) != Some(lease.owner().occupant)
                || !self.scroll_target_eligible(owner.root, seat.seat, node)
            {
                continue;
            }
            let velocity = axis_vector(axis, impact.velocity);
            let contained = self.contained_scroll_axes(node, velocity)[axis];
            let next = (!contained && !self.scroll_chain_boundary(owner.root, node))
                .then(|| {
                    // Perspective transforms depend on the source's settled sticky position.
                    if mem::take(sticky_dirty) {
                        self.layout.deferring_sticky_offsets = false;
                        self.refresh_sticky_offsets();
                        self.layout.deferring_sticky_offsets = true;
                    }
                    self.fling_receiver(owner.root, seat.seat, node, point, velocity)
                })
                .flatten();
            if let Some((id, velocity)) = next {
                let mut offset = self.scroll_offset_f64(id);
                let limit = self.scroll_limit(id);
                for axis in 0..2 {
                    if velocity[axis] == 0.0 {
                        continue;
                    }
                    let Some(lease) = self.session_scroll_lease(owner, id, axis) else {
                        continue;
                    };
                    let (mode, next, impact) = tick_fling_axis(
                        velocity[axis],
                        limit[axis],
                        offset[axis],
                        impact.time_left,
                    );
                    offset[axis] = next;
                    if let Some(impact) = impact {
                        impacts.push((lease, impact));
                    } else if !matches!(mode, ScrollMode::Idle) {
                        let max_overscroll = self.scroll_bounce_config(id).max_overscroll_ratio;
                        self.note(id, Caps::SCROLL_MOTION);
                        self.scroll_motion.tracks.entry(id).or_default().axes[axis] = AxisMotion {
                            lease: Some(lease),
                            owner: Some(AxisOwner::Session(owner)),
                            seat,
                            max_overscroll,
                            mode,
                        };
                    }
                }
                let moved = self.write_scroll(id, offset, limit);
                changed |= moved;
                *sticky_dirty |= moved;
            } else {
                let config = self.scroll_bounce_config(node);
                if !config.enabled || config.max_overscroll_ratio == 0.0 {
                    continue;
                }
                let rebound = ScrollMode::Rebound(Rebound {
                    start: 0.0,
                    velocity: impact.velocity * 0.12,
                    elapsed: 0.0,
                    response: config.rebound_response,
                    damping: config.rebound_damping,
                });
                let (mode, _, _) = rebound.tick(0.0, 0.0, impact.time_left, false);
                if !matches!(mode, ScrollMode::Idle) {
                    let moved = self
                        .spatial_changed(node, mode.overshoot(config.max_overscroll_ratio) != 0.0);
                    changed |= moved;
                    *sticky_dirty |= moved;
                    self.note(node, Caps::SCROLL_MOTION);
                    self.scroll_motion.tracks.entry(node).or_default().axes[axis] = AxisMotion {
                        lease: Some(lease),
                        owner: Some(AxisOwner::Session(owner)),
                        seat,
                        max_overscroll: config.max_overscroll_ratio,
                        mode,
                    };
                }
            }
        }
        changed
    }

    pub(super) fn fling_receiver(
        &self,
        root: NodeId,
        seat: SeatId,
        from: NodeId,
        point: [f32; 2],
        velocity: [f32; 2],
    ) -> Option<(NodeId, [f32; 2])> {
        let velocity = self.scroll_surface_delta(from, Some(point), velocity);
        let mut ancestor = self.route_parent(from);
        while let Some(id) = ancestor {
            if self.valid_smooth_wheel_target(root, seat, id) {
                let mut local = self
                    .scroll_local_delta(id, Some(point), velocity)
                    .map(fling_velocity);
                let steps = self.scroll_steps(id, local, None);
                let offset = self.scroll_offset_f64(id);
                for axis in 0..2 {
                    if self.scroll_write_lease(id, axis as u8).is_some()
                        || !steps[axis].contains && steps[axis].offset == offset[axis]
                    {
                        local[axis] = 0.0;
                    }
                }
                if local != [0.0; 2] {
                    return Some((id, local));
                }
            }
            if self.scroll_chain_boundary(root, id) {
                break;
            }
            ancestor = self.route_parent(id);
        }
        None
    }
}

pub(super) fn fling_velocity(velocity: f32) -> f32 {
    if velocity.is_finite() {
        velocity.clamp(-MAX_FLING_SPEED, MAX_FLING_SPEED)
    } else {
        0.0
    }
}

pub(super) fn tick_fling_axis(
    velocity: f32,
    limit: f32,
    offset: f64,
    dt: f32,
) -> (ScrollMode, f64, Option<AxisImpact>) {
    let speed = velocity.abs();
    if !speed.is_finite() || speed <= FLING_STOP_SPEED || !dt.is_finite() {
        return (ScrollMode::Idle, offset, None);
    }
    let active_dt = dt.min((speed / FLING_STOP_SPEED).ln().max(0.0) / DECAY);
    let delta = velocity * -(-DECAY * active_dt).exp_m1() / DECAY;
    let step = axis_step(limit, offset, 0.0, delta, false);
    if step.residual != 0.0 {
        let distance = (step.offset - offset) * f64::from(velocity.signum());
        let collision = if distance <= 0.0 {
            0.0
        } else {
            let ratio = -f64::from(DECAY) * distance / f64::from(speed);
            if !ratio.is_finite() || ratio <= -1.0 {
                return (ScrollMode::Idle, step.offset, None);
            }
            (ratio.ln_1p() / -f64::from(DECAY)) as f32
        };
        (
            ScrollMode::Idle,
            step.offset,
            Some(AxisImpact {
                velocity: velocity * (-DECAY * collision).exp(),
                time_left: (dt - collision).max(0.0),
            }),
        )
    } else {
        let mode = if active_dt < dt {
            ScrollMode::Idle
        } else {
            ScrollMode::Coast {
                velocity: velocity * (-DECAY * dt).exp(),
            }
        };
        (mode, step.offset, None)
    }
}
