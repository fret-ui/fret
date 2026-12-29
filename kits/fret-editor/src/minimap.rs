//! GPU-painted interactive minimap and scrollbar overview ruler emitting directly into
//! [`fret_render::DrawList`].
//!
//! Sources code density bars, diagnostic error/warning ticks, search-hit ticks, git-diff
//! markers, primary caret position, and the translucent viewport slider thumb directly from
//! [`Rope`], [`RangeSet<Decoration>`], [`SearchSession`], and [`FoldTree`] with **`0 B`
//! steady-state heap allocations** and `O(minimap_height)` work even on 100k-line documents.

use std::ops::Range;

use fret_render::{Color, Rect};

use crate::{Decoration, FoldTree, RangeSet, Rope, SearchSession, UnderlineStyle};

/// Line-level VCS diff status rendered in the gutter and minimap overview ruler.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GitDiffKind {
    /// Line added relative to base revision.
    #[default]
    Added,
    /// Line modified relative to base revision.
    Modified,
    /// Deletion anchor adjacent to this line.
    Deleted,
}

/// One sorted VCS diff gutter/minimap entry keyed by zero-based document line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct GitDiffMarker {
    /// Zero-based logical line in the [`Rope`].
    pub line: usize,
    /// Diff classification.
    pub kind: GitDiffKind,
}

impl GitDiffMarker {
    /// Creates a git-diff marker for `line`.
    #[inline]
    #[must_use]
    pub const fn new(line: usize, kind: GitDiffKind) -> Self {
        Self { line, kind }
    }
}

/// Diagnostic severity for overview ruler markers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DiagnosticSeverity {
    /// Fatal/syntax/type error (red overview tick).
    #[default]
    Error,
    /// Compiler or lint warning (amber overview tick).
    Warning,
    /// Informational diagnostic (blue/cyan tick).
    Info,
    /// Subtle hint.
    Hint,
}

/// One diagnostic overview ruler marker keyed by zero-based document line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct OverviewMarker {
    /// Zero-based logical line in the [`Rope`].
    pub line: usize,
    /// Diagnostic severity.
    pub severity: DiagnosticSeverity,
    ink: Option<[u32; 4]>,
}

impl OverviewMarker {
    /// Creates a diagnostic overview ruler entry for `line`.
    #[inline]
    #[must_use]
    pub const fn new(line: usize, severity: DiagnosticSeverity) -> Self {
        Self {
            line,
            severity,
            ink: None,
        }
    }
    /// Override the default diagnostic tick color for an extension marker.
    pub fn with_color(mut self, color: Color) -> Self {
        self.ink = Some(color.to_array().map(f32::to_bits));
        self
    }
    /// Explicit extension ink, if supplied.
    pub fn color(&self) -> Option<Color> {
        let [r, g, b, a] = self.ink?.map(f32::from_bits);
        Some(Color::from_linear(r, g, b, a))
    }
}

/// Layout and sampling configuration for [`MinimapRenderer`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MinimapConfig {
    /// Total width in logical pixels (including overview ruler strip).
    pub width: f32,
    /// Width of the right-hand overview ruler strip in logical pixels.
    pub overview_ruler_width: f32,
    /// Height of each downsampled code density row in logical pixels.
    pub row_height: f32,
    /// Vertical gap between downsampled code density rows in logical pixels.
    pub row_gap: f32,
    /// Maximum horizontal column count sampled per line.
    pub max_columns: usize,
    /// Upper bound on sampled rows per frame (bounds work on 100k+ line ropes).
    pub max_sampled_rows: usize,
    /// Tab expansion width when computing indentation density bars.
    pub tab_width: usize,
    /// Minimum height of the viewport slider thumb in logical pixels.
    pub min_thumb_height: f32,
}

impl Default for MinimapConfig {
    fn default() -> Self {
        Self {
            width: 88.0,
            overview_ruler_width: 10.0,
            row_height: 2.0,
            row_gap: 1.0,
            max_columns: 100,
            max_sampled_rows: 360,
            tab_width: 4,
            min_thumb_height: 20.0,
        }
    }
}

impl MinimapConfig {
    /// Edits configuration via a builder closure.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    #[inline]
    fn pitch(self) -> f32 {
        (self.row_height.max(1.0) + self.row_gap.max(0.0)).max(1.0)
    }
}

