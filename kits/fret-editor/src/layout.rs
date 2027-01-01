//! Prepare geometry once, then expose only read-only frame queries.
use super::*;
#[path = "transform.rs"]
mod transform;
use fret_core::{
    layout::Length,
    text::{
        FontStyle, FontWeight, LineHeight, OverflowWrap, ParagraphPaintSpan, ParagraphPaintStyle,
        ParagraphShapeRequest, WhiteSpace,
    },
};
use std::collections::{BTreeMap, BTreeSet};
use transform::{leading_indent_columns, paint_spans, transform};
#[derive(Default)]
pub(super) struct LayoutWork {
    pub provider_scopes: Option<ScopeHeaderIndex>,
    pub(super) column_widths: Vec<f32>,
    pub pending_sizing: bool,
    offscreen_budget: usize,
    draining_owner_chunks: BTreeSet<usize>,
    pub folds_dirty: bool,
    pub ghost_anchor: Option<usize>,
    style: Option<TextStyle>,
    navigation: ShapedParagraphCache,
    pub(super) queried_slice: Option<(usize, Range<usize>)>,
    bracket_scratch: BracketScratch,
    pub bracket_key: Option<(u64, usize, &'static str)>,
    bracket: Option<[usize; 2]>,
    pub custom_width: f32,
    pub bands: bands::BandIndex,
    pub compensation: f64,
    alignment_rounds: u64,
    lines: Vec<Range<usize>>,
    text: String,
    map: TransformMap,
    metrics: Vec<ParagraphMetricSpan>,
    tokens: Vec<HighlightSpan>,
    features: BTreeMap<u32, fret_core::text::FontFeatureSettings>,
    probe: ShapedParagraph,
    pub(super) widths_pending_remeasure: bool,
    natural_width: f32,
    width_progress: Option<WidthProgress>,
    line_widths: BTreeMap<usize, u32>,
    pub(super) pending_metrics: BTreeSet<usize>,
    widths: BTreeSet<(u32, usize)>,
    inlays: Vec<(usize, Option<BlockOwnerId>, Decoration)>,
    chunks: BTreeMap<usize, Vec<Chunk>>,
    pub queue: std::collections::VecDeque<(usize, usize)>,
    width: Option<f32>,
    pub word_scratch: String,
    pub move_tagged: Vec<(SelectionRange, bool)>,
    pub standalone: Vec<(Rect, fret_render::Color)>,
    pub minimap: MinimapRenderer,
    paint: transform::PaintScratch,
    underlines: ClauseResolver,
    #[cfg(test)]
    cluster_visits: usize,
    #[cfg(test)]
    chunk_builds: usize,
}
/// A disjoint UTF-8 span, underline style and logical stroke thickness.
pub type PreeditUnderline = (Range<usize>, fret_core::text::TextDecorationStyle, f32);

/// Resolve a complete marked string once for reuse during paint. Selected
/// targets take priority, followed by the last supplied clause at each byte.
pub fn preedit_underlines(
    text: &str,
    clauses: &[fret_core::text::PreeditClause],
) -> Result<Vec<PreeditUnderline>, fret_core::text::TextInputError> {
    let validated = target::validate_clauses(text, clauses)?;
    let mut resolver = ClauseResolver::default();
    resolver.resolve(0..text.len(), &validated, std::convert::identity);
    Ok(resolver.clause_spans)
}
#[derive(Default)]
struct ClauseResolver {
    clause_edges: Vec<(usize, usize, usize)>,
    clause_spans: Vec<PreeditUnderline>,
    active_clauses: std::collections::BinaryHeap<(bool, usize, usize)>,
}
impl ClauseResolver {
    fn resolve(
        &mut self,
        whole: Range<usize>,
        clauses: &[ValidatedClause],
        project: impl Fn(Range<usize>) -> Range<usize>,
    ) {
        // Endpoints partition the mark. Selected targets win, then
        // the last supplied clause. Uncovered ink stays solid.
        let edges = &mut self.clause_edges;
        let active = &mut self.active_clauses;
        edges.clear();
        active.clear();
        self.clause_spans.clear();
        edges.extend([(whole.start, 0, 0), (whole.end, 0, 0)]);
        for (i, clause) in clauses.iter().enumerate() {
            let r = project(clause.bytes.clone());
            if !r.is_empty() {
                edges.extend([(r.start, r.end, i), (r.end, 0, 0)]);
            }
        }
        edges.sort_unstable();
        for pair in edges.windows(2) {
            let (start, end, i) = pair[0];
            if end > start {
                active.push((
                    clauses[i].clause.style()
                        == fret_core::text::PreeditClauseStyle::TargetSelected,
                    i,
                    end,
                ));
            }
            let stop = pair[1].0;
            if start == stop {
                continue;
            }
            while active.peek().is_some_and(|c| c.2 <= start) {
                active.pop();
            }
            let (style, thickness) = active.peek().map_or(
                (fret_core::text::TextDecorationStyle::Solid, 1.),
                |&(selected, i, _)| {
                    (
                        clauses[i].clause.underline(),
                        if selected { 2. } else { 1. },
                    )
                },
            );
            if let Some((span, prev, weight)) = self.clause_spans.last_mut()
                && *prev == style
                && *weight == thickness
                && span.end == start
            {
                span.end = stop;
            } else {
                self.clause_spans.push((start..stop, style, thickness));
            }
        }
    }
}
// The last complete width remains authoritative until every intersecting slice is ready.
struct WidthProgress {
    line: usize,
    next: usize,
    dx: f32,
    dy: f32,
    window: Range<f32>,
}
#[derive(Clone)]
struct Chunk {
    start_col: usize,
    rows: usize,
    bytes: Range<usize>,
    height: f32,
    preedit_anchor: Option<usize>,
    suffix_slice: bool,
    max_width: f32,
    advance_x: f32,
    hard_break: bool,
    estimated: bool,
    queued: bool,
    plain: bool,
}
impl Chunk {
    fn at_byte(parts: &[Self], byte: usize, affinity: VisualAffinity) -> Option<usize> {
        parts
            .iter()
            .position(|c| c.preedit_anchor == Some(byte))
            .or_else(|| resolve_seam(0..parts.len(), byte, affinity, |&i| parts[i].bytes.clone()))
    }
    fn next_x(&self, x: f32) -> f32 {
        if self.hard_break {
            self.advance_x
        } else {
            x + self.advance_x
        }
    }
    fn extent(parts: &[Self]) -> (f32, f32) {
        parts.iter().fold((0., 0.), |(x, right), c| {
            (c.next_x(x), right.max(c.right(x)))
        })
    }
    fn right(&self, x: f32) -> f32 {
        self.origin_x(x) + self.max_width
    }
    fn origin_x(&self, x: f32) -> f32 {
        if self.hard_break { 0. } else { x }
    }
    fn intersects(&self, x: f32, window: &Range<f32>) -> bool {
        self.right(x) >= window.start && self.origin_x(x) <= window.end
    }
}
impl LayoutWork {
    fn clause_spans(
        &mut self,
        map: &TransformMap,
        run: &TransformRun,
        raw: Range<usize>,
        clauses: &[ValidatedClause],
    ) {
        let whole = map.preedit_ink(run.display.clone());
        let display =
            |byte: usize| map.preedit_display(run, byte.clamp(raw.start, raw.end) - raw.start);
        self.underlines.resolve(whole, clauses, |bytes| {
            let (a, b) = (display(bytes.start), display(bytes.end));
            if a < b { map.preedit_ink(a..b) } else { a..a }
        });
    }

    // Both input streams are in logical order. Merge touching visual ink in
    // either direction, but never bridge a visual gap or a line break.
    fn underline_mark(
        &mut self,
        slot: &ParagraphSlot,
        color: fret_render::Color,
        out: &mut Vec<PreparedUnderline>,
    ) {
        let mut spans = self.underlines.clause_spans.iter();
        let Some(mut span) = spans.next() else { return };
        let mut first = out.len();
        for run in &slot.mark_runs {
            let line = &slot.paragraph.visual_lines()[run.line()];
            let mut byte = run.bytes().start;
            let rtl = run.direction() == fret_core::text::TextDirection::Rtl;
            for (i, &len) in run.lengths().iter().enumerate() {
                #[cfg(test)]
                {
                    self.cluster_visits += 1;
                }
                let start = byte;
                byte += usize::from(len);
                while start >= span.0.end {
                    let Some(next) = spans.next() else { return };
                    span = next;
                    first = out.len();
                }
                let width = run.widths()[i];
                if byte <= span.0.start || width <= 0. {
                    continue;
                }
                let x = if rtl {
                    run.bounds().width - run.positions()[i] - width
                } else {
                    run.positions()[i]
                };
                let y = &line.y_range;
                let rect = Rect::new(run.bounds().x + x, y.start, width, y.end - y.start)
                    .translated(slot.origin);
                if out.len() > first
                    && let Some(prev) = out.last_mut()
                    && prev.rect.y == rect.y
                    && ((prev.rect.x + prev.rect.width - rect.x).abs() < 0.01
                        || (rect.x + rect.width - prev.rect.x).abs() < 0.01)
                {
                    prev.rect = prev.rect.bounding_union(rect).unwrap_or(prev.rect);
                } else {
                    out.push(PreparedUnderline {
                        rect,
                        color,
                        style: span.1,
                        thickness: span.2,
                    });
                }
            }
        }
    }

    // Only sliced or owner-sized lines need individual retirement. Ordinary
    // text shares a high-water mark so scrolling does not index the document.
    // Nonnegative f32 widths sort in bit order.
    fn record_width(&mut self, line: usize, width: f32) {
        let bits = width.max(0.).to_bits();
        if let Some(old) = self.line_widths.insert(line, bits) {
            if old == bits {
                return;
            }
            self.widths.remove(&(old, line));
        }
        self.widths.insert((bits, line));
    }
    fn retire_width(&mut self, line: usize) {
        self.width_progress.take_if(|p| p.line == line);
        if let Some(old) = self.line_widths.remove(&line) {
            self.widths.remove(&(old, line));
        }
    }
    pub(super) fn max_content_width(&self) -> f64 {
        self.widths
            .last()
            .map_or(0., |&(bits, _)| f64::from(f32::from_bits(bits)))
            .max(f64::from(self.natural_width))
    }
    pub(super) fn invalidate_lines(&mut self, lines: std::ops::RangeInclusive<usize>) {
        self.width_progress.take_if(|p| lines.contains(&p.line));
        // Only unwrapped lines have individual widths. Keep the last complete
        // width until the visible pass or a budgeted offscreen pass replaces it.
        self.pending_metrics
            .extend(self.line_widths.range(lines.clone()).map(|(&line, _)| line));
        if self.chunks.range(lines.clone()).next().is_some() {
            while let Some((&line, _)) = self.chunks.range(lines.clone()).next() {
                self.chunks.remove(&line);
                if self.draining_owner_chunks.remove(&line) {
                    self.pending_metrics.insert(line);
                }
            }
            self.queue.retain(|(line, _)| !lines.contains(line));
        }
    }

