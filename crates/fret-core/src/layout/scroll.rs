//! Scroll limits, retained motion tracks and input session state.

use crate::{
    GestureId, InputDeviceId, NodeId, OccupantId, PhysicalSequenceId, PointerId, ScrollSample,
    ScrollSessionState, ScrollSourceId, ScrollWriteLease, SeatStamp,
};
use rustc_hash::FxHashMap;
use slotmap::SparseSecondaryMap;
use std::collections::VecDeque;
use std::time::Duration;

pub use crate::behaviors::ScrollBounceConfig;

mod chain;
mod dispatch;
mod offset;
mod physics;
mod session;
#[cfg(test)]
mod tests;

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

fn axis_vector(axis: usize, value: f32) -> [f32; 2] {
    std::array::from_fn(|index| if index == axis { value } else { 0.0 })
}
