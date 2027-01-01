use crate::{
    ActionId, ChangeSource, NodeId, SeatId, UiTree,
    input::{CueSpec, CueTrigger},
};

use super::Animation;

/// A cue or action emitted when the playhead crosses a normalized keyframe offset.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimationMarker {
    pub(crate) offset: f32,
    pub(crate) event: MarkerEvent,
}

impl AnimationMarker {
    /// Schedules an event at a normalized playback offset.
    pub const fn new(offset: f32, event: MarkerEvent) -> Self {
        Self { offset, event }
    }

    /// Normalized offset in `0..=1` at which the marker is delivered.
    pub const fn offset(&self) -> f32 {
        self.offset
    }

    /// Output queued when playback reaches this offset.
    pub const fn event(&self) -> &MarkerEvent {
        &self.event
    }

    /// Sets the offset.
    #[must_use]
    pub const fn with_offset(mut self, offset: f32) -> Self {
        self.offset = offset;
        self
    }
}

/// Host-facing output associated with an animation marker.
#[derive(Debug, Clone, PartialEq)]
pub enum MarkerEvent {
    /// Queues a cue such as a sound or haptic effect.
    Cue(CueSpec),
    /// Queues an action with the animation's node and input origin.
    Emit(ActionId),
}

// Bound catch-up work across all active timelines, including very short infinite animations.
const MARKER_BUDGET: usize = 1024;

#[derive(Debug, Clone, Copy)]
pub(super) struct MarkerBudget {
    remaining: usize,
    first: Option<NodeId>,
    cue_blocked: bool,
    encountered_backpressure: bool,
    real_dt: f32,
    real_start: f32,
}

impl Default for MarkerBudget {
    fn default() -> Self {
        Self::for_frame(0.0)
    }
}

impl MarkerBudget {
    pub(super) fn for_frame(real_dt: f32) -> Self {
        Self {
            remaining: MARKER_BUDGET,
            first: None,
            cue_blocked: false,
            encountered_backpressure: false,
            real_dt,
            real_start: 0.0,
        }
    }

    pub(super) fn sample_interval(&mut self, real_start: f32, real_dt: f32) {
        self.real_start = real_start;
        self.real_dt = real_dt;
    }

    pub(super) fn record_external(&mut self, emitted: bool) {
        if emitted {
            self.remaining -= 1;
        } else {
            self.block_cues();
        }
    }

    fn block_cues(&mut self) {
        self.cue_blocked = true;
        self.encountered_backpressure = true;
    }

    pub(super) fn saturated(&self) -> bool {
        self.remaining == 0 || self.cue_blocked
    }

    pub(super) fn resume_cues(&mut self) {
        self.cue_blocked = false;
    }

    pub(super) fn rotate_after(&self) -> Option<NodeId> {
        // Move the first contender to the end after a saturated frame.
        self.first
            .filter(|_| self.remaining == 0 || self.encountered_backpressure)
    }
}

pub(super) struct MarkerWindow {
    elapsed: f64,
    before: f64,
    delta: f64,
}

impl MarkerWindow {
    pub(super) fn new(elapsed: f64, before: f64, delta: f64) -> Self {
        Self {
            elapsed,
            before,
            delta,
        }
    }

    fn subframe_offset_s(&self, crossing: f64, budget: &MarkerBudget) -> f32 {
        if self.delta == 0.0 {
            return 0.0;
        }
        let fraction = (crossing - self.before) / self.delta;
        if fraction < 0.0 {
            0.0
        } else {
            budget.real_start + fraction.min(1.0) as f32 * budget.real_dt
        }
    }
}

fn marker_time(iteration: f64, descending: bool, marker: &AnimationMarker) -> f64 {
    let offset = f64::from(marker.offset);
    iteration + if descending { 1.0 - offset } else { offset }
}

#[derive(Debug, Clone)]
enum MarkerResume {
    Crossing { iteration: f64, next: usize },
    Snap { next: usize },
}

#[derive(Debug, Clone)]
pub(super) struct MarkerCursor {
    through: f64,
    resume: Option<MarkerResume>,
    reversed: bool,
}

