use std::sync::{Arc, Weak};

use fret_core::{
    ActionId, AuthoredEvent, EditMode, EditPhase, EventKind, FrameDiagnosticRecord, NodeId,
    TransactionId, TreeId, UiAction, UiTree, UiValue,
    input::{AuthoredActionStamp, AuthoredEventInput, AuthoredInputRoute, EditReceiptDependency},
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::submit::{SubmitPermit, SubmitReceiptError, SubmitStamp};
use crate::frame::{
    AuthoredEdit, ConfirmationRequest, EditSettlement, PublishedAction, SettlementOutcome,
};
use crate::runtime::mount::events::BundleEventRoute;
use crate::store::{DataStore, MountToken, StagedWrites, next_id};

/// The route selected for an event on a live mounted node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventRoute {
    /// A named authored event route identified by its linked handle.
    Authored(u64),
}

impl EventRoute {
    /// Submits the event to the matching authored routes for this mounted node.
    pub fn dispatch(
        self,
        tree: &mut UiTree,
        owner: NodeId,
        origin: NodeId,
        kind: &EventKind,
        input: AuthoredEventInput,
    ) -> bool {
        match self {
            Self::Authored(generation) => {
                tree.queue_scoped_authored_event(owner, origin, kind, generation, input)
            }
        }
    }

    /// Queues an authored route whose handler reads the settled result of an editor commit.
    #[doc(hidden)]
    pub fn dispatch_after_edit(
        self,
        tree: &mut UiTree,
        owner: NodeId,
        origin: NodeId,
        kind: &EventKind,
        input: AuthoredEventInput,
        receipt: EditReceiptDependency,
    ) -> bool {
        match self {
            Self::Authored(generation) => tree.queue_scoped_authored_event_after_edit(
                owner, origin, kind, generation, input, receipt,
            ),
        }
    }

    /// Queues an authored edit with the controller transaction and the original skin payload.
    pub fn dispatch_edit(
        self,
        tree: &mut UiTree,
        owner: NodeId,
        origin: NodeId,
        kind: &EventKind,
        input: AuthoredEventInput,
        edit: AuthoredEdit,
    ) -> bool {
        if input.tx != edit.tx {
            return false;
        }
        let proposal = input.edit_proposal(edit.phase, edit.mode, edit.reason);
        self.dispatch_proposal(tree, owner, origin, kind, input, proposal)
    }
}

pub(crate) struct RegisteredEvents {
    pub mount: MountToken,
    bundle_routes: Vec<(u64, Arc<BundleEventRoute>)>,
    retired_epoch: Option<u64>,
    submit_permits: Vec<Weak<SubmitPermit>>,
}

fn publish_bundle_event_handlers(
    tree: &mut UiTree,
    node: NodeId,
    lifetime: &Arc<()>,
    routes: &[(u64, Arc<BundleEventRoute>)],
    input: Option<AuthoredInputRoute>,
) {
    let ids: SmallVec<[_; 1]> = routes
        .iter()
        .map(|(generation, route)| (route.kind().clone(), *generation))
        .collect();
    let input = input
        .into_iter()
        .flat_map(|route| {
            ids.iter()
                .map(move |(_, generation)| (*generation, route.clone()))
        })
        .collect();
    tree.set_scoped_authored_event_handlers(node, &ids, Arc::downgrade(lifetime), input);
}

impl PublishedAction {
    fn new(tree: &UiTree, action: UiAction, stamp: Option<AuthoredActionStamp>) -> Self {
        let edit = stamp.as_ref().and_then(|stamp| stamp.edit.as_ref());
        let source = match action {
            UiAction::SetPath { source, .. }
            | UiAction::Trigger { source, .. }
            | UiAction::DragEnd { source, .. } => Some(source),
            UiAction::DragDrop { source, .. } => source,
            _ => None,
        };
        let target_node = match action {
            UiAction::DragDrop { target, .. } | UiAction::ExternalFileDrop { target, .. } => {
                Some(target)
            }
            _ => None,
        };
        let surface_node = match action {
            UiAction::SetPath { surface, .. }
            | UiAction::Trigger { surface, .. }
            | UiAction::DragDrop { surface, .. }
            | UiAction::DragEnd { surface, .. }
            | UiAction::ExternalFileDrop { surface, .. }
                if surface.tree == tree.id() =>
            {
                Some(surface.root)
            }
            _ => None,
        };
        let target = target_node.and_then(|id| tree.occupant_id(id));
        let surface = stamp
            .as_ref()
            .and_then(|stamp| stamp.surface_occupant)
            .or_else(|| surface_node.and_then(|id| tree.occupant_id(id)));
        let occupant = stamp
            .as_ref()
            .and_then(|stamp| stamp.occupant)
            .or_else(|| source.and_then(|id| tree.occupant_id(id)));
        let missing_occupant = source.is_some() && occupant.is_none()
            || target_node.is_some() && target.is_none()
            || surface_node.is_some() && surface.is_none();
        Self {
            action,
            edit: edit.map(AuthoredEdit::from),
            writer: edit.and_then(|edit| edit.writer),
            occupant,
            stamp,
            target,
            surface,
            missing_occupant,
        }
    }

