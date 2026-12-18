use fret_render::Rect;
use rustc_hash::FxHashMap;

use super::{MotionProperty, TransitionSpec, curve::CurveTrack, spring::Epsilon, valid_duration};
use crate::{
    ChangeSource, ClockDomain, DirtyFlags, EventKind, FlipMode, NodeId, OccupantEpoch,
    SharedElementKey, UiTree, WakeDemand, WakeReason, spatial::FlipProjection,
};

const MAX_SHARED_ELEMENT_DEPARTURES: usize = 256;
const SHARED_ELEMENT_DEPARTURE_TTL: u64 = 2;

#[derive(Debug, Default)]
pub(crate) struct LayoutTransitions {
    specs: FxHashMap<NodeId, (TransitionSpec, FlipMode)>,
    tracks: FxHashMap<NodeId, Flip>,
    shared_elements: FxHashMap<NodeId, SharedElementKey>,
    departures: SharedElementDepartures,
    shared_arrivals: FxHashMap<NodeId, SharedElementSample>,
    shared_arrival_revision: u64,
    changed_scratch: Vec<NodeId>,
    completed_scratch: Vec<(NodeId, OccupantEpoch)>,
}

#[derive(Debug, Clone, Copy)]
struct SharedElementSample {
    surface_bounds: Rect,
    velocity: Option<[f32; 4]>,
}

#[derive(Debug, Clone, Copy)]
struct SharedElementDeparture {
    node: NodeId,
    hidden: bool,
    sample: SharedElementSample,
    captured_tick: u64,
    sequence: u64,
}

#[derive(Debug, Default)]
struct SharedElementDepartures {
    entries: FxHashMap<(NodeId, SharedElementKey), SharedElementDeparture>,
    sequence: u64,
}

impl SharedElementDepartures {
    fn insert(
        &mut self,
        key: (NodeId, SharedElementKey),
        node: NodeId,
        hidden: bool,
        sample: SharedElementSample,
        captured_tick: u64,
    ) {
        self.sequence = self.sequence.wrapping_add(1);
        if self.entries.len() == MAX_SHARED_ELEMENT_DEPARTURES
            && !self.entries.contains_key(&key)
            && let Some((&oldest, _)) = self
                .entries
                .iter()
                .max_by_key(|(_, departure)| self.sequence.wrapping_sub(departure.sequence))
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            SharedElementDeparture {
                node,
                hidden,
                sample,
                captured_tick,
                sequence: self.sequence,
            },
        );
    }
}

fn rect_sample(bounds: Rect) -> [f32; 4] {
    [bounds.x, bounds.y, bounds.width, bounds.height]
}

fn positive_bounds(bounds: Rect) -> bool {
    bounds.width > 0.0 && bounds.height > 0.0 && rect_sample(bounds).into_iter().all(f32::is_finite)
}

/// A FLIP sample in the layout parent's coordinates, before inherited transforms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlipState {
    /// Sampled border box in the layout parent's logical coordinates.
    pub bounds: Rect,
    /// Velocity of x, y, width, and height in logical pixels per second.
    pub velocity: [f32; 4],
}

#[derive(Debug, Clone, Copy)]
struct Flip {
    occupant: OccupantEpoch,
    track: CurveTrack,
    mode: FlipMode,
}

impl Flip {
    fn project(self, layout: Rect, [x, y, width, height]: [f32; 4]) -> FlipProjection {
        let [rest_x, rest_y, _, _] = self.track.target();
        FlipProjection {
            bounds: Rect::new(
                layout.x + (x - rest_x),
                layout.y + (y - rest_y),
                width.max(0.0),
                height.max(0.0),
            ),
            mode: self.mode,
        }
    }
}

impl LayoutTransitions {
    pub(super) fn remove(&mut self, id: NodeId) {
        self.specs.remove(&id);
        self.tracks.remove(&id);
        self.shared_elements.remove(&id);
        self.shared_arrivals.remove(&id);
    }

    pub(super) fn expire_shared_element_departures(&mut self, tick: u64) {
        if !self.departures.entries.is_empty() {
            self.departures.entries.retain(|_, departure| {
                tick.wrapping_sub(departure.captured_tick) <= SHARED_ELEMENT_DEPARTURE_TTL
            });
        }
    }

