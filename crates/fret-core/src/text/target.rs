//! Host-independent text input, revision fencing and accessible text windows.
//! All document coordinates are absolute unless explicitly marked relative.

use super::{Affinity, BeforeInputText, SemanticTextRun, TextDecorationStyle, Utf16Range};
use crate::{SeatStamp, tree::accessors};
use fret_render::Rect;

/// Identifies an input attachment including seat retirement.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextTargetStamp {
    /// Stable editor identity.
    pub target_id: u64,
    /// Changes whenever an input attachment is replaced.
    pub session_gen: u64,
    /// Owning seat and generation.
    pub seat: SeatStamp,
}

impl TextTargetStamp {
    /// Captures the live seat at session creation.
    pub const fn new(target_id: u64, session_gen: u64, seat: SeatStamp) -> Self {
        Self {
            target_id,
            session_gen,
            seat,
        }
    }
}

/// Document and published excerpt identity.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextContentStamp {
    /// Stable document identity.
    pub doc_id: u64,
    /// Revision of document text.
    pub doc_rev: u64,
    /// Absolute UTF-8 offset of the excerpt.
    pub window_origin_byte: usize,
    /// Revision of the projected text, including uncommitted splices.
    pub window_rev: u64,
}

impl TextContentStamp {
    /// Captures a document window.
    pub const fn new(doc_id: u64, doc_rev: u64, window_origin_byte: usize) -> Self {
        Self {
            doc_id,
            doc_rev,
            window_origin_byte,
            window_rev: 0,
        }
    }
    /// Fence absolute ranges when marked text changes independently of the document.
    pub const fn with_window_revision(mut self, revision: u64) -> Self {
        self.window_rev = revision;
        self
    }
}

/// Selection and preedit can change without a document edit.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextCompositionStamp {
    /// Primary selection generation.
    pub selection_gen: u64,
    /// Composition incarnation and update generation.
    pub composition_gen: u64,
}

impl TextCompositionStamp {
    /// Captures selection and composition generations.
    pub const fn new(selection_gen: u64, composition_gen: u64) -> Self {
        Self {
            selection_gen,
            composition_gen,
        }
    }
}

/// Geometry can change without invalidating document input.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextGeometryStamp {
    /// Layout generation.
    pub layout_gen: u64,
    /// Surface presentation generation.
    pub presentation_gen: u64,
}

impl TextGeometryStamp {
    /// Captures the layout and its presented transform.
    pub const fn new(layout_gen: u64, presentation_gen: u64) -> Self {
        Self {
            layout_gen,
            presentation_gen,
        }
    }
}

/// Independently comparable credentials of a published input window.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextInputStamp {
    /// Attachment credentials.
    pub target: TextTargetStamp,
    /// Text and excerpt identity.
    pub content: TextContentStamp,
    /// Primary selection and preedit identity.
    pub composition: TextCompositionStamp,
    /// Presented geometry identity.
    pub geometry: TextGeometryStamp,
}

impl TextInputStamp {
    /// Combines the four independent generations.
    pub const fn new(
        target: TextTargetStamp,
        content: TextContentStamp,
        composition: TextCompositionStamp,
        geometry: TextGeometryStamp,
    ) -> Self {
        Self {
            target,
            content,
            composition,
            geometry,
        }
    }
}

/// Reason a query or mutation could not be served.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TextInputError {
    /// No attached target.
    #[error("text target unavailable")]
    Unavailable,
    /// Attachment or seat expired.
    #[error("stale text session")]
    StaleSession,
    /// Document revision or excerpt changed.
    #[error("stale document window")]
    StaleContent,
    /// Selection or preedit changed.
    #[error("stale composition")]
    StaleComposition,
    /// Invalid endpoint or split scalar.
    #[error("invalid text boundary")]
    InvalidBoundary,
    /// Requested data is outside the projection.
    #[error("outside text window")]
    OutOfWindow,
    /// Mutation of a read-only target.
    #[error("read-only text")]
    ReadOnly,
    /// The privacy policy prevents the operation.
    #[error("protected text")]
    Protected,
    /// Layout must settle before answering.
    #[error("layout pending")]
    PendingLayout,
    /// Target policy rejected the operation.
    #[error("input rejected")]
    Rejected,
}

