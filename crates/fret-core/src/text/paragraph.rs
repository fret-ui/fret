//! Standalone editable paragraph geometry in logical pixels.

use super::{
    Affinity, Alignment, Caret, FontFeatureSettings, FontStyle, FontVariationSettings, FontWeight,
    InlineBox, SemanticTextRun, TextDecorationStyle, TextDirection, TextLayout, TextLayoutCache,
    TextStyle, cache, logical_rect, positive_or, rich::LayoutSpan, semantics,
    typography::visual_groups_with_runs,
};
use crate::EditorPaintContext;
use fret_render::{Color, FontScope, PositionedGlyph, Rect};
pub use parley::layout::BreakReason;
use parley::{Cluster, Cursor, PositionedLayoutItem, Selection, layout::IndentOptions};
use smol_str::SmolStr;
use std::ops::Range;

/// Overrides that require shaping. Later declarations win per property.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ParagraphMetricSpan {
    /// Half-open UTF-8 byte range.
    pub range: Range<usize>,
    /// CSS family list.
    pub font_family: Option<SmolStr>,
    /// Language for shaping and font fallback.
    pub lang: Option<SmolStr>,
    /// Size in logical pixels.
    pub size: Option<f32>,
    /// Font weight.
    pub weight: Option<FontWeight>,
    /// Upright, italic or oblique.
    pub font_style: Option<FontStyle>,
    /// Stretch ratio relative to normal.
    pub font_width: Option<f32>,
    /// Extra tracking in logical pixels.
    pub letter_spacing: Option<f32>,
    /// Extra word spacing in logical pixels.
    pub word_spacing: Option<f32>,
    /// OpenType features.
    pub font_features: Option<FontFeatureSettings>,
    /// Variable font axes.
    pub font_variations: Option<FontVariationSettings>,
    /// Optional object at a U+FFFC placeholder.
    pub inline_box: Option<ParagraphInlineBox>,
}

/// An inline object occupying a U+FFFC placeholder, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ParagraphInlineBox {
    /// Caller-owned object identity.
    pub id: u64,
    /// Byte offset of the placeholder.
    pub byte_index: usize,
    /// Inline advance.
    pub width: f32,
    /// Block extent.
    pub height: f32,
    /// Baseline from the top, or optical cap-height alignment when absent.
    pub baseline_offset: Option<f32>,
}

/// Paint-only overrides. Changing any field leaves the layout intact.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ParagraphPaintStyle {
    /// Glyph ink, inheriting the paragraph ink when absent.
    pub foreground: Option<Color>,
    /// Fill behind the text.
    pub background: Option<Color>,
    /// Underline pattern.
    pub underline: Option<TextDecorationStyle>,
    /// Underline ink, defaulting to the glyph ink.
    pub decoration_color: Option<Color>,
}

/// Paint for a half-open range. Ligatures follow their first logical byte.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ParagraphPaintSpan {
    /// UTF-8 byte range.
    pub range: Range<usize>,
    /// Visual overrides.
    pub style: ParagraphPaintStyle,
}

impl ParagraphPaintSpan {
    /// Associates paint with a source range.
    pub fn new(range: Range<usize>, style: ParagraphPaintStyle) -> Self {
        Self { range, style }
    }
}

/// Borrowed shaping inputs. Paint spans are supplied only at draw time.
#[must_use]
pub struct ParagraphShapeRequest<'a> {
    pub(super) text: &'a str,
    pub(super) style: TextStyle,
    pub(super) scale_factor: f32,
    pub(super) quantize: bool,
    max_width: Option<f32>,
    hanging_indent: f32,
    metric_spans: &'a [ParagraphMetricSpan],
    inline_boxes: &'a [ParagraphInlineBox],
    is_private: bool,
}

