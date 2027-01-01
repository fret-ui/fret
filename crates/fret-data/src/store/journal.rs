//! Atomic publication, rollback checkpoints, and staged writes.

use super::projections::refresh_row_indices;
use super::*;

#[derive(Debug, Default, Clone)]
pub(crate) struct StagedWrites(pub(super) FxHashMap<PathId, UiValue>);

impl StagedWrites {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn get(&self, path: PathId) -> Option<&UiValue> {
        self.0.get(&path)
    }
}
pub(super) type TouchedPaths = FxHashMap<PathId, (PathState, SavedValue)>;

pub(super) struct Journal {
    pub(super) mount: MountToken,
    paths: usize,
    temporary_cursor: u32,
    pub(super) added: SmallVec<[PathId; 4]>,
    actions: usize,
    pub(super) touched: TouchedPaths,
    pub(super) topology: Option<(Topology, RankedWork)>,
    pub(super) attributions: AttributionUndo,
    environment: Environment,
    pub(super) projected: FxHashSet<PathId>,
    pub(super) input_registered: bool,
    pub(super) surfaces: SmallVec<[(TreeId, NodeId); 1]>,
    pub(super) surface_updates: SmallVec<[((TreeId, NodeId), PublishedSurfaceEnvironment); 1]>,
    pub(super) local_edits: FxHashMap<LocalAddress, Option<LocalEdit>>,
    bundle_changes: FxHashSet<PathId>,
    pub(super) fallback_claims: SmallVec<[PathId; 2]>,
    pub(super) public_writes: SmallVec<[(PathId, PublicWriteKind); 4]>,
    value_revision: u64,
    privacy_generation: u64,
    evaluation_faults: EvaluationFaultCounts,
}

pub(super) struct PublicationBatch {
    pub(super) id: PublishBatchId,
    pub(super) stage: PublicationStage,
    pub(super) inputs_committed: bool,
    pub(super) new_mounts: FxHashSet<MountToken>,
    checkpoints: Vec<Journal>,
    pub(super) text_writes: FxHashMap<PathId, (u64, TransactionId)>,
    pub(super) notifications: MountNotifications,
    pub(super) changed_at: FxHashMap<PathId, u64>,
    pub(super) revision: u64,
    pub(super) gpu: FxHashMap<MountToken, (NodeId, GpuAdmissionBudget)>,
    overlays: FxHashMap<(TreeId, NodeId), OverlayReservation>,
    joint_resources: bool,
    row_themes: FxHashMap<TreeId, RowThemeReservations>,
    row_owners: Vec<(OccupantId, Option<(NodeId, MountToken)>)>,
    row_publication_error: Option<crate::BlueprintError>,
    pub(super) action_projections: FxHashSet<PathId>,
    pub(super) closing_layers: SmallVec<[NodeId; 4]>,
}

#[derive(Default)]
struct OverlayReservation {
    openings: usize,
    released: FxHashMap<NodeId, OverlayRelease>,
}

#[derive(Default)]
struct RowThemeReservations {
    count: usize,
    containers: SmallVec<[NodeId; 2]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayRelease {
    Remove,
    Close,
}

impl PublicationBatch {
    pub(super) fn defers_notifications(&self) -> bool {
        self.stage == PublicationStage::PhaseBAtomicPublish && !self.inputs_committed
    }
}

impl Default for PublicationBatch {
    fn default() -> Self {
        Self {
            id: PublishBatchId(0),
            stage: PublicationStage::PhaseAStaging,
            inputs_committed: false,
            new_mounts: FxHashSet::default(),
            checkpoints: Vec::new(),
            text_writes: FxHashMap::default(),
            notifications: FxHashMap::default(),
            changed_at: FxHashMap::default(),
            revision: 0,
            gpu: FxHashMap::default(),
            overlays: FxHashMap::default(),
            joint_resources: false,
            row_themes: FxHashMap::default(),
            row_owners: Vec::new(),
            row_publication_error: None,
            action_projections: FxHashSet::default(),
            closing_layers: SmallVec::new(),
        }
    }
}

impl std::ops::Deref for Publication<'_> {
    type Target = DataStore;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl std::ops::DerefMut for Publication<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        self.0.discard_publication();
    }
}

pub(crate) type MountNotifications = FxHashMap<PathId, (UiValue, bool)>;

impl DataStore {
    /// The current atomic publication guard, if any. An idle store can accept the next batch.
    pub fn publication_stage(&self) -> Option<(PublishBatchId, PublicationStage)> {
        self.batch.as_ref().map(|batch| (batch.id, batch.stage))
    }

