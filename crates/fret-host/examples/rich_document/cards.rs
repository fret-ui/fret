//! Host-owned widget measurements and painting, bounded by the prepared window.
use fret_core::{
    layout::Length,
    paint::EditorPaintContext,
    text::{FontWeight, ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle},
};
use fret_render::Rect;
use fret_rich_doc::RichBlockId;
use fret_rich_editor::{
    RichEditorLayer, RichEditorTheme, RichEditorView, RichLayerStage, RichLayoutQuery,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone, Default)]
pub struct Cards(Rc<CardState>);
#[derive(Default)]
struct CardState {
    theme: RefCell<RichEditorTheme>,
    expanded: Cell<Option<RichBlockId>>,
    scale: Cell<f32>,
    labels: RefCell<[ShapedParagraph; 4]>,
}
impl Cards {
    pub fn install(view: &mut RichEditorView, cache: &mut TextLayoutCache) -> Self {
        Self::install_at_scale(view, cache, 1.)
    }
    pub fn install_at_scale(
        view: &mut RichEditorView,
        cache: &mut TextLayoutCache,
        scale: f32,
    ) -> Self {
        let cards = Self::default();
        cards.set_scale_factor(cache, scale);
        view.add_layer(cards.clone());
        cards
    }
    /// Update the widget inks without invalidating its measurements or labels.
    pub fn set_theme(&self, theme: &RichEditorTheme) {
        self.0.theme.borrow_mut().clone_from(theme);
    }
    pub fn set_scale_factor(&self, cache: &mut TextLayoutCache, scale: f32) {
        if self.0.scale.replace(scale) == scale {
            return;
        }
        let labels = [
            ("Survey coverage", 15.),
            ("90%    ·    72 of 80 samples verified", 14.),
            ("8 samples await a second reading at low tide.", 14.),
            ("Details", 14.),
        ]
        .map(|(text, size)| {
            let mut p = ShapedParagraph::default();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(
                    text,
                    TextStyle::default().with(|s| {
                        s.font_size = Length::Px(size);
                        if size == 15. {
                            s.font_weight = FontWeight::BOLD;
                        }
                    }),
                )
                .with_scale_factor(scale),
                &mut p,
            );
            p
        });
        *self.0.labels.borrow_mut() = labels;
    }
    pub fn toggle(&self, id: RichBlockId) {
        self.0
            .expanded
            .set((self.0.expanded.get() != Some(id)).then_some(id));
    }
    fn mismatches<'a>(
        &'a self,
        query: &'a RichLayoutQuery<'_>,
    ) -> impl Iterator<Item = (RichBlockId, f32)> + 'a {
        query.host_blocks().filter_map(|(id, rect)| {
            let height = if self.0.expanded.get() == Some(id) {
                112.
            } else {
                80.
            };
            (rect.height != height).then_some((id, height))
        })
    }
    pub fn needs_backfill(&self, view: &RichEditorView) -> bool {
        self.mismatches(&view.query()).next().is_some()
    }
    // Geometry is immutable until the next preparation. Snapshot just the
    // mismatches so each visible card consumes at most one receipt per pass.
    pub fn backfill(&self, view: &mut RichEditorView) -> (bool, bool) {
        let pending: Vec<_> = self.mismatches(&view.query()).collect();
        let mut changed = false;
        for (id, height) in pending {
            if !view
                .request_height(id)
                .is_some_and(|r| view.accept_height(r.with_height(height)))
            {
                return (changed, true);
            }
            changed = true;
        }
        (changed, false)
    }
}
impl RichEditorLayer for Cards {
    fn stage(&self) -> RichLayerStage {
        RichLayerStage::Overlay
    }
    fn paint(&self, query: &RichLayoutQuery<'_>, ctx: &mut EditorPaintContext<'_>) {
        let t = self.0.theme.borrow();
        let labels = self.0.labels.borrow();
        for (_, r) in query.host_blocks() {
            ctx.rounded_rect(r, 6., t.code_card);
            ctx.stroke_rounded_rect(r, 6., 1., t.grid);
            let expanded = r.height == 112.;
            ctx.with_clip(r, 6., |ctx| {
                let label = |i: usize, x, y, ink, ctx: &mut EditorPaintContext<'_>| {
                    let _ = labels[i].paint_glyphs([r.x + x, r.y + y], ink, &[], ctx);
                };
                // Reserve trailing room for the expand/collapse glyph on narrow widths.
                let text_clip = Rect::new(r.x, r.y, (r.width - 46.).max(0.), r.height);
                ctx.with_clip(text_clip, 0., |ctx| {
                    label(0, 18., 14., t.heading, ctx);
                    label(1, 18., 42., t.muted, ctx);
                    if expanded {
                        label(2, 18., 76., t.muted, ctx);
                    }
                });
                let wide = r.width > 430.;
                if wide {
                    let width = r.width - 430.;
                    for (fraction, color) in [(1., t.grid), (0.9, t.accent)] {
                        ctx.rounded_rect(
                            Rect::new(r.x + 298., r.y + 36., width * fraction, 8.),
                            4.,
                            color,
                        );
                    }
                }
                let center = if wide { 40. } else { 24. };
                if r.width > labels[0].width() + 130. {
                    label(
                        3,
                        r.width - 94.,
                        center - labels[3].height() * 0.5,
                        t.muted,
                        ctx,
                    );
                }
                let y = r.y + center;
                let x = r.x + r.width - 29.;
                ctx.fill_rect(Rect::new(x - 6., y - 1., 12., 2.), t.muted);
                if !expanded {
                    ctx.fill_rect(Rect::new(x - 1., y - 6., 2., 12.), t.muted);
                }
            });
        }
    }
}
