use std::collections::{HashMap, HashSet};

use fret_base::WriteRejection;
pub use fret_core::behaviors::edit_session::TransactionSink;
pub use fret_core::behaviors::history::{EditHistory, HistoryEntry, MergeMode};
use fret_core::{input::ContextDomain, layout::Length};
use fret_data::{
    UiReflect, UiValue,
    reflect::{KeyframeAddress, ReflectedWrite},
};
use smol_str::{SmolStr, format_smolstr};

/// Stable within the document. The host must retire an ID before reusing its storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TargetId(pub u64);

/// Stable across all documents presented by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentId(pub u64);

impl DocumentId {
    /// The scoped command domain shared by the document and its pinned inspectors.
    pub fn context_domain(self) -> ContextDomain {
        ContextDomain::new(format_smolstr!("document.{}", self.0))
    }
}

/// Document-qualified identity retained across selection changes and history replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TargetRef {
    /// Document that owns the object.
    pub document: DocumentId,
    /// Object identity within that document.
    pub target: TargetId,
}

/// Resolves stable handles independently of the selection. Closing a document retires its handles.
pub trait InspectorTargets {
    /// Borrows the reflected object if its document and identity are still live.
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect>;
    /// Borrows the target exclusively for a reflected write, if available.
    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect>;
}

/// The part of a reflected field owned by an edit. `Override(None)` inherits the live base value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum EditValue {
    /// A direct replacement of the reflected field value.
    Field(UiValue),
    /// A local override, with `None` restoring inheritance.
    Override(Option<UiValue>),
    /// A key at a captured animation address independent of subsequent playhead movement.
    Keyframe {
        /// Track and time captured for this edit.
        address: KeyframeAddress,
        /// Keyed value, or `None` to remove the key.
        value: Option<UiValue>,
    },
}

impl EditValue {
    fn same_location(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Field(_), Self::Field(_)) | (Self::Override(_), Self::Override(_)) => true,
            (Self::Keyframe { address, .. }, Self::Keyframe { address: other, .. }) => {
                address == other
            }
            _ => false,
        }
    }

    fn read_like(&self, object: &dyn UiReflect, path: &str) -> Option<Self> {
        match self {
            Self::Field(_) => object.get_field(path).map(Self::Field),
            Self::Override(_) => object.field_override(path).map(Self::Override),
            Self::Keyframe { address, .. } => {
                object
                    .field_keyframe_at(path, *address)
                    .map(|value| Self::Keyframe {
                        address: *address,
                        value,
                    })
            }
        }
    }

    fn write_spec(&self) -> ReflectedWrite<'_> {
        match self {
            Self::Field(value) => ReflectedWrite::SetField(value),
            Self::Override(value) => ReflectedWrite::SetOverride(value.as_ref()),
            Self::Keyframe { address, value } => {
                ReflectedWrite::SetKeyframeAt(*address, value.as_ref())
            }
        }
    }

    fn apply(&self, object: &mut dyn UiReflect, path: &str) -> Result<(), WriteRejection> {
        let accepted = match self {
            Self::Field(value) => {
                return object.try_set_field(path, value.clone()).map_err(|issue| {
                    let (code, message) = issue.into_parts();
                    WriteRejection::new(code, message)
                });
            }
            Self::Override(value) => object.set_field_override(path, value.clone()),
            Self::Keyframe { address, value } => {
                object.set_field_keyframe_at(path, *address, value.clone())
            }
        };
        accepted.then_some(()).ok_or_else(|| {
            rejection(
                "field.rejected",
                format_smolstr!("Write rejected for {path}"),
            )
        })
    }
}

/// Expected and replacement state for one object in a document edit.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetEdit {
    pub(crate) target: TargetRef,
    pub(crate) before: EditValue,
    pub(crate) after: EditValue,
}

impl TargetEdit {
    /// Proposes a transition from the expected baseline to the requested state.
    pub fn new(target: TargetRef, before: EditValue, after: EditValue) -> Self {
        Self {
            target,
            before,
            after,
        }
    }

