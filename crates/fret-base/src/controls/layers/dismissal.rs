use crate::controls::ControlAdmission;
use crate::{
    DismissAttempt, EditKey,
    overlay::{DismissalInvalidation, PendingDismiss},
    pending_intent::PendingIntent,
};

use super::*;

#[derive(Debug)]
pub(super) struct PendingClosePayload {
    pub(super) dismissal: PendingDismiss,
    pub(super) previous_source: ChangeSource,
    pub(super) previous_reason: ChangeReason,
}

impl PendingIntent<PendingClosePayload> {
    pub(super) fn invalidation(
        &self,
        tree: &UiTree,
        surface: NodeId,
        content: Option<NodeId>,
        writer_generation: u32,
    ) -> Option<DismissalInvalidation> {
        if content != Some(self.target.node())
            || !self.is_on_surface(surface)
            || !self.is_live(tree)
        {
            return Some(DismissalInvalidation::Stale);
        }
        self.payload
            .dismissal
            .invalidation(tree, surface, writer_generation)
    }
}

impl Layers {
    pub(in crate::runtime) fn pending_popup_dismissal(&self) -> Option<DismissAttempt> {
        self.pending_close
            .get()
            .map(|pending| pending.payload.dismissal)
            .or(self.close_readback)?
            .attempt
    }

    pub(super) fn modal(&self) -> bool {
        match self.kind {
            ControlKind::Dialog | ControlKind::Sheet | ControlKind::Drawer => self.modal,
            ControlKind::AlertDialog => true,
            _ => false,
        }
    }

    pub(super) fn requires_trigger(&self) -> bool {
        matches!(
            self.kind,
            ControlKind::Popover | ControlKind::Tooltip | ControlKind::HoverCard
        )
    }

    pub(super) fn alert(&self, tree: &UiTree, content: NodeId) -> bool {
        self.kind == ControlKind::AlertDialog
            || self.kind == ControlKind::Dialog
                && tree
                    .authored_semantics(content)
                    .is_some_and(|node| node.role == Role::AlertDialog)
    }

    pub(super) fn dismisses_on_backdrop(&self, alert: bool) -> bool {
        if alert {
            self.allow_alert_backdrop
        } else {
            self.dismiss_backdrop
        }
    }

