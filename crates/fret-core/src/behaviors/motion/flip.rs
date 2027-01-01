use crate::tree::NodeCapabilities as Caps;
use std::time::Duration;

use fret_render::{Affine2d, Rect};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    Curve, MotionProperty, TransitionSpec, curve::CurveTrack, spring::Epsilon, valid_duration,
};
use crate::{
    ChangeSource, ClockDomain, DirtyFlags, EventKind, FlipMode, NodeId, OccupantEpoch, PseudoState,
    SharedElementKey, Transform2d, UiTree, WakeDemand, WakeReason,
    spatial::{FlipProjection, ProjectionDomain, TransformSpace},
};

const MAX_SHARED_ELEMENT_DEPARTURES: usize = 256;
const SHARED_ELEMENT_DEPARTURE_TTL: u64 = 2;

#[derive(Debug, Default)]
pub(crate) struct LayoutTransitions {
    specs: FxHashMap<NodeId, (TransitionSpec, FlipMode)>,
    tracks: FxHashMap<NodeId, Flip>,
    shared_elements: FxHashMap<NodeId, SharedElementBinding>,
    departures: SharedElementDepartures,
    pending_arrivals: FxHashMap<NodeId, bool>,
    exit_generations: FxHashMap<NodeId, u64>,
    next_exit_generation: u64,
    arrival_scratch: Vec<(usize, NodeId, bool)>,
    roots_scratch: FxHashSet<NodeId>,
    changed_scratch: Vec<NodeId>,
    completed_scratch: Vec<(NodeId, OccupantEpoch)>,
}

#[derive(Debug, Clone, Copy)]
struct SharedElementBinding {
    key: SharedElementKey,
    occupant: OccupantEpoch,
    was_painted: bool,
}

#[derive(Debug, Clone, Copy)]
struct SharedElementSample {
    surface_bounds: Rect,
    velocity: Option<[f32; 4]>,
}

#[derive(Debug, Clone, Copy)]
struct DepartureSpec {
    node: NodeId,
    occupant: OccupantEpoch,
    hidden: bool,
    exit_generation: Option<u64>,
    sample: SharedElementSample,
    captured_tick: u64,
}

#[derive(Debug, Clone, Copy)]
struct SharedElementDeparture {
    node: NodeId,
    occupant: OccupantEpoch,
    hidden: bool,
    exit_generation: Option<u64>,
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
    fn insert(&mut self, key: (NodeId, SharedElementKey), spec: DepartureSpec) {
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
                node: spec.node,
                occupant: spec.occupant,
                hidden: spec.hidden,
                exit_generation: spec.exit_generation,
                sample: spec.sample,
                captured_tick: spec.captured_tick,
                sequence: self.sequence,
            },
        );
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ReparentingFlip {
    flip: Flip,
    sample: Option<SharedElementSample>,
}

fn rect_sample(bounds: Rect) -> [f32; 4] {
    [bounds.x, bounds.y, bounds.width, bounds.height]
}

fn positive_bounds(bounds: Rect) -> bool {
    bounds.width > 0.0 && bounds.height > 0.0 && rect_sample(bounds).into_iter().all(f32::is_finite)
}

fn shared_spring_velocity(
    spec: TransitionSpec,
    from: [f32; 4],
    target: [f32; 4],
    velocity: [f32; 4],
) -> [f32; 4] {
    let Curve::Spring { response, damping } = spec.curve else {
        return velocity;
    };
    if damping < 1.0 {
        return velocity;
    }
    let damping = f64::from(damping);
    let frequency = std::f64::consts::TAU / f64::from(response).max(0.0001);
    let fast_decay = frequency * (damping + (damping * damping - 1.0).sqrt());
    // Preserve the live rectangle. Carry as much of the incoming velocity as
    // the new target permits without drifting away or crossing it.
    std::array::from_fn(|axis| {
        let limit = (f64::from(target[axis]) - f64::from(from[axis])) * fast_decay;
        f64::from(velocity[axis]).clamp(limit.min(0.0), limit.max(0.0)) as f32
    })
}

fn map_axis_aligned_rect(affine: Affine2d, rect: Rect) -> Option<Rect> {
    let [a, _, _, d, e, f] = affine.to_cols_array();
    let (x, width) = if a >= 0.0 {
        (a * rect.x + e, a * rect.width)
    } else {
        (a * (rect.x + rect.width) + e, -a * rect.width)
    };
    let (y, height) = if d >= 0.0 {
        (d * rect.y + f, d * rect.height)
    } else {
        (d * (rect.y + rect.height) + f, -d * rect.height)
    };
    let mapped = Rect::new(x, y, width, height);
    positive_bounds(mapped).then_some(mapped)
}

fn map_axis_aligned_velocity(affine: Affine2d, [vx, vy, vw, vh]: [f32; 4]) -> Option<[f32; 4]> {
    let [a, _, _, d, _, _] = affine.to_cols_array();
    let (mvx, mvw) = if a >= 0.0 {
        (a * vx, a * vw)
    } else {
        (a * (vx + vw), -a * vw)
    };
    let (mvy, mvh) = if d >= 0.0 {
        (d * vy, d * vh)
    } else {
        (d * (vy + vh), -d * vh)
    };
    let mapped = [mvx, mvy, mvw, mvh];
    mapped.into_iter().all(f32::is_finite).then_some(mapped)
}

