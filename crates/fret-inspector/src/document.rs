#[cfg(feature = "color")]
use fret_render::Color;

#[cfg(feature = "color")]
use crate::ColorEditTarget;
#[cfg(feature = "asset")]
use crate::asset::AssetCatalog;
use crate::{
    DocumentEdit, EditHistory, EditReceipt, HistorySink, InspectorTargets, ReflectedSink,
    TransactionSink, WriteRejection,
};

/// Read-only reflection and host-owned transactions for an inspector session.
pub trait InspectorDocument {
    /// Borrows the resolver used to read the selected objects.
    fn targets(&self) -> &dyn InspectorTargets;

    /// Apply atomically, record any undo history from the canonical nonempty edit,
    /// and expose accepted values through [`Self::targets`] before returning.
    fn apply_edit(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection>;

    /// Supplies project assets for reference checks when a catalog is available.
    #[cfg(feature = "asset")]
    fn asset_catalog(&self) -> Option<&AssetCatalog> {
        None
    }

    /// Mirror a live popup draft into a transient host preview. Clear the preview
    /// on None so the accepted document shows through after cancellation or commit.
    /// Keep reflected values and history independent of this overlay.
    #[cfg(feature = "color")]
    fn color_preview(&mut self, _target: &ColorEditTarget, _preview: Option<Color>) {}

    /// Mirror a live non-color edit draft into a transient host preview without
    /// mutating accepted reflected values or recording undo history.
    fn preview_edit(&mut self, _edit: &DocumentEdit) {}
}

/// Adapts reflection setters and a host history to the document protocol.
pub struct ReflectedDocument<'a, T = DocumentEdit> {
    targets: &'a mut dyn InspectorTargets,
    history: &'a mut EditHistory<T>,
    #[cfg(feature = "asset")]
    catalog: Option<&'a AssetCatalog>,
}

impl<'a, T> ReflectedDocument<'a, T> {
    /// Binds reflected objects and their undo history for the lifetime of the adapter.
    pub fn new(targets: &'a mut dyn InspectorTargets, history: &'a mut EditHistory<T>) -> Self {
        Self {
            targets,
            history,
            #[cfg(feature = "asset")]
            catalog: None,
        }
    }

    /// Uses the supplied catalog to resolve asset references in this document.
    #[cfg(feature = "asset")]
    pub fn with_catalog(mut self, catalog: &'a AssetCatalog) -> Self {
        self.catalog = Some(catalog);
        self
    }
}

impl ReflectedDocument<'_, DocumentEdit> {
    /// Replays the most recent undo entry against the reflected targets in reverse order.
    /// Rolls back earlier commands in the entry if a later command is rejected.
    pub fn undo(&mut self) -> Result<bool, WriteRejection> {
        let targets = &mut *self.targets;
        self.history.try_undo(|commands| {
            replay_edits(targets, commands.iter().rev().map(DocumentEdit::reversed))
        })
    }

    /// Replays the most recent redo entry against the reflected targets in forward order.
    /// Rolls back earlier commands in the entry if a later command is rejected.
    pub fn redo(&mut self) -> Result<bool, WriteRejection> {
        let targets = &mut *self.targets;
        self.history
            .try_redo(|commands| replay_edits(targets, commands.iter().cloned()))
    }
}

fn replay_edits(
    targets: &mut dyn InspectorTargets,
    edits: impl IntoIterator<Item = DocumentEdit>,
) -> Result<(), WriteRejection> {
    let mut applied = Vec::new();
    for edit in edits {
        match ReflectedSink::new(targets).apply(edit) {
            Ok(receipt) => applied.push(receipt.into_applied()),
            Err(issue) => {
                let mut restored = true;
                for done in applied.iter().rev() {
                    restored &= ReflectedSink::new(targets).apply(done.reversed()).is_ok();
                }
                return Err(if restored {
                    issue
                } else {
                    crate::transaction::rejection(
                        "edit.rollback_failed",
                        smol_str::format_smolstr!(
                            "{}; some targets could not be restored",
                            issue.message()
                        ),
                    )
                });
            }
        }
    }
    Ok(())
}

impl<T> std::fmt::Debug for ReflectedDocument<'_, T> {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output
            .debug_struct("ReflectedDocument")
            .finish_non_exhaustive()
    }
}

impl<T: From<DocumentEdit>> InspectorDocument for ReflectedDocument<'_, T> {
    fn targets(&self) -> &dyn InspectorTargets {
        self.targets
    }

    fn apply_edit(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
        HistorySink::new(self.history, &mut ReflectedSink::new(self.targets)).apply(edit)
    }

    #[cfg(feature = "asset")]
    fn asset_catalog(&self) -> Option<&AssetCatalog> {
        self.catalog
    }
}

pub(crate) struct DocumentSink<'a>(pub(crate) &'a mut dyn InspectorDocument);

impl TransactionSink<DocumentEdit> for DocumentSink<'_> {
    type Receipt = EditReceipt;
    type Rejection = WriteRejection;

    fn apply(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
        self.0.apply_edit(edit)
    }
}
