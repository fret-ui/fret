mod carets;
pub use carets::CaretPlacement;
mod entries;
mod fallback;
mod features;
mod measured;
mod numeric;
mod overlay_paint;
mod prompts;
mod run_paint;
mod short;
pub use fallback::CjkLocale;

use std::{
    borrow::Cow,
    collections::hash_map::RandomState,
    fmt,
    hash::{BuildHasher, Hash, Hasher},
    ops::Range,
    sync::{Arc, Weak},
};

use entries::Entries;
use fallback::FontRange;
use fret_render::{
    DrawCmd, DrawList, FontInstanceKey, FontResolver, FontScope, FontSource, GlyphKey, PixelSnap,
    PositionedGlyph, Rect,
};
use icu_properties::{CodePointMapData, props::Script};
use measured::{MeasureInput, MeasuredEntry, SingleLineFit};
use numeric::{NumericLine, NumericProfiles};
use parley::fontique::{Collection, Synthesis};
use parley::layout::GlyphRun;
use parley::setting::Tag;
use parley::style::BaselineShift;
use parley::{
    BaseDirection, BoundingBox, Cluster, ContentWidths, FontContext, FontVariation, FontVariations,
    FontWidth, LayoutContext, PositionedLayoutItem, RangedBuilder, Run, StyleProperty,
    TextWrapMode,
};
use prompts::{KeycapLabel, paint_inline_prompts};
use run_paint::{GlyphPaint, GlyphRunPaint, PaintSpans};
use rustc_hash::{FxHashMap, FxHasher};
use short::ShortLayouts;
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use unicode_segmentation::UnicodeSegmentation;

use super::{
    Alignment, Blob, Brush, DictionaryProvider, FirstLine, FontData, FontDatabase,
    FontFeatureSettings, FontRegistrationError, FontSet, FontSetId, FontSnapshot, FontStyle,
    FontVariationSettings, LineHeight, RegisteredFontFace, ResolvedTextStyle, RichSpan,
    RichSpanHit, RichText, RichToken, SemanticTextRun, TextBlock, TextBoxTrim, TextContent,
    TextDecorationLine, TextDirection, TextLayout, TextModifierUnit, TextOverflow,
    TextPresentation, TextStyle, TextVerticalAlign, VisibleCharsMode,
    bidi::BidiMap,
    font_db::{copy_blob, single_face},
    geometry::{DisplayMap, EditGeometry, MaskMap, PreparedTextGeometry},
    logical_rect, positive_or,
    rich::LayoutSpan,
    semantics::shape_runs,
    typography::{
        VisualGroup, display_lines, line_advance, line_count, needs_ellipsis, visual_groups,
    },
    whitespace::WhiteSpaceMap,
};
use crate::{
    NodeId, RemovalCursor, TreeId, UiTree,
    layout::{AvailableSpace, DEFAULT_ROOT_FONT_SIZE, Length},
    tree::{accessors, records},
};

// A missing width is unbounded. A missing cache key means no lines or glyphs were built.
type WidthKey = Option<u32>;

// Physical pixels. Allow for f32 round trips through logical layout, including
// adding and subtracting padding and borders. Keep the actual cache key exact.
const LAYOUT_WIDTH_FLOAT_TOLERANCE: f32 = 1e-3;

pub(super) fn logical_measure_width(physical: f32, scale: f32) -> f32 {
    let logical = physical / scale;
    if logical.is_finite() && scale.is_finite() && scale > 0.0 && logical * scale < physical {
        logical.next_up()
    } else {
        logical
    }
}

pub(super) fn break_text_lines(layout: &mut TextLayout, width: WidthKey) {
    let Some(width) = width.map(f32::from_bits) else {
        layout.break_all_lines(None);
        return;
    };
    // Parley otherwise uses the break limit for alignment too. Keep the exact
    // line box for centered and RTL text, even when the last cluster barely fits.
    let mut lines = layout.break_lines();
    lines.state_mut().set_layout_max_advance(width);
    let limit = if width > 0.0 {
        width + LAYOUT_WIDTH_FLOAT_TOLERANCE
    } else {
        width
    };
    lines.state_mut().set_line_max_advance(limit);
    while lines.break_next().is_some() {
        lines.set_prior_line_width(width);
    }
    lines.finish();
}

fn monotone_advances(layout: &TextLayout) -> bool {
    layout
        .lines()
        .flat_map(|line| line.runs())
        .flat_map(|run| run.clusters())
        .all(|cluster| {
            cluster.advance() >= 0.0 && cluster.glyphs().all(|glyph| glyph.advance >= 0.0)
        })
}

fn canonical_width(layout: &TextLayout, style: ResolvedTextStyle<'_>) -> Option<f32> {
    (layout.len() == 1
        && !layout.is_rtl()
        && style.alignment == Alignment::Start
        && layout.full_width().is_finite()
        && monotone_advances(layout))
    .then(|| layout.full_width())
}

type LayoutKey = (TreeId, NodeId);
const _: () = assert!(size_of::<LayoutKey>() == 16);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShapePurpose {
    Display,
    Edit,
    Placeholder,
}

#[derive(Clone, Copy)]
struct PrepareUse {
    // None defers the lookup until after the node-local fast path.
    home: Option<Option<usize>>,
    shared: bool,
    numeric_width: Option<AvailableSpace>,
}

const DEFAULT_LAYOUT_BUDGET: usize = 8 * 1024 * 1024;
const MAX_PLACEHOLDER_BUDGET: usize = 256 * 1024;
const MEASURE_SCRATCH_BUDGET: usize = 32 * 1024;
const ELLIPSIS: &str = "…";

pub(super) fn positioned_glyph(
    glyph: parley::layout::Glyph,
    font_id: u32,
    size_px_q4: u16,
    [dx, dy]: [f32; 2],
    scale: f32,
) -> PositionedGlyph {
    PositionedGlyph {
        key: GlyphKey {
            font_id,
            glyph_id: u16::try_from(glyph.id).unwrap_or(0),
            size_px_q4,
        },
        x: (glyph.x + dx) / scale,
        y: (glyph.y + dy) / scale,
    }
}

fn is_single_line_ellipsis(style: ResolvedTextStyle<'_>) -> bool {
    style.text_overflow.is_ellipsis() && style.max_lines.is_some_and(|lines| lines.get() == 1)
}

fn display_shaping_style(
    mut style: ResolvedTextStyle<'_>,
    preserve_full: bool,
) -> ResolvedTextStyle<'_> {
    if !preserve_full && is_single_line_ellipsis(style) {
        style.wrap = false;
    }
    style
}
pub(super) fn skrifa_coords(coords: &[i16]) -> SmallVec<[NormalizedCoord; 8]> {
    coords
        .iter()
        .copied()
        .map(NormalizedCoord::from_bits)
        .collect()
}

fn shaping_variations(
    variations: &FontVariationSettings,
    size: f32,
) -> SmallVec<[FontVariation; 4]> {
    let mut settings: SmallVec<[_; 4]> = variations
        .iter()
        .filter(|(_, value)| value.is_finite())
        .map(|(tag, value)| FontVariation::new(Tag::new(tag), *value))
        .collect();
    // Font normalization ignores unknown axes and clamps to the face's design space.
    if size.is_finite() && size > 0.0 && !variations.iter().any(|(tag, _)| tag == b"opsz") {
        settings.push(FontVariation::new(Tag::new(b"opsz"), size));
    }
    settings
}

fn cap_height_ratio(font: &FontRef<'_>, coords: LocationRef<'_>) -> Option<f32> {
    let height = font.metrics(Size::new(1.0), coords).cap_height?;
    (height.is_finite() && height > 0.0).then_some(height)
}

const FALLBACK_CAP_HEIGHT_RATIO: f32 = 0.7;
pub(super) fn color_face(data: &Blob<u8>, index: u32) -> bool {
    FontRef::from_index(data.as_ref(), index).is_ok_and(|font| fallback::color_font(&font))
}

/// Identity and placement of a cached semantic text layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SemanticRunStamp {
    revision: u64,
    origin: Rect,
    vertical: Option<[f32; 2]>,
}

records! {
    #[derive(Clone)]
    /// Font face and instance selected by Parley for a [`GlyphKey`].
    pub struct GlyphFont {
        /// Font data and face index for the rasterizer.
        pub face: FontData,
        /// OpenType normalized variation coordinates in signed F2DOT14 representation.
        pub normalized_coords: Vec<i16>,
        /// Synthetic emboldening and slant requested by font selection.
        pub synthesis: Synthesis,
        /// Typographic cap height in ems for the selected face and variation instance.
        pub cap_height_ratio: f32,
        instance_key: FontInstanceKey,
    }
    #[derive(Default)]
    struct CachedTextLayout {
        run_revision:u64, font_rev: Option<u64>, text: String,
        private_fingerprint: Option<(usize, u64, u64)>, style: TextStyle, layout: Arc<TextLayout>,
        numeric: Option<NumericLine>, canonical_width: Option<f32>,
        presentation: TextPresentation, map: Option<Arc<DisplayMap>>, line_x: [f32; 2],
        explicit_isolates: bool,
        rich: Option<Arc<RichText>>, runs: Vec<GlyphRunPaint>, ellipsis: Option<Arc<TextLayout>>,
        paint_spans: PaintSpans, paint_spans_valid: bool,
        content_widths: Option<ContentWidths>,
        intrinsic_sizes: [Option<MeasuredText>; 2], line_width: Option<WidthKey>, cap_trim: Option<CapTrim>,
        editor_line: Option<EditorLine>,
        glyph_key: Option<(WidthKey, bool)>, glyphs: Vec<PositionedGlyph>,
        reveal_groups: Vec<RevealGroup>, has_reveal_groups: bool,
        modifier_unit: Option<TextModifierUnit>,
        overlay_map: Option<Box<overlay_paint::OverlayGlyphMap>>,
        overlay_map_valid: bool,
        probe: Option<ProbeLayout>, layout_bytes: usize,
        home: Option<u16>, shareable: bool, changing_misses: u8, same_lines: Option<measured::SameLines>,
    }
}

#[derive(Debug)]
struct ProbeLayout {
    layout: Arc<TextLayout>,
    width: WidthKey,
    cap_trim: Option<CapTrim>,
}

fn display_map(
    text: &str,
    style: ResolvedTextStyle<'_>,
    ranges: &[Range<usize>],
    mut retained: Option<Arc<DisplayMap>>,
) -> Option<Arc<DisplayMap>> {
    let mut fresh = WhiteSpaceMap::default();
    let (spaces, retained_isolates) = match retained.as_mut().and_then(Arc::get_mut) {
        Some(DisplayMap::Collapsed { spaces, isolates }) => (spaces, Some(isolates)),
        _ => (&mut fresh, None),
    };
    if !spaces.collapse(text, style.white_space) {
        return BidiMap::for_text(text, style.direction, ranges)
            .map(|map| Arc::new(DisplayMap::Isolates(map)));
    }
    let ranges = ranges
        .iter()
        .map(|range| spaces.display_byte(range.start)..spaces.display_byte(range.end))
        .filter(|range| !range.is_empty())
        .collect::<SmallVec<[_; 4]>>();
    let isolates = BidiMap::for_text(spaces.text(), style.direction, &ranges);
    if let Some(slot) = retained_isolates {
        *slot = isolates;
        retained
    } else {
        Some(Arc::new(DisplayMap::Collapsed {
            spaces: fresh,
            isolates,
        }))
    }
}

#[derive(Debug)]
struct RevealGroup {
    glyphs: Range<usize>,
    source_start: usize,
    source_end: usize,
    line_index: usize,
    x: Range<f32>,
    modifier_position: f32,
}

impl CachedTextLayout {
    accessors! {
        fn matches(
            &self,
            text: &str,
            private_fingerprint: Option<(usize, u64, u64)>,
            style: ResolvedTextStyle<'_>,
            scale: f32,
            font_rev: u64,
        ) -> bool =
            self.font_rev == Some(font_rev) && self.scale() == scale
                && self.style.font_size == Length::Px(style.font_size)
                && self.style.resolved(style.font_size) == style
                && self.matches_source(text, private_fingerprint);
        fn width_key(&self, width: Option<f32>, scale: f32) -> WidthKey = {
            let depends_on_width = self.numeric.is_none()
                && (self.style().wraps() || self.style.alignment != Alignment::Start
                    || self.layout.is_rtl() || self.style.text_overflow.is_ellipsis());
            if let Some(width) = width && self.same_lines.is_some_and(|range| range.fits(width * scale)) {
                return self.line_width.flatten();
            }
            width.map(|width| width * scale).filter(|&width| depends_on_width && width.is_finite()
                && self.canonical_width.is_none_or(|canonical| width + LAYOUT_WIDTH_FLOAT_TOLERANCE < canonical))
                .map(|width| width.max(0.0).to_bits())
        };
    }

    fn scale(&self) -> f32 {
        self.numeric
            .map_or_else(|| self.layout.scale(), |line| line.scale)
    }

    fn height(&self) -> f32 {
        self.numeric.map_or_else(
            || self.layout.height() / self.layout.scale(),
            |line| line.height,
        )
    }

    fn style(&self) -> ResolvedTextStyle<'_> {
        let Length::Px(size) = self.style.font_size else {
            unreachable!("cached font size is resolved")
        };
        self.style.resolved(size)
    }

    fn set_line_width(&mut self, width: WidthKey, cap_trim: Option<CapTrim>) {
        let scale = self.layout.scale();
        let mut widths = self.layout.lines().map(|line| {
            let metrics = line.metrics();
            let left = metrics.inline_min_coord + metrics.offset;
            [left / scale, (left + metrics.advance) / scale]
        });
        self.line_x = widths.next().map_or([0.0; 2], |first| {
            widths.fold(first, |[lo, hi], [left, right]| {
                [lo.min(left), hi.max(right)]
            })
        });
        self.run_revision = crate::tree::next_identity();
        self.same_lines = if self.shareable {
            measured::SameLines::new(&self.layout, width, self.style())
        } else {
            None
        };
        self.line_width = Some(width);
        self.cap_trim = cap_trim;
    }

    fn edit_geometry(&self, content: Rect) -> EditGeometry {
        EditGeometry {
            layout: Arc::clone(&self.layout),
            size: [content.width, content.height],
            font_size: self.style().font_size,
            map: self.map.clone(),
            text_x: [self.line_x[0].min(0.0), self.line_x[1].max(0.0)],
            block: self.block(true),
            single_line: self.presentation.single_line,
            editor_vertical: self
                .editor_line(&self.layout)
                .map(|line| line.edit_vertical(self.layout.scale())),
        }
    }

    fn editor_line(&self, layout: &TextLayout) -> Option<EditorLine> {
        self.editor_line.filter(|_| layout.len() == 1)
    }

    fn needs_ellipsis(&self, width: WidthKey) -> bool {
        let count = line_count(&self.layout, self.style.max_lines);
        self.layout
            .lines()
            .take(count)
            .enumerate()
            .any(|(index, line)| {
                needs_ellipsis(&self.layout, line, index, count, width.map(f32::from_bits))
            })
    }

    // Editable inputs retain full lines for editing. Read-only selectable labels
    // also retain full multi-line layout when not ellipsized (unless explicit
    // cap trim makes the expanded scissor unreliable), while ellipsized selectable
    // labels (`truncate: true` / `truncate: .middle`) honor display ellipsis
    // without losing full-text selection/copy.
    fn preserve_lines(&self, has_edit: bool, editable: bool) -> bool {
        has_edit
            && (editable
                || (!self.style.text_overflow.is_ellipsis()
                    && (self.style.max_lines.is_none()
                        || !matches!(
                            self.style.text_box_trim,
                            TextBoxTrim::CapAlphabetic | TextBoxTrim::CapBaseline
                        ))))
    }

    fn block(&self, editing: bool) -> TextBlock {
        if let Some(line) = self.numeric {
            return line
                .measured
                .first_line
                .map_or_else(TextBlock::default, |first| first.block);
        }
        if let Some(line) = self.editor_line(&self.layout) {
            return line.block;
        }
        let limit = self.style.max_lines.filter(|_| !editing);
        text_block(&self.layout, line_count(&self.layout, limit), self.cap_trim)
    }

    fn gradient_bounds(&self, style: ResolvedTextStyle<'_>, editing: bool) -> Rect {
        if style.gradient.is_none() {
            return Rect::default();
        }
        let block = self.block(editing);
        let [left, right] = self.line_x;
        Rect::new(left, block.top_trim, right - left, block.height)
    }

    fn origin(
        &self,
        align: TextVerticalAlign,
        content: Rect,
        scroll: [f32; 2],
        snap: Option<PixelSnap>,
        editing: bool,
    ) -> [f32; 2] {
        let block = if align == TextVerticalAlign::Top
            && self.cap_trim.is_none()
            && self.editor_line(&self.layout).is_none()
        {
            TextBlock::default()
        } else {
            self.block(editing)
        };
        let clamp_center = editing && !self.presentation.single_line;
        align.origin(content, scroll, snap, block, clamp_center)
    }

    // Trim changes the measured line box. Restore only the omitted vertical metrics
    // for the leaf's own scissor, keeping its horizontal edges and ancestor clips.
    fn restore_trimmed_ink(
        &self,
        clip: &mut fret_render::ClipBox,
        content: Rect,
        origin_y: f32,
        editable: bool,
        snap: Option<PixelSnap>,
    ) {
        let Some(trim) = self.cap_trim else { return };
        // Editability is deliberately absent from the shared shaping key.
        if editable {
            return;
        }
        let scale = self.scale();
        let block = self.block(false);
        if block.height > content.height + 0.5 / scale {
            return;
        }
        let (height, top, bottom) = if let Some(line) = self.numeric {
            (line.height, 0.0, line.height)
        } else {
            // Match display_lines: omitted lines must contribute neither ink nor leading.
            let count = line_count(&self.layout, self.style.max_lines);
            let (Some(first), Some(last)) = (
                self.layout.get(0),
                count.checked_sub(1).and_then(|i| self.layout.get(i)),
            ) else {
                return;
            };
            let height = untrimmed_height(&self.layout, count) / scale;
            (
                height,
                (first.metrics().content_block_min_coord / scale).min(0.0),
                (last.metrics().content_block_max_coord / scale).max(height),
            )
        };
        if block.height >= height {
            return;
        }
        let padding = clip.resolve(snap).bounds;
        let above = (padding.y - (origin_y + top)).max(0.0);
        let below = if trim.trim_descent {
            (origin_y + bottom - (padding.y + padding.height)).max(0.0)
        } else {
            0.0
        };
        if above > 0.0 || below > 0.0 {
            let outer = snap.map_or(clip.bounds, |snap| snap.rect(clip.bounds));
            clip.bounds.y = outer.y - above;
            clip.bounds.height = outer.height + above + below;
        }
    }

    fn local_origin(&self, tree: &UiTree, id: NodeId, content: Rect) -> [f32; 2] {
        let edit = tree.text_edit(id);
        let scroll = edit
            .zip(tree.text_selection_surface(id))
            .map_or([0.0; 2], |(edit, root)| {
                edit.project_scroll(
                    &self.edit_geometry(content),
                    tree.is_text_selection_visible(root, id),
                )
            });
        let align = tree.text_alignment(id, edit, tree.authored_semantics(id));
        self.origin(align, content, scroll, tree.text_snap(id), edit.is_some())
    }

    fn projected_origin(&self, tree: &UiTree, id: NodeId, content: Rect) -> [f32; 2] {
        let edit = tree.text_edit(id);
        let sample = tree.text_projection(id);
        let visible = sample.map_or(content, |sample| tree.content_in_box(id, sample.outer));
        let scroll = edit
            .zip(tree.text_selection_surface(id))
            .map_or([0.0; 2], |(edit, root)| {
                edit.project_scroll(
                    &self.edit_geometry(visible),
                    tree.is_text_selection_visible(root, id),
                )
            });
        let align = tree.text_alignment(id, edit, tree.authored_semantics(id));
        tree.presented_text_origin(id, sample, visible, |bounds, snap| {
            self.origin(align, bounds, scroll, snap, edit.is_some())
        })
    }

    fn matches_source(&self, text: &str, private_fingerprint: Option<(usize, u64, u64)>) -> bool {
        match (self.presentation.mask, self.map.as_deref()) {
            (Some(mask), Some(DisplayMap::Mask(map))) => {
                map.matches(text, mask, self.presentation.single_line)
            }
            (Some(_), _) => false,
            (None, _) if self.presentation.revealed => {
                self.private_fingerprint.is_some()
                    && self.private_fingerprint == private_fingerprint
            }
            (None, _) => self.text == text,
        }
    }

    fn inline_rects(
        &self,
        editing: bool,
        reveal: Option<usize>,
    ) -> impl Iterator<Item = (u64, Rect)> + '_ {
        let scale = self.layout.scale();
        let limit = self.style.max_lines.filter(|_| !editing);
        let marker = self
            .ellipsis
            .as_deref()
            .filter(|_| !editing)
            .map(TextLayout::width);
        let width = self.line_width.flatten().map(f32::from_bits);
        display_lines(
            &self.layout,
            (&self.text, self.map.as_deref()),
            limit,
            width,
            marker,
            self.style.text_overflow,
        )
        .flat_map(move |(line, cut)| {
            line.items().filter_map(move |item| {
                let PositionedLayoutItem::InlineBox(slot) = item else {
                    return None;
                };
                let authored = self.rich.as_ref()?.inline_boxes.get(slot.id as usize)?;
                if reveal.is_some_and(|limit| authored.index >= limit) {
                    return None;
                }
                let x = cut.as_ref().map_or(Some(slot.x), |cut| cut.box_x(&slot))?;
                Some((
                    authored.id,
                    Rect::new(
                        x / scale,
                        slot.y / scale,
                        slot.width / scale,
                        slot.height / scale,
                    ),
                ))
            })
        })
    }

    fn estimated_bytes(&self) -> usize {
        let rich = self.rich.as_ref().map_or(0, |rich| {
            size_of::<RichText>()
                + rich.text.len()
                + rich.spans.capacity() * size_of::<super::TextSpan>()
                + rich.inline_boxes.capacity() * size_of::<super::InlineBox>()
                + rich
                    .spans
                    .iter()
                    .map(|span| {
                        span.font_features.as_ref().map_or(0, spilled_bytes)
                            + span.font_variations.as_ref().map_or(0, spilled_bytes)
                            + span.lang.as_ref().map_or(0, SmolStr::len)
                    })
                    .sum::<usize>()
        });
        self.layout_bytes
            .saturating_mul(1 + usize::from(self.probe.is_some()))
            .saturating_add(
                self.text.capacity()
                    + self.glyphs.capacity() * size_of::<PositionedGlyph>()
                    + self.runs.capacity() * size_of::<GlyphRunPaint>()
                    + self.paint_spans.allocated_bytes()
                    + self.reveal_groups.capacity() * size_of::<RevealGroup>()
                    + self
                        .overlay_map
                        .as_ref()
                        .map_or(0, |map| map.estimated_bytes())
                    + self.style.font_family.len()
                    + self.style.locale.as_ref().map_or(0, SmolStr::len)
                    + spilled_bytes(&self.style.font_features)
                    + spilled_bytes(&self.style.font_variations)
                    + rich
                    + self.map.as_ref().map_or(0, |map| map.estimated_bytes()),
            )
            .saturating_add(self.ellipsis.as_deref().map_or(0, layout_bytes))
    }
}

fn spilled_bytes<A: smallvec::Array>(values: &SmallVec<A>) -> usize {
    usize::from(values.spilled()) * values.capacity() * size_of::<A::Item>()
}

// A ranged property can introduce two boundaries. Leave room for the first run
// and Parley's separate default style at index zero.
const MAX_STYLE_PUSHES: usize = (u16::MAX as usize - 1) / 2;

struct StyleBudget(usize);

impl StyleBudget {
    fn push<'a>(
        &mut self,
        builder: &mut RangedBuilder<'_, Brush>,
        property: impl Into<StyleProperty<'a, Brush>>,
        range: Range<usize>,
    ) {
        if !range.is_empty()
            && let Some(left) = self.0.checked_sub(1)
        {
            self.0 = left;
            builder.push(property, range);
        }
    }
}

/// Charges for Parley's private shape and line buffers from their source size.
fn layout_bytes(layout: &TextLayout) -> usize {
    (size_of::<TextLayout>() + 2 * size_of::<usize>())
        .saturating_add(layout.text_len().saturating_mul(256))
        .saturating_add(layout.styles().len().saturating_mul(256))
        .saturating_add(layout.inline_boxes().len().saturating_mul(256))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct CapTrim {
    height: f32,
    trim_descent: bool,
}

#[derive(Debug, Clone, Copy)]
struct EditorLine {
    baseline: f32,
    line_bottom: f32,
    untrimmed_height: f32,
    block: TextBlock,
    content_vertical: [f32; 2],
}

impl EditorLine {
    fn edit_vertical(self, scale: f32) -> [f32; 2] {
        [
            self.content_vertical[0].min(0.0) / scale,
            self.content_vertical[1].max(self.line_bottom) / scale,
        ]
    }
}

fn untrimmed_height(layout: &TextLayout, count: usize) -> f32 {
    if count == layout.len() {
        layout.height()
    } else {
        count
            .checked_sub(1)
            .and_then(|index| layout.get(index))
            .map_or(0.0, |line| line.metrics().block_max_coord)
    }
}

fn text_block(layout: &TextLayout, count: usize, trim: Option<CapTrim>) -> TextBlock {
    let last = || count.checked_sub(1).and_then(|index| layout.get(index));
    let untrimmed = untrimmed_height(layout, count);
    let scale = layout.scale();
    let mut block = TextBlock {
        height: untrimmed / scale,
        top_trim: 0.0,
    };
    if let Some(trim) = trim
        && let (Some(first), Some(last)) = (layout.get(0), last())
    {
        let top = (first.metrics().baseline - trim.height).max(0.0);
        let bottom = if trim.trim_descent {
            (untrimmed - last.metrics().baseline).max(0.0)
        } else {
            0.0
        };
        let height = (untrimmed - top - bottom) / scale;
        if height.is_finite() && height > 0.0 && height <= block.height {
            block.height = height;
            block.top_trim = top / scale;
        }
    }
    block
}

#[derive(Clone, Copy, Debug)]
struct MeasuredText {
    lines: usize,
    size: (f32, f32),
    first_line: Option<FirstLine>,
}

impl MeasuredText {
    fn new(
        layout: &TextLayout,
        width: f32,
        count: usize,
        trim: Option<CapTrim>,
        editor_line: Option<EditorLine>,
    ) -> Self {
        let scale = layout.scale();
        if let Some(line) = editor_line.filter(|_| layout.len() == 1) {
            return Self {
                lines: 1,
                size: (logical_measure_width(width, scale), line.block.height),
                first_line: Some(FirstLine {
                    baseline: line.baseline / scale,
                    block: line.block,
                }),
            };
        }
        let block = text_block(layout, count, trim);
        Self {
            lines: count,
            size: (logical_measure_width(width, scale), block.height),
            first_line: layout.get(0).map(|line| FirstLine {
                baseline: line.metrics().baseline / scale,
                block,
            }),
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct FontStyleKey<'a> {
    family: Cow<'a, SmolStr>,
    locale: Option<Cow<'a, SmolStr>>,
    size: u32,
    scale: u32,
    weight: u32,
    font_style: (u8, Option<u32>),
    font_width: u32,
    line_height: (u8, u32),
    letter_spacing: u32,
    word_spacing: u32,
    tabular_nums: bool,
    features: Cow<'a, FontFeatureSettings>,
    variations: VariationKey<'a>,
    decoration: (
        TextDecorationLine,
        Option<[u32; 4]>,
        Option<u32>,
        Option<u32>,
    ),
    direction: TextDirection,
}

struct VariationKey<'a>(Cow<'a, FontVariationSettings>);

impl VariationKey<'_> {
    fn bits(&self) -> impl ExactSizeIterator<Item = ([u8; 4], u32)> + '_ {
        self.0
            .iter()
            .map(|&(tag, value)| (tag, canonical_float_bits(value)))
    }
}

