//! Retained state shared by the motion scheduler, property writers and exit lifecycle.

use super::marker::{MarkerBudget, MarkerCursor};
use super::material::MaterialPlayback;
use super::{Animation, CurveTrack, MotionProperty, TransitionSpec, flip};
use crate::tree::NodeCapabilities as Caps;
use crate::{ChangeSource, ClockDomain, DirtyFlags, NodeId, OccupantId, SeatId, UiTree};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

#[path = "../../layout/scroll/wheel_clock.rs"]
mod wheel_clock;

pub(super) type Sample = [f32; 4];
pub(super) type ResumeSamples = Box<[(MotionProperty, Sample)]>;

#[derive(Debug)]
pub(super) struct TransitionTrack {
    pub(super) occupant: OccupantId,
    pub(super) property: MotionProperty,
    pub(super) spec: TransitionSpec,
    pub(super) running: Option<CurveTrack>,
    pub(super) from_starting_tick: Option<u64>,
    pub(super) remove_shadow_on_end: bool,
    pub(super) retained_for_reopen: bool,
    pub(super) temporary: bool,
}

#[derive(Debug)]
pub(super) struct Timeline {
    pub(super) animation: Arc<Animation>,
    pub(super) elapsed: f64,
    pub(super) sampled: Option<(f32, bool)>,
    pub(super) markers: MarkerCursor,
    pub(super) occupant: Option<OccupantId>,
    pub(super) resume_from: Option<ResumeSamples>,
    pub(super) origin: MotionOrigin,
    pub(super) started: bool,
    pub(super) settled: bool,
    pub(super) rate: f32,
    pub(super) paused: bool,
    pub(super) hold_delay: bool,
    pub(super) awaiting_placement: bool,
    pub(super) delay_deadline: Option<u64>,
    pub(super) slide_range: [f32; 2],
}

#[derive(Debug, Clone, Copy)]
pub(super) struct MotionOrigin {
    pub(super) source: ChangeSource,
    pub(super) seat: SeatId,
    pub(super) seat_generation: u64,
}

#[derive(Debug)]
pub(super) struct EntranceAnimation {
    pub(super) animation: Arc<Animation>,
    pub(super) pending_origin: Option<MotionOrigin>,
    pub(super) resume: bool,
    pub(super) slide_from: Option<f32>,
}

#[derive(Debug)]
pub(super) enum AnimationRegistration {
    Ordinary,
    Entrance(EntranceAnimation),
    Restart,
}

#[derive(Debug)]
pub(super) struct AnimationSlot {
    pub(super) name: Option<SmolStr>,
    pub(super) timeline: Option<Timeline>,
    pub(super) registration: AnimationRegistration,
}

#[derive(Debug)]
pub(super) struct AnimatedChannel {
    pub(super) property: MotionProperty,
    pub(super) base: Sample,
    pub(super) next: Option<Sample>,
}

#[derive(Debug, Default)]
pub(super) struct ComposedAnimation {
    pub(super) tracks: SmallVec<[AnimatedChannel; 4]>,
}

#[derive(Debug)]
pub(super) struct MotionOverride {
    pub(super) property: MotionProperty,
    pub(super) sample: Option<Sample>,
    pub(super) lease: Option<NonZeroU64>,
}