impl<'a> ParagraphShapeRequest<'a> {
    /// Starts with the style's alignment and direction and unbounded width.
    pub fn new(text: &'a str, style: TextStyle) -> Self {
        Self {
            text,
            style,
            scale_factor: 1.0,
            quantize: true,
            max_width: None,
            hanging_indent: 0.0,
            metric_spans: &[],
            inline_boxes: &[],
            is_private: false,
        }
    }

    /// Sets the base direction. Inherited direction defaults to LTR without a parent.
    pub fn with_direction(mut self, direction: TextDirection) -> Self {
        self.style.direction = direction;
        self
    }

    /// Sets physical pixels per logical pixel.
    pub fn with_scale_factor(mut self, scale: f32) -> Self {
        self.scale_factor = positive_or(scale, 1.0);
        self
    }

    /// Enables or disables Parley's vertical metric quantization.
    pub fn with_quantize(mut self, quantize: bool) -> Self {
        self.quantize = quantize;
        self
    }

    /// Sets the available width in logical pixels.
    pub fn with_max_width(mut self, width: Option<f32>) -> Self {
        self.max_width = width;
        self
    }

    /// Sets line alignment.
    pub fn with_alignment(mut self, alignment: Alignment) -> Self {
        self.style.alignment = alignment;
        self
    }

    /// Indents soft-wrapped continuation lines by this many logical pixels.
    pub fn with_hanging_indent(mut self, indent: f32) -> Self {
        self.hanging_indent = indent;
        self
    }

    /// Supplies metric overrides in declaration order. Invalid byte ranges are ignored.
    pub fn with_metric_spans(mut self, spans: &'a [ParagraphMetricSpan]) -> Self {
        self.metric_spans = spans;
        self
    }

    /// Supplies objects in addition to those attached to metric spans.
    pub fn with_inline_boxes(mut self, boxes: &'a [ParagraphInlineBox]) -> Self {
        self.inline_boxes = boxes;
        self
    }

    /// Selects private atlas residency and suppresses semantic export.
    pub fn with_private(mut self, private: bool) -> Self {
        self.is_private = private;
        self
    }

    pub(super) fn boxes(&self) -> impl Iterator<Item = InlineBox> + '_ {
        self.inline_boxes
            .iter()
            .copied()
            .chain(self.metric_spans.iter().filter_map(|s| s.inline_box))
            .map(|b| InlineBox {
                id: b.id,
                index: b.byte_index,
                width: b.width,
                height: b.height,
                baseline: b.baseline_offset,
                vertical_align: Default::default(),
            })
    }
    pub(super) fn layout_spans(&self) -> impl Iterator<Item = LayoutSpan<'_>> {
        self.metric_spans
            .iter()
            .filter(|s| !s.range.is_empty() && self.text.get(s.range.clone()).is_some())
            .map(|s| LayoutSpan {
                range: s.range.clone(),
                family: s.font_family.as_deref(),
                lang: s.lang.as_deref(),
                style: s.font_style,
                size: s.size.filter(|v| v.is_finite() && *v > 0.0),
                weight: s.weight,
                font_width: s.font_width.filter(|v| v.is_finite() && *v > 0.0),
                letter_spacing: s.letter_spacing.filter(|v| v.is_finite()),
                word_spacing: s.word_spacing.filter(|v| v.is_finite()),
                features: s.font_features.as_ref(),
                variations: s.font_variations.as_ref(),
            })
    }
}

/// Geometry of one visual line relative to the paragraph origin.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ShapedVisualLineMetrics {
    /// Alphabetic baseline.
    pub baseline: f32,
    /// Content extent above the baseline.
    pub ascent: f32,
    /// Content extent below the baseline.
    pub descent: f32,
    /// Vertical line box.
    pub y_range: Range<f32>,
    /// Covered UTF-8 range.
    pub bytes: Range<usize>,
    /// Wrapping, explicit newline, or end of text.
    pub break_reason: BreakReason,
    /// Applied continuation indent.
    pub indent: f32,
    /// Resolved base direction for alignment.
    pub direction: TextDirection,
}

