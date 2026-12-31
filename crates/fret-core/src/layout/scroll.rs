use crate::tree::NodeCapabilities as Caps;
use std::{collections::VecDeque, mem, time::Duration};

use fret_render::Rect;
use rustc_hash::FxHashMap;
use slotmap::SparseSecondaryMap;

use super::OverscrollBehavior;
pub use crate::behaviors::ScrollBounceConfig;
use crate::{
    EventKind, FrameDiagnosticRecord, GestureId, InputDeviceId, InputEvent, InputResponse,
    InputRoutingVerdict, Modifiers, NodeId, OccupantId, PhysicalSequenceId, PointerId,
    RoutingReason, ScrollDecision, ScrollSample, ScrollSessionState, ScrollSourceId,
    ScrollWriteLease, SeatId, SeatStamp, UiTree,
    behaviors::Interaction,
    input::{DispatchOptions, OwnerStamp, PointerPhase, ScrollPhase},
    tree::update_sparse,
};

const DECAY: f32 = 7.5;
const FLING_STOP_SPEED: f32 = 8.0;
const MAX_FLING_SPEED: f32 = 2400.0;
const SPRING: f32 = 19.0;
const WHEEL_GLIDE_SPRING: f64 = 24.0;
const MAX_OVERSHOOT: f32 = 36.0;
const WHEEL_IDLE_SECONDS: f32 = 0.12;
const PHASED_WHEEL_IDLE_SECONDS: f32 = 2.0;
const PREWARM_WINDOW: usize = 128;

/// Minimum logical-pixel scroll overflow deadzone that absorbs `f32` accumulation ULP dust
/// even at very high display scales or unscaled surfaces.
pub(crate) const MIN_SCROLL_OVERFLOW_DEADZONE_DP: f32 = 1.0e-2;

/// Maximum logical-pixel scroll overflow deadzone so low-scale or zoomed-out surfaces
/// never swallow real multi-subpixel logical overflows (`>= 0.5 dp`).
pub(crate) const MAX_SCROLL_OVERFLOW_DEADZONE_DP: f32 = 0.5;

/// Canonical logical-pixel deadzone below which raw scroll overflow is normalized to `0.0`.
///
/// Equals half a physical pixel (`0.5 / scale_factor`), clamped to
/// `[MIN_SCROLL_OVERFLOW_DEADZONE_DP, MAX_SCROLL_OVERFLOW_DEADZONE_DP]`:
/// - `1.0x`: `0.5 dp` (preserves exact `0.5 dp` half-pixel boundary and `1px` hysteresis)
/// - `1.25x`: `0.4 dp` (collapses `~3e-5 dp` 1-ULP float residue and `< 0.5 px` text rounding)
/// - `1.5x`: `0.3333 dp`
/// - `2.0x`: `0.25 dp`
#[inline]
pub(crate) fn scroll_overflow_deadzone(scale_factor: f32) -> f32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    (0.5 / scale).clamp(
        MIN_SCROLL_OVERFLOW_DEADZONE_DP,
        MAX_SCROLL_OVERFLOW_DEADZONE_DP,
    )
}

/// Single source of truth normalizing signed or unsigned raw scroll overflow against
/// [`scroll_overflow_deadzone`]. Sub-deadzone and non-finite values collapse to `+0.0`;
/// genuine overflows preserve their exact magnitude and sign (for reversed/RTL axes).
#[inline]
pub(crate) fn effective_scroll_overflow(raw: f32, scale_factor: f32) -> f32 {
    if !raw.is_finite() || raw.abs() < scroll_overflow_deadzone(scale_factor) {
        0.0
    } else {
        raw
    }
}

/// Returns Taffy's signed reachable scroll overflow along `[x, y]`:
/// positive for normal scroll origins (`scroll_width()` / `scroll_height()`),
/// negative for reversed origins (`RowReverse` / `ColumnReverse` / RTL horizontal).
#[inline]
pub(crate) fn layout_signed_raw_scroll_overflow(layout: &taffy::Layout) -> [f32; 2] {
    let reversed = layout.scrollable_overflow_rect.is_reversed();
    [
        if reversed.x {
            -layout.scroll_width()
        } else {
            layout.scroll_width()
        },
        if reversed.y {
            -layout.scroll_height()
        } else {
            layout.scroll_height()
        },
    ]
}

/// Normalizes a solved Taffy layout's signed reachable scroll overflow through
/// [`effective_scroll_overflow`].
#[inline]
pub(crate) fn layout_scroll_limit(layout: &taffy::Layout, scale_factor: f32) -> [f32; 2] {
    let raw = layout_signed_raw_scroll_overflow(layout);
    [
        effective_scroll_overflow(raw[0], scale_factor),
        effective_scroll_overflow(raw[1], scale_factor),
    ]
}

// Mounts can publish independently. Keep enough history for the frame path and
// let a lagging mount resample its own subscribed hosts.
const SCROLL_CHANGE_HISTORY: usize = 256;

#[derive(Debug, Default)]
pub(crate) struct ScrollChanges {
    revision: u64,
    topology: u64,
    hosts: VecDeque<NodeId>,
}

impl ScrollChanges {
    pub(crate) fn topology_changed(&mut self) {
        self.topology = self.topology.wrapping_add(1);
    }

    pub(crate) fn record(&mut self, host: NodeId) {
        self.revision = self.revision.wrapping_add(1);
        if self.hosts.capacity() == 0 {
            self.hosts.reserve_exact(SCROLL_CHANGE_HISTORY);
        }
        if self.hosts.len() == SCROLL_CHANGE_HISTORY {
            self.hosts.pop_front();
        }
        self.hosts.push_back(host);
    }
}

/// Logical alignment of the revealed item along one viewport axis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RevealAlignment {
    /// Move the minimum distance needed to show the item.
    #[default]
    Nearest,
    /// Align the inline-start or top edges.
    Start,
    /// Align the inline-end or bottom edges.
    End,
}

/// Projects exponential fling decay down to the runtime's stop speed (8 px/s),
/// then returns the nearest finite detent. Detents must be within the caller's
/// scroll range. Exact ties select the smaller detent.
pub fn project_fling_snap_target(
    offset: f32,
    velocity: f32,
    decay: f32,
    detents: &[f32],
) -> Option<f32> {
    if !offset.is_finite() || !velocity.is_finite() || !decay.is_finite() || decay <= 0.0 {
        return None;
    }
    let velocity = f64::from(velocity);
    let travel = (velocity.abs() - f64::from(FLING_STOP_SPEED))
        .max(0.0)
        .copysign(velocity);
    let projected = f64::from(offset) + travel / f64::from(decay);
    detents
        .iter()
        .copied()
        .filter(|detent| detent.is_finite())
        .min_by(|left, right| {
            let order = left.total_cmp(right);
            let midpoint = f64::from(*left).midpoint(f64::from(*right));
            if projected > midpoint {
                order.reverse()
            } else {
                order
            }
        })
}

#[derive(Debug, Clone)]
struct TimingWindow {
    times: [Duration; PREWARM_WINDOW],
    next: usize,
    len: usize,
    p99: Duration,
}

impl Default for TimingWindow {
    fn default() -> Self {
        Self {
            times: [Duration::ZERO; PREWARM_WINDOW],
            next: 0,
            len: 0,
            p99: Duration::ZERO,
        }
    }
}

impl TimingWindow {
    fn record(&mut self, time: Duration) {
        self.times[self.next] = time;
        self.next = (self.next + 1) % PREWARM_WINDOW;
        self.len = (self.len + 1).min(PREWARM_WINDOW);
        let mut ordered = self.times;
        let rank = (self.len * 99).div_ceil(100) - 1;
        self.p99 = *ordered[..self.len].select_nth_unstable(rank).1;
    }
}

/// A host-driven admission budget for optional, disposable overscan preparation.
/// Keeps rolling p99 frame and prewarm costs over 128 samples. The host reports
/// complete frame costs and missed presentation counts, and measures each
/// speculative work item before publishing it. Work should be split into bounded
/// items that can be discarded without touching visible retained state.
#[derive(Debug, Clone)]
pub struct OverscanPrewarmBudget {
    frame_budget: Duration,
    frames: TimingWindow,
    work: TimingWindow,
    misses: [u32; PREWARM_WINDOW],
    missed_frames: u64,
}

impl OverscanPrewarmBudget {
    /// Starts with no observations and the host's target duration for a complete frame.
    pub fn new(frame_budget: Duration) -> Self {
        Self {
            frame_budget,
            frames: TimingWindow::default(),
            work: TimingWindow::default(),
            misses: [0; PREWARM_WINDOW],
            missed_frames: 0,
        }
    }

    /// Records a completed frame and its missed presentations in the rolling window.
    pub fn record_frame(&mut self, elapsed: Duration, missed_frames: u32) {
        let index = self.frames.next;
        self.missed_frames -= u64::from(self.misses[index]);
        self.misses[index] = missed_frames.max(u32::from(elapsed > self.frame_budget));
        self.missed_frames += u64::from(self.misses[index]);
        self.frames.record(elapsed);
    }

    /// Returns the rolling 99th percentile of complete frame time.
    pub fn p99_frame_time(&self) -> Duration {
        self.frames.p99
    }

    /// Returns the rolling 99th percentile of the measured cost per prewarm item.
    pub fn p99_work_time(&self) -> Duration {
        self.work.p99
    }

    /// Counts missed presentations in the rolling window, including frames over budget.
    pub fn missed_frames(&self) -> u64 {
        self.missed_frames
    }

    /// Tests the remaining budget against both the caller's estimate and the
    /// measured p99 cost. Pass elapsed frame time including earlier prewarming.
    pub fn can_prewarm(&self, elapsed: Duration, estimated_work: Duration) -> bool {
        self.frames.len != 0
            && self.missed_frames == 0
            && elapsed
                .max(self.frames.p99)
                .saturating_add(estimated_work.max(self.work.p99))
                < self.frame_budget
    }

    /// Records actual work, returning the staged value only while budget remains.
    /// `elapsed` is the frame time just before this work item started.
    pub fn finish_prewarm<T>(&mut self, elapsed: Duration, work: Duration, staged: T) -> Option<T> {
        let admitted = self.can_prewarm(elapsed, work);
        self.work.record(work);
        admitted.then_some(staged)
    }
}

#[derive(Debug, Clone, Copy)]
struct Rebound {
    start: f32,
    velocity: f32,
    elapsed: f64,
    response: f32,
    damping: f32,
}

impl Rebound {
    fn sample(self) -> (f64, f64) {
        crate::behaviors::SpringState::critical_offset_with_damping(
            f64::from(self.response),
            f64::from(self.damping),
            f64::from(self.start),
            f64::from(self.velocity),
            self.elapsed,
        )
    }