#[derive(Debug, Default)]
pub(super) struct AnimationPlayer {
    pub(super) timelines: SmallVec<[AnimationSlot; 1]>,
    pub(super) exits: Vec<Timeline>,
    pub(super) marker_next: usize,
    pub(super) manual: SmallVec<[MotionOverride; 4]>,
    pub(super) animation: ComposedAnimation,
    pub(super) sampled: Option<()>,
    pub(super) base_shadow_absent: [bool; 2],
    pub(super) material: Option<Box<MaterialPlayback>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExitPhase {
    AwaitingStyles,
    Animating,
}

#[derive(Debug)]
pub(super) struct ExitRegistration {
    pub(super) name: Option<SmolStr>,
    pub(super) animation: Arc<Animation>,
}

#[derive(Debug, Default)]
pub(super) struct NodeMotion {
    pub(super) transitions: SmallVec<[TransitionTrack; 2]>,
    pub(super) player: Option<Box<AnimationPlayer>>,
    pub(super) exit: Option<Box<SmallVec<[ExitRegistration; 1]>>>,
    pub(super) exit_phase: Option<ExitPhase>,
    pub(super) exit_transition: bool,
    pub(super) transitions_suspended: bool,
    pub(super) frozen: bool,
    pub(super) clock: ClockDomain,
}

#[derive(Debug, Default)]
pub(crate) struct MotionState {
    pub(super) reduced: bool,
    pub(super) preference_revision: u64,
    pub(super) nodes: FxHashMap<NodeId, NodeMotion>,
    pub(super) active: BTreeSet<NodeId>,
    pub(super) frame_epoch: Option<u64>,
    pub(super) catch_up_epoch: Option<u64>,
    pub(super) frame_ns: Option<u64>,
    pub(crate) wheel_clock: wheel_clock::WheelClock,
    pub(super) catching_up: bool,
    pub(super) marker_budget: Option<MarkerBudget>,
    pub(super) pending_exits: std::collections::VecDeque<super::marker::PendingExit>,
    pub(super) tick_count: u64,
    pub(super) elapsed: [Duration; 2],
    pub(super) frame_start: [Duration; 2],
    pub(super) real_dt: f32,
    pub(super) invisible_exits: Vec<NodeId>,
    pub(super) exit_ancestors: FxHashMap<NodeId, ExitAncestor>,
    pub(super) exit_blockers: FxHashSet<NodeId>,
    pub(super) exit_walk: Vec<NodeId>,
    pub(crate) transition_epochs: FxHashMap<NodeId, u64>,
    pub(super) marker_after: Option<NodeId>,
    pub(super) starting: BTreeSet<NodeId>,
    pub(crate) text_effect_time: Duration,
    pub(crate) flips: flip::LayoutTransitions,
    pub(crate) glide_starts: FxHashMap<NodeId, crate::spatial::GlideStart>,
    pub(super) appearance_snap_scopes: FxHashSet<crate::runtime::ThemeScopeId>,
    pub(super) appearance_snap_surfaces: FxHashSet<NodeId>,
    pub(super) appearance_snap_subtrees: FxHashSet<NodeId>,
    pub(super) reveal_snap_surfaces: FxHashSet<NodeId>,
    pub(super) reveal_snap_subtrees: FxHashSet<NodeId>,
    pub(super) reconciliation_depth: u32,
    pub(super) settle_active_scratch: Vec<NodeId>,
    pub(super) settle_prop_scratch: Vec<MotionProperty>,
    pub(super) settle_target_scratch: Vec<(NodeId, MotionProperty, Sample, bool)>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ExitAncestor {
    pub(super) opacity: Option<f32>,
    pub(super) active: bool,
}

impl MotionState {
    #[cfg(debug_assertions)]
    pub(crate) fn retired(&self, id: NodeId) -> bool {
        !self.nodes.contains_key(&id)
            && !self.active.contains(&id)
            && !self.starting.contains(&id)
            && !self.glide_starts.contains_key(&id)
            && !self.transition_epochs.contains_key(&id)
            && !self.appearance_snap_surfaces.contains(&id)
            && !self.appearance_snap_subtrees.contains(&id)
            && !self.reveal_snap_surfaces.contains(&id)
            && !self.reveal_snap_subtrees.contains(&id)
            && self.flips.retired(id)
    }

    pub(super) fn has_snap_barriers(&self) -> bool {
        !self.appearance_snap_scopes.is_empty()
            || !self.appearance_snap_surfaces.is_empty()
            || !self.appearance_snap_subtrees.is_empty()
            || !self.reveal_snap_surfaces.is_empty()
            || !self.reveal_snap_subtrees.is_empty()
    }