    fn tx(&self) -> Option<TransactionId> {
        match self.action {
            UiAction::SetPath { tx, .. } | UiAction::Trigger { tx, .. } => Some(tx),
            _ => None,
        }
    }

    pub(crate) fn is_live(&self, tree: &UiTree) -> bool {
        !self.missing_occupant
            && self.stamp.as_ref().is_none_or(|stamp| {
                stamp.occupants_are_current(tree)
                    && stamp.transition_epoch.is_none_or(|epoch| {
                        tree.kind(stamp.node).is_none()
                            || tree.transition_epoch(stamp.node) == Some(epoch)
                    })
            })
            && self.occupant.is_none_or(|occupant| {
                occupant.is_live_in(tree)
                    || self
                        .stamp
                        .as_ref()
                        .is_some_and(|stamp| stamp.transition_epoch.is_some())
            })
            && self.target.is_none_or(|occupant| occupant.is_live_in(tree))
            && self
                .surface
                .is_none_or(|occupant| occupant.is_live_in(tree))
            && match self.action {
                UiAction::DragEnd { destination, .. } if destination.surface.tree == tree.id() => {
                    destination.is_valid_in(tree)
                }
                _ => true,
            }
    }

    fn cancel(mut self) -> Self {
        let action_mode = match &self.action {
            UiAction::SetPath { mode, .. } => Some(mode),
            _ => None,
        };
        let mode = match self.edit.as_ref().map(|edit| &edit.mode).or(action_mode) {
            Some(EditMode::RelativeDelta(_)) => EditMode::RelativeDelta(0.0),
            Some(EditMode::ScaleRatio(_)) => EditMode::ScaleRatio(1.0),
            _ => EditMode::Absolute(UiValue::Null),
        };
        if let UiAction::SetPath {
            phase,
            mode: action_mode,
            reason,
            ..
        } = &mut self.action
        {
            *phase = EditPhase::Cancel;
            *action_mode = mode.clone();
            *reason = fret_core::ChangeReason::CaptureLost;
        }
        if let Some(edit) = &mut self.edit {
            edit.phase = EditPhase::Cancel;
            edit.mode = mode;
            edit.reason = fret_core::ChangeReason::CaptureLost;
        }
        self.stamp = None;
        self
    }

    fn cancel_with(self, terminal: Option<&Self>) -> Self {
        let mut cancel = self.cancel();
        if let Some(terminal) = terminal {
            cancel.action = terminal.action.clone();
            if let Some(edit) = &terminal.edit {
                cancel.edit = Some(edit.clone());
            } else if let (Some(edit), UiAction::SetPath { mode, reason, .. }) =
                (&mut cancel.edit, &cancel.action)
            {
                edit.mode = mode.clone();
                edit.reason = *reason;
            }
        }
        cancel
    }

