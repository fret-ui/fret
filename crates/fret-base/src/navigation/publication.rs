use super::*;
use fret_data::{BlueprintError, DataStore, patch::MountedBlueprint};

/// Host-only authority for one displayed leave prompt. Keep a copy with the
/// opening's action handler so delayed replies cannot approve a later prompt.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PendingLeaveReceipt {
    token: NavigationGuardToken,
    source_entry: NavigationEntryId,
    tree_id: TreeId,
    surface: NodeId,
    seat: SeatStamp,
    modal_opening: Option<(NodeId, u64)>,
    confirm_action_occupant: Option<OccupantId>,
}
impl std::fmt::Debug for PendingLeaveReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingLeaveReceipt")
            .field("source_entry", &self.source_entry)
            .field("seat", &self.seat)
            .finish_non_exhaustive()
    }
}
impl PendingLeaveReceipt {
    /// Session whose leave intent produced the prompt.
    pub fn source_entry(&self) -> NavigationEntryId {
        self.source_entry
    }
    /// Requires the presentation to remain open at this generation.
    pub fn bind_modal_opening(&mut self, modal: NodeId, generation: u64) -> &mut Self {
        self.modal_opening = Some((modal, generation));
        self
    }
    /// Requires the original confirm control to retain its occupant.
    pub fn bind_confirm_occupant(&mut self, occupant: OccupantId) -> &mut Self {
        self.confirm_action_occupant = Some(occupant);
        self
    }
}

/// Borrowed publication context. Supply every affected mount and a stable
/// outlet root within the surface, including the outlet's peer mounts.
pub struct RouteOutlet<'a, M> {
    tree: &'a mut UiTree,
    store: &'a mut DataStore,
    mounts: M,
    surface: NodeId,
    scope_root: NodeId,
}
impl<M> std::fmt::Debug for RouteOutlet<'_, M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouteOutlet")
            .field("surface", &self.surface)
            .field("scope_root", &self.scope_root)
            .finish_non_exhaustive()
    }
}
impl<'a, M> RouteOutlet<'a, M> {
    /// Groups a tree, store and affected mounts for one publication.
    pub fn new(
        tree: &'a mut UiTree,
        store: &'a mut DataStore,
        mounts: M,
        surface: NodeId,
        scope_root: NodeId,
    ) -> Self {
        Self {
            tree,
            store,
            mounts,
            surface,
            scope_root,
        }
    }
}