/// Purpose of a non-exportable target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtectedTextPurpose {
    /// Password entry.
    Password,
    /// Other secret material.
    Secret,
}

/// Public presentation policy for protected input. Neither policy exports text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextRedactionPolicy {
    /// Omit the public value.
    #[default]
    Omit,
    /// Permit a fixed placeholder independent of length.
    FixedPlaceholder,
}

/// Protected projection constructed directly from geometry and attachment state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProtectedTextInputProjection {
    edit_stamp: TextInputStamp,
    caret_rect: Rect,
    purpose: ProtectedTextPurpose,
    redaction: TextRedactionPolicy,
}

impl ProtectedTextInputProjection {
    /// Captures only non-text state, omitting the value by default.
    pub fn new(
        mut edit_stamp: TextInputStamp,
        caret_rect: Rect,
        purpose: ProtectedTextPurpose,
    ) -> Self {
        edit_stamp.content.window_origin_byte = 0;
        Self {
            edit_stamp,
            caret_rect,
            purpose,
            redaction: TextRedactionPolicy::Omit,
        }
    }

    /// Sets the presentation policy.
    #[must_use]
    pub fn with_redaction(mut self, policy: TextRedactionPolicy) -> Self {
        self.redaction = policy;
        self
    }

    accessors! {
        /// Mutation credentials with no document window or offset.
        pub fn edit_stamp(&self) -> TextInputStamp = self.edit_stamp;
        /// Attachment credentials.
        pub fn target_stamp(&self) -> TextTargetStamp = self.edit_stamp.target;
        /// Presented geometry credentials.
        pub fn geometry_stamp(&self) -> TextGeometryStamp = self.edit_stamp.geometry;
        /// Caret in surface coordinates.
        pub fn caret_rect(&self) -> Rect = self.caret_rect;
        /// Non-exportable target kind.
        pub fn purpose(&self) -> ProtectedTextPurpose = self.purpose;
        /// Public presentation policy.
        pub fn redaction(&self) -> TextRedactionPolicy = self.redaction;
    }
}

/// Semantic emphasis of an IME segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreeditClauseStyle {
    /// Unconverted input.
    Raw,
    /// Converted text.
    Converted,
    /// Active conversion candidate.
    TargetSelected,
    /// Invalid conversion.
    Error,
}

/// A segment relative to the start of the marked string, in UTF-16 units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreeditClause {
    range: Utf16Range,
    style: PreeditClauseStyle,
    underline: TextDecorationStyle,
}

impl PreeditClause {
    /// Records a relative segment with semantic and visual emphasis.
    pub fn new(
        range: Utf16Range,
        style: PreeditClauseStyle,
        underline: TextDecorationStyle,
    ) -> Self {
        Self {
            range,
            style,
            underline,
        }
    }

    accessors! {
        /// Relative UTF-16 endpoints.
        pub fn range(&self) -> Utf16Range = self.range;
        /// Conversion state.
        pub fn style(&self) -> PreeditClauseStyle = self.style;
        /// Underline pattern.
        pub fn underline(&self) -> TextDecorationStyle = self.underline;
    }
}

/// Active composition in the projected document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkedRange {
    range: Utf16Range,
    clauses: Vec<PreeditClause>,
}

impl MarkedRange {
    /// Creates an absolute UTF-16 range with relative clauses.
    pub fn new(range: Utf16Range, clauses: Vec<PreeditClause>) -> Self {
        Self { range, clauses }
    }

    accessors! {
        /// Absolute UTF-16 endpoints.
        pub fn range(&self) -> Utf16Range = self.range;
        /// Segments relative to the mark.
        pub fn clauses(&self) -> &[PreeditClause] = &self.clauses;
    }
}