    pub(crate) fn begin_publication(&mut self) -> Checked<Publication<'_>> {
        if self.batch.is_some() {
            return Err(ValidationIssue::new(
                crate::sandbox::ValidationKind::Blueprint,
                SourceSpan::default(),
                "nested frame publication".into(),
            ));
        }
        self.reap_dropped_mounts();
        self.sync_fallback();
        let mut batch = mem::take(&mut self.batch_buffer);
        batch.id = PublishBatchId(next_id());
        batch.stage = PublicationStage::PhaseAStaging;
        batch.inputs_committed = false;
        self.batch = Some(batch);
        Ok(Publication(self))
    }

    pub(crate) fn admit_overlay_growth(
        &mut self,
        tree: &UiTree,
        container: NodeId,
        openings: usize,
        retiring: impl Iterator<Item = NodeId> + Clone,
        closing: &[NodeId],
    ) -> Result<(), fret_core::TreeError> {
        if openings == 0 && retiring.clone().next().is_none() && closing.is_empty() {
            return Ok(());
        }
        self.admit_overlay_changes(tree, container, openings, |layer| {
            let removed = std::iter::successors(Some(layer), |&node| tree.parent(node))
                .any(|node| retiring.clone().any(|root| root == node))
                .then_some(OverlayRelease::Remove);
            removed.or_else(|| closing.contains(&layer).then_some(OverlayRelease::Close))
        })
    }

    pub(crate) fn admit_overlay_changes(
        &mut self,
        tree: &UiTree,
        container: NodeId,
        openings: usize,
        release: impl Fn(NodeId) -> Option<OverlayRelease>,
    ) -> Result<(), fret_core::TreeError> {
        use fret_core::behaviors::ScopeKind;
        use std::iter::successors;

        let mut lineage = successors(Some(container), |&node| tree.parent(node));
        let scopes = tree.scope_tree();
        let Some(mount) = lineage
            .clone()
            .find(|&node| scopes.scope_for(node, ScopeKind::Mount).is_some())
            .or_else(|| {
                let layer = lineage.find(|&node| tree.layers().is_layer_root(node))?;
                scopes.presentation_scope(layer)?.mount_scope
            })
        else {
            return Ok(());
        };
        if openings != 0 && !tree.interaction_mount_live(container) {
            return Err(fret_core::TreeError::MountRetired);
        }
        let released: SmallVec<[_; 4]> = tree
            .layers()
            .paint_order()
            .filter_map(|layer| {
                let release = release(layer.root)?;
                let scope = scopes.presentation_scope(layer.root)?.mount_scope?;
                Some(((tree.id(), scope), layer.root, release))
            })
            .collect();
        let key = (tree.id(), mount);
        if !self
            .batch
            .as_ref()
            .is_some_and(|batch| batch.joint_resources)
        {
            let reservation = self
                .batch
                .as_ref()
                .and_then(|batch| batch.overlays.get(&key));
            let releases = released
                .iter()
                .filter(|(scope, node, _)| {
                    *scope == key
                        && reservation.is_none_or(|reserved| !reserved.released.contains_key(node))
                })
                .count();
            let (other_openings, other_releases) = reservation.map_or((0, 0), |reserved| {
                (reserved.openings, reserved.released.len())
            });
            let growth = openings
                .saturating_add(other_openings)
                .saturating_sub(releases + other_releases);
            if growth != 0 {
                tree.check_mount_overlay_growth(mount, growth)?;
            }
        }
        if let Some(batch) = &mut self.batch {
            if openings != 0 {
                let reservation = batch.overlays.entry(key).or_default();
                reservation.openings = reservation.openings.saturating_add(openings);
            }
            for (scope, layer, release) in released {
                let entry = batch
                    .overlays
                    .entry(scope)
                    .or_default()
                    .released
                    .entry(layer);
                match release {
                    OverlayRelease::Remove => {
                        entry.insert_entry(release);
                    }
                    OverlayRelease::Close => {
                        entry.or_insert(release);
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn admit_joint_resources(&mut self) {
        if let Some(batch) = &mut self.batch {
            batch.joint_resources = true;
        }
    }

    pub(crate) fn validate_overlay_reservations(
        &self,
        tree: &UiTree,
    ) -> Result<(), fret_core::TreeError> {
        let batch = self
            .batch
            .as_ref()
            .ok_or(fret_core::TreeError::MountRetired)?;
        for (&(tree_id, scope), reservation) in &batch.overlays {
            let growth = reservation
                .openings
                .saturating_sub(reservation.released.len());
            if tree_id == tree.id() && growth != 0 {
                tree.check_mount_overlay_growth(scope, growth)?;
            }
        }
        Ok(())
    }

    pub(crate) fn release_reserved_overlays(&self, tree: &mut UiTree) {
        let Some(batch) = &self.batch else { return };
        if batch.overlays.is_empty() {
            return;
        }
        let layers: SmallVec<[_; 4]> = tree
            .layers()
            .paint_order()
            .rev()
            .filter_map(|layer| {
                let mount = tree
                    .scope_tree()
                    .presentation_scope(layer.root)?
                    .mount_scope?;
                let release = *batch
                    .overlays
                    .get(&(tree.id(), mount))?
                    .released
                    .get(&layer.root)?;
                Some((layer.root, release))
            })
            .collect();
        for (node, release) in layers {
            match release {
                OverlayRelease::Remove => {
                    tree.close_layer_for_removal(node);
                }
                OverlayRelease::Close => {
                    let _ = tree.retire_layer(node);
                }
            }
        }
    }

    pub(crate) fn admit_row_theme_growth(
        &mut self,
        tree: &mut UiTree,
        container: NodeId,
        count: usize,
    ) -> Result<(), crate::BlueprintError> {
        if count == 0 {
            return Ok(());
        }
        let batch = self.batch.as_mut().ok_or_else(|| {
            crate::BlueprintError::new(SourceSpan::default(), "row publication is no longer live")
        })?;
        let reservation = batch.row_themes.entry(tree.id()).or_default();
        let total = reservation.count.saturating_add(count);
        if !batch.joint_resources {
            if tree.is_exiting_snapshot(container) {
                return Err(crate::BlueprintError::new(
                    SourceSpan::default(),
                    "theme anchor is inside an exiting snapshot",
                ));
            }
            if !tree.reserve_theme_scope_replacement(total, |_| false) {
                return Err(crate::BlueprintError::new(
                    SourceSpan::default(),
                    "row theme scope capacity exceeded",
                ));
            }
        }
        reservation.count = total;
        reservation.containers.push(container);
        Ok(())
    }

    pub(crate) fn row_theme_reservations(&self, tree: TreeId) -> (usize, &[NodeId]) {
        self.batch
            .as_ref()
            .and_then(|batch| batch.row_themes.get(&tree))
            .map_or((0, &[]), |rows| (rows.count, rows.containers.as_slice()))
    }

    pub(crate) fn stage_row_owners(
        &mut self,
        anchor: OccupantId,
        rows: impl IntoIterator<Item = (OccupantId, MountToken)>,
    ) {
        if let Some(batch) = &mut self.batch {
            batch.row_owners.push((anchor, None));
            batch.row_owners.extend(
                rows.into_iter()
                    .map(|(row, token)| (row, Some((anchor.node(), token)))),
            );
        }
    }

    pub(crate) fn validate_row_owners(&self, tree: &UiTree) -> Checked<()> {
        let Some(batch) = &self.batch else {
            return Ok(());
        };
        if batch.row_owners.iter().any(|(occupant, attachment)| {
            occupant.tree() == tree.id()
                && (!occupant.is_live_in(tree)
                    || attachment.is_some_and(|(parent, token)| {
                        tree.parent(occupant.node()) != Some(parent)
                            || self.mount_changes(token).is_none()
                    }))
        }) {
            return Err(crate::BlueprintError::new(
                SourceSpan::default(),
                crate::patch::VirtualRowPoolError::Detached.to_string(),
            )
            .into());
        }
        Ok(())
    }

    pub(crate) fn record_row_publication_error(&mut self, error: crate::BlueprintError) {
        if let Some(batch) = &mut self.batch {
            batch.row_publication_error.get_or_insert(error);
        }
    }

    pub(crate) fn take_row_publication_error(&mut self) -> Checked<()> {
        match self
            .batch
            .as_mut()
            .and_then(|batch| batch.row_publication_error.take())
        {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    }

    pub(crate) fn start_projection(&mut self, closing_layers: impl IntoIterator<Item = NodeId>) {
        if let Some(batch) = &mut self.batch {
            batch.stage = PublicationStage::PhaseBAtomicPublish;
            batch.closing_layers.extend(closing_layers);
        }
    }

    pub(crate) fn commit_publication_inputs(&mut self) {
        let Some(batch) = &mut self.batch else { return };
        batch.inputs_committed = true;
        self.settled_text_writes.extend(batch.text_writes.drain());
        let mut checkpoints = mem::take(&mut batch.checkpoints);
        let mut notifications = mem::take(&mut batch.notifications);
        for checkpoint in checkpoints.drain(..) {
            self.commit_checkpoint(checkpoint);
        }
        for (path, (old, changed)) in notifications.drain() {
            self.notify(path, Some(&old), changed);
        }
        if let Some(batch) = &mut self.batch {
            batch.checkpoints = checkpoints;
            batch.notifications = notifications;
        }
    }

    pub(crate) fn closing_layers(&self) -> &[NodeId] {
        self.batch
            .as_ref()
            .map_or(&[], |batch| &batch.closing_layers)
    }

    pub(crate) fn set_closing_layers(&mut self, layers: impl IntoIterator<Item = NodeId>) {
        if let Some(batch) = &mut self.batch {
            batch.closing_layers.clear();
            batch.closing_layers.extend(layers);
        }
    }

    pub(crate) fn finish_publication(&mut self, tree: &mut UiTree) {
        self.finish_publication_for([tree]);
    }

    pub(crate) fn finish_publication_for<'tree>(
        &mut self,
        trees: impl IntoIterator<Item = &'tree mut UiTree>,
    ) -> Option<PublishBatchId> {
        let mut batch = self.batch.take()?;
        for mount in batch.new_mounts.drain() {
            self.remove_mount(mount);
        }
        if let Some(ingress) = &mut self.ingress {
            ingress.finish(true);
        }
        for tree in trees {
            tree.record_diagnostic(FrameDiagnosticRecord::PublicationBatch {
                batch_id: batch.id.0,
                committed: true,
                rejected_mounts: 0,
            });
        }
        let id = batch.id;
        self.recycle_batch(batch);
        Some(id)
    }

    pub(crate) fn reject_publication(&mut self, tree: &mut UiTree) {
        self.reject_publication_for([tree]);
    }

    pub(crate) fn reject_publication_for<'tree>(
        &mut self,
        trees: impl IntoIterator<Item = &'tree mut UiTree>,
    ) {
        let Some(batch) = self.discard_publication() else {
            return;
        };
        for tree in trees {
            tree.record_diagnostic(FrameDiagnosticRecord::PublicationBatch {
                batch_id: batch.0,
                committed: false,
                rejected_mounts: 1,
            });
        }
    }

    fn discard_publication(&mut self) -> Option<PublishBatchId> {
        let mut batch = self.batch.take()?;
        if let Some(journal) = self.journal.take() {
            self.rollback_checkpoint(journal);
        }
        for checkpoint in batch.checkpoints.drain(..).rev() {
            self.rollback_checkpoint(checkpoint);
        }
        for mount in batch.new_mounts.drain() {
            self.remove_mount(mount);
        }
        if let Some(ingress) = &mut self.ingress {
            ingress.finish(false);
        }
        let id = batch.id;
        self.recycle_batch(batch);
        Some(id)
    }

    fn recycle_batch(&mut self, mut batch: PublicationBatch) {
        batch.text_writes.clear();
        batch.notifications.clear();
        batch.changed_at.clear();
        batch.gpu.clear();
        batch.overlays.clear();
        batch.joint_resources = false;
        batch.row_themes.clear();
        batch.row_owners.clear();
        batch.row_publication_error = None;
        batch.action_projections.clear();
        batch.closing_layers.clear();
        batch.revision = 0;
        self.batch_buffer = batch;
    }

    pub(crate) fn remember_local_receipts(
        &mut self,
        tree: &UiTree,
        settlements: &[crate::frame::EditSettlement],
    ) {
        if settlements.is_empty() {
            return;
        }
        let receipts = self.local_receipts.entry(tree.id()).or_default();
        receipts.retain(|receipt| receipt.occupant().is_live_in(tree));
        for &receipt in settlements
            .iter()
            .filter(|receipt| receipt.occupant().is_live_in(tree))
        {
            if let Some(previous) = receipts
                .iter_mut()
                .find(|previous| previous.occupant() == receipt.occupant())
            {
                *previous = receipt;
            } else {
                receipts.push(receipt);
            }
        }
    }

    /// Claims a mounted local edit's receipt after the store publishes it.
    pub fn take_edit_settlement(
        &mut self,
        tree: TreeId,
        tx: TransactionId,
    ) -> Option<crate::frame::EditSettlement> {
        let outcomes = self.local_receipts.get_mut(&tree)?;
        let index = outcomes.iter().position(|outcome| outcome.tx() == tx)?;
        Some(outcomes.swap_remove(index))
    }

    /// Reads the latest retained receipt for an edit, before its controller claims it.
    pub fn edit_settlement(
        &self,
        tree: TreeId,
        tx: TransactionId,
    ) -> Option<crate::frame::EditSettlement> {
        self.local_receipts
            .get(&tree)?
            .iter()
            .copied()
            .find(|receipt| receipt.tx() == tx)
    }

    /// Reads one member's local receipt, including in edits shared by several controls.
    pub fn edit_settlement_for(
        &self,
        occupant: OccupantId,
        tx: TransactionId,
    ) -> Option<crate::frame::EditSettlement> {
        self.local_receipts
            .get(&occupant.tree())?
            .iter()
            .copied()
            .find(|receipt| receipt.tx() == tx && receipt.occupant() == occupant)
    }

    /// Claims one member's local receipt, including in edits shared by several controls.
    pub fn take_edit_settlement_for(
        &mut self,
        occupant: OccupantId,
        tx: TransactionId,
    ) -> Option<crate::frame::EditSettlement> {
        let receipts = self.local_receipts.get_mut(&occupant.tree())?;
        let index = receipts
            .iter()
            .position(|receipt| receipt.tx() == tx && receipt.occupant() == occupant)?;
        Some(receipts.swap_remove(index))
    }

    /// Whether the next publication has input, ingress writes, or receipts to release.
    pub fn has_pending_publication(&self, tree: &UiTree) -> bool {
        tree.has_input_output()
            || self.has_pending_ingress()
            || self.has_pending_fallback()
            || self.deferred_frame_actions.contains_key(&tree.id())
            || self
                .confirmation_decisions
                .iter()
                .any(|(request, _)| request.event.source_occupant().tree() == tree.id())
            || self.published_begins.iter().any(|(&(owner, _), begins)| {
                owner == tree.id() && begins.iter().any(|begin| !begin.is_live(tree))
            })
    }

    /// Whether the next sync or publication for `tree` has pending input, fallback,
    /// localizer, derived computed, material paint, or binding work.
    pub fn has_pending_sync(&self, tree: &UiTree) -> bool {
        let locale_revision = self.state.localizer.as_deref().map(Localizer::revision);
        let material_revision = self.materials.revision();
        self.has_pending_publication(tree)
            || self.state.environment.locale_revision != Some(locale_revision)
            || self.has_pending_derived_work()
            || (material_revision != 0
                && self
                    .material_paint_revisions
                    .get(&tree.id())
                    .copied()
                    .unwrap_or(0)
                    != material_revision)
            || self.has_pending_bindings(tree)
    }

    pub(crate) fn staged_revision(&self) -> u64 {
        self.batch.as_ref().map_or(0, |batch| batch.revision)
    }

    pub(crate) fn restart_mount_admission(&mut self) {
        if let Some(batch) = &mut self.batch {
            batch.gpu.clear();
            batch.overlays.clear();
            batch.row_themes.clear();
            batch.row_owners.clear();
        }
    }

    pub(crate) fn staged_paths_since(&self, revision: u64) -> impl Iterator<Item = PathId> + '_ {
        self.batch.iter().flat_map(move |batch| {
            batch
                .changed_at
                .iter()
                .filter_map(move |(&path, &at)| (at > revision).then_some(path))
        })
    }

    pub(crate) fn staged_path_changed(&self, path: PathId) -> bool {
        self.batch
            .as_ref()
            .is_some_and(|batch| batch.changed_at.contains_key(&path))
    }

    pub(crate) fn defers_publication_notifications(&self) -> bool {
        self.batch
            .as_ref()
            .is_some_and(PublicationBatch::defers_notifications)
    }

    pub(crate) fn with_event_action_checkpoint<T>(
        &mut self,
        evaluate: impl FnOnce(&mut Self) -> Checked<T>,
    ) -> Checked<T> {
        let checkpoint = self.action_interner().checkpoint();
        let result = evaluate(self);
        if result.is_err() {
            self.action_interner_mut().rollback(checkpoint);
        }
        result
    }

    /// Stages a write before any live value changes. A direct whole-path write returns its
    /// canonical proposal for publication to the host.
    pub(crate) fn stage_bundle_secret_write(
        &self,
        staged: &mut StagedWrites,
        path: PathId,
        value: UiValue,
    ) -> Result<(), InspectionWriteError> {
        use InspectionWriteError::ReadOnly;
        let writable = self.slot(path).is_some_and(|slot| {
            matches!(slot.origin, Host | Local)
                && slot.computed.is_none()
                && slot.secret.is_some()
                && !slot
                    .extern_refs
                    .as_ref()
                    .is_some_and(|(contract, _)| contract.read_only)
        });
        if !writable {
            return Err(ReadOnly);
        }
        let value = self
            .prepare_write_value(path, Cow::Owned(value))?
            .into_owned();
        staged.0.insert(path, value);
        Ok(())
    }

    pub(crate) fn stage_event_write<'a>(
        &self,
        staged: &'a mut StagedWrites,
        target: PathAccess<PathId>,
        mut value: UiValue,
    ) -> Result<Option<&'a UiValue>, InspectionWriteError> {
        use InspectionWriteError::InvalidProjection;

        let path = target.base;
        if let Some(channel) = target.channel {
            value = channel
                .merge(
                    &self.staged_value(staged, path).ok_or(InvalidProjection)?,
                    &value,
                )
                .ok_or(InvalidProjection)?;
        }
        self.stage_value(staged, path, value, None)?;
        Ok(if target.channel.is_none() {
            staged.0.get(&path)
        } else {
            None
        })
    }

    pub(super) fn staged_value(&self, staged: &StagedWrites, path: PathId) -> Option<UiValue> {
        self.state
            .staged_projection(path, &staged.0)
            .or_else(|| self.public_value(path).cloned())
    }

    pub(super) fn stage_value(
        &self,
        staged: &mut StagedWrites,
        mut path: PathId,
        mut value: UiValue,
        mut inferred_kind: Option<ValueKind>,
    ) -> Result<(), InspectionWriteError> {
        use InspectionWriteError::{InvalidProjection, ReadOnly, TypeMismatch};

        loop {
            if !self.public_writable_slot(path) {
                return Err(ReadOnly);
            }
            let lens = self.state.fields(path);
            // Validate the inspected leaf before rebuilding its backing object.
            // Intermediate fields borrow their contract from the backing slot.
            if lens.is_none() || inferred_kind.is_some() {
                value = self
                    .prepare_write_value(path, Cow::Owned(value))?
                    .into_owned();
            }
            if let Some(expected) = inferred_kind.take() {
                let actual = crate::expr::value_kind(&value);
                let widens = expected == ValueKind::F64
                    && matches!(actual, ValueKind::I64 | ValueKind::U64)
                    && lens.is_some_and(|lens| {
                        self.staged_value(staged, lens.base)
                            .is_some_and(|current| lens.vector_input(&current).is_some())
                    });
                if actual != expected && !widens {
                    return Err(TypeMismatch { expected, actual });
                }
            }
            if let Some(lens) = lens {
                if lens.owner.is_none() {
                    return Err(ReadOnly);
                }
                let current = self
                    .staged_value(staged, lens.base)
                    .ok_or(InvalidProjection)?;
                value =
                    ValueField::replace(&lens.fields, current, value).ok_or(InvalidProjection)?;
                path = lens.base;
                continue;
            }
            if let Some(projection) = self.state.row(path) {
                if projection.writes_key() {
                    return Err(ReadOnly);
                }
                let list = projection.list;
                let (index, mut rows) =
                    if let Some(value) = self.state.staged_projection(list, &staged.0) {
                        let UiValue::List(rows) = value else {
                            return Err(InvalidProjection);
                        };
                        let index = unique_row_index(&rows, &projection.key_field, &projection.key)
                            .ok_or(InvalidProjection)?;
                        (index, rows)
                    } else {
                        let index = self.state.row_index(projection).ok_or(InvalidProjection)?;
                        let Some(UiValue::List(rows)) = self.public_value(list) else {
                            return Err(InvalidProjection);
                        };
                        (index, Arc::clone(rows))
                    };
                if let Some(edited) = edit_row_field(&rows[index], &projection.field, value)? {
                    Arc::make_mut(&mut rows)[index] = edited;
                }
                value = UiValue::List(rows);
                path = list;
            } else {
                staged.0.insert(path, value);
                return Ok(());
            }
        }
    }

    pub(crate) fn publish_staged_writes(&mut self, staged: StagedWrites) -> bool {
        self.publish_staged_write_revisions(staged).is_some()
    }

    pub(crate) fn publish_staged_write_revisions(&mut self, staged: StagedWrites) -> Option<u64> {
        staged
            .0
            .into_iter()
            .filter_map(|(path, value)| {
                let index = self.state.interner.index(path)?;
                let cause = self.source_write_attribution(path, None);
                self.publish_source(path, index, value, cause)
                    .then(|| self.state.paths[index].revision)
            })
            .max()
    }

    fn checkpoint(&mut self, mount: MountToken) -> Journal {
        let state = &self.state;
        Journal {
            mount,
            paths: state.paths.len(),
            temporary_cursor: state.interner.temporary_cursor(),
            added: SmallVec::new(),
            actions: state.actions.checkpoint(),
            environment: state.environment.clone(),
            touched: self.touched_path_buffers.pop().unwrap_or_default(),
            topology: None,
            attributions: FxHashMap::default(),
            projected: FxHashSet::default(),
            input_registered: false,
            surfaces: SmallVec::new(),
            surface_updates: SmallVec::new(),
            local_edits: FxHashMap::default(),
            bundle_changes: self.bundle_change_buffers.pop().unwrap_or_default(),
            fallback_claims: SmallVec::new(),
            public_writes: SmallVec::new(),
            value_revision: self.value_revision,
            privacy_generation: self.privacy_generation,
            evaluation_faults: self.evaluation_faults,
        }
    }

    /// Runs a group of local path edits in a savepoint of the enclosing publication.
    pub(crate) fn with_local_edit_checkpoint<T>(
        &mut self,
        edit: impl FnOnce(&mut Self) -> Result<T, SettlementOutcome>,
    ) -> Result<T, SettlementOutcome> {
        self.admit_source_write(SettlementOutcome::Retired, edit)
    }

    pub(crate) fn admit_source_write<T, E>(
        &mut self,
        retired: E,
        edit: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        self.reap_dropped_mounts();
        let parent = self.journal.take();
        self.journal = Some(self.checkpoint(MountToken::default()));
        let result = edit(self);
        let Some(mut checkpoint) = mem::replace(&mut self.journal, parent) else {
            return Err(retired);
        };
        if result.is_err() {
            self.rollback_checkpoint(checkpoint);
        } else if let Some(parent) = &mut self.journal {
            for (path, before) in checkpoint.touched.drain() {
                if self
                    .state
                    .interner
                    .index(path)
                    .is_some_and(|index| index < parent.paths)
                    && !PathInterner::temporary_since(path, parent.temporary_cursor)
                {
                    parent.touched.entry(path).or_insert(before);
                }
            }
            for (address, before) in checkpoint.local_edits {
                parent.local_edits.entry(address).or_insert(before);
            }
            for (path, before) in checkpoint.attributions {
                parent.attributions.entry(path).or_insert(before);
            }
            parent
                .bundle_changes
                .extend(checkpoint.bundle_changes.iter().copied());
            for path in checkpoint.fallback_claims {
                if !parent.fallback_claims.contains(&path) {
                    parent.fallback_claims.push(path);
                }
            }
            parent.public_writes.extend(checkpoint.public_writes);
            self.recycle_bundle_changes(checkpoint.bundle_changes);
            self.recycle_touched_paths(checkpoint.touched);
        } else {
            for (path, (old, changed)) in self.finish_mount_preparation(checkpoint) {
                self.notify(path, Some(&old), changed);
            }
        }
        result
    }

    fn checkpoint_notifications(&self, journal: &Journal) -> MountNotifications {
        journal
            .touched
            .iter()
            .filter_map(|(&path, (before, old))| {
                self.state
                    .checkpoint_notification(path, before, old)
                    .map(|changed| (path, (old.value.clone(), changed)))
            })
            .collect()
    }

    fn finish_mount_preparation(&mut self, journal: Journal) -> MountNotifications {
        if let Some(batch) = &mut self.batch
            && batch.stage == PublicationStage::PhaseAStaging
        {
            let revision = batch.revision + 1;
            for &path in &journal.bundle_changes {
                batch.revision = revision;
                batch.changed_at.insert(path, revision);
            }
            for (&path, (before, old)) in &journal.touched {
                if let Some(changed) = self.state.checkpoint_notification(path, before, old) {
                    batch.revision = revision;
                    batch.changed_at.insert(path, revision);
                    batch
                        .notifications
                        .entry(path)
                        .and_modify(|(_, changed_before)| *changed_before |= changed)
                        .or_insert_with(|| (old.value.clone(), changed));
                }
            }
            if !journal.added.is_empty()
                || !journal.touched.is_empty()
                || journal.input_registered
                || !journal.projected.is_empty()
                || !journal.surface_updates.is_empty()
                || !journal.local_edits.is_empty()
                || !journal.bundle_changes.is_empty()
                || !journal.fallback_claims.is_empty()
                || !journal.public_writes.is_empty()
                || journal.actions != self.state.actions.checkpoint()
                || !journal.attributions.is_empty()
                || journal.evaluation_faults != self.evaluation_faults
                || journal.environment.locale_revision != self.state.environment.locale_revision
                || journal.environment.localizer_generation
                    != self.state.environment.localizer_generation
                || journal.environment.system_locale != self.state.environment.system_locale
                || journal.topology.is_some()
            {
                batch.checkpoints.push(journal);
            } else {
                self.recycle_bundle_changes(journal.bundle_changes);
                self.recycle_touched_paths(journal.touched);
            }
            FxHashMap::default()
        } else {
            let notifications = self.checkpoint_notifications(&journal);
            self.commit_checkpoint(journal);
            notifications
        }
    }

    fn recycle_touched_paths(&mut self, mut touched: TouchedPaths) {
        if touched.capacity() != 0 {
            touched.clear();
            self.touched_path_buffers.push(touched);
        }
    }

    fn publish_bundle_change(&mut self, path: PathId) {
        self.bundle_changes.changed(path);
        if let Some(fallback) = &self.fallback
            && self.has_local_value(path)
        {
            fallback.signal_write(path);
        }
    }

    fn recycle_bundle_changes(&mut self, mut changes: FxHashSet<PathId>) {
        if changes.capacity() != 0 {
            changes.clear();
            self.bundle_change_buffers.push(changes);
        }
    }

    fn commit_checkpoint(&mut self, journal: Journal) {
        for &path in &journal.bundle_changes {
            self.publish_bundle_change(path);
        }
        for path in journal.fallback_claims {
            self.sync_fallback_shadowed(path);
        }
        for (path, kind) in journal.public_writes {
            if self.state.interner.resolve(path).is_some() {
                self.public_writes.record(path, kind);
            }
        }
        self.recycle_bundle_changes(journal.bundle_changes);
        self.recycle_touched_paths(journal.touched);
        let Some(mount) = self.mounts.get_mut(&journal.mount) else {
            return;
        };
        let surface_paths = journal
            .surfaces
            .iter()
            .flat_map(|key| self.surface_env[key].paths)
            .collect::<SmallVec<[_; 16]>>();
        mount
            .owned_paths
            .extend(journal.added.into_iter().filter(|&path| {
                PathInterner::temporary_since(path, journal.temporary_cursor)
                    && !self.state.projections.contains_key(&path)
                    && !surface_paths.contains(&path)
            }));
        mount.next_projections.extend(journal.projected);
    }

    fn rollback_checkpoint(&mut self, mut journal: Journal) {
        if journal.input_registered
            && let Some(mount) = self.mounts.get_mut(&journal.mount)
        {
            mount.input = None;
        }
        for (key, before) in &journal.surface_updates {
            self.surface_env.insert(*key, *before);
        }
        for &(tree, surface) in &journal.surfaces {
            self.take_surface_environment(tree, surface);
        }
        for (&path, edit) in &journal.local_edits {
            if let Some(edit) = edit {
                self.local_edits.insert(path, edit.clone());
            } else {
                self.local_edits.remove(&path);
            }
        }
        self.value_revision = journal.value_revision;
        self.privacy_generation = journal.privacy_generation;
        self.evaluation_faults = journal.evaluation_faults;
        let bundle_changes = mem::take(&mut journal.bundle_changes);
        self.recycle_bundle_changes(bundle_changes);
        if self.fallback.is_some() {
            for &path in &journal.added {
                self.unsubscribe_fallback(path);
            }
        }
        let touched = journal.rollback(&mut self.state, self.attributions.as_mut());
        self.recycle_touched_paths(touched);
    }

    pub(super) fn mark_bundle_change(&mut self, path: PathId) {
        if let Some(journal) = &mut self.journal {
            journal.bundle_changes.insert(path);
        } else {
            self.publish_bundle_change(path);
        }
    }

    pub(super) fn record_public_write(&mut self, path: PathId, kind: PublicWriteKind) {
        if self.state.interner.resolve(path).is_none() {
            return;
        }
        if let Some(journal) = &mut self.journal {
            journal.public_writes.push((path, kind));
        } else {
            self.public_writes.record(path, kind);
        }
    }
}

