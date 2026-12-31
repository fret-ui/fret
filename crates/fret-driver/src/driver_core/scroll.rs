use crate::driver_core::Instant;

use std::{collections::HashMap, time::Duration};

use fret_core::input::{
    InputDeviceId, PhysicalSequenceId, PointerPhase as Mouse, ScrollPhase, ScrollSample,
    ScrollSessionState, ScrollSourceId,
};
use fret_core::{InputEvent, Modifiers, PointerId};

#[cfg(any(target_os = "windows", test))]
use super::pointer::PlatformDevice;
use super::pointer::PointerSequences;
use crate::SurfaceId;

/// Maximum gap for joining momentum or unphased samples to a preceding gesture.
pub const MOMENTUM_HANDOFF_WINDOW: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WheelDirection {
    axis: usize,
    positive: bool,
}

impl WheelDirection {
    fn from_delta(delta: [f32; 2]) -> Option<Self> {
        let delta = delta.map(|step| if step.is_finite() { step } else { 0.0 });
        let axis = usize::from(delta[1].abs() > delta[0].abs());
        (delta[axis] != 0.0).then_some(Self {
            axis,
            positive: delta[axis] > 0.0,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct EndedWheel {
    at: Instant,
    point: [f32; 2],
    direction: WheelDirection,
    surface: Option<crate::SurfaceId>,
}

impl EndedWheel {
    fn near(self, point: [f32; 2]) -> bool {
        let [dx, dy] = [point[0] - self.point[0], point[1] - self.point[1]];
        dx * dx + dy * dy <= 4.0
    }
}

#[derive(Debug, Default, Clone, Copy)]
enum TrackpadState {
    #[default]
    Idle,
    Fingers(Option<WheelDirection>),
    UnphasedActive {
        at: Instant,
        point: [f32; 2],
    },
    Ended(EndedWheel),
    FingerEnded(Instant),
    AwaitingDirection(EndedWheel),
    Momentum,
    RetiredTail(Instant),
    Restart,
}

/// How the native adapter reports finger motion and inertial scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollMotion {
    /// Use the supplied gesture phases directly.
    Direct,
    /// Group precision deltas into gestures using an inactivity deadline.
    UnphasedPrecision,
    /// Infer a momentum continuation from timing, position, and direction.
    InferMomentum,
    /// Finger phase that can hand its sequence to explicit native momentum.
    FingerWithMomentum,
    /// Native inertial phase continuing an earlier finger sequence.
    Momentum,
}

/// The phase and delivery decision for a native trackpad sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackpadOutcome {
    /// Scroll phase after the active gesture's momentum handoff.
    pub phase: ScrollPhase,
    /// Whether the sample belongs to a retired gesture and should be discarded.
    pub swallow: bool,
}

/// Tracks independent scroll sequences across devices, pointers, and surface changes.
#[derive(Debug, Default)]
pub struct TrackpadHandoff {
    streams: HashMap<(InputDeviceId, PointerId), TrackpadStream>,
}

/// Momentum and interruption state for one device and pointer pair.
#[derive(Debug, Default)]
pub struct TrackpadStream {
    state: TrackpadState,
    sequence: Option<PhysicalSequenceId>,
    interrupted: bool,
    cursor_displaced: bool,
    pane_handoff_target: Option<crate::SurfaceId>,
}

impl TrackpadHandoff {
    /// Retires active sequences and returns newly retired sources for cancellation.
    pub fn retire(&mut self, now: Instant) -> Vec<ScrollSourceId> {
        let mut retired = Vec::new();
        self.streams.retain(|&(device, pointer), stream| {
            let Some(sequence) = stream.sequence else {
                return false;
            };
            if !matches!(stream.state, TrackpadState::RetiredTail(_)) {
                stream.retire(now);
                retired.push(ScrollSourceId {
                    device,
                    pointer,
                    sequence,
                });
            }
            true
        });
        retired
    }

    /// Retires only the stream whose current sequence matches the supplied source.
    pub fn retire_source(&mut self, source: ScrollSourceId, now: Instant) {
        if let Some(stream) = self.streams.get_mut(&(source.device, source.pointer))
            && stream.sequence == Some(source.sequence)
        {
            stream.retire(now);
        }
    }

    /// Suppresses a blocked gesture's tail, removing its stream on a terminal sample.
    pub fn block_sample(
        &mut self,
        input: &mut PointerSequences<impl Copy + Default>,
        key: (InputDeviceId, PointerId),
        phase: ScrollPhase,
        now: Instant,
    ) {
        if matches!(phase, ScrollPhase::Ended | ScrollPhase::Cancelled) {
            self.streams.remove(&key);
            return;
        }
        let stream = self.streams.entry(key).or_default();
        if phase == ScrollPhase::Started || stream.sequence.is_none() {
            stream.sequence = Some(input.sequence());
        }
        stream.state = TrackpadState::RetiredTail(now);
    }

    /// Marks every stream as interrupted by another input action.
    pub fn interrupt(&mut self) {
        for stream in self.streams.values_mut() {
            stream.interrupt();
        }
    }

    /// Interrupts the mouse scroll stream for one device.
    pub fn interrupt_device(&mut self, device: InputDeviceId) {
        if let Some(stream) = self.streams.get_mut(&(device, PointerId::Mouse)) {
            stream.interrupt();
        }
    }

    /// Returns the sequence identity retained for a device and pointer, if present.
    pub fn source(&self, (device, pointer): (InputDeviceId, PointerId)) -> Option<ScrollSourceId> {
        let sequence = self.streams.get(&(device, pointer))?.sequence?;
        Some(ScrollSourceId {
            device,
            pointer,
            sequence,
        })
    }

    /// Maps a native cursor observation to the device's mouse stream for handoff checks.
    pub fn cursor_moved(
        &mut self,
        device: InputDeviceId,
        position: impl Into<[f64; 2]>,
        mapping: fret_render::SurfaceMapping,
    ) {
        if let Some(stream) = self.streams.get_mut(&(device, PointerId::Mouse)) {
            stream.cursor_moved(position, mapping);
        }
    }

    /// Records a surface transition for streams awaiting a possible momentum continuation.
    pub fn pane_switched(&mut self, previous: SurfaceId, target: SurfaceId) {
        for stream in self.streams.values_mut() {
            stream.pane_switched(previous, target);
        }
    }

    /// Returns the earliest inactivity deadline among active unphased gestures.
    pub fn next_unphased_deadline(&self) -> Option<Instant> {
        self.streams
            .values()
            .filter_map(|stream| match stream.state {
                TrackpadState::UnphasedActive { at, .. } if stream.sequence.is_some() => {
                    Some(at + MOMENTUM_HANDOFF_WINDOW)
                }
                _ => None,
            })
            .min()
    }

    /// Removes idle unphased gestures and returns their source identities and last points.
    pub fn expire_unphased(&mut self, now: Instant) -> Vec<(ScrollSourceId, [f32; 2])> {
        let mut expired = Vec::new();
        self.streams.retain(|&(device, pointer), stream| {
            let TrackpadState::UnphasedActive { at, point } = stream.state else {
                return true;
            };
            if now.saturating_duration_since(at) >= MOMENTUM_HANDOFF_WINDOW {
                if let Some(sequence) = stream.sequence {
                    expired.push((
                        ScrollSourceId {
                            device,
                            pointer,
                            sequence,
                        },
                        point,
                    ));
                }
                false
            } else {
                true
            }
        });
        expired
    }

    /// Normalizes a native scroll event, omitting unrelated input and suppressed gesture tails.
    #[allow(clippy::too_many_arguments)]
    pub fn sample(
        &mut self,
        input: &mut PointerSequences<impl Copy + Default>,
        (device, pointer): (InputDeviceId, PointerId),
        phase: Mouse,
        point: [f32; 2],
        surface: Option<SurfaceId>,
        now: Instant,
        motion: ScrollMotion,
        retired_overlay: impl Fn(Option<SurfaceId>) -> bool,
    ) -> Option<NativeScroll> {
        let key = (device, pointer);
        let (sequence, phase, delta, modifiers, state) = match phase {
            Mouse::Wheel(delta, modifiers) => {
                if self.streams.get(&key).is_some_and(|stream| {
                    matches!(stream.state, TrackpadState::UnphasedActive { .. })
                }) {
                    self.streams.remove(&key);
                }
                (input.sequence(), ScrollPhase::Moved, delta, modifiers, None)
            }
            Mouse::TrackpadScroll(delta, modifiers, phase) => {
                let stream = self.streams.entry(key).or_default();
                if motion == ScrollMotion::UnphasedPrecision {
                    let phase = if let TrackpadState::RetiredTail(last) = stream.state {
                        if now.saturating_duration_since(last) >= MOMENTUM_HANDOFF_WINDOW {
                            stream.state = TrackpadState::UnphasedActive { at: now, point };
                            stream.interrupted = false;
                            ScrollPhase::Started
                        } else {
                            stream.state = TrackpadState::RetiredTail(now);
                            return None;
                        }
                    } else if let TrackpadState::UnphasedActive { at, .. } = stream.state
                        && stream.sequence.is_some()
                        && now.saturating_duration_since(at) < MOMENTUM_HANDOFF_WINDOW
                        && !stream.interrupted
                    {
                        stream.state = TrackpadState::UnphasedActive { at: now, point };
                        ScrollPhase::Moved
                    } else {
                        stream.state = TrackpadState::UnphasedActive { at: now, point };
                        stream.interrupted = false;
                        ScrollPhase::Started
                    };
                    let sequence = match (phase, stream.sequence) {
                        (ScrollPhase::Started, _) | (_, None) => input.sequence(),
                        (_, Some(sequence)) => sequence,
                    };
                    stream.sequence = Some(sequence);
                    (
                        sequence,
                        phase,
                        delta,
                        modifiers,
                        Some(ScrollSessionState::Direct),
                    )
                } else {
                    let phase = if motion == ScrollMotion::Momentum {
                        stream.momentum_phase(phase, now)?
                    } else if motion == ScrollMotion::FingerWithMomentum
                        && !matches!(stream.state, TrackpadState::RetiredTail(_))
                    {
                        stream.state = if phase == ScrollPhase::Ended && stream.sequence.is_some() {
                            TrackpadState::FingerEnded(now)
                        } else {
                            TrackpadState::Idle
                        };
                        phase
                    } else if motion == ScrollMotion::InferMomentum
                        || matches!(stream.state, TrackpadState::RetiredTail(_))
                    {
                        let outcome =
                            stream.phase(phase, delta, point, surface, now, retired_overlay);
                        if outcome.swallow {
                            if stream.sequence.is_none() {
                                self.streams.remove(&key);
                            }
                            return None;
                        }
                        outcome.phase
                    } else {
                        phase
                    };
                    let sequence = match (phase, stream.sequence) {
                        (ScrollPhase::Started, _) | (ScrollPhase::Moved, None) => input.sequence(),
                        (_, Some(sequence)) => sequence,
                        _ => return None,
                    };
                    let phase = if phase == ScrollPhase::Moved && stream.sequence.is_none() {
                        ScrollPhase::Started
                    } else {
                        phase
                    };
                    let state = match stream.state {
                        TrackpadState::Ended(_)
                        | TrackpadState::AwaitingDirection(_)
                        | TrackpadState::FingerEnded(_) => ScrollSessionState::AwaitMomentum,
                        TrackpadState::Momentum => ScrollSessionState::NativeMomentum,
                        _ => ScrollSessionState::Direct,
                    };
                    if matches!(phase, ScrollPhase::Started | ScrollPhase::Moved)
                        || state == ScrollSessionState::AwaitMomentum
                    {
                        stream.sequence = Some(sequence);
                    } else {
                        self.streams.remove(&key);
                    }
                    (sequence, phase, delta, modifiers, Some(state))
                }
            }
            _ => return None,
        };
        Some(NativeScroll {
            sample: ScrollSample {
                source: ScrollSourceId {
                    device,
                    pointer,
                    sequence,
                },
                phase,
                delta,
                point,
                time_ns: input.time_ns(now),
            },
            modifiers,
            state,
        })
    }
}

/// Normalized wheel or trackpad input carrying its physical sequence through routing.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct NativeScroll {
    /// Source identity, timestamp, position, displacement, and gesture phase.
    pub sample: ScrollSample,
    /// Modifier keys held when the native sample arrived.
    pub modifiers: Modifiers,
    /// `None` denotes a discrete wheel tick.
    pub state: Option<ScrollSessionState>,
}

impl NativeScroll {
    /// Associates a sample with its modifiers and optional trackpad session state.
    pub fn new(
        sample: ScrollSample,
        modifiers: Modifiers,
        state: Option<ScrollSessionState>,
    ) -> Self {
        Self {
            sample,
            modifiers,
            state,
        }
    }