/// Public surrounding text. Producers choose a window within their transport budget.
#[derive(Clone, Debug)]
pub struct PublicTextInputProjection {
    stamp: TextInputStamp,
    text: String,
    window_origin_utf16: usize,
    selection_bytes: [usize; 2],
    selection_utf16: [usize; 2],
    marked: Option<MarkedRange>,
    caret_rect: Rect,
    composition_rect: Option<Rect>,
    clipped: bool,
    multiline: bool,
    readonly: bool,
    linked_targets: bool,
    committed_target: Option<Utf16Range>,
}

impl PublicTextInputProjection {
    /// Record the source interval hidden by a projected preedit.
    #[must_use]
    pub fn with_committed_target(mut self, range: Utf16Range) -> Self {
        self.committed_target = Some(range);
        self
    }
    /// Absolute source interval for a selection or composition commit.
    pub fn committed_target(&self) -> Utf16Range {
        let [a, b] = self.selection_utf16;
        self.committed_target
            .unwrap_or(Utf16Range::new(a.min(b), a.max(b)))
    }
    /// Indicate that one input may also edit ranges outside the primary selection.
    #[must_use]
    pub fn with_linked_targets(mut self, linked: bool) -> Self {
        self.linked_targets = linked;
        self
    }
    /// Whether secondary ranges participate in the input transaction.
    pub fn has_linked_targets(&self) -> bool {
        self.linked_targets
    }
    /// Verifies a bounded UTF-8 excerpt and derives directed absolute UTF-16 endpoints
    /// from absolute anchor and focus bytes, preventing inconsistent offset pairs.
    pub fn new(
        stamp: TextInputStamp,
        text: String,
        window_origin_utf16: usize,
        selection_bytes: [usize; 2],
        max_bytes: usize,
    ) -> Result<Self, TextInputError> {
        use TextInputError::*;
        if text.len() > max_bytes {
            return Err(OutOfWindow);
        }
        let origin = stamp.content.window_origin_byte;
        origin.checked_add(text.len()).ok_or(InvalidBoundary)?;
        window_origin_utf16
            .checked_add(text.encode_utf16().count())
            .ok_or(InvalidBoundary)?;
        let [a, b] = selection_bytes.map(|byte| {
            let local = byte
                .checked_sub(origin)
                .filter(|i| *i <= text.len())
                .ok_or(OutOfWindow)?;
            let prefix = text.get(..local).ok_or(InvalidBoundary)?;
            Ok(window_origin_utf16 + prefix.encode_utf16().count())
        });
        Ok(Self {
            stamp,
            text,
            window_origin_utf16,
            selection_bytes,
            selection_utf16: [a?, b?],
            marked: None,
            caret_rect: Rect::default(),
            composition_rect: None,
            clipped: false,
            multiline: false,
            readonly: false,
            linked_targets: false,
            committed_target: None,
        })
    }

    /// Checks the marked range against the window and clauses against the mark.
    pub fn with_marked(mut self, marked: MarkedRange) -> Result<Self, TextInputError> {
        let local = |i: usize| {
            i.checked_sub(self.window_origin_utf16)
                .ok_or(TextInputError::OutOfWindow)
        };
        let range = Utf16Range::new(local(marked.range.start)?, local(marked.range.end)?);
        let bytes =
            super::ime::byte_range(&self.text, range).ok_or(TextInputError::InvalidBoundary)?;
        if !marked.clauses.is_empty() {
            // Clause order carries precedence. Index scalar stops once, keeping
            // CR and LF separate even when the OS mark spans a joined break.
            let text = &self.text[bytes];
            let mut boundaries = Vec::with_capacity(text.len() + 1);
            boundaries.push(true);
            for ch in text.chars() {
                if ch.len_utf16() == 2 {
                    boundaries.push(false);
                }
                boundaries.push(true);
            }
            for clause in &marked.clauses {
                let Utf16Range { start, end } = clause.range;
                if start > end || end >= boundaries.len() || !boundaries[start] || !boundaries[end]
                {
                    return Err(TextInputError::InvalidBoundary);
                }
            }
        }
        self.marked = Some(marked);
        Ok(self)
    }

