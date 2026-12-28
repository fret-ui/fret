//! Compose timeline, exit and manual samples over the underlying property values.

use super::keyframe::SampleBounds;
use super::marker::MarkerBudget;
use super::state::{
    AnimatedChannel, AnimationPlayer, AnimationRegistration, AnimationSlot, MotionOrigin, Sample,
    Timeline, TransitionTrack,
};
use super::{AnimationFill, MotionProperty, TransitionSpec};
use crate::tree::style::has_primary_shadow;
use crate::{NodeId, UiTree};
use smallvec::SmallVec;

impl AnimationSlot {
    pub(super) fn has_playback(&self) -> bool {
        self.timeline
            .as_ref()
            .is_some_and(|timeline| !timeline.settled)
            || self.awaiting_placement()
    }

    // Forward fills with relative stops still need the authored track after
    // the clock has stopped (including reduced-motion snaps before layout).
    pub(super) fn relative_fill(&self) -> bool {
        self.timeline.as_ref().is_some_and(|t| {
            t.settled && t.sampled.is_some() && t.animation.has_relative_translation()
        })
    }

    pub(super) fn playing(&self) -> Option<&Timeline> {
        self.timeline
            .as_ref()
            .filter(|timeline| !timeline.awaiting_placement && !timeline.settled)
    }

    pub(super) fn playing_mut(&mut self) -> Option<&mut Timeline> {
        self.timeline
            .as_mut()
            .filter(|timeline| !timeline.awaiting_placement && !timeline.settled)
    }

    pub(super) fn awaiting_placement(&self) -> bool {
        self.timeline
            .as_ref()
            .is_some_and(|timeline| timeline.awaiting_placement)
            || matches!(&self.registration, AnimationRegistration::Entrance(entrance)
                if entrance.pending_origin.is_some())
    }
}

impl AnimationPlayer {
    pub(super) fn index(&self, name: Option<&str>) -> Option<usize> {
        self.timelines
            .iter()
            .position(|slot| slot.name.as_deref() == name)
    }

    pub(super) fn anchor_delays(&mut self, now: Option<u64>) {
        for timeline in self
            .timelines
            .iter_mut()
            .filter_map(AnimationSlot::playing_mut)
            .chain(&mut self.exits)
        {
            timeline.anchor_delay(now);
        }
    }