    /// Builds a terminal cancellation for an existing sequence at the given nanosecond timestamp.
    pub fn cancel(source: ScrollSourceId, time_ns: u64) -> Self {
        Self {
            sample: ScrollSample {
                source,
                phase: ScrollPhase::Cancelled,
                delta: [0.0; 2],
                point: [f32::NAN; 2],
                time_ns,
            },
            modifiers: Modifiers::default(),
            state: Some(ScrollSessionState::Direct),
        }
    }

    /// Projects the sample into a wheel or phased trackpad event for tree dispatch.
    pub fn event(self) -> InputEvent {
        let ScrollSample {
            source,
            phase,
            delta,
            point,
            ..
        } = self.sample;
        match self.state {
            None => Mouse::Wheel(delta, self.modifiers),
            Some(_) => Mouse::TrackpadScroll(delta, self.modifiers, phase),
        }
        .at(source.pointer, point)
    }

    /// Updates position, displacement, and applicable phase from the routed event.
    pub fn routed(mut self, event: &InputEvent) -> Self {
        match *event {
            InputEvent::Wheel { point, delta, .. } => {
                self.sample.point = point;
                self.sample.delta = delta;
            }
            InputEvent::TrackpadScroll {
                point,
                delta,
                phase,
                ..
            } => {
                self.sample.point = point;
                self.sample.delta = delta;
                self.sample.phase = phase;
            }
            _ => {}
        }
        self
    }
}

impl TrackpadStream {
    fn momentum_phase(&mut self, phase: ScrollPhase, now: Instant) -> Option<ScrollPhase> {
        let ongoing = match self.state {
            TrackpadState::FingerEnded(at) => {
                now.saturating_duration_since(at) < MOMENTUM_HANDOFF_WINDOW
            }
            TrackpadState::Momentum => true,
            _ => false,
        };
        if !ongoing || self.sequence.is_none() {
            return None;
        }
        self.state = TrackpadState::Momentum;
        // The OS starts a second phase cycle for momentum on the original Fret sequence.
        Some(if phase == ScrollPhase::Started {
            ScrollPhase::Moved
        } else {
            phase
        })
    }

