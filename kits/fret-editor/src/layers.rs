//! Ordered, append-only paint extensions. Layers cannot replace the host draw list.
use crate::*;
use fret_core::{paint::EditorPaintContext, text::TextDecorationStyle};
use fret_render::{Icon, IconPath, IconStyle, Rect};
/// Built-in and host paint ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EditorLayerPass {
    /// Surface background.
    SurfaceUnderlay,
    /// Active rows, indentation and gutter.
    LineUnderlay,
    /// Selection and search fills.
    ContentUnderlay,
    /// Shaped ink and inline elements.
    TextAndInline,
    /// Carets and diagnostics.
    ContentOverlay,
    /// Chrome and popups.
    ForegroundOverlay,
}
/// A geometry request reported back to the layer that submitted it.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum LayerSizing {
    /// Create or resize an owned reservation.
    Resize(BlockBand),
    /// Resize while preserving the reading position within an existing band.
    ResizeCompensated {
        /// Updated reservation.
        band: BlockBand,
        /// Change in prefix height above the visible content.
        scroll_delta_y: f64,
    },
    /// Remove an owned reservation.
    Remove(BlockOwnerId, BlockId),
    /// Update the layer's horizontal extent.
    Width(BlockOwnerId, f32),
}
/// Inputs for shaping virtual content. Reservations are applied by the editor
/// after all extensions have seen the same projection.
#[derive(Debug)]
pub struct LayerPreparation<'a> {
    pub(crate) attachment: EditorAttachment,
    pub(crate) frame: &'a PreparedViewportSnapshot,
    pub(crate) config: &'a EditorViewConfig,
    pub(crate) style: &'a fret_core::text::TextStyle,
    pub(crate) metrics: [f32; 2],
    pub(crate) requests: &'a mut Vec<(usize, LayerSizing)>,
    pub(crate) layer: usize,
    pub(crate) read_only: bool,
    pub(crate) offscreen_budget: &'a mut usize,
    pub(crate) pending: &'a mut bool,
}
impl<'a> LayerPreparation<'a> {
    /// Lifetime fence for actions published during this preparation.
    pub fn attachment(&self) -> EditorAttachment {
        self.attachment.clone()
    }
    /// Current band rectangles and scroll position.
    pub fn snapshot(&self) -> &'a PreparedViewportSnapshot {
        self.frame
    }
    /// Whether shaped content must use private glyph storage.
    pub fn is_protected(&self) -> bool {
        self.frame.protected
    }
    /// Active editor options.
    pub fn config(&self) -> &'a EditorViewConfig {
        self.config
    }
    /// Normalized display scale used for shaping code.
    pub fn scale(&self) -> f32 {
        self.config.effective_scale_factor()
    }
    /// Exact text style used by the code paragraphs.
    pub fn style(&self) -> &'a fret_core::text::TextStyle {
        self.style
    }
    /// Probe advance and line height.
    pub fn metrics(&self) -> [f32; 2] {
        self.metrics
    }
    /// The final projection may refresh paint caches only. Outstanding sizing
    /// requests in this phase schedule a follow-up frame.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }
    /// Claim one deferred measurement from the remaining budget shared by
    /// layers and sizing passes. Read-only reprojections never grant work.
    pub fn take_offscreen_measurement(&mut self) -> bool {
        if self.read_only || *self.offscreen_budget == 0 {
            return false;
        }
        *self.offscreen_budget -= 1;
        true
    }
    /// Schedule another preparation while cooperative layout work remains.
    pub fn request_frame(&mut self) {
        *self.pending = true;
    }
    fn request(&mut self, request: LayerSizing) {
        self.requests.push((self.layer, request));
    }
    /// Retire an owned reservation.
    pub fn remove(&mut self, owner: BlockOwnerId, id: BlockId) {
        self.request(LayerSizing::Remove(owner, id));
    }
    /// Publish a changed intrinsic reservation.
    pub fn resize(&mut self, band: BlockBand) {
        self.request(LayerSizing::Resize(band));
    }
    /// Preserve the first visible virtual row when earlier rows change height.
    pub fn resize_compensated(&mut self, band: BlockBand, scroll_delta_y: f64) {
        if scroll_delta_y.is_finite() {
            self.request(LayerSizing::ResizeCompensated {
                band,
                scroll_delta_y,
            });
        }
    }
    /// Publish an owner-scoped horizontal extent.
    pub fn reserve_width(&mut self, owner: BlockOwnerId, width: f32) {
        self.request(LayerSizing::Width(owner, width));
    }
}
/// Extension rendered after the built-ins in its declared pass.
pub trait EditorLayer {
    /// Retire this registration before the next layout when its external owner drops.
    fn is_retired(&self) -> bool {
        false
    }
    /// Exclusive reservations and presentation decorations retired with this layer.
    fn band_owner(&self) -> Option<BlockOwnerId> {
        None
    }
    /// Close this layer when an intermediate edit deletes its entire source line,
    /// including when the revision history can no longer prove survival.
    fn transient_line_anchor(&self) -> Option<BlockId> {
        None
    }
    /// Discard prepared virtual text immediately when the parent changes privacy mode.
    fn invalidate_prepared_text(&mut self) {}
    /// Refresh bounded virtual content before hit regions and paint are published.
    fn prepare(
        &mut self,
        _frame: &mut LayerPreparation<'_>,
        _cache: &mut fret_core::text::TextLayoutCache,
    ) {
    }
    /// Called after each sizing attempt. Commit published state only on success.
    fn sizing_result(&mut self, _request: LayerSizing, _accepted: bool) {}
    /// Stable position within the sandwich.
    fn pass(&self) -> EditorLayerPass;
    /// Foreground layers contributing top occlusion must finalize its geometry here.
    /// All layers receive the resolved height in their final read-only `prepare` call.
    /// That call must leave `top_occlusion` unchanged until the next projection.
    fn prepare_occlusion(&mut self, _frame: &LayerPreparation<'_>, _cache: &mut TextLayoutCache) {}
    /// Height of opaque foreground content covering the top of the code viewport.
    fn top_occlusion(&self, _snapshot: &PreparedViewportSnapshot) -> f32 {
        0.
    }
    /// Emit surface-local pointer targets once when freezing the presentation.
    fn hit_regions(&self, _snapshot: &PreparedViewportSnapshot, _out: &mut Vec<OverlayHitRegion>) {}
    /// Offer wheel input to a frozen hit. Return the unconsumed delta per axis.
    fn wheel(&mut self, _hit: OverlayHitRegion, delta: [f32; 2]) -> [f32; 2] {
        delta
    }
    /// Append primitives using the frozen presentation coordinates.
    fn paint(&self, snapshot: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>);
}
/// Host-owned column between the fold gutter and text.
pub trait GutterColumn {
    /// Retire this column when its external owner drops.
    fn is_retired(&self) -> bool {
        false
    }
    /// Measure against the previous complete publication (empty on the first frame).
    fn width(&self, snapshot: &PreparedViewportSnapshot) -> f32;
    /// Draw within the allotted band.
    fn paint(
        &self,
        snapshot: &PreparedViewportSnapshot,
        rect: Rect,
        ctx: &mut EditorPaintContext<'_>,
    );
    /// Return true to consume a press on the given logical line.
    fn on_click(
        &mut self,
        _snapshot: &PreparedViewportSnapshot,
        _line: usize,
        _point: [f32; 2],
    ) -> bool {
        false
    }
}
/// Append additional ticks to the right-hand ruler.
pub trait OverviewContributor {
    /// Retire this registration before the next layout when its external owner drops.
    fn is_retired(&self) -> bool {
        false
    }
    /// Snapshot-dependent by default. Return false for data-only markers and
    /// call `EditorView::invalidate_overview_cache` on external changes.
    fn is_dynamic(&self) -> bool {
        true
    }
    /// Append logical line markers for this publication.
    fn contribute(&self, snapshot: &PreparedViewportSnapshot, out: &mut Vec<OverviewMarker>);
}
pub(crate) fn underline(v: UnderlineStyle) -> TextDecorationStyle {
    match v {
        UnderlineStyle::Solid => TextDecorationStyle::Solid,
        UnderlineStyle::Wavy => TextDecorationStyle::Wavy,
        UnderlineStyle::Dashed => TextDecorationStyle::Dashed,
        UnderlineStyle::Dotted => TextDecorationStyle::Dotted,
    }
}
#[derive(Default)]
pub(crate) struct Extensions {
    pub columns: Vec<(GutterColumnHandle, Box<dyn GutterColumn>)>,
    pub contributors: Vec<(OverviewContributorHandle, Box<dyn OverviewContributor>)>,
    pub layers: Vec<(LayerHandle, EditorLayerPass, Box<dyn EditorLayer>)>,
    pub static_markers: Vec<OverviewMarker>,
    pub overview_data_gen: u64,
    pub overview_cached_gen: u64,
    gutter: Gutter,
}
struct Gutter {
    right: Icon,
    down: Icon,
}
impl Default for Gutter {
    fn default() -> Self {
        let chevron_right = Icon::new([IconPath::new(
            "M9 6l6 6-6 6",
            IconStyle::Stroke { width: 2.0 },
        )]);
        let chevron_down = Icon::new([IconPath::new(
            "M6 9l6 6 6-6",
            IconStyle::Stroke { width: 2.0 },
        )]);
        Self {
            right: chevron_right,
            down: chevron_down,
        }
    }
}
impl Gutter {
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        let t = f.theme;
        let r = f.regions;
        let g = r.gutter_rect;
        if g.width <= 0. {
            return;
        }
        ctx.fill_rect(g, t.gutter_background);
        ctx.fill_rect(
            Rect::new(g.x + g.width - 1., g.y, 1., g.height),
            t.gutter_divider,
        );
        for s in &f.gutter {
            let active = s.line == f.active_line;
            let first = s.first;
            if active && f.highlight_line {
                ctx.fill_rect(
                    Rect::new(g.x, first.y, g.width, s.bounds.end - s.bounds.start),
                    t.active_line_gutter_bg,
                );
            }
            if f.numbers
                && let Some((_, number)) = f.line_numbers.get(&s.line)
            {
                let num = r.line_number_rect;
                ctx.with_clip(num, 0., |ctx| {
                    let _ = number.paint_glyphs(
                        [num.x + num.width - 6. - number.width(), first.y],
                        if active {
                            t.line_number_active
                        } else {
                            t.line_number
                        },
                        &[],
                        ctx,
                    );
                });
            }
            if r.fold_column_rect.width > 0. && s.foldable {
                let folded = s.collapsed;
                ctx.push_icon(
                    if folded { &self.right } else { &self.down },
                    compute_fold_chevron_rect(r.fold_column_rect, first),
                    if folded || active {
                        t.fold_chevron_active
                    } else {
                        t.fold_chevron
                    },
                );
            }
            if let Some(color) = s.accent {
                ctx.fill_rect(Rect::new(g.x, first.y, 2., first.height), color);
            }
            if let Some(diff) = s.diff {
                ctx.fill_rect(
                    Rect::new(g.x + 1., first.y, 3., s.bounds.end - s.bounds.start),
                    match diff {
                        GitDiffKind::Added => t.git_added,
                        GitDiffKind::Deleted => t.git_deleted,
                        GitDiffKind::Modified => t.git_modified,
                    },
                );
            }
        }
    }
}
struct Content;
impl Content {
    fn paint(
        pass: EditorLayerPass,
        f: &PreparedViewportSnapshot,
        ctx: &mut EditorPaintContext<'_>,
    ) {
        let t = f.theme;
        let code = f.regions.code_rect;
        match pass {
            EditorLayerPass::LineUnderlay => {
                if f.highlight_line
                    && let Some(y) = f.line_screen_y_range(f.active_line)
                {
                    ctx.fill_rect(
                        Rect::new(code.x, y.start, code.width, y.end - y.start),
                        t.active_line_bg,
                    );
                }
                for s in f.map.rows() {
                    if f.indent_step > 0. {
                        for n in 0..s.indent {
                            ctx.fill_rect(
                                Rect::new(
                                    s.origin[0] + n as f32 * f.indent_step,
                                    s.origin[1],
                                    1.,
                                    s.paragraph.height(),
                                ),
                                t.indent_guide,
                            );
                        }
                    }
                }
            }
            EditorLayerPass::ContentUnderlay => {
                for &(r, style) in &f.fills {
                    ctx.rounded_rect(r, style.radius, style.fill);
                }
                for &(r, style) in &f.fills {
                    if style.radius > 0. {
                        ctx.stroke_rounded_rect(r, style.radius, style.width, style.border);
                    } else {
                        ctx.stroke_rect(r, style.width, style.border);
                    }
                }
            }
            EditorLayerPass::TextAndInline => {
                for s in f.map.rows() {
                    let _ = s
                        .paragraph
                        .paint_glyphs(s.origin, t.foreground, &s.paint, ctx);
                }
            }
            EditorLayerPass::ContentOverlay => {
                for line in &f.underlines {
                    let r = line.rect;
                    // Match the minimum envelope of the core pattern renderer.
                    let (factor, minimum) = match line.style {
                        TextDecorationStyle::Solid => (1., 0.),
                        TextDecorationStyle::Wavy => (3., 3.5),
                        TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => (1.5, 2.),
                    };
                    let t = line.thickness.min(r.height / factor);
                    let envelope = (factor * t).max(minimum);
                    let stroke =
                        Rect::new(r.x, r.y + (r.height - envelope.max(2.)).max(0.), r.width, t);
                    if envelope > r.height {
                        ctx.with_clip(r, 0., |ctx| {
                            ctx.decoration_underline(stroke, line.color, line.style)
                        });
                    } else {
                        ctx.decoration_underline(stroke, line.color, line.style);
                    }
                }
                for &(r, c) in &f.carets {
                    ctx.fill_rect(r, c);
                }
            }
            _ => {}
        }
    }
}
impl Extensions {
    pub const PASSES: [EditorLayerPass; 6] = {
        use EditorLayerPass::*;
        [
            SurfaceUnderlay,
            LineUnderlay,
            ContentUnderlay,
            TextAndInline,
            ContentOverlay,
            ForegroundOverlay,
        ]
    };
    pub fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        use EditorLayerPass::*;
        for pass in Self::PASSES {
            match pass {
                SurfaceUnderlay => ctx.fill_rect(f.regions.surface_bounds, f.theme.background),
                ForegroundOverlay => {
                    for &bar in f.scrollbars.iter().flatten() {
                        ctx.fill_rect(bar, f.theme.minimap.slider_fill);
                    }
                    ctx.with_clip(f.regions.minimap_rect, 0., |ctx| {
                        for &(rect, color) in &f.bars {
                            ctx.fill_rect(rect, color);
                        }
                    });
                }
                _ => {
                    if pass == LineUnderlay {
                        self.gutter.paint(f, ctx);
                        for ((_, col), &rect) in self.columns.iter().zip(&f.columns) {
                            ctx.with_clip(rect, 0., |ctx| col.paint(f, rect, ctx));
                        }
                    }
                    ctx.with_clip(f.regions.code_rect, 0., |ctx| Content::paint(pass, f, ctx));
                }
            }
            for (_, rank, layer) in &self.layers {
                if *rank == pass {
                    ctx.with_opacity(1., |child| layer.paint(f, child));
                }
            }
        }
        f.completion.paint(f.theme, ctx);
    }
}
pub(crate) fn compute_fold_chevron_rect(
    fold_column_rect: Rect,
    first_visual_line_screen: Rect,
) -> Rect {
    let mid_y = first_visual_line_screen.y + first_visual_line_screen.height * 0.5;
    let size = (first_visual_line_screen.height * 0.62)
        .clamp(10.0, 24.0)
        .min(fold_column_rect.width.max(8.0));
    let x = fold_column_rect.x + (fold_column_rect.width - size) * 0.5;
    let y = mid_y - size * 0.5;
    Rect::new(x, y, size, size)
}