    fn cancels(&self, begin: &Self) -> bool {
        match (&self.action, &begin.action) {
            (
                UiAction::SetPath {
                    source,
                    path,
                    channel,
                    tx,
                    phase: EditPhase::Cancel,
                    ..
                },
                UiAction::SetPath {
                    source: owner,
                    path: address,
                    channel: axis,
                    tx: transaction,
                    ..
                },
            ) => (source, path, channel, tx) == (owner, address, axis, transaction),
            (
                UiAction::Trigger {
                    source, action, tx, ..
                },
                UiAction::Trigger {
                    source: owner,
                    action: route,
                    tx: transaction,
                    ..
                },
            ) => {
                self.edit_phase() == Some(EditPhase::Cancel)
                    && (source, action, tx) == (owner, route, transaction)
            }
            _ => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct StagedActions {
    pub(crate) actions: Vec<PublishedAction>,
    pub(crate) confirmations: Vec<ConfirmationRequest>,
    pub(crate) settlements: Vec<EditSettlement>,
    pub(crate) faults: SmallVec<[FrameDiagnosticRecord; 1]>,
    settlement_stamps: SmallVec<[(usize, AuthoredActionStamp); 4]>,
    submits: Vec<(
        Arc<SubmitPermit>,
        TransactionId,
        SubmitStamp,
        AuthoredActionStamp,
    )>,
    retired: SmallVec<[((TreeId, NodeId), u64); 2]>,
    pub(crate) consumed: (usize, usize),
}

impl StagedActions {
    pub(crate) fn append(&mut self, mut next: Self) {
        let settlement_offset = self.settlements.len();
        self.settlement_stamps.extend(
            next.settlement_stamps
                .into_iter()
                .map(|(index, stamp)| (index + settlement_offset, stamp)),
        );
        self.actions.append(&mut next.actions);
        self.confirmations.append(&mut next.confirmations);
        self.settlements.append(&mut next.settlements);
        self.submits.append(&mut next.submits);
        self.retired.extend(next.retired);
    }

    pub(crate) fn has_output(&self) -> bool {
        !self.actions.is_empty() || !self.confirmations.is_empty() || !self.settlements.is_empty()
    }

    fn push_settlement(&mut self, settlement: EditSettlement, stamp: Option<&AuthoredActionStamp>) {
        if let Some(stamp) = stamp {
            self.settlement_stamps
                .push((self.settlements.len(), stamp.clone()));
        }
        self.settlements.push(settlement);
    }

    pub(crate) fn retire_settlements(&mut self, tree: &UiTree) {
        for settlement in &mut self.settlements {
            if !settlement.occupant.is_live_in(tree) {
                settlement.outcome = SettlementOutcome::Retired;
            }
        }
        for (index, stamp) in &self.settlement_stamps {
            if !stamp.occupants_are_current(tree) {
                self.settlements[*index].outcome = SettlementOutcome::Retired;
            }
        }
    }
}

type LocalProposal<'a> = (&'a UiAction, &'a AuthoredActionStamp);

#[derive(Default)]
struct LocalEditGroup<'a> {
    proposals: SmallVec<[LocalProposal<'a>; 4]>,
    cancelled_peer: bool,
}

fn local_edit_groups<'a>(
    actions: &'a [UiAction],
    stamps: &'a [AuthoredActionStamp],
) -> FxHashMap<TransactionId, LocalEditGroup<'a>> {
    use EditPhase::{Cancel, Commit};
    let proposals = || {
        stamps
            .iter()
            .filter(|stamp| DataStore::is_mounted_local_proposal(stamp))
            .filter_map(|stamp| Some((actions.get(stamp.offset)?, stamp)))
    };
    let mut commits = proposals().filter_map(|(action, _)| match *action {
        UiAction::SetPath {
            tx,
            source,
            phase: Commit,
            ..
        } => Some((tx, source)),
        _ => None,
    });
    let Some((first_tx, first_source)) = commits.next() else {
        return FxHashMap::default();
    };
    let cancels = || {
        actions.iter().filter_map(|action| match *action {
            UiAction::SetPath {
                tx,
                source,
                phase: Cancel,
                ..
            } => Some((tx, source)),
            _ => None,
        })
    };
    if commits.next().is_none()
        && !cancels().any(|(tx, source)| tx == first_tx && source != first_source)
    {
        return FxHashMap::default();
    }
    let mut groups = FxHashMap::<_, LocalEditGroup<'_>>::default();
    for (action, stamp) in proposals() {
        if let UiAction::SetPath { tx, .. } = action {
            groups
                .entry(*tx)
                .or_default()
                .proposals
                .push((action, stamp));
        }
    }
    // Core retains a Cancel when a queued session Commit loses its occupant. That
    // Cancel can shed its stamp while its surviving peer still has a typed Commit.
    for (tx, source) in cancels() {
        if let Some(group) = groups.get_mut(&tx)
            && group.proposals.iter().any(|(action, stamp)| {
                stamp.node != source && matches!(action, UiAction::SetPath { phase: Commit, .. })
            })
        {
            group.cancelled_peer = true;
        }
    }
    groups.retain(|_, group| {
        let mut commits = group.proposals.iter().filter_map(|(action, stamp)| {
            matches!(action, UiAction::SetPath { phase: Commit, .. }).then_some(stamp.node)
        });
        commits
            .next()
            .is_some_and(|first| group.cancelled_peer || commits.any(|node| node != first))
    });
    groups
}

impl DataStore {
    pub(crate) fn bundle_route_generations(
        &self,
        tree: TreeId,
        node: NodeId,
    ) -> SmallVec<[u64; 2]> {
        self.events
            .get(&(tree, node))
            .into_iter()
            .flat_map(|events| events.bundle_routes.iter().map(|(id, _)| *id))
            .collect()
    }

    pub(crate) fn bundle_route_fingerprints(
        &self,
        tree: fret_core::TreeId,
        node: NodeId,
    ) -> Option<SmallVec<[(EventKind, u64, u64); 2]>> {
        let events = self.events.get(&(tree, node))?;
        if events.bundle_routes.is_empty() || events.retired_epoch.is_some() {
            return None;
        }
        events
            .bundle_routes
            .iter()
            .map(|(id, route)| Some((route.kind().clone(), *id, route.route_fingerprint()?)))
            .collect()
    }

