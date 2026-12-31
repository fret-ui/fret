//! Shared eligibility checks for preserving a physical row across occupants.

use super::super::{Instance, LiveBinding, Retained, UiTree, dirty::Features};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum RecycleMode {
    VirtualRebind,
    VirtualPark,
    KeyedSwap,
}

impl RecycleMode {
    pub(super) fn accepts_frame(self, frame: &Instance) -> bool {
        frame.channels.is_empty() && (self != Self::KeyedSwap || frame.live_bindings.is_empty())
    }

    pub(super) fn accepts_frame_in_row(
        self,
        frame: &Instance,
        frames: &std::ops::Range<usize>,
    ) -> bool {
        // Local state has a sample but no live producer. Never transfer it to
        // the next occupant, even when there is no write channel on the frame.
        if !self.accepts_frame(frame)
            || frame.values.len()
                != frame
                    .live_bindings
                    .iter()
                    .filter(|live| {
                        matches!(live, LiveBinding::Value { .. }) && live.target().is_some()
                    })
                    .count()
            || frame
                .actuals
                .iter()
                .any(|actual| !frames.contains(&actual.source))
        {
            return false;
        }
        if self == Self::VirtualRebind {
            return true;
        }
        // Activation replays ordinary values. Keyed steps are also queued for
        // capture by prepare_row_recycle before projection.
        frame.contexts.is_empty()
            && frame
                .live_bindings
                .iter()
                .all(|live| matches!(live, LiveBinding::Value { .. }))
    }

    pub(super) fn accepts_node(self, tree: &UiTree, node: &Retained) -> bool {
        let id = node.node;
        if tree.kind(id).is_none()
            || node.secret
            || node.exiting
            // A branch enclosing @virtual does not vary between occupants. The
            // window planner checks row-dependent structure at frame granularity.
            || (self == Self::KeyedSwap && node.structural_branch)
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