impl PartialEq for VariationKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.bits().eq(other.bits())
    }
}

impl Eq for VariationKey<'_> {}

impl Hash for VariationKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let bits = self.bits();
        bits.len().hash(state);
        for value in bits {
            value.hash(state);
        }
    }
}

impl<'a> FontStyleKey<'a> {
    fn borrowed(style: ResolvedTextStyle<'a>, scale: f32) -> Self {
        Self {
            family: Cow::Borrowed(style.font_family),
            locale: style.locale.map(Cow::Borrowed),
            size: canonical_float_bits(style.font_size),
            scale: canonical_float_bits(scale),
            weight: canonical_float_bits(style.font_weight.value()),
            font_style: match style.font_style {
                FontStyle::Normal => (0, None),
                FontStyle::Italic => (1, None),
                FontStyle::Oblique(angle) => (2, angle.map(canonical_float_bits)),
            },
            font_width: canonical_float_bits(style.font_width),
            line_height: match style.line_height {
                LineHeight::MetricsRelative(value) => (0, canonical_float_bits(value)),
                LineHeight::FontSizeRelative(value) => (1, canonical_float_bits(value)),
                LineHeight::Absolute(value) => (2, canonical_float_bits(value)),
            },
            letter_spacing: canonical_float_bits(style.letter_spacing),
            word_spacing: canonical_float_bits(style.word_spacing),
            tabular_nums: style.tabular_nums,
            features: Cow::Borrowed(style.font_features),
            variations: VariationKey(Cow::Borrowed(style.font_variations)),
            decoration: (
                style.decoration.line,
                style
                    .decoration
                    .color
                    .map(|color| color.to_array().map(canonical_float_bits)),
                style.decoration.thickness.map(canonical_float_bits),
                style.decoration.offset.map(canonical_float_bits),
            ),
            direction: style.direction,
        }
    }

    fn into_owned(self) -> FontStyleKey<'static> {
        FontStyleKey {
            family: Cow::Owned(self.family.into_owned()),
            locale: self.locale.map(|locale| Cow::Owned(locale.into_owned())),
            features: Cow::Owned(self.features.into_owned()),
            variations: VariationKey(Cow::Owned(self.variations.0.into_owned())),
            ..self
        }
    }
}

fn hash_resolved_style(style: ResolvedTextStyle<'_>, scale: f32, state: &mut impl Hasher) {
    let key = FontStyleKey::borrowed(style, scale);
    let word = |a: u32, b: u32| u64::from(a) | (u64::from(b) << 32);
    state.write_u64(word(key.size, key.scale));
    state.write_u64(word(key.weight, key.font_width));
    state.write_u64(word(key.letter_spacing, key.word_spacing));
    state.write_u64(word(
        key.line_height.1,
        key.font_style.1.unwrap_or_default(),
    ));
    state.write_u64(u64::from_le_bytes([
        style.white_space as u8,
        style.alignment as u8,
        style.overflow_wrap as u8,
        style.word_break as u8,
        style.text_overflow as u8,
        style.text_box_trim as u8,
        style.direction as u8,
        style.wrap as u8,
    ]));
    state.write_u64(word(
        style.max_lines.map_or(0, |n| n.get()),
        u32::from_le_bytes([
            key.font_style.0,
            key.line_height.0,
            key.tabular_nums as u8,
            key.font_style.1.is_some() as u8,
        ]),
    ));
    key.family.hash(state);
    key.locale.hash(state);
    key.features.hash(state);
    key.variations.hash(state);
    key.decoration.hash(state);
}

struct ReshapeTrace {
    entries: Vec<LayoutKey>,
    limit: usize,
    overflowed: bool,
}

#[derive(Clone, Copy)]
struct ShapeSource<'a> {
    text: &'a str,
    spans: &'a [LayoutSpan<'a>],
    inline_boxes: &'a [super::InlineBox],
    // Retained layouts need to distinguish occurrences sharing the same external ID.
    index_inline_boxes: bool,
    original: Option<&'a str>,
    map: Option<&'a DisplayMap>,
    quantize: bool,
}

struct TextShaper {
    shape_count: u64,
    #[cfg(test)]
    shapes: usize,
    reshapes: Option<ReshapeTrace>,
    fonts: FontContext,
    fallbacks: fallback::FontFallbacks,
    scratch: LayoutContext<Brush>,
    dictionary_provider: Option<Arc<dyn DictionaryProvider + Send + Sync>>,
    probe_layout: TextLayout,
    font_db_rev: u64,
    by_face: FxHashMap<u64, SmallVec<[u32; 1]>>,
    instances: super::font_db::FontInstancePages,
    numeric_profiles: NumericProfiles,
    short_layouts: ShortLayouts,
    templates: measured::MeasuredTemplates,
    ellipses: FxHashMap<FontStyleKey<'static>, Weak<TextLayout>>,
    keycaps: Vec<KeycapLabel>,
    keycap_tick: u64,
    keycap_frame: u64,
    next_ellipsis_gc: usize,
    private_hashers: [RandomState; 2],
}

// Keep local instance hashing consistent with FontInstanceKey::from_parts.
fn canonical_float_bits(value: f32) -> u32 {
    if value == 0.0 {
        0
    } else if value.is_nan() {
        f32::NAN.to_bits()
    } else {
        value.to_bits()
    }
}

impl TextShaper {
    fn new(fonts: FontContext, short_layouts: ShortLayouts) -> Self {
        Self {
            fonts,
            scratch: LayoutContext::new(),
            dictionary_provider: None,
            probe_layout: TextLayout::new(),
            fallbacks: Default::default(),
            font_db_rev: 0,
            shape_count: 0,
            #[cfg(test)]
            shapes: 0,
            reshapes: None,
            by_face: FxHashMap::default(),
            instances: super::font_db::FontInstancePages::default(),
            numeric_profiles: NumericProfiles::default(),
            short_layouts,
            templates: Default::default(),
            ellipses: FxHashMap::default(),
            keycaps: Vec::new(),
            keycap_tick: 0,
            keycap_frame: 0,
            next_ellipsis_gc: 64,
            private_hashers: [RandomState::new(), RandomState::new()],
        }
    }

    fn private_fingerprint(&self, text: &str) -> (usize, u64, u64) {
        (
            text.len(),
            self.private_hashers[0].hash_one(text),
            self.private_hashers[1].hash_one(text),
        )
    }

    fn bump_font_revision(&mut self) {
        assert!(self.font_db_rev < u64::MAX, "font revisions exhausted");
        self.font_db_rev += 1;
        self.clear_layouts();
    }

    fn clear_layouts(&mut self) {
        self.ellipses = FxHashMap::default();
        self.numeric_profiles.clear();
        self.short_layouts.clear();
        self.templates = Default::default();
        self.probe_layout.clear();
        self.keycaps.clear();
        self.next_ellipsis_gc = 64;
    }

    /// Release transient font data before an arbitrary collection mutation.
    /// Issued faces and their signatures stay pinned by the resolver. The same blob
    /// and instance can be selected again in a new revision without minting a new ID.
    fn invalidate_font_sources(&mut self) {
        self.fonts.source_cache.prune(0, true);
        self.scratch = LayoutContext::new();
        self.bump_font_revision();
    }

    fn intern(&mut self, run: &Run<'_, Brush>) -> u32 {
        let face = run.font();
        let coords = run.normalized_coords().iter().map(|coord| coord.to_bits());
        let synthesis = run.synthesis();
        let mut hash = FxHasher::default();
        (face.data.id(), face.index).hash(&mut hash);
        run.normalized_coords().len().hash(&mut hash);
        for coord in coords.clone() {
            coord.hash(&mut hash);
        }
        synthesis.embolden().hash(&mut hash);
        synthesis.skew().map(canonical_float_bits).hash(&mut hash);
        for (tag, value) in synthesis.variation_settings() {
            tag.hash(&mut hash);
            canonical_float_bits(value).hash(&mut hash);
        }
        let ids = self.by_face.entry(hash.finish()).or_default();
        if let Some(id) = ids.iter().copied().find(|&id| {
            self.instances.get(id as usize).is_some_and(|font| {
                font.face.data.id() == face.data.id()
                    && font.face.index == face.index
                    && font.synthesis == synthesis
                    && font.normalized_coords.iter().copied().eq(coords.clone())
            })
        }) {
            return id;
        }
        let normalized_coords: Vec<_> = coords.collect();
        let cap_height_ratio = FontRef::from_index(face.data.as_ref(), face.index)
            .ok()
            .and_then(|face| {
                let coords = skrifa_coords(&normalized_coords);
                cap_height_ratio(&face, LocationRef::new(&coords))
            })
            .unwrap_or(FALLBACK_CAP_HEIGHT_RATIO);
        let instance_key = FontInstanceKey::from_parts(
            face.data.data(),
            face.index,
            &normalized_coords,
            synthesis.embolden(),
            synthesis.skew(),
        );
        let id = self.instances.push(GlyphFont {
            instance_key,
            face: face.clone(),
            normalized_coords,
            synthesis,
            cap_height_ratio,
        });
        ids.push(id);
        id
    }

    fn cap_trim(
        &mut self,
        layout: &TextLayout,
        text: &str,
        style: ResolvedTextStyle<'_>,
        presentation: TextPresentation,
    ) -> Option<CapTrim> {
        let trim_descent = match style.text_box_trim {
            TextBoxTrim::CapAlphabetic => true,
            TextBoxTrim::CapBaseline => false,
            TextBoxTrim::Auto if presentation.optical_control && layout.len() == 1 => true,
            TextBoxTrim::None | TextBoxTrim::Auto => return None,
        };
        let script = CodePointMapData::<Script>::new();
        let anchor = layout.get(0)?.runs().min_by_key(|run| {
            let range = run.text_range();
            let latin = text
                .get(range.clone())
                .is_some_and(|source| source.chars().any(|ch| script.get(ch) == Script::Latin));
            (!latin, range.start)
        });
        let height = anchor.map_or(0.0, |run| {
            let font = self.intern(&run);
            run.font_size()
                * self
                    .instances
                    .get(font as usize)
                    .map_or(FALLBACK_CAP_HEIGHT_RATIO, |font| font.cap_height_ratio)
        });
        Some(CapTrim {
            height: positive_or(
                height,
                style.font_size * layout.scale() * FALLBACK_CAP_HEIGHT_RATIO,
            ),
            trim_descent,
        })
    }

    fn measure_editor_reference(
        &mut self,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        presentation: TextPresentation,
    ) -> Option<EditorLine> {
        const REFERENCE_CAP: &str = "H";
        let mut layout = std::mem::take(&mut self.probe_layout);
        self.build(&mut layout, REFERENCE_CAP, None, None, style, scale);
        layout.break_all_lines(None);
        let trim = self.cap_trim(&layout, REFERENCE_CAP, style, presentation);
        let metrics = layout.get(0).map(|line| {
            let metrics = line.metrics();
            EditorLine {
                baseline: metrics.baseline,
                line_bottom: metrics.block_max_coord,
                untrimmed_height: layout.height(),
                block: text_block(&layout, 1, trim),
                content_vertical: [
                    metrics.content_block_min_coord,
                    metrics.content_block_max_coord,
                ],
            }
        });
        self.probe_layout = layout;
        metrics
    }

    fn record_reshape(&mut self, key: LayoutKey) {
        #[cfg(test)]
        {
            self.shapes += 1;
        }
        if let Some(reshapes) = &mut self.reshapes {
            if reshapes.entries.len() < reshapes.limit {
                reshapes.entries.push(key);
            } else {
                reshapes.overflowed = true;
            }
        }
    }

    fn builder<'a>(
        &'a mut self,
        text: &'a str,
        style: ResolvedTextStyle<'_>,
        scale: f32,
        regions: &[FontRange<'_>],
        quantize: bool,
        budget: &mut StyleBudget,
    ) -> RangedBuilder<'a, Brush> {
        // Parley quantizes vertical metrics. Glyph advances and pen x remain fractional
        // for the renderer's quarter-pixel x masks, including at fractional surface scales.
        let mut builder = self.font_builder(text, style, scale, regions, quantize, budget);
        builder.set_base_direction(match style.direction {
            TextDirection::Auto | TextDirection::Inherit => BaseDirection::Auto,
            TextDirection::Ltr => BaseDirection::Ltr,
            TextDirection::Rtl => BaseDirection::Rtl,
        });
        builder.push_default(StyleProperty::FontSize(style.font_size));
        builder.push_default(style.font_weight);
        builder.push_default(style.font_style);
        builder.push_default(StyleProperty::FontWidth(FontWidth::from_ratio(
            style.font_width,
        )));
        builder.push_default(style.line_height);
        builder.push_default(StyleProperty::LetterSpacing(style.letter_spacing));
        builder.push_default(StyleProperty::WordSpacing(style.word_spacing));
        builder.push_default(StyleProperty::OverflowWrap(style.overflow_wrap));
        builder.push_default(StyleProperty::WordBreak(style.word_break));
        builder.push_default(StyleProperty::WhiteSpaceCollapse(
            style.white_space.collapse(),
        ));
        let settings = shaping_variations(style.font_variations, style.font_size);
        if !settings.is_empty() {
            builder.push_default(StyleProperty::FontVariations(FontVariations::from(
                settings.as_slice(),
            )));
        }
        builder.push_default(if style.wraps() {
            TextWrapMode::Wrap
        } else {
            TextWrapMode::NoWrap
        });
        builder
    }

    fn prepare_ellipsis(&mut self, key: LayoutKey, entry: &mut CachedTextLayout, width: WidthKey) {
        if !entry.style.text_overflow.is_ellipsis() || entry.ellipsis.is_some() {
            return;
        }
        let layout = &entry.layout;
        if !entry.needs_ellipsis(width) {
            return;
        }
        let style = entry.style();
        let scale = layout.scale();
        let ellipsis_key = FontStyleKey::borrowed(style, scale);
        let ellipses: &FxHashMap<FontStyleKey<'_>, _> = &self.ellipses;
        if let Some(ellipsis) = ellipses.get(&ellipsis_key).and_then(Weak::upgrade) {
            entry.ellipsis = Some(ellipsis);
            return;
        }
        if self.ellipses.len() >= self.next_ellipsis_gc {
            self.ellipses.retain(|_, marker| marker.strong_count() != 0);
            self.next_ellipsis_gc = (2 * self.ellipses.len()).max(64);
        }
        self.record_reshape(key);
        let mut ellipsis = TextLayout::new();
        self.build(&mut ellipsis, ELLIPSIS, None, None, style, scale);
        ellipsis.break_all_lines(None);
        let ellipsis = Arc::new(ellipsis);
        self.ellipses
            .insert(ellipsis_key.into_owned(), Arc::downgrade(&ellipsis));
        entry.ellipsis = Some(ellipsis);
    }

    fn prepare<'a>(
        &mut self,
        key: LayoutKey,
        entry: &mut CachedTextLayout,
        content: TextContent<'_>,
        (style, scale): (ResolvedTextStyle<'_>, f32),
        (presentation, usage): (TextPresentation, PrepareUse),
        isolates: impl FnOnce() -> Option<&'a IsolateSpans>,
    ) -> bool {
        let style = presentation.shaping_style(style);
        let (full_text, rich) = match content {
            TextContent::Plain(text) => (text, None),
            TextContent::Rich(rich) => (rich.text.as_str(), Some(rich)),
        };
        let text = if presentation.reveal_allowed()
            && style.visible_chars_mode == VisibleCharsMode::BeforeShaping
        {
            &full_text[..style.reveal_limit(full_text).unwrap_or(full_text.len())]
        } else {
            full_text
        };
        let plain_public = (usage.shared || usage.numeric_width.is_some())
            && rich.is_none()
            && presentation.reveal_allowed();
        let numeric_width = usage.numeric_width.filter(|_| {
            plain_public
                && presentation == TextPresentation::default()
                && style.reveal == crate::text::RevealLimit::All
                && style.text_modifier_range.is_none()
        });
        // Check editability before shaping_key drops it. Public and private
        // occupants of the same retained node must not reuse one another's Arc.
        let shareable =
            usage.shared && rich.is_none() && presentation == TextPresentation::default();
        let presentation = presentation.shaping_key();
        let private_fingerprint = presentation
            .revealed
            .then(|| self.private_fingerprint(text));
        let mut variations = FontVariationSettings::new();
        let (style, scale) = style.normalized(scale, &mut variations);
        let ranges = if presentation.is_private() {
            &[][..]
        } else {
            isolates()
                .filter(|s| s.source == full_text)
                .map_or(&[][..], |s| &s.ranges)
        };
        let explicit_isolates = !ranges.is_empty();
        let rich = rich.filter(|_| !presentation.is_private());
        let same_rich = match (entry.rich.as_ref(), rich) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        let same_shape = same_rich
            || entry
                .rich
                .as_ref()
                .zip(rich)
                .is_some_and(|(a, b)| a.same_shape(b));
        let shareable = shareable && !explicit_isolates;
        if same_shape
            && (!shareable || entry.shareable)
            && entry.presentation == presentation
            && entry.explicit_isolates == explicit_isolates
            && entry.matches(text, private_fingerprint, style, scale, self.font_db_rev)
            && entry
                .numeric
                .is_none_or(|line| numeric_width.is_some_and(|width| line.fits(style, width)))
        {
            // A label becoming an editor can keep its exact shape. Detach it
            // from other nodes before editing, and stop publishing reflows.
            // The reverse transition goes through normal public admission.
            if entry.shareable && !shareable {
                Arc::make_mut(&mut entry.layout);
                entry.shareable = false;
                entry.same_lines = None;
                entry.probe = None;
            }
            if !same_rich {
                entry.rich = rich.cloned();
                entry.paint_spans_valid = false;
                entry.glyph_key = None;
                return true;
            }
            return false;
        }
        let map = match presentation.mask {
            Some(mask) => Some(Arc::new(DisplayMap::Mask(MaskMap::build(
                text,
                mask,
                presentation.single_line,
            )))),
            None if presentation.revealed => None,
            None => {
                let clipped;
                let ranges = if text.len() < full_text.len() && !ranges.is_empty() {
                    clipped = ranges
                        .iter()
                        .take_while(|range| range.start < text.len())
                        .map(|range| range.start..range.end.min(text.len()))
                        .collect::<SmallVec<[Range<usize>; 4]>>();
                    clipped.as_slice()
                } else {
                    ranges
                };
                display_map(text, style, ranges, entry.map.take())
            }
        };
        let style_changed = entry.font_rev != Some(self.font_db_rev)
            || entry.scale() != scale
            || entry.style() != style;
        if style_changed {
            entry.ellipsis = None;
        }
        if !presentation.single_line {
            entry.editor_line = None;
        } else if style_changed || entry.editor_line.is_none() {
            entry.editor_line = self.measure_editor_reference(style, scale, presentation);
        }
        let text_changed =
            entry.font_rev.is_some() && !entry.matches_source(text, private_fingerprint);
        entry.font_rev = Some(self.font_db_rev);
        entry.presentation = presentation;
        entry.shareable = shareable;
        entry.home = None;
        entry.explicit_isolates = explicit_isolates;
        entry.rich = rich.cloned();
        entry.paint_spans_valid = false;
        entry.private_fingerprint = private_fingerprint;
        if presentation.is_private() {
            use zeroize::Zeroize;
            entry.text.zeroize();
        } else {
            text.clone_into(&mut entry.text);
        }
        entry.style = style.to_cached();
        entry.content_widths = None;
        entry.intrinsic_sizes = [None; 2];
        entry.line_width = None;
        entry.same_lines = None;
        entry.cap_trim = None;
        entry.glyph_key = None;
        entry.overlay_map_valid = false;
        entry.has_reveal_groups = false;
        entry.modifier_unit = None;
        entry.probe = None;
        entry.canonical_width = None;
        entry.map = map;
        // Collapsed counters can reuse a proven single line using the display bytes.
        let counter = match entry.map.as_deref() {
            None => Some(text),
            Some(DisplayMap::Collapsed {
                spaces,
                isolates: None,
            }) => Some(spaces.text()),
            _ => None,
        };
        entry.numeric = numeric_width.zip(counter).and_then(|(width, text)| {
            self.prepare_numeric(key, text, style, scale, width, &mut entry.glyphs)
        });
        if let Some(line) = entry.numeric {
            // A numeric entry must not keep the previous content's shape attached to it.
            if entry.layout.text_len() != 0 {
                if let Some(layout) = Arc::get_mut(&mut entry.layout) {
                    layout.clear();
                } else {
                    entry.layout = Arc::default();
                    entry.layout_bytes = 0;
                }
            }
            entry.line_width = Some(None);
            entry.line_x = [0.0, line.measured.size.0];
            entry.cap_trim = line.trim;
            entry.glyph_key = Some((None, false));
            entry.runs.clear();
            entry.reveal_groups.clear();
            entry.ellipsis = None;
            return true;
        }
        let short = shareable
            .then(|| {
                usage
                    .home
                    .unwrap_or_else(|| self.short_layouts.slot(text, style, scale))
            })
            .flatten();
        entry.home = short.map(|s| s as u16);
        // A node that repeatedly changes to uncached labels keeps exclusive Parley storage;
        // static and toggling short labels continue to share cached layouts.
        let use_short_cache = !text_changed || entry.changing_misses < 2;
        if use_short_cache
            && let Some(shared) =
                short.and_then(|slot| self.short_layouts.find(slot, text, style, scale))
        {
            entry.layout_bytes = layout_bytes(&shared.layout);
            entry.layout = Arc::clone(&shared.layout);
            entry.canonical_width = shared.canonical;
            let width = shared.width;
            let trim = self.layout_trim(entry, &entry.layout);
            entry.set_line_width(width, trim);
            return true;
        }
        if text_changed && short.is_some() {
            entry.changing_misses = entry.changing_misses.saturating_add(1);
        }

        self.record_reshape(key);
        if Arc::get_mut(&mut entry.layout).is_none() {
            entry.layout = Arc::default();
            entry.layout_bytes = 0;
        }
        let layout = Arc::make_mut(&mut entry.layout);
        self.build(
            layout,
            entry.map.as_deref().map_or(text, DisplayMap::text),
            rich.map(Arc::as_ref),
            entry.map.as_deref(),
            style,
            scale,
        );
        entry.layout_bytes = entry.layout_bytes.max(layout_bytes(layout));
        if short.is_some()
            || plain_public && style.alignment == Alignment::Start && !layout.is_rtl()
        {
            layout.break_all_lines(None);
            self.set_canonical_width(entry);
            if let Some(slot) = short
                && (!text_changed || entry.changing_misses <= 1)
            {
                self.short_layouts.insert(slot, text, style, &entry.layout);
            }
        }
        true
    }

    fn set_canonical_width(&mut self, entry: &mut CachedTextLayout) {
        entry.canonical_width = canonical_width(&entry.layout, entry.style());
        let trim = self.layout_trim(entry, &entry.layout);
        entry.set_line_width(None, trim);
    }

    fn build(
        &mut self,
        layout: &mut TextLayout,
        text: &str,
        rich: Option<&RichText>,
        map: Option<&DisplayMap>,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) {
        let spans: SmallVec<[LayoutSpan<'_>; 4]> = rich
            .into_iter()
            .flat_map(|rich| rich.layout_spans(map, text.len()))
            .collect();
        self.build_source(
            layout,
            ShapeSource {
                text,
                spans: &spans,
                original: rich.map(|r| r.text.as_str()),
                inline_boxes: rich.map_or(&[], |r| &r.inline_boxes),
                index_inline_boxes: true,
                map,
                quantize: true,
            },
            style,
            scale,
        );
    }

    fn build_source(
        &mut self,
        layout: &mut TextLayout,
        source: ShapeSource<'_>,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) {
        let ShapeSource {
            text,
            spans,
            inline_boxes,
            quantize,
            ..
        } = source;
        let regions = FontRange::for_text(text.len(), spans);
        let mut features: SmallVec<[features::FeatureRange; 4]> = regions
            .iter()
            .map(|region| {
                features::FeatureRange::new(region.range.clone(), region.features, style, || {
                    self.feature_family(style, region.features.and(region.family))
                })
            })
            .collect();
        let optical_cap_height = inline_boxes
            .iter()
            .any(|slot| slot.baseline.is_none())
            .then(|| {
                let primary = self.primary_family(style).map(|(font, _)| font);
                let ratio = primary.and_then(|font| {
                    let face = FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
                    let settings = shaping_variations(style.font_variations, style.font_size);
                    let settings = settings
                        .iter()
                        .map(|setting| (skrifa::Tag::new(&setting.tag.to_bytes()), setting.value));
                    let location = face.axes().location(settings);
                    cap_height_ratio(&face, (&location).into())
                });
                style.font_size * positive_or(ratio.unwrap_or_default(), FALLBACK_CAP_HEIGHT_RATIO)
            });
        for pass in 0..2 {
            self.shape_count = self.shape_count.wrapping_add(1);
            let mut budget = StyleBudget(MAX_STYLE_PUSHES);
            let mut builder = self.builder(text, style, scale, &regions, quantize, &mut budget);
            for features in &features {
                features.apply(&mut builder, &mut budget);
            }
            run_paint::push_span_metrics(&mut builder, spans, style, &mut budget);
            Self::build_layout(builder, layout, source, (style, scale), optical_cap_height);
            if pass != 0
                || !features::exclude_fallbacks(layout, &mut features, &mut self.fonts.source_cache)
            {
                break;
            }
        }
    }

    fn build_layout(
        mut builder: RangedBuilder<'_, Brush>,
        layout: &mut TextLayout,
        source: ShapeSource<'_>,
        (style, scale): (ResolvedTextStyle<'_>, f32),
        optical_cap_height: Option<f32>,
    ) {
        let ShapeSource {
            text,
            original,
            inline_boxes,
            map,
            ..
        } = source;
        if let Some(direction) = map.and_then(DisplayMap::base_direction) {
            builder.set_base_direction(direction);
        }
        if original.is_some_and(|text| text.contains(RichToken::JOINER)) {
            builder.set_line_break_override(Some(&|context| {
                (context.before == RichToken::JOINER || context.after == RichToken::JOINER)
                    .then_some(false)
            }));
        }
        if let Some(original) = original.filter(|_| !inline_boxes.is_empty()) {
            let mut inserted = SmallVec::<[usize; 4]>::new();
            for (authored_idx, slot) in inline_boxes.iter().enumerate() {
                let valid = original
                    .get(slot.index..)
                    .is_some_and(|s| s.starts_with('\u{fffc}'))
                    && [slot.width, slot.height]
                        .into_iter()
                        .all(|v| v.is_finite() && v >= 0.0)
                    && slot.baseline.is_none_or(f32::is_finite);
                if valid && !inserted.contains(&slot.index) {
                    let source_index = slot.index;
                    let mut slot = slot.clone();
                    if source.index_inline_boxes {
                        slot.id = authored_idx as u64;
                    }
                    if let Some(cap_height) = optical_cap_height
                        && slot.baseline.is_none()
                    {
                        slot.baseline = Some(0.5 * (slot.height + cap_height));
                    }
                    if let Some(map) = map {
                        slot.index = map.display_byte(slot.index, parley::Affinity::Downstream);
                    }
                    if !text
                        .get(slot.index..)
                        .is_some_and(|s| s.starts_with('\u{fffc}'))
                    {
                        continue;
                    }
                    slot.width *= scale;
                    slot.height *= scale;
                    slot.baseline = slot.baseline.map(|v| v * scale);
                    if let BaselineShift::Length(shift) = &mut slot.vertical_align.shift {
                        *shift *= scale;
                    }
                    if ![slot.width, slot.height].into_iter().all(f32::is_finite)
                        || slot.baseline.is_some_and(|baseline| !baseline.is_finite())
                        || matches!(slot.vertical_align.shift, BaselineShift::Length(shift) if !shift.is_finite())
                    {
                        continue;
                    }
                    inserted.push(source_index);
                    builder.push_inline_box(slot);
                }
            }
        }
        builder.build_into(layout, text);
        layout.set_alignment(style.alignment, Default::default());
    }

    fn reflow(&mut self, entry: &mut CachedTextLayout, width: WidthKey) {
        if entry.line_width == Some(width) {
            return;
        }
        // Keep one alternate line layout for styled text. Parley reuses its line
        // storage but allocates breaker state each time it computes new breaks.
        let previous_width = entry.line_width.filter(|_| {
            entry
                .rich
                .as_ref()
                .is_some_and(|rich| !rich.spans.is_empty())
        });
        if previous_width.is_none()
            && let Some(layout) = Arc::get_mut(&mut entry.layout)
        {
            break_text_lines(layout, width);
            let cap_trim = self.layout_trim(entry, &entry.layout);
            entry.set_line_width(width, cap_trim);
            return;
        }
        self.reflow_probe(entry, width);
        let Some(mut probe) = entry.probe.take() else {
            return;
        };
        let cap_trim = probe.cap_trim;
        if let Some(previous_width) = previous_width {
            std::mem::swap(&mut entry.layout, &mut probe.layout);
            probe.width = previous_width;
            probe.cap_trim = entry.cap_trim;
            entry.probe = Some(probe);
        } else {
            entry.layout_bytes = layout_bytes(&probe.layout);
            entry.layout = probe.layout;
        }
        entry.set_line_width(width, cap_trim);
        // A fixed box can reach paint before any definite-width size probe.
        // Publish its actual breaks too, preserving the intrinsic metrics.
        if entry.same_lines.is_some() {
            let style = entry.style();
            let scale = entry.scale();
            if let Some(slot) = entry.home.map(usize::from).filter(|_| entry.shareable)
                && let Some(shared) = self.short_layouts.find(slot, &entry.text, style, scale)
            {
                shared.layout = Arc::clone(&entry.layout);
                shared.width = width;
            }
        }
    }

    fn probe<'a>(
        &mut self,
        entry: &'a mut CachedTextLayout,
        width: WidthKey,
    ) -> (&'a TextLayout, Option<CapTrim>) {
        if entry.line_width != Some(width) {
            if entry.glyph_key.is_some() {
                // Keep the last displayed line breaks during Taffy's intrinsic width probes.
                let probe = self.reflow_probe(entry, width);
                return (&probe.layout, probe.cap_trim);
            }
            let Some(layout) = Arc::get_mut(&mut entry.layout) else {
                let probe = self.reflow_probe(entry, width);
                return (&probe.layout, probe.cap_trim);
            };
            break_text_lines(layout, width);
            let cap_trim = self.layout_trim(entry, &entry.layout);
            entry.set_line_width(width, cap_trim);
        }
        (&entry.layout, entry.cap_trim)
    }

    fn reflow_probe<'a>(
        &mut self,
        entry: &'a mut CachedTextLayout,
        width: WidthKey,
    ) -> &'a ProbeLayout {
        let mut layout = match entry.probe.take() {
            Some(probe) if probe.width == width => return entry.probe.insert(probe),
            Some(probe) => probe.layout,
            None => Arc::clone(&entry.layout),
        };
        break_text_lines(Arc::make_mut(&mut layout), width);
        let cap_trim = self.layout_trim(entry, &layout);
        entry.probe.insert(ProbeLayout {
            layout,
            width,
            cap_trim,
        })
    }

    fn layout_trim(&mut self, entry: &CachedTextLayout, layout: &TextLayout) -> Option<CapTrim> {
        if entry.editor_line(layout).is_some() {
            None
        } else {
            let text = entry
                .map
                .as_ref()
                .map_or(entry.text.as_str(), |map| map.text());
            self.cap_trim(layout, text, entry.style(), entry.presentation)
        }
    }

    fn measure(&mut self, entry: &mut CachedTextLayout, available: AvailableSpace) -> MeasuredText {
        let single_line_ellipsis = !entry.presentation.single_line
            && !entry.style().wraps()
            && is_single_line_ellipsis(entry.style());
        if let Some(mut line) = entry.numeric {
            if available == AvailableSpace::MinContent && single_line_ellipsis {
                line.measured.size.0 = 0.0;
            }
            return line.measured;
        }
        let scale = entry.layout.scale();
        let limit = entry.style.max_lines;
        let editor_line = entry.editor_line;
        if let AvailableSpace::Definite(width) = available {
            let width = entry.width_key(Some(width), scale);
            let ellipsis = entry.style.text_overflow.is_ellipsis();
            let (layout, trim) = self.probe(entry, width);
            let count = line_count(layout, limit);
            let mut advance = if count < layout.len() {
                layout
                    .lines()
                    .take(count)
                    .map(line_advance)
                    .fold(0.0, f32::max)
            } else {
                layout.width()
            };
            if let Some(width) = width.filter(|_| ellipsis) {
                advance = advance.min(f32::from_bits(width));
            }
            return MeasuredText::new(layout, advance, count, trim, editor_line);
        }
        let min_content = available == AvailableSpace::MinContent;
        let index = usize::from(!min_content);
        if let Some(size) = entry.intrinsic_sizes[index] {
            return size;
        }
        if min_content && single_line_ellipsis {
            let (layout, trim) = self.probe(entry, None);
            let size = MeasuredText::new(layout, 0.0, line_count(layout, limit), trim, editor_line);
            entry.intrinsic_sizes[index] = Some(size);
            return size;
        }
        let widths = entry
            .content_widths
            .get_or_insert_with(|| entry.layout.calculate_content_widths());
        let width = if min_content { widths.min } else { widths.max };
        let key = entry.width_key(min_content.then_some(width), 1.0);
        let (layout, trim) = self.probe(entry, key);
        let width = if min_content {
            width
        } else {
            width.max(layout.width())
        };
        let size = MeasuredText::new(layout, width, line_count(layout, limit), trim, editor_line);
        entry.intrinsic_sizes[index] = Some(size);
        size
    }

    fn measure_single_line(
        &mut self,
        entry: &mut CachedTextLayout,
    ) -> Option<(SingleLineFit, MeasuredText)> {
        let style = entry.style();
        if style.text_overflow.is_ellipsis() {
            return None;
        }
        if let Some(line) = entry.numeric {
            let fit = if !style.wraps() {
                SingleLineFit::Unwrapped
            } else {
                SingleLineFit::AtLeast(line.advance)
            };
            return Some((fit, line.measured));
        }
        let width_independent =
            !style.wraps() && style.alignment == Alignment::Start && !entry.layout.is_rtl();
        let fit = if width_independent {
            SingleLineFit::Unwrapped
        } else {
            SingleLineFit::AtLeast(entry.canonical_width?)
        };
        let (layout, trim) = self.probe(entry, None);
        (layout.len() == 1).then(|| {
            (
                fit,
                MeasuredText::new(layout, layout.width(), 1, trim, None),
            )
        })
    }
}