use fret_core::text::{ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle};

#[derive(Clone, Copy)]
pub(super) struct MenuPlacement {
    bounds: Rect,
    first: usize,
    height: f32,
    batch_gen: u64,
}
impl MenuPlacement {
    pub(super) fn hit(self, [x, y]: [f32; 2]) -> Option<(u64, usize)> {
        let r = self.bounds;
        (x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height).then(|| {
            (
                self.batch_gen,
                self.first + ((y - r.y) / self.height) as usize,
            )
        })
    }
}

/// A bounded set of retained labels. Hosts can instead use a native popup.
#[derive(Default)]
pub(crate) struct CompletionMenu {
    pub bounds: Option<Rect>,
    first: usize,
    selected: usize,
    count: usize,
    height: f32,
    batch_gen: u64,
    rows: Vec<(String, ShapedParagraph)>,
}
impl CompletionMenu {
    pub fn prepare(
        &mut self,
        session: &CompletionSession,
        caret: Rect,
        code: Rect,
        cache: &mut TextLayoutCache,
        style: &TextStyle,
        scale: f32,
    ) {
        self.batch_gen = session.batch_gen;
        self.height = caret.height.max(12.) + 4.;
        let above = caret.y - code.y;
        let below = code.height - above - caret.height;
        let capacity = (above.max(below) / self.height) as usize;
        self.count = capacity.min(8).min(session.matches().len());
        if self.count == 0
            || above < 0.
            || below < 0.
            || caret.x < code.x
            || caret.x >= code.x + code.width
        {
            return;
        }
        self.selected = session.selected_index();
        self.first = self
            .selected
            .saturating_sub(self.count / 2)
            .min(session.matches().len() - self.count);
        let mut width = 140f32;
        for index in 0..self.count {
            let label = &session.item(self.first + index).unwrap().label;
            let label = &label[..label.floor_char_boundary(512)];
            if self.rows.len() <= index {
                self.rows.push(Default::default());
            }
            let (key, paragraph) = &mut self.rows[index];
            if key != label || !paragraph.is_compatible_with(cache) {
                key.clear();
                key.push_str(label);
                cache.shape_paragraph(
                    &ParagraphShapeRequest::new(label, style.clone()).with_scale_factor(scale),
                    paragraph,
                );
            }
            width = width.max(paragraph.width() + 20.);
        }
        width = width.min(code.width);
        let height = self.height * self.count as f32;
        let x = caret.x.min(code.x + code.width - width);
        let y = if below >= height {
            caret.y + caret.height
        } else {
            caret.y - height
        };
        self.bounds = Some(Rect::new(x, y, width, height));
    }
    pub(super) fn placement(&self) -> Option<MenuPlacement> {
        Some(MenuPlacement {
            bounds: self.bounds?,
            first: self.first,
            height: self.height,
            batch_gen: self.batch_gen,
        })
    }
    pub fn hit_identity(&self, pos: [f32; 2]) -> Option<(u64, usize)> {
        self.placement()?.hit(pos)
    }
    pub fn hit(&self, pos: [f32; 2]) -> Option<usize> {
        self.hit_identity(pos).map(|(_, row)| row)
    }
    fn paint(&self, t: EditorTheme, ctx: &mut EditorPaintContext<'_>) {
        let Some(r) = self.bounds else { return };
        ctx.with_clip(r, 0., |ctx| {
            ctx.fill_rect(r, t.gutter_background);
            for (i, (_, label)) in self.rows.iter().take(self.count).enumerate() {
                let y = r.y + self.height * i as f32;
                if self.first + i == self.selected {
                    ctx.fill_rect(Rect::new(r.x, y, r.width, self.height), t.selection_bg);
                }
                let _ = label.paint_glyphs([r.x + 10., y + 2.], t.foreground, &[], ctx);
            }
        });
    }
}

pub(crate) fn unique_layer_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Relaxed, Relaxed, |v| v.checked_add(1))
        .expect("layer identity exhausted")
}

// Sharing the serial across layers prevents namespaces with the same high bits
// from resolving a stale action against a different layer's current publication.
/// Allocate a unique action for one publication, preserving the high 16 namespace bits.
pub fn fresh_publication_action(base: u64) -> crate::OverlayActionId {
    const SERIAL_MASK: u64 = (1 << 48) - 1;
    let serial = unique_layer_id();
    assert!(
        serial <= SERIAL_MASK,
        "overlay publication counter exhausted"
    );
    crate::OverlayActionId::new((base & !SERIAL_MASK) | serial)
}