    /// Object whose reflected field will change.
    pub fn target(&self) -> TargetRef {
        self.target
    }

    /// Baseline checked before applying the edit.
    pub fn before(&self) -> &EditValue {
        &self.before
    }

    /// Requested state at the same field or animation address.
    pub fn after(&self) -> &EditValue {
        &self.after
    }
}

/// Per-path target transitions grouped inside a multi-field [`DocumentEdit`].
#[derive(Debug, Clone, PartialEq)]
pub struct FieldPatch {
    pub(crate) path: SmolStr,
    pub(crate) changes: Vec<TargetEdit>,
}

impl FieldPatch {
    /// Groups target transitions at one reflected field path.
    pub fn new(path: impl Into<SmolStr>, changes: Vec<TargetEdit>) -> Self {
        Self {
            path: path.into(),
            changes,
        }
    }

    /// Reflected field path shared by all target changes in this patch.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Per-object transitions for this field path.
    pub fn changes(&self) -> &[TargetEdit] {
        &self.changes
    }
}

/// One gesture or command against a captured set of targets. Each keyframe change carries
/// its captured address through commit and history replay.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentEdit {
    pub(crate) label: SmolStr,
    pub(crate) path: SmolStr,
    pub(crate) changes: Vec<TargetEdit>,
    pub(crate) extra_fields: Vec<FieldPatch>,
}

impl DocumentEdit {
    /// Groups target transitions at one reflected field path for a single history entry.
    pub fn new(
        label: impl Into<SmolStr>,
        path: impl Into<SmolStr>,
        changes: Vec<TargetEdit>,
    ) -> Self {
        Self {
            label: label.into(),
            path: path.into(),
            changes,
            extra_fields: Vec::new(),
        }
    }

    /// Combines multiple field edits into one atomic multi-field transaction.
    /// Rejects duplicate `(path, target)` pairs or mismatched `before`/`after` locations.
    pub fn batch(
        label: impl Into<SmolStr>,
        edits: Vec<DocumentEdit>,
    ) -> Result<Self, WriteRejection> {
        let mut patches = Vec::with_capacity(edits.len());
        for edit in edits {
            if !edit.path.is_empty() || !edit.changes.is_empty() {
                patches.push(FieldPatch {
                    path: edit.path,
                    changes: edit.changes,
                });
            }
            patches.extend(edit.extra_fields);
        }
        Self::from_patches(label, patches)
    }

    /// Builds an atomic multi-field edit directly from per-path [`FieldPatch`] entries.
    /// Rejects duplicate `(path, target)` pairs or mismatched `before`/`after` locations.
    pub fn from_patches(
        label: impl Into<SmolStr>,
        patches: Vec<FieldPatch>,
    ) -> Result<Self, WriteRejection> {
        let mut iter = patches
            .into_iter()
            .filter(|patch| !patch.path.is_empty() || !patch.changes.is_empty());
        let edit = match iter.next() {
            Some(first) => Self {
                label: label.into(),
                path: first.path,
                changes: first.changes,
                extra_fields: iter.collect(),
            },
            None => Self {
                label: label.into(),
                path: SmolStr::default(),
                changes: Vec::new(),
                extra_fields: Vec::new(),
            },
        };
        edit.validate()?;
        Ok(edit)
    }

    /// Human-readable name for the history entry.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Reflected field path for the primary patch (or the only path for single-field edits).
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Per-object transitions for the primary patch.
    pub fn changes(&self) -> &[TargetEdit] {
        &self.changes
    }

    /// Additional per-path patches bundled into this atomic transaction.
    pub fn extra_fields(&self) -> &[FieldPatch] {
        &self.extra_fields
    }

