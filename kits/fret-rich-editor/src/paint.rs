use super::*;

impl RichEditorView {
    pub(super) fn prepare_selection(&mut self) {
        let mut selection = std::mem::take(&mut self.flow.selection);
        selection.clear();
        self.flow.caret = None;
        let Some(sel) = self.selection else {
            self.flow.selection = selection;
            return;
        };
        let s = self.doc.state();
        let [mut a, mut b] = self.ime.display_selection(s, sel);
        let focus = b;
        if s.compare_order(a.block(), b.block())
            .unwrap()
            .then(a.offset().cmp(&b.offset()))
            .is_gt()
        {
            std::mem::swap(&mut a, &mut b)
        }
        let mut caret = None;
        for i in &self.flow.items {
            let Some(leaf) = self.leaf(*i) else { continue };
            if i.id == focus.block() {
                caret = leaf.caret(focus.offset(), self.nav.affinity)
            }
            if a == b
                || s.compare_order(i.id, a.block()).unwrap().is_lt()
                || s.compare_order(i.id, b.block()).unwrap().is_gt()
            {
                continue;
            }
            let l = if i.id == a.block() { a.offset() } else { 0 };
            let r = if i.id == b.block() {
                b.offset()
            } else {
                leaf.display_len()
            };
            if l < r {
                leaf.rects(l..r, |rect| selection.push(rect))
            }
        }
        self.flow.caret = caret;
        self.flow.selection = selection;
    }
    /// Emit the prepared surface into a compatible draw list. Reuse the list with `clear`.
    pub fn paint(&self, out: &mut DrawList) {
        let f = &self.flow;
        let t = &self.theme;
        let query = self.query();
        {
            let mut ctx = EditorPaintContext::new(out, f.scope, f.bounds, 1.);
            ctx.fill_rect(f.bounds, t.surface);
            for layer in &self.layers {
                if layer.stage() == RichLayerStage::Underlay {
                    layer.paint(&query, &mut ctx)
                }
            }
            for i in &f.items {
                if i.rect.intersection(f.bounds).is_none() {
                    continue;
                }
                let Ok(n) = self.state().block_by_id(i.id) else {
                    continue;
                };
                let mut r = i.rect;
                let e = &self.shapes.entries[&i.id];
                if let Some(gap) = i.gap {
                    let h = e.paragraph.height();
                    r.height -= h;
                    if gap == 0 {
                        r.y += h
                    }
                }
                let leading = |width| geometry::leading_x(r, width, &self.config);
                let x = leading(22.) + 4.;
                let y = r.y
                    + self.config.body_size
                        * self.config.line_height
                        * self.config.text_scale
                        * 0.5;
                let mut ink = t.body;
                if self.focused && self.selection.is_some_and(|p| p[1].block() == i.id) {
                    ctx.rounded_rect(r, 4., t.active_block)
                }
                if i.replaced_object {
                    paint_text(e, i.origin, ink, &mut ctx);
                    continue;
                }
                match n.kind() {
                    Kind::Heading { .. } => ink = t.heading,
                    Kind::TableCell => {
                        if i.header {
                            ctx.fill_rect(r, t.table_header);
                            ink = t.heading
                        }
                        ctx.stroke_rect(r, 1., t.grid)
                    }
                    Kind::Callout { tone, .. } => {
                        let warn = matches!(tone.as_str(), "warning" | "danger");
                        ctx.rounded_rect(r, 5., if warn { t.warning } else { t.callout });
                        ctx.fill_rect(
                            Rect::new(leading(4.), r.y, 4., r.height),
                            if warn { t.warning_accent } else { t.accent },
                        )
                    }
                    Kind::Quote => {
                        ink = t.muted;
                        ctx.fill_rect(Rect::new(leading(3.), r.y, 3., r.height), t.quote)
                    }
                    Kind::Divider => {
                        ctx.fill_rect(Rect::new(r.x, r.y + r.height / 2., r.width, 1.), t.divider)
                    }
                    Kind::CustomHostBlock { .. } => ctx.stroke_rounded_rect(r, 6., 1., t.grid),
                    Kind::TaskListItem { checked } => {
                        let box_rect = geometry::control_rect(n.kind(), r, &self.config).unwrap();
                        ctx.stroke_rounded_rect(box_rect, 3., 1.5, t.accent);
                        if *checked {
                            ctx.rounded_rect(box_rect, 3., t.accent);
                            for j in 0..10 {
                                let j = j as f32;
                                ctx.fill_rect(
                                    Rect::new(x + 2. + j, y + 2. - (j - 3.).abs(), 1.5, 2.),
                                    t.surface,
                                )
                            }
                            ink = t.muted
                        }
                    }
                    Kind::BulletListItem => {
                        ctx.rounded_rect(Rect::new(x + 3., y - 3., 6., 6.), 3., t.muted)
                    }
                    Kind::Toggle { collapsed } => {
                        let icon = geometry::control_rect(n.kind(), r, &self.config).unwrap();
                        for j in 0..9 {
                            let j = j as f32;
                            let d = 4. - (j - 4.).abs();
                            let (dx, dy) = if *collapsed {
                                let dx = if self.config.direction
                                    == fret_core::text::TextDirection::Rtl
                                {
                                    4. - d
                                } else {
                                    d
                                };
                                (dx, j)
                            } else {
                                (j, d)
                            };
                            ctx.fill_rect(Rect::new(icon.x + dx, icon.y + dy, 2., 2.), t.muted)
                        }
                    }
                    Kind::CodeBlock { .. } => {
                        let x = r.x + 4.;
                        ctx.rounded_rect(r, 6., t.code_card);
                        if let Some(label) = &e.label {
                            ctx.rounded_rect(
                                Rect::new(x + 3., r.y + 3., label.width() + 14., 20.),
                                4.,
                                t.surface,
                            );
                            let _ = label.paint_glyphs([x + 10., r.y + 4.], t.badge, &[], &mut ctx);
                        }
                        if e.mounted() {
                            continue;
                        }
                    }
                    Kind::OrderedListItem { .. } => {
                        if let Some(label) = &e.label {
                            let _ = label.paint_glyphs(
                                [x, y - label.height() / 2.],
                                t.muted,
                                &[],
                                &mut ctx,
                            );
                        }
                    }
                    _ => {}
                }
                if n.kind().atomic() && i.gap.is_none() {
                    continue;
                }
                paint_text(e, i.origin, ink, &mut ctx);
                e.paragraph.inline_boxes(|_, b| {
                    let b = b.translated(i.origin);
                    ctx.rounded_rect(b, 5., t.chip_fill);
                    ctx.stroke_rounded_rect(b, 5., 1., t.chip_border);
                    for j in 0..3 {
                        ctx.rounded_rect(
                            Rect::new(
                                b.x + b.width / 2. - 7. + 6. * j as f32,
                                b.y + b.height / 2. - 1.5,
                                3.,
                                3.,
                            ),
                            1.5,
                            t.chip_border,
                        )
                    }
                });
            }
        }
        for slot in &self.pool.slots {
            if let Some(i) = f.items.iter().find(|i| i.id == slot.id)
                && let Some(clip) = i.rect.intersection(f.bounds)
                && self.shapes.entries[&i.id].mounted()
            {
                slot.view.paint_prepared(clip, 1., out)
            }
        }
        let mut ctx = EditorPaintContext::new(out, f.scope, f.bounds, 1.);
        // One clause renderer for inline paragraphs and live source surfaces.
        if let Some(m) = self.ime.visible()
            && let Some(item) = f
                .items
                .iter()
                .find(|i| i.id == m.committed_target[0].block())
            && let Some(([start, _], _)) = item.splice
            && let Some(leaf) = self.leaf(*item)
        {
            let mut underline = |range: Range<usize>, active, style| {
                leaf.rects(start + range.start..start + range.end, |r| {
                    ctx.decoration_underline(
                        Rect::new(
                            r.x,
                            r.y + r.height - 2.,
                            r.width,
                            if active { 2. } else { 1. },
                        ),
                        if active { t.ime_active } else { t.ime },
                        style,
                    )
                });
            };
            for (range, style, weight) in &m.underlines {
                underline(range.clone(), *weight > 1., *style);
            }
        }
        for r in &f.selection {
            ctx.fill_rect(*r, t.selection)
        }
        if self.focused
            && self.blink
            && (self.is_composing() || self.selection.is_some_and(|[a, b]| a == b))
            && let Some(mut r) = f.caret
        {
            r.width = 2.;
            ctx.fill_rect(r, t.caret)
        }
        for layer in &self.layers {
            if layer.stage() == RichLayerStage::Overlay {
                layer.paint(&query, &mut ctx)
            }
        }
        // Floating controls must occlude host widgets just as they do during hit testing.
        if self.config.show_authoring_chrome && !self.protected && !self.is_composing() {
            self.paint_chrome(&mut ctx);
        }
    }
}
fn paint_text(e: &shaping::Entry, origin: [f32; 2], ink: Color, ctx: &mut EditorPaintContext<'_>) {
    let p = &e.paragraph;
    if !e.split_ink {
        let _ = p.paint_glyphs(origin, ink, &e.paint, ctx);
        return;
    }
    for span in &e.paint {
        if let Some(bg) = span.style.background {
            p.selection_rects(span.range.clone(), |r| {
                ctx.fill_rect(r.translated(origin), bg)
            })
        }
    }
    // Coalesce ordinary clusters in visual order. Only a glyph spanning
    // several colors needs replay, once per disjoint pixel-aligned strip.
    let glyphs = |ctx: &mut EditorPaintContext<'_>, range: Range<usize>, color| {
        let _ = ctx.push_glyph_run_checked(
            p.font_scope(),
            &p.glyphs()[range],
            origin,
            color,
            p.is_private(),
        );
    };
    let mut from = 0;
    let mut color = ink;
    for cluster in p.clusters() {
        let g = &cluster.glyph_range;
        let mut at = cluster.byte_range.start;
        let end = cluster.byte_range.end;
        let mut index = e.paint.partition_point(|s| s.range.end <= at);
        while at < end {
            let (stop, next) = match e.paint.get(index) {
                Some(s) if at < s.range.start => (end.min(s.range.start), ink),
                Some(s) => {
                    index += 1;
                    (end.min(s.range.end), s.style.foreground.unwrap_or(ink))
                }
                None => (end, ink),
            };
            if at == cluster.byte_range.start && stop == end {
                if next != color {
                    glyphs(ctx, from..g.start, color);
                    from = g.start;
                    color = next;
                }
                break;
            }
            if at == cluster.byte_range.start {
                glyphs(ctx, from..g.start, color);
                from = g.end;
            }
            p.selection_rects(at..stop, |r| {
                let mut r = r.translated(origin);
                let right = (r.x + r.width).round();
                r.x = r.x.round();
                r.width = right - r.x;
                if r.width > 0. {
                    ctx.with_clip(r, 0., |ctx| glyphs(ctx, g.clone(), next));
                }
            });
            at = stop;
        }
    }
    glyphs(ctx, from..p.glyphs().len(), color);
    for span in &e.paint {
        let style = span.style;
        if style.underline.is_none() && !style.strikethrough {
            continue;
        }
        let color = style.foreground.unwrap_or(ink);
        p.selection_rects(span.range.clone(), |r| {
            let r = r.translated(origin);
            if style.underline.is_some() {
                ctx.fill_rect(Rect::new(r.x, r.y + r.height - 2., r.width, 1.), color)
            }
            if style.strikethrough {
                ctx.fill_rect(Rect::new(r.x, r.y + r.height * 0.54, r.width, 1.), color)
            }
        })
    }
}

