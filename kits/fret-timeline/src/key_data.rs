//! Value data shared by key insertion, duplication, and the hostless clipboard.

use fret_canvas::{CurveKey, CurveKeyId, TangentMode, TangentSide};
use smol_str::SmolStr;

use crate::{TrackId, model::NumericTrack};

/// Key payload independent of its identity and absolute time.
#[derive(Debug, Clone, PartialEq)]
pub enum TimelineKeyValue {
    /// Numeric sample with editable interpolation metadata.
    Curve {
        /// Curve ordinate at the key time.
        value: f32,
        /// Rule for linking or deriving the two tangent handles.
        mode: TangentMode,
        /// Incoming handle offset in seconds and value units.
        in_tangent: [f64; 2],
        /// Outgoing handle offset in seconds and value units.
        out_tangent: [f64; 2],
        /// Holds the outgoing segment until the next key.
        held: bool,
    },
    /// Discrete occurrence with no numeric ordinate.
    Event {
        /// Text to display for the inserted event.
        label: SmolStr,
    },
}

impl TimelineKeyValue {
    pub(crate) fn from_curve(key: &CurveKey, held: bool) -> Self {
        Self::Curve {
            value: key.position[1],
            mode: key.mode,
            in_tangent: key.in_tangent,
            out_tangent: key.out_tangent,
            held,
        }
    }

    pub(crate) fn apply_curve_metadata(
        &self,
        track: &mut NumericTrack,
        id: CurveKeyId,
    ) -> Option<()> {
        let Self::Curve {
            mode,
            in_tangent,
            out_tangent,
            held,
            ..
        } = *self
        else {
            return None;
        };
        let curve = &mut track.curve;
        if in_tangent != [0.0; 2]
            || out_tangent != [0.0; 2]
            || matches!(mode, TangentMode::Broken | TangentMode::Linked)
        {
            // Install both authored offsets before restoring the mode. Derived modes retain the
            // stored offsets, and Canvas enforces its alignment invariant for linked handles.
            curve.set_tangent_mode(id, TangentMode::Broken);
            if !curve.drag_tangent(id, TangentSide::In, in_tangent)
                || !curve.drag_tangent(id, TangentSide::Out, out_tangent)
            {
                return None;
            }
        }
        curve.set_tangent_mode(id, mode);
        if held {
            track.held.insert(id);
        }
        Some(())
    }
}

/// Copied key retaining its source track and relative timing.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipboardKey {
    pub(crate) track: TrackId,
    pub(crate) time_offset: f64,
    pub(crate) value: TimelineKeyValue,
}

impl ClipboardKey {
    /// Creates a clipboard entry relative to the earliest copied key.
    pub const fn new(track: TrackId, time_offset: f64, value: TimelineKeyValue) -> Self {
        Self {
            track,
            time_offset,
            value,
        }
    }

    /// Source track used to match the paste destination.
    pub const fn track(&self) -> TrackId {
        self.track
    }

    /// Seconds from the earliest copied key, in the shared timeline time space.
    pub const fn time_offset(&self) -> f64 {
        self.time_offset
    }

    /// Payload to insert under a newly allocated identity.
    pub const fn value(&self) -> &TimelineKeyValue {
        &self.value
    }
}

/// A portable value payload. Destination keys receive fresh IDs in their target tracks.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TimelineClipboard {
    pub(crate) keys: Vec<ClipboardKey>,
}

impl TimelineClipboard {
    /// Borrows the copied keys with their offsets relative to the earliest key.
    pub fn keys(&self) -> &[ClipboardKey] {
        &self.keys
    }
}