    /// Returns `true` when this transaction carries no target transitions across any field.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
            && self
                .extra_fields
                .iter()
                .all(|patch| patch.changes.is_empty())
    }

    /// Returns `true` when this transaction spans more than one field patch.
    pub fn is_multi_field(&self) -> bool {
        !self.extra_fields.is_empty()
    }

    /// Iterates every `(path, changes)` patch in application order.
    pub fn field_edits(&self) -> impl Iterator<Item = (&str, &[TargetEdit])> {
        let primary =
            (!self.path.is_empty() || !self.changes.is_empty() || !self.extra_fields.is_empty())
                .then_some((self.path.as_str(), self.changes.as_slice()));
        primary.into_iter().chain(
            self.extra_fields
                .iter()
                .map(|patch| (patch.path.as_str(), patch.changes.as_slice())),
        )
    }

    /// Builds an undo edit by reversing patch and change order and swapping each pair of values.
    pub fn reversed(&self) -> Self {
        if self.extra_fields.is_empty() {
            return Self {
                label: self.label.clone(),
                path: self.path.clone(),
                changes: reverse_changes(&self.changes),
                extra_fields: Vec::new(),
            };
        }
        let mut patches = Vec::with_capacity(self.extra_fields.len());
        let last = self.extra_fields.last().expect("extra_fields is nonempty");
        for patch in self.extra_fields[..self.extra_fields.len() - 1]
            .iter()
            .rev()
        {
            patches.push(FieldPatch {
                path: patch.path.clone(),
                changes: reverse_changes(&patch.changes),
            });
        }
        patches.push(FieldPatch {
            path: self.path.clone(),
            changes: reverse_changes(&self.changes),
        });
        Self {
            label: self.label.clone(),
            path: last.path.clone(),
            changes: reverse_changes(&last.changes),
            extra_fields: patches,
        }
    }

    /// Validates per-path target uniqueness and `before`/`after` location consistency.
    pub fn validate(&self) -> Result<(), WriteRejection> {
        if self.extra_fields.is_empty() {
            return self.index_targets(&mut HashMap::with_capacity(self.changes.len()));
        }
        let total = self.changes.len()
            + self
                .extra_fields
                .iter()
                .map(|patch| patch.changes.len())
                .sum::<usize>();
        let mut seen = HashSet::with_capacity(total);
        for (path, changes) in self.field_edits() {
            for change in changes {
                if !change.before.same_location(&change.after)
                    || !seen.insert((path, change.target))
                {
                    return Err(rejection("edit.invalid", "Invalid document edit"));
                }
            }
        }
        Ok(())
    }

    fn index_targets(
        &self,
        positions: &mut HashMap<TargetRef, usize>,
    ) -> Result<(), WriteRejection> {
        positions.clear();
        for (i, change) in self.changes.iter().enumerate() {
            if !change.before.same_location(&change.after)
                || positions.insert(change.target, i).is_some()
            {
                return Err(rejection("edit.invalid", "Invalid document edit"));
            }
        }
        Ok(())
    }

    fn preflight(&self, targets: &dyn InspectorTargets) -> Result<(), WriteRejection> {
        self.validate()?;
        for (path, changes) in self.field_edits() {
            for change in changes {
                let object = targets
                    .resolve(change.target)
                    .ok_or_else(target_unavailable)?;
                if !change
                    .before
                    .read_like(object, path)
                    .is_some_and(|actual| same_edit_value(&actual, &change.before))
                {
                    return Err(field_conflict());
                }
                if !same_edit_value(&change.before, &change.after)
                    && !change.after.write_spec().preflight(object, path)
                {
                    return Err(rejection(
                        "field.rejected",
                        object.read_only_reason(path).unwrap_or_else(|| {
                            format_smolstr!("The field does not accept this edit: {path}")
                        }),
                    ));
                }
            }
        }
        Ok(())
    }

    fn normalize_nonempty(&mut self) {
        self.changes
            .retain(|change| !same_edit_value(&change.before, &change.after));
        if !self.extra_fields.is_empty() {
            for patch in &mut self.extra_fields {
                patch
                    .changes
                    .retain(|change| !same_edit_value(&change.before, &change.after));
            }
            self.extra_fields.retain(|patch| !patch.changes.is_empty());
            if self.changes.is_empty() && !self.extra_fields.is_empty() {
                let first = self.extra_fields.remove(0);
                self.path = first.path;
                self.changes = first.changes;
            }
        }
    }
}

