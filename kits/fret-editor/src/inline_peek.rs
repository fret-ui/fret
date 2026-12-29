//! A host positions a sibling editor using the published, clipped content rectangle.
#![forbid(unsafe_code)]
use crate::*;
use fret_core::{
    layout::Length,
    text::{FontWeight, ParagraphShapeRequest, ShapedParagraph, TextStyle},
};
use fret_render::{Color, FontScope, Rect};
use std::{cell::RefCell, rc::Rc};

/// Cached single-line UI text for block extensions.
#[derive(Default)]
pub struct LayerLabel {
    text: String,
    paragraph: ShapedParagraph,
    key: Option<(FontScope, f32, f32, bool, bool)>,
}
impl std::fmt::Debug for LayerLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("LayerLabel").field(&self.text).finish()
    }
}
impl LayerLabel {
    /// A caption with reusable shaping storage.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
    /// Replace the caption while retaining the paragraph buffers for the next preparation.
    pub fn set_text(&mut self, text: &str) {
        if self.text != text {
            self.text.clear();
            self.text.push_str(text);
            self.key = None;
        }
    }
    /// Cache the shaped label until text, scale or font scope changes.
    pub fn prepare(&mut self, cache: &mut TextLayoutCache, scale: f32, size: f32, bold: bool) {
        self.prepare_with_privacy(cache, scale, size, bold, false);
    }
    /// Shape a caption using the parent surface's glyph storage policy.
    pub fn prepare_with_privacy(
        &mut self,
        cache: &mut TextLayoutCache,
        scale: f32,
        size: f32,
        bold: bool,
        private: bool,
    ) {
        let key = (cache.font_scope(), scale, size, bold, private);
        if self.key == Some(key) {
            return;
        }
        let style = TextStyle::default().with(|s| {
            s.font_family = "Inter, JetBrains Mono".into();
            s.font_size = Length::Px(size);
            if bold {
                s.font_weight = FontWeight::new(600.);
            }
        });
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(&self.text, style)
                .with_private(private)
                .with_scale_factor(scale),
            &mut self.paragraph,
        );
        self.key = Some(key);
    }
    /// Drop the shaped caption without discarding its source label.
    pub fn invalidate_prepared_text(&mut self) {
        self.key = None;
        self.paragraph = ShapedParagraph::default();
    }
    /// Logical caption width.
    pub fn width(&self) -> f32 {
        self.paragraph.width()
    }
    /// Draw vertically centered in a clipped slot.
    pub fn paint(&self, ctx: &mut EditorPaintContext<'_>, r: Rect, ink: Color) {
        if r.width > 0. && r.height > 0. {
            ctx.with_clip(r, 0., |ctx| {
                let _ = self.paragraph.paint_glyphs(
                    [
                        r.x,
                        (r.y + (r.height - self.paragraph.height()) * 0.5).round(),
                    ],
                    ink,
                    &[],
                    ctx,
                );
            });
        }
    }
}
/// Dimensions in logical pixels.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct InlinePeekConfig {
    /// Entire reservation, including shadow.
    pub band_height: f32,
    /// Header strip including accent.
    pub header_height: f32,
    /// Inside frame thickness.
    pub border_width: f32,
    /// Horizontal inset from code viewport.
    pub inset_x: f32,
    /// High 16 bits of the publication-scoped action namespace.
    pub action_id_base: u64,
}
impl Default for InlinePeekConfig {
    fn default() -> Self {
        Self {
            band_height: 220.,
            header_height: 28.,
            border_width: 1.,
            inset_x: 12.,
            action_id_base: 0x504B_0000_0000_0000,
        }
    }
}
/// Visible target metadata.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct InlinePeekHeader {
    /// File or symbol name.
    pub title: String,
    /// Path or location.
    pub location_label: String,
    /// One-based result index.
    pub current_index: usize,
    /// Number of matches.
    pub total_count: usize,
}
/// Header controls, resolved only against the current publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlinePeekAction {
    /// Go back one result.
    Previous,
    /// Advance one result.
    Next,
    /// Dismiss this peek.
    Close,
}
#[derive(Debug, Default)]
struct Publication {
    attachment: Option<EditorAttachment>,
    content: Option<Rect>,
    actions: [Option<(OverlayActionId, Rect)>; 3],
    owner: Option<BlockOwnerId>,
    generation: u64,
}
/// Read-only observer. Detaching the owner invalidates all actions.
#[derive(Debug, Clone, Default)]
pub struct InlinePeekHandle(Rc<RefCell<Publication>>);
impl InlinePeekHandle {
    /// Compute the sibling viewport using this publication only.
    pub fn peek_content_rect(&self, f: &PreparedViewportSnapshot) -> Option<Rect> {
        let p = self.0.borrow();
        if !p.attachment.as_ref()?.is_current() {
            return None;
        }
        (f.layout_generation() == p.generation
            && f.bands().iter().any(|b| Some(b.band().owner()) == p.owner))
        .then_some(p.content)
        .flatten()
    }
    /// Resolve a current action.
    pub fn decode_hit_action(&self, id: OverlayActionId) -> Option<InlinePeekAction> {
        use InlinePeekAction::*;
        let p = self.0.borrow();
        if !p.attachment.as_ref()?.is_current() {
            return None;
        }
        let i = p
            .actions
            .iter()
            .position(|a| a.is_some_and(|(action, _)| action == id))?;
        Some([Previous, Next, Close][i])
    }
}
/// Single-owner header and frame, installed through [`InlinePeekSession::open`].
#[derive(Debug)]
pub struct InlinePeekChromeLayer {
    owner: BlockOwnerId,
    handle: InlinePeekHandle,
    config: InlinePeekConfig,
    labels: [LayerLabel; 6],
}
impl Drop for InlinePeekChromeLayer {
    fn drop(&mut self) {
        self.handle.0.replace(Default::default());
    }
}
/// One mounted reservation on a parent editor.
#[derive(Debug)]
pub struct InlinePeekSession {
    block_id: BlockId,
    owner: BlockOwnerId,
    layer: LayerHandle,
    handle: InlinePeekHandle,
}
impl InlinePeekSession {
    /// Reserve one band, returning None for invalid geometry or anchors.
    pub fn open(
        parent: &mut EditorView,
        anchor_line: usize,
        header: InlinePeekHeader,
        config: InlinePeekConfig,
    ) -> Option<Self> {
        let InlinePeekConfig {
            band_height,
            header_height,
            border_width,
            inset_x,
            ..
        } = config;
        if ![band_height, header_height, border_width, inset_x]
            .iter()
            .all(|n| n.is_finite() && *n >= 0.)
            || header_height < 2.
            || band_height <= header_height + border_width + 8.
        {
            return None;
        }
        let owner = parent.fresh_band_owner();
        let band = BlockBand::new(
            BlockId::new(owner.get()),
            owner,
            BlockPlacement::AfterLine(anchor_line),
            band_height,
        )?;
        if !parent.upsert_block_band(band) {
            return None;
        }
        let handle = InlinePeekHandle::default();
        let labels = [
            header.title,
            header.location_label,
            format!("{} / {}", header.current_index, header.total_count),
            "↑".into(),
            "↓".into(),
            "×".into(),
        ]
        .map(LayerLabel::new);
        let layer = parent.add_layer(InlinePeekChromeLayer {
            owner,
            handle: handle.clone(),
            config,
            labels,
        });
        Some(Self {
            layer,
            handle,
            block_id: band.id(),
            owner,
        })
    }
    /// Read-only access to this layer's published geometry and controls.
    pub fn handle(&self) -> InlinePeekHandle {
        self.handle.clone()
    }
    /// Clipped child bounds.
    pub fn peek_content_rect(&self, f: &PreparedViewportSnapshot) -> Option<Rect> {
        self.handle.peek_content_rect(f)
    }
    /// A folded or off-screen peek still owns its registration.
    pub fn is_open(&self, parent: &EditorView) -> bool {
        parent.has_layer(self.layer)
            && parent
                .block_band(self.block_id)
                .is_some_and(|b| b.owner() == self.owner)
    }
    /// Retire the registration and reservation together.
    pub fn close(&self, parent: &mut EditorView) -> bool {
        parent.remove_layer(self.layer)
    }
}
impl EditorView {
    /// Find an unused owner whose numeric ID is also free across bands, widths,
    /// owner decorations, incremental inline marks, overview ticks, and layers.
    pub fn fresh_band_owner(&self) -> BlockOwnerId {
        loop {
            let owner = BlockOwnerId::new(fresh_id());
            if !self.is_band_owner_in_use(owner) {
                return owner;
            }
        }
    }
}
fn fresh_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1 << 62);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
impl InlinePeekChromeLayer {
    fn geometry(&self, f: &PreparedViewportSnapshot) -> Option<(Rect, Rect)> {
        let b = f.bands().iter().find(|b| b.band().owner() == self.owner)?;
        let r = b.rect();
        let x = self.config.inset_x;
        let card = Rect::new(r.x + x, r.y + 4., r.width - 2. * x, r.height - 8.);
        (card.width > 2. * self.config.border_width).then_some((
            card,
            b.clipped_rect().intersection(f.interactive_code_rect())?,
        ))
    }
}
impl EditorLayer for InlinePeekChromeLayer {
    fn band_owner(&self) -> Option<BlockOwnerId> {
        Some(self.owner)
    }
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::ForegroundOverlay
    }
    fn prepare(&mut self, frame: &mut LayerPreparation<'_>, cache: &mut TextLayoutCache) {
        if !frame.is_read_only() {
            return;
        }
        let f = frame.snapshot();
        self.handle.0.replace(Default::default());
        let Some((r, clip)) = self.geometry(f) else {
            return;
        };
        for (i, label) in self.labels.iter_mut().enumerate() {
            label.prepare_with_privacy(
                cache,
                frame.scale(),
                [13., 12., 11., 16., 16., 18.][i],
                i == 0,
                frame.is_protected(),
            );
        }
        let b = self.config.border_width;
        let h = self.config.header_height;
        let content =
            Rect::new(r.x + b, r.y + h, r.width - 2. * b, r.height - h - b).intersection(clip);
        let actions = std::array::from_fn(|i| {
            let x = r.x + r.width - 6. - 24. * (3 - i) as f32;
            if x < r.x + b {
                return None;
            }
            let rect = Rect::new(x, r.y + 2., 24., h - 2.).intersection(clip)?;
            Some((
                crate::layers::fresh_publication_action(self.config.action_id_base),
                rect,
            ))
        });
        self.handle.0.replace(Publication {
            attachment: Some(frame.attachment()),
            content,
            actions,
            owner: Some(self.owner),
            generation: f.layout_generation(),
        });
    }
    fn hit_regions(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        for (action, r) in self.handle.0.borrow().actions.into_iter().flatten() {
            out.push(OverlayHitRegion::new(
                OverlayHitId::new(action.get()),
                r,
                action,
                0,
            ));
        }
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        let Some((r, clip)) = self.geometry(f) else {
            return;
        };
        let dark = f.theme().background.r < 0.4;
        let rgb = |d: [u8; 3], l: [u8; 3]| {
            let [r, g, b] = if dark { d } else { l };
            Color::from_srgb8(r, g, b, 255)
        };
        let accent = rgb([53, 116, 240], [49, 95, 189]);
        let border = rgb([78, 81, 87], [195, 199, 207]);
        let muted = rgb([172, 178, 190], [95, 101, 111]);
        let ink = f.theme().foreground;
        let h = self.config.header_height;
        ctx.with_clip(clip, 0., |ctx| {
            for (n, a) in [(4., 10), (2., 18), (1., 28)] {
                ctx.fill_rect(
                    Rect::new(r.x, r.y - n, r.width, r.height + 2. * n),
                    Color::from_srgb8(0, 0, 0, a),
                );
            }
            ctx.fill_rect(r, f.theme().background);
            ctx.fill_rect(
                Rect::new(r.x, r.y, r.width, h),
                rgb([43, 45, 48], [247, 248, 250]),
            );
            ctx.stroke_rect(r, self.config.border_width, border);
            ctx.fill_rect(Rect::new(r.x, r.y, r.width, 2.), accent);
            let right = r.x + r.width - 6.;
            let mut end = right - 72.;
            for (i, label) in self.labels[3..].iter().enumerate() {
                let x = end + i as f32 * 24.;
                if x >= r.x + self.config.border_width {
                    label.paint(
                        ctx,
                        Rect::new(
                            (x + 12. - label.width() / 2.).round(),
                            r.y + 2.,
                            20.,
                            h - 2.,
                        ),
                        ink,
                    );
                }
            }
            let badge = self.labels[2].width().ceil() + 16.;
            if end - badge > r.x + 70. {
                end -= badge + 6.;
                ctx.rounded_rect(
                    Rect::new(end, r.y + (h - 18.) / 2. + 1., badge, 18.),
                    5.,
                    rgb([63, 66, 72], [225, 231, 243]),
                );
                self.labels[2].paint(ctx, Rect::new(end + 8., r.y + 2., badge - 10., h - 2.), ink);
            }
            let mut x = r.x + 12.;
            for (i, label) in self.labels[..2].iter().enumerate() {
                label.paint(
                    ctx,
                    Rect::new(x, r.y + 2., end - x - 8., h - 2.),
                    if i == 0 { ink } else { muted },
                );
                x += label.width().ceil() + 12.;
            }
        });
    }
}
