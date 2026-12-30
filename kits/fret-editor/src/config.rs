use crate::*;
use fret_core::text::{BeforeInputDecision, BeforeInputKind};
use fret_render::Rect;
const DEFAULT_MAX_CACHED_LINES: usize = 256;
const DEFAULT_HORIZONTAL_SLICE_THRESHOLD: usize = 2_048;
const DEFAULT_MAX_PASTE_EXPANDED_BYTES: usize = 16 * 1024 * 1024;
/// Configuration controlling typography, layout, caching, and feature visibility for
/// [`EditorView`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct EditorViewConfig {
    /// Leave all syntax scanning to caller-budgeted background work.
    pub deferred_syntax: bool,
    /// CSS font family list. Prefers JetBrains Mono, then platform monospace faces.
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
    /// Draw ranked suggestions in the view. Disable for a native host popup.
    pub show_completion_menu: bool,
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
    /// Maximum number of estimated offscreen chunks refined per preparation.
    pub max_off_viewport_measurements_per_frame: usize,
    /// IME and accessibility window limits.
    pub projection: WindowedProjectionConfig,
}

impl Default for EditorViewConfig {
    fn default() -> Self {
        Self {
            deferred_syntax: false,
            font_family: String::from(
                "JetBrains Mono, SF Mono, Cascadia Mono, Menlo, Consolas, monospace",
            ),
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
            show_completion_menu: true,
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
            max_off_viewport_measurements_per_frame: 2,
            projection: WindowedProjectionConfig::default(),
        }
    }
}

impl EditorViewConfig {
    /// Edits configuration via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    #[inline]
    pub(crate) fn effective_font_size(&self) -> f32 {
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
    pub(crate) fn effective_scale_factor(&self) -> f32 {
        if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        }
    }

    #[inline]
    pub(crate) fn effective_line_height_mult(&self) -> f32 {
        if self.line_height_multiplier.is_finite() && self.line_height_multiplier >= 1.0 {
            self.line_height_multiplier
        } else {
            1.5
        }
    }

    #[inline]
    pub(crate) fn effective_tab_width(&self) -> usize {
        self.tab_width.clamp(1, 16)
    }
}
/// Keyboard modifier flags for pointer and keyboard interactions on [`EditorView`].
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

/// Read-only context supplied to a custom [`EditorView`] before-input hook.
#[derive(Clone)]
pub struct EditorBeforeInputEvent<'a> {
    pub(crate) kind: BeforeInputKind,
    pub(crate) data: &'a str,
    pub(crate) doc_len_bytes: usize,
    pub(crate) doc_len_scalars: usize,
    pub(crate) replaced_scalars: usize,
    pub(crate) inserted_scalars: usize,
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

pub(crate) type EditorBeforeInputFn =
    dyn Fn(&EditorBeforeInputEvent<'_>) -> BeforeInputDecision + Send + Sync;

/// Partitioned sub-rectangles of [`EditorView`] in surface-local logical pixels.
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

/// Result of hit-testing a surface-local coordinate against [`EditorView`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum EditorViewHit {
    /// Built-in popup row, above all extension passes.
    Completion(usize),
    /// Topmost frozen interactive overlay.
    Overlay(OverlayHitRegion),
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
        affinity: VisualAffinity,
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

/// Owner of the initial press. Only text can start a deferred column drag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PointerPressOwner {
    /// No interactive hit.
    #[default]
    None,
    /// Text body.
    Text,
    /// Completion menu.
    Completion,
    /// Registered overlay action.
    Overlay(OverlayActionId),
    /// Built-in or extension gutter.
    Gutter,
    /// Overview scrubber.
    Minimap,
}

/// Outcome of a pointer or drag event handled by [`EditorView`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EditorInputOutcome {
    /// Owner assigned by pointer down.
    pub press_owner: PointerPressOwner,
    /// Host action consumed before changing editor state.
    pub overlay_action: Option<OverlayActionId>,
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
    /// Width-only line breaks using retained glyphs.
    pub reflows: u64,
}

impl std::fmt::Debug for EditorBeforeInputEvent<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EditorBeforeInputEvent { <redacted> }")
    }
}
