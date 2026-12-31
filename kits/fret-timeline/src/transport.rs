//! Time range controls, loop preview, and keyed cue markers.

use std::{cmp::Ordering, collections::BTreeSet, ops::Range};

use fret_core::{EditPhase, TransactionId};
use rustc_hash::FxHashMap;
use smol_str::SmolStr;

use crate::TimeRange;

/// Draggable portion of a time interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeRangePart {
    /// Translate the entire window without resizing it.
    Pan,
    /// Adjust the earlier endpoint.
    Start,
    /// Adjust the later endpoint.
    End,
}

/// Horizontal navigator for a viewport inside a host-supplied timeline extent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRangeBar {
    domain: TimeRange,
    min_duration: f64,
}

impl TimeRangeBar {
    /// Creates a navigator if its positive minimum duration fits inside the domain.
    pub fn new(domain: TimeRange, min_duration: f64) -> Option<Self> {
        (min_duration > 0.0 && min_duration <= domain.duration()).then_some(Self {
            domain,
            min_duration,
        })
    }

    /// Returns the full span available for navigation.
    pub fn domain(self) -> TimeRange {
        self.domain
    }

    /// Returns the shortest permitted viewport duration in seconds.
    pub fn min_duration(self) -> f64 {
        self.min_duration
    }

    pub(crate) fn project(self, range: TimeRange) -> TimeRangeBarView {
        let domain = self.domain;
        let window = if range.duration() >= self.min_duration
            && range.start() >= domain.start()
            && range.end() <= domain.end()
        {
            range
        } else {
            let duration = range.duration().clamp(self.min_duration, domain.duration());
            let start = range.start().clamp(
                domain.start(),
                (domain.end() - duration).max(domain.start()),
            );
            let end = (start + duration).clamp(start.next_up().min(domain.end()), domain.end());
            TimeRange::new(start, end)
                .filter(|range| range.duration() > 0.0)
                .unwrap_or(domain)
        };
        let fraction = |time: f64| (time - domain.start()) / domain.duration();
        TimeRangeBarView {
            domain,
            window,
            fractions: [fraction(window.start()), fraction(window.end())],
        }
    }
}

/// Navigator projection of a viewport into a bounded time domain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeRangeBarView {
    /// Full time span represented by the bar.
    pub domain: TimeRange,
    /// Visible interval constrained to the domain and minimum duration.
    pub window: TimeRange,
    /// The two handle positions on the bar's physical left-to-right axis, from 0 to 1.
    pub fractions: [f64; 2],
}

impl TimeRangeBarView {
    /// Picks the nearest handle within the pixel radius, then the window interior.
    pub fn hit_test(self, bar: Range<f64>, x: f64, radius: f64) -> Option<TimeRangePart> {
        let width = bar.end - bar.start;
        if !width.is_finite() || width <= 0.0 || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        if !(bar.start..=bar.end).contains(&x) {
            return None;
        }
        let [start, end] = self.fractions.map(|offset| bar.start + width * offset);
        let (left, right) = ((x - start).abs(), (x - end).abs());
        if left <= radius && left <= right {
            Some(TimeRangePart::Start)
        } else if right <= radius {
            Some(TimeRangePart::End)
        } else {
            (start..=end).contains(&x).then_some(TimeRangePart::Pan)
        }
    }
}

/// Playback interval whose bounds can be retained while looping is disabled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopRegion {
    /// Earlier loop boundary in timeline seconds.
    pub start: f64,
    /// Later loop boundary in timeline seconds.
    pub end: f64,
    /// Whether playback and seeks should honor the loop.
    pub enabled: bool,
}

impl LoopRegion {
    /// Returns the underlying interval if it has positive finite duration.
    pub fn range(self) -> Option<TimeRange> {
        TimeRange::new(self.start, self.end).filter(|range| range.duration() > 0.0)
    }

    /// Seeks use the closed interval, including the last time for scrubbing and editing.
    pub fn clamp(self, time: f64) -> f64 {
        self.range()
            .filter(|_| self.enabled)
            .map_or(time, |range| time.clamp(range.start(), range.end()))
    }

    /// Playback uses a half-open interval and supports reverse and multi-loop host steps.
    pub fn wrap(self, time: f64) -> f64 {
        let Some(range) = self.range().filter(|_| self.enabled && time.is_finite()) else {
            return time;
        };
        if (range.start()..range.end()).contains(&time) {
            return time;
        }
        let duration = range.duration();
        let delta = time - range.start();
        let offset = if delta.is_finite() {
            delta.rem_euclid(duration)
        } else {
            (time.rem_euclid(duration) - range.start().rem_euclid(duration)).rem_euclid(duration)
        };
        let wrapped = range.start() + offset;
        if wrapped < range.end() {
            wrapped
        } else {
            range.start()
        }
    }
}

