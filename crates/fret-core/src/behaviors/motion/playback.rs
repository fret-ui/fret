//! Registration, interruption, deferred placement and playback controls for named timelines.

use super::Animation;
use super::state::{
    AnimationRegistration, AnimationSlot, EntranceAnimation, MotionOrigin, ResumeSamples, Timeline,
};
use crate::{ChangeSource, DirtyFlags, NodeId, PseudoState, SeatId, UiTree};
use smol_str::SmolStr;
use std::sync::Arc;

impl UiTree {
    /// Sets the default timeline with the current input origin, or clears it with `None`.
    pub fn set_animation(&mut self, id: NodeId, animation: Option<Animation>) {
        let (source_kind, seat) = self.cue_origin();
        self.set_animation_for_seat(id, animation, source_kind, seat);
    }

    /// Starts or replaces a timeline, retaining the origin for its lifecycle and markers.
    pub fn set_animation_for_seat(
        &mut self,
        id: NodeId,
        animation: Option<Animation>,
        source_kind: ChangeSource,
        seat: SeatId,
    ) {
        self.set_animation_track_for_seat(id, None, animation, source_kind, seat);
    }

    /// Sets or clears one timeline. `None` names the default track.
    /// Later registered tracks win shared channels while they provide a sample.
    /// Replacing an existing track preserves its priority.
    pub fn set_animation_track_for_seat(
        &mut self,
        id: NodeId,
        track: Option<&str>,
        animation: Option<Animation>,
        source_kind: ChangeSource,
        seat: SeatId,
    ) {
        let origin = MotionOrigin::new(self, source_kind, seat);
        self.replace_animation(id, track, animation, origin, false, false);
    }

    /// Starts a one-shot playback in the existing track slot, even for identical keyframes.
    /// With `deferred`, playback waits for placement with the supplied seat and its generation.
    pub fn restart_animation_track(
        &mut self,
        id: NodeId,
        name: Option<&str>,
        animation: Animation,
        source: ChangeSource,
        seat: SeatId,
        deferred: bool,
    ) {
        let origin = MotionOrigin::new(self, source, seat);
        self.replace_animation(id, name, Some(animation), origin, deferred, true);
    }

    /// Queues an entrance timeline until the overlay's first placement is ready.
    pub fn defer_animation(
        &mut self,
        id: NodeId,
        animation: Animation,
        source_kind: ChangeSource,
        seat: SeatId,
    ) {
        self.defer_animation_track(id, None, animation, source_kind, seat);
    }

    /// Queues one named or default track until the overlay's first placement is ready.
    pub fn defer_animation_track(
        &mut self,
        id: NodeId,
        track: Option<&str>,
        animation: Animation,
        source_kind: ChangeSource,
        seat: SeatId,
    ) {
        let origin = MotionOrigin::new(self, source_kind, seat);
        self.replace_animation(id, track, Some(animation), origin, true, false);
    }

    /// Captures the input that opened a layer with an already queued entrance timeline.
    pub fn set_deferred_animation_origin(
        &mut self,
        id: NodeId,
        source_kind: ChangeSource,
        seat: SeatId,
    ) {
        let origin = MotionOrigin::new(self, source_kind, seat);
        if let Some(player) = self
            .motion
            .nodes
            .get_mut(&id)
            .and_then(|node| node.player.as_mut())
        {
            for slot in &mut player.timelines {
                if let AnimationRegistration::Entrance(entrance) = &mut slot.registration
                    && let Some(pending) = &mut entrance.pending_origin
                {
                    *pending = origin;
                }
            }
        }
    }