    fn step(mut self, dt: f32) -> ScrollMode {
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

#[derive(Debug, Default, Clone, Copy)]
enum ScrollMode {
    #[default]
    Idle,
    Held {
        overshoot: f32,
    },
    Coast {
        velocity: f32,
    },
    Rebound(Rebound),
    Wheel {
        target: f64,
        velocity: f32,
    },
}

impl ScrollMode {
    fn held(self) -> bool {
        matches!(self, Self::Held { .. })
    }

    fn overshoot(self, max_overscroll: f32) -> f32 {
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

    fn release(self, velocity: f32) -> Self {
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

    fn wheel_target(self) -> Option<f64> {
        match self {
            Self::Wheel { target, .. } => Some(target),
            _ => None,
        }
    }

    fn wheel_to(self, target: f64) -> Self {
        let velocity = match self {
            Self::Wheel { velocity, .. } => velocity,
            _ => 0.0,
        };
        Self::Wheel { target, velocity }
    }

    fn tick(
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
    if (displacement.abs() < 0.01 && velocity.abs() < 0.1) || clamped == target && next != clamped {
        (ScrollMode::Idle, target)
    } else {
        let velocity = if next == clamped { velocity } else { 0.0 };
        (ScrollMode::Wheel { target, velocity }, clamped)
    }
}

#[derive(Debug, Clone, Copy)]
struct AxisMotion {
    lease: Option<ScrollWriteLease>,
    owner: Option<AxisOwner>,
    seat: SeatStamp,
    mode: ScrollMode,
    max_overscroll: f32,
}

impl Default for AxisMotion {
    fn default() -> Self {
        Self {
            lease: None,
            owner: None,
            seat: SeatStamp::default(),
            mode: ScrollMode::Idle,
            max_overscroll: MAX_OVERSHOOT,
        }
    }
}

impl AxisMotion {
    fn active(self) -> bool {
        !matches!(self.mode, ScrollMode::Idle)
    }

    fn overshoot(self) -> f32 {
        self.mode.overshoot(self.max_overscroll)
    }

    fn release(&mut self, velocity: f32, config: ScrollBounceConfig) {
        let mut mode = self.mode.release(velocity);
        if let ScrollMode::Rebound(rebound) = &mut mode {
            rebound.response = config.rebound_response;
            rebound.damping = config.rebound_damping;
        }
        self.mode = mode;
    }
}

#[derive(Debug, Clone, Copy)]
struct AxisImpact {
    velocity: f32,
    time_left: f32,
}

#[derive(Debug, Default, Clone, Copy)]
struct ScrollTrack {
    axes: [AxisMotion; 2],
}

impl ScrollTrack {
    fn overshoot(self) -> [f32; 2] {
        self.axes.map(AxisMotion::overshoot)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ScrollOwner {
    root: NodeId,
    device: InputDeviceId,
    pointer: PointerId,
    sequence: Option<PhysicalSequenceId>,
}

impl ScrollOwner {
    fn physical(root: NodeId, source: ScrollSourceId) -> Self {
        Self {
            root,
            device: source.device,
            pointer: source.pointer,
            sequence: Some(source.sequence),
        }
    }

    fn implicit(root: NodeId, device: InputDeviceId, pointer: PointerId) -> Self {
        Self {
            root,
            device,
            pointer,
            sequence: None,
        }
    }

    fn source(self) -> ScrollSourceId {
        ScrollSourceId {
            device: self.device,
            pointer: self.pointer,
            sequence: self.sequence.unwrap_or(PhysicalSequenceId(0)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EdgeScrollSequence {
    Gesture(GestureId),
    Capture(crate::PointerSequenceKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EdgeScrollOwner {
    pub root: NodeId,
    pub sequence: EdgeScrollSequence,
    pub seat: SeatStamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AxisOwner {
    Session(ScrollOwner),
    Edge(EdgeScrollOwner),
    Controller(NodeId, Option<InputDeviceId>),
    Wheel(NodeId, InputDeviceId),
}

impl AxisOwner {
    fn session(self) -> Option<ScrollOwner> {
        match self {
            Self::Session(owner) => Some(owner),
            Self::Edge(_) | Self::Controller(..) | Self::Wheel(..) => None,
        }
    }

    fn root(self) -> NodeId {
        match self {
            Self::Session(owner) => owner.root,
            Self::Edge(owner) => owner.root,
            Self::Controller(root, _) | Self::Wheel(root, _) => root,
        }
    }

    fn device(self) -> Option<InputDeviceId> {
        match self {
            Self::Session(owner) => Some(owner.device),
            Self::Wheel(_, device) => Some(device),
            Self::Controller(_, device) => device,
            Self::Edge(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct AxisStep {
    offset: f64,
    overshoot: f32,
    prior_overshoot: f32,
    residual: f32,
    contains: bool,
}

fn axis_step(limit: f32, offset: f64, overshoot: f32, delta: f32, contain: bool) -> AxisStep {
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

pub(crate) enum WheelRoute {
    Locked(NodeId),
    Exhausted(NodeId),
    Number(NodeId),
}

#[derive(Debug, Default, Clone, Copy)]
enum WheelLock {
    #[default]
    Unlocked,
    Target(OccupantId, usize),
    Number(OccupantId),
    SwallowingUntilEnded(NodeId),
}

impl WheelLock {
    fn target(self) -> Option<OccupantId> {
        match self {
            Self::Target(id, _) | Self::Number(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WheelSequence {
    Phased,
    Implied,
    Handoff,
}

impl WheelSequence {
    fn timeout(self) -> f32 {
        match self {
            Self::Phased => PHASED_WHEEL_IDLE_SECONDS,
            Self::Implied | Self::Handoff => WHEEL_IDLE_SECONDS,
        }
    }
}

#[derive(Debug)]
struct ScrollSession {
    state: ScrollSessionState,
    generation: u32,
    seat: SeatStamp,
    pan: Option<TouchPan>,
    lock: WheelLock,
    origin: Option<OccupantId>,
    controllers: smallvec::SmallVec<[OccupantId; 2]>,
    boundary: Option<OccupantId>,
    sequence: WheelSequence,
    idle_left: f32,
    last_input: f64,
    point: Option<[f32; 2]>,
    direction: Option<(usize, bool)>,
    axis_accum: [f32; 2],
    axis_lock: Option<crate::input::LockedAxis>,
}

impl ScrollSession {
    fn new(sequence: WheelSequence, now: f64, generation: u32, seat: SeatStamp) -> Self {
        Self {
            state: ScrollSessionState::Direct,
            generation,
            seat,
            pan: None,
            lock: WheelLock::Unlocked,
            origin: None,
            controllers: Default::default(),
            boundary: None,
            sequence,
            idle_left: sequence.timeout(),
            last_input: now,
            point: None,
            direction: None,
            axis_accum: [0.0; 2],
            axis_lock: None,
        }
    }

    fn refresh(&mut self, sequence: WheelSequence, now: f64) {
        self.sequence = sequence;
        self.idle_left = sequence.timeout();
        self.last_input = now;
    }

    fn expired(&self, now: f64) -> bool {
        now - self.last_input >= f64::from(self.sequence.timeout())
    }

    fn remember_sample(&mut self, point: [f32; 2], direction: Option<(usize, bool)>) {
        self.point = Some(point);
        self.direction = direction.or(self.direction);
    }

    fn continues_from(&self, point: [f32; 2], direction: Option<(usize, bool)>) -> bool {
        self.point
            .is_none_or(|[x, y]| (point[0] - x).hypot(point[1] - y) <= 2.0)
            && direction
                .zip(self.direction)
                .is_none_or(|(next, previous)| next == previous)
    }

    fn targets(&self) -> impl Iterator<Item = OccupantId> {
        [
            self.boundary,
            self.lock.target(),
            self.origin,
            self.pan.map(|pan| pan.origin),
        ]
        .into_iter()
        .flatten()
        .chain(self.controllers.iter().copied())
    }

    fn retire_wheel(&mut self, target: NodeId) {
        self.state = ScrollSessionState::RetiredTail;
        self.lock = WheelLock::SwallowingUntilEnded(target);
        self.origin = None;
        self.controllers.clear();
        self.boundary = None;
        self.axis_accum = [0.0; 2];
        self.axis_lock = None;
    }
}

fn wheel_direction(delta: [f32; 2]) -> Option<(usize, bool)> {
    let axis = usize::from(delta[1].abs() > delta[0].abs());
    (delta[axis] != 0.0).then_some((axis, delta[axis] > 0.0))
}

#[derive(Debug, Clone, Copy)]
struct TouchPan {
    origin: OccupantId,
    receiver: NodeId,
    last_input: f64,
    velocity: [f32; 2],
    point: [f32; 2],
    sampled: bool,
}

#[derive(Debug, Default)]
pub(crate) struct ScrollMotion {
    pub(super) virtual_batch: Option<smallvec::SmallVec<[NodeId; 2]>>,
    #[cfg(test)]
    pub(super) sticky_visits: FxHashMap<NodeId, usize>,
    #[cfg(test)]
    pub(super) sticky_passes: usize,
    tracks: FxHashMap<NodeId, ScrollTrack>,
    resting: FxHashMap<NodeId, ScrollTrack>,
    wheel_targets: SparseSecondaryMap<NodeId, NodeId>,
    wheel_glides: SparseSecondaryMap<NodeId, ()>,
    bounce_configs: SparseSecondaryMap<NodeId, ScrollBounceConfig>,
    user_revisions: SparseSecondaryMap<NodeId, u64>,
    sessions: FxHashMap<ScrollOwner, ScrollSession>,
    sample: Option<ScrollSample>,
    controller_sample: Option<(NodeId, OccupantId, ScrollSample)>,
    wheel_device: InputDeviceId,
    number_candidate: Option<(NodeId, OccupantId)>,
    number_sample: Option<(NodeId, OccupantId, SeatStamp)>,
    generation: u32,
}

impl ScrollMotion {
    fn insert_session(
        &mut self,
        owner: ScrollOwner,
        sequence: WheelSequence,
        now: f64,
        seat: SeatStamp,
    ) -> &mut ScrollSession {
        self.sessions.entry(owner).or_insert_with(|| {
            self.generation = self.generation.wrapping_add(1);
            ScrollSession::new(sequence, now, self.generation, seat)
        })
    }

    #[cfg(debug_assertions)]
    pub(crate) fn retired(&self, id: NodeId) -> bool {
        !self.wheel_targets.contains_key(id)
            && !self.wheel_glides.contains_key(id)
            && !self.bounce_configs.contains_key(id)
            && !self.user_revisions.contains_key(id)
            && !self.has_track(id)
    }

    pub(crate) fn has_track(&self, id: NodeId) -> bool {
        self.tracks.contains_key(&id) || self.resting.contains_key(&id)
    }

    pub(crate) fn has_overshoot(&self) -> bool {
        self.tracks
            .values()
            .any(|track| track.overshoot() != [0.0; 2])
    }

    pub(crate) fn running(&self) -> bool {
        self.has_motion(|_| true, |_| true)
    }

    pub(crate) fn running_on(&self, root: NodeId, on_surface: impl Fn(NodeId) -> bool) -> bool {
        self.has_motion(on_surface, |owner| owner.root == root)
    }

    fn has_motion(
        &self,
        on_surface: impl Fn(NodeId) -> bool,
        owns: impl Fn(ScrollOwner) -> bool,
    ) -> bool {
        self.tracks.iter().any(|(&node, track)| {
            on_surface(node)
                && track
                    .axes
                    .iter()
                    .any(|axis| !axis.mode.held() && axis.active())
        }) || self.sessions.iter().any(|(&owner, session)| {
            owns(owner)
                && session.pan.is_none()
                && session.sequence == WheelSequence::Implied
                && session.state != ScrollSessionState::RetiredTail
        })
    }
}

impl UiTree {
    /// Dispatches one precise scroll sample with its original device, sequence, and clock.
    #[must_use]
    pub fn dispatch_scroll_sample(&mut self, root: NodeId, sample: ScrollSample) -> InputResponse {
        self.dispatch_scroll_sample_with_options(
            root,
            sample,
            Modifiers::default(),
            DispatchOptions::default(),
        )
    }

    /// Dispatches a precise scroll sample with explicit modifiers and routing options.
    #[must_use]
    pub fn dispatch_scroll_sample_with_options(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        modifiers: Modifiers,
        options: DispatchOptions<'_>,
    ) -> InputResponse {
        self.dispatch_scroll_sample_with(root, sample, modifiers, options, |_, _| None)
    }

    /// Lets a controller consume an admitted scroll update with its physical ownership in scope.
    #[must_use]
    pub fn dispatch_scroll_sample_with(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        modifiers: Modifiers,
        options: DispatchOptions<'_>,
        handle: impl FnOnce(&mut UiTree, &InputEvent) -> Option<InputResponse>,
    ) -> InputResponse {
        self.start_number_wheel_dispatch();
        let owner = ScrollOwner::physical(root, sample.source);
        if self
            .scroll_motion
            .sessions
            .get(&owner)
            .is_some_and(|session| !self.scroll_seat_live(owner, session.seat))
        {
            self.cancel_scroll_owner(owner);
        }
        let prior = self.scroll_motion.sessions.get(&owner);
        // A sample can be offered to multiple surfaces. Each receiver begins its own participation.
        if (sample.phase == ScrollPhase::Started) == prior.is_some() {
            let device = sample.source.device;
            let seat = self.pointer_device_seat(device);
            let consumed = prior.is_some()
                || sample.phase == ScrollPhase::Moved
                    && !self.wheel_hits_engine_only(root, seat, sample.point, options.hit_filter);
            return self.finish_input_dispatch(
                root,
                seat,
                InputResponse {
                    consumed,
                    pointer_device: device,
                    verdict: if consumed {
                        InputRoutingVerdict::CleanupOnly
                    } else {
                        InputRoutingVerdict::PassToEngine
                    },
                    ..Default::default()
                },
            );
        }
        if matches!(sample.phase, ScrollPhase::Moved | ScrollPhase::Ended)
            && let Some(prior) = prior
            && prior.state != ScrollSessionState::RetiredTail
            && prior.expired(sample.time_ns as f64 / 1e9)
        {
            let retired = prior.targets().next().map_or(root, |target| target.node);
            self.retire_wheel_gesture(owner, retired);
        }
        let event = PointerPhase::TrackpadScroll(sample.delta, modifiers, sample.phase)
            .at(sample.source.pointer, sample.point);
        let allow_controller = matches!(sample.phase, ScrollPhase::Started | ScrollPhase::Moved)
            && self.scroll_session_state(root, sample.source)
                != Some(ScrollSessionState::RetiredTail);
        self.dispatch_wheel_event_with(root, sample, event, options, |tree, event| {
            allow_controller.then(|| handle(tree, event)).flatten()
        })
    }

    /// Offers a discrete wheel sample to `handle` before falling back to tree dispatch.
    /// The sample's device and timestamp apply to either route.
    #[must_use]
    pub fn dispatch_discrete_scroll_with(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        modifiers: Modifiers,
        options: DispatchOptions<'_>,
        handle: impl FnOnce(&mut UiTree, &InputEvent) -> Option<InputResponse>,
    ) -> InputResponse {
        let event =
            PointerPhase::Wheel(sample.delta, modifiers).at(sample.source.pointer, sample.point);
        self.dispatch_wheel_event_with(root, sample, event, options, handle)
    }

    fn dispatch_wheel_event_with(
        &mut self,
        root: NodeId,
        sample: ScrollSample,
        event: InputEvent,
        options: DispatchOptions<'_>,
        handle: impl FnOnce(&mut UiTree, &InputEvent) -> Option<InputResponse>,
    ) -> InputResponse {
        self.start_number_wheel_dispatch();
        let previous = self.scroll_motion.sample.replace(sample);
        let context = self.input_context(root, &event, sample.source.device, options.hit_filter);
        let handled = self.with_pointer_input_origin(
            root,
            context.seat,
            context.device,
            sample.source.pointer,
            |tree| handle(tree, &event),
        );
        let response = if let Some(mut response) = handled {
            response.pointer_device = context.device;
            self.finish_input_dispatch(root, context.seat, response)
        } else {
            self.dispatch_input_with_context(
                context,
                event.into(),
                options.drop_allowed,
                None,
                None,
            )
        };
        self.scroll_motion.sample = previous;
        response
    }

    /// Reports retained precise-scroll participation for a source on this surface.
    pub fn scroll_session_state(
        &self,
        root: NodeId,
        source: ScrollSourceId,
    ) -> Option<ScrollSessionState> {
        self.scroll_motion
            .sessions
            .get(&ScrollOwner::physical(root, source))
            .map(|session| session.state)
    }

    fn wheel_owner(&self, root: NodeId, pointer: PointerId) -> ScrollOwner {
        self.scroll_motion.sample.map_or_else(
            || ScrollOwner::implicit(root, self.scroll_motion.wheel_device, pointer),
            |sample| ScrollOwner::physical(root, sample.source),
        )
    }

    // Native samples carry a physical sequence and timestamp absent from
    // InputEvent. Retain them only until the controller resumes this dispatch.
    pub(crate) fn defer_controller_sample(&mut self, root: NodeId, child: NodeId) {
        self.scroll_motion.controller_sample = self
            .occupant_id(child)
            .zip(self.scroll_motion.sample)
            .map(|(id, sample)| (root, id, sample));
        // The pending callback changes at each handoff. Every participant
        // remains a lifetime dependency of the physical sequence.
        if let Some((_, id, sample)) = self.scroll_motion.controller_sample
            && let Some(session) = self
                .scroll_motion
                .sessions
                .get_mut(&ScrollOwner::physical(root, sample.source))
            && !session.controllers.contains(&id)
        {
            session.controllers.push(id);
        }
    }
    pub(crate) fn resume_controller_sample(
        &mut self,
        root: NodeId,
        child: NodeId,
        device: InputDeviceId,
        pointer: PointerId,
    ) -> Option<ScrollSample> {
        let sample = self
            .scroll_motion
            .controller_sample
            .take()
            .filter(|(surface, id, s)| {
                *surface == root
                    && id.node == child
                    && id.is_live_in(self)
                    && s.source.device == device
                    && s.source.pointer == pointer
            })
            .map(|(_, _, s)| s);
        mem::replace(&mut self.scroll_motion.sample, sample)
    }
    pub(crate) fn restore_scroll_sample(&mut self, previous: Option<ScrollSample>) {
        self.scroll_motion.sample = previous;
    }
    pub(crate) fn routing_scroll_sample(&self) -> bool {
        self.scroll_motion.sample.is_some()
    }

    pub(crate) fn scroll_sample_device(&self) -> InputDeviceId {
        self.scroll_motion
            .sample
            .map_or(self.scroll_motion.wheel_device, |sample| {
                sample.source.device
            })
    }

    pub(crate) fn set_wheel_device(&mut self, device: InputDeviceId) -> InputDeviceId {
        mem::replace(&mut self.scroll_motion.wheel_device, device)
    }

    fn scroll_seat_live(&self, owner: ScrollOwner, seat: SeatStamp) -> bool {
        self.is_seat_stamp_live(seat) && self.pointer_device_seat(owner.device) == seat.seat
    }

    fn scroll_target_eligible(&self, root: NodeId, seat: SeatId, node: NodeId) -> bool {
        self.can_interact_for_seat(root, seat, node, Interaction::Pointer)
            && self
                .input_route_policy_for_seat(root, seat, node)
                .allows_ui()
    }

    fn wheel_session(&mut self, owner: ScrollOwner, sequence: WheelSequence) -> &mut ScrollSession {
        let now = self.scroll_input_time();
        let seat = self.seat_stamp(self.pointer_device_seat(owner.device));
        self.scroll_motion
            .insert_session(owner, sequence, now, seat)
    }

    /// Offers an eligible numeric control for the next wheel dispatch on this surface.
    /// An established scroll route, a wheel capture, or a retired tail has priority.
    pub fn set_number_wheel_candidate(&mut self, surface: NodeId, target: Option<NodeId>) {
        self.scroll_motion.number_candidate = target
            .and_then(|target| self.occupant_id(target))
            .map(|target| (surface, target));
        self.scroll_motion.number_sample = None;
    }

    /// Takes the control that owns the most recent numeric wheel sample on this surface.
    pub fn take_number_wheel_sample(&mut self, surface: NodeId) -> Option<NodeId> {
        let (root, target, seat) = self.scroll_motion.number_sample?;
        if root != surface {
            return None;
        }
        self.scroll_motion.number_sample = None;
        (self.is_seat_stamp_live(seat)
            && self.valid_number_wheel_target(surface, seat.seat, target))
        .then_some(target.node)
    }

    pub(crate) fn start_number_wheel_dispatch(&mut self) {
        self.scroll_motion.number_sample = None;
    }

    pub(crate) fn finish_number_wheel_dispatch(&mut self) {
        self.scroll_motion.number_candidate = None;
    }

    pub(crate) fn claim_number_wheel(
        &mut self,
        root: NodeId,
        seat: SeatId,
        pointer: PointerId,
        smooth: bool,
        path: &[NodeId],
    ) -> Option<NodeId> {
        let (surface, target) = self.scroll_motion.number_candidate?;
        if surface != root || !self.valid_number_wheel_target(root, seat, target) {
            return None;
        }
        let reachable = path
            .iter()
            .copied()
            .find(|&node| node == target.node || self.scroll_chain_boundary(root, node));
        if reachable != Some(target.node) {
            return None;
        }
        if smooth {
            let owner = self.wheel_owner(root, pointer);
            let session = self.wheel_session(owner, WheelSequence::Implied);
            session.lock = WheelLock::Number(target);
            self.refresh_smooth_wheel(root, pointer);
        }
        self.scroll_motion.number_sample = Some((root, target, self.seat_stamp(seat)));
        Some(target.node)
    }

    pub(crate) fn deliver_number_wheel(
        &mut self,
        root: NodeId,
        seat: SeatId,
        pointer: PointerId,
        target: NodeId,
    ) {
        self.scroll_motion.number_sample = self
            .occupant_id(target)
            .map(|target| (root, target, self.seat_stamp(seat)));
        self.refresh_smooth_wheel(root, pointer);
    }

    fn valid_number_wheel_target(&self, root: NodeId, seat: SeatId, target: OccupantId) -> bool {
        target.is_live_in(self)
            && self
                .input_route_policy_for_seat(root, seat, target.node)
                .allows_ui()
            && self.can_interact_for_seat(root, seat, target.node, Interaction::Edit)
    }

    fn scroll_input_time(&self) -> f64 {
        self.scroll_motion
            .sample
            .map_or_else(|| self.input_time(), |sample| sample.time_ns as f64 / 1e9)
    }

    pub(crate) fn scroll_handoff_open(last_ns: u64, now_ns: u64) -> bool {
        (now_ns.saturating_sub(last_ns) as f64 / 1e9) < f64::from(WHEEL_IDLE_SECONDS)
    }

    /// Returns the live writer lease of an active scroll track on axis `0` (x) or `1` (y).
    pub fn scroll_write_lease(&self, node: NodeId, axis: u8) -> Option<ScrollWriteLease> {
        let motion = self
            .scroll_motion
            .tracks
            .get(&node)?
            .axes
            .get(usize::from(axis))?;
        let lease = motion.lease?;
        (motion.active() && self.occupant_epoch(node) == Some(lease.owner().occupant))
            .then_some(lease)
    }

    fn session_scroll_lease(
        &self,
        owner: ScrollOwner,
        node: NodeId,
        axis: usize,
    ) -> Option<ScrollWriteLease> {
        self.new_scroll_lease(
            node,
            axis,
            self.scroll_motion.sessions.get(&owner)?.generation,
        )
    }

    fn new_scroll_lease(
        &self,
        node: NodeId,
        axis: usize,
        generation: u32,
    ) -> Option<ScrollWriteLease> {
        Some(ScrollWriteLease::new(
            node,
            axis as u8,
            OwnerStamp {
                node,
                occupant: self.occupant_epoch(node)?,
                registration_gen: generation,
            },
        ))
    }

    pub(crate) fn scroll_chain_boundary(&self, root: NodeId, node: NodeId) -> bool {
        node == root
            || self.layers.contains(node)
            || self
                .styles
                .flags
                .get(node)
                .is_none_or(|style| style.stops_scroll_bubble())
    }

    /// Routes wheel input over a scrollbar part to its sibling scroll viewport.
    pub fn set_wheel_scroll_target(&mut self, part: NodeId, target: Option<NodeId>) {
        let target = target.filter(|&target| self.valid_wheel_target(part, target));
        self.note(part, Caps::INPUT);
        update_sparse(&mut self.scroll_motion.wheel_targets, part, target);
    }

    pub(crate) fn remove_wheel_scroll_target(&mut self, part: NodeId) {
        self.scroll_motion.wheel_targets.remove(part);
        self.scroll_motion.wheel_glides.remove(part);
        self.scroll_motion.bounce_configs.remove(part);
    }

    pub(crate) fn wheel_scroll_target(&self, part: NodeId) -> NodeId {
        self.scroll_motion
            .wheel_targets
            .get(part)
            .copied()
            .filter(|&target| {
                self.valid_wheel_target(part, target)
                    && self.scroll_target_eligible(
                        self.interaction_root(part),
                        self.event_seat(),
                        target,
                    )
            })
            .unwrap_or(part)
    }

    fn valid_wheel_target(&self, part: NodeId, target: NodeId) -> bool {
        part != target
            && !self.layers.is_layer_root(part)
            && !self.layers.is_layer_root(target)
            && self
                .parent(part)
                .is_some_and(|parent| self.parent(target) == Some(parent))
            && self
                .styles
                .flags
                .get(target)
                .is_some_and(|style| style.scrolls())
    }

    /// Enables caller-clocked discrete wheel animation for this viewport. Native
    /// trackpad samples, touch pans, and programmatic scroll writes stay direct.
    /// Disabling glide settles an active wheel target immediately.
    pub fn set_wheel_glide(&mut self, id: NodeId, enabled: bool) {
        if enabled && self.kind(id).is_some() {
            self.note(id, Caps::INPUT);
            self.scroll_motion.wheel_glides.insert(id, ());
        } else if self.scroll_motion.wheel_glides.remove(id).is_some()
            && let Some(track) = self.scroll_motion.tracks.get(&id)
        {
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

    /// Returns the scroll offset at the far edge of each axis, signed from its layout origin.
    pub fn scroll_limit(&self, id: NodeId) -> [f32; 2] {
        self.measured_scroll_limit(id).unwrap_or_default()
    }

    /// Returns the horizontal and vertical scroll offsets in logical pixels, defaulting to zero.
    pub fn scroll_offset(&self, id: NodeId) -> [f32; 2] {
        self.scroll_offset_f64(id).map(|offset| offset as f32)
    }

    /// Returns normalized horizontal and vertical progress from the layout origin
    /// towards the far edge. Axes without a finite scroll range report zero.
    pub fn scroll_progress(&self, id: NodeId) -> [f32; 2] {
        if !self.node_scrolls(id) {
            return [0.0; 2];
        }
        let range = self.scroll_limit(id);
        let offset = self.scroll_offset_f64(id);
        std::array::from_fn(|axis| {
            let limit = f64::from(range[axis]);
            if limit == 0.0 || !limit.is_finite() || !offset[axis].is_finite() {
                0.0
            } else {
                // Reversed axes have both a negative limit and a negative offset.
                (offset[axis] / limit).clamp(0.0, 1.0) as f32
            }
        })
    }

    /// Whether each axis has a positive scroll range, regardless of its direction or offset.
    pub fn can_scroll(&self, id: NodeId) -> [bool; 2] {
        self.scroll_limit(id).map(|limit| limit.abs() > 0.0)
    }

    /// Advances when a committed offset or measured scroll limit changes.
    pub fn scroll_revision(&self) -> u64 {
        self.scroll_changes.revision
    }

    /// Advances when tree order, visibility, or scroll-host eligibility changes.
    #[doc(hidden)]
    pub fn scroll_topology_revision(&self) -> u64 {
        self.scroll_changes.topology
    }

    /// Lists scroll hosts changed since the supplied revision of this tree.
    /// A host may occur more than once. Expired history returns `None`.
    #[doc(hidden)]
    pub fn scroll_changes_since(&self, revision: u64) -> Option<impl Iterator<Item = NodeId> + '_> {
        let history = &self.scroll_changes.hosts;
        let count = usize::try_from(self.scroll_revision().wrapping_sub(revision)).ok()?;
        let start = history.len().checked_sub(count)?;
        Some(history.range(start..).copied())
    }

    pub(crate) fn publish_scroll_limit(&mut self, id: NodeId) -> bool {
        let limit = self.scroll_limit(id);
        self.note(id, Caps::SCROLL);
        let changed = update_sparse(
            &mut self.scroll_progress_limits,
            id,
            (limit != [0.0; 2]).then_some(limit),
        );
        if changed {
            self.scroll_changes.record(id);
        }
        changed
    }

    /// Sets the origin used by caller-positioned content in this viewport. Lay out
    /// its content relative to this origin. Scroll offsets and ranges stay absolute.
    pub fn set_scroll_scene_origin(&mut self, id: NodeId, origin: [f64; 2]) -> bool {
        if self.kind(id).is_none() || !origin.into_iter().all(|v| (v as f32).is_finite()) {
            return false;
        }
        self.note(id, Caps::SCROLL);
        let changed = update_sparse(
            &mut self.scroll_scene_origins,
            id,
            (origin != [0.0; 2]).then_some(origin),
        );
        if changed {
            self.band_geometry_changed(id);
        }
        self.scroll_geometry_changed(id, changed)
    }

    /// Exclude pinned bands in this scrollport only. Use the union of the
    /// covered edges so overlapping headers and scroll padding do not add up.
    pub(crate) fn sticky_reveal_view(
        &self,
        port: NodeId,
        target: NodeId,
        item: Rect,
        view: Rect,
    ) -> Rect {
        let mut top = view.y;
        let mut bottom = view.y + view.height;
        for (id, &offset) in &self.layout.sticky_nodes {
            if offset[1] == 0.0 || self.layout.is_exiting(id) || self.is_within(target, id) {
                continue;
            }
            let mut ancestor = self.layout.parent(id);
            let mut space = crate::spatial::TransformSpace::IDENTITY;
            while let Some(parent) = ancestor {
                if self.styles.flags[parent].scrolls() {
                    break;
                }
                ancestor = self.layout.parent(parent);
                let Some(local) = self.content_parent_space(parent, ancestor) else {
                    break;
                };
                space = local.compose(space);
            }
            if ancestor != Some(port) {
                continue;
            }
            let Some(bounds) = self.local_bounds(id).and_then(|bounds| {
                self.scrolled_space(port, crate::spatial::TransformSpace::IDENTITY)
                    .compose(space)
                    .bounds(bounds.translated(offset))
            }) else {
                continue;
            };
            let Some(origin) = self.bounds(port) else {
                continue;
            };
            let band = bounds.translated([origin.x, origin.y]);
            if band.intersection(view).is_none()
                || band.x >= item.x + item.width
                || item.x >= band.x + band.width
            {
                continue;
            }
            if offset[1] > 0.0 {
                top = top.max(band.y + band.height);
            } else {
                bottom = bottom.min(band.y);
            }
        }
        Rect::new(view.x, top, view.width, (bottom - top).max(0.0))
    }

    /// Returns the scroll viewport's padding box, excluding reserved gutters, in node-local coordinates.
    pub fn scroll_viewport_rect(&self, id: NodeId) -> Option<Rect> {
        self.styles.flags.get(id).filter(|flags| flags.scrolls())?;
        let bounds = self.local_bounds(id)?;
        Some(super::inset_rect(
            Rect::new(0.0, 0.0, bounds.width, bounds.height),
            self.viewport_insets(id),
        ))
    }

    pub(crate) fn scroll_overflow_scale(&self, id: NodeId) -> f32 {
        let surface = self.presented_layout(id);
        surface
            .overflow_scale
            .or_else(|| surface.snap.map(|(scale, _)| scale))
            .unwrap_or(1.0)
    }

    fn measured_scroll_limit(&self, id: NodeId) -> Option<[f32; 2]> {
        let axes = self.styles.flags.get(id)?.scroll_axes();
        let scale = self.scroll_overflow_scale(id);
        let limit = self
            .layout
            .scroll_limit(id, self.local_bounds(id)?, scale)?;
        Some(std::array::from_fn(
            |i| if axes[i] { limit[i] } else { 0.0 },
        ))
    }

    /// Sets an offset in layout pixels, clamped to the current scroll range.
    #[must_use]
    pub fn set_scroll_offset(&mut self, id: NodeId, offset: [f32; 2]) -> bool {
        if self.kind(id).is_none() {
            return false;
        }
        self.stop_scroll_motion(id)
            | self.write_scroll(
                id,
                self.preserve_f32_scroll_round_trip(id, offset),
                self.scroll_limit(id),
            )
    }

    /// Revision of the occupant's direct or inertial scroll writes. Reveals and layout
    /// compensation leave it unchanged.
    pub fn user_scroll_revision(&self, node: NodeId) -> u64 {
        self.scroll_motion
            .user_revisions
            .get(node)
            .copied()
            .unwrap_or_default()
    }

    fn mark_user_scroll(&mut self, node: NodeId) {
        self.note(node, Caps::SCROLL_MOTION);
        let revision = self
            .scroll_motion
            .user_revisions
            .entry(node)
            .map(|entry| entry.or_default());
        if let Some(revision) = revision {
            *revision = revision.wrapping_add(1);
        }
    }

    /// Claims one scroll axis for a controller on this surface, preempting its previous writer.
    pub fn acquire_scroll_write_lease(
        &mut self,
        surface: NodeId,
        node: NodeId,
        axis: u8,
    ) -> Option<ScrollWriteLease> {
        self.acquire_scroll_write_lease_for_seat(surface, node, axis, self.event_seat(), None)
    }

    /// Claims an axis for an explicit seat. A pointer controller supplies its device
    /// so the lease is also retired when the device is reassigned.
    pub fn acquire_scroll_write_lease_for_seat(
        &mut self,
        surface: NodeId,
        node: NodeId,
        axis: u8,
        seat: SeatId,
        device: Option<InputDeviceId>,
    ) -> Option<ScrollWriteLease> {
        let index = usize::from(axis);
        let seat = self.seat_stamp(seat);
        if *self.scroll_limit(node).get(index)? == 0.0
            || device.is_some_and(|device| self.pointer_device_seat(device) != seat.seat)
            || !self.scroll_target_eligible(surface, seat.seat, node)
        {
            return None;
        }
        self.scroll_motion.generation = self.scroll_motion.generation.wrapping_add(1);
        let lease = self.new_scroll_lease(node, index, self.scroll_motion.generation)?;
        let max_overscroll = self.scroll_bounce_config(node).max_overscroll_ratio;
        self.stop_scroll_axes(node, axis_vector(index, 1.0).map(|value| value != 0.0));
        self.note(node, Caps::SCROLL_MOTION);
        self.scroll_motion.tracks.entry(node).or_default().axes[index] = AxisMotion {
            lease: Some(lease),
            owner: Some(AxisOwner::Controller(surface, device)),
            seat,
            max_overscroll,
            mode: ScrollMode::Held { overshoot: 0.0 },
        };
        self.mark_user_scroll(node);
        Some(lease)
    }

    /// Writes the leased axis if this lease still owns it. Other axes retain their motion.
    pub fn write_leased_scroll(&mut self, lease: ScrollWriteLease, value: f32) -> bool {
        self.write_leased_scroll_f64(lease, f64::from(value))
    }

    /// Writes a leased axis without rounding a large logical offset to device precision.
    pub fn write_leased_scroll_f64(&mut self, lease: ScrollWriteLease, value: f64) -> bool {
        if self.scroll_write_lease(lease.node(), lease.axis()) != Some(lease) || !value.is_finite()
        {
            return false;
        }
        let mut offset = self.scroll_offset_f64(lease.node());
        offset[usize::from(lease.axis())] = value;
        self.write_scroll(lease.node(), offset, self.scroll_limit(lease.node()));
        true
    }

    /// Releases this writer if it still owns the axis.
    pub fn release_scroll_write_lease(&mut self, lease: ScrollWriteLease) {
        if self.scroll_write_lease(lease.node(), lease.axis()) == Some(lease) {
            self.stop_scroll_axes(lease.node(), [lease.axis() == 0, lease.axis() == 1]);
        }
    }

    /// Reveals a node through its enclosing scroll views on this surface.
    #[must_use]
    pub fn scroll_into_view(&mut self, root: NodeId, id: NodeId) -> bool {
        self.scroll_into_view_aligned(root, id, [RevealAlignment::Nearest; 2])
    }

    /// Reveals a node with the requested logical horizontal and vertical alignment.
    #[must_use]
    pub fn scroll_into_view_aligned(
        &mut self,
        root: NodeId,
        id: NodeId,
        alignment: [RevealAlignment; 2],
    ) -> bool {
        if self.has_presentation_flag(id, crate::semantics::SemanticsFlags::HIDDEN) {
            return false;
        }
        let Some(rect) = self.bounds(id) else {
            return false;
        };
        self.reveal_rect_aligned(root, id, rect, alignment)
    }

    fn write_scroll(&mut self, id: NodeId, offset: [f64; 2], limit: [f32; 2]) -> bool {
        let offset = Self::clamped_scroll(self.scroll_offset_f64(id), offset, limit);
        let changed = self.write_clamped_scroll(id, offset);
        if changed {
            self.mark_user_scroll(id);
        }
        changed
    }

    fn clamped_scroll(previous: [f64; 2], offset: [f64; 2], limit: [f32; 2]) -> [f64; 2] {
        std::array::from_fn(|i| {
            let value = if offset[i].is_finite() {
                offset[i]
            } else {
                previous[i]
            };
            let limit = f64::from(limit[i]);
            value.clamp(limit.min(0.0), limit.max(0.0))
        })
    }

    fn write_clamped_scroll(&mut self, id: NodeId, offset: [f64; 2]) -> bool {
        self.note(id, Caps::SCROLL);
        let changed = update_sparse(
            &mut self.scroll_offsets,
            id,
            (offset != [0.0; 2]).then_some(offset),
        );
        if changed {
            self.scroll_changes.record(id);
        }
        self.scroll_geometry_changed(id, changed)
    }

    pub(crate) fn reclamp_scroll(&mut self, id: NodeId) {
        let previous = self.scroll_offset_f64(id);
        let limit = self.scroll_limit(id);
        self.write_clamped_scroll(id, Self::clamped_scroll(previous, previous, limit));
        let offset = self.scroll_offset_f64(id);
        self.stop_scroll_axes(
            id,
            std::array::from_fn(|axis| limit[axis] == 0.0 || previous[axis] != offset[axis]),
        );
    }

    pub(crate) fn reveal_scroll_by(&mut self, id: NodeId, delta: [f32; 2]) -> bool {
        let previous = self.scroll_offset_f64(id);
        let offset = std::array::from_fn(|axis| previous[axis] + f64::from(delta[axis]));
        if let Some(limit) = self.measured_scroll_limit(id) {
            self.apply_reveal_offset(id, previous, offset, limit)
        } else {
            let Some(style) = self.styles.flags.get(id) else {
                return false;
            };
            let axes = style.scroll_axes();
            let limit = std::array::from_fn(|axis| {
                if axes[axis] && offset[axis].is_finite() {
                    offset[axis] as f32
                } else {
                    previous[axis] as f32
                }
            });
            self.apply_reveal_offset(id, previous, offset, limit)
        }
    }

    /// Reveals a caller-positioned item by moving to a clamped offset. Leases on
    /// axes whose offsets remain unchanged continue to own those axes.
    #[must_use]
    pub fn set_scroll_offset_for_reveal(&mut self, id: NodeId, offset: [f32; 2]) -> bool {
        self.set_scroll_offset_for_reveal_f64(id, self.preserve_f32_scroll_round_trip(id, offset))
    }

    fn preserve_f32_scroll_round_trip(&self, id: NodeId, offset: [f32; 2]) -> [f64; 2] {
        let previous = self.scroll_offset_f64(id);
        std::array::from_fn(|axis| {
            if offset[axis] == previous[axis] as f32 {
                previous[axis]
            } else {
                f64::from(offset[axis])
            }
        })
    }

    /// Reveals caller-positioned content using an absolute logical offset at full precision.
    #[must_use]
    pub fn set_scroll_offset_for_reveal_f64(&mut self, id: NodeId, offset: [f64; 2]) -> bool {
        self.measured_scroll_limit(id).is_some_and(|limit| {
            self.apply_reveal_offset(id, self.scroll_offset_f64(id), offset, limit)
        })
    }

    fn apply_reveal_offset(
        &mut self,
        id: NodeId,
        previous: [f64; 2],
        offset: [f64; 2],
        limit: [f32; 2],
    ) -> bool {
        let offset = Self::clamped_scroll(previous, offset, limit);
        if offset == previous {
            return false;
        }
        self.stop_scroll_axes(
            id,
            std::array::from_fn(|axis| previous[axis] != offset[axis]),
        );
        self.write_clamped_scroll(id, offset)
    }

    /// Compensates for a signed extent inserted before the visible content.
    /// Call after publishing the new scroll range, with node-based overflow
    /// anchoring disabled when the caller owns the keyed content anchor.
    #[must_use]
    pub fn compensate_prepend(&mut self, id: NodeId, delta: [f32; 2]) -> bool {
        self.compensate_prepend_f64(id, delta.map(f64::from))
    }

    /// Compensates a caller-positioned, potentially rebased viewport at full precision.
    #[must_use]
    pub fn compensate_prepend_f64(&mut self, id: NodeId, delta: [f64; 2]) -> bool {
        self.measured_scroll_limit(id)
            .is_some_and(|limit| self.write_anchored_scroll_with_limit(id, delta, limit))
    }

    pub(super) fn write_anchored_scroll(&mut self, id: NodeId, delta: [f32; 2]) -> bool {
        self.write_anchored_scroll_with_limit(id, delta.map(f64::from), self.scroll_limit(id))
    }

    fn write_anchored_scroll_with_limit(
        &mut self,
        id: NodeId,
        delta: [f64; 2],
        limit: [f32; 2],
    ) -> bool {
        let before = self.scroll_offset_f64(id);
        let mut offset = before;
        for axis in 0..2 {
            let wheel = self.wheel_glide_target(id, axis);
            if wheel.is_none() && self.scroll_write_lease(id, axis as u8).is_some() {
                continue;
            }
            let limit = f64::from(limit[axis]);
            let clamp = |value: f64| value.clamp(limit.min(0.0), limit.max(0.0));
            let delta = if delta[axis].is_finite() {
                delta[axis]
            } else {
                0.0
            };
            let next = clamp(before[axis] + delta);
            offset[axis] = next;
            if let Some(target) = wheel
                && let Some(track) = self.scroll_motion.tracks.get_mut(&id)
            {
                let target = clamp(target + (next - before[axis]));
                track.axes[axis].mode = track.axes[axis].mode.wheel_to(target);
            }
        }
        self.write_clamped_scroll(id, Self::clamped_scroll(before, offset, limit))
    }

    pub(crate) fn retire_scroll_motion(&mut self, id: NodeId) {
        self.stop_scroll_motion(id);
        self.scroll_motion.user_revisions.remove(id);
    }

    pub(crate) fn stop_scroll_motion(&mut self, id: NodeId) -> bool {
        let changed = self
            .scroll_motion
            .tracks
            .remove(&id)
            .is_some_and(|track| track.overshoot() != [0.0; 2]);
        self.scroll_geometry_changed(id, changed)
    }

    fn stop_scroll_axes(&mut self, id: NodeId, axes: [bool; 2]) -> bool {
        let Some(track) = self.scroll_motion.tracks.get_mut(&id) else {
            return false;
        };
        let before = track.overshoot();
        for (axis, stop) in track.axes.iter_mut().zip(axes) {
            if stop {
                *axis = AxisMotion::default();
            }
        }
        let changed = before != track.overshoot();
        if !track.axes.iter().any(|axis| axis.active()) {
            self.scroll_motion.tracks.remove(&id);
        }
        self.scroll_geometry_changed(id, changed)
    }

    /// Applies a discrete wheel write, reserving its destination immediately.
    /// Returns motion, per-axis residual, and which axes contained their residual.
    pub(crate) fn step_scroll(
        &mut self,
        id: NodeId,
        delta: [f32; 2],
    ) -> (bool, [f32; 2], [bool; 2]) {
        if self.scroll_motion.wheel_glides.contains_key(id) && !self.reduced_motion() {
            return self.wheel_glide(id, delta);
        }
        self.step_scroll_immediate(id, delta)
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

    fn wheel_glide_target(&self, id: NodeId, axis: usize) -> Option<f64> {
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
            let existing = self.wheel_glide_target(id, axis).filter(|_| {
                let prior = self.scroll_motion.tracks[&id].axes[axis];
                prior.owner == Some(owner) && prior.seat == seat
            });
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

    pub(crate) fn scroll_geometry_changed(&mut self, id: NodeId, changed: bool) -> bool {
        if self.spatial_changed(id, changed) && self.has_sticky_nodes() {
            let surface = self.layout_surface_root(id);
            self.refresh_surface_sticky_offsets(surface);
        }
        changed
    }

    /// Returns the live visual scroll offset (committed offset plus any active bounce overshoot).
    pub fn visual_scroll_offset(&self, id: NodeId) -> [f32; 2] {
        let offset = self.scene_scroll_offset(id);
        match self.scroll_motion.tracks.get(&id) {
            Some(track) => std::array::from_fn(|i| offset[i] + track.axes[i].overshoot()),
            None => offset,
        }
    }

    pub(crate) fn scene_scroll_offset(&self, id: NodeId) -> [f32; 2] {
        let offset = self.scroll_offset_f64(id);
        let origin = self
            .scroll_scene_origins
            .get(id)
            .copied()
            .unwrap_or_default();
        std::array::from_fn(|axis| (offset[axis] - origin[axis]) as f32)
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

    fn scroll_steps(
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

    fn chain_scroll<const TRACE: bool>(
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

    fn scroll_local_delta(&self, id: NodeId, point: Option<[f32; 2]>, delta: [f32; 2]) -> [f32; 2] {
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

    fn scroll_surface_delta(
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

    pub(crate) fn smooth_wheel_route(
        &mut self,
        root: NodeId,
        seat: SeatId,
        pointer: PointerId,
        delta: [f32; 2],
    ) -> Option<WheelRoute> {
        let owner = self.wheel_owner(root, pointer);
        let gesture = self.scroll_motion.sessions.get(&owner)?;
        if gesture.seat.seat != seat || !self.scroll_seat_live(owner, gesture.seat) {
            self.cancel_scroll_owner(owner);
            return None;
        }
        if gesture.expired(self.scroll_input_time()) {
            self.finish_smooth_wheel(root, pointer, false);
            return None;
        }
        // Re-enter at the deepest hit even if an ancestor latched a residual.
        if !gesture.controllers.is_empty()
            || gesture
                .origin
                .is_some_and(|id| id.is_live_in(self) && self.claims_wheel(id.node))
        {
            return None;
        }
        let (target, axis) = match gesture.lock {
            WheelLock::Number(target) => {
                if self.valid_number_wheel_target(root, seat, target) {
                    return Some(WheelRoute::Number(target.node));
                }
                self.retire_wheel_gesture(owner, target.node);
                return None;
            }
            WheelLock::Target(target, axis) => (target, axis),
            _ => return None,
        };
        let id = target.node;
        if !target.is_live_in(self)
            || !self.valid_smooth_wheel_target(root, seat, id)
            || !self.styles.flags[id].scroll_axes()[axis]
        {
            self.retire_wheel_gesture(owner, id);
            return None;
        }
        if self.scroll_motion.sample.is_some() {
            return Some(WheelRoute::Locked(id));
        }
        let axes = self.styles.flags[id].scroll_axes();
        if !axes
            .into_iter()
            .zip(delta)
            .any(|(enabled, step)| enabled && step != 0.0)
        {
            let session = self.scroll_motion.sessions.get_mut(&owner)?;
            session.lock = WheelLock::Unlocked;
            session.axis_accum = [0.0; 2];
            session.axis_lock = None;
            self.stop_scroll_owner(owner);
            return None;
        }
        let limit = self.scroll_limit(id);
        if !(0..2).any(|axis| axes[axis] && delta[axis] != 0.0 && limit[axis] != 0.0) {
            let session = self.scroll_motion.sessions.get_mut(&owner)?;
            session.lock = WheelLock::Unlocked;
            session.axis_accum = [0.0; 2];
            session.axis_lock = None;
            self.stop_scroll_owner(owner);
            return Some(WheelRoute::Exhausted(id));
        }
        Some(WheelRoute::Locked(id))
    }

    fn valid_smooth_wheel_target(&self, root: NodeId, seat: SeatId, id: NodeId) -> bool {
        self.styles
            .flags
            .get(id)
            .is_some_and(|flags| flags.scrolls())
            && self.scroll_target_eligible(root, seat, id)
    }

    pub(crate) fn refresh_smooth_wheel(&mut self, root: NodeId, pointer: PointerId) {
        let now = self.scroll_input_time();
        let owner = self.wheel_owner(root, pointer);
        if let Some(gesture) = self.scroll_motion.sessions.get_mut(&owner) {
            let sequence = match gesture.sequence {
                WheelSequence::Handoff => WheelSequence::Phased,
                sequence => sequence,
            };
            if gesture.state == ScrollSessionState::AwaitMomentum {
                gesture.state = ScrollSessionState::NativeMomentum;
            }
            gesture.refresh(sequence, now);
        }
    }

    pub(crate) fn refresh_overlay_wheel_boundary(&mut self, root: NodeId, pointer: PointerId) {
        let now = self.scroll_input_time();
        if let Some(gesture) = self
            .scroll_motion
            .sessions
            .get(&self.wheel_owner(root, pointer))
            && gesture.boundary.is_some()
            && !gesture.expired(now)
        {
            self.refresh_smooth_wheel(root, pointer);
        }
    }

    pub(crate) fn begin_smooth_wheel(&mut self, root: NodeId, pointer: PointerId) -> bool {
        let released = self.finish_smooth_wheel(root, pointer, false);
        let owner = self.wheel_owner(root, pointer);
        self.wheel_session(owner, WheelSequence::Phased);
        released
    }

    /// Whether a reveal is queued for the layer's next layout pass.
    pub fn has_pending_layer_reveal(&self, layer: NodeId) -> bool {
        self.layout.pending_layer_reveals.contains_key(&layer)
    }

    pub(crate) fn wheel_tombstone(&self, root: NodeId, pointer: PointerId) -> Option<NodeId> {
        let gesture = self
            .scroll_motion
            .sessions
            .get(&self.wheel_owner(root, pointer))?;
        match gesture.lock {
            WheelLock::SwallowingUntilEnded(id)
                if self.scroll_motion.sample.is_some()
                    || gesture.sequence == WheelSequence::Phased
                    || !gesture.expired(self.scroll_input_time()) =>
            {
                Some(id)
            }
            _ => None,
        }
    }

    pub(crate) fn remember_smooth_wheel_sample(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        point: [f32; 2],
        delta: [f32; 2],
    ) {
        let owner = self.wheel_owner(root, pointer);
        if let Some(gesture) = self.scroll_motion.sessions.get_mut(&owner) {
            gesture.remember_sample(point, wheel_direction(delta));
        }
    }

    pub(crate) fn consume_retired_wheel(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        point: [f32; 2],
        delta: [f32; 2],
        phase: ScrollPhase,
    ) -> Option<NodeId> {
        let now = self.scroll_input_time();
        let owner = self.wheel_owner(root, pointer);
        let gesture = self.scroll_motion.sessions.get_mut(&owner)?;
        let WheelLock::SwallowingUntilEnded(id) = gesture.lock else {
            return None;
        };
        let direction = wheel_direction(delta);
        if phase == ScrollPhase::Cancelled {
            self.scroll_motion.sessions.remove(&owner);
            return Some(id);
        }
        if self.scroll_motion.sample.is_none()
            && gesture.sequence != WheelSequence::Phased
            && (gesture.expired(now)
                || phase == ScrollPhase::Moved && !gesture.continues_from(point, direction))
        {
            self.scroll_motion.sessions.remove(&owner);
            return None;
        }
        // The finger phase ends before momentum starts. Keep swallowing compatible samples
        // while they arrive within the idle window, without reviving the retired target.
        let sequence = if phase == ScrollPhase::Ended {
            WheelSequence::Handoff
        } else {
            gesture.sequence
        };
        gesture.remember_sample(point, direction);
        gesture.refresh(sequence, now);
        Some(id)
    }

    pub(crate) fn set_wheel_origin(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        origin: Option<NodeId>,
        boundary: Option<NodeId>,
    ) {
        let owner = self.wheel_owner(root, pointer);
        let origin = origin.and_then(|id| self.occupant_id(id));
        let boundary = boundary.and_then(|id| self.occupant_id(id));
        let gesture = if boundary.is_some() {
            Some(self.wheel_session(owner, WheelSequence::Implied))
        } else {
            self.scroll_motion.sessions.get_mut(&owner)
        };
        if let Some(gesture) = gesture {
            gesture.origin = origin;
            gesture.boundary = boundary;
        }
    }

    pub(crate) fn take_wheel_origin(
        &mut self,
        root: NodeId,
        pointer: PointerId,
    ) -> (Option<NodeId>, Option<NodeId>) {
        let owner = self.wheel_owner(root, pointer);
        if self
            .scroll_motion
            .sessions
            .get(&owner)
            .is_some_and(|gesture| {
                !matches!(gesture.lock, WheelLock::SwallowingUntilEnded(_))
                    && gesture.expired(self.scroll_input_time())
            })
        {
            self.finish_smooth_wheel(root, pointer, false);
        }
        if let Some(retired) = self
            .scroll_motion
            .sessions
            .get(&owner)
            .and_then(|session| session.targets().find(|&target| !target.is_live_in(self)))
        {
            self.retire_wheel_gesture(owner, retired.node);
        }
        self.scroll_motion
            .sessions
            .get_mut(&owner)
            .map_or((None, None), |gesture| {
                (
                    gesture.origin.take().map(|target| target.node),
                    gesture.boundary.map(|target| target.node),
                )
            })
    }

    pub(crate) fn finish_smooth_wheel(
        &mut self,
        root: NodeId,
        pointer: PointerId,
        retain_for_handoff: bool,
    ) -> bool {
        let owner = self.wheel_owner(root, pointer);
        let Some(mut session) = self.scroll_motion.sessions.remove(&owner) else {
            return false;
        };
        if retain_for_handoff
            && (self.scroll_motion.sample.is_some()
                || session.lock.target().is_some()
                || session.boundary.is_some()
                || session.state == ScrollSessionState::RetiredTail)
        {
            if self.scroll_motion.sample.is_some()
                && session.state == ScrollSessionState::NativeMomentum
            {
                let retired = session.targets().next().map_or(root, |target| target.node);
                session.state = ScrollSessionState::RetiredTail;
                session.lock = WheelLock::SwallowingUntilEnded(retired);
            } else if session.state != ScrollSessionState::RetiredTail {
                session.state = ScrollSessionState::AwaitMomentum;
            }
            session.refresh(WheelSequence::Handoff, self.scroll_input_time());
            self.scroll_motion.sessions.insert(owner, session);
        }
        self.release_scroll_owner(owner)
    }

    fn release_scroll_owner(&mut self, owner: ScrollOwner) -> bool {
        let mut released = false;
        let configs = &self.scroll_motion.bounce_configs;
        self.scroll_motion.tracks.retain(|&id, track| {
            for axis in &mut track.axes {
                if axis.owner == Some(AxisOwner::Session(owner)) && axis.mode.held() {
                    axis.release(0.0, configs.get(id).copied().unwrap_or_default());
                    if !axis.active() {
                        *axis = AxisMotion::default();
                    }
                    released = true;
                }
            }
            track.axes.iter().any(|axis| axis.active())
        });
        released
    }

    fn stop_scroll_owner(&mut self, owner: ScrollOwner) -> bool {
        let stops: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .iter()
            .filter_map(|(&id, track)| {
                let axes = track
                    .axes
                    .map(|axis| axis.owner == Some(AxisOwner::Session(owner)));
                (axes != [false; 2]).then_some((id, axes))
            })
            .collect();
        let mut changed = false;
        for (id, axes) in stops {
            changed |= self.stop_scroll_axes(id, axes);
        }
        changed
    }

    pub(crate) fn cancel_smooth_wheel(&mut self, root: NodeId, pointer: PointerId) -> bool {
        self.cancel_scroll_owner(ScrollOwner::implicit(
            root,
            self.scroll_motion.wheel_device,
            pointer,
        ))
    }

    pub(crate) fn cancel_scroll_phase(&mut self, root: NodeId, pointer: PointerId) -> bool {
        self.cancel_scroll_owner(self.wheel_owner(root, pointer))
    }

    fn cancel_scroll_owner(&mut self, owner: ScrollOwner) -> bool {
        self.scroll_motion.sessions.remove(&owner).is_some() | self.stop_scroll_owner(owner)
    }

    fn retire_wheel_gesture(&mut self, owner: ScrollOwner, retired: NodeId) {
        let Some(gesture) = self.scroll_motion.sessions.get_mut(&owner) else {
            return;
        };
        gesture.retire_wheel(retired);
        self.stop_scroll_owner(owner);
    }

    pub(crate) fn retire_wheel_targets_in(&mut self, root: NodeId, subtree: bool) {
        self.retire_sessions(|tree, _, _, target| {
            target.node == root || subtree && tree.is_within(target.node, root)
        });
    }

    pub(crate) fn retire_unavailable_wheel_targets(&mut self) {
        self.retire_sessions(|tree, owner, seat, target| {
            !target.is_live_in(tree)
                || !tree.scroll_seat_live(owner, seat)
                || !tree.scroll_target_eligible(owner.root, seat.seat, target.node)
        });
    }

    pub(crate) fn retire_unavailable_scroll_tracks(&mut self) {
        self.retire_scroll_axes_where(|tree, id, owner, seat| {
            !tree.is_seat_stamp_live(seat)
                || !tree.scroll_target_eligible(owner.root(), seat.seat, id)
        });
    }

    pub(crate) fn retire_engine_only_scroll_tracks(&mut self) {
        self.retire_scroll_axes_where(|tree, node, owner, seat| {
            !tree
                .input_route_policy_for_seat(owner.root(), seat.seat, node)
                .allows_ui()
        });
    }

    pub(crate) fn retire_device_scroll(&mut self, device: InputDeviceId) {
        self.retire_scroll_where(|owner, _| owner.device() == Some(device));
    }

    pub(crate) fn retire_seat_scroll(&mut self, seat: SeatId) {
        self.retire_scroll_where(|_, stamp| stamp.seat == seat);
    }

    fn retire_scroll_where(&mut self, matches: impl Fn(AxisOwner, SeatStamp) -> bool) {
        self.scroll_motion.sessions.retain(|&owner, session| {
            if !matches(AxisOwner::Session(owner), session.seat) {
                return true;
            }
            if owner.sequence.is_some() {
                return false;
            }
            // An unkeyed trackpad tail carries no credential from the old seat. Keep its
            // suppression record so a Moved sample cannot acquire the new seat's scroll route.
            if session.state != ScrollSessionState::RetiredTail {
                let target = session
                    .targets()
                    .next()
                    .map_or(owner.root, |target| target.node);
                session.retire_wheel(target);
            }
            true
        });
        self.retire_scroll_axes_where(|_, _, owner, seat| matches(owner, seat));
    }

    fn retire_sessions(
        &mut self,
        retire: impl Fn(&Self, ScrollOwner, SeatStamp, OccupantId) -> bool,
    ) {
        let retired: smallvec::SmallVec<[_; 4]> = self
            .scroll_motion
            .sessions
            .iter()
            .filter_map(|(&owner, gesture)| {
                gesture
                    .targets()
                    .find(|&target| retire(self, owner, gesture.seat, target))
                    .map(|target| (owner, target.node))
            })
            .collect();
        for (owner, id) in retired {
            self.retire_wheel_gesture(owner, id);
        }
    }

    pub(crate) fn start_touch_pan(
        &mut self,
        root: NodeId,
        origin: NodeId,
        seat: SeatStamp,
        sample: ScrollSample,
    ) {
        let Some(target) = self.occupant_id(origin) else {
            return;
        };
        let owner = ScrollOwner::physical(root, sample.source);
        if !self.scroll_seat_live(owner, seat)
            || !self.scroll_target_eligible(root, seat.seat, origin)
        {
            return;
        }
        self.stop_scroll_owner(owner);
        self.scroll_motion.sessions.remove(&owner);
        let now = sample.time_ns as f64 / 1e9;
        let session = self
            .scroll_motion
            .insert_session(owner, WheelSequence::Phased, now, seat);
        session.pan = Some(TouchPan {
            origin: target,
            receiver: origin,
            last_input: now,
            velocity: [0.0; 2],
            point: sample.point,
            sampled: false,
        });
        if let Some(receiver) =
            self.chain_scroll::<false>(owner, origin, sample.delta, Some(sample.point), false)
            && let Some(pan) = self
                .scroll_motion
                .sessions
                .get_mut(&owner)
                .and_then(|session| session.pan.as_mut())
        {
            pan.receiver = receiver;
        }
    }

    pub(crate) fn move_touch_pan(&mut self, root: NodeId, sample: ScrollSample) {
        let owner = ScrollOwner::physical(root, sample.source);
        let Some(pan) = self
            .scroll_motion
            .sessions
            .get_mut(&owner)
            .filter(|session| session.state == ScrollSessionState::Direct)
            .and_then(|session| session.pan.as_mut())
        else {
            return;
        };
        let now = sample.time_ns as f64 / 1e9;
        let seconds = (now - pan.last_input) as f32;
        let dt = if seconds > 0.0 {
            seconds.clamp(0.004, 0.08)
        } else {
            1.0 / 60.0
        };
        let delta = sample
            .delta
            .map(|step| if step.is_finite() { step } else { 0.0 });
        pan.velocity = std::array::from_fn(|axis| {
            if seconds > 0.1 {
                0.0
            } else {
                (pan.velocity[axis] * 0.28 + delta[axis] / dt * 0.72)
                    .clamp(-MAX_FLING_SPEED, MAX_FLING_SPEED)
            }
        });
        pan.last_input = now;
        pan.point = sample.point;
        pan.sampled = true;
        let origin = pan.origin.node;
        if let Some(receiver) =
            self.chain_scroll::<false>(owner, origin, delta, Some(sample.point), true)
            && let Some(pan) = self
                .scroll_motion
                .sessions
                .get_mut(&owner)
                .and_then(|session| session.pan.as_mut())
        {
            pan.receiver = receiver;
        }
    }

    pub(crate) fn touch_pan_target(&self, root: NodeId, source: ScrollSourceId) -> Option<NodeId> {
        self.scroll_motion
            .sessions
            .get(&ScrollOwner::physical(root, source))?
            .pan
            .map(|pan| pan.receiver)
    }

    pub(crate) fn finish_touch_pan(&mut self, root: NodeId, source: ScrollSourceId, time_ns: u64) {
        let owner = ScrollOwner::physical(root, source);
        let Some(pan) = self
            .scroll_motion
            .sessions
            .get(&owner)
            .filter(|session| session.state == ScrollSessionState::Direct)
            .and_then(|session| session.pan)
        else {
            return;
        };
        let mut velocity = if !self.reduced_motion()
            && pan.sampled
            && time_ns as f64 / 1e9 - pan.last_input < 0.10
        {
            pan.velocity
        } else {
            [0.0; 2]
        };
        let mut node = pan.origin.is_live_in(self).then_some(pan.origin.node);
        while let Some(id) = node {
            let boundary = self.scroll_chain_boundary(root, id);
            if velocity == [0.0; 2] {
                break;
            }
            let mut local = self.scroll_local_delta(id, Some(pan.point), velocity);
            let epoch = self.occupant_epoch(id);
            let bounce_config = self.scroll_bounce_config(id);
            if let Some(track) = self.scroll_motion.tracks.get_mut(&id) {
                for (motion, delta) in track.axes.iter_mut().zip(&mut local) {
                    if motion.owner == Some(AxisOwner::Session(owner))
                        && motion.mode.held()
                        && motion
                            .lease
                            .is_some_and(|lease| epoch == Some(lease.owner().occupant))
                    {
                        motion.release(fling_velocity(std::mem::take(delta)), bounce_config);
                        let released = motion.mode;
                        if matches!(released, ScrollMode::Idle) {
                            *motion = AxisMotion::default();
                        } else {
                            motion.mode = released;
                        }
                    }
                }
            }
            if boundary {
                break;
            }
            velocity = self.scroll_surface_delta(id, Some(pan.point), local);
            node = self.route_parent(id);
        }
        self.release_scroll_owner(owner);
        if let Some(session) = self.scroll_motion.sessions.get_mut(&owner) {
            session.state = ScrollSessionState::Fling;
            session.idle_left = WHEEL_IDLE_SECONDS;
        }
    }

    pub(crate) fn cancel_touch_pan(&mut self, root: NodeId, source: ScrollSourceId) -> bool {
        self.cancel_scroll_owner(ScrollOwner::physical(root, source))
    }

    pub(crate) fn retire_scroll_occupant(&mut self, occupant: crate::OccupantId) {
        if occupant.tree == self.id() {
            self.scroll_motion.user_revisions.remove(occupant.node);
            self.retire_sessions(|_, _, _, target| target == occupant);
            let owners = self
                .scroll_motion
                .tracks
                .get(&occupant.node)
                .map_or([None; 2], |track| {
                    track.axes.map(|axis| {
                        axis.lease
                            .filter(|lease| lease.owner().occupant == occupant.epoch)
                            .and(axis.owner)
                    })
                });
            for owner in owners.into_iter().flatten().filter_map(AxisOwner::session) {
                self.retire_wheel_gesture(owner, occupant.node);
            }
            self.stop_scroll_axes(occupant.node, owners.map(|owner| owner.is_some()));
        }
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
        for (id, mut track) in tracks.drain() {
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

    pub(crate) fn cancel_surface_scroll(&mut self, root: NodeId) -> bool {
        self.scroll_motion
            .sessions
            .retain(|owner, _| owner.root != root);
        self.stop_surface_scroll_tracks(root)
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

    fn fling_receiver(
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

    pub(crate) fn blur_surface_scroll(&mut self, root: NodeId) -> bool {
        let retired: smallvec::SmallVec<[_; 4]> = self
            .scroll_motion
            .sessions
            .iter()
            .filter_map(|(&owner, gesture)| {
                (owner.root == root).then_some((owner, gesture.boundary?.node))
            })
            .collect();
        let stopped = self.stop_surface_scroll_tracks(root);
        for (owner, boundary) in retired {
            self.retire_wheel_gesture(owner, boundary);
        }
        self.scroll_motion.sessions.retain(|owner, gesture| {
            owner.root != root || matches!(gesture.lock, WheelLock::SwallowingUntilEnded(_))
        });
        stopped
    }

    fn stop_surface_scroll_tracks(&mut self, root: NodeId) -> bool {
        self.retire_scroll_tracks(|tree, id, track| {
            track
                .axes
                .iter()
                .any(|axis| axis.owner.is_some_and(|owner| owner.root() == root))
                || tree.is_within(id, root)
                || tree.layers.surface(tree.routed_root(id)) == Some(root)
        })
    }

    pub(crate) fn stop_unheld_scroll_in(&mut self, root: NodeId) {
        let nodes: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .keys()
            .copied()
            .filter(|&id| self.is_within(id, root))
            .collect();
        for id in nodes {
            self.stop_inertial_scroll_at(id);
        }
    }

    fn retire_scroll_axes_where(
        &mut self,
        matches: impl Fn(&Self, NodeId, AxisOwner, SeatStamp) -> bool,
    ) {
        let retired: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .iter()
            .filter_map(|(&node, track)| {
                let axes = track.axes.map(|axis| {
                    axis.owner
                        .is_some_and(|owner| matches(self, node, owner, axis.seat))
                });
                (axes != [false; 2]).then_some((node, axes))
            })
            .collect();
        for (node, axes) in retired {
            self.stop_scroll_axes(node, axes);
        }
    }

    fn retire_scroll_tracks(
        &mut self,
        matches: impl Fn(&Self, NodeId, &ScrollTrack) -> bool,
    ) -> bool {
        let retired: smallvec::SmallVec<[_; 8]> = self
            .scroll_motion
            .tracks
            .iter()
            .filter_map(|(&id, track)| matches(self, id, track).then_some(id))
            .collect();
        let mut changed = false;
        for id in retired {
            changed |= self.stop_scroll_motion(id);
        }
        changed
    }
}

fn axis_vector(axis: usize, value: f32) -> [f32; 2] {
    std::array::from_fn(|index| if index == axis { value } else { 0.0 })
}

fn clean_delta(delta: [f32; 2]) -> [f32; 2] {
    let roundoff = f32::EPSILON * delta[0].abs().max(delta[1].abs());
    delta.map(|step| if step.abs() <= roundoff { 0.0 } else { step })
}

fn affine_delta(transform: fret_render::Affine2d, [x, y]: [f32; 2]) -> [f32; 2] {
    let [a, b, c, d, _, _] = transform.to_cols_array();
    clean_delta([a * x + c * y, b * x + d * y])
}

fn fling_velocity(velocity: f32) -> f32 {
    if velocity.is_finite() {
        velocity.clamp(-MAX_FLING_SPEED, MAX_FLING_SPEED)
    } else {
        0.0
    }
}

fn tick_fling_axis(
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

#[cfg(test)]
mod tests {

    fn scroll(
        tree: &mut UiTree,
        root: NodeId,
        source: ScrollSourceId,
        phase: ScrollPhase,
        delta: [f32; 2],
        time_ns: u64,
    ) -> InputResponse {
        tree.dispatch_scroll_sample(
            root,
            ScrollSample {
                source,
                phase,
                delta,
                point: [20.0; 2],
                time_ns,
            },
        )
    }

    fn source(device: u64) -> ScrollSourceId {
        ScrollSourceId {
            device: InputDeviceId(device),
            pointer: PointerId::Mouse,
            sequence: PhysicalSequenceId(1),
        }
    }
    use super::*;
    use crate::{
        NodeKind, NodeStyle, PointerButton,
        layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
    };

    fn sized(width: f32, height: f32) -> NodeStyle {
        NodeStyle {
            width: Length::Px(width),
            height: Length::Px(height),
            flex_shrink: 0.0,
            ..Default::default()
        }
    }

    fn page() -> (UiTree, NodeId) {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle {
                overflow_y: Overflow::Scroll,
                ..sized(100.0, 100.0)
            },
        );
        tree.spawn_child(root, NodeKind::Box, sized(100.0, 300.0))
            .unwrap();
        (tree, root)
    }

    fn layout(tree: &mut UiTree) {
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.0; 2])));
    }

    fn wheel(tree: &mut UiTree, root: NodeId, delta: f32) -> bool {
        tree.dispatch(
            root,
            PointerPhase::Wheel([0.0, delta], Modifiers::default()).at(PointerId::Mouse, [20.0; 2]),
            Default::default(),
        )
        .consumed
    }

    fn wheel_velocity(axis: AxisMotion) -> f32 {
        let ScrollMode::Wheel { velocity, .. } = axis.mode else {
            panic!("expected wheel glide, got {:?}", axis.mode);
        };
        velocity
    }

    #[test]
    fn virtual_rows_publish_once_and_only_refresh_sticky_on_their_surface() {
        use super::super::Position;
        let mut tree = UiTree::new();
        let [root, other] = std::array::from_fn(|_| tree.spawn(NodeKind::Box, sized(100., 100.)));
        let [local, remote] = [root, other].map(|parent| {
            tree.spawn_child(
                parent,
                NodeKind::Box,
                sized(50., 20.).with(|s| s.position = Position::Sticky),
            )
            .unwrap()
        });
        let rows: Vec<_> = (0..40)
            .map(|_| {
                tree.spawn_child(
                    root,
                    NodeKind::Box,
                    sized(50., 20.).with(|s| s.position = Position::Absolute),
                )
                .unwrap()
            })
            .collect();
        let cell = tree
            .spawn_child(rows[0], NodeKind::Box, sized(30., 20.))
            .unwrap();
        let label = tree
            .spawn_child(cell, NodeKind::Box, sized(10., 10.))
            .unwrap();
        tree.track_layout_solves(true);
        layout(&mut tree);
        let solves = tree.layout_solve_count();
        let before = [cell, label].map(|id| {
            tree.set_resize_observer(id, true).unwrap();
            tree.bounds(id).unwrap()
        });
        tree.scroll_motion.sticky_visits.clear();
        let passes = tree.scroll_motion.sticky_passes;
        tree.with_virtual_offsets(|tree| {
            for &row in &rows {
                assert!(tree.set_virtual_offset(row, [0., -1.]));
            }
            tree.with_virtual_offsets(|tree| assert!(tree.drain_resized_nodes().is_empty()));
        });
        let changes = tree.drain_resized_nodes();
        assert_eq!(changes.len(), 2);
        for (node, old) in [cell, label].into_iter().zip(before) {
            assert!(changes.contains(&(node, old.translated([0., -1.]))));
        }
        layout(&mut tree);
        assert_eq!(tree.layout_solve_count(), solves);
        assert!(tree.drain_resized_nodes().is_empty());
        assert_eq!(tree.scroll_motion.sticky_passes - passes, 1);
        assert_eq!(tree.scroll_motion.sticky_visits.get(&local), Some(&1));
        assert!(!tree.scroll_motion.sticky_visits.contains_key(&remote));
    }

    #[test]
    fn momentum_tick_refreshes_nested_sticky_nodes_once() {
        let mut tree = UiTree::new();
        let mut scrollports = Vec::new();
        for _ in 0..12 {
            let port = tree.spawn(
                NodeKind::Box,
                NodeStyle {
                    overflow_y: Overflow::Scroll,
                    ..sized(100.0, 100.0)
                },
            );
            let section = tree
                .spawn_child(port, NodeKind::Box, sized(100.0, 300.0))
                .unwrap();
            let sticky = sized(60.0, 20.0).with(|style| {
                style.position = super::super::Position::Sticky;
                style.inset.top = Length::Px(0.0);
            });
            let outer = tree
                .spawn_child(section, NodeKind::Box, sticky.clone())
                .unwrap();
            tree.spawn_child(outer, NodeKind::Box, sticky).unwrap();
            scrollports.push(port);
        }
        layout(&mut tree);
        for &port in &scrollports {
            let lease = tree.new_scroll_lease(port, 1, 0);
            let seat = tree.seat_stamp(SeatId::PRIMARY);
            tree.scroll_motion.tracks.entry(port).or_default().axes[1] = AxisMotion {
                lease,
                owner: None,
                seat,
                mode: ScrollMode::Coast { velocity: 1000.0 },
                ..Default::default()
            };
        }
        let before = tree.scroll_motion.sticky_passes;
        assert!(tree.tick_scroll_motion(0.016));
        assert_eq!(tree.scroll_motion.sticky_passes - before, 1);
        assert!(
            scrollports
                .iter()
                .all(|&port| tree.scroll_offset_f64(port)[1] > 0.0)
        );
    }

    #[test]
    fn fling_handoff_projects_from_current_sticky_position() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle {
                overflow_x: Overflow::Scroll,
                overflow_y: Overflow::Scroll,
                ..sized(100.0, 100.0)
            },
        );
        let section = tree
            .spawn_child(root, NodeKind::Box, sized(320.0, 300.0))
            .unwrap();
        let sticky = tree
            .spawn_child(
                section,
                NodeKind::Box,
                sized(80.0, 65.0).with(|style| {
                    style.position = super::super::Position::Sticky;
                    style.inset.start = Length::Px(0.0);
                }),
            )
            .unwrap();
        let inner = tree
            .spawn_child(
                sticky,
                NodeKind::Box,
                NodeStyle {
                    overflow_y: Overflow::Scroll,
                    ..sized(80.0, 65.0)
                },
            )
            .unwrap();
        tree.spawn_child(inner, NodeKind::Box, sized(80.0, 180.0))
            .unwrap();
        tree.set_transform(
            inner,
            crate::Transform2d {
                rotate_x: 0.4,
                rotate_y: -0.55,
                perspective: 200.0,
                ..Default::default()
            },
        )
        .unwrap();
        layout(&mut tree);

        let root_limit = tree.scroll_limit(root);
        let inner_limit = tree.scroll_limit(inner);
        let root_offset = [20.0, 0.0];
        let inner_offset = [0.0, f64::from(inner_limit[1]) - 1.0];
        assert!(tree.write_scroll(root, root_offset, root_limit));
        assert!(tree.write_scroll(inner, inner_offset, inner_limit));
        let point = [25.0, 35.0];
        let seat = tree.seat_stamp(SeatId::PRIMARY);
        let source = source(7);
        let owner = ScrollOwner::physical(root, source);
        tree.start_touch_pan(
            root,
            inner,
            seat,
            ScrollSample {
                source,
                phase: ScrollPhase::Started,
                point,
                delta: [0.0; 2],
                time_ns: 0,
            },
        );
        tree.scroll_motion.sessions.get_mut(&owner).unwrap().state = ScrollSessionState::Fling;
        let inner_lease = tree.session_scroll_lease(owner, inner, 1).unwrap();
        let outer_lease = tree.new_scroll_lease(root, 0, 0).unwrap();
        tree.scroll_motion.tracks.entry(root).or_default().axes[0] = AxisMotion {
            lease: Some(outer_lease),
            owner: None,
            seat,
            mode: ScrollMode::Coast { velocity: 900.0 },
            ..Default::default()
        };
        tree.scroll_motion.tracks.entry(inner).or_default().axes[1] = AxisMotion {
            lease: Some(inner_lease),
            owner: Some(AxisOwner::Session(owner)),
            seat,
            mode: ScrollMode::Coast { velocity: 160.0 },
            ..Default::default()
        };

        let dt = 0.025;
        let (_, x, _) = tick_fling_axis(900.0, root_limit[0], root_offset[0], dt);
        let (_, y, impact) = tick_fling_axis(160.0, inner_limit[1], inner_offset[1], dt);
        let impact = impact.unwrap();
        let receiver = |tree: &UiTree| {
            let (id, velocity) = tree
                .fling_receiver(root, seat.seat, inner, point, [0.0, impact.velocity])
                .unwrap();
            assert_eq!(id, root);
            velocity[1]
        };
        let before = tree.sticky_offset(sticky);
        tree.layout.deferring_sticky_offsets = true;
        tree.write_scroll(root, [x, 0.0], root_limit);
        tree.write_scroll(inner, [0.0, y], inner_limit);
        let stale = receiver(&tree);
        tree.layout.deferring_sticky_offsets = false;
        tree.refresh_sticky_offsets();
        assert_ne!(tree.sticky_offset(sticky), before);
        let fresh = receiver(&tree);
        assert!((fresh - stale).abs() > 0.01, "fresh={fresh}, stale={stale}");
        let (_, expected, _) = tick_fling_axis(fresh, root_limit[1], 0.0, impact.time_left);
        tree.write_scroll(root, root_offset, root_limit);
        tree.write_scroll(inner, inner_offset, inner_limit);

        assert!(tree.tick_scroll_motion(dt));
        assert_eq!(tree.scroll_offset_f64(inner)[1], y);
        let actual = tree.scroll_offset_f64(root)[1];
        assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
    }

    #[test]
    fn releasing_an_axis_chooses_coast_or_rebound_and_reduced_motion_settles_both() {
        let held = ScrollMode::Held { overshoot: 12.0 };
        let rebound = held.release(200.0);
        assert!(matches!(rebound, ScrollMode::Rebound(_)));
        assert_eq!(rebound.overshoot(MAX_OVERSHOOT), 12.0);
        let (stopped, offset, impact) = rebound.tick(50.0, 50.0, 0.0, true);
        assert!(matches!(stopped, ScrollMode::Idle));
        assert_eq!(offset, 50.0);
        assert!(impact.is_none());

        let held = ScrollMode::Held { overshoot: 0.0 };
        let coast = held.release(200.0);
        assert!(matches!(coast, ScrollMode::Coast { velocity: 200.0 }));
        let (stopped, offset, impact) = coast.tick(49.0, 50.0, 0.1, false);
        assert!(matches!(stopped, ScrollMode::Idle));
        assert_eq!(offset, 50.0);
        assert!(impact.is_some_and(|hit| hit.velocity > 0.0 && hit.time_left > 0.0));
    }

    #[test]
    fn transformed_touch_release_clamps_local_fling_and_settles() {
        let (mut tree, root) = page();
        layout(&mut tree);
        assert!(tree.set_scroll_offset(root, [0.0, 50.0]));
        tree.set_transform(
            root,
            crate::Transform2d {
                scale: [0.002; 2],
                rotation: std::f32::consts::FRAC_PI_4,
                ..Default::default()
            },
        )
        .unwrap();
        let mut sample = ScrollSample {
            source: source(4),
            phase: ScrollPhase::Started,
            point: [50.0; 2],
            delta: [0.0; 2],
            time_ns: 0,
        };
        tree.start_touch_pan(root, root, tree.seat_stamp(SeatId::PRIMARY), sample);
        sample.phase = ScrollPhase::Moved;
        sample.delta = [0.0, 0.1];
        sample.time_ns = 8_000_000;
        tree.move_touch_pan(root, sample);
        tree.finish_touch_pan(root, sample.source, sample.time_ns);

        assert!(matches!(
            tree.scroll_motion.tracks[&root].axes[1].mode,
            ScrollMode::Coast { velocity } if velocity == MAX_FLING_SPEED
        ));
        for _ in 0..120 {
            let _ = tree.tick_scroll_motion(1.0 / 60.0);
            assert!(
                tree.visual_scroll_offset(root)
                    .into_iter()
                    .all(f32::is_finite)
            );
        }
        assert_eq!(tree.scroll_offset(root), [0.0, 200.0]);
        assert_eq!(
            tree.surface_wake_demand(root, 2_000_000_000).demand,
            crate::WakeDemand::Parked
        );
    }

    #[test]
    fn fling_at_or_past_the_boundary_impacts_immediately() {
        for (offset, limit, velocity) in [
            (50.0, 50.0, 200.0),
            (55.0, 50.0, 200.0),
            (-55.0, -50.0, -200.0),
        ] {
            let (mode, next, impact) = tick_fling_axis(velocity, limit, offset, 0.1);
            assert!(matches!(mode, ScrollMode::Idle));
            assert_eq!(next, f64::from(limit));
            let impact = impact.unwrap();
            assert_eq!(impact.velocity, velocity);
            assert_eq!(impact.time_left, 0.1);
        }
    }

    #[test]
    fn rebound_uses_angular_frequency_and_settles_after_slow_motion_and_zero_crossings() {
        let slow = Rebound {
            start: 10.0,
            velocity: 0.0,
            elapsed: 0.0,
            response: 1.0,
            damping: 1.0,
        };
        let mode = slow.step(1.0);
        let expected = 20.0 / std::f32::consts::E;
        assert!((mode.overshoot(MAX_OVERSHOOT) - expected).abs() < 0.0001);
        assert!(matches!(slow.step(12.0), ScrollMode::Idle));

        // For damping 1/2 and zero initial velocity, the first zero is at phase 2π/3.
        let oscillating = Rebound {
            response: 8.0,
            damping: 0.5,
            ..slow
        };
        let crossing = std::f32::consts::TAU / (3.0 * 8.0 * 0.75_f32.sqrt());
        let mode = oscillating.step(crossing);
        assert!(mode.overshoot(MAX_OVERSHOOT).abs() < 0.0001);
        let (next, _, _) = mode.tick(0.0, 0.0, 0.05, false);
        assert!(next.overshoot(MAX_OVERSHOOT) < -0.1);
        assert!(matches!(oscillating.step(3.0), ScrollMode::Idle));
    }

    #[test]
    fn live_rebound_reanchors_and_extreme_parameters_park() {
        let (mut tree, root) = page();
        let axis = &mut tree.scroll_motion.tracks.entry(root).or_default().axes[0];
        let old = Rebound {
            start: 36.0,
            velocity: 0.0,
            elapsed: 0.1,
            response: 19.0,
            damping: 1.0,
        };
        axis.mode = ScrollMode::Rebound(old);
        let mut config = tree.scroll_bounce_config(root);
        config.rebound_response = 1.0;
        config.rebound_damping = 0.8;
        assert!(tree.set_scroll_bounce_config(root, config));
        let ScrollMode::Rebound(next) = tree.scroll_motion.tracks[&root].axes[0].mode else {
            panic!()
        };
        assert_eq!(next.elapsed, 0.0);
        assert!((next.sample().0 - old.sample().0).abs() < 1e-5);
        assert!((next.sample().1 - old.sample().1).abs() < 1e-4);
        config.max_overscroll_ratio = 4.0;
        assert!(tree.set_scroll_bounce_config(root, config));
        assert_eq!(tree.scroll_motion.tracks[&root].axes[0].overshoot(), 4.0);
        let mut mode = ScrollMode::Rebound(Rebound {
            response: 0.0001,
            damping: 16.0,
            elapsed: 0.0,
            ..old
        });
        for _ in 0..3600 {
            mode = mode.tick(0.0, 0.0, 1.0 / 60.0, false).0;
        }
        assert!(matches!(mode, ScrollMode::Idle));
    }

    #[test]
    fn nonfinite_rebound_state_settles_without_publishing_overshoot() {
        for rebound in [
            Rebound {
                start: f32::NAN,
                velocity: 0.0,
                elapsed: 0.0,
                response: SPRING,
                damping: 1.0,
            },
            Rebound {
                start: 10.0,
                velocity: f32::INFINITY,
                elapsed: 0.0,
                response: SPRING,
                damping: 1.0,
            },
            Rebound {
                start: 10.0,
                velocity: 0.0,
                elapsed: f64::NAN,
                response: SPRING,
                damping: 1.0,
            },
        ] {
            let mode = ScrollMode::Rebound(rebound);
            assert!(mode.overshoot(MAX_OVERSHOOT).is_finite());
            let (next, offset, impact) = mode.tick(20.0, 20.0, 0.01, false);
            assert!(matches!(next, ScrollMode::Idle));
            assert_eq!(offset, 20.0);
            assert!(impact.is_none());
        }
    }

    #[test]
    fn wheel_glide_retargets_without_resetting_velocity() {
        let (mut tree, root) = page();
        layout(&mut tree);
        tree.set_wheel_glide(root, true);
        assert!(wheel(&mut tree, root, 80.0));
        assert_eq!(tree.scroll_offset(root)[1], 0.0);
        assert!(tree.tick_scroll_motion(0.025));
        let before = tree.scroll_offset(root)[1];
        let motion = tree.scroll_motion.tracks[&root].axes[1];
        assert!(before > 0.0 && before < 80.0);
        assert!(wheel_velocity(motion) > 0.0);

        assert!(wheel(&mut tree, root, 60.0));
        assert!(wheel(&mut tree, root, -30.0));
        let next = tree.scroll_motion.tracks[&root].axes[1];
        assert_eq!(wheel_velocity(next), wheel_velocity(motion));
        assert_eq!(next.lease, motion.lease);
        assert_eq!(tree.scroll_offset(root)[1], before);
        let _ = tree.tick_scroll_motion(1.0);
        assert_eq!(tree.scroll_offset(root)[1], 110.0);
        assert!(tree.scroll_write_lease(root, 1).is_none());
        assert!(!tree.scroll_motion.running());
    }

    #[test]
    fn prepend_compensation_translates_the_active_glide() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle {
                flex_direction: FlexDirection::Column,
                overflow_y: Overflow::Scroll,
                overflow_anchor: crate::layout::OverflowAnchor::None,
                ..sized(100.0, 100.0)
            },
        );
        let anchor = tree
            .spawn_child(root, NodeKind::Box, sized(100.0, 300.0))
            .unwrap();
        layout(&mut tree);
        assert!(tree.set_scroll_offset(root, [0.0, 60.0]));
        tree.set_wheel_glide(root, true);
        assert!(wheel(&mut tree, root, 40.0));
        let _ = tree.tick_scroll_motion(0.03);
        let before = tree.paint_bounds(anchor).unwrap();
        let motion = tree.scroll_motion.tracks[&root].axes[1];
        let prepend = tree
            .spawn_child(root, NodeKind::Box, sized(100.0, 30.0))
            .unwrap();
        tree.reorder_children(root, &[prepend, anchor]).unwrap();
        layout(&mut tree);
        assert!(tree.compensate_prepend(root, [0.0, 30.0]));
        let after = tree.paint_bounds(anchor).unwrap();
        assert!(
            (after.y - before.y).abs() < 0.0001,
            "{before:?} -> {after:?}"
        );
        assert_eq!(
            wheel_velocity(tree.scroll_motion.tracks[&root].axes[1]),
            wheel_velocity(motion)
        );
        assert_eq!(tree.scroll_write_lease(root, 1), motion.lease);
        let _ = tree.tick_scroll_motion(1.0);
        assert_eq!(tree.scroll_offset(root)[1], 130.0);
    }

    #[test]
    fn fling_and_rebound_match_across_tick_partitions() {
        fn sample(chunks: &[f32], boundary: Option<OverscrollBehavior>) -> [f32; 4] {
            let (mut tree, root) = page();
            let scroller = boundary.map_or(root, |overscroll_behavior| {
                let scroller = tree
                    .spawn_child(
                        tree.children(root)[0],
                        NodeKind::Box,
                        NodeStyle {
                            overflow_y: Overflow::Scroll,
                            overscroll_behavior,
                            ..sized(100.0, 60.0)
                        },
                    )
                    .unwrap();
                tree.spawn_child(scroller, NodeKind::Box, sized(100.0, 85.0))
                    .unwrap();
                scroller
            });
            layout(&mut tree);
            let finger = PointerId::Touch(5);
            for (phase, point) in [
                (PointerPhase::Down(PointerButton::Primary), [20.0, 60.0]),
                (PointerPhase::Move([0.0, -9.0]), [20.0, 51.0]),
                (PointerPhase::Move([0.0, -8.0]), [20.0, 43.0]),
                (PointerPhase::Up(PointerButton::Primary), [20.0, 43.0]),
            ] {
                tree.tick_caret(0.008);
                let _ = tree.dispatch(root, phase.at(finger, point), Default::default());
            }
            for &dt in chunks {
                let _ = tree.tick_animations(dt);
            }
            [
                tree.scroll_offset(scroller)[1],
                tree.visual_scroll_offset(scroller)[1],
                tree.scroll_offset(root)[1],
                tree.visual_scroll_offset(root)[1],
            ]
        }
        for boundary in [
            None,
            Some(OverscrollBehavior::Auto),
            Some(OverscrollBehavior::Contain),
        ] {
            let once = sample(&[0.032], boundary);
            let split = sample(&[0.008; 4], boundary);
            assert!(
                once.into_iter()
                    .zip(split)
                    .all(|(first, second)| (first - second).abs() < 0.0001),
                "{once:?} != {split:?}"
            );
            match boundary {
                Some(OverscrollBehavior::Contain) => {
                    assert_eq!(once[0], 25.0);
                    assert!(once[1] > once[0]);
                    assert_eq!(once[2], 0.0);
                }
                Some(OverscrollBehavior::Auto) => {
                    assert_eq!(once[0], 25.0);
                    assert_eq!(once[0], once[1]);
                    assert!(once[2] > 0.0);
                    assert_eq!(once[2], once[3]);
                }
                _ => {
                    assert!(once[0] > 17.0);
                    assert_eq!(once[0], once[1]);
                }
            }
        }
    }

    #[test]
    fn scroll_writes_and_anchoring_resolve_leases_by_axis() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle {
                overflow_x: Overflow::Scroll,
                overflow_y: Overflow::Scroll,
                ..sized(100.0, 100.0)
            },
        );
        tree.spawn_child(root, NodeKind::Box, sized(300.0, 300.0))
            .unwrap();
        layout(&mut tree);
        let vertical = source(1);
        let horizontal = source(2);
        assert!(
            scroll(
                &mut tree,
                root,
                vertical,
                ScrollPhase::Started,
                [0.0, 10.0],
                0
            )
            .consumed
        );
        let vertical_lease = tree.scroll_write_lease(root, 1).unwrap();
        assert!(tree.write_anchored_scroll(root, [5.0; 2]));
        assert_eq!(tree.scroll_offset(root), [5.0, 10.0]);
        assert_eq!(tree.scroll_write_lease(root, 1), Some(vertical_lease));
        assert!(
            scroll(
                &mut tree,
                root,
                horizontal,
                ScrollPhase::Started,
                [10.0, 0.0],
                1
            )
            .consumed
        );
        let horizontal_lease = tree.scroll_write_lease(root, 0).unwrap();
        assert!(tree.reveal_scroll_by(root, [0.0, 20.0]));
        assert_eq!(tree.scroll_offset(root), [15.0, 30.0]);
        assert_eq!(tree.scroll_write_lease(root, 1), None);
        assert_eq!(tree.scroll_write_lease(root, 0), Some(horizontal_lease));
        let _ = scroll(&mut tree, root, horizontal, ScrollPhase::Ended, [0.0; 2], 2);
        assert!(tree.scroll_motion.tracks.is_empty());
    }

    #[test]
    fn scroll_overflow_deadzone_is_monotonic_and_normalizes_ulp_noise() {
        let scales = [0.25, 0.5, 1.0, 1.25, 1.5, 1.75, 2.0, 4.0, 50.0, 100.0];
        for pair in scales.windows(2) {
            let a = scroll_overflow_deadzone(pair[0]);
            let b = scroll_overflow_deadzone(pair[1]);
            assert!(
                a >= b
                    && b >= MIN_SCROLL_OVERFLOW_DEADZONE_DP
                    && a <= MAX_SCROLL_OVERFLOW_DEADZONE_DP,
                "deadzone must decrease monotonically with scale: {pair:?} -> {a} vs {b}"
            );
        }
        assert_eq!(
            scroll_overflow_deadzone(0.0),
            MAX_SCROLL_OVERFLOW_DEADZONE_DP
        );
        assert_eq!(
            scroll_overflow_deadzone(-2.0),
            MAX_SCROLL_OVERFLOW_DEADZONE_DP
        );
        assert_eq!(
            scroll_overflow_deadzone(f32::NAN),
            MAX_SCROLL_OVERFLOW_DEADZONE_DP
        );
        assert_eq!(effective_scroll_overflow(f32::NAN, 1.25), 0.0);
        assert_eq!(effective_scroll_overflow(f32::INFINITY, 1.25), 0.0);

        // Exact Gallery 1.25x 1-ULP residue (~3.0517578e-5 dp) collapses to +0.0 across all scales.
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 4.0] {
            assert_eq!(effective_scroll_overflow(3.0517578e-5, scale), 0.0);
            assert_eq!(
                effective_scroll_overflow(-3.0517578e-5, scale).to_bits(),
                0.0_f32.to_bits()
            );
            assert_eq!(effective_scroll_overflow(1.0, scale), 1.0);
            assert_eq!(effective_scroll_overflow(-1.0, scale), -1.0);
        }
        // Exact half-pixel boundary at 1.0x (0.5 dp) is preserved verbatim for auto-gutter hysteresis.
        assert_eq!(effective_scroll_overflow(0.5, 1.0), 0.5);
        assert_eq!(effective_scroll_overflow(0.499, 1.0), 0.0);
        assert_eq!(effective_scroll_overflow(0.4, 1.25), 0.4);
        assert_eq!(effective_scroll_overflow(0.39, 1.25), 0.0);
    }

    #[test]
    fn sub_pixel_ulp_overflow_never_triggers_gutter_scroll_or_bounce() {
        let mut tree = UiTree::new();
        tree.set_reduced_motion(false);
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle {
                overflow_y: Overflow::Auto,
                flex_direction: FlexDirection::Column,
                width: Length::Px(304.0),
                height: Length::Px(308.59998),
                ..NodeStyle::default()
            },
        );
        // Reproduces exact live 1.25x Gallery PopoverContent geometry:
        // 285.80002 + 22.8 = 308.600006 -> raw Taffy scroll_height = 3.0517578e-5 dp (1 f32 ULP).
        tree.spawn_child(
            root,
            NodeKind::Box,
            NodeStyle {
                width: Length::Percent(100.0),
                height: Length::Px(285.80002),
                flex_shrink: 0.0,
                ..NodeStyle::default()
            },
        )
        .unwrap();
        let badge = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle {
                    width: Length::Percent(100.0),
                    height: Length::Px(22.8),
                    flex_shrink: 0.0,
                    ..NodeStyle::default()
                },
            )
            .unwrap();
        let surface = fret_render::UiSurface::ScreenOverlay {
            width: 400.0,
            height: 480.0,
            scale_factor: 1.25,
        };
        tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 480.0])).for_surface(surface));

        assert_eq!(tree.scroll_limit(root), [0.0, 0.0]);
        assert_eq!(tree.can_scroll(root), [false, false]);
        // Auto-gutter must NOT activate (content width stays full 304.0, not 292.0).
        assert_eq!(tree.content_bounds(root).unwrap().width, 304.0);
        assert_eq!(tree.local_bounds(badge).unwrap().width, 304.0);

        // Dispatch both discrete wheel and phased trackpad scroll events; neither scroll offset nor
        // bounce overshoot may budge from 0.0.
        let wheel = PointerPhase::Wheel([0.0, -48.0], Modifiers::default())
            .at(PointerId::Mouse, [150.0, 150.0]);
        let _ = tree.dispatch(root, wheel, DispatchOptions::default());
        let _ = tree.tick_scroll_motion(1.0 / 60.0);
        assert_eq!(tree.scroll_offset(root), [0.0, 0.0]);
        assert_eq!(tree.visual_scroll_offset(root), [0.0, 0.0]);

        let _ = scroll(
            &mut tree,
            root,
            source(7),
            ScrollPhase::Started,
            [0.0, -24.0],
            0,
        );
        let _ = scroll(
            &mut tree,
            root,
            source(7),
            ScrollPhase::Moved,
            [0.0, -24.0],
            1,
        );
        let _ = tree.tick_scroll_motion(1.0 / 60.0);
        assert_eq!(tree.scroll_offset(root), [0.0, 0.0]);
        assert_eq!(tree.visual_scroll_offset(root), [0.0, 0.0]);
        let _ = scroll(&mut tree, root, source(7), ScrollPhase::Ended, [0.0; 2], 2);
        assert_eq!(tree.visual_scroll_offset(root), [0.0, 0.0]);

        // Increasing child height by 1.0 dp restores exact legitimate scrolling.
        tree.node_mut(badge)
            .unwrap()
            .edit_style(|style| style.height = Length::Px(23.8))
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([400.0, 480.0])).for_surface(surface));
        assert!((tree.scroll_limit(root)[1] - 1.0).abs() < 1e-3);
        assert_eq!(tree.can_scroll(root), [false, true]);
        assert!(tree.set_scroll_offset(root, [0.0, 1.0]));
        assert!((tree.scroll_offset(root)[1] - 1.0).abs() < 1e-3);
    }
}
