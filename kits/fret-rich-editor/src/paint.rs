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
                let x = r.x + 4.;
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
                            Rect::new(r.x, r.y, 4., r.height),
                            if warn { t.warning_accent } else { t.accent },
                        )
                    }
                    Kind::Quote => {
                        ink = t.muted;
                        ctx.fill_rect(Rect::new(r.x, r.y, 3., r.height), t.quote)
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
                            let (dx, dy) = if *collapsed { (d, j) } else { (j, d) };
                            ctx.fill_rect(Rect::new(icon.x + dx, icon.y + dy, 2., 2.), t.muted)
                        }
                    }
                    Kind::CodeBlock { .. } => {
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
