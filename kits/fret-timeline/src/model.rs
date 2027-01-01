//! Stable track and key identities, with a prefix index over the expanded track order.

use std::ops::Range;

use fret_base::{ReadingAnchor, ScrollAnchor, SegmentTree, SizeModel, VirtualAxis, VirtualPlan};
use fret_canvas::{BezierCurve, CurveKeyId, CurveSnapshot, TangentMode};
use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;
use thiserror::Error;

use crate::{
    LoopRegion, MarkerId, TimeRange, TimelineKeyValue, TimelineMarker, transport::MarkerIndex,
};

/// Stable identity of a track independent of row order or visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrackId(
    /// Host key that must be unique across all tracks in one snapshot.
    pub u64,
);

/// A numeric key keeps its original Canvas identity. Event identities are supplied by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyId {
    /// Identifies a numeric key in its owning curve.
    Curve(CurveKeyId),
    /// Identifies a discrete event within its track.
    Event(u64),
}

impl From<CurveKeyId> for KeyId {
    fn from(id: CurveKeyId) -> Self {
        Self::Curve(id)
    }
}

/// Selectable track or track-qualified key shared by both timeline panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimelineSelectId {
    /// Select the whole row by its stable identity.
    Track(TrackId),
    /// Select one key within its owning track.
    Key(TrackId, KeyId),
}

impl TimelineSelectId {
    /// Returns the row owning this selection, even for individual keys.
    pub fn track(self) -> TrackId {
        match self {
            Self::Track(id) | Self::Key(id, _) => id,
        }
    }
}

/// Labeled point in time on a discrete event track.
#[derive(Debug, Clone, PartialEq)]
pub struct EventKey {
    pub(crate) id: u64,
    pub(crate) time_secs: f64,
    pub(crate) label: SmolStr,
}

impl EventKey {
    /// Creates a discrete event at the supplied time in seconds.
    pub const fn new(id: u64, time_secs: f64, label: SmolStr) -> Self {
        Self {
            id,
            time_secs,
            label,
        }
    }

    /// Identifier unique within the event track.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Finite occurrence time in timeline seconds.
    pub const fn time_secs(&self) -> f64 {
        self.time_secs
    }

    /// Text displayed beside the event.
    pub const fn label(&self) -> &SmolStr {
        &self.label
    }
}

/// Time and identity shared by numeric keys and discrete events.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keyframe {
    pub(crate) id: KeyId,
    pub(crate) time_secs: f64,
}

impl Keyframe {
    /// Creates a track-local key at the supplied time in seconds.
    pub const fn new(id: KeyId, time_secs: f64) -> Self {
        Self { id, time_secs }
    }

    /// Track-local identifier used for selection and editing.
    pub const fn id(&self) -> KeyId {
        self.id
    }

    /// Position in seconds on the shared time axis.
    pub const fn time_secs(&self) -> f64 {
        self.time_secs
    }
}

/// Reason a timeline snapshot or proposed edit violates model constraints.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TimelineError {
    /// Two tracks claim the same identity.
    #[error("duplicate track {0:?}")]
    DuplicateTrack(TrackId),
    /// A child references a missing, later or non-group parent.
    #[error("parent {parent:?} must be a group preceding track {track:?}")]
    InvalidParent {
        /// Child whose hierarchy could not be resolved.
        track: TrackId,
        /// Expected group that must precede the child.
        parent: TrackId,
    },
    /// The row height is nonpositive or nonfinite.
    #[error("track {0:?} needs a positive, finite row height")]
    InvalidHeight(TrackId),
    /// The combined row sizes exceed the virtual layout axis.
    #[error("track sizes exceed the virtual axis range")]
    AxisOverflow,
    /// An event has a duplicate ID or nonfinite time.
    #[error("event key {0} has a non-finite time or a duplicate identity")]
    InvalidEvent(u64),
    /// Another gesture already owns the active edit.
    #[error("a timeline edit is already active")]
    Busy,
    /// The target is missing, hidden or locked.
    #[error("the requested edit target is missing, hidden, or locked")]
    Uneditable,
    /// The requested position or extent cannot be represented.
    #[error("the requested position or edit extent is invalid")]
    InvalidPosition,
    /// Track data no longer matches the transaction baseline.
    #[error("track {0:?} differs from the transaction baseline")]
    Conflict(TrackId),
    /// A marker has a duplicate ID or nonfinite time.
    #[error("marker {0:?} has a non-finite time or a duplicate identity")]
    InvalidMarker(MarkerId),
    /// The marker changed since the transaction baseline.
    #[error("marker {0:?} differs from the transaction baseline")]
    MarkerConflict(MarkerId),
    /// The loop region changed since the transaction baseline.
    #[error("the loop region differs from the transaction baseline")]
    LoopConflict,
}