struct TreeTextInput {
    scale: f32,
    removals: RemovalCursor,
    isolates: FxHashMap<NodeId, IsolateSpans>,
}

struct IsolateSpans {
    source: SmolStr,
    ranges: Box<[Range<usize>]>,
}

/// Shared text cache. Register application fonts before measuring or drawing text.
///
/// Tree operations keep independent entries and raster scales. Plain labels can reuse
/// measured metrics across layout passes. Shaped layouts retain their drawing width
/// and positioned glyphs across measurement probes.
pub struct TextLayoutCache {
    database: FontDatabase,
    shaper: TextShaper,
    entries: Entries<CachedTextLayout>,
    placeholders: Entries<CachedTextLayout>,
    measured: Entries<MeasuredEntry>,
    measure_scratch: Option<CachedTextLayout>,
    caret_edges: Vec<carets::Edges>,
    overlay_active_marks: Vec<usize>,
    shared_budget: usize,
    trees: FxHashMap<TreeId, TreeTextInput>,
    font_namespace: u64,
    dictionary_revision: u64,
}

/// Full text metrics at the node's laid-out width, before display clipping and elision.
#[derive(Debug, Clone, Copy)]
pub struct FullTextMetrics {
    /// Logical width and height, including the active text box trim.
    pub size: [f32; 2],
    /// Number of shaped lines before application of the line limit.
    pub lines: usize,
    /// Maximum number of displayed lines.
    pub max_lines: Option<usize>,
    /// Resolved text overflow policy, including leaf options.
    pub overflow: TextOverflow,
}

impl Default for TextLayoutCache {
    fn default() -> Self {
        Self::with_budget(DEFAULT_LAYOUT_BUDGET)
    }
}

impl fmt::Debug for TextLayoutCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextLayoutCache")
            .field("font_namespace", &self.font_namespace)
            .field("font_db_rev", &self.shaper.font_db_rev)
            .field(
                "dictionary_provider",
                &self.shaper.dictionary_provider.is_some(),
            )
            .field("entries", &self.entries.len())
            .field("measured", &self.measured.len())
            .field("glyph_fonts", &self.shaper.instances.len())
            .finish()
    }
}

impl TextLayoutCache {
    /// Number of Parley shaping passes on this cache, including fallback reshaping.
    pub fn shape_count(&self) -> u64 {
        self.shaper.shape_count
    }

    /// Records up to `capacity` Parley shapes by tree and node. Disabled by default.
    /// Placeholder and newly shaped ellipsis runs are attributed to the requesting node.
    pub fn track_reshapes(&mut self, capacity: usize) {
        self.shaper.reshapes = Some(ReshapeTrace {
            entries: Vec::with_capacity(capacity),
            limit: capacity,
            overflowed: false,
        });
    }

    /// Drains the recorded shapes and reports whether the trace dropped any entries.
    pub fn drain_reshapes(&mut self) -> (impl Iterator<Item = (TreeId, NodeId)> + '_, bool) {
        let trace = self.shaper.reshapes.as_mut();
        let mut overflowed = false;
        let entries = trace.map(|trace| {
            overflowed = std::mem::take(&mut trace.overflowed);
            trace.entries.drain(..)
        });
        (entries.into_iter().flatten(), overflowed)
    }

    /// Loads native fonts when the `system-fonts` Cargo feature is enabled.
    #[cfg(all(feature = "system-fonts", not(target_arch = "wasm32")))]
    pub fn with_system_fonts() -> Self {
        Self::from_font_database(FontDatabase::with_system_fonts())
    }

    /// Starts with the bundled Noto Sans regular face and no OS font discovery.
    #[cfg(feature = "bundled-fonts")]
    pub fn with_bundled_fonts() -> Self {
        let mut cache = Self::new();
        cache.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
        cache
    }

    /// Sets the estimated resident text metrics, layout, and glyph budget, in bytes.
    ///
    /// A result larger than the budget is produced on demand but cannot be reused.
    /// Borrowed results can keep that layout alive until the next cache update.
    /// The budget excludes the shaper's scratch space, installed editor snapshots, and
    /// issued font IDs, which remain resolvable until a set is replaced or unmounted.
    pub fn with_budget(bytes: usize) -> Self {
        Self::with_font_database_and_budget(FontDatabase::new(), bytes)
    }

    /// Builds a cache from the supplied sources with the default layout budget.
    pub fn from_font_database(db: FontDatabase) -> Self {
        Self::with_font_database_and_budget(db, DEFAULT_LAYOUT_BUDGET)
    }

    /// Builds a cache from the supplied sources with a layout budget in bytes.
    pub fn with_font_database_and_budget(db: FontDatabase, bytes: usize) -> Self {
        let placeholder_bytes = (bytes / 16).min(MAX_PLACEHOLDER_BUDGET);
        let short_layouts = ShortLayouts::new(if bytes >= 256 * 1024 {
            bytes / 5
        } else {
            bytes / 16
        });
        let shared_budget = bytes - placeholder_bytes - short_layouts.budget();
        // Small caches prioritize keeping their few usable shaped layouts resident.
        let measure_cap = if bytes >= 256 * 1024 { bytes / 4 } else { 0 };
        Self {
            shaper: TextShaper::new(db.context(), short_layouts),
            database: db,
            entries: Entries::new(shared_budget),
            placeholders: Entries::new(placeholder_bytes),
            measured: Entries::new(measure_cap.saturating_sub(MEASURE_SCRATCH_BUDGET)),
            measure_scratch: None,
            caret_edges: Vec::new(),
            overlay_active_marks: Vec::new(),
            shared_budget,
            trees: FxHashMap::default(),
            font_namespace: fret_render::next_font_namespace(),
            dictionary_revision: 0,
        }
    }

    /// Dictionary generation, also covered by the combined font scope revision.
    pub fn dictionary_revision(&self) -> u64 {
        self.dictionary_revision
    }

    /// Shapes into caller-owned storage with the same fallbacks and feature resolution as retained text.
    pub fn shape_paragraph(
        &mut self,
        request: &super::ParagraphShapeRequest<'_>,
        out: &mut super::ShapedParagraph,
    ) {
        let boxes: SmallVec<[super::InlineBox; 4]> = request.boxes().collect();
        let style = request
            .style
            .resolve(crate::Direction::Ltr, None, DEFAULT_ROOT_FONT_SIZE);
        out.map = display_map(request.text, style, &[], out.map.take());
        let spans: SmallVec<[LayoutSpan<'_>; 4]> = request
            .layout_spans()
            .filter_map(|mut span| {
                if let Some(map) = out.map.as_deref() {
                    span.range = map.display_byte(span.range.start, parley::Affinity::Downstream)
                        ..map.display_byte(span.range.end, parley::Affinity::Upstream);
                }
                (!span.range.is_empty()).then_some(span)
            })
            .collect();
        let source = ShapeSource {
            text: out.map.as_deref().map_or(request.text, DisplayMap::text),
            original: Some(request.text),
            spans: &spans,
            inline_boxes: &boxes,
            index_inline_boxes: false,
            map: out.map.as_deref(),
            quantize: request.quantize,
        };
        self.shaper
            .build_source(&mut out.layout, source, style, request.scale_factor);
        out.install(request, self);
    }

    pub(super) fn intern_paragraph_font(&mut self, run: &Run<'_, Brush>) -> u32 {
        self.shaper.intern(run)
    }

    fn entry_budget(&self) -> usize {
        let scratch = self.measure_scratch.as_ref().map_or(0, |entry| {
            size_of::<CachedTextLayout>() + entry.estimated_bytes()
        });
        let reserved = self
            .measured
            .used_bytes()
            .saturating_add(scratch)
            .saturating_add(self.shaper.templates.bytes())
            .saturating_add(self.caret_edges.capacity() * size_of::<carets::Edges>());
        self.shared_budget.saturating_sub(reserved)
    }

    fn sync_entry_budget(&mut self) {
        self.entries.set_budget(self.entry_budget());
    }

    /// Releases cached metrics, shapes, and glyph runs while preserving the font collection,
    /// issued font IDs, dictionary provider, and tree text inputs.
    pub fn clear(&mut self) {
        self.clear_entries();
        self.clear_measured();
        self.shaper.clear_layouts();
    }

    /// Installs or clears an external dictionary provider for complex-script word and line
    /// segmentation (such as CJK, Thai, Khmer, Lao, and Myanmar).
    ///
    /// While a custom provider is installed, Parley queries it exclusively. If it returns
    /// `IdentifierNotFound`, Parley does not fall back to the dictionary compiled in via
    /// `complex-scripts` for that script or locale. Pass `None` to restore the default behavior.
    ///
    /// Calling this method clears all cached text layouts, intrinsic metrics, and glyph runs
    /// and advances [`Self::font_db_rev`] (and therefore [`Self::font_scope`]). [`UiTree`] reflects
    /// the change on the next [`LayoutPass`](crate::layout::LayoutPass) using this cache. Until
    /// then, callers may still read previously published editor geometry. Pass the same [`Arc`]
    /// again after populating additional dictionaries through interior mutability.
    ///
    /// # Panics
    ///
    /// Subsequent shaping or measurement calls may panic inside Parley if the provider returns
    /// an error other than `IdentifierNotFound`.
    pub fn set_dictionary_provider(
        &mut self,
        provider: Option<Arc<dyn DictionaryProvider + Send + Sync>>,
    ) {
        self.shaper.dictionary_provider = provider;
        self.dictionary_revision += 1;
        self.clear();
        self.bump_font_revision();
    }

    fn clear_entries(&mut self) {
        self.entries.clear();
        self.placeholders.clear();
        self.caret_edges = Vec::new();
    }

    fn clear_measured(&mut self) {
        self.measured.clear();
        self.measure_scratch = None;
        self.sync_entry_budget();
    }

    fn bump_font_revision(&mut self) {
        self.clear_measured();
        self.shaper.bump_font_revision();
    }

    pub(crate) fn bind_tree(&mut self, tree: &UiTree, scale: f32) {
        let scale = positive_or(scale, 1.0);
        let id = tree.id();
        if let Some(input) = self.trees.get_mut(&id) {
            input.scale = scale;
            self.prune_removed(tree);
        } else {
            if self.trees.values().any(|input| !input.removals.is_live()) {
                let live = |(owner, _)| {
                    self.trees
                        .get(&owner)
                        .is_none_or(|input| input.removals.is_live())
                };
                self.entries.retain(live);
                self.placeholders.retain(live);
                self.measured.retain(live);
                self.sync_entry_budget();
                self.trees.retain(|_, input| input.removals.is_live());
            }
            self.entries.discard_transient();
            self.placeholders.discard_transient();
            self.trees.insert(
                id,
                TreeTextInput {
                    scale,
                    removals: tree.removal_cursor(),
                    isolates: FxHashMap::default(),
                },
            );
        }
    }

    /// Releases cached layouts and metrics for nodes retired since the previous frame.
    pub fn prune_removed(&mut self, tree: &UiTree) {
        self.entries.discard_transient();
        self.placeholders.discard_transient();
        let owner = tree.id();
        if let Some(input) = self.trees.get_mut(&owner)
            && let Ok(removed) = tree.drain_removals(&mut input.removals)
        {
            for node in removed {
                input.isolates.remove(&node);
                self.entries.remove((owner, node));
                self.placeholders.remove((owner, node));
                self.measured.remove((owner, node));
            }
            self.entries.retain_entries(|(tree_id, id), entry| {
                owner != tree_id
                    || !entry.presentation.revealed
                    || tree.display_presentation(id).revealed
            });
        } else {
            if let Some(input) = self.trees.get_mut(&owner) {
                input.isolates.retain(|&id, _| tree.kind(id).is_some());
            }
            let live = |(tree_id, id)| owner != tree_id || tree.kind(id).is_some();
            self.entries.retain_entries(|(tree_id, id), entry| {
                live((tree_id, id))
                    && (owner != tree_id
                        || !entry.presentation.revealed
                        || tree.display_presentation(id).revealed)
            });
            self.placeholders.retain(live);
            self.measured.retain(live);
        }
        self.sync_entry_budget();
    }

    /// Reports whether the current collection has a font family, including caller-loaded fonts.
    pub fn has_fonts(&mut self) -> bool {
        self.shaper.fonts.collection.family_names().next().is_some()
    }

    /// Isolates explicit left-to-right paths or numbers in an RTL paragraph. Ranges are
    /// ordered, disjoint UTF-8 byte ranges in the current source. Edits use automatic
    /// isolation while the source differs. Passing an empty slice restores automatic detection.
    pub fn set_bidi_isolates(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        ranges: &[Range<usize>],
    ) -> bool {
        let source = match tree.text_content(id) {
            Some(TextContent::Plain(text)) => text,
            Some(TextContent::Rich(rich)) => rich.text.as_str(),
            _ => return false,
        };
        if ranges
            .iter()
            .any(|r| r.is_empty() || source.get(r.clone()).is_none())
            || ranges.windows(2).any(|pair| pair[0].end > pair[1].start)
        {
            return false;
        }
        let key = (tree.id(), id);
        let previous = self
            .trees
            .get(&key.0)
            .and_then(|input| input.isolates.get(&id));
        if previous.map_or(ranges.is_empty(), |s| {
            s.source.as_str() == source && s.ranges.as_ref() == ranges
        }) {
            return false;
        }
        let source = SmolStr::new(source);
        if !self.trees.contains_key(&key.0) {
            self.bind_tree(tree, 1.0);
        }
        let Some(input) = self.trees.get_mut(&key.0) else {
            return false;
        };
        if ranges.is_empty() {
            input.isolates.remove(&id);
        } else {
            input.isolates.insert(
                id,
                IsolateSpans {
                    source,
                    ranges: ranges.into(),
                },
            );
        }
        self.remove(key);
        if let Some(edit) = tree.text_edits.get_mut(id) {
            edit.invalidate_geometry();
        }
        tree.mark_dirty(
            id,
            crate::DirtyFlags::LAYOUT | crate::DirtyFlags::PAINT | crate::DirtyFlags::A11Y,
        );
        true
    }

    /// Copies and registers fonts as UI, sans-serif, and monospace fallbacks.
    pub fn register_font_bytes(&mut self, bytes: &[u8]) -> usize {
        self.register_font_blob(copy_blob(bytes))
    }

    /// Registers shared font data after existing generic families and returns the accepted face count.
    pub fn register_font_blob(&mut self, data: Blob<u8>) -> usize {
        let count = self
            .database
            .register_blob(&mut self.shaper.fonts.collection, data);
        if count != 0 {
            self.bump_font_revision();
        }
        count
    }

    /// Registers only the requested face, sharing a standalone SFNT without copying it.
    pub fn register_font_face(
        &mut self,
        data: Blob<u8>,
        face_index: u32,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        self.register_standalone(
            single_face(data, face_index, std::convert::identity)?,
            face_index,
        )
    }

    /// Copies and registers only the requested face of a collection or standalone font.
    pub fn register_font_face_bytes(
        &mut self,
        bytes: &[u8],
        face_index: u32,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        self.register_standalone(single_face(bytes, face_index, copy_blob)?, face_index)
    }

    fn register_standalone(
        &mut self,
        data: Blob<u8>,
        face_index: u32,
    ) -> Result<RegisteredFontFace, FontRegistrationError> {
        let face =
            self.database
                .register_face(&mut self.shaper.fonts.collection, data, face_index)?;
        self.bump_font_revision();
        Ok(face)
    }

    /// Returns the persistent font sources used when rebuilding the collection.
    pub fn font_database(&self) -> &FontDatabase {
        &self.database
    }

    /// Captures the current scope and all issued instances with one shared reference.
    /// Capture after shaping or extracting every draw list this snapshot will resolve.
    /// Later instances can share the same scope without being present in this snapshot.
    pub fn font_snapshot(&self) -> FontSnapshot {
        FontSnapshot::new(self.font_scope(), &self.shaper.instances)
    }

    /// Registers additional fonts without disturbing previously issued IDs.
    /// Sets with no accepted faces still get a handle and leave the revision unchanged.
    pub fn mount_font_set(&mut self, set: FontSet) -> FontSetId {
        let count = set.install(&mut self.shaper.fonts.collection);
        let id = self.database.mount_font_set(set);
        if count != 0 {
            self.bump_font_revision();
        }
        id
    }

    /// Replaces a live mount, rotating local IDs. Old snapshots remain usable.
    pub fn replace_font_set(&mut self, id: FontSetId, set: FontSet) -> bool {
        if !self.database.replace_font_set(id, set) {
            return false;
        }
        self.rebuild_fonts();
        true
    }

    /// Unloads a live mount. In-flight work can keep its previous snapshot.
    pub fn unmount_font_set(&mut self, id: FontSetId) -> bool {
        if !self.database.unmount_font_set(id) {
            return false;
        }
        self.rebuild_fonts();
        true
    }

    fn rebuild_fonts(&mut self) {
        // Collection, source cache, layout scratch and issued IDs all pin blobs independently.
        self.shaper.fonts = self.database.context();
        self.shaper.scratch = LayoutContext::new();
        self.shaper.instances = super::font_db::FontInstancePages::default();
        self.shaper.by_face = FxHashMap::default();
        self.clear_entries();
        self.bump_font_revision();
    }

    fn geometry(
        &mut self,
        tree: &UiTree,
        id: NodeId,
        prepare_ellipsis: bool,
    ) -> Option<(&CachedTextLayout, Rect)> {
        self.presented_geometry(tree, id, tree.text_presentation(id), prepare_ellipsis)
    }

    fn presented_geometry(
        &mut self,
        tree: &UiTree,
        id: NodeId,
        presentation: TextPresentation,
        prepare_ellipsis: bool,
    ) -> Option<(&CachedTextLayout, Rect)> {
        let content = tree.shaping_text_content(id)?;
        let key = (tree.id(), id);
        let scale = tree
            .text_raster_scale(id)
            .unwrap_or_else(|| self.trees.get(&key.0).map_or(1.0, |input| input.scale));
        if !self.trees.contains_key(&key.0) {
            self.bind_tree(tree, scale);
        }
        let (bounds, style) = tree.text_layout_inputs(id);
        let style = display_shaping_style(style, presentation.editable);
        let entry = self.entries.begin(key);
        self.shaper.prepare(
            key,
            entry,
            content,
            (style, scale),
            (
                presentation,
                PrepareUse {
                    home: None,
                    shared: tree.text_edit(id).is_none() && !tree.has_active_text_decorations(id),
                    numeric_width: None,
                },
            ),
            || self.trees.get(&key.0)?.isolates.get(&key.1),
        );
        let width = entry.width_key(Some(bounds.width), entry.layout.scale());
        self.shaper.reflow(entry, width);
        if prepare_ellipsis
            && !entry.preserve_lines(tree.text_edit(id).is_some(), presentation.editable)
        {
            self.shaper.prepare_ellipsis(key, entry, width);
        }
        Some((self.entries.finish(key), bounds))
    }

    /// Freeze shared shaped geometry for read-only native queries.
    pub fn prepare_text_geometry(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        id: NodeId,
    ) -> Option<PreparedTextGeometry> {
        self.editor_view(tree, root, id)
    }

    pub(super) fn editor_view(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        id: NodeId,
    ) -> Option<PreparedTextGeometry> {
        let edit = tree.text_edit(id)?;
        let (entry, content) =
            self.presented_geometry(tree, id, tree.display_presentation(id), false)?;
        let sample = tree.text_projection(id);
        let visible = sample.map_or(content, |sample| tree.content_in_box(id, sample.outer));
        let geometry = entry.edit_geometry(visible);
        let scroll = edit.project_scroll(&geometry, tree.is_text_selection_visible(root, id));
        let align = tree.text_alignment(id, Some(edit), tree.authored_semantics(id));
        let origin = tree.presented_text_origin(id, sample, visible, |bounds, snap| {
            entry.origin(align, bounds, scroll, snap, true)
        });
        self.entries.discard_transient();
        Some(PreparedTextGeometry {
            node: id,
            revision: edit.doc_revision(),
            stamp: tree.text_geometry_stamp(id),
            geometry,
            content: sample.map_or(visible, |sample| {
                tree.content_in_box(id, sample.draw_bounds())
            }),
            origin,
            scroll,
        })
    }

    /// Installs current editor geometry for input after a caller-managed layout.
    ///
    /// Native text layout already does this. Drawing, IME queries, and semantic reads
    /// project current geometry without installing it.
    pub fn refresh_editor(&mut self, tree: &mut UiTree, root: NodeId, id: NodeId) -> Option<()> {
        let PreparedTextGeometry {
            geometry, scroll, ..
        } = self.editor_view(tree, root, id)?;
        if tree.text_edits.get_mut(id)?.set_geometry(geometry, scroll) {
            tree.mark_semantics(id);
        }
        Some(())
    }

    pub(crate) fn reveal_focused_editor(&mut self, tree: &mut UiTree, root: NodeId, id: NodeId) {
        if !tree.is_text_selection_visible(root, id) {
            return;
        }
        let Some(PreparedTextGeometry {
            geometry,
            origin,
            scroll,
            ..
        }) = self.editor_view(tree, root, id)
        else {
            return;
        };
        let Some(edit) = tree.text_edits.get_mut(id) else {
            return;
        };
        let mapping_changed = edit.set_geometry(geometry, scroll);
        let caret = edit.caret_to_reveal(origin);
        if mapping_changed {
            tree.mark_semantics(id);
        }
        if let Some(caret) = caret {
            tree.reveal_in_scroll_ancestors(root, id, caret);
            tree.reconcile_active_pointer_hover();
        }
    }

    /// Measures the retained display text block height in logical pixels,
    /// honoring `max_lines` and active `text-box-trim` (such as `CapAlphabetic`).
    /// Private/masked text is excluded.
    pub fn display_block_height(&mut self, tree: &UiTree, id: NodeId) -> Option<f32> {
        let (entry, _) = self.geometry(tree, id, false)?;
        let height = (!entry.presentation.is_masked()).then(|| {
            let preserve = entry.preserve_lines(
                tree.text_edit(id).is_some(),
                tree.text_presentation(id).editable,
            );
            entry.block(preserve).height
        });
        self.entries.discard_transient();
        height
    }

    /// Reconstructs the public visible string displayed for a truncated or elided
    /// text node directly from Core's retained line and elision layout, independent
    /// of accessibility projection. Strictly excludes private/masked (`Secret`) text.
    ///
    /// Normalizes collapsed whitespace (`WhiteSpace::Normal` / `NoWrap` / `PreLine`)
    /// to match rendered output, supports `Ellipsis`, `MiddleEllipsis`, and `max_lines`
    /// `Clip`, inspects only retained visible clusters so cut-off RTL tails do not cause
    /// false rejections, and returns `None` for ambiguous mixed-bidi retained cuts.
    pub fn truncated_display_text(&mut self, tree: &UiTree, id: NodeId) -> Option<String> {
        if tree.text_presentation(id).editable
            || tree.semantic_flags(id).intersects(
                crate::semantics::SemanticsFlags::SECRET
                    | crate::semantics::SemanticsFlags::AGENT_HIDDEN
                    | crate::semantics::SemanticsFlags::DEBUG_OVERLAY,
            )
            || tree
                .text_style(id)
                .is_some_and(|style| style.reveal != crate::text::RevealLimit::All)
        {
            return None;
        }
        let result = (|| {
            let (entry, _) = self.geometry(tree, id, true)?;
            if entry.presentation.is_private() {
                return None;
            }
            let (rendered_text, isolates) = match entry.map.as_deref() {
                Some(DisplayMap::Collapsed { spaces, isolates }) => {
                    (spaces.text(), isolates.as_ref())
                }
                Some(DisplayMap::Isolates(isolates)) => (entry.text.as_str(), Some(isolates)),
                Some(DisplayMap::Mask(_)) => return None,
                None => (entry.text.as_str(), None),
            };
            let to_rendered = |range: Range<usize>| -> Range<usize> {
                match isolates {
                    Some(map) => map.source_byte(range.start)..map.source_byte(range.end),
                    None => range,
                }
            };
            let limit = entry.style.max_lines;
            let width = entry.line_width.flatten().map(f32::from_bits);
            let marker = entry.ellipsis.as_deref().map(TextLayout::width);
            let overflow = entry.style.text_overflow;
            let count = line_count(&entry.layout, limit);
            if count == 0 {
                return None;
            }
            let layout_rtl = entry.layout.is_rtl();
            let mut visible = String::new();
            let mut truncated = false;
            for (line_index, (line, cut)) in display_lines(
                &entry.layout,
                (&entry.text, entry.map.as_deref()),
                limit,
                width,
                marker,
                overflow,
            )
            .enumerate()
            {
                if let Some(cut) = cut {
                    cut.marker_x?;
                    truncated = true;
                    let groups: SmallVec<[VisualGroup; 32]> = visual_groups(line).collect();
                    let in_part = |part: &Range<usize>, group: &VisualGroup| {
                        if part.is_empty() {
                            return false;
                        }
                        if group.glyphs.is_empty() {
                            part.start < group.glyphs.start && group.glyphs.start < part.end
                        } else {
                            part.start <= group.glyphs.start && group.glyphs.end <= part.end
                        }
                    };
                    let mut elided_ranges = SmallVec::<[Range<usize>; 16]>::new();
                    let mut part0 = SmallVec::<[&VisualGroup; 16]>::new();
                    let mut part1 = SmallVec::<[&VisualGroup; 16]>::new();
                    for group in &groups {
                        if in_part(&cut.parts[0].glyphs, group) {
                            part0.push(group);
                        } else if in_part(&cut.parts[1].glyphs, group) {
                            part1.push(group);
                        } else {
                            let range = to_rendered(group.text.clone());
                            if !range.is_empty() {
                                elided_ranges.push(range);
                            }
                        }
                    }
                    let extract_part = |part: &[&VisualGroup]| -> Option<&str> {
                        if part.is_empty() {
                            return Some("");
                        }
                        let mut min_start = usize::MAX;
                        let mut max_end = 0usize;
                        for group in part {
                            let range = to_rendered(group.text.clone());
                            if range.is_empty() {
                                continue;
                            }
                            if group.is_rtl != layout_rtl {
                                return None;
                            }
                            min_start = min_start.min(range.start);
                            max_end = max_end.max(range.end);
                        }
                        if min_start == usize::MAX {
                            return Some("");
                        }
                        if min_start > max_end
                            || max_end > rendered_text.len()
                            || super::grapheme_floor(rendered_text, min_start) != min_start
                            || super::grapheme_floor(rendered_text, max_end) != max_end
                        {
                            return None;
                        }
                        if elided_ranges
                            .iter()
                            .any(|elided| elided.start < max_end && elided.end > min_start)
                        {
                            return None;
                        }
                        rendered_text.get(min_start..max_end)
                    };
                    let left = extract_part(&part0)?;
                    let right = extract_part(&part1)?;
                    if layout_rtl {
                        visible.push_str(right);
                        visible.push('…');
                        visible.push_str(left);
                    } else {
                        visible.push_str(left);
                        visible.push('…');
                        visible.push_str(right);
                    }
                } else {
                    if width.is_some_and(|w| line_advance(line) > w + 0.05) {
                        return None;
                    }
                    let range = to_rendered(line.text_range());
                    visible.push_str(rendered_text.get(range.clone())?);
                    if line_index + 1 == count
                        && count < entry.layout.len()
                        && range.end < rendered_text.len()
                    {
                        truncated = true;
                    }
                }
            }
            if !truncated {
                return None;
            }
            if overflow == TextOverflow::Clip {
                let trimmed_len = visible.trim_end().len();
                visible.truncate(trimmed_len);
            }
            if visible.is_empty() || visible == rendered_text {
                return None;
            }
            Some(visible)
        })();
        self.entries.discard_transient();
        result
    }

    /// Measures public text before elision in the same logical units as layout.
    pub fn full_text_metrics(&mut self, tree: &UiTree, id: NodeId) -> Option<FullTextMetrics> {
        let (entry, _) = self.geometry(tree, id, false)?;
        let metrics = (!entry.presentation.is_masked()).then(|| {
            let layout = &entry.layout;
            let (width, height, lines) = entry.numeric.map_or_else(
                || {
                    let lines = layout.len();
                    let width = layout.lines().map(line_advance).fold(0.0, f32::max);
                    (
                        logical_measure_width(width, layout.scale()),
                        text_block(layout, lines, entry.cap_trim).height,
                        lines,
                    )
                },
                |line| {
                    (
                        line.measured.size.0,
                        line.measured.size.1,
                        line.measured.lines,
                    )
                },
            );
            FullTextMetrics {
                size: [width, height],
                lines,
                max_lines: entry.style.max_lines.map(|limit| limit.get() as usize),
                overflow: entry.style.text_overflow,
            }
        });
        self.entries.discard_transient();
        metrics
    }

    /// Full text line byte ranges and bounds relative to the node's layout box.
    /// Display elision preserves the source ranges and line geometry for assistive technology.
    pub fn semantic_lines(
        &mut self,
        tree: &UiTree,
        id: NodeId,
    ) -> impl Iterator<Item = (Range<usize>, Rect)> + '_ {
        let outer = tree.bounds(id).unwrap_or_default();
        self.geometry(tree, id, false)
            .filter(|(entry, _)| !entry.presentation.is_masked())
            .map(|(entry, content)| {
                let [x, y] = entry.local_origin(tree, id, content);
                let origin = Rect::new(x - outer.x, y - outer.y, content.width, content.height);
                (entry, origin)
            })
            .into_iter()
            .flat_map(|(entry, origin)| {
                entry.layout.lines().map(move |line| {
                    let m = line.metrics();
                    let (top, bottom) = entry
                        .editor_line(&entry.layout)
                        .map_or((m.block_min_coord, m.block_max_coord), |line| {
                            (0.0, line.line_bottom)
                        });
                    let left = m.inline_min_coord + m.offset;
                    let right = line.items().last().map_or(left, |item| match item {
                        parley::PositionedLayoutItem::GlyphRun(run) => run.offset() + run.advance(),
                        parley::PositionedLayoutItem::InlineBox(inline) => inline.x + inline.width,
                    });
                    let (left, right) = if entry.layout.is_rtl() {
                        (left + m.hanging_advance, right)
                    } else {
                        (left, right - m.hanging_advance)
                    };
                    let [x0, y0, x1, y1] = [left, top, right.max(left), bottom].map(f64::from);
                    let bounds =
                        logical_rect(&entry.layout, origin, BoundingBox::new(x0, y0, x1, y1));
                    let range = line.text_range();
                    (
                        entry
                            .map
                            .as_ref()
                            .map_or_else(|| range.clone(), |map| map.source_range(range.clone())),
                        bounds,
                    )
                })
            })
    }

