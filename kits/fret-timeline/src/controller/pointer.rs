use fret_core::{
    InputEvent, Modifiers, NodeId, PointerButton, ScrollPhase, SeatId, TransactionId, UiTree,
    behaviors::SelectionOp,
    input::{
        PINCH_WHEEL_RATIO, PointerCapture, PointerLease, PointerRoute, pinch_magnification_factor,
        wheel_pinch_magnification_factor,
    },
};
use fret_render::Rect;

use crate::{TimelineCancel, TimelineError, TimelinePane, TimelineSelectId};

use super::{Gesture, TimelineController, transport::TransportDrag};

/// An event accepted by the active timeline gesture's Core pointer lease.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimelinePointerOutcome {
    /// The event did not match an active pointer gesture.
    Ignored,
    /// The captured pointer moved during an edit.
    Move {
        /// Transaction holding the pointer lease.
        id: TransactionId,
        /// Current pointer position in surface pixels.
        point: [f32; 2],
    },
    /// The captured pointer was released at the final position.
    Release {
        /// Transaction whose pointer was released.
        id: TransactionId,
        /// Release position in surface pixels.
        point: [f32; 2],
    },
    /// The pointer gesture ended without a commit.
    Cancelled(TimelineCancel),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PointerGesture {
    id: TransactionId,
    lease: PointerLease,
    edit: bool,
}

#[derive(Debug, Default)]
pub(super) struct PointerGestureBegin {
    pub(super) select: Option<(TransactionId, TimelineSelectId)>,
}

impl TimelineController {
    /// Begins a timeline gesture on a routed primary press. Use `begin` to pick the domain
    /// operation, such as [`Self::begin_scrub_for_seat`] or [`Self::begin_key_drag_for_seat`],
    /// using the supplied seat. A key drag selects its anchor only after capture is acquired.
    pub fn begin_pointer_gesture<T>(
        &mut self,
        tree: &mut UiTree,
        pane: NodeId,
        press: PointerRoute<'_>,
        begin: impl FnOnce(&mut Self, SeatId) -> Result<T, TimelineError>,
    ) -> Result<T, TimelineError> {
        self.ensure_idle()?;
        if self.pointer_begin.is_some() {
            return Err(TimelineError::Busy);
        }
        self.cancel_pointer_gesture(tree);
        if press.is_cleanup_only()
            || !matches!(
                press.event(),
                InputEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                }
            )
            || !press.target().is_some_and(|target| {
                std::iter::successors(Some(target), |&node| tree.parent(node))
                    .any(|node| node == pane)
            })
        {
            return Err(TimelineError::Uneditable);
        }
        let mut lease =
            PointerLease::new_pointer_with_button(tree, press, pane, PointerButton::Primary)
                .ok_or(TimelineError::Uneditable)?;
        if tree
            .pointer_capture_for_device(lease.device(), lease.pointer())
            .is_some()
            && !press
                .target()
                .and_then(|target| lease.for_owner(tree, target))
                .is_some_and(|press| press.has_capture(tree))
        {
            return Err(TimelineError::Uneditable);
        }

