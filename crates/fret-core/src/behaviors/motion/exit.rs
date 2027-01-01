//! Exit registration, reversal and early retirement of invisible branches.

use super::state::{
    AnimationRegistration, ExitAncestor, ExitPhase, ExitRegistration, MotionOrigin, NodeMotion,
    Timeline,
};
use super::{Animation, AnimationIterations, CurveTrack, MotionProperty};
use crate::tree::NodeCapabilities as Caps;
use crate::{ChangeSource, EventKind, NodeId, PseudoState, SeatId, UiTree};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::behaviors) enum ExitStart {
    NotStarted,
    Running,
    SettledSynchronously,
}

impl UiTree {
    /// Returns the stamp used to correlate this node's exit with its completion.
    pub fn transition_epoch(&self, id: NodeId) -> Option<u64> {
        self.motion.transition_epochs.get(&id).copied()
    }

    /// Whether an evicted timeline still owns terminal markers for this occupant.
    /// Keep its logical route alive until delivery or explicit reversal.
    #[doc(hidden)]
    pub fn has_pending_exit_markers(&self, id: NodeId) -> bool {
        self.motion
            .pending_exits
            .iter()
            .any(|entry| entry.owner.node == id && entry.owner.is_live_in(self))
    }

    pub(crate) fn invalidate_exit(&mut self, id: NodeId) {
        self.motion
            .pending_exits
            .retain(|entry| entry.owner.node != id);
        if let Some(epoch) = self.motion.transition_epochs.remove(&id) {
            self.invalidate_transition_completions(id, epoch);
        }
    }

    pub(super) fn complete_exit_animation(&mut self, id: NodeId, origin: MotionOrigin) {
        if origin.is_current(self)
            && let Some(epoch) = self.transition_epoch(id)
        {
            self.trigger_transition_completion(
                id,
                &EventKind::AnimationEnd,
                origin.source,
                origin.seat,
                epoch,
            );
        }
    }

    /// Whether any node currently has motion or exit state registered on the tree.
    #[doc(hidden)]
    pub fn has_registered_exits(&self) -> bool {
        !self.motion.nodes.is_empty()
    }

    /// Whether a structural removal can retain this branch for paint.
    #[doc(hidden)]
    pub fn can_retain_exit(&self, id: NodeId) -> bool {
        self.motion
            .nodes
            .get(&id)
            .is_some_and(|node| node.exit.is_some() || node.exit_transition)
    }

    /// Registers the default finite exit timeline without starting it.
    pub fn set_exit_animation(&mut self, id: NodeId, animation: Option<Arc<Animation>>) {
        self.set_exit_animation_slot(id, None, animation);
    }

    /// Sets or clears a named finite timeline for future exits. Later registered
    /// slots have priority on shared properties. Replacing a slot preserves its priority.
    pub fn set_named_exit_animation(
        &mut self,
        id: NodeId,
        name: &str,
        animation: Option<Arc<Animation>>,
    ) {
        self.set_exit_animation_slot(id, Some(name), animation);
    }

    /// Clears all registered exit timelines. An exit already in progress can finish.
    pub fn clear_exit_animations(&mut self, id: NodeId) {
        if let Some(node) = self.motion.nodes.get_mut(&id) {
            node.exit = None;
            self.motion.prune_idle(id);
        }
    }

    fn set_exit_animation_slot(
        &mut self,
        id: NodeId,
        name: Option<&str>,
        animation: Option<Arc<Animation>>,
    ) {
        if self.kind(id).is_none()
            || animation.as_ref().is_some_and(|animation| {
                animation
                    .tracks
                    .iter()
                    .any(|track| self.motion_sample_leased(id, track.property))
            })
        {
            return;
        }
        let valid = animation.filter(|animation| {
            animation.valid() && animation.iterations != AnimationIterations::Infinite
        });
        if let Some(animation) = valid {
            self.note(id, Caps::MOTION);
            let slots = self
                .motion
                .nodes
                .entry(id)
                .or_default()
                .exit
                .get_or_insert_with(Box::default);
            if let Some(slot) = slots.iter_mut().find(|slot| slot.name.as_deref() == name) {
                slot.animation = animation;
            } else {
                slots.push(ExitRegistration {
                    name: name.map(SmolStr::new),
                    animation,
                });
            }
        } else if let Some(node) = self.motion.nodes.get_mut(&id)
            && let Some(slots) = &mut node.exit
        {
            slots.retain(|slot| slot.name.as_deref() != name);
            if slots.is_empty() {
                node.exit = None;
            }
            self.motion.prune_idle(id);
        }
    }

