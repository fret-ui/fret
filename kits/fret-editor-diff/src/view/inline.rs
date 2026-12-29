use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, VecDeque},
};

use super::*;
use fret_core::{
    layout::Length,
    text::{
        LineHeight, OverflowWrap, ParagraphShapeRequest, ShapedParagraph, TextStyle, WhiteSpace,
    },
};
use unicode_segmentation::UnicodeSegmentation;

/// Host intent. The host chooses the settlement authority and undo boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkAction {
    /// Apply this change to the original document.
    Accept(HunkId),
    /// Restore the original bytes on the target.
    Reject(HunkId),
}
/// A removable, read-only review projection over a committed target editor.
#[derive(Debug)]
pub struct UnifiedInlineDiffView {
    doc: Rc<DiffDocument>,
    ns: Namespace,
    handles: Option<Handles>,
    overlay: Option<LayerHandle>,
    attachment: EditorAttachment,
    stats: Rc<Cell<InlineCacheStats>>,
}
/// Residency and cumulative lookups for the deleted paragraph cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InlineCacheStats {
    /// Number of retained paragraphs.
    pub entries: usize,
    /// Charged bytes for retained text, transforms and shaped geometry.
    pub bytes: usize,
    /// Virtual chunks pinned by the current paint projection.
    pub pinned_chunks: usize,
    /// Source bytes shaped for the pinned chunks, excluding omitted clusters.
    pub pinned_bytes: usize,
    /// Charged geometry and text bytes held by current paint references.
    pub pinned_charge: usize,
    /// Paragraphs reused across projections.
    pub hits: usize,
    /// Newly shaped paragraphs.
    pub misses: usize,
}
const CHUNK_BYTES: usize = 512;
const MAX_LINE_CHUNKS: usize = 16;
const MAX_LINE_BYTES: usize = MAX_LINE_CHUNKS * CHUNK_BYTES;
const MAX_BYTES: usize = 4 << 20;
const MAX_ENTRIES: usize = 256;
const SUMMARY: &str = "Original omitted · diff limit";

impl UnifiedInlineDiffView {
    /// Install one estimated reservation per deletion. Shaping starts on first projection.
    pub fn attach(
        doc: DiffDocument,
        target: &mut EditorView,
        cache: &mut TextLayoutCache,
    ) -> Result<Self, DiffError> {
        Self::attach_with_theme(doc, target, cache, None)
    }
    /// Supply a custom palette or follow the editor background with `None`.
    pub fn attach_with_theme(
        doc: DiffDocument,
        target: &mut EditorView,
        _cache: &mut TextLayoutCache,
        theme: impl Into<Option<DiffTheme>>,
    ) -> Result<Self, DiffError> {
        let attachment = target.attachment();
        if !attachment.is_current() || target.rope() != doc.target() {
            return Err(DiffError::StaleSnapshot);
        }
        let ns = Namespace::new();
        let doc = Rc::new(doc);
        let theme = theme.into();
        let height = target.viewport().extents().default_line_height();
        let mut bands = Vec::new();
        for h in doc.hunks() {
            let count = rows(&doc, h);
            if count == 0 {
                continue;
            }
            let placement = if h.target_bytes.start == target.rope().len_bytes() {
                BlockPlacement::DocumentEnd
            } else {
                BlockPlacement::BeforeLine(h.target_lines.start)
            };
            bands.push(
                BlockBand::new_exact(
                    ns.id(h.id.0),
                    ns.owner(),
                    placement,
                    count as f64 * f64::from(height),
                )
                .ok_or(DiffError::BandRejected)?,
            );
        }
        if !target.replace_owner_bands(ns.owner(), bands) {
            return Err(DiffError::BandRejected);
        }
        // A one-line hunk has a constant-time initial width estimate so a
        // horizontal seek can precede the first visible measurement.
        if !doc.truncated && !target.config().word_wrap {
            let longest = doc
                .hunks
                .iter()
                .filter(|h| h.base_lines.len() == 1)
                .map(|h| h.base_bytes.len())
                .max()
                .unwrap_or(0);
            if !target.set_owner_min_content_width(ns.owner(), longest as f32 * height * 0.4) {
                target.clear_owner_bands(ns.owner());
                return Err(DiffError::BandRejected);
            }
        }
        let stats = Rc::new(Cell::default());
        let handles = Handles::attach(target, doc.clone(), false, ns, true, theme);
        let layer = Overlay {
            lifetime: Rc::downgrade(&handles.lifetime),
            ns,
            theme,
            doc: doc.clone(),
            binding: attachment.clone(),
            height,
            left_padding: target.config().code_padding_left,
            published_width: target.owner_min_content_width(ns.owner()),
            control_rows: Default::default(),
            labels: Default::default(),
            extents: Default::default(),
            layout: Default::default(),
            paragraphs: Paragraphs {
                stats: stats.clone(),
                ..Default::default()
            },
        };
        Ok(Self {
            ns,
            doc,
            handles: Some(handles),
            overlay: Some(target.add_layer(layer)),
            attachment,
            stats,
        })
    }
    /// Current cache counters.
    pub fn cache_stats(&self) -> InlineCacheStats {
        self.stats.get()
    }
    /// Owner of virtual original text.
    pub fn owner(&self) -> BlockOwnerId {
        self.ns.owner()
    }
    /// Immutable original and target snapshots.
    pub fn document(&self) -> &DiffDocument {
        &self.doc
    }
    /// Reject delayed actions after a revision change, closure or detach.
    pub fn action(&self, id: OverlayActionId) -> Option<HunkAction> {
        if self.overlay.is_none() || !self.attachment.is_current() {
            return None;
        }
        let n = id.get().checked_sub(self.ns.0)?;
        let h = self.doc.hunks().get(usize::try_from(n / 2).ok()?)?;
        Some(if n % 2 == 0 {
            HunkAction::Accept(h.id)
        } else {
            HunkAction::Reject(h.id)
        })
    }
    /// Also require that the event came from this exact view.
    pub fn action_for(&self, target: &EditorView, id: OverlayActionId) -> Option<HunkAction> {
        self.attachment
            .matches(target)
            .then(|| self.action(id))
            .flatten()
    }
    /// Remove the current projection from its original view, including after an edit.
    pub fn detach(&mut self, target: &mut EditorView) -> bool {
        if !self.attachment.owns(target) || self.overlay.is_none() {
            return false;
        }
        target.remove_layer(self.overlay.take().unwrap());
        self.handles.take().unwrap().detach(target, self.ns);
        true
    }
}
fn rows(doc: &DiffDocument, h: &DiffHunk) -> usize {
    if doc.truncated { 1 } else { h.base_lines.len() }
}

