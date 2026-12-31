//! Host-owned widget measurements and painting, bounded by the prepared window.
use fret_core::{
    layout::Length,
    paint::EditorPaintContext,
    text::{FontWeight, ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle},
};
use fret_render::{Color, Rect};
use fret_rich_doc::RichBlockId;
use fret_rich_editor::{RichEditorLayer, RichEditorView, RichLayerStage, RichLayoutQuery};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone, Default)]
pub struct Cards(Rc<CardState>);
#[derive(Default)]
struct CardState {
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
    pub fn set_scale_factor(&self, cache: &mut TextLayoutCache, scale: f32) {
        if self.0.scale.replace(scale) == scale {
            return;
        }
        let labels = [
            ("Survey coverage", 15.),
            ("90%    ·    72 of 80 samples verified", 14.),
            ("8 samples await a second reading at low tide.", 14.),
            ("Details", 13.),
        ]
        .map(|(text, size)| {
            let mut p = ShapedParagraph::default();
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(
                    text,
                    TextStyle::default().with(|s| {
                        s.font_size = Length::Px(size);
                        if size != 14. {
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
        let white = Color::from_srgb8(250, 255, 254, 255);
        let mint = Color::from_srgb8(126, 236, 209, 255);
        let labels = self.0.labels.borrow();
        for (_, r) in query.host_blocks() {
            ctx.rounded_rect(r, 6., Color::from_srgb8(15, 66, 69, 255));
            let label = |i: usize, x, y, ink, ctx: &mut EditorPaintContext<'_>| {
                let _ = labels[i].paint_glyphs([r.x + x, r.y + y], ink, &[], ctx);
            };
            label(0, 18., 14., white, ctx);
            label(1, 18., 42., mint, ctx);
            if r.height == 112. {
                label(2, 18., 76., white, ctx);
            }
            if r.width > 430. {
                let width = r.width - 430.;
                for (fraction, color) in [(1., Color::from_srgb8(57, 105, 106, 255)), (0.9, mint)] {
                    ctx.rounded_rect(
                        Rect::new(r.x + 298., r.y + 36., width * fraction, 8.),
                        4.,
                        color,
                    );
                }
                label(3, r.width - 94., 30., white, ctx);
                ctx.fill_rect(Rect::new(r.x + r.width - 35., r.y + 39., 12., 2.), white);
                if r.height != 112. {
                    ctx.fill_rect(Rect::new(r.x + r.width - 30., r.y + 34., 2., 12.), white);
                }
            }
        }
    }
}