    fn reset_extents(&mut self, viewport: &mut VirtualLineViewport) {
        self.draining_owner_chunks.clear();
        self.pending_metrics.clear();
        self.bands.reset_metrics(viewport);
    }

    pub fn invalidate_chunks(&mut self) {
        self.widths_pending_remeasure |= !self.widths.is_empty() || self.natural_width > 0.;
        self.natural_width = 0.;
        self.widths.clear();
        self.line_widths.clear();
        self.width_progress = None;
        self.chunks.clear();
        self.queue.clear();
        // A long wrapped line may already have handed off to the chunk queue.
        // Its provisional extent still needs replacing after a cache flush.
        self.pending_metrics.append(&mut self.draining_owner_chunks);
    }
}
impl EditorView {
    pub(super) fn invalidate_owner_metrics(&mut self, lines: std::ops::RangeInclusive<usize>) {
        // The suffix still owns its decorations in source space, but its
        // columns and measurements belong to the spliced paragraph as well.
        if let Some(pre) = &self.input.ime_preedit {
            let range = pre.replace_range();
            let head = self.rope.byte_to_line(range.start);
            if !lines.contains(&head) && lines.contains(&self.rope.byte_to_line(range.end)) {
                self.invalidate_paragraph_metrics(head..=head);
            }
        }
        self.invalidate_paragraph_metrics(lines);
    }
    fn invalidate_paragraph_metrics(&mut self, lines: std::ops::RangeInclusive<usize>) {
        self.work.invalidate_lines(lines.clone());
        self.needs_layout = true;
        if !self.config.word_wrap {
            return;
        }
        // Preserve the exact prefix until the replacement is measured. In
        // particular the reading point may be deep inside this paragraph.
        for line in lines {
            let Some(old) = self.row_height_breakdown(line) else {
                continue;
            };
            if !old.measured() && old.natural_content() == self.default_line_height {
                continue;
            }
            let row = self.viewport.folds().doc_line_to_visible(line);
            let h = self.work.bands.measure(line, old.natural_content(), false);
            self.viewport.extents_mut().set_exact(row, h.total(), false);
            self.work.bands.changed(line);
            self.work.pending_metrics.insert(line);
        }
    }
    pub(super) fn reset_metrics(&mut self) {
        self.work.style = None;
        self.work.navigation = Default::default();
        self.work.probe = Default::default();
        self.work.invalidate_chunks();
        self.work.reset_extents(&mut self.viewport);
        self.needs_layout = true;
    }
    /// Resolve a kernel style token to OpenType features for shaping metric spans.
    pub fn set_font_features(
        &mut self,
        token: StyleTokenId,
        features: fret_core::text::FontFeatureSettings,
    ) {
        self.work.features.insert(token.0, features);
        self.work.invalidate_chunks();
        self.needs_layout = true;
    }
    pub(super) fn ensure_frame(&mut self, cache: &mut TextLayoutCache) {
        self.dismiss_expired_completion();
        if !self.is_attached()
            || self.needs_layout
            || self.pointer.drag_rehit_pending
            || !self.work.probe.is_compatible_with(cache)
        {
            self.layout_frame(self.surface_bounds, cache);
        }
    }
    /// Add coordinator solver rounds to the next publication. Resets on every prepare, including idle frames.
    pub fn record_alignment_rounds(&mut self, rounds: u64) {
        self.work.alignment_rounds = self.work.alignment_rounds.saturating_add(rounds);
    }
    /// Freeze a complete publication. Scroll, theme and store changes take effect here.
    pub fn prepare_frame(
        &mut self,
        bounds: Rect,
        cache: &mut TextLayoutCache,
    ) -> &PreparedViewportSnapshot {
        self.layout_frame(bounds, cache);
        self.publish_completion();
        &self.frame
    }
    fn retire_dropped_extensions(&mut self) {
        while let Some(handle) = self
            .extensions
            .layers
            .iter()
            .find_map(|(h, _, layer)| layer.is_retired().then_some(*h))
        {
            self.remove_layer(handle);
        }
        for i in (0..self.extensions.columns.len()).rev() {
            if self.extensions.columns[i].1.is_retired() {
                self.remove_gutter_column(self.extensions.columns[i].0);
            }
        }
        let count = self.extensions.contributors.len();
        self.extensions
            .contributors
            .retain(|(_, c)| !c.is_retired());
        if count != self.extensions.contributors.len() {
            self.invalidate_overview_cache();
        }
    }
    // Input also needs current geometry, but cannot publish a new menu to the host.
    fn layout_frame(&mut self, bounds: Rect, cache: &mut TextLayoutCache) {
        self.retire_dropped_extensions();
        self.frame
            .provider_scopes
            .clone_from(&self.work.provider_scopes);
        self.work.pending_sizing = false;
        self.work.offscreen_budget = self.config.max_off_viewport_measurements_per_frame.min(16);
        self.prepare_pass(bounds, cache, false);
        if !self.detached {
            for _ in 0..2 {
                self.prepare_layers(cache, false);
                if !self.needs_layout {
                    break;
                }
                self.reproject(bounds, cache);
            }
            self.settle_drag(bounds, cache);
            self.finish_projection(cache);
        }
    }

    // A selection-dependent band can move the row underneath a stationary
    // pointer. Bound feedback and defer further oscillation to the next frame.
    fn settle_drag(&mut self, bounds: Rect, cache: &mut TextLayoutCache) {
        if !std::mem::take(&mut self.pointer.drag_rehit_pending)
            || !self.pointer.drag_mode.selecting()
            || self.input.ime_preedit.is_some()
        {
            return;
        }
        for _ in 0..2 {
            let before = self.visible_ghost_anchor();
            if !self.update_drag_selection(cache) {
                return;
            }
            let ghost_changed = before != self.visible_ghost_anchor();
            if ghost_changed {
                self.reproject(bounds, cache);
            } else {
                let style = self.work.style.take().expect("prepared code style");
                self.refresh_selection(style, cache);
            }
            self.prepare_layers(cache, false);
            if self.needs_layout {
                self.reproject(bounds, cache);
            } else if !ghost_changed {
                return;
            }
        }
        self.pointer.drag_rehit_pending = true;
        self.needs_layout = true;
    }

