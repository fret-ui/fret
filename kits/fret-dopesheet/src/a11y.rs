//! Host-owned announcements with no platform accessibility dependencies.

use crate::{DopesheetOutcome, DopesheetSession};
use dopesheet::{
    ClipId, InstanceId, KeyId, MarkerId, TickReal, TrackId,
    format::{StackLabel, format_unit_suffix},
    interaction::{LoopMode, SelectionSet},
    model::TrackKind,
    transaction::EditDelta,
    view::ViewMode,
};

/// Locale-independent live-region payloads. Hosts choose what to announce and
/// translate each variant directly, using the original identifiers and values.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum DopesheetA11yEvent<'a> {
    /// Current transport state.
    Playback {
        /// Whether the transport is running.
        playing: bool,
    },
    /// Exact sub-tick position and nearest frame when representable.
    Playhead {
        /// Exact Q64.64 timeline position.
        tick: TickReal,
        /// Frame index at the nearest whole tick.
        frame: Option<i64>,
    },
    /// Stable handles in the active pane, including key and track pairs.
    Selection(&'a SelectionSet),
    /// A key transaction committed for the indicated selection.
    KeysEdited {
        /// Primary key and its owning track before the transaction.
        primary: (TrackId, KeyId),
        /// Number of selected keys edited.
        count: usize,
    },
    /// The original selection before deletion.
    KeysDeleted {
        /// Primary key and its owning track before the transaction.
        primary: (TrackId, KeyId),
        /// Number of selected keys removed.
        count: usize,
    },
    /// Clip placement, trim or source changes committed by the gesture.
    ClipsEdited {
        /// Initiating clip when changed, otherwise the last affected clip.
        primary: ClipId,
        /// Number of affected clips.
        count: usize,
    },
    /// Clips removed from the document.
    ClipsDeleted {
        /// Last removed clip in selection order.
        primary: ClipId,
        /// Number of removed clips.
        count: usize,
    },
    /// Markers moved by the gesture.
    MarkersEdited {
        /// Initiating marker when changed.
        primary: MarkerId,
        /// Number of affected markers.
        count: usize,
    },
    /// Markers removed from the document.
    MarkersDeleted {
        /// Last removed marker in selection order.
        primary: MarkerId,
        /// Number of removed markers.
        count: usize,
    },
    /// A live track and its unformatted metadata.
    Focus {
        /// Live document handle.
        track: TrackId,
        /// Original track name, including an empty name.
        name: &'a str,
        /// Whether this track stores a continuous curve.
        curve: bool,
        /// Editor mode of the active pane.
        mode: ViewMode,
    },
    /// The focused track was cleared or retired.
    FocusCleared,
    /// Current horizontal and vertical viewport.
    Zoom {
        /// Left edge in timeline ticks.
        start: TickReal,
        /// Visible horizontal span in ticks.
        ticks: f64,
        /// Bottom of the visible value range.
        min: f64,
        /// Top of the visible value range.
        max: f64,
    },
    /// The current loop range, or disabled looping.
    Loop(LoopMode),
    /// Raw application transaction label after a successful history action.
    Undo(&'a str),
    /// Raw application transaction label after a successful redo.
    Redo(&'a str),
    /// A committed host edit, including key insert, update and removal operations.
    Edit(&'a EditDelta),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change<T> {
    Edited { primary: T, count: usize },
    Deleted { primary: T, count: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryAction {
    Undo,
    Redo,
}

/// Focus captured against a particular document lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackFocus {
    instance: InstanceId,
    track: TrackId,
}

impl TrackFocus {
    /// Bind a live track at focus acquisition, before any document replacement.
    pub fn capture(session: &DopesheetSession, track: TrackId) -> Option<Self> {
        session.doc().track(track)?;
        Some(Self {
            instance: session.doc().instance_id(),
            track,
        })
    }

    fn resolve(self, session: &DopesheetSession) -> Option<TrackId> {
        (self.instance == session.doc().instance_id()).then_some(self.track)
    }
}

impl DopesheetA11ySummary {
    /// Publish a single typed status for a host-initiated seek or frame step.
    pub fn position(session: &DopesheetSession) -> DopesheetA11yEvent<'_> {
        let tick = session.playhead();
        let timebase = session.doc().timebase();
        let frame = tick.round_tick().and_then(|t| {
            timebase
                .frame_rate
                .tick_to_frame_nearest(t, timebase.ticks_per_second)
                .ok()
        });
        DopesheetA11yEvent::Playhead { tick, frame }
    }

    /// Resolve focus at announcement time to avoid reporting stale handles.
    pub fn focus(session: &DopesheetSession, focus: Option<TrackFocus>) -> DopesheetA11yEvent<'_> {
        let Some((track, entry)) = focus
            .and_then(|focus| focus.resolve(session))
            .and_then(|id| Some((id, session.doc().track(id)?)))
        else {
            return DopesheetA11yEvent::FocusCleared;
        };
        DopesheetA11yEvent::Focus {
            track,
            name: &entry.properties().name,
            curve: matches!(entry.kind(), TrackKind::Curve(_)),
            mode: session.view_mode(),
        }
    }

    /// Publish changed fields immediately after routing input to this pane.
    /// A no-op or hover produces no announcements.
    pub fn emit_input<'a>(
        session: &'a DopesheetSession,
        outcome: &DopesheetOutcome,
        mut emit: impl FnMut(DopesheetA11yEvent<'a>),
    ) {
        if outcome.playback_changed {
            emit(DopesheetA11yEvent::Playback {
                playing: session.is_playing(),
            });
        }
        if outcome.playhead_changed {
            emit(Self::position(session));
        }
        let history = match outcome.history {
            Some(HistoryAction::Undo) => Self::undo_event(session),
            Some(HistoryAction::Redo) => Self::redo_event(session),
            None => None,
        };
        if let Some(event) = history {
            emit(event);
        }
        if let Some(change) = outcome.key_change {
            emit(match change {
                Change::Edited { primary, count } => {
                    DopesheetA11yEvent::KeysEdited { primary, count }
                }
                Change::Deleted { primary, count } => {
                    DopesheetA11yEvent::KeysDeleted { primary, count }
                }
            });
        }
        if let Some(change) = outcome.clip_change {
            emit(match change {
                Change::Edited { primary, count } => {
                    DopesheetA11yEvent::ClipsEdited { primary, count }
                }
                Change::Deleted { primary, count } => {
                    DopesheetA11yEvent::ClipsDeleted { primary, count }
                }
            });
        }
        if let Some(change) = outcome.marker_change {
            emit(match change {
                Change::Edited { primary, count } => {
                    DopesheetA11yEvent::MarkersEdited { primary, count }
                }
                Change::Deleted { primary, count } => {
                    DopesheetA11yEvent::MarkersDeleted { primary, count }
                }
            });
        }
        if outcome.selection_changed {
            emit(DopesheetA11yEvent::Selection(session.selection()));
        }
        if outcome.zoom_changed {
            emit(Self::zoom(session));
        }
    }

    /// Project the viewport after an explicit zoom command.
    pub fn zoom(session: &DopesheetSession) -> DopesheetA11yEvent<'_> {
        let view = session.viewport();
        let [min, max] = crate::paint::value_bounds(session);
        DopesheetA11yEvent::Zoom {
            start: view.time_min,
            ticks: view.time_spanned,
            min,
            max,
        }
    }

    /// Publish transport settings after host commands such as toggling looping.
    pub fn emit_transport(
        session: &DopesheetSession,
        mut emit: impl FnMut(DopesheetA11yEvent<'_>),
    ) {
        emit(DopesheetA11yEvent::Playback {
            playing: session.is_playing(),
        });
        emit(DopesheetA11yEvent::Loop(session.playback().loop_mode()));
        emit(Self::position(session));
    }

    /// Publish the label moved onto the redo stack after a successful undo.
    pub fn undo_event(session: &DopesheetSession) -> Option<DopesheetA11yEvent<'_>> {
        session.history().redo_label().map(DopesheetA11yEvent::Undo)
    }

    /// Publish the label moved onto the undo stack after a successful redo.
    pub fn redo_event(session: &DopesheetSession) -> Option<DopesheetA11yEvent<'_>> {
        session.history().undo_label().map(DopesheetA11yEvent::Redo)
    }
}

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
    pub fn new(session: &DopesheetSession, focus: Option<TrackFocus>) -> Self {
        let track = focus
            .and_then(|focus| focus.resolve(session))
            .and_then(|id| session.doc().track(id))
            .map(|entry| {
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

#[cfg(test)]
mod tests {
    use super::{DopesheetA11yEvent as Event, DopesheetA11ySummary as Summary, *};
    use dopesheet::{
        DocId, Tick, TickRange,
        model::{CurveKey, CurveTrack, TimelineDoc, TrackProperties},
        transaction::EditOp,
        view::Viewport2D,
    };

    #[test]
    fn transport_and_zoom_carry_numbers_even_without_a_formatted_readout() {
        let mut session = DopesheetSession::new(DocId(7), Viewport2D::default()).unwrap();
        let range = TickRange::try_new(Tick(0), Tick(100)).unwrap();
        session.set_loop_mode(LoopMode::Range(range));
        session.set_playhead(TickReal::try_from_f64(3.25).unwrap());
        session.toggle_playback();
        let mut seen = 0;
        Summary::emit_transport(&session, |event| {
            match event {
                Event::Playback { playing } => assert!(playing),
                Event::Playhead { tick, frame } => {
                    assert_eq!(tick.to_f64(), 3.25);
                    assert_eq!(frame, Some(0));
                }
                Event::Loop(LoopMode::Range(value)) => assert_eq!(value, range),
                _ => panic!("unexpected transport event"),
            }
            seen += 1;
        });
        assert_eq!(seen, 3);
        let mut view = *session.viewport();
        view.time_spanned = 123.5;
        session.set_viewport(view).unwrap();
        assert!(matches!(
            Summary::zoom(&session),
            Event::Zoom { ticks: 123.5, .. }
        ));
    }

    #[test]
    fn deletion_reports_only_removed_keys_and_markers_in_order() {
        use dopesheet::{
            PayloadId,
            model::{Marker, MarkerTrack, TrackFlags},
        };
        use fret_core::{InputEvent, KeyCode, KeyStroke, Modifiers};
        for with_key in [false, true] {
            let mut doc = TimelineDoc::new(DocId(13));
            let mut add = || {
                let mut curve = CurveTrack::default();
                let key = curve
                    .insert_key(CurveKey::new(Tick(40), 1., Default::default()))
                    .unwrap();
                (doc.add_track(None, TrackKind::Curve(curve)).unwrap(), key)
            };
            let editable = add();
            let locked = add();
            doc.set_track_properties(
                locked.0,
                TrackProperties {
                    flags: TrackFlags::LOCKED,
                    ..Default::default()
                },
            )
            .unwrap();
            let owner = doc
                .add_track(None, TrackKind::Marker(MarkerTrack::default()))
                .unwrap();
            let marker = doc
                .add_marker(
                    owner,
                    Marker::new(
                        TickRange::try_new(Tick(2), Tick(1)).unwrap(),
                        PayloadId(1),
                        "Cue".into(),
                    ),
                )
                .unwrap();
            let mut session = DopesheetSession::from_doc(doc, Viewport2D::default()).unwrap();
            if with_key {
                session.view_mut().selection.keys.push(editable);
            }
            session.view_mut().selection.keys.push(locked);
            session.view_mut().selection.markers.push(marker);
            let event = InputEvent::KeyDown {
                stroke: KeyStroke {
                    key: KeyCode::Delete,
                    modifiers: Modifiers::default(),
                    physical_key: None,
                },
                repeat: false,
            };
            let result = crate::DopesheetInput::new()
                .handle_event(
                    &mut session,
                    fret_render::Rect::new(0., 0., 400., 160.),
                    &event,
                    Modifiers::default(),
                )
                .unwrap();
            let mut seen = Vec::new();
            Summary::emit_input(&session, &result, |event| match event {
                Event::KeysDeleted { primary, count: 1 } if primary == editable => seen.push("key"),
                Event::MarkersDeleted { primary, count: 1 } if primary == marker => {
                    seen.push("marker")
                }
                Event::Selection(_) => seen.push("selection"),
                _ => panic!("unexpected event {event:?}"),
            });
            if with_key {
                assert_eq!(seen, ["key", "marker", "selection"]);
            } else {
                assert_eq!(seen, ["marker", "selection"]);
            }
            assert!(
                session
                    .doc()
                    .curve_track(locked.0)
                    .unwrap()
                    .key(locked.1)
                    .is_some()
            );
        }
    }

    #[test]
    fn focus_cannot_cross_reload_even_when_track_slots_are_reused() {
        let make = || {
            let mut doc = TimelineDoc::new(DocId(7));
            let id = doc.add_track(None, TrackKind::Group).unwrap();
            (doc, id)
        };
        let (doc, id) = make();
        let mut session = DopesheetSession::from_doc(doc, Viewport2D::default()).unwrap();
        let old = TrackFocus::capture(&session, id).unwrap();
        let (replacement, new_id) = make();
        assert_eq!(id, new_id);
        session.reload(replacement).unwrap();
        assert!(matches!(
            Summary::focus(&session, Some(old)),
            Event::FocusCleared
        ));
        assert!(Summary::new(&session, Some(old)).track().is_none());
        assert!(matches!(
            Summary::focus(&session, TrackFocus::capture(&session, new_id)),
            Event::Focus { .. }
        ));
    }

    #[test]
    fn focus_and_committed_edits_preserve_host_metadata_and_stable_handles() {
        let mut doc = TimelineDoc::new(DocId(8));
        let mut curve = CurveTrack::default();
        let id = curve
            .insert_key(CurveKey::new(Tick(42), 1., Default::default()))
            .unwrap();
        let track = doc.add_track(None, TrackKind::Curve(curve)).unwrap();
        let name = "  曲線 / Δ  ";
        doc.set_track_properties(
            track,
            TrackProperties {
                name: name.into(),
                ..Default::default()
            },
        )
        .unwrap();
        let mut session = DopesheetSession::from_doc(doc, Viewport2D::default()).unwrap();
        let focus = Summary::focus(&session, TrackFocus::capture(&session, track));
        assert!(matches!(
            focus,
            Event::Focus { name: value, curve: true, track: key, .. }
                if value == name && key == track
        ));
        assert!(matches!(
            Summary::focus(&session, None),
            Event::FocusCleared
        ));
        let delta = EditDelta::new(session.doc(), vec![EditOp::RemoveCurveKey { track, id }]);
        let mut count = 0;
        session
            .apply_edit_with_announcement(&delta, "任意のラベル", |event| {
                let Event::Edit(edit) = event else { panic!() };
                let [
                    EditOp::RemoveCurveKey {
                        track: owner,
                        id: key,
                    },
                ] = edit.forward_ops.as_slice()
                else {
                    panic!()
                };
                assert_eq!((*owner, *key), (track, id));
                count += 1;
            })
            .unwrap();
        assert_eq!(count, 1);
        assert!(
            session
                .apply_edit_with_announcement(&delta, "retry", |_| panic!("stale edit"))
                .is_err()
        );
        assert!(session.undo().unwrap());
        assert!(matches!(
            Summary::undo_event(&session),
            Some(Event::Undo("任意のラベル"))
        ));
    }
}