fn own_transform_scales(transform: Transform2d) -> Option<[f32; 2]> {
    if !transform.is_affine() {
        return None;
    }
    let affine = TransformSpace::Affine(transform.affine(Rect::new(0.0, 0.0, 1.0, 1.0)))
        .axis_aligned_affine()?;
    let [sx, _, _, sy, _, _] = affine.to_cols_array();
    Some([sx, sy])
}

fn own_axis_factor(scale: f32, origin: f32) -> f32 {
    if scale >= 0.0 {
        origin * (1.0 - scale)
    } else {
        origin + scale * (1.0 - origin)
    }
}

fn map_own_transform_forward(
    transform: Transform2d,
    rect: Rect,
    vel: [f32; 4],
) -> Option<(Rect, [f32; 4])> {
    let [sx, sy] = own_transform_scales(transform)?;
    let fx = own_axis_factor(sx, transform.origin[0]);
    let fy = own_axis_factor(sy, transform.origin[1]);
    let out_rect = Rect::new(
        rect.x + rect.width * fx + transform.translate[0],
        rect.y + rect.height * fy + transform.translate[1],
        sx.abs() * rect.width,
        sy.abs() * rect.height,
    );
    let out_vel = [
        vel[0] + vel[2] * fx,
        vel[1] + vel[3] * fy,
        sx.abs() * vel[2],
        sy.abs() * vel[3],
    ];
    (positive_bounds(out_rect) && out_vel.into_iter().all(f32::is_finite))
        .then_some((out_rect, out_vel))
}

fn map_own_transform_inverse_rect(transform: Transform2d, rect: Rect) -> Option<Rect> {
    let [sx, sy] = own_transform_scales(transform)?;
    let fx = own_axis_factor(sx, transform.origin[0]);
    let fy = own_axis_factor(sy, transform.origin[1]);
    let width = rect.width / sx.abs();
    let height = rect.height / sy.abs();
    let out = Rect::new(
        rect.x - transform.translate[0] - width * fx,
        rect.y - transform.translate[1] - height * fy,
        width,
        height,
    );
    positive_bounds(out).then_some(out)
}

fn map_own_transform_inverse_velocity(transform: Transform2d, vel: [f32; 4]) -> Option<[f32; 4]> {
    let [sx, sy] = own_transform_scales(transform)?;
    let fx = own_axis_factor(sx, transform.origin[0]);
    let fy = own_axis_factor(sy, transform.origin[1]);
    let vw = vel[2] / sx.abs();
    let vh = vel[3] / sy.abs();
    let out = [vel[0] - vw * fx, vel[1] - vh * fy, vw, vh];
    out.into_iter().all(f32::is_finite).then_some(out)
}

/// A FLIP sample in the layout parent's coordinates, before inherited transforms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlipState {
    pub(crate) bounds: Rect,
    pub(crate) velocity: [f32; 4],
}

impl FlipState {
    /// Captures the current rectangle and its edge velocities.
    pub const fn new(bounds: Rect, velocity: [f32; 4]) -> Self {
        Self { bounds, velocity }
    }

    /// Sampled border box in the layout parent's logical coordinates.
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Velocity of x, y, width, and height in logical pixels per second.
    pub const fn velocity(&self) -> [f32; 4] {
        self.velocity
    }
}

/// Caller-ticked FLIP for a decorative box measured by a controller.
#[derive(Debug, Default)]
pub struct PaintFlip {
    target: Option<Rect>,
    track: Option<CurveTrack>,
    spec: Option<TransitionSpec>,
}

impl PaintFlip {
    /// Explicit timing retargets from the live sample, including deadline changes.
    /// Without it, translations follow immediately and size changes rebase a running tween or spring.
    pub fn update(&mut self, target: Rect, spec: Option<TransitionSpec>) {
        let Some(previous) = self.target.replace(target) else {
            return;
        };
        let resized = previous.width != target.width || previous.height != target.height;
        let timing = spec.or_else(|| {
            let track = self.track.filter(|_| resized)?;
            track.remaining_tween().or_else(|| {
                self.spec
                    .filter(|saved| matches!(saved.curve, Curve::Spring { .. }))
            })
        });
        if let Some(spec) = timing
            && (previous != target || self.running())
        {
            let from = self.sample(previous);
            let from_sample = rect_sample(from);
            let target_sample = rect_sample(target);
            let incoming = self.track.map(|track| {
                let vel = track.sample().velocity;
                if matches!(spec.curve, Curve::Spring { damping, .. } if damping >= 1.0) {
                    shared_spring_velocity(spec, from_sample, target_sample, vel)
                } else {
                    vel
                }
            });
            self.spec = Some(spec);
            self.track = (valid_duration(spec.duration) && positive_bounds(target))
                .then(|| {
                    CurveTrack::segment(
                        MotionProperty::TranslateX,
                        spec,
                        from_sample,
                        target_sample,
                        incoming,
                    )
                })
                .flatten();
        }
    }

    /// Advances the current flight by the time supplied by the controller's clock.
    pub fn advance(&mut self, elapsed: Duration) {
        if let Some(track) = &mut self.track
            && !track.advance(elapsed.as_secs_f32())
        {
            self.settle();
        }
    }

    /// Completes the flight at the current target.
    pub fn settle(&mut self) {
        self.track = None;
        self.spec = None;
    }

    /// Returns whether a flight still needs time samples.
    pub fn running(&self) -> bool {
        self.track.is_some()
    }