    /// Registers a node that can retain itself while `:ending` styles start paint transitions.
    /// Call [`Self::finish_exit_transition`] after resolving those styles.
    pub fn set_exit_transition(&mut self, id: NodeId, enabled: bool) {
        if self.kind(id).is_none() || !enabled && !self.motion.nodes.contains_key(&id) {
            return;
        }
        self.note(id, Caps::MOTION);
        self.motion.nodes.entry(id).or_default().exit_transition = enabled;
        self.motion.prune_idle(id);
    }

    /// Releases the initial exit hold after resolving `:ending` styles.
    /// Running transitions and exit timelines continue to retain the node until they settle.
    pub fn finish_exit_transition(&mut self, id: NodeId) {
        if let Some(node) = self.motion.nodes.get_mut(&id)
            && node.exit_phase == Some(ExitPhase::AwaitingStyles)
        {
            node.exit_phase = Some(ExitPhase::Animating);
        }
    }

    /// Runs the configured exit, returning true while the node must be retained for paint.
    #[must_use]
    pub fn start_exit(&mut self, id: NodeId) -> bool {
        let (source_kind, seat) = self.cue_origin();
        self.start_exit_for_seat(id, source_kind, seat)
    }

    /// Starts the configured exit with explicit input provenance. Returns `true` while
    /// the node must remain mounted for exit paint.
    #[must_use]
    pub fn start_exit_for_seat(
        &mut self,
        id: NodeId,
        source_kind: ChangeSource,
        seat: SeatId,
    ) -> bool {
        self.start_exit_with(id, source_kind, seat, false) == ExitStart::Running
    }

    /// Starts a branch exit. Even synchronous completion stays stamped until the owner removes it.
    #[must_use]
    pub fn start_branch_exit(&mut self, id: NodeId) -> bool {
        let (source, seat) = self.cue_origin();
        self.start_exit_with(id, source, seat, true) == ExitStart::Running
    }

    pub(in crate::behaviors) fn start_exit_with(
        &mut self,
        id: NodeId,
        source_kind: ChangeSource,
        seat: SeatId,
        branch: bool,
    ) -> ExitStart {
        let Some(owner) = self.occupant_id(id) else {
            return ExitStart::NotStarted;
        };
        if self.pseudo_state(id).contains(PseudoState::EXITING) {
            return if self.animation_running(id) {
                ExitStart::Running
            } else {
                ExitStart::SettledSynchronously
            };
        }
        if !self.can_start_exit_motion(id) {
            return ExitStart::NotStarted;
        }
        self.settle_layer_exit_edits(id);
        if !owner.is_live_in(self) {
            return ExitStart::NotStarted;
        }
        let flags = PseudoState::ENDING | PseudoState::EXITING;
        self.with_cue_origin((source_kind, seat), |tree| {
            tree.set_pseudo_state(id, flags, true)
        });
        if !owner.is_live_in(self) {
            return ExitStart::SettledSynchronously;
        }
        // NodeExiting may have given the only snapshot slot to an anchored
        // layer. No epoch was installed for this branch, so its caller cannot
        // reap it as a completed exit. Roll back the provisional presentation.
        if !self.exit_admission_current(id) {
            self.set_pseudo_state(id, flags, false);
            return ExitStart::SettledSynchronously;
        }
        if self.start_exit_motion(id, source_kind, seat) {
            return ExitStart::Running;
        }
        if !branch && owner.is_live_in(self) {
            self.set_pseudo_state(id, flags, false);
        }
        ExitStart::SettledSynchronously
    }

    pub(crate) fn can_start_exit_motion(&self, id: NodeId) -> bool {
        self.motion
            .nodes
            .get(&id)
            .is_some_and(|node| node.exit.is_some() || self.waits_for_exit_styles(node))
    }

    fn waits_for_exit_styles(&self, node: &NodeMotion) -> bool {
        node.exit_transition && !self.motion.reduced && !node.transitions_suspended
    }