    pub(super) fn waking_timelines<'a>(
        &'a self,
        tree: &'a UiTree,
        id: NodeId,
    ) -> impl Iterator<Item = (&'a Timeline, bool)> {
        let mut painted = None;
        self.timelines
            .iter()
            .filter_map(AnimationSlot::playing)
            .map(|timeline| (timeline, false))
            .chain(self.exits.iter().map(|timeline| (timeline, true)))
            .filter(move |(timeline, _)| {
                timeline.needs_tick(tree.motion.reduced)
                    && timeline.paint_eligible(tree, id, &mut painted)
            })
    }

    pub(super) fn has_timeline(&self) -> bool {
        self.timelines.iter().any(|slot| slot.playing().is_some())
            || self.exits.iter().any(|exit| !exit.settled)
    }

    pub(super) fn owns(&self, property: MotionProperty) -> bool {
        self.animation
            .tracks
            .iter()
            .any(|track| track.property == property)
    }

    pub(super) fn translation_endpoints(
        &self,
        property: MotionProperty,
        bounds: SampleBounds,
    ) -> Option<[f32; 2]> {
        if self
            .manual
            .iter()
            .any(|entry| entry.property == property && entry.sample.is_some())
        {
            return None;
        }
        // Follow the same write priority as compose(), from the last writer back.
        let exits = self.exits.iter().rev();
        let (timeline, track) = exits
            .clone()
            .filter(|exit| exit.rate >= 0.0)
            .chain(
                self.timelines
                    .iter()
                    .rev()
                    .filter_map(AnimationSlot::playing),
            )
            .chain(exits.filter(|exit| exit.rate < 0.0))
            .filter(|timeline| timeline.sampled.is_some())
            .find_map(|timeline| {
                let track = timeline
                    .animation
                    .tracks
                    .iter()
                    .rev()
                    .find(|track| track.property == property)?;
                Some((timeline, track))
            })?;
        timeline.translation_endpoints(track, bounds)
    }

    pub(super) fn record_base(&mut self, property: MotionProperty, value: Sample) -> bool {
        let Some(track) = self
            .animation
            .tracks
            .iter_mut()
            .find(|track| track.property == property)
        else {
            return false;
        };
        track.base = value;
        if let Some(shadow) = property.shadow() {
            self.base_shadow_absent[usize::from(shadow.inset)] = false;
        }
        true
    }

    pub(super) fn tick(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        dt: f32,
        budget: &mut MarkerBudget,
    ) -> (bool, bool) {
        let mut changed = false;
        let mut busy = false;
        let mut painted = None;
        let count = self.timelines.len();
        let first = self.marker_next;
        for offset in 0..count {
            let index = (first + offset) % count;
            if let Some(timeline) = self.timelines[index].playing_mut() {
                if !timeline.paint_eligible(tree, id, &mut painted) {
                    timeline.anchor_delay(None);
                    continue;
                }
                let saturated = budget.saturated();
                changed |= timeline.tick(tree, id, dt, false, budget);
                busy |= timeline.needs_tick(tree.motion.reduced);
                if !saturated && budget.saturated() {
                    self.marker_next = (index + 1) % count;
                }
            }
        }
        let (exits_changed, exits_busy) = self.tick_exits(tree, id, dt, budget);
        (changed || exits_changed, busy || exits_busy)
    }

    pub(super) fn exit_running(&self) -> bool {
        self.exits
            .iter()
            .any(|exit| !exit.settled && exit.rate >= 0.0)
    }

    pub(super) fn tick_exits(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        dt: f32,
        budget: &mut MarkerBudget,
    ) -> (bool, bool) {
        let origin = self
            .exits
            .iter()
            .find(|exit| !exit.settled && exit.rate >= 0.0)
            .map(|exit| exit.origin);
        let mut changed = false;
        let mut busy = false;
        for exit in &mut self.exits {
            changed |= exit.tick(tree, id, dt, true, budget);
            busy |= exit.needs_tick(tree.motion.reduced);
        }
        self.exits.retain(|exit| !exit.settled || exit.rate >= 0.0);
        if !self.exit_running()
            && let Some(origin) = origin
        {
            tree.complete_exit_animation(id, origin);
        }
        (changed, busy)
    }

    pub(super) fn exit_can_retire(&self) -> bool {
        !self.timelines.iter().any(AnimationSlot::has_playback)
            && self.manual.is_empty()
            && self
                .exits
                .iter()
                .filter(|exit| !exit.settled)
                .all(Timeline::can_retire_exit)
    }

    pub(super) fn invisible_exit_origin(&self, ancestor_opacity: f32) -> Option<MotionOrigin> {
        let active = || self.exits.iter().filter(|exit| !exit.settled);
        let origin = active().next()?.origin;
        let (exit, track) = self.exits.iter().rev().find_map(|exit| {
            let track = exit
                .animation
                .tracks
                .iter()
                .rev()
                .find(|t| t.property == MotionProperty::Opacity)?;
            Some((exit, track))
        })?;
        // The fading writer must still own this tail. Other named exit tracks keep
        // their authored lifetime when the fade has already completed.
        if exit.settled || !exit.opacity_stays_below(track, ancestor_opacity) {
            return None;
        }
        Some(origin)
    }

    pub(super) fn compose(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        transitions: &[TransitionTrack],
    ) -> bool {
        let bounds = SampleBounds::for_node(tree, id);
        let mut fills = SmallVec::<[(MotionProperty, Sample); 4]>::new();
        let mut has_playback = false;
        for slot in &mut self.timelines {
            if slot
                .timeline
                .as_ref()
                .is_some_and(|timeline| timeline.settled)
                && !slot.relative_fill()
                && let Some(timeline) = slot.timeline.take()
            {
                timeline.samples(bounds, |property, sample| fills.push((property, sample)));
            }
            has_playback |= slot.has_playback();
        }
        // A restart keeps its priority while another slot on the node can still play.
        self.timelines.retain(|slot| {
            slot.has_playback()
                || slot.relative_fill()
                || matches!(slot.registration, AnimationRegistration::Entrance(_))
                || has_playback && matches!(slot.registration, AnimationRegistration::Restart)
        });
        let channels = &mut self.animation.tracks;
        for channel in channels.iter_mut() {
            channel.next = None;
        }
        let absent = &mut self.base_shadow_absent;
        let mut compose = |property: MotionProperty, value| {
            if let Some(channel) = channels.iter_mut().find(|track| track.property == property) {
                channel.next = Some(value);
                return;
            }
            if let Some(shadow) = property.shadow()
                && !channels.iter().any(|track| {
                    track
                        .property
                        .shadow()
                        .is_some_and(|other| other.inset == shadow.inset)
                })
            {
                absent[usize::from(shadow.inset)] =
                    !has_primary_shadow(tree.styles.decorations.get(id), shadow.inset);
            }
            let base = if matches!(property, MotionProperty::MaterialParam(_)) {
                [0.0; 4]
            } else if let Some(base) = tree.read_motion(id, property) {
                base
            } else {
                return;
            };
            channels.push(AnimatedChannel {
                property,
                base,
                next: Some(value),
            });
        };
        for exit in self.exits.iter().filter(|exit| exit.rate < 0.0) {
            exit.samples(bounds, &mut compose);
        }
        for slot in &self.timelines {
            if let Some(timeline) = slot.timeline.as_ref().filter(|t| !t.awaiting_placement) {
                timeline.samples(bounds, &mut compose);
            } else if let AnimationRegistration::Entrance(entrance) = &slot.registration
                && entrance.pending_origin.is_some()
                && !entrance.resume
                && matches!(
                    entrance.animation.fill,
                    AnimationFill::Backwards | AnimationFill::Both
                )
            {
                let animation = &entrance.animation;
                let at = animation.direction.progress(0.0, 0.0);
                let timing = TransitionSpec {
                    duration: animation.duration,
                    curve: animation.curve,
                };
                for track in &animation.tracks {
                    if let Some(value) = track.sample(at, timing, None, Some(bounds)) {
                        track.property.channels(value, &mut compose);
                    }
                }
            }
        }
        for exit in self.exits.iter().filter(|exit| exit.rate >= 0.0) {
            exit.samples(bounds, &mut compose);
        }
        for entry in &self.manual {
            if let Some(value) = entry.sample {
                compose(entry.property, value);
            }
        }

        let mut changed = false;
        for &(property, value) in &fills {
            if !matches!(property, MotionProperty::MaterialParam(_))
                && !self.record_base(property, value)
            {
                changed |= tree.apply_motion(id, property, value, false);
            }
        }
        let mut remove_shadow = [false; 2];
        self.animation.tracks.retain(|channel| {
            let property = channel.property;
            if channel.next.is_some() {
                return true;
            }
            if !matches!(property, MotionProperty::MaterialParam(_)) {
                changed |= tree.apply_motion(id, property, channel.base, false);
                if let Some(shadow) = property.shadow() {
                    remove_shadow[usize::from(shadow.inset)] = true;
                }
            }
            false
        });
        changed |= self.compose_material(tree, id, &fills);
        for channel in &self.animation.tracks {
            if !matches!(channel.property, MotionProperty::MaterialParam(_))
                && let Some(value) = channel.next
            {
                changed |= tree.apply_motion(id, channel.property, value, false);
            }
        }
        for inset in [false, true] {
            if remove_shadow[usize::from(inset)]
                && self.base_shadow_absent[usize::from(inset)]
                && !self.owns_shadow(inset)
                && !transitions.iter().any(|track| {
                    track.running.is_some()
                        && track
                            .property
                            .shadow()
                            .is_some_and(|shadow| shadow.inset == inset)
                })
            {
                changed |= tree.remove_shadow_entry(id, inset);
            }
        }
        changed
    }

    pub(super) fn owns_shadow(&self, inset: bool) -> bool {
        self.animation.tracks.iter().any(|track| {
            track
                .property
                .shadow()
                .is_some_and(|shadow| shadow.inset == inset)
        })
    }

    pub(super) fn apply_underlying(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        property: MotionProperty,
        value: Sample,
    ) -> bool {
        let mut changed = false;
        property.channels(value, |channel, sample| {
            if !self.record_base(channel, sample) {
                changed |= tree.apply_motion(id, channel, sample, false);
            }
        });
        changed
    }

    pub(super) fn empty(&self) -> bool {
        self.timelines.is_empty() && self.exits.is_empty() && self.manual.is_empty()
    }

    pub(super) fn layer_slide_factor(&self) -> Option<f32> {
        let sample_range = |timeline: &Timeline| -> Option<f32> {
            let (at, _) = timeline.sampled?;
            let eased = timeline
                .animation
                .curve
                .sample_with_duration(at, timeline.animation.duration)
                .clamp(0.0, 1.0);
            let [from, to] = timeline.slide_range;
            Some(from + (to - from) * eased)
        };
        // Follow compose() priority: active forward exits > active Entrance timelines
        // > active reversing exits > pending deferred Entrance awaiting placement.
        // Ordinary, Restart, and infinite looping timelines never drive the layer slide.
        for exit in self.exits.iter().rev() {
            if !exit.settled
                && exit.rate >= 0.0
                && !exit.repeats_forever()
                && let Some(factor) = sample_range(exit)
            {
                return Some(factor);
            }
        }
        for slot in self.timelines.iter().rev() {
            if matches!(slot.registration, AnimationRegistration::Entrance(_))
                && let Some(timeline) = slot.playing()
                && !timeline.settled
                && !timeline.repeats_forever()
                && let Some(factor) = sample_range(timeline)
            {
                return Some(factor);
            }
        }
        for exit in self.exits.iter().rev() {
            if !exit.settled
                && exit.rate < 0.0
                && !exit.repeats_forever()
                && let Some(factor) = sample_range(exit)
            {
                return Some(factor);
            }
        }
        for slot in self.timelines.iter().rev() {
            if let AnimationRegistration::Entrance(entrance) = &slot.registration
                && entrance.pending_origin.is_some()
            {
                if let Some(from) = entrance.slide_from {
                    return Some(from);
                }
                if !entrance.resume
                    && matches!(
                        entrance.animation.fill,
                        AnimationFill::Backwards | AnimationFill::Both
                    )
                {
                    return Some(1.0);
                }
            }
        }
        None
    }
}