    pub(super) fn has_exit_event(&self, tree: &UiTree, node: NodeId, event: &EventKind) -> bool {
        tree.authored_handler(node, event).map_or_else(
            || tree.has_node_event(node, event),
            |handler| self.exit_handlers.contains(&(node, handler)),
        )
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn spring_open_layer(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        spring: fret_core::SpringLoadEvent,
    ) {
        let Behavior::Layers(layers) = &self.controls[id].behavior else {
            return;
        };
        if layers.requested_open
            || layers.delegate_open
            || layers.pending_close.is_some()
            || self.controls[id].edit_key().is_some()
        {
            return;
        }
        let _ = self.activate_layers(
            tree,
            store,
            id,
            EditOrigin {
                surface: spring.surface(),
                target: spring.target().node(),
                seat: spring.drag_id().seat(),
                source: ChangeSource::Programmatic,
            },
        );
    }

    pub(super) fn cancel_layer_close(&mut self, tree: &mut UiTree, id: ControlId, blocked: bool) {
        let control = &mut self.controls[id];
        let Behavior::Layers(layers) = &mut control.behavior else {
            return;
        };
        let Some(pending) = layers.pending_close.take() else {
            return;
        };
        if let Some(attempt) = pending.payload.dismissal.attempt {
            let _ = tree.resolve_dismiss_attempt(attempt, false);
        }
        let release = layers.release.take();
        layers.recover_swipe(tree, release);
        if control
            .edit_key()
            .is_some_and(|key| pending.matches_key(&key))
        {
            self.cancel(tree, id, false);
            if blocked {
                self.controls[id].issue =
                    Some(crate::WriteIssue::Rejected(crate::WriteRejection {
                        code: "layer-blocked".into(),
                        message: "Another modal owns dismissal".into(),
                    }));
            }
        }
    }

    pub(super) fn validate_pending_layer_closes(&mut self, tree: &mut UiTree, surface: NodeId) {
        let cancelled: SmallVec<[(ControlId, bool); 4]> = self
            .active
            .edits
            .iter()
            .filter_map(|&id| {
                let control = self.controls.get(id)?;
                if !control.waiting_for_receipt() {
                    return None;
                }
                let key = control.draft.as_ref()?.key;
                let Behavior::Layers(layers) = &control.behavior else {
                    return None;
                };
                let pending = layers.pending_close.get()?;
                if !pending.matches_key(&key)
                    || self.floating.surface(tree, control.root, layers.content) != surface
                {
                    return None;
                }
                let invalidation = pending.invalidation(
                    tree,
                    surface,
                    control.part(CONTENT),
                    control.generation,
                )?;
                Some((id, invalidation == DismissalInvalidation::Blocked))
            })
            .collect();
        for (id, blocked) in cancelled {
            self.cancel_layer_close(tree, id, blocked);
            self.project(tree, id);
        }
    }

    pub(in crate::runtime) fn activate_layers(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        self.activate_layers_detailed(tree, store, id, origin).1
    }

    pub(in crate::runtime) fn activate_layers_detailed(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) -> (bool, Option<EditKey>) {
        let EditOrigin {
            surface,
            target,
            seat,
            source,
        } = origin;
        let Some(control) = self.controls.get_mut(id) else {
            return (false, None);
        };
        let Behavior::Layers(layers) = &mut control.behavior else {
            return (false, None);
        };
        if !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Activate) {
            return (false, None);
        }
        let part = if control.decorator_anchor == Some(target)
            || layers
                .wrapped_trigger
                .is_some_and(|wrapped| wrapped.node() == target && wrapped.is_live_in(tree))
        {
            TRIGGER
        } else if let Some(owner) = self.owners.get(&target)
            && owner.control == id
        {
            owner.part
        } else {
            let mut cursor = tree.parent(target);
            let mut wrapped_close = false;
            while let Some(node) = cursor {
                if self
                    .owners
                    .get(&node)
                    .is_some_and(|owner| owner.control == id && owner.part == CLOSE)
                    && Layers::is_display_contents(tree, node)
                    && layers
                        .content
                        .is_some_and(|content| within(tree, target, content))
                {
                    wrapped_close = true;
                    break;
                }
                if tree.layers().is_layer_root(node) {
                    break;
                }
                cursor = tree.parent(node);
            }
            if wrapped_close {
                CLOSE
            } else {
                return (false, None);
            }
        };
        let open = match part {
            TRIGGER => {
                if layers.kind == ControlKind::Tooltip
                    || layers.delegate_open && !layers.requested_open
                {
                    return (false, None);
                }
                let pointer = matches!(
                    source,
                    ChangeSource::Mouse | ChangeSource::Pen | ChangeSource::Ray3D
                );
                if layers.hover_kind()
                    && pointer
                    && (!layers.presented(tree)
                        || layers
                            .hover
                            .patient_after
                            .is_some_and(|deadline| deadline > self.timed.now(tree)))
                {
                    if !layers.requested_open {
                        layers.hover.suppressed = true;
                        layers.hover.clear_dwell();
                    }
                    return (false, None);
                }
                !layers.requested_open
            }
            SAFE_ACTION | CLOSE if layers.presented(tree) && !layers.delegate_close => false,
            _ => return (false, None),
        };
        if layers.hover_kind() && open {
            layers.hover.suppressed = false;
            layers.hover.automatic = false;
        }
        let reason = ChangeReason::TriggerToggle;
        if !open {
            let Some(content) = layers.content else {
                return (false, None);
            };
            let Some(intent) = DismissIntent::new(
                tree,
                EditOrigin {
                    target: content,
                    surface,
                    seat,
                    source,
                },
                reason,
                control.generation,
            ) else {
                return (false, None);
            };
            return match self.request_layer_close(tree, store, id, target, intent) {
                LayerDismiss::Proposed(key) => (true, Some(key)),
                LayerDismiss::Delegated => (true, None),
                LayerDismiss::Rejected => (false, None),
            };
        }
        let edit = self.write_layer(
            tree,
            store,
            LayerWrite {
                id,
                target,
                surface,
                seat,
                source,
                open,
                allow_unavailable: false,
                dismiss: None,
                reason,
            },
        );
        (edit.is_some(), edit)
    }

    pub(in crate::runtime) fn dismiss_layers(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        attempt: DismissAttempt,
    ) -> bool {
        let Some(control) = self.controls.get(id) else {
            return false;
        };
        let Behavior::Layers(layers) = &control.behavior else {
            return false;
        };
        if layers.content != Some(attempt.root) {
            return false;
        }
        if let Some(intent) = DismissIntent::from_attempt(tree, attempt, control.generation) {
            self.request_layer_close(tree, store, id, attempt.root, intent);
        } else {
            let _ = tree.resolve_dismiss_attempt(attempt, false);
        }
        true
    }

