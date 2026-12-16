//! Screen-space time magnets and one-sided edits over the shared key session.

use super::{DragKey, DragTransform, TimelineController};
use crate::{MarkerId, TimeAxisTransform, TimeRange, TimelineError, TimelineSnapTargets};
use fret_core::{SeatId, TransactionId};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeExtendSide {
    Left,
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
    pub fn new(pivot: f64, side: TimeExtendSide, delta: f64) -> Self {
        Self { pivot, side, delta }
    }
    pub fn pivot(self) -> f64 {
        self.pivot
    }
    pub fn side(self) -> TimeExtendSide {
        self.side
    }
    pub fn delta(self) -> f64 {
        self.delta
    }
}

pub(super) enum SnapSource<'a> {
    Scrub,
    Loop,
    Marker(MarkerId),
    Keys(&'a [DragKey]),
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
        let radius = tolerance_px / axis.pixels_per_second();
        let Some(range) = TimeRange::new((raw - radius).next_down(), (raw + radius).next_up())
        else {
            return raw;
        };
        // Stable ties prefer markers, then playhead, keys and finally the grid.
        let mut best = None::<(f64, u8, f64)>;
        let mut consider = |time: f64, priority| {
            let distance = (axis.time_to_screen(time) - axis.time_to_screen(raw)).abs();
            let candidate = (distance, priority, time);
            if distance <= tolerance_px && best.is_none_or(|old| candidate < old) {
                best = Some(candidate);
            }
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
                    if let SnapSource::Keys(moving) = source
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