impl DataStore {
    accessors! {
        pub(super) fn touch(&mut self, path: PathId) -> () = {
            if let Some(journal) = &mut self.journal { journal.save(&self.state, path); }
        };
        #[cfg(test)]
        pub(super) fn transaction<T>(&mut self, mount: MountToken, operation: impl FnOnce(&mut Self) -> Checked<T>) -> Checked<T> = {
            let (value, notifications) = self.prepare_mount(mount, operation)?;
            for (path, (old, changed)) in notifications {
                self.notify(path, Some(&old), changed);
            }
            Ok(value)
        };
        /// Borrows a mount's sources while its candidate reads and stages store values.
        pub(crate) fn prepare_mount<T>(&mut self, mount: MountToken, operation: impl FnOnce(&mut Self) -> Checked<T>) -> Checked<(T, MountNotifications)> = {
            self.prepare_mount_result(mount, operation)
        };
        /// Compatibility wrapper for actions that do not require an additional mount candidate.
        /// Use [`Self::publish_frame`] to supply affected mounts and receive admission errors.
        pub fn drain_actions(&mut self, tree: &mut UiTree) -> Vec<UiAction> =
            {
                self.publish_frame(tree, []).map_or_else(|_| Vec::new(), |batch| batch.into_actions().collect())
            };
    }

