//! Structural rows, logical transforms, resident shaping and immutable frame geometry.
use crate::*;
use fret_core::text::{
    Affinity, Alignment, ParagraphMetricSpan, ParagraphPaintSpan, ParagraphShapeRequest,
    ShapedParagraph, TextDecorationStyle, TextLayoutCache, TextStyle,
};
use fret_render::{Color, DamageRegion, FontScope, Rect};
use std::ops::Range;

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
/// Stable band identity within a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(u64, bool);
impl BlockId {
    pub(crate) fn is_spacer(self) -> bool {
        self.1
    }
    pub(crate) fn for_spacer(line: usize) -> Self {
        Self(line as u64, true)
    }
    /// Wrap a caller-assigned identifier.
    pub const fn new(value: u64) -> Self {
        Self(value, false)
    }
    /// Caller-assigned identifier.
    pub const fn get(self) -> u64 {
        self.0
    }
}
/// Identity for replacing or retiring a family of bands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockOwnerId(u64);
impl BlockOwnerId {
    /// Wrap a caller-assigned identifier.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// Caller-assigned identifier.
    pub const fn get(self) -> u64 {
        self.0
    }
}
/// Stable identity of an interactive region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OverlayHitId(u64);
impl OverlayHitId {
    /// Wrap a caller-assigned identifier.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// Caller-assigned identifier.
    pub const fn get(self) -> u64 {
        self.0
    }
}
/// Application action associated with a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OverlayActionId(u64);
impl OverlayActionId {
    /// Wrap a caller-assigned identifier.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// Caller-assigned identifier.
    pub const fn get(self) -> u64 {
        self.0
    }
}
/// Anchor relative to the entire document or a logical source line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockPlacement {
    /// Above the first line and its bands.
    DocumentStart,
    /// Immediately above the line's text.
    BeforeLine(usize),
    /// Immediately below the line's text.
    AfterLine(usize),
    /// Below the last visible line and its bands.
    DocumentEnd,
}
/// Whether space contributes to intrinsic group height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockBandKind {
    /// Intrinsic space for content such as a lens or peek editor.
    Content,
    /// Extrinsic space supplied by an alignment coordinator.
    AlignmentPadding,
}
/// Owned vertical reservation. Multiple bands stack by order and ID within their placement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockBand {
    pub(crate) id: BlockId,
    pub(crate) owner: BlockOwnerId,
    pub(crate) placement: BlockPlacement,
    pub(crate) order: i32,
    pub(crate) secondary_order: u64,
    pub(crate) height: f64,
    pub(crate) kind: BlockBandKind,
    pub(crate) hide_when_folded: bool,
}
impl BlockBand {
    /// Create an intrinsic band hidden by folds. Reject non-finite or negative heights.
    pub fn new(
        id: BlockId,
        owner: BlockOwnerId,
        placement: BlockPlacement,
        height: f32,
    ) -> Option<Self> {
        Self::new_exact(id, owner, placement, height.into())
    }
    /// Reserve an exact height without narrowing a coordinator's accumulated deltas.
    pub fn new_exact(
        id: BlockId,
        owner: BlockOwnerId,
        placement: BlockPlacement,
        height: f64,
    ) -> Option<Self> {
        (0.0..=f64::from(f32::MAX))
            .contains(&height)
            .then_some(Self {
                id,
                owner,
                placement,
                height,
                order: 0,
                secondary_order: 0,
                kind: BlockBandKind::Content,
                hide_when_folded: true,
            })
    }
    /// Set stacking priority.
    pub fn with_order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }
    /// Order peers of equal priority independently of allocation identity.
    pub fn with_secondary_order(mut self, key: u64) -> Self {
        self.secondary_order = key;
        self
    }
    /// Choose intrinsic content or alignment padding.
    pub fn with_kind(mut self, kind: BlockBandKind) -> Self {
        self.kind = kind;
        self
    }
    /// If false, project folded anchors onto the visible header.
    pub fn with_hide_when_folded(mut self, hide: bool) -> Self {
        self.hide_when_folded = hide;
        self
    }
    /// Stable band identity.
    pub fn id(&self) -> BlockId {
        self.id
    }
    /// Contributing owner.
    pub fn owner(&self) -> BlockOwnerId {
        self.owner
    }
    /// Source anchor.
    pub fn placement(&self) -> BlockPlacement {
        self.placement
    }
    /// Stacking priority, lower first.
    pub fn order(&self) -> i32 {
        self.order
    }
    /// Reserved pixels.
    pub fn height(&self) -> f32 {
        self.height as f32
    }
    /// Exact reserved height in `f64` pixels.
    pub fn height_f64(&self) -> f64 {
        self.height
    }
    /// Height category.
    pub fn kind(&self) -> BlockBandKind {
        self.kind
    }
    /// Whether hidden anchors suppress their bands.
    pub fn hide_when_folded(&self) -> bool {
        self.hide_when_folded
    }
}
/// Frozen band geometry in surface coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreparedBand {
    pub(crate) top: f64,
    pub(crate) band: BlockBand,
    pub(crate) rect: Rect,
    pub(crate) clipped_rect: Rect,
}
impl PreparedBand {
    /// Exact surface Y for positioning virtual content deep inside a tall band.
    pub fn top(&self) -> f64 {
        self.top
    }
    /// Source band.
    pub fn band(&self) -> BlockBand {
        self.band
    }
    /// Complete rectangle.
    pub fn rect(&self) -> Rect {
        self.rect
    }
    /// Intersection with the code viewport.
    pub fn clipped_rect(&self) -> Rect {
        self.clipped_rect
    }
}
/// Independent contributions to one projected line, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RowHeightBreakdown {
    pub(crate) line: usize,
    pub(crate) natural_content: f64,
    pub(crate) content_bands_before: f64,
    pub(crate) content_bands_after: f64,
    pub(crate) alignment_padding_before: f64,
    pub(crate) alignment_padding_after: f64,
    pub(crate) measured: bool,
}
impl RowHeightBreakdown {
    /// Text height before any reservations.
    pub fn natural_content_f64(&self) -> f64 {
        self.natural_content
    }
    /// Leading intrinsic bands.
    pub fn content_bands_before_f64(&self) -> f64 {
        self.content_bands_before
    }
    /// Trailing intrinsic bands.
    pub fn content_bands_after_f64(&self) -> f64 {
        self.content_bands_after
    }
    /// Leading extrinsic padding from all owners.
    pub fn alignment_padding_before_f64(&self) -> f64 {
        self.alignment_padding_before
    }
    /// Trailing extrinsic padding from all owners.
    pub fn alignment_padding_after_f64(&self) -> f64 {
        self.alignment_padding_after
    }
    /// Text and intrinsic bands only.
    pub fn intrinsic_height_f64(&self) -> f64 {
        self.natural_content + self.content_bands_before + self.content_bands_after
    }
    /// Exact projected height including padding.
    pub fn total_f64(&self) -> f64 {
        self.total()
    }
    /// Height an alignment coordinator should use as its input.
    pub fn intrinsic_height(&self) -> f32 {
        self.intrinsic_height_f64() as f32
    }
    pub(crate) fn leading(&self) -> f64 {
        self.content_bands_before + self.alignment_padding_before
    }
    pub(crate) fn total(&self) -> f64 {
        self.leading()
            + self.natural_content
            + self.content_bands_after
            + self.alignment_padding_after
    }
    /// Source line.
    pub fn line(&self) -> usize {
        self.line
    }
    /// Text height excluding every band.
    pub fn natural_content(&self) -> f32 {
        self.natural_content as f32
    }
    /// Intrinsic leading reservations.
    pub fn content_bands_before(&self) -> f32 {
        self.content_bands_before as f32
    }
    /// Intrinsic trailing reservations.
    pub fn content_bands_after(&self) -> f32 {
        self.content_bands_after as f32
    }
    /// Extrinsic leading padding.
    pub fn alignment_padding_before(&self) -> f32 {
        self.alignment_padding_before as f32
    }
    /// Extrinsic trailing padding.
    pub fn alignment_padding_after(&self) -> f32 {
        self.alignment_padding_after as f32
    }
    /// True when no wrap chunks remain estimated.
    pub fn measured(&self) -> bool {
        self.measured
    }
}
/// Frozen pointer target. Later painted regions win ties.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayHitRegion {
    pub(crate) sticky: Option<crate::StickyScrollHit>,
    pub(crate) attachment: fret_core::text::TextTargetStamp,
    pub(crate) layer: Option<LayerHandle>,
    pub(crate) generation: u64,
    pub(crate) emission: usize,
    pub(crate) id: OverlayHitId,
    pub(crate) bounds: Rect,
    pub(crate) action: OverlayActionId,
    pub(crate) z_order: i32,
}
impl OverlayHitRegion {
    /// Construct one region in the same coordinates used for painting.
    pub fn new(id: OverlayHitId, bounds: Rect, action: OverlayActionId, z_order: i32) -> Self {
        Self {
            id,
            bounds,
            action,
            z_order,
            sticky: None,
            attachment: Default::default(),
            layer: None,
            generation: 0,
            emission: 0,
        }
    }
    /// Region identity.
    pub fn id(&self) -> OverlayHitId {
        self.id
    }
    /// Surface rectangle.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }
    /// Host action.
    pub fn action(&self) -> OverlayActionId {
        self.action
    }
    /// Registering layer, once the region has been frozen.
    pub fn layer(&self) -> Option<LayerHandle> {
        self.layer
    }
    /// Publication in which this action was offered.
    pub fn publication_generation(&self) -> u64 {
        self.generation
    }
    /// Higher values receive input first within the same layer.
    pub fn z_order(&self) -> i32 {
        self.z_order
    }
}
/// Work performed by the most recent preparation.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EditorFrameTelemetry {
    pub(crate) alignment_rounds: u64,
    pub(crate) visited_bands: usize,
    pub(crate) extent_visits: usize,
    pub(crate) migrated_bands: usize,
    pub(crate) reprojected_rows: usize,
    pub(crate) extent_rebuilds: u64,
    pub(crate) paragraph_hits: usize,
    pub(crate) paragraph_misses: usize,
    pub(crate) offscreen_measurements: usize,
    pub(crate) anchor_compensation_px: f64,
    pub(crate) layout_generation: u64,
}
impl EditorFrameTelemetry {
    /// Solver rounds recorded for this frame only.
    pub fn alignment_rounds(&self) -> u64 {
        self.alignment_rounds
    }
    /// Branch summaries and leaf records inspected while projecting row origins.
    pub fn extent_visits(&self) -> usize {
        self.extent_visits
    }
    /// Bands individually migrated by revision synchronization since the last frame.
    pub fn migrated_bands(&self) -> usize {
        self.migrated_bands
    }
    /// Projected stacks refreshed or shifted by revision synchronization.
    pub fn reprojected_rows(&self) -> usize {
        self.reprojected_rows
    }
    /// Individual band records inspected.
    pub fn visited_bands(&self) -> usize {
        self.visited_bands
    }
    /// Cumulative whole extent resets or remaps.
    pub fn extent_rebuilds(&self) -> u64 {
        self.extent_rebuilds
    }
    /// Resident paragraph hits.
    pub fn paragraph_hits(&self) -> usize {
        self.paragraph_hits
    }
    /// Paragraph shapes on misses.
    pub fn paragraph_misses(&self) -> usize {
        self.paragraph_misses
    }
    /// Deferred measurements completed.
    pub fn offscreen_measurements(&self) -> usize {
        self.offscreen_measurements
    }
    /// Scroll adjustment for anchor preservation.
    pub fn anchor_compensation_px(&self) -> f64 {
        self.anchor_compensation_px
    }
    /// Generation of the published layout.
    pub fn layout_generation(&self) -> u64 {
        self.layout_generation
    }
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
    pub(crate) inline_owner: Option<BlockOwnerId>,
    pub(crate) inline_label: Option<(u64, Range<usize>)>,
}
impl TransformRun {
    pub(crate) fn is_source(&self) -> bool {
        matches!(self.kind, TransformKind::Text | TransformKind::Tab)
    }
    /// Extension namespace owning this inlay run, if any.
    pub const fn inline_owner(&self) -> Option<BlockOwnerId> {
        self.inline_owner
    }
    /// Identity and display bytes of a named inlay label, excluding any trailing object.
    pub fn inline_label(&self) -> Option<(u64, Range<usize>)> {
        self.inline_label.clone()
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
    pub(crate) preedit_tabs: Vec<(usize, Range<usize>)>,
    pub(crate) preedit_origin: usize,
    pub(crate) preedit_edges: Vec<usize>,
    pub(crate) seam_clusters: Vec<(Range<usize>, Range<usize>)>,
    pub(crate) inline_box_owners: Vec<(Option<BlockOwnerId>, u64)>,
}
impl TransformMap {
    // The document sees one lossy splice. Inside the splice native services
    // also address the original (unexpanded) IME string.
    pub(crate) fn preedit_raw(&self, run: &TransformRun, p: usize) -> usize {
        let i = self.preedit_tabs.partition_point(|(_, t)| t.start < p);
        if i == 0 {
            p.saturating_sub(run.display.start)
        } else {
            let (raw, tab) = &self.preedit_tabs[i - 1];
            raw + 1 + p.saturating_sub(tab.end)
        }
    }
    pub(crate) fn preedit_display(&self, run: &TransformRun, raw: usize) -> usize {
        let i = self.preedit_tabs.partition_point(|(at, _)| *at < raw);
        let pos = if i == 0 {
            run.display.start + raw
        } else {
            let (at, tab) = &self.preedit_tabs[i - 1];
            tab.end + (raw - at - 1)
        };
        pos.min(run.display.end)
    }
    /// Pairs of committed source bytes and projected display ink for graphemes
    /// whose boundaries changed at a composition seam. Excludes the mark itself.
    pub fn seam_clusters(&self) -> &[(Range<usize>, Range<usize>)] {
        if self.protected {
            &[]
        } else {
            &self.seam_clusters
        }
    }
    /// Visit original preedit bytes and their full paragraph grapheme ink ranges.
    /// A tab is one cluster even when it occupies several display spaces.
    pub fn preedit_clusters(&self) -> impl Iterator<Item = (Range<usize>, Range<usize>)> + '_ {
        let display = self
            .runs
            .iter()
            .find(|r| r.kind == TransformKind::Preedit)
            .map_or(0..0, |r| r.display.clone());
        let mut tabs = self.preedit_tabs.iter().peekable();
        let mut raw = self.preedit_origin;
        let edges = if self.protected || display.is_empty() {
            &[][..]
        } else {
            &self.preedit_edges
        };
        edges.windows(2).map(move |pair| {
            let ink = pair[0]..pair[1];
            let start = raw;
            raw += if tabs.next_if(|(_, t)| *t == ink).is_some() {
                1
            } else {
                ink.end.min(display.end) - ink.start.max(display.start)
            };
            (start..raw, ink)
        })
    }
    // Expand ink only. The projected byte range and the commit target stay exact.
    pub(crate) fn preedit_ink(&self, mut range: Range<usize>) -> Range<usize> {
        let edges = &self.preedit_edges;
        let first = edges.partition_point(|&e| e <= range.start);
        let last = edges.partition_point(|&e| e < range.end);
        if first > 0 && first < edges.len() {
            range.start = edges[first - 1];
        }
        if last > 0 && last < edges.len() {
            range.end = edges[last];
        }
        range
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
            inline_owner: None,
            inline_label: None,
            display: from..end,
        });
    }
    /// Visits every inline box geometry in this paragraph, yielding each box's optional
    /// owning [`BlockOwnerId`], caller-supplied `inline_id` (or source byte default), and
    /// paragraph-local rectangle.
    pub fn inline_boxes(
        &self,
        paragraph: &ShapedParagraph,
        mut emit: impl FnMut(Option<BlockOwnerId>, u64, Rect),
    ) {
        paragraph.inline_boxes(|slot, rect| {
            if let Some(&(box_owner, id)) = self.inline_box_owners.get(slot as usize) {
                emit(box_owner, id, rect);
            }
        });
    }
    /// Visits only the inline box geometries belonging to `owner`, yielding each box's
    /// caller-supplied `inline_id` and paragraph-local rectangle.
    pub fn inline_boxes_for_owner(
        &self,
        owner: BlockOwnerId,
        paragraph: &ShapedParagraph,
        mut emit: impl FnMut(u64, Rect),
    ) {
        self.inline_boxes(paragraph, |box_owner, id, rect| {
            if box_owner == Some(owner) {
                emit(id, rect);
            }
        });
    }
    /// Map an absolute source range inside this paragraph to display bytes.
    pub fn interval(&self, r: Range<usize>) -> Range<usize> {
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
    pub mark_runs: Vec<fret_core::text::SemanticTextRun>,
    pub paint: Vec<ParagraphPaintSpan>,
    pub tokens: Vec<HighlightSpan>,
    pub origin: [f32; 2],
    pub fold: Option<FoldRange>,
    pub indent: usize,
    pub mode: LineWrapMode,
    pub visual_start: usize,
    // A sliced paragraph with explicit breaks shares the first and last rows
    // with different neighbors. Only its middle rows own the entire width.
    pub continuation: Option<SliceContinuation>,
    pub chunk: usize,
    epoch: u64,
    width: Option<f32>,
    used: u64,
}
pub(crate) struct SliceContinuation {
    pub first_left: f32,
    pub last_right: f32,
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
    pub(crate) fn caret_line(
        &self,
        byte: usize,
        affinity: VisualAffinity,
    ) -> Option<(Rect, usize)> {
        let caret = self.caret(byte, affinity)?;
        let lines = self.paragraph.visual_lines();
        let row = lines
            .partition_point(|l| l.y_range.end <= caret.y - self.origin[1] + caret.height * 0.5);
        Some((caret, row.min(lines.len().saturating_sub(1))))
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
    pub(crate) fn preedit_caret(&self, pre: &ActivePreedit, rope: &Rope) -> Option<Rect> {
        let run = self
            .map
            .runs
            .iter()
            .find(|r| r.kind == TransformKind::Preedit)?;
        let raw = pre.display_range(rope);
        let focus = if pre.reversed {
            pre.cursor_utf8.start
        } else {
            pre.cursor_utf8.end
        };
        let offset = self
            .map
            .preedit_display(run, focus.clamp(raw.start, raw.end) - raw.start);
        self.display_caret(offset, VisualAffinity::Downstream)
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
        let reshape = !compatible || slot.map.text != map.text || slot.metrics != *metrics;
        if reshape || slot.width != width || map.preedit_edges.is_empty() {
            slot.mark_runs.clear();
        }
        if reshape {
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
        if !map.preedit_edges.is_empty() && slot.mark_runs.is_empty() {
            // Private paragraphs suppress semantic export. Measure geometry in
            // scratch only on cache fill, never publish or paint that paragraph.
            let mut scratch = ShapedParagraph::default();
            let geometry = if private {
                let request = ParagraphShapeRequest::new(&map.text, style.clone())
                    .with_direction(fret_core::text::TextDirection::Auto)
                    .with_scale_factor(scale)
                    .with_metric_spans(metrics)
                    .with_max_width(width);
                cache.shape_paragraph(&request, &mut scratch);
                &scratch
            } else {
                &slot.paragraph
            };
            geometry.collect_semantic_runs([0.; 2], &mut slot.mark_runs);
        }
        slot.line = line;
        slot.chunk = chunk;
        slot.width = width;
        slot.map.protected = private;
        slot.map.text.clone_from(&map.text);
        slot.map.runs.clone_from(&map.runs);
        slot.map.preedit_origin = map.preedit_origin;
        slot.map.preedit_tabs.clone_from(&map.preedit_tabs);
        slot.map.preedit_edges.clone_from(&map.preedit_edges);
        slot.map.seam_clusters.clone_from(&map.seam_clusters);
        slot.map
            .inline_box_owners
            .clone_from(&map.inline_box_owners);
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
    /// Number of resolved text paint spans retained by visible paragraphs.
    pub fn paint_span_count(&self) -> usize {
        self.rows().map(|s| s.paint.len()).sum()
    }
    /// Active wrap contract of a resident line.
    pub fn wrap_mode(&self, line: usize) -> Option<LineWrapMode> {
        self.rows().find(|s| s.line == line).map(|s| s.mode)
    }
}
#[derive(Default)]
pub(crate) struct GutterRow {
    pub line: usize,
    pub bounds: Range<f32>,
    pub first: Rect,
    pub foldable: bool,
    pub collapsed: bool,
    pub diff: Option<GitDiffKind>,
    pub accent: Option<Color>,
}
// Validate once at the input boundary. Painting uses bytes, native projection uses UTF-16.
#[derive(Clone)]
pub(crate) struct ValidatedClause {
    pub clause: fret_core::text::PreeditClause,
    pub bytes: Range<usize>,
}
pub(crate) struct PreparedUnderline {
    pub rect: Rect,
    pub color: Color,
    pub style: TextDecorationStyle,
    pub thickness: f32,
}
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
    pub(crate) provider_scopes: Option<ScopeHeaderIndex>,
    pub(crate) top_occlusion: f32,
    pub(crate) sticky_hover: Option<crate::StickyScrollHit>,
    pub(crate) syntax: Option<SyntaxPassResult>,
    pub(crate) collapsed: Vec<FoldRange>,
    pub(crate) bands: Vec<PreparedBand>,
    pub(crate) heights: Vec<RowHeightBreakdown>,
    pub(crate) gutter: Vec<GutterRow>,
    pub(crate) line_numbers: std::collections::BTreeMap<usize, (u64, ShapedParagraph)>,
    pub(crate) hits: Vec<OverlayHitRegion>,
    pub(crate) telemetry: EditorFrameTelemetry,
    pub(crate) map: DisplayMap,
    pub(crate) regions: EditorLayoutRegions,
    pub(crate) scope: Option<FontScope>,
    pub(crate) scroll: (f64, f64),
    pub(crate) scroll_limits: (f64, f64),
    pub(crate) completion: crate::layers::CompletionMenu,
    pub(crate) scrollbars: [Option<Rect>; 2],
    pub(crate) pending: usize,
    pub(crate) measured: usize,
    pub(crate) theme: EditorTheme,
    pub(crate) rope: Rope,
    pub(crate) primary: SelectionRange,
    pub(crate) revision: u64,
    pub(crate) clauses: Vec<ValidatedClause>,
    pub(crate) preedit: Option<ActivePreedit>,
    pub(crate) projection: WindowedProjectionConfig,
    pub(crate) caret: Option<Rect>,
    pub(crate) mark: Option<Rect>,
    pub(crate) carets: Vec<(Rect, Color)>,
    pub(crate) fills: Vec<(Rect, HighlightBox)>,
    pub(crate) underlines: Vec<PreparedUnderline>,
    pub(crate) columns: Vec<Rect>,
    pub(crate) bars: Vec<(Rect, Color)>,
    pub(crate) overview: Vec<OverviewMarker>,
    pub(crate) owner_overview: OwnerOverview,
    pub(crate) minimap: MinimapMetrics,
    pub(crate) minimap_lines: Vec<usize>,
    pub(crate) active_line: usize,
    pub(crate) indent_step: f32,
    pub(crate) highlight_line: bool,
    pub(crate) numbers: bool,
    pub(crate) window: Range<usize>,
    pub(crate) protected: bool,
    pub(crate) prepared_privacy: Option<bool>,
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
    /// Syntax for this exact frozen document, withheld for protected surfaces.
    pub fn syntax_pass(&self) -> Option<&SyntaxPassResult> {
        self.syntax.as_ref().filter(|_| !self.protected)
    }
    /// Structural declarations for this publication.
    pub fn scope_headers(&self) -> Option<&ScopeHeaderIndex> {
        if self.protected {
            return None;
        }
        self.provider_scopes
            .as_ref()
            .filter(|s| s.rope_id() == self.rope.id())
            .or_else(|| self.syntax_pass().map(SyntaxPassResult::scope_headers))
    }
    /// True for collapsed headers and lines hidden by them.
    pub fn is_line_folded(&self, line: usize) -> bool {
        let i = self.collapsed.partition_point(|f| f.end_line < line);
        self.collapsed.get(i).is_some_and(|f| f.start_line <= line)
    }
    // Keep the logical selection intact. Hidden endpoints share the last visible
    // text stop on their outermost header, even when the fold includes EOF.
    pub(super) fn visible_endpoint(&self, byte: usize) -> usize {
        if self.collapsed.is_empty() {
            return byte;
        }
        let line = self.rope.byte_to_line(byte);
        let i = self.collapsed.partition_point(|f| f.end_line < line);
        self.collapsed
            .get(i)
            .filter(|f| f.start_line < line)
            .and_then(|f| self.rope.line_content_range(f.start_line))
            .map_or(byte, |r| r.end)
    }
    /// Projected text bounds, combining all resident chunks of a logical line.
    pub fn line_screen_y_range(&self, line: usize) -> Option<Range<f32>> {
        let i = self.heights.binary_search_by_key(&line, |r| r.line).ok()?;
        Some(self.gutter[i].bounds.clone())
    }
    /// Opaque foreground height at the top of the code viewport in logical pixels.
    pub fn top_occlusion_px(&self) -> f32 {
        self.top_occlusion
    }
    /// Code viewport excluding the frozen foreground stack.
    pub fn interactive_code_rect(&self) -> Rect {
        let mut r = self.regions.code_rect;
        let top = self.top_occlusion.clamp(0., r.height.max(0.));
        r.y += top;
        r.height = (r.height - top).max(0.);
        r
    }
    /// Visible band area below the pinned foreground stack.
    pub fn interactive_band_rect(&self, band: &PreparedBand) -> Option<Rect> {
        // Band edges are already viewport-clipped in f64. Preserve the exact
        // published height when the foreground doesn't cover the band.
        let rect = band.clipped_rect();
        let code = self.interactive_code_rect();
        if rect.y >= code.y && rect.width > 0. && rect.height > 0. {
            Some(rect)
        } else {
            rect.intersection(code)
        }
    }
    /// Resolve an anchor even when no text row intersects a tall reservation.
    pub fn top_scope_anchor_line(&self, y: f32) -> Option<usize> {
        let rect = self.regions.code_rect;
        if !(rect.y..rect.y + rect.height).contains(&y) {
            return None;
        }
        if let Some(b) = self
            .bands
            .iter()
            .find(|b| (b.rect.y..b.rect.y + b.rect.height).contains(&y))
        {
            return Some(match b.band.placement() {
                BlockPlacement::BeforeLine(line) | BlockPlacement::AfterLine(line) => line,
                BlockPlacement::DocumentStart => 0,
                BlockPlacement::DocumentEnd => self.rope.line_count() - 1,
            });
        }
        self.line_at_y(y)
    }
    /// First logical line intersecting the code viewport, excluding overscan.
    pub fn first_visible_line(&self) -> Option<usize> {
        self.line_at_y(self.regions.code_rect.y)
    }
    pub(crate) fn line_at_y(&self, y: f32) -> Option<usize> {
        let code = self.regions.code_rect;
        let i = self.gutter.partition_point(|r| r.bounds.end <= y);
        (self.gutter.get(i)?.bounds.start < code.y + code.height).then(|| self.heights[i].line)
    }
    pub(crate) fn gutter_at(&self, y: f32) -> Option<&GutterRow> {
        let i = self.gutter.partition_point(|r| r.bounds.end <= y);
        self.gutter.get(i).filter(|r| r.bounds.contains(&y))
    }
    pub(crate) fn gutter_drag_line(&self, raw_y: f32, y: f32) -> Option<usize> {
        // Beyond a settled scroll limit, the pointer has passed even the
        // document's edge bands. Inside the viewport those bands stay inert.
        let code = self.regions.code_rect;
        if raw_y < code.y && self.scroll.1 <= 0. {
            return Some(0);
        }
        if raw_y > code.y + code.height && self.scroll.1 >= self.scroll_limits.1 {
            return Some(
                self.rope
                    .byte_to_line(self.visible_endpoint(self.rope.len_bytes())),
            );
        }
        if let Some(row) = self.gutter_at(y) {
            return Some(row.line);
        }
        // Only extend an active selection into blank space at a document
        // edge. Reservations, including leading and trailing bands, stay inert.
        if self
            .bands
            .iter()
            .any(|b| (b.rect.y..b.rect.y + b.rect.height).contains(&y))
        {
            return None;
        }
        let first = self.gutter.first()?;
        if first.line == 0 && y < first.bounds.start {
            return Some(0);
        }
        let last = self.gutter.last()?;
        let eof = self.visible_endpoint(self.rope.len_bytes());
        (y >= last.bounds.end && last.line == self.rope.byte_to_line(eof)).then_some(last.line)
    }
    /// Current frozen paint palette.
    pub fn theme(&self) -> &EditorTheme {
        &self.theme
    }
    /// Visible reservations, in paint order.
    pub fn bands(&self) -> &[PreparedBand] {
        &self.bands
    }
    /// Projected lines, including overscan.
    pub fn row_heights(&self) -> &[RowHeightBreakdown] {
        &self.heights
    }
    /// Find one projected logical line.
    pub fn row_height(&self, line: usize) -> Option<&RowHeightBreakdown> {
        self.heights
            .binary_search_by_key(&line, |r| r.line)
            .ok()
            .map(|i| &self.heights[i])
    }
    /// Frozen hits in increasing Z order.
    pub fn overlay_hits(&self) -> &[OverlayHitRegion] {
        &self.hits
    }
    /// Cached ruler markers in document order.
    pub fn overview_markers(&self) -> &[OverviewMarker] {
        self.owner_overview.markers(&self.overview)
    }
    /// Deterministic frame counters.
    pub fn telemetry(&self) -> &EditorFrameTelemetry {
        &self.telemetry
    }
    /// Current geometry generation.
    pub fn layout_generation(&self) -> u64 {
        self.telemetry.layout_generation
    }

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
    /// Maximum logical offsets computed for this viewport.
    pub fn scroll_limits(&self) -> (f64, f64) {
        self.scroll_limits
    }
    /// Visible document line of the primary selection head or its fold header.
    pub fn active_line(&self) -> usize {
        self.active_line
    }
    /// Built-in selection, highlight and caret ink, including the active gutter row.
    /// Union the previous and current regions for selection-only changes.
    pub fn selection_damage(&self) -> DamageRegion {
        let mut damage = DamageRegion::EMPTY;
        let bounds = self.regions.surface_bounds;
        if self.regions.minimap_rect.width > 0. {
            damage.add(self.regions.minimap_rect);
        }
        if let Some(y) = self.line_screen_y_range(self.active_line) {
            damage.add(Rect::new(
                bounds.x,
                y.start,
                bounds.width - self.regions.minimap_rect.width,
                y.end - y.start,
            ));
        }
        for rect in self
            .fills
            .iter()
            .map(|(r, _)| r)
            .chain(self.carets.iter().map(|(r, _)| r))
        {
            damage.add(*rect);
        }
        damage.clip_to_bounds(bounds)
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
    /// Visit resident geometry for UTF-8 bytes relative to the active preedit.
    /// An empty range emits the caret. No native text window is materialized.
    pub fn preedit_rects(&self, range: Range<usize>, mut emit: impl FnMut(Rect)) {
        let Some(pre) = &self.preedit else { return };
        if self.protected || pre.text.get(range.clone()).is_none() {
            return;
        }
        if range.is_empty()
            && let Some((byte, affinity)) = pre.adjacent_stop_at(&self.rope, range.start)
        {
            if let Some(r) = self.byte_rect(byte, affinity) {
                emit(r);
            }
            return;
        }
        let raw = pre.display_range(&self.rope);
        for s in self.map.rows() {
            let Some(run) = s.map.runs.iter().find(|r| r.kind == TransformKind::Preedit) else {
                continue;
            };
            let display = |at: usize| {
                s.map
                    .preedit_display(run, at.clamp(raw.start, raw.end) - raw.start)
            };
            let start = display(range.start);
            if range.is_empty() {
                if let Some(r) = s.display_caret(start, VisualAffinity::Downstream) {
                    emit(r);
                }
            } else {
                let ink = s.map.preedit_ink(start..display(range.end));
                s.paragraph
                    .selection_rects(ink, |r| emit(r.translated(s.origin)));
            }
        }
    }
    /// Visible selection fragments, preserving disjoint bidi rectangles.
    pub fn selection_rects(&self, range: Range<usize>, mut emit: impl FnMut(Rect)) {
        for s in self.map.rows() {
            let r = s.map.interval(range.clone());
            if !r.is_empty() {
                s.paragraph
                    .selection_rects(s.map.preedit_ink(r), |r| emit(r.translated(s.origin)));
            }
        }
    }
    /// Caret for a resident document byte.
    pub fn byte_rect(&self, byte: usize, affinity: VisualAffinity) -> Option<Rect> {
        resolve_seam(self.map.rows(), byte, affinity, |s| s.source.clone())?.caret(byte, affinity)
    }
    pub(crate) fn nearest(&self, pos: [f32; 2]) -> Option<&ParagraphSlot> {
        let line = self.gutter_at(pos[1]).map(|row| row.line);
        self.map
            .rows()
            .filter(|s| line.is_none_or(|l| s.line == l))
            .min_by(|a, b| {
                let distance = |s: &ParagraphSlot| {
                    let [x, y] = s.origin;
                    let (mut left, mut right) = (x, x + s.paragraph.width());
                    if let Some(edges) = &s.continuation {
                        let lines = s.paragraph.visual_lines();
                        if lines.first().is_some_and(|l| pos[1] < y + l.y_range.end) {
                            left += edges.first_left;
                        } else if lines.last().is_some_and(|l| pos[1] >= y + l.y_range.start) {
                            right = x + edges.last_right;
                        }
                    }
                    let dx = (pos[0] - pos[0].clamp(left, right.max(left))).abs();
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
