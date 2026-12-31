//! Shared eligibility checks for preserving a physical row across occupants.

use super::super::{Instance, LiveBinding, MountedBundle, Retained, UiTree, dirty::Features};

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
        mount: &MountedBundle,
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
        // Activation can replay ordinary value bindings in frame order. Context
        // providers and keyed value watches need their original linker instead.
        let replayable = |dag| {
            !mount
                .bundle
                .rom
                .reads_keyed_table(&mount.bundle.program, dag)
        };
        frame.contexts.is_empty()
            && frame.actuals.iter().all(|actual| replayable(actual.binding.dag))
            && frame.live_bindings.iter().all(|live| {
                matches!(live, LiveBinding::Value { binding, .. } if replayable(binding.dag))
            })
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
