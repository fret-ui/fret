use super::*;
use doc::{BlockNode, MarkKind as Mark, MarkSpan};
use fret_core::{layout::Length, text::*};
use fret_render::FontScope;
use std::borrow::Cow;
#[derive(PartialEq)]
struct ShapeKey {
    doc: doc::DocumentId,
    stamp: u64,
    width_q: u32,
    scope: FontScope,
    dictionary: u64,
    scale: u32,
    quantize: bool,
    direction: TextDirection,
    lang: Option<doc::SmolStr>,
    private: bool,
    mounted: bool,
    window: Option<Range<usize>>,
    preedit_gen: u64,
    box_gen: u64,
}
#[derive(Default)]
pub(super) struct Shapes {
    pub entries: HashMap<Id, Entry>,
    pub theme_rev: u64,
    pub sizes: HashMap<Id, HashMap<usize, [f32; 2]>>,
    pub bucket_visits: usize,
    pub box_gen: HashMap<Id, u64>,
    edges: Vec<usize>,
}
pub(super) struct Entry {
    heading: bool,
    code: bool,
    key: ShapeKey,
    pub used: u64,
    pub text: String,
    preview: Option<doc::Rope>,
    pub paragraph: ShapedParagraph,
    pub label: Option<ShapedParagraph>,
    label_text: String,
    metrics: Vec<ParagraphMetricSpan>,
    boxes: Vec<ParagraphInlineBox>,
    size: f32,
    pub paint: Vec<ParagraphPaintSpan>,
    pub code_pills: Box<[Range<usize>]>,
    pub split_ink: bool,
    pub measured_lease: Option<u64>,
    pub runs: Vec<SemanticTextRun>,
    pub semantic_gen: u64,
    pub code_window: Option<code_pool::CodeWindow>,
    theme_rev: u64,
}
const PREVIEW_BYTES: usize = 4096;

// Keep only persistent paths to the surviving source. Applying a reversible
// edit here would copy the entire hidden selection into an inverse change.
fn preview_rope(source: &doc::Rope, overlay: &Overlay<'_>) -> doc::Rope {
    let Some((range, text)) = overlay else {
        return source.clone();
    };
    let (prefix, rest) = source.clone().split_at_byte(range.start).unwrap();
    let (_, suffix) = rest.split_at_byte(range.len()).unwrap();
    doc::Rope::concat(
        doc::Rope::concat(prefix, doc::Rope::from_text(text)),
        suffix,
    )
}

// Whole logical lines when possible. For a single long line use a bounded
// monospace estimate until the live editor supplies exact wrap geometry.
fn preview_window(
    rope: &doc::Rope,
    c: &RichEditorConfig,
    width: f32,
    y: f32,
    viewport: f32,
) -> (Range<usize>, f32, f32) {
    let size = c.code_size * c.text_scale;
    let line = (size * c.line_height).max(1.);
    let columns = (width / (size * 0.6)).max(1.) as usize;
    let rows = rope.line_count().max(rope.len_bytes().div_ceil(columns));
    let first = ((-y / line).max(0.) as usize)
        .saturating_sub(1)
        .min(rows - 1);
    let last = (((viewport - y) / line).ceil().max(0.) as usize)
        .saturating_add(1)
        .min(rows)
        .max(first + 1);
    let at = |row: usize| {
        if rows == rope.line_count() {
            rope.line_start_byte(row).unwrap_or(rope.len_bytes())
        } else {
            rope.snap_boundary_floor(row.saturating_mul(columns).min(rope.len_bytes()))
        }
    };
    let start = at(first);
    let end = rope.snap_boundary_floor(at(last).min(start.saturating_add(PREVIEW_BYTES)));
    (start..end, first as f32 * line, rows as f32 * line)
}