    pub(crate) fn install_bundle_events(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        mount: MountToken,
        lifetime: &Arc<()>,
        routes: impl Iterator<Item = BundleEventRoute>,
        preserved: Option<&[(EventKind, u64, u64)]>,
    ) {
        let routes: Vec<_> = routes.collect();
        let reuse = preserved.filter(|prior| {
            prior.len() == routes.len()
                && prior.iter().zip(&routes).all(|((kind, _, fp), route)| {
                    kind == route.kind() && route.route_fingerprint() == Some(*fp)
                })
        });
        let bundle_routes: Vec<_> = if let Some(prior) = reuse {
            prior
                .iter()
                .zip(routes)
                .map(|((_, id, _), route)| (*id, Arc::new(route)))
                .collect()
        } else {
            routes
                .into_iter()
                .map(|route| (next_id(), Arc::new(route)))
                .collect()
        };
        publish_bundle_event_handlers(tree, node, lifetime, &bundle_routes, None);
        self.events.insert(
            (tree.id(), node),
            RegisteredEvents {
                mount,
                bundle_routes,
                retired_epoch: None,
                submit_permits: Vec::new(),
            },
        );
    }

    pub(crate) fn renew_bundle_events(
        &mut self,
        tree: &mut UiTree,
        node: NodeId,
        lifetime: &Arc<()>,
        input: Option<AuthoredInputRoute>,
    ) {
        let Some(events) = self.events.get_mut(&(tree.id(), node)) else {
            return;
        };
        events.retired_epoch = None;
        events.submit_permits.clear();
        for (generation, _) in &mut events.bundle_routes {
            *generation = next_id();
        }
        publish_bundle_event_handlers(tree, node, lifetime, &events.bundle_routes, input);
    }

    pub(crate) fn retire_node_events(&mut self, tree: &mut UiTree, node: NodeId) -> bool {
        if self.events.remove(&(tree.id(), node)).is_none() {
            return false;
        }
        tree.set_authored_event_handlers(node, &[], Default::default());
        true
    }

    pub(crate) fn bind_bundle_event_input(
        &self,
        tree: &mut UiTree,
        node: NodeId,
        input_mount: MountToken,
        role: Option<&str>,
        lifetime: &Arc<()>,
    ) {
        let Some(events) = self.events.get(&(tree.id(), node)) else {
            return;
        };
        let Some(route) = self.bundle_input_route(input_mount, role) else {
            return;
        };
        publish_bundle_event_handlers(tree, node, lifetime, &events.bundle_routes, Some(route));
    }

    /// Whether a mounted event has a deliverable operation after template forwarding.
    pub fn has_deliverable_event(&self, tree: &UiTree, node: NodeId, event: &EventKind) -> bool {
        tree.authored_handler(node, event)
            .is_some_and(|generation| {
                self.events.get(&(tree.id(), node)).is_some_and(|routes| {
                    routes
                        .bundle_routes
                        .iter()
                        .any(|(id, route)| *id == generation && route.delivers())
                })
            })
    }

    /// Compatibility adapter for callers that inspect the Core action queue.
    /// Confirmations are delivered after publication and approved for the next publication.
    /// Prefer [`Self::publish_frame`].
    pub fn resolve_authored_events(
        &mut self,
        tree: &mut UiTree,
        mut confirm: impl FnMut(&AuthoredEvent, ActionId, &str) -> bool,
    ) {
        let Ok(batch) = self.publish_frame(tree, []) else {
            return;
        };
        for request in batch.confirmations {
            let accepted = request
                .actions()
                .iter()
                .all(|(action, prompt)| confirm(request.event(), *action, prompt));
            self.resolve_confirmation(tree, request, accepted);
        }
        tree.resolve_action_queue_with_provenance(|tree, actions, stamps| {
            let mut queued_actions = Vec::with_capacity(batch.actions.len() + actions.len());
            let mut queued_stamps = SmallVec::new();
            for resolved in batch.actions {
                if resolved.edit_phase() == Some(EditPhase::Begin)
                    && let Some(tx) = resolved.tx()
                {
                    self.published_begins.remove(&(tree.id(), tx));
                }
                if let Some(mut stamp) = resolved.stamp {
                    stamp.offset = queued_actions.len();
                    queued_stamps.push(stamp);
                }
                queued_actions.push(resolved.action);
            }
            queued_stamps.extend(stamps.into_iter().map(|mut stamp| {
                stamp.offset += queued_actions.len();
                stamp
            }));
            queued_actions.extend(actions);
            (queued_actions, queued_stamps)
        });
    }

    pub(crate) fn stage_frame_actions(&mut self, tree: &UiTree, refresh: bool) -> StagedActions {
        let (events, stamps) = tree.queued_authored_input();
        let actions = tree.pending_actions();
        self.resolve_queued(tree, events, actions, stamps, refresh)
    }

