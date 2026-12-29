use super::*;

/// Mount `InlinePrompt` with an optional `light` boolean and the existing surface as parent.
/// The host owns the `draft` text editor and submits its value on the header action.
pub const INLINE_PROMPT_FRET_BLUEPRINT: &str = r#"@fret(1)
export tokens PromptTokens as prompt {
    dark {
        surface: Color = #24262A
        ink: Color = #DFE1E5
    }
    light {
        surface: Color = #FFFFFF
        ink: Color = #19191C
    }
}
export component InlinePrompt(light: Bool = false) {
    state request: String = ""
    frame(w: 100%, h: 100%, pad: 12dp, overflow: .clip, radius: 5dp,
          bg: light ? $PromptTokens.light.surface : $PromptTokens.dark.surface) {
        scroll_view(axis: .y, w: 100%, h: 100%, overscroll: .propagate) {
            text_area &draft(w: 100%, h: .fit, value <=> request using .change,
                color: light ? $PromptTokens.light.ink : $PromptTokens.dark.ink,
                font_size: 14dp, a11y_label: "Edit instructions",
                placeholder: "Describe the change to this code", overscroll: .propagate)
        }
    }
}
"#;
/// Logical dimensions of a retained prompt reservation.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct InlinePromptConfig {
    /// Total reserved height.
    pub band_height: f32,
    /// Header including actions.
    pub header_height: f32,
    /// Inside edge width.
    pub border_width: f32,
    /// Horizontal spacing from the code viewport.
    pub inset_x: f32,
    /// High sixteen bits of published action identities.
    pub action_id_base: u64,
}
impl Default for InlinePromptConfig {
    fn default() -> Self {
        Self {
            band_height: 112.,
            header_height: 34.,
            border_width: 1.,
            inset_x: 10.,
            action_id_base: 0x4150_0000_0000_0000,
        }
    }
}
impl InlinePromptConfig {
    fn valid(self) -> bool {
        let Self {
            band_height,
            header_height,
            border_width,
            inset_x,
            action_id_base: _,
        } = self;
        [band_height, header_height, border_width, inset_x]
            .iter()
            .all(|x| x.is_finite() && *x >= 0.)
            && header_height >= 24.
            && band_height > header_height + border_width + 8.
    }
}
/// Host-provided prompt status.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct InlinePromptHeader {
    /// Context title.
    pub title: String,
    /// Optional secondary label.
    pub status_label: String,
    /// Suppress submission while receiving a response.
    pub streaming: bool,
}
impl std::fmt::Debug for InlinePromptHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlinePromptHeader")
            .field("title_bytes", &self.title.len())
            .field("status_bytes", &self.status_label.len())
            .field("streaming", &self.streaming)
            .finish()
    }
}
/// Intents for the host controlling the prompt and its edit session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlinePromptAction {
    /// Send the current draft.
    Submit,
    /// Cancel generation or dismiss the prompt.
    Cancel,
    /// Apply the session.
    AcceptAll,
    /// Discard unsubmitted changes.
    RejectAll,
}
struct Card {
    owner: BlockOwnerId,
    config: InlinePromptConfig,
    labels: [LayerLabel; 6],
    streaming: bool,
    actions: Actions<InlinePromptAction>,
    generation: u64,
    content: Option<Rect>,
}
impl Card {
    fn clear(&mut self) {
        self.content = None;
        self.actions.clear()
    }
    fn geometry(&self, f: &PreparedViewportSnapshot) -> Option<(Rect, Rect)> {
        let band = f.bands().iter().find(|b| b.band().owner() == self.owner)?;
        let r = band.rect();
        let x = self.config.inset_x;
        let card = Rect::new(r.x + x, r.y + 4., r.width - 2. * x, r.height - 8.);
        if card.width <= 2. * self.config.border_width {
            return None;
        }
        Some((
            card,
            band.clipped_rect()
                .intersection(f.interactive_code_rect())?,
        ))
    }
}
/// Read-only observer. A stale publication, folded row or dropped session yields no bounds.
#[derive(Debug, Clone, Default)]
pub struct InlinePromptHandle(Weak<RefCell<Card>>);
impl InlinePromptHandle {
    /// Clipped host mount bounds in surface coordinates, below any sticky header.
    pub fn content_rect(&self, f: &PreparedViewportSnapshot) -> Option<Rect> {
        let card = self.0.upgrade()?;
        let c = card.borrow();
        if !c.actions.binding.as_ref()?.is_current() || f.layout_generation() != c.generation {
            return None;
        }
        let (_, clip) = c.geometry(f)?;
        c.content?.intersection(clip)
    }
}
/// Owns the reservation and header. The host owns the prompt subtree.
#[must_use]
pub struct InlinePromptSession {
    card: Rc<RefCell<Card>>,
    layer: LayerHandle,
}
impl std::fmt::Debug for InlinePromptSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlinePromptSession")
            .field("layer", &self.layer)
            .finish_non_exhaustive()
    }
}
impl InlinePromptSession {
    /// Reserve a sibling slot after a document line.
    pub fn open(
        anchor_line: usize,
        header: InlinePromptHeader,
        config: InlinePromptConfig,
        parent: &mut EditorView,
    ) -> Result<Self, AiError> {
        parent.synchronize();
        if !config.valid() || !parent.is_attached() {
            return Err(AiError::BandRejected);
        }
        let owner = parent.fresh_band_owner();
        let band = BlockBand::new(
            BlockId::new(owner.get()),
            owner,
            BlockPlacement::AfterLine(anchor_line),
            config.band_height,
        )
        .ok_or(AiError::BandRejected)?;
        if !parent.upsert_block_band(band) {
            return Err(AiError::BandRejected);
        }
        let card = Rc::new(RefCell::new(Card {
            owner,
            config,
            labels: [
                header.title,
                header.status_label,
                "Submit".into(),
                "Cancel".into(),
                "Accept all".into(),
                "Reject all".into(),
            ]
            .map(LayerLabel::new),
            streaming: header.streaming,
            actions: Actions::new(),
            generation: 0,
            content: None,
        }));
        let layer = parent.add_layer(Chrome {
            card: Rc::downgrade(&card),
            owner,
        });
        Ok(Self { card, layer })
    }
    /// Read current bounds without extending the registration lifetime.
    pub fn handle(&self) -> InlinePromptHandle {
        InlinePromptHandle(Rc::downgrade(&self.card))
    }
    /// Update status without replacing the draft. Prepare a new frame before extraction.
    pub fn update_header(&mut self, header: InlinePromptHeader) {
        let mut c = self.card.borrow_mut();
        c.labels[0].set_text(&header.title);
        c.labels[1].set_text(&header.status_label);
        c.streaming = header.streaming;
        c.clear();
    }
    /// Resize in place, retaining the current mapped anchor.
    pub fn set_band_height(&mut self, height: f32, parent: &mut EditorView) -> Result<(), AiError> {
        let mut c = self.card.borrow_mut();
        let config = InlinePromptConfig {
            band_height: height,
            ..c.config
        };
        let old = parent
            .block_band(BlockId::new(c.owner.get()))
            .filter(|b| b.owner() == c.owner && parent.has_layer(self.layer))
            .ok_or(AiError::BandRejected)?;
        if !config.valid()
            || !parent.upsert_block_band(
                BlockBand::new(old.id(), c.owner, old.placement(), height)
                    .ok_or(AiError::BandRejected)?,
            )
        {
            return Err(AiError::BandRejected);
        }
        c.config = config;
        c.clear();
        Ok(())
    }
    /// Includes folded and offscreen reservations.
    pub fn is_open(&self, parent: &EditorView) -> bool {
        let owner = self.card.borrow().owner;
        parent.has_layer(self.layer)
            && parent
                .block_band(BlockId::new(owner.get()))
                .is_some_and(|b| b.owner() == owner)
    }
    /// Resolve a current header hit.
    pub fn resolve_hit(&self, hit: &OverlayHitRegion) -> Option<InlinePromptAction> {
        self.card.borrow().actions.resolve(hit, self.layer)
    }
    /// Revoke the publication and release the reservation.
    pub fn close(&self, parent: &mut EditorView) -> bool {
        parent.remove_layer(self.layer)
    }
}
struct Chrome {
    card: Weak<RefCell<Card>>,
    owner: BlockOwnerId,
}
impl Drop for Chrome {
    fn drop(&mut self) {
        if let Some(card) = self.card.upgrade() {
            card.borrow_mut().clear()
        }
    }
}
const ACTIONS: [InlinePromptAction; 4] = [
    InlinePromptAction::Submit,
    InlinePromptAction::Cancel,
    InlinePromptAction::AcceptAll,
    InlinePromptAction::RejectAll,
];
impl EditorLayer for Chrome {
    fn invalidate_prepared_text(&mut self) {
        if let Some(card) = self.card.upgrade() {
            let mut card = card.borrow_mut();
            card.clear();
            for label in &mut card.labels {
                label.invalidate_prepared_text();
            }
        }
    }
    fn is_retired(&self) -> bool {
        self.card.strong_count() == 0
    }
    fn transient_line_anchor(&self) -> Option<BlockId> {
        Some(BlockId::new(self.owner.get()))
    }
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
        let Some(card) = self.card.upgrade() else {
            return;
        };
        let mut c = card.borrow_mut();
        c.clear();
        let f = frame.snapshot();
        let Some((r, clip)) = c.geometry(f) else {
            return;
        };
        for (i, label) in c.labels.iter_mut().enumerate() {
            label.prepare_with_privacy(
                cache,
                frame.scale(),
                if i == 0 { 13. } else { 12. },
                i == 0,
                frame.is_protected(),
            )
        }
        let cfg = c.config;
        let b = cfg.border_width;
        let h = cfg.header_height;
        c.generation = f.layout_generation();
        c.actions.binding = Some(frame.attachment());
        c.content =
            Rect::new(r.x + b, r.y + h, r.width - 2. * b, r.height - h - b).intersection(clip);
        let mut x = r.x + r.width - 4.;
        for (i, action) in ACTIONS.into_iter().enumerate() {
            if c.streaming && i != 1 {
                continue;
            }
            let w = c.labels[i + 2].width().ceil() + 18.;
            x -= w + 6.;
            if x < r.x + 8. {
                break;
            }
            let slot = Rect::new(x, (r.y + (h - 22.) * 0.5).round(), w, 22.);
            if fully_visible(slot, clip) {
                c.actions.publish(cfg.action_id_base, slot, action)
            }
        }
    }
    fn hit_regions(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        if let Some(card) = self.card.upgrade() {
            out.extend(card.borrow().actions.hits.iter().map(|(h, _)| *h))
        }
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        let Some(card) = self.card.upgrade() else {
            return;
        };
        let c = card.borrow();
        let Some((r, clip)) = c.geometry(f) else {
            return;
        };
        let t = GhostDiffTheme::resolve(None, f);
        let h = c.config.header_height;
        ctx.with_clip(clip, 0., |ctx| {
            ctx.rounded_rect(r, 6., t.padding);
            ctx.stroke_rounded_rect(r, 6., c.config.border_width, t.modified.gutter);
            let mut end = r.x + r.width;
            for (hit, action) in &c.actions.hits {
                let i = ACTIONS.iter().position(|a| a == action).unwrap();
                let mut colors = fret_editor_diff::ActionColors::default();
                colors.text = f.theme().foreground;
                match action {
                    InlinePromptAction::Submit => {
                        colors.fill = t.modified.word;
                        colors.border = t.modified.gutter;
                    }
                    InlinePromptAction::Cancel => {
                        colors.fill = t.padding;
                        colors.border = t.separator;
                    }
                    InlinePromptAction::AcceptAll => colors = t.accept,
                    InlinePromptAction::RejectAll => colors = t.reject,
                }
                end = hit.bounds().x;
                pill(ctx, hit.bounds(), &c.labels[i + 2], colors);
            }
            let mut x = r.x + 12.;
            for (i, l) in c.labels[..2].iter().enumerate() {
                l.paint(
                    ctx,
                    Rect::new(x, r.y, end - x - 6., h),
                    if i == 0 {
                        f.theme().foreground
                    } else {
                        f.theme().foreground.modulate_alpha(0.72)
                    },
                );
                x += l.width().ceil() + 14.;
            }
        });
    }
}
