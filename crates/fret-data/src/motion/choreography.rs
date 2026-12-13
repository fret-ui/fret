//! Linked template choreography and the commit-time visual clock.

use std::{num::NonZeroU32, ops::Range, time::Duration};

use crate::{SourceSpan, UiValue, blueprint::need, sandbox::Checked};
use fret_core::behaviors::{Curve, MotionProperty};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::AuthoredMarkerEvent;

mod runtime;
pub(crate) use runtime::{Candidate, Channel, Event, Generation, Origin, Pose, Prepared, Runtime};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Enter,
    Exit,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum Handoff {
    #[default]
    Immediate,
    WaitExit,
    Overlap(Duration),
}

#[derive(Debug)]
pub(crate) struct Track {
    pub(crate) site: SmolStr,
    pub(crate) phase: Phase,
    pub(crate) at: Duration,
    pub(crate) duration: Duration,
    pub(crate) curve: Curve,
    pub(crate) kind: TrackKind,
}

#[derive(Debug)]
pub(crate) enum TrackKind {
    Samples(Vec<(MotionProperty, Vec<(f32, Pose)>)>),
    Transition(MotionProperty),
}

/// Static within a linked choreography, including repeated uses of keyframes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct MarkerId(usize);

#[derive(Debug)]
pub(crate) struct Marker {
    id: MarkerId,
    pub(crate) track: Option<usize>,
    pub(crate) at: Duration,
    pub(crate) event: AuthoredMarkerEvent,
    pub(crate) terminal: bool,
}

impl Marker {
    pub(crate) fn new(
        track: Option<usize>,
        at: Duration,
        event: AuthoredMarkerEvent,
        terminal: bool,
    ) -> Self {
        Self {
            id: MarkerId(0),
            track,
            at,
            event,
            terminal,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct AbiEdge {
    pub(crate) handoff: Handoff,
    pub(crate) tracks: Vec<Track>,
    pub(crate) markers: Vec<Marker>,
}

/// Case names index the resolved transition matrix, with the diagonal omitted.
/// An edge ID indexes parallel columns and slices of shared track/marker storage.
#[derive(Debug)]
pub(crate) struct Program {
    cases: FxHashMap<SmolStr, usize>,
    edges: Box<[Option<NonZeroU32>]>,
    handoffs: Vec<Handoff>,
    edge_tracks: Vec<Range<usize>>,
    edge_markers: Vec<Range<usize>>,
    tracks: Vec<Track>,
    markers: Vec<Marker>,
    pub(crate) span: SourceSpan,
}

impl Program {
    pub(crate) fn from_verified_edges(
        cases: usize,
        matrix: Vec<Option<usize>>,
        edges: Vec<AbiEdge>,
    ) -> Self {
        let mut program = Self {
            cases: (0..cases)
                .map(|index| (index.to_string().into(), index))
                .collect(),
            edges: matrix
                .into_iter()
                .enumerate()
                .filter(|(slot, _)| slot / cases != slot % cases)
                .map(|(_, edge)| edge.and_then(|id| NonZeroU32::new(id as u32 + 1)))
                .collect(),
            handoffs: Vec::with_capacity(edges.len()),
            edge_tracks: Vec::with_capacity(edges.len()),
            edge_markers: Vec::with_capacity(edges.len()),
            tracks: Vec::new(),
            markers: Vec::new(),
            span: SourceSpan::default(),
        };
        for AbiEdge {
            handoff,
            tracks,
            markers,
        } in edges
        {
            let first_track = program.tracks.len();
            let first_marker = program.markers.len();
            program.tracks.extend(tracks);
            program
                .markers
                .extend(markers.into_iter().enumerate().map(|(index, mut marker)| {
                    marker.id = MarkerId(first_marker + index);
                    marker.track = marker.track.map(|track| first_track + track);
                    marker
                }));
            program.handoffs.push(handoff);
            program.edge_tracks.push(first_track..program.tracks.len());
            program
                .edge_markers
                .push(first_marker..program.markers.len());
        }
        program
    }

    pub(crate) fn writers(&self) -> impl Iterator<Item = (&SmolStr, MotionProperty)> {
        self.tracks.iter().flat_map(|track| {
            track.kind.properties().flat_map(move |property| {
                property
                    .writer_channels()
                    .into_iter()
                    .map(|lane| (&track.site, lane))
            })
        })
    }

    fn edge(&self, from: usize, to: usize) -> Option<usize> {
        let slot = edge_slot(self.cases.len(), from, to)?;
        self.edges[slot].map(|id| (id.get() - 1) as usize)
    }
}

fn edge_slot(count: usize, from: usize, to: usize) -> Option<usize> {
    (from != to).then(|| from * (count - 1) + to - usize::from(to > from))
}

impl TrackKind {
    fn properties(&self) -> impl Iterator<Item = MotionProperty> + '_ {
        let (transition, sampled) = match self {
            Self::Transition(property) => (Some(*property), &[][..]),
            Self::Samples(sampled) => (None, sampled.as_slice()),
        };
        transition
            .into_iter()
            .chain(sampled.iter().map(|(property, _)| *property))
    }
}
