//! Unified live retained [`EditorViewportSurface`] host extension seam (ADR-0030).
//!
//! Combines [`EditorDocument`], [`VirtualLineViewport`], [`LanguageGrammar`], [`HighlightState`],
//! [`SearchSession`], [`MinimapRenderer`], [`WindowedImeSnapshot`] / [`WindowedA11yProjection`],
//! and a bounded Parley-backed shaped-line LRU cache into one single-pass [`DrawList`] emitter
//! and full interactive input controller:
//! - Exact single source of truth between Parley shaped line-box metrics and gutter line numbers,
//!   fold chevrons (`<= 0.5dp` alignment across `1×`/`1.5×`/`2×` and soft wraps), indent guides,
//!   selections, matching brackets, search highlights, Plan 85 wavy/dotted/dashed underlines, and
//!   multi-carets.
//! - `0 B` steady-state heap allocations during vertical scroll (within cached window), caret
//!   movement, caret blink, and minimap redraw on 100k-line documents.
//! - Horizontal viewport slicing for ultra-long single lines (`50,000+` chars) so Parley only
//!   shapes the visible horizontal slice.
//! - Live cursor, selection, and hovered-token anchor rectangle projection for native Fret
//!   `Layer`/`Portal` IDE overlays (Plan 93 Wave 4).

use std::{fmt, ops::Range, sync::Arc};

use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree, WakeDemand,
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, PaintOverlay, PaintOverlayContext, extract_draw_list},
    text::{
        BeforeInputDecision, BeforeInputKind, BeforeInputPolicy, BeforeInputText, FilterMode,
        InputCharset, LineHeight, MarkDecoration, OverflowWrap, TextDirection, TextLayoutCache,
        TextStyle, WhiteSpace,
    },
};
use fret_render::{
    BorderWidths, ClipBox, ClipShape, Color, Corners, DrawCmd, DrawList, GlyphRunSource, Icon,
    IconPath, IconStyle, PositionedGlyph, QuadPaint, QuadPattern, Rect,
};

use crate::{
    ActivePreedit, ChangeDesc, ChangeError, ChangeSet, Decoration, EditorAffinity, EditorDocument,
    FoldRange, FretGrammar, GitDiffKind, GitDiffMarker, GrammarTokenizer, HighlightSpan,
    HighlightState, HighlightTokenKind, LanguageGrammar, MinimapConfig, MinimapInteraction,
    MinimapMetrics, MinimapPaintInput, MinimapRenderer, MinimapTheme, OverviewMarker, RangeSet,
    Rope, SearchQuery, SearchSession, SelectionRange, SelectionSet, StructuralFold, UnderlineStyle,
    ViewportConfig, VirtualLineViewport, WindowedA11yProjection, WindowedImeRequest,
    WindowedImeSnapshot, WindowedProjectionConfig, WindowedTextRun,
    grammar::grammar_matching_bracket,
    projection::compute_cluster_word_starts,
    selection::{
        is_word_char, next_grapheme_boundary_rope, prev_grapheme_boundary_rope,
        snap_grapheme_floor_rope,
    },
};

const DEFAULT_MAX_CACHED_LINES: usize = 256;
const DEFAULT_HORIZONTAL_SLICE_THRESHOLD: usize = 2_048;
const HORIZONTAL_SLICE_QUANTUM_COLS: usize = 64;
const MAX_COLUMN_SELECT_LINES: usize = 1_024;
const BRACKET_SEARCH_RADIUS: usize = 16 * 1024;

// ============================================================================
// Configuration & Theme
// ============================================================================

/// Configuration controlling typography, layout, caching, and feature visibility for
/// [`EditorViewportSurface`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct EditorSurfaceConfig {
    /// CSS font family list passed to Parley (defaults to `"monospace"`).
    pub font_family: String,
    /// Base font size in logical pixels before [`Self::text_scale`] (defaults to `14.0`).
    pub font_size: f32,
    /// Dynamic text zoom / accessibility scale multiplier (`1.0`, `1.5`, `2.0`, etc.).
    pub text_scale: f32,
    /// Line height multiplier relative to effective font size (defaults to `1.5`).
    pub line_height_multiplier: f32,
    /// Device pixel ratio used for Parley shaping (defaults to `1.0`).
    pub scale_factor: f32,
    /// Visual tab stop width in columns (defaults to `4`).
    pub tab_width: usize,
    /// Soft-wrap logical lines to the visible code viewport width.
    pub word_wrap: bool,
    /// Show the left gutter column (line numbers, git diff bar, fold chevrons).
    pub show_gutter: bool,
    /// Show right-aligned tabular line numbers inside the gutter.
    pub show_line_numbers: bool,
    /// Show fold chevron column inside the gutter.
    pub show_fold_column: bool,
    /// Show subtle vertical indent guides.
    pub show_indent_guides: bool,
    /// Show the right-hand GPU-painted minimap & overview ruler.
    pub show_minimap: bool,
    /// Highlight the full logical line containing the primary caret.
    pub highlight_active_line: bool,
    /// Highlight the bracket adjacent to the primary caret and its matching mate.
    pub highlight_matching_brackets: bool,
    /// Caret bar thickness in logical pixels (defaults to `2.0`).
    pub caret_width: f32,
    /// Caret blink half-period in milliseconds (`0` disables blinking).
    pub caret_blink_interval_ms: u32,
    /// Maximum number of shaped logical lines retained in the bounded LRU cache.
    pub max_cached_lines: usize,
    /// Byte length above which unwrapped lines use horizontal viewport slicing.
    pub horizontal_slice_threshold_bytes: usize,
    /// Horizontal overscan margin in logical pixels for sliced ultra-long lines.
    pub horizontal_slice_margin_px: f32,
    /// Horizontal padding between the gutter divider and column 0 of code text.
    pub code_padding_left: f32,
    /// Trailing horizontal breathing room past the longest line.
    pub code_padding_right: f32,
    /// Extra visible lines projected above and below the viewport.
    pub overscan_lines: usize,
    /// Embedded minimap & overview ruler configuration.
    pub minimap: MinimapConfig,
    /// Bounded IME / AccessKit window configuration.
    pub projection: WindowedProjectionConfig,
}

impl Default for EditorSurfaceConfig {
    fn default() -> Self {
        Self {
            font_family: String::from("monospace"),
            font_size: 14.0,
            text_scale: 1.0,
            line_height_multiplier: 1.5,
            scale_factor: 1.0,
            tab_width: 4,
            word_wrap: false,
            show_gutter: true,
            show_line_numbers: true,
            show_fold_column: true,
            show_indent_guides: true,
            show_minimap: true,
            highlight_active_line: true,
            highlight_matching_brackets: true,
            caret_width: 2.0,
            caret_blink_interval_ms: 530,
            max_cached_lines: DEFAULT_MAX_CACHED_LINES,
            horizontal_slice_threshold_bytes: DEFAULT_HORIZONTAL_SLICE_THRESHOLD,
            horizontal_slice_margin_px: 384.0,
            code_padding_left: 10.0,
            code_padding_right: 24.0,
            overscan_lines: 6,
            minimap: MinimapConfig::default(),
            projection: WindowedProjectionConfig::default(),
        }
    }
}

impl EditorSurfaceConfig {
    /// Edits configuration via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    #[inline]
    fn effective_font_size(&self) -> f32 {
        let base = if self.font_size.is_finite() && self.font_size > 1.0 {
            self.font_size
        } else {
            14.0
        };
        let zoom = if self.text_scale.is_finite() && self.text_scale > 0.25 {
            self.text_scale
        } else {
            1.0
        };
        (base * zoom).clamp(4.0, 256.0)
    }

    #[inline]
    fn effective_scale_factor(&self) -> f32 {
        if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        }
    }

    #[inline]
    fn effective_line_height_mult(&self) -> f32 {
        if self.line_height_multiplier.is_finite() && self.line_height_multiplier >= 1.0 {
            self.line_height_multiplier
        } else {
            1.5
        }
    }

    #[inline]
    fn effective_tab_width(&self) -> usize {
        self.tab_width.clamp(1, 16)
    }
}

/// Complete visual palette for [`EditorViewportSurface`], including syntax tokens and minimap.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EditorSurfaceTheme {
    /// Main code viewport background.
    pub background: Color,
    /// Default code foreground color.
    pub foreground: Color,
    /// Gutter background fill.
    pub gutter_background: Color,
    /// Vertical 1dp separator between gutter and code area.
    pub gutter_divider: Color,
    /// Resting line number ink.
    pub line_number: Color,
    /// Active-line number ink.
    pub line_number_active: Color,
    /// Resting fold chevron icon ink.
    pub fold_chevron: Color,
    /// Collapsed or active-line fold chevron icon ink.
    pub fold_chevron_active: Color,
    /// Fold placeholder pill (`…`) background.
    pub fold_placeholder_bg: Color,
    /// Fold placeholder pill (`…`) glyph ink.
    pub fold_placeholder_ink: Color,
    /// Active logical line highlight band in the code viewport.
    pub active_line_bg: Color,
    /// Active logical line emphasis tint in the gutter.
    pub active_line_gutter_bg: Color,
    /// Vertical indent guide hairline ink.
    pub indent_guide: Color,
    /// Primary selection range fill.
    pub selection_bg: Color,
    /// Secondary multi-cursor selection range fill.
    pub secondary_selection_bg: Color,
    /// Primary caret bar fill.
    pub caret_primary: Color,
    /// Secondary multi-cursor caret bar fill.
    pub caret_secondary: Color,
    /// Matching bracket background highlight.
    pub matching_bracket_bg: Color,
    /// Matching bracket subtle border.
    pub matching_bracket_border: Color,
    /// Non-active search match highlight fill.
    pub search_match_bg: Color,
    /// Active search match highlight fill.
    pub search_active_match_bg: Color,
    /// Active search match highlight border.
    pub search_active_match_border: Color,
    /// IME preedit composition underline ink.
    pub ime_preedit_underline: Color,
    /// Git added gutter bar color.
    pub git_added: Color,
    /// Git modified gutter bar color.
    pub git_modified: Color,
    /// Git deleted gutter bar color.
    pub git_deleted: Color,
    /// Syntax color for keywords.
    pub syntax_keyword: Color,
    /// Syntax color for directives / attributes / macros.
    pub syntax_directive: Color,
    /// Syntax color for types / components.
    pub syntax_type: Color,
    /// Syntax color for token paths / JSON keys.
    pub syntax_token_ref: Color,
    /// Syntax color for strings / chars.
    pub syntax_string: Color,
    /// Syntax color for numbers / dimensions / hex colors.
    pub syntax_number: Color,
    /// Syntax color for comments.
    pub syntax_comment: Color,
    /// Syntax color for operators.
    pub syntax_operator: Color,
    /// Syntax color for punctuation / delimiters.
    pub syntax_punctuation: Color,
    /// Syntax color for ordinary identifiers.
    pub syntax_identifier: Color,
    /// Diagnostic error ink.
    pub syntax_error: Color,
    /// Diagnostic warning ink.
    pub syntax_warning: Color,
    /// Embedded minimap & overview ruler palette.
    pub minimap: MinimapTheme,
}

impl Default for EditorSurfaceTheme {
    fn default() -> Self {
        Self::dark()
    }
}

impl EditorSurfaceTheme {
    /// Default dark Studio editor theme.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            background: Color::from_srgb8(16, 19, 26, 255),
            foreground: Color::from_srgb8(226, 232, 242, 255),
            gutter_background: Color::from_srgb8(20, 24, 32, 255),
            gutter_divider: Color::from_srgb8(38, 44, 56, 255),
            line_number: Color::from_srgb8(102, 114, 134, 255),
            line_number_active: Color::from_srgb8(214, 224, 240, 255),
            fold_chevron: Color::from_srgb8(116, 128, 150, 255),
            fold_chevron_active: Color::from_srgb8(178, 198, 232, 255),
            fold_placeholder_bg: Color::from_srgb8(42, 50, 66, 255),
            fold_placeholder_ink: Color::from_srgb8(184, 200, 226, 255),
            active_line_bg: Color::from_srgb8(26, 32, 44, 255),
            active_line_gutter_bg: Color::from_srgb8(28, 35, 48, 255),
            indent_guide: Color::from_srgb8(42, 49, 64, 180),
            selection_bg: Color::from_srgb8(64, 118, 212, 92),
            secondary_selection_bg: Color::from_srgb8(82, 132, 204, 62),
            caret_primary: Color::from_srgb8(130, 188, 255, 255),
            caret_secondary: Color::from_srgb8(168, 148, 248, 230),
            matching_bracket_bg: Color::from_srgb8(82, 138, 220, 56),
            matching_bracket_border: Color::from_srgb8(120, 174, 245, 165),
            search_match_bg: Color::from_srgb8(230, 164, 62, 68),
            search_active_match_bg: Color::from_srgb8(245, 178, 66, 128),
            search_active_match_border: Color::from_srgb8(255, 208, 110, 230),
            ime_preedit_underline: Color::from_srgb8(152, 204, 255, 255),
            git_added: Color::from_srgb8(92, 196, 130, 230),
            git_modified: Color::from_srgb8(98, 166, 246, 230),
            git_deleted: Color::from_srgb8(240, 102, 116, 230),
            syntax_keyword: Color::from_srgb8(213, 160, 255, 255),
            syntax_directive: Color::from_srgb8(196, 148, 255, 255),
            syntax_type: Color::from_srgb8(115, 205, 255, 255),
            syntax_token_ref: Color::from_srgb8(117, 224, 215, 255),
            syntax_string: Color::from_srgb8(171, 219, 137, 255),
            syntax_number: Color::from_srgb8(255, 190, 128, 255),
            syntax_comment: Color::from_srgb8(136, 150, 168, 255),
            syntax_operator: Color::from_srgb8(186, 202, 226, 255),
            syntax_punctuation: Color::from_srgb8(174, 188, 210, 255),
            syntax_identifier: Color::from_srgb8(226, 232, 242, 255),
            syntax_error: Color::from_srgb8(255, 100, 110, 255),
            syntax_warning: Color::from_srgb8(255, 199, 90, 255),
            minimap: MinimapTheme::dark(),
        }
    }

    /// Light Studio editor theme.
    #[must_use]
    pub fn light() -> Self {
        Self {
            background: Color::from_srgb8(252, 253, 255, 255),
            foreground: Color::from_srgb8(28, 34, 46, 255),
            gutter_background: Color::from_srgb8(245, 247, 251, 255),
            gutter_divider: Color::from_srgb8(218, 224, 234, 255),
            line_number: Color::from_srgb8(128, 138, 156, 255),
            line_number_active: Color::from_srgb8(36, 44, 60, 255),
            fold_chevron: Color::from_srgb8(112, 122, 140, 255),
            fold_chevron_active: Color::from_srgb8(36, 52, 82, 255),
            fold_placeholder_bg: Color::from_srgb8(228, 234, 244, 255),
            fold_placeholder_ink: Color::from_srgb8(64, 78, 102, 255),
            active_line_bg: Color::from_srgb8(238, 243, 252, 255),
            active_line_gutter_bg: Color::from_srgb8(232, 238, 249, 255),
            indent_guide: Color::from_srgb8(216, 222, 234, 210),
            selection_bg: Color::from_srgb8(56, 116, 224, 62),
            secondary_selection_bg: Color::from_srgb8(82, 134, 224, 42),
            caret_primary: Color::from_srgb8(24, 92, 214, 255),
            caret_secondary: Color::from_srgb8(112, 64, 206, 230),
            matching_bracket_bg: Color::from_srgb8(60, 120, 224, 42),
            matching_bracket_border: Color::from_srgb8(42, 100, 206, 155),
            search_match_bg: Color::from_srgb8(245, 186, 62, 82),
            search_active_match_bg: Color::from_srgb8(238, 148, 36, 138),
            search_active_match_border: Color::from_srgb8(186, 102, 10, 235),
            ime_preedit_underline: Color::from_srgb8(24, 92, 214, 255),
            git_added: Color::from_srgb8(42, 156, 88, 230),
            git_modified: Color::from_srgb8(42, 118, 218, 230),
            git_deleted: Color::from_srgb8(212, 54, 68, 230),
            syntax_keyword: Color::from_srgb8(136, 46, 188, 255),
            syntax_directive: Color::from_srgb8(120, 52, 174, 255),
            syntax_type: Color::from_srgb8(18, 110, 176, 255),
            syntax_token_ref: Color::from_srgb8(14, 128, 122, 255),
            syntax_string: Color::from_srgb8(46, 128, 56, 255),
            syntax_number: Color::from_srgb8(186, 94, 16, 255),
            syntax_comment: Color::from_srgb8(112, 124, 142, 255),
            syntax_operator: Color::from_srgb8(66, 78, 98, 255),
            syntax_punctuation: Color::from_srgb8(82, 94, 114, 255),
            syntax_identifier: Color::from_srgb8(28, 34, 46, 255),
            syntax_error: Color::from_srgb8(214, 42, 56, 255),
            syntax_warning: Color::from_srgb8(194, 124, 14, 255),
            minimap: MinimapTheme::light(),
        }
    }

    /// High-contrast accessible editor theme.
    #[must_use]
    pub fn high_contrast() -> Self {
        Self::dark().with(|t| {
            t.background = Color::from_srgb8(0, 0, 0, 255);
            t.foreground = Color::from_srgb8(255, 255, 255, 255);
            t.gutter_background = Color::from_srgb8(8, 10, 14, 255);
            t.gutter_divider = Color::from_srgb8(140, 164, 200, 255);
            t.line_number = Color::from_srgb8(198, 212, 235, 255);
            t.line_number_active = Color::from_srgb8(255, 255, 255, 255);
            t.caret_primary = Color::from_srgb8(255, 232, 92, 255);
            t.selection_bg = Color::from_srgb8(82, 152, 255, 136);
            t.syntax_comment = Color::from_srgb8(176, 194, 214, 255);
        })
    }

    /// Edits theme colors via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Resolves the foreground color for a syntax token class.
    #[must_use]
    pub const fn syntax_color(&self, kind: HighlightTokenKind) -> Color {
        match kind {
            HighlightTokenKind::Keyword => self.syntax_keyword,
            HighlightTokenKind::Directive => self.syntax_directive,
            HighlightTokenKind::Type => self.syntax_type,
            HighlightTokenKind::TokenRef => self.syntax_token_ref,
            HighlightTokenKind::String => self.syntax_string,
            HighlightTokenKind::Number => self.syntax_number,
            HighlightTokenKind::Comment => self.syntax_comment,
            HighlightTokenKind::Operator => self.syntax_operator,
            HighlightTokenKind::Punctuation => self.syntax_punctuation,
            HighlightTokenKind::Identifier => self.syntax_identifier,
            HighlightTokenKind::DiagnosticError => self.syntax_error,
            HighlightTokenKind::DiagnosticWarning => self.syntax_warning,
        }
    }

    /// Builds the [`Decoration`] for a syntax token class.
    #[must_use]
    pub fn syntax_decoration(&self, kind: HighlightTokenKind) -> Decoration {
        match kind {
            HighlightTokenKind::DiagnosticError => Decoration::wavy_underline(self.syntax_error),
            HighlightTokenKind::DiagnosticWarning => {
                Decoration::wavy_underline(self.syntax_warning)
            }
            other => Decoration::syntax(self.syntax_color(other)),
        }
    }
}

// ============================================================================
// Input, Modifiers, Layout Regions & Hit-Test Contracts
// ============================================================================

/// Keyboard modifier flags for pointer and keyboard interactions on [`EditorViewportSurface`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EditorModifiers {
    /// Shift modifier (selection extension).
    pub shift: bool,
    /// Platform primary shortcut modifier (`Ctrl` on Windows/Linux, `Cmd` on macOS).
    pub primary: bool,
    /// Alt / Option modifier (rectangular column selection).
    pub alt: bool,
}

impl EditorModifiers {
    /// Creates modifier flags.
    #[must_use]
    pub const fn new(shift: bool, primary: bool, alt: bool) -> Self {
        Self {
            shift,
            primary,
            alt,
        }
    }
}

/// Read-only context supplied to a custom [`EditorViewportSurface`] before-input hook.
#[derive(Debug, Clone)]
pub struct EditorBeforeInputEvent<'a> {
    kind: BeforeInputKind,
    data: &'a str,
    doc_len_bytes: usize,
    doc_len_scalars: usize,
    replaced_scalars: usize,
    inserted_scalars: usize,
}

impl<'a> EditorBeforeInputEvent<'a> {
    /// Semantic edit category.
    #[inline]
    #[must_use]
    pub const fn kind(&self) -> BeforeInputKind {
        self.kind
    }

