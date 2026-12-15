use fret_core::{
    InputEvent, NodeId, PointerButton, TransactionSink, UiTree,
    input::{PointerCapture, PointerLease, PointerRoute},
};

use crate::{EdgeEnd, EdgeId, GraphSnapshot, GraphTransaction, GraphValidator};

use super::{GraphController, GraphInput, GraphPointer, KeyboardOwner, SelectionTool};

/// Host tool state and capture evidence for one routed graph pointer event.
#[derive(Debug, Default, Clone, Copy)]
#[non_exhaustive]
pub struct GraphPointerOptions {
    /// Whether a primary press should pan the graph.
    pub space_held: bool,
    /// Tool used to begin a selection on the canvas.
    pub selection_tool: SelectionTool,
    /// Edge endpoint picked by the host before a primary press, if reconnecting.
    pub reconnect: Option<(EdgeId, EdgeEnd)>,
    /// Capture sampled before Core dispatch, used to authenticate a release.
    pub capture_before: Option<PointerCapture>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RoutedCapture {
    lease: PointerLease,
    pan: bool,
    pub(super) retired: bool,
}

impl RoutedCapture {
    fn owner(self) -> GraphPointer {
        GraphPointer {
            device: self.lease.device(),
            pointer: self.lease.pointer(),
            seat: self.lease.seat(),
        }
    }

    pub(super) fn owns_gesture(self, graph: &GraphController) -> bool {
        let owner = self.owner();
        !self.retired
            && if self.pan {
                graph.view.captured_pointer() == Some(owner.pointer) && graph.owns_pan(owner)
            } else {
                graph.drag.as_ref().is_some_and(|drag| drag.owner == owner)
            }
    }

    fn is_live(self, tree: &UiTree) -> bool {
        if self.pan {
            self.lease.is_pointer_live(tree)
        } else {
            self.lease.is_live(tree)
        }
    }
}

impl GraphController {
    /// Replaces the authoritative snapshot and retires any routed capture before publishing it.
    pub fn replace_snapshot_with_tree<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        tree: &mut UiTree,
        snapshot: GraphSnapshot,
        sink: &mut S,
    ) -> Result<(), S::Rejection> {
        self.retire_routed_capture(tree);
        self.replace_snapshot(snapshot, sink)
    }

    /// Routes graph pointer input after Core dispatch. Supply the canvas node and forward
    /// cancellation events as well as pointer events. For release, use
    /// [`PointerRoute::from_response`] and [`fret_core::InputResponse::released_pointer_capture`]
    /// to carry Core's capture credentials. The press uses Core's slop for the initiating pointer.
    pub fn handle_pointer_route<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        tree: &mut UiTree,
        canvas: NodeId,
        route: PointerRoute<'_>,
        options: GraphPointerOptions,
        validator: &dyn GraphValidator,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        let GraphPointerOptions {
            space_held,
            selection_tool,
            reconnect,
            capture_before,
        } = options;
        if self
            .routed_capture
            .is_some_and(|capture| !capture.owns_gesture(self))
        {
            self.retire_routed_capture(tree);
        }
        if let Some(capture) = self.routed_capture {
            let lease = capture.lease;
            let owned = lease.matches_input(route);
            if lease.is_stale_termination(tree, route) {
                return Ok(false);
            }
            if !capture.is_live(tree) || lease.matches_cancel(route) {
                return self.cancel_routed_gesture(tree, sink);
            }
            let owner = capture.owner();
            if owned
                && let InputEvent::PointerUp { button, point, .. } = *route.event()
                && button == lease.button()
            {
                if lease.accepts_release(route, capture_before, lease.owner().node) {
                    self.retire_routed_capture(tree);
                    return self.release(owner, button, point, validator, sink);
                }
                return self.cancel_routed_gesture(tree, sink);
            }
            if !lease.has_capture(tree) {
                return self.cancel_routed_gesture(tree, sink);
            }
            if owned
                && !route.is_cleanup_only()
                && let InputEvent::PointerMove { point, .. } = *route.event()
            {
                let result = self.move_pointer(owner, point, validator, sink);
                if result.is_err() {
                    self.retire_routed_capture(tree);
                }
                return result;
            }
            return Ok(false);
        }