impl UiTree {
    pub(crate) fn has_active_layer_slides(&self) -> bool {
        !self.motion.reduced
            && self.layers.len() > 0
            && self.layers.paint_order().any(|layer| {
                let slide = self.layers.entrance_slide_px(layer.root);
                slide > 0.0
                    && slide.is_finite()
                    && self.layer_entrance_slide_offset(layer.root) != [0.0; 2]
            })
    }

    /// Returns the paint-only directional micro-slide offset along a placed layer's
    /// collision-resolved `data-side` during active entrance or exit animations.
    pub(crate) fn layer_entrance_slide_offset(&self, id: NodeId) -> [f32; 2] {
        if self.motion.reduced || !self.layers.contains(id) {
            return [0.0; 2];
        }
        let slide_px = self.layers.entrance_slide_px(id);
        if !(slide_px > 0.0 && slide_px.is_finite()) {
            return [0.0; 2];
        }
        if self.state_attr(id, "data-instant").is_some() {
            return [0.0; 2];
        }
        let Some(side) = self.layers.placed_side(id) else {
            return [0.0; 2];
        };
        let Some(factor) = self
            .motion
            .nodes
            .get(&id)
            .and_then(|node| node.player.as_deref())
            .and_then(AnimationPlayer::layer_slide_factor)
        else {
            return [0.0; 2];
        };
        let dist = slide_px * factor;
        match side {
            crate::behaviors::PlacementSide::Above => [0.0, dist],
            crate::behaviors::PlacementSide::Below => [0.0, -dist],
            crate::behaviors::PlacementSide::Left => [dist, 0.0],
            crate::behaviors::PlacementSide::Right => [-dist, 0.0],
        }
    }
}
