//! One logical transform stream for source and synthetic content.
use super::*;

pub(super) struct TransformInput<'a> {
    pub rope: &'a Rope,
    pub bytes: Range<usize>,
    pub last: bool,
    pub pre: Option<&'a ActivePreedit>,
    pub hints: &'a [InlayHint],
    pub ghost: Option<(usize, &'a str)>,
    pub fold: Option<FoldRange>,
    pub marks: &'a ide::IdeState,
    pub syntax: Option<&'a SyntaxPassResult>,
    pub tab: usize,
    pub start_col: usize,
    pub first_line_inset: f32,
    pub suffix_slice: bool,
}
pub(super) fn transform(input: TransformInput<'_>, w: &mut LayoutWork) -> usize {
    let TransformInput {
        rope,
        bytes,
        pre,
        last,
        hints,
        ghost,
        fold,
        marks,
        syntax,
        tab,
        start_col,
        first_line_inset,
        suffix_slice,
    } = input;
    let map = &mut w.map;
    map.start = bytes.start;
    map.text.clear();
    map.runs.clear();
    map.preedit_tabs.clear();
    map.preedit_edges.clear();
    map.seam_clusters.clear();
    map.inline_box_owners.clear();
    w.metrics.clear();
    // Reserve the previous slices only on the first line. A paragraph origin
    // would also indent every line after a hard break. This internal box has
    // no source bytes, owner, accessible text or column advance.
    if first_line_inset > 0. {
        let mut inset = fret_core::text::ParagraphInlineBox::default();
        inset.id = u64::MAX;
        inset.width = first_line_inset;
        map.text.push('\u{fffc}');
        map.segment(bytes.start..bytes.start, TransformKind::Inlay, None, 0);
        let mut metric = ParagraphMetricSpan::default();
        metric.range = 0..map.text.len();
        metric.inline_box = Some(inset);
        w.metrics.push(metric);
    }
    let mut col = start_col;
    let mut next = hints.partition_point(|h| h.anchor < bytes.start);

    w.inlays.clear();
    for (owner, at, _, mark) in marks
        .owned_marks(bytes.start, bytes.end)
        .filter(|(_, _, _, d)| {
            d.is_inlay_label()
                || d.is_inline_box()
                    && d.metrics
                        .as_ref()
                        .and_then(|m| m.inline_width)
                        .is_some_and(|v| v.is_finite() && v > 0.)
        })
    {
        // Stable at equal offsets, including across independent owners.
        let i = w.inlays.partition_point(|(a, _, _)| *a <= at);
        w.inlays.insert(i, (at, owner, mark.clone()));
    }
    let mut inlays = w.inlays.iter().peekable();
    // Segment the displayed splice once. Split provenance, never column advances,
    // at its two byte seams. A single cluster can straddle both seams.
    w.text.clear();
    let mut splice = None;
    if let Some(p) = pre {
        let replaced = p.replace_range();
        rope.write_range_to(bytes.start..replaced.start, &mut w.text)
            .unwrap();
        let start = w.text.len();
        let raw = p.display_range(rope);
        map.preedit_origin = raw.start;
        w.text.push_str(&p.text[raw]);
        splice = Some((start..w.text.len(), replaced.clone()));
        rope.write_range_to(replaced.end..bytes.end, &mut w.text)
            .unwrap();
    } else {
        rope.write_range_to(bytes.clone(), &mut w.text).unwrap();
    }
    // Source anchors are events independent of projected grapheme breaks.
    // Both ends of a deletion can occupy the same projected byte.
    let mut anchors = |at: usize, map: &mut TransformMap, col: &mut usize| {
        if at == bytes.end && !last {
            return;
        }
        while next < hints.len() && hints[next].anchor <= at {
            let h = &hints[next];
            if h.anchor == at {
                let from = map.text.len();
                append_pill(&mut map.text, h);
                map.segment(at..at, TransformKind::Inlay, Some(next), from);
            }
            next += 1;
        }
        while let Some(&(a, owner, ref d)) = inlays.next_if(|(a, _, _)| *a <= at) {
            if a == at {
                let from = map.text.len();
                if let Some(label) = d.label.as_deref() {
                    for (_, ch) in grapheme_indices(label) {
                        append_display(&mut map.text, ch, col, tab);
                    }
                }
                let label_end = map.text.len();
                // A label keeps its intrinsic advance. An optional inline box
                // reserves additional logical pixels immediately after it.
                let object = d
                    .metrics
                    .as_ref()
                    .and_then(|m| m.inline_width)
                    .filter(|w| w.is_finite() && *w > 0.)
                    .map(|width| {
                        let user_id = d
                            .metrics
                            .as_ref()
                            .and_then(|m| m.inline_id)
                            .unwrap_or(a as u64);
                        let slot = map.inline_box_owners.len() as u64;
                        map.inline_box_owners.push((owner, user_id));
                        let mut object = fret_core::text::ParagraphInlineBox::default();
                        object.id = slot;
                        object.byte_index = map.text.len();
                        object.width = width;
                        object.height = w.probe.height();
                        map.text.push('\u{fffc}');
                        object
                    });
                if let Some(style) = &d.metrics {
                    let mut m = metric_span(style, from..map.text.len(), &w.features);
                    m.inline_box = object;
                    w.metrics.push(m);
                }
                map.segment(a..a, TransformKind::Inlay, None, from);
                let run = map.runs.last_mut().unwrap();
                run.decoration = Some(d.paint.clone());
                run.inline_owner = owner;
                if from < label_end
                    && let Some(id) = d.metrics.as_ref().and_then(|m| m.inline_id)
                {
                    run.inline_label = Some((id, from..label_end));
                }
            }
        }
        if let Some((p, g)) = ghost
            && p == at
        {
            let from = map.text.len();
            for (_, ch) in grapheme_indices(g) {
                append_display(&mut map.text, ch, col, tab);
            }
            map.segment(at..at, TransformKind::Ghost, None, from);
        }
    };
    let mut pre_start = None;
    // Compare committed and projected breaks only until the first shared
    // boundary. A slice following the mark can itself start inside a flag.
    let (span, replaced) = splice.unwrap_or((0..0, bytes.start..bytes.start));
    let resume = if suffix_slice {
        (rope.snap_grapheme_ceil(bytes.start) - bytes.start).min(w.text.len())
    } else {
        span.end
    };
    let mut shifted = resume > span.end;
    let mut source_breaks = grapheme_indices(&w.text[resume..])
        .map(|(i, _)| i + resume)
        .peekable();
    for (rel, ch) in grapheme_indices(&w.text).chain([(w.text.len(), "")]) {
        let end = rel + ch.len();
        let kind = if ch == "\t" {
            TransformKind::Tab
        } else {
            TransformKind::Text
        };
        if rel <= span.start && pre.is_some() {
            anchors(bytes.start + rel, map, &mut col);
        }
        if end <= span.start && !ch.is_empty() {
            let from = map.text.len();
            append_display(&mut map.text, ch, &mut col, tab);
            map.segment(bytes.start + rel..bytes.start + end, kind, None, from);
            continue;
        }
        let initial = map.text.len();
        let mut from = initial;
        let mut prefix_end = None;
        if rel < span.start {
            map.text.push_str(&w.text[rel..span.start]);
            map.segment(bytes.start + rel..replaced.start, kind, None, from);
            prefix_end = Some(map.text.len());
            let edge = map.text.len();
            anchors(replaced.start, map, &mut col);
            if map.text.len() != edge {
                from = map.text.len();
            }
        }
        let marked = rel < span.end && end > span.start;
        if marked || span.is_empty() && rel <= span.start && pre.is_some() {
            let start = *pre_start.get_or_insert(map.text.len());
            if ch == "\t" && marked {
                let next_col = advance_column(ch, col, tab);
                map.text.extend(std::iter::repeat_n(' ', next_col - col));
                map.preedit_tabs
                    .push((rel - span.start, from..map.text.len()));
            } else {
                map.text
                    .push_str(&w.text[rel.max(span.start)..end.min(span.end)]);
            }
            if end >= span.end {
                map.segment(replaced.clone(), TransformKind::Preedit, None, start);
            }
        }
        let mut ink_end = map.text.len();
        if end > span.end || ch.is_empty() {
            let start = rel.max(span.end);
            let at = replaced.end + (start - span.end);
            if pre.is_none() || start != span.end || !replaced.is_empty() {
                anchors(at, map, &mut col);
            }
            let source_from = map.text.len();
            shifted |= rel < span.end;
            if ch.is_empty() {
                break;
            }
            if shifted {
                while source_breaks.next_if(|&b| b < rel).is_some() {}
                shifted = source_breaks.peek() != Some(&rel);
            }
            if shifted {
                // A committed anchor may fall inside the projected cluster.
                // Split its provenance at that anchor, advancing columns once.
                let mut cursor = start;
                let doc = |i| replaced.end + (i - span.end);
                while let Some(edge) = source_breaks.next_if(|&b| b < end) {
                    if edge > cursor {
                        let before = map.text.len();
                        map.text.push_str(&w.text[cursor..edge]);
                        map.segment(doc(cursor)..doc(edge), kind, None, before);
                        anchors(doc(edge), map, &mut col);
                        cursor = edge;
                    }
                }
                let before = map.text.len();
                map.text.push_str(&w.text[cursor..end]);
                map.segment(doc(cursor)..doc(end), kind, None, before);
                let ink_start = if rel < span.end && source_from == ink_end {
                    from
                } else {
                    source_from
                };
                map.seam_clusters
                    .push((at..doc(end), ink_start..map.text.len()));
            } else {
                if kind == TransformKind::Tab {
                    map.text
                        .extend(std::iter::repeat_n(' ', advance_column(ch, col, tab) - col));
                } else {
                    map.text.push_str(&w.text[start..end]);
                }
                map.segment(at..at + (end - start), kind, None, source_from);
            }
            if source_from == ink_end {
                ink_end = map.text.len();
            }
        }
        if let Some(prefix_end) = prefix_end {
            let end = if from == initial { ink_end } else { prefix_end };
            map.seam_clusters
                .insert(0, (bytes.start + rel..replaced.start, initial..end));
        }
        if marked {
            if map.preedit_edges.is_empty() {
                map.preedit_edges.push(from);
            }
            map.preedit_edges.push(ink_end);
        }
        col = advance_column(ch, col, tab);
    }
    let at = bytes.end;
    if let Some(f) = fold {
        let from = map.text.len();
        map.text.push_str(" … ");
        map.segment(
            at..rope.line_range(f.end_line).map_or(at, |r| r.end),
            TransformKind::Fold,
            None,
            from,
        );
    }
    // Resolve source captures against the same transform used for both
    // navigation and display. Explicit decoration metrics take precedence.
    w.tokens.clear();
    if let Some(pass) = syntax {
        for token in pass.spans_in(bytes.clone()) {
            for range in map.source_intervals(token.range()) {
                let mut display = HighlightSpan::new(range.start, range.end, token.kind);
                display.style = token.style;
                w.tokens.push(display);
                if token.style == StyleClass::MetricAffecting {
                    // Metric captures opt into emphasis. Paint-only palette entries
                    // never enter the paragraph shape request or its cache key.
                    let mut metric = ParagraphMetricSpan::default();
                    metric.range = range;
                    metric.weight = Some(FontWeight::new(700.));
                    w.metrics.push(metric);
                }
            }
        }
    }
    marks.marks(bytes.start, bytes.end).for_each(|(a, b, d)| {
        if let Some(style) = &d.metrics
            && !d.is_point()
        {
            for range in map.source_intervals(a..b) {
                w.metrics.push(metric_span(style, range, &w.features));
            }
        }
    });
    col
}
fn metric_span(
    style: &MetricStyle,
    range: Range<usize>,
    features: &BTreeMap<u32, fret_core::text::FontFeatureSettings>,
) -> ParagraphMetricSpan {
    let mut m = ParagraphMetricSpan::default();
    m.range = range;
    m.weight = style.weight.map(|w| FontWeight::new(w as f32));
    m.font_style = style.italic.map(|v| {
        if v {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }
    });
    m.size = style.size.filter(|s| s.is_finite() && *s > 0.);
    m.font_features = style.features.and_then(|key| features.get(&key.0).cloned());
    m
}
// The source order is the paint priority. Retain independent active sets so
// a background decoration can overlap thousands of syntax tokens efficiently.
#[derive(Default)]
pub(super) struct PaintScratch {
    edges: Vec<(usize, usize)>,
    styles: Vec<ParagraphPaintSpan>,
    active: [std::collections::BinaryHeap<usize>; 2],
}
pub(super) fn paint_spans(
    s: &mut ParagraphSlot,
    marks: &ide::IdeState,
    hints: &[InlayHint],
    theme: &EditorTheme,
    scratch: &mut PaintScratch,
) {
    let PaintScratch {
        edges,
        styles,
        active,
    } = scratch;
    s.paint.clear();
    styles.clear();
    edges.clear();
    let mut add = |range: Range<usize>, foreground, background| {
        if range.is_empty() || s.map.text.get(range.clone()).is_none() {
            return;
        }
        let mut p = ParagraphPaintStyle::default();
        p.foreground = foreground;
        p.background = background;
        edges.extend([(range.start, styles.len()), (range.end, usize::MAX)]);
        styles.push(ParagraphPaintSpan::new(range, p));
    };
    for t in &s.tokens {
        add(t.range(), Some(theme.syntax_color(t.kind)), None);
    }
    for r in &s.map.runs {
        match r.kind {
            TransformKind::Inlay => {
                if let Some(i) = r.hint {
                    add(r.display.clone(), Some(hints[i].ink(*theme)), None);
                } else if let Some(paint) = &r.decoration {
                    add(
                        r.display.clone(),
                        paint.foreground.map(ink),
                        paint.background.map(ink),
                    );
                }
            }
            TransformKind::Ghost => add(r.display.clone(), Some(theme.ghost_text), None),
            TransformKind::Fold => add(r.display.clone(), Some(theme.fold_placeholder_ink), None),
            _ => {}
        }
    }
    marks
        .marks(s.source.start, s.source.end)
        .for_each(|(a, b, d)| {
            if !d.is_point() {
                for range in s.map.source_intervals(a..b) {
                    add(
                        range,
                        d.paint.foreground.map(ink),
                        d.paint.background.map(ink),
                    );
                }
            }
        });
    if styles
        .windows(2)
        .all(|p| p[0].range.end <= p[1].range.start)
    {
        s.paint.extend_from_slice(styles);
        return;
    }
    edges.sort_unstable();
    let [ink, fill] = active;
    ink.clear();
    fill.clear();
    for pair in edges.windows(2) {
        let [(start, index), (end, _)] = pair else {
            unreachable!()
        };
        if let Some(span) = styles.get(*index) {
            if span.style.foreground.is_some() {
                ink.push(*index);
            }
            if span.style.background.is_some() {
                fill.push(*index);
            }
        }
        if start == end {
            continue;
        }
        let winner = |heap: &mut std::collections::BinaryHeap<usize>| {
            while heap.peek().is_some_and(|&i| styles[i].range.end <= *start) {
                heap.pop();
            }
            heap.peek().map(|&i| styles[i].style)
        };
        let mut style = ParagraphPaintStyle::default();
        style.foreground = winner(ink).and_then(|s| s.foreground);
        style.background = winner(fill).and_then(|s| s.background);
        if style != ParagraphPaintStyle::default() {
            s.paint.push(ParagraphPaintSpan::new(*start..*end, style));
        }
    }
}
pub(super) fn leading_indent_columns(line: &str, tab_w: usize) -> usize {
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
fn cluster_width(cluster: &str, col: usize, tab: usize) -> usize {
    if cluster == "\t" {
        return tab - col % tab;
    }
    cluster
        .chars()
        .map(|ch| {
            if is_zero_width_scalar(ch) {
                0
            } else if is_wide_cjk_or_emoji(ch) {
                2
            } else {
                1
            }
        })
        .max()
        .unwrap_or_default()
}

pub(super) fn advance_columns(text: &str, mut col: usize, tab: usize) -> usize {
    for (_, cluster) in grapheme_indices(text) {
        col = advance_column(cluster, col, tab);
    }
    col
}
fn advance_column(cluster: &str, col: usize, tab: usize) -> usize {
    if matches!(cluster, "\n" | "\r" | "\r\n") {
        0
    } else {
        col + cluster_width(cluster, col, tab)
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
            | 0x1F1E6..=0x1F1FF
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

fn append_display(buf: &mut String, ch: &str, col: &mut usize, tab: usize) {
    let next = advance_column(ch, *col, tab);
    if ch == "\t" {
        buf.extend(std::iter::repeat_n(' ', next - *col));
    } else {
        buf.push_str(ch);
    }
    *col = next;
}

fn append_pill(buf: &mut String, hint: &InlayHint) {
    buf.push('\u{a0}');
    buf.push_str(&hint.visual.label);
    buf.push('\u{a0}');
    if hint.kind == crate::InlayHintKind::Parameter {
        buf.push('\u{202f}');
    }
}

impl TransformMap {
    /// Display intervals backed by source text, excluding synthetic content.
    /// A tab contributes its entire expanded display span.
    pub fn source_intervals(
        &self,
        source: Range<usize>,
    ) -> impl Iterator<Item = Range<usize>> + '_ {
        let first = self.runs.partition_point(|r| r.doc.end <= source.start);
        let mut spans = self.runs[first..]
            .iter()
            .take_while(move |r| r.doc.start < source.end)
            .filter(move |r| r.is_source() && source.start < source.end)
            .map(move |r| {
                if r.kind == TransformKind::Tab {
                    return r.display.clone();
                }
                let start = r.display.start + source.start.saturating_sub(r.doc.start);
                let end = r.display.end - r.doc.end.saturating_sub(source.end);
                start..end
            })
            .peekable();
        std::iter::from_fn(move || {
            let mut span = spans.next()?;
            while let Some(next) = spans.next_if(|next| next.start == span.end) {
                span.end = next.end;
            }
            Some(span)
        })
    }

    /// Visit translated ink rectangles for source text, excluding synthetic runs.
    pub fn source_rects(
        &self,
        paragraph: &ShapedParagraph,
        origin: [f32; 2],
        source: Range<usize>,
        mut emit: impl FnMut(Rect),
    ) {
        for range in self.source_intervals(source) {
            paragraph.selection_rects(range, |r| emit(r.translated(origin)));
        }
    }
    /// Return the next column and expanded byte length of one extended grapheme.
    pub fn advance_grapheme(cluster: &str, column: usize, tab_width: usize) -> (usize, usize) {
        let next = advance_column(cluster, column, tab_width.clamp(1, 16));
        (
            next,
            if cluster == "\t" {
                next - column
            } else {
                cluster.len()
            },
        )
    }
    /// Expand one virtual source chunk using the editor's grapheme column and
    /// tab-stop rules. Return the absolute byte map and continuation column.
    pub fn expanded_tabs(
        text: &str,
        start: usize,
        mut column: usize,
        tab_width: usize,
    ) -> (Self, usize) {
        let mut map = Self::default();
        column = map.append_expanded_tabs(text, start, column, tab_width);
        (map, column)
    }
    /// Append a grapheme-aligned virtual fragment in ascending source order.
    /// Omitted source gaps map to the shared display boundary between fragments.
    pub fn append_expanded_tabs(
        &mut self,
        text: &str,
        start: usize,
        mut column: usize,
        tab_width: usize,
    ) -> usize {
        if self.runs.is_empty() {
            self.start = start;
        }
        debug_assert!(self.runs.last().is_none_or(|run| run.doc.end <= start));

        for (i, ch) in grapheme_indices(text) {
            let from = self.text.len();
            append_display(&mut self.text, ch, &mut column, tab_width.clamp(1, 16));
            self.segment(
                start + i..start + i + ch.len(),
                if ch == "\t" {
                    TransformKind::Tab
                } else {
                    TransformKind::Text
                },
                None,
                from,
            );
        }
        column
    }
    /// Advance a virtual chunk without producing display text.
    pub fn advance_columns(text: &str, column: usize, tab_width: usize) -> usize {
        advance_columns(text, column, tab_width.clamp(1, 16))
    }
}
