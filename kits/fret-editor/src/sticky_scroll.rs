//! Optional scope headers painted from the frozen editor publication.
use crate::*;
use fret_core::{
    paint::EditorPaintContext,
    text::{
        FontWeight, ParagraphMetricSpan, ParagraphPaintSpan, ParagraphPaintStyle,
        ParagraphShapeRequest, ShapedParagraph, TextDirection, TextLayoutCache, TextStyle,
    },
};
use fret_render::{FontScope, Rect};
use std::fmt::Write;

/// Limits for the pinned stack and its independent paragraph cache.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct StickyScrollConfig {
    /// Maximum number of visible rows.
    pub max_lines: usize,
    /// Maximum fraction of the viewport occupied by headers.
    pub max_height_fraction: f32,
    /// Maximum number of retained header paragraphs, including visible ones.
    pub max_cached_headers: usize,
    /// UTF-8 display byte limit per header, including expanded tabs and ellipsis.
    pub max_header_bytes: usize,
    /// Total retained UTF-8 header payload across all cached paragraphs.
    pub max_cache_bytes: usize,
    /// High 16 bits of the action namespace. The low 48 identify a unique row publication.
    pub action_id_base: u64,
}
impl Default for StickyScrollConfig {
    fn default() -> Self {
        Self {
            max_lines: 5,
            max_header_bytes: 4096,
            max_cache_bytes: 256 * 1024,
            max_height_fraction: 0.4,
            max_cached_headers: 32,
            action_id_base: 0x5354_4943_4B59_0000,
        }
    }
}
/// A pinned declaration and the number of rows above it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StickyScrollHit {
    layer_id: u64,
    publication_gen: u64,
    pub(crate) revision: u64,
    /// Last logical line included by the pinned declaration.
    pub end_line: usize,
    /// Zero-based logical line.
    pub header_line: usize,
    /// Zero-based slot in the frozen stack.
    pub stack_index: usize,
}
#[derive(Default)]
struct Pin {
    line: usize,
    used: u64,
    bytes: std::ops::Range<usize>,
    map: TransformMap,
    metrics: Vec<ParagraphMetricSpan>,
    paint: Vec<ParagraphPaintSpan>,
    paragraph: ShapedParagraph,
    number: ShapedParagraph,
}
// Measure expanded tabs before allocating their display runs. The bounded
// slice can end inside a scalar or cluster, so round down on the source rope.
fn bounded_header(
    map: &mut TransformMap,
    rope: &Rope,
    bytes: std::ops::Range<usize>,
    limit: usize,
    tab: usize,
) -> std::ops::Range<usize> {
    let end = rope.snap_grapheme_floor(bytes.end.min(bytes.start.saturating_add(limit)));
    let prefix = rope.slice(bytes.start..end).unwrap().to_cow();
    let mut column = 0;
    let mut display = 0;
    let mut short = 0;
    for (i, cluster) in grapheme_indices(&prefix) {
        let next = TransformMap::advance_columns(cluster, column, tab);
        display += if cluster == "\t" {
            next - column
        } else {
            cluster.len()
        };
        column = next;
        if display > limit {
            break;
        }
        if display <= limit.saturating_sub('…'.len_utf8()) {
            short = i + cluster.len();
        }
    }
    let truncated = end < bytes.end || display > limit;
    let len = if truncated { short } else { prefix.len() };
    map.append_expanded_tabs(&prefix[..len], bytes.start, 0, tab);
    if truncated && limit >= '…'.len_utf8() {
        map.text.push('…');
    }
    map.text.shrink_to_fit();
    bytes.start..bytes.start + len
}

