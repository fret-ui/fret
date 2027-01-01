//! Animation timing, direction, marker crossings and sampling for one playhead.

use super::keyframe::SampleBounds;
use super::marker::{MarkerBudget, MarkerCursor, MarkerWindow};
use super::state::{MotionOrigin, ResumeSamples, Sample, Timeline};
use super::{AnimationMarker, Curve, KeyframeTrack, MotionProperty, TransitionSpec};
use crate::tree::records;
use crate::value::update;
use crate::{ChangeSource, ClockDomain, EventKind, NodeId, OccupantId, SeatId, UiTree, WakeDemand};
use std::num::NonZeroU32;
use std::sync::Arc;

records! {
    #[derive(Clone, PartialEq)]
    /// Playback configuration for a set of paint-only keyframes.
    #[non_exhaustive]
    pub struct Animation {
        /// Duration of one iteration in seconds.
        pub duration: f32,
        /// Delay before playback in seconds. A negative value starts partway through playback.
        pub delay: f32,
        /// Default easing for segments without a per-stop override.
        pub curve: Curve,
        /// Whether to apply endpoint samples during the delay or after playback.
        pub fill: AnimationFill,
        /// Number of times to play the keyframes.
        pub iterations: AnimationIterations,
        /// Direction of playback for each iteration.
        pub direction: AnimationDirection,
        /// Allows playback when reduced motion is enabled.
        pub essential: bool,
        /// Property tracks sampled by the shared playhead.
        pub tracks: Vec<KeyframeTrack>,
        /// Markers ordered by offset, with source order preserved at equal offsets.
        pub markers: Vec<AnimationMarker>,
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    /// Controls when a timeline contributes an endpoint sample outside active playback.
    pub enum AnimationFill {
        /// Applies the animation sample only during playback.
        #[default]
        None,
        /// Retains the last sampled endpoint after playback finishes.
        Forwards,
        /// Applies the first sampled endpoint during the delay.
        Backwards,
        /// Applies the first endpoint during the delay and retains the last one after playback.
        Both,
    }
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    /// Direction of progress through keyframes over successive iterations.
    pub enum AnimationDirection {
        /// Plays from offset zero to one on every iteration.
        #[default]
        Normal,
        /// Alternates directions, starting at offset zero.
        Alternate,
        /// Plays from offset one to zero on every iteration.
        Reverse,
        /// Alternates directions, starting at offset one.
        AlternateReverse,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    /// Finite or indefinite repeat count of a timeline.
    pub enum AnimationIterations {
        /// Plays the specified nonzero number of iterations.
        Count(NonZeroU32),
        /// Repeats until replaced or stopped by the runtime.
        Infinite,
    }
}

impl Animation {
    /// Applies overrides while preserving all other settings.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

impl Default for Animation {
    fn default() -> Self {
        Self {
            duration: 1.0,
            delay: 0.0,
            curve: Curve::Linear,
            fill: AnimationFill::None,
            iterations: AnimationIterations::Count(NonZeroU32::MIN),
            direction: AnimationDirection::Normal,
            essential: false,
            tracks: Vec::new(),
            markers: Vec::new(),
        }
    }
}

impl Animation {
    pub(super) fn has_relative_translation(&self) -> bool {
        self.tracks.iter().any(|track| track.relative)
    }

    pub(super) fn valid(&self) -> bool {
        self.duration.is_finite()
            && (self.duration > 0.0
                || self.duration == 0.0 && self.iterations != AnimationIterations::Infinite)
            && self.delay.is_finite()
            && self.valid_markers()
    }

    pub(super) fn iteration_count(&self) -> f64 {
        match self.iterations {
            AnimationIterations::Infinite => f64::INFINITY,
            AnimationIterations::Count(count) => f64::from(count.get()),
        }
    }

    pub(super) fn total(&self) -> f64 {
        self.iteration_count() * f64::from(self.duration)
    }

    pub(super) fn snaps(&self, reduced: bool) -> bool {
        reduced && !self.essential && self.total().is_finite()
    }

    pub(super) fn normalized_time(&self, elapsed: f64) -> f64 {
        if elapsed >= self.total() {
            self.iteration_count()
        } else if self.duration == 0.0 {
            -1.0
        } else {
            elapsed / f64::from(self.duration)
        }
    }
}

impl AnimationDirection {
    pub(super) fn alternates(self) -> bool {
        matches!(self, Self::Alternate | Self::AlternateReverse)
    }

    pub(super) fn reversed(self, iteration: f64) -> bool {
        matches!(self, Self::Reverse | Self::AlternateReverse)
            ^ (self.alternates() && iteration % 2.0 >= 1.0)
    }

    pub(super) fn progress(self, iteration: f64, fraction: f32) -> f32 {
        if self.reversed(iteration) {
            1.0 - fraction
        } else {
            fraction
        }
    }
}

impl MotionOrigin {
    pub(super) fn new(tree: &UiTree, source: ChangeSource, seat: SeatId) -> Self {
        Self {
            source,
            seat,
            seat_generation: tree.input_seat_generation(seat),
        }
    }

    pub(super) fn is_current(self, tree: &UiTree) -> bool {
        tree.input_seat_generation(self.seat) == self.seat_generation
    }
}

impl Timeline {
    pub(super) fn new(
        animation: Arc<Animation>,
        origin: MotionOrigin,
        resume_from: Option<ResumeSamples>,
        occupant: Option<OccupantId>,
    ) -> Self {
        let elapsed = -f64::from(animation.delay);
        Self {
            markers: MarkerCursor::new(elapsed, &animation),
            animation,
            elapsed,
            origin,
            occupant,
            resume_from,
            sampled: None,
            started: false,
            settled: false,
            rate: 1.0,
            paused: false,
            hold_delay: false,
            awaiting_placement: false,
            delay_deadline: None,
            slide_range: [1.0, 0.0],
        }
    }

    pub(super) fn snaps(&self, reduced: bool) -> bool {
        self.animation.snaps(reduced)
    }

    pub(super) fn repeats_forever(&self) -> bool {
        self.animation.iterations == AnimationIterations::Infinite
    }

    fn held(&self, reduced: bool) -> bool {
        self.repeats_forever() && reduced && !self.animation.essential
    }

    pub(super) fn paint_eligible(
        &self,
        tree: &UiTree,
        id: NodeId,
        painted: &mut Option<bool>,
    ) -> bool {
        !self.repeats_forever() || *painted.get_or_insert_with(|| tree.is_painted(id))
    }

    pub(super) fn needs_tick(&self, reduced: bool) -> bool {
        !self.settled
            && (self.snaps(reduced)
                || self.markers.pending()
                || !self.held(reduced) && !self.paused && self.rate != 0.0)
    }

    fn delay_ns(&self) -> Option<u64> {
        (self.elapsed < 0.0 && self.rate > 0.0)
            .then(|| (-self.elapsed / f64::from(self.rate) * 1e9).ceil() as u64)
    }

    pub(super) fn anchor_delay(&mut self, now: Option<u64>) {
        self.delay_deadline = now
            .filter(|_| !self.paused && !self.awaiting_placement && !self.settled)
            .zip(self.delay_ns())
            .map(|(now, delay)| now.saturating_add(delay));
    }

    pub(super) fn wake(&self, tree: &UiTree, clock: ClockDomain, now: u64) -> WakeDemand {
        if !self.needs_tick(tree.motion.reduced) {
            return WakeDemand::Parked;
        }
        // Simulation can pause and run at any speed. It has no wall-clock deadline.
        if clock == ClockDomain::Real
            && !self.snaps(tree.motion.reduced)
            && !self.markers.pending()
            && let Some(delay) = self.delay_ns()
        {
            let deadline_ns = self
                .delay_deadline
                .unwrap_or_else(|| now.saturating_add(delay));
            if now < deadline_ns {
                return WakeDemand::OneShotDeadline { deadline_ns };
            }
        }
        WakeDemand::ContinuousFrame
    }

    pub(super) fn has_interruption_sample(&self, reduced: bool) -> bool {
        !self.settled
            && self.sampled.is_some()
            && (0.0..self.animation.total()).contains(&self.elapsed)
            && !self.held(reduced)
            && !self.animation.tracks.is_empty()
    }

    fn event(&self, tree: &mut UiTree, id: NodeId, event: EventKind) {
        let MotionOrigin { source, seat, .. } = self.origin;
        let _ = tree.trigger_for_seat(id, &event, source, seat);
        let cue = match event {
            EventKind::AnimationStart if !self.snaps(tree.motion.reduced) => {
                crate::CueTrigger::AnimationStart
            }
            EventKind::AnimationCancel => crate::CueTrigger::AnimationCancel,
            _ => return,
        };
        let _ = tree.emit_cue(id, cue, source, seat, tree.center(id));
    }

    pub(super) fn cancel(&self, tree: &mut UiTree, id: NodeId, surface: Option<NodeId>) {
        if self.settled
            || self.awaiting_placement
            || !self.origin.is_current(tree)
            || self.occupant.is_some_and(|owner| !owner.is_live_in(tree))
        {
            return;
        }
        if let Some(surface) = surface {
            tree.with_input_origin(surface, self.origin.seat, |tree| {
                self.event(tree, id, EventKind::AnimationCancel);
            });
        } else {
            self.event(tree, id, EventKind::AnimationCancel);
        }
    }

    pub(super) fn tick(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        dt: f32,
        exit: bool,
        budget: &mut MarkerBudget,
    ) -> bool {
        if self.occupant.is_some_and(|owner| !owner.is_live_in(tree)) {
            self.sampled = None;
            self.settled = true;
            return true;
        }
        let instant = !self.settled
            && self.rate >= 0.0
            && self.animation.total().is_finite()
            && if exit {
                tree.state_attr(id, "data-instant") == Some("group")
            } else {
                tree.state_attr(id, "data-instant").is_some()
            };
        if !instant && !self.needs_tick(tree.motion.reduced) {
            return self.update_sample(tree.motion.reduced, exit, false);
        }
        let reverse = self.rate < 0.0;
        let reopening = exit && reverse;
        let total = self.animation.total();
        let held = !instant && self.held(tree.motion.reduced);
        let snap = instant || self.snaps(tree.motion.reduced) || self.markers.snapping();
        let advance = !held && !self.paused && self.rate != 0.0;
        let before = self.elapsed;
        let playhead_delta = f64::from(dt) * f64::from(self.rate);
        let had_pending_markers = self.markers.pending();
        let origin_current = self.origin.is_current(tree);
        if snap {
            self.elapsed = if reopening { 0.0 } else { total };
        } else if advance {
            let elapsed = self.elapsed + playhead_delta;
            self.elapsed = if reverse {
                elapsed.max(self.elapsed.min(0.0))
            } else {
                elapsed.min(total)
            };
        }
        if held || self.elapsed >= 0.0 {
            self.delay_deadline = None;
        } else if self.delay_deadline.is_none() {
            self.anchor_delay(Some(tree.frame_monotonic_ns()));
        }
        if !self.started && !held && (advance || snap) && self.elapsed >= 0.0 {
            self.started = true;
            if origin_current {
                self.event(tree, id, EventKind::AnimationStart);
            }
        }
        if !origin_current && had_pending_markers {
            // A retired seat can no longer consume blocked markers.
            self.markers
                .reposition(self.elapsed, &self.animation, reverse);
        }
        if origin_current && self.started && !reopening {
            let origin = (self.origin.source, self.origin.seat);
            if !snap {
                self.animation.queue_markers(
                    tree,
                    id,
                    origin,
                    MarkerWindow::new(
                        self.elapsed,
                        before,
                        if advance { playhead_delta } else { 0.0 },
                    ),
                    &mut self.markers,
                    budget,
                );
            } else {
                self.animation
                    .queue_snap_emits(tree, id, origin, &mut self.markers, budget);
            }
        }
        let reached_edge = snap
            || (advance || had_pending_markers)
                && if reverse {
                    self.elapsed <= 0.0 && (dt > 0.0 || had_pending_markers)
                } else {
                    self.elapsed >= total
                };
        self.settled = reached_edge && !self.markers.pending();
        let changed = self.update_sample(tree.motion.reduced, exit, reached_edge);
        if self.settled && !exit && origin_current {
            self.event(tree, id, EventKind::AnimationEnd);
        }
        changed || self.settled
    }

    pub(super) fn update_sample(&mut self, reduced: bool, exit: bool, ending: bool) -> bool {
        if self.settled && !ending {
            return false;
        }
        let animation = &self.animation;
        let duration = f64::from(animation.duration);
        let held = self.held(reduced);
        let direction = animation.direction;
        let at = if ending && (exit && self.rate < 0.0 || !exit && !self.fills_forwards()) {
            None
        } else if held {
            Some(direction.progress(0.0, 0.0))
        } else if self.elapsed < 0.0 {
            (self.hold_delay
                || exit && self.resume_from.is_some()
                || matches!(
                    animation.fill,
                    AnimationFill::Backwards | AnimationFill::Both
                ))
            .then(|| direction.progress(0.0, 0.0))
        } else if self.elapsed >= animation.total() {
            let count = animation.iteration_count();
            let fraction = count.fract();
            if fraction == 0.0 {
                Some(direction.progress(count - 1.0, 1.0))
            } else {
                Some(direction.progress(count.floor(), fraction as f32))
            }
        } else {
            let time = animation.normalized_time(self.elapsed);
            let iteration = time.floor();
            Some(direction.progress(iteration, (time - iteration) as f32))
        };
        update(
            &mut self.sampled,
            at.map(|at| (at, !held && self.elapsed < duration)),
        )
    }

    fn fills_forwards(&self) -> bool {
        matches!(
            self.animation.fill,
            AnimationFill::Forwards | AnimationFill::Both
        )
    }

    pub(super) fn samples(
        &self,
        bounds: SampleBounds,
        mut visit: impl FnMut(MotionProperty, Sample),
    ) {
        let Some((at, blend)) = self.sampled else {
            return;
        };
        for track in &self.animation.tracks {
            if let Some(value) = self.sample_track(track, at, blend, self.elapsed < 0.0, bounds) {
                track.property.channels(value, &mut visit);
            }
        }
    }

    fn sample_track(
        &self,
        track: &KeyframeTrack,
        at: f32,
        blend: bool,
        delayed: bool,
        bounds: SampleBounds,
    ) -> Option<Sample> {
        let initial = self.resume_sample(track.property, blend);
        let timing = TransitionSpec {
            duration: self.animation.duration,
            curve: self.animation.curve,
        };
        match initial {
            Some(initial) if delayed => Some(initial),
            Some(initial) if self.animation.direction.reversed(0.0) => {
                track.sample_from_end(at, timing, initial, Some(bounds))
            }
            _ => track.sample(at, timing, initial, Some(bounds)),
        }
    }

    fn resume_sample(&self, property: MotionProperty, blend: bool) -> Option<Sample> {
        self.resume_from
            .as_deref()
            .filter(|_| blend)?
            .iter()
            .find_map(|&(channel, sample)| (channel == property).then_some(sample))
    }

    pub(super) fn translation_endpoints(
        &self,
        track: &KeyframeTrack,
        bounds: SampleBounds,
    ) -> Option<[f32; 2]> {
        if !self.started || self.settled {
            return None;
        }
        let iteration = self
            .animation
            .normalized_time(self.elapsed)
            .floor()
            .min(self.animation.iteration_count() - 1.0);
        let direction = self.animation.direction;
        let start = self.sample_track(
            track,
            direction.progress(iteration, 0.0),
            iteration == 0.0,
            false,
            bounds,
        )?;
        let rest = self.sample_track(
            track,
            direction.progress(iteration, 1.0),
            false,
            false,
            bounds,
        )?;
        Some(if self.rate < 0.0 {
            [rest[0], start[0]]
        } else {
            [start[0], rest[0]]
        })
    }

    pub(super) fn can_retire_exit(&self) -> bool {
        self.rate > 0.0
            && !self.paused
            && self.started
            && !self.animation.has_remaining_exit_markers(&self.markers)
    }

    pub(super) fn opacity_stays_below(&self, track: &KeyframeTrack, ancestor_opacity: f32) -> bool {
        let Some((at, blending)) = self.sampled else {
            return false;
        };
        let elapsed = self.animation.normalized_time(self.elapsed);
        let iteration = elapsed.floor();
        if iteration + 1.0 < self.animation.iteration_count() {
            return false;
        }
        let backwards = self.animation.direction.reversed(iteration);
        if backwards && blending && self.resume_from.is_some() {
            // An interrupted reverse exit can have a synthetic segment near its start.
            return false;
        }
        let within = |sample: Sample| {
            track.property.clamp(sample)[0] * ancestor_opacity < UiTree::EXIT_ALPHA_FLOOR
        };
        let fallback = self.animation.curve;
        if backwards {
            return track
                .frames
                .iter()
                .enumerate()
                .all(|(index, (offset, sample))| {
                    *offset >= at
                        || track.property.value(sample).is_some_and(within)
                            && track.stop_curve(index, fallback).monotone()
                });
        }
        let initial = self.resume_sample(track.property, blending);
        let mut at = at;
        loop {
            let Some(segment) = track.segment(at, fallback, initial, None) else {
                return false;
            };
            if !within(segment.to) || segment.end > at && !segment.curve.monotone() {
                return false;
            }
            if segment.end <= at || segment.end == 1.0 {
                return true;
            }
            at = segment.end;
        }
    }
}
