//! Fret input translated to canvas-local engine gestures.

use crate::{DopesheetError, DopesheetSession};
use dopesheet::{
    interaction::{
        CursorHint, HitTarget, InputOutcome, Modifiers as Keys, PointerButton as Button,
        SelectionSet, TimelineInput, TimelineKey,
    },
    view::Viewport2D,
};
use fret_core::{
    CursorIcon, InputEvent, KeyCode, Modifiers, NavDirection, PointerButton, PointerId,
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
    id: PointerId,
    physical: PointerButton,
    routed: Button,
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

    /// Route one event. The pane is the canvas rectangle in surface logical pixels.
    /// Wheel zooms at the pointer, trackpad scrolls, Shift pans and Ctrl/Command zooms.
    /// Pointer modifiers supplement event-local keyboard and scroll modifiers.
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
        let capture = session.capture;
        if let (Some(c), Some(id)) = (capture, event.pointer_id())
            && c.id != id
        {
            return Ok(DopesheetOutcome::default());
        }
        let viewport = *session.viewport();
        let head = session.doc().history_head();
        let playhead = session.playhead();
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
        let effect = match route(session, pane, event, modifiers) {
            Ok(effect) => effect,
            Err(error) => {
                let _ = blur(session);
                return Err(error);
            }
        };
        let mut result = DopesheetOutcome {
            consumed: effect.consumed,
            needs_redraw: effect.needs_redraw,
            document_changed: head != session.doc().history_head(),
            selection_changed: compare_selection && &self.previous != session.selection(),
            playhead_changed: playhead != session.playhead(),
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
            || result.selection_changed
            || result.playhead_changed
            || result.viewport_changed
            || result.capture_released;
        Ok(result)
    }
}

fn blur(s: &mut DopesheetSession) -> Result<InputOutcome> {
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

fn route(
    s: &mut DopesheetSession,
    pane: Rect,
    event: &InputEvent,
    m: Modifiers,
) -> Result<InputOutcome> {
    let point = match *event {
        InputEvent::WindowFocus(false)
        | InputEvent::PointerCancel { .. }
        | InputEvent::PointerLeave { .. } => return blur(s),
        InputEvent::KeyDown { ref stroke, repeat } => {
            return keyboard(s, &stroke.key, keys(m, stroke.modifiers), repeat);
        }
        InputEvent::PointerDown { point, .. }
        | InputEvent::PointerUp { point, .. }
        | InputEvent::PointerMove { point, .. }
        | InputEvent::Wheel { point, .. }
        | InputEvent::TrackpadScroll { point, .. } => point,
        _ => return Ok(InputOutcome::default()),
    };
    let Some(pointer_px) = local(pane, point) else {
        return blur(s);
    };
    let canvas_px = (pane.width, pane.height);
    if s.viewport().canvas_px != canvas_px {
        if s.capture.is_some() {
            return blur(s);
        }
        s.set_viewport(Viewport2D {
            canvas_px,
            ..*s.viewport()
        })?;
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
                if let HitTarget::TangentHandle { track, key, .. } = hit
                    && !s.selection().keys.contains(&(track, key))
                {
                    let selection = &mut s.view_mut().selection;
                    if !m.shift {
                        selection.clear();
                    }
                    selection.keys.push((track, key));
                }
            }
            let effect = s.dispatch(TimelineInput::PointerDown {
                button,
                pointer_px,
                modifiers,
            })?;
            if effect.consumed {
                s.capture = Some(Capture {
                    id,
                    physical,
                    routed: button,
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
        KeyCode::Delete | KeyCode::Backspace => TimelineKey::Delete,
        KeyCode::Character(k) if k.eq_ignore_ascii_case("f") => TimelineKey::KeyF,
        KeyCode::Character(k) if k.eq_ignore_ascii_case("s") && !repeat => {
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