    /// Queues an approved request for the next publication. Its original route, occupants and
    /// confirmation requirements are checked again against that publication's inputs.
    pub fn approve_confirmation(&mut self, tree: &UiTree, request: ConfirmationRequest) -> bool {
        self.resolve_confirmation(tree, request, true)
    }

    /// Records a host confirmation decision for the next atomic publication.
    pub fn resolve_confirmation(
        &mut self,
        tree: &UiTree,
        request: ConfirmationRequest,
        accepted: bool,
    ) -> bool {
        if !request.event.input_is_current(tree)
            || self.confirmation_decisions.iter().any(|(pending, _)| {
                pending.event.source_occupant() == request.event.source_occupant()
                    && pending.event.tx == request.event.tx
                    && pending.event.handler == request.event.handler
            })
        {
            return false;
        }
        self.confirmation_decisions.push((request, accepted));
        true
    }

    pub(crate) fn finish_frame_actions(
        &mut self,
        tree: &mut UiTree,
        mut staged: StagedActions,
    ) -> (
        Vec<PublishedAction>,
        Vec<ConfirmationRequest>,
        Vec<crate::frame::EditSettlement>,
    ) {
        use crate::frame::SettlementOutcome::Retired;
        staged.retire_settlements(tree);
        self.accept_event_effects(tree, &staged);
        self.confirmation_decisions
            .retain(|(request, _)| request.event.source_occupant().tree != tree.id());
        let mut stale = FxHashSet::default();
        for action in &staged.actions {
            if action.edit_phase() != Some(EditPhase::Cancel)
                && !action.is_live(tree)
                && let Some(tx) = action.tx()
            {
                stale.insert(tx);
            }
        }
        let input_stamps = tree.queued_authored_input().1;
        let phase_b_cancels: SmallVec<[_; 4]> = tree
            .pending_actions()
            .iter()
            .enumerate()
            .filter_map(|(offset, action)| {
                let UiAction::SetPath {
                    tx,
                    phase: EditPhase::Cancel,
                    ..
                } = action
                else {
                    return None;
                };
                self.published_begins
                    .contains_key(&(tree.id(), *tx))
                    .then(|| {
                        let stamp = input_stamps
                            .binary_search_by_key(&offset, |stamp| stamp.offset)
                            .ok()
                            .map(|index| input_stamps[index].clone());
                        PublishedAction::new(tree, action.clone(), stamp)
                    })
            })
            .collect();
        let cancelled_in_phase_b = |tx| phase_b_cancels.iter().any(|item| item.tx() == Some(tx));
        if !phase_b_cancels.is_empty() {
            tree.retain_actions(|action| {
                !matches!(action, UiAction::SetPath {
                tx, phase: EditPhase::Cancel, ..
            } if cancelled_in_phase_b(*tx))
            });
        }
        let rejected = |tx| {
            staged.settlements.iter().any(|receipt| {
                receipt.tx == tx
                    && !matches!(
                        receipt.outcome,
                        crate::frame::SettlementOutcome::Applied { .. }
                    )
            })
        };
        let mut actions = Vec::new();
        let mut cancelled = FxHashSet::default();
        self.published_begins.retain(|&(id, tx), begins| {
            if id != tree.id() {
                return true;
            }
            if stale.contains(&tx) || begins.iter().any(|action| !action.is_live(tree)) {
                stale.insert(tx);
            }
            if stale.contains(&tx) || cancelled_in_phase_b(tx) || rejected(tx) {
                cancelled.insert(tx);
                actions.extend(begins.drain(..).map(|begin| {
                    let terminal = staged
                        .actions
                        .iter()
                        .chain(&phase_b_cancels)
                        .find(|action| action.cancels(&begin));
                    begin.cancel_with(terminal)
                }));
                return false;
            }
            true
        });
        let mut terminals = SmallVec::<[_; 4]>::new();
        for action in staged.actions {
            if !action.is_deliverable_in(tree)
                || action.tx().is_some_and(|tx| {
                    cancelled.contains(&tx)
                        || action.edit_phase() != Some(EditPhase::Cancel)
                            && (stale.contains(&tx) || rejected(tx))
                })
            {
                continue;
            }
            if let Some(tx) = action.tx() {
                match action.edit_phase() {
                    Some(EditPhase::Begin) => self
                        .published_begins
                        .entry((tree.id(), tx))
                        .or_default()
                        .push(action.clone()),
                    Some(EditPhase::Commit | EditPhase::Cancel) => terminals.push(tx),
                    _ => {}
                }
            }
            actions.push(action);
        }
        for tx in terminals {
            self.published_begins.remove(&(tree.id(), tx));
        }
        let confirmations = staged
            .confirmations
            .into_iter()
            .filter(|request| request.event.input_is_current(tree))
            .collect();
        let mut settlements = staged.settlements;
        for settlement in &mut settlements {
            if !settlement.occupant.is_live_in(tree) || stale.contains(&settlement.tx) {
                settlement.outcome = Retired;
            }
        }
        (actions, confirmations, settlements)
    }