    pub(super) fn request_layer_close(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        target: NodeId,
        intent: DismissIntent,
    ) -> LayerDismiss {
        let control = &self.controls[id];
        let Behavior::Layers(layers) = &control.behavior else {
            return LayerDismiss::Rejected;
        };
        let content = intent.content.node();
        let surface = intent.surface.node();
        if !intent.is_current(tree, control.generation)
            || !layers.presented(tree)
            || layers.content != Some(content)
            || intent.attempt().is_none()
                && !ControlAdmission::Routed(surface, intent.seat).allows(
                    tree,
                    target,
                    Interaction::Activate,
                )
            || !dismiss_allowed(control, store)
        {
            intent.reject(tree);
            return LayerDismiss::Rejected;
        }
        if layers.delegate_dismiss || can_delegate_dismiss(control, store, tree, content) {
            let Some(dismissal) = intent.delegate(tree, store, control.generation) else {
                return LayerDismiss::Rejected;
            };
            if let Behavior::Layers(layers) = &mut self.controls[id].behavior {
                layers.hover.pending_delegated_instant_close = false;
                layers.close_readback = Some(dismissal);
                tree.clear_floating_hover(dismissal.opening);
                if !layers.close_delay.is_zero() {
                    layers.hover.clear_close_timing();
                    layers.hover.close_attempted = true;
                    self.project(tree, id);
                }
            }
            return LayerDismiss::Delegated;
        }
        let write = LayerWrite {
            id,
            target,
            surface,
            seat: intent.seat,
            source: intent.source,
            open: false,
            allow_unavailable: false,
            dismiss: Some(intent),
            reason: intent.reason,
        };
        if let Some(key) = self.write_layer(tree, store, write) {
            tree.clear_floating_hover(intent.dismissal.opening);
            LayerDismiss::Proposed(key)
        } else {
            intent.reject(tree);
            LayerDismiss::Rejected
        }
    }

    pub(super) fn write_layer(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        request: LayerWrite,
    ) -> Option<EditKey> {
        let control = self.controls.get(request.id)?;
        let Behavior::Layers(layers) = &control.behavior else {
            return None;
        };
        let proposal = control.propose_open(
            store,
            Some(layers.requested_open),
            request.open,
            request.reason,
        )?;
        if tree.semantic_flags(control.root).contains(Flags::READ_ONLY)
            || !request.allow_unavailable
                && tree
                    .semantic_flags(control.root)
                    .intersects(Flags::HIDDEN | Flags::DISABLED)
            || control
                .draft_phase()
                .is_some_and(|phase| phase != crate::DraftPhase::Editing)
        {
            return None;
        }
        let previous_source = control.source;
        let previous_reason = control.reason;
        let mut previous_opening_seat = None;
        let mut prepared = false;
        let submitted = self.commit_atomic_edit_with(
            tree,
            store,
            request.id,
            crate::EditOrigin {
                target: request.target,
                surface: request.surface,
                seat: request.seat,
                source: request.source,
            },
            proposal,
            |runtime, tree, key, _| {
                let Behavior::Layers(layers) = &mut runtime.controls[request.id].behavior else {
                    return;
                };
                prepared = true;
                if request.open {
                    previous_opening_seat = layers
                        .opening_seat
                        .replace(tree.capture_presentation_seat(request.seat));
                }
                layers.pending_close.set(request.dismiss.map(|intent| {
                    PendingIntent::from_occupants(
                        key,
                        intent.surface,
                        intent.content,
                        tree.seat_stamp(intent.seat),
                        PendingClosePayload {
                            dismissal: intent.dismissal,
                            previous_source,
                            previous_reason,
                        },
                    )
                }));
            },
        );
        if submitted.is_none() && prepared {
            if request.open
                && let Behavior::Layers(layers) = &mut self.controls[request.id].behavior
            {
                layers.opening_seat = previous_opening_seat;
            }
            self.cancel_layer_close(tree, request.id, false);
        }
        submitted
    }
}

pub(in crate::runtime) fn dismiss_allowed(control: &ControlState, store: &DataStore) -> bool {
    !control.secret && !control.port.is_secret(store) && !control.is_authored_read_only()
}

pub(in crate::runtime) fn can_delegate_dismiss(
    control: &ControlState,
    store: &DataStore,
    tree: &UiTree,
    content: NodeId,
) -> bool {
    !control.port.writable()
        && dismiss_allowed(control, store)
        && has_deliverable_dismiss(tree, store, content)
}

pub(in crate::runtime) fn has_deliverable_dismiss(
    tree: &UiTree,
    store: &DataStore,
    content: NodeId,
) -> bool {
    if tree
        .authored_handler(content, &EventKind::Dismiss)
        .is_some()
    {
        store.has_deliverable_event(tree, content, &EventKind::Dismiss)
    } else {
        tree.has_node_event(content, &EventKind::Dismiss)
    }
}

