pub(crate) use fret_core::input::{KeyPressLease, PointerLease, PointerRoute};
use fret_core::{
    NodeId, UiTree,
    input::{ArenaCandidateId, DragAxis, GestureSpec, arena::AxisDragOptions},
};

use crate::{BaseRuntime, ControlId};

pub(crate) trait PointerLeaseExt {
    fn register_axis_drag(
        self,
        runtime: &BaseRuntime,
        tree: &mut UiTree,
        control: ControlId,
        axis: DragAxis,
        options: AxisDragOptions,
    ) -> Option<ArenaCandidateId>;
}

impl PointerLeaseExt for PointerLease {
    fn register_axis_drag(
        self,
        runtime: &BaseRuntime,
        tree: &mut UiTree,
        control: ControlId,
        axis: DragAxis,
        options: AxisDragOptions,
    ) -> Option<ArenaCandidateId> {
        let gesture = self.gesture()?;
        let candidate = runtime
            .register_control_gesture(
                tree,
                gesture,
                control,
                self.owner().node,
                GestureSpec::AxisDrag {
                    axis,
                    slop: tree.gesture_slop(self.pointer()),
                },
                false,
            )
            .ok()?;
        if tree.configure_axis_drag(gesture, candidate, options) {
            Some(candidate)
        } else {
            tree.cancel_gesture_candidate(gesture, candidate);
            None
        }
    }
}

pub(crate) trait MenuPressLeaseExt {
    fn claim_popup_press(&mut self, tree: &mut UiTree) -> bool;
    fn transfer_popup_press(
        &mut self,
        tree: &mut UiTree,
        target: NodeId,
        capture_was_held: bool,
    ) -> bool;
}

impl MenuPressLeaseExt for PointerLease {
    fn claim_popup_press(&mut self, tree: &mut UiTree) -> bool {
        self.claim_pointer(tree, true)
    }

    fn transfer_popup_press(
        &mut self,
        tree: &mut UiTree,
        target: NodeId,
        capture_was_held: bool,
    ) -> bool {
        if self.has_capture(tree) {
            return self.transfer_capture(tree, target);
        }
        // Opening or closing a menu can retire the previous capture synchronously.
        if !capture_was_held
            || tree
                .pointer_capture_for_device(self.device(), self.pointer())
                .is_some()
        {
            return false;
        }
        let Some(mut next) = self.for_owner(tree, target) else {
            return false;
        };
        if !next.claim_popup_press(tree) {
            return false;
        }
        *self = next;
        true
    }
}