impl MarkerCursor {
    pub(super) fn new(elapsed: f64, animation: &Animation) -> Self {
        Self {
            // At a zero start time the markers at offset zero have not fired yet.
            through: if elapsed == 0.0 {
                -1.0
            } else {
                animation.normalized_time(elapsed)
            },
            resume: None,
            reversed: false,
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.resume.is_some()
    }

    pub(super) fn snapping(&self) -> bool {
        matches!(self.resume, Some(MarkerResume::Snap { .. }))
    }

    pub(super) fn reposition(&mut self, elapsed: f64, animation: &Animation, reversed: bool) {
        self.through = animation.normalized_time(elapsed);
        self.resume = None;
        self.reversed = reversed;
    }

    pub(super) fn set_direction(&mut self, elapsed: f64, animation: &Animation, reversed: bool) {
        if self.reversed != reversed {
            self.reposition(elapsed, animation, reversed);
        }
    }
}

impl Animation {
    pub(super) fn has_remaining_exit_markers(&self, cursor: &MarkerCursor) -> bool {
        if cursor.pending() {
            return true;
        }
        let last = self.iteration_count() - 1.0;
        let backwards = self.direction.reversed(last);
        let marker = if backwards {
            self.markers.first()
        } else {
            self.markers.last()
        };
        marker.is_some_and(|marker| marker_time(last, backwards, marker) > cursor.through)
    }

    pub(super) fn valid_markers(&self) -> bool {
        self.markers.iter().all(|m| (0.0..=1.0).contains(&m.offset))
            && self
                .markers
                .windows(2)
                .all(|pair| pair[0].offset <= pair[1].offset)
    }

    fn pending_terminal_start(&self, cursor: &MarkerCursor) -> Option<usize> {
        if let Some(MarkerResume::Snap { next }) = cursor.resume {
            return Some(next);
        }
        if cursor.reversed {
            return None;
        }

        let last = self.iteration_count() - 1.0;
        // A reversed alternating iteration starts at the previous iteration's turn.
        let iteration =
            if last > 0.0 && self.direction.alternates() && self.direction.reversed(last) {
                last - 1.0
            } else {
                last
            };
        let descending = self.direction.reversed(iteration);
        let crossing = if descending {
            iteration
        } else {
            iteration + 1.0
        };
        if cursor.through >= crossing {
            return None;
        }
        if let Some(MarkerResume::Crossing {
            iteration: queued,
            next,
        }) = cursor.resume
        {
            if queued > iteration {
                return None;
            }
            if queued == iteration {
                if self.markers[next].offset == 1.0 {
                    return Some(next);
                }
                if descending {
                    return None;
                }
            }
        }
        Some(self.markers.partition_point(|marker| marker.offset < 1.0))
    }

    pub(super) fn queue_snap_emits(
        &self,
        tree: &mut UiTree,
        id: NodeId,
        (source_kind, seat): (ChangeSource, SeatId),
        cursor: &mut MarkerCursor,
        budget: &mut MarkerBudget,
    ) {
        let first = self.pending_terminal_start(cursor);
        cursor.through = self.iteration_count();
        cursor.resume = None;
        let end = self.markers.len();
        let Some(first) = first.filter(|&first| first < end) else {
            return;
        };
        budget.first.get_or_insert(id);
        // Bound the scan even when cues are interleaved with terminal actions.
        let next = first + (end - first).min(budget.remaining);
        for marker in &self.markers[first..next] {
            if let MarkerEvent::Emit(action) = marker.event {
                tree.emit_trigger(id, action, None, source_kind, seat);
            }
        }
        budget.remaining -= next - first;
        if next < end {
            cursor.resume = Some(MarkerResume::Snap { next });
        }
    }

