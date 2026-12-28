//! Layout snapshots for host-owned rich documents.
//!
//! Mount each text leaf in a [`fret_core::UiTree`], then append leaves in
//! document order with [`EditorGeometryBuilder`]. Keep the resulting snapshot
//! for queries until the host publishes a newer layout.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod change;
mod decoration;
mod document;
mod ergonomics;
mod fold;
mod geometry;
mod grammar;
mod history;
pub mod ide_overlays;
pub use ide_overlays::*;
mod minimap;
mod projection;
mod range_set;
mod regex_nfa;
mod rope;
mod search;
mod selection;
mod surface;
mod syntax;
mod viewport;

pub use change::{
    ChangeDesc, ChangeError, ChangeSet, ChangeSpec, ChangedRange, EditorTransaction, MapAssoc,
    TextEdit,
};
pub use decoration::{
    Decoration, InlayVisual, LineDecorationSpec, MarkDecorationSpec, RangeValue, UnderlineStyle,
    WidgetDecorationSpec,
};
pub use document::EditorDocument;
pub use ergonomics::find_matching_bracket;
pub use fold::{FoldMap, FoldRange};
use fret_core::UiValue;
pub use geometry::{EditorGeometry, EditorGeometryBuilder};
pub use grammar::{
    BuiltInLanguage, FoldKind, FretGrammar, GrammarTokenizer, HighlightSpan, JsonGrammar,
    LanguageGrammar, PlainTextGrammar, RustGrammar, StructuralFold, WgslGrammar,
    grammar_for_language,
};
pub use history::{
    DEFAULT_MAX_BYTES, DEFAULT_MAX_DEPTH, DEFAULT_MERGE_WINDOW_MS, HistoryConfig, HistoryGroupKind,
    HistoryStep, UndoHistory,
};
pub use minimap::{
    DiagnosticSeverity, GitDiffKind, GitDiffMarker, MinimapConfig, MinimapInteraction,
    MinimapMetrics, MinimapPaintInput, MinimapRenderer, MinimapTheme, OverviewMarker,
    minimap_sampled_rows,
};
pub use projection::{
    ActivePreedit, DEFAULT_MAX_PROJECTED_RUNS, DEFAULT_MAX_WINDOW_BYTES,
    DEFAULT_SELECTION_PADDING_BYTES, WindowedA11yProjection, WindowedImeRequest,
    WindowedImeSnapshot, WindowedProjectionConfig, WindowedTextRun,
};
pub use range_set::{CHUNK_SIZE, RangeEntry, RangeSet, RangeSetBuilder, RangeSetIter};
pub use regex_nfa::{
    LinearRegex, MAX_AST_NODES, MAX_CAPTURE_GROUPS, MAX_COMPILE_VISITS, MAX_COMPILED_STATES,
    MAX_PATTERN_BYTES, MAX_TOTAL_CLASS_ENTRIES, RegexCaptures, RegexError, RegexOptions,
    RegexScratch, ScanOutcome,
};
pub use rope::{
    LineCol, LineEnding, MAX_ROPE_BYTES, Rope, RopeChunks, RopeError, RopeSlice, TextSummary,
};
pub use search::{
    DEFAULT_MAX_INDEXED_MATCHES, DEFAULT_MAX_REPLACE_MATCHES, DEFAULT_MAX_REPLACE_OUTPUT_BYTES,
    DEFAULT_MAX_WINDOW_MATCHES, ReplaceError, SearchMatch, SearchOptions, SearchQuery,
    SearchSession,
};
pub use selection::{MultiCursorEdit, SelectionRange, SelectionSet};
use std::{cmp::Ordering, fmt};
pub use surface::{
    EditorBeforeInputEvent, EditorInputOutcome, EditorLayoutRegions, EditorModifiers,
    EditorStatusCommand, EditorStatusSnapshot, EditorSurfaceConfig, EditorSurfaceHit,
    EditorSurfaceTheme, EditorViewportOverlay, EditorViewportSurface, ShapedCacheStats,
    ShapedVisualLine,
};
pub use syntax::{FretTokenizer, HighlightState, HighlightTokenKind, LineTokenizer};
pub use viewport::{
    LineExtentIndex, LineIndex, ProjectedCaret, ProjectedInlay, ProjectedLineDecoration,
    ProjectedMark, ProjectedSelectionSpan, ViewportConfig, ViewportProjection, VirtualLineViewport,
    VisibleLineSlot,
};

/// Stable host identity, independent of document order and mounted node IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EditorLeafKey(u64);

impl EditorLeafKey {
    /// Wraps a host key.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the host key.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Type of content under a caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EditorLeafKind {
    /// Plain or styled text.
    #[default]
    Text,
    /// A single atomic host object.
    InlineObject,
}