/// A cursor hit in paragraph coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParagraphHit {
    /// UTF-8 insertion offset.
    pub byte_offset: usize,
    /// Side of a directional or wrap boundary.
    pub affinity: Affinity,
    /// Zero-based visual line.
    pub line_index: usize,
    /// Whether the point hit a cluster directly.
    pub is_inside: bool,
}

/// A rejected draw emits no paragraph primitives.
#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParagraphPaintError {
    /// The glyph IDs belong to another resolver or revision.
    #[error("incompatible paragraph font scope")]
    FontScopeMismatch,
    /// Ranges must be sorted, disjoint and on UTF-8 boundaries.
    #[error("invalid paragraph paint spans")]
    InvalidSpans,
}

/// Reusable shaping and visual geometry, independent of any retained node.
#[derive(Default)]
pub struct ShapedParagraph {
    pub(super) layout: TextLayout,
    pub(super) map: Option<std::sync::Arc<super::geometry::DisplayMap>>,
    scope: Option<FontScope>,
    dictionary_revision: u64,
    private: bool,
    text: super::buffer::EditBuffer,
    lines: Vec<ShapedVisualLineMetrics>,
    // Logical run starts survive visual reordering and line-edge reshaping.
    fonts: Vec<(usize, u32)>,
    glyphs: Vec<PositionedGlyph>,
}

impl ShapedParagraph {
    pub(super) fn install(
        &mut self,
        request: &ParagraphShapeRequest<'_>,
        scope: FontScope,
        dictionary_revision: u64,
        mut intern: impl FnMut(&parley::Run<'_, ()>) -> u32,
    ) {
        self.scope = Some(scope);
        self.dictionary_revision = dictionary_revision;
        self.private = request.is_private;
        self.text.replace(0..self.text.len(), request.text);
        self.break_lines(
            request.max_width,
            request.style.alignment,
            request.hanging_indent,
        );
        self.fonts.clear();
        for line in self.layout.lines() {
            for run in line.runs().filter(|r| !r.text_range().is_empty()) {
                self.fonts.push((run.text_range().start, intern(&run)));
            }
        }
        self.fonts.sort_unstable_by_key(|pair| pair.0);
        self.fonts.dedup_by_key(|pair| pair.1);
        self.position();
    }

    /// The resolver namespace and combined font and dictionary revision, or zero before shaping.
    pub fn font_scope(&self) -> FontScope {
        self.scope.unwrap_or(FontScope::new(0, 0))
    }

    /// Whether the current cache may resolve this paragraph's glyph IDs.
    pub fn is_compatible_with(&self, cache: &TextLayoutCache) -> bool {
        self.scope == Some(cache.font_scope())
            && self.dictionary_revision == cache.dictionary_revision()
    }

    /// Whether this paragraph requires isolated glyph residency.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Current visual line summaries, including empty lines.
    pub fn visual_lines(&self) -> &[ShapedVisualLineMetrics] {
        &self.lines
    }

    /// Inline advance of the final visual line in logical pixels, including
    /// hanging whitespace. An unshaped paragraph has zero advance.
    pub fn last_line_advance(&self) -> f32 {
        self.layout
            .lines()
            .next_back()
            .map_or(0., |line| line.metrics().advance / self.layout.scale())
    }

    /// Right edge of the final visual line relative to the paragraph origin,
    /// including alignment and hanging whitespace, in logical pixels.
    pub fn last_line_right_edge(&self) -> f32 {
        self.layout.lines().next_back().map_or(0., |line| {
            let metrics = line.metrics();
            (metrics.inline_min_coord + metrics.offset + metrics.advance) / self.layout.scale()
        })
    }

    /// Measured logical width excluding hanging whitespace.
    pub fn width(&self) -> f32 {
        cache::logical_measure_width(self.layout.width(), self.layout.scale())
    }

    /// Measured logical height.
    pub fn height(&self) -> f32 {
        self.layout.height() / self.layout.scale()
    }

    /// Rebreaks the retained shaping. Parley can reshape line edges without resolving fonts again.
    pub fn reflow_width(
        &mut self,
        max_width: Option<f32>,
        alignment: Alignment,
        hanging_indent: f32,
    ) {
        if self.scope.is_none() {
            return;
        }
        self.break_lines(max_width, alignment, hanging_indent);
        self.position();
    }

    fn break_lines(&mut self, width: Option<f32>, alignment: Alignment, indent: f32) {
        let scale = self.layout.scale();
        let key = width
            .map(|w| w * scale)
            .filter(|w| w.is_finite())
            .map(|w| w.max(0.0).to_bits());
        self.layout.set_text_indent(
            positive_or(indent * scale, 0.0),
            IndentOptions {
                each_line: true,
                hanging: true,
            },
        );
        self.layout.set_alignment(alignment, Default::default());
        cache::break_text_lines(&mut self.layout, key);
    }

    fn position(&mut self) {
        self.lines.clear();
        self.glyphs.clear();
        let scale = self.layout.scale();
        for line in self.layout.lines() {
            let m = line.metrics();
            self.lines.push(ShapedVisualLineMetrics {
                baseline: m.baseline / scale,
                ascent: (m.baseline - m.content_block_min_coord) / scale,
                descent: (m.content_block_max_coord - m.baseline) / scale,
                y_range: m.block_min_coord / scale..m.block_max_coord / scale,
                bytes: {
                    let range = line.text_range();
                    self.source_byte(range.start)..self.source_byte(range.end)
                },
                break_reason: line.break_reason(),
                indent: m.indent / scale,
                direction: semantics::direction(self.layout.is_rtl()),
            });
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(g) = item else {
                    continue;
                };
                let run = g.run();
                let index = self
                    .fonts
                    .partition_point(|(start, _)| *start <= run.text_range().start);
                let Some(&(_, font_id)) = self.fonts[..index].last() else {
                    continue;
                };
                let size_px_q4 = (run.font_size() * 16.0).round() as u16;
                self.glyphs.extend(g.positioned_glyphs().map(|glyph| {
                    cache::positioned_glyph(glyph, font_id, size_px_q4, [0.0; 2], scale)
                }));
            }
        }
    }