struct Cached {
    omitted: bool,
    range: Range<usize>,
    map: TransformMap,
    text: ShapedParagraph,
    charge: usize,
    source_bytes: usize,
}
// Pin visible ink until paint, even when a large viewport exceeds LRU capacity.
struct Visible {
    paragraph: Rc<Cached>,
    hunk: HunkId,
    index: usize,
    origin: [f32; 2],
}
#[derive(Default)]
struct Paragraphs {
    entries: VecDeque<Rc<Cached>>,
    visible: Vec<Visible>,
    stats: Rc<Cell<InlineCacheStats>>,
}
struct Shape<'a> {
    private: bool,
    doc: &'a DiffDocument,
    style: &'a TextStyle,
    scale: f32,
    width: Option<f32>,
    tab: usize,
    advance: f32,
    height: f32,
}
#[derive(Default)]
struct Piece {
    // Only discontiguous ink needs a fragment list. Never retain the source text.
    fragments: Vec<Range<usize>>,
    source_bytes: usize,
    omitted: bool,
    range: Range<usize>,
    column: usize,
    extent: f32,
    measured: bool,
}
impl Paragraphs {
    fn show(
        &mut self,
        shape: &Shape<'_>,
        cache: &mut TextLayoutCache,
        piece: &Piece,
        position: (HunkId, usize),
        origin: [f32; 2],
    ) -> [f32; 2] {
        let mut stats = self.stats.get();
        let entry = if let Some(i) = self
            .entries
            .iter()
            .position(|e| e.range == piece.range && e.omitted == piece.omitted)
        {
            stats.hits += 1;
            self.entries.remove(i).unwrap()
        } else {
            let range = piece.range.clone();
            let map = if shape.doc.truncated || piece.omitted {
                let text = if shape.doc.truncated { SUMMARY } else { "…" };
                TransformMap::expanded_tabs(text, range.start, piece.column, shape.tab).0
            } else {
                let mut map = TransformMap::default();
                let mut column = piece.column;
                let fragments = if piece.fragments.is_empty() {
                    std::slice::from_ref(&range)
                } else {
                    &piece.fragments
                };
                for fragment in fragments {
                    let source = shape.doc.base.slice(fragment.clone()).unwrap().to_cow();
                    column = map.append_expanded_tabs(&source, fragment.start, column, shape.tab);
                }
                map
            };
            let display = map.text().unwrap();
            // Allow for glyph, cluster, caret, line and transform storage in
            // addition to UTF-8. Entries are evicted before the new shape.
            let charge = 4096 + display.len() * 256 + map.runs().len() * 256;
            while self.entries.len() >= MAX_ENTRIES || stats.bytes + charge > MAX_BYTES {
                let Some(old) = self.entries.pop_front() else {
                    break;
                };
                stats.bytes -= old.charge;
            }
            let mut text = ShapedParagraph::default();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(display, shape.style.clone())
                    .with_private(shape.private)
                    .with_max_width(shape.width)
                    .with_scale_factor(shape.scale),
                &mut text,
            );
            stats.misses += 1;
            stats.bytes += charge;
            Rc::new(Cached {
                range,
                map,
                text,
                charge,
                source_bytes: piece.source_bytes,
                omitted: piece.omitted,
            })
        };
        stats.pinned_chunks += 1;
        stats.pinned_bytes += entry.source_bytes;
        stats.pinned_charge += entry.charge;
        self.visible.push(Visible {
            paragraph: entry.clone(),
            hunk: position.0,
            index: position.1,
            origin,
        });
        let size = [entry.text.width(), entry.text.height().max(shape.height)];
        self.entries.push_back(entry);
        stats.entries = self.entries.len();
        self.stats.set(stats);
        size
    }
}
#[derive(Default)]
struct Layout {
    private: bool,
    style: Option<TextStyle>,
    width: Option<f32>,
    scale: f32,
    tab: usize,
    first_columns: BTreeMap<HunkId, usize>,
    widths: BTreeMap<usize, u32>,
    by_width: BTreeSet<(u32, usize)>,
    chunks: BTreeMap<usize, Vec<Piece>>,
}
impl Layout {
    // Nonnegative finite f32 values have the same order as their bit patterns.
    fn set_width(&mut self, line: usize, width: f32) {
        let bits = width.to_bits();
        if self.widths.get(&line) == Some(&bits) {
            return;
        }
        if let Some(old) = self.widths.insert(line, bits) {
            self.by_width.remove(&(old, line));
        }
        self.by_width.insert((bits, line));
    }
    fn max_width(&self) -> f32 {
        self.by_width
            .last()
            .map_or(0., |&(bits, _)| f32::from_bits(bits))
    }
}
impl Piece {
    fn append(&mut self, bytes: Range<usize>) {
        if self.source_bytes == 0 {
            self.range.start = bytes.start;
        } else if self.range.end != bytes.start {
            if self.fragments.is_empty() {
                self.fragments.push(self.range.clone());
            }
            self.fragments.push(bytes.clone());
        } else if let Some(last) = self.fragments.last_mut() {
            last.end = bytes.end;
        }
        self.range.end = bytes.end;
        self.source_bytes += bytes.len();
    }
}
impl Shape<'_> {
    fn chunks(&self, bytes: Range<usize>) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut at = bytes.start;
        let mut column = 0;
        let mut piece = Piece::default();
        let mut display_bytes = 0;
        let mut finish = |piece: &mut Piece, column: usize| {
            if piece.source_bytes == 0 {
                return;
            }
            let width = (column - piece.column) as f32 * self.advance;
            piece.extent = self
                .width
                .map_or(width, |w| (width / w).ceil().max(1.) * self.height);
            pieces.push(std::mem::take(piece));
            piece.column = column;
        };
        while at < bytes.end {
            let end = self
                .doc
                .base
                .grapheme_chunk_end(at, CHUNK_BYTES)
                .min(bytes.end);
            if end - at > 4096 {
                finish(&mut piece, column);
                piece.range = at..end;
                piece.omitted = true;
                piece.source_bytes = "…".len();
                column += 1;
                finish(&mut piece, column);
                display_bytes = 0;
            } else {
                let source = self.doc.base.slice(at..end).unwrap().to_cow();
                for (offset, cluster) in source.grapheme_indices(true) {
                    // Keep shaping controls inside clusters (notably emoji ZWJ).
                    if matches!(cluster, "\u{200b}" | "\u{2060}" | "\u{feff}") {
                        continue;
                    }
                    let next = TransformMap::advance_columns(cluster, column, self.tab);
                    let expanded = if cluster == "\t" {
                        next - column
                    } else {
                        cluster.len()
                    };
                    if display_bytes + expanded > CHUNK_BYTES {
                        finish(&mut piece, column);
                        display_bytes = 0;
                    }
                    piece.append(at + offset..at + offset + cluster.len());
                    display_bytes += expanded;
                    column = next;
                }
            }
            at = end;
        }
        finish(&mut piece, column);
        pieces
    }
}
struct Overlay {
    lifetime: std::rc::Weak<()>,
    ns: Namespace,
    doc: Rc<DiffDocument>,
    binding: EditorAttachment,
    theme: Option<DiffTheme>,
    left_padding: f32,
    published_width: f32,
    control_rows: BTreeMap<HunkId, f32>,
    labels: [ShapedParagraph; 2],
    height: f32,
    layout: Layout,
    paragraphs: Paragraphs,
    extents: BTreeMap<HunkId, LineExtentIndex>,
}
impl Overlay {
    fn segment_widths(&self) -> [f32; 2] {
        self.labels
            .each_ref()
            .map(|label| label.width().ceil() + 16.)
    }
    fn controls_width(&self) -> f32 {
        self.segment_widths().iter().sum::<f32>() + 16.
    }
    fn needs_control_row(
        &self,
        f: &PreparedViewportSnapshot,
        h: &DiffHunk,
        map: &TransformMap,
        p: &ShapedParagraph,
    ) -> bool {
        let code = f.regions().code_rect;
        let controls = self.controls_width();
        code.width >= controls
            && (p.visual_lines().len() > 1
                || self
                    .doc
                    .target
                    .line_content_range(h.target_lines.start)
                    .is_some_and(|r| {
                        map.runs()
                            .first()
                            .is_some_and(|run| run.document().start > r.start)
                            || map
                                .runs()
                                .last()
                                .is_some_and(|run| run.document().end < r.end)
                    })
                || p.width() + self.left_padding + controls > code.width)
    }