    /// Starts the queued entrance and restart timelines at the settled layer position.
    pub fn start_deferred_animation(&mut self, id: NodeId) {
        let Some(occupant) = self.occupant_id(id) else {
            return;
        };
        if self.pseudo_state(id).contains(PseudoState::EXITING)
            || !self
                .motion
                .nodes
                .get(&id)
                .and_then(|node| node.player.as_ref())
                .is_some_and(|player| {
                    player
                        .timelines
                        .iter()
                        .any(AnimationSlot::awaiting_placement)
                })
        {
            return;
        }
        self.with_node_motion(id, |tree, node| {
            let Some(player) = node.player.as_mut() else {
                return;
            };
            let mut budget = tree.frame_marker_budget();
            let live_slide = player.layer_slide_factor();
            for slot in &mut player.timelines {
                if let Some(timeline) = &mut slot.timeline
                    && timeline.awaiting_placement
                {
                    timeline.awaiting_placement = false;
                    timeline.tick(tree, id, 0.0, false, &mut budget);
                    continue;
                }
                let AnimationRegistration::Entrance(entrance) = &mut slot.registration else {
                    continue;
                };
                let Some(origin) = entrance.pending_origin.take() else {
                    continue;
                };
                let resuming = std::mem::take(&mut entrance.resume);
                let slide_from = entrance.slide_from.take();
                let start_slide = if resuming {
                    live_slide.or(slide_from).unwrap_or(0.0)
                } else {
                    slide_from.unwrap_or(1.0)
                };
                let resume_from =
                    resuming.then(|| tree.live_animation_samples(id, &entrance.animation));
                let mut timeline = Timeline::new(
                    Arc::clone(&entrance.animation),
                    origin,
                    resume_from,
                    Some(occupant),
                );
                timeline.slide_range = [start_slide, 0.0];
                timeline.hold_delay = true;
                timeline.tick(tree, id, 0.0, false, &mut budget);
                slot.timeline = Some(timeline);
            }
            tree.restore_frame_marker_budget(budget);
            node.update_player(tree, id);
        });
    }

    fn replace_animation(
        &mut self,
        id: NodeId,
        name: Option<&str>,
        animation: Option<Animation>,
        origin: MotionOrigin,
        deferred: bool,
        restarting: bool,
    ) {
        let Some(occupant) = self.occupant_id(id) else {
            return;
        };
        if self.pseudo_state(id).contains(PseudoState::EXITING) {
            return;
        }
        let animation = animation.filter(Animation::valid);
        if restarting && animation.is_none() {
            return;
        }
        if animation.as_ref().is_some_and(|animation| {
            animation
                .tracks
                .iter()
                .any(|track| self.motion_sample_leased(id, track.property))
        }) {
            return;
        }
        let player = self
            .motion
            .nodes
            .get(&id)
            .and_then(|node| node.player.as_ref());
        let index = player.and_then(|player| player.index(name));
        if index.is_none() && animation.is_none() {
            return;
        }
        self.with_node_motion(id, |tree, node| {
            let player = node.player.get_or_insert_with(Box::default);
            let index = index.unwrap_or_else(|| {
                player.timelines.push(AnimationSlot {
                    name: name.map(SmolStr::new),
                    timeline: None,
                    registration: AnimationRegistration::Ordinary,
                });
                player.timelines.len() - 1
            });
            let live_slide = player.layer_slide_factor();
            let slot = &mut player.timelines[index];
            let entrance = match &slot.registration {
                AnimationRegistration::Entrance(entrance) => Some(entrance),
                _ => None,
            };
            if !restarting
                && !matches!(slot.registration, AnimationRegistration::Restart)
                && let Some(animation) = &animation
            {
                if slot
                    .timeline
                    .as_ref()
                    .is_some_and(|timeline| timeline.animation.as_ref() == animation)
                    && (!deferred || entrance.is_some())
                {
                    return;
                }
                if deferred
                    && entrance.is_some_and(|entrance| {
                        entrance.pending_origin.is_some()
                            && entrance.animation.as_ref() == animation
                    })
                {
                    return;
                }
            }
            let pending_resume = entrance.is_some_and(|entrance| entrance.resume);
            let pending_slide_from = entrance.and_then(|entrance| entrance.slide_from);
            let remember = deferred || entrance.is_some() || tree.layers.is_layer_root(id);
            let interrupted = slot.playing().filter(|timeline| {
                restarting && timeline.has_interruption_sample(tree.reduced_motion())
            });
            let resume_from = animation.as_ref().and_then(|animation| {
                if let Some(previous) = interrupted
                    && !animation.snaps(tree.reduced_motion())
                {
                    let samples = tree.live_animation_samples(id, &previous.animation);
                    return (!samples.is_empty()).then_some(samples);
                }
                (!restarting && pending_resume && !deferred)
                    .then(|| tree.live_animation_samples(id, animation))
            });
            if let Some(timeline) = slot.timeline.take() {
                timeline.cancel(tree, id, None);
            }
            let animation = animation.map(Arc::new);
            slot.registration = match &animation {
                Some(_) if restarting => AnimationRegistration::Restart,
                Some(animation) if remember => AnimationRegistration::Entrance(EntranceAnimation {
                    animation: Arc::clone(animation),
                    pending_origin: deferred.then_some(origin),
                    resume: pending_resume,
                    slide_from: deferred.then_some(pending_slide_from).flatten(),
                }),
                _ => AnimationRegistration::Ordinary,
            };
            if let Some(animation) = animation.filter(|_| restarting || !deferred) {
                let hold_delay = restarting && (deferred || resume_from.is_some());
                let mut timeline = Timeline::new(animation, origin, resume_from, Some(occupant));
                if remember && !restarting && (pending_resume || pending_slide_from.is_some()) {
                    timeline.slide_range = [live_slide.or(pending_slide_from).unwrap_or(1.0), 0.0];
                }
                timeline.awaiting_placement = deferred;
                timeline.hold_delay = hold_delay;
                if !deferred {
                    let mut budget = tree.frame_marker_budget();
                    timeline.tick(tree, id, 0.0, false, &mut budget);
                    tree.restore_frame_marker_budget(budget);
                }
                slot.timeline = Some(timeline);
            }
            node.update_player(tree, id);
        });
    }