    pub(in crate::behaviors) fn start_exit_motion(
        &mut self,
        id: NodeId,
        source_kind: ChangeSource,
        seat: SeatId,
    ) -> bool {
        // EXITING dispatch admits dependent layers before any playhead may start.
        if !self.exit_admission_current(id) {
            return false;
        }
        if self
            .motion
            .nodes
            .get(&id)
            .is_some_and(|node| node.exit_phase.is_some())
        {
            return true;
        }
        let Some(owner) = self.occupant_id(id) else {
            return false;
        };
        self.invalidate_exit(id);
        self.note(id, Caps::EXIT);
        let epoch = crate::tree::next_identity();
        self.motion.transition_epochs.insert(id, epoch);
        if self.motion.starting.remove(&id) {
            self.set_pseudo_state(id, PseudoState::STARTING, false);
            if !owner.is_live_in(self)
                || self.transition_epoch(id) != Some(epoch)
                || !self.exit_admission_current(id)
            {
                return false;
            }
        }
        let origin = MotionOrigin::new(self, source_kind, seat);
        let running = self.with_node_motion(id, |tree, node| {
            let waits_for_styles = tree.waits_for_exit_styles(node);
            for track in &mut node.transitions {
                track.retained_for_reopen = track.running.is_some();
            }
            if let Some(slots) = &node.exit {
                let from_live = tree.layers.contains(id)
                    || node
                        .player
                        .as_ref()
                        .is_some_and(|player| !player.animation.tracks.is_empty());
                let player = node.player.get_or_insert_with(Box::default);
                let live_slide = player.layer_slide_factor().unwrap_or(0.0);
                player.exits.clear();
                player.exits.extend(slots.iter().map(|slot| {
                    let resume_from =
                        from_live.then(|| tree.live_animation_samples(id, &slot.animation));
                    let mut timeline =
                        Timeline::new(Arc::clone(&slot.animation), origin, resume_from, None);
                    timeline.slide_range = [live_slide, 0.5];
                    timeline
                }));
                let mut budget = tree.frame_marker_budget();
                player.tick_exits(tree, id, 0.0, &mut budget);
                tree.restore_frame_marker_budget(budget);
                if !waits_for_styles && !player.exit_running() {
                    player.exits.clear();
                }
            } else if let Some(player) = &mut node.player {
                player.exits.clear();
            }
            if let Some(player) = &mut node.player {
                for slot in &mut player.timelines {
                    if let Some(timeline) = slot.timeline.take() {
                        timeline.cancel(tree, id, None);
                    }
                }
            }
            node.exit_phase = if waits_for_styles {
                Some(ExitPhase::AwaitingStyles)
            } else if node
                .player
                .as_ref()
                .is_some_and(|player| player.exit_running())
            {
                Some(ExitPhase::Animating)
            } else {
                None
            };
            node.update_player(tree, id);
            node.exit_phase.is_some()
        });
        if running
            && (self.exit_disabled() || self.reduced_motion() && !self.is_exiting_snapshot(id))
        {
            self.fast_forward_exit_motion(id);
            return false;
        }
        running
    }

    pub(crate) fn fast_forward_exit_motion(&mut self, id: NodeId) {
        if !self
            .motion
            .nodes
            .get(&id)
            .is_some_and(|node| node.exit_phase.is_some())
        {
            return;
        }
        self.with_node_motion(id, |tree, node| {
            tree.tick_node_transitions(id, node, 0.0, true);
            if let Some(player) = &mut node.player {
                let mut budget = tree.frame_marker_budget();
                let remaining = player
                    .exits
                    .iter()
                    .filter(|play| !play.settled)
                    .map(|play| play.animation.total() - play.elapsed)
                    .fold(0.0_f64, f64::max);
                player.tick_exits(tree, id, (remaining as f32).next_up(), &mut budget);
                tree.restore_frame_marker_budget(budget);
                // A saturated marker budget must not keep a retired lease alive.
                if let Some(origin) = player
                    .exits
                    .iter()
                    .find(|exit| !exit.settled)
                    .map(|exit| exit.origin)
                {
                    for exit in player.exits.iter_mut().filter(|play| !play.settled) {
                        if exit.origin.is_current(tree)
                            && let Some(owner) = tree.occupant_id(id)
                            && let Some(epoch) = tree.transition_epoch(id)
                        {
                            tree.motion
                                .pending_exits
                                .push_back(super::marker::PendingExit {
                                    owner,
                                    epoch,
                                    origin: exit.origin,
                                    animation: Arc::clone(&exit.animation),
                                    cursor: exit.markers.clone(),
                                });
                        }
                        exit.elapsed = exit.animation.total();
                        exit.settled = true;
                        exit.update_sample(false, true, true);
                    }
                    tree.complete_exit_animation(id, origin);
                }
            }
            node.settle_exit(tree.occupant_id(id));
            node.update_player(tree, id);
        });
        if self.layers.contains(id) {
            self.finish_layer_exit(id);
        }
    }

