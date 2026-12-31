use fret_render::Color;

use crate::{
    ColorEditTarget, DocumentEdit, EditHistory, EditReceipt, HistorySink, InspectorTargets,
    ReflectedSink, TransactionSink, WriteRejection, asset::AssetCatalog,
};

/// Read-only reflection and host-owned transactions for an inspector session.
pub trait InspectorDocument {
    /// Borrows the resolver used to read the selected objects.
    fn targets(&self) -> &dyn InspectorTargets;

    /// Apply atomically, record any undo history from the canonical nonempty edit,
    /// and expose accepted values through [`Self::targets`] before returning.
    fn apply_edit(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection>;

    /// Supplies project assets for reference checks when a catalog is available.
    fn asset_catalog(&self) -> Option<&AssetCatalog> {
        None
    }

    /// Mirror a live popup draft into a transient host preview. Clear the preview
    /// on None so the accepted document shows through after cancellation or commit.
    /// Keep reflected values and history independent of this overlay.
    fn color_preview(&mut self, _target: &ColorEditTarget, _preview: Option<Color>) {}
}

/// Adapts reflection setters and a host history to the document protocol.
pub struct ReflectedDocument<'a, T = DocumentEdit> {
    targets: &'a mut dyn InspectorTargets,
    history: &'a mut EditHistory<T>,
    catalog: Option<&'a AssetCatalog>,
}

impl<'a, T> ReflectedDocument<'a, T> {
    /// Binds reflected objects and their undo history for the lifetime of the adapter.
    pub fn new(targets: &'a mut dyn InspectorTargets, history: &'a mut EditHistory<T>) -> Self {
        Self {
            targets,
            history,
            catalog: None,
        }
    }

    /// Uses the supplied catalog to resolve asset references in this document.
    pub fn with_catalog(mut self, catalog: &'a AssetCatalog) -> Self {
        self.catalog = Some(catalog);
        self
    }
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
