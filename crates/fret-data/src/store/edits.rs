//! Local controller edits and settlement.

use super::*;
use crate::frame::EditSettlement;
use fret_core::TextSettlementStatus;

pub(super) type LocalAddress = (PathId, Option<VectorChannel>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct LocalEditOwner {
    pub(super) tree: TreeId,
    source: NodeId,
    seat: SeatId,
    tx: TransactionId,
}

#[derive(Clone)]
pub(super) struct LocalEdit {
    pub(super) owner: LocalEditOwner,
    occupant: Option<OccupantId>,
    baseline: UiValue,
    version_path: PathId,
    revision: u64,
    current: UiValue,
}

impl LocalEdit {
    fn cancel_text(&self, tree: &mut UiTree) {
        if let Some(occupant) = self.occupant.filter(|id| id.is_live_in(tree)) {
            let pending = tree
                .pending_text_proposal(occupant.node(), self.owner.tx, Some(EditPhase::Live))
                .or_else(|| {
                    tree.pending_text_proposal(
                        occupant.node(),
                        self.owner.tx,
                        Some(EditPhase::Begin),
                    )
                });
            if let Some(pending) = pending {
                tree.settle_text_edit(pending.receipt(occupant, TextSettlementStatus::Cancelled));
            }
        }
    }
}

impl DataStore {
    /// Applies a host answer to the native editor that emitted the action. The host owns
    /// the write itself and supplies the resulting revision even for an equal value.
    pub fn acknowledge_text_edit(
        &mut self,
        tree: &mut UiTree,
        action: &UiAction,
        outcome: crate::WriteReceipt,
    ) -> bool {
        if !matches!(
            action,
            UiAction::SetPath {
                phase: EditPhase::Commit | EditPhase::Cancel,
                ..
            }
        ) {
            return false;
        }
        self.acknowledge_proposal(tree, action, None, outcome)
    }

    /// Applies a receipt only to the exact proposal captured at publication.
    pub fn acknowledge_published_text_edit(
        &mut self,
        tree: &mut UiTree,
        published: &PublishedAction,
        outcome: crate::WriteReceipt,
    ) -> bool {
        let Some(pending) = published.text_proposal() else {
            return false;
        };
        if !published.is_live(tree)
            || published.occupant != published.stamp.as_ref().and_then(|s| s.occupant)
        {
            return false;
        }
        self.acknowledge_proposal(tree, &published.action, Some(pending), outcome)
    }

    fn acknowledge_proposal(
        &mut self,
        tree: &mut UiTree,
        action: &UiAction,
        frozen: Option<fret_core::PendingTextEdit>,
        outcome: crate::WriteReceipt,
    ) -> bool {
        let UiAction::SetPath {
            source,
            path,
            tx,
            seat,
            surface,
            phase,
            ..
        } = *action
        else {
            return false;
        };
        if surface.tree() != tree.id() {
            return false;
        }
        let Some(occupant) = tree.occupant_id(source) else {
            return false;
        };
        let Some(pending) = tree.pending_text_proposal(source, tx, Some(phase)) else {
            return false;
        };
        if frozen.is_some_and(|p| p != pending) {
            return false;
        }
        if pending.seat() != tree.seat_stamp(seat)
            || (pending.path() != path && self.row_source_path(pending.path()) != path)
        {
            return false;
        }
        let status = match &outcome {
            _ if phase == EditPhase::Cancel => TextSettlementStatus::Cancelled,
            Ok((_, revision)) => TextSettlementStatus::Applied {
                accepted_rev: self.text_write_revision(pending.path(), *revision),
            },
            Err(_) => TextSettlementStatus::Rejected,
        };
        let mut receipt = pending.receipt(occupant, status);
        if let Ok((UiValue::Str(text), _)) = outcome
            && tree.pending_text_edits(source).next_back() == Some(pending)
            && !tree.secret_text(source)
            && self.privacy(pending.path()) != Some(PathPrivacy::Secret)
        {
            receipt = receipt.with_canonical(text.as_ref());
        }
        if !tree.settle_text_edit(receipt) {
            return false;
        }
        if let TextSettlementStatus::Applied { accepted_rev } = status {
            self.settled_text_writes
                .insert(pending.path(), (accepted_rev, tx));
        }
        true
    }

    fn text_write_revision(&self, path: PathId, writer_revision: u64) -> u64 {
        Self::text_binding_revision(&self.state, path, Some(writer_revision))
            .unwrap_or(writer_revision)
    }

    // Projection can evaluate a bundle before publication commits. Keep the candidate
    // provenance in its existing batch so rejecting admission also rolls it back.
    pub(crate) fn stage_text_write(
        &mut self,
        tree: &UiTree,
        path: PathId,
        settlement: EditSettlement,
    ) {
        if let SettlementOutcome::Applied { revision } = settlement.outcome()
            && tree
                .pending_text_proposal(settlement.occupant().node(), settlement.tx(), None)
                .is_some_and(|edit| edit.path() == path)
        {
            let revision = self.text_write_revision(path, revision);
            if let Some(batch) = &mut self.batch {
                batch.text_writes.insert(path, (revision, settlement.tx()));
            }
        }
    }

    pub(crate) fn pool_defaults(&mut self, token: MountToken) -> Option<PoolDefaults> {
        if self.has_structural_reads(token) {
            return None;
        }
        let mount = self.mounts.get(&token)?;
        let mut defaults = Vec::new();
        let mut secret_resets = Vec::new();
        for &path in &mount.owned_paths {
            if self.origin(path) != Some(Local) || !self.is_writable(path) {
                continue;
            }
            if self.privacy(path) == Some(PathPrivacy::Secret) {
                secret_resets.push(path);
            } else if let Some(value) = self.public_value(path) {
                defaults.push((path, value.clone()));
            }
        }
        defaults.sort_unstable_by_key(|(path, _)| path.0);
        secret_resets.sort_unstable_by_key(|path| path.0);
        self.mounts.get_mut(&token)?.pooled = true;
        Some(PoolDefaults {
            defaults: defaults.into_boxed_slice(),
            secret_resets: secret_resets.into_boxed_slice(),
        })
    }

    pub(crate) fn retire_pooled_edits(
        &mut self,
        tree: &mut UiTree,
        paths: impl IntoIterator<Item = PathId>,
    ) {
        let retired: FxHashSet<_> = paths.into_iter().collect();
        if retired.is_empty() {
            return;
        }
        let state = &self.state;
        let belongs = |path| retired.contains(&state.row_source_path(path));
        self.local_edits.retain(|&(path, _), edit| {
            if !belongs(path) {
                return true;
            }
            edit.cancel_text(tree);
            false
        });
        tree.retire_queued_path_edits(|_, path| belongs(path));
    }

    pub(crate) fn cancel_mount_edits(&mut self, tree: &mut UiTree, owns: impl Fn(NodeId) -> bool) {
        let tree_id = tree.id();
        self.local_edits.retain(|_, edit| {
            if edit.owner.tree != tree_id || !owns(edit.owner.source) {
                return true;
            }
            edit.cancel_text(tree);
            false
        });
        tree.retire_queued_path_edits(|source, _| owns(source));
    }

    pub(crate) fn route_publication_action(
        &mut self,
        tree: &UiTree,
        action: &PublishedAction,
        proposal: Option<&CoreEditProposal>,
    ) -> (Option<UiAction>, Option<SettlementOutcome>) {
        self.route_edit(
            tree.id(),
            action.action.clone(),
            action.writer,
            action.occupant,
            proposal,
        )
    }

    pub(crate) fn retire_local_edit_occupants(&mut self, tree: &mut UiTree) {
        self.local_edits.retain(|_, edit| {
            let keep = edit.owner.tree != tree.id()
                || edit
                    .occupant
                    .is_none_or(|occupant| occupant.is_live_in(tree))
                || tree.pending_actions().iter().any(|action| {
                    matches!(action, UiAction::SetPath {
                        source, seat, tx, phase: EditPhase::Cancel, ..
                    } if (*source, *seat, *tx) == (edit.owner.source, edit.owner.seat, edit.owner.tx))
                });
            if !keep {
                edit.cancel_text(tree);
            }
            keep
        });
    }

    pub(super) fn route_edit(
        &mut self,
        tree: TreeId,
        action: UiAction,
        writer: Option<WriterAuthority>,
        occupant: Option<OccupantId>,
        proposal: Option<&CoreEditProposal>,
    ) -> (Option<UiAction>, Option<SettlementOutcome>) {
        use SettlementOutcome::Rejected;
        let UiAction::SetPath {
            source,
            path,
            mode,
            phase,
            source_kind,
            reason,
            seat,
            surface,
            tx,
            channel,
        } = action
        else {
            return (Some(action), None);
        };
        self.reap_dropped_mounts();
        let selected_writer = writer.unwrap_or_else(|| self.writer_authority(path));
        let (base, selected) = self.canonical_local_address(path, channel);
        let (bound, host) = match selected_writer {
            WriterAuthority::HostPath(bound)
            | WriterAuthority::ProjectedHostPath { local: bound, .. } => (bound, true),
            WriterAuthority::MountedLocalPath(bound) => (bound, false),
            _ => return (None, (phase == EditPhase::Commit).then_some(Rejected)),
        };
        let retiring_host_edit = host
            && phase == EditPhase::Cancel
            && (writer.is_some()
                || self
                    .retiring_projections
                    .get(&tree)
                    .is_some_and(|paths| paths.contains(&bound)));
        if (bound != path && self.canonical_local_address(bound, None) != (base, selected))
            || (!retiring_host_edit
                && (!self.is_writable(path) || self.writer_authority(bound) != selected_writer))
        {
            return (None, (phase == EditPhase::Commit).then_some(Rejected));
        }
        match &mode {
            EditMode::RelativeDelta(operand) | EditMode::ScaleRatio(operand)
                if !operand.is_finite() =>
            {
                return (None, Some(Rejected));
            }
            EditMode::Absolute(value) if phase != EditPhase::Cancel => {
                let limit = self
                    .trees
                    .get(&tree)
                    .and_then(|tree| tree.nodes.get(source))
                    .and_then(|node| node.max_string_bytes);
                let valid = if let Some(channel) = selected {
                    self.public_value(base)
                        .and_then(|vector| channel.merge(vector, value))
                        .is_some_and(|value| self.can_set_value(base, &value))
                } else {
                    self.can_set_value(path, value)
                };
                if limit.is_some_and(|max| !value.strings_fit(max)) || !valid {
                    return (None, (phase == EditPhase::Commit).then_some(Rejected));
                }
            }
            _ => {}
        }
        if host {
            if phase == EditPhase::Commit
                && matches!(selected_writer, WriterAuthority::ProjectedHostPath { .. })
                && proposal
                    .and_then(|proposal| proposal.address_revision())
                    .is_some_and(|revision| self.revision(bound) != Some(revision))
            {
                return (None, Some(SettlementOutcome::Superseded));
            }
            let (base, mode) = if let Some(lens) = self.state.fields(path)
                && selected.is_none()
                && matches!(mode, EditMode::Absolute(_))
                && !matches!(selected_writer, WriterAuthority::ProjectedHostPath { .. })
            {
                let proposal = self
                    .public_value(path)
                    .and_then(|current| mode.apply_to(current))
                    .and_then(|value| {
                        ValueField::replace(
                            &lens.fields,
                            self.public_value(lens.base)?.clone(),
                            value,
                        )
                    })
                    .filter(|value| self.can_set_value(lens.base, value));
                let mode = match proposal {
                    Some(value) => EditMode::Absolute(value),
                    None if phase == EditPhase::Cancel => mode,
                    None => return (None, (phase == EditPhase::Commit).then_some(Rejected)),
                };
                (lens.base, mode)
            } else {
                (base, mode)
            };
            return (
                Some(UiAction::SetPath {
                    source,
                    path: base,
                    mode,
                    phase,
                    source_kind,
                    reason,
                    seat,
                    surface,
                    tx,
                    channel: selected,
                }),
                None,
            );
        }
        let version_path = match selected_writer {
            WriterAuthority::MountedLocalPath(bound) => bound,
            _ => path,
        };
        let owner = LocalEditOwner {
            tree,
            source,
            seat,
            tx,
        };
        (
            None,
            self.route_local_edit(
                (base, selected),
                version_path,
                (owner, occupant),
                phase,
                mode,
                proposal,
            ),
        )
    }

    fn canonical_local_address(
        &self,
        path: PathId,
        channel: Option<VectorChannel>,
    ) -> LocalAddress {
        self.vector_projection(path)
            .map_or((path, channel), |(base, channel)| (base, Some(channel)))
    }

    fn equivalent_local_path(&self, mut left: PathId, mut right: PathId) -> bool {
        while left != right {
            let (Some(l), Some(r)) = (self.state.row(left), self.state.row(right)) else {
                return false;
            };
            if l.key_field != r.key_field || l.key != r.key || l.field != r.field {
                return false;
            }
            (left, right) = (l.list, r.list);
        }
        true
    }

    fn active_local_address(&self, address: LocalAddress) -> Option<LocalAddress> {
        if self.local_edits.contains_key(&address) {
            return Some(address);
        }
        self.local_edits.keys().copied().find(|&(path, channel)| {
            (channel == address.1 || channel.is_none() || address.1.is_none())
                && self.equivalent_local_path(path, address.0)
        })
    }

    pub(super) fn retire_local_path(&mut self, path: PathId) {
        self.local_edits
            .retain(|&(base, _), edit| base != path && edit.version_path != path);
    }

    fn route_local_edit(
        &mut self,
        address: LocalAddress,
        version_path: PathId,
        (owner, occupant): (LocalEditOwner, Option<OccupantId>),
        phase: EditPhase,
        mode: EditMode,
        proposal: Option<&CoreEditProposal>,
    ) -> Option<SettlementOutcome> {
        use SettlementOutcome::*;
        let (path, channel) = address;
        let read = |store: &Self| {
            let base = if channel.is_some() {
                store.public_value(path)?
            } else {
                store.get(path)?
            };
            channel.map_or_else(|| Some(base.clone()), |channel| channel.project(base))
        };
        let current = read(self)?;
        let revision = self.revision(version_path)?;
        let active = self.active_local_address(address);
        let controller = proposal.is_some_and(|proposal| {
            matches!(
                proposal.writer(),
                Some(WriterAuthority::MountedLocalPath(_))
            )
        });
        let capture = proposal.and_then(|proposal| proposal.address_revision());
        if let Some(journal) = &mut self.journal {
            let key = active.unwrap_or(address);
            journal
                .local_edits
                .entry(key)
                .or_insert_with(|| self.local_edits.get(&key).cloned());
        }
        if phase == EditPhase::Begin {
            if active.is_none()
                && capture.is_none_or(|captured| captured == revision)
                && (matches!(mode, EditMode::Absolute(_)) || mode.apply_to(&current).is_some())
            {
                self.local_edits.insert(
                    address,
                    LocalEdit {
                        owner,
                        occupant,
                        baseline: current.clone(),
                        version_path,
                        revision,
                        current,
                    },
                );
            }
            return None;
        }
        let value = if let Some(active) = active {
            let edit = &self.local_edits[&active];
            if edit.owner != owner || active.1 != channel {
                return (phase == EditPhase::Commit).then_some(Superseded);
            }
            let unchanged = edit.current == current
                && (self.revision(edit.version_path) == Some(edit.revision)
                    || channel.is_some() && self.vector_projection(edit.version_path).is_none());
            let value = if unchanged {
                match (phase, mode) {
                    (EditPhase::Cancel, _) if !controller => Some(edit.baseline.clone()),
                    (EditPhase::Cancel, _) | (EditPhase::Live, _) if controller => None,
                    (_, EditMode::Absolute(value)) => Some(value),
                    (_, mode) => mode.apply_to(&edit.baseline),
                }
            } else {
                None
            };
            if phase != EditPhase::Live {
                self.local_edits.remove(&active);
            }
            value
        } else if !controller && phase != EditPhase::Cancel {
            match mode {
                EditMode::Absolute(value) => Some(value),
                _ => None,
            }
        } else {
            None
        };
        let Some(value) = value else {
            return (phase == EditPhase::Commit).then_some(Superseded);
        };
        let merged = channel.map_or_else(
            || Some(value.clone()),
            |channel| channel.merge(self.public_value(path)?, &value),
        )?;
        if !self.can_set_value(path, &merged) {
            return (phase == EditPhase::Commit).then_some(Rejected);
        }
        let changed = self.set_from(
            path,
            merged.clone(),
            Some((WriteSource::Local, Some(owner.tx))),
        );
        let settled = changed
            || if channel.is_some() {
                self.public_value(path) == Some(&merged)
            } else {
                self.get(path) == Some(&merged)
            };
        if let Some(active) = active
            && let (Some(current), Some(revision)) = (read(self), self.revision(version_path))
            && let Some(edit) = self.local_edits.get_mut(&active)
        {
            edit.current = current;
            edit.revision = revision;
        }
        (phase == EditPhase::Commit).then(|| {
            if settled {
                Applied {
                    revision: self.revision(path).unwrap_or(revision),
                }
            } else {
                Rejected
            }
        })
    }

    /// Checks writer ownership before a controller updates individual leaves.
    /// Retain exclusive store access through the updates.
    pub fn can_commit_local(&mut self, path: PathId) -> bool {
        self.reap_dropped_mounts();
        self.origin(path) == Some(PathOrigin::Local)
            && self.is_writable(path)
            && self
                .active_local_address(self.canonical_local_address(path, None))
                .is_none()
    }

    /// Commits a controller edit to a UI-local path as a single store operation.
    /// The receipt is also returned for a valid identical-value write.
    pub fn commit_local_value(&mut self, path: PathId, value: UiValue) -> Option<u64> {
        if !self.can_commit_local(path) || !self.can_set_value(path, &value) {
            return None;
        }
        let changed = self.set(path, value.clone());
        if changed || self.get(path) == Some(&value) {
            self.revision(self.vector_projection(path).map_or(path, |(base, _)| base))
        } else {
            None
        }
    }
}