    pub(super) fn live_animation_samples(
        &mut self,
        id: NodeId,
        animation: &Animation,
    ) -> ResumeSamples {
        animation
            .tracks
            .iter()
            .filter_map(|track| Some((track.property, self.read_motion(id, track.property)?)))
            .collect()
    }

    fn control_timeline(
        &mut self,
        id: NodeId,
        track: Option<&str>,
        control: impl FnOnce(&mut Timeline),
    ) -> bool {
        let before = self.translation_glide_state(id);
        let now = self.frame_monotonic_ns();
        let painted = self.is_painted(id);
        let Some(node) = self.motion.nodes.get_mut(&id) else {
            return false;
        };
        let Some(player) = &mut node.player else {
            return false;
        };
        let Some(index) = player.index(track) else {
            return false;
        };
        let Some(timeline) = player.timelines[index].playing_mut() else {
            return false;
        };
        control(timeline);
        timeline.anchor_delay(
            (!node.frozen && (!timeline.repeats_forever() || painted)).then_some(now),
        );
        if self.translation_glide_state(id) != before {
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
        true
    }

    /// Holds the current playhead of a running timeline. `None` selects the default track.
    pub fn pause_animation(&mut self, id: NodeId, track: Option<&str>) -> bool {
        self.control_timeline(id, track, |timeline| timeline.paused = true)
    }

    /// Resumes a paused timeline at its current playback rate.
    pub fn resume_animation(&mut self, id: NodeId, track: Option<&str>) -> bool {
        self.control_timeline(id, track, |timeline| timeline.paused = false)
    }

    /// Changes a timeline's rate. Zero holds the playhead and negative rates play backwards.
    pub fn set_animation_playback_rate(
        &mut self,
        id: NodeId,
        track: Option<&str>,
        rate: f32,
    ) -> bool {
        rate.is_finite()
            && self.control_timeline(id, track, |timeline| {
                if rate != 0.0 {
                    timeline.markers.set_direction(
                        timeline.elapsed,
                        &timeline.animation,
                        rate < 0.0,
                    );
                }
                timeline.rate = rate;
            })
    }

    /// Samples a playhead in seconds after its delay, without emitting skipped markers.
    pub fn seek_animation(&mut self, id: NodeId, track: Option<&str>, seconds: f32) -> bool {
        if !seconds.is_finite()
            || !self.control_timeline(id, track, |timeline| {
                timeline.elapsed = f64::from(seconds).clamp(0.0, timeline.animation.total());
                timeline.markers.reposition(
                    timeline.elapsed,
                    &timeline.animation,
                    timeline.rate < 0.0,
                );
            })
        {
            return false;
        }
        self.with_node_motion(id, |tree, node| {
            let Some(player) = node.player.as_mut() else {
                return;
            };
            let Some(index) = player.index(track) else {
                return;
            };
            if let Some(timeline) = &mut player.timelines[index].timeline {
                timeline.update_sample(tree.motion.reduced, false, false);
            }
            node.update_player(tree, id);
        });
        true
    }

    pub(crate) fn close_layer_animation(&mut self, id: NodeId, surface: NodeId) {
        if !self.motion.nodes.contains_key(&id) {
            return;
        }
        let origin = MotionOrigin::new(self, ChangeSource::Programmatic, SeatId::PRIMARY);
        self.with_node_motion(id, |tree, node| {
            if let Some(player) = &mut node.player {
                for slot in &mut player.timelines {
                    if let AnimationRegistration::Entrance(entrance) = &mut slot.registration {
                        entrance.pending_origin = Some(origin);
                        entrance.resume = false;
                        entrance.slide_from = None;
                    }
                    if let Some(timeline) = slot.timeline.take() {
                        timeline.cancel(tree, id, Some(surface));
                    }
                }
                for exit in player.exits.drain(..) {
                    if !exit.settled && exit.rate >= 0.0 {
                        exit.cancel(tree, id, Some(surface));
                    }
                }
            }
            node.exit_phase = None;
            node.update_player(tree, id);
        });
        self.set_pseudo_state(id, PseudoState::ENDING | PseudoState::EXITING, false);
    }

    /// Suspends finite timelines registered before an initially-closed layer was parked,
    /// arming them as deferred entrances for the layer's first settled placement.
    /// Already-started timelines are cancelled through the normal `Timeline::cancel` path
    /// while preserving their original `MotionOrigin`.
    pub(crate) fn park_layer_animation(&mut self, id: NodeId) {
        if !self.motion.nodes.contains_key(&id) {
            return;
        }
        let default_origin = MotionOrigin::new(self, ChangeSource::Programmatic, SeatId::PRIMARY);
        self.with_node_motion(id, |tree, node| {
            if let Some(player) = &mut node.player {
                for slot in &mut player.timelines {
                    match &mut slot.registration {
                        AnimationRegistration::Entrance(entrance) => {
                            let preserved_origin = slot
                                .timeline
                                .as_ref()
                                .map(|timeline| timeline.origin)
                                .or(entrance.pending_origin)
                                .unwrap_or(default_origin);
                            entrance.pending_origin = Some(preserved_origin);
                            entrance.resume = false;
                            entrance.slide_from = None;
                            if let Some(timeline) = slot.timeline.take() {
                                timeline.cancel(tree, id, None);
                            }
                        }
                        AnimationRegistration::Ordinary => {
                            if slot
                                .timeline
                                .as_ref()
                                .is_some_and(|timeline| !timeline.repeats_forever())
                                && let Some(timeline) = slot.timeline.take()
                            {
                                let animation = Arc::clone(&timeline.animation);
                                let preserved_origin = timeline.origin;
                                timeline.cancel(tree, id, None);
                                slot.registration =
                                    AnimationRegistration::Entrance(EntranceAnimation {
                                        animation,
                                        pending_origin: Some(preserved_origin),
                                        resume: false,
                                        slide_from: None,
                                    });
                            }
                        }
                        AnimationRegistration::Restart => {}
                    }
                }
            }
            node.update_player(tree, id);
        });
    }

    /// Reports whether an exit or timeline remains active, including paused or delayed playback.
    pub fn animation_running(&self, id: NodeId) -> bool {
        self.motion.nodes.get(&id).is_some_and(|node| {
            node.exit_phase.is_some()
                || node
                    .player
                    .as_ref()
                    .is_some_and(|player| player.has_timeline())
        })
    }
}
