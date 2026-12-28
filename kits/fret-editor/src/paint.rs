use super::*;
use fret_core::paint::{EditorPaintContext, PaintOverlay, PaintOverlayContext};
impl EditorView {
    /// Register an ordered host pass.
    pub fn add_layer(&mut self, layer: impl EditorLayer + 'static) {
        self.extensions.layers.push(Box::new(layer));
    }
    /// Append a column to the built-in gutter.
    pub fn add_gutter_column(&mut self, column: impl GutterColumn + 'static) {
        self.extensions.columns.push(Box::new(column));
        self.needs_layout = true;
    }
    /// Add a source of overview ticks.
    pub fn add_overview_contributor(&mut self, source: impl OverviewContributor + 'static) {
        self.extensions.contributors.push(Box::new(source));
        self.needs_layout = true;
    }
    pub(super) fn freeze_minimap(&mut self) {
        let mut markers = std::mem::take(&mut self.frame.overview);
        markers.clone_from(&self.ide.overview_markers);
        for source in &self.extensions.contributors {
            source.contribute(&self.frame, &mut markers);
        }
        markers.sort_unstable_by_key(|m| m.line);
        self.frame.overview = markers;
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
            .with_decorations(std::slice::from_ref(&self.ide.diagnostics))
            .with_overview_markers(&self.frame.overview)
            .with_git_diffs(&self.ide.git_diffs)
            .with_config(self.config.minimap)
            .with_theme(self.theme.minimap)
            .with_interaction(self.pointer.minimap_interaction);
        self.work.minimap.prepare(input, bars)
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
        let mut bars = std::mem::take(&mut self.work.standalone);
        bars.clear();
        let metrics = self.minimap_bars(bounds, &mut bars);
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
        if !self.is_attached() {
            return;
        }
        let mut ctx = EditorPaintContext::new(out, self.frame.font_scope(), bounds, opacity);
        self.extensions.paint(&self.frame, &mut ctx);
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
        if self.node == Some(context.node) && self.is_attached() {
            let mut ctx = EditorPaintContext::from_overlay(out, context);
            self.extensions.paint(&self.frame, &mut ctx);
        }
    }
}