    fn buttons(&self, f: &PreparedViewportSnapshot, mut emit: impl FnMut(HunkId, [Rect; 2])) {
        if !self.binding.is_current() {
            return;
        }
        let code = f.regions().code_rect;
        let mut header = |id, y: f32, height: f32| {
            let [a, b] = self.segment_widths();
            let x = (code.x + code.width - 12. - a - b).round();
            let h = (self.labels[0].height() + 5.).ceil().min(height);
            let y = (y + (height - h) * 0.5).round();
            if y < code.y || y + h > code.y + code.height || code.width < self.controls_width() {
                return;
            }
            emit(id, [Rect::new(x, y, a, h), Rect::new(x + a, y, b, h)]);
        };
        for b in f.bands() {
            if b.band().owner() == self.ns.owner() {
                header(
                    HunkId((b.band().id().get() - self.ns.0) as usize),
                    b.rect().y,
                    self.height,
                );
            }
        }
        if self.doc.truncated {
            return;
        }
        let mut last = None;
        for (line, map, p, [_, y]) in f.display_map().paragraphs() {
            if last == Some(line) {
                continue;
            }
            last = Some(line);
            let i = self
                .doc
                .hunks
                .partition_point(|h| h.target_lines.start < line);
            if let Some(h) = self.doc.hunks.get(i)
                && h.kind == HunkKind::Insert
                && h.target_lines.start == line
                && !self.control_rows.contains_key(&h.id)
                && !self.needs_control_row(f, h, map, p)
            {
                header(h.id, y, p.height().min(26.))
            }
        }
    }
}

