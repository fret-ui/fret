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

mod ide;
mod inline_slices;
use crate::{
    BuiltInLanguage, CompletionSession, InlayHint, LineEnding, MapAssoc,
    ide_overlays::SnippetSession,
};
use std::{fmt, ops::Range, sync::Arc};

use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree, WakeDemand,
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::{PaintCache, PaintOverlay, PaintOverlayContext, extract_draw_list},
    text::{
        BeforeInputDecision, BeforeInputKind, BeforeInputPolicy, FilterMode, InputCharset,
        LineHeight, MarkDecoration, OverflowWrap, TextDirection, TextLayoutCache, TextStyle,
        WhiteSpace,
    },
};
use fret_render::{
    BorderWidths, ClipBox, ClipShape, Color, Corners, DrawCmd, DrawList, FontScope, GlyphRunSource,
    Icon, IconPath, IconStyle, PositionedGlyph, QuadPaint, QuadPattern, Rect,
};

use crate::{
    ActivePreedit, ChangeDesc, ChangeError, ChangeSet, DEFAULT_MAX_WINDOW_MATCHES, Decoration,
    EditorAffinity, EditorDocument, FoldRange, FretGrammar, GitDiffKind, GitDiffMarker,
    GrammarTokenizer, HighlightSpan, HighlightState, HighlightTokenKind, LanguageGrammar,
    MinimapConfig, MinimapInteraction, MinimapMetrics, MinimapPaintInput, MinimapRenderer,
    MinimapTheme, OverviewMarker, RangeSet, Rope, SearchQuery, SearchSession, SelectionRange,
    SelectionSet, StructuralFold, TextEdit, UnderlineStyle, ViewportConfig, VirtualLineViewport,
    WindowedA11yProjection, WindowedImeRequest, WindowedImeSnapshot, WindowedProjectionConfig,
    WindowedTextRun,
    grammar::{BracketMatchQuery, grammar_matching_bracket},
    projection::{compute_cluster_word_starts, detect_run_direction},
    selection::{
        is_word_char, next_grapheme_boundary_rope, prev_grapheme_boundary_rope,
        snap_grapheme_ceil_rope, snap_grapheme_floor_rope,
    },
};

const DEFAULT_MAX_CACHED_LINES: usize = 256;
const DEFAULT_HORIZONTAL_SLICE_THRESHOLD: usize = 2_048;
const MAX_SHAPED_WRAP_BYTES: usize = 16 * 1024;
const MAX_HORIZONTAL_SLICE_BYTES: usize = 8 * 1024;
const HORIZONTAL_SLICE_QUANTUM_COLS: usize = 64;
const MAX_COLUMN_SELECT_LINES: usize = 1_024;
const BRACKET_SEARCH_RADIUS: usize = 16 * 1024;
const SYNTAX_CHECKPOINT_STRIDE: usize = 256;
const MAX_INLINE_HIGHLIGHT_LINES: usize = 2_048;
const MAX_STRUCTURAL_FOLD_LINES: usize = 4_096;
const DEFAULT_MAX_PASTE_EXPANDED_BYTES: usize = 16 * 1024 * 1024;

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
    /// Maximum total expanded UTF-8 bytes allowed across all cursors in a single paste or insert.
    pub max_paste_expanded_bytes: usize,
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
            max_paste_expanded_bytes: DEFAULT_MAX_PASTE_EXPANDED_BYTES,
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
    /// Muted inline suggestion ink.
    pub ghost_text: Color,
    /// Background of a theme-aware inlay pill.
    pub inlay_fill: Color,
    /// Foreground of a theme-aware inlay pill.
    pub inlay_ink: Color,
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
            inlay_fill: Color::from_srgb8(44, 58, 82, 255),
            inlay_ink: Color::from_srgb8(170, 202, 253, 255),
            ghost_text: Color::from_srgb8(144, 158, 182, 185),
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
            inlay_fill: Color::from_srgb8(230, 237, 247, 255),
            inlay_ink: Color::from_srgb8(51, 65, 85, 255),
            ghost_text: Color::from_srgb8(80, 95, 120, 180),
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

/// A borrowed status row. Positions are one-based, character counts use Unicode scalars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EditorStatusSnapshot<'a> {
    /// Logical line of the primary head.
    pub line: usize,
    /// Logical column of the primary head.
    pub column: usize,
    /// Cursor and selection count.
    pub selection_count: usize,
    /// Total selected scalars across disjoint ranges.
    pub selected_chars: usize,
    /// Number of errors.
    pub error_count: usize,
    /// Number of warnings.
    pub warning_count: usize,
    /// In-memory encoding.
    pub encoding: &'static str,
    /// First line ending or preferred newline in a single-line file.
    pub eol: LineEnding,
    /// Active grammar identifier.
    pub language_id: &'static str,
    /// Formatted indentation width.
    pub indent_label: &'a str,
    /// Unsaved document edits.
    pub is_dirty: bool,
}

/// Interactive status bar actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EditorStatusCommand {
    /// Reveal a one-based logical line.
    GotoLine(usize),
    /// Convert existing line endings in a single undo step.
    SetEol(LineEnding),
    /// Install a built-in grammar.
    SetLanguage(BuiltInLanguage),
    /// Reveal the following diagnostic, wrapping at EOF.
    JumpNextDiagnostic,
    /// Reveal the preceding diagnostic, wrapping at BOF.
    JumpPrevDiagnostic,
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
    /// Half-open UTF-8 bytes of the shaped display slice, including virtual text.
    pub display_bytes: Range<usize>,
    // Raw preedit offset when this visual break falls within the splice.
    preedit_end: Option<usize>,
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

#[derive(Debug, Clone, Copy, PartialEq)]
enum SliceTarget {
    ViewportScroll,
    FocusX(f32),
    TargetByte(usize),
}

// Keep plain and preview variants in the same bounded LRU. Replaying a warmed caret
// path only changes the lookup key, without re-shaping or evicting the plain line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DisplayKey {
    #[default]
    Plain,
    Preedit(u64),
    Ghost(usize),
}
// Coordinates in a joined source omit the hidden selection. The two sides of
// its splice share a source byte but have different document endpoints.
struct LineSource {
    rope: Rope,
    line: usize,
    content: Range<usize>,
    doc_start: usize,
    cut: Range<usize>,
}

impl LineSource {
    fn source_rel(&self, raw: usize) -> usize {
        raw.min(self.cut.start) + raw.saturating_sub(self.cut.end)
    }

    fn document_rel(&self, rel: usize, after: bool) -> usize {
        if rel > self.cut.start || (after && rel == self.cut.start) {
            rel + self.cut.len()
        } else {
            rel
        }
    }

    fn document_byte(&self, byte: usize, after: bool) -> usize {
        self.doc_start + self.document_rel(byte - self.content.start, after)
    }
}

#[derive(Debug, Clone)]
struct InlineSpan {
    display: Range<usize>,
    anchor: usize,
    hint: Option<usize>,
}
#[derive(Debug, Clone, Copy)]
struct InlineBox {
    line: usize,
    left: f32,
    right: f32,
    anchor: usize,
    hint: Option<usize>,
}
#[derive(Debug, Clone, Copy)]
struct SlotAllocKey {
    line_index: usize,
    slice_start: usize,
    slice_end: usize,
    slice_origin_x: f32,
    slice_is_partial: bool,
    syntax_state_in: u64,
    style_epoch: u64,
    display_key: DisplayKey,
}

#[derive(Debug, Clone, Default)]
struct SyntaxCheckpoints {
    /// Outgoing lexical state after line `(k + 1) * SYNTAX_CHECKPOINT_STRIDE - 1`.
    states: Vec<u64>,
    /// Cached incoming lexical states for a hot contiguous block starting at `window_start`.
    window_start: usize,
    window_states: Vec<u64>,
    scratch_line: String,
}

impl SyntaxCheckpoints {
    fn clear(&mut self) {
        self.states.clear();
        self.window_states.clear();
        self.window_start = 0;
    }

    fn prewarm(&mut self, total_lines: usize) {
        let needed_cps = total_lines / SYNTAX_CHECKPOINT_STRIDE + 1;
        if self.states.capacity() < needed_cps {
            self.states
                .reserve(needed_cps.saturating_sub(self.states.len()));
        }
        let win_cap = SYNTAX_CHECKPOINT_STRIDE + 1;
        if self.window_states.capacity() < win_cap {
            self.window_states
                .reserve(win_cap.saturating_sub(self.window_states.len()));
        }
        if self.scratch_line.capacity() < 4096 {
            self.scratch_line
                .reserve(4096usize.saturating_sub(self.scratch_line.len()));
        }
    }

    fn invalidate_from(&mut self, earliest_line: usize) {
        let keep_cps = earliest_line / SYNTAX_CHECKPOINT_STRIDE;
        if self.states.len() > keep_cps {
            self.states.truncate(keep_cps);
        }
        if earliest_line <= self.window_start {
            self.window_states.clear();
            self.window_start = 0;
        } else {
            let keep_win = earliest_line - self.window_start;
            if self.window_states.len() > keep_win {
                self.window_states.truncate(keep_win);
            }
        }
    }

    fn advance_block_state(
        &mut self,
        rope: &Rope,
        grammar: &dyn LanguageGrammar,
        start_l: usize,
        end_l: usize,
        mut state: u64,
        mut record_incoming: Option<&mut Vec<u64>>,
    ) -> u64 {
        if start_l >= end_l {
            return state;
        }
        let start_byte = rope.line_start_byte(start_l).unwrap_or(0);
        let end_byte = if end_l < rope.line_count() {
            rope.line_start_byte(end_l).unwrap_or(rope.len_bytes())
        } else {
            rope.len_bytes()
        };
        self.scratch_line.clear();
        let mut line_idx = start_l;
        if let Ok(chunks) = rope.chunks_in(start_byte..end_byte) {
            for chunk in chunks {
                let mut rest = chunk;
                while !rest.is_empty() && line_idx < end_l {
                    if let Some(nl) = rest.find('\n') {
                        let seg = rest[..nl].strip_suffix('\r').unwrap_or(&rest[..nl]);
                        if self.scratch_line.len() + seg.len() <= 8 * 1024 {
                            self.scratch_line.push_str(seg);
                        }
                        if let Some(out) = record_incoming.as_deref_mut() {
                            out.push(state);
                        }
                        state = grammar.tokenize_line(&self.scratch_line, state, &mut |_| {});
                        self.scratch_line.clear();
                        line_idx += 1;
                        rest = &rest[(nl + 1)..];
                    } else {
                        if self.scratch_line.len() + rest.len() <= 8 * 1024 {
                            self.scratch_line.push_str(rest);
                        }
                        break;
                    }
                }
            }
        }
        if line_idx < end_l {
            if let Some(out) = record_incoming.as_deref_mut() {
                out.push(state);
            }
            let trimmed = self
                .scratch_line
                .strip_suffix('\r')
                .unwrap_or(&self.scratch_line);
            state = grammar.tokenize_line(trimmed, state, &mut |_| {});
            self.scratch_line.clear();
            line_idx += 1;
            while line_idx < end_l {
                if let Some(out) = record_incoming.as_deref_mut() {
                    out.push(state);
                }
                line_idx += 1;
            }
        }
        state
    }