use fret_core::{
    layout::Length,
    text::{ParagraphShapeRequest, ShapedParagraph, TextStyle},
};
#[derive(Default)]
pub(super) struct Chrome {
    card: Option<Rect>,
    rows: Vec<(Rect, MarkPresence)>,
    labels: Vec<(String, ShapedParagraph, bool, u32)>,
    toolbar: bool,
}
impl Chrome {
    pub fn clear(&mut self) {
        self.card = None;
        self.rows.clear();
    }
    fn label(
        &mut self,
        cache: &mut TextLayoutCache,
        scale: f32,
        text: &str,
        rect: Rect,
        active: MarkPresence,
    ) {
        let index = self.rows.len();
        self.rows.push((rect, active));
        if self.labels.len() == index {
            self.labels.push(Default::default())
        }
        let (key, paragraph, toolbar, density) = &mut self.labels[index];
        if key != text
            || *density != scale.to_bits()
            || *toolbar != self.toolbar
            || !paragraph.is_compatible_with(cache)
        {
            *density = scale.to_bits();
            *toolbar = self.toolbar;
            key.clear();
            key.push_str(text);
            let style = TextStyle::default().with(|s| {
                s.font_size = Length::Px(14.);
                if self.toolbar {
                    match text {
                        "B" => s.font_weight = fret_core::text::FontWeight::BOLD,
                        "I" => s.font_style = fret_core::text::FontStyle::Italic,
                        _ => {}
                    }
                }
            });
            cache.shape_paragraph(
                &ParagraphShapeRequest::new(text, style).with_scale_factor(scale),
                paragraph,
            );
        }
    }
}
impl RichEditorView {
    pub(super) fn prepare_chrome(&mut self, cache: &mut TextLayoutCache) {
        let mut chrome = std::mem::take(&mut self.authoring.chrome);
        chrome.clear();
        let scale = self.config.scale_factor;
        if let Some(menu) = &self.authoring.slash
            && self
                .flow
                .caret
                .is_some_and(|r| r.intersection(self.flow.bounds).is_some())
        {
            chrome.card = Some(menu.anchor_rect);
            chrome.toolbar = false;
            // Shape once. Keyboard navigation can scroll the visible range
            // and change the highlight without another prepare_frame call.
            for (index, item) in menu.items.iter().enumerate() {
                chrome.label(
                    cache,
                    scale,
                    &item.label,
                    menu.row(index),
                    MarkPresence::None,
                );
            }
        } else if let Some(t) = self.selection_toolbar() {
            let r = t.anchor_rect;
            chrome.card = Some(r);
            chrome.toolbar = true;
            let w = (r.width - 8.).max(0.) / 6.;
            for (i, (text, mark)) in [
                ("B", t.bold),
                ("I", t.italic),
                ("U", t.underline),
                ("S", t.strike),
                ("<>", t.code),
                ("Link", t.link),
            ]
            .into_iter()
            .enumerate()
            {
                let button = Rect::new(r.x + 4. + i as f32 * w, r.y + 4., w, 30.);
                chrome.label(cache, scale, text, button, mark);
            }
        }
        self.authoring.chrome = chrome;
    }
    fn paint_chrome(&self, ctx: &mut EditorPaintContext<'_>) {
        let t = &self.theme;
        if let Some(h) = self.drag_handle() {
            let r = h.handle_rect;
            for j in 0..3 {
                for i in 0..2 {
                    let x = r.x + 3. + i as f32 * 4.;
                    let y = r.y + r.height * 0.5 - 6. + j as f32 * 5.;
                    ctx.rounded_rect(Rect::new(x.round(), y.round(), 2., 2.), 1., t.muted);
                }
            }
        }
        if let Some(target) = self.block_drag().and_then(|d| d.target) {
            let r = target.indicator_rect;
            ctx.fill_rect(r, t.drop_indicator);
            let x = if self.config.direction == fret_core::text::TextDirection::Rtl {
                r.x + r.width
            } else {
                r.x
            };
            ctx.rounded_rect(Rect::new(x - 3., r.y - 2., 6., 6.), 3., t.drop_indicator);
        }
        let chrome = &self.authoring.chrome;
        let Some(card) = chrome.card else { return };
        let radius = if chrome.toolbar { 14. } else { 9. };
        ctx.rounded_rect(card, radius, t.chrome_surface);
        ctx.stroke_rounded_rect(card, radius, 1., t.chrome_border);
        let menu = self.authoring.slash.as_ref();
        let range = menu.map_or(0..chrome.rows.len(), |m| m.visible());
        for (row, index) in range.enumerate() {
            let (label, p, ..) = &chrome.labels[index];
            let (r, mark) = if let Some(m) = menu {
                (
                    m.row(row),
                    if m.highlighted == index {
                        MarkPresence::All
                    } else {
                        MarkPresence::None
                    },
                )
            } else {
                chrome.rows[index]
            };
            if mark == MarkPresence::All {
                ctx.rounded_rect(r, radius - 4., t.chrome_highlight);
            }
            if mark == MarkPresence::Partial {
                ctx.fill_rect(
                    Rect::new(r.x + 0.3 * r.width, r.y + r.height - 3., r.width * 0.4, 2.),
                    t.accent,
                );
            }
            let ink = if mark == MarkPresence::None {
                t.body
            } else {
                t.link
            };
            let x = if chrome.toolbar {
                (r.width - p.width()) * 0.5
            } else if self.config.direction == fret_core::text::TextDirection::Rtl {
                r.width - p.width() - 9.
            } else {
                9.
            };
            let origin = [
                (r.x + x).round(),
                (r.y + (r.height - p.height()) * 0.5).round(),
            ];
            ctx.with_clip(r, 0., |ctx| {
                let _ = p.paint_glyphs(origin, ink, &[], ctx);
                if chrome.toolbar && matches!(label.as_str(), "U" | "S") {
                    let offset = if label == "U" { 7. } else { 0. };
                    ctx.fill_rect(
                        Rect::new(
                            origin[0] - 1.,
                            r.y + 0.5 * r.height + offset,
                            p.width() + 2.,
                            1.,
                        ),
                        ink,
                    );
                }
            });
        }
    }
}

#[test]
fn density_change_invalidates_menu_and_toolbar_labels() {
    let mut cache = TextLayoutCache::with_bundled_fonts();
    let bounds = Rect::new(0., 0., 640., 480.);
    for toolbar in [false, true] {
        let doc = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![doc::Block::default()],
        )
        .unwrap();
        let mut v = RichEditorView::new(
            doc,
            RichEditorConfig::default().with(|c| c.show_authoring_chrome = true),
            Default::default(),
        );
        if toolbar {
            v.type_text("body").unwrap();
            let id = v.selection().unwrap()[0].block();
            v.set_selection(Point::new(id, 0), Point::new(id, 4))
                .unwrap();
        } else {
            v.type_text("/").unwrap();
        }
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(v.authoring.chrome.toolbar, toolbar);
        assert!(!v.authoring.chrome.labels.is_empty());
        v.set_scale_factor(2.);
        assert!(v.authoring.chrome.labels.is_empty());
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(v.authoring.chrome.labels[0].3, 2f32.to_bits());
    }
}
