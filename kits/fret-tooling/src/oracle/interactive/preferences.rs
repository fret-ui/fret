use fret_core::{NodeId, SeatId, UiTree, behaviors::LayerKind, semantics::SemanticsRole};

use crate::oracle::{
    Measurements, OracleFinding, OracleStatus, OracleVerdict, wake::WakeObservation,
};

use super::{
    geometry::within_node,
    modals::{modal_exit_residue, stale_modal_failure},
};

/// Check the focus destination immediately after each selection or dismissal.
/// A non-focusable inline toggle delegates keyboard ownership to the input.
pub fn overlay_focus_restored(
    tree: &UiTree,
    seat: SeatId,
    trigger: NodeId,
    input: Option<NodeId>,
    content: NodeId,
) -> bool {
    let owner = if tree.focus_mode(trigger) == fret_core::FocusMode::None
        && let Some(editor) = input.filter(|&node| !within_node(tree, node, content))
    {
        editor
    } else {
        trigger
    };
    tree.focused_for_seat(seat)
        .is_some_and(|focused| within_node(tree, focused, owner))
}

/// Live accessibility/appearance preference toggled while an overlay remains open (`FRT-RT-012`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferenceKind {
    /// Change the contrast preference while the overlay is open.
    HighContrast,
    /// Change the request to limit animation.
    ReducedMotion,
    /// Switch the interface writing direction.
    Rtl,
}

impl PreferenceKind {
    fn tag(self) -> &'static str {
        match self {
            Self::HighContrast => "high_contrast",
            Self::ReducedMotion => "reduced_motion",
            Self::Rtl => "rtl",
        }
    }
}

/// Captured state immediately after toggling a live preference while an overlay is open.
#[derive(Debug, Clone, PartialEq)]
pub struct PreferenceSnapshot {
    pub(super) preference: PreferenceKind,
    pub(super) overlay_still_open: bool,
    pub(super) focus_inside_overlay: bool,
    pub(super) visible_in_viewport: bool,
    pub(super) wake: WakeObservation,
}

impl PreferenceSnapshot {
    /// Records continuity and scheduling evidence after a preference change.
    pub fn new(
        preference: PreferenceKind,
        overlay_still_open: bool,
        focus_inside_overlay: bool,
        visible_in_viewport: bool,
        wake: WakeObservation,
    ) -> Self {
        Self {
            preference,
            overlay_still_open,
            focus_inside_overlay,
            visible_in_viewport,
            wake,
        }
    }

    /// Setting changed immediately before sampling.
    pub fn preference(&self) -> PreferenceKind {
        self.preference
    }

    /// Whether the original overlay survived the change.
    pub fn overlay_still_open(&self) -> bool {
        self.overlay_still_open
    }

    /// Whether focus remained within the presented overlay.
    pub fn focus_inside_overlay(&self) -> bool {
        self.focus_inside_overlay
    }

    /// Whether the panel remained visible on the surface.
    pub fn visible_in_viewport(&self) -> bool {
        self.visible_in_viewport
    }

    /// Scheduling activity after the preference change.
    pub fn wake(&self) -> &WakeObservation {
        &self.wake
    }
}

/// Multi-step open → navigate → live preference flips → select/dismiss → restore evidence (`FRT-RT-012`).
#[derive(Debug, Clone, PartialEq)]
pub struct InteractiveOverlayReplay {
    pub(super) opened: bool,
    pub(super) navigated: bool,
    pub(super) preference_checks: Vec<PreferenceSnapshot>,
    pub(super) select_exit_closed: bool,
    pub(super) select_receipt_settled: bool,
    pub(super) select_focus_restored: bool,
    pub(super) dismiss_exit_closed: bool,
    pub(super) dismiss_focus_restored: bool,
    pub(super) final_idle: WakeObservation,
}

impl InteractiveOverlayReplay {
    /// Records the opening, navigation and preference checks together with the final wake state.
    pub fn new(
        opened: bool,
        navigated: bool,
        preference_checks: Vec<PreferenceSnapshot>,
        final_idle: WakeObservation,
    ) -> Self {
        Self {
            opened,
            navigated,
            preference_checks,
            select_exit_closed: false,
            select_receipt_settled: false,
            select_focus_restored: false,
            dismiss_exit_closed: false,
            dismiss_focus_restored: false,
            final_idle,
        }
    }

    /// Records the close, receipt and focus outcomes after selection.
    pub fn with_selection(mut self, closed: bool, settled: bool, focus_restored: bool) -> Self {
        self.select_exit_closed = closed;
        self.select_receipt_settled = settled;
        self.select_focus_restored = focus_restored;
        self
    }

    /// Records the close and focus outcomes after dismissal.
    pub fn with_dismissal(mut self, closed: bool, focus_restored: bool) -> Self {
        self.dismiss_exit_closed = closed;
        self.dismiss_focus_restored = focus_restored;
        self
    }

    /// Whether the initial open action presented the overlay.
    pub fn opened(&self) -> bool {
        self.opened
    }