    pub(super) fn clear_reconciliation_snap_barriers(&mut self) {
        self.appearance_snap_scopes.clear();
        self.appearance_snap_surfaces.clear();
        self.appearance_snap_subtrees.clear();
        self.reveal_snap_subtrees.clear();
    }

    pub(super) fn clear_snap_barriers(&mut self) {
        self.clear_reconciliation_snap_barriers();
        self.reveal_snap_surfaces.clear();
    }

    pub(super) fn prune_idle(&mut self, id: NodeId) {
        let Some(node) = self.nodes.get_mut(&id) else {
            return;
        };
        if node.player.as_ref().is_some_and(|player| player.empty()) {
            node.player = None;
        }
        if node.running() {
            self.active.insert(id);
        } else {
            self.active.remove(&id);
            if node.is_empty() {
                self.nodes.remove(&id);
            }
        }
    }
}

impl NodeMotion {
    pub(super) fn has_lease(&self, property: MotionProperty) -> bool {
        self.player.as_ref().is_some_and(|player| {
            player
                .manual
                .iter()
                .any(|entry| entry.lease.is_some() && entry.property.overlaps(property))
        })
    }

    pub(super) fn has_writer(&self, property: MotionProperty) -> bool {
        let writes = |animation: &Animation| {
            animation
                .tracks
                .iter()
                .any(|track| track.property.overlaps(property))
        };
        self.transitions.iter().any(|track| track.property.overlaps(property))
            || self.exit.as_deref().is_some_and(|slots| slots.iter().any(|slot| writes(&slot.animation)))
            || self.player.as_ref().is_some_and(|player| {
                player.manual.iter().any(|entry| entry.property.overlaps(property))
                    || player.exits.iter().any(|exit| writes(&exit.animation))
                    || player.timelines.iter().any(|slot| {
                        slot.timeline.as_ref().is_some_and(|timeline| writes(&timeline.animation))
                            || matches!(&slot.registration, AnimationRegistration::Entrance(entrance)
                                if writes(&entrance.animation))
                    })
            })
    }

    pub(super) fn running(&self) -> bool {
        self.exit_phase.is_some()
            || self.transitions_need_tick()
            || self
                .player
                .as_ref()
                .is_some_and(|player| player.has_timeline())
    }

    pub(super) fn exit_needs_frame(&self) -> bool {
        self.exit_phase == Some(ExitPhase::AwaitingStyles)
            || self.exit_phase.is_some()
                && !self.transitions_running()
                && self
                    .player
                    .as_ref()
                    .is_none_or(|player| !player.exit_running())
    }

    pub(super) fn transitions_need_frame(&self) -> bool {
        self.transitions_running() || self.exit_phase.is_none() && self.transitions_need_tick()
    }

    pub(super) fn transitions_running(&self) -> bool {
        self.transitions.iter().any(|track| track.running.is_some())
    }

    fn transitions_need_tick(&self) -> bool {
        self.transitions
            .iter()
            .any(|track| track.running.is_some() || track.retained_for_reopen)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.player.is_none()
            && self.transitions.is_empty()
            && self.exit.is_none()
            && self.exit_phase.is_none()
            && !self.exit_transition
            && !self.transitions_suspended
            && !self.frozen
            && self.clock == ClockDomain::Real
    }

    pub(super) fn update_player(&mut self, tree: &mut UiTree, id: NodeId) -> bool {
        let changed = self
            .player
            .as_mut()
            .is_some_and(|player| player.compose(tree, id, &self.transitions));
        if self.player.as_ref().is_some_and(|player| player.empty()) {
            self.player = None;
        }
        changed
    }