fn dismiss_change_reason(reason: DismissReason) -> ChangeReason {
    match reason {
        DismissReason::Backdrop | DismissReason::PointerDownOutside => ChangeReason::OutsidePress,
        DismissReason::Escape => ChangeReason::Escape,
        DismissReason::Blur | DismissReason::FocusOutside => ChangeReason::Blur,
        DismissReason::Wheel => ChangeReason::Wheel,
    }
}

/// A close request tied to one live presentation, including programmatic gestures.
#[derive(Debug, Clone, Copy)]
pub(in crate::runtime) struct DismissIntent {
    content: OccupantId,
    surface: OccupantId,
    pub(in crate::runtime) dismissal: PendingDismiss,
    pub(in crate::runtime) seat: SeatId,
    pub(in crate::runtime) source: ChangeSource,
    pub(in crate::runtime) reason: ChangeReason,
}

impl DismissIntent {
    pub(in crate::runtime) fn new(
        tree: &UiTree,
        origin: EditOrigin,
        reason: ChangeReason,
        generation: u32,
    ) -> Option<Self> {
        let intent = Self {
            content: tree.occupant_id(origin.target)?,
            surface: tree.occupant_id(origin.surface)?,
            dismissal: PendingDismiss::capture(tree, origin.target, origin.seat, generation)?,
            seat: origin.seat,
            source: origin.source,
            reason,
        };
        intent.is_current(tree, generation).then_some(intent)
    }

    pub(in crate::runtime) fn from_attempt(
        tree: &UiTree,
        attempt: DismissAttempt,
        generation: u32,
    ) -> Option<Self> {
        let mut intent = Self::new(
            tree,
            EditOrigin {
                target: attempt.root,
                surface: attempt.surface,
                seat: attempt.seat,
                source: attempt.source,
            },
            dismiss_change_reason(attempt.reason),
            generation,
        )?;
        intent.dismissal.attempt = Some(attempt);
        intent.is_current(tree, generation).then_some(intent)
    }

    pub(in crate::runtime) fn is_current(self, tree: &UiTree, generation: u32) -> bool {
        self.occupants_live(tree)
            && self
                .dismissal
                .invalidation(tree, self.surface.node(), generation)
                .is_none()
    }

    pub(in crate::runtime) fn attempt(self) -> Option<DismissAttempt> {
        self.dismissal.attempt
    }

    pub(in crate::runtime) fn occupants_live(self, tree: &UiTree) -> bool {
        self.content.is_live_in(tree) && self.surface.is_live_in(tree)
    }

    pub(in crate::runtime) fn reject(self, tree: &mut UiTree) {
        if let Some(attempt) = self.attempt() {
            let _ = tree.resolve_dismiss_attempt(attempt, false);
        }
    }

    pub(in crate::runtime) fn delegate(
        self,
        tree: &mut UiTree,
        store: &DataStore,
        generation: u32,
    ) -> Option<PendingDismiss> {
        let deliver = self.is_current(tree, generation)
            && has_deliverable_dismiss(tree, store, self.content.node());
        self.reject(tree);
        (deliver && delegate_dismiss(tree, self.content.node(), self.seat, self.source, None))
            .then_some(self.dismissal.delivered())
    }
}

pub(in crate::runtime) fn delegate_dismiss(
    tree: &mut UiTree,
    content: NodeId,
    seat: SeatId,
    source: ChangeSource,
    attempt: Option<DismissAttempt>,
) -> bool {
    // The authored handler can request a close while the current opening stays live.
    if attempt.is_some_and(|attempt| !tree.resolve_dismiss_attempt(attempt, false)) {
        return false;
    }
    tree.trigger_for_seat(content, &EventKind::Dismiss, source, seat)
}

pub(in crate::runtime) fn interactive_modal_close(
    tree: &UiTree,
    node: NodeId,
    content: NodeId,
) -> bool {
    tree.eligibility(node).is_focus_eligible()
        && std::iter::successors(Some(node), |&node| tree.parent(node)).find(|&node| {
            node == content
                || !tree.eligibility(node).is_a11y_projected()
                || tree.pseudo_state(node).intersects(P::DISABLED | P::EXITING)
        }) == Some(content)
}

pub(super) struct LayerWrite {
    pub(super) id: ControlId,
    pub(super) target: NodeId,
    pub(super) surface: NodeId,
    pub(super) seat: SeatId,
    pub(super) source: ChangeSource,
    pub(super) open: bool,
    pub(super) allow_unavailable: bool,
    pub(super) dismiss: Option<DismissIntent>,
    pub(super) reason: fret_core::ChangeReason,
}

#[derive(Clone, Copy)]
pub(super) enum LayerDismiss {
    Rejected,
    Delegated,
    Proposed(EditKey),
}