    /// Sets surface rectangles and clipping status.
    #[must_use]
    pub fn with_geometry(mut self, caret: Rect, composition: Option<Rect>, clipped: bool) -> Self {
        self.caret_rect = caret;
        self.composition_rect = composition;
        self.clipped = clipped;
        self
    }

    /// Sets the editing capabilities.
    #[must_use]
    pub fn with_capabilities(mut self, multiline: bool, readonly: bool) -> Self {
        self.multiline = multiline;
        self.readonly = readonly;
        self
    }

    accessors! {
        /// Current publication credentials.
        pub fn stamp(&self) -> TextInputStamp = self.stamp;
        /// Bounded UTF-8 excerpt.
        pub fn text(&self) -> &str = &self.text;
        /// Absolute UTF-8 start.
        pub fn window_origin_byte(&self) -> usize = self.stamp.content.window_origin_byte;
        /// Absolute UTF-16 start.
        pub fn window_origin_utf16(&self) -> usize = self.window_origin_utf16;
        /// Absolute UTF-8 anchor and focus.
        pub fn selection_bytes(&self) -> [usize; 2] = self.selection_bytes;
        /// Absolute UTF-16 anchor and focus.
        pub fn selection_utf16(&self) -> [usize; 2] = self.selection_utf16;
        /// Active preedit.
        pub fn marked(&self) -> Option<&MarkedRange> = self.marked.as_ref();
        /// Surface caret.
        pub fn caret_rect(&self) -> Rect = self.caret_rect;
        /// Surface composition bounds.
        pub fn composition_rect(&self) -> Option<Rect> = self.composition_rect;
        /// Whether presentation is clipped.
        pub fn clipped(&self) -> bool = self.clipped;
        /// Whether line breaks are permitted.
        pub fn multiline(&self) -> bool = self.multiline;
        /// Whether edits are blocked.
        pub fn readonly(&self) -> bool = self.readonly;
    }
}

/// Choose the privacy branch before constructing any surrounding text.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum TextInputProjection {
    /// Bounded surrounding text and selection.
    Public(PublicTextInputProjection),
    /// Mutation credentials and geometry without a text window.
    Protected(ProtectedTextInputProjection),
}

/// Quality of a geometry answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextGeometryPrecision {
    /// Current shaped geometry.
    Exact,
    /// Provisional estimate.
    Estimated,
    /// Awaiting layout.
    Pending,
    /// Limited to visible content.
    Clipped,
}

/// First visual rectangle and the actual part of the request that it covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRangeBounds {
    rect: Rect,
    actual: Utf16Range,
    precision: TextGeometryPrecision,
}

impl TextRangeBounds {
    /// Reports a first rectangle with its actual coverage.
    pub fn new(rect: Rect, actual: Utf16Range, precision: TextGeometryPrecision) -> Self {
        Self {
            rect,
            actual,
            precision,
        }
    }

    accessors! {
        /// Surface rectangle.
        pub fn rect(&self) -> Rect = self.rect;
        /// Covered document range.
        pub fn actual(&self) -> Utf16Range = self.actual;
        /// Quality of the result.
        pub fn precision(&self) -> TextGeometryPrecision = self.precision;
    }
}

/// Bounded public text and actual document range returned for a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextInputWindowSlice {
    text: String,
    actual: Utf16Range,
}

impl TextInputWindowSlice {
    /// Pairs an excerpt with its absolute UTF-16 coverage.
    pub fn new(text: String, actual: Utf16Range) -> Self {
        Self { text, actual }
    }

    accessors! {
        /// Returned text.
        pub fn text(&self) -> &str = &self.text;
        /// Covered document range.
        pub fn actual(&self) -> Utf16Range = self.actual;
    }
}

/// Document insertion point for a surface hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextHitPosition {
    offset_utf16: usize,
    affinity: Affinity,
    precision: TextGeometryPrecision,
}

impl TextHitPosition {
    /// Captures the nearest caret and hit quality.
    pub fn new(offset_utf16: usize, affinity: Affinity, precision: TextGeometryPrecision) -> Self {
        Self {
            offset_utf16,
            affinity,
            precision,
        }
    }