/// Pane projection of a loop and its draggable edges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopRegionView {
    /// Original loop bounds and playback state before clipping.
    pub region: LoopRegion,
    /// Band edges clipped to the pane, in surface coordinates.
    pub screen: [f64; 2],
    /// Whether each original handle is in view.
    pub handles: [bool; 2],
}

/// Stable marker identity independent of its position on the ruler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarkerId(
    /// Host key that distinguishes markers even when they share a time.
    pub u64,
);

/// Named point on the timeline ruler.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineMarker {
    /// Identifier unique among the snapshot's markers.
    pub id: MarkerId,
    /// Finite position in timeline seconds.
    pub time: f64,
    /// Text displayed at the marker.
    pub label: SmolStr,
}

/// Borrowed marker and its current horizontal projection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineMarkerView<'a> {
    /// Underlying marker with its identity and label.
    pub marker: &'a TimelineMarker,
    /// Horizontal marker position in surface pixels.
    pub screen_x: f64,
    /// Whether the marker is the current drag target.
    pub dragging: bool,
}

/// Transport element affected by a gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportTarget {
    /// Pan or resize the navigator window.
    RangeBar(TimeRangePart),
    /// A loop handle, or a direct edit such as toggling or replacing the region.
    Loop(Option<TimeRangePart>),
    /// Edit the marker with this stable identity.
    Marker(MarkerId),
}

/// Lifecycle notification for a navigator, loop or marker interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportGesture {
    /// Transport element receiving the edit.
    pub target: TransportTarget,
    /// Transaction shared by successive phases of this gesture.
    pub id: TransactionId,
    /// Current stage of the transport interaction.
    pub phase: EditPhase,
}

/// Completed transport interaction and any host acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportCommit<Receipt> {
    /// Final gesture state for the completed interaction.
    pub gesture: TransportGesture,
    /// Host receipt when the gesture produced an accepted document change.
    pub receipt: Option<Receipt>,
}

#[derive(Debug)]
pub(crate) struct MarkerIndex {
    by_id: FxHashMap<MarkerId, TimelineMarker>,
    by_time: BTreeSet<(MarkerTime, MarkerId)>,
    revision: TransactionId,
}

impl Default for MarkerIndex {
    fn default() -> Self {
        Self {
            by_id: FxHashMap::default(),
            by_time: BTreeSet::new(),
            revision: TransactionId::allocate(),
        }
    }
}

impl MarkerIndex {
    pub(crate) fn revision(&self) -> TransactionId {
        self.revision
    }

    pub(crate) fn get(&self, id: MarkerId) -> Option<&TimelineMarker> {
        self.by_id.get(&id)
    }

    pub(crate) fn set(&mut self, id: MarkerId, marker: Option<TimelineMarker>) {
        if self.get(id) == marker.as_ref() {
            return;
        }
        if let Some(old) = self.by_id.remove(&id) {
            self.by_time.remove(&(MarkerTime::new(old.time), id));
        }
        if let Some(marker) = marker {
            self.by_time.insert((MarkerTime::new(marker.time), id));
            self.by_id.insert(id, marker);
        }
        self.revision = TransactionId::allocate();
    }

    pub(crate) fn in_range(&self, time: TimeRange) -> impl Iterator<Item = &TimelineMarker> {
        self.by_time
            .range(
                (MarkerTime::new(time.start()), MarkerId(0))
                    ..=(MarkerTime::new(time.end()), MarkerId(u64::MAX)),
            )
            .map(|&(_, id)| &self.by_id[&id])
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MarkerTime(f64);

impl MarkerTime {
    fn new(time: f64) -> Self {
        // Normalize signed zero so that a query at zero includes either representation.
        Self(time + 0.0)
    }
}

impl Eq for MarkerTime {}

impl PartialOrd for MarkerTime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MarkerTime {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

pub(crate) fn drag_range(
    original: TimeRange,
    part: TimeRangePart,
    delta: f64,
    min_duration: f64,
    domain: Option<TimeRange>,
) -> Option<TimeRange> {
    if !delta.is_finite() {
        return None;
    }
    if delta == 0.0 {
        return Some(original);
    }
    let (start, end) = (original.start(), original.end());
    let min_duration = min_duration.min(original.duration());
    let (low, high) = domain.map_or((f64::MIN, f64::MAX), |d| (d.start(), d.end()));
    let (start, end) = match part {
        TimeRangePart::Pan => {
            let delta = delta.clamp(low - start, high - end);
            ((start + delta).max(low), (end + delta).min(high))
        }
        TimeRangePart::Start => {
            let limit = (end - min_duration).min(end.next_down()).max(low);
            ((start + delta).clamp(low, limit), end)
        }
        TimeRangePart::End => {
            let limit = (start + min_duration).max(start.next_up()).min(high);
            (start, (end + delta).clamp(limit, high))
        }
    };
    TimeRange::new(start, end).filter(|range| range.duration() > 0.0)
}
