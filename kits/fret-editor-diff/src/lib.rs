//! Structural text diff and three-way merge over persistent editor ropes.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod engine;
mod merge;
mod patch;
#[cfg(feature = "editor-view")]
mod view;

pub use engine::{DiffStepStatus, DiffStepper, diff};
use fret_editor_core::Rope;
pub use merge::*;
use std::ops::Range;
#[cfg(feature = "editor-view")]
pub use view::*;

/// Strategy for aligning logical lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffAlgorithm {
    /// Prefer rare anchors, with Myers for small or repetitive spans.
    #[default]
    Histogram,
    /// Shortest insert/delete script under the configured comparison.
    Myers,
}

/// Admission limits and comparison policy. Limits apply to both inputs together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DiffOptions {
    /// Line matching strategy.
    pub algorithm: DiffAlgorithm,
    /// Ignore trailing whitespace for alignment only. Replay still includes those changes.
    pub ignore_trailing_whitespace: bool,
    /// Maximum number of cooperative work units.
    pub max_ops: usize,
    /// Byte budget for input and working storage. Excludes shared rope nodes.
    pub max_bytes: usize,
    /// Maximum total replacement bytes materialized by one patch or merge plan.
    pub max_output_bytes: usize,
    /// Maximum bytes in a pair of lines for highlighting.
    pub max_intraline_bytes: usize,
    /// Maximum graphemes in a pair of lines for highlighting.
    pub max_intraline_tokens: usize,
}
impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            algorithm: DiffAlgorithm::Histogram,
            ignore_trailing_whitespace: false,
            max_ops: 16_000_000,
            max_bytes: 128 << 20,
            max_output_bytes: 128 << 20,
            max_intraline_bytes: 8192,
            max_intraline_tokens: 512,
        }
    }
}
impl DiffOptions {
    /// Configure several options together.
    pub fn with(mut self, change: impl FnOnce(&mut Self)) -> Self {
        change(&mut self);
        self
    }
    /// Choose the matching algorithm.
    pub fn with_algorithm(self, algorithm: DiffAlgorithm) -> Self {
        self.with(|o| o.algorithm = algorithm)
    }
    /// Set the operation ceiling.
    pub fn with_max_ops(self, limit: usize) -> Self {
        self.with(|o| o.max_ops = limit)
    }
    /// Set the byte ceiling.
    pub fn with_max_bytes(self, limit: usize) -> Self {
        self.with(|o| o.max_bytes = limit)
    }
    /// Bound materialized replacement text independently of matching work.
    pub fn with_max_output_bytes(self, limit: usize) -> Self {
        self.with(|o| o.max_output_bytes = limit)
    }
    /// Configure comparison of line tails.
    pub fn with_ignore_trailing_whitespace(self, ignore: bool) -> Self {
        self.with(|o| o.ignore_trailing_whitespace = ignore)
    }
    /// Bound highlighting for each pair of lines.
    pub fn with_intraline_limits(self, bytes: usize, tokens: usize) -> Self {
        self.with(|o| {
            o.max_intraline_bytes = bytes;
            o.max_intraline_tokens = tokens
        })
    }
}

