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
mod vertical;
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
    TextPresentation, TextStyle, TextVerticalAlign, VisibleCharsMode, WritingMode,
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

// Ellipsis clamps the measured advance to the exact physical width even
// when Parley's tolerant break limit admits the final cluster.
fn fits_single_line(width: f32, advance: f32, ellipsis: bool) -> bool {
    if ellipsis {
        width >= advance
    } else {
        width + LAYOUT_WIDTH_FLOAT_TOLERANCE >= advance
    }
}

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
    // Display requests defer the lookup until after the node-local fast path.
    measurement: Option<MeasureSharing>,
    shared: bool,
    numeric_width: Option<AvailableSpace>,
}

#[derive(Clone, Copy)]
struct MeasureSharing {
    // A digit-bearing source was checked against the current front profile.
    // A transformed display string must obtain its own proof.
    numeric: Option<bool>,
    home: Option<usize>,
    admit_shape: bool,
    promoted_short: bool,
}

const DEFAULT_LAYOUT_BUDGET: usize = 8 * 1024 * 1024;
const MAX_PLACEHOLDER_BUDGET: usize = 256 * 1024;
const MEASURE_SCRATCH_BUDGET: usize = 32 * 1024;
// Admit both values of a two-state label before treating new spellings as transient.
const CHANGING_MISS_LIMIT: u8 = 2;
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
    if let Some(height) = font.metrics(Size::new(1.0), coords).cap_height
        && height.is_finite()
        && height > 0.0
    {
        return Some(height);
    }
    // CSS Values 4 / OpenType fallback for OS/2 v0-v1 fonts without sCapHeight
    // (such as DejaVu Sans): measure the actual 'H' glyph outline height.
    let gid = font.charmap().map('H')?;
    let bounds = font.glyph_metrics(Size::new(1.0), coords).bounds(gid)?;
    (bounds.y_max.is_finite() && bounds.y_max > 0.0).then_some(bounds.y_max)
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
        columns: Option<Box<vertical::Columns>>,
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
        probe: Option<ProbeLayout>, probe_index: Option<usize>, layout_bytes: usize,
        home: Option<u16>, shareable: bool, changing_misses: u8, same_lines: Option<measured::SameLines>,
    }
}

