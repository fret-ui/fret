//! One logical transform stream for source and synthetic content.
use super::*;

/// The splice after excluding CRLF halves supplied by the document.
struct DisplaySplice<'a> {
    replaced: Range<usize>,
    inserted: &'a str,
}
pub(super) struct TransformInput<'a> {
    pub rope: &'a Rope,
    pub bytes: Range<usize>,
    pub pre: Option<&'a ActivePreedit>,
    pub hints: &'a [InlayHint],
    pub ghost: Option<(usize, &'a str)>,
    pub fold: Option<FoldRange>,
    pub marks: &'a RangeSet<Decoration>,
    pub syntax: Option<&'a SyntaxPassResult>,
    pub tab: usize,
    pub start_col: usize,
}
pub(super) fn transform(input: TransformInput<'_>, w: &mut LayoutWork) {
    let TransformInput {
        rope,
        bytes,
        pre,
        hints,
        ghost,
        fold,
        marks,
        syntax,
        tab,
        start_col,
    } = input;
    let map = &mut w.map;
    map.start = bytes.start;
    map.text.clear();
    map.runs.clear();
    map.preedit_tabs.clear();
    w.metrics.clear();
    let mut col = start_col;
    let mut next = hints.partition_point(|h| h.anchor < bytes.start);
    let mut at = bytes.start;
    let mut inlays = marks
        .iter_between(bytes.start, bytes.end)
        .filter(|(_, _, d)| {
            d.label.is_some()
                || d.metrics
                    .as_ref()
                    .and_then(|m| m.inline_width)
                    .is_some_and(|v| v.is_finite() && v > 0.)
        })
        .peekable();
    let mut pending = pre.map(|p| DisplaySplice {
        replaced: p.replace_range(),
        inserted: &p.text[p.display_range(rope)],
    });
    let mut pieces = [bytes.clone(), bytes.end..bytes.end];
    if let Some(p) = pre {
        pieces[0].end = p.anchor_byte;
        pieces[1].start = p.replace_range().end;
    }
    for (index, piece) in pieces.into_iter().enumerate() {
        if index == 1 && pre.is_none() {
            break;
        }
        w.text.clear();
        let _ = rope.write_range_to(piece.clone(), &mut w.text);
        for (rel, ch) in grapheme_indices(&w.text)
            .map(|(i, ch)| (i, Some(ch)))
            .chain([(piece.len(), None)])
        {
            at = piece.start + rel;
            if ch.is_none()
                && at == bytes.end
                && !rope
                    .line_content_range(rope.byte_to_line(at))
                    .is_some_and(|r| r.end == at)
            {
                break;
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
            while let Some((a, _, d)) = inlays.next_if(|(a, _, _)| *a <= at) {
                if a == at {
                    let from = map.text.len();
                    if let Some(label) = d.label.as_deref() {
                        map.text.push_str(label);
                    }
                    // A label keeps its intrinsic advance. An optional inline box
                    // reserves additional logical pixels immediately after it.
                    let object = d
                        .metrics
                        .as_ref()
                        .and_then(|m| m.inline_width)
                        .filter(|w| w.is_finite() && *w > 0.)
                        .map(|width| {
                            let mut object = fret_core::text::ParagraphInlineBox::default();
                            object.id = a as u64;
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
                    map.runs.last_mut().unwrap().decoration = Some(d.paint.clone());
                }
            }
            if let Some((p, g)) = ghost
                && p == at
            {
                let from = map.text.len();
                for (_, ch) in grapheme_indices(g) {
                    append_display(&mut map.text, ch, &mut col, tab);
                }
                map.segment(at..at, TransformKind::Ghost, None, from);
            }
            if let Some(ch) = ch {
                let from = map.text.len();
                append_display(&mut map.text, ch, &mut col, tab);
                map.segment(
                    at..at + ch.len(),
                    if ch == "\t" {
                        TransformKind::Tab
                    } else {
                        TransformKind::Text
                    },
                    None,
                    from,
                );
            }
        }
        if let Some(p) = pending.take() {
            let from = map.text.len();
            for (_, ch) in grapheme_indices(p.inserted) {
                let start = map.text.len();
                append_display(&mut map.text, ch, &mut col, tab);
                if ch == "\t" {
                    map.preedit_tabs.push(start..map.text.len());
                }
            }
            map.segment(p.replaced, TransformKind::Preedit, None, from);
        }
    }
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
            let range = map.interval(token.range());
            if range.is_empty() {
                continue;
            }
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
    marks.between(bytes.start, bytes.end, |a, b, d| {
        if let Some(style) = &d.metrics
            && !d.is_point()
        {
            let range = map.interval(a..b);
            if !range.is_empty() {
                w.metrics.push(metric_span(style, range, &w.features));
            }
        }
    });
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
    marks: &RangeSet<Decoration>,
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
    marks.between(s.source.start, s.source.end, |a, b, d| {
        if !d.is_point() {
            add(
                s.map.interval(a..b),
                d.paint.foreground.map(ink),
                d.paint.background.map(ink),
            );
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