    /// Cancels an exit and attempts to reopen a retiring layer. Closes a layer whose
    /// presentation can no longer be reopened.
    pub fn cancel_exit(&mut self, id: NodeId) {
        self.retire_exit_ticket(id);
        if self.pseudo_state(id).contains(PseudoState::EXITING)
            && let Some(opening) = self.retained_opening_id(id)
        {
            if self.reopen_presentation(opening).is_err() {
                let _ = self.close_layer(id);
            }
        } else {
            self.reverse_exit(id);
        }
    }

    /// Clears a settled branch exit before an in-tree slot is recycled.
    pub fn clear_completed_exit(&mut self, id: NodeId) {
        if self.finish_branch_exit(id).is_none() {
            return;
        }
        self.with_node_motion(id, |tree, node| {
            if let Some(player) = &mut node.player {
                player.exits.clear();
            }
            node.update_player(tree, id);
        });
        self.set_pseudo_state(id, PseudoState::ENDING | PseudoState::EXITING, false);
    }

    pub(in crate::behaviors) fn reverse_exit(&mut self, id: NodeId) {
        self.invalidate_exit(id);
        if !self.pseudo_state(id).contains(PseudoState::EXITING) {
            return;
        }
        let retained_layer = self.layers.contains(id);
        let (source, seat) = self.cue_origin();
        let origin = MotionOrigin::new(self, source, seat);
        self.with_node_motion(id, |tree, node| {
            node.exit_phase = None;
            if let Some(occupant) = tree.occupant_id(id) {
                for track in &mut node.transitions {
                    if track.occupant != occupant {
                        track.retire(occupant);
                    }
                }
                node.transitions
                    .retain(|track| !track.temporary || track.running.is_some());
            }
            if let Some(player) = &mut node.player {
                let live_slide = player.layer_slide_factor().unwrap_or(0.0);
                let resume = player.exits.iter().any(|exit| exit.sampled.is_some());
                if !player.exits.is_empty() && retained_layer {
                    for slot in &mut player.timelines {
                        if let AnimationRegistration::Entrance(entrance) = &mut slot.registration {
                            entrance.pending_origin.get_or_insert(origin);
                            entrance.resume = resume && entrance.animation.delay == 0.0;
                            entrance.slide_from = Some(live_slide);
                        }
                    }
                }
                player.exits.retain_mut(|exit| {
                    if !exit.settled {
                        exit.cancel(tree, id, None);
                    }
                    let Some((at, _)) = exit.sampled else {
                        return false;
                    };
                    let eased_now = exit
                        .animation
                        .curve
                        .sample_with_duration(at, exit.animation.duration)
                        .clamp(0.0, 1.0);
                    exit.slide_range = if eased_now > 1e-5 {
                        [0.0, live_slide / eased_now]
                    } else {
                        [0.0, 0.0]
                    };
                    exit.settled = false;
                    exit.rate = -1.0;
                    exit.markers.reposition(exit.elapsed, &exit.animation, true);
                    true
                });
            }
            node.update_player(tree, id);
        });
        self.set_pseudo_state(id, PseudoState::ENDING | PseudoState::EXITING, false);
    }

