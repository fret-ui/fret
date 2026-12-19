//! Fret input translated to canvas-local engine gestures.

use crate::a11y::KeyChange;
use crate::{DopesheetError, DopesheetSession};
use dopesheet::interaction::{
    CursorHint, HitTarget, InputOutcome, Modifiers as Keys, PointerButton as Button, SelectionSet,
    TimelineInput, TimelineKey,
};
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
    /// Stable selection handles changed.
    pub selection_changed: bool,
    /// The shared playhead moved.
    pub playhead_changed: bool,
    /// The transport started or paused.
    pub playback_changed: bool,
    /// The time scale or vertical value range changed.
    pub zoom_changed: bool,
    pub(crate) key_change: Option<KeyChange>,
    /// Ordered seek or frame step to append to the current playback report.
    pub playback_interval: Option<dopesheet::eval::EvalInterval>,
    /// The canvas transform or extent changed.
    pub viewport_changed: bool,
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
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PaneLayout {
    bounds: Rect,
    transform: Option<(OccupantId, fret_render::Homography2d)>,
}

/// Reusable input router. Capture belongs to the session so reload invalidates it immediately.
#[derive(Debug, Default)]
pub struct DopesheetInput {
    previous: SelectionSet,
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
            tree.bounds(pane.node).unwrap_or_default(),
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
            return Ok(DopesheetOutcome::default());
        }
        let viewport = *session.viewport();
        let head = session.doc().history_head();
        let playhead = session.playhead();
        let playing = session.is_playing();
        // Avoid copying a large selection on every hover, wheel and live key drag sample.
        let compare_selection = session.marquee().is_some()
            || matches!(
                event,
                InputEvent::PointerDown { .. }
                    | InputEvent::PointerUp { .. }
                    | InputEvent::KeyDown { .. }
            );
        if compare_selection {
            self.previous.clone_from(session.selection());
        }
        let primary_revision = self
            .previous
            .keys
            .last()
            .filter(|_| matches!(event, InputEvent::PointerUp { .. }))
            .and_then(|&(track, _)| session.doc().track(track).map(|entry| entry.revision()));
        let routed = match access {
            Some(access) => route(session, pane, clip, tree, event, modifiers, access),
            None => blur(session),
        };
        let effect = match routed {
            Ok(effect) => effect,
            Err(error) => {
                let _ = blur(session);
                return Err(error);
            }
        };
        let document_changed = head != session.doc().history_head();
        let key_change = if document_changed && compare_selection {
            let count = self.previous.keys.len();
            self.previous.keys.last().and_then(|&primary| match event {
                InputEvent::KeyDown { stroke, .. }
                    if matches!(stroke.key, KeyCode::Delete | KeyCode::Backspace) =>
                {
                    Some(KeyChange::Deleted { primary, count })
                }
                InputEvent::PointerUp { .. }
                    if primary_revision
                        != session.doc().track(primary.0).map(|entry| entry.revision()) =>
                {
                    Some(KeyChange::Edited { primary, count })
                }
                _ => None,
            })
        } else {
            None
        };
        let view = session.viewport();
        let mut result = DopesheetOutcome {
            consumed: effect.consumed,
            needs_redraw: effect.needs_redraw,
            document_changed,
            key_change,
            playback_changed: playing != session.is_playing(),
            zoom_changed: viewport.time_spanned != view.time_spanned
                || viewport.value_min != view.value_min
                || viewport.value_max != view.value_max,
            selection_changed: compare_selection && &self.previous != session.selection(),
            playhead_changed: playhead != session.playhead(),
            playback_interval: effect.playback_interval,
            viewport_changed: viewport != *session.viewport(),
            capture_requested: capture.is_none() && session.capture.is_some(),
            capture_released: capture.is_some() && session.capture.is_none(),
            cursor: event.pointer_id().is_some().then(|| cursor(effect.cursor)),
        };
        if result.capture_released {
            result.consumed = true;
            result.cursor = Some(CursorIcon::Default);
        }
        result.needs_redraw |= result.document_changed
            || result.playback_changed
            || result.selection_changed
            || result.playhead_changed
            || result.viewport_changed
            || result.capture_released;
        Ok(result)
    }
}