fn reverse_changes(changes: &[TargetEdit]) -> Vec<TargetEdit> {
    changes
        .iter()
        .rev()
        .map(|change| TargetEdit {
            target: change.target,
            before: change.after.clone(),
            after: change.before.clone(),
        })
        .collect()
}

/// Records contiguous, already applied [`EditReceipt`]s as one undoable command per gesture.
/// Pass each receipt from the document sink directly to [`Self::push`]. Use a fresh gesture
/// token on pointer down and advance the selection epoch whenever the selection changes.
/// The last entry is recorded on [`Self::flush`] or drop, before the history can be reused.
pub struct GestureEditCoalescer<'a, S: ?Sized = EditHistory<DocumentEdit>> {
    sink: &'a mut S,
    record: fn(&mut S, DocumentEdit),
    pending: Option<((u64, u64), DocumentEdit)>,
    positions: HashMap<TargetRef, usize>,
}

impl<S: ?Sized> std::fmt::Debug for GestureEditCoalescer<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GestureEditCoalescer")
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl<'a> GestureEditCoalescer<'a> {
    /// Collects contiguous gesture updates into the supplied document history.
    pub fn new(history: &'a mut EditHistory<DocumentEdit>) -> Self {
        Self {
            sink: history,
            record: |history, edit| {
                history.push_with(edit.label.clone(), [edit], MergeMode::Disable, true);
            },
            pending: None,
            positions: HashMap::new(),
        }
    }

    /// Hands completed edits to the document owner on every boundary, including drop.
    pub fn with_sink<S: FnMut(DocumentEdit) + ?Sized>(
        sink: &'a mut S,
    ) -> GestureEditCoalescer<'a, S> {
        GestureEditCoalescer {
            sink,
            record: |sink, edit| sink(edit),
            pending: None,
            positions: HashMap::new(),
        }
    }
}
impl<S: ?Sized> GestureEditCoalescer<'_, S> {
    /// A changed identity, field or broken value chain starts a separate entry.
    /// A sample may omit any targets that clamped or did not move.
    /// Invalid receipts from custom sinks end the gesture and are discarded.
    pub fn push(&mut self, selection_epoch: u64, gesture: u64, receipt: EditReceipt) {
        let key = (selection_epoch, gesture);
        let mut next = receipt.applied;
        let valid = if next.extra_fields.is_empty() {
            next.index_targets(&mut self.positions).is_ok()
        } else {
            next.validate().is_ok()
        };
        if !valid {
            self.flush();
            return;
        }
        if let Some((previous, edit)) = &mut self.pending
            && *previous == key
            && edit.extend_contiguous(&mut next, &mut self.positions)
        {
            return;
        }
        self.flush();
        if !next.is_empty() {
            self.pending = Some((key, next));
        }
    }

    /// Ends the gesture, discarding any changes that returned to their starting value.
    pub fn flush(&mut self) {
        if let Some(edit) = self.flush_edit() {
            (self.record)(self.sink, edit);
        }
    }

    /// Takes the applied edit without recording it or notifying the configured sink.
    pub fn flush_edit(&mut self) -> Option<DocumentEdit> {
        let (_, mut edit) = self.pending.take()?;
        edit.normalize_nonempty();
        (!edit.is_empty()).then_some(edit)
    }

    /// Drops only the pending history entry, without notifying the sink.
    /// The caller owns rollback of any already-applied document mutations.
    pub fn discard_pending_history(&mut self) {
        self.pending = None;
    }

    /// Alias for [`Self::discard_pending_history`]. Applied values stay in the document.
    pub fn cancel(&mut self) {
        self.discard_pending_history();
    }
}

impl<S: ?Sized> Drop for GestureEditCoalescer<'_, S> {
    fn drop(&mut self) {
        self.flush();
    }
}

