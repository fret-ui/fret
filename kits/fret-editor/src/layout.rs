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
    style: Option<TextStyle>,
    navigation: ShapedParagraphCache,
    bracket_scratch: BracketScratch,
    pub bracket_key: Option<(u64, usize, &'static str)>,
    bracket: Option<[usize; 2]>,
    pub custom_width: f32,
    pub seek: Option<usize>,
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
    pub queue: OffViewportMeasureQueue,
    width: Option<f32>,
    pub word_scratch: String,
    pub move_tagged: Vec<(SelectionRange, bool)>,
    pub standalone: Vec<(Rect, fret_render::Color)>,
    pub minimap: MinimapRenderer,
    paint: transform::PaintScratch,
}
// The last complete width remains authoritative until every intersecting slice is ready.
struct WidthProgress {
    line: usize,
    next: usize,
    dx: f32,
    window: Range<f32>,
}
#[derive(Clone)]
struct Chunk {
    start_col: usize,
    rows: usize,
    bytes: Range<usize>,
    height: f32,
    width: f32,
    estimated: bool,
    queued: bool,
    plain: bool,
}
impl LayoutWork {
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
    pub(super) fn max_content_width(&self) -> f64 {
        self.widths
            .last()
            .map_or(0., |&(bits, _)| f64::from(f32::from_bits(bits)))
            .max(f64::from(self.natural_width))
    }
    pub(super) fn invalidate_lines(&mut self, lines: std::ops::RangeInclusive<usize>) {
        self.width_progress.take_if(|p| lines.contains(&p.line));
        // Retain each line's last width until its replacement is measured.
        if self.chunks.range(lines.clone()).next().is_some() {
            while let Some((&line, _)) = self.chunks.range(lines.clone()).next() {
                self.chunks.remove(&line);
                self.draining_owner_chunks.remove(&line);
            }
            self.queue.0.retain(|(line, _)| !lines.contains(line));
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
        self.queue.0.clear();
        // A long wrapped line may already have handed off to the chunk queue.
        // Its provisional extent still needs replacing after a cache flush.
        self.pending_metrics.append(&mut self.draining_owner_chunks);
    }
}
impl EditorView {
    pub(super) fn invalidate_owner_metrics(&mut self, lines: std::ops::RangeInclusive<usize>) {
        self.work.invalidate_lines(lines.clone());
        self.needs_layout = true;
        if !self.config.word_wrap {
            // A previously measured inlay can be the horizontal high-water mark.
            self.work
                .pending_metrics
                .extend(self.work.line_widths.range(lines).map(|(&line, _)| line));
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
        let ghost_anchor = |view: &Self| view.ghost_text().map(|_| view.selection.primary().head);
        for _ in 0..2 {
            let before = ghost_anchor(self);
            if !self.update_drag_selection(cache) {
                return;
            }
            let ghost_changed = before != ghost_anchor(self);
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
                LayerSizing::Remove(owner, id) => {
                    self.block_band(id).is_some_and(|b| b.owner() == owner)
                }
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
        // Legacy foreground layers discover their height in prepare. Give dependents
        // one final read-only pass before publishing any hit regions.
        let resolved = self.foreground_occlusion();
        if resolved != self.frame.top_occlusion {
            self.frame.top_occlusion = resolved;
            self.prepare_layers(cache, true);
        }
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
            && self.work.queue.0.is_empty()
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
        if self.frame.preedit != self.input.ime_preedit {
            self.frame.preedit.clone_from(&self.input.ime_preedit);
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
            && (!self.work.queue.0.is_empty() || !self.work.pending_metrics.is_empty()))
        .then(|| self.reading_anchor());
        while !frozen && self.work.offscreen_budget > 0 {
            let Some(&line) = self.work.pending_metrics.first() else {
                break;
            };
            if self.viewport.folds().is_line_hidden(line) {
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
            if !self.config.word_wrap {
                let (_, complete) = self.prepare_line(None, line, &style, cache);
                if !complete {
                    break;
                }
                self.work.pending_metrics.remove(&line);
                continue;
            }
            self.work.pending_metrics.remove(&line);
            let bytes = self.rope.line_content_range(line).unwrap();
            if bytes.len() > EXACT_WRAP_CEILING_BYTES {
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
                        self.work.queue.0.push_back((line, index));
                    }
                }
                continue;
            }
            let i = self.shape(line, 0, bytes, &style, cache);
            let natural = self.frame.map.cache.slots[i]
                .paragraph
                .height()
                .max(self.default_line_height);
            let height = self.work.bands.measure(line, natural, true);
            self.viewport
                .extents_mut()
                .set_exact(row, height.total(), true);
            self.work.bands.changed(line);
        }
        let mut within_shift = 0.;
        while !frozen && self.work.offscreen_budget > 0 {
            let Some((line, index)) = self.work.queue.0.pop_front() else {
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
            self.frame.line_bounds.clear();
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
                let (natural, measured) = self.prepare_line(Some(y), line, &style, cache);
                if was_pending && !measured && self.config.word_wrap {
                    self.work.draining_owner_chunks.insert(line);
                }
                self.frame.line_bounds.push(y..y + natural);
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
        self.frame.scroll = (self.scroll_x, self.scroll_y);
        self.work.bands.freeze(&self.viewport, &mut self.frame);
        self.frame.pending = self.work.queue.0.len() + self.work.pending_metrics.len();
        if self.work.queue.0.is_empty() {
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
    // Keep both endpoints alive as the viewport slides past them. A semantic
    // pin is intentionally excluded from drawing, pointer hits and scroll limits.
    fn pin_semantic_selection(&mut self, style: &TextStyle, cache: &mut TextLayoutCache) {
        let pre = self.frame.preedit.as_ref();
        let focus = pre.map_or(self.frame.primary.head, |p| {
            p.adjacent_stop(&self.rope)
                .map_or(p.anchor_byte, |stop| stop.0)
        });
        let focus = self.frame.visible_endpoint(focus);
        if self.frame.protected {
            return;
        }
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
        let pre = self.frame.preedit.as_ref();
        let line = self.rope.byte_to_line(focus);
        let Some(mut bytes) = self.rope.line_content_range(line) else {
            return;
        };
        let composing = pre.filter(|p| self.rope.byte_to_line(p.anchor_byte) == line);
        if let Some(p) = composing {
            bytes.end = self
                .rope
                .line_content_range(self.rope.byte_to_line(p.replace_range().end))
                .unwrap()
                .end;
        }
        let wrap = self.config.word_wrap;
        let limit = if wrap {
            EXACT_WRAP_CEILING_BYTES
        } else {
            self.config.horizontal_slice_threshold_bytes.max(512)
        };
        let mut chunk = 0;
        let mut dx = 0.;
        let mut dy = 0.;
        let mut visual_start = 0;
        if bytes.len() > limit
            && composing.is_none_or(|p| {
                bytes.len() - p.replace_range().len()
                    > if wrap { EXACT_WRAP_CEILING_BYTES } else { 512 }
            })
        {
            let affinity = if composing.is_some() {
                VisualAffinity::Downstream
            } else {
                self.frame.primary.affinity
            };
            self.ensure_chunks(line, bytes);
            let parts = &self.work.chunks[&line];
            chunk = resolve_seam(0..parts.len(), focus, affinity, |&k| parts[k].bytes.clone())
                .unwrap_or_default();
            bytes = parts[chunk].bytes.clone();
            for part in &parts[..chunk] {
                if wrap {
                    dy += part.height;
                    visual_start += part.rows;
                } else {
                    dx += part.width;
                    dy += part.height - self.default_line_height;
                }
            }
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
    fn ensure_chunks(&mut self, line: usize, bytes: Range<usize>) {
        let wrap = self.config.word_wrap;
        let composing = self
            .input
            .ime_preedit
            .as_ref()
            .filter(|p| self.rope.byte_to_line(p.anchor_byte) == line);
        let size = if wrap { 4096 } else { 512 };
        if !self.work.chunks.contains_key(&line) {
            let mut parts = Vec::new();
            let mut at = bytes.start;
            let mut col = 0;
            let tab = self.config.effective_tab_width();
            while at < bytes.end {
                let mut end = self.rope.grapheme_chunk_end(at, size).min(bytes.end);
                if let Some(p) = composing
                    && at <= p.anchor_byte
                    && end > p.anchor_byte
                {
                    end = end.max(snap_grapheme_ceil_rope(&self.rope, p.replace_range().end));
                }
                let start_col = col;
                self.work.text.clear();
                if let Some(p) = composing.filter(|p| (at..end).contains(&p.anchor_byte)) {
                    self.rope
                        .write_range_to(at..p.anchor_byte, &mut self.work.text)
                        .unwrap();
                    self.work
                        .text
                        .push_str(&p.text[p.display_range(&self.rope)]);
                    self.rope
                        .write_range_to(p.replace_range().end..end, &mut self.work.text)
                        .unwrap();
                } else {
                    self.rope
                        .write_range_to(at..end, &mut self.work.text)
                        .unwrap();
                }
                col = transform::advance_columns(&self.work.text, col, tab);
                let width = col.saturating_sub(start_col).max(1) as f32 * self.mono_advance;
                let height = self.default_line_height
                    * (width / self.work.width.unwrap_or(f32::MAX)).ceil().max(1.);
                parts.push(Chunk {
                    start_col,
                    rows: (height / self.default_line_height) as usize,
                    bytes: at..end,
                    width,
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
    // None requests only a deferred no-wrap width, without publishing any slots.
    fn prepare_line(
        &mut self,
        screen_y: Option<f32>,
        line: usize,
        style: &TextStyle,
        cache: &mut TextLayoutCache,
    ) -> (f32, bool) {
        let deferred = screen_y.is_none();
        let y = screen_y.unwrap_or_default();
        let mut bytes = self.rope.line_content_range(line).expect("projected line");
        let x =
            self.frame.regions.code_rect.x + self.config.code_padding_left - self.scroll_x as f32;

        let composing = self
            .input
            .ime_preedit
            .as_ref()
            .filter(|p| self.rope.byte_to_line(p.anchor_byte) == line);
        if let Some(p) = composing {
            bytes.end = self
                .rope
                .line_content_range(self.rope.byte_to_line(p.replace_range().end))
                .unwrap()
                .end;
        }
        let wrap = self.config.word_wrap;
        let split = if wrap {
            bytes.len() > EXACT_WRAP_CEILING_BYTES
        } else {
            bytes.len() > self.config.horizontal_slice_threshold_bytes.max(512)
        };
        if !split
            || composing.is_some_and(|p| {
                bytes.len() - p.replace_range().len()
                    <= if wrap { EXACT_WRAP_CEILING_BYTES } else { 512 }
            })
        {
            let i = self.shape(line, 0, bytes, style, cache);
            let s = &mut self.frame.map.cache.slots[i];
            s.origin = [x, y];
            let h = s.paragraph.height().max(self.default_line_height);
            if !wrap {
                let width = s.paragraph.width();
                if self.ide.incremental.values().any(|marks| {
                    marks
                        .between(s.source.start, s.source.end)
                        .any(|(_, _, d)| d.style_class() == StyleClass::MetricAffecting)
                }) || self.ide.owner_decorations.values().any(|owner| {
                    owner
                        .iter_between(s.source.start, s.source.end)
                        .any(|(_, _, mark)| mark.style_class() == StyleClass::MetricAffecting)
                }) {
                    self.work.record_width(line, width);
                } else {
                    if let Some(old) = self.work.line_widths.remove(&line) {
                        self.work.widths.remove(&(old, line));
                    }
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
            return (
                0.,
                self.measure_offscreen_slices(line, window, style, cache),
            );
        }
        self.work.width_progress.take_if(|p| p.line == line);
        let mut dx = 0.;
        let mut dy = 0.;
        let mut height = self.default_line_height;
        let mut first = true;
        let mut visual_start = 0;
        for k in 0..self.work.chunks[&line].len() {
            let c = &self.work.chunks[&line][k];
            let visible = if wrap {
                y + dy + c.height >= code.y && y + dy <= code.y + code.height
            } else {
                dx + c.width >= window.start && dx <= window.end
            };
            if visible || (!wrap && self.work.seek.is_some_and(|b| c.bytes.contains(&b))) {
                let i = self.shape(line, k, c.bytes.clone(), style, cache);
                let s = &mut self.frame.map.cache.slots[i];
                s.origin = [x + dx, y + dy];
                s.visual_start = visual_start;
                s.first = first;
                first = false;
                self.frame.map.visible.push(i);
            } else if wrap && c.estimated && !c.queued {
                self.work.chunks.get_mut(&line).unwrap()[k].queued = true;
                self.work.queue.0.push_back((line, k));
            }
            let c = &self.work.chunks[&line][k];
            if wrap {
                visual_start += c.rows;
                dy += c.height;
            } else {
                dx += c.width;
                dy += c.height - self.default_line_height;
            }
            height = height.max(dy + self.default_line_height);
        }
        if !wrap {
            self.work.record_width(line, dx);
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
    ) -> bool {
        // The first grant covers index construction even if horizontal scrolling
        // has moved the entire line out of view. Each extra shape needs its own.
        let progress = self.work.width_progress.take_if(|p| p.line == line);
        let (start, mut dx) = progress
            .filter(|p| p.window == window)
            .map_or((0, 0.), |p| (p.next, p.dx));
        let mut shaped = false;
        for k in start..self.work.chunks[&line].len() {
            let c = &self.work.chunks[&line][k];
            if c.estimated && dx + c.width >= window.start && dx <= window.end {
                let bytes = c.bytes.clone();
                if shaped && !self.take_offscreen_measurement() {
                    self.work.width_progress = Some(WidthProgress {
                        line,
                        next: k,
                        dx,
                        window,
                    });
                    return false;
                }
                self.shape(line, k, bytes, style, cache);
                shaped = true;
            }
            dx += self.work.chunks[&line][k].width;
        }
        self.work.record_width(line, dx);
        true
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
            self.rope.line_content_range(line)?
        };
        let style = self.work.style.take()?;
        self.work.navigation.begin(1);
        let i = self.shape_into(line, chunk, bytes, &style, cache, true);
        self.work.style = Some(style);
        self.work.navigation.slots.get(i)
    }
    pub(super) fn navigation_chunks(&mut self, line: usize) -> usize {
        if let Some(bytes) = self.rope.line_content_range(line) {
            let limit = if self.config.word_wrap {
                EXACT_WRAP_CEILING_BYTES
            } else {
                self.config.horizontal_slice_threshold_bytes.max(512)
            };
            if bytes.len() > limit {
                self.ensure_chunks(line, bytes);
            }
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
        let chunk = resolve_seam(0..parts.len(), byte, affinity, |&i| parts[i].bytes.clone())
            .unwrap_or_default();
        let x = if self.config.word_wrap {
            0.
        } else {
            parts[..chunk].iter().map(|c| c.width).sum()
        };
        (chunk, x)
    }
    pub(super) fn chunk_at_x(&mut self, line: usize, x: f32) -> (usize, f32) {
        self.navigation_chunks(line);
        let Some(parts) = self.work.chunks.get(&line) else {
            return (0, x);
        };
        let mut local = x;
        for (i, c) in parts.iter().enumerate() {
            if local < c.width || i + 1 == parts.len() {
                return (i, local);
            }
            local -= c.width;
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
            .rope
            .line_content_range(self.rope.byte_to_line(bytes.end))
            .is_some_and(|r| r.end == bytes.end);
        let pre = self.input.ime_preedit.as_ref().filter(|p| {
            p.anchor_byte >= bytes.start
                && (p.anchor_byte < bytes.end || last && p.anchor_byte == bytes.end)
                && self.rope.byte_to_line(p.anchor_byte) == line
        });
        let fold = self.viewport.folds().ranges().find(|r| {
            last && r.start_line == line
                && pre.is_none()
                && !self.input.ime_preedit.as_ref().is_some_and(|p| {
                    p.joins_base_break(&self.rope)
                        && self.rope.byte_to_line(p.anchor_byte) == line + 1
                })
        });
        let ghost = self
            .ghost_text()
            .is_some()
            .then_some(self.selection.primary().head);
        let w = &mut self.work;
        transform(
            transform::TransformInput {
                rope: &self.rope,
                bytes: bytes.clone(),
                pre,
                hints: &self.ide.hints,
                ghost: ghost.map(|p| (p, self.ide.ghost.as_str())),
                fold,
                marks: &self.ide,
                syntax: self.background.pass.as_ref(),
                tab: self.config.effective_tab_width(),
                start_col: w
                    .chunks
                    .get(&line)
                    .map_or(0, |parts| parts[chunk].start_col),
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
        s.visual_start = 0;
        s.first = true;
        s.indent = leading_indent_columns(&s.map.text, self.config.effective_tab_width())
            / self.config.effective_tab_width();
        s.accent = self
            .ide
            .marks(bytes.start, bytes.end)
            .find_map(|(a, b, d)| {
                (a == b && d.label.is_none())
                    .then_some(d.paint.foreground)
                    .flatten()
                    .map(ink)
            });
        s.diff = self
            .ide
            .git_diffs
            .binary_search_by_key(&line, |m| m.line)
            .ok()
            .map(|i| self.ide.git_diffs[i].kind);
        s.foldable = fold.is_some()
            || self
                .background
                .pass
                .as_ref()
                .map_or(&[][..], SyntaxPassResult::folds)
                .binary_search_by_key(&line, |f| f.range.start_line)
                .is_ok();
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
            c.width =
                if !self.config.word_wrap && c.rows > 1 && s.map.text.contains(['\r', '\n']) {
                    // Only a hard break inside a preview changes the continuation pen.
                    s.paragraph
                        .caret_rect(s.map.text.len(), fret_core::text::Affinity::Upstream)
                        .map_or(s.paragraph.width(), |r| r.x)
                } else {
                    s.paragraph.width()
                }
                .max(1.);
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
                                underlines.push((
                                    Rect::new(r.x, r.y, r.width, r.height * 0.5 + 2.),
                                    style.foreground.map(ink).unwrap_or(t.foreground),
                                    UnderlineStyle::Solid,
                                ));
                            }
                            if let Some(ul) = style.underline {
                                underlines.push((
                                    r,
                                    style.foreground.map(ink).unwrap_or(t.syntax_error),
                                    ul,
                                ));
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
                        let offset = s.map.preedit_display(
                            run,
                            (if pre.reversed {
                                pre.cursor_utf8.start
                            } else {
                                pre.cursor_utf8.end
                            })
                            .clamp(raw.start, raw.end)
                                - raw.start,
                        );
                        if adjacent.is_none() {
                            f.caret = s.display_caret(offset, VisualAffinity::Downstream);
                            if let Some(mut c) = f.caret
                                && self.blink.focused
                            {
                                c.width = self.config.caret_width;
                                f.carets.push((c, t.caret_primary));
                            }
                        }
                        s.paragraph.selection_rects(run.display.clone(), |r| {
                            let r = r.translated(s.origin);
                            if f.mark.is_none() || f.caret.is_some_and(|c| (c.y - r.y).abs() < 1.) {
                                f.mark = Some(r);
                            }
                            f.underlines
                                .push((r, t.ime_preedit_underline, UnderlineStyle::Solid));
                        });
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
                    if a == b {
                        if let Some(bg) = d.paint.background {
                            let code = f.regions.code_rect;
                            f.fills.push((
                                Rect::new(code.x, s.origin[1], code.width, s.paragraph.height()),
                                HighlightBox::solid(ink(bg)),
                            ));
                        }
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
                        let advance =
                            measured.map_or(self.mono_advance, |v| v.width / v.bytes.len() as f32);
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
                    x += c.width;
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
        assert!(v.work.queue.0.is_empty());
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