    accessors! {
        /// Absolute UTF-16 offset.
        pub fn offset_utf16(&self) -> usize = self.offset_utf16;
        /// Visual side of a boundary.
        pub fn affinity(&self) -> Affinity = self.affinity;
        /// Quality of the result.
        pub fn precision(&self) -> TextGeometryPrecision = self.precision;
    }
}

/// Result of a validated operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextInputOutcome {
    /// State changed and should be republished.
    Applied,
    /// Valid operation with no effect.
    Unchanged,
}

/// A single requested edit. Text payloads are redacted in debug output and scrubbed on drop.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum TextInputRequest {
    /// Insert at the current selection without exposing its coordinates.
    InsertText {
        /// Attachment, content and selection credentials.
        expected: TextInputStamp,
        /// Replacement.
        text: BeforeInputText,
    },
    /// Replace an absolute range.
    ReplaceRange {
        /// Attachment credentials.
        expected_target: TextTargetStamp,
        /// Document credentials.
        expected_content: TextContentStamp,
        /// Absolute UTF-16 range.
        range_utf16: Utf16Range,
        /// Replacement.
        text: BeforeInputText,
    },
    /// Set the primary directed selection.
    SetSelection {
        /// Attachment credentials.
        expected_target: TextTargetStamp,
        /// Document credentials.
        expected_content: TextContentStamp,
        /// Absolute UTF-16 anchor and focus.
        selection_utf16: [usize; 2],
    },
    /// Update the primary preedit.
    SetMarkedText {
        /// Attachment credentials.
        expected_target: TextTargetStamp,
        /// Document credentials.
        expected_content: TextContentStamp,
        /// Selection and mark credentials for relative operations.
        expected_composition: TextCompositionStamp,
        /// Explicit replacement or current mark/selection.
        replace_range_utf16: Option<Utf16Range>,
        /// New preedit.
        text: BeforeInputText,
        /// Anchor and focus within the new preedit.
        relative_selection_utf16: [usize; 2],
        /// Relative preedit segments.
        clauses: Vec<PreeditClause>,
    },
    /// Commit the current composition with final text.
    CommitComposition {
        /// Published credentials including composition identity.
        expected: TextInputStamp,
        /// Final replacement.
        text: BeforeInputText,
    },
    /// Accept the existing mark as ordinary text.
    UnmarkText {
        /// Published credentials including composition identity.
        expected: TextInputStamp,
    },
    /// Restore the state before preedit.
    CancelComposition {
        /// Published credentials including composition identity.
        expected: TextInputStamp,
    },
    /// Delete UTF-8 bytes surrounding the primary selection.
    DeleteSurrounding {
        /// Attachment credentials.
        expected_target: TextTargetStamp,
        /// Document credentials.
        expected_content: TextContentStamp,
        /// Selection and mark credentials for relative operations.
        expected_composition: TextCompositionStamp,
        /// Bytes before the selection.
        before_bytes: usize,
        /// Bytes after the selection.
        after_bytes: usize,
    },
}

impl TextInputRequest {
    /// Validates only the axes required for mutation. A geometry-only update is harmless.
    pub fn validate_stamp(&self, current: TextInputStamp) -> Result<(), TextInputError> {
        let (target, content, composition) = match self {
            Self::ReplaceRange {
                expected_target,
                expected_content,
                ..
            }
            | Self::SetSelection {
                expected_target,
                expected_content,
                ..
            }
            | Self::SetMarkedText {
                expected_target,
                expected_content,
                replace_range_utf16: Some(_),
                ..
            } => (*expected_target, *expected_content, None),
            Self::SetMarkedText {
                expected_target,
                expected_content,
                expected_composition,
                ..
            }
            | Self::DeleteSurrounding {
                expected_target,
                expected_content,
                expected_composition,
                ..
            } => (
                *expected_target,
                *expected_content,
                Some(*expected_composition),
            ),
            Self::InsertText { expected, .. }
            | Self::CommitComposition { expected, .. }
            | Self::UnmarkText { expected }
            | Self::CancelComposition { expected } => (
                expected.target,
                expected.content,
                Some(expected.composition),
            ),
        };
        current.validate_edit(target, content, composition)
    }
}

