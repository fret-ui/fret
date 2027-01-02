//! Fret input translated to canvas-local engine gestures.

use crate::a11y::{Change, HistoryAction};
use crate::{DopesheetError, DopesheetSession};
use dopesheet::interaction::{
    CaptureEffect, CursorHint, EditCapabilities, HitTarget, InputOutcome, Modifiers as Keys,
    PointerButton as Button, RepaintHint, TimelineCommand, TimelineInput, TimelineKey,
    WheelGranularity,
};
use dopesheet::{
    ClipId, KeyId, MarkerId, PayloadId, Tick, TickRange, TrackId,
    model::{CurveKey, TimelineDoc, TrackKind},
    transaction::{CommitKind, CommitSummary},
};
use fret_canvas::pane_local_point;
use fret_core::{
    CursorIcon, InputEvent, KeyCode, Modifiers, NavDirection, OccupantId, PointerButton, PointerId,
    SeatId, UiTree, behaviors::Interaction,
};
use fret_render::Rect;

/// Presenter effects and changes resulting from a single event.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct DopesheetOutcome {
    /// Stop propagation to other handlers.
    pub consumed: bool,
    /// Refresh the view and its projections.
    pub needs_redraw: bool,
    /// A committed transaction changed the document.
    pub document_changed: bool,
    /// Semantic receipt for a successful publication, including undo and redo.
    pub committed: Option<CommitSummary>,
    /// Stable selection handles changed.
    pub selection_changed: bool,
    /// The shared playhead moved.
    pub playhead_changed: bool,
    /// The transport started or paused.
    pub playback_changed: bool,
    /// The time scale or vertical value range changed.
    pub zoom_changed: bool,
    pub(crate) key_change: Option<Change<KeyRef>>,
    pub(crate) clip_change: Option<Change<ClipId>>,
    pub(crate) marker_change: Option<Change<MarkerId>>,
    pub(crate) history: Option<HistoryAction>,
    /// Ordered seek or frame step to append to the current playback report.
    pub playback_interval: Option<dopesheet::eval::EvalInterval>,
    /// The canvas transform or extent changed.
    pub viewport_changed: bool,
    /// Whether the host should continue sampling time.
    pub needs_tick: bool,
    /// Scheduling hint telling host event loops whether continuous ticking is required.
    pub repaint_hint: RepaintHint,
    /// Clip activated by a primary double-click or double-tap (for example sub-sequence drill-in).
    pub activated_clip: Option<(TrackId, ClipId, PayloadId)>,
    /// Canvas hit target resolved on a secondary (context-menu) pointer press.
    pub context_hit: Option<HitTarget>,
    /// Capture transition in engine button coordinates. Use the original Fret button for capture.
    pub capture: CaptureEffect,
    /// Capture this pointer until release or cancellation.
    pub capture_requested: bool,
    /// Release the previously captured pointer.
    pub capture_released: bool,
    /// Requested cursor for this pane.
    pub cursor: Option<CursorIcon>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Capture {
    seat: SeatId,
    id: PointerId,
    physical: PointerButton,
    routed: Button,
    layout: PaneLayout,
    target: EditTarget,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PaneLayout {
    bounds: Rect,
    transform: Option<(OccupantId, fret_render::Homography2d)>,
}

/// Reusable input router. Capture belongs to the session so reload invalidates it immediately.
#[derive(Debug, Default)]
pub struct DopesheetInput {
    keys: Vec<(KeyRef, KeyValue)>,
    clips: Vec<(ClipId, [Tick; 4])>,
    markers: Vec<(MarkerId, TickRange)>,
}

type KeyRef = (TrackId, KeyId);

#[derive(Debug, Clone, Copy, Default)]
enum EditTarget {
    Key(KeyRef),
    Clip(ClipId),
    Marker(MarkerId),
    #[default]
    Other,
}

#[derive(Debug, PartialEq)]
enum KeyValue {
    Curve(CurveKey),
    Timed(Tick),
}

fn key_value(doc: &TimelineDoc, (track, id): KeyRef) -> Option<KeyValue> {
    match doc.track(track)?.kind() {
        TrackKind::Curve(curve) => curve.key(id).map(KeyValue::Curve),
        TrackKind::Quat(track) => Some(KeyValue::Timed(track.times()[track.dense_index(id)?])),
        TrackKind::Discrete(track) => Some(KeyValue::Timed(track.times()[track.dense_index(id)?])),
        _ => None,
    }
}

fn clip_value(doc: &TimelineDoc, id: ClipId) -> Option<[Tick; 4]> {
    let clip = doc.clip(id)?;
    Some([
        clip.start,
        clip.duration,
        clip.source_in,
        clip.warp_phase_offset,
    ])
}

// Only read committed values at the commit boundary. Reuse scratch storage and
// include a grabbed handle even if the engine kept the previous selection.
fn capture_values<T: Copy + Eq, V>(
    out: &mut Vec<(T, V)>,
    selection: &[T],
    target: Option<T>,
    value: impl Fn(T) -> Option<V>,
) {
    out.clear();
    let extra = target.filter(|id| !selection.contains(id));
    out.extend(
        selection
            .iter()
            .copied()
            .chain(extra)
            .filter_map(|id| Some((id, value(id)?))),
    );
}

fn committed_change<T: Copy + Eq, V: PartialEq>(
    before: &[(T, V)],
    target: Option<T>,
    deleted: bool,
    value: impl Fn(T) -> Option<V>,
) -> Option<Change<T>> {
    let mut primary = None;
    let mut count = 0;
    for (id, old) in before {
        let changed = match value(*id) {
            None => deleted,
            Some(new) => !deleted && new != *old,
        };
        if changed {
            count += 1;
            if primary.is_none() || primary != target {
                primary = Some(*id);
            }
        }
    }
    let primary = primary?;
    Some(if deleted {
        Change::Deleted { primary, count }
    } else {
        Change::Edited { primary, count }
    })
}

fn may_mutate_keydown(session: &DopesheetSession, key: &KeyCode, modifiers: Keys) -> bool {
    if session.capture.is_some() {
        return false;
    }
    let Some(tkey) = timeline_key(key) else {
        return false;
    };
    if let Some(cmd) = session.view().key_map.resolve(tkey, modifiers) {
        return !matches!(
            cmd,
            TimelineCommand::TogglePlayback
                | TimelineCommand::StepBackward
                | TimelineCommand::StepForward
                | TimelineCommand::StepLargeBackward
                | TimelineCommand::StepLargeForward
                | TimelineCommand::SeekStart
                | TimelineCommand::SeekEnd
                | TimelineCommand::Cancel
                | TimelineCommand::ClearSelection
                | TimelineCommand::SelectAll
                | TimelineCommand::CopySelection
                | TimelineCommand::FrameAll
                | TimelineCommand::FrameSelection
                | TimelineCommand::FrameVisible
                | TimelineCommand::FrameSelectionOrAll
                | TimelineCommand::JumpPrevKey
                | TimelineCommand::JumpNextKey
                | TimelineCommand::JumpPrevKeyOfType(_)
                | TimelineCommand::JumpNextKeyOfType(_)
                | TimelineCommand::JumpPrevMarker
                | TimelineCommand::JumpNextMarker
                | TimelineCommand::ToggleLoop
                | TimelineCommand::ToggleSoftSelection
                | TimelineCommand::ToggleRetimeCage
                | TimelineCommand::ZoomIn
                | TimelineCommand::ZoomOut
        );
    }
    // Check default adapter shortcuts that mutate clips without a KeyMap binding.
    session.uses_default_shortcuts()
        && ((modifiers.alt
            && !modifiers.ctrl
            && !modifiers.command
            && matches!(tkey, TimelineKey::Left | TimelineKey::Right)
            && session.selection().clips.len() == 1)
            || (tkey == TimelineKey::KeyS
                && modifiers == Keys::default()
                && !session.selection().clips.is_empty()))
}

struct RoutedOutcome {
    effect: InputOutcome,
    context_hit: Option<HitTarget>,
}

type Result<T> = std::result::Result<T, DopesheetError>;
impl DopesheetInput {
    /// Create an idle router.
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the current capture owner, if any.
    pub fn captured_pointer(&self, session: &DopesheetSession) -> Option<PointerId> {
        session.capture.map(|c| c.id)
    }

    /// Cancel after external capture or focus loss. Live marquees restore the original selection.
    pub fn cancel(&mut self, session: &mut DopesheetSession) -> Result<DopesheetOutcome> {
        self.handle_event(
            session,
            Rect::default(),
            &InputEvent::WindowFocus(false),
            Modifiers::default(),
        )
    }

    /// Dispatch a platform or [`fret_core::EventKind::DoubleClick`] event at a surface-local
    /// layout point in `pane`. Populates [`DopesheetOutcome::activated_clip`] when a clip body
    /// is activated.
    pub fn handle_double_click(
        &mut self,
        session: &mut DopesheetSession,
        pane: Rect,
        point: [f32; 2],
        button: PointerButton,
        modifiers: Modifiers,
    ) -> Result<DopesheetOutcome> {
        if session.capture.is_some() {
            return Ok(DopesheetOutcome {
                needs_tick: session.needs_tick(),
                repaint_hint: session.repaint_hint(),
                ..Default::default()
            });
        }
        let Some([x, y]) = pane_local_point(pane, point) else {
            return Ok(DopesheetOutcome {
                needs_tick: session.needs_tick(),
                repaint_hint: session.repaint_hint(),
                ..Default::default()
            });
        };
        let (width, height) = session.viewport().canvas_px;
        if x >= width || y >= height {
            return Ok(DopesheetOutcome {
                needs_tick: session.needs_tick(),
                repaint_hint: session.repaint_hint(),
                ..Default::default()
            });
        }
        let routed_button = match button {
            PointerButton::Primary => Button::Primary,
            PointerButton::Secondary => Button::Secondary,
            PointerButton::Middle => Button::Middle,
            _ => {
                return Ok(DopesheetOutcome {
                    needs_tick: session.needs_tick(),
                    repaint_hint: session.repaint_hint(),
                    ..Default::default()
                });
            }
        };
        let effect = session.dispatch_input(TimelineInput::PointerDoubleClick {
            button: routed_button,
            pointer_px: (x, y),
            modifiers: keys(modifiers, Modifiers::default()),
        })?;
        let repaint_hint = session.repaint_hint().merge(effect.repaint_hint);
        Ok(DopesheetOutcome {
            consumed: effect.consumed,
            needs_redraw: effect.needs_redraw,
            selection_changed: effect.changes.selection_changed,
            playhead_changed: effect.changes.playhead_changed,
            playback_changed: effect.changes.playback_changed,
            zoom_changed: effect.changes.zoom_changed,
            viewport_changed: effect.changes.viewport_changed,
            playback_interval: effect.playback_interval,
            activated_clip: effect.activated_clip,
            repaint_hint,
            needs_tick: repaint_hint.needs_tick(),
            capture: effect.capture,
            capture_requested: matches!(effect.capture, CaptureEffect::Acquire(_)),
            capture_released: matches!(effect.capture, CaptureEffect::Release(_)),
            cursor: Some(cursor(effect.cursor)),
            ..Default::default()
        })
    }

    /// Route surface events for a live occupant after the host's hit/clip routing.
    /// Invert ancestor and node transforms into the same layout space as overlay paint.
    /// Read-only panes allow selection and navigation. Losing edit eligibility cancels a drag.
    /// After dispatch, use [UiTree::with_input_origin] to carry the response seat for pointer events.
    pub fn handle_tree_event(
        &mut self,
        session: &mut DopesheetSession,
        tree: &UiTree,
        pane: OccupantId,
        event: &InputEvent,
    ) -> Result<DopesheetOutcome> {
        self.handle_tree_event_with_modifiers(session, tree, pane, event, Modifiers::default())
    }

    /// As above, with host keyboard modifiers for pointer gestures.
    pub fn handle_tree_event_with_modifiers(
        &mut self,
        session: &mut DopesheetSession,
        tree: &UiTree,
        pane: OccupantId,
        event: &InputEvent,
        modifiers: Modifiers,
    ) -> Result<DopesheetOutcome> {
        self.handle(
            session,
            tree.bounds(pane.node()).unwrap_or_default(),
            None,
            Some((tree, pane)),
            event,
            modifiers,
        )
    }

    /// Route a pre-mapped layout event. The pane bounds crop the canvas at its layout
    /// origin. Update the full canvas size explicitly during layout, before rebuilding.
    /// Wheel zooms at the pointer, trackpad scrolls, Shift pans and Ctrl/Command zooms.
    /// Pointer modifiers supplement event-local keyboard and scroll modifiers.
    /// F frames all content. Shift+F frames the selection.
    /// S splits a selected clip at the playhead. Alt+Left/Right slips it one frame,
    /// and Alt+Shift+Left/Right slides it between its neighbors.
    /// On error the gesture is aborted and the presenter should release any capture.
    pub fn handle_event(
        &mut self,
        session: &mut DopesheetSession,
        pane: Rect,
        event: &InputEvent,
        modifiers: Modifiers,
    ) -> Result<DopesheetOutcome> {
        self.handle_clipped_event(session, pane, None, event, modifiers)
    }

    /// Route a layout-space event with an optional additional scissor in the same space.
    pub fn handle_clipped_event(
        &mut self,
        session: &mut DopesheetSession,
        pane: Rect,
        clip: Option<Rect>,
        event: &InputEvent,
        modifiers: Modifiers,
    ) -> Result<DopesheetOutcome> {
        self.handle(session, pane, clip, None, event, modifiers)
    }

    fn handle(
        &mut self,
        session: &mut DopesheetSession,
        pane: Rect,
        clip: Option<Rect>,
        tree: Option<(&UiTree, OccupantId)>,
        event: &InputEvent,
        modifiers: Modifiers,
    ) -> Result<DopesheetOutcome> {
        let capture = session.capture;
        let seat = event
            .explicit_seat()
            .unwrap_or_else(|| tree.map_or(SeatId::PRIMARY, |(tree, _)| tree.event_seat()));
        // A foreign event can be the first notification that the owner lost permission.
        let owner = capture.map_or(seat, |c| c.seat);
        let access = pane_access(session, tree, owner);
        if access.is_some()
            && let Some(c) = capture
            && (c.seat != seat && !matches!(event, InputEvent::WindowFocus(false))
                || event.pointer_id().is_some_and(|id| c.id != id)
                || matches!(event, InputEvent::PointerDown { button, .. } | InputEvent::PointerUp { button, .. } if *button != c.physical))
        {
            let repaint_hint = session.repaint_hint();
            return Ok(DopesheetOutcome {
                needs_tick: repaint_hint.needs_tick(),
                repaint_hint,
                ..Default::default()
            });
        }
        let head = session.doc().history_head();
        let before_axis = crate::paint::value_bounds(session);
        let target = capture.map(|c| c.target).unwrap_or_default();
        let key_target = if let EditTarget::Key(key) = target {
            Some(key)
        } else {
            None
        };
        let clip_target = if let EditTarget::Clip(id) = target {
            Some(id)
        } else {
            None
        };
        let marker_target = if let EditTarget::Marker(id) = target {
            Some(id)
        } else {
            None
        };
        // Legacy accessibility events need an affected handle for each category of a mixed edit.
        // Skip capturing pre-edit snapshots on non-mutating key presses.
        let inspect = match event {
            InputEvent::KeyDown { stroke, .. } => {
                may_mutate_keydown(session, &stroke.key, keys(modifiers, stroke.modifiers))
            }
            InputEvent::PointerUp { .. } => capture.is_some(),
            _ => false,
        };
        if inspect {
            let doc = session.doc();
            let selection = session.selection();
            capture_values(&mut self.keys, &selection.keys, key_target, |key| {
                key_value(doc, key)
            });
            capture_values(&mut self.clips, &selection.clips, clip_target, |id| {
                clip_value(doc, id)
            });
            capture_values(&mut self.markers, &selection.markers, marker_target, |id| {
                doc.marker(id).map(|m| m.range)
            });
        }
        let routed = match access {
            Some(PaneAccess { editable: true, .. }) => {
                route(session, pane, clip, tree, event, modifiers, seat)
            }
            Some(PaneAccess {
                editable: false, ..
            }) => {
                let mut hit = None;
                let effect = session.with_read_only_input(|s| {
                    let r = route(s, pane, clip, tree, event, modifiers, seat)?;
                    hit = r.context_hit;
                    Ok(r.effect)
                });
                effect.map(|effect| RoutedOutcome {
                    effect,
                    context_hit: hit,
                })
            }
            None => blur(session).map(|effect| RoutedOutcome {
                effect,
                context_hit: None,
            }),
        };
        let (effect, context_hit) = match routed {
            Ok(RoutedOutcome {
                effect,
                context_hit,
            }) => (effect, context_hit),
            Err(error) => {
                let _ = blur(session);
                session.capture = None;
                return Err(error);
            }
        };
        let released = matches!(effect.capture, CaptureEffect::Release(_));
        if released {
            session.capture = None;
        }
        let document_changed = head != session.doc().history_head();
        let committed = effect.committed.or_else(|| {
            // The Fret slip and slide shortcuts publish through the same host history.
            document_changed
                .then(|| session.last_commit().cloned())
                .flatten()
        });
        let kind = committed.as_ref().map(|commit| commit.kind);
        let history = match kind {
            Some(CommitKind::Undo) => Some(HistoryAction::Undo),
            Some(CommitKind::Redo) => Some(HistoryAction::Redo),
            _ => None,
        };
        let (key_change, clip_change, marker_change) =
            if committed.is_some() && history.is_none() && inspect {
                let deleting = kind == Some(CommitKind::Deleted);
                let doc = session.doc();
                (
                    committed_change(&self.keys, key_target, deleting, |key| key_value(doc, key)),
                    committed_change(&self.clips, clip_target, deleting, |id| clip_value(doc, id)),
                    committed_change(&self.markers, marker_target, deleting, |id| {
                        doc.marker(id).map(|m| m.range)
                    }),
                )
            } else {
                (None, None, None)
            };
        let repaint_hint = session.repaint_hint().merge(effect.repaint_hint);
        Ok(DopesheetOutcome {
            consumed: effect.consumed || released || context_hit.is_some(),
            needs_redraw: effect.needs_redraw || document_changed,
            document_changed,
            committed,
            key_change,
            clip_change,
            marker_change,
            history,
            playback_changed: effect.changes.playback_changed,
            zoom_changed: effect.changes.zoom_changed
                || before_axis != crate::paint::value_bounds(session),
            selection_changed: effect.changes.selection_changed,
            playhead_changed: effect.changes.playhead_changed,
            playback_interval: effect.playback_interval,
            viewport_changed: effect.changes.viewport_changed,
            repaint_hint,
            needs_tick: repaint_hint.needs_tick(),
            activated_clip: effect.activated_clip,
            context_hit,
            capture: effect.capture,
            capture_requested: matches!(effect.capture, CaptureEffect::Acquire(_)),
            capture_released: released,
            cursor: if released {
                Some(CursorIcon::Default)
            } else {
                event.pointer_id().is_some().then(|| cursor(effect.cursor))
            },
        })
    }
}

fn blur(s: &mut DopesheetSession) -> Result<InputOutcome> {
    s.dispatch_input(TimelineInput::WindowBlur)
}

fn plain(effect: InputOutcome) -> RoutedOutcome {
    RoutedOutcome {
        effect,
        context_hit: None,
    }
}

fn cursor(hint: CursorHint) -> CursorIcon {
    match hint {
        CursorHint::Default => CursorIcon::Default,
        CursorHint::Grab => CursorIcon::Grab,
        CursorHint::Grabbing => CursorIcon::Grabbing,
        CursorHint::ResizeEw => CursorIcon::EwResize,
        CursorHint::ResizeNs => CursorIcon::NsResize,
        CursorHint::ResizeNwse => CursorIcon::NwseResize,
        CursorHint::ResizeNesw => CursorIcon::NeswResize,
        CursorHint::Crosshair => CursorIcon::Crosshair,
        CursorHint::Move | CursorHint::AllScroll => CursorIcon::Move,
        CursorHint::NotAllowed => CursorIcon::NotAllowed,
    }
}

fn keys(m: Modifiers, extra: Modifiers) -> Keys {
    Keys {
        shift: m.shift || extra.shift,
        ctrl: m.ctrl || extra.ctrl,
        alt: m.alt || extra.alt,
        command: m.meta || extra.meta,
    }
}

struct PaneAccess {
    editable: bool,
}

fn pane_access(
    s: &DopesheetSession,
    tree: Option<(&UiTree, OccupantId)>,
    seat: SeatId,
) -> Option<PaneAccess> {
    let Some((tree, id)) = tree else {
        return Some(PaneAccess { editable: true });
    };
    if !id.is_live_in(tree)
        || s.capture
            .and_then(|c| c.layout.transform)
            .is_some_and(|(owner, _)| owner != id)
    {
        return None;
    }
    let root = tree.interaction_root(id.node());
    if tree.can_interact_for_seat(root, seat, id.node(), Interaction::Edit) {
        return Some(PaneAccess { editable: true });
    }
    // Pending drags are mutations even before they acquire a preview lease.
    (!s.view().has_active_mutation()
        && tree.can_interact_for_seat(root, seat, id.node(), Interaction::Activate))
    .then_some(PaneAccess { editable: false })
}

fn route(
    s: &mut DopesheetSession,
    pane: Rect,
    clip: Option<Rect>,
    tree: Option<(&UiTree, OccupantId)>,
    event: &InputEvent,
    m: Modifiers,
    seat: SeatId,
) -> Result<RoutedOutcome> {
    // A repeated physical down means the previous up was lost. Reject this down
    // after releasing capture, so the presenter never needs two effects in one event.
    if s.capture.is_some() && matches!(event, InputEvent::PointerDown { .. }) {
        return blur(s).map(plain);
    }
    // Incompatible pinch zoom during an active keyframe/clip/marker edit capture must be
    // ignored cleanly rather than invoking `set_viewport` -> `DopesheetError::Captured` -> blur.
    if (s.capture.is_some() || s.view().has_active_mutation())
        && matches!(event, InputEvent::Pinch { .. })
    {
        return Ok(plain(InputOutcome {
            consumed: true,
            ..Default::default()
        }));
    }
    let mut point = match *event {
        InputEvent::WindowFocus(false)
        | InputEvent::PointerCancel { .. }
        | InputEvent::PointerLeave { .. } => return blur(s).map(plain),
        InputEvent::KeyDown { ref stroke, repeat } => {
            return keyboard(s, &stroke.key, keys(m, stroke.modifiers), repeat).map(plain);
        }
        InputEvent::PointerDown { point, .. }
        | InputEvent::PointerUp { point, .. }
        | InputEvent::PointerMove { point, .. }
        | InputEvent::Wheel { point, .. }
        | InputEvent::TrackpadScroll { point, .. } => point,
        InputEvent::Pinch { position, .. } | InputEvent::DoubleTap { position, .. } => position,
        _ => return Ok(plain(InputOutcome::default())),
    };
    let mut layout = PaneLayout {
        bounds: pane,
        transform: None,
    };
    if let Some((tree, id)) = tree {
        let Some(mapped) = tree.layout_point(id.node(), point) else {
            return blur(s).map(plain);
        };
        point = mapped;
        if s.capture.is_some() || matches!(event, InputEvent::PointerDown { .. }) {
            let Some(transform) = tree.world_homography(id.node()) else {
                return blur(s).map(plain);
            };
            layout.transform = Some((id, transform));
        }
    }
    let (width, height) = s.viewport().canvas_px;
    let Some([x, y]) = pane_local_point(pane, point) else {
        return blur(s).map(plain);
    };
    if x >= width
        || y >= height
        || clip.is_some_and(|rect| pane_local_point(rect, point).is_none())
        || s.capture.is_some_and(|c| c.layout != layout)
    {
        return blur(s).map(plain);
    }
    let pointer_px = (x, y);
    let mut modifiers = keys(m, Modifiers::default());
    match *event {
        InputEvent::PointerDown {
            id,
            button: physical,
            ..
        } if s.capture.is_none() => {
            if physical == PointerButton::Secondary {
                let hit = s.view().hit_test_point(s.doc(), pointer_px)?;
                return Ok(RoutedOutcome {
                    effect: InputOutcome {
                        consumed: true,
                        ..Default::default()
                    },
                    context_hit: Some(hit),
                });
            }
            let hit = match physical {
                PointerButton::Primary => Some(s.view().hit_test_point(s.doc(), pointer_px)?),
                PointerButton::Middle => None,
                _ => return Ok(plain(InputOutcome::default())),
            };
            let button =
                if hit.is_some_and(|hit| !m.alt || matches!(hit, HitTarget::RetimeCageHandle(_))) {
                    Button::Primary
                } else {
                    Button::Middle
                };
            let mut target = EditTarget::Other;
            if let Some(hit) = hit.filter(|_| button == Button::Primary) {
                target = match &hit {
                    HitTarget::Key { track, keys } => EditTarget::Key((*track, keys.primary)),
                    HitTarget::TangentHandle { track, key, .. } => EditTarget::Key((*track, *key)),
                    HitTarget::ClipWarpKey {
                        warp_track, key, ..
                    } => EditTarget::Key((*warp_track, *key)),
                    HitTarget::ClipBody { clip, .. }
                    | HitTarget::ClipEdge { clip, .. }
                    | HitTarget::ClipFadeHandle { clip, .. } => EditTarget::Clip(*clip),
                    HitTarget::Marker { marker, .. } | HitTarget::MarkerEdge { marker, .. } => {
                        EditTarget::Marker(*marker)
                    }
                    HitTarget::LoopRangeEdge { .. }
                    | HitTarget::LoopRangeBody
                    | HitTarget::WorkRangeEdge { .. }
                    | HitTarget::WorkRangeBody => EditTarget::Other,
                    _ => EditTarget::Other,
                };
                // Toggle existing hits. Let Shift-add start a drag of the extended selection.
                if m.shift {
                    let selected = s.selection();
                    modifiers.ctrl |= match hit {
                        HitTarget::Key { track, keys } => {
                            selected.keys.contains(&(track, keys.primary))
                        }
                        HitTarget::ClipBody { clip, .. } => selected.clips.contains(&clip),
                        HitTarget::Marker { marker, .. } | HitTarget::MarkerEdge { marker, .. } => {
                            selected.markers.contains(&marker)
                        }
                        HitTarget::SummaryKey { .. } => true,
                        _ => false,
                    };
                }
            }
            let effect = s.dispatch_input(TimelineInput::PointerDown {
                button,
                pointer_px,
                modifiers,
            })?;
            if let CaptureEffect::Acquire(routed) = effect.capture {
                s.capture = Some(Capture {
                    target,
                    seat,
                    id,
                    physical,
                    routed,
                    layout,
                });
            }
            Ok(plain(effect))
        }
        InputEvent::DoubleTap { .. } if s.capture.is_none() => s
            .dispatch_input(TimelineInput::PointerDoubleClick {
                button: Button::Primary,
                pointer_px,
                modifiers,
            })
            .map(plain),
        InputEvent::PointerMove { delta, .. } => {
            if !delta.into_iter().all(f32::is_finite) {
                return blur(s).map(plain);
            }
            s.dispatch_input(TimelineInput::PointerMove {
                pointer_px,
                modifiers,
            })
            .map(plain)
        }
        InputEvent::PointerUp { button, .. } => {
            let Some(c) = s.capture.filter(|c| c.physical == button) else {
                return Ok(plain(InputOutcome::default()));
            };
            s.dispatch_input(TimelineInput::PointerUp {
                button: c.routed,
                pointer_px,
                modifiers,
            })
            .map(plain)
        }
        InputEvent::Pinch { delta, phase, .. } => {
            if phase == fret_core::ScrollPhase::Cancelled {
                return Ok(plain(InputOutcome::default()));
            }
            if !delta.is_finite() {
                return blur(s).map(plain);
            }
            let factor = fret_core::input::pinch_magnification_factor(delta);
            let mut viewport = *s.viewport();
            let width = f64::from(viewport.canvas_px.0).max(1.0);
            let frac_x = (f64::from(pointer_px.0) / width).clamp(0.0, 1.0);
            let next_spanned = (viewport.time_spanned / factor).clamp(1.0, 1.0e12);
            let mut changed = false;
            if (next_spanned - viewport.time_spanned).abs()
                > f64::EPSILON * viewport.time_spanned.max(1.0)
            {
                let shift_ticks = frac_x * (viewport.time_spanned - next_spanned);
                let shift = dopesheet::TickReal::try_from_f64(shift_ticks)?;
                viewport.time_spanned = next_spanned;
                viewport.time_min = viewport
                    .time_min
                    .checked_add(shift)
                    .ok_or(dopesheet::CoreError::ArithmeticOverflow)?;
                changed = true;
            }
            // In GraphEditor (or the graph pane of Split), also zoom the vertical value axis
            // around the pointer for natural 2D pinch magnification.
            if let Some((top, bottom)) = viewport.pane_y_ranges().graph
                && pointer_px.1 >= top
                && pointer_px.1 <= bottom
                && bottom > top
            {
                let span = viewport.value_max - viewport.value_min;
                if span.is_finite() && span > 0.0 {
                    let next_span = (span / factor).clamp(1e-6, 1e12);
                    if (next_span - span).abs() > f64::EPSILON * span.max(1.0) {
                        let norm = (1.0 - f64::from(pointer_px.1 - top) / f64::from(bottom - top))
                            .clamp(0.0, 1.0);
                        let anchor = viewport.value_min + norm * span;
                        let next_min = anchor - norm * next_span;
                        let next_max = next_min + next_span;
                        if next_min.is_finite() && next_max.is_finite() && next_max > next_min {
                            viewport.value_min = next_min;
                            viewport.value_max = next_max;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                return Ok(plain(InputOutcome {
                    consumed: true,
                    ..Default::default()
                }));
            }
            s.set_viewport(viewport)?;
            let mut outcome = InputOutcome {
                consumed: true,
                needs_redraw: true,
                needs_tick: s.needs_tick(),
                repaint_hint: s.repaint_hint(),
                ..Default::default()
            };
            outcome.changes.viewport_changed = true;
            outcome.changes.zoom_changed = true;
            Ok(plain(outcome))
        }
        InputEvent::Wheel {
            delta,
            modifiers: extra,
            ..
        } => {
            if !delta.into_iter().all(f32::is_finite) {
                return blur(s).map(plain);
            }
            modifiers = keys(m, extra);
            if !modifiers.shift && !modifiers.alt && delta[0] == 0.0 {
                modifiers.ctrl = true;
            }
            s.dispatch_input(TimelineInput::Wheel {
                delta_x: delta[0],
                delta_y: delta[1],
                pointer_px,
                modifiers,
                granularity: WheelGranularity::Line,
            })
            .map(plain)
        }
        InputEvent::TrackpadScroll {
            delta,
            modifiers: extra,
            phase,
            ..
        } => {
            if phase == fret_core::ScrollPhase::Cancelled {
                return Ok(plain(InputOutcome::default()));
            }
            if !delta.into_iter().all(f32::is_finite) {
                return blur(s).map(plain);
            }
            modifiers = keys(m, extra);
            s.dispatch_input(TimelineInput::Wheel {
                delta_x: delta[0],
                delta_y: delta[1],
                pointer_px,
                modifiers,
                granularity: WheelGranularity::Pixel,
            })
            .map(plain)
        }
        _ => Ok(plain(InputOutcome::default())),
    }
}

fn keyboard(
    s: &mut DopesheetSession,
    key: &KeyCode,
    modifiers: Keys,
    repeat: bool,
) -> Result<InputOutcome> {
    let ignore = || Ok(InputOutcome::default());
    if s.capture.is_some() {
        return if *key == KeyCode::Escape {
            blur(s)
        } else {
            ignore()
        };
    }
    let defaults = s.uses_default_shortcuts();
    if defaults && *key == KeyCode::Escape {
        if repeat || s.selection_count() == 0 {
            return ignore();
        }
        return s.execute_command(TimelineCommand::ClearSelection);
    }
    let Some(key) = timeline_key(key) else {
        return ignore();
    };
    let command = s.view().key_map.resolve(key, modifiers);
    let editable = s
        .view()
        .edit_capabilities()
        .contains(EditCapabilities::CLIP_EDIT);
    // Preserve the editor's Alt-arrow clip tools when exactly one clip is selected.
    if defaults
        && editable
        && modifiers.alt
        && !modifiers.ctrl
        && !modifiers.command
        && matches!(key, TimelineKey::Left | TimelineKey::Right)
        && let &[clip] = s.selection().clips.as_slice()
    {
        let time = s.doc().timebase();
        let frames = if key == TimelineKey::Right { 1 } else { -1 };
        let delta = time
            .frame_rate
            .frame_to_tick(frames, time.ticks_per_second)?
            .as_i64();
        if delta == 0 {
            return ignore();
        }
        if modifiers.shift {
            s.slide_clip(clip, delta)?;
        } else {
            s.slip_clip(clip, delta)?;
        }
        return Ok(InputOutcome {
            consumed: true,
            needs_redraw: true,
            needs_tick: s.needs_tick(),
            repaint_hint: s.repaint_hint(),
            ..Default::default()
        });
    }
    if defaults
        && command.is_none()
        && key == TimelineKey::KeyS
        && modifiers == Keys::default()
        && !repeat
        && editable
        && !s.selection().clips.is_empty()
    {
        return s.execute_command(TimelineCommand::SplitAtPlayhead);
    }
    if repeat
        && !matches!(
            command,
            Some(
                TimelineCommand::StepBackward
                    | TimelineCommand::StepForward
                    | TimelineCommand::StepLargeBackward
                    | TimelineCommand::StepLargeForward
                    | TimelineCommand::JumpPrevKey
                    | TimelineCommand::JumpNextKey
                    | TimelineCommand::JumpPrevMarker
                    | TimelineCommand::JumpNextMarker
                    | TimelineCommand::NudgeLeft
                    | TimelineCommand::NudgeRight
                    | TimelineCommand::ZoomIn
                    | TimelineCommand::ZoomOut
            )
        )
    {
        return ignore();
    }
    s.dispatch_input(TimelineInput::KeyDown { key, modifiers })
}

fn timeline_key(key: &KeyCode) -> Option<TimelineKey> {
    use TimelineKey as Key;
    Some(match key {
        KeyCode::Space => Key::Space,
        KeyCode::Escape => Key::Escape,
        KeyCode::Tab => Key::Tab,
        KeyCode::Function(2) => Key::F2,
        KeyCode::Arrow(NavDirection::Left) => Key::Left,
        KeyCode::Arrow(NavDirection::Right) => Key::Right,
        KeyCode::Arrow(NavDirection::Up) => Key::Up,
        KeyCode::Arrow(NavDirection::Down) => Key::Down,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::Delete => Key::Delete,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Character(k) => match k.as_bytes() {
            [b'a' | b'A'] => Key::KeyA,
            [b'c' | b'C'] => Key::KeyC,
            [b'd' | b'D'] => Key::KeyD,
            [b'f' | b'F'] => Key::KeyF,
            [b'i' | b'I'] => Key::KeyI,
            [b'k' | b'K'] => Key::KeyK,
            [b'l' | b'L'] => Key::KeyL,
            [b'm' | b'M'] => Key::KeyM,
            [b'o' | b'O'] => Key::KeyO,
            [b'r' | b'R'] => Key::KeyR,
            [b's' | b'S'] => Key::KeyS,
            [b'v' | b'V'] => Key::KeyV,
            [b'y' | b'Y'] => Key::KeyY,
            [b'z' | b'Z'] => Key::KeyZ,
            [b'['] => Key::BracketLeft,
            [b']'] => Key::BracketRight,
            [b','] => Key::Comma,
            [b'.'] => Key::Period,
            [b'+' | b'='] => Key::Plus,
            [b'-'] => Key::Minus,
            [b'0'] => Key::Zero,
            _ => return None,
        },
        _ => return None,
    })
}
