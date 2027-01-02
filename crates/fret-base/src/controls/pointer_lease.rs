pub(crate) use fret_core::input::{KeyPressLease, PointerLease, PointerRoute};
use fret_core::{
    OccupantId, UiTree,
    input::{ArenaCandidateId, CandidateState, DragAxis, GestureSpec, arena::AxisDragOptions},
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

    /// Releases claimed pointer capture if active, otherwise cancels the pending gesture candidate.
    fn retire_candidate(self, tree: &mut UiTree, candidate: ArenaCandidateId);

    /// Returns the lease owner once capture has been claimed, or `fallback` while still pending.
    fn effective_capture_owner(self, fallback: OccupantId) -> OccupantId;

    /// Returns `true` while `candidate` is still pending or claimed in the gesture arena.
    fn has_active_candidate(self, tree: &UiTree, candidate: ArenaCandidateId) -> bool;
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

    fn retire_candidate(self, tree: &mut UiTree, candidate: ArenaCandidateId) {
        if self.capture_token().is_some() {
            self.release(tree);
        } else {
            self.cancel_candidate(tree, candidate);
        }
    }

    fn effective_capture_owner(self, fallback: OccupantId) -> OccupantId {
        if self.capture_token().is_some() {
            self.owner()
        } else {
            fallback
        }
    }

    fn has_active_candidate(self, tree: &UiTree, candidate: ArenaCandidateId) -> bool {
        matches!(
            self.candidate_state(tree, candidate),
            Some(CandidateState::Pending | CandidateState::Claimed)
        )
    }
}