    /// Full logical text runs with character geometry relative to the node's layout box.
    /// Private text never leaves the text cache through this projection.
    pub fn semantic_runs(&mut self, tree: &UiTree, id: NodeId) -> Option<Vec<SemanticTextRun>> {
        self.semantic_runs_since(tree, id, None)?.1
    }

    /// Returns no run payload when the previous layout and its local placement still match.
    pub fn semantic_runs_since(
        &mut self,
        tree: &UiTree,
        id: NodeId,
        previous: Option<SemanticRunStamp>,
    ) -> Option<(SemanticRunStamp, Option<Vec<SemanticTextRun>>)> {
        if tree
            .surface_ancestors(id)
            .any(|ancestor| !tree.eligibility(ancestor).is_a11y_projected())
        {
            return None;
        }
        let outer = tree.bounds(id).unwrap_or_default();
        let (entry, content) = self.geometry(tree, id, false)?;
        let local_content = tree.local_content_bounds(id).unwrap_or_else(|| {
            Rect::new(
                content.x - outer.x,
                content.y - outer.y,
                content.width,
                content.height,
            )
        });
        let runs = (!entry.presentation.is_masked()).then(|| {
            let [x, y] = entry.local_origin(tree, id, local_content);
            let origin = Rect::new(x, y, local_content.width, local_content.height);
            let vertical = entry
                .editor_line(&entry.layout)
                .map(|line| line.content_vertical);
            let stamp = SemanticRunStamp {
                revision: entry.run_revision,
                origin,
                vertical,
            };
            (
                stamp,
                (previous != Some(stamp)).then(|| {
                    shape_runs(
                        &entry.text,
                        &entry.layout,
                        origin,
                        entry.map.as_deref(),
                        vertical,
                    )
                }),
            )
        });
        self.entries.discard_transient();
        runs
    }