/// Color palette for [`MinimapRenderer`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MinimapTheme {
    /// Minimap background fill.
    pub background: Color,
    /// Subtle left-edge separator line.
    pub divider: Color,
    /// Base downsampled code bar ink.
    pub code_ink: Color,
    /// Slightly brighter ink for dense/indented token clusters.
    pub code_ink_dense: Color,
    /// Resting translucent viewport slider fill.
    pub slider_fill: Color,
    /// Hovered translucent viewport slider fill.
    pub slider_hover_fill: Color,
    /// Actively dragged translucent viewport slider fill.
    pub slider_active_fill: Color,
    /// Subtle border around the viewport slider.
    pub slider_border: Color,
    /// Overview ruler tick color for errors.
    pub error_tick: Color,
    /// Overview ruler tick color for warnings.
    pub warning_tick: Color,
    /// Overview ruler tick color for info/hint markers.
    pub info_tick: Color,
    /// Overview ruler tick color for search hits.
    pub search_tick: Color,
    /// Overview ruler tick color for the primary caret line.
    pub caret_tick: Color,
    /// Git added marker color.
    pub git_added: Color,
    /// Git modified marker color.
    pub git_modified: Color,
    /// Git deleted marker color.
    pub git_deleted: Color,
}

impl Default for MinimapTheme {
    fn default() -> Self {
        Self::dark()
    }
}

impl MinimapTheme {
    /// Default dark studio minimap palette.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            background: Color::from_srgb8(18, 21, 28, 255),
            divider: Color::from_srgb8(42, 48, 60, 255),
            code_ink: Color::from_srgb8(142, 156, 178, 128),
            code_ink_dense: Color::from_srgb8(182, 198, 222, 168),
            slider_fill: Color::from_srgb8(120, 150, 210, 22),
            slider_hover_fill: Color::from_srgb8(130, 165, 230, 68),
            slider_active_fill: Color::from_srgb8(140, 180, 245, 96),
            slider_border: Color::from_srgb8(150, 185, 245, 48),
            error_tick: Color::from_srgb8(248, 102, 114, 235),
            warning_tick: Color::from_srgb8(245, 194, 92, 225),
            info_tick: Color::from_srgb8(110, 188, 250, 210),
            search_tick: Color::from_srgb8(240, 164, 72, 230),
            caret_tick: Color::from_srgb8(170, 208, 255, 240),
            git_added: Color::from_srgb8(96, 198, 134, 210),
            git_modified: Color::from_srgb8(102, 168, 248, 210),
            git_deleted: Color::from_srgb8(242, 104, 118, 210),
        }
    }

    /// Light studio minimap palette.
    #[must_use]
    pub fn light() -> Self {
        Self {
            background: Color::from_srgb8(244, 246, 250, 255),
            divider: Color::from_srgb8(214, 220, 230, 255),
            code_ink: Color::from_srgb8(82, 96, 118, 115),
            code_ink_dense: Color::from_srgb8(54, 68, 92, 155),
            slider_fill: Color::from_srgb8(64, 108, 196, 20),
            slider_hover_fill: Color::from_srgb8(64, 108, 196, 58),
            slider_active_fill: Color::from_srgb8(52, 98, 190, 82),
            slider_border: Color::from_srgb8(52, 98, 190, 44),
            error_tick: Color::from_srgb8(216, 48, 62, 235),
            warning_tick: Color::from_srgb8(198, 134, 20, 225),
            info_tick: Color::from_srgb8(36, 120, 218, 210),
            search_tick: Color::from_srgb8(218, 122, 24, 230),
            caret_tick: Color::from_srgb8(32, 92, 204, 240),
            git_added: Color::from_srgb8(42, 154, 88, 210),
            git_modified: Color::from_srgb8(46, 118, 218, 210),
            git_deleted: Color::from_srgb8(214, 58, 72, 210),
        }
    }
}