    pub(super) fn retire_invisible_exits(
        &mut self,
        candidates: &mut Vec<NodeId>,
        finished_layers: &mut SmallVec<[NodeId; 2]>,
    ) -> bool {
        if candidates.is_empty() {
            return false;
        }
        let mut ancestors = std::mem::take(&mut self.motion.exit_ancestors);
        let mut walk = std::mem::take(&mut self.motion.exit_walk);
        candidates.retain(|&id| {
            let context = self.exit_ancestor_context(id, &mut ancestors, &mut walk);
            let Some(opacity) = context.opacity else {
                return false;
            };
            if context.active || self.styles.flags[id].opacity * opacity >= Self::EXIT_ALPHA_FLOOR {
                return false;
            }
            let node = &self.motion.nodes[&id];
            if let Some(track) = node.exit_opacity_transition() {
                let ceiling = f64::from(Self::EXIT_ALPHA_FLOOR) / f64::from(opacity);
                track.scalar_tail_below(ceiling)
            } else {
                node.player
                    .as_ref()
                    .and_then(|player| player.invisible_exit_origin(opacity))
                    .is_some()
            }
        });

        let mut blocked = std::mem::take(&mut self.motion.exit_blockers);
        let mut changed = false;
        if !candidates.is_empty() {
            // A lexical ancestor needs to be marked once, regardless of how many
            // active tracks or separately presented layers it contains.
            let independent = self
                .motion
                .active
                .iter()
                .copied()
                .chain(self.layers.paint_order().map(|layer| layer.root));
            for node in self
                .motion
                .flips
                .active_nodes()
                .map(Some)
                .chain(independent.map(|node| self.parent(node)))
            {
                for ancestor in std::iter::successors(node, |&node| self.parent(node)) {
                    if !blocked.insert(ancestor) {
                        break;
                    }
                }
            }
            for id in candidates.drain(..) {
                if blocked.contains(&id) || !self.exit_subtree_respects_alpha(id, &mut walk) {
                    continue;
                }
                let opacity = self
                    .route_parent(id)
                    .and_then(|parent| ancestors.get(&parent)?.opacity)
                    .unwrap_or(1.0);
                if self.retire_invisible_exit(id, opacity) {
                    if self.layers.contains(id) {
                        finished_layers.push(id);
                    }
                    changed = true;
                }
            }
        }
        blocked.clear();
        ancestors.clear();
        self.motion.exit_blockers = blocked;
        self.motion.exit_ancestors = ancestors;
        self.motion.exit_walk = walk;
        changed
    }

    fn exit_ancestor_context(
        &self,
        id: NodeId,
        cache: &mut FxHashMap<NodeId, ExitAncestor>,
        walk: &mut Vec<NodeId>,
    ) -> ExitAncestor {
        let mut context = ExitAncestor {
            opacity: Some(1.0),
            active: false,
        };
        for ancestor in self.ancestors(id).skip(1) {
            if let Some(&known) = cache.get(&ancestor) {
                context = known;
                break;
            }
            walk.push(ancestor);
        }
        for ancestor in walk.drain(..).rev() {
            context.opacity = context
                .opacity
                .zip(self.exit_alpha_factor(ancestor))
                .map(|(a, b)| a * b);
            context.active |= self
                .motion
                .nodes
                .get(&ancestor)
                .is_some_and(NodeMotion::running);
            cache.insert(ancestor, context);
        }
        context
    }

    fn retire_invisible_exit(&mut self, id: NodeId, ancestor_opacity: f32) -> bool {
        self.with_node_motion(id, |tree, node| {
            if let Some(target) = node
                .transitions
                .iter_mut()
                .find_map(|track| track.running.take())
                .map(CurveTrack::target)
            {
                tree.apply_motion(id, MotionProperty::Opacity, target, false);
                if let Some(epoch) = tree.transition_epoch(id) {
                    tree.trigger_transition_completion(
                        id,
                        &EventKind::TransitionEnd,
                        ChangeSource::Programmatic,
                        tree.event_seat(),
                        epoch,
                    );
                }
            } else {
                let Some(player) = node.player.as_mut() else {
                    return false;
                };
                let Some(origin) = player.invisible_exit_origin(ancestor_opacity) else {
                    return false;
                };
                for exit in &mut player.exits {
                    exit.settled = true;
                }
                tree.complete_exit_animation(id, origin);
                if tree.layers.contains(id) {
                    player.exits.clear();
                    node.update_player(tree, id);
                }
            }
            node.settle_exit(tree.occupant_id(id));
            true
        })
    }
}
