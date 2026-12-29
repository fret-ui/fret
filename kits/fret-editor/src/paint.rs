use super::*;
use fret_core::paint::{EditorPaintContext, PaintOverlay, PaintOverlayContext};
impl EditorView {
    /// Register an extension until its handle is removed.
    pub fn add_layer(&mut self, extension: impl EditorLayer + 'static) -> LayerHandle {
        let handle = LayerHandle(target::next_incarnation());
        self.extensions
            .layers
            .push((handle, extension.pass(), Box::new(extension)));
        self.needs_layout = true;
        handle
    }
    /// Check registration independent of visibility and folding.
    pub fn has_layer(&self, handle: LayerHandle) -> bool {
        self.extensions.layers.iter().any(|(h, ..)| *h == handle)
    }
    pub(crate) fn retire_band_layers(&mut self) {
        while let Some(handle) = self
            .extensions
            .layers
            .iter()
            .find_map(|(h, _, layer)| layer.band_owner().map(|_| *h))
        {
            self.remove_layer(handle);
        }
    }

    /// Remove the registration, returning false for stale or foreign handles.
    pub fn remove_layer(&mut self, handle: LayerHandle) -> bool {
        let Some(i) = self
            .extensions
            .layers
            .iter()
            .position(|(h, ..)| *h == handle)
        else {
            return false;
        };
        let (_, _, layer) = self.extensions.layers.remove(i);
        if let Some(owner) = layer.band_owner() {
            self.clear_owner_bands(owner);
            self.clear_owner_decorations(owner);
            self.frame.bands.retain(|b| b.band().owner() != owner);
        }
        self.frame.hits.retain(|r| r.layer() != Some(handle));
        if matches!(self.pointer.drag_mode,DragMode::Overlay(r) if r.layer()==Some(handle)) {
            self.pointer.drag_mode = DragMode::None;
        }
        self.needs_layout = true;
        true
    }
    /// Register an extension until its handle is removed.
    pub fn add_gutter_column(
        &mut self,
        extension: impl GutterColumn + 'static,
    ) -> GutterColumnHandle {
        let handle = GutterColumnHandle(target::next_incarnation());
        self.extensions.columns.push((handle, Box::new(extension)));
        self.needs_layout = true;
        handle
    }
    /// Remove the registration, returning false for stale or foreign handles.
    pub fn remove_gutter_column(&mut self, handle: GutterColumnHandle) -> bool {
        let Some(i) = self
            .extensions
            .columns
            .iter()
            .position(|(h, _)| *h == handle)
        else {
            return false;
        };
        self.extensions.columns.remove(i);
        if i < self.work.column_widths.len() {
            self.work.column_widths.remove(i);
        }
        self.needs_layout = true;
        true
    }
    /// Register an extension until its handle is removed.
    pub fn add_overview_contributor(
        &mut self,
        extension: impl OverviewContributor + 'static,
    ) -> OverviewContributorHandle {
        let handle = OverviewContributorHandle(target::next_incarnation());
        self.extensions
            .contributors
            .push((handle, Box::new(extension)));
        self.invalidate_overview_cache();
        handle
    }
    /// Remove the registration, returning false for stale or foreign handles.
    pub fn remove_overview_contributor(&mut self, handle: OverviewContributorHandle) -> bool {
        let Some(i) = self
            .extensions
            .contributors
            .iter()
            .position(|(h, _)| *h == handle)
        else {
            return false;
        };
        self.extensions.contributors.remove(i);
        self.invalidate_overview_cache();
        true
    }
    /// Mark externally supplied ruler data stale, even if the revision is unchanged.
    pub fn invalidate_overview_cache(&mut self) {
        self.extensions.overview_data_gen = self.extensions.overview_data_gen.wrapping_add(1);
        self.needs_layout = true;
    }
    pub(super) fn freeze_hits(&mut self) {
        let mut hits = std::mem::take(&mut self.frame.hits);
        hits.clear();
        // Paint and hit testing share pass order and registration order. Only
        // targets from one layer compete by local z and then emission order.
        for pass in Extensions::PASSES {
            for (handle, rank, layer) in &self.extensions.layers {
                if *rank != pass {
                    continue;
                }
                let start = hits.len();
                layer.hit_regions(&self.frame, &mut hits);
                for (emission, r) in hits[start..].iter_mut().enumerate() {
                    r.attachment = self.input.session;
                    r.layer = Some(*handle);
                    r.generation = self.frame.layout_generation();
                    r.emission = emission;
                }
                hits[start..].sort_unstable_by_key(|r| (r.z_order(), r.emission));
            }
        }
        if let DragMode::Overlay(r) = self.pointer.drag_mode {
            self.pointer.drag_mode = hits
                .iter()
                .find(|h| {
                    h.attachment == r.attachment
                        && h.layer == r.layer
                        && h.id == r.id
                        && h.action == r.action
                })
                .copied()
                .map_or(DragMode::None, DragMode::Overlay);
        }
        self.frame.hits = hits;
    }
    fn refresh_overview(&mut self) {
        self.frame
            .owner_overview
            .publish(&mut self.ide.pending_ticks);
        let ext = &mut self.extensions;
        let dirty = ext.overview_cached_gen != ext.overview_data_gen;
        if dirty {
            ext.overview_cached_gen = ext.overview_data_gen;
            ext.static_markers.clear();
            for (_, source) in &ext.contributors {
                if !source.is_dynamic() {
                    source.contribute(&self.frame, &mut ext.static_markers);
                }
            }
        }
        if dirty || ext.contributors.iter().any(|(_, c)| c.is_dynamic()) {
            let mut markers = std::mem::take(&mut self.frame.overview);
            markers.clone_from(&self.ide.overview_markers);
            markers.extend_from_slice(&ext.static_markers);
            for (_, source) in &ext.contributors {
                if source.is_dynamic() {
                    source.contribute(&self.frame, &mut markers);
                }
            }
            markers.sort_unstable_by_key(|m| m.line);
            self.frame.overview = markers;
            self.frame.owner_overview.invalidate_slice();
            self.work.minimap.invalidate_ticks();
        }
    }
    pub(super) fn freeze_minimap(&mut self) {
        self.refresh_overview();
        let mut bars = std::mem::take(&mut self.frame.bars);
        bars.clear();
        self.frame.minimap = self.minimap_bars(self.frame.regions.minimap_rect, &mut bars);
        self.frame.minimap_lines.clear();
        self.frame.minimap_lines.extend(
            minimap_sampled_rows(self.frame.minimap)
                .map(|row| self.viewport.folds().visible_line_to_doc(row)),
        );
        self.frame.bars = bars;
    }
    fn minimap_bars(
        &mut self,
        bounds: Rect,
        bars: &mut Vec<(Rect, fret_render::Color)>,
    ) -> MinimapMetrics {
        let total = self
            .viewport
            .folds()
            .visible_line_count(self.rope.line_count());
        let input = MinimapPaintInput::new(bounds, &self.rope, self.viewport.folds(), &self.search)
            .with_scroll(
                self.viewport.extents().total_height(total),
                f64::from(self.surface_bounds.height),
                self.scroll_y,
            )
            .with_primary_caret_line(self.frame.active_line)
            .with_decorations(if self.ide.overview_markers.is_empty() {
                std::slice::from_ref(&self.ide.diagnostics)
            } else {
                &[]
            })
            .with_overview_markers(&self.frame.overview)
            .with_git_diffs(&self.ide.git_diffs)
            .with_config(self.config.minimap)
            .with_theme(self.theme.minimap)
            .with_interaction(self.pointer.minimap_interaction);
        self.work
            .minimap
            .prepare_cached(input, bars, Some(&mut self.frame.owner_overview))
    }
    /// Paint a standalone overview at a host-selected location.
    pub fn paint_minimap(
        &mut self,
        bounds: Rect,
        opacity: f32,
        out: &mut DrawList,
    ) -> MinimapMetrics {
        if !self.is_attached() {
            return Default::default();
        }
        self.synchronize();
        // A standalone minimap may be drawn between layout publications.
        // Supply live scroll and caret inputs without moving the frozen pane.
        let scroll = std::mem::replace(&mut self.frame.scroll, (self.scroll_x, self.scroll_y));
        let active = std::mem::replace(
            &mut self.frame.active_line,
            self.rope.byte_to_line(self.selection.primary().head),
        );
        self.refresh_overview();
        let mut bars = std::mem::take(&mut self.work.standalone);
        bars.clear();
        let metrics = self.minimap_bars(bounds, &mut bars);
        self.frame.scroll = scroll;
        self.frame.active_line = active;
        let mut ctx = EditorPaintContext::new(out, self.frame.font_scope(), bounds, opacity);
        for &(r, c) in &bars {
            ctx.fill_rect(r, c);
        }
        self.work.standalone = bars;
        metrics
    }
    /// Prepare and paint one frame.
    pub fn paint(
        &mut self,
        bounds: Rect,
        opacity: f32,
        cache: &mut TextLayoutCache,
        out: &mut DrawList,
    ) {
        self.prepare_frame(bounds, cache);
        self.paint_prepared(bounds, opacity, out);
    }
    /// Paint a frozen publication without eviction or layout.
    pub fn paint_prepared(&self, bounds: Rect, opacity: f32, out: &mut DrawList) {
        if !self.is_attached() || self.frame.layout_generation() == 0 {
            return;
        }
        let mut ctx = EditorPaintContext::new(out, self.frame.font_scope(), bounds, opacity);
        self.paint_frame(&mut ctx);
    }
    fn paint_frame(&self, ctx: &mut EditorPaintContext<'_>) {
        // The complete layer stack, including extension-owned virtual rows,
        // belongs to the privacy mode of the last finished projection.
        if self.frame.prepared_privacy != Some(self.input.protected) {
            return;
        }
        self.extensions.paint(&self.frame, ctx);
        self.publish_completion();
    }
    pub(super) fn publish_completion(&self) {
        self.published_completion
            .set(self.frame.completion.placement());
    }
    /// Attach this view to a mounted paint slot.
    pub fn mount_overlay(&mut self, node: NodeId) {
        self.node = Some(node);
    }
}
impl PaintOverlay for EditorView {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (self.node == Some(node)).then_some(bounds)
    }
    fn paint(
        &mut self,
        _tree: &fret_core::UiTree,
        context: PaintOverlayContext,
        out: &mut DrawList,
    ) {
        if self.node == Some(context.node)
            && self.is_attached()
            && self.frame.layout_generation() != 0
        {
            let mut ctx = EditorPaintContext::from_overlay(out, context);
            self.paint_frame(&mut ctx);
        }
    }
}