/// Computed geometry of one minimap frame, shared identically between painting and hit-testing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct MinimapMetrics {
    /// Total minimap bounds in surface-local logical pixels.
    pub bounds: Rect,
    /// Sub-rect holding the downsampled code density bars and viewport slider.
    pub code_rect: Rect,
    /// Right-hand overview ruler strip holding diagnostics, search hits, and git ticks.
    pub ruler_rect: Rect,
    /// Translucent viewport slider thumb rectangle in surface-local logical pixels.
    pub thumb_rect: Rect,
    /// First visible document row sampled at the top of the minimap.
    pub first_sampled_row: usize,
    /// Exclusive end visible document row sampled at the bottom of the minimap.
    pub end_sampled_row: usize,
    /// Total visible document rows (after folding).
    pub total_visible_rows: usize,
    /// Total scrollable document height in pixels.
    pub total_height: f64,
    /// Visible code viewport height in pixels.
    pub viewport_height: f64,
    /// Vertical pixel pitch between consecutive sampled code density rows.
    pub slot_pitch: f32,
    /// Vertical top Y offset where the first sampled code density row is painted.
    pub code_top_y: f32,
}

impl MinimapMetrics {
    /// Computes minimap layout geometry for one frame (`0 B`).
    #[must_use]
    pub fn compute(
        bounds: Rect,
        config: MinimapConfig,
        total_visible_rows: usize,
        total_height: f64,
        viewport_height: f64,
        scroll_y: f64,
    ) -> Self {
        let ruler_w = config
            .overview_ruler_width
            .clamp(0.0, (bounds.width * 0.4).max(0.0));
        let code_w = (bounds.width - ruler_w - 2.0).max(0.0);
        let code_rect = Rect::new(bounds.x + 1.0, bounds.y, code_w, bounds.height);
        let ruler_rect = Rect::new(
            bounds.x + bounds.width - ruler_w,
            bounds.y,
            ruler_w,
            bounds.height,
        );

        let safe_total_h = total_height.max(1.0);
        let safe_view_h = viewport_height.max(0.0);
        let max_scroll = (safe_total_h - safe_view_h).max(0.0);
        let clamped_scroll = if scroll_y.is_finite() {
            scroll_y.clamp(0.0, max_scroll)
        } else {
            0.0
        };
        let scroll_ratio = if max_scroll > 0.0 {
            clamped_scroll / max_scroll
        } else {
            0.0
        };

        // Slider thumb geometry maps viewport extent directly across minimap height.
        let thumb_height = if bounds.height <= 0.0 {
            0.0
        } else {
            let frac = (safe_view_h / safe_total_h).clamp(0.0, 1.0) as f32;
            (bounds.height * frac)
                .max(config.min_thumb_height.min(bounds.height))
                .min(bounds.height)
        };
        let thumb_travel = (bounds.height - thumb_height).max(0.0);
        let thumb_y = bounds.y + thumb_travel * scroll_ratio as f32;
        let thumb_rect = Rect::new(code_rect.x, thumb_y, code_rect.width, thumb_height);

        // Sliding window of sampled visible rows so even 100k-line files show readable code density.
        let pitch = config.pitch();
        let max_slots = if bounds.height > 0.0 {
            ((bounds.height / pitch).floor() as usize)
                .max(1)
                .min(config.max_sampled_rows.max(1))
        } else {
            0
        };
        let (first_sampled_row, end_sampled_row) = if total_visible_rows <= max_slots {
            (0, total_visible_rows)
        } else {
            let max_first = total_visible_rows - max_slots;
            let first = ((max_first as f64) * scroll_ratio).round() as usize;
            let first = first.min(max_first);
            (first, (first + max_slots).min(total_visible_rows))
        };

        Self {
            bounds,
            code_rect,
            ruler_rect,
            thumb_rect,
            first_sampled_row,
            end_sampled_row,
            total_visible_rows,
            total_height: safe_total_h,
            viewport_height: safe_view_h,
            slot_pitch: pitch,
            code_top_y: code_rect.y + 2.0,
        }
    }

    /// Maps a vertical Y position inside [`Self::code_rect`] directly to the clicked sampled
    /// visible row (`first_sampled_row..end_sampled_row`) using the exact painted row pitch.
    #[inline]
    #[must_use]
    pub fn visible_row_at_code_y(&self, y: f32) -> usize {
        if self.total_visible_rows == 0 {
            return 0;
        }
        let pitch = self.slot_pitch.max(1.0);
        let rel = ((y - self.code_top_y).max(0.0) / pitch).floor() as usize;
        self.first_sampled_row
            .saturating_add(rel)
            .min(self.end_sampled_row.saturating_sub(1))
            .min(self.total_visible_rows - 1)
    }