    /// Inline box positions relative to the text content origin, in logical pixels.
    pub fn inline_boxes(
        &mut self,
        tree: &UiTree,
        id: NodeId,
    ) -> impl Iterator<Item = (u64, Rect)> + '_ {
        let has_edit = tree.text_edit(id).is_some();
        let presentation = tree.text_presentation(id);
        let reveal = tree.shaping_text_content(id).and_then(|content| {
            after_shape_limit(
                tree.text_layout_inputs(id).1,
                presentation,
                content.as_str(),
            )
        });
        self.geometry(tree, id, true)
            .filter(|(entry, _)| entry.rich.is_some())
            .into_iter()
            .flat_map(move |(entry, _)| {
                let preserve_text = entry.preserve_lines(has_edit, presentation.editable);
                let top_trim = entry.block(preserve_text).top_trim;
                entry
                    .inline_rects(preserve_text, reveal)
                    .map(move |(slot, rect)| (slot, rect.translated([0.0, -top_trim])))
            })
    }

    fn link_at(&mut self, tree: &UiTree, id: NodeId, local_point: [f32; 2]) -> Option<RichSpanHit> {
        let result = (|| {
            if !tree.has_painted_text_branch(id) {
                return None;
            }
            let outer = tree.bounds(id)?;
            let point = [outer.x + local_point[0], outer.y + local_point[1]];
            let [surface_x, surface_y] = tree.node_to_surface(id)?.point(point)?;
            if !tree.clip_in_surface(id)?.contains(surface_x, surface_y) {
                return None;
            }
            let (_, style) = tree.text_layout_inputs(id);
            let presentation = tree.text_presentation(id);
            let (entry, bounds) = self.geometry(tree, id, true)?;
            let rich = entry.rich.as_ref()?;
            let keep_full =
                entry.preserve_lines(tree.text_edit(id).is_some(), presentation.editable);
            let axes = text_clip_axes(tree, id, bounds, (style, presentation), entry).0;
            let [origin_x, origin_y] = entry.projected_origin(tree, id, bounds);
            if axes != [false; 2] {
                let mut clip = tree.padding_clip(id, outer, axes);
                if axes[1] {
                    entry.restore_trimmed_ink(
                        &mut clip,
                        bounds,
                        origin_y,
                        presentation.editable,
                        tree.text_snap(id),
                    );
                }
                if !clip.resolve(tree.text_snap(id)).contains(point) {
                    return None;
                }
            }
            let scale = entry.layout.scale();
            let [x, y] = [(point[0] - origin_x) * scale, (point[1] - origin_y) * scale];
            let marker = (!keep_full)
                .then(|| entry.ellipsis.as_deref().map(TextLayout::width))
                .flatten();
            let limit = entry.style.max_lines.filter(|_| !keep_full);
            let width = entry.line_width.flatten().map(f32::from_bits);
            let reveal = after_shape_limit(style, presentation, &entry.text);
            for (line, cut) in display_lines(
                &entry.layout,
                (&entry.text, entry.map.as_deref()),
                limit,
                width,
                marker,
                entry.style.text_overflow,
            ) {
                let metrics = line.metrics();
                if y < metrics.block_min_coord || y >= metrics.block_max_coord {
                    continue;
                }
                let (x, shift) = match cut.as_ref() {
                    Some(cut) => cut.parts.iter().find_map(|part| {
                        part.inline
                            .contains(&(x - part.dx))
                            .then_some((x - part.dx, part.dx))
                    })?,
                    None => (x, 0.0),
                };
                let (cluster, _) = Cluster::from_point_exact(&entry.layout, x, y)?;
                let start = cluster.visual_offset()?;
                if !(start..start + cluster.advance()).contains(&x) {
                    return None;
                }
                if let Some(limit) = reveal
                    && entry.map.as_ref().map_or(cluster.text_range().end, |map| {
                        map.source_end(cluster.text_range().end)
                    }) > limit
                {
                    return None;
                }
                let byte = cluster.text_range().start;
                let byte = entry.map.as_ref().map_or(byte, |map| map.source_byte(byte));
                return rich.spans.iter().rev().find_map(|span| {
                    let link_id = span.link_id.as_ref()?;
                    if !span.range.contains(&byte) || rich.text.get(span.range.clone()).is_none() {
                        return None;
                    }
                    Some(RichSpanHit {
                        span: RichSpan {
                            range: span.range.clone(),
                            link_id: link_id.clone(),
                        },
                        bounds: Rect::new(
                            origin_x - outer.x + (start + shift) / scale,
                            origin_y - outer.y + metrics.block_min_coord / scale,
                            cluster.advance() / scale,
                            (metrics.block_max_coord - metrics.block_min_coord) / scale,
                        ),
                    })
                });
            }
            None
        })();
        self.entries.discard_transient();
        result
    }

    accessors! {
        /// Creates a text layout cache using the default entry budget.
        pub fn new() -> Self = Self::default();
        /// Process-unique namespace for the local font IDs issued by this cache.
        pub fn font_namespace(&self) -> u64 = self.font_namespace;
        /// Monotonic revision bumped whenever font sources, fallback configuration, or the
        /// dictionary provider change.
        pub fn font_db_rev(&self) -> u64 = self.shaper.font_db_rev;
        /// Returns the font namespace and revision needed to interpret this cache's glyph keys.
        /// Interning more instances preserves this scope. Capture a fresh snapshot after extraction.
        pub fn font_scope(&self) -> FontScope = FontScope { namespace: self.font_namespace, revision: self.shaper.font_db_rev };
        /// Resolves a font id issued by this cache for glyph rasterization.
        pub fn font(&self, font_id: u32) -> Option<&GlyphFont> = self.shaper.instances.get(font_id as usize);
        /// Releases the retained layout for this exact tree and node.
        pub fn remove(&mut self, key: (TreeId, NodeId)) -> () = {
            self.entries.remove(key);
            self.placeholders.remove(key);
            self.measured.remove(key);
            self.sync_entry_budget();
        };
        /// Accesses the font database for registration and fallback configuration.
        /// Existing layouts are invalidated on their next use. Direct collection edits
        /// are transient and cannot be replayed when a set is replaced or unmounted.
        pub fn font_collection_mut(&mut self) -> &mut Collection = {
            self.clear_measured();
            self.shaper.invalidate_font_sources();
            &mut self.shaper.fonts.collection
        };
        /// Borrows the font configuration without invalidating any cached layouts.
        pub fn font_collection(&self) -> &Collection = &self.shaper.fonts.collection;
        /// Peeks at glyphs matching the current text, style, width, scale, and font revision.
        /// [`Self::shape_glyph_runs`] refreshes stale glyphs on demand.
        pub fn glyphs(
            &self, key: (TreeId, NodeId), text: &str, style: ResolvedTextStyle<'_>, max_width: Option<f32>, scale: f32,
        ) -> Option<&[PositionedGlyph]> = {
            let entry = self.entries.get(key)?;
            let mut variations = FontVariationSettings::new();
            let (style, scale) = display_shaping_style(style, false).normalized(scale, &mut variations);
            let available = max_width.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite);
            let width = entry.width_key(max_width, entry.scale());
            (entry.glyph_key == Some((width, false)) && entry.rich.is_none()
                && entry.presentation == TextPresentation::default()
                && entry.numeric.is_none_or(|line| line.fits(style, available))
                && entry.matches(text, None, style, scale, self.shaper.font_db_rev)).then_some(&entry.glyphs)
        };
        /// Returns the visual-order glyphs for a node at `max_width` in logical pixels.
        ///
        /// Each [`PositionedGlyph`]'s `(x, y)` is the **pen/baseline origin** in logical y-down pixels
        /// relative to the text node's top-left corner (matching `parley::GlyphRun::positioned_glyphs`).
        /// [`GlyphKey::size_px_q4`] uses quantized physical pixel sizes.
        pub fn shape_glyph_runs(
            &mut self, key: (TreeId, NodeId), text: &str, style: ResolvedTextStyle<'_>,
            max_width: Option<f32>, scale: f32,
        ) -> &[PositionedGlyph] = &self.shape(key, text.into(), style, (max_width, scale), TextPresentation::default(), (ShapePurpose::Display, false)).glyphs;
        pub(crate) fn may_paint(&self, tree: &UiTree, (id, outer): (NodeId, Rect), offset: [f32; 2], clip: Rect,
            (scale, root_font_size, snap): (f32, f32, Option<PixelSnap>),
        ) -> bool = {
            let Some(TextContent::Plain(value)) = tree.shaping_text_content(id) else { return true; };
            let (bounds, style) = tree.text_layout_inputs_at(id, outer, root_font_size);
            let y = bounds.y + offset[1];
            let margin = 2.0 * style.font_size.max(DEFAULT_ROOT_FONT_SIZE)
                + style.shadow.map_or(0.0, |shadow| shadow.offset[1].abs().max(0.0))
                + style.stroke.map_or(0.0, |stroke| stroke.width.max(0.0) * 0.5)
                + tree.glyph_modifier_displacement(id)
                + tree.glyph_effect(style).map_or(0.0, |sample| sample.effect.displacement());
            if y - margin >= clip.y + clip.height { return false; }
            // Above the clip, multiline text may extend below its allocated box.
            let raw_presentation = tree.display_presentation(id);
            let edit = tree.text_edit(id);
            let style = display_shaping_style(style, raw_presentation.editable);
            let mut variations = FontVariationSettings::new();
            let (style, scale) = raw_presentation.shaping_style(style).normalized(scale, &mut variations);
            let presentation = raw_presentation.shaping_key();
            let align = tree.text_alignment(id, edit, tree.authored_semantics(id));
            let private_fingerprint = presentation
                .revealed
                .then(|| self.shaper.private_fingerprint(value));
            if let Some(entry) = self.entries.get((tree.id(), id)).filter(|entry| {
                entry.presentation == presentation
                    && entry.matches(value, private_fingerprint, style, scale, self.font_db_rev())
                    && entry.line_width == Some(entry.width_key(Some(bounds.width), scale))
                    && entry.numeric.is_none_or(|line| line.fits(style, AvailableSpace::Definite(bounds.width)))
            }) {
                let origin = entry.origin(align, bounds, [0.0; 2], snap, edit.is_some());
                return origin[1] + offset[1] + entry.height() + margin > clip.y;
            }
            if raw_presentation == TextPresentation::default()
                && edit.is_none()
                && self.trees.get(&tree.id()).and_then(|input| input.isolates.get(&id)).is_none()
                && let Some(input) = MeasureInput::new(TextContent::Plain(value), style, scale, self.font_db_rev(), &mut FontVariationSettings::new())
                && let Some(measured) = self.measured.get((tree.id(), id)).filter(|entry| entry.matches(input))
                && let Some(size) = measured.metrics.get(AvailableSpace::Definite(bounds.width), input.scale)
            {
                let block = size.first_line.map_or_else(
                    || TextBlock { height: size.size.1, top_trim: 0.0 },
                    |first| first.block,
                );
                let origin = align.origin(bounds, [0.0; 2], snap, block, false);
                return origin[1] + offset[1] + size.size.1 + block.top_trim + margin > clip.y;
            }
            true
        };
    }

    /// Measures a Taffy probe in logical pixels at `scale` physical pixels per logical pixel.
    pub fn measure_intrinsic<'a>(
        &mut self,
        key: (TreeId, NodeId),
        content: impl Into<TextContent<'a>>,
        style: ResolvedTextStyle<'_>,
        available_width: AvailableSpace,
        scale: f32,
    ) -> (f32, f32) {
        let content = content.into();
        // This low-level probe has no tree reference. Respect an installed editor's
        // sharing policy and retain its line layout while probing another width.
        let exclusive = self
            .entries
            .get(key)
            .is_some_and(|entry| !entry.shareable && entry.rich.is_none());
        if !exclusive
            && let Some(size) = self.measure_plain(key, content, style, available_width, scale)
        {
            return size.size;
        }
        self.measure_presented(
            key,
            content,
            style,
            (available_width, scale),
            TextPresentation::default(),
            (false, exclusive, false),
        )
        .size
    }

    fn measure_plain(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        available_width: AvailableSpace,
        scale: f32,
    ) -> Option<MeasuredText> {
        if self.measured.budget() == 0 {
            return None;
        }
        let isolates = self
            .trees
            .get(&key.0)
            .and_then(|input| input.isolates.get(&key.1));
        let style = display_shaping_style(style, false);
        let mut variations = FontVariationSettings::new();
        let input = MeasureInput::new(content, style, scale, self.font_db_rev(), &mut variations)
            .filter(|_| isolates.is_none());
        let Some(input) = input else {
            self.entries.discard_transient();
            if self.measured.remove(key).is_some() {
                self.sync_entry_budget();
            }
            return None;
        };
        let mut metrics = self
            .measured
            .get(key)
            .filter(|entry| entry.matches(input))
            .map_or_else(Default::default, |entry| entry.metrics);
        if let Some(size) = metrics.get(available_width, input.scale) {
            self.entries.discard_transient();
            self.measured.touch(key);
            return Some(size);
        }

        let template = if measured::MeasuredTemplates::eligible(input) {
            let index = self.shaper.templates.find(input);
            if let Some(i) = index
                && let Some(size) = self.shaper.templates.get(i, available_width, &mut metrics)
            {
                self.entries.discard_transient();
                return Some(size);
            }
            (index.is_some()
                || self
                    .shaper
                    .equivalent_digits(key, input.text, input.style, input.scale))
            .then_some(index)
        } else {
            None
        };
        // Equivalent counters share metrics without retaining a shape per spelling.
        let home = if template.is_some() {
            None
        } else {
            self.shaper
                .short_layouts
                .slot(input.text, input.style, input.scale)
        };
        if let Some(shared) = home.and_then(|slot| {
            self.shaper
                .short_layouts
                .find(slot, input.text, input.style, input.scale)
        }) {
            metrics.merge(shared.metrics);
            if let Some(size) = metrics.get(available_width, input.scale) {
                self.entries.discard_transient();
                MeasuredEntry::store(&mut self.measured, key, input, metrics);
                self.sync_entry_budget();
                return Some(size);
            }
        }
        let resident = self.entries.get(key).is_some();
        let entry = if resident {
            self.entries.begin(key)
        } else {
            self.entries.discard_transient();
            // This buffer rotates between unrelated keys. Its last occupant is
            // not evidence of a frequently changing label on the current node.
            let scratch = self.measure_scratch.get_or_insert_with(Default::default);
            scratch.changing_misses = 0;
            scratch
        };
        self.shaper.prepare(
            key,
            entry,
            content,
            (input.style, input.scale),
            (
                TextPresentation::default(),
                PrepareUse {
                    home: Some(home),
                    shared: true,
                    numeric_width: Some(available_width),
                },
            ),
            || None,
        );
        if metrics.single_line.is_none() {
            metrics.single_line = self.shaper.measure_single_line(entry);
        }
        if template.is_some() && entry.numeric.is_none() {
            for mode in [AvailableSpace::MinContent, AvailableSpace::MaxContent] {
                if metrics.get(mode, input.scale).is_none() {
                    metrics.record(mode, self.shaper.measure(entry, mode));
                }
            }
        }
        let size = self.shaper.measure(entry, available_width);
        metrics.record(available_width, size);
        let mut wrapped = None;
        if let AvailableSpace::Definite(width) = available_width
            && entry.numeric.is_none()
        {
            let key = entry.width_key(Some(width), input.scale);
            let layout = if entry.line_width == Some(key) {
                Some(&entry.layout)
            } else {
                entry
                    .probe
                    .as_ref()
                    .filter(|probe| probe.width == key)
                    .map(|probe| &probe.layout)
            };
            if let Some(layout) = layout
                && let Some(range) = measured::SameLines::new(layout, key, input.style)
            {
                metrics.same_lines = Some((range, size));
                wrapped = Some((layout, key));
            }
        }
        if let Some(shared) = home.and_then(|slot| {
            self.shaper
                .short_layouts
                .find(slot, input.text, input.style, input.scale)
        }) {
            if let Some((layout, width)) = wrapped {
                shared.layout = Arc::clone(layout);
                shared.width = width;
            }
            shared.metrics = metrics;
        }
        if let Some(index) = template {
            self.shaper
                .templates
                .store(index, input, available_width, size, metrics);
        }
        let stored = if metrics.same_lines.is_some()
            || metrics.single_line.is_some()
            || metrics.intrinsic.iter().any(Option::is_some)
        {
            MeasuredEntry::store(&mut self.measured, key, input, metrics)
        } else {
            self.measured.remove(key);
            false
        };
        let reusable = stored && metrics.get(available_width, input.scale).is_some();
        if resident {
            self.entries.finish_at_budget(key, self.entry_budget());
            self.entries.discard_transient();
        } else if !reusable {
            // Width-sensitive or rejected probes keep their normal shape and alternate line layout.
            if let Some(entry) = self.measure_scratch.take() {
                self.sync_entry_budget();
                let bytes = entry.estimated_bytes();
                self.entries.insert(key, entry, bytes);
            } else {
                self.sync_entry_budget();
            }
        } else {
            if entry.estimated_bytes() > MEASURE_SCRATCH_BUDGET - size_of::<CachedTextLayout>() {
                self.measure_scratch = None;
            }
            self.sync_entry_budget();
        }
        Some(size)
    }

    fn measure_presented(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        (available_width, scale): (AvailableSpace, f32),
        presentation: TextPresentation,
        (placeholder, has_editor, has_overlay): (bool, bool, bool),
    ) -> MeasuredText {
        let style = display_shaping_style(style, presentation.editable);
        let entries = if placeholder {
            &mut self.placeholders
        } else {
            &mut self.entries
        };
        let entry = entries.begin(key);
        let usage = PrepareUse {
            home: None,
            shared: !placeholder && !has_editor && !has_overlay,
            numeric_width: (!placeholder && !has_editor && !has_overlay).then_some(available_width),
        };
        self.shaper.prepare(
            key,
            entry,
            content,
            (style, scale),
            (presentation, usage),
            || {
                if placeholder {
                    None
                } else {
                    self.trees.get(&key.0)?.isolates.get(&key.1)
                }
            },
        );
        let size = self.shaper.measure(entry, available_width);
        entries.finish(key);
        entries.discard_transient();
        size
    }

    pub(crate) fn measure_leaf(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        (width, scale): (AvailableSpace, f32),
        (presentation, placeholder, has_editor, has_overlay): (
            TextPresentation,
            Option<&str>,
            bool,
            bool,
        ),
    ) -> ((f32, f32), Option<FirstLine>) {
        if !has_editor
            && !has_overlay
            && placeholder.is_none()
            && presentation == TextPresentation::default()
        {
            if let Some(size) = self.measure_plain(key, content, style, width, scale) {
                return (size.size, size.first_line);
            }
        } else if self.measured.remove(key).is_some() {
            self.sync_entry_budget();
        }
        if presentation.is_private() {
            // Intrinsic layout depends on public editor metrics and the authored hint.
            // Keep this probe in the placeholder cache so it leaves the editor geometry intact.
            let baseline = self.measure_presented(
                key,
                placeholder.unwrap_or_default().into(),
                style,
                (width, scale),
                TextPresentation {
                    mask: None,
                    revealed: false,
                    ..presentation
                },
                (true, has_editor, has_overlay),
            );
            return (baseline.size, baseline.first_line);
        }
        let draft = self.measure_presented(
            key,
            content,
            style,
            (width, scale),
            presentation,
            (false, has_editor, has_overlay),
        );
        let Some(hint) = placeholder else {
            return (draft.size, draft.first_line);
        };
        let hint = self.measure_presented(
            key,
            hint.into(),
            style,
            (width, scale),
            TextPresentation {
                mask: None,
                ..presentation
            },
            (true, has_editor, has_overlay),
        );
        (
            (hint.size.0.max(draft.size.0), hint.size.1.max(draft.size.1)),
            hint.first_line.or(draft.first_line),
        )
    }

    fn shape(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        (max_width, scale): (Option<f32>, f32),
        presentation: TextPresentation,
        (purpose, track_source_groups): (ShapePurpose, bool),
    ) -> &CachedTextLayout {
        self.shape_with_overlay(
            key,
            content,
            style,
            (max_width, scale),
            presentation,
            (purpose, track_source_groups, false),
        )
    }

    fn shape_with_overlay(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        (max_width, scale): (Option<f32>, f32),
        presentation: TextPresentation,
        (purpose, track_source_groups, has_overlay): (ShapePurpose, bool, bool),
    ) -> &CachedTextLayout {
        let style = display_shaping_style(style, presentation.editable);
        let placeholder = purpose == ShapePurpose::Placeholder;
        if (purpose != ShapePurpose::Display
            || presentation != TextPresentation::default()
            || matches!(content, TextContent::Rich(_))
            || has_overlay)
            && self.measured.remove(key).is_some()
        {
            self.sync_entry_budget();
        }
        let entries = if placeholder {
            &mut self.placeholders
        } else {
            &mut self.entries
        };
        let entry = entries.begin(key);
        let usage = PrepareUse {
            home: None,
            // Reveal groups are derived from the shape and retained per node.
            // An after-shaping reveal changes glyph emission only.
            shared: purpose == ShapePurpose::Display && !has_overlay,
            numeric_width: (purpose == ShapePurpose::Display
                && !track_source_groups
                && !has_overlay)
                .then(|| max_width.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite)),
        };
        let updated = self.shaper.prepare(
            key,
            entry,
            content,
            (style, scale),
            (presentation, usage),
            || {
                if placeholder {
                    None
                } else {
                    self.trees.get(&key.0)?.isolates.get(&key.1)
                }
            },
        );
        let scale = entry.scale();
        let modifier_unit = style
            .text_modifier_range
            .map(|modifier| modifier.unit)
            .filter(|_| !presentation.is_private());
        let width = entry.width_key(max_width, scale);
        let preserve_text = entry
            .preserve_lines(purpose == ShapePurpose::Edit, presentation.editable)
            && (entry.style.max_lines.is_some() || entry.style.text_overflow.is_ellipsis());
        let glyph_key = (width, preserve_text);
        let track_groups = track_source_groups || modifier_unit.is_some();
        let reuse_glyphs = entry.glyph_key == Some(glyph_key)
            && (entry.numeric.is_some()
                || (!track_groups || entry.has_reveal_groups)
                    && entry.modifier_unit == modifier_unit);
        if !updated && entry.line_width == Some(width) && reuse_glyphs {
            if has_overlay && !entry.overlay_map_valid {
                overlay_paint::rebuild_overlay_map(entry, width, preserve_text);
                return entries.finish(key);
            }
            return entries.finish_reused(key);
        }
        self.shaper.reflow(entry, width);
        if reuse_glyphs {
            if has_overlay && !entry.overlay_map_valid {
                overlay_paint::rebuild_overlay_map(entry, width, preserve_text);
            }
            return entries.finish(key);
        }
        if !preserve_text {
            self.shaper.prepare_ellipsis(key, entry, width);
        }
        entry.glyphs.clear();
        entry.runs.clear();
        entry.reveal_groups.clear();
        entry.overlay_map_valid = false;
        let decoration = entry.style.decoration;
        if !entry.paint_spans_valid {
            entry.paint_spans.rebuild(
                entry.rich.as_deref(),
                entry.map.as_deref(),
                entry.layout.text_len(),
            );
            entry.paint_spans_valid = true;
        }
        let paint_spans = &entry.paint_spans;
        let styled = !paint_spans.is_empty() || !decoration.line.is_empty();
        let track_clusters = track_groups || !paint_spans.is_empty();
        let editor_line = entry.editor_line(&entry.layout);
        let units = ModifierUnits::new(modifier_unit, &entry.text, entry.layout.lines().count());
        let mut append = |glyph_run: GlyphRun<'_, Brush>,
                          range: Range<usize>,
                          [dx, dy]: [f32; 2],
                          block: [f32; 2],
                          (groups, prior, marker_source, line): (
            &[VisualGroup],
            usize,
            Option<usize>,
            usize,
        )| {
            let run = glyph_run.run();
            let font_id = self.shaper.intern(run);
            let size_px_q4 = (run.font_size() * 16.0).round() as u16;
            let start = entry.glyphs.len();
            let mut glyphs = glyph_run.positioned_glyphs();
            let skipped = glyphs
                .by_ref()
                .take(range.start)
                .map(|glyph| glyph.advance)
                .sum::<f32>();
            let mut x = glyph_run.offset() + skipped + dx;
            let left = x;
            let mut append_span = |count, span| {
                let first = entry.glyphs.len();
                let mut advance = 0.0;
                entry
                    .glyphs
                    .extend(glyphs.by_ref().take(count).map(|glyph| {
                        advance += glyph.advance;
                        positioned_glyph(glyph, font_id, size_px_q4, [dx, dy], scale)
                    }));
                if styled && first < entry.glyphs.len() {
                    entry.runs.push(GlyphRunPaint::new(
                        &glyph_run,
                        first..entry.glyphs.len(),
                        [x, advance],
                        [dy, block[0], block[1]],
                        scale,
                        (decoration, span),
                    ));
                }
                x += advance;
            };
            if marker_source.is_some() || paint_spans.is_empty() {
                append_span(range.len(), Default::default());
            } else {
                paint_spans.split(groups, prior + range.start..prior + range.end, append_span);
            }
            if track_groups && start != entry.glyphs.len() {
                if let Some(marker_source) = marker_source {
                    entry.reveal_groups.push(RevealGroup {
                        glyphs: start..entry.glyphs.len(),
                        source_start: marker_source,
                        source_end: marker_source,
                        line_index: line,
                        x: left / scale..x / scale,
                        modifier_position: units.position(marker_source.saturating_sub(1), line),
                    });
                } else {
                    let first = prior + range.start;
                    let end = first + entry.glyphs.len() - start;
                    let index = groups.partition_point(|group| group.glyphs.end <= first);
                    for group in groups[index..]
                        .iter()
                        .take_while(|group| group.glyphs.start < end)
                    {
                        let source_start = entry
                            .map
                            .as_ref()
                            .map_or(group.text.start, |map| map.source_byte(group.text.start));
                        entry.reveal_groups.push(RevealGroup {
                            glyphs: start + group.glyphs.start.saturating_sub(first)
                                ..start + group.glyphs.end.min(end) - first,
                            source_start,
                            line_index: line,
                            source_end: entry
                                .map
                                .as_ref()
                                .map_or(group.text.end, |map| map.source_end(group.text.end))
                                .max(source_start),
                            x: (group.x.start + dx) / scale..(group.x.end + dx) / scale,
                            modifier_position: units.position(source_start, line),
                        });
                    }
                }
            }
        };
        let (limit, ellipsis) = if preserve_text {
            (None, None)
        } else {
            (entry.style.max_lines, entry.ellipsis.as_deref())
        };
        let mut groups = SmallVec::<[VisualGroup; 32]>::new();
        for (line_index, (line, cut)) in display_lines(
            &entry.layout,
            (&entry.text, entry.map.as_deref()),
            limit,
            width.map(f32::from_bits),
            ellipsis.map(TextLayout::width),
            entry.style.text_overflow,
        )
        .enumerate()
        {
            if track_clusters {
                groups.clear();
                groups.extend(visual_groups(line).filter(|group| !group.glyphs.is_empty()));
            }
            let metrics = line.metrics();
            let baseline = editor_line.map_or(metrics.baseline, |line| line.baseline);
            let dy = editor_line.map_or(0.0, |_| baseline - metrics.baseline);
            let marker = cut.as_ref().and_then(|cut| {
                let x = cut.marker_x?;
                let marker_line = ellipsis?.get(0)?;
                let y = baseline - marker_line.metrics().baseline;
                marker_line.items().find_map(|item| match item {
                    PositionedLayoutItem::GlyphRun(run) => Some((run, 0..usize::MAX, [x, y])),
                    PositionedLayoutItem::InlineBox(_) => None,
                })
            });
            let block = editor_line.map_or(
                [
                    metrics.content_block_min_coord,
                    metrics.content_block_max_coord,
                ],
                |line| line.content_vertical,
            );
            if let Some(cut) = cut {
                let marker_source = line.text_range().end;
                let marker_source = entry
                    .map
                    .as_ref()
                    .map_or(marker_source, |map| map.source_end(marker_source));
                for (index, part) in cut.parts.iter().enumerate() {
                    if index == 1
                        && let Some((run, range, offset)) = marker.clone()
                    {
                        append(
                            run,
                            range,
                            offset,
                            block,
                            (&[], 0, Some(marker_source), line_index),
                        );
                    }
                    if part.glyphs.is_empty() {
                        continue;
                    }
                    let mut prior = 0;
                    for item in line.items() {
                        let PositionedLayoutItem::GlyphRun(run) = item else {
                            continue;
                        };
                        let count = run.glyphs().count();
                        let range = part.glyph_range(prior, count);
                        if !range.is_empty() {
                            append(
                                run,
                                range,
                                [part.dx, dy],
                                block,
                                (&groups, prior, None, line_index),
                            );
                        }
                        prior += count;
                    }
                }
            } else {
                let mut prior = 0;
                for item in line.items() {
                    if let PositionedLayoutItem::GlyphRun(run) = item {
                        let count = if track_clusters {
                            run.glyphs().count()
                        } else {
                            0
                        };
                        append(
                            run,
                            0..if track_clusters { count } else { usize::MAX },
                            [0.0, dy],
                            block,
                            (&groups, prior, None, line_index),
                        );
                        prior += count;
                    }
                }
            }
        }
        entry.glyph_key = Some(glyph_key);
        entry.has_reveal_groups = track_groups;
        entry.modifier_unit = modifier_unit;
        if has_overlay {
            overlay_paint::rebuild_overlay_map(entry, width, preserve_text);
        }
        entries.finish(key)
    }

    pub(crate) fn paint(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        (id, outer, sample): (NodeId, Rect, Option<crate::spatial::ProjectedBox>),
        (content, scale, root_font_size, snap): (TextContent<'_>, f32, f32, Option<PixelSnap>),
        opacity: f32,
        out: &mut DrawList,
    ) {
        let (bounds, style) = tree.text_layout_inputs_at(id, outer, root_font_size);
        let visible = sample.map_or(bounds, |sample| {
            if sample.outer == outer {
                bounds
            } else {
                tree.content_in_box(id, sample.outer)
            }
        });
        let origin_for = |entry: &CachedTextLayout, scroll, editing, align| {
            if sample.is_none() {
                entry.origin(align, visible, scroll, snap, editing)
            } else {
                tree.presented_text_origin(id, sample, visible, |bounds, snap| {
                    entry.origin(align, bounds, scroll, snap, editing)
                })
            }
        };
        let glide_scale = sample.and_then(|sample| sample.glide).map(|_| scale);
        let edit = tree.text_edit(id);
        let semantic = tree.authored_semantics(id);
        let presentation = tree.display_presentation(id);
        let align = tree.text_alignment(id, edit, semantic);
        let fill = tree.node_foreground(id);
        let effect = tree.glyph_effect(style);
        let glyph_modifier = tree.text_glyph_modifier(id).filter(|modifier| {
            !(presentation.is_private() || modifier.is_animated() && tree.reduced_motion())
        });
        let time_seconds = tree.motion.text_effect_time.as_secs_f64();
        let reveal = after_shape_limit(
            style,
            presentation,
            match content {
                TextContent::Plain(text) => text,
                TextContent::Rich(rich) => &rich.text,
            },
        );
        let overlay = tree
            .text_decorations(id)
            .filter(|_| !presentation.is_private() && tree.has_active_text_decorations(id));
        let entry = self.shape_with_overlay(
            (tree.id(), id),
            content,
            style,
            (Some(bounds.width), scale),
            presentation,
            (
                if edit.is_some() {
                    ShapePurpose::Edit
                } else {
                    ShapePurpose::Display
                },
                reveal.is_some() || glyph_modifier.is_some(),
                overlay.is_some(),
            ),
        );
        let (axes, clip_y, edit_overflow) =
            text_clip_axes(tree, id, visible, (style, presentation), entry);
        if edit.is_none()
            && axes == [false; 2]
            && entry.runs.is_empty()
            && reveal.is_none()
            && style.inline_token_paints.is_empty()
            && overlay.is_none()
        {
            let origin = origin_for(entry, [0.0; 2], false, align);
            GlyphPaint {
                origin,
                gradient_bounds: entry.gradient_bounds(style, false),
                glide_scale,
                style,
                opacity,
                effect,
                glyph_modifier,
                time_seconds,
                modifier_groups: &entry.reveal_groups,
                private: presentation.is_private(),
            }
            .paint(out, &entry.glyphs, 0..entry.glyphs.len(), fill);
            self.entries.discard_transient();
            return;
        }
        let focused = edit.is_some() && tree.is_text_selection_visible(root, id);
        let document_range = tree.document_selected_byte_range(id);
        let selection_geometry = edit
            .filter(|edit| {
                focused
                    || document_range.is_some()
                    || (!edit.selection().is_empty()
                        && edit
                            .config()
                            .is_some_and(|config| !config.deselect_on_focus_loss))
            })
            .map(|edit| {
                let geometry = entry.edit_geometry(visible);
                let scroll = edit.project_scroll(&geometry, focused);
                (edit, geometry, scroll)
            });
        let [sx, sy] = selection_geometry
            .as_ref()
            .map_or([0.0; 2], |(_, _, scroll)| *scroll);
        let preserve = entry.preserve_lines(edit.is_some(), presentation.editable);
        let origin = origin_for(entry, [sx, sy], preserve, align);
        let placeholder = TextPresentation::placeholder(edit, semantic);
        let content_overflow =
            placeholder.is_some() || edit_overflow || presentation.editable && [sx, sy] != [0.0; 2];
        let clip_outer = sample.map_or(outer, |sample| sample.outer);
        let sample_clip = |shape| sample.map_or(shape, |sample| sample.clip(shape));
        let outer_clip = (axes != [false; 2]).then(|| {
            let mut clip = sample_clip(tree.padding_clip(id, clip_outer, axes));
            if axes[1] {
                entry.restore_trimmed_ink(
                    &mut clip,
                    visible,
                    origin[1],
                    presentation.editable,
                    sample.map_or(snap, |sample| sample.snap),
                );
            }
            clip
        });
        if let Some(shape) = outer_clip {
            out.push(DrawCmd::PushClip(fret_render::ClipShape::Box(shape)));
        }
        let content_clip = content_overflow
            .then(|| tree.text_content_clip(id, clip_outer, [true, clip_y]))
            .flatten()
            .map(sample_clip);
        if let Some(shape) = content_clip {
            out.push(DrawCmd::PushClip(fret_render::ClipShape::Box(shape)));
        }
        let active_selection = (focused || document_range.is_some()) && tree.window_has_focus(root);
        let selection_color = style
            .selection_color
            .map_or_else(
                || fill.modulate_alpha(if active_selection { 0.25 } else { 0.12 }),
                |color| color.modulate_alpha(if active_selection { 1.0 } else { 0.48 }),
            )
            .modulate_alpha(opacity);
        let caret_color = style.caret_color.unwrap_or(fill).modulate_alpha(opacity);
        let caret_visible = focused && tree.caret_is_visible(root, id);

        let paint_selection_only = |out: &mut DrawList| {
            let Some((edit, geometry, _)) = &selection_geometry else {
                return;
            };
            edit.paint_selection(
                (geometry, origin),
                selection_color,
                document_range.clone(),
                out,
            );
        };
        let paint_caret_and_ime = |out: &mut DrawList| {
            let Some((edit, geometry, _)) = &selection_geometry else {
                return;
            };
            edit.paint_caret_and_ime(
                (geometry, origin),
                caret_color,
                document_range.clone(),
                caret_visible,
                out,
            );
        };

        let gradient_bounds = entry.gradient_bounds(style, preserve);
        let overlay_visible = if overlay.is_some() {
            overlay_paint::ancestor_clip_in_text_plane(tree, root, id, visible, sample)
        } else {
            Some(visible)
        };

        if let Some(entry) = self.entries.just_finished((tree.id(), id)) {
            let glyph_paint = GlyphPaint {
                origin,
                gradient_bounds,
                glide_scale,
                style,
                opacity,
                effect,
                glyph_modifier,
                time_seconds,
                modifier_groups: &entry.reveal_groups,
                private: presentation.is_private(),
            };
            let vis_lines = overlay
                .and(entry.overlay_map.as_deref())
                .map(|map| overlay_paint::visible_overlay_lines(map, overlay_visible, origin))
                .unwrap_or(0..0);

            // Unified 5-layer draw order:
            // (1) line backgrounds & gutter stripes
            // (2) rich & overlay mark backgrounds
            // (3) selection highlight
            // (4) glyphs, decorations/underlines, inlays & inline prompts
            // (5) caret & IME composition markers on top
            if placeholder.is_none() {
                if let (Some(overlay), Some(map)) = (overlay, entry.overlay_map.as_deref()) {
                    overlay_paint::paint_overlay_lines(
                        entry,
                        map,
                        vis_lines.clone(),
                        overlay,
                        [clip_outer.x, clip_outer.width],
                        origin,
                        opacity,
                        out,
                    );
                }
                paint_entry_backgrounds(out, entry, &glyph_paint, reveal);
                if let (Some(overlay), Some(map)) = (overlay, entry.overlay_map.as_deref()) {
                    overlay_paint::paint_overlay_mark_backgrounds(
                        map,
                        vis_lines.clone(),
                        overlay,
                        origin,
                        opacity,
                        &mut self.overlay_active_marks,
                        out,
                    );
                }
                paint_selection_only(out);

                if let (Some(overlay), Some(map)) = (overlay, entry.overlay_map.as_deref())
                    && overlay.has_foreground_marks()
                {
                    if !vis_lines.is_empty() {
                        let vis_glyphs = map.lines[vis_lines.start].glyphs.start
                            ..map.lines[vis_lines.end - 1].glyphs.end;
                        if entry.runs.is_empty() {
                            for (range, _) in visible_glyphs(entry, vis_glyphs, reveal) {
                                overlay_paint::paint_glyph_range_with_overlay_fg(
                                    entry,
                                    map,
                                    vis_lines.clone(),
                                    range,
                                    fill,
                                    overlay,
                                    &mut self.overlay_active_marks,
                                    &glyph_paint,
                                    out,
                                );
                            }
                        } else {
                            let first_run = entry
                                .runs
                                .partition_point(|r| r.range.end <= vis_glyphs.start);
                            for run in &entry.runs[first_run..] {
                                if run.range.start >= vis_glyphs.end {
                                    break;
                                }
                                let base_color = run.color.unwrap_or(fill);
                                let clipped = run.range.start.max(vis_glyphs.start)
                                    ..run.range.end.min(vis_glyphs.end);
                                for (range, x) in visible_glyphs(entry, clipped, reveal) {
                                    overlay_paint::paint_glyph_range_with_overlay_fg(
                                        entry,
                                        map,
                                        vis_lines.clone(),
                                        range,
                                        base_color,
                                        overlay,
                                        &mut self.overlay_active_marks,
                                        &glyph_paint,
                                        out,
                                    );
                                    run.paint_marks(
                                        out,
                                        glyph_paint.origin,
                                        (
                                            base_color,
                                            glyph_paint.style.decoration.color,
                                            glyph_paint.style.decoration.style,
                                        ),
                                        glyph_paint.opacity,
                                        x.as_ref(),
                                    );
                                }
                            }
                        }
                    }
                } else {
                    paint_entry_glyphs_and_marks(out, entry, &glyph_paint, fill, reveal);
                }

                if let (Some(overlay), Some(map)) = (overlay, entry.overlay_map.as_deref()) {
                    overlay_paint::paint_overlay_underlines(
                        map,
                        vis_lines.clone(),
                        overlay,
                        origin,
                        fill,
                        opacity,
                        out,
                    );
                    if !overlay.inlays().is_empty() {
                        overlay_paint::paint_overlay_inlays(
                            &mut self.shaper,
                            entry,
                            map,
                            vis_lines,
                            overlay,
                            &glyph_paint,
                            out,
                        );
                    }
                }
                if !style.inline_token_paints.is_empty() && !presentation.is_private() {
                    paint_inline_prompts(
                        &mut self.shaper,
                        entry,
                        out,
                        style,
                        origin,
                        opacity,
                        (edit.is_some(), reveal),
                    );
                }
                paint_caret_and_ime(out);
            }
        }
        if let Some(hint) = placeholder {
            let hint = self.shape(
                (tree.id(), id),
                hint.into(),
                style,
                (Some(bounds.width), scale),
                TextPresentation {
                    mask: None,
                    revealed: false,
                    ..presentation
                },
                (ShapePurpose::Placeholder, glyph_modifier.is_some()),
            );
            let origin = origin_for(hint, [sx, sy], false, align);
            let (hint_fill, hint_opacity) = style
                .placeholder_color
                .map_or((fill, opacity * 0.55), |color| (color, opacity));
            paint_entry(
                out,
                hint,
                GlyphPaint {
                    origin,
                    gradient_bounds: hint.gradient_bounds(style, false),
                    glide_scale,
                    style,
                    opacity: hint_opacity,
                    effect,
                    glyph_modifier,
                    time_seconds,
                    modifier_groups: &hint.reveal_groups,
                    private: presentation.is_private(),
                },
                hint_fill,
                None,
            );
            self.placeholders.discard_transient();
            paint_selection_only(out);
            paint_caret_and_ime(out);
        }
        if content_clip.is_some() {
            out.push(DrawCmd::PopClip);
        }
        if outer_clip.is_some() {
            out.push(DrawCmd::PopClip);
        }
        self.entries.discard_transient();
    }
}