    /// Proposed incoming text.
    #[inline]
    #[must_use]
    pub const fn data(&self) -> &'a str {
        self.data
    }

    /// Document byte length prior to applying this edit.
    #[inline]
    #[must_use]
    pub const fn doc_len_bytes(&self) -> usize {
        self.doc_len_bytes
    }

    /// Document Unicode scalar count prior to applying this edit.
    #[inline]
    #[must_use]
    pub const fn doc_len_scalars(&self) -> usize {
        self.doc_len_scalars
    }

    /// Total scalars removed across selected ranges.
    #[inline]
    #[must_use]
    pub const fn replaced_scalars(&self) -> usize {
        self.replaced_scalars
    }

    /// Resulting document scalar count if accepted unchanged.
    #[inline]
    #[must_use]
    pub const fn resulting_scalars(&self) -> usize {
        self.doc_len_scalars
            .saturating_sub(self.replaced_scalars)
            .saturating_add(self.inserted_scalars)
    }
}

type EditorBeforeInputFn = dyn Fn(&EditorBeforeInputEvent<'_>) -> BeforeInputDecision + Send + Sync;

/// Partitioned sub-rectangles of [`EditorViewportSurface`] in surface-local logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct EditorLayoutRegions {
    /// Full surface rectangle.
    pub surface_bounds: Rect,
    /// Full left gutter band (line numbers + git diff stripe + fold column).
    pub gutter_rect: Rect,
    /// Line-number sub-column inside the gutter.
    pub line_number_rect: Rect,
    /// Fold chevron sub-column inside the gutter.
    pub fold_column_rect: Rect,
    /// Main clipped code viewport rectangle.
    pub code_rect: Rect,
    /// Right-hand GPU minimap + overview ruler rectangle (`width == 0` when hidden).
    pub minimap_rect: Rect,
}

/// Result of hit-testing a surface-local coordinate against [`EditorViewportSurface`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum EditorSurfaceHit {
    /// Point landed inside the gutter line-number column.
    GutterLineNumber {
        /// Zero-based document line index.
        doc_line: usize,
    },
    /// Point landed on a gutter fold chevron.
    GutterFoldChevron {
        /// Zero-based document header line index.
        doc_line: usize,
        /// Whether the fold is currently collapsed.
        collapsed: bool,
    },
    /// Point landed on an inline fold placeholder pill (`…`).
    FoldPlaceholder {
        /// Zero-based document header line index.
        doc_line: usize,
        /// Collapsed fold range represented by this pill.
        fold: FoldRange,
    },
    /// Point resolved to a legal grapheme boundary in the code viewport.
    Text {
        /// Document-absolute UTF-8 byte offset.
        byte: usize,
        /// Visual affinity at soft-wrap seams.
        affinity: EditorAffinity,
        /// Zero-based document line index.
        doc_line: usize,
        /// Zero-based visual line index within `doc_line`.
        visual_line: usize,
        /// Whether the point fell directly over shaped text bounds.
        inside_text: bool,
    },
    /// Point landed inside the interactive minimap / overview ruler.
    Minimap {
        /// Target vertical scroll offset corresponding to the hit.
        scroll_y: f64,
        /// Approximate document line under the hit.
        doc_line: usize,
    },
    /// Point fell outside the surface rectangle.
    Outside,
}

/// Outcome of a pointer or drag event handled by [`EditorViewportSurface`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EditorInputOutcome {
    /// Whether the surface consumed the event.
    pub handled: bool,
    /// Whether visual state changed and requires repaint.
    pub needs_repaint: bool,
    /// Whether active selection changed.
    pub selection_changed: bool,
    /// Whether scroll position changed.
    pub scroll_changed: bool,
    /// Whether fold state toggled.
    pub folds_changed: bool,
}

/// Telemetry counters for the bounded Parley shaped-line LRU cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShapedCacheStats {
    /// Number of occupied slots in the LRU cache.
    pub cached_lines: usize,
    /// Configured maximum slot capacity.
    pub capacity: usize,
    /// Cumulative LRU cache hits.
    pub hits: u64,
    /// Cumulative LRU cache misses (Parley shapes).
    pub misses: u64,
}

// ============================================================================
// Shaped-Line Cache & Parley Visual-Line Geometry
// ============================================================================

/// Exact Parley visual-line metrics cached per logical line (shared source of truth across
/// painting, gutter/fold alignment, selection rects, underlines, and hit-testing).
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct ShapedVisualLine {
    /// Zero-based visual line index within its logical line.
    pub visual_index: usize,
    /// Original logical line-relative UTF-8 byte range covered by this visual line.
    pub line_bytes: Range<usize>,
    /// Exact Parley visual line box in line-local logical pixels (`y = 0` at logical line top).
    pub bounds: Rect,
    /// Exact Parley alphabetic baseline Y in line-local logical pixels.
    pub baseline: f32,
    /// Exact Parley caret top Y in line-local logical pixels.
    pub caret_top: f32,
    /// Exact Parley caret height in line-local logical pixels.
    pub caret_height: f32,
    /// Range into the parent shaped line's caret-stop array.
    pub stop_range: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ShapedCaretStop {
    line_byte: usize,
    up_line: usize,
    up_x: f32,
    down_line: usize,
    down_x: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ShapedGlyphRun {
    start: u32,
    count: u32,
    color: Color,
}

#[derive(Debug, Clone, Default)]
struct CachedShapedLine {
    occupied: bool,
    line_index: usize,
    slice_start: usize,
    slice_end: usize,
    slice_origin_x: f32,
    slice_is_partial: bool,
    syntax_state_in: u64,
    style_epoch: u64,
    last_used: u64,
    glyphs: Vec<PositionedGlyph>,
    runs: Vec<ShapedGlyphRun>,
    visual_lines: Vec<ShapedVisualLine>,
    stops: Vec<ShapedCaretStop>,
    total_height: f32,
    max_width: f32,
    estimated_full_width: f32,
}

impl CachedShapedLine {
    fn clear_payload(&mut self) {
        self.glyphs.clear();
        self.runs.clear();
        self.visual_lines.clear();
        self.stops.clear();
        self.total_height = 0.0;
        self.max_width = 0.0;
        self.estimated_full_width = 0.0;
    }

    fn caret_x_and_line(&self, line_byte: usize, affinity: EditorAffinity) -> (usize, f32) {
        if self.stops.is_empty() {
            return (0, self.slice_origin_x);
        }
        let idx = self
            .stops
            .partition_point(|s| s.line_byte < line_byte)
            .min(self.stops.len() - 1);
        let stop = self.stops[idx];
        let (vl, x) = match affinity {
            EditorAffinity::Upstream => (stop.up_line, stop.up_x),
            EditorAffinity::Downstream => (stop.down_line, stop.down_x),
        };
        (
            vl.min(self.visual_lines.len().saturating_sub(1)),
            self.slice_origin_x + x,
        )
    }

    fn hit_test_visual_line(
        &self,
        visual_line: usize,
        line_x: f32,
    ) -> (usize, EditorAffinity, bool) {
        let Some(vl) = self.visual_lines.get(visual_line) else {
            return (self.slice_start, EditorAffinity::Downstream, false);
        };
        let rel_x = line_x - self.slice_origin_x;
        let inside = rel_x >= vl.bounds.x && rel_x <= vl.bounds.x + vl.bounds.width;
        let mut best_byte = self.slice_start;
        let mut best_affinity = EditorAffinity::Downstream;
        let mut best_dist = f32::INFINITY;

        for stop in &self.stops[vl.stop_range.clone()] {
            if stop.down_line == visual_line {
                let d = (rel_x - stop.down_x).abs();
                if d < best_dist {
                    best_dist = d;
                    best_byte = stop.line_byte;
                    best_affinity = EditorAffinity::Downstream;
                }
            }
            if stop.up_line == visual_line {
                let d = (rel_x - stop.up_x).abs();
                if d < best_dist {
                    best_dist = d;
                    best_byte = stop.line_byte;
                    best_affinity = EditorAffinity::Upstream;
                }
            }
        }
        // Fallback scan if stops span visual lines asymmetrically at wrap boundaries.
        if !best_dist.is_finite() {
            for stop in &self.stops {
                if stop.down_line == visual_line {
                    let d = (rel_x - stop.down_x).abs();
                    if d < best_dist {
                        best_dist = d;
                        best_byte = stop.line_byte;
                        best_affinity = EditorAffinity::Downstream;
                    }
                }
                if stop.up_line == visual_line {
                    let d = (rel_x - stop.up_x).abs();
                    if d < best_dist {
                        best_dist = d;
                        best_byte = stop.line_byte;
                        best_affinity = EditorAffinity::Upstream;
                    }
                }
            }
        }
        (best_byte, best_affinity, inside)
    }
}

#[derive(Debug, Clone)]
struct ShapedLineCache {
    slots: Vec<CachedShapedLine>,
    /// Open-addressed hash table mapping `line_index` -> `slot_index + 1` (`0` = empty).
    index_table: Vec<u32>,
    mask: usize,
    tick: u64,
    hits: u64,
    misses: u64,
}

impl ShapedLineCache {
    fn new(capacity: usize) -> Self {
        let cap = capacity.max(16);
        let table_len = (cap * 2).next_power_of_two();
        Self {
            slots: vec![CachedShapedLine::default(); cap],
            index_table: vec![0; table_len],
            mask: table_len - 1,
            tick: 1,
            hits: 0,
            misses: 0,
        }
    }

    fn capacity(&self) -> usize {
        self.slots.len()
    }

    fn occupied_count(&self) -> usize {
        self.slots.iter().filter(|s| s.occupied).count()
    }

    fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.occupied = false;
        }
        self.index_table.fill(0);
    }

    fn hash_line(line: usize) -> usize {
        // Fibonacci / splitmix hash step for uniform distribution across contiguous line indices.
        line.wrapping_mul(0x9E37_79B9_7F4A_7C15_u64 as usize)
    }

    fn rebuild_index(&mut self) {
        self.index_table.fill(0);
        for slot_idx in 0..self.slots.len() {
            if self.slots[slot_idx].occupied {
                let line_index = self.slots[slot_idx].line_index;
                self.insert_index_entry(line_index, slot_idx);
            }
        }
    }

    fn insert_index_entry(&mut self, line_index: usize, slot_idx: usize) {
        let mut idx = Self::hash_line(line_index) & self.mask;
        loop {
            if self.index_table[idx] == 0 {
                self.index_table[idx] = (slot_idx + 1) as u32;
                return;
            }
            idx = (idx + 1) & self.mask;
        }
    }

    fn lookup(
        &mut self,
        line_index: usize,
        slice: Range<usize>,
        syntax_state_in: u64,
        style_epoch: u64,
    ) -> Option<usize> {
        let mut idx = Self::hash_line(line_index) & self.mask;
        loop {
            let raw = self.index_table[idx];
            if raw == 0 {
                return None;
            }
            let slot_idx = (raw - 1) as usize;
            let slot = &mut self.slots[slot_idx];
            if slot.occupied
                && slot.line_index == line_index
                && slot.style_epoch == style_epoch
                && slot.syntax_state_in == syntax_state_in
                && slot.slice_start == slice.start
                && slot.slice_end == slice.end
            {
                self.tick = self.tick.saturating_add(1);
                slot.last_used = self.tick;
                self.hits = self.hits.saturating_add(1);
                return Some(slot_idx);
            }
            idx = (idx + 1) & self.mask;
        }
    }

    fn lookup_any_slice_index(&self, line_index: usize, style_epoch: u64) -> Option<usize> {
        let mut idx = Self::hash_line(line_index) & self.mask;
        loop {
            let raw = self.index_table[idx];
            if raw == 0 {
                return None;
            }
            let slot_idx = (raw - 1) as usize;
            let slot = &self.slots[slot_idx];
            if slot.occupied && slot.line_index == line_index && slot.style_epoch == style_epoch {
                return Some(slot_idx);
            }
            idx = (idx + 1) & self.mask;
        }
    }

    fn lookup_any_slice(&self, line_index: usize, style_epoch: u64) -> Option<&CachedShapedLine> {
        self.lookup_any_slice_index(line_index, style_epoch)
            .map(|idx| &self.slots[idx])
    }

    fn allocate_slot_for(
        &mut self,
        line_index: usize,
        slice: Range<usize>,
        slice_origin_x: f32,
        slice_is_partial: bool,
        syntax_state_in: u64,
        style_epoch: u64,
    ) -> usize {
        self.misses = self.misses.saturating_add(1);
        self.tick = self.tick.saturating_add(1);

        // Reuse an existing slot for the same `line_index` if present (e.g. horizontal slice shift
        // or style epoch change), else first free slot, else LRU victim.
        let mut target = None;
        let mut free_slot = None;
        let mut lru_slot = 0usize;
        let mut lru_tick = u64::MAX;

        for (i, slot) in self.slots.iter().enumerate() {
            if slot.occupied && slot.line_index == line_index {
                target = Some(i);
                break;
            }
            if !slot.occupied {
                if free_slot.is_none() {
                    free_slot = Some(i);
                }
            } else if slot.last_used < lru_tick {
                lru_tick = slot.last_used;
                lru_slot = i;
            }
        }
        let chosen = target.or(free_slot).unwrap_or(lru_slot);
        let slot = &mut self.slots[chosen];
        slot.clear_payload();
        slot.occupied = true;
        slot.line_index = line_index;
        slot.slice_start = slice.start;
        slot.slice_end = slice.end;
        slot.slice_origin_x = slice_origin_x;
        slot.slice_is_partial = slice_is_partial;
        slot.syntax_state_in = syntax_state_in;
        slot.style_epoch = style_epoch;
        slot.last_used = self.tick;
        self.rebuild_index();
        chosen
    }

    /// Incrementally shifts surviving cached lines across an edit and evicts ONLY lines inside
    /// edited old runs or converged grammar-dirty ranges.
    fn apply_change_desc(
        &mut self,
        old_rope: &Rope,
        new_rope: &Rope,
        desc: &ChangeDesc,
        dirty_lines: &[Range<usize>],
    ) {
        if desc.is_empty() {
            return;
        }
        let Some(runs) = desc.line_runs(old_rope, new_rope, true) else {
            self.clear();
            return;
        };
        for slot in &mut self.slots {
            if !slot.occupied {
                continue;
            }
            let old_line = slot.line_index;
            let mut shift = 0isize;
            let mut invalidated = false;
            for (old_run, new_run) in &runs {
                if old_line < old_run.start {
                    break;
                }
                if old_line < old_run.end {
                    invalidated = true;
                    break;
                }
                shift = new_run.end as isize - old_run.end as isize;
            }
            if invalidated {
                slot.occupied = false;
                continue;
            }
            let new_line = old_line.saturating_add_signed(shift);
            if dirty_lines
                .iter()
                .any(|dirty| new_line >= dirty.start && new_line < dirty.end)
            {
                slot.occupied = false;
            } else {
                slot.line_index = new_line;
            }
        }
        self.rebuild_index();
    }
}

#[derive(Debug, Clone, Default)]
struct CachedGlyphPiece {
    glyphs: Vec<PositionedGlyph>,
    advance: f32,
    baseline: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum DragMode {
    None,
    Char {
        anchor_byte: usize,
    },
    Word {
        anchor_start: usize,
        anchor_end: usize,
    },
    Line {
        anchor_line: usize,
    },
    Column {
        anchor_doc_x: f32,
        anchor_vis_row: usize,
    },
    Minimap,
}

// ============================================================================
// EditorViewportSurface
// ============================================================================

/// Retained live code-editor viewport surface combining `EditorDocument`, `VirtualLineViewport`,
/// pluggable `LanguageGrammar`, linear NFA `SearchSession`, bounded Parley shaped-line LRU cache,
/// GPU minimap/overview ruler, full interactive input, and windowed IME/AccessKit projection.
pub struct EditorViewportSurface {
    document: EditorDocument,
    viewport: VirtualLineViewport,
    grammar: Box<dyn LanguageGrammar>,
    highlight: HighlightState,
    structural_folds: Vec<StructuralFold>,
    folds_doc_revision: u64,
    search: SearchSession,
    config: EditorSurfaceConfig,
    theme: EditorSurfaceTheme,
    before_input_policy: BeforeInputPolicy,
    before_input_hook: Option<Arc<EditorBeforeInputFn>>,

    scroll_x: f64,
    scroll_y: f64,
    surface_bounds: Rect,
    focused: bool,
    caret_blink_visible: bool,
    last_blink_ns: u64,
    primary_affinity: EditorAffinity,
    ime_preedit: Option<ActivePreedit>,

    diagnostics: RangeSet<Decoration>,
    overview_markers: Vec<OverviewMarker>,
    git_diffs: Vec<GitDiffMarker>,

    // Bounded Parley shaped-line LRU cache & pre-shaped gutter glyphs.
    shaped_cache: ShapedLineCache,
    style_epoch: u64,
    metrics_epoch: u64,
    last_font_db_rev: u64,
    last_wrap_width_bits: u32,
    mono_advance: f32,
    default_line_height: f32,
    default_baseline: f32,
    default_underline_offset: f32,
    digit_glyphs: [CachedGlyphPiece; 10],
    ellipsis_glyph: CachedGlyphPiece,
    chevron_right: Icon,
    chevron_down: Icon,

    // Reusable scratch buffers for 0 B steady-state paint / scroll / cursor move / blink.
    scratch_tree: UiTree,
    scratch_node: NodeId,
    scratch_paint_cache: PaintCache,
    scratch_draw_list: DrawList,
    scratch_line_buf: String,
    scratch_display_buf: String,
    scratch_disp_to_line: Vec<usize>,
    scratch_line_to_disp: Vec<usize>,
    scratch_spans: Vec<HighlightSpan>,
    scratch_dirty_lines: Vec<Range<usize>>,
    scratch_bracket_text: String,
    scratch_bracket_stack: Vec<(char, usize)>,
    cached_bracket_key: (u64, usize),
    cached_bracket_pair: Option<(usize, usize)>,

    // Interactive drag & minimap state.
    drag_mode: DragMode,
    last_pointer_pos: Option<[f32; 2]>,
    minimap_renderer: MinimapRenderer,
    minimap_interaction: MinimapInteraction,
    last_minimap_metrics: MinimapMetrics,
}

impl fmt::Debug for EditorViewportSurface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorViewportSurface")
            .field("doc_revision", &self.document.revision())
            .field("lines", &self.document.rope().line_count())
            .field("grammar", &self.grammar.id())
            .field("scroll_x", &self.scroll_x)
            .field("scroll_y", &self.scroll_y)
            .field("focused", &self.focused)
            .field("cached_lines", &self.shaped_cache.occupied_count())
            .finish()
    }
}

impl Default for EditorViewportSurface {
    fn default() -> Self {
        Self::new(
            "",
            EditorSurfaceConfig::default(),
            EditorSurfaceTheme::default(),
        )
    }
}

impl EditorViewportSurface {
    /// Creates a live editor surface initialized with `text`, `config`, and `theme` using
    /// [`FretGrammar`] as the default zero-dependency grammar.
    #[must_use]
    pub fn new(text: &str, config: EditorSurfaceConfig, theme: EditorSurfaceTheme) -> Self {
        Self::with_grammar(text, Box::new(FretGrammar), config, theme)
    }

    /// Creates a live editor surface with an explicit pluggable [`LanguageGrammar`].
    #[must_use]
    pub fn with_grammar(
        text: &str,
        grammar: Box<dyn LanguageGrammar>,
        config: EditorSurfaceConfig,
        theme: EditorSurfaceTheme,
    ) -> Self {
        let document = EditorDocument::from_text(text);
        let est_line_h = config.effective_font_size() * config.effective_line_height_mult();
        let viewport = VirtualLineViewport::new(ViewportConfig::default().with(|v| {
            v.default_line_height = est_line_h;
            v.overscan_lines = config.overscan_lines;
        }));
        let mut highlight = HighlightState::default();
        // Avoid eagerly tokenizing 100k+ lines on construction; tokenize lazily or rebuild for
        // moderate files (<= 2048 lines) right away so highlights are immediate.
        if document.rope().line_count() <= 2_048 {
            let tokenizer = GrammarTokenizer::new(&*grammar);
            highlight.rebuild(document.rope(), &tokenizer, |k| theme.syntax_decoration(k));
        }

        let mut scratch_tree = UiTree::new();
        let scratch_node = scratch_tree.spawn(NodeKind::Text("".into()), NodeStyle::default());

        let chevron_right = Icon::new([IconPath::new(
            "M9 6l6 6-6 6",
            IconStyle::Stroke { width: 2.0 },
        )]);
        let chevron_down = Icon::new([IconPath::new(
            "M6 9l6 6 6-6",
            IconStyle::Stroke { width: 2.0 },
        )]);

        let max_cached = config.max_cached_lines.max(16);
        let mut surface = Self {
            document,
            viewport,
            grammar,
            highlight,
            structural_folds: Vec::new(),
            folds_doc_revision: 0,
            search: SearchSession::new(),
            config,
            theme,
            before_input_policy: BeforeInputPolicy::AllowAll,
            before_input_hook: None,
            scroll_x: 0.0,
            scroll_y: 0.0,
            surface_bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
            focused: true,
            caret_blink_visible: true,
            last_blink_ns: 0,
            primary_affinity: EditorAffinity::Downstream,
            ime_preedit: None,
            diagnostics: RangeSet::default(),
            overview_markers: Vec::new(),
            git_diffs: Vec::new(),
            shaped_cache: ShapedLineCache::new(max_cached),
            style_epoch: 1,
            metrics_epoch: 0,
            last_font_db_rev: u64::MAX,
            last_wrap_width_bits: 0,
            mono_advance: 8.4,
            default_line_height: est_line_h,
            default_baseline: est_line_h * 0.78,
            default_underline_offset: 2.0,
            digit_glyphs: std::array::from_fn(|_| CachedGlyphPiece::default()),
            ellipsis_glyph: CachedGlyphPiece::default(),
            chevron_right,
            chevron_down,
            scratch_tree,
            scratch_node,
            scratch_paint_cache: PaintCache::new(),
            scratch_draw_list: DrawList::new(),
            scratch_line_buf: String::with_capacity(256),
            scratch_display_buf: String::with_capacity(256),
            scratch_disp_to_line: Vec::new(),
            scratch_line_to_disp: Vec::new(),
            scratch_spans: Vec::with_capacity(64),
            scratch_dirty_lines: Vec::with_capacity(16),
            scratch_bracket_text: String::with_capacity(1024),
            scratch_bracket_stack: Vec::with_capacity(64),
            cached_bracket_key: (0, usize::MAX),
            cached_bracket_pair: None,
            drag_mode: DragMode::None,
            last_pointer_pos: None,
            minimap_renderer: MinimapRenderer::new(),
            minimap_interaction: MinimapInteraction::new(),
            last_minimap_metrics: MinimapMetrics::default(),
        };
        if surface.document.rope().line_count() <= 4_096 {
            surface.refresh_structural_folds();
        }
        surface
    }

