//! Revision-guarded workspace edits.
use crate::LspClientState;
use fret_editor_core::{
    BatchCommitError, BatchCommitReceipt, BatchEdit, EditOrigin, EditorStore, Transaction,
};
use ls_types::{DocumentChangeOperation, DocumentChanges, OneOf, Uri, WorkspaceEdit};

/// Failure before publishing any participant.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkspaceEditError {
    /// The connection no longer accepts edits.
    #[error("connection is not running")]
    NotRunning,
    /// Untracked or closed target.
    #[error("document is not open: {0:?}")]
    MissingDocument(Uri),
    /// Versioned edit targets another server snapshot.
    #[error("server version changed: {0:?}")]
    VersionMismatch(Uri),
    /// Local target diverged.
    #[error("editor revision changed: {0:?}")]
    RevisionMismatch(Uri),
    /// Invalid or overlapping text ranges.
    #[error("invalid edit: {0:?}")]
    InvalidTextEdit(Uri),
    /// Host-managed file operation.
    #[error("file operations require host support")]
    UnsupportedResourceOperation,
    /// Atomic store validation failed.
    #[error(transparent)]
    Batch(#[from] BatchCommitError),
}
impl LspClientState {
    /// Validate the entire edit under exclusive access, then publish one reversible batch.
    pub fn apply_workspace_edit(
        &self,
        store: &mut EditorStore,
        edit: &WorkspaceEdit,
    ) -> Result<BatchCommitReceipt, WorkspaceEditError> {
        use WorkspaceEditError::*;
        self.running().map_err(|_| WorkspaceEditError::NotRunning)?;
        let mut batch = Vec::new();
        let mut plan = |uri: &Uri, version: Option<i32>, edits: Vec<&ls_types::TextEdit>| {
            let tracked = self
                .document(uri)
                .ok_or_else(|| MissingDocument(uri.clone()))?;
            if version.is_some_and(|v| v != tracked.lsp_version()) {
                return Err(VersionMismatch(uri.clone()));
            }
            let key = tracked.key();
            let doc = store
                .document(key)
                .ok_or_else(|| MissingDocument(uri.clone()))?;
            if !tracked.matches(store) {
                return Err(RevisionMismatch(uri.clone()));
            }
            let rope = doc.rope();
            let edits = crate::codec::ordered_edits(rope, edits.into_iter().cloned())
                .ok_or_else(|| InvalidTextEdit(uri.clone()))?;
            let changes = fret_editor_core::ChangeSet::from_edits(
                rope.len_bytes(),
                edits
                    .iter()
                    .map(|(r, t)| fret_editor_core::TextEdit::replace(r.start, r.end, t)),
            )
            .map_err(|_| InvalidTextEdit(uri.clone()))?;
            if !changes.is_empty() {
                batch.push(BatchEdit::new(
                    key,
                    doc.revision(),
                    Transaction::new(changes, EditOrigin::LspApply, 0),
                ));
            }
            Ok(())
        };
        if let Some(changes) = &edit.document_changes {
            let mut document = |d: &ls_types::TextDocumentEdit| {
                plan(
                    &d.text_document.uri,
                    d.text_document.version,
                    d.edits
                        .iter()
                        .map(|e| match e {
                            OneOf::Left(t) => t,
                            OneOf::Right(t) => &t.text_edit,
                        })
                        .collect(),
                )
            };
            match changes {
                DocumentChanges::Edits(ds) => {
                    for d in ds {
                        document(d)?;
                    }
                }
                DocumentChanges::Operations(ops) => {
                    for op in ops {
                        let DocumentChangeOperation::Edit(d) = op else {
                            return Err(UnsupportedResourceOperation);
                        };
                        document(d)?;
                    }
                }
            }
        } else if let Some(changes) = &edit.changes {
            for (uri, edits) in changes {
                plan(uri, None, edits.iter().collect())?;
            }
        }
        Ok(store.commit_batch(batch)?)
    }
}