    /// Whether navigation succeeded inside the overlay.
    pub fn navigated(&self) -> bool {
        self.navigated
    }

    /// Observations taken after each live preference change.
    pub fn preference_checks(&self) -> &[PreferenceSnapshot] {
        &self.preference_checks
    }

    /// Whether selection completed the close transition.
    pub fn select_exit_closed(&self) -> bool {
        self.select_exit_closed
    }

    /// Whether the selection’s pending transaction settled.
    pub fn select_receipt_settled(&self) -> bool {
        self.select_receipt_settled
    }

    /// Whether selection returned focus to the expected owner.
    pub fn select_focus_restored(&self) -> bool {
        self.select_focus_restored
    }

    /// Whether dismissal completed the close transition.
    pub fn dismiss_exit_closed(&self) -> bool {
        self.dismiss_exit_closed
    }

    /// Whether dismissal restored focus to the expected owner.
    pub fn dismiss_focus_restored(&self) -> bool {
        self.dismiss_focus_restored
    }

    /// Wake state after the last interaction settled.
    pub fn final_idle(&self) -> &WakeObservation {
        &self.final_idle
    }
}

/// `FRT-RT-012` (`interactive-preference-replay`): enforces multi-step interactive overlay
/// continuity across select/dismiss exit paths and live high-contrast, reduced-motion, and RTL flips.
pub fn inspect_interactive_preference_replay(
    replay: &InteractiveOverlayReplay,
    tree: Option<&UiTree>,
    node: Option<NodeId>,
) -> OracleFinding {
    if replay.dismiss_exit_closed
        && let (Some(tree), Some(control)) = (tree, node)
    {
        let surface = tree.interaction_root(control);
        for candidate in tree.node_ids().filter(|&candidate| {
            tree.scope_tree().presentation_scope(candidate).is_some()
                && within_node(tree, candidate, control)
                && (tree.state_attr(candidate, "data-state") == Some("closed")
                    || !tree.is_painted(candidate))
        }) {
            let modal = tree
                .layers()
                .paint_order_in(surface)
                .any(|layer| layer.root == candidate && layer.kind == LayerKind::Modal)
                || tree.semantic_node(candidate).is_some_and(|node| {
                    matches!(
                        node.role,
                        SemanticsRole::Dialog | SemanticsRole::AlertDialog
                    )
                });
            if modal {
                let residue = modal_exit_residue(tree, surface, candidate);
                if !residue.is_empty() {
                    return stale_modal_failure(tree, candidate, residue);
                }
            }
        }
    }
    let mut guards = Vec::new();
    if !replay.opened {
        guards.push("overlay_failed_to_open".into());
    }
    if !replay.navigated {
        guards.push("overlay_navigation_failed".into());
    }
    if replay.preference_checks.is_empty() {
        guards.push("missing_live_preference_checks".into());
    } else {
        for required in [
            PreferenceKind::HighContrast,
            PreferenceKind::ReducedMotion,
            PreferenceKind::Rtl,
        ] {
            if !replay
                .preference_checks
                .iter()
                .any(|check| check.preference == required)
            {
                guards.push(format!("missing_{}_preference_check", required.tag()));
            }
        }
    }
    for check in &replay.preference_checks {
        let prefix = check.preference.tag();
        if !check.overlay_still_open {
            guards.push(format!("{prefix}_closed_open_overlay"));
        }
        if !check.focus_inside_overlay {
            guards.push(format!("{prefix}_lost_overlay_focus"));
        }
        if !check.visible_in_viewport {
            guards.push(format!("{prefix}_clipped_out_of_viewport"));
        }
        if !check.wake.is_quiet() {
            guards.push(format!("{prefix}_left_active_wake"));
        }
    }
    if !replay.select_exit_closed {
        guards.push("select_exit_failed_to_close".into());
    }
    if !replay.select_receipt_settled {
        guards.push("select_receipt_unsettled".into());
    }
    if !replay.select_focus_restored {
        guards.push("select_exit_lost_focus_restore".into());
    }
    if !replay.dismiss_exit_closed {
        guards.push("dismiss_exit_failed_to_close".into());
    }
    if !replay.dismiss_focus_restored {
        guards.push("dismiss_exit_lost_focus_restore".into());
    }
    if !replay.final_idle.is_quiet() {
        guards.push("post_replay_wake_leak".into());
    }

    let (verdict, message) = if guards.is_empty() {
        (
            OracleVerdict::Pass,
            "Interactive overlay preserved focus, receipts, hit geometry, and quiescence across both exit paths and live preference changes",
        )
    } else {
        (
            OracleVerdict::Fail,
            "Interactive overlay failed continuity across exit paths or live preference toggles",
        )
    };
    let mut finding = OracleFinding::new(
        "interactive-preference-replay",
        verdict,
        OracleStatus::Enforced,
        message,
        Measurements::Constraints { guards },
    );
    if let (Some(tree), Some(node)) = (tree, node) {
        finding = finding.at(tree, node);
    }
    finding
}