impl TextInputStamp {
    /// Check a selection-relative edit without requiring geometry to be unchanged.
    pub fn validate_selection(self, expected: Self) -> Result<(), TextInputError> {
        self.validate_edit(
            expected.target,
            expected.content,
            Some(expected.composition),
        )
    }
    fn validate_edit(
        self,
        target: TextTargetStamp,
        content: TextContentStamp,
        composition: Option<TextCompositionStamp>,
    ) -> Result<(), TextInputError> {
        if target != self.target {
            Err(TextInputError::StaleSession)
        } else if content != self.content {
            Err(TextInputError::StaleContent)
        } else if composition.is_some_and(|c| c != self.composition) {
            Err(TextInputError::StaleComposition)
        } else {
            Ok(())
        }
    }
}

/// Mutation credentials and effective source rights without surrounding text or geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextInputStatus {
    stamp: TextInputStamp,
    protected: bool,
    readonly: bool,
}

impl TextInputStatus {
    /// Describe an attached text source at the current edit revision.
    pub fn new(stamp: TextInputStamp, protected: bool, readonly: bool) -> Self {
        Self {
            stamp,
            protected,
            readonly,
        }
    }
    /// Credentials for the current selection.
    pub fn stamp(self) -> TextInputStamp {
        self.stamp
    }
    /// The source prohibits disclosure of its text.
    pub fn is_protected(self) -> bool {
        self.protected
    }
    /// The source prohibits local edits.
    pub fn is_readonly(self) -> bool {
        self.readonly
    }
}

/// Immutable evidence of one published input transaction. All offsets are absolute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextInputCommitReceipt {
    source_stamp: TextInputStamp,
    result_revision: u64,
    primary_replaced_utf16: Utf16Range,
    inserted_text: std::sync::Arc<str>,
    post_primary_selection_utf16: [usize; 2],
    prefix_delta_utf16: isize,
    linked_mirrors: bool,
}
impl TextInputCommitReceipt {
    /// Record a completed transaction using pre-edit coordinates for its target.
    pub fn new(
        source_stamp: TextInputStamp,
        result_revision: u64,
        primary_replaced_utf16: Utf16Range,
        inserted_text: String,
        post_primary_selection_utf16: [usize; 2],
        prefix_delta_utf16: isize,
        linked_mirrors: bool,
    ) -> Self {
        Self {
            source_stamp,
            result_revision,
            primary_replaced_utf16,
            inserted_text: inserted_text.into(),
            post_primary_selection_utf16,
            prefix_delta_utf16,
            linked_mirrors,
        }
    }
    accessors! {
    /// Accepted request credentials.
    pub fn source_stamp(&self)->TextInputStamp = self.source_stamp;
    /// Published document revision.
    pub fn result_revision(&self)->u64 = self.result_revision;
    /// Replaced interval in the committed source document.
    pub fn primary_replaced_utf16(&self)->Utf16Range = self.primary_replaced_utf16;
    /// Exact primary insertion after input policy.
    pub fn inserted_text(&self)->&str = &self.inserted_text;
    /// Directed primary selection after publication.
    pub fn post_primary_selection_utf16(&self)->[usize;2] = self.post_primary_selection_utf16;
    /// Signed displacement from earlier edits.
    pub fn prefix_delta_utf16(&self)->isize = self.prefix_delta_utf16;
    /// Whether the transaction also wrote secondary sites.
    pub fn linked_mirrors(&self)->bool = self.linked_mirrors;
    }
}
/// Editor-owned bidirectional input. Protected targets must refuse text queries.
pub trait TextInputTarget {
    /// Whether native clients must require exact evidence for every public commit.
    fn supports_commit_receipts(&self) -> bool {
        false
    }
    /// Evidence for the last public committed input, if still current.
    fn last_commit_receipt(&self) -> Option<TextInputCommitReceipt> {
        None
    }
    /// Check publication validity without copying the accepted text on warm frames.
    fn has_commit_receipt(&self) -> bool {
        self.last_commit_receipt().is_some()
    }
    /// Revoke local composition and invalidate any callbacks for a retired surface.
    fn retire_surface(&mut self) {}
    /// Freezes the current public or protected view.
    fn input_projection(&self) -> TextInputProjection;
    /// Recheck permissions before using a cached publication. Sources with a retained
    /// snapshot can provide these credentials without materializing a text window.
    fn input_status(&self) -> TextInputStatus {
        match self.input_projection() {
            TextInputProjection::Public(p) => TextInputStatus::new(p.stamp(), false, p.readonly()),
            TextInputProjection::Protected(p) => TextInputStatus::new(p.edit_stamp(), true, false),
        }
    }
    /// Fetches a bounded document slice.
    fn text_for_range(
        &self,
        range_utf16: Utf16Range,
    ) -> Result<TextInputWindowSlice, TextInputError>;
    /// Queries the first visual rectangle and its actual coverage.
    fn bounds_for_range(&self, range_utf16: Utf16Range) -> Result<TextRangeBounds, TextInputError>;
    /// Queries a surface point.
    fn position_at_point(&self, point: [f32; 2]) -> Result<TextHitPosition, TextInputError>;
    /// Ordinary keyboard input, with host monotonic time for typing history. Editors that
    /// distinguish typing from native replacements can override this stamped operation.
    fn type_text(
        &mut self,
        expected: TextInputStamp,
        text: &str,
        _time_ns: u64,
    ) -> Result<TextInputOutcome, TextInputError> {
        self.apply_input(TextInputRequest::InsertText {
            expected,
            text: text.into(),
        })
    }
    /// Validates credentials and boundaries before atomically accepting a request.
    fn apply_input(
        &mut self,
        request: TextInputRequest,
    ) -> Result<TextInputOutcome, TextInputError>;
}