    /// Visits positioned object rectangles without exposing Parley layout storage.
    pub fn inline_boxes(&self, mut visit: impl FnMut(u64, Rect)) {
        let s = self.layout.scale();
        for item in self.layout.lines().flat_map(|l| l.items()) {
            if let PositionedLayoutItem::InlineBox(b) = item {
                visit(b.id, Rect::new(b.x / s, b.y / s, b.width / s, b.height / s));
            }
        }
    }

    fn source_byte(&self, display: usize) -> usize {
        self.map
            .as_ref()
            .map_or(display, |map| map.source_byte(display))
    }

    fn cursor(&self, byte: usize, affinity: Affinity) -> Option<Cursor> {
        (!self.lines.is_empty() && self.text.is_char_boundary(byte)).then(|| {
            Cursor::from_byte_index(
                &self.layout,
                self.map
                    .as_ref()
                    .map_or(byte, |map| map.display_byte(byte, affinity)),
                affinity,
            )
        })
    }

    /// One logical pixel wide, attached to the requested visual side of the cursor.
    pub fn caret_rect(&self, byte_offset: usize, affinity: Affinity) -> Option<Rect> {
        let cursor = self.cursor(byte_offset, affinity)?;
        super::geometry::logical_caret(&self.layout, cursor, |m, x| {
            logical_rect(
                &self.layout,
                Rect::default(),
                super::geometry::caret_box(m, x, self.layout.scale()),
            )
        })
    }