    fn retire(&mut self, now: Instant) {
        if !matches!(self.state, TrackpadState::RetiredTail(_)) {
            self.state = TrackpadState::RetiredTail(now);
        }
    }

    /// Clears handoff hints while preserving the need to restart an ended gesture.
    pub fn reset(&mut self) {
        self.state = match self.state {
            TrackpadState::Ended(_)
            | TrackpadState::AwaitingDirection(_)
            | TrackpadState::Restart => TrackpadState::Restart,
            _ => TrackpadState::Idle,
        };
        self.interrupted = false;
        self.cursor_displaced = false;
        self.pane_handoff_target = None;
    }

    /// Marks an intervening click or key for the next momentum decision.
    pub fn interrupt(&mut self) {
        // A click or key can retire the scroller between fingers and momentum.
        // At the next wheel sample, only a retired owner can carry this handoff.
        self.interrupted = true;
    }

    /// Flags movement away from the last gesture endpoint after mapping to logical coordinates.
    pub fn cursor_moved(
        &mut self,
        position: impl Into<[f64; 2]>,
        mapping: fret_render::SurfaceMapping,
    ) {
        if let TrackpadState::Ended(ended) | TrackpadState::AwaitingDirection(ended) = self.state
            && !ended.near(mapping.logical_point(position.into().map(|axis| axis as f32)))
        {
            self.cursor_displaced = true;
        }
    }