    fn accept_event_effects(&mut self, tree: &UiTree, staged: &StagedActions) {
        for (permit, tx, stamp, route) in &staged.submits {
            if route.occupants_are_current(tree) {
                permit.accept(*tx, *stamp);
            }
        }
        for &(key, epoch) in &staged.retired {
            if self
                .events
                .get(&key)
                .is_some_and(|routes| routes.retired_epoch == Some(epoch))
            {
                self.events.remove(&key);
            }
        }
    }

    fn resolve_queued(
        &mut self,
        tree: &UiTree,
        events: &[(usize, AuthoredEvent)],
        actions: &[UiAction],
        stamps: &[AuthoredActionStamp],
        refresh: bool,
    ) -> StagedActions {
        let mut staged = StagedActions::default();
        let (action_end, event_end) = if refresh {
            let Some(last) = stamps
                .iter()
                .rfind(|stamp| Self::is_mounted_local_proposal(stamp))
            else {
                return staged;
            };
            let end = last.offset + 1;
            (end, events.partition_point(|(offset, _)| *offset < end))
        } else {
            (actions.len(), events.len())
        };
        staged.consumed = (action_end, event_end);
        let groups = local_edit_groups(actions, stamps);
        let approved = if !refresh {
            self.confirmation_decisions
                .iter()
                .filter(|(request, _)| request.event.source_occupant().tree == tree.id())
                .cloned()
                .collect::<SmallVec<[_; 2]>>()
        } else {
            SmallVec::new()
        };
        for (request, accepted) in approved {
            if accepted {
                self.resolve_event(tree, &request.event, Some(&request), &mut staged);
            } else if let Some(edit) = request.event.edit_proposal()
                && edit.phase == EditPhase::Commit
            {
                staged.push_settlement(
                    EditSettlement {
                        tx: edit.tx,
                        occupant: request.event.source_occupant(),
                        outcome: SettlementOutcome::Rejected,
                    },
                    Some(&request.event.publication_stamp(0)),
                );
            }
        }
        let mut stamps = stamps.iter().peekable();
        let mut ordinary = actions[..action_end]
            .iter()
            .enumerate()
            .map(|(offset, action)| {
                let stamp = stamps.next_if(|stamp| stamp.offset == offset);
                (offset, action, stamp)
            })
            .peekable();
        for (offset, event) in &events[..event_end] {
            while let Some((_, action, stamp)) = ordinary.next_if(|(index, _, _)| index < offset) {
                self.resolve_ordinary_action(tree, (action, stamp), &groups, &mut staged);
            }
            self.resolve_event(tree, event, None, &mut staged);
        }
        for (_, action, stamp) in ordinary {
            self.resolve_ordinary_action(tree, (action, stamp), &groups, &mut staged);
        }
        staged
    }

    fn resolve_ordinary_action(
        &mut self,
        tree: &UiTree,
        (action, stamp): (&UiAction, Option<&AuthoredActionStamp>),
        groups: &FxHashMap<TransactionId, LocalEditGroup<'_>>,
        staged: &mut StagedActions,
    ) {
        if let Some(stamp) = stamp.filter(|stamp| Self::is_mounted_local_proposal(stamp))
            && let Some(group) = stamp.tx.and_then(|tx| groups.get(&tx))
        {
            if group
                .proposals
                .last()
                .is_some_and(|(_, last)| last.offset == stamp.offset)
            {
                // Authored handlers between members see the pre-edit selection.
                self.resolve_local_edit_group(tree, group, staged);
            }
            return;
        }
        self.resolve_action(tree, action.clone(), stamp.cloned(), staged);
    }