    pub(super) fn queue_markers(
        &self,
        tree: &mut UiTree,
        id: NodeId,
        origin: (ChangeSource, SeatId),
        window: MarkerWindow,
        cursor: &mut MarkerCursor,
        budget: &mut MarkerBudget,
    ) {
        let before = cursor.through;
        let after = self.normalized_time(window.elapsed);
        let reversed = cursor.reversed;
        if self.markers.is_empty()
            || if reversed {
                before <= after
            } else {
                before >= after
            }
        {
            return;
        }
        let (lower, upper) = (before.min(after), before.max(after));
        let count = self.iteration_count();
        let alternate = self.direction.alternates();
        let first_iteration = before.max(0.0).floor().min(count - 1.0);
        let (mut iteration, mut resume) = match cursor.resume.take() {
            Some(MarkerResume::Crossing { iteration, next }) => (iteration, Some(next)),
            _ => (first_iteration, None),
        };
        let mut point = None;
        let mut emit = |first: usize, end: usize, iteration, descending| {
            if first >= end {
                return first;
            }
            budget.first.get_or_insert(id);
            let next = first + (end - first).min(budget.remaining);
            for (index, marker) in self.markers[first..next].iter().enumerate() {
                let queued = match &marker.event {
                    MarkerEvent::Cue(cue) => {
                        let point = *point.get_or_insert_with(|| tree.center(id));
                        let crossing =
                            marker_time(iteration, descending, marker) * f64::from(self.duration);
                        tree.try_emit_cue_spec(
                            id,
                            CueTrigger::AnimationMarker,
                            origin,
                            point,
                            cue,
                            window.subframe_offset_s(crossing, budget),
                        )
                    }
                    MarkerEvent::Emit(action) => {
                        tree.emit_trigger(id, *action, None, origin.0, origin.1);
                        true
                    }
                };
                if !queued {
                    budget.block_cues();
                    return first + index;
                }
                budget.remaining -= 1;
            }
            next
        };
        while iteration >= 0.0
            && iteration < count
            && iteration <= upper
            && iteration + 1.0 >= lower
        {
            let descending = self.direction.reversed(iteration);
            let time = |marker: &AnimationMarker| marker_time(iteration, descending, marker);
            let before_window = |marker: &AnimationMarker| {
                let time = time(marker);
                time < lower
                    || !reversed && time == lower
                    || alternate && iteration > 0.0 && time == iteration
            };
            let after_window = |marker: &AnimationMarker| {
                let time = time(marker);
                time > upper || reversed && time == upper
            };
            let (first, mut end) = if descending {
                (
                    self.markers.partition_point(after_window),
                    self.markers
                        .partition_point(|marker| !before_window(marker)),
                )
            } else {
                (
                    self.markers.partition_point(before_window),
                    self.markers.partition_point(|marker| !after_window(marker)),
                )
            };
            if descending != reversed {
                if let Some(index) = resume {
                    let offset = self.markers[index].offset;
                    end = self.markers[..end].partition_point(|marker| marker.offset <= offset);
                }
                while first < end {
                    let offset = self.markers[end - 1].offset;
                    let group = first
                        + self.markers[first..end].partition_point(|marker| marker.offset < offset);
                    // Cross offsets in reverse, retaining source order within each one.
                    let next = emit(resume.take().unwrap_or(group), end, iteration, descending);
                    if next < end {
                        cursor.resume = Some(MarkerResume::Crossing { iteration, next });
                        return;
                    }
                    end = group;
                }
            } else {
                let next = emit(resume.take().unwrap_or(first), end, iteration, descending);
                if next < end {
                    cursor.resume = Some(MarkerResume::Crossing { iteration, next });
                    return;
                }
            }
            let next = iteration + if reversed { -1.0 } else { 1.0 };
            if next == iteration {
                break;
            }
            iteration = next;
        }
        cursor.through = after;
    }
}

// One cursor per admitted timeline, never one entry per missed marker. A new
// generation invalidates the previous batch before it can enqueue another.
#[derive(Debug)]
pub(super) struct PendingExit {
    pub(super) owner: crate::OccupantId,
    pub(super) epoch: u64,
    pub(super) origin: super::state::MotionOrigin,
    pub(super) animation: std::sync::Arc<Animation>,
    pub(super) cursor: MarkerCursor,
}
impl UiTree {
    pub(super) fn drain_exit_markers(&mut self, budget: &mut MarkerBudget) {
        while !budget.saturated()
            && let Some(mut pending) = self.motion.pending_exits.pop_front()
        {
            let id = pending.owner.node;
            if !pending.owner.is_live_in(self)
                || !pending.origin.is_current(self)
                || self
                    .transition_epoch(id)
                    .is_some_and(|epoch| epoch != pending.epoch)
            {
                continue;
            }
            pending.animation.queue_snap_emits(
                self,
                id,
                (pending.origin.source, pending.origin.seat),
                &mut pending.cursor,
                budget,
            );
            if pending.cursor.pending() {
                self.motion.pending_exits.push_front(pending);
                break;
            }
        }
    }
}