    /// Maps a document line fraction to a vertical Y coordinate in `bounds`.
    #[inline]
    #[must_use]
    pub fn y_for_doc_line(&self, doc_line: usize, total_doc_lines: usize) -> f32 {
        if self.bounds.height <= 0.0 || total_doc_lines <= 1 {
            return self.bounds.y;
        }
        let frac = (doc_line.min(total_doc_lines - 1) as f64) / ((total_doc_lines - 1) as f64);
        self.bounds.y + (self.bounds.height - 2.0).max(0.0) * frac as f32
    }

    /// Maps a pointer Y position (targeting thumb top `target_thumb_y`) into a clamped `scroll_y`.
    #[must_use]
    pub fn scroll_y_for_thumb_top(&self, target_thumb_y: f32) -> f64 {
        let max_scroll = (self.total_height - self.viewport_height).max(0.0);
        if max_scroll <= 0.0 || self.bounds.height <= 0.0 {
            return 0.0;
        }
        let travel = (self.bounds.height - self.thumb_rect.height).max(0.0);
        if travel <= 0.0 {
            return 0.0;
        }
        let frac = ((target_thumb_y - self.bounds.y) / travel).clamp(0.0, 1.0);
        f64::from(frac) * max_scroll
    }
}

/// Interactive drag & hover state for minimap click-to-jump and drag-to-scrub navigation.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MinimapInteraction {
    hovered: bool,
    dragging: bool,
    drag_grab_offset_y: f32,
}

impl MinimapInteraction {
    /// Creates an idle minimap interaction controller.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hovered: false,
            dragging: false,
            drag_grab_offset_y: 0.0,
        }
    }

    /// Whether the pointer is currently dragging the minimap viewport slider.
    #[inline]
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Whether the pointer is currently hovering the minimap slider.
    #[inline]
    #[must_use]
    pub const fn is_hovered(&self) -> bool {
        self.hovered
    }

    /// Handles pointer press at `pos`, resolving clicks on the code-density column via exact
    /// sampled visible-row height lookup `row_to_scroll_y`, while keeping thumb grabs and overview
    /// ruler clicks proportional.
    pub fn pointer_down_with_row_mapper(
        &mut self,
        pos: [f32; 2],
        metrics: MinimapMetrics,
        current_scroll_y: f64,
        row_to_scroll_y: impl FnOnce(usize) -> f64,
    ) -> Option<f64> {
        if !rect_contains(metrics.bounds, pos) {
            return None;
        }
        self.dragging = true;
        self.hovered = true;
        if rect_contains(metrics.thumb_rect, pos) {
            self.drag_grab_offset_y = pos[1] - metrics.thumb_rect.y;
            Some(current_scroll_y)
        } else if rect_contains(metrics.code_rect, pos) && metrics.total_visible_rows > 0 {
            self.drag_grab_offset_y = metrics.thumb_rect.height * 0.5;
            let row = metrics.visible_row_at_code_y(pos[1]);
            let max_scroll = (metrics.total_height - metrics.viewport_height).max(0.0);
            Some(row_to_scroll_y(row).clamp(0.0, max_scroll))
        } else {
            self.drag_grab_offset_y = metrics.thumb_rect.height * 0.5;
            let target_top = pos[1] - self.drag_grab_offset_y;
            Some(metrics.scroll_y_for_thumb_top(target_top))
        }
    }

    /// Handles pointer press at `pos`. Returns `Some(new_scroll_y)` when the press hit the minimap.
    pub fn pointer_down(
        &mut self,
        pos: [f32; 2],
        metrics: MinimapMetrics,
        current_scroll_y: f64,
    ) -> Option<f64> {
        self.pointer_down_with_row_mapper(pos, metrics, current_scroll_y, |row| {
            let denom = metrics.total_visible_rows.max(1) as f64;
            let row_center_y = ((row as f64) + 0.5) / denom * metrics.total_height;
            (row_center_y - metrics.viewport_height * 0.5).max(0.0)
        })
    }

    /// Handles pointer move at `pos`. Updates hover state and returns `Some(new_scroll_y)` while
    /// actively scrubbing.
    pub fn pointer_move(&mut self, pos: [f32; 2], metrics: MinimapMetrics) -> Option<f64> {
        self.hovered = rect_contains(metrics.bounds, pos);
        if !self.dragging {
            return None;
        }
        let target_top = pos[1] - self.drag_grab_offset_y;
        Some(metrics.scroll_y_for_thumb_top(target_top))
    }

    /// Ends an active minimap drag scrub.
    pub fn pointer_up(&mut self) {
        self.dragging = false;
    }
}