    /// Remembers the new pane when a gesture ended on the previous surface.
    pub fn pane_switched(&mut self, previous: crate::SurfaceId, target: crate::SurfaceId) {
        if let TrackpadState::Ended(ended) | TrackpadState::AwaitingDirection(ended) = self.state
            && ended.surface == Some(previous)
        {
            self.pane_handoff_target = Some(target);
        }
    }

    fn begin_fingers(&mut self, direction: Option<WheelDirection>) -> TrackpadOutcome {
        self.state = TrackpadState::Fingers(direction);
        self.interrupted = false;
        self.cursor_displaced = false;
        self.pane_handoff_target = None;
        TrackpadOutcome {
            phase: ScrollPhase::Started,
            swallow: false,
        }
    }

    /// Resolves a native phase and decides whether to suppress a retired gesture's tail.
    pub fn phase(
        &mut self,
        phase: ScrollPhase,
        delta: [f32; 2],
        point: [f32; 2],
        surface: Option<crate::SurfaceId>,
        now: Instant,
        retired_overlay: impl Fn(Option<crate::SurfaceId>) -> bool,
    ) -> TrackpadOutcome {
        use TrackpadState::*;
        let direction = WheelDirection::from_delta(delta);
        match (phase, self.state) {
            (ScrollPhase::Moved, RetiredTail(last)) => {
                if now.saturating_duration_since(last) >= MOMENTUM_HANDOFF_WINDOW {
                    return self.begin_fingers(direction);
                }
                self.state = RetiredTail(now);
                TrackpadOutcome {
                    phase,
                    swallow: true,
                }
            }
            (ScrollPhase::Ended | ScrollPhase::Cancelled, RetiredTail(_)) => {
                self.state = Restart;
                self.sequence = None;
                self.interrupted = false;
                TrackpadOutcome {
                    phase,
                    swallow: true,
                }
            }
            (
                ScrollPhase::Started | ScrollPhase::Moved,
                Ended(ended) | AwaitingDirection(ended),
            ) if now.saturating_duration_since(ended.at) < MOMENTUM_HANDOFF_WINDOW
                && direction.is_none_or(|direction| direction == ended.direction) =>
            {
                let retired_owner = ended.surface.or(surface);
                let retired = retired_overlay(retired_owner);
                let cross_surface = retired && ended.surface.is_some() && ended.surface != surface;
                let switched_pane = cross_surface
                    && self.pane_handoff_target.is_some()
                    && self.pane_handoff_target == surface;
                if !(switched_pane || !self.cursor_displaced && ended.near(point))
                    || self.interrupted && !retired
                {
                    return self.begin_fingers(direction);
                }
                self.state = if direction.is_none() {
                    AwaitingDirection(ended)
                } else if cross_surface {
                    RetiredTail(now)
                } else {
                    Momentum
                };
                TrackpadOutcome {
                    phase: ScrollPhase::Moved,
                    swallow: cross_surface,
                }
            }
            (ScrollPhase::Started, _)
            | (
                ScrollPhase::Moved,
                Ended(_) | FingerEnded(_) | AwaitingDirection(_) | Restart | UnphasedActive { .. },
            ) => self.begin_fingers(direction),
            (ScrollPhase::Moved, Idle | Fingers(_)) => {
                if direction.is_some() {
                    self.state = Fingers(direction);
                }
                TrackpadOutcome {
                    phase,
                    swallow: false,
                }
            }
            (ScrollPhase::Moved, Momentum) => TrackpadOutcome {
                phase,
                swallow: false,
            },
            (ScrollPhase::Ended, Fingers(last)) => {
                self.cursor_displaced = false;
                self.pane_handoff_target = None;
                self.state = direction.or(last).map_or(Restart, |direction| {
                    Ended(EndedWheel {
                        at: now,
                        point,
                        direction,
                        surface,
                    })
                });
                TrackpadOutcome {
                    phase,
                    swallow: false,
                }
            }
            (ScrollPhase::Ended, _) => {
                self.state = Restart;
                self.interrupted = false;
                TrackpadOutcome {
                    phase,
                    swallow: false,
                }
            }
            (ScrollPhase::Cancelled, _) => {
                self.state = Idle;
                self.interrupted = false;
                TrackpadOutcome {
                    phase,
                    swallow: false,
                }
            }
        }
    }
}

/// Identifies the specific overlay opening that received a wheel sample.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct WheelOverlay {
    /// Retained surface containing the overlay.
    pub surface: crate::SurfaceId,
    /// Layer root whose opening generation the host checks.
    pub root: fret_core::NodeId,
    /// Generation distinguishing this presentation from a later reopening of the same layer.
    pub opening: u64,
}