/// One group, numeric curve or event row in the timeline hierarchy.
#[derive(Debug)]
pub struct TimelineTrack {
    /// Stable identity unique across the snapshot.
    pub id: TrackId,
    /// Display name for the track header.
    pub label: SmolStr,
    /// Positive finite row height in pixels.
    pub height: f32,
    /// Whether descendants of this group are hidden.
    pub collapsed: bool,
    /// Host playback mute flag for this track.
    pub muted: bool,
    /// Whether editing this track is blocked.
    pub locked: bool,
    /// Earlier group containing this row, or `None` for a root row.
    pub parent: Option<TrackId>,
    pub(crate) content: TrackContent,
}

#[derive(Debug)]
pub(crate) enum TrackContent {
    Group,
    Curve(Box<NumericTrack>),
    Events(Box<EventTrack>),
}

#[derive(Debug)]
pub(crate) struct NumericTrack {
    pub(crate) curve: BezierCurve,
    // Each entry holds the segment starting at that key.
    pub(crate) held: FxHashSet<CurveKeyId>,
}

#[derive(Debug, Default)]
pub(crate) struct EventTrack {
    pub(crate) keys: Vec<EventKey>,
    indices: FxHashMap<u64, usize>,
    next_id: u64,
    // Host IDs can be sparse. Keep those ahead of the allocation cursor reserved even if
    // an edit deletes them, while the cursor itself reserves every locally issued ID.
    reserved: FxHashSet<u64>,
}

impl EventTrack {
    pub(crate) fn restore(&mut self, keys: &[EventKey]) {
        self.keys.clear();
        self.keys.extend_from_slice(keys);
        self.reindex();
    }

    fn reindex(&mut self) {
        self.indices.clear();
        for (index, key) in self.keys.iter().enumerate() {
            self.indices.insert(key.id, index);
            if key.id >= self.next_id {
                self.reserved.insert(key.id);
            }
        }
    }