/// Identity, rights and bounds of a single accessible text publication.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextA11yProjectionMeta {
    target_stamp: TextTargetStamp,
    content_stamp: TextContentStamp,
    composition_stamp: TextCompositionStamp,
    action_incarnation: u64,
    windowed: bool,
    allows_set_value: bool,
    protected: bool,
    multiline: bool,
    readonly: bool,
    bounds: Rect,
}

impl TextA11yProjectionMeta {
    /// Creates an editable full-document publication. Rotate `action_incarnation`
    /// whenever text, selection, window, privacy or action meaning changes.
    pub fn new(stamp: TextInputStamp, action_incarnation: u64, bounds: Rect) -> Self {
        Self {
            target_stamp: stamp.target,
            content_stamp: stamp.content,
            composition_stamp: stamp.composition,
            action_incarnation,
            windowed: false,
            allows_set_value: true,
            protected: false,
            multiline: false,
            readonly: false,
            bounds,
        }
    }

    /// Marks a partial document. An excerpt can never authorize whole-value replacement.
    #[must_use]
    pub fn with_windowed(mut self, value: bool) -> Self {
        self.windowed = value;
        self
    }

    /// Restricts whole-value replacement for a full document.
    #[must_use]
    pub fn with_set_value(mut self, value: bool) -> Self {
        self.allows_set_value = value;
        self
    }

    /// Suppresses text, selection and actions before visiting the source.
    #[must_use]
    pub fn with_protected(mut self, value: bool) -> Self {
        self.protected = value;
        self
    }

    /// Sets multiline semantics.
    #[must_use]
    pub fn with_multiline(mut self, value: bool) -> Self {
        self.multiline = value;
        self
    }

    /// Prevents mutation while still allowing public selection.
    #[must_use]
    pub fn with_readonly(mut self, value: bool) -> Self {
        self.readonly = value;
        self
    }

