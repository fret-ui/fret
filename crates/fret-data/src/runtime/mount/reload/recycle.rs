//! Shared eligibility checks for preserving a physical row across occupants.

use super::super::{Instance, Retained, UiTree, dirty::Features};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum RecycleMode {
    VirtualRebind,
    VirtualPark,
    KeyedSwap,
}

impl RecycleMode {
    pub(super) fn accepts_frame(self, frame: &Instance) -> bool {
        // A direct rebind keeps value steps linked and dirties their inputs.
        // Only parked frames lose their input samples and skip value updates.
        frame.channels.is_empty()
            && (self == Self::VirtualRebind || frame.live_bindings.is_empty())
            && (self != Self::VirtualPark
                || (frame.actuals.is_empty()
                    && frame.values.is_empty()
                    && frame.contexts.is_empty()))
    }

    pub(super) fn accepts_node(self, tree: &UiTree, node: &Retained) -> bool {
        let id = node.node;
        if tree.kind(id).is_none()
            || node.secret
            || node.exiting
            || node.structural_branch
            || node
                .features
                .has(Features::MOTION | Features::COMMAND_CONTEXT)
            || node.motion.is_some()
            || node.portal_host
            || tree.is_exiting_snapshot(id)
            || tree.can_retain_exit(id)
            || tree.layers().is_layer_root(id)
            || tree.layers_released_on_retire(id).next().is_some()
            || tree.drag_source_active(id)
        {
            return false;
        }
        // Only a direct virtual rebind has edit pins and stages authoritative text.
        if self != Self::VirtualRebind
            && (tree.focused_seats().any(|(_, focus)| focus == id)
                || tree
                    .active_ime_editors_by_seat()
                    .any(|(_, editor)| editor == id))
        {
            return false;
        }
        if self == Self::VirtualPark
            && node
                .features
                .has(Features::PORTAL | Features::FOCUS_REQUEST)
        {
            return false;
        }
        tree.text_edit(id).is_none()
            || (self != Self::KeyedSwap
                && matches!(tree.kind(id), Some(fret_core::NodeKind::Text(_))))
    }
}