    fn allocate_id(&mut self) -> Option<u64> {
        loop {
            let id = self.next_id;
            self.next_id = id.checked_add(1)?;
            if !self.reserved.remove(&id) {
                return Some(id);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TrackState {
    Curve {
        curve: CurveSnapshot,
        held: FxHashSet<CurveKeyId>,
    },
    Events(Vec<EventKey>),
}

impl TimelineTrack {
    /// Creates a group row that can own child tracks.
    pub fn group(id: TrackId, label: impl Into<SmolStr>) -> Self {
        Self::new(id, label, TrackContent::Group)
    }

    /// Adopts the displayed curve and finalizes any pending canvas gesture.
    pub fn numeric(id: TrackId, label: impl Into<SmolStr>, mut curve: BezierCurve) -> Self {
        // Adoption starts from the displayed values and retires any Canvas-local gesture.
        curve.finalize_gesture();
        let numeric = NumericTrack {
            curve,
            held: FxHashSet::default(),
        };
        Self::new(id, label, TrackContent::Curve(Box::new(numeric)))
    }

    /// Sorts events by time, rejecting duplicate IDs and nonfinite times.
    pub fn events(
        id: TrackId,
        label: impl Into<SmolStr>,
        mut keys: Vec<EventKey>,
    ) -> Result<Self, TimelineError> {
        keys.sort_by(|left, right| left.time_secs.total_cmp(&right.time_secs));
        let mut events = EventTrack {
            keys,
            ..EventTrack::default()
        };
        for (index, key) in events.keys.iter().enumerate() {
            if !key.time_secs.is_finite() || events.indices.insert(key.id, index).is_some() {
                return Err(TimelineError::InvalidEvent(key.id));
            }
            events.reserved.insert(key.id);
        }
        Ok(Self::new(id, label, TrackContent::Events(Box::new(events))))
    }

    fn new(id: TrackId, label: impl Into<SmolStr>, content: TrackContent) -> Self {
        Self {
            id,
            label: label.into(),
            height: 28.0,
            collapsed: false,
            muted: false,
            locked: false,
            parent: None,
            content,
        }
    }

    /// Reports whether this row can serve as a parent.
    pub fn is_group(&self) -> bool {
        matches!(self.content, TrackContent::Group)
    }

    /// Borrows the numeric curve, if this row carries one.
    pub fn curve(&self) -> Option<&BezierCurve> {
        self.numeric_track().map(|track| &track.curve)
    }

    /// Borrows time-ordered keys for a discrete event row.
    pub fn event_keys(&self) -> Option<&[EventKey]> {
        match &self.content {
            TrackContent::Events(track) => Some(&track.keys),
            _ => None,
        }
    }

    /// Returns time in seconds and numeric value, using zero as the event ordinate.
    pub fn key_position(&self, id: KeyId) -> Option<[f64; 2]> {
        self.key_index(id).map(|index| self.position_at(index))
    }

    pub(crate) fn key_time_range(&self) -> Option<TimeRange> {
        match &self.content {
            TrackContent::Curve(track) => {
                let keys = track.curve.keys();
                TimeRange::new(keys.first()?.x(), keys.last()?.x())
            }
            TrackContent::Events(track) => {
                TimeRange::new(track.keys.first()?.time_secs, track.keys.last()?.time_secs)
            }
            TrackContent::Group => None,
        }
    }

    /// Sorted by time. Finding both edges of the slice takes logarithmic time.
    pub fn keys_in(&self, range: TimeRange) -> impl Iterator<Item = Keyframe> + '_ {
        let (curve, events) = match &self.content {
            TrackContent::Curve(track) => {
                let keys = track.curve.keys();
                let start = keys.partition_point(|key| key.x() < range.start());
                let end = keys.partition_point(|key| key.x() <= range.end());
                (&keys[start..end], &[][..])
            }
            TrackContent::Events(track) => {
                let keys = &track.keys;
                let start = keys.partition_point(|key| key.time_secs < range.start());
                let end = keys.partition_point(|key| key.time_secs <= range.end());
                (&[][..], &keys[start..end])
            }
            TrackContent::Group => (&[][..], &[][..]),
        };
        curve
            .iter()
            .map(|key| Keyframe {
                id: key.id.into(),
                time_secs: key.x(),
            })
            .chain(events.iter().map(|key| Keyframe {
                id: KeyId::Event(key.id),
                time_secs: key.time_secs,
            }))
    }

    pub(crate) fn numeric_track(&self) -> Option<&NumericTrack> {
        match &self.content {
            TrackContent::Curve(track) => Some(track),
            _ => None,
        }
    }

    pub(crate) fn key_index(&self, id: KeyId) -> Option<usize> {
        match (&self.content, id) {
            (TrackContent::Curve(track), KeyId::Curve(key)) => track.curve.key_index(key),
            (TrackContent::Events(track), KeyId::Event(key)) => track.indices.get(&key).copied(),
            _ => None,
        }
    }

    pub(crate) fn adjacent_key_time(&self, time: f64, forward: bool) -> Option<f64> {
        fn adjacent<T>(
            keys: &[T],
            at: impl Fn(&T) -> f64,
            time: f64,
            forward: bool,
        ) -> Option<f64> {
            let index = if forward {
                keys.partition_point(|key| at(key) <= time)
            } else {
                keys.partition_point(|key| at(key) < time).checked_sub(1)?
            };
            keys.get(index).map(at)
        }
        match &self.content {
            TrackContent::Curve(track) => {
                adjacent(track.curve.keys(), |key| key.x(), time, forward)
            }
            TrackContent::Events(track) => {
                adjacent(&track.keys, |key| key.time_secs, time, forward)
            }
            TrackContent::Group => None,
        }
    }

    pub(crate) fn key_ids(&self) -> impl Iterator<Item = KeyId> + '_ {
        self.curve()
            .into_iter()
            .flat_map(|curve| curve.keys().iter().map(|key| key.id.into()))
            .chain(
                self.event_keys()
                    .unwrap_or_default()
                    .iter()
                    .map(|key| KeyId::Event(key.id)),
            )
    }

    pub(crate) fn position_at(&self, index: usize) -> [f64; 2] {
        match &self.content {
            TrackContent::Curve(track) => track.curve.keys()[index].position_f64(),
            TrackContent::Events(track) => [track.keys[index].time_secs, 0.0],
            TrackContent::Group => unreachable!("group tracks have no key indices"),
        }
    }

    pub(crate) fn can_move_keys(&self, positions: &[(usize, [f64; 2])]) -> bool {
        match &self.content {
            TrackContent::Curve(track) => track.curve.can_set_key_positions(positions),
            TrackContent::Events(track) => {
                let keys = &track.keys;
                positions
                    .iter()
                    .enumerate()
                    .all(|(offset, &(index, [time, _]))| {
                        let left = index.checked_sub(1).map(|left| {
                            if offset > 0 && positions[offset - 1].0 == left {
                                positions[offset - 1].1[0]
                            } else {
                                keys[left].time_secs
                            }
                        });
                        let moves_right = positions
                            .get(offset + 1)
                            .is_some_and(|next| next.0 == index + 1);
                        left.is_none_or(|left| left <= time)
                            && (moves_right
                                || keys
                                    .get(index + 1)
                                    .is_none_or(|right| time <= right.time_secs))
                    })
            }
            TrackContent::Group => false,
        }
    }

    pub(crate) fn move_keys(&mut self, positions: &[(usize, [f64; 2])]) {
        match &mut self.content {
            TrackContent::Curve(track) => {
                let applied = track.curve.set_key_positions(positions);
                debug_assert!(applied);
            }
            TrackContent::Events(track) => {
                for &(index, [time, _]) in positions {
                    track.keys[index].time_secs = time;
                }
            }
            TrackContent::Group => unreachable!("group tracks have no keys"),
        }
    }

    pub(crate) fn key_value_at(&self, index: usize) -> Option<TimelineKeyValue> {
        match &self.content {
            TrackContent::Curve(track) => {
                let key = track.curve.keys().get(index)?;
                Some(TimelineKeyValue::from_curve(
                    key,
                    track.held.contains(&key.id),
                ))
            }
            TrackContent::Events(track) => Some(TimelineKeyValue::Event {
                label: track.keys.get(index)?.label.clone(),
            }),
            TrackContent::Group => None,
        }
    }

    pub(crate) fn insertion_value(&self, time: f64) -> Option<TimelineKeyValue> {
        match &self.content {
            TrackContent::Curve(track) => {
                let keys = track.curve.keys();
                let next = keys.partition_point(|key| key.x() < time);
                let held = next
                    .checked_sub(1)
                    .filter(|_| next < keys.len())
                    .is_some_and(|left| track.held.contains(&keys[left].id));
                Some(TimelineKeyValue::Curve {
                    value: self.sample_curve_f64(time)?,
                    mode: TangentMode::Auto,
                    in_tangent: [0.0; 2],
                    out_tangent: [0.0; 2],
                    held,
                })
            }
            TrackContent::Events(_) => Some(TimelineKeyValue::Event {
                label: self.label.clone(),
            }),
            TrackContent::Group => None,
        }
    }

    /// Applies an insertion draft. The owner restores its gesture baseline on failure.
    pub(crate) fn insert_keys<'a>(
        &mut self,
        keys: impl Iterator<Item = (f64, &'a TimelineKeyValue)>,
        inserted: &mut Vec<TimelineSelectId>,
    ) -> Result<(), TimelineError> {
        match &mut self.content {
            TrackContent::Curve(track) => {
                let keys: Vec<_> = keys.collect();
                let positions = keys
                    .iter()
                    .map(|&(time, value)| match value {
                        TimelineKeyValue::Curve { value, .. } => Ok([time, f64::from(*value)]),
                        TimelineKeyValue::Event { .. } => Err(TimelineError::InvalidPosition),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let ids = track
                    .curve
                    .insert_keys_f64(positions)
                    .ok_or(TimelineError::InvalidPosition)?;
                for (id, (_, value)) in ids.into_iter().zip(keys) {
                    value
                        .apply_curve_metadata(track, id)
                        .ok_or(TimelineError::InvalidPosition)?;
                    inserted.push(TimelineSelectId::Key(self.id, id.into()));
                }
            }
            TrackContent::Events(track) => {
                for (time_secs, value) in keys {
                    let TimelineKeyValue::Event { label } = value else {
                        return Err(TimelineError::Uneditable);
                    };
                    if !time_secs.is_finite() {
                        return Err(TimelineError::InvalidPosition);
                    }
                    let id = track.allocate_id().ok_or(TimelineError::InvalidPosition)?;
                    track.keys.push(EventKey {
                        id,
                        time_secs,
                        label: label.clone(),
                    });
                    inserted.push(TimelineSelectId::Key(self.id, KeyId::Event(id)));
                }
                track
                    .keys
                    .sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
                track.reindex();
            }
            TrackContent::Group => return Err(TimelineError::Uneditable),
        }
        Ok(())
    }

    pub(crate) fn delete_keys(&mut self, selected: &FxHashSet<KeyId>) {
        match &mut self.content {
            TrackContent::Curve(track) => {
                if !selected.is_empty()
                    && track
                        .curve
                        .delete_keys_where(|key| selected.contains(&KeyId::Curve(key)))
                        > 0
                {
                    track
                        .held
                        .retain(|key| !selected.contains(&KeyId::Curve(*key)));
                }
            }
            TrackContent::Events(track) => {
                track
                    .keys
                    .retain(|key| !selected.contains(&KeyId::Event(key.id)));
                track.reindex();
            }
            TrackContent::Group => {}
        }
    }

    pub(crate) fn capture(&self) -> Option<TrackState> {
        match &self.content {
            TrackContent::Curve(track) => Some(TrackState::Curve {
                curve: track.curve.snapshot(),
                held: track.held.clone(),
            }),
            TrackContent::Events(track) => Some(TrackState::Events(track.keys.clone())),
            TrackContent::Group => None,
        }
    }

    pub(crate) fn restore(&mut self, state: &TrackState) {
        match (&mut self.content, state) {
            (TrackContent::Curve(track), TrackState::Curve { curve, held }) => {
                track.curve.restore(curve);
                track.held.clone_from(held);
            }
            (TrackContent::Events(track), TrackState::Events(state)) => track.restore(state),
            _ => unreachable!("a track edit preserves its channel kind"),
        }
    }
}

/// One shared timeline model. The host supplies a presentation order with each parent group
/// ahead of its descendants. Structural updates may rebuild the expanded order.
#[derive(Debug)]
pub struct TimelineSnapshot {
    pub(crate) tracks: Vec<TimelineTrack>,
    by_id: FxHashMap<TrackId, usize>,
    pub(crate) rows: Vec<usize>,
    row_indices: Vec<Option<usize>>,
    pub(crate) axis: VirtualAxis,
    pub(crate) loop_region: Option<LoopRegion>,
    pub(crate) markers: MarkerIndex,
}

impl TimelineSnapshot {
    /// Validates identities, parent order and heights before indexing expanded rows.
    pub fn new(tracks: Vec<TimelineTrack>) -> Result<Self, TimelineError> {
        let mut by_id: FxHashMap<_, usize> = FxHashMap::default();
        for (index, track) in tracks.iter().enumerate() {
            if !track.height.is_finite() || track.height <= 0.0 {
                return Err(TimelineError::InvalidHeight(track.id));
            }
            if let Some(parent) = track.parent
                && !by_id.get(&parent).is_some_and(|&i| tracks[i].is_group())
            {
                return Err(TimelineError::InvalidParent {
                    track: track.id,
                    parent,
                });
            }
            if by_id.insert(track.id, index).is_some() {
                return Err(TimelineError::DuplicateTrack(track.id));
            }
        }
        let (rows, row_indices, axis) =
            Self::expand(&tracks, &by_id).ok_or(TimelineError::AxisOverflow)?;
        Ok(Self {
            tracks,
            by_id,
            rows,
            row_indices,
            axis,
            loop_region: None,
            markers: MarkerIndex::default(),
        })
    }

    /// Installs a finite loop interval of positive duration.
    pub fn with_loop_region(mut self, region: LoopRegion) -> Result<Self, TimelineError> {
        region.range().ok_or(TimelineError::InvalidPosition)?;
        self.loop_region = Some(region);
        Ok(self)
    }

    /// Adds markers with finite times and previously unused identities.
    pub fn with_markers(
        mut self,
        markers: impl IntoIterator<Item = TimelineMarker>,
    ) -> Result<Self, TimelineError> {
        for marker in markers {
            if !marker.time.is_finite() || self.marker(marker.id).is_some() {
                return Err(TimelineError::InvalidMarker(marker.id));
            }
            self.markers.set(marker.id, Some(marker));
        }
        Ok(self)
    }

    /// Returns the configured loop interval, including a disabled loop.
    pub fn loop_region(&self) -> Option<LoopRegion> {
        self.loop_region
    }

    /// Looks up a marker by stable identity regardless of its time.
    pub fn marker(&self, id: MarkerId) -> Option<&TimelineMarker> {
        self.markers.get(id)
    }

    /// Iterates in time order over markers including both range endpoints.
    pub fn markers_in(&self, time: TimeRange) -> impl Iterator<Item = &TimelineMarker> {
        self.markers.in_range(time)
    }

    /// Looks up a track even if an ancestor hides it.
    pub fn track(&self, id: TrackId) -> Option<&TimelineTrack> {
        self.index(id).map(|index| &self.tracks[index])
    }

    /// Borrows every track in snapshot order, including collapsed descendants.
    pub fn tracks(&self) -> &[TimelineTrack] {
        &self.tracks
    }

    /// Counts expanded rows before clipping to the viewport.
    pub fn visible_track_count(&self) -> usize {
        self.rows.len()
    }

    /// Returns the total height in pixels of all expanded rows.
    pub fn content_height(&self) -> f64 {
        self.axis.total_size()
    }

    pub(crate) fn index(&self, id: TrackId) -> Option<usize> {
        self.by_id.get(&id).copied()
    }

    pub(crate) fn is_expanded(&self, index: usize) -> bool {
        self.row_indices[index].is_some()
    }

    pub(crate) fn row_index(&self, id: TrackId) -> Option<usize> {
        self.row_indices[self.index(id)?]
    }

    pub(crate) fn clamp_scroll(&self, scroll: f64, height: f64) -> f64 {
        scroll.clamp(0.0, self.axis.scroll_limit(height))
    }

    pub(crate) fn reading_anchor(
        &self,
        scroll: f64,
        height: f64,
    ) -> Option<ReadingAnchor<TrackId>> {
        let index = self
            .axis
            .lookup(scroll)
            .min(self.rows.len().checked_sub(1)?);
        let track = self.tracks[self.rows[index]].id;
        Some(ReadingAnchor::capture(
            &self.axis,
            scroll,
            height,
            ScrollAnchor::Start,
            index,
            track,
        ))
    }

    pub(crate) fn row_plan(&self, scroll: f64, height: f64) -> VirtualPlan {
        let frame = self.axis.begin_frame(scroll, height, ScrollAnchor::Start);
        self.axis.plan(&frame, 0, &[], &[])
    }

    pub(crate) fn row_range(&self, scroll: f64, height: f64) -> Range<usize> {
        self.row_plan(scroll, height).visible
    }

    pub(crate) fn set_collapsed(&mut self, id: TrackId, collapsed: bool) -> bool {
        let Some(index) = self.index(id) else {
            return false;
        };
        if !self.tracks[index].is_group() || self.tracks[index].collapsed == collapsed {
            return false;
        }
        self.tracks[index].collapsed = collapsed;
        let Some((rows, indices, axis)) = Self::expand(&self.tracks, &self.by_id) else {
            self.tracks[index].collapsed = !collapsed;
            return false;
        };
        (self.rows, self.row_indices, self.axis) = (rows, indices, axis);
        true
    }

    pub(crate) fn inherit_collapsed(&mut self, previous: &Self) -> Result<(), TimelineError> {
        let mut changed = false;
        for track in self.tracks.iter_mut().filter(|track| track.is_group()) {
            if let Some(old) = previous.track(track.id).filter(|old| old.is_group()) {
                changed |= track.collapsed != old.collapsed;
                track.collapsed = old.collapsed;
            }
        }
        if changed {
            (self.rows, self.row_indices, self.axis) =
                Self::expand(&self.tracks, &self.by_id).ok_or(TimelineError::AxisOverflow)?;
        }
        Ok(())
    }

    fn expand(
        tracks: &[TimelineTrack],
        by_id: &FxHashMap<TrackId, usize>,
    ) -> Option<(Vec<usize>, Vec<Option<usize>>, VirtualAxis)> {
        let mut rows = Vec::new();
        let mut indices: Vec<Option<usize>> = Vec::with_capacity(tracks.len());
        for (index, track) in tracks.iter().enumerate() {
            let visible = track.parent.is_none_or(|id| {
                let parent = by_id[&id];
                indices[parent].is_some() && !tracks[parent].collapsed
            });
            indices.push(visible.then(|| {
                let row = rows.len();
                rows.push(index);
                row
            }));
        }
        let heights = rows
            .iter()
            .map(|&index| f64::from(tracks[index].height))
            .collect();
        let axis = VirtualAxis::new(
            rows.len(),
            1,
            SizeModel::Variable(SegmentTree::new(heights)?),
        )?;
        Some((rows, indices, axis))
    }
}

#[cfg(test)]
#[test]
fn numeric_tail_inserts_keep_input_order_and_key_metadata() {
    let track_id = TrackId(1);
    let mut curve = BezierCurve::new(0.0..=10.0, 0.0..=1.0).unwrap();
    let first = curve.add_key_f64([1.0, 0.1]).unwrap();
    let mut track = TimelineTrack::numeric(track_id, "Value", curve);
    let draft = |value, held| TimelineKeyValue::Curve {
        value,
        held,
        mode: TangentMode::Auto,
        in_tangent: [0.0; 2],
        out_tangent: [0.0; 2],
    };
    let held = draft(0.1, true);
    let smooth = draft(0.9, false);
    let mut inserted = Vec::new();
    track
        .insert_keys([(2.0, &smooth)].into_iter(), &mut inserted)
        .unwrap();
    track
        .insert_keys([(4.0, &held), (3.0, &smooth)].into_iter(), &mut inserted)
        .unwrap();
    assert_eq!(track.key_index(first.into()), Some(0));
    assert_eq!(inserted.len(), 3);
    for (selection, (time, value, index)) in
        inserted
            .into_iter()
            .zip([(2.0, &smooth, 1), (4.0, &held, 3), (3.0, &smooth, 2)])
    {
        let TimelineSelectId::Key(id, key) = selection else {
            panic!("expected key selection")
        };
        assert_eq!(id, track_id);
        assert_eq!(track.key_index(key), Some(index));
        assert_eq!(track.key_position(key).unwrap()[0], time);
        assert_eq!(track.key_value_at(index).as_ref(), Some(value));
    }
}