    /// Projects the measured box in paint space, using the same scale policy as layout FLIP.
    pub fn publish(&mut self, tree: &mut UiTree, id: NodeId, layout: Rect) {
        if tree.motion.flips.specs.contains_key(&id) {
            self.settle();
            tree.set_paint_transform(id, None);
            return;
        }
        if tree.reduced_motion() {
            self.settle();
        }
        let transform = self
            .target
            .filter(|_| positive_bounds(layout))
            .map(|target| {
                let sample = self.sample(target).translated([-layout.x, -layout.y]);
                FlipProjection {
                    bounds: sample,
                    mode: FlipMode::Scale,
                }
                .affine(Rect::new(0.0, 0.0, layout.width, layout.height), true)
            });
        tree.set_paint_transform(id, transform);
    }

    fn sample(&self, bounds: Rect) -> Rect {
        let Some(track) = self.track else {
            return bounds;
        };
        let [delta_x, delta_y, delta_width, delta_height] =
            std::array::from_fn(|axis| track.sample().position[axis] - track.target()[axis]);
        Rect::new(
            bounds.x + delta_x,
            bounds.y + delta_y,
            (bounds.width + delta_width).max(0.0),
            (bounds.height + delta_height).max(0.0),
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct Flip {
    occupant: OccupantEpoch,
    track: CurveTrack,
    spec: TransitionSpec,
    elapsed: f64,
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
    #[cfg(debug_assertions)]
    pub(crate) fn retired(&self, id: NodeId) -> bool {
        !self.specs.contains_key(&id)
            && !self.tracks.contains_key(&id)
            && !self.shared_elements.contains_key(&id)
            && !self.pending_arrivals.contains_key(&id)
            && !self.exit_generations.contains_key(&id)
    }

    pub(super) fn remove(&mut self, id: NodeId) {
        self.specs.remove(&id);
        self.tracks.remove(&id);
        self.shared_elements.remove(&id);
        self.pending_arrivals.remove(&id);
        self.exit_generations.remove(&id);
    }

    pub(super) fn expire_shared_element_departures(&mut self, tick: u64) {
        if !self.departures.entries.is_empty() {
            self.departures.entries.retain(|_, departure| {
                tick.wrapping_sub(departure.captured_tick) <= SHARED_ELEMENT_DEPARTURE_TTL
            });
        }
    }

    pub(crate) fn running(&self) -> bool {
        !self.tracks.is_empty()
    }

    pub(crate) fn has_specs(&self) -> bool {
        !self.specs.is_empty()
    }

    pub(crate) fn spec_count(&self) -> usize {
        self.specs.len()
    }

    pub(crate) fn spec_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.specs.keys().copied()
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

    pub(crate) fn frozen_snapshot(
        &self,
        id: NodeId,
        bounds: Rect,
    ) -> Option<([f32; 2], [f32; 2], FlipMode)> {
        let flip = self.live_projection(id, bounds)?;
        let [x, y, width, height] = flip.track.sample().position;
        let [rest_x, rest_y, _, _] = flip.track.target();
        let offset = [x - rest_x, y - rest_y];
        let size = [width.max(0.0), height.max(0.0)];
        (offset.into_iter().chain(size).all(f32::is_finite) && size[0] > 0.0 && size[1] > 0.0)
            .then_some((offset, size, flip.mode))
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
        self.motion.pending_exits.iter().any(|entry| {
            let id = entry.owner.node;
            (self.interaction_root(id) == root || self.is_within(id, root))
                && accepts(WakeReason::Exit, Some(id), ContinuousFrame)
        }) || self
            .motion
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
            self.note(id, Caps::MOTION);
            let changed = self.motion.flips.specs.insert(id, (spec, mode)).is_none();
            if changed && self.shared_element_key(id).is_some() {
                self.band_geometry_changed(id);
                self.queue_pending_shared_arrival(id, false);
            }
        } else {
            self.motion.flips.specs.remove(&id);
            self.motion.flips.pending_arrivals.remove(&id);
            self.retire_flip_occupant(id);
        }
    }

    /// Assigns or clears a shared-element key. Replacing a live key captures its departure.
    pub fn set_shared_element_key(&mut self, id: NodeId, key: Option<SharedElementKey>) {
        if self.shared_element_key(id) == key || self.kind(id).is_none() {
            return;
        }
        self.band_geometry_changed(id);
        self.capture_shared_element_departure(id);
        self.motion.flips.pending_arrivals.remove(&id);
        if let Some(key) = key
            && let Some(occupant) = self.occupant_epoch(id)
        {
            self.note(id, Caps::MOTION);
            self.motion.flips.shared_elements.insert(
                id,
                SharedElementBinding {
                    key,
                    occupant,
                    was_painted: self.is_painted(id),
                },
            );
            if self.motion.flips.specs.contains_key(&id) {
                self.queue_pending_shared_arrival(id, false);
            }
        } else {
            self.motion.flips.shared_elements.remove(&id);
        }
    }

    /// Returns the node's assigned shared-element key for its current occupant.
    pub fn shared_element_key(&self, id: NodeId) -> Option<SharedElementKey> {
        let binding = self.motion.flips.shared_elements.get(&id)?;
        (self.occupant_epoch(id) == Some(binding.occupant)).then_some(binding.key)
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

    /// Clears layout FLIP, its shared key, and any handoff captured from this node.
    pub fn clear_layout_transition(&mut self, id: NodeId) {
        self.set_layout_transition(id, None);
        self.motion.flips.shared_elements.remove(&id);
        self.motion
            .flips
            .departures
            .entries
            .retain(|_, departure| departure.node != id);
    }

    /// Captures the keyed node's current presented border box in surface coordinates.
    /// The snapshot includes active FLIP geometry and velocity and stays eligible for the next
    /// two animation ticks.
    /// Returns `true` when a visible box with finite coordinates and positive size was captured.
    pub fn capture_shared_element_departure(&mut self, id: NodeId) -> bool {
        let Some(key) = self.shared_element_key(id) else {
            return false;
        };
        let Some(occupant) = self.occupant_epoch(id) else {
            return false;
        };
        self.is_painted(id)
            && !self.is_exiting_snapshot(id)
            && self.record_shared_element_departure(id, key, occupant, false, None)
    }

    /// Discards pending shared-element handoffs across all surfaces.
    pub fn clear_shared_element_departures(&mut self) {
        self.motion.flips.departures.entries.clear();
    }

    fn live_flip_track(&self, id: NodeId) -> Option<Flip> {
        self.motion
            .flips
            .tracks
            .get(&id)
            .copied()
            .filter(|flip| self.occupant_epoch(id) == Some(flip.occupant))
    }

    fn compose_ancestors_surface_velocity(
        &self,
        id: NodeId,
        mut rect: Rect,
        mut vel: [f32; 4],
        mut any_velocity: bool,
    ) -> Option<(bool, [f32; 4])> {
        let own_projection = self.layer_projections.get(id);
        if let Some(transform) = self.presentation_transform(id, own_projection) {
            (rect, vel) = map_own_transform_forward(transform, rect, vel)?;
        }
        let own_sticky = self.sticky_offset(id);
        let own_proj_offset = own_projection.map_or([0.0; 2], |projection| projection.offset);
        rect = rect.translated([
            own_sticky[0] + own_proj_offset[0],
            own_sticky[1] + own_proj_offset[1],
        ]);

        for ancestor in self.ancestors(id).skip(1) {
            let scroll = self.visual_scroll_offset(ancestor);
            if scroll != [0.0; 2] {
                rect = rect.translated([-scroll[0], -scroll[1]]);
            }
            let anc_layout = self.local_bounds(ancestor)?;
            let (anc_displayed, anc_displayed_vel) =
                if let Some(anc_flip) = self.live_flip_track(ancestor) {
                    any_velocity = true;
                    let sample = anc_flip.track.sample();
                    let [ax, ay, aw, ah] = sample.position;
                    let [avx, avy, avw, avh] = sample.velocity;
                    let aw = aw.max(0.0);
                    let ah = ah.max(0.0);
                    if anc_flip.mode == FlipMode::Scale
                        && anc_layout.width > 0.0
                        && anc_layout.height > 0.0
                    {
                        let sx = aw / anc_layout.width;
                        let sy = ah / anc_layout.height;
                        let dsx = avw / anc_layout.width;
                        let dsy = avh / anc_layout.height;
                        vel = [
                            avx + dsx * rect.x + sx * vel[0],
                            avy + dsy * rect.y + sy * vel[1],
                            dsx * rect.width + sx * vel[2],
                            dsy * rect.height + sy * vel[3],
                        ];
                        rect = Rect::new(
                            ax + sx * rect.x,
                            ay + sy * rect.y,
                            sx * rect.width,
                            sy * rect.height,
                        );
                    } else {
                        rect = rect.translated([ax, ay]);
                        vel[0] += avx;
                        vel[1] += avy;
                    }
                    (Rect::new(ax, ay, aw, ah), [avx, avy, avw, avh])
                } else {
                    rect = rect.translated([anc_layout.x, anc_layout.y]);
                    (anc_layout, [0.0; 4])
                };

            let anc_projection = self.layer_projections.get(ancestor);
            if let Some(transform) = self.presentation_transform(ancestor, anc_projection) {
                if !transform.is_affine() {
                    return None;
                }
                let anc_affine = TransformSpace::Affine(transform.affine(anc_displayed))
                    .axis_aligned_affine()?;
                let [a, _, _, d, _, _] = anc_affine.to_cols_array();
                let next_rect = map_axis_aligned_rect(anc_affine, rect)?;
                let mut next_vel = map_axis_aligned_velocity(anc_affine, vel)?;
                if anc_displayed_vel != [0.0; 4] {
                    let pivot_vx =
                        anc_displayed_vel[0] + anc_displayed_vel[2] * transform.origin[0];
                    let pivot_vy =
                        anc_displayed_vel[1] + anc_displayed_vel[3] * transform.origin[1];
                    next_vel[0] += pivot_vx * (1.0 - a);
                    next_vel[1] += pivot_vy * (1.0 - d);
                }
                rect = next_rect;
                vel = next_vel;
            }

            let anc_sticky = self.sticky_offset(ancestor);
            let anc_proj_offset = anc_projection.map_or([0.0; 2], |projection| projection.offset);
            if anc_sticky != [0.0; 2] || anc_proj_offset != [0.0; 2] {
                rect = rect.translated([
                    anc_sticky[0] + anc_proj_offset[0],
                    anc_sticky[1] + anc_proj_offset[1],
                ]);
            }
        }

        let base = self.portal_base_space(self.routed_root(id));
        if base != TransformSpace::IDENTITY {
            let base_affine = base.axis_aligned_affine()?;
            vel = map_axis_aligned_velocity(base_affine, vel)?;
        }

        vel.into_iter()
            .all(f32::is_finite)
            .then_some((any_velocity, vel))
    }

    fn shared_element_sample(&self, id: NodeId) -> Option<SharedElementSample> {
        let local = self
            .local_bounds(id)
            .filter(|&bounds| positive_bounds(bounds))?;
        let (sample, _) = self.projected_surface_box(id, ProjectionDomain::Content, None)?;
        let surface_bounds = sample.space.world.bounds(sample.outer)?;
        if !positive_bounds(surface_bounds) {
            return None;
        }
        let (local_rect, local_vel, has_local_vel) =
            self.live_flip_track(id)
                .map_or((local, [0.0; 4], false), |flip| {
                    let sample = flip.track.sample();
                    let [x, y, width, height] = sample.position;
                    (
                        Rect::new(x, y, width.max(0.0), height.max(0.0)),
                        sample.velocity,
                        true,
                    )
                });
        let velocity = self
            .compose_ancestors_surface_velocity(id, local_rect, local_vel, has_local_vel)
            .and_then(|(moving, vel)| moving.then_some(vel));
        Some(SharedElementSample {
            surface_bounds,
            velocity,
        })
    }

    fn target_local_from_surface(
        &self,
        id: NodeId,
        sample: SharedElementSample,
    ) -> Option<(Rect, Option<[f32; 4]>)> {
        let (_, parent_space) = self.projected_surface_box(id, ProjectionDomain::Content, None)?;
        let layout_origin = self
            .layout_parent(id)
            .and_then(|parent| self.bounds(parent))
            .map_or([0.0; 2], |bounds| [bounds.x, bounds.y]);
        let sticky = self.sticky_offset(id);
        let projection = self.layer_projections.get(id);
        let proj_offset = projection.map_or([0.0; 2], |projection| projection.offset);
        let own_offset = [sticky[0] + proj_offset[0], sticky[1] + proj_offset[1]];
        let after_own = if own_offset == [0.0; 2] {
            parent_space.world
        } else {
            parent_space
                .world
                .compose(TransformSpace::Affine(Affine2d::translation(own_offset)))
        };
        let after_own_affine = after_own.axis_aligned_affine()?;
        let inv_after_own = after_own_affine.inverse(1e-6)?;
        let mut displayed = map_axis_aligned_rect(inv_after_own, sample.surface_bounds)?;
        let own_transform = self.presentation_transform(id, projection);
        if let Some(transform) = own_transform {
            displayed = map_own_transform_inverse_rect(transform, displayed)?;
        }
        let local_from = displayed.translated([-layout_origin[0], -layout_origin[1]]);
        if !positive_bounds(local_from) {
            return None;
        }
        let velocity = sample.velocity.and_then(|surface_vel| {
            let (_, anc_vel) =
                self.compose_ancestors_surface_velocity(id, local_from, [0.0; 4], false)?;
            let residual = std::array::from_fn(|axis| surface_vel[axis] - anc_vel[axis]);
            let mut local_vel = map_axis_aligned_velocity(inv_after_own, residual)?;
            if let Some(transform) = own_transform {
                local_vel = map_own_transform_inverse_velocity(transform, local_vel)?;
            }
            local_vel
                .into_iter()
                .all(f32::is_finite)
                .then_some(local_vel)
        });
        Some((local_from, velocity))
    }

    fn record_shared_element_departure(
        &mut self,
        id: NodeId,
        key: SharedElementKey,
        occupant: OccupantEpoch,
        hidden: bool,
        exit_generation: Option<u64>,
    ) -> bool {
        let Some(sample) = self.shared_element_sample(id) else {
            return false;
        };
        let surface = self.layout_surface_root(id);
        self.motion.flips.departures.insert(
            (surface, key),
            DepartureSpec {
                node: id,
                occupant,
                hidden,
                exit_generation,
                sample,
                captured_tick: self.motion.tick_count,
            },
        );
        true
    }

    fn queue_pending_shared_arrival(&mut self, id: NodeId, from_empty_or_hidden: bool) {
        self.note(id, Caps::MOTION);
        self.motion
            .flips
            .pending_arrivals
            .entry(id)
            .and_modify(|flag| *flag |= from_empty_or_hidden)
            .or_insert(from_empty_or_hidden);
    }

    pub(crate) fn note_shared_element_layout(&mut self, id: NodeId, previous: Rect, bounds: Rect) {
        if self.shared_element_key(id).is_none() || !self.motion.flips.specs.contains_key(&id) {
            return;
        }
        if !positive_bounds(bounds) {
            self.motion.flips.pending_arrivals.remove(&id);
        } else if !positive_bounds(previous) {
            // Positive-to-positive changes retain their own layout FLIP sample.
            self.queue_pending_shared_arrival(id, true);
        }
    }

    pub(crate) fn has_pending_shared_arrivals(&self, includes: impl Fn(NodeId) -> bool) -> bool {
        !self.motion.flips.departures.entries.is_empty()
            && !self.motion.flips.pending_arrivals.is_empty()
            && self
                .motion
                .flips
                .pending_arrivals
                .keys()
                .copied()
                .any(includes)
    }

    pub(crate) fn settle_shared_element_arrivals(
        &mut self,
        includes: impl Fn(&Self, NodeId) -> bool,
    ) {
        if self.motion.flips.pending_arrivals.is_empty() {
            return;
        }
        let mut scratch = std::mem::take(&mut self.motion.flips.arrival_scratch);
        scratch.clear();
        let mut pending = std::mem::take(&mut self.motion.flips.pending_arrivals);
        pending.retain(|&id, &mut from_empty_or_hidden| {
            if includes(self, id) {
                let depth = self.ancestors(id).count();
                scratch.push((depth, id, from_empty_or_hidden));
                false
            } else {
                true
            }
        });
        self.motion.flips.pending_arrivals = pending;
        if !scratch.is_empty() && !self.motion.flips.departures.entries.is_empty() {
            scratch.sort_unstable_by_key(|&(depth, id, appeared)| (!appeared, depth, id));
            for &(_, id, from_empty_or_hidden) in &scratch {
                let _ = self.try_settle_shared_element_arrival(id, from_empty_or_hidden);
            }
        }
        scratch.clear();
        self.motion.flips.arrival_scratch = scratch;
    }

    pub(crate) fn settle_shared_element_arrival_for(&mut self, id: NodeId) {
        if let Some(from_empty_or_hidden) = self.motion.flips.pending_arrivals.remove(&id) {
            let _ = self.try_settle_shared_element_arrival(id, from_empty_or_hidden);
        }
    }

    fn try_settle_shared_element_arrival(
        &mut self,
        id: NodeId,
        from_empty_or_hidden: bool,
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
        let Some(bounds) = self
            .local_bounds(id)
            .filter(|&bounds| positive_bounds(bounds))
        else {
            return false;
        };
        if !self.is_painted(id)
            || self.is_exiting_snapshot(id)
            || self.pseudo_state(id).contains(PseudoState::EXITING)
        {
            return false;
        }
        let departure_key = (self.layout_surface_root(id), key);
        let Some(departure) = self.motion.flips.departures.entries.get(&departure_key) else {
            return false;
        };
        if departure.node == id && !departure.hidden && !from_empty_or_hidden {
            return false;
        }
        let sample = departure.sample;
        self.motion.flips.departures.entries.remove(&departure_key);
        if self.reduced_motion() {
            self.retire_flip_occupant(id);
        } else {
            self.motion.glide_starts.remove(&id);
            self.start_shared_element_flip(id, spec, mode, sample, bounds);
        }
        true
    }

    pub(crate) fn capture_exiting_shared_elements(&mut self, root: NodeId) {
        if self.motion.flips.shared_elements.is_empty() || self.is_exiting_snapshot(root) {
            return;
        }
        self.motion.flips.next_exit_generation = self
            .motion
            .flips
            .next_exit_generation
            .wrapping_add(1)
            .max(1);
        let generation = self.motion.flips.next_exit_generation;
        let mut departures = std::mem::take(&mut self.motion.flips.departures);
        let mut captured = false;
        for (&id, &binding) in &self.motion.flips.shared_elements {
            if self.occupant_epoch(id) == Some(binding.occupant)
                && self.is_lexically_within(id, root)
                && self.is_painted(id)
                && !self.is_exiting_snapshot(id)
            {
                let surface = self.layout_surface_root(id);
                if !self.is_lexically_within(surface, root)
                    && let Some(sample) = self.shared_element_sample(id)
                {
                    departures.insert(
                        (surface, binding.key),
                        DepartureSpec {
                            node: id,
                            occupant: binding.occupant,
                            hidden: false,
                            exit_generation: Some(generation),
                            sample,
                            captured_tick: self.motion.tick_count,
                        },
                    );
                    captured = true;
                }
            }
        }
        self.motion.flips.departures = departures;
        if captured {
            self.note(root, Caps::MOTION);
            self.motion.flips.exit_generations.insert(root, generation);
        }
    }

    pub(crate) fn revoke_exiting_shared_elements(&mut self, root: NodeId) {
        if let Some(generation) = self.motion.flips.exit_generations.remove(&root)
            && !self.motion.flips.departures.entries.is_empty()
        {
            self.motion
                .flips
                .departures
                .entries
                .retain(|_, departure| departure.exit_generation != Some(generation));
        }
    }

    pub(crate) fn capture_removed_shared_elements(&mut self, roots: &[NodeId]) {
        if roots.is_empty()
            || (self.motion.flips.departures.entries.is_empty()
                && self.motion.flips.shared_elements.is_empty())
        {
            return;
        }
        let mut departures = std::mem::take(&mut self.motion.flips.departures);
        let mut root_set = std::mem::take(&mut self.motion.flips.roots_scratch);
        let single = match roots {
            [only] => Some(*only),
            _ => {
                root_set.clear();
                root_set.extend(roots.iter().copied());
                None
            }
        };
        let removed = |id: NodeId| match single {
            Some(root) => self.is_lexically_within(id, root),
            None => std::iter::successors(Some(id), |&node| self.parent(node))
                .any(|node| root_set.contains(&node)),
        };
        departures
            .entries
            .retain(|&(surface, _), _| !removed(surface));
        for (&id, &binding) in &self.motion.flips.shared_elements {
            if self.occupant_epoch(id) == Some(binding.occupant)
                && removed(id)
                && self.is_painted(id)
                && !self.is_exiting_snapshot(id)
            {
                let surface = self.layout_surface_root(id);
                if !removed(surface)
                    && let Some(sample) = self.shared_element_sample(id)
                {
                    departures.insert(
                        (surface, binding.key),
                        DepartureSpec {
                            node: id,
                            occupant: binding.occupant,
                            hidden: false,
                            exit_generation: None,
                            sample,
                            captured_tick: self.motion.tick_count,
                        },
                    );
                }
            }
        }
        root_set.clear();
        self.motion.flips.roots_scratch = root_set;
        self.motion.flips.departures = departures;
    }

    pub(crate) fn sync_shared_element_visibility_in(&mut self, root: NodeId) {
        if self.motion.flips.shared_elements.is_empty() {
            return;
        }
        let mut elements = std::mem::take(&mut self.motion.flips.shared_elements);
        for (&id, binding) in &mut elements {
            if self.occupant_epoch(id) != Some(binding.occupant)
                || !self.surface_ancestors(id).any(|ancestor| ancestor == root)
            {
                continue;
            }
            let painted = self.is_painted(id);
            if binding.was_painted == painted {
                continue;
            }
            binding.was_painted = painted;
            if painted {
                if self.motion.flips.specs.contains_key(&id) {
                    self.queue_pending_shared_arrival(id, true);
                }
            } else {
                self.motion.flips.pending_arrivals.remove(&id);
                if !self.is_exiting_snapshot(id) {
                    self.record_shared_element_departure(
                        id,
                        binding.key,
                        binding.occupant,
                        true,
                        None,
                    );
                }
                self.retire_flip_occupant(id);
            }
        }
        self.motion.flips.shared_elements = elements;
    }

    pub(crate) fn refresh_shared_element_painted_in(&mut self, root: NodeId) {
        if self.motion.flips.shared_elements.is_empty() {
            return;
        }
        let mut elements = std::mem::take(&mut self.motion.flips.shared_elements);
        for (&id, binding) in &mut elements {
            if self.occupant_epoch(id) == Some(binding.occupant)
                && self.surface_ancestors(id).any(|ancestor| ancestor == root)
            {
                binding.was_painted = self.is_painted(id);
            }
        }
        self.motion.flips.shared_elements = elements;
    }

    pub(crate) fn capture_collapsing_shared_element(&mut self, id: NodeId, bounds: Rect) {
        if let Some(key) = self.shared_element_key(id)
            && let Some(occupant) = self.occupant_epoch(id)
            && !positive_bounds(bounds)
            && self.is_painted(id)
            && !self.is_exiting_snapshot(id)
        {
            self.record_shared_element_departure(id, key, occupant, true, None);
        }
    }

    pub(crate) fn retire_shared_element_occupant(&mut self, id: NodeId, old_epoch: OccupantEpoch) {
        self.motion.flips.shared_elements.remove(&id);
        self.motion.flips.pending_arrivals.remove(&id);
        if !self.motion.flips.departures.entries.is_empty() {
            self.motion.flips.departures.entries.retain(|_, departure| {
                !(departure.node == id && departure.occupant == old_epoch && departure.hidden)
            });
        }
    }

    pub(crate) fn capture_reparenting_flip(&self, id: NodeId) -> Option<ReparentingFlip> {
        let flip = self.live_flip_track(id)?;
        Some(ReparentingFlip {
            flip,
            sample: self.shared_element_sample(id),
        })
    }

    pub(crate) fn finish_reparenting_flip(
        &mut self,
        id: NodeId,
        old_surface: NodeId,
        captured: Option<ReparentingFlip>,
    ) {
        if self.layout_surface_root(id) != old_surface {
            self.retire_subtree_flips(&[id]);
            return;
        }
        let Some(ReparentingFlip { flip, sample }) = captured else {
            return;
        };
        self.motion.glide_starts.remove(&id);
        let Some(sample) = sample else {
            self.retire_flip_occupant(id);
            return;
        };
        if self.occupant_epoch(id) != Some(flip.occupant) {
            self.retire_flip_occupant(id);
            return;
        }
        let Some(bounds) = self
            .local_bounds(id)
            .filter(|&bounds| positive_bounds(bounds))
        else {
            self.retire_flip_occupant(id);
            return;
        };
        let Some((from_rect, velocity)) = self.target_local_from_surface(id, sample) else {
            self.retire_flip_occupant(id);
            return;
        };
        let spec = match flip.spec.curve {
            Curve::Spring { .. } => flip.spec,
            _ => {
                let remaining = (flip.track.duration().as_secs_f64() - flip.elapsed) as f32;
                if !valid_duration(remaining) {
                    self.retire_flip_occupant(id);
                    return;
                }
                TransitionSpec {
                    duration: remaining,
                    ..flip.spec
                }
            }
        };
        let from = rect_sample(from_rect);
        let target = rect_sample(bounds);
        let track = CurveTrack::segment(MotionProperty::TranslateX, spec, from, target, velocity);
        self.install_flip(id, flip.occupant, spec, flip.mode, track);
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
        let track = self
            .target_local_from_surface(id, sample)
            .and_then(|(from_rect, velocity)| {
                let from = rect_sample(from_rect);
                let target = rect_sample(bounds);
                let velocity =
                    velocity.map(|velocity| shared_spring_velocity(spec, from, target, velocity));
                // Every channel of a layout rectangle uses the pixel convergence tolerance.
                CurveTrack::segment(MotionProperty::TranslateX, spec, from, target, velocity)
            });
        self.install_flip(id, occupant, spec, mode, track);
    }

    pub(crate) fn retire_flip_occupant(&mut self, id: NodeId) {
        if self.motion.flips.tracks.remove(&id).is_some() {
            self.band_geometry_changed(id);
            self.invalidate_flip(id);
        }
    }

    pub(crate) fn retire_flips_where(&mut self, mut predicate: impl FnMut(&Self, NodeId) -> bool) {
        if self.motion.flips.tracks.is_empty() {
            return;
        }
        let mut retired = std::mem::take(&mut self.motion.flips.changed_scratch);
        retired.clear();
        for &id in self.motion.flips.tracks.keys() {
            if predicate(self, id) {
                retired.push(id);
            }
        }
        for id in retired.drain(..) {
            self.retire_flip_occupant(id);
        }
        self.motion.flips.changed_scratch = retired;
    }

    pub(crate) fn retire_subtree_flips(&mut self, roots: &[NodeId]) {
        if roots.is_empty() || self.motion.flips.tracks.is_empty() {
            return;
        }
        let mut retired = std::mem::take(&mut self.motion.flips.changed_scratch);
        let mut root_set = std::mem::take(&mut self.motion.flips.roots_scratch);
        let single = match roots {
            [only] => Some(*only),
            _ => {
                root_set.clear();
                root_set.extend(roots.iter().copied());
                None
            }
        };
        retired.extend(
            self.motion
                .flips
                .tracks
                .keys()
                .copied()
                .filter(|&id| match single {
                    Some(root) => self.is_within(id, root),
                    None => self.ancestors(id).any(|node| root_set.contains(&node)),
                }),
        );
        root_set.clear();
        self.motion.flips.roots_scratch = root_set;
        for id in retired.drain(..) {
            self.retire_flip_occupant(id);
        }
        self.motion.flips.changed_scratch = retired;
    }

    pub(crate) fn layout_transition_changed(
        &mut self,
        id: NodeId,
        previous: Rect,
        bounds: Rect,
        parent_surface_delta: [f32; 2],
    ) {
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
        let delta = [
            if parent_surface_delta[0].is_finite() {
                parent_surface_delta[0]
            } else {
                0.0
            },
            if parent_surface_delta[1].is_finite() {
                parent_surface_delta[1]
            } else {
                0.0
            },
        ];
        let effective_previous = previous.translated([-delta[0], -delta[1]]);
        let prior = self
            .motion
            .flips
            .tracks
            .get(&id)
            .filter(|flip| flip.occupant == occupant)
            .map(|flip| flip.track);
        if prior.is_none()
            && (effective_previous.x - bounds.x).abs() <= 1e-4
            && (effective_previous.y - bounds.y).abs() <= 1e-4
            && (effective_previous.width - bounds.width).abs() <= 1e-4
            && (effective_previous.height - bounds.height).abs() <= 1e-4
        {
            return;
        }
        let from = match prior {
            Some(track) => {
                let mut pos = track.sample().position;
                pos[0] -= delta[0];
                pos[1] -= delta[1];
                pos
            }
            None => rect_sample(effective_previous),
        };
        let target = rect_sample(bounds);
        let track = if from.into_iter().chain(target).all(f32::is_finite) {
            if let Some(prev) = prior
                && matches!(spec.curve, Curve::Spring { damping, .. } if damping >= 1.0)
            {
                let velocity = shared_spring_velocity(spec, from, target, prev.sample().velocity);
                CurveTrack::segment(
                    MotionProperty::TranslateX,
                    spec,
                    from,
                    target,
                    Some(velocity),
                )
            } else {
                CurveTrack::new(spec, from, target, prior, Epsilon::PIXELS)
            }
        } else {
            None
        };
        self.install_flip(id, occupant, spec, mode, track);
    }

    fn install_flip(
        &mut self,
        id: NodeId,
        occupant: OccupantEpoch,
        spec: TransitionSpec,
        mode: FlipMode,
        track: Option<CurveTrack>,
    ) {
        if let Some(track) = track {
            if !self.motion.flips.contains(id) {
                self.band_geometry_changed(id);
            }
            self.note(id, Caps::MOTION);
            self.motion.flips.tracks.insert(
                id,
                Flip {
                    occupant,
                    track,
                    spec,
                    elapsed: 0.0,
                    mode,
                },
            );
            let flips = &mut self.motion.flips;
            let capacity = flips.tracks.len();
            if flips.changed_scratch.capacity() < capacity {
                flips
                    .changed_scratch
                    .reserve(capacity - flips.changed_scratch.len());
            }
            if flips.completed_scratch.capacity() < capacity {
                flips
                    .completed_scratch
                    .reserve(capacity - flips.completed_scratch.len());
            }
            self.invalidate_flip(id);
        } else if self.motion.flips.tracks.remove(&id).is_some() {
            self.band_geometry_changed(id);
            self.invalidate_flip(id);
        }
    }

    pub(super) fn tick_layout_transitions(&mut self, deltas: [f32; 2]) -> bool {
        let reduced = self.reduced_motion();
        let mut changed = std::mem::take(&mut self.motion.flips.changed_scratch);
        let mut completed = std::mem::take(&mut self.motion.flips.completed_scratch);
        let nodes = &self.motion.nodes;
        self.motion.flips.tracks.retain(|&id, flip| {
            let clock = nodes.get(&id).map_or(ClockDomain::Real, |node| node.clock);
            let dt = deltas[clock.index()];
            let offset = flip.track.sample().position;
            if reduced || !flip.track.advance(dt) {
                completed.push((id, flip.occupant));
                false
            } else {
                flip.elapsed += f64::from(dt);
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
            self.band_geometry_changed(id);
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