    fn incoming_state(&mut self, rope: &Rope, grammar: &dyn LanguageGrammar, line: usize) -> u64 {
        if line == 0 || grammar.is_stateless() {
            return 0;
        }
        let total = rope.line_count();
        let target = line.min(total.saturating_sub(1));
        if target >= self.window_start && target < self.window_start + self.window_states.len() {
            return self.window_states[target - self.window_start];
        }

        let cp_idx = target / SYNTAX_CHECKPOINT_STRIDE;
        while self.states.len() < cp_idx {
            let block = self.states.len();
            let prev = if block == 0 {
                0
            } else {
                self.states[block - 1]
            };
            let start_l = block * SYNTAX_CHECKPOINT_STRIDE;
            let end_l = (start_l + SYNTAX_CHECKPOINT_STRIDE).min(total);
            let st = self.advance_block_state(rope, grammar, start_l, end_l, prev, None);
            self.states.push(st);
        }

        let base_line = cp_idx * SYNTAX_CHECKPOINT_STRIDE;
        let end_line = (base_line + SYNTAX_CHECKPOINT_STRIDE).min(total);
        let start_state = if cp_idx == 0 {
            0
        } else {
            self.states[cp_idx - 1]
        };
        self.window_start = base_line;
        let mut win = std::mem::take(&mut self.window_states);
        win.clear();
        let out_state = self.advance_block_state(
            rope,
            grammar,
            base_line,
            end_line,
            start_state,
            Some(&mut win),
        );
        self.window_states = win;
        if self.states.len() == cp_idx && end_line == base_line + SYNTAX_CHECKPOINT_STRIDE {
            self.states.push(out_state);
        }
        self.window_states
            .get(target.saturating_sub(self.window_start))
            .copied()
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Default)]
struct CachedShapedLine {
    pinned: bool,
    occupied: bool,
    line_index: usize,
    slice_start: usize,
    slice_end: usize,
    slice_origin_x: f32,
    slice_is_partial: bool,
    syntax_state_in: u64,
    style_epoch: u64,
    display_key: DisplayKey,
    last_used: u64,
    glyphs: Vec<PositionedGlyph>,
    runs: Vec<ShapedGlyphRun>,
    visual_lines: Vec<ShapedVisualLine>,
    stops: Vec<ShapedCaretStop>,
    inline_boxes: Vec<InlineBox>,
    preedit_stops: Vec<ShapedCaretStop>,
    preedit_visual_span: Option<(usize, f32, usize, f32)>,
    preedit_caret: Option<(usize, f32)>,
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
        self.inline_boxes.clear();
        self.preedit_stops.clear();
        self.preedit_visual_span = None;
        self.preedit_caret = None;
        self.total_height = 0.0;
        self.max_width = 0.0;
        self.estimated_full_width = 0.0;
    }

    fn preedit_x_and_line(&self, preedit_byte: usize, affinity: EditorAffinity) -> (usize, f32) {
        if self.preedit_stops.is_empty() {
            return (0, self.slice_origin_x);
        }
        let idx = self
            .preedit_stops
            .partition_point(|s| s.line_byte < preedit_byte)
            .min(self.preedit_stops.len() - 1);
        let stop = self.preedit_stops[idx];
        let (vl, x) = match affinity {
            EditorAffinity::Upstream => (stop.up_line, stop.up_x),
            EditorAffinity::Downstream => (stop.down_line, stop.down_x),
        };
        (
            vl.min(self.visual_lines.len().saturating_sub(1)),
            self.slice_origin_x + x,
        )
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

    fn inline_at(&self, line: usize, x: f32) -> Option<&InlineBox> {
        let x = x - self.slice_origin_x;
        self.inline_boxes
            .iter()
            .find(|b| b.line == line && b.left <= x && x < b.right)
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
        if let Some(fragment) = self.inline_at(visual_line, line_x) {
            return (fragment.anchor, EditorAffinity::Downstream, true);
        }
        let mut best_byte = vl.line_bytes.start;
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
    prepared: Vec<usize>,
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
        let table_len = ((cap + 1) * 2).next_power_of_two();
        Self {
            // One extra slot for geometry queries when the entire LRU is pinned.
            slots: vec![CachedShapedLine::default(); cap + 1],
            prepared: Vec::with_capacity(cap),
            index_table: vec![0; table_len],
            mask: table_len - 1,
            tick: 1,
            hits: 0,
            misses: 0,
        }
    }

    fn capacity(&self) -> usize {
        self.slots.len() - 1
    }

    fn release_frame(&mut self) {
        for idx in self.prepared.drain(..) {
            self.slots[idx].pinned = false;
        }
        if let Some(scratch) = self.slots.last_mut()
            && scratch.occupied
        {
            scratch.occupied = false;
            self.rebuild_index();
        }
    }

    fn pin(&mut self, idx: usize) {
        self.slots[idx].pinned = true;
        self.prepared.push(idx);
    }

    fn prepared_line(&self, order: usize, line: usize) -> Option<&CachedShapedLine> {
        let slot = &self.slots[*self.prepared.get(order)?];
        (slot.occupied && slot.pinned && slot.line_index == line).then_some(slot)
    }

    fn occupied_count(&self) -> usize {
        self.slots[..self.capacity()]
            .iter()
            .filter(|s| s.occupied)
            .count()
    }

    fn clear(&mut self) {
        self.release_frame();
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

    fn invalidate_lines(&mut self, lines: std::ops::RangeInclusive<usize>) {
        for slot in &mut self.slots {
            if lines.contains(&slot.line_index) {
                slot.occupied = false;
            }
        }
        self.rebuild_index();
    }

    fn lookup(
        &mut self,
        line_index: usize,
        slice: Range<usize>,
        syntax_state_in: u64,
        style_epoch: u64,
        display_key: DisplayKey,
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
                && slot.display_key == display_key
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

    fn lookup_any_slice_index(
        &self,
        line_index: usize,
        style_epoch: u64,
        display_key: DisplayKey,
    ) -> Option<usize> {
        let mut idx = Self::hash_line(line_index) & self.mask;
        let mut latest = None;
        loop {
            let raw = self.index_table[idx];
            if raw == 0 {
                return latest;
            }
            let slot_idx = (raw - 1) as usize;
            let slot = &self.slots[slot_idx];
            if slot.occupied
                && slot.line_index == line_index
                && slot.style_epoch == style_epoch
                && slot.display_key == display_key
                && latest.is_none_or(|i: usize| self.slots[i].last_used < slot.last_used)
            {
                latest = Some(slot_idx);
            }
            idx = (idx + 1) & self.mask;
        }
    }

    fn lookup_any_slice(
        &self,
        line_index: usize,
        style_epoch: u64,
        display_key: DisplayKey,
    ) -> Option<&CachedShapedLine> {
        self.lookup_any_slice_index(line_index, style_epoch, display_key)
            .map(|idx| &self.slots[idx])
    }

    fn allocate_slot_for(&mut self, key: SlotAllocKey) -> usize {
        self.misses = self.misses.saturating_add(1);
        self.tick = self.tick.saturating_add(1);

        // A prepared slice cannot be reused until the next frame. If every regular slot
        // is pinned, the final slot services geometry and accessibility probes.
        let mut target = None;
        let mut free_slot = None;
        let mut lru_slot = self.capacity();
        let mut lru_tick = u64::MAX;

        for (i, slot) in self.slots[..self.capacity()].iter().enumerate() {
            if slot.pinned {
                continue;
            }
            if slot.occupied
                && slot.line_index == key.line_index
                && slot.display_key == key.display_key
            {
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
        slot.line_index = key.line_index;
        slot.slice_start = key.slice_start;
        slot.slice_end = key.slice_end;
        slot.slice_origin_x = key.slice_origin_x;
        slot.slice_is_partial = key.slice_is_partial;
        slot.syntax_state_in = key.syntax_state_in;
        slot.style_epoch = key.style_epoch;
        slot.display_key = key.display_key;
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
    first_advance: f32,
    last_advance: f32,
    breaks: usize,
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
        anchor_doc_line: usize,
        anchor_visual_line: usize,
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
    highlight_active: bool,
    syntax_checkpoints: SyntaxCheckpoints,
    structural_folds: Vec<StructuralFold>,
    folds_doc_revision: u64,
    search: SearchSession,
    config: EditorSurfaceConfig,
    theme: EditorSurfaceTheme,
    before_input_policy: BeforeInputPolicy,
    before_input_hook: Option<Arc<EditorBeforeInputFn>>,

    scroll_x: f64,
    scroll_y: f64,
    max_content_width: f64,
    max_content_width_line: usize,
    surface_bounds: Rect,
    focused: bool,
    caret_blink_visible: bool,
    last_blink_ns: u64,
    primary_affinity: EditorAffinity,
    ime_preedit: Option<ActivePreedit>,
    ime_preedit_doc_revision: u64,
    ime_joined: Option<Rope>,
    ime_saved_folds: Option<crate::FoldMap>,
    composition_generation: u64,
    ime_preedit_epoch: u64,

    completion: Option<CompletionSession>,
    snippet: SnippetSession,
    hints: Vec<InlayHint>,
    ghost: String,
    saved: Rope,
    dirty: bool,
    preferred_eol: LineEnding,
    indent_label: String,
    diagnostic_counts: (usize, usize),
    diagnostics: RangeSet<Decoration>,
    overview_markers: Vec<OverviewMarker>,
    git_diffs: Vec<GitDiffMarker>,

    // Bounded Parley shaped-line LRU cache & pre-shaped gutter glyphs.
    shaped_cache: ShapedLineCache,
    prepared_overflow: Vec<CachedShapedLine>,
    prepared_font_scope: Option<FontScope>,
    style_epoch: u64,
    metrics_epoch: u64,
    last_font_scope: Option<FontScope>,
    last_wrap_width_bits: u32,
    mono_advance: f32,
    cjk_advance: f32,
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
    scratch_prefix_buf: String,
    scratch_display_buf: String,
    scratch_disp_to_line: Vec<usize>,
    scratch_line_to_disp: Vec<usize>,
    scratch_inline: Vec<InlineSpan>,
    inline_prefixes: Vec<inline_slices::MeasuredPrefix>,
    scratch_pre_disp_to_raw: Vec<usize>,
    scratch_spans: Vec<HighlightSpan>,
    scratch_dirty_lines: Vec<Range<usize>>,
    scratch_bracket_text: String,
    scratch_bracket_stack: Vec<(char, usize)>,
    scratch_move_tagged: Vec<(SelectionRange, bool)>,
    scratch_visible_line_runs: Vec<Range<usize>>,
    cached_bracket_key: Option<(u64, usize)>,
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
        // Avoid eagerly tokenizing 100k+ lines on construction; tokenize inline for moderate
        // files (<= 2048 lines) and use incremental lazy checkpoints above that threshold.
        let highlight_active = document.rope().line_count() <= MAX_INLINE_HIGHLIGHT_LINES;
        if highlight_active {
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
            completion: None,
            snippet: SnippetSession::default(),
            hints: Vec::new(),
            ghost: String::new(),
            saved: document.rope().clone(),
            dirty: false,
            preferred_eol: LineEnding::Lf,
            indent_label: format!("Spaces: {}", config.effective_tab_width()),
            diagnostic_counts: (0, 0),
            document,
            viewport,
            grammar,
            highlight,
            highlight_active,
            syntax_checkpoints: SyntaxCheckpoints::default(),
            structural_folds: Vec::new(),
            folds_doc_revision: 0,
            search: SearchSession::new(),
            config,
            theme,
            before_input_policy: BeforeInputPolicy::AllowAll,
            before_input_hook: None,
            scroll_x: 0.0,
            scroll_y: 0.0,
            max_content_width: 0.0,
            max_content_width_line: 0,
            surface_bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
            focused: true,
            caret_blink_visible: true,
            last_blink_ns: 0,
            primary_affinity: EditorAffinity::Downstream,
            ime_preedit: None,
            ime_preedit_doc_revision: 0,
            ime_joined: None,
            ime_saved_folds: None,
            composition_generation: 0,
            ime_preedit_epoch: 0,
            diagnostics: RangeSet::default(),
            overview_markers: Vec::new(),
            git_diffs: Vec::new(),
            shaped_cache: ShapedLineCache::new(max_cached),
            prepared_overflow: Vec::new(),
            prepared_font_scope: None,
            style_epoch: 1,
            metrics_epoch: 0,
            last_font_scope: None,
            last_wrap_width_bits: 0,
            mono_advance: 8.4,
            cjk_advance: 16.8,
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
            scratch_prefix_buf: String::with_capacity(256),
            scratch_display_buf: String::with_capacity(256),
            scratch_disp_to_line: Vec::new(),
            scratch_line_to_disp: Vec::new(),
            scratch_inline: Vec::new(),
            inline_prefixes: Vec::new(),
            scratch_pre_disp_to_raw: Vec::new(),
            scratch_spans: Vec::with_capacity(64),
            scratch_dirty_lines: Vec::with_capacity(16),
            scratch_bracket_text: String::with_capacity(1024),
            scratch_bracket_stack: Vec::with_capacity(64),
            scratch_move_tagged: Vec::with_capacity(16),
            scratch_visible_line_runs: Vec::with_capacity(32),
            cached_bracket_key: None,
            cached_bracket_pair: None,
            drag_mode: DragMode::None,
            last_pointer_pos: None,
            minimap_renderer: MinimapRenderer::new(),
            minimap_interaction: MinimapInteraction::new(),
            last_minimap_metrics: MinimapMetrics::default(),
        };
        if surface.document.rope().line_count() <= MAX_STRUCTURAL_FOLD_LINES {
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

    /// Sets the surface bounds in surface-local logical pixels, immediately invalidating stale
    /// soft-wrap geometry when the code viewport width changes and clamping scroll offsets.
    pub fn set_bounds(&mut self, bounds: Rect) {
        self.surface_bounds = bounds;
        if self.config.word_wrap {
            let wrap_bits = self.current_wrap_width().to_bits();
            if self.last_wrap_width_bits != wrap_bits {
                self.style_epoch = self.style_epoch.saturating_add(1);
                self.shaped_cache.clear();
                self.prepared_overflow.clear();
                self.viewport.extents_mut().clear_overrides();
                self.last_wrap_width_bits = wrap_bits;
                self.metrics_epoch = 0;
            }
        }
        self.clamp_scroll_to_extents();
    }

    /// Updates [`EditorSurfaceConfig`], invalidating cached shaped lines when typography or wrap
    /// inputs change and clamping `(scroll_x, scroll_y)` cleanly.
    pub fn set_config(&mut self, config: EditorSurfaceConfig) {
        self.indent_label = format!("Spaces: {}", config.effective_tab_width());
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
        self.viewport.set_overscan_lines(config.overscan_lines);
        if !config.highlight_matching_brackets {
            self.cached_bracket_pair = None;
            self.cached_bracket_key = None;
        }
        self.config = config;
        if cache_resized {
            self.shaped_cache = ShapedLineCache::new(self.config.max_cached_lines);
        }
        if typography_changed {
            self.viewport.set_default_line_height(
                self.config.effective_font_size() * self.config.effective_line_height_mult(),
            );
            self.style_epoch = self.style_epoch.saturating_add(1);
            self.metrics_epoch = 0;
            self.shaped_cache.clear();
            self.prepared_overflow.clear();
            self.viewport.extents_mut().clear_overrides();
            self.max_content_width = 0.0;
            self.max_content_width_line = 0;
        }
        self.clamp_scroll_to_extents();
    }

    /// Updates [`EditorSurfaceTheme`], invalidating cached shaped glyph colors if syntax colors
    /// changed.
    pub fn set_theme(&mut self, theme: EditorSurfaceTheme) {
        if self.theme != theme {
            self.theme = theme;
            self.style_epoch = self.style_epoch.saturating_add(1);
            self.shaped_cache.clear();
            self.prepared_overflow.clear();
        }
    }

    /// Swaps the active pluggable [`LanguageGrammar`] and invalidates cached syntax state.
    pub fn set_grammar(&mut self, grammar: Box<dyn LanguageGrammar>) {
        self.completion = None;
        self.set_ghost_text("");
        self.grammar = grammar;
        self.highlight = HighlightState::default();
        self.syntax_checkpoints.clear();
        self.highlight_active = self.document.rope().line_count() <= MAX_INLINE_HIGHLIGHT_LINES;
        if self.highlight_active {
            let tokenizer = GrammarTokenizer::new(&*self.grammar);
            let theme = self.theme;
            self.highlight
                .rebuild(self.document.rope(), &tokenizer, |k| {
                    theme.syntax_decoration(k)
                });
        }
        self.structural_folds.clear();
        self.folds_doc_revision = 0;
        if self.document.rope().line_count() <= MAX_STRUCTURAL_FOLD_LINES {
            self.refresh_structural_folds();
        }
        self.style_epoch = self.style_epoch.saturating_add(1);
        self.shaped_cache.clear();
        self.prepared_overflow.clear();
        self.cached_bracket_key = None;
    }

    /// Installs a [`BeforeInputPolicy`] (evaluated on user text mutations and IME commits, never
    /// interrupting active IME preedit composition).
    ///
    /// Note: [`BeforeInputPolicy::Custom`] carries an opaque `fret-core`-private hook and fails
    /// closed on [`EditorViewportSurface`]; install custom closures via
    /// [`Self::set_before_input_hook`] instead.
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

    /// Explicit overview markers supply severity counts. Without markers, wavy and
    /// dotted/dashed underlines count as errors and warnings respectively.
    /// Installs diagnostic underline decorations (`RangeSet<Decoration>`) and optional overview
    /// ruler summaries.
    pub fn set_diagnostics(
        &mut self,
        decorations: RangeSet<Decoration>,
        overview_markers: Vec<OverviewMarker>,
    ) {
        self.diagnostics = decorations;
        self.overview_markers = overview_markers;
        self.overview_markers.sort_by_key(|marker| marker.line);
        self.refresh_diagnostics();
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

    /// Refreshes structural fold candidates using [`LanguageGrammar::extract_structural_folds_with_state`].
    pub fn refresh_structural_folds(&mut self) {
        let total = self.document.rope().line_count();
        self.structural_folds =
            self.grammar
                .extract_structural_folds_with_state(self.document.rope(), 0..total, 0);
        self.folds_doc_revision = self.document.revision();
    }

    /// Toggles the fold starting at `header_line`, applying reading-anchor scroll compensation,
    /// restoring cached soft-wrap heights for newly unfolded lines, and clamping scroll bounds.
    pub fn toggle_fold_at(&mut self, header_line: usize) -> bool {
        self.cancel_preedit();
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
            self.restore_cached_unfolded_heights();
            self.clamp_scroll_to_extents();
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
            self.restore_cached_unfolded_heights();
            self.clamp_scroll_to_extents();
            return true;
        }
        false
    }

    /// Installs or removes an explicit fold range on the viewport, restoring cached wrapped
    /// heights on unfold and clamping scroll bounds.
    pub fn toggle_fold_range(&mut self, range: FoldRange) {
        self.cancel_preedit();
        let delta = self
            .viewport
            .update_folds_anchored(|f| f.toggle_fold(range));
        self.scroll_y = (self.scroll_y + delta).max(0.0);
        self.restore_cached_unfolded_heights();
        self.clamp_scroll_to_extents();
    }

    fn restore_cached_unfolded_heights(&mut self) {
        let total_lines = self.document.rope().line_count();
        for i in 0..self.shaped_cache.slots.len() {
            let (occupied, doc_line, style_epoch, display_key, total_h) = {
                let s = &self.shaped_cache.slots[i];
                (
                    s.occupied,
                    s.line_index,
                    s.style_epoch,
                    s.display_key,
                    s.total_height,
                )
            };
            if occupied
                && doc_line < total_lines
                && style_epoch == self.style_epoch
                && display_key == self.line_display_key(doc_line)
                && total_h > 0.0
                && !self.viewport.folds().is_line_hidden(doc_line)
            {
                let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
                let cur_h = self.viewport.extents().line_height(vis_row);
                if (total_h - cur_h).abs() > 0.25 {
                    let delta = self.viewport.set_line_height_anchored(vis_row, total_h);
                    self.scroll_y = (self.scroll_y + delta).max(0.0);
                }
            }
        }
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
            .lookup_any_slice(doc_line, self.style_epoch, self.line_display_key(doc_line))
            .map(|slot| slot.slice_start..slot.slice_end)
    }

    /// Sets focus state; losing focus cancels active drag/minimap scrub and active IME preedit,
    /// and parks caret blinking (`WakeDemand::Parked`).
    pub fn set_focused(&mut self, focused: bool, now_ns: u64) {
        self.focused = focused;
        self.caret_blink_visible = focused;
        self.last_blink_ns = now_ns;
        if !focused {
            self.drag_mode = DragMode::None;
            self.minimap_interaction.pointer_up();
            self.last_pointer_pos = None;
            self.cancel_preedit();
        }
    }

    /// Returns whether this editor surface currently owns keyboard focus.
    #[inline]
    #[must_use]
    pub const fn is_focused(&self) -> bool {
        self.focused
    }

    /// Advances caret blink phase using caller-injected monotonic time `now_ns` (never reads an
    /// ambient OS clock), advancing by exact integer intervals to prevent cumulative phase drift.
    /// Returns `true` when caret visibility toggled.
    pub fn tick_blink(&mut self, now_ns: u64) -> bool {
        if !self.focused || self.config.caret_blink_interval_ms == 0 {
            let target = self.focused;
            let changed = self.caret_blink_visible != target;
            self.caret_blink_visible = target;
            return changed;
        }
        let interval_ns = u64::from(self.config.caret_blink_interval_ms).saturating_mul(1_000_000);
        let elapsed = now_ns.saturating_sub(self.last_blink_ns);
        let steps = elapsed / interval_ns;
        if steps > 0 {
            self.last_blink_ns = self
                .last_blink_ns
                .saturating_add(steps.saturating_mul(interval_ns));
            if steps % 2 == 1 {
                self.caret_blink_visible = !self.caret_blink_visible;
                return true;
            }
        }
        false
    }

    /// Reports the exact [`WakeDemand`] needed by the host scheduler:
    /// - [`WakeDemand::ContinuousFrame`] during active drag edge-scrolling when the dragged edge
    ///   still has remaining scroll travel;
    /// - [`WakeDemand::OneShotDeadline`] for active caret blinking while focused;
    /// - [`WakeDemand::Parked`] whenever idle or unfocused.
    #[must_use]
    pub fn wake_demand(&self, now_ns: u64) -> WakeDemand {
        if self.drag_mode != DragMode::None
            && self.drag_mode != DragMode::Minimap
            && let Some(pos) = self.last_pointer_pos
        {
            let regions = self.layout_regions();
            let (max_x, max_y) = self.scroll_limits(&regions);
            let can_scroll_up = pos[1] < regions.code_rect.y && self.scroll_y > 0.0;
            let can_scroll_down = pos[1] > regions.code_rect.y + regions.code_rect.height
                && self.scroll_y + 0.5 < max_y;
            let can_scroll_left =
                !self.config.word_wrap && pos[0] < regions.code_rect.x && self.scroll_x > 0.0;
            let can_scroll_right = !self.config.word_wrap
                && pos[0] > regions.code_rect.x + regions.code_rect.width
                && self.scroll_x + 0.5 < max_x;
            if can_scroll_up || can_scroll_down || can_scroll_left || can_scroll_right {
                return WakeDemand::ContinuousFrame;
            }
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

    /// Pre-warms reusable slot, search, minimap, syntax checkpoint, multi-cursor scratch, and
    /// shaped-line caches for `bounds` so steady-state scroll (even with active search), multi-
    /// cursor movement (even 5+ cursors), blink, and minimap redraws incur `0 B` heap allocations.
    pub fn prewarm(&mut self, bounds: Rect, text_cache: &mut TextLayoutCache, out: &mut DrawList) {
        self.surface_bounds = bounds;
        self.ensure_font_metrics(text_cache);
        let max_vis = ((bounds.height / self.default_line_height.max(1.0)).ceil() as usize)
            .saturating_add(self.config.overscan_lines * 2 + 16);
        self.viewport.prewarm(max_vis, 256, 512);
        self.search.prewarm(512, 512);
        self.minimap_renderer.prewarm(512);
        self.syntax_checkpoints
            .prewarm(self.document.rope().line_count());
        if self.scratch_move_tagged.capacity() < 64 {
            self.scratch_move_tagged
                .reserve(64usize.saturating_sub(self.scratch_move_tagged.len()));
        }
        if self.scratch_visible_line_runs.capacity() < 64 {
            self.scratch_visible_line_runs
                .reserve(64usize.saturating_sub(self.scratch_visible_line_runs.len()));
        }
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

    #[inline]
    fn current_wrap_width(&self) -> f32 {
        if self.config.word_wrap {
            let regions = self.layout_regions();
            (regions.code_rect.width
                - self.config.code_padding_left
                - self.config.code_padding_right)
                .max(32.0)
        } else {
            0.0
        }
    }

    fn scroll_limits(&self, regions: &EditorLayoutRegions) -> (f64, f64) {
        let max_x = if self.config.word_wrap {
            0.0
        } else {
            let code_w = f64::from(regions.code_rect.width.max(0.0));
            let content_w = if self.shaped_cache.occupied_count() > 0 {
                self.max_content_width
            } else {
                (self.document.rope().len_bytes() as f64) * f64::from(self.mono_advance.max(4.0))
            };
            let pad = f64::from(self.config.code_padding_left + self.config.code_padding_right);
            (content_w + pad - code_w).max(0.0)
        };
        let total_vis = self
            .viewport
            .folds()
            .visible_line_count(self.document.rope().line_count());
        let total_h = self.viewport.extents().total_height(total_vis);
        let max_y = (total_h - f64::from(regions.code_rect.height.max(0.0))).max(0.0);
        (max_x, max_y)
    }

    fn clamp_scroll_to_extents(&mut self) {
        let regions = self.layout_regions();
        let (max_x, max_y) = self.scroll_limits(&regions);
        self.scroll_x = if self.config.word_wrap || !self.scroll_x.is_finite() {
            0.0
        } else {
            self.scroll_x.clamp(0.0, max_x)
        };
        self.scroll_y = if self.scroll_y.is_finite() {
            self.scroll_y.clamp(0.0, max_y)
        } else {
            0.0
        };
    }

    fn recompute_max_content_width(&mut self) {
        let mut best_w = 0.0f64;
        let mut best_line = 0usize;
        for slot in &self.shaped_cache.slots {
            if slot.occupied && slot.style_epoch == self.style_epoch {
                let w = f64::from(slot.estimated_full_width);
                if w > best_w {
                    best_w = w;
                    best_line = slot.line_index;
                }
            }
        }
        self.max_content_width = best_w;
        self.max_content_width_line = best_line;
    }

    /// Sets vertical and horizontal scroll offsets, clamping cleanly to valid bounds (`scroll_x`
    /// is always `0.0` when `word_wrap` is enabled).
    pub fn set_scroll(&mut self, scroll_x: f64, scroll_y: f64) {
        self.scroll_x = if scroll_x.is_finite() {
            scroll_x.max(0.0)
        } else {
            0.0
        };
        self.scroll_y = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        self.clamp_scroll_to_extents();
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
        self.cancel_preedit();
        self.completion = None;
        self.snippet = SnippetSession::default();
        let rope_ref = self.document.rope().clone();
        let delta = self.viewport.update_folds_anchored(|folds| {
            folds.unfold_containing(&rope_ref, from);
            folds.unfold_containing(&rope_ref, to);
        });
        self.scroll_y = (self.scroll_y + delta).max(0.0);
        self.restore_cached_unfolded_heights();
        self.clamp_scroll_to_extents();
        self.document
            .set_selection(SelectionSet::single(SelectionRange::new(from, to)));
        self.ensure_primary_caret_visible(text_cache);
    }

    // ------------------------------------------------------------------------
    // Unified Parley Shaping & Font Metrics
    // ------------------------------------------------------------------------

    fn ensure_font_metrics(&mut self, text_cache: &mut TextLayoutCache) {
        let font_scope = text_cache.font_scope();
        let wrap_w = self.current_wrap_width();
        let wrap_bits = wrap_w.to_bits();
        if self.metrics_epoch == self.style_epoch
            && self.last_font_scope == Some(font_scope)
            && self.last_wrap_width_bits == wrap_bits
        {
            return;
        }
        if self.last_font_scope != Some(font_scope) || self.last_wrap_width_bits != wrap_bits {
            self.style_epoch = self.style_epoch.saturating_add(1);
            self.shaped_cache.clear();
            self.prepared_overflow.clear();
            self.max_content_width = 0.0;
            self.max_content_width_line = 0;
            if self.last_wrap_width_bits != wrap_bits {
                self.viewport.extents_mut().clear_overrides();
            }
        }
        self.inline_prefixes.clear();
        self.last_font_scope = Some(font_scope);
        self.last_wrap_width_bits = wrap_bits;
        self.metrics_epoch = self.style_epoch;

        let font_size = self.config.effective_font_size();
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
        let mut cjk_piece = CachedGlyphPiece::default();
        self.shape_single_piece("中", false, text_cache, &mut cjk_piece, None);
        self.cjk_advance = if cjk_piece.advance.is_finite() && cjk_piece.advance > 1.0 {
            cjk_piece.advance
        } else {
            self.mono_advance * 2.0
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
        out.first_advance = 0.;
        out.last_advance = 0.;
        out.breaks = 0;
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
                    if up.line_index() == 0 {
                        out.first_advance = out.first_advance.max(up.caret().x);
                    }
                    out.breaks = up.line_index();
                    out.last_advance = up.caret().x;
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

    #[inline]
    fn line_display_key(&self, doc_line: usize) -> DisplayKey {
        if let Some(pre) = &self.ime_preedit
            && self.ime_preedit_doc_revision == self.document.revision()
            && self.document.rope().byte_to_line(pre.anchor_byte) == doc_line
        {
            DisplayKey::Preedit(self.ime_preedit_epoch)
        } else if self.ghost_text().is_some()
            && self.rope().byte_to_line(self.selection().primary().head) == doc_line
        {
            DisplayKey::Ghost(self.selection().primary().head)
        } else {
            DisplayKey::Plain
        }
    }

    fn incoming_syntax_state(&mut self, doc_line: usize) -> u64 {
        if doc_line == 0 {
            return 0;
        }
        if self.highlight_active {
            self.highlight.incoming_fingerprint(doc_line)
        } else {
            self.syntax_checkpoints
                .incoming_state(self.document.rope(), &*self.grammar, doc_line)
        }
    }

    fn sync_line_extent_height(&mut self, doc_line: usize, total_h: f32) {
        if total_h <= 0.0 || self.viewport.folds().is_line_hidden(doc_line) {
            return;
        }
        let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
        let cur_h = self.viewport.extents().line_height(vis_row);
        if (total_h - cur_h).abs() > 0.25 {
            let delta = self.viewport.set_line_height_anchored(vis_row, total_h);
            self.scroll_y = (self.scroll_y + delta).max(0.0);
            self.clamp_scroll_to_extents();
        }
    }

    fn record_line_width(&mut self, doc_line: usize, full_width: f32) {
        let w = f64::from(full_width);
        if w >= self.max_content_width {
            self.max_content_width = w;
            self.max_content_width_line = doc_line;
        } else if doc_line == self.max_content_width_line {
            self.recompute_max_content_width();
        }
    }

    fn line_source(&self, doc_line: usize, key: DisplayKey) -> LineSource {
        let content = self.rope().line_content_range(doc_line).unwrap_or_default();
        let doc_start = content.start;
        if matches!(key, DisplayKey::Preedit(_))
            && let (Some(joined), Some(pre)) = (&self.ime_joined, &self.ime_preedit)
        {
            let range = pre.replace_range();
            return LineSource {
                rope: joined.clone(),
                line: 0,
                content: 0..joined.len_bytes(),
                doc_start,
                cut: range.start - doc_start..range.end - doc_start,
            };
        }
        LineSource {
            rope: self.rope().clone(),
            line: doc_line,
            content,
            doc_start,
            cut: 0..0,
        }
    }

    /// Streams `Rope` chunks directly (never materializing an ultra-long 50k+ line into a full
    /// `String`!) to choose a bounded horizontal/wrap slice, exact pre-slice column & visual
    /// `origin_x` (accounting for tabs, CJK, and zero-width marks/ZWJ), and copies ONLY the
    /// bounded slice into `self.scratch_line_buf`.
    fn read_bounded_line_slice(
        &mut self,
        source: &LineSource,
        display_key: DisplayKey,
        target: SliceTarget,
        code_width: f32,
        text_cache: &mut TextLayoutCache,
    ) -> (Range<usize>, f32, usize, bool, f32, usize) {
        let rope = &source.rope;
        let source_line = source.line;
        let content_range = &source.content;
        let content_len = content_range.end - content_range.start;
        let tab_w = self.config.effective_tab_width();
        let adv = self.mono_advance.max(4.0);
        let cjk_adv = self.cjk_advance.max(adv);
        let threshold = if self.config.word_wrap {
            MAX_SHAPED_WRAP_BYTES
        } else {
            self.config.horizontal_slice_threshold_bytes
        };

        if content_len <= threshold {
            let _ = rope.write_line_to(source_line, false, &mut self.scratch_line_buf);
            let est_w = (content_len as f32) * adv;
            return (0..content_len, 0.0, 0, false, est_w, 0);
        }

        let slice_cap = if self.config.word_wrap {
            MAX_SHAPED_WRAP_BYTES
        } else {
            MAX_HORIZONTAL_SLICE_BYTES
        };
        let margin = self.config.horizontal_slice_margin_px.max(code_width * 0.5);
        let quantum_px = (HORIZONTAL_SLICE_QUANTUM_COLS as f32) * adv;

        // A committed line and its composition preview must use the same metrics.
        // A column estimate cannot reproduce shaped tabs and fallback glyph advances.
        if !self.config.word_wrap {
            let prefix = self.measured_prefix(source, target, display_key, code_width, text_cache);
            let start = prefix.byte;
            let visible_bytes = (((code_width + margin * 2. + quantum_px) / adv).ceil() as usize)
                .saturating_mul(4)
                .max(512)
                .min(slice_cap);
            let end = snap_grapheme_ceil_rope(rope, (start + visible_bytes).min(content_range.end))
                .min(content_range.end);
            self.scratch_line_buf.clear();
            if let Ok(slice) = rope.slice(start..end) {
                slice.append_to(&mut self.scratch_line_buf);
            }
            let width = prefix
                .max_width
                .max(prefix.x + (content_range.end - start) as f32 * adv);
            return (
                start - content_range.start..end - content_range.start,
                prefix.x,
                prefix.column,
                true,
                width,
                prefix.rows,
            );
        }
        let (slice_start, slice_end) = match target {
            SliceTarget::TargetByte(target_rel) => {
                let clamped_abs = content_range.start + target_rel.min(content_len);
                let snapped_abs = snap_grapheme_floor_rope(rope, clamped_abs);
                let target_snapped = snapped_abs.saturating_sub(content_range.start);
                let half = (slice_cap / 2).max(512);
                let raw_start = target_snapped.saturating_sub(half);
                let raw_end = target_snapped.saturating_add(half).min(content_len);
                let s = snap_grapheme_floor_rope(rope, content_range.start + raw_start)
                    .saturating_sub(content_range.start);
                let e = snap_grapheme_ceil_rope(rope, content_range.start + raw_end)
                    .min(content_range.end)
                    .saturating_sub(content_range.start)
                    .max(s);
                (s, e)
            }
            SliceTarget::ViewportScroll | SliceTarget::FocusX(_) => {
                let center_start_x = match target {
                    SliceTarget::FocusX(fx) => (fx - code_width * 0.5).max(0.0),
                    SliceTarget::ViewportScroll | SliceTarget::TargetByte(_) => {
                        self.scroll_x as f32
                    }
                };
                let raw_min_x = (center_start_x - margin).max(0.0);
                let target_min_x = (raw_min_x / quantum_px).floor() * quantum_px;
                let target_max_x = target_min_x + code_width + margin * 2.0 + quantum_px;

                let mut byte_off = 0usize;
                let mut col = 0usize;
                let mut x = 0.0f32;
                let mut found_start = target_min_x <= 0.0;
                let mut raw_start = 0usize;
                let mut raw_end = content_len;

                if let Ok(chunks) = rope.chunks_in(content_range.clone()) {
                    for chunk in chunks {
                        for (ci, ch) in chunk.char_indices() {
                            let abs_rel = byte_off + ci;
                            if !found_start && x >= target_min_x {
                                raw_start = abs_rel;
                                found_start = true;
                            }
                            if found_start
                                && (x >= target_max_x
                                    || abs_rel.saturating_sub(raw_start) >= slice_cap)
                            {
                                raw_end = abs_rel;
                                break;
                            }
                            let (step_cols, step_px) =
                                char_visual_metrics(ch, col, tab_w, adv, cjk_adv);
                            col += step_cols;
                            x += step_px;
                        }
                        if raw_end < content_len {
                            break;
                        }
                        byte_off += chunk.len();
                    }
                }

                if !found_start {
                    let tail_raw = content_len.saturating_sub(1024);
                    let s = snap_grapheme_floor_rope(rope, content_range.start + tail_raw)
                        .saturating_sub(content_range.start);
                    (s, content_len)
                } else {
                    let s = snap_grapheme_floor_rope(rope, content_range.start + raw_start)
                        .saturating_sub(content_range.start);
                    let e = snap_grapheme_ceil_rope(rope, content_range.start + raw_end)
                        .min(content_range.end)
                        .saturating_sub(content_range.start)
                        .max(s);
                    (s, e)
                }
            }
        };

        // Compute exact `(slice_start_col, slice_origin_x)` by streaming `0..slice_start` after
        // boundary snapping so tab stops and CJK/emoji widths align seamlessly.
        let mut slice_start_col = 0usize;
        let mut slice_origin_x = 0.0f32;
        if slice_start > 0
            && let Ok(chunks) =
                rope.chunks_in(content_range.start..(content_range.start + slice_start))
        {
            for chunk in chunks {
                for ch in chunk.chars() {
                    let (step_cols, step_px) =
                        char_visual_metrics(ch, slice_start_col, tab_w, adv, cjk_adv);
                    slice_start_col += step_cols;
                    slice_origin_x += step_px;
                }
            }
        }

        // Copy ONLY the bounded slice `[slice_start..slice_end)` into `scratch_line_buf`!
        self.scratch_line_buf.clear();
        if let Ok(slice) =
            rope.slice((content_range.start + slice_start)..(content_range.start + slice_end))
        {
            slice.append_to(&mut self.scratch_line_buf);
        }

        let avg_px_per_byte = if slice_start > 0 {
            (slice_origin_x / slice_start as f32).clamp(adv * 0.25, cjk_adv)
        } else {
            adv
        };
        let est_full_width = (content_len as f32 * avg_px_per_byte).max(slice_origin_x);
        (
            slice_start..slice_end,
            slice_origin_x,
            slice_start_col,
            true,
            est_full_width,
            0,
        )
    }

    fn ensure_line_shaped(
        &mut self,
        doc_line: usize,
        target: SliceTarget,
        text_cache: &mut TextLayoutCache,
    ) -> usize {
        self.ensure_font_metrics(text_cache);
        let regions = self.layout_regions();
        let code_width = (regions.code_rect.width
            - self.config.code_padding_left
            - self.config.code_padding_right)
            .max(32.0);
        let syntax_state_in = self.incoming_syntax_state(doc_line);
        let style_epoch = self.style_epoch;
        let display_key = self.line_display_key(doc_line);

        // Fast zero-alloc path: check if an un-sliced cache entry is already warm.
        let source = self.line_source(doc_line, display_key);
        let replaced = &source.cut;
        let content_len = source.content.len() + replaced.len();
        let target = match target {
            SliceTarget::TargetByte(rel) => SliceTarget::TargetByte(source.source_rel(rel)),
            other => other,
        };
        let threshold = if self.config.word_wrap {
            MAX_SHAPED_WRAP_BYTES
        } else {
            self.config.horizontal_slice_threshold_bytes
        };
        if content_len <= threshold
            && let Some(slot_idx) = self.shaped_cache.lookup(
                doc_line,
                0..content_len,
                syntax_state_in,
                style_epoch,
                display_key,
            )
        {
            let h = self.shaped_cache.slots[slot_idx].total_height;
            self.sync_line_extent_height(doc_line, h);
            return slot_idx;
        }

        let (
            slice_range,
            slice_origin_x,
            slice_start_col,
            slice_is_partial,
            est_full_w,
            prefix_rows,
        ) = self.read_bounded_line_slice(&source, display_key, target, code_width, text_cache);

        // The scratch string omits the replacement. Cache keys and caret stops stay in
        // coordinates of the original document, including the suffix of the last line.
        let source_slice_start = slice_range.start;
        let slice_range = source.document_rel(slice_range.start, false)
            ..source.document_rel(slice_range.end, true);
        if let Some(slot_idx) = self.shaped_cache.lookup(
            doc_line,
            slice_range.clone(),
            syntax_state_in,
            style_epoch,
            display_key,
        ) {
            let h = self.shaped_cache.slots[slot_idx].total_height;
            self.sync_line_extent_height(doc_line, h);
            return slot_idx;
        }

        let slot_idx = self.shaped_cache.allocate_slot_for(SlotAllocKey {
            line_index: doc_line,
            slice_start: slice_range.start,
            slice_end: slice_range.end,
            slice_origin_x,
            slice_is_partial,
            syntax_state_in,
            style_epoch,
            display_key,
        });

        // Check if active IME preedit is anchored inside this slice.
        let preedit_splice: Option<(usize, Range<usize>)> =
            if matches!(display_key, DisplayKey::Preedit(_))
                && let Some(pre) = &self.ime_preedit
                && pre.anchor_byte >= source.doc_start + slice_range.start
                && pre.anchor_byte <= source.doc_start + slice_range.end
            {
                let rel_in_slice = pre.anchor_byte - (source.doc_start + slice_range.start);
                Some((rel_in_slice, pre.cursor_utf8.clone()))
            } else {
                None
            };

        let abs_start = source.doc_start + slice_range.start;
        let abs_end = source.doc_start + slice_range.end;
        let first_hint = self.hints.partition_point(|h| h.anchor < abs_start);
        let last_hint = self.hints.partition_point(|h| h.anchor <= abs_end);
        let ghost_at = match display_key {
            DisplayKey::Ghost(at) if (abs_start..=abs_end).contains(&at) => Some(at - abs_start),
            _ => None,
        };
        let has_inline = first_hint < last_hint || ghost_at.is_some();
        if self.scratch_line_buf.is_empty() && preedit_splice.is_none() && !has_inline {
            let lh = self.default_line_height;
            let bl = self.default_baseline;
            let slot = &mut self.shaped_cache.slots[slot_idx];
            slot.visual_lines.push(ShapedVisualLine {
                visual_index: 0,
                line_bytes: slice_range.start..slice_range.start,
                display_bytes: 0..0,
                preedit_end: None,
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
            self.sync_line_extent_height(doc_line, lh);
            return slot_idx;
        }

        // Build display text (expanding tabs from `slice_start_col` and splicing active IME
        // preedit if anchored in this slice) while maintaining exact byte mappings.
        let tab_w = self.config.effective_tab_width();
        let needs_map = prefix_rows > 0
            || has_inline
            || preedit_splice.is_some()
            || self.scratch_line_buf.contains('\t');
        self.scratch_display_buf.clear();
        self.scratch_disp_to_line.clear();
        self.scratch_line_to_disp.clear();
        self.scratch_pre_disp_to_raw.clear();
        self.scratch_inline.clear();
        let mut pre_disp_range = None;
        let mut pre_anchor_rel_in_slice = usize::MAX;
        let mut pre_cursor_end_raw = 0;
        if let Some((rel, cur)) = preedit_splice {
            pre_anchor_rel_in_slice = rel;
            pre_cursor_end_raw = cur.end;
        }
        if needs_map {
            let len = self.scratch_line_buf.len();
            self.scratch_line_to_disp.resize(len + 1, 0);
            let mut hint = first_hint;
            let mut col = slice_start_col;
            let buf = &mut self.scratch_display_buf;
            let map = &mut self.scratch_disp_to_line;
            // Preserve the line boxes of omitted hard breaks without inserting document stops.
            buf.extend(std::iter::repeat_n('\n', prefix_rows));
            map.resize(prefix_rows, usize::MAX);
            // Include the final boundary for empty lines and trailing hints. Virtual bytes
            // collapse onto one document stop, including expanded tabs and hard breaks.
            for (rel, ch) in self.scratch_line_buf.char_indices().chain([(len, '\0')]) {
                let anchor = source.document_rel(source_slice_start + rel, true);
                let abs = source.doc_start + anchor;
                while hint < last_hint && self.hints[hint].anchor < abs {
                    hint += 1;
                }
                // Insertion follows hints at the caret. For a replacement, hints
                // at the far edge belong to the surviving suffix instead.
                let mut append_hints = |buf: &mut String, map: &mut Vec<usize>| {
                    while hint < last_hint && self.hints[hint].anchor == abs {
                        let start = buf.len();
                        append_pill(buf, &self.hints[hint]);
                        map.resize(buf.len(), anchor);
                        self.scratch_inline.push(InlineSpan {
                            display: start..buf.len(),
                            anchor,
                            hint: Some(hint),
                        });
                        hint += 1;
                    }
                };
                if replaced.is_empty() {
                    append_hints(buf, map);
                }
                if rel == pre_anchor_rel_in_slice
                    && let Some(pre) = &self.ime_preedit
                {
                    let start = buf.len();
                    let visible = pre.display_range(self.document.rope());
                    for (offset, c) in pre.text[visible.clone()].char_indices() {
                        let raw = visible.start + offset;
                        append_display(buf, c, &mut col, tab_w);
                        self.scratch_pre_disp_to_raw.resize(buf.len() - start, raw);
                    }
                    self.scratch_pre_disp_to_raw.push(visible.end);
                    map.resize(buf.len(), usize::MAX);
                    pre_disp_range = Some(start..buf.len());
                }
                if !replaced.is_empty() {
                    append_hints(buf, map);
                }
                if ghost_at == Some(rel) {
                    let start = buf.len();
                    for c in self.ghost.chars() {
                        append_display(buf, c, &mut col, tab_w);
                    }
                    map.resize(buf.len(), anchor);
                    self.scratch_inline.push(InlineSpan {
                        display: start..buf.len(),
                        anchor,
                        hint: None,
                    });
                }
                self.scratch_line_to_disp[rel] = buf.len();
                if rel < len {
                    append_display(buf, ch, &mut col, tab_w);
                    map.resize(buf.len(), anchor);
                }
            }
            map.push(slice_range.end);
        } else {
            self.scratch_display_buf.push_str(&self.scratch_line_buf);
        }

        // Tokenize line (recovering exact prefix lexical state for partial horizontal slices!).
        self.scratch_spans.clear();
        let (tok_state, prefix_in_line_comment, prefix_open_quote) =
            if slice_is_partial && slice_range.start > 0 {
                recover_line_prefix_lexical_state(
                    &source.rope,
                    &*self.grammar,
                    source.content.start,
                    source_slice_start,
                    syntax_state_in,
                    &mut self.scratch_prefix_buf,
                )
            } else {
                (syntax_state_in, false, None)
            };

        if prefix_in_line_comment {
            if !self.scratch_line_buf.is_empty() {
                self.scratch_spans.push(HighlightSpan::new(
                    0,
                    self.scratch_line_buf.len(),
                    HighlightTokenKind::Comment,
                ));
            }
        } else if let Some(quote_byte) = prefix_open_quote {
            let close_end = find_unescaped_quote_end(&self.scratch_line_buf, quote_byte);
            if close_end > 0 {
                self.scratch_spans.push(HighlightSpan::new(
                    0,
                    close_end,
                    HighlightTokenKind::String,
                ));
            }
            if close_end < self.scratch_line_buf.len() {
                let tail = &self.scratch_line_buf[close_end..];
                let out_spans = &mut self.scratch_spans;
                self.grammar.tokenize_line(tail, 0, &mut |span| {
                    if !span.is_empty() && span.end <= tail.len() {
                        out_spans.push(HighlightSpan::new(
                            close_end + span.start,
                            close_end + span.end,
                            span.kind,
                        ));
                    }
                });
            }
        } else {
            let slice_text = self.scratch_line_buf.as_str();
            let out_spans = &mut self.scratch_spans;
            self.grammar
                .tokenize_line(slice_text, tok_state, &mut |span| {
                    if !span.is_empty() && span.end <= slice_text.len() {
                        out_spans.push(span);
                    }
                });
        }

        let wrap = self.config.word_wrap;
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
        let inline = &self.scratch_inline;
        let hints = &self.hints;
        self.scratch_tree
            .update_text_decorations(self.scratch_node, |overlay| {
                overlay.clear();
                let mut mark = |range: Range<usize>, color| {
                    if !range.is_empty() && color != default_fg {
                        overlay.push_mark(
                            MarkDecoration::new(range).with(|m| m.foreground = Some(color)),
                        );
                    }
                };
                for span in spans {
                    let color = theme.syntax_color(span.kind);
                    if !needs_map {
                        mark(span.start..span.end, color);
                        continue;
                    }
                    let start = line_to_disp[span.start];
                    let end = line_to_disp[span.end];
                    let first = inline.partition_point(|v| v.display.end <= start);
                    let mut mark_code = |mut from, to| {
                        if let Some(pre) = &pre_disp_range
                            && pre.start >= from
                            && pre.end <= to
                        {
                            mark(from..pre.start, color);
                            from = pre.end;
                        }
                        mark(from..to, color);
                    };
                    let mut cursor = start;
                    for v in &inline[first..] {
                        if v.display.start >= end {
                            break;
                        }
                        mark_code(cursor, v.display.start);
                        cursor = v.display.end;
                    }
                    mark_code(cursor, end);
                }
                for v in inline {
                    mark(
                        v.display.clone(),
                        v.hint.map_or(theme.ghost_text, |idx| hints[idx].ink(theme)),
                    );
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

        // Capture exact Parley grapheme stops & visual-line boxes (including preedit stops!).
        let disp_to_line = &self.scratch_disp_to_line;
        let pre_disp_to_raw = &self.scratch_pre_disp_to_raw;
        let slice_start = slice_range.start;
        let default_lh = self.default_line_height;
        let default_bl = self.default_baseline;
        let pre_anchor_line_byte = slice_start.saturating_add(pre_anchor_rel_in_slice);
        let mut pre_start_geom: Option<(usize, f32)> = None;
        let mut pre_end_geom: Option<(usize, f32)> = None;
        let mut vl_initialized = [false; 64];
        let mut previous: Option<(usize, usize, f32)> = None;
        let mut inline_idx = 0;

        text_cache.visit_grapheme_carets(
            &self.scratch_tree,
            self.scratch_node,
            |disp_byte, _, up, down| {
                let up_vl = up.line_index();
                let down_vl = down.line_index();
                let needed = up_vl.max(down_vl) + 1;
                while slot.visual_lines.len() < needed {
                    let idx = slot.visual_lines.len();
                    slot.visual_lines.push(ShapedVisualLine {
                        visual_index: idx,
                        line_bytes: slice_start..slice_start,
                        display_bytes: disp_byte..disp_byte,
                        preedit_end: None,
                        bounds: Rect::new(0.0, idx as f32 * default_lh, 0.0, default_lh),
                        baseline: idx as f32 * default_lh + default_bl,
                        caret_top: idx as f32 * default_lh,
                        caret_height: default_lh,
                        stop_range: 0..0,
                    });
                }

                // Update Parley visual line metrics for every visited stop.
                for (vl_idx, placement) in [(up_vl, up), (down_vl, down)] {
                    let vl = &mut slot.visual_lines[vl_idx];
                    vl.bounds = placement.bounds();
                    vl.baseline = placement.baseline();
                    vl.caret_top = placement.caret().y;
                    vl.caret_height = placement.caret().height.max(1.0);
                }

                // Build contiguous pill/preview fragments from actual Parley cluster edges.
                // Downstream starts and upstream ends keep wrapped and bidi runs separate.
                if let Some((prev, line, x)) =
                    previous.replace((disp_byte, down_vl, down.caret().x))
                {
                    // The preceding downstream caret owns the whole grapheme, even
                    // for hard breaks where both ending affinities move to the next row.
                    slot.visual_lines[line].display_bytes.end = disp_byte;
                    while inline
                        .get(inline_idx)
                        .is_some_and(|v| v.display.end <= prev)
                    {
                        inline_idx += 1;
                    }
                    if let Some(v) = inline.get(inline_idx)
                        && v.display.contains(&prev)
                        && line == up_vl
                    {
                        let left = x.min(up.caret().x);
                        let right = x.max(up.caret().x);
                        if let Some(last) = slot.inline_boxes.last_mut()
                            && last.line == line
                            && last.hint == v.hint
                            && left <= last.right + 0.01
                            && right >= last.left - 0.01
                        {
                            last.left = last.left.min(left);
                            last.right = last.right.max(right);
                        } else {
                            slot.inline_boxes.push(InlineBox {
                                line,
                                left,
                                right,
                                anchor: v.anchor,
                                hint: v.hint,
                            });
                        }
                    }
                }
                // Handle spliced IME preedit stops cleanly.
                if let Some(ref p_range) = pre_disp_range
                    && disp_byte >= p_range.start
                    && disp_byte <= p_range.end
                {
                    let rel_pre_disp = disp_byte - p_range.start;
                    let raw_pre_byte = pre_disp_to_raw
                        .get(rel_pre_disp)
                        .copied()
                        .unwrap_or(pre_disp_to_raw.last().copied().unwrap_or(0));
                    if slot
                        .preedit_stops
                        .last()
                        .is_none_or(|last| last.line_byte != raw_pre_byte)
                    {
                        slot.preedit_stops.push(ShapedCaretStop {
                            line_byte: raw_pre_byte,
                            up_line: up_vl,
                            up_x: up.caret().x,
                            down_line: down_vl,
                            down_x: down.caret().x,
                        });
                    }
                    if disp_byte == p_range.start {
                        pre_start_geom = Some((down_vl, down.caret().x));
                        for vl_idx in [up_vl, down_vl] {
                            let vl = &mut slot.visual_lines[vl_idx];
                            let first_visit = if vl_idx < vl_initialized.len() {
                                let prev = vl_initialized[vl_idx];
                                vl_initialized[vl_idx] = true;
                                !prev
                            } else {
                                vl.line_bytes.is_empty() && vl.line_bytes.start == slice_start
                            };
                            if first_visit {
                                vl.line_bytes = pre_anchor_line_byte..pre_anchor_line_byte;
                            } else {
                                vl.line_bytes.start = vl.line_bytes.start.min(pre_anchor_line_byte);
                                vl.line_bytes.end = vl.line_bytes.end.max(pre_anchor_line_byte);
                            }
                        }
                        if slot
                            .stops
                            .last()
                            .is_none_or(|last| last.line_byte != pre_anchor_line_byte)
                        {
                            slot.stops.push(ShapedCaretStop {
                                line_byte: pre_anchor_line_byte,
                                up_line: up_vl,
                                up_x: up.caret().x,
                                down_line: down_vl,
                                down_x: down.caret().x,
                            });
                        }
                    }
                    if disp_byte == p_range.end {
                        pre_end_geom = Some((up_vl, up.caret().x));
                        if let Some(anchor_stop) = slot
                            .stops
                            .iter_mut()
                            .rev()
                            .find(|s| s.line_byte == pre_anchor_line_byte)
                        {
                            anchor_stop.down_line = down_vl;
                            anchor_stop.down_x = down.caret().x;
                        }
                    }
                    if disp_byte != p_range.end || replaced.is_empty() {
                        return;
                    }
                }

                let line_byte = if needs_map {
                    disp_to_line
                        .get(disp_byte)
                        .copied()
                        .unwrap_or(slice_range.end)
                } else {
                    slice_start + disp_byte
                };
                if line_byte == usize::MAX {
                    return;
                }
                let repeated = slot
                    .stops
                    .last()
                    .is_some_and(|stop| stop.line_byte == line_byte);
                for vl_idx in [up_vl, down_vl] {
                    let vl = &mut slot.visual_lines[vl_idx];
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
                if repeated {
                    // The leading stop stays first for byte -> caret queries. A second,
                    // hit-only trailing edge competes with the next real grapheme, including
                    // when the preview ends on another visual line.
                    if let Some(v) = inline.get(inline_idx)
                        && v.display.end == disp_byte
                        && v.hint.is_none()
                    {
                        slot.stops.push(ShapedCaretStop {
                            line_byte,
                            up_line: up_vl,
                            up_x: up.caret().x,
                            down_line: down_vl,
                            down_x: down.caret().x,
                        });
                    }
                    // Affinities straddle pills. Keep the primary caret before ghost text.
                    if let Some(v) = inline.get(inline_idx)
                        && v.display.end == disp_byte
                        && v.hint.is_some()
                        && let Some(stop) = slot.stops.last_mut()
                    {
                        stop.down_line = down_vl;
                        stop.down_x = down.caret().x;
                    }
                    return;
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

        if let Some(pre) = &pre_disp_range {
            for vl in &mut slot.visual_lines {
                let end = vl.display_bytes.end;
                if (pre.start..=pre.end).contains(&end) {
                    vl.preedit_end = pre_disp_to_raw.get(end - pre.start).copied();
                    if vl.display_bytes.start >= pre.start && vl.line_bytes.is_empty() {
                        vl.line_bytes = pre_anchor_line_byte..pre_anchor_line_byte;
                    }
                }
            }
        }

        // A horizontal origin applies to the first visible row only. Text after a hard
        // virtual break starts again at column zero, even when the splice is mid-slice.
        if slice_is_partial
            && !wrap
            && slice_origin_x != 0.
            && slot.visual_lines.len() > prefix_rows + 1
        {
            let next_row = prefix_rows + 1;
            let top = slot.visual_lines[next_row].bounds.y;
            for glyph in &mut slot.glyphs {
                if glyph.y >= top {
                    glyph.x -= slice_origin_x;
                }
            }
            for vl in &mut slot.visual_lines[next_row..] {
                vl.bounds.x -= slice_origin_x;
            }
            for stop in slot.stops.iter_mut().chain(&mut slot.preedit_stops) {
                if stop.up_line >= next_row {
                    stop.up_x -= slice_origin_x;
                }
                if stop.down_line >= next_row {
                    stop.down_x -= slice_origin_x;
                }
            }
            for fragment in &mut slot.inline_boxes {
                if fragment.line >= next_row {
                    fragment.left -= slice_origin_x;
                    fragment.right -= slice_origin_x;
                }
            }
            for (row, x) in pre_start_geom.iter_mut().chain(pre_end_geom.iter_mut()) {
                if *row >= next_row {
                    *x -= slice_origin_x;
                }
            }
        }
        if let (Some((svl, sx)), Some((evl, ex))) = (pre_start_geom, pre_end_geom) {
            slot.preedit_visual_span = Some((svl, sx, evl, ex));
            let (cvl, cx) = slot.preedit_x_and_line(pre_cursor_end_raw, EditorAffinity::Upstream);
            slot.preedit_caret = Some((cvl, cx));
        }

        // Finalize per-visual-line stop ranges in ONE O(stops) pass (P1-14).
        if slot.visual_lines.is_empty() {
            slot.visual_lines.push(ShapedVisualLine {
                visual_index: 0,
                line_bytes: slice_range.clone(),
                display_bytes: 0..display_str.len(),
                preedit_end: None,
                bounds: Rect::new(0.0, 0.0, 0.0, default_lh),
                baseline: default_bl,
                caret_top: 0.0,
                caret_height: default_lh,
                stop_range: 0..slot.stops.len(),
            });
        } else {
            for vl in &mut slot.visual_lines {
                vl.stop_range = 0..0;
            }
            let vl_len = slot.visual_lines.len();
            for (si, st) in slot.stops.iter().enumerate() {
                if st.up_line < vl_len {
                    let r = &mut slot.visual_lines[st.up_line].stop_range;
                    if r.start >= r.end {
                        *r = si..(si + 1);
                    } else {
                        r.start = r.start.min(si);
                        r.end = r.end.max(si + 1);
                    }
                }
                if st.down_line < vl_len {
                    let r = &mut slot.visual_lines[st.down_line].stop_range;
                    if r.start >= r.end {
                        *r = si..(si + 1);
                    } else {
                        r.start = r.start.min(si);
                        r.end = r.end.max(si + 1);
                    }
                }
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
        let full_w = if slice_is_partial {
            est_full_w.max(slice_origin_x + max_w)
        } else {
            max_w
        };
        slot.total_height = total_h;
        slot.max_width = max_w;
        slot.estimated_full_width = full_w;

        self.record_line_width(doc_line, full_w);
        self.sync_line_extent_height(doc_line, total_h);
        slot_idx
    }

    // ------------------------------------------------------------------------
    // Matching Bracket Cache (0 B on steady-state caret move)
    // ------------------------------------------------------------------------

    fn update_matching_bracket(&mut self) {
        if !self.config.highlight_matching_brackets {
            self.cached_bracket_key = None;
            self.cached_bracket_pair = None;
            return;
        }
        let rev = self.document.revision();
        let caret = self.document.selection().primary().head;
        if self.cached_bracket_key == Some((rev, caret)) {
            return;
        }
        self.cached_bracket_key = Some((rev, caret));
        self.cached_bracket_pair = None;

        let allow_angles = self.grammar.id() == "fret";
        let probes = [
            Some(caret),
            (caret > 0).then(|| prev_grapheme_boundary_rope(self.document.rope(), caret)),
        ];
        for probe in probes.into_iter().flatten() {
            let raw_start = self
                .document
                .rope()
                .snap_boundary_ceil(probe.saturating_sub(BRACKET_SEARCH_RADIUS));
            let start_line = self.document.rope().byte_to_line(raw_start);
            let line_start = self
                .document
                .rope()
                .line_start_byte(start_line)
                .unwrap_or(raw_start);
            let initial_state = if raw_start.saturating_sub(line_start) <= 4_096 {
                self.incoming_syntax_state(start_line)
            } else {
                let prefix_len = raw_start.saturating_sub(line_start);
                let line_state = self.incoming_syntax_state(start_line);
                let (st, _, _) = recover_line_prefix_lexical_state(
                    self.document.rope(),
                    &*self.grammar,
                    line_start,
                    prefix_len,
                    line_state,
                    &mut self.scratch_prefix_buf,
                );
                st
            };
            if let Some(mate) = grammar_matching_bracket(
                &*self.grammar,
                self.document.rope(),
                BracketMatchQuery {
                    byte: probe,
                    radius: BRACKET_SEARCH_RADIUS,
                    allow_generic_angles: allow_angles,
                    initial_state,
                },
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

    fn sync_visible_search(&mut self) {
        self.scratch_visible_line_runs.clear();
        for slot in self.viewport.slots() {
            let line = slot.line_index();
            if let Some(last) = self.scratch_visible_line_runs.last_mut()
                && last.end == line
            {
                last.end = line + 1;
            } else {
                self.scratch_visible_line_runs.push(line..(line + 1));
            }
        }
        self.search.sync_line_ranges(
            self.document.rope(),
            self.document.revision(),
            &self.scratch_visible_line_runs,
            DEFAULT_MAX_WINDOW_MATCHES,
        );
    }

    /// Prepares typography, visible viewport projection, Parley shaped lines, search matches, and
    /// bracket state for `bounds` using the host's shared `text_cache`.
    ///
    /// Call this before [`fret_core::paint::extract_draw_list_with_overlay`] and pair with
    /// [`Self::prepared_overlay`] so host `NodeKind::Text` nodes and this editor surface share a
    /// single [`TextLayoutCache`] and [`FontScope`] with zero font-scope clobbering.
    pub fn prepare_frame(&mut self, bounds: Rect, text_cache: &mut TextLayoutCache) {
        self.shaped_cache.release_frame();
        self.surface_bounds = bounds;
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            self.prepared_overflow.clear();
            return;
        }
        self.ensure_font_metrics(text_cache);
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
            let idx = self.ensure_line_shaped(doc_line, SliceTarget::ViewportScroll, text_cache);
            if vis_count <= self.shaped_cache.capacity() {
                self.shaped_cache.pin(idx);
            }
            let after_h = self.viewport.extents().line_height(vis_row);
            if (after_h - before_h).abs() > 0.25 {
                any_height_changed = true;
            }
        }
        if any_height_changed {
            self.shaped_cache.release_frame();
            self.project_visible_window(regions.code_rect.height);
        }

        // Keep `self.scroll_y` strictly equal to the clamped effective scroll used for painting!
        self.scroll_y = self.viewport.effective_scroll_y();
        self.clamp_scroll_to_extents();

        // 3. If `max_cached_lines < visible_lines`, snapshot all visible shaped lines into the
        //    frame overflow buffer so top visible lines are NEVER evicted before painting (P1-09).
        //    When `vis_count <= capacity`, `prepared_overflow` stays empty (`0 B` steady-state!).
        self.prepared_overflow.clear();
        let final_vis_count = self.viewport.slots().len();
        if self.shaped_cache.prepared.len() != final_vis_count {
            let overflow = final_vis_count > self.shaped_cache.capacity();
            if overflow {
                self.prepared_overflow.reserve(final_vis_count);
            }
            for i in 0..final_vis_count {
                let doc_line = self.viewport.slots().nth(i).map_or(0, |s| s.line_index());
                let idx =
                    self.ensure_line_shaped(doc_line, SliceTarget::ViewportScroll, text_cache);
                if overflow {
                    self.prepared_overflow
                        .push(self.shaped_cache.slots[idx].clone());
                } else {
                    self.shaped_cache.pin(idx);
                }
            }
        }

        // 4. Sync visible search window using compressed logical-line runs (P2-19) & bracket pair.
        self.sync_visible_search();
        self.update_matching_bracket();
        self.prepared_font_scope = Some(text_cache.font_scope());
    }

    /// Paints a frame previously prepared with [`Self::prepare_frame`] into `out` without
    /// requiring a second `&mut TextLayoutCache` borrow.
    pub fn paint_prepared(&mut self, bounds: Rect, opacity: f32, out: &mut DrawList) {
        self.paint_prepared_inner(bounds, opacity, true, out);
    }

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
        self.prepare_frame(bounds, text_cache);
        self.paint_prepared_inner(bounds, opacity, true, out);
    }

    fn paint_prepared_inner(
        &mut self,
        bounds: Rect,
        opacity: f32,
        allow_set_font_scope: bool,
        out: &mut DrawList,
    ) {
        self.surface_bounds = bounds;
        if bounds.width <= 0.0 || bounds.height <= 0.0 || opacity <= 0.0 {
            return;
        }
        let opacity = opacity.clamp(0.0, 1.0);
        let emit_glyphs = if let Some(scope) = self.prepared_font_scope {
            if allow_set_font_scope && out.glyphs().is_empty() {
                out.set_font_scope(scope);
                true
            } else {
                out.font_scope() == scope
            }
        } else {
            false
        };

        let regions = self.layout_regions();
        let effective_scroll_y = self.viewport.effective_scroll_y();
        let scroll_x = self.scroll_x as f32;
        let code_origin_x = regions.code_rect.x + self.config.code_padding_left - scroll_x;
        let primary_line = self.document.rope().byte_to_line(
            self.ime_preedit
                .as_ref()
                .map_or(self.document.selection().primary().head, |p| p.anchor_byte),
        );
        let use_overflow = self.prepared_overflow.len() == self.viewport.slots().len()
            && !self.prepared_overflow.is_empty();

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

            for (slot_ord, slot) in self.viewport.slots().enumerate() {
                let doc_line = slot.line_index();
                let line_top = regions.code_rect.y + (slot.y_offset() - effective_scroll_y) as f32;
                let shaped = if use_overflow {
                    self.prepared_overflow.get(slot_ord)
                } else {
                    self.shaped_cache.prepared_line(slot_ord, doc_line)
                };
                let Some(shaped) = shaped else {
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

                for fragment in &shaped.inline_boxes {
                    let Some(idx) = fragment.hint else {
                        continue;
                    };
                    let hint = &self.hints[idx];
                    let visual = &hint.visual;
                    let gap = if hint.kind == crate::InlayHintKind::Parameter {
                        self.config.effective_font_size() * 0.2
                    } else {
                        0.0
                    };
                    let vl = &shaped.visual_lines[fragment.line];
                    let rect = Rect::new(
                        code_origin_x + shaped.slice_origin_x + fragment.left + 1.0,
                        line_top + vl.bounds.y + 1.0,
                        (fragment.right - fragment.left - 2.0 - gap).max(0.0),
                        (vl.bounds.height - 2.0).max(0.0),
                    );
                    out.push_quad(
                        rect,
                        if hint.themed {
                            self.theme.inlay_fill
                        } else {
                            visual.fill
                        },
                        BorderWidths::all(if visual.border.a > 0.0 { 1.0 } else { 0.0 }),
                        opacity,
                        QuadPaint::default().with(|p| {
                            p.corners = Corners::all(visual.radius);
                            p.border_color = visual.border;
                        }),
                    );
                }
                // 3h. Shaped syntax-colored code glyph runs (exact Parley glyphs, 0 B alloc!).
                if emit_glyphs {
                    let glyph_ox = code_origin_x + shaped.slice_origin_x;
                    for run in &shaped.runs {
                        let s = run.start as usize;
                        let e = s
                            .saturating_add(run.count as usize)
                            .min(shaped.glyphs.len());
                        if s < e {
                            let mut color = run.color;
                            color.a *= opacity;
                            out.push_glyph_run_at(
                                &shaped.glyphs[s..e],
                                color,
                                (glyph_ox, line_top),
                            );
                        }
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
                    if emit_glyphs && !self.ellipsis_glyph.glyphs.is_empty() {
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

                // 3k. Active IME preedit underline using exact Parley spliced preedit bounds!
                if let Some((start_vl, start_x, end_vl, end_x)) = shaped.preedit_visual_span {
                    for vl_idx in start_vl..=end_vl.min(shaped.visual_lines.len().saturating_sub(1))
                    {
                        let vl = &shaped.visual_lines[vl_idx];
                        let x0 = if vl_idx == start_vl {
                            shaped.slice_origin_x + start_x
                        } else {
                            shaped.slice_origin_x + vl.bounds.x
                        };
                        let x1 = if vl_idx == end_vl {
                            shaped.slice_origin_x + end_x
                        } else {
                            shaped.slice_origin_x + vl.bounds.x + vl.bounds.width
                        };
                        let w = (x1 - x0).abs().max(self.mono_advance * 0.5);
                        let ul_y = line_top + vl.baseline + self.default_underline_offset;
                        out.push_underline_quad(
                            Rect::new(code_origin_x + x0.min(x1), ul_y, w, 2.0),
                            self.theme.ime_preedit_underline,
                            opacity,
                            QuadPattern::DashedUnderline {
                                period: 4.0,
                                thickness: 1.5,
                            },
                        );
                    }
                }

                // 3l. Multi-carets (with blink visibility and spliced IME preedit caret position).
                if self.focused && self.caret_blink_visible {
                    for caret in self.viewport.carets() {
                        if caret.line_index == doc_line {
                            let (vl_idx, cx) = if caret.is_primary
                                && let Some(pre_caret) = shaped.preedit_caret
                            {
                                pre_caret
                            } else {
                                let affinity = if caret.is_primary {
                                    self.primary_affinity
                                } else {
                                    EditorAffinity::Downstream
                                };
                                shaped.caret_x_and_line(caret.local_byte, affinity)
                            };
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

            for (slot_ord, slot) in self.viewport.slots().enumerate() {
                let doc_line = slot.line_index();
                let line_top = regions.code_rect.y + (slot.y_offset() - effective_scroll_y) as f32;
                let shaped = if use_overflow {
                    self.prepared_overflow.get(slot_ord)
                } else {
                    self.shaped_cache.prepared_line(slot_ord, doc_line)
                };
                let Some(shaped) = shaped else {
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
                if emit_glyphs
                    && self.config.show_line_numbers
                    && regions.line_number_rect.width > 4.0
                {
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
        let primary_line = self.document.rope().byte_to_line(
            self.ime_preedit
                .as_ref()
                .map_or(self.document.selection().primary().head, |p| p.anchor_byte),
        );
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
        let composing = self
            .ime_preedit
            .as_ref()
            .map(|p| SelectionSet::caret(p.anchor_byte));
        let selection = composing
            .as_ref()
            .unwrap_or_else(|| self.document.selection());
        if self.document.decorations().is_empty() && !self.diagnostics.is_empty() {
            let layers = std::slice::from_ref(&self.diagnostics);
            self.viewport.project_with_doc_id(
                self.document.doc_id(),
                self.document.rope(),
                self.document.revision(),
                self.scroll_y,
                f64::from(viewport_height),
                layers,
                selection,
            );
        } else if self.diagnostics.is_empty() {
            self.viewport.project_with_doc_id(
                self.document.doc_id(),
                self.document.rope(),
                self.document.revision(),
                self.scroll_y,
                f64::from(viewport_height),
                self.document.decorations(),
                selection,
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
                    selection,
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
                    selection,
                );
            }
        }
    }

    fn is_collapsed_fold_header(&self, doc_line: usize) -> bool {
        if self.ime_saved_folds.is_some()
            && matches!(self.line_display_key(doc_line), DisplayKey::Preedit(_))
        {
            return false;
        }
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
        self.ensure_font_metrics(text_cache);
        if doc_line >= self.document.rope().line_count()
            || self.viewport.folds().is_line_hidden(doc_line)
        {
            return None;
        }
        let regions = self.layout_regions();
        let slot_idx = self.ensure_line_shaped(doc_line, SliceTarget::ViewportScroll, text_cache);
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
        self.ensure_font_metrics(text_cache);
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
        self.ensure_font_metrics(text_cache);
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
        let rel = if self.ime_saved_folds.is_some()
            && matches!(
                self.line_display_key(visible_doc_line),
                DisplayKey::Preedit(_)
            ) {
            let range = self.ime_preedit.as_ref()?.replace_range();
            if range.contains(&clamped) {
                range.start - line_start
            } else {
                clamped - line_start
            }
        } else if visible_doc_line == doc_line {
            clamped.saturating_sub(line_start)
        } else {
            0
        };
        let display_key = self.line_display_key(visible_doc_line);
        let slot_idx = if let Some(existing_idx) = self.shaped_cache.lookup_any_slice_index(
            visible_doc_line,
            self.style_epoch,
            display_key,
        ) && self.shaped_cache.slots[existing_idx].slice_start <= rel
            && rel <= self.shaped_cache.slots[existing_idx].slice_end
        {
            let h = self.shaped_cache.slots[existing_idx].total_height;
            self.sync_line_extent_height(visible_doc_line, h);
            existing_idx
        } else {
            self.ensure_line_shaped(visible_doc_line, SliceTarget::TargetByte(rel), text_cache)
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
        self.ensure_font_metrics(text_cache);
        if let Some(pre) = &self.ime_preedit
            && self.ime_preedit_doc_revision == self.document.revision()
        {
            let anchor = pre.anchor_byte.min(self.document.rope().len_bytes());
            let doc_line = self.document.rope().byte_to_line(anchor);
            if !self.viewport.folds().is_line_hidden(doc_line)
                && let Some(line_start) = self.document.rope().line_start_byte(doc_line)
            {
                let rel = anchor.saturating_sub(line_start);
                let slot_idx =
                    self.ensure_line_shaped(doc_line, SliceTarget::TargetByte(rel), text_cache);
                let regions = self.layout_regions();
                let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
                let line_top = regions.code_rect.y
                    + (self.viewport.extents().line_offset(vis_row) - self.scroll_y) as f32;
                let shaped = &self.shaped_cache.slots[slot_idx];
                if let Some((vl_idx, cx)) = shaped.preedit_caret
                    && let Some(vl) = shaped.visual_lines.get(vl_idx)
                {
                    let code_origin_x =
                        regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
                    return Some(Rect::new(
                        code_origin_x + cx,
                        line_top + vl.caret_top,
                        self.config.caret_width.max(1.0),
                        vl.caret_height,
                    ));
                }
            }
        }
        let head = self.document.selection().primary().head;
        self.byte_rect(head, self.primary_affinity, text_cache)
    }

    fn active_preedit_composition_rect(
        &mut self,
        text_cache: &mut TextLayoutCache,
    ) -> Option<Rect> {
        let anchor = {
            let pre = self.ime_preedit.as_ref()?;
            if self.ime_preedit_doc_revision != self.document.revision() || pre.text.is_empty() {
                return None;
            }
            pre.anchor_byte.min(self.document.rope().len_bytes())
        };
        let doc_line = self.document.rope().byte_to_line(anchor);
        if self.viewport.folds().is_line_hidden(doc_line) {
            return None;
        }
        let line_start = self.document.rope().line_start_byte(doc_line)?;
        let rel = anchor.saturating_sub(line_start);
        let slot_idx = self.ensure_line_shaped(doc_line, SliceTarget::TargetByte(rel), text_cache);
        let regions = self.layout_regions();
        let vis_row = self.viewport.folds().doc_line_to_visible(doc_line);
        let line_top = regions.code_rect.y
            + (self.viewport.extents().line_offset(vis_row) - self.scroll_y) as f32;
        let shaped = &self.shaped_cache.slots[slot_idx];
        let (svl, sx, evl, ex) = shaped.preedit_visual_span?;
        let vl_start = shaped.visual_lines.get(svl)?;
        let vl_end = shaped.visual_lines.get(evl)?;
        let code_origin_x =
            regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
        let left = code_origin_x + shaped.slice_origin_x + sx.min(ex);
        let right = code_origin_x + shaped.slice_origin_x + sx.max(ex);
        let top = line_top + vl_start.caret_top;
        let bottom = line_top + vl_end.caret_top + vl_end.caret_height;
        Some(Rect::new(
            left,
            top,
            (right - left).max(self.mono_advance * 0.5),
            (bottom - top).max(vl_start.caret_height),
        ))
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
        let (hit, virtual_hit) = self.hit_detail(pos, text_cache);
        if virtual_hit.is_some() {
            return None;
        }
        let EditorSurfaceHit::Text {
            byte,
            doc_line,
            inside_text: true,
            ..
        } = hit
        else {
            return None;
        };
        let key = self.line_display_key(doc_line);
        let source = self.line_source(doc_line, key);
        let rel = source.source_rel(byte.saturating_sub(source.doc_start));
        let state_in = self.incoming_syntax_state(doc_line);
        let regions = self.layout_regions();
        let code_w = (regions.code_rect.width
            - self.config.code_padding_left
            - self.config.code_padding_right)
            .max(32.0);
        let (slice_range, _, _, slice_is_partial, _, _) = self.read_bounded_line_slice(
            &source,
            key,
            SliceTarget::TargetByte(rel),
            code_w,
            text_cache,
        );
        let rel_in_slice = rel.saturating_sub(slice_range.start);
        let tok_state = if slice_is_partial && slice_range.start > 0 {
            let (st, _, _) = recover_line_prefix_lexical_state(
                &source.rope,
                &*self.grammar,
                source.content.start,
                slice_range.start,
                state_in,
                &mut self.scratch_prefix_buf,
            );
            st
        } else {
            state_in
        };
        let mut found_span: Option<Range<usize>> = None;
        self.grammar
            .tokenize_line(&self.scratch_line_buf, tok_state, &mut |span| {
                if found_span.is_none() && rel_in_slice >= span.start && rel_in_slice < span.end {
                    found_span = Some(span.range());
                }
            });
        let local_range =
            found_span.or_else(|| word_bounds_in_str(&self.scratch_line_buf, rel_in_slice))?;
        let start = slice_range.start + local_range.start;
        let end = slice_range.start + local_range.end;
        if !source.cut.is_empty() && start < source.cut.start && end > source.cut.start {
            return None;
        }
        let doc_range = (source.doc_start + source.document_rel(start, true))
            ..(source.doc_start + source.document_rel(end, false));
        if !self.rope().is_char_boundary(doc_range.start)
            || !self.rope().is_char_boundary(doc_range.end)
        {
            return None;
        }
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
        self.hit_detail(pos, text_cache).0
    }

    /// Returns the pill under the pointer, including its optional host action.
    /// Ordinary hit testing still returns the document anchor for every inline fragment.
    pub fn inlay_hit(
        &mut self,
        pos: [f32; 2],
        text_cache: &mut TextLayoutCache,
    ) -> Option<&InlayHint> {
        let fragment = self.hit_detail(pos, text_cache).1?;
        self.hints.get(fragment.hint?)
    }

    fn hit_detail(
        &mut self,
        pos: [f32; 2],
        text_cache: &mut TextLayoutCache,
    ) -> (EditorSurfaceHit, Option<InlineBox>) {
        self.ensure_font_metrics(text_cache);
        let regions = self.layout_regions();
        if !rect_contains(regions.surface_bounds, pos) {
            return (EditorSurfaceHit::Outside, None);
        }
        if self.config.show_minimap && rect_contains(regions.minimap_rect, pos) {
            let total_vis = self
                .viewport
                .folds()
                .visible_line_count(self.document.rope().line_count());
            let total_h = self.viewport.extents().total_height(total_vis);
            let view_h = f64::from(regions.code_rect.height);
            let metrics = MinimapMetrics::compute(
                regions.minimap_rect,
                self.config.minimap,
                total_vis,
                total_h,
                view_h,
                self.scroll_y,
            );
            let (target_scroll, approx_vis) = if rect_contains(metrics.code_rect, pos)
                && !rect_contains(metrics.thumb_rect, pos)
                && total_vis > 0
            {
                let row = metrics.visible_row_at_code_y(pos[1]);
                let row_top = self.viewport.extents().line_offset(row);
                let row_h = f64::from(self.viewport.extents().line_height(row));
                let max_scroll = (total_h - view_h).max(0.0);
                (
                    (row_top + row_h * 0.5 - view_h * 0.5).clamp(0.0, max_scroll),
                    row,
                )
            } else {
                let s = metrics.scroll_y_for_thumb_top(pos[1] - metrics.thumb_rect.height * 0.5);
                let vis = self.viewport.extents().line_at_offset(s, total_vis);
                (s, vis)
            };
            let doc_line = self.viewport.folds().visible_line_to_doc(approx_vis);
            return (
                EditorSurfaceHit::Minimap {
                    scroll_y: target_scroll,
                    doc_line,
                },
                None,
            );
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
                return (
                    EditorSurfaceHit::GutterFoldChevron {
                        doc_line,
                        collapsed: self.is_collapsed_fold_header(doc_line),
                    },
                    None,
                );
            }
            return (EditorSurfaceHit::GutterLineNumber { doc_line }, None);
        }

        let code_origin_x =
            regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
        let line_x = pos[0] - code_origin_x;
        let display_key = self.line_display_key(doc_line);
        let slot_idx = if let Some(existing_idx) =
            self.shaped_cache
                .lookup_any_slice_index(doc_line, self.style_epoch, display_key)
            && {
                let s = &self.shaped_cache.slots[existing_idx];
                !s.slice_is_partial
                    || (line_x >= s.slice_origin_x
                        && line_x <= s.slice_origin_x + s.max_width + self.mono_advance)
            } {
            let h = self.shaped_cache.slots[existing_idx].total_height;
            self.sync_line_extent_height(doc_line, h);
            existing_idx
        } else {
            self.ensure_line_shaped(doc_line, SliceTarget::FocusX(line_x.max(0.0)), text_cache)
        };
        let line_top_doc_y = self.viewport.extents().line_offset(vis_row);
        let local_y = (doc_y - line_top_doc_y) as f32;
        let shaped = &self.shaped_cache.slots[slot_idx];

        // Check collapsed fold placeholder pill (`…`) hit first.
        if let Some(vl0) = shaped.visual_lines.first()
            && self.is_collapsed_fold_header(doc_line)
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
                return (EditorSurfaceHit::FoldPlaceholder { doc_line, fold }, None);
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
        (
            EditorSurfaceHit::Text {
                byte: (line_start + rel_byte).min(self.document.rope().len_bytes()),
                affinity,
                doc_line,
                visual_line,
                inside_text,
            },
            shaped.inline_at(visual_line, line_x).copied(),
        )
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
        self.completion = None;
        self.snippet = SnippetSession::default();
        self.last_pointer_pos = Some(pos);
        self.set_focused(true, now_ns);
        self.cancel_preedit();
        let regions = self.layout_regions();

        // Minimap click-to-jump / drag-to-scrub (exact row lookup on code density clicks!).
        if self.config.show_minimap && rect_contains(regions.minimap_rect, pos) {
            let total_vis = self
                .viewport
                .folds()
                .visible_line_count(self.document.rope().line_count());
            let total_h = self.viewport.extents().total_height(total_vis);
            let view_h = f64::from(regions.code_rect.height);
            let metrics = MinimapMetrics::compute(
                regions.minimap_rect,
                self.config.minimap,
                total_vis,
                total_h,
                view_h,
                self.scroll_y,
            );
            self.last_minimap_metrics = metrics;
            let next_scroll = {
                let extents = self.viewport.extents();
                self.minimap_interaction.pointer_down_with_row_mapper(
                    pos,
                    metrics,
                    self.scroll_y,
                    |vis_row| {
                        let row_top = extents.line_offset(vis_row);
                        let row_h = f64::from(extents.line_height(vis_row));
                        (row_top + row_h * 0.5 - view_h * 0.5).max(0.0)
                    },
                )
            };
            if let Some(next_scroll) = next_scroll {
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
                visual_line,
                ..
            } => {
                self.primary_affinity = affinity;
                let code_origin_x =
                    regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
                let doc_x = (pos[0] - code_origin_x).max(0.0);

                if modifiers.alt && click_count == 1 {
                    self.drag_mode = DragMode::Column {
                        anchor_doc_x: doc_x,
                        anchor_doc_line: doc_line,
                        anchor_visual_line: visual_line,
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
                anchor_doc_line,
                anchor_visual_line,
            } => {
                let total_vis = self
                    .viewport
                    .folds()
                    .visible_line_count(self.document.rope().line_count());
                let anchor_vis_row = self.viewport.folds().doc_line_to_visible(
                    anchor_doc_line.min(self.document.rope().line_count().saturating_sub(1)),
                );
                let cur_doc_y = (self.scroll_y + f64::from(pos[1] - regions.code_rect.y)).max(0.0);
                let cur_vis_row = self.viewport.extents().line_at_offset(cur_doc_y, total_vis);
                let cur_doc_line = self.viewport.folds().visible_line_to_doc(cur_vis_row);
                let code_origin_x =
                    regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
                let cur_doc_x = (pos[0] - code_origin_x).max(0.0);

                let cur_slot = self.ensure_line_shaped(
                    cur_doc_line,
                    SliceTarget::FocusX(anchor_doc_x.min(cur_doc_x)),
                    text_cache,
                );
                let cur_local_y =
                    (cur_doc_y - self.viewport.extents().line_offset(cur_vis_row)) as f32;
                let cur_visual_line = self.shaped_cache.slots[cur_slot]
                    .visual_lines
                    .iter()
                    .position(|vl| {
                        cur_local_y >= vl.bounds.y && cur_local_y < vl.bounds.y + vl.bounds.height
                    })
                    .unwrap_or_else(|| {
                        if cur_local_y < 0.0 {
                            0
                        } else {
                            self.shaped_cache.slots[cur_slot]
                                .visual_lines
                                .len()
                                .saturating_sub(1)
                        }
                    });

                let dragging_down =
                    (cur_vis_row, cur_visual_line) >= (anchor_vis_row, anchor_visual_line);
                let ((start_vis_row, start_vl), (end_vis_row, end_vl)) = if dragging_down {
                    (
                        (anchor_vis_row, anchor_visual_line),
                        (cur_vis_row, cur_visual_line),
                    )
                } else {
                    (
                        (cur_vis_row, cur_visual_line),
                        (anchor_vis_row, anchor_visual_line),
                    )
                };

                let mut ranges = Vec::new();
                'rows: for vis_row in start_vis_row..=end_vis_row {
                    let doc_line = self.viewport.folds().visible_line_to_doc(vis_row);
                    let line_start = self.document.rope().line_start_byte(doc_line).unwrap_or(0);
                    let slot_idx = self.ensure_line_shaped(
                        doc_line,
                        SliceTarget::FocusX(anchor_doc_x.min(cur_doc_x)),
                        text_cache,
                    );
                    let vl_count = self.shaped_cache.slots[slot_idx].visual_lines.len().max(1);
                    let vl_lo = if vis_row == start_vis_row {
                        start_vl.min(vl_count - 1)
                    } else {
                        0
                    };
                    let vl_hi = if vis_row == end_vis_row {
                        end_vl.min(vl_count - 1)
                    } else {
                        vl_count - 1
                    };
                    let shaped = &self.shaped_cache.slots[slot_idx];
                    for vl_idx in vl_lo..=vl_hi {
                        if ranges.len() >= MAX_COLUMN_SELECT_LINES {
                            break 'rows;
                        }
                        let (a_rel, _, _) = shaped.hit_test_visual_line(vl_idx, anchor_doc_x);
                        let (b_rel, _, _) = shaped.hit_test_visual_line(vl_idx, cur_doc_x);
                        ranges.push(SelectionRange::new(line_start + a_rel, line_start + b_rel));
                    }
                }
                if !ranges.is_empty() {
                    let primary_idx = if dragging_down {
                        ranges.len().saturating_sub(1)
                    } else {
                        0
                    };
                    let set = SelectionSet::from_ranges(ranges, primary_idx, self.document.rope());
                    self.document.set_selection(set);
                }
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
    /// lines (skipping collapsed folds) while preserving each cursor's sticky horizontal `goal_x`
    /// (`0 B` steady-state allocations even for 5+ multi-cursors).
    pub fn move_vertical(
        &mut self,
        delta_visual_lines: isize,
        extend_selection: bool,
        text_cache: &mut TextLayoutCache,
    ) {
        if delta_visual_lines == 0 {
            return;
        }
        self.cancel_preedit();
        self.completion = None;
        self.ensure_font_metrics(text_cache);
        let total_vis = self
            .viewport
            .folds()
            .visible_line_count(self.document.rope().line_count());
        if total_vis == 0 {
            return;
        }

        let primary_idx = self.document.selection().primary_index();
        let cursor_count = self.document.selection().ranges().len();
        self.scratch_move_tagged.clear();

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
            let target = match range.goal_x {
                Some(gx) => SliceTarget::FocusX(gx),
                None => SliceTarget::TargetByte(rel_head),
            };
            let slot_idx = self.ensure_line_shaped(doc_line, target, text_cache);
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
                        cur_slot_idx = self.ensure_line_shaped(
                            next_doc,
                            SliceTarget::FocusX(goal_x),
                            text_cache,
                        );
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
                    cur_slot_idx =
                        self.ensure_line_shaped(prev_doc, SliceTarget::FocusX(goal_x), text_cache);
                    cur_vl = self.shaped_cache.slots[cur_slot_idx]
                        .visual_lines
                        .len()
                        .saturating_sub(1);
                    remaining -= 1;
                } else {
                    break;
                }
                // Display-only rows cannot advance a document caret. Skip them, including
                // the last ghost row if its leading preview would trap the caret at its anchor.
                let shaped = &self.shaped_cache.slots[cur_slot_idx];
                if shaped.visual_lines[cur_vl].stop_range.is_empty()
                    || (shaped.line_index == doc_line
                        && !shaped.inline_boxes.is_empty()
                        && shaped.hit_test_visual_line(cur_vl, goal_x).0 == rel_head)
                {
                    remaining += 1;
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
            self.scratch_move_tagged
                .push((next_range, idx == primary_idx));
        }

        self.document
            .update_selection_from_tagged_in_place(&mut self.scratch_move_tagged);
        self.caret_blink_visible = true;
    }

    /// Moves all cursors horizontally by one extended grapheme cluster (clearing sticky `goal_x`;
    /// `0 B` steady-state allocations even for 5+ multi-cursors).
    pub fn move_horizontal(&mut self, forward: bool, extend_selection: bool) {
        self.cancel_preedit();
        let primary_idx = self.document.selection().primary_index();
        let count = self.document.selection().ranges().len();
        self.scratch_move_tagged.clear();

        for i in 0..count {
            let r = self.document.selection().ranges()[i];
            let next_range = if !extend_selection && !r.is_collapsed() {
                SelectionRange::caret(if forward { r.to() } else { r.from() })
            } else {
                let next_head = if forward {
                    next_grapheme_boundary_rope(self.document.rope(), r.head)
                } else {
                    prev_grapheme_boundary_rope(self.document.rope(), r.head)
                };
                if extend_selection {
                    SelectionRange::new(r.anchor, next_head)
                } else {
                    SelectionRange::caret(next_head)
                }
            };
            self.scratch_move_tagged
                .push((next_range, i == primary_idx));
        }
        self.completion = None;
        self.primary_affinity = EditorAffinity::Downstream;
        self.document
            .update_selection_from_tagged_in_place(&mut self.scratch_move_tagged);
        self.caret_blink_visible = true;
    }

    /// Selects the next occurrence of the primary selection (`Ctrl/Cmd+D`).
    pub fn select_next_occurrence(&mut self) {
        self.cancel_preedit();
        self.document.select_next_occurrence();
        self.caret_blink_visible = true;
    }

    /// Selects all non-overlapping occurrences of the primary selection (`Ctrl/Cmd+Shift+L`).
    pub fn select_all_occurrences(&mut self) {
        self.cancel_preedit();
        self.document.select_all_occurrences();
        self.caret_blink_visible = true;
    }

    /// Collapses multi-cursors down to the primary cursor (`Escape`).
    pub fn collapse_to_primary(&mut self) {
        self.cancel_preedit();
        self.document.collapse_to_primary();
        self.caret_blink_visible = true;
    }

    /// Expands the primary selection by one syntax-aware step via
    /// [`LanguageGrammar::expand_selection_with_state`], passing trusted incoming lexical state.
    pub fn expand_selection(&mut self) {
        self.cancel_preedit();
        let primary = self.document.selection().primary();
        let range = primary.range();
        let start_line = self.document.rope().byte_to_line(range.start);
        let raw_win_start = self
            .document
            .rope()
            .snap_boundary_ceil(range.start.saturating_sub(32 * 1024));
        let win_start_line = self.document.rope().byte_to_line(raw_win_start);
        let line_state = self.incoming_syntax_state(start_line);
        let win_state = self.incoming_syntax_state(win_start_line);
        let expanded = self.grammar.expand_selection_with_state(
            self.document.rope(),
            range,
            line_state,
            win_state,
        );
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

    /// Inserts `text` at all cursors after enforcing [`BeforeInputPolicy`], custom hooks, and
    /// expanded byte budgets, incrementally invalidating `HighlightState`, `VirtualLineViewport`,
    /// and `ShapedLineCache`.
    pub fn insert_text(
        &mut self,
        text: &str,
        kind: BeforeInputKind,
        time_ms: u64,
    ) -> Result<bool, ChangeError> {
        if kind != BeforeInputKind::InsertFromComposition {
            self.cancel_preedit();
        }
        let cursor_count = self.document.selection().len();
        if !self.within_expanded_byte_budget(cursor_count.checked_mul(text.len())) {
            return Ok(false);
        }
        let force_isolated = matches!(
            kind,
            BeforeInputKind::DeleteByCut
                | BeforeInputKind::InsertFromComposition
                | BeforeInputKind::InsertPaste
                | BeforeInputKind::InsertReplacement
        );
        let group_for = |s: &str| {
            if force_isolated || s.contains('\n') || s.contains('\r') || s.chars().nth(1).is_some()
            {
                crate::HistoryGroupKind::Isolated
            } else {
                crate::HistoryGroupKind::Typing
            }
        };
        if self.before_input_hook.is_none()
            && matches!(self.before_input_policy, BeforeInputPolicy::AllowAll)
        {
            return self.apply_direct_insert(text, time_ms, group_for(text));
        }
        let Some(effective) = self.evaluate_hook_for_text(kind, text) else {
            return Ok(false);
        };
        if !self.within_expanded_byte_budget(cursor_count.checked_mul(effective.len())) {
            return Ok(false);
        }
        let ranges: Vec<Range<usize>> = self
            .document
            .selection()
            .ranges()
            .iter()
            .map(|r| r.range())
            .collect();
        let proposed: Vec<String> = vec![effective.clone(); ranges.len()];
        let Some(final_texts) = self.enforce_policy_on_edits(&ranges, proposed) else {
            return Ok(false);
        };
        let final_total = final_texts
            .iter()
            .try_fold(0usize, |acc, s| acc.checked_add(s.len()));
        if !self.within_expanded_byte_budget(final_total) {
            return Ok(false);
        }
        if final_texts.iter().all(|s| s == &effective) {
            self.apply_direct_insert(&effective, time_ms, group_for(&effective))
        } else {
            let group = if force_isolated
                || final_texts
                    .iter()
                    .any(|s| s.contains('\n') || s.contains('\r') || s.chars().nth(1).is_some())
            {
                crate::HistoryGroupKind::Isolated
            } else {
                crate::HistoryGroupKind::Typing
            };
            self.apply_per_cursor_replacements(&ranges, &final_texts, None, time_ms, group)
        }
    }

    fn apply_direct_insert(
        &mut self,
        effective: &str,
        time_ms: u64,
        group_kind: crate::HistoryGroupKind,
    ) -> Result<bool, ChangeError> {
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let suffix = self
            .ghost_text()
            .and_then(|text| text.strip_prefix(effective))
            .map(str::to_owned);
        let mut completion = self.completion.take();
        let snippet_ranges = self.snippet.active().then(|| {
            self.document
                .selection()
                .ranges()
                .iter()
                .map(|r| r.range())
                .collect::<Vec<_>>()
        });
        let inverse = self
            .document
            .insert_text_with_group(effective, time_ms, group_kind)?;
        let forward_desc = inverse.desc().invert();
        if let Some(ranges) = snippet_ranges {
            let texts = vec![effective.to_owned(); ranges.len()];
            self.sync_edit(
                &old_rope,
                &forward_desc,
                ide::EditMapping::Parallel(&ranges, &texts),
            );
        } else {
            self.sync_edit(&old_rope, &forward_desc, ide::EditMapping::Ordinary);
        }
        if let Some(suffix) = suffix {
            self.set_ghost_text(suffix);
        }
        if let Some(session) = &mut completion {
            let query = format!("{}{}", session.query(), effective);
            session.filter(&query);
            if !session.matches().is_empty() {
                self.completion = completion;
            }
        }
        Ok(true)
    }

    /// Pastes `clipboard` across cursors after enforcing [`BeforeInputPolicy`], custom hooks, and
    /// total multi-cursor expanded byte budgets (including multi-line cursor distribution).
    pub fn paste(&mut self, clipboard: &str, time_ms: u64) -> Result<bool, ChangeError> {
        self.cancel_preedit();
        let cursor_count = self.document.selection().len();
        if !self.within_expanded_byte_budget(paste_expanded_bytes(clipboard, cursor_count)) {
            return Ok(false);
        }
        if self.before_input_hook.is_none()
            && matches!(self.before_input_policy, BeforeInputPolicy::AllowAll)
        {
            return self.apply_direct_paste(clipboard, time_ms);
        }
        let Some(effective) = self.evaluate_hook_for_paste(clipboard) else {
            return Ok(false);
        };
        if !self.within_expanded_byte_budget(paste_expanded_bytes(&effective, cursor_count)) {
            return Ok(false);
        }
        let ranges: Vec<Range<usize>> = self
            .document
            .selection()
            .ranges()
            .iter()
            .map(|r| r.range())
            .collect();
        let proposed = build_paste_texts(&effective, ranges.len());
        let Some(final_texts) = self.enforce_policy_on_edits(&ranges, proposed) else {
            return Ok(false);
        };
        let final_total = final_texts
            .iter()
            .try_fold(0usize, |acc, s| acc.checked_add(s.len()));
        if !self.within_expanded_byte_budget(final_total) {
            return Ok(false);
        }
        let distributed = crate::selection::distribute_paste_lines(&effective, ranges.len());
        let matches_direct = final_texts.len() == ranges.len()
            && final_texts.iter().enumerate().all(|(idx, s)| {
                let expected = distributed
                    .as_deref()
                    .map_or(effective.as_str(), |lines| lines[idx]);
                s == expected
            });
        if matches_direct {
            self.apply_direct_paste(&effective, time_ms)
        } else {
            self.apply_per_cursor_replacements(
                &ranges,
                &final_texts,
                None,
                time_ms,
                crate::HistoryGroupKind::Isolated,
            )
        }
    }

    fn apply_direct_paste(&mut self, clipboard: &str, time_ms: u64) -> Result<bool, ChangeError> {
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let snippet_ranges = self.snippet.active().then(|| {
            self.document
                .selection()
                .ranges()
                .iter()
                .map(|r| r.range())
                .collect::<Vec<_>>()
        });
        let inverse = self.document.paste(clipboard, time_ms)?;
        let forward_desc = inverse.desc().invert();
        if let Some(ranges) = snippet_ranges {
            let texts = build_paste_texts(clipboard, ranges.len());
            self.sync_edit(
                &old_rope,
                &forward_desc,
                ide::EditMapping::Parallel(&ranges, &texts),
            );
        } else {
            self.sync_edit(&old_rope, &forward_desc, ide::EditMapping::Ordinary);
        }
        Ok(true)
    }

    fn within_expanded_byte_budget(&self, expanded_bytes: Option<usize>) -> bool {
        let Some(expanded) = expanded_bytes else {
            return false;
        };
        if expanded > self.config.max_paste_expanded_bytes {
            return false;
        }
        let removed: usize = self
            .document
            .selection()
            .iter()
            .map(|r| r.to().saturating_sub(r.from()))
            .sum();
        self.document
            .rope()
            .len_bytes()
            .saturating_sub(removed)
            .checked_add(expanded)
            .is_some_and(|projected| projected <= crate::MAX_ROPE_BYTES)
    }

    /// Executes backward deletion across all cursors.
    pub fn backspace(&mut self, time_ms: u64) -> Result<bool, ChangeError> {
        self.cancel_preedit();
        if !self.allow_deletion_hook(BeforeInputKind::DeleteContentBackward) {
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
        self.cancel_preedit();
        if !self.allow_deletion_hook(BeforeInputKind::DeleteContentBackward) {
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
        self.cancel_preedit();
        if !self.allow_deletion_hook(BeforeInputKind::DeleteContentForward) {
            return Ok(false);
        }
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let inverse = self.document.delete_forward(time_ms)?;
        let forward_desc = inverse.desc().invert();
        self.sync_after_edit(&old_rope, &forward_desc);
        Ok(true)
    }

    /// Inserts a smart auto-indented newline across all cursors after enforcing
    /// [`BeforeInputPolicy`] and custom hooks on the actual generated newline/indent payload.
    pub fn smart_newline(&mut self, indent_unit: &str, time_ms: u64) -> Result<bool, ChangeError> {
        self.cancel_preedit();
        let ranges: Vec<Range<usize>> = self
            .document
            .selection()
            .ranges()
            .iter()
            .map(|r| r.range())
            .collect();
        let mut proposed = Vec::with_capacity(ranges.len());
        let mut advances = Vec::with_capacity(ranges.len());
        for r in &ranges {
            let (text, adv) = compute_smart_newline_payload(
                self.document.rope(),
                r.start,
                r.end,
                indent_unit,
                self.preferred_eol,
            );
            proposed.push(text);
            advances.push(adv);
        }
        let primary_sample = proposed
            .get(self.document.selection().primary_index())
            .map_or("\n", String::as_str);
        match self.evaluate_hook_decision(
            BeforeInputKind::InsertLineBreak,
            primary_sample,
            &ranges,
            &proposed,
        ) {
            BeforeInputDecision::Accept => {}
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(rep) => {
                let rep_str = rep.as_str().to_owned();
                let rep_proposed = vec![rep_str; ranges.len()];
                let Some(final_texts) = self.enforce_policy_on_edits(&ranges, rep_proposed) else {
                    return Ok(false);
                };
                return self.apply_per_cursor_replacements(
                    &ranges,
                    &final_texts,
                    None,
                    time_ms,
                    crate::HistoryGroupKind::Isolated,
                );
            }
        }
        let Some(final_texts) = self.enforce_policy_on_edits(&ranges, proposed) else {
            return Ok(false);
        };
        for (advance, text) in advances.iter_mut().zip(&final_texts) {
            *advance = text.floor_char_boundary((*advance).min(text.len()));
        }
        self.apply_per_cursor_replacements(
            &ranges,
            &final_texts,
            Some(&advances),
            time_ms,
            crate::HistoryGroupKind::Isolated,
        )
    }

    /// Inserts an auto-paired delimiter or skips an existing closer after enforcing
    /// [`BeforeInputPolicy`] and custom hooks on the actual paired insertion text.
    pub fn insert_pair_or_skip(&mut self, ch: char, time_ms: u64) -> Result<bool, ChangeError> {
        self.cancel_preedit();
        let ranges: Vec<Range<usize>> = self
            .document
            .selection()
            .ranges()
            .iter()
            .map(|r| r.range())
            .collect();
        let mut proposed = Vec::with_capacity(ranges.len());
        let mut advances = Vec::with_capacity(ranges.len());
        let mut all_skips = true;
        for r in &ranges {
            let (text, adv, is_skip) =
                compute_pair_or_skip_payload(self.document.rope(), r.start, r.end, ch);
            if !is_skip {
                all_skips = false;
            }
            proposed.push(text);
            advances.push(adv);
        }
        if all_skips {
            let old_rope = self.document.rope().clone();
            let inverse = self.document.insert_pair_or_skip(ch, time_ms)?;
            let forward_desc = inverse.desc().invert();
            self.sync_after_edit(&old_rope, &forward_desc);
            return Ok(true);
        }

        let mut buf = [0u8; 4];
        let fallback_ch: &str = ch.encode_utf8(&mut buf);
        let primary_sample = proposed
            .get(self.document.selection().primary_index())
            .map_or(fallback_ch, String::as_str);
        match self.evaluate_hook_decision(
            BeforeInputKind::InsertText,
            primary_sample,
            &ranges,
            &proposed,
        ) {
            BeforeInputDecision::Accept => {}
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(rep) => {
                let rep_str = rep.as_str().to_owned();
                let rep_proposed = vec![rep_str; ranges.len()];
                let Some(final_texts) = self.enforce_policy_on_edits(&ranges, rep_proposed) else {
                    return Ok(false);
                };
                return self.apply_per_cursor_replacements(
                    &ranges,
                    &final_texts,
                    None,
                    time_ms,
                    crate::HistoryGroupKind::Isolated,
                );
            }
        }

        let Some(final_texts) = self.enforce_policy_on_edits(&ranges, proposed.clone()) else {
            return Ok(false);
        };
        if final_texts == proposed {
            let old_rope = self.document.rope().clone();
            self.unfold_at_selections();
            let inverse = self.document.insert_pair_or_skip(ch, time_ms)?;
            let forward_desc = inverse.desc().invert();
            self.sync_after_edit(&old_rope, &forward_desc);
            Ok(true)
        } else {
            let clamped_adv: Vec<usize> = advances
                .iter()
                .zip(&final_texts)
                .map(|(&adv, s)| s.floor_char_boundary(adv.min(s.len())))
                .collect();
            self.apply_per_cursor_replacements(
                &ranges,
                &final_texts,
                Some(&clamped_adv),
                time_ms,
                crate::HistoryGroupKind::Isolated,
            )
        }
    }

    /// Toggles the active grammar's line comment prefix on all selected lines after enforcing
    /// [`BeforeInputPolicy`] and custom hooks on the actual comment transaction.
    pub fn toggle_line_comment(&mut self, time_ms: u64) -> Result<bool, ChangeError> {
        self.cancel_preedit();
        let Some(raw_prefix) = self.grammar.line_comment() else {
            return Ok(false);
        };
        let prefix = raw_prefix.trim_start();
        if prefix.is_empty() || prefix.contains(['\r', '\n']) {
            return Ok(false);
        }
        let rope = self.document.rope();
        let mut lines = Vec::new();
        let mut line_starts_seen = Vec::new();
        for r in self.document.selection().ranges() {
            let start_line = rope.byte_to_line(r.from());
            let end_byte = if !r.is_collapsed()
                && r.to() > 0
                && rope.line_start_byte(rope.byte_to_line(r.to())) == Some(r.to())
            {
                r.to() - 1
            } else {
                r.to()
            };
            let end_line = rope.byte_to_line(end_byte);
            for line in start_line..=end_line {
                if !line_starts_seen.contains(&line) {
                    line_starts_seen.push(line);
                }
            }
        }
        line_starts_seen.sort_unstable();
        for line in line_starts_seen {
            let Some(text) = rope.line_text(line) else {
                continue;
            };
            let body = text.trim_start_matches([' ', '\t']);
            if body.is_empty() {
                continue;
            }
            let at = rope.line_start_byte(line).unwrap_or_default() + text.len() - body.len();
            let remove = body
                .strip_prefix(prefix)
                .map(|s| prefix.len() + usize::from(!prefix.ends_with(' ') && s.starts_with(' ')));
            lines.push((at, remove));
        }
        if lines.is_empty() {
            return Ok(false);
        }
        let is_uncomment = lines.iter().all(|(_, n)| n.is_some());
        if is_uncomment {
            let ranges: Vec<Range<usize>> = lines
                .iter()
                .map(|&(at, n)| at..(at + n.unwrap_or(0)))
                .collect();
            let empty_proposed = vec![String::new(); ranges.len()];
            if matches!(
                self.evaluate_hook_decision(
                    BeforeInputKind::DeleteContent,
                    "",
                    &ranges,
                    &empty_proposed,
                ),
                BeforeInputDecision::Reject
            ) || matches!(self.before_input_policy, BeforeInputPolicy::Custom(_))
            {
                return Ok(false);
            }
            let old_rope = self.document.rope().clone();
            let inverse = self.document.toggle_line_comment(raw_prefix, time_ms)?;
            let forward_desc = inverse.desc().invert();
            self.sync_after_edit(&old_rope, &forward_desc);
            return Ok(true);
        }

        let insert_prefix = if prefix.ends_with(' ') {
            prefix.to_owned()
        } else {
            format!("{prefix} ")
        };
        let ranges: Vec<Range<usize>> = lines.iter().map(|&(at, _)| at..at).collect();
        let proposed = vec![insert_prefix.clone(); ranges.len()];
        let custom_insert = match self.evaluate_hook_decision(
            BeforeInputKind::InsertReplacement,
            &insert_prefix,
            &ranges,
            &proposed,
        ) {
            BeforeInputDecision::Accept => None,
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(rep) => Some(rep.as_str().to_owned()),
        };
        let effective_proposed = if let Some(ref custom) = custom_insert {
            vec![custom.clone(); ranges.len()]
        } else {
            proposed.clone()
        };
        let Some(final_texts) = self.enforce_policy_on_edits(&ranges, effective_proposed) else {
            return Ok(false);
        };
        if custom_insert.is_none() && final_texts == proposed {
            let old_rope = self.document.rope().clone();
            let inverse = self.document.toggle_line_comment(raw_prefix, time_ms)?;
            let forward_desc = inverse.desc().invert();
            self.sync_after_edit(&old_rope, &forward_desc);
            Ok(true)
        } else {
            let old_rope = self.document.rope().clone();
            let edits: Vec<TextEdit<'_>> = ranges
                .iter()
                .zip(&final_texts)
                .map(|(r, s)| TextEdit::replace(r.start, r.end, s))
                .collect();
            let changes = ChangeSet::from_edits(old_rope.len_bytes(), edits.iter().copied())?;
            let next_sel = crate::selection::map_post_edit_selections(
                &old_rope,
                &edits,
                changes.desc(),
                self.document.selection(),
                crate::MapAssoc::After,
            );
            let _ = self.document.apply_change_set(
                &changes,
                next_sel,
                time_ms,
                crate::HistoryGroupKind::Isolated,
            )?;
            self.sync_after_edit(&old_rope, changes.desc());
            Ok(true)
        }
    }

    /// Undoes the latest grouped transaction in `UndoHistory`, incrementally updating folds,
    /// extents, diagnostics, syntax state, and shaped-line caches via the applied [`ChangeDesc`].
    pub fn undo(&mut self) -> Result<bool, ChangeError> {
        self.cancel_preedit();
        let old_rope = self.document.rope().clone();
        let Some(desc) = self.document.undo_with_desc()? else {
            return Ok(false);
        };
        self.sync_edit(&old_rope, &desc, ide::EditMapping::History);
        Ok(true)
    }

    /// Redoes the latest undone transaction in `UndoHistory`, incrementally updating folds,
    /// extents, diagnostics, syntax state, and shaped-line caches via the applied [`ChangeDesc`].
    pub fn redo(&mut self) -> Result<bool, ChangeError> {
        self.cancel_preedit();
        let old_rope = self.document.rope().clone();
        let Some(desc) = self.document.redo_with_desc()? else {
            return Ok(false);
        };
        self.sync_edit(&old_rope, &desc, ide::EditMapping::History);
        Ok(true)
    }

    /// Applies an explicit [`ChangeSet`] and updates incremental caches.
    pub fn apply_change_set(
        &mut self,
        changes: &ChangeSet,
        next_selection: SelectionSet,
        time_ms: u64,
        group_kind: crate::HistoryGroupKind,
    ) -> Result<ChangeSet, ChangeError> {
        self.cancel_preedit();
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
            self.restore_cached_unfolded_heights();
            self.clamp_scroll_to_extents();
        }
    }

    fn sync_after_edit(&mut self, old_rope: &Rope, desc: &ChangeDesc) {
        self.sync_edit(old_rope, desc, ide::EditMapping::Ordinary);
    }

    fn sync_edit(&mut self, old_rope: &Rope, desc: &ChangeDesc, mapping: ide::EditMapping<'_>) {
        if desc.is_empty() {
            return;
        }
        self.cancel_preedit();
        let delta = self.viewport.apply_change_desc(
            old_rope,
            self.document.rope(),
            desc,
            self.document.revision(),
        );
        self.scroll_y = (self.scroll_y + delta).max(0.0);

        let earliest_line = desc
            .line_runs(old_rope, self.document.rope(), false)
            .and_then(|runs| runs.first().map(|(_, new_run)| new_run.start))
            .unwrap_or(0);
        self.syntax_checkpoints.invalidate_from(earliest_line);

        let new_line_count = self.document.rope().line_count();
        self.scratch_dirty_lines.clear();
        if new_line_count <= MAX_INLINE_HIGHLIGHT_LINES {
            let tokenizer = GrammarTokenizer::new(&*self.grammar);
            let theme = self.theme;
            if self.highlight_active {
                self.highlight.apply_change_desc_dirty(
                    self.document.rope(),
                    desc,
                    &tokenizer,
                    |k| theme.syntax_decoration(k),
                    &mut self.scratch_dirty_lines,
                );
            } else {
                self.highlight
                    .rebuild(self.document.rope(), &tokenizer, |k| {
                        theme.syntax_decoration(k)
                    });
                self.highlight_active = true;
                self.scratch_dirty_lines.push(earliest_line..new_line_count);
            }
        } else {
            if self.highlight_active {
                self.highlight = HighlightState::default();
                self.highlight_active = false;
            }
        }

        self.shaped_cache.apply_change_desc(
            old_rope,
            self.document.rope(),
            desc,
            &self.scratch_dirty_lines,
        );
        if !self.highlight_active {
            // Evict any surviving cached line after `earliest_line` whose incoming lexical state
            // shifted due to an edit (e.g., opening/closing a multi-line comment in a >2048-line doc).
            let mut any_evicted = false;
            for i in 0..self.shaped_cache.slots.len() {
                let (occupied, line_index, cached_state) = {
                    let s = &self.shaped_cache.slots[i];
                    (s.occupied, s.line_index, s.syntax_state_in)
                };
                if occupied && line_index >= earliest_line && line_index < new_line_count {
                    let next_state = self.incoming_syntax_state(line_index);
                    if cached_state != next_state {
                        self.shaped_cache.slots[i].occupied = false;
                        any_evicted = true;
                    }
                }
            }
            if any_evicted {
                self.shaped_cache.rebuild_index();
            }
        }

        self.prepared_overflow.clear();
        self.recompute_max_content_width();
        self.sync_ide_after_edit(old_rope, desc, mapping);
        if new_line_count <= MAX_STRUCTURAL_FOLD_LINES {
            self.refresh_structural_folds();
        } else {
            self.structural_folds.clear();
            self.folds_doc_revision = 0;
        }
        self.cached_bracket_key = None;
        self.caret_blink_visible = true;
        self.clamp_scroll_to_extents();
    }

    fn apply_per_cursor_replacements(
        &mut self,
        ranges: &[Range<usize>],
        texts: &[String],
        custom_advances: Option<&[usize]>,
        time_ms: u64,
        group_kind: crate::HistoryGroupKind,
    ) -> Result<bool, ChangeError> {
        let old_rope = self.document.rope().clone();
        self.unfold_at_selections();
        let mut edits = Vec::with_capacity(ranges.len());
        let mut carets = Vec::with_capacity(ranges.len());
        let mut inserted = 0usize;
        let mut removed = 0usize;
        for (i, (r, s)) in ranges.iter().zip(texts).enumerate() {
            let adv = custom_advances
                .and_then(|a| a.get(i).copied())
                .unwrap_or(s.len())
                .min(s.len());
            carets.push(r.start - removed + inserted + adv);
            inserted += s.len();
            removed += r.end - r.start;
            edits.push(TextEdit::replace(r.start, r.end, s));
        }
        let changes = ChangeSet::from_edits(old_rope.len_bytes(), edits)?;
        let primary_idx = self
            .document
            .selection()
            .primary_index()
            .min(carets.len().saturating_sub(1));
        // Positions refer to the new document. EditorDocument snaps after applying the edit.
        let next_sel = SelectionSet::normalize_tagged_heap(
            carets
                .into_iter()
                .enumerate()
                .map(|(i, pos)| (SelectionRange::caret(pos), i == primary_idx))
                .collect(),
        );
        let _ = self
            .document
            .apply_change_set(&changes, next_sel, time_ms, group_kind)?;
        self.sync_edit(
            &old_rope,
            changes.desc(),
            ide::EditMapping::Parallel(ranges, texts),
        );
        Ok(true)
    }

    fn allow_deletion_hook(&self, kind: BeforeInputKind) -> bool {
        if matches!(self.before_input_policy, BeforeInputPolicy::Custom(_)) {
            return false;
        }
        let ranges: Vec<Range<usize>> = self
            .document
            .selection()
            .ranges()
            .iter()
            .map(|r| r.range())
            .collect();
        let empty = vec![String::new(); ranges.len()];
        !matches!(
            self.evaluate_hook_decision(kind, "", &ranges, &empty),
            BeforeInputDecision::Reject
        )
    }

    fn evaluate_hook_for_text(&self, kind: BeforeInputKind, data: &str) -> Option<String> {
        let Some(hook) = &self.before_input_hook else {
            return Some(data.to_owned());
        };
        let inserted_scalars = data
            .chars()
            .count()
            .saturating_mul(self.document.selection().len());
        self.invoke_hook(hook.as_ref(), kind, data, inserted_scalars)
    }

    fn evaluate_hook_for_paste(&self, clipboard: &str) -> Option<String> {
        let Some(hook) = &self.before_input_hook else {
            return Some(clipboard.to_owned());
        };
        let cursor_count = self.document.selection().len();
        let inserted_scalars =
            match crate::selection::distribute_paste_lines(clipboard, cursor_count) {
                Some(lines) => lines
                    .iter()
                    .fold(0usize, |acc, s| acc.saturating_add(s.chars().count())),
                None => clipboard.chars().count().saturating_mul(cursor_count),
            };
        self.invoke_hook(
            hook.as_ref(),
            BeforeInputKind::InsertPaste,
            clipboard,
            inserted_scalars,
        )
    }

    fn invoke_hook(
        &self,
        hook: &EditorBeforeInputFn,
        kind: BeforeInputKind,
        data: &str,
        inserted_scalars: usize,
    ) -> Option<String> {
        let rope = self.document.rope();
        let mut replaced_scalars = 0usize;
        for r in self.document.selection().ranges() {
            if let Ok(slice) = rope.slice(r.range()) {
                for chunk in slice.chunks() {
                    replaced_scalars = replaced_scalars.saturating_add(chunk.chars().count());
                }
            }
        }
        let event = EditorBeforeInputEvent {
            kind,
            data,
            doc_len_bytes: rope.len_bytes(),
            doc_len_scalars: rope.len_chars(),
            replaced_scalars,
            inserted_scalars,
        };
        match hook(&event) {
            BeforeInputDecision::Accept => Some(data.to_owned()),
            BeforeInputDecision::Reject => None,
            BeforeInputDecision::Replace(rep) => Some(rep.as_str().to_owned()),
        }
    }

    fn evaluate_hook_decision(
        &self,
        kind: BeforeInputKind,
        data: &str,
        ranges: &[Range<usize>],
        proposed: &[String],
    ) -> BeforeInputDecision {
        let Some(hook) = &self.before_input_hook else {
            return BeforeInputDecision::Accept;
        };
        let rope = self.document.rope();
        let mut replaced_scalars = 0usize;
        for r in ranges {
            if let Ok(slice) = rope.slice(r.clone()) {
                for chunk in slice.chunks() {
                    replaced_scalars = replaced_scalars.saturating_add(chunk.chars().count());
                }
            }
        }
        let inserted_scalars: usize = proposed.iter().map(|s| s.chars().count()).sum();
        let event = EditorBeforeInputEvent {
            kind,
            data,
            doc_len_bytes: rope.len_bytes(),
            doc_len_scalars: rope.len_chars(),
            replaced_scalars,
            inserted_scalars,
        };
        hook(&event)
    }

    fn enforce_policy_on_edits(
        &self,
        ranges: &[Range<usize>],
        proposed: Vec<String>,
    ) -> Option<Vec<String>> {
        match &self.before_input_policy {
            BeforeInputPolicy::AllowAll => Some(proposed),
            BeforeInputPolicy::Custom(_) => None,
            BeforeInputPolicy::Charset {
                charset,
                mode,
                max_scalars,
            } => evaluate_charset_policy_on_edits(
                self.document.rope(),
                ranges,
                proposed,
                *charset,
                *mode,
                *max_scalars,
            ),
            _ => None,
        }
    }

    // ------------------------------------------------------------------------
    // Windowed IME & AccessKit Projection (O(viewport), strictly <= max_window_bytes)
    // ------------------------------------------------------------------------

    fn invalidate_composition_lines(&mut self, range: Range<usize>) {
        let start = self
            .rope()
            .byte_to_line(range.start.min(self.rope().len_bytes()));
        let end = self
            .rope()
            .byte_to_line(range.end.min(self.rope().len_bytes()));
        self.shaped_cache.invalidate_lines(start..=end);
        let row = self.viewport.folds().doc_line_to_visible(start);
        self.viewport.extents_mut().clear_line_height(row);
        self.prepared_overflow.clear();
        self.ime_preedit_epoch = self.ime_preedit_epoch.wrapping_add(1);
    }

    fn cancel_preedit(&mut self) {
        if let Some(old) = self.ime_preedit.take() {
            self.invalidate_composition_lines(old.replace_range());
            self.ime_joined = None;
            if let Some(original) = self.ime_saved_folds.take() {
                let delta = self
                    .viewport
                    .update_folds_anchored(|folds| *folds = original);
                self.scroll_y = (self.scroll_y + delta).max(0.0);
                self.restore_cached_unfolded_heights();
            }
            self.ime_preedit_doc_revision = 0;
        }
    }

    /// Updates the active composition without changing the document or its undo history.
    /// The original selection remains bound until cancellation or an isolated commit.
    pub fn ime_set_preedit(&mut self, preedit: Option<ActivePreedit>) {
        let Some(pre) = preedit else {
            self.cancel_preedit();
            return;
        };
        self.ime_begin_or_update(pre);
    }

    /// Last issued generation. A canceled or committed generation is no longer active.
    #[must_use]
    pub const fn composition_generation(&self) -> u64 {
        self.composition_generation
    }

    /// Starts or updates a composition, returning the token for its asynchronous commit.
    /// Empty preedit text keeps the composition live. Use `ime_set_preedit(None)` to cancel.
    pub fn ime_begin_or_update(&mut self, mut pre: ActivePreedit) -> u64 {
        let rev = self.document.revision();
        let range = if pre.explicit_replace_range().is_none()
            && let Some(old) = &self.ime_preedit
            && self.ime_preedit_doc_revision == rev
            && old.anchor_byte == pre.anchor_byte
        {
            old.replace_range()
        } else {
            pre.snapped_range(self.rope(), self.selection().primary())
        };
        pre = pre.with_replace_range(range.clone());
        let cur_s =
            fret_core::text::grapheme_floor(&pre.text, pre.cursor_utf8.start.min(pre.text.len()));
        let cur_e =
            fret_core::text::grapheme_ceil(&pre.text, pre.cursor_utf8.end.min(pre.text.len()))
                .max(cur_s);
        pre.cursor_utf8 = cur_s..cur_e;

        if !self
            .ime_preedit
            .as_ref()
            .is_some_and(|old| old.replace_range() == range && self.ime_preedit_doc_revision == rev)
        {
            self.cancel_preedit();
            self.composition_generation = self.composition_generation.wrapping_add(1);
            let start = self.rope().byte_to_line(range.start);
            let end = self.rope().byte_to_line(range.end);
            if !range.is_empty() {
                // Share the unchanged subtrees. No inverse buffer or copy of swallowed lines.
                let (left, tail) = self
                    .rope()
                    .clone()
                    .split_at_byte(range.start)
                    .expect("snapped start");
                let (_, right) = tail.split_at_byte(range.len()).expect("snapped end");
                // Keep only the two surviving fragments. Concatenating the full document
                // could turn separate CR and LF terminators into a new CRLF at the splice.
                let line_start = self.rope().line_start_byte(start).unwrap();
                let line_end = self.rope().line_content_range(end).unwrap().end;
                let (_, prefix) = left.split_at_byte(line_start).unwrap();
                let (suffix, _) = right.split_at_byte(line_end - range.end).unwrap();
                self.ime_joined = Some(Rope::concat(prefix, suffix));
            }
            if start < end || self.viewport.folds().is_line_hidden(start) {
                let original = self.viewport.folds().clone();
                let delta = self.viewport.update_folds_anchored(|folds| {
                    folds.fold_all(
                        original
                            .ranges()
                            .filter(|r| r.end_line < start || r.start_line > end)
                            .chain([FoldRange::new(start, end)]),
                    );
                });
                self.ime_saved_folds = Some(original);
                self.scroll_y = (self.scroll_y + delta).max(0.0);
            }
        }
        self.invalidate_composition_lines(range);
        self.ime_preedit = Some(pre);
        self.ime_preedit_doc_revision = rev;
        self.composition_generation
    }

    /// Borrows the currently active IME preedit composition, if any.
    #[inline]
    #[must_use]
    pub fn active_preedit(&self) -> Option<&ActivePreedit> {
        self.ime_preedit.as_ref()
    }

    /// Commits only if the named composition is still active. Stale events leave any
    /// newer composition and the document untouched.
    pub fn ime_commit_for_generation(
        &mut self,
        generation: u64,
        text: &str,
        time_ms: u64,
    ) -> Result<bool, ChangeError> {
        if self.ime_preedit.is_none() || self.composition_generation != generation {
            return Ok(false);
        }
        self.ime_commit(text, time_ms)
    }

    /// Commits finalized IME text at the verified preedit replacement anchor (never duplicating
    /// across unrelated secondary multi-cursors) through [`BeforeInputPolicy`], clearing active
    /// preedit state.
    pub fn ime_commit(&mut self, text: &str, time_ms: u64) -> Result<bool, ChangeError> {
        let target_range = if let Some(pre) = &self.ime_preedit {
            let valid = self.ime_preedit_doc_revision == self.document.revision();
            let range = pre.replace_range();
            self.cancel_preedit();
            if !valid {
                return Ok(false);
            }
            range
        } else {
            self.document.selection().primary().range()
        };

        let linked = self.snippet.linked(self.selection())
            && self.selection().primary().range() == target_range;
        let ranges = if linked {
            self.selection().iter().map(|r| r.range()).collect()
        } else {
            vec![target_range.clone()]
        };
        let proposed_initial = vec![text.to_owned(); ranges.len()];
        let effective = match self.evaluate_hook_decision(
            BeforeInputKind::InsertFromComposition,
            text,
            &ranges,
            &proposed_initial,
        ) {
            BeforeInputDecision::Accept => text.to_owned(),
            BeforeInputDecision::Reject => return Ok(false),
            BeforeInputDecision::Replace(rep) => rep.as_str().to_owned(),
        };
        let Some(final_texts) =
            self.enforce_policy_on_edits(&ranges, vec![effective; ranges.len()])
        else {
            return Ok(false);
        };
        if linked {
            // A shared scalar limit may strip only the last mirror. Never split a linked edit.
            if !final_texts.windows(2).all(|w| w[0] == w[1]) {
                return Ok(false);
            }
            return self.apply_per_cursor_replacements(
                &ranges,
                &final_texts,
                None,
                time_ms,
                crate::HistoryGroupKind::Isolated,
            );
        }
        let committed = final_texts.into_iter().next().unwrap_or_default();

        let old_rope = self.document.rope().clone();
        let delta = self.viewport.update_folds_anchored(|folds| {
            folds.unfold_containing(&old_rope, target_range.start);
            folds.unfold_containing(&old_rope, target_range.end);
        });
        self.scroll_y = (self.scroll_y + delta).max(0.0);
        let edit = TextEdit::replace(target_range.start, target_range.end, &committed);
        let changes = ChangeSet::from_edits(old_rope.len_bytes(), [edit])?;
        let next_caret = target_range.start + committed.len();
        let next_sel = SelectionSet::single(SelectionRange::caret(next_caret));
        let _ = self.document.apply_change_set(
            &changes,
            next_sel,
            time_ms,
            crate::HistoryGroupKind::Isolated,
        )?;
        self.sync_after_edit(&old_rope, changes.desc());
        Ok(true)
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
        let composition_rect = self
            .active_preedit_composition_rect(text_cache)
            .or_else(|| {
                self.ime_preedit.as_ref().map(|pre| {
                    let w = ((pre.text.chars().count().max(1) as f32) * self.mono_advance)
                        .max(self.mono_advance);
                    Rect::new(caret_rect.x, caret_rect.y, w, caret_rect.height)
                })
            });
        let visible_bytes = self.viewport.window_bytes();
        let active_preedit = (self.ime_preedit_doc_revision == self.document.revision())
            .then_some(self.ime_preedit.as_ref())
            .flatten();
        WindowedImeSnapshot::project(
            WindowedImeRequest::new(
                self.document.rope(),
                self.document.revision(),
                self.document.selection().primary(),
            )
            .with_visible_bytes(visible_bytes)
            .with_caret_rect(caret_rect)
            .with_preedit(active_preedit, composition_rect)
            .with_config(self.config.projection),
        )
    }

    /// Projects a bounded [`WindowedA11yProjection`] (IME snapshot + AccessKit-ready
    /// [`WindowedTextRun`]s) strictly bounded in bytes and run count even on a 100k-line [`Rope`].
    ///
    /// Guarantees:
    /// - Strictly honors `config.projection.max_runs` (`0` emits zero runs);
    /// - Prioritizes the active caret run when `max_runs` caps the total emitted runs;
    /// - Splits lines with `> 255` graphemes into consecutive contiguous runs so
    ///   `sum(character_lengths) == window_bytes.len()` ALWAYS holds;
    /// - Projects final display text (including spliced active IME preedit) with BiDi direction
    ///   detection and explicit zero-width runs for empty lines & trailing EOF empty lines;
    /// - Never materializes an ultra-long line outside the bounded projection window.
    pub fn project_windowed_a11y(
        &mut self,
        text_cache: &mut TextLayoutCache,
    ) -> WindowedA11yProjection {
        self.ensure_font_metrics(text_cache);
        let ime = self.project_windowed_ime(text_cache);
        let max_runs = self.config.projection.max_runs;
        if max_runs == 0 {
            return WindowedA11yProjection::new(ime, Vec::new());
        }

        let win_rope = ime.window_rope_bytes();
        let preedit_win = ime.preedit_window_bytes();
        let pre_anchor_rope = ime.preedit_replace_rope_bytes().map(|r| r.start);
        let win_text = ime.window_text();
        let regions = self.layout_regions();
        let code_origin_x =
            regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;

        let total_lines = self.document.rope().line_count();
        let mut runs = Vec::new();
        if total_lines > 0 && win_rope.start <= win_rope.end {
            let first_line = self.document.rope().byte_to_line(win_rope.start);
            // Use `win_rope.end` (not `end - 1`) so trailing EOF empty lines after `\n` are kept!
            let last_line = self.document.rope().byte_to_line(win_rope.end);
            let primary_head = pre_anchor_rope
                .unwrap_or(self.document.selection().primary().head)
                .min(self.rope().len_bytes());
            let caret_line = self
                .document
                .rope()
                .byte_to_line(primary_head)
                .clamp(first_line, last_line);

            let vis_first = self.viewport.folds().doc_line_to_visible(first_line);
            let vis_last = self.viewport.folds().doc_line_to_visible(last_line);
            let vis_caret = self
                .viewport
                .folds()
                .doc_line_to_visible(caret_line)
                .clamp(vis_first, vis_last);
            let vis_lo = vis_caret.saturating_sub(max_runs).max(vis_first);
            let vis_hi = vis_caret.saturating_add(max_runs).min(vis_last);

            for vis_row in vis_lo..=vis_hi {
                let doc_line = self.viewport.folds().visible_line_to_doc(vis_row);
                if doc_line < first_line || doc_line > last_line {
                    continue;
                }
                let Some(mut line_full) = self.document.rope().line_range(doc_line) else {
                    continue;
                };
                let Some(mut line_content) = self.document.rope().line_content_range(doc_line)
                else {
                    continue;
                };
                if let Some(pre) = &self.ime_preedit
                    && pre_anchor_rope == Some(pre.anchor_byte)
                    && doc_line == caret_line
                {
                    let end_line = self.rope().byte_to_line(pre.replace_range().end);
                    line_full.end = self.rope().line_range(end_line).unwrap().end;
                    line_content.end = self.rope().line_content_range(end_line).unwrap().end;
                }
                let clamped_rope_start = line_full.start.max(win_rope.start);
                let clamped_rope_end = line_content.end.min(win_rope.end);
                if clamped_rope_start > clamped_rope_end {
                    continue;
                }
                let line_has_preedit = pre_anchor_rope
                    .is_some_and(|a| a >= clamped_rope_start && a <= clamped_rope_end);
                // Avoid emitting a spurious empty run when the window stops right after the
                // preceding line's newline on a non-caret, non-EOF line with no preedit.
                if clamped_rope_start == clamped_rope_end
                    && clamped_rope_start == win_rope.end
                    && !line_has_preedit
                    && doc_line != caret_line
                    && doc_line + 1 < total_lines
                {
                    continue;
                }

                let (Some(line_win_start), Some(line_win_end)) = (
                    ime.run_edge(clamped_rope_start, false),
                    ime.run_edge(clamped_rope_end, true),
                ) else {
                    continue;
                };
                if line_win_end < line_win_start {
                    continue;
                }

                // Shape the exact slice covering the active caret or projected window slice!
                let target_rel = if doc_line == caret_line {
                    primary_head.saturating_sub(line_full.start)
                } else {
                    clamped_rope_start.saturating_sub(line_full.start)
                };
                let slot_idx = self.ensure_line_shaped(
                    doc_line,
                    SliceTarget::TargetByte(target_rel),
                    text_cache,
                );
                let line_top = regions.code_rect.y
                    + (self.viewport.extents().line_offset(vis_row) - self.scroll_y) as f32;
                let shaped = &self.shaped_cache.slots[slot_idx];
                let vl_count = shaped.visual_lines.len().max(1);
                let mut cursor_win = line_win_start;

                for (vi, vl) in shaped.visual_lines.iter().enumerate() {
                    let is_last_vl = vi + 1 == vl_count;
                    let vl_win_start = cursor_win;
                    let vl_win_end = if is_last_vl {
                        line_win_end
                    } else if let (Some(raw), Some(pre)) = (vl.preedit_end, &preedit_win) {
                        let visible = raw.saturating_sub(ime.preedit_clip_start()).min(pre.len());
                        (pre.start + visible).clamp(vl_win_start, line_win_end)
                    } else {
                        let vl_rope_end = (line_full.start + vl.line_bytes.end)
                            .clamp(clamped_rope_start, clamped_rope_end);
                        let Some(end) = ime.run_edge(vl_rope_end, true) else {
                            continue;
                        };
                        end.clamp(vl_win_start, line_win_end)
                    };
                    cursor_win = vl_win_end;
                    if vl_win_start == vl_win_end
                        && !vl.display_bytes.is_empty()
                        && ime.is_preedit_clipped()
                        && line_has_preedit
                    {
                        continue;
                    }

                    let vl_rope_start = ime
                        .window_byte_to_rope_byte(vl_win_start)
                        .unwrap_or(clamped_rope_start);
                    let vl_rope_end = ime
                        .window_byte_to_rope_byte(vl_win_end)
                        .unwrap_or(clamped_rope_end)
                        .max(vl_rope_start);
                    let run_left = code_origin_x + shaped.slice_origin_x + vl.bounds.x;
                    let has_hard_break = (is_last_vl && line_full.end > line_content.end)
                        || win_text[vl_win_start..vl_win_end].ends_with(['\r', '\n']);

                    // Explicit zero-width run for empty lines & trailing EOF empty lines!
                    if vl_win_start == vl_win_end {
                        runs.push(WindowedTextRun {
                            doc_line,
                            visual_line: vi,
                            window_bytes: vl_win_start..vl_win_end,
                            rope_bytes: vl_rope_start..vl_rope_end,
                            bounds: Rect::new(
                                run_left,
                                line_top + vl.bounds.y,
                                vl.bounds.width,
                                vl.bounds.height,
                            ),
                            direction: TextDirection::Ltr,
                            character_lengths: Vec::new(),
                            character_positions: Vec::new(),
                            character_widths: Vec::new(),
                            word_starts: Vec::new(),
                            hard_break: has_hard_break,
                        });
                        continue;
                    }

                    // Split visual lines exceeding 255 grapheme entries into contiguous runs so
                    // `sum(character_lengths) == window_bytes.len()` holds strictly for EVERY run!
                    let mut chunk_start = vl_win_start;
                    while chunk_start < vl_win_end {
                        let mut character_lengths = Vec::new();
                        let mut character_positions = Vec::new();
                        let mut character_widths = Vec::new();
                        let mut pos = chunk_start;
                        let mut chunk_left = f32::INFINITY;
                        let mut chunk_right = f32::NEG_INFINITY;

                        while pos < vl_win_end {
                            let next = fret_core::text::next_grapheme_boundary(win_text, pos)
                                .min(vl_win_end);
                            let g_len = next.saturating_sub(pos);
                            if g_len == 0 {
                                break;
                            }
                            let entries_needed = if g_len <= usize::from(u8::MAX) {
                                1
                            } else {
                                win_text[pos..next].chars().count().max(1)
                            };
                            if !character_lengths.is_empty()
                                && character_lengths.len() + entries_needed > usize::from(u8::MAX)
                            {
                                break;
                            }

                            let x0 = window_byte_x_in_shaped(
                                pos,
                                line_full.start,
                                &ime,
                                shaped,
                                EditorAffinity::Downstream,
                            );
                            // The downstream position after a hard break belongs to another row.
                            let x1 = if win_text[pos..next].starts_with(['\r', '\n']) {
                                x0
                            } else {
                                window_byte_x_in_shaped(
                                    next,
                                    line_full.start,
                                    &ime,
                                    shaped,
                                    EditorAffinity::Upstream,
                                )
                            };
                            let screen_x0 = code_origin_x + x0.min(x1);
                            let screen_x1 = code_origin_x + x0.max(x1);
                            let width = (screen_x1 - screen_x0).max(0.0);
                            chunk_left = chunk_left.min(screen_x0);
                            chunk_right = chunk_right.max(screen_x1);

                            if let Ok(len_u8) = u8::try_from(g_len) {
                                character_lengths.push(len_u8);
                                character_positions.push((screen_x0 - run_left).max(0.0));
                                character_widths.push(width);
                                pos = next;
                            } else {
                                let mut emitted_bytes = 0usize;
                                for (ci, ch) in win_text[pos..next].chars().enumerate() {
                                    if character_lengths.len() >= usize::from(u8::MAX) {
                                        break;
                                    }
                                    character_lengths.push(ch.len_utf8() as u8);
                                    character_positions.push((screen_x0 - run_left).max(0.0));
                                    character_widths.push(if ci == 0 { width } else { 0.0 });
                                    emitted_bytes += ch.len_utf8();
                                }
                                if emitted_bytes == 0 {
                                    break;
                                }
                                pos += emitted_bytes;
                            }
                        }

                        if pos == chunk_start {
                            break;
                        }
                        let chunk_end = pos;
                        let chunk_text = &win_text[chunk_start..chunk_end];
                        let word_starts =
                            compute_cluster_word_starts(chunk_text, &character_lengths);
                        let direction = detect_run_direction(chunk_text);
                        let chunk_rope_start = ime
                            .window_byte_to_rope_byte(chunk_start)
                            .unwrap_or(vl_rope_start);
                        let chunk_rope_end = ime
                            .window_byte_to_rope_byte(chunk_end)
                            .unwrap_or(vl_rope_end)
                            .max(chunk_rope_start);
                        let (bounds_x, bounds_w) =
                            if chunk_left.is_finite() && chunk_right.is_finite() {
                                let rel_shift = chunk_left - run_left;
                                if rel_shift > 0.0 {
                                    for p in &mut character_positions {
                                        *p = (*p - rel_shift).max(0.0);
                                    }
                                }
                                (chunk_left, (chunk_right - chunk_left).max(0.0))
                            } else {
                                (run_left, vl.bounds.width)
                            };
                        runs.push(WindowedTextRun {
                            doc_line,
                            visual_line: vi,
                            window_bytes: chunk_start..chunk_end,
                            rope_bytes: chunk_rope_start..chunk_rope_end,
                            bounds: Rect::new(
                                bounds_x,
                                line_top + vl.bounds.y,
                                bounds_w,
                                vl.bounds.height,
                            ),
                            direction,
                            character_lengths,
                            character_positions,
                            character_widths,
                            word_starts,
                            hard_break: has_hard_break && chunk_end == vl_win_end,
                        });
                        chunk_start = chunk_end;
                    }
                }
            }
        }

        // Prioritize the run covering the active caret focus when `runs.len() > max_runs`!
        if runs.len() > max_runs {
            let focus_win = ime.selection_focus_window_byte();
            let focus_idx = focus_win
                .and_then(|fb| {
                    runs.iter()
                        .position(|r| fb >= r.window_bytes.start && fb <= r.window_bytes.end)
                })
                .unwrap_or(0);
            let start = focus_idx
                .saturating_sub(max_runs / 2)
                .min(runs.len() - max_runs);
            runs = runs.drain(start..(start + max_runs)).collect();
        }

        WindowedA11yProjection::new(ime, runs)
    }

    /// Creates a [`PaintOverlay`] adapter that paints a frame prepared with
    /// [`Self::prepare_frame`] using the host's shared [`TextLayoutCache`] without borrowing a
    /// second cache or clobbering the host [`DrawList`]'s [`FontScope`].
    pub fn prepared_overlay(&mut self, node: NodeId) -> EditorViewportOverlay<'_> {
        EditorViewportOverlay {
            surface: self,
            node,
            text_source: OverlayTextSource::Prepared,
        }
    }

    /// Creates a [`PaintOverlay`] adapter binding this surface to a mounted `UiTree` host node.
    ///
    /// When the host `UiTree` also contains `NodeKind::Text` nodes, prefer calling
    /// [`Self::prepare_frame`] with the host's `&mut TextLayoutCache` followed by
    /// [`Self::prepared_overlay`] so both host text and editor text share a single [`FontScope`].
    pub fn overlay<'a>(
        &'a mut self,
        node: NodeId,
        text_cache: &'a mut TextLayoutCache,
    ) -> EditorViewportOverlay<'a> {
        EditorViewportOverlay {
            surface: self,
            node,
            text_source: OverlayTextSource::Borrowed(text_cache),
        }
    }
}

enum OverlayTextSource<'a> {
    Prepared,
    Borrowed(&'a mut TextLayoutCache),
}

/// [`PaintOverlay`] host bridge connecting [`EditorViewportSurface`] to
/// `fret_core::paint::extract_draw_list_with_overlay`.
pub struct EditorViewportOverlay<'a> {
    surface: &'a mut EditorViewportSurface,
    node: NodeId,
    text_source: OverlayTextSource<'a>,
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
            match &mut self.text_source {
                OverlayTextSource::Prepared => {
                    self.surface
                        .paint_prepared_inner(context.bounds, context.opacity, false, out);
                }
                OverlayTextSource::Borrowed(text_cache) => {
                    self.surface.prepare_frame(context.bounds, text_cache);
                    self.surface
                        .paint_prepared_inner(context.bounds, context.opacity, false, out);
                }
            }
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

fn window_byte_x_in_shaped(
    win_byte: usize,
    line_start_byte: usize,
    ime: &WindowedImeSnapshot,
    shaped: &CachedShapedLine,
    affinity: EditorAffinity,
) -> f32 {
    if let Some(p_range) = ime.preedit_window_bytes()
        && win_byte >= p_range.start
        && win_byte <= p_range.end
    {
        return shaped
            .preedit_x_and_line(
                ime.preedit_clip_start() + win_byte - p_range.start,
                affinity,
            )
            .1;
    }
    let rope_byte = ime
        .window_byte_to_rope_byte(win_byte)
        .unwrap_or(line_start_byte);
    let line_rel = rope_byte.saturating_sub(line_start_byte);
    shaped.caret_x_and_line(line_rel, affinity).1
}

/// Bounded streaming recovery of multi-line / single-line comment & string lexical state across
/// `prefix_len` bytes of a long line without ever materializing the full line into a `String`.
fn recover_line_prefix_lexical_state(
    rope: &Rope,
    grammar: &dyn LanguageGrammar,
    line_start: usize,
    prefix_len: usize,
    initial_state: u64,
    scratch: &mut String,
) -> (u64, bool, Option<u8>) {
    const CHUNK_BUDGET: usize = 4_096;
    let line_comment = grammar.line_comment();
    let end_abs = line_start.saturating_add(prefix_len).min(rope.len_bytes());
    let mut pos = line_start;
    let mut state = initial_state;
    let mut open_quote: Option<u8> = None;

    while pos < end_abs {
        let raw_next = pos.saturating_add(CHUNK_BUDGET).min(end_abs);
        let mut next = rope.snap_boundary_floor(raw_next);
        if next <= pos {
            next = rope.snap_boundary_ceil(raw_next).min(end_abs);
            if next <= pos {
                break;
            }
        }
        // Avoid splitting two-byte lexical openers/escapes (`/*`, `*/`, `//`, `\"`, `r#"`).
        if next < end_abs {
            let mut back = 0usize;
            while next > pos && back < 16 {
                let Some(prev) = rope.byte_at(next - 1) else {
                    break;
                };
                if matches!(
                    prev,
                    b'/' | b'*' | b'\\' | b'#' | b'r' | b'b' | b'c' | b'"' | b'\''
                ) {
                    next -= 1;
                    back += 1;
                } else {
                    break;
                }
            }
            next = rope.snap_boundary_floor(next);
            if next <= pos {
                next = rope.snap_boundary_floor(raw_next).max(pos);
            }
        }

        scratch.clear();
        if let Ok(slice) = rope.slice(pos..next) {
            slice.append_to(scratch);
        } else {
            break;
        }
        pos = next;
        if scratch.is_empty() {
            continue;
        }

        let mut scan_from = 0usize;
        if let Some(q) = open_quote {
            let close_end = find_unescaped_quote_end(scratch, q);
            if close_end < scratch.len()
                || (close_end == scratch.len()
                    && scratch.as_bytes().last() == Some(&q)
                    && !ends_with_odd_backslashes(&scratch[..scratch.len() - 1]))
            {
                open_quote = None;
                scan_from = close_end;
            } else {
                continue;
            }
        }

        let piece = &scratch[scan_from..];
        if piece.is_empty() {
            continue;
        }
        let mut last_span: Option<HighlightSpan> = None;
        let prev_state = state;
        state = grammar.tokenize_line(piece, state, &mut |span| {
            last_span = Some(span);
        });
        if state == 0
            && prev_state == 0
            && let Some(last) = last_span
            && last.end == piece.len()
            && let Some(tail) = piece.get(last.range())
        {
            if last.kind == HighlightTokenKind::Comment
                && line_comment.is_some_and(|lc| tail.starts_with(lc))
            {
                return (0, true, None);
            }
            if last.kind == HighlightTokenKind::String {
                let bytes = tail.as_bytes();
                if let Some(&first @ (b'"' | b'\'')) = bytes.first() {
                    let closed = bytes.len() >= 2
                        && bytes.last() == Some(&first)
                        && !ends_with_odd_backslashes(&tail[..tail.len() - 1]);
                    if !closed {
                        open_quote = Some(first);
                    }
                }
            }
        }
    }
    (state, false, open_quote)
}

#[inline]
fn ends_with_odd_backslashes(s: &str) -> bool {
    s.as_bytes()
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}

fn find_unescaped_quote_end(s: &str, quote: u8) -> usize {
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 2;
            while i < b.len() && !s.is_char_boundary(i) {
                i += 1;
            }
            continue;
        }
        if b[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    b.len()
}

fn paste_expanded_bytes(clipboard: &str, cursor_count: usize) -> Option<usize> {
    if let Some(lines) = crate::selection::distribute_paste_lines(clipboard, cursor_count) {
        lines
            .iter()
            .try_fold(0usize, |acc, line| acc.checked_add(line.len()))
    } else {
        cursor_count.checked_mul(clipboard.len())
    }
}

fn build_paste_texts(clipboard: &str, cursor_count: usize) -> Vec<String> {
    if let Some(lines) = crate::selection::distribute_paste_lines(clipboard, cursor_count) {
        lines.into_iter().map(str::to_owned).collect()
    } else {
        vec![clipboard.to_owned(); cursor_count.max(1)]
    }
}

fn compute_smart_newline_payload(
    rope: &Rope,
    a: usize,
    b: usize,
    unit: &str,
    fallback: LineEnding,
) -> (String, usize) {
    let line = rope.byte_to_line(a);
    let mut eol = rope.line_ending(line).unwrap_or_default().as_str();
    if eol.is_empty() {
        eol = if line == 0 {
            fallback.as_str()
        } else {
            rope.line_ending(line - 1).unwrap_or_default().as_str()
        };
    }
    let start = rope.line_start_byte(line).unwrap_or_default();
    let prefix = rope
        .slice(start..a)
        .map_or(std::borrow::Cow::Borrowed(""), |s| s.to_cow());
    let indent = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let mut text = format!("{eol}{indent}");
    let mut advance = text.len();
    if let Some(c @ ('(' | '[' | '{')) = prefix.trim_end().chars().next_back() {
        text.push_str(unit);
        advance = text.len();
        if crate::ergonomics::closing(c) == rope.char_at(b) {
            text.push_str(eol);
            text.push_str(indent);
        }
    }
    (text, advance)
}

fn compute_pair_or_skip_payload(rope: &Rope, a: usize, b: usize, c: char) -> (String, usize, bool) {
    let next = rope.char_at(b);
    let quote = matches!(c, '"' | '\'');
    let escaped = crate::ergonomics::escaped_quote(rope, a, c);
    if a == b
        && !escaped
        && crate::ergonomics::standalone(rope, b, c)
        && (quote || matches!(c, ')' | ']' | '}' | '>'))
    {
        return (String::new(), 1, true);
    }
    if let Some(close) = crate::ergonomics::closing(c)
        && (a != b
            || !escaped
                && !next.is_some_and(is_word_char)
                && !(quote && rope.char_before(a).is_some_and(is_word_char)))
    {
        let mut s = c.to_string();
        if let Ok(body) = rope.slice(a..b) {
            body.append_to(&mut s);
        }
        let advance = s.len();
        s.push(close);
        (s, advance, false)
    } else {
        (c.to_string(), c.len_utf8(), false)
    }
}

struct SurfaceCharsetState {
    charset: InputCharset,
    has_dot: bool,
    seen_minus: bool,
    surviving_starts_with_minus: bool,
    first_surviving_byte: usize,
}

impl SurfaceCharsetState {
    fn new(rope: &Rope, ranges: &[Range<usize>], charset: InputCharset) -> Self {
        let mut has_dot = false;
        let mut surviving_starts_with_minus = false;
        let mut first_surviving_byte = usize::MAX;
        let needs_scan = matches!(charset, InputCharset::Integer | InputCharset::Decimal);
        if needs_scan {
            let doc_len = rope.len_bytes();
            let mut cursor = 0usize;
            for r in ranges {
                let s = r.start.min(doc_len);
                let e = r.end.min(doc_len).max(s);
                if cursor < s {
                    if first_surviving_byte == usize::MAX {
                        first_surviving_byte = cursor;
                        surviving_starts_with_minus = rope.byte_at(cursor) == Some(b'-');
                    }
                    if matches!(charset, InputCharset::Decimal)
                        && !has_dot
                        && let Ok(chunks) = rope.chunks_in(cursor..s)
                    {
                        for chunk in chunks {
                            if chunk.contains('.') {
                                has_dot = true;
                                break;
                            }
                        }
                    }
                }
                cursor = e;
            }
            if cursor < doc_len {
                if first_surviving_byte == usize::MAX {
                    first_surviving_byte = cursor;
                    surviving_starts_with_minus = rope.byte_at(cursor) == Some(b'-');
                }
                if matches!(charset, InputCharset::Decimal)
                    && !has_dot
                    && let Ok(chunks) = rope.chunks_in(cursor..doc_len)
                {
                    for chunk in chunks {
                        if chunk.contains('.') {
                            has_dot = true;
                            break;
                        }
                    }
                }
            }
        }
        Self {
            charset,
            has_dot,
            seen_minus: surviving_starts_with_minus,
            surviving_starts_with_minus,
            first_surviving_byte,
        }
    }

    fn accept(&mut self, at_doc_start: bool, is_first_char_here: bool, ch: char) -> bool {
        let is_signed = matches!(self.charset, InputCharset::Integer | InputCharset::Decimal);
        // Inserting anything before a surviving leading `-` pushes `-` into the middle!
        if is_signed && at_doc_start && self.surviving_starts_with_minus {
            return false;
        }
        match self.charset {
            InputCharset::Any => true,
            InputCharset::AsciiDigits => ch.is_ascii_digit(),
            InputCharset::AsciiAlphanumeric => ch.is_ascii_alphanumeric(),
            InputCharset::Hex => ch.is_ascii_hexdigit(),
            InputCharset::NoWhitespace => !ch.is_whitespace(),
            InputCharset::Predicate(pred) => pred(ch),
            InputCharset::Integer => {
                if ch.is_ascii_digit() {
                    true
                } else if ch == '-' && at_doc_start && is_first_char_here && !self.seen_minus {
                    self.seen_minus = true;
                    true
                } else {
                    false
                }
            }
            InputCharset::Decimal => {
                if ch.is_ascii_digit() {
                    true
                } else if ch == '-' && at_doc_start && is_first_char_here && !self.seen_minus {
                    self.seen_minus = true;
                    true
                } else if ch == '.' && !self.has_dot {
                    self.has_dot = true;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

fn evaluate_charset_policy_on_edits(
    rope: &Rope,
    ranges: &[Range<usize>],
    proposed: Vec<String>,
    charset: InputCharset,
    mode: FilterMode,
    max_scalars: Option<usize>,
) -> Option<Vec<String>> {
    if proposed.iter().all(String::is_empty) {
        return Some(proposed);
    }
    let mut replaced_scalars = 0usize;
    for r in ranges {
        if let Ok(slice) = rope.slice(r.clone()) {
            for chunk in slice.chunks() {
                replaced_scalars = replaced_scalars.saturating_add(chunk.chars().count());
            }
        }
    }
    let retained_scalars = rope.len_chars().saturating_sub(replaced_scalars);
    let total_budget = max_scalars.map(|max| max.saturating_sub(retained_scalars));

    // Check fast path: does every proposed insertion pass untouched within total budget?
    let mut check = SurfaceCharsetState::new(rope, ranges, charset);
    let mut total_inserted = 0usize;
    let mut all_valid = true;
    'validate: for (r, text) in ranges.iter().zip(&proposed) {
        let at_doc_start = r.start <= check.first_surviving_byte && total_inserted == 0;
        for (ci, ch) in text.chars().enumerate() {
            if total_budget.is_some_and(|b| total_inserted >= b)
                || !check.accept(at_doc_start, ci == 0, ch)
            {
                all_valid = false;
                break 'validate;
            }
            total_inserted += 1;
        }
    }
    if all_valid {
        return Some(proposed);
    }
    if mode != FilterMode::Strip {
        return None;
    }

    // Grapheme-safe `FilterMode::Strip` respecting shared total `max_scalars` across all cursors!
    let mut strip = SurfaceCharsetState::new(rope, ranges, charset);
    let mut remaining = total_budget.unwrap_or(usize::MAX);
    let mut total_kept = 0usize;
    let mut out = Vec::with_capacity(proposed.len());
    let mut grapheme_buf = String::new();

    for (r, text) in ranges.iter().zip(&proposed) {
        let at_doc_start = r.start <= strip.first_surviving_byte && total_kept == 0;
        let mut kept_here = String::with_capacity(text.len());
        let mut pos = 0usize;
        while pos < text.len() && remaining > 0 {
            let next = fret_core::text::next_grapheme_boundary(text, pos);
            if next <= pos {
                break;
            }
            grapheme_buf.clear();
            let mut trial = SurfaceCharsetState {
                charset: strip.charset,
                has_dot: strip.has_dot,
                seen_minus: strip.seen_minus,
                surviving_starts_with_minus: strip.surviving_starts_with_minus,
                first_surviving_byte: strip.first_surviving_byte,
            };
            let mut g_scalars = 0usize;
            for ch in text[pos..next].chars() {
                if trial.accept(at_doc_start, kept_here.is_empty() && g_scalars == 0, ch) {
                    grapheme_buf.push(ch);
                    g_scalars += 1;
                }
            }
            if g_scalars > 0 {
                if g_scalars > remaining {
                    break;
                }
                strip = trial;
                kept_here.push_str(&grapheme_buf);
                remaining -= g_scalars;
                total_kept += g_scalars;
            }
            pos = next;
        }
        out.push(kept_here);
    }

    if total_kept == 0 { None } else { Some(out) }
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
    } else if is_zero_width_scalar(ch) {
        0
    } else if is_wide_cjk_or_emoji(ch) {
        2
    } else {
        1
    }
}

#[inline]
fn char_visual_metrics(
    ch: char,
    col: usize,
    tab_w: usize,
    mono_adv: f32,
    cjk_adv: f32,
) -> (usize, f32) {
    if ch == '\t' {
        let spaces = tab_w - (col % tab_w);
        (spaces, (spaces as f32) * mono_adv)
    } else if is_zero_width_scalar(ch) {
        (0, 0.0)
    } else if is_wide_cjk_or_emoji(ch) {
        (2, cjk_adv)
    } else {
        (1, mono_adv)
    }
}

#[inline]
fn is_zero_width_scalar(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0100..=0xE01EF
    )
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
fn append_display(buf: &mut String, ch: char, col: &mut usize, tab: usize) {
    let width = char_visual_columns(ch, *col, tab);
    if ch == '\t' {
        buf.extend(std::iter::repeat_n(' ', width));
    } else {
        buf.push(ch);
    }
    if matches!(ch, '\n' | '\r') {
        *col = 0;
    } else {
        *col += width;
    }
}

fn append_pill(buf: &mut String, hint: &InlayHint) {
    buf.push('\u{a0}');
    buf.push_str(&hint.visual.label);
    buf.push('\u{a0}');
    if hint.kind == crate::InlayHintKind::Parameter {
        buf.push('\u{202f}');
    }
}