/// Borrowed inputs for one GPU minimap & overview ruler draw pass.
#[derive(Debug, Clone, Copy)]
pub struct MinimapPaintInput<'a> {
    bounds: Rect,
    rope: &'a Rope,
    folds: &'a FoldTree,
    total_height: f64,
    viewport_height: f64,
    scroll_y: f64,
    primary_caret_line: usize,
    decorations: &'a [RangeSet<Decoration>],
    overview_markers: &'a [OverviewMarker],
    git_diffs: &'a [GitDiffMarker],
    search: &'a SearchSession,
    config: MinimapConfig,
    theme: MinimapTheme,
    interaction: MinimapInteraction,
    opacity: f32,
}

impl<'a> MinimapPaintInput<'a> {
    /// Creates a minimap draw request with sensible defaults for optional overlays.
    #[must_use]
    pub fn new(
        bounds: Rect,
        rope: &'a Rope,
        folds: &'a FoldTree,
        search: &'a SearchSession,
    ) -> Self {
        Self {
            bounds,
            rope,
            folds,
            total_height: 0.0,
            viewport_height: f64::from(bounds.height.max(0.0)),
            scroll_y: 0.0,
            primary_caret_line: 0,
            decorations: &[],
            overview_markers: &[],
            git_diffs: &[],
            search,
            config: MinimapConfig::default(),
            theme: MinimapTheme::default(),
            interaction: MinimapInteraction::default(),
            opacity: 1.0,
        }
    }

    /// Sets vertical scroll geometry `(total_height, viewport_height, scroll_y)`.
    #[must_use]
    pub const fn with_scroll(
        mut self,
        total_height: f64,
        viewport_height: f64,
        scroll_y: f64,
    ) -> Self {
        self.total_height = total_height;
        self.viewport_height = viewport_height;
        self.scroll_y = scroll_y;
        self
    }

    /// Sets the primary caret document line highlighted on the overview ruler.
    #[must_use]
    pub const fn with_primary_caret_line(mut self, line: usize) -> Self {
        self.primary_caret_line = line;
        self
    }

    /// Attaches decoration layers scanned for diagnostic underlines alongside contributed ticks.
    #[must_use]
    pub const fn with_decorations(mut self, decorations: &'a [RangeSet<Decoration>]) -> Self {
        self.decorations = decorations;
        self
    }

    /// Attaches pre-indexed diagnostic overview ruler markers.
    #[must_use]
    pub const fn with_overview_markers(mut self, markers: &'a [OverviewMarker]) -> Self {
        self.overview_markers = markers;
        self
    }

    /// Attaches VCS diff markers rendered along the overview ruler.
    #[must_use]
    pub const fn with_git_diffs(mut self, git_diffs: &'a [GitDiffMarker]) -> Self {
        self.git_diffs = git_diffs;
        self
    }

    /// Sets minimap layout configuration.
    #[must_use]
    pub const fn with_config(mut self, config: MinimapConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets minimap visual theme.
    #[must_use]
    pub const fn with_theme(mut self, theme: MinimapTheme) -> Self {
        self.theme = theme;
        self
    }

    /// Sets current minimap hover/drag interaction state.
    #[must_use]
    pub const fn with_interaction(mut self, interaction: MinimapInteraction) -> Self {
        self.interaction = interaction;
        self
    }

    /// Sets folded paint opacity (`0.0..=1.0`).
    #[must_use]
    pub const fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }
}

/// Zero-steady-state-allocation GPU minimap & overview ruler painter.
#[derive(Debug, Clone, Default)]
pub struct MinimapRenderer {
    #[cfg(test)]
    pub(crate) underline_visits: usize,
    ticks: Vec<(Rect, Color)>,
    tick_key: Option<(Rect, Rect, MinimapTheme, f32)>,
    underline_ticks: Vec<(Rect, Color)>,
    underline_key: Option<(Rect, Rect, MinimapTheme, f32)>,
    line_scratch: String,
}

impl MinimapRenderer {
    /// Creates a minimap renderer with pre-sized reusable scratch storage.
    #[must_use]
    pub fn new() -> Self {
        Self {
            line_scratch: String::with_capacity(256),
            ..Default::default()
        }
    }

