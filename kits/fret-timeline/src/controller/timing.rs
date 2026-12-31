//! Screen-space time magnets and one-sided edits over the shared key session.

use super::{DragKey, DragTransform, TimelineController};
use crate::{MarkerId, TimeAxisTransform, TimeRange, TimelineError, TimelineSnapTargets};
use fret_core::{SeatId, TransactionId};

/// Chooses which keys move relative to a stationary pivot.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeExtendSide {
    /// Move keys strictly before the pivot.
    Left,
    /// Move keys strictly after the pivot.
    #[default]
    Right,
}

/// Times are in seconds. Keys at the pivot remain stationary.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeExtend {
    pivot: f64,
    side: TimeExtendSide,
    delta: f64,
}

impl TimeExtend {
    /// Describes a signed translation on one side of a pivot, both in seconds.
    pub fn new(pivot: f64, side: TimeExtendSide, delta: f64) -> Self {
        Self { pivot, side, delta }
    }
    /// Returns the stationary dividing time in seconds.
    pub fn pivot(self) -> f64 {
        self.pivot
    }
    /// Identifies which side of the pivot will move.
    pub fn side(self) -> TimeExtendSide {
        self.side
    }
    /// Returns the signed time offset in seconds.
    pub fn delta(self) -> f64 {
        self.delta
    }
}

pub(super) enum SnapSource<'a> {
    Scrub,
    Loop,
    Marker(MarkerId),
    Keys(&'a [DragKey], Option<f64>),
}

impl TimelineController {
    /// Begins a preview across expanded, unlocked tracks. Commit or cancel with the ordinary
    /// edit methods. The host receives one MoveKeys transaction for the entire operation.
    pub fn begin_time_extend(
        &mut self,
        operation: TimeExtend,
    ) -> Result<TransactionId, TimelineError> {
        self.begin_time_extend_for_seat(SeatId::PRIMARY, operation)
    }

    /// Starts a one-sided move for this seat across expanded, unlocked tracks.
    pub fn begin_time_extend_for_seat(
        &mut self,
        seat: SeatId,
        operation: TimeExtend,
    ) -> Result<TransactionId, TimelineError> {
        self.ensure_idle()?;
        let TimeExtend { pivot, side, delta } = operation;
        if !pivot.is_finite() || !delta.is_finite() {
            return Err(TimelineError::InvalidPosition);
        }
        let mut keys = Vec::new();
        for &track in &self.snapshot.rows {
            let model = &self.snapshot.tracks[track];
            if model.locked {
                continue;
            }
            for (index, _) in model.key_ids().enumerate() {
                let before = model.position_at(index);
                if match side {
                    TimeExtendSide::Left => before[0] < pivot,
                    TimeExtendSide::Right => before[0] > pivot,
                } {
                    keys.push(DragKey {
                        track,
                        index,
                        before,
                    });
                }
            }
        }
        if keys.is_empty() {
            return Err(TimelineError::Uneditable);
        }
        let id = self.begin_key_edit(seat, keys, DragTransform::Extend);
        if !self.preview_time_extend(id, delta) {
            self.cancel(id);
            return Err(TimelineError::InvalidPosition);
        }
        Ok(id)
    }

    /// Replaces the delta relative to Begin. A rejected sample retains the last valid preview.
    pub fn preview_time_extend(&mut self, id: TransactionId, delta: f64) -> bool {
        self.update_keys(id, super::KeySample::Extend(delta))
    }

    // Test the intersection of all tracks' translation constraints at the actual
    // representable key times. Subtracting offsets from domain limits can lose an ULP.
    fn can_translate(&self, keys: &[DragKey], anchor: f64, target: f64) -> bool {
        keys.iter().enumerate().all(|(i, key)| {
            let track = &self.snapshot.tracks[key.track];
            let curve = track.curve();
            let time = translated_time(key.before[0], anchor, target);
            if !time.is_finite() || curve.is_some_and(|c| !c.domain().contains(&time)) {
                return false;
            }
            let ordered = |a, b| if curve.is_some() { a < b } else { a <= b };
            if key.index > 0 {
                let left = if i > 0
                    && keys[i - 1].track == key.track
                    && keys[i - 1].index == key.index - 1
                {
                    translated_time(keys[i - 1].before[0], anchor, target)
                } else {
                    track.position_at(key.index - 1)[0]
                };
                if !ordered(left, time) {
                    return false;
                }
            }
            let count = curve.map_or_else(
                || track.event_keys().unwrap_or_default().len(),
                |c| c.keys().len(),
            );
            key.index + 1 == count
                || keys
                    .get(i + 1)
                    .is_some_and(|next| next.track == key.track && next.index == key.index + 1)
                || ordered(time, track.position_at(key.index + 1)[0])
        })
    }

    pub(super) fn snap_time(
        &self,
        raw: f64,
        axis: TimeAxisTransform,
        source: SnapSource<'_>,
    ) -> f64 {
        let Some(TimelineSnapTargets {
            grid,
            markers,
            playhead,
            neighboring_keys,
            tolerance_px,
        }) = self.magnets
        else {
            return self.snap.snap(raw, self.frame_rate);
        };
        if !raw.is_finite() || tolerance_px == 0.0 {
            return raw;
        }
        let zoom = axis.pixels_per_second();
        // Allow a few rounding errors in the projected coordinates, capped well below a pixel.
        let epsilon =
            (8.0 * f64::EPSILON * (raw.abs() * zoom).max(tolerance_px).max(1.0)).min(1e-7);
        let radius = (tolerance_px + epsilon) / zoom;
        let Some(range) = TimeRange::new((raw - radius).next_down(), (raw + radius).next_up())
        else {
            return raw;
        };
        // Stable ties prefer markers, then playhead, keys and finally the grid.
        let mut best = None::<(f64, u8, f64)>;
        let mut consider = |time: f64, priority| {
            let distance = (time - raw).abs() * zoom;
            if distance > tolerance_px + epsilon || !distance.is_finite() {
                return;
            }
            if let Some((old, rank, target)) = best
                && (distance > old + epsilon
                    || ((distance - old).abs() <= epsilon && (priority, time) >= (rank, target)))
            {
                return;
            }
            if let SnapSource::Keys(keys, Some(anchor)) = source
                && !self.can_translate(keys, anchor, time)
            {
                return;
            }
            best = Some((distance, priority, time));
        };
        if markers {
            for marker in self.snapshot.markers_in(range) {
                if !matches!(source, SnapSource::Marker(id) if marker.id == id) {
                    consider(marker.time, 0);
                }
            }
        }
        if playhead && !matches!(source, SnapSource::Scrub) {
            consider(self.playhead, 1);
        }
        if neighboring_keys {
            for &track in &self.snapshot.rows {
                let model = &self.snapshot.tracks[track];
                for key in model.keys_in(range) {
                    if let SnapSource::Keys(moving, _) = source
                        && let Some(index) = model.key_index(key.id)
                        && moving
                            .binary_search_by_key(&(track, index), |item| (item.track, item.index))
                            .is_ok()
                    {
                        continue;
                    }
                    consider(key.time_secs, 2);
                }
            }
        }
        if grid.enabled() {
            consider(grid.snap(raw, self.frame_rate), 3);
        }
        best.map_or(raw, |(_, _, time)| time)
    }
}

pub(super) fn translated_time(begin: f64, anchor: f64, target: f64) -> f64 {
    if begin == anchor {
        target
    } else if target == anchor {
        begin
    } else {
        target + (begin - anchor)
    }
}
