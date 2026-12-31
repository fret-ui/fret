//! Standalone editable paragraph geometry in logical pixels.

use super::{
    Affinity, Alignment, Caret, FontFeatureSettings, FontSnapshot, FontStyle,
    FontVariationSettings, FontWeight, GlyphModifierContext, GlyphModifierOutput, InlineBox,
    SemanticTextRun, TextDecorationStyle, TextDirection, TextLayout, TextLayoutCache,
    TextRenderMode, TextStyle, cache, logical_rect, positive_or, rich::LayoutSpan, semantics,
    typography::visual_groups_with_runs,
};
use crate::EditorPaintContext;
use fret_render::{
    Color, DrawList, FontInstanceKey, FontScope, GlyphModulation, GlyphRunFlags, GlyphRunSource,
    PositionedGlyph, Rect,
};
pub use parley::layout::BreakReason;
use parley::{Cluster, Cursor, PositionedLayoutItem, Selection, layout::IndentOptions};
use skrifa::{FontRef, GlyphId, MetadataProvider, instance::Size};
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
    /// Draw a line through the text using the selected font's metrics.
    pub strikethrough: bool,
    /// Decoration ink, defaulting to the glyph ink.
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

/// A directional run in visual order, with distances in logical pixels.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ShapedParagraphRun {
    /// Index into the visual lines.
    pub line_index: usize,
    /// Original UTF-8 bytes covered by the run.
    pub byte_range: Range<usize>,
    /// Positioned glyphs in the paragraph.
    pub glyph_range: Range<usize>,
    /// Local ID in the paragraph's font snapshot.
    pub font_id: u32,
    /// Stable identity of the selected instance.
    pub font_key: Option<FontInstanceKey>,
    /// Logical font size.
    pub font_size: f32,
    /// Whether the logical direction is right to left.
    pub is_rtl: bool,
    /// Baseline relative to the paragraph top.
    pub baseline: f32,
    /// Inline advance including spacing.
    pub advance: f32,
}

/// A visual cluster, keeping all components of a ligature together.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct ShapedParagraphCluster {
    /// Index into the visual lines.
    pub line_index: usize,
    /// Index into the paragraph's runs.
    pub run_index: usize,
    /// Original UTF-8 bytes. Display-only isolates have empty ranges.
    pub byte_range: Range<usize>,
    /// Positioned glyphs in the paragraph.
    pub glyph_range: Range<usize>,
    /// Inline advance in logical pixels.
    pub advance: f32,
    /// Whether the logical direction is right to left.
    pub is_rtl: bool,
    /// Whether the source consists of whitespace.
    pub is_whitespace: bool,
}

/// A missing glyph and its source location, without the text itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MissingGlyphDiagnostic {
    /// Index into the visual lines.
    pub line_index: usize,
    /// Original UTF-8 bytes of the affected cluster.
    pub byte_range: Range<usize>,
    /// Local ID in the paragraph's font snapshot.
    pub font_id: u32,
    /// Stable identity of the selected instance.
    pub font_key: Option<FontInstanceKey>,
}

/// Reusable shaping and visual geometry, independent of any retained node.
#[derive(Default)]
pub struct ShapedParagraph {
    pub(super) layout: TextLayout,
    pub(super) map: Option<std::sync::Arc<super::geometry::DisplayMap>>,
    snapshot: Option<FontSnapshot>,
    dictionary_revision: u64,
    render_mode: TextRenderMode,
    private: bool,
    text: super::buffer::EditBuffer,
    lines: Vec<ShapedVisualLineMetrics>,
    // Logical run starts survive visual reordering and line-edge reshaping.
    fonts: Vec<(usize, u32)>,
    glyphs: Vec<PositionedGlyph>,
    runs: Vec<ShapedParagraphRun>,
    clusters: Vec<ShapedParagraphCluster>,
    missing: Vec<MissingGlyphDiagnostic>,
    ink: Rect,
}

impl ShapedParagraph {
    pub(super) fn install(
        &mut self,
        request: &ParagraphShapeRequest<'_>,
        cache: &mut TextLayoutCache,
    ) {
        self.snapshot = None;
        self.dictionary_revision = cache.dictionary_revision();
        self.private = request.is_private;
        self.render_mode = request.style.render_mode;
        self.text.replace(0..self.text.len(), request.text);
        self.break_lines(
            request.max_width,
            request.style.alignment,
            request.hanging_indent,
        );
        self.fonts.clear();
        for line in self.layout.lines() {
            for run in line.runs().filter(|r| !r.text_range().is_empty()) {
                self.fonts
                    .push((run.text_range().start, cache.intern_paragraph_font(&run)));
            }
        }
        self.fonts.sort_unstable_by_key(|pair| pair.0);
        self.fonts.dedup_by_key(|pair| pair.1);
        self.snapshot = Some(cache.font_snapshot());
        self.position();
    }