impl WheelOverlay {
    /// Identifies the overlay opening hit by a wheel sample.
    pub fn new(surface: crate::SurfaceId, root: fret_core::NodeId, opening: u64) -> Self {
        Self {
            surface,
            root,
            opening,
        }
    }
}

/// Tracks fractional wheel input per device so a closing overlay's remaining
/// scroll samples do not reach the content underneath it.
#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Default)]
pub struct FractionalWheelTail(HashMap<PlatformDevice, (EndedWheel, WheelOverlay)>);

#[cfg(any(target_os = "windows", test))]
impl FractionalWheelTail {
    /// Forgets the last overlay and wheel sample for this device.
    pub fn clear(&mut self, device: PlatformDevice) {
        self.0.remove(&device);
    }

    /// Suppresses a tail sample if the recorded overlay opening is no longer live.
    /// A match requires the same dominant axis and sign, a point within two logical pixels,
    /// and a gap shorter than [`MOMENTUM_HANDOFF_WINDOW`]. A mismatch clears the record.
    pub fn swallow(
        &mut self,
        device: PlatformDevice,
        delta: [f32; 2],
        point: [f32; 2],
        now: Instant,
        overlay_live: impl FnOnce(WheelOverlay) -> bool,
    ) -> bool {
        let compatible = self.0.get(&device).is_some_and(|(last, _)| {
            now.saturating_duration_since(last.at) < MOMENTUM_HANDOFF_WINDOW
                && last.near(point)
                && WheelDirection::from_delta(delta) == Some(last.direction)
        });
        if !compatible {
            self.clear(device);
        }
        self.0
            .get(&device)
            .is_some_and(|&(_, overlay)| !overlay_live(overlay))
    }