    fn sync_shared_arrival_revision(&mut self, revision: u64) {
        if self.shared_arrival_revision != revision {
            self.shared_arrivals.clear();
            self.shared_arrival_revision = revision;
        }
    }

    pub(crate) fn running(&self) -> bool {
        !self.tracks.is_empty()
    }

    pub(crate) fn contains(&self, id: NodeId) -> bool {
        self.tracks.contains_key(&id)
    }

    pub(super) fn active_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.tracks.keys().copied()
    }

    pub(crate) fn projection(&self, id: NodeId, bounds: Rect) -> Option<FlipProjection> {
        let flip = self.live_projection(id, bounds)?;
        Some(flip.project(bounds, flip.track.sample().position))
    }

    pub(crate) fn endpoints(&self, id: NodeId, bounds: Rect) -> Option<[FlipProjection; 2]> {
        let flip = self.live_projection(id, bounds)?;
        Some(
            [flip.track.start().position, flip.track.target()]
                .map(|pose| flip.project(bounds, pose)),
        )
    }

    fn live_projection(&self, id: NodeId, bounds: Rect) -> Option<Flip> {
        (bounds.width > 0.0 && bounds.height > 0.0).then(|| self.tracks.get(&id).copied())?
    }
}

impl UiTree {
    /// Reads the displayed border box and velocity contributed by an active FLIP.
    pub fn flip_state(&self, id: NodeId) -> Option<FlipState> {
        let sample = self.motion.flips.tracks.get(&id)?.track.sample();
        let [x, y, width, height] = sample.position;
        Some(FlipState {
            bounds: Rect::new(x, y, width.max(0.0), height.max(0.0)),
            velocity: sample.velocity,
        })
    }

    /// Counts accepted Core animation ticks, including zero-delta ticks.
    pub fn animation_tick_count(&self) -> u64 {
        self.motion.tick_count
    }

    /// The most recent explicit frame epoch accepted by the animation clock.
    pub fn animation_frame_epoch(&self) -> Option<u64> {
        self.motion.frame_epoch
    }

    pub(crate) fn any_surface_motion(
        &self,
        root: NodeId,
        now: u64,
        mut accepts: impl FnMut(WakeReason, Option<NodeId>, WakeDemand) -> bool,
    ) -> bool {
        use WakeDemand::ContinuousFrame;
        let on_surface = |id| self.is_presented_on(root, id);
        self.motion
            .starting
            .iter()
            .copied()
            .any(|id| on_surface(id) && accepts(WakeReason::Entrance, Some(id), ContinuousFrame))
            || self.motion.flips.tracks.iter().any(|(&id, flip)| {
                self.occupant_epoch(id) == Some(flip.occupant)
                    && on_surface(id)
                    && accepts(WakeReason::Flip, Some(id), ContinuousFrame)
            })
            || self.motion.active.iter().copied().any(|id| {
                let node = &self.motion.nodes[&id];
                on_surface(id)
                    && !node.frozen
                    && (node.exit_needs_frame()
                        && accepts(WakeReason::Exit, Some(id), ContinuousFrame)
                        || node.transitions_need_frame()
                            && accepts(WakeReason::Transition, Some(id), ContinuousFrame)
                        || node.player.as_ref().is_some_and(|player| {
                            player.waking_timelines(self, id).any(|(timeline, exit)| {
                                let reason = if exit {
                                    WakeReason::Exit
                                } else {
                                    WakeReason::Animation
                                };
                                accepts(reason, Some(id), timeline.wake(self, node.clock, now))
                            })
                        }))
            })
            || self.text_selection_scroll_active(root)
                && accepts(
                    WakeReason::TextSelectionScroll,
                    self.focused(),
                    ContinuousFrame,
                )
            || self.scroll_motion.running_on(root, on_surface)
                && accepts(WakeReason::Scroll, None, ContinuousFrame)
            || self.has_surface_pointer_work(root)
                && accepts(WakeReason::PointerWork, None, ContinuousFrame)
            || !self.reduced_motion()
                && self.text_effect_nodes.iter().copied().any(|id| {
                    on_surface(id)
                        && self.text_effect_visible(id, true)
                        && accepts(WakeReason::TextEffect, Some(id), ContinuousFrame)
                })
    }