    /// Hit tests in logical coordinates, optionally requiring a direct cluster hit.
    pub fn hit_test_point(&self, x: f32, y: f32, exact: bool) -> Option<ParagraphHit> {
        let (x, y) = (x * self.layout.scale(), y * self.layout.scale());
        if self.lines.is_empty() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let inside = Cluster::from_point_exact(&self.layout, x, y).filter(|(c, _)| {
            let m = c.line().metrics();
            y >= m.block_min_coord && y <= m.block_max_coord
        });
        if exact && inside.is_none() {
            return None;
        }
        let cursor = Cursor::from_point(&self.layout, x, y);
        let line_index = inside
            .or_else(|| Cluster::from_point(&self.layout, x, y))
            .map_or(self.lines.len() - 1, |(c, _)| c.path().line_index());
        Some(ParagraphHit {
            byte_offset: self.source_byte(cursor.index()),
            affinity: cursor.affinity(),
            line_index,
            is_inside: inside.is_some(),
        })
    }

    /// Moves to the adjacent visual cursor stop, including stops inside ligatures.
    pub fn visual_move_horizontal(
        &self,
        byte_offset: usize,
        affinity: Affinity,
        move_right: bool,
    ) -> Option<Caret> {
        let c = self.cursor(byte_offset, affinity)?;
        let next = if move_right {
            c.next_visual(&self.layout)
        } else {
            c.previous_visual(&self.layout)
        };
        Some(Caret {
            byte: self.source_byte(next.index()),
            affinity: next.affinity(),
        })
    }

    /// Streams disjoint visual segments without allocating. Invalid ranges emit nothing.
    pub fn selection_rects(&self, range: Range<usize>, mut emit: impl FnMut(Rect)) {
        if range.is_empty() {
            return;
        }
        let (Some(a), Some(b)) = (
            self.cursor(range.start, Affinity::Downstream),
            self.cursor(range.end, Affinity::Upstream),
        ) else {
            return;
        };
        Selection::new(a, b).geometry_with(&self.layout, |r, _| {
            emit(logical_rect(&self.layout, Rect::default(), r))
        });
    }

    /// Encloses every segment, including visually separated bidirectional runs.
    pub fn selection_bounds(&self, range: Range<usize>) -> Option<Rect> {
        let mut bounds: Option<Rect> = None;
        self.selection_rects(range, |r| {
            bounds = Some(bounds.and_then(|b| b.bounding_union(r)).unwrap_or(r))
        });
        bounds
    }

    /// Appends directional semantic runs. Private paragraphs never export runs.
    pub fn collect_semantic_runs(&self, origin: [f32; 2], out: &mut Vec<SemanticTextRun>) {
        let base = out.last().map_or(0, |run| run.line.saturating_add(1));
        self.collect_semantic_runs_at_line(origin, base, out);
    }

    /// Appends runs starting at an explicit visual line and returns the next line.
    pub fn collect_semantic_runs_at_line(
        &self,
        origin: [f32; 2],
        base: usize,
        out: &mut Vec<SemanticTextRun>,
    ) -> usize {
        if !self.private && self.scope.is_some() {
            let first = out.len();
            semantics::collect_runs(
                self.text.as_str(),
                &self.layout,
                Rect::new(origin[0], origin[1], self.width(), self.height()),
                self.map.as_deref(),
                None,
                out,
            );
            for run in &mut out[first..] {
                run.line = base.saturating_add(run.line);
            }
            return base.saturating_add(self.lines.len());
        }
        base
    }