    pub(crate) fn prepare_mount_result<T, E>(
        &mut self,
        mount: MountToken,
        operation: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<(T, MountNotifications), E> {
        self.reap_dropped_mounts();
        let resume = self.journal.take().map(|journal| {
            assert!(
                self.batch
                    .as_ref()
                    .is_some_and(|batch| batch.stage == PublicationStage::PhaseAStaging)
            );
            let owner = journal.mount;
            self.finish_mount_preparation(journal);
            owner
        });
        self.journal = Some(self.checkpoint(mount));
        let result = operation(self);
        let result = match (result, self.journal.take()) {
            (Err(error), journal) => {
                if let Some(journal) = journal {
                    self.rollback_checkpoint(journal);
                }
                Err(error)
            }
            (Ok(value), journal) => Ok((
                value,
                journal.map_or_else(MountNotifications::default, |journal| {
                    self.finish_mount_preparation(journal)
                }),
            )),
        };
        self.journal = resume.map(|owner| self.checkpoint(owner));
        result
    }
}

impl Journal {
    fn rollback(
        mut self,
        state: &mut StoreState,
        attributions: Option<&mut Attributions>,
    ) -> TouchedPaths {
        for path in self.added.into_iter().rev() {
            let Some(index) = state.interner.index(path) else {
                continue;
            };
            state.forget_projection(path);
            let _ = state.interner.remove(path, index < self.paths);
            if index < self.paths {
                state.paths[index] = PathState::default();
                state.values.replace(index, Null);
            }
        }
        state.paths.truncate(self.paths);
        state.values.truncate(self.paths);
        state.interner.truncate(self.paths - 1);
        state.actions.rollback(self.actions);
        if let Some((topology, work)) = self.topology {
            state.topology = topology;
            state.derived_work = work;
        }
        let mut restore_rows = SmallVec::<[_; 4]>::new();
        for (path, (slot, value)) in self.touched.drain() {
            let Some(index) = state.interner.index(path) else {
                continue;
            };
            if slot.computed.is_some() {
                state
                    .derived_work
                    .set(slot.rank_index as usize, slot.queued);
            }
            state.paths[index] = slot;
            state.values.restore(index, value);
            if state.rows.contains_key(&path) {
                restore_rows.push(path);
            }
        }
        for path in restore_rows {
            let Some(slot) = state.interner.index(path) else {
                continue;
            };
            let rows = state
                .values
                .get(slot)
                .and_then(UiValue::as_list)
                .unwrap_or_default();
            for (field, fields) in state.rows.get_mut(&path).into_iter().flatten() {
                refresh_row_indices(rows, field, fields);
            }
        }
        if let Some(attributions) = attributions {
            attributions.rollback(self.attributions);
        }
        let live_localizer_generation = state.environment.localizer_generation;
        let localizer_replaced = live_localizer_generation != self.environment.localizer_generation;
        state.environment = self.environment;
        if localizer_replaced {
            state.environment.localizer_generation = live_localizer_generation;
            state.environment.locale_revision = None;
        }
        self.touched
    }