/// Visual side of an ambiguous insertion point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EditorAffinity {
    /// Attach to the preceding grapheme, before a soft wrap.
    Upstream,
    /// Attach to the following grapheme, after a soft wrap.
    #[default]
    Downstream,
}

/// A logical document position. Text offsets count UTF-8 bytes.
/// Object offsets are zero before the object and one after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorPosition {
    leaf: EditorLeafKey,
    offset: usize,
    affinity: EditorAffinity,
}

impl EditorPosition {
    /// Constructs a position. Geometry queries validate its key and boundary.
    pub const fn new(leaf: EditorLeafKey, offset: usize, affinity: EditorAffinity) -> Self {
        Self {
            leaf,
            offset,
            affinity,
        }
    }

    /// Host identity of the containing leaf.
    pub const fn leaf(self) -> EditorLeafKey {
        self.leaf
    }

    /// Logical offset within the leaf.
    pub const fn offset(self) -> usize {
        self.offset
    }

    /// Preferred side of a visual boundary.
    pub const fn affinity(self) -> EditorAffinity {
        self.affinity
    }

    /// Encodes the position as [leaf key, UTF-8 byte offset, affinity].
    ///
    /// Affinity uses the stable binding ordinals 0 for Upstream and 1 for Downstream.
    pub fn to_ui_value(self) -> UiValue {
        UiValue::List(
            [
                UiValue::U64(self.leaf.raw()),
                UiValue::U64(self.offset as u64),
                UiValue::U64(affinity_ordinal(self.affinity)),
            ]
            .into(),
        )
    }

    /// Decodes a value produced by to_ui_value.
    pub fn from_ui_value(value: &UiValue) -> Option<Self> {
        let UiValue::List(fields) = value else {
            return None;
        };
        let [
            UiValue::U64(leaf),
            UiValue::U64(offset),
            UiValue::U64(affinity),
        ] = fields.as_ref()
        else {
            return None;
        };
        Some(Self::new(
            EditorLeafKey::new(*leaf),
            usize::try_from(*offset).ok()?,
            affinity_from_ordinal(*affinity)?,
        ))
    }

    /// Compares validated positions in mounted document order, ignoring affinity.
    pub fn compare(self, other: Self, layout: &EditorGeometry) -> Result<Ordering, EditorError> {
        Ok(layout.index(self)?.cmp(&layout.index(other)?))
    }
}

/// Directed selection from a fixed anchor to a moving focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorRange {
    anchor: EditorPosition,
    focus: EditorPosition,
}

impl EditorRange {
    /// Preserves both endpoints and their affinities.
    pub const fn new(anchor: EditorPosition, focus: EditorPosition) -> Self {
        Self { anchor, focus }
    }

    /// Fixed end of the selection.
    pub const fn anchor(self) -> EditorPosition {
        self.anchor
    }

    /// Active end of the selection.
    pub const fn focus(self) -> EditorPosition {
        self.focus
    }

    /// Encodes the directed range as [anchor, focus].
    pub fn to_ui_value(self) -> UiValue {
        UiValue::List([self.anchor.to_ui_value(), self.focus.to_ui_value()].into())
    }

    /// Decodes a value produced by to_ui_value.
    pub fn from_ui_value(value: &UiValue) -> Option<Self> {
        let UiValue::List(fields) = value else {
            return None;
        };
        let [anchor, focus] = fields.as_ref() else {
            return None;
        };
        Some(Self::new(
            EditorPosition::from_ui_value(anchor)?,
            EditorPosition::from_ui_value(focus)?,
        ))
    }

    /// Whether both endpoints identify the same logical position.
    pub fn is_collapsed(self) -> bool {
        self.anchor.leaf == self.focus.leaf && self.anchor.offset == self.focus.offset
    }

    /// Whether the focus precedes the anchor in the mounted sequence.
    pub fn is_backward(self, layout: &EditorGeometry) -> Result<bool, EditorError> {
        Ok(self.anchor.compare(self.focus, layout)?.is_gt())
    }

    /// Validates both endpoints and returns them in document order.
    pub fn ordered(
        self,
        layout: &EditorGeometry,
    ) -> Result<(EditorPosition, EditorPosition), EditorError> {
        if self.is_backward(layout)? {
            Ok((self.focus, self.anchor))
        } else {
            Ok((self.anchor, self.focus))
        }
    }
}

const fn affinity_ordinal(affinity: EditorAffinity) -> u64 {
    match affinity {
        EditorAffinity::Upstream => 0,
        EditorAffinity::Downstream => 1,
    }
}