    fn prepare_layers(&mut self, cache: &mut TextLayoutCache, read_only: bool) {
        let Some(style) = self.work.style.as_ref() else {
            return;
        };
        let mut requests = Vec::new();
        let budget = self.work.offscreen_budget;
        let mut pending = false;
        let mut context = LayerPreparation {
            attachment: self.publication_attachment(),
            frame: &self.frame,
            config: &self.config,
            style,
            metrics: [self.mono_advance, self.default_line_height],
            requests: &mut requests,
            layer: 0,
            read_only,
            offscreen_budget: &mut self.work.offscreen_budget,
            pending: &mut pending,
        };
        for (i, (_, _, layer)) in self.extensions.layers.iter_mut().enumerate() {
            context.layer = i;
            layer.prepare(&mut context, cache);
        }
        self.frame.measured += budget - self.work.offscreen_budget;
        self.frame.telemetry.offscreen_measurements = self.frame.measured;
        self.work.pending_sizing |= pending;
        if read_only {
            // Repeated no-ops and foreign IDs must not keep an idle editor awake.
            self.work.pending_sizing |= requests.iter().any(|(_, request)| match *request {
                LayerSizing::Resize(b) | LayerSizing::ResizeCompensated { band: b, .. } => {
                    self.admits_band(b) && self.block_band(b.id()) != Some(b)
                }
                LayerSizing::Remove(owner, id) => self.can_remove_band(owner, id),
                LayerSizing::Width(owner, w) => {
                    w.is_finite() && w >= 0. && self.owner_min_content_width(owner) != w
                }
            });
            return;
        }
        for (i, request) in requests {
            let accepted = match request {
                LayerSizing::Resize(b) => self.upsert_block_band(b),
                LayerSizing::ResizeCompensated {
                    band,
                    scroll_delta_y,
                } => self.resize_compensated(band, scroll_delta_y),
                LayerSizing::Remove(owner, id) => self.remove_owner_block_band(owner, id),
                LayerSizing::Width(owner, w) => self.set_owner_min_content_width(owner, w),
            };
            self.extensions.layers[i].2.sizing_result(request, accepted);
        }
    }
    fn finish_projection(&mut self, cache: &mut TextLayoutCache) {
        self.frame.top_occlusion = 0.;
        if let Some(style) = self.work.style.as_ref() {
            let context = LayerPreparation {
                attachment: self.publication_attachment(),
                frame: &self.frame,
                config: &self.config,
                style,
                metrics: [self.mono_advance, self.default_line_height],
                requests: &mut Vec::new(),
                layer: 0,
                read_only: true,
                offscreen_budget: &mut 0,
                pending: &mut false,
            };
            for (_, pass, layer) in &mut self.extensions.layers {
                if *pass == EditorLayerPass::ForegroundOverlay {
                    layer.prepare_occlusion(&context, cache);
                }
            }
        }
        self.frame.top_occlusion = self.foreground_occlusion();
        self.prepare_layers(cache, true);
        debug_assert_eq!(
            self.foreground_occlusion(),
            self.frame.top_occlusion,
            "layers contributing top occlusion must compute it in prepare_occlusion()"
        );
        self.freeze_hits();
        self.frame.prepared_privacy = Some(self.frame.protected);
    }
    fn foreground_occlusion(&self) -> f32 {
        self.extensions
            .layers
            .iter()
            .filter(|(_, rank, _)| *rank == EditorLayerPass::ForegroundOverlay)
            .map(|(_, _, l)| l.top_occlusion(&self.frame))
            .fold(0., f32::max)
            .min(self.frame.regions.code_rect.height)
    }
    /// Reproject bands without another deferred measurement grant. Visible
    /// paragraphs always contribute their actual geometry, even on this pass.
    pub fn reproject_without_new_measurements(
        &mut self,
        bounds: Rect,
        cache: &mut TextLayoutCache,
    ) -> &PreparedViewportSnapshot {
        self.retire_dropped_extensions();
        self.reproject(bounds, cache);
        if !self.detached {
            self.finish_projection(cache);
        }
        &self.frame
    }
    fn reproject(&mut self, bounds: Rect, cache: &mut TextLayoutCache) {
        let old = self.frame.telemetry;
        self.prepare_pass(bounds, cache, true);
        let t = &mut self.frame.telemetry;
        t.alignment_rounds += old.alignment_rounds;
        t.extent_visits += old.extent_visits;
        t.visited_bands += old.visited_bands;
        t.migrated_bands += old.migrated_bands;
        t.reprojected_rows += old.reprojected_rows;
        t.paragraph_hits += old.paragraph_hits;
        t.paragraph_misses += old.paragraph_misses;
        t.offscreen_measurements += old.offscreen_measurements;
        t.anchor_compensation_px += old.anchor_compensation_px;
        self.frame.measured = t.offscreen_measurements;
    }
    fn prepare_pass(
        &mut self,
        bounds: Rect,
        cache: &mut TextLayoutCache,
        frozen: bool,
    ) -> &PreparedViewportSnapshot {
        self.synchronize();
        self.dismiss_expired_completion();
        let stats = self.frame.stats();
        self.frame.measured = 0;
        self.frame.telemetry = EditorFrameTelemetry {
            migrated_bands: std::mem::take(&mut self.work.bands.migrated_bands),
            reprojected_rows: std::mem::take(&mut self.work.bands.reprojected_rows),
            alignment_rounds: std::mem::take(&mut self.work.alignment_rounds),
            layout_generation: self.frame.telemetry.layout_generation,
            extent_rebuilds: self.viewport.extents().rebuilds,
            ..Default::default()
        };
        if self.detached {
            return &self.frame;
        }
        if !self.needs_layout
            && !self.pointer.drag_rehit_pending
            && bounds == self.surface_bounds
            && self.work.probe.is_compatible_with(cache)
            && self.work.queue.is_empty()
            && self.work.pending_metrics.is_empty()
            && self.extensions.columns.is_empty()
        {
            if self
                .extensions
                .contributors
                .iter()
                .any(|(_, c)| c.is_dynamic())
            {
                self.freeze_minimap();
            }
            return &self.frame;
        }
        self.work.move_tagged.clear();
        if self.work.move_tagged.capacity() > 1024 && self.selection.len() <= 4 {
            self.work.move_tagged = Vec::new();
        }
        self.work.move_tagged.reserve(self.selection.len());
        self.surface_bounds = bounds;
        if !frozen {
            self.work.column_widths.clear();
            self.work.column_widths.extend(
                self.extensions
                    .columns
                    .iter()
                    .map(|(_, c)| c.width(&self.frame)),
            );
        }
        let style = self
            .work
            .style
            .take()
            .unwrap_or_else(|| self.build_code_text_style(self.config.word_wrap, false));
        if !self.work.probe.is_compatible_with(cache) {
            self.frame.completion = Default::default();
            self.frame.map.visible.clear();
            self.frame.map.semantic.clear();
            self.frame.map.cache.slots.clear();
            self.frame.line_numbers.clear();
            self.work.invalidate_chunks();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new("0", style.clone())
                    .with_scale_factor(self.config.effective_scale_factor()),
                &mut self.work.probe,
            );
            self.mono_advance = self.work.probe.width().max(1.);
            self.default_line_height = self.work.probe.height().max(1.);
            self.viewport
                .set_default_line_height(self.default_line_height);
            self.work.reset_extents(&mut self.viewport);
        }
        self.frame.scope = Some(cache.font_scope());
        self.frame.theme = self.theme;
        self.frame.rope = self.rope.clone();
        self.frame.syntax = self.background.pass.clone();
        if self.work.folds_dirty
            || self.frame.revision != self.revision
            || self.frame.telemetry.layout_generation == 0
        {
            self.frame.collapsed.clear();
            self.frame
                .collapsed
                .extend(self.viewport.folds().collapsed_ranges());
            self.work.folds_dirty = false;
        }
        self.frame.revision = self.revision;
        self.frame.projection = self.config.projection;
        if self.frame.preedit.as_ref() != self.input.visible_preedit() {
            self.frame.preedit = self.input.visible_preedit().cloned();
        }
        self.frame.clauses.clone_from(&self.input.clauses);
        self.frame.protected = self.input.protected;
        self.frame.numbers = self.config.show_line_numbers;
        self.frame.highlight_line = self.config.highlight_active_line;
        self.frame.indent_step = if self.config.show_indent_guides {
            self.mono_advance * self.config.effective_tab_width() as f32
        } else {
            0.
        };
        self.work.custom_width = 0.;
        self.frame.regions = self.layout_regions();
        self.frame.columns.clear();
        for &requested in &self.work.column_widths {
            let w = requested
                .max(0.)
                .min((self.frame.regions.code_rect.width - self.work.custom_width).max(0.));
            self.frame.columns.push(Rect::new(
                self.frame.regions.code_rect.x + self.work.custom_width,
                bounds.y,
                w,
                bounds.height,
            ));
            self.work.custom_width += w;
        }
        self.frame.regions = self.layout_regions();
        let code = self.frame.regions.code_rect;
        let width = self.config.word_wrap.then(|| {
            (code.width - self.config.code_padding_left - self.config.code_padding_right).max(32.)
        });
        if self.work.width != width {
            self.work.width = width;
            self.frame.incarnation = super::target::next_incarnation();
            self.work.reset_extents(&mut self.viewport);
            self.work.invalidate_chunks();
        }
        self.frame.map.cache.begin(self.config.max_cached_lines);
        self.frame.measured = 0;
        let anchor = (!frozen
            && (!self.work.queue.is_empty() || !self.work.pending_metrics.is_empty()))
        .then(|| self.reading_anchor());
        while !frozen && self.work.offscreen_budget > 0 {
            let Some(&line) = self.work.pending_metrics.first() else {
                break;
            };
            if self.viewport.folds().is_line_hidden(line) {
                self.work.retire_width(line);
                self.work.pending_metrics.remove(&line);
                continue;
            }
            let row = self.viewport.folds().doc_line_to_visible(line);
            let top = self.viewport.extents().line_offset(row);
            if top < self.scroll_y + f64::from(code.height)
                && top + self.viewport.extents().exact(row) > self.scroll_y
            {
                // The synchronous visible pass owns this measurement, even
                // when the deferred grant is zero.
                self.work.pending_metrics.remove(&line);
                continue;
            }
            self.take_offscreen_measurement();
            if self.config.word_wrap
                && let Some((bytes, true)) = self.projected_line(line)
            {
                self.work.pending_metrics.remove(&line);
                self.ensure_chunks(line, bytes);
                self.work.draining_owner_chunks.insert(line);
                for (index, c) in self
                    .work
                    .chunks
                    .get_mut(&line)
                    .unwrap()
                    .iter_mut()
                    .enumerate()
                {
                    if c.estimated && !c.queued {
                        c.queued = true;
                        self.work.queue.push_back((line, index));
                    }
                }
                continue;
            }
            let (natural, complete) = self.prepare_line(None, line, &style, cache);
            if !complete {
                break;
            }
            self.work.pending_metrics.remove(&line);
            self.update_row_height(line, row, natural, true);
        }
        let mut within_shift = 0.;
        while !frozen && self.work.offscreen_budget > 0 {
            let Some((line, index)) = self.work.queue.pop_front() else {
                break;
            };
            if let Some(c) = self.work.chunks.get(&line).and_then(|v| v.get(index))
                && c.estimated
            {
                let bytes = c.bytes.clone();
                let height = c.height;
                // Only chunks above the reading point on the anchored text line
                // need extra compensation. Other rows and band anchors use the
                // updated prefix sums when the anchor is restored.
                let within = matches!(anchor, Some(bands::ReadingAnchor::TextLine { line: top, screen_offset })
                    if top == line && within_shift - screen_offset >= self.work.chunks[&line][..=index]
                        .iter().map(|c| f64::from(c.height)).sum::<f64>());
                self.shape(line, index, bytes, &style, cache);
                self.take_offscreen_measurement();
                self.update_chunk_height(line);
                if within {
                    within_shift += f64::from(self.work.chunks[&line][index].height - height);
                }
            }
        }
        if let Some(anchor) = anchor {
            self.restore_anchor(anchor, |l| l);
            self.compensate(within_shift);
        }
        // An invalidated owner width is unknown until the visible lines have
        // been measured. Only the vertical limit is authoritative before that
        // pass. Its final clamp reprojects if the horizontal offset changes.
        let max_y = self.scroll_limits(&self.frame.regions).1;
        self.compensate_to(self.scroll_y.clamp(0., max_y));
        for pass in 0..3 {
            self.project();
            let rows = self.viewport.window_lines();
            self.frame.map.visible.clear();
            self.frame.heights.clear();
            self.frame
                .gutter
                .resize_with(rows.len(), GutterRow::default);
            let old_y = self.scroll_y;
            let old_x = self.scroll_x;
            self.work
                .bands
                .window_heights(&self.viewport, &mut self.frame.heights);
            let mut shift = 0.;
            let mut anchor = None;
            for (i, row) in rows.clone().enumerate() {
                let slot = self.viewport.window_slot(row);
                let line = slot.line_index();
                let was_pending = self.work.pending_metrics.remove(&line);
                let prior = (slot.height, slot.measured);
                let y = (slot.y_offset() + shift + self.frame.heights[i].leading() - self.scroll_y
                    + f64::from(code.y)) as f32;
                let first = self.frame.map.visible.len();
                let (natural, measured) = self.prepare_line(Some(y), line, &style, cache);
                if was_pending && !measured && self.config.word_wrap {
                    self.work.draining_owner_chunks.insert(line);
                }
                let gutter = &mut self.frame.gutter[i];
                gutter.bounds = y..y + natural;
                gutter.first = self
                    .frame
                    .map
                    .visible
                    .get(first)
                    .map(|&slot| &self.frame.map.cache.slots[slot])
                    .filter(|s| s.chunk == 0)
                    .map_or(
                        Rect::new(code.x, y, code.width, self.default_line_height),
                        ParagraphSlot::first_rect,
                    );
                gutter.line = line;
                let h = &mut self.frame.heights[i];
                h.natural_content = natural.into();
                h.measured = measured;
                if (h.total(), measured) != prior {
                    if h.total() != prior.0 {
                        self.work.bands.changed(line);
                    }
                    shift += h.total() - prior.0;
                    // Freeze the reading point before either the stack or its
                    // prefix changes, including text above an AfterLine band.
                    anchor.get_or_insert_with(|| {
                        let bottom =
                            old_y > 0. && old_y >= self.scroll_limits(&self.frame.regions).1 - 0.01;
                        (self.reading_anchor(), bottom)
                    });
                    let height = self.work.bands.measure(line, natural, measured);
                    self.viewport
                        .extents_mut()
                        .set_exact(row, height.total(), measured);
                }
            }
            if let Some((anchor, bottom)) = anchor {
                if bottom {
                    self.compensate_to(self.scroll_limits(&self.frame.regions).1);
                } else {
                    self.restore_anchor(anchor, |line| line);
                }
            }
            self.work.widths_pending_remeasure = false;
            self.clamp_scroll_to_extents();
            self.project();
            if pass == 2
                || self.viewport.window_lines() == rows
                    && old_y == self.scroll_y
                    && old_x == self.scroll_x
            {
                break;
            }
        }
        self.work.queried_slice = None;
        let f = &mut self.frame;
        if f.numbers && self.config.show_gutter {
            let numbers = &mut f.line_numbers;
            for row in &f.gutter {
                let entry = numbers.entry(row.line).or_insert_with(|| {
                    let mut number = ShapedParagraph::default();
                    cache.shape_paragraph(
                        &ParagraphShapeRequest::new(&(row.line + 1).to_string(), style.clone())
                            .with_scale_factor(self.config.effective_scale_factor()),
                        &mut number,
                    );
                    (0, number)
                });
                f.map.cache.tick += 1;
                entry.0 = f.map.cache.tick;
            }
            while numbers.len() > self.config.max_cached_lines.max(f.gutter.len()) {
                let oldest = *numbers.iter().min_by_key(|(_, (seen, _))| *seen).unwrap().0;
                numbers.remove(&oldest);
            }
        }
        self.frame.scroll = (self.scroll_x, self.scroll_y);
        self.work.bands.freeze(&self.viewport, &mut self.frame);
        self.frame.pending = self.work.queue.len() + self.work.pending_metrics.len();
        if self.work.queue.is_empty() {
            self.work.draining_owner_chunks.clear();
        }
        self.work.pending_sizing |= (!self.work.pending_metrics.is_empty()
            || !self.work.draining_owner_chunks.is_empty())
            && self.config.max_off_viewport_measurements_per_frame > 0;
        let (mx, my) = self.scroll_limits(&self.frame.regions);
        self.frame.scroll_limits = (mx, my);
        let thumb = |length: f32, limit: f64, pos: f64| {
            let size = (length * length / (limit as f32 + length))
                .max(16.)
                .min(length);
            ((length - size) * (pos / limit) as f32, size)
        };
        self.frame.scrollbars = [
            (mx > 0.).then(|| {
                let (x, w) = thumb(code.width, mx, self.scroll_x);
                Rect::new(code.x + x, code.y + code.height - 4., w, 4.)
            }),
            (my > 0. && self.frame.regions.minimap_rect.width == 0.).then(|| {
                let (y, h) = thumb(code.height, my, self.scroll_y);
                Rect::new(code.x + code.width - 4., code.y + y, 4., h)
            }),
        ];
        self.frame.window = self.viewport.window_bytes();
        self.refresh_selection(style, cache);
        let t = &mut self.frame.telemetry;
        t.extent_rebuilds = self.viewport.extents().rebuilds;
        t.paragraph_hits = (self.frame.map.cache.stats.hits - stats.hits) as usize;
        t.paragraph_misses = (self.frame.map.cache.stats.misses - stats.misses) as usize;
        t.anchor_compensation_px = std::mem::take(&mut self.work.compensation);
        t.offscreen_measurements = self.frame.measured;
        t.layout_generation += 1;
        &self.frame
    }