    // ------------------------------------------------------------------------
    // Accessors & Configuration Mutators
    // ------------------------------------------------------------------------

    /// Borrows the backing [`EditorDocument`].
    #[inline]
    #[must_use]
    pub fn document(&self) -> &EditorDocument {
        &self.document
    }

    /// Borrows the backing [`Rope`].
    #[inline]
    #[must_use]
    pub fn rope(&self) -> &Rope {
        self.document.rope()
    }

    /// Borrows the active multi-cursor [`SelectionSet`].
    #[inline]
    #[must_use]
    pub fn selection(&self) -> &SelectionSet {
        self.document.selection()
    }

    /// Borrows the [`VirtualLineViewport`].
    #[inline]
    #[must_use]
    pub fn viewport(&self) -> &VirtualLineViewport {
        &self.viewport
    }

    /// Borrows the installed [`LanguageGrammar`].
    #[inline]
    #[must_use]
    pub fn grammar(&self) -> &dyn LanguageGrammar {
        &*self.grammar
    }

    /// Borrows the active [`SearchSession`].
    #[inline]
    #[must_use]
    pub fn search(&self) -> &SearchSession {
        &self.search
    }

    /// Mutably borrows the [`SearchSession`].
    #[inline]
    pub fn search_mut(&mut self) -> &mut SearchSession {
        &mut self.search
    }

    /// Borrows the current [`EditorSurfaceConfig`].
    #[inline]
    #[must_use]
    pub fn config(&self) -> &EditorSurfaceConfig {
        &self.config
    }

    /// Borrows the current [`EditorSurfaceTheme`].
    #[inline]
    #[must_use]
    pub fn theme(&self) -> &EditorSurfaceTheme {
        &self.theme
    }

    /// Returns current `(scroll_x, scroll_y)` in logical pixels.
    #[inline]
    #[must_use]
    pub const fn scroll_offset(&self) -> (f64, f64) {
        (self.scroll_x, self.scroll_y)
    }

    /// Sets the surface bounds in surface-local logical pixels.
    pub fn set_bounds(&mut self, bounds: Rect) {
        self.surface_bounds = bounds;
    }

    /// Updates [`EditorSurfaceConfig`], invalidating cached shaped lines when typography or wrap
    /// inputs change.
    pub fn set_config(&mut self, config: EditorSurfaceConfig) {
        let typography_changed = self.config.font_family != config.font_family
            || self.config.font_size.to_bits() != config.font_size.to_bits()
            || self.config.text_scale.to_bits() != config.text_scale.to_bits()
            || self.config.line_height_multiplier.to_bits()
                != config.line_height_multiplier.to_bits()
            || self.config.scale_factor.to_bits() != config.scale_factor.to_bits()
            || self.config.tab_width != config.tab_width
            || self.config.word_wrap != config.word_wrap
            || self.config.horizontal_slice_threshold_bytes
                != config.horizontal_slice_threshold_bytes;
        let cache_resized = self.config.max_cached_lines != config.max_cached_lines;
        self.config = config;
        if cache_resized {
            self.shaped_cache = ShapedLineCache::new(self.config.max_cached_lines);
        }
        if typography_changed {
            self.style_epoch = self.style_epoch.saturating_add(1);
            self.metrics_epoch = 0;
            self.shaped_cache.clear();
            self.viewport.extents_mut().clear_overrides();
        }
    }

    /// Updates [`EditorSurfaceTheme`], invalidating cached shaped glyph colors if syntax colors
    /// changed.
    pub fn set_theme(&mut self, theme: EditorSurfaceTheme) {
        if self.theme != theme {
            self.theme = theme;
            self.style_epoch = self.style_epoch.saturating_add(1);
            self.shaped_cache.clear();
        }
    }

    /// Swaps the active pluggable [`LanguageGrammar`] and invalidates cached syntax state.
    pub fn set_grammar(&mut self, grammar: Box<dyn LanguageGrammar>) {
        self.grammar = grammar;
        self.highlight = HighlightState::default();
        if self.document.rope().line_count() <= 2_048 {
            let tokenizer = GrammarTokenizer::new(&*self.grammar);
            let theme = self.theme;
            self.highlight
                .rebuild(self.document.rope(), &tokenizer, |k| {
                    theme.syntax_decoration(k)
                });
        }
        self.structural_folds.clear();
        self.folds_doc_revision = 0;
        if self.document.rope().line_count() <= 4_096 {
            self.refresh_structural_folds();
        }
        self.style_epoch = self.style_epoch.saturating_add(1);
        self.shaped_cache.clear();
        self.cached_bracket_key = (0, usize::MAX);
    }

    /// Installs a [`BeforeInputPolicy`] (evaluated on user text mutations and IME commits, never
    /// interrupting active IME preedit composition).
    pub fn set_before_input_policy(&mut self, policy: BeforeInputPolicy) {
        self.before_input_policy = policy;
    }

