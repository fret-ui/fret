use std::collections::{BTreeMap, BTreeSet, VecDeque};

use fret_core::input::{ChangeSource, SeatId};
use fret_core::{
    ClockDomain, NodeId, WakeDemand,
    behaviors::{CurveTrack, MotionSample, TransitionSpec},
};

use super::*;
use crate::{blueprint::SpanCheck, motion::FINITE_MOTION_SECONDS};

/// A channel in the paint player's sample space (premultiplied for colors).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose([f32; 4]);

impl Pose {
    pub(crate) fn new(lanes: [f32; 4]) -> Option<Self> {
        lanes.into_iter().all(f32::is_finite).then_some(Self(lanes))
    }

    pub(crate) fn lanes(self) -> [f32; 4] {
        self.0
    }

    fn rest(self) -> MotionSample {
        MotionSample {
            position: self.0,
            velocity: [0.0; 4],
        }
    }
}

/// Candidate-side inputs for a property transition or an outgoing keyframe track.
#[derive(Clone, Copy)]
pub(crate) struct Channel {
    pub current: Pose,
    pub resting: Pose,
}

/// The mount assigns a never-reused occupant ID before a candidate's node allocation.
/// At publication the mount binds this ID to its live node or frozen paint sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Generation {
    Live(u64),
    Staged(usize),
}

/// Resolves only preflighted generations and paint values in the enclosing instance.
pub(crate) trait Candidate {
    /// Entrances bind candidate live generations. Exits bind retiring old generations.
    fn generation(&mut self, site: &str, phase: Phase) -> Option<Generation>;

    fn interrupted_generation(&self, _site: &str) -> Option<Generation> {
        None
    }

    fn channel(
        &mut self,
        generation: Generation,
        phase: Phase,
        property: MotionProperty,
    ) -> Checked<Channel>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    pub node: NodeId,
    pub source: ChangeSource,
    pub seat: SeatId,
    pub privacy_generation: u64,
}

/// These effects belong to the paint/observation side of a single accepted commit.
/// Outgoing channels drive a frozen sample for their generation until its final release.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event<'a> {
    Paint {
        epoch: u64,
        phase: Phase,
        generation: Generation,
        property: MotionProperty,
        pose: Pose,
    },
    Release {
        epoch: u64,
        phase: Phase,
        generation: Generation,
        property: MotionProperty,
    },
    Marker {
        epoch: u64,
        id: MarkerId,
        origin: Origin,
        target: Option<Generation>,
        crossing: Duration,
        event: &'a AuthoredMarkerEvent,
    },
    ReleaseExit {
        epoch: u64,
        generation: Generation,
    },
    Settled {
        epoch: u64,
    },
}

#[derive(Default)]
pub(crate) struct Runtime {
    previous: Option<SmolStr>,
    epoch: u64,
    now: Duration,
    active: Option<Playback>,
}

/// Owned preflight result. Dropping it leaves the live clock and epoch untouched.
#[derive(Debug)]
pub(crate) struct Prepared {
    expected: Option<SmolStr>,
    epoch: u64,
    next: SmolStr,
    transition: Option<Scheduled>,
}

impl Prepared {
    pub(crate) fn rebind(&mut self, live: impl Fn(usize) -> Generation) {
        let Some(schedule) = &mut self.transition else {
            return;
        };
        let bind = |generation| match generation {
            Generation::Live(_) => generation,
            Generation::Staged(index) => live(index),
        };
        for track in &mut schedule.tracks {
            track.generation = bind(track.generation);
            track.interrupted = track.interrupted.map(bind);
        }
        for marker in &mut schedule.markers {
            marker.target = marker.target.map(bind);
        }
        for (generation, _) in &mut schedule.exits {
            *generation = bind(*generation);
        }
        for generation in &mut schedule.enters {
            *generation = bind(*generation);
        }
    }

    pub(crate) fn mark_evicted(&mut self, evicted: impl Fn(Generation) -> bool) {
        if let Some(schedule) = &mut self.transition {
            schedule.mark_evicted(evicted);
        }
    }

    pub(crate) fn changes_state(&self) -> bool {
        self.transition.is_some()
    }

