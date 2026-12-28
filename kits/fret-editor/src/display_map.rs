//! Structural rows, logical transforms, resident shaping and immutable frame geometry.
use crate::*;
use fret_core::text::{
    Affinity, Alignment, ParagraphMetricSpan, ParagraphPaintSpan, ParagraphShapeRequest,
    ShapedParagraph, TextLayoutCache, TextStyle,
};
use fret_render::{Color, FontScope, Rect};
use std::{collections::VecDeque, ops::Range};

/// Largest UTF-8 paragraph with whole-line bidi and line breaking.
pub const EXACT_WRAP_CEILING_BYTES: usize = 32_768;
/// Beyond the exact ceiling each chunk has an independent bidi base and break context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineWrapMode {
    /// One layout for the logical paragraph.
    #[default]
    Exact,
    /// Extended grapheme aligned chunks, independently broken and reordered.
    DegradedChunked,
}
/// Vertical space preceding a logical line. Hidden rows hide their spacers too.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockSpacer {
    line: usize,
    height: f32,
}
impl BlockSpacer {
    /// Rejects invalid extents before they can enter the prefix sums.
    pub fn new(line: usize, height: f32) -> Option<Self> {
        (height.is_finite() && height >= 0.).then_some(Self { line, height })
    }
    /// Logical line following the gap.
    pub fn line(self) -> usize {
        self.line
    }
    /// Gap height in logical pixels.
    pub fn height(self) -> f32 {
        self.height
    }
}
/// How a transformed byte interval was produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformKind {
    /// Identity, up to translation.
    Text,
    /// Spaces up to the next tab stop.
    Tab,
    /// An IME splice, including embedded hard breaks.
    Preedit,
    /// Point-anchored visual hint.
    Inlay,
    /// Uncommitted completion.
    Ghost,
    /// Collapsed document range.
    Fold,
}
/// One monotone segment, in absolute document and paragraph-local display bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformRun {
    pub(crate) doc: Range<usize>,
    pub(crate) display: Range<usize>,
    pub(crate) kind: TransformKind,
    pub(crate) hint: Option<usize>,
    pub(crate) decoration: Option<PaintStyle>,
}
impl TransformRun {
    pub(crate) fn is_source(&self) -> bool {
        matches!(self.kind, TransformKind::Text | TransformKind::Tab)
    }
    /// Source interval.
    pub fn document(&self) -> Range<usize> {
        self.doc.clone()
    }
    /// Display interval.
    pub fn display(&self) -> Range<usize> {
        self.display.clone()
    }
    /// Source of this segment.
    pub fn kind(&self) -> TransformKind {
        self.kind
    }
}
/// Text interiors round-trip exactly. At an insertion or deletion the left and right
/// biases select the outermost corresponding edges. Interiors of tabs, folds and IME
/// splices collapse to the selected edge. Visual affinity is independent of this bias.
#[derive(Default, Clone)]
pub struct TransformMap {
    protected: bool,
    pub(crate) text: String,
    pub(crate) runs: Vec<TransformRun>,
    pub(crate) start: usize,
    pub(crate) preedit_tabs: Vec<Range<usize>>,
}
impl TransformMap {
    // The document sees one lossy splice. Inside the splice native services
    // also address the original (unexpanded) IME string.
    pub(crate) fn preedit_raw(&self, run: &TransformRun, p: usize) -> usize {
        let mut n = p.saturating_sub(run.display.start);
        for t in &self.preedit_tabs {
            if p <= t.start {
                break;
            }
            n -= p.min(t.end) - t.start - 1;
        }
        n
    }
    pub(crate) fn preedit_display(&self, run: &TransformRun, raw: usize) -> usize {
        let mut p = run.display.start + raw;
        for t in &self.preedit_tabs {
            if p <= t.start {
                break;
            }
            p += t.len() - 1;
        }
        p.min(run.display.end)
    }
    /// Ordered source segments.
    pub fn runs(&self) -> &[TransformRun] {
        &self.runs
    }
    /// Public shaper input. Protected paragraphs expose geometry only.
    pub fn text(&self) -> Option<&str> {
        (!self.protected).then_some(&self.text)
    }
    /// Absolute source boundary to paragraph-local display boundary.
    pub fn doc_to_transform(&self, p: DocByte, b: Bias) -> DisplayByte {
        DisplayByte(self.map(p.0, b, false))
    }
    /// Display boundary to absolute document boundary.
    pub fn transform_to_doc(&self, p: DisplayByte, b: Bias) -> DocByte {
        DocByte(self.map(p.0, b, true))
    }
    fn map(&self, p: usize, b: Bias, reverse: bool) -> usize {
        let ranges = |r: &TransformRun| {
            if reverse {
                (r.display.clone(), r.doc.clone())
            } else {
                (r.doc.clone(), r.display.clone())
            }
        };
        let i = self.runs.partition_point(|r| {
            let a = ranges(r).0;
            a.end < p || (a.end == p && b == Bias::Right)
        });
        let Some(r) = self.runs.get(i) else {
            return self
                .runs
                .last()
                .map_or(if reverse { self.start } else { 0 }, |r| ranges(r).1.end);
        };
        let (a, z) = ranges(r);
        if p <= a.start {
            return z.start;
        }
        if p >= a.end {
            return z.end;
        }
        if r.kind == TransformKind::Text {
            z.start + p - a.start
        } else if b == Bias::Left {
            z.start
        } else {
            z.end
        }
    }
    pub(crate) fn segment(
        &mut self,
        doc: Range<usize>,
        kind: TransformKind,
        hint: Option<usize>,
        from: usize,
    ) {
        let end = self.text.len();
        if kind == TransformKind::Text
            && let Some(r) = self.runs.last_mut()
            && r.kind == kind
            && r.doc.end == doc.start
        {
            r.doc.end = doc.end;
            r.display.end = end;
            return;
        }
        self.runs.push(TransformRun {
            doc,
            kind,
            hint,
            decoration: None,
            display: from..end,
        });
    }
    pub(crate) fn interval(&self, r: Range<usize>) -> Range<usize> {
        self.map(r.start, Bias::Right, false)..self.map(r.end, Bias::Left, false)
    }
}
#[derive(Default)]
pub(crate) struct ParagraphSlot {
    pub line: usize,
    pub source: Range<usize>,
    pub map: TransformMap,
    pub metrics: Vec<ParagraphMetricSpan>,
    pub paragraph: ShapedParagraph,
    pub paint: Vec<ParagraphPaintSpan>,
    pub tokens: Vec<HighlightSpan>,
    pub origin: [f32; 2],
    pub fold: Option<FoldRange>,
    pub foldable: bool,
    pub indent: usize,
    pub mode: LineWrapMode,
    pub first: bool,
    pub visual_start: usize,
    pub chunk: usize,
    pub number: ShapedParagraph,
    pub diff: Option<GitDiffKind>,
    pub accent: Option<Color>,
    epoch: u64,
    width: Option<f32>,
    used: u64,
}
/// Select one owner among inclusive ranges. At a shared boundary prefer the
/// ending run upstream and the starting run downstream.
pub(crate) fn resolve_seam<T>(
    candidates: impl Iterator<Item = T>,
    byte: usize,
    affinity: VisualAffinity,
    range: impl Fn(&T) -> Range<usize>,
) -> Option<T> {
    candidates
        .filter(|v| {
            let r = range(v);
            r.start <= byte && byte <= r.end
        })
        .min_by_key(|v| {
            let r = range(v);
            if affinity == VisualAffinity::Upstream {
                r.start == byte
            } else {
                r.end == byte
            }
        })
}
impl ParagraphSlot {
    pub fn used(&self) -> u64 {
        self.used
    }
    pub fn caret(&self, p: usize, a: VisualAffinity) -> Option<Rect> {
        if let Some(ghost) = self
            .map
            .runs
            .iter()
            .find(|r| r.kind == TransformKind::Ghost && r.doc.start == p)
        {
            return self.display_caret(ghost.display.start, VisualAffinity::Downstream);
        }
        let b = if a == VisualAffinity::Downstream {
            Bias::Right
        } else {
            Bias::Left
        };
        let at = self.map.map(p, b, false);
        self.display_caret(at, a)
    }
    pub fn display_caret(&self, p: usize, a: VisualAffinity) -> Option<Rect> {
        self.paragraph
            .caret_rect(
                p,
                if a == VisualAffinity::Downstream {
                    Affinity::Downstream
                } else {
                    Affinity::Upstream
                },
            )
            .map(|r| r.translated(self.origin))
    }
    pub fn first_rect(&self) -> Rect {
        let h = self
            .paragraph
            .visual_lines()
            .first()
            .map_or(self.paragraph.height(), |l| l.y_range.end - l.y_range.start);
        Rect::new(self.origin[0], self.origin[1], self.paragraph.width(), h)
    }
    pub fn hit(&self, pos: [f32; 2]) -> Option<fret_core::text::ParagraphHit> {
        self.paragraph
            .hit_test_point(pos[0] - self.origin[0], pos[1] - self.origin[1], false)
    }
}
/// Bounded resident paragraphs. Slots used by the current generation remain pinned,
/// even when the viewport itself exceeds the requested capacity.
#[derive(Default)]
pub(crate) struct ShapedParagraphCache {
    pub slots: Vec<ParagraphSlot>,
    pub stats: ShapedCacheStats,
    pub generation: u64,
    pub tick: u64,
}
pub(crate) struct ParagraphInput<'a> {
    pub line: usize,
    pub chunk: usize,
    pub style: &'a TextStyle,
    pub scale: f32,
    pub width: Option<f32>,
    pub private: bool,
}
impl ShapedParagraphCache {
    pub fn begin(&mut self, capacity: usize) {
        self.generation += 1;
        self.stats.capacity = capacity.max(1);
    }
    pub fn acquire(
        &mut self,
        request: ParagraphInput<'_>,
        map: &mut TransformMap,
        metrics: &mut Vec<ParagraphMetricSpan>,
        cache: &mut TextLayoutCache,
    ) -> usize {
        let ParagraphInput {
            line,
            chunk,
            style,
            scale,
            width,
            private,
        } = request;
        let index = self.slots.iter().position(|s| {
            s.line == line && s.chunk == chunk && s.map.text == map.text && s.metrics == *metrics
        });
        let i = index.unwrap_or_else(|| {
            if self.slots.len() >= self.stats.capacity
                && let Some((i, _)) = self
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.epoch != self.generation)
                    .min_by_key(|(_, s)| s.used)
            {
                return i;
            }
            self.slots.push(ParagraphSlot::default());
            self.slots.len() - 1
        });
        self.stats.cached_lines = self.slots.len();
        self.tick += 1;
        let slot = &mut self.slots[i];
        slot.epoch = self.generation;
        slot.used = self.tick;
        let compatible = slot.paragraph.is_compatible_with(cache);
        if !compatible || slot.map.text != map.text || slot.metrics != *metrics {
            self.stats.misses += 1;
            let request = ParagraphShapeRequest::new(&map.text, style.clone())
                .with_direction(fret_core::text::TextDirection::Auto)
                .with_scale_factor(scale)
                .with_metric_spans(metrics)
                .with_max_width(width)
                .with_private(private);
            cache.shape_paragraph(&request, &mut slot.paragraph);
        } else {
            self.stats.hits += 1;
            if slot.width != width {
                slot.paragraph.reflow_width(width, Alignment::Start, 0.);
                self.stats.reflows += 1;
            }
        }
        if !compatible || slot.line != line {
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(&(line + 1).to_string(), style.clone())
                    .with_scale_factor(scale),
                &mut slot.number,
            );
        }
        slot.line = line;
        slot.chunk = chunk;
        slot.width = width;
        slot.map.protected = private;
        slot.map.text.clone_from(&map.text);
        slot.map.runs.clone_from(&map.runs);
        slot.map.preedit_tabs.clone_from(&map.preedit_tabs);
        slot.map.start = map.start;
        slot.metrics.clone_from(metrics);
        i
    }
}
/// Visible structural and visual rows, with no cache mutation during queries.
#[derive(Default)]
pub struct DisplayMap {
    pub(crate) cache: ShapedParagraphCache,
    pub(crate) visible: Vec<usize>,
    pub(crate) semantic: Vec<usize>,
    pub(crate) gaps: Vec<(BlockSpacer, Rect)>,
}
impl std::fmt::Debug for DisplayMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DisplayMap")
            .field("visible", &self.visible.len())
            .finish_non_exhaustive()
    }
}
impl DisplayMap {
    // Only the final publication pins slots. Refinements and earlier layout passes
    // may have visited other paragraphs during this same generation.
    pub(crate) fn trim(&mut self) {
        let limit = self.cache.stats.capacity.max(self.semantic.len());
        if self.cache.slots.len() <= limit {
            return;
        }
        let slots = &mut self.cache.slots;
        // Temporarily use the pin tag as a 1-based semantic index. Both lists
        // can then follow a single linear partition even after a large spike.
        for slot in slots.iter_mut() {
            slot.epoch = 0;
        }
        for (position, &i) in self.semantic.iter().enumerate() {
            slots[i].epoch = position as u64 + 1;
        }
        for i in &mut self.visible {
            *i = slots[*i].epoch as usize - 1;
        }
        slots.select_nth_unstable_by_key(limit, |s| (s.epoch == 0, std::cmp::Reverse(s.used)));
        slots.truncate(limit);
        for (i, slot) in slots.iter_mut().enumerate() {
            if slot.epoch != 0 {
                self.semantic[slot.epoch as usize - 1] = i;
                slot.epoch = self.cache.generation;
            }
        }
        for i in &mut self.visible {
            *i = self.semantic[*i];
        }
        if slots.capacity() > limit.saturating_mul(2) {
            slots.shrink_to_fit();
        }
        self.cache.stats.cached_lines = slots.len();
    }