        if self.is_busy()
            || route.is_cleanup_only()
            || !route.target().is_some_and(|target| {
                std::iter::successors(Some(target), |&node| tree.parent(node))
                    .any(|node| node == canvas)
            })
        {
            return Ok(false);
        }
        let InputEvent::PointerDown { id, button, point } = *route.event() else {
            return if let InputEvent::PointerMove { id, point, .. } = *route.event() {
                self.move_pointer(
                    GraphPointer {
                        device: route.device(),
                        pointer: id,
                        seat: route.seat(),
                    },
                    point,
                    validator,
                    sink,
                )
            } else {
                Ok(false)
            };
        };
        let pan = button == PointerButton::Middle || button == PointerButton::Primary && space_held;
        if !self.pane_geometry().contains(point) || !pan && button != PointerButton::Primary {
            return Ok(false);
        }
        let lease = if pan {
            PointerLease::new_pointer_with_button(tree, route, canvas, button)
        } else {
            PointerLease::new(tree, route, canvas)
        };
        let Some(mut lease) = lease else {
            return Ok(false);
        };
        if tree
            .pointer_capture_for_device(lease.device(), lease.pointer())
            .is_some()
            && !route
                .target()
                .and_then(|target| lease.for_owner(tree, target))
                .is_some_and(|press| press.has_capture(tree))
        {
            return Ok(false);
        }
        let modifiers = tree
            .pointer_press_modifiers_for_device(route.device(), id)
            .unwrap_or_else(|| tree.input_modifiers_for_seat(route.surface(), route.seat()));
        let claimed = if pan {
            lease.claim_pointer(tree, true)
        } else {
            lease.claim(tree, None)
        };
        if !claimed {
            return Ok(false);
        }
        let input = match reconnect {
            Some((edge, end)) if !pan => GraphInput::Reconnect {
                pointer: id,
                position: point,
                edge,
                end,
            },
            _ => GraphInput::Press {
                pointer: id,
                button,
                position: point,
                modifiers,
                space_held,
                selection_tool,
            },
        };
        let result = self.handle_input_with_slop(
            KeyboardOwner {
                device: lease.device(),
                seat: lease.seat(),
            },
            input,
            tree.gesture_slop(lease.pointer()),
            validator,
            sink,
        );
        if matches!(result, Ok(true)) {
            self.routed_capture = Some(RoutedCapture {
                lease,
                pan,
                retired: false,
            });
        } else {
            lease.release(tree);
        }
        result
    }

    /// Advances auto-pan while the Core capture and its presenting canvas are still live.
    pub fn advance_routed_auto_pan<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        tree: &mut UiTree,
        dt_secs: f64,
        validator: &dyn GraphValidator,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        let Some(capture) = self.routed_capture else {
            return Ok(false);
        };
        if !capture.owns_gesture(self) || !capture.is_live(tree) || !capture.lease.has_capture(tree)
        {
            return self.cancel_routed_gesture(tree, sink);
        }
        let result = self.advance_auto_pan(dt_secs, validator, sink);
        if result.is_err() {
            self.retire_routed_capture(tree);
        }
        result
    }

    /// Releases routed capture and cancels its gesture. A pane without a routed capture
    /// cancels its current domain gesture.
    pub fn cancel_routed_gesture<S: TransactionSink<GraphTransaction> + ?Sized>(
        &mut self,
        tree: &mut UiTree,
        sink: &mut S,
    ) -> Result<bool, S::Rejection> {
        let capture = self.routed_capture;
        self.retire_routed_capture(tree);
        match capture {
            Some(capture) if capture.owns_gesture(self) => self.cancel(Some(capture.owner()), sink),
            Some(_) => Ok(false),
            None => self.cancel_gesture(sink),
        }
    }

    pub(crate) fn retire_routed_capture(&mut self, tree: &mut UiTree) {
        if let Some(capture) = self.routed_capture.take() {
            capture.lease.release(tree);
        }
    }
}