    /// Paints sorted disjoint byte spans without reshaping or rebreaking the paragraph.
    pub fn paint_glyphs(
        &self,
        origin: [f32; 2],
        default_color: Color,
        paint_spans: &[ParagraphPaintSpan],
        ctx: &mut EditorPaintContext<'_>,
    ) -> Result<(), ParagraphPaintError> {
        let scope = self.scope.ok_or(ParagraphPaintError::FontScopeMismatch)?;
        ctx.check_scope(scope)?;
        let mut end = 0;
        for span in paint_spans {
            if span.range.start < end || self.text.get(span.range.clone()).is_none() {
                return Err(ParagraphPaintError::InvalidSpans);
            }
            end = span.range.end;
        }
        if paint_spans.is_empty() {
            return ctx.push_glyph_run_checked(
                scope,
                &self.glyphs,
                origin,
                default_color,
                self.private,
            );
        }
        if paint_spans.iter().any(|s| s.style.background.is_some()) {
            self.fragments(paint_spans, |_, bounds, _, style| {
                if let Some(bg) = style.background {
                    ctx.fill_rect(bounds.translated(origin), bg);
                }
                Ok(())
            })?;
        }
        // Coalesce adjacent glyphs even when decoration or fallback changes.
        let mut start = 0;
        let mut color = default_color;
        self.fragments(paint_spans, |glyphs, _, _, style| {
            let ink = style.foreground.unwrap_or(default_color);
            if ink != color {
                ctx.push_glyph_run_checked(
                    scope,
                    &self.glyphs[start..glyphs.start],
                    origin,
                    color,
                    self.private,
                )?;
                color = ink;
                start = glyphs.start;
            }
            Ok(())
        })?;
        ctx.push_glyph_run_checked(scope, &self.glyphs[start..], origin, color, self.private)?;
        if paint_spans.iter().any(|s| s.style.underline.is_some()) {
            self.fragments(paint_spans, |_, _, line, style| {
                if let Some(pattern) = style.underline {
                    let ink = style
                        .decoration_color
                        .or(style.foreground)
                        .unwrap_or(default_color);
                    ctx.decoration_underline(line.translated(origin), ink, pattern);
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    // Walk visual clusters once per active pass, using a binary search per group.
    // Group by run so fallback fonts contribute their own underline metrics.
    fn fragments(
        &self,
        spans: &[ParagraphPaintSpan],
        mut visit: impl FnMut(
            Range<usize>,
            Rect,
            Rect,
            ParagraphPaintStyle,
        ) -> Result<(), ParagraphPaintError>,
    ) -> Result<(), ParagraphPaintError> {
        let scale = self.layout.scale();
        let mut base = 0;
        for line in self.layout.lines() {
            let m = line.metrics();
            let style_at = |byte| {
                let i = spans.partition_point(|s| s.range.end <= byte);
                spans
                    .get(i)
                    .filter(|s| s.range.contains(&byte))
                    .map_or_else(ParagraphPaintStyle::default, |s| s.style)
            };
            let mut groups = visual_groups_with_runs(line)
                .map(|(g, r)| {
                    let style = style_at(self.source_byte(g.text.start));
                    (g, r, style)
                })
                .peekable();
            let mut count = 0;
            while let Some((mut group, run, style)) = groups.next() {
                while let Some((next, _, _)) =
                    groups.next_if(|(_, r, s)| r.index() == run.index() && *s == style)
                {
                    group.x.end = next.x.end;
                    group.glyphs.end = next.glyphs.end;
                }
                let font = run.font_metrics();
                let x = group.x.start / scale;
                let width = (group.x.end - group.x.start) / scale;
                let background = Rect::new(
                    x,
                    m.content_block_min_coord / scale,
                    width,
                    (m.content_block_max_coord - m.content_block_min_coord) / scale,
                );
                let mark = Rect::new(
                    x,
                    (m.baseline - font.underline_offset) / scale,
                    width,
                    positive_or(font.underline_size, scale) / scale,
                );
                count = group.glyphs.end;
                visit(
                    base + group.glyphs.start..base + count,
                    background,
                    mark,
                    style,
                )?;
            }
            base += count;
        }
        Ok(())
    }
}

impl std::fmt::Debug for ParagraphShapeRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParagraphShapeRequest")
            .field("private", &self.is_private)
            .field("max_width", &self.max_width)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ShapedParagraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShapedParagraph")
            .field("scope", &self.scope)
            .field("private", &self.private)
            .finish_non_exhaustive()
    }
}