const fn affinity_from_ordinal(ordinal: u64) -> Option<EditorAffinity> {
    match ordinal {
        0 => Some(EditorAffinity::Upstream),
        1 => Some(EditorAffinity::Downstream),
        _ => None,
    }
}

/// Host generation for a document and its layout, including placement and scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EditorLayoutRevision(u64);

impl EditorLayoutRevision {
    /// Wraps a monotonically increasing generation for one editor.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the original generation.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// A revision-stamped result of a pointer query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorHit {
    position: EditorPosition,
    leaf_kind: EditorLeafKind,
    line_index: usize,
    is_inside: bool,
    revision: EditorLayoutRevision,
}

impl EditorHit {
    /// Nearest legal insertion point.
    pub const fn position(self) -> EditorPosition {
        self.position
    }

    /// Kind of the resolved leaf.
    pub const fn leaf_kind(self) -> EditorLeafKind {
        self.leaf_kind
    }

    /// Zero-based visual line.
    pub const fn line_index(self) -> usize {
        self.line_index
    }

    /// Whether the point fell inside a shaped text cell or object bounds.
    pub const fn is_inside(self) -> bool {
        self.is_inside
    }

    /// Generation to validate before applying a deferred hit.
    pub const fn revision(self) -> EditorLayoutRevision {
        self.revision
    }
}

/// A visual insertion point with enough information to distinguish coincident leaf edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorDisplayPoint {
    line: usize,
    column: usize,
    offset: usize,
    affinity: EditorAffinity,
    revision: EditorLayoutRevision,
}

impl EditorDisplayPoint {
    /// Constructs a point from display coordinates. The inverse mapping checks all fields.
    pub const fn new(
        line: usize,
        column: usize,
        offset: usize,
        affinity: EditorAffinity,
        revision: EditorLayoutRevision,
    ) -> Self {
        Self {
            line,
            column,
            offset,
            affinity,
            revision,
        }
    }

    /// Zero-based visual line in document order.
    pub const fn line(self) -> usize {
        self.line
    }

    /// Grapheme count from the start of this visual line in logical order.
    pub const fn column(self) -> usize {
        self.column
    }

    /// Global caret-stop ordinal. Adjacent leaves each retain their own edge.
    pub const fn offset(self) -> usize {
        self.offset
    }

    /// Side of the insertion point used to place the caret.
    pub const fn affinity(self) -> EditorAffinity {
        self.affinity
    }

    /// Generation of the visual coordinates.
    pub const fn revision(self) -> EditorLayoutRevision {
        self.revision
    }
}

/// Directed display selection. Both endpoints must belong to the queried snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorDisplayRange {
    anchor: EditorDisplayPoint,
    focus: EditorDisplayPoint,
}

impl EditorDisplayRange {
    /// Pairs two display points without reordering them.
    pub const fn new(anchor: EditorDisplayPoint, focus: EditorDisplayPoint) -> Self {
        Self { anchor, focus }
    }

    /// Fixed display point.
    pub const fn anchor(self) -> EditorDisplayPoint {
        self.anchor
    }

    /// Active display point.
    pub const fn focus(self) -> EditorDisplayPoint {
        self.focus
    }
}

/// Invalid input to a layout build or geometry query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EditorError {
    /// A query used another generation or a replacement failed to advance it.
    #[non_exhaustive]
    StaleRevision {
        /// Installed generation.
        current: EditorLayoutRevision,
        /// Supplied generation.
        supplied: EditorLayoutRevision,
    },
    /// The key is already mounted.
    DuplicateLeaf(EditorLeafKey),
    /// No leaf has this key in the snapshot.
    UnknownLeaf(EditorLeafKey),
    /// A node has no public text layout or an object has invalid bounds.
    InvalidGeometry(EditorLeafKey),
    /// The supplied byte or UTF-16 offset is outside the leaf or splits a grapheme.
    InvalidOffset(EditorLeafKey, usize),
    /// Display coordinates disagree with the indexed caret stop.
    #[default]
    InvalidDisplayPoint,
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision { current, supplied } => write!(
                f,
                "layout generation {} conflicts with {}",
                supplied.raw(),
                current.raw()
            ),
            Self::DuplicateLeaf(key) => write!(f, "duplicate leaf {}", key.raw()),
            Self::UnknownLeaf(key) => write!(f, "unknown leaf {}", key.raw()),
            Self::InvalidGeometry(key) => write!(f, "invalid geometry for leaf {}", key.raw()),
            Self::InvalidOffset(key, offset) => {
                write!(f, "invalid offset {offset} in leaf {}", key.raw())
            }
            Self::InvalidDisplayPoint => f.write_str("inconsistent display coordinates"),
        }
    }
}

impl std::error::Error for EditorError {}