        self.pointer_begin = Some(PointerGestureBegin::default());
        let result = begin(self, lease.seat());
        let select = self.pointer_begin.take().and_then(|begin| begin.select);
        let Some(id) = self.active_transaction() else {
            return result.and(Err(TimelineError::Uneditable));
        };
        let Some((seat, gesture)) = self.session.baseline() else {
            unreachable!("active gesture")
        };
        let edit = !matches!(
            gesture,
            Gesture::Scrub { .. } | Gesture::Transport(TransportDrag::RangeBar { .. })
        );
        let claimed = result.is_ok()
            && *seat == lease.seat()
            && if edit {
                lease.claim(tree, None)
            } else {
                lease.claim_pointer(tree, true)
            };
        if claimed {
            self.pointer = Some(PointerGesture { id, lease, edit });
            if let Some((transaction, key)) = select
                && transaction == id
            {
                self.select_live(lease.seat(), key, SelectionOp::Replace);
            }
            result
        } else {
            self.cancel(id);
            result.and(Err(TimelineError::Uneditable))
        }
    }

    /// Routes input after Core dispatch. Use [`PointerRoute::from_response`] and
    /// [`fret_core::InputResponse::released_pointer_capture`] to validate a release. Apply
    /// accepted motion and release to the operation started by [`Self::begin_pointer_gesture`].
    /// Cancellation rolls the timeline back immediately.
    pub fn handle_pointer_route(
        &mut self,
        tree: &mut UiTree,
        route: PointerRoute<'_>,
        capture_before: Option<PointerCapture>,
    ) -> TimelinePointerOutcome {
        let Some(PointerGesture { id, lease, edit }) = self.pointer else {
            return TimelinePointerOutcome::Ignored;
        };
        let live = if edit {
            lease.is_live(tree)
        } else {
            lease.is_pointer_live(tree)
        };
        if self.active_transaction() == Some(id) && live && lease.is_stale_termination(tree, route)
        {
            return TimelinePointerOutcome::Ignored;
        }
        if self.active_transaction() != Some(id) || !live || lease.matches_cancel(route) {
            return self.cancel_pointer_gesture(tree).map_or(
                TimelinePointerOutcome::Ignored,
                TimelinePointerOutcome::Cancelled,
            );
        }
        let matches = lease.matches_input(route);
        if matches
            && let InputEvent::PointerUp { button, point, .. } = *route.event()
            && button == lease.button()
        {
            if lease.accepts_release(route, capture_before, lease.owner().node) {
                self.pointer = None;
                lease.release(tree);
                return TimelinePointerOutcome::Release { id, point };
            }
            return self.cancel_pointer_gesture(tree).map_or(
                TimelinePointerOutcome::Ignored,
                TimelinePointerOutcome::Cancelled,
            );
        }
        if !lease.has_capture(tree) {
            return self.cancel_pointer_gesture(tree).map_or(
                TimelinePointerOutcome::Ignored,
                TimelinePointerOutcome::Cancelled,
            );
        }
        if matches
            && !route.is_cleanup_only()
            && let InputEvent::PointerMove { point, .. } = *route.event()
        {
            return TimelinePointerOutcome::Move { id, point };
        }
        TimelinePointerOutcome::Ignored
    }

    /// Rolls back the routed gesture and releases its capture during pane retirement.
    pub fn cancel_pointer_gesture(&mut self, tree: &mut UiTree) -> Option<TimelineCancel> {
        let PointerGesture { id, lease, .. } = self.pointer.take()?;
        lease.release(tree);
        self.cancel(id)
    }

    /// Routes viewport-level pinch, trackpad scroll, and `Ctrl+Wheel` synthetic pinch gestures
    /// to the active timeline pane. Returns `true` when the viewport transform changed.
    pub fn handle_viewport_gesture(
        &mut self,
        pane: TimelinePane,
        bounds: Rect,
        event: &InputEvent,
    ) -> bool {
        self.handle_viewport_gesture_with_modifiers(pane, bounds, event, Modifiers::default())
    }

    /// Routes viewport-level pinch, trackpad scroll, and `Ctrl+Wheel` synthetic pinch gestures
    /// using additional host modifier state (for example Shift/Alt vertical zoom on `CurveEditor`).
    pub fn handle_viewport_gesture_with_modifiers(
        &mut self,
        pane: TimelinePane,
        bounds: Rect,
        event: &InputEvent,
        host_modifiers: Modifiers,
    ) -> bool {
        let in_bounds = |p: [f32; 2]| {
            p[0].is_finite()
                && p[1].is_finite()
                && p[0] >= bounds.x
                && p[0] <= bounds.x + bounds.width
                && p[1] >= bounds.y
                && p[1] <= bounds.y + bounds.height
        };
        let before_time = self.time_axis;
        let before_value = self.value_axis;
        let before_scroll = self.scroll;
        let changed = |this: &Self| {
            this.time_axis != before_time
                || this.value_axis != before_value
                || this.scroll != before_scroll
        };
        match *event {
            InputEvent::Pinch {
                position,
                delta,
                phase,
                ..
            } => {
                if phase == ScrollPhase::Cancelled
                    || !delta.is_finite()
                    || delta == 0.0
                    || !in_bounds(position)
                {
                    return false;
                }
                let factor = pinch_magnification_factor(delta);
                if pane == TimelinePane::CurveEditor && (host_modifiers.shift || host_modifiers.alt)
                {
                    let _ = self
                        .value_axis
                        .zoom_at(bounds, f64::from(position[1]), factor);
                } else {
                    let _ = self.time_axis.zoom_at(f64::from(position[0]), factor);
                }
                changed(self)
            }
            InputEvent::TrackpadScroll {
                point,
                delta,
                modifiers,
                phase,
                ..
            } => {
                if phase == ScrollPhase::Cancelled
                    || !delta.into_iter().all(f32::is_finite)
                    || !in_bounds(point)
                {
                    return false;
                }
                let ctrl = modifiers.ctrl || host_modifiers.ctrl;
                let shift_or_alt =
                    modifiers.shift || modifiers.alt || host_modifiers.shift || host_modifiers.alt;
                self.apply_scroll_viewport_gesture(
                    pane,
                    bounds,
                    point,
                    delta,
                    ctrl,
                    shift_or_alt,
                    false,
                );
                changed(self)
            }
            InputEvent::Wheel {
                point,
                delta,
                modifiers,
                ..
            } => {
                if !delta.into_iter().all(f32::is_finite) || !in_bounds(point) {
                    return false;
                }
                let ctrl = modifiers.ctrl || host_modifiers.ctrl;
                let shift = modifiers.shift || host_modifiers.shift;
                let alt = modifiers.alt || host_modifiers.alt;
                self.apply_scroll_viewport_gesture(
                    pane,
                    bounds,
                    point,
                    delta,
                    ctrl,
                    shift || alt,
                    shift,
                );
                changed(self)
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_scroll_viewport_gesture(
        &mut self,
        pane: TimelinePane,
        bounds: Rect,
        point: [f32; 2],
        delta: [f32; 2],
        ctrl: bool,
        shift_or_alt: bool,
        shift_horizontal_pan: bool,
    ) {
        if ctrl {
            if delta[1] == 0.0 {
                return;
            }
            let factor = wheel_pinch_magnification_factor(f64::from(delta[1]), PINCH_WHEEL_RATIO);
            if pane == TimelinePane::CurveEditor && shift_or_alt {
                let _ = self.value_axis.zoom_at(bounds, f64::from(point[1]), factor);
            } else {
                let _ = self.time_axis.zoom_at(f64::from(point[0]), factor);
            }
        } else if shift_horizontal_pan && delta[0] == 0.0 && delta[1] != 0.0 {
            let _ = self.time_axis.pan_by(-f64::from(delta[1]));
        } else {
            if delta[0] != 0.0 {
                let _ = self.time_axis.pan_by(-f64::from(delta[0]));
            }
            if delta[1] != 0.0 {
                match pane {
                    TimelinePane::CurveEditor => {
                        let _ = self.value_axis.pan_by(-f64::from(delta[1]));
                    }
                    TimelinePane::DopeSheet => {
                        let _ = self.set_scroll_offset(self.scroll + f64::from(delta[1]));
                    }
                }
            }
        }
    }
}