    /// Pre-warms reusable line buffer capacity so steady-state redraws allocate `0 B`.
    pub fn prewarm(&mut self, line_bytes: usize) {
        if self.line_scratch.capacity() < line_bytes {
            self.line_scratch
                .reserve(line_bytes - self.line_scratch.len());
        }
    }

    /// Emits minimap background, downsampled code density bars, overview ruler ticks (errors,
    /// warnings, search hits, git diffs, primary caret), and translucent viewport slider thumb
    /// directly into `out`.
    pub fn prepare(
        &mut self,
        input: MinimapPaintInput<'_>,
        out: &mut Vec<(Rect, Color)>,
    ) -> MinimapMetrics {
        self.invalidate_ticks();
        self.invalidate_diagnostics();
        self.prepare_cached(input, out, None)
    }
    pub(crate) fn invalidate_ticks(&mut self) {
        self.tick_key = None;
    }
    // Only a new diagnostic revision invalidates the fallback at fixed geometry.
    pub(crate) fn invalidate_diagnostics(&mut self) {
        self.underline_key = None;
    }
    pub(crate) fn prepare_cached(
        &mut self,
        input: MinimapPaintInput<'_>,
        out: &mut Vec<(Rect, Color)>,
        owner_ticks: Option<&mut crate::OwnerOverview>,
    ) -> MinimapMetrics {
        let total_doc_lines = input.rope.line_count();
        let total_visible_rows = input.folds.visible_line_count(total_doc_lines);
        let metrics = MinimapMetrics::compute(
            input.bounds,
            input.config,
            total_visible_rows,
            input.total_height,
            input.viewport_height,
            input.scroll_y,
        );
        if input.bounds.width <= 0.0 || input.bounds.height <= 0.0 || input.opacity <= 0.0 {
            // A hidden embedded ruler leaves the last standalone projection reusable.
            return metrics;
        }

        let opacity = input.opacity.clamp(0.0, 1.0);
        out.clear();

        // 1. Background and subtle divider line.
        out.push((input.bounds, input.theme.background.modulate_alpha(opacity)));
        out.push((
            Rect::new(input.bounds.x, input.bounds.y, 1.0, input.bounds.height),
            input.theme.divider.modulate_alpha(opacity),
        ));

        // 2. Downsampled code density bars directly from `Rope` (O(minimap_height), 0 B alloc).
        self.paint_code_density(&input, &metrics, opacity, out);

        // 3. Translucent viewport slider thumb.
        if metrics.thumb_rect.width > 0.0 && metrics.thumb_rect.height > 0.0 {
            let slider_fill = if input.interaction.is_dragging() {
                input.theme.slider_active_fill
            } else if input.interaction.is_hovered() {
                input.theme.slider_hover_fill
            } else {
                input.theme.slider_fill
            };
            out.push((metrics.thumb_rect, slider_fill.modulate_alpha(opacity)));
        }

        // Keep owner information below diagnostic, search and caret ticks.
        if let Some(ticks) = owner_ticks {
            ticks.paint(metrics, total_doc_lines, out);
        }
        // 4. Overview ruler ticks (git diffs, diagnostics, search hits, caret).
        if metrics.ruler_rect.width >= 2.0 {
            self.paint_overview_ruler(&input, &metrics, total_doc_lines, opacity, out);
        }

        metrics
    }

    fn paint_code_density(
        &mut self,
        input: &MinimapPaintInput<'_>,
        metrics: &MinimapMetrics,
        opacity: f32,
        out: &mut Vec<(Rect, Color)>,
    ) {
        if metrics.code_rect.width <= 4.0 || metrics.first_sampled_row >= metrics.end_sampled_row {
            return;
        }
        let pitch = input.config.pitch();
        let row_h = input.config.row_height.max(1.0);
        let pad_x = 4.0f32;
        let usable_w = (metrics.code_rect.width - pad_x * 2.0).max(1.0);
        let max_cols = input.config.max_columns.max(16);
        let col_w = usable_w / (max_cols as f32);
        let tab_w = input.config.tab_width.max(1);

        let mut y = metrics.code_rect.y + 2.0;
        let max_y = metrics.code_rect.y + metrics.code_rect.height;

        for vis_row in metrics.first_sampled_row..metrics.end_sampled_row {
            if y >= max_y {
                break;
            }
            let doc_line = input.folds.visible_line_to_doc(vis_row);
            // Bound reads for ultra-long single lines: read at most `max_cols * 4` bytes.
            self.read_line_prefix(input.rope, doc_line, max_cols.saturating_mul(4));

            let row_geom = DensityRowGeom {
                origin_x: metrics.code_rect.x + pad_x,
                y,
                row_h,
                col_w,
                opacity,
            };

            // Group contiguous non-whitespace runs into compact density bars (at most 6 quads/line).
            let mut col = 0usize;
            let mut run_start: Option<usize> = None;
            let mut quads_on_line = 0usize;

            for ch in self.line_scratch.chars() {
                if col >= max_cols {
                    break;
                }
                if ch == ' ' || ch == '\t' {
                    if let Some(start_col) = run_start.take() {
                        emit_density_bar(row_geom, start_col, col, input.theme, out);
                        quads_on_line += 1;
                        if quads_on_line >= 6 {
                            break;
                        }
                    }
                    col += if ch == '\t' { tab_w - (col % tab_w) } else { 1 };
                } else {
                    if run_start.is_none() {
                        run_start = Some(col);
                    }
                    col += 1;
                }
            }
            if let Some(start_col) = run_start
                && quads_on_line < 6
            {
                emit_density_bar(row_geom, start_col, col.min(max_cols), input.theme, out);
            }
            y += pitch;
        }
    }