    pub(super) fn save(&mut self, state: &StoreState, path: PathId) {
        let Some(index) = state.interner.index(path) else {
            return;
        };
        if index < self.paths
            && !PathInterner::temporary_since(path, self.temporary_cursor)
            && let Entry::Vacant(entry) = self.touched.entry(path)
            && let Some(value) = state.values.save(index)
        {
            entry.insert((state.paths[index].clone(), value));
        }
    }
}

impl StoreState {
    fn checkpoint_notification(
        &self,
        path: PathId,
        before: &PathState,
        old: &SavedValue,
    ) -> Option<bool> {
        let current = self
            .interner
            .index(path)
            .and_then(|index| self.paths.get(index));
        let changed = !self.value_equals(path, &old.value)
            || current.is_some_and(|slot| slot.fault != before.fault);
        (changed || current.is_some_and(|slot| slot.input_generation != before.input_generation))
            .then_some(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{L10nRequest, Localizer};
    use fret_core::layout::Direction;

    #[test]
    fn rejected_preparation_preserves_only_preexisting_bundle_notifications() {
        let mut store = DataStore::new();
        let (pending, speculative) = (store.path("pending"), store.path("speculative"));
        let subscription = store
            .bundle_changes
            .subscribe(vec![pending, speculative])
            .unwrap();
        assert!(store.set(pending, 1.into()));
        let mut tree = UiTree::new();
        let mut publication = store.begin_publication().unwrap();
        publication
            .prepare_mount(MountToken::default(), |store| {
                assert!(store.set(pending, 2.into()));
                assert!(store.set(speculative, 3.into()));
                Ok(())
            })
            .unwrap();
        publication.reject_publication(&mut tree);
        drop(publication);

        let mut paths = Vec::new();
        subscription.drain_paths(&store, |path| paths.push(path));
        assert_eq!(paths, [pending]);
        assert_eq!(store.get(pending), Some(&1.into()));
        assert_eq!(store.get(speculative), Some(&UiValue::Null));

        let mut publication = store.begin_publication().unwrap();
        publication
            .prepare_mount(MountToken::default(), |store| {
                assert!(store.set(speculative, 4.into()));
                Ok(())
            })
            .unwrap();
        assert!(!subscription.any_pending(&publication, |_| true));
        publication.start_projection([]);
        publication.commit_publication_inputs();
        publication.finish_publication(&mut tree);
        drop(publication);
        paths.clear();
        subscription.drain_paths(&store, |path| paths.push(path));
        assert_eq!(paths, [speculative]);
    }

    #[test]
    fn rejected_fallback_locale_is_restored_with_localizer() {
        struct Locale;
        impl Localizer for Locale {
            fn revision(&self) -> u64 {
                1
            }
            fn locale(&self) -> &str {
                "fr"
            }
            fn direction(&self) -> Direction {
                Direction::Ltr
            }
            fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
                false
            }
        }

        let mut store = DataStore::new();
        let mut tree = UiTree::new();
        store.set_system_locale(Some("en-US"), Direction::Ltr);
        store.set_localizer(Some(Box::new(Locale)));
        store.sync_localizer();
        let revision = store.state.environment.locale_revision;
        let mut publication = store.begin_publication().unwrap();
        publication
            .prepare_mount(MountToken::default(), |store| {
                store.set_system_locale(Some("ar-EG"), Direction::Rtl);
                assert_eq!(store.state.environment.locale_revision, revision);
                Ok(())
            })
            .unwrap();
        publication.reject_publication(&mut tree);
        drop(publication);
        assert_eq!(
            store
                .state
                .environment
                .system_locale
                .as_ref()
                .map(|(_, tag)| tag.as_str()),
            Some("en-US")
        );
        store.set_localizer(None);
        store.sync_localizer();
        store.sync_tree_language(&mut tree);
        assert_eq!(tree.root_direction(), Direction::Ltr);
    }

    #[test]
    fn rejected_publication_preserves_monotonic_localizer_generation_and_invalidates_revision() {
        struct SameRevisionLocalizer;
        impl Localizer for SameRevisionLocalizer {
            fn revision(&self) -> u64 {
                0
            }
            fn locale(&self) -> &str {
                "en"
            }
            fn direction(&self) -> Direction {
                Direction::Ltr
            }
            fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
                false
            }
        }

        let mut store = DataStore::new();
        let mut tree = UiTree::new();
        store.set_localizer(Some(Box::new(SameRevisionLocalizer)));
        store.sync_localizer();
        let before_generation = store.localizer_generation();
        let before_locale_rev = store.get(PathId::LOCALE_REV).cloned();

        let mut publication = store.begin_publication().unwrap();
        publication
            .prepare_mount(MountToken::default(), |store| {
                store.set_localizer(Some(Box::new(SameRevisionLocalizer)));
                store.sync_localizer();
                Ok(())
            })
            .unwrap();
        publication.reject_publication(&mut tree);
        drop(publication);

        assert!(store.localizer_generation() > before_generation);
        assert_eq!(store.state.environment.locale_revision, None);
        store.sync_localizer();
        assert_eq!(store.state.environment.locale_revision, Some(Some(0)));
        assert_ne!(store.get(PathId::LOCALE_REV), before_locale_rev.as_ref());
    }