    fn refresh_selection(&mut self, style: TextStyle, cache: &mut TextLayoutCache) {
        let code = self.frame.regions.code_rect;
        self.frame.map.semantic.clone_from(&self.frame.map.visible);
        self.frame.primary = self.selection.primary();
        self.frame.active_line = self
            .rope
            .byte_to_line(self.frame.visible_endpoint(self.frame.primary.head));
        self.pin_semantic_selection(&style, cache);
        if self.search.is_active() {
            self.sync_visible_search();
        }
        self.decorate();
        self.frame.completion.bounds = None;
        if self.config.show_completion_menu
            && !self.input.protected
            && self.input.ime_preedit.is_none()
            && let Some(session) = &self.ide.completion
            && let Some(caret) = self.frame.caret
        {
            self.frame.completion.prepare(
                session,
                caret,
                code,
                cache,
                &style,
                self.config.effective_scale_factor(),
            );
        }
        self.work.style = Some(style);
        self.frame.map.trim();
        self.freeze_minimap();
        self.freeze_target();
        self.needs_layout = false;
    }
    pub(super) fn focus_endpoint(&self) -> (usize, VisualAffinity) {
        let (byte, affinity) = self.frame.preedit.as_ref().map_or(
            (self.frame.primary.head, self.frame.primary.affinity),
            |pre| {
                pre.adjacent_stop(&self.rope)
                    .unwrap_or((pre.anchor_byte, VisualAffinity::Downstream))
            },
        );
        (self.frame.visible_endpoint(byte), affinity)
    }
    // Explicit reveal can use the pinned paragraph without publishing it as a
    // drawable or hittable row. Only reveal updates the offscreen width estimate.
    pub(super) fn focus_rect(&self) -> Option<Rect> {
        let (byte, affinity) = self.focus_endpoint();
        if let Some(pre) = &self.frame.preedit
            && pre.adjacent_stop(&self.rope).is_none()
        {
            self.frame
                .map
                .semantic_rows()
                .find_map(|slot| slot.preedit_caret(pre, &self.rope))
        } else {
            resolve_seam(self.frame.map.semantic_rows(), byte, affinity, |s| {
                s.source.clone()
            })?
            .caret(byte, affinity)
        }
    }
    pub(super) fn measure_focus_width(&mut self) {
        let (byte, _) = self.focus_endpoint();
        let line = self.rope.byte_to_line(byte);
        if let Some(parts) = self.work.chunks.get(&line) {
            self.work.record_width(line, Chunk::extent(parts).1);
        }
    }
    // Keep both endpoints alive as the viewport slides past them. A semantic
    // pin is intentionally excluded from drawing, pointer hits and scroll limits.
    fn pin_semantic_selection(&mut self, style: &TextStyle, cache: &mut TextLayoutCache) {
        if self.frame.protected && self.frame.preedit.is_none() {
            return;
        }
        let (focus, _) = self.focus_endpoint();
        let anchor = self.frame.visible_endpoint(self.frame.primary.anchor);
        self.pin_semantic_endpoint(focus, style, cache);
        if self.frame.preedit.is_none()
            && anchor != focus
            && self.frame.projection.max_runs > 1
            && anchor.abs_diff(focus) <= self.frame.projection.max_window_bytes
        {
            self.pin_semantic_endpoint(anchor, style, cache);
        }
    }
    fn pin_semantic_endpoint(
        &mut self,
        focus: usize,
        style: &TextStyle,
        cache: &mut TextLayoutCache,
    ) {
        let line = self.rope.byte_to_line(focus);
        let Some((mut bytes, split)) = self.projected_line(line) else {
            return;
        };
        let wrap = self.config.word_wrap;
        let mut chunk = 0;
        let mut dx = 0.;
        let mut dy = 0.;
        let mut visual_start = 0;
        if split {
            let affinity = self.focus_endpoint().1;
            self.ensure_chunks(line, bytes);
            let parts = &self.work.chunks[&line];
            chunk = Chunk::at_byte(parts, focus, affinity).unwrap_or_default();
            bytes = parts[chunk].bytes.clone();
            for part in &parts[..chunk] {
                if wrap {
                    dy += part.height;
                    visual_start += part.rows;
                } else {
                    visual_start += part.rows.saturating_sub(1);
                    dx = part.next_x(dx);
                    dy += part.height - self.default_line_height;
                }
            }
            dx = parts[chunk].origin_x(dx);
        }
        if self
            .frame
            .map
            .semantic_rows()
            .any(|s| s.line == line && s.chunk == chunk)
        {
            return;
        }
        let row = self.viewport.folds().doc_line_to_visible(line);
        let y = self.text_y(row, line);
        let i = self.shape(line, chunk, bytes, style, cache);
        let code = self.frame.regions.code_rect;
        let map = &mut self.frame.map;
        map.cache.slots[i].visual_start = visual_start;
        map.cache.slots[i].origin = [
            code.x + self.config.code_padding_left - self.scroll_x as f32 + dx,
            y + dy,
        ];
        let pos = map.semantic.partition_point(|&j| {
            let s = &map.cache.slots[j];
            (s.line, s.chunk) < (line, chunk)
        });
        map.semantic.insert(pos, i);
    }
    fn project(&mut self) {
        self.viewport.project_with_doc_id(
            self.doc_id,
            &self.rope,
            self.revision,
            ViewportWindow::new(self.scroll_y, f64::from(self.surface_bounds.height)),
            std::slice::from_ref(&self.ide.diagnostics),
            &self.selection,
        );
        self.frame.telemetry.extent_visits += self.viewport.extent_visits;
    }
    fn update_chunk_height(&mut self, line: usize) {
        if self.viewport.folds().is_line_hidden(line) {
            return;
        }
        let row = self.viewport.folds().doc_line_to_visible(line);
        let h = self.work.chunks[&line]
            .iter()
            .map(|c| c.height)
            .sum::<f32>();
        let measured = self.work.chunks[&line].iter().all(|c| !c.estimated);
        if measured {
            self.work.draining_owner_chunks.remove(&line);
        }
        self.update_row_height(line, row, h, measured);
    }
    fn update_row_height(&mut self, line: usize, row: usize, h: f32, measured: bool) {
        if self
            .row_height_breakdown(line)
            .is_some_and(|old| old.natural_content_f64() != f64::from(h))
        {
            self.work.bands.changed(line);
        }
        let height = self.work.bands.measure(line, h, measured);
        self.viewport
            .extents_mut()
            .set_exact(row, height.total(), measured);
    }
    // All consumers slice the same logical line, including a suffix from a
    // later committed line when the composition hides a hard break.
    fn projected_line(&self, line: usize) -> Option<(Range<usize>, bool)> {
        let mut bytes = self.rope.line_content_range(line)?;
        let (limit, minimum) = if self.config.word_wrap {
            (EXACT_WRAP_CEILING_BYTES, EXACT_WRAP_CEILING_BYTES)
        } else {
            (self.config.horizontal_slice_threshold_bytes.max(512), 512)
        };
        if let Some(pre) = self
            .input
            .visible_preedit()
            .filter(|pre| self.rope.byte_to_line(pre.anchor_byte) == line)
        {
            let replaced = pre.replace_range();
            bytes.end = self
                .rope
                .line_content_range(self.rope.byte_to_line(replaced.end))?
                .end;
            if bytes.len() - replaced.len() <= minimum {
                return Some((bytes, false));
            }
        }
        let split = bytes.len() > limit;
        Some((bytes, split))
    }
    fn ensure_chunks(&mut self, line: usize, bytes: Range<usize>) {
        let wrap = self.config.word_wrap;
        let composing = self
            .input
            .visible_preedit()
            .filter(|p| self.rope.byte_to_line(p.anchor_byte) == line);
        let size = if wrap { 4096 } else { 512 };
        if !self.work.chunks.contains_key(&line) {
            #[cfg(test)]
            {
                self.work.chunk_builds += 1;
            }
            let mut parts = Vec::new();
            // Only split the persistent tree at the two splice boundaries. Its
            // untouched subtrees stay shared, including giant replacement ranges.
            let mut projected = self.rope.clone();
            let mut projected_end = bytes.end;
            let mut mark = None;
            if let Some(p) = composing {
                let replaced = p.replace_range();
                let text = &p.text[p.display_range(&self.rope)];
                let (left, rest) = projected.split_at_byte(replaced.start).unwrap();
                let (_, right) = rest.split_at_byte(replaced.len()).unwrap();
                projected = Rope::concat(Rope::concat(left, Rope::from(text)), right);
                projected_end = bytes.end - replaced.len() + text.len();
                mark = Some(
                    replaced.start
                        ..projected
                            .snap_grapheme_ceil(replaced.start + text.len())
                            .min(projected_end),
                );
            }
            let mut at = bytes.start;
            let mut cursor = at;
            let mut col = 0;
            let tab = self.config.effective_tab_width();
            let ghost = self
                .visible_ghost_anchor()
                .map(|p| (p, self.ide.ghost.as_str()));
            while cursor < projected_end {
                let mut edge = projected
                    .grapheme_chunk_end(cursor, size)
                    .min(projected_end);
                let mut end = edge;
                let mut owns_preedit = false;
                if let Some(span) = &mark
                    && (edge > span.start
                        || edge == projected_end
                        || edge == bytes.end && span.start == bytes.end)
                {
                    owns_preedit = cursor <= span.start;
                    edge = edge.max(span.end);
                    end = bytes.end - (projected_end - edge);
                }
                let start_col = col;
                let pre = composing.filter(|_| owns_preedit);
                let suffix_slice = mark.as_ref().is_some_and(|span| cursor > span.start);
                col = transform(
                    transform::TransformInput {
                        rope: &self.rope,
                        bytes: at..end,
                        pre,
                        last: end == bytes.end,
                        hints: &self.ide.hints,
                        ghost,
                        fold: None,
                        marks: &self.ide,
                        syntax: None,
                        tab,
                        first_line_inset: 0.,
                        suffix_slice,
                        start_col,
                    },
                    &mut self.work,
                );
                cursor = edge;
                let text = &self.work.map.text;
                let hard_break = !wrap && text.contains(['\r', '\n']);
                let advance_x = if hard_break {
                    col
                } else {
                    col.saturating_sub(start_col)
                } as f32
                    * self.mono_advance;
                let width = if hard_break {
                    text.split(['\r', '\n'])
                        .enumerate()
                        .map(|(i, row)| {
                            transform::advance_columns(row, if i == 0 { start_col } else { 0 }, tab)
                        })
                        .max()
                        .unwrap_or_default() as f32
                        * self.mono_advance
                } else {
                    advance_x.max(1.)
                };
                let height = self.default_line_height
                    * (width / self.work.width.unwrap_or(f32::MAX)).ceil().max(1.);
                parts.push(Chunk {
                    start_col,
                    rows: (height / self.default_line_height) as usize,
                    bytes: at..end,
                    preedit_anchor: pre.map(|p| p.anchor_byte),
                    suffix_slice,
                    hard_break,
                    max_width: width,
                    advance_x,
                    height,
                    estimated: true,
                    queued: false,
                    plain: false,
                });
                at = end;
            }
            self.work.chunks.insert(line, parts);
        }
    }
    fn text_y(&self, row: usize, line: usize) -> f32 {
        let origin = self.viewport.extents().line_offset(row) + self.work.bands.leading(line);
        (origin - self.scroll_y + f64::from(self.frame.regions.code_rect.y)) as f32
    }
    fn take_offscreen_measurement(&mut self) -> bool {
        if self.work.offscreen_budget == 0 {
            return false;
        }
        self.work.offscreen_budget -= 1;
        self.frame.measured += 1;
        true
    }
    // None requests deferred metrics without publishing any slots.
    fn prepare_line(
        &mut self,
        screen_y: Option<f32>,
        line: usize,
        style: &TextStyle,
        cache: &mut TextLayoutCache,
    ) -> (f32, bool) {
        let deferred = screen_y.is_none();
        let y = screen_y.unwrap_or_default();
        let (bytes, split) = self.projected_line(line).expect("projected line");
        let x =
            self.frame.regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;
        let wrap = self.config.word_wrap;
        if !split {
            let i = self.shape(line, 0, bytes, style, cache);
            let s = &mut self.frame.map.cache.slots[i];
            s.origin = [x, y];
            let h = s.paragraph.height().max(self.default_line_height);
            if !wrap {
                let width = s.paragraph.width();
                if s.map
                    .runs
                    .iter()
                    .any(|run| matches!(run.kind, TransformKind::Ghost | TransformKind::Preedit))
                    || self.ide.incremental.values().any(|marks| {
                        marks
                            .between(s.source.start, s.source.end)
                            .any(|(_, _, d)| d.style_class() == StyleClass::MetricAffecting)
                    })
                    || self.ide.owner_decorations.values().any(|owner| {
                        owner
                            .iter_between(s.source.start, s.source.end)
                            .any(|(_, _, mark)| mark.style_class() == StyleClass::MetricAffecting)
                    })
                {
                    self.work.record_width(line, width);
                } else {
                    self.work.retire_width(line);
                    self.work.natural_width = self.work.natural_width.max(width);
                }
            }
            if !deferred {
                self.frame.map.visible.push(i);
            }
            return (h, true);
        }
        self.ensure_chunks(line, bytes);
        let code = self.frame.regions.code_rect;
        let margin = self.config.horizontal_slice_margin_px.max(0.);
        let window = (code.x - margin - x)..(code.x + code.width + margin - x);
        if deferred {
            return self.measure_offscreen_slices(line, window, style, cache);
        }
        self.work.width_progress.take_if(|p| p.line == line);
        let mut dx = 0.;
        let mut dy = 0.;
        let mut height = self.default_line_height;
        let mut visual_start = 0;
        for k in 0..self.work.chunks[&line].len() {
            let c = &self.work.chunks[&line][k];
            let visible = if wrap {
                y + dy + c.height >= code.y && y + dy <= code.y + code.height
            } else {
                c.intersects(dx, &window)
            };
            // A hard break determines both axes of every following slice, even
            // when the break itself is outside the horizontal publication.
            if visible || c.hard_break {
                let origin_x = c.origin_x(dx);
                let i = self.shape(line, k, c.bytes.clone(), style, cache);
                if wrap || self.work.chunks[&line][k].intersects(dx, &window) {
                    let s = &mut self.frame.map.cache.slots[i];
                    s.origin = [x + origin_x, y + dy];
                    s.visual_start = visual_start;
                    self.frame.map.visible.push(i);
                }
            } else if wrap && c.estimated && !c.queued {
                self.work.chunks.get_mut(&line).unwrap()[k].queued = true;
                self.work.queue.push_back((line, k));
            }
            let c = &self.work.chunks[&line][k];
            if wrap {
                visual_start += c.rows;
                dy += c.height;
            } else {
                visual_start += c.rows.saturating_sub(1);
                dx = c.next_x(dx);
                dy += c.height - self.default_line_height;
            }
            height = height.max(dy + self.default_line_height);
        }
        if !wrap {
            self.work
                .record_width(line, Chunk::extent(&self.work.chunks[&line]).1);
        }
        let measured = !wrap || self.work.chunks[&line].iter().all(|c| !c.estimated);
        (if wrap { dy } else { height }, measured)
    }
    fn measure_offscreen_slices(
        &mut self,
        line: usize,
        window: Range<f32>,
        style: &TextStyle,
        cache: &mut TextLayoutCache,
    ) -> (f32, bool) {
        // The first grant covers index construction even if horizontal scrolling
        // has moved the entire line out of view. Each extra shape needs its own.
        let progress = self.work.width_progress.take_if(|p| p.line == line);
        let (start, mut dx, mut dy) = progress
            .filter(|p| p.window == window)
            .map_or((0, 0., 0.), |p| (p.next, p.dx, p.dy));
        let mut shaped = false;
        for k in start..self.work.chunks[&line].len() {
            let c = &self.work.chunks[&line][k];
            if c.estimated && (c.hard_break || c.intersects(dx, &window)) {
                let bytes = c.bytes.clone();
                if shaped && !self.take_offscreen_measurement() {
                    self.work.width_progress = Some(WidthProgress {
                        line,
                        next: k,
                        dx,
                        dy,
                        window,
                    });
                    return (0., false);
                }
                self.shape(line, k, bytes, style, cache);
                shaped = true;
            }
            let c = &self.work.chunks[&line][k];
            dx = c.next_x(dx);
            dy += c.height - self.default_line_height;
        }
        self.work
            .record_width(line, Chunk::extent(&self.work.chunks[&line]).1);
        (dy + self.default_line_height, true)
    }
    fn shape(
        &mut self,
        line: usize,
        chunk: usize,
        bytes: Range<usize>,
        style: &TextStyle,
        cache: &mut TextLayoutCache,
    ) -> usize {
        self.shape_into(line, chunk, bytes, style, cache, false)
    }
    // A single transient paragraph covers offscreen navigation without evicting
    // or moving any slot in the published frame.
    pub(super) fn navigation_slot(
        &mut self,
        line: usize,
        chunk: usize,
        cache: &mut TextLayoutCache,
    ) -> Option<&ParagraphSlot> {
        if let Some(&i) = self.frame.map.semantic.iter().find(|&&i| {
            let s = &self.frame.map.cache.slots[i];
            s.line == line && s.chunk == chunk
        }) {
            return self.frame.map.cache.slots.get(i);
        }
        let bytes = if let Some(parts) = self.work.chunks.get(&line) {
            parts.get(chunk)?.bytes.clone()
        } else {
            self.projected_line(line)?.0
        };
        let style = self.work.style.take()?;
        self.work.navigation.begin(1);
        let i = self.shape_into(line, chunk, bytes, &style, cache, true);
        self.work.style = Some(style);
        self.work.navigation.slots.get(i)
    }
    pub(super) fn navigation_chunks(&mut self, line: usize) -> usize {
        if let Some((bytes, true)) = self.projected_line(line) {
            self.ensure_chunks(line, bytes);
        }
        self.work.chunks.get(&line).map_or(1, Vec::len)
    }
    pub(super) fn chunk_at_byte(
        &mut self,
        line: usize,
        byte: usize,
        affinity: VisualAffinity,
    ) -> (usize, f32) {
        self.navigation_chunks(line);
        let Some(parts) = self.work.chunks.get(&line) else {
            return (0, 0.);
        };
        let chunk = Chunk::at_byte(parts, byte, affinity).unwrap_or_default();
        let x = if self.config.word_wrap {
            0.
        } else {
            parts[chunk].origin_x(Chunk::extent(&parts[..chunk]).0)
        };
        (chunk, x)
    }
    pub(super) fn chunk_at_x(&mut self, line: usize, x: f32) -> (usize, f32) {
        self.navigation_chunks(line);
        let Some(parts) = self.work.chunks.get(&line) else {
            return (0, x);
        };
        let mut pen = 0.;
        for (i, c) in parts.iter().enumerate() {
            if x < c.right(pen) || i + 1 == parts.len() {
                return (i, x - c.origin_x(pen));
            }
            pen = c.next_x(pen);
        }
        (0, x)
    }
    fn shape_into(
        &mut self,
        line: usize,
        chunk: usize,
        bytes: Range<usize>,
        style: &TextStyle,
        cache: &mut TextLayoutCache,
        navigation: bool,
    ) -> usize {
        let last = self
            .work
            .chunks
            .get(&line)
            .is_none_or(|parts| chunk + 1 == parts.len());
        let pre = self.input.visible_preedit().filter(|p| {
            self.work.chunks.get(&line).map_or_else(
                || self.rope.byte_to_line(p.anchor_byte) == line,
                |parts| parts[chunk].preedit_anchor == Some(p.anchor_byte),
            )
        });
        let splice_header = self
            .input
            .ime_saved_folds
            .as_ref()
            .and_then(|(_, line)| *line);
        let fold = self
            .viewport
            .folds()
            .ranges()
            .find(|r| last && r.start_line == line && splice_header != Some(line));
        let ghost = self.visible_ghost_anchor();
        let w = &mut self.work;
        let parts = w.chunks.get(&line);
        let part = parts.map(|parts| &parts[chunk]);
        let first_line_inset = parts
            .filter(|v| v[chunk].hard_break)
            .map_or(0., |v| Chunk::extent(&v[..chunk]).0);
        transform(
            transform::TransformInput {
                rope: &self.rope,
                bytes: bytes.clone(),
                pre,
                last,
                hints: &self.ide.hints,
                ghost: ghost.map(|p| (p, self.ide.ghost.as_str())),
                fold,
                marks: &self.ide,
                syntax: self.background.pass.as_ref(),
                tab: self.config.effective_tab_width(),
                suffix_slice: part.is_some_and(|c| c.suffix_slice),
                first_line_inset,
                start_col: part.map_or(0, |c| c.start_col),
            },
            w,
        );
        let slots = if navigation {
            &mut w.navigation
        } else {
            &mut self.frame.map.cache
        };
        let i = slots.acquire(
            ParagraphInput {
                line,
                chunk,
                style,
                scale: self.config.effective_scale_factor(),
                width: w.width,
                private: self.input.protected,
            },
            &mut w.map,
            &mut w.metrics,
            cache,
        );
        let s = &mut slots.slots[i];
        s.source = bytes.clone();
        if navigation {
            return i;
        }
        s.fold = fold;
        s.continuation = None;
        s.visual_start = 0;
        s.indent = leading_indent_columns(&s.map.text, self.config.effective_tab_width())
            / self.config.effective_tab_width();
        s.mode = if self.config.word_wrap && w.chunks.contains_key(&line) {
            LineWrapMode::DegradedChunked
        } else {
            LineWrapMode::Exact
        };
        if let Some(c) = w.chunks.get_mut(&line).and_then(|v| v.get_mut(chunk)) {
            c.plain = s.map.runs.iter().all(|r| r.kind == TransformKind::Text);
            c.estimated = false;
            c.height = s.paragraph.height().max(self.default_line_height);
            c.rows = s.paragraph.visual_lines().len().max(1);
            c.max_width = s.paragraph.width();
            c.advance_x = if c.hard_break {
                s.paragraph.last_line_right_edge()
            } else {
                c.max_width
            };
            c.max_width = c.max_width.max(c.advance_x);
            if c.hard_break {
                s.continuation = Some(SliceContinuation {
                    first_left: first_line_inset,
                    last_right: c.advance_x,
                });
            }
        }
        s.tokens.clone_from(&w.tokens);
        paint_spans(s, &self.ide, &self.ide.hints, &self.theme, &mut w.paint);
        i
    }
    fn build_code_text_style(&self, wrap: bool, tabular_nums: bool) -> TextStyle {
        let font_size = self.config.effective_font_size();
        let lh_mult = self.config.effective_line_height_mult();
        TextStyle::default().with(|ts| {
            ts.font_family = self.config.font_family.as_str().into();
            ts.font_size = Length::Px(font_size);
            ts.line_height = LineHeight::FontSizeRelative(lh_mult);
            ts.wrap = wrap;
            ts.white_space = if wrap {
                WhiteSpace::PreWrap
            } else {
                WhiteSpace::Pre
            };
            ts.overflow_wrap = if wrap {
                OverflowWrap::BreakWord
            } else {
                OverflowWrap::Normal
            };
            ts.tabular_nums = tabular_nums;
        })
    }
    fn sync_visible_search(&mut self) {
        self.work.lines.clear();
        for run in self
            .frame
            .map
            .rows()
            .flat_map(|s| &s.map.runs)
            .filter(|r| r.is_source())
        {
            if let Some(last) = self.work.lines.last_mut()
                && last.end == run.doc.start
            {
                last.end = run.doc.end;
            } else {
                self.work.lines.push(run.doc.clone());
            }
        }
        self.search.sync_byte_ranges(
            &self.rope,
            self.revision,
            &self.work.lines,
            DEFAULT_MAX_WINDOW_MATCHES,
        );
    }
    fn decorate(&mut self) {
        let f = &mut self.frame;
        let t = self.theme;
        f.fills.clear();
        f.underlines.clear();
        f.carets.clear();
        f.caret = None;
        f.mark = None;
        // A temporary fold joining the two sides of a multiline composition
        // has no user-toggleable chevron.
        let joined_line = self
            .input
            .ime_saved_folds
            .as_ref()
            .and_then(|(_, line)| *line);
        for row in &mut f.gutter {
            let line = row.line;
            row.collapsed = joined_line != Some(line)
                && f.collapsed
                    .binary_search_by_key(&line, |r| r.start_line)
                    .is_ok();
            row.foldable = joined_line != Some(line)
                && (row.collapsed
                    || self
                        .background
                        .pass
                        .as_ref()
                        .map_or(&[][..], SyntaxPassResult::folds)
                        .binary_search_by_key(&line, |fold| fold.range.start_line)
                        .is_ok());
            row.diff = self
                .ide
                .git_diffs
                .binary_search_by_key(&line, |m| m.line)
                .ok()
                .map(|i| self.ide.git_diffs[i].kind);
            row.accent = None;
            let bytes = f.rope.line_content_range(line).unwrap();
            for (a, b, d) in self.ide.marks(bytes.start, bytes.end) {
                if a != b || !d.is_line_highlight() {
                    continue;
                }
                row.accent = row.accent.or_else(|| d.paint.foreground.map(ink));
                if let Some(bg) = d.paint.background {
                    let code = f.regions.code_rect;
                    f.fills.push((
                        Rect::new(
                            code.x,
                            row.bounds.start,
                            code.width,
                            row.bounds.end - row.bounds.start,
                        ),
                        HighlightBox::solid(ink(bg)),
                    ));
                }
            }
        }
        let adjacent = f
            .preedit
            .as_ref()
            .and_then(|pre| pre.adjacent_stop(&f.rope));
        if let Some((byte, affinity)) = adjacent {
            f.caret = f.byte_rect(byte, affinity);
            if let Some(mut c) = f.caret
                && self.blink.focused
            {
                c.width = self.config.caret_width;
                f.carets.push((c, t.caret_primary));
            }
        }
        for (i, r) in self.selection.iter().enumerate() {
            let primary = i == self.selection.primary_index();
            if primary && f.preedit.is_some() {
                continue;
            }
            if let Some(mut caret) = f.byte_rect(f.visible_endpoint(r.head), r.affinity) {
                if primary {
                    f.caret = Some(caret);
                }
                if self.blink.focused && self.blink.caret_blink_visible {
                    caret.width = self.config.caret_width;
                    f.carets.push((
                        caret,
                        if primary {
                            t.caret_primary
                        } else {
                            t.caret_secondary
                        },
                    ));
                }
            }
        }
        let head = f.primary.head;
        let key = (self.revision, head, self.grammar.id());
        if self.config.highlight_matching_brackets && self.work.bracket_key != Some(key) {
            self.work.bracket_key = Some(key);
            let previous = self.rope.char_before(head).map(|ch| head - ch.len_utf8());
            self.work.bracket = std::iter::once(head).chain(previous).find_map(|p| {
                let ch = self.rope.char_at(p)?;
                if !"()[]{}<>".contains(ch)
                    && !self
                        .grammar
                        .bracket_pairs()
                        .iter()
                        .any(|&(open, close)| ch == open || ch == close)
                {
                    return None;
                }
                let q = if let Some(session) = &self.background.session {
                    session.matching_bracket(&self.rope, p, 16384)
                } else {
                    self.work
                        .bracket_scratch
                        .find(&*self.grammar, &self.rope, p, 16384)
                }?;
                Some([p, q])
            });
        }
        let bracket = self
            .work
            .bracket
            .filter(|_| self.config.highlight_matching_brackets);
        for s in f.map.rows() {
            let mut fill = |r: Range<usize>, color| {
                if !r.is_empty() {
                    s.paragraph.selection_rects(r, |rect| {
                        f.fills.push((rect.translated(s.origin), color))
                    });
                }
            };
            if let Some(pair) = bracket {
                for p in pair {
                    let Some(ch) = self.rope.char_at(p) else {
                        continue;
                    };
                    fill(
                        s.map.interval(p..p + ch.len_utf8()),
                        HighlightBox::bordered(t.matching_bracket_bg, t.matching_bracket_border),
                    );
                }
            }
            for source in s.map.runs.iter().filter(|r| r.is_source()) {
                for m in self.search.window_matches_intersecting(source.doc.clone()) {
                    fill(
                        s.map
                            .interval(m.start.max(source.doc.start)..m.end.min(source.doc.end)),
                        if Some(*m) == self.search.active_match() {
                            HighlightBox::bordered(
                                t.search_active_match_bg,
                                t.search_active_match_border,
                            )
                        } else {
                            HighlightBox::solid(t.search_match_bg)
                        },
                    );
                }
            }
            for (i, r) in self.selection.iter().enumerate() {
                let primary = i == self.selection.primary_index();
                if primary && f.preedit.is_some() {
                    continue;
                }
                if !r.is_collapsed() {
                    fill(
                        s.map.interval(r.range()),
                        HighlightBox::solid(if primary {
                            t.selection_bg
                        } else {
                            t.secondary_selection_bg
                        }),
                    );
                }
            }
            let decorate_ink =
                |underlines: &mut Vec<_>, range: Range<usize>, style: &PaintStyle| {
                    if !range.is_empty() && (style.strikethrough || style.underline.is_some()) {
                        s.paragraph.selection_rects(range, |r| {
                            let r = r.translated(s.origin);
                            if style.strikethrough {
                                underlines.push(PreparedUnderline {
                                    rect: Rect::new(r.x, r.y, r.width, r.height * 0.5 + 2.),
                                    color: style.foreground.map(ink).unwrap_or(t.foreground),
                                    style: fret_core::text::TextDecorationStyle::Solid,
                                    thickness: 1.,
                                });
                            }
                            if let Some(ul) = style.underline {
                                underlines.push(PreparedUnderline {
                                    rect: r,
                                    color: style.foreground.map(ink).unwrap_or(t.syntax_error),
                                    style: crate::layers::underline(ul),
                                    thickness: 1.,
                                });
                            }
                        });
                    }
                };
            for run in &s.map.runs {
                if let Some(paint) = &run.decoration {
                    decorate_ink(&mut f.underlines, run.display.clone(), paint);
                }
                match run.kind {
                    TransformKind::Inlay => {
                        if let Some(i) = run.hint {
                            let h = &self.ide.hints[i];
                            let end = run.display.end
                                - usize::from(h.kind == InlayHintKind::Parameter)
                                    * '\u{202f}'.len_utf8();
                            fill(
                                run.display.start..end,
                                HighlightBox {
                                    fill: if h.themed {
                                        t.inlay_fill
                                    } else {
                                        h.visual.fill
                                    },
                                    border: h.visual.border,
                                    width: h.visual.border_width,
                                    radius: h.visual.radius,
                                },
                            );
                        }
                    }
                    TransformKind::Fold => fill(
                        run.display.clone(),
                        HighlightBox::solid(t.fold_placeholder_bg),
                    ),
                    TransformKind::Preedit => {
                        let pre = f.preedit.as_ref().unwrap();
                        let raw = pre.display_range(&f.rope);
                        if adjacent.is_none() {
                            f.caret = s.preedit_caret(pre, &f.rope);
                            if let Some(mut c) = f.caret
                                && self.blink.focused
                            {
                                c.width = self.config.caret_width;
                                f.carets.push((c, t.caret_primary));
                            }
                        }
                        if run.display.is_empty() {
                            continue;
                        }
                        let whole = s.map.preedit_ink(run.display.clone());
                        s.paragraph.selection_rects(whole, |r| {
                            let r = r.translated(s.origin);
                            if f.mark.is_none() || f.caret.is_some_and(|c| (c.y - r.y).abs() < 1.) {
                                f.mark = Some(r);
                            }
                        });
                        self.work.clause_spans(&s.map, run, raw, &f.clauses);
                        self.work
                            .underline_mark(s, t.ime_preedit_underline, &mut f.underlines);
                    }
                    _ => {}
                }
            }
            self.ide
                .marks(s.source.start, s.source.end)
                .for_each(|(a, b, d)| {
                    if d.is_point() {
                        return;
                    }
                    if d.paint.strikethrough || d.paint.underline.is_some() {
                        for range in s.map.source_intervals(a..b) {
                            decorate_ink(&mut f.underlines, range, &d.paint);
                        }
                    }
                });
        }
    }
    pub(super) fn query_slice(
        &mut self,
        byte: usize,
        affinity: VisualAffinity,
        cache: &mut TextLayoutCache,
    ) -> Option<Rect> {
        if self.config.word_wrap {
            return None;
        }
        let line = self.rope.byte_to_line(byte);
        let parts = self.work.chunks.get(&line)?;
        let chunk = Chunk::at_byte(parts, byte, affinity)?;
        let dx = parts[chunk].origin_x(Chunk::extent(&parts[..chunk]).0);
        let dy: f32 = parts[..chunk]
            .iter()
            .map(|c| c.height - self.default_line_height)
            .sum();
        let x = self.frame.regions.code_rect.x + self.config.code_padding_left
            - self.scroll_x as f32
            + dx;
        let y = self.frame.line_screen_y_range(line)?.start + dy;
        self.work.queried_slice = Some((line, parts[chunk].bytes.clone()));
        let slot = self.navigation_slot(line, chunk, cache)?;
        slot.caret(byte, affinity)
            .map(|r| r.translated([x - slot.origin[0], y - slot.origin[1]]))
    }
    pub(super) fn estimate(&self, byte: usize) -> Option<Rect> {
        if !self.is_attached() {
            return None;
        }
        let line = self.rope.byte_to_line(byte);
        if byte > self.rope.len_bytes() || self.viewport.folds().is_line_hidden(line) {
            return None;
        }
        let code = self.frame.regions.code_rect;
        let mut x = code.x + self.config.code_padding_left - self.scroll_x as f32;
        let mut y = self.text_y(self.viewport.folds().doc_line_to_visible(line), line);
        let mut offset = byte - self.rope.line_start_byte(line)?;
        if let Some(chunks) = self.work.chunks.get(&line) {
            for c in chunks {
                if byte <= c.bytes.end {
                    if !c.estimated
                        && let Some(s) = self
                            .frame
                            .map
                            .cache
                            .slots
                            .iter()
                            .filter(|s| s.line == line && s.source == c.bytes)
                            .max_by_key(|s| s.used())
                        && let Some(r) = s.caret(byte, VisualAffinity::Downstream)
                    {
                        return Some(r.translated([x - s.origin[0], y - s.origin[1]]));
                    }
                    offset = byte - c.bytes.start;
                    if !self.config.word_wrap {
                        // Estimate the local advance from the closest measured slice. The
                        // prefix still uses the structural widths that preparation will use.
                        let measured = chunks
                            .iter()
                            .filter(|v| !v.estimated && v.plain)
                            .min_by_key(|v| v.bytes.start.abs_diff(byte));
                        let advance = measured
                            .map_or(self.mono_advance, |v| v.advance_x / v.bytes.len() as f32);
                        return Some(Rect::new(
                            x + advance * offset as f32,
                            y,
                            1.,
                            self.default_line_height,
                        ));
                    }
                    break;
                }
                if self.config.word_wrap {
                    y += c.height;
                } else {
                    let base = code.x + self.config.code_padding_left - self.scroll_x as f32;
                    x = base + c.next_x(x - base);
                    y += c.height - self.default_line_height;
                }
            }
        }
        let distance = offset as f32 * self.mono_advance;
        if let Some(w) = self.work.width {
            y += (distance / w).floor() * self.default_line_height;
            x += distance % w;
        } else {
            x += distance;
        }
        Some(Rect::new(x, y, 1., self.default_line_height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dense_alternating_clauses_visit_each_shaped_cluster_once() {
        use fret_core::text::{PreeditClause, PreeditClauseStyle, TextDecorationStyle, Utf16Range};
        let mut cache = TextLayoutCache::with_bundled_fonts();
        for n in [256, 512, 2048] {
            let mut v = EditorView::from_text("");
            v.ime_begin_or_update(ActivePreedit::new(0, "a".repeat(n), 0..0))
                .unwrap();
            v.input.clauses = (0..n)
                .map(|i| ValidatedClause {
                    bytes: i..i + 1,
                    clause: PreeditClause::new(
                        Utf16Range::new(i, i + 1),
                        PreeditClauseStyle::Raw,
                        if i % 2 == 0 {
                            TextDecorationStyle::Wavy
                        } else {
                            TextDecorationStyle::Dotted
                        },
                    ),
                })
                .collect();
            v.prepare_frame(Rect::new(0., 0., 32000., 100.), &mut cache);
            assert_eq!(v.frame.underlines.len(), n);
            assert_eq!(v.work.cluster_visits, n);
        }
    }

    #[test]
    fn hidden_ghost_drag_does_not_rebuild_horizontal_slices() {
        let mut v = EditorView::from_text(&"x".repeat(5000));
        v.set_config(v.config().clone().with(|c| {
            c.word_wrap = false;
            c.horizontal_slice_threshold_bytes = 512;
            c.show_minimap = false;
        }));
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 600., 100.);
        v.set_ghost_text("hint");
        v.prepare_frame(bounds, &mut cache);
        v.pointer_down([140., 10.], 1, EditorModifiers::default(), 0, &mut cache);
        let drag = |v: &mut EditorView, cache: &mut TextLayoutCache| {
            for x in [220., 280., 310., 190.] {
                v.pointer_move([x, 10.], cache);
                v.prepare_frame(bounds, cache);
                assert!(v.ghost_text().is_none());
            }
        };
        drag(&mut v, &mut cache);
        let before = v.work.chunk_builds;
        assert!(before > 0);
        let info = allocation_counter::measure(|| drag(&mut v, &mut cache));
        assert_eq!(v.work.chunk_builds, before);
        assert_eq!(info.bytes_total, 0);
    }

    #[test]
    fn chunk_cache_changes_preserve_pending_wrapped_owner_retirement() {
        for ghost in [true, false] {
            let mut v = EditorView::from_text(&"ab\n".repeat(200));
            v.set_config(EditorViewConfig::default().with(|c| {
                c.word_wrap = true;
                c.show_minimap = false;
                c.max_off_viewport_measurements_per_frame = 1;
            }));
            let bounds = Rect::new(0., 0., 200., 120.);
            let mut cache = TextLayoutCache::with_bundled_fonts();
            let owner = v.fresh_band_owner();
            let mut points = RangeSetBuilder::new();
            let mut mark = Decoration::default();
            mark.label = Some("word ".repeat(40).into());
            points.add_point(1, mark);
            v.set_owner_decorations(owner, points.build());
            v.prepare_frame(bounds, &mut cache);
            let baseline = v.default_line_height;
            assert!(v.row_height_breakdown(0).unwrap().natural_content() > 2. * baseline);
            v.set_scroll(0., 2000.);
            v.prepare_frame(bounds, &mut cache);
            let top = v.snapshot().first_visible_line().unwrap();
            assert!(top > 20);
            v.clear_owner_decorations(owner);
            if ghost {
                v.set_ghost_text("ghost");
            } else {
                v.set_inlay_hints(vec![InlayHint::themed(3, InlayHintKind::Type, "type")]);
            }
            assert_eq!(
                v.prepare_frame(bounds, &mut cache).offscreen_measurements(),
                1
            );
            assert_eq!(v.snapshot().first_visible_line(), Some(top));
            let h = v.row_height_breakdown(0).unwrap();
            assert!(h.measured());
            assert_eq!(h.natural_content(), baseline);
            assert_eq!(v.snapshot().pending_measurements(), 0);
        }
    }

    #[test]
    fn offscreen_width_resumes_one_horizontal_slice_per_grant() {
        let mut v = EditorView::from_text(&format!("{}\n{}", "w".repeat(1536), "a\n".repeat(150)));
        v.set_config(EditorViewConfig::default().with(|c| {
            c.horizontal_slice_threshold_bytes = 512;
            c.show_minimap = false;
            c.max_off_viewport_measurements_per_frame = 1;
        }));
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let mut bounds = Rect::new(0., 0., 30000., 120.);
        v.prepare_frame(bounds, &mut cache);
        let source = v.work.max_content_width();
        bounds.width = source as f32 + 120.;
        let owner = v.fresh_band_owner();
        let mut points = RangeSetBuilder::new();
        let mut mark = Decoration::default();
        mark.label = Some("w".repeat(100).into());
        points.add_point(1400, mark);
        v.set_owner_decorations(owner, points.build());
        v.prepare_frame(bounds, &mut cache);
        let wide = v.work.max_content_width();
        assert!(wide > source + 300.);
        v.set_selection(SelectionSet::single(SelectionRange::new(1601, 1601)));
        v.set_scroll(170., 1500.);
        v.prepare_frame(bounds, &mut cache);
        assert!(v.snapshot().first_visible_line().unwrap() > 10);
        v.clear_owner_decorations(owner);
        for count in 1..=3 {
            let frame = v.prepare_frame(bounds, &mut cache);
            assert_eq!(frame.offscreen_measurements(), 1);
            assert_eq!(frame.pending_measurements(), usize::from(count < 3));
            let chunks = &v.work.chunks[&0];
            assert_eq!(chunks.len(), 3);
            assert_eq!(chunks.iter().filter(|c| !c.estimated).count(), count);
            if count < 3 {
                assert_eq!(v.work.max_content_width(), wide);
                assert_eq!(v.scroll_offset().0, 170.);
                assert_eq!(v.wake_demand(0), WakeDemand::ContinuousFrame);
            }
        }
        assert_eq!(v.work.max_content_width(), source);
        assert_eq!(v.current_scroll_limits().0, 0.);
        assert_eq!(v.scroll_offset().0, 0.);
        assert_eq!(
            v.prepare_frame(bounds, &mut cache).offscreen_measurements(),
            0
        );
    }

    #[test]
    fn deferred_chunk_indices_share_the_measurement_grant() {
        let wide = "w".repeat(EXACT_WRAP_CEILING_BYTES + 1);
        let mut v = EditorView::from_text(&format!(
            "{}{}",
            "a\n".repeat(100),
            format!("{wide}\n").repeat(4)
        ));
        v.set_config(EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.max_off_viewport_measurements_per_frame = 1;
            c.overscan_lines = 0;
        }));
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 500., 120.);
        v.prepare_frame(bounds, &mut cache);
        let owner = v.fresh_band_owner();
        let mut points = RangeSetBuilder::new();
        for line in 100..104 {
            let mut mark = Decoration::default();
            mark.label = Some("inline".into());
            points.add_point(v.rope.line_start_byte(line).unwrap(), mark);
        }
        v.set_owner_decorations(owner, points.build());
        for line in 100..104 {
            v.scroll_line_to_viewport_y(line, 0.);
            v.prepare_frame(bounds, &mut cache);
            assert!(v.work.chunks.contains_key(&line));
        }
        v.set_scroll(0., 0.);
        v.prepare_frame(bounds, &mut cache);
        while v.advance_background_work(StepBudget::UNLIMITED) {}
        v.clear_owner_decorations(owner);
        assert_eq!(v.work.pending_metrics.len(), 4);
        assert!(v.work.chunks.is_empty());
        for built in 1..=4 {
            assert_eq!(
                v.prepare_frame(bounds, &mut cache).offscreen_measurements(),
                1
            );
            assert_eq!(v.work.chunks.len(), built);
            assert_eq!(v.work.pending_metrics.len(), 4 - built);
            assert_eq!(v.wake_demand(0), WakeDemand::ContinuousFrame);
        }
        // A cache-only invalidation must also recover lines already handed
        // off to the chunk queue, without granting a free index rebuild.
        v.set_ghost_text("preview");
        assert_eq!(v.work.chunks.len(), 4);
        assert!(v.work.pending_metrics.is_empty());
        v.set_inlay_hints(vec![InlayHint::themed(0, InlayHintKind::Type, "hint")]);
        assert_eq!(v.work.pending_metrics.len(), 4);
        for built in 1..=4 {
            assert_eq!(
                v.prepare_frame(bounds, &mut cache).offscreen_measurements(),
                1
            );
            assert_eq!(v.work.chunks.len(), built);
        }
        for _ in 0..36 {
            assert_eq!(v.wake_demand(0), WakeDemand::ContinuousFrame);
            assert_eq!(
                v.prepare_frame(bounds, &mut cache).offscreen_measurements(),
                1
            );
        }
        assert!(v.work.queue.is_empty());
        assert_eq!(v.wake_demand(0), WakeDemand::Parked);
        assert!((100..104).all(|line| v.row_height_breakdown(line).unwrap().measured()));
        assert_eq!(
            v.prepare_frame(bounds, &mut cache).offscreen_measurements(),
            0
        );
    }

    #[test]
    fn resident_override_churn_keeps_cached_paragraphs_without_allocating() {
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let mut v = EditorView::from_text(&"a\n".repeat(100));
        let bounds = Rect::new(0., 0., 300., 100.);
        v.prepare_frame(bounds, &mut cache);
        for row in v.viewport.extents().override_count()..17 {
            v.viewport.extents_mut().set_line_height(row + 32, 33.);
        }
        assert_eq!(v.viewport.extents().override_count(), 17);
        let mut churn = || {
            for line in [0, 1] {
                v.viewport.extents_mut().clear_line_height(line);
                assert_eq!(v.viewport.extents().override_count(), 16);
                v.needs_layout = true;
                let t = v.prepare_frame(bounds, &mut cache).telemetry();
                assert!(t.paragraph_hits() > 0);
                assert_eq!(t.paragraph_misses(), 0);
            }
        };
        churn();
        assert_eq!(allocation_counter::measure(churn).bytes_total, 0);
    }
    #[derive(Debug)]
    struct UnicodePairs;
    impl SyntaxProvider for UnicodePairs {
        fn id(&self) -> &'static str {
            "unicode"
        }
        fn name(&self) -> &'static str {
            "Unicode"
        }
        fn bracket_pairs(&self) -> &'static [(char, char)] {
            &[('（', '）'), ('[', '】'), ('【', ']')]
        }
        fn tokenize_line(&self, line: &str, _: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
            emit(HighlightSpan::new(
                0,
                line.len(),
                HighlightTokenKind::Punctuation,
            ));
            0
        }
    }
    #[test]
    fn bracket_rects_use_both_scalar_widths_across_leaves() {
        let mut cache = TextLayoutCache::with_bundled_fonts();
        for &(open, close) in UnicodePairs.bracket_pairs() {
            let left = 768 - open.len_utf8();
            let right = 768 + "🙂".len();
            let text = format!(
                "{}\n😀{open}🙂{close}😀\n{}",
                "x".repeat(left - 5),
                "x".repeat(1024)
            );
            let mut view = EditorView::from_text(&text);
            assert_eq!(view.rope.byte_chunk_at(left).len(), open.len_utf8());
            view.set_grammar(Box::new(UnicodePairs));
            for head in [
                left,
                left + open.len_utf8(),
                right,
                right + close.len_utf8(),
            ] {
                view.set_selection(SelectionSet::caret(head));
                let frame = view.prepare_frame(Rect::new(0., 0., 640., 300.), &mut cache);
                let mut expected = Vec::new();
                frame.selection_rects(left..left + open.len_utf8(), |r| expected.push(r));
                frame.selection_rects(right..right + close.len_utf8(), |r| expected.push(r));
                let actual: Vec<_> = frame
                    .fills
                    .iter()
                    .filter(|(_, style)| style.border == frame.theme.matching_bracket_border)
                    .map(|(rect, _)| *rect)
                    .collect();
                assert_eq!(expected.len(), 2);
                assert_eq!(actual.len(), 2, "{head}");
                for rect in expected {
                    assert!(actual.contains(&rect), "{actual:?} missing {rect:?}");
                }
            }
        }
    }
}