impl<R> RouteHost<R> {
    /// Receipt for the current prompt, if bound to a tree.
    pub fn pending_receipt(&self) -> Option<&PendingLeaveReceipt> {
        let token = self.stack.pending()?.token();
        self.receipt.as_ref().filter(|r| r.token == token)
    }
    /// Attaches opening and occupant credentials before accepting any action.
    pub fn pending_receipt_mut(&mut self) -> Option<&mut PendingLeaveReceipt> {
        self.pending_receipt()?;
        self.receipt.as_mut()
    }
    /// Binds a low-level prepared prompt to its tree and input seat once.
    pub fn bind_pending(
        &mut self,
        tree: &UiTree,
        surface: NodeId,
    ) -> Option<&mut PendingLeaveReceipt> {
        let pending = self.stack.pending()?;
        if self.pending_receipt().is_none() {
            self.receipt = Some(PendingLeaveReceipt {
                token: pending.token(),
                source_entry: pending.from_entry(),
                tree_id: tree.id(),
                surface,
                seat: tree.seat_stamp(self.seat),
                modal_opening: None,
                confirm_action_occupant: None,
            });
        }
        self.pending_receipt_mut()
    }
    /// Checks host action delivery and event-route continuity as well as tree,
    /// seat, session, modal and control lifetimes. Draft consent is rechecked
    /// separately by the stack when preparing the confirmation.
    pub fn validate_confirmation(
        &self,
        tree: &UiTree,
        action_deliverable: bool,
        event_route_preserved: bool,
    ) -> bool {
        let Some(r) = self.pending_receipt() else {
            return false;
        };
        action_deliverable
            && event_route_preserved
            && r.tree_id == tree.id()
            && r.source_entry == self.view().entry()
            && tree.kind(r.surface).is_some()
            && !tree.is_exiting_subtree(r.surface)
            && r.seat.seat == self.seat
            && tree.is_seat_stamp_live(r.seat)
            && r.modal_opening.is_none_or(|(node, generation)| {
                tree.layer_surface(node) == Some(r.surface)
                    && tree
                        .opening_id(node)
                        .is_some_and(|id| id.generation() == generation)
                    && tree
                        .presentation_seat(node)
                        .is_none_or(|seat| seat == r.seat)
            })
            && r.confirm_action_occupant.is_none_or(|id| {
                id.is_live_in(tree)
                    && !tree.is_exiting_subtree(id.node)
                    && tree.interaction_root(id.node) == r.surface
                    && r.modal_opening.is_none_or(|(root, _)| {
                        tree.opening_id(root)
                            .is_some_and(|opening| tree.opening_contains(opening, id.node))
                    })
            })
    }
    /// Prepares a reply bound to this exact receipt. New edits rotate the
    /// receipt and require a new reply even when the guard reason is unchanged.
    pub fn confirm_with_receipt(
        &mut self,
        tree: &UiTree,
        receipt: PendingLeaveReceipt,
        action_deliverable: bool,
        event_route_preserved: bool,
    ) -> NavigationPreparation<'_, R> {
        if let Err(err) = self.charge() {
            return NavigationPreparation::Rejected(err);
        }
        if self.pending_receipt() != Some(&receipt)
            || !self.validate_confirmation(tree, action_deliverable, event_route_preserved)
        {
            return NavigationPreparation::Rejected(NavigationError::StaleConfirmation);
        }
        if let Some(pending) = self.stack.pending()
            && let Err(err) = self.check_capacity(pending.intent())
        {
            return NavigationPreparation::Rejected(err);
        }
        let prepared = self.stack.prepare_confirm(receipt.token);
        if let NavigationPreparation::AwaitingConfirmation { token, .. } = &prepared {
            self.receipt = Some(PendingLeaveReceipt {
                token: *token,
                ..receipt
            });
        }
        prepared
    }
    /// Captures outgoing state before any modal, stages the destination's
    /// projection and commits only after admission. Actions stay queued for
    /// the host's normal frame publication. A rejected candidate leaves the
    /// original history, snapshots and pending consent intact.
    pub fn request_and_publish<'m, M>(
        &mut self,
        outlet: RouteOutlet<'_, M>,
        intent: NavigationIntent<R>,
        payload_bytes: usize,
        project: impl FnOnce(&mut DataStore, NavigationEntryId, &R),
    ) -> Result<NavigationOutcome<R>, BlueprintError>
    where
        M: IntoIterator<Item = &'m mut MountedBlueprint>,
    {
        let RouteOutlet {
            tree,
            store,
            mounts,
            surface,
            scope_root,
        } = outlet;
        if let Err(error) = self.admit_request(&intent, payload_bytes) {
            return Ok(NavigationOutcome::Rejected(error));
        }
        let from = self.view().entry();
        let snapshot = self.snapshot(tree, scope_root);
        let result = Self::publish(self.stack.prepare(intent), tree, store, mounts, project)?;
        if matches!(
            result,
            NavigationOutcome::Committed { .. } | NavigationOutcome::AwaitingConfirmation { .. }
        ) {
            if let Some(snapshot) = snapshot
                && let Some(mut entry) = self.stack.entry_mut(from)
            {
                entry.replace_restorable(snapshot);
            }
            if self.view().pending() {
                self.restore = None;
                self.bind_pending(tree, surface);
            } else {
                self.after_commit(tree, surface, scope_root);
            }
        }
        Ok(result)
    }
    /// Revalidates the original reply, retaining it for retry if publication
    /// fails. Never snapshots focus from an open confirmation dialog.
    pub fn confirm_pending_and_publish<'m, M>(
        &mut self,
        outlet: RouteOutlet<'_, M>,
        receipt: PendingLeaveReceipt,
        action_deliverable: bool,
        event_route_preserved: bool,
        project: impl FnOnce(&mut DataStore, NavigationEntryId, &R),
    ) -> Result<NavigationOutcome<R>, BlueprintError>
    where
        M: IntoIterator<Item = &'m mut MountedBlueprint>,
    {
        let RouteOutlet {
            tree,
            store,
            mounts,
            surface,
            scope_root,
        } = outlet;
        let prepared = self.confirm_with_receipt(
            tree,
            receipt,
            action_deliverable && surface == receipt.surface,
            event_route_preserved,
        );
        let result = Self::publish(prepared, tree, store, mounts, project)?;
        if matches!(result, NavigationOutcome::Committed { .. }) {
            self.after_commit(tree, surface, scope_root);
        }
        Ok(result)
    }
    fn publish<'m>(
        prepared: NavigationPreparation<'_, R>,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: impl IntoIterator<Item = &'m mut MountedBlueprint>,
        project: impl FnOnce(&mut DataStore, NavigationEntryId, &R),
    ) -> Result<NavigationOutcome<R>, BlueprintError> {
        if let NavigationPreparation::Ready(tx) = &prepared {
            store.try_publish_projection_flush(tree, mounts, |store| {
                project(store, tx.destination_id(), tx.destination())
            })?;
        }
        Ok(prepared.finish())
    }
    fn after_commit(&mut self, tree: &UiTree, surface: NodeId, scope_root: NodeId) {
        self.receipt = None;
        self.apply_budget();
        self.queue_restore(tree, surface, scope_root);
    }
}