    fn resolve_local_edit_group(
        &mut self,
        tree: &UiTree,
        group: &LocalEditGroup<'_>,
        staged: &mut StagedActions,
    ) {
        use EditPhase::{Begin, Cancel, Commit, Live};
        use SettlementOutcome::{Applied, Rejected, Retired, Superseded};
        let actions: SmallVec<[_; 4]> = group
            .proposals
            .iter()
            .map(|&(action, stamp)| PublishedAction::new(tree, action.clone(), Some(stamp.clone())))
            .collect();
        let outcomes = if group.cancelled_peer || actions.iter().any(|action| !action.is_live(tree))
        {
            Err(Retired)
        } else {
            self.with_local_edit_checkpoint(|store| {
                let mut outcomes = SmallVec::<[_; 2]>::new();
                // Acquire both leases against the pre-edit values before either Commit.
                for phase in [Begin, Live, Commit] {
                    for action in actions
                        .iter()
                        .filter(|action| action.edit_phase() == Some(phase))
                    {
                        let (forwarded, outcome) = store.route_publication_action(
                            tree,
                            action,
                            action.stamp.as_ref().and_then(|stamp| stamp.edit.as_ref()),
                        );
                        if forwarded.is_some() {
                            return Err(Rejected);
                        }
                        match (phase, outcome) {
                            (_, Some(failure @ (Rejected | Retired | Superseded))) => {
                                return Err(failure);
                            }
                            (Commit, Some(applied @ Applied { .. })) => outcomes.push(applied),
                            (Commit, None) => return Err(Rejected),
                            _ => {}
                        }
                    }
                }
                Ok(outcomes)
            })
        };
        let mut applied = outcomes.as_deref().unwrap_or_default().iter().copied();
        for mut action in actions
            .into_iter()
            .filter(|action| matches!(action.edit_phase(), Some(Commit | Cancel)))
        {
            let (Some(tx), Some(occupant)) = (action.tx(), action.occupant) else {
                continue;
            };
            let stamp = action.stamp.take();
            let outcome = match &outcomes {
                Ok(_) => applied.next().unwrap_or(Rejected),
                Err(outcome) => {
                    // A Begin can predate this queue. Release only this member's own lease.
                    self.route_publication_action(
                        tree,
                        &action.cancel(),
                        stamp.as_ref().and_then(|stamp| stamp.edit.as_ref()),
                    );
                    *outcome
                }
            };
            staged.push_settlement(
                EditSettlement {
                    tx,
                    occupant,
                    outcome,
                },
                stamp.as_ref(),
            );
        }
    }

    fn resolve_action(
        &mut self,
        tree: &UiTree,
        action: UiAction,
        stamp: Option<AuthoredActionStamp>,
        staged: &mut StagedActions,
    ) {
        let mut action = PublishedAction::new(tree, action, stamp);
        if let UiAction::SetPath { path, .. } = &action.action
            && action.writer.is_none_or(|writer| {
                matches!(writer, fret_core::WriterAuthority::ControlledRequest)
            })
        {
            action.writer = Some(self.writer_authority(*path));
        }
        if let UiAction::SetPath {
            phase,
            path,
            tx,
            mode,
            reason,
            ..
        } = &action.action
        {
            let valid_cancel = *phase == EditPhase::Cancel;
            if !valid_cancel && !action.is_live(tree) {
                return;
            }
            let (routed, outcome) = self.route_publication_action(
                tree,
                &action,
                action.stamp.as_ref().and_then(|stamp| stamp.edit.as_ref()),
            );
            if let (Some(tx), Some(occupant)) = (action.tx(), action.occupant) {
                let cancelled = valid_cancel
                    && tree
                        .pending_text_proposal(occupant.node, tx, None)
                        .is_some();
                if let Some(outcome) =
                    outcome.or_else(|| cancelled.then_some(SettlementOutcome::Retired))
                {
                    let settlement = EditSettlement {
                        tx,
                        occupant,
                        outcome,
                    };
                    self.stage_text_write(tree, *path, settlement);
                    staged.push_settlement(settlement, action.stamp.as_ref());
                }
            }
            let Some(routed) = routed else {
                return;
            };
            // Native edits may have no authored event stamp. Preserve the original
            // operation when a record or vector lens routes it to its root.
            if action.edit.is_none()
                && matches!(&routed, UiAction::SetPath { path: root, .. } if root != path)
                && (matches!(action.writer, Some(fret_core::WriterAuthority::HostPath(bound) | fret_core::WriterAuthority::ProjectedHostPath { local: bound, .. }) if bound == *path)
                    || action
                        .text_proposal()
                        .is_some_and(|edit| edit.tx() == *tx && edit.path() == *path))
            {
                action.edit = Some(AuthoredEdit {
                    mode: mode.clone(),
                    phase: *phase,
                    reason: *reason,
                    tx: *tx,
                });
            }
            action.action = routed;
        }
        staged.actions.push(action);
    }

    pub(crate) fn is_mounted_local_proposal(stamp: &AuthoredActionStamp) -> bool {
        stamp.edit.as_ref().is_some_and(|edit| {
            matches!(
                edit.writer,
                Some(fret_core::WriterAuthority::MountedLocalPath(_))
            )
        })
    }

