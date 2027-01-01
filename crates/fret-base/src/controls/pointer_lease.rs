pub(crate) use fret_core::input::{KeyPressLease, PointerLease, PointerRoute};
use fret_core::{
    UiTree,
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
                self.owner().node(),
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