    /// Old generations whose frozen paint can be reserved during preflight.
    pub(crate) fn retiring(&self) -> impl Iterator<Item = Generation> + '_ {
        self.transition
            .iter()
            .flat_map(|schedule| schedule.exits.iter().map(|&(generation, _)| generation))
    }

    pub(crate) fn writers(&self) -> impl Iterator<Item = (Generation, Phase, MotionProperty)> + '_ {
        self.transition.iter().flat_map(|schedule| {
            schedule
                .tracks
                .iter()
                .map(|track| (track.generation, track.phase, track.property))
        })
    }
}

#[derive(Debug, Default)]
struct Scheduled {
    evicted: Vec<Generation>,
    tracks: Vec<Running>,
    markers: VecDeque<PendingMarker>,
    exits: Vec<(Generation, Duration)>,
    enters: Vec<Generation>,
    handoff: Handoff,
    exit_cap: Duration,
}

struct Playback {
    from: SmolStr,
    start: Duration,
    origin: Origin,
    schedule: Scheduled,
}

#[derive(Debug)]
struct PendingMarker {
    id: MarkerId,
    target: Option<Generation>,
    at: Duration,
    event: AuthoredMarkerEvent,
    terminal: bool,
    track: Option<usize>,
    enter: bool,
}

struct BoundTrack {
    generation: Generation,
    interrupted: Option<Generation>,
    channels: Vec<BoundChannel>,
}

struct BoundChannel {
    property: MotionProperty,
    initial: Option<Pose>,
    frames: Box<[PoseStop]>,
}

#[derive(Debug, Clone, Copy)]
struct PoseStop {
    offset: f32,
    pose: Pose,
}

#[derive(Debug)]
struct Segment {
    at: Duration,
    target: Pose,
    curve: Option<CurveTrack>,
}

impl Segment {
    fn sample(&self, elapsed: Duration) -> MotionSample {
        self.curve.as_ref().map_or_else(
            || self.target.rest(),
            |curve| curve.sample_at(elapsed.saturating_sub(self.at)),
        )
    }

    fn end(&self) -> Duration {
        self.at.saturating_add(
            self.curve
                .as_ref()
                .map_or(Duration::ZERO, CurveTrack::duration),
        )
    }
}

#[derive(Debug)]
struct Running {
    source: usize,
    phase: Phase,
    generation: Generation,
    interrupted: Option<Generation>,
    property: MotionProperty,
    at: Duration,
    duration: Duration,
    until: Duration,
    curve: Curve,
    initial: Option<Pose>,
    frames: Box<[PoseStop]>,
    segments: Vec<Segment>,
}

impl Runtime {
    pub(crate) fn busy(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn wake(&self, clock: ClockDomain, host_now: u64) -> WakeDemand {
        let Some(active) = &self.active else {
            return WakeDemand::Parked;
        };
        if clock == ClockDomain::Sim {
            return WakeDemand::ContinuousFrame;
        }
        let elapsed = self.now.saturating_sub(active.start);
        let schedule = &active.schedule;
        let marker = schedule.markers.front().map(|marker| marker.at);
        if marker.is_some_and(|at| at <= elapsed) {
            // The cue queue rejected a due marker. Retry after the host drains it.
            return WakeDemand::ContinuousFrame;
        }
        let mut next = marker
            .into_iter()
            .chain(schedule.exits.iter().map(|&(_, at)| at))
            .min();
        for track in &schedule.tracks {
            let Some(at) = track.next_wake(elapsed) else {
                return WakeDemand::ContinuousFrame;
            };
            next = Some(next.map_or(at, |pending| pending.min(at)));
        }
        next.map_or(WakeDemand::Parked, |at| {
            let delay = at.saturating_sub(elapsed).as_nanos();
            WakeDemand::OneShotDeadline {
                deadline_ns: host_now.saturating_add(delay.min(u128::from(u64::MAX)) as u64),
            }
        })
    }

    pub(crate) fn bound_generations(&self) -> impl Iterator<Item = Generation> + '_ {
        self.active.iter().flat_map(|active| {
            let schedule = &active.schedule;
            schedule
                .enters
                .iter()
                .copied()
                .chain(schedule.exits.iter().map(|&(generation, _)| generation))
        })
    }