    /// Remembers the overlay opening, logical point, time, and dominant wheel direction.
    /// Clears the device's record if either the overlay or direction is absent.
    pub fn record(
        &mut self,
        device: PlatformDevice,
        delta: [f32; 2],
        point: [f32; 2],
        now: Instant,
        overlay: Option<WheelOverlay>,
    ) {
        if let Some((overlay, direction)) = overlay.zip(WheelDirection::from_delta(delta)) {
            self.0.insert(
                device,
                (
                    EndedWheel {
                        at: now,
                        point,
                        direction,
                        surface: Some(overlay.surface),
                    },
                    overlay,
                ),
            );
        } else {
            self.clear(device);
        }
    }
}

#[test]
fn fractional_wheel_tail_is_stationary_directional_and_bounded() {
    let mut tail = FractionalWheelTail::default();
    let current = Instant::now();
    let device = None;
    let overlay = WheelOverlay {
        surface: crate::SurfaceId::ROOT,
        root: fret_core::NodeId::default(),
        opening: 7,
    };
    let delta = [0.0, 2.5];
    let point = [12.0, 24.0];
    tail.record(device, delta, point, current, Some(overlay));
    assert!(!tail.swallow(device, delta, point, current, |owner| {
        assert_eq!(
            (owner.surface, owner.root, owner.opening),
            (overlay.surface, overlay.root, overlay.opening)
        );
        true
    }));
    assert!(tail.swallow(
        device,
        delta,
        [13.0, 24.0],
        current + Duration::from_millis(119),
        |_| false
    ));
    assert!(!tail.swallow(
        device,
        delta,
        point,
        current + Duration::from_millis(120),
        |_| false
    ));
    tail.record(device, delta, point, current, Some(overlay));
    assert!(!tail.swallow(device, [0.0, -2.5], point, current, |_| false));
    tail.record(device, delta, point, current, Some(overlay));
    assert!(!tail.swallow(device, delta, [15.0, 24.0], current, |_| false));
}