    #[cfg(feature = "source")]
    #[test]
    fn rejected_publication_same_locale_localizer_still_refreshes_mounted_bundle() {
        use crate::{
            i18n::InputPrompt,
            runtime::{BundleMountOptions, FretBundle},
        };
        use fret_compiler::{CompileOptions, MemoryPackageFs};

        struct PromptLocalizer(&'static str);
        impl Localizer for PromptLocalizer {
            fn revision(&self) -> u64 {
                0
            }
            fn locale(&self) -> &str {
                "en"
            }
            fn direction(&self) -> Direction {
                Direction::Ltr
            }
            fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
                false
            }
            fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
                (action == "accept").then(|| InputPrompt {
                    width: 18.0,
                    height: 12.0,
                    alt: self.0.into(),
                })
            }
        }

        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "fret.toml",
            "[package]\nname = 'prompts'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\n",
        );
        files.insert_text(
            "locales/en.ftl",
            "prompt = Press <span data-l10n-name=\"accept\"/>\n",
        );
        files.insert_text(
            "main.fret",
            r#"@fret(1)
action accept()
export component Main() {
    rich_text &label(t("prompt", inline: { accept: input_prompt(accept) }))
}
"#,
        );
        let bundle =
            FretBundle::compile_package(&files, "", None, &CompileOptions::default()).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        store.set_localizer(Some(Box::new(PromptLocalizer("A"))));
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
            .unwrap();
        let node = mount.named_node("label").unwrap();
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("Press A")
        );

        let mut publication = store.begin_publication().unwrap();
        publication
            .prepare_mount(MountToken::default(), |store| {
                store.set_localizer(Some(Box::new(PromptLocalizer("B"))));
                store.sync_localizer();
                Ok(())
            })
            .unwrap();
        publication.reject_publication(&mut tree);
        drop(publication);

        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("Press B")
        );
    }
}
