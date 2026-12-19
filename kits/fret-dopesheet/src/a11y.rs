//! Host-owned announcements with no platform accessibility dependencies.

use crate::DopesheetSession;
use dopesheet::{
    TrackId,
    format::{StackLabel, format_unit_suffix},
};

/// English announcements for hosts to present on demand, independently of playback ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DopesheetA11ySummary {
    playhead: String,
    selection: String,
    track: Option<String>,
    undo: Option<String>,
    redo: Option<String>,
}

impl DopesheetA11ySummary {
    /// Capture status after a jump, selection change, focus change or history transaction.
    pub fn new(session: &DopesheetSession, focus: Option<TrackId>) -> Self {
        let track = focus.and_then(|id| session.doc().track(id)).map(|entry| {
            let name = entry.properties().name.trim();
            let mut announcement = if name.is_empty() {
                "Unnamed track".to_owned()
            } else {
                format!("Track {name}")
            };
            let mut suffix = StackLabel::<32>::new();
            format_unit_suffix(entry.properties().unit, &mut suffix);
            if !suffix.as_str().is_empty() {
                announcement.push_str(", ");
                announcement.push_str(suffix.as_str());
            }
            announcement
        });
        let count = session.selection_count();
        let selection = match count {
            0 => "Selection cleared".to_owned(),
            1 => "1 item selected".to_owned(),
            _ => format!("{count} items selected"),
        };
        Self {
            playhead: format!("Playhead {}", session.readout().as_str()),
            selection,
            track,
            undo: session
                .history()
                .undo_label()
                .map(|label| format!("Undo {label}")),
            redo: session
                .history()
                .redo_label()
                .map(|label| format!("Redo {label}")),
        }
    }

    /// Announce a successful undo using the transaction just moved onto the redo stack.
    pub fn after_undo(session: &DopesheetSession) -> Option<String> {
        session
            .history()
            .redo_label()
            .map(|label| format!("Undid {label}"))
    }

    /// Announce a successful redo using the transaction just restored to the undo stack.
    pub fn after_redo(session: &DopesheetSession) -> Option<String> {
        session
            .history()
            .undo_label()
            .map(|label| format!("Redid {label}"))
    }

    /// Position in the pane's ruler units.
    pub fn playhead(&self) -> &str {
        &self.playhead
    }

    /// Total selected objects in the active pane.
    pub fn selection(&self) -> &str {
        &self.selection
    }

    /// Name and optional unit of the focused track if its handle is current.
    pub fn track(&self) -> Option<&str> {
        self.track.as_deref()
    }

    /// Next undo action, suitable for announcing before invocation.
    pub fn undo(&self) -> Option<&str> {
        self.undo.as_deref()
    }

    /// Next redo action, suitable for announcing before invocation.
    pub fn redo(&self) -> Option<&str> {
        self.redo.as_deref()
    }
}