impl DocumentEdit {
    fn extend_contiguous(
        &mut self,
        next: &mut Self,
        positions: &mut HashMap<TargetRef, usize>,
    ) -> bool {
        if !self.extra_fields.is_empty() || !next.extra_fields.is_empty() || self.path != next.path
        {
            return false;
        }
        // A canonical no-op carries no target changes, e.g. a clamped drag sample.
        if next.changes.is_empty() {
            return true;
        }
        // Validate every overlap before moving either endpoint. A failed merge
        // must leave both the old history entry and the new sample intact.
        if self.changes.iter().any(|change| {
            positions.get(&change.target).is_some_and(|&i| {
                let incoming = &next.changes[i];
                !same_edit_value(&change.after, &incoming.before)
                    || !change.after.same_location(&incoming.after)
            })
        }) {
            return false;
        }
        let document = self.changes[0].target.document;
        if self.changes.iter().all(|c| c.target.document == document)
            && next.changes.iter().all(|c| c.target.document != document)
        {
            return false;
        }
        for change in &mut self.changes {
            if let Some(i) = positions.remove(&change.target) {
                std::mem::swap(&mut change.after, &mut next.changes[i].after);
            }
        }
        if !positions.is_empty() {
            self.changes.extend(
                next.changes
                    .drain(..)
                    .filter(|change| positions.contains_key(&change.target)),
            );
        }
        true
    }
}

/// The canonical applied edit. An empty change list represents a successful no-op.
#[derive(Debug, Clone, PartialEq)]
pub struct EditReceipt {
    pub(crate) applied: DocumentEdit,
}

impl EditReceipt {
    /// Records the canonical edit accepted by a transaction sink.
    pub fn new(applied: DocumentEdit) -> Self {
        Self { applied }
    }

    /// Validates target uniqueness and `EditValue` kind consistency before constructing a receipt.
    pub fn try_new(applied: DocumentEdit) -> Result<Self, WriteRejection> {
        applied.validate()?;
        Ok(Self { applied })
    }

    /// Validates that every target in the receipt is unique and has matching value locations.
    pub fn validate(&self) -> Result<(), WriteRejection> {
        self.applied.validate()
    }

    /// Transfers the canonical edit to the history owner.
    pub fn into_applied(self) -> DocumentEdit {
        self.applied
    }

    /// Canonical changes accepted by the sink, excluding no-op writes.
    pub fn applied(&self) -> &DocumentEdit {
        &self.applied
    }
}

/// A Core sink specialized to reflected document edits and their canonical receipt.
pub type DocumentEditSink<'a> =
    dyn TransactionSink<DocumentEdit, Receipt = EditReceipt, Rejection = WriteRejection> + 'a;

/// A reflection-backed sink for hosts whose object setters can replay accepted values.
/// Hosts with atomic document transactions can implement [`TransactionSink`] directly.
pub struct ReflectedSink<'a>(&'a mut dyn InspectorTargets);

impl<'a> ReflectedSink<'a> {
    /// Borrows the live target resolver for reflected writes and rollback.
    pub fn new(targets: &'a mut dyn InspectorTargets) -> Self {
        Self(targets)
    }
}

impl std::fmt::Debug for ReflectedSink<'_> {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.debug_struct("ReflectedSink").finish_non_exhaustive()
    }
}