    accessors! {
        /// Live target and seat.
        pub fn target_stamp(&self) -> TextTargetStamp = self.target_stamp;
        /// Current document and window.
        pub fn content_stamp(&self) -> TextContentStamp = self.content_stamp;
        /// Current selection and composition.
        pub fn composition_stamp(&self) -> TextCompositionStamp = self.composition_stamp;
        /// Authority attached to this publication.
        pub fn action_incarnation(&self) -> u64 = self.action_incarnation;
        /// Whether this is a partial document.
        pub fn is_windowed(&self) -> bool = self.windowed;
        /// Effective permission to replace the entire document.
        pub fn allows_set_value(&self) -> bool =
            self.allows_set_value && !self.windowed && !self.protected && !self.readonly;
        /// Whether to suppress all text export.
        pub fn is_protected(&self) -> bool = self.protected;
        /// Whether the editor supports multiple lines.
        pub fn is_multiline(&self) -> bool = self.multiline;
        /// Whether mutation is blocked.
        pub fn is_readonly(&self) -> bool = self.readonly;
        /// Published surface bounds.
        pub fn bounds(&self) -> Rect = self.bounds;
    }
}

/// Directed logical run and encoded character positions, independent of native node IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct TextA11ySelection {
    /// Anchor run and character boundary.
    pub anchor: (u64, usize),
    /// Focus run and character boundary.
    pub focus: (u64, usize),
}

impl TextA11ySelection {
    /// Preserves direction, including reversed selections.
    pub fn new(anchor: (u64, usize), focus: (u64, usize)) -> Self {
        Self { anchor, focus }
    }
}

/// One logical run borrowed for the duration of a visitor call.
#[derive(Clone, Copy, Debug)]
pub struct TextA11yRunRef<'a> {
    run_key: u64,
    text: &'a str,
    run: &'a SemanticTextRun,
}
impl<'a> TextA11yRunRef<'a> {
    /// `text` is exactly this run's substring. `run_key` must be unique and stable
    /// across sliding windows, including when a long grapheme spans several runs.
    pub fn new(run_key: u64, text: &'a str, run: &'a SemanticTextRun) -> Self {
        Self { run_key, text, run }
    }

    accessors! {
        /// Logical identity.
        pub fn run_key(&self) -> u64 = self.run_key;
        /// Run substring.
        pub fn text(&self) -> &'a str = self.text;
        /// Borrowed directional geometry.
        pub fn run(&self) -> &'a SemanticTextRun = self.run;
    }
}

/// An action bound to the published exposure, revalidated by the source on apply.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextA11yAction {
    /// Move the primary anchor and caret.
    SetSelection {
        /// Publication credential.
        expected_action_incarnation: u64,
        /// Directed endpoints.
        selection: TextA11ySelection,
    },
    /// Replace the primary selection.
    ReplaceSelectedText {
        /// Publication credential.
        expected_action_incarnation: u64,
        /// Incoming text.
        text: BeforeInputText,
    },
    /// Replace a complete public value.
    SetValue {
        /// Publication credential.
        expected_action_incarnation: u64,
        /// Incoming value.
        text: BeforeInputText,
    },
}

impl TextA11yAction {
    /// Expected incarnation to check immediately before committing the action.
    pub fn expected_action_incarnation(&self) -> u64 {
        match self {
            Self::SetSelection {
                expected_action_incarnation,
                ..
            }
            | Self::ReplaceSelectedText {
                expected_action_incarnation,
                ..
            }
            | Self::SetValue {
                expected_action_incarnation,
                ..
            } => *expected_action_incarnation,
        }
    }
}

/// Host-free accessible text producer. Public runs are visited in logical order.
pub trait TextA11ySource {
    /// Returns privacy and identity without constructing text.
    fn a11y_meta(&self) -> TextA11yProjectionMeta;
    /// Visits borrowed public runs. Protected sources must expose none.
    fn visit_a11y_runs(&self, visit: &mut dyn FnMut(TextA11yRunRef<'_>));
    /// Directed primary selection within this publication.
    fn a11y_selection(&self) -> Option<TextA11ySelection>;
    /// Checks the published incarnation and rights before applying an action.
    fn apply_a11y_action(
        &mut self,
        action: TextA11yAction,
    ) -> Result<TextInputOutcome, TextInputError>;
}