#[cfg(test)]
#[test]
fn live_overview_reuses_bounded_underline_projection() {
    use std::{cell::Cell, rc::Rc};
    struct Live(Rc<Cell<usize>>);
    impl OverviewContributor for Live {
        fn contribute(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverviewMarker>) {
            self.0.set(self.0.get() + 1);
            out.push(OverviewMarker::new(self.0.get(), DiagnosticSeverity::Info));
        }
    }
    let mut view = EditorView::from_text(&format!("{}{}", "x\n".repeat(512), "x".repeat(32_768)));
    view.set_config(EditorViewConfig::default().with(|c| c.show_minimap = true));
    let mut marks = RangeSetBuilder::new();
    for at in (0..1024).step_by(2).chain(1024..1024 + 32_768) {
        marks.add(at, at + 1, Decoration::wavy_underline(Default::default()));
    }
    view.set_diagnostics(marks.build(), vec![]);
    let calls = Rc::new(Cell::new(0));
    view.add_overview_contributor(Live(calls.clone()));
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let mut bounds = Rect::new(0., 0., 640., 640.);
    for y in [0., 20., 60., 60., 140.] {
        let before = calls.get();
        view.set_scroll(0., y);
        let frame = view.prepare_frame(bounds, &mut cache);
        assert!(calls.get() > before);
        assert_eq!(frame.overview_markers()[0].line, calls.get());
        assert_eq!(view.work.minimap.underline_visits, 256);
    }
    bounds.height += 10.;
    view.prepare_frame(bounds, &mut cache);
    assert_eq!(view.work.minimap.underline_visits, 512);
    let mut marks = RangeSetBuilder::new();
    marks.add(0, 1, Decoration::wavy_underline(Default::default()));
    view.set_diagnostics(marks.build(), vec![]);
    view.prepare_frame(bounds, &mut cache);
    assert_eq!(view.work.minimap.underline_visits, 513);
}