impl TransactionSink<DocumentEdit> for ReflectedSink<'_> {
    type Receipt = EditReceipt;
    type Rejection = WriteRejection;

    fn apply(&mut self, mut edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
        edit.preflight(self.0)?;
        if edit.extra_fields.is_empty() {
            let path = edit.path.as_str();
            let mut canonical = Vec::<TargetEdit>::with_capacity(edit.changes.len());
            for mut change in std::mem::take(&mut edit.changes) {
                if same_edit_value(&change.before, &change.after) {
                    continue;
                }
                let mut written = false;
                let result = apply_single_change(self.0, path, &change, &mut written);
                match result {
                    Ok(after) => {
                        change.after = after;
                        if !same_edit_value(&change.before, &change.after) {
                            canonical.push(change);
                        }
                    }
                    Err(issue) => {
                        if written {
                            canonical.push(change);
                        }
                        let restored = rollback_changes(
                            self.0,
                            canonical.iter().rev().map(|applied| (path, applied)),
                        );
                        return Err(rollback_error(issue, restored));
                    }
                }
            }
            edit.changes = canonical;
            return Ok(EditReceipt { applied: edit });
        }

        let mut rollback = Vec::<(SmolStr, TargetEdit)>::new();
        let primary_path = std::mem::take(&mut edit.path);
        let primary_changes = std::mem::take(&mut edit.changes);
        let extra_patches = std::mem::take(&mut edit.extra_fields);

        let mut canonical_patches = Vec::<FieldPatch>::with_capacity(1 + extra_patches.len());
        let all_patches = std::iter::once(FieldPatch {
            path: primary_path,
            changes: primary_changes,
        })
        .chain(extra_patches);

        for patch in all_patches {
            let path = patch.path;
            let mut canonical = Vec::<TargetEdit>::with_capacity(patch.changes.len());
            for mut change in patch.changes {
                if same_edit_value(&change.before, &change.after) {
                    continue;
                }
                let mut written = false;
                let result = apply_single_change(self.0, path.as_str(), &change, &mut written);
                match result {
                    Ok(after) => {
                        change.after = after;
                        if !same_edit_value(&change.before, &change.after) {
                            rollback.push((path.clone(), change.clone()));
                            canonical.push(change);
                        }
                    }
                    Err(issue) => {
                        if written {
                            rollback.push((path.clone(), change));
                        }
                        let restored = rollback_changes(
                            self.0,
                            rollback
                                .iter()
                                .rev()
                                .map(|(p, applied)| (p.as_str(), applied)),
                        );
                        return Err(rollback_error(issue, restored));
                    }
                }
            }
            if !canonical.is_empty() {
                canonical_patches.push(FieldPatch {
                    path,
                    changes: canonical,
                });
            }
        }

        if let Some(first) = canonical_patches.first() {
            let _ = first;
            let mut iter = canonical_patches.into_iter();
            let first = iter.next().expect("nonempty canonical patches");
            edit.path = first.path;
            edit.changes = first.changes;
            edit.extra_fields = iter.collect();
        }
        Ok(EditReceipt { applied: edit })
    }
}

fn apply_single_change(
    targets: &mut dyn InspectorTargets,
    path: &str,
    change: &TargetEdit,
    written: &mut bool,
) -> Result<EditValue, WriteRejection> {
    targets
        .resolve_mut(change.target)
        .ok_or_else(target_unavailable)
        .and_then(|object| {
            if !change
                .before
                .read_like(object, path)
                .is_some_and(|actual| same_edit_value(&actual, &change.before))
            {
                return Err(field_conflict());
            }
            change.after.apply(object, path)?;
            *written = true;
            change
                .after
                .read_like(object, path)
                .ok_or_else(|| rejection("field.unavailable", "The reflected value is unavailable"))
        })
}

fn rollback_changes<'a>(
    targets: &mut dyn InspectorTargets,
    applied: impl Iterator<Item = (&'a str, &'a TargetEdit)>,
) -> bool {
    let mut restored = true;
    for (path, change) in applied {
        restored &= targets.resolve_mut(change.target).is_some_and(|object| {
            change.before.apply(object, path).is_ok()
                && change
                    .before
                    .read_like(object, path)
                    .is_some_and(|actual| same_edit_value(&actual, &change.before))
        });
    }
    restored
}

fn rollback_error(issue: WriteRejection, restored: bool) -> WriteRejection {
    if restored {
        issue
    } else {
        rejection(
            "edit.rollback_failed",
            format_smolstr!("{}; some targets could not be restored", issue.message()),
        )
    }
}