    fn read_line_prefix(&mut self, rope: &Rope, doc_line: usize, max_bytes: usize) {
        self.line_scratch.clear();
        let Some(range) = rope.line_content_range(doc_line) else {
            return;
        };
        let end = if range.end.saturating_sub(range.start) > max_bytes {
            rope.snap_boundary_floor(range.start.saturating_add(max_bytes))
                .max(range.start)
        } else {
            range.end
        };
        if let Ok(chunks) = rope.chunks_in(range.start..end) {
            for chunk in chunks {
                let remaining = self
                    .line_scratch
                    .capacity()
                    .saturating_sub(self.line_scratch.len());
                if remaining == 0 && self.line_scratch.len() >= max_bytes {
                    break;
                }
                self.line_scratch.push_str(chunk);
            }
        }
    }

    fn paint_overview_ruler(
        &mut self,
        input: &MinimapPaintInput<'_>,
        metrics: &MinimapMetrics,
        total_doc_lines: usize,
        opacity: f32,
        out: &mut Vec<(Rect, Color)>,
    ) {
        let ruler = metrics.ruler_rect;

        let key = (metrics.bounds, ruler, input.theme, opacity);
        if self.tick_key != Some(key) {
            self.ticks.clear();
            self.marker_ticks(input, metrics, total_doc_lines, opacity);
            self.tick_key = Some(key);
        }
        out.extend_from_slice(&self.ticks);
        if self.underline_key != Some(key) {
            self.underline_ticks.clear();
            self.project_underlines(input, metrics, total_doc_lines, opacity);
            self.underline_key = Some(key);
        }
        out.extend_from_slice(&self.underline_ticks);
        // Search hit ticks (prefer document-wide index; fall back to visible window matches).
        let search_matches = if !input.search.indexed_matches().is_empty() {
            input.search.indexed_matches()
        } else {
            input.search.window_matches()
        };
        if !search_matches.is_empty() {
            let step = (search_matches.len() / 256).max(1);
            let mut last_search_px = i32::MIN;
            let mut idx = 0usize;
            while idx < search_matches.len() {
                let m = search_matches[idx];
                let line = input.rope.byte_to_line(m.start.min(input.rope.len_bytes()));
                let y = metrics.y_for_doc_line(line, total_doc_lines);
                let py = y.round() as i32;
                if py != last_search_px {
                    last_search_px = py;
                    out.push((
                        Rect::new(ruler.x + 2.0, y, (ruler.width - 4.0).max(2.0), 2.0),
                        input.theme.search_tick.modulate_alpha(opacity),
                    ));
                }
                idx += step;
            }
        }

        // Primary caret position marker across full ruler width.
        let caret_y = metrics.y_for_doc_line(input.primary_caret_line, total_doc_lines);
        out.push((
            Rect::new(ruler.x, caret_y, ruler.width, 2.0),
            input.theme.caret_tick.modulate_alpha(opacity),
        ));
    }
    fn marker_ticks(
        &mut self,
        input: &MinimapPaintInput<'_>,
        metrics: &MinimapMetrics,
        total_doc_lines: usize,
        opacity: f32,
    ) {
        let ruler = metrics.ruler_rect;
        let half_w = (ruler.width * 0.5).max(2.);
        // Git diff ticks on left half of ruler.
        let mut last_git_px = i32::MIN;
        for marker in input.git_diffs {
            let y = metrics.y_for_doc_line(marker.line, total_doc_lines);
            let py = y.round() as i32;
            if py == last_git_px {
                continue;
            }
            last_git_px = py;
            let color = match marker.kind {
                GitDiffKind::Added => input.theme.git_added,
                GitDiffKind::Modified => input.theme.git_modified,
                GitDiffKind::Deleted => input.theme.git_deleted,
            };
            self.ticks.push((
                Rect::new(ruler.x, y, 2.0f32.min(half_w), 2.0),
                color.modulate_alpha(opacity),
            ));
        }

        // Explicit diagnostic overview markers on right half of ruler.
        let mut last_diag_px = i32::MIN;
        for marker in input.overview_markers {
            let y = metrics.y_for_doc_line(marker.line, total_doc_lines);
            let py = y.round() as i32;
            if py == last_diag_px && marker.severity != DiagnosticSeverity::Error {
                continue;
            }
            last_diag_px = py;
            let color = marker.color().unwrap_or(match marker.severity {
                DiagnosticSeverity::Error => input.theme.error_tick,
                DiagnosticSeverity::Warning => input.theme.warning_tick,
                DiagnosticSeverity::Info | DiagnosticSeverity::Hint => input.theme.info_tick,
            });
            self.ticks.push((
                Rect::new(ruler.x + ruler.width - half_w, y, half_w, 2.5),
                color.modulate_alpha(opacity),
            ));
        }
    }