impl EditorLayer for Overlay {
    fn invalidate_prepared_text(&mut self) {
        self.paragraphs.visible.clear();
        self.paragraphs.entries.clear();
        self.layout.style = None;
        self.paragraphs.stats.set(InlineCacheStats {
            hits: self.paragraphs.stats.get().hits,
            misses: self.paragraphs.stats.get().misses,
            ..Default::default()
        });
    }
    fn is_retired(&self) -> bool {
        self.lifetime.strong_count() == 0
    }
    fn prepare(&mut self, frame: &mut LayerPreparation<'_>, cache: &mut TextLayoutCache) {
        if !self.binding.is_current() {
            return;
        }
        let f = frame.snapshot();
        let cfg = frame.config();
        let code = f.regions().code_rect;
        let [advance, height] = frame.metrics();
        let width = cfg
            .word_wrap
            .then(|| (code.width - cfg.code_padding_left - cfg.code_padding_right).max(32.));
        let shape = Shape {
            private: frame.is_protected(),
            doc: &self.doc,
            style: frame.style(),
            scale: frame.scale(),
            width,
            tab: cfg.tab_width,
            advance,
            height,
        };
        let layout = &mut self.layout;
        if !self.labels[0].is_compatible_with(cache)
            || layout.private != shape.private
            || layout.style.as_ref() != Some(shape.style)
            || layout.width != width
            || layout.scale != shape.scale
            || layout.tab != shape.tab
        {
            self.height = height;
            *layout = Layout {
                private: shape.private,
                style: Some(shape.style.clone()),
                width,
                scale: shape.scale,
                tab: shape.tab,
                ..Default::default()
            };
            self.extents.clear();
            self.paragraphs.entries.clear();
            let stats = &self.paragraphs.stats;
            stats.set(InlineCacheStats {
                entries: 0,
                bytes: 0,
                ..stats.get()
            });
            let style = shape.style.clone().with(|s| {
                s.font_family = "Inter, Inter Variable, sans-serif".into();
                s.font_weight = fret_core::text::FontWeight::new(550.);
                s.font_size = Length::Px(11.5);
                s.line_height = LineHeight::FontSizeRelative(1.2);
                s.wrap = false;
                s.white_space = WhiteSpace::Pre;
                s.overflow_wrap = OverflowWrap::Normal;
            });
            for (label, text) in self.labels.iter_mut().zip(["Accept", "Reject"]) {
                cache.shape_paragraph(
                    &ParagraphShapeRequest::new(text, style.clone()).with_scale_factor(shape.scale),
                    label,
                );
            }
            if width.is_none() && !self.doc.truncated {
                for h in self.doc.hunks().iter().filter(|h| h.base_lines.len() == 1) {
                    layout.set_width(h.base_lines.start, h.base_bytes.len() as f32 * advance);
                }
            }
        }
        self.left_padding = cfg.code_padding_left;
        let controls = self.controls_width();
        if !self.doc.truncated {
            let mut last = None;
            for (line, map, p, _) in f.display_map().paragraphs() {
                if last == Some(line) {
                    continue;
                }
                last = Some(line);
                let i = self
                    .doc
                    .hunks
                    .partition_point(|h| h.target_lines.start < line);
                let Some(h) = self
                    .doc
                    .hunks
                    .get(i)
                    .filter(|h| h.kind == HunkKind::Insert && h.target_lines.start == line)
                else {
                    continue;
                };
                let old = self.control_rows.get(&h.id);
                if self.needs_control_row(f, h, map, p) {
                    if old != Some(&height) {
                        frame.resize(
                            BlockBand::new(
                                self.ns.id(i),
                                self.ns.owner(),
                                BlockPlacement::BeforeLine(line),
                                height,
                            )
                            .unwrap(),
                        );
                    }
                } else if old.is_some() {
                    frame.remove(self.ns.owner(), self.ns.id(i));
                }
            }
        }
        let layout = &mut self.layout;
        self.paragraphs.visible.clear();
        let stats = &self.paragraphs.stats;
        stats.set(InlineCacheStats {
            pinned_chunks: 0,
            pinned_bytes: 0,
            pinned_charge: 0,
            ..stats.get()
        });
        let x = code.x + cfg.code_padding_left - f.scroll_offset().0 as f32;
        for b in f
            .bands()
            .iter()
            .filter(|b| b.band().owner() == self.ns.owner())
        {
            let band = b.band();
            let h = &self.doc.hunks[(band.id().get() - self.ns.0) as usize];
            let count = rows(&self.doc, h);
            if count == 0 {
                continue;
            }
            // Give actions their own row when the original text would extend
            // underneath them. Never reserve space inside a wrapped paragraph.
            let first_bytes = if self.doc.truncated {
                0..SUMMARY.len()
            } else {
                self.doc
                    .base
                    .line_content_range(h.base_lines.start)
                    .unwrap()
            };
            let header = if code.width >= controls
                && (first_bytes.len() > CHUNK_BYTES || {
                    let columns = *layout.first_columns.entry(h.id).or_insert_with(|| {
                        if self.doc.truncated {
                            SUMMARY.chars().count()
                        } else {
                            TransformMap::advance_columns(
                                &self.doc.base.slice(first_bytes).unwrap().to_cow(),
                                0,
                                cfg.tab_width,
                            )
                        }
                    });
                    columns as f32 * advance + cfg.code_padding_left + controls > code.width
                }) {
                height
            } else {
                0.
            };
            let top = b.rect().y + header;
            let ext = self
                .extents
                .entry(h.id)
                .or_insert_with(|| LineExtentIndex::new(height));
            let first = ext
                .line_at_offset(f64::from(code.y - top), count)
                .saturating_sub(1);
            let mut y = top + ext.line_offset(first) as f32;
            for index in first..count {
                if y > code.y + code.height + height {
                    break;
                }
                let estimate = ext.line_height(index);
                let offscreen = y + estimate <= code.y || y >= code.y + code.height;
                if offscreen && ext.measured(index) {
                    y += estimate;
                    continue;
                }
                let line = h.base_lines.start + index;
                let range = if self.doc.truncated {
                    0..0
                } else {
                    self.doc.base.line_content_range(line).unwrap()
                };
                let chunked = range.len() > CHUNK_BYTES
                    || (!self.doc.truncated
                        && range.len() > CHUNK_BYTES / cfg.tab_width.clamp(1, 16)
                        && self
                            .doc
                            .base
                            .slice(range.clone())
                            .unwrap()
                            .chunks()
                            .any(|s| s.contains('\t')));
                let mut deferred = false;
                let mut grant = || {
                    if frame.take_offscreen_measurement() {
                        return true;
                    }
                    deferred = true;
                    if !frame.is_read_only() && cfg.max_off_viewport_measurements_per_frame > 0 {
                        frame.request_frame();
                    }
                    false
                };
                let (w, measured) = if !chunked {
                    if offscreen && !grant() {
                        y += estimate;
                        continue;
                    }
                    let piece = Piece {
                        source_bytes: range.len(),
                        range,
                        ..Default::default()
                    };
                    let [w, m] = self
                        .paragraphs
                        .show(&shape, cache, &piece, (h.id, index), [x, y]);
                    (w, m)
                } else {
                    let pieces = layout
                        .chunks
                        .entry(line)
                        .or_insert_with(|| shape.chunks(range));
                    let mut offset = 0.;
                    let (start, end) = if width.is_some() {
                        (code.y - y, code.y + code.height - y)
                    } else {
                        (code.x - x, code.x + code.width - x)
                    };
                    let mut remaining = MAX_LINE_BYTES;
                    let mut shown = 0;
                    let len = pieces.len();
                    for (n, piece) in pieces.iter_mut().enumerate() {
                        if shown < MAX_LINE_CHUNKS
                            && remaining >= piece.source_bytes.min("…".len())
                            && offset + piece.extent >= start - height
                            && offset <= end + height
                        {
                            let origin = if width.is_some() {
                                [x, y + offset]
                            } else {
                                [x + offset, y]
                            };
                            // A visible logical row can still have prefetch pieces
                            // beyond either edge of the two-dimensional viewport.
                            let visible = offset + piece.extent > start
                                && offset < end
                                && (width.is_some() || !offscreen);
                            if !visible && (piece.measured || !grant()) {
                                offset += piece.extent;
                                continue;
                            }
                            let more = n + 1 < len && offset + piece.extent < end;
                            if piece.source_bytes > remaining
                                || more
                                    && (shown + 1 == MAX_LINE_CHUNKS
                                        || piece.source_bytes + "…".len() > remaining)
                            {
                                let marker = Piece {
                                    range: piece.range.clone(),
                                    column: piece.column,
                                    source_bytes: "…".len(),
                                    omitted: true,
                                    ..Default::default()
                                };
                                self.paragraphs
                                    .show(&shape, cache, &marker, (h.id, index), origin);
                                shown = MAX_LINE_CHUNKS;
                            } else {
                                remaining -= piece.source_bytes;
                                shown += 1;
                                let [w, m] = self.paragraphs.show(
                                    &shape,
                                    cache,
                                    piece,
                                    (h.id, index),
                                    origin,
                                );
                                piece.extent = if width.is_some() { m } else { w };
                                piece.measured = true;
                            }
                        }
                        offset += piece.extent;
                    }
                    if width.is_some() {
                        (0., offset.max(height))
                    } else {
                        (offset, height)
                    }
                };
                // A deferred prefetch must not turn an offscreen row into a
                // settled one. Keep its previous estimate until the next grant.
                if offscreen && deferred {
                    y += estimate;
                    continue;
                }
                if width.is_none() {
                    layout.set_width(line, w);
                }
                if !ext.measured(index) || ext.line_height(index) != measured {
                    ext.set_line_height(index, measured);
                }
                y += measured;
            }
            let total = f64::from(header) + ext.total_height(count);
            if band.height() != total as f32
                && let Some(next) =
                    BlockBand::new_exact(band.id(), band.owner(), band.placement(), total)
            {
                frame.resize(next);
            }
        }
        let width = layout.max_width();
        if width != self.published_width {
            frame.reserve_width(self.ns.owner(), width);
        }
    }
    fn sizing_result(&mut self, request: LayerSizing, accepted: bool) {
        if !accepted {
            return;
        }
        match request {
            LayerSizing::Width(_, w) => self.published_width = w,
            LayerSizing::Resize(b) => {
                let h = &self.doc.hunks[(b.id().get() - self.ns.0) as usize];
                if rows(&self.doc, h) == 0 {
                    self.control_rows.insert(h.id, b.height());
                }
            }
            LayerSizing::Remove(_, id) => {
                self.control_rows
                    .remove(&HunkId((id.get() - self.ns.0) as usize));
            }
            _ => {}
        }
    }
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::ForegroundOverlay
    }
    fn hit_regions(&self, f: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        self.buttons(f, |h, segments| {
            for (i, bounds) in segments.into_iter().enumerate() {
                let n = self.ns.0 + (h.0 * 2 + i) as u64;
                out.push(OverlayHitRegion::new(
                    OverlayHitId::new(n),
                    bounds,
                    OverlayActionId::new(n),
                    10,
                ));
            }
        });
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        if !self.binding.is_current() {
            return;
        }
        let theme = DiffTheme::resolve(self.theme, f);
        let visible = self.paragraphs.visible.iter();
        let mut ink = visible.peekable();
        for b in f
            .bands()
            .iter()
            .filter(|b| b.band().owner() == self.ns.owner())
        {
            let i = (b.band().id().get() - self.ns.0) as usize;
            if rows(&self.doc, &self.doc.hunks[i]) == 0 {
                continue;
            }
            ctx.with_clip(b.clipped_rect(), 0., |ctx| {
                ctx.fill_rect(b.rect(), theme.deleted.line);
                ctx.fill_rect(
                    Rect::new(b.rect().x, b.rect().y, 2.5, b.rect().height),
                    theme.deleted.gutter,
                );
                while let Some(e) = ink.next_if(|e| e.hunk.0 == i) {
                    if let Some(pair) =
                        self.doc.pairs()[self.doc.hunks[i].intraline.clone()].get(e.index)
                    {
                        highlights(
                            &self.doc.base_spans()[pair.base.clone()],
                            &e.paragraph.map,
                            &e.paragraph.text,
                            e.origin,
                            theme.deleted.word,
                            ctx,
                        );
                    }
                    let result =
                        e.paragraph
                            .text
                            .paint_glyphs(e.origin, f.theme().foreground, &[], ctx);
                    debug_assert!(result.is_ok());
                }
            });
        }
        self.buttons(f, |_, [left, right]| {
            let bar = Rect::new(left.x, left.y, left.width + right.width, left.height);
            ctx.with_clip(bar, 4., |ctx| {
                ctx.fill_rect(left, theme.accept.fill);
                ctx.fill_rect(right, theme.reject.fill);
                ctx.fill_rect(
                    Rect::new(right.x, bar.y + 1., 1., bar.height - 2.),
                    theme.accept.text.modulate_alpha(0.32),
                );
            });
            for ((r, palette), label) in [(left, theme.accept), (right, theme.reject)]
                .into_iter()
                .zip(&self.labels)
            {
                // Both halves share one outline. Only its tint changes at the join.
                ctx.with_clip(r, 0., |ctx| {
                    ctx.stroke_rounded_rect(bar, 4., 1., palette.border)
                });
                let result = label.paint_glyphs(
                    [r.x + 8., r.y + (r.height - label.height()) * 0.5],
                    palette.text,
                    &[],
                    ctx,
                );
                debug_assert!(result.is_ok());
            }
        });
    }
}