    /// Animates subsequent layout changes, redrawing each sampled border box.
    pub fn set_layout_transition(&mut self, id: NodeId, spec: Option<TransitionSpec>) {
        self.set_layout_transition_with_mode(id, spec, FlipMode::Redraw);
    }

    /// Chooses the paint policy for subsequent layout transitions.
    pub fn set_layout_transition_with_mode(
        &mut self,
        id: NodeId,
        spec: Option<TransitionSpec>,
        mode: FlipMode,
    ) {
        if self.kind(id).is_none() {
            return;
        }
        if let Some(spec) = spec.filter(|spec| valid_duration(spec.duration)) {
            self.motion.flips.specs.insert(id, (spec, mode));
        } else {
            self.motion.flips.specs.remove(&id);
            self.retire_flip_occupant(id);
        }
    }

    /// Assigns or clears a shared-element key. Replacing a live key captures its departure.
    pub fn set_shared_element_key(&mut self, id: NodeId, key: Option<SharedElementKey>) {
        if self.shared_element_key(id) == key || self.kind(id).is_none() {
            return;
        }
        self.capture_shared_element_departure(id);
        self.motion.flips.shared_arrivals.remove(&id);
        if let Some(key) = key {
            self.motion.flips.shared_elements.insert(id, key);
        } else {
            self.motion.flips.shared_elements.remove(&id);
        }
    }

    /// Returns the node's assigned shared-element key.
    pub fn shared_element_key(&self, id: NodeId) -> Option<SharedElementKey> {
        self.motion.flips.shared_elements.get(&id).copied()
    }

    /// Assigns a shared-element key and the timing and paint mode for incoming layout transitions.
    pub fn set_shared_element_transition(
        &mut self,
        id: NodeId,
        key: SharedElementKey,
        spec: TransitionSpec,
        mode: FlipMode,
    ) {
        self.set_shared_element_key(id, Some(key));
        self.set_layout_transition_with_mode(id, Some(spec), mode);
    }

    /// Captures the keyed node's current border box in surface layout coordinates.
    /// The snapshot includes active FLIP geometry and velocity and stays eligible for the next
    /// two animation ticks.
    /// Returns `true` when a visible box with finite coordinates and positive size was captured.
    pub fn capture_shared_element_departure(&mut self, id: NodeId) -> bool {
        let Some(key) = self.shared_element_key(id) else {
            return false;
        };
        self.is_painted(id) && self.record_shared_element_departure(id, key, false)
    }

    /// Discards pending shared-element handoffs across all surfaces.
    pub fn clear_shared_element_departures(&mut self) {
        self.motion.flips.departures.entries.clear();
    }

    fn shared_element_sample(&self, id: NodeId) -> Option<SharedElementSample> {
        let bounds = self.bounds(id).filter(|&bounds| positive_bounds(bounds))?;
        let flip = self
            .motion
            .flips
            .tracks
            .get(&id)
            .copied()
            .filter(|flip| self.occupant_epoch(id) == Some(flip.occupant));
        let (surface_bounds, velocity) = flip.map_or((bounds, None), |flip| {
            let sample = flip.track.sample();
            // The layout-parent origin translates the live rectangle. Its FLIP tangent
            // is already in logical pixels per second on the same axes.
            (
                flip.project(bounds, sample.position).bounds,
                Some(sample.velocity),
            )
        });
        positive_bounds(surface_bounds).then_some(SharedElementSample {
            surface_bounds,
            velocity,
        })
    }

    fn record_shared_element_departure(
        &mut self,
        id: NodeId,
        key: SharedElementKey,
        hidden: bool,
    ) -> bool {
        let Some(sample) = self.shared_element_sample(id) else {
            return false;
        };
        let surface = self.layout_surface_root(id);
        self.motion.flips.departures.insert(
            (surface, key),
            id,
            hidden,
            sample,
            self.motion.tick_count,
        );
        true
    }