/// Records the canonical edits accepted by a document transaction sink.
pub struct HistorySink<'h, 's, 'd, T> {
    history: &'h mut EditHistory<T>,
    sink: &'s mut DocumentEditSink<'d>,
}

impl<'h, 's, 'd, T> HistorySink<'h, 's, 'd, T> {
    /// Wraps a host sink and records successful, nonempty canonical edits.
    pub fn new(history: &'h mut EditHistory<T>, sink: &'s mut DocumentEditSink<'d>) -> Self {
        Self { history, sink }
    }
}

impl<T> std::fmt::Debug for HistorySink<'_, '_, '_, T> {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.debug_struct("HistorySink").finish_non_exhaustive()
    }
}

impl<T: From<DocumentEdit>> TransactionSink<DocumentEdit> for HistorySink<'_, '_, '_, T> {
    type Receipt = EditReceipt;
    type Rejection = WriteRejection;

    fn apply(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
        edit.validate()?;
        let receipt = self.sink.apply(edit)?;
        receipt.validate()?;
        if !receipt.applied.is_empty() {
            self.history.push_with(
                receipt.applied.label.clone(),
                [receipt.applied.clone().into()],
                MergeMode::Disable,
                true,
            );
        }
        Ok(receipt)
    }
}

fn same_f64(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

fn same_f32(a: f32, b: f32) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

/// Total equality for baseline comparisons that treats `NaN == NaN` so corrupted
/// floating-point fields can still be overwritten with finite values.
pub(crate) fn same_ui_value(a: &UiValue, b: &UiValue) -> bool {
    match (a, b) {
        (UiValue::F64(x), UiValue::F64(y)) => same_f64(*x, *y),
        (UiValue::Vec2(x), UiValue::Vec2(y)) => x.iter().zip(y).all(|(a, b)| same_f32(*a, *b)),
        (UiValue::Vec3(x), UiValue::Vec3(y)) => x.iter().zip(y).all(|(a, b)| same_f32(*a, *b)),
        (UiValue::Vec4(x), UiValue::Vec4(y)) => x.iter().zip(y).all(|(a, b)| same_f32(*a, *b)),
        (UiValue::Color(x), UiValue::Color(y)) => x
            .to_array()
            .into_iter()
            .zip(y.to_array())
            .all(|(a, b)| same_f32(a, b)),
        (UiValue::List(x), UiValue::List(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(a, b)| same_ui_value(a, b))
        }
        (UiValue::Object(x), UiValue::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && same_ui_value(va, vb))
        }
        (UiValue::Length(x), UiValue::Length(y)) => match (x, y) {
            (Length::Px(a), Length::Px(b)) | (Length::Percent(a), Length::Percent(b)) => {
                same_f32(*a, *b)
            }
            _ => x == y,
        },
        _ => a == b,
    }
}

pub(crate) fn same_opt_ui_value(a: Option<&UiValue>, b: Option<&UiValue>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => same_ui_value(a, b),
        (None, None) => true,
        _ => false,
    }
}

pub(crate) fn same_edit_value(a: &EditValue, b: &EditValue) -> bool {
    match (a, b) {
        (EditValue::Field(x), EditValue::Field(y)) => same_ui_value(x, y),
        (EditValue::Override(x), EditValue::Override(y)) => {
            same_opt_ui_value(x.as_ref(), y.as_ref())
        }
        (
            EditValue::Keyframe {
                address: a1,
                value: v1,
            },
            EditValue::Keyframe {
                address: a2,
                value: v2,
            },
        ) => a1 == a2 && same_opt_ui_value(v1.as_ref(), v2.as_ref()),
        _ => false,
    }
}

pub(crate) fn rejection(code: &str, message: impl Into<SmolStr>) -> WriteRejection {
    WriteRejection::new(code.into(), message.into())
}

pub(crate) fn target_unavailable() -> WriteRejection {
    rejection("target.unavailable", "The target or document is closed")
}

fn field_conflict() -> WriteRejection {
    rejection("edit.conflict", "The field changed during the edit")
}