    pub(super) fn settle_exit(&mut self, occupant: Option<OccupantId>) {
        self.exit_phase = None;
        for track in &mut self.transitions {
            track.retained_for_reopen = false;
            if let Some(occupant) = occupant {
                track.occupant = occupant;
            }
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct TranslationGlideState {
    endpoints: Option<[[u32; 2]; 2]>,
    glide: Option<([u32; 3], [u32; 4])>,
}

impl UiTree {
    // Layout publication resamples the current playhead without ticking time,
    // firing markers or changing the registration of a shared animation.
    pub(crate) fn refresh_relative_keyframes(&mut self, id: NodeId) {
        let Some(player) = self
            .motion
            .nodes
            .get(&id)
            .and_then(|node| node.player.as_ref())
        else {
            return;
        };
        let needs_sample = player.timelines.iter().any(|slot| {
            slot.timeline
                .as_ref()
                .is_some_and(|t| t.animation.has_relative_translation())
                || matches!(&slot.registration, AnimationRegistration::Entrance(e)
                    if e.pending_origin.is_some() && e.animation.has_relative_translation())
        }) || player
            .exits
            .iter()
            .any(|t| t.animation.has_relative_translation());
        if needs_sample {
            self.with_node_motion(id, |tree, node| node.update_player(tree, id));
        }
    }

    pub(crate) fn has_translation_motion(&self) -> bool {
        self.motion
            .active
            .iter()
            .any(|&id| self.translation_motion_endpoints(id).is_some())
    }

    pub(crate) fn interrupts_translation(&self, id: NodeId, target: [Option<f32>; 2]) -> bool {
        let Some(node) = self.motion.nodes.get(&id) else {
            return false;
        };
        [MotionProperty::TranslateX, MotionProperty::TranslateY]
            .into_iter()
            .zip(target)
            .any(|(property, target)| {
                target.is_some_and(|target| {
                    node.player
                        .as_ref()
                        .is_none_or(|player| !player.owns(property))
                        && node.transitions.iter().any(|transition| {
                            transition.property == property
                                && transition
                                    .running
                                    .is_some_and(|track| track.target()[0] != target)
                        })
                })
            })
    }

    pub(crate) fn translation_motion_endpoints(&self, id: NodeId) -> Option<[[f32; 2]; 2]> {
        let node = self.motion.nodes.get(&id)?;
        let mut endpoints = [[0.0; 2]; 2];
        let mut moving = false;
        let current = self.transform(id).unwrap_or_default().translate;
        for (axis, property) in [MotionProperty::TranslateX, MotionProperty::TranslateY]
            .into_iter()
            .enumerate()
        {
            let poses =
                if let Some(player) = node.player.as_ref().filter(|player| player.owns(property)) {
                    player.translation_endpoints(
                        property,
                        super::keyframe::SampleBounds::for_node(self, id),
                    )
                } else {
                    node.transitions
                        .iter()
                        .find(|track| track.property == property)
                        .and_then(|track| track.running)
                        .map(|track| [track.start().position[0], track.target()[0]])
                };
            if let Some([start, rest]) = poses {
                endpoints[0][axis] = start - current[axis];
                endpoints[1][axis] = rest - current[axis];
                moving = true;
            }
        }
        moving.then_some(endpoints)
    }

    pub(super) fn translation_glide_state(&self, id: NodeId) -> TranslationGlideState {
        TranslationGlideState {
            endpoints: self
                .translation_motion_endpoints(id)
                .map(|[start, rest]| [start.map(f32::to_bits), rest.map(f32::to_bits)]),
            glide: self
                .motion
                .glide_starts
                .get(&id)
                .copied()
                .map(crate::spatial::GlideStart::bits),
        }
    }

    pub(super) fn with_node_motion<T>(
        &mut self,
        id: NodeId,
        run: impl FnOnce(&mut Self, &mut NodeMotion) -> T,
    ) -> T {
        let before = self.translation_glide_state(id);
        let mut node = self.motion.nodes.remove(&id).unwrap_or_default();
        self.motion.active.remove(&id);
        let result = run(self, &mut node);
        if !node.is_empty() {
            self.note(id, Caps::MOTION);
            if node.running() {
                self.motion.active.insert(id);
            }
            self.motion.nodes.insert(id, node);
        }
        if self.translation_glide_state(id) != before {
            self.mark_dirty(id, DirtyFlags::PAINT);
        }
        result
    }
}
