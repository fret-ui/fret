use std::collections::{HashMap, HashSet};

use fret_base::WriteRejection;
pub use fret_core::behaviors::edit_session::TransactionSink;
pub use fret_core::behaviors::history::{EditHistory, HistoryEntry, MergeMode};
use fret_core::input::ContextDomain;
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
        ContextDomain(format_smolstr!("document.{}", self.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TargetRef {
    pub document: DocumentId,
    pub target: TargetId,
}

/// Resolves stable handles independently of the selection. Closing a document retires its handles.
pub trait InspectorTargets {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect>;
    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect>;
}

/// The part of a reflected field owned by an edit. `Override(None)` inherits the live base value.
#[derive(Debug, Clone, PartialEq)]
pub enum EditValue {
    Field(UiValue),
    Override(Option<UiValue>),
    Keyframe {
        address: KeyframeAddress,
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
                return object
                    .try_set_field(path, value.clone())
                    .map_err(|issue| WriteRejection {
                        code: issue.code,
                        message: issue.message,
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

#[derive(Debug, Clone, PartialEq)]
pub struct TargetEdit {
    pub target: TargetRef,
    pub before: EditValue,
    pub after: EditValue,
}

/// One gesture or command against a captured set of targets. Each keyframe change carries
/// its captured address through commit and history replay.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentEdit {
    pub label: SmolStr,
    pub path: SmolStr,
    pub changes: Vec<TargetEdit>,
}

impl DocumentEdit {
    pub fn reversed(&self) -> Self {
        Self {
            label: self.label.clone(),
            path: self.path.clone(),
            changes: self
                .changes
                .iter()
                .rev()
                .map(|change| TargetEdit {
                    target: change.target,
                    before: change.after.clone(),
                    after: change.before.clone(),
                })
                .collect(),
        }
    }

    fn preflight(&self, targets: &dyn InspectorTargets) -> Result<(), WriteRejection> {
        let path = self.path.as_str();
        let mut seen = HashSet::with_capacity(self.changes.len());
        for change in &self.changes {
            if !seen.insert(change.target) || !change.before.same_location(&change.after) {
                return Err(rejection("edit.invalid", "Invalid document edit"));
            }
            let object = targets
                .resolve(change.target)
                .ok_or_else(target_unavailable)?;
            if change.before.read_like(object, path).as_ref() != Some(&change.before) {
                return Err(field_conflict());
            }
            if change.before != change.after && !change.after.write_spec().preflight(object, path) {
                return Err(rejection(
                    "field.rejected",
                    object.read_only_reason(path).unwrap_or_else(|| {
                        format_smolstr!("The field does not accept this edit: {path}")
                    }),
                ));
            }
        }
        Ok(())
    }
}

/// Records contiguous, already applied [`EditReceipt`]s as one undoable command per gesture.
/// Pass each receipt from the document sink directly to [`Self::push`]. Use a fresh gesture
/// token on pointer down and advance the selection epoch whenever the selection changes.
/// The last entry is recorded on [`Self::flush`] or drop, before the history can be reused.
#[derive(Debug)]
pub struct GestureEditCoalescer<'a> {
    history: &'a mut EditHistory<DocumentEdit>,
    pending: Option<((u64, u64), DocumentEdit)>,
}

impl<'a> GestureEditCoalescer<'a> {
    pub fn new(history: &'a mut EditHistory<DocumentEdit>) -> Self {
        Self {
            history,
            pending: None,
        }
    }

    /// A changed identity, field, target set or value chain starts a separate entry.
    pub fn push(&mut self, selection_epoch: u64, gesture: u64, receipt: EditReceipt) {
        let key = (selection_epoch, gesture);
        let mut next = receipt.applied;
        if let Some((previous, edit)) = &mut self.pending
            && *previous == key
            && edit.extend_contiguous(&mut next)
        {
            return;
        }
        self.flush();
        if !next.changes.is_empty() {
            self.pending = Some((key, next));
        }
    }

    /// Ends the gesture, discarding any changes that returned to their starting value.
    pub fn flush(&mut self) {
        if let Some((_, mut edit)) = self.pending.take() {
            edit.changes.retain(|change| change.before != change.after);
            if !edit.changes.is_empty() {
                self.history
                    .push_with(edit.label.clone(), [edit], MergeMode::Disable, true);
            }
        }
    }
}

impl Drop for GestureEditCoalescer<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

impl DocumentEdit {
    fn extend_contiguous(&mut self, next: &mut Self) -> bool {
        if self.path != next.path {
            return false;
        }
        // A canonical no-op carries no target changes, e.g. a clamped drag sample.
        if next.changes.is_empty() {
            return true;
        }
        if self.changes.len() != next.changes.len() {
            return false;
        }
        // TargetRef includes the document. Check the entire set before updating any
        // endpoint, even when the selection was enumerated in a different order.
        let mut pairs = self.changes.iter().zip(&next.changes);
        if pairs.clone().all(|(a, b)| a.target == b.target) {
            if !pairs.all(|(a, b)| a.after == b.before && b.before.same_location(&b.after)) {
                return false;
            }
            for (a, b) in self.changes.iter_mut().zip(&mut next.changes) {
                std::mem::swap(&mut a.after, &mut b.after);
            }
            return true;
        }
        let mut positions = HashMap::with_capacity(self.changes.len());
        for (i, change) in self.changes.iter().enumerate() {
            if positions.insert(change.target, i).is_some() {
                return false;
            }
        }
        let mut order = Vec::with_capacity(next.changes.len());
        for change in &next.changes {
            let Some(i) = positions.remove(&change.target) else {
                return false;
            };
            if self.changes[i].after != change.before || !change.before.same_location(&change.after)
            {
                return false;
            }
            order.push(i);
        }
        for (i, change) in order.into_iter().zip(&mut next.changes) {
            std::mem::swap(&mut self.changes[i].after, &mut change.after);
        }
        true
    }
}

/// The canonical applied edit. An empty change list represents a successful no-op.
#[derive(Debug, Clone, PartialEq)]
pub struct EditReceipt {
    pub applied: DocumentEdit,
}

/// A Core sink specialized to reflected document edits and their canonical receipt.
pub type DocumentEditSink<'a> =
    dyn TransactionSink<DocumentEdit, Receipt = EditReceipt, Rejection = WriteRejection> + 'a;

/// A reflection-backed sink for hosts whose object setters can replay accepted values.
/// Hosts with atomic document transactions can implement [`TransactionSink`] directly.
pub struct ReflectedSink<'a>(pub &'a mut dyn InspectorTargets);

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
        let path = edit.path.as_str();
        let mut canonical = Vec::<TargetEdit>::with_capacity(edit.changes.len());
        for mut change in std::mem::take(&mut edit.changes) {
            if change.before == change.after {
                continue;
            }
            let mut written = false;
            let result = self
                .0
                .resolve_mut(change.target)
                .ok_or_else(target_unavailable)
                .and_then(|object| {
                    if change.before.read_like(object, path).as_ref() != Some(&change.before) {
                        return Err(field_conflict());
                    }
                    change.after.apply(object, path)?;
                    written = true;
                    change.after.read_like(object, path).ok_or_else(|| {
                        rejection("field.unavailable", "The reflected value is unavailable")
                    })
                });
            match result {
                Ok(after) => {
                    change.after = after;
                    if change.before != change.after {
                        canonical.push(change);
                    }
                }
                Err(issue) => {
                    if written {
                        canonical.push(change);
                    }
                    let mut restored = true;
                    for applied in canonical.iter().rev() {
                        restored &= self.0.resolve_mut(applied.target).is_some_and(|object| {
                            applied.before.apply(object, path).is_ok()
                                && applied.before.read_like(object, path).as_ref()
                                    == Some(&applied.before)
                        });
                    }
                    return Err(if restored {
                        issue
                    } else {
                        rejection(
                            "edit.rollback_failed",
                            format_smolstr!(
                                "{}; some targets could not be restored",
                                issue.message
                            ),
                        )
                    });
                }
            }
        }
        edit.changes = canonical;
        Ok(EditReceipt { applied: edit })
    }
}

/// Records the canonical edits accepted by a document transaction sink.
pub struct HistorySink<'a, T> {
    history: &'a mut EditHistory<T>,
    sink: &'a mut DocumentEditSink<'a>,
}

impl<'a, T> HistorySink<'a, T> {
    /// Wraps a host sink and records successful, nonempty canonical edits.
    pub fn new(history: &'a mut EditHistory<T>, sink: &'a mut DocumentEditSink<'a>) -> Self {
        Self { history, sink }
    }
}

impl<T> std::fmt::Debug for HistorySink<'_, T> {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.debug_struct("HistorySink").finish_non_exhaustive()
    }
}

impl<T: From<DocumentEdit>> TransactionSink<DocumentEdit> for HistorySink<'_, T> {
    type Receipt = EditReceipt;
    type Rejection = WriteRejection;

    fn apply(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
        let receipt = self.sink.apply(edit)?;
        if !receipt.applied.changes.is_empty() {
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

pub(crate) fn rejection(code: &str, message: impl Into<SmolStr>) -> WriteRejection {
    WriteRejection {
        code: code.into(),
        message: message.into(),
    }
}

pub(crate) fn target_unavailable() -> WriteRejection {
    rejection("target.unavailable", "The target or document is closed")
}

fn field_conflict() -> WriteRejection {
    rejection("edit.conflict", "The field changed during the edit")
}