    fn resolve_event(
        &mut self,
        tree: &UiTree,
        event: &AuthoredEvent,
        approved: Option<&ConfirmationRequest>,
        staged: &mut StagedActions,
    ) {
        let key = (tree.id(), event.source);
        let Some(routes) = self.events.get(&key) else {
            return;
        };
        let live = event.source_occupant().is_live_in(tree);
        let current = match event.transition_epoch {
            Some(epoch) if routes.retired_epoch == Some(epoch) => {
                staged.retired.push((key, epoch));
                true
            }
            Some(epoch) => live && tree.transition_epoch(event.source) == Some(epoch),
            None => live,
        };
        let edit = event.edit_proposal();
        if !current || !event.input_is_current(tree) {
            if let Some(edit) = edit.filter(|edit| edit.phase == EditPhase::Commit) {
                staged.push_settlement(
                    EditSettlement {
                        tx: edit.tx,
                        occupant: event.source_occupant(),
                        outcome: SettlementOutcome::Retired,
                    },
                    None,
                );
            }
            return;
        }
        if let Some(EditReceiptDependency { occupant, tx }) = event.edit_dependency() {
            let outcome = staged
                .settlements
                .iter()
                .rev()
                .find(|receipt| (receipt.occupant, receipt.tx) == (occupant, tx))
                .copied()
                .or_else(|| self.edit_settlement_for(occupant, tx));
            if !outcome
                .is_some_and(|receipt| matches!(receipt.outcome, SettlementOutcome::Applied { .. }))
            {
                return;
            }
        }
        let mount = routes.mount;
        let Some(route) = routes
            .bundle_routes
            .iter()
            .find_map(|(id, route)| (*id == event.handler).then(|| Arc::clone(route)))
        else {
            return;
        };
        let prepared = route
            .prepare(tree, self, event)
            .map(|(locals, actions, faults)| {
                let confirmations = self.bundle_action_confirmations(mount, &actions);
                Prepared {
                    locals,
                    actions,
                    confirmations,
                    faults,
                }
            });
        let first_action = staged.actions.len();
        let first_settlement = staged.settlements.len();
        let mut readback = None;
        if let Some(prepared) = prepared {
            if !prepared.confirmations.is_empty()
                && approved.is_none_or(|request| request.actions != prepared.confirmations)
            {
                staged.confirmations.push(ConfirmationRequest {
                    event: event.clone(),
                    actions: prepared.confirmations,
                });
                return;
            }
            staged.faults.extend(prepared.faults);
            // Continuous request events can expose their typed intent, but only Commit settles
            // the handler's UI-local state.
            if edit.is_none_or(|edit| edit.phase == EditPhase::Commit) {
                let changed_readback =
                    edit.and_then(|edit| edit.readback_prop)
                        .is_some_and(|prop| {
                            route.changes_request_readback(self, &prepared.locals, event, prop)
                        });
                readback = self
                    .publish_staged_write_revisions(prepared.locals)
                    .filter(|_| changed_readback);
            }
            for action in prepared.actions {
                if live
                    && event.transition_epoch.is_none()
                    && matches!(action, UiAction::Trigger { .. })
                {
                    let stamp = event.publication_stamp(0);
                    for permit in self.events[&key]
                        .submit_permits
                        .iter()
                        .filter_map(Weak::upgrade)
                    {
                        if let Some(submit) =
                            permit.stamp_event(tree, self, event.handler, event.source)
                        {
                            staged
                                .submits
                                .push((permit, event.tx, submit, stamp.clone()));
                        }
                    }
                }
                self.resolve_action(tree, action, Some(event.publication_stamp(0)), staged);
            }
        }
        if edit.is_some_and(|edit| edit.phase == EditPhase::Commit)
            && first_settlement == staged.settlements.len()
            && (readback.is_some() || first_action == staged.actions.len())
        {
            use crate::frame::SettlementOutcome::{Applied, Rejected};
            staged.push_settlement(
                EditSettlement {
                    tx: event.tx,
                    occupant: event.source_occupant(),
                    outcome: readback.map_or(Rejected, |revision| Applied { revision }),
                },
                Some(&event.publication_stamp(0)),
            );
        }
    }

    pub(super) fn register_submit(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        permit: &Arc<SubmitPermit>,
    ) -> Result<(), SubmitReceiptError> {
        let routes = self
            .events
            .get_mut(&(tree.id(), node))
            .ok_or(SubmitReceiptError::Expired)?;
        routes
            .submit_permits
            .retain(|permit| permit.strong_count() != 0);
        if routes.submit_permits.len() >= 32 {
            return Err(SubmitReceiptError::Capacity);
        }
        routes.submit_permits.push(Arc::downgrade(permit));
        Ok(())
    }
}

struct Prepared {
    locals: StagedWrites,
    actions: SmallVec<[UiAction; 4]>,
    confirmations: SmallVec<[(ActionId, smol_str::SmolStr); 2]>,
    faults: SmallVec<[FrameDiagnosticRecord; 1]>,
}