struct ModifierUnits {
    ranges: SmallVec<[Range<usize>; 32]>,
    lines: Option<usize>,
}

impl ModifierUnits {
    fn new(unit: Option<TextModifierUnit>, text: &str, line_count: usize) -> Self {
        let mut ranges = SmallVec::new();
        match unit {
            Some(TextModifierUnit::Char) => ranges.extend(
                super::reveal::reveal_grapheme_indices(text)
                    .map(|(byte, cluster)| byte..byte + cluster.len()),
            ),
            Some(TextModifierUnit::Word) => ranges.extend(
                text.unicode_word_indices()
                    .map(|(byte, word)| byte..byte + word.len()),
            ),
            _ => {}
        }
        Self {
            ranges,
            lines: (unit == Some(TextModifierUnit::Line)).then_some(line_count),
        }
    }

    fn position(&self, byte: usize, line: usize) -> f32 {
        if let Some(count) = self.lines {
            return (line as f32 + 0.5) / count.max(1) as f32;
        }
        let unit = self.ranges.partition_point(|range| range.end <= byte);
        if self
            .ranges
            .get(unit)
            .is_some_and(|range| range.contains(&byte))
        {
            (unit as f32 + 0.5) / self.ranges.len() as f32
        } else {
            f32::NAN
        }
    }
}

impl UiTree {
    /// Returns the topmost link span covering a point relative to the node's layout box.
    ///
    /// Coordinates are logical pixels before the node's visual transform.
    pub fn text_link_at(
        &self,
        id: NodeId,
        local_point: [f32; 2],
        cache: &mut TextLayoutCache,
    ) -> Option<SmolStr> {
        self.hit_test_rich_span(id, local_point, cache)
            .map(|hit| hit.span.link_id)
    }

    /// Hits a shaped glossary span in the node's logical coordinates before its visual transform.
    pub fn hit_test_rich_span(
        &self,
        id: NodeId,
        point: [f32; 2],
        cache: &mut TextLayoutCache,
    ) -> Option<RichSpanHit> {
        cache.link_at(self, id, point)
    }
}

fn after_shape_limit(
    style: ResolvedTextStyle<'_>,
    presentation: TextPresentation,
    text: &str,
) -> Option<usize> {
    if presentation.reveal_allowed() && style.visible_chars_mode == VisibleCharsMode::AfterShaping {
        style.reveal_limit(text)
    } else {
        None
    }
}

fn text_clip_axes(
    tree: &UiTree,
    id: NodeId,
    bounds: Rect,
    (style, presentation): (ResolvedTextStyle<'_>, TextPresentation),
    entry: &CachedTextLayout,
) -> ([bool; 2], bool, bool) {
    let mut axes = tree.styles.clip_axes(id);
    let editor_line = entry.editor_line(&entry.layout);
    let scale = entry.scale();
    let full_width = entry
        .numeric
        .map_or_else(|| entry.layout.full_width(), |line| line.advance);
    let horizontal_overflow = entry.ellipsis.is_some()
        || full_width > bounds.width * scale + LAYOUT_WIDTH_FLOAT_TOLERANCE;
    let untrimmed_height =
        editor_line.map_or_else(|| entry.height(), |line| line.untrimmed_height / scale);
    let trimmed = editor_line.map_or(entry.cap_trim.is_some(), |line| {
        line.block.height < untrimmed_height
    });
    let vertical_overflow = if trimmed {
        entry
            .block(entry.preserve_lines(tree.text_edit(id).is_some(), presentation.editable))
            .height
            > bounds.height
    } else {
        untrimmed_height > bounds.height
    };
    let overflow = horizontal_overflow || vertical_overflow;
    let trim_exposes_ink = trimmed && !vertical_overflow && untrimmed_height > bounds.height;
    let clip_y = !entry.presentation.single_line || !trim_exposes_ink;
    let edit_viewport = presentation.editable;
    if edit_viewport {
        axes[0] = true;
        axes[1] |= clip_y;
    } else if axes == [false; 2]
        && overflow
        && (style.max_lines.is_some()
            || (!style.wraps() || style.text_overflow.is_ellipsis())
                && (entry.numeric.is_some() || line_count(&entry.layout, None) == 1))
    {
        axes = [true, !trimmed || vertical_overflow];
    }
    (axes, clip_y, edit_viewport && overflow)
}

fn paint_entry_backgrounds(
    out: &mut DrawList,
    entry: &CachedTextLayout,
    glyph_paint: &GlyphPaint<'_>,
    reveal: Option<usize>,
) {
    for run in &entry.runs {
        if let Some((rect, color)) = run.background {
            for (_, x) in visible_glyphs(entry, run.range.clone(), reveal) {
                if let Some(rect) = run_paint::restrict_x(rect, x.as_ref()) {
                    super::paint_mark(
                        out,
                        rect.translated(glyph_paint.origin),
                        color.modulate_alpha(glyph_paint.opacity),
                    );
                }
            }
        }
    }
}

fn paint_entry_glyphs_and_marks(
    out: &mut DrawList,
    entry: &CachedTextLayout,
    glyph_paint: &GlyphPaint<'_>,
    fill: fret_render::Color,
    reveal: Option<usize>,
) {
    if entry.runs.is_empty() {
        for (range, _) in visible_glyphs(entry, 0..entry.glyphs.len(), reveal) {
            glyph_paint.paint(out, &entry.glyphs, range, fill);
        }
    }
    for run in &entry.runs {
        let fill = run.color.unwrap_or(fill);
        for (range, x) in visible_glyphs(entry, run.range.clone(), reveal) {
            glyph_paint.paint(out, &entry.glyphs, range, fill);
            run.paint_marks(
                out,
                glyph_paint.origin,
                (
                    fill,
                    glyph_paint.style.decoration.color,
                    glyph_paint.style.decoration.style,
                ),
                glyph_paint.opacity,
                x.as_ref(),
            );
        }
    }
}

fn paint_entry(
    out: &mut DrawList,
    entry: &CachedTextLayout,
    glyph_paint: GlyphPaint<'_>,
    fill: fret_render::Color,
    reveal: Option<usize>,
) {
    paint_entry_backgrounds(out, entry, &glyph_paint, reveal);
    paint_entry_glyphs_and_marks(out, entry, &glyph_paint, fill, reveal);
}

fn visible_glyphs(
    entry: &CachedTextLayout,
    range: Range<usize>,
    reveal: Option<usize>,
) -> impl Iterator<Item = (Range<usize>, Option<Range<f32>>)> + '_ {
    let mut whole = reveal.is_none().then_some((range.clone(), None));
    let start = reveal.map_or(0, |_| {
        entry
            .reveal_groups
            .partition_point(|group| group.glyphs.end <= range.start)
    });
    let mut groups = entry.reveal_groups[start..]
        .iter()
        .take_while(move |group| group.glyphs.start < range.end)
        .filter(move |group| reveal.is_some_and(|limit| group.source_end <= limit))
        .peekable();
    std::iter::from_fn(move || {
        if let Some(whole) = whole.take() {
            return Some(whole);
        }
        reveal?;
        let first = groups.next()?;
        let mut end = first.glyphs.end;
        let mut x = first.x.clone();
        while let Some(group) = groups.next_if(|group| group.glyphs.start == end) {
            end = group.glyphs.end;
            x.start = x.start.min(group.x.start);
            x.end = x.end.max(group.x.end);
        }
        Some((
            first.glyphs.start.max(range.start)..end.min(range.end),
            Some(x),
        ))
    })
}

impl GlyphFont {
    /// Stable content identity of the instance at interning time.
    /// Mutating the public fields of a clone does not recompute this key.
    pub fn instance_key(&self) -> FontInstanceKey {
        self.instance_key
    }

    pub(super) fn source(&self) -> FontSource<'_> {
        FontSource {
            data: self.face.data.data(),
            index: self.face.index,
            normalized_coords: &self.normalized_coords,
            embolden: self.synthesis.embolden(),
            skew_degrees: self.synthesis.skew(),
        }
    }
}

