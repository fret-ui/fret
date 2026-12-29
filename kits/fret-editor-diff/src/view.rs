use super::*;
use fret_core::{paint::EditorPaintContext, text::TextLayoutCache};
use fret_editor::*;
use fret_render::{Color, Rect};
use std::{
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};
mod alignment;
mod inline;
mod theme;
pub use alignment::{AlignmentOptions, SideBySideDiffCoordinator};
pub use inline::{HunkAction, InlineCacheStats, UnifiedInlineDiffView};
pub use theme::*;

/// The pane driving a one-way scroll update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffPane {
    /// Original document.
    Left,
    /// Target document.
    Right,
}
// Keep attachment identities disjoint across detach/reattach, including actions
// that a host may still have in its event queue.
#[derive(Clone, Copy, Debug)]
struct Namespace(u64);
impl Namespace {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0xd100_0000_0000_0000);
        Self(NEXT.fetch_add(1 << 32, Ordering::Relaxed))
    }
    fn owner(self) -> BlockOwnerId {
        BlockOwnerId::new(self.0)
    }
    fn id(self, i: usize) -> BlockId {
        BlockId::new(self.0 + i as u64)
    }
}
#[derive(Clone)]
struct Chrome {
    lifetime: std::rc::Weak<()>,
    doc: Rc<DiffDocument>,
    left: bool,
    inline: bool,
    theme: Option<DiffTheme>,
    binding: EditorAttachment,
    ns: Namespace,
}
impl Chrome {
    fn colors(&self, t: DiffTheme, h: &DiffHunk) -> ChangeColors {
        match h.kind {
            HunkKind::Replace if !self.inline => t.modified,
            HunkKind::Delete => t.deleted,
            _ => t.inserted,
        }
    }
    fn lines<'a>(&self, h: &'a DiffHunk) -> &'a Range<usize> {
        if self.left {
            &h.base_lines
        } else {
            &h.target_lines
        }
    }
    fn at(&self, line: usize) -> Option<(&DiffHunk, usize)> {
        let i = self
            .doc
            .hunks
            .partition_point(|h| self.lines(h).end <= line);
        let h = self.doc.hunks.get(i)?;
        let index = line.checked_sub(self.lines(h).start)?;
        Some((h, index))
    }
}
fn highlights(
    spans: &[IntraLineSpan],
    map: &TransformMap,
    p: &fret_core::text::ShapedParagraph,
    origin: [f32; 2],
    color: Color,
    ctx: &mut EditorPaintContext<'_>,
) {
    let (Some(first), Some(last)) = (map.runs().first(), map.runs().last()) else {
        return;
    };
    let start = first.document().start;
    let end = last.document().end;
    let i = spans.partition_point(|span| span.range.end <= start);
    for span in spans[i..].iter().take_while(|s| s.range.start < end) {
        if span.kind != IntraLineKind::Equal {
            for range in map.source_intervals(span.range.start.max(start)..span.range.end.min(end))
            {
                p.selection_rects(range, |mut r| {
                    if r.height >= 8. {
                        r.y += 1.5;
                        r.height -= 3.;
                    }
                    ctx.rounded_rect(r.translated(origin), 2.5, color);
                });
            }
        }
    }
}
impl EditorLayer for Chrome {
    fn is_retired(&self) -> bool {
        self.lifetime.strong_count() == 0
    }
    fn band_owner(&self) -> Option<BlockOwnerId> {
        Some(self.ns.owner())
    }
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::LineUnderlay
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        if !self.binding.is_current() {
            return;
        }
        let theme = DiffTheme::resolve(self.theme, f);
        let rect = f.regions().code_rect;
        ctx.with_clip(rect, 0., |ctx| {
            let mut bands = f
                .bands()
                .iter()
                .filter(|b| {
                    b.band().owner() == self.ns.owner()
                        && b.band().kind() == BlockBandKind::AlignmentPadding
                })
                .peekable();
            while let Some(first) = bands.next() {
                let mut block = first.rect();
                let mut clip = first.clipped_rect();
                while let Some(next) =
                    bands.next_if(|b| (b.rect().y - (block.y + block.height)).abs() <= 0.5)
                {
                    block.height = next.rect().y + next.rect().height - block.y;
                    clip.height = next.clipped_rect().y + next.clipped_rect().height - clip.y;
                }
                ctx.fill_rect(clip, theme.padding);
                // One shear per block maps vertical strokes onto x + y = constant.
                // Anchor the phase in document space even when the first row scrolls away.
                let phase =
                    ((f.scroll_offset().1 + f64::from(clip.y - rect.y)).rem_euclid(10.)) as f32;
                let shear = fret_render::Affine2d::from_cols([1., 0.], [-1., 1.], [clip.x, clip.y]);
                ctx.with_clip(clip, 0., |ctx| {
                    ctx.with_transform(shear, |ctx| {
                        let mut x = -phase;
                        while x < clip.width + clip.height {
                            ctx.fill_rect(Rect::new(x, 0., 1., clip.height), theme.hatch);
                            x += 10.;
                        }
                    });
                    for y in [block.y, block.y + block.height - 1.] {
                        ctx.fill_rect(Rect::new(block.x, y, block.width, 1.), theme.separator);
                    }
                });
            }
            let mut previous = None;
            for (line, map, p, origin @ [_, y]) in f.display_map().paragraphs() {
                let Some((h, i)) = self.at(line) else {
                    continue;
                };
                if previous != Some((line, y)) {
                    ctx.fill_rect(
                        Rect::new(rect.x, y, rect.width, p.height()),
                        self.colors(theme, h).line,
                    );
                    previous = Some((line, y));
                }
                if let Some(pair) = self.doc.pairs()[h.intraline.clone()].get(i) {
                    highlights(
                        if self.left {
                            &self.doc.base_spans()[pair.base.clone()]
                        } else {
                            &self.doc.target_spans()[pair.target.clone()]
                        },
                        map,
                        p,
                        origin,
                        self.colors(theme, h).word,
                        ctx,
                    );
                }
            }
        });
    }
}
impl GutterColumn for Chrome {
    fn is_retired(&self) -> bool {
        self.lifetime.strong_count() == 0
    }
    fn width(&self, _: &PreparedViewportSnapshot) -> f32 {
        14.
    }
    fn paint(&self, f: &PreparedViewportSnapshot, r: Rect, ctx: &mut EditorPaintContext<'_>) {
        if !self.binding.is_current() {
            return;
        }
        let theme = DiffTheme::resolve(self.theme, f);
        let mut previous = None;
        for (line, _, p, [_, y]) in f.display_map().paragraphs() {
            if previous.replace((line, y)) == Some((line, y)) {
                continue;
            }
            let Some((h, _)) = self.at(line) else {
                continue;
            };
            let color = self.colors(theme, h).gutter;
            ctx.fill_rect(Rect::new(r.x + r.width - 2.5, y, 2.5, p.height()), color);
            let mid = (y + p.height().min(24.) / 2.).round();
            let center = (r.x + (r.width - 2.5) * 0.5).round();
            ctx.fill_rect(Rect::new(center - 3., mid - 1., 6., 2.), color);
            if !self.left {
                ctx.fill_rect(Rect::new(center - 1., mid - 3., 2., 6.), color)
            }
        }
    }
}
impl OverviewContributor for Chrome {
    fn is_retired(&self) -> bool {
        self.lifetime.strong_count() == 0
    }
    fn is_dynamic(&self) -> bool {
        false
    }
    fn contribute(&self, f: &PreparedViewportSnapshot, out: &mut Vec<OverviewMarker>) {
        if !self.binding.is_current() {
            return;
        }
        let theme = DiffTheme::resolve(self.theme, f);
        let max = if self.left {
            self.doc.base.line_count()
        } else {
            self.doc.target.line_count()
        } - 1;
        let severity = if self.left {
            DiagnosticSeverity::Error
        } else {
            DiagnosticSeverity::Info
        };
        out.extend(self.doc.hunks().iter().map(|h| {
            OverviewMarker::new(self.lines(h).start.min(max), severity)
                .with_color(self.colors(theme, h).gutter)
        }));
    }
}
#[derive(Debug)]
struct Handles {
    lifetime: Rc<()>,
    layer: LayerHandle,
    column: GutterColumnHandle,
    ticks: OverviewContributorHandle,
}
impl Handles {
    fn attach(
        v: &mut EditorView,
        doc: Rc<DiffDocument>,
        left: bool,
        ns: Namespace,
        inline: bool,
        theme: Option<DiffTheme>,
    ) -> Self {
        let lifetime = Rc::new(());
        let chrome = Chrome {
            lifetime: Rc::downgrade(&lifetime),
            doc,
            left,
            ns,
            inline,
            theme,
            binding: v.attachment(),
        };
        Self {
            lifetime,
            layer: v.add_layer(chrome.clone()),
            column: v.add_gutter_column(chrome.clone()),
            ticks: v.add_overview_contributor(chrome),
        }
    }
    fn detach(self, v: &mut EditorView, ns: Namespace) {
        v.remove_layer(self.layer);
        v.remove_gutter_column(self.column);
        v.remove_overview_contributor(self.ticks);
        v.clear_owner_bands(ns.owner());
    }
}
