use super::*;
use std::fmt;

/// Packet admission, projection or transaction failure.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AiError {
    /// Foreign store, missing document or mismatched view.
    WrongDocument,
    /// The host must supply a reachable, identical snapshot.
    UnavailableBase(u64),
    /// Invalid UTF-8 or line ending boundary, or inverted range.
    InvalidRange,
    /// No begin packet for this hunk.
    UnknownHunk(AiHunkId),
    /// A packet cannot be applied in this phase.
    InvalidTransition(AiHunkId),
    /// The same sequence number carried another payload.
    ConflictingDuplicatePacket {
        /// Affected hunk.
        hunk_id: AiHunkId,
        /// Repeated sequence.
        seq: StreamSeq,
    },
    /// Too many pending packets or bytes. Deliver the missing packet first.
    ReorderBufferFull {
        /// Affected hunk.
        hunk_id: AiHunkId,
    },
    /// A retained packet, text or hunk limit was reached.
    StreamBudgetExceeded,
    /// The last ordinal is reserved for a finish or cancellation.
    SequenceExhausted,
    /// Citation identity already used.
    DuplicateCitation(CitationId),
    /// The selection is incomplete, touches another edit or no longer matches.
    UnresolvedConflict {
        /// Conflict classification, absent for unfinished or pending edits.
        reason: Option<ConflictReason>,
        /// First blocking hunk.
        hunk_id: AiHunkId,
    },
    /// The editor rejected the request before publication.
    Transaction(fret_editor_core::TransactionError),
    /// The parent rejected a reservation or the supplied geometry is invalid.
    BandRejected,
}
impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AI edit failed: {self:?}")
    }
}
impl std::error::Error for AiError {}
impl From<fret_editor_core::TransactionError> for AiError {
    fn from(e: fret_editor_core::TransactionError) -> Self {
        Self::Transaction(e)
    }
}