    pub(crate) fn capture_removed_shared_elements(&mut self, roots: &[NodeId]) {
        let mut departures = std::mem::take(&mut self.motion.flips.departures);
        let removed = |id| roots.iter().any(|&root| self.is_lexically_within(id, root));
        departures
            .entries
            .retain(|&(surface, _), _| !removed(surface));
        for (&id, &key) in &self.motion.flips.shared_elements {
            if removed(id) && self.is_painted(id) {
                let surface = self.layout_surface_root(id);
                if !removed(surface)
                    && let Some(sample) = self.shared_element_sample(id)
                {
                    departures.insert((surface, key), id, false, sample, self.motion.tick_count);
                }
            }
        }
        self.motion.flips.departures = departures;
    }

    pub(crate) fn hide_shared_elements_in(&mut self, root: NodeId) {
        let elements = std::mem::take(&mut self.motion.flips.shared_elements);
        for (&id, &key) in &elements {
            // The style has already hidden the root, but its last layout box is still live.
            if self.surface_ancestors(id).any(|ancestor| ancestor == root)
                && self
                    .surface_ancestors(id)
                    .all(|ancestor| ancestor == root || self.eligibility(ancestor).is_painted())
            {
                self.record_shared_element_departure(id, key, true);
                self.retire_flip_occupant(id);
            }
        }
        self.motion.flips.shared_elements = elements;
    }

    pub(crate) fn capture_collapsing_shared_element(&mut self, id: NodeId, bounds: Rect) {
        if let Some(key) = self.shared_element_key(id)
            && !positive_bounds(bounds)
            && self.is_painted(id)
        {
            self.record_shared_element_departure(id, key, true);
        }
    }

    pub(crate) fn layout_shared_element_arrival(
        &mut self,
        id: NodeId,
        previous: Rect,
        bounds: Rect,
    ) -> bool {
        if self.motion.flips.departures.entries.is_empty() {
            return false;
        }
        let Some(key) = self.shared_element_key(id) else {
            return false;
        };
        let Some(&(spec, mode)) = self.motion.flips.specs.get(&id) else {
            return false;
        };
        if !positive_bounds(bounds) {
            return false;
        }
        let departure_key = (self.layout_surface_root(id), key);
        let Some(departure) = self.motion.flips.departures.entries.get(&departure_key) else {
            return false;
        };
        if departure.node == id && !departure.hidden && positive_bounds(previous) {
            return false;
        }
        let sample = departure.sample;
        self.motion.flips.departures.entries.remove(&departure_key);
        if self.reduced_motion() {
            self.retire_flip_occupant(id);
        } else {
            self.motion.glide_starts.remove(&id);
            self.start_shared_element_flip(id, spec, mode, sample, bounds);
            let revision = self.settled_layout_revision();
            self.motion.flips.sync_shared_arrival_revision(revision);
            self.motion.flips.shared_arrivals.insert(id, sample);
        }
        true
    }

    pub(crate) fn rebase_shared_element_arrivals(&mut self, ancestor: NodeId) {
        if self.motion.flips.shared_arrivals.is_empty() {
            return;
        }
        // Layout can publish a new child's box before its parent publishes its origin.
        let revision = self.settled_layout_revision();
        self.motion.flips.sync_shared_arrival_revision(revision);
        let arrivals = std::mem::take(&mut self.motion.flips.shared_arrivals);
        for (&id, &sample) in &arrivals {
            if std::iter::successors(self.layout_parent(id), |&node| self.layout_parent(node))
                .any(|node| node == ancestor)
                && let Some(&(spec, mode)) = self.motion.flips.specs.get(&id)
                && let Some(bounds) = self.local_bounds(id)
            {
                self.start_shared_element_flip(id, spec, mode, sample, bounds);
            }
        }
        self.motion.flips.shared_arrivals = arrivals;
    }

    fn start_shared_element_flip(
        &mut self,
        id: NodeId,
        spec: TransitionSpec,
        mode: FlipMode,
        sample: SharedElementSample,
        bounds: Rect,
    ) {
        let Some(occupant) = self.occupant_epoch(id) else {
            return;
        };
        let from = rect_sample(self.relative_bounds(id, sample.surface_bounds));
        let target = rect_sample(bounds);
        let track = if from.into_iter().all(f32::is_finite) {
            // Every channel of a layout rectangle uses the pixel convergence tolerance.
            CurveTrack::segment(
                MotionProperty::TranslateX,
                spec,
                from,
                target,
                sample.velocity,
            )
        } else {
            None
        };
        self.install_flip(id, occupant, mode, track);
    }