#[test]
fn oversized_header_reads_and_shapes_only_a_bounded_prefix() {
    let rope = Rope::from_text(&format!("fn e\u{301}\t{}", "x".repeat(3 * 1024 * 1024)));
    for (limit, expected) in [(8, "fn …"), (10, "fn e\u{301}…"), (14, "fn e\u{301}    x…")] {
        let mut map = TransformMap::default();
        let stats = allocation_counter::measure(|| {
            bounded_header(&mut map, &rope, 0..rope.len_bytes(), limit, 8);
        });
        assert!(stats.bytes_total < 4096, "{stats:?}");
        assert_eq!(map.text, expected);
    }
}
impl Pin {
    fn shape(
        &mut self,
        line: usize,
        limit: usize,
        frame: &LayerPreparation<'_>,
        cache: &mut TextLayoutCache,
        pass: &SyntaxPassResult,
    ) {
        let f = frame.snapshot();
        self.line = line;
        let bytes = f.rope.line_content_range(line).unwrap();
        let tab = frame.config().effective_tab_width();
        self.bytes = bounded_header(&mut self.map, &f.rope, bytes, limit, tab);
        self.restyle(f, pass);
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(&self.map.text, frame.style().clone())
                .with_direction(TextDirection::Auto)
                .with_scale_factor(frame.scale())
                .with_metric_spans(&self.metrics),
            &mut self.paragraph,
        );
        let mut number = String::new();
        write!(number, "{}", line + 1).unwrap();
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(&number, frame.style().clone())
                .with_scale_factor(frame.scale()),
            &mut self.number,
        );
    }
    fn restyle(&mut self, f: &PreparedViewportSnapshot, pass: &SyntaxPassResult) {
        let bytes = self.bytes.clone();
        self.paint.clear();
        self.metrics.clear();
        for span in pass.spans_in(bytes.clone()) {
            let range = self
                .map
                .interval(span.start.max(bytes.start)..span.end.min(bytes.end));
            if range.is_empty() {
                continue;
            }
            let mut style = ParagraphPaintStyle::default();
            style.foreground = Some(f.theme.syntax_color(span.kind));
            if span.style == StyleClass::MetricAffecting {
                let mut metric = ParagraphMetricSpan::default();
                metric.range = range.clone();
                metric.weight = Some(FontWeight::new(700.));
                self.metrics.push(metric);
            }
            self.paint.push(ParagraphPaintSpan::new(range, style));
        }
    }
}
struct CacheKey {
    pass: SyntaxPassResult,
    revision: u64,
    font: FontScope,
    style: TextStyle,
    scale: f32,
    tab: usize,
    theme: EditorTheme,
}
struct Row {
    pin: usize,
    y: f32,
    rect: Rect,
    action: OverlayActionId,
    hit: StickyScrollHit,
}
#[derive(Debug, Default)]
struct Publication {
    hits: Vec<(OverlayActionId, StickyScrollHit)>,
    cached: usize,
    bytes: usize,
}
/// Read-only observer of the owning layer's most recent frozen publication.
#[derive(Clone, Debug, Default)]
pub struct StickyScrollHandle(std::rc::Rc<std::cell::RefCell<Publication>>);
impl StickyScrollHandle {
    /// Decode an action from this live publication only.
    pub fn decode_hit_action(&self, action: OverlayActionId) -> Option<StickyScrollHit> {
        self.0
            .borrow()
            .hits
            .iter()
            .find(|(a, _)| *a == action)
            .map(|(_, h)| *h)
    }
    /// Retained paragraph count.
    pub fn cached_header_count(&self) -> usize {
        self.0.borrow().cached
    }
    /// Retained header text bytes after tab expansion and truncation.
    pub fn cached_bytes(&self) -> usize {
        self.0.borrow().bytes
    }
    /// Currently pinned row count.
    pub fn pinned_count(&self) -> usize {
        self.0.borrow().hits.len()
    }
}
fn unique_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Relaxed, Relaxed, |v| v.checked_add(1))
        .expect("sticky identity exhausted")
}
/// Single-owner foreground layer. Obtain a handle before registration.
pub struct StickyScrollLayer {
    layer_id: u64,
    handle: StickyScrollHandle,
    config: StickyScrollConfig,
    key: Option<CacheKey>,
    pins: Vec<Pin>,
    clock: u64,
    scopes: Vec<ScopeHeader>,
    rows: Vec<Row>,
    x: f32,
}
impl Drop for StickyScrollLayer {
    fn drop(&mut self) {
        *self.handle.0.borrow_mut() = Publication::default();
    }
}
impl Default for StickyScrollLayer {
    fn default() -> Self {
        Self::new(Default::default())
    }
}
impl std::fmt::Debug for StickyScrollLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StickyScrollLayer")
            .field("config", &self.config)
            .field("layer_id", &self.layer_id)
            .finish_non_exhaustive()
    }
}
impl StickyScrollLayer {
    /// Create a layer with caller-defined limits.
    pub fn new(config: StickyScrollConfig) -> Self {
        Self {
            layer_id: unique_id(),
            handle: Default::default(),
            config,
            key: None,
            pins: Vec::new(),
            clock: 0,
            scopes: Vec::new(),
            rows: Vec::new(),
            x: 0.,
        }
    }
    /// Observe cache state and decode actions after registration.
    pub fn handle(&self) -> StickyScrollHandle {
        self.handle.clone()
    }
    fn pin(
        &mut self,
        line: usize,
        frame: &LayerPreparation<'_>,
        cache: &mut TextLayoutCache,
        pass: &SyntaxPassResult,
    ) -> Option<usize> {
        self.clock += 1;
        if let Some(i) = self.pins.iter().position(|p| p.used != 0 && p.line == line) {
            self.pins[i].used = self.clock;
            return Some(i);
        }
        let visible = self
            .rows
            .iter()
            .map(|r| self.pins[r.pin].map.text.len())
            .sum::<usize>();
        let limit = self
            .config
            .max_header_bytes
            .min(self.config.max_cache_bytes.saturating_sub(visible));
        if limit < 3 {
            return None;
        }
        let mut pin = Pin::default();
        pin.shape(line, limit, frame, cache, pass);
        pin.used = self.clock;
        let mut bytes = self.pins.iter().map(|p| p.map.text.len()).sum::<usize>();
        while bytes > self.config.max_cache_bytes - pin.map.text.len()
            || self.pins.len() >= self.config.max_cached_headers
                && self.pins.iter().all(|p| p.used != 0)
        {
            let (i, old) = self
                .pins
                .iter()
                .enumerate()
                .filter(|(i, p)| p.used != 0 && !self.rows.iter().any(|r| r.pin == *i))
                .min_by_key(|(_, p)| p.used)?;
            bytes -= old.map.text.len();
            self.pins[i] = Pin::default();
        }
        let i = if let Some(i) = self.pins.iter().position(|p| p.used == 0) {
            self.pins[i] = pin;
            i
        } else {
            self.pins.push(pin);
            self.pins.len() - 1
        };
        Some(i)
    }
}
impl EditorLayer for StickyScrollLayer {
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::ForegroundOverlay
    }
    fn prepare(&mut self, frame: &mut LayerPreparation<'_>, cache: &mut TextLayoutCache) {
        if !frame.is_read_only() {
            return;
        }
        self.rows.clear();
        self.handle.0.borrow_mut().hits.clear();
        let f = frame.snapshot();
        let Some(pass) = f.syntax_pass() else {
            self.key = None;
            self.pins.clear();
            *self.handle.0.borrow_mut() = Publication::default();
            return;
        };
        let code = f.regions.code_rect;
        let surface = f.regions.surface_bounds;
        let h = frame.metrics()[1];
        let limit = self
            .config
            .max_lines
            .min(self.config.max_cached_headers)
            .min((code.height * self.config.max_height_fraction.clamp(0., 1.) / h) as usize);
        let tab = frame.config().effective_tab_width();
        self.x = code.x + frame.config().code_padding_left - f.scroll.0 as f32;
        if self.key.as_ref().is_none_or(|k| {
            k.revision != f.revision
                || (!k.pass.same_publication(pass)
                    && (pass.affects_metrics() || k.pass.affects_metrics()))
                || k.font != f.font_scope()
                || k.style != *frame.style()
                || k.scale != frame.scale()
                || k.tab != tab
        }) {
            self.pins.clear();
            self.key = Some(CacheKey {
                pass: pass.clone(),
                revision: f.revision,
                font: f.font_scope(),
                style: frame.style().clone(),
                scale: frame.scale(),
                tab,
                theme: f.theme,
            });
        } else if let Some(key) = &mut self.key
            && (key.theme != f.theme || !key.pass.same_publication(pass))
        {
            for p in self.pins.iter_mut().filter(|p| p.used != 0) {
                p.restyle(f, pass);
            }
            key.theme = f.theme;
            key.pass = pass.clone();
        }
        let generation = unique_id();
        let mut previous = None;
        for slot in 0..limit {
            let top = code.y + h * slot as f32;
            let Some(line) = f.top_scope_anchor_line(top) else {
                break;
            };
            pass.scope_headers()
                .enclosing_header_lines(line, limit, &mut self.scopes);
            let Some(&scope) = self.scopes.iter().find(|s| {
                previous.is_none_or(|prev| s.header_line > prev) && !f.is_line_folded(s.header_line)
            }) else {
                break;
            };
            if f.line_screen_y_range(scope.header_line)
                .is_some_and(|r| r.end > top)
            {
                break;
            }
            let bottom = f
                .line_screen_y_range(scope.end_line)
                .map_or(top + h, |r| r.end.min(top + h));
            let Some(rect) = Rect::new(
                surface.x,
                top,
                code.x + code.width - surface.x,
                (bottom - top).max(0.),
            )
            .intersection(surface) else {
                break;
            };
            let Some(pin) = self.pin(scope.header_line, frame, cache, pass) else {
                break;
            };
            // Disjoint namespaces must never turn two unique serials into the same token.
            const SERIAL_MASK: u64 = (1 << 48) - 1;
            let serial = unique_id();
            assert!(
                serial <= SERIAL_MASK,
                "sticky publication counter exhausted"
            );
            let action = OverlayActionId::new((self.config.action_id_base & !SERIAL_MASK) | serial);
            let hit = StickyScrollHit {
                layer_id: self.layer_id,
                publication_gen: generation,
                revision: f.revision,
                header_line: scope.header_line,
                end_line: scope.end_line,
                stack_index: slot,
            };
            self.handle.0.borrow_mut().hits.push((action, hit));
            self.rows.push(Row {
                hit,
                pin,
                y: bottom - h,
                rect,
                action,
            });
            previous = Some(scope.header_line);
            if bottom < top + h {
                break;
            }
        }
        let mut p = self.handle.0.borrow_mut();
        p.cached = self.pins.iter().filter(|p| p.used != 0).count();
        p.bytes = self.pins.iter().map(|p| p.map.text.len()).sum();
    }
    fn top_occlusion(&self, f: &PreparedViewportSnapshot) -> f32 {
        self.rows
            .last()
            .map_or(0., |r| r.rect.y + r.rect.height - f.regions.code_rect.y)
    }
    fn hit_regions(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        out.extend(self.rows.iter().map(|r| {
            let mut region =
                OverlayHitRegion::new(OverlayHitId::new(r.action.get()), r.rect, r.action, 1);
            region.sticky = Some(r.hit);
            region
        }));
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        let Some(last) = self.rows.last() else {
            return;
        };
        if f.protected {
            return;
        }
        let t = f.theme;
        let num = f.regions.line_number_rect;
        let hovered = f.sticky_hover;
        for (slot, r) in self.rows.iter().enumerate() {
            let pin = &self.pins[r.pin];
            let hover = hovered.is_some_and(|hit| {
                hit.layer_id == self.layer_id
                    && hit.revision == f.revision
                    && hit.header_line == pin.line
                    && hit.stack_index == slot
            });
            ctx.fill_rect(
                r.rect,
                if hover {
                    t.sticky_scroll_hover_bg
                } else {
                    t.sticky_scroll_bg
                },
            );
            if f.numbers
                && let Some(clip) = r.rect.intersection(num)
            {
                ctx.with_clip(clip, 0., |ctx| {
                    let _ = pin.number.paint_glyphs(
                        [num.x + num.width - 6. - pin.number.width(), r.y],
                        t.line_number,
                        &[],
                        ctx,
                    );
                });
            }
            if let Some(clip) = r.rect.intersection(f.regions.code_rect) {
                ctx.with_clip(clip, 0., |ctx| {
                    let _ =
                        pin.paragraph
                            .paint_glyphs([self.x, r.y], t.foreground, &pin.paint, ctx);
                });
            }
        }
        let g = f.regions.gutter_rect;
        if g.width >= 1. {
            ctx.fill_rect(
                Rect::new(g.x + g.width - 1., g.y, 1., self.top_occlusion(f)),
                t.gutter_divider,
            );
        }
        let bottom = (last.rect.y + last.rect.height).round();
        let strip = |y, height| Rect::new(last.rect.x, y, last.rect.width, height);
        ctx.fill_rect(strip(bottom - 1., 1.), t.sticky_scroll_border);
        let mut shadow = t.sticky_scroll_shadow;
        for i in 0..4 {
            if let Some(r) =
                strip(bottom + i as f32 * 1.5, 1.5).intersection(f.regions.surface_bounds)
            {
                ctx.fill_rect(r, shadow);
            }
            shadow.a *= 0.55;
        }
    }
}