    pub(crate) fn generations(&self) -> impl Iterator<Item = Generation> + '_ {
        // A cue waiting for queue capacity can outlive its exit's paint lease.
        self.bound_generations()
            .chain(self.active.iter().flat_map(|active| {
                active
                    .schedule
                    .markers
                    .iter()
                    .filter_map(|marker| marker.target)
            }))
    }

    pub(crate) fn matches_reload(&self, previous: &Program, next: &Program) -> bool {
        let Some(to) = self.previous.as_deref() else {
            return true;
        };
        if !next.cases.contains_key(to) {
            return false;
        }
        self.active.as_ref().is_none_or(|active| {
            let from = &active.from;
            previous
                .edge_for_cases(from, to)
                .zip(next.edge_for_cases(from, to))
                .is_some_and(|(old, new)| previous.same_edge(old, next, new))
        })
    }

    pub(crate) fn prepare(
        &self,
        program: &Program,
        value: &UiValue,
        exit_limit: Duration,
        candidate: &mut impl Candidate,
    ) -> Checked<Prepared> {
        let next = need(
            value
                .as_str()
                .and_then(|name| program.cases.get_key_value(name)),
            program.span,
            "choreography observation is not a case of its linked enum",
        )?;
        let transition = self
            .previous
            .as_ref()
            .filter(|previous| *previous != next.0)
            .map(|previous| {
                program
                    .span
                    .ensure(self.epoch < u64::MAX, "choreography epoch limit exceeded")?;
                let edge = program
                    .cases
                    .get(previous)
                    .and_then(|&from| program.edge(from, *next.1));
                edge.map_or_else(
                    || Ok(Scheduled::default()),
                    |edge| program.schedule(edge, exit_limit, candidate),
                )
            })
            .transpose()?;
        Ok(Prepared {
            expected: self.previous.clone(),
            epoch: self.epoch,
            next: next.0.clone(),
            transition,
        })
    }

    /// Publishes an accepted observation at the shared monotonic timestamp. Stale plans yield `false`.
    pub(crate) fn commit(
        &mut self,
        prepared: Prepared,
        (now, previous_now): (Duration, Duration),
        origin: Origin,
        reduced: bool,
        mut emit: impl FnMut(Event<'_>) -> bool,
    ) -> bool {
        if self.previous != prepared.expected || self.epoch != prepared.epoch {
            return false;
        }
        let previous = self.previous.replace(prepared.next);
        let Some(mut schedule) = prepared.transition else {
            return true;
        };
        let Some(from) = previous else { return false };
        let mut sampled = BTreeMap::new();
        if let Some(active) = self.active.take() {
            let elapsed = self.now.max(previous_now).saturating_sub(active.start);
            for track in active.schedule.tracks {
                if !reduced {
                    for (lane, sample) in sample_channels(track.property, track.sample(elapsed)) {
                        sampled.insert((track.generation, lane), sample);
                    }
                }
                track.release(self.epoch, &mut emit);
            }
            for (generation, _) in active.schedule.exits {
                // A successor can take over the same frozen sample.
                if schedule
                    .exits
                    .binary_search_by_key(&generation, |&(next, _)| next)
                    .is_err()
                {
                    emit(Event::ReleaseExit {
                        epoch: self.epoch,
                        generation,
                    });
                }
            }
        }
        schedule.start(&sampled, reduced);
        self.now = now;
        self.epoch += 1;
        self.active = Some(Playback {
            from,
            start: now,
            origin,
            schedule,
        });
        self.advance(now, reduced, emit);
        true
    }

    pub(crate) fn mark_evicted(&mut self, evicted: impl Fn(Generation) -> bool) {
        if let Some(active) = &mut self.active {
            active.schedule.mark_evicted(evicted);
        }
    }

    /// Advances visual effects with the same frame clock as commits.
    pub(crate) fn advance(
        &mut self,
        now: Duration,
        reduced: bool,
        mut emit: impl FnMut(Event<'_>) -> bool,
    ) {
        let now = self.monotonic(now);
        let Some(active) = &mut self.active else {
            return;
        };
        let elapsed = now.saturating_sub(active.start);
        let epoch = self.epoch;
        let evicted = &mut active.schedule.evicted;
        let displaced = |generation| evicted.binary_search(&generation).is_ok();
        if !evicted.is_empty() {
            // Preserve the other tracks' absolute times, including delayed enters.
            // Move only displaced terminal actions to the ready queue. A blocked
            // marker remains there with its original identity until accepted.
            active.schedule.markers.retain_mut(|marker| {
                if marker.enter || !marker.target.is_some_and(displaced) {
                    return true;
                }
                marker.at = Duration::ZERO;
                marker.terminal && matches!(marker.event, AuthoredMarkerEvent::Emit(_))
            });
            active
                .schedule
                .markers
                .make_contiguous()
                .sort_unstable_by_key(|m| (m.at, m.id));
        }
        active.schedule.tracks.retain(|track| {
            let forced = track.phase == Phase::Exit && displaced(track.generation);
            if !reduced && !forced {
                emit(Event::Paint {
                    epoch,
                    phase: track.phase,
                    generation: track.generation,
                    property: track.property,
                    pose: Pose(track.sample(elapsed).position),
                });
            }
            let keep = !reduced && !forced && elapsed < track.until;
            if !keep {
                track.release(epoch, &mut emit);
            }
            keep
        });
        let markers = &mut active.schedule.markers;
        while let Some(marker) = markers
            .front()
            .filter(|marker| reduced || marker.at <= elapsed)
        {
            if (!reduced || marker.terminal && matches!(marker.event, AuthoredMarkerEvent::Emit(_)))
                && !emit(Event::Marker {
                    epoch,
                    id: marker.id,
                    origin: active.origin,
                    target: marker.target,
                    crossing: active.start.saturating_add(marker.at),
                    event: &marker.event,
                })
            {
                break;
            }
            markers.pop_front();
        }
        active.schedule.exits.retain(|&(generation, until)| {
            if !reduced && !displaced(generation) && elapsed < until {
                return true;
            }
            emit(Event::ReleaseExit { epoch, generation });
            false
        });
        evicted.clear();
        let pending = !active.schedule.tracks.is_empty()
            || !markers.is_empty()
            || !active.schedule.exits.is_empty();
        if !pending {
            self.active = None;
            emit(Event::Settled { epoch });
        }
    }

    /// Releases the active epoch's visual leases and discards its unpublished outputs.
    pub(crate) fn cancel(&mut self, mut emit: impl FnMut(Event<'_>) -> bool) {
        if let Some(active) = self.active.take() {
            for track in active.schedule.tracks {
                track.release(self.epoch, &mut emit);
            }
            for (generation, _) in active.schedule.exits {
                emit(Event::ReleaseExit {
                    epoch: self.epoch,
                    generation,
                });
            }
        }
    }

    fn monotonic(&mut self, now: Duration) -> Duration {
        self.now = self.now.max(now);
        self.now
    }
}

impl Program {
    fn edge_for_cases(&self, from: &str, to: &str) -> Option<usize> {
        self.edge(*self.cases.get(from)?, *self.cases.get(to)?)
    }

    fn same_edge(&self, edge: usize, next: &Self, next_edge: usize) -> bool {
        match (self.handoffs[edge], next.handoffs[next_edge]) {
            (Handoff::Immediate, Handoff::Immediate) | (Handoff::WaitExit, Handoff::WaitExit) => {}
            (Handoff::Overlap(old), Handoff::Overlap(new)) if old == new => {}
            _ => return false,
        }
        let old_tracks = &self.edge_tracks[edge];
        let new_tracks = &next.edge_tracks[next_edge];
        let tracks = &self.tracks[old_tracks.clone()];
        let next_tracks = &next.tracks[new_tracks.clone()];
        if tracks.len() != next_tracks.len()
            || !tracks
                .iter()
                .zip(next_tracks)
                .all(|(old, new)| old.same_definition(new))
        {
            return false;
        }
        // Track indices and marker IDs are program-wide. Compare links and order within the edge.
        let markers = &self.markers[self.edge_markers[edge].clone()];
        let next_markers = &next.markers[next.edge_markers[next_edge].clone()];
        markers.len() == next_markers.len()
            && markers.iter().zip(next_markers).all(|(old, new)| {
                old.track.map(|index| index - old_tracks.start)
                    == new.track.map(|index| index - new_tracks.start)
                    && old.at == new.at
                    && old.event == new.event
                    && old.terminal == new.terminal
            })
    }

    fn schedule(
        &self,
        edge: usize,
        exit_limit: Duration,
        candidate: &mut impl Candidate,
    ) -> Checked<Scheduled> {
        let indices = self.edge_tracks[edge].clone();
        let handoff = self.handoffs[edge];
        let exit_cap = match handoff {
            Handoff::Overlap(overlap) => exit_limit.min(overlap),
            _ => exit_limit,
        };
        let mut bound = Vec::with_capacity(indices.len());
        let mut exits = BTreeMap::<Generation, Duration>::new();
        let mut generations = BTreeMap::new();
        let mut writers = BTreeSet::new();
        for track in &self.tracks[indices.clone()] {
            let admitted = track.phase == Phase::Enter || track.at <= exit_cap;
            let target = admitted
                .then(|| candidate.generation(&track.site, track.phase))
                .flatten();
            let Some(generation) = target else {
                bound.push(None);
                continue;
            };
            self.span.ensure(
                *generations.entry(generation).or_insert(track.phase) == track.phase,
                "a choreography generation cannot both enter and retire",
            )?;
            let mut channels = Vec::new();
            for property in track.kind.properties() {
                for lane in property.writer_channels() {
                    self.span.ensure(
                        writers.insert((generation, track.phase, lane)),
                        "candidate choreography targets alias one channel",
                    )?;
                }
            }
            match &track.kind {
                TrackKind::Transition(property) => {
                    let values = candidate.channel(generation, track.phase, *property)?;
                    channels.push(BoundChannel {
                        property: *property,
                        initial: Some(values.current),
                        frames: Box::new([PoseStop {
                            offset: 1.0,
                            pose: values.resting,
                        }]),
                    });
                }
                TrackKind::Samples(tracks) => {
                    for (property, stops) in tracks {
                        let initial = if track.phase == Phase::Exit {
                            Some(
                                candidate
                                    .channel(generation, track.phase, *property)?
                                    .current,
                            )
                        } else {
                            None
                        };
                        channels.push(BoundChannel {
                            property: *property,
                            initial,
                            frames: stops
                                .iter()
                                .map(|&(offset, pose)| PoseStop { offset, pose })
                                .collect(),
                        });
                    }
                }
            }
            if track.phase == Phase::Exit {
                exits.entry(generation).or_default();
            }
            bound.push(Some(BoundTrack {
                generation,
                interrupted: (track.phase == Phase::Enter)
                    .then(|| candidate.interrupted_generation(&track.site))
                    .flatten(),
                channels,
            }));
        }
        let mut markers = Vec::new();
        for marker in &self.markers[self.edge_markers[edge].clone()] {
            let (target, at, enter) = if let Some(index) = marker.track {
                let Some(target) = &bound[index - indices.start] else {
                    continue;
                };
                let track = &self.tracks[index];
                let offset = self.add_time(track.at, marker.at)?;
                if track.phase == Phase::Exit && offset > exit_cap && !marker.terminal {
                    continue;
                }
                (Some(target.generation), offset, track.phase == Phase::Enter)
            } else {
                (None, marker.at, true)
            };
            markers.push(PendingMarker {
                id: marker.id,
                target,
                at,
                event: marker.event.clone(),
                terminal: marker.terminal,
                track: marker.track.map(|index| index - indices.start),
                enter,
            });
        }
        let mut tracks = Vec::new();
        for (source, (track, target)) in self.tracks[indices].iter().zip(bound).enumerate() {
            let Some(target) = target else { continue };
            tracks.extend(target.channels.into_iter().map(
                |BoundChannel {
                     property,
                     initial,
                     frames,
                 }| Running {
                    source,
                    phase: track.phase,
                    generation: target.generation,
                    interrupted: target.interrupted,
                    property,
                    at: track.at,
                    duration: track.duration,
                    until: Duration::ZERO,
                    curve: track.curve,
                    initial,
                    frames,
                    segments: Vec::new(),
                },
            ));
        }
        Ok(Scheduled {
            evicted: Vec::new(),
            tracks,
            markers: markers.into(),
            exits: exits.into_iter().collect(),
            enters: generations
                .into_iter()
                .filter_map(|(generation, phase)| (phase == Phase::Enter).then_some(generation))
                .collect(),
            handoff,
            exit_cap,
        })
    }

    fn add_time(&self, start: Duration, offset: Duration) -> Checked<Duration> {
        Ok(need(
            start.checked_add(offset),
            self.span,
            "choreography time exceeds the supported range",
        )?)
    }
}

impl Track {
    fn same_definition(&self, next: &Self) -> bool {
        self.site == next.site
            && self.phase == next.phase
            && self.at == next.at
            && self.duration == next.duration
            && self.curve == next.curve
            && match (&self.kind, &next.kind) {
                (TrackKind::Transition(old), TrackKind::Transition(new)) => old == new,
                (TrackKind::Samples(old), TrackKind::Samples(new)) => old == new,
                _ => false,
            }
    }
}

impl Scheduled {
    fn mark_evicted(&mut self, evicted: impl Fn(Generation) -> bool) {
        self.evicted.clear();
        self.evicted.extend(
            self.exits
                .iter()
                .filter_map(|&(id, _)| evicted(id).then_some(id)),
        );
        // Rebinding staged handles need not preserve generation order.
        self.evicted.sort_unstable();
    }

    fn extend_exit(exits: &mut [(Generation, Duration)], target: Generation, until: Duration) {
        if let Ok(index) = exits.binary_search_by_key(&target, |&(generation, _)| generation) {
            exits[index].1 = exits[index].1.max(until);
        }
    }

    fn start(
        &mut self,
        sampled: &BTreeMap<(Generation, MotionProperty), MotionSample>,
        reduced: bool,
    ) {
        let mut ends = vec![Duration::ZERO; self.tracks.last().map_or(0, |track| track.source + 1)];
        let motion_limit = Duration::from_secs(FINITE_MOTION_SECONDS);
        for track in &mut self.tracks {
            let end = if reduced {
                track.at.saturating_add(track.duration)
            } else {
                track.start(sampled)
            };
            track.until = if track.phase == Phase::Exit {
                let until = match self.handoff {
                    Handoff::Overlap(_) => self.exit_cap,
                    _ => end.min(self.exit_cap),
                };
                Self::extend_exit(&mut self.exits, track.generation, until);
                until
            } else {
                end.min(motion_limit)
            };
            ends[track.source] = ends[track.source].max(end.min(track.until));
        }
        for marker in &mut self.markers {
            if marker.terminal
                && let Some(end) = marker.track.and_then(|index| ends.get(index))
            {
                marker.at = marker.at.max(*end);
            }
            if marker.enter {
                marker.at = marker.at.min(motion_limit);
            } else if let Some(target) = marker.target {
                marker.at = marker.at.min(self.exit_cap);
                let until = match self.handoff {
                    Handoff::Overlap(_) => self.exit_cap,
                    _ => marker.at,
                };
                Self::extend_exit(&mut self.exits, target, until);
            }
        }
        let enter_origin = if matches!(self.handoff, Handoff::WaitExit) {
            self.exits
                .iter()
                .map(|&(_, until)| until)
                .max()
                .unwrap_or_default()
        } else {
            Duration::ZERO
        };
        for track in self
            .tracks
            .iter_mut()
            .filter(|track| track.phase == Phase::Enter)
        {
            track.at = track.at.saturating_add(enter_origin);
            track.until = track.until.saturating_add(enter_origin);
        }
        for marker in self.markers.iter_mut().filter(|marker| marker.enter) {
            marker.at = marker.at.saturating_add(enter_origin);
        }
        self.markers
            .make_contiguous()
            .sort_unstable_by_key(|marker| (marker.at, marker.id));
    }
}

fn sample_channels(
    property: MotionProperty,
    sample: MotionSample,
) -> SmallVec<[(MotionProperty, MotionSample); 4]> {
    let lanes = property.writer_channels();
    if lanes.len() == 1 {
        return smallvec::smallvec![(property, sample)];
    }
    lanes
        .into_iter()
        .zip(sample.position.into_iter().zip(sample.velocity))
        .map(|(lane, (position, velocity))| {
            (
                lane,
                MotionSample {
                    position: [position, 0.0, 0.0, 0.0],
                    velocity: [velocity, 0.0, 0.0, 0.0],
                },
            )
        })
        .collect()
}

impl Running {
    fn start(
        &mut self,
        sampled: &BTreeMap<(Generation, MotionProperty), MotionSample>,
    ) -> Duration {
        let frames = std::mem::take(&mut self.frames);
        let Some(first) = frames.first() else {
            return self.at;
        };
        let mut from = self.initial.unwrap_or(first.pose).rest();
        let mut carried = false;
        let lanes = self.property.writer_channels();
        let compound = lanes.len() > 1;
        for (index, lane) in lanes.into_iter().enumerate() {
            let prior = sampled
                .get(&(self.generation, lane))
                .or_else(|| sampled.get(&(self.interrupted?, lane)));
            if let Some(prior) = prior {
                if compound {
                    from.position[index] = prior.position[0];
                    from.velocity[index] = prior.velocity[0];
                } else {
                    from = *prior;
                }
                carried = true;
            }
        }
        self.initial = Some(Pose(from.position));
        let skip = usize::from(frames.len() > 1 && first.offset == 0.0);
        let mut at = Duration::ZERO;
        for stop in &frames[skip..] {
            let boundary = if stop.offset == 0.0 {
                self.duration
            } else {
                self.duration.mul_f32(stop.offset)
            };
            let duration = boundary.saturating_sub(at);
            let curve = (!duration.is_zero())
                .then(|| {
                    CurveTrack::segment(
                        self.property,
                        TransitionSpec {
                            duration: duration.as_secs_f32(),
                            curve: self.curve,
                        },
                        from.position,
                        stop.pose.0,
                        carried.then_some(from.velocity),
                    )
                })
                .flatten();
            let segment = Segment {
                at,
                target: stop.pose,
                curve,
            };
            // Interior keyframes keep their authored times. A spring picks up the
            // next target at that time with its live position and tangent.
            carried = matches!(self.curve, Curve::Spring { .. }) && segment.end() > boundary;
            from = if carried {
                segment.sample(boundary)
            } else {
                stop.pose.rest()
            };
            self.segments.push(segment);
            at = boundary;
        }
        let end = self
            .segments
            .last()
            .map_or(self.duration, |segment| segment.end().max(self.duration));
        self.at.saturating_add(end)
    }

    fn next_wake(&self, elapsed: Duration) -> Option<Duration> {
        if elapsed < self.at {
            return Some(self.at.min(self.until));
        }
        let local = elapsed.saturating_sub(self.at);
        let index = self.segments.partition_point(|segment| segment.at <= local);
        if index
            .checked_sub(1)
            .is_some_and(|index| local < self.segments[index].end())
        {
            return None;
        }
        Some(self.segments.get(index).map_or(self.until, |segment| {
            self.until.min(self.at.saturating_add(segment.at))
        }))
    }

    fn sample(&self, elapsed: Duration) -> MotionSample {
        let initial = self.initial.unwrap_or(Pose(self.property.default_sample()));
        let local = elapsed.min(self.until).saturating_sub(self.at);
        if elapsed < self.at {
            return initial.rest();
        }
        let index = self.segments.partition_point(|segment| segment.at <= local);
        let mut sample = index.checked_sub(1).map_or_else(
            || initial.rest(),
            |index| self.segments[index].sample(local),
        );
        if local.is_zero() && !self.duration.is_zero() {
            sample.position = initial.0;
        }
        if elapsed >= self.until {
            sample.velocity = [0.0; 4];
        }
        sample
    }

    fn release(&self, epoch: u64, emit: &mut impl FnMut(Event<'_>) -> bool) {
        emit(Event::Release {
            epoch,
            phase: self.phase,
            generation: self.generation,
            property: self.property,
        });
    }
}