/// Zero-based hunk ordinal scoped to a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HunkId(usize);
impl HunkId {
    /// Wrap a zero-based ordinal. The planner validates membership.
    pub const fn new(index: usize) -> Self {
        Self(index)
    }
    /// Zero-based ordinal in this comparison.
    pub const fn get(self) -> usize {
        self.0
    }
}
/// Type of change relative to the base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkKind {
    /// Target-only lines.
    Insert,
    /// Base-only lines.
    Delete,
    /// Both sides contain lines.
    Replace,
}
/// Role of a grapheme run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntraLineKind {
    /// Unchanged on this side.
    Equal,
    /// Removed from the base.
    Delete,
    /// Added on the target.
    Insert,
}
/// A contiguous run in one document, including any line ending.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct IntraLineSpan {
    /// Absolute byte range in the corresponding rope.
    pub range: Range<usize>,
    /// Role in the edit.
    pub kind: IntraLineKind,
}
/// Highlights for one replacement pair. Empty spans indicate skipped highlighting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct IntraLinePair {
    /// Base-side runs.
    pub base: Range<usize>,
    /// Target-side runs.
    pub target: Range<usize>,
}
/// One maximal changed run. Ranges are half-open and zero-based.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DiffHunk {
    /// Ordinal in this comparison.
    pub id: HunkId,
    /// Change type.
    pub kind: HunkKind,
    /// Removed lines.
    pub base_lines: Range<usize>,
    /// Added lines.
    pub target_lines: Range<usize>,
    /// Exact original bytes.
    pub base_bytes: Range<usize>,
    /// Exact replacement bytes.
    pub target_bytes: Range<usize>,
    /// Highlight pairs in line order. Absent on coarse edits.
    pub intraline: Range<usize>,
}
impl DiffHunk {
    fn new(
        index: usize,
        base_lines: Range<usize>,
        target_lines: Range<usize>,
        base_bytes: Range<usize>,
        target_bytes: Range<usize>,
    ) -> Self {
        let kind = if base_lines.is_empty() {
            HunkKind::Insert
        } else if target_lines.is_empty() {
            HunkKind::Delete
        } else {
            HunkKind::Replace
        };
        Self {
            id: HunkId(index),
            kind,
            base_lines,
            target_lines,
            base_bytes,
            target_bytes,
            intraline: 0..0,
        }
    }
}
/// Immutable comparison and the persistent snapshots it describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffDocument {
    base: Rope,
    target: Rope,
    hunks: Vec<DiffHunk>,
    truncated: bool,
    highlights: Highlights,
    max_output_bytes: usize,
}
#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Highlights {
    pairs: Vec<IntraLinePair>,
    base: Vec<IntraLineSpan>,
    target: Vec<IntraLineSpan>,
}
impl DiffDocument {
    /// Pairs indexed by each hunk's `intraline` range.
    pub fn pairs(&self) -> &[IntraLinePair] {
        &self.highlights.pairs
    }
    /// Removed and unchanged runs indexed by each pair's `base` range.
    pub fn base_spans(&self) -> &[IntraLineSpan] {
        &self.highlights.base
    }
    /// Added and unchanged runs indexed by each pair's `target` range.
    pub fn target_spans(&self) -> &[IntraLineSpan] {
        &self.highlights.target
    }

    /// Ordered non-overlapping edits.
    pub fn hunks(&self) -> &[DiffHunk] {
        &self.hunks
    }
    /// Whether admission or operation limits required a whole-file edit.
    pub fn was_truncated(&self) -> bool {
        self.truncated
    }
    /// Original snapshot.
    pub fn base(&self) -> &Rope {
        &self.base
    }
    /// New snapshot.
    pub fn target(&self) -> &Rope {
        &self.target
    }
}
/// An invalid patch request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffError {
    /// Replacement text would exceed the configured materialization limit.
    OutputBudgetExceeded {
        /// Total bytes of replacement text.
        required_bytes: usize,
        /// Configured byte limit.
        max_bytes: usize,
    },
    /// Hunk ordinal outside the document.
    UnknownHunk(HunkId),
    /// A hunk was requested twice.
    DuplicateHunk(HunkId),
    /// The supplied text differs from the compared snapshots.
    StaleSnapshot,
    /// The editor rejected the requested band identity or height.
    #[cfg(feature = "editor-view")]
    BandRejected,
    /// Newly exposed heights did not converge within the frame budget. Retry next frame.
    #[cfg(feature = "editor-view")]
    AlignmentUnsettled,
    /// A resolution refers to an absent conflict.
    UnknownConflict(ConflictId),
    /// A conflict was resolved twice.
    DuplicateConflict(ConflictId),
    /// A conflict still requires a decision.
    UnresolvedConflict(ConflictId),
}
impl std::fmt::Display for DiffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid diff plan: {self:?}")
    }
}
impl std::error::Error for DiffError {}

// Diff lines include terminators. The editor's final empty caret row has no bytes.
fn count(r: &Rope) -> usize {
    r.line_count()
        - usize::from(
            r.is_empty()
                || matches!(
                    r.byte_at(r.len_bytes().saturating_sub(1)),
                    Some(b'\r' | b'\n')
                ),
        )
}
fn offset(r: &Rope, line: usize) -> usize {
    r.line_start_byte(line).unwrap_or(r.len_bytes())
}
fn bytes(r: &Rope, lines: &Range<usize>) -> Range<usize> {
    offset(r, lines.start)..offset(r, lines.end)
}

fn check_output(required_bytes: usize, max_bytes: usize) -> Result<(), DiffError> {
    if required_bytes > max_bytes {
        Err(DiffError::OutputBudgetExceeded {
            required_bytes,
            max_bytes,
        })
    } else {
        Ok(())
    }
}