type Overlay<'a> = Option<(Range<usize>, &'a str)>;
// A preedit owns its own styling. Keep the two surviving fragments of
// each source mark in display coordinates, including spans across the splice.
fn spans<'a>(n: &'a BlockNode, overlay: &Overlay<'_>) -> Cow<'a, [MarkSpan]> {
    let marks = n.inline().map_or(&[][..], |i| i.marks().spans());
    let Some((cut, text)) = overlay else {
        return Cow::Borrowed(marks);
    };
    let mut result = Vec::new();
    for m in marks {
        let r = m.range();
        if r.start < cut.start {
            result.push(MarkSpan::new(
                r.start..r.end.min(cut.start),
                m.mark().clone(),
            ));
        }
        if r.end > cut.end {
            let shift = |v: usize| v - cut.end + cut.start + text.len();
            result.push(MarkSpan::new(
                shift(r.start.max(cut.end))..shift(r.end),
                m.mark().clone(),
            ));
        }
    }
    result.sort_unstable_by_key(|m| (m.range().start, m.mark().paint_priority()));
    Cow::Owned(result)
}
fn block_colors(n: &BlockNode, theme: &RichEditorTheme) -> (Color, Color) {
    let surface = match n.kind() {
        Kind::Callout { tone, .. } if matches!(tone.as_str(), "warning" | "danger") => {
            theme.warning
        }
        Kind::Callout { .. } => theme.callout,
        Kind::CodeBlock { .. } => theme.code_card,
        _ => theme.surface,
    };
    let ink = match n.kind() {
        Kind::Heading { .. } => theme.heading,
        Kind::TaskListItem { checked: true } => theme.muted,
        _ => theme.body,
    };
    (surface, ink)
}
fn contrasting_ink(preferred: Color, bg: Color, surface: Color) -> Color {
    let score = |fg| {
        fret_render::color::measure_contrast(fg, bg, Some(surface))
            .map_or(0., |report| report.wcag_ratio)
    };
    if score(preferred) >= 4.5 {
        return preferred;
    }
    if score(Color::BLACK) >= score(Color::WHITE) {
        Color::BLACK
    } else {
        Color::WHITE
    }
}
fn ink_spans(
    marks: &[MarkSpan],
    theme: &RichEditorTheme,
    surface: Color,
    default_ink: Color,
    edges: &mut Vec<usize>,
    paint: &mut Vec<ParagraphPaintSpan>,
    mut pills: Option<&mut Vec<Range<usize>>>,
) {
    paint.clear();
    if let Some(pills) = pills.as_deref_mut() {
        pills.clear();
    }
    edges.clear();
    edges.extend(marks.iter().flat_map(|m| [m.range().start, m.range().end]));
    edges.sort_unstable();
    edges.dedup();
    // Span families are normalized and disjoint within each family. Sweep the
    // sorted edges once with at most one active span of each family.
    let mut active = [None; 8];
    let mut starts = marks.iter().peekable();
    for pair in edges.windows(2) {
        let mut style = ParagraphPaintStyle::default();
        let mut highlighted = false;
        let mut explicit_fg = false;
        let mut is_code = false;
        while let Some(m) = starts.next_if(|m| m.range().start == pair[0]) {
            active[m.mark().paint_priority() as usize] = Some(m)
        }
        for m in active
            .iter()
            .flatten()
            .filter(|m| m.range().contains(&pair[0]))
        {
            match m.mark() {
                Mark::TextColor(v) => {
                    style.foreground = Some(theme::rgba(*v));
                    explicit_fg = true;
                }
                Mark::Highlight(v) => {
                    style.background = Some(theme::rgba(*v));
                    highlighted = true;
                }
                Mark::Strike => style.strikethrough = true,
                Mark::Underline => style.underline = Some(TextDecorationStyle::Solid),
                Mark::Link(_) => {
                    style.underline = Some(TextDecorationStyle::Solid);
                    style.foreground = Some(theme.link);
                    explicit_fg = false;
                }
                Mark::Code => {
                    style.foreground = Some(theme.inline_code);
                    explicit_fg = false;
                    is_code = true;
                }
                _ => {}
            }
        }
        if highlighted
            && !explicit_fg
            && let Some(bg) = style.background
        {
            let preferred = style.foreground.unwrap_or(default_ink);
            let adapted = contrasting_ink(preferred, bg, surface);
            if adapted != preferred {
                style.foreground = Some(adapted);
            }
        }
        // The paragraph renderer fills square fragments. Join adjacent code fragments
        // for a single rounded underlay, leaving explicit highlights untouched.
        if is_code
            && !highlighted
            && let Some(pills) = pills.as_deref_mut()
        {
            if let Some(last) = pills.last_mut().filter(|last| last.end == pair[0]) {
                last.end = pair[1];
            } else {
                pills.push(pair[0]..pair[1]);
            }
        }
        if style != ParagraphPaintStyle::default() {
            paint.push(ParagraphPaintSpan::new(pair[0]..pair[1], style));
        }
    }
}
fn split_ink(paragraph: &ShapedParagraph, spans: &[ParagraphPaintSpan]) -> bool {
    !spans.is_empty()
        && paragraph.clusters().iter().any(|c| {
            let i = spans.partition_point(|s| s.range.end <= c.byte_range.start);
            spans.get(i).is_some_and(|s| {
                s.range.start < c.byte_range.end
                    && (s.range.start > c.byte_range.start || s.range.end < c.byte_range.end)
            })
        })
}
fn has_object(s: &DocState, p: Point) -> bool {
    s.block_by_id(p.block())
        .ok()
        .and_then(|n| n.inline())
        .is_some_and(|i| match i.storage() {
            doc::BlockText::Compact(text) => text
                .get(p.offset()..)
                .is_some_and(|t| t.starts_with(doc::OBJECT)),
            doc::BlockText::Rope(rope) => rope.char_at(p.offset()) == Some(doc::OBJECT),
        })
}
impl Shapes {
    pub fn generation(&self, id: Id) -> u64 {
        self.box_gen.get(&id).copied().unwrap_or(0)
    }
    pub fn remap(&mut self, s: &DocState, c: &doc::Commit, undo: bool) {
        if self.sizes.is_empty() {
            return;
        }
        use doc::{MapAssoc::After, StepMap};
        // Detach all sources first so a split or join cannot remap the
        // destination bucket a second time in the same transaction.
        let mut sources = Vec::new();
        for &id in c.touched_blocks() {
            self.bucket_visits += 1;
            if let Some(bucket) = self.sizes.remove(&id) {
                sources.push((id, bucket))
            }
        }
        for (id, bucket) in sources {
            for (at, size) in bucket {
                let mut p = Point::new(id, at);
                let mut deleted = false;
                if undo {
                    for step in c.mapping().steps().iter().rev() {
                        match step {
                            StepMap::Text(block, d) if p.block() == *block => {
                                let result = StepMap::Text(*block, d.invert()).map(p, After);
                                p = result.point();
                                deleted |= result.flags().deleted;
                            }
                            StepMap::Split(a, cut, b, _) if p.block() == *b => {
                                p = Point::new(*a, cut + p.offset())
                            }
                            StepMap::Join(a, b, cut, _)
                                if p.block() == *a && p.offset() >= *cut =>
                            {
                                p = Point::new(*b, p.offset() - cut)
                            }
                            _ => {}
                        }
                    }
                } else {
                    let result = c.mapping().map(p, After);
                    p = result.point();
                    deleted = result.flags().deleted;
                }
                if !deleted && has_object(s, p) {
                    self.sizes
                        .entry(p.block())
                        .or_default()
                        .insert(p.offset(), size);
                }
                if deleted || p != Point::new(id, at) {
                    self.box_gen.insert(id, unique());
                    self.box_gen.insert(p.block(), unique());
                }
            }
        }
        for &id in c.touched_blocks() {
            if s.block_by_id(id).is_err() {
                self.box_gen.remove(&id);
            }
        }
    }
}
impl RichEditorView {
    /// Change an object's exact advance and height. The offset identifies its replacement character.
    pub fn set_inline_size(&mut self, id: Id, offset: usize, size: [f32; 2]) -> bool {
        if !has_object(self.state(), Point::new(id, offset))
            || !size.iter().all(|v| v.is_finite() && *v > 0.)
            || self
                .shapes
                .sizes
                .entry(id)
                .or_default()
                .insert(offset, size)
                == Some(size)
        {
            return false;
        }
        self.shapes.box_gen.insert(id, unique());
        true
    }
    pub(super) fn touch(&mut self, id: Id, cache: &TextLayoutCache) -> bool {
        let mounted = self.uses_code(id);
        if let Some(e) = self.shapes.entries.get_mut(&id)
            && e.preview.is_none()
            && e.key.preedit_gen == 0
            && e.key.mounted == mounted
            && e.theme_rev == self.shapes.theme_rev
            && e.key.stamp == self.doc.state().block_by_id(id).unwrap().content_stamp()
            && (mounted || e.paragraph.is_compatible_with(cache))
        {
            e.used = self.flow.frame;
            self.flow.stats.cache_hits += 1;
            return true;
        }
        false
    }
    pub(super) fn measure(
        &mut self,
        id: Id,
        width: f32,
        y: f32,
        index: usize,
        cache: &mut TextLayoutCache,
    ) -> f32 {
        let n = self.doc.state().block_by_id(id).unwrap();
        let c = &self.config;
        let overlay = self.ime.overlay(self.doc.state(), n);
        let mounted = self.uses_code(id);
        let preedit_gen = overlay.as_ref().map_or(0, |_| self.ime.generation);
        let mut window = None;
        let mut estimated = None;
        let preview = n
            .code()
            .filter(|rope| {
                !mounted
                    && (rope.len_bytes() > PREVIEW_BYTES
                        || rope.line_count() > 128
                        || overlay
                            .as_ref()
                            .is_some_and(|(_, m)| m.len() > PREVIEW_BYTES))
            })
            .map(|rope| {
                let display = self
                    .shapes
                    .entries
                    .get(&id)
                    .filter(|e| {
                        e.key.stamp == n.content_stamp() && e.key.preedit_gen == preedit_gen
                    })
                    .and_then(|e| e.preview.clone())
                    .unwrap_or_else(|| preview_rope(rope, &overlay));
                let (range, offset, height) =
                    preview_window(&display, c, width, y, self.flow.bounds.height);
                window = Some(range);
                estimated = Some(height);
                self.flow.items[index].origin[1] += offset;
                display
            });
        let key = ShapeKey {
            doc: self.doc.state().doc_id(),
            stamp: n.content_stamp(),
            width_q: width.to_bits(),
            scope: cache.font_scope(),
            dictionary: cache.dictionary_revision(),
            scale: c.scale_factor.to_bits(),
            quantize: c.quantize,
            direction: c.direction,
            lang: c.lang.clone(),
            private: self.protected,
            mounted,
            window,
            preedit_gen,
            box_gen: self.shapes.generation(id),
        };
        let (block_surface, block_ink) = block_colors(n, &self.theme);
        let shapes = &mut self.shapes;
        if let Some(e) = shapes.entries.get_mut(&id)
            && e.key == key
            && (key.mounted || e.paragraph.is_compatible_with(cache))
        {
            if e.theme_rev != shapes.theme_rev {
                ink_spans(
                    &spans(n, &overlay),
                    &self.theme,
                    block_surface,
                    block_ink,
                    &mut shapes.edges,
                    &mut e.paint,
                    None,
                );
                e.split_ink = split_ink(&e.paragraph, &e.paint);
                e.theme_rev = shapes.theme_rev
            }
            self.flow.stats.cache_hits += 1;
            e.used = self.flow.frame;
            return estimated.unwrap_or_else(|| e.paragraph.height());
        }
        let mut text = if key.mounted {
            String::new()
        } else if let Some(rope) = &preview {
            let mut text = String::new();
            rope.write_range_to(key.window.clone().unwrap(), &mut text)
                .unwrap();
            self.flow.stats.preview_bytes += text.len();
            text
        } else if let Some(rope) = n.code() {
            let mut text = String::with_capacity(rope.len_bytes());
            rope.append_to(&mut text);
            text
        } else if n.kind().atomic() {
            "\u{fffc}".into()
        } else {
            n.text()
        };
        let mut metrics = Vec::new();
        let mut boxes = Vec::new();
        let size = c.text_scale
            * match n.kind() {
                Kind::Heading { level } => c.heading_sizes[*level as usize - 1],
                Kind::CodeBlock { .. } => c.code_size,
                _ => c.body_size,
            };
        let mut style = TextStyle::default().with(|s| {
            s.font_size = Length::Px(size);
            s.line_height = LineHeight::FontSizeRelative(c.line_height);
            s.overflow_wrap = OverflowWrap::BreakWord;
        });
        if matches!(n.kind(), Kind::Heading { .. }) {
            style.font_weight = FontWeight::BOLD
        }
        if n.code().is_some() {
            style.font_family = c.monospace.as_str().into()
        }
        if !key.mounted
            && preview.is_none()
            && let Some((range, insert)) = &overlay
        {
            text.replace_range(range.clone(), insert);
        }
        let marks = spans(n, &overlay);
        for m in marks.iter().filter(|m| m.mark().is_metric_affecting()) {
            let mut s = ParagraphMetricSpan::default();
            s.range = m.range().clone();
            match m.mark() {
                Mark::Bold => s.weight = Some(FontWeight::BOLD),
                Mark::Italic => s.font_style = Some(FontStyle::Italic),
                Mark::Code => {
                    s.font_family = Some(c.monospace.as_str().into());
                    s.size = Some(c.code_size * c.text_scale)
                }
                _ => {}
            }
            metrics.push(s)
        }
        if let Some(inline) = n.inline() {
            for (offset, _) in inline.objects().entries() {
                let mut b = ParagraphInlineBox::default();
                b.byte_index = match &overlay {
                    Some((cut, _)) if cut.contains(&offset) => continue,
                    Some((cut, insert)) if offset >= cut.end => offset - cut.len() + insert.len(),
                    _ => offset,
                };
                b.id = offset as u64;
                [b.width, b.height] = shapes
                    .sizes
                    .get(&id)
                    .and_then(|bucket| bucket.get(&offset))
                    .copied()
                    .unwrap_or([size * 2.4, size * 1.2]);
                boxes.push(b)
            }
        }
        let mut paint = Vec::new();
        let mut pills = Vec::new();
        ink_spans(
            &marks,
            &self.theme,
            block_surface,
            block_ink,
            &mut shapes.edges,
            &mut paint,
            Some(&mut pills),
        );
        let code_pills = pills.into_boxed_slice();
        if key.lang.is_some() {
            let mut s = ParagraphMetricSpan::default();
            s.range = 0..text.len();
            s.lang = key.lang.clone();
            metrics.push(s)
        }
        let label_text = match n.kind() {
            Kind::OrderedListItem { start } => format!("{start}."),
            Kind::CodeBlock { language } => language.clone(),
            _ => String::new(),
        };
        if let Some(e) = shapes.entries.get_mut(&id)
            && e.preview.is_none()
            && preview.is_none()
            && !e.key.mounted
            && !key.mounted
            && e.key.direction == key.direction
            && e.key.private == key.private
            && e.key.scope == key.scope
            && e.key.dictionary == key.dictionary
            && e.key.width_q == key.width_q
            && e.key.preedit_gen == key.preedit_gen
            && e.text == text
            && e.metrics == metrics
            && e.boxes == boxes
            && e.size == size
            && e.label_text == label_text
            && e.paragraph.is_compatible_with(cache)
            && matches!(n.kind(), Kind::Heading { .. }) == e.heading
            && n.code().is_some() == e.code
        {
            e.key = key;
            e.used = self.flow.frame;
            e.split_ink = split_ink(&e.paragraph, &paint);
            e.paint = paint;
            e.code_pills = code_pills;
            e.theme_rev = shapes.theme_rev;
            self.flow.stats.cache_hits += 1;
            return estimated.unwrap_or_else(|| e.paragraph.height());
        }
        let mut paragraph = ShapedParagraph::default();
        if !key.mounted {
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(&text, style)
                    .with_max_width(Some(width))
                    .with_metric_spans(&metrics)
                    .with_inline_boxes(&boxes)
                    .with_direction(c.direction)
                    .with_scale_factor(c.scale_factor)
                    .with_quantize(c.quantize)
                    .with_private(self.protected),
                &mut paragraph,
            );
        }
        let label = (!label_text.is_empty()).then(|| {
            let mut p = ShapedParagraph::default();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(
                    &label_text,
                    TextStyle::default().with(|s| s.font_size = Length::Px(13. * c.text_scale)),
                )
                .with_scale_factor(c.scale_factor)
                .with_private(self.protected),
                &mut p,
            );
            p
        });
        let mut runs = vec![];
        if !key.mounted {
            paragraph.collect_semantic_runs([0., 0.], &mut runs);
        }
        let height = estimated.unwrap_or_else(|| paragraph.height());
        self.flow.stats.shape_count += 1;
        shapes.entries.insert(
            id,
            Entry {
                key,
                used: self.flow.frame,
                preview,
                text,
                split_ink: split_ink(&paragraph, &paint),
                measured_lease: None,
                paragraph,
                label,
                label_text,
                metrics,
                boxes,
                size,
                paint,
                code_pills,
                runs,
                semantic_gen: unique(),
                code_window: None,
                theme_rev: shapes.theme_rev,
                heading: matches!(n.kind(), Kind::Heading { .. }),
                code: n.code().is_some(),
            },
        );
        height
    }
}

impl Entry {
    pub fn text_origin(&self) -> usize {
        self.key.window.as_ref().map_or(0, |r| r.start)
    }
    pub fn display_len(&self) -> usize {
        self.preview
            .as_ref()
            .map_or(self.text.len(), doc::Rope::len_bytes)
    }
    pub fn local_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        let start = self.text_origin();
        (range.start >= start && range.end <= start + self.text.len())
            .then(|| range.start - start..range.end - start)
    }

    pub fn mounted(&self) -> bool {
        self.key.mounted
    }
}