    pub(crate) fn retire_flip_occupant(&mut self, id: NodeId) {
        self.motion.flips.shared_arrivals.remove(&id);
        if self.motion.flips.tracks.remove(&id).is_some() {
            self.invalidate_flip(id);
        }
    }

    pub(crate) fn retire_subtree_flips(&mut self, roots: &[NodeId]) {
        let mut retired = std::mem::take(&mut self.motion.flips.changed_scratch);
        retired.extend(
            self.motion
                .flips
                .tracks
                .keys()
                .copied()
                .filter(|&id| roots.iter().any(|&root| self.is_within(id, root))),
        );
        for id in retired.drain(..) {
            self.retire_flip_occupant(id);
        }
        self.motion.flips.changed_scratch = retired;
    }

    pub(crate) fn layout_transition_changed(&mut self, id: NodeId, previous: Rect, bounds: Rect) {
        let Some(&(spec, mode)) = self.motion.flips.specs.get(&id) else {
            return;
        };
        let Some(occupant) = self.occupant_epoch(id) else {
            return;
        };
        if self.reduced_motion()
            || previous.width <= 0.0
            || previous.height <= 0.0
            || bounds.width <= 0.0
            || bounds.height <= 0.0
        {
            self.retire_flip_occupant(id);
            return;
        }
        let prior = self
            .motion
            .flips
            .tracks
            .get(&id)
            .filter(|flip| flip.occupant == occupant)
            .map(|flip| flip.track);
        let from = prior.map_or(rect_sample(previous), |track| track.sample().position);
        let target = rect_sample(bounds);
        let track = if from.into_iter().chain(target).all(f32::is_finite) {
            CurveTrack::new(spec, from, target, prior, Epsilon::PIXELS)
        } else {
            None
        };
        self.install_flip(id, occupant, mode, track);
    }

    fn install_flip(
        &mut self,
        id: NodeId,
        occupant: OccupantEpoch,
        mode: FlipMode,
        track: Option<CurveTrack>,
    ) {
        if let Some(track) = track {
            self.motion.flips.tracks.insert(
                id,
                Flip {
                    occupant,
                    track,
                    mode,
                },
            );
            self.invalidate_flip(id);
        } else if self.motion.flips.tracks.remove(&id).is_some() {
            self.invalidate_flip(id);
        }
    }

    pub(super) fn tick_layout_transitions(&mut self, deltas: [f32; 2]) -> bool {
        self.motion.flips.shared_arrivals.clear();
        let reduced = self.reduced_motion();
        let mut changed = std::mem::take(&mut self.motion.flips.changed_scratch);
        let mut completed = std::mem::take(&mut self.motion.flips.completed_scratch);
        let nodes = &self.motion.nodes;
        self.motion.flips.tracks.retain(|&id, flip| {
            let clock = nodes.get(&id).map_or(ClockDomain::Real, |node| node.clock);
            let offset = flip.track.sample().position;
            if reduced || !flip.track.advance(deltas[clock.index()]) {
                completed.push((id, flip.occupant));
                false
            } else {
                if flip.track.sample().position != offset {
                    changed.push(id);
                }
                true
            }
        });
        let busy = self.motion.flips.running() || !completed.is_empty();
        for id in changed.drain(..).chain(completed.iter().map(|&(id, _)| id)) {
            self.invalidate_flip(id);
        }
        for (id, occupant) in completed.drain(..) {
            if self.occupant_epoch(id) == Some(occupant) {
                let _ = self.trigger(id, &EventKind::TransitionEnd, ChangeSource::Programmatic);
            }
        }
        self.motion.flips.changed_scratch = changed;
        self.motion.flips.completed_scratch = completed;
        busy
    }

    fn invalidate_flip(&mut self, id: NodeId) {
        self.request_placement_refresh(id);
        self.invalidate_affines();
        self.invalidate_pointer_geometry();
        self.mark_semantic_geometry(id);
        self.mark_dirty(id, DirtyFlags::PAINT | DirtyFlags::HIT);
    }
}