#[derive(Debug)]
struct ProbeLayout {
    same_lines: Option<measured::SameLines>,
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
            let aligned_numeric = self.numeric.is_some()
                && !matches!(
                    self.style.alignment,
                    Alignment::Start | Alignment::Left | Alignment::Justify
                );
            let depends_on_width = aligned_numeric
                || self.numeric.is_none()
                    && (self.style().wraps() || self.style.alignment != Alignment::Start
                        || self.layout.is_rtl() || self.style.text_overflow.is_ellipsis());
            if let Some(width) = width && self.same_lines.is_some_and(|range| range.fits(width * scale)) {
                return self.line_width.flatten();
            }
            width.map(|width| width * scale).filter(|&width| depends_on_width && width.is_finite()
                && self.canonical_width.is_none_or(|canonical| !fits_single_line(width, canonical, self.style.text_overflow.is_ellipsis())))
                .map(|width| width.max(0.0).to_bits())
        };
    }

    fn scale(&self) -> f32 {
        self.numeric
            .map_or_else(|| self.layout.scale(), |line| line.scale)
    }

    fn height(&self) -> f32 {
        if let Some(columns) = &self.columns {
            return columns.size[1];
        }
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
    // also retain full multi-line layout (including `max_lines` + end `Ellipsis`,
    // clipped by scissor, unless explicit cap trim makes the expanded scissor
    // unreliable), while single-line `MiddleEllipsis` (`truncate: .middle`) honors
    // middle display ellipsis without losing full-text selection/copy.
    fn preserve_lines(&self, has_edit: bool, editable: bool) -> bool {
        has_edit
            && (editable
                || (self.style.text_overflow != TextOverflow::MiddleEllipsis
                    && (self.style.max_lines.is_none()
                        || !matches!(
                            self.style.text_box_trim,
                            TextBoxTrim::CapAlphabetic | TextBoxTrim::CapBaseline
                        ))))
    }

    fn block(&self, editing: bool) -> TextBlock {
        if self.columns.is_some() {
            return TextBlock {
                height: self.height(),
                top_trim: 0.,
            };
        }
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
        if let Some(columns) = &self.columns {
            return [content.x + content.width - columns.size[0], content.y];
        }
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
        let vertical = self
            .columns
            .as_deref()
            .zip(self.rich.as_deref())
            .into_iter()
            .flat_map(move |(columns, rich)| columns.boxes(rich, reveal));
        let horizontal = display_lines(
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
        });
        vertical.chain(
            self.columns
                .is_none()
                .then_some(horizontal)
                .into_iter()
                .flatten(),
        )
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
                    + self.columns.as_ref().map_or(0, |c| c.bytes())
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
    reflow_advances: Vec<u32>,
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
    fn new(
        fonts: FontContext,
        system_fonts: bool,
        cache_families: bool,
        short_layouts: ShortLayouts,
        numeric_profiles: NumericProfiles,
    ) -> Self {
        Self {
            fonts,
            scratch: LayoutContext::new(),
            dictionary_provider: None,
            probe_layout: TextLayout::new(),
            reflow_advances: Vec::new(),
            fallbacks: fallback::FontFallbacks::new(system_fonts, cache_families),
            font_db_rev: 0,
            shape_count: 0,
            #[cfg(test)]
            shapes: 0,
            reshapes: None,
            by_face: FxHashMap::default(),
            instances: super::font_db::FontInstancePages::default(),
            numeric_profiles,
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
        self.fallbacks.clear_family_cache();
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
        self.prepare_inner(
            key,
            entry,
            content,
            (style, scale),
            (presentation, usage, true),
            isolates,
        )
    }

    fn prepare_inner<'a>(
        &mut self,
        key: LayoutKey,
        entry: &mut CachedTextLayout,
        content: TextContent<'_>,
        (style, scale): (ResolvedTextStyle<'_>, f32),
        (presentation, usage, allow_ghost_probe): (TextPresentation, PrepareUse, bool),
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
        let vertical = style.writing_mode == WritingMode::VerticalRl;
        let plain_public = !vertical
            && (usage.shared || usage.numeric_width.is_some())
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
        let shareable = !vertical
            && usage.shared
            && rich.is_none()
            && presentation == TextPresentation::default();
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
            && entry.numeric.is_none_or(|line| {
                numeric_width.is_some_and(|width| line.matches_width(style, width))
            })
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
        entry.columns = None;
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
            let checked = usage
                .measurement
                .and_then(|m| m.numeric)
                .filter(|_| entry.map.is_none());
            if checked == Some(false) {
                return None;
            }
            self.prepare_numeric(
                key,
                text,
                style,
                scale,
                (width, checked.is_some()),
                &mut entry.glyphs,
            )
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
            entry.line_width = Some(line.align_width);
            entry.line_x = [line.offset / scale, (line.offset + line.advance) / scale];
            entry.cap_trim = line.trim;
            entry.glyph_key = Some((line.align_width, false));
            entry.runs.clear();
            entry.reveal_groups.clear();
            entry.ellipsis = None;
            return true;
        }
        let short = shareable
            .then(|| {
                usage.measurement.map_or_else(
                    || self.short_layouts.slot(text, style, scale),
                    |measurement| measurement.home,
                )
            })
            .flatten();
        entry.home = short.map(|s| s as u16);
        // A node that repeatedly changes to uncached labels keeps exclusive Parley storage;
        // static and toggling short labels continue to share cached layouts.
        let use_short_cache = usage.measurement.is_some()
            || !text_changed
            || entry.changing_misses < CHANGING_MISS_LIMIT;
        if use_short_cache
            && let Some((shared, canonical)) = short.and_then(|slot| {
                self.short_layouts
                    .shape_with_touch(slot, text, style, scale, allow_ghost_probe)
            })
        {
            entry.layout_bytes = shared.layout_bytes;
            entry.layout = Arc::clone(&shared.layout);
            entry.canonical_width = canonical;
            entry.same_lines = shared.range;
            let width = shared.width;
            let trim = self.layout_trim(entry, &entry.layout);
            entry.set_line_width(width, trim);
            return true;
        }
        if text_changed && short.is_some() && usage.measurement.is_none() {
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
        if vertical {
            layout.break_all_lines(None);
        }
        entry.layout_bytes = entry.layout_bytes.max(layout_bytes(layout));
        let admit_shape = short.is_some()
            && usage
                .measurement
                .is_none_or(|measurement| measurement.admit_shape);
        if admit_shape || plain_public && style.alignment == Alignment::Start && !layout.is_rtl() {
            layout.break_all_lines(None);
            self.set_canonical_width(entry);
            if let Some(slot) = short
                && admit_shape
                && (!text_changed || entry.changing_misses < CHANGING_MISS_LIMIT)
            {
                let (allow, touched) = match usage.measurement {
                    Some(measurement) => (true, measurement.promoted_short),
                    None => {
                        let (_, allow_shape, promoted) = self.short_layouts.check_admit(
                            slot,
                            text,
                            style,
                            scale,
                            entry.layout_bytes,
                            allow_ghost_probe,
                        );
                        (allow_shape, promoted)
                    }
                };
                if allow {
                    self.short_layouts.insert_with_touch(
                        slot,
                        text,
                        style,
                        &entry.layout,
                        entry.layout_bytes,
                        touched,
                    );
                }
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

    fn reflow_owned(&mut self, entry: &mut CachedTextLayout, width: WidthKey) -> bool {
        let Some(layout) = Arc::get_mut(&mut entry.layout) else {
            return false;
        };
        entry.same_lines = measured::SameLines::reflow(
            &mut self.reflow_advances,
            layout,
            width,
            &entry.style,
            entry.shareable.then(|| {
                entry
                    .map
                    .as_deref()
                    .map_or(entry.text.as_str(), DisplayMap::text)
            }),
            entry.line_width == Some(None)
                || entry.same_lines.is_some_and(measured::SameLines::verified),
        );
        let cap_trim = self.layout_trim(entry, &entry.layout);
        entry.set_line_width(width, cap_trim);
        true
    }

    fn reflow(&mut self, entry: &mut CachedTextLayout, width: WidthKey) {
        if entry.line_width == Some(width) {
            return;
        }
        // Keep one alternate line layout for styled text. Parley reuses its line
        // storage but allocates breaker state each time it computes new breaks.
        let keep_styled = entry.line_width.is_some()
            && entry
                .rich
                .as_ref()
                .is_some_and(|rich| !rich.spans.is_empty());
        // A displayed paragraph may own its old layout exclusively while the
        // exact final width is already broken in the measurement probe.
        let exact_probe = entry.probe.as_ref().is_some_and(|p| p.width == width);
        if !keep_styled && !exact_probe && self.reflow_owned(entry, width) {
            return;
        }
        if !exact_probe
            && entry.shareable
            && entry.cap_trim.is_none()
            && let Some(slot) = entry.home
            && let Some(probe) =
                self.short_layouts
                    .probe_or_recycle(usize::from(slot), entry, width)
        {
            if probe.width == width {
                entry.layout = probe.layout;
                entry.same_lines = probe.same_lines;
                let cap_trim = self.layout_trim(entry, &entry.layout);
                entry.set_line_width(width, cap_trim);
                return;
            }
            entry.probe = Some(probe);
        }
        self.reflow_probe(entry, width);
        let Some(mut probe) = entry.probe.take() else {
            return;
        };
        let cap_trim = probe.cap_trim;
        std::mem::swap(&mut entry.same_lines, &mut probe.same_lines);
        // Exchanging exact breaks never mutates either layout. A metrics hit may
        // leave the previous width shared until we publish the new display below.
        if let Some(previous_width) = entry.line_width
            && (exact_probe || keep_styled || Arc::get_mut(&mut entry.layout).is_some())
        {
            std::mem::swap(&mut entry.layout, &mut probe.layout);
            probe.width = previous_width;
            probe.cap_trim = entry.cap_trim;
            entry.probe = Some(probe);
        } else {
            // A reused probe may still own the original high-water buffers.
            entry.layout = probe.layout;
        }
        entry.set_line_width(width, cap_trim);
        // A fixed box can reach paint before any definite-width size probe.
        // Publish its actual breaks too, preserving the intrinsic metrics.
        if entry.same_lines.is_some()
            && entry.shareable
            && let Some(slot) = entry.home
        {
            self.short_layouts.publish_probe(
                usize::from(slot),
                entry,
                &entry.layout,
                width,
                entry.same_lines,
                false,
            );
        }
    }

    fn probe<'a>(
        &mut self,
        entry: &'a mut CachedTextLayout,
        width: WidthKey,
    ) -> (&'a TextLayout, Option<CapTrim>) {
        // Preserve displayed breaks while Taffy probes intrinsic widths.
        if entry.line_width != Some(width)
            && (entry.glyph_key.is_some()
                || entry.probe.as_ref().is_some_and(|p| p.width == width)
                || !self.reflow_owned(entry, width))
        {
            let probe = self.reflow_probe(entry, width);
            return (&probe.layout, probe.cap_trim);
        }
        (&entry.layout, entry.cap_trim)
    }

    fn reflow_probe<'a>(
        &mut self,
        entry: &'a mut CachedTextLayout,
        width: WidthKey,
    ) -> &'a ProbeLayout {
        let (mut layout, verified) = match entry.probe.take() {
            Some(probe) if probe.width == width => return entry.probe.insert(probe),
            Some(probe) => (
                probe.layout,
                probe.width.is_none()
                    || probe.same_lines.is_some_and(measured::SameLines::verified),
            ),
            None => (
                Arc::clone(&entry.layout),
                entry.line_width == Some(None)
                    || entry.same_lines.is_some_and(measured::SameLines::verified),
            ),
        };
        let same_lines = measured::SameLines::reflow(
            &mut self.reflow_advances,
            Arc::make_mut(&mut layout),
            width,
            &entry.style,
            entry.shareable.then(|| {
                entry
                    .map
                    .as_deref()
                    .map_or(entry.text.as_str(), DisplayMap::text)
            }),
            verified,
        );
        let cap_trim = self.layout_trim(entry, &layout);
        entry.probe.insert(ProbeLayout {
            same_lines,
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
        if entry.style.writing_mode == WritingMode::VerticalRl {
            return self.columns(
                entry,
                match available {
                    AvailableSpace::Definite(h) => Some(h),
                    AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
                },
                None,
            );
        }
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
    pub(crate) size: [f32; 2],
    pub(crate) lines: usize,
    pub(crate) max_lines: Option<usize>,
    pub(crate) overflow: TextOverflow,
}

impl FullTextMetrics {
    /// Records the measured block and its resolved overflow settings.
    pub const fn new(
        size: [f32; 2],
        lines: usize,
        max_lines: Option<usize>,
        overflow: TextOverflow,
    ) -> Self {
        Self {
            size,
            lines,
            max_lines,
            overflow,
        }
    }

    /// Logical width and height, including the active text box trim.
    pub const fn size(&self) -> [f32; 2] {
        self.size
    }

    /// Number of shaped lines before application of the line limit.
    pub const fn lines(&self) -> usize {
        self.lines
    }

    /// Maximum number of displayed lines.
    pub const fn max_lines(&self) -> Option<usize> {
        self.max_lines
    }

    /// Resolved text overflow policy, including leaf options.
    pub const fn overflow(&self) -> TextOverflow {
        self.overflow
    }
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

    /// Loads native fonts and configures the default regional CJK fallback locale and
    /// platform symbol/emoji tail stack for the requested BCP 47 locale tag (such as
    /// `"zh-Hans"`, `"zh-Hant"`, `"ja"`, `"ko"`, or `"en-US"`).
    ///
    /// Equivalent to calling [`Self::with_system_fonts`] followed by
    /// [`Self::apply_system_locale_defaults`]. Non-CJK, empty, or malformed tags never
    /// panic and still retain the platform UI, symbol, and emoji fallback stack.
    #[cfg(all(feature = "system-fonts", not(target_arch = "wasm32")))]
    pub fn with_system_locale_defaults(bcp47: &str) -> Self {
        let mut cache = Self::with_system_fonts();
        cache.apply_system_locale_defaults(bcp47);
        cache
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
        let numeric_profiles = NumericProfiles::new((bytes / 16).min(64 * 1024));
        let shared_budget =
            bytes - placeholder_bytes - short_layouts.budget() - numeric_profiles.budget();
        // Small caches prioritize keeping their few usable shaped layouts resident.
        let measure_cap = if bytes >= 256 * 1024 { bytes / 4 } else { 0 };
        let system_fonts = db.uses_system_fonts();
        Self {
            shaper: TextShaper::new(
                db.context(),
                system_fonts,
                bytes != 0,
                short_layouts,
                numeric_profiles,
            ),
            database: db,
            entries: Entries::new(shared_budget),
            placeholders: Entries::new(placeholder_bytes),
            measured: Entries::new(measure_cap.saturating_sub(MEASURE_SCRATCH_BUDGET))
                .with_resident_limit(
                    shared_budget - (shared_budget / 8).min(4 * MEASURE_SCRATCH_BUDGET),
                ),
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
            .resident_bytes()
            .saturating_add(scratch)
            .saturating_add(self.shaper.templates.bytes())
            .saturating_add(self.caret_edges.capacity() * size_of::<carets::Edges>());
        self.shared_budget.saturating_sub(reserved)
    }

    fn sync_entry_budget(&mut self) {
        self.measured.settle_loan();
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
        self.shaper.templates = Default::default();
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
                let before = self.resident_count();
                let live = |(owner, _)| {
                    self.trees
                        .get(&owner)
                        .is_none_or(|input| input.removals.is_live())
                };
                self.entries.retain(live);
                self.placeholders.retain(live);
                self.measured.retain(live);
                self.finish_pruning(before);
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
        let before = self.resident_count();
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
        self.finish_pruning(before);
    }

    fn resident_count(&self) -> usize {
        self.measured.len() + self.entries.len() + self.placeholders.len()
    }

    fn finish_pruning(&mut self, before: usize) {
        let removed = before - self.resident_count();
        if removed == 0 {
            return;
        }
        let bulk = removed >= 64;
        self.measured.reclaim_sparse_storage(bulk);
        self.entries.reclaim_sparse_storage(bulk);
        self.placeholders.reclaim_sparse_storage(bulk);
        if self.measured.len() == 0 {
            self.measure_scratch = None;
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
        let allow_ghost_probe = !self.measured_matches(key, content, style, scale);
        let entry = self.entries.begin(key);
        self.shaper.prepare_inner(
            key,
            entry,
            content,
            (style, scale),
            (
                presentation,
                PrepareUse {
                    measurement: None,
                    shared: tree.text_edit(id).is_none() && !tree.has_active_text_decorations(id),
                    numeric_width: None,
                },
                allow_ghost_probe,
            ),
            || self.trees.get(&key.0)?.isolates.get(&key.1),
        );
        if entry.style.writing_mode == WritingMode::VerticalRl {
            self.shaper.columns(entry, Some(bounds.height), None);
            return Some((self.entries.finish(key), bounds));
        }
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
            if let Some(columns) = &entry.columns {
                return FullTextMetrics {
                    size: columns.full_size,
                    lines: columns.full_lines(),
                    max_lines: entry.style.max_lines.map(|n| n.get() as usize),
                    overflow: entry.style.text_overflow,
                };
            }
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
            .flat_map(move |(entry, bounds)| {
                let left = entry
                    .columns
                    .as_ref()
                    .map_or(0., |columns| bounds.width - columns.size[0]);
                let preserve_text = entry.preserve_lines(has_edit, presentation.editable);
                let top_trim = entry.block(preserve_text).top_trim;
                entry
                    .inline_rects(preserve_text, reveal)
                    .map(move |(slot, rect)| (slot, rect.translated([left, -top_trim])))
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
            let reveal = after_shape_limit(style, presentation, &entry.text);
            if let Some(columns) = &entry.columns {
                return columns.link_at(
                    rich,
                    [point[0] - origin_x, point[1] - origin_y],
                    [origin_x - outer.x, origin_y - outer.y],
                    reveal,
                );
            }
            let scale = entry.layout.scale();
            let [x, y] = [(point[0] - origin_x) * scale, (point[1] - origin_y) * scale];
            let marker = (!keep_full)
                .then(|| entry.ellipsis.as_deref().map(TextLayout::width))
                .flatten();
            let limit = entry.style.max_lines.filter(|_| !keep_full);
            let width = entry.line_width.flatten().map(f32::from_bits);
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
        pub fn font_scope(&self) -> FontScope = FontScope::new(self.font_namespace, self.shaper.font_db_rev);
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
            let width = if style.writing_mode == WritingMode::VerticalRl {
                vertical::height_key(max_width)
            } else {
                entry.width_key(max_width, entry.scale())
            };
            (entry.glyph_key == Some((width, false)) && entry.rich.is_none()
                && entry.presentation == TextPresentation::default()
                && entry.numeric.is_none_or(|line| line.matches_width(style, available))
                && entry.matches(text, None, style, scale, self.shaper.font_db_rev)).then_some(&entry.glyphs)
        };
        /// Returns visual-order glyphs for the given inline extent in logical pixels.
        /// For vertical display text, `max_width` is the available column height.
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
            if style.writing_mode == WritingMode::VerticalRl { return true; }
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
                && let Some(size) = self.paint_metrics((tree.id(), id), input, AvailableSpace::Definite(bounds.width))
            {
                let block = size.first_line.map_or(
                    TextBlock { height: size.size.1, top_trim: 0.0 },
                    |first| first.block,
                );
                let origin = align.origin(bounds, [0.0; 2], snap, block, false);
                return origin[1] + offset[1] + size.size.1 + block.top_trim + margin > clip.y;
            }
            true
        };
    }

    /// Measures a Taffy probe in logical pixels at `scale` physical pixels per logical pixel.
    /// For vertical text, pass the inline constraint (available height) as `available_width`.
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

    pub(crate) fn prefers_direct_definite_measure(
        text: &str,
        style: ResolvedTextStyle<'_>,
    ) -> bool {
        style.wraps()
            && style.alignment == Alignment::Start
            && style.direction != TextDirection::Rtl
            && style.letter_spacing == 0.0
            && style.word_spacing == 0.0
            && style.overflow_wrap == super::OverflowWrap::Normal
            && style.max_lines.is_none()
            && !style.text_overflow.is_ellipsis()
            && matches!(style.text_box_trim, TextBoxTrim::Auto | TextBoxTrim::None)
            && text.len().saturating_mul(256) > MEASURE_SCRATCH_BUDGET
    }

    fn measured_matches(
        &self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        scale: f32,
    ) -> bool {
        let mut variations = FontVariationSettings::new();
        MeasureInput::new(content, style, scale, self.font_db_rev(), &mut variations).is_some_and(
            |input| {
                self.measured
                    .get(key)
                    .is_some_and(|entry| entry.matches(input))
            },
        )
    }

    // Culling is read-only. Do not promote a shared measurement to either LRU.
    fn paint_metrics(
        &self,
        key: LayoutKey,
        input: MeasureInput<'_>,
        width: AvailableSpace,
    ) -> Option<MeasuredText> {
        self.measured
            .get(key)
            .filter(|entry| entry.matches(input))
            .and_then(|entry| entry.metrics.get(width, input.scale))
            .or_else(|| self.shaper.short_layouts.peek(input, width))
            .or_else(|| {
                measured::MeasuredTemplates::eligible(input)
                    .then(|| self.shaper.templates.peek(input, width))
                    .flatten()
            })
    }

    fn measure_plain(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        available_width: AvailableSpace,
        scale: f32,
    ) -> Option<MeasuredText> {
        self.measure_plain_impl(key, content, style, available_width, scale, false)
    }

    fn measure_plain_impl(
        &mut self,
        key: LayoutKey,
        content: TextContent<'_>,
        style: ResolvedTextStyle<'_>,
        available_width: AvailableSpace,
        scale: f32,
        layout_leaf: bool,
    ) -> Option<MeasuredText> {
        if style.writing_mode == WritingMode::VerticalRl || self.measured.budget() == 0 {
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
        if layout_leaf && let AvailableSpace::Definite(width) = available_width {
            self.stage_paragraph_breaks(key, input, width);
        }
        // Include the shorter labels that retain node metrics below. Once a
        // MaxContent fit fails they can cross line boundaries on every resize.
        let paragraph_width = match available_width {
            AvailableSpace::Definite(width)
                if layout_leaf && width >= 0. && (65..=4096).contains(&input.text.len()) =>
            {
                let physical = width * input.scale;
                physical.is_finite().then_some(physical)
            }
            _ => None,
        };
        let mut previous = self.measured.get_mut(key);
        let mut metrics = measured::Metrics::default();
        let mut same_node_measured = false;
        if let Some(entry) = previous.as_deref_mut().filter(|entry| entry.matches(input)) {
            same_node_measured = true;
            metrics = *entry.metrics;
            let had_units = entry.units.is_some();
            if let Some(size) = metrics.get(available_width, input.scale).or_else(|| {
                entry.reflow(
                    paragraph_width?,
                    &mut self.shaper.short_layouts,
                    input,
                    available_width,
                )
            }) {
                if !had_units && entry.units.is_some() {
                    self.measured.projection_added();
                }
                self.entries.discard_transient();
                self.measured.touch(key);
                return Some(size);
            }
        }

        let mut numeric = None;
        let template = if measured::MeasuredTemplates::eligible(input) {
            let index = self.shaper.templates.find(input);
            if let Some(i) = index
                && let Some(size) = self.shaper.templates.get(i, available_width, &mut metrics)
            {
                self.entries.discard_transient();
                if size.lines > 1 {
                    let misses = previous.map_or(0, |entry| entry.changing_misses(input, false));
                    MeasuredEntry::store(&mut self.measured, key, input, metrics, misses);
                    self.sync_entry_budget();
                }
                return Some(size);
            }
            // A static paragraph with an embedded number should pay for just
            // its own shape. Look up proven templates immediately, but defer
            // a new alphabet proof until the node changes or is all digits.
            let prove = paragraph_width.is_none()
                || input.text.len() * 256 <= MEASURE_SCRATCH_BUDGET
                || previous.is_some()
                || input.text.bytes().all(|b| b.is_ascii_digit());
            let equivalent = index.is_some()
                || prove && {
                    let result =
                        self.shaper
                            .equivalent_digits(key, input.text, input.style, input.scale);
                    numeric = Some(result.is_some());
                    result == Some(true)
                };
            equivalent.then_some(index)
        } else {
            None
        };
        // Equivalent counters share metrics without retaining a shape per spelling.
        let paragraph =
            input.style.wraps() && input.text.len().saturating_mul(256) > MEASURE_SCRATCH_BUDGET;
        let home = if template.is_some() && !paragraph {
            None
        } else {
            self.shaper
                .short_layouts
                .metrics_slot(input.text, input.style, input.scale)
        };
        let shared = home.and_then(|slot| {
            self.shaper.short_layouts.find_with_touch(
                slot,
                input.text,
                input.style,
                input.scale,
                !same_node_measured,
            )
        });
        // Only the node's own measured history is evidence of churn. A scratch
        // shape can belong to any node, and may not survive the last probe.
        let had_shared = shared.is_some();
        let changing_misses = previous.map_or(0, |entry| {
            entry.changing_misses(input, home.is_some() && !had_shared)
        });
        if let Some(shared) = shared {
            metrics.merge(shared.metrics);
            if let Some(size) = metrics.get(available_width, input.scale).or_else(|| {
                let size = metrics.reflow(shared.units.as_deref()?, paragraph_width?, input.scale);
                shared.metrics = metrics;
                Some(size)
            }) {
                self.entries.discard_transient();
                // Keep width-dependent paragraphs and aligned runs local. A
                // repeated short label whose single-line metrics are width-independent
                // (Start/Left, End/Right with proven fit, or unconstrained MaxContent)
                // already has a complete key in ShortLayouts.
                let single_line_alignment_independent =
                    matches!(input.style.alignment, Alignment::Start | Alignment::Left)
                        || (matches!(input.style.alignment, Alignment::End | Alignment::Right)
                            && (available_width == AvailableSpace::MaxContent
                                || metrics.single_line.is_some()));
                if input.text.len() > 64
                    || size.lines > 1
                    || !single_line_alignment_independent
                    || self.entries.get(key).is_some()
                {
                    let units = shared.units.clone();
                    self.store_paragraph(key, input, metrics, changing_misses, units);
                    self.sync_entry_budget();
                }
                return Some(size);
            }
        }
        if !had_shared
            && let Some((staged_metrics, units)) =
                self.shaper.short_layouts.peek_staged_paragraph(input)
        {
            let mut merged = metrics;
            merged.merge(staged_metrics);
            if let Some(size) = merged.get(available_width, input.scale).or_else(|| {
                let physical = paragraph_width?;
                Some(merged.reflow(&units, physical, input.scale))
            }) {
                self.entries.discard_transient();
                self.store_paragraph(key, input, merged, changing_misses, Some(units));
                self.sync_entry_budget();
                return Some(size);
            }
        }
        let repeated_width_miss = paragraph && metrics.definite.is_some();
        let display = self.entries.get(key);
        let resident = display.is_some();
        let misses = display
            .or(self.measure_scratch.as_ref())
            .map_or(0, |entry| entry.changing_misses);
        let admit_key = changing_misses < CHANGING_MISS_LIMIT && misses < CHANGING_MISS_LIMIT;
        let will_measure_paragraph = paragraph_width.is_some()
            && admit_key
            && template.is_none()
            && metrics.definite.is_none()
            && (paragraph || metrics.single_line.is_some());
        let wants_shape = input.text.len().saturating_mul(256) <= MEASURE_SCRATCH_BUDGET;
        let est_payload_bytes = if will_measure_paragraph {
            // Upper bound on BreakUnits::bytes() (4B advance + 1B code per byte + header).
            input.text.len().saturating_mul(8).saturating_add(256)
        } else if wants_shape && template.is_none() {
            (size_of::<TextLayout>() + 2 * size_of::<usize>())
                .saturating_add(input.text.len().saturating_add(1).saturating_mul(256))
        } else {
            0
        };
        let (admit_key_short, admit_payload_short, promoted_short) =
            if admit_key && let Some(slot) = home {
                self.shaper.short_layouts.check_admit(
                    slot,
                    input.text,
                    input.style,
                    input.scale,
                    est_payload_bytes,
                    !same_node_measured,
                )
            } else {
                (false, false, false)
            };
        // Only build a new projection after template and exact-key lookup.
        // A prior definite measurement without units already tried this shape.
        if let Some(physical) = paragraph_width
            && will_measure_paragraph
            && let Some(size) = self.measure_paragraph(
                key,
                input,
                physical,
                metrics,
                changing_misses,
                (admit_key_short && admit_payload_short)
                    .then_some(home)
                    .flatten(),
            )
        {
            return Some(size);
        }
        let admit_shape_short = wants_shape && admit_payload_short;
        let entry = if resident {
            self.entries.begin(key)
        } else {
            self.entries.discard_transient();
            // Never publish a short label backed by the previous paragraph's
            // much larger, retained Parley buffers.
            if !paragraph
                && self
                    .measure_scratch
                    .as_ref()
                    .is_some_and(|e| e.layout_bytes > MEASURE_SCRATCH_BUDGET)
            {
                self.measure_scratch = None;
            }
            self.measure_scratch.get_or_insert_with(Default::default)
        };
        self.shaper.prepare(
            key,
            entry,
            content,
            (input.style, input.scale),
            (
                TextPresentation::default(),
                PrepareUse {
                    // Large measurement-only shapes should never displace the
                    // working set of visible labels. Paint admits them separately.
                    measurement: Some(MeasureSharing {
                        numeric,
                        home,
                        admit_shape: admit_shape_short,
                        promoted_short,
                    }),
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
                    metrics.record(mode, input.scale, self.shaper.measure(entry, mode));
                }
            }
        }
        let size = self.shaper.measure(entry, available_width);
        let mut wrapped = None;
        if let AvailableSpace::Definite(width) = available_width
            && entry.numeric.is_none()
        {
            let key = entry.width_key(Some(width), input.scale);
            let layout = if entry.line_width == Some(key) {
                Some((&entry.layout, entry.same_lines))
            } else {
                entry
                    .probe
                    .as_ref()
                    .filter(|probe| probe.width == key)
                    .map(|probe| (&probe.layout, probe.same_lines))
            };
            if let Some((layout, range)) = layout {
                wrapped = Some((layout, key, range));
            }
            metrics.record_wrap(
                width * input.scale,
                size,
                wrapped.and_then(|(_, _, range)| range),
            );
        } else {
            metrics.record(available_width, input.scale, size);
        }
        if let Some(slot) = home
            && let Some(shared) = self.shaper.short_layouts.measure_with_touch(
                slot,
                input,
                admit_key_short,
                (had_shared && !same_node_measured) || promoted_short,
            )
        {
            if entry.numeric.is_none() {
                shared.canonical = entry.canonical_width;
            }
            shared.metrics = metrics;
            if let Some((layout, width, range)) = wrapped {
                self.shaper.short_layouts.publish_probe(
                    slot,
                    entry,
                    layout,
                    width,
                    range,
                    admit_key && repeated_width_miss && !resident,
                );
            }
        }
        if let Some(index) = template {
            self.shaper.templates.store(index, input, metrics);
        }
        // Keep multiline measurements local through template eviction.
        let shared_only = template.is_some() && (entry.numeric.is_some() || size.lines <= 1);
        let stored = shared_only
            || MeasuredEntry::store(&mut self.measured, key, input, metrics, changing_misses);
        if resident {
            self.measured.settle_loan();
            self.entries.finish_probe(key, self.entry_budget());
        } else if !stored {
            // Rejected probes keep their normal shape and alternate line layout.
            if let Some(entry) = self.measure_scratch.take() {
                self.sync_entry_budget();
                *self.entries.begin(key) = entry;
                self.entries.finish_probe(key, self.entries.budget());
            } else {
                self.sync_entry_budget();
            }
        } else {
            // Recycle one paragraph's buffers using unused metric capacity. The
            // live high-water charge is deducted from the paint budget below.
            let spare = self
                .measured
                .budget()
                .saturating_sub(self.measured.used_bytes());
            let limit = MEASURE_SCRATCH_BUDGET + spare.min(64 * 1024);
            if entry.estimated_bytes() > limit - size_of::<CachedTextLayout>() {
                self.measure_scratch = None;
            } else if entry.layout_bytes > MEASURE_SCRATCH_BUDGET {
                // Only recycle storage. Shared shapes must pass normal admission.
                entry.font_rev = None;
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
            measurement: None,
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
            if let Some(size) = self.measure_plain_impl(key, content, style, width, scale, true) {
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
            (false, has_editor, has_overlay || placeholder.is_some()),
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
        let allow_ghost_probe = placeholder
            || purpose != ShapePurpose::Display
            || !self.measured_matches(key, content, style, scale);
        let entries = if placeholder {
            &mut self.placeholders
        } else {
            &mut self.entries
        };
        let entry = entries.begin(key);
        let usage = PrepareUse {
            measurement: None,
            // Reveal groups are derived from the shape and retained per node.
            // An after-shaping reveal changes glyph emission only.
            shared: purpose == ShapePurpose::Display && !has_overlay,
            numeric_width: (purpose == ShapePurpose::Display
                && !track_source_groups
                && !has_overlay)
                .then(|| max_width.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite)),
        };
        let updated = self.shaper.prepare_inner(
            key,
            entry,
            content,
            (style, scale),
            (presentation, usage, allow_ghost_probe),
            || {
                if placeholder {
                    None
                } else {
                    self.trees.get(&key.0)?.isolates.get(&key.1)
                }
            },
        );
        let modifier_unit = style
            .text_modifier_range
            .map(|modifier| modifier.unit)
            .filter(|_| !presentation.is_private());
        if entry.style.writing_mode == WritingMode::VerticalRl {
            self.shaper.columns(entry, max_width, modifier_unit);
            return entries.finish(key);
        }
        let scale = entry.scale();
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
            (
                Some(
                    if style.writing_mode == WritingMode::VerticalRl && !presentation.editable {
                        bounds.height
                    } else {
                        bounds.width
                    },
                ),
                scale,
            ),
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
            && entry.columns.is_none()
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
    if let Some(columns) = &entry.columns {
        if columns.size[0] > bounds.width + LAYOUT_WIDTH_FLOAT_TOLERANCE
            || columns.size[1] > bounds.height + LAYOUT_WIDTH_FLOAT_TOLERANCE
        {
            axes = [true; 2];
        }
        return (axes, true, false);
    }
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
    if let Some(columns) = &entry.columns {
        columns.paint(out, entry, glyph_paint, fill, reveal);
        return;
    }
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
        FontSource::new(
            self.face.data.data(),
            self.face.index,
            &self.normalized_coords,
            self.synthesis.embolden(),
            self.synthesis.skew(),
        )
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
mod tests;

#[cfg(test)]
mod shared_text_tests;