    /// Installs a custom before-input validation/transform callback.
    pub fn set_before_input_hook(
        &mut self,
        hook: impl Fn(&EditorBeforeInputEvent<'_>) -> BeforeInputDecision + Send + Sync + 'static,
    ) {
        self.before_input_hook = Some(Arc::new(hook));
    }

    /// Clears any custom before-input hook.
    pub fn clear_before_input_hook(&mut self) {
        self.before_input_hook = None;
    }

    /// Installs diagnostic underline decorations (`RangeSet<Decoration>`) and optional overview
    /// ruler summaries.
    pub fn set_diagnostics(
        &mut self,
        decorations: RangeSet<Decoration>,
        overview_markers: Vec<OverviewMarker>,
    ) {
        self.diagnostics = decorations;
        self.overview_markers = overview_markers;
    }

    /// Installs sorted VCS diff gutter/minimap markers.
    pub fn set_git_diffs(&mut self, mut markers: Vec<GitDiffMarker>) {
        markers.sort_unstable_by_key(|m| m.line);
        markers.dedup_by_key(|m| m.line);
        self.git_diffs = markers;
    }

    /// Returns extracted structural folds for the current document.
    #[inline]
    #[must_use]
    pub fn structural_folds(&self) -> &[StructuralFold] {
        &self.structural_folds
    }

    /// Refreshes structural fold candidates using [`LanguageGrammar::extract_structural_folds_in_lines`].
    pub fn refresh_structural_folds(&mut self) {
        let total = self.document.rope().line_count();
        self.structural_folds = self
            .grammar
            .extract_structural_folds_in_lines(self.document.rope(), 0..total);
        self.folds_doc_revision = self.document.revision();
    }

    /// Toggles the fold starting at `header_line`, applying reading-anchor scroll compensation.
    pub fn toggle_fold_at(&mut self, header_line: usize) -> bool {
        let existing = self
            .viewport
            .folds()
            .ranges()
            .find(|r| r.start_line == header_line);
        if let Some(existing) = existing {
            let delta = self
                .viewport
                .update_folds_anchored(|f| f.toggle_fold(existing));
            self.scroll_y = (self.scroll_y + delta).max(0.0);
            return true;
        }
        if let Ok(idx) = self
            .structural_folds
            .binary_search_by_key(&header_line, |f| f.range.start_line)
        {
            let range = self.structural_folds[idx].range;
            let delta = self
                .viewport
                .update_folds_anchored(|f| f.toggle_fold(range));
            self.scroll_y = (self.scroll_y + delta).max(0.0);
            return true;
        }
        false
    }

    /// Installs an explicit fold range on the viewport.
    pub fn toggle_fold_range(&mut self, range: FoldRange) {
        let delta = self
            .viewport
            .update_folds_anchored(|f| f.toggle_fold(range));
        self.scroll_y = (self.scroll_y + delta).max(0.0);
    }

    /// Returns bounded shaped-line LRU cache statistics.
    #[must_use]
    pub fn shaped_cache_stats(&self) -> ShapedCacheStats {
        ShapedCacheStats {
            cached_lines: self.shaped_cache.occupied_count(),
            capacity: self.shaped_cache.capacity(),
            hits: self.shaped_cache.hits,
            misses: self.shaped_cache.misses,
        }
    }

    /// Returns the shaped horizontal byte slice currently cached for `doc_line`, if present.
    #[must_use]
    pub fn cached_line_slice(&self, doc_line: usize) -> Option<Range<usize>> {
        self.shaped_cache
            .lookup_any_slice(doc_line, self.style_epoch)
            .map(|slot| slot.slice_start..slot.slice_end)
    }

    /// Sets focus state; losing focus parks caret blinking (`WakeDemand::Parked`).
    pub fn set_focused(&mut self, focused: bool, now_ns: u64) {
        self.focused = focused;
        self.caret_blink_visible = focused;
        self.last_blink_ns = now_ns;
    }

    /// Returns whether this editor surface currently owns keyboard focus.
    #[inline]
    #[must_use]
    pub const fn is_focused(&self) -> bool {
        self.focused
    }

    /// Advances caret blink phase using caller-injected monotonic time `now_ns` (never reads an
    /// ambient OS clock). Returns `true` when caret visibility toggled.
    pub fn tick_blink(&mut self, now_ns: u64) -> bool {
        if !self.focused || self.config.caret_blink_interval_ms == 0 {
            let target = self.focused;
            let changed = self.caret_blink_visible != target;
            self.caret_blink_visible = target;
            return changed;
        }
        let interval_ns = u64::from(self.config.caret_blink_interval_ms).saturating_mul(1_000_000);
        if now_ns.saturating_sub(self.last_blink_ns) >= interval_ns {
            self.caret_blink_visible = !self.caret_blink_visible;
            self.last_blink_ns = now_ns;
            return true;
        }
        false
    }

    /// Reports the exact [`WakeDemand`] needed by the host scheduler:
    /// - [`WakeDemand::ContinuousFrame`] during active drag edge-scrolling;
    /// - [`WakeDemand::OneShotDeadline`] for active caret blinking while focused;
    /// - [`WakeDemand::Parked`] whenever idle or unfocused.
    #[must_use]
    pub fn wake_demand(&self, now_ns: u64) -> WakeDemand {
        if self.drag_mode != DragMode::None
            && self
                .last_pointer_pos
                .is_some_and(|pos| !rect_contains(self.layout_regions().code_rect, pos))
        {
            return WakeDemand::ContinuousFrame;
        }
        if !self.focused || self.config.caret_blink_interval_ms == 0 {
            return WakeDemand::Parked;
        }
        let interval_ns = u64::from(self.config.caret_blink_interval_ms).saturating_mul(1_000_000);
        let base = self.last_blink_ns.max(now_ns.saturating_sub(interval_ns));
        WakeDemand::OneShotDeadline {
            deadline_ns: base.saturating_add(interval_ns),
        }
    }

    /// Pre-warms reusable slot, search, minimap, and shaped-line caches for `bounds` so
    /// steady-state scroll, caret move, blink, and minimap redraws incur `0 B` heap allocations.
    pub fn prewarm(&mut self, bounds: Rect, text_cache: &mut TextLayoutCache, out: &mut DrawList) {
        self.surface_bounds = bounds;
        self.ensure_font_metrics(text_cache);
        let max_vis = ((bounds.height / self.default_line_height.max(1.0)).ceil() as usize)
            .saturating_add(self.config.overscan_lines * 2 + 16);
        self.viewport.prewarm(max_vis, 256, 512);
        self.search.prewarm(256, 256);
        self.minimap_renderer.prewarm(512);
        if self.scratch_bracket_text.capacity() < BRACKET_SEARCH_RADIUS * 2 + 64 {
            self.scratch_bracket_text.reserve(
                (BRACKET_SEARCH_RADIUS * 2 + 64).saturating_sub(self.scratch_bracket_text.len()),
            );
        }
        // Run one initial paint into `out` to warm `DrawList` columns & visible shaped lines.
        out.clear();
        self.paint(bounds, 1.0, text_cache, out);
    }

    /// Computes surface-local sub-rectangles (gutter, line numbers, fold column, code area,
    /// minimap) from the current bounds and document line count (`0 B`).
    #[must_use]
    pub fn layout_regions(&self) -> EditorLayoutRegions {
        let bounds = self.surface_bounds;
        let minimap_w = if self.config.show_minimap && bounds.width > 180.0 {
            self.config.minimap.width.clamp(32.0, bounds.width * 0.35)
        } else {
            0.0
        };
        let minimap_rect = Rect::new(
            bounds.x + bounds.width - minimap_w,
            bounds.y,
            minimap_w,
            bounds.height,
        );

        let (gutter_w, num_w, fold_w) = if self.config.show_gutter {
            let digits = decimal_digits(self.document.rope().line_count().max(1)).max(3);
            let num_w = if self.config.show_line_numbers {
                (digits as f32) * self.mono_advance + 16.0
            } else {
                0.0
            };
            let fold_w = if self.config.show_fold_column {
                (self.default_line_height * 0.85).clamp(16.0, 28.0)
            } else {
                0.0
            };
            let total = (num_w + fold_w + 4.0).min((bounds.width - minimap_w) * 0.45);
            (
                total,
                num_w.min(total),
                fold_w.min((total - num_w).max(0.0)),
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        let gutter_rect = Rect::new(bounds.x, bounds.y, gutter_w, bounds.height);
        let line_number_rect = Rect::new(bounds.x, bounds.y, num_w, bounds.height);
        let fold_column_rect = Rect::new(bounds.x + num_w, bounds.y, fold_w, bounds.height);
        let code_x = bounds.x + gutter_w;
        let code_w = (bounds.width - gutter_w - minimap_w).max(0.0);
        let code_rect = Rect::new(code_x, bounds.y, code_w, bounds.height);

        EditorLayoutRegions {
            surface_bounds: bounds,
            gutter_rect,
            line_number_rect,
            fold_column_rect,
            code_rect,
            minimap_rect,
        }
    }

    // ------------------------------------------------------------------------
    // Scrolling & Navigation
    // ------------------------------------------------------------------------

    /// Sets vertical and horizontal scroll offsets, clamping cleanly to valid bounds.
    pub fn set_scroll(&mut self, scroll_x: f64, scroll_y: f64) {
        self.scroll_x = if scroll_x.is_finite() {
            scroll_x.max(0.0)
        } else {
            0.0
        };
        let total_vis = self
            .viewport
            .folds()
            .visible_line_count(self.document.rope().line_count());
        let total_h = self.viewport.extents().total_height(total_vis);
        let max_y = (total_h - f64::from(self.surface_bounds.height.max(0.0))).max(0.0);
        self.scroll_y = if scroll_y.is_finite() {
            scroll_y.clamp(0.0, max_y)
        } else {
            0.0
        };
    }

    /// Applies incremental wheel/trackpad scroll deltas `(delta_x, delta_y)`.
    pub fn scroll_by(&mut self, delta_x: f64, delta_y: f64) {
        self.set_scroll(self.scroll_x + delta_x, self.scroll_y + delta_y);
    }

    /// Scrolls smoothly just enough to bring the primary caret into the visible code viewport.
    pub fn ensure_primary_caret_visible(&mut self, text_cache: &mut TextLayoutCache) {
        let Some(caret) = self.primary_caret_rect(text_cache) else {
            return;
        };
        let regions = self.layout_regions();
        if caret.y < regions.code_rect.y {
            let delta = f64::from(caret.y - regions.code_rect.y);
            self.set_scroll(self.scroll_x, self.scroll_y + delta);
        } else if caret.y + caret.height > regions.code_rect.y + regions.code_rect.height {
            let delta = f64::from(
                (caret.y + caret.height) - (regions.code_rect.y + regions.code_rect.height),
            );
            self.set_scroll(self.scroll_x, self.scroll_y + delta);
        }
        let code_left = regions.code_rect.x + self.config.code_padding_left;
        let code_right = regions.code_rect.x + regions.code_rect.width - 8.0;
        if !self.config.word_wrap && code_right > code_left {
            if caret.x < code_left {
                let delta = f64::from(caret.x - code_left);
                self.set_scroll(self.scroll_x + delta, self.scroll_y);
            } else if caret.x + caret.width > code_right {
                let delta = f64::from((caret.x + caret.width) - code_right);
                self.set_scroll(self.scroll_x + delta, self.scroll_y);
            }
        }
    }

    // ------------------------------------------------------------------------
    // Search Wiring
    // ------------------------------------------------------------------------

    /// Installs a search query (literal or linear NFA regex) on the embedded [`SearchSession`].
    pub fn set_search_query(
        &mut self,
        query: SearchQuery,
    ) -> Result<(), crate::regex_nfa::RegexError> {
        self.search.set_query(query)
    }

    /// Jumps to and selects the next search match after the primary caret.
    pub fn find_next_match(&mut self, text_cache: &mut TextLayoutCache) -> bool {
        let from = self.document.selection().primary().to();
        let Some(hit) = self.search.find_next(self.document.rope(), from) else {
            return false;
        };
        self.unfold_and_select(hit.start, hit.end, text_cache);
        true
    }

    /// Jumps to and selects the previous search match before the primary caret.
    pub fn find_prev_match(&mut self, text_cache: &mut TextLayoutCache) -> bool {
        let from = self.document.selection().primary().from();
        let Some(hit) = self.search.find_prev(self.document.rope(), from) else {
            return false;
        };
        self.unfold_and_select(hit.start, hit.end, text_cache);
        true
    }

    fn unfold_and_select(&mut self, from: usize, to: usize, text_cache: &mut TextLayoutCache) {
        let rope_ref = self.document.rope().clone();
        let delta = self.viewport.update_folds_anchored(|folds| {
            folds.unfold_containing(&rope_ref, from);
            folds.unfold_containing(&rope_ref, to);
        });
        self.scroll_y = (self.scroll_y + delta).max(0.0);
        self.document
            .set_selection(SelectionSet::single(SelectionRange::new(from, to)));
        self.ensure_primary_caret_visible(text_cache);
    }

    // ------------------------------------------------------------------------
    // Unified Parley Shaping & Font Metrics
    // ------------------------------------------------------------------------

    fn ensure_font_metrics(&mut self, text_cache: &mut TextLayoutCache) {
        let font_rev = text_cache.font_db_rev();
        let regions = self.layout_regions();
        let wrap_w = if self.config.word_wrap {
            (regions.code_rect.width
                - self.config.code_padding_left
                - self.config.code_padding_right)
                .max(32.0)
        } else {
            0.0
        };
        let wrap_bits = wrap_w.to_bits();
        if self.metrics_epoch == self.style_epoch
            && self.last_font_db_rev == font_rev
            && self.last_wrap_width_bits == wrap_bits
        {
            return;
        }
        if self.last_font_db_rev != font_rev || self.last_wrap_width_bits != wrap_bits {
            self.style_epoch = self.style_epoch.saturating_add(1);
            self.shaped_cache.clear();
            if self.last_wrap_width_bits != wrap_bits {
                self.viewport.extents_mut().clear_overrides();
            }
        }
        self.last_font_db_rev = font_rev;
        self.last_wrap_width_bits = wrap_bits;
        self.metrics_epoch = self.style_epoch;

        let font_size = self.config.effective_font_size();
        let scale = self.config.effective_scale_factor();
        let lh_mult = self.config.effective_line_height_mult();

        // Shape reference `"0"` through Parley to extract exact tabular advance & line box metrics.
        let mut ref_piece = CachedGlyphPiece::default();
        let mut ref_line_h = font_size * lh_mult;
        let mut ref_baseline = font_size * 0.85;
        self.shape_single_piece(
            "0",
            true,
            text_cache,
            &mut ref_piece,
            Some((&mut ref_line_h, &mut ref_baseline)),
        );
        self.mono_advance = if ref_piece.advance.is_finite() && ref_piece.advance > 1.0 {
            ref_piece.advance
        } else {
            font_size * 0.6
        };
        self.default_line_height = if ref_line_h.is_finite() && ref_line_h > 1.0 {
            ref_line_h
        } else {
            font_size * lh_mult
        };
        self.default_baseline = if ref_baseline.is_finite() && ref_baseline > 0.0 {
            ref_baseline
        } else {
            self.default_line_height * 0.78
        };
        self.default_underline_offset = (font_size * 0.14).clamp(1.5, 4.0);
        self.viewport
            .extents_mut()
            .set_default_line_height(self.default_line_height);

        // Pre-shape digits '0'..='9' with tabular_nums = true for 0 B line-number painting.
        let mut digits = std::array::from_fn(|_| CachedGlyphPiece::default());
        digits[0] = ref_piece;
        for (d, slot) in digits.iter_mut().enumerate().skip(1) {
            let ch = (b'0' + d as u8) as char;
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            self.shape_single_piece(s, true, text_cache, slot, None);
        }
        self.digit_glyphs = digits;

        // Pre-shape fold placeholder ellipsis `"…"`.
        let mut ellipsis = CachedGlyphPiece::default();
        self.shape_single_piece("…", false, text_cache, &mut ellipsis, None);
        self.ellipsis_glyph = ellipsis;

        let _ = scale;
    }

    fn build_code_text_style(&self, wrap: bool, tabular_nums: bool) -> TextStyle {
        let font_size = self.config.effective_font_size();
        let lh_mult = self.config.effective_line_height_mult();
        TextStyle::default().with(|ts| {
            ts.font_family = self.config.font_family.as_str().into();
            ts.font_size = Length::Px(font_size);
            ts.line_height = LineHeight::FontSizeRelative(lh_mult);
            ts.wrap = wrap;
            ts.white_space = if wrap {
                WhiteSpace::PreWrap
            } else {
                WhiteSpace::Pre
            };
            ts.overflow_wrap = if wrap {
                OverflowWrap::BreakWord
            } else {
                OverflowWrap::Normal
            };
            ts.tabular_nums = tabular_nums;
        })
    }

    fn shape_single_piece(
        &mut self,
        text: &str,
        tabular_nums: bool,
        text_cache: &mut TextLayoutCache,
        out: &mut CachedGlyphPiece,
        metrics_out: Option<(&mut f32, &mut f32)>,
    ) {
        let scale = self.config.effective_scale_factor();
        let style = self.build_code_text_style(false, tabular_nums);
        let _ = self.scratch_tree.node_mut(self.scratch_node).map(|mut n| {
            let _ = n.set_kind(NodeKind::Text(text.into()));
            let _ = n.set_text_style(Some(style));
            let _ = n.set_style(NodeStyle::default().with(|s| {
                s.width = Length::Auto;
                s.height = Length::Auto;
                s.text_color = Color::WHITE;
            }));
        });
        self.scratch_tree.clear_text_decorations(self.scratch_node);
        self.scratch_tree.layout(
            LayoutPass::new(ViewportMetrics::new([4096.0, 512.0])).with_text(text_cache, scale),
        );
        self.scratch_draw_list.clear();
        extract_draw_list(
            &self.scratch_tree,
            self.scratch_node,
            text_cache,
            &mut self.scratch_paint_cache,
            scale,
            &mut self.scratch_draw_list,
        );
        out.glyphs.clear();
        out.glyphs
            .extend_from_slice(self.scratch_draw_list.glyphs());
        let mut advance = 0.0f32;
        let mut baseline = self.default_baseline;
        let mut line_h = self.default_line_height;
        text_cache.visit_grapheme_carets(
            &self.scratch_tree,
            self.scratch_node,
            |byte, _, up, down| {
                if byte == 0 {
                    baseline = down.baseline();
                    line_h = down.bounds().height;
                } else {
                    advance = advance.max(up.caret().x);
                }
            },
        );
        out.advance = advance;
        out.baseline = baseline;
        if let Some((h_out, b_out)) = metrics_out {
            *h_out = line_h;
            *b_out = baseline;
        }
    }

    fn compute_horizontal_slice(
        &self,
        line_text: &str,
        focus_x: Option<f32>,
        code_width: f32,
    ) -> (Range<usize>, f32, bool, f32) {
        let tab_w = self.config.effective_tab_width();
        let adv = self.mono_advance.max(4.0);
        if self.config.word_wrap || line_text.len() <= self.config.horizontal_slice_threshold_bytes
        {
            return (
                0..line_text.len(),
                0.0,
                false,
                (line_text.len() as f32) * adv,
            );
        }

        let center_start_x = focus_x
            .map(|x| (x - code_width * 0.5).max(0.0))
            .unwrap_or(self.scroll_x as f32);
        let margin = self.config.horizontal_slice_margin_px.max(code_width * 0.5);
        let quantum_px = (HORIZONTAL_SLICE_QUANTUM_COLS as f32) * adv;
        let raw_min_x = (center_start_x - margin).max(0.0);
        let target_min_x = (raw_min_x / quantum_px).floor() * quantum_px;
        let target_max_x = target_min_x + code_width + margin * 2.0 + quantum_px;

        let mut col = 0usize;
        let mut x = 0.0f32;
        let mut slice_start = 0usize;
        let mut slice_origin_x = 0.0f32;
        let mut found_start = target_min_x <= 0.0;
        let mut slice_end = line_text.len();

        for (byte_idx, ch) in line_text.char_indices() {
            if !found_start && x >= target_min_x {
                slice_start = byte_idx;
                slice_origin_x = x;
                found_start = true;
            }
            if found_start && x >= target_max_x {
                slice_end = byte_idx;
                break;
            }
            let step_cols = char_visual_columns(ch, col, tab_w);
            col += step_cols;
            x += (step_cols as f32) * adv;
        }
        if !found_start {
            // Scrolled past the end of the line: slice the tail so hit-testing still works.
            let tail_target = line_text.len().saturating_sub(512);
            slice_start = fret_core::text::grapheme_floor(line_text, tail_target);
            slice_origin_x = x.saturating_sub_f32((line_text.len() - slice_start) as f32 * adv);
            slice_end = line_text.len();
        } else {
            slice_start = fret_core::text::grapheme_floor(line_text, slice_start);
            slice_end = fret_core::text::grapheme_ceil(line_text, slice_end).max(slice_start);
            // Recompute exact origin_x for snapped `slice_start` when needed.
            if slice_start == 0 {
                slice_origin_x = 0.0;
            }
        }
        let est_full_width = (line_text.len() as f32) * adv;
        (slice_start..slice_end, slice_origin_x, true, est_full_width)
    }

    fn ensure_line_shaped(
        &mut self,
        doc_line: usize,
        focus_x: Option<f32>,
        text_cache: &mut TextLayoutCache,
    ) -> usize {
        self.ensure_font_metrics(text_cache);
        let regions = self.layout_regions();
        let code_width = (regions.code_rect.width
            - self.config.code_padding_left
            - self.config.code_padding_right)
            .max(32.0);
        let syntax_state_in = self.highlight.incoming_fingerprint(doc_line);
        let style_epoch = self.style_epoch;

        // Read line text into scratch without allocating if not already small/cached.
        // Fast path: check if an un-sliced cache entry is already warm for non-huge lines!
        let content_len = self
            .document
            .rope()
            .line_content_range(doc_line)
            .map_or(0, |r| r.end - r.start);
        if (self.config.word_wrap || content_len <= self.config.horizontal_slice_threshold_bytes)
            && let Some(slot_idx) =
                self.shaped_cache
                    .lookup(doc_line, 0..content_len, syntax_state_in, style_epoch)
        {
            return slot_idx;
        }

        let _ = self
            .document
            .rope()
            .write_line_to(doc_line, false, &mut self.scratch_line_buf);
        let (slice_range, slice_origin_x, slice_is_partial, est_full_w) =
            self.compute_horizontal_slice(&self.scratch_line_buf, focus_x, code_width);

        if let Some(slot_idx) =
            self.shaped_cache
                .lookup(doc_line, slice_range.clone(), syntax_state_in, style_epoch)
        {
            return slot_idx;
        }

        let slot_idx = self.shaped_cache.allocate_slot_for(
            doc_line,
            slice_range.clone(),
            slice_origin_x,
            slice_is_partial,
            syntax_state_in,
            style_epoch,
        );

        let slice_text = &self.scratch_line_buf[slice_range.clone()];
        if slice_text.is_empty() {
            let lh = self.default_line_height;
            let bl = self.default_baseline;
            let slot = &mut self.shaped_cache.slots[slot_idx];
            slot.visual_lines.push(ShapedVisualLine {
                visual_index: 0,
                line_bytes: slice_range.start..slice_range.start,
                bounds: Rect::new(0.0, 0.0, 0.0, lh),
                baseline: bl,
                caret_top: 0.0,
                caret_height: lh,
                stop_range: 0..1,
            });
            slot.stops.push(ShapedCaretStop {
                line_byte: slice_range.start,
                up_line: 0,
                up_x: 0.0,
                down_line: 0,
                down_x: 0.0,
            });
            slot.total_height = lh;
            slot.max_width = 0.0;
            slot.estimated_full_width = 0.0;
            return slot_idx;
        }

        // Expand tabs into `scratch_display_buf` and maintain exact byte mapping.
        let tab_w = self.config.effective_tab_width();
        let has_tabs = slice_text.contains('\t');
        self.scratch_display_buf.clear();
        self.scratch_disp_to_line.clear();
        self.scratch_line_to_disp.clear();
        if has_tabs {
            self.scratch_line_to_disp.resize(slice_text.len() + 1, 0);
            let mut col = 0usize;
            for (rel_byte, ch) in slice_text.char_indices() {
                let disp_pos = self.scratch_display_buf.len();
                self.scratch_line_to_disp[rel_byte] = disp_pos;
                if ch == '\t' {
                    let spaces = tab_w - (col % tab_w);
                    for _ in 0..spaces {
                        self.scratch_display_buf.push(' ');
                        self.scratch_disp_to_line.push(slice_range.start + rel_byte);
                    }
                    col += spaces;
                } else {
                    let mut buf = [0u8; 4];
                    let enc = ch.encode_utf8(&mut buf);
                    self.scratch_display_buf.push_str(enc);
                    for k in 0..enc.len() {
                        self.scratch_disp_to_line
                            .push(slice_range.start + rel_byte + k);
                    }
                    col += 1;
                }
            }
            self.scratch_line_to_disp[slice_text.len()] = self.scratch_display_buf.len();
            self.scratch_disp_to_line.push(slice_range.end);
        } else {
            self.scratch_display_buf.push_str(slice_text);
        }

        // Tokenize line (or visible slice for ultra-long lines) for syntax colors.
        self.scratch_spans.clear();
        let tok_state = if slice_is_partial && slice_range.start > 0 {
            0
        } else {
            syntax_state_in
        };
        self.grammar
            .tokenize_line(slice_text, tok_state, &mut |span| {
                if !span.is_empty() && span.end <= slice_text.len() {
                    self.scratch_spans.push(span);
                }
            });

        let wrap = self.config.word_wrap && !slice_is_partial;
        let scale = self.config.effective_scale_factor();
        let text_style = self.build_code_text_style(wrap, false);
        let default_fg = self.theme.foreground;
        let display_str = self.scratch_display_buf.as_str();
        let _ = self.scratch_tree.node_mut(self.scratch_node).map(|mut n| {
            let _ = n.set_kind(NodeKind::Text(display_str.into()));
            let _ = n.set_text_style(Some(text_style));
            let _ = n.set_style(NodeStyle::default().with(|s| {
                s.width = if wrap {
                    Length::Px(code_width)
                } else {
                    Length::Auto
                };
                s.height = Length::Auto;
                s.text_color = default_fg;
            }));
        });

        // Attach syntax foreground color marks onto `scratch_node` so Parley's exact cluster
        // grouping in `overlay_paint.rs` splits colored `GlyphRun`s without breaking ligatures!
        let theme = self.theme;
        let spans = &self.scratch_spans;
        let line_to_disp = &self.scratch_line_to_disp;
        self.scratch_tree
            .update_text_decorations(self.scratch_node, |overlay| {
                overlay.clear();
                for span in spans {
                    let color = theme.syntax_color(span.kind);
                    if color == default_fg {
                        continue;
                    }
                    let (ds, de) = if has_tabs {
                        (line_to_disp[span.start], line_to_disp[span.end])
                    } else {
                        (span.start, span.end)
                    };
                    if ds < de {
                        overlay.push_mark(
                            MarkDecoration::new(ds..de).with(|m| m.foreground = Some(color)),
                        );
                    }
                }
            });

        let layout_w = if wrap { code_width } else { 10_000_000.0 };
        self.scratch_tree.layout(
            LayoutPass::new(ViewportMetrics::new([layout_w, 100_000.0]))
                .with_text(text_cache, scale),
        );

        self.scratch_draw_list.clear();
        extract_draw_list(
            &self.scratch_tree,
            self.scratch_node,
            text_cache,
            &mut self.scratch_paint_cache,
            scale,
            &mut self.scratch_draw_list,
        );

        // Copy glyphs & color runs into the cached slot.
        let slot = &mut self.shaped_cache.slots[slot_idx];
        slot.glyphs
            .extend_from_slice(self.scratch_draw_list.glyphs());
        for cmd in self.scratch_draw_list.commands() {
            if let DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start, count },
                color,
                ..
            } = *cmd
            {
                slot.runs.push(ShapedGlyphRun {
                    start,
                    count,
                    color,
                });
            }
        }

        // Capture exact Parley grapheme stops & visual-line boxes.
        let disp_to_line = &self.scratch_disp_to_line;
        let slice_start = slice_range.start;
        let default_lh = self.default_line_height;
        let default_bl = self.default_baseline;
        let mut vl_initialized = [false; 64];
        text_cache.visit_grapheme_carets(
            &self.scratch_tree,
            self.scratch_node,
            |disp_byte, _, up, down| {
                let line_byte = if has_tabs {
                    disp_to_line
                        .get(disp_byte)
                        .copied()
                        .unwrap_or(slice_range.end)
                } else {
                    slice_start + disp_byte
                };
                // Collapse expanded interior spaces of a tab into the tab's start stop.
                if let Some(last) = slot.stops.last()
                    && last.line_byte == line_byte
                {
                    return;
                }
                let up_vl = up.line_index();
                let down_vl = down.line_index();
                let needed = up_vl.max(down_vl) + 1;
                while slot.visual_lines.len() < needed {
                    let idx = slot.visual_lines.len();
                    slot.visual_lines.push(ShapedVisualLine {
                        visual_index: idx,
                        line_bytes: slice_start..slice_start,
                        bounds: Rect::new(0.0, idx as f32 * default_lh, 0.0, default_lh),
                        baseline: idx as f32 * default_lh + default_bl,
                        caret_top: idx as f32 * default_lh,
                        caret_height: default_lh,
                        stop_range: 0..0,
                    });
                }
                for (vl_idx, placement) in [(up_vl, up), (down_vl, down)] {
                    let vl = &mut slot.visual_lines[vl_idx];
                    vl.bounds = placement.bounds();
                    vl.baseline = placement.baseline();
                    vl.caret_top = placement.caret().y;
                    vl.caret_height = placement.caret().height.max(1.0);
                    let first_visit = if vl_idx < vl_initialized.len() {
                        let prev = vl_initialized[vl_idx];
                        vl_initialized[vl_idx] = true;
                        !prev
                    } else {
                        vl.line_bytes.is_empty() && vl.line_bytes.start == slice_start
                    };
                    if first_visit {
                        vl.line_bytes = line_byte..line_byte;
                    } else {
                        vl.line_bytes.start = vl.line_bytes.start.min(line_byte);
                        vl.line_bytes.end = vl.line_bytes.end.max(line_byte);
                    }
                }
                slot.stops.push(ShapedCaretStop {
                    line_byte,
                    up_line: up_vl,
                    up_x: up.caret().x,
                    down_line: down_vl,
                    down_x: down.caret().x,
                });
            },
        );

        // Finalize per-visual-line stop ranges and total height/width.
        if slot.visual_lines.is_empty() {
            slot.visual_lines.push(ShapedVisualLine {
                visual_index: 0,
                line_bytes: slice_range.clone(),
                bounds: Rect::new(0.0, 0.0, 0.0, default_lh),
                baseline: default_bl,
                caret_top: 0.0,
                caret_height: default_lh,
                stop_range: 0..slot.stops.len(),
            });
        } else {
            for vl in &mut slot.visual_lines {
                let mut first = slot.stops.len();
                let mut last = 0usize;
                for (si, st) in slot.stops.iter().enumerate() {
                    if st.up_line == vl.visual_index || st.down_line == vl.visual_index {
                        first = first.min(si);
                        last = last.max(si + 1);
                    }
                }
                vl.stop_range = if first < last { first..last } else { 0..0 };
            }
        }
        let max_w = slot
            .visual_lines
            .iter()
            .map(|vl| vl.bounds.x + vl.bounds.width)
            .fold(0.0f32, f32::max);
        let total_h = slot.visual_lines.last().map_or(default_lh, |vl| {
            (vl.bounds.y + vl.bounds.height).max(default_lh)
        });
        slot.total_height = total_h;
        slot.max_width = max_w;
        slot.estimated_full_width = if slice_is_partial {
            est_full_w.max(slice_origin_x + max_w)
        } else {
            max_w
        };

        // Update Fenwick extent height ONLY when wrapped height diverges from current measured height.
        let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
        if !self.viewport.folds().is_line_hidden(doc_line) {
            let cur_h = self.viewport.extents().line_height(vis_row);
            if (total_h - cur_h).abs() > 0.25 {
                let delta = self.viewport.set_line_height_anchored(vis_row, total_h);
                self.scroll_y = (self.scroll_y + delta).max(0.0);
            }
        }
        slot_idx
    }

    // ------------------------------------------------------------------------
    // Matching Bracket Cache (0 B on steady-state caret move)
    // ------------------------------------------------------------------------

    fn update_matching_bracket(&mut self) {
        if !self.config.highlight_matching_brackets {
            self.cached_bracket_pair = None;
            return;
        }
        let rev = self.document.revision();
        let caret = self.document.selection().primary().head;
        if self.cached_bracket_key == (rev, caret) {
            return;
        }
        self.cached_bracket_key = (rev, caret);
        self.cached_bracket_pair = None;

        let rope = self.document.rope();
        let allow_angles = self.grammar.id() == "fret";
        let probes = [
            Some(caret),
            (caret > 0).then(|| prev_grapheme_boundary_rope(rope, caret)),
        ];
        for probe in probes.into_iter().flatten() {
            if let Some(mate) = grammar_matching_bracket(
                &*self.grammar,
                rope,
                probe,
                BRACKET_SEARCH_RADIUS,
                allow_angles,
                &mut self.scratch_bracket_text,
                &mut self.scratch_bracket_stack,
            ) {
                self.cached_bracket_pair = Some((probe, mate));
                return;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Single-Pass Unified DrawList Emission
    // ------------------------------------------------------------------------

    /// Paints the complete live code editor surface (background, gutter, line numbers, fold
    /// chevrons, git-diff bars, active-line highlight, indent guides, selections, matching
    /// brackets, search matches, syntax-colored code glyphs, fold placeholders, Plan 85
    /// wavy/dotted/dashed underlines, IME preedit, multi-carets, and GPU minimap) in one unified
    /// `DrawList` pass.
    pub fn paint(
        &mut self,
        bounds: Rect,
        opacity: f32,
        text_cache: &mut TextLayoutCache,
        out: &mut DrawList,
    ) {
        self.surface_bounds = bounds;
        if bounds.width <= 0.0 || bounds.height <= 0.0 || opacity <= 0.0 {
            return;
        }
        let opacity = opacity.clamp(0.0, 1.0);
        self.ensure_font_metrics(text_cache);
        out.set_font_scope(text_cache.font_scope());

        let regions = self.layout_regions();

        // 1. Project visible lines, document decorations, diagnostics, and multi-cursor selection.
        self.project_visible_window(regions.code_rect.height);

        // 2. Ensure all visible lines are shaped via bounded Parley LRU cache. If any wrapped line
        //    changes height, re-project once so every line's y_offset is exact.
        let mut any_height_changed = false;
        let vis_count = self.viewport.slots().len();
        for i in 0..vis_count {
            let doc_line = self.viewport.slots().nth(i).map_or(0, |s| s.line_index());
            let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
            let before_h = self.viewport.extents().line_height(vis_row);
            let _ = self.ensure_line_shaped(doc_line, None, text_cache);
            let after_h = self.viewport.extents().line_height(vis_row);
            if (after_h - before_h).abs() > 0.25 {
                any_height_changed = true;
            }
        }
        if any_height_changed {
            self.project_visible_window(regions.code_rect.height);
        }

        // 3. Sync visible search window & matching bracket (0 B when warm / unchanged).
        if let (Some(first), Some(last)) = (
            self.viewport.slots().next().map(|s| s.line_index()),
            self.viewport.slots().last().map(|s| s.line_index() + 1),
        ) {
            self.search
                .sync_window(self.document.rope(), self.document.revision(), first..last);
        }
        self.update_matching_bracket();

        let effective_scroll_y = self.viewport.effective_scroll_y();
        let scroll_x = self.scroll_x as f32;
        let code_origin_x = regions.code_rect.x + self.config.code_padding_left - scroll_x;
        let primary_line = self
            .document
            .rope()
            .byte_to_line(self.document.selection().primary().head);

        out.push(DrawCmd::PushClip(ClipShape::Box(ClipBox::rect(bounds))));

        // Background + gutter base + gutter divider.
        out.push_quad(
            bounds,
            self.theme.background,
            BorderWidths::default(),
            opacity,
            QuadPaint::default(),
        );
        if regions.gutter_rect.width > 0.0 {
            out.push_quad(
                regions.gutter_rect,
                self.theme.gutter_background,
                BorderWidths::default(),
                opacity,
                QuadPaint::default(),
            );
            out.push_quad(
                Rect::new(
                    regions.gutter_rect.x + regions.gutter_rect.width - 1.0,
                    regions.gutter_rect.y,
                    1.0,
                    regions.gutter_rect.height,
                ),
                self.theme.gutter_divider,
                BorderWidths::default(),
                opacity,
                QuadPaint::default(),
            );
        }

        // ====================================================================
        // Code Viewport Pass
        // ====================================================================
        if regions.code_rect.width > 0.0 {
            out.push(DrawCmd::PushClip(ClipShape::Box(ClipBox::rect(
                regions.code_rect,
            ))));

            let active_search = self.search.active_match();
            let bracket_pair = self.cached_bracket_pair;
            let tab_w = self.config.effective_tab_width();
            let indent_step_px = (tab_w as f32) * self.mono_advance;

            for slot in self.viewport.slots() {
                let doc_line = slot.line_index();
                let line_top = regions.code_rect.y + (slot.y_offset() - effective_scroll_y) as f32;
                let Some(shaped) = self
                    .shaped_cache
                    .lookup_any_slice(doc_line, self.style_epoch)
                else {
                    continue;
                };
                let line_height = shaped.total_height;
                if line_top + line_height < regions.code_rect.y
                    || line_top > regions.code_rect.y + regions.code_rect.height
                {
                    continue;
                }
                let line_start_byte = slot.content_range().start;
                let line_end_byte = slot.content_range().end;

                // 3a. Active logical line highlight (spans all soft-wrapped visual lines!).
                if self.config.highlight_active_line && doc_line == primary_line {
                    out.push_quad(
                        Rect::new(
                            regions.code_rect.x,
                            line_top,
                            regions.code_rect.width,
                            line_height,
                        ),
                        self.theme.active_line_bg,
                        BorderWidths::default(),
                        opacity,
                        QuadPaint::default(),
                    );
                }

                // 3b. Line decorations from attached document layers.
                for ld in self.viewport.line_decorations() {
                    if ld.line_index == doc_line
                        && let Some(bg) = ld.spec.background
                    {
                        out.push_quad(
                            Rect::new(
                                regions.code_rect.x,
                                line_top,
                                regions.code_rect.width,
                                line_height,
                            ),
                            bg,
                            BorderWidths::default(),
                            opacity,
                            QuadPaint::default(),
                        );
                    }
                }

                // 3c. Indent guides (vertical hairlines at tab-stop columns of leading whitespace).
                if self.config.show_indent_guides && indent_step_px > 4.0 {
                    let leading_cols = leading_indent_columns(slot.text(), tab_w);
                    let guides = leading_cols / tab_w;
                    for g in 1..=guides {
                        let gx = code_origin_x + (g as f32) * indent_step_px;
                        if gx >= regions.code_rect.x
                            && gx < regions.code_rect.x + regions.code_rect.width
                        {
                            out.push_quad(
                                Rect::new(gx, line_top, 1.0, line_height),
                                self.theme.indent_guide,
                                BorderWidths::default(),
                                opacity,
                                QuadPaint::default(),
                            );
                        }
                    }
                }

                // 3d. Matching bracket highlights.
                if let Some((b0, b1)) = bracket_pair {
                    for b in [b0, b1] {
                        if b >= line_start_byte && b < line_end_byte {
                            let rel = b - line_start_byte;
                            let next_rel =
                                fret_core::text::next_grapheme_boundary(slot.text(), rel);
                            let (vl_idx, x0) =
                                shaped.caret_x_and_line(rel, EditorAffinity::Downstream);
                            let (_, x1) =
                                shaped.caret_x_and_line(next_rel, EditorAffinity::Upstream);
                            if let Some(vl) = shaped.visual_lines.get(vl_idx) {
                                let rect = Rect::new(
                                    code_origin_x + x0.min(x1),
                                    line_top + vl.caret_top,
                                    (x1 - x0).abs().max(self.mono_advance * 0.8),
                                    vl.caret_height,
                                );
                                out.push_quad(
                                    rect,
                                    self.theme.matching_bracket_bg,
                                    BorderWidths::all(1.0),
                                    opacity,
                                    QuadPaint::default().with(|p| {
                                        p.border_color = self.theme.matching_bracket_border;
                                        p.corners = Corners::all(2.0);
                                    }),
                                );
                            }
                        }
                    }
                }

                // 3e. Search match & active-match highlights.
                for m in self
                    .search
                    .window_matches_intersecting(line_start_byte..line_end_byte)
                {
                    let local_s = m
                        .start
                        .saturating_sub(line_start_byte)
                        .min(slot.text().len());
                    let local_e = m.end.saturating_sub(line_start_byte).min(slot.text().len());
                    if local_s < local_e {
                        let is_active = active_search == Some(*m);
                        let bg = if is_active {
                            self.theme.search_active_match_bg
                        } else {
                            self.theme.search_match_bg
                        };
                        let border = if is_active {
                            Some(self.theme.search_active_match_border)
                        } else {
                            None
                        };
                        paint_span_rects(
                            shaped,
                            local_s..local_e,
                            SpanRectPaint {
                                code_origin_x,
                                line_top,
                                fill: bg,
                                border,
                                opacity,
                            },
                            out,
                        );
                    }
                }

                // 3f. Multi-cursor selection highlight spans.
                for sel in self.viewport.selection_spans() {
                    if sel.line_index == doc_line && !sel.local_range.is_empty() {
                        let fill = if sel.is_primary {
                            self.theme.selection_bg
                        } else {
                            self.theme.secondary_selection_bg
                        };
                        paint_span_rects(
                            shaped,
                            sel.local_range.clone(),
                            SpanRectPaint {
                                code_origin_x,
                                line_top,
                                fill,
                                border: None,
                                opacity,
                            },
                            out,
                        );
                    }
                }

                // 3g. Mark decoration backgrounds (document layers + diagnostics).
                for mark in self.viewport.marks() {
                    if mark.line_index == doc_line
                        && let Some(bg) = mark.spec.background
                        && bg.a > 0.0
                    {
                        paint_span_rects(
                            shaped,
                            mark.local_range.clone(),
                            SpanRectPaint {
                                code_origin_x,
                                line_top,
                                fill: bg,
                                border: None,
                                opacity,
                            },
                            out,
                        );
                    }
                }

                // 3h. Shaped syntax-colored code glyph runs (exact Parley glyphs, 0 B alloc!).
                let glyph_ox = code_origin_x + shaped.slice_origin_x;
                for run in &shaped.runs {
                    let s = run.start as usize;
                    let e = s
                        .saturating_add(run.count as usize)
                        .min(shaped.glyphs.len());
                    if s < e {
                        let mut color = run.color;
                        color.a *= opacity;
                        out.push_glyph_run_at(&shaped.glyphs[s..e], color, (glyph_ox, line_top));
                    }
                }

                // 3i. Collapsed fold placeholder pill (`…`) right after first visual line.
                if let Some(vl0) = shaped.visual_lines.first()
                    && self.is_collapsed_fold_header(doc_line)
                {
                    let pill = compute_fold_placeholder_rect(
                        code_origin_x,
                        line_top,
                        shaped.slice_origin_x,
                        vl0,
                        self.ellipsis_glyph.advance,
                    );
                    out.push_quad(
                        pill,
                        self.theme.fold_placeholder_bg,
                        BorderWidths::default(),
                        opacity,
                        QuadPaint::default().with(|p| p.corners = Corners::all(3.0)),
                    );
                    if !self.ellipsis_glyph.glyphs.is_empty() {
                        let mut ink = self.theme.fold_placeholder_ink;
                        ink.a *= opacity;
                        let gy = line_top + vl0.baseline - self.ellipsis_glyph.baseline;
                        out.push_glyph_run_at(&self.ellipsis_glyph.glyphs, ink, (pill.x + 4.0, gy));
                    }
                }

                // 3j. Plan 85 procedural diagnostic underlines (wavy, dotted, dashed, solid).
                for mark in self.viewport.marks() {
                    if mark.line_index == doc_line
                        && let Some(ul_style) = mark.spec.underline
                    {
                        let color = mark
                            .spec
                            .underline_color
                            .or(mark.spec.foreground)
                            .unwrap_or(self.theme.syntax_error);
                        paint_span_underlines(
                            shaped,
                            mark.local_range.clone(),
                            UnderlineDrawGeom {
                                code_origin_x,
                                line_top,
                                underline_offset: self.default_underline_offset,
                                style: ul_style,
                                color,
                                thickness: mark.spec.underline_thickness,
                                wavelength: mark.spec.underline_wavelength,
                                opacity,
                            },
                            out,
                        );
                    }
                }

                // 3k. Active IME preedit underline indicator when anchored on this line.
                if let Some(preedit) = &self.ime_preedit
                    && preedit.anchor_byte >= line_start_byte
                    && preedit.anchor_byte <= line_end_byte
                {
                    let rel = preedit.anchor_byte - line_start_byte;
                    let (vl_idx, cx) = shaped.caret_x_and_line(rel, EditorAffinity::Downstream);
                    if let Some(vl) = shaped.visual_lines.get(vl_idx) {
                        let pre_w = ((preedit.text.chars().count().max(1) as f32)
                            * self.mono_advance)
                            .max(self.mono_advance);
                        let ul_y = line_top + vl.baseline + self.default_underline_offset;
                        out.push_underline_quad(
                            Rect::new(code_origin_x + cx, ul_y, pre_w, 2.0),
                            self.theme.ime_preedit_underline,
                            opacity,
                            QuadPattern::DashedUnderline {
                                period: 4.0,
                                thickness: 1.5,
                            },
                        );
                    }
                }

                // 3l. Multi-carets (with blink visibility).
                if self.focused && self.caret_blink_visible {
                    for caret in self.viewport.carets() {
                        if caret.line_index == doc_line {
                            let affinity = if caret.is_primary {
                                self.primary_affinity
                            } else {
                                EditorAffinity::Downstream
                            };
                            let (vl_idx, cx) = shaped.caret_x_and_line(caret.local_byte, affinity);
                            if let Some(vl) = shaped.visual_lines.get(vl_idx) {
                                let fill = if caret.is_primary {
                                    self.theme.caret_primary
                                } else {
                                    self.theme.caret_secondary
                                };
                                out.push_quad(
                                    Rect::new(
                                        code_origin_x + cx,
                                        line_top + vl.caret_top,
                                        self.config.caret_width.max(1.0),
                                        vl.caret_height,
                                    ),
                                    fill,
                                    BorderWidths::default(),
                                    opacity,
                                    QuadPaint::default(),
                                );
                            }
                        }
                    }
                }
            }

            out.push(DrawCmd::PopClip);
        }

        // ====================================================================
        // Gutter Pass (Line Numbers, Git Diff Bars, Fold Chevrons)
        // ====================================================================
        if regions.gutter_rect.width > 0.0 {
            out.push(DrawCmd::PushClip(ClipShape::Box(ClipBox::rect(
                regions.gutter_rect,
            ))));

            for slot in self.viewport.slots() {
                let doc_line = slot.line_index();
                let line_top = regions.code_rect.y + (slot.y_offset() - effective_scroll_y) as f32;
                let Some(shaped) = self
                    .shaped_cache
                    .lookup_any_slice(doc_line, self.style_epoch)
                else {
                    continue;
                };
                let line_height = shaped.total_height;
                if line_top + line_height < regions.gutter_rect.y
                    || line_top > regions.gutter_rect.y + regions.gutter_rect.height
                {
                    continue;
                }
                let Some(vl0) = shaped.visual_lines.first() else {
                    continue;
                };
                let is_active = doc_line == primary_line;

                // 4a. Active-line gutter emphasis band.
                if self.config.highlight_active_line && is_active {
                    out.push_quad(
                        Rect::new(
                            regions.gutter_rect.x,
                            line_top,
                            regions.gutter_rect.width - 1.0,
                            line_height,
                        ),
                        self.theme.active_line_gutter_bg,
                        BorderWidths::default(),
                        opacity,
                        QuadPaint::default(),
                    );
                }

                // 4b. Line decoration gutter accent stripe.
                for ld in self.viewport.line_decorations() {
                    if ld.line_index == doc_line
                        && let Some(accent) = ld.spec.gutter_accent
                    {
                        let w = if ld.spec.gutter_accent_width > 0.0 {
                            ld.spec.gutter_accent_width
                        } else {
                            2.5
                        };
                        out.push_quad(
                            Rect::new(regions.gutter_rect.x, line_top, w, line_height),
                            accent,
                            BorderWidths::default(),
                            opacity,
                            QuadPaint::default(),
                        );
                    }
                }

                // 4c. Git-diff gutter bar (right edge of gutter before divider).
                if let Ok(idx) = self.git_diffs.binary_search_by_key(&doc_line, |m| m.line) {
                    let marker = self.git_diffs[idx];
                    let color = match marker.kind {
                        GitDiffKind::Added => self.theme.git_added,
                        GitDiffKind::Modified => self.theme.git_modified,
                        GitDiffKind::Deleted => self.theme.git_deleted,
                    };
                    let bar_x = regions.gutter_rect.x + regions.gutter_rect.width - 4.0;
                    let bar_h = if marker.kind == GitDiffKind::Deleted {
                        4.0
                    } else {
                        line_height
                    };
                    out.push_quad(
                        Rect::new(bar_x, line_top, 3.0, bar_h),
                        color,
                        BorderWidths::default(),
                        opacity,
                        QuadPaint::default(),
                    );
                }

                // 4d. Line number (0 B stack digit formatting aligned to first Parley baseline!).
                if self.config.show_line_numbers && regions.line_number_rect.width > 4.0 {
                    let mut digits_buf = [0u8; 20];
                    let digit_count = format_usize_digits(doc_line + 1, &mut digits_buf);
                    let total_w: f32 = digits_buf[..digit_count]
                        .iter()
                        .map(|&d| {
                            self.digit_glyphs[usize::from(d)]
                                .advance
                                .max(self.mono_advance)
                        })
                        .sum();
                    let mut cursor_x =
                        regions.line_number_rect.x + regions.line_number_rect.width - 6.0 - total_w;
                    let mut ink = if is_active {
                        self.theme.line_number_active
                    } else {
                        self.theme.line_number
                    };
                    ink.a *= opacity;
                    let target_baseline = line_top + vl0.baseline;
                    for &d in &digits_buf[..digit_count] {
                        let piece = &self.digit_glyphs[usize::from(d)];
                        if !piece.glyphs.is_empty() {
                            let y_shift = target_baseline - piece.baseline;
                            out.push_glyph_run_at(&piece.glyphs, ink, (cursor_x, y_shift));
                        }
                        cursor_x += piece.advance.max(self.mono_advance);
                    }
                }

                // 4e. Fold chevron mathematically centered on first Parley visual line midpoint!
                if self.config.show_fold_column && regions.fold_column_rect.width > 4.0 {
                    let collapsed = self.is_collapsed_fold_header(doc_line);
                    let foldable = collapsed || self.is_structural_fold_header(doc_line);
                    if foldable {
                        let first_vl_screen = Rect::new(
                            regions.code_rect.x,
                            line_top + vl0.bounds.y,
                            vl0.bounds.width,
                            vl0.bounds.height,
                        );
                        let chevron_rect =
                            compute_fold_chevron_rect(regions.fold_column_rect, first_vl_screen);
                        let mut color = if collapsed || is_active {
                            self.theme.fold_chevron_active
                        } else {
                            self.theme.fold_chevron
                        };
                        color.a *= opacity;
                        let icon = if collapsed {
                            &self.chevron_right
                        } else {
                            &self.chevron_down
                        };
                        out.push_icon(icon, chevron_rect, color);
                    }
                }
            }

            out.push(DrawCmd::PopClip);
        }

        // ====================================================================
        // Integrated GPU Minimap & Overview Ruler Pass
        // ====================================================================
        if self.config.show_minimap && regions.minimap_rect.width > 0.0 {
            let paint_input = MinimapPaintInput::new(
                regions.minimap_rect,
                self.document.rope(),
                self.viewport.folds(),
                &self.search,
            )
            .with_scroll(
                self.viewport.total_height(),
                f64::from(regions.code_rect.height),
                effective_scroll_y,
            )
            .with_primary_caret_line(primary_line)
            .with_decorations(std::slice::from_ref(&self.diagnostics))
            .with_overview_markers(&self.overview_markers)
            .with_git_diffs(&self.git_diffs)
            .with_config(self.config.minimap)
            .with_theme(self.theme.minimap)
            .with_interaction(self.minimap_interaction)
            .with_opacity(opacity);
            self.last_minimap_metrics = self.minimap_renderer.paint(paint_input, out);
        }

        out.push(DrawCmd::PopClip);
    }

    /// Standalone minimap redraw pass into `out` (useful for independent minimap benchmarking or
    /// split-pane hosts).
    pub fn paint_minimap(
        &mut self,
        bounds: Rect,
        opacity: f32,
        out: &mut DrawList,
    ) -> MinimapMetrics {
        let primary_line = self
            .document
            .rope()
            .byte_to_line(self.document.selection().primary().head);
        let total_vis = self
            .viewport
            .folds()
            .visible_line_count(self.document.rope().line_count());
        let total_height = self.viewport.extents().total_height(total_vis);
        let paint_input = MinimapPaintInput::new(
            bounds,
            self.document.rope(),
            self.viewport.folds(),
            &self.search,
        )
        .with_scroll(
            total_height,
            f64::from(self.surface_bounds.height.max(1.0)),
            self.scroll_y,
        )
        .with_primary_caret_line(primary_line)
        .with_decorations(std::slice::from_ref(&self.diagnostics))
        .with_overview_markers(&self.overview_markers)
        .with_git_diffs(&self.git_diffs)
        .with_config(self.config.minimap)
        .with_theme(self.theme.minimap)
        .with_interaction(self.minimap_interaction)
        .with_opacity(opacity);
        let metrics = self.minimap_renderer.paint(paint_input, out);
        self.last_minimap_metrics = metrics;
        metrics
    }

    fn project_visible_window(&mut self, viewport_height: f32) {
        if self.document.decorations().is_empty() && !self.diagnostics.is_empty() {
            let layers = std::slice::from_ref(&self.diagnostics);
            self.viewport.project_with_doc_id(
                self.document.doc_id(),
                self.document.rope(),
                self.document.revision(),
                self.scroll_y,
                f64::from(viewport_height),
                layers,
                self.document.selection(),
            );
        } else if self.diagnostics.is_empty() {
            self.document.project_viewport(
                &mut self.viewport,
                self.scroll_y,
                f64::from(viewport_height),
            );
        } else {
            // Stack-allocated slice when there is 1 document layer + 1 diagnostics layer (0 B).
            let doc_layers = self.document.decorations();
            if doc_layers.len() == 1 {
                let pair = [doc_layers[0].clone(), self.diagnostics.clone()];
                self.viewport.project_with_doc_id(
                    self.document.doc_id(),
                    self.document.rope(),
                    self.document.revision(),
                    self.scroll_y,
                    f64::from(viewport_height),
                    &pair,
                    self.document.selection(),
                );
            } else {
                let mut combined = Vec::with_capacity(doc_layers.len() + 1);
                combined.extend_from_slice(doc_layers);
                combined.push(self.diagnostics.clone());
                self.viewport.project_with_doc_id(
                    self.document.doc_id(),
                    self.document.rope(),
                    self.document.revision(),
                    self.scroll_y,
                    f64::from(viewport_height),
                    &combined,
                    self.document.selection(),
                );
            }
        }
    }

    fn is_collapsed_fold_header(&self, doc_line: usize) -> bool {
        self.viewport
            .folds()
            .ranges()
            .any(|r| r.start_line == doc_line)
    }

    fn is_structural_fold_header(&self, doc_line: usize) -> bool {
        self.structural_folds
            .binary_search_by_key(&doc_line, |f| f.range.start_line)
            .is_ok()
    }

    // ------------------------------------------------------------------------
    // Geometry Queries & IDE Overlay Anchor Rect Projection (Plan 93 Wave 4)
    // ------------------------------------------------------------------------

    /// Returns the exact Parley first visual line rectangle for `doc_line` in surface-local
    /// logical coordinates, or `None` if `doc_line` is hidden inside a collapsed fold or out of
    /// range.
    pub fn first_visual_line_rect(
        &mut self,
        doc_line: usize,
        text_cache: &mut TextLayoutCache,
    ) -> Option<Rect> {
        if doc_line >= self.document.rope().line_count()
            || self.viewport.folds().is_line_hidden(doc_line)
        {
            return None;
        }
        let regions = self.layout_regions();
        let slot_idx = self.ensure_line_shaped(doc_line, None, text_cache);
        let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
        let line_top = regions.code_rect.y
            + (self.viewport.extents().line_offset(vis_row) - self.scroll_y) as f32;
        let vl0 = self.shaped_cache.slots[slot_idx].visual_lines.first()?;
        Some(Rect::new(
            regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32
                + vl0.bounds.x,
            line_top + vl0.bounds.y,
            vl0.bounds.width,
            vl0.bounds.height,
        ))
    }

    /// Returns the exact painted rectangle of the fold chevron on `doc_line` in surface-local
    /// logical pixels, using the identical midpoint formula used during `DrawList` emission.
    pub fn fold_chevron_rect(
        &mut self,
        doc_line: usize,
        text_cache: &mut TextLayoutCache,
    ) -> Option<Rect> {
        if !self.config.show_gutter || !self.config.show_fold_column {
            return None;
        }
        let first_vl = self.first_visual_line_rect(doc_line, text_cache)?;
        let regions = self.layout_regions();
        Some(compute_fold_chevron_rect(
            regions.fold_column_rect,
            first_vl,
        ))
    }

    /// Projects any document UTF-8 byte offset to its exact surface-local caret rectangle.
    pub fn byte_rect(
        &mut self,
        byte: usize,
        affinity: EditorAffinity,
        text_cache: &mut TextLayoutCache,
    ) -> Option<Rect> {
        let clamped = self
            .document
            .rope()
            .snap_boundary_floor(byte.min(self.document.rope().len_bytes()));
        let doc_line = self.document.rope().byte_to_line(clamped);
        let visible_doc_line = if self.viewport.folds().is_line_hidden(doc_line) {
            let vis = self.viewport.folds().doc_line_to_visible(doc_line);
            self.viewport.folds().visible_line_to_doc(vis)
        } else {
            doc_line
        };
        let line_start = self.document.rope().line_start_byte(visible_doc_line)?;
        let rel = if visible_doc_line == doc_line {
            clamped.saturating_sub(line_start)
        } else {
            0
        };
        let content_len = self
            .document
            .rope()
            .line_content_range(visible_doc_line)
            .map_or(0, |r| r.end - r.start);
        let slot_idx = if let Some(existing_idx) = self
            .shaped_cache
            .lookup_any_slice_index(visible_doc_line, self.style_epoch)
            && self.shaped_cache.slots[existing_idx].slice_start <= rel
            && rel <= self.shaped_cache.slots[existing_idx].slice_end
        {
            existing_idx
        } else {
            let focus_x = (!self.config.word_wrap
                && content_len > self.config.horizontal_slice_threshold_bytes)
                .then_some((rel as f32) * self.mono_advance);
            self.ensure_line_shaped(visible_doc_line, focus_x, text_cache)
        };
        let regions = self.layout_regions();
        let vis_row = self.viewport.folds().doc_line_to_visible(visible_doc_line);
        let line_top = regions.code_rect.y
            + (self.viewport.extents().line_offset(vis_row) - self.scroll_y) as f32;
        let shaped = &self.shaped_cache.slots[slot_idx];
        let (vl_idx, cx) = shaped.caret_x_and_line(rel, affinity);
        let vl = shaped.visual_lines.get(vl_idx)?;
        let code_origin_x =
            regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
        Some(Rect::new(
            code_origin_x + cx,
            line_top + vl.caret_top,
            self.config.caret_width.max(1.0),
            vl.caret_height,
        ))
    }

    /// Projects the primary caret rectangle in surface-local logical coordinates for anchoring
    /// native Fret `Layer`/`Portal` overlays (Completion, Signature Help, Quick Fix) without
    /// stealing focus or interrupting active IME composition.
    pub fn primary_caret_rect(&mut self, text_cache: &mut TextLayoutCache) -> Option<Rect> {
        let head = self.document.selection().primary().head;
        self.byte_rect(head, self.primary_affinity, text_cache)
    }

    /// Projects the union bounding rectangle of the primary selection in surface-local logical
    /// coordinates.
    pub fn selection_bounds(&mut self, text_cache: &mut TextLayoutCache) -> Option<Rect> {
        let primary = self.document.selection().primary();
        if primary.is_collapsed() {
            return self.primary_caret_rect(text_cache);
        }
        let start_rect = self.byte_rect(primary.from(), EditorAffinity::Downstream, text_cache)?;
        let end_rect = self.byte_rect(primary.to(), EditorAffinity::Upstream, text_cache)?;
        let min_x = start_rect.x.min(end_rect.x);
        let min_y = start_rect.y.min(end_rect.y);
        let max_x = (start_rect.x + start_rect.width).max(end_rect.x + end_rect.width);
        let max_y = (start_rect.y + start_rect.height).max(end_rect.y + end_rect.height);
        Some(Rect::new(
            min_x,
            min_y,
            (max_x - min_x).max(1.0),
            (max_y - min_y).max(1.0),
        ))
    }

    /// Resolves the syntax token (or word) under surface-local pointer position `pos` and returns
    /// `(doc_byte_range, surface_local_rect)` for Hover Cards and Quick Fix lightbulbs.
    pub fn hovered_token_rect(
        &mut self,
        pos: [f32; 2],
        text_cache: &mut TextLayoutCache,
    ) -> Option<(Range<usize>, Rect)> {
        let EditorSurfaceHit::Text {
            byte,
            doc_line,
            inside_text: true,
            ..
        } = self.hit_test(pos, text_cache)
        else {
            return None;
        };
        let content_range = self.document.rope().line_content_range(doc_line)?;
        let _ = self
            .document
            .rope()
            .write_line_to(doc_line, false, &mut self.scratch_line_buf);
        let rel = byte.saturating_sub(content_range.start);
        let mut found_span: Option<Range<usize>> = None;
        let state_in = self.highlight.incoming_fingerprint(doc_line);
        self.grammar
            .tokenize_line(&self.scratch_line_buf, state_in, &mut |span| {
                if found_span.is_none() && rel >= span.start && rel < span.end {
                    found_span = Some(span.range());
                }
            });
        let local_range = found_span.or_else(|| word_bounds_in_str(&self.scratch_line_buf, rel))?;
        let doc_range =
            (content_range.start + local_range.start)..(content_range.start + local_range.end);
        let start_rect = self.byte_rect(doc_range.start, EditorAffinity::Downstream, text_cache)?;
        let end_rect = self.byte_rect(doc_range.end, EditorAffinity::Upstream, text_cache)?;
        let min_x = start_rect.x.min(end_rect.x);
        let min_y = start_rect.y.min(end_rect.y);
        let max_x = (start_rect.x + start_rect.width).max(end_rect.x + end_rect.width);
        let max_y = (start_rect.y + start_rect.height).max(end_rect.y + end_rect.height);
        Some((
            doc_range,
            Rect::new(
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ),
        ))
    }

    // ------------------------------------------------------------------------
    // Exact Hit-Testing & Interactive Pointer / Keyboard Handling
    // ------------------------------------------------------------------------

    /// Hit-tests surface-local point `pos` across gutter, fold chevrons, fold placeholders (`…`),
    /// soft-wrapped lines, tabs, CJK, emoji ZWJ, horizontal slices, and the minimap.
    pub fn hit_test(
        &mut self,
        pos: [f32; 2],
        text_cache: &mut TextLayoutCache,
    ) -> EditorSurfaceHit {
        self.ensure_font_metrics(text_cache);
        let regions = self.layout_regions();
        if !rect_contains(regions.surface_bounds, pos) {
            return EditorSurfaceHit::Outside;
        }
        if self.config.show_minimap && rect_contains(regions.minimap_rect, pos) {
            let total_vis = self
                .viewport
                .folds()
                .visible_line_count(self.document.rope().line_count());
            let total_h = self.viewport.extents().total_height(total_vis);
            let metrics = MinimapMetrics::compute(
                regions.minimap_rect,
                self.config.minimap,
                total_vis,
                total_h,
                f64::from(regions.code_rect.height),
                self.scroll_y,
            );
            let target_scroll =
                metrics.scroll_y_for_thumb_top(pos[1] - metrics.thumb_rect.height * 0.5);
            let approx_vis = self
                .viewport
                .extents()
                .line_at_offset(target_scroll, total_vis);
            let doc_line = self.viewport.folds().visible_line_to_doc(approx_vis);
            return EditorSurfaceHit::Minimap {
                scroll_y: target_scroll,
                doc_line,
            };
        }

        let total_vis = self
            .viewport
            .folds()
            .visible_line_count(self.document.rope().line_count());
        let doc_y = (self.scroll_y + f64::from(pos[1] - regions.code_rect.y)).max(0.0);
        let vis_row = self.viewport.extents().line_at_offset(doc_y, total_vis);
        let doc_line = self.viewport.folds().visible_line_to_doc(vis_row);

        if regions.gutter_rect.width > 0.0
            && pos[0] < regions.gutter_rect.x + regions.gutter_rect.width
        {
            if self.config.show_fold_column
                && rect_contains(regions.fold_column_rect, pos)
                && (self.is_collapsed_fold_header(doc_line)
                    || self.is_structural_fold_header(doc_line))
            {
                return EditorSurfaceHit::GutterFoldChevron {
                    doc_line,
                    collapsed: self.is_collapsed_fold_header(doc_line),
                };
            }
            return EditorSurfaceHit::GutterLineNumber { doc_line };
        }

        let code_origin_x =
            regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
        let line_x = pos[0] - code_origin_x;
        let slot_idx = if let Some(existing_idx) = self
            .shaped_cache
            .lookup_any_slice_index(doc_line, self.style_epoch)
            && {
                let s = &self.shaped_cache.slots[existing_idx];
                !s.slice_is_partial
                    || (line_x >= s.slice_origin_x
                        && line_x <= s.slice_origin_x + s.max_width + self.mono_advance)
            } {
            existing_idx
        } else {
            self.ensure_line_shaped(doc_line, Some(line_x.max(0.0)), text_cache)
        };
        let line_top_doc_y = self.viewport.extents().line_offset(vis_row);
        let local_y = (doc_y - line_top_doc_y) as f32;
        let shaped = &self.shaped_cache.slots[slot_idx];

        // Check collapsed fold placeholder pill (`…`) hit first.
        if let Some(vl0) = shaped.visual_lines.first()
            && let Some(fold) = self
                .viewport
                .folds()
                .ranges()
                .find(|r| r.start_line == doc_line)
        {
            let line_screen_top = regions.code_rect.y + (line_top_doc_y - self.scroll_y) as f32;
            let pill = compute_fold_placeholder_rect(
                code_origin_x,
                line_screen_top,
                shaped.slice_origin_x,
                vl0,
                self.ellipsis_glyph.advance,
            );
            if rect_contains(pill, pos) {
                return EditorSurfaceHit::FoldPlaceholder { doc_line, fold };
            }
        }

        let visual_line = shaped
            .visual_lines
            .iter()
            .position(|vl| local_y >= vl.bounds.y && local_y < vl.bounds.y + vl.bounds.height)
            .unwrap_or_else(|| {
                if local_y < 0.0 {
                    0
                } else {
                    shaped.visual_lines.len().saturating_sub(1)
                }
            });
        let (rel_byte, affinity, inside_text) = shaped.hit_test_visual_line(visual_line, line_x);
        let line_start = self.document.rope().line_start_byte(doc_line).unwrap_or(0);
        EditorSurfaceHit::Text {
            byte: (line_start + rel_byte).min(self.document.rope().len_bytes()),
            affinity,
            doc_line,
            visual_line,
            inside_text,
        }
    }

    /// Handles pointer press: single click, double-click word, triple-click line, `Shift+Click`
    /// extend, `Ctrl/Cmd+Click` multi-cursor add/toggle, `Alt+Click` rectangular column anchor,
    /// gutter line select, gutter fold toggle, fold placeholder unfold, and minimap jump/scrub.
    pub fn pointer_down(
        &mut self,
        pos: [f32; 2],
        click_count: u8,
        modifiers: EditorModifiers,
        now_ns: u64,
        text_cache: &mut TextLayoutCache,
    ) -> EditorInputOutcome {
        self.last_pointer_pos = Some(pos);
        self.set_focused(true, now_ns);
        let regions = self.layout_regions();

        // Minimap click-to-jump / drag-to-scrub.
        if self.config.show_minimap && rect_contains(regions.minimap_rect, pos) {
            let total_vis = self
                .viewport
                .folds()
                .visible_line_count(self.document.rope().line_count());
            let total_h = self.viewport.extents().total_height(total_vis);
            let metrics = MinimapMetrics::compute(
                regions.minimap_rect,
                self.config.minimap,
                total_vis,
                total_h,
                f64::from(regions.code_rect.height),
                self.scroll_y,
            );
            self.last_minimap_metrics = metrics;
            if let Some(next_scroll) =
                self.minimap_interaction
                    .pointer_down(pos, metrics, self.scroll_y)
            {
                self.drag_mode = DragMode::Minimap;
                self.set_scroll(self.scroll_x, next_scroll);
                return EditorInputOutcome {
                    handled: true,
                    needs_repaint: true,
                    selection_changed: false,
                    scroll_changed: true,
                    folds_changed: false,
                };
            }
        }

        let hit = self.hit_test(pos, text_cache);
        match hit {
            EditorSurfaceHit::GutterFoldChevron { doc_line, .. } => {
                let toggled = self.toggle_fold_at(doc_line);
                self.drag_mode = DragMode::None;
                EditorInputOutcome {
                    handled: true,
                    needs_repaint: toggled,
                    selection_changed: false,
                    scroll_changed: toggled,
                    folds_changed: toggled,
                }
            }
            EditorSurfaceHit::FoldPlaceholder { doc_line, .. } => {
                let toggled = self.toggle_fold_at(doc_line);
                self.drag_mode = DragMode::None;
                EditorInputOutcome {
                    handled: true,
                    needs_repaint: toggled,
                    selection_changed: false,
                    scroll_changed: toggled,
                    folds_changed: toggled,
                }
            }
            EditorSurfaceHit::GutterLineNumber { doc_line } => {
                if let Some(range) = self.document.rope().line_range(doc_line) {
                    self.document
                        .set_selection(SelectionSet::single(SelectionRange::new(
                            range.start,
                            range.end,
                        )));
                    self.drag_mode = DragMode::Line {
                        anchor_line: doc_line,
                    };
                    return EditorInputOutcome {
                        handled: true,
                        needs_repaint: true,
                        selection_changed: true,
                        scroll_changed: false,
                        folds_changed: false,
                    };
                }
                EditorInputOutcome::default()
            }
            EditorSurfaceHit::Text {
                byte,
                affinity,
                doc_line,
                ..
            } => {
                self.primary_affinity = affinity;
                let code_origin_x =
                    regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
                let doc_x = (pos[0] - code_origin_x).max(0.0);

                if modifiers.alt && click_count == 1 {
                    let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
                    self.drag_mode = DragMode::Column {
                        anchor_doc_x: doc_x,
                        anchor_vis_row: vis_row,
                    };
                    self.document.set_selection(SelectionSet::single(
                        SelectionRange::caret(byte).with_goal_x(Some(doc_x)),
                    ));
                } else if modifiers.primary && click_count == 1 {
                    // Toggle existing cursor at `byte` if >1 cursors, else add a new cursor.
                    let existing_idx = self
                        .document
                        .selection()
                        .ranges()
                        .iter()
                        .position(|r| r.is_collapsed() && r.head == byte);
                    if let Some(idx) = existing_idx
                        && self.document.selection().len() > 1
                    {
                        let remaining = self
                            .document
                            .selection()
                            .ranges()
                            .iter()
                            .enumerate()
                            .filter_map(|(i, &r)| (i != idx).then_some(r));
                        let next_primary = idx.saturating_sub(1);
                        let set = SelectionSet::from_ranges(
                            remaining,
                            next_primary,
                            self.document.rope(),
                        );
                        self.document.set_selection(set);
                    } else {
                        self.document.add_cursor_at(byte, Some(doc_x));
                    }
                    self.drag_mode = DragMode::None;
                } else if modifiers.shift && click_count == 1 {
                    let anchor = self.document.selection().primary().anchor;
                    self.document.set_selection(SelectionSet::single(
                        SelectionRange::new(anchor, byte).with_goal_x(Some(doc_x)),
                    ));
                    self.drag_mode = DragMode::Char {
                        anchor_byte: anchor,
                    };
                } else if click_count >= 3 {
                    let line_range = self
                        .document
                        .rope()
                        .line_range(doc_line)
                        .unwrap_or(byte..byte);
                    self.document
                        .set_selection(SelectionSet::single(SelectionRange::new(
                            line_range.start,
                            line_range.end,
                        )));
                    self.drag_mode = DragMode::Line {
                        anchor_line: doc_line,
                    };
                } else if click_count == 2 {
                    let word = self.word_range_at_byte(byte);
                    self.document
                        .set_selection(SelectionSet::single(SelectionRange::new(
                            word.start, word.end,
                        )));
                    self.drag_mode = DragMode::Word {
                        anchor_start: word.start,
                        anchor_end: word.end,
                    };
                } else {
                    self.document.set_selection(SelectionSet::single(
                        SelectionRange::caret(byte).with_goal_x(Some(doc_x)),
                    ));
                    self.drag_mode = DragMode::Char { anchor_byte: byte };
                }
                EditorInputOutcome {
                    handled: true,
                    needs_repaint: true,
                    selection_changed: true,
                    scroll_changed: false,
                    folds_changed: false,
                }
            }
            EditorSurfaceHit::Minimap { .. } | EditorSurfaceHit::Outside => {
                EditorInputOutcome::default()
            }
        }
    }

    /// Handles pointer motion: updates char/word/line drag selection, `Alt+Drag` rectangular
    /// column selection, drag edge auto-scroll, and minimap scrubbing.
    pub fn pointer_move(
        &mut self,
        pos: [f32; 2],
        text_cache: &mut TextLayoutCache,
    ) -> EditorInputOutcome {
        self.last_pointer_pos = Some(pos);
        let regions = self.layout_regions();

        if self.drag_mode == DragMode::Minimap {
            if let Some(next_scroll) = self
                .minimap_interaction
                .pointer_move(pos, self.last_minimap_metrics)
            {
                self.set_scroll(self.scroll_x, next_scroll);
                return EditorInputOutcome {
                    handled: true,
                    needs_repaint: true,
                    selection_changed: false,
                    scroll_changed: true,
                    folds_changed: false,
                };
            }
            return EditorInputOutcome::default();
        }

        if self.config.show_minimap && self.drag_mode == DragMode::None {
            let prev_hover = self.minimap_interaction.is_hovered();
            let _ = self
                .minimap_interaction
                .pointer_move(pos, self.last_minimap_metrics);
            if prev_hover != self.minimap_interaction.is_hovered() {
                return EditorInputOutcome {
                    handled: false,
                    needs_repaint: true,
                    selection_changed: false,
                    scroll_changed: false,
                    folds_changed: false,
                };
            }
        }

        if self.drag_mode == DragMode::None {
            return EditorInputOutcome::default();
        }

        // Edge auto-scroll when dragging past code viewport edges.
        let scroll_changed = self.apply_drag_edge_scroll(pos, regions.code_rect, 16.0);
        let clamped_pos = [
            pos[0].clamp(
                regions.code_rect.x,
                (regions.code_rect.x + regions.code_rect.width - 1.0).max(regions.code_rect.x),
            ),
            pos[1].clamp(
                regions.code_rect.y,
                (regions.code_rect.y + regions.code_rect.height - 1.0).max(regions.code_rect.y),
            ),
        ];

        let selection_changed = self.update_drag_selection(clamped_pos, text_cache);
        EditorInputOutcome {
            handled: true,
            needs_repaint: selection_changed || scroll_changed,
            selection_changed,
            scroll_changed,
            folds_changed: false,
        }
    }

    /// Drives continuous drag edge-scrolling when the pointer is held outside `code_rect`.
    pub fn tick_drag_edge_scroll(
        &mut self,
        dt_ms: f32,
        text_cache: &mut TextLayoutCache,
    ) -> EditorInputOutcome {
        if self.drag_mode == DragMode::None || self.drag_mode == DragMode::Minimap {
            return EditorInputOutcome::default();
        }
        let Some(pos) = self.last_pointer_pos else {
            return EditorInputOutcome::default();
        };
        let regions = self.layout_regions();
        let scroll_changed = self.apply_drag_edge_scroll(pos, regions.code_rect, dt_ms.max(1.0));
        if !scroll_changed {
            return EditorInputOutcome::default();
        }
        let clamped_pos = [
            pos[0].clamp(
                regions.code_rect.x,
                (regions.code_rect.x + regions.code_rect.width - 1.0).max(regions.code_rect.x),
            ),
            pos[1].clamp(
                regions.code_rect.y,
                (regions.code_rect.y + regions.code_rect.height - 1.0).max(regions.code_rect.y),
            ),
        ];
        let selection_changed = self.update_drag_selection(clamped_pos, text_cache);
        EditorInputOutcome {
            handled: true,
            needs_repaint: true,
            selection_changed,
            scroll_changed: true,
            folds_changed: false,
        }
    }

    /// Ends any active drag selection or minimap scrub.
    pub fn pointer_up(&mut self) {
        self.drag_mode = DragMode::None;
        self.minimap_interaction.pointer_up();
    }

    fn apply_drag_edge_scroll(&mut self, pos: [f32; 2], code_rect: Rect, dt_ms: f32) -> bool {
        let scale = f64::from(dt_ms / 16.0).clamp(0.1, 4.0);
        let mut dy = 0.0;
        let mut dx = 0.0;
        if pos[1] < code_rect.y {
            dy = -f64::from((code_rect.y - pos[1]).min(120.0)) * 0.5 * scale;
        } else if pos[1] > code_rect.y + code_rect.height {
            dy = f64::from((pos[1] - (code_rect.y + code_rect.height)).min(120.0)) * 0.5 * scale;
        }
        if !self.config.word_wrap {
            if pos[0] < code_rect.x {
                dx = -f64::from((code_rect.x - pos[0]).min(120.0)) * 0.5 * scale;
            } else if pos[0] > code_rect.x + code_rect.width {
                dx = f64::from((pos[0] - (code_rect.x + code_rect.width)).min(120.0)) * 0.5 * scale;
            }
        }
        if dx == 0.0 && dy == 0.0 {
            return false;
        }
        let prev = (self.scroll_x, self.scroll_y);
        self.scroll_by(dx, dy);
        (self.scroll_x, self.scroll_y) != prev
    }

    fn update_drag_selection(&mut self, pos: [f32; 2], text_cache: &mut TextLayoutCache) -> bool {
        let prev = self.document.selection().clone();
        let regions = self.layout_regions();
        match self.drag_mode {
            DragMode::Char { anchor_byte } => {
                if let EditorSurfaceHit::Text { byte, affinity, .. } =
                    self.hit_test(pos, text_cache)
                {
                    self.primary_affinity = affinity;
                    self.document
                        .set_selection(SelectionSet::single(SelectionRange::new(
                            anchor_byte,
                            byte,
                        )));
                }
            }
            DragMode::Word {
                anchor_start,
                anchor_end,
            } => {
                if let EditorSurfaceHit::Text { byte, .. } = self.hit_test(pos, text_cache) {
                    let word = self.word_range_at_byte(byte);
                    let range = if word.start < anchor_start {
                        SelectionRange::new(anchor_end, word.start)
                    } else {
                        SelectionRange::new(anchor_start, word.end.max(anchor_end))
                    };
                    self.document.set_selection(SelectionSet::single(range));
                }
            }
            DragMode::Line { anchor_line } => {
                if let EditorSurfaceHit::Text { doc_line, .. }
                | EditorSurfaceHit::GutterLineNumber { doc_line } =
                    self.hit_test(pos, text_cache)
                {
                    let (lo, hi) = if doc_line < anchor_line {
                        (doc_line, anchor_line)
                    } else {
                        (anchor_line, doc_line)
                    };
                    if let (Some(r_lo), Some(r_hi)) = (
                        self.document.rope().line_range(lo),
                        self.document.rope().line_range(hi),
                    ) {
                        let sel = if doc_line < anchor_line {
                            SelectionRange::new(r_hi.end, r_lo.start)
                        } else {
                            SelectionRange::new(r_lo.start, r_hi.end)
                        };
                        self.document.set_selection(SelectionSet::single(sel));
                    }
                }
            }
            DragMode::Column {
                anchor_doc_x,
                anchor_vis_row,
            } => {
                let total_vis = self
                    .viewport
                    .folds()
                    .visible_line_count(self.document.rope().line_count());
                let cur_doc_y = (self.scroll_y + f64::from(pos[1] - regions.code_rect.y)).max(0.0);
                let cur_vis_row = self.viewport.extents().line_at_offset(cur_doc_y, total_vis);
                let code_origin_x =
                    regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
                let cur_doc_x = (pos[0] - code_origin_x).max(0.0);

                let (row_lo, row_hi) = if cur_vis_row >= anchor_vis_row {
                    (
                        anchor_vis_row,
                        cur_vis_row.min(anchor_vis_row + MAX_COLUMN_SELECT_LINES),
                    )
                } else {
                    (
                        cur_vis_row.max(anchor_vis_row.saturating_sub(MAX_COLUMN_SELECT_LINES)),
                        anchor_vis_row,
                    )
                };
                let mut ranges = Vec::with_capacity(row_hi - row_lo + 1);
                for vis_row in row_lo..=row_hi {
                    let doc_line = self.viewport.folds().visible_line_to_doc(vis_row);
                    let line_start = self.document.rope().line_start_byte(doc_line).unwrap_or(0);
                    let slot_idx = self.ensure_line_shaped(
                        doc_line,
                        Some(anchor_doc_x.min(cur_doc_x)),
                        text_cache,
                    );
                    let shaped = &self.shaped_cache.slots[slot_idx];
                    let (a_rel, _, _) = shaped.hit_test_visual_line(0, anchor_doc_x);
                    let (b_rel, _, _) = shaped.hit_test_visual_line(0, cur_doc_x);
                    ranges.push(SelectionRange::new(line_start + a_rel, line_start + b_rel));
                }
                let primary_idx = if cur_vis_row >= anchor_vis_row {
                    ranges.len().saturating_sub(1)
                } else {
                    0
                };
                let set = SelectionSet::from_ranges(ranges, primary_idx, self.document.rope());
                self.document.set_selection(set);
            }
            DragMode::None | DragMode::Minimap => {}
        }
        *self.document.selection() != prev
    }

    fn word_range_at_byte(&mut self, byte: usize) -> Range<usize> {
        let rope = self.document.rope();
        let line = rope.byte_to_line(byte.min(rope.len_bytes()));
        let Some(content_range) = rope.line_content_range(line) else {
            return byte..byte;
        };
        let _ = rope.write_line_to(line, false, &mut self.scratch_line_buf);
        let rel = byte.saturating_sub(content_range.start);
        if let Some(word) = word_bounds_in_str(&self.scratch_line_buf, rel) {
            (content_range.start + word.start)..(content_range.start + word.end)
        } else {
            let from = snap_grapheme_floor_rope(rope, byte);
            let to = next_grapheme_boundary_rope(rope, from);
            from..to
        }
    }

    // ------------------------------------------------------------------------
    // Visual-Line Keyboard Navigation (with Sticky goal_x)
    // ------------------------------------------------------------------------

    /// Moves all cursors vertically by `delta_visual_lines` across Parley soft-wrapped visual
    /// lines (skipping collapsed folds) while preserving each cursor's sticky horizontal `goal_x`.
    pub fn move_vertical(
        &mut self,
        delta_visual_lines: isize,
        extend_selection: bool,
        text_cache: &mut TextLayoutCache,
    ) {
        if delta_visual_lines == 0 {
            return;
        }
        self.ensure_font_metrics(text_cache);
        let total_vis = self
            .viewport
            .folds()
            .visible_line_count(self.document.rope().line_count());
        if total_vis == 0 {
            return;
        }

        let current_ranges = self.document.selection().ranges();
        let primary_idx = self.document.selection().primary_index();
        let cursor_count = current_ranges.len();

        // Fast zero-alloc stack path for 1..=4 cursors!
        let mut inline_out = [SelectionRange::default(); 4];
        let mut heap_out = (cursor_count > 4).then(|| Vec::with_capacity(cursor_count));
        let mut inline_len = 0usize;

        for idx in 0..cursor_count {
            let range = self.document.selection().ranges()[idx];
            let head = range.head;
            let doc_line = self.document.rope().byte_to_line(head);
            let line_start = self.document.rope().line_start_byte(doc_line).unwrap_or(0);
            let rel_head = head.saturating_sub(line_start);
            let affinity = if idx == primary_idx {
                self.primary_affinity
            } else {
                EditorAffinity::Downstream
            };
            let slot_idx = self.ensure_line_shaped(doc_line, range.goal_x, text_cache);
            let (mut cur_vl, cur_x) =
                self.shaped_cache.slots[slot_idx].caret_x_and_line(rel_head, affinity);
            let goal_x = range.goal_x.unwrap_or(cur_x);

            let mut cur_vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
            let mut cur_slot_idx = slot_idx;
            let mut remaining = delta_visual_lines.unsigned_abs();
            let moving_down = delta_visual_lines > 0;

            while remaining > 0 {
                let vl_count = self.shaped_cache.slots[cur_slot_idx]
                    .visual_lines
                    .len()
                    .max(1);
                if moving_down {
                    if cur_vl + 1 < vl_count {
                        cur_vl += 1;
                        remaining -= 1;
                    } else if cur_vis_row + 1 < total_vis {
                        cur_vis_row += 1;
                        let next_doc = self.viewport.folds().visible_line_to_doc(cur_vis_row);
                        cur_slot_idx = self.ensure_line_shaped(next_doc, Some(goal_x), text_cache);
                        cur_vl = 0;
                        remaining -= 1;
                    } else {
                        break;
                    }
                } else if cur_vl > 0 {
                    cur_vl -= 1;
                    remaining -= 1;
                } else if cur_vis_row > 0 {
                    cur_vis_row -= 1;
                    let prev_doc = self.viewport.folds().visible_line_to_doc(cur_vis_row);
                    cur_slot_idx = self.ensure_line_shaped(prev_doc, Some(goal_x), text_cache);
                    cur_vl = self.shaped_cache.slots[cur_slot_idx]
                        .visual_lines
                        .len()
                        .saturating_sub(1);
                    remaining -= 1;
                } else {
                    break;
                }
            }

            let target_doc_line = self.viewport.folds().visible_line_to_doc(cur_vis_row);
            let target_line_start = self
                .document
                .rope()
                .line_start_byte(target_doc_line)
                .unwrap_or(0);
            let (rel_target, new_affinity, _) =
                self.shaped_cache.slots[cur_slot_idx].hit_test_visual_line(cur_vl, goal_x);
            let target_byte =
                (target_line_start + rel_target).min(self.document.rope().len_bytes());
            if idx == primary_idx {
                self.primary_affinity = new_affinity;
            }
            let next_range = if extend_selection {
                SelectionRange::new(range.anchor, target_byte).with_goal_x(Some(goal_x))
            } else {
                SelectionRange::caret(target_byte).with_goal_x(Some(goal_x))
            };
            if let Some(vec) = &mut heap_out {
                vec.push(next_range);
            } else {
                inline_out[inline_len] = next_range;
                inline_len += 1;
            }
        }

        let next_set = if let Some(vec) = heap_out {
            SelectionSet::from_ranges(vec, primary_idx, self.document.rope())
        } else {
            SelectionSet::from_ranges(
                inline_out[..inline_len].iter().copied(),
                primary_idx,
                self.document.rope(),
            )
        };
        self.document.set_selection(next_set);
        self.caret_blink_visible = true;
    }

    /// Moves all cursors horizontally by one extended grapheme cluster (clearing sticky `goal_x`).
    pub fn move_horizontal(&mut self, forward: bool, extend_selection: bool) {
        let rope = self.document.rope();
        let ranges = self.document.selection().ranges();
        let primary_idx = self.document.selection().primary_index();
        let count = ranges.len();
        let mut inline_out = [SelectionRange::default(); 4];
        let mut heap_out = (count > 4).then(|| Vec::with_capacity(count));

        for (i, &r) in ranges.iter().enumerate() {
            let next_range = if !extend_selection && !r.is_collapsed() {
                SelectionRange::caret(if forward { r.to() } else { r.from() })
            } else {
                let next_head = if forward {
                    next_grapheme_boundary_rope(rope, r.head)
                } else {
                    prev_grapheme_boundary_rope(rope, r.head)
                };
                if extend_selection {
                    SelectionRange::new(r.anchor, next_head)
                } else {
                    SelectionRange::caret(next_head)
                }
            };
            if let Some(vec) = &mut heap_out {
                vec.push(next_range);
            } else {
                inline_out[i] = next_range;
            }
        }
        let next_set = if let Some(vec) = heap_out {
            SelectionSet::from_ranges(vec, primary_idx, rope)
        } else {
            SelectionSet::from_ranges(inline_out[..count].iter().copied(), primary_idx, rope)
        };
        self.primary_affinity = EditorAffinity::Downstream;
        self.document.set_selection(next_set);
        self.caret_blink_visible = true;
    }

    /// Selects the next occurrence of the primary selection (`Ctrl/Cmd+D`).
    pub fn select_next_occurrence(&mut self) {
        self.document.select_next_occurrence();
        self.caret_blink_visible = true;
    }

    /// Selects all non-overlapping occurrences of the primary selection (`Ctrl/Cmd+Shift+L`).
    pub fn select_all_occurrences(&mut self) {
        self.document.select_all_occurrences();
        self.caret_blink_visible = true;
    }

    /// Collapses multi-cursors down to the primary cursor (`Escape`).
    pub fn collapse_to_primary(&mut self) {
        self.document.collapse_to_primary();
        self.caret_blink_visible = true;
    }

    /// Expands the primary selection by one syntax-aware step via [`LanguageGrammar::expand_selection`].
    pub fn expand_selection(&mut self) {
        let primary = self.document.selection().primary();
        let expanded = self
            .grammar
            .expand_selection(self.document.rope(), primary.range());
        self.document
            .set_selection(SelectionSet::single(SelectionRange::new(
                expanded.start,
                expanded.end,
            )));
        self.caret_blink_visible = true;
    }

    // ------------------------------------------------------------------------
    // Document Mutations (with BeforeInputPolicy + Incremental Cache Invalidation)
    // ------------------------------------------------------------------------

    /// Inserts `text` at all cursors after enforcing [`BeforeInputPolicy`] and custom hooks,
    /// incrementally invalidating `HighlightState`, `VirtualLineViewport`, and `ShapedLineCache`.
    pub fn insert_text(
        &mut self,
        text: &str,
        kind: BeforeInputKind,
        time_ms: u64,
    ) -> Result<bool, ChangeError> {
        let filtered = match self.evaluate_before_input(kind, text) {
            BeforeInputDecision::Accept => None,
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(replacement) => Some(replacement),
        };
        let effective = filtered.as_deref().unwrap_or(text);
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.insert_text(effective, time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Pastes `clipboard` across cursors after enforcing [`BeforeInputPolicy`].
    pub fn paste(&mut self, clipboard: &str, time_ms: u64) -> Result<bool, ChangeError> {
        let filtered = match self.evaluate_before_input(BeforeInputKind::InsertPaste, clipboard) {
            BeforeInputDecision::Accept => None,
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(replacement) => Some(replacement),
        };
        let effective = filtered.as_deref().unwrap_or(clipboard);
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.paste(effective, time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Executes backward deletion across all cursors.
    pub fn backspace(&mut self, time_ms: u64) -> Result<bool, ChangeError> {
        if matches!(
            self.evaluate_before_input(BeforeInputKind::DeleteContentBackward, ""),
            BeforeInputDecision::Reject
        ) {
            return Ok(false);
        }
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.backspace(time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Executes smart pair-aware backspace across all cursors.
    pub fn smart_backspace(&mut self, time_ms: u64) -> Result<bool, ChangeError> {
        if matches!(
            self.evaluate_before_input(BeforeInputKind::DeleteContentBackward, ""),
            BeforeInputDecision::Reject
        ) {
            return Ok(false);
        }
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.smart_backspace(time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Executes forward delete across all cursors.
    pub fn delete_forward(&mut self, time_ms: u64) -> Result<bool, ChangeError> {
        if matches!(
            self.evaluate_before_input(BeforeInputKind::DeleteContentForward, ""),
            BeforeInputDecision::Reject
        ) {
            return Ok(false);
        }
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.delete_forward(time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Inserts a smart auto-indented newline across all cursors.
    pub fn smart_newline(&mut self, indent_unit: &str, time_ms: u64) -> Result<bool, ChangeError> {
        if matches!(
            self.evaluate_before_input(BeforeInputKind::InsertLineBreak, "\n"),
            BeforeInputDecision::Reject
        ) {
            return Ok(false);
        }
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.smart_newline(indent_unit, time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Inserts an auto-paired delimiter or skips an existing closer.
    pub fn insert_pair_or_skip(&mut self, ch: char, time_ms: u64) -> Result<bool, ChangeError> {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        if matches!(
            self.evaluate_before_input(BeforeInputKind::InsertText, s),
            BeforeInputDecision::Reject
        ) {
            return Ok(false);
        }
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.insert_pair_or_skip(ch, time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Toggles the active grammar's line comment prefix on all selected lines.
    pub fn toggle_line_comment(&mut self, time_ms: u64) -> Result<bool, ChangeError> {
        let Some(prefix) = self.grammar.line_comment() else {
            return Ok(false);
        };
        let old_rope = self.document.rope().clone();
        let inverse = self.document.toggle_line_comment(prefix, time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Undoes the latest grouped transaction in `UndoHistory`, incrementally updating caches.
    pub fn undo(&mut self) -> Result<bool, ChangeError> {
        let old_rope = self.document.rope().clone();
        let changed = self.document.undo()?;
        if changed {
            self.sync_after_arbitrary_mutation(&old_rope);
        }
        Ok(changed)
    }

    /// Redoes the latest undone transaction in `UndoHistory`, incrementally updating caches.
    pub fn redo(&mut self) -> Result<bool, ChangeError> {
        let old_rope = self.document.rope().clone();
        let changed = self.document.redo()?;
        if changed {
            self.sync_after_arbitrary_mutation(&old_rope);
        }
        Ok(changed)
    }

    /// Applies an explicit [`ChangeSet`] and updates incremental caches.
    pub fn apply_change_set(
        &mut self,
        changes: &ChangeSet,
        next_selection: SelectionSet,
        time_ms: u64,
        group_kind: crate::HistoryGroupKind,
    ) -> Result<ChangeSet, ChangeError> {
        let old_rope = self.document.rope().clone();
        let inverse =
            self.document
                .apply_change_set(changes, next_selection, time_ms, group_kind)?;
        self.sync_after_edit(&old_rope, changes.desc());
        Ok(inverse)
    }

    fn unfold_at_selections(&mut self) {
        let rope_clone = self.document.rope().clone();
        let ranges = self.document.selection().ranges();
        let mut any_hidden = false;
        for r in ranges {
            let l0 = rope_clone.byte_to_line(r.from());
            let l1 = rope_clone.byte_to_line(r.to());
            if self.viewport.folds().is_line_hidden(l0) || self.viewport.folds().is_line_hidden(l1)
            {
                any_hidden = true;
                break;
            }
        }
        if any_hidden {
            let delta = self.viewport.update_folds_anchored(|folds| {
                for r in ranges {
                    folds.unfold_containing(&rope_clone, r.from());
                    folds.unfold_containing(&rope_clone, r.to());
                }
            });
            self.scroll_y = (self.scroll_y + delta).max(0.0);
        }
    }

    fn sync_after_edit(&mut self, old_rope: &Rope, desc: &ChangeDesc) {
        if desc.is_empty() {
            return;
        }
        let delta = self.viewport.apply_change_desc(
            old_rope,
            self.document.rope(),
            desc,
            self.document.revision(),
        );
        self.scroll_y = (self.scroll_y + delta).max(0.0);

        let tokenizer = GrammarTokenizer::new(&*self.grammar);
        let theme = self.theme;
        self.highlight.apply_change_desc_dirty(
            self.document.rope(),
            desc,
            &tokenizer,
            |k| theme.syntax_decoration(k),
            &mut self.scratch_dirty_lines,
        );
        self.shaped_cache.apply_change_desc(
            old_rope,
            self.document.rope(),
            desc,
            &self.scratch_dirty_lines,
        );
        self.diagnostics = self.diagnostics.map(desc);
        if self.document.rope().line_count() <= 4_096 {
            self.refresh_structural_folds();
        }
        self.cached_bracket_key = (0, usize::MAX);
        self.caret_blink_visible = true;
    }

    fn sync_after_arbitrary_mutation(&mut self, _old_rope: &Rope) {
        self.viewport.invalidate();
        self.viewport.extents_mut().clear_overrides();
        self.shaped_cache.clear();
        if self.document.rope().line_count() <= 2_048 {
            let tokenizer = GrammarTokenizer::new(&*self.grammar);
            let theme = self.theme;
            self.highlight
                .rebuild(self.document.rope(), &tokenizer, |k| {
                    theme.syntax_decoration(k)
                });
        }
        if self.document.rope().line_count() <= 4_096 {
            self.refresh_structural_folds();
        }
        self.cached_bracket_key = (0, usize::MAX);
        self.caret_blink_visible = true;
    }

    fn evaluate_before_input(&self, kind: BeforeInputKind, data: &str) -> BeforeInputDecision {
        let rope = self.document.rope();
        let mut replaced_scalars = 0usize;
        for r in self.document.selection().ranges() {
            if let Ok(slice) = rope.slice(r.range()) {
                for chunk in slice.chunks() {
                    replaced_scalars = replaced_scalars.saturating_add(chunk.chars().count());
                }
            }
        }
        let cursor_count = self.document.selection().len();
        let inserted_scalars = data.chars().count().saturating_mul(cursor_count);
        let event = EditorBeforeInputEvent {
            kind,
            data,
            doc_len_bytes: rope.len_bytes(),
            doc_len_scalars: rope.len_chars(),
            replaced_scalars,
            inserted_scalars,
        };
        if let Some(hook) = &self.before_input_hook {
            match hook(&event) {
                BeforeInputDecision::Accept => {}
                other => return other,
            }
        }
        evaluate_charset_before_input(&self.before_input_policy, &event)
    }

    // ------------------------------------------------------------------------
    // Windowed IME & AccessKit Projection (O(viewport), strictly <= max_window_bytes)
    // ------------------------------------------------------------------------

    /// Updates or clears the active OS IME preedit composition without mutating the backing
    /// [`Rope`] or running [`BeforeInputPolicy`].
    pub fn ime_set_preedit(&mut self, preedit: Option<ActivePreedit>) {
        self.ime_preedit = preedit;
    }

    /// Borrows the currently active IME preedit composition, if any.
    #[inline]
    #[must_use]
    pub fn active_preedit(&self) -> Option<&ActivePreedit> {
        self.ime_preedit.as_ref()
    }

    /// Commits finalized IME text through [`BeforeInputPolicy`], clearing active preedit state.
    pub fn ime_commit(&mut self, text: &str, time_ms: u64) -> Result<bool, ChangeError> {
        self.ime_preedit = None;
        self.insert_text(text, BeforeInputKind::InsertFromComposition, time_ms)
    }

    /// Projects a bounded [`WindowedImeSnapshot`] covering ONLY the visible viewport and active
    /// selection neighborhood (`<= config.projection.max_window_bytes`).
    pub fn project_windowed_ime(
        &mut self,
        text_cache: &mut TextLayoutCache,
    ) -> WindowedImeSnapshot {
        self.ensure_font_metrics(text_cache);
        let caret_rect = self.primary_caret_rect(text_cache).unwrap_or_else(|| {
            Rect::new(
                self.surface_bounds.x,
                self.surface_bounds.y,
                2.0,
                self.default_line_height,
            )
        });
        let composition_rect = self.ime_preedit.as_ref().map(|pre| {
            let w = ((pre.text.chars().count().max(1) as f32) * self.mono_advance)
                .max(self.mono_advance);
            Rect::new(caret_rect.x, caret_rect.y, w, caret_rect.height)
        });
        let visible_bytes = self.viewport.window_bytes();
        WindowedImeSnapshot::project(
            WindowedImeRequest::new(
                self.document.rope(),
                self.document.revision(),
                self.document.selection().primary(),
            )
            .with_visible_bytes(visible_bytes)
            .with_caret_rect(caret_rect)
            .with_preedit(self.ime_preedit.as_ref(), composition_rect)
            .with_config(self.config.projection),
        )
    }

    /// Projects a bounded [`WindowedA11yProjection`] (IME snapshot + AccessKit-ready
    /// [`WindowedTextRun`]s) strictly bounded in bytes and run count even on a 100k-line [`Rope`].
    pub fn project_windowed_a11y(
        &mut self,
        text_cache: &mut TextLayoutCache,
    ) -> WindowedA11yProjection {
        let ime = self.project_windowed_ime(text_cache);
        let win_rope = ime.window_rope_bytes();
        let regions = self.layout_regions();
        let code_origin_x =
            regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
        let max_runs = self.config.projection.max_runs.max(1);
        let mut runs = Vec::new();

        if win_rope.start <= win_rope.end {
            let first_line = self.document.rope().byte_to_line(win_rope.start);
            let last_line = self.document.rope().byte_to_line(
                win_rope
                    .end
                    .saturating_sub(usize::from(win_rope.end > win_rope.start)),
            );

            for doc_line in first_line..=last_line {
                if runs.len() >= max_runs {
                    break;
                }
                if self.viewport.folds().is_line_hidden(doc_line) {
                    continue;
                }
                let Some(line_full) = self.document.rope().line_range(doc_line) else {
                    continue;
                };
                let Some(line_content) = self.document.rope().line_content_range(doc_line) else {
                    continue;
                };
                let clamped_start = line_full.start.max(win_rope.start);
                let clamped_end = line_content.end.min(win_rope.end);
                if clamped_start > clamped_end {
                    continue;
                }

                let slot_idx = self.ensure_line_shaped(doc_line, None, text_cache);
                let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
                let line_top = regions.code_rect.y
                    + (self.viewport.extents().line_offset(vis_row) - self.scroll_y) as f32;
                let shaped = self.shaped_cache.slots[slot_idx].clone();
                let line_text = self.document.rope().line_text(doc_line).unwrap_or_default();

                let vl_count = shaped.visual_lines.len();
                for (vi, vl) in shaped.visual_lines.iter().enumerate() {
                    if runs.len() >= max_runs {
                        break;
                    }
                    let vl_rope_start = (line_full.start + vl.line_bytes.start).max(clamped_start);
                    let vl_rope_end = (line_full.start + vl.line_bytes.end).min(clamped_end);
                    if vl_rope_start > vl_rope_end {
                        continue;
                    }
                    let Some(win_start) = ime.rope_byte_to_window_byte(vl_rope_start) else {
                        continue;
                    };
                    let Some(win_end) = ime.rope_byte_to_window_byte(vl_rope_end) else {
                        continue;
                    };
                    let rel_s = vl_rope_start.saturating_sub(line_full.start);
                    let rel_e = vl_rope_end.saturating_sub(line_full.start);
                    let run_text = line_text.get(rel_s..rel_e).unwrap_or("");

                    let mut character_lengths = Vec::new();
                    let mut character_positions = Vec::new();
                    let mut character_widths = Vec::new();
                    let run_left = code_origin_x + shaped.slice_origin_x + vl.bounds.x;
                    let mut cursor = 0usize;
                    while cursor < run_text.len() && character_lengths.len() < usize::from(u8::MAX)
                    {
                        let next = fret_core::text::next_grapheme_boundary(run_text, cursor);
                        let g_len = next.saturating_sub(cursor);
                        if g_len == 0 {
                            break;
                        }
                        let (_, x0) =
                            shaped.caret_x_and_line(rel_s + cursor, EditorAffinity::Downstream);
                        let (_, x1) =
                            shaped.caret_x_and_line(rel_s + next, EditorAffinity::Upstream);
                        let screen_x0 = code_origin_x + x0;
                        let width = (x1 - x0).abs();
                        if let Ok(len_u8) = u8::try_from(g_len) {
                            character_lengths.push(len_u8);
                            character_positions.push((screen_x0 - run_left).max(0.0));
                            character_widths.push(width);
                        } else {
                            for (ci, ch) in run_text[cursor..next].chars().enumerate() {
                                if character_lengths.len() >= usize::from(u8::MAX) {
                                    break;
                                }
                                character_lengths.push(ch.len_utf8() as u8);
                                character_positions.push((screen_x0 - run_left).max(0.0));
                                character_widths.push(if ci == 0 { width } else { 0.0 });
                            }
                        }
                        cursor = next;
                    }
                    let word_starts = compute_cluster_word_starts(run_text, &character_lengths);
                    let is_last_vl = vi + 1 == vl_count;
                    let has_hard_break = is_last_vl && line_full.end > line_content.end;

                    runs.push(WindowedTextRun {
                        doc_line,
                        visual_line: vi,
                        window_bytes: win_start..win_end,
                        rope_bytes: vl_rope_start..vl_rope_end,
                        bounds: Rect::new(
                            run_left,
                            line_top + vl.bounds.y,
                            vl.bounds.width,
                            vl.bounds.height,
                        ),
                        direction: TextDirection::Ltr,
                        character_lengths,
                        character_positions,
                        character_widths,
                        word_starts,
                        hard_break: has_hard_break,
                    });
                }
            }
        }

        WindowedA11yProjection::new(ime, runs)
    }

    /// Creates a [`PaintOverlay`] adapter binding this surface to a mounted `UiTree` host node.
    pub fn overlay<'a>(
        &'a mut self,
        node: NodeId,
        text_cache: &'a mut TextLayoutCache,
    ) -> EditorViewportOverlay<'a> {
        EditorViewportOverlay {
            surface: self,
            node,
            text_cache,
        }
    }
}

/// [`PaintOverlay`] host bridge connecting [`EditorViewportSurface`] to
/// `fret_core::paint::extract_draw_list_with_overlay`.
pub struct EditorViewportOverlay<'a> {
    surface: &'a mut EditorViewportSurface,
    node: NodeId,
    text_cache: &'a mut TextLayoutCache,
}

impl fmt::Debug for EditorViewportOverlay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorViewportOverlay")
            .field("node", &self.node)
            .field("surface", &self.surface)
            .finish()
    }
}

impl PaintOverlay for EditorViewportOverlay<'_> {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.node).then_some(bounds)
    }

    fn paint(&mut self, _tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        if context.node == self.node {
            self.surface
                .paint(context.bounds, context.opacity, self.text_cache, out);
        }
    }
}

// ============================================================================
// Pure Geometry & Paint Helpers (Zero Allocation)
// ============================================================================

#[inline]
fn compute_fold_chevron_rect(fold_column_rect: Rect, first_visual_line_screen: Rect) -> Rect {
    let mid_y = first_visual_line_screen.y + first_visual_line_screen.height * 0.5;
    let size = (first_visual_line_screen.height * 0.62)
        .clamp(10.0, 24.0)
        .min(fold_column_rect.width.max(8.0));
    let x = fold_column_rect.x + (fold_column_rect.width - size) * 0.5;
    let y = mid_y - size * 0.5;
    Rect::new(x, y, size, size)
}

#[inline]
fn compute_fold_placeholder_rect(
    code_origin_x: f32,
    line_top: f32,
    slice_origin_x: f32,
    vl0: &ShapedVisualLine,
    ellipsis_advance: f32,
) -> Rect {
    let pill_w = (ellipsis_advance + 8.0).max(18.0);
    let pill_h = (vl0.bounds.height * 0.78).max(12.0);
    let pill_x = code_origin_x + slice_origin_x + vl0.bounds.x + vl0.bounds.width + 6.0;
    let pill_y = line_top + vl0.bounds.y + (vl0.bounds.height - pill_h) * 0.5;
    Rect::new(pill_x, pill_y, pill_w, pill_h)
}

#[derive(Debug, Clone, Copy)]
struct SpanRectPaint {
    code_origin_x: f32,
    line_top: f32,
    fill: Color,
    border: Option<Color>,
    opacity: f32,
}

fn paint_span_rects(
    shaped: &CachedShapedLine,
    local_range: Range<usize>,
    style: SpanRectPaint,
    out: &mut DrawList,
) {
    if local_range.start >= local_range.end {
        return;
    }
    let slice_s = local_range.start.max(shaped.slice_start);
    let slice_e = local_range.end.min(shaped.slice_end);
    if slice_s >= slice_e {
        return;
    }
    let (start_vl, start_x) = shaped.caret_x_and_line(slice_s, EditorAffinity::Downstream);
    let (end_vl, end_x) = shaped.caret_x_and_line(slice_e, EditorAffinity::Upstream);

    let (bw, paint) = match style.border {
        Some(bc) => (
            BorderWidths::all(1.0),
            QuadPaint::default().with(|p| {
                p.border_color = bc;
                p.corners = Corners::all(2.0);
            }),
        ),
        None => (BorderWidths::default(), QuadPaint::default()),
    };

    for vl_idx in start_vl..=end_vl.min(shaped.visual_lines.len().saturating_sub(1)) {
        let vl = &shaped.visual_lines[vl_idx];
        let x0 = if vl_idx == start_vl {
            start_x
        } else {
            shaped.slice_origin_x + vl.bounds.x
        };
        let x1 = if vl_idx == end_vl {
            end_x
        } else {
            shaped.slice_origin_x + vl.bounds.x + vl.bounds.width
        };
        let left = x0.min(x1);
        let width = (x1 - x0).abs();
        if width > 0.25 {
            out.push_quad(
                Rect::new(
                    style.code_origin_x + left,
                    style.line_top + vl.caret_top,
                    width,
                    vl.caret_height,
                ),
                style.fill,
                bw,
                style.opacity,
                paint,
            );
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct UnderlineDrawGeom {
    code_origin_x: f32,
    line_top: f32,
    underline_offset: f32,
    style: UnderlineStyle,
    color: Color,
    thickness: Option<f32>,
    wavelength: Option<f32>,
    opacity: f32,
}

fn paint_span_underlines(
    shaped: &CachedShapedLine,
    local_range: Range<usize>,
    geom: UnderlineDrawGeom,
    out: &mut DrawList,
) {
    if local_range.start >= local_range.end {
        return;
    }
    let slice_s = local_range.start.max(shaped.slice_start);
    let slice_e = local_range.end.min(shaped.slice_end);
    if slice_s >= slice_e {
        return;
    }
    let (start_vl, start_x) = shaped.caret_x_and_line(slice_s, EditorAffinity::Downstream);
    let (end_vl, end_x) = shaped.caret_x_and_line(slice_e, EditorAffinity::Upstream);

    let (pattern, band_h) = match geom.style {
        UnderlineStyle::Solid => (
            QuadPattern::Solid,
            geom.thickness.unwrap_or(1.25).clamp(1.0, 4.0),
        ),
        UnderlineStyle::Wavy => {
            let t = geom
                .thickness
                .unwrap_or(QuadPattern::DEFAULT_WAVY_THICKNESS);
            let w = geom
                .wavelength
                .unwrap_or(QuadPattern::DEFAULT_WAVY_WAVELENGTH);
            (
                QuadPattern::WavyUnderline {
                    wavelength: w,
                    thickness: t,
                },
                (t * 3.0).clamp(3.0, 6.0),
            )
        }
        UnderlineStyle::Dotted => {
            let t = geom
                .thickness
                .unwrap_or(QuadPattern::DEFAULT_DOTTED_THICKNESS);
            let p = geom
                .wavelength
                .unwrap_or(QuadPattern::DEFAULT_DOTTED_PERIOD);
            (
                QuadPattern::DottedUnderline {
                    period: p,
                    thickness: t,
                },
                (t * 1.5).clamp(2.0, 4.0),
            )
        }
        UnderlineStyle::Dashed => {
            let t = geom
                .thickness
                .unwrap_or(QuadPattern::DEFAULT_DASHED_THICKNESS);
            let p = geom
                .wavelength
                .unwrap_or(QuadPattern::DEFAULT_DASHED_PERIOD);
            (
                QuadPattern::DashedUnderline {
                    period: p,
                    thickness: t,
                },
                (t * 1.5).clamp(2.0, 4.0),
            )
        }
    };

    for vl_idx in start_vl..=end_vl.min(shaped.visual_lines.len().saturating_sub(1)) {
        let vl = &shaped.visual_lines[vl_idx];
        let x0 = if vl_idx == start_vl {
            start_x
        } else {
            shaped.slice_origin_x + vl.bounds.x
        };
        let x1 = if vl_idx == end_vl {
            end_x
        } else {
            shaped.slice_origin_x + vl.bounds.x + vl.bounds.width
        };
        let left = x0.min(x1);
        let width = (x1 - x0).abs();
        if width > 0.25 {
            let y = geom.line_top + vl.baseline + geom.underline_offset;
            out.push_underline_quad(
                Rect::new(geom.code_origin_x + left, y, width, band_h),
                geom.color,
                geom.opacity,
                pattern,
            );
        }
    }
}

fn evaluate_charset_before_input(
    policy: &BeforeInputPolicy,
    event: &EditorBeforeInputEvent<'_>,
) -> BeforeInputDecision {
    let BeforeInputPolicy::Charset {
        charset,
        mode,
        max_scalars,
    } = policy
    else {
        return BeforeInputDecision::Accept;
    };
    if event.data.is_empty() {
        return BeforeInputDecision::Accept;
    }
    let retained = event.doc_len_scalars.saturating_sub(event.replaced_scalars);
    let remaining_budget = max_scalars.map(|max| max.saturating_sub(retained));

    let char_ok = |ch: char| -> bool {
        match *charset {
            InputCharset::Any => true,
            InputCharset::AsciiDigits => ch.is_ascii_digit(),
            InputCharset::AsciiAlphanumeric => ch.is_ascii_alphanumeric(),
            InputCharset::Hex => ch.is_ascii_hexdigit(),
            InputCharset::Integer => ch.is_ascii_digit() || ch == '-',
            InputCharset::Decimal => ch.is_ascii_digit() || ch == '-' || ch == '.',
            InputCharset::NoWhitespace => !ch.is_whitespace(),
            InputCharset::Predicate(pred) => pred(ch),
            _ => true,
        }
    };

    let all_ok = event.data.chars().all(char_ok)
        && remaining_budget.is_none_or(|budget| event.inserted_scalars <= budget);
    if all_ok {
        return BeforeInputDecision::Accept;
    }
    match mode {
        FilterMode::Reject => BeforeInputDecision::Reject,
        FilterMode::Strip => {
            let mut stripped = String::with_capacity(event.data.len());
            let mut kept = 0usize;
            for ch in event.data.chars() {
                if remaining_budget.is_some_and(|budget| kept >= budget) {
                    break;
                }
                if char_ok(ch) {
                    stripped.push(ch);
                    kept += 1;
                }
            }
            if stripped.is_empty() {
                BeforeInputDecision::Reject
            } else {
                BeforeInputDecision::Replace(BeforeInputText::from(stripped))
            }
        }
        _ => BeforeInputDecision::Reject,
    }
}

#[inline]
fn decimal_digits(mut n: usize) -> usize {
    let mut digits = 1usize;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

#[inline]
fn format_usize_digits(mut n: usize, buf: &mut [u8; 20]) -> usize {
    if n == 0 {
        buf[0] = 0;
        return 1;
    }
    let mut len = 0usize;
    while n > 0 && len < buf.len() {
        buf[len] = (n % 10) as u8;
        n /= 10;
        len += 1;
    }
    buf[..len].reverse();
    len
}

#[inline]
fn leading_indent_columns(line: &str, tab_w: usize) -> usize {
    let mut cols = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += tab_w - (cols % tab_w),
            _ => break,
        }
    }
    cols
}

#[inline]
fn char_visual_columns(ch: char, col: usize, tab_w: usize) -> usize {
    if ch == '\t' {
        tab_w - (col % tab_w)
    } else if is_wide_cjk_or_emoji(ch) {
        2
    } else {
        1
    }
}

#[inline]
fn is_wide_cjk_or_emoji(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

fn word_bounds_in_str(line: &str, rel_byte: usize) -> Option<Range<usize>> {
    if line.is_empty() {
        return None;
    }
    let pos = line.floor_char_boundary(rel_byte.min(line.len()));
    let probe = if let Some(ch) = line.get(pos..).and_then(|s| s.chars().next())
        && is_word_char(ch)
    {
        pos
    } else if let Some((idx, ch)) = line.get(..pos).and_then(|s| s.char_indices().next_back())
        && is_word_char(ch)
    {
        idx
    } else {
        return None;
    };
    let start = line[..probe]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_word_char(c))
        .last()
        .map_or(probe, |(i, _)| i);
    let end = probe
        + line[probe..]
            .char_indices()
            .take_while(|&(_, c)| is_word_char(c))
            .last()
            .map_or(0, |(i, c)| i + c.len_utf8());
    (start < end).then_some(start..end)
}

#[inline]
fn rect_contains(rect: Rect, pos: [f32; 2]) -> bool {
    pos[0] >= rect.x
        && pos[0] < rect.x + rect.width
        && pos[1] >= rect.y
        && pos[1] < rect.y + rect.height
}

trait SaturatingSubF32 {
    fn saturating_sub_f32(self, rhs: f32) -> f32;
}

impl SaturatingSubF32 for f32 {
    #[inline]
    fn saturating_sub_f32(self, rhs: f32) -> f32 {
        (self - rhs).max(0.0)
    }
}