    fn project_underlines(
        &mut self,
        input: &MinimapPaintInput<'_>,
        metrics: &MinimapMetrics,
        total_doc_lines: usize,
        opacity: f32,
    ) {
        let ruler = metrics.ruler_rect;
        let half_w = (ruler.width * 0.5).max(2.);
        let doc_len = input.rope.len_bytes();
        let mut last_px = i32::MIN;
        for (from, _, dec) in input
            .decorations
            .iter()
            .flat_map(|layer| layer.iter_between(0, doc_len))
        {
            #[cfg(test)]
            {
                self.underline_visits += 1;
            }
            let Some(ul) = dec.paint.underline else {
                continue;
            };
            let line = input.rope.byte_to_line(from.min(doc_len));
            let y = metrics.y_for_doc_line(line, total_doc_lines);
            let py = y.round() as i32;
            if py == last_px {
                continue;
            }
            last_px = py;
            let color = dec.paint.foreground.map(crate::ink).unwrap_or(match ul {
                UnderlineStyle::Wavy => input.theme.error_tick,
                UnderlineStyle::Dotted => input.theme.warning_tick,
                UnderlineStyle::Dashed | UnderlineStyle::Solid => input.theme.info_tick,
            });
            self.underline_ticks.push((
                Rect::new(ruler.x + ruler.width - half_w, y, half_w, 2.5),
                color.modulate_alpha(opacity),
            ));
            if self.underline_ticks.len() == 256 {
                break;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct DensityRowGeom {
    origin_x: f32,
    y: f32,
    row_h: f32,
    col_w: f32,
    opacity: f32,
}

fn emit_density_bar(
    row: DensityRowGeom,
    start_col: usize,
    end_col: usize,
    theme: MinimapTheme,
    out: &mut Vec<(Rect, Color)>,
) {
    if end_col <= start_col {
        return;
    }
    let x = row.origin_x + (start_col as f32) * row.col_w;
    let w = ((end_col - start_col) as f32 * row.col_w).max(1.5);
    let color = if end_col - start_col >= 8 {
        theme.code_ink_dense
    } else {
        theme.code_ink
    };
    out.push((
        Rect::new(x, row.y, w, row.row_h),
        color.modulate_alpha(row.opacity),
    ));
}

#[inline]
fn rect_contains(rect: Rect, pos: [f32; 2]) -> bool {
    pos[0] >= rect.x
        && pos[0] < rect.x + rect.width
        && pos[1] >= rect.y
        && pos[1] < rect.y + rect.height
}

/// Convenience helper returning the visible-row interval covered by the minimap.
#[inline]
#[must_use]
pub const fn minimap_sampled_rows(metrics: MinimapMetrics) -> Range<usize> {
    metrics.first_sampled_row..metrics.end_sampled_row
}