    pub(crate) fn rows(&self) -> impl DoubleEndedIterator<Item = &ParagraphSlot> {
        self.visible.iter().map(|&i| &self.cache.slots[i])
    }
    pub(crate) fn semantic_rows(&self) -> impl Iterator<Item = &ParagraphSlot> {
        self.semantic.iter().map(|&i| &self.cache.slots[i])
    }
    /// Visible paragraphs and their logical transforms, in paint order.
    pub fn paragraphs(
        &self,
    ) -> impl Iterator<Item = (usize, &TransformMap, &ShapedParagraph, [f32; 2])> {
        self.rows()
            .map(|s| (s.line, &s.map, &s.paragraph, s.origin))
    }
    /// Active wrap contract of a resident line.
    pub fn wrap_mode(&self, line: usize) -> Option<LineWrapMode> {
        self.rows().find(|s| s.line == line).map(|s| s.mode)
    }
    /// Visible inter-line gaps.
    pub fn spacers(&self) -> &[(BlockSpacer, Rect)] {
        &self.gaps
    }
}
#[derive(Debug, Default)]
pub(crate) struct OffViewportMeasureQueue(pub VecDeque<(usize, usize)>);
#[derive(Clone, Copy, Default)]
pub(crate) struct HighlightBox {
    pub fill: Color,
    pub border: Color,
    pub width: f32,
    pub radius: f32,
}
impl HighlightBox {
    pub fn solid(fill: Color) -> Self {
        Self {
            fill,
            ..Default::default()
        }
    }
    pub fn bordered(fill: Color, border: Color) -> Self {
        Self {
            fill,
            border,
            width: 1.,
            radius: 0.,
        }
    }
}
/// A publication valid until the next mutable preparation. Every query, including
/// native callbacks, uses the same pinned paragraphs and presentation coordinates.
#[derive(Default)]
pub struct PreparedViewportSnapshot {
    pub(crate) map: DisplayMap,
    pub(crate) regions: EditorLayoutRegions,
    pub(crate) scope: Option<FontScope>,
    pub(crate) scroll: (f64, f64),
    pub(crate) completion: crate::layers::CompletionMenu,
    pub(crate) scrollbars: [Option<Rect>; 2],
    pub(crate) pending: usize,
    pub(crate) measured: usize,
    pub(crate) theme: EditorTheme,
    pub(crate) rope: Rope,
    pub(crate) primary: SelectionRange,
    pub(crate) revision: u64,
    pub(crate) clauses: Vec<fret_core::text::PreeditClause>,
    pub(crate) preedit: Option<ActivePreedit>,
    pub(crate) projection: WindowedProjectionConfig,
    pub(crate) caret: Option<Rect>,
    pub(crate) mark: Option<Rect>,
    pub(crate) carets: Vec<(Rect, Color)>,
    pub(crate) fills: Vec<(Rect, HighlightBox)>,
    pub(crate) underlines: Vec<(Rect, Color, UnderlineStyle)>,
    pub(crate) columns: Vec<Rect>,
    pub(crate) bars: Vec<(Rect, Color)>,
    pub(crate) overview: Vec<OverviewMarker>,
    pub(crate) minimap: MinimapMetrics,
    pub(crate) minimap_lines: Vec<usize>,
    pub(crate) active_line: usize,
    pub(crate) indent_step: f32,
    pub(crate) highlight_line: bool,
    pub(crate) numbers: bool,
    pub(crate) window: Range<usize>,
    pub(crate) protected: bool,
    pub(crate) stamp: fret_core::text::TextInputStamp,
    pub(crate) incarnation: u64,
}
impl std::fmt::Debug for PreparedViewportSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedViewportSnapshot")
            .field("revision", &self.revision)
            .field("regions", &self.regions)
            .field("protected", &self.protected)
            .finish_non_exhaustive()
    }
}
impl PreparedViewportSnapshot {
    /// Immutable geometry and shaping results.
    pub fn display_map(&self) -> &DisplayMap {
        &self.map
    }
    /// Surface and column rectangles.
    pub fn regions(&self) -> EditorLayoutRegions {
        self.regions
    }
    /// Font namespace and revision used by this publication.
    pub fn font_scope(&self) -> FontScope {
        self.scope.unwrap_or(FontScope::new(0, 0))
    }
    /// Document-space pixel origin.
    pub fn scroll_offset(&self) -> (f64, f64) {
        self.scroll
    }
    /// Current cache diagnostics.
    pub fn stats(&self) -> ShapedCacheStats {
        self.map.cache.stats
    }
    /// Estimated chunks still queued for refinement.
    pub fn pending_measurements(&self) -> usize {
        self.pending
    }
    /// Offscreen refinements consumed by this preparation.
    pub fn offscreen_measurements(&self) -> usize {
        self.measured
    }
    /// Published primary caret.
    pub fn primary_caret(&self) -> Option<Rect> {
        self.caret
    }
    /// Bounds of the built-in completion popup, when visible.
    pub fn completion_bounds(&self) -> Option<Rect> {
        self.completion.bounds
    }
    /// Minimap geometry.
    pub fn minimap(&self) -> MinimapMetrics {
        self.minimap
    }
    /// Visible selection fragments, preserving disjoint bidi rectangles.
    pub fn selection_rects(&self, range: Range<usize>, mut emit: impl FnMut(Rect)) {
        for s in self.map.rows() {
            let r = s.map.interval(range.clone());
            if !r.is_empty() {
                s.paragraph
                    .selection_rects(r, |r| emit(r.translated(s.origin)));
            }
        }
    }
    /// Caret for a resident document byte.
    pub fn byte_rect(&self, byte: usize, affinity: VisualAffinity) -> Option<Rect> {
        resolve_seam(self.map.rows(), byte, affinity, |s| s.source.clone())?.caret(byte, affinity)
    }
    pub(crate) fn nearest(&self, pos: [f32; 2]) -> Option<&ParagraphSlot> {
        self.map.rows().min_by(|a, b| {
            let distance = |s: &ParagraphSlot| {
                let [x, y] = s.origin;
                let dx = (pos[0] - pos[0].clamp(x, x + s.paragraph.width())).abs();
                let dy = (pos[1] - pos[1].clamp(y, y + s.paragraph.height())).abs();
                (dy, dx)
            };
            distance(a)
                .partial_cmp(&distance(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }
}

impl std::fmt::Debug for TransformMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TransformMap { <redacted> }")
    }
}