pub(crate) fn blur(s: &mut DopesheetSession) -> Result<InputOutcome> {
    s.capture = None;
    s.dispatch(TimelineInput::WindowBlur)
}

fn cursor(hint: CursorHint) -> CursorIcon {
    match hint {
        CursorHint::Default => CursorIcon::Default,
        CursorHint::Grab => CursorIcon::Grab,
        CursorHint::Grabbing => CursorIcon::Grabbing,
        CursorHint::ResizeEw => CursorIcon::EwResize,
        CursorHint::ResizeNs => CursorIcon::NsResize,
        CursorHint::Crosshair => CursorIcon::Crosshair,
        CursorHint::Move => CursorIcon::Move,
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

fn local(pane: Rect, [x, y]: [f32; 2]) -> Option<(f32, f32)> {
    let point = (x - pane.x, y - pane.y);
    (pane.width.is_finite()
        && pane.height.is_finite()
        && (0.0..pane.width).contains(&point.0)
        && (0.0..pane.height).contains(&point.1))
    .then_some(point)
}

struct PaneAccess {
    seat: SeatId,
    editable: bool,
}

fn pane_access(
    s: &DopesheetSession,
    tree: Option<(&UiTree, OccupantId)>,
    seat: SeatId,
) -> Option<PaneAccess> {
    let Some((tree, id)) = tree else {
        return Some(PaneAccess {
            seat,
            editable: true,
        });
    };
    if !id.is_live_in(tree)
        || s.capture
            .and_then(|c| c.layout.transform)
            .is_some_and(|(owner, _)| owner != id)
    {
        return None;
    }
    let root = tree.interaction_root(id.node);
    if tree.can_interact_for_seat(root, seat, id.node, Interaction::Edit) {
        return Some(PaneAccess {
            seat,
            editable: true,
        });
    }
    // Curve edits hold a preview lease. Clip edits keep their draft in the view.
    (s.doc().preview().active_lease().is_none()
        && s.view().clip_feasibility().is_none()
        && tree.can_interact_for_seat(root, seat, id.node, Interaction::Activate))
    .then_some(PaneAccess {
        seat,
        editable: false,
    })
}

fn route(
    s: &mut DopesheetSession,
    pane: Rect,
    clip: Option<Rect>,
    tree: Option<(&UiTree, OccupantId)>,
    event: &InputEvent,
    m: Modifiers,
    PaneAccess { seat, editable }: PaneAccess,
) -> Result<InputOutcome> {
    // A repeated physical down means the previous up was lost. Reject this down
    // after releasing capture, so the presenter never needs two effects in one event.
    if s.capture.is_some() && matches!(event, InputEvent::PointerDown { .. }) {
        return blur(s);
    }
    let mut point = match *event {
        InputEvent::WindowFocus(false)
        | InputEvent::PointerCancel { .. }
        | InputEvent::PointerLeave { .. } => return blur(s),
        InputEvent::KeyDown { ref stroke, repeat } => {
            return keyboard(s, &stroke.key, keys(m, stroke.modifiers), repeat, editable);
        }
        InputEvent::PointerDown { point, .. }
        | InputEvent::PointerUp { point, .. }
        | InputEvent::PointerMove { point, .. }
        | InputEvent::Wheel { point, .. }
        | InputEvent::TrackpadScroll { point, .. } => point,
        _ => return Ok(InputOutcome::default()),
    };
    let mut layout = PaneLayout {
        bounds: pane,
        transform: None,
    };
    if let Some((tree, id)) = tree {
        let Some(mapped) = tree.layout_point(id.node, point) else {
            return blur(s);
        };
        point = mapped;
        if s.capture.is_some() || matches!(event, InputEvent::PointerDown { .. }) {
            let Some(transform) = tree.world_homography(id.node) else {
                return blur(s);
            };
            layout.transform = Some((id, transform));
        }
    }
    let (width, height) = s.viewport().canvas_px;
    let Some(pointer_px) = local(pane, point) else {
        return blur(s);
    };
    if pointer_px.0 >= width
        || pointer_px.1 >= height
        || clip.is_some_and(|rect| local(rect, point).is_none())
        || s.capture.is_some_and(|c| c.layout != layout)
    {
        return blur(s);
    }
    let mut modifiers = keys(m, Modifiers::default());
    match *event {
        InputEvent::PointerDown {
            id,
            button: physical,
            ..
        } if s.capture.is_none() => {
            let button = match physical {
                PointerButton::Primary if !m.alt => Button::Primary,
                PointerButton::Middle | PointerButton::Primary => Button::Middle,
                _ => return Ok(InputOutcome::default()),
            };
            if button == Button::Primary {
                let hit = s.view().hit_test_point(s.doc(), pointer_px)?;
                // Toggle existing hits. Let Shift-add start a drag of the extended selection.
                if m.shift {
                    let selected = s.selection();
                    modifiers.ctrl |= match hit {
                        HitTarget::Key { track, keys } => {
                            selected.keys.contains(&(track, keys.primary))
                        }
                        HitTarget::ClipBody { clip, .. } => selected.clips.contains(&clip),
                        HitTarget::Marker { marker, .. } => selected.markers.contains(&marker),
                        HitTarget::SummaryKey { .. } => true,
                        _ => false,
                    };
                }
                if !editable
                    && let HitTarget::TangentHandle { track, key, .. } = hit
                    && !s.selection().keys.contains(&(track, key))
                {
                    let selection = &mut s.view_mut().selection;
                    if !m.shift && !m.ctrl && !m.meta {
                        selection.clear();
                    }
                    selection.keys.push((track, key));
                }
                if !editable {
                    match hit {
                        HitTarget::Key { .. }
                        | HitTarget::SummaryKey { .. }
                        | HitTarget::ClipBody { .. }
                        | HitTarget::ClipEdge { .. } => {
                            // The engine's toggle path resolves stacked hits without starting a drag.
                            if !modifiers.shift && !modifiers.ctrl && !modifiers.command {
                                s.view_mut().selection.clear();
                            }
                            modifiers.ctrl = true;
                            let mut effect = s.dispatch(TimelineInput::PointerDown {
                                button,
                                pointer_px,
                                modifiers,
                            })?;
                            effect.cursor = CursorHint::Default;
                            return Ok(effect);
                        }
                        HitTarget::TangentHandle { .. } | HitTarget::RetimeCageHandle(_) => {
                            return Ok(InputOutcome::default());
                        }
                        HitTarget::Ruler
                        | HitTarget::Playhead
                        | HitTarget::Empty
                        | HitTarget::TrackRow { .. }
                        | HitTarget::Marker { .. } => {}
                    }
                }
            }
            let effect = s.dispatch(TimelineInput::PointerDown {
                button,
                pointer_px,
                modifiers,
            })?;
            if effect.consumed {
                s.capture = Some(Capture {
                    seat,
                    id,
                    physical,
                    routed: button,
                    layout,
                });
            }
            Ok(effect)
        }
        InputEvent::PointerMove { delta, .. } => {
            if !delta.into_iter().all(f32::is_finite) {
                return blur(s);
            }
            s.dispatch(TimelineInput::PointerMove {
                pointer_px,
                modifiers,
            })
        }
        InputEvent::PointerUp { button, .. } => {
            let Some(c) = s.capture.filter(|c| c.physical == button) else {
                return Ok(InputOutcome::default());
            };
            s.capture = None;
            s.dispatch(TimelineInput::PointerUp {
                button: c.routed,
                pointer_px,
                modifiers,
            })
        }
        InputEvent::Wheel {
            delta,
            modifiers: extra,
            ..
        }
        | InputEvent::TrackpadScroll {
            delta,
            modifiers: extra,
            ..
        } => {
            if !delta.into_iter().all(f32::is_finite) {
                return blur(s);
            }
            modifiers = keys(m, extra);
            if matches!(event, InputEvent::Wheel { .. })
                && !modifiers.shift
                && !modifiers.alt
                && delta[0] == 0.0
            {
                modifiers.ctrl = true;
            }
            s.dispatch(TimelineInput::Wheel {
                delta_x: delta[0],
                delta_y: delta[1],
                pointer_px,
                modifiers,
            })
        }
        _ => Ok(InputOutcome::default()),
    }
}

fn keyboard(
    s: &mut DopesheetSession,
    key: &KeyCode,
    modifiers: Keys,
    repeat: bool,
    editable: bool,
) -> Result<InputOutcome> {
    let handled = || {
        Ok(InputOutcome {
            consumed: true,
            needs_redraw: true,
            ..Default::default()
        })
    };
    let ignore = || Ok(InputOutcome::default());
    if *key == KeyCode::Escape {
        if s.capture.is_some() {
            return blur(s);
        }
        if repeat || s.selection_count() == 0 {
            return ignore();
        }
        s.view_mut().selection.clear();
        return handled();
    }
    if s.capture.is_some() {
        return ignore();
    }
    if !editable && (modifiers.ctrl || modifiers.command || modifiers.alt) {
        return ignore();
    }
    if modifiers.ctrl || modifiers.command {
        if let KeyCode::Character(k) = key
            && !modifiers.alt
            && !repeat
        {
            if k.eq_ignore_ascii_case("z") {
                if modifiers.shift {
                    s.redo()?;
                } else {
                    s.undo()?;
                }
                return handled();
            }
            if k.eq_ignore_ascii_case("y") && modifiers.ctrl && !modifiers.shift {
                s.redo()?;
                return handled();
            }
        }
        return ignore();
    }
    // Alt+arrows slip by a frame. Add Shift to slide the clip and adjacent cuts.
    if modifiers.alt {
        if let (KeyCode::Arrow(direction @ (NavDirection::Left | NavDirection::Right)), &[clip]) =
            (key, s.selection().clips.as_slice())
        {
            let time = s.doc().timebase();
            let frames = if *direction == NavDirection::Right {
                1
            } else {
                -1
            };
            let delta = time
                .frame_rate
                .frame_to_tick(frames, time.ticks_per_second)?
                .as_i64();
            // A display frame can quantize to zero at low tick rates.
            if delta == 0 {
                return ignore();
            }
            if modifiers.shift {
                s.slide_clip(clip, delta)?;
            } else {
                s.slip_clip(clip, delta)?;
            }
            return handled();
        }
        return ignore();
    }
    let key = match key {
        KeyCode::Space if !repeat => TimelineKey::Space,
        KeyCode::Arrow(NavDirection::Left) => TimelineKey::Left,
        KeyCode::Arrow(NavDirection::Right) => TimelineKey::Right,
        KeyCode::Home => TimelineKey::Home,
        KeyCode::End => TimelineKey::End,
        KeyCode::Delete | KeyCode::Backspace if editable => TimelineKey::Delete,
        KeyCode::Character(k) if k.eq_ignore_ascii_case("f") => {
            if modifiers.shift && s.selection_count() == 0 {
                return ignore();
            }
            TimelineKey::KeyF
        }
        KeyCode::Character(k) if editable && k.eq_ignore_ascii_case("s") && !repeat => {
            let &[clip] = s.selection().clips.as_slice() else {
                return ignore();
            };
            s.split_clip(
                clip,
                s.playhead()
                    .round_tick()
                    .ok_or(dopesheet::CoreError::ArithmeticOverflow)?,
            )?;
            return handled();
        }
        _ => return ignore(),
    };
    s.dispatch(TimelineInput::KeyDown { key, modifiers })
}