    /// The resolver namespace and combined font and dictionary revision, or zero before shaping.
    pub fn font_scope(&self) -> FontScope {
        self.snapshot
            .as_ref()
            .map_or(FontScope::new(0, 0), FontSnapshot::font_scope)
    }

    /// Whether the current cache may resolve this paragraph's glyph IDs.
    pub fn is_compatible_with(&self, cache: &TextLayoutCache) -> bool {
        self.snapshot.is_some()
            && self.font_scope() == cache.font_scope()
            && self.dictionary_revision == cache.dictionary_revision()
    }

    /// Whether this paragraph requires isolated glyph residency.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Captured resolver, usable after the original cache changes or is dropped.
    pub fn font_snapshot(&self) -> Option<&FontSnapshot> {
        self.snapshot.as_ref()
    }

    /// Positioned glyphs relative to the paragraph origin, in drawing order.
    pub fn glyphs(&self) -> &[PositionedGlyph] {
        &self.glyphs
    }

    /// Directional runs in visual order across all lines.
    pub fn runs(&self) -> &[ShapedParagraphRun] {
        &self.runs
    }

    /// Shaping clusters in visual order across all lines.
    pub fn clusters(&self) -> &[ShapedParagraphCluster] {
        &self.clusters
    }

    /// Measured paragraph box in logical pixels.
    pub fn logical_bounds(&self) -> Rect {
        Rect::new(0., 0., self.width(), self.height())
    }

    /// Union of glyph ink in logical pixels, using advance boxes for unoutlined glyphs.
    pub fn ink_bounds(&self) -> Rect {
        self.ink
    }

    /// One location per source-backed glyph shaped to the missing glyph ID.
    /// With no registered or system fonts, shaping emits no glyphs and no diagnostics.
    pub fn missing_glyphs(&self) -> &[MissingGlyphDiagnostic] {
        &self.missing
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
        if self.snapshot.is_none() {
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
        self.runs.clear();
        self.clusters.clear();
        self.missing.clear();
        let mut ink: Option<Rect> = None;
        let scale = self.layout.scale();
        for (line_index, line) in self.layout.lines().enumerate() {
            let base = self.glyphs.len();
            let m = line.metrics();
            self.lines.push(ShapedVisualLineMetrics {
                baseline: m.baseline / scale,
                ascent: (m.baseline - m.content_block_min_coord) / scale,
                descent: (m.content_block_max_coord - m.baseline) / scale,
                y_range: m.block_min_coord / scale..m.block_max_coord / scale,
                bytes: self.source_range(line.text_range()),
                break_reason: line.break_reason(),
                indent: m.indent / scale,
                direction: semantics::direction(self.layout.is_rtl()),
            });
            // Parley's positioned items can split at an inline box or style change.
            // Keep their exact pen positions, then index them by visual shaping group.
            let font_id_at = |start| {
                let index = self.fonts.partition_point(|(byte, _)| *byte <= start);
                self.fonts[..index].last().map(|&(_, id)| id)
            };
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(g) = item else {
                    continue;
                };
                let run = g.run();
                let Some(font_id) = font_id_at(run.text_range().start) else {
                    break;
                };
                let size_px_q4 = (run.font_size() * 16.0).round() as u16;
                self.glyphs.extend(g.positioned_glyphs().map(|glyph| {
                    cache::positioned_glyph(glyph, font_id, size_px_q4, [0.0; 2], scale)
                }));
            }
            let mut groups = visual_groups_with_runs(line).peekable();
            while let Some((first, run)) = groups.peek() {
                let run = *run;
                let Some(font_id) = font_id_at(run.text_range().start) else {
                    break;
                };
                let font = self.snapshot.as_ref().and_then(|s| s.font(font_id));
                let font_key = font.map(|f| f.instance_key());
                let font_size = run.font_size() / scale;
                let coords =
                    cache::skrifa_coords(font.map_or(&[], |f| f.normalized_coords.as_slice()));
                let run_ink = font.and_then(|font| {
                    RunInk::new(font.source(), &coords, font_size, run.font_metrics(), scale)
                });
                let run_index = self.runs.len();
                let start = base + first.glyphs.start;
                let mut end = start;
                while let Some((group, _)) = groups.next_if(|(_, r)| r.index() == run.index()) {
                    end = base + group.glyphs.end;
                    let glyph_range = base + group.glyphs.start..end;
                    let byte_range = self.source_range(group.text);
                    let is_whitespace = !byte_range.is_empty()
                        && self
                            .text
                            .get(byte_range.clone())
                            .is_some_and(|s| s.chars().all(char::is_whitespace));
                    let advance = (group.x.end - group.x.start) / scale;
                    for glyph in self.glyphs.get(glyph_range.clone()).unwrap_or_default() {
                        if byte_range.is_empty() {
                            continue;
                        }
                        if glyph.key.glyph_id == 0 {
                            self.missing.push(MissingGlyphDiagnostic {
                                line_index,
                                byte_range: byte_range.clone(),
                                font_id,
                                font_key,
                            });
                        } else if is_whitespace {
                            continue;
                        }
                        let Some(run_ink) = &run_ink else { continue };
                        let bounds = run_ink.glyph_ink(glyph, advance);
                        if bounds.width > 0. && bounds.height > 0. {
                            ink = Some(
                                ink.and_then(|old| old.bounding_union(bounds))
                                    .unwrap_or(bounds),
                            );
                        }
                    }
                    self.clusters.push(ShapedParagraphCluster {
                        line_index,
                        run_index,
                        byte_range,
                        glyph_range,
                        advance,
                        is_rtl: run.is_rtl(),
                        is_whitespace,
                    });
                }
                self.runs.push(ShapedParagraphRun {
                    line_index,
                    byte_range: self.source_range(run.text_range()),
                    glyph_range: start..end,
                    font_id,
                    font_key,
                    font_size,
                    is_rtl: run.is_rtl(),
                    baseline: m.baseline / scale,
                    advance: run.advance() / scale,
                });
            }
        }
        self.ink = ink.unwrap_or_default();
    }