impl FontResolver for TextLayoutCache {
    fn resolve_font(&self, id: u32) -> Option<FontSource<'_>> {
        self.font(id).map(GlyphFont::source)
    }
    fn resolve_font_key(&self, id: u32) -> Option<FontInstanceKey> {
        self.font(id).map(GlyphFont::instance_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NodeKind, NodeStyle,
        paint::{PaintCache, extract_draw_list},
    };

    #[test]
    fn character_modifier_samples_joined_slots_as_single_units() {
        let slot = crate::text::RichToken::JOINED_SLOT;
        let text = format!("A{slot}{slot}後");
        let units = ModifierUnits::new(Some(TextModifierUnit::Char), &text, 1);
        assert_eq!(units.ranges.as_slice(), &[0..1, 1..10, 10..19, 19..22]);
        for (index, range) in units.ranges.iter().enumerate() {
            for byte in range.clone() {
                assert_eq!(units.position(byte, 0), (index as f32 + 0.5) / 4.);
            }
        }
    }

    #[test]
    fn instance_hash_canonicalizes_signed_zero_and_nan_payloads() {
        assert_eq!(canonical_float_bits(-0.), canonical_float_bits(0.));
        assert_eq!(
            canonical_float_bits(f32::from_bits(0xffc0_0123)),
            f32::NAN.to_bits()
        );
        assert_eq!(canonical_float_bits(-12.5), (-12.5f32).to_bits());
    }

    // The Inter numeric glyph subset retains its variable axes and OpenType features.
    fn inter_variable_font() -> Vec<u8> {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/InterVariable-subset.ttf"
        ))
        .unwrap()
    }

    #[test]
    fn password_reveal_keeps_private_routes_and_releases_unmasked_geometry() {
        use crate::{
            ChangeSource, DirtyFlags, ImePurpose,
            observe::SnapshotMode,
            semantics::{LiveRegion, SemanticsFlags, SemanticsNode},
            text::TextEditConfig,
        };

        let mut tree = UiTree::new();
        let id = tree.spawn(
            NodeKind::Text(Default::default()),
            NodeStyle::default().with(|style| style.focus_mode = crate::FocusMode::All),
        );
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.flags = SemanticsFlags::SECRET;
            })))
            .unwrap();
        let mut config = TextEditConfig::default();
        tree.set_text_input(id, Some(config));
        tree.set_bounds(id, Rect::new(0.0, 0.0, 220.0, 40.0));
        assert!(tree.set_focus_in(id, id));
        tree.set_text_glyph_modifier(
            id,
            Some(
                crate::text::TextGlyphModifier::new(|_| panic!("secret callback"))
                    .with_animated(true),
            ),
        )
        .unwrap();
        let password = "Secret7!";
        assert!(tree.insert_text(id, id, password, ChangeSource::Keyboard));
        assert!(tree.set_text_selection_utf16(id, [0, password.len()]));
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut announcements = tree.subscribe_a11y_announcements(id);
        let key = (tree.id(), id);
        let mut revealed_layout = std::sync::Weak::new();
        assert!(tree.display_presentation(id).is_masked());
        for reveal in [true, false] {
            tree.clear_dirty();
            config.reveal_masked = reveal;
            tree.set_text_input(id, Some(config));
            assert!(
                tree.dirty_flags(id)
                    .contains(DirtyFlags::LAYOUT | DirtyFlags::PAINT)
            );
            assert_eq!(tree.display_presentation(id).is_masked(), !reveal);
            assert!(!tree.has_text_effect_work());
            assert!(tree.text_presentation(id).is_masked());
            assert!(tree.semantic_flags(id).contains(SemanticsFlags::SECRET));
            if !reveal {
                cache.prune_removed(&tree);
            }
            assert!(revealed_layout.upgrade().is_none());
            cache.refresh_editor(&mut tree, id, id).unwrap();
            let edit = tree.text_edit(id).unwrap();
            assert_eq!(edit.draft(), password);
            assert!(!format!("{edit:?}").contains(password));
            assert!(!format!("{edit:#?}").contains(password));
            assert_eq!(edit.selection(), 0..password.len());
            if reveal {
                revealed_layout = edit
                    .geometry(|geometry, _| Arc::downgrade(&geometry.layout))
                    .unwrap();
                let shapes_before = cache.shaper.shapes;
                // Unchanged repaints reuse the revealed layout without reshaping.
                cache.refresh_editor(&mut tree, id, id).unwrap();
                assert_eq!(cache.shaper.shapes, shapes_before);
                let second = tree
                    .text_edit(id)
                    .unwrap()
                    .geometry(|geometry, _| Arc::downgrade(&geometry.layout))
                    .unwrap();
                assert!(revealed_layout.ptr_eq(&second));
                // Same-length edits to a revealed password still invalidate and reshape.
                let edited = "Secret8!";
                assert!(tree.set_text_selection_utf16(id, [0, password.len()]));
                assert!(tree.insert_text(id, id, edited, ChangeSource::Keyboard));
                cache.refresh_editor(&mut tree, id, id).unwrap();
                assert_eq!(cache.shaper.shapes, shapes_before + 1);
                assert!(tree.set_text_selection_utf16(id, [0, edited.len()]));
                assert!(tree.insert_text(id, id, password, ChangeSource::Keyboard));
                assert!(tree.set_text_selection_utf16(id, [0, password.len()]));
                cache.refresh_editor(&mut tree, id, id).unwrap();
                assert_eq!(cache.shaper.shapes, shapes_before + 2);
                revealed_layout = tree
                    .text_edit(id)
                    .unwrap()
                    .geometry(|geometry, _| Arc::downgrade(&geometry.layout))
                    .unwrap();
                let entry = cache.entries.get(key).unwrap();
                assert!(entry.text.is_empty());
                assert!(entry.presentation.revealed);
            } else {
                let entry = cache.entries.get(key).unwrap();
                assert!(entry.text.is_empty());
                assert!(entry.presentation.is_masked());
            }
            assert_eq!(
                tree.ime_query(id, &mut cache).unwrap().purpose,
                ImePurpose::Password
            );
            assert_eq!(tree.copy_selection(id), None);
            assert_eq!(tree.cut_selection(id, ChangeSource::Keyboard), None);
            tree.announce(id, password, LiveRegion::Polite);
            assert!(announcements.pull(&tree).is_empty());
            assert!(!format!("{:?}", tree.snapshot(SnapshotMode::Inspector)).contains(password));
            assert!(cache.semantic_runs(&tree, id).is_none());
            assert!(cache.semantic_lines(&tree, id).next().is_none());
            assert!(cache.full_text_metrics(&tree, id).is_none());
            assert!(
                cache
                    .visit_grapheme_carets(&tree, id, |_, _, _, _| panic!())
                    .is_none()
            );
        }
    }

    #[test]
    fn standalone_geometry_matches_retained_spaces_bidi_and_hard_breaks() {
        use crate::text::{
            Affinity, ParagraphShapeRequest, ShapedParagraph, TextDirection, WhiteSpace,
        };
        let mut tree = UiTree::new();
        let key = (tree.id(), tree.spawn(NodeKind::Box, NodeStyle::default()));
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        cache.register_font_bytes(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS);
        for text in ["a  b", "אב\nג", "אב\n", "אב 123 abc"] {
            let style = TextStyle::default().with(|s| {
                if text.starts_with('a') {
                    s.white_space = WhiteSpace::Normal;
                } else {
                    s.direction = TextDirection::Rtl;
                    s.white_space = WhiteSpace::PreWrap;
                }
            });
            let mut p = ShapedParagraph::default();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(text, style.clone()).with_max_width(Some(96.)),
                &mut p,
            );
            let entry = cache.shape(
                key,
                text.into(),
                style.resolved(16.),
                (Some(96.), 1.),
                TextPresentation::default(),
                (ShapePurpose::Edit, false),
            );
            let geometry = entry.edit_geometry(Rect::new(0., 0., 96., 96.));
            assert_eq!(
                p.width(),
                logical_measure_width(geometry.layout.width(), 1.)
            );
            assert_eq!(p.visual_lines().len(), geometry.layout.len());
            for byte in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
                for affinity in [Affinity::Upstream, Affinity::Downstream] {
                    let cursor = geometry.selection([byte; 2], [affinity; 2]).focus();
                    let rect = geometry.caret_rect(cursor);
                    assert_eq!(p.caret_rect(byte, affinity), Some(rect), "{text:?} {byte}");
                    let hit = parley::Cursor::from_point(&geometry.layout, rect.x, rect.y + 1.);
                    assert_eq!(
                        p.hit_test_point(rect.x, rect.y + 1., false)
                            .unwrap()
                            .byte_offset,
                        geometry.logical(hit).byte
                    );
                }
            }
            assert_eq!(
                allocation_counter::measure(|| p.selection_rects(0..text.len(), |_| {}))
                    .bytes_total,
                0
            );
        }
    }

    #[test]
    fn masked_layout_entries_keep_only_display_and_byte_boundaries() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        let key = (tree.id(), tree.spawn(NodeKind::Box, NodeStyle::default()));
        let style = TextStyle::default();
        let mask = TextPresentation {
            mask: Some('*'),
            ..TextPresentation::default()
        };
        let shape = |cache: &mut TextLayoutCache, text: &str, presentation| {
            let entry = cache.shape(
                key,
                text.into(),
                style.resolved(16.0),
                (Some(96.0), 1.0),
                presentation,
                (ShapePurpose::Edit, false),
            );
            if presentation == mask {
                assert!(entry.text.is_empty());
                assert!(entry.rich.is_none());
                let map = entry.map.as_deref().unwrap();
                assert!(map.text().chars().all(|ch| matches!(ch, '*' | '\n')));
                (map.text().to_owned(), map.source_byte(map.text().len()))
            } else {
                assert_eq!(entry.text, text);
                (entry.text.clone(), text.len())
            }
        };
        assert_eq!(shape(&mut cache, "badger", mask), ("******".into(), 6));
        assert_eq!(shape(&mut cache, "ferret", mask), ("******".into(), 6));
        assert_eq!(shape(&mut cache, "é\n中", mask), ("*\n*".into(), 6));
        let before = cache.entries.get(key).unwrap().map.clone().unwrap();
        assert_eq!(shape(&mut cache, "ø\n文", mask), ("*\n*".into(), 6));
        assert!(Arc::ptr_eq(
            &before,
            cache.entries.get(key).unwrap().map.as_ref().unwrap()
        ));
        let _ = shape(&mut cache, "formerly public", TextPresentation::default());
        assert_eq!(
            shape(&mut cache, "formerly public", mask),
            ("***************".into(), 15)
        );
        let evicted = cache.entries.remove(key).unwrap();
        assert!(evicted.text.is_empty());
        drop(evicted);
        assert_eq!(shape(&mut cache, "end", mask), ("***".into(), 3));
        drop(cache);
    }

    #[test]
    fn metrics_miss_settles_the_oldest_resident_before_evicting() {
        let mut cache = TextLayoutCache::with_budget(256 * 1024);
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        let mut tree = UiTree::new();
        let [oldest, newer] = [(); 2].map(|_| {
            let node = tree.spawn(NodeKind::Text("label".into()), NodeStyle::default());
            (tree.id(), node)
        });
        let style = TextStyle::default();
        let style = style.resolved(16.0);
        for key in [oldest, newer] {
            cache.shape_glyph_runs(key, "label", style, None, 1.0);
        }
        cache.shared_budget = cache.entries.used_bytes();
        cache.sync_entry_budget();
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.measured.get(oldest).is_none());

        let size = cache.measure_intrinsic(oldest, "label", style, AvailableSpace::MaxContent, 1.0);

        assert!(size.0 > 0.0);
        assert!(cache.measured.get(oldest).is_some());
        assert!(cache.entries.get(oldest).is_some());
        assert!(cache.entries.get(newer).is_none());
        assert!(cache.entries.used_bytes() <= cache.entries.budget());
        assert!(cache.entries.remove(oldest).is_some());
        assert_eq!(cache.entries.used_bytes(), 0);
    }

    #[test]
    fn before_shaping_rebuilds_explicit_isolates_when_the_hidden_suffix_changes() {
        let mut tree = UiTree::new();
        let mut cache = TextLayoutCache::new();
        let original = Arc::new(RichText {
            text: "א-12 ב one".into(),
            ..Default::default()
        });
        let changed = Arc::new(RichText {
            text: "א-12 ב two".into(),
            ..Default::default()
        });
        let id = tree.spawn(NodeKind::RichText(original.clone()), NodeStyle::default());
        assert!(cache.set_bidi_isolates(&mut tree, id, std::slice::from_ref(&(0..'א'.len_utf8()))));
        let style = TextStyle::default().with(|style| {
            style.visible_chars_mode = VisibleCharsMode::BeforeShaping;
            style.reveal = crate::text::RevealLimit::Chars(6);
        });
        let shape = |cache: &mut TextLayoutCache, rich| {
            let entry = cache.shape(
                (tree.id(), id),
                TextContent::Rich(rich),
                style.resolved(16.0),
                (None, 1.0),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            let display = entry
                .map
                .as_deref()
                .map_or(entry.text.as_str(), DisplayMap::text);
            (entry.explicit_isolates, display.to_owned())
        };
        let explicit = shape(&mut cache, &original);
        assert!(explicit.0);
        let automatic = shape(&mut cache, &changed);
        assert!(!automatic.0);
        assert_ne!(automatic.1, explicit.1);
        assert_eq!(automatic, shape(&mut TextLayoutCache::new(), &changed));
        assert_eq!(shape(&mut cache, &original), explicit);
    }

    #[test]
    fn warmed_rich_reflows_reuse_the_paint_span_index_without_allocations() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        let rich = Arc::new(RichText {
            text: "ab cd ef gh ij kl mn op qr st uv wx".into(),
            spans: (0..12)
                .map(|i| super::super::TextSpan {
                    range: i * 3..i * 3 + 2,
                    color: Some(if i % 2 == 0 {
                        fret_render::Color::WHITE
                    } else {
                        fret_render::Color::BLACK
                    }),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        let id = tree.spawn(NodeKind::RichText(rich.clone()), NodeStyle::default());
        let style = TextStyle::default();
        let shape = |cache: &mut TextLayoutCache, width| {
            let entry = cache.shape(
                (tree.id(), id),
                TextContent::Rich(&rich),
                style.resolved(14.0),
                (Some(width), 1.0),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            assert!(entry.runs.len() >= 12);
            entry.layout.lines().count()
        };
        for _ in 0..4 {
            assert_ne!(shape(&mut cache, 62.0), shape(&mut cache, 114.0));
        }
        let allocation = allocation_counter::measure(|| {
            for _ in 0..8 {
                assert_ne!(shape(&mut cache, 62.0), shape(&mut cache, 114.0));
            }
        });
        assert_eq!((allocation.count_total, allocation.bytes_total), (0, 0));
    }

    #[test]
    fn rich_span_language_changes_invalidate_the_shape_once() {
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        let [first, second] = ["en", "tr"].map(|lang| {
            Arc::new(RichText {
                text: "aI".into(),
                spans: vec![super::super::TextSpan {
                    range: 1..2,
                    lang: Some(lang.into()),
                    ..Default::default()
                }],
                ..Default::default()
            })
        });
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::RichText(first.clone()), NodeStyle::default());
        let style = TextStyle::default();
        let shape = |cache: &mut TextLayoutCache, rich| {
            cache.shape(
                (tree.id(), node),
                TextContent::Rich(rich),
                style.resolved(16.0),
                (None, 1.0),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            cache.shaper.shapes
        };
        let before = shape(&mut cache, &first);
        assert_eq!(shape(&mut cache, &second), before + 1);
        assert_eq!(shape(&mut cache, &second), before + 1);
    }

    #[test]
    fn warmed_changing_emoji_labels_reuse_spilled_routes_without_allocations() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        cache.register_font_bytes(font_test_data::CBDT);
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
        let style = TextStyle::default().with(|style| style.wrap = false);
        let labels = ['a', 'b', 'c', 'd'].map(|ch| format!("{ch}😀").repeat(14));
        let frame = |cache: &mut TextLayoutCache, label: &str| {
            let glyphs =
                cache.shape_glyph_runs((tree.id(), id), label, style.resolved(14.0), None, 1.0);
            assert_eq!(glyphs.len(), 28);
            assert_ne!(glyphs[0].key.font_id, glyphs[1].key.font_id);
        };
        for label in labels.iter().cycle().take(16) {
            frame(&mut cache, label);
        }
        let mut sample = TextLayout::new();
        let style_at_size = style.resolved(14.0);
        for label in labels.iter().cycle().take(16) {
            cache
                .shaper
                .build(&mut sample, label, None, None, style_at_size, 1.0);
            sample.break_all_lines(None);
        }
        let shaping = allocation_counter::measure(|| {
            for label in labels.iter().cycle().take(16) {
                cache
                    .shaper
                    .build(&mut sample, label, None, None, style_at_size, 1.0);
            }
        });
        assert_eq!((shaping.count_total, shaping.bytes_total), (0, 0));
        // Parley's line breaker owns temporary vectors even when all shaping storage is warm.
        let with_breaking = allocation_counter::measure(|| {
            for label in labels.iter().cycle().take(16) {
                cache
                    .shaper
                    .build(&mut sample, label, None, None, style_at_size, 1.0);
                sample.break_all_lines(None);
            }
        });
        let shapes = cache.shaper.shapes;
        let allocations = allocation_counter::measure(|| {
            for label in labels.iter().cycle().take(16) {
                frame(&mut cache, label);
            }
        });
        assert_eq!(cache.shaper.shapes - shapes, 16);
        assert_eq!(
            (allocations.count_total, allocations.bytes_total),
            (with_breaking.count_total, with_breaking.bytes_total)
        );
    }

    #[test]
    fn proportional_hud_formats_match_parley_and_reuse_proven_subsets() {
        let mut cache = TextLayoutCache::new();
        let mut parley = TextLayoutCache::new();
        for cache in [&mut cache, &mut parley] {
            assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        }
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
        let key = (tree.id(), id);
        let style = TextStyle::default().with(|style| style.wrap = false);
        let shape = |cache: &mut TextLayoutCache, value, full| {
            let entry = cache.shape(
                key,
                TextContent::Plain(value),
                style.resolved(12.0),
                (None, 1.5),
                TextPresentation::default(),
                (ShapePurpose::Display, full),
            );
            (entry.numeric.is_some(), entry.glyphs.clone())
        };
        for value in ["-9,876!", "+50%", "x12", "42 fps"] {
            let (numeric, actual) = shape(&mut cache, value, false);
            assert!(numeric, "{value}");
            assert_eq!(actual, shape(&mut parley, value, true).1, "{value}");
        }
        let probes = cache.shaper.shapes;
        for value in [
            "1234!", "1,234", "-999", "123", "50%", "42", "11", "00", "1,111!",
        ] {
            let (numeric, actual) = shape(&mut cache, value, false);
            assert!(numeric, "{value}");
            assert_eq!(actual, shape(&mut parley, value, true).1, "{value}");
        }
        assert_eq!(cache.shaper.shapes, probes);

        // Noto Sans kerns To, so the label must keep its Parley position data.
        let (numeric, actual) = shape(&mut cache, "1To", false);
        assert!(!numeric);
        assert_eq!(actual, shape(&mut parley, "1To", true).1);
    }

    #[test]
    fn tnum_and_proportional_counters_match_parley_bypass_on_inter() {
        let mut cache = TextLayoutCache::new();
        let mut parley = TextLayoutCache::new();
        let inter_variable = inter_variable_font();
        for cache in [&mut cache, &mut parley] {
            assert_eq!(cache.register_font_bytes(&inter_variable), 1);
        }
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
        let key = (tree.id(), id);
        for tabular_nums in [false, true] {
            let style = TextStyle::default().with(|style| {
                style.wrap = false;
                style.tabular_nums = tabular_nums;
                style.line_height = LineHeight::FontSizeRelative(1.4);
                style.text_box_trim = TextBoxTrim::CapBaseline;
            });
            for value in ["11.11", "88.88", "-1,234!", "+90%"] {
                let actual = cache.shape(
                    key,
                    TextContent::Plain(value),
                    style.resolved(14.0),
                    (None, 1.5),
                    TextPresentation::default(),
                    (ShapePurpose::Display, false),
                );
                let expected = parley.shape(
                    key,
                    TextContent::Plain(value),
                    style.resolved(14.0),
                    (None, 1.5),
                    TextPresentation::default(),
                    (ShapePurpose::Display, true),
                );
                assert_eq!(
                    actual.glyphs, expected.glyphs,
                    "tnum={tabular_nums} {value}"
                );
                assert_eq!(
                    actual.cap_trim, expected.cap_trim,
                    "tnum={tabular_nums} {value}"
                );
                assert_eq!(
                    cache.measure_intrinsic(
                        key,
                        value,
                        style.resolved(14.0),
                        AvailableSpace::MaxContent,
                        1.5
                    ),
                    parley.measure_intrinsic(
                        key,
                        value,
                        style.resolved(14.0),
                        AvailableSpace::MaxContent,
                        1.5
                    ),
                    "tnum={tabular_nums} {value}"
                );
            }
            let widths = ["11.11", "88.88"].map(|value| {
                cache
                    .measure_intrinsic(
                        key,
                        value,
                        style.resolved(14.0),
                        AvailableSpace::MaxContent,
                        1.5,
                    )
                    .0
            });
            if tabular_nums {
                assert_eq!(widths[0], widths[1]);
            } else {
                assert!(widths[0] < widths[1]);
            }
        }
    }

    #[test]
    fn toggling_short_labels_keep_shared_shaping_across_nodes() {
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        let mut tree = UiTree::new();
        let keys: Vec<_> = (0..8)
            .map(|_| {
                let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
                (tree.id(), id)
            })
            .collect();
        let style = TextStyle::default().with(|style| style.wrap = false);
        let shape_all = |cache: &mut TextLayoutCache, value| {
            for &key in &keys {
                let entry = cache.shape(
                    key,
                    TextContent::Plain(value),
                    style.resolved(12.0),
                    (None, 1.0),
                    TextPresentation::default(),
                    (ShapePurpose::Display, false),
                );
                assert!(entry.numeric.is_none());
            }
        };
        shape_all(&mut cache, "On");
        shape_all(&mut cache, "Off");
        let shapes_after_warm = cache.shaper.shapes;
        for _ in 0..4 {
            shape_all(&mut cache, "On");
            shape_all(&mut cache, "Off");
        }
        assert_eq!(cache.shaper.shapes, shapes_after_warm);
    }

    #[test]
    fn changing_kerned_labels_reuse_their_parley_layout_storage() {
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
        let key = (tree.id(), id);
        let style = TextStyle::default().with(|style| style.wrap = false);
        let mut shape = |value| {
            let entry = cache.shape(
                key,
                TextContent::Plain(value),
                style.resolved(12.0),
                (None, 1.0),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            assert!(entry.numeric.is_none());
            assert_eq!(entry.glyphs.len(), 3);
            Arc::as_ptr(&entry.layout)
        };
        shape("1To");
        shape("2To");
        let retained = shape("3To");
        for value in ["4To", "1To", "2To", "1To", "5To"] {
            assert_eq!(shape(value), retained);
        }
    }

    #[test]
    fn lagged_removals_prune_text_placeholders_and_isolates() {
        let mut tree = UiTree::new();
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(font_test_data::AHEM);
        let [retired, kept] = [(); 2].map(|_| {
            let node = tree.spawn(NodeKind::Text("label".into()), NodeStyle::default());
            assert!(text.set_bidi_isolates(&mut tree, node, std::slice::from_ref(&(0..5))));
            let key = (tree.id(), node);
            let style = TextStyle::default();
            text.shape_glyph_runs(key, "label", style.resolved(16.0), None, 1.0);
            text.shape(
                key,
                "hint".into(),
                style.resolved(16.0),
                (None, 1.0),
                TextPresentation::default(),
                (ShapePurpose::Placeholder, false),
            );
            assert!(text.entries.get(key).is_some());
            assert!(text.placeholders.get(key).is_some());
            node
        });
        let mut probe = tree.removal_cursor();
        assert!(tree.remove_subtree(retired));
        for _ in 0..4_100 {
            let node = tree.spawn(NodeKind::Box, NodeStyle::default());
            assert!(tree.remove_subtree(node));
        }
        assert!(tree.drain_removals(&mut probe).is_err());
        text.prune_removed(&tree);
        let isolates = &text.trees[&tree.id()].isolates;
        assert!(text.entries.get((tree.id(), retired)).is_none());
        assert!(text.placeholders.get((tree.id(), retired)).is_none());
        assert!(!isolates.contains_key(&retired));
        assert!(text.entries.get((tree.id(), kept)).is_some());
        assert!(text.placeholders.get((tree.id(), kept)).is_some());
        assert!(isolates.contains_key(&kept));
    }

    #[test]
    fn a_shared_cache_reads_two_trees_with_colliding_node_ids() {
        let mut first = UiTree::new();
        let mut second = UiTree::new();
        let left = first.spawn(NodeKind::Text("first".into()), NodeStyle::default());
        let right = second.spawn(NodeKind::Text("second".into()), NodeStyle::default());
        assert_eq!(left, right);
        for (tree, id) in [(&mut first, left), (&mut second, right)] {
            tree.set_bounds(id, Rect::new(0.0, 0.0, 200.0, 40.0));
        }
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        cache.bind_tree(&first, 1.0);
        cache.bind_tree(&second, 2.0);

        let sources = |cache: &mut TextLayoutCache, tree: &UiTree, id, value: &str| {
            cache
                .semantic_runs(tree, id)
                .unwrap()
                .into_iter()
                .map(|run| &value[run.bytes])
                .collect::<String>()
        };
        assert_eq!(sources(&mut cache, &first, left, "first"), "first");
        assert_eq!(sources(&mut cache, &second, right, "second"), "second");
        assert_eq!(sources(&mut cache, &first, left, "first"), "first");
        let left_entry = cache.entries.get((first.id(), left)).unwrap();
        let right_entry = cache.entries.get((second.id(), right)).unwrap();
        assert_eq!(
            (left_entry.layout.scale(), right_entry.layout.scale()),
            (1.0, 2.0)
        );
        assert_eq!(left_entry.layout.width(), 5.0 * 16.0);
        assert_eq!(right_entry.layout.width(), 6.0 * 32.0);
        let mut draw = DrawList::new();
        let mut paint = PaintCache::new();
        extract_draw_list(&first, left, &mut cache, &mut paint, 1.0, &mut draw);
        assert_eq!(draw.glyphs().len(), 5);
        let left_glyph = draw.glyphs()[0].key;
        extract_draw_list(&second, right, &mut cache, &mut paint, 2.0, &mut draw);
        assert_eq!(draw.glyphs().len(), 6);
        assert_ne!(draw.glyphs()[0].key.glyph_id, left_glyph.glyph_id);
        assert_eq!(draw.glyphs()[0].key.size_px_q4, 2 * left_glyph.size_px_q4);
        assert!(first.remove_subtree(left));
        cache.prune_removed(&first);
        assert!(cache.entries.get((first.id(), left)).is_none());
        assert!(cache.entries.get((second.id(), right)).is_some());
    }

    #[test]
    fn binding_a_new_tree_releases_retired_private_text_and_placeholders() {
        use crate::semantics::{SemanticsFlags, SemanticsNode};
        use fret_render::GlyphRunSource;

        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        let mut paint = PaintCache::new();
        let mut draw = DrawList::new();
        let mut tree = UiTree::new();
        let field = tree.spawn(NodeKind::Text("".into()), NodeStyle::default());
        let key = (tree.id(), field);
        tree.set_text_input(field, Some(Default::default()));
        tree.node_mut(field)
            .unwrap()
            .set_semantics(Some(SemanticsNode::default().with(|node| {
                node.flags = SemanticsFlags::SECRET;
            })))
            .unwrap();
        assert!(tree.set_text_placeholder(field, Some("Private hint".into())));
        tree.set_bounds(field, Rect::new(0.0, 0.0, 220.0, 40.0));
        extract_draw_list(&tree, field, &mut cache, &mut paint, 1.0, &mut draw);
        assert!(draw.commands().iter().any(|command| matches!(
            command,
            DrawCmd::GlyphRun {
                source: GlyphRunSource::PrivateText { .. },
                ..
            }
        )));
        let hint = Arc::downgrade(&cache.placeholders.get(key).unwrap().layout);

        tree.set_text_authoritative(field, "Retired draft").unwrap();
        extract_draw_list(&tree, field, &mut cache, &mut paint, 1.0, &mut draw);
        let draft = Arc::downgrade(&cache.entries.get(key).unwrap().layout);
        drop(tree);
        let mut new_tree = UiTree::new();
        let public = new_tree.spawn(NodeKind::Text("Public label".into()), NodeStyle::default());
        assert_eq!(public, field);
        new_tree.set_bounds(public, Rect::new(0.0, 0.0, 220.0, 40.0));
        extract_draw_list(&new_tree, public, &mut cache, &mut paint, 1.0, &mut draw);
        assert!(hint.upgrade().is_none());
        assert!(draft.upgrade().is_none());
        assert!(cache.placeholders.get(key).is_none());
        assert!(cache.entries.get(key).is_none());
        assert!(!cache.trees.contains_key(&key.0));
    }

    #[test]
    fn byte_budget_evicts_the_oldest_layout_and_preserves_draw_list_fonts() {
        let mut first = UiTree::new();
        let mut second = UiTree::new();
        let value = "A".repeat(80);
        let left = first.spawn(NodeKind::Text(value.clone().into()), NodeStyle::default());
        let right = second.spawn(NodeKind::Text(value.clone().into()), NodeStyle::default());
        let third = second.spawn(NodeKind::Text(value.clone().into()), NodeStyle::default());
        assert_eq!(left, right);
        for (tree, id) in [(&mut first, left), (&mut second, right)] {
            tree.set_bounds(id, Rect::new(0.0, 0.0, 1_400.0, 40.0));
        }
        let mut cache = TextLayoutCache::with_budget(52 * 1024);
        assert!(!cache.has_fonts());
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        assert!(cache.has_fonts());
        let mut paint = PaintCache::new();
        let mut left_list = DrawList::new();
        let mut right_list = DrawList::new();
        extract_draw_list(&first, left, &mut cache, &mut paint, 1.0, &mut left_list);
        extract_draw_list(&second, right, &mut cache, &mut paint, 2.0, &mut right_list);
        assert_eq!(cache.entries.len(), 2);
        let font_id = left_list.glyphs()[0].key.font_id;
        assert_eq!(right_list.glyphs()[0].key.font_id, font_id);
        assert_eq!(left_list.font_scope(), right_list.font_scope());
        assert_ne!(
            left_list.font_scope().namespace,
            TextLayoutCache::new().font_namespace()
        );

        let style = TextStyle::default();
        let style = style.resolve(crate::layout::Direction::Ltr, None, 16.0);
        let _ = cache.semantic_runs(&first, left).unwrap();
        let right = (second.id(), right);
        let third = (second.id(), third);
        assert_eq!(
            cache
                .shape_glyph_runs(third, &value, style, None, 1.0)
                .len(),
            80
        );
        assert!(cache.entries.get((first.id(), left)).is_some());
        assert!(cache.entries.get(right).is_none());
        assert!(cache.entries.get(third).is_some());

        let huge = "A".repeat(512);
        assert_eq!(
            cache.shape_glyph_runs(right, &huge, style, None, 1.0).len(),
            512
        );
        assert!(cache.glyphs(right, &huge, style, None, 1.0).is_none());
        assert_eq!(cache.entries.len(), 2);
        assert!(first.remove_subtree(left));
        cache.prune_removed(&first);
        assert!(cache.entries.get((first.id(), left)).is_none());
        assert!(cache.entries.get(third).is_some());

        assert_eq!(cache.shaper.instances.len(), 1);
        cache.font_collection_mut().clear();
        assert!(!cache.has_fonts());
        assert_ne!(cache.font_scope(), left_list.font_scope());
        for list in [&left_list, &right_list] {
            let source = cache.resolve_font(list.glyphs()[0].key.font_id).unwrap();
            assert_eq!(source.data, font_test_data::AHEM);
        }
    }

    #[test]
    fn overflowing_labels_share_one_marker_per_shape_style_and_font_revision() {
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        let mut left_tree = UiTree::new();
        let mut right_tree = UiTree::new();
        let left = left_tree.spawn(NodeKind::Text("ABCDE".into()), NodeStyle::default());
        let right = right_tree.spawn(NodeKind::Text("123456".into()), NodeStyle::default());
        let style = TextStyle::default().with(|style| {
            style.wrap = false;
            style.text_overflow = TextOverflow::Ellipsis;
        });
        let left = (left_tree.id(), left);
        let right = (right_tree.id(), right);
        let shape = |cache: &mut TextLayoutCache, key, value, size, scale| {
            let style = style.resolved(size);
            let entry = cache.shape(
                key,
                TextContent::Plain(value),
                style,
                (Some(50.0), scale),
                TextPresentation::default(),
                (ShapePurpose::Display, false),
            );
            (
                entry.ellipsis.clone().unwrap(),
                entry.glyphs.last().unwrap().key,
            )
        };
        let (first, first_key) = shape(&mut cache, left, "ABCDE", 16.0, 1.0);
        let (shared, shared_key) = shape(&mut cache, right, "123456", 16.0, 1.0);
        assert!(Arc::ptr_eq(&first, &shared));
        assert_eq!(first_key, shared_key);
        assert_eq!(first.width(), 16.0);
        let (scaled, scaled_key) = shape(&mut cache, right, "123456", 16.0, 2.0);
        assert!(!Arc::ptr_eq(&first, &scaled));
        assert_eq!(scaled.width(), 32.0);
        assert_eq!(first_key.font_id, scaled_key.font_id);
        assert_ne!(first_key.size_px_q4, scaled_key.size_px_q4);

        let _ = cache.font_collection_mut();
        let (fresh, _) = shape(&mut cache, left, "ABCDE", 16.0, 1.0);
        assert!(!Arc::ptr_eq(&first, &fresh));
    }

    #[test]
    fn semantic_ime_and_paint_preview_but_do_not_install_editor_scroll() {
        let mut tree = UiTree::new();
        let id = tree.spawn(
            NodeKind::Text("abcdefghij".into()),
            NodeStyle::default().with(|style| style.focus_mode = crate::FocusMode::All),
        );
        tree.set_text_input(id, Some(Default::default()));
        assert!(tree.set_focus_in(id, id));
        assert!(tree.set_text_selection_utf16(id, [0; 2]));
        tree.set_bounds(id, Rect::new(0.0, 0.0, 40.0, 30.0));
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        cache.refresh_editor(&mut tree, id, id).unwrap();
        let before = tree
            .text_edit(id)
            .unwrap()
            .geometry(|geometry, scroll| (Arc::clone(&geometry.layout), scroll))
            .unwrap();
        assert_eq!(before.1, [0.0; 2]);
        assert!(tree.set_text_selection_utf16(id, [10; 2]));

        let runs = cache.semantic_runs(&tree, id).unwrap();
        assert!(runs[0].bounds.x < -100.0);
        let ime = tree.ime_query(id, &mut cache).unwrap();
        assert!(ime.cursor_area.x > 30.0 && ime.cursor_area.x <= 40.0);
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            id,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        assert!(draw.glyphs()[0].x < -100.0);

        let edit = tree.text_edit(id).unwrap();
        edit.geometry(|geometry, scroll| {
            assert!(Arc::ptr_eq(&before.0, &geometry.layout));
            assert_eq!(scroll, before.1);
        })
        .unwrap();
        cache.refresh_editor(&mut tree, id, id).unwrap();
        tree.text_edit(id)
            .unwrap()
            .geometry(|_, scroll| assert!(scroll[0] > 100.0))
            .unwrap();
    }

    #[test]
    fn definite_measurement_probes_leave_the_installed_editor_layout_alone() {
        let mut tree = UiTree::new();
        let value = "AA AA AA";
        let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
        tree.set_bounds(id, Rect::new(0.0, 0.0, 40.0, 80.0));
        tree.set_text_input(
            id,
            Some(super::super::TextEditConfig::default().with(|config| config.multiline = true)),
        );
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);
        cache.bind_tree(&tree, 1.0);
        cache.refresh_editor(&mut tree, id, id).unwrap();
        let installed = tree
            .text_edit(id)
            .unwrap()
            .geometry(|geometry, _| Arc::clone(&geometry.layout))
            .unwrap();
        assert_eq!(installed.len(), 3);
        let (width, height) = cache.measure_intrinsic(
            (tree.id(), id),
            value,
            TextStyle::default().resolve(crate::layout::Direction::Ltr, None, 16.0),
            AvailableSpace::Definite(160.0),
            1.0,
        );
        assert_eq!((width, height), (128.0, installed.height() / 3.0));
        let entry = cache.entries.get((tree.id(), id)).unwrap();
        assert!(Arc::ptr_eq(&installed, &entry.layout));
        assert_eq!(entry.layout.len(), 3);
    }

    #[test]
    fn logical_start_inherits_rtl_for_latin_and_digits_unless_auto_is_explicit() {
        let mut tree = UiTree::new();
        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        for value in ["ABC", "123"] {
            let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
            let mut style = TextStyle::default();
            assert_eq!(style.direction, TextDirection::Inherit);
            assert_eq!(style.alignment, Alignment::Start);
            for inherit in [true, false] {
                if !inherit {
                    style.direction = TextDirection::Auto;
                }
                let entry = cache.shape(
                    (tree.id(), id),
                    value.into(),
                    style.resolve(crate::layout::Direction::Rtl, None, 16.0),
                    (Some(200.0), 1.0),
                    TextPresentation::default(),
                    (ShapePurpose::Display, false),
                );
                assert_eq!(entry.layout.is_rtl(), inherit);
                // The LTR numeric fast path stores its advance without a Parley line.
                let width = entry.numeric.map_or_else(
                    || entry.layout.lines().next().unwrap().metrics().advance,
                    |line| line.advance,
                );
                let expected = if inherit { 200.0 - width } else { 0.0 };
                assert!((entry.glyphs[0].x - expected).abs() < 0.01);
            }
        }
    }

    #[test]
    fn overflowing_rtl_lines_include_their_negative_alignment_offset_in_the_scroll_range() {
        let mut tree = UiTree::new();
        let value = "אבגדאבגדאבגד";
        let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
        let mut cache = TextLayoutCache::new();
        assert_eq!(
            cache.register_font_bytes(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS),
            1
        );
        let style = super::super::TextStyle::default().with(|style| {
            style.wrap = false;
            style.alignment = Alignment::Right;
        });
        let entry = cache.shape(
            (tree.id(), id),
            value.into(),
            style.resolve(crate::layout::Direction::Rtl, None, 16.0),
            (Some(34.0), 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        let first = entry.glyphs.first().unwrap();
        assert!(first.x < -20.0);
        assert!((entry.edit_geometry(Rect::default()).text_x[0] - first.x).abs() < 0.01);
    }

    #[test]
    fn text_gradients_follow_aligned_logical_lines() {
        use fret_render::Color;

        let mut tree = UiTree::new();
        let mut cache = TextLayoutCache::new();
        assert!(cache.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
        let gradient = Arc::new(fret_render::Gradient::Linear {
            angle: 0.0,
            stops: [
                fret_render::GradientStop {
                    color: Color::BLACK,
                    offset: 0.0,
                },
                fret_render::GradientStop {
                    color: Color::WHITE,
                    offset: 1.0,
                },
            ]
            .into_iter()
            .collect(),
            color_space: Default::default(),
        });
        for value in ["AB", "A\nAB"] {
            let id = tree.spawn(NodeKind::Text(value.into()), NodeStyle::default());
            let mut width = 0.0;
            for (alignment, bias) in [
                (Alignment::Left, 0.0),
                (Alignment::Center, 0.5),
                (Alignment::Right, 1.0),
            ] {
                let style = super::super::TextStyle::default().with(|style| {
                    style.alignment = alignment;
                    style.gradient = Some(Arc::clone(&gradient));
                });
                let style = style.resolve(crate::layout::Direction::Ltr, None, 16.0);
                let entry = cache.shape(
                    (tree.id(), id),
                    value.into(),
                    style,
                    (Some(200.0), 1.0),
                    TextPresentation::default(),
                    (ShapePurpose::Display, false),
                );
                let bounds = entry.gradient_bounds(style, false);
                if bias == 0.0 {
                    width = bounds.width;
                    assert!(width > 10.0 && width < 100.0);
                    if value.contains('\n') {
                        let first = entry.layout.lines().next().unwrap();
                        assert!(width > first.metrics().advance);
                    }
                }
                assert!(
                    (bounds.x - (200.0 - width) * bias).abs() < 0.01,
                    "{value:?} {alignment:?}: {bounds:?}"
                );
                assert!(
                    (bounds.width - width).abs() < 0.01,
                    "{value:?} {alignment:?}: {bounds:?}"
                );
                assert_eq!(entry.edit_geometry(Rect::default()).text_x[0], 0.0);
            }
        }
    }

    #[test]
    fn dictionary_provider_is_queried_and_invalidates_cached_layouts() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use icu_provider::{
            DataError, DataErrorKind, DataMarker, DataProvider, DataRequest, DataResponse,
        };
        use icu_segmenter::provider::{SegmenterDictionaryAutoV2, SegmenterDictionaryExtendedV2};

        use crate::layout::{LayoutPass, RootSizing, ViewportMetrics};

        #[derive(Default)]
        struct SpyDictionaryProvider {
            auto_loads: AtomicUsize,
            extended_loads: AtomicUsize,
        }

        impl SpyDictionaryProvider {
            fn total(&self) -> usize {
                self.auto_loads.load(Ordering::Relaxed)
                    + self.extended_loads.load(Ordering::Relaxed)
            }
        }

        impl DataProvider<SegmenterDictionaryAutoV2> for SpyDictionaryProvider {
            fn load(
                &self,
                req: DataRequest<'_>,
            ) -> Result<DataResponse<SegmenterDictionaryAutoV2>, DataError> {
                self.auto_loads.fetch_add(1, Ordering::Relaxed);
                Err(DataErrorKind::IdentifierNotFound
                    .with_req(SegmenterDictionaryAutoV2::INFO, req))
            }
        }

        impl DataProvider<SegmenterDictionaryExtendedV2> for SpyDictionaryProvider {
            fn load(
                &self,
                req: DataRequest<'_>,
            ) -> Result<DataResponse<SegmenterDictionaryExtendedV2>, DataError> {
                self.extended_loads.fetch_add(1, Ordering::Relaxed);
                Err(DataErrorKind::IdentifierNotFound
                    .with_req(SegmenterDictionaryExtendedV2::INFO, req))
            }
        }

        let mut tree = UiTree::new();
        let sample = "สวัสดีชาวโลก 日本語のテキスト";
        let id = tree.spawn(NodeKind::Text(sample.into()), NodeStyle::default());
        let key = (tree.id(), id);
        // A fixed-size root can skip text measurement when both dimensions are known.
        // Changing `font_scope` always invalidates `needs_layout` and re-measures the leaf via
        // `check_leaf_measurements`; when the spy's `IdentifierNotFound` leaves metrics unchanged,
        // `measures_as_before` is allowed to keep `solve_count == 0`.
        let mut run_layout = |cache: &mut TextLayoutCache| {
            let pass = LayoutPass::new(ViewportMetrics::new([200.0, 100.0]))
                .for_root(id, RootSizing::Intrinsic { max: None })
                .with_text(cache, 1.0);
            let needed = tree.needs_layout(&pass);
            tree.track_layout_solves(true);
            tree.layout(pass);
            (needed, tree.layout_root_solve_count(id))
        };
        let text_style = TextStyle::default();
        let style = text_style.resolved(16.0);

        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(ttf_noto_sans::REGULAR), 1);
        assert!(format!("{cache:?}").contains("dictionary_provider: false"));

        // Warm both intrinsic measurement and tree layout caches before installing a provider.
        let _ = cache.measure_intrinsic(key, sample, style, AvailableSpace::MinContent, 1.0);
        let (needed, solves) = run_layout(&mut cache);
        assert!(needed);
        assert!(solves > 0);
        assert!(cache.measured.len() > 0);
        let _ = cache.shape(
            key,
            sample.into(),
            style,
            (Some(200.0), 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        assert!(cache.entries.len() > 0);

        let first = Arc::new(SpyDictionaryProvider::default());
        let first_trait: Arc<dyn crate::text::DictionaryProvider + Send + Sync> =
            Arc::clone(&first) as Arc<dyn crate::text::DictionaryProvider + Send + Sync>;
        let rev0 = cache.font_db_rev();
        let scope0 = cache.font_scope();
        cache.set_dictionary_provider(Some(first_trait));
        assert!(format!("{cache:?}").contains("dictionary_provider: true"));
        assert!(cache.font_db_rev() > rev0);
        assert_ne!(cache.font_scope(), scope0);
        assert_eq!(cache.entries.len(), 0);
        assert_eq!(cache.measured.len(), 0);
        assert_eq!(Arc::strong_count(&first), 2);

        // Check the tree independently before direct shaping can query the provider.
        let before_layout = first.total();
        let (needed, _) = run_layout(&mut cache);
        assert!(needed);
        assert!(first.total() > before_layout);
        assert!(cache.measured.len() > 0);
        let _ = cache.shape(
            key,
            sample.into(),
            style,
            (Some(200.0), 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        let first_after_shape = first.total();

        // Repeating without changing the provider reuses the cached layout.
        let (needed, solves) = run_layout(&mut cache);
        assert!(!needed);
        assert_eq!(solves, 0);
        assert_eq!(first.total(), first_after_shape);
        let _ = cache.shape(
            key,
            sample.into(),
            style,
            (Some(200.0), 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        assert_eq!(first.total(), first_after_shape);

        // Re-installing the same Arc still invalidates so interior-mutated providers take effect.
        let rev1 = cache.font_db_rev();
        cache.set_dictionary_provider(Some(
            Arc::clone(&first) as Arc<dyn DictionaryProvider + Send + Sync>
        ));
        assert!(cache.font_db_rev() > rev1);
        assert_eq!(cache.measured.len(), 0);
        assert_eq!(Arc::strong_count(&first), 2);
        let before_reload = first.total();
        let (needed, _) = run_layout(&mut cache);
        assert!(needed);
        assert!(first.total() > before_reload);
        assert!(cache.measured.len() > 0);
        let _ = cache.shape(
            key,
            sample.into(),
            style,
            (Some(200.0), 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        let first_after_reinstall = first.total();

        // Replacing with a second provider drops the first and queries the second.
        let second = Arc::new(SpyDictionaryProvider::default());
        let rev2 = cache.font_db_rev();
        cache.set_dictionary_provider(Some(
            Arc::clone(&second) as Arc<dyn DictionaryProvider + Send + Sync>
        ));
        assert!(cache.font_db_rev() > rev2);
        assert_eq!(cache.measured.len(), 0);
        assert_eq!(Arc::strong_count(&first), 1);
        assert_eq!(Arc::strong_count(&second), 2);
        let before_replacement = second.total();
        let (needed, _) = run_layout(&mut cache);
        assert!(needed);
        assert!(second.total() > before_replacement);
        assert!(cache.measured.len() > 0);
        let _ = cache.measure_intrinsic(key, sample, style, AvailableSpace::MinContent, 1.0);
        let second_after_measure = second.total();
        assert!(second_after_measure > 0);
        assert_eq!(first.total(), first_after_reinstall);

        // Clearing drops the second provider and stops querying it on subsequent layouts.
        let rev3 = cache.font_db_rev();
        cache.set_dictionary_provider(None);
        assert!(format!("{cache:?}").contains("dictionary_provider: false"));
        assert!(cache.font_db_rev() > rev3);
        assert_eq!(cache.measured.len(), 0);
        assert_eq!(Arc::strong_count(&second), 1);
        let (needed, _) = run_layout(&mut cache);
        assert!(needed);
        assert!(cache.measured.len() > 0);
        let _ = cache.shape(
            key,
            sample.into(),
            style,
            (Some(200.0), 1.0),
            TextPresentation::default(),
            (ShapePurpose::Display, false),
        );
        assert_eq!(first.total(), first_after_reinstall);
        assert_eq!(second.total(), second_after_measure);
    }

    #[test]
    fn measured_width_rounds_outward_by_at_most_one_ulp() {
        for scale in [1.0, 1.25, 4.0 / 3.0, 1.5, 1.75, 2.0] {
            for width in (0..2048).map(|i| i as f32 * 0.713).chain([201.600_02]) {
                let logical = logical_measure_width(width, scale);
                assert!(logical * scale >= width);
                assert!(logical == width / scale || logical == (width / scale).next_up());
                let padded = (logical + 31.4) - 31.4;
                let entry = CachedTextLayout {
                    canonical_width: Some(width),
                    ..Default::default()
                };
                assert_eq!(entry.width_key(Some(padded), scale), None);
                let metrics = measured::Metrics {
                    single_line: Some((
                        SingleLineFit::AtLeast(width),
                        MeasuredText {
                            lines: 1,
                            size: (logical, 14.0),
                            first_line: None,
                        },
                    )),
                    ..Default::default()
                };
                assert!(
                    metrics
                        .get(AvailableSpace::Definite(padded), scale)
                        .is_some()
                );
                if logical > 4.0 {
                    assert!(
                        metrics
                            .get(AvailableSpace::Definite(logical - 4.0), scale)
                            .is_none()
                    );
                }
            }
        }
    }

    #[test]
    fn single_line_truncate_preserves_multiline_editor_wrap_and_avoids_display_hyphen_wrap() {
        use std::num::NonZeroU16;

        use crate::{
            layout::{LayoutPass, ViewportMetrics},
            runtime::TextLeafPayload,
            text::{OverflowWrap, TextEditConfig},
        };

        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);

        let mut tree = UiTree::new();
        let leaf_options = || TextLeafPayload {
            truncate: true,
            max_lines: NonZeroU16::new(1),
            ..TextLeafPayload::default()
        };

        let editor = tree.spawn(
            NodeKind::Text("AA AA AA".into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(40.0);
                style.height = Length::Px(80.0);
                style.text_color = fret_render::Color::WHITE;
            }),
        );
        tree.set_text_input(
            editor,
            Some(TextEditConfig::default().with(|config| config.multiline = true)),
        );
        assert!(tree.set_node_text_leaf_options(editor, leaf_options()));
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([40.0, 80.0]))
                .for_root(editor, Default::default())
                .with_text(&mut cache, 1.0),
        );
        cache.refresh_editor(&mut tree, editor, editor).unwrap();
        let editor_lines = tree
            .text_edit(editor)
            .unwrap()
            .geometry(|geometry, _| geometry.layout.len())
            .unwrap();
        assert_eq!(editor_lines, 3);
        let mut editor_draw = DrawList::new();
        extract_draw_list(
            &tree,
            editor,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut editor_draw,
        );
        assert!(editor_draw.glyphs().len() >= 6);
        assert!(
            editor_draw
                .glyphs()
                .iter()
                .any(|glyph| glyph.y > editor_draw.glyphs()[0].y)
        );

        let sample = "vault-lighting.scene.ron";
        let display = tree.spawn(
            NodeKind::Text(sample.into()),
            NodeStyle::default().with(|style| {
                style.width = Length::Px(112.0);
                style.text_color = fret_render::Color::WHITE;
            }),
        );
        tree.set_text_style(
            display,
            Some(TextStyle::default().with(|style| {
                style.font_size = Length::Px(8.0);
                style.overflow_wrap = OverflowWrap::Anywhere;
            })),
        )
        .unwrap();
        assert!(tree.set_node_text_leaf_options(display, leaf_options()));
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([112.0, 80.0]))
                .for_root(display, Default::default())
                .with_text(&mut cache, 1.0),
        );
        let mut display_draw = DrawList::new();
        extract_draw_list(
            &tree,
            display,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut display_draw,
        );
        let glyphs = display_draw.glyphs();
        assert!(
            glyphs.len() > "vault-".len() + 1,
            "premature wrap: {}",
            glyphs.len()
        );
        assert!(glyphs.len() < sample.len());
        assert!(glyphs.iter().all(|glyph| glyph.y == glyphs[0].y));
        let plain = TextStyle::default();
        let marker =
            cache.shape_glyph_runs((tree.id(), display), "…", plain.resolved(8.0), None, 1.0)[0];
        assert_eq!(glyphs.last().unwrap().key, marker.key);
    }

    #[test]
    fn selectable_read_only_text_honors_middle_ellipsis_and_copies_full_text() {
        use std::num::NonZeroU16;

        use crate::{
            layout::{LayoutPass, ViewportMetrics},
            runtime::TextLeafPayload,
            text::TextOverflow,
        };

        let mut cache = TextLayoutCache::new();
        assert_eq!(cache.register_font_bytes(font_test_data::AHEM), 1);

        let sample = "src / renderer / pipelines / file.fret";
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(112.0);
                style.height = Length::Px(80.0);
            }),
        );
        let node = tree.spawn(
            NodeKind::Text(sample.into()),
            NodeStyle::default().with(|style| {
                style.focus_mode = crate::FocusMode::All;
                style.width = Length::Px(112.0);
                style.text_color = fret_render::Color::WHITE;
            }),
        );
        tree.append_child(root, node).unwrap();
        tree.set_text_style(
            node,
            Some(TextStyle::default().with(|style| {
                style.font_size = Length::Px(8.0);
                style.text_overflow = TextOverflow::MiddleEllipsis;
            })),
        )
        .unwrap();
        assert!(tree.set_node_text_leaf_options(
            node,
            TextLeafPayload {
                truncate: true,
                text_overflow: TextOverflow::MiddleEllipsis,
                max_lines: NonZeroU16::new(1),
                ..TextLeafPayload::default()
            },
        ));
        tree.set_text_selectable(node, true);
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([112.0, 80.0]))
                .for_root(root, Default::default())
                .with_text(&mut cache, 1.0),
        );
        let mut draw = DrawList::new();
        extract_draw_list(
            &tree,
            root,
            &mut cache,
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        let glyphs = draw.glyphs();
        assert!(!glyphs.is_empty());
        assert!(
            glyphs.iter().all(|glyph| glyph.y == glyphs[0].y),
            "selectable middle-ellipsized path must stay single-line"
        );
        let displayed = cache
            .truncated_display_text(&tree, node)
            .expect("read-only selectable label should report middle-ellipsized display text");
        assert!(
            displayed.contains('…'),
            "expected ellipsis in {displayed:?}"
        );
        assert!(
            displayed.ends_with(".fret"),
            "expected preserved filename suffix in {displayed:?}"
        );
        assert!(tree.set_focus_in(root, node));
        assert!(tree.set_text_selection_utf16(node, [0, sample.len()]));
        assert_eq!(tree.copy_selection(root), Some(sample));
    }
}

#[cfg(test)]
mod shared_text_tests {
    use super::*;
    use crate::{NodeKind, NodeStyle};

    #[test]
    fn measured_labels_survive_removal_and_share_display_shapes() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let mut tree = UiTree::new();
        cache.bind_tree(&tree, 1.25);
        let style = TextStyle::default();
        let style = style.resolved(14.);
        let labels: Vec<_> = (0..200).map(|i| format!("label {i}")).collect();
        for generation in 0..2 {
            let before = cache.shape_count();
            let mut nodes = Vec::new();
            for label in &labels {
                let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
                nodes.push(id);
                cache.measure_intrinsic(
                    (tree.id(), id),
                    label.as_str(),
                    style,
                    AvailableSpace::Definite(240.),
                    1.25,
                );
            }
            let measured = cache.shape_count();
            if generation > 0 {
                assert_eq!(measured, before);
            }
            for (&id, label) in nodes.iter().zip(&labels) {
                assert!(
                    !cache
                        .shape_glyph_runs((tree.id(), id), label, style, Some(160.), 1.25)
                        .is_empty()
                );
            }
            assert_eq!(cache.shape_count(), measured);
            for id in nodes {
                assert!(tree.remove_subtree(id));
            }
            cache.prune_removed(&tree);
        }
    }

    #[test]
    fn greedy_width_interval_preserves_wrapped_lines_and_glyphs() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        let label = "abc def ghi jkl";
        let style = TextStyle::default();
        let style = style.resolved(10.);
        let id = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
        let key = (tree.id(), id);
        let size = cache.measure_intrinsic(key, label, style, AvailableSpace::Definite(95.), 1.);
        let glyphs = cache
            .shape_glyph_runs(key, label, style, Some(95.), 1.)
            .to_vec();
        let entry = cache.entries.get(key).unwrap();
        assert!(entry.layout.len() > 1);
        let revision = entry.run_revision;
        let lower = entry.layout.full_width();
        assert!(lower < 95.);
        let report = allocation_counter::measure(|| {
            for width in [94., lower, 93.] {
                assert_eq!(
                    cache.measure_intrinsic(key, label, style, AvailableSpace::Definite(width), 1.),
                    size
                );
                assert_eq!(
                    cache.shape_glyph_runs(key, label, style, Some(width), 1.),
                    glyphs
                );
                assert_eq!(cache.entries.get(key).unwrap().run_revision, revision);
            }
        });
        assert_eq!(report.count_total, 0);
        cache.shape_glyph_runs(key, label, style, Some(35.), 1.);
        assert_ne!(cache.entries.get(key).unwrap().run_revision, revision);
    }

    #[test]
    fn cleared_overlay_keeps_geometry_and_paint_shareable() {
        use crate::{
            layout::{LayoutPass, ViewportMetrics},
            paint::{PaintCache, extract_draw_list},
            text::InlayDecoration,
        };
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text("abc".into()), NodeStyle::default());
        assert!(tree.update_text_decorations(id, |o| o.push_inlay(InlayDecoration::new(1, "!"))));
        assert!(tree.update_text_decorations(id, |o| o.clear()));
        assert!(tree.text_decorations(id).unwrap().is_empty());
        let mut paint = PaintCache::new();
        let mut out = DrawList::new();
        let mut previous = None;
        for width in [120., 140., 160.] {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([width, 40.])).with_text(&mut cache, 1.),
            );
            let (entry, _) = cache.geometry(&tree, id, false).unwrap();
            assert!(entry.shareable);
            extract_draw_list(&tree, id, &mut cache, &mut paint, 1., &mut out);
            assert!(cache.entries.get((tree.id(), id)).unwrap().shareable);
            assert_eq!(
                *previous.get_or_insert(cache.shape_count()),
                cache.shape_count()
            );
        }
    }

    #[test]
    fn unchanged_label_becoming_an_editor_detaches_without_reshaping() {
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        let mut tree = UiTree::new();
        let style = TextStyle::default();
        let style = style.resolved(10.);
        let label = "abc def ghi jkl";
        let id = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
        let key = (tree.id(), id);
        cache.shape_glyph_runs(key, label, style, Some(95.), 1.);
        let public = Arc::clone(&cache.entries.get(key).unwrap().layout);
        let before = cache.shape_count();
        let editor = cache.shape(
            key,
            label.into(),
            style,
            (Some(95.), 1.),
            TextPresentation {
                editable: true,
                ..Default::default()
            },
            (ShapePurpose::Edit, false),
        );
        assert!(!editor.shareable);
        assert!(editor.same_lines.is_none());
        assert!(!Arc::ptr_eq(&editor.layout, &public));
        assert_eq!(cache.shape_count(), before);
        let sibling = tree.spawn(NodeKind::Text(label.into()), NodeStyle::default());
        let other = (tree.id(), sibling);
        cache.shape_glyph_runs(other, label, style, Some(95.), 1.);
        assert!(Arc::ptr_eq(
            &cache.entries.get(other).unwrap().layout,
            &public
        ));
    }

    #[test]
    fn private_editor_selection_and_overlay_probes_never_populate_shared_shapes() {
        let mut tree = UiTree::new();
        let style = TextStyle::default();
        let style = style.resolved(15.);
        for (presentation, purpose, overlay) in [
            (
                TextPresentation {
                    editable: true,
                    ..Default::default()
                },
                ShapePurpose::Edit,
                false,
            ),
            (TextPresentation::default(), ShapePurpose::Edit, false),
            (
                TextPresentation {
                    mask: Some('*'),
                    ..Default::default()
                },
                ShapePurpose::Display,
                false,
            ),
            (
                TextPresentation {
                    revealed: true,
                    ..Default::default()
                },
                ShapePurpose::Edit,
                false,
            ),
            (TextPresentation::default(), ShapePurpose::Display, true),
        ] {
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(font_test_data::AHEM);
            let mut shapes = Vec::new();
            for _ in 0..2 {
                let id = tree.spawn(NodeKind::Text("draft".into()), NodeStyle::default());
                let entry = cache.shape_with_overlay(
                    (tree.id(), id),
                    "draft".into(),
                    style,
                    (None, 1.),
                    presentation,
                    (purpose, false, overlay),
                );
                shapes.push(Arc::clone(&entry.layout));
            }
            assert!(!Arc::ptr_eq(&shapes[0], &shapes[1]));
            let mut variations = FontVariationSettings::new();
            let (style, scale) = style.normalized(1., &mut variations);
            let pool = &mut cache.shaper.short_layouts;
            let home = pool.slot("draft", style, scale).unwrap();
            assert!(pool.find(home, "draft", style, scale).is_none());
        }
    }

    fn bits(measured: MeasuredText) -> [u32; 5] {
        let line = measured.first_line.unwrap();
        [
            measured.size.0,
            measured.size.1,
            line.baseline,
            line.block.height,
            line.block.top_trim,
        ]
        .map(f32::to_bits)
    }

    #[test]
    fn simple_lines_match_parley_including_pairs_and_utf8_clusters() {
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
        let key = (tree.id(), id);
        let mut actual = TextLayoutCache::new();
        let mut oracle = TextLayoutCache::new();
        for cache in [&mut actual, &mut oracle] {
            cache.register_font_bytes(ttf_noto_sans::REGULAR);
        }
        for cache in [&mut actual, &mut oracle] {
            cache.font_collection_mut().register_fonts(
                Blob::new(Arc::new(font_test_data::NOTOSERIFHEBREW_AUTOHINT_METRICS)),
                None,
            );
        }
        let style = TextStyle::default().with(|s| {
            s.font_family = "sans-serif, 'Noto Serif Hebrew'".into();
            s.text_box_trim = TextBoxTrim::CapBaseline;
        });
        let style = style.resolved(13.25);
        let labels = (' '..='~')
            .chain(['—', '×', '•', '±'])
            .map(|c| format!("a{c}b"))
            .chain(
                [
                    "fi",
                    "fl",
                    "ffi",
                    "AV",
                    "To",
                    "We",
                    "re",
                    "rd",
                    "P00   42",
                    "    Mesh  /  Object 42",
                    "  P00   42",
                    " ",
                    "   ",
                    "Message 1000000",
                    "Web store",
                    "Open",
                    "Sent",
                    "ID 2999",
                    "— × • ±",
                    "café",
                    "שלום",
                    "A בד",
                    "漢字",
                ]
                .map(String::from),
            );
        for text in labels {
            for scale in [1., 1.25, 1.5] {
                let args = (None, scale);
                let a = actual.shape(
                    key,
                    text.as_str().into(),
                    style,
                    args,
                    TextPresentation::default(),
                    (ShapePurpose::Display, false),
                );
                let b = oracle.shape(
                    key,
                    text.as_str().into(),
                    style,
                    args,
                    TextPresentation::default(),
                    (ShapePurpose::Display, true),
                );
                let glyph_bits = |e: &CachedTextLayout| {
                    e.glyphs
                        .iter()
                        .map(|g| (g.key, g.x.to_bits(), g.y.to_bits()))
                        .collect::<Vec<_>>()
                };
                assert_eq!(glyph_bits(a), glyph_bits(b), "{text:?} {scale}");
                if text == "A בד" {
                    assert_ne!(
                        a.glyphs[0].key.font_id,
                        a.glyphs.last().unwrap().key.font_id
                    );
                }
                if text.trim().is_empty() {
                    assert_eq!(
                        a.layout.full_width().to_bits(),
                        b.layout.full_width().to_bits()
                    );
                    assert_eq!(a.layout.width().to_bits(), b.layout.width().to_bits());
                }
                let reject = text.ends_with(' ') || text.contains(['`', '́', 'ש', 'ב', '漢']);
                assert_eq!(a.numeric.is_none(), reject, "{text:?}");
                if let Some(line) = a.numeric {
                    assert_eq!(b.layout.len(), line.measured.lines);
                    let expected =
                        MeasuredText::new(&b.layout, b.layout.width(), 1, b.cap_trim, None);
                    assert_eq!(bits(line.measured), bits(expected), "{text:?} {scale}");
                    assert_eq!(line.height.to_bits(), b.height().to_bits());
                    assert_eq!(line.trim, b.cap_trim);
                    let ranges = b
                        .layout
                        .lines()
                        .flat_map(|l| l.runs())
                        .flat_map(|r| r.clusters())
                        .map(|c| c.text_range());
                    assert!(
                        ranges.eq(text.char_indices().map(|(i, c)| i..i + c.len_utf8())),
                        "{text:?}"
                    );
                } else {
                    let ranges = |e: &CachedTextLayout| {
                        e.layout
                            .lines()
                            .flat_map(|l| l.runs())
                            .flat_map(|r| r.clusters())
                            .map(|c| c.text_range())
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(ranges(a), ranges(b));
                    let measure = |e: &CachedTextLayout| {
                        MeasuredText::new(
                            &e.layout,
                            e.layout.width(),
                            e.layout.len(),
                            e.cap_trim,
                            None,
                        )
                    };
                    assert_eq!(bits(measure(a)), bits(measure(b)));
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn desktop_counter_profiles_match_parley_with_and_without_digit_kerning() {
        let Some(windows) = std::env::var_os("WINDIR") else {
            return;
        };
        let fonts = std::path::Path::new(&windows).join("Fonts");
        for file in ["segoeui.ttf", "arial.ttf", "consola.ttf"] {
            let Ok(bytes) = std::fs::read(fonts.join(file)) else {
                continue;
            };
            let mut actual = TextLayoutCache::new();
            let mut oracle = TextLayoutCache::new();
            for cache in [&mut actual, &mut oracle] {
                assert_eq!(cache.register_font_bytes(&bytes), 1);
            }
            let mut tree = UiTree::new();
            let key = (
                tree.id(),
                tree.spawn(NodeKind::Text("".into()), NodeStyle::default()),
            );
            let style = TextStyle::default();
            let style = style.resolved(14.);
            for value in ["42", "11", "111", "    Mesh  /  Object 42", "  P00   42"] {
                let a = actual.shape(
                    key,
                    value.into(),
                    style,
                    (None, 1.),
                    TextPresentation::default(),
                    (ShapePurpose::Display, false),
                );
                let b = oracle.shape(
                    key,
                    value.into(),
                    style,
                    (None, 1.),
                    TextPresentation::default(),
                    (ShapePurpose::Display, true),
                );
                assert_eq!(a.glyphs, b.glyphs, "{file} {value}");
                if let Some(line) = a.numeric {
                    assert_eq!(
                        bits(line.measured),
                        bits(MeasuredText::new(
                            &b.layout,
                            b.layout.width(),
                            1,
                            b.cap_trim,
                            None
                        )),
                        "{file} {value}"
                    );
                } else {
                    assert!(value.contains("11"), "{file} {value}");
                }
            }
        }
    }

    #[test]
    fn long_static_labels_share_the_same_layout() {
        let mut tree = UiTree::new();
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(ttf_noto_sans::REGULAR);
        let style = TextStyle::default();
        for len in [65, 128, 256] {
            let label = "a".repeat(len);
            let layouts = [(); 2].map(|_| {
                let id = tree.spawn(NodeKind::Text(label.as_str().into()), NodeStyle::default());
                let key = (tree.id(), id);
                cache.shape_glyph_runs(key, &label, style.resolved(14.), None, 1.);
                Arc::clone(&cache.entries.get(key).unwrap().layout)
            });
            assert!(Arc::ptr_eq(&layouts[0], &layouts[1]), "{len}");
        }
    }

    #[test]
    fn wrapped_order_measurements_share_only_metrics() {
        let mut tree = UiTree::new();
        let mut actual = TextLayoutCache::new();
        let mut oracle = TextLayoutCache::new();
        for cache in [&mut actual, &mut oracle] {
            cache.register_font_bytes(ttf_noto_sans::REGULAR);
        }
        let style = TextStyle::default();
        let style = style.resolved(14.);
        let width = AvailableSpace::Definite(180.);
        let mut visible = Vec::new();
        for i in 0..300 {
            let text = format!(
                "Order {i} — Check delivery address and confirm the requested shipping date before dispatch."
            );
            let id = tree.spawn(NodeKind::Text(text.as_str().into()), NodeStyle::default());
            let key = (tree.id(), id);
            for mode in [
                width,
                AvailableSpace::MinContent,
                AvailableSpace::MaxContent,
            ] {
                let a = actual
                    .measure_plain(key, text.as_str().into(), style, mode, 1.25)
                    .unwrap();
                let b = oracle.measure_presented(
                    key,
                    text.as_str().into(),
                    style,
                    (mode, 1.25),
                    TextPresentation::default(),
                    (false, true, false),
                );
                assert_eq!(a.lines, b.lines);
                assert_eq!(bits(a), bits(b), "{i} {mode:?}");
            }
            let pool = &mut actual.shaper.short_layouts;
            let slot = pool.slot(&text, style, 1.25).unwrap();
            assert!(pool.find(slot, &text, style, 1.25).is_none());
            if (120..124).contains(&i) {
                visible.push((key, text));
            }
        }
        assert!(actual.shape_count() <= 4, "{}", actual.shape_count());
        let mut last = None;
        for (key, text) in visible {
            let painted = actual.shape_glyph_runs(key, &text, style, Some(180.), 1.25);
            let reference = oracle.shape(
                key,
                text.as_str().into(),
                style,
                (Some(180.), 1.25),
                TextPresentation::default(),
                (ShapePurpose::Display, true),
            );
            assert_eq!(painted, reference.glyphs);
            assert_ne!(last, Some(painted[8].key));
            last = Some(painted[8].key);
        }
        for (masked, editor, overlay) in [
            (true, true, false),
            (false, true, false),
            (false, false, true),
        ] {
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(ttf_noto_sans::REGULAR);
            let id = tree.spawn(NodeKind::Text("Order 101".into()), NodeStyle::default());
            let presentation = TextPresentation {
                mask: masked.then_some('*'),
                editable: editor,
                ..Default::default()
            };
            cache.measure_leaf(
                (tree.id(), id),
                "Order 101".into(),
                style,
                (width, 1.),
                (presentation, None, editor, overlay),
            );
            assert_eq!(cache.shaper.templates.bytes(), 0);
            // Warm a public equivalent and use a fresh private occupant. Even
            // a matching template must not bypass editor/overlay preparation.
            let public = tree.spawn(NodeKind::Text("Order 102".into()), NodeStyle::default());
            cache.measure_intrinsic((tree.id(), public), "Order 102", style, width, 1.);
            assert!(cache.shaper.templates.bytes() > 0);
            let private = tree.spawn(NodeKind::Text("Order 103".into()), NodeStyle::default());
            let before = cache.shape_count();
            cache.measure_leaf(
                (tree.id(), private),
                "Order 103".into(),
                style,
                (width, 1.),
                (presentation, None, editor, overlay),
            );
            assert!(cache.shape_count() > before);
        }
    }
}