    fn source_range(&self, display: Range<usize>) -> Range<usize> {
        let Some(map) = self.map.as_deref() else {
            return display;
        };
        let start = map.source_byte(display.start);
        start..map.source_end(display.end).max(start)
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
        if !self.private && self.snapshot.is_some() {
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
        self.paint(origin, default_color, paint_spans, PaintTarget::Editor(ctx))
    }

    /// Returns the raster policy used for draw-list emission.
    pub fn render_mode(&self) -> TextRenderMode {
        self.render_mode
    }

    /// Changes the raster policy without reshaping or breaking lines.
    pub fn set_render_mode(&mut self, mode: TextRenderMode) {
        self.render_mode = mode;
    }

    /// Emits styled text and samples each painted glyph in visual order.
    /// Private paragraphs bypass the callback entirely.
    pub fn emit_draw_list_with_modifier(
        &self,
        origin: [f32; 2],
        default_color: Color,
        paint_spans: &[ParagraphPaintSpan],
        time_seconds: f64,
        mut modify: impl FnMut(&GlyphModifierContext) -> GlyphModifierOutput,
        out: &mut DrawList,
    ) -> Result<(), ParagraphPaintError> {
        if self.private {
            return self.emit_draw_list_styled(origin, default_color, paint_spans, out);
        }
        let mut cluster_index = 0;
        let mut sample = |glyph_ordinal: usize| {
            let cluster = loop {
                let Some(cluster) = self.clusters.get(cluster_index) else {
                    return GlyphModifierOutput::IDENTITY;
                };
                if cluster.glyph_range.contains(&glyph_ordinal) {
                    break cluster;
                }
                if glyph_ordinal < cluster.glyph_range.start {
                    return GlyphModifierOutput::IDENTITY;
                }
                cluster_index += 1;
            };
            modify(&GlyphModifierContext {
                glyph_ordinal,
                glyph_count: self.glyphs.len(),
                cluster_index,
                cluster_count: self.clusters.len(),
                line_index: cluster.line_index,
                byte_range: cluster.byte_range.clone(),
                time_seconds,
            })
            .sanitized()
        };
        self.paint(
            origin,
            default_color,
            paint_spans,
            PaintTarget::List(out, Some(&mut sample)),
        )
    }

    /// Emits this paragraph directly into a compatible draw list.
    pub fn emit_draw_list(
        &self,
        origin: [f32; 2],
        color: Color,
        out: &mut DrawList,
    ) -> Result<(), ParagraphPaintError> {
        self.emit_draw_list_styled(origin, color, &[], out)
    }

    /// Emits backgrounds, glyphs and decorations with sorted, disjoint source spans.
    /// An empty list adopts the paragraph's font scope after validation.
    pub fn emit_draw_list_styled(
        &self,
        origin: [f32; 2],
        default_color: Color,
        paint_spans: &[ParagraphPaintSpan],
        out: &mut DrawList,
    ) -> Result<(), ParagraphPaintError> {
        self.paint(
            origin,
            default_color,
            paint_spans,
            PaintTarget::List(out, None),
        )
    }

    fn paint(
        &self,
        origin: [f32; 2],
        default_color: Color,
        paint_spans: &[ParagraphPaintSpan],
        mut target: PaintTarget<'_, '_>,
    ) -> Result<(), ParagraphPaintError> {
        let scope = self
            .snapshot
            .as_ref()
            .ok_or(ParagraphPaintError::FontScopeMismatch)?
            .font_scope();
        target.check_scope(scope)?;
        let mut end = 0;
        for span in paint_spans {
            if span.range.start < end || self.text.get(span.range.clone()).is_none() {
                return Err(ParagraphPaintError::InvalidSpans);
            }
            end = span.range.end;
        }
        if let PaintTarget::List(out, _) = &mut target {
            out.set_font_scope(scope);
        }
        if paint_spans.is_empty() {
            return target.glyphs(scope, self, 0..self.glyphs.len(), origin, default_color);
        }
        if paint_spans.iter().any(|s| s.style.background.is_some()) {
            self.fragments(paint_spans, |_, bounds, _, style| {
                if let Some(bg) = style.background {
                    target.fill(bounds.translated(origin), bg);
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
                target.glyphs(scope, self, start..glyphs.start, origin, color)?;
                color = ink;
                start = glyphs.start;
            }
            Ok(())
        })?;
        target.glyphs(scope, self, start..self.glyphs.len(), origin, color)?;
        if paint_spans
            .iter()
            .any(|s| s.style.underline.is_some() || s.style.strikethrough)
        {
            self.fragments(paint_spans, |_, _, [underline, strike], style| {
                let ink = style
                    .decoration_color
                    .or(style.foreground)
                    .unwrap_or(default_color);
                if let Some(pattern) = style.underline {
                    target.underline(underline.translated(origin), ink, pattern);
                }
                if style.strikethrough {
                    target.fill(strike.translated(origin), ink);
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
            [Rect; 2],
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
                let mark = |offset, size| {
                    Rect::new(
                        x,
                        (m.baseline - offset) / scale,
                        width,
                        positive_or(size, scale) / scale,
                    )
                };
                count = group.glyphs.end;
                visit(
                    base + group.glyphs.start..base + count,
                    background,
                    [
                        mark(font.underline_offset, font.underline_size),
                        mark(font.strikethrough_offset, font.strikethrough_size),
                    ],
                    style,
                )?;
            }
            base += count;
        }
        Ok(())
    }
}

// Resolve the face, variation metrics and synthetic transforms once per visual run.
struct RunInk<'a> {
    face: FontRef<'a>,
    metrics: skrifa::metrics::GlyphMetrics<'a>,
    ascent: f32,
    descent: f32,
    outset: f32,
    skew: f32,
}

impl<'a> RunInk<'a> {
    fn new(
        source: fret_render::FontSource<'a>,
        coords: &'a [skrifa::instance::NormalizedCoord],
        font_size: f32,
        font: &parley::layout::FontMetrics,
        scale: f32,
    ) -> Option<Self> {
        let face = FontRef::from_index(source.data(), source.index()).ok()?;
        let metrics = face.glyph_metrics(Size::new(font_size), coords);
        Some(Self {
            face,
            metrics,
            ascent: font.ascent / scale,
            descent: font.descent / scale,
            outset: font_size * source.embolden_outset_em(),
            skew: source
                .skew_degrees()
                .filter(|v| v.is_finite())
                .map_or(0., |v| v.to_radians().tan()),
        })
    }

    fn glyph_ink(&self, glyph: &PositionedGlyph, advance: f32) -> Rect {
        let id = GlyphId::from(glyph.key.glyph_id);
        let (mut x_min, mut y_min, mut x_max, mut y_max) = match self.metrics.bounds(id) {
            Some(b) if b.x_max > b.x_min && b.y_max > b.y_min => {
                (b.x_min, b.y_min, b.x_max, b.y_max)
            }
            // An empty monochrome outline (e.g. the space under a combining
            // mark) has no ink. Layered and bitmap glyphs can lack a base path.
            _ if self.face.color_glyphs().get(id).is_some()
                || self.face.outline_glyphs().get(id).is_none() =>
            {
                (
                    0.,
                    -self.descent,
                    self.metrics.advance_width(id).unwrap_or(advance),
                    self.ascent,
                )
            }
            _ => return Rect::default(),
        };
        // Apply synthesis in baseline-relative Y-up space, in rasterizer order.
        x_min -= self.outset;
        y_min -= self.outset;
        x_max += self.outset;
        y_max += self.outset;
        x_min += (y_min * self.skew).min(y_max * self.skew);
        x_max += (y_min * self.skew).max(y_max * self.skew);
        Rect::new(
            glyph.x + x_min,
            glyph.y - y_max,
            x_max - x_min,
            y_max - y_min,
        )
    }
}

enum PaintTarget<'a, 'b> {
    Editor(&'a mut EditorPaintContext<'b>),
    List(
        &'a mut DrawList,
        Option<&'a mut dyn FnMut(usize) -> GlyphModifierOutput>,
    ),
}

impl PaintTarget<'_, '_> {
    fn check_scope(&self, scope: FontScope) -> Result<(), ParagraphPaintError> {
        match self {
            Self::Editor(ctx) => ctx.check_scope(scope),
            Self::List(out, _)
                if out.font_scope() == scope
                    || (out.commands().is_empty() && out.glyphs().is_empty()) =>
            {
                Ok(())
            }
            Self::List(..) => Err(ParagraphPaintError::FontScopeMismatch),
        }
    }

    fn glyphs(
        &mut self,
        scope: FontScope,
        paragraph: &ShapedParagraph,
        range: Range<usize>,
        origin: [f32; 2],
        color: Color,
    ) -> Result<(), ParagraphPaintError> {
        let glyphs = &paragraph.glyphs[range.clone()];
        let flags = GlyphRunFlags::new(paragraph.render_mode, false);
        match self {
            Self::Editor(ctx) => ctx.push_glyph_run_checked_with_flags(
                scope,
                glyphs,
                origin,
                color,
                paragraph.private,
                flags,
            ),
            Self::List(out, sample) => {
                if !glyphs.is_empty() && color.a > 0. {
                    let source = if let Some(sample) = sample {
                        out.append_modulated_glyphs_at(glyphs, origin, |ordinal| {
                            let output = sample(range.start + ordinal);
                            (
                                output.offset,
                                GlyphModulation {
                                    color_scale: output.color_scale,
                                },
                            )
                        })
                    } else {
                        match out.append_glyphs_at(glyphs, origin) {
                            GlyphRunSource::Text { start, count } if paragraph.private => {
                                GlyphRunSource::PrivateText { start, count }
                            }
                            source => source,
                        }
                    };
                    out.push_glyph_pass_with_flags(source, color, [0.; 2], 0., flags);
                }
                Ok(())
            }
        }
    }

    fn fill(&mut self, rect: Rect, color: Color) {
        match self {
            Self::Editor(ctx) => ctx.fill_rect(rect, color),
            Self::List(out, _) if color.a > 0. && rect.width > 0. && rect.height > 0. => {
                out.push_quad(rect, color, Default::default(), 1., Default::default())
            }
            Self::List(..) => {}
        }
    }

    fn underline(&mut self, mut rect: Rect, color: Color, style: TextDecorationStyle) {
        if style == TextDecorationStyle::Solid {
            return self.fill(rect, color);
        }
        match self {
            Self::Editor(ctx) => ctx.decoration_underline(rect, color, style),
            Self::List(out, _) if color.a > 0. && rect.width > 0. && rect.height > 0. => {
                let pattern = style.pattern_for_line(&mut rect);
                out.push_underline_quad(rect, color, 1., pattern);
            }
            Self::List(..) => {}
        }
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
            .field("scope", &self.font_scope())
            .field("private", &self.private)
            .finish_non_exhaustive()
    }
}
